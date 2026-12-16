//! memories 查询面双后端等价用例（ranged 视图/scope 前缀/时间窗）。

use super::harness::*;
use crate::backend::StoreBackend;
use crate::backend::{MemoryOrder, Role};
use crate::sqlite::SqliteStore;
use lingtai_types::model::{CoreError, Memory, MemoryStatus};
use sqlx::Row;
use std::sync::Arc;

/// 行级可见列表双后端等价：谓词 `(非 personal) ∪
/// (personal:<me>) ∪ (显式 ACL 行)`；LIMIT/OFFSET 分页窗口在**过滤后**
/// 的行集上取（分页精确）；SQL 谓词与 [`crate::backend::ScopeView`]
/// 的内存版逐行一致；scope 参数与谓词正交组合。
#[tokio::test]
async fn list_memories_ranged_view_equivalent_across_backends() {
    let h = harness().await;
    use crate::backend::ScopeView;
    for (name, b) in &h.cases {
        // alice 把自己的库显式分享给 bob（行覆盖 personal 默认私有）
        b.set_acl("personal:alice", "bob", Role::Reader)
            .await
            .unwrap();
        let scopes = [
            "personal:alice",
            "personal:alice",
            // ACL 行不继承子树（裁定锁）：alice 把 base 库
            // 显式分享给 bob（上方 set_acl），她的**项目子 scope 行**
            // 不得因 base 行被连带可见——ACL 是显式授权面 fail-closed，
            // 自动继承会把 personal:alice 的授权静默扩散到未来所有
            // project 子树（授权面静默扩大更危险）；分享子树是显式动作
            // set_acl(personal:xxx:proj)
            "personal:alice:lingtai",
            "personal:bob",
            "personal:carol",
            // 项目打标——三段子 scope 随语料入集：
            // bob 的项目子树（bob 应可见）、carol 的项目子树（bob 不可见）
            "personal:bob:lingtai",
            "personal:carol:lingtai",
            // 前缀同名 owner 冒号定界：
            // personal:bob2 是独立 owner 的库而非 personal:bob 的
            // 子 scope，bob 不得因前缀相等误见
            "personal:bob2",
            "team:x",
            "team:ops",
        ];
        for (i, sc) in scopes.iter().enumerate() {
            let mut m = nm(&format!("可见谓词正文编号{i:02}：跨库过滤锚点"));
            m.scope = (*sc).to_string();
            b.add_memory(&m).await.unwrap();
        }

        // bob 视角：可见 = alice×2（显式行）+ 本人 + 本人项目子 scope
        // + team + global = 6 行；carol 的 personal（含其项目子树）无行
        // → 不可见
        let view = ScopeView::new("bob", b.list_acl().await.unwrap(), Vec::new(), Vec::new());
        let all = b
            .list_memories_ranged(
                None,
                None,
                None,
                None,
                None,
                None,
                Some(&view),
                None,
                false,
                None,
                MemoryOrder::ModifiedAtDesc,
                100,
                0,
            )
            .await
            .unwrap();
        let got: Vec<&str> = all.iter().map(|m| m.scope.as_str()).collect();
        assert_eq!(got.len(), 6, "[{name}] 可见行数（carol 及其子树过滤）");
        for s in [
            "personal:alice",
            "personal:bob",
            "personal:bob:lingtai",
            "team:x",
            "team:ops",
        ] {
            assert!(got.contains(&s), "[{name}] 应含 {s}");
        }
        assert!(
            !got.contains(&"personal:carol"),
            "[{name}] 无行他人 personal 不可见"
        );
        assert!(
            !got.contains(&"personal:carol:lingtai"),
            "[{name}] 无行他人项目子 scope 不可见"
        );
        // 锁定断言——bob 持 personal:alice base
        // 行 ACL（reader），alice 的项目子树行**仍不可见**：可见性谓词
        // 的 ACL 子查询按 scope 精确等值命中（内存版 r.scope == scope
        // 同口径），不沿子树继承——分享子树须显式 set_acl
        assert!(
            !got.contains(&"personal:alice:lingtai"),
            "[{name}] base ACL 行不继承子树（personal:alice:lingtai 不可见，分享子树须显式 set_acl）"
        );
        // 冒号定界锁（SQL 谓词与内存版同口径）：
        // personal:bob2 对 bob 不可见（子段须以 : 分隔，前缀相等不放宽）
        assert!(
            !got.contains(&"personal:bob2"),
            "[{name}] 前缀同名 owner（personal:bob2）不得误入 bob 可见集"
        );

        // 分页精确：limit/offset 窗口在过滤后的行集上取（三页拼回全量）
        let mut paged: Vec<String> = Vec::new();
        for off in [0u32, 2, 4, 6] {
            let page = b
                .list_memories_ranged(
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    Some(&view),
                    None,
                    false,
                    None,
                    MemoryOrder::ModifiedAtDesc,
                    2,
                    off,
                )
                .await
                .unwrap();
            assert!(page.len() <= 2, "[{name}] 页宽不超 limit");
            paged.extend(page.into_iter().map(|m| m.id));
        }
        let full: Vec<String> = all.iter().map(|m| m.id.clone()).collect();
        assert_eq!(paged, full, "[{name}] 分页窗口 = 过滤后行集的连续切片");

        // SQL 谓词 vs 内存版逐行一致（语义统一）
        let everything = b
            .list_memories(None, None, None, None, None, 100, 0)
            .await
            .unwrap();
        // 语料入 personal:alice:lingtai（裁定锁行）与
        // personal:bob2 → 全量 10 行（bob 可见集不变：alice 子树行被
        // base ACL 行的精确口径挡在外面）
        assert_eq!(everything.len(), 10, "[{name}] 全量（无过滤）");
        for m in &everything {
            assert_eq!(
                all.iter().any(|v| v.id == m.id),
                view.is_visible(&m.scope),
                "[{name}] SQL 谓词与内存版对 scope {} 应一致",
                m.scope
            );
        }

        // scope 参数与谓词正交组合（team 精确 + bob 可见）
        let team = b
            .list_memories_ranged(
                None,
                None,
                Some(&["team:x".to_string()][..]),
                None,
                None,
                None,
                Some(&view),
                None,
                false,
                None,
                MemoryOrder::ModifiedAtDesc,
                10,
                0,
            )
            .await
            .unwrap();
        assert_eq!(team.len(), 1, "[{name}] scope+谓词组合");

        // alice 视角（无 bob 行）：bob 的 personal（含项目子树）不可见，
        // 可见 = 本人×2 + 本人项目子 scope（三段归首段 owner）+ team
        // + global = 5 行
        let alice_view =
            ScopeView::new("alice", b.list_acl().await.unwrap(), Vec::new(), Vec::new());
        let a_all = b
            .list_memories_ranged(
                None,
                None,
                None,
                None,
                None,
                None,
                Some(&alice_view),
                None,
                false,
                None,
                MemoryOrder::ModifiedAtDesc,
                100,
                0,
            )
            .await
            .unwrap();
        assert_eq!(a_all.len(), 5, "[{name}] alice 视角可见行数");
        assert!(
            !a_all.iter().any(|m| m.scope == "personal:bob"),
            "[{name}] bob 的 personal 对 alice 不可见"
        );
        assert!(
            !a_all.iter().any(|m| m.scope == "personal:bob:lingtai"),
            "[{name}] bob 的项目子 scope 对 alice 不可见"
        );
        assert!(
            a_all.iter().any(|m| m.scope == "personal:alice:lingtai"),
            "[{name}] alice 的本人项目子 scope 可见（首段 owner 判主；与 bob 的 base ACL 不继承对照）"
        );

        // 状态过滤与谓词组合（nm 缺省 Pending；Active 集合下仅 team/global
        // 的 Active 播种……此处用 Pending 全量核对：10 行全 Pending）
        let pending = b
            .list_memories_ranged(
                None,
                Some(&MemoryStatus::Pending),
                None,
                None,
                None,
                None,
                Some(&view),
                None,
                false,
                None,
                MemoryOrder::ModifiedAtDesc,
                100,
                0,
            )
            .await
            .unwrap();
        assert_eq!(pending.len(), 6, "[{name}] 状态+可见谓词组合");
    }
}

