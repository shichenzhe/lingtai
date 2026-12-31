# LingTai 架构全景

[English](architecture.md) | 简体中文

**本文档是什么。** LingTai（灵台）的架构全景——一个自托管 Agent 记忆中枢的数据模型、身份与访问、写入路径、检索、Dream 提炼管道、治理、运维与已知边界。描述当前实现现状（截至 2026-11-29）；与代码不一致处一律以代码为准。

**一句话主张。** 灵台是一本人人可审计的唯一底账，其余一切——检索、离线提炼、客户端适配、人工治理——都是叠加在这本底账之上的视图：存储是唯一事实源、`lingtai-server` 是唯一写入点，全部能力遵循四条常设规则——唯一事实源、双后端等价、零漂移降级、治理门（§1）。

![五层架构](images/architecture-layers.zh-CN.svg)

**给谁看。**

- 首次接触、要建立系统心智模型的读者：按序读 §1–§3，再跳到关心的问题——§4 身份与访问、§5 写入路径、§6 检索、§7 dream 提炼、§8 治理。
- 要改动行为的贡献者：把 §2（总体形态）、§3（数据模型）、§5（写入面）当作承重地图；断言「缺东西」之前先查 §10——很多缺口是刻意划定的边界而非遗漏。
- 运维：部署走 [docs/deployment.zh-CN.md](deployment.zh-CN.md)；对外接口面（81 REST 路由项 / 10 MCP 工具 / 15 CLI 子命令）见 [docs/api.zh-CN.md](api.zh-CN.md)；配置键见 [docs/configuration.zh-CN.md](configuration.zh-CN.md)；评测与验收见 [docs/testing.zh-CN.md](testing.zh-CN.md)；客户端接入手册见 [docs/integrations.zh-CN.md](integrations.zh-CN.md)。

---

## 1. 架构主张

LingTai 是**自托管（intranet-first）的 Agent 记忆中枢**：个人跨电脑、跨 Agent 共享上下文/记忆/经验，团队内部按 scope 共享。Agent 经 MCP 接入读写；人经 Web UI（`/app` 静态工作台）与 REST 审核治理；LLM 全部走**自部署**端点（vLLM/OpenAI 兼容 chat、Embedding、TEI 形状 Reranker 分别独立配置），零外部 SaaS 依赖。

架构立足四条原则（立项时确立、自早期痛点推导）；本文档其后的一切都是其中一条的应用：

1. **唯一事实源**——数据库是底账、绝不是缓存：记忆全部落库可追溯，版本链可回滚，一切动作进 events 审计流。逃生舱保底账属于你——Markdown 导出 + 纯 SQLite 单文件，任何时候数据不属于系统。
2. **双后端等价**——同一套行为语义在 SQLite 与 PostgreSQL 上逐测试等价（含检索、过滤、迁移）。
3. **零漂移降级**——LLM 未配置 = 能力关闭不报错：检索在无向量态退化为纯 BM25；端点不可用时 L0 摘要省段、generate 照常出其余段；每个新开关缺省即前一世界逐字节不变。
4. **治理门**——人工质控收窄至 DELETE 类（自动批准政策）：REST save 与 MCP `memory_add` 先落 pending——到达 active 只有经人工批准或自动审政策两条路；dream 管道产出自动批准、直接 active（§7.3）；upsert-by-source 的新 source 分支是其余唯一可直落 active 的写入面，统一受 require_approval 门禁管理（§5.2）。

### 快速数字

| 面 | 数 |
|---|---|
| Crate | 12 个（`types` / `store` / `llm` / `memory` / `search` / `graph` / `identity` / `dream` / `ingest` / `mcp` / `server` / `cli`）+ 1 个集成目录 |
| 核心表 | 20 张（migrations v1..v32、PG 链 v1..v33——PG 专属的 v9/v24 只落该侧；向量存储与 PG 侧 bm25 索引在核心表外） |
| REST | 81 个 route 项（101 个 method handler） |
| Web UI | `/app` 静态工作台（21 页；JS 模块走 REST，无构建链） |
| MCP | 10 个工具（wire 冻结）+ 可选的原生 skills 面（缺省关） |
| CLI | 15 个顶层子命令（`memory`/`session`/`handoff` 名词组；`config` 另含 3 个子命令） |
| Dream 管道 | 六 pass（6 个 pass 函数；写入时检查共三道——encode 的源段校验、entity 的源段校验（都在入库前对照各自的源段）与 cross_check 横向对账钩子，都不占 pass 位） |
| 图谱 | `entities` / `entity_relations` 两表 + 邻接遍历 + `graph_hits` 管线（记忆边图谱已退役） |
| 采集 | 11 家已实现 + 2 家注册 stub（已知 agent 名 13 个） |

## 2. 总体形态

自下而上：五层鸟瞰（§2.1）、workspace 拓扑（§2.2）、运行模式与端口（§2.3）、技术选型理由（§2.4）、人类面的双语语言协商（§2.5）。

### 2.1 五层鸟瞰

- **L0——底账（存储）。** 存储抽象现居 `lingtai-store`：`StoreBackend` trait 与两个行为等价的后端（SQLite 单机零配置 / PostgreSQL 团队）、版本链、审计流与 Markdown 逃生舱，外加 `Store` 门面暴露 13 个窄仓储视图（`store.memories()` 等）——消费方经窄视图取数，不传递整 `Store`。两后端查询面收敛为单源构造：`list_memories` 的 WHERE 子句由方言 IR 单份构造（`query_ir.rs`——`Dialect` trait 以十一个方法承载两后端 WHERE 的全部差异：占位符形态、text/int/timestamptz 消解、布尔字面量、空栈承接锚、TTL-now 与时间界绑定形态、tags 多值遍历形态（`tags_source` / `tags_elem`）；行映射/执行/分页仍在各后端），四通道可见性谓词落库为视图（`v_scope_visible`，两引擎建视图并自愈，与冻结内联模板等价锁——§4.7），purge 级联表序为共享单份清单（`purge_ir.rs`），SQLite 迁移链折叠为与 PG 同款的两段式（§3.2）。同一份 IR 还构造审计浏览面的 WHERE（`build_events_where`：kind IN → actor 等值 → `at` 区间——左闭右开 `[since, until)`，与 §3.4 记忆面业务发生时间 `occurred_at` 上的闭区间不同（缺值行回落 `created_at`））。共享内核 `lingtai-types` 零驱动依赖（CoreError 走 `Db(String)`，驱动错误在 store 侧转字符串）。其上一切经底账读写；数据库是唯一事实源，绝不是缓存。
- **L1——服务（`lingtai-server`）。** axum 进程，**唯一写入点**：REST `/api`、MCP `/mcp`（streamable-http）、静态 Web UI、认证、备份调度与各调度器（dream / ingest / transcripts 保留 / events 分级保留 / webhook 外发 / 到期触发扫描 / monitor 遥测 / 嵌入回填）。集群角色拆成无状态 `api` 副本 ×N 与持锁的单个 `worker`。
- **L2——提炼（`lingtai-dream` + `lingtai-ingest`）。** 把原始会话变成分层记忆的离线 pass：encode 情景摘要（每条候选记忆入库前对照源段做写入时校验）、upgrade 语义化、merge 归并、profile 画像、entity 实体抽取（每个实体/关系候选入库前对照源段校验，2026-12-31 起——增益件非闸门：裁决失败候选照写）、promote 晋升共享。采集适配层经 11 家已实现适配器（10 家 Agent 格式 + docs 通道）加 2 家已注册 stub 喂给原始层。dream 产出自动批准，安全网是可回滚的版本链。
- **L3——适配（`lingtai-mcp` + `integrations/`）。** Agent 客户端真正触碰的面：MCP 十件套工具面（stdio / http 双传输）——rmcp 3.12 上**双协议代际并存**（2026-07-28：无会话直连，无 initialize/`Mcp-Session-Id`，经逐请求 `_meta` 信号；2025-06-18：老代际 initialize 会话——两代际同时广告，客户端自选）、新端点 `server/discover` 与 `subscriptions/listen`、身份贯穿链不变（auth_mw 双插 AuthContext + MemIdentity 进 request extensions，rmcp 以 `http::request::Parts` 载入工具上下文、`IdentityPart` 提取——两条路径同构），外加可选的每机本地网关（8421）与 Claude Code hooks 三件（session-start / session-end / precompact）。工具面之外另有可选的原生 MCP **skills 供给面**——SEP-2640 的 `skills/list` / `skills/get` / `resources/list` / `resources/read` 直供全部 active procedural 记忆（`[mcp] skills_supply` 把门，缺省关；§6.7），开启时资源订阅通知经 `subscriptions/listen` 点亮。
- **L4——治理。** 叠在一切之上的人工审核面与护栏：`/app/review` 队列、写入门禁（require_approval）、TTL 与保留、矛盾裁决队列、ACL/团队/档位管理、append-only events 审计、per-user 导出/抹除——外加 events 分级保留调度器（只对 `[events_retention]` 列入的 kind 做白名单清理——缺省白名单只有已退役的 `memory.exposed` 30 天一项、用于排空存量——以 `events.pruned` 自审计；未列入的 kind（含未来新增的事件常量）永久保留——审计底账的安全边；§8.3 的 GDPR 匿名化 UPDATE 仍是唯一的另一处变更面）。

### 2.2 Workspace 拓扑

```
lingtai/
├── crates/
│   ├── lingtai-types    # 共享内核，零 IO：model.rs（Memory/
│   │                    #   MemoryType/MemoryStatus/Transcript/Event/
│   │                    #   HandoffRecord/HandoffStatus + validate）、query.rs
│   │                    #   （选择器）、pointer.rs（`lt:t:` 纯解析原语，
│   │                    #   dream/MCP/REST 同源消费）、reasons.rs（事件
│   │                    #   reason 常量）、i18n.rs（Lang 归一 +
│   │                    #   Accept-Language q 协商）、text.rs（truncate_chars /
│   │                    #   truncate_chars_ellipsis）
│   ├── lingtai-store    # 存储：StoreBackend 契约 + 两个等价
│   │                    #   后端 + Store 门面
│   │                    #   13 窄视图（views.rs；消费方经视图访问，禁止
│   │                    #   传递整 Store）
│   │   ├── backend/      #   7 文件：mod（伞面再导出）+ kinds（事件/
│   │                #   上限常量）+ rows（行类型）+ validators（两后端共用入参
│   │                #   校验）+ trait_def（StoreBackend 异步契约）+
│   │                #   search_contract（检索契约类型）+ tests；
│   │                #   TimeRange/ScopeSel 再导出自 lingtai-types
│   │   ├── sqlite/      #   16 生产文件：mod/migrations/backend_bridge + 13 域
│   │   │                #   文件（双层：真体 + 单块薄桥）；rusqlite +
│   │   │                #   on_blocking_pool；PRAGMA user_version 两段式迁移
│   │   │                #   （v0 = DDL 全形 + 幂等初始化全序列 /
│   │   │                #   现役版本结构自愈 / 中间态拒绝——与 PG 对齐）；
│   │   │                #   tests/ 目录承载内嵌单测（mod.rs + 11 文件）
│   │   ├── pg/          #   同构 16 文件（双层）；双后端等价用例
│   │   │                #   上提 src/dual_tests/；sqlx（无宏）；schema_migrations
│   │   │                #   迁移账；pgvector HNSW + pg_search BM25（pdb.jieba /
│   │   │                #   预分词数组查询 / TopK 下推 + Rust tiebreak；tantivy
│   │   │                #   逃生舱）+ session advisory lock 单写者守卫 + 周期探活
│   │   ├── query_ir.rs  #   方言 IR：Dialect（Sqlite/Pg）+ MemQuery +
│   │   │                #   build_memories_where——list_memories 的 WHERE 子句
│   │   │                #   在此单份构造，两后端共用；tags 多值 OR 谓词并入
│   │   │                #   子句链（SQLite json_each / PG jsonb_array_elements_text
│   │   │                #   对称形态，零新 BoundArg 变体）
│   │   ├── purge_ir.rs  #   purge 级联 IR：FK 依赖序共享表清单 + 逐表
│   │   │                #   DELETE 文本；两后端循环同一清单
│   │   ├── tpointer_store.rs  # 展示语义指针 resolver（复合 StoreBackend；
│   │   │                #   纯解析原语在 lingtai-types::pointer）
│   │   ├── test_support.rs   # 跨 crate 测试夹具单源（双后端 harness；
│   │   │                #   test-util feature 门）
│   │   └── export.rs    #   Markdown 逃生舱导出（compliance 面）
│   ├── lingtai-llm      # LLM 客户端，OpenAI 兼容、端口分文件——
│   │   ├── chat.rs      #   ChatClient（补全）；缺省总超时 = 槽位键
│   │   │                #   timeout_secs（缺省 60），with_timeout_secs 逐调用覆盖
│   │   ├── embed.rs     #   EmbedClient（embed / embed_queries）
│   │   ├── rerank.rs    #   RerankFormat（tei/cohere）+ RerankerCfg +
│   │   │                #   Reranker HTTP 客户端（4 个 wiremock 测试 + 1 个
│   │   │                #   env 门控真连往返）
│   │   ├── config.rs    #   ChatCfg / EmbedCfg（[llm.*] 配置面）
│   │   └── http.rs      #   lingtai 自有面（serve / 本地网关 / REST 转发）的
│   │                    #   HTTP 客户端构造器（恒 no_proxy；外部 [llm.*] 端点不走）
│   ├── lingtai-memory   # 记忆写入域（search/graph/llm 三依赖——
│   │                    #   核心域最上层 crate）——
│   │   ├── events.rs    #   events 表审计常量单源（事件 kind 在此定义，另加自
│   │   │                #   lingtai-store 再导出的 memory.ack / memory.due——
│   │   │                #   加 3 个辅助常量 RETENTION_ACTOR / INVALIDATE_ACTOR /
│   │   │                #   INVALIDATE_EVENT_IDS_MAX；值
│   │   │                #   逐字节不变，旧式 *_EVENT_KIND 统一 EVENT_* 前缀；
│   │   │                #   memory.feedback / memory.exposed 是已退役反馈线的
│   │   │                #   kind，留给读取存量）
│   │   ├── service.rs   #   MemoryService——18 个方法体（16 个 pub（含 new）+
│   │   │                #   2 个私有审计助手；按调用借用门面持有的
│   │   │                #   run_context / 软失效开关槽位）
│   │   ├── ledger.rs    #   LedgerService——5 个底账方法（capture /
│   │   │                #   capture_timed / index_transcript / deindex_transcript /
│   │   │                #   invalidate_transcript_memories）
│   │   ├── hooks.rs     #   跨域检索副作用端口：WriteHooks（sync_index /
│   │   │                #   embed_memory / index_add / bm25_search）+ LedgerHooks
│   │   │                #   （transcript_indexable / embed_transcript /
│   │   │                #   transcript_index_add / transcript_index_delete，
│   │   │                #   supertrait = WriteHooks）；Lingtai 门面实现之
│   │   │                #   （转发 lingtai-search 引擎）；服务按调用经
│   │   │                #   mem_svc()/ledger_svc() 构造——无 Arc 环
│   │   └── facade.rs    #   Lingtai 组合门面：open/open_with_dims/
│   │                    #   open_with_backend 装配 + assemble + pub 方法族
│   │                    #   + WriteHooks/LedgerHooks impl + snapshot/index_view；
│   │                    #   产线由 server/mcp/dream 持有，cli 测试夹具亦用
│   ├── lingtai-search   # 检索域（依赖 types+store+llm，Lingtai
│   │                    #   门面保留一行委托）——
│   │   ├── engine.rs    #   SearchEngine——门面检索方法族（BM25/向量
│   │   │                #   双路融合 + 条件 rerank + transcripts 段通道 +
│   │   │                #   嵌入回填）；hybrid_search_inner 七阶段管线、
│   │   │                #   SearchPlan 显式传递（阶段独享局部留各阶段函数、
│   │   │                #   跨阶段产物乘 plan）；仅有的
│   │   │                #   两个 pub 字段（index/transcript_index）为
│   │   │                #   private——5 个窄委托方法（index_add /
│   │   │                #   index_delete_memory_documents /
│   │   │                #   transcript_index_add / transcript_index_delete /
│   │   │                #   transcript_index_search）为公开面
│   │   ├── engine/      #   engine_stages.rs——七阶段管线（改写 → 时间界 →
│   │   │                #   通道分发 → 双路召回 → 融合 → 重排 → 命中装配 +
│   │   │                #   touch 回写）自 engine.rs 机械外提
│   │   ├── tuning.rs    #   SearchTuning——门面 15 调参槽位收敛单一结构一次
│   │   │                #   赋值；钳制语义在 normalized() 单点收编
│   │   ├── index.rs     #   Indexer + TranscriptIndexer（jieba + tantivy BM25；
│   │   │                #   兼任 pg_search 查询侧预分词器）
│   │   ├── cache_directory.rs  # CacheDirectory——不做磁盘同步的 tantivy Directory，
│   │   │                #   两个落盘索引（可重建的缓存）都开在它上面
│   │   ├── vector.rs    #   Embedder/Reranker 薄包装 + 余弦/RRF/时间加权
│   │   │                #   纯函数
│   │   └── timeannot.rs #   TranscriptRender + 确定性时间标注原语（无 LLM、
│   │                    #   无 IO）
│   ├── lingtai-graph    # 图谱域（实体面；依赖 store，Lingtai 门面保留一行委托；
│   │                    #   dev-deps = tempfile / serde_json / lingtai-types /
│   │                    #   tokio / async-trait）——
│   │   ├── lib.rs       #   仅模块声明与再导出（记忆边的 GraphBackend 适配层已退役）
│   │   ├── service.rs   #   GraphService——实体图查询槽（enabled / hops）+
│   │   │                #   search_graph_hits / entity_neighborhood 与 TTL 过滤；
│   │   │                #   一行委托自 Lingtai 门面，setter 由 serve open 链注入）
│   │   └── hits.rs      #   graph_hits 消费面原语：GraphHit 族 +
│   │                    #   graph_hits_anchor + search_graph_hits 管线——
│   │                    #   REST /api/search 与 MCP memory_search 两消费面
│   │                    #   共用单点
│   ├── lingtai-identity # 身份域（rand/ldap3 产线依赖居此、serve 侧全卸
│   │                    #   （form_urlencoded/sha2 降 dev-deps 供 tests/
│   │                    #   六件测试文件）；五形态叠加关系是 crate doc
│   │                    #   的一图（§4.1 引述）——
│   │   ├── context.rs      #   AuthContext（serve 内部消费身份）+
│   │   │                #   MemIdentity（MCP 工具层身份——此定义、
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
│   │   │                #   （404→422→400→429→401→503→403 错序即
│   │   │                #   漏洞；三面共用；LoginCtx 状态面由
│   │   │                #   组合根装配）
│   │   ├── login_throttle.rs #  失败登录限流计数件：按账号 / 按客户端
│   │   │                #   地址两个维度的滑动窗（策略 + 占位与
│   │   │                #   落定 + 失败计数；login_core 消费；limiter_address
│   │   │                #   ——IPv6 按 /64 的地址键——匿名限流也消费）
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
│   │                    #   （docs 内嵌图片 VLM 描述 + session-JSONL 图片回填：
│   │                    #   占位行追加、原图 sha256 缓存 + 原料落盘/
│   │                    #   1568 缩放 + JPEG q85/全链 fail-open）+ docs 通道的
│   │                    #   PDF 文本抽取（pdf-extract，钉 =0.7.12）与 ruzstd
│   │                    #   （deepseek-harness 多帧 zstd 解码）
│   ├── lingtai-dream    # L2 离线提炼六 pass：encode（内挂 cross_check on-write
│   │                    #   钩子 + 写入时校验）/upgrade/merge/profile/
│   │                    #   entity/promote（lib.rs：PASS_ORDER = 执行序单点；
│   │                    #   逐 pass 文件 encode/upgrade/merge/profile/
│   │                    #   entity/promote + write_check（encode 的
│   │                    #   写入时校验，非 pass）+ entity_check（entity
│   │                    #   的源段校验，非 pass）+ cross_check（钩子）
│   │                    #   + redact（共享模式库）+ common（owner↔scope 映射与
│   │                    #   LLM 输出助手）；enc:o: ug: nm: mj: pf:o:
│   │                    #   ent:o: pv: gv: lt:e: lt:profile: lt:promote:
│   │                    #   lt:generalize:——指针与水位键）
│   ├── lingtai-mcp      # MCP 双传输：DirectBackend(stdio) / RestBackend(http)；
│   │                    #   工具十件套 memory_search/memory_get/memory_add/source_view/
│   │                    #   memory_edit/memory_deprecate
│   │                    #   （memory_edit/memory_deprecate 过门禁提案）
│   │                    #   + reminder_ack（到期提醒消费确认——trigger_at/fired_at 归零、行保留、幂等）+ handoff_list/handoff_get/handoff_accept（交接单——列目录 / 读全文 / 受赠人幂等接手）+ 可选 skills 供给面（SEP-2640
│   │                    #   skills/list / skills/get / resources list+read
│   │                    #   直供 DB 内 SKILL.md——[mcp] skills_supply 把门，
│   │                    #   缺省关；资源订阅通知）+ 工具层授权（MemIdentity——
│   │                    #   lingtai-identity 定义、此处 re-export）；access.rs（authorize_scope /
│   │                    #   authorize_row——经 ScopeGuard 按角色判定）；extract.rs（写入面原子
│   │                    #   抽取）、judge.rs（写入面置信判定器）、source_view.rs
│   │                    #   （source_view 指针族——解析/截断/聚合响应，direct
│   │                    #   与 rest 共用单源）、skill_render.rs（skill 投影
│   │                    #   渲染——skills 供给面与 hook 的 Skill 目录、到期目录
│   │                    #   共用的单源）、subscription.rs
│   │                    #   （subscriptions/listen 轮询循环，读失败退避）
│   ├── lingtai-server    # axum：REST + /mcp streamable-http + 静态工作台 UI + auth（auth
│   │                    #   域实现体归 lingtai-identity；serve 留组合根
│   │                    #   装配面 + REST/UI 登录传输壳）+
│   │                    #   备份调度 + dream_sched（六 pass；判别/生成双客户端
│   │                    #   路由 [llm.chat_small]）/ ingest_sched（增量采集；
│   │                    #   [llm.vision] → docs 图片描述 + session 图片回填，
│   │                    #   缓存 <data_dir>/imgcache、原料 <data_dir>/imgraw）
│   │                    #   / due_sched（到期触发扫描；[prospective] scan_secs）
│   │                    #   + backfill_sched（嵌入回填；[search] backfill_secs）
│   │                    #   + llm_settings.rs（模型接入设置面：/api/system/settings/llm
│   │                    #   + /test；kv 文档 settings:llm 以 AES-256-GCM 封存、
│   │                    #   密钥派生自 [security] secrets_key；热加载；事件
│   │                    #   settings.updated）+ /metrics 路由
│   │                    #   + governance；src/api/ 分域（mod.rs=router+跨域助手；
│   │                    #   十七个域文件：
│   │                    #   search/memories/transcripts/handoffs/conflicts/dream/users/admin/events/graph/
│   │                    #   audit/entities/export/me/team_project/kind_catalog/system）、
│   │                    #   组合根拆件
│   │                    #   （config.rs+config/tests.rs+storage.rs+run.rs，
│   │                    #   run()=prepare→wire→serve_loop）、sched.rs=
│   │                    #   spawn_tick_loop 共享骨架（Template Method——
│   │                    #   八件 interval tick 循环同构化：dream / ingest / webhook /
│   │                    #   transcripts 保留 / 到期触发 / monitor / events 保留 /
│   │                    #   嵌入回填；backup 保留 sleep 形态）、dream_sched 迭代
│   │                    #   lingtai_dream::PASS_ORDER 表驱动分派（+serve 侧
│   │                    #   分派锁互锁测试）；
│   │                    #   集群角色分派：role=api 无状态副本
│   │                    #   ×N + worker 调度器持有者（守卫降位「一库一调度器
│   │                    #   持有者」，api 不持锁可与持锁 worker 并存）
│   └── lingtai-cli      # lingtai 二进制（15 顶层子命令 + config 3 子命令）
├── integrations/claude-code/   # hooks：session-start / session-end / precompact
│                               #   + settings.example.json + CLAUDE-memory.md
├── environments/pg17-all/      # 测试容器 compose（PG17 三合一 age+pg_search+vector）
├── environments/cluster/       # 集群角色 compose（nginx + api ×2 + worker + PG17 三合一）
├── environments/ldap/          # 真 LDAP 测试用 OpenLDAP 容器（bootstrap.ldif）
├── deploy/                     # compose/（PG 团队生产样例）+ systemd/ unit 样例
├── scripts/                    # test-all.sh 标准全量门槛入口 + accept-m3.sh（PG serve
│                               #   端到端验收；契约文档 docs/frozen-contracts.md）
│                               #   + devlog-bootstrap.sh
│                               #   + ui-verify.sh（浏览器级 Web UI 行为验证；
│                               #   套件在 ui-verify/）
├── Dockerfile                  # 多阶段生产镜像（单二进制的伴生物）
├── install.sh                  # 一次性安装器——下载预构建 release
│                               #   （install.ps1 = Windows 对应物）
├── README.zh-CN.md             # 中文 README
├── config.example.toml         # 单机参考配置（全键+缺省值+注释；能力段
│                               #   键以注释示例文档化）
└── config.server.example.toml  # PG 团队部署模板（同键集）
```

> **crate 重构注记（12-crate 终态）**：上图即 12-crate 终态构成、行为零漂移收口；
> 各批次落地史见 SDD 账本（`.superpowers/sdd/`）。两条事实别处未述、记档于此：
>
> - **Authenticator 最小形（零代码裁定）**：spec §4.4「对外 `Authenticator::verify() -> Identity`」
> 门面不设包装结构——链+供给已单点可述（`default_chain()` 装配序 +
> `AuthIdentities` 两源解析 + `inject_identity`）、verify() 语义住在链内
> 两步（ResolveChannels/JwtChannel），包一层即空转层（YAGNI）。
> - serve crate 的三处启动日志行携 **lingtai-server** 名（随 crate 更名变更——
> 预告性破坏；REST 路径/MCP wire/配置键/持久键逐字节不变）。曾住此处的
> L0 摘要面（`session_summary.rs`、`GET /api/l0`、`[gen] l0*` 键）已于
> 2026-12-16 退役（奥卡姆批 H）。

### 2.3 运行模式与端口

| 模式 | 命令 | 存储 | 说明 |
|---|---|---|---|
| 单机 serve | `lingtai serve` | 缺省 SQLite（`data_dir`） | 全功能本机跑 |
| 团队 serve | `lingtai serve --config server.toml` | `[storage] backend="postgres"` | 三件套：事实表 + pgvector + pg_search BM25；pg_dump 备份 |
| 本地网关 | `lingtai local` | 纯 REST 客户端 | **8421** 挂 streamable-http MCP（RestBackend 同 stdio 面），stdio-only 客户端可选的本机接入点（客户端接线缺省是直连 `/mcp` 条目）；不做存储 |

serve 缺省端口 **8420**；local 网关 **8421**。

### 2.4 技术选型（为什么）

- **rusqlite + sqlite-vec 0.1.9**：单机零配置；vec0 虚表（MATCH/k 语法、无 OR REPLACE、不能 ORDER BY distance、零向量须 NULL——这些限制都已内化到实现）。
- **sqlx + pgvector（pg16, HNSW, `<=>` 余弦）**：团队规模 + SQL 下推过滤（scope / type / 时间全部推进 WHERE——行级 ACL 不下推，见 §6.1）。
- **PG 形态 BM25 = pg_search（ParadeDB）**：memories 数据与全文索引同库——
  - `USING bm25` 索引 + pdb.jieba 分词，与 tantivy 侧 jieba-rs 同源词典；
  - **两后端同一大小写折叠**：pdb.jieba 缺省小写化（过滤器链里的 tantivy `LowerCaser`）；tantivy 索引分词器与预分词查询数组经同一函数体 `jieba_folded_tokens` 对齐（jieba 切分 → 剔空白 token → 逐 token 小写），BM25 对拉丁字母在两后端都不分大小写（2026-12-14 之前 `macOS` 这类带大写的查询在 SQLite 命中、在 PG 零命中）。前提：bm25 索引是缺省配置的 `pdb.jieba`——小写化在索引侧，手工以 `lowercase=false` 建的索引对带大写的词永远不命中；
  - 查询走 Rust 预分词 token 数组 + `|||`（OR）规避空格 token 陷阱，TopK 下推 + Rust 侧 (score, id) tiebreak；
  - tantivy 保留于 **sqlite 全链路**（引入 pg_search 形态时行为零变化）与 **PG tantivy 逃生舱**（`bm25_backend="tantivy"`，无法 preload 的托管 PG）；"BM25 恒 tantivy"于 PG 形态退役（SQLite 形态保留）；
  - **落盘的 tantivy 索引是缓存、不是数据**：`<data_dir>/index/` 与 `<data_dir>/transcripts-index/` 每次打开都按底账（memories / transcripts 表）全量重建，所以经 `CacheDirectory`（`crates/lingtai-search/src/cache_directory.rs`）打开——一个把读、删、锁与变更监听原样交给 `MmapDirectory`、只省掉磁盘同步的 tantivy `Directory`（上游在段文件收尾时同步、替换 `meta.json` / `.managed.json` 时经同步过的临时文件——一次单文档提交十三次文件同步：六个段文件各收尾同步一次、六次 `.managed.json` 重写、一次 `meta.json` 替换；垃圾回收删了文件另有一次目录同步；macOS 上每次是 `F_FULLFSYNC`）。底账照旧逐次写入持久化（SQLite WAL 加缺省 `synchronous`）；提交节律不变——每写必提交、返回后立即可检索。断电后两个目录可能残缺，启动时自愈：`meta.json` / `.managed.json` 坏了则打开失败，走既有的「清目录重试一次」重建；段文件坏了则由重建开头的 `delete_all_documents` 在任何检索读到之前整体让位（[testing.zh-CN.md](testing.zh-CN.md) §2.8）。它们不进任何备份集，迁移不必带。2026-12-14 在 macOS、SQLite 形态、顺序 `POST /api/memories` 上实测：与另一个会话的构建共用机器时每条加写 125 毫秒 → 12 毫秒，较闲的时段 126–129 毫秒 → 6 毫秒（Linux / Windows 未实测；读数见 [testing.zh-CN.md](testing.zh-CN.md) §2.8）。2026-12-14 之前每次索引提交都刷盘；
  - 查询侧 tantivy 的**空格分块**语义照旧（规避 QueryParser 短语语义——整句自然语言会零命中）。
