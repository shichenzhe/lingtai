# 写面拒绝保留的提案指针（批 N 五级）

> 状态：规格与计划（2026-12-18 开工，基线 main `4442320d`；分支 `write-face-pointer-guard`；实施计划 `docs/superpowers/plans/2026-12-18-write-face-pointer-guard.md`）。

批 N 四级在 apply 事务里关掉了「跨 scope 伪造提案行被本 scope 批准后改写别处记忆」的越界面，并把「写面入口拒绝保留指针前缀」记为后续账置顶。本批做这一条：提案行只能经 `propose_*` 出生，写面不再能造出提案行。

## 一、事实（落笔前逐一核过）

1. 提案行由 `sources` 里的指针前缀唯一判定：`lingtai_types::model::{EDIT_PROPOSAL_POINTER_PREFIX, DEPRECATE_PROPOSAL_POINTER_PREFIX, proposal_kind_of}`（`crates/lingtai-types/src/model.rs:292-358`）。`proposal_kind_of` 对裸前缀（空 id 残形）与双前缀答 `None`——按它判会漏掉这两种形态，写面须按**前缀**拒。
2. 合法提案行只有两个构造位：`propose_memory_edit` / `propose_memory_deprecation`（两后端；提案行 `scope = target.scope`）。批 N 四级的终审与定向复审核过，本批不重核。
3. 所有写面的加行汇于 `MemoryService::add`（`crates/lingtai-memory/src/service.rs:66`）：门面 `Lingtai::add` / `add_reviewed`（`facade.rs:213` / `:223`）← REST save（`api/memories.rs:159`，经 `st.mcp.backend.add`）、MCP `memory_add` 两形态（`mcp/src/lib.rs:1012`、`direct.rs:261` / `:727`）、upsert-by-source 新建臂（`api/memories.rs:1280`）、CLI、dream 五处。
4. 会改 `sources` 的编辑面只有一个：upsert-by-source 的更新臂（`api/memories.rs:1206-1209` 把 `req.source` 并入后走 `lt.update`）。REST PATCH 沿用旧 `sources`（`:271`）；`update` 的其余调用方是 dream 的 profile 更新，不涉及提案指针。
5. 写面对 `sources` 不校验保留前缀：现状可经 REST save / MCP `memory_add` / upsert 造出指向任一 id 的伪造提案行。改不了别处的记忆（批 N 四级的 apply 同 scope 守卫），但留四种旁效：留在本人待审队列；单开互斥不看 scope，堵住目标的合法提案；404 / 422 之差可探测 id 是否存在；单条 GET 的 `proposal_target_pinned` 回填读目标不看 scope（1 bit）。
6. 测试面的涟漪（普查更正）：`lt:edit:` / `lt:deprecate:` 的字面量与常量名在测试里共 84 处，其中经写面造指针行的只有 `crates/lingtai-memory/tests/proposals.rs` 的两条——批 N 四级自己加的 `reviewed_add_with_proposal_pointer_stays_pending` 与 `forged_cross_scope_proposal_is_rejected_on_approve`。其余是 `propose_*` 合法流程的断言或纯函数用例；存储层用例在服务层之下，不受影响。批 N 四级规格 §七-1 写的「mcp（`lib_tests.rs` 19 处、`tests/direct.rs` 9 处等）与 server 测试多处用指针造数据」是按字面量计数得出的，不实。
7. 错误映射现成：`CoreError::Invalid` → REST 400（`api/mod.rs:379`）、MCP `invalid_params`（`mcp/src/lib.rs:516`）。
8. 没有能带上保留指针的导入面：`lingtai memory import`（他牌记忆 / rules 导入）是 REST 客户端，逐条走 upsert-by-source，source 键由 CLI 机器生成为 `import:<fmt>:<rel>#<n>`（`crates/lingtai-cli/src/cli/commands/memories/import_mem/mod.rs`），文件里的 `sources` 上不了送；导出只有出向；备份恢复在库层，不经 `add`。`integrations/` 与 `crates/lingtai-dream/` 对两个前缀零引用，dream 各 pass 的 `sources` 都是机器生成的前缀（`lt:promote:` / `lt:e:` / `lt:t:` / `lt:profile:`）。

## 二、设计

1. **类型层单点**：`is_reserved_proposal_pointer(&str) -> bool`（按前缀判定）、`reserved_proposal_pointer(&[String]) -> Option<&str>`（返回命中条目）、`reserved_pointer_msg(&str) -> String`（拒语文案，协议层英文）。
2. **创建咽口**：`MemoryService::add` 落库前拒（`CoreError::Invalid`）——所有写面一并覆盖，新增写面天然在内。
3. **编辑咽口**：`MemoryService::update` 拒「旧值里没有的保留提案指针条目」（静默读旧值只为比对，不触行 recency）；旧值自带的照常保留——合法提案行的 PATCH 经 `update` 沿用旧 `sources`。
4. **upsert-by-source 入口 fail-fast**：`source` 是保留指针即 400，先于判存探测。探测按 source 前缀扫全库，不先拒会多出一条「某 source 上有没有别人的在途提案」的旁路（以 `lt:edit:<id>` 为 source 探测，命中别的 scope 的行答 403、否则 400）。
5. **删一段不可达代码**：`add_reviewed` 里「带提案指针的行留 pending」的守卫（批 N 四级加）——`add` 先拒，它不再可达。
6. **存量伪造行不动数据**：批准仍由 apply 事务的同 scope 守卫拒（422）。
7. **wire 变化**：`sources` 带保留指针条目的 save / `memory_add` / upsert，由「落 pending（或并入既有行）」变为 400 / 工具错，文案点名该条目。

## 三、边界

- 只拒两个提案指针前缀；`lt:t:` / `lt:e:` / `lt:promote:` / `lt:generalize:` / `lt:` 与普通串照常。
- 存储层 `add_memory` / `update_memory` 不校验：`propose_*` 与测试夹具在那一层造合法提案行。
- 不做、记后续账：`/status` 在 apply 前对目标行再判 Admin（入站已拒，探测需要一枚存量伪造行）；越权尝试留痕（入站拒绝是入参校验失败，按业界惯例不进安全审计）；存量伪造行的巡检。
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

（收口时填。）

## 七、后续账

（收口时填。）
