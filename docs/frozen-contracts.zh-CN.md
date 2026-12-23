# 契约——重构期（2026-12-02 起）

[English](frozen-contracts.md) | 简体中文

> **权威变更**：灵台未发布；按裁定 D2（2026-12-02，见
> `docs/archive/specs/2026-12-02-lingtai-ddd-restructure-design.md`）原冻结条款全面
> 解除。本文件自此记录重构期的契约面与凭自身价值存续的设计裁定。旧冻结
> 文本见 git 历史。

## 门槛（每批）

1. `scripts/test-all.sh` rc=0（四段——workspace 测试 / examples / clippy / fmt；colima PG + LDAP 矩阵在位；2h 预算）、`cargo clippy
   --workspace --all-targets -- -D warnings`、`cargo fmt --all -- --check`、
   `scripts/accept-m3.sh` 绿。改动 `static/`、`/app`、`/static`、`/login` 路由或 OAuth 授权流时另跑
   `scripts/ui-verify.sh`（浏览器级；不进 test-all）。
2. **结构批行为零漂移**：批 1-13 搬移重组代码；可观测行为必须逐字节等价
   （既有测试照绿、语义不改）。测试**精简**只在批 14 按裁定 D3 进行。
3. wire 面（CLI 命令名、MCP 工具名、config 示例）按 spec §5 表以**预告性破坏**变更、
   绝不静默漂移：批 11 已落地 MCP 工具更名；批 12 将配置示例件转为全键参考配置、
   并将 serve crate 更名（lingtai-serve → lingtai-server——三处启动日志行随之
   变更；REST 路径/MCP wire/配置键/持久键逐字节不变）；CLI 命令名以批 13 落地的为准。
4. **预告性 wire 更正**（仅描述文本——工具名与参数形状不动）：2026-12-10——
   `skill_list` / `skill_read` 描述指向真实 CLI 命令 `lingtai generate --target
   skill-md`，替换豁免项 EX-4 保留的已退役词位 `lingtai gen`（architecture.zh-CN.md §10）——
   两个工具与该目标已于 2026-12-14 退役（见第 8 条）。

5. **预告性 additive 键与一处语义变更**（2026-12-13，`occurred_at` 批）：additive 键——`MemoryDto.occurred_at`（恒在）、`memory_add` / REST save / PATCH / upsert-by-source 的 `occurred_at`、版本快照第 13 键、镜像导出的 `occurred_at:`。形状不变的语义变更——`since` / `until` 改按业务发生时间（`occurred_at`，缺值行回落 `created_at`）过滤，此前是 `created_at`；`memory_search` / `memory_add` 的描述随改（仅文本）。

6. **预告性的登录面 additive 应答**（2026-12-13，失败登录限流批）：账号或客户端地址维度在窗内到阈值后，`POST /api/auth/login` 答 429 + `Retry-After` + `{error, retry_after_secs}`（缺省 15 分钟内 10 / 30 次，配了 `[auth.ldap]` 即生效；`0` = 该维度关）——既有端点上的新状态码，此前只处理 401/403/404/503 的客户端须把 429 当作稍后重试；表单面仍答 303。additive 审计形态：`user.login_failed` 新增 `reason:"invalid_credentials"` 的 payload（`username`、`ip`、`face`、`blocked_by`）。

7. **`GET /api/graph` 与 `/app/graph` 页摘除、三处配置与一个密钥位删除**（2026-12-14，奥卡姆批 C）：记忆边图谱（dream link pass、`memory_edges` 读写链、Apache AGE / Neo4j 查询投影）一步退役，同样不设弃用期、MCP wire 零变更——第 3 条的原则（wire 面只以预告性破坏变更、绝不静默漂移）并没有「摘除一条路由」的条款，故在此记为受认可的偏离，与下方批 B 的 MCP 破例同类。实体图谱路由不动：`GET /api/graph/entities` 路径不改（改名是纯涟漪），行为不变。同批删除三处配置——键 `storage.postgres.graph_backend`、`[storage.graph]`（含 `neo4j` 子表）与 `[dream.link]`——存量配置残留即启动失败并指名该键；**两份样例配置都带着 `graph_backend = "relational"` 与一段生效的 `[dream.link]`**。`/api/system/config` 的 `auth.secrets` 去掉 `neo4j_password` 位（照旧只回已配置布尔）。替代路径：记忆与记忆的邻接不再是产品面——实体图谱由 `GET /api/graph/entities`、`/app/entities` 与 `graph_hits` 块承载。`memory_edges` 表留在 schema 里停写不删；整表移除记欠账。记档：`docs/archive/specs/2026-12-14-occam-c-memory-graph-retire.md`。

