//! backend 契约本体：StoreBackend trait（方法签名按方法族分档，注释随体）。

use super::*;

/// 回滚的产物：回滚之后的那一行 + 事务内读到的回滚前那一行（前像）+ 这一行有没有向量行。
#[derive(Debug, Clone, PartialEq)]
pub struct RolledBack {
    pub memory: Memory,
    pub previous: Memory,
    /// 回滚事务内一条主键查询：这一行有没有向量行。服务层据此判「纯状态回退不重嵌」——
    /// 跳过的前提是向量仍对得上内容，没有向量行的回退没有向量可「对得上」，得照旧重嵌
    /// （否则这一行在向量检索里不可见、`backfill_secs = 0` 的部署永远不会补）。向量不随
    /// 回滚变，读在事务里哪一步都一样。
    pub has_vector: bool,
}

/// 恢复转移的产物：恢复之后的那一行 + 事务内读到并快照的归档行（前像）+ 这一行有没有向量行
/// （与 [`RolledBack`] 同形——服务层据此判「不重嵌 / 补向量」）。
#[derive(Debug, Clone, PartialEq)]
pub struct Restored {
    pub memory: Memory,
    pub previous: Memory,
    /// 恢复事务内一条主键查询：这一行有没有向量行。恢复不动内容，有向量行就不重嵌；没有向量行的
    /// 重嵌一次补上（否则这一行在向量检索里不可见、`backfill_secs = 0` 的部署永远不会补）。
    pub has_vector: bool,
}

/// 向量写入的维度与库内固定维度不符（dims 在开库 / 连接时定死）。做成类型是为了让回填
/// 在 anyhow 链上 `downcast_ref` 认出它——不挑内容的系统性失败，本轮试到它就不再往下试。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VectorDimMismatch {
    pub dim: usize,
    pub store_dims: usize,
}

impl std::fmt::Display for VectorDimMismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "vector dim {} != store dims {} (dims fixed at open)",
            self.dim, self.store_dims
        )
    }
}

impl std::error::Error for VectorDimMismatch {}

/// 存储后端（SQLite 内置缺省 / PG 团队部署约定）。
///
/// 语义约定随方法逐字保留自 SQLite 版：ID 小写 ULID；时间戳 RFC3339 UTC
/// 字符串；`update_memory` / `set_status` 携 archived 条件守卫（TOCTOU
/// 收口，拒写连同版本快照同事务回滚）且快照随写在同一事务落版本链；
/// `list_memories` 按 `modified_at DESC, id ASC` 确定性排序。
#[async_trait::async_trait]
pub trait StoreBackend: Send + Sync {
    /// 新增记忆（先校验），生成 ULID id 与 created_at/modified_at；last_accessed_at 置 NULL。
    async fn add_memory(&self, m: &NewMemory) -> anyhow::Result<Memory>;

    /// 按 id 读取记忆；命中时顺带刷新 last_accessed_at（返回值含刷新后的时间）。
    async fn get_memory(&self, id: &str) -> anyhow::Result<Option<Memory>>;

    /// 按 id 原样读取（**不触** `last_accessed_at` 刷新——无副作用）：
    /// 授权检查等"只为拿 scope/判存在"的只读探查走本口
    /// （REST set_status/rollback/versions 的预取不得污染 recency 信号——
    /// `set_status 不触 last_accessed_at` 是检索加权的既有不变量）。
    async fn get_memory_quiet(&self, id: &str) -> anyhow::Result<Option<Memory>>;

    /// as-of 历史读：T 时刻的行形态（链上快照按 at 定界
    /// 直取，不重放）。定界（快照 N 恒为第 N 次变更前状态，rollback 追加
    /// 不改旧序）：`at >= 末条快照 at` → 当前行（quiet——不触
    /// `last_accessed_at`）；否则第一条 `at > T` 的快照（严格大于：
    /// T == at(vK) → v_{K+1} 形态；T < at(v1) → v1 初态），以快照 at 为
    /// 权威序。返回二元组：快照命中 → `Some((Memory, Some(version_no)))`
    /// （version_no 供 REST 面 as_of_version 键）；当前行 →
    /// `Some((Memory, None))`；未知 id → `None`。盲区：last_accessed_at
    /// 排除出语义（快照偶然值如实带回）。
    async fn get_memory_as_of(
        &self,
        id: &str,
        at: &str,
    ) -> anyhow::Result<Option<(Memory, Option<i64>)>>;

    /// 批量回写 `last_accessed_at = now`（检索命中路径的异步回写，
    /// `UPDATE ... WHERE id IN`；单条读取的刷新仍由 [`StoreBackend::get_memory`]
    /// 承担，两写同值幂等）。空切片空转；未命中 id 静默忽略（不构成错误）。
    async fn touch_accessed(&self, ids: &[String]) -> anyhow::Result<()>;

    /// 整体更新：同一事务内先把旧行快照写入 memory_versions（version_no 递增），
    /// 再改写全部内容字段；archived 守卫下沉 UPDATE 的 WHERE 原子判定。
    async fn update_memory(
        &self,
        id: &str,
        m: &NewMemory,
        actor: &str,
        reason: &str,
    ) -> anyhow::Result<Memory>;

    /// 仅改状态：同样先落旧行快照，再改 status 与 modified_at（archived
    /// 守卫同 update_memory 下沉 WHERE）。`expected_scope` 是鉴权前置条件
    /// （批 N 四级遗留的收口）：调用方判权时读到的 scope，快照（行锁内）
    /// 之后比对、不符 `Stale` 且零写——`None` = 不比对（内部系统调用）。
    async fn set_status(
        &self,
        id: &str,
        status: MemoryStatus,
        actor: &str,
        reason: &str,
        expected_scope: Option<&str>,
    ) -> anyhow::Result<Memory>;

    /// 列表查询：`ORDER BY modified_at DESC, id ASC`，limit/offset 走 SQL
    /// 分页窗口；三个过滤参数为 None 时不参与过滤。`type_`/`scope`
    /// 为**列表形**（诚实 IN 语义：字段内 OR / 跨字段
    /// AND；scope 每段独立星语法）——单值 `&[x]` 与旧单值同语义（零漂移）。
    /// `not_type`/`not_scope` 布尔 NOT 排除下推（`type NOT IN` /
    /// scope 段列表 OR 的否定外裹 `NOT (…)`）——`NOT (匹配任一排除值)`，
    /// 与正面过滤跨字段 AND；None/空列表 = 不排除（否定空集恒真，
    /// 与正面空列表恒假互为镜像）。
    #[allow(clippy::too_many_arguments)]
    async fn list_memories(
        &self,
        type_: Option<&[MemoryType]>,
        status: Option<&MemoryStatus>,
        scope: Option<&[String]>,
        not_type: Option<&[MemoryType]>,
        not_scope: Option<&[String]>,
        limit: u32,
        offset: u32,
    ) -> anyhow::Result<Vec<Memory>>;

    /// 时间区间列表：既有过滤栈（type/
    /// status/scope 前缀/view 行级 ACL）与 `COALESCE(occurred_at, created_at)` **闭区间**
    /// （[`TimeRange`]，归一 UTC 定宽形态）的 AND 组合——时间谓词同下推
    /// 进 SQL WHERE（SQLite TEXT 字典序 = 时间序；PG TIMESTAMPTZ 绑
    /// `DateTime<Utc>` 原生时刻比较），分页窗口在全部谓词过滤后的行集上
    /// 取（分页精确）。`view`/`range` 为 None 时对应谓词不参与——两参均
    /// None 时与 [`Self::list_memories`] 同语义（零漂移）。
    /// 14 参（含 self）为既有过滤栈 + NOT 排除（`not_type`/
    /// `not_scope` 同栈 AND 组合下推，语义见 [`Self::list_memories`] 注记）
    /// + `tags` 多值过滤（列表内 OR 行 `tags` 数组任一命中，精确等值；
    /// 经双方言 IR `json` 遍历 + IN 下推进 SQL WHERE——M99 REST
    /// `tags=` 面）+ view + range + TTL 全参数化 + 排序键（M113/R7-I③
    /// `?order=` 面——[`MemoryOrder`] 白名单闭集，SQL 片段硬编码）的
    /// 诚实形态，聚参 struct 反而模糊调用点（allow 有意）。exclude_expired：
    /// true = 滤 `expires_at` 过期行（SQL 下推，分页窗口在过滤后行集上取）；
    /// 缺省调用面（dream/watch/gen 全量拉取）传 `MemoryOrder::ModifiedAtDesc`
    /// 零漂移——仅 REST 列表端点经查询参数显式传其他序。pinned：置顶等值
    /// 过滤（None = 不过滤），与 status 同栈下推。
    #[allow(clippy::too_many_arguments)]
    async fn list_memories_ranged(
        &self,
        type_: Option<&[MemoryType]>,
        status: Option<&MemoryStatus>,
        scope: Option<&[String]>,
        not_type: Option<&[MemoryType]>,
        not_scope: Option<&[String]>,
        tags: Option<&[String]>,
        view: Option<&ScopeView>,
        range: Option<&TimeRange>,
        exclude_expired: bool,
        pinned: Option<bool>,
        order: MemoryOrder,
        limit: u32,
        offset: u32,
    ) -> anyhow::Result<Vec<Memory>>;

    /// 同 [`Self::list_memories_ranged`] 过滤栈的行数计数（M113/R7-I②
    /// REST 列表 `X-Total-Count` 面）：同 WHERE 下推（双方言 IR 单源），
    /// `SELECT COUNT(*)`——分页窗口元数据（业界分页 total 标准）。
    /// 无 limit/offset/order 参数（计数与排序/窗口正交）。`source` 前缀
    /// 谓词与 [`Self::list_memories_by_source`] 同栈（source 窄路径 total
    /// 复用本方法，免增第五契约方法）。
    #[allow(clippy::too_many_arguments)]
    async fn count_memories_ranged(
        &self,
        type_: Option<&[MemoryType]>,
        status: Option<&MemoryStatus>,
        scope: Option<&[String]>,
        not_type: Option<&[MemoryType]>,
        not_scope: Option<&[String]>,
        tags: Option<&[String]>,
        view: Option<&ScopeView>,
        range: Option<&TimeRange>,
        exclude_expired: bool,
        pinned: Option<bool>,
        source: Option<&str>,
    ) -> anyhow::Result<u64>;

    /// 用户可见 scope 的去重清单（M113/R7-I① REST 列表 scope 筛选
    /// facet 面——业界 filter dropdown 从可见数据取 facet）：同
    /// [`Self::list_memories_ranged`] 的 view 行级可见谓词下推，
    /// `SELECT DISTINCT scope` 按字典序升序截 `limit` 行（防病态
    /// 多 scope 面撑爆下拉）。`view` 为 None = 全可见（超管/无鉴权）。
    async fn distinct_scopes(
        &self,
        view: Option<&ScopeView>,
        limit: u32,
    ) -> anyhow::Result<Vec<String>>;

    /// 版本链（version_no, actor, reason, at），按 version_no 升序；
    /// 该记忆尚无快照时返回空（不报 NotFound）。
    async fn list_versions(&self, id: &str) -> anyhow::Result<Vec<VersionRow>>;

    /// 库内是否存在带 TTL 的记忆行——检索面 TTL 过滤门：
    /// pure BM25 降级路仅在 `true` 时才付全量候选元数据加载的成本（无
    /// TTL 世界回到零额外加载，行为零漂移）。EXISTS 谓词走 v21 部分索引
    /// `idx_memories_ttl`（O(1)；两后端同形谓词）。
    async fn has_ttl_memories(&self) -> anyhow::Result<bool>;

    // ---- prospective memory 四原语（双后端等价） ----

