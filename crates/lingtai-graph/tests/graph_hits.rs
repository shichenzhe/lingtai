//! graph_hits 门面行为测试（M47/M57/M89 实体图谱面）。批 13b T5 自
//! core 时代 lib.rs `graph_hits_tests` 迁入（P-2 唯一构造面改写）：
//! Lingtai::open* → SqliteStore + GraphService::new 直构，播种
//! lt.add → store.add_memory 直插、lt.set_status → store.set_status
//!（backend 契约同参）、lt.store.X 去中缀；查询面 lt.search_graph_hits/
//! entity_neighborhood/set_entity_graph_query → svc 同签名委托；
//! **断言零改**（diff 只允许出现在构造/播种行）。

use std::sync::Arc;

use lingtai_graph::{GraphHit, GraphService, graph_hits_anchor};
use lingtai_store::backend::StoreBackend;
use lingtai_store::backend::VersionRow;
use lingtai_store::sqlite::SqliteStore;
// TouchFail 全量转发 impl 的 trait 签名面所需 model 类型（与 hybrid.rs
// 同源副本的可见性需求一致）
use lingtai_types::model::{
    Memory, MemoryStatus, MemoryType, NewEvent, NewMemory, NewTranscript, ProposalPatch,
    TranscriptRecord,
};

const SCOPE: &str = "personal:hjx";

fn sem(body: &str) -> NewMemory {
    NewMemory {
        type_: MemoryType::Semantic,
        scope: SCOPE.into(),
        title: None,
        body: body.into(),
        confidence: 0.9,
        status: MemoryStatus::Active,
        tags: vec![],
        sources: vec![],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
        pinned: None,
    }
}

/// 两节点一关系的最小图：lingtai →依赖→ postgresql（溯源 = active 记忆）。
async fn seed_two_node(store: &dyn StoreBackend) -> String {
    let m = store
        .add_memory(&sem("lingtai 的存储依赖 postgresql。"))
        .await
        .unwrap();
    let a = store
        .upsert_entity("lingtai", SCOPE, Some("project"))
        .await
        .unwrap();
    let b = store
        .upsert_entity("PostgreSQL", SCOPE, None)
        .await
        .unwrap();
    store
        .insert_relation(&a, &b, "依赖", &m.id, SCOPE)
        .await
        .unwrap();
    m.id
}

/// 匹配 + 线性化 + 状态标注（含 archived 不滤）：
/// - 查询 token 命中实体名（双向包含的 name⊃token 侧：查询 "pg"
///   命中实体 "pgbouncer" 由 hops 用例覆盖，本例锁 token 原文命中与
///   token⊃name（中文无空格整 token 含实体名）两侧）；
/// - GraphHit 五字段全形 + 归一（查询大写 PostgreSQL 仍命中折叠名）；
/// - 溯源记忆 archived 后命中仍在、src_status 如实标注。
#[tokio::test]
async fn graph_hits_matching_linearization_and_status() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(SqliteStore::open(&dir.path().join("lingtai.db")).unwrap());
    let svc = GraphService::new(store.clone());
    let mem_id = seed_two_node(&*store).await;
    svc.set_entity_graph_query(true, 1);

    // token 原文命中（查询词 == 实体名）+ 大小写折叠
    let hits = svc.search_graph_hits("PostgreSQL", SCOPE, 1).await.unwrap();
    assert_eq!(
        hits,
        vec![GraphHit {
            src_name: "lingtai".into(),
            predicate: "依赖".into(),
            dst_name: "postgresql".into(),
            source_memory_id: mem_id.clone(),
            src_status: "active".into(),
        }],
        "线性化五字段全形（实体名折叠、谓词、溯源 id、active 状态）"
    );

    // token ⊃ name：无空格中文混合 token 内含实体名
    let hits = svc
        .search_graph_hits("怎么部署lingtai服务", SCOPE, 1)
        .await
        .unwrap();
    assert_eq!(
        hits.len(),
        1,
        "整 token 含实体名（互相包含的 token⊃name 侧）"
    );

    // 状态流转不滤：溯源记忆 archived 后命中仍在、src_status 标注
    //（pending 先测——archived 是终态，回 pending 走 rollback 面不重测）
    store
        .set_status(&mem_id, MemoryStatus::Pending, "t", "重审", None)
        .await
        .unwrap();
    let hits = svc.search_graph_hits("postgresql", SCOPE, 1).await.unwrap();
    assert_eq!(hits[0].src_status, "pending");
    store
        .set_status(&mem_id, MemoryStatus::Archived, "t", "审", None)
        .await
        .unwrap();
    let hits = svc.search_graph_hits("postgresql", SCOPE, 1).await.unwrap();
    assert_eq!(hits.len(), 1, "实体面不滤状态（archived 如实呈现）");
    assert_eq!(hits[0].src_status, "archived");
}

/// 溯源状态回表是维护性读：graph_hits 取溯源记忆的 status / 过期位走静默读——
/// 命中之后溯源行的 `last_accessed_at` 仍为空（一次检索对命中行的 recency 回写只有
/// 引擎的命中回写一处；图谱回表不另触）。
#[tokio::test]
async fn graph_hits_hydration_does_not_touch_recency() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(SqliteStore::open(&dir.path().join("lingtai.db")).unwrap());
    let svc = GraphService::new(store.clone());
    let mem_id = seed_two_node(&*store).await;
    svc.set_entity_graph_query(true, 1);
    assert_eq!(
        store
            .get_memory_quiet(&mem_id)
            .await
            .unwrap()
            .unwrap()
            .last_accessed_at,
        None,
        "夹具自证：起初未触 recency"
    );

    let hits = svc.search_graph_hits("PostgreSQL", SCOPE, 1).await.unwrap();
    assert_eq!(hits.len(), 1, "命中 = 溯源行已回表取状态");
    assert_eq!(hits[0].src_status, "active");

    assert_eq!(
        store
            .get_memory_quiet(&mem_id)
            .await
            .unwrap()
            .unwrap()
            .last_accessed_at,
        None,
        "图谱回表不触溯源行 last_accessed_at"
    );
}

/// hops 语义（1 跳 vs 2 跳子图差）：alpha→beta→gamma 链上以 alpha
/// 锚定——hops=1 只取直接边；hops=2 追加 beta 的出边；0/越界钳
/// 制到 [1,2]（与 T1 `ensure_edge_hops`/serve `entity_graph_hops`
/// 同口径，消费面预钳防各自为政）。顺带锁 name⊃token 方向（查询
/// "pg" 命中实体 "pgbouncer"——实体名含查询词）。
#[tokio::test]
async fn graph_hits_hops_semantics_and_reverse_containment() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(SqliteStore::open(&dir.path().join("lingtai.db")).unwrap());
    let svc = GraphService::new(store.clone());
    let m1 = store.add_memory(&sem("alpha 迁移到 beta。")).await.unwrap();
    let m2 = store
        .add_memory(&sem("beta 又被 gamma 替代。"))
        .await
        .unwrap();
    let mut ids = Vec::new();
    for name in ["alpha", "beta", "gamma", "pgbouncer"] {
        ids.push(store.upsert_entity(name, SCOPE, None).await.unwrap());
    }
    store
        .insert_relation(&ids[0], &ids[1], "迁移到", &m1.id, SCOPE)
        .await
        .unwrap();
    store
        .insert_relation(&ids[1], &ids[2], "被替代", &m2.id, SCOPE)
        .await
        .unwrap();
    svc.set_entity_graph_query(true, 2);

    let one = svc.search_graph_hits("alpha", SCOPE, 1).await.unwrap();
    assert_eq!(one.len(), 1, "1 跳只有直接边 alpha→beta");
    assert_eq!(one[0].dst_name, "beta");

    let two = svc.search_graph_hits("alpha", SCOPE, 2).await.unwrap();
    assert_eq!(two.len(), 2, "2 跳追加 beta→gamma");
    assert!(two.iter().any(|h| h.dst_name == "gamma"));

    // 钳制：0 → 1、99 → 2（不报错，收边语义）
    assert_eq!(
        svc.search_graph_hits("alpha", SCOPE, 0)
            .await
            .unwrap()
            .len(),
        1,
        "hops=0 钳 1"
    );
    assert_eq!(
        svc.search_graph_hits("alpha", SCOPE, 99)
            .await
            .unwrap()
            .len(),
        2,
        "hops=99 钳 2"
    );

    // name ⊃ token：查询 "pg" 命中实体 "pgbouncer"（无关系 → 空图，
    // 但不报错——锚定实体无邻接是合法空态）
    assert!(
        svc.search_graph_hits("pg", SCOPE, 2)
            .await
            .unwrap()
            .is_empty()
    );
}

