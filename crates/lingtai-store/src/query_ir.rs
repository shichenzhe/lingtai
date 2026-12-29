//! 方言 IR：list_memories 查询构造的单份实现（双后端等价铁则的 SQL 面）。
//! 两后端的 WHERE 子句差异全部收敛进 [`Dialect`]（Strategy 模式）；
//! 行映射/执行/分页仍在各后端。

use crate::backend::{ScopeSel, ScopeView, TimeRange};
use lingtai_types::model::{CoreError, MemoryStatus, MemoryType};

/// 绑定参数 IR：由方言按后端形态产出，后端各按驱动类型绑定（绑定序 =
/// 占位编号序）。时间绑定形态方言决定（SQLite 直绑规范 TEXT / PG 绑
/// `DateTime<Utc>`）；布尔差异走 [`Dialect::bool_lit`] 内联字面量，无变体。
#[derive(Debug, Clone, PartialEq)]
pub enum BoundArg {
    /// 文本（type/status/scope 段/可见性两参数/TTL-TEXT/payload 键路径与文本值）。
    Text(String),
    /// 整型（scope 前缀字符窗宽）。
    Int(i64),
    /// 时间戳（PG TIMESTAMPTZ 原生时刻绑定；SQLite 方言不产出）。
    DateTime(chrono::DateTime<chrono::Utc>),
}

/// 时间谓词的作用轴：业务发生时间，缺值回落创建时间（since / until 与查询改写的
/// TIME 窗共用）。列表下推与 pg_search 下推无表别名，用本常量；PG KNN 下推
/// （`FROM memories m`）用 [`OCCURRED_TIME_EXPR_M`]。双方言同式，不新增方言分支。
pub(crate) const OCCURRED_TIME_EXPR: &str = "COALESCE(occurred_at, created_at)";
/// [`OCCURRED_TIME_EXPR`] 的带别名形态。
pub(crate) const OCCURRED_TIME_EXPR_M: &str = "COALESCE(m.occurred_at, m.created_at)";

/// SQL 方言差异面：两后端 WHERE 构造的全部差异点（占位符形态/文本·
/// 数值消解/布尔字面量/时间绑定/空栈承接锚/TTL-now 形态）。时间区间
/// 亚 µs ceil 深语义单源 [`TimeRange`]（docs/architecture.md §3.4）。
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
    /// 时间下界绑定形态（PG 下界亚 µs 向上取整——语义单源
    /// [`TimeRange::since_dt`]，两后端分歧的根因记录在其文档；作用轴见
    /// [`OCCURRED_TIME_EXPR`]）。
    fn since_arg(&self, r: &TimeRange) -> Option<BoundArg>;
    /// 时间上界绑定形态（不取整：floor 对上界是收紧，两后端同向；作用轴
    /// 见 [`OCCURRED_TIME_EXPR`]）。
    fn until_arg(&self, r: &TimeRange) -> Option<BoundArg>;
    /// tags 数组遍历的 FROM 形态（sqlite `json_each` + json_valid CASE
    /// 防御 / PG `jsonb_array_elements_text` + 别名）——M99 tags 谓词
    /// 的方言差异面。
    fn tags_source(&self, col: &str) -> String;
    /// tags 遍历元素在 IN 侧的引用（sqlite `json_each.value` /
    /// PG `t.tag`）。
    fn tags_elem(&self) -> &'static str;
    /// events.payload 取键文本值的表达式（`key_ph` = 已消解类型的占位符，绑定值
    /// 见 [`Self::payload_key_arg`]）：键缺席 / JSON null / 非对象 payload 两后端
    /// 同回 NULL；SQLite 以 json_valid CASE 守坏 JSON（json_extract 对坏 JSON 报错）。
    fn payload_text(&self, col: &str, key_ph: &str) -> String;
    /// payload 键的绑定值（SQLite 绑 JSON 路径串 `$.<key>`、PG 绑键名）——键只经
    /// 参数进语句、不拼进 SQL 文本。
    fn payload_key_arg(&self, key: &str) -> BoundArg;
    /// payload 键上的 JSON 布尔等值（类型敏感：字符串 "true" 与数字 1 都不等于
    /// 布尔 true——两后端同读数）。
    fn payload_bool_eq(&self, col: &str, key_ph: &str, b: bool) -> String;
    /// payload 键上的 JSON 字符串等值（`val_ph` = 文本占位符；数字 / 布尔的文本
    /// 形态不算——两后端同读数）。
    fn payload_text_eq(&self, col: &str, key_ph: &str, val_ph: &str) -> String;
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
    fn tags_source(&self, col: &str) -> String {
        format!("json_each(CASE WHEN json_valid({col}) THEN {col} ELSE '[]' END)")
    }
    fn tags_elem(&self) -> &'static str {
        "json_each.value"
    }
    fn payload_text(&self, col: &str, key_ph: &str) -> String {
        format!("json_extract({}, {key_ph})", json_guarded(col))
    }
    fn payload_key_arg(&self, key: &str) -> BoundArg {
        BoundArg::Text(format!("$.{key}"))
    }
    fn payload_bool_eq(&self, col: &str, key_ph: &str, b: bool) -> String {
        format!(
            "json_type({}, {key_ph}) = '{}'",
            json_guarded(col),
            if b { "true" } else { "false" }
        )
    }
    fn payload_text_eq(&self, col: &str, key_ph: &str, val_ph: &str) -> String {
        let g = json_guarded(col);
        format!("json_type({g}, {key_ph}) = 'text' AND json_extract({g}, {key_ph}) = {val_ph}")
    }
}