    /// 到期候选批：`trigger_at <= now AND fired_at IS
    /// NULL AND status = 'active'`（治理门：REST 写入落 pending 待人审，
    /// 审过翻 active 才进扫描面），`ORDER BY trigger_at, id`（最老先触发
    /// ——ULID 作并列次序键），至多 `batch` 条（防长事务，与调度面
    /// MEMORY_DUE_BATCH 配对）。`now` 为 RFC3339（[`parse_due_now`] 归一：
    /// sqlite TEXT 字典序 / PG TIMESTAMPTZ 原生比较）。谓词走 v24/v25
    /// 部分索引 `idx_memories_due`。
    async fn list_due_triggers(&self, now: &str, batch: u32) -> anyhow::Result<Vec<Memory>>;

    /// fire 单事务：逐 id 条件置 `fired_at = now`
    /// （`trigger_at IS NOT NULL AND fired_at IS NULL` 才命中——一次性
    /// 去重键；未知 id 静默跳过不计）+ 同事务 INSERT events（kind =
    /// [`EVENT_MEMORY_DUE`]，actor = `"prospective"`，payload
    /// `{memory_id, body, trigger_at, scope}`——webhook/listen 消费面要
    /// body 呈现）。返回 fire 的行数；行本体不动（不删除、不降级、检索
    /// 面照常）。**不进版本链**（与 [`Self::set_status`] 的关键差异：
    /// fire 不改内容字段不改 status——trigger 生命周期不是内容状态机，
    /// 版本链只锁内容/状态变更；快照面触发位不随 rollback 还原，与 TTL
    /// 位同口径）；不刷 modified_at（fire 不是编辑）。
    async fn fire_due_triggers(&self, ids: &[String], now: &str) -> anyhow::Result<u64>;

    /// ack 消费确认：`trigger_at`/`fired_at` 双置
    /// NULL（行保留——普通记忆化，可检索，不再提醒；`lingtai due` 的
    /// 查询条件天然排除）、刷新 modified_at（生命周期终结是可观察变更），
    /// 同事务 INSERT events（kind = [`EVENT_MEMORY_ACK`]，payload
    /// `{memory_id}`——due→ack 成对可查）。**事件 actor = `actor` 入参**
    /// （ack 是人机消费确认——REST `human:<user>` / MCP 会话
    /// 用户名或 `"agent"`；fire 的 actor 恒 [`PROSPECTIVE_ACTOR`] 系统
    /// 常量，两口径分流）。幂等：无 trigger 行 no-op 返回 0（重复 ack/
    /// 迟到 ack 都安全，不报错；**未知 id 同样静默 0**——行在场的区分
    /// 由调用面预取收口，REST 路由 404 / MCP backend Invalid not found）。
    /// 同 fire 不进版本链。
    async fn ack_trigger(&self, id: &str, actor: &str) -> anyhow::Result<u64>;

    /// stats prospective 两键：`(pending, fired_24h)`
    /// ——pending = 挂账未触发（`trigger_at IS NOT NULL AND fired_at IS
    /// NULL`，**无状态门**：pending 行也计——「配了没反应」排障面，
    /// 与 [`Self::list_due_triggers`] 的 active 门语义不同）；fired_24h
    /// = 24h 窗口内已触发未 ack（`fired_at > now - 24h AND trigger_at IS
    /// NOT NULL`——已 ack 行天然排除）。单语句两标量子查询，两后端同形。
    async fn prospective_stats(&self, now: &str) -> anyhow::Result<(u64, u64)>;

    /// 到期目录批（**消费面**——与 [`Self::
    /// list_due_triggers`] 的扫描面相对）：已触发未 ack 的行——
    /// `fired_at IS NOT NULL AND trigger_at IS NOT NULL`（ack 双置 NULL
    /// 天然出局）× 窗口内（`fired_at > now - window_secs`，调用方承担
    /// 缺省语义——调用面缺省传 DUE_WINDOW_UNBOUNDED，即不限）。
    /// `ORDER BY fired_at ASC, id ASC`（最老先呈现——待办队列语义，
    /// 扫描侧「最老先触发」同构；ULID 作并列次序键），至多 `limit` 条
    /// （调用方恒传 [`DUE_CATALOG_LIMIT`]）。**无状态门**（fired 行由
    /// 扫描侧 active 门产出，fire 后行状态变更是治理
    /// 面非本谓词面）。`scope` 段语法（尾星前缀，与
    /// [`Self::list_memories_ranged`] 同口径）由本谓词下推 SQL；None =
    /// 无过滤全库（可见性执法在调用面：serve reader 门/行级视图）。
    /// `now` 为 RFC3339（[`parse_due_now`] 归一：sqlite TEXT 字典序 /
    /// PG TIMESTAMPTZ 原生比较）。
    async fn list_fired_triggers(
        &self,
        now: &str,
        window_secs: u64,
        scope: Option<&str>,
        limit: u32,
    ) -> anyhow::Result<Vec<Memory>>;

    /// by ids 批量取记忆行（图谱面节点元数据、实体页溯源与列表提案标注
    /// 共用：单查询防 N+1；按 id 升序确定性返回；不在场的 id 静默
    /// 缺席——调用方按 fail-closed 口径处理缺席端点）。空集不触库返回
    /// 空（零漂移口径）。
    async fn memories_by_ids(&self, ids: &[String]) -> anyhow::Result<Vec<Memory>>;

    /// by ids 批量取实体行（[`crate::Lingtai::
    /// entity_neighborhood`] 装配消 `entities_for` 全表实体加载）：scope
    /// 过滤 + id 精取，单查询防 N+1（IN 列表构造同 [`Self::memories_by_ids`]）；
    /// 按 id 升序确定性返回；不在场的 id 静默缺席（他 scope 同
    /// id 亦缺席——查询过滤口径）；空集不触库返回空（与
    /// [`Self::memories_by_ids`] / [`Self::entities_for`] 空集口径一致）。
    async fn entities_by_ids(&self, scope: &str, ids: &[&str]) -> anyhow::Result<Vec<Entity>>;

    /// 回滚到指定版本：同一事务内快照旧行、整体覆盖并落 `memories.rolled_back`（事件写
    /// 不进去则回滚失败）。期望值过期 → Stale、已应用的提案行要离开归档态 →
    /// IllegalTransition，都在行锁之后判；版本不存在 → NotFound。返回 [`RolledBack`]：
    /// `memory` 是回滚之后的那一行，`previous` 是事务内读到的回滚前那一行（就是快照进
    /// 版本链的那一份），`has_vector` 是这一行有没有向量行（事务内一条主键查询）。深语义见
    /// docs/architecture.md。
    async fn rollback_memory(
        &self,
        id: &str,
        version_no: i64,
        actor: &str,
        expected_latest_version: Option<i64>,
    ) -> anyhow::Result<RolledBack>;

    /// 归档行的恢复转移：同一事务内快照归档行、只翻状态位（目标 = 链上最新一条非归档快照的状态，没有则 active）并落
    /// `memories.restored`（事件写不进去则恢复失败）。行不在 → NotFound；非 archived 行与已应用的提案行 → IllegalTransition；
    /// 期望值过期 → Stale——都在行锁之后判。返回 [`Restored`]：恢复后的行、事务内读到并快照的归档行、有没有向量行。
    async fn restore_archived(
        &self,
        id: &str,
        actor: &str,
        expected_latest_version: Option<i64>,
    ) -> anyhow::Result<Restored>;

    /// edit 提案：对 active 目标行单事务校验链——读
    /// 目标（缺失 → NotFound）→ 非 active 拒（IllegalTransition）/ 提案行
    /// 拒（Invalid）→ 合并 patch 成提案内容（未传字段继承目标）→ validate
    /// → 单开提案互斥（同目标已存在 pending 的 edit/deprecate 提案 →
    /// Invalid）→ 插入 pending 提案行（sources 恰一根 `lt:edit:<target>`
    /// 指针）。目标行零改动；返回提案行。
    async fn propose_memory_edit(
        &self,
        target_id: &str,
        patch: &ProposalPatch,
    ) -> anyhow::Result<Memory>;

    /// deprecate 提案：同 [`Self::propose_memory_edit`]
    /// 的事务与校验/互斥语义；提案行 type=feedback、title 合成
    /// `deprecation proposal: <label>`、body=reason、
    /// sources=[`lt:deprecate:<target>`]。返回提案行。
    async fn propose_memory_deprecation(
        &self,
        target_id: &str,
        reason: &str,
    ) -> anyhow::Result<Memory>;

    /// 批准提案：单事务改写目标并归档提案行，返回**更新后的目标行**；拒绝
    /// 形态（IllegalTransition / NotFound / Stale）与事务序见
    /// docs/architecture.md §8.2。`expected_proposal_version` = 调用方声明的
    /// 提案行链上最新快照号（审核时看到的内容版本）：PG 在提案行的行锁之内
    /// 比对，不符 → Stale、什么都不写；负数 → Invalid；`None` 不比对。
    async fn apply_memory_proposal(
        &self,
        proposal_id: &str,
        actor: &str,
        reason: &str,
        expected_target_pinned: Option<bool>,
        expected_proposal_version: Option<i64>,
    ) -> anyhow::Result<Memory>;

    /// transcript upsert 三态唯一形
    /// 态：写路径按 `(owner, machine, session_id)` 先删后插（同一事务，
    /// upsert 键含 owner——owner 随 [`NewTranscript`] 携带，未鉴权 /
    /// 单 token 部署恒 `"default"`）：同 owner 同会话多次上传全量只留
    /// 最新一行，且每次生成新 ULID；返回新记录 + 被替换旧记录与替换判定
    /// （[`ReplaceKind::classify`]，纯字节）——捕获路径据此在 Rewrite 时
    /// 执行软失效联动（[`crate::Lingtai::invalidate_transcript_memories`]）。
    /// `at = Some(RFC3339)` 时以事件时间落库（自举回填路径——
    /// transcripts.at 是 `lt:t:` 指针日期面与检索时间上下文的事实
    /// 源，回填用墙钟会污染整条时间线），`None` 时服务端墙钟。
    async fn upsert_transcript_tristate_timed(
        &self,
        t: &NewTranscript,
        at: Option<&str>,
    ) -> anyhow::Result<TranscriptUpsert>;

    /// 按 id 读取转录记录。
    async fn get_transcript(&self, id: &str) -> anyhow::Result<Option<TranscriptRecord>>;

    /// by ids 批量取 transcripts 段行
    /// （[`crate::Lingtai::transcript_search`] 命中回填的薄查询）：
    /// 动态 IN 集合成员判定，按 id 升序确定性返回
    /// （[`Self::memories_by_ids`] 同口径）；不在场的 id 静默缺席
    /// （调用方按不外浮处理）；空集不触库返回空。
    ///
    /// **单行 decode 容错**：行转换 Err（含占位段行
    /// machine/session_id NULL 形态——[`TranscriptRecord`] 的非 Option
    /// 读面）只 `warn` + 跳过该行，不炸整个检索；查询级失败原样上抛。
    async fn get_transcripts_by_ids(&self, ids: &[String])
    -> anyhow::Result<Vec<TranscriptRecord>>;

