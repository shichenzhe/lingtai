# 判权先于副作用的收尾 + recency 卫生（批 N 八级）

> 状态：已合入本地 main（2026-12-20，合并提交 `a5d1cd85`，父 = main `9b9309e1` + 分支尖端 `748b593a`；未推送；合并点收口记档见 §六「合入记档」）。2026-12-19 开工，基线 main `9b9309e1`，分支 `authz-before-side-effects`，代码尖端 `b87f3053`，实施计划 `docs/superpowers/plans/2026-12-19-authz-before-side-effects.md`；验收口径见 §四，门读数、执行轨迹、裁定与仪器教训见 §六，后续账见 §七。

`last_accessed_at` 是检索加权的 recency 输入，而取它的读口有两个：响读（`get_memory`，先 `UPDATE last_accessed_at = now` 再 SELECT）与静默读（`get_memory_quiet`）。批 N 六级把 REST 单条 GET、`source_view` 的回表与 upsert 的判存探测改成了先判权、后响读，并记下三处同形态的欠账；本批把这些欠账收掉，并把四类「不是用户访问、却算了一次访问」的维护性读改成静默读：重嵌（含离线回填）、审阅队列的侧记忆快照、dream 横向对账的近邻回表、图谱命中的溯源状态回表。整批 wire 零变化——路由、状态码、应答体、MCP 工具 schema、存储契约都不动，动的只是取行次序与读口；唯一的例外记在 §三（`source_view` 下钻里那次只承担副作用的读失败，应答从整体报错变成正常聚合应答）。

## 一、事实（落笔前逐一核过；行号取自基线 main `9b9309e1`）

1. recency 只认 `last_accessed_at`：`weight_parts`（`crates/lingtai-search/src/engine.rs:1400-1425`）——空值不加成，有值按 `w_r·exp(−天数/τ)`（缺省 0.1 / 30 天）。检索命中本身会异步回写（`engine.rs:1551-1564`，失败仅 warn）；`MemoryDto` 不带 `last_accessed_at`。
2. 存储层两个读口：`get_memory`（`crates/lingtai-store/src/sqlite/memories.rs:13-29`——先 UPDATE 再 SELECT；PG 同义，`pg/memories.rs:61`）与 `get_memory_quiet`（不触；`backend/trait_def.rs:17-23`；窄视图 `views.rs:133` 同名转发）。
3. MCP 工具层（直连形态的 `backend.get` 是响读——`crates/lingtai-mcp/src/direct.rs:607-611` → `Lingtai::get`）：
   - `ensure_identity_row`（`crates/lingtai-mcp/src/lib.rs:702-715`）先 `backend.get` 取行、再 `authorize_row`；调用方四处：`source_view`（`:952`，Reader）、`memory_edit`（`:1067`，Writer）、`memory_deprecate`（`:1108`，Writer）、`reminder_ack`（`:1143`，Admin）。特权身份（超管 / 无身份）零后端调用直过。
   - `memory_get`（`:913-930`）先 `backend.get`，行在场才取授权快照判 Reader。
   - `source_view` 放行后逐个被指向行 `backend.get`（`:978-980`）——这一次读只承担副作用（下钻算被指向行一次访问），任一次 `Err` 让已聚合成功的调用整体报错。
   - 直连 `DirectBackend::propose_edit_as` / `propose_deprecate_as`（`direct.rs:751-799`）：先 `lt.get`（响读）→ `ensure_operator_scope`（owner 门）→ 门面 `propose_*_reviewed`（门面自己用静默读，`crates/lingtai-memory/src/facade.rs:343`）。
   - 直连 `DirectBackend::ack`（`direct.rs:811-820`）用静默读预取——ack 本身不触，它触 recency 的唯一来路是工具层预检的那次响读。REST `POST /api/memories/{id}/ack` 全程静默（`crates/lingtai-server/src/api/memories.rs:587-621`）。
   - 后端契约 `MemoryBackend`（`lib.rs:338-510`）17 个方法、没有静默读口；实现只有两个（`direct.rs:455`、`rest.rs:708`；crates / examples 全仓普查无第三个）。网关形态的 `backend.get` = REST `GET /api/memories/{id}`，其缺省分支自批 N 六级起是「静默读 → 判权 → 响读」；网关形态在工具层没有身份，守卫恒为信任态。
