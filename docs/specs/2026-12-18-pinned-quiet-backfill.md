# 批 N 三级：单条 GET quiet 回填目标置顶位 + 应用提案审计带置顶位

> 状态：规格与计划（2026-12-18 开工；基线 main `419c6f1a`；分支 `pinned-quiet-backfill`）。
> 来源：批 N 二级规格 §六 后续账两条——「单条 GET quiet 回填目标置顶位」（F-4 根治）与「应用提案的审计事件带『目标当时已置顶』位」（F-11）；出处 `docs/archive/specs/2026-12-17-webui-pinned-followups.md`。单批无姊妹。

## 一、事实（开工前核实；行号对 `419c6f1a`）

1. **单条 GET 缺省分支**（`crates/lingtai-server/src/api/memories.rs:80-86`）：`st.lt.get(&id)` → `MemoryService::get`（`lingtai-memory/src/service.rs:506`）→ `store.memories().get_memory(id)`，命中刷 `last_accessed_at`；响应 `Json(to_dto(&m))` 纯 DTO。`?at=` 分支走 `get_memory_as_of`（quiet），在 DTO 之上 additive 组装 `as_of` / `as_of_version`。
2. **`proposal_target_pinned` 只在列表面回填**（`api/memories.rs:931-951`）：`memories_by_ids` 批取目标行 `pinned`，目标已删按 `false`，普通行不带键。DTO 字段 rustdoc（`crates/lingtai-mcp/src/lib.rs:109-114`）记「仅 REST 列表面在提案行上携带，其余面恒缺席」。
3. **详情页两次自取目标行**（`static/js/memory-detail.js:164-167` 加载时、`:333-338` 弹框前重取），都是目标行的缺省 GET——各触一次目标行 recency（批 N 二级 §三 记档未根治）。
4. **quiet 读是既有契约方法**：`get_memory_quiet`（`lingtai-store/src/backend/trait_def.rs:23`，`anyhow::Result<Option<Memory>>`）不触 `last_accessed_at`，行不在答 `Ok(None)`。
5. **应用提案唯一非测试调用点** = `MemoryService::set_status` 的 apply 分支（`service.rs:207-246`）——自动审与人工批准同经此处。两后端 `apply_memory_proposal` 的三条 UPDATE（edit 改写 / deprecate 置 conflict / 提案行归档）都不动 `pinned` 列，返回的是事务内重取的目标行 → 返回行的 `pinned` 即「应用时目标的置顶位」，零额外查询、无读写间隙。
6. **applied 事件 payload = `{proposal_id, target_id, actor}`**（`service.rs:229-232` 与 `:238-241`）；消费面全部按键取值——`lingtai-memory/tests/proposals.rs`（`["target_id"]` / `["proposal_id"]`）、MCP `event_memory_ids`（宽容提取，`lingtai-mcp/src/lib.rs:577-579` 注释列键域）、webhook / 订阅面按 kind 路由。无精确形状断言。
7. **置顶门只在自动审的判定时刻**（`lingtai-memory/src/proposal_review.rs:52`）：置顶目标上的提案不自动应用、恒留人审 → applied 事件上 `target_pinned: true` 实践中都来自人工批准。〔终审 F-1 补核〕门面的 `review_proposal`（`lingtai-memory/src/facade.rs:318-369`）先 quiet 读目标判自动审域、再调判定器（edit 提案配了判定器时是一次 LLM 调用）、再 `set_status(…, "auto")` 走 apply——判定到应用之间目标被置顶，会出 `actor = "auto"` 且 `true`，窗口是判定调用的耗时。筛选以 `actor` 判别（`target_pinned && actor != "auto"`）。
8. **列表面回填不经目标的 scope 门**（置顶位一比特，提案行本身已带目标 id）。
9. **测试夹具**：`authed_test_app(dir, token) -> (Router, Arc<Lingtai>)`，库文件 `dir/lingtai.db`；server tests 有直连库先例（`crates/lingtai-server/tests/serve.rs:5821`）。`lingtai-memory/tests/proposals.rs` 有 `pin` / `events` / `active_of` / `patch` 助手（`:695` / `:234` / `:214` / `:36`）。
10. **ui-verify 置顶面段**（`scripts/ui-verify/suite-pages.cjs`）：8b 证「页面加载后目标才置顶 → 弹框前重取跟上」（`:487-499`）；8c 的重入断言扣的是**目标行** GET（`:515` `**/api/memories/${tTarget2}`）。
11. **文档现行句**：api 两语 `:116`（「单条 GET 不带该键」「前端自行 GET 目标行，会触目标行的 recency」）、architecture 两语（`:756` / `:830`「根治待服务端在单条 GET 上 quiet 回填」）。
12. **MCP rest 形态是单条 GET 的另一个消费方**（任务 1 审查发现）：`RestBackend::get_graded`（`crates/lingtai-mcp/src/rest.rs:347`）转发 `GET /api/memories/{id}` 并把响应反序列化为 `MemoryDto` 原样返回——`memory_get` 工具与 `source_view` 的记忆指针分径共用；direct 形态的 `to_dto`（`direct.rs:337`）把 `proposal_target_pinned` 恒置 `None`。批 N 的列表键从未经 rest 形态透传（rest 列表取数恒带 `status=active` 过滤，提案行不出现）；单条 GET 无过滤——回填后 rest 形态会把键带进 MCP 响应，与 direct 形态首次分歧。

