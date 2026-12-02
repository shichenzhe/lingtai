//! 查询选择器：scope 尾星前缀匹配与 created_at 时间区间的纯解析/归一/
//! 判定面（零 IO）。深语义见 docs/architecture.md §3.4「时间区间比较语义」。

use crate::model::CoreError;

/// scope 参数选择器：`team:eng*` 尾星 = 前缀递归匹配（命中该 scope 及
/// 其全部子树）；无尾星 = 精确等值。纯星（空前缀）匹配一切 = 越权面，
/// [`ScopeSel::parse`] 拒绝；前缀只扩候选集，行级 ACL 谓词照逐行判。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScopeSel {
    /// 精确等值（无尾星）。
    Exact(String),
    /// 前缀匹配（尾星剥离后的前缀，非空）。
    Prefix(String),
}

impl ScopeSel {
    /// 解析 scope 参数串：尾星 → [`ScopeSel::Prefix`]（星前为空 →
    /// `Invalid`）；否则 → [`ScopeSel::Exact`]。星只认尾位：`te*am` 中的
    /// 星按字面字符参与等值（scope 字符集不含星，等价无命中）。
    pub fn parse(raw: &str) -> Result<Self, CoreError> {
        match raw.strip_suffix('*') {
            None => Ok(Self::Exact(raw.to_string())),
            Some("") => Err(CoreError::Invalid(
                "scope `*` (empty prefix) would match every scope; \
                 omit the parameter instead"
                    .to_string(),
            )),
            Some(prefix) => Ok(Self::Prefix(prefix.to_string())),
        }
    }

    /// `Option<&str>` 便捷形态（None = 不过滤）。
    pub fn parse_opt(raw: Option<&str>) -> Result<Option<Self>, CoreError> {
        raw.map(Self::parse).transpose()
    }

    /// SQL 侧 substr 的窗宽（**字符数**：两后端 substr 取 N 个字符后按
    /// 字节等值比较，对任意 UTF-8 前缀等价于 `str::starts_with`）。
    pub fn prefix_window_chars(prefix: &str) -> i64 {
        prefix.chars().count() as i64
    }

    /// 内存判定（与 SQL/索引版同语义；测试与防御路径用）。
    pub fn matches(&self, scope: &str) -> bool {
        match self {
            Self::Exact(s) => s == scope,
            Self::Prefix(p) => scope.starts_with(p.as_str()),
        }
    }
}

/// created_at 闭区间：`since`/`until` 查询参数的归一形态（作用
/// created_at 而非 modified_at——后者受审核/touch 干扰）。归一/比较/
/// 亚 µs ceil 深语义见 docs/architecture.md §3.4「时间区间比较语义」。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TimeRange {
    /// 下界（含）：归一 UTC 定宽形态；None = 不设下限。
    pub since: Option<String>,
    /// 上界（含）：归一 UTC 定宽形态；None = 不设上限。
    pub until: Option<String>,
}

impl TimeRange {
    /// 解析 `since`/`until` 查询参数（None = 省略）：均省略 → `Ok(None)`
    /// （无过滤）；空串/纯空白、非法 RFC3339、缺时区 → `Invalid`（400）。
    pub fn parse_opt(since: Option<&str>, until: Option<&str>) -> Result<Option<Self>, CoreError> {
        if since.is_none() && until.is_none() {
            return Ok(None);
        }
        let since = since.map(|s| normalize_bound("since", s)).transpose()?;
        let until = until.map(|s| normalize_bound("until", s)).transpose()?;
        Ok(Some(Self { since, until }))
    }