- **axum + 静态工作台**：Web UI 是走 REST 的原生 JS 模块，无前端构建链（唯一 vendored 库 cytoscape）；Rust 不渲染工作台页面——动态文本在客户端逐处转义，权限门在 REST 面。绝对时间统一经共享的 `fmtAt` 按浏览器时区显示（服务端时间戳恒 UTC；无时区标记的裸串按 UTC 读）。
- **共用加载助手**：十八个页面模块（十三个列表页、四个详情页与团队页）都经 `static/js/common.js` 的 `app.load` 加载。首次加载画骨架；重取留旧行到新数据到（页面主体盖一层轻遮罩并置 `inert`）；取数的结果只在这一次仍是最近一次加载时才并入页面的 `state`——过期的完成连同它的错误一起丢弃；**起新加载时中止被顶掉的旧读**（2026-12-30 起，与 React Query / SWR 同款：`load` 给取数回调一个 `AbortSignal`，十八个模块的回调把它透传给自己这次发出的 `api()` / `apiMeta()` 读〔含经取数助手发出的〕，页面生存期只取一次的名称表——`loadScopeNames` / `loadKindCatalog`——与加载函数之外的读不传，否则名称表会被中止到永久落空；被中止的拒绝仍按序号丢弃）；`static/js/api.js` 的读请求（GET / HEAD）缺省 30 秒超时——调用方带了 signal 时两个中止源合一（它一中止、计时器一到，任一发生都中止这次读）——到点客户端中止、抛带 `timeout: true` 的错（文案 `api.timeout`「请求超时」，首次加载落「加载失败」空态 + 横幅），写请求与 `apiRaw` 下载不设缺省（超时只是客户端放弃，服务端可能已提交，报「失败」会误导）；即将跳登录的 401（错上带 `redirecting` 标记——加载助手按标记认、不按状态码认）在跳转前画面与横幅都不动；没有这个标记的 401（信任态下的「无身份」）按普通失败落地；2026-12-27 的 api-401-routing 批起，见 `docs/specs/2026-12-27-api-401-routing.md` §二。bfcache 恢复（带 `persisted` 的 `pageshow`）的重验走后台：不盖遮罩、不置 `inert`、入口不渲染，返回值与上一次落地逐字相同（规范化 JSON）就一点不重画——输入、焦点、选区与展开的行都照留；返回值变了而页面主体里有未提交的输入（草稿判定与 soft 票同一套——用户改过且还连在文档里的控件）时也不重画：不并入、不记这次落地（下一次恢复 / 切回仍判「变了」再试），只出一句提示（`common.load.held`「有未提交的输入，已暂停自动刷新」，同一页 10 秒内只出一条；2026-12-30 起）——主流的保守近似，React Query 与表单库各管各的状态、这里没有组件树；用户自己发起的重取不走这一支，照旧重画（检索页的查询框本身就是草稿控件）。`load` 回四态：`true` 落地并重画、`"same"` 后台落地而数据没变、`"held"` 后台重验取回的数据变了而有未提交的输入、`false` 没落地。取数回调有两条契约：一是不写模块级的可变状态——文本级的源码标记守卫在十八个模块上钉着（经别的函数间接写、或经非绑定名写的认不出）；二是返回值须 JSON 兼容（助手头注释里的契约）——判没变拿的是它的 JSON 文本（团队页的当前团队与页签是用户的选择、不是数据——回调把这次定下的选择留在加载函数的局部量里，落地重画之前由传给助手的渲染函数写回；不进返回值，进了会污染「数据没变」的判定）。页面的收尾放到 `load` 之后、按它的返回值分流——读返回值的六个模块都只认 `true` / `"same"`，`"held"` 落到它们既有的「没落地」分支。六个页面有这样的收尾：记忆详情页、审计页、统计页在用户发起的重读一开始收起展开的行，后台重验之后只在数据变了时收起；实体页在列表落地之后重取展开行的详情，没变的重验发现那一行还是占位时也重取，重读失败之后只在屏上那一行还是占位时才收起展开的行（2026-12-26 起，refetch-on-return 批次：后台重验失败时展开的完整详情卡留着、那一块不重画，原因进顶部横幅；深语义见 `docs/specs/2026-12-26-refetch-on-return.md` §二）；会话详情页只在数据变了时重取提炼产出卡；团队页在清单落地之后重取成员清单（成员页签上成员有变才重画面板），后台落地再补读一次记忆数。回到本页的另两个触发面——切回标签页（`document` 的 `visibilitychange` 到 visible）与网络恢复（`window` 的 `online`，且页面可见）——由同一个登记助手（`common.js` 的 `refetchOnReturn`）发 soft 票：`load` 入口按三件事放行（没有别的加载在途、页面主体里没有用户改过且还连在文档里的控件、距上一次成功落地满 `STALE_MS = 5000` 毫秒〔「没变」的那一次也算落地，失败不记——合盖睡醒时切回那次取数常在网络恢复之前失败，不能让它把随后的网络恢复挡住〕），没放行回 `false`、什么都不做；放行之后走后台路径，没成功加载过的页面照首载分支重跑。这份登记起的重验在途时后到的触发算同一次（真实恢复时 `visibilitychange` 先于 `pageshow` 到）。草稿只认用户的事件（`isTrusted`）与 `#page-body` 里的控件，模态框里的输入不算；被重画换掉的控件随下一个输入事件清出集合。登记的加载函数都不把 `load` 的返回值交回去——登记助手只凭票认出「这一次是不是它起的」，认不出放行了没有。深语义见 `docs/specs/2026-12-26-revalidate-on-visible.md` §二。外壳（`init()` 注入的侧栏与页头）在同样的三个触发面上自己跟上，不经这个登记助手：审核角标另读一次（恢复必读，切回 / 网络恢复距上一次读成满 `STALE_MS`——读失败不算读过；读在途时来的切回 / 网络恢复 / 轮询不另起，恢复必读那一次不看在途）、身份面再探一次（恢复必探，切回 / 网络恢复距上一次探出结论满 `STALE_MS`——探不出结论不算探过；探在途时来的切回 / 网络恢复不另起，恢复必探那一次不看在途；探到确定形态〔有登录身份或信任态〕而与建文档时不同才整页重载，探不出结论与会话已失效不动）、语言在别处切过就整页重载、主题按 `localStorage` 就地重套——后两样只在恢复与切回时核；两条读排到下一个任务——页面的重验读先发；外壳自己发起的整页重载（身份形态或语言变了）走 `reloadShell`：切回 / 网络恢复那一次遇到页面主体里的草稿或开着的模态框就让路、恢复必探那一次不让，让路时文档停在建文档时的身份形态与语言下、下一次回到本页再核；深语义见 `docs/specs/2026-12-27-shell-refresh-on-return.md` §二与 `2026-12-27-shell-staleness-on-success.md` §二；在途去重（两条读各一个在途计数，与 `load` 的 `inflight` 同款，2026-12-27 起）见 `2026-12-27-shell-inflight-dedupe.md` §二；网络恢复也探身份面、判定矩阵与让路见 `2026-12-27-shell-identity-closeout.md` §二。`oauth-consent.js` 有自己的加载器。
- **实体图谱，无图数据库**：实体图谱（`entities` / `entity_relations`，由 dream `entity` pass 产出）直接在关系表上做递归 CTE 邻接遍历，经 `GET /api/graph/entities`、`/api/entities*`、`/app/entities` 页与 `graph_hits` 上下文块供给。此前此处的记忆边图谱——`memory_edges` 写入、dream link pass、`GET /api/graph` 与 Apache AGE / Neo4j 查询投影——已于 2026-12-14 退役（奥卡姆批 C）；`memory_edges` 表留在 schema 里停写不删。
- **tokio 全异步**；rusqlite 经 `on_blocking_pool` 隔离。
- **pdf-extract 钉死 `=0.7.12`**（docs 通道的 PDF 文本抽取）：有意为之——0.x 语义下 minor 升版即破坏性变更，不要规范化回 `^0.7`。
- **ring 0.17**：模型接入设置封存（§9.3）背后的 AEAD 原语——整份设置文档以 AES-256-GCM 封存（12 字节随机 nonce），密钥由 `[security] secrets_key` 主密钥经 HKDF（SHA-256、域分离）派生；JWT / token 原语等其余处保持手写、不引 SDK。
- **rust-i18n 4**：两张 Rust 侧字典（serve `locales/ui.yml` / cli `locales/cli.yml`）走 rust-i18n——字典外置 YAML、`t!` 宏带 zh 回落链、编译期嵌入（无运行时文件读取）。选型理由与 serve/cli 消费形态差异见 §2.5。

### 2.5 人类面的语言协商

两个人类可见面中英双语；Agent 面刻意不动——MCP 工具描述与 REST API 错误消息保持现状语言（明确的非目标）。两条协商链互相独立、不共享偏好存储：

| 面 | 协商链 | 缺省 |
|---|---|---|
| Web UI | `lt-lang` cookie → Header 切换按钮（按钮文案即切换目标：中文界面显 EN、英文界面显 中；写 cookie 后整页 reload）→ 无 cookie 时 `Accept-Language` 自动检测（zh* → zh、en* → en，两者皆无 → 落缺省 zh） | zh |
| CLI | `--lang <zh\|en>` 全局 flag（全部子命令可用）→ `LT_LANG` env | zh |

- 两缺省都等于既有现状——缺省路径零漂移（Web UI 原为中文；CLI prose 以中文为主）。`RUST_LOG` 诊断日志两面保持英文。
- 线上形态统一小写字符串 `zh` / `en`；输入先归一再匹配（`ZH`、`zh-CN` → zh），未知值静默回落各面缺省、绝不报错。`Accept-Language` 解析含 q 值（RFC 7231：裸条目权重 1.0、同权重先出现者胜）。纯 JS 页的自动检测源是 `navigator.language`（浏览器侧），服务端渲染入口读 `Accept-Language`——优先级同构、检测源不同。
- 字典分布：Web UI**页面内容**在 `static/js/i18n.js`——手写 JS 字典（零新 JS 依赖），`t()` + `{name}` 插值；2026-12-29 起字典表按键首段前缀拆成七个 `static/js/i18n-<域>.js` 片段（admin / common / login / memories / nav / review / teams，各导出 `{ zh, en }`、每键独占一行），入口以 `Object.assign` 合并——重复键在运行时无防护，由键集守卫的「跨片段无重复」钉住；**服务端换译段**（壳页 `<title>`/`<html lang>`、登录表单与错误文案）在 `lingtai-server/locales/ui.yml`；CLI 输出在 `lingtai-cli/locales/cli.yml`。三张字典均有键集守卫锁 zh/en 对齐与键数。
- **rust-i18n 4** 承载两张 Rust 侧 YAML 字典——`_version: 2` 单文件双语对照、编译期嵌入，miss → zh 回落 → 键本身；插值占位符 `%{name}`（JS 侧自研 `{name}` 并存，各自在调用点注明）。两个消费方形态不同、各配其并发模型：serve 逐请求多语言，每次查译显式传 locale（`t!(key, locale = …)`——不用全局 `set_locale`，并发请求会互踩）；CLI 进程级单语言，入口一次解析（`--lang` / `LT_LANG` / 缺省）后 `rust_i18n::set_locale` 全局生效。`Lang` 枚举与协商原语（归一化、Accept-Language q 解析）单源在 `lingtai-types::i18n`——rust-i18n 自身不做协商。

## 3. 数据模型（存什么）

数据模型共二十张核心表：§3.1 给出清单、ER 骨架与权威 DDL，§3.2 是迁移账 v1..v32，§3.3 是记忆生命周期与状态机。原始层的生命周期治理（transcripts 保留、记忆 TTL、不可信隔离、到期触发）随提炼线记在 §7.8。

### 3.1 十九张核心表（SQLite DDL 权威形态，PG 同形）

先清单后 DDL。向量存储与 PG 全文索引刻意不在此列（它们可由核心表重建，属派生面）。