// ---- 批 3（restructure）：v_scope_visible 视图 vs 冻结内联模板等价锁 ----

/// 冻结旧模板（批 3 视图化前的生产谓词，逐字转录 query_ir 批 2 落地
/// 形态——视图语义漂移的唯一权威对照；生产面已无此文本）。参数：
/// ?1/$1 = u（username）、?2/$2 = p（`personal:<username>` 全形）。
/// 判定 = ① scope 精确/子树两臂 ② ACL 行 ③ 成员子树 ④ 非 personal
/// 前缀且未被 private 档位覆盖。
const INLINE_TEMPLATE_SQLITE: &str = "SELECT id FROM memories WHERE (
    scope = ?2
    OR (substr(scope, 1, length(?2)) = ?2
        AND substr(scope, length(?2) + 1, 1) = ':')
    OR scope IN (SELECT scope FROM scope_acl WHERE \"user\" = ?1)
    OR EXISTS (SELECT 1 FROM team_members t WHERE t.\"user\" = ?1
          AND (scope = t.team
               OR (substr(scope, 1, length(t.team)) = t.team
                   AND substr(scope, length(t.team) + 1, 1) = ':')))
    OR (substr(scope, 1, 9) <> 'personal:'
        AND NOT EXISTS (SELECT 1 FROM scope_meta m WHERE m.visibility = 'private'
              AND (memories.scope = m.scope
                   OR (substr(memories.scope, 1, length(m.scope)) = m.scope
                       AND substr(memories.scope, length(m.scope) + 1, 1) = ':')))))
    ORDER BY id";

/// PG 形态同款（占位符/类型消解差异；正文逐字同构）。
const INLINE_TEMPLATE_PG: &str = "SELECT id FROM memories WHERE (
    scope = $2::text
    OR (substr(scope, 1, length($2::text)) = $2::text
        AND substr(scope, length($2::text) + 1, 1) = ':')
    OR scope IN (SELECT scope FROM scope_acl WHERE \"user\" = $1::text)
    OR EXISTS (SELECT 1 FROM team_members t WHERE t.\"user\" = $1::text
          AND (scope = t.team
               OR (substr(scope, 1, length(t.team)) = t.team
                   AND substr(scope, length(t.team) + 1, 1) = ':')))
    OR (substr(scope, 1, 9) <> 'personal:'
        AND NOT EXISTS (SELECT 1 FROM scope_meta m WHERE m.visibility = 'private'
              AND (memories.scope = m.scope
                   OR (substr(memories.scope, 1, length(m.scope)) = m.scope
                       AND substr(memories.scope, length(m.scope) + 1, 1) = ':')))))
    ORDER BY id";

