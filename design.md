# LingTai（灵台）当前实现方案 — design.md

> **本文档定位**：M1→M28 二十八个里程碑落地后的**实现现状全景**（截至 2026-11-21）。历史演进与逐项裁决见 `docs/superpowers/specs/2026-11-15-agent-memory-hub-design.md`（权威 spec，含 §12.1–12.24 各里程碑修订）与 `.superpowers/sdd/*/progress.md`（SDD 账本）；本文档回答"系统现在长什么样、怎么部署怎么用、哪些边界是冻结的"。
>
> **快速数字**：6 个 crate（M44 并行线增 lingtai-ingest）+ 1 个集成目录；10 张核心表 + 向量表 + 边表 + PG 侧 bm25 索引（migrations v1..v12，M44 增 project_team 入计）；REST 23 API 路由 + 22 UI 路由 + MCP 5 工具；CLI 14 个顶层子命令（config 另含 3 个子命令，M44 并行线增 import）；dream 8 个 pass；图引擎适配层 3 实现（Relational / AGE / Neo4j）；1085 个测试通过（41 suites，cargo test --workspace 2026-11-24 实跑口径）/ 11 个验收脚本全绿。

---

## 1. 项目定位与设计原则

LingTai 是**自托管（intranet-first）的 Agent 记忆中枢**：个人跨电脑、跨 Agent 共享上下文/记忆/经验，团队内部按 scope 共享。Agent 经 MCP 接入读写；人经 Web UI（零 JS）与 REST 审核治理；LLM 全部走**自部署**端点（vLLM/OpenAI 兼容 chat、Embedding、TEI 形状 Reranker 分别独立配置），零外部 SaaS 依赖。

设计原则（推导自痛点，见 spec §2）：

1. **底账可审计**——记忆全部落库可追溯，版本链可回滚，一切动作进 events 审计流。
2. **人工质控收窄至 DELETE 类**（M30 改版，推翻 M1「梦稿不轻信」）——REST save / MCP `mem_add` 恒 pending（R-M30-11）；dream 四管道自动批准直接 active（安全网 = 版本链可回滚 + 事件可回放，见 §7）；upsert-by-source 新 source 分支仍为唯一直落 active 的其余写入面（受 require_approval 门禁收口，见 §8）。
3. **逃生舱**——Markdown 导出 + 纯 SQLite 单文件，任何时候数据不属于系统。
4. **降级铁则**——LLM 未配置 = 能力关闭不报错；检索在无向量态退化为纯 BM25；L0 摘要在端点不可用时 gen 照常出其余段。
5. **双后端等价**——同一套行为语义在 SQLite 与 PostgreSQL 上逐测试等价（含检索、过滤、迁移）。

## 2. 总体架构

### 2.1 Workspace 拓扑

```
lingtai/
├── crates/
│   ├── lingtai-core     # 存储抽象 + 领域内核（无 axum/tokio 依赖面）
│   │   ├── backend.rs   #   StoreBackend async trait（23+ 方法）+ TimeRange/ScopeSel/Role 等
│   │   ├── sqlite.rs    #   rusqlite + on_blocking_pool；PRAGMA user_version 迁移账
│   │   ├── pg.rs        #   sqlx（无宏）；schema_migrations 迁移账；pgvector HNSW
│   │   │                #   + pg_search BM25（M16：pdb.jieba 索引/预分词数组查询/
│   │   │                #   TopK 下推 + Rust tiebreak；tantivy 逃生舱同文件分叉）
│   │   │                #   + M20 session advisory lock 单写者守卫 + M25 周期探活
│   │   ├── graph.rs     #   GraphBackend 适配层（M23/M24）：trait 三法
│   │   │                #   （graph_neighborhood/sync_edges/rebuild_graph）
│   │   │                #   × 三实现 Relational（递归 CTE）/ Age（openCypher
│   │   │                #   镜像，cypher_escape 转义纪律）/ Neo4j（neo4rs bolt
│   │   │                #   原生参数绑定 + EdgeMirrorHook 最终一致镜像）
│   │   ├── lib.rs       #   Lingtai 门面：hybrid_search/BM25 分路/加权/explain/行级过滤谓词
│   │   ├── vector.rs    #   rrf_fuse(a,b,k)/rrf_add_road/cosine/recency_boost 纯函数
│   │   │                #   + RerankFormat（tei/cohere）归一
│   │   ├── redact.rs    #   16+ 敏感模式正则库 redact_text(&str) -> (String, usize)
│   │   ├── index.rs     #   tantivy BM25 索引（不存 confidence；sqlite 全链路 /
│   │   │                #   PG 逃生舱；M16 起兼任 pg_search 查询侧预分词器
│   │   │                #   tokenize_query）
│   │   ├── model.rs     #   Memory/MemoryType/MemoryStatus/Transcript/Event + validate
│   │   └── export.rs    #   Markdown 逃生舱导出
│   ├── lingtai-mcp      # MCP 双传输：DirectBackend(stdio) / RestBackend(http)
│   │                    #   工具面仅 4 个：mem_search/mem_get/mem_add/mem_capture（wire 冻结）
│   ├── lingtai-serve    # axum：REST + /mcp streamable-http + 零 JS UI + auth +
│   │                    #   备份调度 + dream_sched（八 pass 编排）+ governance + l0
│   ├── lingtai-dream    # 八 pass：encode/audit/upgrade/merge/profile/decay/link/
│   │                    #   promote（lt:e:/lt:profile:/nm:/mj:/enc:o:/pf:o:/lk:o:/
│   │                    #   pv:/gv:/lt:promote:/lt:generalize: 系指针与水位键）
│   └── lingtai-cli      # lingtai 二进制（13 顶层子命令 + config 3 子命令）
├── integrations/claude-code/   # hooks：session-start / session-end / precompact
├── scripts/                    # accept-m1..m9 验收脚本（7 个）+ cleanup-tmp.sh
├── config.example.toml         # 单机示例（冻结：零生效键）
└── config.server.example.toml  # PG 团队部署模板
```

### 2.2 运行模式与端口

| 模式 | 命令 | 存储 | 说明 |
|---|---|---|---|
| 单机 serve | `lingtai serve` | 缺省 SQLite（`data_dir`） | 全功能本机跑 |
| 团队 serve | `lingtai serve --config server.toml` | `[storage] backend="postgres"` | 三件套（M16）：事实表 + pgvector + pg_search BM25；pg_dump 备份 |
| 本地网关 | `lingtai local` | 纯 REST 客户端 | **8421** 挂 streamable-http MCP（RestBackend 同 stdio 面），Claude Code 本机接入点；不做存储 |
| 双机同步 | `lingtai watch` | 本地 SQLite ↔ serve | 定时 pull+push 对账同步 |

serve 缺省端口 **8420**；local 网关 **8421**。watch 的 `interval_secs` 客户端配置。

### 2.3 技术选型（为什么）

- **rusqlite + sqlite-vec 0.1.9**：单机零配置；vec0 虚表（MATCH/k 语法、无 OR REPLACE、不能 ORDER BY distance、零向量须 NULL——这些限制都已内化到实现）。
- **sqlx + pgvector（pg16, HNSW, `<=>` 余弦）**：团队规模 + SQL 下推过滤（scope/ACL/时间全部推进 WHERE）。
- **PG 形态 BM25 = pg_search（ParadeDB，M16）**：memories 数据与全文索引同库（`USING bm25` 索引 + pdb.jieba 分词，与 tantivy 侧 jieba-rs 同源词典）；查询走 Rust 预分词 token 数组 + `|||`（OR）规避空格 token 陷阱，`ORDER BY pdb.score(id) DESC LIMIT` TopK 下推 + Rust 侧 (score, id) tiebreak。tantivy 保留于 **sqlite 全链路**（行为零变化）与 **PG tantivy 逃生舱**（`bm25_backend="tantivy"`，无法 preload 的托管 PG）；M3 裁定 R-M3-1"BM25 恒 tantivy"于 PG 形态退役（R-M16-4，SQLite 形态保留）。查询侧 tantivy 的**空格分块**语义照旧（规避 QueryParser 短语语义——整句自然语言会零命中，M11 eval 实测教训）。
- **axum + 零 JS UI**：审核页不需要前端构建链；html_escape 全覆盖。
- **图引擎适配层（M23/M24）**：`GraphBackend` trait 三实现——缺省 Relational（递归 CTE，双后端零依赖）、Apache AGE（PG 同库同事务强一致镜像）、Neo4j（neo4rs bolt 原生参数绑定，跨服务最终一致镜像）；memory_edges 表恒为事实源，图引擎只作查询面/展示面镜像——检索融合路径零触碰（R-M23-6，换图引擎不改检索行为）。
- **tokio 全异步**；rusqlite 经 `on_blocking_pool` 隔离。

## 3. 数据模型

### 3.1 九张核心表（SQLite DDL 权威形态，PG 同形）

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
  last_accessed_at TEXT           -- 检索命中 touch_accessed 刷新（recency 因子输入）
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
  owner TEXT NOT NULL DEFAULT 'default'  -- M18 租户列（v10）：呈递 token 解析的
                                         -- 用户名；未鉴权/单 token 恒 "default"
  -- 唯一索引 (owner, machine, session_id)（v10 换代自 v2 的 (machine, session_id)）：
  -- 同 owner 同会话重捕获 = DELETE+INSERT 整体替换，跨 owner 同会话各行共存；
  -- M14 起替换带三态判定（Unchanged/Growth/Rewrite，纯字节），Rewrite
  -- 触发旧 source 记忆软失效联动（capture 两面同径，见 §7/§8；具名 owner
  -- 只失效本人库，default 共享租户保持全量命中）
  -- owner 列即 L0 摘要的过滤维度（§9：本人最近 N 会话）
);
events (                          -- 审计流（append-only）
  id TEXT PRIMARY KEY, kind TEXT, actor TEXT, payload TEXT, at TEXT NOT NULL
);
scope_acl (                       -- v6，M9：显式 ACL 行
  scope TEXT NOT NULL, "user" TEXT NOT NULL,
  role TEXT NOT NULL CHECK (role IN ('reader','writer','admin')),
  PRIMARY KEY (scope, "user")
);
dream_state (                     -- v3：KV 水位/memo 表（sqlite TEXT kv / pg 同形）
  key TEXT PRIMARY KEY, value TEXT NOT NULL
  -- 已用键：encode 游标、nm:/mj: 归并记忆、
  --          generation:watermark、decay_cursor、
  --          （audit 无 dream_state 键——M2-5 起每轮随机独立抽样，无水位）、
  --          enc:o:<owner> 行水位 + enc:o:<owner>:t:<machine>:<session_id>
  --          编码哈希水位（M14 内容寻址判重；M18 owner 命名空间，旧全局键
  --          encode_watermark / enc:t:<m>:<s> 为 default owner 迁移读源）、
  --          pf:o:<owner> 画像输入水位（M18；旧 pf:<user> 同款迁移）、
  --          lk:o:<owner> 链接级水位（M21 link pass 私有键族，首扫全量、
  --          无向量屏障——水位只推到首个无向量新记忆前）、
  --          ug:<簇成员哈希> 升级簇否决记忆（M6）
);
gen_cache (                       -- v7，M13：服务端生成物缓存（当前仅 L0）
  cache_key TEXT PRIMARY KEY,     -- 服务端常量派生（"l0:o=<owner>:s=8:l=15"，M18
                                  -- owner 命名空间），无用户输入面
  payload TEXT NOT NULL,          -- 已脱敏已钳行的摘要 JSON
  fingerprint TEXT NOT NULL,      -- FNV-1a 64：所选 N 行 (id,content) 哈希 + N
  updated_at TEXT NOT NULL
);
users (                           -- v8，M15：用户账号（token 只存 sha256 hex）
  username TEXT PRIMARY KEY,      -- 白名单 ^[a-z0-9][a-z0-9_-]{0,31}$（API 写入面收口）
  token_hash TEXT NOT NULL UNIQUE,-- sha256(token) hex——等值查表即安全查表；明文永不落库
  is_admin BOOLEAN NOT NULL,      -- 全局超管（旁路一切 scope ACL）
  created_at TEXT NOT NULL,
  disabled_at TEXT                -- 软禁用（非空即认证失效；行保留可再启用）
);
memory_edges (                    -- v11，M21：memory↔memory 无向边（canonical 存储序）
  src_id TEXT NOT NULL,           -- 写入前两端 id 字典序排序、小者为 src（防双向重复边）
  dst_id TEXT NOT NULL,           -- PG 同形（weight DOUBLE PRECISION、created_at TIMESTAMPTZ）
  weight REAL NOT NULL CHECK (weight > 0 AND weight <= 1),  -- 关联强度 ∈ (0,1]
  reason TEXT NOT NULL DEFAULT '',-- 产边依据（rule:knn / LLM 判定摘录）
  created_at TEXT NOT NULL,
  PRIMARY KEY (src_id, dst_id)    -- + idx_edges_dst(dst_id) 双向查询
);
```

向量存储（不在核心九表内）：SQLite 侧 `mem_vec` vec0 虚表（v5 迁移建，维度=open 时锁定的 DEFAULT_DIMS=1024，bge-m3 口径）；PG 侧 `memory_vectors`（v4）+ HNSW 索引。PG 侧另有全文索引（v9，M16，pg_search 专属）：`idx_memories_bm25 ON memories USING bm25 ((id::pdb.literal), (title::pdb.jieba), (body::pdb.jieba), type, scope, status, created_at)`——分词 pdb.jieba 缺省配置（search_mode 开=复合词+子词并留、无 chinese_convert 保字节忠实），`id::pdb.literal` 为 tiebreaker 保留下推位，过滤列一次配齐（paradedb 每表仅一个 bm25 索引）；tantivy 逃生舱模式跳过 DDL 但版本账照记 9（R-M16-1，中途切 pg_search 由 connect 自愈补建）。

### 3.2 迁移账 v1..v11

| 版本 | 内容 |
|---|---|
| v1 | 四张核心表（memories/memory_versions/transcripts/events） |
| v2 | transcripts 按 (machine, session_id) 去重 + 唯一索引（清偿 M1 裁定债） |
| v3 | dream_state 水位表 |
| v4 | PG memory_vectors + pgvector 扩展/索引 |
| v5 | SQLite mem_vec vec0 虚表 |
| v6 | scope_acl |
| v7 | gen_cache |
| v8 | users（M15 账号入库） |
| v9 | PG 专属 pg_search bm25 索引（M16；仅 pg_search 模式执行 DDL，tantivy 逃生舱空集照记账，R-M16-1） |
| v10 | transcripts 加 `owner TEXT NOT NULL DEFAULT 'default'`（单语句回填）+ 唯一索引换代 `(owner, machine, session_id)` + `(owner, at DESC)` 索引（M18 租户隔离；两后端同形，SQLite `user_version` 8→10 跳过 PG 专属 v9） |
| v11 | memory_edges 边表 + `idx_edges_dst`（M21 图谱化；无向边 canonical 存储序 + weight CHECK；两后端同形） |

SQLite 用 `PRAGMA user_version`，PG 用 `schema_migrations` 表（无宏，手写迁移）。**自愈教义**：connect/open 时版本账 ≥N 而表缺失 → info 日志 + 补建**空表**（幂等；数据不恢复——v6 scope_acl、v7 gen_cache、v8 users、v11 memory_edges 适用；users 空表后由 bootstrap 超管重建账号，README/spec 均注明；v11 边表空后由 link pass 重扫重建）；M16 扩展至 v9——pg_search 模式 connect 时校验 `idx_memories_bm25`（pg_indexes），缺失即重建（BM25 通道硬依赖，静默缺失不可接受；tantivy 逃生舱不探测）；M18 扩展至 v10——connect/open 时列探针（SQLite `column_exists` / PG `pg_attribute`）见 owner 列缺失**或** v10 两索引任缺即自愈重放（SQLite 单事务；PG 照 M4-C 先例**单事务**内按探针裁剪执行——列缺才 ALTER、索引三句恒跑，任一步中断整体回滚，presence 探测不见"半愈"态）；M21 扩展至 v11——表探针（SQLite `table_exists` / PG `to_regclass`）见 memory_edges 缺失即**单事务**重放 v11 两语句（建表+索引同事务，防索引永搁的分裂态）。

### 3.3 记忆状态机与生命周期

```
            ┌────────── human 批准（/review 或 POST status）──────────┐
