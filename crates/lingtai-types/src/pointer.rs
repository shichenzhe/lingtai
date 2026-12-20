//! 指针族纯解析原语（零 IO）：`lt:t:` 两代指针（旧 ULID 行 id / 新内容
//! 寻址 hash16）与 scope/日期面解析判定。展示语义 resolver 复合
//! StoreBackend（resolver 本体在 lingtai-store::tpointer_store）。

use crate::DEFAULT_OWNER;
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
/// store 指针解析（`tpointer_store::resolve_pointer`）的单指针回落路径
/// 共用（单点防漂移）。
pub fn transcript_id_of_str(src: &str) -> Option<&str> {
    src.rsplit(':').next().filter(|id| !id.is_empty())
}

/// sources 首个旧格式 `lt:t:<machine>:<date>:<id>` 指针的 transcript
/// id（末段，rsplit 对含 `:` 机器名/日期也稳）；无此类来源或 id 段为
/// 空 → None。新格式末段是内容哈希非行 id，由 [`content_pointer_of`] 解析。
pub fn transcript_id_of(sources: &[String]) -> Option<String> {
    transcript_id_of_str(first_lt_t(sources)?).map(str::to_string)
}

/// 解析新格式内容寻址指针 `(machine, session_id, hash16)`（rsplit 剥尾
/// 两段、余前缀整体为 machine——含 `:` 也稳）；旧格式/空段/残形 → None。
/// `checked_sub` 防漏 session 残形剥段下溢 panic（sources 无校验输入）。
pub fn content_pointer_of(sources: &[String]) -> Option<(&str, &str, &str)> {
    content_pointer_of_str(first_lt_t(sources)?)
}

/// 单个 `lt:t:` 指针串的三段解析（[`content_pointer_of`] 的无切片内核，
/// store 指针解析的单指针入口共用——`pub` 单点防漂移）。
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
/// personal 前缀 / 空 owner 段 → None（team 等无 owner，回溯递延）。
pub fn owner_of_scope(scope: &str) -> Option<&str> {
    scope
        .strip_prefix("personal:")
        .and_then(|rest| rest.split(':').next())
        .filter(|o| !o.is_empty())
}

/// owner → 落库 scope：`"default"`（未鉴权 / 单 token 部署的恒定 owner）→
/// `personal:<default_user>`；具名 owner → `personal:<owner>`。dream 落库与
/// 保留期豁免的属主绑定共用的单源（[`owner_of_scope_with_default`] 的逆）。
pub fn scope_of_owner(owner: &str, default_user: &str) -> String {
    if owner == DEFAULT_OWNER {
        format!("personal:{default_user}")
    } else {
        format!("personal:{owner}")
    }
}

/// [`scope_of_owner`] 的逆：`personal:<user>[:<project>]` 取首段 user；首段 ==
/// `default_user` → owner `"default"`，否则自映射；非 personal scope / 空首段 → None。
pub fn owner_of_scope_with_default(scope: &str, default_user: &str) -> Option<String> {
    let user = scope
        .strip_prefix("personal:")?
        .split(':')
        .next()
        .filter(|u| !u.is_empty())?;
    Some(if user == default_user {
        DEFAULT_OWNER.to_string()
    } else {
        user.to_string()
    })
}

