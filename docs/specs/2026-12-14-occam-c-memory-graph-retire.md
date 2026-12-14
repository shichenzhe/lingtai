# 奥卡姆退役批 C：记忆边图谱退役（2026-12-14）

**性质**：奥卡姆退役程序的第三批代码批（总账：[`2026-12-12-occam-program.md`](2026-12-12-occam-program.md)），纯删除：退役「记忆边图谱」——dream 的 `link` pass、它写出的 `memory_edges` 的读写面、图谱存储后端（关系 CTE / AGE / Neo4j 镜像）与 WebUI 的 `/app/graph` 页。**不动另一张图**：实体图（`entity` pass、`entities` / `entity_relations` 两表、`/api/graph/entities`、`/api/entities*`、`/app/entities`、Agent 用的 `graph_hits`）。**线协议变更**：REST 路由条目 80 → 79、方法处理器 100 → 99（删 `GET /api/graph`）、MCP 工具面不变（仍是十二件）、dream 由八 pass 收到七个；配置删除：`[dream.link]` 段（`top_n`、`sim_floor`）、`[storage.postgres] graph_backend`、`[storage.graph]` 段（`graph_backend` 与 `neo4j` 子表）。**升级锐边比前几批大**：两份样例配置的 `[storage.postgres]` 段都带着 `graph_backend = "relational"`，照旧样例配的部署升级必撞（§3.4）。**实施计划**：`docs/superpowers/plans/2026-12-14-occam-c-memory-graph-retire.md`。本文件是记档位（范围、设计、涟漪清单、裁定；收口时把 SDD 账本的终态裁决段滚进 §八）。

> **规划时的事实面（2026-12-13～14，事前普查 + 承重断言逐条复核）**：普查报告在 SDD 账本目录（`.superpowers/sdd/2026-12-13-occam-run/c-facts.md`，不入库），控制者复核过的承重断言有六条——`memory_edges` 的生产读者只有图查询面与清除类路径；`graph_hits` 只走 store 的实体视图、不经 `GraphBackend`；`GraphBackend` 三方法三实现都在 `crates/lingtai-graph/src/lib.rs`（2771 行，超 2000 行上限）；`neo4rs` 是唯一的图引擎专用依赖（AGE 走 sqlx 裸 SQL）；`lingtai eval --warmup-secs` 的记忆臂轮询 `/api/graph`；`cytoscape` 前端库被实体页共用。六条于 2026-12-14 在批 B 之后的分支尖端（`2f093343`）上逐条复核仍成立；草稿里引用的行号与计数（`link.rs` 804 行、`graph.js` 319 行、`gph.*` 二十一键、`common.js:336`、`ui.rs:172`、`ui.yml:70`、`run.rs:45`）同步核过。

## 一、判定依据

