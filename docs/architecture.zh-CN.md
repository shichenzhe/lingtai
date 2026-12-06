# LingTai 架构全景

[English](architecture.md) | 简体中文

**本文档是什么。** LingTai（灵台）的架构全景——一个自托管 Agent 记忆中枢的数据模型、身份与访问、写入路径、检索、Dream 提炼管道、治理、运维与已知边界。描述当前实现现状（截至 2026-11-29）；与代码不一致处一律以代码为准。

**一句话主张。** 灵台是一本人人可审计的唯一底账，其余一切——检索、离线提炼、客户端适配、人工治理——都是叠加在这本底账之上的视图：存储是唯一事实源、`lingtai-server` 是唯一写入点，全部能力遵循四条常设规则——唯一事实源、双后端等价、零漂移降级、治理门（§1）。

![五层架构](images/architecture-layers.zh-CN.svg)

**给谁看。**

- 首次接触、要建立系统心智模型的读者：按序读 §1–§3，再跳到关心的问题——§4 身份与访问、§5 写入路径、§6 检索、§7 dream 提炼、§8 治理。
- 要改动行为的贡献者：把 §2（总体形态）、§3（数据模型）、§5（写入面）当作承重地图；断言「缺东西」之前先查 §10——很多缺口是刻意划定的边界而非遗漏。
- 运维：部署走 [docs/deployment.zh-CN.md](deployment.zh-CN.md)；对外接口面（61 REST 路由 / 11 MCP 工具 / 19 CLI 子命令）见 [docs/api.zh-CN.md](api.zh-CN.md)；配置键见 [docs/configuration.zh-CN.md](configuration.zh-CN.md)；评测与验收见 [docs/testing.zh-CN.md](testing.zh-CN.md)；客户端接入手册见 [docs/integrations.zh-CN.md](integrations.zh-CN.md)。

---

## 1. 架构主张

LingTai 是**自托管（intranet-first）的 Agent 记忆中枢**：个人跨电脑、跨 Agent 共享上下文/记忆/经验，团队内部按 scope 共享。Agent 经 MCP 接入读写；人经 Web UI（零 JS）与 REST 审核治理；LLM 全部走**自部署**端点（vLLM/OpenAI 兼容 chat、Embedding、TEI 形状 Reranker 分别独立配置），零外部 SaaS 依赖。

架构立足四条原则（立项时确立、自早期痛点推导）；本文档其后的一切都是其中一条的应用：

1. **唯一事实源**——数据库是底账、绝不是缓存：记忆全部落库可追溯，版本链可回滚，一切动作进 events 审计流。逃生舱保底账属于你——Markdown 导出 + 纯 SQLite 单文件，任何时候数据不属于系统。
2. **双后端等价**——同一套行为语义在 SQLite 与 PostgreSQL 上逐测试等价（含检索、过滤、迁移）。
3. **零漂移降级**——LLM 未配置 = 能力关闭不报错：检索在无向量态退化为纯 BM25；端点不可用时 L0 摘要省段、generate 照常出其余段；每个新开关缺省即前一世界逐字节不变。
4. **治理门**——人工质控收窄至 DELETE 类（自动批准政策）：REST save 与 MCP `memory_add` 恒落 pending；dream 管道自动批准、直接 active（§7.3）；upsert-by-source 的新 source 分支是其余写入面中唯一可直落 active 的一条，统一受 require_approval 门禁管理（§5.2）。

### 快速数字

| 面 | 数 |
|---|---|
| Crate | 12 个（`types` / `store` / `llm` / `memory` / `search` / `graph` / `identity` / `dream` / `ingest` / `mcp` / `server` / `cli`）+ 1 个集成目录 |
| 核心表 | 19 张（migrations v1..v25、PG 链 v1..v26——PG 专属的 v9/v24 只落该侧；向量存储与 PG 侧 bm25 索引在核心表外） |
| REST | 61 个 route 项（74 个 method handler） |
| Web UI | 29 条路由（零 JS） |
| MCP | 11 个工具（wire 冻结）+ skills 供给面（SEP-2640，M95） |
| CLI | 16 个顶层子命令（`memory`/`session` 名词组；`config` 另含 3 个子命令） |
| Dream 管道 | 十一 pass（10 个 pass 函数 + encode 内挂的审计钩子） |
| 图引擎 | 3 实现（Relational / AGE / Neo4j） |
| 采集 | 11 家已实现 + 2 家注册 stub（已知 agent 名 13 个） |

## 2. 总体形态

自下而上：五层鸟瞰（§2.1）、workspace 拓扑（§2.2）、运行模式与端口（§2.3）、技术选型理由（§2.4）、人类面的双语语言协商（§2.5）。

### 2.1 五层鸟瞰

- **L0——底账（存储）。** 存储抽象现居 `lingtai-store`（批 2）：`StoreBackend` trait 与两个行为等价的后端（SQLite 单机零配置 / PostgreSQL 团队）、版本链、审计流与 Markdown 逃生舱，外加 `Store` 门面暴露 13 个窄仓储视图（`store.memories()` 等）——消费方经窄视图取数，不传递整 `Store`。批 3 起两后端查询面收敛为单源构造：`list_memories` 的 WHERE 子句由方言 IR 单份构造（`query_ir.rs`——`Dialect` trait 以九个方法承载两后端 WHERE 的全部差异：占位符形态、text/int/timestamptz 消解、布尔字面量、空栈承接锚、TTL-now 与时间界绑定形态；行映射/执行/分页仍在各后端），四通道可见性谓词落库为视图（`v_scope_visible`，两引擎建视图并自愈，与冻结内联模板等价锁——§4.7），purge 级联表序为共享单份清单（`purge_ir.rs`），SQLite 迁移链折叠为与 PG 同款的两段式（§3.2）。共享内核 `lingtai-types` 零驱动依赖（CoreError 走 `Db(String)`，驱动错误在 store 侧转字符串）。其上一切经底账读写；数据库是唯一事实源，绝不是缓存。
- **L1——服务（`lingtai-server`）。** axum 进程，**唯一写入点**：REST `/api`、MCP `/mcp`（streamable-http）、零 JS Web UI、认证、备份调度与各调度器（dream / ingest / retention / webhook 外发 / 到期触发扫描）。集群角色拆成无状态 `api` 副本 ×N 与持锁的单个 `worker`。
- **L2——提炼（`lingtai-dream` + `lingtai-ingest`）。** 把原始会话变成分层记忆的离线 pass：encode 情景摘要、audit 对账、upgrade 语义化、merge 归并、profile 画像、decay 衰减、link 连边、entity 实体抽取、promote 晋升共享。采集适配层从 11 家 Agent 格式加一个 docs 通道喂给原始层。dream 产出自动批准，安全网是可回滚的版本链。
- **L3——适配（`lingtai-mcp` + `integrations/`）。** Agent 客户端真正触碰的面：MCP 十一件套工具面（stdio / http 双传输）——rmcp 3.12 上**双协议代际并存**（2026-07-28：无会话直连，无 initialize/`Mcp-Session-Id`，经逐请求 `_meta` 信号；2025-06-18：老代际 initialize 会话——两代际同时广告，客户端自选）、新端点 `server/discover` 与 `subscriptions/listen`、身份贯穿链不变（auth_mw 双插 AuthContext + MemIdentity 进 request extensions，rmcp 以 `http::request::Parts` 载入工具上下文、`IdentityPart` 提取——两条路径同构），外加每机本地网关（8421）与 Claude Code hooks 三件（session-start / session-end / precompact）。M95 在工具面之外增补 MCP **skills 供给面**——SEP-2640 的 `skills/list` / `skills/get` / `resources/list` / `resources/read` 直供全部 active procedural 记忆（`[mcp] skills_supply` 把门，§6.7），资源订阅通知经 `subscriptions/listen` 点亮。
- **L4——治理。** 叠在一切之上的人工审核面与护栏：`/review` 队列、写入门禁（require_approval）、TTL 与保留、矛盾裁决队列、ACL/团队/档位管理、append-only events 审计、per-user 导出/抹除。

### 2.2 Workspace 拓扑

```
lingtai/
├── crates/
│   ├── lingtai-types    # 共享内核，零 IO（批 1）：model.rs（Memory/
│   │                    #   MemoryType/MemoryStatus/Transcript/Event/
│   │                    #   HandoffRecord/HandoffStatus + validate）、query.rs
│   │                    #   （选择器）、pointer.rs（`lt:t:` 纯解析原语，
│   │                    #   dream/MCP/REST 同源消费）、reasons.rs（事件
│   │                    #   reason 常量）
│   ├── lingtai-store    # 存储落地（批 2）：StoreBackend 契约 + 两个等价
│   │                    #   后端 + Store 门面
│   │                    #   13 窄视图（views.rs；消费方经视图访问，禁止
│   │                    #   传递整 Store）
│   │   ├── backend/      #   7 文件（批 14 纵切）：mod（伞面再导出）+ kinds（事件/
│   │                #   上限常量）+ rows（行类型）+ validators（两后端共用入参
│   │                #   校验）+ trait_def（StoreBackend 异步契约）+
│   │                #   search_contract（检索契约类型）+ tests；
│   │                #   TimeRange/ScopeSel 再导出自 lingtai-types
│   │   ├── sqlite/      #   16 生产文件：mod/migrations/backend_bridge + 13 域
│   │   │                #   文件（批 12b 双层：真体 + 单块薄桥）；rusqlite +
│   │   │                #   on_blocking_pool；PRAGMA user_version 两段式迁移
│   │   │                #   （批 3 折叠：v0 = DDL 全形 + 幂等初始化全序列 /
│   │   │                #   现役版本结构自愈 / 中间态拒绝——与 PG 对齐）；
│   │   │                #   tests.rs 内嵌单测
│   │   ├── pg/          #   同构 16 文件（批 12b 双层化）；双后端等价用例
│   │   │                #   上提 src/dual_tests/；sqlx（无宏）；schema_migrations
│   │   │                #   迁移账；pgvector HNSW + pg_search BM25（pdb.jieba /
│   │   │                #   预分词数组查询 / TopK 下推 + Rust tiebreak；tantivy
│   │   │                #   逃生舱）+ session advisory lock 单写者守卫 + 周期探活
│   │   ├── query_ir.rs  #   方言 IR（批 3）：Dialect（Sqlite/Pg）+ MemQuery +
│   │   │                #   build_memories_where——list_memories 的 WHERE 子句
│   │   │                #   在此单份构造，两后端共用
│   │   ├── purge_ir.rs  #   purge 级联 IR（批 3）：FK 依赖序共享表清单 + 逐表
│   │   │                #   DELETE 文本；两后端循环同一清单
│   │   ├── tpointer_store.rs  # 展示语义指针 resolver（复合 StoreBackend；
│   │   │                #   纯解析原语在 lingtai-types::pointer）
│   │   └── export.rs    #   Markdown 逃生舱导出（批 5：compliance 面自
│   │   │                #   core 迁入）
│   ├── lingtai-llm      # LLM 客户端落地（批 4），OpenAI 兼容、端口分文件——
│   │   ├── chat.rs      #   ChatClient（补全；缺省 60s 总超时，with_timeout_secs
│   │   │                #   可收紧预算）
│   │   ├── embed.rs     #   EmbedClient（embed / embed_queries）
│   │   ├── rerank.rs    #   RerankFormat（tei/cohere）+ RerankerCfg +
│   │   │                #   Reranker HTTP 客户端（批 6 T1 自 core vector.rs
│   │   │                #   归位；5 wiremock 测试随迁）
│   │   └── config.rs    #   ChatCfg / EmbedCfg（[llm.*] 配置面）
│   ├── lingtai-memory   # 记忆写入域落地（批 5；批 13b 增 search/graph/llm
│   │                    #   三依赖——核心域最上层 crate）——
│   │   ├── events.rs    #   events 表审计常量单源（12 个 = 10 事件 kind +
│   │   │                #   2 辅助 INVALIDATE_ACTOR/INVALIDATE_EVENT_IDS_MAX；
│   │   │                #   值逐字节不变，旧式 *_EVENT_KIND 统一 EVENT_* 前缀）
│   │   ├── service.rs   #   MemoryService——18 个迁移体自 Lingtai 门面迁入
│   │   │                #   （16 pub + audit 私有 2；按调用借用门面持有的
│   │   │                #   run_context / 软失效开关槽位）
│   │   ├── ledger.rs    #   LedgerService——5 个底账方法（capture /
│   │   │                #   capture_timed / index_transcript / deindex_transcript /
│   │   │                #   invalidate_transcript_memories）
│   │   ├── hooks.rs     #   跨域检索副作用端口：WriteHooks（sync_index /
│   │   │                #   embed_memory / index_add / bm25_search）+ LedgerHooks
│   │   │                #   （transcript_indexable / embed_transcript /
│   │   │                #   transcript_index_add / transcript_index_delete，
│   │   │                #   supertrait = WriteHooks）；Lingtai 门面实现之
│   │   │                #   （批 6 起转发 lingtai-search 引擎）；服务按调用经
│   │   │                #   mem_svc()/ledger_svc() 构造——无 Arc 环
│   │   └── facade.rs    #   Lingtai 组合门面（批 13b 自退役的 core 迁入）：
│   │                    #   open/open_with_dims/open_with_backend 装配 +
│   │                    #   assemble + 57 pub 方法族 + WriteHooks/
│   │                    #   LedgerHooks impl + snapshot/index_view；产线由
│   │                    #   server/mcp/dream 持有，cli 测试夹具亦用
│   ├── lingtai-search   # 检索域落地（批 6；依赖 types+store+llm，Lingtai
│   │                    #   门面保留一行委托）——
│   │   ├── engine.rs    #   SearchEngine——门面检索方法族迁入（BM25/向量
│   │   │                #   双路融合 + 条件 rerank + transcripts 段通道 +
│   │   │                #   嵌入回填）；hybrid_search_inner 七阶段拆分、
│   │   │                #   SearchPlan 显式传递（阶段独享局部留各阶段函数、
│   │   │                #   跨阶段产物乘 plan）；批 8 字段收窄：仅有的
│   │   │                #   两个 pub 字段（index/transcript_index）转
│   │   │                #   private——5 个窄委托方法（index_add /
│   │   │                #   index_delete_memory_documents /
│   │   │                #   transcript_index_add / transcript_index_delete /
│   │   │                #   transcript_index_search）为公开面
│   │   ├── tuning.rs    #   SearchTuning——门面 13 调参槽位收敛单一结构一次
│   │   │                #   赋值；钳制语义在 normalized() 单点收编
│   │   ├── index.rs     #   Indexer + TranscriptIndexer（jieba + tantivy BM25；
│   │   │                #   兼任 pg_search 查询侧预分词器）
│   │   ├── vector.rs    #   Embedder/Reranker 薄包装 + 余弦/RRF/时间加权
│   │   │                #   纯函数
│   │   └── timeannot.rs #   TranscriptRender + 确定性时间标注原语（无 LLM、
│   │                    #   无 IO）
│   ├── lingtai-graph    # 图谱域落地（批 8；依赖 types+store，Lingtai 门面保留
│   │                    #   一行委托；过渡期 dev-dep 循环批 12 已收敛——
│   │                    #   tests/facade.rs 退役（镜像失败/真容器两用例
│   │                    #   降级 GraphService+Store 层断言内联 lib 内嵌
│   │                    #   测试、缺省装配用例归 core 侧 facade_tests；
│   │                    #   dev-deps 仅剩 tempfile）——
│   │   ├── lib.rs       #   GraphBackend 独立 trait（不扩 StoreBackend），
│   │   │                #   三实现：RelationalGraph（递归 CTE 语义经
│   │   │                #   edges_for 复用）/ AgeGraph（openCypher 镜像，
│   │   │                #   同事务同步钩子）/ Neo4jGraph（bolt 原生参数绑定 +
│   │   │                #   EdgeMirrorHook 最终一致镜像）；自 core 迁入——
│   │   │                #   core 由此卸下 sqlx/neo4rs 产线依赖（sqlx 留
│   │   │                #   dev-deps 供 handoffs 测试工具面）
│   │   ├── service.rs   #   GraphService——门面图谱三槽（graph 后端/边镜像/
│   │   │                #   实体图谱查询，并入门面单槽）+ 9 方法（3 setter
│   │   │                #   + replace_edges/graph_neighborhood/
│   │   │                #   entity_neighborhood/entity_graph_enabled/
│   │   │                #   entity_graph_hops/search_graph_hits）自 Lingtai
│   │   │                #   门面归位（一行委托；setter 由 serve open 链注入）
│   │   └── hits.rs      #   graph_hits 消费面原语：GraphHit 族 +
│   │                    #   graph_hits_anchor + search_graph_hits 管线——
│   │                    #   REST /api/search 与 MCP memory_search 两消费面
│   │                    #   共用单点
│   ├── lingtai-identity # 身份域落地（批 9；自 lingtai-server 刻出——serve
│   │                    #   由此全卸 rand/ldap3 产线依赖（form_urlencoded/
│   │                    #   sha2 降 dev-deps 供 tests/ 五件测试夹具）；
│   │                    #   五形态叠加关系是 crate doc 的一图（§4.1 引述）——
│   │   ├── context.rs      #   AuthContext（serve 内部消费身份）+
│   │   │                #   MemIdentity（MCP 工具层钳制锚——此定义、
│   │   │                #   lingtai-mcp re-export；中间件双插两者）
│   │   ├── credentials.rs  #   凭证原语：32 字节随机 token 生成 /
│   │   │                #   sha256 hex 存储 / 恒时比较
│   │   ├── guard.rs        #   授权门：role_for 五层序 +
│   │   │                #   ScopeGuard 三快照判定 + Denial 族
│   │   │                #   （管理面 403 响应体）
│   │   ├── identities.rs   #   AuthIdentities——token 身份表，两源
│   │   │                #   解析单点（静态 bootstrap 行 + users 表
│   │   │                #   DB 源）+ SUPER_USER + valid_username
│   │   │                #   白名单
│   │   ├── jwt.rs          #   JWT HS256 验签原语手写（b64url /
│   │   │                #   hmac_sha256 / verify_jwt——不引
│   │   │                #   jsonwebtoken/hmac crate；HMAC 字节
│   │   │                #   核心同供 webhook 签名）
│   │   ├── ldap.rs         #   Ldap3Verifier + LdapCfg +
│   │   │                #   validate_ldap（ldap3 rustls 栈；一次
│   │   │                #   验证一条新连接，整体期限罩）
│   │   ├── login.rs        #   login_core——六步登录管道
│   │   │                #   （404→422→400→401→503→403 错序即
│   │   │                #   漏洞；三面共用；LoginCtx 状态面由
│   │   │                #   组合根装配）
│   │   ├── middleware.rs   #   auth_mw 九段→AuthStep 显式有序链
│   │   │                #   （default_chain 装配序单点、auth_mw 薄
│   │   │                #   编排）+ PUBLIC_PATHS（挂载/放行同源）
│   │   │                #   + inject_identity（双插单点）
│   │   └── oauth.rs        #   内置轻量 AS：五端点组（well-known×2 /
│   │                    #   register / authorize / token）+ PKCE S256 +
│   │                    #   JWT 签发（OAuthCtx 状态面由组合根装配）
│   ├── lingtai-ingest   # 多 Agent 会话采集适配层：adapters/ registry 11 家实现
│   │                    #   （claude-code/codex/gemini-cli/opencode/pi/cursor/
│   │                    #   trae/workbuddy/deepseek-harness/qoder/docs；另有
│   │                    #   2 家名字已注册、等格式样本的 stub）+ extract.rs
│   │                    #   公共层（切段/24k 截断/凭据脱敏/at 保真）+ vision.rs
│   │                    #   （docs 内嵌图片 VLM 描述 + session-JSONL 图片回填
│   │                    #   〔M102〕：占位行追加、原图 sha256 缓存 + 原料落盘/
│   │                    #   1568 缩放 + JPEG q85/全链 fail-open）
│   ├── lingtai-dream    # L2 离线提炼十一 pass：encode（内挂 cross_check on-write
│   │                    #   钩子）/audit/upgrade/merge/profile/decay/feedback/link/entity/
│   │                    #   promote（enc:o: ug: nm: mj: pf:o: lk:o: ent:o: pv:
│   │                    #   gv: lt:e: lt:profile: lt:promote: lt:generalize:
│   │                    #   指针与水位键）
│   ├── lingtai-mcp      # MCP 双传输：DirectBackend(stdio) / RestBackend(http)；
│   │                    #   工具十一件套 memory_search/memory_get/memory_add/session_capture/
│   │                    #   source_view/memory_edit/memory_deprecate/memory_feedback
│   │                    #   （memory_edit/memory_deprecate 过门禁提案；memory_feedback
│   │                    #   反馈信号）+ skill_list/skill_read（M92 库内直读 skill 通道：active procedural 记忆投影为 SKILL.md，与 generate skill-md 落盘逐字节同源、渲染器单源在此）+ reminder_ack（M96 到期提醒消费确认——trigger_at/fired_at 归零、行保留、幂等）+ skills 供给面（M95：SEP-2640
│   │                    #   skills/list / skills/get / resources list+read
│   │                    #   直供 DB 内 SKILL.md——[mcp] skills_supply 把门；
│   │                    #   资源订阅通知）+ 工具层身份钳制（MemIdentity——
│   │                    #   lingtai-identity 定义〔批 9〕、此处 re-export /
│   │                    #   resolve_scope/行级门）
│   ├── lingtai-server    # axum：REST + /mcp streamable-http + 零 JS UI + auth（auth
│   │                    #   域实现体批 9 起归 lingtai-identity；serve 留组合根
│   │                    #   装配面 + REST/UI 登录传输壳）+
│   │                    #   备份调度 + dream_sched（十一 pass；判别/生成双客户端
│   │                    #   路由 [llm.chat_small]）/ ingest_sched（增量采集；
│   │                    #   [llm.vision] → docs 图片描述 + session 图片回填〔M102〕，
│   │                    #   缓存 <data_dir>/imgcache、原料 <data_dir>/imgraw）
│   │                    #   / due_sched（M96 到期触发扫描；[prospective] scan_secs）
│   │                    #   + governance + session_summary（L0 面——模块批 12
│   │                    #   更名；路由 /api/l0 与配置键零改）；批 12 结构：
│   │                    #   src/api/ 分域（mod.rs=router+跨域助手；十域文件：
│   │                    #   search/memories/transcripts/handoffs/conflicts/dream/users/admin/events/graph）、
│   │                    #   组合根拆件
│   │                    #   （config.rs+config/tests.rs+storage.rs+run.rs，
│   │                    #   run()=prepare→wire→serve_loop）、sched.rs=
│   │                    #   spawn_tick_loop 共享骨架（Template Method——
│   │                    #   五件 interval tick 循环同构化，backup 保留
│   │                    #   sleep 形态）、dream_sched 迭代
│   │                    #   lingtai_dream::PASS_ORDER 表驱动分派（+serve 侧
│   │                    #   分派锁互锁测试）；
│   │                    #   集群角色分派：role=api 无状态副本
│   │                    #   ×N + worker 调度器持有者（守卫降位「一库一调度器
│   │                    #   持有者」，api 不持锁可与持锁 worker 并存）
│   └── lingtai-cli      # lingtai 二进制（16 顶层子命令 + config 3 子命令）
├── integrations/claude-code/   # hooks：session-start / session-end / precompact
│                               #   + settings.example.json + CLAUDE-memory.md
├── environments/pg17-all/      # 测试容器 compose（PG17 三合一 age+pg_search+vector）
├── scripts/                    # test-all.sh 标准全量门槛入口 + accept-m3.sh（PG serve
│                               #   端到端验收；契约文档 docs/frozen-contracts.md）
│                               #   + devlog-bootstrap.sh
├── config.example.toml         # 单机参考配置（全键+缺省值+注释；能力段
│                               #   键以注释示例文档化）
└── config.server.example.toml  # PG 团队部署模板（同键集）
```