4. REST 三条写面先响读、后过 writer 门（`crates/lingtai-server/src/api/memories.rs`）：`patch_memory`（`:248` 取行 → `:257` 判）、`edit_proposal`（`:346` → `:355`）、`deprecate_proposal`（`:429` → `:438`）。其余按 id 的路由都已走静默读预取（`:88`、`:507`、`:557`、`:602`、`:650`、`:695`）。
5. 重嵌取行走响读：`SearchEngine::embed_memory`（`engine.rs:692-716`，`:698-701` `store.memories().get_memory(id)`）。调用位（非测试）十一处：写入面——编辑提案批准应用后的内容重嵌（`crates/lingtai-memory/src/service.rs:256`）、`DirectBackend::add` 落库后的内联重嵌（`direct.rs:263`、`:738`——长正文拆分臂（`add_extracted`）与单条臂；REST save `POST /api/memories` 与 MCP 直连 `memory_add` 共用这一条路径，`lingtai local` 网关形态的 `memory_add` 经 REST save 落到这里）、REST PATCH / upsert-by-source（`memories.rs:309`、`:1345`）；dream 五处（`encode.rs:884`、`profile.rs:584`、`promote.rs:678`、`:872`、`upgrade.rs:302`）；离线回填两处（`crates/lingtai-search/src/engine/engine_backfill.rs:69`、`:134`）。十一处都是维护性读，不是用户访问。门面 `lt.add` 落的行没有向量、`last_accessed_at` 为空，缺行由回填补（`tests/backfill_matrix.rs` 既有用例以此为前提）——带内联重嵌的写入面不止 MCP 直连，REST save 同样在列（收口订正：初稿把 REST save 写成「落的行没有向量」，是把 REST save 与门面 `lt.add` 混为一谈；整分支终审抓到）。后果：经 REST save、MCP `memory_add`、upsert、dream 各 pass 落库并内联重嵌的行一落库就带 `last_accessed_at`（出生即得 recency 加成），其余行要等回填；跑一次回填，被回填的行「最近访问」全被刷成当下——真实的访问信号被抹平。评测标准仪器是纯 BM25、不配 embedder（testing §2.6），重嵌路径在它上面是空转。
6. 全仓响读普查（非测试代码，`Lingtai::get` 与 `StoreBackend::get_memory` 两条线，逐个分类）——除上面几处外还有：
   - **维护性读两处**：dream 横向对账取近邻全文（`crates/lingtai-dream/src/cross_check.rs:282`——每次写入后的对账会把至多 N 条近邻的「最近访问」刷成当下）；图谱命中的溯源状态回表（`crates/lingtai-graph/src/service.rs:210`——只取 status 与过期位，溯源行未必在命中集里）。
   - **检索回表三处**：REST `/api/search`（`crates/lingtai-server/src/api/search.rs:439`、`:474`）与 MCP 直连 `memory_search`（`direct.rs:533`）逐命中响读回填 Dto——触的正是命中行，与引擎的命中异步回写对同一批行各写一次（冗余，但不是「触了不该触的行」）；本批不动（§三、§七）。
   - **刻意用响读的一处**：`lingtai eval --adopt` 用 `backend.get` 给 gold 集注入访问历史（`crates/lingtai-cli/src/cli/commands/eval/mod.rs:549`），不动。
   - **经标准入口的有权限读取四处**（整分支终审普查补列；都属「有读权的单行读取」，不是维护性读）：直连形态 `source_view` 取持有行（`crates/lingtai-mcp/src/direct.rs:979`，工具层预检之后）、网关形态的 `source` / `source_of`（`crates/lingtai-mcp/src/rest.rs:1130`、`:424`，经 REST 单条 GET，服务端先判权）、CLI `memory get`（`crates/lingtai-cli/src/cli/commands/memories/get.rs:13`，经 REST 单条 GET）、评测播种时每第三条行 GET 一次（`crates/lingtai-cli/src/cli/commands/eval/seeding.rs:79`——与 `--adopt` 同类的刻意注入）。
