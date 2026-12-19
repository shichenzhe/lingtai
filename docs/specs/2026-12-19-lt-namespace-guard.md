# 写面保留 `lt:` 指针命名空间 + 伪造提案行读路径（批 N 六级）

> 状态：规格与计划（2026-12-19 开工，基线 main `7f16af09`；分支 `lt-namespace-guard`；实施计划 `docs/superpowers/plans/2026-12-19-lt-namespace-guard.md`）。

批 N 五级让写面拒掉了两个提案指针前缀（`lt:edit:` / `lt:deprecate:`），但其余 `lt:` 族仍可经写面造出——它们在 dream 与合规面有按前缀判定、不看 scope 的消费位（architecture §10 已知边界第二条）。仓库主人 2026-12-19 裁定：**写面整族保留 `lt:`**。本批做三件事：① 客户端写面拒一切以 `lt:` 打头的条目；② 存量伪造提案行的两条读路径（单开互斥、置顶位回填）加同 scope 判定；③ 取行路径里三处「先触 recency 后判权」改成先判权。dream / 合规面消费位加属主过滤是另一批（批 N 七级）。

## 一、事实（落笔前逐一核过；行号取自基线 main `7f16af09`）

1. `sources` 的 `lt:` 前缀共六族，生产者全是系统侧（api.md §3.1 指针族表）：`lt:t:`（capture → dream encode）、`lt:e:`（dream upgrade）、`lt:profile:`（dream profile）、`lt:promote:` / `lt:generalize:`（dream promote）、`lt:edit:` / `lt:deprecate:`（`propose_*`）；`lt:file:` 是已退役的 watch 留下的存量族，现无生产者。客户端写面没有任何合法场景需要送 `lt:` 条目。
2. 客户端可控的 `sources` 只从三处进入：REST save（处理函数 → `st.mcp.backend.add` → `DirectBackend::add`）、MCP `memory_add`（工具层 `MemServer::memory_add` → 后端）、REST upsert-by-source（`req.source`）。其余入口不可控：PATCH 不动 `sources`；`propose_*` 自构指针；`lingtai memory import` 经 upsert 只送 `import:` 键（front-matter 里的 `extra_sources` 不上送，`import_mem/mod.rs` 备案的边界）；`lingtai memory add` 的 `sources` 恒空（`add.rs:27`）；hooks 与 `scripts/devlog-bootstrap.sh` 经 capture 进 transcripts；评测播种、示例、备份恢复走门面或存储层。
3. 现有判定只认提案两族：`is_reserved_proposal_pointer` / `reserved_proposal_pointer` / `reserved_pointer_msg`（`lingtai-types/src/model.rs:368-384`），五个判定位——`MemoryService::add`（`service.rs:70`）、`MemoryService::update`（`:192-199`）、upsert 入口（`api/memories.rs:1150`）、MCP 工具层（`mcp/src/lib.rs:1000`）、`DirectBackend::add`（`direct.rs:688`）。
4. 领域咽口不能扩成整族：dream 五处落带指针的行都经 `lt.add` → `MemoryService::add`（`encode.rs:798`、`upgrade.rs:276`、`profile.rs:428`、`promote.rs:669` / `:861`），造的正是 `lt:t:` / `lt:e:` / `lt:profile:` / `lt:promote:` / `lt:generalize:`。提案行走 `propose_memory_edit` / `propose_memory_deprecation`（存储层直落），不经 `add`。
5. 单开互斥不看 scope：`propose_memory_edit` / `propose_memory_deprecation` 的 EXISTS 查询只判 `status = 'pending'` 与指针（两后端同形）；`open_proposal_for` 同判据（给 409 配 `existing_proposal_id`，`sqlite/conflicts.rs:134`、`pg/conflicts.rs:82`）。合法提案行的 scope 恒等于目标 scope（构造时取 `target.scope`）。
6. 置顶位回填不看 scope：单条 GET（`api/memories.rs:89-95`）`get_memory_quiet(&target)` 取 `pinned`；列表（`:941-959`）`memories_by_ids` 批取后按 id 取 `pinned`。
7. upsert 判存探测：`memories_by_source(&req.source)`（前缀匹配、取 id）后逐行 `lt.get(&id)`（响读，`api/memories.rs:1176-1193`）——候选行只是前缀相同就被触 `last_accessed_at`；`source` 没有非空校验——空串的前缀匹配命中全库。存储层已有 `memories_by_source_prefix`（候选整行、id 升序、静默；两后端同一前缀语义），`memories_by_ids` 也按 id 升序。
8. 单条 GET 缺省分支先 `lt.get` 后判读权（`api/memories.rs:81-84`）：无读权的请求也会触该行 `last_accessed_at`。404 / 403 的次序是「不存在 404、在场才 403」（处理函数的文档口径）——缺省分支上没有专门钉它的用例，只有 as-of 分支的 `get_memory_asof_unknown_id_404`。
9. `source_view` 的记忆指针族：direct 形态回表 `self.lt.get(tid)`（`direct.rs:1030`，响读）；工具层随后为了逐条判读权再经 `backend.get(tid)` 取行（`mcp/src/lib.rs:947-954`，又一次响读；网关形态两次都是 `GET /api/memories/{id}`）。`SourceEntry` 的 memory 条目带 id / type / title / excerpt / status，不带 scope（`source_view.rs:156-189`、`:290-305`）。没有既有用例断言「下钻触被指向行的 recency」。工具层对持有行的预检 `ensure_identity_row`（`lib.rs:702-716`，多个工具共用）同样是「先 `backend.get` 取行、再按行 scope 判」——网关形态走 REST 单条 GET（见事实 8），直连形态没有静默读口（后端契约 `MemoryBackend` 没有静默读口——加一个要动契约、两形态实现与三处测试转发，17 个方法在册）。工具层的逐条判权只对非特权身份做（`lib.rs:930`：超管与无身份零额外判定）。
10. 测试夹具里经写面送 `lt:` 条目的位（块级普查的命中行逐行看过；变量或辅助函数间接传入的位靠跑测试二进制兜底）：upsert 拿 `lt:file:` / `lt:import:` 当普通键的位——server tests 六个文件：`serve.rs`（14 处请求体 / 播种键 + 1 行注释）、`prospective.rs` ×8、`acl_matrix.rs` ×7、`pinned.rs` ×5、`governance.rs` ×6、`occurred_at.rs` ×2，另 `tests/proposals.rs` 两处（一处正向对照、一处经变量传入）；`smoke_stdio.rs:194` 经 `memory_add` 送 `lt:t:`；mcp tests `direct.rs` 的两个播种辅助 `upgraded_semantic` / `shared_semantic` 经 `DirectBackend::add` 落带 `lt:e:` / `lt:promote:` / `lt:generalize:` 的持有行（溯源用例的夹具）；两处正向对照用 `lt:file:a.md`（mcp tests `rest.rs` 4 处、`direct.rs:4349`）；浏览器级套件 `scripts/ui-verify/suite-console.cjs` K 段两处经 REST save 送 `lt:t:` 播种（`:2075`、`:2117`）。
11. ui-verify 套件已有 `page.route` + `route.fetch()` 改写响应的先例（`suite-pages.cjs:534`、`suite-console.cjs:933`）。