/// RFC3339 时间键的日期面前缀：前 10 字符 = `YYYY-MM-DD`（4、7 位是
/// `-`、其余 ASCII 数字）；过短/形状不符 → None = 不猜日期（消费点
/// rerank 精排与 eval qa-context-date——畸形时间串不产伪日期）。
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
    /// 返回当前行 + 指针哈希——展示面据此标注「已非编码时原文」，日期面
    /// 的调用方（检索排期、横向对账）则与 [`Self::Exact`] 同权取 `at`。
    Changed {
        current: TranscriptRecord,
        pointer_hash: String,
    },
    /// 查无行：旧格式 id 回表无行 / 新格式该 owner 会话无行 / 非
    /// `lt:t:` 指针（调用方防呆）。
    Missing,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 测试用 sources 构造（原语签名是 `&[String]`——dream 侧的
    /// `&Memory` 适配在其 common.rs 的 session_hint_of 内）。
    fn srcs(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn transcript_id_takes_first_lt_t_pointer_last_segment() {
        let sources = srcs(&[
            "lt:file:notes/x.md",
            "lt:t:mac-1:2026-11-15:01jdz0aaaaaaaaaaaaaaaaaaaaaa",
            "lt:t:mac-2:2026-11-16:01jdz0bbbbbbbbbbbbbbbbbbbbbb",
        ]);
        assert_eq!(
            transcript_id_of(&sources).as_deref(),
            Some("01jdz0aaaaaaaaaaaaaaaaaaaaaa"),
            "取首个 lt:t: 指针的 id 段"
        );
        // 无 lt:t: 指针 → None
        assert_eq!(transcript_id_of(&srcs(&["lt:file:x.md"])), None);
        assert_eq!(transcript_id_of(&srcs(&[])), None);
        // 畸形指针（id 段为空）→ None
        assert_eq!(transcript_id_of(&srcs(&["lt:t:"])), None);
    }

    /// 三段解析：machine/session/hash16 借用直取；旧格式（末段 ULID）
    /// → None；machine 含 `:` 只剥尾两段仍稳；空段 → None。
    #[test]
    fn content_pointer_parses_three_segments_new_format_only() {
        let sources = srcs(&["lt:t:mac-1:s-1:0123456789abcdef"]);
        assert_eq!(
            content_pointer_of(&sources),
            Some(("mac-1", "s-1", "0123456789abcdef")),
            "新格式三段直取"
        );
        // 跨过非 lt:t: 前导；machine 含 ':' 只剥尾两段
        let sources = srcs(&["lt:file:x.md", "lt:t:mac:1:s-2:abcdef0123456789"]);
        assert_eq!(
            content_pointer_of(&sources),
            Some(("mac:1", "s-2", "abcdef0123456789"))
        );
        // 旧格式（末段 26 位 ULID）→ None（走 transcript_id_of 回表路径）
        let legacy = srcs(&["lt:t:mac-1:2026-11-15:01jdz0aaaaaaaaaaaaaaaaaaaaaa"]);
        assert_eq!(content_pointer_of(&legacy), None);
        // 无指针 / 空段 → None
        assert_eq!(content_pointer_of(&srcs(&["lt:file:x.md"])), None);
        assert_eq!(content_pointer_of(&srcs(&[])), None);
        assert_eq!(
            content_pointer_of(&srcs(&["lt:t:mac-1::0123456789abcdef"])),
            None,
            "空 session → None"
        );
        assert_eq!(
            content_pointer_of(&srcs(&["lt:t::s-1:0123456789abcdef"])),
            None,
            "空 machine → None"
        );
    }

    /// 二段残形 `lt:t:<非空段>:<hash16>`（漏 session 段，machine 段整个
    /// 缺失——首段被 rsplit 当作 session，剥尾两段的减数超余长）：不得
    /// usize 下溢 panic，优雅返回 None。空 machine 三段形（`lt:t::s:
    /// <hash>`）钉死为 None（统一按残形拒绝，测试钉死现行为防漂移）。
    #[test]
    fn content_pointer_rejects_residual_shapes_without_underflow() {
        // 二段残形：session 守卫拦不住（首段非空、hash16 合法），
        // 减法下溢点必须优雅让位
        let residual = srcs(&["lt:t:onlyseg:0123456789abcdef"]);
        assert_eq!(
            content_pointer_of(&residual),
            None,
            "二段残形 → None（不得下溢 panic）"
        );
        // 空 machine 三段形现行为 = None（钉死）
        let empty_machine = srcs(&["lt:t::s-9:0123456789abcdef"]);
        assert_eq!(content_pointer_of(&empty_machine), None);
    }

    /// owner 反解：personal 前缀切首段；三段子 scope 取首段 owner；
    /// team:/无前缀/空段 → None（rerank 精排日期回溯用本原语）。
    #[test]
    fn owner_of_scope_strips_personal_prefix() {
        assert_eq!(owner_of_scope("personal:default"), Some("default"));
        assert_eq!(owner_of_scope("personal:hjx"), Some("hjx"));
        // 三段子 scope：取首段（取整段会令会话行定位查错 owner）
        assert_eq!(owner_of_scope("personal:hjx:lingtai"), Some("hjx"));
        assert_eq!(owner_of_scope("personal::proj"), None, "空首段 → None");
        assert_eq!(owner_of_scope("team:eng"), None);
        assert_eq!(owner_of_scope("personal:"), None, "空 owner 段 → None");
        assert_eq!(owner_of_scope(""), None);
    }

    /// owner → scope → owner 往返：信任态 owner 随 `default_user` 落库又折回
    /// `"default"`，具名 owner 自映射；三段子 scope 取首段。
    #[test]
    fn scope_of_owner_round_trips_with_default_user() {
        let cases = [
            ("default", "default", "personal:default"),
            ("default", "dan", "personal:dan"),
            ("alice", "dan", "personal:alice"),
            ("b_ob", "default", "personal:b_ob"),
        ];
        for (owner, default_user, scope) in cases {
            assert_eq!(scope_of_owner(owner, default_user), scope);
            assert_eq!(
                owner_of_scope_with_default(scope, default_user).as_deref(),
                Some(owner)
            );
            assert_eq!(
                owner_of_scope_with_default(&format!("{scope}:proj"), default_user).as_deref(),
                Some(owner),
                "三段子 scope 取首段 owner"
            );
        }
        assert_eq!(owner_of_scope_with_default("team:dan", "dan"), None);
        assert_eq!(owner_of_scope_with_default("personal::proj", "dan"), None);
    }

    /// 日期面形状门：前 10 字符 `YYYY-MM-DD`；畸形/过短 → None 不猜日期。
    #[test]
    fn rfc3339_date_face_validates_shape() {
        assert_eq!(
            rfc3339_date_face("2026-03-15T12:00:00Z"),
            Some("2026-03-15")
        );
        assert_eq!(rfc3339_date_face("2026-03-15"), Some("2026-03-15"));
        assert_eq!(rfc3339_date_face("2026/03/15T"), None, "分隔符不符");
        assert_eq!(rfc3339_date_face("2026-0x-15T"), None, "非数字");
        assert_eq!(rfc3339_date_face("2026-03"), None, "过短");
        assert_eq!(rfc3339_date_face(""), None);
    }

    /// FNV-1a 64 标准向量（宽 x 定参；`{h:016x}` 定宽 16 位小写）。
    #[test]
    fn content_hash16_fnv1a_vectors() {
        assert_eq!(content_hash16(""), "cbf29ce484222325");
        assert_eq!(content_hash16("a"), "af63dc4c8601ec8c");
        assert_eq!(content_hash16("foobar"), "85944171f73967e8");
        assert_eq!(content_hash16("会话内容").len(), 16, "定宽 16 hex");
        // 内容差一字节 → 哈希全变（判重键的内容敏感性）
        assert_ne!(content_hash16("内容甲"), content_hash16("内容乙"));
    }
}
