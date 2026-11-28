//! 画像级（profile pass，M12-TB，spec §12.8-4；M18 Task 4 起逐 owner）：
//! 逐 owner 聚合其库（personal owner 经 [`crate::encode::scope_of_owner`]
//! ——owner=="default" 聚合 `personal:<default_user>`，具名 owner 聚合
//! `personal:<owner>`；M32 spec §A2 team owner（`team:<name>`）聚合
//! `team:<name>` 主库 ∪ `team:<name>:*` 子树，R-M32-7 子 scope 归首段
//! team）的 user/feedback 型 active 记忆 → LLM 归纳 → 以
//! `lt:profile:<库用户段>` 为 source 的 **active user 型**画像记忆单键
//! upsert（M30 spec §B1 自动批准——推翻裁定 R-M12-3「提议恒 pending」：
//! 归纳新条直接生效，add 后照落 `memories.approved` 审计事件；旧画像
//! 版本链可回滚兜底）。
//!
//! owners 集（M18 Task 4，R-M18-10）：`transcript_owners()` ∪ memories 中
//! personal 前缀持有者经 [`crate::encode::owner_of_scope_str`] 逆映射的
//! owner 集（与 T3 audit 逆映射同源）——只有 transcripts 的 owner、只有
//! 手工记忆的 personal 库持有者都各自归纳；画像件本身也是 personal 持有
//! 者，owner 不会因 transcripts 清空而丢轮。M32（spec §A2）再并 **team
//! scope 持有者**（[`team_of_scope_str`]：`team:` 前缀库取前两段
//! `team:<name>`——子 scope `team:eng:proj` 归 `team:eng`，R-M32-7），
//! team 画像归纳落 team 主 scope 库（个人库素材不进 team 画像——隐私
//! 边界，跨库聚合递延）。聚合报告 = 各 owner 之和（调度层口径不变）；
//! 事件逐 owner 各落一条（payload 带 owner，additive 键——personal
//! owner / `team:<name>` 两形态）。
//!
//! 一轮流程（逐 owner 同构）：
//!
//! 1. **聚合输入**：scope 内 user/feedback 型、status=active 的全部记忆
//!    （**排除既有画像件本身**——sources 含本 pass 的 `lt:profile:` 键者
//!    是派生物而非素材，纳入会让画像自我引用漂移；被排除后本 pass 自己
//!    的写入/批准翻转也不扰动输入水位）。user 在前 feedback 在后，各按
//!    `list_memories` 的 modified_at DESC 序——输入序确定。空集 → 全零
//!    报告（不触 LLM、不落事件），但仍推进输入水位（见 3）。
//! 2. **LLM 归纳**：输入 title/body 先脱敏（M11 四管同款：`redact = true`
//!    缺省开）→ 序列化 `{"memories":[{title,body}...]}` → 截断 24k chars
//!    → [`ChatClient::complete`]（system prompt 中文常量，输出仅
//!    `{"profile": "...", "tags": [...]}`）。
//! 3. **稳态水位（M6 同款安静铁则）**：dream_state `pf:o:<owner>` 键
//!    （M18 Task 4 起 owner 命名空间）存**输入集水位**（排除画像件后的
//!    user/feedback 行——**任意状态**——的最大 modified_at；集合成员变化
//!    必然刷新该行 modified_at：新增/编辑/状态翻转都刷，删除不存在；空集
//!    记 "-"）。水位未动 → 该 owner 整轮安静跳过（零重送 LLM、零事件）。
//!    **memo 只在归纳落定后写**（新建/更新/内容未变跳过/空素材）：LLM
//!    失败（宕机/HTTP 4xx/5xx/坏 JSON）与底账写失败不落 memo → 下轮重试
//!    同输入。**迁移**（R-M18-4 同款）：owner=="default" 且新键缺而旧键
//!    `pf:<default_user>` 在 → 沿用旧值并写新键（旧键留痕不动）；其他
//!    owner 无水位从头归纳。
//! 4. **单键 upsert**（幂等 = 内容不变不更新，版本链不动）：
//!    探测 sources **精确含** `lt:profile:<库用户段>` 的既有条目
//!    （`memories_by_source` 是前缀匹配，`lt:profile:default` 会误中
//!    `lt:profile:default2`——逐条核对精确成员，与 REST upsert 端点同款）：
//!    - 无 → `lt.add`（active user 型——M30: 政策——profile 自动批准
//!      （spec §B1，推翻 R-M12-3），confidence 0.6，sources=[键]，add 后
//!      照落 `memories.approved` 审计事件）；
//!    - 有且 (title, body, tags) 未变 → **no-op**（不 update、不刷
//!      modified_at、不留版本快照）；
//!    - 有且内容变化 → `lt.update` 同 id 版本链更新（旧行快照入
//!      memory_versions，actor=`dream`，reason `dream profile distillation`
//!      可 grep）；落点沿共享 `new` 同为 active（M30 推翻「落点恒
//!      pending」），但 update 非新批准——不另落 approved 事件。
//!
//!    写入成功后 `tokio::spawn` 后台嵌入（同 encode/upgrade：不串行等
//!    嵌入，失败仅 warn，缺行由 `lingtai embed` backfill 补齐）。
//! 5. **事件** `dream.profile`（actor=`dream`，报告字段 + owner + source
//!    键入 payload；全零报告的空转轮不落）。
//!
//! 失败分类沿编码级（encode.rs）：ChatClient 不可达（连接错误，含 DNS）
//! → 整轮 `Err`（含未处理的后续 owner；调度层 warn，下轮重试）；HTTP
//! 4xx/5xx 与 JSON 解析/校验失败 → 计数跳过（事件照落、memo 不写）。
//!
//! 指针族隔离：`lt:profile:` 键**不入**升级级的 `lt:e:` 对账扫描——
//! 对账只认 type==semantic 且 sources 前缀 `lt:e:` 的行（画像件是 user
//! 型），无交叉；encode 的 `lt:t:` 判重前缀亦不相交。

