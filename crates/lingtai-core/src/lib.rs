//! lingtai-core（批 13b T4 起）：路径 shim 集合——生产面（`Lingtai`
//! 门面）已迁 lingtai-memory::facade，本 crate 仅保既有路径可达，
//! T6 全量清退、T7 删除本体。

pub mod backend;
pub mod export;
pub mod graph;
pub mod index;
pub mod llm;
pub mod model;
pub mod pg;
// 事件常量单源在 lingtai-memory::events；shim 保 `lingtai_core::<常量>`
// 旧路径可达（值与历史逐字节不变，命名统一 EVENT_* 前缀）。
pub use lingtai_memory::events::*;
// AutoReviewPolicy（add_reviewed 策略面）已迁 lingtai-memory；shim 保
// `lingtai_core::AutoReviewPolicy` 路径。
pub use lingtai_memory::AutoReviewPolicy;
// 检索域（SearchEngine/SearchTuning 与检索产物类型）已迁 lingtai-search；
// shim 保 `lingtai_core::<名>` 旧路径可达（重构期过渡）。
pub use lingtai_search::engine::{
    BackfillReport, ExplainOutcome, RewriteProduct, SearchEngine, SearchTuning, TranscriptHit,
};
// 候选窗钳制常量（检索域不变量）：测试白盒引用 `crate::/
// super::BM25_WEIGHT_WINDOW_CAP` 路径保活（core 侧原为私有 const，此处
// 经 re-export 等值可达）。
pub use lingtai_search::engine::BM25_WEIGHT_WINDOW_CAP;
// 图谱消费面（GraphHit 族 + anchor）与图谱域服务（GraphService）已迁
// lingtai-graph；shim 保 `lingtai_core::<名>` 旧路径可达（重构期过渡）。
pub use lingtai_graph::{EntityNode, EntitySubGraph, GraphHit, GraphService, graph_hits_anchor};
pub use lingtai_types::reasons;
pub mod sqlite;
pub mod timeannot;
pub mod tpointer;
pub mod vector;

// backfill 报告（[`Lingtai::backfill_embeddings`] 的产物，
// REST `POST /api/admin/embed-backfill` 原样透出）。本体已迁
// lingtai-search::engine，此处经 crate 根 re-export 保路径（上方
// `pub use`）；类型注记见彼处。

// transcript 通道命中（M91 T3）本体已迁 lingtai-search::engine（crate
// 根 re-export 保 `lingtai_core::TranscriptHit` 路径——serve/MCP 两
// 消费面零改）；`adjacent` 邻段语义见彼处字段注。

// M60 改写双产物（BM25 关键词 + 时间档）的跨通道共享形态本体已迁
// lingtai-search::engine（crate 根 re-export 保
// `lingtai_core::RewriteProduct` 路径）。

// 批 13b T4 过渡：`Lingtai` 门面本体已迁 lingtai-memory::facade；
// 此处 re-export 保 core 内测试（T5 迁移前）与旧引用路径绿，T6 清退。
pub use lingtai_memory::Lingtai;