> **crate 重构（2026-12-02 → 2026-12-04，已收口为 12-crate 终态）**：`lingtai-types` 已落地（批 1）——
> model/query/pointer 原语迁入该 crate。
> `lingtai-store` 已落地（批 2：backend/sqlite/pg 迁入 + `Store` 门面 13 窄视图 +
> 契约清退 8 个零生产调用的孤儿方法），其第二波随批 3 落地——方言 IR
> （`query_ir.rs`：WHERE 构造单源）、`v_scope_visible` 四通道可见性视图（内联
> 谓词模板退出 Rust；视图 ≡ 模板，dual_tests 等价锁）、purge 级联共享清单
> （`purge_ir.rs`）、SQLite 迁移折叠两段式（与 PG 对齐）、CoreError::Db(String)
> 驱动解耦（lingtai-types 不带 DB 驱动）。`lingtai-llm` 已落地（批 4）——
> OpenAI 兼容客户端端口分文件（chat/embed/rerank/config 四文件），
> `RerankFormat` 随迁（解除 llm → vector 依赖）。`lingtai-memory` 已落地（批 5）——
> 记忆写入域（下游 types+store）：events 表审计常量收敛 `events.rs` 单点（12 个
> 常量 = 10 事件 kind + 2 辅助 INVALIDATE_ACTOR/INVALIDATE_EVENT_IDS_MAX、
> 值逐字节不变、旧式 `*_EVENT_KIND` 统一 `EVENT_*` 前缀），18 个记忆写入迁移体
> （16 pub + 2 私有 audit）与 5 个底账方法自 `Lingtai` 门面迁入 `MemoryService`/`LedgerService`
> （门面保留一行委托；`index_transcript` 零消费委托已删），跨域检索副作用经
> `WriteHooks`/`LedgerHooks` 端口注入（Lingtai 门面实现，批 6 起转发
> lingtai-search 引擎），`export.rs` 归 `lingtai-store`（compliance 面同居，
> 内嵌测试批 13b 随迁）。`lingtai-search` 已落地（批 6）——检索面：
> index/vector/timeannot 自 core 迁入，`Reranker`
> HTTP 客户端归 `lingtai-llm::rerank`（T1，5 wiremock 测试随迁），门面检索方法族
> 落到 `SearchEngine`、`SearchTuning` 将 13 个调参 setter 收敛为单一结构一次赋值
> （serve 启动 13 次 set_* 归一为一次 apply；钳制语义在 `normalized()` 单点），
> 单函数 `hybrid_search_inner` 拆为七阶段管线、`SearchPlan` 显式传递（求值顺序
> 零变化；七阶段：rewrite → time_bounds → channel_dispatch → dual_recall →
> fuse → rerank → filter_and_touch——附加通道 transcript/graph_hits 为包络层
> 独立入口，不在 hybrid 管线内）；门面保留一行委托与三部件注入器（embedder/reranker/query-rewriter），
> `WriteHooks`/`LedgerHooks` impl 随门面落 `lingtai-memory::facade`（批 13b）转发引擎。`lingtai-graph` 已落地
> （批 8）——图谱域：GraphBackend trait 三实现（Relational 递归 CTE / AGE
> openCypher / Neo4j bolt）自 core 迁入——core 由此卸下 sqlx/neo4rs 产线
> 依赖（sqlx 在彼处留 dev-deps 供 handoffs 测试工具面，直至批 13b 退役）；
> GraphService（graph/边镜像/实体图谱三槽 + 9 方法）与
> hits.rs 原语（GraphHit 族 / graph_hits_anchor / search_graph_hits 管线）
> 自 `Lingtai` 门面归位（一行委托；三槽并入门面单槽）。随之而来的是过渡期
> dev-dep 循环——门面级集成测试（tests/facade.rs）经 core 断言，
> lingtai-graph dev 依赖 core 而 core 产线依赖 graph——两目标链接同一
> rlib（E0277 双副本死结的解法；也是这些测试驻 integration 目标而非 lib
> 内嵌测试的原因）。过渡面批 12 已收敛：tests/facade.rs 退役——镜像失败
> 与真容器两用例降级为 GraphService+Store 层断言内联 lib 内嵌测试、缺省
> 装配用例归 core 侧 graph.rs facade_tests（批 13b 重迁 lingtai-memory
> tests/graph_default）、from_graph/wipe_for_test 过渡
> 面降私+cfg(test) 门，graph dev-deps 收敛到仅 tempfile（循环归零）。
> 批 8 并收窄了 SearchEngine 字段面——
> index/transcript_index 两个 pub 字段转 private、5 个窄委托方法为公开面
> （批 6 递延清偿）。批 11-13 归位余下薄壳（MCP 工具改名、CLI 名词-动词树），
> 批 13b 退役 core 本体：`Lingtai` 组合门面整体落 `lingtai-memory::facade`
> （D-1；http/i18n/redact 三实体模块随批分赴 lingtai-llm::http /
> lingtai-types::i18n / lingtai-dream::redact），workspace 达成 12-crate
> 终态构成、行为零漂移（162 件测试守恒迁移）。`lingtai-identity` 已落地（批 9）——身份/鉴权域自 lingtai-server
> 刻出（非自 core 门面：auth 实现自 M50/M73 起就住在 serve 侧）——
> auth_mw 九段判定→AuthStep 显式有序链（`default_chain()` 装配序单点、
> `auth_mw` 薄编排），放行表 `PUBLIC_PATHS` 与路由挂载同源声明，
> OAuth AS（五端点组 + JWT HS256 签发手写）与 LDAP `login_core` 六步管道
> + `LdapVerifier` 自 serve 迁入——serve 由此全卸 rand/ldap3 产线依赖
> （form_urlencoded/sha2 留 dev-deps 供五件测试夹具）；
> `AuthContext`/`MemIdentity`/`AuthIdentities` 与 `ScopeGuard` 门住此，
> lingtai-mcp re-export `MemIdentity` 引用面零改。**Authenticator 最小形
> （零代码裁定）**：spec §4.4「对外 `Authenticator::verify() -> Identity`」
> 门面不设包装结构——链+供给已单点可述（`default_chain()` 装配序 +
> `AuthIdentities` 两源解析 + `inject_identity`）、verify() 语义住在链内
> 两步（ResolveChannels/JwtChannel），包一层即空转层（YAGNI）。
> `lingtai-ingest` 依 spec §4.5 裁定平移不动（批 10）——采集域现状即
> 目标形态（adapters/ 各家实现 + extract/vision 公共层），本批零结构
> 动作；动作面仅 D1 编号清洗就地落地（spec §6：M/R 编号考古归零，
> 61 处、语义全保留），Cargo.toml 依赖注记编号一并归零（5 行）——
> 至此 8 个已迁 crate 的依赖注记全清，mcp/serve/cli 各留其批。**批 12**
> 已落地 serve crate 目标形态：lingtai-serve 更名 **lingtai-server**（spec §2
> 组合根定名；随之三处启动日志行变更——预告性破坏；REST 路径/MCP
> wire/配置键/持久键逐字节不变），`l0.rs`→`session_summary.rs`（模块与内部
> 标识符；路由 `/api/l0`、`[gen] l0*` 键与 `l0:o=` 缓存前缀不动），6014 行
> api.rs 分域拆入 `src/api/`（mod.rs=router+跨域助手；十域文件：
> search/memories/transcripts/handoffs/conflicts/dream/users/admin/events/graph），
> 4392 行 lib.rs 拆为 config.rs（+config/tests.rs）/storage.rs/run.rs，
> run()=prepare→wire→serve_loop（逐字节保体搬移、装配序不变），
> sched.rs=`spawn_tick_loop` 共享骨架（Template Method：五件 interval
> tick 循环同构化——零值短路/钳制/一次性提示留各调度器，backup 保留
> sleep 形态），dream_sched 迭代 `lingtai_dream::PASS_ORDER` 表驱动分派
> （执行序唯一真消费单点，serve 侧分派记录测试互锁），配置示例件转
> 真实参考配置（全部生效键带缺省值；能力段键注释示例——见
> [docs/configuration.zh-CN.md](configuration.zh-CN.md)）。上图为
> 上图即 12-crate 终态构成；各批次落地史见 SDD 账本（`.superpowers/sdd/`）。

### 2.3 运行模式与端口

| 模式 | 命令 | 存储 | 说明 |
|---|---|---|---|
| 单机 serve | `lingtai serve` | 缺省 SQLite（`data_dir`） | 全功能本机跑 |
| 团队 serve | `lingtai serve --config server.toml` | `[storage] backend="postgres"` | 三件套：事实表 + pgvector + pg_search BM25；pg_dump 备份 |
| 本地网关 | `lingtai local` | 纯 REST 客户端 | **8421** 挂 streamable-http MCP（RestBackend 同 stdio 面），Agent 客户端本机 MCP 接入点；不做存储 |
| 双机同步 | `lingtai watch` | 本地 SQLite ↔ serve | 定时 pull+push 对账同步 |

serve 缺省端口 **8420**；local 网关 **8421**。watch 的 `interval_secs` 客户端配置。

### 2.4 技术选型（为什么）

- **rusqlite + sqlite-vec 0.1.9**：单机零配置；vec0 虚表（MATCH/k 语法、无 OR REPLACE、不能 ORDER BY distance、零向量须 NULL——这些限制都已内化到实现）。
- **sqlx + pgvector（pg16, HNSW, `<=>` 余弦）**：团队规模 + SQL 下推过滤（scope/ACL/时间全部推进 WHERE）。
- **PG 形态 BM25 = pg_search（ParadeDB）**：memories 数据与全文索引同库——
  - `USING bm25` 索引 + pdb.jieba 分词，与 tantivy 侧 jieba-rs 同源词典；
  - 查询走 Rust 预分词 token 数组 + `|||`（OR）规避空格 token 陷阱，TopK 下推 + Rust 侧 (score, id) tiebreak；
  - tantivy 保留于 **sqlite 全链路**（行为零变化）与 **PG tantivy 逃生舱**（`bm25_backend="tantivy"`，无法 preload 的托管 PG）；"BM25 恒 tantivy"于 PG 形态退役（SQLite 形态保留）；
  - 查询侧 tantivy 的**空格分块**语义照旧（规避 QueryParser 短语语义——整句自然语言会零命中）。
- **axum + 零 JS UI**：审核页不需要前端构建链；html_escape 全覆盖。
- **图引擎适配层**：`GraphBackend` trait 三实现——
  - 缺省 Relational（递归 CTE，双后端零依赖）；
  - Apache AGE（PG 同库同事务强一致镜像）；
  - Neo4j（neo4rs bolt 原生参数绑定，跨服务最终一致镜像）。
- memory_edges 表恒为事实源，图引擎只作查询面/展示面镜像——检索融合路径零触碰。详见 [docs/deployment.zh-CN.md](deployment.zh-CN.md)。
- **tokio 全异步**；rusqlite 经 `on_blocking_pool` 隔离。
- **rust-i18n 4（M97）**：两张 Rust 侧字典（serve `locales/ui.yml` / cli `locales/cli.yml`）走 rust-i18n——字典外置 YAML、`t!` 宏带 zh 回落链、编译期嵌入（无运行时文件读取）。选型理由与 serve/cli 消费形态差异见 §2.5。

### 2.5 人类面的语言协商（M97）

M97 起两个人类可见面中英双语；Agent 面刻意不动——MCP 工具描述与 REST API 错误消息保持现状语言（明确的非目标）。两条协商链互相独立、不共享偏好存储：

| 面 | 协商链 | 缺省 |
|---|---|---|
| Web UI | `lt-lang` cookie → Header 切换按钮（按钮文案即切换目标：中文界面显 EN、英文界面显 中；写 cookie 后整页 reload）→ 无 cookie 时 `Accept-Language` 自动检测（zh* → zh、en* → en，两者皆无 → 落缺省 zh） | zh |
| CLI | `--lang <zh\|en>` 全局 flag（全部子命令可用）→ `LT_LANG` env | zh |

- 两缺省都等于 M97 前现状——缺省路径零漂移（Web UI 原为中文；CLI prose 以中文为主，M97-R4 勘误口径）。`RUST_LOG` 诊断日志两面保持英文。
- 线上形态统一小写字符串 `zh` / `en`；输入先归一再匹配（`ZH`、`zh-CN` → zh），未知值静默回落各面缺省、绝不报错。`Accept-Language` 解析含 q 值（RFC 7231：裸条目权重 1.0、同权重先出现者胜——M97-R2）。纯 JS 页的自动检测源是 `navigator.language`（浏览器侧），服务端渲染入口读 `Accept-Language`——优先级同构、检测源不同。
- 字典分布：Web UI**页面内容**在 `static/js/i18n.js`——手写 JS 字典（每语言 607 键，零新 JS 依赖），`t()` + `{name}` 插值；**服务端渲染段**（壳页 `<title>`/`<html lang>`、ui.rs 拼装片段、login 三面）在 `lingtai-server/locales/ui.yml`（83 键）；CLI 输出在 `lingtai-cli/locales/cli.yml`（74 键）。三张字典均有键集守卫锁 zh/en 对齐。
- **rust-i18n 4** 承载两张 Rust 侧 YAML 字典——`_version: 2` 单文件双语对照、编译期嵌入，miss → zh 回落 → 键本身；插值占位符 `%{name}`（JS 侧自研 `{name}` 并存，各自在调用点注明）。两个消费方形态不同、各配其并发模型：serve 逐请求多语言，每次查译显式传 locale（`t!(key, locale = …)`——不用全局 `set_locale`，并发请求会互踩）；CLI 进程级单语言，入口一次解析（`--lang` / `LT_LANG` / 缺省）后 `rust_i18n::set_locale` 全局生效。`Lang` 枚举与协商原语（归一化、Accept-Language q 解析）单源在 `lingtai-types::i18n`（批 13b 自 core 的 i18n 模块迁入）——rust-i18n 自身不做协商。

## 3. 数据模型（存什么）

数据模型共十九张核心表：§3.1 给出清单、ER 骨架与权威 DDL，§3.2 是迁移账 v1..v25，§3.3 是记忆生命周期与状态机。原始层的生命周期治理（transcripts 保留、记忆 TTL、不可信隔离、到期触发）随提炼线记在 §7.8。

### 3.1 十九张核心表（SQLite DDL 权威形态，PG 同形）

先清单后 DDL。向量存储与 PG 全文索引刻意不在此列（它们可由核心表重建，属派生面）。

| # | 表 | 角色 |
|---|---|---|
| 1 | `memories` | 记忆底账本体（type/scope/status/confidence/sources + TTL 列 + 到期触发两列） |
| 2 | `memory_versions` | 版本链——每次编辑/状态翻转/回滚都留全量快照 |
| 3 | `transcripts` | Agent 会话原文（dream encode 的原料；租户 `owner` 列） |
| 4 | `events` | append-only 审计流 |
| 5 | `scope_acl` | 显式 per-scope ACL 行（reader/writer/admin） |
| 6 | `dream_state` | dream 水位与判重 memo 的 KV 表 |
| 7 | `gen_cache` | 服务端生成物缓存（当前仅 L0） |
| 8 | `users` | 用户账号（超管位、软禁用） |
| 9 | `user_tokens` | 多 token 凭据（只存哈希、逐 token 标签与可选 TTL） |
| 10 | `memory_edges` | memory↔memory 无向边（记忆图谱底座） |
| 11 | `project_team` | project→team 归属映射（promote L2 解析源） |
| 12 | `handoffs` | 跨用户交接单（会话交接通道的底账） |
| 13 | `entities` | 实体图谱节点（规范化名） |
| 14 | `entity_relations` | 实体图谱有向边（带溯源三元组） |
| 15 | `team_members` | 团队成员行 |
| 16 | `scope_meta` | 共享根开放度档位（private/internal） |
| 17 | `entity_aliases` | 实体别名（三级判同的级 2 精确解析面） |
| 18 | `webhooks` | 事件外发订阅（v19） |
| 19 | `conflicts` | 矛盾裁决队列（v22） |

![数据模型 ER 骨架](images/data-model.zh-CN.svg)