/// SQLite 的 payload 守卫形态：坏 JSON 归 NULL（json 函数族对坏 JSON 报错）。
fn json_guarded(col: &str) -> String {
    format!("CASE WHEN json_valid({col}) THEN {col} END")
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
    fn tags_source(&self, col: &str) -> String {
        format!("jsonb_array_elements_text({col}) AS t(tag)")
    }
    fn tags_elem(&self) -> &'static str {
        "t.tag"
    }
    fn payload_text(&self, col: &str, key_ph: &str) -> String {
        format!("({col} ->> {key_ph})")
    }
    fn payload_key_arg(&self, key: &str) -> BoundArg {
        BoundArg::Text(key.to_string())
    }
    fn payload_bool_eq(&self, col: &str, key_ph: &str, b: bool) -> String {
        format!(
            "({col} -> {key_ph}) = '{}'::jsonb",
            if b { "true" } else { "false" }
        )
    }
    fn payload_text_eq(&self, col: &str, key_ph: &str, val_ph: &str) -> String {
        format!("({col} -> {key_ph}) = to_jsonb({val_ph})")
    }
}

/// list_memories 过滤面：None = 不参与；`Some(空)` 语义按子句族分
/// （正面恒假 / 否定恒真省略）。scope 段为已归一的 [`ScopeSel`]（纯星
/// Invalid 在 [`parse_scope_sels`] 上抛）；limit/offset 不入 IR，由各
/// 后端在 where 后拼装。
pub struct MemQuery<'a> {
    pub types: Option<&'a [MemoryType]>,
    pub not_types: Option<&'a [MemoryType]>,
    pub status: Option<&'a MemoryStatus>,
    pub scopes: Option<&'a [ScopeSel]>,
    pub not_scopes: Option<&'a [ScopeSel]>,
    /// tags 多值过滤（列表内 OR 任一命中；跨字段 AND）——M99
    /// REST `tags=` 面；None = 不过滤。
    pub tags: Option<&'a [String]>,
    /// sources 数组前缀过滤（M108/R7-B `?source=` 面）：数组任一元素以
    /// 该前缀开头即命中（substr 字符窗逐字节等值——seg_frags 前缀段
    /// 同口径，LIKE 的 `%`/`_` 通配语义不适用）。前缀而非等值 = transcript
    /// 反查面硬约束（`lt:t:` 指针尾段是 content-addressed hash16，调用方
    /// 不可枚举）；None = 不过滤（既有装配零漂移）。
    pub source_prefix: Option<&'a str>,
    pub view: Option<&'a ScopeView>,
    pub range: Option<&'a TimeRange>,
    pub exclude_expired: bool,
    /// 置顶等值过滤（REST `pinned=` 面）：None = 不过滤。
    pub pinned: Option<bool>,
}

/// scope 段参数归一（list 路两后端共用）：任一段纯星（空前缀）Invalid 上抛。
pub(crate) fn parse_scope_sels(segs: &[String]) -> anyhow::Result<Vec<ScopeSel>> {
    Ok(segs
        .iter()
        .map(|s| ScopeSel::parse(s))
        .collect::<Result<Vec<_>, _>>()?)
}

