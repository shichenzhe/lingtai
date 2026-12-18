# 批 N 三级：单条 GET quiet 回填目标置顶位 + 应用提案审计带置顶位

> 状态：已合入本地 main（2026-12-18，合并提交 `8e90730b`，未推送；同日开工，基线 main `419c6f1a`；分支 `pinned-quiet-backfill` 尖端 `80869c11`，代码尖端 `dbd46e0b`）。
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
- **人工裁决动到受保护的置顶行时留痕**：受保护对象上的绕过操作在审计流里单独可查（GitHub 受保护分支的管理员绕过、Cloudflare 审计日志的 bypass 记录）——本批让 applied 事件带 `target_pinned`，让「这批人工批准里哪些动了置顶行」可回溯（`target_pinned && actor != "auto"`）。它是最小形态，可查性偏弱：`/api/events` 只按 kind 筛、审计页摘要把 payload 截到 60 字符（末尾的这个键通常被截掉）——记后续账（§七）。产品细节为**推断**（受保护分支的管理员绕过、Cloudflare 审计日志的 bypass 记录未取一手文档）。
- **知情确认要带前置条件**（终审 F-8）：把确认时看到的状态带进写请求（HTTP 的 `If-Match`、Kubernetes 的 `resourceVersion` 这类 precondition——**推断**，未取一手文档），服务端不符就拒，才能把「裁决时所见即所改」做实。本批的弹框前重读只把窗口从「加载 → 点击」缩到「重读 → 确认」；置顶位没有前置条件。记后续账（§七）。

## 六、执行轨迹与门（收口记档；账本 `.superpowers/sdd/2026-12-18-pinned-quiet-backfill/progress.md` 不入库）

**执行轨迹**（2026-12-18）

- 规格+计划 `8e2db648`。两个任务的实现由控制器用干跑产物直接落提交（裁定：实现者 = 控制器，审查照常独立派）——计划里的 37 个代码块先经干跑脚本机械套到「`git archive HEAD` 导出的干净树」上（逐锚点整行恰一次、套用后 20 条断言、产物过 rustfmt 与 JS 语法门），工作树文件与产物逐字节相同才提交。干跑抓到计划缺陷 4 处（断言消息超过 `fn_call_width` 的 rustfmt 稳定形态）；干跑脚本自身缺陷 6 处逐个修掉后才有真读数——首轮「tests 通过」是 `put` 丢新文本造成的假通过。
- 任务 1 `7d28e0e6`（服务端回填 + 审计位 + 两条集成测试）：先红（两条新测试均 `left: Null`）后绿；运行期显形一处——测试最后一段直连库先删 `memories` 行被 `memory_versions` 外键拒，改照真实抹除的顺序（先删版本链再删行）；变异两处（目标读换成刷 recency 的读 → recency 断言红，差 322 微秒；弃用事件摘掉置顶位 → `false` 态断言红）。
- 任务 2 `d51448a4`（详情页撤自取 + 浏览器级断言）：页面套件 221 / 221；变异两处（服务端摘回填 → 每形态三条红；前端重取改回回查目标行 → 新断言红，其后 8c 以超时中止的次生效应）→ 8c 加注释护栏。
- 任务 1 审查（sonnet）**Approved**；Minor 1 条被控制器提级处理——MCP rest 形态会把新键透传进 MCP 响应（事实 12）→ 修复轮 `6447232d`：rest 网关解码后置 `None`，wiremock 测试先红（`left: Some(true)`）后绿。
- 任务 2 审查（sonnet）**Approved**；Minor 2 条为报告完备性，不动代码。
- 整分支终审（opus）：**可以停在合并确认点**——Critical 0 / Important 0 / Minor 9，全采纳 → 修复轮 `dbd46e0b`：审计位措辞收窄（F-1）、两形态两侧都钉住（F-3）、浏览器级两处补强（F-4）、三处注释订正（F-2 / F-5，顺带把 `get_memory` 的 rustdoc 由 12 行压到 6 行）、规格与计划读数同步（F-6）；F-8 / F-9 记后续账。定向验证：direct 新断言经变异「direct 回填置顶位」验红；页面套件 223 / 223；变异「只在 `true` 时落值」→ 反向用例红。
- 定向复审（sonnet，范围 `d51448a4..dbd46e0b`）：**十条全部 ADDRESSED，可停在合并确认点**；新问题 Critical 0 / Important 0 / Minor 1（拟写入文档的一句有歧义，落盘前已改）。
- 裁定全账在账本（R-1 … R-10）：实现者 = 控制器；目标读失败走 500；`?at=` 不回填；重取读提案行自身；「目标行不在」的造法；归档提案行仍回填；rest 网关不透传；两条报告完备性 Minor 不动代码；终审九条全采纳；复审 Minor 改文档文本。
- 过程教训：① REST 端点回填新键前要普查转发它的网关通道（任务 1 审查抓到 rest 透传——计划的事实核查漏了「单条 GET 的全部消费方」这一层）；② 审查在跑时不在同一检出上做变异（本轮并行过一次，靠给审查者发说明兜住）；③ 干跑脚本自己的缺陷要先于计划缺陷排查（`put` 丢文本造成过假通过）。

