# 写面拒绝保留的提案指针（批 N 五级）

> 状态：已合入本地 main（2026-12-19，合并提交 `e86ca1b1`，父 = main `4442320d` + 分支尖端 `fd61a7ac`；未推送；合并点收口记档见 §六「合入记档」）。2026-12-18 开工，基线 main `4442320d`，分支 `write-face-pointer-guard`，实施计划 `docs/archive/plans/2026-12-18-write-face-pointer-guard.md`。

批 N 四级在 apply 事务里关掉了「跨 scope 伪造提案行被本 scope 批准后改写别处记忆」的越界面，并把「写面入口拒绝保留指针前缀」记为后续账置顶。本批做这一条：提案行只能经 `propose_*` 出生，写面不再能造出提案行。

## 一、事实（落笔前逐一核过；行号取自基线 main `4442320d`——本批自己插入的行会让尖端行号后移）

1. 提案行由 `sources` 里的指针前缀唯一判定：`lingtai_types::model::{EDIT_PROPOSAL_POINTER_PREFIX, DEPRECATE_PROPOSAL_POINTER_PREFIX, proposal_kind_of}`（`crates/lingtai-types/src/model.rs:292-358`）。`proposal_kind_of` 对裸前缀（空 id 残形）与嵌套前缀（一条目里两个前缀相叠）答 `None`——按它判会漏掉这两种形态，写面须按**前缀**拒。（`proposal_kind_of` 注释里的「双前缀」另有所指——两条目各命中一族；本批一律称单条目相叠为「嵌套前缀」，终审 Minor M-2。）
2. 合法提案行只有两个构造位：`propose_memory_edit` / `propose_memory_deprecation`（两后端；提案行 `scope = target.scope`）。批 N 四级的终审与定向复审核过，本批不重核。
3. 所有写面的加行汇于 `MemoryService::add`（`crates/lingtai-memory/src/service.rs:66`）：门面 `Lingtai::add` / `add_reviewed`（`facade.rs:213` / `:223`）← REST save（`api/memories.rs:159`，经 `st.mcp.backend.add`）、MCP `memory_add` 两形态（`mcp/src/lib.rs:1012`、`direct.rs:261` / `:727`）、upsert-by-source 新建臂（`api/memories.rs:1280`）、dream 五处。生产里的 CLI 不直接调门面（初稿把 `local` ×4、`list_active`、`embed` 列为写面，不对——终审 Minor M-7）：`lingtai memory add` 经 MCP 后端（`sources` 恒空），`lingtai local` 是网关；源文件里 `lt.add(` 的其余调用点全在 `#[cfg(test)]` 模块里。
4. 会改 `sources` 的编辑面只有一个：upsert-by-source 的更新臂（`api/memories.rs:1206-1209` 把 `req.source` 并入后走 `lt.update`）。REST PATCH 沿用旧 `sources`（`:271`）；`update` 的其余调用方是 dream 的 profile 更新，不涉及提案指针。还有一处不经 `update` 却会整体改 `sources` 的（终审 Minor M-7 补）：rollback（`facade.rs:269` → `MemoryService::rollback` → 存储层 `rollback_memory`，快照整体覆盖）——它只能恢复该行历史上带过的值：守卫之前落库的伪造行回滚后仍是伪造行（批准由 apply 守卫拦），写面新行回滚不出保留指针。
5. 写面对 `sources` 不校验保留前缀：现状可经 REST save / MCP `memory_add` / upsert 造出指向任一 id 的伪造提案行。改不了别处的记忆（批 N 四级的 apply 同 scope 守卫），但留四种旁效：留在本人待审队列；单开互斥不看 scope，堵住目标的合法提案；404 / 422 之差可探测 id 是否存在；单条 GET 的 `proposal_target_pinned` 回填读目标不看 scope（1 bit）。
6. 测试面的涟漪（普查更正）：`lt:edit:` / `lt:deprecate:` 的字面量与常量名在测试里共 84 处，其中经写面造指针行的只有 `crates/lingtai-memory/tests/proposals.rs` 的两条——批 N 四级自己加的 `reviewed_add_with_proposal_pointer_stays_pending` 与 `forged_cross_scope_proposal_is_rejected_on_approve`。其余是 `propose_*` 合法流程的断言或纯函数用例；存储层用例在服务层之下，不受影响。批 N 四级规格 §七-1 写的「mcp（`lib_tests.rs` 19 处、`tests/direct.rs` 9 处等）与 server 测试多处用指针造数据」是按字面量计数得出的，不实。
7. 错误映射：`CoreError::Invalid` → REST 400（`api/mod.rs:379`）、MCP direct 形态 `invalid_params`（`err_data`，`mcp/src/lib.rs:514-521`）。**网关形态不然**（初稿写「映射现成」，只核了 direct——整分支终审 I-1 抓到）：`RestBackend` 把上游非 2xx 包成 anyhow 错误，`err_data` 落 `internal_error`；所以判定另加在工具层（§二-8）。
8. 没有能带上保留指针的导入面：`lingtai memory import`（他牌记忆 / rules 导入）是 REST 客户端，逐条走 upsert-by-source，source 键由 CLI 机器生成为 `import:<fmt>:<rel>#<n>`（`crates/lingtai-cli/src/cli/commands/memories/import_mem/mod.rs`），文件里的 `sources` 上不了送；导出只有出向；备份恢复在库层，不经 `add`。`integrations/` 与 `crates/lingtai-dream/` 对两个前缀零引用，dream 各 pass 的 `sources` 都是机器生成的前缀（`lt:promote:` / `lt:e:` / `lt:t:` / `lt:profile:`）。