    /// 段邻查：`seg_session_id` 形如
    /// `{key}-w{nnn}`（ingest 切段公共层窗编号后缀，解析走
    /// [`parse_segment_session_id`]），返回**与主段同 owner+machine+key** 的
    /// `w ∈ [nnn-adjacent, nnn+adjacent]` 各段（不含自身），按 w 数值
    /// 升序（`-w9` < `-w10`——字典序不保数值序，排序在解析后数值域）。
    /// `adjacent = 0` / 形态不符（末位 `-w` 分量非纯数字 / 无分量——
    /// 非 ingest 段落不参与邻扩）→ 空 Vec 不触库。
    ///
    /// **owner+machine 锚定形参**：仅凭
    /// `seg_session_id` 自 `session_id` 等值反查
    /// `(owner, machine)`——跨 owner 同 session_id 碰撞时字典序首组的
    /// **他用户段**会随附进检索方上下文（身份钳制底线的泄漏路径，
    /// 回归测试 `adjacent_segments_owner_scoped_under_session_id_
    /// collision` 锁死）。`owner`/`machine` 由调用方从主段
    /// [`TranscriptRecord`] 透传（[`crate::Lingtai::transcript_search`]
    /// 组装点持 `by_id` 行集），SQL 侧 `owner = ? AND machine = ?`
    /// 等值下推（键唯一索引 `(owner, machine, session_id)` 前缀可用）
    /// ——锚定与返回段都限定主段身份，碰撞组不混出。前缀收窄
    /// （`session_id LIKE '{key}-w%'`——[`escape_like`] 按字面；两后端
    /// LIKE 大小写宽容差异不外溢：key 精确等值与 w 窗在 Rust 侧收口）。
    /// tombstone 行（`purged_at` 非空——content 已置空无信息量）缺席
    /// （读面默认口径，[`Self::list_transcripts`] 一致）；untrusted 行
    /// 照常（隔离的是提炼不是删除，读面照常）。单行 decode 容错
    /// （warn + 跳过，[`Self::get_transcripts_by_ids`] 控制器裁定
    /// 同款）。
    async fn transcript_neighbors(
        &self,
        seg_session_id: &str,
        owner: &str,
        machine: &str,
        adjacent: usize,
    ) -> anyhow::Result<Vec<TranscriptRecord>>;

    /// 按 `(owner, machine, session_id)` 取该 owner 会话最新行（owner 范围
    /// 唯一索引保证至多一行；查无会话 → `None`）——指针解析的底座：
    /// 行内容哈希 == 指针 hash16 才算原文在场，不等由调用方如实交代。
    async fn latest_transcript_for(
        &self,
        owner: &str,
        machine: &str,
        session_id: &str,
    ) -> anyhow::Result<Option<TranscriptRecord>>;

    /// 水位之后未处理的转录，按 id（ULID 字典序 = 时间序）升序、至多
    /// `limit` 条；`after_id` 为 None 时从头扫。**全局
    /// 扫描跨 owner**——owner 过滤在 dream 侧（encode 逐 owner 处理），
    /// 本口签名不动（避免 backend 面膨胀）。**untrusted 行
    /// 按 `include_untrusted` 分流**——encode 门传 `false`（`untrusted = 0`
    /// / `NOT untrusted` SQL 下推，不可信会话不进提炼，隔离在源头）；导出
    /// 逃生舱两口传 `true`（全量扫表语义——untrusted
    /// 隔离的是提炼不是删除，export_transcripts/UI with_t0 与 GDPR 面同口径
    /// 含 untrusted 行）。排除后空窗 = 水位不动（encode_owner 两推进分支
    /// 都不触发）。
    async fn unprocessed_transcripts(
        &self,
        after_id: Option<&str>,
        limit: u32,
        include_untrusted: bool,
    ) -> anyhow::Result<Vec<TranscriptRecord>>;

    /// transcripts 表的 DISTINCT owner 集，按 owner 字典序
    /// 升序（**各自字典序**——两后端 collation 差异可使非 ASCII owner 集
    /// 不同序，仅影响 encode 逐 owner 事件先后（`/api/stats` encode 段取
    /// 最新一条的归属可观察面），无正确性影响）——dream 编码级逐 owner
    /// 扫描的驱动面（owners 集 = 有转录行的捕获者）。空表 → 空集（调用
    /// 方单次 warn 后空转）。
    async fn transcript_owners(&self) -> anyhow::Result<Vec<String>>;

    /// 保留期过期清理
    /// （tombstone 化，非物理删）：单事务批量把过期行 `content` 置空 +
    /// `purged_at` 落清理时刻，行与元数据留驻（`lt:t:` 行 id 指针消费面
    /// 回「已过期」占位而非断链 404），返回本轮实际 tombstone 化的行
    /// **id 集**（保留清理的索引联动消费面——段向量行/段索引文档须按
    /// id 同步清理，[`crate::Lingtai::deindex_transcript`]）。两档豁免
    /// 内嵌候选谓词：
    /// - **被引用豁免**：存在 `status='active'` 且 `sources` 含
    ///   指向该行的 `lt:t:` 行 id 指针、且引用行落在转录属主自己的库
    ///   （`scope_of_owner(t.owner, default_user)` 或其三段子 scope）→
    ///   跳过（非 active 引用、他人库 / 非 personal scope 的引用不豁免）；
    /// - **dream 水位豁免**：行 id > 该 owner 行水位
    ///   `enc:o:<owner>`（或无水位）→ 未提炼，跳过。
    /// 候选序 `at ASC, id ASC`（最老先清）至多 `batch` 条/轮；单语句
    /// `UPDATE ... RETURNING id` 原子产出（两后端同形）；幂等：tombstone
    /// 行不再入候选，重跑恒空集。`retention_days` 由调用方钳正（serve
    /// 配置面缺省 30，硬默认）。
    async fn purge_expired_transcripts_ids(
        &self,
        retention_days: u32,
        batch: u32,
        now_rfc3339: &str,
        default_user: &str,
    ) -> anyhow::Result<Vec<String>>;

    /// 首轮存量预警计数：与
    /// [`Self::purge_expired_transcripts_ids`] 同候选谓词的 COUNT（同豁免
    /// 口径，含属主绑定——预警只报真会被清的量），供 serve 启动日志打
    /// 「将清 N 条存量」。
    async fn count_expired_transcripts(
        &self,
        retention_days: u32,
        now_rfc3339: &str,
        default_user: &str,
    ) -> anyhow::Result<u64>;

    /// 按 `(owner, machine, session_id)` 精确 tombstone：
    /// 命中行 `content` 置空 + `purged_at` 落 `now_rfc3339`，行与元数据留驻
    /// ——**tombstone 语义与 [`Self::purge_expired_transcripts_ids`] 同源复用**
    /// （content 清空、`lt:t:` 指针消费面回占位、include_purged
    /// 治理面可见）。差异面（目标是调用方
    /// 显式给出的会话键非保留期候选，故 **保留期清理的两档豁免（被引用/
    /// 未提炼）不适用**——docs 摄取孤儿清理的触发是事实源消失（源文件已删，原文
    /// 客观不存在，tombstone 是诚实记录；派生记忆不动由调用方语义保证）。
    /// 仅触达 `purged_at IS NULL` 行（幂等：已 tombstone 行不重写、值稳定，
    /// 口径同保留期候选谓词）；返回新 tombstone 的行 id（按 `session_ids`
    /// 的给出顺序；空 = 无命中或均已清）。调用方须对返回的 id 做索引
    /// 联动——走门面 `Lingtai::tombstone_transcript_sessions`，联动收在那里。
    async fn tombstone_transcript_sessions(
        &self,
        owner: &str,
        machine: &str,
        session_ids: &[String],
        now_rfc3339: &str,
    ) -> anyhow::Result<Vec<String>>;

    /// per-user 导出投影（GDPR Art.20 可携带权的数据面
    /// 底座，见 [`ExportBundle`]）：memories = `personal:<username>` 的
    /// **全部 status** 行（含 conflict/archived/pending——数据主体有权
    /// 拿到全部；判主口径与 [`ScopeView`] personal 通道同式：两段精确 ∪
    /// 冒号后继子树——`personal:u1` 不误收 `personal:u11`，三段子
    /// scope 归首段 owner）；transcripts = `owner = username` 全部行。
    /// 共享 scope（team:/project:）与他人数据零混入（导出面同
    /// （`modified_at DESC, id ASC` / `at DESC, id ASC`），导出可复现。
    /// 用户无任何行 → 空 bundle（不报错——存在性 404 在 serve 面）。
    async fn export_user_data(&self, username: &str) -> anyhow::Result<ExportBundle>;

    /// per-user 分层抹除（GDPR 删除权的数据面底座）：
    /// 物理删个人数据本体 + events 匿名化 + tombstone 自证，
    /// **单事务原子**（PG 单事务 / SQLite 同锁单事务，
    /// [`Self::delete_user_cascade_guard_last_admin`] 同构）。**不动 users/user_tokens 行**
    /// （purge 与删号正交，「重置」语义——离职终态 = purge +
    /// 既有 DELETE）。
    ///
    /// - 判主：`personal:<username>` 全 status，
    ///   [`Self::export_user_data`] 同款 substr 前缀谓词（两段精确 ∪ 冒号
    ///   后继子树——三段子 scope 归首段 owner，`personal:u1` 不误收
    ///   `personal:u11`）。
    /// - 清理序守 FK（memory_versions/向量先于 memories——NO ACTION 外键
    ///   下先删 memories 会被拒）；边按端点触达清（`src IN 集 OR dst IN
    ///   集` 的集形式，单事务内一条语句）；图谱 entities/entity_relations 同判主清（共享 scope
    ///   不动，正面锁）。
    /// - `Full` 档增量：transcripts `owner = u` + handoffs `from_user = u
    ///   OR to_user = u`（from 是个人署名、to 是个人收件，双向归属全清）。
    /// - 匿名化（两档恒做，幂等）：events `actor = 'human:<u>'` →
    ///   [`purged_actor`] 形态；白名单 kind（[`PURGE_PAYLOAD_KINDS`]）的
    ///   payload.username 键值同改、payload.ip 键删除（非对象 payload /
    ///   无该键跳过）。**内嵌面**（#116 口径定稿）：操作者行（actor 列 =
    ///   `human:<u>`）payload 内嵌 `$.actor`（值谓词 = `human:<u>`）改
    ///   [`purged_actor`] 同款哈希、payload `$.reason`（键存在且非 JSON
    ///   null）改 [`PURGE_REASON_PLACEHOLDER`] 占位——reason 是自由文本，
    ///   哈希无意义、替换保结构（GitHub ghost 同型）；其余键与其余 kind
    ///   payload 不动。**幂等计数语义**：`events_anonymized` 只计实际改写
    ///   的行（actor 改写 ∪ payload 键改写；WHERE 不含「已是 purged 形态」
    ///   支——重跑各支零命中、计数恒 0）。幸存记忆（共享 scope 未删）的
    ///   版本链 `actor = 'human:<u>'` 同款匿名化、reason 列非空同改占位
    ///   （`surviving_versions_anonymized`；档内已删 versions
    ///   不重复计）。
    /// - tombstone：事务末 INSERT 事件 [`EVENT_USER_PURGED`]（actor =
    ///   `operator`——调用方传 `human:<admin>` 形态；payload =
    ///   `{scope, counts 十一键, username_purged}`）。**幂等重跑再落一条**
    ///   、全计数 0（对空集操作）。
    /// - 缓存/游标族随 owner 清（**两档均清**、行数不
    ///   计入 counts——tombstone 十一键保持冻结形态）：gen_cache 的
    ///   `l0:o=<u>:` 前缀族（L0 摘要 = LLM 派生个人内容）+ dream_state
    ///   per-owner 键（`enc:o:<u>` 精确 ∪ `:t:` 会话子键前缀 / `pf:o:<u>`
    ///   / `lk:o:<u>`（存量）/ `ent:o:<u>` 精确）；非 per-owner 族（历史遗留的
    ///   feedback_cursor / decay_cursor 全局键、记忆 id 键族）与
    ///   owner 迁移前遗留键不清。
    async fn purge_user_data(
        &self,
        username: &str,
        scope: PurgeScope,
        operator: &str,
    ) -> anyhow::Result<PurgeCounts>;

