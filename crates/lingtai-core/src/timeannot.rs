//! 时间标注纯函数模块（M91 T4，spec 2026-11-29 §1.3-2/§1.3-4）：
//! transcript 检索命中的**确定性**时间渲染原语——无 LLM、无 IO、无状态。
//!
//! 三个消费口：
//! - [`natural_date`]：RFC3339 → 自然日期写法 `16 June 2023 (Friday)`
//!   （固定英文写法——语料为英文，与 locale 无关；解析失败原样返回，
//!   M60 fail-open 精神）；
//! - [`annotate_relative_times`]：正文相对表达标注
//!   `yesterday [i.e. 21 February 2023]`（anchor = now 锚；已知模式外
//!   原文保持）；
//! - [`render_past_conversation`]：MCP snippet 与 eval QA 上下文构造的
//!   统一组装单点（框架标签 + 日期前缀 + 相对标注——两消费面零分叉，
//!   spec §1.3-2「渲染面统一走 timeannot」）；
//! - [`TranscriptRender`]（M91 T8c，R-M91-15）：渲染模式开关——full
//!   走三件套（缺省零漂移），plain 裸 snippet 三剥（消融跑数分离
//!   渲染增益）。
//!
//! 零漂移边界：纯新增模块（transcript 通道缺省关），不触既有检索路径。

/// 英文月名（固定写法——语料为英文；手排不用 chrono 格式串，与 locale
/// 特性解耦）。
const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// 英文星期名（下标 = `chrono::Weekday::num_days_from_monday`，0=Monday）。
const WEEKDAYS: [&str; 7] = [
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];

/// `21 February 2023` 形自然日期（日 月 年）——annotation 文案与
/// [`natural_date`] 共用单点（前者无星期括注，spec §1.3-2 两种写法）。
fn day_month_year(d: chrono::NaiveDate) -> String {
    use chrono::Datelike as _;
    format!("{} {} {}", d.day(), MONTHS[d.month0() as usize], d.year())
}

/// RFC3339 → `"16 June 2023 (Friday)"`（自然日期写法；解析失败原样返回
/// ——fail-open）。日期取 UTC 面（底账 `at` 为归一 UTC 串）。
pub fn natural_date(rfc3339: &str) -> String {
    use chrono::Datelike as _;
    match chrono::DateTime::parse_from_rfc3339(rfc3339) {
        Ok(dt) => {
            let d = dt.with_timezone(&chrono::Utc).date_naive();
            format!(
                "{} ({})",
                day_month_year(d),
                WEEKDAYS[d.weekday().num_days_from_monday() as usize]
            )
        }
        // fail-open（M60 精神）：坏值不炸渲染面，原样透出由消费方裁量
        Err(_) => rfc3339.to_string(),
    }
}

/// 词元（ASCII 字母数字连续段）：`lower` 供模式匹配（大小写不敏感），
/// 原文区间 `[start, end)` 供回填（保留原大小写与内嵌空白）。
struct Word {
    start: usize,
    end: usize,
    lower: String,
}

/// 全名/3 字母缩写星期解析（chrono `FromStr` 口径，大小写不敏感——
/// 调用方已归一小写）。
fn parse_weekday(name: &str) -> Option<chrono::Weekday> {
    name.parse::<chrono::Weekday>().ok()
}

/// 纯数字词 → u64（溢出/非数字 → None——不标注，fail-open）。
fn parse_num(word: &str) -> Option<u64> {
    if word.is_empty() || !word.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    word.parse::<u64>().ok()
}

fn add_days(d: chrono::NaiveDate, n: u64) -> Option<chrono::NaiveDate> {
    d.checked_add_days(chrono::Days::new(n))
}

fn sub_days(d: chrono::NaiveDate, n: u64) -> Option<chrono::NaiveDate> {
    d.checked_sub_days(chrono::Days::new(n))
}