## 二、设计

1. **类型层单点**：`is_reserved_proposal_pointer(&str) -> bool`（按前缀判定）、`reserved_proposal_pointer(&[String]) -> Option<&str>`（返回命中条目）、`reserved_pointer_msg(&str) -> String`（拒语文案，协议层英文）。
2. **创建咽口**：`MemoryService::add` 落库前拒（`CoreError::Invalid`）——所有写面一并覆盖，新增写面天然在内。
3. **编辑咽口**：`MemoryService::update` 拒「旧值里没有的保留提案指针条目」（静默读旧值只为比对，不触行 recency；旧值自带一个、再新增另一个也拒，点名新增的那条）；旧值自带的照常保留——合法提案行的 PATCH 经 `update` 沿用旧 `sources`。
4. **upsert-by-source 入口 fail-fast**：`source` 是保留指针即 400，先于判存探测。探测按 source 前缀扫全库，不先拒会多出一条「某 source 上有没有别人的在途提案」的旁路（以 `lt:edit:<id>` 为 source 探测，命中别的 scope 的行答 403、否则 400）。
5. **删一段不可达代码**：`add_reviewed` 里「带提案指针的行留 pending」的守卫（批 N 四级加）——`add` 先拒，它不再可达。
6. **存量伪造行不动数据**：批准仍由 apply 事务的同 scope 守卫拒（422）。
7. **wire 变化**：`sources` 带保留指针条目的 save / `memory_add` / upsert，由「落库（save 与 `memory_add` 落 pending、upsert 新建臂落 active 或并入既有行）」变为 400 / `invalid_params`，文案点名该条目。
8. **工具层同答**（终审 I-1）：`MemServer::memory_add` 在调后端之前用同一对函数判定，命中即 `invalid_params`——`lingtai local` 网关与 direct 形态同答；顺带让带保留指针的长正文不再先花一次抽取调用（终审 Minor M-6）。领域咽口保留作纵深。次序同 REST save：授权门在前。REST save 不经工具层（处理函数直达 `st.mcp.backend.add`），所以 `DirectBackend::add` 入口另有一道同样的判定——先于抽取与置信度判定（定向复审 Minor-5：此前 REST save 仍先花一次判定调用才 400）。

## 三、边界