| # | 表 | 角色 |
|---|---|---|
| 1 | `memories` | 记忆底账本体（type/scope/status/confidence/sources + TTL 列 + 到期触发两列 + 业务发生时间列） |
| 2 | `memory_versions` | 版本链——每次编辑/状态翻转/回滚都留全量快照 |
| 3 | `transcripts` | Agent 会话原文（dream encode 的原料；租户 `owner` 列） |
| 4 | `events` | append-only 审计流 |
| 5 | `scope_acl` | 显式 per-scope ACL 行（reader/writer/admin） |
| 6 | `dream_state` | dream 水位与判重 memo 的 KV 表 |
| 7 | `gen_cache` | 服务端生成物缓存（遗留——L0 面于 2026-12-16 退役后不再读写；表保留不删） |
| 8 | `users` | 用户账号（超管位、软禁用） |
| 9 | `user_tokens` | 多 token 凭据（只存哈希、逐 token 标签与可选 TTL） |
| 10 | `memory_edges` | memory↔memory 无向边（存量——记忆边图谱 2026-12-14 退役后不再写入；表保留不删） |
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
  last_accessed_at TEXT,          -- 只由真实访问写入（检索命中、有权限的读取 / 编辑）；recency 锚点输入之一（§6.2）
  expires_at TEXT,                -- v21 TTL 列（NULL = 永续；PG 侧 TIMESTAMPTZ）
  trigger_at TEXT,                -- v25 到期触发时刻（NULL = 普通记忆；PG 侧 TIMESTAMPTZ）
  fired_at TEXT,                  -- v25 一次性触发记账（NULL = 未触发；去重键）
  occurred_at TEXT                -- v28 业务发生时间（NULL = 缺值，读出与 since/until 谓词回落 created_at；PG 侧 TIMESTAMPTZ）
  pinned INTEGER NOT NULL DEFAULT 0   -- v30 置顶位（人显式置顶的常驻档——见 §3.6；PG 侧 BOOLEAN NOT NULL DEFAULT FALSE）
);
memory_versions (                 -- 版本链（编辑/审核/回滚全留快照）
  id INTEGER PRIMARY KEY, memory_id TEXT NOT NULL REFERENCES memories(id),
  version_no INTEGER NOT NULL, snapshot TEXT NOT NULL,  -- JSON 全量快照（14 键，含 occurred_at 与 pinned；置顶列落地前的行是 13 键）
  actor TEXT NOT NULL,            -- human:<user> | dream | monitor | retention | webhook | ingest | capture | prospective | anonymous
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
events (                          -- 审计流（append-only；仅两类受控变更 =
                                  --   purge 匿名化 UPDATE：actor / 白名单 user.* 族
                                  --   payload.username → human:purged:<sha8(u)>、错口令行
                                  --   的 ip 键删除、操作者行 payload 内嵌 $.actor → 同款
                                  --   哈希与 $.reason → "purged" 占位（§8.3）——
                                  --   与分级保留白名单 DELETE（§7.8——仅 [events_retention]
                                  --   显式列入的 kind 会被清理；其余 kind 永久保留）；不存在其他 UPDATE/DELETE 路径）
  id TEXT PRIMARY KEY, kind TEXT, actor TEXT, payload TEXT, at TEXT NOT NULL
);
scope_acl (                       -- v6：显式 ACL 行
  scope TEXT NOT NULL, "user" TEXT NOT NULL,
  role TEXT NOT NULL CHECK (role IN ('reader','writer','admin')),
  PRIMARY KEY (scope, "user")
);
dream_state (                     -- v3：KV 水位/memo 表（sqlite TEXT kv / pg 同形）
  key TEXT PRIMARY KEY, value TEXT
  -- （value 两后端皆可空）
  -- 已用键族：enc:o:<owner> 行水位 + enc:o:<owner>:t:<m>:<s> 编码哈希水位
  --   （内容寻址判重）、enc:fail:<owner>:<rowid> 行级失败计数（封顶 3）、
  --   pf:o:<owner>（含 pf:o:team:<name>）画像水位、
  --   lk:o:<owner> 链接水位（存量——link pass 已退役）、ent:o:<owner> 实体水位、
  --   ea:<owner>:<hash16> 判同否决 memo（待判名集 × canonical 集内容寻址——
  --   集不变不重送 LLM）、nm:/mj: 归并 memo（mj:<早者>:<晚者> 的值携代数 +
  --   成员 modified_at 水位）、ug:<簇哈希> 升级否决、
  --   pv:/gv: 晋升/泛化否决、历史遗留的 feedback_cursor（已退役
  --   反馈级的游标，不再写入）、
  --   ingest:<agent>:<path> 增量采集水位（ingest_sched 复用）、
  --   ingest:docs:<abs> docs 通道水位、
  --   oauth:client:{id} OAuth 动态注册记录、
  --   oauth:refresh:<sha256> refresh token 记录（键为 token 的 sha256，30 天 TTL）、
  --   webhook:att:/next:/dead: 投递重试/退避/死信状态、
  --   settings:llm Web UI 模型接入覆盖文档（§9.3）；
  --   遗留键 encode_watermark 为只读迁移残留。
);
gen_cache (                       -- v7：服务端生成物缓存（2026-12-16 随 L0 面退役；
                                  -- 表保留，已无读写方）
  cache_key TEXT PRIMARY KEY,     -- 服务端常量派生（L0 键式样），无用户输入面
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
memory_edges (                    -- v11：memory↔memory 无向边（canonical 存储序；
                                  --   2026-12-14 起停写——保留不删）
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
  to_user TEXT,           to_machine TEXT,   to_agent TEXT,     -- 注入路由键（NULL = 不限定）；
                                  --   to_user 自 v29 起可空——团队池单携带 to_team
  to_team TEXT,                   -- v29 团队池（team:<code> scope 形态；认领把 to_user
                                  --   物化为认领人，to_team 留作池出身标记）
  note TEXT NOT NULL,             -- JSON {state, decisions, next_steps, pitfalls}（键必须齐；
                                  --   各键值 = 字符串或字符串数组）
  docs TEXT NOT NULL DEFAULT '[]',             -- JSON [{name, path?, content}] 定稿快照
  memory_snapshots TEXT NOT NULL DEFAULT '[]', -- JSON [{id, type, title, body, src_scope}] 内联快照
  session_refs TEXT NOT NULL DEFAULT '[]',     -- JSON [{machine, session_id}]
                                                --   （owner 恒=from_user 不存）
  parent_handoff_id TEXT REFERENCES handoffs(id),  -- forward 续交链
  status TEXT NOT NULL,           -- pending | accepted | done | cancelled
  created_at TEXT NOT NULL, accepted_at TEXT, closed_at TEXT
  -- idx_handoffs_inbox(to_user, status) / idx_handoffs_outbox(from_user, status)
  --   / idx_handoffs_team(to_team, status)（v29，覆盖池单支）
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
  name TEXT,                      -- 显示名（NULL = 未填；v27 additive 列——新建即带）
  note TEXT,                      -- 人读备注（NULL = 无；两后端 v15 建表已含——
                                  --   无版本行、无自愈探针）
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
  kinds TEXT NOT NULL DEFAULT '[]',  -- JSON 数组（空 = 全部，prefix.* 通配按点分界）
  enabled INTEGER NOT NULL DEFAULT 1,
  last_delivered_id TEXT NOT NULL DEFAULT '',  -- 投递游标（create 锚定当时最大
                                  --   event id——新订阅从创建时刻起不回放历史）
  created_at TEXT NOT NULL
);
conflicts (                       -- v22：矛盾裁决队列
  id TEXT PRIMARY KEY,
  owner TEXT NOT NULL,
  kind TEXT NOT NULL CHECK (kind IN ('on_write_suspect','audit_unverifiable')),
                                  -- 两类：on_write_suspect = encode 内挂横向对账钩子的
                                  --   新条嫌疑（唯一现行生产者）；
                                  --   audit_unverifiable = 抽查 pass 退役（2026-12-15）前
                                  --   的不可验证兜底（已退役 feedback pass 的隔离存量行
                                  --   照留）——该类现已无生产者，存量行照读（§8.2）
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
- 向量行的内容哈希（2026-12-23 起）：每个向量行记得自己是给哪一份内容算的——SQLite 旁表 `mem_vec_hash(memory_id, content_hash)`（v31；vec0 虚表加不了列），PG `memory_vectors.content_hash` 可空列（其 v32）。哈希 = 该行 `title`（NULL 当空串）+ 空行 + `body` 原样的 sha256——2026-12-29 起新写入的行在它前面再拼上嵌入模型指纹（去尾 `/` 的地址 + `|` + 模型——文档向量只由这两样决定；`dims` 不进指纹：库内向量维度在开库时定死、同一地址同一模型只有一种维度，而设置页保存会把它从「未配」翻成显式的库维度，不该被当成换模型；`query_prefix` 只在查询侧、不进）和一个换行；PG 的掉队扫描在 SQL 里用核心函数镜像两个算式（正文不出库），SQLite 按 id 游标分块取哈希表、在连接锁外逐行重算（每块一个快照——块之间被改写的行留给下一轮重判）。两道消费：①重嵌落库是条件写——读行与落库之间隔着一次嵌入调用，该行此刻的 title / body 与读到的不逐字相同（被改写、被删除）就不写，后写者自己的重嵌才是正解——PG 是单条语句、按语句快照判定，快照之后才落的内容写仍可能被先写者的向量盖回，但那份向量带的是旧内容的哈希、下一轮回填就重算；PG 的文本比较走库缺省 collation，只要它是确定性的（缺省如此）就是字节相同；②回填除了补缺行，还重算掉队向量——存的哈希既不是该行当前内容按现行指纹算的、也不是只认内容的旧算法哈希的行。带指纹的行换了指纹就掉队，所以**换嵌入模型**（地址 / 模型任一变）让全部带指纹的向量掉队、调度器的下一轮用新模型把全库重算一遍（一轮算完，期间别的回填答 busy——这场重算的刹车是下面的系统性失败短路）；2026-12-29 之前写入的行记的是只认内容的哈希，不因指纹掉队——来历不明、只在内容变了时重算——直到一次 `lingtai embed --force` 把它们换成带指纹的哈希，此后同样自愈。没有哈希的向量行（哈希列落地前写入的、直接种出的）来历不明，回填不动——要全库重算用 `lingtai embed --force`（它走同一个落库口，向量落下了才计入 `embedded`）。
- 段向量（transcript 检索通道，§6.6）：SQLite `transcript_vec` vec0（v23）；PG `transcript_vectors` + HNSW（其 v23）。向量行只对在场且未清理的段行写——采集联动与回填共用同一个「只写活行」的写入口：手里的旧记录若按旧 id 写回会凭空造出占位行，SQLite 形态下整批底账解码随之失败。缺行回填按 id 游标分页、从不覆盖已有向量；覆盖是 `lingtai embed --force` 的事（段向量没有哈希，换模型在这里对回填不可见——只有 `--force`）。
- 回填各轮（`[search] backfill_secs` 调度器、`POST /api/admin/embed-backfill`、`lingtai embed --force` 的逐步调用）带两条进程内状态。**毒行按轮退避**：嵌入恒失败的行（正文被端点拒）按失败次数跳轮再试（1、3、7……轮，`2^fails − 1`，封顶 63），等待期间计入 `backoff` 而不是 `errors`，只有前三次被拒记 `warn`、之后降 `debug`；端点类失败（宕机、超时、5xx、限流、鉴权、维度守卫）不进账、每轮照旧重试——宕机多久，恢复后都不多付一轮；**系统性失败短路**（2026-12-29 起）：与这一行无关的失败——store 的维度守卫答 `VectorDimMismatch`（换了个维度不同的模型）、401 / 403 / 404 / 429——计一次 `errors`、打一条带原因的 `warn` 就带着 `aborted = true` 的报告返回：余下的缺行、掉队扫描、会话段都不试、也不记账（下一轮照常）。它是换模型触发全库重算的刹车——没有它，每轮对全库各调一次嵌入、再各失败一次。5xx / 408 / 链路错误及其它失败可能挑内容，照旧逐行——但整轮共用一个「连续失败」计数（**连续失败刹车**，同日起）：连到第 5 次这样的失败（内容被拒不计入、一次成功清零、退避跳过的行不动它）也打一条带原因的 `warn` 就同样早退（`aborted = true`、不记账、不剪账）——没有它，新端点对每一行都回 5xx 或挂住时，全库每行各付一次调用、一次满额超时，单飞锁期间不放；账按 memory id / transcript id 记、嵌入成功即销、不带 `force` 的手动回填与换 embedder 先清账、本轮没再列出的行轮末剪掉、重启即忘、强制重嵌不走它（那是人的显式动作）——调度器每轮不再为每条毒行付一次嵌入调用与一条 `warn`。**进程内单飞**：一把进程内互斥锁同时守 `backfill_embeddings` 与 `reembed_step`，拿不到锁的调用方立即得到计数全 0、`busy = true` 的报告（REST 对非 `force` 映射成 409、对 `force` 映射成 200 + `busy` + 原样回传的游标；调度器那一轮只是不打日志），调度器与 CLI 撞车不再对同一掉队行各嵌一次——锁的粒度是进程，单写者守卫本来就只允许一个 serve。两后端的游标分页（`memory_ids_after` / `transcripts_without_vector` / `unprocessed_transcripts`）恒为 `id > $1`、`None` 绑空串（id 是服务端生成的 ULID，不会为空）：此前的 `(?) IS NULL OR id > ?` 形态让两个规划器每页都从头扫索引，SQLite 侧由 `EXPLAIN QUERY PLAN` 守卫钉在 `SEARCH … USING INDEX`。
- PG 全文（v9，pg_search 专属）：`idx_memories_bm25 ON memories USING bm25 ((id::pdb.literal), (title::pdb.jieba), (body::pdb.jieba), type, scope, status, created_at)`——`id::pdb.literal` 为 tiebreaker，过滤列一次配齐（paradedb 每表仅一个 bm25 索引）。tantivy 逃生舱模式跳过 DDL 但版本账照记 9，中途切 pg_search 由 connect 自愈补建。段索引的对应物是 **PG 专属 v24** `idx_transcripts_bm25 ON transcripts USING bm25 ((id::pdb.literal), (content::pdb.jieba), owner, untrusted, session_id)`——同款仅 pg_search 规则；sqlite 段 BM25 形态恒走门面 tantivy `TranscriptIndexer`。

### 3.2 迁移账 v1..v32（PG 链 v1..v33——PG 专属的 v9/v24 只落该侧；v10 起重新对齐，v25 起 PG 链再领先一步）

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
| v19 | webhooks 事件外发订阅表——url/secret/kinds JSON 数组（空 = 全部，`prefix.*` 通配按点分界）/enabled/last_delivered_id 投递游标（列语义见 §3.1 DDL）；纯增量零回填 |
| v20 | transcripts 加 `purged_at` tombstone 列（语义见 §7.8 保留块） |
| v21 | memories 加 `expires_at` TTL 列 + `idx_memories_ttl` 部分索引（语义见 §7.8 TTL 块） |
| v22 | transcripts 加 `untrusted` 标记位 + conflicts 矛盾裁决表（语义见 §7.8 不可信隔离块与 §8.2） |
| v23 | transcripts 段向量虚表 `transcript_vec`（sqlite-vec vec0、cosine——transcript 检索通道的 sqlite 向量路；可重建缓存、`IF NOT EXISTS` 幂等）。**PG 侧同形落其 v23**——`transcript_vectors` + HNSW 索引，同构。段 BM25 索引是另立的 **PG 专属 v24**（`idx_transcripts_bm25`，SQLite 链不记账——v9 先例的双后端独立版本号；段 BM25 的 sqlite 形态恒走门面 tantivy TranscriptIndexer） |
| v24 | users 加 `display_name TEXT` / `email TEXT`（NULL = 未填——Web UI 用户档案面）。v8 建表已含两列（新库直达终态），但 v16 重建 users 表（token_hash 搬出至 user_tokens——SQLite 不能 DROP 内联 UNIQUE 列被迫整表重建）的 `users_v16` 形态不含两列，全链迁移后列被吞——本步在链尾兜回（v20 的 column_exists 守卫同款，幂等：列在场即空转）。**PG 侧同形落其 v25**（双后端独立版本号，v9 先例） |
| v25 | memories 加 `trigger_at` + `fired_at`（到期触发记忆——触发时刻与一次性记账列，v21 TTL 的镜像：到点浮现 vs 到点消失）+ `idx_memories_due` 部分索引（`WHERE trigger_at IS NOT NULL AND fired_at IS NULL`——只索引挂账未触发行，`idx_memories_ttl` 部分索引门先例）。**PG 侧同形落其 v26**（双后端独立版本号——sqlite v24/PG v25 已被用户档案面占用，故本侧 25、PG 侧 26） |
| v26 | events 加 `(kind, at)` 复合索引 `idx_events_kind_at`（分级保留 DELETE 的 kind 等值 + at 范围谓词走索引）。**PG 侧同形落其 v27**（双后端独立版本号——PG 的 v26 即本账的 v25，故再让一位） |
| v27 | scope_meta 加 `name TEXT` 显示名列——团队 / 项目 scope 的人读标签，管理面维护，是 Web UI 各处范围标签（清单、详情页、选择器）的单源。纯加列、零回填、`column_exists` 守卫幂等。`note TEXT` 没有独立版本行：两后端的 v15 建表已含（也无自愈探针）。**PG 侧同形落其 v28** |
| v28 | memories 加 `occurred_at` 业务发生时间列（PG 侧落 v29）——这条记忆所述的事发生或被得知的时刻；RFC3339，NULL = 缺值（读出与 `since`/`until` 谓词回落 `created_at`）。纯加列、零回填、`column_exists` 守卫幂等；不建索引。 |
| v29 | handoffs 加团队池形态（PG 侧落 v30）：`to_user` 去 NOT NULL（可空——池单改携带 `to_team`）+ `to_team` 列（完整 `team:<code>` scope 形态）+ 覆盖池单支的 `idx_handoffs_team(to_team, status)`。SQLite 走 v16 式表重建（ALTER 去不掉 NOT NULL；既有十六列清单一个不落、单事务、`column_exists(to_team)` 守卫幂等）；PG 是一对普通 ALTER。v13 基线本体两后端同落新形态（新库直建新形态，自愈探针重放同形）。存量行全有 `to_user`——零漂移。 |
| v30 | memories 加 `pinned` 置顶位列（PG 侧落 v31）——人显式置顶的常驻档（见 §3.6）：SQLite `INTEGER NOT NULL DEFAULT 0`、PG `BOOLEAN NOT NULL DEFAULT FALSE`。纯加列、零回填、`column_exists` 守卫幂等（仿 v28——新库基线建表已含该列，自愈探针重放同一 ALTER）；存量行取缺省 0——零漂移；不建索引。 |
| v31 | 向量内容哈希（PG 侧落 v32）：SQLite 建 `mem_vec_hash` 表（`memory_id` 主键、外键级联删、`content_hash`），PG 给 `memory_vectors` 加可空列 `content_hash`。纯建表 / 加列、零回填——存量向量行不带哈希、按来历不明处理；`table_exists` / 列探针守卫幂等；purge 不必改（外键级联）。语义见 §3.1「向量与索引存储」。 |
| v32 | 一次性登录码（PG 侧落 v33，2026-12-31）：两侧建 `login_codes` 表（`id` ULID 主键；`code_hash` UNIQUE——只落 SHA-256、码明文不出库；`username`——不叫 `user`，PG 保留字；`cookie_value`；`path_prefix`；PG 侧 `expires_at`/`used_at`/`created_at` 为 TIMESTAMPTZ；`used_at` 非空即焚）+ 部分索引 `idx_login_codes_open`（未焚行）。纯建表、零回填；`table_exists` / 探针守卫幂等。消费面：签名 URL 登录码换发（§9.1）与 `POST /api/users/{u}/login-code`。 |

SQLite 用 `PRAGMA user_version`，PG 用 `schema_migrations` 表（无宏，手写迁移）。

**自愈规则**——connect/open 时版本账 ≥N 而表/列/索引缺失 → info 日志 + 幂等补建（数据不恢复）。事务形态两后端不同：PG 侧凡多语句重放（表连同其索引）都在单事务内；SQLite 侧只有 v11/v13/v14 在探针处显式包 BEGIN/COMMIT（v5/v10/v16 在各自迁移步函数内部持有事务，单语句补建无需包裹）：

- v4/v5 向量表（PG `memory_vectors` + HNSW / SQLite `mem_vec`）：表探针缺失即补建**空表**——向量是可重建缓存，`lingtai embed` 回填。SQLite 侧连带清掉 `mem_vec_hash` 的哈希行（全库向量回到「来历不明」，与 PG 重建空表同态）。
- v6 scope_acl / v12 project_team：表探针缺失即以单条幂等语句补建空表——ACL 行与 project→team 映射不恢复（重授 / 重配）。v7 gen_cache 的自愈块已随 L0 面移除（2026-12-16）：表已停用，无任何读写方。
- v8 users：仅补建**空表**——账号行不恢复；超管经 `POST /api/users` / UI `/app/users` 重建账号。
- v11 memory_edges（含 `idx_edges_dst`）：表与索引一同重放；边表**被 DROP 后**自愈补建为空表——存量行不恢复，也不再有新行写入（link pass 已退役）。
- v13 handoffs（含收/发件箱双索引）：表与索引一同重放；交接单不恢复——活跃单丢失即放行失效，受赠人重新要单。
- v14 entities / entity_relations：既有实体与关系不恢复——只能靠后续新抽取的记忆重新积累（实体水位已过，同下文 v18 别名情形）。
- v15 team_members/scope_meta：成员行/档位行丢失不恢复——重授 / 回缺省 internal（档位行丢失回落 internal 是向开放方向回退，属可接受的自愈语义）。
- v16 user_tokens：表探针缺失或 users.token_hash 列残留 → 重放 v16 迁移步收敛形态；令牌本身不恢复（受影响用户重新 login / 重发 token 即恢复，与 v8 空表重建同族）。
- v17→v18：（已无 v17 存量库可升级——截断后中间态库一律拒绝，剩下的只是结构探针）v18 entity_aliases 表探针缺失即重放 CREATE 自愈（单条幂等语句，双后端——别名映射本身不恢复：实体水位已过，行只能靠后续新抽取重新积累）。
- v9 pg_search 形态：`idx_memories_bm25` 缺失即校验重建（BM25 通道硬依赖；tantivy 逃生舱不探测）。段索引的同胞——PG 专属 v24 `idx_transcripts_bm25`——走同款索引在场探针并重建。
- v10：owner 列缺失或两索引任缺即单事务重放（列缺才 ALTER、索引恒跑，防「半愈」态）。
- v27 scope_meta.name（PG v28）：列探针缺失即重放 additive ALTER（行数据不动）。
- v28 memories.occurred_at（PG v29）：同款——列探针缺失即重放 additive ALTER（行数据不动；补列恒 NULL = 发生时间回落创建时间）。
- v29 handoffs to_team（PG v30）：列探针缺失即重放迁移——PG 重放 additive ALTER、SQLite 重放 v16 式表重建（两侧行数据不动；补回的 `to_team` 为 NULL，即定向单）。
- v30 memories.pinned（PG v31）：列探针缺失即重放 additive ALTER（行数据不动；补回的 `pinned` 取缺省 0，即未置顶）。
- v31 `mem_vec_hash`（PG v32 `memory_vectors.content_hash`）：表 / 列探针缺失即重放 v31 补建——补回的是空表 / 全 NULL 列，既有向量行自此按「来历不明」处理（回填不动；要全库重记哈希用 `lingtai embed --force`）。
- v32 `login_codes`（PG v33）：表探针缺失即重放 v32 补建——补回的是空表（码天然短时效，无存量可保）。
- v17 `user_tokens.expires_at` / v20 `transcripts.purged_at` / v21 `memories.expires_at`（含 `idx_memories_ttl`）/ v22 `transcripts.untrusted` + conflicts 表 / v23 段向量（SQLite `transcript_vec`、PG `transcript_vectors` + HNSW）/ v24 users 档案列 `display_name` / `email`（PG v25）/ v25 `memories.trigger_at` + `fired_at`（含 `idx_memories_due`；PG v26）：列探针缺失即重放 additive ALTER，表探针缺失即重放 CREATE——行数据不动（补回的触发列为 NULL，即该行回落为普通记忆；补建的向量由索引联动回填）。
- 探针粒度是「表在场」或「列在场」：表在场而索引被单独 DROP 的不会被重建（`idx_edges_dst`、`idx_handoffs_*`、`idx_memories_ttl`、`idx_memories_due` 皆然）——只有 v10 探测自身索引，外加 v9 下的 pg_search 一对。
- **无探针**（下列位置的对象被 DROP 不自愈）：SQLite v26 / PG v27 的 `idx_events_kind_at` 索引；PG 的 users 档案列（其 v25）；两后端的 `scope_meta.note`。
- v_scope_visible：任一引擎探针见视图缺失即在 connect 幂等（重）建——不拨版本账（视图是结构，非迁移历史；四通道语义与等价锁见 §4.7）。

**迁移链截断（未发版裁定）**——项目从未发过版本，不存在需要兼容的外部存量库。PG 侧当时的 27 步历史链（v2-v28）废除：新库走**单步全量基线**（全部表终态建表 → 幂等 `ADD COLUMN IF NOT EXISTS` 列归一 → 全部索引，记账为单行 `SCHEMA_VERSION`）。SQLite 侧折叠为**同款两段式**：两道拒绝门之后仅剩两态可达——`user_version = 0`（新库）一次跑 DDL 全形 + 幂等初始化全序列（历史上逐步的 `version < N` 门对新库是死门，折叠中删除；各步语义存于对应 `MIGRATE_vN` 文档注），`user_version = SQLITE_SCHEMA_VERSION`（现役）走结构自愈。自愈段不再触碰版本账（结构修复属运维面，与迁移历史解耦）。任何中间版本库由下方最低版本门拒绝，不再升级。

版本守卫双向：`user_version > SCHEMA_VERSION`（更新库）拒绝打开；`0 < user_version < SCHEMA_VERSION`（历史中间态库）截断后同样拒绝——两个方向都绝不静默改写版本账。

### 3.3 记忆生命周期与状态机

![记忆生命周期与状态机](images/memory-lifecycle.zh-CN.svg)

状态机一句话：新建写入落 **pending**，经人工批准达 active（被门的 upsert-by-source 分支除外——§5）；dream 产出直接 active（encode 的写入时校验留下的候选除外）；自 active 起，Rewrite 软失效联动把旧 source 条目推入 **conflict** 待人裁（横向对账的 new_suspect 则在写入时即以 **conflict** 落行），merge/upgrade 对账归档被取代的原件（置顶原件不被自动归档——§3.6），人工归档是终点——每次翻转都留版本链快照，任意历史状态可回滚到达。

- **机器写入的生效规则**：REST save / MCP `memory_add` 先落 pending（仅经人工批准或自动审政策到达 active，§7.3）；dream 管道产出自动批准、直接 active（写入时校验留 pending 的条目除外——§7.4）；upsert-by-source 新 source 分支是其余写入面中唯一可直落 active 的一条（全景见 §5，require_approval 门禁见 §5.2）。
- 每次编辑（PATCH）、状态翻转（status）、回滚（rollback）都追加 memory_versions 快照；actor 记录身份（人是 `human:<user>`；系统写入方为 `dream` / `monitor` / `retention` / `webhook` / `ingest` / `capture` / `prospective`；被拒的凭据记 `anonymous`）。快照是 14 键 JSON 对象（原 13 键加 `pinned`——置顶位，只由人定下；置顶列落地前的快照是 13 键，回滚时保留该行置顶现值；`occurred_at` 列落地前的快照是 12 键，读回回落 `created_at`）。
- **as-of 读**：既有 GET 上的 additive REST 参数 `GET /api/memories/{id}?at=<RFC3339 必须带时区>` 从链上重建 **T 时刻的行形态**——
  - 直取第一条 `at > T` 的快照（不重放；快照 N「第 N 次变更前状态」不变量在回滚下保持，as-of 跨回滚正确）；
  - 响应带 additive 键 `as_of`（回显归一 T）/ `as_of_version`（命中快照的 version_no，当前行 JSON null）；
  - quiet 读不触 last_accessed_at；无 `at` 时与现状 GET 逐字节一致；
  - 完整参数/错误语义与已知边界（last_accessed_at 排除 / 时钟回拨序）见 [docs/api.zh-CN.md](api.zh-CN.md) §1。
- **Graphiti 语义对齐（如实）**——对照 Zep/Graphiti 的 bi-temporal 模型：
  - 灵台 as-of 答的是**「T 时刻这条记忆长什么样」**——system-time 单轴 + 变更序（快照链行形态重建）；
  - conflict/archived 记忆的链上快照 `at` ≈ Graphiti 的 `invalid_at`（软失效不删行——conflict/archived 是状态翻转，翻转前形态仍在链上）；
  - **检索面历史回看通道（2026-12-31 三轮 G2）**：`as_of` 参数（REST `/api/search` + MCP `memory_search`，与 `since`/`until` 互斥）回答「T 时点检索面能看到什么」——可见集放宽为 active|conflict|archived（pending 仍不放），且只回行时间 ≤ T 的行（折叠进 `TimeRange` 链）；不带 `as_of` 的默认面仍逐字节仅 active。wire 先例：上面的单条 `?at=`；业界对标：Graphiti 的 `SearchFilters` 区间过滤；
  - 灵台仍**不宣称**自动的 business-time 有效期「T 时刻哪些事实为真」：逐行有效期区间与 `invalid_at` 失效边仍属递延的独立线——`as_of` 是显式回看通道，不是自动有效期过滤；
  - 边级双时间列同样递延（entity_relations 只有 created_at——灵台把变更史建模在行级快照链非边属性，形态差异如实记）。

### 3.4 时间区间比较语义（`TimeRange`）

`since`/`until` 查询参数（记忆列表与检索）归一为 **业务发生时间 `occurred_at` 上的闭区间**（缺值行回落 `created_at`——谓词写作 `COALESCE(occurred_at, created_at)`；非 `modified_at`——后者受审核/touch 干扰）。每界必须 RFC3339 **带时区**；解析归一成 UTC 定宽形态 `YYYY-MM-DDTHH:MM:SS.nnnnnnnnnZ`（chrono `SecondsFormat::Nanos`——与两后端写 created_at 的形态同款），跨时区偏移表达同一时刻的入参折叠为同一字符串，且**字典序 = 时间序**：SQLite 把界串按 TEXT 直比下推；PG 经 `since_dt`/`until_dt` 绑定 `DateTime<Utc>` 对 TIMESTAMPTZ 原生比较。唯一的不对称在亚 µs：PG TIMESTAMPTZ 只有微秒分辨率（sqlx 编码向下截整），故**下界**的亚 µs 分量**向上取整到下一 µs**——floor 会放松下界（界下 sub-µs 滑窗内的行被 PG SQL 路误含、而 SQLite 字典序路正确排除，两后端分歧），ceil 则对 µs 对齐行（PG 侧 created_at 恒 µs 对齐）与 ns 精确比较逐 case 同判，且对 µs 对齐入参幂等。上界保留 ns 全精度——floor 对上界只是收紧、与字典序同向，两后端本就一致。方言 IR 的另一处时间面是审计浏览（`build_events_where`，§2.1 L0）：其 `at` 区间为**左闭右开 `[since, until)`**，不同于记忆面的闭区间。

### 3.5 业务发生时间（`occurred_at`）：派生规则与已知边界

`memories.occurred_at` 是这条记忆所述的事发生（或被得知）的时刻；`created_at` 仍是行入库的时刻。列可空、纯加列（零回填）：缺值的行读回 `created_at`，§3.4 的 `since`/`until` 谓词按 `COALESCE(occurred_at, created_at)` 判它。

**写入面——两态、一个归一点。** `NewMemory.occurred_at` 为 `Some` = 设值（在 `MemoryService::add` 归一——与 `expires_at` / `trigger_at` 同一个归一块，覆盖 REST save、MCP `memory_add`、upsert-by-source 的 create 分支与 dream），`None` = 缺省（插入取创建时刻；更新保留库内值——两后端都是 `COALESCE(?新值, occurred_at)`）。编辑面（PATCH 与 upsert-by-source 的 update 分支）在 handler 归一，沿「update 路径 store 不再归一」的既有口径。畸形值答 400——**空串算畸形、不算缺省**（不同于 `trigger_at` / `fired_at` 的「空串 = 没给」）；`null` 等于缺省。回滚把它与其余入快照的键一并还原（列落地前写入的 12 键快照保留该行现值）。

**各写入面怎么取**

| 面 | 新行的 `occurred_at` |
|---|---|
| REST `POST /api/memories`、MCP `memory_add` | 请求里的可选键（RFC3339 带时区）；`memory_add` 拆分抽取出的每一条继承请求值；缺省 = 创建时刻 |
| PATCH | 传 = 设值；不传 / `null` = 保留 |
| upsert-by-source（本家 mirror 导入） | update 分支：不传 = 保留；create 分支：缺省 = 创建时刻 |
| dream encode | 会话行的 `at` |
| dream upgrade | 簇成员里最早的一个 |
| dream promote（复制、泛化）、`memory_edit` / `memory_deprecate` 提案行 | 继承原件（讲的是同一件事） |
| dream profile | 不设 |
| 导出 / mirror 导入 | frontmatter 的 `occurred_at:` 仅在发生时间 ≠ `created_at` 时写 |

**已知边界**

- 经 data-only 拷贝、旧备份还原、或源里不带发生时间的导入（列落地前的导出、他牌格式）进来的行没有发生时间，回落创建时间——日期 = 入库日。
- 整会话 hook 采集的行，`at` 是会话结束时刻（服务端墙钟），长会话的发生时间偏晚。
- 记的是**被告知的时刻**。正文里的显式日期与告知时刻不同的不在范围（记为欠账：正文事件时间抽取）。
- `COALESCE` 谓词不走单列索引；pg_search 路上的时间条件大概率不再下推进段扫描、改为取出后过滤（推断，未实测）——功能不变。
- 相对时间窗（「上个月」）按服务端当前时刻换算，对回填语料（会话在几个月前）会筛空——换轴的直接后果；语料的事件时间离今天越远，效应越大。
- 提案行（`memory_edit` / `memory_deprecate`）取目标的值；目标本身是回落行时取回落值。
- 精排的日期段、`cross_check` 与 StaleBench 仍按 `lt:t:` 指针回溯取事件日期，与改读列的 `--qa-context-date` 不再同源。
- 客户端 / serve 版本偏差：旧 serve 会静默丢弃新客户端发来的 `occurred_at` 键，新客户端读旧 serve 得到 `""`——先升 serve（见 [deployment.zh-CN.md](deployment.zh-CN.md) §4.3）。

### 3.6 置顶记忆档（`pinned`）：规则与已知边界

`memories.pinned` 是人置顶的常驻档——逐行旗标，每次会话启动注入该行全文（会话启动 hook 的置顶段，见 [integrations.zh-CN.md](integrations.zh-CN.md) §3.1）。列是纯加法布尔（SQLite v30 / PG v31；存量行取缺省 false——§3.1/§3.2）。**置顶只认人的显式动作**：Agent 面看得见它（记忆 DTO 恒带 `pinned`）但置不了——MCP `memory_add` / `memory_edit` / `memory_deprecate` 都不带 `pinned` 入参——置顶走 REST `PATCH /api/memories/{id}`、CLI 动词（`lingtai memory pin` / `unpin` / `pinned`）或 WebUI。Agent 手里有 `LINGTAI_TOKEN` 时可以像任何集成一样调 REST 面——与今天所有 REST 写面是同一条边界。

**写入面——两态。** `pinned` 与 `occurred_at` 同款双态：传 `true` / `false` = 设值，不传 = 更新保留库内值（插入取 false）——两后端同一个 SET 槽位 `COALESCE(?新值, pinned)`。

**各写入面怎么对待置顶位**

| 面 | 该行的 `pinned` |
|---|---|
| REST `POST /api/memories`（save）、MCP `memory_add` | 不可写——新行恒不置顶 |
| PATCH | 请求里的可选键：传 = 设值、不传 / `null` = 保留（只带 `pinned` 一个键的 PATCH 也是一次编辑——链上快照、reason `edit via PATCH`） |
| upsert-by-source（本家 mirror 导入） | create 分支：传 = 设值、缺省 = false；update 分支：传 = 设值、不传 = 保留 |
| MCP `memory_edit` / `memory_deprecate` | 不加入参（wire 冻结）；返回的 DTO 带该位 |
| dream 新产出（encode / upgrade / promote / 泛化） | 不设——dream 从不置顶 |
| dream 画像 upsert | 保留（整行覆盖写法写「保留」缺省）：置顶画像行的正文照常随画像轮演进 |
| 状态翻转（`set_status`、提案应用、人工归档） | 保留——旗标随行；归档 / conflict / 过期的置顶行不注入（取数带 `status=active`）；恢复 active、或过期行续期后即回归 |
| 导出 / mirror 导入 | frontmatter 的 `pinned: true` 仅置顶时写——仅此格式读回 |

**治理与 dream 的豁免。** 置顶是人定下的常驻决定，自动线在它面前停下：

- 置顶目标上的提案不自动应用：自动审的域门槛（`in_auto_domain`）排除置顶目标——`memory_edit` / `memory_deprecate` 与 REST 两条提案路由即使在开着自动审的个人库里也留 pending，与团队 / 项目库、procedural 同类（两个工具的 description 带 "Pinned memories, team/project libraries and procedural memories always need a human reviewer."）。人审通过后的应用保留置顶位（SET 清单不含 `pinned`）。应用本身带前置条件：Web UI 三个批准入口（详情页、审核页单条、审核页批量）都带上确认框里渲染的目标置顶态（`expected_target_pinned`；批量的键只对「批准在途提案」的条目生效），自动审恒带「未置顶」——存储层在 apply 事务内比对（读后比对、同款条件下沉目标 UPDATE 的 WHERE、0 行臂重读区分过期与归档），REST 面不符答 409、自动审面留 pending。三道互为纵深：READ COMMITTED 下 UPDATE 之前取的行锁（版本快照的 `SELECT … FOR UPDATE`）等并发写者提交后取回已提交的行版本，WHERE 条件在其上评估——关掉读后到更新之间窗口的正是这一道（读后比对用的是取锁之前的快照；另两道在单进程下不可达）。
- dream 不自动归档置顶行——三个归档点都不动它：等价对归并整对跳过（两行都不归档、不计数，稳态每轮安静——debug 日志一条是唯一痕迹）；cross_check 的 supersede 在旧条置顶时降级为 new_suspect（来源不对称门之后的第三道门——新条进人审、旧条不动）；upgrade 的同轮对账跳过置顶原件（debug 日志，处置同非 episodic 目标）。
- 不豁免：会话记录 Rewrite 的软失效联动照常把置顶的旧 source 行推入 **conflict**（来源被证明有变，常驻内容也不该继续注入——恢复 active 后置顶位回归）。

**会话启动注入与预算。** hook 只注入本人 `personal:<user>` 的置顶 active 行（团队 / 项目 scope 的置顶列表可见、不注入），全文、排在画像段之前；画像取数随即带 `--exclude-pinned`——置顶的 user 型只在置顶段出现一次、不占画像名额（置顶段为空时不带旗标——版本混用窗口不会让置顶行反而从上下文消失）。零噪音契约：没有置顶就没有置顶段——hook 输出与无置顶档形态逐字节相同。预算：每次至多取 50 条、总量 6000 字符、单条正文超 800 字符截断并给 memory_get 指针；装不下的置顶尾部一行告知。检索排序不看 `pinned`——置顶是常驻、不是相关。每次置顶 / 取消都进版本链（回滚能恢复置顶位）。

**已知边界**

- 团队 / 项目 scope 的置顶不注入（只注入会话所在 scope，与画像同规则）。
- 置顶条数没有硬上限——只有预算约束；超出的每次会话一行告知。
- 单条超 800 字符截断（全文离一次 memory_get 不远）。
- 置顶画像行的注入正文随画像轮变化（置顶画像 = 全文常驻，不是冻结）。
- Agent 申请置顶的通道没有——Agent 能做的是提出内容（`memory_add`），置不置顶由人定。
- WebUI 已有置顶面：列表页行内开关与「只看置顶」筛选、详情页开关与头部置顶 tag，审核面待审/矛盾两段带「置顶行 / 目标已置顶」标记。详情页对在途提案行带「提案 / 目标已置顶」tag、批准确认点明目标与置顶态（目标置顶转 danger；目标置顶位随提案行自身返回——单条 GET 缺省路径经目标的 quiet 读回填 `proposal_target_pinned`，详情页不回查目标行、不触其 recency，弹框前静默重读一次提案行（`GET /api/memories/{id}?quiet=true`——不刷提案行自身的 `last_accessed_at`；2026-12-30 起，此前是响读）；批准请求随后带上确认框据以渲染的置顶态作前置条件（在构造弹框文案的同一段同步代码里快照），409（重读到确认之间目标被置顶）时提示并重读本行，由用户重新裁决），人工裁决队列左右栏对置顶的一侧带「置顶行」tag（批 N 二级，`docs/archive/specs/2026-12-17-webui-pinned-followups.md`；quiet 回填，`docs/archive/specs/2026-12-18-pinned-quiet-backfill.md`）。置顶也走 CLI / REST 面。动作按钮按请求者的角色出 / 不出（2026-12-30 起）：**角色位由服务端按请求者算好随行下发**（记忆 DTO 的 `viewer_role`——与判权同一份 `role_for`、同一份 guard 快照；列表逐行算、不加查询），前端不复制角色判定——审核页行内裁决与勾选框、详情页的批准 / 禁用 / 恢复 / 回滚要 admin，编辑 / 置顶要 writer，按钮不出的位置给一句权限说明（旧服务端键缺席 = 放行显示，与此前一致）。记忆列表页另按 DTO 的 `proposal_applied` 给归档的提案行标「已应用 / 未应用」（服务端在归档 × 带指针的行上逐行读一次版本链；详情页另读版本链）。
- 镜像重导入遇到正文未变的既有行整条跳过（既有的 no-op 早退）：文件里的 `pinned` 不会在这一步改到已存在的行；往新库导入不受影响。
- 版本链里置顶与取消置顶的 reason 沿用 `edit via PATCH`（不另起常量）。
- 版本混用下置顶段只是不出现或为空（旧 hook 没有置顶段；旧 CLI 报不认识的子命令；旧 serve 忽略 `pinned=`、客户端二次过滤后为空）——画像段行为不变；升级后重跑 `lingtai install claude-code` 即恢复。

## 4. 身份与访问（怎么进·门）

访问控制两半：**你是谁**（认证——五种逐级形态，§4.1–§4.5）与**你能看什么**（scope 命名空间、行级过滤谓词、ACL/档位管理面——§4.6–§4.8）。四种登录形态逐级叠加；OAuth 授权层骑在其上、签发第五凭证通道。每一步升级都是可选的——前一世界的行为逐字节保持。下图承载门链：请求进来到凭证通道、再到 `/mcp` 工具层授权：

![认证与身份门链](images/identity-gate.zh-CN.svg)

### 4.1 五认证形态与凭证通道

实现归属：四个带凭证形态的供给面住在 `lingtai-identity`——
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
| 多用户（账号入库） | users 表（超管经 `POST /api/users` / UI `/app/users` 建号；旧 `[auth]` 见表下注） | token → **user_tokens** `sha256` 等值查 JOIN users（`disabled_at IS NULL`；另滤 `expires_at` 空或未过期）→ username；`is_admin` = 超管旁路；禁用行即时失效（该用户全部 token 一并失效） |
| LDAP 登录 | 企业 LDAP/AD（`[auth.ldap]`，直绑 `dn_template` / 服务账号搜索 `user_base`+`user_filter` 两形态） | username+密码 → LDAP bind 验证 → **JIT 建号**（恒非超管）或既有同名号 → 发一枚 token 入 user_tokens；身份权威归 LDAP 密码——不区分建号来源 |
| OAuth（授权层，非登录形态） | 叠加上述形态的 `[auth.oauth]` | 浏览器 authorize+同意页 → JWT HS256 作**第五凭证通道**（§4.5） |

旧 `[auth]` 注：该段已移除——tokens/admins 等旧键 TOML 解析层即拒；两个合法子键（`ldap` / `oauth`）皆缺的 `[auth]` 段（即空段）仍走启动报错附迁移指引。

通道与凭据语义：

- **三通道**：`Authorization: Bearer <t>` / `X-Lingtai-Token: <t>` 头；浏览器登录手势 = 一次性登录码（#20 签名 URL 裁定）：管理员按用户签码（`POST /api/users/<用户名>/login-code`，短时效 + 一次性 + cookie Path 限定），浏览器任意页 `?code=<c>` 一次即换 **HttpOnly SameSite=Lax** cookie（cookie 值即这枚码——它同时是该用户的普通令牌）。旧 `?token=<t>` 换发退役（URL 里的永续凭证——服务器日志、浏览器历史、Referer）：`token` 查询参数不再被认领，带它的 URL 自然落 401 面。
- bootstrap token 比较为常量时间 XOR fold；users 表路径是对 user_tokens 的 sha256 等值查（空呈递早退，省一次探测）。同 token 同时命中两个来源时，启动只打 **warn 不中断**（bootstrap 优先，2^256 理论上不可达）；空串 auth_token 启动报错（配置错误不得静默）。
- username 白名单 `^[a-z0-9][a-z0-9_-]{0,31}$`（禁冒号——scope 定界符）；保留名 `default` 不可建；bootstrap token 白名单 `[A-Za-z0-9-._~+/=]`（用户 token 服务端生成恒 hex，天然合规）。
- **401（未认证）/ 403（已认证无权）** 语义严格区分。
- **已认证但无档案**：bootstrap 身份恒无 `users` 行（保留名），自助面把它当有效凭据对待——`GET /api/me/profile` → 200 + `has_profile: false`，`PATCH` → 404（零写入、零审计）；`/app/profile` 显示说明而不是编辑表单。于是有效 token 永远不会被记成 `user.login_failed` 的无效 token 形态——该形态只留给真正无效的 token（错口令形态见 §4.2）。
- **根本没有身份（鉴权关闭，缺省形态）**：`/api/me/*` 照旧答 401（身份绑定面，无身份即无「本人」）。工作台每页判一次形态（`/api/me/profile` 401 而 `/api/stats` 匿名可读），从侧栏摘掉「个人设置」入口；直开 `/app/profile` 显示说明而不是跳 `/login`——该形态下没有这条路由，通用的 401 分流以前会把人落到空白 404；2026-12-27 起（api-401-routing 批）通用的处置先现探一次身份面，这种形态下的 401 按普通失败落地、不跳。探针违约〔reject〕时封装兜底——控制台报一条、按「探不出结论」落地，这条 401 照旧去登录页，不把探针的错抛给调用方（2026-12-28 起，api-401-closeout 批）。探针落定值不合形（不是带 `face` 字符串的对象）同样按违约处理——控制台报一条 `face probe malformed`、按「探不出结论」落地，这条 401 照旧去登录页；回到本页的再探排在建文档那一探之后、结论在回调里取——那一探还在途时不再拿初值当结论比（同日起，shell-identity-small-items 批）。
- **同事姓名**：`GET /api/me/peers` → `{peers: [{username, display_name}]}`——本人加本人所在团队的成员（按用户名排序；`display_name` 未填为 null，界面回落用户名）。成员关系对成员本就可见（团队页即成员清单），故这不是全量用户目录——他队成员与陌生用户不出面；身份绑定（鉴权关闭时 401）。
- 凭据生效时机：bootstrap 改配置后重启生效；用户 token 的建/签发/吊销/禁用/启用**即时生效**（无重启）。`reset-token` = 吊销该用户**全部** token 并发一枚新（多 token 下「重置 = 吊销全部」的语义保持成立）。
- **多 token 语义**：user_tokens 一 token 一行、各带 label（login 标签 / `migrated` / `reset` / `created`，钳 128 字符）——一人多机各 login 各持一枚互不踢；单枚吊销按行 id 定向、幂等 204；删用户先级联清 user_tokens 再删 users 行（手工三语句序，双后端同形）。
- **TTL 按 login 可选**：`POST /api/auth/login` body 键 `expires_in_secs` / CLI `lingtai login --ttl-secs` 可为单次登录指定 TTL，服务端钳 60 秒..365 天，缺省 = 永久（零漂移；JIT 建号首枚同样尊重）。TTL 落 `user_tokens.expires_at`，认证时强制；reset-token 恒发永久 token。
- **传输面加固**：`[server] cookie_secure = true` 给登录 cookie 追加 `Secure`（HTTPS 反代部署；键见 [docs/configuration.zh-CN.md](configuration.zh-CN.md) §1）。无鉴权 + 非 loopback bind 时启动警一行（缺省 `0.0.0.0:8420` 即命中——「内网信任期」定位显性化；已鉴权形态恒不警）。nginx access log 不落 `?token=` 的配方见 [docs/deployment.zh-CN.md](deployment.zh-CN.md) §5。

### 4.2 login 管道（一处实现，三面共用）

REST `POST /api/auth/login` / Web UI `/login` 表单 / CLI `lingtai login` 经 REST 共用一条管道（流转由上图承载；文字只留语义与边界）：

- 鉴权中间件对这几个登录端点**免鉴权放行**，放行位以 `[auth.ldap]` 已配置为前提——登录前本无 token 可呈递。未配置时 `POST /api/auth/login` 直接 404，`POST /login` 的分岔见下面 UI 面一条；无鉴权态 `/login` 整个不挂载。
- 错误阶梯：未配置 `[auth.ldap]` → 404（能力不暴露——零漂移）；body 缺字段 422；username 白名单/保留名 400（先于 LDAP 外呼）；失败登录限流 429（账号或客户端地址在窗内已到阈值——不再外呼 LDAP，见下）；凭据错 401；上游不可达/超时 503（上游错如实）；禁用号 403（拒登不自动恢复）。
- 通过 → JIT 建号（审计 `user.created`）或继续；token 32 字节 hex、sha256 入 user_tokens，审计 `user.ldap_login` + `user.token_issued`。
- GET `/login` 恒 303 到静态登录页 `/app/login`：配置了 `[auth.ldap]` 时为用户名+密码表单（零 JS 表单 POST 回 `/login`——无 CSRF token；**登录 CSRF** 以拒绝跨站提交闭合：请求带 `Sec-Fetch-Site: cross-site`（现行浏览器对由其他站点发起的请求都会带）即在解析表单、验证凭证之前拒绝——303 回登录页带错误横幅，不下发 cookie；不带该头的客户端不受影响；成功 Set-Cookie + 302 `/`）；未配置时为 token 提示模式（`?notice=token`）。POST 按呈递分岔——无凭证落既有 401、带有效凭证穿到 handler 404；既有 `?token=` 换 cookie 流不变。
- CLI `lingtai login [--label]` 隐藏读密码（或 `LINGTAI_PASSWORD` env），token 写 `[client] auth_token`，stdout 只打尾 4 位。
- 密码处理（LDAP 面）：不进日志、不进 argv、不进审计 payload 与错误体（503 通用文案）。每登录新建一条 LDAP 连接用后即弃（无池化），超时缺省 5s。**失败登录审计姿态**：对确实携带 token 的请求答 401 落 `user.login_failed` 事件——每 token 指纹每 5 分钟窗至多一条（payload `{reason:"invalid_token", count, token_fingerprint}`——sha256 前缀，绝不含 token 本体；重复计入 `count`）；口令错的登录在每个面（REST、表单、经 REST 的 CLI）每做一次校验落一条 `user.login_failed`（payload `{reason:"invalid_credentials", username, ip, face, blocked_by}`，actor `anonymous`，绝不含口令）；被失败登录限流拒绝的尝试不落事件（没有做凭证校验——刷请求刷不爆审计）。
- **失败登录限流**（`[auth.ldap]` 的 `login_*` 键，缺省即开）：错口令失败在滑动窗内按两个独立维度计数——按客户端地址（跨账号；IPv6 按 /64 计）、按账号（跨地址）。任一维度到阈值后，登录答 429（REST）或表单错误横幅（303），并且**不再外呼 LDAP**，直到最早一次失败出窗（没有永久锁定——拦截自行衰减，每出窗一次旧失败才腾出一个名额；任一窗长内至多放行阈值次）。判定与占位是同一步——并发突发时真去验凭证的次数也不会超过阈值。只有 LDAP 的错凭据应答计数：上游不可达、用户名不合法、账号被禁用都不计；凭证验证通过即清掉该账号的失败（包括随后因账号被禁用而答 403、或因存储层故障而答 503 的情形），不清地址上的；被拒的尝试既不计数也不落事件——留痕只进日志（见 §10）。客户端地址沿用匿名限流的规则（`[server] trusted_proxies`）；取不到对端地址时只有账号维度生效。状态在进程内（重启即清）——边界记在 §10。

### 4.3 用户管理面

- `/api/users` 族共 11 条路由——九个管理端点（list/create/reset-token/disable/enable/delete/PATCH is_admin/tokens 列表/单枚吊销）+ 按人 export/purge 一对（§8.3）——外加 UI `/app/users` 页，仅超管。
- 建/重置/login 的 token 一次性返回或经 cookie 下发（明文不落库/日志/事件）。
- 最后超管行 disable/delete 单语句条件拒绝（409，enable 例外恒放行；PATCH 把含自己在内的最后超管降级 → 409，同款单语句锁）。
- 十四类 `user.*` 审计事件——created/token_reset/disabled/enabled/deleted/role_changed/token_revoked 携目标 username（role_changed 附 is_admin、token_revoked 附行 id）；登录对 ldap_login/token_issued 携 username + 机器 label（绝不含密码），token_issued 在登录带 TTL 时另携 `expires_in_secs`（钳后生效值；永久 token 不带该键）。登录码对（2026-12-31，§9.1）：`user.login_code_issued`（超管签发；username + cookie 路径 + 过期时刻）与 `user.login_code_used`（兑换；绝不含码本体）。另加三类：`user.profile_updated`（自助 `/api/me` PATCH 与超管面共用同 kind——`actor` 字段区分操作方；payload 镜像请求）、`user.login_failed`（两种 payload 形态——节流的无效 token 审计，与每次真做了校验的错口令登录各一条，姿态见上）与 `user.purged`（按人抹除的墓碑事件，§8.3）。

### 4.4 /mcp 直连与工具层授权

历史上的超管专用直连门已退役，改由两道机制守住边界：工具层身份贯穿（auth_mw 注入 MemIdentity、经 rmcp extensions 提取到工具）+ **工具层按角色授权**（REST 面同一个 `ScopeGuard`：ACL 行 → 团队成员 → 个人库属主 → 档位）：

- 非超管的每个工具都按 REST 面同级端点所需的角色判定：scope 入口（尾星剥离后的段基）与按 id 取的工具的目标行，各对该工具所需的角色——拒绝是工具错 `invalid_params`，以 `身份无权` 开头并点明缺的角色，不静默改写。没传 scope 时 `memory_search` 覆盖会话可见的全部行，`memory_add` 落调用方本人的 `personal:<sub>`（各工具所需角色见 [api.zh-CN.md](api.zh-CN.md) §3）。取行与判权的次序自 2026-12-19 起反过来：按 id 取的工具经后端契约的静默读口（`MemoryBackend::get_quiet`）取目标行、判角色、通过后才响读——被拒的请求不触任何行的 `last_accessed_at`（REST 三条写面经 `row_for_write` 同序；谁写 recency 见 §10）。
- 普通用户凭证（JWT/静态 token/cookie）直连**可用，权限 = 该账号的角色**——团队 / 项目库按 ACL 行、团队成员与库的档位读写，与 REST 面完全一致；超管直连自由；无鉴权全开（零漂移）。
- 普通用户 Agent 也可走 local 网关（8421，每机 stdio 网关——持该用户 token 的 REST 身份）或 REST；直连不再是只到本人库的形态。
- 身份感知的自查门：`memory_edit`/`memory_deprecate`/`reminder_ack` 身后的配置 owner 自查门，对非超管按会话身份判定——本人库的提案可用，`[dream] default_user`（缺省 "default"）与账号不一致时不再阻断；超管/无身份会话仍按配置 owner（现状）。配置 owner（`DirectBackend.owner`）现存两处读取点：`memory_edit` / `memory_deprecate` / `reminder_ack` 共用的身份自查门，以及 `search_as` 交给 transcripts 段通道的 owner 锚。
- 事件 actor 联动：非超管直连会话的提案/确认（ack）事件 actor = **裸会话用户名**（`operator.unwrap_or("agent")`——REST 面才写 `human:<user>`）；无身份/网关会话保持 "agent" 现状。
- 交接单三件工具（handoff_list / handoff_get / handoff_accept）走自己的门：可见性 = 发起人 / 受赠人 / 超管，外加活跃池单的池单支（`to_team` 命中会话用户所在团队且 pending/accepted——done/cancelled 收窄回）；handoff_accept 仅受赠人或池团队成员（超管仍接不了他人的单；池单认领与 REST 同一原子 CAS）；非超管的列表按会话身份收窄；无身份 = 信任态，「我」取常量 DEFAULT_OWNER（"default"——与 REST 无鉴权分支同值，与配置 owner 无关），列表同超管全量。
- 已落地（2026-12-15）：MCP 面对 team/project 库与 REST 面同一套授权（ACL 行、团队成员、档位），local 网关不再是触达它们的唯一途径（记档见 `docs/archive/specs/2026-12-15-occam-g-mcp-team-access.md`）。

### 4.5 OAuth 授权层

OAuth **不是第五登录形态**——是叠在既有形态之上的授权层（浏览器流骑在登录会话上；签发的 JWT 是第五凭证通道）。

- `[auth.oauth]` 在场启用内置轻量 AS：授权码 + **PKCE S256**（plain 拒）、public client 动态注册（dream_state kv `oauth:client:{id}` 持久——无新表）、同意页在静态工作台（`/app/oauth/consent`：已登录时 `GET /oauth/authorize` 303 过去、查询串原样带过去，页面从须登录的 `GET /api/oauth/consent` 取展示信息——重跑校验链，再以表单回传同意/拒绝；identity crate 只出 JSON 与重定向，不出 HTML）。LDAP 表单形态是浏览器流的完整支持面；bootstrap-token-only 形态无表单，OAuth 浏览器流断链为已知递延边界。
- `POST /oauth/token` 签发 **JWT HS256、缺省 60min**（`token_ttl_secs`；<60 启动报错），`super` claim 跟随授权者身份级别。`Bearer <JWT>` 是**第五凭证通道**，注入 AuthContext（is_super 来自 super claim，REST 完整 ACL）。refresh token 是 token 端点的第二 grant 分支（见 [docs/deployment.zh-CN.md](deployment.zh-CN.md)）。refresh 记录以 token 的 SHA-256 为键落库——库转储或备份里没有可用的长期凭证——轮换是**原子**的：取走旧记录是一条「返回即删除」的语句，同一枚 refresh 被并发呈递时恰有一个请求换发成功，其余落 `invalid_grant`。刷新是这一层的**撤销点**：先回查授权者账号现态——账号已禁用或已删除 → 400 `invalid_grant` 并焚毁该 refresh token（重新启用也不复活），续签 access token 的 `super` claim 跟随账号**当前** `is_admin` 而非授权时的级别；bootstrap 超管 `default`（配置身份，无 users 行）照旧可刷新。已知边界：已签发的 access JWT 自包含，到自身过期为止仍有效（至多 `token_ttl_secs`——JWT 通道只按 claims 解析，不逐请求回查；`verify_jwt` 只验签名、`alg` 白名单（HS256）与 `exp`，`iss` / `aud` 写入但不校验）；`reset-token` 只轮换 users 表 token，不触碰 OAuth refresh 记录——要切断 OAuth 客户端请禁用账号。
- 直连语义：普通用户 JWT 可直连，权限 = 该账号的角色（见 §4.4），超管 JWT 直连自由（「消除 MCP 客户端长期 token 分发面」的收益保持）。
- 启用前提：`[server] auth_token` 在场（鉴权关闭 + 该段在场启动报错）；整段缺席 = 全部 OAuth 面 404 / JWT 通道不激活（零漂移）；`issuer` 从 Host 头推导（反代须透传 Host）。
- 无凭证 /mcp 401 带 `WWW-Authenticate` resource_metadata 发现锚。工具层授权跟随账号的角色（§4.4）。
- 更多边界：refresh 轮换是 kv 取 → 删 → 签发的序列（非原子）；CIMD（Client ID Metadata Documents）不实现——保留动态注册，待出现只支持 CIMD 的主流 MCP 客户端再议。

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
- 根名走 username 同款白名单 `^[a-z0-9][a-z0-9_-]{0,31}$`（无冒号 = 保证两段根；`_` 合法——其规避的 LIKE 陷阱见 §4.7）。档位面本身（`PUT /api/scope-meta/{scope}`）更宽：恰两段 `team:<name>` / `project:<slug>`，名非空、≤31 字符、取自 `[a-z0-9_-]`——首字符为 `_` / `-` 也放行。所有写入面上 scope 都不得含 `,`——`scope=` 过滤按逗号切分；实体 / 成员 / 档位面靠白名单排除，项目归属表与 ACL 的 scope 显式拒绝（记忆写入见 [api.zh-CN.md](api.zh-CN.md) §1.1）。

### 4.7 行级过滤谓词（跨库读取的统一门禁）

列表路径的可见性在 SQL 层经 **`v_scope_visible` 数据库视图**注入（两引擎建视图并自愈，通道语义同款）。视图枚举「视角用户 `owner` 可见 `scope` 行」对的全集；查询侧子句 = `scope IN (SELECT scope FROM v_scope_visible v WHERE v.owner = :u OR v.owner IS NULL)`——单绑定参数 `u`（旧第二参数 p=`personal:<me>` 由视图通道①的冒号截断导出；NULL 哨兵行 = 档位通道的 owner 无关可见）。两引擎的视图都不可参数化——owner 参数因此留在查询侧。下方内联 SQL 是**语义参照**——`v_scope_visible_view_matches_inline_template` dual_tests 等价锁在同库同数据上证明视图 ≡ 模板（防漂移）。子树匹配走 **substr 字节序等值**而非 LIKE：`_` 是 LIKE 的单字符通配符，又在白名单中合法（如 `a_b`），`LIKE 'team:foo_bar:%'` 会过匹配 `team:fooXbar` 子树；substr 等值逐字节比较，通配符语义不适用：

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
- hybrid 检索两路（BM25/knn）over-fetch 后在融合加权后、精排前用同语义内存谓词过滤（`ScopeView::is_visible` 与 SQL 版同构判定；视图/内存两表达 × sqlite/pg 两后端参数化测试锁定四路等价）。

**scope 前缀语法。** `?scope=team:eng*` 尾星 = 前缀递归（命中 `team:eng`、`team:engops`...）；无尾星 = 精确等值。空星/纯星 → 400。REST 列表/检索、MCP `memory_search` 的 scope 参数同语法（值内语法，不动 wire）。

### 4.8 ACL 与管理面

`/api/acl`（GET 列表 / PUT·DELETE `/api/acl/{scope}`）**仅超管**。UI `/app/acl` 页同权。

成员/档位管理面（全部 additive、全部超管，权限规则与 /api/acl、/api/users 一致；无鉴权信任态与既有管理面一样放行）：

| 端点 | 语义 |
|---|---|
| `POST /api/teams` body `{code, name[, note][, visibility]}` / `PUT·DELETE /api/teams/{team}` | 团队**实体面**——新建（不必带首名成员；代码补 `team:` 前缀且不可改，重名 409 带 `field: "code"`）、编辑信息（名称 / 备注 / 可见性）、删除（成员行与档位行同删；仍被项目引用 → 409） |
| `GET·POST /api/projects` / `PUT·DELETE /api/projects/{project}` | 项目**实体面**——行 `{project, name?, note?, visibility, teams, modified_at?}`；项目**至多归属一个团队**（映射表以项目为主键）或暂不归属；编辑可挂回 / 解除；范围下仍有记忆时拒绝删除（409） |
| `GET /api/teams` | 团队根聚合（distinct：team_members 根 ∪ scope_meta 的 team: 根，升序），行 `{team, name?, note?, members, visibility, modified_at?}`（缺行 = internal） |
| `GET /api/teams/{team}/members` | 成员列表（`(team, user)` 升序直传） |
| `PUT /api/teams/{team}/members/{user}` body `{role}` | UPSERT 成员（首个成员隐式建团；200 回读行 DTO；写侧统一白名单校验：team 根名与 user 名走 username 白名单） |
| `DELETE /api/teams/{team}/members/{user}` | 删行（幂等 204） |
| `GET /api/scope-meta` | 全量档位行（scope 升序直传） |
| `PUT /api/scope-meta/{scope}` body `{visibility[, name][, note]}` | 设档 + 根显示名/备注（缺键保旧值；200 回 `{scope, visibility, name, note}`；天花板校验见下，违例 409） |
| `DELETE /api/scope-meta/{scope}` | 删行 = 回缺省 internal（幂等 204；project 侧视同调档 internal 校验） |
| `PUT /api/project-team/{project}`（既有挂点） | 挂/改映射（天花板校验点 3） |
| `GET /api/project-team` / `DELETE /api/project-team/{project}` | 映射清单（全量行，project 升序，`{project, team, created_at, modified_at}`）/ 解除映射（幂等 204——行不存在同应） |

- **权限门**：三个 403 face——`"teams"`（成员面）/ `"scope-meta"`（档位面）/ `"projects"`（项目实体面），`management_denied` 底座复用，403 形状同源（`{"error":"forbidden for scope <face> as admin"}`）。
- **UI**：`/app/teams` 页——团队清单 + 项目清单（含「未归属项目」入口）、两种实体的新建 / 编辑信息 / 删除、成员批量添加（可搜索多选，自动去重）与勾选批量移除、角色行内编辑、档位设置、天花板 409 明细展示；写路径即 REST `/api/teams*` / `/api/projects*` / `/api/scope-meta*` 端点（同套校验，不存在绕过面），409 明细页内呈现。
- **审计事件族**：`team.member_added` / `team.member_removed` / `team.member_role_changed` / `scope_meta.visibility_changed`（payload 最小化：target team/user/visibility；失败仅 warn 不阻断主操作）；project_team 写入有独立的 `project.team.set` / `project.team.delete`；实体面另有 `team.created/updated/deleted` 与 `project.created/updated/deleted`（payload = 显示名、可见性，项目另带所属团队）。`/api/stats` 冻结六键零触碰（新 kind 只经 events/events_tail 回放）。

**天花板四个校验点（GitLab 式单调）。**

不变式 = 经 project_team 映射的 project 档位 **≤** 所属 team 档位（开放度偏序 internal > private）。**两侧写入都校验**，违规 **409** + 响应体列违例明细，**不级联、不静默改写**：

| # | 写入点 | 校验 |
|---|---|---|
| 1 | `PUT /api/scope-meta/project:x` 调档 | 查映射 team，目标档位比 team 更开放 → 409（点名映射） |
| 2 | `PUT /api/scope-meta/team:eng` 收紧 private | 反查映射到该 team 的 project，存在更开放（internal）行 → 409（列须先收紧清单） |
| 3 | `PUT /api/project-team/{project}` 挂新映射 | 目标 team private 且该 project 档位更开放 → 409 |
| 4 | `DELETE /api/scope-meta/project:x`（回缺省 internal） | **视同调档 internal 校验**——删除使库面回落缺省，同为可能破坏不变式的写入点（team 侧删除免——回落 internal 恒不违例） |

409 形状：`{"error": "ceiling violation: project visibility must not exceed mapped team (spec §4)", "code": "conflict", "violations": [{"project": "<slug>", "team": "team:<name>"}, ...]}`。

边界：无映射 project 无天花板自由设档；personal:* 拒设（400）；显式 ACL 行 > 档位；promote 链上 internal → private 是收紧方向恒合法（倒挂态从根上不可出现）。

## 5. 写入与生效（怎么进·路）

三条入口路径决定一切如何生效，由下图承载：**人/agent 面先落 pending**（REST save、MCP `memory_add`——达 active 唯经人工批准或自动审政策，§7.3）；**dream 管道自动批准直 active**（§7.3）；**agent 改既有记忆走提案门**（§8.2——个人库且自动审策略在场时提案同调用内应用、actor 记 `auto`，置顶目标除外：它的提案在那里也恒留 pending，§3.6；其余人批准前目标行零改动）。三条路之下的安全网是可回滚的版本链 + 可回放的 events 审计。

![写入三径与落点](images/write-paths.zh-CN.svg)

### 5.1 写入面全景（谁能写、落什么状态）

| 入口 | 落点 |
|---|---|
| REST `POST /api/memories`（save） | **先 pending**（审核契约；随后可能被下一行的自动审政策批准）；落库的置信度**由系统判定**（`[governance] judge_confidence`，缺省开——每次写入一次模型调用；请求自报的 `confidence` 不采信）；`[governance] extract_on_add` 开启时，达标长正文先拆为 N 条原子事实逐条落 pending——原文行不落库（响应首行 + additive `extracted_ids` 代表该批；失败/<2 条回退原文单条） |
| MCP `memory_add`（直连 / 网关） | **先 pending**（抽取同上行 REST 面——`DirectBackend::add` 单点两面共用）；随后走自动审政策（§7.3）——显式 `[governance] auto_approve_min_confidence`，或**鉴权链未挂载且该键未设**时缺省注入 AutoReviewPolicy min=0.5：非 procedural 行的系统判定置信度过线即自动批准为 active（请求自报的 `confidence` 不采信；无判定模型时置信度取缺省 0.5；procedural 恒豁免；判定调用失败留审） |
| dream encode/upgrade/profile 产出 + promote L1 + `generalize_require_approval = false` 时的 L2 泛化 | **直接 active**（自动批准政策——dream 管道零人工生效 + `memories.approved` 事件；merge 等价即并归档早入者——置顶的早入者整对跳过：不归档、不计数，置顶原件从不被自动归档，§3.6；缺省 `generalize_require_approval = true` 下 L2 泛化改落 **pending** 人审——§7.4；encode 的写入时校验对「相反且无更正」的候选同样改落 **pending**） |
| dream entity pass | 产 **entities/entity_relations/entity_aliases 三表行**（非记忆写入；判同级另落别名行，source=`dream.entity`；实体面不滤记忆状态——关系是抽取面底账事实，archived/conflict 溯源记忆由消费方自行裁量） |
| cross_check 钩子（encode 内） | supersede → 新条 active + 旧条归档；new_suspect → conflict 进 /review。**来源不对称门**：dream 来源的新条不得直接淘汰人工策展的旧条（sources 不带 dream 指针）——supersede 降级为 new_suspect 人审；旧条读取失败同样安全落人审。**置顶门**（第三道，同款降级形态——§3.6）：置顶旧条不被自动归档——supersede 同样降级为 new_suspect 人审 |
| REST `POST /api/memories/upsert-by-source` **新 source 分支** | **缺省直落 active**（导入面机器源的 mtime 仲裁语义所需——用户面写入中唯一不经人工、也不经自动审政策即达 active 的一条）；新 source 命中 `require_approval` 前缀才落 pending（见下） |
| 同端点 update 分支 / `PATCH`（编辑既有） | 保持旧状态（编辑走版本链可回滚，不设门） |
| MCP `memory_edit` / `memory_deprecate` + REST edit-proposal / deprecate-proposal | 创建独立 **pending 提案行**（全内容快照；`sources` 携指向目标的 `lt:edit:` / `lt:deprecate:` 指针）——个人库且自动审策略在场时，提案经门面的 reviewed 单点同调用内应用（edit 须编辑后内容判定达阈值，deprecate 不设阈值；actor 记 `auto`）并返回目标行（置顶目标的提案不经自动门——与团队 / 项目库、procedural 同类恒留 pending，§3.6）；其余提案留 pending——提案 open 期间目标行零改动；提案行不可检索（pending 过滤既有覆盖），与一切 pending 写入同一规则 |
| `POST /{id}/status` / rollback | 人工裁决动作本身 |
| UI 表单 | 记忆库页的新建表单经上面的 REST 写入路径落 **pending**（无置信度输入——系统判定）；其余表单都是编辑 / 裁决 / 回滚 |
| `POST /api/capture` | transcripts/事件（非记忆写入）；经 Lingtai 门面 `capture_transcript` 单点——三态判定（Unchanged/Growth/Rewrite，纯字节比较）+ Rewrite 且 `[dream] invalidate_on_rewrite`（缺省 true）时旧 source 记忆**软失效**置 conflict（`memories.invalidated` 事件审计；调用方 = `lingtai session ingest`、会话结束 hook 投递进程与手写请求，serve 侧 ingest 调度器进程内直调同一门面方法；REST 恒 204） |

**常设语义修订**：(1) **缺省检索可见集仅 active**——pending 退出全部四条检索路（tantivy / pg_search / PG KNN / MCP+REST 透传）的缺省召回；显式 `status=pending` 查询留给审核/CLI 管理面；到期触发门在两后端本就带 `status='active'`。(2) L2 泛化（`[dream] generalize_require_approval`，缺省 true）落 **pending** 人审——全团队信任边界加一道人工门（pending 跳过 on-write cross_check；置 `false` 恢复置信度路线）。(3) 批量裁决：`POST /api/memories/status-batch`（≤100 个 id，逐条结果；失败项带结构化 `code`；可选键 `expected_target_pinned` 只对批准在途提案的条目生效——判定与服务层 apply 分支同一单源 `proposal_approval_of`）。(4) promote 判定/共享同一视图：判定器看全文，落库的是脱敏全文（无截断分离）。(5) （历史条目——link pass 已于 2026-12-14 退役）link 裁决以 chunk 内局部 `idx` 回显为锚——位置对齐已退役。

### 5.2 require_approval 写入门禁

```toml
[governance]
require_approval = ["team:*"]   # scope 前缀列表；缺省空 = 现状直通（零漂移）
```

- 前缀语义与检索尾星一致（`team:*` 命中 `team:eng`）；空串/纯星条目**启动报错**。
- 命中的**新写入**（功能落点 = upsert-by-source 新 source）落 **pending** 进人工审核——防投毒：团队 scope 的同步写入不再绕过审核。
- **超管同受门**（治理开关不分身份）；对本就落 pending 的写入面语义冗余。
- 旁路矩阵（13 入口逐一验证）：无旁路、无过度——全库生产代码唯一 `MemoryStatus::Active` 新建点就是被门的 upsert 分支；dream 系统写入不经 REST、不受用户门禁波及，用户也无路径借 dream 绕过。

## 6. 检索（怎么读）

读有一个核心管线加两个派生消费面：§6.1 走混合管线，§6.2 给参数缺省与校准结论，§6.3 是时间过滤；§6.4 记档已退役的 L0 滚动摘要层；§6.5（generate 生成物）是 Agent 客户端真正消费的读面；§6.6 讲 transcript 检索通道——原始会话层自有的混合检索，缺省关。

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
        │                                                          ├─ 融合前过滤：scope / type / 时间
        └─> 向量 knn（pgvector HNSW <=> SQL 下推              │   （路支持处推进 SQL；行级 ACL
            / sqlite-vec MATCH k 逐候选）──候选───────────┘    不下推——内存过滤、加权后生效）
                          ↓
              RRF 融合：score = w_bm25·1/(k+rank_bm25) + w_vec·1/(k+rank_vec)
                （k 缺省 60；路权缺省 1.0/1.0 等权零漂移——0=该路零贡献、
                 负值钳 0、NaN 报错、inf 合法）
                          ↓
              加权：final = rrf × (1 + w_r·exp(-Δdays/τ) + w_c·confidence) × w_type
                Δdays 基于 recency 锚点（2026-12-31 起：occurred_at 单键——业务发生时间；缺值行
                读面回落 created_at，新行自带最强项；访问回写与编辑不再挪锚——§2.14 暴露的命中
                回写反馈环就此闭合；occurred_at 不可解析的行无锚点、无 recency 项）；
                w_type 来自 [search.type_weights]（缺省无子表=全 1 identity）
                          ↓
              （可选）Reranker 精排（format=tei 缺省|cohere）：加权后前
                的前 rerank_top 条送 POST {base}/rerank，响应归位为按 score 降序的
                (输入序号, score)；精排文本缺省 title+\n\n+body（"meta" 时追加
                \n[创建日期] tags: …——日期取事件时间）
                          ↓
                            截断 limit 返回
```

（不设第三路图检索：基于记忆边的 RRF 图路曾实测判负后废除——读数引于 §7.6；`graph_weight`/`edge_weight_floor`/`rrf_add_road` 与 `graph_rank` 均不存在于现行代码。）

- **BM25 分路（单一接线点）**：`StoreBackend` 增 `bm25_native() -> bool` 与 `bm25_search(query_tokens, filter, cap)`——
  - **None = 无内置通道，门面回落本地 tantivy**（sqlite 恒 false / PG 逃生舱）；**Some = 后端承担**（pg_search 形态）；**Err = 错误通道**，SQL 失败原样上抛 fail-closed，不吞错降级；
  - 查询串先经 `Indexer::tokenize_query` 预分词（与 tantivy 索引分词器同一函数体 `jieba_folded_tokens`——折叠后的 token 与 pdb.jieba 的小写索引词项对得上）；数组元素按字面 term 匹配——pg_search 这条路没有自己的查询语法面（`title:x`、引号、通配都不解释；由 `lingtai-store/src/dual_tests/retrieval.rs` 的 `pgsearch_bm25_dsl_bearing_tokens_never_error` 锁定）；
  - pg_search 侧预融合过滤（status/scope 尾星/type/`COALESCE(occurred_at, created_at)`）推进 SQL WHERE——行级 ACL 不下推，三路皆然（tantivy / pg_search / PG KNN）：它是融合加权后、精排前的内存过滤，scope 读不出的行 fail-closed；空 token 数组 = 0 命中；
  - pg_search 形态下 tantivy 写入全部跳过，dream 相似检索改道 `Lingtai::bm25_search`。
- **跨后端等价语义（集合级）**：同数据同查询命中 id 集合等价；BM25 分数与排序不要求逐位一致（RRF 只取 rank）。pg_search 形态无高亮，snippet 回落 `excerpt_plain`（正文前 100 字）。
- **over-fetch CAP** = `min(200, max(recall, 3×limit))`（recall = 两路召回槽位，`[search] hybrid_recall` 缺省 30；无过滤分支裸槽位）：
  - 扩窗触发面 = 行级 ACL 视图 / private 根 / 时间区间 / NOT 排除 / tags（仅 scope 精确/前缀不触发）：两路按同款倍数/上限扩窗，scope/时间在融合前过滤而行级 ACL 在加权后内存过滤，截断语义与行级门禁的既定规则一致；
  - **tags 多值过滤（仅 REST）**：`MemFilter.tags`（逗号分隔，列表内 OR）并入与 NOT/时间同一闭环——候选装配只保留 tags 数组含任一所列值的行（候选集即过滤后集），BM25 路随之转为成员过滤，向量路的 by_id 装配自动丢弃未命中项；`KnnFilter`/pg_search SQL/tantivy 查询树保持冻结，tags 生效时触发同款 over-fetch 扩窗 + fail-closed 降级分流（与其他候选侧过滤一致）。列表面（`GET /api/memories?tags=`）走的是另一条路——谓词在两后端推进共享查询 IR。
  - **private 根生效**（scope_meta 存在 private 行）时，可见性谓词同样按过滤条件处理，两路（融合路 + 纯 BM25 降级路）窗口按同款倍数/上限加宽补偿——private 覆盖语料占比越小窗口越宽，补到 limit 满为准（与既有 view 触发面恒等并入——行为零新增）。
- **递延**：tantivy 组合下推（请求时布尔过滤推进索引查询，与 pg_search SQL 下推对称，零物化）；触发条件：private 部署占比高到扩窗不够用时立项。
- 降级：无 `[llm.embedding]` → 纯 BM25；无 reranker → 不精排；向量维度须与模型一致（`dims` 缺省 1024）。
- **explain**：`/api/search?explain=1` 每条命中附 `{bm25_rank?, vec_rank?, rrf, recency_boost?, confidence_w, type_w?, final}`（降级路缺哪路字段、无类型权重子表时 `type_w` 即缺失；恒等式测试锁定）。同一面另长出三个 additive 顶层键，各仅在有所携内容时出现：`rewritten_query` / `rewritten_time {since, until}`（改写出的时间档，带外透传）与低置信信号 `retrieval {hint, reasons, suggestion}`（reasons 取自 `thin`——命中少于 3 条——与 `rerank_score`，后者仅在 `rerank_score_min > 0` 时判定；非 explain 口同样携带；置信时不出现）。REST-only 可选参数；翻页用 `offset`。
- **命中级引用（`SearchHit.sources`）**：core 命中结构体带 `sources` 溯源指针列表（serde 空跳过——空数组不长键，wire additive 零漂移；`explain` 同步 skip-None 对齐）。
  - 两处回填统一在门面检索路完成：融合路自 by_id 候选元数据组装、零额外查询；纯 BM25 降级路截断后按命中 id 批取 `memories_by_ids` ≤limit 行，失败仅 warn 留空——可用性面降级铁则。
  - tantivy / pg_search 引擎轨构造点留空由门面回填（两轨行为等价）；同步契约口与 dream 的 `bm25_search` sources 恒空（无溯源消费面）。
  - REST/MCP 消费面仍回 MemoryDto（`sources` 早已在）——本字段补齐 core 结构体完整性，直接消费 SearchHit 的面免二次 `source_view`/逐 id get（结论级引用形态）。
- **边层现状**：记忆边图谱——memory_edges 写入、dream link pass、`/api/graph`、AGE/Neo4j 投影——已于 2026-12-14 退役，图排序路从未回归；检索不设图排序路，`memory_edges` 表停写不删。

### 6.2 参数与校准缺省

`[search]` 参数与缺省值：

| 键 | 缺省 | 含义 |
|---|---|---|
| `recency_weight` | `0.1` | 加权公式中的 recency 权重 w_r（信号是 recency 锚点：`occurred_at` 单键——业务发生时间，缺值读面回落 `created_at`；0 = recency 项整体关） |
| `confidence_weight` | `0.0` | 加权公式中的置信度权重 w_c |
| `recency_tau_days` | `30` | recency 衰减常数 τ（天；自锚点距今） |
| `rrf_k` | `60` | RRF 融合常数 k |
| `bm25_road_weight` | `1.0` | BM25 路权重 |
| `vec_road_weight` | `1.0` | 向量路权重 |
| `rerank_context` | `"plain"` | 精排文本形态（plain / meta） |
| `rerank_top` | `20` | 送精排的条数 |
| `hybrid_recall` | `30` | 两路召回槽位 recall |
| `query_rewrite` | `false` | LLM 查询改写开关 |
| `query_rewrite_roads` | `"bm25"` | 改写产物作用的路（bm25 / both） |
| `confidence_hint` | `true` | 低置信元信号总开关——结果偏薄（命中少于 3 条）时响应附 additive `retrieval` 键（§6.1）；`false` = 恒缺席 |
| `rerank_score_min` | `0.0` | hint `rerank_score` 理由背后的精排分数门（跑过精排且最高分低于它 → 附该理由）；`0.0` = 门关——tei/cohere 分数域不同，按部署自校准后再开 |
| `backfill_secs` | `300` | 嵌入回填调度间隔（§2.1 L1——收敛缺向量行、重算掉队的向量行；无 embedder 时空转）；0 = 关；钳 ≥60 |
| `transcript_enabled` | `true` | transcript 检索通道总开关（§6.6；2026-12-31 三轮 G1 ③ 门落定缺省开；关 = 通道、additive `transcript_hits` 块与四机制整体缺席） |
| `transcript_top_k` | `20` | transcript 通道自有召回/返回窗（0 钳 1；受 200 上限钳制） |
| `transcript_budget_tokens` | `16000` | `transcript_hits` token 预算——snippet chars/4 逐段累计，超预算尾裁 |
| `transcript_render` | `"full"` | transcript snippet 渲染模式：`full` = 三件套渲染（框架标签 + 自然日期前缀 + 相对时间标注）；`plain` = 裸 snippet |
| `adjacent_w` | `0` | 邻段扩展窗（±w 邻段随附不占 top_k 名额；0 = 关） |
| `[search.type_weights]` | 无子表 | 类型权重 w_type（无子表 = 全 1 恒等） |

校准结论（synth-zh-100 / seed 42 实测 + LOCOMO 公共基准实验，README 调优指南有全表）：

- 权重全关（0/0）是 eval 全局最优，但缺省 recency 加权属冻结缺省行为 → 取缺省兼容域内最优 **0.1/0**。
- **w_c 是实测有害因子**（0.1 即压词法 recall@5 至 ~0.84）；k×权重存在交互（k=600 + 0.2/0.2 时 R@5 塌到 ~0.41）。改参数用 eval 同 seed A/B（`LINGTAI_EVAL_EXTRA_TOML` 注入）。
- LOCOMO 公共基准实证：hybrid_recall 30→100 双臂负收益（缺省 30 获实证背书）；rerank_top 20→50 零差异；MMR 选择段经 C1 真实语料消融全 λ 判负移除（testing.zh-CN.md §2.1 的 C1 项）。

### 6.3 时间过滤

- `GET /api/memories` 与 `GET /api/search` 可选 `since` / `until`：RFC3339 **必须带时区**，非法/无时区 → 400；**闭区间**；作用列 **业务发生时间 `occurred_at`**，缺值行回落 `created_at`（modified_at 受审核/touch 干扰，非业务时间）。
- 时区归一：入参归一到 UTC 定宽串再参数化绑定（全程参数化，无注入面）；+08:00 与 Z 同时刻同结果（双后端实测）。
- 亚 µs 边缘：PG timestamptz 编码截断到 µs，SQLite ns 字典序精确 → since 侧 PG 绑定层**向上取整到下一 µs**，两后端、两路（knn/BM25）同判（代价是亚 µs 滑窗内行被一致排除，契约文档注明）。
- MCP `memory_search` 接受同款 `since` / `until`（M99 起 additive，与 REST 同语义；非法值答 `invalid_params` 工具错）。
- LLM 改写的 `TIME:` 行以**服务器本地时区的当前时刻**为锚——没有用户时区概念；MCP 面改写出的时间档静默生效（不透传 `rewritten_query` / `rewritten_time`，§6.1）。

### 6.4 L0 会话摘要层（已退役）

L0 滚动摘要层——`session_summary.rs`、`GET /api/l0` 路由、`[gen] l0*` 配置键与 gen_cache 读写——已于 2026-12-16 退役（奥卡姆批 H）：它是 generate 的内部加速段、无独立消费者（前端零调用）。`gen_cache` 表留 schema 不写。记档见 `docs/archive/specs/2026-12-15-occam-h-promote-generate-pull-l0.md`。

### 6.5 生成物（`lingtai generate`）

CLI generate 经 REST 拉取生成——一次沉淀多端分发：agents-md 供通用 Agent 客户端、claude-md 供 Claude Code 天然装载的项目指令。输出缺省：agents-md `./AGENTS.md`；claude-md `./CLAUDE.md`。

- **agents-md**：元信息 + 语义/流程记忆清单（拉 `/api/memories?type=semantic|procedural&scope=`）+ **项目共享两节**：
  - `--project <slug>` 拉 `scope=project:<slug>` 的 semantic/procedural 追加项目共享段（缺省 basename $PWD；会话底账的 `project` 列取会话首条消息 `cwd` 的目录名——会话在项目根目录启动时两者相同）；
  - **`## 发给我的活跃交接单` 段**：拉 `GET /api/handoffs?direction=in&status=pending,accepted` 收件箱，按**注入路由键**过滤——`to_machine` 为 NULL 或 == `--machine` 且 `to_agent` 为 NULL 或 == `--agent` 才注入（NULL = 不限定；`--machine`/`--agent` 缺省 None = 不限定路由，**不做隐式 hostname 探测**——hostname 漂移会破坏路由可复现性）；
  - 每单列 from 工作位标注 / 单据 id / 状态（待接手 / 已接手）/ note 四字段摘要 / docs 名单 / 可下钻会话数。
- **claude-md**（回注）：渲染与 agents-md 逐字节同构（同段结构、同项目/交接单 best-effort 拉取——段内容字节级相等测试锁定），但文件级写盘为 **marker 段合并**语义：
  - generate 恒收敛恰一段 `<!-- lingtai:memories -->…<!-- /lingtai:memories -->`，段外内容绝不触碰——CLAUDE.md 生态位是人机共写文件，用户手写内容逐字保留；
  - 与 install 的 `~/.claude/CLAUDE.md` 记忆规范段同款收敛算法，marker 刻意不同名——install/generate 互不删对方段；
  - agents-md 保持整文件覆写（其生态位是纯产物文件，往返设计背书）。
- **skill-md**：已于 2026-12-14 退役（奥卡姆批 D）——文件通道的内容与上面的流程节完全重合；procedural 记忆经会话启动 hook 的 Skill 目录 + `memory_get` 到达 Agent（§6.7）。记档见 `docs/archive/specs/2026-12-14-occam-d-skill-channels.md`。
- **cursor-rules / finetune-data**：已于 2026-12-16 退役（奥卡姆批 H）——cursor-rules 产出与用户手写的 `.cursor/rules/` 目录重复，finetune-data 是数据工程出口非记忆面（配方随之移除；`.cursor/rules/*.mdc` 的反向读取面活在 `memory import`）。记档见 `docs/archive/specs/2026-12-15-occam-h-promote-generate-pull-l0.md`。
- **零漂移硬断言**：无活跃单时 agents-md 输出逐字节不变；generate 参数缺省时既有行为逐字节不变（冻结兼容门槛）。
- 拉取有 LIST_LIMIT 上限，命中出 stderr 截断警告（不阻塞）。无缓存失效问题：agents-md 实时生成。

### 6.6 transcript 检索通道

原始会话层升为**一等可检索公民**（Zep episode / Letta conversation 脉络）——与记忆面、实体图谱并列的第三检索面，缺省开（`[search] transcript_enabled = true`，2026-12-31 三轮 G1 ③ 门落定；`false` 整面关闭）：

- **检索单位 = ingest 段**（`-wNNN`，30 分钟/20 条消息窗）。段正文双后端各持混合索引：sqlite（tantivy + sqlite-vec）/ PG（pg_search + pgvector）；写入走 capture 单点（`index_transcript` / `deindex_transcript`——轮换、保留清理、抹除三联动同步；索引是可重建缓存）。`untrusted` 段与 docs 键域 `-pNNN` 默认不进索引。
- **通道内独立融合**：transcript 通道自身 BM25 + 向量两路 RRF（k=60 缺省）；会话键取 `session_id` 原生字段剥 `-wNNN` 后缀，**非指针回溯**。**不与 memory 通道做跨层 RRF**（§7.6 负读数的一般化：第三路污染排序）。
- **包络不融合**：`/api/search` 与 `memory_search` 把 `transcript_hits` 作为独立上下文块排在 `hits` 之后——自带 `transcript_top_k`（缺省 20）与 token 预算（`transcript_budget_tokens`，缺省 16k，超预算尾部裁段、首段保底；裁剪先丢邻段）。存储错丢块 fail-open（graph_hits 先例）。
- **三机制**（AML 消融背书；日期标注与框架标签经 `transcript_render = "full"` 缺省开，只有邻段扩展以 `adjacent_w` 缺省 0 选择性开启）：日期标注（自然日期前缀 + 相对表达标注，确定性规则——`timeannot` 单点）、邻段扩展（`adjacent_w`，±w 邻段随附不占 top_k 名额）、框架标签（`<past_conversation index="k">` 包裹——对消费模型兼有注入防护红利）。消融读数与缺省去留裁定：testing.zh-CN.md §2.1。第四个机制——会话级两级重排（`session_weight`）——消融 −0.38pp 判负且业界七产品零采纳，已移除。
- **双层按需机制**：服务端瀑布（「提炼层命中不足再查原文层」）否决——充分性判定不可靠（starwingMem 同场景 LLM 充分性判定的 72%/64% 假阴性一手证据），且高置信不完整的 silent miss 恰不触发降级。落地形态 = 服务端**并列返回 + 分层排序 + 独立预算**，叠加 agent 侧**指针下钻**（`memory_search` → `source_view` 走 `lt:t:` 指针族，MemGPT/ReFind 脉络）——两者记为一个互补的双层按需机制。
- 写面：`POST /api/transcripts`（api.md §1.4）是 additive 的 REST 写入口（eval 管线/自举形态）；owner 由身份解析强制，不可客户端声明。
- **已清理的段不出命中**：段行被 tombstone（保留期清理、docs 孤儿清理）时同步出索引——段向量行与段索引文档一起摘（门面 `deindex_transcript` / `tombstone_transcript_sessions`）。读侧另有一道兜底：摘索引失败、或修复前留下的存量向量行，`transcript_knn` 在两后端都按 `purged_at IS NULL` 过滤，通道回读到已清理的行直接丢弃，不出片段为空的命中。残留的向量行无害但不回收（没有自愈面）。

### 6.7 Skill 向 Agent 的分发（hook 目录 + `memory_get`；可选的 MCP skills 供给面）

procedural 记忆到 Agent 的通道收成两条。缺省的一条是**会话启动 hook 的 Skill 目录 + `memory_get` 读全文**：`lingtai skills` 把 active procedural 记忆从库内实时渲染成目录——每条一行 `<id>：<description>`，行首就是 `memory_get` 能用的裸记忆 id；Claude Code 的会话启动 hook 注入它（截 30 行），Agent 用 `memory_get` 读选中技能的全文（找更多走 `memory_search` 的 `type=procedural`）；没有 hook 的客户端靠 `generate` 规则文件的流程节（§6.5）与检索到达流程类记忆。另一条是**经 MCP Skills 扩展（`io.modelcontextprotocol/skills`，SEP-2640）的 DB 直供**——显式开启的可选通道：全部 active procedural 记忆实时投影为 MCP skill，经 `skills/list` / `skills/get` / `resources/list` / `resources/read` 供给，不落任何目录（方法语义见 [docs/api.zh-CN.md](api.zh-CN.md) §3.1；门键 `[mcp] skills_supply`，缺省关——客户端覆盖只有 Claude Code 公测与 OpenCode 实验开关，所以不做缺省）。供给语义：可见性跟随调用方的行级可见集——与 REST 面同一套角色（api.md §3.1）；供给钳最新 100 条、超 100KB 的 SKILL.md 跳过——皆为固定常量，api.md §3.1。`skill_render.rs` 是两者的渲染单点——供给面的 SKILL.md（`render_skill_md`）与 hook 的 Skill 目录、到期目录。文件形态的 `generate --target skill-md` 与两件工具 `skill_list` / `skill_read` 已于 2026-12-14 退役，记档在 `docs/archive/specs/2026-12-14-occam-d-skill-channels.md`。

- **为什么 DB 直供而非 rmcp 的 SkillCatalog**（spec `2026-11-30-lingtai-mcp-2026-07-28-skills.md` §3.1，三条理由）：目录树形态做不到按调用方的可见性过滤（MemIdentity——所有客户端将共享一份全局快照）；落盘即第二事实源（违背 serve 唯一写入点的架构声明）；目录快照 + 显式 reload 存在 staleness 窗口——DB 直供恒实时（编辑在下一次列表即生效，无 reload 步骤）。
- **事件订阅通道**（建于 `subscriptions/listen` 基建之上）：listen 循环（`subscription.rs`）游标轮询 `list_events_since`（1s 一跳——webhook 外发面与 `GET /api/events` 消费的同一原语；游标读或供给面读失败的那一跳按 1→2→4…→60 秒退避，读成功一跳即回到 1 秒），把六类 supply-relevant 事件 kind——`memories.approved` / `memories.invalidated` / `memories.rolled_back` / `memories.restored` / `memory.edit_applied` / `memory.deprecate_applied`（dream 管道、rewrite 联动、提案 apply、回滚与归档行恢复转移）——映射为通知：列表形态变化推 `notifications/resources/list_changed`（按批去重、边沿触发），对某 skill URI 订阅的客户端（`resourceSubscriptions` opt-in）推 per-URI `notifications/resources/updated`（事件 payload 的记忆 id——`memory_id` ∪ `target_id` ∪ `memory_ids[]`——映射回 `skill://lingtai-<id>/SKILL.md`）。通知加订阅者自身供给面可见性门（listen 每批按订阅者身份重取授权门、提取面限五 kind、事件提取 id 须与订阅者 `supply_skills` 面相交才出帧；accepted 既无承诺位又无 per-URI 订阅时短路只等取消）。advisory 语义——无投递保证；漏推以重列 / 重订阅自愈（与 webhook 面的重试机件有意分径）。游标轮询实现即 O-4 裁定的记档。

## 7. 提炼与演化（怎么长）

dream（`lingtai-dream`）把原始会话离线加工成分层记忆：六 pass 顺序执行（6 个 pass 函数；encode 内挂写入时校验与 cross_check 钩子），产出自动批准，安全网是可回滚的版本链与可回放的 events 审计。§7.1 讲调度与轮身份，§7.2 讲 LLM 路由，§7.3 讲批准政策，§7.4 逐条讲 pass，§7.5–§7.7 是实体图谱价值、实证读数与 stats/关停开关；§7.8 收生命周期边界——transcripts 保留、记忆 TTL、不可信隔离与到期触发。

![dream 六级 pass 流程](images/dream-passes.zh-CN.svg)

### 7.1 调度与轮身份

- 调度（`dream_sched`，`[dream] schedule_secs = 3600` 缺省）同轮顺序：encode → upgrade → merge → profile → entity → promote（6 个 pass 函数；encode 内挂写入时校验与 cross_check 钩子；promote 自 2026-12-16 起缺省门关——循环本身照跑）。serve 侧调度器迭代 `lingtai_dream::PASS_ORDER` 分派（表驱动——执行序恰一个真消费单点）。
- 无 `[llm.chat]` 时 LLM 级每轮自动跳过（启动单次 warn 不刷屏），调度循环照常运行。循环保持存活，设置页后来配置的模型才能不重启就生效。
- **redact 默认开**（`[dream] redact = true`）：LLM 输入侧 + 产出 body 双重过滤；false = 直通——promote 判定输入过本开关（脱敏、**不截断**——判定器看脱敏全文；120/480 截断只用于 entity 的输入）。替换标记**自解释化**（`[REDACTED:<类>（此处原为敏感信息，已由系统脱敏移除）]`，`redacted_marker` 单点模板），encode 侧配套 system 面增补段 + user 消息条件说明——三件套防 encode 模型对脱敏段整段放弃（实验矩阵与读数见 testing.md §1.6）。
- **轮身份（`run_id`）**：scheduler 轮首生成小写 ULID 并 set 为门面 run 上下文——
  - 整轮各 pass 经 `Lingtai::append_event` 写入的事件（dream.* 报告 + pass 内 conflicts.opened / memories.approved / memories.added）自动附同一 additive `run_id` payload 键——一轮 = 一 run，轮与轮天然隔离；
  - 轮尾清上下文：调度器轮外事件（REST/MCP 用户面、login/ingest/retention/webhook 调度器、人工裁决）与 CLI 直跑路径不带 run 键，与历史事件逐字节同态；
  - 读面 = `GET /api/dream/runs`（+ `/{id}` 明细）——events 按 run_id 聚合成 run 行（run_id 之前的历史不造伪 run）。
- **压缩边界唤醒**（2026-12-16）：Claude Code 的 PreCompact hook 在每次压缩前把当前会话登记进待发队列（`session flush --enqueue --compact`），投递的每段带加法键 `compact`。这类采集落库后，serve 的 `capture` 写 dream_state 单键 `wk:dream`（值为新 ULID）——api 角色收采集、worker 角色跑 dream，标记走库。dream 循环（`sched::spawn_tick_loop_with_wake`）五条规则：① 每 5 秒轮询一次；② 任何一轮开轮前都 `take` 走标记——定时轮也取（encode 每轮每个 owner 至多提炼 20 段——`ENCODE_BATCH`，超出的等下一轮定时轮或唤醒轮；标记照取）；③ 取到后静置 8 秒（同一次采集逐段上送），静置结束再取一次吸收新到的，然后开唤醒轮；④ 距上一轮开轮不足 60 秒不探测——标记只延迟不丢失，一轮还在跑时也不探测；⑤ 探测出错只告警。从采集落库（写标记）到开轮最坏 13 秒（轮询 5 + 静置 8）——前提是上一轮已跑完且开轮已满一分钟；落在这一分钟之内的采集要等它过去，最坏 73 秒（其间若逢定时轮，由定时轮取走标记顺手处理）；落在仍在跑的一轮里的采集，要等这一轮结束、且它开轮已满一分钟——这一轮跑过第一分钟时，结束后 13 秒内开轮，否则最晚在它开轮后 73 秒。`schedule_secs` 不大于 60 秒时唤醒轮不会出现——每个轮询点都落在这一分钟之内，标记总由定时轮在 `schedule_secs` 内取走。定时轮始终是兜底：标记唯一会丢的情形是删除已提交而响应没回来，内容等下一个定时轮；唤醒轮至多每分钟一轮，开轮一行 info（`dream 唤醒轮：压缩边界采集触发`，带 `run_id` 与标记值）并计 `lingtai_dream_wake_rounds_total`。晚于静置期落库的段会再置标记，由补轮提炼（首轮开轮满一分钟之后、再加至多 13 秒）；超出单轮编码批量的段等下一轮定时轮或唤醒轮。前提（Claude Code v2.1.337 实测）：会话记录在压缩后只追加，压缩时采 + 结束时再采判 Growth。

### 7.2 LLM 路由——小/主两列（`[llm.chat_small]`）

`dream_sched` 建双客户端 `DreamChats`，把判别/抽取与生成分级，对齐 Graphiti 的分级做法：判别类调用是短裁决调用，便宜模型即可胜任；撰写记忆正文的 pass 保主模型质量。但判别类调用并非对模型强弱无所谓：判别模型越弱，写入时校验的调用失败越多、整轮 encode 越慢（思考模型做判别端时输出额度大多花在推理上）——读数见 testing.md §2 的批 F 行为门（2026-12-15）；横向对账钩子共用这一槽位、机理相同，但没有单独量过（推断）。恒等式：**small 与 main 同 Some 同 None**——缺省或配置无效（单次 warn）时 small 回落主客户端同一 Arc 实例（零漂移：不配置与现状逐字节一致）；无 `[llm.chat]` 时双 None——LLM 级关闭。

| pass | 客户端 |
|---|---|
| encode——总结正文 | 主 `[llm.chat]` |
| encode → **写入时校验**（每条候选记忆对照源段原文） | 小 `[llm.chat_small]` |
| encode → **cross_check** 钩子（on-write 矛盾对账） | 小 |
| upgrade（语义蒸馏） | 主 |
| merge（等价裁决） | 小 |
| profile（画像归纳） | 主 |
| entity（三元组抽取 + 消歧） | 小 |
| promote（L1/L2 资格判别） | 小 |

调度启动 info 日志带 additive `chat_small` 字段（是否显式配置）；`[llm.chat]` 的检索侧消费面（查询改写、L0）不受本分线影响。

### 7.3 自动批准政策

四管道产出**零人工直接生效**：

- encode/upgrade/profile 产新条直接 active + 逐条 `memories.approved` 审计事件（payload 带 pipeline / `auto:` 前缀 reason；`/app/review` 页「自动批准（dream）」段回放最近 20 条）。encode 内一个例外：写入时校验对「相反且无更正」的候选留 **pending**——落 `memories.added`、不落 `memories.approved`（§7.4）；正文被校验换成更正的候选照写 active，它的 `memories.approved` payload 带判词与被换掉的草稿（§7.4）；
- merge 等价即并（早入者软删归档、不产新批准）；
- 评审队列的现行来源是横向对账的 `on_write_suspect`；`audit_unverifiable` 一类已无生产者（存量行——抽查 pass 退役（2026-12-15）前落的、更早由已退役 feedback pass 隔离的——仍在队列里、按现行流程裁决）。否决落款对这部分存量仍然适用：恢复此类行回 active 即人工否决（审核页落款 `veto:review`）；否决计数与分源分列在 stats `invalidation` 持续可观测；
- confidence 降为遥测字段，**由写入面判定器填充**（`[governance] judge_confidence`，缺省开——每次用户写入一次模型调用给分；无判定器取缺省 0.5，调用失败则不对该行自动批准）；REST save / MCP memory_add **先落 pending**——到达 active 只有三条路：(a) 人工批准；(b) 自动审政策：显式 `[governance] auto_approve_min_confidence`，或鉴权链未挂载（无鉴权部署）且该键未设时缺省注入 min=0.5（无判定模型时置信度取缺省 0.5，故非 procedural 写入会以 `auto:confidence>=0.5` 自动批；procedural 豁免；判定调用失败留审）；(c) dream 管道的自动批准。
- 自动审细节：策略在行落 pending 之后才运行（`add_reviewed`）；可选的 `[governance] auto_approve_conflict_floor` 会在同 scope Active 的 BM25 top-5（排除自身）命中分数 ≥ floor 时把该行留审——预检遇检索失败 fail-open 放行；留审的行落 `memories.added`，自动批准的落 `memories.approved`（actor `auto`，reason `auto:confidence>=<min>`）；`extract_on_add` 拆出的条目逐条走同一道 pending/自动批门。`sources` 里以 `lt:` 指针命名空间打头的条目，这样的写入走不到这里（2026-12-19 起整个命名空间）：三个客户端入口在行存在之前就拒，一律 `CoreError::Invalid`——direct 后端在自己的入口（`DirectBackend::add`——REST save 走的就是这里），先于抽取与置信度判定，被拒的写入不花模型调用；MCP 在调后端之前在工具层判，两形态同答 `invalid_params`；upsert-by-source 入口同样。领域咽口 `MemoryService::add` / `update` 仍只守提案两族（dream 各 pass 经它落其余族）：`add` 在落库前拒保留的提案指针，`update` 拒旧值里没有的。提案行只经 `propose_*` 出生，所以提案的自动应用只有下文的提案自动审一条路，且带置顶前置条件。同一策略也审个人库的 edit / deprecate 提案：应用落 `memory.edit_applied` / `memory.deprecate_applied`、actor 记 `auto`（不落 `memories.approved`）；域门槛（个人库、非 procedural）排除置顶目标——置顶行上的提案恒留人审（§3.6）。

### 7.4 pass 目录

先概要后逐 pass 详解。全部水位/memo 落 dream_state KV 表（§3.1）；执行序单点 = `lingtai_dream::PASS_ORDER`（双重互锁：dream 侧镜像测试 + serve 侧分派锁测试）。

| pass | 一行职责 | 幂等手段 |
|---|---|---|
| encode（+ 写入时校验 + cross_check 钩子） | transcripts → active 记忆，逐 owner（缺省 episodic；仅模型自报 type 过白名单时落 user / feedback） | `enc:o:` 游标 + 内容寻址哈希 |
| upgrade | episodic → semantic 蒸馏 | `lt:e:` 指针 + `ug:` memo |
| merge | 等价对归并 | `nm:`/`mj:` memo（`mj:` 的值携代数 + 水位） |
| profile | 逐 owner（∪ team）画像归纳 | `pf:o:` 水位 |
| entity | 三元组抽取 + 三级判同 | `ent:o:` 水位 + `ea:` memo |
| promote | L1 personal→project + L2 project→team | `pv:`/`gv:` memo + 三路防重 |

六 pass 的可调参数与缺省值（关停开关见 §7.7）：

| 参数 | 缺省 | 作用 |
|---|---|---|
| `[dream] schedule_secs` | `3600` | 调度周期（秒；0 = dream 调度器关） |
| `[dream] redact` | `true` | LLM 输入与产出双重脱敏 |
| `[dream] audit_on_write` | `true` | encode 内两道写入时检查的开关（写入时校验 + cross_check 钩子） |
| `[dream] upgrade_scan` | `2000` | upgrade 每轮扫描的最近 active episodic 窗口条数（0 = 关闭升级级） |
| `[dream] merge_scan` | `1000` | merge 每轮扫描的最近 active 记忆窗口条数（0 = 关闭归并级） |
| `[dream] default_user` | `"default"` | 无主世界所用的 owner 名（owner `default` 映射到 `personal:<default_user>`） |
| `[dream] encode_prompt` | 未设 | encode system prompt 的运维覆盖（未设 = 内置生产常量，逐字节一致） |
| `[dream] profile` | `true` | 阶段开关（`false` 跳过该阶段） |
| `[dream] promote` | `false` | 阶段开关——**2026-12-16 起缺省关**（奥卡姆批 H）：该 pass 的收益兑现前提（project/team 映射 + ACL + chat 模型在场）在缺省部署普遍不成立；要用的团队显式设 `true`（阶段短路但循环照跑） |
| `[dream] invalidate_on_rewrite` | `true` | transcript Rewrite 时把旧 source 记忆软失效为 conflict（§5.1） |
| `[dream] promote_scan` | `500` | 晋升扫描窗口 |
| `[dream] promote_confidence_floor` | `0.7` | L1 晋升置信下限 |
| `[dream] generalize_confidence_floor` | `0.8` | L2 泛化置信下限（比 L1 严） |
| `[dream] generalize_require_approval` | `true` | L2 落点门：`true` = team scope 产物恒落 pending 人审；`false` = 仅由置信下限决定是否 active |
| `[dream] promote_dedup_sim` | `0.6` | 目标库去重相似度阈值 |
| `[dream.entity_graph] enabled` | `false` | 实体图谱 pass 总开关 |
| `[dream.entity_graph] hops` | `1` | `graph_hits` 线性化的关系子图跳数（钳 1..=2） |

**encode**——入口 pass。

- **逐 owner**：owners = transcripts DISTINCT owner（字典序确定性），各 owner 的 transcripts → LLM 编码为 **active** 记忆（自动批准）。**type 白名单**：模型自报的 `type` 只放行 `user` / `feedback`；其余一切——显式 `episodic`、`semantic` / `procedural`（不在此开放：蒸馏是 upgrade 与人工面的语义，encode 直产会绕过这层治理）、大小写/空白不匹配、乱串、缺失——保守落 **episodic**。
- scope 经 `scope_of_owner` 映射：owner=="default" → `personal:<default_user>`，具名 → `personal:<owner>`（2026-12-20 起映射单源在 `lingtai_types::pointer`——dream 的 `scope_of_owner` / `owner_of_scope_str` 转调，保留期豁免按同一映射绑定，语义见 §7.8）。
- **产侧项目打标**：prompt 判可选 `project`（slug），合法 → 三段子 scope `personal:<owner>:<project>`，无/非法 → base 两段零漂移；**缺省链**：元素级合法 `project` 优先，退顶层包裹的合法 project，再退 transcript 行自身的 `project` 列（hooks 上报的 `basename $PWD`），最后才落 base 两段；判重命中面 = base 精确 ∪ `base:` 子树。
- 输入超长按字符截断 24k。每个调度 tick 至多编码 `ENCODE_BATCH = 20` 条 transcript（水位扫描的 limit）。
- 候选门 SQL 下推排除 `untrusted = 1` 行（防污染隔离见 §7.8）。
- 幂等：逐 owner 游标 `enc:o:<owner>`（本窗零本人行时推到窗尾——防饥饿）；判重**内容寻址化**：
  - source = `lt:t:<machine>:<session_id>:<hash16>`（FNV-1a 64），`enc:o:<owner>:t:<machine>:<session_id>` 记该会话最近已编码的哈希——同会话重捕获同内容（Unchanged）时整条 NOOP、零 LLM 调用；
  - 同哈希跳过，另有 `memories_by_source` 双保险；
  - 哈希水位只在编码成功（含空产出）时推进。
- **有损行封顶**：某 transcript 行本轮有损（整体解析失败 / 部分坏条 / 部分 add 失败）即在 `enc:fail:<owner>:<rowid>` 下计数；解析失败轮内**重试一次**（计 `parse_retried`），连续有损达 `ENCODE_FAIL_CAP = 3` 轮即把水位推过该行（`fail_capped`，error 日志）——坏行不会永久堵住队列；全成轮清零计数。
- **prospective 增补段**：system prompt 恒追加 prospective 增补段（`ENCODE_PROSPECTIVE_ADDENDUM` 独立常量——基础 prompt 逐字节不动）+ 动态今日锚行 `今天是 YYYY-MM-DD（周X）。`（**末位**——锚是 prompt 末行、紧邻 user 位；稳定前缀 + 逐日变化的末行对前缀缓存友好），会话中表达的将来要做的事（约定/计划/待办）产为携带 `trigger_at` 的记忆行（RFC3339、归一；产物直 active 进扫描面）。**fail-open**：相对时间无法可靠换算绝对值时丢弃字段、保留行，计 `trigger_dropped`（报告/事件/日志三面可见，不静默——宁可漏提醒不可错日期）。写入时校验换了更正的条目同样摘掉草稿的 `trigger_at`（更正后的陈述未必还是那条提醒对应的约定）。已知边界（UTC 纪律）：今日锚取 **UTC**（全系统时间规则——`trigger_at` 恒 UTC Z 存储、无 per-user 时区）；UTC+8 用户本地 00:00–08:00 时段的 encode 轮锚到前一自然日，「明天」类约定可能偏移一天——产物是格式合法但偏移的 RFC3339，fail-open（只拦不可解析形态）拦不住。

**cross_check（on-write 横向对账钩子，encode 内）。**

- encode 每条新记忆入库后：同 scope 近邻（**N=5，纯向量 knn**——同 scope、Active 状态、剔除新条自身）先过相似度门（top-1 余弦 ≥ 0.35，否则零 LLM 调用），再交 LLM 矛盾裁决：supersede → 新代旧（新条 active + 旧条归档——置顶旧条从不被自动归档：同款降级 new_suspect 人审，§3.6）/ new_suspect → conflict 进 /review；失败跳过不阻断 encode 主路；无 embedder 时钩子**被门挡**（没有查询向量源——整级跳过），不降级到 BM25。
- **同槽取代教义**：supersede 判定面双约束——prompt 同槽教义（同主体**同槽位**旧值被新值替换才算；同主体异槽 coexist）+ 代码级**时间倒挂硬守卫**（新旧 `event_date` 双在场且旧晚于新 → 降级 new_suspect 人审；单方向硬拦——缺失/正序放行，StaleBench earlier-year 过滤的产品化等价）。**来源不对称门**走同一降级：dream 来源的新条不得直接淘汰人工策展的旧条（旧条 sources 不带 dream 指针）——supersede 降级为 new_suspect 人审；旧条读取失败同样安全落人审。**置顶门**是同形态的第三道：置顶旧条同样不被自动淘汰——supersede 同款降级人审（§3.6）。`event_date` = sources 首个 `lt:t:` 指针回溯 transcript 行 `at` 的日期面（无指针/反解不出/Missing/读失败 → null 不回落行时间），骑既有 payload（`new_memory.event_date` + `neighbors[].event_date`）零增量 LLM 成本。
- 无水位；`[dream] audit_on_write` 缺省开。

**写入时校验（encode 内）。**

- 是什么：encode 每条候选记忆在条目级判重之后、入库之前，对照编码器刚看过的同一段原文裁决一次——原文已脱敏、已截断到 24k 字符，与总结器所见完全相同。每条恰一次，没有事后抽查。判决输入（记忆 × 源段原文）按内容哈希寻址、从写入起不变，写入时判一次即终判。
- 判决器：原抽查 pass 的 prompt 逐字沿用（`CHECK_SYSTEM_PROMPT`）；输出上限 4096；指标 `lingtai_dream_llm_tokens_total{pass="check"}`；路由走小客户端（`chat_small`）。
- 四种处置：
  - **consistent / coexist / unverifiable** → 照草稿写 active（不可证不拦——测量里误拦多，不作拦阻依据）；
  - **contradictory 且给得出更正** → 正文换成更正（脱敏后、去首尾空白）、标题不带（原题可能同错，更正自含事实），草稿的提醒时刻（`trigger_at`）一并摘掉（更正是另一句陈述，原时刻对它未必成立），换了正文的条目再过一次条目级判重，照写 active——它的 `memories.approved` payload 带 additive 键 `check: "corrected"`、`check_reason`（判词）与 `draft_body`（被换掉的草稿），都已脱敏；
  - **contradictory 无更正** → 留 **pending**：落 `memories.added`（actor `dream`，payload `{memory_id, scope, check, check_reason}`——判词随行），不落 `memories.approved`、不做后台嵌入、不进横向对账；带提醒时刻的留审条目原样带着 `trigger_at`，批准之后才触发（到期扫描只读 active 行）；
  - **调用失败或输出不可解析** → 照写 active，计 `check_errors`。
- 失败放行与熔断：校验是增益件非正确性前置——失败或不可解析一律放行；连续 5 次失败后本轮余下条目不再校验（每条仍计 `check_errors`），端点不可达时一轮最多白等几次超时。熔断只兜调用失败，不兜「慢而不坏」：判别端迟迟不回时，一轮最多被拖长「候选条数 × 60 秒」（判别客户端的缺省总超时，`[llm.chat_small] timeout_secs` 可调；尚无专用超时或轮预算——§10）。判别端长期失效由监控器的 `encode_check_error_ewma` 规则告警（§9.4）。
- 开关：`[dream] audit_on_write`（缺省 `true`）同管两道写入时检查——本道与 cross_check 横向对账；`false` 两道一并短路。
- 报告：`dream.encode` payload 带 additive 四键——`check_checked`（拿到有效判决的条数）、`check_corrected`（正文换成更正的条数）、`check_pending`（相反无更正留 pending 的条数）、`check_errors`（没拿到有效判决的条数）——四键都只记落库的条目（更正后被随后的判重跳过的条目不计）。
- 召回有限：校准认定无据或相反的 5 条记忆，判决器首轮只拦到 1 条——漏掉的多是「局部相反」（核心事实有据，某一个要素与源文相悖）；提高召回要改判决 prompt 或同一条多判几次。
- 来历：2026-12-15 起取代按轮随机抽查的 audit pass（测量见 [docs/archive/specs/2026-12-15-occam-f-measurement.md](archive/specs/2026-12-15-occam-f-measurement.md)）；encode 阶段的 token 量约为原来的 2.2–3.4 倍。

**upgrade**——episodic → semantic 蒸馏。

- **候选 → 聚簇 → 资格**：窗口（最近 `upgrade_scan=2000` 条 active episodic）在**同 scope 门**下聚簇（候选按 scope 分桶——跨 scope 即跨租户的成员永不成簇），向量余弦 **> 0.80** 连边；无向量时降级为 BM25 互近邻（互为批内 top-5 且分数过一条低阈——粗筛，等价与否由 LLM 兜底裁决）。簇必须**跨 ≥2 个不同 session**（逐成员首个 `lt:t:` 指针的 session 段）才送判——单场景簇不具备资格。
- LLM 判可泛化 → semantic 提议直接 active（**提议 scope 继承簇成员 project 段**——多成员不一致取字典序最小）+ `lt:e:<源id>` 指针入 sources + **同轮对账归档**原 episodic（`upgraded to <id>` 落款；type-guard：仅 episodic 被归档）——置顶原件不归档：debug 日志跳过（稳态下每个升级轮都会撞到，不进告警面），处置同非 episodic 目标（§3.6）。
- 幂等：`lt:e:` 指针；对账扫描只认 semantic 型 + lt:e: 前缀（`lt:profile:` 不入扫描）；`ug:` false 簇记忆化（成员集不变 10 轮不重送）。指针只在同库内被认：承载行在别的 scope 时，既不归档原件（对账要求承载行与目标同 scope），也不压制原件的升格（参与资格判重只认原件所在 scope 的 `lt:e:` 引用）。

**merge**——等价归并。

- 等价对检测 → **等价即并**：早入者版本链快照后归档（软删可回滚不算 DELETE 类）、晚入者保持 active；`dream.merge` 事件 `merged` 计数。早入者置顶 → 整对跳过——不送 LLM、不归档、不计数（`merged` 与 `pairs_scanned` 都不涨——空转轮不落 `dream.merge` 事件，稳态每轮安静），debug 日志一条是唯一痕迹（§3.6）。
- 幂等：`nm:`/`mj:` memoization + `mj:` 值所携的代数 + 水位双因素防「修改后复活」；判重锚 = 早入者链 `merge: superseded by` 落款。

**profile**——逐 owner（∪ team）画像。

- owners = transcripts DISTINCT owner ∪ memories personal 持有者 ∪ **team scope 持有者**（`team:` 前缀库取前两段，子 scope 归首段 team）。
- 聚合轮：personal 轮聚合本人库；team 轮聚合 `team:<name>` 主库 ∪ `team:<name>:*` 子树（隐私边界：不含成员 personal 库）的 **user/feedback 型 active** 记忆，排除画像件自身防自引用。
- 产出：LLM 中文归纳 → `lt:profile:<该库用户段>` 单键 upsert 的 **active user 型画像**（自动批准；内容不变 no-op；同 id 版本链可回滚——update 分支不落 approved 事件；逐 owner 一条 `dream.profile` 事件）。画像轮的 upsert 不冲掉置顶位——正文照常随画像轮演进，置顶一条画像行 = 画像全文常驻、不是冻结在某一版（§3.6）。单键探测绑定 owner 自己的库（别的库里的同键行不当锚、不更新），同库多行取首见的未归档行（pending / conflict 行照旧被更新——内容变化时会翻回 active，处置口径记后续账），且在归纳调用之前探测（「内容未变」比对的是探测时刻取回的那一行）；画像件已归档是人的处置——不动，计 `skipped_archived`（事件同名键），水位照推进，不调 LLM，本轮接着处理下一位 owner；归纳调用进行期间才被归档的行仍会让本轮报错一次（下一轮按已归档跳过）。
- 幂等：`pf:o:<owner>` 输入水位（max modified_at——状态翻转也推进水位）；team owner 直入 `pf:o:team:<name>` 命名空间；memo 仅在归纳落定后写（失败轮重试）。

**entity**（第五位，profile 后同轮）。

- 对 owner 两段 `personal:<owner>` base scope 内的每条新 active 记忆——**唯一的扫描集**：team / project scope 恒为空图，三段 project 子 scope 不在扫描集内（覆盖边界见 §7.5/§10）——LLM 逐条抽「实体-谓词-实体」三元组 → 实体名规范化（大小写折叠）+ **三级判同**：
  - ① canonical 名精确命中 → 复用 id → ② 别名精确命中（entity_aliases）→ 解析到 canonical id → ③ 未命中者**批量单次保守 LLM 判同**（「明确同一现实对象才 same」）；
  - same 落别名行（source=`dream.entity`；**canonical 名永不改**——保 UNIQUE(scope,name) 合并不变量与 id 稳定）；
  - distinct / 判同调用失败或输出不可解析时回落新建实体（计数跳过、水位不回退；chat 不可达则整轮中止）。
- **输入恒脱敏并截断**：title / body 不论 `[dream] redact` 开关一律先脱敏，再按 120 / 480 字符截断——120/480 这两道限额不出现在其他 pass 的 LLM 输入上。
- 关系合并落 entities/entity_relations（**每条关系带 source_memory_id 溯源**——Mem0 无此，lingtai 特色；有向三元组不折叠方向；scope 纪律与全库一致，跨 scope 不可见）。
- 异步产图不阻 add 主路（Mem0 是 add 时同步抽——dream 异步形态与 encode 同哲学）。无 chat 时整 pass 跳过——没有规则降级通道（单次 warn）。
- `[dream.entity_graph] enabled` 缺省 **false**（成本闸门——逐记忆一次 LLM 调用，读数后再议缺省）；无 chat 时 pass 内自 skip。事件 `dream.entity` 的 payload 带 additive `aliases_linked`/`disambiguated` 计数键（误合观测边界记档在 §10）。
- 幂等：`ent:o:<owner>` 水位（首扫全量回填存量——水位零起）；同记忆重抽不重复建实体（UNIQUE(scope,name) 幂等合并）；判同否决 memo `ea:<owner>:<hash16>`（待判名集 × canonical 集的内容哈希不变不重送 LLM）。成本收敛：判同只发生在精确未命中的名上，别名库丰富后稳态零判同 LLM 调用。

**promote**（第六位，entity 后同轮收尾）——**2026-12-16 起缺省关**（奥卡姆批 H）：`[dream] promote = false` 短路该阶段（轮次照跑；显式 `promote = true` 开回）。

- **L1 personal→project 晋升 + L2 project→team 泛化（同轮紧随）**：近窗（`promote_scan=500`，无水位）active 三段 personal semantic/procedural。
- 每条依次过「资格门 → 防重三路 → LLM 判定」：
  - 资格门（`is_member` 四参）：scope_acl `(project:<slug>, owner)` 显式行 writer|admin，**或**成员默认 ≥Writer（四参扩：成员默认子树资格）；reader 观察、无行且无成员行不晋、超管旁路不获资格。
  - 成员默认通道当前生产消费方为零（L1 目标不落 team 子树；L2 相无资格门——设计使然，授权载体 = project_team 映射面）；纯函数测试锁定，属前瞻基建。
  - 防重三路：`lt:promote:<id>` 指针 / `pv:<id>:<hash16>` 内容寻址否决 memo（编辑救回）/ 目标库 knn top-1 ≥ `promote_dedup_sim=0.6`。
  - LLM 判 worth_sharing + confidence。
- ≥ `promote_confidence_floor=0.7` → `project:<slug>` 新条 **active**（逐字复制、confidence 0.5、`memories.approved` + on-write 对账钩子）；低置信 → **pending** 进 /review；!worth → `pv:` memo。已晋升 / 已泛化的指针防重只认目标库（`project:<slug>`；L2 是映射到的 team）里的指针行——别库的指针行不压制，映射改过的 team 重新获得泛化。
- L2：两段 project 候选经 **project_team 归属表**解析 team 目标（无映射跳过），等价簇只作判定信号**零写入**，org_level+confidence ≥ `generalize_confidence_floor=0.8`（比 L1 严）→ team scope 新条（sources = 候选+簇成员各一条 `lt:generalize:<id>`），落点服从 `generalize_require_approval`（缺省 `true`）：**开关为 true 或置信度低于下限即落 pending 人审；只有开关置 `false` 且过线才 active**——落 pending 的 L2 产物同时跳过 on-write cross_check。
- 判定/共享同一视图：LLM 看到的是脱敏后的**全文** title/body（`sanitize_for_judge`——任何长度不截断；被共享的与被判定的出自同一函数），落库的即脱敏全文。
- **双活铁则**：原件永不改动、删原件不级联（`source_view` 可溯源）。事件 `dream.promote` 非全零轮一条。
- 幂等：无水位，幂等由三路防重承担——chat 不可达整轮 Err，下轮重扫同窗、不丢不重；`pv:`/`gv:` 内容寻址 memo（title+body FNV-1a——原件编辑 hash 失配自动解锁重判）；单条 LLM 失败计数跳过（解析失败不写 memo）。
- **结构性零资格短路**：无任何 `project:` ≥Writer ACL 行且映射空 → 扫描前全零轮提前返回（缺省部署稳态安静）。

### 7.5 实体图谱为什么（价值叙事）

向量检索回答的是「什么与 X 相似」——但用户常问的是关系型问题（「A 和 B 什么关系」「谁参与过 X 的决策」），相似度排序恰好答不好这一类。

dream entity pass 补的就是这个缺口：从记忆中抽取「实体-谓词-实体」三元组（每条关系带 `source_memory_id` 溯源），检索命中时附 `graph_hits` 独立上下文块——命中实体 1-2 跳关系子图的线性化文本——Agent 无需多轮检索即可把**关系网络**整体带进 prompt。

- 不与记忆边图谱分工：`memory_edges`（memory↔memory 相似边）已于 2026-12-14 退役——「实体周围的关系网」由实体图谱独立回答。
- dream 侧走**三级判同**（别名/消歧——见上 entity pass），查询侧（`search_graph_hits`）token 匹配的候选名集 = **canonical 名 ∪ 别名**（别名命中解析到 canonical id 进种子——`graph_hits` wire 零变化，别名在匹配过程内消化；别名拉取 fail-open）。
- 实体图谱另有**直连 REST 读面**：`GET /api/graph/entities?seed=<名>&hops=1|2&scope=` 返回种子邻域——节点带**子图内**无向 `degree`、边保持有向三元组 + 溯源（仅限 REST，MCP wire 不变；底账视图不滤状态——与 graph_hits 为检索块标注 `src_status` 的做法有意不同）。

- **覆盖边界**：dream pass 只扫两段 `personal:<owner>` base scope，故 team / project 库恒为空图，三段 project 子 scope 不被抽取（§10）。查询侧 `graph_hits` 还需另外两个条件：请求 scope 必须是**精确**的 `personal:` scope——无 scope 检索或尾星前缀检索无锚可依、回空块——且 `[dream.entity_graph] enabled` 必须开（缺省关）。

### 7.6 实证对照（QA-judge）

devqa 数据集（218 条查询；实体库 2978 实体 / 2695 关系）两臂 QA-judge 读数把这段叙事落进数据——对照臂（检索 top-5 正文作上下文）0.5275，图谱臂（同 hits + `graph_hits` 三元组文本进上下文）0.5596——**+3.2pp（相对 +6.1%）**，`graph_hits` 覆盖 211/218 条（96.3%）。

- 与检索排序不设图路（§6.1）对读：把图塞**进**排序（RRF 第三路）实测 **-19.4% MRR**，为负收益；把图放**在**排序之外（独立上下文块）QA 实测 +3.2pp——「图的价值在排序外消费」。
- 统计诚实备注：n=218，点估计为正不构成强显著（+7 题 ≈ 0.94σ）；生成与判分同模型（自评偏差——QA-judge 已知局限，见 docs/testing.zh-CN.md）；强化路径（多 seed / 异模型 judge / 分 subset 归因）待做。

### 7.7 stats 与关停开关

- `/api/stats` 的 dream 段恒六键（encode/audit/upgrade/merge/decay/quality——冻结；`audit`、`decay` 与 `quality` 已退役、恒为 `null`，不再从 events 回放），三个在役键各取该 kind **最新一条**事件 payload。encode 级逐 owner 落多条事件后，该段显示**最近处理 owner** 的报告（调度层才消费聚合报告；payload additive `owner` 键标识归属，全量经 events_tail/events 表回放可见）。
- `dream.profile`、`dream.entity`、`dream.promote` 经 events_tail 可见（stats 六键冻结不含）。
- additive 顶层 `prospective` 段 `{pending, fired_24h}`（语义见 §7.8）在 dream 冻结段之外——沿 auto_review additive 段先例。
- 另增两个 additive 段：顶层 `invalidation`——dream 自动失效质量回路：最近 2000 条 `actor=="dream"` 扫描事件按落款前缀分列（`by_decay` / `by_feedback` / `by_audit`——三者均仅历史读数：对应 pass 都已退役，数字只反映存量事件；`auto_invalidated` = 三者之和）+ `vetoed`（人工否决——扫 `veto:` 前缀恢复 reason）+ `conflict_open`（复用 `memories_by_status`）；顶层 `auth`——`{invalid_token_5m, anon_throttled}`，认证失败节流器与匿名限流器的进程生命周期内存计数直读（§4.1/§8.1）。
- 写入面观测，另增一个 additive 顶层段：`auto_review`——`{auto_approved, conflict_opened_after}`，各按该 kind 最近 2000 条事件统计（自动批准 = reason 带 `auto:confidence` 前缀的 `memories.approved` 行的去重 id 数；再看其中有多少随后被 `conflicts.opened` 指涉——阈值校准的精度回流信号，读作「已被证据推翻」而非「一定正确」）。
- 关停开关：
  - `[dream] profile = false` 跳过画像级；`upgrade_scan`/`merge_scan` 为 0 时对应级关闭；
  - `promote = false` 或 `promote_scan = 0` 关闭晋升级；
  - `[dream.entity_graph] enabled = false`（缺省）整体短路——重新启用从上次水位续扫，不丢存量；
  - 三浮点键（promote_confidence_floor/generalize_confidence_floor/promote_dedup_sim）消费时钳 [0,1]，NaN 启动校验报错。

### 7.8 保留、TTL、不可信隔离与到期触发

进出底账的生命周期边界（列级底座 = §3.1 DDL；迁移项 = v20/v21/v22/v25 + v26 events 索引）。

**transcripts 保留（v20 tombstone）。**

- 原始会话层加 `purged_at` 列（NULL = 活行；SQLite TEXT / PG TIMESTAMPTZ）。保留策略**默认启用**：`[transcripts] retention_days = 30`。缺省值 30 天来自用户裁定与业界锚点：Claude Code 本地 `cleanupPeriodDays` 30 天、云端 30 天，Codex Chronicle >6h，Copilot 90 天分层。提炼层长寿命不动，只有原始层短。
- 过期是 tombstone 化而非物理删：单语句 `content` 置空 + `purged_at` 落时刻；行与全部元数据列留驻。
- 指针不断链：`lt:t:` 行 id 消费面（`GET /api/transcripts/{id}`、MCP `source_view`）回 200 + `status=purged` 而非断链 404；新代内容寻址指针经 changed→purged 降级路径（同样不断）。
- 两档豁免保内容：**被引用**（active 记忆 `sources` 的 `lt:t:` 指针含行 id——非 active 引用不豁免；两代指针都匹配：旧行 id 指针按 id、新代内容寻址指针按 session_id 段）与 **未提炼**（行 id 超 owner dream 水位 `enc:o:<owner>`，或无水位——从未提炼）。被引用的匹配两后端都是元素级精确匹配（元素须以 `lt:t:` 打头；无前缀的 source、`LT:t:` 大小写变体、行 id 跨相邻两个元素切断、`_` / `%` 通配读法都不豁免）。2026-12-20 起被引用豁免按属主绑定：引用行必须落在转录属主自己的库——`personal:<user>` 或其三段子 scope，`user` 即转录的 owner，信任态 owner `default` 映射到 `personal:<default_user>`；他人库与非 personal scope（`project:` / `team:`）里的引用不豁免任何转录（合法的 `lt:t:` 行只出生在转录属主自己的 scope 族里——跨属主引用只来自存量伪造行，它们不删不改、从此只豁免自己属主的转录）。调度器从 `[dream] default_user` 取值。
- 调度器（retention_sched.rs，持调度角色；每 `[transcripts] interval_secs = 3600` 秒一 tick，钳 ≥60）单轮批 ≤500 最老先清、首轮前 warn 存量预警（旧库命运可见；export 是逃生舱）、有清理轮落 `transcripts.purged` 事件、tombstone 退出 dream encode 候选集。

**events 分级保留（v26 `idx_events_kind_at` 索引；PG v27）。**

- events 表 append-only，仅两类受控变更（§3.1 / §8.1）：purge 匿名化 UPDATE 与这里的白名单 DELETE。`[events_retention]` 是**白名单制**：只有 `retire_days` 列入的 kind（kind → 天数；值为 0 = 该 kind 不清）会被删——表外的 kind（含未来新增的事件常量）永久保留。
- 缺省：`enabled = true`、`interval_secs = 86400`（钳 ≥600）、`retire_days = {"memory.exposed": 30}`——缺省白名单只有 `memory.exposed` 30 天一项：该事件已退役、不再写入，缺省项只为把存量排空（升级后约 30 天内清完；自定义过 `retire_days` 的部署整表替换、存量不自动清——现状即如此）。逐 kind 删 `at` 早于窗口的行（`WHERE kind = ? AND at < ?`，即复合索引的谓词）；`events.pruned` 事件（`{kind, deleted, before, retire_days}`，actor `retention`）**只在实际有删除的 kind 上**落——稳态安静。`enabled = false` = 不 spawn 循环；首个 tick 立即执行，启动即清掉已过窗口的存量。

**记忆 TTL（v21）。**

- `memories.expires_at`（NULL = 永续；SQLite TEXT / PG TIMESTAMPTZ）。过期是**读面动态隐身**而非状态变更：`expires_at` 已过的行缺省退出列表与检索（`include_expired=true` 显式可见；`GET /api/memories/{id}` 照常带字段直取——TTL = 检索不可见而非不存在）。
- 写入面收可选的绝对时间 RFC3339 键（REST save body / MCP `memory_add` additive 键；写入时归一 UTC，非法 400）。
- 不设 dream 清理 pass，也不动状态机（业界「提炼层长」共识 + 软失效铁则；原始层的量级治理已由上面的保留策略承担）。
- 过滤落点分两处：列表面 SQL 下推；检索面在融合后 retain（与行过滤同点位——候选元数据在场，零额外查询）。元数据缺项的行保活，可用性面 fail-open，保证「无 TTL 数据的世界逐字节零漂移」。

**不可信隔离（v22）。**

- `transcripts.untrusted`——外部上下文标记，capture 面可选 payload 键置位（请求参数非配置键）。行照常落库读面照常（`lt:t:` 溯源不受影响）；dream encode 门 SQL 下推排除（`untrusted = 0`），不可信会话不进提炼（防污染：抓取/粘贴的外部上下文污染不了提炼层）。
- 第十九张核心表 `conflicts`——裁决队列底座；列与语义见上 DDL 与 §8.2 裁决流。纯加列/建表零回填。

**到期触发（v25；PG v26，prospective memory）。**

`memories.trigger_at`（到期时刻）+ `fired_at`（一次性触发记账与去重键）+ `idx_memories_due` 部分索引（只索引挂账未触发行——v21 has_ttl 先例）。**TTL 的镜像**：`expires_at` 到点 = 消失（负向生命周期），`trigger_at` 到点 = 浮现（正向提醒）——时间维度的两半。

- **写入面**（与 `expires_at` 同一单点归一 UTC；非法 → 400/`invalid_params`；过去时间合法 = 下轮扫描即触发——是特性不是错误）：REST save body 键、MCP `memory_add` additive 键、PATCH 编辑面（传值即重挂——`fired_at` 重置 null，新触发周期）、upsert update 分支（三态：传入即设/不传保旧/空串视同缺席）。行仍落 **pending**——pending 行不触发，审批通过才进扫描面。export/import 携带两字段（TTL 口径）。
- **调度器**（`due_sched.rs`，持调度角色；`[prospective] scan_secs` 缺省 60（钳 ≥30）、0 = 关——段缺席即缺省生效，dream 调度器缺省开先例）扫 `trigger_at <= now AND fired_at IS NULL AND status='active'`（走部分索引），单轮批 ≤200 最老先触发。**fire = 单事务**（`fired_at = now` + `memory.due` 事件，actor = 常量 `"prospective"`，payload `{memory_id, body, trigger_at, scope}`——完整 payload 供 webhook/listen 消费面）；`fired_at` 去重键保证一次性（重复扫描不重触发）；首个 tick 立即（回补：停机期间到期的行启动即触发）。**行本体不动**——不删除、不降级、检索面照常。
- **消费面**：三面共用事件/列表流——webhook（拉取游标投递，完整 payload）、`GET /api/events`（kind 白名单 + id 键投影）、hooks 会话启动到期注入（`lingtai due` 经 `GET /api/due`，不限时间窗——已触发未 ack 行一直列出，最老先呈现；hook 至多注入 30 条（截掉的条数在段尾报出）；webhook 配方可拉起无头 Agent 处理，见 docs/recipes/due-reminder-webhook.md）。encode NL 提取（§7.4 增补段）是第四个供给侧入口：会话中的将来约定内生长出 `trigger_at`。
- **ack（消费确认）**：`POST /api/memories/{id}/ack` / MCP `reminder_ack` 单事务双字段归零——「这件事处理完了」：行保留为普通可检索记忆，天然退出一切到期目录（谓词要求两字段在场），落 `memory.ack` 事件（payload `{memory_id}`，actor = 确认者身份——due→ack 成对可查的观测闭环）。**幂等**：对无 trigger 行 ack 是 no-op `200 {acked: 0}`。不加第三列——ack = 两字段归零即全部状态。
- **stats**：additive 顶层 `prospective` 段 `{pending, fired_24h}`（§7.7；dream 六键不动）——「配了没反应」排障定位。
- **递延**：cron 周期提醒（一次性先行；周期性事项是日历的领域）与 due 行检索面加权/置顶（排序面「加信号」家族六连负——检索面零改动）。

## 8. 治理（怎么管）

治理叠在写入路径之上：append-only events 审计（§8.1）、两条裁决流——矛盾裁决与 agent 提案门（人工裁决，或个人库的自动审——§8.2，由下图承载）、per-user 导出/抹除生命周期（§8.3）——§8.4 把同一栈收拢为记忆投毒防御矩阵。

![治理流：矛盾裁决与提案门](images/governance-flows.zh-CN.svg)

### 8.1 events 审计

events 表 append-only——仅两类受控变更：§8.3 的 purge 匿名化 UPDATE 与 §7.8 的分级保留白名单 DELETE：dream 各 pass、审核动作、ACL 变更、门禁拦截、用户生命周期与登录事件等全量记录（kind/actor/payload/at）；`/api/stats` 与 UI `/app/stats`、`/app/review` 消费。

- 用户面十二类 `user.*`（枚举与 payload 键见 §4.3；token 本身任何 payload 不出现）。**失败登录审计姿态**：对确实携带 token 的请求答 401 落 `user.login_failed` 审计事件——每 token 指纹每 5 分钟窗至多一条（payload `{reason:"invalid_token", count, token_fingerprint}`；指纹为 sha256 前缀，绝不含 token 本体；重复计入 `count` 字段，活窗总数经 stats `auth.invalid_token_5m` 读出）——暴力破解**可见性**而不产生事件洪水。自失败登录限流起，同一 kind 另承载**真做了校验的错口令登录**各一条（`reason:"invalid_credentials"`，payload `{username, ip, face, blocked_by}`——§4.2），任何登录面的错凭据应答都不再是无事件的；被限流拒绝的尝试（429）不落行。深度稽查仍归 LDAP 服务器（§4.2）。
- 两处记档的例外：purge 匿名化改写（§8.3——一条 UPDATE；幂等、其余 kind 的 payload 不动）与分级保留白名单 DELETE（§7.8——只删 `[events_retention] retire_days` 列入的 kind，逐有清理的 kind 落 `events.pruned` 自审计）；其余 kind 与其余路径的 append-only 契约逐字保持。
- 第十类 kind `user.purged` 即 purge 的 tombstone（§8.3）；第十一/十二类为 `user.profile_updated` / `user.login_failed`（§4.3）。
- **审计浏览的按值筛选**（`GET /api/audit?payload=<key>=<value>`；线值契约见 docs/api.zh-CN.md §1.8）建在方言 IR 里（`query_ir::build_events_where`——行查询与 COUNT 同一 WHERE 栈）：键作为参数绑定（SQLite 绑 JSON 路径串 `$.<key>`、PG 绑 `->` / `->>` 的键文本），绝不拼进 SQL；布尔与文本是**类型敏感的 JSON 等值**——SQLite `json_type(…) = 'true' | 'false' | 'text'`（字符串本体再 `json_extract`，一律外裹 `json_valid` CASE：SQLite 的 JSON 函数对坏载荷报错）、PG `(payload -> key) = 'true'::jsonb` / `= to_jsonb(text)`——字符串 `"true"` 与数字 `1` 都不命中 `true`，文本也不命中数字或布尔的拼写；`null` 是文本取值读作 NULL，JSON null、键缺席与 payload 不是对象三者在两后端同读数（`!null` 取反面）。
- **状态事件**：`memories.approved` / `memories.invalidated` 由 `Lingtai::set_status` 落——无论调用方（REST status 面、UI 按钮、dream 的矛盾/仲裁翻转），审计行都经该咽喉落定，payload `{memory_id, reason, confidence}`——但并非仅此一处：dream 各 pass 的产物直接 active 时自行追加 `memories.approved`（encode / upgrade / profile / promote L1 与 L2 / cross_check；encode 的写入时校验留 pending 的候选改落 `memories.added`——§7.4；正文被写入时校验换成更正的候选，其 `memories.approved` 行带判词与被换掉的草稿——§7.4），`ledger.rs` 的 capture Rewrite 联动另追加一条 `memories.invalidated`（`{machine, session, memory_ids, overflow}`，§5.1）。stats invalidation 分列按 `actor`（"dream" vs 人工）与 reason 落款前缀推导，不靠另立事件 kind。回滚（归档行的恢复之路）另落自己的 kind——`memories.rolled_back`（`{memory_id, version_no, from_status, to_status}`，2026-12-23 起由 store 的 `rollback_memory` 在回滚事务内写——此前由 `Lingtai::rollback` 在事务提交后旁路写）；`approved` / `invalidated` 都不落，stats 计数不把一次恢复读成新批准。

**已退役的检索反馈线。** 检索反馈线（信号采集、曝光日志、dream 反馈隔离级）已于 2026-12-13 退役，三个事件种类（`memory.feedback` / `memory.exposed` / `dream.feedback`）留作历史只读（常量、种类目录项与审计白名单项保留），见 `docs/archive/specs/2026-12-13-occam-b-feedback-retire.md`。

### 8.2 矛盾裁决与提案流

两条流转由下图承载；文字只留语义与边界。

**矛盾裁决流。**

- 来源：队列的现行生产者只有 on-write 钩子的 new_suspect（`on_write_suspect`，左旧右新对）——置目标 Conflict 态**并**在 conflicts 行落表时追加 `conflicts.opened` 审计事件。`audit_unverifiable` 一类（左 = 记忆 id、右 NULL）由抽查 pass 落至其退役（2026-12-15）为止，此前也由 feedback pass 的隔离产生（至其 2026-12-13 退役）（其 `conflicts.opened` 事件带 additive 的 `trigger: "feedback"` 标记）；该类现已无生产者，存量行仍按现行流程可裁。
- 队列 = `GET /api/conflicts`（owner 门；显式他人 owner 403）；人工裁决是终态单点 `Lingtai::resolve_conflict`（REST `POST /api/conflicts/{id}/resolve`），四分支状态机：双侧 confirm 择留（kept 侧 Conflict→active 恢复，被弃侧走版本链快照归档，reason 签名可回滚）；单侧 confirm 恢复裁决对象；dismiss 按误报恢复在场两侧；行一次性转 resolved/dismissed（再裁 409）。
- **否决落款**：另一条恢复路——status 面把 conflict 行翻回 active（`POST /{id}/status`）——是 dream 自动失效的人工否决通道：审核页落款 `reason = "veto:review"`，reason 原样进 `memories.approved` 事件与版本链快照。stats `invalidation.vetoed` 恰好扫描该前缀；现行没有 dream 生产者会把这类行重新入队——`audit_unverifiable` 一类已无生产者（§7.3）。
- 记忆迁移 + 行终态 DAO 单事务落定、逐迁移行同步检索索引（Conflict/Archived 即时对检索不可见）、`conflicts.resolved` 审计终态（warn-not-fail）。
- 版本链全程是安全网——弃置皆快照、恢复皆翻转、永不物理删。

**过门禁自编辑形态（agent 只走提案）。**

- 批准经两扇门进同一门面 apply 分支——人工（`POST /{id}/status` / UI 状态按钮，Admin 门不变）与自动（个人库的 edit / deprecate 提案，自动审策略在场时同调用内应用、actor 记 `auto`；置顶目标的提案不经自动门——恒走人审，§3.6）。Lingtai 门面在该处检测提案行并**单事务** apply：edit 先版本链快照再全量改写，事务提交后落审计事件、同步索引，最后才重嵌（嵌入端点挂着时前两步不受拖累——回滚同样把重嵌排在最后，只是先同步索引、后落审计事件；2026-12-23 起）；deprecate 把目标置 conflict（「过时勿信但可追溯」）；提案行同事务归档；驳回只归档提案行，目标不动。
该事务在落任何写入之前按下面的次序过三道守卫：提案行的版本链上须没有应用快照（首道守卫——见下句），提案行须与目标同 scope（合法提案行恒创建在目标所在 scope，跨 scope 的指针即伪造行——批准权查的是提案行所在 scope，客户端自带的指针只可能是写面开始拒绝保留提案指针（`MemoryService::add` / `update`）之前的伪造行；守卫让那个 scope 恒等于目标所在 scope；不符答 422——这类行其余的旁效见 §10 已知边界），以及须满足可选的期望置顶态（`expected_target_pinned`——Web UI 三个批准入口带上〔详情页与审核页单条重取后带确认时看到的置顶态；审核页批量把目标置顶的提案排除在批量外、其余带「未置顶」〕，自动审恒带「未置顶」；不符答 409、两行都不动；不带键时行为逐位不变〔返回行、事件、拒绝文案〕，SQL 多一个恒真谓词）。2026-12-29 起同一事务里、置顶检查之前多一道可选的期望提案内容版本（`expected_proposal_version`：调用方声明确认时看到的提案行自身版本链上最新快照号——审核人看到的是什么内容、批准的就是什么内容；事务在取到提案行的行锁之后读链上 `MAX(version_no)` 比对——不符答 409、两行都不动，负数 `Invalid`，不带键不比对；判定排在 pending 检查与已应用守卫之后、置顶检查之前——两个前置条件都不符时客户端拿到的是版本那条 409；PG 上比对的数是提案行锁之后读到的，扣着提案行的事务刚提交的快照看得到；自动审的应用不带版本）。首道守卫（2026-12-24 起）按版本链判「已应用」：链上有 `"proposal applied"` 快照的提案行是终局，状态列是什么都不再被批准——指针解析之后即答 422，还没到目标侧的任何判定；只有回滚守卫（2026-12-23）之前回到 pending 的存量行碰得到它，自那道守卫起不再产生。判定自身不取锁：能让链上多出应用快照的写者只有另一个 apply 事务，它把提案行归档。PG 上 apply 事务先无锁读提案行一次、只为取目标 id，再对目标行取 `FOR UPDATE`（第一个取锁点——与改动前相同：此前快照步先锁目标行、归档步后锁提案行），再对提案行取 `FOR UPDATE` 并重读：pending 检查、指针复核、已应用守卫与版本比对都用这一份带锁的行，所以并发双发批准在目标行上串行化：败者在胜者提交之后取到目标锁，再锁提案行、读到归档态，在 pending 检查处被拦——文案与归档步 0 行臂那句相同（那一臂留作纵深防御；不扣锁时 20 次实测也全部落在这里）。钉三处：并发双发批准（另一会话扣住目标行，等两个事务都排到行锁上再放锁）、取锁点（目标行被别的会话扣住时，提案行对 `NOWAIT` 取锁者仍是自由的）与版本读取时点（另一会话扣住提案行、链上有一条未提交的快照：apply 排到提案行上，放行后答 409——把比对的数挪到取提案行锁之前读就会放行）。无锁读到取锁之间指针变了的提案行答 422（防御性的——写面拒绝保留指针）。锁序目标行 → 提案行与改动前相同，并与 per-user purge 的多行 `DELETE` 同序（它按堆序逐行加锁，目标行先于提案行入库）；与 PATCH / propose / rollback 的单行锁无环，两个 apply 不会都提交。purge 那侧的残余：堆序与 id 序不一致时理论上仍有环——PG 死锁检测掐掉一边（500）、两边都可重试；存量，不是这一批引入。拒绝形态：提案行非 pending / 无指针 / 已应用 / 目标在别的 scope / 目标已归档 → `IllegalTransition`（422）；提案行或目标行缺失 → `NotFound`（404；PG 上目标行缺失的判定排在提案行侧的判定之后——缺失的行不占锁，拒绝次序两后端一致）；置顶或提案内容版本前置条件不符 → `Stale`（409）——都不动两行。并发保证以库缺省隔离级别 `READ COMMITTED` 为前提——仓内没有钉死（一律 `pool.begin()` 取库缺省）；缺省更严时并发置顶会让 apply 的行锁等待以 40001 收场 → 500：fail-closed，但不是 409。
- 每目标同时至多一条 open 提案，且在目标所在 scope（edit/deprecate 不分；2026-12-19 起互斥查询与 409 的 `existing_proposal_id` 只认与目标同 scope 的 pending 提案行——跨 scope 的行——守卫之前造出的伪造行，或目标事后被迁了 scope 的合法提案行——既不占互斥、也不被点名）。2026-12-29 起占着互斥位的在席提案已应用过时（被复活的已应用行），409 正文多 `existing_proposal_applied: true`、文案给出路（去审核队列归档那条行后再提）——MCP 工具面答同一句；判定是服务层单点，store 的互斥查询不动；审计事件 `memory.edit_proposed` / `memory.deprecate_proposed` / `memory.edit_applied` / `memory.deprecate_applied` 记录提案生命周期，不含记忆正文；两类 applied 事件另带 `target_pinned`（应用时目标的置顶位——`true` 记应用时目标已置顶——不出自两条内置自动路径——只来自它们之外的批准；知情确认是请求的属性，不是 actor 的属性）。2026-12-21 起两类 applied 事件另带 `expected_target_pinned`（知情位——请求带的那个布尔值，没带键是 `null`）与 `reason`（调用方原文）：additive 键，`/api/events` 的投影滤掉、webhook 收得到；提案行的归档快照落保留 reason `"proposal applied"`（`lingtai_types::reasons::PROPOSAL_ROW_ARCHIVED`——通用状态路径拒绝调用方带上它，2026-12-29 起 store 的快照入口也拒写：写得到它的只有 apply 事务，经模块私有的不受检内核），这是提案行「已应用」的标记；2026-12-29 起 `versions` DTO 把它算成结构化键 `proposal_applied`（服务端按常量算），Web UI 读这个键、不再比对 reason 字面。
- 信任边界（如实记）：direct 面 team/project 目标操作员可提案（受信操作员原则——批准门仍在 Admin）；personal 目标有镜像 source_view 的 owner 自查门。

### 8.3 per-user 生命周期：导出与分层抹除

`GET /api/users/{u}/export?format=jsonl|md`（超管或本人——普通用户强制 `u == 请求者`，owner 硬门同款；信任态按谓词直取）+ `POST /api/users/{u}/purge`（仅超管；scope `memories` 缺省 / `full`）构成 GDPR/离职清理面。

- 抹除是**分层**的（GDPR 通行形态）：
  - 个人数据本体**物理删**（`personal:<u>` 子树：记忆 + 版本链 + 向量 + 触碰边 + personal 实体图谱；full 档加 transcripts + handoffs；显式级联表序单源在 `purge_ir.rs`——FK 依赖序一份清单两后端循环，方言占位差异经与 §2.1 同一 `Dialect` 消解）；
  - **共享资产不删**（project/team scope 保持——即使源自该用户，晋升后是团队资产）；
  - events 审计流**purge 恒不删、只匿名化**——`actor` 与白名单 `user.*` 族 payload 的 username 键（含错口令 `user.login_failed` 行的 `username`；该 kind 不带此键的行跳过）改写为 `human:purged:<sha256(username)[..8]>`（同人同标识、不可逆、可区分）；白名单行上的 `ip` 键——`user.*` payload 里唯一带客户端地址的键——删除。匹配的是**被尝试的用户名**：抹除用户 A 触及 `username` 为 A 的行，不管是谁发的——冒用 A 的攻击者留下的行同样丢掉地址，而 A 自己把用户名打成 `aalice` 留下的那行带着 A 的地址却不动（审计行不记发包者的账号——actor 是 `anonymous`——没有可用来按 A 的地址匹配的依据）；
  - **payload 内嵌面**（规格 §七-9 裁定，2026-12-31 定稿）：操作者行（events 表 `actor` 列 = `human:<u>`）的 payload 内嵌 `$.actor` 键在值恰为 `human:<u>` 时改写为同款 `human:purged:<sha8>` 哈希（值谓词——精确、不枚举 kind）；payload 内嵌 `$.reason` 键在场且非 JSON null 时改写为固定占位 `"purged"`。自由文本哈希无意义（原文本身就是数据），reason 一律**替换不哈希**——GitHub ghost / GitLab redacted 同型：事件结构稳定、审计读者看得出「曾有 reason、已被抹除」。覆盖面 = 应用事件的调用方 reason（`memory.edit_applied` / `memory.deprecate_applied`——n13 知情批准审计位）、状态事件 reason（`memories.approved` / `memories.invalidated`）与白名单行的服务端枚举 reason（`user.login_failed` 的 `invalid_credentials`）——都是关于被抹除者的处置记录，口径统一（键在场 → 占位），不做会随 kind 增长而漂移的枚举/自由文本分类。同款占位也作用于幸存共享 scope 版本链的 `reason` 列（非 NULL 行——本就没有 reason 的保持没有）；
- 该匿名化 UPDATE 是 **append-only events 表上唯一的 UPDATE 面**（唯一的另一处受控变更是 §7.8 的分级保留 DELETE），§3.1/§8.1 如实记档（GDPR Art.30 处理记录是义务——删审计反而违约）。幸存共享 scope 版本链的 actor 同款匿名化、非 NULL 的 `reason` 列同改 `"purged"` 占位（上文 n13 内嵌面裁定）。
- 两档都会顺带清掉该用户的 **owner 键缓存族**，不计入 tombstone：`gen_cache` 中 `l0:o=<u>:` 前缀族的 L0 摘要（表本身已停用——清语句保留，收退役前存量库的残行），以及逐 owner 的 `dream_state` 键（`enc:o:<u>` ∪ 其 `:t:<machine>:<session>` 会话子键、`pf:o:<u>` / `lk:o:<u>` / `ent:o:<u>`）。全局键（历史遗留的 `feedback_cursor` / `decay_cursor` 游标、迁移前遗留键）与记忆 id 族 memo（`ug:`/`nm:`/`mj:`/`pv:`/`gv:`）不动。
- 事务末落 `user.purged` **tombstone** 事件（actor = 操作超管；payload = scope + 十一键 counts + username_purged）——「抹除发生过」的自证。
- purge 幂等（空集重跑 = 全 0 计数 + 再落一条 tombstone）且**与删号正交**（不动 users/user_tokens 行——「重置」语义；离职终态 = purge + 既有 `DELETE /api/users/{u}`；runbook 见 [docs/deployment.zh-CN.md](deployment.zh-CN.md) §6）。
- 已知边界：幸存行指针在 purge 后可能悬空——容忍规则记档在 §10。

### 8.4 记忆投毒防御矩阵

记忆投毒——对抗性内容经文档、抓取上下文或 agent 会话入库、日后左右检索——是长期 agent 记忆公认的独立攻击面；业界共识防御方向 = human-in-the-loop checkpoints、对记忆写入的异常检测、provenance 验证、加密签名。灵台治理栈前三行全覆盖并自加第四行；本小节是唯一对照图（各机制语义留在各自主场小节）。

| 防御方向（业界） | 灵台机制 | 位置 |
|---|---|---|
| Human-in-the-loop checkpoints | 写门：REST save / MCP `memory_add` 先落 **pending**（§7.3 的自动审政策除外——那是按置信度过线的机器批准，在无鉴权部署中缺省开启，不是人工批准）；agent 自编辑走提案门。缺省可见集 = Active-only，pending 行对检索不可见——留在门下的内容无法从读面外溢；被自动批准的内容由下面三层把守。 | §5.2, §7.3, §8.2 |
| 对写入的异常检测 | encode 的写入时校验先对照源段裁决——相反且给得出更正就换更正正文入库、相反无更正留 **pending**（人工批准前不可见，也不进随后的对账），其余条目再由横向对账五裁决：新条与更可信既有记忆矛盾时判 `new_suspect`，落 **conflict** 进 `/app/review`，不进可见集。 | §8.2, §7 |
| Provenance 验证 | 每条提炼记忆携指针族回指来源（`lt:t:`/`lt:e:`）；events 审计 append-only（谁 / 哪条管线 / 何时——purge 只匿名化不删除）；scope ACL 在读时过滤行，租户身份由服务端从 token 解析、客户端不可声明。 | §8.1, §7, §4.7 |
| 不受信来源隔离（灵台独有） | 采集面可选 `untrusted` payload 键：行照常落库、照常可读、`lt:t:` 溯源不受影响——但 dream encode 门在 SQL 下推中排除 `untrusted = 1` 行，抓取/粘贴的外部上下文永不进提炼层。 | §7.8 |
| 加密签名 | **裁定不实现**——已知边界。威胁模型不支持应用层签名：能篡改库的攻击者同样能窃取/篡改同库存放的应用层签名密钥；真解法属外部密钥域（KMS / 全盘加密），与静态加密同一裁定逻辑（deployment §5）。events 审计 + 版本链仍是篡改**取证**层：任何改写可重构、可回滚。 | 本节（上文裁定） |

防御是复合命题：没有单一机制独立成防——pending 门让未审内容不可见、对账标记它进人审、provenance 保它可归因、版本链保它可回滚。攻击者须击穿四层独立防线，而非攻破一个库。

## 9. 运行与运维（怎么跑）

### 9.1 部署形态

两种 serve 形态加每机网关（模式与端口见 §2.3；完整矩阵含置备与 runbook 见 [docs/deployment.zh-CN.md](deployment.zh-CN.md)）：单机 `lingtai serve` 缺省 SQLite；团队 serve 走 PostgreSQL 三件套（事实表 + pgvector + pg_search BM25）与集群角色——无状态 `role=api` 副本 ×N + 持锁单 `worker`（一库一调度器持有者）；`lingtai local` 每机 MCP 网关。

![部署形态](images/deployment-topologies.zh-CN.svg)

### 9.2 备份

- serve 跑快照循环：周期性 `Lingtai::snapshot()` 落 `<data_dir>/backups/`，随后按时间戳文件名序（字典序 = 时间序）清超出 `keep` 的旧快照；失败轮记 error 日志后循环继续。该循环是自有的 plain sleep 循环（唯一不走共享 tick 循环骨架的调度器），仅持调度角色才 spawn；每轮先快照再等待，故首份快照落在启动时；缺省 `strategy = "snapshot"`、`interval_secs = 300`（钳 ≥1）、`keep = 24`（钳 ≥1）；SQLite 的 `.db` 与 PG 的 `.dump` 产物在同目录一并轮转。
- PG 团队形态经 pg_dump 备份；密钥不进日志/argv（DSN、pg_dump 见 [docs/deployment.zh-CN.md](deployment.zh-CN.md) §5）。
- 落盘的检索索引（`<data_dir>/index/`、`<data_dir>/transcripts-index/`）不进任何备份集：它们是可重建的缓存，经不做磁盘同步的 `CacheDirectory` 打开（§2.4）——恢复出的库在下次打开时重建它们；恢复数据目录时带上或丢掉都可以。
- 恢复、灾备与每次启动的自动迁移见 [docs/deployment.zh-CN.md](deployment.zh-CN.md) §4。

### 9.3 安全面

**redact 模式库（redact.rs，14 条模式 / 12 类）。**

连接串（postgres/mysql/redis 等 user:pass@）、密码赋值族（仅 `password` / `passwd` / `pwd`）、Bearer、JWT（eyJ...）、`sk-`、`AIza[0-9A-Za-z_-]{35}`、`AKIA...`、`gh*`/`github_pat_`/`glpat`、`xox[abprse]`（Slack）、**无 scheme 凭据对** `user:pass@host`、**截断 PEM 块**（BEGIN 无 END；行长守卫 {1,4096}）。命中替换为自解释标记 `[REDACTED:<类>（此处原为敏感信息，已由系统脱敏移除）]`（§7.1）并计数。

**已知漏检面（README 声明）**：泛化赋值键、低熵 token、拆分变形、IPv6 userinfo；保守误吃面：`mailto:`、Windows 路径 `C:\Users\foo@bar.com`。静态正则的边界如实文档化，不做虚假承诺。

**其它加固。**

- 密钥不进日志/argv（pg_dump、DSN 见 docs/deployment.zh-CN.md）；LLM api_key 仅进客户端构造。
- Web UI「系统设置」（`/app/settings`）保存的模型接入设置在落库前经 AES-256-GCM 密封，加密密钥由 `[security] secrets_key` 主密钥经 HKDF（域分离）派生；读接口只回「是否已设置」布尔与尾 4 位，审计 payload 只含槽位名，探测端点不落库。覆盖在启动时套用；保存后经热刷新面即时生效（运行中的检索/生成/写入面/dream/采集客户端槽原地重建，构造失败按能力关闭单次 warn——降级铁则）。热刷新是进程内的——一次保存只刷新处理请求的那个进程——所以每个 serve 进程（api 副本与 worker 一视同仁）另跑一个 30 秒的传播循环，从库里重读密文，变了才重建自己的槽位——**密钥文件须随数据库一起备份**（见 docs/deployment.zh-CN.md §4）。
- per-user 限流：`[server] rate_limit_per_min > 0` 时挂 60s 固定窗计数器，键 = **token 指纹**（sha256(token) 前 16 hex；提取与鉴权三通道同源，不查身份表；不豁免超管），一层中间件覆盖 `/api/*` + `/mcp`。
  - 超限答 HTTP 429 + `Retry-After` + `X-RateLimit-Limit`/`X-RateLimit-Remaining`（传输层防护，MCP wire 零变化）；缺省 0 = 不挂（零漂移）；无 token 请求不计数透传。
  - 键说明见 [docs/configuration.zh-CN.md](configuration.zh-CN.md) §1。
- 匿名限流：`[server] rate_limit_anon_per_min > 0`（缺省 0 = 关）再挂一个 60s 固定窗计数器，键 = **客户端 IP**（IPv6 按 /64 计），叠在鉴权中间件外层，只罩程序化前缀 `/api` / `/mcp` / `/oauth` / `/.well-known`——无凭据请求在认证之前即被拦（per-token 计数器看不到的暴力破解面）；带凭据的请求透传给 per-token 计数器，UI 静态资源 / `/login` / `/metrics` 不受罩，取不到对端地址时 fail-open。此处的 429 累计进 stats `auth.anon_throttled`。客户端 IP 缺省取 TCP 对端；`[server] trusted_proxies` 列入反代网段后改取 `X-Forwarded-For` 自右向左第一个非受信地址，全部头行当一行读（名单缺省为空，直连客户端永远无法自选限流键）。
- 失败登录限流（§4.2）：错口令登录按账号与客户端地址两个维度在滑动窗内计数（`[auth.ldap] login_*`，缺省 15 分钟内 10 / 30 次，配了 `[auth.ldap]` 即开）；到阈值后登录答 429 且不外呼 LDAP，每次真做了校验的失败落一条 `user.login_failed`。客户端地址与匿名限流同取 `trusted_proxies` 规则。
- L0/dream 的 LLM 输入侧 redact 是底账链路的唯一防线（L0 元数据 machine/session_id/agent 不滤——与 dream 相同处理，非凭据类）。
- rmcp 3.12 的 streamable-http 入口自带 **Host 头 DNS rebinding 防护**（缺省允许列表仅 loopback，非 loopback Host → 403）；serve 装配面**显式关闭**（`disable_allowed_hosts()`，零漂移裁定——serve 绑 0.0.0.0 且反代/容器网流量 Host 非 loopback，此前行为与 Host 无关）；需收紧的部署在代码面改 `allowed_hosts`（不设 config 键）。差异与收紧路径记档于 [docs/deployment.zh-CN.md](deployment.zh-CN.md) §5.7。
- UI 动态文本在静态工作台的每处插值客户端转义。服务端不渲染 HTML；OAuth 同意页的 client 名任何人都能经开放注册面写入，只以 DOM 文本落页，且只在服务端重新校验通过后才建提交表单。SQL 全程参数化绑定（含时间过滤边界归一串）。
- transcripts 原文未脱敏，租户隔离（owner 门 + 交接单窄放行不变式 owner==from_user）是其安全边界。**手工写入面同样不脱敏**：redact 只作用于 dream 的 LLM 管道、L0 与 ingest 切段——REST save / `memory_add` / PATCH / upsert-by-source 的原文照常入库。
- **会话结束 hook 的投递路径**（2026-12-13 起，[docs/integrations.zh-CN.md](integrations.zh-CN.md) §3.1）：hook 只登记——待发记录是会话文件路径的指针，不含会话正文、身份与凭证；投递由脱离 hook 的后台进程经 ingest 切段完成，**过凭据 Redactor、切段、带 `at`**（此前它直送原始 JSONL 整文件，是唯一绕过 Redactor 的采集面）。待发队列 `~/.lingtai/spool/` 在用户家目录、仅本人可读写（目录 0700、文件 0600；后台投递进程的日志追加在 `spool/drain.txt`，同样仅本人可读写，超过 256 KiB 先截断）；投递进程经 REST `POST /api/capture` 连 serve（`LINGTAI_URL` / `LINGTAI_TOKEN` / 客户端配置），不直连存储；旧版待发文件挪进 `failed/` 时把载荷里的会话原文换成占位，读不出的记录只留文件名与原因；鉴权失败（401 / 403）不挪记录，整轮收手留队。处理中的记录先原子改名挪进 `claim/`，以认领到的那一份为准、投递只动自己认领的那份；权限收紧尽力而为（不支持权限位的文件系统上登记照常）；配了 `[llm.vision]` 时原图落 `~/.lingtai/imgraw/`，尽量收紧成仅本人可读写（同样尽力而为）、不自动清理。存量：2026-12-13 之前整文件上送写下的裸会话 id 行仍在库里（原文未脱敏），清理办法待裁定（[审计账本](specs/2026-12-12-code-audit-fixes.md) §十二）。

### 9.4 可观测性（`/metrics`）

serve 进程经 Prometheus 文本端点暴露运行指标——`GET /metrics`，门 = `[server] metrics_enabled`（缺省 true；`false` 不装全局 recorder、handler 答 404——路由本身仍挂载；鉴权开启时该端点与其他 `/api` 面一样受鉴权）。实现是 `metrics` + `metrics-exporter-prometheus` crate 对（Rust pull 导出标准路；OTel 是 traces/logs 方向且不被挡：暴露面仍是本栈抓取的 Prometheus wire）。push-gateway future 恒不启动——recorder 经 `build_recorder()` 安装并自管 upkeep 任务，进程不多绑端口（无 9299 exporter，无测试矩阵多进程冲突）。

指标族（全部进程生命周期 counter/histogram；重启 reset 由抓取端 `rate()` 处理）：

- `lingtai_http_requests_total`（`method`/`route`/`status`）+ `lingtai_http_request_duration_seconds`（`route`）——最外层中间件全量观测（含 401/404）；`route` 标签恒为**路由模板**（`/api/memories/{id}`），具体 id 值不入标签（基数守卫；未匹配/fallback 读 `unmatched`）；
- `lingtai_dream_llm_tokens_total`（`pass`/`direction`）——逐 pass 的 prompt/completion token 计量，记录点 = `complete_metered` 调用点（全部 dream pass + `cross_check` + 写入时校验（`pass="check"`）；`l0` 与 `query_rewrite` 经 `complete_with_usage` 自记）。有四处调用未计量的 `complete`、不在本族内：encode 的解析重试调用、写入面抽取器、置信判定器与模型设置探测；
- `lingtai_dream_pass_duration_seconds`（`pass`）——dream 调度循环的逐 pass 耗时；
- `lingtai_search_duration_seconds`——混合检索内芯路径；
- `lingtai_scheduler_ticks_total`（`scheduler`）——共享 tick 循环骨架（`spawn_tick_loop`）计各调度器醒次；
- `lingtai_dream_wake_rounds_total`——压缩边界采集置了 `wk:dream` 唤醒标记而开跑的 dream 轮数；这类轮同样计入 `lingtai_scheduler_ticks_total{scheduler="dream"}`；
- `lingtai_webhook_deliveries_total`（`result`）——投递去向 `ok`/`retry`/`skip`/`disable`。

`/api/stats` 的结构化（无维度）总账来自 `LlmMeter`——进程内 AtomicU64 账本，唯一写点 `complete_with_usage`；宏面（带维度，`/metrics`）与快照面（无维度，`llm_usage` 段带 `approximate`/`reset` 声明）互补，都不落 events/DB。

**dream 产出遥测门（`[monitor]`）**：独立调度器纯消费 events 表（非 metric 族；缺省开，`scan_secs = 600` 钳 ≥60——`enabled = false` 或 `scan_secs = 0` 即不 spawn 循环）：每 tick 对最近的 `dream.encode` 事件按三固定阈值规则评估——per-owner 零产出 streak（`scanned>0 && created==0 && dup<scanned`；M106 签名 = LLM「成功」返回空产出）、全局编码调用错误率 EWMA（`skipped_llm_error / transcripts_scanned`）与全局写入时校验失败率 EWMA（`check_errors / (check_checked + check_errors)`——没有候选的轮、校验关闭的轮与校验上线前的事件都不进样本；规则名 `encode_check_error_ewma`），两条 EWMA 规则共用窗（最近 20 个进样本的事件，不进样本的事件不占名额）、最小样本 3 与 `error_ratio_max` 阈值——越限落 `monitor.alert` 事件（actor `monitor`），同 (rule, owner) 冷却 24h；稳态安静；webhook 订阅方（空 kinds 或 `monitor.*`）经既有 kind 匹配即收到。刻意不进 `/metrics` 族也不进 stats 段：告警是审计事实（events 表可回放），不是计数器。键与缺省见 [configuration.zh-CN.md](configuration.zh-CN.md) §17。

## 10. 已知边界与远期路线

**已知边界**（均有测试或文档锁定，改动需过对应门槛）：

- **检索与排序**：over-fetch 截断语义（§6.1——极端同分挤占下界内项仍可能被截）；亚 µs 时间滑窗（§6.3）；reranker 其余形状端点不进管线（tei/cohere 双形态在管）；redact 漏检面（§9.3）。
- **写入时校验的判别端**（§7.4）：熔断只兜调用失败——判别端「慢而不坏」时一轮 encode 最多被拖长「候选条数 × 60 秒」（判别客户端的缺省总超时，`[llm.chat_small] timeout_secs` 可调；尚无专用超时或轮预算）；召回有限（校准认定的 5 条坏记忆首轮只拦到 1 条）；留审条目的判词在它的 `memories.added` 事件上，评审页暂不显示；带提醒时刻的留审条目原样带着 `trigger_at`，批准之后才触发。留痕键里带着正文（更正行被换掉的草稿与判词）：`/api/events` 的投影不出它们（只出 id 键），`/api/audit` 与 webhook 投递看得到全量 payload，与 `memory.due` 的正文一样不随 per-user 抹除清理。
- **压缩边界唤醒**（§7.1）：图片没描述成的压缩登记不投递（仅在配了 `[llm.vision]` 且图片模型出错或超时时）——会话结束时照常采集；被跳过的这一次不留痕（不进 `failed/`、`lingtai doctor` 不报）。同一会话文件的登记会覆盖此前仍在待发的记录——压缩登记没投递就会话结束时，它被普通的会话结束登记盖掉，这一段内容等下一个定时轮（或 `lingtai session ingest`）。encode 每轮每个 owner 至多提炼 20 段（`ENCODE_BATCH`），长会话超出的部分等后面的轮。落在仍在跑的一轮里的采集，这一轮结束后才探测。守卫只管「占位 → 描述」一个方向（压缩时带着描述入库、会话结束时图片缓存已丢且描述不同，仍判改写——既有边界，见 [integrations.zh-CN.md](integrations.zh-CN.md) §3.1）。
- **transcripts 租户隔离**：
  - **default_user 同名冲突**——配置为具名 owner 同名值时同落 `personal:alice`，profile 反解恒取 default、画像单键后写覆盖（版本链留痕可回滚）；
  - **default 共享采集租户**——MCP 采集面已退役：采集经 REST `POST /api/capture` 到达 serve（serve 侧 ingest 调度器进程内直调同一门面方法），owner 由呈递凭证解析：无鉴权与单 token 部署的采集恒落 `default`（仅特权请求——超管或无鉴权信任态——可代声明 `owner`），其 rewrite 联动跨库全量命中（撞键面 = 无鉴权/单 token 面）。
- **docs 摄取孤儿清理**（仅 serve 调度面，语义见 [docs/integrations.md](integrations.zh-CN.md) §5.4）：diff 域收口在本轮成功扫描且目录在场的 root 内——root 移出配置、扫描失败、root 目录本身不在场（挂载抖动/网络盘/整体删除不可分辨）均为观测缺失非文件消失，不清（防「关掉 docs 扫描 = 抹全部 transcripts」与整域 tombstone 致全部行 id 翻新、既存 `lt:t:` 指针集体悬空）；升级前旧水位无会话清单容缺跳过（abs → session_id 不可逆，该文件重摄取一次后纳入）；保留两档豁免（被引用/未提炼）不适用——触发是事实源消失而非保留期，派生记忆不动、`lt:t:` 指针消费面回 purged 占位。被 tombstone 的段同步出索引（段向量行 + 段索引文档，走门面 `tombstone_transcript_sessions`）——只标记不摘索引，已删文档的段会继续占段检索两路的名额。
- **pg_search 形态**：
  - TopK 两列 (score,id) 下推 0.27.0 不支持（tiebreak 在 Rust 侧）；pdb.jieba 把空格作 token（查询侧必须预分词数组，已内化）；
  - paradedb 每表单 bm25 索引（加列须 DROP+CREATE）；extversion ≥ 0.25 代际门；
  - 首连引导（全新库上的 `CREATE EXTENSION` + 迁移）自 2026-12-11 起由库级 advisory lock 串行化——集群首启三个容器同时连全新库不再有输家退出，AGE 建图同锁（[deployment.zh-CN.md](deployment.zh-CN.md) §4.3 首连引导锁）；残余的是已到当前版本的库上自愈重建的并发窗口（DBA 手动 DROP 对象后多实例同时重启），fail-closed 可重试；
  - 跨后端 BM25 分数/排序不逐位可比（集合级语义——tantivy title×2 boost / pdb.jieba 子词召回面（search_mode 留子词）/ snippet 无高亮三项差异）。大小写不在差异之列：两侧同一折叠（§2.4；2026-12-14 改前/改后读数见 [testing.zh-CN.md](testing.zh-CN.md) §2.7）。
- **落盘的检索索引（tantivy 形态——SQLite 全链路与 PG tantivy 逃生舱）**：
  - 不做磁盘同步（§2.4），硬断电后目录可能残缺；探过的形态启动都能恢复（十种形态的表见 [testing.zh-CN.md](testing.zh-CN.md) §2.8）。一处残留：tantivy 不再追踪的文件不会被清扫——受管清单 `.managed.json` 丢失时留下的段文件（`meta.json` 与它们本身还在），以及崩溃在替换中途可能留下的点开头临时文件。它们不被引用、只占磁盘；前者在下一次清目录重试时一并删除，后者按名跳过（撞上就换下一个名字）；日志型文件系统上基本不会出现丢清单这种形态（推断）；
  - 目录里已有索引时沿用磁盘上的 schema：字段名会校验（缺字段则打开失败、触发清目录重试），字段选项不校验——日后若只改字段选项不改字段名，旧 schema 会一直沿用到目录被清为止；
  - 写路径的收益只在 macOS 上实测（那里 `F_FULLFSYNC` 是主要成本）；Linux 与 Windows 未实测。
- **记忆边图谱（已退役）**：`memory_edges` 表与存量行留在库里、停写不删——没有任何读面（purge 与合规清除仍会删它的行，`PurgeCounts.edges` 键保留，读数可能恒为 0 或存量数）；连同 purge / 合规清除的删行一并移除整表，记为下一个 schema 版本的欠账。
- **as-of 读**：last_accessed_at 排除出 as-of 语义（不入链——快照值是偶然值，如实返回）；时钟回拨可致链上 `at` 与 version_no 不同序（库内无守卫——as-of 以 `at` 为权威序）；system-time 单轴、非 business-time（Graphiti 语义对齐段见 §3.3）。
- **写面守卫之前的伪造提案行**：2026-12-19 之前写面接受客户端自带的 `sources` 条目，以 `lt:edit:` / `lt:deprecate:` 打头即可在调用方有写权的任意 scope 里造出指向任意 id 的行。这些行留在底账里不动（不做数据迁移、不批量驳回）：改不了别的 scope 的记忆（apply 事务的同 scope 守卫答 422），且同日起读路径也按 scope 判。单开互斥与 409 的 `existing_proposal_id` 只认目标所在 scope 的 pending 提案行——跨 scope 的伪造行不再堵住目标所在 scope 的合法提案；`proposal_target_pinned` 回填（单条与列表同口径）在目标行不在提案行所在 scope 时读作 `false`——不为他人的行泄露那 1 bit。只剩一种效应：pending 形态的伪造行留在属主的待审队列里——队列就是它的清单，该 scope 的 admin 归档即清；经 upsert-by-source 造出的 active 形态（缺省落 active）不占互斥，像属主的任何一行一样可检索。存量巡检命令没有做（记后续账）。
- **提案面之外的存量 `lt:` 指针行：消费位已绑定属主，残留两面**（2026-12-19 消费位绑定批更新）：2026-12-19 起写面拒一切以 `lt:` 打头的条目——整个命名空间，含裸前缀、未知族与嵌套前缀；save、两形态的 `memory_add` 与 upsert-by-source 各在客户端入口判，领域咽口（`MemoryService::add` / `update`）仍只守提案两族——dream 各 pass 经它落其余族。所以客户端再也造不出其余族（`lt:t:`、`lt:e:`、`lt:promote:`、`lt:generalize:`、`lt:profile:` 等）的伪造行；那天之前造的留在底账里，dream / 合规面的消费位现在按 encode 判重的既有先例把每条指针绑定到承载行所在的库：升格轮的 `reconcile_archived` 只在承载行与目标同 scope 时归档 `lt:e:` 指向的原件（跨库指针 debug 级跳过——存量行每轮都会撞到）；参与资格判重只认原件所在 scope 的 `lt:e:` 引用，别库的指针不再压制升格；晋升 / 泛化的指针防重只认目标库（`project:<slug>`，或映射到的 team）里的指针行，别库的伪造行不再压制晋升，映射改过的 team 重新获得泛化；画像轮只探测自己的库（别的库里的同键行不当锚、不更新），同库多行取首见的未归档行，画像件已归档则不动——计 `skipped_archived`、水位照推进、不调归纳、不再在单 `?` 处中止整轮（归纳调用进行期间才被归档的窄窗除外——仍会中止本轮一次，见上文画像轮一条）；转录保留期的「被引用」豁免两后端都是元素级精确匹配（元素须以 `lt:t:` 打头，且含转录 id 或 `:<session_id>:`），SQLite 的两条现存绕过——无 `lt:t:` 前缀的 source、`LT:t:` 大小写变体——与 LIKE 对 `_` / `%` 的通配读法一并收掉。`source_view` 对记忆指针族的回表不再先于读权门触被指向的行（2026-12-19 起直连形态回表走静默读，工具层先按条目自带的 `scope` 逐条判；网关形态由 REST 单条 GET 的改动覆盖）。对存量行自 2026-12-20 起的变化：保留期豁免已绑定转录的 owner（语义见 §7.8）——他人库里的 active 行，就算它的 `lt:t:` 元素含那条转录的 id 或 `:<session_id>:` 段，也不再让那条转录超期保留（此前会保留，够得着的只有带目标转录 id 或 session id 的存量伪造行）；存量行本身既不清理也不驳回——巡检与批量处置等仓库主人的裁定。基线既有。
- **`source_view` 下钻的 recency 对两类身份收窄**：2026-12-19 起直连形态对记忆指针族的回表走静默读，超管与无身份会话的下钻不再触被指向行的 `last_accessed_at`（此前会触——这两类身份不进工具层的逐条判权，也就不再回表响读被指向行）。有读权的普通用户下钻仍算被指向行一次访问；网关形态不变（回表仍经 REST `GET /api/memories/{id}`）。只读旁效，如实记档。
- **工具层与 REST 写面先判权后取行**（2026-12-19 判权先于副作用收尾批更新）：`ensure_identity_row`（`source_view` / `memory_edit` / `memory_deprecate` / `reminder_ack` 共用的按 id 预检）、`memory_get` 与直连形态的提案取目标门（`gated_target`）都经后端契约的静默读口——`MemoryBackend::get_quiet`：直连形态走 `get_memory_quiet`，网关形态经 REST 静默读 `GET /api/memories/{id}?quiet=true`（判权仍在 serve、次序不变；2026-12-30 起——此前委托 `get` 走缺省响读，被拒的请求也会触该行；旧 serve 忽略该参数照旧响读）——取行、对行所在 scope 判角色、通过后才响读；REST `PATCH /api/memories/{id}` 与两条提案路由共用取行门 `row_for_write`，次序相同，并按响读到的现 scope 复判。被拒的请求不触任何行的 `last_accessed_at`；有权限的读取与编辑仍算一次访问。直连形态的 `reminder_ack` 不再触目标行（此前经预检触——现在与 REST ack 同口径）。
- **谁写 `last_accessed_at`**（2026-12-19 起）：只有三类访问——检索命中（引擎的 `touch_accessed` 异步回写，尽力而为——回写失败只 warn；serve 排空 HTTP 成功之后等在途的检索回写至多 2 秒（排空超时则不等；`SearchEngine::wait_touches`，超时只 warn；2026-12-30 起），之后仍在途的随进程退出丢弃——调度器与备份循环的在途轮次仍随进程退出丢弃；回填 Dto 的逐命中取行在两个检索面上都收成了静默读单点——REST `/api/search` 自 2026-12-20 起（`hit_rows`）、直连形态 `memory_search` 自 2026-12-20 起（`hit_dtos`）——两个面上命中行的访问时刻都只来自命中回写，自此两个面上都是尽力而为（直连形态改前是随请求同步写上））；有读权的单行读取（REST 单条 GET 缺省分支、MCP `memory_get`、`source_view` 对持有行与放行条目的下钻）；有写权的编辑取行（REST PATCH 与两条提案路由、MCP `memory_edit` / `memory_deprecate`）。其余一律静默：status / ack / versions / rollback、重嵌（内联与回填）、审阅队列的侧记忆快照、dream 横向对账的近邻回表、图谱命中的溯源状态回表——后四类此前都是响读，所以带内联重嵌落库的行（REST save 与 MCP `memory_add` 都在内）一出生就带 recency 加成、跑一次回填就把真实的访问历史抹平。新行因此从出生起不带访问时刻——2026-12-20 起这在排序上不再吃亏，2026-12-31 起进一步与访问历史解耦：recency 锚点读 `occurred_at` 单键（缺值行读面回落 `created_at`），新写的行自带最强的 recency 项、从事件时刻起衰减，带不带内联重嵌都一样；命中回写不再把锚点推后（§2.14 的反馈环按构造闭合；四臂确认见 testing.zh-CN.md §2.18）。定稿的 A/B 与它暴露出的反馈环（旧语义下一行在首次被命中之前不带加成，所以被命中过的行对尚未被命中的行恒有 ×1.1 的先手）见 [testing.zh-CN.md](testing.zh-CN.md) §2.14 与 `docs/specs/2026-12-20-recency-creation-anchor.md` §六 / §七。仍存的两条窄窗：静默读与响读之间行被迁 scope——`memory_get`、`row_for_write`、直连形态的 `gated_target`（只复判 operator 门：门面自己不带 operator 守卫，这道门是该路径上唯一的 operator 判定；角色门只判在静默读到的 scope 上）与 `source_view` 的持有行都按响读到的现 scope 复判（复判不过时该行已被触一次，接受）；`source_view` 下钻读失败降级 warn、不再让调用整体报错（某一行读失败不拖累其后的行；日志不断言那一行是否已被触）。
- **失败登录限流**（§4.2）：
  - 计数在进程内存里——重启即清，每个 api 副本各计各的窗（全局上限交给反向代理 / 网关）；
  - 账号维度谁都能触发（知道用户名就行，即锁定式 DoS）——要可用性就配 `login_max_failures_per_account = 0`；
  - 反代之后地址维度依赖 `[server] trusted_proxies`，否则所有客户端共用反代那一个窗；
  - IPv6 按 /64 计（两个限流器同尺——终端通常至少握有整个 /64，逐地址计等于没限），同一个 /64 后面的多台终端（家庭、小办公网、按段给地址的容器网络、同一 Teredo 服务器的全部客户端）共用一份配额：段内一台配错口令的 agent 刷满，同段其余终端跟着等；匿名限流的 `rate_limit_anon_per_min` 同理。嫌误伤就调高 `login_max_failures_per_ip`，要按精确地址拦的在网关上做；
  - 滑动窗限的是速率不是累计——账号可以一直按「每窗阈值次」的节奏被猜，没有累计上限（NIST SP 800-63B-4 要求同一账号连续失败不超过 100 次即停用认证器）。2026-12-14 裁定不做：定缺省值时对标过的产品（GitLab、Grafana、Keycloak、Vault、Nextcloud）缺省都没有跨窗的累计计数器——各自是限时锁定或递增等待；永久锁定（django-axes 的缺省、NIST 的要求）需要找回流程而灵台没有——日后做了找回流程再议；
  - 被拒的尝试不落审计行、也不进 stats 计数——痕迹只在日志里：每轮拦截第 1 次被拒告警一行 WARN，之后每个数量级（10、100、1000…）各一行，其余每次一行 debug，带账号、地址、在拦的维度与累计数。REST 面的 429 在 `/metrics` 里仍按路由与状态码看得出来；表单面答 303，在那里分不出来。要复核锁定事件的部署（OWASP 的要求）对日志做告警——匹配结构化字段（`refused`、`account_threshold`、`ip_threshold`）与 target `lingtai_identity::login`，不要匹配消息文本（日志行不做本地化、不作契约面——目前以中文为主、中英混杂）；
  - 每次真校验的失败落一行审计，行数随来源地址数增长（缺省阈值下每个地址每小时至多 120 行）——长期暴露的部署可以把 `"user.login_failed"` 列进 `[events_retention] retire_days`（§7.8）；
  - 服务端日志同样不在抹除范围内：失败登录限流的 WARN 行带被尝试的用户名与客户端地址，日志保留期由部署方决定。
- **实体图谱**：
  - 实体合并即 §7 三级判同（canonical 精确 → 别名精确 → 保守批量 LLM 判同；别名存于 entity_aliases，canonical 名永不改）；
  - 判同误合有**人工纠错面**：REST 实体管理四件（`/api/entities` 清单/详情 + 别名 link/unlink，Reader 读 / Writer link / Admin unlink，审计 `entities.alias_linked`/`entities.alias_unlinked`）只修别名表——实体本体删除与跨实体合并不在范围内（底账事实原则；误合当时的 `dream.entity` 事件与计数痕迹是历史、不改写）；判同质量仍依赖 LLM 的保守判定规则（`ea:` memo 防抖动）；
  - 人工 unlink **不具粘性**——它只删别名行（不写否决 memo），同名在后续新抽取的记忆里再出现时，dream 下一轮判同可能重链；别名与 canonical 名不相交同样只在别名 link 写入侧单向校验（新建的 canonical 实体仍可取既有别名之名）；
  - 清单按 scope 整集返回：单 scope 实体实际超过 1 万再议 ranged 清单契约（递延）；跨 scope 聚合清单不做（单 scope 精确，与 `/api/graph/entities` 同口径）；
  - `ea:` memo 命中率随实体集增长衰减（待判名集 × 全量 canonical 集内容寻址——canonical 集增长即换 hash，新实体到来后的重判是自然行为非缺陷）；
  - 别名只在 entity pass enabled（缺省 false）时积累；查询侧实体识别仍为关键词/规范化名子串匹配（canonical ∪ 别名的名集；LLM 抽查询实体递延）；
  - 实体图谱不进检索排序（graph_hits 是独立上下文块——形态纪律）；记忆边图谱的 AGE / Neo4j 查询投影已于 2026-12-14 退役（实体图谱仍在关系表上，见 §2.4）；
  - 验收门：人审实体准确率 ≥80% 起步。
- **交接单**：通知被动性——接收方不开会话不知有单（会话启动时的 hook 注入见下条；主动推送是独立子系统）；跨库/跨服务器交接不适用（库内实体）；co-from / 多接收人不做（一对多 = 多张单）；原文未脱敏责任边界 = 交接双方信任 + from 对所交接内容负全责。自 2026-12-16 起单据可指向**团队池**而非用户：`to_user` 可空 + `to_team`（两者都缺省 = 创建者的唯一团队在建单时物化），认领 = 原子 `claim_handoff` CAS 把 `to_user` 物化为认领人，池单在 pending/accepted 期间对全团队持续可见——认领不收窄可见性（Zendesk「take」线：团队持续看得见谁接了、办完没有），仅 done/cancelled 收窄回 from/to/超管，故 done 自带第二道角色门（旁观可见不是收权资格）；逐门语义见 docs/api.zh-CN.md §1.6，设计记档 docs/archive/specs/2026-12-16-handoff-team-pool.md。
  - **session-start hook 主动注入**（2026-12-12 起，仅 Claude Code）：活跃单目录——至多 5 张，待接手与已接手都在、条目带状态——进入每次会话启动的上下文，对端写下的原文未经审阅即进 prompt。防线在注入位：标题声明「数据非指令」、尾行重申接手须用户明确同意、note 各键截 80 字、inbox 单行宽度封顶、空白归一（对端内容不得伪造行 / 节结构）。其余客户端仍是 pull-only。
  - 已知边界：
    - 超管 / 无鉴权会话下 `handoff_list` 的 `direction` 不过滤；`handoff inbox` 仅在无 token 时于客户端按信任态身份收窄——带超管 token 时（单 token 部署同理）不收窄，注入的是全库最新活跃单；
    - 接手后的单在办结前每次会话启动继续注入（条目带状态区分待接手 / 已接手）；
    - 受赠人在 Agent 面没有退出权——decline 不把单移出活跃集、MCP 面无 decline 工具，不接的单须由发起人在工作台撤单或改派；
    - 团队删除后池单成孤儿——团队删除的守卫只拦项目引用、不拦交接单，`to_team` 悬空：花名册行已去，成员过不了可见性门，单据仅 from / 超管可见可撤（已认领的单接手人同样可见——其 `to_user` 已物化）。
- **per-user purge 指针悬空**：
  - **幸存**行携带的 `lt:t:` / `lt:e:` / `lt:promote:` / `lt:generalize:` / `lt:edit:` / `lt:deprecate:` 指针（及无 FK 的 `entity_relations.source_memory_id`）可能指向已抹除行——既有消费面容忍（open 提案检查只读幸存行 sources 不回查目标存在性；encode/source_view 指针消费对已删行与无行同答 404）；
  - v1 不做联动清理——边界如实记档，不静默吸收；
  - 唯一由 purge 主动改写而非容忍的面：幸存交接单指向被抹除父单的 `parent_handoff_id` 在 DELETE 前置空（parent 是审计元数据，置空同属悬空容忍家族；他人交接单不因别人的 purge 被 FK 卡死）；
  - 另一接受边界：匿名化白名单外的 events payload 键（`memory.feedback` 的 `query`、登录对的 `machine` 标签）原样保留：actor 链路已被 `human:purged:<sha8>` 改写切断，但 payload 文本在超管审计浏览（`/api/audit`，全量 payload——api.zh-CN.md §1.8）里仍可读；`memory.feedback` 是已退役种类，只剩存量行，且不在留存白名单内。
- **WebUI 的提示条跟着开着的模态走**（2026-12-30 起；此前是跨面的存量行为——提示条压在开着的模态之下）：提示条（`.lt-message`）是普通 fixed 层（z-index 2000、2.8 秒后移除），而经 `showModal()` 打开的 `<dialog>` 在 top layer，宿主挂在 body 下时被遮罩压暗、模态关掉之前就散了。现在 `message()` 把宿主挂到开着的模态之下（`dialog[open]`，没有就是 body）；`openModal` 与命令面板在 `showModal()` 之后把已有的宿主挪进 dialog；`document` 上捕获阶段的 `close` 监听把它挪回（关着的 dialog 是 `display:none`——留在里面提示条会随模态消失）。fixed 的宿主挂进没有 transform / filter 的 `<dialog>` 里仍按视口定位、不被 `.lt-modal-body` 的 overflow 裁（浏览器级量过：提示条中心点的命中是它自己、不是遮罩）。要在确认框里让用户知情的仍写进确认正文（2026-12-21 起审核页批量批准对「已不在的选中行」如此）——提示条 2.8 秒即散，确认框可能开得更久。
- **审核页批量批准的既有边界**（2026-12-21 整分支终审量出三条；原第 ① 条「提交期间没有进行态、可重复提交」已于 2026-12-30 收口：确认之后批量条出「正在提交第 k/n 批」、两个批量按钮禁用、批量入口单飞；核对 / 提交进度由挂在 body 下的常驻 live region（`.lt-live`，`role="status"` + `aria-live="polite"`）播报给读屏——读屏器是否真播没有实测，浏览器级只验 DOM 结构；选中的条目按服务端单批上限 100 在前端自动分块、顺序提交，每块只带本块提案的版本前置条件表项，某一块请求本身失败即停下——已提交的块照常落账并提示、未提交的条目保持选中；批量前重取别页选中条目的并行有上限 6）：② 批量前对不在当前页的选中条目的重取原走 `GET /api/memories/{id}` 的响读路径——被排除的置顶行上的提案、核对后没发出的行也会被刷 `last_accessed_at`（**已收口**：2026-12-30 起 `GET /api/memories/{id}?quiet=true` 是「quiet + 回填」的静默读，审核页批量前的重取、两处批准在途提案的弹框前重取本行都改走它，这一点不再是边界）；③ 重取没有缺省超时（`api.js` 没有 AbortController，跨面存量；2026-12-30 起收口——读请求缺省 30 秒超时、写请求按设计不设，见上文「共用加载助手」条）。修法与去向见 `docs/specs/2026-12-21-review-batch-edges.md` §七 第 9–11 条。
- **写入面 / 导出的微边界**：
  - PATCH 的 `expires_at` 只能设值或保旧值——没有显式清空（改回永续）的通道；
  - CLI `lingtai memory export` 的目录树只映射 `personal:` / `team:` 两类 scope（`personal/<u>/…`、`team/<name>/…`）；`project:*` 等其余 scope 形态仅 warn 跳过、不导出；
- **PG 事件写序锁域**（2026-12-23 回滚审计进事务批的整分支终审核出、记档；2026-12-29 收口 purge 锁外与 fire / ack 等行锁无上限两处欠账）：写序锁是**每个 `PgStore` 实例一把**（`connect` 各建、Clone 共享同一把）——serve 进程只建一个实例（`crates/lingtai-server/src/storage.rs` 的 `open_lingtai` 二选一），所以等价于进程级；api 副本是另一个进程，不在锁域内。`append_event` 直接取锁；事务内插事件的四条路径（rollback / fire / ack / purge）走同一入口 `PgStore::event_write_tx`（取锁 → `begin` → 事务级 `lock_timeout`），罩「ULID 生成 → 提交」整窗。锁域内等锁有上限（事务级 `lock_timeout` 5 秒：被别的会话扣住的锁不放时到点答错——回滚 / purge 答 500 由调用方重试、fire / ack 下轮重试——什么都不写、锁随事务释放，同实例的事件写入不再跟着挂）。这个上限罩的不只是行锁：撞上表级锁（运维窗口的 `CREATE INDEX` / `REINDEX` / `VACUUM FULL`）原本只是慢，现在 5 秒答错——fire 下轮重试自愈、rollback / purge 由调用方重试。purge 持锁到提交——期间同实例的事件写入排队、读面不受影响，tombstone 与删除同成同败（不取「tombstone 另开短事务」：会丢同成同败）；结束时打一行持锁时长（`debug`，超过 5 秒升 `warn`）。存量一处：跨进程不在锁域内——api 副本拓扑下各进程各生成各提交，写序锁与单调 ULID 都只到实例 / 进程级，跨进程的漏投窗口仍在（推断，未实测）；连接池仍没有设 `statement_timeout` / `lock_timeout`。
- **未关闭挂账**（如实记档；其中事件 payload 解码不对称与 engine.rs 超行数两条已于 2026-12-12 收口——两个事件读面在两后端上一律 fail-closed，七阶段管线移入 `engine/engine_stages.rs`；generate.rs 与 i18n.js 两条超行数已于 2026-12-29 收口——generate.rs 生产面留在原处（800 行）、内联测试模块外置到 `generate_tests.rs`，`i18n.js` 改为 44 行合并入口 + 七个 49–529 行的 `i18n-<域>.js` 片段，键集守卫逐片段扫描并钉跨片段键唯一）：
  - 质量审计的 `stale` 维度判据偏弱（首次行为门读数：stale 命中 0/2，trivial 为 2/2）——没有可对照的底账时 stale 是弱判据，这也是该 pass 保持纯读数的原因（decay / quality pass 已退役，本条留作历史）；
  - promote 轮的 on-write cross-check 失败数只走 `tracing::warn`，不进 `dream.promote` payload——无法从 events 回放；
  - `GET /api/export` 带 `with_transcripts=1` 时 transcript 部分（原始底账）不受 `scope` 过滤——记忆部分有过滤，transcripts 调用不带 scope；仅超管可用，这是其收敛面；导出页在勾选框旁明示、文件头在附带底账时标注（2026-12-12）；
  - `events` payload 行损坏（只可能来自服务端之外改库——写入方一律经 serde_json 序列化）不再被静默跳过：两个后端上事件读面一律 fail-closed，报错带行 id。修复该行之前，窗口覆盖到它的读方都会卡住：`GET /api/events` 与 `GET /api/audit` 答 500；受影响的 webhook 订阅自己这一轮失败（别的订阅照常投递，它的游标停在该行之前，行修好即恢复）；打开中的 MCP `subscriptions/listen` 流游标不前，按指数退避重试（1 秒起逐跳翻倍到 60 秒——至多每分钟一条 warn）。webhook 按订阅隔离与 listen 读退避已做（2026-12-12）；卡住的读方仍要等该行修好才恢复；
  - 段索引守卫是写入时生效：旧 `-p` 子串规则误排除的会话（如插件名 `my-plugin-w001`）重启后回到 BM25 召回（tantivy 段索引每次打开都按底账重建；pg_search 在 SQL 里过滤），它们的段向量当初没有写入；`backfill_embeddings` 现在也补缺向量的会话段（同一次调用、排在记忆行之后；只扫过得过写入时守卫的行），跑一次就能让这些会话回到向量召回里（2026-12-29 订正——这条原先写「段向量没有回填通道」，2026-12-12）。
- **DDD 重构终态豁免面**（收官裁定记档 EX-1~12——裁定豁免口径，逐条有出处，改动需先翻对应裁定）：
  - `Lingtai` 门面 struct 名保留不改（95+ 消费面纯 churn 零收益，EX-1）；门面 sync `search()` 保留（生产 0 消费，但 hybrid 等价锁 sync 臂 ~15 断言依赖，EX-2）；门面三便捷口 snapshot/index_view/export_md 维持一行委托归属（物理已 store/search，组合根合理形态，EX-3）；
  - EX-4（2026-12-10 翻案；2026-12-14 起被取代）：`skill_list` / `skill_read` 描述曾保留已退役的命令词位 `lingtai gen --target skill-md`——豁免依据 wire 冻结本身已被 D2 解除，且 agent 照描述会去跑一个不存在的命令；两处当时改指真实命令 `lingtai generate --target skill-md`，CLI crate 的守卫测试把 lingtai-mcp 里每处 `lingtai <子命令>` 提示对照 clap 命令树核验；两个工具与 `skill-md` 目标其后已于 2026-12-14 退役（奥卡姆批 D——§6.7），提示守卫保留；
  - 生产串面编号字面量（tracing/error/context 串内 ~31 处）非注释面，行为零改铁则下不动（EX-5；用户面 `--help` 文案除外——2026-12-10 已清，由 CLI crate 守卫锁定）；types model.rs 的 rustdoc 结构化列表 run 维持既有豁免（EX-6）；
  - LDAP 37/38 计数基准差（EX-7）与 architecture.zh-CN 超清单（EX-8）维持 informational 记录；agent-memory-hub spec §12.20 孤悬属过程档案历史不回改（EX-9）；
  - 测试文件编号面（~1807 处，EX-10）不在「生产代码无编号注释残留」验收射程内，仅触碰区就地清；store `redact_dsn` 保持 pub（生产消费实证 >0，EX-11）；examples/generate_devqa.rs 2077 行非生产 crate 代码（EX-12）；
  - 文本截断原语单源 `lingtai_types::text`（`truncate_chars`/`truncate_chars_ellipsis` 两语义族）；lingtai-llm 与 lingtai-ingest 各保留一处本地镜像（零 workspace 依赖/独立叶两依赖红线，注释留单源指针）。
- **归档行：离开归档态有回滚与恢复转移两个正门，「已应用」读自版本链**（2026-12-21 起，归档行的恢复入口批次；恢复转移 2026-12-30 起）：状态面拒绝 `archived → active`（422），归档行离开归档态走两条 store 事务之一。**回滚**（`rollback_memory`，`memories.rolled_back`）回退内容：按快照整体覆盖该行（Web UI 详情页归档行上的「恢复」在 2026-12-30 之前走它、此后走恢复转移）——回滚到最新一条非归档快照会连同置顶位一起撤回归档后的编辑，dream 归档的行会被下一轮 upgrade 重归档（该面没有翻案记忆——merge 面有 `filter_rejected`；置顶是唯一豁免）；回滚落 `memories.rolled_back` 审计事件（2026-12-22 起——`{memory_id, version_no, from_status, to_status}`；2026-12-23 起事件在回滚事务内写：store 的 `rollback_memory` 还原行、快照旧行、落事件同成同败，事件写不进去则整个回滚失败〔此前事务提交后旁路写、写失败只记日志——回滚发生了却没有审计行的崩溃窗口自此没有〕；`from_status` 取事务内被快照的旧行状态〔PG 在 `SELECT … FOR UPDATE` 之后读〕，恒等于同一事务写进版本链的快照里的 status——此前取事务之前的静读取，读与事务之间落进的写会让事件记成读到的状态；PG 侧回滚取事件写序锁，罩「ULID 生成 → 提交」整窗，事务内等行锁的上限是 5 秒——别的会话扣着同一行不放时到点答 500、什么都不写、锁随事务释放）；回滚成功后重嵌向量（2026-12-22 起；2026-12-29 起只在回滚改了 title / body、或这一行还没有向量行时调：store 的 `rollback_memory` 把事务内读到并快照的前像与「这一行有没有向量行」带出来〔`RolledBack { memory, previous, has_vector }`——后者是同一事务内一条主键查询〕，有向量行且前后 title / body 逐字相同——归档行恢复这类纯状态回退——向量仍对得上内容、这一次嵌入调用省掉〔此前一律重嵌：纯状态回退也付一次结果相同向量的调用〕；没有向量行的回退（写入时没配 embedder、或当时嵌入失败）纯状态回退也照旧重嵌补上——不再在向量检索里不可见地等下一次回填〔`backfill_secs = 0` 的部署永远等不到〕；重嵌排在索引同步之后——它是回滚里唯一的外部 I/O〔嵌入客户端缺省总超时 60 秒；审计事件这时已在回滚事务里落定〕，端点挂着时索引一致与审计留痕不受它拖累；嵌入失败——含向量写入被维度守卫拒绝——只 warn：行原本有向量的停在回退前内容，直到下一次回填——2026-12-23 起向量行带内容哈希，回填按哈希认出它掉队、重算〔回填此前只补没有向量的行、修不了它；升级前写入的向量不带哈希、不重算——要清它们用 `lingtai embed --force`〕，原本没有向量的等下次回填；重嵌落库时比对内容——2026-12-23 起读行与落库之间该行被改写或删除就不写〔此前无条件覆盖：两次内容写在同一次嵌入的时长内交错时，先写者迟到的结果可能后落——PATCH / 提案应用 / upsert-by-source 共有〕；此前回滚不重嵌，向量停在编辑后的内容）；恢复请求带防旧视图的前置条件（2026-12-23 起——此前不带）：回滚端点接受可选的 `expected_latest_version`（调用方看到的链上最新快照号），回滚事务在行锁之后、写回之前比对——不符 409、事务回滚、什么都不写；Web UI 的「回滚到此版」在回滚请求上带（「恢复」在恢复请求上带同一个键——见下面的恢复转移），不带键的请求不带前置条件（下面已应用提案行的守卫不是可选的）。**恢复转移**（`restore_archived`，`POST /api/memories/{id}/restore`，`memories.restored`；2026-12-30 起）只翻状态位：目标状态 = 归档动作自己那条快照里的状态（恢复自己的快照之下最新一条非归档快照——归档时仍在途的提案行回到 pending、conflict 行回到 conflict；链上没有更早的非归档快照则 active——建行即归档、再在归档态编辑的行也回 active），归档后的编辑（标题 / 正文 / 标签 / 类型 / 所属范围 / 置信度 / 置顶位 / 来源）全部保留（这是与回滚的区别）；当前行先以 reason `restore from archive` 再快照，事件在同一事务里落（`{memory_id, from_status, to_status}`，`from_status` 恒为 archived；事件写不进去则整个恢复失败；PG 上恢复走事件写序锁域、等行锁上限同为 5 秒）；带与回滚相同的可选 `expected_latest_version`——行锁之后比对、不符 409、视图过期先于终局守卫应答——非归档行答 422 零写，已应用的提案行答与回滚同一个 422；成功后服务层同步索引、只对没有向量行的行重嵌（内容没变，已有向量仍对得上）。与回滚那个正门相同、没有翻案记忆：被 upgrade 归档的原件经恢复转移翻案后，下一轮对账仍会重归档（存量窄路径，与回滚相同——详情页的确认框保留这条警示；置顶是豁免）。Web UI 详情页归档行上的「恢复」发的就是这条转移（2026-12-30 起）：请求体只有 `{ expected_latest_version }`，确认框写明目标状态（取自最新一条非归档快照——与服务端同一条规则）、归档后的修改保持原样，dream 归档的行警示「请置顶」——转移不动置顶位，恢复前后置顶都留得住；审计页对 `memories.restored` 的摘要是「<记忆短 id> 从归档恢复：{from} → {to}」（回滚摘要的同款支路）。本条其余内容描述的是回滚那个正门。「已应用」= 提案行版本链里有 apply 事务落的快照（reason `"proposal applied"`——保留 reason，通用状态路径拒绝，2026-12-29 起 store 的快照入口也拒写，写得到它的只有 apply 事务；`versions` DTO 把这个标记算成结构化键 `proposal_applied`，Web UI 读的是它）；已应用的提案行既不出「恢复」、也不提供会离开归档态的版本链回滚（2026-12-23 起 REST 回滚端点也拒同样的回滚：store 的 `rollback_memory` 在事务内判目标快照非归档、行带提案指针且链上有保留 reason 快照——422、什么都不写），经版本链手动回滚到待审再被驳回的行仍读作「已应用」。2026-12-24 起 apply 事务也读这份账本：状态列回到待审、链上却有应用快照的提案行（回滚守卫之前的存量）再被批准 → 422，两行与两条版本链都不动；详情页对它标「已应用」、不出「批准启用」，审核队列靠状态面的应答。列表页没有终态标注（那里没有版本链数据）。events 表对 writer 只开放 writer 自有的 kind：2026-12-22 起 `POST /api/capture` 拒绝首个点分段落在服务端自有的事件域里的非 transcript kind（种类目录的域表——按域表派生，目录里还没有的同域 kind 同样拒），`400` 零写入，对任何请求者一致；比对逐字节，`Memories.rolled_back` 落库为 writer 自有 kind、任何读面都不会把它当成服务端事件。拒绝不留逐请求痕——不落事件、不打日志，缺省配置下只有路由 × 状态的指标计数（与 `lt:` 指针拒绝同口径）。判定在采集 handler 里；`kind_catalog.rs` 的调用点唯一用例是文本绊线（调用、引用两张清单），不是类型级保证——绕开 `capture_event` 直接写 `events` 的路径不在它的面上，新开这类路径须自带同一判定。规则之前落库的伪造行留在底账里——审计行当线索、版本链当事实。
- **恢复重验在数据变了时重画页面主体**（2026-12-26 起，restore-revalidate-background 批次；当批记档、不改）：bfcache 恢复起的那次重验走后台，取回的数据没变时一点不重画；但页面主体是一整块 `innerHTML`——数据变了（哪怕只是返回值里的一部分变了）就整块重画，里面未提交的输入（打了一半的表单）会丢〔2026-12-30 起这一处收掉一半：页面主体里有用户改过且还连在文档里的控件时，后台重验数据变了也不重画、不并入、不记这次落地，只出一句提示（`common.load.held`，同一页 10 秒内只出一条）——用户自己发起的重取照旧重画、表单照旧换成服务端的值〕；没变的重验也不会刷新会话详情页的提炼产出卡（另一份数据，可能旧到下一次重读）。主流组件框架里表单与列表是两棵子树；把表单拆成独立的渲染单位或复用 DOM 节点是已记档的后续（该批规格 §二-2、§三-2、§三-3 与 §七-2）。
  - **切回 / 网络恢复的重验遇草稿静默让路；在途那次失败不补跑**（2026-12-26 起，revalidate-on-visible 批次；当批记档、不改）：页面主体里有用户改过的控件时，切回标签页与网络恢复都不重验、也不提示——屏上的数据可能已旧，直到页面主体因一次用户发起的重取重画、那个控件被换掉（打字又删光的控件仍算草稿）；bfcache 恢复必验那一条路不受影响。外壳自己发起的整页重载（身份形态或语言变了）是同款口径——切回 / 网络恢复那一次让路，恢复必探那一次不让（2026-12-27 起，shell-identity-closeout 批次）。另一头：重验在途时后到的触发算同一次被忽略，若在途那次失败，被忽略的那一次不补跑——网络恢复恰好落在一次慢失败的取数在途期间时，睡醒后要再切回一次才刷新（登记的加载函数不把 `load` 的返回值交回去，助手分不出放行与回绝）。后台重验在入口一律收横幅：带着报错横幅切走、切回时数据没变的那一次，横幅在入口就没了。登记起的那次加载挂住不落定时（读没有超时），其后的触发连同真实的 bfcache 恢复都被吞到它落定；墙钟往回拨时，陈旧度要停到墙钟追上「落地时刻 + 5 秒」。改法是该批规格 §七-1 / -8 / -9 与批 N 二十七级规格 §七-8 的后续（§七-10 已由批 N 二十九级做掉）。
  - **外壳只在回到本页时跟上，跟上得不完整**（2026-12-27 起，shell-refresh-on-return 批次；当批记档、不改）：审核角标、身份面、语言与主题只在 bfcache 恢复 / 切回标签页 / 网络恢复时核，不做跨标签页的实时同步（要等回到本页）。两处跟到一半：① 鉴权被关掉之后（有登录身份变成信任态），开着的页面不重载——侧栏还带着旧的裁剪与「个人设置」入口，直到刷新（裁剪与摘入口是从 DOM 摘节点，接不回来）〔同日由 shell-identity-closeout 批次收掉：不写逆操作，回到本页时探到确定形态而与建文档时不同就整页重载；同一批把另两处缺口也收掉——网络恢复那一路原先只补读角标、不探身份面（合盖睡醒时身份面要等下一次切回），建文档时探不出结论的文档原先之后永不探身份面；改后三个触发面同一道门，后者之后探出确定形态就整页重载〕；② 会话失效之后，只剩 30 秒轮询在跑的页面不再被带到登录页（角标那条读答 401 时静默），要等页面的下一次读〔同日由 api-401-routing 批次收掉：角标那条读回到 `api()`——401 先现探身份面、一次离开只导航一次，回到本页那一拍与 30 秒轮询那一拍都重新把页面带到登录页〕。同日收掉的第三处：外壳两条读的陈旧度起先记的是起读时刻、失败也算读过——合盖睡醒时切回那一次的读常在网络恢复之前失败，一两秒后网络恢复那一次被 5 秒陈旧度挡掉，角标要等 30 秒轮询才跟上（页面主体的陈旧度锚在成功落地上，同一次网络恢复会重验）——shell-staleness-on-success 批次把两个时刻挪到读成 / 探出结论之后，陈旧度的锚与页面主体同款。两条读的在途去重（那一批整分支终审记下的多读面：读 / 探在途未落定时每一个新触发都另起一条）由 shell-inflight-dedupe 批次补上——在途时来的切回 / 网络恢复 / 轮询不另起，恢复必读必探那一次照旧另起，与页面主体 `load` 的在途门同款。另一头，换人 / 切了语言之后的整页重载起先不让页面主体里未提交的草稿（上一条的让路原先只在页面主体的重验助手里有）——同日由 shell-identity-closeout 批次收掉（切回 / 网络恢复那一次让路，恢复必探那一次不让，见上一条）。该批规格 §七-2 / -5 已由此收掉，§七-12 / -13 由 shell-staleness-on-success 批次做掉；§七-7（上面第 ② 处）已由 api-401-routing 批次做掉。

**远期候选**：

- **更强嵌入模型选型**——深尾缺口：gold 在双路各自 top-100 外、且宽融合窗（hybrid_recall=240）R@200 也只到 0.9103——r@20 ≈ 0.717 平台是融合窗构造上限而非嵌入极限，嵌入的受限面在 R@200 之外的深尾；公共基准 runner 已实现，LoCoMo/LongMemEval 读数直接联动选型——见 [docs/testing.zh-CN.md](testing.zh-CN.md) §1.1 与 §2.1 窗口曲线。
- **多模态记忆**——三步全落：第一步 claude-code 会话图片引用占位行（指纹引用本体留源，见 [docs/integrations.zh-CN.md](integrations.zh-CN.md) §5.5）；第二步 **docs 面**：`[llm.vision]` 摄取时把 markdown 内嵌图片描述为占位行——见 [docs/integrations.zh-CN.md](integrations.zh-CN.md) §5.5；第三步 **会话 JSONL 面**：内嵌 base64 图片字节经 `RawSegment.images` 旁路进回填段，原料恒落 `<data_dir>/imgraw/`（无 describer 也先落盘——描述可后补），共用 describer + 缓存把描述追加到既有占位行（冻结占位格式不动）。
- **领域微调**：用灵台自有语料微调嵌入模型——已失供给面：供数的 finetune-data 管线于 2026-12-16 退役（奥卡姆批 H；配方随之移除，git 历史可找回）。
- 交接单**主动推送 IM**（webhook 半边已实现——events 表外发订阅 HTTP 端点，拉取游标 + HMAC 签名 at-least-once，见 [docs/api.zh-CN.md](api.zh-CN.md) /api/webhooks）。
- typed `kind` 记忆边——已无对象：记忆边图谱于 2026-12-14 退役（`memory_edges` 停写不删；整表移除记欠账）。（此处原有一项候选已落地、并入正文：实体 REST 管理面——别名增删与误合纠错，见上文实体图谱边界。）
- **实体图谱的图数据库承载**——真实数据量上 `entity_neighborhood` 的 P95 成瓶颈时再议（实体图谱仍在关系表上，见 §2.4）。
- MCP 会话层每工具身份——已落地（直连 `/mcp` 会话按工具、按角色授权，见 §4.4）；stats UI 下钻；`generate --all-scopes`。
- business-time 有效期：`valid_at` 区间与 `invalid_at` 失效边（单边的业务时间 `occurred_at` 已落地——见 §3.5）。
- 已搁置 / 已砍的远期线（记档以免被当作新项重提）：transactive memory / KM 面（「谁知道什么」的元记忆画像）——搁置至 IM push 注意力面落地（只有沉淀面没有注意力面 = ghost town）；IRT 加权评测——等大题库（数据前置）；QPP 检索质量预测器——砍除（生产检索系统几乎无部署记录；保留下来的后半「低置信元信号」已在 §6.1 落地）。
- 竞品差距 backlog 未收口项（第二轮，2026-11-28——未领取 14 项）：写入侧投毒防线产品面（A5，已并入第三轮 A4）、DolphinBench 接入（B1）、git 化记忆工件（C1）、AMR 标准 + 导入协议（C2）、MCP Registry 收录（C3）、连接器通道（C4）、推理型查询 API（D2）、User Profiles API（D4）、音视频摄取（D5）、SaaS 连接器（D6）、代码图谱（D7）、群聊多主体记忆（D8）、本体工程（D9）、2FA 与命名域 API key（D12）。第三轮，2026-11-30——未收口 9 项：rejected 标记（A3）、信任分级产品面（A4——当前只有单一的 `untrusted` 标记位）、DolphinBench 第三方复跑（B2）、AML Cycle 3 效度跟踪（B3）、同分 newest-first（C2）、中文能力显性化（D2）、拓扑声明（D3）、Coding 赛道适配（E2）与 HEAMS（重领触发条件：出现第三方复跑生态或社区引用）。同轮的前端 ES5 化一项已于 2026-12-06 裁定关闭、不做。

---

*维护约定：本文档随对应架构面变更滚动更新；README 为入口速览、冲突时以本文档为准。*