/// 视图等价锁（批 3 防漂移）：同一库同一数据，(a) 走 `v_scope_visible`
/// 视图的查询与 (b) 冻结旧内联模板（[`INLINE_TEMPLATE_SQLITE`] /
/// [`INLINE_TEMPLATE_PG`]）对**每个视角用户**结果集逐 id 一致——视图
/// 语义 = 模板语义。语料覆盖四通道全臂 + 边界（`NewMemory::validate`
/// 收口内的最大集）：personal 精确/子树/前缀同名 owner（bob2）/三层
/// 子树；ACL 精确行不继承子树（personal:alice:proj）；成员子树与兄弟
/// 根（team:eng vs team:eng2）；private 档位覆盖子树（team:priv /
/// team:priv:sub）且 ACL 行 > 档位（bob 持 team:priv 行仍见
/// 精确行、不见子树）。视角含零配置用户（ghost——仅④通道）。
/// 混合大小写前缀臂由 sqlite `list_memories_ranged_view_mixed_case_
/// scope_is_not_personal` 锁（模板与视图同款表达式，双侧同变）。
#[tokio::test]
async fn v_scope_visible_view_matches_inline_template() {
    use crate::backend::{Role, Visibility};
    const SCOPES: [&str; 13] = [
        "personal:bob",
        "personal:bob:proj",
        "personal:bob:proj:deep",
        "personal:alice",
        "personal:alice:proj",
        "personal:bob2",
        "team:eng",
        "team:eng:sub",
        "team:eng2",
        "team:priv",
        "team:priv:sub",
        "team:priv2",
        "project:x",
    ];
    const OWNERS: [&str; 4] = ["bob", "alice", "carol", "ghost"];

    // —— sqlite 臂：种子经 DAO 落库，重开裸连接双查对拍 ——
    {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lingtai.db");
        {
            let s = SqliteStore::open_with_dims(&db, 2).unwrap();
            for (i, sc) in SCOPES.iter().enumerate() {
                let mut m = nm(&format!("视图等价正文编号{i:02}：四通道对拍锚点"));
                m.scope = (*sc).to_string();
                s.add_memory(&m).unwrap();
            }
            // 通道②：ACL 精确行（personal:alice 给 bob——子树不继承；
            // team:priv/project:x 给 bob——行 > 档位）
            s.set_acl("personal:alice", "bob", Role::Reader).unwrap();
            s.set_acl("team:priv", "bob", Role::Writer).unwrap();
            s.set_acl("project:x", "bob", Role::Reader).unwrap();
            // 通道③：alice 是 team:eng 成员（子树含 team:eng:sub）
            s.upsert_team_member("team:eng", "alice", Role::Writer)
                .unwrap();
            // 通道④收紧：team:priv / project:x 落 private 档位
            s.upsert_scope_meta("team:priv", Visibility::Private, None, None)
                .unwrap();
            s.upsert_scope_meta("project:x", Visibility::Private, None, None)
                .unwrap();
        }
        let raw = rusqlite::Connection::open(&db).unwrap();
        for owner in OWNERS {
            let personal = format!("personal:{owner}");
            let via_view: Vec<String> = raw
                .prepare(
                    "SELECT id FROM memories
                      WHERE scope IN (SELECT scope FROM v_scope_visible v
                                       WHERE v.owner = ?1 OR v.owner IS NULL)
                      ORDER BY id",
                )
                .unwrap()
                .query_map(rusqlite::params![owner], |r| r.get(0))
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap();
            let via_tmpl: Vec<String> = raw
                .prepare(INLINE_TEMPLATE_SQLITE)
                .unwrap()
                .query_map(rusqlite::params![owner, personal], |r| r.get(0))
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap();
            assert_eq!(
                via_view, via_tmpl,
                "sqlite：视图与冻结模板对视角 {owner} 结果集须逐 id 一致"
            );
            assert!(
                !via_view.is_empty(),
                "sqlite：视角 {owner} 不应零可见（④通道兜底）"
            );
        }
        // 定向抽查（防对拍空转）：bob 持 team:priv ACL 行——精确行可见、
        // 子树行被档位拦；alice 无该行——两行皆不可见
        let scopes_of = |ids: &[String]| -> Vec<String> {
            ids.iter()
                .map(|id| {
                    raw.query_row(
                        "SELECT scope FROM memories WHERE id = ?1",
                        rusqlite::params![id],
                        |r| r.get(0),
                    )
                    .unwrap()
                })
                .collect()
        };
        let bob_ids: Vec<String> = raw
            .prepare(
                "SELECT id FROM memories
                  WHERE scope IN (SELECT scope FROM v_scope_visible v
                                   WHERE v.owner = ?1 OR v.owner IS NULL)
                  ORDER BY id",
            )
            .unwrap()
            .query_map(rusqlite::params!["bob"], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        let bob_scopes = scopes_of(&bob_ids);
        assert!(bob_scopes.contains(&"team:priv".to_string()), "行 > 档位");
        assert!(
            !bob_scopes.contains(&"team:priv:sub".to_string()),
            "ACL 行不继承子树且档位覆盖子树"
        );
        assert!(
            bob_scopes.contains(&"personal:alice".to_string()),
            "通道②：显式 ACL 行"
        );
        assert!(
            !bob_scopes.contains(&"personal:alice:proj".to_string()),
            "通道②不继承子树"
        );
        let alice_ids: Vec<String> = raw
            .prepare(
                "SELECT id FROM memories
                  WHERE scope IN (SELECT scope FROM v_scope_visible v
                                   WHERE v.owner = ?1 OR v.owner IS NULL)
                  ORDER BY id",
            )
            .unwrap()
            .query_map(rusqlite::params!["alice"], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        let alice_scopes = scopes_of(&alice_ids);
        assert!(
            !alice_scopes.contains(&"team:priv".to_string()),
            "无行无成员：private 档位拦精确行"
        );
        assert!(
            !alice_scopes.contains(&"team:priv:sub".to_string()),
            "private 档位覆盖子树"
        );
        assert!(
            alice_scopes.contains(&"team:priv2".to_string()),
            "private 根的兄弟根不吃子树匹配（前缀等值 + ':' 后继定界）"
        );
        assert!(
            alice_scopes.contains(&"team:eng:sub".to_string()),
            "通道③：成员根子树"
        );
        assert!(
            !alice_scopes.contains(&"personal:bob2".to_string()),
            "前缀同名 owner 冒号定界"
        );
    }

    // —— PG 臂：同种子同对拍（LINGTAI_TEST_PG_DSN 缺省 skip-warn）——
    if let Some(case) = pg_only().await {
        use crate::backend::StoreBackend;
        for (i, sc) in SCOPES.iter().enumerate() {
            let mut m = nm(&format!("视图等价正文编号{i:02}：四通道对拍锚点"));
            m.scope = (*sc).to_string();
            StoreBackend::add_memory(&case.store, &m).await.unwrap();
        }
        StoreBackend::set_acl(&case.store, "personal:alice", "bob", Role::Reader)
            .await
            .unwrap();
        StoreBackend::set_acl(&case.store, "team:priv", "bob", Role::Writer)
            .await
            .unwrap();
        StoreBackend::set_acl(&case.store, "project:x", "bob", Role::Reader)
            .await
            .unwrap();
        StoreBackend::upsert_team_member(&case.store, "team:eng", "alice", Role::Writer)
            .await
            .unwrap();
        StoreBackend::upsert_scope_meta(&case.store, "team:priv", Visibility::Private, None, None)
            .await
            .unwrap();
        StoreBackend::upsert_scope_meta(&case.store, "project:x", Visibility::Private, None, None)
            .await
            .unwrap();
        for owner in OWNERS {
            let personal = format!("personal:{owner}");
            let via_view: Vec<String> = sqlx::query(
                "SELECT id FROM memories
                              WHERE scope IN (SELECT scope FROM v_scope_visible v
                                               WHERE v.owner = $1::text OR v.owner IS NULL)
                              ORDER BY id",
            )
            .bind(owner)
            .fetch_all(&case.store.pool)
            .await
            .unwrap()
            .iter()
            .map(|r| r.try_get::<String, _>(0).unwrap())
            .collect();
            let via_tmpl: Vec<String> = sqlx::query(INLINE_TEMPLATE_PG)
                .bind(owner)
                .bind(personal)
                .fetch_all(&case.store.pool)
                .await
                .unwrap()
                .iter()
                .map(|r| r.try_get::<String, _>(0).unwrap())
                .collect();
            assert_eq!(
                via_view, via_tmpl,
                "pg：视图与冻结模板对视角 {owner} 结果集须逐 id 一致"
            );
            assert!(
                !via_view.is_empty(),
                "pg：视角 {owner} 不应零可见（④通道兜底）"
            );
        }
    } else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，视图等价锁仅跑 sqlite 臂");
    }
}

// ---- scope 尾星前缀——列表/可见列表/knn 三面双后端等价 ----

/// 前缀语料：team:eng 父+两子+兄弟 + personal:alice/bob + 向量（近邻
/// 贴近查询的项在 team:ops、其余远查询）。scope 的模型校验字符集
/// 收 ASCII（`NewMemory::validate`），字节窗=字符窗恒等；中文前缀的
/// 字符窗语义由 [`crate::backend::ScopeSel::prefix_window_chars`]
/// 单元测试锁定。
async fn seed_prefix_corpus(b: &Arc<dyn StoreBackend>) {
    let scopes = [
        "team:eng",
        "team:eng:be",
        "team:eng:fe",
        "team:ops",
        "personal:alice",
        "personal:bob",
    ];
    for (i, sc) in scopes.iter().enumerate() {
        let mut m = nm(&format!("前缀等价正文编号{i:02}：跨后端锚点"));
        m.scope = (*sc).to_string();
        m.status = MemoryStatus::Active;
        let mem = b.add_memory(&m).await.unwrap();
        // team:ops 贴查询（会被前缀滤掉）、其余远查询（合格）
        let v: [f32; 2] = if *sc == "team:ops" {
            [0.9, 0.2]
        } else {
            [0.1, 0.99]
        };
        b.upsert_vector(&mem.id, 2, &v).await.unwrap();
    }
}

/// 双后端等价：`team:eng*` 列表命中父+子树；可见列表 + `personal:*`
/// 前缀扩候选 + 行级逐行照判（bob 只见本人）；中文前缀 `团队:工程*`
/// 命中子树（substr 字符窗语义）；knn 前缀滤近邻填充、召回子树合格；
/// 纯星 Invalid。
#[tokio::test]
async fn scope_prefix_equivalent_across_backends() {
    let h = harness().await;
    use crate::backend::{KnnFilter, ScopeView};
    for (name, b) in &h.cases {
        seed_prefix_corpus(b).await;

        // 列表前缀：team:eng* = 父 + 两子（兄弟/中文/其他不命中）
        let got = b
            .list_memories(
                None,
                None,
                Some(&["team:eng*".to_string()][..]),
                None,
                None,
                100,
                0,
            )
            .await
            .unwrap();
        let mut scopes: Vec<&str> = got.iter().map(|m| m.scope.as_str()).collect();
        scopes.sort_unstable();
        assert_eq!(
            scopes,
            vec!["team:eng", "team:eng:be", "team:eng:fe"],
            "[{name}] 列表前缀命中子树"
        );

        // 中文多字节前缀：scope 字符集校验收 ASCII，此处验证非法 scope
        // 造不进去（前缀路径不另开字符集口子）——多字节窗口语义由
        // ScopeSel::prefix_window_chars 单测锁定，不再在此重复。
        let mut bad = nm("非法 scope 正文");
        bad.scope = "团队:工程".to_string();
        let err = b.add_memory(&bad).await.unwrap_err();
        assert!(
            matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Invalid(_))),
            "[{name}] 非 ASCII scope 应 Invalid：{err:#}"
        );

        // 精确（无星）零漂移
        let got = b
            .list_memories(
                None,
                None,
                Some(&["team:eng".to_string()][..]),
                None,
                None,
                100,
                0,
            )
            .await
            .unwrap();
        assert_eq!(got.len(), 1, "[{name}] 无星精确等值");

        // 可见列表 + 前缀组合（preflight A2）：bob 视角 `personal:*`
        // ——前缀扩候选到 alice+bob，行级照判只见本人
        let view = ScopeView::new("bob", b.list_acl().await.unwrap(), Vec::new(), Vec::new());
        let got = b
            .list_memories_ranged(
                None,
                None,
                Some(&["personal:*".to_string()][..]),
                None,
                None,
                None,
                Some(&view),
                None,
                false,
                None,
                MemoryOrder::ModifiedAtDesc,
                100,
                0,
            )
            .await
            .unwrap();
        let scopes: Vec<&str> = got.iter().map(|m| m.scope.as_str()).collect();
        assert_eq!(scopes, vec!["personal:bob"], "[{name}] 前缀+行级ACL组合");

        // knn 前缀：查询贴 team:ops（被滤），前缀 team:eng* 召回
        // team:eng 三条（合格子树）
        let f = KnnFilter {
            type_: None,
            scope: Some(vec!["team:eng*".into()]),
            statuses: vec![MemoryStatus::Active],
        };
        let hits = b.knn(&[0.9f32, 0.2], 5, &f).await.unwrap();
        let mut scopes: Vec<String> = Vec::new();
        for (id, _) in &hits {
            if let Some(m) = b.get_memory_quiet(id).await.unwrap() {
                scopes.push(m.scope.clone());
            }
        }
        scopes.sort();
        scopes.dedup();
        assert_eq!(
            scopes,
            vec![
                "team:eng".to_string(),
                "team:eng:be".to_string(),
                "team:eng:fe".to_string()
            ],
            "[{name}] knn 前缀候选同语义"
        );

        // 纯星 → Invalid（两后端同 400 语义）
        let err = b
            .list_memories(None, None, Some(&["*".to_string()][..]), None, None, 10, 0)
            .await
            .unwrap_err();
        assert!(
            matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Invalid(_))),
            "[{name}] 纯星应 Invalid：{err:#}"
        );
        let err = b
            .knn(
                &[0.9f32, 0.2],
                3,
                &KnnFilter {
                    type_: None,
                    scope: Some(vec!["*".into()]),
                    statuses: vec![MemoryStatus::Active],
                },
            )
            .await
            .unwrap_err();
        assert!(
            matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Invalid(_))),
            "[{name}] knn 纯星应 Invalid：{err:#}"
        );
    }
}