- 只拒两个提案指针前缀；`lt:t:` / `lt:e:` / `lt:promote:` / `lt:generalize:` / `lt:` 与普通串照常。**只保留提案两族是本批的范围裁定，不是「其余族伪造无害」**（终审 Minor M-9 的初稿写成了后者，定向复审 Important-1 订正）：其余 `lt:` 族在 dream 与合规面有**不看 scope 的按前缀消费位**，伪造它们能产生跨 scope 效应——`lt:e:<他人原件 id>` 让升格轮归档他人 active、未置顶的 episodic 原件（`upgrade.rs` 的 `reconcile_archived`；承载行自身须是 active 且 semantic——落 pending 的写入够不着，现实的出生路径是 upsert 送 `type=semantic` 或自动审）；升格 / 晋升 / 泛化的判重探测会被任意 scope、任意状态（pending 即可）的伪造指针挡住，该原件不再被蒸馏或晋升；`lt:profile:<用户>` 让画像轮的单键探测先探到伪造者的行并把它当作既有画像条目更新——落点迁到目标用户的 scope、正文换成模型给目标归纳的（只在目标尚无画像件、或伪造行 id 更小时才轮到它）；承载行已被归档时更新被拒，整轮画像在该 owner 处中止、每轮重演；`lt:t:` 指针让他人该 session 的转录豁免保留期清理（SQLite 上不要 `lt:t:` 前缀的 session 形态同样算）。这是基线既有的提权面，本批零回归、也没有收它；处置记 §七置顶（消费位加属主过滤；写面是否整族保留 `lt:` 交仓库主人裁定）。指针回溯面（检索的事件日期面、转录指针读）按承载行属主 / 请求者收窄，不在此列。
- 存储层 `add_memory` / `update_memory` 不校验：`propose_*` 与测试夹具在那一层造合法提案行。
- 存量伪造行（终审 I-2）：不动数据；批准仍由 apply 守卫拦，但其余旁效对存量行持续成立。pending 形态的（经 save / `memory_add` 造出）留在属主待审队列、跨 scope 占目标的单开互斥（互斥查询不看 scope，目标所在 scope 的 admin 无权解除）；active 形态的（经 upsert 造出——写面直接落 active）不占互斥、但可检索；两种形态的 `proposal_target_pinned` 回填都读目标（1 bit，归档也消不掉）。读路径修复与巡检记 §七。
- 不做、记后续账：`/status` 在 apply 前对目标行再判 Admin（入站已拒，探测需要一枚存量伪造行）；越权尝试留痕（入站拒绝是入参校验失败，按业界惯例不进安全审计）；`memory_add` 的 `sources` 参数描述与工具描述（prompt 面，须附行为证据）；`source_view.rs` 的指针族字面量换常量（既有）。
- Web UI 无新文案（400 走既有错误展示），无 i18n 新键；零 schema、零依赖。

## 四、验收读数

- 门（代码尖端 `5f9cf38a`，含两轮修复与第二轮复审后的测试面小修共五笔提交；其后只动文档）：全量门 2460 / 0 / 99（288 秒）、accept-m3 ALL PASS、ui-verify 653 / 653（按面等价沿用——`static/` 与 Web 路由文件相对批 N 四级合并点 `4442320d` 逐字节相同）、变异二十条全 killed。第一次尖端门（`88614878`，修复波次之前）是全量门 2456 / 0 / 99（487 秒）+ accept-m3 ALL PASS。
- 计数：2450 → 2460 / 0 / 99（目标数不变）——types 28 → 29、memory proposals 18 → 19、server proposals 13 → 17、lingtai-mcp lib 59 → 60、`tests/rest.rs` +1（网关形态）、`tests/direct.rs` +2（工具层抽取不调用、后端入口）。
- 变异：二十条全 killed、零 survives——修复波次后的十八条在 `4e5e9edd` 上跑；第二轮修复后十九条在 `7103a920` 上重跑；测试面小修后 M20 与新增的 M21 在 `5f9cf38a` 上跑（其余十九条的变异文件与杀死它们的用例都不在 `tests/direct.rs` 里，自 `7103a920` 起逐字节未变）。对照表见 §六。
- 审查链：任务审查 ×2 Approved（Minor 三条全采纳）；整分支终审（opus）「修完再合」→ 修复波次 → 定向复审 #1（opus）「还需修（轻）」→ 第二轮修复 → 定向复审 #2（opus）「可合并」（0 Critical / 0 Important）→ 测试面小修——见 §六「终审与修复波次」。

## 五、对标（产品事实为「推断」，未逐条核过文档）