#[cfg(test)]
mod graph_hits_tests {
    use super::{GraphHit, Lingtai, graph_hits_anchor};
    use crate::model::{MemoryStatus, MemoryType, NewMemory};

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
        }
    }

    /// 两节点一关系的最小图：lingtai →依赖→ postgresql（溯源 = active 记忆）。
    async fn seed_two_node(lt: &Lingtai) -> String {
        let m = lt
            .add(sem("lingtai 的存储依赖 postgresql。"))
            .await
            .unwrap();
        let a = lt
            .store
            .upsert_entity("lingtai", SCOPE, Some("project"))
            .await
            .unwrap();
        let b = lt
            .store
            .upsert_entity("PostgreSQL", SCOPE, None)
            .await
            .unwrap();
        lt.store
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
        let lt = Lingtai::open(dir.path()).unwrap();
        let mem_id = seed_two_node(&lt).await;
        lt.set_entity_graph_query(true, 1);

        // token 原文命中（查询词 == 实体名）+ 大小写折叠
        let hits = lt.search_graph_hits("PostgreSQL", SCOPE, 1).await.unwrap();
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
        let hits = lt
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
        lt.set_status(&mem_id, MemoryStatus::Pending, "t", "重审")
            .await
            .unwrap();
        let hits = lt.search_graph_hits("postgresql", SCOPE, 1).await.unwrap();
        assert_eq!(hits[0].src_status, "pending");
        lt.set_status(&mem_id, MemoryStatus::Archived, "t", "审")
            .await
            .unwrap();
        let hits = lt.search_graph_hits("postgresql", SCOPE, 1).await.unwrap();
        assert_eq!(hits.len(), 1, "实体面不滤状态（archived 如实呈现）");
        assert_eq!(hits[0].src_status, "archived");
    }

    /// hops 语义（1 跳 vs 2 跳子图差）：alpha→beta→gamma 链上以 alpha
    /// 锚定——hops=1 只取直接边；hops=2 追加 beta 的出边；0/越界钳
    /// 制到 [1,2]（与 T1 `ensure_edge_hops`/serve `entity_graph_hops`
    /// 同口径，消费面预钳防各自为政）。顺带锁 name⊃token 方向（查询
    /// "pg" 命中实体 "pgbouncer"——实体名含查询词）。
    #[tokio::test]
    async fn graph_hits_hops_semantics_and_reverse_containment() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        let m1 = lt.add(sem("alpha 迁移到 beta。")).await.unwrap();
        let m2 = lt.add(sem("beta 又被 gamma 替代。")).await.unwrap();
        let mut ids = Vec::new();
        for name in ["alpha", "beta", "gamma", "pgbouncer"] {
            ids.push(lt.store.upsert_entity(name, SCOPE, None).await.unwrap());
        }
        lt.store
            .insert_relation(&ids[0], &ids[1], "迁移到", &m1.id, SCOPE)
            .await
            .unwrap();
        lt.store
            .insert_relation(&ids[1], &ids[2], "被替代", &m2.id, SCOPE)
            .await
            .unwrap();
        lt.set_entity_graph_query(true, 2);

        let one = lt.search_graph_hits("alpha", SCOPE, 1).await.unwrap();
        assert_eq!(one.len(), 1, "1 跳只有直接边 alpha→beta");
        assert_eq!(one[0].dst_name, "beta");

        let two = lt.search_graph_hits("alpha", SCOPE, 2).await.unwrap();
        assert_eq!(two.len(), 2, "2 跳追加 beta→gamma");
        assert!(two.iter().any(|h| h.dst_name == "gamma"));

        // 钳制：0 → 1、99 → 2（不报错，收边语义）
        assert_eq!(
            lt.search_graph_hits("alpha", SCOPE, 0).await.unwrap().len(),
            1,
            "hops=0 钳 1"
        );
        assert_eq!(
            lt.search_graph_hits("alpha", SCOPE, 99)
                .await
                .unwrap()
                .len(),
            2,
            "hops=99 钳 2"
        );

        // name ⊃ token：查询 "pg" 命中实体 "pgbouncer"（无关系 → 空图，
        // 但不报错——锚定实体无邻接是合法空态）
        assert!(
            lt.search_graph_hits("pg", SCOPE, 2)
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
        let lt = Lingtai::open(dir.path()).unwrap();
        let m = lt.add(sem("参与度与apple的钱包正文。")).await.unwrap();
        let mut ids = Vec::new();
        for name in ["参与度", "apple", "钱", "r", "向量"] {
            ids.push(lt.store.upsert_entity(name, SCOPE, None).await.unwrap());
        }
        for i in 0..ids.len() {
            let dst = ids[(i + 1) % ids.len()].clone();
            lt.store
                .insert_relation(&ids[i], &dst, "关联", &m.id, SCOPE)
                .await
                .unwrap();
        }
        lt.set_entity_graph_query(true, 1);

        // ① 单字 token：含该字的实体名不再命中
        assert!(
            lt.search_graph_hits("与", SCOPE, 1)
                .await
                .unwrap()
                .is_empty(),
            "单字 token「与」不命中含它的实体名「参与度」"
        );
        assert!(
            lt.search_graph_hits("a", SCOPE, 1)
                .await
                .unwrap()
                .is_empty(),
            "单字母 token「a」不命中含它的实体名「apple」"
        );
        assert!(
            lt.search_graph_hits("与 a", SCOPE, 1)
                .await
                .unwrap()
                .is_empty(),
            "纯单字 token 查询整体空"
        );

        // ② 单字实体名：长 token 内含单字名不再命中
        assert!(
            lt.search_graph_hits("钱包设计", SCOPE, 1)
                .await
                .unwrap()
                .is_empty(),
            "单字实体名「钱」不参与互含（token⊃name 侧拦）"
        );
        assert!(
            lt.search_graph_hits("rust语言", SCOPE, 1)
                .await
                .unwrap()
                .is_empty(),
            "单字母实体名「r」不参与互含（token⊃name 侧拦）"
        );

        // ③ ≥2 字符匹配不变：整 token 内含「向量」仍命中（环拓扑下
        //    无向邻接入边 r→向量 + 出边 向量→参与度 恰 2 条——单字
        //    实体 r 作为邻接端点在场是子图遍历语义，门只拦锚定不拦
        //    邻居端点）
        let hits = lt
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
        let lt = Lingtai::open(dir.path()).unwrap();
        let m = lt.add(sem("bm25 与 向量 的 融合 结论。")).await.unwrap();
        let mut legit = Vec::new();
        for name in ["bm25", "向量", "融合结论"] {
            legit.push(lt.store.upsert_entity(name, SCOPE, None).await.unwrap());
        }
        lt.store
            .insert_relation(&legit[0], &legit[1], "融合", &m.id, SCOPE)
            .await
            .unwrap();
        lt.store
            .insert_relation(&legit[1], &legit[2], "得出", &m.id, SCOPE)
            .await
            .unwrap();
        // 噪声分量：单字实体自有边（与门判断无关的独立连通分量——
        // 无门口径下被单字 token/嵌名锚定连带出块）
        let mut noise = Vec::new();
        for name in ["与", "的", "论"] {
            noise.push(lt.store.upsert_entity(name, SCOPE, None).await.unwrap());
        }
        lt.store
            .insert_relation(&noise[0], &noise[1], "关联", &m.id, SCOPE)
            .await
            .unwrap();
        lt.store
            .insert_relation(&noise[1], &noise[2], "关联", &m.id, SCOPE)
            .await
            .unwrap();
        lt.set_entity_graph_query(true, 1);

        // 「X 与 Y 的结论」形态：token = [bm25, 与, 向量的融合结论]
        //（「与」单字被拦；「的」「论」单字实体名嵌长 token 被拦；
        //  bm25/向量/融合结论 三个 ≥2 字符锚定照常）
        let hits = lt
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
            lt.search_graph_hits("与 的 论", SCOPE, 1)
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
        let lt = Lingtai::open(dir.path()).unwrap();
        let mem_id = seed_two_node(&lt).await;
        // postgresql 挂双别名：pgsql（与 canonical 名零互含——别名路径
        // 的唯一命中通道）+ postgres（brief 例形态，与 canonical 名互含）
        let mut pg = lt
            .store
            .entities_for(SCOPE, Some(&["postgresql".to_string()]))
            .await
            .unwrap();
        let pg_id = pg.remove(0).id;
        lt.store
            .link_entity_alias(&pg_id, "pgsql", SCOPE, "dream.entity")
            .await
            .unwrap();
        lt.store
            .link_entity_alias(&pg_id, "postgres", SCOPE, "dream.entity")
            .await
            .unwrap();
        lt.set_entity_graph_query(true, 1);

        // ① 别名唯一命中通道：token "pgsql" 与 canonical 名零互含
        //    （postgresql ⊅ pgsql 且 pgsql ⊉ postgresql）——命中只能来自
        //    别名条目，且产出 canonical 三元组
        let hits = lt.search_graph_hits("pgsql", SCOPE, 1).await.unwrap();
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
        let hits = lt.search_graph_hits("postgres", SCOPE, 1).await.unwrap();
        assert_eq!(hits.len(), 1, "名 + 别名双通道命中同一 canonical：种子去重");
        assert_eq!(hits[0].dst_name, "postgresql");

        // ③ 三通道（canonical 名 + 双别名）同查询：仍单三元组
        let hits = lt
            .search_graph_hits("postgresql postgres pgsql", SCOPE, 1)
            .await
            .unwrap();
        assert_eq!(
            hits.len(),
            1,
            "canonical 经名 + 多别名重复命中：种子集单 id"
        );

        // ④ canonical 直查与无别名现状同形（别名数据不漂移 canonical 路径）
        let hits = lt.search_graph_hits("postgresql", SCOPE, 1).await.unwrap();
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

    /// M57 Part A：长度门沿既有 [`MIN_MATCH_CHARS`] = 2 扩到别名条目——
    /// 单字符别名不参与互含（与既有单字实体名同口径：宽匹配噪声主源）。
    /// canonical 实体挂边保证断言区分度：空图结论只能来自门，不可能来自
    /// 「锚定实体无邻接」的合法空态。
    #[tokio::test]
    async fn graph_hits_alias_length_gate() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        let m = lt.add(sem("alpha 连接 beta。")).await.unwrap();
        let a = lt.store.upsert_entity("alpha", SCOPE, None).await.unwrap();
        let b = lt.store.upsert_entity("beta", SCOPE, None).await.unwrap();
        lt.store
            .insert_relation(&a, &b, "连接", &m.id, SCOPE)
            .await
            .unwrap();
        // 单字符别名挂 alpha（"z"）：无长度门时 token "zzz" ⊇ "z" 旧口径
        // 会锚定 alpha 出块
        lt.store
            .link_entity_alias(&a, "z", SCOPE, "dream.entity")
            .await
            .unwrap();
        lt.set_entity_graph_query(true, 1);

        // 长 token 内含单字别名：token 侧过门、别名条目侧被拦 → 空图
        assert!(
            lt.search_graph_hits("zzz", SCOPE, 1)
                .await
                .unwrap()
                .is_empty(),
            "单字符别名不参与互含（token⊃alias 侧拦）"
        );
        // 单字 token 精确命中单字别名：两侧同门（既有口径——门判两侧）
        assert!(
            lt.search_graph_hits("z", SCOPE, 1)
                .await
                .unwrap()
                .is_empty(),
            "单字 token 即便与别名精确相等也不锚定"
        );
        // 对照：canonical 路径不受在场单字别名波及
        let hits = lt.search_graph_hits("alpha", SCOPE, 1).await.unwrap();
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
        let lt = Lingtai::open(dir.path()).unwrap();
        let m = lt.add(sem("alpha 连接 beta。")).await.unwrap();
        let a = lt.store.upsert_entity("alpha", SCOPE, None).await.unwrap();
        let b = lt.store.upsert_entity("beta", SCOPE, None).await.unwrap();
        lt.store
            .insert_relation(&a, &b, "连接", &m.id, SCOPE)
            .await
            .unwrap();
        lt.store
            .link_entity_alias(&b, "pgbeta", SCOPE, "dream.entity")
            .await
            .unwrap();

        // 双 miss → None（canonical 与别名都不在）
        assert!(
            lt.entity_neighborhood("nosuch", SCOPE, 1)
                .await
                .unwrap()
                .is_none(),
            "双 miss → None"
        );
        // 别名 seed → 解析 canonical beta；节点报 canonical 名、degree=1
        let sub = lt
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
            lt.entity_neighborhood("alpha", SCOPE, 3).await.is_err(),
            "hops 越界明确报错"
        );
    }

    /// M57 Part A：别名拉取 fail-open（沿 M47 A-1 降级铁则）——存储抖动
    /// 只丢扩展候选不丢搜索：`list_entity_aliases` 注入失败后别名通道退化
    /// 为空集（Ok 不 Err），canonical 通道照常出块。注入夹具借
    /// hybrid_tests 的 TouchFail（失败注入专用件，M57 起跨测试模块共享）。
    #[tokio::test]
    async fn graph_hits_alias_pull_failure_fail_open() {
        let dir = tempfile::tempdir().unwrap();
        let inner =
            crate::sqlite::SqliteStore::open_with_dims(&dir.path().join("lingtai.db"), 2).unwrap();
        let inject = std::sync::Arc::new(crate::hybrid_tests::TouchFail {
            inner: std::sync::Arc::new(inner),
            fail_list: std::sync::atomic::AtomicBool::new(false),
            fail_aliases: std::sync::atomic::AtomicBool::new(false),
            knn_ks: Default::default(),
        });
        let lt = Lingtai::open_with_backend(dir.path(), inject.clone())
            .await
            .unwrap();
        // 建图 + 挂别名（fail_aliases 闭合前正常转发——沿 fail_list 先例）
        let mem_id = seed_two_node(&lt).await;
        let mut pg = lt
            .store
            .entities_for(SCOPE, Some(&["postgresql".to_string()]))
            .await
            .unwrap();
        let pg_id = pg.remove(0).id;
        lt.store
            .link_entity_alias(&pg_id, "pgsql", SCOPE, "dream.entity")
            .await
            .unwrap();
        lt.set_entity_graph_query(true, 1);

        // 前置：别名通道正常时 "pgsql" 命中（区别于下方降级空集）
        assert_eq!(
            lt.search_graph_hits("pgsql", SCOPE, 1).await.unwrap().len(),
            1,
            "前置：别名拉取正常时别名通道命中"
        );

        // 注入失败：别名拉取 Err → warn 后按空别名集继续（fail-open）
        inject
            .fail_aliases
            .store(true, std::sync::atomic::Ordering::Relaxed);
        let hits = lt.search_graph_hits("pgsql", SCOPE, 1).await.unwrap();
        assert!(
            hits.is_empty(),
            "fail-open：丢扩展候选（别名通道退化空集）不 Err"
        );

        // canonical 通道不受波及：搜索不丢
        let hits = lt.search_graph_hits("postgresql", SCOPE, 1).await.unwrap();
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
        let lt = Lingtai::open(dir.path()).unwrap();
        seed_two_node(&lt).await;

        // disabled（缺省）：有数据也恒空
        assert!(
            lt.search_graph_hits("postgresql", SCOPE, 1)
                .await
                .unwrap()
                .is_empty(),
            "缺省关（[dream.entity_graph] enabled=false）恒空图"
        );

        lt.set_entity_graph_query(true, 1);

        // team scope：直接落图的 team 行（绕过 dream 抽取面）也不出图
        let tm = lt
            .add(NewMemory {
                scope: "team:eng".into(),
                body: "团队库正文足够长咯。".into(),
                ..sem("占位")
            })
            .await
            .unwrap();
        let ta = lt
            .store
            .upsert_entity("teamapi", "team:eng", None)
            .await
            .unwrap();
        let tb = lt
            .store
            .upsert_entity("teamdb", "team:eng", None)
            .await
            .unwrap();
        lt.store
            .insert_relation(&ta, &tb, "调用", &tm.id, "team:eng")
            .await
            .unwrap();
        assert!(
            lt.search_graph_hits("teamapi", "team:eng", 1)
                .await
                .unwrap()
                .is_empty(),
            "team scope 恒空图（R-M47-5）"
        );

        // 无匹配 / 空白查询 / 他 personal scope（无数据）
        assert!(
            lt.search_graph_hits("zzz不匹配词", SCOPE, 1)
                .await
                .unwrap()
                .is_empty()
        );
        assert!(
            lt.search_graph_hits("   ", SCOPE, 1)
                .await
                .unwrap()
                .is_empty()
        );
        assert!(lt.search_graph_hits("", SCOPE, 1).await.unwrap().is_empty());
        assert!(
            lt.search_graph_hits("postgresql", "personal:alice", 1)
                .await
                .unwrap()
                .is_empty(),
            "scope 隔离：他 personal 库不可见（M18）"
        );

        // scope 隔离再证：alice 库有同名实体也不串
        let am = lt
            .add(NewMemory {
                scope: "personal:alice".into(),
                body: "alice 库的同名实体正文呀。".into(),
                ..sem("占位")
            })
            .await
            .unwrap();
        let aa = lt
            .store
            .upsert_entity("postgresql", "personal:alice", None)
            .await
            .unwrap();
        let ab = lt
            .store
            .upsert_entity("sqlite", "personal:alice", None)
            .await
            .unwrap();
        lt.store
            .insert_relation(&aa, &ab, "迁移到", &am.id, "personal:alice")
            .await
            .unwrap();
        let mine = lt.search_graph_hits("postgresql", SCOPE, 1).await.unwrap();
        assert_eq!(mine.len(), 1);
        assert_eq!(mine[0].source_memory_id, mem_id_of(&lt, SCOPE).await);
    }

    async fn mem_id_of(lt: &Lingtai, scope: &str) -> String {
        lt.store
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
}