    /// 最近修改的 `limit` 条 active episodic 记忆（`ORDER BY modified_at
    /// DESC, id ASC`，与 `list_memories` 同确定性排序）——升级级（dream
    /// upgrade）的扫描窗口：无水位、每轮取最近窗口，无指针/已被
    /// semantic 引用的成员由调用方滤除。
    async fn recent_active_episodic(&self, limit: u32) -> anyhow::Result<Vec<Memory>>;

    /// 读取 dream 水位/状态键。
    async fn get_dream_state(&self, key: &str) -> anyhow::Result<Option<String>>;

    /// 写 dream 水位/状态键（UPSERT：同 key 覆盖）。
    async fn set_dream_state(&self, key: &str, value: &str) -> anyhow::Result<()>;

    /// 删 kv 行（webhook attempts 计数清退——UPSERT 空串
    /// 哨兵会无界累积行，删除才是真清理）。键不存在 = 幂等无操作。
    async fn delete_dream_state(&self, key: &str) -> anyhow::Result<()>;

    /// 取走 kv 行（单语句原子：返回值的同时删除——并发取同一键恰有
    /// 一个拿到值；缺键 None）。用于「用了即作废」的凭证轮换。
    async fn take_dream_state(&self, key: &str) -> anyhow::Result<Option<String>>;

    /// 前缀枚举 dream_state 键值对（`key ASC` 确定性序）——
    /// serve docs 孤儿清理的水位键集来源（`ingest:docs:` 前缀）。前缀匹配
    /// 是**定长截取等值**（substr/left 按**字符**计数——UTF-8 边界唯一
    /// 性下与字节前缀等价；非 LIKE 通配——键含文件路径，`%`/`_` 是合法
    /// 文件名字符，LIKE 域会误配）。本口只读不改。
    async fn list_dream_state_prefix(&self, prefix: &str) -> anyhow::Result<Vec<(String, String)>>;

    /// transcripts 列表/检索：过滤栈（[`TranscriptFilter`]
    /// ——等值×4 + `query` 子串 + `at` 闭区间）+ `at DESC, id ASC` 确定性
    /// 排序 + `LIMIT/OFFSET` 窗口在全部谓词后的行集上取（分页精确，
    /// 同裁定）。摘要投影 SQL 侧完成（content 不出库，见
    /// [`TranscriptSummary`]）。`query` 子串匹配：sqlite `LIKE` / pg
    /// `ILIKE`，ASCII 大小写不敏感口径天然一致，通配符经
    /// [`escape_like`] 按字面。时间界：sqlite TEXT 列字典序（库内归一
    /// 形态）；pg TIMESTAMPTZ 原生时刻比较（[`TimeRange::since_dt`]/
    /// [`TimeRange::until_dt`] 绑定，与 `list_memories_ranged` 同口径）。
    async fn list_transcripts(
        &self,
        filter: &TranscriptFilter,
        limit: u32,
        offset: u32,
    ) -> anyhow::Result<Vec<TranscriptSummary>>;

    /// 同 [`Self::list_transcripts`] 过滤栈的行数计数（M113/R7-I②
    /// transcripts 列表 `X-Total-Count` 面）：同 WHERE 下推，无窗口参数。
    async fn count_transcripts(&self, filter: &TranscriptFilter) -> anyhow::Result<u64>;

    /// 事件按日计数序列（M113/R7-J `/api/stats` 时序图数据源）：`kinds`
    /// 中各 kind 在近 `days` 天窗口内的 `(kind, day, count)` 行集——
    /// `day` = UTC 日期 `YYYY-MM-DD`（sqlite `substr(at,1,10)` TEXT 字典序 /
    /// PG `to_char(at,'YYYY-MM-DD')` TIMESTAMPTZ 原生格式化，双方言各取
    /// 原生写法）；只含窗口内有事件的 (kind, day)（零日补齐由调用方
    /// Rust 侧完成），行序 `(kind, day)` 字典序升序。
    async fn event_daily_counts(
        &self,
        kinds: &[String],
        days: u32,
    ) -> anyhow::Result<Vec<(String, String, u64)>>;

    /// 向量行 UPSERT（同 memory_id 整行覆盖，来历不明——顺手清掉该行的内容哈希）；
    /// dim 与 vec 长度不符直接拒绝。重嵌落库走 [`Self::upsert_vector_if_content`]。
    async fn upsert_vector(&self, memory_id: &str, dim: usize, vec: &[f32]) -> anyhow::Result<()>;

    /// 带内容哈希的条件写（重嵌落库口）：该行**此刻**的 title / body 与 `title` / `body`
    /// （这份向量据以计算的内容）逐字相同（= 字节相同；PG 依赖库缺省的确定性 collation）
    /// 才写向量、记下带 `model_fp`（嵌入模型指纹）的内容哈希、返回 `true`；行已不在或内容
    /// 已变 → 不写、返回 `false`。维度守卫照旧：dim 与库内固定维度不符答 [`VectorDimMismatch`]。
    async fn upsert_vector_if_content(
        &self,
        memory_id: &str,
        dim: usize,
        vec: &[f32],
        title: Option<&str>,
        body: &str,
        model_fp: &str,
    ) -> anyhow::Result<bool>;

    /// 掉队的向量行：带哈希的向量行里，存的哈希既 ≠ 当前内容按 `model_fp`（现行嵌入模型
    /// 指纹）算的哈希、又 ≠ 存量算法（只认内容）的哈希的 memory_id（id 升序，至多 `limit`
    /// 条——超过 `i64::MAX` 的按 `i64::MAX` 计）。带指纹的行换了模型即掉队；存量行（旧算法）
    /// 内容没变就不因指纹掉队。没有哈希的向量行（[`Self::upsert_vector`] 写出的行）不在
    /// 结果里——回填不动它们。
    async fn stale_vector_ids(&self, limit: usize, model_fp: &str) -> anyhow::Result<Vec<String>>;

    /// 全部向量行 `(memory_id, dim, vec)`，按 memory_id 升序；坏行跳过。
    /// 生产检索走 [`Self::knn`] 引擎下推、backfill 扫描走
    /// [`Self::memories_without_vector`]；本方法的现存调用方是 dream
    /// 升级级聚类批量取窗口成员向量与跨后端一致性断言的
    /// 直读检查。
    async fn get_all_vectors(&self) -> anyhow::Result<Vec<(String, usize, Vec<f32>)>>;

    /// KNN 余弦近邻：`query_vec` 对库内向量取
    /// top-k，返回 `(memory_id, cosine_score)` 按 score 降序（同分 id 升序，
    /// 确定性）。由各后端原生向量引擎下推（PG：pgvector `<=>` + HNSW；
    /// SQLite：sqlite-vec vec0 虚拟表），替代内存全量余弦。`filter` 语义
    /// 见 [`KnnFilter`]：返回结果是**过滤后**的 top-k（PG SQL 下推 /
    /// SQLite over-fetch 扩窗）。
    /// 查询维度与库内固定维度不符 → 明确报错；零向量（余弦
    /// 无定义）score 记 0.0（与 vector 模块余弦的零范数守卫同语义，
    /// 见 `vector::cosine` 测试 oracle）。
    async fn knn(
        &self,
        query_vec: &[f32],
        k: usize,
        filter: &KnnFilter,
    ) -> anyhow::Result<Vec<(String, f32)>>;

    /// 带时间区间的 KNN：发生时间闭区间（缺值回落 created_at）
    /// （[`TimeRange`]）并入 pre-filter——返回**过滤后**的 top-k（界外
    /// 近邻不占槽位）。PG 轨把区间下推进 KNN SQL（`COALESCE(m.occurred_at, m.created_at)`
    /// 上的 `BETWEEN`/`>=`/`<=`，timestamptz 原生比较，迭代扫描语义不变）；
    /// sqlite-vec 轨并入逐候选行判定（over-fetch 扩窗形状与上口同
    /// 教义）。`range = None` 时与 [`Self::knn`] 同语义（零漂移）；
    /// [`KnnFilter`] 本体不动（既有签名兼容）。
    async fn knn_ranged(
        &self,
        query_vec: &[f32],
        k: usize,
        filter: &KnnFilter,
        range: Option<&TimeRange>,
    ) -> anyhow::Result<Vec<(String, f32)>>;

    /// transcripts 段向量行 UPSERT（同
    /// 段 id 整行覆盖，mem_vec/memory_vectors 同口径）：`transcript_id`
    /// = ingest 段 id（`-wNNN` 全形），embedding 须与库内固定维度一致
    /// （不符明确报错）。
    ///
    /// **占位段行**：transcripts 行缺席时补最小占位行（machine/session_id
    /// NULL、content 空、owner 走列缺省）——PG 侧 FK
    ///（`REFERENCES transcripts(id)`）强制行在场，SQLite 同构补齐保双
    /// 后端等价。生产写入路径一律走 [`Self::transcript_upsert_vec_live`]
    /// （不建占位行），本口只剩直连 DAO 面在用；占位行随
    /// [`Self::transcript_delete_vec`] 清理，生命周期封闭在 upsert/delete 对内。
    async fn transcript_upsert_vec(
        &self,
        transcript_id: &str,
        embedding: &[f32],
    ) -> anyhow::Result<()>;

    /// 段向量写入的生产形态（采集联动 / 缺行回填 / 强制重嵌）：只对在场
    /// 且未清理的段行写向量，**不建占位行**——段行缺席或已清理时返回
    /// `Ok(false)` 且不落任何行。嵌入调用期间段行可能已被重采删除
    /// （DELETE+INSERT 换 id），按旧 id 写会凭空造出占位行。
    async fn transcript_upsert_vec_live(
        &self,
        transcript_id: &str,
        embedding: &[f32],
    ) -> anyhow::Result<bool>;

    /// 批量删段向量行（`ids` 空集不触库）；顺带清理仍为占位
    /// 形态的段行（machine/session_id NULL——真实段行不动，purge/untrusted
    /// 联动只出向量不出底账）。
    async fn transcript_delete_vec(&self, ids: &[&str]) -> anyhow::Result<()>;

    /// transcripts 段 KNN 余弦近邻：`qvec` 对段向量取 top-k，
    /// 返回 `(段id, cosine_score)` 按 score 降序（同分 id 升序，确定性，
    /// 与 [`Self::knn_ranged`] 同序口径）；`owner`/`range`（`at` 闭区间，
    /// 事件时间取 `TranscriptRecord.at` 不另加列）经 join
    /// transcripts 逐段判定（join 键 `transcripts.id = 段id`）——返回
    /// **过滤后**的 top-k（界外/异主段不占槽位，PG 迭代扫描下推 /
    /// SQLite over-fetch 扩窗，双轨同教义）。
    ///
    /// **占位段行**（[`Self::transcript_upsert_vec`] 补的 machine/
    /// session_id NULL 行）无 owner/at 元数据 → 跳过两谓词（任何 owner
    /// 可检）；真实段行按 owner 等值 + at 闭区间严格判定。段行缺席的
    /// 孤儿向量（仅 SQLite 外力残态可达，DAO 面不产生）不命中——
    /// fail-closed。查询维度与库内固定维度不符明确报错；
    /// 零向量（余弦无定义）score 记 0.0（与 [`Self::knn`] 同语义）。
    async fn transcript_knn(
        &self,
        qvec: &[f32],
        k: usize,
        owner: &str,
        range: Option<&TimeRange>,
    ) -> anyhow::Result<Vec<(String, f32)>>;