// ---- type/scope 多值——列表 SQL / knn / tantivy 三面双后端等价 ----

// ---- not_type/not_scope 布尔 NOT 排除——
//      双后端等价（语料与集合级口径同多值形态；knn 前置不扩展
//      KnnFilter，向量候选经融合管线候选面后滤，故无 knn 直查段）----

// ---- created_at 时间区间（双后端，trait 面） ----

/// 时间语料播种（双后端同序）：按插入序落 5 条——a(team:eng:be/
/// active)、b(team:ops/active)、c(personal:alice/active)、d
/// (personal:bob/active)、e(team:eng:be/pending)；行间 sleep 2ms
/// （PG µs 精度下确定性分隔），返回 (tag, id, created_at) 按插入序，
/// 插入序 = created_at 严格升序作前置断言。
async fn seed_time_corpus(b: &Arc<dyn StoreBackend>) -> Vec<(char, String, String)> {
    let plan = [
        ('a', "team:eng:be", MemoryStatus::Active),
        ('b', "team:ops", MemoryStatus::Active),
        ('c', "personal:alice", MemoryStatus::Active),
        ('d', "personal:bob", MemoryStatus::Active),
        ('e', "team:eng:be", MemoryStatus::Pending),
    ];
    let mut out = Vec::new();
    for (tag, sc, st) in plan {
        let mut m = nm(&format!("时间等价正文{tag}"));
        m.scope = sc.to_string();
        m.status = st;
        let mem = b.add_memory(&m).await.unwrap();
        out.push((tag, mem.id, mem.created_at));
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    }
    for w in out.windows(2) {
        assert!(w[0].2 < w[1].2, "前置：插入序 = created_at 严格升序");
    }
    out
}

/// 双后端各按自身行取界（序数边界）：闭区间两端恰好命中、+08:00 与
/// Z 同时刻同结果集、分页精确、与 scope 前缀/status/行级 ACL 的 AND
/// 组合。严格同数据同参数的跨后端等价由
/// [`time_range_strict_same_data_same_params`] 锁定。
#[tokio::test]
async fn time_range_closed_boundaries_combinations_across_backends() {
    use crate::backend::{ScopeView, TimeRange};
    let h = harness().await;
    for (name, b) in &h.cases {
        let seed = seed_time_corpus(b).await;
        let created_of =
            |tag: char| -> String { seed.iter().find(|(t, _, _)| *t == tag).unwrap().2.clone() };
        let tags_of = |ms: &[Memory]| -> Vec<char> {
            let mut v: Vec<char> = ms
                .iter()
                .map(|m| seed.iter().find(|(_, id, _)| *id == m.id).unwrap().0)
                .collect();
            v.sort_unstable();
            v
        };

        // since = b 的 created_at：闭下界恰好命中 b（a 更早被剔）
        let r = TimeRange::parse_opt(Some(created_of('b').as_str()), None)
            .unwrap()
            .unwrap();
        let got = b
            .list_memories_ranged(
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                Some(&r),
                false,
                None,
                MemoryOrder::ModifiedAtDesc,
                100,
                0,
            )
            .await
            .unwrap();
        assert_eq!(
            tags_of(&got),
            vec!['b', 'c', 'd', 'e'],
            "[{name}] since 闭下界恰好命中"
        );

        // until = b 的 created_at：闭上界恰好命中 b
        let r_until = TimeRange::parse_opt(None, Some(created_of('b').as_str()))
            .unwrap()
            .unwrap();
        let got = b
            .list_memories_ranged(
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                Some(&r_until),
                false,
                None,
                MemoryOrder::ModifiedAtDesc,
                100,
                0,
            )
            .await
            .unwrap();
        assert_eq!(
            tags_of(&got),
            vec!['a', 'b'],
            "[{name}] until 闭上界恰好命中"
        );

        // 跨时区等价：b 时刻的 +08:00 表达 → 同一结果集
        let cst = chrono::DateTime::parse_from_rfc3339(&created_of('b'))
            .unwrap()
            .with_timezone(&chrono::FixedOffset::east_opt(8 * 3600).unwrap())
            .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        assert!(cst.ends_with("+08:00"), "[{name}] 前置：+08:00 形态");
        let r_cst = TimeRange::parse_opt(Some(cst.as_str()), None)
            .unwrap()
            .unwrap();
        let got_cst = b
            .list_memories_ranged(
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                Some(&r_cst),
                false,
                None,
                MemoryOrder::ModifiedAtDesc,
                100,
                0,
            )
            .await
            .unwrap();
        let got_z = b
            .list_memories_ranged(
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                Some(&r),
                false,
                None,
                MemoryOrder::ModifiedAtDesc,
                100,
                0,
            )
            .await
            .unwrap();
        assert_eq!(
            tags_of(&got_cst),
            tags_of(&got_z),
            "[{name}] +08:00 与 Z 同时刻同结果集"
        );

        // 分页精确：since=b 行集按 modified_at DESC = [e,d,c,b]，
        // limit=2 offset=1 → {c,d}
        let got = b
            .list_memories_ranged(
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                Some(&r),
                false,
                None,
                MemoryOrder::ModifiedAtDesc,
                2,
                1,
            )
            .await
            .unwrap();
        assert_eq!(
            tags_of(&got),
            vec!['c', 'd'],
            "[{name}] 时间过滤下的分页窗口"
        );

        // 组合：scope 前缀 + since（team:eng* 子树内 ≥b 只剩 e）
        let got = b
            .list_memories_ranged(
                None,
                None,
                Some(&["team:eng*".to_string()][..]),
                None,
                None,
                None,
                None,
                Some(&r),
                false,
                None,
                MemoryOrder::ModifiedAtDesc,
                100,
                0,
            )
            .await
            .unwrap();
        assert_eq!(tags_of(&got), vec!['e'], "[{name}] 前缀 + 时间 AND");
        // 组合：+ status=Active → e 是 pending → 空
        let got = b
            .list_memories_ranged(
                None,
                Some(&MemoryStatus::Active),
                Some(&["team:eng*".to_string()][..]),
                None,
                None,
                None,
                None,
                Some(&r),
                false,
                None,
                MemoryOrder::ModifiedAtDesc,
                100,
                0,
            )
            .await
            .unwrap();
        assert!(got.is_empty(), "[{name}] 前缀 + Active + 时间 AND");
        // 组合：行级 ACL（bob 视角）+ since → c(personal:alice) 不可见
        let view = ScopeView::new("bob", b.list_acl().await.unwrap(), Vec::new(), Vec::new());
        let got = b
            .list_memories_ranged(
                None,
                None,
                None,
                None,
                None,
                None,
                Some(&view),
                Some(&r),
                false,
                None,
                MemoryOrder::ModifiedAtDesc,
                100,
                0,
            )
            .await
            .unwrap();
        assert_eq!(
            tags_of(&got),
            vec!['b', 'd', 'e'],
            "[{name}] 行级 ACL + 时间 AND"
        );
    }
}