/// WHERE 片段构造（子句序冻结，快照锁测试把关）：type IN → not_type
/// NOT IN → status → pinned → scope 段 OR（substr 前缀）→ TTL → not_scope 否定
/// 外裹 → 四通道可见性（视图 `v_scope_visible`）→ 发生时间闭区间（缺值
/// 回落 created_at）。
/// 返回 where 子句与绑定参数（绑定序 = 占位编号序，可见性/时间参数按
/// 编号多处复用；不含 limit/offset）。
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
    // —— pinned 等值（在场才有子句）：值是布尔不是用户文本，走方言真假
    //    字面、不占绑定 ——
    if let Some(p) = q.pinned {
        parts.push(format!("pinned = {}", d.bool_lit(p)));
    }
    // —— scope 段列表 OR：精确段 `scope = ?`、前缀段 `substr(scope, 1,
    //    ?窗宽) = ?前缀`（字符窗 + 字节等值，与内存版同口径）——
    match q.scopes {
        Some([]) => parts.push(d.bool_lit(false).to_string()),
        Some(segs) => parts.push(format!("({})", seg_frags(segs, d, &mut n, &mut binds))),
        None => {}
    }
    // —— tags 多值 OR（列表内任一命中）：json 遍历 + IN 两后端
    //    对称形态（tags 列 sqlite TEXT 存 JSON 数组 / PG JSONB）；
    //    空列表 = 恒假（正面空集镜像）。M99 ——
    match q.tags {
        Some([]) => parts.push(d.bool_lit(false).to_string()),
        Some(want) => {
            let mut phs = Vec::with_capacity(want.len());
            for _ in want {
                phs.push(d.text_cast(&ph!()));
            }
            // sqlite `json_valid` CASE 防御非 JSON 文本行（写入面恒
            // serde_json 序列化，防御无害）
            parts.push(format!(
                "EXISTS (SELECT 1 FROM {} WHERE {} IN ({}))",
                d.tags_source("tags"),
                d.tags_elem(),
                phs.join(", ")
            ));
            binds.extend(want.iter().map(|t| BoundArg::Text(t.clone())));
        }
        None => {}
    }
    // —— sources 前缀（M108 `?source=` 面）：数组任一元素 substr 字符窗
    //    等值（seg_frags 前缀段同口径；json 遍历形态与 tags 谓词同构
    //    ——sources 与 tags 同为 JSON 数组列）——
    if let Some(pfx) = q.source_prefix {
        let w = ph!();
        let p = ph!();
        parts.push(format!(
            "EXISTS (SELECT 1 FROM {} WHERE substr({}, 1, {}) = {})",
            d.tags_source("sources"),
            d.tags_elem(),
            d.int_cast(&w),
            d.text_cast(&p),
        ));
        binds.push(BoundArg::Int(ScopeSel::prefix_window_chars(pfx)));
        binds.push(BoundArg::Text(pfx.to_string()));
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
    // —— 可见性谓词（四通道，视图化）：子句 = `v_scope_visible(owner,
    //    scope)` 的 owner 定向投影（① personal 子树全冒号截断 ② ACL 行
    //    ③ 成员行 ④ 档位通道 owner 无关 = NULL 哨兵行）。两引擎视图均
    //    不可参数化——owner 单绑定参数 u 留在查询侧 join（p =
    //    `personal:`||u 前缀由视图内通道①截断导出）。
    let mut tail = String::new();
    if let Some(v) = q.view {
        let u = d.text_cast(&ph!());
        tail.push_str(&format!(
            " AND scope IN (SELECT scope FROM v_scope_visible v \
               WHERE v.owner = {u} OR v.owner IS NULL)"
        ));
        binds.push(BoundArg::Text(v.user.clone()));
    }
    // —— 发生时间闭区间（界在场才有子句；µs ceil 语义单源 TimeRange）——
    if let Some(r) = q.range {
        if let Some(a) = d.since_arg(r) {
            let p = ph!();
            tail.push_str(&format!(" AND {OCCURRED_TIME_EXPR} >= {}", d.ts_cast(&p)));
            binds.push(a);
        }
        if let Some(a) = d.until_arg(r) {
            let p = ph!();
            tail.push_str(&format!(" AND {OCCURRED_TIME_EXPR} <= {}", d.ts_cast(&p)));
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

/// 审计浏览过滤面（R8-C/M115）：kinds 空切片 = 全 kind（省子句，与
/// MemQuery.types 的 Option 语义区分——无「正面空集恒假」态）；actor
/// 精确等值；range 绑 at 列（TimeRange [since, until) 语义随源）；payload
/// 逐条 AND（键值形态见 [`PayloadVal`]，空切片 = 不过滤）。
pub struct EventQuery<'a> {
    pub kinds: &'a [String],
    pub actor: Option<&'a str>,
    pub range: Option<&'a TimeRange>,
    pub payload: &'a [(String, PayloadVal)],
}

/// 审计位按值过滤的值形态（REST `payload=<key>=<value>` 的 `<value>`）：真 / 假 /
/// 空（JSON null、键缺席、payload 不是对象三者同读数）/ 非空 / 文本精确等值。
/// 布尔与文本都是类型敏感的 JSON 等值——字符串 "true" 与数字 1 都不等于布尔 true。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PayloadVal {
    True,
    False,
    Null,
    NotNull,
    Text(String),
}

/// `payload=` 线值条数上限（每条至多两个绑定参数；防畸形超长参数把占位符推爆，
/// kind 多值 64 段同口径）。
pub const PAYLOAD_FILTER_MAX: usize = 64;

/// REST `payload=` 线值解析（`<key>=<value>` 可重复，只认结构不触库）：键过白名单
/// （它经绑定参数进 JSON 路径）、值四形态 `true` / `false` / `null` / `!null`、其余文本
/// 精确等值；缺 `=`、`!` 起头不是 `!null`、值含控制字符、重复键、超条数上限 → `Invalid`。
pub fn parse_payload_filters(raw: &[String]) -> Result<Vec<(String, PayloadVal)>, CoreError> {
    if raw.len() > PAYLOAD_FILTER_MAX {
        return Err(CoreError::Invalid(format!(
            "parameter `payload` must not exceed {PAYLOAD_FILTER_MAX} entries; got {}",
            raw.len()
        )));
    }
    let mut out: Vec<(String, PayloadVal)> = Vec::with_capacity(raw.len());
    for s in raw {
        let Some((key, value)) = s.split_once('=') else {
            return Err(CoreError::Invalid(format!(
                "invalid payload filter {s:?}: expected <key>=<value>"
            )));
        };
        if !valid_payload_key(key) {
            return Err(CoreError::Invalid(format!(
                "invalid payload filter key {key:?}: must match ^[A-Za-z_][A-Za-z0-9_]*$"
            )));
        }
        if out.iter().any(|(k, _)| k == key) {
            return Err(CoreError::Invalid(format!(
                "duplicate payload filter key {key:?}"
            )));
        }
        // PG 的 text 参数不可含 NUL：原样绑定会库报错 500、与 SQLite 的空集不等价——解析期拒掉
        if value.chars().any(char::is_control) {
            return Err(CoreError::Invalid(format!(
                "invalid payload filter value {value:?}: must not contain control characters"
            )));
        }
        let v = match value {
            "true" => PayloadVal::True,
            "false" => PayloadVal::False,
            "null" => PayloadVal::Null,
            "!null" => PayloadVal::NotNull,
            _ if value.starts_with('!') => {
                return Err(CoreError::Invalid(format!(
                    "invalid payload filter value {value:?}: a leading ! is only valid as !null"
                )));
            }
            _ => PayloadVal::Text(value.to_string()),
        };
        out.push((key.to_string(), v));
    }
    Ok(out)
}

/// payload 键白名单 `^[A-Za-z_][A-Za-z0-9_]*$`（字节判定，不引 regex）：键经绑定
/// 参数进 JSON 路径，白名单是硬要求——点 / 引号 / 空白等路径语法字符一律拒。
fn valid_payload_key(key: &str) -> bool {
    let mut bytes = key.bytes();
    bytes
        .next()
        .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// WHERE 片段构造：kind IN → actor 等值 → at 区间 → payload 谓词逐条 AND。返回
/// where 子句与绑定参数（绑定序 = 占位编号序；不含 limit/offset——与行查询/COUNT
/// 两消费面同栈单源）。
pub fn build_events_where(q: &EventQuery, d: &dyn Dialect) -> (String, Vec<BoundArg>) {
    let mut n = 0usize;
    macro_rules! ph {
        () => {{
            n += 1;
            d.placeholder(n)
        }};
    }
    let mut parts: Vec<String> = Vec::new();
    let mut binds: Vec<BoundArg> = Vec::new();
    if !q.kinds.is_empty() {
        let mut phs = Vec::with_capacity(q.kinds.len());
        for _ in q.kinds {
            phs.push(d.text_cast(&ph!()));
        }
        parts.push(format!("kind IN ({})", phs.join(", ")));
        binds.extend(q.kinds.iter().map(|k| BoundArg::Text(k.clone())));
    }
    if let Some(a) = q.actor {
        let p = ph!();
        parts.push(format!("actor = {}", d.text_cast(&p)));
        binds.push(BoundArg::Text(a.to_string()));
    }
    if let Some(r) = q.range {
        if let Some(b) = d.since_arg(r) {
            let p = ph!();
            parts.push(format!("at >= {}", d.ts_cast(&p)));
            binds.push(b);
        }
        if let Some(b) = d.until_arg(r) {
            let p = ph!();
            parts.push(format!("at < {}", d.ts_cast(&p)));
            binds.push(b);
        }
    }
    // payload 谓词：键占位一个绑定（同一条内复用），文本值再占一个；键名不进 SQL 文本
    let col = "payload";
    for (key, val) in q.payload {
        let key_ph = d.text_cast(&ph!());
        binds.push(d.payload_key_arg(key));
        match val {
            PayloadVal::Null => parts.push(format!("{} IS NULL", d.payload_text(col, &key_ph))),
            PayloadVal::NotNull => {
                parts.push(format!("{} IS NOT NULL", d.payload_text(col, &key_ph)))
            }
            PayloadVal::True | PayloadVal::False => {
                parts.push(d.payload_bool_eq(col, &key_ph, matches!(val, PayloadVal::True)))
            }
            PayloadVal::Text(t) => {
                let v_ph = d.text_cast(&ph!());
                binds.push(BoundArg::Text(t.clone()));
                parts.push(d.payload_text_eq(col, &key_ph, &v_ph));
            }
        }
    }
    let clause = if parts.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", parts.join(" AND "))
    };
    (clause, binds)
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

    // 快照锁（零漂移）：期望串锁子句形态/占位编号/绑定序，任何改动即红。
    // TTL now 与 Utc::now() 同源为非确定值，只锁绑定形态（kind 序）。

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

    /// 全栈过滤（每一子句族在场）：编号序 = 子句序；可见性视图子句单参
    /// u（p = `personal:`||u 由视图通道①截断导出）。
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
        let tags = ["rust".to_string(), "lingtai".to_string()];
        let q = MemQuery {
            types: Some(&types),
            not_types: Some(&not_types),
            status: Some(&MemoryStatus::Active),
            scopes: Some(&scopes),
            not_scopes: Some(&not_scopes),
            tags: Some(&tags),
            source_prefix: None,
            view: Some(&view),
            range: Some(&range),
            exclude_expired: true,
            pinned: None,
        };
        let vis_tail = " AND scope IN (SELECT scope FROM v_scope_visible v \
WHERE v.owner = {u} OR v.owner IS NULL)";
        let (frag, binds) = build_memories_where(&q, &SqliteDialect);
        let vis = vis_tail.replace("{u}", "?13");
        assert_eq!(
            frag,
            format!(
                " WHERE type IN (?1, ?2) AND type NOT IN (?3) AND status = ?4 \
AND (scope = ?5 OR substr(scope, 1, ?6) = ?7) \
AND EXISTS (SELECT 1 FROM json_each(CASE WHEN json_valid(tags) THEN tags ELSE '[]' END) \
WHERE json_each.value IN (?8, ?9)) \
AND (expires_at IS NULL OR expires_at > ?10) \
AND NOT (substr(scope, 1, ?11) = ?12){vis} AND COALESCE(occurred_at, created_at) >= ?14 AND COALESCE(occurred_at, created_at) <= ?15"
            )
        );
        assert_eq!(
            kinds(&binds),
            [
                "text", "text", "text", "text", "text", "int", "text", "text", "text", "text",
                "int", "text", "text", "text", "text"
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
        // tags 两段绑定；TTL now（位 9）为非确定值只锁 kind（上方
        // kinds 断言已覆盖）；not_scope/view/range 段逐值锁定
        assert_eq!(
            binds[7..9],
            [
                BoundArg::Text("rust".into()),
                BoundArg::Text("lingtai".into())
            ]
        );
        assert_eq!(
            binds[10..],
            [
                BoundArg::Int(8),
                BoundArg::Text("personal".into()),
                BoundArg::Text("alice".into()),
                BoundArg::Text("2026-01-01T00:00:00.000000000Z".into()),
                BoundArg::Text("2026-02-01T00:00:00.000000000Z".into()),
            ]
        );

        let (frag, binds) = build_memories_where(&q, &PgDialect);
        let vis = vis_tail.replace("{u}", "$13::text");
        assert_eq!(
            frag,
            format!(
                " WHERE type IN ($1::text, $2::text) AND type NOT IN ($3::text) \
AND status = $4::text AND (scope = $5::text OR substr(scope, 1, $6::int) = $7::text) \
AND EXISTS (SELECT 1 FROM jsonb_array_elements_text(tags) AS t(tag) \
WHERE t.tag IN ($8::text, $9::text)) \
AND (expires_at IS NULL OR expires_at > $10::timestamptz) \
AND NOT (substr(scope, 1, $11::int) = $12::text){vis} \
AND COALESCE(occurred_at, created_at) >= $14::timestamptz AND COALESCE(occurred_at, created_at) <= $15::timestamptz"
            )
        );
        assert_eq!(
            kinds(&binds),
            [
                "text", "text", "text", "text", "text", "int", "text", "text", "text", "dt", "int",
                "text", "text", "dt", "dt"
            ]
        );
        // PG 时间绑定：µs 对齐界值取整幂等（.000000000Z → 同时刻）
        assert_eq!(
            binds[13],
            BoundArg::DateTime(
                chrono::DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z")
                    .unwrap()
                    .with_timezone(&chrono::Utc)
            )
        );
        assert_eq!(
            binds[14],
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
            tags: None,
            source_prefix: None,
            view: None,
            range: None,
            exclude_expired: false,
            pinned: None,
        };
        let (frag, binds) = build_memories_where(&q, &SqliteDialect);
        assert_eq!(frag, " WHERE 0 AND 0");
        assert!(binds.is_empty());
        let (frag, binds) = build_memories_where(&q, &PgDialect);
        assert_eq!(frag, " WHERE false AND false");
        assert!(binds.is_empty());

        // tags 空列表恒假（正面空集镜像，与 type/scopes 同族）
        let empty_tags: [String; 0] = [];
        let q = MemQuery {
            types: None,
            not_types: None,
            status: None,
            scopes: None,
            not_scopes: None,
            tags: Some(&empty_tags),
            source_prefix: None,
            view: None,
            range: None,
            exclude_expired: false,
            pinned: None,
        };
        let (frag, binds) = build_memories_where(&q, &SqliteDialect);
        assert_eq!(frag, " WHERE 0");
        assert!(binds.is_empty());
        let (frag, binds) = build_memories_where(&q, &PgDialect);
        assert_eq!(frag, " WHERE false");
        assert!(binds.is_empty());

        let empty = MemQuery {
            types: None,
            not_types: None,
            status: None,
            scopes: None,
            not_scopes: None,
            tags: None,
            source_prefix: None,
            view: None,
            range: None,
            exclude_expired: false,
            pinned: None,
        };
        assert_eq!(build_memories_where(&empty, &SqliteDialect).0, "");
        assert_eq!(build_memories_where(&empty, &PgDialect).0, "");
    }

    /// 承接锚差异点：过滤栈空而可见性/时间谓词在场（`WHERE 1=1` /
    /// `WHERE true`），可见性视图子句单参 u。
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
            tags: None,
            source_prefix: None,
            view: Some(&view),
            range: Some(&range),
            exclude_expired: false,
            pinned: None,
        };
        let vis_tail = " AND scope IN (SELECT scope FROM v_scope_visible v \
WHERE v.owner = {u} OR v.owner IS NULL)";
        let (frag, binds) = build_memories_where(&q, &SqliteDialect);
        let vis = vis_tail.replace("{u}", "?1");
        assert_eq!(
            frag,
            format!(
                " WHERE 1=1{vis} AND COALESCE(occurred_at, created_at) >= ?2 AND COALESCE(occurred_at, created_at) <= ?3"
            )
        );
        assert_eq!(
            binds,
            vec![
                BoundArg::Text("bob".into()),
                BoundArg::Text("2026-06-01T00:00:00.000000000Z".into()),
                BoundArg::Text("2026-06-02T12:30:00.000000000Z".into()),
            ]
        );
        let (frag, binds) = build_memories_where(&q, &PgDialect);
        let vis = vis_tail.replace("{u}", "$1::text");
        assert_eq!(
            frag,
            format!(
                " WHERE true{vis} AND COALESCE(occurred_at, created_at) >= $2::timestamptz AND COALESCE(occurred_at, created_at) <= $3::timestamptz"
            )
        );
        assert_eq!(kinds(&binds), ["text", "dt", "dt"]);
    }

    /// sources 前缀谓词（M108 `?source=` 面）快照锁：json 遍历 + substr
    /// 字符窗（窗宽 = 字符数）两后端对称形态；占位编号顺延、绑定序
    /// [int 窗宽, text 前缀]。
    #[test]
    fn where_snapshot_source_prefix() {
        let q = MemQuery {
            types: None,
            not_types: None,
            status: None,
            scopes: None,
            not_scopes: None,
            tags: None,
            source_prefix: Some("lt:t:mac1:s-1:"),
            view: None,
            range: None,
            exclude_expired: false,
            pinned: None,
        };
        let (frag, binds) = build_memories_where(&q, &SqliteDialect);
        assert_eq!(
            frag,
            " WHERE EXISTS (SELECT 1 FROM json_each(CASE WHEN json_valid(sources) \
             THEN sources ELSE '[]' END) WHERE substr(json_each.value, 1, ?1) = ?2)"
        );
        assert_eq!(
            binds,
            vec![BoundArg::Int(14), BoundArg::Text("lt:t:mac1:s-1:".into()),]
        );
        let (frag, binds) = build_memories_where(&q, &PgDialect);
        assert_eq!(
            frag,
            " WHERE EXISTS (SELECT 1 FROM jsonb_array_elements_text(sources) AS t(tag) \
             WHERE substr(t.tag, 1, $1::int) = $2::text)"
        );
        assert_eq!(kinds(&binds), ["int", "text"]);
    }

    /// pinned 等值（在场才有子句）：排在 status 之后；值是布尔不是用户
    /// 文本，走方言真假字面、不占绑定。
    #[test]
    fn where_pinned_clause_after_status() {
        let active = MemoryStatus::Active;
        for p in [true, false] {
            let q = MemQuery {
                types: None,
                not_types: None,
                status: Some(&active),
                scopes: None,
                not_scopes: None,
                tags: None,
                source_prefix: None,
                view: None,
                range: None,
                exclude_expired: false,
                pinned: Some(p),
            };
            let (frag, binds) = build_memories_where(&q, &SqliteDialect);
            let lit = i32::from(p);
            assert_eq!(frag, format!(" WHERE status = ?1 AND pinned = {lit}"));
            assert_eq!(kinds(&binds), ["text"]);
            let (frag, binds) = build_memories_where(&q, &PgDialect);
            assert_eq!(frag, format!(" WHERE status = $1::text AND pinned = {p}"));
            assert_eq!(kinds(&binds), ["text"]);
        }
    }

    /// 线值解析：四形态 + 文本（带 `=` 的文本、空文本、大小写精确——`TRUE` 是文本不是布尔）。
    #[test]
    fn parse_payload_filters_accepts_the_four_value_forms_and_text() {
        let raw = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert!(
            parse_payload_filters(&[]).unwrap().is_empty(),
            "缺席 = 空栈"
        );
        let got = parse_payload_filters(&raw(&[
            "target_pinned=true",
            "expected_target_pinned=false",
            "run_id=null",
            "actor_id=!null",
            "reason=proposal applied",
            "a=b=c",
            "empty=",
            "_x1=TRUE",
        ]))
        .unwrap();
        assert_eq!(
            got,
            vec![
                ("target_pinned".into(), PayloadVal::True),
                ("expected_target_pinned".into(), PayloadVal::False),
                ("run_id".into(), PayloadVal::Null),
                ("actor_id".into(), PayloadVal::NotNull),
                ("reason".into(), PayloadVal::Text("proposal applied".into())),
                ("a".into(), PayloadVal::Text("b=c".into())),
                ("empty".into(), PayloadVal::Text(String::new())),
                ("_x1".into(), PayloadVal::Text("TRUE".into())),
            ]
        );
    }

    /// 线值解析的拒收面：坏键（空 / 数字起头 / 点 / 引号 / 空白——JSON 路径注入面）、
    /// 以 `!` 起头又不是 `!null`、值含控制字符（NUL / 制表 / 换行 / DEL / C1——PG 的
    /// text 参数不可含 NUL，两后端不等价）、缺 `=`、同一键重复（同值也算）、超条数上限。
    #[test]
    fn parse_payload_filters_rejects_malformed_input() {
        for (raw, mark) in [
            (vec!["target_pinned"], "expected <key>=<value>"),
            (vec![""], "expected <key>=<value>"),
            (vec!["=true"], "payload filter key"),
            (vec!["1abc=true"], "payload filter key"),
            (vec!["a.b=true"], "payload filter key"),
            (vec!["a['x']=true"], "payload filter key"),
            (vec!["a b=true"], "payload filter key"),
            (vec!["target_pinned=!true"], "payload filter value"),
            (vec!["target_pinned=!"], "payload filter value"),
            (vec!["target_pinned=\u{0}"], "payload filter value"),
            (vec!["target_pinned=a\tb"], "payload filter value"),
            (vec!["target_pinned=a\nb"], "payload filter value"),
            (vec!["target_pinned=\u{7f}"], "payload filter value"),
            (vec!["target_pinned=\u{85}"], "payload filter value"),
            (
                vec!["target_pinned=true", "target_pinned=false"],
                "duplicate",
            ),
            (
                vec!["target_pinned=true", "target_pinned=true"],
                "duplicate",
            ),
        ] {
            let raw: Vec<String> = raw.iter().map(|s| s.to_string()).collect();
            let err = parse_payload_filters(&raw).unwrap_err();
            assert!(
                matches!(err, CoreError::Invalid(_)),
                "{raw:?} 应 Invalid：{err:?}"
            );
            assert!(
                err.to_string().contains(mark),
                "{raw:?} 的文案应含 {mark:?}：{err}"
            );
        }
        let many: Vec<String> = (0..PAYLOAD_FILTER_MAX)
            .map(|i| format!("k{i}=true"))
            .collect();
        assert_eq!(
            parse_payload_filters(&many).unwrap().len(),
            PAYLOAD_FILTER_MAX,
            "恰在上限放行"
        );
        let mut over = many.clone();
        over.push("kx=true".into());
        assert!(
            matches!(parse_payload_filters(&over), Err(CoreError::Invalid(_))),
            "超上限 Invalid"
        );
    }

    /// payload 谓词快照：子句序 kind → actor → at → payload，占位编号顺延；键与文本值
    /// 都走绑定参数（键名不进 SQL 文本——注入面钉）；四类值的双方言形态。
    #[test]
    fn events_where_snapshot_payload_predicates() {
        let payload = vec![
            ("target_pinned".to_string(), PayloadVal::True),
            ("expected_target_pinned".to_string(), PayloadVal::Null),
            ("run_id".to_string(), PayloadVal::Text("abc".to_string())),
            ("actor".to_string(), PayloadVal::NotNull),
            ("k".to_string(), PayloadVal::False),
        ];
        let q = EventQuery {
            kinds: &[],
            actor: None,
            range: None,
            payload: &payload,
        };
        let g = "CASE WHEN json_valid(payload) THEN payload END";
        let (frag, binds) = build_events_where(&q, &SqliteDialect);
        assert_eq!(
            frag,
            format!(
                " WHERE json_type({g}, ?1) = 'true' AND json_extract({g}, ?2) IS NULL \
AND json_type({g}, ?3) = 'text' AND json_extract({g}, ?3) = ?4 \
AND json_extract({g}, ?5) IS NOT NULL AND json_type({g}, ?6) = 'false'"
            )
        );
        assert_eq!(
            binds,
            vec![
                BoundArg::Text("$.target_pinned".into()),
                BoundArg::Text("$.expected_target_pinned".into()),
                BoundArg::Text("$.run_id".into()),
                BoundArg::Text("abc".into()),
                BoundArg::Text("$.actor".into()),
                BoundArg::Text("$.k".into()),
            ]
        );
        assert!(
            !frag.contains("target_pinned") && !frag.contains("abc"),
            "键名与文本值不进 SQL 文本：{frag}"
        );
        let (frag, binds) = build_events_where(&q, &PgDialect);
        assert_eq!(
            frag,
            " WHERE (payload -> $1::text) = 'true'::jsonb AND (payload ->> $2::text) IS NULL \
AND (payload -> $3::text) = to_jsonb($4::text) AND (payload ->> $5::text) IS NOT NULL \
AND (payload -> $6::text) = 'false'::jsonb"
        );
        assert_eq!(
            binds,
            vec![
                BoundArg::Text("target_pinned".into()),
                BoundArg::Text("expected_target_pinned".into()),
                BoundArg::Text("run_id".into()),
                BoundArg::Text("abc".into()),
                BoundArg::Text("actor".into()),
                BoundArg::Text("k".into()),
            ]
        );
        // 与 kinds / actor 同栈：payload 段的占位编号顺延（kind 两个 + actor 一个 → 键是第 4 个）
        let two_kinds = vec![
            "memory.edit_applied".to_string(),
            "memories.added".to_string(),
        ];
        let one = vec![("target_pinned".to_string(), PayloadVal::True)];
        let q = EventQuery {
            kinds: &two_kinds,
            actor: Some("root"),
            range: None,
            payload: &one,
        };
        let (frag, binds) = build_events_where(&q, &SqliteDialect);
        assert_eq!(
            frag,
            format!(" WHERE kind IN (?1, ?2) AND actor = ?3 AND json_type({g}, ?4) = 'true'")
        );
        assert_eq!(kinds(&binds), ["text", "text", "text", "text"]);
        assert_eq!(binds[3], BoundArg::Text("$.target_pinned".into()));
        let (frag, binds) = build_events_where(&q, &PgDialect);
        assert_eq!(
            frag,
            " WHERE kind IN ($1::text, $2::text) AND actor = $3::text \
AND (payload -> $4::text) = 'true'::jsonb"
        );
        assert_eq!(binds[3], BoundArg::Text("target_pinned".into()));
        // 与 at 区间同栈：两界各占一个占位，payload 段的键 / 值顺延其后
        let range = TimeRange {
            since: Some("2026-12-01T00:00:00.000000000Z".to_string()),
            until: Some("2026-12-02T00:00:00.000000000Z".to_string()),
        };
        let text = vec![("k".to_string(), PayloadVal::Text("abc".to_string()))];
        let q = EventQuery {
            kinds: &[],
            actor: None,
            range: Some(&range),
            payload: &text,
        };
        let (frag, binds) = build_events_where(&q, &SqliteDialect);
        assert_eq!(
            frag,
            format!(
                " WHERE at >= ?1 AND at < ?2 AND json_type({g}, ?3) = 'text' AND json_extract({g}, ?3) = ?4"
            )
        );
        assert_eq!(
            binds,
            vec![
                BoundArg::Text("2026-12-01T00:00:00.000000000Z".into()),
                BoundArg::Text("2026-12-02T00:00:00.000000000Z".into()),
                BoundArg::Text("$.k".into()),
                BoundArg::Text("abc".into()),
            ]
        );
        let (frag, binds) = build_events_where(&q, &PgDialect);
        assert_eq!(
            frag,
            " WHERE at >= $1::timestamptz AND at < $2::timestamptz AND (payload -> $3::text) = to_jsonb($4::text)"
        );
        assert_eq!(kinds(&binds), ["dt", "dt", "text", "text"]);
        assert_eq!(
            binds[2..],
            vec![BoundArg::Text("k".into()), BoundArg::Text("abc".into())]
        );
        // 空栈零 WHERE
        let q = EventQuery {
            kinds: &[],
            actor: None,
            range: None,
            payload: &[],
        };
        assert_eq!(
            build_events_where(&q, &SqliteDialect),
            (String::new(), vec![])
        );
        assert_eq!(build_events_where(&q, &PgDialect), (String::new(), vec![]));
    }
}
