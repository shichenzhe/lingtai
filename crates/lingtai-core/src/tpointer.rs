//! transcript 指针解析原语（M31 Task 1，spec §A4-2）：episodic 记忆
//! sources 里 `lt:t:` 指针的纯函数解析 + 展示语义复合（[`resolve_pointer`]）。
//!
//! **挪位自 lingtai-dream**（M31：MCP `mem_source` 与 REST transcript 读
//! 端点要用同一解析，原语自 dream audit/encode 下沉 core 单点防漂移；
//! dream 侧经 re-export / `&Memory` 适配层继续消费，行为零漂移——
//! audit.rs 的 `resolve_transcript` 对照语义、upgrade.rs 的跨场景判定
//! 均改调本品，dream 集成测试零改动全绿即挪位零漂移的证明）。
//!
//! 两代指针（M14，spec §12.10-3 起分径）：
//!
//! - **旧格式** `lt:t:<machine>:<date>:<id>`——末段是 26 位 ULID 行 id，
//!   按 id 回表（[`transcript_id_of`]）；
//! - **新格式** `lt:t:<machine>:<session_id>:<hash16>`（内容寻址）——末段
//!   是内容哈希而非行 id（重捕获换 id 不再改判重键），三段直取
//!   （[`content_pointer_of`]），对照走**哈希门控**：行内容的
//!   [`content_hash16`] == 指针 hash16 才算原文逐字节在场。
//!
//! 展示语义复合 [`resolve_pointer`] 与 dream audit 的对照语义
//! （`resolve_transcript`）在哈希不等处分径：audit 跳过（拿最新行硬对照
//! 会产伪矛盾）；展示面（spec §A4-2）如实返回当前行 + 指针哈希
//! （[`PointerResolution::Changed`]，调用方标注"已非编码时原文"，
//! 不静默对照）。

use crate::backend::StoreBackend;
use crate::model::TranscriptRecord;

/// content 的 FNV-1a 64 十六进制（16 位定宽小写；非安全边界——内容寻址
/// 判重用，与 serve l0 指纹 / 升级级 `ug:` 键同款确定性哈希族，跨进程/
/// 跨编译版本稳定）。M31 挪位自 lingtai-dream encode.rs（签名与实现
/// 逐字不动；dream 侧 re-export 保持 `lingtai_dream::encode::content_hash16`
/// 路径兼容）。
pub fn content_hash16(content: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in content.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{h:016x}")
}

/// 末段是否为 M14 内容寻址 hash16 形（16 位 hex；旧格式末段恒为 26 位
/// ULID——两代生成器口径固定，无交集，判别是格式约定而非启发式）。
/// M31 挪位自 lingtai-dream audit.rs（实现逐字不动）。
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
/// 机器名/日期含 `:` 也稳）；id 段为空（畸形指针）→ None。
fn transcript_id_of_str(src: &str) -> Option<&str> {
    src.rsplit(':').next().filter(|id| !id.is_empty())
}

/// 从 sources 解析首个 `lt:t:<machine>:<date>:<id>` 指针的 transcript id
/// （最后一个 `:` 之后的段，rsplit 对机器名/日期含 `:` 也稳）。无此类来源
/// 或 id 段为空（畸形指针）→ None。M31 挪位自 lingtai-dream audit.rs
/// （签名从 `&Memory` 改 `&[String]` sources 切片——dream 侧调用方适配，
/// 解析逻辑逐字不动）。
///
/// M14（spec §12.10-3）起新格式 source 为
/// `lt:t:<machine>:<session_id>:<hash16>`——末段是内容哈希而非行 id，回表
/// 查无行。旧格式仍走本函数回表；新格式的解析由 [`content_pointer_of`]
/// 三段直取。
pub fn transcript_id_of(sources: &[String]) -> Option<String> {
    transcript_id_of_str(first_lt_t(sources)?).map(str::to_string)
}