/// 锚定星期日：`forward = true` 取锚**后**最近该星期（严格未来；同日
/// → +7），false 取锚**前**最近该星期（严格过去；同日 → -7）——对称
/// 确定性（`last Monday` 锚周三 → 前一周期周一；`next Monday` → 下一
/// 周期周一）。
fn weekday_anchored(
    anchor: chrono::NaiveDate,
    target: chrono::Weekday,
    forward: bool,
) -> Option<chrono::NaiveDate> {
    use chrono::Datelike as _;
    let a = anchor.weekday().num_days_from_monday() as i64;
    let t = target.num_days_from_monday() as i64;
    let delta = if forward {
        let d = (t - a).rem_euclid(7);
        if d == 0 { 7 } else { d }
    } else {
        let d = (a - t).rem_euclid(7);
        if d == 0 { 7 } else { d }
    };
    if forward {
        add_days(anchor, delta as u64)
    } else {
        sub_days(anchor, delta as u64)
    }
}

/// 相对表达标注：anchor 为 now 锚。已知模式外原文保持（M60 fail-open
/// 精神）。覆盖：yesterday / tomorrow / last <weekday> / next <weekday> /
/// <n> days ago / in <n> days / last week / next week（大小写不敏感，
/// 词边界匹配）。命中形态：`<原文> [i.e. 21 February 2023]`（保留原
/// 大小写；`last/next <weekday>` 取锚前/后最近该星期——严格过去/未来，
/// 同日则 ±7，对称确定性）。
pub fn annotate_relative_times(text: &str, anchor: chrono::DateTime<chrono::Utc>) -> String {
    let bytes = text.as_bytes();
    // 词元切分（ASCII 字母数字连续段；非 ASCII 字符按 UTF-8 边界跃过
    // ——中文相对词不参与英文模式表，原样透传）
    let mut words: Vec<Word> = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if !bytes[i].is_ascii_alphanumeric() {
            let step = text[i..].chars().next().map(char::len_utf8).unwrap_or(1);
            i += step;
            continue;
        }
        let start = i;
        while i < bytes.len() && bytes[i].is_ascii_alphanumeric() {
            i += 1;
        }
        words.push(Word {
            start,
            end: i,
            lower: text[start..i].to_ascii_lowercase(),
        });
    }
    let anchor_date = anchor.date_naive();
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize; // 已拷贝到的字节位
    let mut wi = 0usize;
    while wi < words.len() {
        let w = &words[wi];
        let next1 = words.get(wi + 1).map(|x| x.lower.as_str());
        let next2 = words.get(wi + 2).map(|x| x.lower.as_str());
        // (消耗词数, 锚定日)；None = 无已知模式（原文保持）
        let matched: Option<(usize, chrono::NaiveDate)> = match w.lower.as_str() {
            "yesterday" => sub_days(anchor_date, 1).map(|d| (1, d)),
            "tomorrow" => add_days(anchor_date, 1).map(|d| (1, d)),
            "last" | "next" => {
                let forward = w.lower == "next";
                match next1 {
                    // last week / next week：±7 天
                    Some("week") => {
                        if forward {
                            add_days(anchor_date, 7).map(|d| (2, d))
                        } else {
                            sub_days(anchor_date, 7).map(|d| (2, d))
                        }
                    }
                    // last <weekday> / next <weekday>
                    Some(name) => parse_weekday(name)
                        .and_then(|wd| weekday_anchored(anchor_date, wd, forward))
                        .map(|d| (2, d)),
                    None => None,
                }
            }
            // in <n> days
            "in" => match (next1, next2) {
                (Some(n1), Some("days")) => parse_num(n1)
                    .and_then(|n| add_days(anchor_date, n))
                    .map(|d| (3, d)),
                _ => None,
            },
            // <n> days ago（首词为数字）
            _ => match (next1, next2) {
                (Some("days"), Some("ago")) => parse_num(&w.lower)
                    .and_then(|n| sub_days(anchor_date, n))
                    .map(|d| (3, d)),
                _ => None,
            },
        };
        match matched {
            Some((consume, d)) => {
                let last = &words[wi + consume - 1];
                out.push_str(&text[cursor..w.start]);
                // 原文区间回填（保留原大小写与词间空白）
                out.push_str(&text[w.start..last.end]);
                out.push_str(&format!(" [i.e. {}]", day_month_year(d)));
                cursor = last.end;
                wi += consume;
            }
            None => wi += 1,
        }
    }
    out.push_str(&text[cursor..]);
    out
}