use std::sync::Arc;

use anyhow::Context as _;
use lingtai_core::APPROVED_EVENT_KIND;
use lingtai_core::Lingtai;
use lingtai_core::llm::ChatClient;
use lingtai_core::model::{Memory, MemoryStatus, MemoryType, NewEvent, NewMemory};
use lingtai_core::redact::redact_text;

use crate::encode::{
    DEFAULT_OWNER, is_unreachable, owner_of_scope_str, scope_of_owner, strip_code_fence,
    truncate_chars,
};

/// 画像级 system prompt（中文常量；输出形状 brief M12-TB 指定，勿改动措辞）。
pub const PROFILE_SYSTEM_PROMPT: &str = "你是 LingTai 灵台的用户画像归纳器。给你一位用户的全部 user/feedback 型记忆（偏好、反馈与长期特征），归纳为一段综合的用户画像陈述。
只依据给出的记忆归纳，不得臆造记忆之外的结论。
输出：仅一个 JSON 对象 {\"profile\": \"一段用户画像陈述\", \"tags\": [\"主题\"]}，无其他文字。";

/// 画像级单轮 max_tokens（一段画像陈述 + 标签，与升格级同额）。
const PROFILE_MAX_TOKENS: u32 = 1024;

/// 送 LLM 前的输入截断上限（chars，按字符边界——与编码级 transcript 同额）。
const MAX_INPUT_CHARS: usize = 24_000;

/// 画像归纳产出的固定 confidence（M30 起纯遥测字段——spec §B1：不做
/// 批准门，自动批准无置信门槛）。
const PROPOSAL_CONFIDENCE: f64 = 0.6;

/// 版本链更新 reason（人工排查可 grep）。
const PROFILE_UPDATE_REASON: &str = "dream profile distillation";

/// 画像件的来源键：`lt:profile:<user>`（单键 upsert 的幂等锚；M18 Task 4
/// 起各 owner 画像件落**本人库**——键的 user 段 = 落库 scope 的用户段，
/// 即 `scope_of_owner(owner)` 库内的指针件：owner=="default" 沿用
/// `lt:profile:<default_user>`（存量部署零漂移），具名 owner 用本人名。
/// M32（spec §A2）：team owner（`team:<name>`）直接以 owner 串为段——
/// `lt:profile:team:<name>`（owner 串即可构造入参；personal owner 逆映射
/// 恒无冒号，两族键天然不相交）。
pub fn profile_source(user: &str) -> String {
    format!("lt:profile:{user}")
}

/// dream_state 输入水位键（M18 Task 4 起 owner 命名空间）：`pf:o:<owner>`
/// → 值 = 排除画像件后的 user/feedback 行（任意状态）最大 modified_at
/// （空集 = "-"）。稳态安静（M6 同款）：水位未动整轮跳过，零重送 LLM。
/// M32（spec §A2）：team owner 直接入同一命名空间——`pf:o:team:<name>`
///（personal owner 逆映射恒无冒号、不成 `team:` 前缀，天然不撞）。
pub fn profile_memo_key(owner: &str) -> String {
    format!("pf:o:{owner}")
}

/// M32（spec §A2）：owner 是否 team 形态（`team:<name>`——owners 集经
/// [`team_of_scope_str`] 归并的 team 持有者）。personal owner 出自
/// [`crate::encode::owner_of_scope_str`] 的首段逆映射（或 transcript
/// owner 用户名），首段不含冒号，不会误中 `team:` 前缀。
fn is_team_owner(owner: &str) -> bool {
    owner.starts_with("team:")
}

/// M32（spec §A2，R-M32-7）：scope 字符串 → team owner：`team:` 前缀库取
/// **前两段**（`team:eng`；子 scope `team:eng:proj` 归 `team:eng`——与
/// personal 侧 [`crate::encode::owner_of_scope_str`] 取首段同款折叠），
/// 名段为空（`team:`）→ None；非 team scope（personal: 等 / 无前缀）→
/// None。
fn team_of_scope_str(scope: &str) -> Option<String> {
    let name = scope.strip_prefix("team:")?.split(':').next()?;
    (!name.is_empty()).then(|| format!("team:{name}"))
}

/// M32（spec §A2，R-M32-7）：scope 是否属 team `team`（`team:<name>`）的
/// 聚合面：精确主库 ∪ 冒号后继子树（`team:eng:proj` ∈ `team:eng`）；
/// 同名前缀异 team 不混入（`team:engx` ∉ `team:eng`——尾星前缀候选的
/// 内存收紧，见 [`profile_owner`]）。
fn in_team_tree(scope: &str, team: &str) -> bool {
    scope == team || scope.strip_prefix(team).is_some_and(|r| r.starts_with(':'))
}

/// pre-M18 的全局水位键（**遗留**，R-M18-4 迁移源）：旧口径只对
/// default_user 归纳，故旧键形为 `pf:<default_user>`——仅 owner==
/// "default" 新键缺失时被读取迁移（沿用旧值并写新键），此后不再写入
/// （留痕无害）。
fn legacy_memo_key(user: &str) -> String {
    format!("pf:{user}")
}

/// 画像级一轮报告。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ProfileReport {
    /// 聚合输入条数（scope 内 user/feedback 型 active，排除画像件本身）。
    pub memories_scanned: usize,
    /// 新建画像（此前无该 source 条目）。
    pub created: usize,
    /// 版本链更新（内容变化；落点沿 `new` 同 active——M30，无新批准事件）。
    pub updated: usize,
    /// 幂等跳过（归纳内容与既有画像一致：不更新、版本链不动）。
    pub skipped_unchanged: usize,
    pub skipped_llm_error: usize,
    pub skipped_parse_fail: usize,
    /// 敏感信息脱敏命中数（M11 四管同款）：输入侧（记忆 title/body）+
    /// 产出侧（画像 body）的总和。
    pub redacted: usize,
}