**门**（代码尖端 `dbd46e0b`）

- 全量门 `scripts/test-all.sh`：**2443 通过 / 0 失败 / 99 目标**，ALL PASS，382 秒（共享 PG 测试库与 LDAP 真库在跑；编译 warning 0）。= 批 N 二级合并点校准 2440 + 本批 3 例（服务端回填、事件置顶位、rest 网关不透传），目标数不变。
- 浏览器级 `scripts/ui-verify.sh --form both --suite all`：**645 / 645**（pages 111 / oauth 59 / console 152 × 两形态 + 沙箱自检 1；批 N 二级的 641 + 本批两条新断言 × 两形态）。
- 验收 accept-m3 不跑：零存储契约、零 schema，全量门已含两后端等价矩阵（沿批 N 的口径）。
- 变异六处见 §四。

**合入记档**（2026-12-18）

分支 `pinned-quiet-backfill` 尖端 `80869c11`（代码尖端 `dbd46e0b`），以 `--no-ff` 合入本地 main：合并提交 `8e90730b`（父 = main `419c6f1a` + 分支尖端），合并树与分支尖端树逐字节相同（`git merge-tree --write-tree` 预演与合并后各核一次）。**合并点门禁按面等价口径采纳**：全量门 2443 / 0 / 99 与 ui-verify 645 / 645 取自代码尖端 `dbd46e0b` 上的实跑，其后两笔（`80869c11` 收口记档与合并提交本身）只动 docs；accept-m3 免补跑。合并前本批的工作树与构建缓存已被清理（分支对象保留，合并不受影响）。不推送。

## 七、后续账（未开工）

- **带前置条件的知情确认**（终审 F-8）：置顶位没有前置条件，弹框前重读只把「确认时知情」的窗口从「加载 → 点击」缩到「重读 → 确认」。成熟做法是把确认时看到的状态带进写请求——status 请求体带可选的 `expected_target_pinned`，apply 事务内已经重读目标行，不符答 409（HTTP `If-Match` 一类的 precondition）。成本低，能把「人工裁决必须知情」做实，也让审计位闭环；建议作为置顶面的下一批首选。
- **审计位的可查性**（终审 F-9）：`/api/events` 只按 kind 筛，`target_pinned` 要调用方自己过滤 payload；审计页摘要把 payload 截到 60 字符（`static/js/audit.js:29`），排在末尾的这个键通常被截掉。业界的 bypass 留痕一般做成可筛选的一等信号。
- **自动审「判定到应用」的窄窗口**（事实 7）：apply 事务内重读目标后若发现已置顶且 `actor == "auto"`，可拒并退回人审——审计位让这个窗口第一次可见。
- **「仅 REST 面」键的投影单点**（终审 F-3 的第二个选项）：两形态的投影规则现在分散在 `direct::to_dto` 与 `rest::get_graded` 两处，靠「记得加一行」维持（本批任务 1 审查就漏过一次）。出现第二个此类键时，把剥离做成 `MemoryDto` 上的投影方法，direct 与 rest 共用。
- **8c 重入断言的运行期守卫**：扣取对象与弹框前重取的 URL 对不上时是超时中止而不是清晰的红（已加注释，未加「扣取生效」前置断言）。
- 弹框前重读发现提案行已不在途（被别处批准 / 驳回）的专门处理——沿用现状（批准由服务端 422 报错）。
- 回填的目标读失败是否降级为不带键（现为 500，与列表面同口径）——两面一并考虑。
- 批 N 二级规格 §六 其余条目仍开：审核面其余批准入口的同等可见性（快捷批准 / 批量批准 / 裁决键盘流，要新 i18n 键）、deprecate 提案的动词、归档提案行「启用」按钮是 422 死路、归档提案行缺「已应用」标注、预弹框请求无超时 / busy 态、`.side-h` 可选 `flex-wrap`。