/// M91 T4 渲染组装单点（spec §1.3-2/§1.3-4）：框架标签 + 自然日期前缀 +
/// 相对表达标注。`index` 为 1 起序号（消费方按序引用）；`at` = 事件时间
/// RFC3339 原值；`content` = 段正文（snippet 面，调用方已截断）；`anchor`
/// = now 锚（相对表达解析基准）。MCP snippet 与 eval QA 上下文构造统一
/// 走本口（两消费面零分叉）。
pub fn render_past_conversation(
    index: usize,
    at: &str,
    content: &str,
    anchor: chrono::DateTime<chrono::Utc>,
) -> String {
    format!(
        "<past_conversation index=\"{index}\">[{}] {}</past_conversation>",
        natural_date(at),
        annotate_relative_times(content, anchor)
    )
}

/// transcript snippet 渲染模式（M91 T8c，R-M91-15，`[search]
/// transcript_render`）：
/// - [`TranscriptRender::Full`]（**缺省** = "full"）：现行三件套渲染
///   （[`render_past_conversation`] 单点——框架标签 + 自然日期前缀 +
///   相对表达标注，零漂移）；
/// - [`TranscriptRender::Plain`]（"plain"）：裸 snippet——三渲染全剥
///   （无 `<past_conversation index>` 包裹、无 `[16 June 2023 (Friday)]`
///   日期前缀、无 `yesterday [i.e. …]` 相对标注，content 原样透传；
///   前 200 字符截断在上游 snippet 构造面，口径不变）。消融跑数借此
///   分离渲染增益（R-M91-15）。
///
/// 未知值由 serde 在配置解析层直接拒绝（`rename_all = "lowercase"`，
/// 沿 [`crate::vector::RerankFormat`] 配置枚举先例——serve `SearchCfg`
/// 直接消费本类型，不设 serve 侧镜像）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TranscriptRender {
    /// 现行三件套渲染（缺省，零漂移）。
    #[default]
    Full,
    /// 裸 snippet（三剥）。
    Plain,
}

