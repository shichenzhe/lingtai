# M101 治理 UX 包（R4-C1..C5 + round3 §八 A5 四步并入）设计 spec

- 分支：`m101-governance-ux`
- 来源：round4 backlog C 档五条目（b20）+ round3 §八 A5「软失效人审分流」四步并入（用户裁定 2026-12-06）
- 状态：spec 定稿（业界核对八点均无冲突，径直推进）

## 1. 背景与目标

人审积压 = 变相删除（round3 §八 A5 判定）：软失效四处入人审，积压即批量 silent miss。本批把治理面从「逐条人审」推向「判据分流 + 否决回路 + 可发现性」，同时补齐 C 档 UX 缺口。七项：

1. **A5-1 判据分流全自动**：decay 硬级（纯算术）与 feedback 隔离（纯计数）假阳性结构性低——配置开门后跳过人审直接 Archived（`merge`/`upgrade` 旧条全自动 Archived 先例；Zep/Graphiti 失效边全自动同构）；
2. **A5-2 audit 置信门槛**：audit contradictory 现已全自动 Archived（三分支仲裁已落地），补 LLM 输出置信——低于门槛的 contradictory 降级 unverifiable 进人审（队列从「全部」压到「边缘带」，M86 auto_review 阈值模式镜像）；
3. **A5-3 否决回路扩展**：decay「人工否决永不重提」（版本链 reason 前缀落款）扩展到 feedback 隔离与 audit unverifiable——全自动闭环的前提（无抑制则人工恢复后下轮立即再隔离，否决无效）；
4. **A5-4 / C4 失效可发现性摘要**：stats additive `invalidation` 段 + stats 页段卡——「审 100 条没人干，看一条异常率摘要有人干」；
5. **C2 审查队列批量操作**：review 页 pending 段 checkbox 多选批量批准/驳回（复用 `POST /api/memories/status-batch`，REST b15 已有前端零消费）；
6. **C3 普通用户自助面**：`GET /api/me/tokens`（本人 token 元数据只读）+ `PATCH /api/me/profile`（本人 display_name/email）+ `/app/profile` 页；
7. **C5 认证失败审计 + 无凭据限流**：token 认证失败节流事件 + stats 计数（爆破可见性）+ 无凭据请求 IP 级固定窗配置键。

## 2. 非目标（记档不立项）

- **C1 记忆浏览列表页**：已由静态前端顺带实现（memories.js 四维筛选 + offset 分页 + 详情下钻，2026-12-01 转型交付）——本批零工作，仅 backlog 记档；
- **conflicts 裁决段批量操作**不做（三分支裁决语义逐条性强——留左/留右/误报不是单值翻转；REST 无批量端点，v1 保持逐条）；
- **LDAP 模式密码失败审计**维持「属上游」边界不动（C5 原文明确；login_core 教义「失败登录不记审计事件」保留 LDAP 段）；
- **X-Forwarded-For 键模式**不做（anon 限流 v1 只用 ConnectInfo peer addr——XFF 直连可 spoof，代理部署场景后续 additive）;
- **audit 提示词重构/评测**不在此批（置信门槛只加输出字段不换提示词骨架；效果评测留 b16 评测臂 follow-up）；
- **MCP 面**不动（治理自动化是 dream 管线行为 + REST/UI 面，wire 冻结政策沿 M99/M100 先例）；
- **前端语法**按现代 ES 写（用户裁定 2026-12-03：E3 目标矩阵先不定，ES5 化不进本批）。

## 3. 业界核对（均无冲突）

| 点 | 业界参照 | 本批口径 | 冲突 |
|---|---|---|---|
| A5-1 全自动失效 | Zep/Graphiti 失效边（t_valid/t_invalid）全自动无队列；本仓 merge/upgrade 旧条 Archived 全自动先例 | 配置门 + 确定性判据直 Archived | 无 |
| A5-2 置信分流 | LLM-as-judge 阈值分流惯例；本仓 M86 auto_review（阈值 + fail-open）镜像 | contradictory 置信门槛，低置信降级人审 | 无 |
| A5-3 否决回路 | Graphiti 社区「feedback 纠正判据」形态；本仓 decay 版本链落款先例 | reason 前缀落款扩展至 feedback/audit 面 | 无 |
| C2 批量操作 | GitHub/GitLab/Jira 列表多选 + 批量动作惯例 | pending 段 checkbox + status-batch | 无 |
| C3 自助面 | GitHub `/user`、Google `/me`、Auth0 self-service profile | `/api/me/*` 窄面（本人解析自带，防越权） | 无 |
| C4 失效摘要 | Grafana/Sentry 异常率摘要面板形态 | stats additive 段 + 段卡 | 无 |
| C5 失败审计 | Auth0 brute-force protection（计数 + 节流，非逐请求事件洪水） | 同 token 指纹 5 分钟窗节流 1 条 + stats 计数 | 无 |
| C5 anon 限流 | Cloudflare/nginx `limit_req` IP 级固定窗 | peer addr 键，配置 additive 缺省关 | 无 |

