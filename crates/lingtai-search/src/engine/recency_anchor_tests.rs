//! recency 锚点用例（`SearchEngine::weight_parts` / `recency_anchor_days_ago`）：
//! 锚点 = 最近访问 / 创建 / 修改里最晚的一个。自 engine.rs 的内联测试模块挪出——
//! engine.rs 守生产文件 2000 行硬上限。

// ---- recency 锚点 = 最近访问 / 创建 / 修改里最晚的一个 ----

use lingtai_types::model::{Memory, MemoryStatus, MemoryType};

/// 锚点用例的记忆行：只有三个时间戳随用例变，其余取定值。
fn anchor_row(created: &str, modified: &str, accessed: Option<&str>) -> Memory {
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
        created_at: created.into(),
        modified_at: modified.into(),
        last_accessed_at: accessed.map(str::to_string),
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: "2026-11-15T00:00:00.000000000Z".into(),
        pinned: false,
    }
}

fn anchor_now() -> chrono::DateTime<chrono::Utc> {
    chrono::DateTime::parse_from_rfc3339("2026-12-20T00:00:00Z")
        .unwrap()
        .with_timezone(&chrono::Utc)
}

/// 锚点取 `last_accessed_at` / `created_at` / `modified_at` 里可解析者的
/// 最晚者：只有写入时间（访问为 None）也有加成（改前无加成）；访问与
/// 修改谁晚按谁；都不可解析 → 无信号；recency 因子关 → 无信号。
#[test]
fn recency_anchor_takes_latest_of_access_creation_and_modification() {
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

    // 只有写入时间（刚落库的行）：按写入时刻算——改前是 None
    assert_eq!(
        boost_of(
            &anchor_row("2026-11-01T00:00:00Z", "2026-12-20T00:00:00Z", None),
            &w
        ),
        Some(0.1),
        "锚点 = 修改时刻（与 now 同刻）→ 最强加成"
    );
    // 访问晚于修改 → 按访问
    assert_eq!(
        boost_of(
            &anchor_row(
                "2026-11-01T00:00:00Z",
                "2026-12-01T00:00:00Z",
                Some("2026-12-10T00:00:00Z")
            ),
            &w
        ),
        Some(ten_days)
    );
    // 修改晚于访问 → 按修改
    assert_eq!(
        boost_of(
            &anchor_row(
                "2026-11-01T00:00:00Z",
                "2026-12-10T00:00:00Z",
                Some("2026-12-01T00:00:00Z")
            ),
            &w
        ),
        Some(ten_days)
    );
    // 都不可解析 → 无信号
    assert_eq!(
        boost_of(
            &anchor_row("not-a-time", "not-a-time", Some("not-a-time")),
            &w
        ),
        None
    );
    // recency 因子关 → 无信号（既有行为）
    assert_eq!(
        boost_of(
            &anchor_row("2026-11-01T00:00:00Z", "2026-12-20T00:00:00Z", None),
            &SearchWeights::default()
        ),
        None
    );
}

/// 手算：三个都在时取最晚；访问不可解析时退到写入时间；只有访问时刻
/// 可解析时与既有算法（访问时刻取整到秒的毫秒差 / 86_400_000）逐位相等。
#[test]
fn recency_anchor_days_ago_hand_computed() {
    use super::SearchEngine;
    let now = anchor_now();
    let days = |m: &Memory| SearchEngine::recency_anchor_days_ago(m, now);
    assert_eq!(
        days(&anchor_row(
            "2026-11-01T00:00:00Z",
            "2026-12-05T00:00:00Z",
            Some("2026-12-10T00:00:00Z")
        )),
        Some(10.0)
    );
    assert_eq!(
        days(&anchor_row(
            "2026-11-01T00:00:00Z",
            "2026-12-10T00:00:00Z",
            Some("2026-12-05T00:00:00Z")
        )),
        Some(10.0)
    );
    assert_eq!(
        days(&anchor_row(
            "2026-11-01T00:00:00Z",
            "2026-12-10T00:00:00Z",
            Some("not-a-time")
        )),
        Some(10.0)
    );
    let legacy = anchor_row(
        "not-a-time",
        "not-a-time",
        Some("2026-12-10T00:00:00.250+00:00"),
    );
    let old = {
        let t = chrono::DateTime::parse_from_rfc3339("2026-12-10T00:00:00.250+00:00")
            .unwrap()
            .with_timezone(&chrono::Utc);
        let now_s = chrono::DateTime::<chrono::Utc>::from_timestamp(now.timestamp(), 0).unwrap();
        let t_s = chrono::DateTime::<chrono::Utc>::from_timestamp(t.timestamp(), 0).unwrap();
        (now_s - t_s).num_milliseconds() as f64 / 86_400_000.0
    };
    assert_eq!(days(&legacy), Some(old), "与既有算法逐位相等");
    assert_eq!(days(&anchor_row("not-a-time", "not-a-time", None)), None);
}