/// **同数据同参数同结果集**（双后端等价的严格形态）：两库各播 4 行
/// 后把 created_at/modified_at 钉到**同一定值序列**（直接 SQL，
/// µs 对齐形态——PG TIMESTAMPTZ 精度；sqlite 读回同串），同一
/// TimeRange 参数下断言**逐位相同**的结果序列（含 +08:00 形态参数
/// 与 Z 形态参数同结果）。
#[tokio::test]
async fn time_range_strict_same_data_same_params() {
    use crate::backend::TimeRange;
    // 定值序列（µs 对齐；modified_at 同值 → 结果序由 id ASC 次序键定）
    let pins = [
        ('a', "2026-11-10T00:00:00.000000000Z"),
        ('b', "2026-11-11T12:00:00.000000000Z"),
        ('c', "2026-11-12T00:00:00.000000000Z"),
        ('d', "2026-11-13T00:00:00.000000000Z"),
    ];

    // sqlite：自建库（in-module 私有字段直访钉值）
    {
        let dir = tempfile::tempdir().unwrap();
        let s = SqliteStore::open_with_dims(&dir.path().join("l.db"), 2).unwrap();
        let mut ids: Vec<(char, String)> = Vec::new();
        for (tag, _) in pins {
            let mut m = nm(&format!("严格等价正文{tag}"));
            m.status = MemoryStatus::Active;
            let mem = s.add_memory(&m).unwrap();
            ids.push((tag, mem.id));
        }
        // 钉值走旁路连接（SqliteStore.inner 对 pg 模块私有；WAL 态
        // 多连接并发写合法，store 空闲无锁竞争）
        {
            let conn = rusqlite::Connection::open(dir.path().join("l.db")).unwrap();
            for (tag, ts) in pins.iter() {
                let id = &ids.iter().find(|(t, _)| t == tag).unwrap().1;
                conn.execute(
                    "UPDATE memories SET created_at = ?1, modified_at = ?1, occurred_at = ?1 WHERE id = ?2",
                    rusqlite::params![ts, id],
                )
                .unwrap();
            }
        }
        let b = std::sync::Arc::new(s) as std::sync::Arc<dyn StoreBackend>;
        // since=b until=c（闭区间）→ {b,c}，序 = id ASC = 插入序
        let r = TimeRange::parse_opt(
            Some("2026-11-11T12:00:00.000000000Z"),
            Some("2026-11-12T00:00:00.000000000Z"),
        )
        .unwrap()
        .unwrap();
        let got = b
            .list_memories_ranged(
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                Some(&r),
                false,
                None,
                MemoryOrder::ModifiedAtDesc,
                10,
                0,
            )
            .await
            .unwrap();
        let seq: Vec<String> = got.iter().map(|m| m.id.clone()).collect();
        // 序 = modified_at DESC（钉值 c 晚于 b → c 在前）
        let expect: Vec<String> = ['c', 'b']
            .iter()
            .map(|t| ids.iter().find(|(g, _)| g == t).unwrap().1.clone())
            .collect();
        assert_eq!(seq, expect, "[sqlite] 闭区间 {{b..=c}} 逐位一致");
        // 读回钉值无损（sqlite 串形态原样；got[0] = c，DESC 序首位）
        assert_eq!(got[0].created_at, "2026-11-12T00:00:00.000000000Z");
    }

    // pg：pg_only（未设 DSN → 本用例跳过 PG 侧，sqlite 侧已断言）
    if let Some(case) = pg_only().await {
        let pg = &case.store;
        let mut ids: Vec<(char, String)> = Vec::new();
        for (tag, _) in pins {
            let mut m = nm(&format!("严格等价正文{tag}"));
            m.status = MemoryStatus::Active;
            let mem = pg.add_memory(&m).await.unwrap();
            ids.push((tag, mem.id));
        }
        for (tag, ts) in pins.iter() {
            let id = &ids.iter().find(|(t, _)| t == tag).unwrap().1;
            sqlx::query(
                "UPDATE memories SET created_at = $1::timestamptz, modified_at = $1::timestamptz, occurred_at = $1::timestamptz WHERE id = $2",
            )
                .bind(ts)
                .bind(id)
                .execute(&pg.pool)
                .await
                .unwrap();
        }
        let b = std::sync::Arc::new(pg.clone()) as std::sync::Arc<dyn StoreBackend>;
        // 同参数（Z 形态）
        let r = TimeRange::parse_opt(
            Some("2026-11-11T12:00:00.000000000Z"),
            Some("2026-11-12T00:00:00.000000000Z"),
        )
        .unwrap()
        .unwrap();
        let got = b
            .list_memories_ranged(
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                Some(&r),
                false,
                None,
                MemoryOrder::ModifiedAtDesc,
                10,
                0,
            )
            .await
            .unwrap();
        let seq: Vec<String> = got.iter().map(|m| m.id.clone()).collect();
        // 序 = modified_at DESC（钉值 c 晚于 b → c 在前；与 sqlite 同序）
        let expect: Vec<String> = ['c', 'b']
            .iter()
            .map(|t| ids.iter().find(|(g, _)| g == t).unwrap().1.clone())
            .collect();
        assert_eq!(seq, expect, "[pg] 闭区间 {{b..=c}} 逐位一致");
        // 同参数（+08:00 形态，b+8h=20:00+08:00）→ 同结果
        let r_cst = TimeRange::parse_opt(
            Some("2026-11-11T20:00:00.000000000+08:00"),
            Some("2026-11-12T08:00:00.000000000+08:00"),
        )
        .unwrap()
        .unwrap();
        let got_cst = b
            .list_memories_ranged(
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                Some(&r_cst),
                false,
                None,
                MemoryOrder::ModifiedAtDesc,
                10,
                0,
            )
            .await
            .unwrap();
        assert_eq!(
            got_cst.iter().map(|m| m.id.clone()).collect::<Vec<_>>(),
            seq,
            "[pg] +08:00 与 Z 同时刻同结果集"
        );
        // 读回钉值（PG µs 精度 → 定宽纳秒串同值，µs 对齐无损；c 在 DESC 首）
        assert_eq!(got[0].created_at, "2026-11-12T00:00:00.000000000Z");
    }
}