| # | 业界做法 | 本仓现状 | 本批 |
|---|---|---|---|
| 1 | 系统托管的字段在 API 层拒、领域层守不变量，两层都要 | 写面完全不校验 `sources` | 入口（upsert）+ 领域咽口（`add` / `update`） |
| 2 | 客户端设置服务端托管字段 → 拒并点名，不静默剥离 | 无 | 400 / 工具错，文案带命中条目 |
| 3 | 授权判在受影响的资源上（批 N 四级对标第 5 条） | apply 事务守存量行 | 不变；入站再拦一道 |

静默剥离（把保留条目丢掉后照常写入）不做：客户端 bug 被掩盖，且「一条不带指针的普通行」不是调用方想要的语义。

## 六、执行轨迹与门（收口记档）

### 提交链

`379617d6`（规格 + 计划）→ `5b8587f6`（任务 1 类型层）→ `d1ab5d21`（任务 2 服务层）→ `2746876e`（任务 3 适配层）→ `8ebf942b`（任务 4 文档）→ `6e954cce`（任务 5 审查修复 + 加固 + 变异）。计划 `docs/archive/plans/2026-12-18-write-face-pointer-guard.md`；编辑数据驱动的落盘（计划里的代码与盘面同源），执行订正后计划重生成为订正后文本。

### 合入记档（2026-12-19）

仓库主人 2026-12-19 裁定「合并」。合并提交 `e86ca1b1`（非快进，父 = main `4442320d` + 分支尖端 `fd61a7ac`；合并树与分支尖端同树 `d1a2e3c5`）。合并点全量门（主工作区缓存，在 `e86ca1b1` 上实跑）：**2460 / 0 / 99**（4672 秒，含编译——主工作区缓存对本批改动的 crate 全量重编、宿主负载高；同一棵树在批次缓存上是 264 秒）。未推送。后续账 §七-1「`lt:` 信任面收口」由批 N 六级接手（规格 `docs/archive/specs/2026-12-19-lt-namespace-guard.md`）。

### 开工前核过的承重点（§一之外）

- `propose_*` 只在存储层构造提案行（`sqlite/memories.rs:529/596`、`pg/memories.rs:517/593`），不经 `MemoryService::add`——`add` 拒保留指针不会打断合法提案。
- 门面 `add` / `add_reviewed` 的调用点：CLI `local` ×4、`list_active`、`embed`、`add`、dream `promote` ×2 / `upgrade` / `profile` / `encode`、MCP direct ×2、REST save、upsert 新建臂；dream 各 pass 的 `sources` 都是机器生成前缀（`lt:promote:` / `lt:e:` / `lt:t:` / `lt:profile:`）。
- 门面 `update` 的调用点三处：REST PATCH（沿用旧 `sources`）、upsert 更新臂（并入 `req.source`）、dream profile 更新臂（`profile.rs:465`，`sources` 恒 `lt:profile:<用户段>`）——只有 upsert 并入客户端 source。
- §一-8 的「没有记忆包导入面」初稿不实，开工普查时改准（`lingtai memory import` 是 REST 客户端，source 键机器生成）。

### 执行订正（计划落笔后被执行抓到）

1. 测试里写 `lt.store.memories()`——`Store` 是视图结构体，`Lingtai::store` 是 `Arc<dyn StoreBackend>`，拿不到。改直接调 `dyn StoreBackend` 上的 trait 方法（`lt.store.add_memory` / `list_memories` / `get_memory_quiet`），且**不导入** trait：导入即 `unused_imports`，clippy 红。
2. 返回 `async move` 块的闭包按值捕获 `lt`，是 FnOnce（E0382）——用例改成「用例清单 + 顺序循环」。
3. 混合条目那组预期点名 `sources[0]`（普通串），实现点名的是保留指针——预期改为「清单里第一条以保留前缀打头的」。
4. REST 用例两个返回 `bearer(…, &format!(..))` 的闭包借用临时串（E0515）、`fresh.status` 与 `"active"` 比（E0308）——改成文件级 async 辅助函数、枚举比较。
5. clippy `useless_format`（MCP 用例）。同轮给 upsert 用例补「入口先于判存探测」的可观测断言：存量行的 `last_accessed_at` 插入即 NULL，判存探测走 `lt.get` 会刷新它。
6. 文档终扫词过宽（「恒留 pending」在置顶 / 团队库语境里是合法用法），改扫旧句专属片段；更宽的残留面另抓到三对漏改的句子（api 提案小节的同 scope 守卫条、审计留痕条；architecture 的 apply 事务守卫段），任务 4 从十七处扩到二十三处子串替换。

