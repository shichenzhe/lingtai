# 写面保留 `lt:` 指针命名空间 + 伪造提案行读路径（批 N 六级）

> 状态：已合入本地 main（2026-12-19，合并提交 `051b102f`，父 = main `7f16af09` + 分支尖端 `40f4513d`；未推送；合并点收口记档见 §六「合入记档」）。2026-12-19 开工，基线 main `7f16af09`，分支 `lt-namespace-guard`，代码尖端 `500c376a`，实施计划 `docs/superpowers/plans/2026-12-19-lt-namespace-guard.md`；读数见 §四，执行轨迹、裁定与仪器教训见 §六，后续账见 §七）。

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
- **不做**：存量伪造提案行的巡检命令（见设计 10）；upsert 的跨 scope 存在性应答（目标行在别处且无写权 → 403，新键 200，是端点的设计语义——已落档在 api.md 的「404 即存在性不泄露」条）；按 id 探测的 404 / 403 之差（ULID 不可猜）；`memory_add` 的 `sources` 参数描述（prompt 面，须附行为证据）；`lt:file:` 存量行不能再按键 upsert（无生产者，接受）。
- **不在本批**：直连形态「先取行、后判权」的两处同形态——工具层持有行预检（`ensure_identity_row`，多个工具共用）与 `memory_get` 本身（先经 `backend.get` 取行、再对它判 `reader`）——后端契约 `MemoryBackend` 没有静默读口，加一个要动契约、两形态实现与三处测试转发，记已知边界（architecture §10），另批处理；网关形态两者都由 REST 单条 GET 的改动覆盖。REST 侧同形态的三条写面——`PATCH /api/memories/{id}` 与两条提案路由先 `lt.get` 后过 writer 门，被拒的写请求会触目标行的 recency（其余按 id 的路由都已走静默读）——同样记已知边界，随静默读口那一批一起做。这一条是整分支终审补的：规格全局约束写的是「无读权的取行请求不触任何行的 `last_accessed_at`」，边界原先只点名了 `ensure_identity_row`。
- **判定区分大小写**：`starts_with("lt:")`，与全部消费位一致——`LT:` 打头的条目不是指针，照常接受。
- **测试夹具随动**：`lt:` 指针行一律经门面（`lt.add`）或存储层造，不再经写面；ui-verify K 段改「普通行 + `page.route` 把单条读取的应答补上指针」。

## 四、验收读数

代码尖端 `500c376a`（其后的提交只动文档）；读数的原始输出在本机 `/tmp/lt-n6-ctrl/`（不入库）。

