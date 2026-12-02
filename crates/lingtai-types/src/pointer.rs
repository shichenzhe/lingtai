//! 指针族纯解析原语（零 IO）：`lt:t:` 两代指针（旧 ULID 行 id / 新内容
//! 寻址 hash16）与 scope/日期面解析判定。展示语义 resolver 复合
//! StoreBackend，留 lingtai-core::tpointer（此处全量 re-export）。

use crate::model::TranscriptRecord;

/// content 的 FNV-1a 64 十六进制（16 位定宽小写）——内容寻址判重键，
/// 非安全边界：确定性哈希，跨进程/跨编译版本稳定。
pub fn content_hash16(content: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in content.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{h:016x}")
}

/// 末段是否为内容寻址 hash16 形（16 位 hex；旧格式末段恒 26 位 ULID
/// ——两代生成器口径固定无交集，判别是格式约定而非启发式）。
pub fn is_hash16_segment(s: &str) -> bool {
    s.len() == 16 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// sources 中首个 `lt:t:` 指针（无 → None；单指针语义下即指针本身）。
fn first_lt_t(sources: &[String]) -> Option<&str> {
    sources
        .iter()
        .find(|s| s.starts_with("lt:t:"))
        .map(String::as_str)
}

/// 单个 `lt:t:` 指针的旧格式行 id 段（最后一个 `:` 之后，rsplit 对
/// 机器名/日期含 `:` 也稳）；id 段为空（畸形指针）→ None。`pub` 因
/// core resolver 的单指针回落路径共用（单点防漂移）。
pub fn transcript_id_of_str(src: &str) -> Option<&str> {
    src.rsplit(':').next().filter(|id| !id.is_empty())
}

/// sources 首个旧格式 `lt:t:<machine>:<date>:<id>` 指针的 transcript
/// id（末段，rsplit 对含 `:` 机器名/日期也稳）；无此类来源或 id 段为
/// 空 → None。新格式末段是内容哈希非行 id，由 [`content_pointer_of`] 解析。
pub fn transcript_id_of(sources: &[String]) -> Option<String> {
    transcript_id_of_str(first_lt_t(sources)?).map(str::to_string)
}

/// 解析新格式内容寻址指针 `(machine, session_id, hash16)`（借用无分配
/// rsplit 剥尾两段，余前缀整体为 machine——含 `:` 也稳）。旧格式/无指针/
/// 空段/残形 → None；`checked_sub` 防二段残形（漏 session 段）剥段下溢
/// panic（sources 是无校验输入，手写漏段是现实误形）。
pub fn content_pointer_of(sources: &[String]) -> Option<(&str, &str, &str)> {
    content_pointer_of_str(first_lt_t(sources)?)
}

/// 单个 `lt:t:` 指针串的三段解析（[`content_pointer_of`] 的无切片内核，
/// core resolver 的单指针入口共用——`pub` 单点防漂移）。
pub fn content_pointer_of_str(src: &str) -> Option<(&str, &str, &str)> {
    let rest = &src["lt:t:".len()..];
    let mut parts = rest.rsplit(':');
    let hash = parts.next()?;
    let session = parts.next()?;
    if !is_hash16_segment(hash) || session.is_empty() {
        return None;
    }
    // 剥掉末两段（hash + session）与两个分隔符，余下整体是 machine；
    // 余长不足（二段残形缺 machine 段）→ checked_sub None 优雅拒绝
    let machine = &rest[..rest.len().checked_sub(session.len() + hash.len() + 2)?];
    (!machine.is_empty()).then_some((machine, session, hash))
}

/// `personal:<owner>` / `personal:<owner>:<project>` 取**首段** owner
/// （取整段会令按 owner 定位会话行的回溯查错 owner 恒空退化）；非
/// personal 前缀 / 空 owner 段 → None（team 等非个人 scope 无 owner
/// 可定位会话行，回溯递延）。
pub fn owner_of_scope(scope: &str) -> Option<&str> {
    scope
        .strip_prefix("personal:")
        .and_then(|rest| rest.split(':').next())
        .filter(|o| !o.is_empty())
}

/// RFC3339 时间键的日期面前缀：前 10 字符 = `YYYY-MM-DD`（4、7 位是
/// `-`、其余 ASCII 数字）；过短/形状不符 → None = 不猜日期（消费点
/// rerank 精排与 eval qa-context-date——畸形 `at` 不产伪日期）。
pub fn rfc3339_date_face(s: &str) -> Option<&str> {
    let d = s.get(..10)?;
    let shape = d.bytes().enumerate().all(|(i, b)| match i {
        4 | 7 => b == b'-',
        _ => b.is_ascii_digit(),
    });
    shape.then_some(d)
}

/// 指针解析的展示语义三态（resolver 的返回形态）。
#[derive(Debug, Clone, PartialEq)]
pub enum PointerResolution {
    /// 原文在场：旧格式行 id 直读命中 / 新格式哈希门控匹配（行内容
    /// [`content_hash16`] == 指针 hash16，原文逐字节在场）。
    Exact(TranscriptRecord),
    /// 新格式哈希不等（Growth/Rewrite 后最新行已非编码时原文）：如实
    /// 返回当前行 + 指针哈希，调用方标注「已非编码时原文」（不静默
    /// 对照；audit 对照语义在此分径为跳过防伪矛盾）。
    Changed {
        current: TranscriptRecord,
        pointer_hash: String,
    },
    /// 查无行：旧格式 id 回表无行 / 新格式该 owner 会话无行 / 非
    /// `lt:t:` 指针（调用方防呆）。
    Missing,
}