### 红 / 绿（终版用例）

| 面 | 红（未实现） | 绿（已实现） |
|---|---|---|
| lingtai-types | E0425 ×4（函数未找到） | 28 → 29 |
| lingtai-memory `--test proposals` | 19 条红 2（`add_rejects…`:983、`update_rejects…`:1097） | 18 → 19；crate 全目标 169 → 170 |
| lingtai-server `--test proposals` | 16 条红 1（`upsert_by_source_rejects…`:1227「有存量行也 400」，实际 200） | 13 → 16 |
| lingtai-mcp `--lib` | `memory_add_rejects…` 经任务 2 的咽口已绿（回归钉） | 59 → 60 |

红都是把对应实现临时还原到前一提交后跑的（跑完复原并 `cmp` 核对）。clippy（types / memory / mcp / server 全目标 `-D warnings`）与 `cargo fmt --check` 清。

### 审查链

- 任务审查 ×2（审 `379617d6..d1ab5d21` 与 `d1ab5d21..2746876e`）：均 Approved，零 Critical / Important。Minor 三条全部采纳（`6e954cce`）：`update` 守卫原先无条件多读一次旧值 → 改成 `m.sources` 里确有保留指针才读；`update` 侧裸前缀 / 双前缀形态补测；MCP 混合条目那条断言补错误码。
- 任务审查的具名核查：`update` 的调用方四类无误拒；server / mcp 测试里两前缀字面量全部是 `propose_*` 流程断言或纯函数用例；入口守卫是同 source 存量行的唯一防线（判存匹配要求旧行精确含该 source，更新臂在旧值已含时不再并入——`update` 咽口「拒旧值里没有的」拦不住这条路径）。
- 整分支终审（opus，范围 `4442320d..88614878`）与修复波次：见下「终审与修复波次」。

### 变异核验（独立检出 `/private/tmp/lt-n5-mut`、独立缓存；基线三组先各跑一遍全绿）

| 编号 | 改动 | 杀它的断言 |
|---|---|---|
| M1 | 去掉 `lt:deprecate:` 一支 | `lt:deprecate:01CD 须命中` |
| M2 | `lt:edit:` 前缀少一个冒号 | `lt:edits:01AB 不得命中` |
| M3 | `starts_with` → `contains` | `file:lt:edit:01AB 不得命中`（任务 5 补的负例） |
| M4 | 取首条而非命中的那条 | `lt:t:01AB 不得命中` |
| M5 | 文案不带条目 | `文案点名条目` |
| M6 | 判定过宽（见 `lt:` 就算） | `lt:t:01AB 不得命中` |
| M7 | `add` 守卫失效 | `写面带保留指针应拒` |
| M8 | `update` 守卫失效 | `新增保留指针应拒` |
| M9 | `update` 连旧值自带的也拒 | 旧值自带保留指针的 `.unwrap()`（:1131） |
| M10 | 入口守卫失效 | `有存量行也 400` |
| M11 | 入口守卫挪到判存探测之后 | `被拒的请求不触行 recency`（任务 3 补的断言） |
| M12 | 入口判定过宽 | `lt: 打头的普通 source 照常 upsert`（任务 5 换的正向对照） |
| M13 | `update` 守卫的短路条件恒假 | `新增保留指针应拒` |

十三条全 killed，没有 survives；每条都是断言红而非编译红。清单在 `/tmp/lt-n5-ctrl/n5/mutations.js`（本机，不入库），计划任务 5 步骤 5.4 的表里有全文。

### 仪器事故（已处置，读数未受影响）