8. **CLI 目标 `lingtai generate --target skill-md`、MCP 工具 `skill_list` 与 `skill_read` 退役，`[mcp] skills_supply` 缺省翻关**（2026-12-14，奥卡姆批 D）：procedural 记忆到 Agent 的通道收成「会话启动 hook 的 Skill 目录 + `memory_get` 读全文」一条，原生 MCP skills（`io.modelcontextprotocol/skills`）改为显式开启。MCP 工具十二件收到十件——调用 `skill_list` / `skill_read` 得到工具不存在；`--target skill-md` 被 clap 拒绝；缺省能力位不再广告 skills / resources / list_changed / subscribe，四个供给方法答 `method_not_found`，显式 `skills_supply = true` 即恢复。会话启动 hook 的两个目录块（Skill 目录、到期提醒）行首改为裸记忆 id，`lingtai skills` 与 `lingtai due` 的输出随之不再带 `lingtai-` 前缀。此前落盘的 `.claude/skills/lingtai-*` 目录不再有工具清理，已安装的 hook 副本在重跑 `lingtai install claude-code` 之前仍指向已删工具。替代路径与升级须知：`docs/integrations.md` §3.4、`docs/deployment.md` 的升级小节。记档：`docs/archive/specs/2026-12-14-occam-d-skill-channels.md`。
9. **两处配置删除、dream 抽查 pass 退役**（2026-12-15，奥卡姆批 F）：`[dream] audit_sample` 与 `[governance] audit_auto_confidence` 删除——存量配置残留即启动失败并指名该键（``unknown field `audit_sample` ``）。本批之前两份样例配置的 `audit_sample = 20` 都是生效行，照样例配出来的部署升级都会撞上（`audit_auto_confidence` 在两份里都是注释行）。抽查 pass 的判决器改到写入之前：encode 每条候选记忆入库前对照源段原文裁决一次（写入时校验），「相反且无更正」的候选落 pending 并落 `memories.added` 事件——该 kind 此前在 dream 侧没有生产者；`dream.encode` payload 新增 additive 四键（`check_checked` / `check_corrected` / `check_pending` / `check_errors`）。两种被处置的候选另在事件 payload 上新增 additive 键：换成更正的候选，其 `memories.approved` 行带 `check` / `check_reason` / `draft_body`；留审的候选，其 `memories.added` 行带 `check` / `check_reason`。`monitor.alert` 多一种规则取值 `encode_check_error_ewma`。`/api/stats` 的 dream 段仍恒六键（`audit` 自此恒为 `null`——设计裁定第 2 条）。REST 路径与 MCP wire 形状零变更；指标标签 `pass="audit"` 不再产生（由 `pass="check"` 取代），订阅了 `dream.audit` 的 webhook 不再触发。记档：`docs/archive/specs/2026-12-15-occam-f-write-time-check.md`。
10. **一批四处通告式破坏**（2026-12-16，奥卡姆批 H）：（a）`lingtai generate` 的 target 收到 `agents-md | claude-md` 两值——`--target cursor-rules` 与 `--target finetune-data` clap 拒绝（沿第 8 条 `skill-md` 先例）；`docs/recipes/finetune-bge-m3.md` 配方随管线移除（`memory import` 的 `.mdc` 读取面不动）。（b）`lingtai pull` 子命令移除——clap 拒绝；`client.shared_cache_dir` 键随之删除，客户端配置残留即加载失败并指名该键。（c）`GET /api/l0` 路由卸载（路由层 404），`[gen]` 段（`gen.l0` / `gen.l0_sessions` / `gen.l0_lines`）删除——服务端配置残留即启动失败并指名段名（**本批之前两份样例配置都带该段**）；`session_summary` 模块、`gen_cache` 读写契约与 `pass="l0"` 指标族随路由一并移除；`gen_cache` 表留 schema 不写（沿第 7 条 `memory_edges` 先例）。（d）`[dream] promote` 缺省翻 `false`——不失败，但缺省部署升级后不再自动晋升；`dream.promote = true` 一行开回，阶段短路但循环照跑。MCP `memory_add` 描述为纯文本变化：`type` 改可选、缺省 `episodic`（schema additive——显式 `type` 照旧可解析，无 wire 破坏）。升级须知见 deployment 文档的升级小节。记档：`docs/archive/specs/2026-12-15-occam-h-promote-generate-pull-l0.md`。
11. **预告性 additive 键与一处可空化**（2026-12-16，交接单团队池批）：additive 键——每个交接单 DTO（详情与瘦身列表行）与 `handoff.created` / `handoff.accepted` 事件 payload 上的 `to_team`（定向单为 `null`）。形状不变的语义变更——收件箱（`GET /api/handoffs?direction=in`、MCP `handoff_list`）开始包含发给调用者所属**团队池**的活跃单，且 `to_user` **可空**（未认领的池单答 `null`；认领物化它、改派改写它）。把 `to_user` 按非空字符串解码的 typed 客户端，对含池单的收件箱整体解码失败——这类客户端上 session-start hook 的交接单段会静默消失——typed 消费面须升级（schema 版本随之走 SQLite 28 → 29 / PG 29 → 30，升级须知见 deployment 文档）。记档：`docs/archive/specs/2026-12-16-handoff-team-pool.md`。
12. **`POST /api/capture` 加法键与 PreCompact hook 行为变更**（2026-12-16，压缩边界联动批）：transcript payload 加可选 `compact`（布尔，缺省 false）——为 true 时落库后写 dream_state 键 `wk:dream`，dream 调度循环取到即开一轮（原先只有定时轮）；CLI `session flush --enqueue` 加可选 `--compact`；`precompact.sh` 在输出索引前先登记当前会话。旧 serve 忽略 `compact`、旧 CLI 把 `--compact` 当未知旗标（hook 里已吸收），新旧混用安全；升级后须重跑 `lingtai install claude-code`。
13. **预告性 additive 键与只认人的置顶档**（2026-12-17，置顶记忆档）：additive 键——`MemoryDto.pinned`（恒在场、布尔；旧 wire 缺键读作 false）、PATCH 与 upsert-by-source 的 `pinned`（传 = 置值、不传 = 保留；`null` 视同不传）、列表查询参数 `pinned=true|false`（除 `source` 外可组合）、版本快照第 14 键 `pinned`、mirror 导出的 `pinned: true`（仅置顶时写、仅此格式读回）、用户导出 jsonl 的第 18 键。行为注记（wire 形态不变）——置顶目标上的提案不自动应用（自动审的域门槛排除置顶目标：MCP `memory_edit` / `memory_deprecate` 与 REST 提案路由在个人库里也恒留 pending，与团队 / 项目库、procedural 同类）；dream 不自动归档置顶行（等价对整对跳过；cross_check 的 supersede 降级 new_suspect；upgrade 的对账跳过原件——Rewrite 软失效联动不豁免）。`memory_edit` / `memory_deprecate` 的 description 加了一句 "Pinned memories, team/project libraries and procedural memories always need a human reviewer."（仅文本）。随置顶位而动的非 wire 面：会话启动 hook 的置顶段（带预算的全文注入；无置顶零噪音）与 CLI 动词 `lingtai memory pin` / `unpin` / `pinned`、`profile --exclude-pinned`。MCP 工具不带 `pinned` 入参——Agent 面看得见置顶档、置不了（持 `LINGTAI_TOKEN` 的集成可调 REST 面，与所有 REST 写面同一条边界）。记档：`docs/archive/specs/2026-12-16-bench-l-pinned-tier.md`。
14. **状态面的预告性 additive 键**（2026-12-18，批 N 四级 置顶前置条件）：`POST /api/memories/{id}/status` 多一个可选键 `expected_target_pinned`（布尔）——批准在途提案的知情确认前置条件。旧服务端忽略未知键（批准退化为「不带前置条件」）；新服务端对不带键的批准逐位同此前。不符答 409，提案与目标都不动；在「批准在途提案」以外的路径上带该键答 400。自动审的应用自此恒带「目标未置顶」，`sources` 带提案指针的行不再进写面的置信度自动批（恒留 pending；此行为已被第 15 条取代——这样的写入现在直接被拒）——applied 事件的 `target_pinned: true` 不出自两条内置自动路径——只来自它们之外的批准（知情确认是请求的属性，不是 actor 的属性；第 13 条的行为注记收紧而非改变：置顶目标上的提案不自动应用）。apply 事务还拒绝目标在别的 scope 的提案行（422）：批准权查的是提案行所在 scope，守卫让那个 scope 恒等于目标所在 scope。
15. **写面的预告性收紧**（2026-12-19，写面拒绝保留的提案指针批；同日由提案两族扩到整个 `lt:` 命名空间，见第 16 条）：`sources` 带保留指针的写入——以 `lt:` 打头的条目，含裸前缀与嵌套前缀——由「落库」改为拒绝（此前经 save 与 `memory_add` 落 pending，经 upsert-by-source 落 active 或并入既有行）。REST save 与 upsert-by-source 答 `400`，MCP `memory_add`（两形态）答 `invalid_params`——判定在工具层，`lingtai local` 网关不会像对上游拒绝那样把它包成 `internal_error`；文案点名该条目，零写入。upsert-by-source 在入口即拒，先于判存探测。PATCH 不受影响（沿用行上既有的 `sources`）。提案自动审不受影响：提案行只经 `propose_*` 出生。第 15 条之前落库的伪造行留在底账里不动：批准时仍被第 14 条的同 scope 守卫拒（422），且自第 16 条起读路径也按 scope 判——单开互斥与 `proposal_target_pinned` 回填都不再为它跨 scope 生效；剩下的只有它在本属主待审队列里的位置。
16. **`lt:` 命名空间整族保留——三处通告式 wire 变化与若干处形状不变的行为变化**（2026-12-19，写面保留 `lt:` 命名空间批）：（a）第 15 条的收紧由提案两族扩到整个 `lt:` 指针命名空间——`sources` 条目（REST save、两形态的 MCP `memory_add`）或 `source`（upsert-by-source）以 `lt:` 打头即答 `400` / `invalid_params`、零写入；裸 `lt:`、未知族与嵌套前缀同样被拒，判定是区分大小写的前缀匹配（`LT:` 是普通条目，条目中部带 `lt:` 的也是），文案为 `sources entry uses a reserved pointer prefix (the lt: namespace is system-owned): {entry}`，MCP 的判定在工具层，所以 `lingtai local` 网关同样答 `invalid_params`。命名空间系统专属——它的行只出自 capture、dream 各 pass 与 `propose_*`；领域咽口（`MemoryService::add` / `update`）仍只守提案两族，因为 dream 各 pass 经它落其余族。不随之变的：PATCH 不新增指针（沿用行上既有的 `sources`）、`lingtai memory import` 只写 `import:` 键（镜像条目原有的 `sources` 不上送）、`propose_*` 与 dream 各 pass 照常落指针行。（b）upsert-by-source 的 `source` 去空白后为空答 `400`（``parameter `source` must not be empty``）——空白前缀此前会命中全库；它的判存探测自此走静默查询（只是前缀相同的行不再被触）。（c）`source_view` 的 `kind:"memory"` 条目多一个 additive 键 `scope`（被指向行的 scope；仅被指向行在场时携带——旧 wire 缺键不受影响）。形状不变的行为变化：直连 `/mcp` 形态下超管与无身份会话的 `source_view` 下钻不再触被指向行的 `last_accessed_at`（此前会触）——回表走静默读，这两类身份又不进逐条判权，所以不再回表响读被指向行；有读权的普通用户下钻仍算每个被指向行一次访问，被拒的下钻什么都不触（直连形态先判完全部条目才响读）；网关形态不变（回表仍经 REST `GET /api/memories/{id}`）。同样形状不变的还有：第 15 条之前落库的伪造提案行在读路径上不再跨 scope 生效——单开互斥与 409 的 `existing_proposal_id` 只认目标所在 scope 的 pending 提案，`proposal_target_pinned`（单条与列表）对别的 scope 里的目标读作 `false`；REST 单条 GET 的缺省分支自此先判读权、通过才响读（被拒的请求不触任何行的 `last_accessed_at`；404 / 403 次序与成功应答不变）。不做数据迁移：存量伪造行留在底账里，只剩 pending 形态在本属主待审队列里的位置这一种效应（该 scope 的 admin 归档即清）。
17. **判权先于副作用 + recency 卫生——wire 零变化，若干处形状不变的行为变化**（2026-12-19，判权先于副作用的收尾批）：`last_accessed_at` 是 recency 信号，存储层取行有两个读口——响读（`get_memory`，会写它）与静默读（`get_memory_quiet`）。（a）要判角色的取行自此先静默读、判权通过后才响读——MCP 工具层的按 id 预检（`source_view` / `memory_edit` / `memory_deprecate` / `reminder_ack`）、`memory_get`、直连形态的提案取目标门，以及 REST 三条写面（`PATCH /api/memories/{id}` 与两条提案路由，共用取行门 `row_for_write`，按响读到的现 scope 复判）：被拒的请求不触任何行的 `last_accessed_at`，有权限的读取与编辑仍算一次访问；404 / 403 次序、写面的 404 应答体与所有成功应答不变。后端契约 `MemoryBackend` 多一个静默读口 `get_quiet`（共 18 个方法；直连形态走 `get_memory_quiet`，网关形态委托 `get`）。（b）直连 `/mcp` 形态的 `reminder_ack` 不再触目标行（此前经预检触——现在与 REST ack 同口径）。（c）维护性读自此走静默口——重嵌（内联与回填）、审阅队列的侧记忆快照（`GET /api/conflicts`）、dream 横向对账的近邻回表、图谱命中的溯源状态回表，这四处此前都是响读：配了 embedder 的部署里，带内联重嵌落库的行（REST save `POST /api/memories`——`lingtai local` 网关形态的 `memory_add` 与 CLI 的 `memory add` 写的就是它——直连形态的 MCP `memory_add`、REST upsert-by-source、dream 各 pass 的产物、批准应用的编辑提案）出生不再带 `last_accessed_at`（出生加成消失，直到被检索命中或被有权限地读取），跑回填不再抹平访问历史，列队列不再刷两侧行。仍写 `last_accessed_at` 的只剩：检索命中（引擎的异步回写——另有 REST `/api/search` 与直连形态 `memory_search` 回填 Dto 时的逐命中响读，已知冗余）、有权限的单行读取、有权限的编辑取行。（d）一处失败应答变了：`source_view` 下钻里只承担副作用的那次读失败时，直连形态照常返回聚合应答并记 warn，不再让整个调用以 `internal_error` 失败（其后的被指向行照常读）。不做数据迁移、不改写存量 `last_accessed_at`——旧的维护性读写下的时间戳原样留着。
18. **recency 定稿 + 检索回表静默读 + 保留期豁免按属主绑定——wire 零变化，三处形状不变的行为变化**（2026-12-20，recency 锚点定稿批）：（a）排序公式（`final = base × (1 + w_r·exp(−Δdays/τ) + w_c·conf)`）的 recency 项改从 **recency 锚点**起算——`last_accessed_at` / `created_at` / `modified_at` 里可解析的最晚一个（三者都不可解析的行无锚点、无 recency 项；`last_accessed_at` 仍只由真实访问写入，见第 17 条）——新写的行自带最强的一项、从写入时刻起衰减（此前在被访问之前一项都不带）；公式与缺省值不变；由预登记的五臂 A/B 定稿（LoCoMo 记忆臂：B 对 A 净 +6 / +9、B0 对 A +34 / +17，都越过噪声尺与随机带——testing.zh-CN.md §2.14）。（b）REST `GET /api/search` 的命中行回填收成一个静默读单点——逐命中取行不再写 `last_accessed_at`，该面上只有引擎的命中回写写它（应答形状不变；直连形态的 `memory_search` 仍逐命中响读——已知冗余，记后续账）。（c）转录保留期的「被引用」豁免按属主绑定：引用行（active）必须落在转录属主自己的 `personal:` scope 族（`personal:<owner>`，信任态 owner `default` 对应 `personal:<default_user>`，都可带第三段）；他人库与 `project:` / `team:` scope 里的引用不豁免任何转录——存量伪造行不删不改，从此只豁免自己属主的转录。上线后果：改过 `[dream] default_user` 的部署、或带存量跨属主 `lt:t:` 引用行的部署，升级后首轮清理会清掉此前被豁免的过期转录（不可逆）——先导出（`lingtai memory export --with-transcripts`；PG 形态用 `GET /api/export?with_transcripts=1`）。owner↔scope 映射单源下沉到 `lingtai_types::pointer`（`scope_of_owner` / `owner_of_scope_with_default`，dream 的同名函数转调）；存储契约的两个保留期方法加参 `default_user`（调度器传 `[dream] default_user`）。无配置键、无 wire 字段、无迁移。