## 二、设计

1. **类型层**：整族判定三个函数——`POINTER_NAMESPACE_PREFIX = "lt:"`、`is_reserved_pointer(&str) -> bool`（`starts_with`）、`reserved_pointer(&[String]) -> Option<&str>`、`reserved_pointer_msg(&str) -> String`。既有的提案三函数保持语义，只把文案函数改名为 `reserved_proposal_pointer_msg`（原名 `reserved_pointer_msg` 让给整族）。
2. **三个客户端入口换成整族判定**：MCP 工具层、`DirectBackend::add`、upsert 入口。各处次序不变（工具层在授权门与尾星钳制之后；后端入口在类型解析之前；upsert 入口在类型解析与判存探测之前）。文案：`sources entry uses a reserved pointer prefix (the lt: namespace is system-owned): {entry}`。
3. **领域咽口保持提案两族**：`MemoryService::add` / `update` 只跟改名——dream 经它们合法地落其他族。不变量拆成两句：提案行只经 `propose_*` 出生（领域层守）；`lt:` 条目不来自客户端（三个客户端入口守）。
4. **单开互斥与 `existing_proposal_id` 同 scope 化**：四个 propose 查询加 `m.scope = 目标 scope`；`open_proposal_for` 加 `m.scope = (SELECT scope FROM memories WHERE id = 目标 id)`（签名不变）。语义：同 scope 的在途提案照旧互斥；跨 scope 的行（守卫之前的存量伪造行，或目标事后被迁了 scope 的提案行）不再占互斥、也不再被点名——它们本来也批准不了（apply 守卫 422）。
5. **置顶位回填加同 scope 判定**：目标行 scope ≠ 提案行 scope → `false`（与「目标行不在按 false」同一口径，不为他人的行泄露那 1 bit）。
6. **upsert 判存探测**：`source` 去空白后为空即 400（文案 `parameter` 加上带反引号的 `source`、再接 `must not be empty`）；候选取行改 `memories_by_source_prefix` 一次静默查询（两后端都按 id 升序），次序仍是 id 升序取首个精确命中。此前同 source 的既有行在每次 upsert（含 stale 跳过、内容相同 no-op）都会被触 recency，现在只在更新臂真正改写时才有写入。
7. **单条 GET**：静默读 → 判读权 → 通过后才响读（`lt.get`）并回 DTO；404 应答抽成 `memory_not_found`（缺省分支两处共用，正文不变）。404 / 403 次序与成功路径的应答体不变，三条各补一枚用例钉住（无读权 403 且不触 recency、有读权照触、不在场 404）。
8. **`source_view`**：`SourceEntry` 的 memory 条目加 additive 键 `scope`（两形态同一结构体，网关从 serve 的应答原样解码）；direct 回表改静默读；工具层按条目自带的 scope 判读权，通过后才经 `backend.get` 触该行 recency（下钻算一次访问）。超管与无身份不进逐条判权循环（既有结构），回表改静默读后这两类身份的下钻不再触被指向行 recency（直连形态此前会触）——只读旁效，如实入档；网关形态回表仍经 REST 单条 GET（有读权照触）。
9. **wire 变化**：`sources`（save / `memory_add`）或 `source`（upsert）以 `lt:` 打头 → 400 / `invalid_params`，文案同上；upsert 的 `source` 空白 → 400；`source_view` 的 memory 条目多一个 `scope` 键；伪造提案行不再让目标的合法提案答 409、其 `proposal_target_pinned` 恒为 false。其余应答逐字节不变。
10. **存量数据不动**：读路径修好后，跨 scope 的伪造提案行只剩「留在属主自己的待审队列」这一种效应——队列本身就是它的清单，属主 scope 的 admin 归档即清。