/// 长度门（M47 C-3）：参与互含的 token 与实体名（均归一化后）
/// `chars().count() >= 2`。三侧锁定：
/// - ① 单字 token 不命中任何实体名——「与」（「参与度」含之）与
///   「a」（「apple」含之）旧口径 name⊃token 命中，门后不锚定；
/// - ② 单字实体名不参与互含——长 token 内含单字名（「钱包设计」⊃
///   「钱」、「rust语言」⊃「r」）旧口径 token⊃name 命中，门后不锚定；
/// - ③ ≥2 字符两侧匹配不变——「向量的融合结论」整 token 仍内含
///   「向量」命中（token⊃name 合法侧，块非空）。
///
/// 每个实体都挂边（环拓扑）保证断言区分度：空图结论只能来自门，
/// 不可能来自「锚定实体无邻接」的合法空态。
#[tokio::test]
async fn graph_hits_length_gate_single_char_sides() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(SqliteStore::open(&dir.path().join("lingtai.db")).unwrap());
    let svc = GraphService::new(store.clone());
    let m = store
        .add_memory(&sem("参与度与apple的钱包正文。"))
        .await
        .unwrap();
    let mut ids = Vec::new();
    for name in ["参与度", "apple", "钱", "r", "向量"] {
        ids.push(store.upsert_entity(name, SCOPE, None).await.unwrap());
    }
    for i in 0..ids.len() {
        let dst = ids[(i + 1) % ids.len()].clone();
        store
            .insert_relation(&ids[i], &dst, "关联", &m.id, SCOPE)
            .await
            .unwrap();
    }
    svc.set_entity_graph_query(true, 1);

    // ① 单字 token：含该字的实体名不再命中
    assert!(
        svc.search_graph_hits("与", SCOPE, 1)
            .await
            .unwrap()
            .is_empty(),
        "单字 token「与」不命中含它的实体名「参与度」"
    );
    assert!(
        svc.search_graph_hits("a", SCOPE, 1)
            .await
            .unwrap()
            .is_empty(),
        "单字母 token「a」不命中含它的实体名「apple」"
    );
    assert!(
        svc.search_graph_hits("与 a", SCOPE, 1)
            .await
            .unwrap()
            .is_empty(),
        "纯单字 token 查询整体空"
    );

    // ② 单字实体名：长 token 内含单字名不再命中
    assert!(
        svc.search_graph_hits("钱包设计", SCOPE, 1)
            .await
            .unwrap()
            .is_empty(),
        "单字实体名「钱」不参与互含（token⊃name 侧拦）"
    );
    assert!(
        svc.search_graph_hits("rust语言", SCOPE, 1)
            .await
            .unwrap()
            .is_empty(),
        "单字母实体名「r」不参与互含（token⊃name 侧拦）"
    );

    // ③ ≥2 字符匹配不变：整 token 内含「向量」仍命中（环拓扑下
    //    无向邻接入边 r→向量 + 出边 向量→参与度 恰 2 条——单字
    //    实体 r 作为邻接端点在场是子图遍历语义，门只拦锚定不拦
    //    邻居端点）
    let hits = svc
        .search_graph_hits("向量的融合结论", SCOPE, 1)
        .await
        .unwrap();
    assert_eq!(hits.len(), 2, "≥2 字符互含不受门影响（token⊃name 合法侧）");
    assert!(
        hits.iter()
            .all(|h| h.src_name == "向量" || h.dst_name == "向量")
    );
}

/// 宽块回归（M47 C-3 终审 60 条宽块归因——「BM25 与向量的融合结论」
/// 类查询形态）：单字 token（「与」）与单字实体名（「的」「论」嵌长
/// token）是宽匹配噪声主源，门后块尺寸收敛——同图同查询，锚定集从
/// 全部 6 实体（6 边全出）收敛到 3 个 ≥2 字符实体（2 条边），且块内
/// 无单字实体端点；纯单字 token 查询（「与 的 论」= 与/的/论 实体名
/// 精确相等形态）恒空。
#[tokio::test]
async fn graph_hits_length_gate_wide_block_convergence() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(SqliteStore::open(&dir.path().join("lingtai.db")).unwrap());
    let svc = GraphService::new(store.clone());
    let m = store
        .add_memory(&sem("bm25 与 向量 的 融合 结论。"))
        .await
        .unwrap();
    let mut legit = Vec::new();
    for name in ["bm25", "向量", "融合结论"] {
        legit.push(store.upsert_entity(name, SCOPE, None).await.unwrap());
    }
    store
        .insert_relation(&legit[0], &legit[1], "融合", &m.id, SCOPE)
        .await
        .unwrap();
    store
        .insert_relation(&legit[1], &legit[2], "得出", &m.id, SCOPE)
        .await
        .unwrap();
    // 噪声分量：单字实体自有边（与门判断无关的独立连通分量——
    // 无门口径下被单字 token/嵌名锚定连带出块）
    let mut noise = Vec::new();
    for name in ["与", "的", "论"] {
        noise.push(store.upsert_entity(name, SCOPE, None).await.unwrap());
    }
    store
        .insert_relation(&noise[0], &noise[1], "关联", &m.id, SCOPE)
        .await
        .unwrap();
    store
        .insert_relation(&noise[1], &noise[2], "关联", &m.id, SCOPE)
        .await
        .unwrap();
    svc.set_entity_graph_query(true, 1);

    // 「X 与 Y 的结论」形态：token = [bm25, 与, 向量的融合结论]
    //（「与」单字被拦；「的」「论」单字实体名嵌长 token 被拦；
    //  bm25/向量/融合结论 三个 ≥2 字符锚定照常）
    let hits = svc
        .search_graph_hits("bm25 与 向量的融合结论", SCOPE, 1)
        .await
        .unwrap();
    assert_eq!(
        hits.len(),
        2,
        "块尺寸收敛：仅 ≥2 字符实体锚定（无门口径 6 实体 6 边全出）"
    );
    for h in &hits {
        assert!(
            h.src_name.chars().count() >= 2 && h.dst_name.chars().count() >= 2,
            "宽块内无单字实体端点：{h:?}"
        );
    }

    // 纯单字 token 查询：与/的/论 实体名精确相等也拦（门判两侧，
    // 不是只判 token 侧）
    assert!(
        svc.search_graph_hits("与 的 论", SCOPE, 1)
            .await
            .unwrap()
            .is_empty(),
        "单字实体名即便 token 精确相等也不出块"
    );
}

/// M57 Part A：别名解析进 search_graph_hits（候选名集 = canonical 名
/// ∪ 别名，wire 零变化）。锁四件事：
/// - ① 别名命中 → 解析到 canonical_id 进种子（别名无实体行），输出
///   三元组仍报 canonical 名——别名只在匹配过程内消化。专设非子串
///   别名 "pgsql"（brief 例 "postgres" 是 "postgresql" 的子串，纯
///   canonical 互含路径即可命中——单独用它断言会假绿，故作双通道
///   旁证不断言主路径）；
/// - ② wire 形态：GraphHit 穷举五字段构造（加字段编译期即红）+
///   三元组两端名 = canonical 名（别名不透出）；
/// - ③ 种子去重：同一 canonical 经名 + 多别名同时命中 → 单种子 →
///   单三元组（不因命中通道数翻倍）；
/// - ④ canonical 直查不因别名数据在场而漂移（无别名数据 = 现状由
///   既有用例全绿锁定，此处锁「有别名数据时 canonical 路径同形」）。
#[tokio::test]
async fn graph_hits_alias_resolution_dedup_and_wire() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(SqliteStore::open(&dir.path().join("lingtai.db")).unwrap());
    let svc = GraphService::new(store.clone());
    let mem_id = seed_two_node(&*store).await;
    // postgresql 挂双别名：pgsql（与 canonical 名零互含——别名路径
    // 的唯一命中通道）+ postgres（brief 例形态，与 canonical 名互含）
    let mut pg = store
        .entities_for(SCOPE, Some(&["postgresql".to_string()]))
        .await
        .unwrap();
    let pg_id = pg.remove(0).id;
    store
        .link_entity_alias(&pg_id, "pgsql", SCOPE, "dream.entity")
        .await
        .unwrap();
    store
        .link_entity_alias(&pg_id, "postgres", SCOPE, "dream.entity")
        .await
        .unwrap();
    svc.set_entity_graph_query(true, 1);

    // ① 别名唯一命中通道：token "pgsql" 与 canonical 名零互含
    //    （postgresql ⊅ pgsql 且 pgsql ⊉ postgresql）——命中只能来自
    //    别名条目，且产出 canonical 三元组
    let hits = svc.search_graph_hits("pgsql", SCOPE, 1).await.unwrap();
    assert_eq!(
        hits,
        vec![GraphHit {
            src_name: "lingtai".into(),
            predicate: "依赖".into(),
            dst_name: "postgresql".into(),
            source_memory_id: mem_id.clone(),
            src_status: "active".into(),
        }],
        "别名命中解析到 canonical：五字段全报 canonical 名（穷举构造锁字段数）"
    );

    // ② brief 例形态：token "postgres" 同时命中 canonical 名（名⊃token
    //    侧）与别名条目——双通道同一 canonical，种子去重后仍单三元组
    let hits = svc.search_graph_hits("postgres", SCOPE, 1).await.unwrap();
    assert_eq!(hits.len(), 1, "名 + 别名双通道命中同一 canonical：种子去重");
    assert_eq!(hits[0].dst_name, "postgresql");

    // ③ 三通道（canonical 名 + 双别名）同查询：仍单三元组
    let hits = svc
        .search_graph_hits("postgresql postgres pgsql", SCOPE, 1)
        .await
        .unwrap();
    assert_eq!(
        hits.len(),
        1,
        "canonical 经名 + 多别名重复命中：种子集单 id"
    );

    // ④ canonical 直查与无别名现状同形（别名数据不漂移 canonical 路径）
    let hits = svc.search_graph_hits("postgresql", SCOPE, 1).await.unwrap();
    assert_eq!(
        hits,
        vec![GraphHit {
            src_name: "lingtai".into(),
            predicate: "依赖".into(),
            dst_name: "postgresql".into(),
            source_memory_id: mem_id,
            src_status: "active".into(),
        }],
        "canonical 直查与既有用例（无别名数据）产出同形"
    );
}

