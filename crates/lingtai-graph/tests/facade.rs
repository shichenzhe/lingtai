//! 门面（Lingtai）黏连用例：缺省装配 / 镜像容错 / 镜像正向链。
//!
//! 驻 integration 目标而非 lib 内嵌：lib 测试目标下 lingtai-core 与本
//! crate 形成双副本（cfg(test) 本体 + core 链接的 rlib），trait 身份不
//! 统一无法编译；integration 目标链接同一 rlib 无此问题。助手为 lib
//! graph_tests 侧同源副本（批 3 core/pg.rs facade_tests 先例），批 12+
//! 随 GraphService 归位收敛。

use std::sync::Arc;

use lingtai_graph::Neo4jGraph;
use lingtai_store::backend::NewEdge;
use lingtai_types::model::{MemoryStatus, MemoryType, NewMemory};

mod facade_tests {
    use super::*;

    /// ⑤ 缺省 relational 零变化：门面缺省挂 RelationalGraph（SQLite 开箱
    /// 即用——graph_neighborhood 可用、sync 零动作）。既有全量测试套零
    /// 漂移由本任务全量回归证明（缺省路径零新 SQL）。
    #[tokio::test]
    async fn default_backend_is_relational_and_functional() {
        let dir = tempfile::tempdir().unwrap();
        let lt = lingtai_core::Lingtai::open_with_dims(dir.path(), 2).unwrap();
        let a = lt.add(nm("缺省锚甲", "personal:hjx")).await.unwrap();
        let b = lt.add(nm("缺省锚乙", "personal:hjx")).await.unwrap();
        lt.store
            .replace_edges(&a.id, &[new_edge(&b.id, 0.5)])
            .await
            .unwrap();
        // 门面查询委托缺省 RelationalGraph
        let s = lt
            .graph_neighborhood(std::slice::from_ref(&a.id), 1, None)
            .await
            .unwrap();
        assert_eq!(s.edges.len(), 1, "缺省门面邻域可用");
        assert_eq!(s.nodes.len(), 2, "缺省门面节点装配");
        assert!(
            s.nodes.iter().all(|n| n.scope == "personal:hjx"),
            "缺省门面元数据装配"
        );
    }

    /// ⑭ Neo4j 失败容错：表写成功 + 镜像失败 → 门面
    /// replace_edges 照常 Ok、**表不回滚**、失败计数可见（+warn，日志
    /// 面）。失败注入 = 死端口驱动（neo4rs 池惰性建连：构造成功、语句
    /// 必败——免容器停启）。表恒为源的最终一致纪律直证。
    #[tokio::test]
    async fn neo4j_mirror_failure_warns_counts_and_never_rolls_back() {
        let dir = tempfile::tempdir().unwrap();
        let lt = lingtai_core::Lingtai::open_with_dims(dir.path(), 2).unwrap();
        let dead = neo4rs::Graph::new("neo4j://127.0.0.1:1", "neo4j", "x")
            .await
            .expect("死端口池构造（惰性建连成功）");
        let n4 = Arc::new(Neo4jGraph::from_graph(dead, Arc::clone(&lt.store)));
        lt.set_edge_mirror(n4.clone());
        let a = lt.add(nm("容错锚甲", "personal:hjx")).await.unwrap();
        let b = lt.add(nm("容错锚乙", "personal:hjx")).await.unwrap();
        // 表写成功 + 镜像失败：Ok 返回（不回滚不报错）、表有边、计数 +1
        lt.replace_edges(&a.id, &[new_edge(&b.id, 0.55)])
            .await
            .expect("镜像失败不得使表写失败（R-M24-1：表恒为源）");
        let table = lt
            .store
            .edges_for(std::slice::from_ref(&a.id), 1)
            .await
            .unwrap();
        assert_eq!(table.len(), 1, "表已提交不回滚（表恒为源）");
        assert!((table[0].weight - 0.55).abs() < 1e-9, "表侧 weight 原值");
        assert_eq!(n4.mirror_failure_count(), 1, "镜像失败计数可见（+1）");
        // 第二轮：计数累加；表侧全换语义照常（0.55 → 0.6）
        lt.replace_edges(&a.id, &[new_edge(&b.id, 0.6)])
            .await
            .expect("连续失败仍不阻断表写");
        let table2 = lt
            .store
            .edges_for(std::slice::from_ref(&a.id), 1)
            .await
            .unwrap();
        assert_eq!(table2.len(), 1, "表侧全换语义不受镜像失败影响");
        assert!((table2[0].weight - 0.6).abs() < 1e-9, "表侧 weight 更新");
        assert_eq!(n4.mirror_failure_count(), 2, "计数累加（每次失败都计）");
    }