| 项 | 判定 | 读码依据 | 业界对标 |
|---|---|---|---|
| `link` pass（小模型给记忆两两判连边 → `memory_edges`） | 真多余 | 边的唯一写入来源是它；边的读者只有 WebUI `/app/graph`（经 `GET /api/graph`）与清除类路径（purge、合规清除——只删不读）。检索侧的图路融合已于 2026-11-25 经 A/B 判负移除（边进排序 MRR −19.4%）。Agent 用的 `graph_hits` 走实体图（`entities` / `entity_relations`），不读 `memory_edges`。导出、stats、MCP 工具、hooks 对这张表零接触。成本：每轮一次小模型调用，且需要嵌入器 | 记忆产品里的「图」是实体—事实图：Graphiti 的节点是来源片段（`EpisodicNode`）、实体（`EntityNode`）与社区，边是 `EntityEdge`——一条边就是一个事实，带「引用这条事实的片段 id」做溯源。没有「记忆与记忆之间由模型判定加权连边」的形态。本仓两张图并存，实体图对应业界形态，记忆边图是多出来的那张 |
| `GraphBackend` 三实现（关系 CTE / AGE / Neo4j） | 随边退役 | 三个方法（`graph_neighborhood`、`sync_edges`、`rebuild_graph`）全部只服务 `memory_edges`：`RelationalGraph` 经 `edges_for` 递归 CTE 查表；AGE 与 Neo4j 是这批边的镜像，启动时从 `memory_edges` 重建。实体图与 `graph_hits` 不经它 | Graphiti 把实体—事实图存进图数据库（Neo4j 等）。本仓的实体图在关系表上，图数据库只镜像了要退的这张——退掉之后，本仓在「图数据库承载实体图」上与业界有差距（见 §七，不在本批） |
| `GET /api/graph` 与 `/app/graph` 页 | 随边退役 | 唯一的边读者。`/api/graph/entities` 与它在同一个文件、同一个前缀下，但读的是实体图，不在本批 | 记忆产品的关系可视化是「实体 → 相关记忆」（mem0 平台版图功能按共享实体关联，检索摘要）。本仓的 `/app/entities` 即这一形态 |
| `memory_edges` 表 | 停写不删（总账裁定 3） | 清除类路径要继续删行（purge 一个用户要连带删掉这个用户的边）；建表与自愈迁移留着，让新库与旧库同形 | 产品的通行做法是派生数据在功能下线后的下一版 schema 里清理；本仓给存量一个版本的缓冲 |
| 评测 `--warmup-secs` 的记忆臂 | 随边退役 | 记忆臂轮询 `GET /api/graph` 的边集到收敛——等的对象不存在了。管线臂等的是 encode 累计扫描数，与图无关 | — |

对标来源档次：Graphiti（`graphiti_core/nodes.py`、`edges.py`）为 2026-12-14 经 GitHub API 取到的仓库原文，**已核实**；mem0 的 `Memory` 类方法面为已核实原文（无邻域或连边接口），平台版图功能的形态是首轮的检索摘要；「派生数据在下一版 schema 清理」是知识面。

## 二、目标与非目标

**目标**

1. 删 `link` pass：dream 由八 pass 收到七个；`[dream.link]` 段（`top_n`、`sim_floor`）删除。
2. 删记忆边的写入链：`Lingtai::replace_edges` → `GraphService::replace_edges` → `EntitiesRef::replace_edges` → `StoreBackend::replace_edges` → 两后端实现，连同写入校验、PG 的同事务图同步钩子。
3. 删记忆边的读取链与图谱后端：`GET /api/graph`、`graph_neighborhood` 全链、`GraphBackend` 契约与三个实现、`GraphBackendKind`、`StoreBackend::edges_for`。
4. 删图谱后端的配置与装配：`[storage.graph]` 段（含 `neo4j` 子表）、`[storage.postgres] graph_backend`、「sqlite + age 拒绝」校验、`neo4rs` 依赖。
5. 删 `/app/graph` 页及其入口（导航、记忆详情页的「图谱邻域」按钮、壳页标题键）。
6. 评测 `--warmup-secs` 的记忆臂边集轮询退役；选项本身留给管线臂。
7. 测试环境与容器定义随动：`LINGTAI_TEST_AGE_DSN`、`LINGTAI_TEST_NEO4J_URI` 两路真库矩阵退役；`environments/` 的镜像定义与集群编排去掉 AGE 与 Neo4j。
8. `memory_edges` 表停写不删。
9. 存量只读面保留：`dream.link` 事件常量、种类目录项、审计白名单项。
10. 文档口径滚动。

**非目标**

- 不动实体图：`entity` pass、`entities` / `entity_relations` 两表及其 DAO、`GET /api/graph/entities`（路径不改名）、`/api/entities*`、`/app/entities`、`graph_hits` 管线、`[dream.entity_graph]` 两键。
- 不 DROP `memory_edges` 表，不动它的建表与自愈迁移、purge 与合规清除里的删行（§七 记欠账）。
- 不把 `lingtai-graph` 并进别的 crate——边界不变，只剩实体面。
- 不动 `promote`、`entity`、`profile` 等 pass，不动检索排序与任何 prompt。
- 不做数据迁移。