/// R1（亚 µs 下界跨后端一致，fix 回合）：钉一行在整 µs（两后端同值
/// 同向量），since = 行 + 789ns——sqlx 对 `DateTime` 的 floor 编码曾使
/// PG 的 SQL 路误含该行（sqlite 字典序正确排除，PG 内部 knn（含）与
/// BM25 retain（不含）也互不一致）；`since_dt` 的 µs 向上取整后列表
/// 与 knn、两后端同判排除。对照组：since = 行原值（µs 对齐闭区间恰好
/// 命中）、until = 行 - 789ns（floor 收紧上界与字典序同向，同排除）。
async fn sub_us_checks(b: &Arc<dyn StoreBackend>, row_id: &str, name: &str) {
    use crate::backend::{KnnFilter, TimeRange};
    const PIN: &str = "2026-11-18T00:00:00.000000000Z";
    const SINCE_ABOVE: &str = "2026-11-18T00:00:00.000000789Z";
    const UNTIL_BELOW: &str = "2026-11-17T23:59:59.999999211Z";

    // 列表：since = 行 + 789ns → 空（R1 修复的分歧点）
    let r = TimeRange::parse_opt(Some(SINCE_ABOVE), None)
        .unwrap()
        .unwrap();
    let got = b
        .list_memories_ranged(
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            Some(&r),
            false,
            None,
            MemoryOrder::ModifiedAtDesc,
            10,
            0,
        )
        .await
        .unwrap();
    assert!(got.is_empty(), "[{name}] since=行+789ns 应排除：{got:?}");

    // +08:00 形态同判（归一同串 → 同一绑定值）
    let r = TimeRange::parse_opt(Some("2026-11-18T08:00:00.000000789+08:00"), None)
        .unwrap()
        .unwrap();
    let got = b
        .list_memories_ranged(
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            Some(&r),
            false,
            None,
            MemoryOrder::ModifiedAtDesc,
            10,
            0,
        )
        .await
        .unwrap();
    assert!(got.is_empty(), "[{name}] +08:00 形态同判排除");

    // 对照：since = 行原值（µs 对齐）→ 闭区间恰好命中
    let r = TimeRange::parse_opt(Some(PIN), None).unwrap().unwrap();
    let got = b
        .list_memories_ranged(
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            Some(&r),
            false,
            None,
            MemoryOrder::ModifiedAtDesc,
            10,
            0,
        )
        .await
        .unwrap();
    assert_eq!(got.len(), 1, "[{name}] µs 对齐闭下界恰好命中");
    assert_eq!(got[0].id, row_id);

    // knn：since = 行 + 789ns → 空（SQL 下推路与列表同判）
    let f = KnnFilter::visible();
    let r = TimeRange::parse_opt(Some(SINCE_ABOVE), None)
        .unwrap()
        .unwrap();
    let hits = b
        .knn_ranged(&[0.1f32, 0.99], 1, &f, Some(&r))
        .await
        .unwrap();
    assert!(hits.is_empty(), "[{name}] knn 同判排除：{hits:?}");
    // 对照：since = 行原值 → 召回
    let r = TimeRange::parse_opt(Some(PIN), None).unwrap().unwrap();
    let hits = b
        .knn_ranged(&[0.1f32, 0.99], 1, &f, Some(&r))
        .await
        .unwrap();
    assert_eq!(
        hits.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(),
        vec![row_id],
        "[{name}] µs 对齐闭下界 knn 命中"
    );

    // until = 行 - 789ns → 空（floor 收紧上界与字典序同向，
    // 两后端本就一致——不取整的对照组）
    let r = TimeRange::parse_opt(None, Some(UNTIL_BELOW))
        .unwrap()
        .unwrap();
    let got = b
        .list_memories_ranged(
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            Some(&r),
            false,
            None,
            MemoryOrder::ModifiedAtDesc,
            10,
            0,
        )
        .await
        .unwrap();
    assert!(got.is_empty(), "[{name}] until=行-789ns 同判排除");
}

#[tokio::test]
async fn time_range_sub_microsecond_since_consistent_across_backends() {
    // sqlite：自建库 + 旁路连接钉整 µs + 向量
    {
        let dir = tempfile::tempdir().unwrap();
        let s = SqliteStore::open_with_dims(&dir.path().join("l.db"), 2).unwrap();
        let mut m = nm("亚微秒等价正文甲");
        m.status = MemoryStatus::Active;
        let row = s.add_memory(&m).unwrap();
        let conn = rusqlite::Connection::open(dir.path().join("l.db")).unwrap();
        conn.execute(
            "UPDATE memories SET created_at = ?1, modified_at = ?1, occurred_at = ?1 WHERE id = ?2",
            rusqlite::params!["2026-11-18T00:00:00.000000000Z", row.id],
        )
        .unwrap();
        drop(conn);
        s.upsert_vector(&row.id, 2, &[0.1, 0.99]).unwrap();
        sub_us_checks(
            &(std::sync::Arc::new(s) as Arc<dyn StoreBackend>),
            &row.id,
            "sqlite",
        )
        .await;
    }
    // pg：pg_only + 同钉值同向量
    if let Some(case) = pg_only().await {
        let pg = &case.store;
        let mut m = nm("亚微秒等价正文甲");
        m.status = MemoryStatus::Active;
        let row = pg.add_memory(&m).await.unwrap();
        sqlx::query(
            "UPDATE memories SET created_at = $1::timestamptz, modified_at = $1::timestamptz, occurred_at = $1::timestamptz WHERE id = $2",
        )
        .bind("2026-11-18T00:00:00.000000000Z")
        .bind(&row.id)
        .execute(&pg.pool)
        .await
        .unwrap();
        pg.upsert_vector(&row.id, 2, &[0.1, 0.99]).await.unwrap();
        sub_us_checks(
            &(std::sync::Arc::new(pg.clone()) as Arc<dyn StoreBackend>),
            &row.id,
            "pg",
        )
        .await;
    }
}

/// 混合大小写 scope 两态：模型门只放行小写
/// `personal:`/`team:` 前缀，库内混合大小写行只能来自门外直写（历史
/// 数据/旁路 SQL）——语料经直 UPDATE 种入。substr 等值谓词（PG 本就
/// 逐字节）下 `Personal:alice` ≠ personal 前缀 → 对无行用户可见
/// （非私有）；`personal:alice` 小写态照旧收口（本人/显式行外不可见）。
/// 与 sqlite.rs 白盒版 + 内存版 `ScopeView` 三面同判。
#[tokio::test]
async fn pg_list_memories_ranged_view_mixed_case_scope_is_not_personal() {
    let Some(case) = pg_only().await else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，混合大小写用例跳过");
        return;
    };
    let s = &case.store;
    let mut lower = nm("大小写两态锚点：小写正门写入");
    lower.scope = "personal:alice".into();
    let lower = s.add_memory(&lower).await.unwrap();
    let mut mixed = nm("大小写两态锚点：混合大小写门外直写");
    mixed.scope = "team:x".into();
    let mixed = s.add_memory(&mixed).await.unwrap();
    sqlx::query("UPDATE memories SET scope = 'Personal:alice' WHERE id = $1")
        .bind(&mixed.id)
        .execute(&s.pool)
        .await
        .unwrap();

    let view = crate::backend::ScopeView::new("bob", Vec::new(), Vec::new(), Vec::new());
    let vis = s
        .list_memories_ranged(
            None,
            None,
            None,
            None,
            None,
            None,
            Some(&view),
            None,
            false,
            None,
            MemoryOrder::ModifiedAtDesc,
            10,
            0,
        )
        .await
        .unwrap();
    let got: Vec<&str> = vis.iter().map(|m| m.scope.as_str()).collect();
    assert!(
        got.contains(&"Personal:alice"),
        "混合大小写 scope 非 personal 前缀应可见（got {got:?}）"
    );
    assert!(
        !got.contains(&"personal:alice"),
        "小写 personal:alice 无行不可见"
    );
    // SQL 谓词 vs 内存版逐行一致
    for m in &s
        .list_memories(None, None, None, None, None, 10, 0)
        .await
        .unwrap()
    {
        assert_eq!(
            vis.iter().any(|v| v.id == m.id),
            view.is_visible(&m.scope),
            "SQL 谓词与内存版对 scope {} 应一致",
            m.scope
        );
    }
    // 对照：小写态本人可见（alice 视角，无 ACL 行）
    let alice = crate::backend::ScopeView::new("alice", Vec::new(), Vec::new(), Vec::new());
    let a_vis = s
        .list_memories_ranged(
            None,
            None,
            None,
            None,
            None,
            None,
            Some(&alice),
            None,
            false,
            None,
            MemoryOrder::ModifiedAtDesc,
            10,
            0,
        )
        .await
        .unwrap();
    assert!(a_vis.iter().any(|m| m.id == lower.id), "本人 personal 可见");
}