新建写入 ──> pending ────────────────────────────────────────────────> active <── dream 四管道直批（M30 自动批准：
              ^  ^                                                   │        encode/upgrade/profile 产新条 + audit 分支① correction）
              │  │                                                   ├─ audit ④ unverifiable ──> conflict（兜底人审）
              │  │ require_approval 命中的直通写入                   ├─ decay 硬提议（180d 且 conf<0.2）──> conflict
              │  └──（未命中门 = 唯一其余直落 active 写入面）         ├─ merge 等价即并（早入者）/ audit ①②（contradictory）/ upgrade 同轮对账归档原件（`upgraded to <sem_id>`）──> archived
              └───────────────────── 版本链 rollback 可回任意快照 ──┘ └─ 人工归档 ──> archived
```

- **机器写入的生效口径（M30 改版）**：REST save / MCP `mem_add` 恒 pending（R-M30-11）；dream 四管道自动批准直接 active（M30——版本链可回滚 + `memories.approved` 事件可回放兜底）；upsert-by-source 新 source 分支仍为唯一直落 active 的其余写入面（受 §8 require_approval 门禁收口，未命中门时直落）。
- 每次编辑（PATCH）、状态翻转（status）、回滚（rollback）都追加 memory_versions 快照；actor 记录身份（`human:<user>` / `dream` / `sync:<machine>`）。
- user/feedback 型永不参与 decay（画像原料的稳定性保证）。

## 4. Scope 与访问控制

### 4.1 scope 命名空间

- `personal:<user>`：**私有默认**——仅本人（及超管）可见可写；显式 ACL 行可开放。
- `team:<name>`：**认证读者默认**——任何已认证用户可读；写需 writer/admin。
- 其它（`project:<x>` 等）：同 team 语义。
- 超管（users 表 `is_admin` 行 / bootstrap auth_token 的 "default"）旁路一切 scope ACL。
- **第三段项目子 scope（M32，spec §A1-1 约定先行）**：`team:<组>:<项目>` / `personal:<owner>:<项目>`（`personal:alice:lingtai`）——`validate` 的 split_once 天然放行（零机制改动，R-M32-4），检索面用 M11 尾星前缀按段过滤子树（`?scope=personal:alice*` / `?scope=personal:alice:lingtai`）。产侧打标：encode prompt 判（可选 `project` 字段，slug 形态，判断不出省略不虚构；防呆 trim 非空/不含冒号/≤64 chars）+ upgrade 继承簇成员第三段（多成员取字典序最小）；消费侧 gen agents-md 按 project 分组小节。**可见性/权限判主归首段 owner**（本人子树 = 本人库口径；`personal:bob2` 非子 scope——冒号定界），SQL 谓词与内存版同口径。**ACL 精确口径（M32-T1 评审 I-1 裁定）**：ACL 行不继承子树——持 `personal:alice` base 行者对 `personal:alice:lingtai` 子树仍不可见（scope_acl 精确等值命中，fail-closed）；分享子树是显式 `set_acl(personal:xxx:proj)` 动作（自动继承会把授权静默扩散到未来所有 project 子树）。

### 4.2 行级过滤谓词（跨库读收口，M10）

列表/检索在 SQL 层注入（SQLite LIKE / PG 等价）：

```sql
(scope NOT LIKE 'personal:%'
 OR scope = :me
 OR scope IN (SELECT scope FROM scope_acl WHERE "user" = :me))
```

要点：超管跳过；无鉴权模式跳过（=现状全可见）；**显式 ACL 行覆盖 personal 默认**（IN 子句即覆盖路径）；SQLite 的 LIKE 对 ASCII 默认大小写不敏感——因此用 `substr(scope,1,:n)=:p` 字节精确比较规避陷阱。hybrid 检索两路（BM25/knn）over-fetch 后在融合前用同语义内存谓词过滤。

### 4.3 scope 前缀语法（M11）

`?scope=team:eng*` 尾星 = 前缀递归（命中 `team:eng`、`team:engops`...）；无尾星 = 精确等值。空星/纯星 → 400。REST 列表/检索、MCP `mem_search` 的 scope 参数同语法（值内语法，不动 wire）。

### 4.4 ACL 管理

`/api/acl`（GET 列表 / PUT·DELETE `/api/acl/{scope}`）**仅超管**（v1 简化裁定）。UI `/acl` 页同权。

## 5. 认证（三形态，逐级增强，向后兼容）

| 形态 | 身份来源 | 身份 |
|---|---|---|
| 无鉴权（缺省） | 不写 auth 键 | 全开放（内网信任期；x-lingtai-actor 头仅作显示名） |
| bootstrap 单 token | `[server] auth_token = "..."` | 恒映射超管 **"default"**（常量时间比较，不落库） |
| 多用户（M15 起入库） | users 表（超管经 `POST /api/users` / UI `/users` 建号；`[auth]` 配置段已移除——出现即启动报错附迁移指引） | token → `sha256` 等值查 → username；`is_admin` = 超管旁路；禁用行即时失效 |

- **三通道**：`Authorization: Bearer <t>` / `X-Lingtai-Token: <t>` 头；浏览器任意页 `?token=<t>` 一次即换 **HttpOnly SameSite=Lax** cookie。
- bootstrap token 比较走**常量时间**（XOR fold），users 表路径是 sha256 等值查（高熵 token 的标准安全查表；空呈递早退省探测）；同 token 双源撞值启动 **warn 不炸**（bootstrap 优先，2^256 理论不可达）；空串 auth_token 启动报错（配置错误不得静默）。
- username 白名单 `^[a-z0-9][a-z0-9_-]{0,31}$`（禁冒号——scope 定界符）；保留名 `default` 不可建；bootstrap token 白名单 `[A-Za-z0-9-._~+/=]`（用户 token 服务端生成恒 hex，天然合规）。
- **401（未认证）/ 403（已认证无权）** 语义严格区分。
- 凭据生效时机：bootstrap 改配置重启；用户 token 建/重置/禁用/启用**即时生效**（无重启）。
- 管理面（M15）：`/api/users` 六端点 + UI `/users` 页，仅超管；建/重置的 token 一次性返回（明文不落库/日志/事件）；最后超管行 disable/delete 单语句条件拒绝（409，enable 例外恒放行）；五类 `user.*` 审计事件（payload 只含目标 username）。
- **/mcp 直连**：多用户模式下**仅超管**（普通用户直连 /mcp 会以超管身份绕过 ACL——M9 裁定封死，403）；普通用户 Agent 走 local 网关（8421，持该用户 token 的 REST 身份）或 REST。

## 6. 检索子系统（hybrid）

### 6.1 流水线（`Lingtai::hybrid_search`）

```
query ──┬─> BM25 分路（M16 单一接线点 Lingtai::bm25_channel）──候选 ids─┐
        │   （M17 可选：LLM 查询改写，[search]                       │
        │    query_rewrite，缺省关；M27 W3                           │
        │    query_rewrite_roads="both" 时改写                        │
        │    产物同喂向量路嵌入输入）                                 │
        │   ├─ bm25_native 后端（pg_search 形态）：                  │
        │   │    tokenize_query 预分词 token 数组 →                  │
        │   │    StoreBackend::bm25_search（||| OR + pdb.score       │
        │   │    TopK 下推 + Rust 侧 (score DESC, id ASC) tiebreak） │
        │   └─ 其余（sqlite 全链路 / PG tantivy 逃生舱）：           │
        │        本地 tantivy Indexer::search（空格分块查询）        │
        │                                                             ├─ 融合前过滤：行级 ACL 谓词（内存版）
        └─> 向量 knn（pgvector HNSW <=> SQL 下推                     │   + scope（精确/前缀）+ 时间区间
            / sqlite-vec MATCH k 逐候选）──候选─────────────────────┘   （pgvector 侧 WHERE 全下推）
                          ↓
              RRF 融合：score = w_bm25·1/(k+rank_bm25) + w_vec·1/(k+rank_vec)
                （k 可配缺省 60；M27 W2 路权 w 缺省 1.0/1.0 等权零漂移，
                [search] bm25/vec_road_weight——0=该路零贡献、负值钳 0、
                NaN 报错、inf 合法）
                          ↓
              （可选，M21）图路第三路：graph_weight>0 时两路命中集的 1 跳邻居
              按「最高 ranked 端点 rank+1」派生 rank 经 rrf_add_road 叠加（值仅
              开关语义——不缩放贡献）；邻居浮现 fail-closed 过 ACL/时间谓词
                          ↓
              加权：final = rrf × (1 + w_r·exp(-Δdays/τ) + w_c·confidence)
                    Δdays 基于 last_accessed_at（检索命中 touch 刷新）
                          ↓
              （可选）Reranker 精排（M26 双形态 format=tei 缺省|cohere）：
              POST {base}/rerank，响应归位为按 score 降序的 (输入序号, score)；
              精排文本缺省 title+\n\n+body（M27 W6 rerank_context="meta"
              时追加 \n[创建日期] tags: …——给 reranker 时序/标签上下文）
                          ↓
              截断 limit 返回