7. 审阅队列的侧记忆快照用响读：`crates/lingtai-server/src/api/conflicts.rs:58-64` `side_memory` → `store.get_memory`；`conflict_row_dto`（`:67-75`）每条矛盾取两侧行——列一次 `GET /api/conflicts` 就把两侧行的 recency 刷一遍。
8. 既有用例锁着现状：`crates/lingtai-server/tests/serve.rs:2925` `upsert_by_source_touches_recency_only_where_it_reembeds`（断言「更新臂重嵌经响读，触该行 last_accessed_at」）；`crates/lingtai-mcp/src/lib_tests.rs:844`、`:917`、`:955`（批 N 六级：下钻先判权后触——放行条目照常触，本批保留）；`crates/lingtai-server/tests/proposals.rs:1383` `get_memory_authorizes_before_touching_recency`（单条 GET 的同款用例，助手 `last_accessed` 在 `:1120`）。
9. 规模（行）：`crates/lingtai-search/src/engine.rs` 1862、`crates/lingtai-mcp/src/lib.rs` 1399、`crates/lingtai-server/src/api/memories.rs` 1667、`crates/lingtai-dream/src/cross_check.rs` 858、`crates/lingtai-graph/src/service.rs` 434；`crates/lingtai-mcp/src/lib_tests.rs` 2032（已超 2000——本批的 MCP 单元用例进 `src/access_tests.rs`，610 行）。
10. 测试夹具（可直接复用）：MCP `src/access_tests.rs`（8 条用例；`server()` / `id(user, is_super)` / `seed(lt, scope, body)` / `seed_due_fired` / `get` / `edit` / `deprecate` / `ack` / `assert_denied`）；MCP `tests/direct.rs`（47 条；`DirectBackend::new`）、`tests/rest.rs`（47 条；wiremock、`dto_json`、`rest_backend_get_404_is_none`）；server `tests/proposals.rs`（`authed_test_app` / `create_user` / `bearer` / `json_body` / `last_accessed`）、`tests/conflicts.rs`（`seed_pair(&lt, owner)` 返回矛盾行与两侧行 id、`get(&app, path, token)`、`ids`、`create_user_token`）、`tests/serve.rs`（`state_with_embedder` / `upsert_seed` / `push_upsert` / `last_accessed`）；memory `tests/backfill_matrix.rs`（两后端矩阵 `harness().await`、wiremock 桩 embedder、`lt.backfill_embeddings` / `lt.reembed_step`）；dream `tests/cross_check.rs`（19 条；`knn_harness` / `active_memory` / `seed_vector` / `chat_returning`）；graph `tests/graph_hits.rs`（9 条；`seed_two_node` / `GraphService::new` / `set_entity_graph_query` / `search_graph_hits`）。

## 二、设计

1. **后端契约加静默读口**：`MemoryBackend::get_quiet(&self, id: &str) -> anyhow::Result<Option<MemoryDto>>`（无缺省实现——编译期强制两形态覆盖；契约 17 → 18 个方法，≤ 20）。直连形态走 `lt.store.get_memory_quiet`；网关形态委托 `get`（授权在 serve 的 REST 面，单条 GET 缺省分支已先判权；工具层对网关形态不调它——无身份不走行级门）。
2. **工具层「静默读 → 判权 → 响读」**：
   - `ensure_identity_row` 的取行改 `get_quiet`：被拒的请求不触持有行；判过的请求由后续操作自己的取行触（`source_view` 的聚合、`memory_edit` / `memory_deprecate` 的门面前取行）；`reminder_ack` 从此两形态都不触（REST ack 既有口径——ack 是消费确认，不是检索）。
   - `memory_get`：非特权身份先 `get_quiet` 判 Reader，通过后才 `get`；响读后按现 scope 复判（批 N 六级 REST 单条 GET 同款）。超管与无身份直接响读（现状）；行不在场回 null 且不为它取授权快照（现状）。
   - `source_view` 的持有行：聚合返回后按聚合到的现 scope 对持有行再判一次 `reader`（与 `memory_get` 同款；尾项）。
   - `source_view` 放行后的逐行响读抽成 `touch_pointees`，失败降级为 warn（检索命中回写同款——只承担副作用的读不炸主路径）。
   - 直连 `propose_edit_as` / `propose_deprecate_as`：静默读 → not found → owner 门 → 响读 → 按响读到的现 scope 再判一次 owner 门（门面的 propose 不带 operator 守卫，这道门是直连提案路径上唯一的 operator 判定）。