## 三、设计

### 3.1 `link` pass

删 `crates/lingtai-dream/src/link.rs`（804 行）与其测试 `crates/lingtai-dream/tests/link.rs`；`PASS_ORDER` 去掉 `link`，成为 `encode`、`audit`、`upgrade`、`merge`、`profile`、`entity`、`promote` 七项；调度器的 `"link"` 分派臂、`DreamLoop` 的 `link_top_n` / `link_sim_floor` 两字段与捕获、启动日志里的两个字段随删；`LinkCfg` 与 `[dream.link]` 段删除。`EVENT_DREAM_LINK` 常量保留（§3.9）。**循环存活**（批 A 的 R-A-10）：调度器的启动判据不动。

启动告警文案（`crates/lingtai-server/src/run.rs`）只删括注：`dream LLM 五级将跳过：未配置 llm.chat`。「五级」数的是没有 `llm.chat` 就整级跳过的 LLM 级（encode / audit / upgrade / merge / profile，与 `dream_sched.rs` 的降级说明同口径）；链接级没有 chat 时降级跑纯规则边，从来不在这个计数里，级数不随本批变。

### 3.2 写入链

删到存储契约为止：`Lingtai::replace_edges`、`GraphService::replace_edges` 与 `set_edge_mirror` 及 `edge_mirror` 字段、`EntitiesRef::replace_edges`、`StoreBackend::replace_edges`、SQLite 与 PG 的实现与两处桥接、写入校验 `ensure_edge_input` / `ensure_edge_scopes`、行类型 `NewEdge` 与归一函数 `canonical_edge`（删后若另有使用者则以编译结果为准）、PG 的 `EdgeSyncHook` 与 `set_edge_sync` 注入口、`EdgeMirrorHook`、测试替身里的转发。`replace_edges` 在仓内只有一个调用方（link pass），删后无悬空语义。

### 3.3 读取链与图谱后端

- **REST**：删 `GET /api/graph` 路由与它的处理器；`apply_graph_row_visibility`（只作用于记忆边的子图）随删；`resolve_graph_hops` 实体路由仍在用，保留。`/api/graph/entities` 的路径与处理器不动。
- **门面与服务**：删 `Lingtai::graph_neighborhood`、`Lingtai::set_graph_backend`；`GraphService` 删 `graph` 字段、`set_graph_backend`、`graph_neighborhood`，保留 `set_entity_graph_query`、`entity_graph_enabled`、`entity_graph_hops`、`search_graph_hits`、`entity_neighborhood`。
- **图谱后端**：删 `GraphBackend` 契约、`RelationalGraph` / `AgeGraph` / `Neo4jGraph` 三个实现、`GraphBackendKind`、`GraphNode` / `GraphEdge` / `SubGraph` 三个类型，以及 `crates/lingtai-graph/src/lib.rs` 里对应的测试模块（三实现等价矩阵、AGE 与 Neo4j 的真库夹具）。删后该文件只剩模块声明与再导出，2771 行的超限随之消失。
- **存储契约**：删 `StoreBackend::edges_for` 与两后端实现、桥接、行类型 `Edge`（`EdgeRow`）。`PurgeCounts.edges` 是清除计数的键，保留。

### 3.4 配置、装配与依赖

