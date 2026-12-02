//! 方言 IR：list_memories 查询构造的单份实现（双后端等价铁则的 SQL 面）。
//! 迁移前 SQLite/PG 两实现的 WHERE 构造为逐子句镜像，差异全部收敛进
//! [`Dialect`]（Strategy 模式，重构 spec §3.2）；行映射/执行/分页仍在各后端。

use crate::backend::{ScopeSel, ScopeView, TimeRange};
use lingtai_types::model::{MemoryStatus, MemoryType};

/// 绑定参数 IR：由方言按后端形态产出，后端各按驱动类型绑定（绑定序 =
/// 占位编号序）。时间绑定形态方言决定（SQLite 直绑规范 TEXT / PG 绑
/// `DateTime<Utc>`）；布尔差异点落在 [`Dialect::bool_lit`] 的内联字面量，
/// 不存在布尔绑定形态，故无对应变体。
#[derive(Debug, Clone, PartialEq)]
pub enum BoundArg {
    /// 文本（type/status/scope 段/可见性两参数/TTL-TEXT）。
    Text(String),
    /// 整型（scope 前缀字符窗宽）。
    Int(i64),
    /// 时间戳（PG TIMESTAMPTZ 原生时刻绑定；SQLite 方言不产出）。
    DateTime(chrono::DateTime<chrono::Utc>),
}

/// SQL 方言差异面：迁移前两后端 WHERE 构造的全部差异点（spec §3.2 的
/// 四差异点——占位符形态/文本参数消解/布尔字面量/时间绑定——的完备
/// 展开，含 int 与 timestamptz 消解、空栈承接锚、TTL-now 形态）。时间
/// 区间的亚 µs ceil 深语义单源在 [`TimeRange`]（docs/architecture.md §3.4）。
pub trait Dialect {
    /// 基础占位符（无类型消解；LIMIT/OFFSET 用——两后端裸占位同形）。
    fn placeholder(&self, i: usize) -> String;
    /// 文本参数占位符（SQLite 直通 / PG `$n::text` 显式消解）。
    fn text_cast(&self, p: &str) -> String;
    /// 整型参数占位符（SQLite 直通 / PG `$n::int`）。
    fn int_cast(&self, p: &str) -> String;
    /// 时间戳参数占位符（SQLite 直通 / PG `$n::timestamptz`）。
    fn ts_cast(&self, p: &str) -> String;
    /// 布尔字面量（SQLite `0`/`1`，PG `false`/`true`——空列表恒假子句）。
    fn bool_lit(&self, b: bool) -> &'static str;
    /// 空过滤栈承接锚（SQLite `1=1`，PG `true`）：过滤栈空而可见性/时间
    /// 谓词在场时承接 AND 尾（语义不变，纯承接形态）。
    fn where_anchor(&self) -> &'static str;
    /// TTL now 绑定形态（SQLite 库内规范 TEXT 直绑 / PG `DateTime<Utc>`）。
    fn ttl_now(&self) -> BoundArg;
    /// created_at 下界绑定形态（PG 下界亚 µs 向上取整——语义单源
    /// [`TimeRange::since_dt`]，两后端分歧的根因记录在其文档）。
    fn since_arg(&self, r: &TimeRange) -> Option<BoundArg>;
    /// created_at 上界绑定形态（不取整：floor 对上界是收紧，两后端同向）。
    fn until_arg(&self, r: &TimeRange) -> Option<BoundArg>;
}

/// SQLite 方言：`?n` 占位符、无类型消解（动态类型）、时间走库内规范 TEXT
/// （定宽纳秒串，字典序 = 时间序）。
pub struct SqliteDialect;