/// LLM 输出的形状（tags 可缺省）。
#[derive(serde::Deserialize)]
struct RawProfile {
    profile: String,
    #[serde(default)]
    tags: Vec<String>,
}

/// 解析后的画像。
#[derive(Debug)]
struct Distilled {
    body: String,
    tags: Vec<String>,
}

/// 单轮画像归纳（M18 Task 4 起逐 owner）：owners 集各自「聚合 → LLM →
/// active user 型画像单键 upsert（M30 自动批准）」。owners 集 = transcripts
/// owners ∪ memories personal 持有者逆映射 ∪ **team scope 持有者**
/// （M32 spec §A2，R-M32-7——`team:` 前缀库前两段 `team:<name>`）。
/// 返回**聚合报告**（各 owner 计数之和，调度层口径不变）；返回 `Err` 仅当
/// 整轮不可达（连接错误——含尚未处理的后续 owner，下轮重试）或底账读写
/// 失败。`default_user`：owner=="default" 的聚合库映射
/// （`personal:<default_user>`，改前行为保持；team owner 无此映射——
/// default_user 语义不适用 team）；`redact`（M11 同款）：true = 送 LLM 的
/// 记忆 title/body 与产出的画像 body 双重过滤（命中计报告 `redacted`）；
/// false = 直通。
pub async fn profile_pass(
    lt: Arc<Lingtai>,
    chat: &ChatClient,
    default_user: &str,
    redact: bool,
) -> anyhow::Result<ProfileReport> {
    // owners 集 = transcripts owners ∪ memories personal 持有者逆映射 ∪
    // team 持有者（M32: 团队画像，spec §A2——画像件本身也是持有者——
    // owner 不因 transcripts 清空而丢轮；BTreeSet 去重 + 字典序确定性
    // 排序，与 encode 的 transcript_owners 排序同款）
    let mut owners: std::collections::BTreeSet<String> = lt
        .store
        .transcript_owners()
        .await?
        .into_iter()
        .filter(|o| !o.is_empty())
        .collect();
    for m in lt
        .store
        .list_memories(None, None, None, None, None, u32::MAX, 0)
        .await?
    {
        if let Some(owner) = owner_of_scope_str(&m.scope, default_user) {
            owners.insert(owner);
        }
        // M32: 团队画像（spec §A2）——team 前缀库的持有者（前两段
        // `team:<name>`，R-M32-7 子 scope 归首段）也进 owners 集
        if let Some(team) = team_of_scope_str(&m.scope) {
            owners.insert(team);
        }
    }
    let mut total = ProfileReport::default();
    for owner in &owners {
        let rep = profile_owner(&lt, chat, owner, default_user, redact).await?;
        total.memories_scanned += rep.memories_scanned;
        total.created += rep.created;
        total.updated += rep.updated;
        total.skipped_unchanged += rep.skipped_unchanged;
        total.skipped_llm_error += rep.skipped_llm_error;
        total.skipped_parse_fail += rep.skipped_parse_fail;
        total.redacted += rep.redacted;
    }
    Ok(total)
}