3. **REST 三条写面改序**：`PATCH /api/memories/{id}`、`POST …/edit-proposal`、`POST …/deprecate-proposal` 统一走一个助手 `row_for_write`：静默读（缺 id 404，应答体沿用三条写面既有形态）→ 判 Writer（403）→ 响读（缺 id 404）→ 按响读到的现 scope 复判 → 返回响读到的行（PATCH 的 `old` 即它，merged 携带 get 时刻 status 的 TOCTOU 收口不变）。
4. **重嵌改静默读**：`embed_memory` 的取行换 `get_memory_quiet`；十一处调用位不动。
5. **审阅队列快照改静默读**：`side_memory` 换 `get_memory_quiet`。
6. **横向对账的近邻回表改静默读**：`cross_check` 取近邻全文换 `get_memory_quiet`。
7. **图谱溯源回表改静默读**：`GraphService` 取溯源记忆 status / 过期位换 `get_memory_quiet`。

**不变量**（改后成立，写进 architecture）：被拒的请求不触任何行的 `last_accessed_at`。触 recency 的只有三类——检索命中（引擎的命中异步回写；REST `/api/search` 与 MCP 直连 `memory_search` 逐命中回表的响读对同一批行重复写一次，已知冗余，§七）；有读权的单行读取（REST 单条 GET 缺省分支、MCP `memory_get`、`source_view` 对持有行与放行条目的下钻）；有写权的编辑取行（REST PATCH 与两条提案路由、MCP `memory_edit` / `memory_deprecate`）。其余一律静默：status / ack / versions / rollback、重嵌、回填、审阅队列快照、横向对账的近邻回表、图谱溯源回表。

## 三、边界

- **须记档的行为变化**：
  1. 配了 embedder 的部署里，落库时带内联重嵌的行（REST save——也是 `lingtai local` 网关形态 `memory_add` 的落点、MCP 直连 `memory_add`、REST upsert-by-source、dream 各 pass 的产物、批准应用的编辑提案；REST PATCH 不在此列——它是有权限的编辑，取行门那次响读仍写该行）不再带 `last_accessed_at`——与没配 embedder 的部署一致；出生即得的 recency 加成（缺省权重下 ×1.1 起、30 天衰减）消失，直到它被检索命中或被有权限地读取；
  2. 回填不再抹平访问信号；
  3. 列审阅队列不再刷两侧行；
  4. MCP 直连形态的 `reminder_ack` 不再触目标行（对齐 REST ack）；
  5. 直连形态被 owner 门拒的提案请求不再触目标行；
  6. `source_view` 放行后的下钻读失败不再让调用整体报错（降级 warn）；
  7. dream 横向对账不再触近邻行；
  8. 图谱命中不再触溯源行。