## 4. 方案

### T1 A5-1+3：dream 全自动失效 + 否决落款扩展（lingtai-dream + governance）

- 配置键 additive：`[governance] auto_invalidate: bool`（**缺省 false 零漂移**；governance.rs 策略结构扩字段，沿 `auto_approve_min_confidence` 门形态——显式开门才改变失效路径）；
- **decay 硬级**（decay.rs:168-179）：门开时 `set_status(id, Archived, "dream", "auto:decay <原 reason>")` 直通，跳过 Conflict 中间态；`dream.decay` 事件 hard_proposed 语义不变（计数口径不破）；另落 `memories.invalidated` reason=`auto:decay`（进 `/api/events` 白名单流，订阅者可见）；
- **feedback 隔离**（feedback.rs:141-210）：门开时跳过 `insert_conflict` + 不置 Conflict，直接 `set_status(Archived, "dream", "auto:feedback quarantine")` + `memories.invalidated` reason=`auto:feedback`；`conflicts.opened trigger:"feedback"` 事件不再发（全自动轮）——stats feedback 段 `quarantined` 口径联动改扫 `memories.invalidated` reason 前缀（auto 与人工路径合计，见 T3）；
- **否决落款三处同源**（A5-3）：提议时 `set_status` 的 reason 前缀即落款（版本链快照保留）——decay 既有 `decay candidate: ` 前缀不动；feedback 全自动提议 reason 前缀 `feedback quarantine: `；audit unverifiable 维持 `audit: `；**重提抑制判定扩展**：feedback `should_quarantine` 命中后先扫 `versions_of(id)` reason 前缀——命中 `feedback quarantine: ` 即整条跳过（decay.rs `already_proposed` :263-269 同款）；audit unverifiable 同款抑制（每轮无水位重抽，现状恢复即再入队——本批补齐）；
- **否决动作显式落款**：review 页 conflict 段「恢复」（conflict→active）的 status 调用带 `reason="veto:<domain>"`（decay/feedback/audit 由前端按行来源传）——事件 reason + 版本链快照 + stats vetoed 扫描三处同源。

### T2 A5-2：audit contradictory 置信门槛（lingtai-dream）

- audit LLM 裁决输出加 `confidence` 字段（0-1，prompt 输出契约 additive——JSON 解析容错：缺字段视为 None 不破既有面）；
- 配置键 additive：`[governance] audit_auto_confidence: Option<f64>`（**缺省 None = 现行为零漂移**：contradictory 全自动 Archived 如旧）；
- 门开（Some(θ)）时：verdict=contradictory 且 `confidence >= θ` → 现行为（Archived/correction）；`confidence < θ` → **降级 unverifiable 路径**（conflict 兜底进人审 + conflicts 行 + 事件）；
- `dream.audit` 事件（若存在计数 payload）加 `degraded` 计数键 additive。

### T3 A5-4 / C4：stats invalidation 摘要段（server api/dream.rs + stats.js）

- `/api/stats` additive 顶层段 `invalidation`（沿 auto_review/feedback 段形态，`list_events_by_kind(kind, 2000)` 扫描口径）：
  `{auto_invalidated, by_decay, by_feedback, by_audit, vetoed, conflict_open}`；
  - `auto_invalidated` = 窗内 `memories.invalidated` reason 前缀 `auto:` 计数；`by_*` 三分列（`auto:decay|auto:feedback|auto:audit` 前缀）；`vetoed` = `memories.approved` reason 前缀 `veto:` 计数；`conflict_open` = `memories_by_status["conflict"]`（现成键，零扫描）；
  - feedback 段 `quarantined` 口径扩展：`conflicts.opened trigger:"feedback"` ∪ `memories.invalidated reason auto:feedback`（全自动轮计入）；
- stats.js 加「自动失效质量」段卡（zh/en 双语 + 键集守卫随动）。

### T4 C5：认证失败审计 + 无凭据 IP 限流（server）