impl Dialect for SqliteDialect {
    fn placeholder(&self, i: usize) -> String {
        format!("?{i}")
    }
    fn text_cast(&self, p: &str) -> String {
        p.to_string()
    }
    fn int_cast(&self, p: &str) -> String {
        p.to_string()
    }
    fn ts_cast(&self, p: &str) -> String {
        p.to_string()
    }
    fn bool_lit(&self, b: bool) -> &'static str {
        match b {
            true => "1",
            false => "0",
        }
    }
    fn where_anchor(&self) -> &'static str {
        "1=1"
    }
    fn ttl_now(&self) -> BoundArg {
        BoundArg::Text(crate::sqlite::now_rfc3339())
    }
    fn since_arg(&self, r: &TimeRange) -> Option<BoundArg> {
        r.since.clone().map(BoundArg::Text)
    }
    fn until_arg(&self, r: &TimeRange) -> Option<BoundArg> {
        r.until.clone().map(BoundArg::Text)
    }
}

/// PG 方言：`$n` 占位符 + 显式类型消解、时间走 `DateTime<Utc>` 原生
/// 时刻绑定（+08:00 与 Z 同时刻同谓词）。
pub struct PgDialect;

impl Dialect for PgDialect {
    fn placeholder(&self, i: usize) -> String {
        format!("${i}")
    }
    fn text_cast(&self, p: &str) -> String {
        format!("{p}::text")
    }
    fn int_cast(&self, p: &str) -> String {
        format!("{p}::int")
    }
    fn ts_cast(&self, p: &str) -> String {
        format!("{p}::timestamptz")
    }
    fn bool_lit(&self, b: bool) -> &'static str {
        match b {
            true => "true",
            false => "false",
        }
    }
    fn where_anchor(&self) -> &'static str {
        "true"
    }
    fn ttl_now(&self) -> BoundArg {
        BoundArg::DateTime(chrono::Utc::now())
    }
    fn since_arg(&self, r: &TimeRange) -> Option<BoundArg> {
        r.since_dt().map(BoundArg::DateTime)
    }
    fn until_arg(&self, r: &TimeRange) -> Option<BoundArg> {
        r.until_dt().map(BoundArg::DateTime)
    }
}

/// list_memories 过滤面（从两后端实现的真实签名派生，非 sketch）：None =
/// 不参与；`Some(空)` 语义按子句族分（正面恒假 / 否定恒真省略）。scope
/// 段为已归一的 [`ScopeSel`]（纯星 Invalid 在 [`parse_scope_sels`] 上抛）。
/// limit/offset 不入 IR：分页窗口由各后端在 where 后拼装，占位编号顺延
/// [`build_memories_where`] 返回的绑定数。
pub struct MemQuery<'a> {
    pub types: Option<&'a [MemoryType]>,
    pub not_types: Option<&'a [MemoryType]>,
    pub status: Option<&'a MemoryStatus>,
    pub scopes: Option<&'a [ScopeSel]>,
    pub not_scopes: Option<&'a [ScopeSel]>,
    pub view: Option<&'a ScopeView>,
    pub range: Option<&'a TimeRange>,
    pub exclude_expired: bool,
}

/// scope 段参数归一（list 路两后端共用）：任一段纯星（空前缀）Invalid 上抛。
pub(crate) fn parse_scope_sels(segs: &[String]) -> anyhow::Result<Vec<ScopeSel>> {
    Ok(segs
        .iter()
        .map(|s| ScopeSel::parse(s))
        .collect::<Result<Vec<_>, _>>()?)
}