一条 `&&` 链里 `cd <批次检出>` 被前面的失败短路跳过，两条 `cargo test` 落在主工作区跑了，却共用批次缓存——两棵树共用一个 target 目录时 cargo 会复用对方的测试二进制（主工作区的 MCP 单测名单里出现了批次检出的新用例；server proposals 则重建成了主工作区的 13 条）。事后按用例名核批次缓存（server proposals 16、memory proposals 19、types 与 MCP 含新用例），批次产物完好。教训：`cd` 放句首（`cd … || exit 1`）不进 `&&` 链；共用过的缓存读数前先按用例名核名单。

### 终审与修复波次（2026-12-19）

- 整分支终审（opus，范围 `4442320d..88614878`，报告在账本目录 `final-review.md`）：判定「修完再合」——0 Critical / 3 Important / 12 Minor。审查者逐面核过并认可：前缀判定完备（拒绝集包含提案行判定集，存储层对 `sources` 原样存取）、咽口位置（时间键归一与落库之前）、绕过面逐个过完无旁路（REST / MCP / CLI / hooks / dream / 导入 / 评测播种 / 备份恢复 / 前端 / `update` 窗口）、入口守卫无信息面、次序钉得住、夹具与死代码、文档两语成对。
- I-1（对外通告与代码不符）：网关形态的 `RestBackend` 把上游非 2xx 包成 anyhow 错误，`err_data` 落 `internal_error`——规格 §一-7 初稿写「映射现成」只核了 direct 形态，网关形态也没有用例。处置采方案 A：`MemServer::memory_add` 在调后端之前用同一对函数判定，两形态同答 `invalid_params`（先例：`handoff_list` 的「工具层校验、两形态一致」）；不采方案 B（改文档说网关答 `internal_error`）——入参错答成服务端内部错误，网关的 Agent 会重试而不是改入参。次序同 REST save：授权门在前。顺带收掉 M-6（带保留指针的长正文在 direct 形态会先花一次抽取调用）。
- I-2（存量伪造行只写了「批准仍被拦」）：三种旁效对存量行持续成立——留属主待审队列、跨 scope 占目标的单开互斥（互斥查询不看 scope）、`proposal_target_pinned` 回填读目标（1 bit，归档也消不掉）。本批只补文档句（api 提案小节、冻结契约第 15 条、规格边界、architecture 已知边界）；两条读路径的修复涉及四个 SQL 加 dual_tests，涟漪面不小，不塞进本批——记 §七置顶，紧随其后另开一批。
- I-3（判存探测对短前缀 / 空串仍全库扫并逐行触 recency）：基线既有、非本批回归；本批入口守卫只收了两个保留前缀，同机理的面没收全——记 §七，与 I-2 的读路径同批。
- Minor：采纳 M-1（三处旧注释）、M-2（「双前缀」一词两义 → 本批改称「嵌套前缀」+ 两族并存用例）、M-3（`update` 组合情形用例 + 被拒不触 recency 断言）、M-4（reader 次序用例）、M-5 第二项（§3 签名表）、M-7（规格事实 3 / 4）、M-8（冻结契约第 14 条互指 + 部署升级须知）、M-9（只保留提案两族的裁定入档）。不采纳 M-11（单条文案按条目说话是对的）。M-5 第一 / 三项（`sources` 参数描述、工具描述）是 prompt 面改动，须附行为证据——留 §七。M-10 记 §七。M-12 收口时补（architecture §10 两条与规格 §四 / §六 末 / §七，即本节与 §七）。
- 提交：`4e5e9edd`（代码，父 `88614878`）→ `466ad78e`（文档 + 实施计划补任务 6）。被任务 6 改写过的早期片段重导成盘面终态（沿任务 5 的约定）。
- 红 / 绿（两轮修复涉及的用例——新增三条、补强一条，先落后跑）：

| 面 | 红（修复前） | 绿（修复后） |
|---|---|---|
| lingtai-mcp `--test rest` 网关形态 | `err.code` 断言红：答 -32603「POST /api/memories failed: 400 Bad Request」——上游被命中 | 48 / 48；上游对带保留指针的请求零命中、正向对照恰一次 |
| lingtai-mcp `--test direct` 抽取不调用（工具层） | wiremock verify 红：`/chat/completions` 被命中 1 次 | 绿；零命中，页内正向对照恰一次 |
| lingtai-mcp `--test direct` 后端入口（第二轮） | wiremock verify 红：`/chat/completions` 被命中 1 次（REST save 所走的入口此前不拒） | 绿；零命中（抽取与置信度判定同一枚桩） |
| lingtai-server `--test proposals` reader 次序 | 对既有实现恒绿（钉次序） | 17 / 17 |

