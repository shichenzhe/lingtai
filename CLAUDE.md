# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## 项目定位

LingTai（灵台）是自托管的 Agent 记忆中枢服务（Rust workspace，12 crates〔12-crate 目标构成已达成——批 13b 原领域内核 crate 退役〕，edition 2024 / Rust 1.85）：以可插拔存储后端（缺省 SQLite 单机零配置；团队部署 PostgreSQL 三件套）为唯一事实源沉淀记忆与会话底账，经 MCP/REST 供 Claude Code、Codex、Cursor 等客户端检索写入。五层架构：L0 底账（存储）→ L1 服务（serve）→ L2 提炼（dream）→ L3 适配（MCP/hooks）→ L4 治理。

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
cargo test -p lingtai-memory <test_name>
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

> **12-crate 目标构成已达成（2026-12-04 批 13b：原领域内核 crate 退役）**：本表为终态描述；重构过程档案见 `docs/specs/` 与 `.superpowers/sdd/` 账本。

### Crate 拓扑（依赖方向：types/store/llm ← search/graph/identity ← memory ← dream/mcp ← server/cli；ingest 零 lingtai 依赖独立叶）

| Crate | 职责 |
|---|---|
| `lingtai-store` | 存储基础设施 crate（批 2 落地）：`backend/` 目录七文件（批 14 纵切：mod 伞面再导出/kinds 常量/rows 行类型/validators 共用校验/trait_def StoreBackend 异步契约〔新增方法一律不写缺省实现——编译期强制两形态覆盖〕/search_contract 检索契约/tests）+ `views.rs` 13 窄 Repository 视图（消费方经 `store.memories()` 等视图访问，禁止传整 Store）+ `query_ir.rs`/`purge_ir.rs` 双方言共享 IR + `tpointer_store.rs` 指针消费面 + `export.rs`；**批 12b 起 `sqlite/` 与 `pg/` 各 16 生产文件**（域真体 + 单块薄桥 + migrations.rs 双层形态；sqlite 另有 tests.rs 内嵌单测），双后端等价用例上提 `crate::dual_tests/`；测试面工具经 `test-util` feature 门（批 14，dev-dep 启用） |
| `lingtai-llm` | OpenAI 兼容 LLM 客户端 crate（批 4 自 core 独立，端口分文件）：`chat.rs` ChatClient / `embed.rs` EmbedClient / `rerank.rs` RerankFormat（tei/cohere）+ RerankerCfg + Reranker HTTP 客户端（批 6 T1 自 core vector.rs 归位） / `config.rs` ChatCfg/EmbedCfg；`http.rs` `lingtai_client()` 构造器（批 13b T1 自 core 迁入——cli/mcp 共 24 调用点）；手写 reqwest 不引 SDK、缺省 60s 总超时（`with_timeout_secs` 收紧），23 wiremock 测试 |
| `lingtai-memory` | 记忆域 crate（批 5 自 core 独立，批 13b 起依赖 types/store/llm/search/graph——核心域最上层）：`events.rs` 12 常量单点（10 事件 kind + 辅助 INVALIDATE_ACTOR/INVALIDATE_EVENT_IDS_MAX；值逐字节不变）+store 到期/确认两常量再导出（批 14 事件前缀收口：全仓事件 kind 常量统一 `EVENT_*` 前缀——memory 10 常量在此、store 两常量在 store::backend、dream 十 pass 常量在 lingtai-dream/lib.rs，本模块是消费单一入口）/ `service.rs` MemoryService——18 个迁移体（16 pub + audit 私有 2）自 Lingtai 门面迁入（AutoReviewPolicy 随迁）/ `ledger.rs` LedgerService——5 底账方法（capture/capture_timed/index_transcript/deindex_transcript/invalidate_transcript_memories）/ `hooks.rs` WriteHooks（sync_index/embed_memory/index_add/bm25_search）+ LedgerHooks（transcript_indexable/embed_transcript/transcript_index_add/transcript_index_delete，supertrait=WriteHooks）跨域检索副作用端口 / `facade.rs` Lingtai 组合门面（批 13b 自 core 迁入：open/open_with_dims/open_with_backend 装配 + assemble + 57 pub 方法族 + WriteHooks/LedgerHooks impl——转发 lingtai-search 引擎 + snapshot/index_view；消费面 server/mcp/dream 产线与 cli 测试夹具；**struct 名 `Lingtai` 豁免保留记档**〔批 14 裁定 1：95+ 消费面纯 churn 零收益；sync `search()` 与 snapshot/index_view/export_md 三便捷口同批裁定记档豁免，见 docs/architecture.md §10〕）；服务按调用经 mem_svc()/ledger_svc() 借用门面槽位构造，无 Arc 环 |
| `lingtai-search` | 检索域 crate（批 6 自 core 独立，依赖 types/store/llm）：`engine.rs` SearchEngine——门面检索方法族迁入（BM25/向量双路融合 + 条件 rerank + transcripts 段通道 + 嵌入回填），hybrid_search_inner 七阶段拆分、SearchPlan 显式传递 / `tuning.rs` SearchTuning——13 调参槽位收敛单一结构一次赋值（钳制语义在 normalized() 单点收编；serve 启动 13 次 set_* 归一为一次 apply）/ `index.rs` Indexer + TranscriptIndexer（tantivy BM25 + jieba，兼任 pg_search 查询侧预分词器）/ `vector.rs` Embedder/Reranker 薄包装 + 余弦/RRF/时间加权纯函数 / `timeannot.rs` TranscriptRender 确定性时间标注原语；批 8 字段收窄：engine 的 index/transcript_index 两 pub 字段转 private，5 窄方法（index_add/index_delete_memory_documents/transcript_index_add/transcript_index_delete/transcript_index_search）为公开面；门面检索 pub 方法一行委托 + 3 部件注入器（embedder/reranker/query-rewriter——注入器在 `lingtai-memory::facade`） |
| `lingtai-graph` | 图谱域 crate（批 8 自 core 独立，依赖 types/store）：`lib.rs` GraphBackend 独立 trait 三实现——RelationalGraph（递归 CTE 语义复用 edges_for）/ AgeGraph（openCypher 镜像+同事务同步钩子）/ Neo4jGraph（neo4rs bolt 原生参数绑定+EdgeMirrorHook 最终一致镜像）/ `service.rs` GraphService——graph/edge_mirror/entity_graph 三槽+9 方法（3 setter+replace_edges/graph_neighborhood/entity_neighborhood/entity_graph_enabled/entity_graph_hops/search_graph_hits）自 Lingtai 门面归位（一行委托；三槽并一门面 pub graph 槽，setter 由 serve open 链注入）/ `hits.rs` GraphHit 族+graph_hits_anchor+search_graph_hits 管线（REST/MCP 两消费面共用单点）；**过渡期 dev-dep 循环批 12 已收敛**——tests/facade.rs 退役（镜像失败/真容器两用例降级 GraphService+Store 层断言内联 lib 内嵌测试、缺省装配用例批 13b 起随门面归 lingtai-memory tests/graph_default；from_graph/wipe_for_test 过渡面降私+cfg(test) 门；dev-deps 仅 tempfile——循环归零；graph_hits 契约测试批 13b 落本 crate tests/graph_hits） |
| `lingtai-identity` | 身份域 crate（批 9 自 serve 刻出，依赖 types/store）：`context.rs` AuthContext + MemIdentity（MCP 工具层钳制锚——mcp re-export 保引用面零改）/ `credentials.rs` 凭证原语（32 字节 token 生成/sha256 hex/恒时比较）/ `guard.rs` role_for 五层序 + ScopeGuard 三快照判定 + Denial 族（管理面 403 响应体）/ `identities.rs` AuthIdentities 两源解析单点（静态 bootstrap 表 + users 表 DB 源；SUPER_USER/valid_username 白名单）/ `jwt.rs` JWT HS256 验签原语手写（b64url/hmac_sha256/verify_jwt——不引 jsonwebtoken/hmac crate）/ `ldap.rs` Ldap3Verifier + LdapCfg + validate_ldap（ldap3 rustls 栈）/ `login.rs` login_core 六步管道（404→422→400→401→503→403 错序即漏洞；三面共用；LoginCtx 状态面组合根装配）/ `middleware.rs` auth_mw 九段→AuthStep 显式有序链——default_chain 装配序单点 + auth_mw 薄编排 + inject_identity 双插单点 + PUBLIC_PATHS 挂载/放行同源 / `oauth.rs` 内置轻量 AS 五端点 + PKCE S256 + JWT 签发（OAuthCtx 状态面组合根装配）；**Authenticator 门面零代码裁定**（spec §4.4 字面不造空转层——default_chain 装配序 + AuthIdentities 两源供给已单点可述；verify() 分散在链内 ResolveChannels/JwtChannel 两步）；serve 全卸 rand/ldap3 产线依赖（form_urlencoded/sha2 降 dev-deps 供 tests 五件），留组合根装配面 + REST/UI 登录传输壳 |
| `lingtai-dream` | L2 离线提炼十一 pass：encode（transcripts→episodic，内挂 cross_check 矛盾钩子 M43；M96 增 prospective 增补段——会话中将来事项产 `trigger_at`，今日锚末位+fail-open）/ audit_pass（矛盾审计）/ upgrade / merge / profile / decay / feedback（检索负反馈隔离——消费端闭环）/ link（记忆边）/ entity（M47 实体三元组抽取 + M57 二期三级判同：canonical/别名精确 → 保守 LLM 判同 same 落别名表 v18、canonical 名永不改）/ promote（M44：personal→project 晋升 / project→team 泛化）；common.rs 公共层 + PASS_ORDER 执行序单点（lib.rs 总表） |
| `lingtai-mcp` | MCP 工具十一件套 memory_search / memory_get / memory_add / session_capture / source_view / memory_edit / memory_deprecate / memory_feedback / skill_list / skill_read / reminder_ack（memory_edit/memory_deprecate M51 过门禁提案：agent 只产提案，人批经既有 status 面单事务 apply；memory_feedback M52 检索反馈信号：signal 二元 adopted/rejected 落 events additive；skill_list/skill_read M92 库内直读 skill 通道：active procedural 记忆投影为 SKILL.md——与 generate skill-md 落盘逐字节同源、渲染器单源在此，hooks 经 `lingtai skills` 注入目录；memory_add M96 起带 trigger_at additive 可选键（到期触发，归一 UTC）；reminder_ack M96 到期提醒消费确认：trigger_at/fired_at 双置 NULL 行保留、幂等 {acked:n}，due 目录渲染器 render_due_catalog 单源在此）；direct（serve 进程内直调 `Lingtai` 门面）与 rest（local 网关转发）两形态同 schema；memory_search 返回 M47 起为包络 `{"hits", "graph_hits"?}`（R-M47-6 breaking，graph_hits 为实体图谱独立上下文块）；M91 起 `[search] transcript_enabled=true` 时再增 `transcript_hits?`（原文证据层段命中，渲染含框架标签/日期标注，`adjacent_w` 邻段随附）；M76 工具层身份钳制（非超管 scope 恒 personal:<sub>/owner 强制/行级门，M9-T4 直连门退役——普通用户直连 /mcp 被钳制可用，wire 参数不变；MemIdentity 类型本体批 9 起在 lingtai-identity 定义、此处 re-export 保引用面零改）；M95 起 skills 供给面（`[mcp] skills_supply` 把门：SEP-2640 的 skills/resources 四方法直供 active procedural——与 generate skill-md 落盘/skill_read 逐字节同源，资源订阅通知经 subscriptions/listen 点亮，GET /api/events 为其 rest 数据源） |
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