/// WHERE 片段构造（子句序冻结 = 迁移前两后端现状）：type IN → not_type
/// NOT IN → status → scope 段 OR（substr 前缀）→ TTL → not_scope 否定外裹
/// → 四通道可见性（内联模板原样；Task 3 后改视图引用）→ created_at 区间。
/// 返回完整 where 子句（含前导 ` WHERE `；全空返回空串）与绑定参数（不含
/// limit/offset；绑定序 = 占位编号序，可见性/时间参数按编号多处复用）。
pub fn build_memories_where(q: &MemQuery, d: &dyn Dialect) -> (String, Vec<BoundArg>) {
    let mut n = 0usize;
    macro_rules! ph {
        () => {{
            n += 1;
            d.placeholder(n)
        }};
    }
    let mut parts: Vec<String> = Vec::new();
    let mut binds: Vec<BoundArg> = Vec::new();
    // —— type IN 列表：空列表 = 空集（恒假），None = 不过滤 ——
    match q.types {
        Some([]) => parts.push(d.bool_lit(false).to_string()),
        Some(ts) => {
            let mut phs = Vec::with_capacity(ts.len());
            for _ in ts {
                phs.push(d.text_cast(&ph!()));
            }
            parts.push(format!("type IN ({})", phs.join(", ")));
            binds.extend(ts.iter().map(|t| BoundArg::Text(t.as_str().to_string())));
        }
        None => {}
    }
    // —— not_type NOT IN：空列表 = 否定空集恒真 → 子句省略（与正面空
    //    列表恒假互为镜像）——
    if let Some(ts) = q.not_types.filter(|ts| !ts.is_empty()) {
        let mut phs = Vec::with_capacity(ts.len());
        for _ in ts {
            phs.push(d.text_cast(&ph!()));
        }
        parts.push(format!("type NOT IN ({})", phs.join(", ")));
        binds.extend(ts.iter().map(|t| BoundArg::Text(t.as_str().to_string())));
    }
    // —— status 等值（在场才有子句）——
    if let Some(s) = q.status {
        let p = ph!();
        parts.push(format!("status = {}", d.text_cast(&p)));
        binds.push(BoundArg::Text(s.as_str().to_string()));
    }
    // —— scope 段列表 OR：精确段 `scope = ?`、前缀段 `substr(scope, 1,
    //    ?窗宽) = ?前缀`（字符窗 + 字节等值，与内存版同口径）——
    match q.scopes {
        Some([]) => parts.push(d.bool_lit(false).to_string()),
        Some(segs) => parts.push(format!("({})", seg_frags(segs, d, &mut n, &mut binds))),
        None => {}
    }
    // —— TTL 谓词：exclude_expired = true 时滤过期行（NULL = 永续恒过）；
    //    缺省 false 零漂移（dream/watch/gen 全量拉取面）——
    if q.exclude_expired {
        let p = ph!();
        parts.push(format!(
            "(expires_at IS NULL OR expires_at > {})",
            d.ts_cast(&p)
        ));
        binds.push(d.ttl_now());
    }
    // —— not_scope 否定外裹：段语法与正面完全一致；空列表恒真省略 ——
    if let Some(segs) = q.not_scopes.filter(|s| !s.is_empty()) {
        parts.push(format!("NOT ({})", seg_frags(segs, d, &mut n, &mut binds)));
    }
    // —— 可见性谓词（四通道；模板与迁移前逐字同构，{p}/{u} 为方言
    //    text_cast 包裹后的占位符——子树匹配用 substr 字节序等值而非
    //    LIKE，根白名单 `_` 通配误匹配面的安全前提）——
    let mut tail = String::new();
    if let Some(v) = q.view {
        let u = d.text_cast(&ph!());
        let p = d.text_cast(&ph!());
        tail.push_str(&format!(
            " AND (scope = {p} \
               OR (substr(scope, 1, length({p})) = {p} \
                   AND substr(scope, length({p}) + 1, 1) = ':') \
               OR scope IN (SELECT scope FROM scope_acl WHERE \"user\" = {u}) \
               OR EXISTS (SELECT 1 FROM team_members t WHERE t.\"user\" = {u} \
                          AND (scope = t.team \
                               OR (substr(scope, 1, length(t.team)) = t.team \
                                   AND substr(scope, length(t.team) + 1, 1) = ':'))) \
               OR (substr(scope, 1, 9) <> 'personal:' \
                   AND NOT EXISTS (SELECT 1 FROM scope_meta m WHERE m.visibility = 'private' \
                                   AND (memories.scope = m.scope \
                                        OR (substr(memories.scope, 1, length(m.scope)) = m.scope \
                                            AND substr(memories.scope, length(m.scope) + 1, 1) = ':')))))"
        ));
        binds.push(BoundArg::Text(v.user.clone()));
        binds.push(BoundArg::Text(format!("personal:{}", v.user)));
    }
    // —— created_at 闭区间（界在场才有子句；µs ceil 语义单源 TimeRange）——
    if let Some(r) = q.range {
        if let Some(a) = d.since_arg(r) {
            let p = ph!();
            tail.push_str(&format!(" AND created_at >= {}", d.ts_cast(&p)));
            binds.push(a);
        }
        if let Some(a) = d.until_arg(r) {
            let p = ph!();
            tail.push_str(&format!(" AND created_at <= {}", d.ts_cast(&p)));
            binds.push(a);
        }
    }
    // —— 承接形态：全空 = 无 WHERE；过滤栈空而谓词在场以锚承接 ——
    let where_clause = if parts.is_empty() {
        if tail.is_empty() {
            String::new()
        } else {
            format!(" WHERE {}{tail}", d.where_anchor())
        }
    } else {
        format!(" WHERE {}{tail}", parts.join(" AND "))
    };
    (where_clause, binds)
}