执行订正 7 / 8（片段写错三处 + 插入动作写错一处）与 clippy / fmt 读数在账本「修复波次」一节。

- 变异（在 `4e5e9edd` 上重跑十八条；变异检出 + 独立缓存，六组基线先全绿）：

| 编号 | 改动 | 杀它的断言 |
|---|---|---|
| M14 | `update` 判成「旧值无保留指针才拒」 | `旧值有、再新增另一个保留指针应拒`（组合情形） |
| M15 | `get_memory_quiet` → `get_memory` | `被拒不触行 recency` |
| M16 | 工具层判定失效 | 网关用例（答 -32603、上游被命中） |
| M17 | 工具层判定过宽 | direct 正向对照（`lt:t:` 被拒） |
| M19 | 入口守卫挪到 writer 门之后 | `入口 400 先于 writer 门 403` |

原 M1–M13 仍全 killed；M10 / M11 / M12 现在另被 reader 次序用例杀。M14 首跑是编译红（变异清单把 `any` 的谓词写成了 `&str` 函数），订正为闭包后重跑 killed——清单订正不算读数。
- 第一轮定向复审（opus，范围 `88614878..466ad78e`）：判「还需修（轻）」——0 Critical / 2 Important / 12 Minor。Important-1 成立且是我写错的：规格边界里「其余 `lt:` 族伪造只伤伪造者自己」不成立（终审 M-9 的说法，我照交叉核对那一处代码注释的范围写宽了；读码核实是一批不看 scope 的按前缀消费位——见 §三 与 §七-1）。Important-2 是尖端文档的前向引用悬空，由收口提交闭合。Minor 十一条采纳、一条（冻结契约的 Record 尾注）留归档巡检。
- 第二轮修复（任务 7）：`DirectBackend::add` 入口加同样的判定——REST save 不经工具层，此前带指针的写入仍先花一次判定调用才 400（新用例修复前红在被抽取调用一次）；reader 次序用例补「读得到」自证、零行断言改查请求写的 scope；工具层抽取用例补页内正向对照；MCP 单测删重复断言、补空数组用例；存量伪造行如实分 pending / active 两种形态；规格行号锚点、中英对齐、api 的后续账改指 architecture §10。提交 `7103a920`（代码）→ `39378dfb`（文档）。变异在 `7103a920` 上重跑十九条全 killed（新增 M20：后端入口判定失效 → 后端入口用例红在抽取被命中一次）。
- 第二轮定向复审（opus，范围 `466ad78e..39378dfb`，报告在账本目录 `re-review2-report.md`）：判「可合并」——0 Critical / 0 Important，上轮 Minor 十一条处置逐条核过（两条留有小尾巴，本轮已收）。Minor 五条：N2-1 后端入口用例没挂判定器，「先于置信度判定」那一半没有用例守——已做（任务 8）；N2-2 部署须知与冻结契约第 15 条的「instead of landing pending / 由『落 pending』改为拒绝」对 upsert 不准（它的新建臂缺省落 active、命中既有行时是并入）——两语已改成「落库」；N2-3 两处 rustdoc 四行——已收三行；N2-4 规格 §一 的行号基准混用——统一回基线并在节首注明；N2-5 我给复审的简报把入口判定写成「type 解析之后」（实际在之前，两类错同为 400 / `invalid_params`、判定前零回表，无害）——只记账本。它对 architecture 已知边界第二条草稿的五处事实订正（承载行须 active 且 semantic、判重探测 pending 即可、画像探测的「首见」前提与「承载行已归档 → 整轮中止」、SQLite 保留期豁免的 session 形态不要求 `lt:t:`、前提按条目分写）与一处遗漏（`source_view` 回表先于读权门触 recency）——逐处读码核实后改准落笔，规格 §三 的几处条件同步补上。
- 第三轮（任务 8，落实第二轮复审的两条可选小修）：后端入口用例挂上判定器（与抽取器同一枚零命中的桩）、多发一发够不着抽取门的短正文（这一发只有置信度判定可能花调用），页内正向对照证明这条路径确实会调判定器（N2-1）；两处 rustdoc 收三行（N2-3）。只动测试文件，提交 `5f9cf38a`；M20 与新增的 M21（入口判定挪到置信度判定之后——红在判定被花掉一次）在其上 killed。
- 终审建议入档：今后凡在领域层加「对外可见的入参拒绝」，文档落笔前按两种传输形态各核一遍网关的错误映射；「映射现成」这类断言两形态各核一次。
## 七、后续账