```

- **BM25 分路（M16，spec §12.12-2）**：`StoreBackend` 增 `bm25_native() -> bool` 与 `bm25_search(query_tokens, filter, cap) -> anyhow::Result<Option<Vec<SearchHit>>>`（**None = 无内置通道，门面回落本地 tantivy**——sqlite 恒 false / PG 逃生舱；**Some = 后端承担**——pg_search 形态；**Err = 错误通道**，SQL 失败原样上抛 fail-closed，不吞错降级）。查询串先经 `Indexer::tokenize_query` 预分词（与索引侧 jieba-rs 同源同版本分词器，过滤空白/标点 token——规避 pg_search pdb.jieba 把空格作 token 的污染陷阱）；pg_search 侧预融合过滤（status 归一/scope 精确与尾星前缀/type/created_at 闭区间/行级 ACL 谓词）全部 SQL WHERE 下推（与 knn 同款拼法）；空 token 数组 = 0 命中。写路径零改动（INSERT/UPDATE/DELETE 后索引即时可见）；pg_search 形态下 tantivy 写入全部跳过（`bm25_native()` 门控——add/sync_index/启动重建/update/set_status），同步 M1 契约口 `Lingtai::search` 在该形态对空 tantivy 返回空命中（不再是有服务的检索路径），dream 升级/归并级的相似检索改道 async 门面口 `Lingtai::bm25_search`（Option 已在通道内收敛，sqlite/逃生舱下与同步口逐字节一致）。**跨后端等价口径（R-M16-3 集合级）**：同数据同查询，命中 id 集合等价（中文 OR 语义、四类预融合过滤一致，cargo 测试矩阵锁定）；BM25 分数与排序不要求跨后端逐位一致（RRF 融合只取 rank，分数体系差异在 rank 层吸收）——顺序断言仅限同后端内。pg_search 形态命中无 tantivy 式高亮，snippet 回落 `excerpt_plain`（正文前 100 字纯文本，与向量路命中兜底同源）。
- **over-fetch CAP** = `min(200, max(recall, 3×limit))`（recall = 两路召回槽位，M27 W1 `[search] hybrid_recall` 缺省 30；无过滤分支裸槽位——显式配置自主）：scope/时间过滤在途时两路扩窗，过滤在融合前做，截断语义与 M10 教义一致（极端同分挤占下界内项仍可能被截——窗口式过滤的固有边界，有专测实证扩窗有效性）。
- 降级：无 `[llm.embedding]` → 纯 BM25；无 reranker → 不精排；向量维度须与模型一致（`dims` 缺省 1024）。
- **explain**：`/api/search?explain=1` 每条命中附 `{bm25_rank?, vec_rank?, graph_rank?, rrf, recency_boost?, confidence_w, final}`（降级路缺哪路字段就缺失；恒等式 final=rrf×(1+boost+w_c×conf) 测试锁定）。REST-only 可选参数。
- **检索图路（M21，spec §12.17，R-M21-3/4）**：`[search] graph_weight` 缺省 0 = 图路段整体短路（零额外查询零额外加载，检索路径逐字节不变）；**值仅开关语义——>0 即开（0.01 与 100.0 行为相同），值不缩放贡献**（RRF 各路同构 `1/(k+rank)`，连续缩放无 eval 证据支持，M12 教训）。开启时（且两路命中并集非空）对命中集取 1 跳邻居（`edges_for` 递归 CTE 下推，双后端等价；查询失败仅 warn 跳过图路），邻居按「最高 ranked 端点 rank+1」派生 rank 排成第三路叠加（`rrf_add_road`，同分按 id 升序；已在两路召回中者分数累加不重复占槽）；**浮现 fail-closed**——邻居须过行级 ACL（M10 ScopeView）+ 时间谓词（M13）+ 候选在场，不可见邻居不贡献不外泄不占序位。**边级门槛（M22，spec §12.18，R-M22-2）**：`[search] edge_weight_floor`（缺省 0.0 = 不过滤，图路现状逐字节零漂移）与 `graph_weight` 两门串联（graph_weight 开图路、floor 筛边）——过滤链**首道**边级淘汰 weight < floor 的边（被淘汰邻居不贡献、不进 explain `graph_by_id`，先于 ACL/时间窗判定）；值域 [0,1]，**> 1 合法 = 图路等价全关**（表级 CHECK 保证 weight ≤ 1）；纯门不缩放（按 weight 连续调制贡献需矩阵证据，递延）。边表空 = 等价关闭；**纯 BM25 降级路（无 embedder/嵌入失败）无图路**——图路种子需两路召回集。explain additive `graph_rank`（派生 rank；图路关/无边证据时字段不出现，键隔离）。边表 `weight` 字段自 M22 起有检索面消费方（edge_weight_floor 门式消费——M21 终审「weight 未消费」闭合；按 weight 缩放贡献仍递延矩阵证据）。边由 dream link pass 生产（§7），收益正读数依赖先产边；eval A/B 经 `LINGTAI_EVAL_EXTRA_TOML` 注入本键（README「记忆图谱」节有命令示例与运维注记——向量缺行时 link pass 每轮重扫重复 LLM 确认，先 backfill 再开图路）。

### 6.2 参数与校准缺省（M12 synth 矩阵 + M27 A 组 LOCOMO 实验）

`[search]`：`recency_weight=0.1`、`confidence_weight=0.0`、`recency_tau_days=30`、`rrf_k=60`、`graph_weight=0.0`（M21 图路开关——值仅开关语义，>0 即开不缩放贡献；无证据不进非零缺省）、`edge_weight_floor=0.0`（M22 图路边级门槛——缺省不过滤零漂移）。

校准结论（synth-zh-100 / seed 42 实测，README 调优指南有全表）：
- 权重全关（0/0）是 eval 全局最优，但冻结的 accept-m5 §1 断言"缺省 recency 加权在位"→ 取冻结兼容域内最优 **0.1/0**（R-M12-5）。
- **w_c 是实测有害因子**：0.1 即压词法 recall@5 至 ~0.84。
- **k×权重交互**：k=600 + 0.2/0.2 时 R@5 塌到 ~0.41；单独 k=1/600 在权重全关下无影响。改参数用 eval 同 seed A/B（`LINGTAI_EVAL_EXTRA_TOML` 注入 `[search]` 段）。

M27 校准键（A 组 LOCOMO 实验后收编，缺省全部 = 现状逐字节零漂移）：`bm25_road_weight=1.0` / `vec_road_weight=1.0`（W2 RRF 路权——融合分 = `w_bm25·1/(k+rank_bm25) + w_vec·1/(k+rank_vec)`；0 = 该路零贡献〔条目仍入池分恒 0〕，负值钳 0，NaN 启动报错，inf 合法〔该路独大〕）、`rerank_context="plain"`（W6——"meta" 精排文本追加 `\n[YYYY-MM-DD] tags: a,b`，嵌入写入格式不动〔改它使存量向量失效〕，未知值 TOML 解析即拒）、`query_rewrite_roads="bm25"`（W3——"both" 改写产物同喂向量路〔原查询废弃〕；改写器缺席/失败回落时 both ≡ 缺省）、`hybrid_recall=30`（W1 两路召回条数，0 钳 1；A 组实证 30→100 双臂负收益——缺省 30 获实证背书，键留作扫参逃生舱）；另有 `rerank_top=20`（M26 follow-up 精排窗口，A 组实证 20→50 零差异——精排窗不是瓶颈）。A 组注记全文见 README「混合检索与向量召回」节。

### 6.3 时间过滤（M13）

- `GET /api/memories` 与 `GET /api/search` 可选 `since` / `until`：RFC3339 **必须带时区**，非法/无时区 → 400；**闭区间**；作用列 **created_at**（记忆形成时间——modified_at 受审核/touch 干扰，非业务时间）。
- 时区归一：入参归一到 UTC 定宽串再参数化绑定（全程参数化，无注入面）；+08:00 与 Z 同时刻同结果（双后端实测）。
- 亚 µs 边缘：PG timestamptz 编码截断到 µs，SQLite ns 字典序精确 → since 侧 PG 绑定层**向上取整到下一 µs**，两后端、两路（knn/BM25）同判（M13-TaskA-R1；代价是亚 µs 滑窗内行被一致排除，契约文档注明）。
- MCP `mem_search` **不加**时间参数（wire 冻结，沿 explain 的 REST-only 先例）。

## 7. Dream 离线固化管道（八 pass，`lingtai-dream`）

调度（`dream_sched`，`[dream] schedule_secs = 3600` 缺省）同轮顺序：

```
encode → audit → upgrade → merge → profile → decay → link → promote
```

无 `[llm.chat]` 时 LLM 级自动跳过（启动单次 warn 不刷屏）；decay 纯规则照常；link（M21）无 chat 降级规则边照跑（需 embedder）；promote（M44）无 chat 时 pass 内部自 skip（`skipped_reason = "no chat"`，零写入零报错）。**redact 默认开**（`[dream] redact = true`，M11）：LLM 输入侧 + 产出 body 双重过滤，报告计 redacted 数；false=直通（有测试两态）——link 对 LLM 输入恒脱敏不受此开关（保守偏差）；promote 判定输入（记忆 title/body）过本开关（先脱敏后截断 120/480 chars）。

**自动批准政策（M30，spec `2026-11-21-memory-tier-alignment-and-autoapproval` Part B，R-M30-1..12）**：四管道产出**零人工直接生效**——encode/upgrade/profile 产新条直接 active + 逐条 `memories.approved` 审计事件（payload 带 pipeline / `auto:` 前缀 reason；`/review` 页「自动批准（dream）」段回放最近 20 条，行链 `/memories/{id}`）；merge 等价即并（早入者软删归档、不产新批准）；audit 三分支仲裁（新代旧 / 作废 / coexist 不动 / unverifiable 兜底 conflict）。人工质控收窄至 DELETE 类（decay 硬提议）与 unverifiable 兜底——安全网 = 版本链可回滚（rollback 是 archived 复活唯一正门）+ 事件可回放；`/review` 队列 = decay 硬提议 + unverifiable + 存量未裁行（R-M30-5）。confidence 降为遥测字段（无批准门，R-M30-6）；REST save / MCP mem_add 恒 pending 不动（R-M30-11）。

| pass | 干什么 | 幂等/水位手法 |
|---|---|---|
| **encode** | **逐 owner**（M18）：owners = transcripts DISTINCT owner（字典序确定性），各 owner 的 transcripts → LLM 编码为 **active episodic** 记忆（**M30 自动批准**——产出直接 active；scope 经 `scope_of_owner` 映射：owner=="default" → `personal:<default_user>` **改前落点保持**（R-M18-2），具名 → `personal:<owner>`——修掉"所有人 transcripts 编码进默认用户库"；**M32 起产侧项目打标**（spec §A1-2）：prompt 判可选 `project`（slug），合法 → 三段子 scope `personal:<owner>:<project>`，无/非法 → base 两段零漂移；判重命中面扩为 base 精确 ∪ `base:` 子树；输入超长按字符截断 24k） | 逐 owner 游标 `enc:o:<owner>`（本人水位只推进本人已处理最大行 id；本窗零本人行时游标推到窗尾——防饥饿裁剪 R-M18-9，不变式「无未处理本人行 ≤ 水位」保持）；M14 起判重**内容寻址化**：source = `lt:t:<machine>:<session_id>:<hash16>`（content 的 FNV-1a 64），dream_state `enc:o:<owner>:t:<machine>:<session_id>` 记该 owner 该会话最近已编码哈希——同会话重捕获同内容（Unchanged）整条 NOOP 零 LLM；同哈希跳过 + `memories_by_source` 双保险（状态被清而记忆在场时回补水位）；旧全局键 `encode_watermark`/`enc:t:<m>:<s>` 仅 default owner 迁移读（沿用旧值并写新键，旧键留痕）；哈希水位只在编码成功（含空产出）时推进 |
| **audit** | 每轮随机抽查 `audit_sample=20` 条 active episodic 对照底账纠错（hallucination 防线——**M30 后唯一主动质控面**，密度按端点吞吐重估、缺省 20 不动 R-M30-8）；M14 起两代指针分径：旧格式 `lt:t:<m>:<date>:<id>` 按行 id 回表（行 id 全局唯一无需 owner）；新格式走**哈希门控**——owner 从记忆 scope `personal:<owner>` 反解（M18：encode 落库映射之逆，scope 用户段 == default_user → "default"），取**该 owner** 会话最新行（`latest_transcript_for(owner,…)`，跨租户隔离——他人库指针查无行诚实 skip），行内容哈希 == 指针 hash16（原文逐字节在场）才对照，不等/查无行优雅跳过计 `skipped_no_transcript`（防伪矛盾）；非 personal scope 新格式指针计 `skipped_non_personal`（M18 additive）。**M30 三分支仲裁**（R-M30-4，推翻「contradictory → conflict 人工终审」）：contradictory+correction → 新代旧（correction 落新条 active + 旧条归档 `audit: superseded by <新id>`）；contradictory 无 correction → 作废旧条（`audit: contradicted, no successor`，不产新条）；coexist → 双 active 不动；unverifiable → conflict 兜底进 `/review`；consistent 不动。`conflicts` 计数拆 `superseded`/`coexist`/`unverifiable` 三键 | 无水位：每轮 `random_active_episodic`（`ORDER BY RANDOM()`）独立抽样（M2-5 起即无独立游标；同一条可重复命中，状态改变后自然退出抽样池） |
| **upgrade**（M5） | episodic → semantic 提炼：LLM 判可泛化 → **M30 自动批准**（推翻「升级永不自动生效」）：semantic 提议直接 active（**M32 起提议 scope 继承簇成员 project 段**〔spec §A1-2 升级侧，R-M32-3：upgrade 输入是记忆簇非 transcript，继承第三段；多成员不一致取字典序最小，全无 → 多数 scope 两段零漂移〕）+ `lt:e:<源id>` 指针入 sources + **同轮对账归档**原 episodic（`upgraded to <id>` 落款；type-guard：仅 episodic 被归档，防误伤） | `lt:e:` 指针；对账扫描只认 semantic 型 + lt:e: 前缀（`lt:profile:` 不入扫描——M12 隔离裁定）；`ug:` false 簇记忆化（成员集不变 10 轮不重送） |
| **merge**（M5） | 等价对检测 → **M30 等价即并**（推翻 R-M5-2「conflict 人工终审」）：早入者版本链快照后归档（`merge: superseded by <晚者id>`，软删可回滚不算 DELETE 类）、晚入者保持 active；`dream.merge` 事件 `merged` 计数（原 `conflicts_flagged` 键更名——M30 对外可观测变更公告） | `nm:`/`mj:` memoization + `generation:watermark` 双因素防"修改后复活"（水印代际变了就重检）；M30 判重锚 = 早入者链 `merge: superseded by` 落款（翻案防重判），存量 `merge candidate: ~` 落款兼容剔除 |
| **profile**（M12，第六级；M18 起逐 owner；M32 起含 team owner） | owners = transcripts DISTINCT owner ∪ memories personal 持有者（逆映射）**∪ team scope 持有者**（M32，spec §A2，R-M32-7——`team:` 前缀库取前两段 `team:<name>`，子 scope 归首段 team）；personal 轮聚合 `scope_of_owner(owner)` 库、**team 轮聚合 `team:<name>` 主库 ∪ `team:<name>:*` 子树**（尾星下推 + 内存「精确 ∪ 冒号后继」收紧，`team:engx` 不误入；隐私边界：不含成员 personal 库，R-M32-5）的 **user/feedback 型 active** 记忆（排除画像件自身防自引用）→ LLM 中文归纳 → `lt:profile:<该库用户段>` 单键 upsert 的 **active user 型画像**（**M30 自动批准**，推翻 R-M12-3「提议恒 pending」；default owner 存量落点 `lt:profile:<default_user>` 零漂移；team owner 画像落 team 主 scope 库、键 `lt:profile:team:<name>`、水位键 `pf:o:team:<name>` 专属命名空间、事件 owner 键记 `team:<name>`〔additive 两形态，R-M32-6〕；内容不变 no-op；同 id 版本链可回滚——update 分支非新批准不落 approved 事件；逐 owner 一条 `dream.profile` 事件，payload additive `owner`） | `pf:o:<owner>` 输入水位（max modified_at——set_status 刷 modified_at 故状态翻转也推进水位；default owner 迁移读旧 `pf:<default_user>`，旧键留痕；team owner 直入 `pf:o:team:<name>` 命名空间，无迁移分支）；memo 仅在归纳落定后写（失败轮重试） |
| **decay**（M7） | 软衰减：`decay_soft_days=90` 未访问 → confidence ×0.9（地板 0.1）；硬提议：`decay_hard_days=180` 且 confidence<0.2 → conflict 提议人工裁决（**永不自动归档**——M30 后全系统唯一 DELETE 类人审口）；user/feedback 型豁免 | `decay_cursor` 水位；事件 payload 附 soft_decayed/hard_proposed 明细列表（各截断 100+溢出计数） |
| **link**（M21，第七位，decay 后同轮） | memory↔memory 无向边生产（检索图路边源，§6.1）：两阶段——knn 规则候选（top_n=8、余弦 ≥sim_floor=0.35，可见行）→ `[llm.chat]` 在场 LLM 判 related/weight/reason（M17 清洗），缺席/块失败/条目非法降级规则边（weight 恒 0.5、reason `rule:knn`）；无 embedder 整 pass skip；canonical 序 + `replace_edges` 触达端全换幂等；跨 scope 拒绝（R-M21-5）；事件 `dream.link` 逐 owner 一条（非全零轮；stats 五键冻结不含） | `lk:o:<owner>` 逐 owner 水位（首扫全量、无旧键迁移）；**无向量屏障**——水位只推到首个无向量新记忆前（防 encode 同 tick 嵌入竞态永久跳过），屏障上方已处理行每轮重扫（向量落库即消失；运维：先 embed backfill 再开图路） |
| **promote**（M44，第八位，link 后同轮收尾） | **L1 personal→project 晋升 + L2 project→team 泛化（同轮紧随）**：近窗（`promote_scan=500`，无水位）active 三段 personal semantic/procedural 逐条「资格门（scope_acl `(project:<slug>, owner)` 行 writer\|admin 才可晋——reader 观察/无行不晋/**超管旁路不获资格**，R-M44-2）→ 防重三路（`lt:promote:<id>` 指针 / `pv:<id>:<hash16>` 内容寻址否决 memo〔编辑救回〕/ 目标库 knn top-1 ≥ `promote_dedup_sim=0.6`）→ LLM 判 worth_sharing+confidence」：≥ `promote_confidence_floor=0.7` → `project:<slug>` 新条 **active**（type/title/body/tags 逐字复制、confidence 0.5、`memories.approved` pipeline=promote + M43 on-write 对账钩子〔仅 Active 挂〕）；低置信 → **pending** 进 /review；!worth → `pv:` memo。L2：两段 project 候选经 **project_team 归属表（v12）**解析 team 目标（无映射跳过），等价簇（其它 project scope 余弦 ≥0.6——同一 promote_scan 近窗内；阈值系 promote_dedup_sim 共用）只作判定信号**零写入**（R-M44-6），org_level+confidence ≥ `generalize_confidence_floor=0.8`（比 L1 严）→ team scope active（sources = 候选+簇成员各一条 `lt:generalize:<id>`，pipeline=generalize）；**双活铁则（R-M44-3）**：原件永不改动、删原件不级联（`mem_source` 三前缀族可溯源）。事件 `dream.promote` 非全零轮一条（payload `{owners, l1, l2}`；stats 五键冻结不含，经 events_tail 可见） | 无水位（三路防重担幂等：指针/memo/查重——chat 不可达整轮 Err 下轮重扫同窗不丢不重）；`pv:`/`gv:` 内容寻址 memo（title+body FNV-1a——原件编辑 hash 失配自动解锁重判）；单条 LLM 4xx/5xx / 解析失败计数跳过（解析失败不写 memo）；**结构性零资格短路（R-M44-9）**：无任何 `project:` ≥Writer ACL 行且映射空 → 扫描前全零轮提前返回（零事件零日志——缺省部署稳态安静） |

- `/api/stats` 的 dream 段恒五键（encode/audit/upgrade/merge/decay——accept-m7 冻结断言锁定），各取该 kind **最新一条**事件 payload（R-M7-3 回放口径）——encode 级逐 owner 落多条事件后，该段显示**最近处理 owner** 的报告（**调度层**才消费各 owner 计数之和的聚合报告；payload additive `owner` 键标识归属，全量经 events_tail/events 表回放可见）；`dream.profile`、`dream.link` 与 `dream.promote`（M44）经 events_tail 可见（R-M12-8 同款）。
- `[dream] profile = false` 跳过画像级（缺省 true）；`audit_sample/upgrade_scan/merge_scan` 为 0 时对应级关闭；`[dream.link] top_n = 0` 关闭链接级（M21，缺省 8）；`promote = false` 或 `promote_scan = 0` 关闭晋升级（M44，缺省开——无 project ACL 行的部署全程零动作，缺省零漂移由资格门 + R-M44-9 结构性零资格短路保证：无任何 project ≥Writer 行且映射空 → 扫描前全零轮返回）；三浮点键（promote_confidence_floor/generalize_confidence_floor/promote_dedup_sim）消费时钳 [0,1]，NaN 启动校验报错。

## 8. 写入路径与治理

### 8.1 写入面全景（谁能写、落什么状态）

| 入口 | 落点 |
|---|---|
| REST `POST /api/memories`（save） | 恒 **pending**（M1 审核契约；accept-m5 锁定） |
| MCP `mem_add`（直连 / 网关） | 恒 **pending**（同上，direct.rs 硬编码） |
| dream encode/upgrade/profile/audit 产出 | **直接 active**（M30 自动批准政策，spec Part B——四管道零人工生效 + `memories.approved` 事件；merge 等价即并归档早入者） |
| REST `POST /api/memories/upsert-by-source` **新 source 分支** | **唯一可直落 active 的写入面**（watch 同步的 mtime 仲裁语义所需）——被 require_approval 门禁收口（见下） |
| 同端点 update 分支 / `PATCH`（编辑既有） | 保持旧状态（编辑走版本链可回滚，不设门——R-M12-2） |
| `POST /{id}/status` / rollback | 人工裁决动作本身 |
| UI 表单 | 全部是编辑/裁决/回滚（无新建表单） |
| `POST /api/capture` / MCP `mem_capture` | transcripts/事件（非记忆写入）；M14 起同经 core 门面 `capture_transcript` 单点——三态判定 + Rewrite 且 `[dream] invalidate_on_rewrite`（缺省 true，serve 启动注入门面）时旧 source 记忆**软失效**置 conflict（`memories.invalidated` 事件审计，REST/MCP direct 两面行为一致；REST 恒 204、MCP 回 "ok" 不变） |

### 8.2 require_approval 写入门禁（M12）

```toml
[governance]
require_approval = ["team:*"]   # scope 前缀列表；缺省空 = 现状直通（零漂移）
```

- 前缀语义与检索尾星一致（`team:*` 命中 `team:eng`）；空串/纯星条目**启动报错**。
- 命中的**新写入**（功能落点 = upsert-by-source 新 source / watch push）落 **pending** 进人工审核——防投毒：团队 scope 的同步写入不再免审。
- **超管同受门**（治理开关不分身份）；REST save/MCP mem_add 本就恒 pending（门禁对它们是语义冗余，README 讲清"门禁面向直通面"）。
- watch 命中门禁：push 落 pending，pull 只拉 active → 批准前暂不同步（治理预期行为，README 注明）。
- 旁路矩阵（13 入口逐一验证）：无旁路、无过度——全库生产代码唯一 `MemoryStatus::Active` 新建点就是被门的 upsert 分支；dream 系统写入不经 REST、不受用户门禁波及，用户也无路径借 dream 绕过。

### 8.3 审计

events 表 append-only：dream 各 pass、审核动作、ACL 变更、门禁拦截等全量记录（kind/actor/payload/at）；`/api/stats` 与 UI `/stats`、`/review` 消费。

## 9. L0 会话摘要层（M13）

未经审核的**最近会话滚动摘要**——gen 输出的最底层上下文（与 L1+ 审核层明确区分）：

- `GET /api/l0`（已认证全局门，reader+；`[gen] l0=false` → 404）：返回 `{summary, sessions, generated_at, cached}`。
- 输入：**owner 口径**（M18）——窗口按请求者身份过滤（owner = token 用户名；未鉴权/无鉴权模式恒 `"default"`，与 capture 的 owner 注入同口径；与 `[dream] default_user` 配置无关——L0 是底账视图不是记忆库视图）取**本人**最近 `l0_sessions=8`（缺省）个会话——(owner, machine, session_id) 去重、at 降序，他人行不进窗口、不占窗口名额；不足 N 返回现有全部；本人零行返回空摘要形态。
- 管道：输入 redact → 中文 system prompt（常量）→ LLM ≤ `l0_lines=15` 行 → 产出再 redact + 行数钳制。
- 缓存（gen_cache 表）：指纹 = 所选 N 行 (id,content) 的 FNV-1a 哈希 + N（同会话重捕获变指纹触发重算；at 不参与——免疫时钟扰动）；命中直接回放不触 LLM。
- LLM 失败端点**如实 503**（chat 未配置/上游错/空产出三路）；gen 侧降级省段不阻塞。
- cache_key 服务端常量派生（`l0:o=<owner>:s=8:l=15`，M18 owner 命名空间——跨用户缓存不串；default 同款新格式，pre-M18 旧键自然失效重算一次，无害），query 参数注入全忽略，POST 405。

## 10. 生成物（`lingtai gen`）

- **agents-md**（缺省 `AGENTS.md`）：元信息 + `## 最近会话摘要（L0·未经审核）` 段（L0 可用时）+ 语义/流程记忆清单（拉 `/api/memories?type=semantic|procedural&scope=`）。零 transcripts 时输出与 M13 前逐字节一致。
- **cursor-rules**：每条 active 记忆一个 `.cursor/rules/` 文件（不含 L0，连请求都不发）。
- 拉取有 LIST_LIMIT 上限，命中出 stderr 截断警告（不阻塞）。

