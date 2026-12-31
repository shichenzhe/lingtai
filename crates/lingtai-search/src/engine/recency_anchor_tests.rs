//! recency 锚点用例（`SearchEngine::weight_parts` / `recency_anchor_days_ago`）：
//! 锚点 = `occurred_at` 单键（业务发生时间——读面对缺值行回落 created_at；
//! 访问回写与编辑不再挪锚，2026-12-31 #59/#73 批）。自 engine.rs 的内联测试
//! 模块挪出——engine.rs 守生产文件 2000 行硬上限。

// ---- recency 锚点 = occurred_at 单键 ----

use lingtai_types::model::{Memory, MemoryStatus, MemoryType};

/// 锚点用例的记忆行：occurred_at / 修改 / 访问随用例变，其余取定值
/// （created_at 定值——新锚点不读它，留着当「不再进锚」的对照）。
fn anchor_row(occurred: &str, modified: &str, accessed: Option<&str>) -> Memory {
    Memory {
        id: "m1".into(),
        type_: MemoryType::Episodic,
        scope: "personal:hjx".into(),
        title: Some("规则".into()),
        body: "b".into(),
        confidence: 0.5,
        status: MemoryStatus::Active,
        tags: vec![],
        sources: vec![],
        created_at: "2026-11-15T00:00:00.000000000Z".into(),
        modified_at: modified.into(),
        last_accessed_at: accessed.map(str::to_string),
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: occurred.into(),
        pinned: false,
    }
}

fn anchor_now() -> chrono::DateTime<chrono::Utc> {
    chrono::DateTime::parse_from_rfc3339("2026-12-20T00:00:00Z")
        .unwrap()
        .with_timezone(&chrono::Utc)
}

/// 锚点 = `occurred_at` 单键：访问回写与修改不再挪锚（同 occurred_at 的
/// 行同 boost，访问/修改怎么变都一样）；occurred_at 不可解析 → 无信号
/// （不回落修改/访问）；recency 因子关 → 无信号。
#[test]
fn recency_anchor_is_occurred_at_regardless_of_access_and_modification() {
    use super::SearchEngine;
    use crate::vector::SearchWeights;
    let now = anchor_now();
    let w = SearchWeights {
        recency_weight: 0.1,
        recency_tau_days: 30.0,
        ..Default::default()
    };
    let boost_of = |m: &Memory, w: &SearchWeights| SearchEngine::weight_parts(Some(m), w, now).0;
    let ten_days = (0.1 * (-10.0f64 / 30.0).exp()) as f32;

    // occurred_at 与 now 同刻 → 最强加成（访问/修改无论多旧都一样）
    assert_eq!(
        boost_of(
            &anchor_row("2026-12-20T00:00:00Z", "2026-11-01T00:00:00Z", None),
            &w
        ),
        Some(0.1),
        "锚点 = occurred_at（与 now 同刻）→ 最强加成"
    );
    // 同 occurred_at：访问回写刚发生、修改刚发生，boost 不动（锚不读它们）
    assert_eq!(
        boost_of(
            &anchor_row(
                "2026-12-10T00:00:00Z",
                "2026-12-20T00:00:00Z",
                Some("2026-12-20T00:00:00Z")
            ),
            &w
        ),
        Some(ten_days),
        "访问与修改再新也不挪锚"
    );
    // occurred_at 不可解析 → 无信号（不回落修改/访问——修改在场且可解析）
    assert_eq!(
        boost_of(
            &anchor_row(
                "not-a-time",
                "2026-12-20T00:00:00Z",
                Some("2026-12-20T00:00:00Z")
            ),
            &w
        ),
        None
    );
    // recency 因子关 → 无信号（既有行为）
    assert_eq!(
        boost_of(
            &anchor_row("2026-12-20T00:00:00Z", "2026-11-01T00:00:00Z", None),
            &SearchWeights::default()
        ),
        None
    );
}

/// 手算：锚点只由 occurred_at 决定——访问与修改在场也不变；带时区偏移
/// 的 occurred_at 按绝对时刻算（亚秒裁到秒）；不可解析 → None。
#[test]
fn recency_anchor_days_ago_hand_computed() {
    use super::SearchEngine;
    let now = anchor_now();
    let days = |m: &Memory| SearchEngine::recency_anchor_days_ago(m, now);
    assert_eq!(
        days(&anchor_row(
            "2026-12-10T00:00:00Z",
            "2026-12-20T00:00:00Z",
            Some("2026-12-20T00:00:00Z")
        )),
        Some(10.0),
        "访问/修改与 occurred_at 差十年也只按 occurred_at"
    );
    // 带时区偏移：2026-12-10T08:00:00+08:00 = 2026-12-10T00:00:00Z → 10 天
    assert_eq!(
        days(&anchor_row(
            "2026-12-10T08:00:00+08:00",
            "2026-11-01T00:00:00Z",
            None
        )),
        Some(10.0)
    );
    // 亚秒裁到秒：锚点 00:00:00.250 与 00:00:00 同 boost（整秒取整）
    assert_eq!(
        days(&anchor_row(
            "2026-12-10T00:00:00.250+00:00",
            "2026-11-01T00:00:00Z",
            None
        )),
        Some(10.0)
    );
    assert_eq!(
        days(&anchor_row("not-a-time", "2026-12-20T00:00:00Z", None)),
        None,
        "occurred_at 不可解析 → None"
    );
}