- **不做**：检索回表三处逐命中响读（触的正是命中行——改静默要先找到不与异步回写赛跑的确定性断言，另开）；`memory_add` 的 `sources` 参数描述（prompt 面）；`/status` 对目标行再判 Admin + 留痕（批 N 四级遗留）；存量伪造行巡检与批量处置；畸形 4+ 段 scope 的修法；保留期豁免按 owner 绑定；画像轮窄窗；网关形态 `source` 的回表（仍经 REST 单条 GET，服务端已先判权）；按 id 的 404 / 403 之差（不在场恒 404 / null、在场才 403 / `invalid_params`——这个差本身就区分在场与不在场；是现状，本批不改）。
- **wire 零变化**：路由、状态码、应答体、MCP 工具 schema、存储契约签名、schema 与迁移都不动。`MemoryBackend` 加口是 lingtai-mcp 的 pub trait，仓内只有 direct / rest 两个实现位。例外一处：`source_view` 放行后的下钻读失败，应答由 `internal_error` 整体报错变成正常聚合应答（上面第 6 条）——失败路径上的应答变化，成功应答不变；冻结契约档案第 17 条 (d) 同记。
- **静默读与响读之间的窄窗**：行在两次读之间被迁 scope——按响读到的现 scope 复判（与批 N 六级单条 GET 同款）；复判不过时那一行已被触一次，接受。
- **行为门**：不涉及 LLM prompt / 解析。第 4 条是检索可见性变化，证据 = 调用面普查（事实 5）+ 桩 embedder 的两后端集成用例 + 排序函数不变（只换了时间戳的来路）；不跑真模型——标准仪器是纯 BM25、不配 embedder，重嵌路径在它上面是空转；混合检索矩阵臂（真 embedder）不重跑，如实记档。
- **不动的面**：Web UI（`static/` 与 Web 路由文件零改动）、dream 各 pass 的产出（横向对账只换读口，判定与动作不变）、CLI。

## 四、验收读数

验收口径（读数收口时填在 §六）：

- **尖端全量门**：`scripts/test-all.sh`（`--all-targets`，四段）在分支代码尖端上跑——预期用例数 2479 → 2489（+10：MCP 单元 3、MCP 集成 2〔direct 1 + rest 1〕、server 2、memory 两后端 1、dream 1、graph 1；按 `-- --list` 的真实命中数在计划里钉死），零失败；PG 臂真跑。
- **变异核验**：每条新断言都能被点名的变异打红（清单见计划）。
- **不重跑的面与依据**：ui-verify 与 accept-m3——`static/`、Web 路由文件、`scripts/`、`integrations/` 零 diff；accept-m3 走的 REST 面只有取行次序变化。收口时以 `git diff --stat` 的空输出为据。
- **行为门**：不适用（§三）。

## 五、对标（产品事实为「推断」，未逐条核过文档）

| 议题 | 业界做法 | 本仓现状（改前） | 本批 |
|---|---|---|---|
| 授权与副作用 | 访问控制检查先于任何状态变更；拿到对象的引用不代表有权对它动手（OWASP API Security 的对象级授权一条） | 五处取行路径先读后判，被拒的请求也触 recency | 静默读 → 判权 → 响读 |
| 维护性访问与用户访问 | 推荐系统把系统、爬虫、后台任务的访问从使用信号里剔除，埋点区分用户行为与后台作业 | 重嵌、回填、审阅队列快照、横向对账、图谱回表都算一次访问 | 维护性读走静默口 |
| 失败隔离 | 只承担副作用的调用失败降级，不拖垮主结果（best-effort side effects） | 下钻触 recency 的读失败让整个 `source_view` 报错 | warn 降级 |

## 六、执行轨迹与门

