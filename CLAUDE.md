# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## 项目定位

LingTai（灵台）是自托管的 Agent 记忆中枢服务（Rust workspace，13 crates〔12-crate 目标态迁移中——数量至 13（批 9 identity 落地）为过渡超额，core 退役（批 13/14 另定）后方达目标构成〕，edition 2024 / Rust 1.85）：以可插拔存储后端（缺省 SQLite 单机零配置；团队部署 PostgreSQL 三件套）为唯一事实源沉淀记忆与会话底账，经 MCP/REST 供 Claude Code、Codex、Cursor 等客户端检索写入。五层架构：L0 底账（存储）→ L1 服务（serve）→ L2 提炼（dream）→ L3 适配（MCP/hooks）→ L4 治理。

**注意仓库边界**：本目录（`lingtai/`）是 git 仓库根，自持全部文档——docs/ 板块与 README 为现行事实权威（以代码为准），`docs/specs/` 与 `.superpowers/sdd/` 为过程产出记录；父目录 `../` 仅为本仓库的宿主目录，不放任何文档。

## 常用命令

```bash
# 构建与冒烟
cargo build --release
./target/release/lingtai serve                # REST + MCP(http) + Web UI，bind 0.0.0.0:8420
./target/release/lingtai doctor               # 连通性自检（REST + MCP 握手，失败退出码 1）

# 全量验证（标准入口，四段：workspace 测试 / examples / clippy / fmt）
scripts/test-all.sh                           # 日志落 target/test-all.log，尾行 `== test-all EXIT rc=N ==` 是完成标记

# 单测（标准 cargo 方式）
cargo test -p lingtai-core <test_name>
cargo test -p lingtai-server --lib             # 单 crate

# Lint
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check

# 验收（端到端；契约见 docs/frozen-contracts.md）
scripts/accept-m3.sh                           # PG serve 端到端验收（cargo 补不上的面）
```

### 测试环境与陷阱

- **PG/图引擎真库测试**依赖容器（colima dev profile），DSN 缺省值已内置于 test-all.sh——**单容器三库矩阵（2026-11-24 起）**：`lingtai-pg17-all`（PG17 三合一 age+pg_search+vector）@15436 一个实例承载三路 database——`LINGTAI_TEST_PG_DSN`→`/lingtai_tantivy`（tantivy 逃生舱路径）、`LINGTAI_TEST_PGSEARCH_DSN`→`/lingtai_test`（pg_search 主路径）、`LINGTAI_TEST_AGE_DSN`→`/lingtai_age`（AGE 图引擎，库上已 `CREATE EXTENSION age` + `create_graph('lingtai')`）；`LINGTAI_TEST_NEO4J_URI`@17687（独立 Neo4j 容器，**R-PERF-1 2026-12-02 起缺省不注入**——用户裁定「Neo4j 暂不需要，保留适配代码」，未设置即 skip-warn 跳过，要跑真库显式注入 URI）。实例级引导（`lingtai_ro` 角色 / `lingtai_noext` / `lingtai_test_restore` 库）容器重建后须重做（机器级步骤见项目记忆 lingtai-pg-test-env）。容器环境定义在 `environments/pg17-all/`。
- **容器未起时用例静默降级**（skip-warn 只跑 sqlite，测试数不变）——全绿 ≠ 双后端真跑了。跑前用 `docker --context colima-dev ps` 确认容器活着。
- **全量测试跨进程共享 PG 测试库会互 truncate 制造假失败**——全量应排队执行，勿并行。**中断重跑前先清 lingtai% 库的 idle 客户端后端**（`pg_terminate_backend`）——测试进程被杀后 colima 代理半开连接会让 PG 守卫锁滞留 40+ 分钟，残留即假红（connect 即拒 / 计数翻倍）。另 M20 守卫锁是**实例级**：任何 lingtai serve/评测与 test-all 同 15436 实例互斥（评测走 sqlite 副本不冲突，PG 多臂评测撞）。
- **plain `cargo test --workspace` 不执行 example 单测**（只编译；M19 教训）——全量口径必须 `--all-targets`。
- `LINGTAI_TEST_PG_RESTORE_DSN` 勿配只读用户（快照 restore 用例会 42501 红）。