1. **docs/ 板块**（事实权威，以代码为准）：architecture.md（架构全景/数据模型/十一 pass/安全/已知边界）/ api.md（61 路由 + MCP 十一件套 + skills 供给面）/ configuration.md（配置全参考）/ testing.md（评测/验收/容器矩阵/测试精简记档）/ deployment.md（存储运维/部署形态）/ integrations.md（同步/采集/Claude Code 接入）/ frozen-contracts.md（历史冻结契约档案——D2 裁定已全面解禁，现行验收门槛以「重构期规约」节为准）/ milestones.md（M1→M97+批 0-14 里程碑索引）——**每个里程碑完成时须滚动更新对应板块**
2. **README.md**：入口（定位 / 特性速览 / Quickstart 三步 / 文档地图——CLI 速查与配置示例已移 docs/api.md、docs/configuration.md）
3. `docs/specs/`（四件）与 `.superpowers/sdd/` 账本为**过程产出记录**（历史档案，不作现行事实源；冲突时以 docs/ 板块与代码为准）

**「为什么」的账本**在 `.superpowers/sdd/<plan>/progress.md`（SDD 流程：实现者→审查者→修复回合→整分支终审；裁决链 R-XX-N 全记录）。

## 重构期规约（2026-12-02 起；权威 = docs/specs/2026-12-02-lingtai-ddd-restructure-design.md）