## 11. 服务接口全景

### 11.1 REST（23 路由，role 矩阵在 api.rs）

| 路由 | 方法 | 权限 |
|---|---|---|
| `/api/search` | GET | 已认证（?q/&limit/&offset/&scope=（含尾星）/&status/&since/&until/&explain=1） |
| `/api/memories` | GET/POST | list（全过滤参数）· save（恒 pending） |
| `/api/memories/upsert-by-source` | POST | writer+（mtime 仲裁，响应含 skipped_stale；新 source 受门禁） |
| `/api/memories/{id}` | GET/PATCH | 读 · 编辑（版本链） |
| `/api/memories/{id}/status` | POST | admin+（审核裁决） |
| `/api/memories/{id}/versions` | GET | 读 |
| `/api/memories/{id}/rollback/{version_no}` | POST | admin+ |
| `/api/capture` | POST | writer+（transcripts/事件；M18 起 transcripts 落请求者名下 owner——未鉴权/单 token 恒 "default"，payload owner 字段忽略） |
| `/api/index` | GET | 读（索引视图） |
| `/api/graph` | GET | 读（M23 图谱邻域查询 ?seed=&hops=1\|2&scope=——ACL 同 index_view + 行级 fail-closed 两道；seed 悬空 404 / hops 越界或非数字 400；additive REST-only，MCP wire 冻结） |
| `/api/admin/embed-backfill` | POST | 超管（向量回填） |
| `/api/stats` | GET | 已认证 |
| `/api/l0` | GET | 已认证（[gen] l0=false → 404） |
| `/api/transcripts/{id}` | GET | 已认证（M31 T0 原文回溯，双语义：`:id` = ULID 行 id 直读（行 owner 门，他人/无行同 404）或 URL 编码 `lt:t:` 指针（`?owner=` 必带且 == 请求者，缺/空 400；两代指针分径——新格式哈希门控 exact/changed + `pointer_hash` / 旧格式行 id 回表，均叠行级 owner 守卫；无行 200+missing 与 404 分层）；`?max_chars=` 钳 [1,24000] 缺省 24000；原文未脱敏——本人租户限制是安全边界） |
| `/api/acl`、`/api/acl/{scope}` | GET / PUT·DELETE | **仅超管** |
| `/api/project-team`、`/api/project-team/{project}` | GET / PUT·DELETE | **仅超管**（M44 项目归属：GET 列表（project 升序）/ PUT UPSERT body `{team}`（project slug 防呆 + team 须两段 `team:<name>`）回读行 DTO / DELETE 幂等 204；审计 `project.team.set`/`project.team.delete`〔actor=human:\<user\>〕；promote L2 的目标解析表） |
| `/api/users`、`/api/users/{u}/…`（M15） | GET/POST · POST reset-token/disable/enable · DELETE | **仅超管**（建/重置一次性返回 token；最后超管行禁删——单语句条件判定） |
| `/mcp` | POST | streamable-http MCP（多用户模式仅超管直连；非 `/api` REST 面，不计入 23 路由——lib.rs `route_service` 挂载） |

