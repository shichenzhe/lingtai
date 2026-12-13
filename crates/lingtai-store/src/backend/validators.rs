//! backend 入参校验与归一助手（两后端共用等价口径）。

use super::*;

/// scope 的两段根(冒号前两段;不足两段整段返回):`team:eng:lingtai`
/// → `team:eng`,`project:x` → `project:x`。is_visible 内存谓词与 serve
/// role_for 兜底共用(两处同口径)。
pub fn two_seg_root(scope: &str) -> String {
    let mut segs = scope.split(':');
    let a = segs.next().unwrap_or_default();
    match segs.next() {
        Some(b) => format!("{a}:{b}"),
        None => a.to_string(),
    }
}

/// 行级可见性视图（四通道）：某用户对记忆行的
/// 可见性上下文。
///
/// 可见谓词统一为 **四通道判定树**（与 SQL 版同语义）：
/// ① **personal 通道**：`personal:<me>` 判主（三段子树取首段
///    owner）或显式 ACL 行（显式行覆盖 personal 默认私有——行 > 默认；
///    行角色必 ≥ reader，故行存在即可见）；
/// ② **显式 ACL 行**精确命中 → 可见（行 > 档位）；
/// ③ **成员通道**：scope 落在本人任一成员根 `team:<name>` 子树内；
/// ④ **档位收紧**：两段根 ∈ private 根集合 → 不可见；
/// ⑤ 其余可见（internal 兜底 = 现状）。
/// 两个消费面同一语义：
/// - **SQL 版**（[`StoreBackend::list_memories_ranged`] 传 `view`，列表
///   端点）：同语义谓词下推进 WHERE（ACL 判定走库内子查询；成员/档位通道走库内
///   team_members/scope_meta 子查询；private 收紧为 NOT EXISTS 反连接，
///   外层列限定 `memories.scope`——子查询内裸 `scope` 会被 m.scope 遮蔽），
///   分页窗口在过滤后的行集上取（分页精确）；
/// - **内存版**（检索融合后的行过滤，[`crate::Lingtai::hybrid_search_visible`]）：
///   以构造时携带的 ACL/成员/档位快照逐条判定（与 SQL 子查询同语义——双后端
///   参数化等价测试锁定）。
///
/// 等价前提（两通道判定的同构条件）：④ 内存版按两段根比对、SQL 版以
/// **substr 字节序等值**做子树反连接（根前缀等值 + 后随分隔符 `:` 单字符；
/// 与内存版/personal 通道同口径）——两者在 scope_meta 行为两段根
/// 全形时逐点重合（行契约见 [`ScopeMetaRow`]）；且根白名单 `%` 非法
/// （通配符）与冒号、`_` 合法——子树匹配非 LIKE，通配符语义不适用
/// （`_` 根在 LIKE 单字符通配下会过匹配异团队根 fail-open——故用 substr
/// 等值口径；serve 写入面收口，行契约见
/// [`TeamMemberRow`]）。
///
/// 超管与无鉴权模式**不构造本视图**（调用方视图取值返回 None 走全可见
/// 原路径——单 token/无鉴权行为零漂移）。
#[derive(Debug, Clone)]
pub struct ScopeView {
    /// 视角用户(`[auth] tokens` 解析出的 username;`personal:<me>` 判主)。
    pub user: String,
    /// ACL 快照(内存谓词的行授权输入;SQL 版不消费——走库内子查询)。
    acl: Vec<AclRow>,
    /// 本人成员行快照:成员通道输入;role 在 is_visible 不消费
    /// (可见性不分角色),role_for/is_member 消费。
    memberships: Vec<TeamMemberRow>,
    /// private 根集合快照:档位收紧输入(两段根全形)。
    private_roots: Vec<String>,
}

impl ScopeView {
    /// 构造(四参):快照由调用方每请求取一次——serve 侧 ScopeGuard
    /// 的复用模式(超管/无鉴权不构造本视图,语义不变)。
    pub fn new(
        user: impl Into<String>,
        acl: Vec<AclRow>,
        memberships: Vec<TeamMemberRow>,
        private_roots: Vec<String>,
    ) -> Self {
        Self {
            user: user.into(),
            acl,
            memberships,
            private_roots,
        }
    }