/// 单 owner 一轮归纳（[`profile_pass`] 的逐 owner 内核）：水位读取（含
/// default 的旧键迁移）→ 聚合本人库 → LLM → 单键 upsert → 推进本人水位
/// 并落本人事件。聚合库：personal owner = [`scope_of_owner`]
/// （owner=="default" → `personal:<default_user>` 改前行为保持；具名 →
/// `personal:<owner>`）；team owner（M32 spec §A2，`team:<name>`）=
/// `team:<name>` 主 scope ∪ `team:<name>:*` 子树（R-M32-7）。画像件落
/// 该库（team 落主 scope，不落子 scope）、source 键取该库的用户段
/// （team owner 串即段，[`profile_source`] 直构；存量 default 部署零漂移）。
/// 水位键/事件 owner 键沿 owner 原串（team 形态 `team:<name>` 自然成
/// 命名空间/payload 键，default 旧键迁移不适用 team）。
async fn profile_owner(
    lt: &Arc<Lingtai>,
    chat: &ChatClient,
    owner: &str,
    default_user: &str,
    redact: bool,
) -> anyhow::Result<ProfileReport> {
    let mut report = ProfileReport::default();
    // M32（spec §A2）：team owner 不走 scope_of_owner 的 personal 映射
    //（default_user 语义不适用 team）——owner 串即 team 主 scope
    let team = is_team_owner(owner);
    let scope = if team {
        owner.to_string()
    } else {
        scope_of_owner(owner, default_user)
    };
    let scope_user = if team {
        owner.to_string()
    } else {
        scope
            .strip_prefix("personal:")
            .unwrap_or_default()
            .to_string()
    };
    let source = profile_source(&scope_user);

    // 水位读取 + default 迁移（R-M18-4 同款）：新键缺而旧全局键
    // `pf:<default_user>` 在 → 沿用旧值并写新键（旧键不动，留痕无害）；
    // 其他 owner 无水位从头归纳
    let memo_key = profile_memo_key(owner);
    let mut stored_wm = lt.store.get_dream_state(&memo_key).await?;
    if stored_wm.is_none() && owner == DEFAULT_OWNER {
        let legacy = legacy_memo_key(default_user);
        if let Some(old) = lt.store.get_dream_state(&legacy).await? {
            lt.store.set_dream_state(&memo_key, &old).await?;
            stored_wm = Some(old);
        }
    }

    // 1+3. 输入集与水位集（排除画像件本身）：user/feedback × 任意状态。
    // M32（spec §A2，R-M32-7）：team 聚合谓词前缀化——尾星递归
    //（R-M11-2 ScopeSel）`team:<name>*` 下推 SQL 命中主库及全部子树，
    // 内存再收紧为「精确 ∪ 冒号后继」（[`in_team_tree`]）：star 前缀会
    // 误中同名前缀的异 team（`team:engx`），前两段归属口径不容混入。
    // personal 沿精确等值（改前行为保持）
    let scope_sel = if team {
        format!("{scope}*")
    } else {
        scope.clone()
    };
    let mut watermark_rows: Vec<Memory> = Vec::new();
    for t in [MemoryType::User, MemoryType::Feedback] {
        let rows = lt
            .store
            .list_memories(
                Some(std::slice::from_ref(&t)),
                None,
                Some(std::slice::from_ref(&scope_sel)),
                None,
                None,
                u32::MAX,
                0,
            )
            .await?;
        watermark_rows.extend(rows.into_iter().filter(|m| {
            (!team || in_team_tree(&m.scope, &scope)) && !m.sources.iter().any(|s| s == &source)
        }));
    }
    let watermark = watermark_rows
        .iter()
        .map(|m| m.modified_at.as_str())
        .max()
        .unwrap_or("-")
        .to_string();
    if stored_wm.is_some_and(|stored| stored >= watermark) {
        // 稳态安静（M6 同款）：输入未动 → 零重送、零事件
        return Ok(report);
    }

    // 聚合输入 = 水位集取 active
    let inputs: Vec<&Memory> = watermark_rows
        .iter()
        .filter(|m| m.status == MemoryStatus::Active)
        .collect();
    report.memories_scanned = inputs.len();
    if inputs.is_empty() {
        // 空素材：全零报告（memo 推进——下轮安静），不触 LLM 不落事件
        lt.store.set_dream_state(&memo_key, &watermark).await?;
        return Ok(report);
    }

    // 2. 输入侧脱敏 + 序列化（user 在前 feedback 在后，各按库序——确定）
    let mut red_n = 0usize;
    let members: Vec<serde_json::Value> = inputs
        .iter()
        .map(|m| {
            let title = if redact {
                m.title.as_deref().map(|t| {
                    let (out, n) = redact_text(t);
                    red_n += n;
                    out
                })
            } else {
                m.title.clone()
            };
            let body = if redact {
                let (b, n) = redact_text(&m.body);
                red_n += n;
                b
            } else {
                m.body.clone()
            };
            serde_json::json!({"title": title, "body": body})
        })
        .collect();
    report.redacted += red_n;
    let user = serde_json::json!({ "memories": members }).to_string();
    let user = truncate_chars(&user, MAX_INPUT_CHARS).to_string();

    let raw = match chat
        .complete(PROFILE_SYSTEM_PROMPT, &user, PROFILE_MAX_TOKENS)
        .await
    {
        Ok(raw) => raw,
        Err(e) => {
            if is_unreachable(&e) {
                // 整轮不可达：Err 返回（memo 未写），调度层 warn 后下轮
                // 重试同一输入
                anyhow::bail!("dream profile round aborted: chat unreachable: {e:#}");
            }
            tracing::warn!(owner, error = %e, "dream profile: chat call failed; skip round");
            report.skipped_llm_error += 1;
            finish_with_event(lt, owner, &source, &report).await?;
            return Ok(report);
        }
    };

    let distilled = match parse_profile(&raw) {
        Ok(d) => d,
        Err(e) => {
            tracing::warn!(owner, error = %e, "dream profile: LLM output not parseable; skip round");
            report.skipped_parse_fail += 1;
            finish_with_event(lt, owner, &source, &report).await?;
            return Ok(report);
        }
    };

    // 产出侧脱敏（M11 第二道网）：画像 body 入库前再过一遍（LLM 可能
    // 回显输入里漏网的凭据）；tags 是受控短标签，与 encode 同口径不过滤
    let (body, n) = if redact {
        redact_text(&distilled.body)
    } else {
        (distilled.body, 0)
    };
    report.redacted += n;

    let new = NewMemory {
        type_: MemoryType::User,
        scope: scope.clone(),
        title: None,
        body,
        confidence: PROPOSAL_CONFIDENCE,
        // M30: 政策——profile 自动批准（spec §B1，推翻 R-M12-3）：归纳
        // 产物直接 active 生效（update 分支共享本 `new`，落点同 active）
        status: MemoryStatus::Active,
        tags: distilled.tags,
        sources: vec![source.clone()],
        expires_at: None,
    };
    new.validate()
        .context("LLM profile proposal failed validation")?;

    // 4. 单键 upsert：探测 sources 精确含该键的既有条目（前缀探测 + 精确核对）
    let existing = probe_by_source(lt, &source).await?;
    // 后台嵌入句柄（同 encode/upgrade：写后 spawn，不串行等嵌入）
    let rt = tokio::runtime::Handle::current();
    match existing {
        None => {
            let mem = lt.add(new).await?;
            // M30（spec §B1）：自动批准审计事件——画像新条直接 active 生效，
            // 照落 memories.approved（actor=dream，payload 带 pipeline/
            // reason `auto:` 前缀，additive 区分人工批准；范式同 encode/
            // upgrade）。事件失败不阻断 profile 主链：warn 即可（沿 dream
            // 容错惯例，与 spawn 嵌入失败同款处置）
            if let Err(e) = lt
                .store
                .append_event(&NewEvent {
                    kind: APPROVED_EVENT_KIND.to_string(),
                    actor: "dream".to_string(),
                    payload: serde_json::json!({
                        "memory_id": mem.id,
                        "pipeline": "profile",
                        "reason": "auto: profile",
                    }),
                })
                .await
            {
                tracing::warn!(memory_id = %mem.id, error = %e,
                    "dream profile: append memories.approved failed; profile continues");
            }
            spawn_embed(lt, &rt, &mem.id);
            report.created += 1;
            tracing::debug!(memory_id = %mem.id, owner,
                "dream profile: profile created (auto-approved active)");
        }
        Some(old) => {
            if (old.title.as_deref(), old.body.as_str(), old.tags.as_slice())
                == (new.title.as_deref(), new.body.as_str(), new.tags.as_slice())
            {
                // 幂等：内容不变不更新（版本链不动、modified_at 不刷）
                report.skipped_unchanged += 1;
                tracing::debug!(memory_id = %old.id, owner, "dream profile: content unchanged; skip");
            } else {
                // M30：update 分支沿现状（actor/reason 不动、不另落
                // approved 事件——update 非新批准）；落点沿 `new` 同 active
                let mem = lt
                    .update(&old.id, &new, "dream", PROFILE_UPDATE_REASON)
                    .await?;
                spawn_embed(lt, &rt, &mem.id);
                report.updated += 1;
                tracing::debug!(memory_id = %mem.id, owner,
                    "dream profile: profile updated via version chain (active)");
            }
        }
    }

    // 归纳落定（新建/更新/内容未变）才写水位 memo——失败轮（Err /
    // llm_error / parse_fail / upsert 报错）不落，下轮重试同输入
    lt.store.set_dream_state(&memo_key, &watermark).await?;
    finish_with_event(lt, owner, &source, &report).await?;
    Ok(report)
}