### 11.2 MCP 工具（5 个，wire 冻结——M31 起 spec §A4-3 授权 additive 键）

`mem_search`（scope 支持尾星前缀值语法；无时间参数）、`mem_get`（M31 起响应附 additive `sources_readable` 键——存在可下钻指针（`lt:t:` 或记忆指针族 `lt:e:`/`lt:promote:`/`lt:generalize:` 任一）→ true，M44 终审起三前缀族；旧客户端忽略）、`mem_add`（恒 pending）、`mem_capture`、`mem_source(id)`（M31：聚合回溯该记忆逐条 `lt:t:` 指针的 T0 原文，`{memory:{id,title?,type,scope}, sources:[{pointer,status,content?,truncated,pointer_hash?,note?}]}`——status ∈ exact/changed（+note「已非编码时原文」）/missing（+note，与 404 不同义）；M34 扩 `lt:e:` 簇指针（kind="memory" 条目：id/type/title?/status/excerpt，archived 亦可、不递归）；M44 再扩 **`lt:promote:`/`lt:generalize:`** 晋升/泛化指针（R-M44-8——记忆指针族三前缀同径按 id 回表，M34 语义原样延展）；未命中 → null）。stdio（DirectBackend 直连存储）与 http（RestBackend→REST，被 REST 全部治理语义覆盖）双传输同工具面；指针解析原语单点在 core `tpointer`（dream audit/upgrade 同源消费）。

### 11.3 Web UI（零 JS，html_escape 全覆盖）

`/`（home）、`/review`（审核队列——M44 起含 promote 低置信 pending 提议）、`/stats`、`/acl`（M9）、`/users`（M15 账号管理：列表/建号/重置/禁用/启用/删除，token 一次性显示）、`/project-team`（M44 项目归属：project_team 列表 + set 表单 + 行删除，零 JS、303 PRG，与 REST 同款超管门）、`/memories/{id}`（详情）、`/graph`（M23 SVG 邻域页：种子居中两环辐射布局、边深浅映射 weight、节点 href 点击换种子——零 JS；种子本体 reader 门）+ 12 个 POST（edit/status/rollback/acl-set/acl-delete/users-create/users-reset-token/users-disable/users-enable/users-delete/project-team-set/project-team-delete）+ `/login`。管理入口（`/acl`、`/users`、`/project-team`）顶部导航仅超管可见（无鉴权信任态同屏）。

### 11.4 CLI（13 顶层子命令 + config 3 子命令）

`serve` · `local`（8421 网关） · `save` · `search` · `get` · `index` · `export` · `gen` · `config`（子命令 `init` 建骨架 / `show` 查看 / `set` 设 server_url·gateway_bind） · `doctor` · `embed`（向量回填，--batch 缺省 32） · `watch` · `eval`（--suite / --dataset-file 互斥、--k/--json/--seed/--adopt、M28 --data-dir 预热库 / --warmup-secs 边集收敛等待、M29 --qa-judge LLM-as-judge QA 读数）。全局 `--config`。客户端配置 `~/.config/lingtai.toml`（server_url + token）。

## 12. 同步（watch）与 Claude Code 集成

- **watch**：定时 pull（`/api/memories?status=active`，分页）+ push（upsert-by-source，mtime 仲裁：服务器较新 → `skipped_stale` 跳过）；**初始对齐 pull-then-push**（M2 Critical 修复：防旧本地覆盖新服务器）。命中 require_approval 时 push 落 pending（§8.2）。
- **hooks**（`integrations/claude-code/`）：
  - `session-start.sh`：拉 gen（agents-md）注入会话起点。
  - `session-end.sh`：上报 transcripts（SessionEnd → capture）。
  - `precompact.sh`：明文 stdout 输出压缩前上下文提示（**Claude Code PreCompact 契约**：不支持 additionalContext；`{` 开头输出会被 JSON 解析无回退——故恒明文）；自截断 120 行 / 9500 字符（10k 限制内）。

## 13. 检索质量评测（`lingtai eval`）

- 自起**临时 serve**（tempdir + 随机端口 + 子进程，退出全清）跑确定性数据集 `synth-zh-100`（seed 固定）：词法簇（共享关键词）+ 改写簇（同义表述、词法零重叠），跨 scope 播种。
- 指标：recall@k（--k 1,5,20）与 MRR，**分列词法/改写子集**——改写子集差值 = 混合增益；纯 BM25 态改写子集 recall≈0 是框架自检。
- `--embedding-url/--embedding-model` 注入临时嵌入端点；`LINGTAI_EVAL_EXTRA_TOML` 注入任意配置段（A/B 权重/rrf_k 的官方途径）；`--json` 机读。
- **外部基准对齐（M19，spec §12.15）**：`--dataset-file <path>`（与 `--suite` 互斥）加载单 JSON 数据集 `{memories:[{id,title?,body,tags?}],queries:[{q,gold:[id],subset?,answer?}]}`——确定性校验（重复 id / 悬空 gold / 空 gold / 坏 JSON 带定位报错），gold 的 memory id → 语料下标映射进**同一 Dataset**（`--k`/`--json`/`--adopt`/env 注入/嵌入注入两来源共用管线）；subset 缺省 `all`，自定义子集名仅计入 all 分列（词法/改写二分是 synth 专属）；`answer`（M29 起可选）= 参考答案，`--qa-judge` 判分锚。报告 additive `dataset:{source,memories,queries,subsets}` 溯源块（synth → `source="synth"`；外部 → `source=文件路径`、`suite="external"`、`seed=0`）；scope-prefix sanity 拆信号（`probe_hits` 字段 + OK/n/a/FAIL 三态——只断「有命中时无越界」，外部集探针零命中报 n/a 不误报，synth 非空断言保持）。转换脚本 = `cargo run -p lingtai-cli --example convert_bench`（LOCOMO/LongMemEval → loader schema，离线一次性；单测经 `cargo test -p lingtai-cli --examples` 进门）；v1 口径 = 检索对齐（gold 证据召回），答案生成评分自 M29 起可选叠加（`--qa-judge`，见下条）；真基线实跑挂人工待办（命令见 README「检索质量评测」节）。
- **执行效率三刀（M28，spec §12.24）**：①`--data-dir <PATH>` 预热库跨臂复用——目录含 `eval-seed-map.json`（`{"memories": N, "ids": [...]}`，memories = 语料数指纹）→ 复用库跳过播种/异质化/`--adopt` 三段（stderr `reusing prebuilt store at <PATH> (N memories)`；adopt>0 另打 skipped 提示——时间戳/confidence 是 A/B 旋钮面，重放即漂移，**recency/confidence 轨不适用复用**）；首跑播种后写 seed-map 不删（缺省 tempdir 照删零漂移）。双守卫（指纹不符 / 库实况 `memories.total` 不符）+ 播种路空库守卫（防崩溃残留叠加）均明确报错。**铁律：多臂每臂 `cp -r` 副本**——检索命中触 `touch_accessed` 回写，共路径互污 recency 底账。②`--warmup-secs <N>`（缺省 0）图边集收敛等待——8 样本（scope 与 SCOPES 播种槽位对齐）轮询 `GET /api/graph` 汇总边数，5s 间隔，连续两个间隔三读数持平 = converged / N 秒上限 = timeout，stderr `warmup: edges=<total> waited=<secs> (converged|timeout)`；配 `[llm.chat]` 让 dream link pass 产边后才有意义（无 LLM 恒 0 边立即收敛）。③播种/异质化并发 8（JoinSet，ids 按请求序归位）；**打分保持串行**——recency 回写时序是跨臂可比性前提，不可并发（递延边界，README 明示）。LLM 臂每查询提速另见 §16 `llm.chat.enable_thinking`（Qwen3.6 关思考实测 0.077s vs 秒级）。
- **QA-judge 评测层（M29，spec §12.25）**：`--qa-judge` 在检索打分之上加 LLM-as-judge 读数（业界 Mem0/Zep QA 口径）——每查询检索 top-5 命中（title+body）作上下文 → chat 生成简答（max_tokens 256）→ judge 严格 0/1（max_tokens 8；非法输出按 0 计 + `judge_parse_fail` 计数不剔分母）→ 报告 additive `qa_judge{score,n,judge_parse_fail,judge_model}` 块（旗标关 = 键不出现，缺省报告逐字节零漂移）。QA 链嵌在既有逐查询循环内串行执行（recency 回写时序不受扰动）；两类查询不进 QA 分母——HTTP 400 语法类 skip 与缺 answer（后者检索打分照常 + stderr 计数行 `qa-judge: N queries skipped (no answer)`）；进度每 100 查询一行 stderr。数据集侧 queries 可带 `answer`（参考答案；convert_bench 已透传 LOCOMO——String 原样、Number 归一为字符串（原始实测 6 条整数如年份 2022）、bool/null = 无 answer，加载器向后兼容）——**部分缺失 → 该查询跳过 QA 链**（LOCOMO 444 条 adversarial 类无 answer 属数据本性），**有效 answer 为 0**（全缺/全空白，synth 套件即此态）才播种前明确报错。chat 配置与 serve 同源：eval 进程内解析 `LINGTAI_EVAL_EXTRA_TOML` 的 `[llm.chat]` 段（零新 env；无 env/无段/坏 TOML 明确报错）。**同模型局限**：生成器与 judge 共用同一 `[llm.chat]` 端点（自评偏差已知，`judge_model` 键留溯源，独立 judge 模型是未来配置扩展）；业界口径：Mem0 LOCOMO LLM-judge 66.9%（graph 68.4%，第三方复现 50% 出头 + judge 模型不一致批评在案 arXiv:2504.19413）、Zep 主基准 DMR/LongMemEval 非 LOCOMO（arXiv:2501.13956）——lingtai QA 分与 Mem0 同口径可横比、读数带 judge_model 限定。用法与重转换命令见 README「QA-judge 评测层」节。
- 这是 M12 校准与后续调参的实证基座（全量实测表在 README「检索质量评测」节）。