- **任务审查**：五个任务各一组审查者，全部「规格 ✅ / Approved」，合计 0 Critical / 0 Important / Minor 九条，全部已修——任务 1 两条（upsert 正向对照丢了 `created == true` 断言——计划片段的缺口；整族文案的单元用例只钉两端，改整条 `assert_eq!`），任务 2 一条（`open_proposal_for` 在目标行不在场时恒 `None` 的形态无用例——生产面不可达，补一条防御性断言），任务 3 一条（`get_memory` 路由注释没随动新流程），任务 4 三条（`direct.rs` 模块头的 `lt:e:` 分径句仍写响读；`tests/direct.rs` 的 `TraceFail` 文档没列静默读毒针；超管 / 无身份下钻不触 recency 只入档、没有用例），任务 5 两条（「跨 scope 的行只可能是伪造行」说窄了；第 16 条标题的行为变化计数）。
- **整分支终审**（opus）：「还需修（轻）」——代码面五个任务合起来成立（整族保留无漏口、四处同 scope 判据同源、判权次序的两处改动正确、双后端逐点等价、新用例无自证）；0 Critical / Important 2 / Minor 11。两条 Important 都是文档与代码相反，控制者对码核实后成立，由一次修复波次处置：I-1——upsert「既有行在任何路径上都不再被触」在配了 embedder 时不成立（新建臂与更新臂落库后重嵌，重嵌取行走存储层响读），文档改句并补一条带 embedder 的用例钉住现状；I-2——已知边界清单漏了直连 `memory_get` 与 REST 三条先 `lt.get` 后过 writer 门的写面，已知边界补条、§三 同步。Minor 十一条里九条已修（`source_view` 改先全判后逐行响读并补多条目用例、缺 scope 的条目不放行、单条 GET 响读后复判 scope、upsert 更新臂删并入死分支、三处陈旧注释、路由注释收三行、跨 scope 行的出身、存在性应答与混版本入档），两条记后续账（§七-4、§七-5）；I-1 的代码面（重嵌改静默读）记 §七-3。修复波次经定向复审（opus）：全部处置、无新的 Critical / Important；它给的四条可选 Minor 与两条批内陈旧引用（`source_view.rs` 两处 rustdoc 仍写响读、`source_view` 条目的「先判权后触」对直连形态的持有行过头）随复审尾项 `500c376a` 修掉——其中「没配 embedder 的部署里不触」补了对照臂，变异清单里「重嵌在没配 embedder 时也先取行」那条钉住。
- **变异核验**：41 条全 killed（最终尖端上整轮重跑；独立检出 + 独立缓存；基线 12 个测试组先各跑一遍全绿）。类型层六条（判定收窄回提案两族、`starts_with` 改 `contains`、大小写不敏感、`.find` 改 `.next()`、文案丢条目、裸前缀不命中）红在类型层单元用例；三个客户端入口各两条（守卫失效 / 收窄）红在各自的入口用例——工具层两条红在网关形态的「不出上游」用例（直连形态下后端入口同码同文案拒绝，可观测行为等价）；领域咽口两条（扩成整族 / 失效）红在 `lingtai-memory` 的提案用例；存储层八条（四个互斥查询与两个点名查询，两后端各去一次条件或比错 scope）分别红在双后端用例的 `[sqlite]` / `[pg]` 臂；服务端十一条（判权失效、响读改静默读、单条与列表回填去 scope 过滤、探测取首个前缀候选、探测回到逐行响读、空白判定失效 / 收窄到空串、stale 跳过臂与 no-op 臂重嵌、重嵌在没配 embedder 时也先取行）与 `source_view` 八条（回表改回响读、退回「判一条触一条」的单循环、判权去掉、条目不带 `scope`、按固定 scope 判、缺 `scope` 放行、原件不在场的条目当错误、放行后不响读）各红在对应的新用例。
- **真进程探针**：13 项全符——REST save 拒 `lt:t:` / `lt:file:` / 裸 `lt:` / 未知族 `lt:x:1`、相邻串照常入库；upsert 拒 `lt:` 打头的 `source`、拒空白 `source`；`/mcp`（streamable-http）`memory_add` 拒三族、相邻串照常；`lingtai local`（stdio 网关）`memory_add` 答 `-32602` 且文案逐字相等。另起混版本实测（新 serve + 旧网关）：`lt:x:1` 答 `-32603`、正文是包了一层的上游 400——条目照样被拒，只是错误码不透明（入 deployment 升级须知）。
- **浏览器级**：ui-verify 655 / 655 passed、rc=0（两种交付形态 × 全部套件；管理控制台套件每形态比上一批多 1 条「写面送 `lt:` 条目 400、文案点名条目」）。
- **全量门**：ALL PASS 2471 / 0 / 99（99 个测试目标；在最终尖端 `500c376a` 上实跑，514 秒）。相对上一批合并点的 2460 净增 11 = types +1、store lib +1、server proposals +3、lingtai-mcp lib +4、mcp tests/direct +1、server tests/serve +1；十一条新用例逐条 ok；PG 臂真跑；五行 skip-warn 与上一批相同（环境性：pg_dump / pg_restore 不可用、rerank 真端点未设、pg_search 缺失分支不可复现）。
- **验收**：accept-m3 ALL PASS（§0 工具链门禁、A 段 sqlite 核心链、B 段 PG 核心链、C 段两后端等价抽检；PG 快照断言因本机无 pg_dump 跳过，与上一批相同）。
- **调用方核实**：全仓没有合法调用方经客户端写面送 `lt:` 条目——非测试代码里的 `lt:` 字面量命中全是单元用例造数据或系统侧产出；前端对 `sources` 只有只读展示、不调 upsert-by-source；hooks 与集成件不送 `sources`；文档与脚本里没有带 `lt:` 的 `"sources"` / `"source"` JSON 示例。终审独立扫了一遍，结论相同。


## 五、对标（产品事实为「推断」，未逐条核过文档）

