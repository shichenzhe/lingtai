# 写面拒绝保留的提案指针（批 N 五级）

> 状态：规格与计划（2026-12-18 开工，基线 main `4442320d`；分支 `write-face-pointer-guard`；实施计划 `docs/superpowers/plans/2026-12-18-write-face-pointer-guard.md`）。

批 N 四级在 apply 事务里关掉了「跨 scope 伪造提案行被本 scope 批准后改写别处记忆」的越界面，并把「写面入口拒绝保留指针前缀」记为后续账置顶。本批做这一条：提案行只能经 `propose_*` 出生，写面不再能造出提案行。

## 一、事实（落笔前逐一核过）

1. 提案行由 `sources` 里的指针前缀唯一判定：`lingtai_types::model::{EDIT_PROPOSAL_POINTER_PREFIX, DEPRECATE_PROPOSAL_POINTER_PREFIX, proposal_kind_of}`（`crates/lingtai-types/src/model.rs:292-358`）。`proposal_kind_of` 对裸前缀（空 id 残形）与嵌套前缀（一条目里两个前缀相叠）答 `None`——按它判会漏掉这两种形态，写面须按**前缀**拒。（`proposal_kind_of` 注释里的「双前缀」另有所指——两条目各命中一族；本批一律称单条目相叠为「嵌套前缀」，终审 Minor M-2。）
2. 合法提案行只有两个构造位：`propose_memory_edit` / `propose_memory_deprecation`（两后端；提案行 `scope = target.scope`）。批 N 四级的终审与定向复审核过，本批不重核。
3. 所有写面的加行汇于 `MemoryService::add`（`crates/lingtai-memory/src/service.rs:66`）：门面 `Lingtai::add` / `add_reviewed`（`facade.rs:213` / `:223`）← REST save（`api/memories.rs:159`，经 `st.mcp.backend.add`）、MCP `memory_add` 两形态（`mcp/src/lib.rs:1018`、`direct.rs:261` / `:732`）、upsert-by-source 新建臂（`api/memories.rs:1280`）、dream 五处。生产里的 CLI 不直接调门面（初稿把 `local` ×4、`list_active`、`embed` 列为写面，不对——终审 Minor M-7）：`lingtai memory add` 经 MCP 后端（`sources` 恒空），`lingtai local` 是网关；源文件里 `lt.add(` 的其余调用点全在 `#[cfg(test)]` 模块里。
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
7. **wire 变化**：`sources` 带保留指针条目的 save / `memory_add` / upsert，由「落 pending（或并入既有行）」变为 400 / `invalid_params`，文案点名该条目。
8. **工具层同答**（终审 I-1）：`MemServer::memory_add` 在调后端之前用同一对函数判定，命中即 `invalid_params`——`lingtai local` 网关与 direct 形态同答；顺带让带保留指针的长正文不再先花一次抽取调用（终审 Minor M-6）。领域咽口保留作纵深。次序同 REST save：授权门在前。REST save 不经工具层（处理函数直达 `st.mcp.backend.add`），所以 `DirectBackend::add` 入口另有一道同样的判定——先于抽取与置信度判定（定向复审 Minor-5：此前 REST save 仍先花一次判定调用才 400）。

## 三、边界

- 只拒两个提案指针前缀；`lt:t:` / `lt:e:` / `lt:promote:` / `lt:generalize:` / `lt:` 与普通串照常。**只保留提案两族是本批的范围裁定，不是「其余族伪造无害」**（终审 Minor M-9 的初稿写成了后者，定向复审 Important-1 订正）：其余 `lt:` 族在 dream 与合规面有**不看 scope 的按前缀消费位**，伪造它们能产生跨 scope 效应——`lt:e:<他人原件 id>` 让升格轮归档他人 active、未置顶的 episodic 原件（`upgrade.rs` 的 `reconcile_archived`）；升格 / 晋升 / 泛化的判重探测会被任意 scope 里的伪造指针挡住，该原件不再被蒸馏或晋升；`lt:profile:<用户>` 让画像轮的单键探测先探到伪造者的行并把它当作既有画像条目更新（落点迁到目标用户的 scope）；`lt:t:` 指针让他人该 session 的转录豁免保留期清理。这是基线既有的提权面，本批零回归、也没有收它；处置记 §七置顶（消费位加属主过滤；写面是否整族保留 `lt:` 交仓库主人裁定）。指针回溯面（检索的事件日期面、转录指针读）按承载行属主 / 请求者收窄，不在此列。
- 存储层 `add_memory` / `update_memory` 不校验：`propose_*` 与测试夹具在那一层造合法提案行。
- 存量伪造行（终审 I-2）：不动数据；批准仍由 apply 守卫拦，但其余旁效对存量行持续成立。pending 形态的（经 save / `memory_add` 造出）留在属主待审队列、跨 scope 占目标的单开互斥（互斥查询不看 scope，目标所在 scope 的 admin 无权解除）；active 形态的（经 upsert 造出——写面直接落 active）不占互斥、但可检索；两种形态的 `proposal_target_pinned` 回填都读目标（1 bit，归档也消不掉）。读路径修复与巡检记 §七。
- 不做、记后续账：`/status` 在 apply 前对目标行再判 Admin（入站已拒，探测需要一枚存量伪造行）；越权尝试留痕（入站拒绝是入参校验失败，按业界惯例不进安全审计）；`memory_add` 的 `sources` 参数描述与工具描述（prompt 面，须附行为证据）；`source_view.rs` 的指针族字面量换常量（既有）。
- Web UI 无新文案（400 走既有错误展示），无 i18n 新键；零 schema、零依赖。

## 四、验收读数

（收口时填：门读数、变异、审查链。）

## 五、对标（产品事实为「推断」，未逐条核过文档）

| # | 业界做法 | 本仓现状 | 本批 |
|---|---|---|---|
| 1 | 系统托管的字段在 API 层拒、领域层守不变量，两层都要 | 写面完全不校验 `sources` | 入口（upsert）+ 领域咽口（`add` / `update`） |
| 2 | 客户端设置服务端托管字段 → 拒并点名，不静默剥离 | 无 | 400 / 工具错，文案带命中条目 |
| 3 | 授权判在受影响的资源上（批 N 四级对标第 5 条） | apply 事务守存量行 | 不变；入站再拦一道 |

静默剥离（把保留条目丢掉后照常写入）不做：客户端 bug 被掩盖，且「一条不带指针的普通行」不是调用方想要的语义。

## 六、执行轨迹与门（收口记档）

### 提交链

`379617d6`（规格 + 计划）→ `5b8587f6`（任务 1 类型层）→ `d1ab5d21`（任务 2 服务层）→ `2746876e`（任务 3 适配层）→ `8ebf942b`（任务 4 文档）→ `6e954cce`（任务 5 审查修复 + 加固 + 变异）。计划 `docs/superpowers/plans/2026-12-18-write-face-pointer-guard.md`；编辑数据驱动的落盘（计划里的代码与盘面同源），执行订正后计划重生成为订正后文本。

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

## 七、后续账

（收口时填。）