/// （M14，R-M14-7）解析新格式内容寻址指针 `(machine, session_id, hash16)`
/// （借用切片，无分配）：从 `lt:t:` 尾部 rsplit 取末两段（hash16 判别 +
/// session），余前缀整体为 machine（machine 名含 `:` 也稳——只剥尾两段）。
/// 旧格式（末段非 hash16 形）/ 无指针 / 空段 / **残形** → None。
/// M31 挪位自 lingtai-dream audit.rs（签名从 `&Memory` 改 `&[String]`
/// sources 切片——dream 侧调用方适配，解析逻辑逐字不动）。
///
/// 残形守卫（Fix R1，审查 F1）：二段形 `lt:t:<非空段>:<hash16>`（漏
/// session 段）session 守卫拦不住（首段非空、hash16 合法），剥尾两段的
/// 减数超余长——usize 减法下溢会 panic（sources 是无校验输入，agent 手写
/// 漏段是现实误形）。`checked_sub` 链式 `?` 让一切余长不足的形状统一
/// 优雅返回 None（audit 回落旧格式回表路径、upgrade 无场景证据，两侧
/// 均跳过不炸管线）。
pub fn content_pointer_of(sources: &[String]) -> Option<(&str, &str, &str)> {
    content_pointer_of_str(first_lt_t(sources)?)
}