```sql
memories (
  id TEXT PRIMARY KEY,            -- ULID
  type TEXT NOT NULL,             -- episodic | semantic | procedural | user | feedback
  scope TEXT NOT NULL,            -- personal:<user> | team:<name> | project:<name> ...
  title TEXT, body TEXT NOT NULL,
  confidence REAL NOT NULL DEFAULT 0,
  status TEXT NOT NULL,           -- pending | active | conflict | archived
  tags TEXT NOT NULL DEFAULT '[]',    -- JSON 数组
  sources TEXT NOT NULL DEFAULT '[]', -- JSON 数组（溯源指针，dream 写 lt: 系指针）
  created_at TEXT NOT NULL,       -- RFC3339 纳秒定宽 Z（字典序=时间序）
  modified_at TEXT NOT NULL,      -- 审核/编辑/set_status 均刷新
  last_accessed_at TEXT,          -- 检索命中 touch_accessed 刷新（recency 因子输入）
  expires_at TEXT,                -- v21 TTL 列（NULL = 永续；PG 侧 TIMESTAMPTZ）
  trigger_at TEXT,                -- v25 到期触发时刻（NULL = 普通记忆；PG 侧 TIMESTAMPTZ）
  fired_at TEXT                   -- v25 一次性触发记账（NULL = 未触发；去重键）
);
memory_versions (                 -- 版本链（编辑/审核/回滚全留快照）
  id INTEGER PRIMARY KEY, memory_id REFERENCES memories(id),
  version_no INTEGER NOT NULL, snapshot TEXT NOT NULL,  -- JSON 全量快照
  actor TEXT NOT NULL,            -- human:<user> | dream | sync:<machine> ...
  reason TEXT, at TEXT NOT NULL
);
transcripts (                     -- Agent 会话原文（dream encode 的原料）
  id TEXT PRIMARY KEY, machine TEXT, project TEXT, session_id TEXT,
  agent TEXT, content TEXT NOT NULL, at TEXT NOT NULL,
  owner TEXT NOT NULL DEFAULT 'default',  -- 租户列（v10）：呈递 token 解析的
                                          -- 用户名；未鉴权/单 token 恒 "default"
  purged_at TEXT,                         -- v20 tombstone（NULL = 活行；PG TIMESTAMPTZ）
  untrusted INTEGER NOT NULL DEFAULT 0    -- v22 外部上下文标记（PG 侧 boolean）
  -- 唯一索引 (owner, machine, session_id)（v10 换代自 v2）：
  -- 同 owner 同会话重捕获 = DELETE+INSERT 整体替换，跨 owner 同会话各行共存；
  -- 替换带三态判定（Unchanged/Growth/Rewrite，纯字节），Rewrite
  -- 触发旧 source 记忆软失效联动（置 conflict 不删除，行为细节见 §8.1 capture 行；
  -- 具名 owner 只失效本人库，default 共享租户保持全量命中）。
  -- owner 列即 L0 摘要的过滤维度（§9：本人最近 N 会话）。
  -- 读面：GET /api/transcripts 列表/检索——owner 硬门 + 等值×4 +
  -- q 子串 + 时间窗 + 摘要投影（content 不出库），全文经 {id} 端点下钻。
);
events (                          -- 审计流（append-only；唯一 UPDATE 例外 =
                                  --   purge 匿名化改写：actor / 白名单 user.* 族
                                  --   payload.username → human:purged:<sha8(u)>——
                                  --   行不删、append-only 语义保持，见 §5 per-user
                                  --   生命周期与 §8.3）
  id TEXT PRIMARY KEY, kind TEXT, actor TEXT, payload TEXT, at TEXT NOT NULL
);
scope_acl (                       -- v6：显式 ACL 行
  scope TEXT NOT NULL, "user" TEXT NOT NULL,
  role TEXT NOT NULL CHECK (role IN ('reader','writer','admin')),
  PRIMARY KEY (scope, "user")
);
dream_state (                     -- v3：KV 水位/memo 表（sqlite TEXT kv / pg 同形）
  key TEXT PRIMARY KEY, value TEXT NOT NULL
  -- 已用键族：enc:o:<owner> 行水位 + enc:o:<owner>:t:<m>:<s> 编码哈希水位
  --   （内容寻址判重）、pf:o:<owner>（含 pf:o:team:<name>）画像水位、
  --   lk:o:<owner> 链接水位、ent:o:<owner> 实体水位、
  --   ea:<owner>:<hash16> 判同否决 memo（待判名集 × canonical 集内容寻址——
  --   集不变不重送 LLM）、nm:/mj: 归并 memo、ug:<簇哈希> 升级否决、
  --   pv:/gv: 晋升/泛化否决、generation:watermark、decay_cursor、
  --   ingest:<agent>:<path> 增量采集水位（ingest_sched 复用）、
  --   oauth:client:{id} OAuth 动态注册记录。
  -- （audit 无水位——每轮随机独立抽样）
);
gen_cache (                       -- v7：服务端生成物缓存（当前仅 L0）
  cache_key TEXT PRIMARY KEY,     -- 服务端常量派生（键式样见 §9），无用户输入面
  payload TEXT NOT NULL,          -- 已脱敏已钳行的摘要 JSON
  fingerprint TEXT NOT NULL,      -- FNV-1a 64：所选 N 行 (id,content) 哈希 + N
  updated_at TEXT NOT NULL
);
users (                           -- v8：用户账号（v16 起 token 存储外移 user_tokens）
  username TEXT PRIMARY KEY,      -- 白名单 ^[a-z0-9][a-z0-9_-]{0,31}$（API 写入面统一校验）
  is_admin BOOLEAN NOT NULL,      -- 全局超管（旁路一切 scope ACL；PATCH
                                  --   /api/users/{u} 可改——最后超管锁死）
  display_name TEXT,              -- v24 Web UI 用户档案列（NULL = 未填）；v8 建表已含
                                  --   两列——新库直达终态，v16 重建吞列后由 v24
                                  --   链尾兜回（迁移账 §3.2）
  email TEXT,                     -- v24 同面（NULL = 未填）
  created_at TEXT NOT NULL,
  disabled_at TEXT                -- 软禁用（非空即认证失效；行保留可再启用——
                                  --   禁用用户全部 token 一并失效）
);
user_tokens (                     -- v16：多 token 并存（一台机器一枚，互不踢）
  id INTEGER PRIMARY KEY,         -- sqlite rowid / PG bigserial（单枚吊销的定向键）
  username TEXT NOT NULL REFERENCES users(username),
  token_hash TEXT NOT NULL UNIQUE,-- sha256(token) hex——等值查表即安全查表；
                                  --   明文永不落库（v8 单列迁入为首行 label='migrated'）
  label TEXT NOT NULL,            -- 人读用途面（"login@macbook" / migrated /
                                  --   reset / created；入口钳 128 字符）
  created_at TEXT NOT NULL,
  expires_at TEXT                 -- v17：到期（RFC3339，NULL = 永久）；认证 JOIN
                                  --   过滤 null-or-future
  -- idx_user_tokens_username(username)：认证 JOIN 与按用户吊销
);
memory_edges (                    -- v11：memory↔memory 无向边（canonical 存储序）
  src_id TEXT NOT NULL,           -- 写入前两端 id 字典序排序、小者为 src
                                  --   （防双向重复边）
  dst_id TEXT NOT NULL,           -- PG 同形（weight DOUBLE PRECISION、created_at TIMESTAMPTZ）
  weight REAL NOT NULL CHECK (weight > 0 AND weight <= 1),  -- 关联强度 ∈ (0,1]
  reason TEXT NOT NULL DEFAULT '',-- 产边依据（rule:knn / LLM 判定摘录）
  created_at TEXT NOT NULL,
  PRIMARY KEY (src_id, dst_id)    -- + idx_edges_dst(dst_id) 双向查询
);
project_team (                    -- v12：项目 → 团队归属映射（promote L2 的目标解析表）
  project TEXT PRIMARY KEY,       -- 项目 slug
  team TEXT NOT NULL,             -- 团队 scope（两段 team:<name>）
  created_at TEXT NOT NULL, modified_at TEXT NOT NULL
);
handoffs (                        -- v13：交接单底账（跨用户会话交接通道，
                                  --   REST 面见 docs/api.zh-CN.md）
  id TEXT PRIMARY KEY,            -- ULID
  from_user TEXT NOT NULL, from_machine TEXT, from_agent TEXT,   -- 发出工作位（可空）
  to_user TEXT NOT NULL,   to_machine TEXT,   to_agent TEXT,     -- 注入路由键（NULL = 不限定）
  note TEXT NOT NULL,             -- JSON {state, decisions, next_steps, pitfalls}（键必须齐）
  docs TEXT NOT NULL DEFAULT '[]',             -- JSON [{name, path?, content}] 定稿快照
  memory_snapshots TEXT NOT NULL DEFAULT '[]', -- JSON [{id, type, title, body, src_scope}] 内联快照
  session_refs TEXT NOT NULL DEFAULT '[]',     -- JSON [{machine, session_id}]
                                                --   （owner 恒=from_user 不存）
  parent_handoff_id TEXT REFERENCES handoffs(id),  -- forward 续交链
  status TEXT NOT NULL,           -- pending | accepted | done | cancelled
  created_at TEXT NOT NULL, accepted_at TEXT, closed_at TEXT
  -- idx_handoffs_inbox(to_user, status) / idx_handoffs_outbox(from_user, status)
);
entities (                        -- v14：实体图谱节点
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,             -- 规范化形态（大小写折叠）
  scope TEXT NOT NULL, type TEXT, created_at TEXT NOT NULL,
  UNIQUE (scope, name)            -- 规范化名幂等合并的库级不变量
);
entity_relations (                -- v14：实体图谱有向边（三元组）
  src_id TEXT NOT NULL, dst_id TEXT NOT NULL,
  predicate TEXT NOT NULL,        -- 短动词/介词短语
  source_memory_id TEXT NOT NULL, -- 溯源锚（下钻/审计/消歧依赖它）
  scope TEXT NOT NULL, created_at TEXT NOT NULL,
  PRIMARY KEY (src_id, dst_id, predicate, source_memory_id)  -- 同源同谓同对幂等
  -- 有向不折叠方向（与 memory_edges 相左：关系语义携带方向载荷）；
  -- + idx_entity_relations_dst(dst_id) 邻接双向发现
);
team_members (                    -- v15：团队成员（成员实体）
  team TEXT NOT NULL,             -- 全形两段根 `team:<name>`（与 project_team.team 同形）
  "user" TEXT NOT NULL,           -- users 表用户名
  role TEXT NOT NULL CHECK (role IN ('reader','writer','admin')),
  created_at TEXT NOT NULL, modified_at TEXT NOT NULL,
  PRIMARY KEY (team, "user")      -- + idx_team_members_user("user")（取本人成员快照）
);
scope_meta (                      -- v15：共享 scope 根档位（库开放度）
  scope TEXT PRIMARY KEY,         -- 两段根：team:<name> / project:<slug>（personal:* 拒绝）
  visibility TEXT NOT NULL CHECK (visibility IN ('private','internal')),
  created_at TEXT NOT NULL, modified_at TEXT NOT NULL
);
entity_aliases (                  -- v18：实体别名表（三级判同的级 2 精确解析面）
  id TEXT PRIMARY KEY,
  canonical_id TEXT NOT NULL REFERENCES entities(id),
  alias TEXT NOT NULL,            -- 存归一形态（写入前 normalize_entity_name——
                                  --   与 canonical 名同一规范）
  source TEXT NOT NULL,           -- 写者标记（provenance-on-every-mapping 惯例；
                                  --   当前唯一写者 dream.entity；confidence 递延——
                                  --   判同保守二值无置信可记，prompt 升级产置信后
                                  --   additive 补列）
  scope TEXT NOT NULL, created_at TEXT NOT NULL,
  UNIQUE (scope, alias)           -- 同 scope 同归一别名至多一行（跨 scope 同名是
                                  --   不同行——scope 纪律）；别名与 canonical 名
                                  --   不相交由写入路径校验（撞任何既有 canonical 名
                                  --   → Invalid——别名指到两个实体的歧义消不掉），
                                  --   库层不设跨表约束
);
webhooks (                        -- v19：事件外发订阅
  id TEXT PRIMARY KEY,
  url TEXT NOT NULL,
  secret TEXT NOT NULL,           -- 明文行存：HMAC 共享密钥须送达接收方，
                                  --   脱敏边界在管理面
  kinds TEXT NOT NULL DEFAULT '[]',  -- JSON 数组（空 = 全部，prefix.* 通配）
  enabled INTEGER NOT NULL DEFAULT 1,
  last_delivered_id TEXT NOT NULL DEFAULT '',  -- 投递游标（create 锚定当时最大
                                  --   event id——新订阅从创建时刻起不回放历史）
  created_at TEXT NOT NULL
);
conflicts (                       -- v22：矛盾裁决队列
  id TEXT PRIMARY KEY,
  owner TEXT NOT NULL,
  kind TEXT NOT NULL CHECK (kind IN ('on_write_suspect','audit_unverifiable')),
                                  -- 两源：encode 内挂审计钩子的新条嫌疑 /
                                  --   audit_pass 的不可验证兜底
  left_id TEXT NOT NULL, right_id TEXT,  -- 矛盾对（on_write：左旧右新；
                                  --   unverifiable：左 = 记忆 id、右 NULL）
  status TEXT NOT NULL DEFAULT 'open' CHECK (status IN ('open','resolved','dismissed')),
                                  -- open → resolved/dismissed，单次裁决终态
  evidence TEXT,                  -- 脱敏后的 LLM 裁决理由摘要（redact 通道）
  resolution TEXT, resolved_by TEXT, resolved_at TEXT,  -- 裁决审计面
  created_at TEXT NOT NULL
);
```

**向量与索引存储（核心表外）。**

- SQLite 侧：`mem_vec` vec0 虚表（v5 迁移建，维度 = open 时锁定的 DEFAULT_DIMS=1024，即 bge-m3 的维度）。
- PG 侧：`memory_vectors`（v4）+ HNSW 索引。
- PG 全文（v9，pg_search 专属）：`idx_memories_bm25 ON memories USING bm25 ((id::pdb.literal), (title::pdb.jieba), (body::pdb.jieba), type, scope, status, created_at)`——`id::pdb.literal` 为 tiebreaker，过滤列一次配齐（paradedb 每表仅一个 bm25 索引）。tantivy 逃生舱模式跳过 DDL 但版本账照记 9，中途切 pg_search 由 connect 自愈补建。

### 3.2 迁移账 v1..v25（PG 链 v1..v26——PG 专属的 v9/v24 只落该侧；v10 起重新对齐）

| 版本 | 内容 |
|---|---|
| v1 | 四张核心表（memories/memory_versions/transcripts/events） |
| v2 | transcripts 按 (machine, session_id) 去重 + 唯一索引 |
| v3 | dream_state 水位表 |
| v4 | PG memory_vectors + pgvector 扩展/索引 |
| v5 | SQLite mem_vec vec0 虚表 |
| v6 | scope_acl |
| v7 | gen_cache |
| v8 | users（账号入库） |
| v9 | PG 专属 pg_search bm25 索引（仅 pg_search 模式执行 DDL，tantivy 逃生舱空集照记账） |
| v10 | transcripts 加 owner 列 + 唯一索引换代 `(owner, machine, session_id)` + `(owner, at DESC)` 索引（租户隔离；两后端版本号自此重新对齐——SQLite `user_version` 8→10 跳过 PG 专属 v9） |
| v11 | memory_edges 边表 + `idx_edges_dst`（图谱化；无向边 canonical 存储序 + weight CHECK） |
| v12 | project_team 归属表（项目→团队映射，promote L2 解析源） |
| v13 | handoffs 交接单表 + 收/发件箱双索引（跨用户会话交接通道） |
| v14 | entities + entity_relations 实体图谱两表（有向三元组 + 溯源） |
| v15 | team_members 成员实体 + scope_meta 档位（成员子树继承 + GitLab 式天花板） |
| v16 | user_tokens 多 token 表——users.token_hash 单列搬入为首行（label='migrated'）后去列（SQLite 走重建表：内联 UNIQUE 列不可 DROP）；认证等值查改 user_tokens JOIN users（旧 token 升级无感） |
| v17 | user_tokens 加 `expires_at` 到期列（TEXT RFC3339，NULL = 永久——纯加列 ALTER，双后端同形）；认证 JOIN 增 `(expires_at IS NULL OR expires_at > now)`——过期 token 与未知 token 同答 401 |
| v18 | entity_aliases 实体别名表——`UNIQUE(scope, alias)`、alias 存归一形态、canonical_id 外键锚 entities、source 写者标记（列语义见 §3.1 DDL）；纯增量零回填——既有查询路径零变化（零漂移；三级判同语义见 §7 entity pass） |
| v19 | webhooks 事件外发订阅表——url/secret/kinds JSON 数组（空 = 全部，`prefix.*` 通配）/enabled/last_delivered_id 投递游标（列语义见 §3.1 DDL）；纯增量零回填 |
| v20 | transcripts 加 `purged_at` tombstone 列（语义见 §7.8 保留块） |
| v21 | memories 加 `expires_at` TTL 列 + `idx_memories_ttl` 部分索引（语义见 §7.8 TTL 块） |
| v22 | transcripts 加 `untrusted` 标记位 + conflicts 矛盾裁决表（语义见 §7.8 不可信隔离块与 §8.2） |
| v23 | transcripts 段向量虚表 `transcript_vec`（sqlite-vec vec0、cosine——M91 transcript 检索通道的 sqlite 向量路；可重建缓存、`IF NOT EXISTS` 幂等）。**PG 侧同义落其 v24**——pg_search 段 BM25 索引（SQLite 链不记账，v9 先例的双后端独立版本号；段 BM25 的 sqlite 形态恒走门面 tantivy TranscriptIndexer） |
| v24 | users 加 `display_name TEXT` / `email TEXT`（NULL = 未填——Web UI 用户档案面）。v8 建表已含两列（新库直达终态），但 v16 重建 users 表（token_hash 搬出至 user_tokens——SQLite 不能 DROP 内联 UNIQUE 列被迫整表重建）的 `users_v16` 形态不含两列，全链迁移后列被吞——本步在链尾兜回（v20 的 column_exists 守卫同款，幂等：列在场即空转）。**PG 侧同形落其 v25**（双后端独立版本号，M83/M91 先例） |
| v25 | memories 加 `trigger_at` + `fired_at`（M96 到期触发记忆——触发时刻与一次性记账列，v21 TTL 的镜像：到点浮现 vs 到点消失）+ `idx_memories_due` 部分索引（`WHERE trigger_at IS NOT NULL AND fired_at IS NULL`——只索引挂账未触发行，`idx_memories_ttl` 部分索引门先例）。**PG 侧同形落其 v26**（双后端独立版本号——M96 让号：sqlite v24/PG v25 已被用户档案面占用，故本侧 25、PG 侧 26） |

SQLite 用 `PRAGMA user_version`，PG 用 `schema_migrations` 表（无宏，手写迁移）。

**自愈规则**——connect/open 时版本账 ≥N 而表/列/索引缺失 → info 日志 + 单事务幂等补建（数据不恢复）：

- v6/v7/v11/v13/v14/v15：表探针缺失即建表 + 索引同事务重放。
- v8 users：空表由 bootstrap 超管重建账号。
- v11 memory_edges：边表清空后由 link pass 重扫重建。
- v13 handoffs：交接单不恢复——活跃单丢失即放行失效，受赠人重新要单。
- v15 team_members/scope_meta：成员行/档位行丢失不恢复——重授 / 回缺省 internal（档位行丢失回落 internal 是向开放方向回退，属可接受的自愈语义）。
- v16 user_tokens：表探针缺失或 users.token_hash 列残留 → 重放 v16 迁移步收敛形态；令牌本身不恢复（受影响用户重新 login / 重发 token 即恢复，与 v8 空表重建同族）。
- v17→v18：库升级无感推进；v18 entity_aliases 表探针缺失即重放 CREATE 自愈（单条幂等语句，双后端——别名映射本身不恢复：实体水位已过，行只能靠后续新抽取重新积累）。
- v9 pg_search 形态：`idx_memories_bm25` 缺失即校验重建（BM25 通道硬依赖；tantivy 逃生舱不探测）。
- v10：owner 列缺失或两索引任缺即单事务重放（列缺才 ALTER、索引恒跑，防「半愈」态）。
- v_scope_visible（批 3）：任一引擎探针见视图缺失即在 connect 幂等（重）建——不拨版本账（视图是结构，非迁移历史；四通道语义与等价锁见 §4.7）。

**迁移链截断（2026-12-02，未发版裁定）**——项目从未发过版本，不存在需要兼容的外部存量库。PG 侧 27 步历史链（v2-v26）废除：新库走**单步全量基线**（全部表终态建表 → 幂等 `ADD COLUMN IF NOT EXISTS` 列归一 → 全部索引，记账为单行 `SCHEMA_VERSION`）。SQLite 侧折叠为**同款两段式**（批 3）：两道拒绝门之后仅剩两态可达——`user_version = 0`（新库）一次跑 DDL 全形 + 幂等初始化全序列（历史上逐步的 `version < N` 门对新库是死门，折叠中删除；各步语义存于对应 `MIGRATE_vN` 文档注），`user_version = SQLITE_SCHEMA_VERSION`（现役）走结构自愈。自愈段不再触碰版本账（结构修复属运维面，与迁移历史解耦）。任何中间版本库由下方最低版本门拒绝，不再升级。

版本守卫双向：`user_version > SCHEMA_VERSION`（更新库）拒绝打开；`0 < user_version < SCHEMA_VERSION`（历史中间态库）自 2026-12-02 截断起同样拒绝——两个方向都绝不静默改写版本账。

### 3.3 记忆生命周期与状态机

![记忆生命周期与状态机](images/memory-lifecycle.zh-CN.svg)

状态机一句话：新建写入落 **pending**，经人工批准达 active（被门的 upsert-by-source 分支除外——§5）；dream 产出直接 active；自 active 起，decay 硬提议（180 天未访问且 confidence<0.2）与 audit 不可验证兜底把条目推入 **conflict** 待人裁，merge/upgrade 对账归档被取代的原件，人工归档是终点——每次翻转都留版本链快照，任意历史状态可回滚到达。