    /// transcripts 段**引擎内置** BM25
    /// 检索：`q` 为原始查询串（与 [`Self::bm25_search`] 收 token 数组不同
    /// ——段通道 token 化在后端侧经共享 jieba 单源完成，
    /// [`crate::index::tokenize_transcript_query`]），`owner` 等值过滤，
    /// 返回 `(段id, BM25 分)` 按 `(score DESC, id ASC)` 确定性排序。
    /// 语义同 [`Self::bm25_native`] 分路：`Some(r)` = 本后端承担段 BM25
    /// 通道（`r` 为 `Ok(hits)` / `Err`——SQL 失败原样上抛不吞错）；
    /// `None` = 无内置通道，门面回落本地 tantivy
    /// [`crate::index::TranscriptIndexer::search`]（sqlite 全链路 / PG
    /// tantivy 逃生舱——两实现显式 `None` 覆盖；PG pg_search 模式为段表
    /// 全文检索）。批 11 起 trait 方法零缺省实现（spec §5.2——编译期
    /// 强制逐实现覆盖，不留「忘覆盖而静默回落」窗口）。
    /// 守卫（`untrusted = FALSE AND session_id !~ '-p[0-9]{3}(-|$)'`）
    /// 与 [`crate::index::TranscriptIndexer::indexable`] 同一语义；空查询
    /// token / 零窗 → `Some(空)`（0 命中，与 memories 通道同口径）。
    async fn transcript_bm25_native(
        &self,
        q: &str,
        owner: &str,
        limit: usize,
    ) -> Option<anyhow::Result<Vec<(String, f32)>>>;

    /// 无向量行的记忆 id（按 id 升序、至多 `limit` 条）——backfill 的扫描入口。
    async fn memories_without_vector(&self, limit: usize) -> anyhow::Result<Vec<String>>;

    /// 记忆 id 的游标枚举（强制重嵌的扫描入口）：`after_id` 之后按 id
    /// 升序至多 `limit` 条；`None` 从头。不分 status——每行都有向量位。
    async fn memory_ids_after(
        &self,
        after_id: Option<&str>,
        limit: usize,
    ) -> anyhow::Result<Vec<String>>;

    /// 无向量行的会话段**完整行**（`after_id` 之后按 id 升序、至多 `limit`
    /// 条；`None` 从头）——段向量回填的扫描入口，调用方按页取、顺着
    /// 游标推进（完整行含正文，不整批进内存）。只含可入索引的活行：
    /// `untrusted` 段、PDF 分块键段（键里带 `-p` 加三位数字、其后是结尾
    /// 或 `-`——守卫与 [`Self::transcript_bm25_native`] 同义）与墓碑段不在
    /// 结果里——回填写的是向量，写进去等于进向量召回。
    async fn transcripts_without_vector(
        &self,
        after_id: Option<&str>,
        limit: usize,
    ) -> anyhow::Result<Vec<TranscriptRecord>>;

    /// sources 数组中存在以 `prefix` 开头元素的记忆 id 列表（按 id 升序）。
    async fn memories_by_source(&self, prefix: &str) -> anyhow::Result<Vec<String>>;

    /// sources 数组中存在以 `prefix` 开头元素的
    /// **完整记忆行**（按 id 升序）——软失效联动的目标查询口。与
    /// [`Self::memories_by_source`] 同一前缀语义（SQLite substr 等值 /
    /// PG `starts_with`，逐字节精确，无 LIKE 大小写宽容），
    /// 但返回整行（含 status）供调用方按状态过滤，免 N+1 回读。
    async fn memories_by_source_prefix(&self, prefix: &str) -> anyhow::Result<Vec<Memory>>;

    /// sources 数组任一元素以 `source_prefix` 开头的记忆行——
    /// M108/R7-B REST `?source=` 面的读取口（transcript 详情反查
    /// 「提炼产出」）。与 [`Self::memories_by_source_prefix`]（软失效联动
    /// 内部口：无可见性/分页）的差异面：① 同前缀语义（substr 字符窗
    /// 逐字节等值，content-addressed hash16 不可枚举——前缀是 transcript
    /// 反查硬约束）；② `view` 四通道可见性谓词 SQL 下推（行级租户收口，
    /// 与 [`Self::list_memories_ranged`] 同视图同语义）；③ `status` 等值 +
    /// `ORDER BY id ASC` + limit/offset 分页窗口（过滤后行集取窗，分页
    /// 精确）。谓词单源 [`crate::query_ir::build_memories_where`]。
    /// **无缺省实现**——sqlite/pg 双形态编译期强制覆盖。
    async fn list_memories_by_source(
        &self,
        source_prefix: &str,
        view: Option<&ScopeView>,
        status: Option<&MemoryStatus>,
        limit: u32,
        offset: u32,
    ) -> anyhow::Result<Vec<Memory>>;

    /// 追加事件（payload 序列化为 JSON 字符串），返回生成的 ULID id。
    async fn append_event(&self, e: &NewEvent) -> anyhow::Result<String>;

    /// 最近事件，返回 (id, kind, actor, at)，按 at 降序（id 升序作确定性次序）。
    /// **events 审计读取口**：生产写入走 [`Self::append_event`]；
    /// `/api/stats` 与 UI `/stats` 以本方法取 `events_tail`（dream 段报告
    /// 另走 [`Self::latest_event_payloads`]）；dream/serve 集成测试以本方法
    /// 断言事件副作用。
    async fn list_recent_events(
        &self,
        limit: u32,
    ) -> anyhow::Result<Vec<(String, String, String, String)>>;

    /// `/api/stats` 的计数聚合（只读）：memories 总数 / by_type /
    /// by_status 分布、transcripts 行数、向量行数——**单条聚合语句**，各
    /// 后端取原生写法（SQLite `json_group_object` 动态 pivot / PG
    /// `jsonb_object_agg`；分布键序在 Rust 侧归一为 key 升序，两后端
    /// 等价，见 [`StatsCounts`]）。
    async fn stats_counts(&self) -> anyhow::Result<StatsCounts>;

    /// `/api/stats` 的 dream 段回放（events 表是单一事实
    /// 源，不另存状态）：`kinds` 中每个 kind 各取**最新一条**事件的
    /// payload（次序同 [`Self::list_recent_events`]：`at DESC, id ASC`），
    /// 返回 `(kind, Option<payload>)` 按 `kinds` 输入序；该 kind 从未落过
    /// 事件（或 payload 为 NULL）→ `None`。未请求的 kind 不出现。
    async fn latest_event_payloads(
        &self,
        kinds: &[String],
    ) -> anyhow::Result<Vec<(String, Option<serde_json::Value>)>>;

    /// 按 kind 的最近事件：完整事件行
    /// （[`Event`]，含 payload），按 `at` 降序（id 升序作确定性次序——同
    /// [`Self::list_recent_events`]），至多 `limit` 条；该 kind 无事件 →
    /// 空集。`/review` 自动批准观测段（`memories.approved` 回放）的读取口；
    /// payload 解码失败（历史脏行）按错误上抛（fail-closed，不静默截断）。
    async fn list_events_by_kind(&self, kind: &str, limit: u32) -> anyhow::Result<Vec<Event>>;

    /// 分级保留删除口（spec 2026-12-08-events-retention，白名单制）：
    /// 删该 kind 中 `at < before` 的行，返回删除数；`before` 为
    /// RFC3339 UTC 串（sqlite TEXT 字典序 / PG TIMESTAMPTZ 解析 bind，
    /// 两后端同语义）。仅治理调度器调用，白名单外 kind 调用方不传。
    async fn prune_events(&self, kind: &str, before: &str) -> anyhow::Result<u64>;

    /// dream runs 观测面的读取口：`dream.`
    /// 前缀事件的最近行（完整 [`Event`] 含 payload），确定性次序
    /// `at DESC, id ASC`（同 [`Self::list_events_by_kind`]），至多
    /// `limit` 条。`run_id = Some(id)` 时只取 payload `run_id` 键等于
    /// 该值的事件（sqlite `json_extract` / PG `payload->>'run_id'`——
    /// 无键与非对象 payload 的行不命中）；`None` = 全前缀（含无
    /// run_id 的 legacy 行——聚合调用方负责省略，不在此滤）。payload
    /// 解码失败按错误上抛（fail-closed，同 [`Self::list_events_by_kind`]）。
    /// 前缀等值判定（sqlite `substr` 等值 / PG
    /// `starts_with`，逐字节精确无 LIKE 大小写宽容）。
    async fn list_dream_run_events(
        &self,
        run_id: Option<&str>,
        limit: u32,
    ) -> anyhow::Result<Vec<Event>>;

    /// 审计浏览窗口（R8-C/M115）：过滤谓词单源 query_ir::build_events_where，
    /// 行查询与 COUNT 同 WHERE 栈一次返回；排序 `at DESC, id ASC`（审计
    /// 时序，list_recent_events 同款 tie-break）。payload 解码失败按错误
    /// 上抛（fail-closed，同 [`Self::list_events_since`]）。
    async fn list_events_filtered(
        &self,
        q: &crate::query_ir::EventQuery<'_>,
        offset: u32,
        limit: u32,
    ) -> anyhow::Result<(Vec<Event>, u64)>;

    // ---- handoffs 交接单 DAO（跨用户会话交接通道；两后端同形） ----

    /// 建交接单：id（小写 ULID）与 `created_at` 服务端生成；初态
    /// `pending`。写入校验 [`ensure_handoff_input`]（同工作位 / note 四键
    /// 齐 / session_refs 与 docs 形态，全部 `CoreError::Invalid`——serve
    /// 面转 400）；`parent_handoff_id` 有值时目标行必须在场（悬空 →
    /// `Invalid`）。身份非空校验同在（serve 鉴权面填装，防御直连）。
    async fn create_handoff(&self, h: &NewHandoff) -> anyhow::Result<HandoffRecord>;

    /// 按 id 原样读取交接单；未命中 → `None`。JSON 列解析失败（历史脏行
    /// / 手工改动）→ `CoreError::Invalid`（数据损坏显式化，row_to_memory
    /// 同口径）。
    async fn get_handoff(&self, id: &str) -> anyhow::Result<Option<HandoffRecord>>;

    /// 某用户的交接单列表：`direction` = `"in"`（收件箱，
    /// `to_user = user` ∨ 池单支）| `"out"`（发件箱，`from_user = user`，
    /// 不含池单支）| `"all"`（两向并集 + 池单支）；其他值 →
    /// `CoreError::Invalid`。`my_teams` 为调用方（serve）从花名册预过滤
    /// 的所属团队列表——池单支 `to_team IN my_teams ∧ status IN
    /// ('pending','accepted')` 只认活跃态（认领不收窄可见性：认领后
    /// to_user 已物化，团队仍可见；done/cancelled 收窄；不受 `statuses`
    /// 影响——statuses 仍作用于整条 WHERE 的 AND 尾）；空切片 = 零团队
    /// = 池单支整段省略（旧态谓词）。`statuses` 为状态过滤集（空切片
    /// = 不过滤）。确定性排序 `created_at DESC, id ASC`（最新在前，两
    /// 后端同形——同 `list_recent_events` 序）。超管全量走
    /// [`StoreBackend::list_handoffs_all`]，不在本方法加旁路；DAO 不做
    /// 权限判定（`list_handoffs_all` 同思路）。
    async fn list_handoffs(
        &self,
        user: &str,
        my_teams: &[String],
        direction: &str,
        statuses: &[HandoffStatus],
    ) -> anyhow::Result<Vec<HandoffRecord>>;

    /// 全量交接单列表（超管面）：无 user 过滤，`statuses` 语义同
    /// [`StoreBackend::list_handoffs`]（空切片 = 不过滤）；排序同形。
    /// 调用方（serve）负责超管鉴权——DAO 不做权限判定。
    async fn list_handoffs_all(
        &self,
        statuses: &[HandoffStatus],
    ) -> anyhow::Result<Vec<HandoffRecord>>;