## 架构

> **迁移中（2026-12-02 起）**：正按 12-crate 目标态分批重构（见 spec），本表为过渡态描述，批次落地后滚动更新。

### Crate 拓扑（依赖方向：core ← dream/ingest/mcp ← serve/cli）

| Crate | 职责 |
|---|---|
| `lingtai-core` | 领域内核，无 axum 依赖面（批 8 起产线依赖零驱动）：`model.rs`（类型/状态机）、`redact.rs`、`tpointer.rs`（`lt:t:` 等指针解析原语）、`index.rs`/`vector.rs`/`timeannot.rs`（批 6 已迁 `lingtai-search`，留 shim）、`llm.rs`（批 4 已迁 `lingtai-llm`，留 shim）、`export.rs`（批 5 已迁 `lingtai-store`，留 shim）、`graph.rs`（批 8 已迁 `lingtai-graph`，留 shim+根 re-export）；批 1 model/query/pointer 原语迁 `lingtai-types`（批 3 起 CoreError::Db(String) 驱动解耦——types 零驱动依赖）、批 2 存储面三件 `backend.rs`/`sqlite.rs`/`pg.rs` 迁 `lingtai-store`（StoreBackend 契约含 M57 as-of 读与别名三法、双后端逐测试等价实现 + `Store` 门面 13 窄视图，契约清退 8 孤儿方法；批 3 双后端收敛——WHERE 构造单源方言 IR〔query_ir〕+ 四通道可见性视图 `v_scope_visible`〔视图≡模板等价锁〕+ purge 级联表序共享清单〔purge_ir〕+ sqlite 迁移两段式折叠与 PG 对齐）、批 4 LLM 客户端面（chat/embed/rerank/config 端口分文件，RerankFormat 随迁）迁 `lingtai-llm`、批 5 记忆写入面（memory-write 18 迁移体〔16 pub+2 私有 audit〕 + 底账 5 方法迁 `lingtai-memory`——门面一行委托，WriteHooks/LedgerHooks 端口承载跨域检索副作用）、批 6 检索面（index/vector/timeannot + SearchEngine 迁 `lingtai-search`——门面一行委托+3 部件注入器〔embedder/reranker/query-rewriter〕，WriteHooks/LedgerHooks impl 留 core 转发 engine；Reranker HTTP 客户端归 `lingtai-llm::rerank`）、批 8 图谱面（GraphBackend 三实现+GraphService 三槽 9 方法+graph_hits 原语迁 `lingtai-graph`——core 卸 sqlx/neo4rs 产线依赖，sqlx 留 dev-deps 供 tests/handoffs.rs；门面一行委托+三槽并一 pub graph 槽），core 均留路径 shim |
| `lingtai-llm` | OpenAI 兼容 LLM 客户端 crate（批 4 自 core 独立，端口分文件）：`chat.rs` ChatClient / `embed.rs` EmbedClient / `rerank.rs` RerankFormat（tei/cohere）+ RerankerCfg + Reranker HTTP 客户端（批 6 T1 自 core vector.rs 归位） / `config.rs` ChatCfg/EmbedCfg；手写 reqwest 不引 SDK、缺省 60s 总超时（`with_timeout_secs` 收紧），23 wiremock 测试；core 留 `llm.rs` shim 与 `vector::RerankFormat` re-export |
| `lingtai-memory` | 记忆域 crate（批 5 自 core 独立，依赖 types/store）：`events.rs` 12 常量单点（10 事件 kind + 辅助 INVALIDATE_ACTOR/INVALIDATE_EVENT_IDS_MAX；值逐字节不变，旧式 `*_EVENT_KIND` 统一 `EVENT_*` 前缀）/ `service.rs` MemoryService——18 个迁移体（16 pub + audit 私有 2）自 Lingtai 门面迁入（AutoReviewPolicy 随迁）/ `ledger.rs` LedgerService——5 底账方法（capture/capture_timed/index_transcript/deindex_transcript/invalidate_transcript_memories）/ `hooks.rs` WriteHooks（sync_index/embed_memory/index_add/bm25_search）+ LedgerHooks（transcript_indexable/embed_transcript/transcript_index_add/transcript_index_delete，supertrait=WriteHooks）跨域检索副作用端口——core 的 Lingtai 实现之（批 6 起转发 lingtai-search 引擎）；服务按调用经 mem_svc()/ledger_svc() 借用门面槽位构造，无 Arc 环 |
| `lingtai-search` | 检索域 crate（批 6 自 core 独立，依赖 types/store/llm）：`engine.rs` SearchEngine——门面检索方法族迁入（BM25/向量双路融合 + 条件 rerank + transcripts 段通道 + 嵌入回填），hybrid_search_inner 七阶段拆分、SearchPlan 显式传递 / `tuning.rs` SearchTuning——13 调参槽位收敛单一结构一次赋值（钳制语义在 normalized() 单点收编；serve 启动 13 次 set_* 归一为一次 apply）/ `index.rs` Indexer + TranscriptIndexer（tantivy BM25 + jieba，兼任 pg_search 查询侧预分词器）/ `vector.rs` Embedder/Reranker 薄包装 + 余弦/RRF/时间加权纯函数 / `timeannot.rs` TranscriptRender 确定性时间标注原语；批 8 字段收窄：engine 的 index/transcript_index 两 pub 字段转 private，5 窄方法（index_add/index_delete_memory_documents/transcript_index_add/transcript_index_delete/transcript_index_search）为公开面；core 留 index/vector/timeannot 路径 shim，门面检索 pub 方法一行委托 + 3 部件注入器（embedder/reranker/query-rewriter） |
| `lingtai-graph` | 图谱域 crate（批 8 自 core 独立，依赖 types/store）：`lib.rs` GraphBackend 独立 trait 三实现——RelationalGraph（递归 CTE 语义复用 edges_for）/ AgeGraph（openCypher 镜像+同事务同步钩子）/ Neo4jGraph（neo4rs bolt 原生参数绑定+EdgeMirrorHook 最终一致镜像）/ `service.rs` GraphService——graph/edge_mirror/entity_graph 三槽+9 方法（3 setter+replace_edges/graph_neighborhood/entity_neighborhood/entity_graph_enabled/entity_graph_hops/search_graph_hits）自 Lingtai 门面归位（一行委托；三槽并一门面 pub graph 槽，setter 由 serve open 链注入）/ `hits.rs` GraphHit 族+graph_hits_anchor+search_graph_hits 管线（REST/MCP 两消费面共用单点）；core 留 graph.rs shim+根 re-export（mcp/serve/dream 零改）；**过渡期 dev-dep 循环批 12 已收敛**——tests/facade.rs 退役（镜像失败/真容器两用例降级 GraphService+Store 层断言内联 lib 内嵌测试、缺省装配用例归 core 侧 facade_tests；from_graph/wipe_for_test 过渡面降私+cfg(test) 门；dev-deps 仅 tempfile——循环归零、core→graph 正向产线边保留） |
| `lingtai-identity` | 身份域 crate（批 9 自 serve 刻出，依赖 types/store）：`context.rs` AuthContext + MemIdentity（MCP 工具层钳制锚——mcp re-export 保引用面零改）/ `credentials.rs` 凭证原语（32 字节 token 生成/sha256 hex/恒时比较）/ `guard.rs` role_for 五层序 + ScopeGuard 三快照判定 + Denial 族（管理面 403 响应体）/ `identities.rs` AuthIdentities 两源解析单点（静态 bootstrap 表 + users 表 DB 源；SUPER_USER/valid_username 白名单）/ `jwt.rs` JWT HS256 验签原语手写（b64url/hmac_sha256/verify_jwt——不引 jsonwebtoken/hmac crate）/ `ldap.rs` Ldap3Verifier + LdapCfg + validate_ldap（ldap3 rustls 栈）/ `login.rs` login_core 六步管道（404→422→400→401→503→403 错序即漏洞；三面共用；LoginCtx 状态面组合根装配）/ `middleware.rs` auth_mw 九段→AuthStep 显式有序链——default_chain 装配序单点 + auth_mw 薄编排 + inject_identity 双插单点 + PUBLIC_PATHS 挂载/放行同源 / `oauth.rs` 内置轻量 AS 五端点 + PKCE S256 + JWT 签发（OAuthCtx 状态面组合根装配）；**Authenticator 门面零代码裁定**（spec §4.4 字面不造空转层——default_chain 装配序 + AuthIdentities 两源供给已单点可述；verify() 分散在链内 ResolveChannels/JwtChannel 两步）；serve 全卸 rand/ldap3 产线依赖（form_urlencoded/sha2 降 dev-deps 供 tests 五件），留组合根装配面 + REST/UI 登录传输壳 |
| `lingtai-dream` | L2 离线提炼十一 pass：encode（transcripts→episodic，内挂 cross_check 矛盾钩子 M43；M96 增 prospective 增补段——会话中将来事项产 `trigger_at`，今日锚末位+fail-open）/ audit_pass（矛盾审计）/ upgrade / merge / profile / decay / feedback（检索负反馈隔离——消费端闭环）/ link（记忆边）/ entity（M47 实体三元组抽取 + M57 二期三级判同：canonical/别名精确 → 保守 LLM 判同 same 落别名表 v18、canonical 名永不改）/ promote（M44：personal→project 晋升 / project→team 泛化）；common.rs 公共层 + PASS_ORDER 执行序单点（lib.rs 总表） |
| `lingtai-mcp` | MCP 工具十一件套 memory_search / memory_get / memory_add / session_capture / source_view / memory_edit / memory_deprecate / memory_feedback / skill_list / skill_read / reminder_ack（memory_edit/memory_deprecate M51 过门禁提案：agent 只产提案，人批经既有 status 面单事务 apply；memory_feedback M52 检索反馈信号：signal 二元 adopted/rejected 落 events additive；skill_list/skill_read M92 库内直读 skill 通道：active procedural 记忆投影为 SKILL.md——与 generate skill-md 落盘逐字节同源、渲染器单源在此，hooks 经 `lingtai skills` 注入目录；memory_add M96 起带 trigger_at additive 可选键（到期触发，归一 UTC）；reminder_ack M96 到期提醒消费确认：trigger_at/fired_at 双置 NULL 行保留、幂等 {acked:n}，due 目录渲染器 render_due_catalog 单源在此）；direct（serve 进程内直调 core）与 rest（local 网关转发）两形态同 schema；memory_search 返回 M47 起为包络 `{"hits", "graph_hits"?}`（R-M47-6 breaking，graph_hits 为实体图谱独立上下文块）；M91 起 `[search] transcript_enabled=true` 时再增 `transcript_hits?`（原文证据层段命中，渲染含框架标签/日期标注，`adjacent_w` 邻段随附）；M76 工具层身份钳制（非超管 scope 恒 personal:<sub>/owner 强制/行级门，M9-T4 直连门退役——普通用户直连 /mcp 被钳制可用，wire 参数不变；MemIdentity 类型本体批 9 起在 lingtai-identity 定义、此处 re-export 保引用面零改）；M95 起 skills 供给面（`[mcp] skills_supply` 把门：SEP-2640 的 skills/resources 四方法直供 active procedural——与 generate skill-md 落盘/skill_read 逐字节同源，资源订阅通知经 subscriptions/listen 点亮，GET /api/events 为其 rest 数据源） |
| `lingtai-server` | axum：REST `/api`（**批 12 分域**：src/api/=mod.rs〔router+跨域助手〕+search/memories/transcripts/handoffs/conflicts/dream/users/admin/events/graph 十域文件）+ MCP `/mcp` + Web UI（静态前端，M97 起中英双语）+ 备份 + dream/ingest/prospective 到期扫描（due_sched，`[prospective] scan_secs` 缺省 60）调度（**批 12 骨架化**：sched.rs=spawn_tick_loop 共享骨架〔Template Method〕，五件 tick 循环同构——dream_sched 迭代 lingtai-dream PASS_ORDER 表驱动分派+serve 侧分派锁互锁测试；backup sleep 形态不迁）+ auth（五形态：无鉴权=链不挂 / bootstrap token / 多用户 users 表 / LDAP 登录〔M50，login 管道三面共用 + 多 token v16 + 按 login 可选 TTL v17（M54）〕/ MCP OAuth〔M73：内置轻量 AS 授权码+PKCE + JWT HS256 第五通道，super claim 跟随授权者〕——批 9 起五形态实现体归 `lingtai-identity`（AuthStep 链/身份表/login_core/OAuth AS），serve 留组合根装配面 + REST/UI 登录传输壳）+ governance + session_summary（原 l0——模块批 12 更名；路由 `/api/l0`、`[gen] l0*` 键、`l0:o=` 缓存前缀零改）；**组合根拆件（批 12）**：config.rs（结构体族+config/tests.rs）/storage.rs/run.rs（run()=prepare→wire→serve_loop 三段），lib.rs 留 AppState+build_router 族+mcp_fill_missing_host |
| `lingtai-cli` | 二进制 `lingtai`（名词-动词树，批 13）：16 顶层子命令——serve / local / login / config / doctor / install / uninstall / `memory`（add/search/get/view/import/export 六叶）/ `session`（ingest）/ embed / skills / due / watch / pull / generate / eval；原 save/search/get/import/export 五命令归 `memory` 组、gen→generate、index 拆 memory view+skills+due 三命令、ingest→`session ingest`（`session ingest`=多 Agent 会话采集、`memory import`=他牌记忆/rules 导入——M59 起两命令分工，更名不保留别名） |
| `lingtai-ingest` | 多 Agent 会话采集适配层（`adapters/` 13 家：claude-code / pi / opencode / codex / gemini-cli / cursor / trae / workbuddy / deepseek-harness / qoder / **docs**〔M74 本地目录文档摄取 md+pdf——`lingtai session ingest docs --path`，serve 经 `[ingest.roots]` 增量调度（M75）；M87 扩 `.pdf`（pdf-extract 分块多段）〕等），切段/脱敏/时间保真公共层 |