impl TranscriptRender {
    /// 渲染分派单点（M91 T8c）：full 走 [`render_past_conversation`]
    /// 三件套；plain 裸 `content` 透传。签名与 full 面对齐（`index`/
    /// `at`/`anchor` plain 臂不消费）——消费方 [`TranscriptRender::
    /// render`] 一口进出，不自持 match。
    pub fn render(
        self,
        index: usize,
        at: &str,
        content: &str,
        anchor: chrono::DateTime<chrono::Utc>,
    ) -> String {
        match self {
            Self::Full => render_past_conversation(index, at, content, anchor),
            Self::Plain => content.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 锚点构造 helper：RFC3339 → UTC 时刻（测试共用）。
    fn utc(s: &str) -> chrono::DateTime<chrono::Utc> {
        chrono::DateTime::parse_from_rfc3339(s)
            .unwrap()
            .with_timezone(&chrono::Utc)
    }

    /// brief 原式：自然日期两态 + 相对标注主路径 + 无模式原文保持。
    #[test]
    fn natural_date_and_relative_annotations() {
        assert_eq!(
            natural_date("2023-06-16T05:00:00Z"),
            "16 June 2023 (Friday)"
        );
        assert_eq!(natural_date("not-a-date"), "not-a-date", "fail-open");
        let anchor = utc("2023-02-22T10:00:00Z");
        let s = annotate_relative_times(
            "I went hiking yesterday and will return next Monday.",
            anchor,
        );
        assert!(s.contains("yesterday [i.e. 21 February 2023]"), "{s}");
        assert!(s.contains("next Monday [i.e. 27 February 2023]"), "{s}");
        assert_eq!(
            annotate_relative_times("plain text no dates", anchor),
            "plain text no dates"
        );
    }

    /// 模式表全覆盖：tomorrow / in <n> days / <n> days ago / last week /
    /// next week / last <weekday>（锚 2023-02-22 Wednesday）。
    #[test]
    fn relative_pattern_table_full_coverage() {
        let anchor = utc("2023-02-22T10:00:00Z");
        let s = annotate_relative_times(
            "tomorrow, in 3 days, 2 days ago, last week, next week, last Monday",
            anchor,
        );
        assert!(s.contains("tomorrow [i.e. 23 February 2023]"), "{s}");
        assert!(s.contains("in 3 days [i.e. 25 February 2023]"), "{s}");
        assert!(s.contains("2 days ago [i.e. 20 February 2023]"), "{s}");
        assert!(s.contains("last week [i.e. 15 February 2023]"), "{s}");
        assert!(s.contains("next week [i.e. 1 March 2023]"), "{s}");
        assert!(s.contains("last Monday [i.e. 20 February 2023]"), "{s}");
    }

    /// 词边界与大小写：整词匹配（`yesterdays` 不命中）、句中任意位置、
    /// 原大小写保留；非 ASCII（中文相对词）不触碰。
    #[test]
    fn word_boundary_case_and_cjk_passthrough() {
        let anchor = utc("2023-02-22T10:00:00Z");
        // 句中 + 首字母大写：标注追加、原词保留
        let s = annotate_relative_times("Yesterday we shipped it.", anchor);
        assert_eq!(s, "Yesterday [i.e. 21 February 2023] we shipped it.");
        // 词尾延伸（yesterdays）不命中——整词边界
        let s = annotate_relative_times("those yesterdays are gone", anchor);
        assert_eq!(s, "those yesterdays are gone");
        // 中文正文原样透传（非 ASCII 词元不参与英文模式表）
        assert_eq!(
            annotate_relative_times("昨天讨论了昨天的事", anchor),
            "昨天讨论了昨天的事"
        );
    }

    /// natural_date 的 UTC 折算：带非 Z 时区偏移的 RFC3339 按 UTC 取日。
    #[test]
    fn natural_date_normalizes_to_utc_day() {
        // 2023-06-16T02:00:00+08:00 = 2023-06-15T18:00:00Z → 6 月 15 日
        assert_eq!(
            natural_date("2023-06-16T02:00:00+08:00"),
            "15 June 2023 (Thursday)"
        );
    }

    /// 框架标签组装：单点组装的完整形态（index 序号 + 日期前缀 + 正文
    /// 相对标注 + 闭合标签）。
    #[test]
    fn render_frame_assembly() {
        let anchor = utc("2023-02-22T10:00:00Z");
        let s = render_past_conversation(
            2,
            "2023-06-16T05:00:00Z",
            "we discussed this yesterday",
            anchor,
        );
        assert_eq!(
            s,
            "<past_conversation index=\"2\">[16 June 2023 (Friday)] \
             we discussed this yesterday [i.e. 21 February 2023]</past_conversation>"
        );
    }

    /// 渲染模式分派（M91 T8c，R-M91-15）：full = 现行三件套逐字节恒等
    /// （与 [`render_past_conversation`] 直调同串——零漂移）；plain =
    /// 裸 content 三剥（无框架标签 / 无日期前缀 / 无相对标注）。
    /// 缺省 = full（不写键行为不变）。
    #[test]
    fn render_mode_full_identity_plain_bare() {
        let anchor = utc("2023-02-22T10:00:00Z");
        let content = "we discussed this yesterday";
        // full：分派 == 现行渲染单点直调（零漂移）
        assert_eq!(
            TranscriptRender::Full.render(2, "2023-06-16T05:00:00Z", content, anchor),
            render_past_conversation(2, "2023-06-16T05:00:00Z", content, anchor),
            "full 分派 = 现行渲染恒等"
        );
        // plain：裸 content 原样——三剥断言
        let plain = TranscriptRender::Plain.render(2, "2023-06-16T05:00:00Z", content, anchor);
        assert_eq!(plain, content, "plain = 裸 content 原样（含相对词不标注）");
        assert!(!plain.contains("<past_conversation"), "剥一：无框架标签");
        assert!(
            !plain.contains("[16 June 2023 (Friday)]"),
            "剥二：无日期前缀"
        );
        assert!(!plain.contains("[i.e."), "剥三：无相对时间标注");
        // 缺省 = full（零漂移铁则）
        assert_eq!(TranscriptRender::default(), TranscriptRender::Full);
    }
}