    /// 状态机转移：`pending → accepted → done` 与
    /// `pending/accepted → cancelled` 之外一律 `CoreError::Invalid`
    /// （含同态重复与终态再动；serve 面转 409）。行不存在 →
    /// `CoreError::NotFound`。`accepted` 封 `accepted_at`、
    /// `done`/`cancelled` 封 `closed_at`（时间戳为转移时刻，服务端生成
    /// ——客户端不可声明）；终态列一次性写入不随读刷新。条件 UPDATE
    /// 原子判定（`WHERE status = 转移前值`——并发侧写命中 0 行同样按
    /// `Invalid` 拒绝，内存 set_status 的 archived 守卫同思路）。
    /// `actor` 为调用方身份（serve 鉴权后传入）；底账表无 actor 列，
    /// 本层不落库（审计面由 serve 的事件流决定）。
    async fn set_handoff_status(
        &self,
        id: &str,
        to: HandoffStatus,
        actor: &str,
    ) -> anyhow::Result<HandoffRecord>;

    /// 池单认领（CAS 原子，认领竞争安全的单一入口）：条件 UPDATE 置
    /// `status='accepted'`、封 `accepted_at`、物化 `to_user = claimer`，
    /// `WHERE status='pending'`——缺行 → `CoreError::NotFound`；0 行命中
    /// （并发认领侧写/非 pending）→ `CoreError::Invalid`（serve 面 409，
    /// 与 [`Self::set_handoff_status`] 同表）。`to_team` 保留（池单出身
    /// 标记，团队持续可见的依据）；`to_machine`/`to_agent` 不物化（接手
    /// 者身份即 user）。DAO 不做权限判定（成员资格 gate 在 serve/mcp
    /// ——`list_handoffs_all` 同思路）；`actor` 同
    /// [`Self::set_handoff_status`]（不落库，审计面由 serve 决定）。
    async fn claim_handoff(
        &self,
        id: &str,
        claimer: &str,
        actor: &str,
    ) -> anyhow::Result<HandoffRecord>;

    /// 重定向：改派受赠人——仅 `pending`/`accepted` 可改（终态 →
    /// `Invalid`）；行不存在 → `CoreError::NotFound`。`new_to_user` 过
    /// username 形态白名单（[`valid_username_shape`]，非法 → `Invalid`）；
    /// 改写 `to_user` 并**清空** `to_machine`/`to_agent`（原受赠人的机器
    /// /代理提示对新受赠人不再成立）。`actor` 同
    /// [`StoreBackend::set_handoff_status`]（不落库）。
    ///
    /// `expect_status` 期望态 CAS——调用方（serve）传其授权
    /// 判定所依据的行状态（pending-redirect 传 `Pending`、accepted-redirect
    /// 传 `Accepted`），条件 UPDATE 加 `AND status = expect`（沿
    /// [`StoreBackend::set_handoff_status`] 的 CAS 形态）：读值与写时状态
    /// 不符（并发 accept 翻态 / 并发改派翻态）→ 0 行命中 →
    /// `CoreError::Invalid`（serve 转 409，客户端重读重判）——收口"并发
    /// accept 翻态后 from 绕过 accepted 仅超管授权窗"的竞窗。
    async fn redirect_handoff(
        &self,
        id: &str,
        new_to_user: &str,
        expect_status: HandoffStatus,
        actor: &str,
    ) -> anyhow::Result<HandoffRecord>;

    /// 会话放行查询（交接通道的判权原语）：存在单满足 `from_user =
    /// row_owner` 且（`to_user = to_user` 入参 ∧ 活跃态（pending/
    /// accepted），∨ 池单支 `to_user IS NULL ∧ to_team IN my_teams ∧
    /// status='pending'`——认领前团队成员可读源会话的预览上下文；认领
    /// 后 to_user 物化，非接手成员自然不中第二支）且 `session_refs` 中
    /// 某项的 `{machine, session_id}` 与入参命中 → true。`my_teams` 为
    /// 调用方（serve）预过滤的所属团队（空切片 = 池单支恒 false）——DAO
    /// 不做权限判定。单条 EXISTS 谓词，只读无副作用。`session_refs`
    /// 形态脏行（历史脏数据：整列非数组 / 数组内混入非对象元素）按不
    /// 命中计（→ false，不报错）——两后端防御谓词对称（合法行元素全为
    /// 对象，行为零变更）。
    async fn handoff_reachable(
        &self,
        to_user: &str,
        my_teams: &[String],
        row_owner: &str,
        machine: &str,
        session_id: &str,
    ) -> anyhow::Result<bool>;

    /// scope ACL 全量列表（只读），按 `(scope, user)` 升序——两后端
    /// 同形（确定性排序，`GET /api/acl` 与 UI `/acl` 列表、serve 侧
    /// `role_for` 判定的消费方都吃稳定序）。空表 = 无 ACL 数据（单 token
    /// 兼容态：表空且超管全权，现状零漂移）。
    async fn list_acl(&self) -> anyhow::Result<Vec<AclRow>>;

    /// ACL 行 UPSERT：同 `(scope, user)` 覆盖 role；入参校验见
    /// [`crate::backend::Role`]（空 scope/user、`Role::None` → Invalid）。
    async fn set_acl(&self, scope: &str, user: &str, role: Role) -> anyhow::Result<()>;

    /// 删 ACL 行：行不存在 → `Ok(())` 空转（幂等——REST/UI 的
    /// DELETE 语义同 204 不区分存在性）。
    async fn delete_acl(&self, scope: &str, user: &str) -> anyhow::Result<()>;

    /// 一次性登录码签发（#20）：`code` 经 [`login_code_hash`] 存哈希
    /// （明文不出库），同 user 的**过期/已用**行先顺手清（签发是低频
    /// 管理操作，零新调度）；`NewLoginCode` 的校验在 serve 写入面收口
    /// （ACL 同口径）。返回行（含 ULID id 与 created_at）。
    async fn create_login_code(&self, code: &NewLoginCode) -> anyhow::Result<LoginCodeRow>;

    /// 一次性登录码兑换（identity 段① 换发流）：按哈希等值查（无时序
    /// 侧信道）→ 未用且未过期 → 条件 UPDATE `WHERE used_at IS NULL`
    /// （并发双兑换单赢）；未命中 / 已用 / 过期 → `None`（三态对调用方
    /// 同形——不区分哪一种，不泄漏存在性）。返回兑换成功的行。
    async fn consume_login_code(&self, code: &str) -> anyhow::Result<Option<LoginCodeRow>>;

    /// 团队成员全量:管理面清单与 serve 快照共用(GET /api/teams、
    /// ScopeGuard——serve 侧按 user 过滤,同 `list_acl()` 快照模式)。
    /// team 升序确定性返回。
    async fn list_team_members(&self) -> anyhow::Result<Vec<TeamMemberRow>>;

    /// 成员行 UPSERT:同 `(team, user)` 覆盖 role;created_at 首插
    /// 定、modified_at 每写刷新。白名单校验在 serve 写入面收口(ACL 同口径)。
    async fn upsert_team_member(&self, team: &str, user: &str, role: Role) -> anyhow::Result<()>;

    /// 删成员行;行不存在 → Ok 空转(幂等,与 delete_acl 同口径)。
    async fn delete_team_member(&self, team: &str, user: &str) -> anyhow::Result<()>;

    /// scope_meta 全量:档位快照 + 管理面清单共用;scope 升序。
    async fn list_scope_meta(&self) -> anyhow::Result<Vec<ScopeMetaRow>>;

    /// 档位行 UPSERT:同 scope 覆盖 visibility + name + note(全行覆盖
    /// ——serve 面保留语义由 handler 读旧行补值实现)。天花板校验在
    /// serve 写入面收口(spec §4 三收口点),DAO 不判。
    async fn upsert_scope_meta(
        &self,
        scope: &str,
        visibility: Visibility,
        name: Option<&str>,
        note: Option<&str>,
    ) -> anyhow::Result<()>;

    /// 删档位行 = 回缺省 internal;行不存在 → Ok 空转(幂等)。
    async fn delete_scope_meta(&self, scope: &str) -> anyhow::Result<()>;

    // ---- project_team DAO（项目归属映射；两后端同形） ----

    /// 项目归属全量列表（只读），按 `project` 升序——两后端同形
    /// （确定性排序，与 `list_acl`/`list_users` 同口径；L2 泛化的目标解析源
    /// 与管理面列表都吃稳定序）。空表 = 无归属映射（缺省世界无映射行，
    /// promote L2 全程零候选——零漂移）。
    async fn list_project_team(&self) -> anyhow::Result<Vec<ProjectTeamRow>>;

    /// 归属行 UPSERT：同 `project` 覆盖 `team`；`created_at` 首插定、
    /// `modified_at` 随每次 UPSERT 刷新。
    /// slug / scope 全形校验不在 DAO（serve 写入面收口，同 users 口径）。
    async fn set_project_team(&self, project: &str, team: &str) -> anyhow::Result<()>;

    /// 删归属行：行不存在 → `Ok(())` 空转（幂等——同
    /// [`Self::delete_acl`] 的 DELETE 语义，不区分存在性）。
    async fn delete_project_team(&self, project: &str) -> anyhow::Result<()>;

    // ---- users 表 DAO（账号入库；两后端同形） ----
    // ---- token 面：user_tokens 多 token 表 ----

    /// token_hash 等值查用户（认证路径）：`user_tokens` 等值查 JOIN
    /// `users`（`disabled_at IS NULL` 过滤——禁用即该用户**全部** token 齐失效，
    /// 多 token 下语义自然升级）；JOIN 另加
    /// `(expires_at IS NULL OR expires_at > now)` 过滤——过期即与未知 token
    /// 同语义（None → REST 401，不新增变体）；未命中（含禁用/过期行）→
    /// `None`。hash 是 sha256(token) hex，调用方（serve 中间件）对呈递
    /// token 现算后查表；now 由实现侧 Rust 现算 RFC3339 UTC 串绑定传参
    /// （不落 DB 时钟）。
    async fn find_user_by_token_hash(&self, token_hash: &str)
    -> anyhow::Result<Option<UserRecord>>;

    /// 单个用户按 username 精确读（管理面 404/锁死保护的前置查询）。
    async fn get_user(&self, username: &str) -> anyhow::Result<Option<UserRecord>>;

    /// 全部用户，按 username 升序（确定性，两后端同形——PG 显式
    /// `COLLATE "C"` 与 SQLite BINARY 序对齐，同 `list_acl` 序）。
    async fn list_users(&self) -> anyhow::Result<Vec<UserRecord>>;

    /// 建用户（username 主键兜底）+ 首枚令牌（label=`"created"`，同事务/同锁
    /// 原子）；token_hash 唯一索引兜底——重复由调用方前置 get_user 判 409，
    /// 库级约束为并发兜底。username 白名单与 token 形态校验在 serve 写入面
    /// 收口（API 是唯一写者）。`expires_at: Option<&str>`（镜像 [`Self::issue_token`] 形态）：
    /// JIT 建号首枚**同样尊重 TTL**——用户显式带 TTL 登录却拿永久 token
    /// 是静默降级安全语义；`None` = 永久（管理员建号/无 TTL 登录零漂移）；
    /// 到期串由调用方用与 DAO 同源的 RFC3339 工具现算，钳制与换算归
    /// REST/CLI 层。
    async fn create_user(
        &self,
        username: &str,
        token_hash: &str,
        is_admin: bool,
        expires_at: Option<&str>,
    ) -> anyhow::Result<()>;