    /// 内存可见谓词(四通道;与 SQL 版同语义):
    /// ① personal 通道:首段判主或显式行;
    /// ② 显式 ACL 行精确命中 → 可见(行 > 档位);
    /// ③ 成员通道:scope 落在本人任一成员根子树内;
    /// ④ 档位收紧:两段根 ∈ private 集合 → 不可见;
    /// ⑤ 否则可见(internal 兜底 = 现状)。
    pub fn is_visible(&self, scope: &str) -> bool {
        if let Some(rest) = scope.strip_prefix("personal:") {
            let owner = rest.split(':').next().unwrap_or_default();
            return owner == self.user
                || self
                    .acl
                    .iter()
                    .any(|r| r.scope == scope && r.user == self.user);
        }
        if self
            .acl
            .iter()
            .any(|r| r.scope == scope && r.user == self.user)
        {
            return true;
        }
        if self
            .memberships
            .iter()
            .any(|m| scope == m.team || scope.starts_with(&format!("{}:", m.team)))
        {
            return true;
        }
        let root = crate::backend::two_seg_root(scope);
        // iter().any(|r| *r == root) 触发 clippy manual_contains
        //（-D warnings 硬门槛,contains 语义恒等改写）
        !self.private_roots.contains(&root)
    }

    /// private 根是否在飞（检索扩窗缓解）：非空 = 档位收紧过滤
    /// 将作用于检索候选池（融合后行过滤按 private 根剔除子树行）。检索
    /// 窗宽分支消费（lib.rs 融合路 prefilter / 纯 BM25 降级路 mult 两处
    /// "过滤在飞"触发面）——字段私有，读面以访问器收口（构造经
    /// [`ScopeView::new`]，同款分工）。
    pub fn private_roots_in_flight(&self) -> bool {
        !self.private_roots.is_empty()
    }
}

/// ACL 写入入参校验（两后端共用，保证等价口径）：scope/user 非空白、
/// role 可存储（reader|writer|admin——[`Role::None`] 不可入库）。
pub(crate) fn ensure_acl_input(scope: &str, user: &str, role: Role) -> Result<(), CoreError> {
    if scope.trim().is_empty() {
        return Err(CoreError::Invalid(
            "acl scope must not be empty".to_string(),
        ));
    }
    if user.trim().is_empty() {
        return Err(CoreError::Invalid("acl user must not be empty".to_string()));
    }
    if role == Role::None {
        return Err(CoreError::Invalid(
            "acl role `none` is not storable (allowed: reader | writer | admin)".to_string(),
        ));
    }
    Ok(())
}

/// users 行不存在（UPDATE/DELETE 命中 0 行）的统一错误：包成
/// [`CoreError::NotFound`]——serve 的 REST 面映射 404；两后端共用同口径。
pub(crate) fn ensure_user_exists(rows: usize, username: &str) -> anyhow::Result<()> {
    if rows == 0 {
        Err(anyhow::Error::new(CoreError::NotFound(format!(
            "user {username}"
        ))))
    } else {
        Ok(())
    }
}

/// 保留期截止串：`now`（RFC3339 归一串）减
/// `retention_days` 天再归一 Z 纳秒形态——与 `transcripts.at` 同形，
/// 字典序即时间序（候选谓词 `at < cutoff` 直比）。两后端共用（cutoff
/// 计算与后端无关，单点防口径漂移）。
pub(crate) fn retention_cutoff(now_rfc3339: &str, retention_days: u32) -> anyhow::Result<String> {
    let t = chrono::DateTime::parse_from_rfc3339(now_rfc3339)
        .map_err(|e| CoreError::Invalid(format!("now must be RFC3339: {e}")))?;
    // retention_days 未钳上界（u32 全域收）——巨值（≳95M
    // 天）chrono Sub 越界 panic，而调度任务 JoinHandle 被弃、静默死。改
    // checked：越界（保留期超出可表达范围）回退 epoch——cutoff 取 1970
    // 后现实库无 `at < 1970` 行 → 恒零候选，语义 = 保留期视为无穷不清。
    let cutoff = t
        .with_timezone(&chrono::Utc)
        .checked_sub_signed(chrono::Duration::days(i64::from(retention_days)))
        .unwrap_or_else(|| chrono::DateTime::from_timestamp(0, 0).unwrap());
    Ok(cutoff.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true))
}