/// 实体别名条目的长度门沿既有 `MIN_MATCH_CHARS` = 2（单字符别名不参与
/// 互含——与既有单字实体名同口径：宽匹配噪声主源）。
/// canonical 实体挂边保证断言区分度：空图结论只能来自门，不可能来自
/// 「锚定实体无邻接」的合法空态。
#[tokio::test]
async fn graph_hits_alias_length_gate() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(SqliteStore::open(&dir.path().join("lingtai.db")).unwrap());
    let svc = GraphService::new(store.clone());
    let m = store.add_memory(&sem("alpha 连接 beta。")).await.unwrap();
    let a = store.upsert_entity("alpha", SCOPE, None).await.unwrap();
    let b = store.upsert_entity("beta", SCOPE, None).await.unwrap();
    store
        .insert_relation(&a, &b, "连接", &m.id, SCOPE)
        .await
        .unwrap();
    // 单字符别名挂 alpha（"z"）：无长度门时 token "zzz" ⊇ "z" 旧口径
    // 会锚定 alpha 出块
    store
        .link_entity_alias(&a, "z", SCOPE, "dream.entity")
        .await
        .unwrap();
    svc.set_entity_graph_query(true, 1);

    // 长 token 内含单字别名：token 侧过门、别名条目侧被拦 → 空图
    assert!(
        svc.search_graph_hits("zzz", SCOPE, 1)
            .await
            .unwrap()
            .is_empty(),
        "单字符别名不参与互含（token⊃alias 侧拦）"
    );
    // 单字 token 精确命中单字别名：两侧同门（既有口径——门判两侧）
    assert!(
        svc.search_graph_hits("z", SCOPE, 1)
            .await
            .unwrap()
            .is_empty(),
        "单字 token 即便与别名精确相等也不锚定"
    );
    // 对照：canonical 路径不受在场单字别名波及
    let hits = svc.search_graph_hits("alpha", SCOPE, 1).await.unwrap();
    assert_eq!(hits.len(), 1, "canonical 匹配不受别名长度门波及");
    assert_eq!(hits[0].dst_name, "beta");
}

/// M89（D3）：`entity_neighborhood` 门面三断言——双 miss `None` /
/// 别名 seed 解析 canonical（wire 报 canonical 名）/ degree 子图内
/// 无向计数 + `(name,id)` 确定性序。REST e2e 已细测 handler 面
/// （404/400/403），此处锁 core 直连面（eval/测试臂的调用路径）。
#[tokio::test]
async fn entity_neighborhood_core_facade() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(SqliteStore::open(&dir.path().join("lingtai.db")).unwrap());
    let svc = GraphService::new(store.clone());
    let m = store.add_memory(&sem("alpha 连接 beta。")).await.unwrap();
    let a = store.upsert_entity("alpha", SCOPE, None).await.unwrap();
    let b = store.upsert_entity("beta", SCOPE, None).await.unwrap();
    store
        .insert_relation(&a, &b, "连接", &m.id, SCOPE)
        .await
        .unwrap();
    store
        .link_entity_alias(&b, "pgbeta", SCOPE, "dream.entity")
        .await
        .unwrap();

    // 双 miss → None（canonical 与别名都不在）
    assert!(
        svc.entity_neighborhood("nosuch", SCOPE, 1)
            .await
            .unwrap()
            .is_none(),
        "双 miss → None"
    );
    // 别名 seed → 解析 canonical beta；节点报 canonical 名、degree=1
    let sub = svc
        .entity_neighborhood("pgbeta", SCOPE, 1)
        .await
        .unwrap()
        .expect("别名解析命中");
    assert_eq!(sub.nodes.len(), 2, "alpha+beta 都在 1 跳域");
    assert_eq!(sub.nodes[0].name, "alpha", "(name,id) 升序首节点");
    assert_eq!(sub.nodes.iter().map(|n| n.degree).sum::<u32>(), 2);
    assert_eq!(sub.edges.len(), 1);
    assert_eq!(sub.edges[0].predicate, "连接");
    assert_eq!(sub.edges[0].source_memory_id, m.id);
    // hops 越界上抛（ensure_edge_hops 域，与 relations_from_entities 同）
    assert!(
        svc.entity_neighborhood("alpha", SCOPE, 3).await.is_err(),
        "hops 越界明确报错"
    );
}

/// M57 Part A：别名拉取 fail-open（沿 M47 A-1 降级铁则）——存储抖动
/// 只丢扩展候选不丢搜索：`list_entity_aliases` 注入失败后别名通道退化
/// 为空集（Ok 不 Err），canonical 通道照常出块。注入夹具借
/// 本文件同源复制的 TouchFail（失败注入专用件，批 13b T5 起）。
#[tokio::test]
async fn graph_hits_alias_pull_failure_fail_open() {
    let dir = tempfile::tempdir().unwrap();
    let inner = SqliteStore::open_with_dims(&dir.path().join("lingtai.db"), 2).unwrap();
    let inject = Arc::new(TouchFail {
        inner: Arc::new(inner),
        fail_list: std::sync::atomic::AtomicBool::new(false),
        fail_aliases: std::sync::atomic::AtomicBool::new(false),
        knn_ks: Default::default(),
    });
    let store = inject.clone();
    let svc = GraphService::new(inject.clone());
    // 建图 + 挂别名（fail_aliases 闭合前正常转发——沿 fail_list 先例）
    let mem_id = seed_two_node(&*store).await;
    let mut pg = store
        .entities_for(SCOPE, Some(&["postgresql".to_string()]))
        .await
        .unwrap();
    let pg_id = pg.remove(0).id;
    store
        .link_entity_alias(&pg_id, "pgsql", SCOPE, "dream.entity")
        .await
        .unwrap();
    svc.set_entity_graph_query(true, 1);

    // 前置：别名通道正常时 "pgsql" 命中（区别于下方降级空集）
    assert_eq!(
        svc.search_graph_hits("pgsql", SCOPE, 1)
            .await
            .unwrap()
            .len(),
        1,
        "前置：别名拉取正常时别名通道命中"
    );

    // 注入失败：别名拉取 Err → warn 后按空别名集继续（fail-open）
    inject
        .fail_aliases
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let hits = svc.search_graph_hits("pgsql", SCOPE, 1).await.unwrap();
    assert!(
        hits.is_empty(),
        "fail-open：丢扩展候选（别名通道退化空集）不 Err"
    );

    // canonical 通道不受波及：搜索不丢
    let hits = svc.search_graph_hits("postgresql", SCOPE, 1).await.unwrap();
    assert_eq!(
        hits,
        vec![GraphHit {
            src_name: "lingtai".into(),
            predicate: "依赖".into(),
            dst_name: "postgresql".into(),
            source_memory_id: mem_id,
            src_status: "active".into(),
        }],
        "fail-open 只丢别名扩展候选：canonical 路径照常出块"
    );
}

/// 三态门 + scope 语义：disabled 恒空（不触图）；team/project scope
/// 恒空（R-M47-5 递延裁定——抽取面仅 personal 持有者，消费面同口径
/// 不扩面）；无匹配/空查询恒空。
#[tokio::test]
async fn graph_hits_disabled_team_scope_and_empty_cases() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(SqliteStore::open(&dir.path().join("lingtai.db")).unwrap());
    let svc = GraphService::new(store.clone());
    seed_two_node(&*store).await;

    // disabled（缺省）：有数据也恒空
    assert!(
        svc.search_graph_hits("postgresql", SCOPE, 1)
            .await
            .unwrap()
            .is_empty(),
        "缺省关（[dream.entity_graph] enabled=false）恒空图"
    );

    svc.set_entity_graph_query(true, 1);

    // team scope：直接落图的 team 行（绕过 dream 抽取面）也不出图
    let tm = store
        .add_memory(&NewMemory {
            scope: "team:eng".into(),
            body: "团队库正文足够长咯。".into(),
            ..sem("占位")
        })
        .await
        .unwrap();
    let ta = store
        .upsert_entity("teamapi", "team:eng", None)
        .await
        .unwrap();
    let tb = store
        .upsert_entity("teamdb", "team:eng", None)
        .await
        .unwrap();
    store
        .insert_relation(&ta, &tb, "调用", &tm.id, "team:eng")
        .await
        .unwrap();
    assert!(
        svc.search_graph_hits("teamapi", "team:eng", 1)
            .await
            .unwrap()
            .is_empty(),
        "team scope 恒空图（R-M47-5）"
    );

    // 无匹配 / 空白查询 / 他 personal scope（无数据）
    assert!(
        svc.search_graph_hits("zzz不匹配词", SCOPE, 1)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        svc.search_graph_hits("   ", SCOPE, 1)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        svc.search_graph_hits("", SCOPE, 1)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        svc.search_graph_hits("postgresql", "personal:alice", 1)
            .await
            .unwrap()
            .is_empty(),
        "scope 隔离：他 personal 库不可见（M18）"
    );

    // scope 隔离再证：alice 库有同名实体也不串
    let am = store
        .add_memory(&NewMemory {
            scope: "personal:alice".into(),
            body: "alice 库的同名实体正文呀。".into(),
            ..sem("占位")
        })
        .await
        .unwrap();
    let aa = store
        .upsert_entity("postgresql", "personal:alice", None)
        .await
        .unwrap();
    let ab = store
        .upsert_entity("sqlite", "personal:alice", None)
        .await
        .unwrap();
    store
        .insert_relation(&aa, &ab, "迁移到", &am.id, "personal:alice")
        .await
        .unwrap();
    let mine = svc.search_graph_hits("postgresql", SCOPE, 1).await.unwrap();
    assert_eq!(mine.len(), 1);
    assert_eq!(mine[0].source_memory_id, mem_id_of(&*store, SCOPE).await);
}