19. **直连形态 `memory_search` 回填改静默读——wire 零变化，一处形状不变的行为变化**（2026-12-20，直连检索回填静默读批）：直连 `/mcp` 形态的 `memory_search` 经一个静默读单点（`hit_dtos`）回填命中行的 Dto，该面上命中行的 `last_accessed_at` 自此只来自引擎的命中回写——此前回填 Dto 的逐命中响读会对同一批行再写一次（第 17 条 (c) 点名的两个检索面上的冗余，第 18 条 (b) 收掉 REST 半边后留在直连面的那一半；在此闭合）。一处可观察的差别：该面上的访问时刻自此是尽力而为——引擎的异步回写落库时才落库，回写失败、或进程退出时还在队列里的那次访问会丢（改前请求成功即同步写上）。应答形状不变（`MemoryDto` 不带 `last_accessed_at`），可见性不变——回填取到的行都是引擎按调用方视图过滤过的命中，回填不复判 scope（与此前相同，与 REST `/api/search` 同口径）。不动：网关形态（它的 `search` 走 REST `/api/search`，自第 18 条 (b) 起已静默）与 `source_view` 对被指向行的下钻响读。无配置键、无 wire 字段、无迁移。记档：`docs/specs/2026-12-20-direct-search-quiet-backfill.md`。
20. **批量面的预告性 additive 键与失败项结构化码**（2026-12-20，批 N 十一级 审核页批准入口的知情确认）：`POST /api/memories/status-batch` 多一个可选键 `expected_target_pinned`（布尔）——语义同第 14 条，但只作用于「本次是批准在途提案」的条目（批里的行异构，其余条目忽略它、不报 400；不带键的批量与此前逐位相同）。带 `true` 即知情批准置顶行上的提案——提案应用、目标改写、置顶位不动；Web UI 的审核页把这类提案排除在批量外，所以用到它的是直接调用的调用方。`ok:false` 的项另挂 `code`（`forbidden` / `not_found` / `invalid` / `illegal_transition` / `stale` / `error`），`error` 原文不变——前端按 `code` 计数、不解析文案。Web UI：审核页的单条 / 批量批准自此带键（与详情页同一份知情确认），批量把目标置顶的提案排除在外。
21. **采集面的预告性收紧**（2026-12-22，批 N 十五级 采集面保留服务端自有的事件域）：`POST /api/capture` 的非 transcript `kind` 首个点分段落在服务端自有的事件域里（种类目录的域表——`memories` / `memory` / `dream` / …；按域表派生，目录里还没有的同域 kind 同样拒）时改答 `400`、正文 `{"error": "kind uses a reserved event domain (<域>): <kind>"}`（回显的 kind 截到 64 个字符，截了补 `…`）、零写入——对任何请求者一致，超管与无鉴权信任态也不例外。此前这类请求以请求者本人的事件落库，进审计列表、`/api/events`、Webhook 投递与 MCP 订阅通知。`kind="transcript"` 与域表之外的 writer 自有 kind 不变（比对逐字节——区分大小写与空白）。无配置键、无迁移：升级之前落库的伪造行留在底账里——审计行当线索、版本链当事实。记档：`docs/specs/2026-12-22-capture-kind-namespace.md`。
22. **Webhook 通配订阅按点分界——wire 零变化，投递面一处行为变化**（2026-12-22，批 N 十七级 Webhook 通配订阅按点分界）：订阅 `kinds` 里写成 `prefix.*` 的条目自此只匹配以 `prefix.` 开头的 kind。此前按字符串前缀匹配，订阅 `memories.*` 的端点会连带收到 `memories2.x` 这类 kind（采集面放行首段不在服务端自有事件域里的 kind）。请求与应答形状不变（`POST /api/webhooks`、`PATCH /api/webhooks/{id}`——kinds 条目原样落库），存量订阅不改写；点后缀仍可多层、空前缀（`.*`）仍是订阅全部、精确条目不动。要继续收此前被字符串前缀带进来的 kind：加它的精确条目、加它自己的 `prefix.*`、或把 kinds 清空（订阅全部）。没有配置键、没有迁移。记档：`docs/specs/2026-12-22-webhook-wildcard-dot.md`。
23. **向量行带内容哈希——wire 零变化，三处形状不变的行为变化**（2026-12-23，批 N 十九级 向量带内容哈希）：(a) 重嵌落库由无条件覆盖改为条件写——读行与落库之间该行被改写或删除就不写（嵌入调用的时长里两次内容写交错时，先写者迟到的向量不再盖掉后写者的）；`embed_memory` 的签名与「失败只告警」不变。(b) 回填（`POST /api/admin/embed-backfill` 不带 `force`、CLI `lingtai embed`、`search.backfill_secs` 调度器）除了补缺行，还重算带哈希且哈希对不上当前内容的掉队向量；响应形状与四个计数键不变（掉队行计入 `embedded` / `errors`）。(c) 升级前写入的向量行不带哈希，回填不重算——要清它们或让全库带上哈希，跑一次 `lingtai embed --force`。schema 版本 SQLite 30 → 31 / PG 31 → 32（停在旧版本的库被最低版本门拒开，手工配方见 [deployment.zh-CN.md](deployment.zh-CN.md) §4.3）；没有配置键。记档：`docs/specs/2026-12-23-vector-content-hash.md`。
24. **回滚面的预告性 additive 键与两处预告性收紧**（2026-12-23，批 N 二十一级 回滚的前置条件与服务端守卫）：(a) `POST /api/memories/{id}/rollback/{version_no}` 接受可选的 JSON 请求体 `{ "expected_latest_version": <整数> }`——调用方声明确认时看到的链上最新快照号；回滚事务在行锁之后、写回之前比对，不符答 `409`（`{"error": "memory <id> moved on: latest version is <实得>, expected <期望>"}`）且什么都不写。空请求体、`{}` 与键值为 `null` 同义于不带前置条件——不带键的请求行为与之前逐位相同。解不成这个对象的请求体（含非整数值）或负数答 `400`（`invalid rollback body: …` / `expected_latest_version must be a version number (>= 0), got <n>`），绝不静默当成「不带键」；`[5]` 这样的 JSON 序列与对象同义（serde 缺省，与其余带结构体请求体的端点一致）。(b) 会让已应用的提案行（带 `lt:edit:` / `lt:deprecate:` 指针、版本链上有保留 reason 快照〔`"proposal applied"`〕的行）离开归档态的回滚答 `422`（`proposal <id> was already applied: it is final and cannot be rolled back to a non-archived state (undo on the target row's version chain; a new change needs a new proposal)`），提案行、它的版本链与目标行都不动；回到该行归档态快照的回滚照常。此前端点会把这样一条行复活成在途提案、可以再被批准一次——只有 Web UI 不出入口。视图过期先答（`409`）。(c) 该路由现在读请求体：超过框架缺省 2 MiB 上限的请求体答 `413`、不回滚——此前该路由不读请求体，这样的请求照常回滚。无配置键、无迁移；Web UI 的「恢复」与「回滚到此版」都带键。记档：`docs/specs/2026-12-23-rollback-precondition.md`。


