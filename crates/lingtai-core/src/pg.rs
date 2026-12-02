//! PG 实现已迁 lingtai-store；保路径 shim（重构期过渡）。
//! 门面（Lingtai）依赖的双后端等价用例与 pg_search 主路径用例留 core 侧
//! （经门面组合断言）；PG 夹具助手为 store dual_tests 同源副本。
pub use lingtai_store::pg::*;

#[cfg(test)]
mod facade_tests {
    use super::*;
    use crate::Lingtai;
    use crate::SearchTuning;
    use crate::backend::*;
    use crate::model::*;
    use crate::sqlite::SqliteStore;
    use std::sync::Arc;

    /// 双后端用例集：sqlite 恒在（临时目录隔离，可并行）；pg 仅当
    /// `LINGTAI_TEST_PG_DSN` 已设（未设 → skip-warn，默认路径零依赖 PG）。
    /// 宿主结构持有 TempDir 与串行锁守卫，活到测试结束。
    ///
    /// M16：本容器的既有 PG 夹具全部显式 `bm25_backend = "tantivy"`
    ///（逃生舱 = M16 前现状——该容器无 pg_search，既有断言不动应全绿）；
    /// pg_search 主路径用例走 [`pgsearch_only`]（单容器三库矩阵下 =
    /// `lingtai-pg17-all` @15436 的 lingtai_test 库，
    /// `LINGTAI_TEST_PGSEARCH_DSN` skip-if-missing 门）。
    struct Harness {
        _dir: tempfile::TempDir,
        // M66（修正 M61 R-M61-2 注释语义反）：struct 字段**按声明序** drop
        // （M61 原注释误用局部变量逆序规则）——cases（含 PG 池 = M20 守卫
        // 会话持有者）声明在 _pg_guard **之前**，drop 时池先关、guard 后放
        // （与 M65 PgCase 同向）：半开连接滞留窗口推出互斥区外，下一用例
        // 取锁时旧池连接已先行关闭。
        cases: Vec<(&'static str, Arc<dyn StoreBackend>)>,
        _pg_guard: Option<tokio::sync::MutexGuard<'static, ()>>,
    }

    async fn harness() -> Harness {
        let dir = tempfile::tempdir().unwrap();
        // dims=2 与 PG 侧 connect(dsn, 2) 对齐（KNN 双后端同维度断言）
        let sqlite = SqliteStore::open_with_dims(&dir.path().join("lingtai.db"), 2).unwrap();
        let mut cases = vec![("sqlite", Arc::new(sqlite) as Arc<dyn StoreBackend>)];
        let mut guard = None;
        match std::env::var("LINGTAI_TEST_PG_DSN") {
            Ok(dsn) => {
                let g = PG_GUARD.lock().await;
                let pg = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
                    .await
                    .expect("LINGTAI_TEST_PG_DSN 已设但连接失败");
                pg.truncate_for_test().await.expect("truncate PG 测试表");
                cases.push(("pg", Arc::new(pg) as Arc<dyn StoreBackend>));
                guard = Some(g);
            }
            Err(_) => {
                eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，双后端用例仅跑 sqlite");
            }
        }
        Harness {
            cases,
            _pg_guard: guard,
            _dir: dir,
        }
    }

    /// PG 独有用例宿主（M65，R-M65-1）：字段序裁定 = store 在前、guard 在
    /// 后——struct 字段按声明序 drop，使 store（sqlx 池 = M20 守卫会话持有者）**先于**
    /// PG_GUARD 释放，半开连接滞后窗口（colima 转发断开延迟）结构上被推出
    /// 互斥区外（M61 Harness 字段序同手法；M62 终审 IMP-1 收口）。
    struct PgCase {
        store: PgStore,
        _guard: tokio::sync::MutexGuard<'static, ()>,
    }

    /// PG 独有用例的 setup：同上，但只返回 PG store + 串行锁守卫。
    async fn pg_only() -> Option<PgCase> {
        let dsn = std::env::var("LINGTAI_TEST_PG_DSN").ok()?;
        let g = PG_GUARD.lock().await;
        let store = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
            .await
            .expect("LINGTAI_TEST_PG_DSN 已设但连接失败");
        store.truncate_for_test().await.expect("truncate PG 测试表");
        Some(PgCase { store, _guard: g })
    }

    /// pg_search 主路径用例的 setup（M16，spec §12.12-7）：`LINGTAI_TEST_PGSEARCH_DSN`
    /// skip-if-missing 门（未设 → None，用例跳过 PG 侧断言）。连接固定
    /// `Bm25Backend::PgSearch`（缺省主路径）。串行锁取 [`PG_GUARD`]
    /// （与 tantivy 套同一把）——2026-11-25 单容器三库合并后 connect 所取
    /// M20 守卫 key 跨库可见，独立锁并发会令 M20 守卫断言假红。
    async fn pgsearch_only() -> Option<PgCase> {
        let dsn = std::env::var("LINGTAI_TEST_PGSEARCH_DSN").ok()?;
        let g = PG_GUARD.lock().await;
        let store = PgStore::connect(&dsn, 2, Bm25Backend::PgSearch)
            .await
            .expect("LINGTAI_TEST_PGSEARCH_DSN 已设但连接失败");
        store.truncate_for_test().await.expect("truncate PG 测试表");
        Some(PgCase { store, _guard: g })
    }

    /// pg_search 主路径连接的 **harness 窗口内** 形态（M62 R2 修复）：
    /// 调用方经 [`harness`] 已持 [`PG_GUARD`]（`Harness::_pg_guard` 在场）
    /// 时使用——本函数**不再取进程内锁**（同任务对 tokio Mutex 重入 =
    /// 自死锁，T1 遗留形态），改走 [`PgStore::connect_with_pool_unguarded`]
    /// （M49 api 副本形态：不取实例级 advisory lock，可与 harness 持锁
    /// store 同实例并存）。
    ///
    /// 根因背景（R2，三轮全量并发定锤）：M20 session advisory lock 键固定
    /// 且**实例级**（跨库互斥，「换库隔离」不成立）；且 `drop(PgStore)` 后
    /// 守卫会话经 sqlx 池**异步**关闭——锁释放滞后于 store 生命周期。T1 的
    /// 「pgsearch 先行段（自带锁）→ 释放 → harness 再取锁连接」结构每测
    /// 两次持锁生命周期，第二段连接常撞上第一段（或他测）滞后释放的守卫
    /// 会话 → M20 fail-fast 假红。收口：单测试单 PG_GUARD 窗口 + 单
    /// advisory lock 生命周期（harness store 独占持锁），pgsearch 段以
    /// unguarded 副本并存。
    async fn pgsearch_under_guard() -> Option<PgStore> {
        let dsn = std::env::var("LINGTAI_TEST_PGSEARCH_DSN").ok()?;
        let store = PgStore::connect_with_pool_unguarded(&dsn, 2, 4, Bm25Backend::PgSearch)
            .await
            .expect("LINGTAI_TEST_PGSEARCH_DSN 已设但连接失败");
        store.truncate_for_test().await.expect("truncate PG 测试表");
        Some(store)
    }

    fn nm(body: &str) -> NewMemory {
        NewMemory {
            type_: MemoryType::Episodic,
            scope: "personal:hjx".into(),
            title: Some("t".into()),
            body: body.into(),
            confidence: 0.6,
            status: MemoryStatus::Pending,
            tags: vec!["proj".into()],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
        }
    }

    fn nt(session_id: &str, content: &str) -> NewTranscript {
        NewTranscript {
            owner: "default".into(),
            machine: "mac1".into(),
            project: "p".into(),
            session_id: session_id.into(),
            agent: "claude-code".into(),
            content: content.into(),
            untrusted: false,
        }
    }

    /// M18 Task 1：显式 owner 的转录夹具（nt 的 owner 参数化形态）。
    fn nt_owner(owner: &str, session_id: &str, content: &str) -> NewTranscript {
        NewTranscript {
            owner: owner.into(),
            ..nt(session_id, content)
        }
    }

    /// 快照/恢复工具可用性（缺省 PATH，可经 PG_DUMP_BIN/PG_RESTORE_BIN 覆盖）。
    fn dump_bin() -> String {
        std::env::var("PG_DUMP_BIN").unwrap_or_else(|_| "pg_dump".into())
    }

    fn tool_runs(bin: &str) -> bool {
        std::process::Command::new(bin)
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
    }

    /// 门面经 [`Lingtai::open_with_backend`] 挂真实后端：记忆四状态
    /// （pending/active/conflict/archived）× 新格式前缀翻转矩阵——仅
    /// pending/active → conflict；conflict 跳过不堆版本链；archived 不动；
    /// 无关会话/机器不受扰；事件审计一条。（原「旧格式精确」双查询臂
    /// 已随 2026-12-02 迁移截断移除——旧库不可达。）
    /// 命中 id 集 → scope 键集（升序去重）——跨后端/跨面只比集合，
    /// 不比 BM25 分数与顺序（R-M16-3 集合级口径沿袭）。
    fn m62_scope_keys<I: IntoIterator<Item = String>>(
        id2scope: &std::collections::HashMap<String, String>,
        ids: I,
    ) -> Vec<String> {
        let mut v: Vec<String> = ids
            .into_iter()
            .map(|id| id2scope.get(&id).cloned().unwrap_or_default())
            .collect();
        v.sort();
        v.dedup();
        v
    }

    /// 语料行（过滤矩阵/命中集用）：字段全显式（不复用 `nm` 的缺省——
    /// 矩阵需要交错分布）。
    fn m16m(
        body: &str,
        type_: MemoryType,
        status: MemoryStatus,
        scope: &str,
        title: Option<&str>,
    ) -> NewMemory {
        NewMemory {
            type_,
            scope: scope.into(),
            title: title.map(str::to_string),
            body: body.into(),
            confidence: 0.6,
            status,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
        }
    }