## 二、设计

零 schema、零新依赖、零 i18n 键。

1. **服务端单条 GET 回填**（`api/memories.rs` 缺省分支）：行带提案指针即在 DTO 上 additive 回填 `proposal_target_pinned = Some(目标行 pinned)`；目标经 `get_memory_quiet` 读（不触目标行 recency），行不在按 `false`；读失败走 `error_response`（与列表面同口径）。非提案行不带键；`?at=` 分支不带键（历史读不附现值）。提案行自身的 recency 照旧（打开详情页 = 访问这一行）。
2. **审计位**（`service.rs`）：`memory.edit_applied` / `memory.deprecate_applied` payload additive 加 `"target_pinned": mem.pinned`（`mem` = apply 返回的目标行，事实 5）。含义是「应用时目标已置顶」——不严格等于「人工越过置顶保护」（事实 7 的窄窗口）。
3. **详情页撤自取**（`memory-detail.js`）：加载时不再 `GET` 目标行，直接用服务端回填；弹框前重取改读**提案行自身**（`GET /api/memories/{id}`，带 quiet 回填）——拿到现值且不再触目标行 recency；让位守卫、重取失败沿用加载时的值、文案与 danger 判定都不变。
4. **rustdoc 随动**：DTO 字段注释、handler 注释、MCP `event_memory_ids` 的键域注释。
5. **测试**：server 集成一个（回填 true / false、目标行 recency 不动、`?at=` 不带、普通行不带、目标行不在按 `false`）；memory 集成一个（两类 applied 事件带位）；ui-verify 改一处扣取对象 + 加两条断言（详情页全程不请求目标行——带正向对照：提案行自身被读两次；8b 的反向用例：加载后目标取消置顶则弹框前重取后文案回落、danger 解除）；wiremock 集成一个（rest 网关不透传）；direct 侧既有 `memory_get` 提案行用例加一条「不带键」断言（终审修复轮——两形态同 wire 两侧都钉住）。
6. **rest 网关不透传**（修复轮，事实 12）：`get_graded` 解码后置 `proposal_target_pinned = None`——「MCP 两形态同 wire」由实现层保证，不依赖 serve 回不回该键；wiremock 测试钉住（带键的提案行响应经网关后键缺席，提案两键照常解出作对照）。

**不做的（YAGNI）**

- 弹框前重取发现提案行已不在途（被别处批准 / 驳回）的专门处理——沿用现状（批准由服务端 422 报错），记后续账。
- MCP direct 面 `get` 的回填——MCP 面零变化。`?at=` 分支的回填。
- 归档的提案行（已应用 / 被驳回）仍回填（与列表面同口径「带指针即回填」）——前端 `isLiveProposal` 决定不渲染，服务端不做状态判断。