- 规格与计划 `0b5a6570`；分支 `authz-before-side-effects`（基线 main `9b9309e1`）。计划修订两笔（`833250f1` 提案族取行段收成 `gated_target`；`cf087408` 预演抓到的两处落点错误）、规格 / 计划订正一笔（`db699750`，预演抓到的五处）、规格措辞订正一笔（`0da9adb8`，点明 wire 零变化的唯一例外）。
- 任务 1 `1442a761`；任务 2 `77c4ce66`；任务 3 `76ebdbfe`；任务 4 `2446d981`；任务 5（文档两语）`47483ceb`；整分支终审后的修复波次 `d54a979b`（代码）+ `c8928f62`（文档）；定向复审后的尾项 `b87f3053`（代码）+ `6d2030ac`（文档）；收口记档是其后的一笔。代码尖端 `b87f3053`。
- **门**：尖端全量门 ALL PASS **2489 / 0 / 99**（552 秒）——`scripts/test-all.sh` 四段在 `6d2030ac` 上实跑（代码树 = 代码尖端 `b87f3053` 的 `crates/`；`^\test result:` 行求和、99 个 Running 段）。同一读数在本批得过三遍：修复波次之前的 `47483ceb`（625 秒）、修复波次之后的 `c8928f62`（551 秒）、尾项之后的这一遍，三遍之间只有本批自己的修复与文档提交。较上一校准净增 10 例：MCP 单元 3（持有行预检、`memory_get`、下钻降级）、MCP `tests/direct.rs` 与 `tests/rest.rs` 各 1、server `tests/proposals.rs` 与 `tests/conflicts.rs` 各 1、memory 两后端矩阵 1、dream 1、graph 1，全在既有测试二进制内、目标数不变。变异十六条全部 killed（最终代码尖端 `b87f3053` 上；`d54a979b` 与 `2446d981` 上同）：计划清单十条 + 控制者加的六条——只把 REST 三条写面或直连提案两函数之一换回旧序的逐调用位变异五条（各自红在点名用例里对应那一段的断言上）、「下钻读失败即中止」一条；每条都有点名用例的 FAILED 行与断言文案，逐条还原后盘面干净。ui-verify 与 accept-m3 不重跑：`static/`、Web 路由文件、`scripts/`、`integrations/`、配置示例、`Cargo.toml` / `Cargo.lock` 对基线零 diff；accept-m3 走的 REST 面只有取行次序变化、应答不变。合并点读数见本节「合入记档」。
- **审查链**：任务审查四组 Approved（任务 1–4；Minor 共 2 + 0 + 2 + 0 条，全部裁定不改）；整分支终审（opus）「With fixes」0 Critical / 2 Important / 9 Minor → 修复波次 `d54a979b` + `c8928f62` → 定向复审（opus）十一条全部处置或已排期——复审在修复 diff 里抓到一处新引入的文档与代码相反（REST PATCH 被列进「不再带 `last_accessed_at`」的写入面）与两处 Minor（规格后果句、行号标注）→ 尾项 `b87f3053` + `6d2030ac`（连同范围外观察第 1 条：`source_view` 的持有行响读后补复判；第 2 条记 §七 第 8 条）。
- **执行订正**（计划与现实的差）：
  - 预演（派发前在临时检出里按 TDD 把四个任务真跑一遍）抓到五处：`tests/direct.rs` 的 `NewMemory` 已由文件后半段的一行 `use` 导入（再加是 E0252）；`gated_target` 的落点写进了 `impl MemoryBackend for DirectBackend` 块（提案一族是 trait 方法）；矩阵用例原设计靠 `lt.add` 触发内联重嵌——写路径并不普遍嵌记忆；`reembed_step` 只要处理过条目就回游标，「一步到尾」断言先红；规格把 `service.rs:256` 定性成「add 钩子」（实为编辑提案批准应用后的重嵌）。
  - 规格落笔时的响读普查漏了两处维护性读（横向对账的近邻回表、图谱溯源回表）——开工前复核时补进本批；整分支终审又补列了经标准入口的有权限读取四处（§一 第 6 条）。
  - **整分支终审抓到规格的事实错误**：§一 第 5 条把 REST save 写成「落的行没有向量」——REST save 与 MCP 直连 `memory_add` 共用 `DirectBackend::add`，落库后同样内联重嵌；`direct.rs:263` / `:738` 两处调用位的归类也错。根因是预演订正时只顺着「`lt.add` 不嵌记忆」改了用例，没有对每个内联重嵌调用位反查能到达它的客户端入口。
  - 修复波次自己也引入过一处文档错误：把 REST PATCH 列进「不再带访问时刻」的写入面——是从 §一 第 5 条的调用位清单（那里列 PATCH 是对的）顺手带进来的，定向复审抓到。
  - 计划侧笔误四处（`tests/serve.rs` 条数 98 → 104、`tests/graph_hits.rs` 的条数、两处行号）——任务 5 订正；测试条数按 `grep -c 'tokio::test'` 数会漏掉同步 `#[test]`。
  - 终审报告自己的两处依据经对码核实不成立：「REST save 是 Claude Code hooks 实际打的那一面」——hooks 三脚本走采集与只读 CLI，不写 REST save，记档时不采；「门面随后的静默重读自带 operator 守卫，`gated_target` 不复判也无害」——门面与服务层的 `propose_*` 没有任何 operator / writer 判定，`gated_target` 是直连提案路径上唯一的一道 operator 判定（角色门在工具层），所以改成补代码（响读后按现 scope 复判）。
  - 与计划的偏离：文档落在架构 §10 已知边界（「谁写 `last_accessed_at`」一条），不是计划写的「recency 一节重写」；检索回表冗余并入该条的括号、没有独立成条。