- **机器写入的生效规则**：REST save / MCP `memory_add` 恒 pending；dream 管道产出自动批准、直接 active；upsert-by-source 新 source 分支是其余写入面中唯一可直落 active 的一条（全景见 §5，require_approval 门禁见 §5.2）。
- 每次编辑（PATCH）、状态翻转（status）、回滚（rollback）都追加 memory_versions 快照；actor 记录身份（`human:<user>` / `dream` / `sync:<machine>`）。
- user/feedback 型永不参与 decay（画像原料的稳定性保证）。
- **as-of 读**：既有 GET 上的 additive REST 参数 `GET /api/memories/{id}?at=<RFC3339 必须带时区>` 从链上重建 **T 时刻的行形态**——
  - 直取第一条 `at > T` 的快照（不重放；快照 N「第 N 次变更前状态」不变量在回滚下保持，as-of 跨回滚正确）；
  - 响应带 additive 键 `as_of`（回显归一 T）/ `as_of_version`（命中快照的 version_no，当前行 JSON null）；
  - quiet 读不触 last_accessed_at；无 `at` 时与现状 GET 逐字节一致；
  - 完整参数/错误语义与已知边界（decay confidence 盲区 / last_accessed_at 排除 / 时钟回拨序）见 [docs/api.zh-CN.md](api.zh-CN.md) §1。
- **Graphiti 语义对齐（如实）**——对照 Zep/Graphiti 的 bi-temporal 模型：
  - 灵台 as-of 答的是**「T 时刻这条记忆长什么样」**——system-time 单轴 + 变更序（快照链行形态重建）；
  - conflict/archived 记忆的链上快照 `at` ≈ Graphiti 的 `invalid_at`（软失效不删行——conflict/archived 是状态翻转，翻转前形态仍在链上）；
  - 灵台**不宣称** business-time「T 时刻哪些事实为真」——那需要 `valid_at` 进记忆体，属已标出的方向性缺口，独立线递延；
  - 边级双时间列同样递延（entity_relations 只有 created_at——灵台把变更史建模在行级快照链非边属性，形态差异如实记）。

### 3.4 时间区间比较语义（`TimeRange`）

`since`/`until` 查询参数（记忆列表与检索）归一为 **`created_at` 上的闭区间**（非 `modified_at`——后者受审核/touch 干扰）。每界必须 RFC3339 **带时区**；解析归一成 UTC 定宽形态 `YYYY-MM-DDTHH:MM:SS.nnnnnnnnnZ`（chrono `SecondsFormat::Nanos`——与两后端写 created_at 的形态同款），跨时区偏移表达同一时刻的入参折叠为同一字符串，且**字典序 = 时间序**：SQLite 把界串按 TEXT 直比下推；PG 经 `since_dt`/`until_dt` 绑定 `DateTime<Utc>` 对 TIMESTAMPTZ 原生比较。唯一的不对称在亚 µs：PG TIMESTAMPTZ 只有微秒分辨率（sqlx 编码向下截整），故**下界**的亚 µs 分量**向上取整到下一 µs**——floor 会放松下界（界下 sub-µs 滑窗内的行被 PG SQL 路误含、而 SQLite 字典序路正确排除，两后端分歧），ceil 则对 µs 对齐行（PG 侧 created_at 恒 µs 对齐）与 ns 精确比较逐 case 同判，且对 µs 对齐入参幂等。上界保留 ns 全精度——floor 对上界只是收紧、与字典序同向，两后端本就一致。

## 4. 身份与访问（怎么进·门）

访问控制两半：**你是谁**（认证——五种逐级形态，§4.1–§4.5）与**你能看什么**（scope 命名空间、行级过滤谓词、ACL/档位管理面——§4.6–§4.8）。四种登录形态逐级叠加；OAuth 授权层骑在其上、签发第五凭证通道。每一步升级都是可选的——前一世界的行为逐字节保持。下图承载门链：请求进来到凭证通道、再到 `/mcp` 工具层钳制：

![认证与身份门链](images/identity-gate.zh-CN.svg)

### 4.1 五认证形态与凭证通道

实现归属（批 9）：四个带凭证形态的供给面住在 `lingtai-identity`——
bootstrap/users 两形态的 `AuthIdentities`（token 身份表两源解析：静态
bootstrap 行 + users 表 DB 源）、LDAP 的 `login_core` 管道、OAuth 的 AS
与其 JWT 验签原语；无鉴权形态 = 中间件不挂载（链不装配）。五形态叠加
关系（后者依赖前者）是 lingtai-identity crate doc 的一图，此处引述：

```text
无鉴权      = 不挂中间件
bootstrap token = 静态单超管
users 表    = token sha256 哈希查库
LDAP        = login 管道 JIT 入 users 表
MCP OAuth   = JWT 第五通道（AS 判登录态依赖前三）
```

| 形态 | 身份来源 | 身份 |
|---|---|---|
| 无鉴权（缺省） | 不写 auth 键 | 全开放（内网信任期；x-lingtai-actor 头仅作显示名） |
| bootstrap 单 token | `[server] auth_token = "..."` | 恒映射超管 **"default"**（常量时间比较，不落库） |
| 多用户（账号入库） | users 表（超管经 `POST /api/users` / UI `/users` 建号；旧 `[auth]` 见表下注） | token → **user_tokens** `sha256` 等值查 JOIN users（`disabled_at IS NULL`；另滤 `expires_at` 空或未过期）→ username；`is_admin` = 超管旁路；禁用行即时失效（该用户全部 token 一并失效） |
| LDAP 登录 | 企业 LDAP/AD（`[auth.ldap]`，直绑 `dn_template` / 服务账号搜索 `user_base`+`user_filter` 两形态） | username+密码 → LDAP bind 验证 → **JIT 建号**（恒非超管）或既有同名号 → 发一枚 token 入 user_tokens；身份权威归 LDAP 密码——不区分建号来源 |
| OAuth（授权层，非登录形态） | 叠加上述形态的 `[auth.oauth]` | 浏览器 authorize+同意页 → JWT HS256 作**第五凭证通道**（§4.5） |

旧 `[auth]` 注：该段已移除——tokens/admins 等旧键 TOML 解析层即拒；两个合法子键（`ldap` / `oauth`）皆缺的 `[auth]` 段（即空段）仍走启动报错附迁移指引。

通道与凭据语义：

- **三通道**：`Authorization: Bearer <t>` / `X-Lingtai-Token: <t>` 头；浏览器任意页 `?token=<t>` 一次即换 **HttpOnly SameSite=Lax** cookie。
- bootstrap token 比较为常量时间 XOR fold；users 表路径是对 user_tokens 的 sha256 等值查（空呈递早退，省一次探测）。同 token 同时命中两个来源时，启动只打 **warn 不中断**（bootstrap 优先，2^256 理论上不可达）；空串 auth_token 启动报错（配置错误不得静默）。
- username 白名单 `^[a-z0-9][a-z0-9_-]{0,31}$`（禁冒号——scope 定界符）；保留名 `default` 不可建；bootstrap token 白名单 `[A-Za-z0-9-._~+/=]`（用户 token 服务端生成恒 hex，天然合规）。
- **401（未认证）/ 403（已认证无权）** 语义严格区分。
- 凭据生效时机：bootstrap 改配置后重启生效；用户 token 的建/签发/吊销/禁用/启用**即时生效**（无重启）。`reset-token` = 吊销该用户**全部** token 并发一枚新（多 token 下「重置 = 吊销全部」的语义保持成立）。
- **多 token 语义**：user_tokens 一 token 一行、各带 label（login 标签 / `migrated` / `reset` / `created`，钳 128 字符）——一人多机各 login 各持一枚互不踢；单枚吊销按行 id 定向、幂等 204；删用户先级联清 user_tokens 再删 users 行（手工三语句序，双后端同形）。
- **TTL 按 login 可选**：`POST /api/auth/login` body 键 `expires_in_secs` / CLI `lingtai login --ttl-secs` 可为单次登录指定 TTL，服务端钳 60 秒..365 天，缺省 = 永久（零漂移；JIT 建号首枚同样尊重）。TTL 落 `user_tokens.expires_at`，认证时强制；reset-token 恒发永久 token。
- **传输面加固**：`[server] cookie_secure = true` 给登录 cookie 追加 `Secure`（HTTPS 反代部署；键见 [docs/configuration.zh-CN.md](configuration.zh-CN.md) §1）。无鉴权 + 非 loopback bind 时启动警一行（缺省 `0.0.0.0:8420` 即命中——「内网信任期」定位显性化；已鉴权形态恒不警）。nginx access log 不落 `?token=` 的配方见 [docs/deployment.zh-CN.md](deployment.zh-CN.md) §5。

### 4.2 login 管道（一处实现，三面共用）

REST `POST /api/auth/login` / Web UI `/login` 表单 / CLI `lingtai login` 经 REST 共用一条管道（流转由上图承载；文字只留语义与边界）：

- 鉴权中间件对这几个登录端点**免鉴权放行**，放行位以 `[auth.ldap]` 已配置为前提——登录前本无 token 可呈递。未配置时 `POST /api/auth/login` 直接 404，`POST /login` 的分岔见下面 UI 面一条；无鉴权态 `/login` 整个不挂载。
- 错误阶梯：未配置 `[auth.ldap]` → 404（能力不暴露——零漂移）；body 缺字段 422；username 白名单/保留名 400（先于 LDAP 外呼）；凭据错 401；上游不可达/超时 503（上游错如实）；禁用号 403（拒登不自动恢复）。
- 通过 → JIT 建号（审计 `user.created`）或继续；token 32 字节 hex、sha256 入 user_tokens，审计 `user.ldap_login` + `user.token_issued`。
- 配置了 `[auth.ldap]` 时 GET `/login` 渲染用户名+密码表单（零 JS；成功 Set-Cookie + 302 `/`）；未配置时该页为既有提示页，POST 按呈递分岔——无凭证落既有 401、带有效凭证穿到 handler 404；既有 `?token=` 换 cookie 流不变（两条 UI 登录路径并存）。
- CLI `lingtai login [--label]` 隐藏读密码（或 `LINGTAI_PASSWORD` env），token 写 `[client] auth_token`，stdout 只打尾 4 位。
- 密码处理（LDAP 面）：不进日志、不进 argv、不进审计 payload 与错误体（503 通用文案）。每登录新建一条 LDAP 连接用后即弃（无池化），超时缺省 5s。**失败登录审计姿态（M101 修订）**：REST 面对携带 token 的请求答 401 现在落 `user.login_failed` 事件——每 token 指纹每 5 分钟窗至多一条（payload `{reason:"invalid_token", count, token_fingerprint}`——sha256 前缀，绝不含 token 本体；重复计入 `count`）；密码表单流的错凭据应答维持不落事件（其可观测性仍在 LDAP 服务器日志——记录边界收窄至程序化面）。

### 4.3 用户管理面

- `/api/users` 九个 method 端点（list/create/reset-token/disable/enable/delete/PATCH is_admin/tokens 列表/单枚吊销）+ UI `/users` 页，仅超管。
- 建/重置/login 的 token 一次性返回或经 cookie 下发（明文不落库/日志/事件）。
- 最后超管行 disable/delete 单语句条件拒绝（409，enable 例外恒放行；PATCH 把含自己在内的最后超管降级 → 409，同款单语句锁）。
- 十一类 `user.*` 审计事件——created/token_reset/disabled/enabled/deleted/role_changed/token_revoked 携目标 username（role_changed 附 is_admin、token_revoked 附行 id）；登录对 ldap_login/token_issued 携 username + 机器 label（绝不含密码），token_issued 在登录带 TTL 时另携 `expires_in_secs`（钳后生效值；永久 token 不带该键）。M101 加两类：`user.profile_updated`（自助 `/api/me` PATCH 与超管面共用同 kind——`actor` 字段区分操作方；payload 镜像请求）与 `user.login_failed`（节流的认证失败审计，姿态见上）。

### 4.4 /mcp 直连与工具层身份钳制

历史上的超管专用直连门已退役，改由两道机制守住边界：工具层身份贯穿（auth_mw 注入 MemIdentity、经 rmcp extensions 提取到工具）+ **scope/owner/行级三级钳制**：

- 非超管 scope 恒 `personal:<sub>`（显式越界工具错 invalid_params「身份钳制」——不静默改写）、session_capture owner 强制会话 sub、按 id 直取类工具行级门封跨库直取。
- 普通用户凭证（JWT/静态 token/cookie）直连**被钳制可用**——旧「以超管身份绕过 ACL」的洞改由工具层封堵；超管直连自由；无鉴权全开（零漂移）。
- 普通用户 Agent 仍可走 local 网关（8421，持该用户 token 的 REST 身份——team/project 共享库读写的完整形态）或 REST。
- 身份感知的自查门：`memory_edit`/`memory_deprecate`/`memory_feedback` 身后的配置 owner 自查门，对非超管按会话身份判定——本人库的提案/反馈可用，`[dream] default_user`（缺省 "default"）与账号不一致时不再阻断；超管/无身份会话仍按配置 owner（现状）。
- 事件 actor 联动：非超管直连会话的提案/反馈/capture 事件 actor = 会话用户名，与 REST 面的 `human:<user>` 记法一致；无身份/网关会话保持 "agent" 现状。
- 递延：MCP 面 team/project 精细 ACL。

### 4.5 OAuth 授权层

OAuth **不是第五登录形态**——是叠在既有形态之上的授权层（浏览器流骑在登录会话上；签发的 JWT 是第五凭证通道）。

- `[auth.oauth]` 在场启用内置轻量 AS：授权码 + **PKCE S256**（plain 拒）、public client 动态注册（dream_state kv `oauth:client:{id}` 持久——无新表）、零 JS 同意页复用 /login 会话。LDAP 表单形态是浏览器流的完整支持面；bootstrap-token-only 形态无表单，OAuth 浏览器流断链为已知递延边界。
- `POST /oauth/token` 签发 **JWT HS256、缺省 60min**（`token_ttl_secs`；<60 启动报错），`super` claim 跟随授权者身份级别。`Bearer <JWT>` 是**第五凭证通道**，注入 AuthContext（is_super 来自 super claim，REST 完整 ACL）。refresh token 是 token 端点的第二 grant 分支（见 [docs/deployment.zh-CN.md](deployment.zh-CN.md)）。
- 直连语义：普通用户 JWT 直连被钳制可用（见 §4.4），超管 JWT 直连自由（「消除 MCP 客户端长期 token 分发面」的收益保持）。
- 启用前提：`[server] auth_token` 在场（鉴权关闭 + 该段在场启动报错）；整段缺席 = 全部 OAuth 面 404 / JWT 通道不激活（零漂移）；`issuer` 从 Host 头推导（反代须透传 Host）。
- 无凭证 /mcp 401 带 `WWW-Authenticate` resource_metadata 发现锚。scope 细粒度钳制仍递延。

线上流程一句话（由上方门链图承载）：无凭证 `GET /mcp` 答 401 附 resource_metadata 锚 → `/.well-known/oauth-protected-resource` 指向本服务 AS → `/.well-known/oauth-authorization-server` 发布元数据 → `POST /oauth/register`（首次）持久 client_id → 浏览器 `GET /oauth/authorize` 往返（登录 + 同意页）换 code → `POST /oauth/token`（code+verifier）签发 JWT → `GET /mcp` 带上 `Bearer <JWT>` 建立 MCP 会话。

### 4.6 scope 命名空间

- `personal:<user>`：**私有默认**——仅本人（及超管）可见可写；显式 ACL 行可开放。
- `team:<name>`：**认证读者默认**——任何已认证用户可读；写需 writer/admin。
- 其它（`project:<x>` 等）：同 team 语义。
- 超管（users 表 `is_admin` 行 / bootstrap auth_token 的 "default"）旁路一切 scope ACL。

**第三段项目子 scope。**

- 形态：`team:<组>:<项目>` / `personal:<owner>:<项目>`——`validate` 的 split_once 天然放行（零机制改动）；检索面用尾星前缀语法按段过滤子树（`?scope=personal:alice*`）。
- 产侧打标：encode prompt 判（可选 `project` 字段，slug 形态，判断不出省略不虚构）+ upgrade 继承簇成员第三段（多成员取字典序最小）。
- 消费侧：generate agents-md 按 project 分组小节。
- **可见性/权限判主归首段 owner**（`personal:bob2` 非子 scope——冒号定界），SQL 谓词与内存版判定一致。
- **ACL 精确匹配规则**：ACL 行不继承子树——持 `personal:alice` base 行者对 `personal:alice:lingtai` 子树仍不可见（scope_acl 精确等值命中，fail-closed）；分享子树是显式 `set_acl(personal:xxx:proj)` 动作（自动继承会把授权静默扩散到未来所有 project 子树）。

**共享根档位（scope_meta）。**

- 共享 scope 的两段根（`team:<name>` / `project:<slug>`）持开放度档位 `private | internal`，**缺行 = internal 缺省**（= 现状零漂移）。
- 档位收紧「非成员已认证用户」的读兜底——private 根子树对非成员不可见，internal 根照旧认证 reader 默认。
- **三段子跟随根**：`team:<组>:<项目>` 子 scope 不持独立档位，可见性判主 = 所属两段根的档位。
- **成员子树继承**（team_members）：成员行 `(team:<name>, user, role)` 使该根子树对成员可见——**显式行 > 成员行 > 档位**：private 根上的成员与显式 ACL 行照常可见（有意授权保留开缝）。
- **personal:* 拒设档位**（写入面 400）——personal 私有语义独立，不入档位面。
- 根名走 username 同款白名单 `^[a-z0-9][a-z0-9_-]{0,31}$`（无冒号 = 保证两段根；`_` 合法——其规避的 LIKE 陷阱见 §4.7）。

### 4.7 行级过滤谓词（跨库读取的统一门禁）

列表路径的可见性在 SQL 层经 **`v_scope_visible` 数据库视图**注入（批 3；两引擎建视图并自愈，通道语义同款）。视图枚举「视角用户 `owner` 可见 `scope` 行」对的全集；查询侧子句 = `scope IN (SELECT scope FROM v_scope_visible v WHERE v.owner = :u OR v.owner IS NULL)`——单绑定参数 `u`（旧第二参数 p=`personal:<me>` 由视图通道①的冒号截断导出；NULL 哨兵行 = 档位通道的 owner 无关可见）。两引擎的视图都不可参数化——owner 参数因此留在查询侧。下方内联 SQL 是**语义参照**——`v_scope_visible_view_matches_inline_template` dual_tests 等价锁在同库同数据上证明视图 ≡ 模板（防漂移）。子树匹配走 **substr 字节序等值**而非 LIKE：`_` 是 LIKE 的单字符通配符，又在白名单中合法（如 `a_b`），`LIKE 'team:foo_bar:%'` 会过匹配 `team:fooXbar` 子树；substr 等值逐字节比较，通配符语义不适用：

```sql
(scope = :personal_me                                            -- ① personal 精确/子树（三段归首段）
 OR (substr(scope, 1, length(:personal_me)) = :personal_me
     AND substr(scope, length(:personal_me) + 1, 1) = ':')
 OR scope IN (SELECT scope FROM scope_acl WHERE "user" = :me)    -- ② 显式 ACL 行（行 > 档位）
 OR EXISTS (SELECT 1 FROM team_members t WHERE t."user" = :me    -- ③ 成员通道
            AND (scope = t.team
                 OR (substr(scope, 1, length(t.team)) = t.team
                     AND substr(scope, length(t.team) + 1, 1) = ':')))
 OR (substr(scope, 1, 9) <> 'personal:'                          -- ④ 非 personal 兜底
     AND NOT EXISTS (SELECT 1 FROM scope_meta m                  --    private 收紧
                     WHERE m.visibility = 'private'
                       AND (memories.scope = m.scope
                            OR (substr(memories.scope, 1, length(m.scope)) = m.scope
                                AND substr(memories.scope, length(m.scope) + 1, 1) = ':')))))
```

要点：

- 超管跳过；无鉴权模式跳过（= 现状全可见）。
- 四通道判定树按 SQL 注释序：personal 首段 → 显式 ACL 行（**行 > 档位**）→ 成员根 ∪ 冒号子树 → 非 personal 兜底（private 根集合不可见，internal = 现状）。视图把同样四通道物化为行（档位通道为 NULL 哨兵 owner 行）；list 的 WHERE 构造本身单源在方言 IR（`build_memories_where`，§2.1 L0）。
- 隔离表达为**不可见（空集）而非 403**（403 只在写 face 与管理面）。
- hybrid 检索两路（BM25/knn）over-fetch 后在融合前用同语义内存谓词过滤（`ScopeView::is_visible` 与 SQL 版同构判定；视图/内存两表达 × sqlite/pg 两后端参数化测试锁定四路等价）。

**scope 前缀语法。** `?scope=team:eng*` 尾星 = 前缀递归（命中 `team:eng`、`team:engops`...）；无尾星 = 精确等值。空星/纯星 → 400。REST 列表/检索、MCP `memory_search` 的 scope 参数同语法（值内语法，不动 wire）。