/// tags 多值过滤双后端等价（M99）：列表内 OR（行 `tags` 数组任一
/// 命中即过，精确等值）、跨字段 AND（与 type 组合）、无命中空集、
/// None 不过滤；分页窗口在过滤后行集上取。
#[tokio::test]
async fn list_memories_ranged_tags_filter_equivalent_across_backends() {
    let h = harness().await;
    for (name, b) in &h.cases {
        // 三行语料：tags 两行 + type 组合一行（tags+type AND 用）
        let mut ids: Vec<(char, String)> = Vec::new();
        for (tag, tags, type_) in [
            (
                'a',
                vec!["rust".to_string()],
                lingtai_types::model::MemoryType::Semantic,
            ),
            (
                'b',
                vec!["rust".to_string(), "lingtai".to_string()],
                lingtai_types::model::MemoryType::Semantic,
            ),
            (
                'c',
                vec!["python".to_string()],
                lingtai_types::model::MemoryType::Episodic,
            ),
        ] {
            let mut m = nm(&format!("tags 等价正文{tag}"));
            m.tags = tags;
            m.type_ = type_;
            let mem = b.add_memory(&m).await.unwrap();
            ids.push((tag, mem.id));
        }
        let id_of =
            |tag: char| -> String { ids.iter().find(|(t, _)| *t == tag).unwrap().1.clone() };
        let seq_of = |ms: &[Memory]| -> Vec<String> {
            let mut v: Vec<String> = ms.iter().map(|m| m.id.clone()).collect();
            v.sort();
            v
        };

        // 单值命中：tags=rust → {a,b}（插入序 = modified_at 同值 → id ASC）
        let got = b
            .list_memories_ranged(
                None,
                None,
                None,
                None,
                None,
                Some(&["rust".to_string()][..]),
                None,
                None,
                false,
                None,
                MemoryOrder::ModifiedAtDesc,
                100,
                0,
            )
            .await
            .unwrap();
        assert_eq!(
            seq_of(&got),
            {
                let mut v = vec![id_of('a'), id_of('b')];
                v.sort();
                v
            },
            "[{name}] 单值 tags=rust 命中两行"
        );

        // 多值 OR：tags=rust,python → 全部三行（任一命中）
        let got = b
            .list_memories_ranged(
                None,
                None,
                None,
                None,
                None,
                Some(&["rust".to_string(), "python".to_string()][..]),
                None,
                None,
                false,
                None,
                MemoryOrder::ModifiedAtDesc,
                100,
                0,
            )
            .await
            .unwrap();
        assert_eq!(
            seq_of(&got),
            {
                let mut v = vec![id_of('a'), id_of('b'), id_of('c')];
                v.sort();
                v
            },
            "[{name}] 多值 OR 任一命中"
        );

        // 无命中空集
        let got = b
            .list_memories_ranged(
                None,
                None,
                None,
                None,
                None,
                Some(&["missing".to_string()][..]),
                None,
                None,
                false,
                None,
                MemoryOrder::ModifiedAtDesc,
                100,
                0,
            )
            .await
            .unwrap();
        assert!(got.is_empty(), "[{name}] 无命中空集");

        // 跨字段 AND：type=semantic + tags=rust → {a,b}（c 虽有 python 但 episodic）
        let got = b
            .list_memories_ranged(
                Some(&[lingtai_types::model::MemoryType::Semantic][..]),
                None,
                None,
                None,
                None,
                Some(&["rust".to_string(), "python".to_string()][..]),
                None,
                None,
                false,
                None,
                MemoryOrder::ModifiedAtDesc,
                100,
                0,
            )
            .await
            .unwrap();
        assert_eq!(
            seq_of(&got),
            {
                let mut v = vec![id_of('a'), id_of('b')];
                v.sort();
                v
            },
            "[{name}] tags 与 type AND 组合"
        );

        // None 不过滤（全量三行）
        let got = b
            .list_memories_ranged(
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                false,
                None,
                MemoryOrder::ModifiedAtDesc,
                100,
                0,
            )
            .await
            .unwrap();
        assert_eq!(got.len(), 3, "[{name}] None 不过滤全量");
    }
}

/// sources 前缀过滤双后端等价（M108 transcript 反查）：逐字节字符窗
/// substr(1, len(prefix)) = prefix（非 LIKE，无通配语义）；数组内任一
/// 元素命中即过（EXISTS json 遍历）；与 status/view/分页正交组合；
/// session 同名前缀边界（s-1 vs s-1-else）不命中。
#[tokio::test]
async fn list_memories_by_source_equivalent_across_backends() {
    let h = harness().await;
    use crate::backend::ScopeView;
    for (name, b) in &h.cases {
        // 四行语料（hash16 段 16 字符，沿真实指针形态）：
        // a 命中 + 干扰指针（多元素数组）、b 同前缀异 hash、
        // c session 边界（s-1-else 前十四字符是 `lt:t:mac1:s-1-`，尾字符非 `:`）、
        // d 异机不命中
        let corpus: [(char, Vec<String>); 4] = [
            (
                'a',
                vec![
                    "lt:t:mac1:s-1:aaaaaaaaaaaaaaaa".to_string(),
                    "lt:e:zzzcluster".to_string(),
                ],
            ),
            ('b', vec!["lt:t:mac1:s-1:bbbbbbbbbbbbbbbb".to_string()]),
            ('c', vec!["lt:t:mac1:s-1-else:cccccccccccccccc".to_string()]),
            ('d', vec!["lt:t:mac9:s-9:dddddddddddddddd".to_string()]),
        ];
        let mut ids: Vec<(char, String)> = Vec::new();
        for (tag, sources) in corpus {
            let mut m = nm(&format!("by_source 等价正文{tag}"));
            m.sources = sources;
            let mem = b.add_memory(&m).await.unwrap();
            ids.push((tag, mem.id));
        }
        let id_of =
            |tag: char| -> String { ids.iter().find(|(t, _)| *t == tag).unwrap().1.clone() };
        let sorted2 = |x: String, y: String| -> Vec<String> {
            let mut v = vec![x, y];
            v.sort();
            v
        };

        // 前缀命中：lt:t:mac1:s-1: → {a,b}，返回序 = id ASC（窄方法契约序）
        let got = b
            .list_memories_by_source("lt:t:mac1:s-1:", None, None, 100, 0)
            .await
            .unwrap();
        assert_eq!(
            got.iter().map(|m| m.id.clone()).collect::<Vec<_>>(),
            sorted2(id_of('a'), id_of('b')),
            "[{name}] 前缀命中 a、b 两行且 id ASC"
        );

        // session 边界：s-1- 前缀仅命中 c（a/b 第 14 字符是 `:` 非 `-`）——
        // 逐字节等值窗不因 `s-1` 是 `s-1-else` 的前缀而连带
        let got = b
            .list_memories_by_source("lt:t:mac1:s-1-", None, None, 100, 0)
            .await
            .unwrap();
        assert_eq!(got.len(), 1, "[{name}] s-1- 仅命中 c");
        assert_eq!(got[0].id, id_of('c'), "[{name}] 命中行是 c");

        // 数组任一元素命中（EXISTS 语义）：lt:e: → 仅 a
        let got = b
            .list_memories_by_source("lt:e:", None, None, 100, 0)
            .await
            .unwrap();
        assert_eq!(got.len(), 1, "[{name}] lt:e: 仅 a");
        assert_eq!(got[0].id, id_of('a'), "[{name}] 数组任一元素命中");

        // 无命中空集
        let got = b
            .list_memories_by_source("lt:t:mac1:s-none:", None, None, 100, 0)
            .await
            .unwrap();
        assert!(got.is_empty(), "[{name}] 无命中空集");

        // status 组合：nm 默认 Pending——Active 臂空、Pending 臂命中
        let got = b
            .list_memories_by_source("lt:t:mac1:s-1:", None, Some(&MemoryStatus::Active), 100, 0)
            .await
            .unwrap();
        assert!(got.is_empty(), "[{name}] status=Active 空");
        let got = b
            .list_memories_by_source("lt:t:mac1:s-1:", None, Some(&MemoryStatus::Pending), 100, 0)
            .await
            .unwrap();
        assert_eq!(got.len(), 2, "[{name}] status=Pending 命中两行");

        // view 门正反例：本人 hjx（scope=personal:hjx）命中、他人 bob 空集
        let me = ScopeView::new("hjx", Vec::new(), Vec::new(), Vec::new());
        let got = b
            .list_memories_by_source("lt:t:mac1:s-1:", Some(&me), None, 100, 0)
            .await
            .unwrap();
        assert_eq!(got.len(), 2, "[{name}] 本人 view 命中");
        let other = ScopeView::new("bob", Vec::new(), Vec::new(), Vec::new());
        let got = b
            .list_memories_by_source("lt:t:mac1:s-1:", Some(&other), None, 100, 0)
            .await
            .unwrap();
        assert!(got.is_empty(), "[{name}] 他人 view 空集");

        // 分页窗在过滤后行集上取：limit=1 取窗
        let got = b
            .list_memories_by_source("lt:t:mac1:s-1:", None, None, 1, 0)
            .await
            .unwrap();
        assert_eq!(got.len(), 1, "[{name}] limit=1 单行");
        let first = got[0].id.clone();
        let got = b
            .list_memories_by_source("lt:t:mac1:s-1:", None, None, 1, 1)
            .await
            .unwrap();
        assert_eq!(got.len(), 1, "[{name}] offset=1 单行");
        assert_ne!(got[0].id, first, "[{name}] 分页窗口推进");
    }
}