- **裁定**（全账在执行账本，这里只列会影响后续的）：
  - 检索回表三处逐命中响读不动——触的正是命中行，只是与引擎的命中回写重复写一次（§七 第 1 条）。
  - 三条 REST 写面的 404 应答体沿用既有 `memory {id}` 形态（换形态就是 wire 变化）。
  - `touch_pointees` 的降级用例直接调私有助手 + wiremock（整链注入要一份十八方法的包装）；修复波次里补了第二个被指向行，锁住「某一行读失败不拖累其余行」。
  - 任务 4 两条用例不补「响读一次之后 `is_some()`」的正向锚——红测差分即同路径的正向对照，存储套件另有机制级锚。
  - `MemoryBackend` 加口后 18 个方法（≤ 20），不拆 trait。
  - **新行不带出生加成**：改前配了 embedder 时新落的行一出生就带 `last_accessed_at`，那是重嵌走响读带出来的偶然值（回填还会把它抹平），不是设计；本批之后 recency 只反映真实访问。要不要让创建时间自带一份新鲜度、要不要补混合检索矩阵臂的读数，**等仓库主人裁定**（§七 第 2、3 条）；裁定前不动排序。
- **仪器教训**：
  - 调用位清点对了不等于归类对了：对每个维护性读调用位，要列出能到达它的客户端入口（REST save → `DirectBackend::add` 就是这样漏的）。
  - 审查报告里的依据也要对码：两条「无害」「实际打的就是它」的说法都是读码推翻的。
  - 子代理的显示层会吃掉行首的 `for `（实现者误报「简报缺 `for`」）、过滤测试输出与 `assert_eq!` 里的数字——读数以落盘文件为准，数值用 grep 对字节核。
  - JS `String.replace` 对字符串锚点只换第一处（预演驱动脚本与变异生成串各踩一次）；`Result` 不实现 `IntoFuture`。
  - 变异核验的判决函数要对每份读数文件用各自的点名用例名——摘要误记过一行 SURVIVED，按原始读数核回；逐调用位变异值得做：预演时真实出过「两条同形调用位只改了一条」的回归形态。
  - 控制者自己的派单说明也会写错（把任务 3 用例的形态写进了任务 4 的自审清单）——实现者问「说明对不上」时先核简报。

### 合入记档（2026-12-20）

仓库主人 2026-12-20 裁定「继续」——对上一报告「停在合并确认点」的放行。合并提交 `a5d1cd85`（非快进，父 = main `9b9309e1` + 分支尖端 `748b593a`；合并树与分支尖端同树 `a0b88987`）。合并点全量门**不在主工作区重跑，按树等价采纳**：合并树就是分支尖端的树（`cat-file` 核过两个 tree 哈希相同），分支尖端相对实跑门的 `6d2030ac` 只多一笔文档提交（收口记档 `748b593a`，六个文档文件；没有任何用例读取这几份文档），门的代码树 = 代码尖端 `b87f3053`，所以上面「门」一条的读数就是合并点的读数——**2489 / 0 / 99**（552 秒，`scripts/test-all.sh` 四段）与变异十六条全 killed。ui-verify 与 accept-m3 同理不重跑（`static/`、Web 路由文件、`scripts/`、`integrations/`、配置示例、`Cargo.toml` / `Cargo.lock` 对基线零 diff）。合并时 main 仍在基线 `9b9309e1`（未前进）、两边盘面干净、没有在跑的门；合并提交对基线的改动面与分支尖端对基线逐项相同（32 个文件，+2288 / −135）。未推送——推送单独等令。