## 14. 存储与运维

- **备份**：`[backup] strategy="snapshot" interval_secs=300 keep=24`——SQLite 文件快照滚动保留；PG 走 `pg_dump -Fc`（密码经 **PGPASSWORD env** 不进 argv；pg_dump 路径可经 PG_DUMP_BIN 覆盖；缺失启动 warn"快照不可用"）。**pg_search 形态灾备（M16）**：dump 产物内嵌 bm25 索引 DDL 与扩展项——恢复目标库所在服务端必须具备 pg_search ≥ 0.25 + `shared_preload_libraries='pg_search'`（否则 restore 建索引处硬失败，正确拦下"恢复到跑不了 BM25 的库"）；paradedb 镜像全新库 restore 的 `schema "paradedb" already exists` 为已知良性 ignore；tantivy 逃生舱形态 dump 无 bm25 DDL。恢复链路有验收冒烟（accept-m3 段 B：dump → 全新库 restore → connect → bm25 命中）。
- **PG 三件套部署（M16，spec §12.12-1）**：三形态——paradedb 官方镜像（自带 pg_search+pgvector+preload）/ 既有 PG 装 deb/rpm/pkg（PG15+，amd64/arm64，`shared_preload_libraries='pg_search'` 必需，pgvector 为其依赖）/ 托管 PG 无法 preload → `bm25_backend="tantivy"` 逃生舱。connect 教义：`CREATE EXTENSION IF NOT EXISTS pg_search` + extversion ≥ 0.25 代际门（R-M16-6）+ v9 索引自愈。详见 README「PostgreSQL 团队部署」节。
- **图引擎适配层（M23，spec §12.19）**：`GraphBackend` 独立 trait（不扩 StoreBackend——`graph_neighborhood(seed, hops, only_scope)` / `sync_edges(batch)` / `rebuild_graph()` 三法）两实现：**RelationalGraph**（既有 `edges_for` 递归 CTE 封装，SQLite/PG 通用，缺省——不写配置零漂移）与 **AgeGraph**（Apache AGE openCypher，`[storage.postgres] graph_backend = "age"` 显式开启，PG 专用——专用小池隔离 AGE 会话 search_path；扩展缺席启动明确报错含 CREATE EXTENSION 指引）。**memory_edges 表恒为事实源**（R-M23-2）：AGE 图是查询面镜像——serve 启动全量 rebuild 一次 + `replace_edges` 事务内钩子增量同步（表图同生共死，图写失败整体回滚）；**AGE 只供拓扑**（T2 评审收紧）——节点元数据 title/scope/type/status 实时自 memories 表装配（`update_memory`/`set_status` 改表即刻反映，无陈旧窗口），图内顶点属性仅为拓扑锚。openCypher 文本无参数绑定通道：字符串值经 `cypher_escape` 转义拼接（`$` 美元转义防 `$$` 引用逃逸、NUL 拒绝），seed id 走白名单（`[A-Za-z0-9_-]` ≤128，白名单外视同无匹配空集——R-M23-9，seed 悬空 404 由 handler 查表判定与图后端解耦）。检索融合路径零触碰（M21 图路继续直调 edges_for，R-M23-6）；消费面 = `GET /api/graph` + `/graph` SVG 页（§11）。**M24 第三实现 Neo4jGraph（spec §12.20）——扩展点兑现**：`neo4rs` bolt 驱动 + 原生 `$param` 绑定（无 AGE 转义拼接面，注入结构性闭死 R-M24-4；变长路径深度位不可绑——hops 钳 1..=2 白名单两条字面语句分派）。**一致性级别差异（与 AGE 关键不同）**：AGE 同库同事务强一致相对，Neo4j 跨服务**最终一致**——边写门面 `Lingtai::replace_edges` 表提交恒为源后经 `EdgeMirrorHook`（Neo4jGraph 实现）追写镜像：**镜像全换语义**（删种子触达边 + MERGE 新边集，同一 Neo4j 事务原子——与表侧 replace 全换对齐，防 stale 边残留；非纯 MERGE upsert），失败自消化 warn + `mirror_failure_count` 计数不回滚（启动 rebuild 全量收敛）；`sync_edges`（UNWIND 批 MERGE upsert）与 DETACH DELETE 清空服务于 rebuild 全量重灌。元数据自表装配同构（持 StoreBackend 引用跨 sqlite/PG）。连接面：neo4rs 池惰性建连（构造成功 ≠ 可达）——attach 以显式事务单发探测逼真实握手（连不上快败明确报错），写路径显式事务单发不重试（防驱动 run 瞬态退避拖 60s），读路径 execute 自动重试（只读无副作用）。**图/存储后端解耦首例（R-M24-2）**：`[storage.graph] graph_backend` 权威键（未设回落 `[storage.postgres] graph_backend`，两键同设以权威键为准），`"neo4j"` 与存储正交（sqlite/PG 库 + Neo4j 图均合法；sqlite+age 启动拒绝——同库同事务前提），`[storage.graph.neo4j] {uri,user,password}` 三键必填缺一指名报错。三实现同数据同查询节点/边集合一致由真容器用例锁定（R-M24-5，env `LINGTAI_TEST_NEO4J_URI`）；新依赖 `neo4rs`（workspace 首个图数据库驱动）。
- **单写者 serve 守卫（M20，spec §12.16）**：PG 形态 connect 成功 = 已取 session advisory lock（key `0x4c494e4754410014`，PgStore 内专用守卫连接长持、drop/进程退出自动释放）；同库第二实例启动 fail-fast 明确报错（含 key 与持锁方 pid 诊断）——「一库一 serve」由机器级互斥强制（tantivy 本地文件锁只护本机 data_dir 的缝由此关闭）。守卫恒占 max_pool 1 条（业务可用 = max_pool − 1，池下限钳 1→2）；**部署注记**：勿对 lingtai 角色开 PG14+ `idle_session_timeout`（缺省 0——静默掐守卫 = 锁释放而 serve 不自知的 split-brain 窗口），NAT/长空闲链路调低服务端 `tcp_keepalives_idle` 保活。**该窗口已由 M25 周期探活守护收口（spec §12.21）**：serve 启动 spawn 周期任务（缺省 30s，`[storage.postgres] guard_probe_secs` 可配，0 = 关闭逃生舱回 M20 行为）经守卫连接自身自检 `pg_locks` advisory lock 持有（既探活又验锁在，探针查询 10s 超时封顶——黑洞分区挂起同按时判定），失联/失锁/超时 → `error!` + `exit(1)` fail-closed（宁可停服不可双写）；成功静默零日志（M25 语义修订明示——可观察面不变，keepalive/timeout 纪律降为减少无谓停服的第一道防线，探活是兜底止损）。SQLite 形态零触碰（tantivy 文件锁）。
- **DSN 安全**：日志/错误链全程 `redact_dsn`（连接错误链也脱敏）；`strip_dsn_password` 用于展示。
- **doctor**：`lingtai doctor` 探测 serve 健康（连通/索引/鉴权三态行；黑洞地址 5s 超时判 FAIL 不挂起；测试看门狗 30s）。
- **export**：Markdown 逃生舱（按 scope/status 导出记忆层；`--with-transcripts` opt-in 追加 T0 原文 `transcripts/<owner>/<id>.md`——`--transcript-max-chars` 缺省 24000 沿 dream 24k 口径、0 不截断，截断行标 `truncated`/`chars_total` 不静默；Letta 式分组件导出，本地直读 = 文件系统权限即授权）。UI 侧 `/ui/export` 页（超管门）+ `/ui/export/download` 单文件 Markdown 附件下载（scope 过滤/T0 开关/截断上限表单化，逐条口径与 CLI 同源复用 `memory_md`/`transcript_md`）。
- **cleanup-tmp.sh**：残留清理（dry-run 缺省；`--yes <path>` + `--count N` 锁 + 24h 年龄保护——M8 事故后加固）。
- **测试环境**（开发机，2026-11-24 起**单容器三库矩阵** + Neo4j）：colima dev profile 上 `lingtai-pg17-all` @127.0.0.1:15436 一个 PG17 三合一实例（age 1.7.0 + pg_search 0.27.0 + vector 0.8.7，compose 定义 `environments/pg17-all/`）承载三路 PG 测试矩阵，以 database 隔离——`lingtai_test`（`LINGTAI_TEST_PGSEARCH_DSN`——pg_search 主路径）+ `lingtai_tantivy`（`LINGTAI_TEST_PG_DSN`——PG 夹具全部显式 tantivy 逃生舱；库上不容 PgSearch 模式 connect，污染后 drop+create 重置）+ `lingtai_age`（`LINGTAI_TEST_AGE_DSN`——AGE 扩展与 `lingtai` 图预建）+ 实例级引导（`lingtai_ro` 仅 CONNECT 角色 / `lingtai_noext` / `lingtai_test_restore` 库，容器重建后重做）+ Neo4j 容器 `lingtai-neo4j-test` @127.0.0.1:17687 bolt / 17474 http（`neo4j:5` + `NEO4J_AUTH=neo4j/lingtai-neo4j`；community 单 database `neo4j`——多套测试共享一库靠 rebuild 幂等清空；`LINGTAI_TEST_NEO4J_URI`）+ `LINGTAI_ACCEPT_PG_DSN`（验收，指向 15436）；PATH 前置 `/opt/homebrew/opt/libpq/bin`；docker.io 被墙走 docker.m.daocloud.io 镜像；机器级步骤在项目记忆 lingtai-pg-test-env。此前 15432/15433/15434 三容器布局（pgvector:pg16 / paradedb v0.27.0 / lingtai-age:pg16）同日退役。

## 15. 安全面

### 15.1 redact 模式库（redact.rs，16+ 模式）

连接串（postgres/mysql/redis 等 user:pass@）、api_key 赋值族（含 password=）、Bearer、JWT（eyJ...）、`sk-`、`AIza[0-9A-Za-z_-]{35}`、`AKIA...`、`gh*`/`glpat`、`xox[abprse]`（Slack）、**无 scheme 凭据对** `user:pass@host`、**截断 PEM 块**（BEGIN 无 END；行长守卫 {1,4096}——超长行只吃前 4096）。命中替换 `[REDACTED:<kind>]` 并计数。

**已知漏检面（README 声明）**：泛化赋值键、低熵 token、拆分变形、IPv6 userinfo（`root:secret@[::1]:5432` 不命中）；保守误吃面：`mailto:`、Windows 路径 `C:\Users\foo@bar.com`。静态正则的边界如实文档化，不做虚假承诺。

### 15.2 其它

- 密钥不进日志/argv（pg_dump、DSN 见 §14）；LLM api_key 仅进客户端构造。
- L0/dream 的 LLM 输入侧 redact 是底账链路的唯一防线（L0 元数据 machine/session_id/agent 不滤——与 dream 同口径，非凭据类）。
- UI html_escape 全覆盖；SQL 全程参数化绑定（含时间过滤边界归一串）。

## 16. 配置参考（全部节/键/缺省；example 冻结=零生效键只注释）