/// 排序键与行数计数双后端等价（M113/R7-I②③）：五序白名单行序两
/// 后端逐位相等（恒附 `id ASC` tie-break；同刻毫秒差语料下 created_at
/// 序 = 写入序，CreatedDesc/Asc 互为镜像互锁）；count 同过滤栈与
/// list 同参长度一致（分页 total = 过滤后行集大小——窗口元数据不
/// 漂移）；TTL 过期滤行 / source 前缀 / view 行级谓词 / scope 前缀星
/// 语法全部同栈进 count。
#[tokio::test]
async fn memory_order_and_count_equivalent_across_backends() {
    let h = harness().await;
    use crate::backend::ScopeView;
    for (name, b) in &h.cases {
        // 三行置信度阶梯（scope 个人库）+ 一行显式分享 + 一行过期。
        // 行间 sleep 2ms 保证 created_at 严格递增（同毫秒 ULID 随机段
        // 不单调——时间序断言不可依赖 id 序）
        let mut write_order: Vec<String> = Vec::new();
        for (i, conf) in [0.1f64, 0.5, 0.9].into_iter().enumerate() {
            let mut m = nm(&format!("排序语料{i:02}"));
            m.confidence = conf;
            write_order.push(b.add_memory(&m).await.unwrap().id);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let shared = nm_scope("排序语料共享行", "team:eng");
        write_order.push(b.add_memory(&shared).await.unwrap().id);
        std::thread::sleep(std::time::Duration::from_millis(2));
        let mut ttl = nm("排序语料过期行");
        ttl.expires_at =
            Some(crate::backend::normalize_expires_at("2020-01-01T00:00:00Z").unwrap());
        b.add_memory(&ttl).await.unwrap();

        let list =
            |o: MemoryOrder, view: Option<ScopeView>, scopes: Option<Vec<String>>, excl: bool| {
                let b = Arc::clone(b);
                async move {
                    b.list_memories_ranged(
                        None,
                        None,
                        scopes.as_deref(),
                        None,
                        None,
                        None,
                        view.as_ref(),
                        None,
                        excl,
                        None,
                        o,
                        100,
                        0,
                    )
                    .await
                    .unwrap()
                }
            };
        // confidence 阶梯：降序首行 = 0.9、升序首行 = 0.1，且互为镜像
        let desc = list(MemoryOrder::ConfidenceDesc, None, None, true).await;
        let asc = list(MemoryOrder::ConfidenceAsc, None, None, true).await;
        assert_eq!(desc.len(), 4, "[{name}] exclude 过期行后 4 行");
        assert_eq!(desc[0].confidence, 0.9, "[{name}] 降序首行最可信");
        assert_eq!(asc[0].confidence, 0.1, "[{name}] 升序首行最弱");
        let mut rev = desc.clone();
        rev.reverse();
        assert_eq!(
            asc.iter().map(|m| m.id.clone()).collect::<Vec<_>>(),
            rev.iter().map(|m| m.id.clone()).collect::<Vec<_>>(),
            "[{name}] 升降序互为镜像（tie-break 不破阶梯）"
        );
        // created_at 严格递增语料：CreatedDesc = 写入序倒排（4 行——
        // shared 在阶梯后写入，exclude 面含它、只滤过期行）
        let write_rev: Vec<String> = write_order.iter().rev().cloned().collect();
        let cad = list(MemoryOrder::CreatedAtDesc, None, None, true).await;
        assert_eq!(
            cad.iter().map(|m| m.id.clone()).collect::<Vec<_>>(),
            write_rev,
            "[{name}] created_at 降序 = 写入序倒排"
        );
        // ModifiedAtDesc 缺省序与 CreatedDesc 同向（add 时两列同源）
        let mad = list(MemoryOrder::ModifiedAtDesc, None, None, true).await;
        assert_eq!(
            mad.iter().map(|m| m.id.clone()).collect::<Vec<_>>(),
            cad.iter().map(|m| m.id.clone()).collect::<Vec<_>>(),
            "[{name}] modified 缺省序与 created 序同向"
        );

        // count 与 list 同参长度一致（全量面 4 行；过期滤行 3 行）
        let cnt = b
            .count_memories_ranged(
                None, None, None, None, None, None, None, None, true, None, None,
            )
            .await
            .unwrap();
        assert_eq!(cnt, 4, "[{name}] count 全量面（含过期）= 行数");
        let cnt_vis = b
            .count_memories_ranged(
                None, None, None, None, None, None, None, None, false, None, None,
            )
            .await
            .unwrap();
        assert_eq!(cnt_vis, 5, "[{name}] count 全量面（excl=false 不滤）= 5 行");
        // scope 前缀星语法同栈：personal:hjx* → 3
        let cnt_scope = b
            .count_memories_ranged(
                None,
                None,
                Some(&["personal:hjx*".to_string()][..]),
                None,
                None,
                None,
                None,
                None,
                false,
                None,
                None,
            )
            .await
            .unwrap();
        assert_eq!(cnt_scope, 4, "[{name}] scope 前缀星 count 同栈（含过期行）");
        // view 行级谓词同栈：bob（无 ACL 行）只见 team 行
        let bob = ScopeView::new("bob", b.list_acl().await.unwrap(), Vec::new(), Vec::new());
        let cnt_bob = b
            .count_memories_ranged(
                None,
                None,
                None,
                None,
                None,
                None,
                Some(&bob),
                None,
                false,
                None,
                None,
            )
            .await
            .unwrap();
        assert_eq!(cnt_bob, 1, "[{name}] bob view count = team 1 行");
        let list_bob = list(MemoryOrder::ModifiedAtDesc, Some(bob), None, false).await;
        assert_eq!(
            u64::try_from(list_bob.len()).unwrap(),
            cnt_bob,
            "[{name}] list len == count（窗口元数据一致性）"
        );
    }
}

/// `distinct_scopes` 可见性双后端等价（M113/R7-I①）：view None =
/// 全可见字典序升序；普通用户 view 门下不可见 personal 不入候选
/// （facet = 可见数据边界）；limit 截断保序。
#[tokio::test]
async fn distinct_scopes_visibility_equivalent_across_backends() {
    let h = harness().await;
    use crate::backend::ScopeView;
    for (name, b) in &h.cases {
        for sc in ["personal:hjx", "team:eng", "team:ops", "personal:carol"] {
            b.add_memory(&nm_scope("facet 语料行", sc)).await.unwrap();
        }
        // 重复 scope 去重：同 scope 再落一行
        b.add_memory(&nm_scope("facet 语料重复行", "team:eng"))
            .await
            .unwrap();

        // 全可见面：字典序升序去重
        let all = b.distinct_scopes(None, 100).await.unwrap();
        assert_eq!(
            all,
            vec![
                "personal:carol".to_string(),
                "personal:hjx".to_string(),
                "team:eng".to_string(),
                "team:ops".to_string(),
            ],
            "[{name}] 全可见面字典序去重"
        );
        // bob（无 ACL 行）：非 personal 全可见、他人 personal 不可见
        let bob = ScopeView::new("bob", b.list_acl().await.unwrap(), Vec::new(), Vec::new());
        let vis = b.distinct_scopes(Some(&bob), 100).await.unwrap();
        assert_eq!(
            vis,
            vec!["team:eng".to_string(), "team:ops".to_string()],
            "[{name}] view 门 facet = 可见数据边界"
        );
        // limit 截断保序
        let capped = b.distinct_scopes(None, 2).await.unwrap();
        assert_eq!(capped.len(), 2, "[{name}] limit 截断");
        assert_eq!(capped, all[..2].to_vec(), "[{name}] 截断保字典序头");
    }
}