## 七、后续账

1. 检索回表逐命中响读的冗余：REST `/api/search`（两处）与 MCP 直连 `memory_search` 回填 Dto 时各做一次同步响读，与引擎的命中异步回写对同一批行各写一次——每条命中多一次同步 UPDATE。改静默不影响 wire（`MemoryDto` 不带 `last_accessed_at`），但要先给「回表不触」找到不与异步回写赛跑的确定性断言（如可关掉命中回写的测试开关），另开一批。〔已闭合：REST 两处随批 N 九级（`2026-12-20-recency-creation-anchor.md`，单点 `hit_rows`）、直连 `memory_search` 随批 N 十级（`2026-12-20-direct-search-quiet-backfill.md`，单点 `hit_dtos`）；「回表不触」的确定性断言落在不经引擎、手工构造命中的单元用例上（回填后 `last_accessed_at` 仍为空），端到端用例只锁正向——经引擎的路径上响读与命中回写在 store 上的痕迹相同。〕
2. 「新鲜度」要不要按创建 / 修改时间算：本批之后 recency 只反映真实访问；想让新记忆自带出生加成是一个设计决定（`weight_parts` 的输入换成 `max(last_accessed_at, created_at)` 或单列一项），等仓库主人裁定。
3. 混合检索矩阵臂（真 embedder）上的读数：本批没重跑，需要时按 testing §1.1 的配方补。
4. `memory_add` 的 `sources` 参数描述（prompt 面，改它须附行为证据）。
〔2026-12-29 清账回标：已做（清账 ⑤ 组，提交 `cc7f1cdc`）——`memory_add` 的 `sources` 参数带描述（含保留前缀警告）；行为证据：边界场景一组两臂对照 + 服务端守卫守住，写场景基线饱和、量不出增量（testing §2.16 / §2.15）（清账台账 #61）。〕
5. `/status` 对目标行再判 Admin + 留痕（批 N 四级遗留）。
   〔2026-12-31 三轮清账回标：仓库主人裁定做——状态转移面对象级再判 Admin + 越权留痕（memories.status_denied），五端点同款；提交 ada9d44f。〕
6. 批 N 七级规格 §七 的七条不变：保留期豁免按 owner 绑定、存量伪造行巡检与批量处置（等裁定）、pending / conflict 画像行口径、画像探测的前缀共享、画像轮探测与更新之间的窄窗、畸形 4+ 段 scope 与精确相等的交互（修法等裁定）、批 N 六级其余条目。
7. 网关形态若日后带上非超管身份：工具层的 `needs_row_gate` 按身份判、`ScopeGuard::is_privileged` 按守卫判（`RestBackend::scope_guard` 恒回信任态、不读身份），两者会分叉——`memory_get` 会打两次 REST GET（目标行多触一次），判权仍由 REST 面承担、不漏判。要带身份时先让 `scope_guard` 读身份。
8. 直连提案路径的角色门只判在工具层那次静默读到的 scope 上（`ensure_identity_row` → `propose_*_as` → `gated_target`）；`gated_target` 响读后的复判只覆盖 owner 门。行从调用者有角色的 scope 迁到无角色的 scope 的窄窗（只经 rollback 还原 scope 触达）里，直连形态仍会落提案，REST `row_for_write` 会拒。要补须把守卫带进后端契约（`propose_*_as` 加参数）。
   〔2026-12-31 三轮清账回标：仓库主人裁定做——角色门进 store 契约（`propose_edit_as` / `propose_deprecate_as` 加 guard 参，`gated_target` 响读后 `authorize_row` 复判 Role::Writer；窄窗 = 行经 rollback 还原 scope 触达），提交 ada9d44f。〕
〔2026-12-29 清账回标：需仓库主人裁定——属收紧鉴权（守卫进后端契约、`propose_*_as` 加参），清账口径下安全类不由批会话自裁（清账台账 #65）。〕