- **原冻结契约已全面解除**（裁定 D2：未发布、无外部兼容负担）。现行门槛：
  test-all rc=0 + clippy -D warnings + fmt --check + accept-m3 绿，每批独立合并 main。
- 结构批（批 1-13）行为零漂移；CLI 命令树已按 spec §5.1 名词-动词化落地（批 13——命令更名
  为预告性破坏非漂移）；MCP 工具名批 11 已改毕；config.example.toml 零改。
- **批 14（收尾清洗批，2026-12-05）已收官**：旧命令名清尾 25 处+生产注释面编号全量清洗
  2724 处+事件常量 `EVENT_*` 前缀收口+`stage_assemble_and_touch` 改名+backend.rs 纵切
  （backend/ 目录七文件，全仓生产文件 <2000 行达标）+测试精简+docs 终态化。
  **测试精简判据优先于数字**（裁定 D3 预估 −15~25% 修正为实测 −0.7% 真值收口：全仓
  字面重复测试体 0 组 + 断言集合等价锁逐族映射 + llvm-cov 六域不降三重证——不得为凑
  数删行为覆盖；读数详见 docs/testing.md §3.6）。
- **批 15（语义正确性修复批，2026-12-05）已收官**：对抗性评审驱动（spec
  `docs/specs/2026-12-05-lingtai-b15-semantic-fixes-design.md`）——三裁决：
  R-B15-1 检索默认命中集仅 Active（pending 退出默认可见集，tantivy/pg_search/KNN
  同源收敛 + due 扫描对齐）、R-B15-2 无鉴权形态缺省注入 AutoReviewPolicy
  min=0.5（`governance::effective_auto_review_policy` 装配单点）、R-B15-3 L2
  team 泛化默认人审（`[dream.promote] l2_require_approval` 缺省 true）；另含
  promote 送判/共享同源化、cross_check 来源不对称门、link 裁决 idx 锚定、
  `POST /api/memories/status-batch` 批量审批、local 网关 60s 转发超时、hooks
  session-end outbox。**批 15b（递延三项收口，2026-12-06）已收官**：A4b review
  分页（list_conflicts offset/total + 提案行 proposal_kind/target 标注 + 409 body
  existing_proposal_id）、B2 encode 行级 fail 计数（逐条容错+水位收严+3 次封顶）、
  C2 dims 漂移启动 warn + 嵌入回填周期调度（`[search] backfill_secs` 缺省 300）；
  四段门禁全绿（test-all rc=0/clippy/fmt/accept-m3，错峰重跑解宿主 IO 饥饿），
  账本见 `.superpowers/sdd/2026-12-05-lingtai-b15-semantic-fixes/progress.md`。
- **批 16（encode 产出质量评测臂，2026-12-06）已收官**：评审解法五挂账项
  收口（spec `docs/specs/2026-12-06-lingtai-encode-quality-eval-design.md`，
  三裁决 R-Q1 只 encode / R-Q2 金标=LLM 草标+人工终审 / R-Q3 双轨门禁）——
  `lingtai eval --encode-quality` 评测臂（临时 serve + dream 调度调短 → 逐 case
  播种 → warmup 收敛 → `lt:t:eval-q:` 前缀取产出 → LLM-judge 四态 → 三读数
  gold_recall/precision/empty_case_pass）+ 19 条七类金标（`encode_gold.json`
  include_str! 内嵌、分布测试锁、维护只走人工 PR）+ `--draft-gold` 建库模式；
  首跑 0.889/0.667/3/3，读数不进 CI；观察项：sensitive 类零产出（明文凭据
  transcript 整段丢弃连带非密钥事实——encode redact 粒度，留待后续批）。
  四段门禁全绿，账本见 `.superpowers/sdd/2026-12-06-lingtai-encode-quality-eval/`。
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