## 三、边界

- 置顶位是读提案行那一刻的现值快照；弹框前重取再取一次。
- 目标读取不经 scope 门（事实 8 同口径）：能读提案行的人看得到其目标的置顶位。
- wire additive：只有带提案指针的行在 REST 单条 GET 缺省路径多一键；PATCH / search / due / MCP / `?at=` 面零漂移。
- 事件 payload additive：现有消费面按键取值，无精确形状断言（事实 6）。
- **MCP 面零漂移的口径**：direct 形态恒 `None`；rest 形态在网关处剥离（serve 回填也会被剥掉）。MCP 面没有消费该键的需求——按消费面扩位，不为「形态一致」把键扩进 MCP（事实 12）。

## 四、验收与门

- 全量门（Rust 面动了）：`scripts/test-all.sh`，容器前置（`lingtai-pg17-all`、`lingtai-openldap-test`）。新增三条集成测试计入校准：2440 + 3 = 2443（服务端回填、事件置顶位、rest 网关不透传），目标数 99 不变（落在既有三个测试二进制里）。
- 浏览器级：`scripts/ui-verify.sh --form both --suite all`（`static/` 与 `scripts/ui-verify/` 动了）；pages 每形态 109 → 111（新增两条断言，不新开页上下文）；全套 641 → 645。〔执行订正：首稿写 110 / 643——终审修复轮加了 8b 的反向用例〕
- 验收 accept-m3：零存储契约、零 schema，全量门已含两后端等价矩阵——沿批 N 的口径免补跑。
- 变异核验（实测六处，每处还原后哈希一致）：摘掉服务端回填（重建二进制）→ 每形态三条红（带「目标已置顶」tag / 批准确认点明置顶态且 danger / 8b 弹框前重取跟上）；前端重取改回回查目标行 → 「不请求目标行」红（其后 8c 以超时中止——次生效应，见计划执行订正）；目标读换成刷 recency 的 `lt.get` → recency 断言红（目标行 `last_accessed_at` 差 322 微秒）；deprecate 事件摘掉置顶位 → `false` 态断言红；direct 的 `to_dto` 回填置顶位 → direct 侧「不带键」断言红；前端改成只在 `true` 时落值 → 8b 反向用例红。
- docs 两语随动：api `:116`、architecture 置顶面句、testing 读数校准句、milestones 本批行、specs 索引。
- 停在合并确认点；不推送。

## 五、业界对标（仓库主人用「对比业界成熟做法」检验设计）

- **资源表示自带派生位、省掉客户端逐条回查**：成熟 REST 面在资源 JSON 里直接给派生状态（GitHub REST 的 issue 对象带 `locked`，PR 对象带 `merged` / `draft` / `mergeable`——整分支终审取一手文档核实：2026-12-18，docs.github.com REST 参考），客户端不必为每个引用对象再发一次请求——本批把置顶位并进提案行自身表示，撤掉前端对目标行的回查。产品细节**已核**。
- **越权保护被人工越过时留痕**：受保护对象上的绕过操作在审计流里单独可查（GitHub 受保护分支的管理员绕过、Cloudflare 审计日志的 bypass 记录）——本批让 applied 事件带 `target_pinned`，让「这批人工批准里哪些动了置顶行」可回溯（`target_pinned && actor != "auto"`）。它是最小形态，可查性偏弱：`/api/events` 只按 kind 筛、审计页摘要把 payload 截到 60 字符（末尾的这个键通常被截掉）——记后续账（§七）。产品细节为**推断**（受保护分支的管理员绕过、Cloudflare 审计日志的 bypass 记录未取一手文档）。
- **知情确认要带前置条件**（终审 F-8）：把确认时看到的状态带进写请求（HTTP 的 `If-Match`、Kubernetes 的 `resourceVersion` 这类 precondition——**推断**，未取一手文档），服务端不符就拒，才能把「裁决时所见即所改」做实。本批的弹框前重读只把窗口从「加载 → 点击」缩到「重读 → 确认」；置顶位没有前置条件。记后续账（§七）。