/// 探测 sources **精确含** `source` 的既有条目（`memories_by_source` 前缀
/// 匹配——`lt:profile:a` 会误中 `lt:profile:ab`，逐条核对精确成员；与
/// REST upsert-by-source 端点同款手法）。取首见（探测序确定）。
async fn probe_by_source(lt: &Lingtai, source: &str) -> anyhow::Result<Option<Memory>> {
    for id in lt.store.memories_by_source(source).await? {
        if let Some(m) = lt.store.get_memory_quiet(&id).await? {
            if m.sources.iter().any(|s| s == source) {
                return Ok(Some(m));
            }
        }
    }
    Ok(None)
}

/// 非零报告落 `dream.profile` 事件（全零空转轮不落——稳态安静）。M18
/// Task 4 起逐 owner 各落一条：payload 带 owner（additive 键）+ source 键。
async fn finish_with_event(
    lt: &Lingtai,
    owner: &str,
    source: &str,
    report: &ProfileReport,
) -> anyhow::Result<()> {
    if *report == ProfileReport::default() {
        return Ok(());
    }
    let payload = serde_json::json!({
        "owner": owner,
        "memories_scanned": report.memories_scanned,
        "created": report.created,
        "updated": report.updated,
        "skipped_unchanged": report.skipped_unchanged,
        "skipped_llm_error": report.skipped_llm_error,
        "skipped_parse_fail": report.skipped_parse_fail,
        "redacted": report.redacted,
        "source": source,
    });
    lt.store
        .append_event(&NewEvent {
            kind: "dream.profile".into(),
            actor: "dream".into(),
            payload,
        })
        .await?;
    Ok(())
}