### 关键结构决策

- **serve 是唯一写入点**；`lingtai local` 是每台机器的 stdio MCP 网关（默认 127.0.0.1:8421）反代 serve。REST save / MCP memory_add 恒落 pending 待审（M30 政策），dream 四管道自动批准直 active（安全网 = 版本链可回滚 + events 审计）。
- **双后端等价铁则**：同一套行为语义在 SQLite 与 PG 上逐测试等价。PG 形态 BM25 缺省走 pg_search（内置），tantivy 是逃生舱；图谱面与存储面正交（sqlite + Neo4j 合法，sqlite + age 拒绝）。
- **PG 单写者守卫**（M20/M25）：session advisory lock 启动强制 + 守卫连接周期探活，失联/失锁 fail-closed 退出。
- **transcripts 按 `(owner, machine, session_id)` upsert**，Rewrite 触发旧 source 记忆软失效联动（置 conflict 不删除）；owner 由 token 解析，租户不可客户端声明。
- **指针族**：`lt:t:`（transcript T0 原文）、`lt:e:`（encode 簇）、`lt:promote:`/`lt:generalize:`（M44 晋升/泛化）、`lt:edit:`/`lt:deprecate:`（M51 提案→目标原件），消费面 = REST `GET /api/transcripts/:id`（双语义）+ MCP `source_view`。