- 删 `LinkCfg`（`[dream.link]`）、`GraphCfg` 与 `Neo4jCfg`（`[storage.graph]` 段）、`StorageCfg.graph`、`PostgresCfg.graph_backend` 五处结构体或字段；`crates/lingtai-server/src/storage.rs` 的 `open_lingtai` 里六个分支（SQLite 的 relational / age 拒绝 / neo4j，PG 的 relational / age / neo4j）收成一个不分形态的打开路径，「sqlite + age 拒绝」的校验随删。
- **升级锐边——存量配置残留即启动失败**：`graph_backend = "relational"` 与 `[dream.link]` 段（`top_n` / `sim_floor`）在**两份样例配置**（`config.example.toml` 与 `config.server.example.toml`）里都是生效行（前者在 `[storage.postgres]` 段）；配置整体严格解析，与 `backend` 取值无关——照旧样例配出来的部署升级时都会因 `unknown field \`graph_backend\`` 起不来；解析在第一个未知字段处就停，删掉这一行后下次启动接着报 `unknown field \`link\``，两处都要删。这与批 B 删 `[dream.feedback]` 段和 `search.exposure_log` 是同一类锐边，并非本批独有：批 B 之前两份样例里同时带着 `[dream.link]` 段、`[dream.feedback]` 段、`search.exposure_log` 与这一行，跨批次升级的部署按升级清单把残留行逐一删掉即可（清单在 configuration §16，批 B、批 C 各一块）。沿「退役即删」的既定口径不设兼容期、不加「已移除键照收」的分支；冻结契约档案里记为「门槛（每批）」清单的一条（本批对 MCP wire 零变更，不进 MCP wire 破例清单），部署文档的升级须知置顶。业界对照（知识面，未逐条核实）：主流产品移除配置键的两条路是「拒绝并指名」（Kubernetes 服务端严格校验对未知字段报错、Elasticsearch 对未知设置报错）与「接受并告警一个版本」（PostgreSQL 对无法识别的参数只告警）；本仓属前者，报错带行号与键名，属通行形态。更友好的「已移除键迁移提示」是跨批欠账（批 B 终审已记），不在本批。
- `crates/lingtai-graph/Cargo.toml` 去掉 `neo4rs`，workspace 根 `Cargo.toml` 的 `[workspace.dependencies]` 同步；`Cargo.lock` 由构建自动收敛。
- **`/api/system/config` 的 `auth.secrets.neo4j_password` 密钥位一并删**（后端 `api/system.rs`、前端 `system.js` 与 `i18n.js`、`tests/system.rs` 的用例）：它是 Neo4j 配置的附属读数，留着就是指向已删配置的恒 `false`。

### 3.5 接口与前端

- 删 `static/html/graph.html` 与 `static/js/graph.js`（319 行）。
- `static/js/common.js` 的 `MENU`（导航与命令面板的单一事实源）去掉 `/app/graph` 一行；`static/js/memory-detail.js` 去掉「图谱邻域」按钮；`static/js/i18n.js` 删 `gph.*` 二十一键、`nav.graph`、`mem.graph.link` 的 zh、en 两份。
- `crates/lingtai-server/src/ui.rs` 的 `SHELL_TITLE_KEYS` 去掉「记忆图谱 · 灵台」一行，`locales/ui.yml` 删 `shell.title.graph`。
- **`static/js/vendor/cytoscape.min.js` 保留**：`/app/entities` 页在用。
- 浏览器级验证 `scripts/ui-verify/suite-pages.cjs` 里对 `/app/graph` 的断言（侧栏入口、页面加载、空态、请求序、记忆详情入口等）删除或改向 `/app/entities`；`suite-console.cjs` 里借 `/app/graph?seed=` 做的范围建议检查改走 `/app/entities`。

### 3.6 评测预热

`crates/lingtai-cli/src/cli/commands/eval/warmup.rs` 删 `graph_edge_total`、`warmup_converge`、`warmup_summary_line` 与它们的常量；`eval_body` 的记忆臂不再有预热等待；`--warmup-secs` 选项保留给管线臂（`warmup_encode_converge`），帮助文案由「边集收敛」改成「管线臂 encode 累计扫描数收敛」；记忆臂带 `--warmup-secs` 时在 stderr 打一行提示（该选项只对管线臂生效），沿用同文件 `adopt_pipeline_note` 的「显式提示而非静默忽略」惯例。评测测试里的 `/api/graph` 有状态替身随删。