async fn mem_id_of(store: &dyn StoreBackend, scope: &str) -> String {
    store
        .list_memories(
            None,
            None,
            Some(&[scope.to_string()][..]),
            None,
            None,
            10,
            0,
        )
        .await
        .unwrap()
        .first()
        .unwrap()
        .id
        .clone()
}

/// scope 锚定判定（纯函数）：精确 → Some；尾星前缀/无 scope/纯星 → None。
#[test]
fn graph_hits_anchor_exact_only() {
    assert_eq!(graph_hits_anchor(None), None);
    assert_eq!(
        graph_hits_anchor(Some("personal:hjx")),
        Some("personal:hjx".to_string())
    );
    assert_eq!(
        graph_hits_anchor(Some("team:eng")),
        Some("team:eng".to_string()),
        "锚定层只判精确性；personal 门在 search_graph_hits 内（分层单点）"
    );
    assert_eq!(
        graph_hits_anchor(Some("personal:hjx*")),
        None,
        "尾星前缀无锚"
    );
    assert_eq!(graph_hits_anchor(Some("*")), None, "纯星防御性无锚");
}

/// 委托包装（失败注入专用）：touch_accessed 恒 Err（M5-T1 回写降级
/// 铁则测试）；list_memories 受 `fail_list` 开关控制（M6-B1 reweight
/// 元数据降级测试——开关闭合后恒 Err，闭合前正常以供 open 装配与
/// 对照组）；list_entity_aliases 受 `fail_aliases` 开关控制（M57 Part A
/// search_graph_hits 别名拉取 fail-open 测试，闭合语义同 fail_list）。
/// knn_ranged 逐调用记录 k（M27 W1 召回窗测试的观察面——
/// 融合路 knn 下推的 k 即两路 over-fetch 窗宽）。其余全量转发
/// sqlite 后端。
/// 批 13b T5 起自 hybrid.rs 同源复制入本文件（文件内私有）——
/// 本组用例的别名拉取失败注入专用。
struct TouchFail {
    inner: std::sync::Arc<lingtai_store::sqlite::SqliteStore>,
    fail_list: std::sync::atomic::AtomicBool,
    fail_aliases: std::sync::atomic::AtomicBool,
    knn_ks: std::sync::Mutex<Vec<usize>>,
}