    /// ⑮ 镜像正向链（17687 真容器）：门面 replace_edges 提交后镜像即时
    /// 反映，且**全换语义同镜像**（缩批删旧边——mirror_replace 删触达 +
    /// 建新集同事务）；门面邻域查询委托 Neo4j 后端（sqlite 表 + Neo4j
    /// 图的解耦组合在门面级打通）。
    #[tokio::test]
    async fn neo4j_mirror_replace_semantics_on_facade() {
        let Some((uri, user, pass)) = neo4j_env() else {
            eprintln!("skip-warn: LINGTAI_TEST_NEO4J_URI 未设置，Neo4j 用例跳过");
            return;
        };
        let _g = NEO4J_GUARD.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let lt = lingtai_core::Lingtai::open_with_dims(dir.path(), 2).unwrap();
        let n4 = Arc::new(
            Neo4jGraph::attach(&uri, &user, &pass, Arc::clone(&lt.store))
                .await
                .expect("attach Neo4j 容器"),
        );
        n4.wipe_for_test().await.unwrap();
        lt.set_graph_backend(n4.clone());
        lt.set_edge_mirror(n4.clone());
        let mut ms = Vec::new();
        for i in 0..3 {
            ms.push(
                lt.add(nm(&format!("镜像锚{i}"), "personal:hjx"))
                    .await
                    .unwrap(),
            );
        }
        let mut ids: Vec<&str> = ms.iter().map(|m| m.id.as_str()).collect();
        ids.sort_unstable();
        // 全换镜像：一批两边 → 图 2 边（提交后即时同步）
        lt.replace_edges(ids[1], &[new_edge(ids[0], 0.5), new_edge(ids[2], 0.6)])
            .await
            .unwrap();
        let s1 = lt
            .graph_neighborhood(&[ids[0].to_string()], 2, None)
            .await
            .unwrap();
        assert_eq!(s1.edges.len(), 2, "镜像即时反映（表提交后同步）");
        // 缩批：一批一边 → 图 1 边（删触达同镜像——全换不留旧）
        lt.replace_edges(ids[1], &[new_edge(ids[0], 0.5)])
            .await
            .unwrap();
        let s2 = lt
            .graph_neighborhood(&[ids[0].to_string()], 2, None)
            .await
            .unwrap();
        assert_eq!(s2.edges.len(), 1, "全换语义镜像（缩批删旧边）");
        assert_eq!(n4.mirror_failure_count(), 0, "真容器正向链零失败计数");
    }

    /// Neo4j 容器（lingtai-neo4j-test @17687）用例串行锁：Neo4j 独立
    /// server（无 PG advisory key 面）、夹具存储面用 sqlite——与 PG 三库
    /// 测试套无共享实例，独立锁即可。
    static NEO4J_GUARD: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    /// `LINGTAI_TEST_NEO4J_URI`（`neo4j://user:pass@host:port`）→ attach
    /// 参数形态 `(uri, user, password)`：userinfo 拆出显式传参（与配置面
    /// `[storage.graph.neo4j]` 三键同形）。
    fn neo4j_env() -> Option<(String, String, String)> {
        let uri = std::env::var("LINGTAI_TEST_NEO4J_URI").ok()?;
        let (scheme, rest) = uri.split_once("://")?;
        let (userinfo, host) = rest.split_once('@')?;
        let (user, pass) = userinfo.split_once(':')?;
        Some((
            format!("{scheme}://{host}"),
            user.to_string(),
            pass.to_string(),
        ))
    }

    fn nm(body: &str, scope: &str) -> NewMemory {
        NewMemory {
            type_: MemoryType::Episodic,
            scope: scope.into(),
            title: Some(format!("t-{body}")),
            body: body.into(),
            confidence: 0.6,
            status: MemoryStatus::Pending,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
        }
    }

    fn new_edge(dst: &str, weight: f64) -> NewEdge {
        NewEdge {
            dst_id: dst.to_string(),
            weight,
            reason: "rule:knn".to_string(),
        }
    }
}