### 3.7 测试环境与容器定义

- `scripts/test-all.sh`：不再注入 `LINGTAI_TEST_AGE_DSN`，Neo4j 的注释与示例行删除；导出列表随动。
- `CLAUDE.md` 的测试矩阵由「单容器三库」改成两库（`lingtai_tantivy`、`lingtai_test`）。
- `environments/pg17-all/Dockerfile`：**本批不动**（R-C-8 的兜底分支）。去 AGE 的改动本身很小（删源码编译与 `build-essential` 等构建依赖），但验证要对新定义跑一次 `docker build`，构建要读 `build/` 下的 deb 产物——本轮执行环境的权限规则拒绝读 `build` 目录，验证不了就不改；整目录连同同目录 compose 里一句过时的 AGE 注释，记入 §七 欠账。镜像里多一个用不到的扩展无害。
- `environments/cluster/docker-compose.yml`：删 `neo4j` 服务与 `graph` profile，头注释随动。

### 3.8 `memory_edges` 存量

建表、自愈迁移、purge 的表序、两后端合规清除里的删行全部保留。表里不再有新行；存量行留在原处。

### 3.9 存量只读面

`EVENT_DREAM_LINK` 常量、`kind_catalog.rs` 的 `dream.link` 目录项、`audit.rs` 的白名单项保留，只删生产者；常量 rustdoc 标已退役。理由同批 A §3.5。

## 四、涟漪清单

**生产代码**

| 文件 | 动作 |
|---|---|
| `crates/lingtai-dream/src/link.rs` | 删 |
| `crates/lingtai-dream/src/lib.rs` | 模块声明、再导出、`PASS_ORDER`、头注释 pass 表；`EVENT_DREAM_LINK` 留并标已退役 |
| `crates/lingtai-dream/src/{entity,profile,promote,…}.rs` | 注释里对链接级的提及 |
| `crates/lingtai-graph/src/lib.rs` | 删 `GraphBackend` 及三实现、`GraphBackendKind`、`EdgeMirrorHook`、`GraphNode` / `GraphEdge` / `SubGraph` 与对应测试；留模块声明、再导出、实体面的类型 |
| `crates/lingtai-graph/src/service.rs` | 删 `graph`、`edge_mirror` 两字段与四个方法；留实体面 |
| `crates/lingtai-graph/Cargo.toml`、根 `Cargo.toml`、`Cargo.lock` | 去 `neo4rs` |
| `crates/lingtai-memory/src/facade.rs` | 删 `set_graph_backend`、`set_edge_mirror`、`replace_edges`、`graph_neighborhood` 四方法 |
| `crates/lingtai-server/src/storage.rs` | `open_lingtai` 的图谱装配六分支收一；删 `attach_neo4j` 等 |
| `crates/lingtai-server/src/config.rs`、`lib.rs` | 删 `GraphCfg`、`Neo4jCfg`、`LinkCfg` 与挂载字段、再导出 |
| `crates/lingtai-server/src/dream_sched.rs` | `"link"` 分派臂、两字段、捕获、启动日志、注释 |
| `crates/lingtai-server/src/run.rs` | 启动告警文案 |
| `crates/lingtai-server/src/api/graph.rs`、`api/mod.rs` | 删 `GET /api/graph` 与处理器、`apply_graph_row_visibility`；`/api/graph/entities` 不动 |
| `crates/lingtai-server/src/ui.rs`、`locales/ui.yml` | 壳页标题键 |
| `crates/lingtai-store/src/backend/{trait_def,rows,validators,mod}.rs`、`views.rs` | 删 `edges_for`、`replace_edges`、`NewEdge` / `Edge` 行类型与校验、`EntitiesRef` 两方法 |
| `crates/lingtai-store/src/sqlite/{entity_graph,backend_bridge,mod}.rs`、`pg/{entity_graph,backend_bridge,mod}.rs` | 删两方法实现与桥接、PG 的 `EdgeSyncHook` 与注入口；合规清除里的删行与迁移不动 |
| `crates/lingtai-store/src/test_support.rs`、`pg/migrations.rs`、`sqlite/migrations.rs` | 测试替身的转发；迁移文件里对边的注释口径（迁移本身不动） |
| `crates/lingtai-cli/src/cli/commands/eval/{warmup,mod}.rs`、`cli/args.rs` | §3.6 |
| `crates/lingtai-server/static/html/graph.html`、`static/js/graph.js` | 删 |
| `crates/lingtai-server/static/js/{common,memory-detail,i18n}.js` | §3.5 |