/// scope 段列表的 OR 组合内段（正面/否定外裹共用）：精确段等值、前缀段
/// substr 字符窗等值（窗宽 = 字符数）。
fn seg_frags(
    segs: &[ScopeSel],
    d: &dyn Dialect,
    n: &mut usize,
    binds: &mut Vec<BoundArg>,
) -> String {
    let mut frags = Vec::with_capacity(segs.len());
    for sel in segs {
        match sel {
            ScopeSel::Exact(e) => {
                *n += 1;
                frags.push(format!("scope = {}", d.text_cast(&d.placeholder(*n))));
                binds.push(BoundArg::Text(e.clone()));
            }
            ScopeSel::Prefix(pfx) => {
                *n += 1;
                let w = d.int_cast(&d.placeholder(*n));
                *n += 1;
                let p = d.text_cast(&d.placeholder(*n));
                frags.push(format!("substr(scope, 1, {w}) = {p}"));
                binds.push(BoundArg::Int(ScopeSel::prefix_window_chars(pfx)));
                binds.push(BoundArg::Text(pfx.clone()));
            }
        }
    }
    frags.join(" OR ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{ScopeSel, ScopeView, TimeRange};
    use lingtai_types::model::{MemoryStatus, MemoryType};

    // 快照锁（零漂移）：期望串从迁移前两后端生成的 SQL 逐字抄录——子句
    // 形态/占位编号/绑定序任何改动即红。TTL now 与 Utc::now() 同源为
    // 非确定值，只锁绑定形态（kind 序）。

    fn kinds(binds: &[BoundArg]) -> Vec<&'static str> {
        binds
            .iter()
            .map(|a| match a {
                BoundArg::Text(_) => "text",
                BoundArg::Int(_) => "int",
                BoundArg::DateTime(_) => "dt",
            })
            .collect()
    }

    /// 全栈过滤（每一子句族在场）：编号序 = 子句序；可见性 u 先 p 后，
    /// 模板正文 p 先现（绑定序与正文出现序不同步是现状本身）。
    #[test]
    fn where_snapshot_full_stack() {
        let view = ScopeView::new("alice", Vec::new(), Vec::new(), Vec::new());
        let range = TimeRange {
            since: Some("2026-01-01T00:00:00.000000000Z".to_string()),
            until: Some("2026-02-01T00:00:00.000000000Z".to_string()),
        };
        let types = [MemoryType::Procedural, MemoryType::Episodic];
        let not_types = [MemoryType::Feedback];
        let scopes = [
            ScopeSel::Exact("team:eng".to_string()),
            ScopeSel::Prefix("team:eng".to_string()),
        ];
        let not_scopes = [ScopeSel::Prefix("personal".to_string())];
        let q = MemQuery {
            types: Some(&types),
            not_types: Some(&not_types),
            status: Some(&MemoryStatus::Active),
            scopes: Some(&scopes),
            not_scopes: Some(&not_scopes),
            view: Some(&view),
            range: Some(&range),
            exclude_expired: true,
        };
        let vis_tail = " AND (scope = {p} OR (substr(scope, 1, length({p})) = {p} \
AND substr(scope, length({p}) + 1, 1) = ':') OR scope IN (SELECT scope FROM scope_acl \
WHERE \"user\" = {u}) OR EXISTS (SELECT 1 FROM team_members t WHERE t.\"user\" = {u} \
AND (scope = t.team OR (substr(scope, 1, length(t.team)) = t.team \
AND substr(scope, length(t.team) + 1, 1) = ':'))) OR (substr(scope, 1, 9) <> 'personal:' \
AND NOT EXISTS (SELECT 1 FROM scope_meta m WHERE m.visibility = 'private' \
AND (memories.scope = m.scope OR (substr(memories.scope, 1, length(m.scope)) = m.scope \
AND substr(memories.scope, length(m.scope) + 1, 1) = ':')))))";
        let (frag, binds) = build_memories_where(&q, &SqliteDialect);
        let vis = vis_tail.replace("{p}", "?12").replace("{u}", "?11");
        assert_eq!(
            frag,
            format!(
                " WHERE type IN (?1, ?2) AND type NOT IN (?3) AND status = ?4 \
AND (scope = ?5 OR substr(scope, 1, ?6) = ?7) \
AND (expires_at IS NULL OR expires_at > ?8) \
AND NOT (substr(scope, 1, ?9) = ?10){vis} AND created_at >= ?13 AND created_at <= ?14"
            )
        );
        assert_eq!(
            kinds(&binds),
            [
                "text", "text", "text", "text", "text", "int", "text", "text", "int", "text",
                "text", "text", "text", "text"
            ]
        );
        assert_eq!(
            binds[0..7],
            [
                BoundArg::Text("procedural".into()),
                BoundArg::Text("episodic".into()),
                BoundArg::Text("feedback".into()),
                BoundArg::Text("active".into()),
                BoundArg::Text("team:eng".into()),
                BoundArg::Int(8),
                BoundArg::Text("team:eng".into()),
            ]
        );
        assert_eq!(
            binds[8..],
            [
                BoundArg::Int(8),
                BoundArg::Text("personal".into()),
                BoundArg::Text("alice".into()),
                BoundArg::Text("personal:alice".into()),
                BoundArg::Text("2026-01-01T00:00:00.000000000Z".into()),
                BoundArg::Text("2026-02-01T00:00:00.000000000Z".into()),
            ]
        );

        let (frag, binds) = build_memories_where(&q, &PgDialect);
        let vis = vis_tail
            .replace("{p}", "$12::text")
            .replace("{u}", "$11::text");
        assert_eq!(
            frag,
            format!(
                " WHERE type IN ($1::text, $2::text) AND type NOT IN ($3::text) \
AND status = $4::text AND (scope = $5::text OR substr(scope, 1, $6::int) = $7::text) \
AND (expires_at IS NULL OR expires_at > $8::timestamptz) \
AND NOT (substr(scope, 1, $9::int) = $10::text){vis} \
AND created_at >= $13::timestamptz AND created_at <= $14::timestamptz"
            )
        );
        assert_eq!(
            kinds(&binds),
            [
                "text", "text", "text", "text", "text", "int", "text", "dt", "int", "text", "text",
                "text", "dt", "dt"
            ]
        );
        // PG 时间绑定：µs 对齐界值取整幂等（.000000000Z → 同时刻）
        assert_eq!(
            binds[12],
            BoundArg::DateTime(
                chrono::DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z")
                    .unwrap()
                    .with_timezone(&chrono::Utc)
            )
        );
        assert_eq!(
            binds[13],
            BoundArg::DateTime(
                chrono::DateTime::parse_from_rfc3339("2026-02-01T00:00:00Z")
                    .unwrap()
                    .with_timezone(&chrono::Utc)
            )
        );
    }

    /// 空列表恒假子句（布尔字面量差异点）+ 全空查询零 WHERE。
    #[test]
    fn where_snapshot_empty_lists_false_literal() {
        let types: [MemoryType; 0] = [];
        let scopes: [ScopeSel; 0] = [];
        let q = MemQuery {
            types: Some(&types),
            not_types: None,
            status: None,
            scopes: Some(&scopes),
            not_scopes: None,
            view: None,
            range: None,
            exclude_expired: false,
        };
        let (frag, binds) = build_memories_where(&q, &SqliteDialect);
        assert_eq!(frag, " WHERE 0 AND 0");
        assert!(binds.is_empty());
        let (frag, binds) = build_memories_where(&q, &PgDialect);
        assert_eq!(frag, " WHERE false AND false");
        assert!(binds.is_empty());

        let empty = MemQuery {
            types: None,
            not_types: None,
            status: None,
            scopes: None,
            not_scopes: None,
            view: None,
            range: None,
            exclude_expired: false,
        };
        assert_eq!(build_memories_where(&empty, &SqliteDialect).0, "");
        assert_eq!(build_memories_where(&empty, &PgDialect).0, "");
    }

    /// 承接锚差异点：过滤栈空而可见性/时间谓词在场（`WHERE 1=1` /
    /// `WHERE true`），可见性 u 先编号、正文 p 先现。
    #[test]
    fn where_snapshot_anchor_view_and_range_only() {
        let view = ScopeView::new("bob", Vec::new(), Vec::new(), Vec::new());
        let range = TimeRange {
            since: Some("2026-06-01T00:00:00.000000000Z".to_string()),
            until: Some("2026-06-02T12:30:00.000000000Z".to_string()),
        };
        let q = MemQuery {
            types: None,
            not_types: None,
            status: None,
            scopes: None,
            not_scopes: None,
            view: Some(&view),
            range: Some(&range),
            exclude_expired: false,
        };
        let vis_tail = " AND (scope = {p} OR (substr(scope, 1, length({p})) = {p} \
AND substr(scope, length({p}) + 1, 1) = ':') OR scope IN (SELECT scope FROM scope_acl \
WHERE \"user\" = {u}) OR EXISTS (SELECT 1 FROM team_members t WHERE t.\"user\" = {u} \
AND (scope = t.team OR (substr(scope, 1, length(t.team)) = t.team \
AND substr(scope, length(t.team) + 1, 1) = ':'))) OR (substr(scope, 1, 9) <> 'personal:' \
AND NOT EXISTS (SELECT 1 FROM scope_meta m WHERE m.visibility = 'private' \
AND (memories.scope = m.scope OR (substr(memories.scope, 1, length(m.scope)) = m.scope \
AND substr(memories.scope, length(m.scope) + 1, 1) = ':')))))";
        let (frag, binds) = build_memories_where(&q, &SqliteDialect);
        let vis = vis_tail.replace("{p}", "?2").replace("{u}", "?1");
        assert_eq!(
            frag,
            format!(" WHERE 1=1{vis} AND created_at >= ?3 AND created_at <= ?4")
        );
        assert_eq!(
            binds,
            vec![
                BoundArg::Text("bob".into()),
                BoundArg::Text("personal:bob".into()),
                BoundArg::Text("2026-06-01T00:00:00.000000000Z".into()),
                BoundArg::Text("2026-06-02T12:30:00.000000000Z".into()),
            ]
        );
        let (frag, binds) = build_memories_where(&q, &PgDialect);
        let vis = vis_tail
            .replace("{p}", "$2::text")
            .replace("{u}", "$1::text");
        assert_eq!(
            frag,
            format!(
                " WHERE true{vis} AND created_at >= $3::timestamptz AND created_at <= $4::timestamptz"
            )
        );
        assert_eq!(kinds(&binds), ["text", "text", "dt", "dt"]);
    }
}