1. **`lt:` 指针族的信任面收口（紧随其后的一批，置顶；定向复审 Important-1）**——这是基线既有的跨 scope 提权面，本批没有引入、也没有收：
   - dream / 合规面按前缀判定、不看 scope 的消费位逐个加属主过滤（encode 判重的先例）：`upgrade.rs` 的 `reconcile_archived`（归档被 `lt:e:` 指向的原件）与升格判重、`promote.rs` 的 `lt:promote:` / `lt:generalize:` 判重、`profile.rs` 的 `probe_by_source`、两后端合规面的转录保留期豁免（SQLite 的 session 形态还要收紧到 `lt:t:` 前缀）。
   - `source_view` 对记忆指针族的回表（两形态）改静默读——现在先于读权门取被指向的行并触它的 `last_accessed_at`（内容被拦；与终审 I-3 同类）。
   - 存量伪造行的两条读路径：单开互斥查询加同 scope 条件——同 scope 的在途提案照旧互斥，跨 scope 的行（存量伪造行，或目标事后被迁了 scope 的提案行）不再占互斥、它们本来也批准不了；`proposal_target_pinned` 回填加同 scope 判定（跨 scope 答 false）。
   - upsert-by-source 判存探测改精确等值查询并走静默读、`source` 非空校验——现在短前缀与空串仍按前缀扫全库并逐行触 `last_accessed_at`（终审 I-3，基线既有）。
   - 下一批的两条设计提醒（第二轮复审读码得出）：`reconcile_archived` 的过滤按「原件 scope == 承载行 scope」写，对簇内同 scope 的新产物无影响；画像轮除了给探测加 scope，还要处理「首见行已归档」这一形态，且 `profile_pass` 是单 `?` 中止整轮——一个 owner 的失败不该饿死后面的 owner。
   - **待仓库主人裁定**：写面是否整族保留 `lt:`（任何以 `lt:` 打头的 `sources` 条目一律拒）——业界做法是系统生成的命名空间整族保留；它是对外通告式收紧，涟漪面比本批的两族宽（测试里经 REST / MCP 造 `lt:` 指针行的夹具都要改走存储层）。消费位加过滤之后它是纵深而不是唯一防线，所以可以单裁。
以上都涉及两后端的 SQL 或 dual_tests。
2. **`/status` 在 apply 前对目标行再判权限 + 越权留痕**（承批 N 四级 §七-1）：现在批准权查的是提案行所在 scope；带上一道对目标行的判断（403）能顺带收掉存量伪造行的存在性探测。入站已拒，这条只对存量伪造行有意义；读路径按第 1 条修好后价值更低，届时再裁要不要做。
3. **存量伪造行的巡检**：本批不动数据；可加一个只读巡检（`lingtai doctor` 或治理审计面）列出「提案行与目标不同 scope」的行，供人工驳回。多会话共享的部署里上一批之前造出的行有多少、要不要批量驳回，待仓库主人裁定。
4. **Agent 面的主动提示（可选）**：现在只靠错误文案告诉 Agent「这两个前缀是保留的」。`memory_add` 的 `sources` 参数没有描述文本；要不要补一句是 prompt 面改动，按行为门规矩须附行为证据，暂不做。
5. **`source_view.rs` 的指针族字面量**（既有）：`crates/lingtai-mcp/src/source_view.rs` 里五个前缀是硬编码字面量，建议换成 `lingtai_types` 常量（终审 M-10）。
6. **PG 臂（可选）**：本批判定在服务层与工具层、不触存储，用例都在 SQLite；存量伪造行那条钉的 apply 同 scope 守卫两后端已各有覆盖。日后若把判定下沉到存储层再补。