### 运行时配置

- 服务端：`config.example.toml`（本地）/ `config.server.example.toml`（团队 PG）；`[llm.*]` 全部可选——未配置 = 能力关闭不报错（降级铁则：检索退化纯 BM25、L0/generate 降级省段）。
- 客户端：`LINGTAI_URL` / `LINGTAI_TOKEN` 环境变量 > `~/.lingtai/config.toml` > 内置默认。
- Claude Code 接入物在 `integrations/claude-code/`（hooks 三脚本 + settings 模板 + CLAUDE-memory.md 记忆规范）。

## 文档权威序（冲突时从左到右优先）

1. **docs/ 板块**（事实权威，以代码为准）：architecture.md（架构全景/数据模型/十一 pass/安全/已知边界）/ api.md（61 路由 + MCP 十一件套 + skills 供给面）/ configuration.md（配置全参考）/ testing.md（评测/验收/容器矩阵）/ deployment.md（存储运维/部署形态）/ integrations.md（同步/采集/Claude Code 接入）/ frozen-contracts.md（冻结契约条款权威）——**每个里程碑完成时须滚动更新对应板块**
2. **README.md**：入口（定位 / 特性速览 / Quickstart 三步 / 文档地图——CLI 速查与配置示例已移 docs/api.md、docs/configuration.md）
3. `docs/specs/`（四件）与 `.superpowers/sdd/` 账本为**过程产出记录**（历史档案，不作现行事实源；冲突时以 docs/ 板块与代码为准）