    #[tokio::test]
    async fn invalidate_transcript_memories_matrix_across_backends() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let dir = tempfile::tempdir().unwrap();
            let lt = Lingtai::open_with_backend(dir.path(), Arc::clone(b))
                .await
                .unwrap();

            // 被替换旧记录
            let first = b
                .upsert_transcript_tristate_timed(&nt("s-1", "旧分支内容"), None)
                .await
                .unwrap();
            let old = first.record.clone();

            // 新格式前缀四状态 + 无关前缀 active
            let mut pending = nm("新格式 pending 应失效");
            pending.sources = vec![format!("lt:t:mac1:s-1:{}", "aa".repeat(8))];
            let pending = b.add_memory(&pending).await.unwrap();
            let mut active = nm("新格式 active 应失效");
            active.status = MemoryStatus::Active;
            active.sources = vec![format!("lt:t:mac1:s-1:{}", "bb".repeat(8))];
            let active = b.add_memory(&active).await.unwrap();
            let mut conflict = nm("新格式 conflict 跳过");
            conflict.status = MemoryStatus::Conflict;
            conflict.sources = vec![format!("lt:t:mac1:s-1:{}", "cc".repeat(8))];
            let conflict = b.add_memory(&conflict).await.unwrap();
            let mut archived = nm("新格式 archived 不动");
            archived.status = MemoryStatus::Archived;
            archived.sources = vec![format!("lt:t:mac1:s-1:{}", "dd".repeat(8))];
            let archived = b.add_memory(&archived).await.unwrap();
            let mut other_session = nm("其它会话不受扰");
            other_session.status = MemoryStatus::Active;
            other_session.sources = vec![format!("lt:t:mac1:s-2:{}", "ee".repeat(8))];
            let other_session = b.add_memory(&other_session).await.unwrap();

            let n = lt.invalidate_transcript_memories(&old).await.unwrap();
            assert_eq!(n, 2, "[{name}] pending+active（新格式）");

            // 逐条断言终态与版本链
            async fn expect(
                b: &Arc<dyn StoreBackend>,
                lt: &Lingtai,
                name: &str,
                id: &str,
                status: MemoryStatus,
                versions: usize,
            ) {
                let m = b.get_memory_quiet(id).await.unwrap().unwrap();
                assert_eq!(m.status, status, "[{name}] {id} 终态");
                assert_eq!(
                    lt.versions_of(id).await.unwrap().len(),
                    versions,
                    "[{name}] {id} 版本链行数"
                );
            }
            expect(b, &lt, name, &pending.id, MemoryStatus::Conflict, 1).await;
            expect(b, &lt, name, &active.id, MemoryStatus::Conflict, 1).await;
            expect(b, &lt, name, &conflict.id, MemoryStatus::Conflict, 0).await;
            expect(b, &lt, name, &archived.id, MemoryStatus::Archived, 0).await;
            expect(b, &lt, name, &other_session.id, MemoryStatus::Active, 0).await;

            // 失效快照的 reason/actor 按 R-M14-2
            let v = lt.versions_of(&pending.id).await.unwrap();
            assert_eq!(v[0].1, "capture", "[{name}] actor");
            assert_eq!(
                v[0].2.as_deref(),
                Some(
                    format!(
                        "transcript rewritten: session re-captured (machine={}, session={})",
                        "mac1", "s-1"
                    )
                    .as_str()
                ),
                "[{name}] reason"
            );