#[async_trait::async_trait]
impl lingtai_store::backend::StoreBackend for TouchFail {
    async fn add_memory(&self, m: &NewMemory) -> anyhow::Result<Memory> {
        lingtai_store::backend::StoreBackend::add_memory(self.inner.as_ref(), m).await
    }
    async fn get_memory(&self, id: &str) -> anyhow::Result<Option<Memory>> {
        lingtai_store::backend::StoreBackend::get_memory(self.inner.as_ref(), id).await
    }
    async fn get_memory_quiet(&self, id: &str) -> anyhow::Result<Option<Memory>> {
        lingtai_store::backend::StoreBackend::get_memory_quiet(self.inner.as_ref(), id).await
    }
    // M57 as-of 历史读（trait 义务——纯转发，毒针面只覆盖 touch/list）
    async fn get_memory_as_of(
        &self,
        id: &str,
        at: &str,
    ) -> anyhow::Result<Option<(Memory, Option<i64>)>> {
        lingtai_store::backend::StoreBackend::get_memory_as_of(self.inner.as_ref(), id, at).await
    }
    // M64 webhooks 六法（trait 义务——纯转发，毒针面只覆盖 touch/list）
    async fn create_webhook(
        &self,
        url: &str,
        secret: &str,
        kinds: &[String],
    ) -> anyhow::Result<lingtai_store::backend::WebhookRecord> {
        lingtai_store::backend::StoreBackend::create_webhook(
            self.inner.as_ref(),
            url,
            secret,
            kinds,
        )
        .await
    }
    async fn list_webhooks(&self) -> anyhow::Result<Vec<lingtai_store::backend::WebhookRecord>> {
        lingtai_store::backend::StoreBackend::list_webhooks(self.inner.as_ref()).await
    }
    async fn update_webhook(
        &self,
        id: &str,
        url: Option<&str>,
        kinds: Option<&[String]>,
        enabled: Option<bool>,
    ) -> anyhow::Result<Option<lingtai_store::backend::WebhookRecord>> {
        lingtai_store::backend::StoreBackend::update_webhook(
            self.inner.as_ref(),
            id,
            url,
            kinds,
            enabled,
        )
        .await
    }
    async fn delete_webhook(&self, id: &str) -> anyhow::Result<bool> {
        lingtai_store::backend::StoreBackend::delete_webhook(self.inner.as_ref(), id).await
    }
    async fn set_webhook_cursor(&self, id: &str, last_delivered_id: &str) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::set_webhook_cursor(
            self.inner.as_ref(),
            id,
            last_delivered_id,
        )
        .await
    }
    async fn list_events_since(
        &self,
        after_id: &str,
        limit: u32,
    ) -> anyhow::Result<Vec<lingtai_store::backend::Event>> {
        lingtai_store::backend::StoreBackend::list_events_since(
            self.inner.as_ref(),
            after_id,
            limit,
        )
        .await
    }
    async fn update_memory(
        &self,
        id: &str,
        m: &NewMemory,
        actor: &str,
        reason: &str,
    ) -> anyhow::Result<Memory> {
        lingtai_store::backend::StoreBackend::update_memory(
            self.inner.as_ref(),
            id,
            m,
            actor,
            reason,
        )
        .await
    }
    async fn set_status(
        &self,
        id: &str,
        status: MemoryStatus,
        actor: &str,
        reason: &str,
        expected_scope: Option<&str>,
    ) -> anyhow::Result<Memory> {
        lingtai_store::backend::StoreBackend::set_status(
            self.inner.as_ref(),
            id,
            status,
            actor,
            reason,
            expected_scope,
        )
        .await
    }
    async fn list_memories(
        &self,
        type_: Option<&[MemoryType]>,
        status: Option<&MemoryStatus>,
        scope: Option<&[String]>,
        not_type: Option<&[MemoryType]>,
        not_scope: Option<&[String]>,
        limit: u32,
        offset: u32,
    ) -> anyhow::Result<Vec<Memory>> {
        if self.fail_list.load(std::sync::atomic::Ordering::Relaxed) {
            anyhow::bail!("list_memories injected failure (reweight metadata path)");
        }
        lingtai_store::backend::StoreBackend::list_memories(
            self.inner.as_ref(),
            type_,
            status,
            scope,
            not_type,
            not_scope,
            limit,
            offset,
        )
        .await
    }
    // M13：trait 扩口（编译期强制补齐）——转发即可，时间语义由内层
    // sqlite 后端承担（本 mock 只注入 touch/list 两类失败）
    async fn list_memories_ranged(
        &self,
        type_: Option<&[MemoryType]>,
        status: Option<&MemoryStatus>,
        scope: Option<&[String]>,
        not_type: Option<&[MemoryType]>,
        tags: Option<&[String]>,
        not_scope: Option<&[String]>,
        view: Option<&lingtai_store::backend::ScopeView>,
        range: Option<&lingtai_store::backend::TimeRange>,
        exclude_expired: bool,
        pinned: Option<bool>,
        order: lingtai_store::backend::MemoryOrder,
        limit: u32,
        offset: u32,
    ) -> anyhow::Result<Vec<Memory>> {
        if self.fail_list.load(std::sync::atomic::Ordering::Relaxed) {
            anyhow::bail!("list_memories injected failure (reweight metadata path)");
        }
        lingtai_store::backend::StoreBackend::list_memories_ranged(
            self.inner.as_ref(),
            type_,
            status,
            scope,
            not_type,
            tags,
            not_scope,
            view,
            range,
            exclude_expired,
            pinned,
            order,
            limit,
            offset,
        )
        .await
    }
    async fn list_versions(&self, id: &str) -> anyhow::Result<Vec<VersionRow>> {
        lingtai_store::backend::StoreBackend::list_versions(self.inner.as_ref(), id).await
    }
    async fn has_ttl_memories(&self) -> anyhow::Result<bool> {
        lingtai_store::backend::StoreBackend::has_ttl_memories(self.inner.as_ref()).await
    }
    // M96 prospective 四原语（trait 义务——纯转发，毒针面只覆盖
    // touch/list）
    async fn list_due_triggers(&self, now: &str, batch: u32) -> anyhow::Result<Vec<Memory>> {
        lingtai_store::backend::StoreBackend::list_due_triggers(self.inner.as_ref(), now, batch)
            .await
    }
    async fn fire_due_triggers(&self, ids: &[String], now: &str) -> anyhow::Result<u64> {
        lingtai_store::backend::StoreBackend::fire_due_triggers(self.inner.as_ref(), ids, now).await
    }
    async fn ack_trigger(&self, id: &str, actor: &str) -> anyhow::Result<u64> {
        lingtai_store::backend::StoreBackend::ack_trigger(self.inner.as_ref(), id, actor).await
    }
    async fn prospective_stats(&self, now: &str) -> anyhow::Result<(u64, u64)> {
        lingtai_store::backend::StoreBackend::prospective_stats(self.inner.as_ref(), now).await
    }
    // M96 T7 到期目录原语（trait 义务——纯转发，毒针面只覆盖
    // touch/list）
    async fn list_fired_triggers(
        &self,
        now: &str,
        window_secs: u64,
        scope: Option<&str>,
        limit: u32,
    ) -> anyhow::Result<Vec<Memory>> {
        lingtai_store::backend::StoreBackend::list_fired_triggers(
            self.inner.as_ref(),
            now,
            window_secs,
            scope,
            limit,
        )
        .await
    }
    async fn rollback_memory(
        &self,
        id: &str,
        version_no: i64,
        actor: &str,
        expected_latest_version: Option<i64>,
    ) -> anyhow::Result<lingtai_store::backend::RolledBack> {
        lingtai_store::backend::StoreBackend::rollback_memory(
            self.inner.as_ref(),
            id,
            version_no,
            actor,
            expected_latest_version,
        )
        .await
    }
    async fn restore_archived(
        &self,
        id: &str,
        actor: &str,
        expected_latest_version: Option<i64>,
    ) -> anyhow::Result<lingtai_store::backend::Restored> {
        lingtai_store::backend::StoreBackend::restore_archived(
            self.inner.as_ref(),
            id,
            actor,
            expected_latest_version,
        )
        .await
    }
    // M51：trait 扩口（编译期强制补齐）——转发即可，提案校验链由内层
    // 后端承担（本 mock 只注入 touch/list 两类失败）
    async fn propose_memory_edit(
        &self,
        target_id: &str,
        patch: &ProposalPatch,
    ) -> anyhow::Result<Memory> {
        lingtai_store::backend::StoreBackend::propose_memory_edit(
            self.inner.as_ref(),
            target_id,
            patch,
        )
        .await
    }
    async fn propose_memory_deprecation(
        &self,
        target_id: &str,
        reason: &str,
    ) -> anyhow::Result<Memory> {
        lingtai_store::backend::StoreBackend::propose_memory_deprecation(
            self.inner.as_ref(),
            target_id,
            reason,
        )
        .await
    }
    async fn apply_memory_proposal(
        &self,
        proposal_id: &str,
        actor: &str,
        reason: &str,
        expected_target_pinned: Option<bool>,
        expected_proposal_version: Option<i64>,
    ) -> anyhow::Result<Memory> {
        lingtai_store::backend::StoreBackend::apply_memory_proposal(
            self.inner.as_ref(),
            proposal_id,
            actor,
            reason,
            expected_target_pinned,
            expected_proposal_version,
        )
        .await
    }
    // M14：trait 扩口（编译期强制补齐）——转发即可，三态判定与目标
    // 查询由内层后端承担（本 mock 只注入 touch/list 两类失败）
    async fn upsert_transcript_tristate_timed(
        &self,
        t: &NewTranscript,
        at: Option<&str>,
    ) -> anyhow::Result<lingtai_store::backend::TranscriptUpsert> {
        lingtai_store::backend::StoreBackend::upsert_transcript_tristate_timed(
            self.inner.as_ref(),
            t,
            at,
        )
        .await
    }
    async fn memories_by_source_prefix(&self, prefix: &str) -> anyhow::Result<Vec<Memory>> {
        lingtai_store::backend::StoreBackend::memories_by_source_prefix(self.inner.as_ref(), prefix)
            .await
    }
    async fn list_memories_by_source(
        &self,
        source_prefix: &str,
        view: Option<&lingtai_store::backend::ScopeView>,
        status: Option<&MemoryStatus>,
        limit: u32,
        offset: u32,
    ) -> anyhow::Result<Vec<Memory>> {
        lingtai_store::backend::StoreBackend::list_memories_by_source(
            self.inner.as_ref(),
            source_prefix,
            view,
            status,
            limit,
            offset,
        )
        .await
    }
    async fn get_transcript(&self, id: &str) -> anyhow::Result<Option<TranscriptRecord>> {
        lingtai_store::backend::StoreBackend::get_transcript(self.inner.as_ref(), id).await
    }
    // M91 T3 段行批量回填（trait 义务——纯转发，毒针面只覆盖 touch/list）
    async fn get_transcripts_by_ids(
        &self,
        ids: &[String],
    ) -> anyhow::Result<Vec<TranscriptRecord>> {
        lingtai_store::backend::StoreBackend::get_transcripts_by_ids(self.inner.as_ref(), ids).await
    }
    // M91 T5 段邻查（trait 义务——纯转发）
    async fn transcript_neighbors(
        &self,
        seg_session_id: &str,
        owner: &str,
        machine: &str,
        adjacent: usize,
    ) -> anyhow::Result<Vec<TranscriptRecord>> {
        lingtai_store::backend::StoreBackend::transcript_neighbors(
            self.inner.as_ref(),
            seg_session_id,
            owner,
            machine,
            adjacent,
        )
        .await
    }
    async fn latest_transcript_for(
        &self,
        owner: &str,
        machine: &str,
        session_id: &str,
    ) -> anyhow::Result<Option<TranscriptRecord>> {
        lingtai_store::backend::StoreBackend::latest_transcript_for(
            self.inner.as_ref(),
            owner,
            machine,
            session_id,
        )
        .await
    }
    async fn unprocessed_transcripts(
        &self,
        after_id: Option<&str>,
        limit: u32,
        include_untrusted: bool,
    ) -> anyhow::Result<Vec<TranscriptRecord>> {
        lingtai_store::backend::StoreBackend::unprocessed_transcripts(
            self.inner.as_ref(),
            after_id,
            limit,
            include_untrusted,
        )
        .await
    }
    async fn transcript_owners(&self) -> anyhow::Result<Vec<String>> {
        lingtai_store::backend::StoreBackend::transcript_owners(self.inner.as_ref()).await
    }
    // M91 T6：trait 扩口（编译期强制补齐）——转发即可（毒针面只覆盖
    // touch/list）
    async fn purge_expired_transcripts_ids(
        &self,
        retention_days: u32,
        batch: u32,
        now_rfc3339: &str,
        default_user: &str,
    ) -> anyhow::Result<Vec<String>> {
        lingtai_store::backend::StoreBackend::purge_expired_transcripts_ids(
            self.inner.as_ref(),
            retention_days,
            batch,
            now_rfc3339,
            default_user,
        )
        .await
    }
    async fn count_expired_transcripts(
        &self,
        retention_days: u32,
        now_rfc3339: &str,
        default_user: &str,
    ) -> anyhow::Result<u64> {
        lingtai_store::backend::StoreBackend::count_expired_transcripts(
            self.inner.as_ref(),
            retention_days,
            now_rfc3339,
            default_user,
        )
        .await
    }
    async fn export_user_data(
        &self,
        username: &str,
    ) -> anyhow::Result<lingtai_store::backend::ExportBundle> {
        lingtai_store::backend::StoreBackend::export_user_data(self.inner.as_ref(), username).await
    }
    async fn purge_user_data(
        &self,
        username: &str,
        scope: lingtai_store::backend::PurgeScope,
        operator: &str,
    ) -> anyhow::Result<lingtai_store::backend::PurgeCounts> {
        lingtai_store::backend::StoreBackend::purge_user_data(
            self.inner.as_ref(),
            username,
            scope,
            operator,
        )
        .await
    }
    async fn recent_active_episodic(&self, limit: u32) -> anyhow::Result<Vec<Memory>> {
        lingtai_store::backend::StoreBackend::recent_active_episodic(self.inner.as_ref(), limit)
            .await
    }
    async fn get_dream_state(&self, key: &str) -> anyhow::Result<Option<String>> {
        lingtai_store::backend::StoreBackend::get_dream_state(self.inner.as_ref(), key).await
    }
    async fn set_dream_state(&self, key: &str, value: &str) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::set_dream_state(self.inner.as_ref(), key, value).await
    }
    // M64 I-3 修复波：attempts kv 清退口（纯转发）
    async fn delete_dream_state(&self, key: &str) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::delete_dream_state(self.inner.as_ref(), key).await
    }
    async fn take_dream_state(&self, key: &str) -> anyhow::Result<Option<String>> {
        lingtai_store::backend::StoreBackend::take_dream_state(self.inner.as_ref(), key).await
    }
    // M93 T10（trait 义务——纯转发，毒针面只覆盖 touch/list）
    async fn list_dream_state_prefix(&self, prefix: &str) -> anyhow::Result<Vec<(String, String)>> {
        lingtai_store::backend::StoreBackend::list_dream_state_prefix(self.inner.as_ref(), prefix)
            .await
    }
    // M93 T10（trait 义务——纯转发）
    async fn tombstone_transcript_sessions(
        &self,
        owner: &str,
        machine: &str,
        session_ids: &[String],
        now_rfc3339: &str,
    ) -> anyhow::Result<Vec<String>> {
        lingtai_store::backend::StoreBackend::tombstone_transcript_sessions(
            self.inner.as_ref(),
            owner,
            machine,
            session_ids,
            now_rfc3339,
        )
        .await
    }
    // M53：trait 扩口（编译期强制补齐）——转发即可（本 mock 只注入
    // touch/list 两类失败）
    async fn list_transcripts(
        &self,
        filter: &lingtai_store::backend::TranscriptFilter,
        limit: u32,
        offset: u32,
    ) -> anyhow::Result<Vec<lingtai_store::backend::TranscriptSummary>> {
        lingtai_store::backend::StoreBackend::list_transcripts(
            self.inner.as_ref(),
            filter,
            limit,
            offset,
        )
        .await
    }
    async fn list_acl(&self) -> anyhow::Result<Vec<lingtai_store::backend::AclRow>> {
        lingtai_store::backend::StoreBackend::list_acl(self.inner.as_ref()).await
    }
    async fn set_acl(
        &self,
        scope: &str,
        user: &str,
        role: lingtai_store::backend::Role,
    ) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::set_acl(self.inner.as_ref(), scope, user, role).await
    }
    async fn delete_acl(&self, scope: &str, user: &str) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::delete_acl(self.inner.as_ref(), scope, user).await
    }
    async fn create_login_code(
        &self,
        code: &lingtai_store::backend::NewLoginCode,
    ) -> anyhow::Result<lingtai_store::backend::LoginCodeRow> {
        lingtai_store::backend::StoreBackend::create_login_code(self.inner.as_ref(), code).await
    }
    async fn consume_login_code(
        &self,
        code: &str,
    ) -> anyhow::Result<Option<lingtai_store::backend::LoginCodeRow>> {
        lingtai_store::backend::StoreBackend::consume_login_code(self.inner.as_ref(), code).await
    }
    // M44：trait 扩口（编译期强制补齐）——转发即可（本 mock 只注入
    // touch/list 两类失败）
    async fn list_project_team(
        &self,
    ) -> anyhow::Result<Vec<lingtai_store::backend::ProjectTeamRow>> {
        lingtai_store::backend::StoreBackend::list_project_team(self.inner.as_ref()).await
    }
    async fn set_project_team(&self, project: &str, team: &str) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::set_project_team(self.inner.as_ref(), project, team)
            .await
    }
    async fn delete_project_team(&self, project: &str) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::delete_project_team(self.inner.as_ref(), project)
            .await
    }
    // M48：trait 扩口（编译期强制补齐）——转发即可（本 mock 只注入
    // touch/list 两类失败）
    async fn list_team_members(
        &self,
    ) -> anyhow::Result<Vec<lingtai_store::backend::TeamMemberRow>> {
        lingtai_store::backend::StoreBackend::list_team_members(self.inner.as_ref()).await
    }
    async fn upsert_team_member(
        &self,
        team: &str,
        user: &str,
        role: lingtai_store::backend::Role,
    ) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::upsert_team_member(
            self.inner.as_ref(),
            team,
            user,
            role,
        )
        .await
    }
    async fn delete_team_member(&self, team: &str, user: &str) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::delete_team_member(self.inner.as_ref(), team, user)
            .await
    }
    async fn list_scope_meta(&self) -> anyhow::Result<Vec<lingtai_store::backend::ScopeMetaRow>> {
        lingtai_store::backend::StoreBackend::list_scope_meta(self.inner.as_ref()).await
    }
    async fn upsert_scope_meta(
        &self,
        scope: &str,
        visibility: lingtai_store::backend::Visibility,
        name: Option<&str>,
        note: Option<&str>,
    ) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::upsert_scope_meta(
            self.inner.as_ref(),
            scope,
            visibility,
            name,
            note,
        )
        .await
    }
    async fn delete_scope_meta(&self, scope: &str) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::delete_scope_meta(self.inner.as_ref(), scope).await
    }
    // M15：users DAO trait 扩口（编译期强制补齐）——纯转发，本 mock 只
    // 注入 touch/list 两类失败
    async fn find_user_by_token_hash(
        &self,
        token_hash: &str,
    ) -> anyhow::Result<Option<lingtai_store::backend::UserRecord>> {
        lingtai_store::backend::StoreBackend::find_user_by_token_hash(
            self.inner.as_ref(),
            token_hash,
        )
        .await
    }
    async fn get_user(
        &self,
        username: &str,
    ) -> anyhow::Result<Option<lingtai_store::backend::UserRecord>> {
        lingtai_store::backend::StoreBackend::get_user(self.inner.as_ref(), username).await
    }
    async fn list_users(&self) -> anyhow::Result<Vec<lingtai_store::backend::UserRecord>> {
        lingtai_store::backend::StoreBackend::list_users(self.inner.as_ref()).await
    }
    async fn create_user(
        &self,
        username: &str,
        token_hash: &str,
        is_admin: bool,
        expires_at: Option<&str>,
    ) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::create_user(
            self.inner.as_ref(),
            username,
            token_hash,
            is_admin,
            expires_at,
        )
        .await
    }
    async fn reset_user_token(&self, username: &str, token_hash: &str) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::reset_user_token(
            self.inner.as_ref(),
            username,
            token_hash,
        )
        .await
    }
    // M50：trait 扩口（编译期强制补齐）——转发即可，本 mock 只注入
    // touch/list 两类失败
    async fn issue_token(
        &self,
        username: &str,
        token_hash: &str,
        label: &str,
        expires_at: Option<&str>,
    ) -> anyhow::Result<i64> {
        lingtai_store::backend::StoreBackend::issue_token(
            self.inner.as_ref(),
            username,
            token_hash,
            label,
            expires_at,
        )
        .await
    }
    async fn list_tokens(
        &self,
        username: &str,
    ) -> anyhow::Result<Vec<lingtai_store::backend::TokenRecord>> {
        lingtai_store::backend::StoreBackend::list_tokens(self.inner.as_ref(), username).await
    }
    async fn revoke_token(&self, username: &str, id: i64) -> anyhow::Result<u64> {
        lingtai_store::backend::StoreBackend::revoke_token(self.inner.as_ref(), username, id).await
    }
    async fn set_user_admin(&self, username: &str, is_admin: bool) -> anyhow::Result<bool> {
        lingtai_store::backend::StoreBackend::set_user_admin(
            self.inner.as_ref(),
            username,
            is_admin,
        )
        .await
    }
    async fn update_user_profile(
        &self,
        username: &str,
        display_name: Option<&str>,
        email: Option<&str>,
    ) -> anyhow::Result<bool> {
        lingtai_store::backend::StoreBackend::update_user_profile(
            self.inner.as_ref(),
            username,
            display_name,
            email,
        )
        .await
    }
    async fn set_user_disabled(&self, username: &str, disabled: bool) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::set_user_disabled(
            self.inner.as_ref(),
            username,
            disabled,
        )
        .await
    }
    async fn disable_user_guard_last_admin(&self, username: &str) -> anyhow::Result<bool> {
        lingtai_store::backend::StoreBackend::disable_user_guard_last_admin(
            self.inner.as_ref(),
            username,
        )
        .await
    }
    async fn delete_user_cascade_guard_last_admin(&self, username: &str) -> anyhow::Result<bool> {
        lingtai_store::backend::StoreBackend::delete_user_cascade_guard_last_admin(
            self.inner.as_ref(),
            username,
        )
        .await
    }
    // M46：trait 扩口（编译期强制补齐）——转发即可，交接单语义由
    // 内层 sqlite 后端承担（本 mock 只注入 touch/list 两类失败）
    async fn create_handoff(
        &self,
        h: &lingtai_types::model::NewHandoff,
    ) -> anyhow::Result<lingtai_types::model::HandoffRecord> {
        lingtai_store::backend::StoreBackend::create_handoff(self.inner.as_ref(), h).await
    }
    async fn get_handoff(
        &self,
        id: &str,
    ) -> anyhow::Result<Option<lingtai_types::model::HandoffRecord>> {
        lingtai_store::backend::StoreBackend::get_handoff(self.inner.as_ref(), id).await
    }
    async fn list_handoffs(
        &self,
        user: &str,
        my_teams: &[String],
        direction: &str,
        statuses: &[lingtai_types::model::HandoffStatus],
    ) -> anyhow::Result<Vec<lingtai_types::model::HandoffRecord>> {
        lingtai_store::backend::StoreBackend::list_handoffs(
            self.inner.as_ref(),
            user,
            my_teams,
            direction,
            statuses,
        )
        .await
    }
    async fn list_handoffs_all(
        &self,
        statuses: &[lingtai_types::model::HandoffStatus],
    ) -> anyhow::Result<Vec<lingtai_types::model::HandoffRecord>> {
        lingtai_store::backend::StoreBackend::list_handoffs_all(self.inner.as_ref(), statuses).await
    }
    async fn set_handoff_status(
        &self,
        id: &str,
        to: lingtai_types::model::HandoffStatus,
        actor: &str,
    ) -> anyhow::Result<lingtai_types::model::HandoffRecord> {
        lingtai_store::backend::StoreBackend::set_handoff_status(self.inner.as_ref(), id, to, actor)
            .await
    }
    async fn claim_handoff(
        &self,
        id: &str,
        claimer: &str,
        actor: &str,
    ) -> anyhow::Result<lingtai_types::model::HandoffRecord> {
        lingtai_store::backend::StoreBackend::claim_handoff(self.inner.as_ref(), id, claimer, actor)
            .await
    }
    async fn redirect_handoff(
        &self,
        id: &str,
        new_to_user: &str,
        expect_status: lingtai_types::model::HandoffStatus,
        actor: &str,
    ) -> anyhow::Result<lingtai_types::model::HandoffRecord> {
        lingtai_store::backend::StoreBackend::redirect_handoff(
            self.inner.as_ref(),
            id,
            new_to_user,
            expect_status,
            actor,
        )
        .await
    }
    async fn handoff_reachable(
        &self,
        to_user: &str,
        my_teams: &[String],
        row_owner: &str,
        machine: &str,
        session_id: &str,
    ) -> anyhow::Result<bool> {
        lingtai_store::backend::StoreBackend::handoff_reachable(
            self.inner.as_ref(),
            to_user,
            my_teams,
            row_owner,
            machine,
            session_id,
        )
        .await
    }
    // M23：trait 扩口（图谱面节点元数据批查）——转发即可
    async fn memories_by_ids(&self, ids: &[String]) -> anyhow::Result<Vec<Memory>> {
        lingtai_store::backend::StoreBackend::memories_by_ids(self.inner.as_ref(), ids).await
    }
    // M46：trait 扩口（编译期强制补齐）——转发即可，实体图谱语义由
    // 内层 sqlite 后端承担
    async fn upsert_entity(
        &self,
        name: &str,
        scope: &str,
        type_: Option<&str>,
    ) -> anyhow::Result<String> {
        lingtai_store::backend::StoreBackend::upsert_entity(self.inner.as_ref(), name, scope, type_)
            .await
    }
    async fn entities_for(
        &self,
        scope: &str,
        names: Option<&[String]>,
    ) -> anyhow::Result<Vec<lingtai_store::backend::Entity>> {
        lingtai_store::backend::StoreBackend::entities_for(self.inner.as_ref(), scope, names).await
    }
    // M93 T6：trait 扩口（编译期强制补齐）——转发即可
    async fn entities_by_ids(
        &self,
        scope: &str,
        ids: &[&str],
    ) -> anyhow::Result<Vec<lingtai_store::backend::Entity>> {
        lingtai_store::backend::StoreBackend::entities_by_ids(self.inner.as_ref(), scope, ids).await
    }
    async fn insert_relation(
        &self,
        src_id: &str,
        dst_id: &str,
        predicate: &str,
        source_memory_id: &str,
        scope: &str,
    ) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::insert_relation(
            self.inner.as_ref(),
            src_id,
            dst_id,
            predicate,
            source_memory_id,
            scope,
        )
        .await
    }
    async fn relations_from_entities(
        &self,
        scope: &str,
        ids: &[String],
        hops: u32,
    ) -> anyhow::Result<Vec<lingtai_store::backend::Relation>> {
        lingtai_store::backend::StoreBackend::relations_from_entities(
            self.inner.as_ref(),
            scope,
            ids,
            hops,
        )
        .await
    }
    // M57 Part A：trait 扩口（编译期强制补齐）——转发即可，别名三法
    // 语义由内层 sqlite 后端承担
    async fn link_entity_alias(
        &self,
        canonical_id: &str,
        alias: &str,
        scope: &str,
        source: &str,
    ) -> anyhow::Result<bool> {
        lingtai_store::backend::StoreBackend::link_entity_alias(
            self.inner.as_ref(),
            canonical_id,
            alias,
            scope,
            source,
        )
        .await
    }
    async fn resolve_entity_alias(
        &self,
        alias: &str,
        scope: &str,
    ) -> anyhow::Result<Option<String>> {
        lingtai_store::backend::StoreBackend::resolve_entity_alias(
            self.inner.as_ref(),
            alias,
            scope,
        )
        .await
    }
    async fn unlink_entity_alias(
        &self,
        alias: &str,
        scope: &str,
        canonical_id: &str,
    ) -> anyhow::Result<bool> {
        lingtai_store::backend::StoreBackend::unlink_entity_alias(
            self.inner.as_ref(),
            alias,
            scope,
            canonical_id,
        )
        .await
    }
    async fn list_alias_rows(
        &self,
        scope: &str,
        canonical_id: Option<&str>,
    ) -> anyhow::Result<Vec<lingtai_store::backend::AliasRow>> {
        lingtai_store::backend::StoreBackend::list_alias_rows(
            self.inner.as_ref(),
            scope,
            canonical_id,
        )
        .await
    }
    async fn list_entity_aliases(
        &self,
        scope: &str,
        names: Option<&[String]>,
    ) -> anyhow::Result<Vec<(String, String)>> {
        // M57 Part A：别名拉取失败注入（search_graph_hits fail-open
        // 测试——闭合语义沿 fail_list 先例）
        if self.fail_aliases.load(std::sync::atomic::Ordering::Relaxed) {
            anyhow::bail!("list_entity_aliases injected failure (alias pull path)");
        }
        lingtai_store::backend::StoreBackend::list_entity_aliases(self.inner.as_ref(), scope, names)
            .await
    }
    async fn upsert_vector(&self, memory_id: &str, dim: usize, vec: &[f32]) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::upsert_vector(
            self.inner.as_ref(),
            memory_id,
            dim,
            vec,
        )
        .await
    }
    async fn upsert_vector_if_content(
        &self,
        memory_id: &str,
        dim: usize,
        vec: &[f32],
        title: Option<&str>,
        body: &str,
        model_fp: &str,
    ) -> anyhow::Result<bool> {
        lingtai_store::backend::StoreBackend::upsert_vector_if_content(
            self.inner.as_ref(),
            memory_id,
            dim,
            vec,
            title,
            body,
            model_fp,
        )
        .await
    }
    async fn stale_vector_ids(&self, limit: usize, model_fp: &str) -> anyhow::Result<Vec<String>> {
        lingtai_store::backend::StoreBackend::stale_vector_ids(self.inner.as_ref(), limit, model_fp)
            .await
    }
    async fn get_all_vectors(&self) -> anyhow::Result<Vec<(String, usize, Vec<f32>)>> {
        lingtai_store::backend::StoreBackend::get_all_vectors(self.inner.as_ref()).await
    }
    async fn knn(
        &self,
        query_vec: &[f32],
        k: usize,
        filter: &lingtai_store::backend::KnnFilter,
    ) -> anyhow::Result<Vec<(String, f32)>> {
        lingtai_store::backend::StoreBackend::knn(self.inner.as_ref(), query_vec, k, filter).await
    }
    // M13：trait 扩口（编译期强制补齐）——转发即可；M27 W1 起先记录
    // k（召回窗观察面）再转发
    async fn knn_ranged(
        &self,
        query_vec: &[f32],
        k: usize,
        filter: &lingtai_store::backend::KnnFilter,
        range: Option<&lingtai_store::backend::TimeRange>,
    ) -> anyhow::Result<Vec<(String, f32)>> {
        self.knn_ks.lock().unwrap().push(k);
        lingtai_store::backend::StoreBackend::knn_ranged(
            self.inner.as_ref(),
            query_vec,
            k,
            filter,
            range,
        )
        .await
    }
    // M91 T1 段向量三法（trait 义务——纯转发，毒针面只覆盖 touch/list）
    async fn transcript_upsert_vec(
        &self,
        transcript_id: &str,
        embedding: &[f32],
    ) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::transcript_upsert_vec(
            self.inner.as_ref(),
            transcript_id,
            embedding,
        )
        .await
    }

    async fn transcript_upsert_vec_live(
        &self,
        transcript_id: &str,
        embedding: &[f32],
    ) -> anyhow::Result<bool> {
        lingtai_store::backend::StoreBackend::transcript_upsert_vec_live(
            self.inner.as_ref(),
            transcript_id,
            embedding,
        )
        .await
    }
    async fn transcript_delete_vec(&self, ids: &[&str]) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::transcript_delete_vec(self.inner.as_ref(), ids).await
    }
    async fn transcript_knn(
        &self,
        qvec: &[f32],
        k: usize,
        owner: &str,
        range: Option<&lingtai_store::backend::TimeRange>,
    ) -> anyhow::Result<Vec<(String, f32)>> {
        lingtai_store::backend::StoreBackend::transcript_knn(
            self.inner.as_ref(),
            qvec,
            k,
            owner,
            range,
        )
        .await
    }
    async fn memories_without_vector(&self, limit: usize) -> anyhow::Result<Vec<String>> {
        lingtai_store::backend::StoreBackend::memories_without_vector(self.inner.as_ref(), limit)
            .await
    }
    async fn memory_ids_after(
        &self,
        after_id: Option<&str>,
        limit: usize,
    ) -> anyhow::Result<Vec<String>> {
        lingtai_store::backend::StoreBackend::memory_ids_after(self.inner.as_ref(), after_id, limit)
            .await
    }
    async fn transcripts_without_vector(
        &self,
        after_id: Option<&str>,
        limit: usize,
    ) -> anyhow::Result<Vec<lingtai_types::model::TranscriptRecord>> {
        lingtai_store::backend::StoreBackend::transcripts_without_vector(
            self.inner.as_ref(),
            after_id,
            limit,
        )
        .await
    }
    async fn memories_by_source(&self, prefix: &str) -> anyhow::Result<Vec<String>> {
        lingtai_store::backend::StoreBackend::memories_by_source(self.inner.as_ref(), prefix).await
    }
    async fn append_event(&self, e: &NewEvent) -> anyhow::Result<String> {
        lingtai_store::backend::StoreBackend::append_event(self.inner.as_ref(), e).await
    }
    async fn list_recent_events(
        &self,
        limit: u32,
    ) -> anyhow::Result<Vec<(String, String, String, String)>> {
        lingtai_store::backend::StoreBackend::list_recent_events(self.inner.as_ref(), limit).await
    }
    async fn stats_counts(&self) -> anyhow::Result<lingtai_store::backend::StatsCounts> {
        lingtai_store::backend::StoreBackend::stats_counts(self.inner.as_ref()).await
    }
    async fn latest_event_payloads(
        &self,
        kinds: &[String],
    ) -> anyhow::Result<Vec<(String, Option<serde_json::Value>)>> {
        lingtai_store::backend::StoreBackend::latest_event_payloads(self.inner.as_ref(), kinds)
            .await
    }
    // M30-T6：trait 扩口（编译期强制补齐）——转发即可
    async fn list_events_by_kind(
        &self,
        kind: &str,
        limit: u32,
    ) -> anyhow::Result<Vec<lingtai_store::backend::Event>> {
        lingtai_store::backend::StoreBackend::list_events_by_kind(self.inner.as_ref(), kind, limit)
            .await
    }
    async fn prune_events(&self, kind: &str, before: &str) -> anyhow::Result<u64> {
        lingtai_store::backend::StoreBackend::prune_events(self.inner.as_ref(), kind, before).await
    }
    // M86 A4：trait 扩口（编译期强制补齐）——转发即可（毒针面无
    // dream runs 注入）
    async fn list_dream_run_events(
        &self,
        run_id: Option<&str>,
        limit: u32,
    ) -> anyhow::Result<Vec<lingtai_store::backend::Event>> {
        lingtai_store::backend::StoreBackend::list_dream_run_events(
            self.inner.as_ref(),
            run_id,
            limit,
        )
        .await
    }
    // M86 A3：trait 扩口（编译期强制补齐）——转发即可（毒针面只覆盖
    // touch/list/aliases/knn/vectors，矛盾裁决表无注入面）
    async fn insert_conflict(
        &self,
        c: &lingtai_types::model::NewConflict,
    ) -> anyhow::Result<lingtai_types::model::ConflictRecord> {
        lingtai_store::backend::StoreBackend::insert_conflict(self.inner.as_ref(), c).await
    }
    async fn list_conflicts(
        &self,
        owner: Option<&str>,
        statuses: &[lingtai_types::model::ConflictStatus],
        limit: u32,
        offset: u32,
    ) -> anyhow::Result<Vec<lingtai_types::model::ConflictRecord>> {
        lingtai_store::backend::StoreBackend::list_conflicts(
            self.inner.as_ref(),
            owner,
            statuses,
            limit,
            offset,
        )
        .await
    }

    async fn open_proposal_for(&self, target_id: &str) -> anyhow::Result<Option<String>> {
        lingtai_store::backend::StoreBackend::open_proposal_for(self.inner.as_ref(), target_id)
            .await
    }
    async fn get_conflict(
        &self,
        id: &str,
    ) -> anyhow::Result<Option<lingtai_types::model::ConflictRecord>> {
        lingtai_store::backend::StoreBackend::get_conflict(self.inner.as_ref(), id).await
    }
    // M86 T4：trait 扩口（编译期强制补齐）——纯转发（毒针面无矛盾
    // 裁决注入面）
    async fn resolve_conflict(
        &self,
        id: &str,
        to: lingtai_types::model::ConflictStatus,
        resolution: &str,
        actor: &str,
        abandon: &[String],
        restore: &[String],
        reason: &str,
    ) -> anyhow::Result<lingtai_types::model::ConflictResolution> {
        lingtai_store::backend::StoreBackend::resolve_conflict(
            self.inner.as_ref(),
            id,
            to,
            resolution,
            actor,
            abandon,
            restore,
            reason,
        )
        .await
    }
    async fn snapshot_to(&self, dst: &std::path::Path) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::snapshot_to(self.inner.as_ref(), dst).await
    }
    fn snapshot_suffix(&self) -> &'static str {
        lingtai_store::backend::StoreBackend::snapshot_suffix(self.inner.as_ref())
    }
    fn backend_name(&self) -> &'static str {
        lingtai_store::backend::StoreBackend::backend_name(self.inner.as_ref())
    }
    // M16：trait 扩口（编译期强制补齐）——转发即可（inner 为 sqlite，
    // 恒 false；BM25 两法转发 sqlite 的 Ok(None) 覆盖，本 mock 无 BM25
    // 注入面——批 11 起零缺省实现，语义经 inner 显式覆盖承担）
    fn bm25_native(&self) -> bool {
        lingtai_store::backend::StoreBackend::bm25_native(self.inner.as_ref())
    }
    // 批 11（spec §5.2）：原 trait 缺省（None / Ok(None)）收编为显式
    // 转发——inner 为 sqlite，语义逐字节同。
    async fn transcript_bm25_native(
        &self,
        q: &str,
        owner: &str,
        limit: usize,
    ) -> Option<anyhow::Result<Vec<(String, f32)>>> {
        lingtai_store::backend::StoreBackend::transcript_bm25_native(
            self.inner.as_ref(),
            q,
            owner,
            limit,
        )
        .await
    }
    async fn bm25_search(
        &self,
        query_tokens: &[String],
        filter: &lingtai_store::backend::MemFilter,
        cap: usize,
    ) -> anyhow::Result<Option<Vec<lingtai_store::backend::SearchHit>>> {
        lingtai_store::backend::StoreBackend::bm25_search(
            self.inner.as_ref(),
            query_tokens,
            filter,
            cap,
        )
        .await
    }
    async fn touch_accessed(&self, _ids: &[String]) -> anyhow::Result<()> {
        anyhow::bail!("touch boom (injected failure)")
    }
    // M113 契约扩口四原语（编译期强制补齐）——纯转发（本 mock 只注
    // 入 touch/list 两类失败，新面零注入）。
    #[allow(clippy::too_many_arguments)]
    async fn count_memories_ranged(
        &self,
        type_: Option<&[MemoryType]>,
        status: Option<&MemoryStatus>,
        scope: Option<&[String]>,
        not_type: Option<&[MemoryType]>,
        not_scope: Option<&[String]>,
        tags: Option<&[String]>,
        view: Option<&lingtai_store::backend::ScopeView>,
        range: Option<&lingtai_store::backend::TimeRange>,
        exclude_expired: bool,
        pinned: Option<bool>,
        source: Option<&str>,
    ) -> anyhow::Result<u64> {
        lingtai_store::backend::StoreBackend::count_memories_ranged(
            self.inner.as_ref(),
            type_,
            status,
            scope,
            not_type,
            not_scope,
            tags,
            view,
            range,
            exclude_expired,
            pinned,
            source,
        )
        .await
    }
    async fn distinct_scopes(
        &self,
        view: Option<&lingtai_store::backend::ScopeView>,
        limit: u32,
    ) -> anyhow::Result<Vec<String>> {
        lingtai_store::backend::StoreBackend::distinct_scopes(self.inner.as_ref(), view, limit)
            .await
    }
    async fn count_transcripts(
        &self,
        filter: &lingtai_store::backend::TranscriptFilter,
    ) -> anyhow::Result<u64> {
        lingtai_store::backend::StoreBackend::count_transcripts(self.inner.as_ref(), filter).await
    }
    async fn event_daily_counts(
        &self,
        kinds: &[String],
        days: u32,
    ) -> anyhow::Result<Vec<(String, String, u64)>> {
        lingtai_store::backend::StoreBackend::event_daily_counts(self.inner.as_ref(), kinds, days)
            .await
    }
    // R8-C 契约扩口（编译期强制补齐）——纯转发
    async fn list_events_filtered(
        &self,
        q: &lingtai_store::query_ir::EventQuery<'_>,
        offset: u32,
        limit: u32,
    ) -> anyhow::Result<(Vec<lingtai_store::backend::Event>, u64)> {
        lingtai_store::backend::StoreBackend::list_events_filtered(
            self.inner.as_ref(),
            q,
            offset,
            limit,
        )
        .await
    }
}