/// 写入面 expires_at 归一（记忆级 TTL）：RFC3339 解析
/// → UTC Z 纳秒定长串（与库内 created_at/modified_at 同形——sqlite TEXT
/// 字典序即时间序、谓词直比）。非法形态 `Invalid`（REST 400 / MCP 工具
/// 错——fail-fast 不静默落永续）。两后端共用（归一与后端无关，单点防
/// 口径漂移——[`retention_cutoff`] 同族）。PG 侧绑定时由
/// `parse_from_rfc3339` 再转 TIMESTAMPTZ（自产物解析必成）。
pub fn normalize_expires_at(raw: &str) -> anyhow::Result<String> {
    let t = chrono::DateTime::parse_from_rfc3339(raw)
        .map_err(|e| CoreError::Invalid(format!("expires_at must be RFC3339: {e}")))?;
    Ok(t.with_timezone(&chrono::Utc)
        .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true))
}

/// 写入面 trigger_at 归一：RFC3339 解析
/// → UTC Z 纳秒定长串（[`normalize_expires_at`] 同族同形——sqlite TEXT
/// 字典序即时间序，due 谓词 `trigger_at <= now` 直比不偏斜；消除
/// `...:00Z` vs `...:00.000000001Z` 同秒形态偏斜 + 双后端入参形态统一
/// ——PG TIMESTAMPTZ 原生比较本免疫，统一是行为等价的前提）。非法形态
/// `Invalid`（REST 400 / MCP 工具错——fail-fast 不静默落普通记忆）。
/// **不校验必须未来**——过去时间合法 = 立即触发，是特性不是错误。调用面三口单点：[`crate::Lingtai::add`]（add 键——
/// direct/rest/dream/import 统一覆盖）+ serve PATCH / upsert 编辑面
/// （update 路径 store 不再归一）。
pub fn normalize_trigger_at(raw: &str) -> anyhow::Result<String> {
    let t = chrono::DateTime::parse_from_rfc3339(raw)
        .map_err(|e| CoreError::Invalid(format!("trigger_at must be RFC3339: {e}")))?;
    Ok(t.with_timezone(&chrono::Utc)
        .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true))
}

/// 写入面 occurred_at（业务发生时间）归一：RFC3339 解析 → UTC Z 纳秒
/// 定长串（[`normalize_trigger_at`] 同族同形）。非法形态 `Invalid`
/// （REST 400 / MCP 工具错）；**不校验方向**——过去时间是一级的主用例。
pub fn normalize_occurred_at(raw: &str) -> anyhow::Result<String> {
    let t = chrono::DateTime::parse_from_rfc3339(raw)
        .map_err(|e| CoreError::Invalid(format!("occurred_at must be RFC3339: {e}")))?;
    Ok(t.with_timezone(&chrono::Utc)
        .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true))
}

/// due 面时刻入参解析：RFC3339 → `DateTime<Utc>`
/// （两后端共用单点，防口径漂移——[`retention_cutoff`] /
/// [`normalize_expires_at`] 同族）。调用方是 serve 扫描循环与 stats 面
/// （传服务端 now）；非法形态 `Invalid` fail-fast（调度循环 warn 下轮
/// 重试，不静默错窗）。sqlite 侧再归一 Z 纳秒定长串做 TEXT 字典序比较；
/// PG 侧原生 TIMESTAMPTZ 绑定。
pub(crate) fn parse_due_now(raw: &str) -> anyhow::Result<chrono::DateTime<chrono::Utc>> {
    chrono::DateTime::parse_from_rfc3339(raw)
        .map(|t| t.with_timezone(&chrono::Utc))
        .map_err(|e| CoreError::Invalid(format!("now must be RFC3339: {e}")).into())
}