### 4.8 ACL 与管理面

`/api/acl`（GET 列表 / PUT·DELETE `/api/acl/{scope}`）**仅超管**。UI `/acl` 页同权。

成员/档位管理面（全部 additive、全部超管，权限规则与 /api/acl、/api/users 一致；无鉴权信任态与既有管理面一样放行）：

| 端点 | 语义 |
|---|---|
| `GET /api/teams` | 团队根聚合（distinct：team_members 根 ∪ scope_meta 的 team: 根，升序），行 `{team, members, visibility}`（缺行 = internal） |
| `GET /api/teams/{team}/members` | 成员列表（`(team, user)` 升序直传） |
| `PUT /api/teams/{team}/members/{user}` body `{role}` | UPSERT 成员（首个成员隐式建团；200 回读行 DTO；写侧统一白名单校验：team 根名与 user 名走 username 白名单） |
| `DELETE /api/teams/{team}/members/{user}` | 删行（幂等 204） |
| `GET /api/scope-meta` | 全量档位行（scope 升序直传） |
| `PUT /api/scope-meta/{scope}` body `{visibility}` | 设档（200 回 `{scope, visibility}`；天花板校验见下，违例 409） |
| `DELETE /api/scope-meta/{scope}` | 删行 = 回缺省 internal（幂等 204；project 侧视同调档 internal 校验） |
| `PUT /api/project-team/{project}`（既有挂点） | 挂/改映射（天花板校验点 3） |

- **权限门**：两个 403 face——`"teams"`（成员面）/ `"scope-meta"`（档位面），`management_denied` 底座复用，403 形状同源（`{"error":"forbidden for scope <face> as admin"}`）。
- **UI（零 JS）**：`/teams` 页——成员名册 + 档位设置表单 + 天花板 409 明细展示；三个 form 写路径与 REST 同套校验，不存在绕过面，303 PRG。
- **审计事件族**：`team.member_added` / `team.member_removed` / `team.member_role_changed` / `scope_meta.visibility_changed`（payload 最小化：target team/user/visibility；失败仅 warn 不阻断主操作）；project_team 事件沿用 `project.team.set`。`/api/stats` 冻结五键零触碰（新 kind 只经 events/events_tail 回放）。

**天花板四个校验点（GitLab 式单调）。**

不变式 = 经 project_team 映射的 project 档位 **≤** 所属 team 档位（开放度偏序 internal > private）。**两侧写入都校验**，违规 **409** + 响应体列违例明细，**不级联、不静默改写**：

| # | 写入点 | 校验 |
|---|---|---|
| 1 | `PUT /api/scope-meta/project:x` 调档 | 查映射 team，目标档位比 team 更开放 → 409（点名映射） |
| 2 | `PUT /api/scope-meta/team:eng` 收紧 private | 反查映射到该 team 的 project，存在更开放（internal）行 → 409（列须先收紧清单） |
| 3 | `PUT /api/project-team/{project}` 挂新映射 | 目标 team private 且该 project 档位更开放 → 409 |
| 4 | `DELETE /api/scope-meta/project:x`（回缺省 internal） | **视同调档 internal 校验**——删除使库面回落缺省，同为可能破坏不变式的写入点（team 侧删除免——回落 internal 恒不违例） |

409 形状：`{"error": "ceiling violation: project visibility must not exceed mapped team (spec §4)", "violations": [{"project": "<slug>", "team": "team:<name>"}, ...]}`。

边界：无映射 project 无天花板自由设档；personal:* 拒设（400）；显式 ACL 行 > 档位；promote 链上 internal → private 是收紧方向恒合法（倒挂态从根上不可出现）。

## 5. 写入与生效（怎么进·路）

三条入口路径决定一切如何生效，由下图承载：**人/agent 面恒落 pending**（REST save、MCP `memory_add`——达 active 唯经人工批准）；**dream 管道自动批准直 active**（§7.3）；**agent 改既有记忆走提案门**（§8.2——人批准前目标行零改动）。三条路之下的安全网是可回滚的版本链 + 可回放的 events 审计。

![写入三径与落点](images/write-paths.zh-CN.svg)

### 5.1 写入面全景（谁能写、落什么状态）

| 入口 | 落点 |
|---|---|
| REST `POST /api/memories`（save） | 恒 **pending**（审核契约）；`[governance] extract_on_add` 开启时（M102），达标长正文先拆为 N 条原子事实逐条落 pending——原文行不落库（响应首行 + additive `extracted_ids` 代表该批；失败/<2 条回退原文单条） |
| MCP `memory_add`（直连 / 网关） | 恒 **pending**（direct.rs 硬编码；M102 抽取同上行 REST 面——`DirectBackend::add` 单点两面共用） |
| dream encode/upgrade/profile/audit 产出 | **直接 active**（自动批准政策——四管道零人工生效 + `memories.approved` 事件；merge 等价即并归档早入者） |
| dream entity pass | 产 **entities/entity_relations/entity_aliases 三表行**（非记忆写入；判同级另落别名行，source=`dream.entity`；实体面不滤记忆状态——关系是抽取面底账事实，archived/conflict 溯源记忆由消费方自行裁量） |
| on-write audit 钩子（encode 内） | supersede → 新条 active + 旧条归档；new_suspect → conflict 进 /review |
| REST `POST /api/memories/upsert-by-source` **新 source 分支** | **唯一可直落 active 的写入面**（watch 同步的 mtime 仲裁语义所需）——统一受 require_approval 门禁管理（见下） |
| 同端点 update 分支 / `PATCH`（编辑既有） | 保持旧状态（编辑走版本链可回滚，不设门） |
| MCP `memory_edit` / `memory_deprecate` + REST edit-proposal / deprecate-proposal | 创建独立 **pending 提案行**（全内容快照；`sources` 携指向目标的 `lt:edit:` / `lt:deprecate:` 指针）——提案 open 期间目标行零改动；提案行不可检索（pending 过滤既有覆盖），与一切 pending 写入同一规则 |
| `POST /{id}/status` / rollback | 人工裁决动作本身 |
| UI 表单 | 全部是编辑/裁决/回滚（无新建表单） |
| `POST /api/capture` / MCP `session_capture` | transcripts/事件（非记忆写入）；同经 Lingtai 门面 `capture_transcript` 单点——三态判定（Unchanged/Growth/Rewrite，纯字节比较）+ Rewrite 且 `[dream] invalidate_on_rewrite`（缺省 true）时旧 source 记忆**软失效**置 conflict（`memories.invalidated` 事件审计，REST/MCP direct 两面行为一致；REST 恒 204、MCP 回 "ok" 不变） |

### 5.2 require_approval 写入门禁

```toml
[governance]
require_approval = ["team:*"]   # scope 前缀列表；缺省空 = 现状直通（零漂移）
```

- 前缀语义与检索尾星一致（`team:*` 命中 `team:eng`）；空串/纯星条目**启动报错**。
- 命中的**新写入**（功能落点 = upsert-by-source 新 source / watch push）落 **pending** 进人工审核——防投毒：团队 scope 的同步写入不再绕过审核。
- **超管同受门**（治理开关不分身份）；对本就恒 pending 的写入面语义冗余。
- watch 命中门禁：push 落 pending，pull 只拉 active → 批准前暂不同步（治理预期行为）。
- 旁路矩阵（13 入口逐一验证）：无旁路、无过度——全库生产代码唯一 `MemoryStatus::Active` 新建点就是被门的 upsert 分支；dream 系统写入不经 REST、不受用户门禁波及，用户也无路径借 dream 绕过。

## 6. 检索（怎么读）

读有一个核心管线加两个派生消费面：§6.1 走混合管线，§6.2 给参数缺省与校准结论，§6.3 是时间过滤；§6.4（L0 滚动摘要）与 §6.5（generate 生成物）是 Agent 客户端真正消费的读面；§6.6 讲 transcript 检索通道（M91）——原始会话层自有的混合检索，缺省关。

![混合检索管线](images/retrieval-pipeline.zh-CN.svg)

### 6.1 流水线（`Lingtai::hybrid_search`）

```
query ──┬─> BM25 分路（单一接线点 Lingtai::bm25_channel）──候选 ids─┐
        │   （可选：LLM 查询改写，[search] query_rewrite 缺省关； │
        │    query_rewrite_roads="both" 时改写产物同喂向量路；    │
        │    双产物协议：次行 TIME: 时间档，fail-open，显式优先） │
        │   ├─ bm25_native 后端（pg_search 形态）：tokenize_query │
        │   │    预分词数组 → bm25_search（||| OR + TopK 下推 +   │
        │   │    Rust 侧 (score DESC, id ASC) tiebreak）          │
        │   └─ 其余（sqlite 全链路 / PG tantivy 逃生舱）：        │
        │        本地 tantivy Indexer::search（空格分块查询）     │
        │                                                          ├─ 融合前过滤：行级 ACL 谓词
        └─> 向量 knn（pgvector HNSW <=> SQL 下推              │   + scope（精确/前缀）+ 时间区间
            / sqlite-vec MATCH k 逐候选）──候选───────────┘   （pgvector 侧 WHERE 全下推）
                          ↓
              RRF 融合：score = w_bm25·1/(k+rank_bm25) + w_vec·1/(k+rank_vec)
                （k 缺省 60；路权缺省 1.0/1.0 等权零漂移——0=该路零贡献、
                 负值钳 0、NaN 报错、inf 合法）
                          ↓
              加权：final = rrf × (1 + w_r·exp(-Δdays/τ) + w_c·confidence) × w_type
                Δdays 基于 last_accessed_at（检索命中 touch 刷新）；
                w_type 来自 [search.type_weights]（缺省无子表=全 1 identity）
                          ↓
              （可选）Reranker 精排（format=tei 缺省|cohere）：加权序前
                rerank_top 条送 POST {base}/rerank，响应归位为按 score 降序的
                (输入序号, score)；精排文本缺省 title+\n\n+body（"meta" 时追加
                \n[创建日期] tags: …）
                          ↓
                            截断 limit 返回
```

（不设第三路图检索：基于记忆边的 RRF 图路曾实测判负后废除——读数引于 §7.6；`graph_weight`/`edge_weight_floor`/`rrf_add_road` 与 `graph_rank` 均不存在于现行代码。）

- **BM25 分路（单一接线点）**：`StoreBackend` 增 `bm25_native() -> bool` 与 `bm25_search(query_tokens, filter, cap)`——
  - **None = 无内置通道，门面回落本地 tantivy**（sqlite 恒 false / PG 逃生舱）；**Some = 后端承担**（pg_search 形态）；**Err = 错误通道**，SQL 失败原样上抛 fail-closed，不吞错降级；
  - 查询串先经 `Indexer::tokenize_query` 预分词（与索引侧 jieba-rs 同源）；
  - pg_search 侧预融合过滤（status/scope 尾星/type/created_at/行级 ACL）全部 SQL WHERE 下推；空 token 数组 = 0 命中；
  - pg_search 形态下 tantivy 写入全部跳过，dream 相似检索改道 `Lingtai::bm25_search`。
- **跨后端等价语义（集合级）**：同数据同查询命中 id 集合等价；BM25 分数与排序不要求逐位一致（RRF 只取 rank）。pg_search 形态无高亮，snippet 回落 `excerpt_plain`（正文前 100 字）。
- **over-fetch CAP** = `min(200, max(recall, 3×limit))`（recall = 两路召回槽位，`[search] hybrid_recall` 缺省 30；无过滤分支裸槽位）：
  - scope/时间过滤生效时两路扩窗；过滤在融合前做，截断语义与行级门禁的既定规则一致；
  - **private 根生效**（scope_meta 存在 private 行）时，可见性谓词同样按过滤条件处理，两路（融合路 + 纯 BM25 降级路）窗口按同款倍数/上限加宽补偿——private 覆盖语料占比越小窗口越宽，补到 limit 满为准（与既有 view 触发面恒等并入——行为零新增）。
- **递延**：tantivy 组合下推（请求时布尔过滤推进索引查询，与 pg_search SQL 下推对称，零物化）；触发条件：private 部署占比高到扩窗不够用时立项。
- 降级：无 `[llm.embedding]` → 纯 BM25；无 reranker → 不精排；向量维度须与模型一致（`dims` 缺省 1024）。
- **explain**：`/api/search?explain=1` 每条命中附 `{bm25_rank?, vec_rank?, rrf, recency_boost?, confidence_w, final}`（降级路缺哪路字段就缺失；恒等式测试锁定）。REST-only 可选参数。
- **命中级引用（`SearchHit.sources`）**：core 命中结构体带 `sources` 溯源指针列表（serde 空跳过——空数组不长键，wire additive 零漂移；`explain` 同步 skip-None 对齐）。
  - 两处回填统一在门面检索路完成：融合路自 by_id 候选元数据组装、零额外查询；纯 BM25 降级路截断后按命中 id 批取 `memories_by_ids` ≤limit 行，失败仅 warn 留空——可用性面降级铁则。
  - tantivy / pg_search 引擎轨构造点留空由门面回填（两轨行为等价）；同步契约口与 dream 的 `bm25_search` sources 恒空（无溯源消费面）。
  - REST/MCP 消费面仍回 MemoryDto（`sources` 早已在）——本字段补齐 core 结构体完整性，直接消费 SearchHit 的面免二次 `source_view`/逐 id get（结论级引用形态）。
- **边层现状**：memory_edges、dream link pass、`/api/graph`、AGE/Neo4j 投影是不受影响的共享设施——检索不设图排序路，存储与显式查询面从未受影响。

### 6.2 参数与校准缺省

`[search]` 参数与缺省值：

| 键 | 缺省 | 含义 |
|---|---|---|
| `recency_weight` | `0.1` | 加权公式中的新鲜度权重 w_r |
| `confidence_weight` | `0.0` | 加权公式中的置信度权重 w_c |
| `recency_tau_days` | `30` | 新鲜度衰减常数 τ（天） |
| `rrf_k` | `60` | RRF 融合常数 k |
| `bm25_road_weight` | `1.0` | BM25 路权重 |
| `vec_road_weight` | `1.0` | 向量路权重 |
| `rerank_context` | `"plain"` | 精排文本形态（plain / meta） |
| `rerank_top` | `20` | 送精排的条数 |
| `hybrid_recall` | `30` | 两路召回槽位 recall |
| `query_rewrite` | `false` | LLM 查询改写开关 |
| `query_rewrite_roads` | `"bm25"` | 改写产物作用的路（bm25 / both） |
| `transcript_enabled` | `false` | transcript 检索通道总开关（M91——§6.6；关 = 通道、additive `transcript_hits` 块与四机制整体缺席） |
| `transcript_top_k` | `20` | transcript 通道自有召回/返回窗（0 钳 1；受 200 上限钳制） |
| `transcript_budget_tokens` | `16000` | `transcript_hits` token 预算——snippet chars/4 逐段累计，超预算尾裁 |
| `adjacent_w` | `0` | 邻段扩展窗（±w 邻段随附不占 top_k 名额；0 = 关） |
| `[search.type_weights]` | 无子表 | 类型权重 w_type（无子表 = 全 1 恒等） |

校准结论（synth-zh-100 / seed 42 实测 + LOCOMO 公共基准实验，README 调优指南有全表）：

- 权重全关（0/0）是 eval 全局最优，但缺省 recency 加权属冻结缺省行为 → 取缺省兼容域内最优 **0.1/0**。
- **w_c 是实测有害因子**（0.1 即压词法 recall@5 至 ~0.84）；k×权重存在交互（k=600 + 0.2/0.2 时 R@5 塌到 ~0.41）。改参数用 eval 同 seed A/B（`LINGTAI_EVAL_EXTRA_TOML` 注入）。
- LOCOMO 公共基准实证：hybrid_recall 30→100 双臂负收益（缺省 30 获实证背书）；rerank_top 20→50 零差异；MMR 选择段经 C1 真实语料消融全 λ 判负移除（2026-12-02，testing.zh-CN.md §C1）。

### 6.3 时间过滤

- `GET /api/memories` 与 `GET /api/search` 可选 `since` / `until`：RFC3339 **必须带时区**，非法/无时区 → 400；**闭区间**；作用列 **created_at**（记忆形成时间——modified_at 受审核/touch 干扰，非业务时间）。
- 时区归一：入参归一到 UTC 定宽串再参数化绑定（全程参数化，无注入面）；+08:00 与 Z 同时刻同结果（双后端实测）。
- 亚 µs 边缘：PG timestamptz 编码截断到 µs，SQLite ns 字典序精确 → since 侧 PG 绑定层**向上取整到下一 µs**，两后端、两路（knn/BM25）同判（代价是亚 µs 滑窗内行被一致排除，契约文档注明）。
- MCP `memory_search` **不加**时间参数（wire 冻结，与 explain 一样仅限 REST）。

### 6.4 L0 会话摘要层

未经审核的**最近会话滚动摘要**——generate 输出的最底层上下文（与审核层明确区分）：

- `GET /api/l0`（已认证全局门，reader+；`[gen] l0=false` → 404）：返回 `{summary, sessions, generated_at, cached}`。
- 输入：**按 owner 过滤**——窗口按请求者身份取**本人**最近 `l0_sessions=8` 个会话（owner = token 用户名；未鉴权/无鉴权模式恒 `"default"`；与 `[dream] default_user` 配置无关——L0 是底账视图不是记忆库视图），(owner, machine, session_id) 去重、at 降序。他人行不进窗口不占名额；本人零行返回空摘要形态。
- 管道：输入 redact → 中文 system prompt（常量）→ LLM ≤ `l0_lines=15` 行 → 产出再 redact + 行数钳制。
- 缓存（gen_cache 表）：指纹 = 所选 N 行 (id,content) 的 FNV-1a 哈希 + N（同会话重捕获变指纹触发重算；at 不参与——免疫时钟扰动）；命中直接回放不触 LLM。
- LLM 失败端点**如实 503**（chat 未配置/上游错/空产出三路）；generate 侧降级省段不阻塞。
- cache_key 服务端常量派生（`l0:o=<owner>:s=8:l=15`），query 参数注入全忽略，POST 405。

### 6.5 生成物（`lingtai generate`）

CLI generate 经 REST 拉取生成——一次沉淀多端分发：agents-md 供通用 Agent 客户端、claude-md 供 Claude Code 天然装载的项目指令、cursor-rules 供 Cursor、skill-md 供 Claude Code 及 agentskills.io 兼容生态、finetune-data 供嵌入模型训练。输出缺省：agents-md `./AGENTS.md`；claude-md `./CLAUDE.md`；cursor-rules `./.cursor/rules/`；skill-md `./.claude/skills`；finetune-data `./finetune-data.jsonl`。

- **agents-md**：元信息 + `## 最近会话摘要（L0·未经审核）` 段（L0 可用时）+ 语义/流程记忆清单（拉 `/api/memories?type=semantic|procedural&scope=`）+ **项目共享两节**：
  - `--project <slug>` 拉 `scope=project:<slug>` 的 semantic/procedural 追加项目共享段（缺省 basename $PWD，与 hooks session-end 的 project 列一致）；
  - **`## 发给我的活跃交接单` 段**：拉 `GET /api/handoffs?direction=in&status=pending,accepted` 收件箱，按**注入路由键**过滤——`to_machine` 为 NULL 或 == `--machine` 且 `to_agent` 为 NULL 或 == `--agent` 才注入（NULL = 不限定；`--machine`/`--agent` 缺省 None = 不限定路由，**不做隐式 hostname 探测**——hostname 漂移会破坏路由可复现性）；
  - 每单列 from 工作位标注 / note 四字段摘要 / docs 名单 / 可下钻会话数 / 单据 id。
- **claude-md**（回注）：渲染与 agents-md 逐字节同构（同段结构、同 L0/项目/交接单 best-effort 拉取——段内容字节级相等测试锁定），但文件级写盘为 **marker 段合并**语义：
  - generate 恒收敛恰一段 `<!-- lingtai:memories -->…<!-- /lingtai:memories -->`，段外内容绝不触碰——CLAUDE.md 生态位是人机共写文件，用户手写内容逐字保留；
  - 与 install 的 `~/.claude/CLAUDE.md` 记忆规范段同款收敛算法，marker 刻意不同名——install/generate 互不删对方段；
  - agents-md 保持整文件覆写（其生态位是纯产物文件，往返设计背书）。
- **cursor-rules**：每条 active 记忆一个 `.cursor/rules/` 文件（不含 L0/项目共享/交接单段，连请求都不发）。
- **skill-md**：每条 active **procedural** 记忆一个 skill 目录 `<out>/lingtai-<id>/SKILL.md`（semantic 不入 skill 面——是「是什么」不是「怎么做」）；frontmatter 恰 agentskills.io 开放标准必填两键 `name`（`lingtai-<id>`）/ `description`（标题行截 300 字符，YAML 引号转义防注入）。
  - 治理全复用记忆流：只拉 active（审批 = 既有 pending→active 门）、内容修订 = 提案流、版本化 = memory_versions。
  - 先清后建——`lingtai-` 前缀旧目录写前回收，产物恒为当前 active 集快照（重跑 generate 即同步；快照非订阅）；已知边界与 Claude Code 接入形态见 [docs/api.zh-CN.md](api.zh-CN.md) §5 与 [docs/integrations.zh-CN.md](integrations.zh-CN.md) §4.2。