**测试**

| 文件 | 动作 |
|---|---|
| `crates/lingtai-dream/tests/link.rs` | 删 |
| `crates/lingtai-memory/tests/graph_default.rs` | 删（缺省 `RelationalGraph` 与 `graph_neighborhood` 的用例） |
| `crates/lingtai-memory/tests/hybrid.rs`、`crates/lingtai-graph/tests/graph_hits.rs`、`crates/lingtai-mcp/tests/direct.rs` | 测试替身（`TouchFail` / `TraceFail`）删 `edges_for` / `replace_edges` 两条转发；替身转发之外 `graph_hits` 测试族一行不改 |
| `crates/lingtai-server/tests/graph.rs` | 记忆边端点的用例删；文件里若有实体图共用夹具则并到 `entities_graph.rs` |
| `crates/lingtai-server/tests/entities_graph.rs` | `neighborhood_hides_edges_from_expired_memories` 是一个用例的上下两半：上半走 `/api/graph/entities` 保留，下半走 `/api/graph` 删 |
| `crates/lingtai-server/tests/acl_matrix.rs` | `/api/graph` 的 ACL 断言行删；`/api/graph/entities` 的保留 |
| `crates/lingtai-server/tests/{serve,dream_sched}.rs` | `[dream.link]` 配置用例删；`stats_dream_section_stays_six_keys_with_link_events` 保留（存量事件不进六键） |
| `crates/lingtai-server/tests/static_ui.rs` | 删 `graph_and_export_pages_wired` 里的图谱半边、`graph_layout_keeps_hop_rings`、`graph_labels_truncated_and_old_canvas_freed`、`graph_stale_responses_do_not_land`；导航守卫去 `/app/graph`；cytoscape 守卫只留实体页 |
| `crates/lingtai-server/tests/retired_ui.rs` | 模块文档里的 `/graph` 旧路由说明随动；可加 `GET /api/graph` 带凭证 404 的退役锁 |
| `crates/lingtai-server/src/config/tests.rs` | 键清单去 `dream.link.*`、`storage.postgres.graph_backend`；段清单去 `[dream.link]`、`[storage.graph]`、`[storage.graph.neo4j]`；AGE / Neo4j 的 open 链真库冒烟删；新增退役键拒绝断言 |
| `crates/lingtai-cli/src/cli/commands/eval/tests/{mod,seeding}.rs`、`cli/args.rs` 的测试 | `/api/graph` 替身与 `warmup_converge` 的用例删；`--warmup-secs` 的解析用例保留 |
| `crates/lingtai-store/src/sqlite/tests/{transcripts,schema_status,handoffs_proposals}.rs`、`src/dual_tests/{migrations,events,compliance}.rs`、`src/sqlite/tests/export_purge.rs` | 迁移自愈与表清单断言保留（表还在）；边 DAO 的用例删；`lk:o:` 水位键的 purge 断言保留（存量键）；purge / 合规清除里的 `memory_edges` 删行与 v11 自愈迁移原本靠边 DAO 的用例覆盖，DAO 删后用直 SQL 夹具补位、断言原样保留 |

**脚本、环境与文档**