/// 单个 `lt:t:` 指针串的三段解析（[`content_pointer_of`] 的无切片内核，
/// [`resolve_pointer`] 的单指针入口共用——单点防漂移）。
fn content_pointer_of_str(src: &str) -> Option<(&str, &str, &str)> {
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

/// `personal:<owner>` → owner 段（M35 Task 1，core 面）：`personal:<owner>`
/// / `personal:<owner>:<project>`（M32 三段子 scope，spec §A1-2）取**首段**
/// owner（与 lingtai-mcp `mem_source` / dream owner_of_scope_str 同款语义
/// ——取整段会令按 owner 定位会话行的回溯查错 owner 恒空退化）。非
/// personal 前缀 / 空 owner 段 → None（team 等非个人 scope 无 owner 可
/// 定位会话行，回溯递延——R-M31-5 口径在 core 面的等价物；lingtai-mcp
/// 侧同名 twin 已改引本品，单点防漂移）。
pub fn owner_of_scope(scope: &str) -> Option<&str> {
    scope
        .strip_prefix("personal:")
        .and_then(|rest| rest.split(':').next())
        .filter(|o| !o.is_empty())
}

/// RFC3339 时间键的日期面前缀（M35 Task 1）：前 10 字符 = `YYYY-MM-DD`
///（4、7 位是 `-`、其余 ASCII 数字）；过短 / 形状不符 → None = 不猜日期
///（消费点：rerank 精排日期段与 eval qa-context-date 前缀——事件时间
/// 口径的同一形状门，畸形 `at` 不产伪日期）。
pub fn rfc3339_date_face(s: &str) -> Option<&str> {
    let d = s.get(..10)?;
    let shape = d.bytes().enumerate().all(|(i, b)| match i {
        4 | 7 => b == b'-',
        _ => b.is_ascii_digit(),
    });
    shape.then_some(d)
}

/// [`resolve_pointer`] 的展示语义三态（与 dream audit 对照语义的
/// `Resolved` 分径处见 [`resolve_pointer`] 文档）。
#[derive(Debug, Clone, PartialEq)]
pub enum PointerResolution {
    /// 原文在场：旧格式行 id 直读命中 / 新格式哈希门控匹配
    /// （行内容 [`content_hash16`] == 指针 hash16，原文逐字节在场）。
    Exact(TranscriptRecord),
    /// 新格式哈希不等（Growth/Rewrite 后该会话最新行内容已非编码时
    /// 原文）：**如实返回当前行 + 指针哈希**——调用方标注"已非编码时
    /// 原文"（spec §A4-2，不静默对照；audit 级对照语义在此处分径为
    /// 跳过防伪矛盾，展示面无对照风险故如实交代）。
    Changed {
        current: TranscriptRecord,
        pointer_hash: String,
    },
    /// 查无行：旧格式 id 回表无行 / 新格式该 owner 会话无行 / 非
    /// `lt:t:` 指针（调用方防呆）。
    Missing,
}

/// （M31，spec §A4-2）单条 `lt:t:` 指针的**展示语义**解析——两代指针
/// 分径沿 audit 级既有实现（哈希门控口径一致）：
///
/// - **新格式**（末段 hash16，[`content_pointer_of`] 形）：按
///   `(owner, machine, session_id)` 取该 owner 会话**最新**行
///   （[`StoreBackend::latest_transcript_for`]，owner 门 + 行级租户隔离，
///   M18 口径——跨 owner 查无行即 Missing），**行内容的
///   [`content_hash16`] == 指针 hash16 → [`PointerResolution::Exact`]**
///   （原文逐字节在场）；不等（Growth/Rewrite 后）→
///   [`PointerResolution::Changed`]（如实返回当前行 + 指针哈希——与
///   audit 对照语义的分径点：audit 跳过防伪矛盾，展示面如实交代）；
///   查无行 → [`PointerResolution::Missing`]；
/// - **旧格式**（末段 26 位 ULID 行 id）：按 id 回表
///   （[`StoreBackend::get_transcript`]），有行 → Exact，无行 → Missing
///   （行 id 全局唯一，无需 owner）；
/// - **非 `lt:t:` 起头**：Missing（调用方防呆——sources 里混入的
///   `lt:file:` 等其他指针不经本口回表）；`lt:t:` 起头的残形（漏段/
///   空段）回落旧格式 id 回表路径（与 audit `resolve_transcript` 同序：
///   id 段照取、回表查无行 → Missing，不炸管线）。
///
/// 返回 `Err` 仅当底账读失败（store 透传）。`S: ?Sized`——`&dyn
/// StoreBackend` 可直入（M31 Task 2：REST 端点经 `Lingtai.store` 的
/// trait 对象调用，与具体后端调用方同形）。
pub async fn resolve_pointer<S: StoreBackend + ?Sized>(
    store: &S,
    pointer: &str,
    owner: &str,
) -> anyhow::Result<PointerResolution> {
    if !pointer.starts_with("lt:t:") {
        // 防呆门：非 transcript 指针不回表（audit 侧经 sources 滤入不会
        // 到达本形态；MCP/REST 直接传单指针，显式拒绝）
        return Ok(PointerResolution::Missing);
    }
    if let Some((machine, session, hash)) = content_pointer_of_str(pointer) {
        // 新格式：owner 范围取会话最新行 + 哈希门控
        return Ok(
            match store.latest_transcript_for(owner, machine, session).await? {
                Some(row) if content_hash16(&row.content) == hash => PointerResolution::Exact(row),
                Some(current) => PointerResolution::Changed {
                    current,
                    pointer_hash: hash.to_string(),
                },
                None => PointerResolution::Missing,
            },
        );
    }
    // 旧格式 / 残形回落：末段当行 id 回表（残形 id 段照取，查无行优雅
    // Missing——与 audit resolve_transcript 的回落序一致）
    match transcript_id_of_str(pointer) {
        Some(id) => Ok(store
            .get_transcript(id)
            .await?
            .map_or(PointerResolution::Missing, PointerResolution::Exact)),
        None => Ok(PointerResolution::Missing),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::NewTranscript;
    use crate::sqlite::SqliteStore;

    /// 测试用 sources 构造（core 侧无 Memory 依赖——原语签名是 `&[String]`，
    /// dream 侧的 `&Memory` 适配在其 audit.rs 内）。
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

    /// （M14，R-M14-7）三段解析：machine/session/hash16 借用直取；旧格式
    /// （末段 ULID）→ None；machine 含 `:` 只剥尾两段仍稳；空段 → None。
    /// M31 随原语自 dream audit.rs 迁入（断言逐字保留，入参改 sources 切片）。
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

    /// （Fix R1，审查 F1）二段残形 `lt:t:<非空段>:<hash16>`（漏 session 段，
    /// machine 段整个缺失——首段被 rsplit 当作 session，剥尾两段的减数超
    /// 余长）：不得 usize 下溢 panic，优雅返回 None。F2：空 machine 三段形
    /// （`lt:t::s:<hash>`）钉死为 None（两种都优雅，统一按残形拒绝，测试
    /// 钉死现行为防漂移）。M31 随原语自 dream audit.rs 迁入。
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
        // F2：空 machine 三段形现行为 = None（钉死）
        let empty_machine = srcs(&["lt:t::s-9:0123456789abcdef"]);
        assert_eq!(content_pointer_of(&empty_machine), None);
    }

    /// owner 反解（M35 Task 1，core 面）：personal 前缀切首段；三段子
    /// scope 取首段 owner；team:/无前缀/空段 → None（R-M31-5 递延面在
    /// core 的等价物——rerank 精排日期回溯与 eval qa-context-date 共用）。
    #[test]
    fn owner_of_scope_strips_personal_prefix() {
        assert_eq!(owner_of_scope("personal:default"), Some("default"));
        assert_eq!(owner_of_scope("personal:hjx"), Some("hjx"));
        // M32 三段子 scope：取首段（取整段会令会话行定位查错 owner）
        assert_eq!(owner_of_scope("personal:hjx:lingtai"), Some("hjx"));
        assert_eq!(owner_of_scope("personal::proj"), None, "空首段 → None");
        assert_eq!(owner_of_scope("team:eng"), None);
        assert_eq!(owner_of_scope("personal:"), None, "空 owner 段 → None");
        assert_eq!(owner_of_scope(""), None);
    }

    /// 日期面形状门（M35 Task 1）：前 10 字符 `YYYY-MM-DD`；畸形/过短 →
    /// None 不猜日期。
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
    /// M31 随原语自 dream encode.rs 迁入（断言逐字保留）。
    #[test]
    fn content_hash16_fnv1a_vectors() {
        assert_eq!(content_hash16(""), "cbf29ce484222325");
        assert_eq!(content_hash16("a"), "af63dc4c8601ec8c");
        assert_eq!(content_hash16("foobar"), "85944171f73967e8");
        assert_eq!(content_hash16("会话内容").len(), 16, "定宽 16 hex");
        // 内容差一字节 → 哈希全变（判重键的内容敏感性）
        assert_ne!(content_hash16("内容甲"), content_hash16("内容乙"));
    }

    /// resolve_pointer 复合测试共用的临时库 + 单行 transcript 落库
    /// （TempDir 随元组返回——store 打开的库文件需活过测试体；SqliteStore
    /// 具体类型上的落库是阻塞固有方法，M3-1 的 async trait 桥接在门面层）。
    async fn store_with_row(content: &str) -> (SqliteStore, TranscriptRecord, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let store = SqliteStore::open(&dir.path().join("lingtai.db")).unwrap();
        let row = store
            .upsert_transcript(&NewTranscript {
                owner: "default".into(),
                machine: "mac-1".into(),
                project: "p".into(),
                session_id: "s-1".into(),
                agent: "claude-code".into(),
                content: content.into(),
                untrusted: false,
            })
            .unwrap();
        (store, row, dir)
    }

    /// 新格式 Exact：哈希门控命中（行内容 hash16 == 指针末段）→ 原文
    /// 逐字节在场的行。
    #[tokio::test]
    async fn resolve_pointer_exact_on_hash_match() {
        let content = "会话原文：统一用 pnpm。";
        let (store, row, _dir) = store_with_row(content).await;
        let pointer = format!("lt:t:mac-1:s-1:{}", content_hash16(content));
        let r = resolve_pointer(&store, &pointer, "default").await.unwrap();
        assert_eq!(r, PointerResolution::Exact(row));
    }

    /// 新格式 Changed（spec §A4-2 展示语义与 audit 对照语义的分径点）：
    /// Growth/Rewrite 后最新行内容已非编码时原文——如实返回当前行 +
    /// 指针哈希（不静默对照、不跳过）。
    #[tokio::test]
    async fn resolve_pointer_changed_when_hash_mismatches() {
        let (store, _v1, _dir) = store_with_row("v1 原文").await;
        // 重捕获（同 owner 同会话 upsert 整体替换）→ 最新行 v2
        let v2 = store
            .upsert_transcript(&NewTranscript {
                owner: "default".into(),
                machine: "mac-1".into(),
                project: "p".into(),
                session_id: "s-1".into(),
                agent: "claude-code".into(),
                content: "v2 重写后的更长原文".into(),
                untrusted: false,
            })
            .unwrap();
        let stale_hash = content_hash16("v1 原文");
        let pointer = format!("lt:t:mac-1:s-1:{stale_hash}");
        assert_eq!(
            resolve_pointer(&store, &pointer, "default").await.unwrap(),
            PointerResolution::Changed {
                current: v2,
                pointer_hash: stale_hash,
            },
            "哈希不等 → 如实返回当前行 + 指针哈希"
        );
    }

    /// 新格式 Missing：会话无行（含跨 owner——latest_transcript_for 的
    /// owner 门，M18 行级租户隔离，他人库指针不串读）。
    #[tokio::test]
    async fn resolve_pointer_missing_without_session_row() {
        let (store, _, _dir) = store_with_row("有行但指针指向别处").await;
        // 会话不存在
        let p = format!("lt:t:mac-1:s-none:{}", content_hash16("任意"));
        assert_eq!(
            resolve_pointer(&store, &p, "default").await.unwrap(),
            PointerResolution::Missing
        );
        // 会话存在但 owner 门拦下（bob 名下无该会话行）
        let p = format!("lt:t:mac-1:s-1:{}", content_hash16("有行但指针指向别处"));
        assert_eq!(
            resolve_pointer(&store, &p, "bob").await.unwrap(),
            PointerResolution::Missing,
            "跨 owner 查无行（M18 行级隔离）"
        );
    }

    /// 旧格式 Exact：末段 26 位 ULID 行 id 直读（无需 owner、无需哈希）。
    #[tokio::test]
    async fn resolve_pointer_exact_on_legacy_id() {
        let (store, row, _dir) = store_with_row("旧格式行的原文").await;
        let date = row.at.split('T').next().unwrap_or("");
        let pointer = format!("lt:t:{}:{}:{}", row.machine, date, row.id);
        assert_eq!(
            resolve_pointer(&store, &pointer, "anyone").await.unwrap(),
            PointerResolution::Exact(row.clone()),
            "行 id 全局唯一，owner 不参与"
        );
    }

    /// 旧格式 Missing + 非 `lt:t:` 防呆 + 残形回落：未知 id 回表无行、
    /// 非 transcript 指针不回表、残形照旧回落 id 路径优雅 Missing。
    #[tokio::test]
    async fn resolve_pointer_missing_legacy_and_frayed_shapes() {
        let (store, _, _dir) = store_with_row("在场行").await;
        // 旧格式未知 id → Missing
        assert_eq!(
            resolve_pointer(
                &store,
                "lt:t:mac-1:2026-11-15:01jdz0zzzzzzzzzzzzzzzzzzzz",
                "default"
            )
            .await
            .unwrap(),
            PointerResolution::Missing
        );
        // 非 lt:t: 起头 → Missing（调用方防呆，不回表）
        assert_eq!(
            resolve_pointer(&store, "lt:file:notes/x.md", "default")
                .await
                .unwrap(),
            PointerResolution::Missing
        );
        assert_eq!(
            resolve_pointer(&store, "", "default").await.unwrap(),
            PointerResolution::Missing
        );
        // 残形（二段，漏 machine）→ 回落 id 路径：末段 hash16 当 id 回表
        // 查无行 → 优雅 Missing（不下溢 panic）
        assert_eq!(
            resolve_pointer(&store, "lt:t:onlyseg:0123456789abcdef", "default")
                .await
                .unwrap(),
            PointerResolution::Missing
        );
    }
}