    /// 改写产物时间构造器——LLM 改写次行 `TIME:` 协议的两段（已剥前缀
    /// 与竖线）：任一段非法 / 两段皆缺（恒真区间无意义）/ 倒挂（since >
    /// until，不可信）→ None；fail-open 由调用方回落无时间过滤。
    pub fn from_rewrite_pair(since: Option<&str>, until: Option<&str>) -> Option<Self> {
        let since = since
            .map(|s| normalize_bound("since", s))
            .transpose()
            .ok()?;
        let until = until
            .map(|s| normalize_bound("until", s))
            .transpose()
            .ok()?;
        if since.is_none() && until.is_none() {
            return None;
        }
        if let (Some(s), Some(u)) = (&since, &until) {
            if s > u {
                return None;
            }
        }
        Some(Self { since, until })
    }

    /// 两界均缺（恒真区间）——独立构造区间的防御性兜底（[`Self::parse_opt`]
    /// 的 None 折叠已使 `Some` 自带至少一界）。
    pub fn is_empty(&self) -> bool {
        self.since.is_none() && self.until.is_none()
    }

    /// 内存闭区间判定（与两后端 SQL 下推同语义）：定宽字典序比较；候选
    /// 缺项/非规范形态按字符串序如实比较（fail-closed 由调用方缺项剔除
    /// 承担，本口只判值）。
    pub fn contains_created(&self, created_at: &str) -> bool {
        if let Some(s) = &self.since {
            if created_at < s.as_str() {
                return false;
            }
        }
        if let Some(u) = &self.until {
            if created_at > u.as_str() {
                return false;
            }
        }
        true
    }

    /// PG 绑定形态（TIMESTAMPTZ 时刻比较）：下界亚 µs 分量**向上取整**
    /// 到下一 µs——PG 仅 µs 分辨率且 sqlx 编码向下截整，floor 会放松下界
    /// 致两后端分歧；µs 对齐入参不受影响（取整幂等）。全语义见
    /// docs/architecture.md §3.4。
    pub fn since_dt(&self) -> Option<chrono::DateTime<chrono::Utc>> {
        self.since
            .as_deref()
            .map(|s| ceil_to_microsecond(bound_dt(s)))
    }

    /// PG 绑定形态：上界**不取整**——floor 对上界是收紧，与 SQLite 字典
    /// 序同向，两后端本就一致；ns 精度保留。
    pub fn until_dt(&self) -> Option<chrono::DateTime<chrono::Utc>> {
        self.until.as_deref().map(bound_dt)
    }
}

/// 单界归一：RFC3339（带时区）→ UTC 定宽 ns 形态（与库内 created_at
/// 同款）；否则 `Invalid`。亚 µs 处置不在本层（见 [`TimeRange::since_dt`]）。
/// `pub` 因 REST `GET /api/memories/{id}?at=` 归一复用本口（`field` 传
/// 实参名定向错误文案，单点收口）。
pub fn normalize_bound(field: &str, raw: &str) -> Result<String, CoreError> {
    let t = chrono::DateTime::parse_from_rfc3339(raw).map_err(|e| {
        CoreError::Invalid(format!(
            "parameter `{field}` must be RFC3339 with a timezone offset \
             (e.g. 2026-11-18T00:00:00Z or 2026-11-18T08:00:00+08:00): {e}"
        ))
    })?;
    Ok(t.with_timezone(&chrono::Utc)
        .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true))
}

/// 归一串 → `DateTime<Utc>`（PG 绑定用；自产物解析必成，expect 防未来
/// 形态漂移——炸在测试而非静默错序）。
fn bound_dt(s: &str) -> chrono::DateTime<chrono::Utc> {
    chrono::DateTime::parse_from_rfc3339(s)
        .expect("self-produced canonical RFC3339 bound")
        .with_timezone(&chrono::Utc)
}

/// 亚 µs 分量向上取整到下一 µs（PG 下界绑定专用；µs 对齐幂等）。
fn ceil_to_microsecond(t: chrono::DateTime<chrono::Utc>) -> chrono::DateTime<chrono::Utc> {
    let sub_us = t.timestamp_subsec_nanos() % 1_000;
    if sub_us == 0 {
        t
    } else {
        t + chrono::TimeDelta::nanoseconds(i64::from(1_000 - sub_us))
    }
}