## 凭价值存续的设计裁定（勿轻易推翻）

1. **不设第三路检索**（真实语料 A/B，v4 devlog 冻结库：1342 记忆、8565 link
   边、混合形态、219 查询）：

   | 配置 | MRR | r@5 |
   |---|---|---|
   | 双路融合基线 | 0.8531 | 0.9725 |
   | 基线 + 图路（w=0.1） | 0.688（-19.4%） | 0.9450 |
   | 基线 + 图路（w=0.3） | 0.6888 | 0.9450 |

   两臂同伤、与权重无关——第三路 RRF 本身污染排序。据此，`[search]` 的
   `graph_weight` / `edge_weight_floor` 键、explain 的 `graph_rank` 键与
   `rrf_add_road` 均不存在。记忆边层已于 2026-12-14 退役（`memory_edges` 表停写不删）；实体图谱是唯一的图面。
   `graph_hits` 刻意在**排序之外**消费图。
2. **`/api/stats` dream 段恒六键**（encode / audit / upgrade / merge / decay / quality——保留为稳定消费面；原 accept-m7 五键锁自此承接，2026-12-08 additive 扩入 `quality` 键）。奥卡姆批 A（2026-12）起 `decay` 与 `quality` 已退役：两键保留在段内、恒为 `null`（不再从 events 回放）。2026-12-15（奥卡姆批 F）起 `audit` 同入此列——键保留、恒为 `null`、不回放。
3. **基线语义**（原 accept-m1）：save 返回 ULID（stdout 末行）；REST save /
   MCP `memory_add` 先落 pending，到达 active 只有三条路：(a) 人工批准；
   (b) 自动审政策——显式 `[governance] auto_approve_min_confidence`，或
   鉴权链未挂载（无鉴权部署）且该键未设时缺省注入 min=0.5；无判定器时
   置信度取缺省 0.5，故此形态下非 procedural 写入同调用内自动批
   （procedural 豁免；判定调用失败则留审）；(c) dream 四条自动批准管道直落
   active，安全网 = 版本链回滚 + 事件审计。