| 文件 | 动作 |
|---|---|
| `scripts/test-all.sh`、`scripts/ui-verify/suite-{pages,console}.cjs` | §3.7、§3.5 |
| `environments/pg17-all/Dockerfile`、`environments/cluster/docker-compose.yml` | §3.7 |
| `config.example.toml`、`config.server.example.toml` | `[dream.link]` 段、`graph_backend` 键、`[storage.graph]` 注释段 |
| `CLAUDE.md` | crate 表（lingtai-graph、lingtai-dream）、测试矩阵、双后端铁则里的「图谱面与存储面正交」一句、pass 数 |
| `README.md` ×2、`docs/architecture.md` ×2、`docs/api.md` ×2、`docs/configuration.md` ×2、`docs/deployment.md` ×2、`docs/testing.md` ×2、`docs/frozen-contracts.md` ×2、`docs/recipes/llm-tiered-config.md` | pass 数、图小节、路由表、键表、容器矩阵、升级须知、例外档案 |
| `docs/images/dream-passes*.svg` ×2、`docs/images/architecture-layers*.svg` ×2、`docs/images/data-model*.svg` ×2 | 去 link 节点与 pass 数；数据模型图里 `memory_edges` 标「已停写」 |
| `docs/milestones.md` ×2 | 合并后的收口记档里加行 |

**不在清单内**：`integrations/`（零引用）、`scripts/accept-m3.sh`（零引用）、实体图全部文件、`memory_edges` 的迁移与清除路径、`docs/archive/` 与 `docs/specs/` 的历史记档。

## 五、验证

- 全量门 `scripts/test-all.sh`（串行；两路 PG 私有库；跑前确认容器活着）。
- `scripts/accept-m3.sh`；`scripts/ui-verify.sh --build`（`static/` 改了），人工看导航无「记忆图谱」、记忆详情页无「图谱邻域」、`/app/entities` 图区仍能渲染。
- **行为门**（接线类变更）：
  - **C1 路由与配置面**（无需模型）：`GET /api/graph` 带凭证 404 且空响应体；`/api/graph/entities` 仍 200；`/app/graph` 不在导航里且直接访问答服务端 404；MCP `tools/list` 仍为十二件；带 `graph_backend`、`[storage.graph]`、`[dream.link]` 的配置启动失败并报键名（`[dream.link]` 段报的是 `link`）；两份样例配置删掉相关行后严格解析通过；SQLite 与 PG（私有库）零图谱配置都能起；dream 的 `PASS_ORDER` 恰七项。
  - **C2 调用方核实**：`integrations/`、`scripts/`、现行文档对 `GET /api/graph`（不含 `/api/graph/entities`）与 `/app/graph` 零引用；`graph_hits` 的测试族除测试替身里两条转发的删除外一行未改且全绿（实体面不受影响的证据）。
  - 本批不改任何 prompt（`link` pass 的 prompt 随模块删除，其余 pass 的 prompt 不动）、不改检索可见性，真模型行为门不适用。
