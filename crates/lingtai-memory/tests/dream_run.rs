//! M86 A4（T5）dream run 上下文门面（spec 2026-11-28）：set 后
//! [`Lingtai::append_event`] 自动向 payload 注 `run_id` additive 键 /
//! clear 后不带 / 缺省（CLI 直跑与历史语义）无键 / payload 已含显式
//! run_id 不被覆盖 / 门面外直写 store 零注入（非 dream 路径不感知，
//! 零漂移）。夹具沿 tests/proposals.rs（Lingtai::open 临时目录）。

use lingtai_memory::Lingtai;
use lingtai_types::model::NewEvent;

fn tempdir() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

/// 播种一条 dream.encode 事件（marker 区分轮次——断言不依赖排序）。
async fn seed(lt: &Lingtai, marker: i64) {
    lt.append_event(NewEvent {
        kind: "dream.encode".into(),
        actor: "dream".into(),
        payload: serde_json::json!({"marker": marker}),
    })
    .await
    .unwrap();
}

/// 按 marker 取回 payload（list_events_by_kind 全量扫）。
async fn payload_by_marker(lt: &Lingtai, marker: i64) -> serde_json::Value {
    lt.store
        .list_events_by_kind("dream.encode", 10)
        .await
        .unwrap()
        .into_iter()
        .find(|e| e.payload["marker"] == marker)
        .map(|e| e.payload)
        .expect("marker 事件应在场")
}

/// set → 注入；clear → 不带；缺省（从未 set）→ 不带。
#[tokio::test]
async fn run_context_injects_then_clears() {
    let dir = tempdir();
    let lt = Lingtai::open(dir.path()).unwrap();
    // 缺省：无 run 语义（CLI 直跑路径 / 进程刚起）
    seed(&lt, 1).await;
    // set 后：注入
    lt.set_dream_run_context("01jctxset0000000000000000");
    seed(&lt, 2).await;
    // clear 后：回到无键
    lt.clear_dream_run_context();
    seed(&lt, 3).await;

    let p1 = payload_by_marker(&lt, 1).await;
    let p2 = payload_by_marker(&lt, 2).await;
    let p3 = payload_by_marker(&lt, 3).await;
    assert!(
        p1.get("run_id").is_none(),
        "缺省无 run 上下文：payload 不带 run_id"
    );
    assert_eq!(
        p2["run_id"], "01jctxset0000000000000000",
        "set 后门面事件自动附 run_id"
    );
    assert!(p3.get("run_id").is_none(), "clear 后不带 run_id");
    // 注入不动其余键
    assert_eq!(p2["marker"], 2);
}

/// payload 已含显式 run_id → 不覆盖；门面外直写 store（login/ingest 等
/// 既有路径）→ 上下文在位也不注入。
#[tokio::test]
async fn explicit_run_id_kept_and_store_direct_unaffected() {
    let dir = tempdir();
    let lt = Lingtai::open(dir.path()).unwrap();
    lt.set_dream_run_context("01jctxcur00000000000000000");
    // 门面 + 显式键：保留调用方值
    lt.append_event(NewEvent {
        kind: "dream.encode".into(),
        actor: "dream".into(),
        payload: serde_json::json!({"marker": 1, "run_id": "01jexplicit00000000000000"}),
    })
    .await
    .unwrap();
    // 直写 store：零注入（非门面路径不感知 run 上下文）
    lt.store
        .append_event(&NewEvent {
            kind: "dream.encode".into(),
            actor: "probe".into(),
            payload: serde_json::json!({"marker": 2}),
        })
        .await
        .unwrap();

    let p1 = payload_by_marker(&lt, 1).await;
    let p2 = payload_by_marker(&lt, 2).await;
    assert_eq!(
        p1["run_id"], "01jexplicit00000000000000",
        "显式 run_id 不被上下文覆盖"
    );
    assert!(
        p2.get("run_id").is_none(),
        "store 直写路径不注入 run_id（零漂移）"
    );
}