            // 事件审计一条（零漂移面之外的新增面；kind/actor/payload）
            let payloads = b
                .latest_event_payloads(&["memories.invalidated".to_string()])
                .await
                .unwrap();
            assert_eq!(payloads.len(), 1, "[{name}]");
            let payload = payloads[0].1.as_ref().expect("[{name}] payload 在场");
            assert_eq!(payload["machine"], "mac1", "[{name}]");
            assert_eq!(payload["session"], "s-1", "[{name}]");
            assert_eq!(payload["overflow"], 0, "[{name}] 无溢出");
            let ids = payload["memory_ids"].as_array().unwrap();
            assert_eq!(ids.len(), 2, "[{name}] 失效条目全列");
            for id in [&pending.id, &active.id] {
                assert!(
                    ids.iter().any(|v| v.as_str() == Some(id.as_str())),
                    "[{name}] {id} 在事件 payload"
                );
            }
        }
    }

    /// 幂等（R-M14-2）：连续两次联动重报，第二次返回 0、版本链行数不增、
    /// 不再落第二条事件；近失前缀（差会话/差机器）不受扰——前缀键语义。
    /// （原「旧格式精确/近失差 id/差日期」臂已随 2026-12-02 迁移截断移除。）
    #[tokio::test]
    async fn invalidate_transcript_memories_idempotent() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let dir = tempfile::tempdir().unwrap();
            let lt = Lingtai::open_with_backend(dir.path(), Arc::clone(b))
                .await
                .unwrap();
            let first = b
                .upsert_transcript_tristate_timed(&nt("s-1", "旧分支内容"), None)
                .await
                .unwrap();
            let old = first.record.clone();

            let mut m = nm("新格式 pending");
            m.sources = vec![format!("lt:t:mac1:s-1:{}", "ff".repeat(8))];
            let m = b.add_memory(&m).await.unwrap();
            // 前缀近失：同 machine 差会话 / 差 machine 同会话
            let mut near_session = nm("近失：差会话");
            near_session.sources = vec![format!("lt:t:mac1:s-9:{}", "aa".repeat(8))];
            let near_session = b.add_memory(&near_session).await.unwrap();
            let mut near_machine = nm("近失：差机器");
            near_machine.sources = vec![format!("lt:t:mac2:s-1:{}", "bb".repeat(8))];
            let near_machine = b.add_memory(&near_machine).await.unwrap();

            let n1 = lt.invalidate_transcript_memories(&old).await.unwrap();
            let v1 = lt.versions_of(&m.id).await.unwrap().len();
            let n2 = lt.invalidate_transcript_memories(&old).await.unwrap();
            let v2 = lt.versions_of(&m.id).await.unwrap().len();
            assert_eq!((n1, n2), (1, 0), "[{name}] 第二次联动零命中");
            assert_eq!((v1, v2), (1, 1), "[{name}] 版本链不堆（幂等铁则）");
            assert_eq!(
                b.get_memory_quiet(&near_session.id)
                    .await
                    .unwrap()
                    .unwrap()
                    .status,
                MemoryStatus::Pending,
                "[{name}] 近失（差会话）不受扰"
            );
            assert_eq!(
                b.get_memory_quiet(&near_machine.id)
                    .await
                    .unwrap()
                    .unwrap()
                    .status,
                MemoryStatus::Pending,
                "[{name}] 近失（差机器）不受扰"
            );

            // 事件恰一条（第二次幂等轮不落）
            let events = b.list_recent_events(10).await.unwrap();
            let count = events
                .iter()
                .filter(|(_, kind, _, _)| kind == "memories.invalidated")
                .count();
            assert_eq!(count, 1, "[{name}] 幂等轮不落第二条事件");
        }
    }

    /// 单视图双表达取命中 id 集（升序返回，便于集合相等断言）：SQL 版
    /// [`StoreBackend::list_memories_ranged`]（谓词下推 WHERE）∪ 内存版
    /// [`Lingtai::hybrid_search_visible`]（融合后逐行 [`ScopeView::is_visible`]，
    /// 同 filter 同 limit）。
    async fn m48_visible_ids(
        b: &Arc<dyn StoreBackend>,
        lt: &Lingtai,
        view: &ScopeView,
    ) -> (Vec<String>, Vec<String>) {
        let mut sql_ids: Vec<String> = b
            .list_memories_ranged(
                None,
                None,
                None,
                None,
                None,
                Some(view),
                None,
                false,
                100,
                0,
            )
            .await
            .unwrap()
            .into_iter()
            .map(|m| m.id)
            .collect();
        sql_ids.sort();
        let mut mem_ids: Vec<String> = lt
            .hybrid_search_visible("甲锚", &MemFilter::default(), view, 100)
            .await
            .unwrap()
            .into_iter()
            .map(|h| h.id)
            .collect();
        mem_ids.sort();
        (sql_ids, mem_ids)
    }

    /// 行级可见谓词四通道双后端 × 双表达等价（M48，spec §2.2）：造数
    /// alice 三条记忆（personal:alice / team:eng:lingtai / project:x）+ bob
    /// 一条（personal:bob，全部含查询锚点「甲锚」），成员行 bob∈team:eng
    /// （reader）、档位行 project:x=private、显式 ACL 行 (project:x, carol,
    /// reader)——每库跑两遍（SQL 版 ∪ 内存版），四路命中 id 集合逐路相等：
    /// - alice 视图：{personal:alice, team:eng:lingtai}（非成员，project:x
    ///   被档位收紧；非成员共享根 internal 兜底照旧可见）；
    /// - bob 视图：{personal:bob, team:eng:lingtai}（成员子树开通道）；
    /// - carol 视图：{team:eng:lingtai, project:x}——brief 断言矩阵的
    ///   `{project:x}` 为「显式行开缝 private 库」的判别高亮：project:x 对
    ///   alice/bob 收紧、独 carol 经显式行可见（行 > 档位，R-M9-6）；完整
    ///   命中集还含非成员共享根的 internal 兜底行（spec §2.2 判定树 ⑤，
    ///   与 T3 内存谓词同构——档位只收紧 private 根子树，不开除其他共享行）；
    /// - 空快照视图（无成员无档位）= 共享 scope 全可见（零漂移对照，design
    ///   §2.4：三表空态 NOT EXISTS 恒真 = 现状 M32 二通道行为）。
    ///
    /// 视图快照由库内派生（与 serve 侧每请求快照同构，Task 5 接线目标）：
    /// ACL 全量（is_visible 内部按 r.user 过滤）、成员行按本人过滤（③ 通道
    /// 不查 user）、private 根 = 档位行两段根全形（[`two_seg_root`]）。
    #[tokio::test]
    async fn visible_predicate_m48_equivalent_across_backends_and_expressions() {
        let h = harness().await;
        use crate::backend::two_seg_root;
        for (name, b) in &h.cases {
            // 记忆面挂在 Lingtai 下（写入同时进底账与 tantivy 索引——内存
            // 检索路需要 BM25 候选；底账行与 SQL 路同一事实源）
            let dir = tempfile::tempdir().unwrap();
            let lt = Lingtai::open_with_backend(dir.path(), Arc::clone(b))
                .await
                .unwrap();

            // 造数（两库同序）：四条记忆全部含锚点
            let mut id_of = std::collections::HashMap::new();
            for (i, sc) in [
                "personal:alice",
                "team:eng:lingtai",
                "project:x",
                "personal:bob",
            ]
            .iter()
            .enumerate()
            {
                let mut m = nm(&format!("甲锚M48谓词正文编号{i:02}，内容互异"));
                m.scope = (*sc).to_string();
                m.status = MemoryStatus::Active;
                let mem = lt.add(m).await.unwrap();
                id_of.insert(*sc, mem.id);
            }
            let ids = |scopes: &[&str]| -> Vec<String> {
                let mut v: Vec<String> = scopes.iter().map(|s| id_of[*s].clone()).collect();
                v.sort();
                v
            };

            // 阶段一（零漂移对照）：成员/档位/ACL 三表全空——空快照视图下
            // 四路相等 = 共享 scope 全可见（他人 personal 照 M32 基线不可见，
            // 非 M48 收口面）；空表 NOT EXISTS 恒真，谓词不漂移
            let empty_view = ScopeView::new("dave", Vec::new(), Vec::new(), Vec::new());
            let (sql_d, mem_d) = m48_visible_ids(b, &lt, &empty_view).await;
            assert_eq!(
                sql_d, mem_d,
                "[{name}] 零漂移对照：SQL 版与内存版逐 id 相等"
            );
            assert_eq!(
                sql_d,
                ids(&["team:eng:lingtai", "project:x"]),
                "[{name}] 空表态 = 共享 scope 全可见（design §2.4 零漂移）"
            );

            // 阶段二：权限行三件（成员 / 档位 / 显式行）
            b.upsert_team_member("team:eng", "bob", Role::Reader)
                .await
                .unwrap();
            b.upsert_scope_meta("project:x", Visibility::Private, None)
                .await
                .unwrap();
            b.set_acl("project:x", "carol", Role::Reader).await.unwrap();

            // 三份视图快照（库内派生，同构 serve 侧取数方式）
            let acl = b.list_acl().await.unwrap();
            let members_of = |user: &str, rows: Vec<TeamMemberRow>| -> Vec<TeamMemberRow> {
                rows.into_iter().filter(|r| r.user == user).collect()
            };
            let all_members = b.list_team_members().await.unwrap();
            let alice_members = members_of("alice", all_members.clone());
            let bob_members = members_of("bob", all_members.clone());
            let carol_members = members_of("carol", all_members.clone());
            let dave_members = members_of("dave", all_members);
            let private_roots: Vec<String> = b
                .list_scope_meta()
                .await
                .unwrap()
                .into_iter()
                .filter(|r| r.visibility == Visibility::Private)
                .map(|r| two_seg_root(&r.scope))
                .collect();

            // alice 视图：本人库 + internal 兜底共享根；project:x 档位收紧
            let alice_view =
                ScopeView::new("alice", acl.clone(), alice_members, private_roots.clone());
            let (sql_a, mem_a) = m48_visible_ids(b, &lt, &alice_view).await;
            assert_eq!(sql_a, mem_a, "[{name}] alice 视图：SQL 版与内存版相等");
            assert_eq!(
                sql_a,
                ids(&["personal:alice", "team:eng:lingtai"]),
                "[{name}] alice：project:x 收紧（非成员无通道开缝）"
            );

            // bob 视图：成员通道子树命中 team:eng:lingtai
            let bob_view = ScopeView::new("bob", acl.clone(), bob_members, private_roots.clone());
            let (sql_b, mem_b) = m48_visible_ids(b, &lt, &bob_view).await;
            assert_eq!(sql_b, mem_b, "[{name}] bob 视图：SQL 版与内存版相等");
            assert_eq!(
                sql_b,
                ids(&["personal:bob", "team:eng:lingtai"]),
                "[{name}] bob：成员子树可见 + project:x 收紧"
            );

            // carol 视图：显式行开缝 private 库（行 > 档位）+ internal 兜底
            let carol_view =
                ScopeView::new("carol", acl.clone(), carol_members, private_roots.clone());
            let (sql_c, mem_c) = m48_visible_ids(b, &lt, &carol_view).await;
            assert_eq!(sql_c, mem_c, "[{name}] carol 视图：SQL 版与内存版相等");
            assert_eq!(
                sql_c,
                ids(&["team:eng:lingtai", "project:x"]),
                "[{name}] carol：project:x 显式行开缝（alice/bob 不可见对照）"
            );

            // 无行用户（dave）在已播种档位库上：档位快照非空 → project:x
            // 收紧，SQL 子查询与内存快照同一答案（快照派生一致性延伸）
            let dave_view = ScopeView::new("dave", acl.clone(), dave_members, private_roots);
            let (sql_d2, mem_d2) = m48_visible_ids(b, &lt, &dave_view).await;
            assert_eq!(sql_d2, mem_d2, "[{name}] dave 视图：SQL 版与内存版相等");
            assert_eq!(
                sql_d2,
                ids(&["team:eng:lingtai"]),
                "[{name}] dave：project:x 经档位收紧（快照与库内子查询同判）"
            );
        }
    }

    /// 行级可见谓词 `_` 根隔离（M48 审查裁定，R-M48 fix-1）：成员根含 `_`
    ///（白名单合法——valid_username 放行）时，旧 LIKE 形态
    /// `scope LIKE t.team || ':%'` 的 `_` 单字符通配会**过匹配**异团队根
    ///（fail-open 越权可见）；substr 字节序等值形态通配符语义整体免疫
    ///（与 personal 通道 M10-B 同口径）。判别场景：成员 bob∈team:foo_bar；
    /// 异团队根 `team:fooXbar` 收紧 private（档位行）——**该档位行是判别
    /// 前提**：无档位行时 ⑤ internal 兜底本就令两行双可见，恰见断言在
    /// 新旧两形态恒假（修复指令草图「无档位行」按此修正，账见
    /// task-6-report fix-1 节）。断言：bob 视图 SQL 版
    ///（[`StoreBackend::list_memories_ranged`]）与内存版
    ///（[`Lingtai::hybrid_search_visible`]）命中恰 {team:foo_bar:x}，不含
    /// team:fooXbar:y——旧 LIKE 形态 SQL 侧过匹配 → RED，substr 形态
    /// GREEN 且两路同集合。
    #[tokio::test]
    async fn visible_predicate_underscore_root_isolation() {
        let h = harness().await;
        use crate::backend::two_seg_root;
        for (name, b) in &h.cases {
            // 记忆面挂在 Lingtai 下（写入同进底账与索引——内存检索路要
            // BM25 候选；锚点与 m48_visible_ids 的查询词对齐）
            let dir = tempfile::tempdir().unwrap();
            let lt = Lingtai::open_with_backend(dir.path(), Arc::clone(b))
                .await
                .unwrap();

            // 造数：两条记忆全含锚点，scope 落在相邻团队根（`_` 与相邻
            // 字符构成 LIKE 单字符通配的过匹配靶面）
            let mut id_of = std::collections::HashMap::new();
            for (i, sc) in ["team:foo_bar:x", "team:fooXbar:y"].iter().enumerate() {
                let mut m = nm(&format!("甲锚M48下划线根正文编号{i:02}"));
                m.scope = (*sc).to_string();
                m.status = MemoryStatus::Active;
                let mem = lt.add(m).await.unwrap();
                id_of.insert(*sc, mem.id);
            }

            // 权限行：成员 bob∈team:foo_bar（白名单合法的 `_` 根）+ 异团队
            // 根 private 收紧（判别前提，见本用例 doc）
            b.upsert_team_member("team:foo_bar", "bob", Role::Reader)
                .await
                .unwrap();
            b.upsert_scope_meta("team:fooXbar", Visibility::Private, None)
                .await
                .unwrap();

            // bob 视图快照（库内派生，同构 serve 侧每请求取数）
            let acl = b.list_acl().await.unwrap();
            let bob_members: Vec<TeamMemberRow> = b
                .list_team_members()
                .await
                .unwrap()
                .into_iter()
                .filter(|r| r.user == "bob")
                .collect();
            let private_roots: Vec<String> = b
                .list_scope_meta()
                .await
                .unwrap()
                .into_iter()
                .filter(|r| r.visibility == Visibility::Private)
                .map(|r| two_seg_root(&r.scope))
                .collect();
            let bob_view = ScopeView::new("bob", acl, bob_members, private_roots);

            let (sql_ids, mem_ids) = m48_visible_ids(b, &lt, &bob_view).await;
            let foo_bar_id = id_of["team:foo_bar:x"].clone();
            let foreign_id = id_of["team:fooXbar:y"].clone();
            assert_eq!(
                sql_ids, mem_ids,
                "[{name}] `_` 根隔离：SQL 版与内存版逐 id 相等"
            );
            assert_eq!(
                sql_ids,
                vec![foo_bar_id],
                "[{name}] bob 恰见本团队根行；异团队 private 行不可见"
            );
            assert!(
                !mem_ids.contains(&foreign_id),
                "[{name}] 异团队行必须不可见（LIKE `_` 通配过匹配 = fail-open）"
            );
        }
    }

    /// 多值语料播种（两库同序，经门面写入同步进 tantivy 索引）：4 条记忆
    /// type/scope 交错——episodic/team:a、semantic/team:b:c、procedural/
    /// project:x、feedback/personal:hjx（全 Active、正文同含锚点词「连接」，
    /// created_at 行间 2ms 错开备用），逐条挂 2 维贴近查询的向量（knn 面
    /// 全候选可达）。scope 是跨后端可比键（两库各自生成 ULID），返回
    /// id → scope 映射。
    async fn seed_m62_corpus(lt: &Lingtai) -> std::collections::HashMap<String, String> {
        let plan = [
            (MemoryType::Episodic, "team:a"),
            (MemoryType::Semantic, "team:b:c"),
            (MemoryType::Procedural, "project:x"),
            (MemoryType::Feedback, "personal:hjx"),
        ];
        let mut id2scope = std::collections::HashMap::new();
        for (i, (t, sc)) in plan.iter().enumerate() {
            let mem = lt
                .add(m16m(
                    &format!("多值过滤连接正文编号{i:02}，内容互异"),
                    t.clone(),
                    MemoryStatus::Active,
                    sc,
                    None,
                ))
                .await
                .unwrap();
            lt.store
                .upsert_vector(&mem.id, 2, &[0.1, 0.99])
                .await
                .unwrap();
            id2scope.insert(mem.id, (*sc).to_string());
            tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        }
        id2scope
    }

    /// M62（R-M62-4）：type 多值 IN——字段内 OR（命中 = 两单值命中集之并，
    /// 不含列表外类型）；跨字段 AND 不变。等价三面：列表 SQL 直查（IN
    /// 下推）/ knn pre-filter / tantivy 逃生舱（harness 两 case 即 sqlite
    /// 全链路与 PG tantivy 逃生舱）；pg_search 主路径段在 harness 持
    /// [`PG_GUARD`] 窗口内以 unguarded 副本并存（R2 修复，单锁生命周期）。
    #[tokio::test]
    async fn search_type_multi_value_equivalent_across_backends() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let dir = tempfile::tempdir().unwrap();
            let lt = Lingtai::open_with_backend(dir.path(), Arc::clone(b))
                .await
                .unwrap();
            let id2scope = seed_m62_corpus(&lt).await;
            let types_multi = [MemoryType::Episodic, MemoryType::Semantic];
            let expect = vec!["team:a".to_string(), "team:b:c".to_string()];

            // tantivy 面（无 embedder 的 hybrid = 纯 BM25 → 本地 tantivy
            // collector 的 OR-of-list）+ 单值零漂移锚（多值 = 两单值之并）
            for (types, want) in [
                (types_multi.to_vec(), expect.clone()),
                (vec![MemoryType::Episodic], vec!["team:a".to_string()]),
                (vec![MemoryType::Semantic], vec!["team:b:c".to_string()]),
            ] {
                let f = MemFilter {
                    type_: Some(types),
                    ..MemFilter::default()
                };
                let hits = lt.hybrid_search("连接", &f, 10).await.unwrap();
                assert_eq!(
                    m62_scope_keys(&id2scope, hits.iter().map(|h| h.id.clone())),
                    want,
                    "[{name}] tantivy type 过滤命中集"
                );
            }

            // 列表 SQL 直查面（type IN 下推，与 tantivy 同集合）
            let rows = b
                .list_memories(Some(&types_multi[..]), None, None, None, None, 100, 0)
                .await
                .unwrap();
            assert_eq!(
                m62_scope_keys(&id2scope, rows.into_iter().map(|m| m.id)),
                expect,
                "[{name}] 列表 SQL type IN 命中集"
            );

            // knn pre-filter 面（KnnFilter type 集合成员）
            let hits = b
                .knn(
                    &[0.1f32, 0.99],
                    10,
                    &KnnFilter {
                        type_: Some(types_multi.to_vec()),
                        scope: None,
                        statuses: vec![MemoryStatus::Active],
                    },
                )
                .await
                .unwrap();
            assert_eq!(
                m62_scope_keys(&id2scope, hits.into_iter().map(|(id, _)| id)),
                expect,
                "[{name}] knn type 多值命中集"
            );
        }
        // pg_search 主路径（skip-if-missing）：同语料同过滤，命中集与
        // tantivy 面一致。R2 修复——harness 持 PG_GUARD 窗口内 unguarded
        // 副本连接（不二次取锁不自死锁、不取实例级 advisory lock，与持锁
        // harness store 同实例并存 = 单锁生命周期）；PG_DSN 未设的
        // pgsearch-only 形态本测试未持锁，回落自带锁的 pgsearch_only。
        let pgsearch: Option<(PgStore, Option<tokio::sync::MutexGuard<'static, ()>>)> =
            if h._pg_guard.is_some() {
                pgsearch_under_guard().await.map(|s| (s, None))
            } else {
                pgsearch_only().await.map(|c| (c.store, Some(c._guard)))
            };
        if let Some((pgs, _g)) = pgsearch {
            let dir = tempfile::tempdir().unwrap();
            let lt = Lingtai::open_with_backend(dir.path(), Arc::new(pgs))
                .await
                .unwrap();
            let id2scope = seed_m62_corpus(&lt).await;
            let f = MemFilter {
                type_: Some(vec![MemoryType::Episodic, MemoryType::Semantic]),
                ..MemFilter::default()
            };
            let hits = lt.hybrid_search("连接", &f, 10).await.unwrap();
            assert_eq!(
                m62_scope_keys(&id2scope, hits.iter().map(|h| h.id.clone())),
                vec!["team:a".to_string(), "team:b:c".to_string()],
                "pg_search 主路径 type 多值命中集"
            );
        }
    }

    /// M62：scope 多段（一精确一尾星前缀）OR 等价——命中 = 精确段命中 ∪
    /// 前缀段命中（段间去重）；三面同测试一（pg_search 段 harness 窗口
    /// 内并存，R2 同因）。
    #[tokio::test]
    async fn search_scope_multi_segment_or_equivalent_across_backends() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let dir = tempfile::tempdir().unwrap();
            let lt = Lingtai::open_with_backend(dir.path(), Arc::clone(b))
                .await
                .unwrap();
            let id2scope = seed_m62_corpus(&lt).await;
            // [team:a, team:*]：精确段 {team:a} ∪ 前缀段 {team:a, team:b:c}
            // = {team:a, team:b:c}（team:a 双段命中只计一次）
            let segs_multi = vec!["team:a".to_string(), "team:*".to_string()];
            let expect = vec!["team:a".to_string(), "team:b:c".to_string()];

            // tantivy 面 + 单段零漂移锚（多段 = 两单段之并）
            for (segs, want) in [
                (segs_multi.clone(), expect.clone()),
                (vec!["team:a".to_string()], vec!["team:a".to_string()]),
                (
                    vec!["team:*".to_string()],
                    vec!["team:a".to_string(), "team:b:c".to_string()],
                ),
            ] {
                let f = MemFilter {
                    scope: Some(segs),
                    ..MemFilter::default()
                };
                let hits = lt.hybrid_search("连接", &f, 10).await.unwrap();
                assert_eq!(
                    m62_scope_keys(&id2scope, hits.iter().map(|h| h.id.clone())),
                    want,
                    "[{name}] tantivy scope 多段命中集"
                );
            }

            // 列表 SQL 直查面（OR-of-段 下推）
            let rows = b
                .list_memories(None, None, Some(&segs_multi[..]), None, None, 100, 0)
                .await
                .unwrap();
            assert_eq!(
                m62_scope_keys(&id2scope, rows.into_iter().map(|m| m.id)),
                expect,
                "[{name}] 列表 SQL scope 多段命中集"
            );

            // knn pre-filter 面
            let hits = b
                .knn(
                    &[0.1f32, 0.99],
                    10,
                    &KnnFilter {
                        type_: None,
                        scope: Some(segs_multi.clone()),
                        statuses: vec![MemoryStatus::Active],
                    },
                )
                .await
                .unwrap();
            assert_eq!(
                m62_scope_keys(&id2scope, hits.into_iter().map(|(id, _)| id)),
                expect,
                "[{name}] knn scope 多段命中集"
            );
        }
        // pg_search 主路径（skip-if-missing，R2：harness 窗口内 unguarded
        // 副本并存；pgsearch-only 形态回落自带锁——同测试一注记）
        let pgsearch: Option<(PgStore, Option<tokio::sync::MutexGuard<'static, ()>>)> =
            if h._pg_guard.is_some() {
                pgsearch_under_guard().await.map(|s| (s, None))
            } else {
                pgsearch_only().await.map(|c| (c.store, Some(c._guard)))
            };
        if let Some((pgs, _g)) = pgsearch {
            let dir = tempfile::tempdir().unwrap();
            let lt = Lingtai::open_with_backend(dir.path(), Arc::new(pgs))
                .await
                .unwrap();
            let id2scope = seed_m62_corpus(&lt).await;
            let f = MemFilter {
                scope: Some(vec!["team:a".to_string(), "team:*".to_string()]),
                ..MemFilter::default()
            };
            let hits = lt.hybrid_search("连接", &f, 10).await.unwrap();
            assert_eq!(
                m62_scope_keys(&id2scope, hits.iter().map(|h| h.id.clone())),
                vec!["team:a".to_string(), "team:b:c".to_string()],
                "pg_search 主路径 scope 多段命中集"
            );
        }
    }

    /// M62：type 多值 × scope 多段交叉 AND——命中 = 两字段各自并集的
    /// 交集：type=[episodic,semantic]（{team:a,team:b:c}）× scope=
    /// [team:a,project:*]（{team:a,project:x}）→ {team:a}。
    /// 三面同测试一（pg_search 段 harness 窗口内并存，R2 同因）。
    #[tokio::test]
    async fn search_type_and_scope_multi_value_cross_and() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let dir = tempfile::tempdir().unwrap();
            let lt = Lingtai::open_with_backend(dir.path(), Arc::clone(b))
                .await
                .unwrap();
            let id2scope = seed_m62_corpus(&lt).await;
            let types_multi = [MemoryType::Episodic, MemoryType::Semantic];
            let segs_multi = vec!["team:a".to_string(), "project:*".to_string()];
            let expect = vec!["team:a".to_string()];

            // tantivy 面（字段内 OR × 跨字段 AND）
            let f = MemFilter {
                type_: Some(types_multi.to_vec()),
                scope: Some(segs_multi.clone()),
                ..MemFilter::default()
            };
            let hits = lt.hybrid_search("连接", &f, 10).await.unwrap();
            assert_eq!(
                m62_scope_keys(&id2scope, hits.iter().map(|h| h.id.clone())),
                expect,
                "[{name}] tantivy 交叉 AND 命中集"
            );

            // 列表 SQL 直查面
            let rows = b
                .list_memories(
                    Some(&types_multi[..]),
                    None,
                    Some(&segs_multi[..]),
                    None,
                    None,
                    100,
                    0,
                )
                .await
                .unwrap();
            assert_eq!(
                m62_scope_keys(&id2scope, rows.into_iter().map(|m| m.id)),
                expect,
                "[{name}] 列表 SQL 交叉 AND 命中集"
            );

            // knn pre-filter 面
            let hits = b
                .knn(
                    &[0.1f32, 0.99],
                    10,
                    &KnnFilter {
                        type_: Some(types_multi.to_vec()),
                        scope: Some(segs_multi.clone()),
                        statuses: vec![MemoryStatus::Active],
                    },
                )
                .await
                .unwrap();
            assert_eq!(
                m62_scope_keys(&id2scope, hits.into_iter().map(|(id, _)| id)),
                expect,
                "[{name}] knn 交叉 AND 命中集"
            );
        }
        // pg_search 主路径（skip-if-missing，R2：harness 窗口内 unguarded
        // 副本并存；pgsearch-only 形态回落自带锁——同测试一注记）
        let pgsearch: Option<(PgStore, Option<tokio::sync::MutexGuard<'static, ()>>)> =
            if h._pg_guard.is_some() {
                pgsearch_under_guard().await.map(|s| (s, None))
            } else {
                pgsearch_only().await.map(|c| (c.store, Some(c._guard)))
            };
        if let Some((pgs, _g)) = pgsearch {
            let dir = tempfile::tempdir().unwrap();
            let lt = Lingtai::open_with_backend(dir.path(), Arc::new(pgs))
                .await
                .unwrap();
            let id2scope = seed_m62_corpus(&lt).await;
            let f = MemFilter {
                type_: Some(vec![MemoryType::Episodic, MemoryType::Semantic]),
                scope: Some(vec!["team:a".to_string(), "project:*".to_string()]),
                ..MemFilter::default()
            };
            let hits = lt.hybrid_search("连接", &f, 10).await.unwrap();
            assert_eq!(
                m62_scope_keys(&id2scope, hits.iter().map(|h| h.id.clone())),
                vec!["team:a".to_string()],
                "pg_search 主路径交叉 AND 命中集"
            );
        }
    }

    /// M62（T1 审查 minor-1 收口）：**空列表恒假锁测**——`MemFilter`/
    /// `KnnFilter` 携 `Some(vec![])`（type 或 scope）时三路（列表 SQL 直查
    /// / tantivy / knn）断言零命中，与 `None`（不过滤）的区分被测试锁定。
    /// 公开面（REST/MCP）解析层空段 400 不可达此形态（serve Task 2 起），
    /// 本测锁的是 core 契约本身（诚实 IN 空集语义）。pg_search 主路径段
    /// 在 harness 持 [`PG_GUARD`] 窗口内以 unguarded 副本并存（R2 修复，
    /// 同前三条 M62 测试）。
    #[tokio::test]
    async fn search_empty_list_filter_matches_nothing_across_backends() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let dir = tempfile::tempdir().unwrap();
            let lt = Lingtai::open_with_backend(dir.path(), Arc::clone(b))
                .await
                .unwrap();
            seed_m62_corpus(&lt).await;

            // tantivy 面（无 embedder 的 hybrid = 纯 BM25 → collector 的
            // 空子句 BooleanQuery = 零命中）
            for (label, f) in [
                (
                    "type",
                    MemFilter {
                        type_: Some(vec![]),
                        ..MemFilter::default()
                    },
                ),
                (
                    "scope",
                    MemFilter {
                        scope: Some(vec![]),
                        ..MemFilter::default()
                    },
                ),
            ] {
                let hits = lt.hybrid_search("连接", &f, 10).await.unwrap();
                assert!(hits.is_empty(), "[{name}] tantivy {label} 空列表恒假");
            }

            // 列表 SQL 直查面（sqlite `0` / pg `false` 恒假子句）
            for (label, types, scopes) in [
                ("type", Some(&[][..] as &[MemoryType]), None),
                ("scope", None, Some(&[][..] as &[String])),
            ] {
                let rows = b
                    .list_memories(types, None, scopes, None, None, 100, 0)
                    .await
                    .unwrap();
                assert!(rows.is_empty(), "[{name}] 列表 SQL {label} 空列表恒假");
            }

            // knn pre-filter 面
            for (label, kf) in [
                (
                    "type",
                    KnnFilter {
                        type_: Some(vec![]),
                        scope: None,
                        statuses: vec![MemoryStatus::Active],
                    },
                ),
                (
                    "scope",
                    KnnFilter {
                        type_: None,
                        scope: Some(vec![]),
                        statuses: vec![MemoryStatus::Active],
                    },
                ),
            ] {
                let hits = b.knn(&[0.1f32, 0.99], 10, &kf).await.unwrap();
                assert!(hits.is_empty(), "[{name}] knn {label} 空列表恒假");
            }
        }
        // pg_search 主路径（skip-if-missing，R2：harness 窗口内 unguarded
        // 副本并存；pgsearch-only 形态回落自带锁——同测试一注记）
        let pgsearch: Option<(PgStore, Option<tokio::sync::MutexGuard<'static, ()>>)> =
            if h._pg_guard.is_some() {
                pgsearch_under_guard().await.map(|s| (s, None))
            } else {
                pgsearch_only().await.map(|c| (c.store, Some(c._guard)))
            };
        if let Some((pgs, _g)) = pgsearch {
            let dir = tempfile::tempdir().unwrap();
            let lt = Lingtai::open_with_backend(dir.path(), Arc::new(pgs))
                .await
                .unwrap();
            seed_m62_corpus(&lt).await;
            for (label, f) in [
                (
                    "type",
                    MemFilter {
                        type_: Some(vec![]),
                        ..MemFilter::default()
                    },
                ),
                (
                    "scope",
                    MemFilter {
                        scope: Some(vec![]),
                        ..MemFilter::default()
                    },
                ),
            ] {
                let hits = lt.hybrid_search("连接", &f, 10).await.unwrap();
                assert!(hits.is_empty(), "pg_search 主路径 {label} 空列表恒假");
            }
        }
    }

    /// A7：not_type 排除——命中集 = 无 NOT 基线减去排除 type 的命中
    /// （排除后命中集缩）；`Some(vec![])` 否定空集 = 恒不排除（与正面
    /// 空列表恒假互为镜像的诚实语义锚）。三面沿 M62 形态：tantivy 面
    /// （无 embedder 的 hybrid = 纯 BM25）+ 列表 SQL 直查面（NOT IN
    /// 下推）；pg_search 主路径段在 harness 持 [`PG_GUARD`] 窗口内以
    /// unguarded 副本并存（R2 同因）。
    #[tokio::test]
    async fn search_not_type_exclusion_equivalent_across_backends() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let dir = tempfile::tempdir().unwrap();
            let lt = Lingtai::open_with_backend(dir.path(), Arc::clone(b))
                .await
                .unwrap();
            let id2scope = seed_m62_corpus(&lt).await;
            let not_types = [MemoryType::Episodic];
            // 排除 episodic → {team:b:c, project:x, personal:hjx}
            let expect = vec![
                "personal:hjx".to_string(),
                "project:x".to_string(),
                "team:b:c".to_string(),
            ];

            // tantivy 面 + 否定空集恒不排除锚（= 无 NOT 基线全量 4 条）
            for (not_types, want) in [
                (Some(not_types.to_vec()), expect.clone()),
                (
                    None,
                    vec![
                        "personal:hjx".to_string(),
                        "project:x".to_string(),
                        "team:a".to_string(),
                        "team:b:c".to_string(),
                    ],
                ),
                (
                    Some(vec![]),
                    vec![
                        "personal:hjx".to_string(),
                        "project:x".to_string(),
                        "team:a".to_string(),
                        "team:b:c".to_string(),
                    ],
                ),
            ] {
                let f = MemFilter {
                    not_type: not_types.clone(),
                    ..MemFilter::default()
                };
                let hits = lt.hybrid_search("连接", &f, 10).await.unwrap();
                assert_eq!(
                    m62_scope_keys(&id2scope, hits.iter().map(|h| h.id.clone())),
                    want,
                    "[{name}] tantivy not_type 排除命中集（not_type={not_types:?}）"
                );
            }

            // 列表 SQL 直查面（type NOT IN 下推，与 tantivy 同集合）
            let rows = b
                .list_memories_ranged(
                    None,
                    None,
                    None,
                    Some(&not_types[..]),
                    None,
                    None,
                    None,
                    false,
                    100,
                    0,
                )
                .await
                .unwrap();
            assert_eq!(
                m62_scope_keys(&id2scope, rows.into_iter().map(|m| m.id)),
                expect,
                "[{name}] 列表 SQL type NOT IN 命中集"
            );
        }
        // pg_search 主路径（skip-if-missing，R2：harness 窗口内 unguarded
        // 副本并存；pgsearch-only 形态回落自带锁——同 M62 注记）
        let pgsearch: Option<(PgStore, Option<tokio::sync::MutexGuard<'static, ()>>)> =
            if h._pg_guard.is_some() {
                pgsearch_under_guard().await.map(|s| (s, None))
            } else {
                pgsearch_only().await.map(|c| (c.store, Some(c._guard)))
            };
        if let Some((pgs, _g)) = pgsearch {
            let dir = tempfile::tempdir().unwrap();
            let lt = Lingtai::open_with_backend(dir.path(), Arc::new(pgs))
                .await
                .unwrap();
            let id2scope = seed_m62_corpus(&lt).await;
            let f = MemFilter {
                not_type: Some(vec![MemoryType::Episodic]),
                ..MemFilter::default()
            };
            let hits = lt.hybrid_search("连接", &f, 10).await.unwrap();
            assert_eq!(
                m62_scope_keys(&id2scope, hits.iter().map(|h| h.id.clone())),
                vec![
                    "personal:hjx".to_string(),
                    "project:x".to_string(),
                    "team:b:c".to_string(),
                ],
                "pg_search 主路径 not_type 排除命中集"
            );
        }
    }

    /// A7：not_scope 段星排除——段语法与正面 scope 完全一致（尾星前缀
    /// 递归排除子树 / 精确段排除单点）；三面同测试一。
    #[tokio::test]
    async fn search_not_scope_star_segment_exclusion_equivalent_across_backends() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let dir = tempfile::tempdir().unwrap();
            let lt = Lingtai::open_with_backend(dir.path(), Arc::clone(b))
                .await
                .unwrap();
            let id2scope = seed_m62_corpus(&lt).await;
            // 前缀段 team:* 排除整个 team 子树；精确段 personal:hjx 排除单点
            let star_segs = vec!["team:*".to_string()];
            let star_expect = vec!["personal:hjx".to_string(), "project:x".to_string()];
            let exact_segs = vec!["personal:hjx".to_string()];
            let exact_expect = vec![
                "project:x".to_string(),
                "team:a".to_string(),
                "team:b:c".to_string(),
            ];

            // tantivy 面
            for (segs, want) in [
                (star_segs.clone(), star_expect.clone()),
                (exact_segs.clone(), exact_expect.clone()),
            ] {
                let f = MemFilter {
                    not_scope: Some(segs),
                    ..MemFilter::default()
                };
                let hits = lt.hybrid_search("连接", &f, 10).await.unwrap();
                assert_eq!(
                    m62_scope_keys(&id2scope, hits.iter().map(|h| h.id.clone())),
                    want,
                    "[{name}] tantivy not_scope 段星排除命中集"
                );
            }

            // 列表 SQL 直查面（NOT (scope = ? OR substr(…) = ? …) 下推）
            let rows = b
                .list_memories_ranged(
                    None,
                    None,
                    None,
                    None,
                    Some(&star_segs[..]),
                    None,
                    None,
                    false,
                    100,
                    0,
                )
                .await
                .unwrap();
            assert_eq!(
                m62_scope_keys(&id2scope, rows.into_iter().map(|m| m.id)),
                star_expect,
                "[{name}] 列表 SQL not_scope 前缀段排除命中集"
            );
        }
        // pg_search 主路径（skip-if-missing，R2 同因）
        let pgsearch: Option<(PgStore, Option<tokio::sync::MutexGuard<'static, ()>>)> =
            if h._pg_guard.is_some() {
                pgsearch_under_guard().await.map(|s| (s, None))
            } else {
                pgsearch_only().await.map(|c| (c.store, Some(c._guard)))
            };
        if let Some((pgs, _g)) = pgsearch {
            let dir = tempfile::tempdir().unwrap();
            let lt = Lingtai::open_with_backend(dir.path(), Arc::new(pgs))
                .await
                .unwrap();
            let id2scope = seed_m62_corpus(&lt).await;
            let f = MemFilter {
                not_scope: Some(vec!["team:*".to_string()]),
                ..MemFilter::default()
            };
            let hits = lt.hybrid_search("连接", &f, 10).await.unwrap();
            assert_eq!(
                m62_scope_keys(&id2scope, hits.iter().map(|h| h.id.clone())),
                vec!["personal:hjx".to_string(), "project:x".to_string(),],
                "pg_search 主路径 not_scope 段星排除命中集"
            );
        }
    }

    /// A7：正面 + 负面组合——NOT 与正面过滤跨字段 AND：type=[episodic,
    /// semantic]（{team:a,team:b:c}）× not_scope=[team:b*] → {team:a}；
    /// type=[episodic,semantic,procedural] × not_type=[procedural] →
    /// {team:a,team:b:c}（负面 type 排除不掉正面 type 未含的行——组合
    /// 是先正面后否定的交集语义）。三面同测试一。
    #[tokio::test]
    async fn search_positive_and_not_filters_combined_across_backends() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let dir = tempfile::tempdir().unwrap();
            let lt = Lingtai::open_with_backend(dir.path(), Arc::clone(b))
                .await
                .unwrap();
            let id2scope = seed_m62_corpus(&lt).await;
            let types_pos = [MemoryType::Episodic, MemoryType::Semantic];
            let not_scope_segs = vec!["team:b*".to_string()];
            let expect = vec!["team:a".to_string()];

            // tantivy 面（正面 type 字段内 OR × NOT 跨字段 AND）
            let f = MemFilter {
                type_: Some(types_pos.to_vec()),
                not_scope: Some(not_scope_segs.clone()),
                ..MemFilter::default()
            };
            let hits = lt.hybrid_search("连接", &f, 10).await.unwrap();
            assert_eq!(
                m62_scope_keys(&id2scope, hits.iter().map(|h| h.id.clone())),
                expect,
                "[{name}] tantivy 正面×NOT 组合命中集"
            );

            // 列表 SQL 直查面
            let rows = b
                .list_memories_ranged(
                    Some(&types_pos[..]),
                    None,
                    None,
                    None,
                    Some(&not_scope_segs[..]),
                    None,
                    None,
                    false,
                    100,
                    0,
                )
                .await
                .unwrap();
            assert_eq!(
                m62_scope_keys(&id2scope, rows.into_iter().map(|m| m.id)),
                expect,
                "[{name}] 列表 SQL 正面×NOT 组合命中集"
            );

            // 正面 type 多值 × not_type（负面只作用于正面并集内）
            let f = MemFilter {
                type_: Some(vec![
                    MemoryType::Episodic,
                    MemoryType::Semantic,
                    MemoryType::Procedural,
                ]),
                not_type: Some(vec![MemoryType::Procedural]),
                ..MemFilter::default()
            };
            let hits = lt.hybrid_search("连接", &f, 10).await.unwrap();
            assert_eq!(
                m62_scope_keys(&id2scope, hits.iter().map(|h| h.id.clone())),
                vec!["team:a".to_string(), "team:b:c".to_string()],
                "[{name}] tantivy 正面 type × not_type 组合命中集"
            );
        }
        // pg_search 主路径（skip-if-missing，R2 同因）
        let pgsearch: Option<(PgStore, Option<tokio::sync::MutexGuard<'static, ()>>)> =
            if h._pg_guard.is_some() {
                pgsearch_under_guard().await.map(|s| (s, None))
            } else {
                pgsearch_only().await.map(|c| (c.store, Some(c._guard)))
            };
        if let Some((pgs, _g)) = pgsearch {
            let dir = tempfile::tempdir().unwrap();
            let lt = Lingtai::open_with_backend(dir.path(), Arc::new(pgs))
                .await
                .unwrap();
            let id2scope = seed_m62_corpus(&lt).await;
            let f = MemFilter {
                type_: Some(vec![MemoryType::Episodic, MemoryType::Semantic]),
                not_scope: Some(vec!["team:b*".to_string()]),
                ..MemFilter::default()
            };
            let hits = lt.hybrid_search("连接", &f, 10).await.unwrap();
            assert_eq!(
                m62_scope_keys(&id2scope, hits.iter().map(|h| h.id.clone())),
                vec!["team:a".to_string()],
                "pg_search 主路径正面×NOT 组合命中集"
            );
        }
    }

    /// A7：全排空结果——not_type 覆盖语料全部 type / not_scope 段覆盖
    /// 全部 scope 子树 → 两面（tantivy / 列表 SQL）皆空（spec 记档：
    /// 极端全排场景结果为空属预期语义）。三面同测试一（knn 面不扩展，
    /// 无 knn 段）。
    #[tokio::test]
    async fn search_not_filter_excluding_all_yields_empty_across_backends() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let dir = tempfile::tempdir().unwrap();
            let lt = Lingtai::open_with_backend(dir.path(), Arc::clone(b))
                .await
                .unwrap();
            seed_m62_corpus(&lt).await;
            let all_types = [
                MemoryType::Episodic,
                MemoryType::Semantic,
                MemoryType::Procedural,
                MemoryType::Feedback,
            ];
            let all_scope_segs = vec![
                "team:*".to_string(),
                "project:*".to_string(),
                "personal:*".to_string(),
            ];

            // tantivy 面（两路全排形态）
            for (label, f) in [
                (
                    "not_type 全排",
                    MemFilter {
                        not_type: Some(all_types.to_vec()),
                        ..MemFilter::default()
                    },
                ),
                (
                    "not_scope 全排",
                    MemFilter {
                        not_scope: Some(all_scope_segs.clone()),
                        ..MemFilter::default()
                    },
                ),
            ] {
                let hits = lt.hybrid_search("连接", &f, 10).await.unwrap();
                assert!(hits.is_empty(), "[{name}] tantivy {label}应空结果");
            }

            // 列表 SQL 直查面
            for (label, not_types, not_scopes) in [
                ("not_type 全排", Some(&all_types[..] as &[MemoryType]), None),
                (
                    "not_scope 全排",
                    None,
                    Some(&all_scope_segs[..] as &[String]),
                ),
            ] {
                let rows = b
                    .list_memories_ranged(
                        None, None, None, not_types, not_scopes, None, None, false, 100, 0,
                    )
                    .await
                    .unwrap();
                assert!(rows.is_empty(), "[{name}] 列表 SQL {label}应空结果");
            }
        }
        // pg_search 主路径（skip-if-missing，R2 同因）
        let pgsearch: Option<(PgStore, Option<tokio::sync::MutexGuard<'static, ()>>)> =
            if h._pg_guard.is_some() {
                pgsearch_under_guard().await.map(|s| (s, None))
            } else {
                pgsearch_only().await.map(|c| (c.store, Some(c._guard)))
            };
        if let Some((pgs, _g)) = pgsearch {
            let dir = tempfile::tempdir().unwrap();
            let lt = Lingtai::open_with_backend(dir.path(), Arc::new(pgs))
                .await
                .unwrap();
            seed_m62_corpus(&lt).await;
            let f = MemFilter {
                not_type: Some(vec![
                    MemoryType::Episodic,
                    MemoryType::Semantic,
                    MemoryType::Procedural,
                    MemoryType::Feedback,
                ]),
                ..MemFilter::default()
            };
            let hits = lt.hybrid_search("连接", &f, 10).await.unwrap();
            assert!(hits.is_empty(), "pg_search 主路径 not_type 全排应空结果");
        }
    }

    /// M91 T3：transcript_search 门面双后端等价——tantivy 面（sqlite /
    /// PG 逃生舱）缺省关零行为、开启后纯 BM25 路命中 + owner 隔离
    /// （无 embedder 形态 = 通道内降级铁则的门面面）；pg_search 主路径
    /// （skip-if-missing）native BM25 路同命中。
    #[tokio::test]
    async fn transcript_search_channel_gate_and_hits_across_backends() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let dir = tempfile::tempdir().unwrap();
            let lt = Lingtai::open_with_backend(dir.path(), Arc::clone(b))
                .await
                .unwrap();
            let rec = lt
                .store
                .upsert_transcript_tristate_timed(
                    &nt_owner("o1", "s-w001", "部署采用了蓝绿发布策略"),
                    None,
                )
                .await
                .unwrap()
                .record;
            lt.search.transcript_index.add(&rec).unwrap();
            // 缺省关：零行为（零漂移铁门）
            assert!(
                lt.transcript_search("蓝绿发布", "o1", 5, None)
                    .await
                    .unwrap()
                    .is_empty(),
                "[{name}] 未启用应零行为"
            );
            lt.apply_search_tuning(SearchTuning {
                transcript_enabled: true,
                ..lt.search_tuning()
            });
            let hits = lt
                .transcript_search("蓝绿发布", "o1", 5, None)
                .await
                .unwrap();
            assert_eq!(hits.len(), 1, "[{name}] 开启后命中");
            assert_eq!(
                (hits[0].id.as_str(), hits[0].session_id.as_str()),
                (rec.id.as_str(), "s-w001")
            );
            assert!(
                hits[0].snippet.contains("蓝绿发布"),
                "[{name}] snippet 取正文前 200 字"
            );
            // owner 隔离
            assert!(
                lt.transcript_search("蓝绿发布", "o2", 5, None)
                    .await
                    .unwrap()
                    .is_empty(),
                "[{name}] owner 隔离"
            );
        }
        // pg_search 主路径（skip-if-missing；harness 持锁窗口内 unguarded
        // 副本，R2 同因）：t_index 为内存占位不参与，native BM25 路承载
        let pgsearch: Option<(PgStore, Option<tokio::sync::MutexGuard<'static, ()>>)> =
            if h._pg_guard.is_some() {
                pgsearch_under_guard().await.map(|s| (s, None))
            } else {
                pgsearch_only().await.map(|c| (c.store, Some(c._guard)))
            };
        if let Some((pgs, _g)) = pgsearch {
            let dir = tempfile::tempdir().unwrap();
            let lt = Lingtai::open_with_backend(dir.path(), Arc::new(pgs))
                .await
                .unwrap();
            let rec = lt
                .store
                .upsert_transcript_tristate_timed(
                    &nt_owner("o1", "s-w001", "部署采用了蓝绿发布策略"),
                    None,
                )
                .await
                .unwrap()
                .record;
            lt.search.transcript_index.add(&rec).unwrap();
            lt.apply_search_tuning(SearchTuning {
                transcript_enabled: true,
                ..lt.search_tuning()
            });
            let hits = lt
                .transcript_search("蓝绿发布", "o1", 5, None)
                .await
                .unwrap();
            assert_eq!(hits.len(), 1, "pg_search 主路径 native BM25 命中");
            assert_eq!(
                (hits[0].id.as_str(), hits[0].session_id.as_str()),
                (rec.id.as_str(), "s-w001")
            );
        } else {
            eprintln!("skip-warn: LINGTAI_TEST_PGSEARCH_DSN 未设置，pg_search 门面断言跳过");
        }
    }

    /// 已知向量集（近/远/正交/零，dim=2）+ 查询向量 [0.95, 0.15]：
    /// top-k 序与余弦值双后端一致（容差 1e-5）。零向量（余弦无定义）
    /// 与正交向量同记 0.0 分；同分尾部不比引擎原生序，断言集合相等。
    #[tokio::test]
    async fn knn_topk_order_and_scores_across_backends() {
        let h = harness().await;
        let query = [0.95f32, 0.15];
        for (name, b) in &h.cases {
            // 空库：空结果（不报错）
            assert!(
                b.knn(&query, 4, &KnnFilter::visible())
                    .await
                    .unwrap()
                    .is_empty(),
                "[{name}] 空库 KNN 应为空"
            );

            let near = b.add_memory(&nm("近邻：连接池正文")).await.unwrap();
            let far = b.add_memory(&nm("远邻：前端构建正文")).await.unwrap();
            let orth = b.add_memory(&nm("正交：饮食记录正文")).await.unwrap();
            let zero = b.add_memory(&nm("零向量：空转正文")).await.unwrap();
            let near_vec = [0.99f32, 0.1];
            let far_vec = [0.1f32, 0.99];
            let orth_vec = [-0.15f32, 0.95]; // 与查询点积 = 0 → 余弦 0
            b.upsert_vector(&near.id, 2, &near_vec).await.unwrap();
            b.upsert_vector(&far.id, 2, &far_vec).await.unwrap();
            b.upsert_vector(&orth.id, 2, &orth_vec).await.unwrap();
            b.upsert_vector(&zero.id, 2, &[0.0, 0.0]).await.unwrap();

            // 期望分值（与内存版 cosine 同式计算；零向量 → 0.0 守卫）
            let expect_near = crate::vector::cosine(&query, &near_vec);
            let expect_far = crate::vector::cosine(&query, &far_vec);
            assert!(expect_near > 0.99 && expect_far > 0.2 && expect_far < 0.3);

            let top = b.knn(&query, 4, &KnnFilter::visible()).await.unwrap();
            // 零向量行（余弦无定义）的返回是引擎语义分叉点：sqlite-vec
            // 返回该行（NULL 距离 → 0.0 分）；pgvector 的 HNSW 索引扫描
            // 丢弃 NaN 距离行（实测 pgvector 0.8.7，顺序扫描则返回）。
            // 良定义部分（近/远/正交）双后端序与值必须逐条一致。
            assert!(
                top.len() == 3 || top.len() == 4,
                "[{name}] k=4 返回 {:#?}",
                top
            );
            let ids: Vec<&str> = top.iter().map(|(id, _)| id.as_str()).collect();
            assert_eq!(ids[0], near.id, "[{name}] 最近邻应排首位");
            assert_eq!(ids[1], far.id, "[{name}] 次近邻应排第二");
            // 尾部（正交 ≈0 分 + 可能的零向量 0.0 分）：同为 ≈0 分集合，
            // 断言集合与分值而非次序（引擎对零向量行的取舍不同）
            let tail: std::collections::HashSet<&str> = ids[2..].iter().copied().collect();
            let mut expect_tail = vec![orth.id.as_str()];
            if top.len() == 4 {
                expect_tail.push(zero.id.as_str());
            }
            assert_eq!(
                tail,
                expect_tail.into_iter().collect(),
                "[{name}] 尾部应为正交（+ sqlite 含零向量行）"
            );
            for (id, score) in &top {
                let expect = if id == &near.id {
                    expect_near
                } else if id == &far.id {
                    expect_far
                } else {
                    0.0 // 正交 ≈ 0、零向量 → 0.0（容差内一致）
                };
                assert!(
                    (score - expect).abs() <= 1e-5,
                    "[{name}] {id} score {score} 偏离期望 {expect}"
                );
            }

            // k=2：只取两近邻（严格正分，无同分边界，双后端逐条一致）
            let top2 = b.knn(&query, 2, &KnnFilter::visible()).await.unwrap();
            let ids2: Vec<&str> = top2.iter().map(|(id, _)| id.as_str()).collect();
            assert_eq!(
                ids2,
                vec![near.id.as_str(), far.id.as_str()],
                "[{name}] k=2"
            );
        }
    }

    /// M3-4：门面注入 PG 后端——`Lingtai::snapshot` 产物名按后端取
    /// `.dump` 后缀（T2 Minor-2），落 `data_dir/backups/`（pg_dump 缺失 →
    /// skip-warn，两态皆合法）。
    #[tokio::test]
    async fn pg_facade_snapshot_names_dump_suffix() {
        let Some(case) = pg_only().await else {
            eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，门面快照用例跳过");
            return;
        };
        let s = &case.store;
        if !tool_runs(&dump_bin()) {
            eprintln!(
                "skip-warn [pg]: pg_dump（{}）不可用，门面快照用例跳过",
                dump_bin()
            );
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let lt = crate::Lingtai::open_with_backend(dir.path(), Arc::new(s.clone()))
            .await
            .unwrap();
        let p = lt.snapshot().await.unwrap();
        assert!(
            p.starts_with(dir.path().join("backups")),
            "快照应落 data_dir/backups：{}",
            p.display()
        );
        let name = p.file_name().unwrap().to_string_lossy().into_owned();
        assert!(
            name.starts_with("lingtai-") && name.ends_with(".dump"),
            "PG 后端快照应为 .dump 产物：{name}"
        );
        assert!(std::fs::metadata(&p).unwrap().len() > 0, "快照应落盘非空");
    }

    /// **中文 OR 命中集合级断言**（spec §12.12-6，R-M16-3：跨后端只比
    /// 命中 id 集合，不比 BM25 分数/顺序）：同数据同查询，pg_search 与
    /// sqlite(tantivy) 的命中行一致（以 scope 为可比键——两库各自生成
    /// ULID）。语料（**全部用两侧 jieba 均独立成词的锚点**——pdb.jieba
    /// search_mode 保留复合词子词，复合词锚点（如「连接池」）会造成
    /// pg 侧子词命中而 tantivy 侧不命中的召回差，语义差异如实留给
    /// 报告记录）：A 只含「连接」、B 只含「耗尽」、C 双词并存（pending
    /// 也可见）、D conflict 不可见、E 无重叠——OR 语义由 A/B 各命中一
    /// 词佐证。
    #[tokio::test]
    async fn pgsearch_bm25_or_hit_set_matches_sqlite_tantivy() {
        let corpus = [
            ("team:eq-a", "服务连接失败的重试手册", MemoryStatus::Active),
            (
                "team:eq-b",
                "线程池耗尽告警的处理手册",
                MemoryStatus::Active,
            ),
            ("team:eq-c", "排查连接耗尽的运维手册", MemoryStatus::Pending),
            ("team:eq-d", "数据库冲突条目不可见", MemoryStatus::Conflict),
            ("team:eq-e", "前端样式主题配置指南", MemoryStatus::Active),
        ];
        // id → scope 可比键（两库各自生成 ULID，scope 是跨后端可比键）
        let scope_keys = |hits: &[SearchHit],
                          by_id: &std::collections::HashMap<String, String>|
         -> Vec<String> {
            let mut out: Vec<String> = hits
                .iter()
                .map(|h| by_id.get(&h.id).cloned().unwrap_or_default())
                .collect();
            out.sort();
            out
        };
        // sqlite（tantivy）
        let dir = tempfile::tempdir().unwrap();
        let lt_sqlite = Lingtai::open_with_dims(dir.path(), 2).unwrap();
        for (sc, body, st) in &corpus {
            lt_sqlite
                .add(m16m(body, MemoryType::Semantic, st.clone(), sc, None))
                .await
                .unwrap();
        }
        let sqlite_by_id: std::collections::HashMap<String, String> = lt_sqlite
            .store
            .list_memories(None, None, None, None, None, u32::MAX, 0)
            .await
            .unwrap()
            .into_iter()
            .map(|m| (m.id, m.scope))
            .collect();
        let sqlite_hits = lt_sqlite
            .hybrid_search("连接 耗尽", &MemFilter::default(), 10)
            .await
            .unwrap();
        // pg（pg_search）
        if let Some(case) = pgsearch_only().await {
            let pgs = &case.store;
            let dir2 = tempfile::tempdir().unwrap();
            let lt_pg = Lingtai::open_with_backend(dir2.path(), Arc::new(pgs.clone()))
                .await
                .unwrap();
            for (sc, body, st) in &corpus {
                lt_pg
                    .add(m16m(body, MemoryType::Semantic, st.clone(), sc, None))
                    .await
                    .unwrap();
            }
            let pg_by_id: std::collections::HashMap<String, String> = lt_pg
                .store
                .list_memories(None, None, None, None, None, u32::MAX, 0)
                .await
                .unwrap()
                .into_iter()
                .map(|m| (m.id, m.scope))
                .collect();
            let pg_hits = lt_pg
                .hybrid_search("连接 耗尽", &MemFilter::default(), 10)
                .await
                .unwrap();
            assert_eq!(
                scope_keys(&sqlite_hits, &sqlite_by_id),
                scope_keys(&pg_hits, &pg_by_id),
                "同数据同查询：命中行集合跨后端等价（R-M16-3 集合级口径）"
            );
            // 双方都必须命中 a/b/c（OR 语义）且不含 d/e
            let got = scope_keys(&pg_hits, &pg_by_id);
            assert_eq!(
                got,
                vec![
                    "team:eq-a".to_string(),
                    "team:eq-b".into(),
                    "team:eq-c".into()
                ],
                "OR 命中 = {{a,b,c}}（conflict 不可见、无重叠不命中）"
            );
        } else {
            eprintln!(
                "skip-warn: LINGTAI_TEST_PGSEARCH_DSN 未设置，\
                 pg_search 跨后端命中集断言跳过（sqlite 侧断言如下仍跑）"
            );
            let got = scope_keys(&sqlite_hits, &sqlite_by_id);
            assert_eq!(
                got,
                vec![
                    "team:eq-a".to_string(),
                    "team:eq-b".into(),
                    "team:eq-c".into()
                ],
                "sqlite(tantivy) OR 命中 3 条（conflict 不可见、无重叠不命中）"
            );
        }
    }

    /// 门面 e2e（修项 6 + 分路接线）：pg_search 模式 `open_with_backend`
    /// 不建 tantivy 目录（in-RAM 占位、不写入——add 后 data_dir/index 不
    /// 存在）；hybrid（纯 BM25 路，无 embedder）经引擎通道命中；facade
    /// set_status 后即时不可见；同步 [`Lingtai::search`]（M1 契约，恒
    /// tantivy）在 pg_search 形态返回空（契约面文档化锚定）。
    #[tokio::test]
    async fn pgsearch_facade_search_via_engine_tantivy_untouched() {
        let Some(case) = pgsearch_only().await else {
            eprintln!("skip-warn: LINGTAI_TEST_PGSEARCH_DSN 未设置，门面 e2e 跳过");
            return;
        };
        let pgs = &case.store;
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_backend(dir.path(), Arc::new(pgs.clone()))
            .await
            .unwrap();
        assert!(
            !dir.path().join("index").exists(),
            "pg_search 模式不建 tantivy 索引目录（in-RAM 占位）"
        );
        let m = lt
            .add(m16m(
                "门面通道正文连接锚点",
                MemoryType::Semantic,
                MemoryStatus::Active,
                "team:eng",
                Some("门面通道标题"),
            ))
            .await
            .unwrap();
        assert!(
            !dir.path().join("index").exists(),
            "add 后 tantivy 目录仍不存在（写入门控）"
        );
        // hybrid（无 embedder → 纯 BM25 路）经 pg_search 通道命中
        let hits = lt
            .hybrid_search("连接", &MemFilter::default(), 10)
            .await
            .unwrap();
        assert_eq!(
            hits.iter().map(|h| h.id.clone()).collect::<Vec<_>>(),
            vec![m.id.clone()],
            "hybrid 纯 BM25 路经 pg_search 命中"
        );
        assert!(!hits[0].snippet.is_empty(), "snippet 兜底非空（正文摘要）");
        // facade set_status → 引擎通道即时不可见
        lt.set_status(&m.id, MemoryStatus::Conflict, "dream", "audit: 矛盾")
            .await
            .unwrap();
        let hits = lt
            .hybrid_search("连接", &MemFilter::default(), 10)
            .await
            .unwrap();
        assert!(hits.is_empty(), "conflict 后 hybrid 即时不可见");
        // M1 契约同步口恒 tantivy（pg_search 形态为空索引——返回空命中）
        let sync = lt.search("连接", &MemFilter::default(), 10).unwrap();
        assert!(
            sync.is_empty(),
            "同步 search（M1 契约）恒 tantivy：pg_search 形态空命中（文档化行为）"
        );
    }

    /// M17 组合测试：pg_search 主路径 × 查询改写——语料只含改写关键词、
    /// 与原查询**零词重叠**（未改写时不可见 = 前置对照），wiremock chat
    /// 回关键词 → `hybrid_search` 命中只能来自改写产物（BM25 引擎通道
    /// 吃到改写串；`open_with_backend` 先例见上）。语料/查询词对沿 core
    /// 侧 `query_rewrite_feeds_bm25_leg_only`（tantivy 通道已证零重叠）。
    #[tokio::test]
    async fn pgsearch_bm25_via_query_rewrite_hits() {
        let Some(case) = pgsearch_only().await else {
            eprintln!("skip-warn: LINGTAI_TEST_PGSEARCH_DSN 未设置，pg_search×改写组合测试跳过");
            return;
        };
        let pgs = &case.store;
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_backend(dir.path(), Arc::new(pgs.clone()))
            .await
            .unwrap();
        let m = lt
            .add(m16m(
                "部署需要 keyword甲 与 keyword乙 两项前置工作",
                MemoryType::Semantic,
                MemoryStatus::Active,
                "team:eng",
                None,
            ))
            .await
            .unwrap();
        // 前置对照：改写器缺席 → 原查询零命中（零词重叠）
        let hits = lt
            .hybrid_search("生产环境怎么配参数", &MemFilter::default(), 10)
            .await
            .unwrap();
        assert!(
            hits.is_empty(),
            "前置失败：原查询与语料存在词重叠，语料需换词"
        );
        // wiremock chat 恒回改写关键词 → 命中即证明改写产物驱动了
        // pg_search 通道的 BM25
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(
                serde_json::json!({"choices": [{"message": {"content": "keyword甲 keyword乙"}}]}),
            ))
            .mount(&server)
            .await;
        lt.set_query_rewriter(Some(
            crate::llm::ChatClient::new(&crate::llm::ChatCfg {
                base_url: server.uri(),
                model: "test-model".into(),
                api_key: None,
                enable_thinking: None,
            })
            .unwrap(),
        ));
        let hits = lt
            .hybrid_search("生产环境怎么配参数", &MemFilter::default(), 10)
            .await
            .unwrap();
        assert_eq!(
            hits.iter().map(|h| h.id.clone()).collect::<Vec<_>>(),
            vec![m.id.clone()],
            "改写产物应经 pg_search 通道命中"
        );
    }
}