- **finetune-data**（嵌入选型数据管线）：`lingtai generate --target finetune-data` 从 active 记忆导出 FlagEmbedding 格式训练 JSONL（LLM 生成查询经 `LINGTAI_FINETUNE_CHAT_TOML` + 检索挖掘 hard negatives）；训练本体外部——配方见 [recipes/finetune-bge-m3.md](recipes/finetune-bge-m3.md)。
- **零漂移硬断言**：无活跃单时 agents-md 输出逐字节不变；generate 参数缺省时既有行为逐字节不变（冻结兼容门槛）。
- 拉取有 LIST_LIMIT 上限，命中出 stderr 截断警告（不阻塞）。无缓存失效问题：agents-md 实时生成，gen_cache 仅 L0。

### 6.6 transcript 检索通道（M91）

原始会话层升为**一等可检索公民**（Zep episode / Letta conversation 脉络）——与记忆面、实体图谱并列的第三检索面，缺省关（`[search] transcript_enabled = false`，零漂移）：

- **检索单位 = ingest 段**（`-wNNN`，30 分钟/20 条消息窗）。段正文双后端各持混合索引：sqlite（tantivy + sqlite-vec）/ PG（pg_search + pgvector）；写入走 capture 单点（`index_transcript` / `deindex_transcript`——轮换、M83 保留清理、M56 抹除三联动同步；索引是可重建缓存）。`untrusted` 段（R-M91-3）与 docs 键域 `-pNNN`（R-M91-7）默认不进索引。
- **通道内独立融合**：transcript 通道自身 BM25 + 向量两路 RRF（k=60 缺省）；会话键取 `session_id` 原生字段剥 `-wNNN` 后缀，**非指针回溯**。**不与 memory 通道做跨层 RRF**（§7.6 负读数的一般化：第三路污染排序）。
- **包络不融合**：`/api/search` 与 `memory_search` 把 `transcript_hits` 作为独立上下文块排在 `hits` 之后——自带 `transcript_top_k`（缺省 20）与 token 预算（`transcript_budget_tokens`，缺省 16k，超预算尾部裁段、首段保底；裁剪先丢邻段）。存储错丢块 fail-open（M47 graph_hits 先例）。
- **三机制**（AML 消融背书，缺省关/中性）：日期标注（自然日期前缀 + 相对表达标注，确定性规则——`timeannot` 单点）、邻段扩展（`adjacent_w`，±w 邻段随附不占 top_k 名额）、框架标签（`<past_conversation index="k">` 包裹——对消费模型兼有注入防护红利）。消融读数与缺省去留裁定：testing.zh-CN.md §2.1 的 M91 块。第四个 M91 机制——会话级两级重排（`session_weight`）——消融 −0.38pp 判负且业界七产品零采纳，2026-12-02 移除。
- **双层按需机制（R-M91-2）**：服务端瀑布（「提炼层命中不足再查原文层」）否决——充分性判定不可靠（starwingMem 同场景 LLM 充分性判定的 72%/64% 假阴性一手证据），且高置信不完整的 silent miss 恰不触发降级。落地形态 = 服务端**并列返回 + 分层排序 + 独立预算**，叠加 agent 侧**指针下钻**（`memory_search` → `source_view` 走 `lt:t:` 指针族，MemGPT/ReFind 脉络）——两者记为一个互补的双层按需机制。
- 写面：`POST /api/transcripts`（api.md §1.4）是 additive 的 REST 写入口（eval 管线/自举形态）；owner 由身份解析强制，不可客户端声明。

### 6.7 MCP skills 供给面（M95）

procedural 记忆的 skill 分发获得第三消费通道：**经 MCP Skills 扩展（SEP-2640）的 DB 直供**——全部 active procedural 记忆实时投影为 MCP skill，经 `skills/list` / `skills/get` / `resources/list` / `resources/read` 供给，不落任何目录（方法语义见 [docs/api.zh-CN.md](api.zh-CN.md) §3.1；门键 `[mcp] skills_supply`，缺省 true）。同一 `render_skill_md` 单源的三个消费通道：generate `skill-md` 落盘（文件）/ `skill_read` 工具 / **MCP skills 供给面**——三者逐字节同源（hooks 的 `lingtai skills` 注入亦乘同一渲染器）。供给语义：身份钳制走 `supply_scope` 单点（`skill_list` 语义），钳最新 100 条、超 100KB 的 SKILL.md 跳过——皆为固定常量，api.md §3.1。

- **为什么 DB 直供而非 rmcp 的 SkillCatalog**（spec `2026-11-30-lingtai-mcp-2026-07-28-skills.md` §3.1，三条理由）：目录树形态做不到 per-owner 过滤（MemIdentity——所有客户端将共享一份全局快照）；落盘即第二事实源（违背 serve 唯一写入点的架构声明）；目录快照 + 显式 reload 存在 staleness 窗口——DB 直供恒实时（编辑在下一次列表即生效，无 reload 步骤）。
- **事件订阅通道**（M95-T3 对 M94 `subscriptions/listen` 基建的收割）：listen 循环游标轮询 `list_events_since`（1s 一跳——webhook 外发面与 `GET /api/events` 消费的同一原语），把四类 supply-relevant 事件 kind——`memories.approved` / `memories.invalidated` / `memory.edit_applied` / `memory.deprecate_applied`（dream 管道、rewrite 联动与 M51 提案 apply）——映射为通知：列表形态变化推 `notifications/resources/list_changed`（按批去重、边沿触发），对某 skill URI 订阅的客户端（`resourceSubscriptions` opt-in）推 per-URI `notifications/resources/updated`（事件 payload 的记忆 id——`memory_id` ∪ `target_id` ∪ `memory_ids[]`——映射回 `skill://lingtai-<id>/SKILL.md`）。通知加订阅者自身供给面可见性门（终审修复 R-M95-F-2：listen 起手走 supply-scope 身份链、提取面限四 kind、事件提取 id 须与订阅者 `supply_skills` 面相交才出帧；accepted 既无承诺位又无 per-URI 订阅时短路只等取消）。advisory 语义——无投递保证；漏推以重列 / 重订阅自愈（与 webhook 面的重试机件有意分径）。游标轮询实现即 O-4 裁定的记档。

## 7. 提炼与演化（怎么长）

dream（`lingtai-dream`）把原始会话离线加工成分层记忆：十一 pass 顺序执行（10 个 pass 函数 + encode 内挂的审计钩子），产出全部自动批准，安全网是可回滚的版本链与可回放的 events 审计。§7.1 讲调度与轮身份，§7.2 讲 LLM 路由，§7.3 讲批准政策，§7.4 逐条讲 pass，§7.5–§7.7 是实体图谱价值、实证读数与 stats/关停开关；§7.8 收生命周期边界——transcripts 保留、记忆 TTL、不可信隔离与到期触发。

![dream 十一级 pass 流程](images/dream-passes.zh-CN.svg)

### 7.1 调度与轮身份

- 调度（`dream_sched`，`[dream] schedule_secs = 3600` 缺省）同轮顺序：encode → audit → upgrade → merge → profile → decay → feedback → link → entity → promote（10 个 pass 函数 + **cross_check**：encode 内挂 on-write 钩子，非独立 pass 位）。serve 侧调度器迭代 `lingtai_dream::PASS_ORDER` 分派（批 12 起表驱动——执行序恰一个真消费单点）。
- 无 `[llm.chat]` 时 LLM 级自动跳过（启动单次 warn 不刷屏）；decay 纯规则照常；link 无 chat 时降级为规则边继续运行（需 embedder）。
- **redact 默认开**（`[dream] redact = true`）：LLM 输入侧 + 产出 body 双重过滤；false = 直通——link 对 LLM 输入恒脱敏不受此开关（保守偏差）；promote 判定输入过本开关（先脱敏后截断 120/480 chars）。替换标记**自解释化**（`[REDACTED:<类>（此处原为敏感信息，已由系统脱敏移除）]`，`redacted_marker` 单点模板），encode 侧配套 system 面增补段 + user 消息条件说明——三件套防 encode 模型对脱敏段整段放弃（M106c；实验矩阵与读数见 testing.md §1.6）。
- **轮身份（`run_id`）**：scheduler 轮首生成小写 ULID 并 set 为门面 run 上下文——
  - 整轮各 pass 经 `Lingtai::append_event` 写入的事件（dream.* 报告 + pass 内 conflicts.opened / memories.approved）自动附同一 additive `run_id` payload 键——一轮 = 一 run，轮与轮天然隔离；
  - 轮尾清上下文：调度器轮外事件（REST/MCP 用户面、login/ingest/retention/webhook 调度器、人工裁决）与 CLI 直跑路径不带 run 键，与历史事件逐字节同态；
  - 读面 = `GET /api/dream/runs`（+ `/{id}` 明细）——events 按 run_id 聚合成 run 行（run_id 之前的历史不造伪 run）。

### 7.2 LLM 路由——小/主两列（`[llm.chat_small]`）

`dream_sched` 建双客户端 `DreamChats`，把判别/抽取与生成分级，对齐 Graphiti 的分级做法：判别类 pass 是短裁决调用，便宜模型即可胜任；撰写记忆正文的 pass 保主模型质量。恒等式：**small 与 main 同 Some 同 None**——缺省或配置无效（单次 warn）时 small 回落主客户端同一 Arc 实例（零漂移：不配置与现状逐字节一致）；无 `[llm.chat]` 时双 None = 无 dream。

| pass | 客户端 |
|---|---|
| encode——总结正文 | 主 `[llm.chat]` |
| encode → **cross_check** 钩子（on-write 矛盾对账） | 小 `[llm.chat_small]` |
| audit（抽查对账） | 小 |
| upgrade（语义蒸馏） | 主 |
| merge（等价裁决） | 小 |
| profile（画像归纳） | 主 |
| decay | 无 LLM（纯规则） |
| link——LLM 确认段（无 chat → 规则边） | 小 |
| entity（三元组抽取 + 消歧） | 小 |
| promote（L1/L2 资格判别） | 小 |

调度启动 info 日志带 additive `chat_small` 字段（是否显式配置）；`[llm.chat]` 的检索侧消费面（查询改写、L0）不受本分线影响。

### 7.3 自动批准政策

四管道产出**零人工直接生效**：

- encode/upgrade/profile 产新条直接 active + 逐条 `memories.approved` 审计事件（payload 带 pipeline / `auto:` 前缀 reason；`/review` 页「自动批准（dream）」段回放最近 20 条）；
- merge 等价即并（早入者软删归档、不产新批准）；audit 三分支仲裁；
- 人工质控收窄至 DELETE 类（decay 硬提议）、unverifiable 兜底与反馈隔离行（feedback pass 的 trigger=feedback 矛盾行）；`/review` 队列 = decay 硬提议 + unverifiable + 反馈隔离 + 存量未裁行。**M101 增全自动选单**：`[governance] auto_invalidate = true` 把两类 DELETE 旗标直通 Archived（落款前缀不变——见 §7.4）。否决回路：恢复此类行回 active 即人工否决（审核页落款 `veto:review`）；抑制按**落款前缀**判定——版本链已有 `decay candidate: ` / `feedback quarantine: ` 条目即「提案过一次」，pass 整条跳过（decay 既有 already_proposed 语义，M101 延伸至 feedback pass），故恢复行虽带原信号计数回到 active 扫描池，否决仍然持久生效；否决计数与分源分列在 stats `invalidation` 持续可观测；
- confidence 降为遥测字段；REST save / MCP memory_add 恒 pending 不动。

### 7.4 pass 目录

先概要后逐 pass 详解。全部水位/memo 落 dream_state KV 表（§3.1）；执行序单点 = `lingtai_dream::PASS_ORDER`（批 12 起双重互锁：dream 侧镜像测试 + serve 侧分派锁测试）。

| pass | 一行职责 | 幂等手段 |
|---|---|---|
| encode（+ cross_check 钩子） | transcripts → active episodic，逐 owner | `enc:o:` 游标 + 内容寻址哈希 |
| audit | 随机抽查对照底账 | 无（独立抽样） |
| upgrade | episodic → semantic 蒸馏 | `lt:e:` 指针 + `ug:` memo |
| merge | 等价对归并 | `nm:`/`mj:` memo + generation 水位 |
| profile | 逐 owner（∪ team）画像归纳 | `pf:o:` 水位 |
| decay | confidence 软衰减 + 硬提议（`[governance] auto_invalidate` → 直通 Archived；缺省 conflict 人审） | `decay_cursor` + already-proposed 链扫描 |
| feedback | 检索负反馈隔离：窗口内 distinct-actor 的 rejected 达阈 → 置 conflict 入人审队列（auto_invalidate → 直通 Archived、不开 conflicts 行；检索即隐；resolve dismiss 即恢复；链上落款签署的否决持久生效） | `feedback_cursor` + 状态过滤（conflict 行退出 Active 集）+ already-proposed 链扫描 |
| link | memory↔memory 连边 | `lk:o:` 水位 + 无向量屏障 |
| entity | 三元组抽取 + 三级判同 | `ent:o:` 水位 + `ea:` memo |
| promote | L1 personal→project + L2 project→team | `pv:`/`gv:` memo + 三路防重 |

十一 pass 的可调参数与缺省值（关停开关见 §7.7）：

| 参数 | 缺省 | 作用 |
|---|---|---|
| `[dream] schedule_secs` | `3600` | 调度周期（秒） |
| `[dream] redact` | `true` | LLM 输入与产出双重脱敏 |
| `[dream] audit_on_write` | `true` | encode 内挂审计钩子开关 |
| `[dream] audit_sample` | `20` | audit 每轮抽样条数 |
| `[dream] decay_soft_days` | `90` | 软衰减的未访问天数阈值 |
| `[dream] decay_hard_days` | `180` | 硬提议的未访问天数阈值 |
| `[dream.link] top_n` | `8` | knn 规则候选邻居数 |
| `[dream.link] sim_floor` | `0.35` | 规则边余弦下限 |
| `[dream] promote_scan` | `500` | 晋升扫描窗口 |
| `[dream] promote_confidence_floor` | `0.7` | L1 晋升置信下限 |
| `[dream] generalize_confidence_floor` | `0.8` | L2 泛化置信下限（比 L1 严） |
| `[dream] promote_dedup_sim` | `0.6` | 目标库去重相似度阈值 |
| `[dream.feedback] rejected_floor` | `0`（关） | 反馈隔离主开关：窗口内 distinct-actor rejected 计数阈 |
| `[dream.feedback] actors_floor` | `2` | 防围剿 distinct-actor 下限 |
| `[dream.feedback] window_days` | `7` | 信号新鲜度窗（天） |
| `[dream.entity_graph] enabled` | `false` | 实体图谱 pass 总开关 |

**encode**——入口 pass。

- **逐 owner**：owners = transcripts DISTINCT owner（字典序确定性），各 owner 的 transcripts → LLM 编码为 **active episodic** 记忆（自动批准）。
- scope 经 `scope_of_owner` 映射：owner=="default" → `personal:<default_user>`，具名 → `personal:<owner>`。
- **产侧项目打标**：prompt 判可选 `project`（slug），合法 → 三段子 scope `personal:<owner>:<project>`，无/非法 → base 两段零漂移；判重命中面 = base 精确 ∪ `base:` 子树。
- 输入超长按字符截断 24k。
- 候选门 SQL 下推排除 `untrusted = 1` 行（防污染隔离见 §7.8）。
- 幂等：逐 owner 游标 `enc:o:<owner>`（本窗零本人行时推到窗尾——防饥饿）；判重**内容寻址化**：
  - source = `lt:t:<machine>:<session_id>:<hash16>`（FNV-1a 64），`enc:o:<owner>:t:<machine>:<session_id>` 记该会话最近已编码的哈希——同会话重捕获同内容（Unchanged）时整条 NOOP、零 LLM 调用；
  - 同哈希跳过，另有 `memories_by_source` 双保险；
  - 哈希水位只在编码成功（含空产出）时推进。
- **M96 prospective 增补段**：system prompt 恒追加 prospective 增补段（`ENCODE_PROSPECTIVE_ADDENDUM` 独立常量——基础 prompt 逐字节不动）+ 动态今日锚行 `今天是 YYYY-MM-DD（周X）。`（**末位**——锚是 prompt 末行、紧邻 user 位；稳定前缀 + 逐日变化的末行对前缀缓存友好），会话中表达的将来要做的事（约定/计划/待办）产为携带 `trigger_at` 的记忆行（RFC3339、归一；产物直 active 进扫描面）。**fail-open**：相对时间无法可靠换算绝对值时丢弃字段、保留行，计 `trigger_dropped`（报告/事件/日志三面可见，不静默——宁可漏提醒不可错日期）。已知边界（UTC 纪律）：今日锚取 **UTC**（全系统时间规则——`trigger_at` 恒 UTC Z 存储、无 per-user 时区）；UTC+8 用户本地 00:00–08:00 时段的 encode 轮锚到前一自然日，「明天」类约定可能偏移一天——产物是格式合法但偏移的 RFC3339，fail-open（只拦不可解析形态）拦不住。

**cross_check（on-write 审计钩子，encode 内）。**

- encode 每条新记忆入库后同 scope 近邻 + LLM 矛盾裁决：supersede → 新代旧（新条 active + 旧条归档）/ new_suspect → conflict 进 /review；失败跳过不阻断 encode 主路。
- **同槽取代教义（M105）**：supersede 判定面双约束——prompt 同槽教义（同主体**同槽位**旧值被新值替换才算；同主体异槽 coexist）+ 代码级**时间倒挂硬守卫**（新旧 `event_date` 双在场且旧晚于新 → 降级 new_suspect 人审；单方向硬拦——缺失/正序放行，StaleBench earlier-year 过滤的产品化等价）。`event_date` = sources 首个 `lt:t:` 指针回溯 transcript 行 `at` 的日期面（无指针/反解不出/Missing/读失败 → null 不回落行时间），骑既有 payload（`new_memory.event_date` + `neighbors[].event_date`）零增量 LLM 成本。
- 无水位；`[dream] audit_on_write` 缺省开。

**audit**——抽查对账。

- 每轮随机抽查 `audit_sample=20` 条 active episodic 对照底账纠错（hallucination 防线——自动批准后唯一主动质控面）。
- 两代指针分径：旧格式按行 id 回表；新格式走**哈希门控**——
  - owner 从记忆 scope 反解，取该 owner 会话最新行，行内容哈希 == 指针 hash16（原文逐字节在场）才对照；
  - 不等或查无行时优雅跳过，计 `skipped_no_transcript`（防伪矛盾）；非 personal scope 的新格式指针计 `skipped_non_personal`。
- **三分支仲裁**：contradictory+correction → 新代旧；contradictory 无 correction → 作废旧条（不产新条）；coexist → 双 active 不动；unverifiable → conflict 兜底进 /review。`conflicts` 计数拆 `superseded`/`coexist`/`unverifiable` 三键。
- **contradictory 置信门槛**（M101 A5-2）：设 `[governance] audit_auto_confidence = θ` 时，LLM 裁决 contradictory 但 `confidence` 缺失或 `< θ` → 降级走 unverifiable 路径进人审、不自动 apply——安全阀优先于自动归档（缺字段容错 = 降级人审，保守方向）；未设 = 裁决按面值采信，逐字节零漂移。verdict 解析携带 additive `confidence` 键。
- 无水位：每轮 `random_active_episodic`（`ORDER BY RANDOM()`）独立抽样（状态改变后自然退出抽样池）。

**upgrade**——episodic → semantic 蒸馏。

- LLM 判可泛化 → semantic 提议直接 active（**提议 scope 继承簇成员 project 段**——多成员不一致取字典序最小）+ `lt:e:<源id>` 指针入 sources + **同轮对账归档**原 episodic（`upgraded to <id>` 落款；type-guard：仅 episodic 被归档）。
- 幂等：`lt:e:` 指针；对账扫描只认 semantic 型 + lt:e: 前缀（`lt:profile:` 不入扫描）；`ug:` false 簇记忆化（成员集不变 10 轮不重送）。

**merge**——等价归并。

- 等价对检测 → **等价即并**：早入者版本链快照后归档（软删可回滚不算 DELETE 类）、晚入者保持 active；`dream.merge` 事件 `merged` 计数。
- 幂等：`nm:`/`mj:` memoization + `generation:watermark` 双因素防「修改后复活」；判重锚 = 早入者链 `merge: superseded by` 落款。