- 终扫 grep 面（生产代码与现行文档零命中；历史记档、`dream.link` 常量与目录项、迁移与清除路径、`/api/graph/entities` 除外）：`link_pass|LinkReport|LINK_SYSTEM_PROMPT|LinkCfg|dream\.link\.|link_top_n|link_sim_floor`、`GraphBackend|GraphBackendKind|RelationalGraph|AgeGraph|Neo4jGraph|EdgeMirrorHook|EdgeSyncHook|graph_neighborhood|set_graph_backend|set_edge_mirror`、`replace_edges|edges_for|NewEdge|canonical_edge|ensure_edge_input|ensure_edge_scopes`（`ensure_edge_hops` 留给实体关系查询，不在检索面）`、`Neo4jCfg|GraphCfg|graph_backend|neo4rs|LINGTAI_TEST_AGE_DSN|LINGTAI_TEST_NEO4J_URI`、`/api/graph(\?|"| |$)`（排除 `/api/graph/entities`）、`/app/graph|graph\.html|graph\.js|gph\.|nav\.graph|mem\.graph\.link|shell\.title\.graph`、`warmup_converge|graph_edge_total`、`八 pass|eight pass|8 pass`。

## 六、裁定

| 编号 | 裁定 |
|---|---|
| R-C-1 | 退役即删，不留开关、不留别名（总账裁定 1） |
| R-C-2 | `memory_edges` 表停写不删；建表、自愈迁移、purge 与合规清除里的删行保留；整表 DROP 记欠账 |
| R-C-3 | `/api/graph/entities` 路径不改名——冻结路径，改名是纯涟漪 |
| R-C-4 | `[storage.postgres] graph_backend` 与 `[storage.graph]` 一并删除；两份样例都带着两处生效行（`[storage.postgres] graph_backend` 与 `[dream.link]` 段），解析在第一个未知字段处就停，两处都要删——照旧样例配的存量部署升级须先删行，记冻结契约例外与置顶的升级须知；不设兼容期、不加「已移除键照收」的分支（迁移提示是跨批欠账） |
| R-C-5 | `cytoscape` 前端库保留（实体页在用） |
| R-C-6 | `--warmup-secs` 选项保留给管线臂；记忆臂的边集轮询退役 |
| R-C-7 | `lingtai-graph` crate 保留，只剩实体面；不并 crate |
| R-C-8 | `environments/pg17-all/Dockerfile` 去 AGE 的前提是本机对它跑一次 `docker build` 通过；跑不通就不动它，记欠账 |
| R-C-9 | dream 循环保持存活，调度器启动判据不动（批 A 的 R-A-10） |
| R-C-10 | 合并与推送等用户发话；本批停在合并确认点 |

## 七、已知边界与欠账

**已知边界**

- 带已删配置键（`[dream.link]` 段、`[storage.graph]` 段、`[storage.postgres] graph_backend`）的存量配置升级时启动失败，错误报出键名与行号；**照两份样例配置（`config.example.toml` 或 `config.server.example.toml`）部署的实例都会遇到**——两份都带着两处生效行：`[storage.postgres]` 段的 `graph_backend = "relational"` 与 `[dream.link]` 段；解析在第一个未知字段处就停，两处都要删。
- `memory_edges` 表与存量行留在库里；purge 响应里的 `edges` 计数键仍在（可能恒为 0 或存量数）。
- 已建的 AGE 图（`lingtai` 图）与 Neo4j 镜像不再被读写；扩展与数据留在实例上，不在本批清理。
- webhook 订阅的种类选择器仍列着已退役的 `dream.link`（目录项为旧事件的标题而保留，处理方式同批 A / B 的 `retired` 标记欠账）。
- 实体图仍在关系表上（递归 CTE），没有图数据库承载；与 Graphiti 一类产品的差距在此，不在本批。
- 在跑的测试实例 `lingtai-pg17-all` 与仓库里的镜像定义都仍带 AGE；测试矩阵不再使用 AGE 库（镜像定义去 AGE 待一次构建验证，见欠账）。

**欠账候选（不并入本批）**

- **`environments/pg17-all/` 的镜像定义去 AGE**：改动本身很小（删 AGE 源码编译与 `build-essential` 等构建依赖，同目录 compose 里一句过时的 AGE 注释一并改），但验证要对新定义跑一次 `docker build`，构建要读 `build/` 下的 deb 产物——本轮执行环境的权限规则拒绝读 `build` 目录。触发条件：用户侧对改后的定义跑通一次构建。
- **`memory_edges` 整表 DROP**：给存量一个版本的缓冲后，在下一版 schema 里连同 purge / 合规清除的删行一并移除。触发条件：本批合入后的下一个 schema 版本号变更。
- **实体图的图数据库承载**：触发条件是实体邻域查询在真实数据量上成为瓶颈（先量 `entity_neighborhood` 的 P95）。
- **种类目录的 `retired` 标记**：与批 A / B 的同一条合并。

## 八、收口记档

（执行后填：提交序列、执行中改判、评审轨迹、读数表。）