| 节.键 | 缺省 | 说明 |
|---|---|---|
| `server.bind` | `0.0.0.0:8420` | 监听 |
| `server.auth_token` | 无 | bootstrap 超管（可选；users 表多用户的管理通道） |
| `[auth]`（任意形态，含空段） | — | **已移除（M15）**：出现即启动报错附迁移指引；账号走 users 表（bootstrap 超管经 `POST /api/users` 或 UI `/users` 建号，见 §5） |
| `storage.data_dir` | `./data` | SQLite 目录/索引/快照 |
| `storage.backend` | `sqlite` | `postgres` 时须 `[storage.postgres] dsn`（缺失/连不上启动报错**不回退**）+ `max_pool=8` |
| `storage.postgres.bm25_backend` | `pg_search` | M16 BM25 通道：`pg_search`（内置 PG，connect 预建扩展+bm25 索引，需 pg_search ≥ 0.25 + preload）/ `tantivy`（逃生舱，= M16 前现状）；未知值启动报错 |
| `storage.postgres.graph_backend` | `relational` | M23 图谱查询面引擎（**M24 起为回落键**——权威键 `[storage.graph] graph_backend` 未设时消费本键，既有 PG 部署零漂移）：`relational`（既有递归 CTE 封装，缺省零漂移）/ `age`（Apache AGE openCypher 镜像，PG 专用，需 `CREATE EXTENSION age`，缺席启动明确报错不静默回落）/ `neo4j`（Neo4j Cypher 镜像，参数在 `[storage.graph.neo4j]`）；未知值报错。见 §14 图引擎适配层 |
| `storage.postgres.guard_probe_secs` | 30 | M25 守卫连接 split-brain 探活周期秒：经守卫连接自身自检 pg_locks 锁持有（探针 10s 超时封顶）；成功静默零日志（语义修订），失联/失锁/超时 → `error!`+`exit(1)` fail-closed；**0=关逃生舱**（回 M20 行为）。见 §14 |
| `storage.graph.graph_backend` | 无（回落 postgres 键） | M24 **权威键**（任意存储消费；两键同设以本键为准）：取值域同上；`neo4j` 与存储后端正交——sqlite/PG 库 + Neo4j 图均合法（解耦首例 R-M24-2），sqlite+age 启动拒绝（AGE 同库同事务前提） |
| `storage.graph.neo4j.uri/user/password` | 无 | `graph_backend = "neo4j"` 时三键必填（缺任一启动指名报错）；uri 形态 `neo4j://host:port`（bolt 缺省 7687，userinfo 凭据不解析——认证走 user/password 两键）；连不上启动明确报错不静默回落 |
| `backup.strategy/interval_secs/keep` | `snapshot/300/24` | 快照滚动 |
| `llm.chat.base_url/model/api_key` | 无=能力关 | OpenAI 兼容（含 /v1 前缀部署方拼好）；eval `--qa-judge`（M29）同源消费——eval 进程内解析 `LINGTAI_EVAL_EXTRA_TOML` 的本段作生成/judge 端点（与被测 serve 同一份注入） |
| `llm.chat.enable_thinking` | 不发送 | M28 思考模式开关透传：Some(bool) 时 chat 请求体追加 `chat_template_kwargs.enable_thinking`（omlx 网关 Qwen3 系思考模型关思考开关）——实测 Qwen3.6-35B-A3B-4bit 关思考 0.077s 出 content（11 token）vs qwen3.8-27b-4bit 秒级（10×+）；缺省 None 不发送该键，未配键的既有部署请求体逐字节零漂移；content 为 null/空（思考模型正文留在 reasoning_content）时显式 bail 带本键配置指引 |
| `llm.embedding.base_url/model/api_key/dims` | 无=纯 BM25 | dims 缺省 1024 |
| `llm.reranker.base_url/api_key/format/model` | 无=不精排 | M26 双形态：`format` 缺省 `"tei"`（现状逐字节零漂移）/ `"cohere"`（`POST {base}/rerank`，base_url 含 /v1 前缀同 embeddings——omlx 实测口径；body `{model?, query, documents}` → `{results:[{index, relevance_score}]}`）；`model` 仅 cohere 形态透传（未配省略字段，端点要求 model 的部署须显式配置；tei 配 model 静默忽略）；未知 format 值启动明确报错（不自动探测） |
| `dream.schedule_secs` | 3600 | 调度间隔 |
| `dream.default_user` | `default` | owner=="default"（未鉴权/单 token）的 dream 落库映射用户（M18 `scope_of_owner`：encode 落点/audit 反解/profile 聚合库三处同源映射 `personal:<default_user>`，改前落点保持；具名 owner 恒 `personal:<owner>` 不受影响） |
| `dream.audit_sample` | 20 | 0=关 |
| `dream.upgrade_scan` | 2000 | 0=关（含批准对账） |
| `dream.merge_scan` | 1000 | 0=关 |
| `dream.decay_soft_days` | 90 | ×0.9 地板 0.1；0=关软级 |
| `dream.decay_hard_days` | 180 | 且 conf<0.2 → conflict 提议；两参全 0=整级关 |
| `dream.redact` | true | LLM 管道双重过滤开关（link 对 LLM 输入恒脱敏不受此开关） |
| `dream.profile` | true | 画像级开关 |
| `dream.promote` | true | M44 晋升级总开关（第八位 pass，link 后同轮——L1 晋升 + L2 泛化）；false=整体短路；缺省开的零漂移由 ACL 资格门保证（无 project ACL 行全程零动作） |
| `dream.promote_scan` | 500 | M44 晋升级每轮候选上限（无水位近窗；0=关） |
| `dream.promote_confidence_floor` | 0.7 | M44 L1 低置信人审阈：worth 而 confidence<此值 → project 库 pending（≥ 直接 active）；钳 [0,1]，NaN 启动报错 |
| `dream.generalize_confidence_floor` | 0.8 | M44 L2 泛化人审阈（比 L1 严——team 广播面宽）；钳 [0,1]，NaN 启动报错 |
| `dream.promote_dedup_sim` | 0.6 | M44 目标库前置查重下限（L1/L2 共用）：目标库 knn top-1 余弦 ≥ 此值 → deduped；钳 [0,1]，NaN 启动报错 |
| `dream.link.top_n` | 8 | M21 链接级 knn 候选邻居数；0=关该级（无 `[llm.embedding]` 整级 skip） |
| `dream.link.sim_floor` | 0.35 | 链接级候选余弦下限（低于此分不成候选） |
| `governance.require_approval` | `[]`=直通 | scope 前缀门禁列表 |
| `gen.l0` | true | L0 端点开关（false→404） |
| `gen.l0_sessions` | 8 | 输入窗口 |
| `gen.l0_lines` | 15 | 产出行数上限 |
| `search.recency_weight` | 0.1 | w_r |
| `search.confidence_weight` | 0.0 | w_c（实测有害因子） |
| `search.recency_tau_days` | 30 | τ |
| `search.rrf_k` | 60 | RRF 常数（0 钳 1） |
| `search.query_rewrite` | false | M17 BM25 路查询改写（双重闸：需 `[llm.chat]` 在场；失败回落原查询；向量路不变） |
| `search.graph_weight` | 0.0 | M21 检索图路开关——**值仅开关语义：>0 即开（0.01 与 100.0 行为相同），不缩放贡献**；0=图路段整体短路零漂移 |
| `search.edge_weight_floor` | 0.0 | M22 图路边级门槛——值域 [0,1]：0=不过滤（缺省零漂移）、>0 过滤链首道淘汰 weight<floor 的边（被淘汰邻居不进 explain）；**>1 合法=图路等价全关**；纯门不缩放（缩放递延矩阵证据） |
| `search.rerank_top` | 20 | M26 follow-up 精排窗口：融合序前 N 条送 reranker；0 钳 1；A 组实证 20→50 零差异（r@20 噪声级）——精排窗不是瓶颈，r@20 天花板在召回并集覆盖率/嵌入模型极限 |
| `search.bm25_road_weight` | 1.0 | M27 W2 RRF BM25 路权重：融合分 = `w_bm25·1/(k+rank_bm25) + w_vec·1/(k+rank_vec)`；0=该路零贡献（条目仍入池分恒 0，不剔除）；负值钳 0；NaN 启动报错；inf 合法（该路独大）；缺省 1.0/1.0 等权=现状零漂移 |
| `search.vec_road_weight` | 1.0 | M27 W2 RRF 向量路权重（语义同 bm25_road_weight；图路第三路恒不加权——缩放递延证据） |
| `search.rerank_context` | `plain` | M27 W6 精排文本上下文：`plain`=title+\n\n+body 嵌入文本形态（现状零漂移）/ `meta`=追加 `\n[YYYY-MM-DD] tags: a,b`（tags 空止于 `]`——时序查询判新旧）；嵌入写入格式不动；未知值 TOML 解析即报错 |
| `search.query_rewrite_roads` | `bm25` | M27 W3 查询改写喂哪几路：`bm25`=只喂 BM25 路、向量路吃原查询（M17 现状零漂移）/ `both`=改写产物同喂向量路（原查询废弃）；改写器缺席/失败回落时 both≡缺省；未知值 TOML 解析即报错 |
| `search.hybrid_recall` | 30 | M27 W1 两路召回条数：0 钳 1；过滤在场 over-fetch 窗受 CAP 200 钳 `min(200, max(recall, 3×limit))`，无过滤分支裸槽位（显式配置自主）；A 组实证 30→100 双臂负收益——缺省 30 获实证背书，键留作扫参逃生舱 |

服务端缺省 sqlite；**团队部署模板 `config.server.example.toml`**（PG 三件套前提：服务端装 pgvector + 缺省模式下 pg_search（≥ 0.25 + `shared_preload_libraries`，三形态部署见 §14/README），缺失启动报错；部署机 PATH 有 pg_dump，缺失 warn）。

## 17. 冻结契约与兼容铁则（动任何东西前必读）

1. **`scripts/accept-m1.sh` 永冻结**（用户契约）；accept-m2..m9 与 **accept-m30（M30 新增）** **房冻**——修改须控制器显式授权并记 SDD 账本（R-M10-5 先例唯一例外）。**m9 修订记录（R-M15-6，2026-11-19）**：M15 账号入库移除 `[auth]` 配置段后，accept-m9 段 2/3 的三角色账号供给按 R-M10-5 程序修订——固定 token 预置改为 serve 以 `[server] auth_token` 起 bootstrap 超管 + `POST /api/users` 建号（alice `is_admin=true` / bob / carol），token 服务端生成一次性取回；**三角色行为断言原样保留**（仅换账号供给方式），修订处脚本内注释标记 `R-M15-6 修订（M15 账号入库）`；修订授权=用户本轮指令（spec §12.11-8）。**m3 修订记录（R-M16-2/R-M16-3，2026-11-19）**：M16 pg_search 落地后，accept-m3 段 B 的 PG 目标环境按 R-M16-2 切 pgsearch 容器（15433），serve 配置不写 `bm25_backend` 键（缺省配置 = 真实缺省 pg_search 主路径——验收缺省行为；tantivy 逃生舱路径由 15432 容器的 cargo 测试矩阵承载）；段 B 追加灾备冒烟（pg_dump → 全新库 restore → serve connect → bm25 命中，M16 Task A 评审 F5 裁定）；跨后端 BM25 断言口径按 R-M16-3 标注为集合级（命中存在性——既有断言本即如此，零断言弱化）；修订处脚本内注释标记 R-M16-2/R-M16-3，修订授权=用户本轮指令（spec §12.12-7）。**m5 评估结论（同轮）：零修订**——sqlite 单后端（R-M5-8），§1 的排序断言属同后端内（R-M16-3 明示允许），实跑全绿原样冻结。**M30 修订记录（R-M30 系，2026-11-22）**：m2/m5/m7 的政策性行为断言随 M30 自动批准政策按 R-M10-5 程序逐 task 修订（m2 审核闭环段改 encode 直批语义〔T1〕；m5 段 2/3 改自动批准 + 等价即并〔T2/T3，段 2 结构性重排——同 tick 对账使两段式抓 episodic 不可达，从 `lt:e:` 提议指针反解原件 id，断言强度不降反增〕；m7 无 audit 行为零改动）；**T6 追加修订（R-M30-5 队列语义 + spec §B4 观测面）**：m2 段 2 的「不进 /review 待审段」断言从全页 grep 收窄为待审段切片——T6 起 /review 增「自动批准（dream）」观测段（`memories.approved` 回放），encode 直批条目的 id 合法出现在该段行链，全页 grep 不可满足；断言意图（不进待审段）不变，修订处脚本内注释标记 `M30-T6 修订（R-M30-5 队列语义 + spec §B4 观测面）`；修订授权=用户 M30 队列指令（spec §12.26）。**accept-m30 新增（M30-T6）**：四管道自动批准 + audit 三分支 + `/review` 观测段全链端到端（encode/upgrade/merge/audit/profile 五路触发，缺省 `[dream]` 参数）。**accept-m31 新增（M31-T4）**：T0 原文回溯全链端到端（REST 双语义端点两代指针 exact/changed/missing 分层 + 400/404 门 + max_chars 钳制；MCP 冒烟五件套 + sources_readable 两态 + mem_source 三态聚合；多用户 owner 门含行级守卫正反对照——sqlite 单后端，无 LLM stub）。
2. **`config.example.toml` 零生效键**：只许注释（`example_config_effective_keys_frozen` 测试锁定）；sed 目标串 `8420` / `./data` / `interval_secs = 300` 不可触碰。
3. **MCP wire 稳定**：工具签名/参数形状不变（新能力走 REST-only 可选参数——explain、since/until 先例——或 scope 值内语法）。**M31 修订（spec §A4-3 显式授权，R-M31-4）**：四件套签名不动，新增第五件 `mem_source(id)` 与 `mem_get` 的 additive `sources_readable` 键（flatten 同级单键，旧客户端忽略零漂移）——非破例，是 spec 明示的授权扩展面。
4. **M1 行为契约**（accept-m1 锁定）：工具语义、save 返回 ULID（stdout 末行）、审核缺省等。
5. **兼容铁则**：单 token / 无鉴权 + 缺省配置 = 既有行为**零漂移**（全部既有测试 + 七脚本不改照绿是每批门槛）。
6. `/api/stats` dream 段恒五键（accept-m7 冻结断言）。