/// 写后后台嵌入（fire-and-forget；embedder 未配置时空转，失败仅 warn——
/// 缺行由 `lingtai embed` backfill 补齐）。
fn spawn_embed(lt: &Arc<Lingtai>, rt: &tokio::runtime::Handle, id: &str) {
    let lt = Arc::clone(lt);
    let id = id.to_string();
    rt.spawn(async move {
        if let Err(e) = lt.embed_memory(&id).await {
            tracing::warn!(memory_id = %id, error = %e,
                "dream profile: spawned embed failed; backfill will cover");
        }
    });
}

/// 解析 LLM 输出为画像：先提取 JSON 载荷切片（复用编码级
/// [`strip_code_fence`]——容忍围栏与前后闲聊），再反序列化；坏 JSON /
/// 缺 `profile` 键 / 画像空白（无可归纳内容却硬输出）均为解析失败
/// （skipped_parse_fail）。
fn parse_profile(raw: &str) -> anyhow::Result<Distilled> {
    let p: RawProfile = serde_json::from_str(strip_code_fence(raw))
        .context("LLM output is not a profile JSON object")?;
    let body = p.profile.trim().to_string();
    anyhow::ensure!(!body.is_empty(), "profile statement is empty");
    Ok(Distilled { body, tags: p.tags })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_prompt_constant_locked() {
        // 常量关键措辞抽样锁定（输出形状 brief 指定）
        assert!(PROFILE_SYSTEM_PROMPT.starts_with("你是 LingTai 灵台的用户画像归纳器"));
        assert!(PROFILE_SYSTEM_PROMPT.contains("user/feedback 型记忆"));
        assert!(PROFILE_SYSTEM_PROMPT.contains("不得臆造"));
        assert!(PROFILE_SYSTEM_PROMPT.contains("仅一个 JSON 对象"));
        assert!(
            PROFILE_SYSTEM_PROMPT.contains(r#"{"profile": "一段用户画像陈述", "tags": ["主题"]}"#)
        );
    }

    #[test]
    fn source_and_memo_key_formats() {
        assert_eq!(profile_source("default"), "lt:profile:default");
        assert_eq!(profile_source("hjx"), "lt:profile:hjx");
        // M18 Task 4：水位键按 owner 命名空间 `pf:o:<owner>`（R-M18-4 迁移
        // 规则的锚——旧全局键 `pf:<default_user>` 仅 default owner 迁移读）
        assert_eq!(profile_memo_key("default"), "pf:o:default");
        assert_eq!(profile_memo_key("bob"), "pf:o:bob");
        // M32: 团队画像（spec §A2）——team owner 串（"team:eng"）直接作
        // user 段：source 键 `lt:profile:team:<name>`、水位键
        // `pf:o:team:<name>`（personal owner 逆映射恒无冒号，天然不与
        // personal 命名空间相撞）
        assert_eq!(profile_source("team:eng"), "lt:profile:team:eng");
        assert_eq!(profile_memo_key("team:eng"), "pf:o:team:eng");
        // 与 lt:e:/lt:t: 指针族前缀不相交（升级级对账/编码级判重不受扰）
        assert!(!profile_source("default").starts_with("lt:e:"));
        assert!(!profile_source("default").starts_with("lt:t:"));
    }

    #[test]
    fn team_of_scope_str_takes_first_two_segments() {
        // M32: 团队画像（spec §A2，R-M32-7）——team: 前缀库取前两段为
        // team owner（子 scope 归首段 team，任意深度）；空名段 / 非 team
        // 前缀 → None
        assert_eq!(team_of_scope_str("team:eng"), Some("team:eng".into()));
        assert_eq!(team_of_scope_str("team:eng:proj"), Some("team:eng".into()));
        assert_eq!(
            team_of_scope_str("team:eng:proj:deep"),
            Some("team:eng".into())
        );
        assert_eq!(team_of_scope_str("team:"), None);
        assert_eq!(team_of_scope_str("team"), None);
        assert_eq!(team_of_scope_str("personal:eng"), None);
        assert_eq!(team_of_scope_str(""), None);
    }

    #[test]
    fn in_team_tree_exact_or_colon_suffix() {
        // M32: 聚合面 = 精确主库 ∪ 冒号后继子树——同名前缀异 team 不混入
        //（`team:engx` ∉ `team:eng`：star 前缀候选的内存收紧口径）
        assert!(is_team_owner("team:eng"));
        assert!(!is_team_owner("default"));
        assert!(!is_team_owner("bob"));
        assert!(in_team_tree("team:eng", "team:eng"));
        assert!(in_team_tree("team:eng:proj", "team:eng"));
        assert!(in_team_tree("team:eng:proj:deep", "team:eng"));
        assert!(!in_team_tree("team:engx", "team:eng"));
        assert!(!in_team_tree("team:eng2:x", "team:eng"));
        assert!(!in_team_tree("personal:eng", "team:eng"));
        assert!(!in_team_tree("team:eng", "team:eng2"));
    }

    #[test]
    fn parse_profile_accepts_bare_fenced_and_chitchat() {
        let d = parse_profile(r#"{"profile":"偏好中文。","tags":["偏好"]}"#).unwrap();
        assert_eq!(d.body, "偏好中文。");
        assert_eq!(d.tags, vec!["偏好".to_string()]);
        // 围栏 + 前后闲聊（复用编码级首尾定界提取）
        let chatty = "归纳完成：\n```json\n{\"profile\":\"重视迁移步骤。\"}\n```\n以上。";
        let d = parse_profile(chatty).unwrap();
        assert_eq!(d.body, "重视迁移步骤。");
        assert!(d.tags.is_empty(), "tags 缺省容忍为空");
        // 前后空白 trim
        let d = parse_profile(r#"{"profile":"  带空白。  "}"#).unwrap();
        assert_eq!(d.body, "带空白。");
    }

    #[test]
    fn parse_profile_rejects_bad_output() {
        let e = parse_profile("not json").unwrap_err();
        assert!(e.to_string().contains("not a profile JSON object"), "{e:#}");
        // 缺 profile 键 / 空白画像 / 编码级数组形状（本级的坏输出）
        assert!(parse_profile(r#"{"tags":[]}"#).is_err());
        assert!(parse_profile(r#"{"profile":"   "}"#).is_err());
        assert!(parse_profile(r#"[{"body":"..."}]"#).is_err());
    }
}