**「为什么」的账本**在 `.superpowers/sdd/<plan>/progress.md`（SDD 流程：实现者→审查者→修复回合→整分支终审；裁决链 R-XX-N 全记录）。

## 重构期规约（2026-12-02 起；权威 = docs/specs/2026-12-02-lingtai-ddd-restructure-design.md）

- **原冻结契约已全面解除**（裁定 D2：未发布、无外部兼容负担）。现行门槛：
  test-all rc=0 + clippy -D warnings + fmt --check + accept-m3 绿，每批独立合并 main。
- 结构批（批 1-13）行为零漂移；CLI 命令树已按 spec §5.1 名词-动词化落地（批 13——命令更名
  为预告性破坏非漂移）；MCP 工具名批 11 已改毕；config.example.toml 零改。
  测试精简只在批 14（裁定 D3）。
- 历史裁决考古：`.superpowers/sdd/` 账本与 git 历史（archive 脚本已删）。

### 设计原则

- 限界上下文 = crate 边界。依赖红线：identity 不依赖 search/dream；dream 不依赖
  server/mcp/cli；除 server/cli 外任何 crate 不得依赖 mcp/server；lingtai-types 零 IO。
- 单一职责硬上限：生产文件 < 2000 行；对外 pub trait ≤ 20 方法（Backend 契约除外，
  收归 lingtai-store 内部）。