| # | 业界做法 | 本仓现状 | 本批 |
|---|---|---|---|
| 1 | 系统托管的命名空间整族保留（Kubernetes 的 `kube-` 命名空间、AWS 的 `aws:` 标签前缀），客户端不得占用 | 只拒提案两族，其余 `lt:` 族客户端可写 | 三个客户端入口整族拒，领域层守「提案行只经 `propose_*` 出生」 |
| 2 | 授权判断先于副作用（访问时间戳、审计、计数都在判权之后写） | 单条 GET 与 `source_view` 回表先触 recency 后判权 | 先判权，通过后才触 |
| 3 | 存量脏数据：读路径按属主过滤，不做一次性迁移 | 互斥与置顶位回填不看 scope | 同 scope 判定 |

静默剥离（丢掉 `lt:` 条目后照常写入）不做，理由同批 N 五级：掩盖客户端 bug。

## 六、执行轨迹与门

- 规格与计划 `dac34b92`；分支 `lt-namespace-guard`（基线 main `7f16af09`）。
- 任务 1 `062ed445` + 修复 `ec422771`；任务 2 `53b0e65c` + 用例补强 `4d1ed80b`（另 `007f7d0c` 订正计划的预期用例数）；任务 3 `cb23e865`；任务 4 `ecc18e38`；控制者补丁 `178a2cef`（任务 2 / 3 审查的两条 Minor）；任务 5 `a94624a5`；任务 4 审查的三条 Minor `17ec1842`；整分支终审后的修复波次 `85296294`（代码与用例）+ `03d83a4d`（文档两语与计划补任务 6）+ 复审尾项 `500c376a`（三条措辞、两处注释、upsert 用例的无 embedder 对照臂）；收口记档是其后的一笔。
- **门**（按时间）：`17ec1842` 上全量门 ALL PASS 2468 / 0 / 99（557 秒）、变异 35 / 35、accept-m3 ALL PASS，`178a2cef` 上 ui-verify 655 / 655（其后到 `17ec1842` 只多 lib 用例与注释）；修复波次之后先在 `03d83a4d` 上重跑（全量门 ALL PASS 2471 / 0 / 99〔517 秒〕、变异 40 / 40、ui-verify 655 / 655、accept-m3 ALL PASS、真进程探针 13 / 13），复审尾项之后在最终尖端 `500c376a` 上整套再跑一遍——全量门 ALL PASS 2471 / 0 / 99（514 秒）、变异 41 / 41、ui-verify 655 / 655 passed、rc=0、accept-m3 ALL PASS、真进程探针 13 / 13。合并点读数由合并后的收口记档补。
- **执行订正**（计划与现实的差，都已入库或记档）：
  - 计划片段是手写的，替换文本有九处丢了锚点原有的行（任务 1 八处、任务 3 一处，落盘即语法错），实现者按「逐字补回锚点原有的行」修复并披露；控制者补做「锚点与替换文本并排核对」后又在任务 2 的片段里抓到一处（`open_proposal_for` 的 SQLite 替换丢了收尾两行）。教训：落盘器干跑只证锚点唯一，证不了替换文本与锚点区间逐行对应。
  - 夹具普查漏了两类：第三个经写面落指针行的播种辅助（`memory_with_sources`），以及依赖「回表走响读」这一实现细节的存储层测试替身（毒针只在 `get_memory` 上，回表改静默读后毒不触发——任务 4 的实现者做了对照实验后停在裁定点）。
  - 计划的预期用例数有两处过期或笔误（server proposals 13 → 16 应为 17 → 20；types 与 memory proposals 的过滤词命中数），按 `-- --list` 的真实命中订正。
  - 文档里 upsert 的 recency 表述被控制者订正反了一次：子代理的草稿写「真正改写的更新臂才触访问时刻」，控制者只核了 `update_memory` 不改 `last_accessed_at` 就改成「任何 upsert 路径都不触」，漏了重嵌那一步的响读——终审 I-1 抓出，按实测订正。
- **裁定**（全账在执行账本，这里只列会影响后续的）：
  - 任务 1 与夹具随动一笔提交；upsert 判存探测用现成的 `memories_by_source_prefix`；`source_view` 逐条判权循环留在非特权分支（超管 / 无身份的下钻不再触被指向行 recency）；工具层持有行预检不在本批。
  - 单开互斥的同 scope 用例补 deprecate 一路（四个互斥查询各有专属断言），并补「目标不在场不点名」；毒夹具的毒针加进静默读口——修的是注入点，用例断言不动。
  - 审查的 Minor 由控制者按数据驱动流程直接修，不另派定向复审（整分支终审与变异核验还会再看）。
  - 终审修复波次的范围按「落在『判权先于副作用』这条自身保证上的才动代码」划：两遍判权、缺 scope 不放行、响读后复判、死分支与注释；超出本批端点的行为变化（重嵌改静默读、`/api/conflicts` 侧快照、触 recency 失败降级）记后续账。
  - 缺 scope 的 memory 条目答 `internal_error` 而不是 `invalid_params`：条目是后端产出的，调用方的参数没有错。
  - 混版本行为不按推断入档，起真进程实测。