**profile**——逐 owner（∪ team）画像。

- owners = transcripts DISTINCT owner ∪ memories personal 持有者 ∪ **team scope 持有者**（`team:` 前缀库取前两段，子 scope 归首段 team）。
- 聚合轮：personal 轮聚合本人库；team 轮聚合 `team:<name>` 主库 ∪ `team:<name>:*` 子树（隐私边界：不含成员 personal 库）的 **user/feedback 型 active** 记忆，排除画像件自身防自引用。
- 产出：LLM 中文归纳 → `lt:profile:<该库用户段>` 单键 upsert 的 **active user 型画像**（自动批准；内容不变 no-op；同 id 版本链可回滚——update 分支不落 approved 事件；逐 owner 一条 `dream.profile` 事件）。
- 幂等：`pf:o:<owner>` 输入水位（max modified_at——状态翻转也推进水位）；team owner 直入 `pf:o:team:<name>` 命名空间；memo 仅在归纳落定后写（失败轮重试）。

**decay**——confidence 衰减。

- 软衰减：`decay_soft_days=90` 天未访问 → confidence ×0.9（地板 0.1）。硬提议：`decay_hard_days=180` 天且 confidence<0.2 → conflict 提议人工裁决（**永不自动归档**——全系统唯一 DELETE 类人审口；`[governance] auto_invalidate = true` 解除该口：硬级直通 Archived 且落款前缀不变，M101 A5-1）。user/feedback 型豁免。
- 抑制：版本链已有 `decay candidate: ` 条目即整条跳过（`already_proposed`——提案过一次不再二提；这正是人工否决得以持久生效的机制）。
- 幂等：`decay_cursor` 水位；事件 payload 附 soft_decayed/hard_proposed 明细列表（各截断 100 + 溢出计数）。

**link**——记忆边生产。

- memory↔memory 无向边生产（记忆图谱面的边源——由 `/api/graph` 与图引擎投影消费），分两阶段：先 knn 规则候选（top_n=8、余弦 ≥ sim_floor=0.35，可见行）；`[llm.chat]` 在场时再由 LLM 判 related/weight/reason。LLM 缺席、调用块失败或条目非法时降级为规则边（weight 恒 0.5、reason `rule:knn`）；无 embedder 时整 pass 跳过。
- canonical 序 + `replace_edges` 触达端全换幂等；跨 scope 拒绝；事件 `dream.link` 逐 owner 一条。
- 幂等：`lk:o:<owner>` 逐 owner 水位（首扫全量）；**无向量屏障**——水位只推到首个无向量新记忆前（防 encode 同 tick 嵌入竞态永久跳过），屏障上方已处理行每轮重扫（运维：先 embed backfill——link pass 依赖向量）。

**entity**（第八位，link 后同轮）。

- 新 active 记忆逐条 LLM 抽「实体-谓词-实体」三元组 → 实体名规范化（大小写折叠）+ **三级判同**：
  - ① canonical 名精确命中 → 复用 id → ② 别名精确命中（entity_aliases）→ 解析到 canonical id → ③ 未命中者**批量单次保守 LLM 判同**（「明确同一现实对象才 same」）；
  - same 落别名行（source=`dream.entity`；**canonical 名永不改**——保 UNIQUE(scope,name) 合并不变量与 id 稳定）；
  - distinct / 无 chat / 失败回落新建实体（计数跳过、水位不回退）。
- 关系合并落 entities/entity_relations（**每条关系带 source_memory_id 溯源**——Mem0 无此，lingtai 特色；有向三元组不折叠方向；scope 纪律与全库一致，跨 scope 不可见）。
- 异步产图不阻 add 主路（Mem0 是 add 时同步抽——dream 异步形态与 encode/link 同哲学）；无 chat 时判同级退化为纯精确匹配（零漂移）。
- `[dream.entity_graph] enabled` 缺省 **false**（成本闸门——逐记忆一次 LLM 调用，读数后再议缺省）；无 chat 时 pass 内自 skip。事件 `dream.entity` 的 payload 带 additive `aliases_linked`/`disambiguated` 计数键（误合观测边界记档在 §10）。
- 幂等：`ent:o:<owner>` 水位（首扫全量回填存量——水位零起）；同记忆重抽不重复建实体（UNIQUE(scope,name) 幂等合并）；判同否决 memo `ea:<owner>:<hash16>`（待判名集 × canonical 集的内容哈希不变不重送 LLM）。成本收敛：判同只发生在精确未命中的名上，别名库丰富后稳态零判同 LLM 调用。

**promote**（第九位，entity 后同轮收尾）。

- **L1 personal→project 晋升 + L2 project→team 泛化（同轮紧随）**：近窗（`promote_scan=500`，无水位）active 三段 personal semantic/procedural。
- 每条依次过「资格门 → 防重三路 → LLM 判定」：
  - 资格门（`is_member` 四参）：scope_acl `(project:<slug>, owner)` 显式行 writer|admin，**或**成员默认 ≥Writer（四参扩：成员默认子树资格）；reader 观察、无行且无成员行不晋、超管旁路不获资格。
  - 成员默认通道当前生产消费方为零（L1 目标不落 team 子树；L2 相无资格门——设计使然，授权载体 = project_team 映射面）；纯函数测试锁定，属前瞻基建。
  - 防重三路：`lt:promote:<id>` 指针 / `pv:<id>:<hash16>` 内容寻址否决 memo（编辑救回）/ 目标库 knn top-1 ≥ `promote_dedup_sim=0.6`。
  - LLM 判 worth_sharing + confidence。
- ≥ `promote_confidence_floor=0.7` → `project:<slug>` 新条 **active**（逐字复制、confidence 0.5、`memories.approved` + on-write 对账钩子）；低置信 → **pending** 进 /review；!worth → `pv:` memo。
- L2：两段 project 候选经 **project_team 归属表**解析 team 目标（无映射跳过），等价簇只作判定信号**零写入**，org_level+confidence ≥ `generalize_confidence_floor=0.8`（比 L1 严）→ team scope active（sources = 候选+簇成员各一条 `lt:generalize:<id>`）。
- **双活铁则**：原件永不改动、删原件不级联（`source_view` 可溯源）。事件 `dream.promote` 非全零轮一条。
- 幂等：无水位，幂等由三路防重承担——chat 不可达整轮 Err，下轮重扫同窗、不丢不重；`pv:`/`gv:` 内容寻址 memo（title+body FNV-1a——原件编辑 hash 失配自动解锁重判）；单条 LLM 失败计数跳过（解析失败不写 memo）。
- **结构性零资格短路**：无任何 `project:` ≥Writer ACL 行且映射空 → 扫描前全零轮提前返回（缺省部署稳态安静）。

### 7.5 实体图谱为什么（价值叙事）

向量检索回答的是「什么与 X 相似」——但用户常问的是关系型问题（「A 和 B 什么关系」「谁参与过 X 的决策」），相似度排序恰好答不好这一类。

dream entity pass 补的就是这个缺口：从记忆中抽取「实体-谓词-实体」三元组（每条关系带 `source_memory_id` 溯源），检索命中时附 `graph_hits` 独立上下文块——命中实体 1-2 跳关系子图的线性化文本——Agent 无需多轮检索即可把**关系网络**整体带进 prompt。

- 与记忆边图谱（memory_edges 表 + 图引擎适配层）分工：记忆边回答「哪条记忆相似」，实体图谱回答「实体周围的关系网」。
- dream 侧走**三级判同**（别名/消歧——见上 entity pass），查询侧（`search_graph_hits`）token 匹配的候选名集 = **canonical 名 ∪ 别名**（别名命中解析到 canonical id 进种子——`graph_hits` wire 零变化，别名在匹配过程内消化；别名拉取 fail-open）。
- 实体图谱另有**直连 REST 读面**：`GET /api/graph/entities?seed=<名>&hops=1|2&scope=` 返回种子邻域——节点带**子图内**无向 `degree`、边保持有向三元组 + 溯源（仅限 REST，MCP wire 不变；底账视图不滤状态——与 graph_hits 为检索块标注 `src_status` 的做法有意不同）。

### 7.6 实证对照（QA-judge）

devqa 数据集（218 条查询；实体库 2978 实体 / 2695 关系）两臂 QA-judge 读数把这段叙事落进数据——对照臂（检索 top-5 正文作上下文）0.5275，图谱臂（同 hits + `graph_hits` 三元组文本进上下文）0.5596——**+3.2pp（相对 +6.1%）**，`graph_hits` 覆盖 211/218 条（96.3%）。

- 与检索排序不设图路（§6.1）对读：把图塞**进**排序（RRF 第三路）实测 **-19.4% MRR**，为负收益；把图放**在**排序之外（独立上下文块）QA 实测 +3.2pp——「图的价值在排序外消费」。
- 统计诚实备注：n=218，点估计为正不构成强显著（+7 题 ≈ 0.94σ）；生成与判分同模型（自评偏差——QA-judge 已知局限，见 docs/testing.zh-CN.md）；强化路径（多 seed / 异模型 judge / 分 subset 归因）待做。

### 7.7 stats 与关停开关

- `/api/stats` 的 dream 段恒五键（encode/audit/upgrade/merge/decay——冻结），各取该 kind **最新一条**事件 payload。encode 级逐 owner 落多条事件后，该段显示**最近处理 owner** 的报告（调度层才消费聚合报告；payload additive `owner` 键标识归属，全量经 events_tail/events 表回放可见）。
- `dream.profile`、`dream.link`、`dream.entity`、`dream.promote` 经 events_tail 可见（stats 五键冻结不含）。
- M96 增 additive 顶层 `prospective` 段 `{pending, fired_24h}`（语义见 §7.8）——dream 冻结段之外，沿 auto_review/feedback additive 段先例。
- M101 增两个 additive 段：顶层 `invalidation`——dream 自动失效质量回路：最近 2000 条 `actor=="dream"` 扫描事件按落款前缀分列（`by_decay` / `by_feedback` / `by_audit`，`auto_invalidated` = 三者之和）+ `vetoed`（人工否决——扫 `veto:` 前缀恢复 reason）+ `conflict_open`（复用 `memories_by_status`）；顶层 `auth`——`{invalid_token_5m, anon_throttled}`，认证失败节流器与匿名限流器的进程生命周期内存计数直读（§4.1/§8.1）。
- 关停开关：
  - `[dream] profile = false` 跳过画像级；`audit_sample`/`upgrade_scan`/`merge_scan` 为 0 时对应级关闭；
  - `[dream.link] top_n = 0` 关闭链接级；`promote = false` 或 `promote_scan = 0` 关闭晋升级；
  - `[dream.entity_graph] enabled = false`（缺省）整体短路——重新启用从上次水位续扫，不丢存量；
  - 治理旋钮（M101）：`[governance] auto_invalidate`（缺省 false）与 `audit_auto_confidence`（缺省未设）保持各 pass 的 M101 前人审姿态——关 = 零漂移；
  - 三浮点键（promote_confidence_floor/generalize_confidence_floor/promote_dedup_sim）消费时钳 [0,1]，NaN 启动校验报错。

### 7.8 保留、TTL、不可信隔离与到期触发

进出底账的生命周期边界（列级底座 = §3.1 DDL；迁移项 = v20/v21/v22/v24）。

**transcripts 保留（v20 tombstone）。**

- 原始会话层加 `purged_at` 列（NULL = 活行；SQLite TEXT / PG TIMESTAMPTZ）。保留策略**默认启用**：`[transcripts] retention_days = 30`。缺省值 30 天来自用户裁定与业界锚点：Claude Code 本地 `cleanupPeriodDays` 30 天、云端 30 天，Codex Chronicle >6h，Copilot 90 天分层。提炼层长寿命不动，只有原始层短。
- 过期是 tombstone 化而非物理删：单语句 `content` 置空 + `purged_at` 落时刻；行与全部元数据列留驻。
- 指针不断链：`lt:t:` 行 id 消费面（`GET /api/transcripts/{id}`、MCP `source_view`）回 200 + `status=purged` 而非断链 404；新代内容寻址指针经 changed→purged 降级路径（同样不断）。
- 两档豁免保内容：**被引用**（active 记忆 `sources` 的 `lt:t:` 指针含行 id——非 active 引用不豁免）与 **未提炼**（行 id 超 owner dream 水位 `enc:o:<owner>`，或无水位——从未提炼）。
- 调度器（retention_sched.rs，持调度角色）单轮批 ≤500 最老先清、首轮前 warn 存量预警（旧库命运可见；export 是逃生舱）、有清理轮落 `transcripts.purged` 事件、tombstone 退出 dream encode 候选集。

**记忆 TTL（v21）。**

- `memories.expires_at`（NULL = 永续；SQLite TEXT / PG TIMESTAMPTZ）。过期是**读面动态隐身**而非状态变更：`expires_at` 已过的行缺省退出列表与检索（`include_expired=true` 显式可见；`GET /api/memories/{id}` 照常带字段直取——TTL = 检索不可见而非不存在）。
- 写入面收可选的绝对时间 RFC3339 键（REST save body / MCP `memory_add` additive 键；写入时归一 UTC，非法 400）。
- 不设 dream 清理 pass，也不动状态机（业界「提炼层长」共识 + 软失效铁则；原始层的量级治理已由上面的保留策略承担）。
- 过滤落点分两处：列表面 SQL 下推；检索面在融合后 retain（与行过滤同点位——候选元数据在场，零额外查询）。元数据缺项的行保活，可用性面 fail-open，保证「无 TTL 数据的世界逐字节零漂移」。

**不可信隔离（v22）。**

- `transcripts.untrusted`——外部上下文标记，capture 面可选 payload 键置位（请求参数非配置键）。行照常落库读面照常（`lt:t:` 溯源不受影响）；dream encode 门 SQL 下推排除（`untrusted = 0`），不可信会话不进提炼（防污染：抓取/粘贴的外部上下文污染不了提炼层）。
- 第十九张核心表 `conflicts`——裁决队列底座；列与语义见上 DDL 与 §8.2 裁决流。纯加列/建表零回填。

**到期触发（v24，prospective memory）。**

`memories.trigger_at`（到期时刻）+ `fired_at`（一次性触发记账与去重键）+ `idx_memories_due` 部分索引（只索引挂账未触发行——v21 has_ttl 先例）。**TTL 的镜像**：`expires_at` 到点 = 消失（负向生命周期），`trigger_at` 到点 = 浮现（正向提醒）——时间维度的两半。

- **写入面**（与 `expires_at` 同一单点归一 UTC；非法 → 400/`invalid_params`；过去时间合法 = 下轮扫描即触发——是特性不是错误）：REST save body 键、MCP `memory_add` additive 键、PATCH 编辑面（传值即重挂——`fired_at` 重置 null，新触发周期）、upsert update 分支（三态：传入即设/不传保旧/空串视同缺席）。行仍落 **pending**——pending 行不触发，审批通过才进扫描面。export/import 携带两字段（M85 TTL 口径）。
- **调度器**（`due_sched.rs`，持调度角色；`[prospective] scan_secs` 缺省 60、0 = 关——段缺席即缺省生效，dream 调度器缺省开先例）扫 `trigger_at <= now AND fired_at IS NULL AND status='active'`（走部分索引），单轮批 ≤200 最老先触发。**fire = 单事务**（`fired_at = now` + `memory.due` 事件，actor = 常量 `"prospective"`，payload `{memory_id, body, trigger_at, scope}`——完整 payload 供 webhook/listen 消费面）；`fired_at` 去重键保证一次性（重复扫描不重触发）；首个 tick 立即（回补：停机期间到期的行启动即触发）。**行本体不动**——不删除、不降级、检索面照常。
- **消费面**：三面共用事件/列表流——webhook（拉取游标投递，完整 payload）、`GET /api/events`（kind 白名单 + id 键投影）、hooks 会话启动到期注入（`lingtai due` 经 `GET /api/due`，24h 窗——已触发未 ack 行，最老先呈现）。encode NL 提取（§7.4 增补段）是第四个供给侧入口：会话中的将来约定内生长出 `trigger_at`。
- **ack（消费确认）**：`POST /api/memories/{id}/ack` / MCP `reminder_ack` 单事务双字段归零——「这件事处理完了」：行保留为普通可检索记忆，天然退出一切到期目录（谓词要求两字段在场），落 `memory.ack` 事件（payload `{memory_id}`，actor = 确认者身份——due→ack 成对可查的观测闭环）。**幂等**：对无 trigger 行 ack 是 no-op `200 {acked: 0}`。不加第三列——ack = 两字段归零即全部状态。
- **stats**：additive 顶层 `prospective` 段 `{pending, fired_24h}`（§7.7；dream 五键不动）——「配了没反应」排障定位。
- **递延**：cron 周期提醒（一次性先行；周期性事项是日历的领域）与 due 行检索面加权/置顶（排序面「加信号」家族六连负——检索面零改动）。

## 8. 治理（怎么管）

治理叠在写入路径之上：append-only events 审计与反馈信号（§8.1）、两条人工裁决流——矛盾裁决与 agent 提案门（§8.2，由下图承载）、per-user 导出/抹除生命周期（§8.3）——§8.4 把同一栈收拢为记忆投毒防御矩阵。

![治理流：矛盾裁决与提案门](images/governance-flows.zh-CN.svg)

### 8.1 审计与反馈信号

events 表 append-only：dream 各 pass、审核动作、ACL 变更、门禁拦截、用户生命周期与登录事件等全量记录（kind/actor/payload/at）；`/api/stats` 与 UI `/stats`、`/review` 消费。

- 用户面十一类 `user.*`（枚举与 payload 键见 §4.3；token 本身任何 payload 不出现）。**M101 修订失败登录姿态**：对确实携带 token 的请求答 401 现在落 `user.login_failed` 审计事件——每 token 指纹每 5 分钟窗至多一条（payload `{reason:"invalid_token", count, token_fingerprint}`；指纹为 sha256 前缀，绝不含 token 本体；重复计入 `count` 字段，活窗总数经 stats `auth.invalid_token_5m` 读出）——暴力破解**可见性**而不产生事件洪水；深度稽查仍归 LDAP 服务器（§4.2）。
- 唯一记档的 UPDATE 例外是 purge 匿名化改写（§8.3）——幂等、其余 kind 的 payload 不动；除此以外 append-only 契约逐字保持。
- 第十类 kind `user.purged` 即 purge 的 tombstone（§8.3）；第十一/十二类（M101）为 `user.profile_updated` / `user.login_failed`（§4.3）。
- **状态单点事件**：`memories.approved` / `memories.invalidated` 由 `Lingtai::set_status` 单点落——无论调用方（REST status 面、UI 按钮、dream 的矛盾/仲裁翻转），审计行都经同一咽喉落定，payload `{memory_id, reason, confidence}`；stats invalidation 分列按 `actor`（"dream" vs 人工）与 reason 落款前缀推导，不靠另立事件 kind。

**反馈信号流。**

- 检索质量闭环落在 events 流上——采集面 = `POST /api/feedback` / MCP `memory_feedback`，**additive** 落 `memory.feedback` 事件行（payload `{memory_id, signal: adopted|rejected, query?}`——零迁移，`/api/stats` 五键冻结不动）。
- 下钻面 = `GET /api/feedback/summary`（per-memory 净负优先聚合）。
- 消费侧刻意递延二期：decay/merge 暂不读反馈权重——采集零数据时联动无意义（先攒数）；二期草图是在 `last_accessed_at`/`confidence` 旁加 `feedback_net = adopted − rejected` 衰减因子输入。

### 8.2 矛盾裁决与提案流

两条流转由下图承载；文字只留语义与边界。

**矛盾裁决流。**

- 两源：dream 侧两个嫌疑分支落表——on-write 钩子的 new_suspect（`on_write_suspect`，左旧右新对）与 audit_pass 的 unverifiable 兜底（`audit_unverifiable`，左 = 记忆 id、右 NULL）——置目标 Conflict 态**并**在 conflicts 行落表时追加 `conflicts.opened` 审计事件。
- 队列 = `GET /api/conflicts`（owner 门；显式他人 owner 403）；人工裁决是终态单点 `Lingtai::resolve_conflict`（REST `POST /api/conflicts/{id}/resolve`），四分支状态机：双侧 confirm 择留（kept 侧 Conflict→active 恢复，被弃侧走版本链快照归档，reason 签名可回滚）；单侧 confirm 恢复裁决对象；dismiss 按误报恢复在场两侧；行一次性转 resolved/dismissed（再裁 409）。
- **否决落款（M101 A5-3）**：另一条恢复路——status 面把 conflict 行翻回 active（`POST /{id}/status`）——是 dream 自动失效的人工否决通道：审核页落款 `reason = "veto:review"`，reason 原样进 `memories.approved` 事件与版本链快照。stats `invalidation.vetoed` 恰好扫描该前缀；dream 侧抑制（§7.3）读链上已有落款前缀，被否决行不再二提。
- 记忆迁移 + 行终态 DAO 单事务落定、逐迁移行同步检索索引（Conflict/Archived 即时对检索不可见）、`conflicts.resolved` 审计终态（warn-not-fail）。
- 版本链全程是安全网——弃置皆快照、恢复皆翻转、永不物理删。