    /// 签发一枚令牌：hash 入 `user_tokens`
    /// （明文 token 永不落库）；`expires_at` = RFC3339 UTC
    /// 到期串（**None = 永久**，缺省零漂移——只做按次登录可选，
    /// 不做服务端全局缺省 TTL；到期串由调用方用与 DAO 同源的 RFC3339
    /// 工具现算，`expires_in_secs` 的钳制与换算归 REST/CLI 层）；用户不
    /// 存在 → `CoreError::NotFound`（REST 404）。返回新行 id（吊销的
    /// 定向键）。
    async fn issue_token(
        &self,
        username: &str,
        token_hash: &str,
        label: &str,
        expires_at: Option<&str>,
    ) -> anyhow::Result<i64>;

    /// 用户令牌列表：按 id 升序（确定性，两后端同形——签发序）；
    /// [`TokenRecord`] 不含 hash。用户不存在 → 空集（404 由调用方前置
    /// get_user 区分，list_users 同口径）。
    async fn list_tokens(&self, username: &str) -> anyhow::Result<Vec<TokenRecord>>;

    /// 吊销一枚令牌：`DELETE ... WHERE username AND id`——username
    /// 定域（不可跨用户吊销他人令牌）；返回删除行数（幂等：行不存在再删
    /// = 0，REST 204 对称 teams DELETE 先例）。
    async fn revoke_token(&self, username: &str, id: i64) -> anyhow::Result<u64>;

    // ---- webhooks 订阅表（v19）——事件外发 ----

    /// 建订阅：游标初值 = 当时最大 event id（无历史 = 空串）——新订阅从
    /// 创建时刻起，不回放历史。url/kinds/secret 校验在 serve
    /// 写入面收口（API 是唯一写者）；返回完整行。
    async fn create_webhook(
        &self,
        url: &str,
        secret: &str,
        kinds: &[String],
    ) -> anyhow::Result<WebhookRecord>;

    /// 全部订阅按 id 升序（确定性，两后端同形；含 disabled——管理面
    /// 要显示全量，调度器自行过滤 enabled）。
    async fn list_webhooks(&self) -> anyhow::Result<Vec<WebhookRecord>>;

    /// 部分更新（None 字段不动）：url / kinds / enabled；返回更新后完整
    /// 行；行不存在 → `None`（REST 404 由调用方映射）。
    async fn update_webhook(
        &self,
        id: &str,
        url: Option<&str>,
        kinds: Option<&[String]>,
        enabled: Option<bool>,
    ) -> anyhow::Result<Option<WebhookRecord>>;

    /// 删订阅：返回是否删除（false = 行不存在，REST 404）。游标与
    /// attempts kv 残留无害（键含 sub id，订阅已删即永不触达）。
    async fn delete_webhook(&self, id: &str) -> anyhow::Result<bool>;

    /// 推进投递游标（调度器批末一次调用——最后成功投递的 event id）。
    /// 行不存在（并发删除）→ `Ok(())` 静默（订阅已删，投递面随下轮
    /// list_webhooks 收敛）。
    async fn set_webhook_cursor(&self, id: &str, last_delivered_id: &str) -> anyhow::Result<()>;

    /// 游标增量读事件（投递面）：`id > after_id ORDER BY id ASC LIMIT n`
    /// ——ULID 时间有序走 PK 索引免新索引；`after_id` 空串 = 从头（游标
    /// 初值非空的常态订阅不会走到；空库新建即空串起步）。payload 解码
    /// 失败按错误上抛（fail-closed，同 [`Self::list_events_by_kind`]）。
    async fn list_events_since(&self, after_id: &str, limit: u32) -> anyhow::Result<Vec<Event>>;

    /// 重置 token（替代已移除的 v15 单列 set_user_token_hash）：
    /// 吊销全部旧令牌 + **同锁/同事务**签发一枚
    /// label=`"reset"` 的新令牌（「重置 = 核弹」心智在多 token 下保持）；
    /// 用户不存在 → `CoreError::NotFound`（REST 404）。
    async fn reset_user_token(&self, username: &str, token_hash: &str) -> anyhow::Result<()>;

    /// 升降超管位：单语句条件 UPDATE——**降级（false）需存在其他
    /// 超管行**（最后超管锁死；判定与写入同语句，
    /// [`StoreBackend::disable_user_guard_last_admin`] 同房式），升级恒放行；
    /// 返回是否生效（false = 锁死拒绝或行不存在，调用方以前置
    /// [`StoreBackend::get_user`] 区分 404 与 409）。
    async fn set_user_admin(&self, username: &str, is_admin: bool) -> anyhow::Result<bool>;

    /// 用户档案更新（v24）：`display_name` / `email` 逐字段独立——
    /// `None` = 不改；`Some("")` = 清空（落 NULL，读回 `None`，不存
    /// 空串——两后端同口径）；`Some(v)` = 设值。行不存在 → `Ok(false)`
    /// （[`Self::set_user_admin`] 同款 bool；REST 404 由调用方前置
    /// get_user 收口）。档案是人读元数据：认证/授权/审计语义均不参与。
    async fn update_user_profile(
        &self,
        username: &str,
        display_name: Option<&str>,
        email: Option<&str>,
    ) -> anyhow::Result<bool>;

    /// 软禁用/启用（`disabled=true` 落当前时间戳；false 置 NULL）；用户
    /// 不存在 → `CoreError::NotFound`。**最后超管锁死保护**：disable 走
    /// [`StoreBackend::disable_user_guard_last_admin`]（单语句条件判定）；
    /// 本方法保留给 enable（恢复路径恒放行）与测试往返。
    async fn set_user_disabled(&self, username: &str, disabled: bool) -> anyhow::Result<()>;

    /// **锁死保护单语句化**：单条条件 UPDATE——
    /// `UPDATE users SET disabled_at = <now> WHERE username = $1 AND
    /// (NOT is_admin OR (SELECT COUNT(*) FROM users WHERE is_admin) > 1)`，
    /// 以 rows_affected 判定（true = 已禁用；false = 锁死拒绝或行已消失，
    /// 调用方以前置 [`StoreBackend::get_user`] 区分 404 与 409）。计数含
    /// 已禁用的超管行（is_admin 行数，锁死保护语义保持）。
    ///
    /// 并发语义：SQLite 单连接互斥下语句天然串行；PG READ COMMITTED 下
    /// 计数子查询与写入同语句取快照——两并发语句禁**不同**的最后两个超管
    /// 行仍可双成（各自快照均见 count=2；与三步版语义一致，窗口收窄到
    /// 语句内；bootstrap "default" 恒为兜底入口、enable 可恢复）；同目标
    /// 行并发则行锁串行化，后到者重估谓词失败。
    async fn disable_user_guard_last_admin(&self, username: &str) -> anyhow::Result<bool>;

    /// 锁死保护版级联删除（同上 guard 谓词；v16 起因 user_tokens FK 要求
    /// 子行先行，单语句条件删除改为**行锁/同锁前置判定** + 同事务/同锁的
    /// `user_tokens`/`scope_acl` 级联清理 + users 删——同目标行串行化，
    /// 跨行计数窗与 disable 版同性质；true = 已删除，false = 锁死或行
    /// 已消失）。
    async fn delete_user_cascade_guard_last_admin(&self, username: &str) -> anyhow::Result<bool>;

    // ---- entities / entity_relations DAO
    //（v14 两表；三法形态——查询/写入/邻接遍历） ----

    /// 实体 UPSERT：`name` 经 [`normalize_entity_name`]
    /// 归一后落库（存储即规范化形态）；同 `(scope, name)` 幂等——命中
    /// 既有行返回**既有 id**（created_at 不动），`type` 按 NULL 填充单调
    /// 升级（既有 NULL 采纳新值、已有值不覆盖）。跨 scope 同名 = 不同
    /// 实体行。返回行 id（小写 ULID）。入参校验
    /// [`ensure_entity_input`]（归一名非空白、scope 非空白）。
    async fn upsert_entity(
        &self,
        name: &str,
        scope: &str,
        type_: Option<&str>,
    ) -> anyhow::Result<String>;

    /// scope 内实体查询：`names = None` → 该 scope 全部实体；
    /// `Some(names)` → 仅规范化名命中者（入参名经 [`normalize_entity_name`]
    /// 归一后匹配——与写入同口径，防两侧归一漂移）；空名集 → 空集
    /// （不触库）。按 `(name, id)` 升序确定性返回（PG 侧 `COLLATE "C"`
    /// 与 SQLite BINARY 序对齐，同 `list_acl` 序）；他 scope 实体不可见
    /// （查询过滤口径）。
    async fn entities_for(
        &self,
        scope: &str,
        names: Option<&[String]>,
    ) -> anyhow::Result<Vec<Entity>>;

    /// 关系写入：有向三元组 + 溯源。同 `(src_id, dst_id,
    /// predicate, source_memory_id)` 幂等（主键 DO NOTHING——重复抽取
    /// 不重复建边；同谓同对不同溯源、同对同源不同谓均为不同行）。单事务
    /// 内先做入参校验（[`ensure_relation_input`]：无自环、predicate 非空）
    /// 与三方 scope 校验（[`ensure_relation_scopes`]：两端实体与溯源记忆
    /// 均须在场且 scope 与声明一致——租户口径，文案含两侧 scope），
    /// 校验不过零写入。方向**不做 canonical 折叠**——「A→B」与「B→A」
    /// 是不同事实。
    async fn insert_relation(
        &self,
        src_id: &str,
        dst_id: &str,
        predicate: &str,
        source_memory_id: &str,
        scope: &str,
    ) -> anyhow::Result<()>;

    /// 实体邻接关系查询：以 `ids` 为种子集，取图距离
    /// ≤ `hops` 的关系子图。**邻接发现按无向**（匹配实体可能居于关系
    /// 宾语位——只顺方向展开会漏「谁迁到了它」的入边），**返回行保持
    /// 有向三元组**（方向语义不折叠）。scope 过滤逐步下推（walk 的每
    /// 一跳都在 scope 内——跨 scope 实体不可作中介）；递归 CTE 形态
    /// （UNION 行级去重消环 + `depth < hops` 钳制终止）；`hops ∈ 1..=2`
    /// 越界明确报错（[`ensure_edge_hops`] 复用——2 跳钳制是深链
    /// 爆炸防线）；空种子集 → 空集（不触库，零漂移）。关系是抽取面
    /// 底账事实：source_memory 的逻辑状态不过滤（消费面按溯源自行
    /// 标注）。按 `(src_id, dst_id, predicate, source_memory_id)` 升序
    /// 确定性返回（主键全列，两后端同形）。
    async fn relations_from_entities(
        &self,
        scope: &str,
        ids: &[String],
        hops: u32,
    ) -> anyhow::Result<Vec<Relation>>;

    // ---- entity_aliases v18 四法（写入/单点解析/清单/拆链） ----

    /// 别名链接：`alias` 经
    /// [`normalize_entity_name`] 归一后落库（存储即归一形态——与 canonical
    /// 名同口径，写入与查询两侧共用判定源防漂移）；`source` 为写者标记
    ///（provenance 惯例：`dream.entity` 自动链 / `human:*` 人工链——
    /// M100 管理面 provenance 读靠它区分）。四步**单事务**
    ///（sqlite conn 锁天然覆盖 / PG 事务块——校验不过零写入）：
    /// ① canonical 存在性（同 scope——跨 scope 实体不可作别名目标）；
    /// ② alias 归一后不撞该 scope 任何 canonical 名（**别名与 canonical 名
    /// 不相交**——别名指到两个实体的歧义消不掉；含自身目标名，自指同拒）；
    /// ③ 幂等：同 `(scope, alias)` 已链**同目标** → no-op 返回 `false`
    ///（不报错不重复行——调用方按返回值决定审计事件是否落，no-op 不落），
    /// 已链**异目标** → Invalid；④ INSERT 返回 `true`。`UNIQUE(scope,
    /// alias)` 为库级兜底（跨 scope 同名别名是不同行）。入参校验
    /// [`ensure_alias_input`]（四参非空白）。
    async fn link_entity_alias(
        &self,
        canonical_id: &str,
        alias: &str,
        scope: &str,
        source: &str,
    ) -> anyhow::Result<bool>;