## 18. 测试与验收体系

- **803 测试通过 / 33 suites + examples 5**（M28 全量实跑全绿；lingtai-cli watch daemon deadline 两例为 M20 起负载敏感用例——高压负载偶发超时台账在案，M28 全量全绿；含 PG 真库参数化等价，M16 起双容器矩阵：`LINGTAI_TEST_PG_DSN` @15432 pgvector 容器承载 tantivy 逃生舱夹具（显式 `bm25_backend="tantivy"`）、`LINGTAI_TEST_PGSEARCH_DSN` @15433 paradedb 容器承载 pg_search 主路径矩阵（集合级跨后端断言 R-M16-3、过滤下推、tiebreak、自愈、门面 e2e），M23/M24 起另有 AGE 容器 `LINGTAI_TEST_AGE_DSN` @15434 与 Neo4j 容器 `LINGTAI_TEST_NEO4J_URI` @17687 承载三图实现等价矩阵（机器级步骤见项目记忆 lingtai-pg-test-env）；M15 起 serve 多用户夹具全部走 DB 建号——bootstrap 超管经 `POST /api/users`，生产同链路，`AuthIdentities::multi` 静态表已退役）；关键性质：双后端逐测试等价、恒等式锁定（explain/recall）、行为级断言（wiremock 请求体/计数、库行级、版本链行数、逐字节输出比对）。
- **10 个验收脚本**（`scripts/accept-m1..m9.sh`（实为 m1/m2/m3/m5/m7/m8/m9 七个）+ `accept-m30.sh`〔M30：四管道自动批准 + audit 三分支 + /review 观测面全链〕+ `accept-m31.sh`〔M31：T0 原文回溯——REST `/api/transcripts/{id}` 双语义 + MCP mem_source 五件套冒烟 + 多用户 owner 门〕+ `accept-m44.sh`〔M44：晋升级 L1/L2 全链——授权面/三臂/泛化/events 白盒/MCP mem_source 三前缀冒烟/gen 项目节〕；m3 挂 `LINGTAI_ACCEPT_PG_DSN`——M16 起指向 pgsearch 容器 @15433（R-M16-2），段 B 含灾备冒烟；其余 sqlite 单后端）端到端锁行为。
- **SDD 流程**（superpowers:subagent-driven-development）：每任务实现者→审查者→修复回合（≤5）→整分支 opus 终审；裁决链（R-XX-N）全部记 `.superpowers/sdd/<plan>/progress.md`——本文档任何条目的"为什么"都在那里。
- 流程备忘：全量测试跨进程共享 PG 测试库会互 truncate 制造假失败——全量应排队执行。

## 19. 部署形态与手动验收清单

**形态 A 单机**：`lingtai serve`（sqlite）+ Claude Code hooks 指本机；`lingtai local` 8421 网关可选。
**形态 B 团队**：服务器 PG 三件套（M16：事实表 + pgvector + pg_search——paradedb 镜像 / deb+rpm+pkg + preload / 托管 PG 走 tantivy 逃生舱，见 §14），`config.server.example.toml` 模板；成员配 `~/.config/lingtai.toml`（server_url+token）+ watch 同步；管理员用 UI 审核/ACL。同一 PG 库只跑一个 serve 实例（M20：session advisory lock 启动强制，第二实例明确报错退出——见 §14 单写者守卫）。

**待人工验收**（需真实环境，README 有完整清单）：双机 watch 同步；Claude Code 全链路（SessionEnd→transcripts→dream→review→gen + PreCompact 三项）；真实 PG 服务器部署（含 pg_search 三形态之一 + pg_dump 备份恢复演练——恢复目标库须具备 pg_search + preload）；多用户三角色走查；内网 vLLM/Embedding/Reranker 实探（reranker 形状探测定 `format` 取值——M26 已支持 tei/cohere 双形态，其余形状仍不进管线）；图引擎部署实探（AGE 扩展安装 + `graph_backend="age"`，或独立 Neo4j 实例 + `[storage.graph] graph_backend="neo4j"`——三实现同查询面，验收即确认所选形态 `/api/graph` 与 `/graph` 页可用）；LOCOMO/LongMemEval 真基线实跑（转换命令链见 README「检索质量评测」节，LongMemEval 官方样本未实测——M19 诚实边界）。

## 20. 已知边界与远期路线

**已知边界**（均有测试或文档锁定，改动需过对应门槛）：over-fetch 截断语义（§6.1）；redact 漏检面（§15.1）；L0 owner 口径与"未经审核"定位（§9）；亚 µs 时间滑窗（§6.3）；PG 不可表示的"sqlite 亚 µs 行 × 亚 µs 下界"组合；reranker 仅 TEI 形状——**已闭合（M26 `[llm.reranker] format` 双形态：缺省 tei 零漂移 / cohere 主流端点）**；transcripts 租户隔离的固有边界（M18）——**default_user 撞名**（配置为具名 owner 同名值如 "alice" 时 owner=default 与 owner=alice 同落 `personal:alice`，audit 反解恒取 default、画像单键后写覆盖——配置撞名，版本链留痕可回滚）与 **/mcp 共享 default 租户**（直挂面无逐请求身份，采集恒落 default，其 rewrite 联动跨库全量命中——直挂面仅超管故撞键面窄，多用户成员采集走 REST；README MCP 治理注明）；**upgrade 跨 scope 聚类——已根治（R-M18-11 → M22 same-scope 聚类门，R-M22-1）**：`cluster_candidates` 候选生成层先按 scope 分桶再桶内聚类（向量路径跨 scope 对不连边、BM25 退化 top-N 只计同 scope 桶内命中），新提议组内恒同 scope、不再经 `majority_scope` 多数裁定落进多数方 personal 库；断新增不溯往——存量 pending 历史 cross-scope 提议不清理（人工批准面仍可处置；`lt:e:` 跨 scope 指针机制本就存在）；单用户部署（全同 scope）零漂移（既有 upgrade 测试不改照绿）；**pg_search 形态（M16，spec §12.12-6/8）**——TopK 两列 (score,id) 下推 0.27.0 不支持（tiebreak 在 Rust 侧）；pdb.jieba 把空格作 token（查询侧必须预分词数组，已内化）；paradedb 每表单 bm25 索引（加列须 DROP+CREATE，过滤列一次配齐）；extversion ≥ 0.25 代际门（旧 API @@@ 不支持，R-M16-6）；并发首连迁移/自愈 CREATE INDEX 竞态 fail-closed 可重试（R-M16-7，根除留 pg_advisory_lock 候选）；跨后端 BM25 分数/排序不逐位可比（R-M16-3 集合级口径 + 三项差异：tantivy title×2 boost / pdb.jieba search_mode 子词召回面 / snippet 无高亮退化——README「跨后端已知差异」节）；**M21 图谱边界**——边 `weight` 消费已闭合（M22 `[search] edge_weight_floor` 门式消费——纯门不缩放；按 weight 缩放贡献仍无 eval 证据，递延矩阵实跑，M12 教训）、类型化边（`kind` 列）递延、link pass 无向量屏障期已处理行每轮重扫（运维：先 embed backfill，README「记忆图谱」节）、图路真基线 eval 矩阵实跑挂人工待办（README 命令链已写明）、「显式图检索」递延已闭合（M23 `/api/graph` + `/graph` 即其消费方——显式图查询走独立查询面，R-M21-3「检索融合路不做结果注入」边界保持不变）。

**远期候选**（按终审排序）：知识图谱记忆（Cognee 式实体关系——M21 已落无类型加权边底座 + M23/M24 图引擎三实现，typed `kind` 列递延）、多模态记忆、`lingtai import`（存量记忆批量导入）、skill/resource 统一上下文包、MCP 会话层每工具身份、stats UI 下钻、gen --all-scopes、迁移外套 pg_advisory_lock 根除并发首连竞态（R-M16-7 候选）、更强嵌入模型选型（A 组实证缺失 gold 双路 top-100 都进不了——嵌入模型召回极限是 r@20 天花板本质路径）。

*M31 收口同步（2026-11-22，T0 原文回溯——指针解析原语下沉 core `tpointer` + REST `GET /api/transcripts/{id}` 双语义端点 + MCP `mem_source` 五件套与 `mem_get` additive `sources_readable` 键，spec §12.27）。*

*M44 收口同步（2026-11-24，项目晋升——project_team 归属表（migration v12）+ dream 第八位 promote pass（L1 personal→project 晋升 / L2 project→team 泛化：资格门 + 三路防重 + 置信路由 + 双活铁则）+ REST `/api/project-team` 三端点与 `/project-team` 管理页 + encode 目录名 fallback（parse 层消费 transcripts.project 列）+ mem_source 指针族扩展 `lt:promote:`/`lt:generalize:` + gen `--project` 项目共享两节，spec §12.41〔独立 spec `2026-11-23-lingtai-m44-project-promotion`；与 §12.40 MMR 线同窗并行，R-M44-N 裁定号两线独立命名空间〕）。*

---

*维护约定：本文档随里程碑滚动更新（每个 M 完成时同步）；与 spec/README 冲突时以 spec 权威条款为准。M18 收口同步（2026-11-20，transcripts 租户隔离——owner 列 + 四消费链 owner 化，spec §12.14）。M21 收口同步（2026-11-20，图谱化——memory_edges 边表 + dream link pass 第七级 + 检索 RRF 图路，spec §12.17）。M22 收口同步（2026-11-20，加固批——upgrade same-scope 聚类门（R-M18-11 根治）+ 检索图路边级门槛 `edge_weight_floor` + 测试补强，spec §12.18）。M23 收口同步（2026-11-20，图谱显示搜索——GraphBackend 适配层（Relational/AGE）+ `/api/graph` 邻域查询 + `/graph` SVG 页，spec §12.19）。M24 收口同步（2026-11-21，Neo4j GraphBackend 第三实现——图/存储后端解耦 + EdgeMirrorHook 最终一致镜像，spec §12.20）。M25 收口同步（2026-11-21，守卫连接 split-brain 周期探活 fail-closed，spec §12.21）。M26 收口同步（2026-11-21，reranker 双形态 tei/cohere + rerank_top 可配，spec §12.22）。M27 收口同步（2026-11-21，检索校准第二波四键——RRF 路权/rerank 上下文/改写双路/召回窗，spec §12.23）。M28 收口同步（2026-11-21，eval 执行效率——enable_thinking 透传/预热库/warmup 收敛/播种并发，spec §12.24）。M29 收口同步（2026-11-21，QA-judge 评测层——--qa-judge 检索→生成→judge 0/1 + qa_judge 报告块 + answer 透传，spec §12.25；§20 远期候选「QA-judge 评测层」随之闭合）。M1→M28 全量重校（2026-11-21，用户指令"根据最新的代码重新更新设计文档"——头部数字/架构图（graph.rs 入图）/CLI 口径（13+3）/§2.3 图引擎选型/§19 验收清单/§20 远期候选全面对齐当前代码）。*