**过门禁自编辑形态（agent 只走提案）。**

- 批准走唯一裁决面（`POST /{id}/status` / UI 状态按钮，Admin 门不变）。Lingtai 门面在该处检测提案行并**单事务** apply：edit 先版本链快照再全量改写 + 重嵌；deprecate 把目标置 conflict（「过时勿信但可追溯」）；提案行同事务归档；驳回只归档提案行，目标不动。
- 每目标同时至多一条 open 提案（edit/deprecate 不分）；审计事件 `memory.edit_proposed` / `memory.deprecate_proposed` / `memory.edit_applied` / `memory.deprecate_applied` 记录提案生命周期，不含记忆正文。
- 信任边界（如实记）：direct 面 team/project 目标操作员可提案（受信操作员原则——批准门仍在 Admin）；personal 目标有镜像 source_view 的 owner 自查门。

### 8.3 per-user 生命周期：导出与分层抹除

`GET /api/users/{u}/export?format=jsonl|md`（超管或本人——普通用户强制 `u == 请求者`，owner 硬门同款；信任态按谓词直取）+ `POST /api/users/{u}/purge`（仅超管；scope `memories` 缺省 / `full`）构成 GDPR/离职清理面。

- 抹除是**分层**的（GDPR 通行形态）：
  - 个人数据本体**物理删**（`personal:<u>` 子树：记忆 + 版本链 + 向量 + 触碰边 + personal 实体图谱；full 档加 transcripts + handoffs；显式级联表序单源在 `purge_ir.rs`——FK 依赖序一份清单两后端循环，方言占位差异经与 §2.1 同一 `Dialect` 消解）；
  - **共享资产不删**（project/team scope 保持——即使源自该用户，晋升后是团队资产）；
  - events 审计流**恒不删、只匿名化**——`actor` 与白名单 `user.*` 族 payload 的 username 键改写为 `human:purged:<sha256(username)[..8]>`（同人同标识、不可逆、可区分）。
- 该匿名化 UPDATE 是 **append-only events 表上唯一的 UPDATE 面**，§3.1/§8.1 如实记档（GDPR Art.30 处理记录是义务——删审计反而违约）。幸存共享 scope 版本链的 actor 同款匿名化。
- 事务末落 `user.purged` **tombstone** 事件（actor = 操作超管；payload = scope + 十一键 counts + username_purged）——「抹除发生过」的自证。
- purge 幂等（空集重跑 = 全 0 计数 + 再落一条 tombstone）且**与删号正交**（不动 users/user_tokens 行——「重置」语义；离职终态 = purge + 既有 `DELETE /api/users/{u}`；runbook 见 [docs/deployment.zh-CN.md](deployment.zh-CN.md) §6）。
- 已知边界：幸存行指针在 purge 后可能悬空——容忍规则记档在 §10。

### 8.4 记忆投毒防御矩阵

记忆投毒——对抗性内容经文档、抓取上下文或 agent 会话入库、日后左右检索——是长期 agent 记忆公认的独立攻击面；业界共识防御方向 = human-in-the-loop checkpoints、对记忆写入的异常检测、provenance 验证、加密签名。灵台治理栈前三行全覆盖并自加第四行；本小节是唯一对照图（各机制语义留在各自主场小节）。

| 防御方向（业界） | 灵台机制 | 位置 |
|---|---|---|
| Human-in-the-loop checkpoints | 写门：REST save / MCP `memory_add` 恒落 **pending**；watch 的 team-scope 同步写入同样不再豁免人审；agent 自编辑走提案门。缺省可见集 = Active-only，pending 行对检索不可见——未经人审的投毒内容无法从读面外溢。 | §5.2, §8.2 |
| 对写入的异常检测 | on-write 对账五裁决——新条与更可信既有记忆矛盾时判 `new_suspect`：落 **conflict** 进 `/review`，不进可见集。audit pass 置信门槛自动压住弱置信行不越阈值，否决落款抑制 dream 对人工否决失效的再提案。 | §8.2, §7 |
| Provenance 验证 | 每条提炼记忆携指针族回指来源（`lt:t:`/`lt:e:`）；events 审计 append-only（谁 / 哪条管线 / 何时——purge 只匿名化不删除）；scope ACL 在读时过滤行，租户身份由服务端从 token 解析、客户端不可声明。 | §8.1, §7, §4.7 |
| 不受信来源隔离（灵台独有） | 采集面可选 `untrusted` payload 键：行照常落库、照常可读、`lt:t:` 溯源不受影响——但 dream encode 门在 SQL 下推中排除 `untrusted = 1` 行，抓取/粘贴的外部上下文永不进提炼层。 | §7.8 |
| 加密签名 | **裁定不实现**——已知边界。威胁模型不支持应用层签名：能篡改库的攻击者同样能窃取/篡改同库存放的应用层签名密钥；真解法属外部密钥域（KMS / 全盘加密），与静态加密同一裁定逻辑（deployment §5）。events 审计 + 版本链仍是篡改**取证**层：任何改写可重构、可回滚。 | §10 |

防御是复合命题：没有单一机制独立成防——pending 门让未审内容不可见、对账标记它进人审、provenance 保它可归因、版本链保它可回滚。攻击者须击穿四层独立防线，而非攻破一个库。

## 9. 运行与运维（怎么跑）

### 9.1 部署形态

两种 serve 形态加每机网关与同步（模式与端口见 §2.3；完整矩阵含置备、runbook 与图引擎轴见 [docs/deployment.zh-CN.md](deployment.zh-CN.md)）：单机 `lingtai serve` 缺省 SQLite；团队 serve 走 PostgreSQL 三件套（事实表 + pgvector + pg_search BM25）与集群角色——无状态 `role=api` 副本 ×N + 持锁单 `worker`（一库一调度器持有者）；`lingtai local` 每机 MCP 网关；`lingtai watch` 双机对账同步。

![部署形态](images/deployment-topologies.zh-CN.svg)

### 9.2 备份

- serve 跑快照循环：周期性 `Lingtai::snapshot()` 落 `<data_dir>/backups/`，随后按时间戳文件名序（字典序 = 时间序）清超出 `keep` 的旧快照；失败轮记 error 日志后循环继续。
- PG 团队形态经 pg_dump 备份；密钥不进日志/argv（DSN、pg_dump 见 [docs/deployment.zh-CN.md](deployment.zh-CN.md) §5）。
- 恢复、灾备与每次启动的自动迁移见 [docs/deployment.zh-CN.md](deployment.zh-CN.md) §4。

### 9.3 安全面

**redact 模式库（redact.rs，16+ 模式）。**

连接串（postgres/mysql/redis 等 user:pass@）、api_key 赋值族（含 password=）、Bearer、JWT（eyJ...）、`sk-`、`AIza[0-9A-Za-z_-]{35}`、`AKIA...`、`gh*`/`glpat`、`xox[abprse]`（Slack）、**无 scheme 凭据对** `user:pass@host`、**截断 PEM 块**（BEGIN 无 END；行长守卫 {1,4096}）。命中替换 `[REDACTED:<kind>]` 并计数。

**已知漏检面（README 声明）**：泛化赋值键、低熵 token、拆分变形、IPv6 userinfo；保守误吃面：`mailto:`、Windows 路径 `C:\Users\foo@bar.com`。静态正则的边界如实文档化，不做虚假承诺。

**其它加固。**

- 密钥不进日志/argv（pg_dump、DSN 见 docs/deployment.zh-CN.md）；LLM api_key 仅进客户端构造。
- per-user 限流：`[server] rate_limit_per_min > 0` 时挂 60s 固定窗计数器，键 = **token 指纹**（sha256(token) 前 16 hex；提取与鉴权三通道同源，不查身份表；不豁免超管），一层中间件覆盖 `/api/*` + `/mcp`。
  - 超限答 HTTP 429 + `Retry-After` + `X-RateLimit-Limit`/`X-RateLimit-Remaining`（传输层防护，MCP wire 零变化）；缺省 0 = 不挂（零漂移）；无 token 请求不计数透传。
  - 键说明见 [docs/configuration.zh-CN.md](configuration.zh-CN.md) §1。
- L0/dream 的 LLM 输入侧 redact 是底账链路的唯一防线（L0 元数据 machine/session_id/agent 不滤——与 dream 相同处理，非凭据类）。
- rmcp 3.12 的 streamable-http 入口自带 **Host 头 DNS rebinding 防护**（缺省允许列表仅 loopback，非 loopback Host → 403）；serve 装配面**显式关闭**（`disable_allowed_hosts()`，M94 零漂移裁定——serve 绑 0.0.0.0 且反代/容器网流量 Host 非 loopback，升级前行为与 Host 无关）；需收紧的部署在代码面改 `allowed_hosts`（不设 config 键）。差异与收紧路径记档于 [docs/deployment.zh-CN.md](deployment.zh-CN.md) §5.7。
- UI html_escape 全覆盖；SQL 全程参数化绑定（含时间过滤边界归一串）。
- transcripts 原文未脱敏，租户隔离（owner 门 + 交接单窄放行不变式 owner==from_user）是其安全边界。

### 9.4 可观测性（`/metrics`）

M98：serve 进程经 Prometheus 文本端点暴露运行指标——`GET /metrics`，门 = `[server] metrics_enabled`（缺省 true；`false` 不装全局 recorder、路由不挂载，404 形态）。实现是 `metrics` + `metrics-exporter-prometheus` crate 对（2026-12-06 用户裁定——Rust pull 导出标准路；OTel 是 traces/logs 方向且不被挡：暴露面仍是本栈抓取的 Prometheus wire）。push-gateway future 恒不启动——recorder 经 `build_recorder()` 安装并自管 upkeep 任务，进程不多绑端口（无 9299 exporter，无测试矩阵多进程冲突）。

指标族（全部进程生命周期 counter/histogram；重启 reset 由抓取端 `rate()` 处理）：

- `lingtai_http_requests_total`（`method`/`route`/`status`）+ `lingtai_http_request_duration_seconds`（`route`）——最外层中间件全量观测（含 401/404）；`route` 标签恒为**路由模板**（`/api/memories/{id}`），具体 id 值不入标签（基数守卫；未匹配/fallback 读 `unmatched`）；
- `lingtai_dream_llm_tokens_total`（`pass`/`direction`）——逐 pass 的 prompt/completion token 计量，记录点 = `complete_metered` 调用点（全部 dream pass + `cross_check` + `l0` + `query_rewrite`）；
- `lingtai_dream_pass_duration_seconds`（`pass`）——dream 调度循环的逐 pass 耗时；
- `lingtai_search_duration_seconds`——混合检索内芯路径；
- `lingtai_scheduler_ticks_total`（`scheduler`）——共享 tick 循环骨架（`spawn_tick_loop`）计各调度器醒次；
- `lingtai_webhook_deliveries_total`（`result`）——投递去向 `ok`/`retry`/`skip`/`disable`。

`/api/stats` 的结构化（无维度）总账来自 `LlmMeter`——进程内 AtomicU64 账本，唯一写点 `complete_with_usage`；宏面（带维度，`/metrics`）与快照面（无维度，`llm_usage` 段带 `approximate`/`reset` 声明）互补，都不落 events/DB。

## 10. 已知边界与远期路线

**已知边界**（均有测试或文档锁定，改动需过对应门槛）：

- **检索与排序**：over-fetch 截断语义（§6.1——极端同分挤占下界内项仍可能被截）；亚 µs 时间滑窗（§6.3）；reranker 其余形状端点不进管线（tei/cohere 双形态在管）；redact 漏检面（§9.3）；L0 的 owner 过滤与「未经审核」定位（§6.4）。
- **transcripts 租户隔离**：
  - **default_user 同名冲突**——配置为具名 owner 同名值时同落 `personal:alice`，audit 反解恒取 default、画像单键后写覆盖（版本链留痕可回滚）；
  - **/mcp 共享 default 租户**——经工具层钳制收窄：非超管直挂会话的采集 owner 被钳制为本人 sub 落本人账；恒落 default 的只剩超管/无鉴权直挂会话〔不带钳制身份〕，其 rewrite 联动跨库全量命中（撞键面 = 超管/无鉴权面）。
- **docs 摄取孤儿清理**（M93，仅 serve 调度面，语义见 [docs/integrations.md](integrations.zh-CN.md) §6.4）：diff 域收口在本轮成功扫描且目录在场的 root 内——root 移出配置、扫描失败、root 目录本身不在场（挂载抖动/网络盘/整体删除不可分辨）均为观测缺失非文件消失，不清（防「关掉 docs 扫描 = 抹全部 transcripts」与整域 tombstone 致全部行 id 翻新、既存 `lt:t:` 指针集体悬空）；升级前旧水位无会话清单容缺跳过（abs → session_id 不可逆，该文件重摄取一次后纳入）；M83 两档豁免（被引用/未提炼）不适用——触发是事实源消失而非保留期，派生记忆不动、`lt:t:` 指针消费面回 purged 占位（M93 T9 面）。
- **pg_search 形态**：
  - TopK 两列 (score,id) 下推 0.27.0 不支持（tiebreak 在 Rust 侧）；pdb.jieba 把空格作 token（查询侧必须预分词数组，已内化）；
  - paradedb 每表单 bm25 索引（加列须 DROP+CREATE）；extversion ≥ 0.25 代际门；
  - 并发首连迁移/自愈 CREATE INDEX 竞态 fail-closed 可重试（根除留 pg_advisory_lock 候选）；
  - 跨后端 BM25 分数/排序不逐位可比（集合级语义——tantivy title×2 boost / pdb.jieba 子词召回面 / snippet 无高亮三项差异，README「跨后端已知差异」节）。
- **记忆边图谱**（memory_edges 表 + 图引擎适配层面）：边 `weight` 缩放贡献当前无消费面（§6.1 不设图排序路——真实语料 A/B 实测为负）；类型化边（`kind` 列）递延；link pass 无向量屏障期已处理行每轮重扫（运维：先 embed backfill）；检索融合路不做结果注入的边界保持（显式图查询走 `/api/graph` 独立面）。
- **as-of 读**：confidence 的 decay 软级直写不进版本链（既有裁定——as-of 重建的 confidence = 上次入链变更时的值，审计补偿在 `dream.decay` events）；last_accessed_at 排除出 as-of 语义（不入链——快照值是偶然值，如实返回）；时钟回拨可致链上 `at` 与 version_no 不同序（库内无守卫——as-of 以 `at` 为权威序）；system-time 单轴、非 business-time（Graphiti 语义对齐段见 §3.3）。
- **实体图谱**：
  - 实体合并即 §7 三级判同（canonical 精确 → 别名精确 → 保守批量 LLM 判同；别名存于 entity_aliases，canonical 名永不改）；
  - 判同误合 **v1 无手工纠错面**（经 `dream.entity` 事件的 `aliases_linked`/`disambiguated` 计数可观测；REST 别名管理面递延）；判同质量依赖 LLM 的保守判定规则（`ea:` memo 防抖动）；
  - `ea:` memo 命中率随实体集增长衰减（待判名集 × 全量 canonical 集内容寻址——canonical 集增长即换 hash，新实体到来后的重判是自然行为非缺陷）；
  - 别名只在 entity pass enabled（缺省 false）时积累；查询侧实体识别仍为关键词/规范化名子串匹配（canonical ∪ 别名的名集；LLM 抽查询实体递延）；
  - 实体图不进检索排序（graph_hits 是独立上下文块——形态纪律）；AGE/Neo4j 镜像递延（起步 SQLite/PG 邻接表为事实源）；
  - 验收门：人审实体准确率 ≥80% 起步。
- **交接单**：通知被动性——接收方不开会话不知有单（主动推送是独立子系统）；跨库/跨服务器交接不适用（库内实体）；co-from / 多接收人不做（一对多 = 多张单）；原文未脱敏责任边界 = 交接双方信任 + from 对所交接内容负全责。
- **per-user purge 指针悬空**：
  - **幸存**行携带的 `lt:t:` / `lt:e:` / `lt:promote:` / `lt:generalize:` / `lt:edit:` / `lt:deprecate:` 指针（及无 FK 的 `entity_relations.source_memory_id`）可能指向已抹除行——既有消费面容忍（open 提案检查只读幸存行 sources 不回查目标存在性；encode/source_view 指针消费对已删行与无行同答 404）；
  - v1 不做联动清理——边界如实记档，不静默吸收；
  - 唯一由 purge 主动改写而非容忍的面：幸存交接单指向被抹除父单的 `parent_handoff_id` 在 DELETE 前置空（parent 是审计元数据，置空同属悬空容忍家族；他人交接单不因别人的 purge 被 FK 卡死）；
  - 另一接受边界：匿名化白名单外的 events payload 键（`memory.feedback` 的 `query`、登录对的 `machine` 标签）原样保留——actor 链路已被 `human:purged:<sha8>` 改写切断，且这些 payload 无 DB 之外的读面。
- **DDD 重构终态豁免面**（批 14 收官裁定记档 EX-1~12——裁定豁免口径，逐条有出处，改动需先翻对应裁定）：
  - `Lingtai` 门面 struct 名保留不改（95+ 消费面纯 churn 零收益，EX-1）；门面 sync `search()` 保留（生产 0 消费，但 hybrid 等价锁 sync 臂 ~15 断言依赖，EX-2）；门面三便捷口 snapshot/index_view/export_md 维持一行委托归属（物理已 store/search，组合根合理形态，EX-3）；
  - MCP wire 两处工具描述串保留旧命令名 `lingtai gen --target skill-md` 词位（改即 schema 漂移违 wire 冻结红线，EX-4）；
  - 生产串面编号字面量（tracing/error/context 串内 ~31 处）非注释面，行为零改铁则下不动（EX-5）；types model.rs 的 rustdoc 结构化列表 run 维持既有豁免（EX-6）；
  - LDAP 37/38 计数基准差（EX-7）与 architecture.zh-CN 超清单（EX-8）维持 informational 记录；agent-memory-hub spec §12.20 孤悬属过程档案历史不回改（EX-9）；
  - 测试文件编号面（~1807 处，EX-10）不在「生产代码无编号注释残留」验收射程内，仅触碰区就地清；store `redact_dsn` 保持 pub（生产消费实证 >0，EX-11）；examples/generate_devqa.rs 2077 行非生产 crate 代码（EX-12）；
  - 文本截断原语单源 `lingtai_types::text`（`truncate_chars`/`truncate_chars_ellipsis` 两语义族）；lingtai-llm 与 lingtai-ingest 各保留一处本地镜像（零 workspace 依赖/独立叶两依赖红线，注释留单源指针）。

**远期候选**：

- **更强嵌入模型选型**——深尾缺口：gold 在双路各自 top-100 外、且宽融合窗（hybrid_recall=240）R@200 也只到 0.9103——r@20 ≈ 0.717 平台是融合窗构造上限而非嵌入极限，嵌入的受限面在 R@200 之外的深尾；公共基准 runner 已实现，LoCoMo/LongMemEval 读数直接联动选型——见 [docs/testing.zh-CN.md](testing.zh-CN.md) §1.1 与 §2.1 窗口曲线。
- **多模态记忆**——三步全落（M70 → M93 → M102）：第一步 claude-code 会话图片引用占位行（指纹引用本体留源，见 [docs/integrations.zh-CN.md](integrations.zh-CN.md) §3）；第二步 **docs 面**：`[llm.vision]` 摄取时把 markdown 内嵌图片描述为占位行——见 [docs/integrations.zh-CN.md](integrations.zh-CN.md) §3；第三步 **会话 JSONL 面**（M102）：内嵌 base64 图片字节经 `RawSegment.images` 旁路进回填段，原料恒落 `<data_dir>/imgraw/`（无 describer 也先落盘——描述可后补），共用 describer + 缓存把描述追加到既有占位行（M70 冻结格式不动）。
- **领域微调**：用灵台自有语料微调嵌入模型（finetune-data 管线供数；配方 recipes/finetune-bge-m3.md）。
- 交接单**主动推送 IM**（webhook 半边已实现——events 表外发订阅 HTTP 端点，拉取游标 + HMAC 签名 at-least-once，见 [docs/api.zh-CN.md](api.zh-CN.md) /api/webhooks）。
- 图引擎镜像（读数后议）；typed `kind` 记忆边；实体 REST 管理面（别名手工增删与误合纠错）。
- MCP 会话层每工具身份；stats UI 下钻；`generate --all-scopes`。
- 迁移外套 pg_advisory_lock 根除并发首连竞态。
- business-time valid_at 进记忆体。

---

*维护约定：本文档随对应架构面变更滚动更新；README 为入口速览、冲突时以本文档为准。*