- **仪器教训**：
  - 变异跑器的基线组不绿即中止、判 killed 必须看到红用例行（第一轮两个测试组的命令写法有误造成十条假杀，读数作废后重跑）；变异要配到能区分它的测试组。
  - 探针的否定断言要对真实 wire 形态写：原断言 `out.includes(文案) && !out.includes("internal_error")` 里后半个条件恒真（wire 上的 internal_error 是数字码 `-32603`），而混版本下包装后的 message 也含文案——这条断言在两种应答下都过。先看原始应答，再写成「解析后比 code 与裸 message」。
  - 核「不触 recency」这类断言要顺着调用链看到底——落库之后的重嵌、索引同步也是读；订正别人的表述前，先把自己这条链核全。
  - 按序执行的计划里，早先步骤落盘的片段会被更晚步骤的锚点接走（本批三处代码片段、六处文档片段）——`sync.js` 报「接力」而不是失配。


### 合入记档（2026-12-19）

仓库主人 2026-12-19 裁定「继续」——对上一报告「停在合并确认点」的放行。合并提交 `051b102f`（非快进，父 = main `7f16af09` + 分支尖端 `40f4513d`；合并树与分支尖端同树 `9d673c84`）。合并点全量门（主工作区缓存，在 `051b102f` 上）：**2471 / 0 / 99**。四段的来路：测试两段在门脚本里实跑——workspace 段 5790 秒（含编译：主工作区缓存对本批改过的 crate 须重建；宿主负载 4.5–11）、examples 段 512 秒；门脚本随后在两小时的后台时限处被停（`test-all EXIT rc=143`，当时正在跑 clippy 段），clippy 段（53 秒、零告警）与 fmt 段在同一提交上补跑通过——四段合计约 6356 秒。accept-m3 与 ui-verify 按面等价采纳：实跑它们的代码尖端 `500c376a` 与合并点的代码树逐字节相同（`40f4513d` 之后的提交只动文档），读数沿 §四（ALL PASS、655 / 655）。未推送——推送单独等令。

## 七、后续账

1. **批 N 七级**（`lt:` 信任面的纵深）：dream / 合规面消费位加属主过滤（`reconcile_archived` 与升格判重、晋升 / 泛化判重、画像探测、两后端的保留期豁免）；画像轮的单 `?` 中止；SQLite 保留期豁免的 session 形态收紧到 `lt:t:` 前缀。整族保留之后这些位对新造的伪造行已不可达，剩下的是存量行与纵深。
2. **「判权先于副作用」的收尾**：后端契约 `MemoryBackend` 加静默读口——直连形态的工具层持有行预检（`ensure_identity_row`）与 `memory_get` 本身仍是「先取行、后判」；REST 侧 `PATCH /api/memories/{id}` 与两条提案路由先 `lt.get` 后过 writer 门，被拒的写请求会触目标行的 recency（architecture §10 已知边界）。加口要动契约、两形态实现与测试转发，单独一批。
3. **重嵌改静默读**：`SearchEngine::embed_memory` 取行走存储层响读——有 embedder 的部署里 save / upsert 落库的新行一落库就带 `last_accessed_at`，没配 embedder 的部署为空。改走静默读是行为变化（两形态从此一致），须附行为证据。
4. `GET /api/conflicts` 的侧记忆快照（`side_memory`）用响读取两侧行——列一次审阅队列就把两侧行的 recency 刷一遍（基线既有）；换静默读是一行。
5. `source_view` 放行后触 recency 的那次读若失败，会让已聚合成功的调用整体报错——它现在只承担副作用，可考虑降级为 warn（行为变化，需证据）。
6. `memory_add` 的 `sources` 参数描述（prompt 面，改它须附行为证据）。
7. 不做：存量伪造提案行的巡检命令；按 id 探测的 404 / 403 之差；`lt:file:` 存量行不能再按键 upsert。批 N 四级遗留：`/status` 对目标行再判 Admin + 留痕。