- **token 认证失败节流事件**：auth_mw 401 分支（users 表模式认证路径）——内存节流器（rate_limit.rs `RwLock<HashMap>` 同款结构）：同 token 指纹（sha256 前 16）5 分钟窗**最多落 1 条** `user.login_failed`（payload `{reason: "invalid_token", count: 窗内累计}`——事件不逐请求洪水，Auth0 聚合口径）；纯缺凭据（无 Authorization 头）不落事件（无 actor 键，只进 anon 计数）；
- stats additive 段 `auth`：`{invalid_token_5m, anon_throttled}`（节流器内存计数直读，不扫事件）；
- **无凭据 IP 固定窗**：配置键 `[server] rate_limit_anon_per_min: u32`（**缺省 0=关零漂移**）；rate_limit.rs 无 token 分支（:191-194 纯透传处）加 IP 键形态——**前置改动**：run.rs:599 `axum::serve(listener, app)` → `app.into_make_service_with_connect_info::<SocketAddr>()`（additive：仅注入 ConnectInfo extension，路由零变化；local.rs 三处同步）；429 响应头语义复用；
- LDAP 密码失败路径不动（教义保留）。

### T5 C3：/api/me 自助面（server api/me.rs 新文件 + profile 页）

- `GET /api/me/tokens`：本人 token 元数据列表（label/created_at/expiry；**无 token 值/hash**——凭证等价物不出面，list_tokens 契约复用）；门 = authenticated（`AuthContext.user` 即本人解析，路径无参数无越权面）；超管也走同面（看自己）；
- `PATCH /api/me/profile` body `{display_name?, email?}`：本人编辑（`update_user_profile` 契约复用）；审计复用 `user.profile_updated`（actor=本人 vs 超管 PATCH /api/users/{u} 在 actor 字段天然区分；超管面保留不动）；LDAP 用户允许编辑本地列（密码面维持上游）；
- UI `/app/profile` 页（所有登录用户）：profile 两字段表单 + token 元数据表；MENU 工作台组尾加「个人设置」（非管理组——所有登录用户可见，common.js MENU 结构支持）。

### T6 C2：review 页批量操作（纯前端 review.js）

- pending 记忆段：行首 checkbox + 表头全选 + 底部批量条（选中 N 条）——「批量批准」（status=active）/「批量驳回」（status=archived）按钮 → `POST /api/memories/status-batch {ids, status, reason}`（上限 100 与 PAGE=50 对齐；部分失败逐条 toast 上报，恒 200 语义）；`confirmAction` 二次确认（danger 形态）；
- conflicts 裁决段保持逐条（非目标记档）；门不做前端预判（服务端 admin per-row 门为准，UI 按响应呈现——entities.js 同款）。

### T7 文档滚动 + 回标 + SDD 账本

- docs/api.md：REST 计数 + §1.7 stats invalidation/auth 段 + §1.9 `/api/me/*` 两路由 + 配置键三枚；
- docs/configuration.md：`[governance] auto_invalidate` / `audit_auto_confidence` + `[server] rate_limit_anon_per_min`；
- docs/architecture.md：§10 A5 边界行改写（人审积压 → 判据分流落地记档）+ 管线段 audit 置信门槛；
- docs/integrations.md：webhook/memory 事件面新增 `user.login_failed` / `memories.invalidated reason auto:*` 消费说明；
- docs/milestones.md + zh-CN：M101 行；backlog C1-C5 + A5 回标 ✅（C1 记「已达成-静态前端顺带」）；SDD 账本收口。

## 5. 测试设计

- **dream 单测**：auto_invalidate 门开/关双臂——decay 硬级直 Archived vs 现行为；feedback 全自动跳过 conflict 行 + 落款抑制（恢复后重扫不再隔离）；audit contradictory 置信门槛双臂（≥θ 自动/<θ 降级 unverifiable）+ prompt 缺 confidence 字段容错；
- **serve e2e**：/api/me 两路由（本人 200/越权无路径/未登录 401/LDAP 用户可编辑）+ status-batch 批量 UI 走的 REST 已有测试（不重做）+ stats invalidation/auth 段键形态 + anon 限流（配置开：无凭据连发超阈 429/带凭据不受影响/配置关零漂移）+ 节流事件（同指纹连发 401，窗内恰 1 条事件 + count 累计）；
- **dual_tests**：无新 store 契约（全部复用既有方法）——如 touch 落款读取需扩契约则按零缺省实现铁则补双实现；
- **UI 静态面**：profile.html/review.js/stats.js 键集守卫（zh/en parity）随动；
- **门槛**：test-all rc=0（PG 三库真跑）+ clippy -D warnings + fmt --check + accept-m3 全臂绿 → 合并 main。

## 6. 实施序

- T1 dream 全自动 + 落款抑制（行为核心，先落）
- T2 audit 置信门槛（依赖 T1 的 governance 策略结构）
- T3 stats 段（扫 T1/T2 的事件 reason 前缀）
- T4 认证失败审计 + anon 限流（独立，可与 T3 并行）
- T5 /api/me + profile 页（独立）
- T6 review 批量 UI（独立，最后——纯前端）
- T7 文档滚动 + 回标 + 账本
- 门槛全绿 → 合并 main