4. **双后端等价**：SQLite 与 PG 行为语义逐测试等价锁定。这是重构的安全网，
   保留。

## 已记录的 MCP wire 破例

MCP wire 铁则是「工具签名与参数形状不变；新能力走 additive 键」。以下是
对它的已记录偏离——本节三处，另加记在上方门槛清单第 8 条的一处（2026-12-14 批 D 摘除两件工具，与批 B 同种）：

- **`memory_search` 返回包络**：结构化输出原为裸 `Vec<MemoryDto>` 数组。数组
  顶层无法 additive 挂键，故包络对象化为 `{hits, graph_hits?,
  transcript_hits?, retrieval?}`（空值时键缺席而非给空值）。工具名、参数名、
  hits 条目形状不动；旧索引式消费者按 `.hits` 适配。
- **`memory_search` 参数 `since` / `until`**（可选，M99 加入；RFC3339 带时区，
  业务发生时间 `occurred_at` 闭区间——缺值行回落 `created_at`，2026-12-13 前为 `created_at`，与 REST `/api/search` 同语义）。
- **MCP 工具十四件收到十二件、REST 路由减两条**（2026-12-13，奥卡姆批 B）：`memory_feedback`、`session_capture` 两个工具与 `POST /api/feedback`、`GET /api/feedback/summary` 两条路由一次摘除，不设弃用期。上方铁则——「工具签名与参数形状不变；新能力走 additive 键」——规定的是既有工具如何演进，并没有「摘除工具或路由」这一种变动，故在此记为受认可的破例。替代路径：发现记忆有误或过时走 `memory_edit` / `memory_deprecate`（门禁提案，人工审批；批 E 起个人库提案改走与新增写入相同的自动审）；会话原文采集走 REST `POST /api/capture`（`lingtai session ingest` 与会话结束 hook 都经此投递）。同批 `/api/stats` 去掉 additive 的 `feedback` 段与 `auto_review.feedback_rejected`（`invalidation.by_feedback` 保留为历史读数——它回溯的是历史事件）；三个配置键 `[dream.feedback]`、`search.exposure_log`、`governance.auto_invalidate` 删除——存量配置残留即启动失败并报出键名。记档：`docs/archive/specs/2026-12-13-occam-b-feedback-retire.md`。