    /// 别名解析：`alias` 归一后单点查
    /// `(scope, alias)` → 命中返回 canonical_id，未命中 None（消费面：
    /// entity pass 消歧的精确命中级）。入参先归一（与写入同口径）；他
    /// scope 别名不可见（查询过滤口径）。空白入参 Invalid
    /// （[`ensure_alias_name`] / [`ensure_scope_input`]）。
    async fn resolve_entity_alias(
        &self,
        alias: &str,
        scope: &str,
    ) -> anyhow::Result<Option<String>>;

    /// scope 内别名清单：`(alias, canonical_id)`
    /// 元组集。`names = None` → 该 scope 全量（search_graph_hits 候选名集
    /// 扩展面——拉全量别名与现状全量拉实体同量级）；`Some(names)` → 入参
    /// 归一后命中过滤（与写入同口径）；空名集 → 空集（不触库）。按
    /// `(alias, canonical_id)` 升序确定性返回（PG `COLLATE "C"` 与 SQLite
    /// BINARY 序对齐，同 [`Self::entities_for`] 序）；他 scope 别名不可见。
    async fn list_entity_aliases(
        &self,
        scope: &str,
        names: Option<&[String]>,
    ) -> anyhow::Result<Vec<(String, String)>>;

    /// 别名拆链（M100 人工纠错面）：`alias` 归一后删
    /// `(scope, alias, canonical_id)` 别名行——**带归属条件**：别名现挂
    /// 的实体不是 `canonical_id` 时零删除，「解析归属」与「删除」之间的
    /// 并发改挂不会拆掉别人的别名。拆误合并只动旁表，entities 本体与
    /// entity_relations 不动（删边不动节点）。返回是否删除了行
    ///（false = 别名不存在或不链到该实体，REST 层映射 404；bool 而非
    /// 错误形态，避免双后端错误语义分歧）。归一口径与写入同源
    ///（[`normalize_entity_name`]）；他 scope 别名不可删。空白入参
    /// Invalid（[`ensure_alias_name`] / [`ensure_scope_input`]）。
    /// 拆出后该 alias 文本再现时由 dream 下一轮判同重新评估（正常管线
    /// 输入，非残留）。
    async fn unlink_entity_alias(
        &self,
        alias: &str,
        scope: &str,
        canonical_id: &str,
    ) -> anyhow::Result<bool>;

    /// 别名全列清单（M100 管理面 provenance 读）：`canonical_id = None`
    /// → scope 全量；`Some(id)` → 单实体别名。按 `(alias, canonical_id)`
    /// 升序确定性（同 [`Self::list_entity_aliases`] 序）；他 scope 别名
    /// 不可见；空白 scope Invalid。全列含 source 写者标记与 created_at
    /// ——管理面要区分 dream 自动链与人工链；解析/判同消费面继续走
    /// [`Self::list_entity_aliases`] 两元组（零触碰）。
    async fn list_alias_rows(
        &self,
        scope: &str,
        canonical_id: Option<&str>,
    ) -> anyhow::Result<Vec<AliasRow>>;

    // ---- conflicts 矛盾裁决表三法（v22 表；写入/单点/清单） ----

    /// 落矛盾记录：id（小写 ULID）与 `created_at`（RFC3339
    /// 纳秒定宽）服务端生成、`status` 恒 `open` 初态（resolved/dismissed
    /// 终态归 T4 裁决面）；`evidence` 为调用方过 redact 通道后的 LLM
    /// 裁决理由摘要（DAO 不再滤）。写入校验 [`ensure_conflict_input`]
    /// （owner/left_id 非空白、双侧不自指，`CoreError::Invalid`）。矛盾对
    /// 形态见 [`crate::model::NewConflict`]（right NULL = 裁决对象即
    /// left）。**重复落表不合并**——同一记忆多次 flagged 各自成行
    /// （版本链 reason 已防重；队列去重是 T4 读面裁量，写面保留全量
    /// 审计轨迹）。返回完整行（id 供调用方落 `conflicts.opened` 事件）。
    async fn insert_conflict(&self, c: &NewConflict) -> anyhow::Result<ConflictRecord>;

    /// 矛盾记录列表（审阅队列的读取口）：`owner = None` =
    /// 全量（**门在 serve 层做**——本人库 owner 过滤 / 超管全量，沿
    /// transcripts 列表门形态；DAO 不判权限）；`statuses` 为状态
    /// 过滤集（空切片 = 不过滤）；至多 `limit` 条、跳过前 `offset` 行
    /// （批 15b A4b 分页窗口，与 `list_memories` 的 limit/offset 同形）。
    /// 确定性排序 `created_at DESC, id ASC`（最新在前，同
    /// `list_recent_events` 序——PG 侧 `COLLATE "C"` 与 SQLite BINARY
    /// 序对齐）。
    async fn list_conflicts(
        &self,
        owner: Option<&str>,
        statuses: &[ConflictStatus],
        limit: u32,
        offset: u32,
    ) -> anyhow::Result<Vec<ConflictRecord>>;

    /// 目标记忆的在席提案行 id（pending 且 sources 含
    /// `lt:edit:<target>` / `lt:deprecate:<target>` 双前缀任一——与
    /// `propose_memory_edit` 单开互斥检查同判据）；无在席提案 → None。
    /// 批 15b A4b：提案互斥 409 body 的 `existing_proposal_id` 数据源
    /// （proposal 已归档/批准 → None）。
    async fn open_proposal_for(&self, target_id: &str) -> anyhow::Result<Option<String>>;

    /// 按 id 原样读矛盾记录；未命中 → `None`。kind/status 坏值（外部
    /// 手工改库绕过 CHECK 的理论残态）→ 数据损坏 `CoreError::Invalid`
    /// （tags/sources JSON、handoff status 同口径）。
    async fn get_conflict(&self, id: &str) -> anyhow::Result<Option<ConflictRecord>>;

    /// 裁决矛盾记录（终态写入面）：**单事务**内完成行终态 +
    /// 记忆态迁移（[`crate::sqlite::SqliteStore::apply_memory_proposal`]
    /// 的写链形态——快照与状态变更同事务，拒写连同快照回滚）。入参
    /// `to` 只收 Resolved/Dismissed（Open 是调用方 bug → `Invalid`）；
    /// `abandon`/`restore` 为迁移决定（门面按 action/keep/矛盾对形态
    /// 算好传入，DAO 不重复推导）。事务内序：
    /// ① 读行：缺 → `NotFound`；非 open → `IllegalTransition`（已
    ///    resolved/dismissed 再裁——serve 409 形态一）；
    /// ② `abandon` 逐条：现态 Conflict/Active → 旧行快照入版本链
    ///    （reason 入参）+ 置 archived（守卫下沉 WHERE）；其余态
    ///    （archived/pending）→ `IllegalTransition`（目标记忆态不符
    ///    ——serve 409 形态二）；
    /// ③ `restore` 逐条：Conflict → 快照 + 置 active；Active → 幂等
    ///    跳过不落版本快照（kept 侧本就 active 的典型态——on_write
    ///    双侧的旧条；当前行原样入返回集）；其余态同②拒；
    /// ④ 行终态条件 UPDATE（`WHERE status = 'open'` 原子判定并发再裁，
    ///    0 行 → `IllegalTransition`）。
    /// 返回 [`crate::model::ConflictResolution`]（终态行 + 迁移后行集
    /// ——门面以此同步检索索引）。
    #[allow(clippy::too_many_arguments)]
    async fn resolve_conflict(
        &self,
        id: &str,
        to: ConflictStatus,
        resolution: &str,
        actor: &str,
        abandon: &[String],
        restore: &[String],
        reason: &str,
    ) -> anyhow::Result<lingtai_types::model::ConflictResolution>;

    /// 导出独立快照到 `dst`（SQLite 为 `VACUUM INTO` 产物；PG 侧为
    /// pg_dump 产物）。两步原子写：先落 `<dst>.tmp` 再
    /// rename 到 `dst`（强退至多留 .tmp 残留，正式名要么完整要么不
    /// 存在——恢复侧只认正式名）；父目录缺失时先创建。
    async fn snapshot_to(&self, dst: &Path) -> anyhow::Result<()>;

    /// 快照产物文件后缀（含点）：门面
    /// [`crate::Lingtai::snapshot`] 的命名与备份 prune 的过滤按后端取
    /// （sqlite `.db`、pg 的 pg_dump 自定义格式 `.dump`）。批 11 起无
    /// 缺省实现（spec §5.2——后端按自身快照产物形态显式覆盖）。
    fn snapshot_suffix(&self) -> &'static str;

    /// 存储后端标识：serve 的 `/api/*` 只读响应头
    /// `x-lingtai-storage` 取此值（`"sqlite"` | `"postgres"`），doctor
    /// 后端探测显示同源。**无缺省实现**：新增后端漏报
    /// 在编译期即失败，不再有"忘覆盖而静默报 sqlite"的窗口（批 11 起
    /// [`StoreBackend`] 全 trait 零缺省实现——spec §5.2，原
    /// [`StoreBackend::snapshot_suffix`]/[`StoreBackend::bm25_search`]
    /// 的默认方法先例已一并清退）。
    fn backend_name(&self) -> &'static str;

    /// BM25 通道能力探询：本后端是否提供**引擎内置**
    /// BM25 检索。sqlite 恒 false（门面回落本地 tantivy，行为逐字节现状）；
    /// pg 按配置——pg_search 模式 true / tantivy 逃生舱 false。**无默认
    /// 实现**（同 [`StoreBackend::backend_name`]：新增后端漏答在
    /// 编译期即失败，不留"忘覆盖而静默回落"的窗口）。
    fn bm25_native(&self) -> bool;

    /// 引擎内置 BM25 检索：`query_tokens` 为 Rust
    /// 侧 jieba 预分词 token 数组（[`crate::index::Indexer::tokenize_query`]
    /// 产物——pg_search 形态 `|||` 数组查询的规避空格污染前提）；`cap`
    /// 为调用侧召回窗上限（over-fetch CAP 口径照旧）。返回
    /// `Some(hits)` = 本后端承担 BM25 通道（hits 已按 `(score DESC,
    /// id ASC)` 确定性排序，score 为引擎 BM25 分——rank 由调用侧按序
    /// 赋予）；`Ok(None)` = 无内置通道，门面回落本地 tantivy
    /// [`crate::index::Indexer::search`]（sqlite 全链路 / PG tantivy
    /// 逃生舱——两实现显式 `Ok(None)` 覆盖，既有语义逐字节保持；批 11
    /// 起 trait 方法零缺省实现，spec §5.2）。空 token 数组 →
    /// `Some(vec![])`（0 命中，与 tantivy 空查询语义对齐）。
    ///
    /// 签名注记：任务 brief 给出的裸 `Option<Vec<SearchHit>>` 收口为
    /// `Result<Option<..>>`——错误通道与本 trait 其余 async 方法同构
    /// （`anyhow::Result`），SQL 失败原样上抛而非吞错降级（fail-closed；
    /// 详见任务报告的自审发现）。
    async fn bm25_search(
        &self,
        query_tokens: &[String],
        filter: &MemFilter,
        cap: usize,
    ) -> anyhow::Result<Option<Vec<SearchHit>>>;
}