## 三、边界

- **不做、另开一批（批 N 七级）**：dream / 合规面消费位加属主过滤（`reconcile_archived` 与升格判重、晋升 / 泛化判重、画像探测、两后端的保留期豁免）与画像轮的单 `?` 中止；SQLite 保留期豁免的 session 形态收紧到 `lt:t:` 前缀。整族保留之后，这些位对新造的伪造行已不可达，剩下的是存量行与纵深。
- **不做**：存量伪造提案行的巡检命令（见设计 10）；upsert 的跨 scope 存在性应答（目标行在别处且无写权 → 403，是端点的设计语义，记已知边界）；按 id 探测的 404 / 403 之差（ULID 不可猜）；`memory_add` 的 `sources` 参数描述（prompt 面，须附行为证据）；`lt:file:` 存量行不能再按键 upsert（无生产者，接受）。
- **不在本批**：工具层持有行预检（`ensure_identity_row`，多个工具共用）在直连形态仍是「先 `backend.get` 取行、后判」——后端契约没有静默读口（后端契约 `MemoryBackend` 没有静默读口——加一个要动契约、两形态实现与三处测试转发），记已知边界，另批处理；网关形态由 REST 单条 GET 的改动覆盖。
- **判定区分大小写**：`starts_with("lt:")`，与全部消费位一致——`LT:` 打头的条目不是指针，照常接受。
- **测试夹具随动**：`lt:` 指针行一律经门面（`lt.add`）或存储层造，不再经写面；ui-verify K 段改「普通行 + `page.route` 把单条读取的应答补上指针」。

## 四、验收读数

（收口时填：门读数、变异、审查链。）

## 五、对标（产品事实为「推断」，未逐条核过文档）

| # | 业界做法 | 本仓现状 | 本批 |
|---|---|---|---|
| 1 | 系统托管的命名空间整族保留（Kubernetes 的 `kube-` 命名空间、AWS 的 `aws:` 标签前缀），客户端不得占用 | 只拒提案两族，其余 `lt:` 族客户端可写 | 三个客户端入口整族拒，领域层守「提案行只经 `propose_*` 出生」 |
| 2 | 授权判断先于副作用（访问时间戳、审计、计数都在判权之后写） | 单条 GET 与 `source_view` 回表先触 recency 后判权 | 先判权，通过后才触 |
| 3 | 存量脏数据：读路径按属主过滤，不做一次性迁移 | 互斥与置顶位回填不看 scope | 同 scope 判定 |

静默剥离（丢掉 `lt:` 条目后照常写入）不做，理由同批 N 五级：掩盖客户端 bug。

## 六、执行轨迹与门

（收口时填。）

## 七、后续账

（收口时填。）