/// LIKE 子串匹配的字面转义（单一事实源，sqlite `LIKE` / pg
/// `ILIKE` 共用）：`%`/`_`/`\` 前加 `\`，配合 `ESCAPE '\'` 使三者按
/// 字面匹配——否则 `%`/`_` 是通配符（过匹配），PG 侧 `\` 还是缺省
/// 转义符（欠匹配），两后端在三种字符上口径漂移。
pub fn escape_like(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 4);
    for c in s.chars() {
        if matches!(c, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// 段 session_id `{key}-w{nnn}` 解析（单一事实源，sqlite/pg
/// 两后端的 [`StoreBackend::transcript_neighbors`] 共用）：`rsplit_once
/// ("-w")` 只剥**末位**窗编号分量，返回 `(key, w)`；末位分量非纯数字
/// （如 `x-wiki`）、空分量或无 `-w` 分量的原生形态 → `None`（非 ingest
/// 段落，不参与邻扩）。键域与 ingest 切段公共层的 `{会话键}-wNNN`
/// 命名契约同源。
pub(crate) fn parse_segment_session_id(session_id: &str) -> Option<(&str, u64)> {
    let (key, suffix) = session_id.rsplit_once("-w")?;
    if suffix.is_empty() || !suffix.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    suffix.parse::<u64>().ok().map(|w| (key, w))
}

/// 无向边的 canonical 存储序：两端 id 字典序小者为
/// src——写入路径统一经此归一，库内每条无向边至多一行（`(src_id,
/// dst_id)` 主键防双向重复）。纯函数：link pass 候选产边与
/// 存储写入共用同一判定源，防两侧序判定漂移。
pub fn canonical_edge(a: &str, b: &str) -> (String, String) {
    if a <= b {
        (a.to_string(), b.to_string())
    } else {
        (b.to_string(), a.to_string())
    }
}

/// `replace_edges` 写入入参校验（两后端共用等价口径）：weight ∈ (0,1]（与表级 CHECK 同式，
/// 错误文案双后端统一「weight 须 ∈ (0,1]」）、无自环、批内无重复 dst
/// （canonical 主键下重复即约束冲突，提前明确报错不静默）。
pub(crate) fn ensure_edge_input(src_id: &str, edges: &[NewEdge]) -> Result<(), CoreError> {
    for e in edges {
        if e.dst_id == src_id {
            return Err(CoreError::Invalid(format!(
                "edge self-loop on memory {src_id} 拒绝（无向边两端须为不同记忆）"
            )));
        }
        if !(e.weight > 0.0 && e.weight <= 1.0) {
            return Err(CoreError::Invalid(format!(
                "edge weight {} 须 ∈ (0,1]（memory {src_id} → {}）",
                e.weight, e.dst_id
            )));
        }
    }
    let mut seen = std::collections::HashSet::new();
    for e in edges {
        if !seen.insert(e.dst_id.as_str()) {
            return Err(CoreError::Invalid(format!(
                "同批重复边端点 {}（src {src_id}，批内至多一条——canonical 主键）",
                e.dst_id
            )));
        }
    }
    Ok(())
}

/// `edges_for` 的 hops 域校验（两后端共用）：1..=2 之外明确报错
/// ——递归 CTE 的 2 跳钳制（深链爆炸防线），0 同为非法。
pub(crate) fn ensure_edge_hops(hops: u32) -> Result<(), CoreError> {
    if (1..=2).contains(&hops) {
        Ok(())
    } else {
        Err(CoreError::Invalid(format!(
            "edges_for hops = {hops} 越界（须 1..=2——递归 CTE 2 跳钳制）"
        )))
    }
}

/// 边两端 scope 一致性校验（租户口径，两后端共用）：
/// `scope_of` 为调用方在**同一事务/连接**上预取的 id → scope 查询闭包；
/// 任一端点不在场（无 scope）→ 明确报错（边端点须为在场记忆，防悬空
/// 边绕过 scope 纪律）；两端 scope 不一致 → 拒绝，**错误文案含两端
/// scope**（租户口径）。
pub(crate) fn ensure_edge_scopes(
    src_id: &str,
    edges: &[NewEdge],
    scope_of: impl Fn(&str) -> Option<String>,
) -> Result<(), CoreError> {
    let src_scope = scope_of(src_id).ok_or_else(|| {
        CoreError::Invalid(format!(
            "edge 端点记忆 {src_id} 不存在（边两端须为在场记忆，拒绝悬空边）"
        ))
    })?;
    for e in edges {
        let dst_scope = scope_of(&e.dst_id).ok_or_else(|| {
            CoreError::Invalid(format!(
                "edge 端点记忆 {} 不存在（边两端须为在场记忆，拒绝悬空边）",
                e.dst_id
            ))
        })?;
        if dst_scope != src_scope {
            return Err(CoreError::Invalid(format!(
                "edge ({src_id} → {}) 跨 scope 拒绝：两端 scope 不一致\
                 （{src_scope} vs {dst_scope}，租户口径）",
                e.dst_id
            )));
        }
    }
    Ok(())
}

/// 实体名规范化：**大小写折叠**（Unicode
/// `to_lowercase`——ASCII 域内即 ASCII 折叠，CJK 恒等），其余归一
/// （trim/空白折叠/NFKC/别名表）**递延**——消歧最难面从简起步，质量
/// 读数后再议。写入
/// （[`StoreBackend::upsert_entity`]）与查询
/// （[`StoreBackend::entities_for`]）两侧共用本函数，防两侧归一漂移。
pub fn normalize_entity_name(name: &str) -> String {
    name.to_lowercase()
}

/// 实体图谱面的 scope 入参校验（两后端共用等价口径）：scope 非空白
/// （空 scope 无租户语义，严格式拒绝——空参数同口径；读写两面共用）。
pub(crate) fn ensure_scope_input(scope: &str) -> Result<(), CoreError> {
    if scope.trim().is_empty() {
        return Err(CoreError::Invalid(
            "entity graph scope must not be empty".to_string(),
        ));
    }
    Ok(())
}

/// `upsert_entity` 写入入参校验（两后端共用）：归一名非空白（空名实体
/// 无合并意义）+ scope 非空白（[`ensure_scope_input`]）。
pub(crate) fn ensure_entity_input(name: &str, scope: &str) -> Result<(), CoreError> {
    ensure_scope_input(scope)?;
    if name.trim().is_empty() {
        return Err(CoreError::Invalid(
            "entity name must not be empty (after normalization)".to_string(),
        ));
    }
    Ok(())
}

/// `get_memory_as_of` 入参校验（两后端共用等价口径）：
/// id 与 at 均非空白。at 的 RFC3339 归一
/// 在 REST 层做（[`TimeRange::parse_opt`] 的 normalize_bound 口径）——
/// store 层收已归一定宽串，此处只拒空（空参数严格式同口径）。
pub(crate) fn ensure_asof_input(id: &str, at: &str) -> Result<(), CoreError> {
    if id.trim().is_empty() || at.trim().is_empty() {
        return Err(CoreError::Invalid(
            "as-of read requires non-empty id and at".to_string(),
        ));
    }
    Ok(())
}

/// 别名名值校验（两后端共用——link/resolve 共用口径）：
/// 归一后非空白（空别名无解析意义；[`normalize_entity_name`] 不动空白，
/// trim 判空与 [`ensure_entity_input`] 的 name 面同口径）。
pub(crate) fn ensure_alias_name(alias: &str) -> Result<(), CoreError> {
    if alias.trim().is_empty() {
        return Err(CoreError::Invalid(
            "entity alias must not be empty (after normalization)".to_string(),
        ));
    }
    Ok(())
}

/// `link_entity_alias` 写入入参校验（两后端共用——
/// [`ensure_entity_input`] 惯例）：canonical_id / alias（归一后）/ source
/// 均非空白 + scope 非空白（[`ensure_scope_input`]）。source 是写者标记
/// （provenance-on-every-mapping 惯例——v1 唯一写者 dream.entity；空白
/// 无溯源意义）。
pub(crate) fn ensure_alias_input(
    canonical_id: &str,
    alias: &str,
    scope: &str,
    source: &str,
) -> Result<(), CoreError> {
    ensure_scope_input(scope)?;
    ensure_alias_name(alias)?;
    if canonical_id.trim().is_empty() {
        return Err(CoreError::Invalid(
            "canonical entity id must not be empty".to_string(),
        ));
    }
    if source.trim().is_empty() {
        return Err(CoreError::Invalid(
            "alias source must not be empty".to_string(),
        ));
    }
    Ok(())
}

/// `insert_relation` 写入入参校验（两后端共用——[`ensure_edge_input`]
/// 先例）：无自环（src == dst 的自指三元组是抽取伪影，拒绝）、predicate
/// 非空白（空谓词的三元组无语义）。
pub(crate) fn ensure_relation_input(
    src_id: &str,
    dst_id: &str,
    predicate: &str,
) -> Result<(), CoreError> {
    if src_id == dst_id {
        return Err(CoreError::Invalid(format!(
            "relation self-loop on entity {src_id} 拒绝（三元组两端须为不同实体）"
        )));
    }
    if predicate.trim().is_empty() {
        return Err(CoreError::Invalid(
            "relation predicate must not be empty".to_string(),
        ));
    }
    Ok(())
}

/// 关系三方 scope 一致性校验（租户口径——[`ensure_edge_scopes`]
/// 的两端实体 + 溯源记忆扩展）：`entity_scope_of` / `memory_scope_of`
/// 为调用方在**同一事务/连接**上预取的 id → scope 查询闭包；任一方不在
/// 场 → 明确报错（悬空关系/悬空溯源拒绝——防绕过 scope 纪律写暗数据）；
/// 任一方 scope 与关系声明的 `scope` 不一致 → 拒绝，**错误文案含两侧
/// scope 值**（租户口径）。
pub(crate) fn ensure_relation_scopes(
    src_id: &str,
    dst_id: &str,
    source_memory_id: &str,
    scope: &str,
    entity_scope_of: impl Fn(&str) -> Option<String>,
    memory_scope_of: impl Fn(&str) -> Option<String>,
) -> Result<(), CoreError> {
    for (side, id) in [("src", src_id), ("dst", dst_id)] {
        let es = entity_scope_of(id).ok_or_else(|| {
            CoreError::Invalid(format!(
                "relation {side} 实体 {id} 不存在（关系两端须为在场实体，拒绝悬空关系）"
            ))
        })?;
        if es != scope {
            return Err(CoreError::Invalid(format!(
                "relation ({src_id} → {dst_id}) 跨 scope 拒绝：{side} 实体 scope 不一致\
                 （{scope} vs {es}，租户口径）"
            )));
        }
    }
    let ms = memory_scope_of(source_memory_id).ok_or_else(|| {
        CoreError::Invalid(format!(
            "relation 溯源记忆 {source_memory_id} 不存在（关系须溯源到在场记忆）"
        ))
    })?;
    if ms != scope {
        return Err(CoreError::Invalid(format!(
            "relation ({src_id} → {dst_id}) 溯源跨 scope 拒绝：\
             source_memory scope 不一致（{scope} vs {ms}，租户口径）"
        )));
    }
    Ok(())
}

// ---- handoffs 交接单共用校验（两后端同口径） ----

/// 机器/代理身份的"视为相同"判定（同工作位判定原语）：两侧相等 →
/// 相同；任一侧 `None`（未声明）→ 视为相同（放行判定从严只能靠两侧
/// **同时在场且不等**才能证明"确实换了工作位"）。
pub(crate) fn handoff_identity_eq(a: &Option<String>, b: &Option<String>) -> bool {
    match (a, b) {
        (Some(x), Some(y)) => x == y,
        _ => true,
    }
}

/// username 形态白名单（redirect 面）：`^[a-z0-9][a-z0-9_-]{0,31}$`
/// ——小写字母/数字开头，可含连字符与下划线，至多 32 字符。与 serve
/// `auth::valid_username` 逐字同口径（依赖方向 serve → core，core 不能
/// 反向引用，故此处收口 DAO 面校验的副本；serve 面另有同形测试矩阵）。
pub(crate) fn valid_username_shape(u: &str) -> bool {
    let mut chars = u.chars();
    match chars.next() {
        Some(c) if c.is_ascii_lowercase() || c.is_ascii_digit() => {}
        _ => return false,
    }
    let mut len = 1usize;
    for c in chars {
        if !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_') {
            return false;
        }
        len += 1;
        if len > 32 {
            return false;
        }
    }
    true
}

/// `create_handoff` 写入入参校验（两后端共用等价口径）。同函数内
/// 收口（全部 [`CoreError::Invalid`]）：
/// - from/to 身份非空（serve 鉴权面填装，防御直连的空身份行）；
/// - **同工作位拒绝**：`from_user == to_user` 且 machine/agent 均未
///   "明确换新"（[`handoff_identity_eq`]）——同人跨机/跨代理才可交接；
/// - `note` 须为对象且四键齐（state/decisions/next_steps/pitfalls；
///   键值形态不校验——空串合法，交由 serve 产出面把关）；
/// - `session_refs` 须为数组，每项 machine/session_id 非空白字符串
///   （放行查询的命中键）；空数组合法（无会话授权的纯交接）；
/// - `docs` 须为数组，每项 name 非空白字符串（path/content 可缺省）；
///   空数组合法。
pub(crate) fn ensure_handoff_input(h: &NewHandoff) -> Result<(), CoreError> {
    if h.from_user.trim().is_empty() {
        return Err(CoreError::Invalid(
            "handoff from_user must not be empty".to_string(),
        ));
    }
    if h.to_user.trim().is_empty() {
        return Err(CoreError::Invalid(
            "handoff to_user must not be empty".to_string(),
        ));
    }
    if h.from_user == h.to_user
        && handoff_identity_eq(&h.from_machine, &h.to_machine)
        && handoff_identity_eq(&h.from_agent, &h.to_agent)
    {
        return Err(CoreError::Invalid(format!(
            "handoff 同工作位拒绝：from/to 均为 {:?} 且 machine/agent 未明确换新\
             （跨用户或同人跨机/跨代理才可交接）",
            h.from_user
        )));
    }
    if !h.note.is_object() {
        return Err(CoreError::Invalid(
            "handoff note 须为对象（{state, decisions, next_steps, pitfalls} 四键齐）".to_string(),
        ));
    }
    for key in ["state", "decisions", "next_steps", "pitfalls"] {
        if h.note.get(key).is_none() {
            return Err(CoreError::Invalid(format!(
                "handoff note 缺键 {key:?}（四键 state/decisions/next_steps/pitfalls 须齐）"
            )));
        }
    }
    let refs = h.session_refs.as_array().ok_or_else(|| {
        CoreError::Invalid("handoff session_refs 须为数组（[{machine, session_id}]）".to_string())
    })?;
    for (i, r) in refs.iter().enumerate() {
        let machine = r.get("machine").and_then(serde_json::Value::as_str);
        let session_id = r.get("session_id").and_then(serde_json::Value::as_str);
        if machine.map(str::trim).unwrap_or("").is_empty() {
            return Err(CoreError::Invalid(format!(
                "handoff session_refs[{i}] machine 须为非空白字符串"
            )));
        }
        if session_id.map(str::trim).unwrap_or("").is_empty() {
            return Err(CoreError::Invalid(format!(
                "handoff session_refs[{i}] session_id 须为非空白字符串"
            )));
        }
    }
    let docs = h.docs.as_array().ok_or_else(|| {
        CoreError::Invalid("handoff docs 须为数组（[{name, path?, content}]）".to_string())
    })?;
    for (i, d) in docs.iter().enumerate() {
        let name = d.get("name").and_then(serde_json::Value::as_str);
        if name.map(str::trim).unwrap_or("").is_empty() {
            return Err(CoreError::Invalid(format!(
                "handoff docs[{i}] name 须为非空白字符串（path/content 可缺省）"
            )));
        }
    }
    Ok(())
}

/// `insert_conflict` 写入入参校验（两后端共用）：owner / left_id
/// 非空白（owner 是队列 owner 门的键；left_id
/// 是裁决对象或矛盾对侧，空串行无意义）；right_id 显式空串/纯空白拒收
/// （`Some("")` 与 `None` 不同义：None = 单侧
/// 形态，空串是无意义行）；双侧形态时 right_id 不得与 left_id 相同
/// （自指矛盾对是写入面伪影）。kind 为枚举类型，编译期即锁定两源取值，
/// 无须运行时校验。
pub(crate) fn ensure_conflict_input(c: &NewConflict) -> Result<(), CoreError> {
    if c.owner.trim().is_empty() {
        return Err(CoreError::Invalid(
            "conflict owner must not be empty".to_string(),
        ));
    }
    if c.left_id.trim().is_empty() {
        return Err(CoreError::Invalid(
            "conflict left_id must not be empty".to_string(),
        ));
    }
    if c.right_id.as_deref().is_some_and(|s| s.trim().is_empty()) {
        return Err(CoreError::Invalid(
            "conflict right_id must not be empty; use null for the single-sided form".to_string(),
        ));
    }
    if c.right_id.as_deref() == Some(c.left_id.as_str()) {
        return Err(CoreError::Invalid(format!(
            "conflict 矛盾对自指拒绝：left/right 均为 {:?}",
            c.left_id
        )));
    }
    Ok(())
}