- 组合根唯一（server/cli）；新增能力先定归属域再动代码。

### 设计模式（本仓既定用法）

- Repository 视图：消费方经 `store.memories()` 等窄视图访问，禁止传递整 Store。
- Strategy：SqlDialect（lingtai-store::query_ir——两后端 WHERE 方言差异面）、AuthStep 链（批 9）。
- Template Method：调度器共享骨架（批 12 已落地——sched.rs spawn_tick_loop；五件 interval tick 循环同构化，backup sleep 形态不迁）。
- Schema 单源：MCP `#[tool]`+schemars 单源生成，direct/rest 只实现不重复声明。
- 双后端等价测试 = 参数化矩阵（case 单份 × 两后端）。

### 代码规范

- 注释：rustdoc ≤3 行（是什么+非显然为什么）；禁止里程碑编号考古注释；深语义进
  docs/architecture.md，代码留一行指针。
- 命名：CLI 名词-动词；MCP 域前缀（memory_*/session_*/source_*/reminder_*/skill_*）；
  事件常量单一前缀；两后端 schema 版本常量显式异名。
- lingtai-store 契约新增方法一律不写缺省实现（编译期强制两形态覆盖）。
- 测试测行为不测私有细节；用户可见文案双语 + locales 键集守卫测试随动。

## 语言

与用户交流、提交信息、文档、代码注释均使用中文（沿仓库现状）；技术术语与代码标识符保持原文。
