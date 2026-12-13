//! 缺省 RelationalGraph 装配用例（门面 open 链组合断言）。批 13b
//! T5 自 core 时代 src/graph.rs `facade_tests` 平移，断言零改。

use lingtai_memory::Lingtai;
use lingtai_store::backend::*;
use lingtai_types::model::*;

/// ⑤ 缺省 relational 零变化：门面缺省挂 RelationalGraph（SQLite 开箱
/// 即用——graph_neighborhood 可用、sync 零动作）。缺省路径零新 SQL，
/// 全量回归证明零漂移。
#[tokio::test]
async fn default_backend_is_relational_and_functional() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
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
        occurred_at: None,
    }
}

fn new_edge(dst: &str, weight: f64) -> NewEdge {
    NewEdge {
        dst_id: dst.to_string(),
        weight,
        reason: "rule:knn".to_string(),
    }
}
