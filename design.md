# LingTai（灵台）实现方案全景 — design.md

> **本文档定位**：LingTai 全部里程碑（M1→M47）落地后的**实现现状全景**，按架构面组织、与当前代码一致（2026-11-25 口径）。历史演进与逐项裁决见 `docs/specs/2026-11-15-agent-memory-hub-design.md`（权威 spec，含 §12.1–12.43 逐里程碑修订账）与 `.superpowers/sdd/*/progress.md`（SDD 账本，R-XX-N 裁决链）；本文档回答"系统现在长什么样、怎么部署怎么用、哪些边界是冻结的"。
>
> **快速数字**：6 crate + 1 集成目录；13 张核心表（含边表与实体图谱两表；另有向量存储与 PG 侧 bm25 索引在核心表外，migrations v1..v14）；REST 30 route 项（36 个 method handler）+ 22 UI 路由 + MCP 5 工具；CLI 15 个顶层子命令（config 另含 3 个子命令）；dream 十 pass（9 个 pass 函数 + encode 内挂 on-write 审计钩子）；图引擎适配层 3 实现（Relational / AGE / Neo4j）；1085 个测试通过（41 suites，cargo test --workspace 2026-11-24 实跑口径）/ 验收脚本 12 个全绿（2026-11-25 R-SCRPT-1 精简：早期 6 个归档 `scripts/archive/`，活跃 6 个 + 公共骨架 `scripts/lib.sh` 在 `scripts/`）。

---

## 1. 项目定位与设计原则

LingTai 是**自托管（intranet-first）的 Agent 记忆中枢**：个人跨电脑、跨 Agent 共享上下文/记忆/经验，团队内部按 scope 共享。Agent 经 MCP 接入读写；人经 Web UI（零 JS）与 REST 审核治理；LLM 全部走**自部署**端点（vLLM/OpenAI 兼容 chat、Embedding、TEI 形状 Reranker 分别独立配置），零外部 SaaS 依赖。

设计原则（推导自痛点，见 spec §2）：

1. **底账可审计**——记忆全部落库可追溯，版本链可回滚，一切动作进 events 审计流。
2. **人工质控收窄至 DELETE 类**（M30 起政策）——REST save / MCP `mem_add` 恒 pending（R-M30-11）；dream 管道自动批准直接 active（安全网 = 版本链可回滚 + 事件可回放，见 §7）；upsert-by-source 新 source 分支仍为唯一直落 active 的其余写入面（受 require_approval 门禁收口，见 §8）。
3. **逃生舱**——Markdown 导出 + 纯 SQLite 单文件，任何时候数据不属于系统。
4. **降级铁则**——LLM 未配置 = 能力关闭不报错；检索在无向量态退化为纯 BM25；L0 摘要在端点不可用时 gen 照常出其余段。
5. **双后端等价**——同一套行为语义在 SQLite 与 PostgreSQL 上逐测试等价（含检索、过滤、迁移）。

## 2. 总体架构

### 2.1 Workspace 拓扑

```
lingtai/
├── crates/
│   ├── lingtai-core     # 存储抽象 + 领域内核（无 axum 依赖面）
│   │   ├── backend.rs   #   StoreBackend async trait（23+ 方法）+ TimeRange/ScopeSel/Role 等
│   │   ├── sqlite.rs    #   rusqlite + on_blocking_pool；PRAGMA user_version 迁移账（v1..v14）
│   │   ├── pg.rs        #   sqlx（无宏）；schema_migrations 迁移账；pgvector HNSW
│   │   │                #   + pg_search BM25（pdb.jieba/预分词数组查询/TopK 下推
│   │   │                #   + Rust tiebreak；tantivy 逃生舱同文件分叉）
│   │   │                #   + session advisory lock 单写者守卫 + 周期探活
│   │   ├── graph.rs     #   GraphBackend 适配层：三法 × 三实现 Relational（递归 CTE）/
│   │   │                #   Age（openCypher，cypher_escape 转义）/ Neo4j（bolt 原生
│   │   │                #   参数绑定 + EdgeMirrorHook 最终一致镜像）
│   │   ├── lib.rs       #   Lingtai 门面：hybrid_search/BM25 分路/加权/explain/
│   │   │                #   行级过滤谓词 + 实体图谱查询面（graph_hits，M47）
│   │   ├── vector.rs    #   rrf_fuse/rrf_add_road/cosine/recency_boost 纯函数
│   │   │                #   + RerankFormat（tei/cohere）归一
│   │   ├── mmr.rs       #   MMR 多样性重排（λ 可配，缺省 0=关）
│   │   ├── redact.rs    #   16+ 敏感模式正则库 redact_text -> (String, usize)
│   │   ├── index.rs     #   tantivy BM25 索引（sqlite 全链路 / PG 逃生舱；兼任
│   │   │                #   pg_search 查询侧预分词器 tokenize_query）
│   │   ├── model.rs     #   Memory/MemoryType/MemoryStatus/Transcript/Event/
│   │   │                #   HandoffRecord/HandoffStatus + validate
│   │   ├── tpointer.rs  #   `lt:t:` 等指针解析原语（dream/MCP/REST 同源消费）
│   │   └── export.rs    #   Markdown 逃生舱导出
│   ├── lingtai-ingest   # 多 Agent 会话采集适配层：adapters/ 10 家 registry
│   │                    #   （claude-code/codex/gemini-cli/opencode/pi/cursor/
│   │                    #   trae/workbuddy/deepseek-harness/qoder）+ extract.rs
│   │                    #   公共层（切段/24k 截断/凭据脱敏/at 保真）
│   ├── lingtai-dream    # L2 离线提炼十 pass：encode（内挂 audit_write on-write
│   │                    #   钩子）/audit/upgrade/merge/profile/decay/link/entity/
│   │                    #   promote（enc:o:/ug:/nm:/mj:/pf:o:/lk:o:/ent:o:/pv:/gv:/
│   │                    #   lt:e:/lt:profile:/lt:promote:/lt:generalize: 指针与水位键）
│   ├── lingtai-mcp      # MCP 双传输：DirectBackend(stdio) / RestBackend(http)
│   │                    #   工具五件套 mem_search/mem_get/mem_add/mem_capture/mem_source
│   ├── lingtai-serve    # axum：REST + /mcp streamable-http + 零 JS UI + auth +
│   │                    #   备份调度 + dream_sched（十 pass）/ ingest_sched（增量采集）
│   │                    #   + governance + l0
│   └── lingtai-cli      # lingtai 二进制（15 顶层子命令 + config 3 子命令）
├── integrations/claude-code/   # hooks：session-start / session-end / precompact
│                               #   + settings.example.json + CLAUDE-memory.md
├── environments/pg17-all/      # 测试容器 compose（PG17 三合一 age+pg_search+vector）
├── scripts/                    # test-all.sh 标准入口 + accept 验收脚本 12 个
│                               #   + cleanup-tmp.sh + devlog-bootstrap.sh
├── config.example.toml         # 单机示例（冻结：零生效键）
└── config.server.example.toml  # PG 团队部署模板
```

### 2.2 运行模式与端口

| 模式 | 命令 | 存储 | 说明 |
|---|---|---|---|
| 单机 serve | `lingtai serve` | 缺省 SQLite（`data_dir`） | 全功能本机跑 |
| 团队 serve | `lingtai serve --config server.toml` | `[storage] backend="postgres"` | 三件套：事实表 + pgvector + pg_search BM25；pg_dump 备份 |
| 本地网关 | `lingtai local` | 纯 REST 客户端 | **8421** 挂 streamable-http MCP（RestBackend 同 stdio 面），Claude Code 本机接入点；不做存储 |
| 双机同步 | `lingtai watch` | 本地 SQLite ↔ serve | 定时 pull+push 对账同步 |

serve 缺省端口 **8420**；local 网关 **8421**。watch 的 `interval_secs` 客户端配置。

### 2.3 技术选型（为什么）

- **rusqlite + sqlite-vec 0.1.9**：单机零配置；vec0 虚表（MATCH/k 语法、无 OR REPLACE、不能 ORDER BY distance、零向量须 NULL——这些限制都已内化到实现）。
- **sqlx + pgvector（pg16, HNSW, `<=>` 余弦）**：团队规模 + SQL 下推过滤（scope/ACL/时间全部推进 WHERE）。
- **PG 形态 BM25 = pg_search（ParadeDB）**：memories 数据与全文索引同库（`USING bm25` 索引 + pdb.jieba 分词，与 tantivy 侧 jieba-rs 同源词典）；查询走 Rust 预分词 token 数组 + `|||`（OR）规避空格 token 陷阱，TopK 下推 + Rust 侧 (score, id) tiebreak。tantivy 保留于 **sqlite 全链路**（行为零变化）与 **PG tantivy 逃生舱**（`bm25_backend="tantivy"`，无法 preload 的托管 PG）；R-M3-1"BM25 恒 tantivy"于 PG 形态退役（SQLite 形态保留）。查询侧 tantivy 的**空格分块**语义照旧（规避 QueryParser 短语语义——整句自然语言会零命中）。
- **axum + 零 JS UI**：审核页不需要前端构建链；html_escape 全覆盖。
- **图引擎适配层（M23/M24）**：`GraphBackend` trait 三实现——缺省 Relational（递归 CTE，双后端零依赖）、Apache AGE（PG 同库同事务强一致镜像）、Neo4j（neo4rs bolt 原生参数绑定，跨服务最终一致镜像）；memory_edges 表恒为事实源，图引擎只作查询面/展示面镜像——检索融合路径零触碰（换图引擎不改检索行为）。详见 §14。
- **tokio 全异步**；rusqlite 经 `on_blocking_pool` 隔离。

## 3. 数据模型

### 3.1 十三张核心表（SQLite DDL 权威形态，PG 同形）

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
  owner TEXT NOT NULL DEFAULT 'default'  -- 租户列（v10）：呈递 token 解析的
                                         -- 用户名；未鉴权/单 token 恒 "default"
  -- 唯一索引 (owner, machine, session_id)（v10 换代自 v2）：
  -- 同 owner 同会话重捕获 = DELETE+INSERT 整体替换，跨 owner 同会话各行共存；
  -- 替换带三态判定（Unchanged/Growth/Rewrite，纯字节），Rewrite
  -- 触发旧 source 记忆软失效联动（置 conflict 不删除，capture 两面同径；
  -- 具名 owner 只失效本人库，default 共享租户保持全量命中）
  -- owner 列即 L0 摘要的过滤维度（§9：本人最近 N 会话）
);
events (                          -- 审计流（append-only）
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
  --          （内容寻址判重）、pf:o:<owner>（含 pf:o:team:<name>）画像水位、
  --          lk:o:<owner> 链接水位、ent:o:<owner> 实体水位、
  --          nm:/mj: 归并 memo、ug:<簇哈希> 升级否决、pv:/gv: 晋升/泛化否决、
  --          generation:watermark、decay_cursor、
  --          ingest:<agent>:<path> 增量采集水位（ingest_sched 复用）
  --          （audit 无水位——每轮随机独立抽样）
);
gen_cache (                       -- v7：服务端生成物缓存（当前仅 L0）
  cache_key TEXT PRIMARY KEY,     -- 服务端常量派生（"l0:o=<owner>:s=8:l=15"），
                                  -- 无用户输入面
  payload TEXT NOT NULL,          -- 已脱敏已钳行的摘要 JSON
  fingerprint TEXT NOT NULL,      -- FNV-1a 64：所选 N 行 (id,content) 哈希 + N
  updated_at TEXT NOT NULL
);
users (                           -- v8：用户账号（token 只存 sha256 hex）
  username TEXT PRIMARY KEY,      -- 白名单 ^[a-z0-9][a-z0-9_-]{0,31}$（API 写入面收口）
  token_hash TEXT NOT NULL UNIQUE,-- sha256(token) hex——等值查表即安全查表；明文永不落库
  is_admin BOOLEAN NOT NULL,      -- 全局超管（旁路一切 scope ACL）
  created_at TEXT NOT NULL,
  disabled_at TEXT                -- 软禁用（非空即认证失效；行保留可再启用）
);
memory_edges (                    -- v11：memory↔memory 无向边（canonical 存储序）
  src_id TEXT NOT NULL,           -- 写入前两端 id 字典序排序、小者为 src（防双向重复边）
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
handoffs (                        -- v13：交接单底账（M46 跨用户会话交接通道，§11.1.1）
  id TEXT PRIMARY KEY,            -- ULID
  from_user TEXT NOT NULL, from_machine TEXT, from_agent TEXT,   -- 发出工作位（可空）
  to_user TEXT NOT NULL,   to_machine TEXT,   to_agent TEXT,     -- 注入路由键（NULL = 不限定）
  note TEXT NOT NULL,             -- JSON {state, decisions, next_steps, pitfalls}（键必须齐）
  docs TEXT NOT NULL DEFAULT '[]',             -- JSON [{name, path?, content}] 定稿快照
  memory_snapshots TEXT NOT NULL DEFAULT '[]', -- JSON [{id, type, title, body, src_scope}] 内联快照
  session_refs TEXT NOT NULL DEFAULT '[]',     -- JSON [{machine, session_id}]（owner 恒=from_user 不存）
  parent_handoff_id TEXT REFERENCES handoffs(id),  -- forward 续交链
  status TEXT NOT NULL,           -- pending | accepted | done | cancelled
  created_at TEXT NOT NULL, accepted_at TEXT, closed_at TEXT
  -- idx_handoffs_inbox(to_user, status) / idx_handoffs_outbox(from_user, status)
);
entities (                        -- v14：实体图谱节点（M47）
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
```

向量存储（不在核心表内）：SQLite 侧 `mem_vec` vec0 虚表（v5 迁移建，维度=open 时锁定的 DEFAULT_DIMS=1024，bge-m3 口径）；PG 侧 `memory_vectors`（v4）+ HNSW 索引。PG 侧另有全文索引（v9，pg_search 专属）：`idx_memories_bm25 ON memories USING bm25 ((id::pdb.literal), (title::pdb.jieba), (body::pdb.jieba), type, scope, status, created_at)`——`id::pdb.literal` 为 tiebreaker，过滤列一次配齐（paradedb 每表仅一个 bm25 索引）；tantivy 逃生舱模式跳过 DDL 但版本账照记 9（R-M16-1，中途切 pg_search 由 connect 自愈补建）。

### 3.2 迁移账 v1..v14

| 版本 | 内容 |
|---|---|
| v1 | 四张核心表（memories/memory_versions/transcripts/events） |
| v2 | transcripts 按 (machine, session_id) 去重 + 唯一索引（清偿 M1 裁定债） |
| v3 | dream_state 水位表 |
| v4 | PG memory_vectors + pgvector 扩展/索引 |
| v5 | SQLite mem_vec vec0 虚表 |
| v6 | scope_acl |
| v7 | gen_cache |
| v8 | users（账号入库） |
| v9 | PG 专属 pg_search bm25 索引（仅 pg_search 模式执行 DDL，tantivy 逃生舱空集照记账，R-M16-1） |
| v10 | transcripts 加 owner 列 + 唯一索引换代 `(owner, machine, session_id)` + `(owner, at DESC)` 索引（租户隔离；两后端版本号自此重新对齐，SQLite `user_version` 8→10 跳过 PG 专属 v9） |
| v11 | memory_edges 边表 + `idx_edges_dst`（图谱化；无向边 canonical 存储序 + weight CHECK） |
| v12 | project_team 归属表（项目→团队映射，promote L2 解析源） |
| v13 | handoffs 交接单表 + 收/发件箱双索引（跨用户会话交接通道） |
| v14 | entities + entity_relations 实体图谱两表（有向三元组 + 溯源） |

SQLite 用 `PRAGMA user_version`，PG 用 `schema_migrations` 表（无宏，手写迁移）。**自愈教义**：connect/open 时版本账 ≥N 而表/列/索引缺失 → info 日志 + 单事务幂等补建（数据不恢复）：v6/v7/v11/v13/v14 表探针缺失即建表+索引同事务重放（v8 users 空表由 bootstrap 超管重建账号；v11 边表空后由 link pass 重扫重建；v13 交接单不恢复——活跃单丢失即放行失效，受赠人重新要单）；v9 pg_search 形态校验 `idx_memories_bm25` 缺失即重建（BM25 通道硬依赖；tantivy 逃生舱不探测）；v10 列探针见 owner 列缺失或两索引任缺即单事务重放（列缺才 ALTER、索引恒跑，防"半愈"态）。前向守卫：user_version > SCHEMA_VERSION 拒绝打开。

### 3.3 记忆状态机与生命周期

```
            ┌────────── human 批准（/review 或 POST status）──────────┐
新建写入 ──> pending ────────────────────────────────────────────────> active <── dream 管道直批（M30 自动批准：
              ^  ^                                                   │        encode/upgrade/profile 产新条 + audit 分支① correction）
              │  │                                                   ├─ audit ④ unverifiable ──> conflict（兜底人审）
              │  │ require_approval 命中的直通写入                   ├─ decay 硬提议（180d 且 conf<0.2）──> conflict
              │  └──（未命中门 = 唯一其余直落 active 写入面）         ├─ merge 等价即并（早入者）/ audit ①②（contradictory）/ upgrade 同轮对账归档原件（`upgraded to <sem_id>`）──> archived
              └───────────────────── 版本链 rollback 可回任意快照 ──┘ └─ 人工归档 ──> archived
```

- **机器写入的生效口径**：REST save / MCP `mem_add` 恒 pending（R-M30-11）；dream 管道自动批准直接 active（版本链可回滚 + `memories.approved` 事件可回放兜底）；upsert-by-source 新 source 分支仍为唯一直落 active 的其余写入面（受 §8 require_approval 门禁收口，未命中门时直落）。
- 每次编辑（PATCH）、状态翻转（status）、回滚（rollback）都追加 memory_versions 快照；actor 记录身份（`human:<user>` / `dream` / `sync:<machine>`）。
- user/feedback 型永不参与 decay（画像原料的稳定性保证）。

## 4. Scope 与访问控制

### 4.1 scope 命名空间

- `personal:<user>`：**私有默认**——仅本人（及超管）可见可写；显式 ACL 行可开放。
- `team:<name>`：**认证读者默认**——任何已认证用户可读；写需 writer/admin。
- 其它（`project:<x>` 等）：同 team 语义。
- 超管（users 表 `is_admin` 行 / bootstrap auth_token 的 "default"）旁路一切 scope ACL。
- **第三段项目子 scope（M32）**：`team:<组>:<项目>` / `personal:<owner>:<项目>`——`validate` 的 split_once 天然放行（零机制改动），检索面用 M11 尾星前缀按段过滤子树（`?scope=personal:alice*`）。产侧打标：encode prompt 判（可选 `project` 字段，slug 形态，判断不出省略不虚构）+ upgrade 继承簇成员第三段（多成员取字典序最小）；消费侧 gen agents-md 按 project 分组小节。**可见性/权限判主归首段 owner**（`personal:bob2` 非子 scope——冒号定界），SQL 谓词与内存版同口径。**ACL 精确口径**：ACL 行不继承子树——持 `personal:alice` base 行者对 `personal:alice:lingtai` 子树仍不可见（scope_acl 精确等值命中，fail-closed）；分享子树是显式 `set_acl(personal:xxx:proj)` 动作（自动继承会把授权静默扩散到未来所有 project 子树）。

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
- bootstrap token 比较走**常量时间**（XOR fold），users 表路径是 sha256 等值查（空呈递早退省探测）；同 token 双源撞值启动 **warn 不炸**（bootstrap 优先，2^256 理论不可达）；空串 auth_token 启动报错（配置错误不得静默）。
- username 白名单 `^[a-z0-9][a-z0-9_-]{0,31}$`（禁冒号——scope 定界符）；保留名 `default` 不可建；bootstrap token 白名单 `[A-Za-z0-9-._~+/=]`（用户 token 服务端生成恒 hex，天然合规）。
- **401（未认证）/ 403（已认证无权）** 语义严格区分。
- 凭据生效时机：bootstrap 改配置重启；用户 token 建/重置/禁用/启用**即时生效**（无重启）。
- 管理面：`/api/users` 六端点 + UI `/users` 页，仅超管；建/重置的 token 一次性返回（明文不落库/日志/事件）；最后超管行 disable/delete 单语句条件拒绝（409，enable 例外恒放行）；五类 `user.*` 审计事件（payload 只含目标 username）。
- **/mcp 直连**：多用户模式下**仅超管**（普通用户直连 /mcp 会以超管身份绕过 ACL——封死，403）；普通用户 Agent 走 local 网关（8421，持该用户 token 的 REST 身份）或 REST。

## 6. 检索子系统（hybrid）

### 6.1 流水线（`Lingtai::hybrid_search`）

```
query ──┬─> BM25 分路（单一接线点 Lingtai::bm25_channel）──候选 ids─┐
        │   （可选：LLM 查询改写，[search] query_rewrite 缺省关； │
        │    query_rewrite_roads="both" 时改写产物同喂向量路）    │
        │   ├─ bm25_native 后端（pg_search 形态）：tokenize_query │
        │   │    预分词数组 → bm25_search（||| OR + TopK 下推 +   │
        │   │    Rust 侧 (score DESC, id ASC) tiebreak）          │
        │   └─ 其余（sqlite 全链路 / PG tantivy 逃生舱）：        │
        │        本地 tantivy Indexer::search（空格分块查询）     │
        │                                                          ├─ 融合前过滤：行级 ACL 谓词（内存版）
        └─> 向量 knn（pgvector HNSW <=> SQL 下推              │   + scope（精确/前缀）+ 时间区间
            / sqlite-vec MATCH k 逐候选）──候选───────────┘   （pgvector 侧 WHERE 全下推）
                          ↓
              RRF 融合：score = w_bm25·1/(k+rank_bm25) + w_vec·1/(k+rank_vec)
                （k 缺省 60；路权缺省 1.0/1.0 等权零漂移——0=该路零贡献、
                负值钳 0、NaN 报错、inf 合法）
                          ↓
              （可选）图路第三路：graph_weight>0 时两路命中集的 1 跳邻居
              按「最高 ranked 端点 rank+1」派生 rank 经 rrf_add_road 叠加（值仅
              开关语义——不缩放贡献）；邻居浮现 fail-closed 过 ACL/时间谓词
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
              （可选）MMR 多样性重排：[search] mmr_lambda > 0 时对精排/加权窗
              （min(200, limit×4)）做 MMR 选择出 limit 条——score = λ·cos(q,d)
              − (1−λ)·max cos(d,已选)，两项同余弦域；缺省 0.0 = 关（R-M45-3）
                          ↓
              截断 limit 返回
```

- **BM25 分路（单一接线点）**：`StoreBackend` 增 `bm25_native() -> bool` 与 `bm25_search(query_tokens, filter, cap)`——**None = 无内置通道，门面回落本地 tantivy**（sqlite 恒 false / PG 逃生舱）；**Some = 后端承担**（pg_search 形态）；**Err = 错误通道**，SQL 失败原样上抛 fail-closed，不吞错降级。查询串先经 `Indexer::tokenize_query` 预分词（与索引侧 jieba-rs 同源）；pg_search 侧预融合过滤（status/scope 尾星/type/created_at/行级 ACL）全部 SQL WHERE 下推；空 token 数组 = 0 命中；pg_search 形态下 tantivy 写入全部跳过，dream 相似检索改道 `Lingtai::bm25_search`。**跨后端等价口径（R-M16-3 集合级）**：同数据同查询命中 id 集合等价；BM25 分数与排序不要求逐位一致（RRF 只取 rank）。pg_search 形态无高亮，snippet 回落 `excerpt_plain`（正文前 100 字）。
- **over-fetch CAP** = `min(200, max(recall, 3×limit))`（recall = 两路召回槽位，`[search] hybrid_recall` 缺省 30；无过滤分支裸槽位）：scope/时间过滤在途时两路扩窗，过滤在融合前做，截断语义与 M10 教义一致。
- 降级：无 `[llm.embedding]` → 纯 BM25（图路无种子同步关）；无 reranker → 不精排；向量维度须与模型一致（`dims` 缺省 1024）。
- **explain**：`/api/search?explain=1` 每条命中附 `{bm25_rank?, vec_rank?, graph_rank?, rrf, recency_boost?, confidence_w, final}`（降级路缺哪路字段就缺失；恒等式测试锁定）。REST-only 可选参数。
- **检索图路**：`[search] graph_weight` 缺省 0 = 图路段整体短路；**值仅开关语义——>0 即开，值不缩放贡献**（连续缩放无 eval 证据，M12 教训）。开启时对命中集取 1 跳邻居（`edges_for` 递归 CTE 下推，双后端等价），按「最高 ranked 端点 rank+1」派生 rank 排成第三路叠加（已在两路召回中者分数累加不重复占槽）；**浮现 fail-closed**——邻居须过行级 ACL + 时间谓词 + 候选在场。**边级门槛**：`[search] edge_weight_floor`（缺省 0.0 = 不过滤）与 `graph_weight` 两门串联——过滤链**首道**淘汰 weight < floor 的边；值域 [0,1]，> 1 合法 = 图路等价全关；纯门不缩放。边表空 = 等价关闭；纯 BM25 降级路无图路。explain additive `graph_rank`。边由 dream link pass 生产——收益正读数依赖先产边（运维：先 embed backfill 再开图路）。
- **type 路由权重（M36）**：`[search.type_weights]` 五 type 显式键（缺省无子表 = identity 全 1 零漂移），混合排序段（rerank 前）逐行乘 w_type——精排窗按加权序取，精排语义相关性不被 type 扭曲；0/≤0/NaN/inf/非法 type 名 TOML 解析即拒。评测臂经 `LINGTAI_EVAL_EXTRA_TOML` 显式开。

### 6.2 参数与校准缺省

`[search]`：`recency_weight=0.1`、`confidence_weight=0.0`、`recency_tau_days=30`、`rrf_k=60`、`graph_weight=0.0`、`edge_weight_floor=0.0`、`mmr_lambda=0.0`（M44 MMR 多样性重排）、`bm25_road_weight=1.0`/`vec_road_weight=1.0`、`rerank_context="plain"`、`query_rewrite=false`、`query_rewrite_roads="bm25"`、`hybrid_recall=30`、`rerank_top=20`、`[search.type_weights]` 无子表。

校准结论（synth-zh-100 / seed 42 实测 + M27 A 组 LOCOMO 实验，README 调优指南有全表）：
- 权重全关（0/0）是 eval 全局最优，但冻结的 accept-m5 §1 断言"缺省 recency 加权在位"→ 取冻结兼容域内最优 **0.1/0**（R-M12-5）。
- **w_c 是实测有害因子**（0.1 即压词法 recall@5 至 ~0.84）；k×权重存在交互（k=600 + 0.2/0.2 时 R@5 塌到 ~0.41）。改参数用 eval 同 seed A/B（`LINGTAI_EVAL_EXTRA_TOML` 注入）。
- M27 A 组实证：hybrid_recall 30→100 双臂负收益（缺省 30 获实证背书）；rerank_top 20→50 零差异；MMR λ=0.9 有读数但缺省仍 0（R-M45-3 终裁——读数出来前不动生产缺省）。

### 6.3 时间过滤（M13）

- `GET /api/memories` 与 `GET /api/search` 可选 `since` / `until`：RFC3339 **必须带时区**，非法/无时区 → 400；**闭区间**；作用列 **created_at**（记忆形成时间——modified_at 受审核/touch 干扰，非业务时间）。
- 时区归一：入参归一到 UTC 定宽串再参数化绑定（全程参数化，无注入面）；+08:00 与 Z 同时刻同结果（双后端实测）。
- 亚 µs 边缘：PG timestamptz 编码截断到 µs，SQLite ns 字典序精确 → since 侧 PG 绑定层**向上取整到下一 µs**，两后端、两路（knn/BM25）同判（代价是亚 µs 滑窗内行被一致排除，契约文档注明）。
- MCP `mem_search` **不加**时间参数（wire 冻结，沿 explain 的 REST-only 先例）。

## 7. Dream 离线固化管道（十 pass，`lingtai-dream`）

调度（`dream_sched`，`[dream] schedule_secs = 3600` 缺省）同轮顺序：encode → audit → upgrade → merge → profile → decay → link → entity → promote（9 个 pass 函数 + **audit_write**：encode 内挂 on-write 钩子，非独立 pass 位）。无 `[llm.chat]` 时 LLM 级自动跳过（启动单次 warn 不刷屏）；decay 纯规则照常；link 无 chat 降级规则边照跑（需 embedder）；promote/entity 无 chat 时 pass 内部自 skip。**redact 默认开**（`[dream] redact = true`）：LLM 输入侧 + 产出 body 双重过滤；false=直通——link 对 LLM 输入恒脱敏不受此开关（保守偏差）；promote 判定输入过本开关（先脱敏后截断 120/480 chars）。

**自动批准政策（M30，spec `2026-11-21-memory-tier-alignment-and-autoapproval` Part B）**：四管道产出**零人工直接生效**——encode/upgrade/profile 产新条直接 active + 逐条 `memories.approved` 审计事件（payload 带 pipeline / `auto:` 前缀 reason；`/review` 页「自动批准（dream）」段回放最近 20 条）；merge 等价即并（早入者软删归档、不产新批准）；audit 三分支仲裁。人工质控收窄至 DELETE 类（decay 硬提议）与 unverifiable 兜底——安全网 = 版本链可回滚 + 事件可回放；`/review` 队列 = decay 硬提议 + unverifiable + 存量未裁行。confidence 降为遥测字段；REST save / MCP mem_add 恒 pending 不动（R-M30-11）。

| pass | 干什么 | 幂等/水位手法 |
|---|---|---|
| **encode** | **逐 owner**：owners = transcripts DISTINCT owner（字典序确定性），各 owner 的 transcripts → LLM 编码为 **active episodic** 记忆（自动批准）；scope 经 `scope_of_owner` 映射：owner=="default" → `personal:<default_user>`，具名 → `personal:<owner>`；**产侧项目打标（M32）**：prompt 判可选 `project`（slug），合法 → 三段子 scope `personal:<owner>:<project>`，无/非法 → base 两段零漂移；判重命中面 = base 精确 ∪ `base:` 子树；输入超长按字符截断 24k | 逐 owner 游标 `enc:o:<owner>`（本窗零本人行时推到窗尾——防饥饿 R-M18-9）；判重**内容寻址化**：source = `lt:t:<machine>:<session_id>:<hash16>`（FNV-1a 64），`enc:o:<owner>:t:<machine>:<session_id>` 记该会话最近已编码哈希——同会话重捕获同内容（Unchanged）整条 NOOP 零 LLM；同哈希跳过 + `memories_by_source` 双保险；哈希水位只在编码成功（含空产出）时推进 |
| **audit_write（on-write 钩子，M43）** | encode 每条新记忆入库后同 scope 近邻 + LLM 矛盾裁决：supersede → 新代旧（新条 active + 旧条归档）/ new_suspect → conflict 进 /review；失败跳过不阻断 encode 主路 | 无水位；`[dream] audit_on_write` 缺省开 |
| **audit** | 每轮随机抽查 `audit_sample=20` 条 active episodic 对照底账纠错（hallucination 防线——M30 后唯一主动质控面）；两代指针分径：旧格式按行 id 回表；新格式走**哈希门控**——owner 从记忆 scope 反解，取该 owner 会话最新行，行内容哈希 == 指针 hash16（原文逐字节在场）才对照，不等/查无行优雅跳过计 `skipped_no_transcript`（防伪矛盾）；非 personal scope 新格式指针计 `skipped_non_personal`。**三分支仲裁**：contradictory+correction → 新代旧；contradictory 无 correction → 作废旧条（不产新条）；coexist → 双 active 不动；unverifiable → conflict 兜底进 /review。`conflicts` 计数拆 `superseded`/`coexist`/`unverifiable` 三键 | 无水位：每轮 `random_active_episodic`（`ORDER BY RANDOM()`）独立抽样（状态改变后自然退出抽样池） |
| **upgrade** | episodic → semantic 提炼：LLM 判可泛化 → semantic 提议直接 active（**提议 scope 继承簇成员 project 段**——多成员不一致取字典序最小）+ `lt:e:<源id>` 指针入 sources + **同轮对账归档**原 episodic（`upgraded to <id>` 落款；type-guard：仅 episodic 被归档） | `lt:e:` 指针；对账扫描只认 semantic 型 + lt:e: 前缀（`lt:profile:` 不入扫描）；`ug:` false 簇记忆化（成员集不变 10 轮不重送） |
| **merge** | 等价对检测 → **等价即并**：早入者版本链快照后归档（软删可回滚不算 DELETE 类）、晚入者保持 active；`dream.merge` 事件 `merged` 计数 | `nm:`/`mj:` memoization + `generation:watermark` 双因素防"修改后复活"；判重锚 = 早入者链 `merge: superseded by` 落款 |
| **profile** | 逐 owner（∪team）：owners = transcripts DISTINCT owner ∪ memories personal 持有者 ∪ **team scope 持有者**（`team:` 前缀库取前两段，子 scope 归首段 team）；personal 轮聚合本人库、team 轮聚合 `team:<name>` 主库 ∪ `team:<name>:*` 子树（隐私边界：不含成员 personal 库）的 **user/feedback 型 active** 记忆（排除画像件自身防自引用）→ LLM 中文归纳 → `lt:profile:<该库用户段>` 单键 upsert 的 **active user 型画像**（自动批准；内容不变 no-op；同 id 版本链可回滚——update 分支不落 approved 事件；逐 owner 一条 `dream.profile` 事件） | `pf:o:<owner>` 输入水位（max modified_at——状态翻转也推进水位）；team owner 直入 `pf:o:team:<name>` 命名空间；memo 仅在归纳落定后写（失败轮重试） |
| **decay** | 软衰减：`decay_soft_days=90` 未访问 → confidence ×0.9（地板 0.1）；硬提议：`decay_hard_days=180` 且 confidence<0.2 → conflict 提议人工裁决（**永不自动归档**——全系统唯一 DELETE 类人审口）；user/feedback 型豁免 | `decay_cursor` 水位；事件 payload 附 soft_decayed/hard_proposed 明细列表（各截断 100+溢出计数） |
| **link** | memory↔memory 无向边生产（检索图路第三路边源，§6.1）：两阶段——knn 规则候选（top_n=8、余弦 ≥sim_floor=0.35，可见行）→ `[llm.chat]` 在场 LLM 判 related/weight/reason，缺席/块失败/条目非法降级规则边（weight 恒 0.5、reason `rule:knn`）；无 embedder 整 pass skip；canonical 序 + `replace_edges` 触达端全换幂等；跨 scope 拒绝（R-M21-5）；事件 `dream.link` 逐 owner 一条 | `lk:o:<owner>` 逐 owner 水位（首扫全量）；**无向量屏障**——水位只推到首个无向量新记忆前（防 encode 同 tick 嵌入竞态永久跳过），屏障上方已处理行每轮重扫（运维：先 embed backfill 再开图路） |
| **entity**（M47，第八位，link 后同轮） | 新 active 记忆逐条 LLM 抽「实体-谓词-实体」三元组 → 实体名规范化（大小写折叠）+ 已有实体优先复用合并落 entities/entity_relations（**每条关系带 source_memory_id 溯源**——Mem0 无此，lingtai 特色；有向三元组不折叠方向；scope 纪律同 M18，跨 scope 不可见）。异步产图不阻 add 主路（Mem0 是 add 时同步抽——dream 异步形态与 encode/link 同哲学）；别名/模糊合并递延（起步精确匹配）。`[dream.entity_graph] enabled` 缺省 **false**（成本闸门——逐记忆一次 LLM 调用，读数后议缺省）；无 chat pass 内自 skip；事件 `dream.entity` | `ent:o:<owner>` 水位（首扫全量回填存量——水位零起）；同记忆重抽不重复建实体（UNIQUE(scope,name) 幂等合并） |
| **promote**（M44，第九位，entity 后同轮收尾） | **L1 personal→project 晋升 + L2 project→team 泛化（同轮紧随）**：近窗（`promote_scan=500`，无水位）active 三段 personal semantic/procedural 逐条「资格门（scope_acl `(project:<slug>, owner)` 行 writer\|admin 才可晋——reader 观察/无行不晋/超管旁路不获资格 R-M44-2）→ 防重三路（`lt:promote:<id>` 指针 / `pv:<id>:<hash16>` 内容寻址否决 memo〔编辑救回〕/ 目标库 knn top-1 ≥ `promote_dedup_sim=0.6`）→ LLM 判 worth_sharing+confidence」：≥ `promote_confidence_floor=0.7` → `project:<slug>` 新条 **active**（逐字复制、confidence 0.5、`memories.approved` + M43 on-write 对账钩子）；低置信 → **pending** 进 /review；!worth → `pv:` memo。L2：两段 project 候选经 **project_team 归属表（v12）**解析 team 目标（无映射跳过），等价簇只作判定信号**零写入**（R-M44-6），org_level+confidence ≥ `generalize_confidence_floor=0.8`（比 L1 严）→ team scope active（sources = 候选+簇成员各一条 `lt:generalize:<id>`）；**双活铁则（R-M44-3）**：原件永不改动、删原件不级联（`mem_source` 可溯源）。事件 `dream.promote` 非全零轮一条 | 无水位（三路防重担幂等——chat 不可达整轮 Err 下轮重扫同窗不丢不重）；`pv:`/`gv:` 内容寻址 memo（title+body FNV-1a——原件编辑 hash 失配自动解锁重判）；单条 LLM 失败计数跳过（解析失败不写 memo）；**结构性零资格短路（R-M44-9）**：无任何 `project:` ≥Writer ACL 行且映射空 → 扫描前全零轮提前返回（缺省部署稳态安静） |

- `/api/stats` 的 dream 段恒五键（encode/audit/upgrade/merge/decay——accept-m7 冻结断言锁定），各取该 kind **最新一条**事件 payload——encode 级逐 owner 落多条事件后，该段显示**最近处理 owner** 的报告（调度层才消费聚合报告；payload additive `owner` 键标识归属，全量经 events_tail/events 表回放可见）；`dream.profile`、`dream.link`、`dream.entity`、`dream.promote` 经 events_tail 可见（stats 五键冻结不含）。
- 关停开关：`[dream] profile = false` 跳过画像级；`audit_sample/upgrade_scan/merge_scan` 为 0 时对应级关闭；`[dream.link] top_n = 0` 关闭链接级；`promote = false` 或 `promote_scan = 0` 关闭晋升级；`[dream.entity_graph] enabled = false`（缺省）整体短路——重新启用从上次水位续扫不丢存量。三浮点键（promote_confidence_floor/generalize_confidence_floor/promote_dedup_sim）消费时钳 [0,1]，NaN 启动校验报错。

## 8. 写入路径与治理

### 8.1 写入面全景（谁能写、落什么状态）

| 入口 | 落点 |
|---|---|
| REST `POST /api/memories`（save） | 恒 **pending**（审核契约；accept-m5 锁定） |
| MCP `mem_add`（直连 / 网关） | 恒 **pending**（direct.rs 硬编码） |
| dream encode/upgrade/profile/audit 产出 | **直接 active**（自动批准政策——四管道零人工生效 + `memories.approved` 事件；merge 等价即并归档早入者） |
| dream entity pass | 产 **entities/entity_relations 两表行**（非记忆写入；实体面不滤记忆状态——关系是抽取面底账事实，archived/conflict 溯源记忆由消费方自行裁量） |
| M43 on-write 钩子（encode 内） | supersede → 新条 active + 旧条归档；new_suspect → conflict 进 /review |
| REST `POST /api/memories/upsert-by-source` **新 source 分支** | **唯一可直落 active 的写入面**（watch 同步的 mtime 仲裁语义所需）——被 require_approval 门禁收口（见下） |
| 同端点 update 分支 / `PATCH`（编辑既有） | 保持旧状态（编辑走版本链可回滚，不设门——R-M12-2） |
| `POST /{id}/status` / rollback | 人工裁决动作本身 |
| UI 表单 | 全部是编辑/裁决/回滚（无新建表单） |
| `POST /api/capture` / MCP `mem_capture` | transcripts/事件（非记忆写入）；同经 core 门面 `capture_transcript` 单点——三态判定 + Rewrite 且 `[dream] invalidate_on_rewrite`（缺省 true）时旧 source 记忆**软失效**置 conflict（`memories.invalidated` 事件审计，REST/MCP direct 两面行为一致；REST 恒 204、MCP 回 "ok" 不变） |

### 8.2 require_approval 写入门禁（M12）

```toml
[governance]
require_approval = ["team:*"]   # scope 前缀列表；缺省空 = 现状直通（零漂移）
```

- 前缀语义与检索尾星一致（`team:*` 命中 `team:eng`）；空串/纯星条目**启动报错**。
- 命中的**新写入**（功能落点 = upsert-by-source 新 source / watch push）落 **pending** 进人工审核——防投毒：团队 scope 的同步写入不再免审。
- **超管同受门**（治理开关不分身份）；REST save/MCP mem_add 本就恒 pending（门禁对它们是语义冗余）。
- watch 命中门禁：push 落 pending，pull 只拉 active → 批准前暂不同步（治理预期行为）。
- 旁路矩阵（13 入口逐一验证）：无旁路、无过度——全库生产代码唯一 `MemoryStatus::Active` 新建点就是被门的 upsert 分支；dream 系统写入不经 REST、不受用户门禁波及，用户也无路径借 dream 绕过。

### 8.3 审计

events 表 append-only：dream 各 pass、审核动作、ACL 变更、门禁拦截等全量记录（kind/actor/payload/at）；`/api/stats` 与 UI `/stats`、`/review` 消费。

## 9. L0 会话摘要层（M13）

未经审核的**最近会话滚动摘要**——gen 输出的最底层上下文（与审核层明确区分）：

- `GET /api/l0`（已认证全局门，reader+；`[gen] l0=false` → 404）：返回 `{summary, sessions, generated_at, cached}`。
- 输入：**owner 口径**——窗口按请求者身份过滤（owner = token 用户名；未鉴权/无鉴权模式恒 `"default"`；与 `[dream] default_user` 配置无关——L0 是底账视图不是记忆库视图）取**本人**最近 `l0_sessions=8` 个会话——(owner, machine, session_id) 去重、at 降序，他人行不进窗口不占名额；本人零行返回空摘要形态。
- 管道：输入 redact → 中文 system prompt（常量）→ LLM ≤ `l0_lines=15` 行 → 产出再 redact + 行数钳制。
- 缓存（gen_cache 表）：指纹 = 所选 N 行 (id,content) 的 FNV-1a 哈希 + N（同会话重捕获变指纹触发重算；at 不参与——免疫时钟扰动）；命中直接回放不触 LLM。
- LLM 失败端点**如实 503**（chat 未配置/上游错/空产出三路）；gen 侧降级省段不阻塞。
- cache_key 服务端常量派生（`l0:o=<owner>:s=8:l=15`），query 参数注入全忽略，POST 405。

## 10. 生成物（`lingtai gen`）

CLI gen 经 REST 拉取生成（agents-md 缺省 `./AGENTS.md`；cursor-rules 缺省 `./.cursor/rules/`）：

- **agents-md**：元信息 + `## 最近会话摘要（L0·未经审核）` 段（L0 可用时）+ 语义/流程记忆清单（拉 `/api/memories?type=semantic|procedural&scope=`）+ **项目共享两节（M44）**：`--project <slug>` 拉 `scope=project:<slug>` 的 semantic/procedural 追加项目共享段（缺省 basename $PWD，与 hooks session-end 的 project 列同口径）+ **`## 发给我的活跃交接单` 段（M46）**：拉 `GET /api/handoffs?direction=in&status=pending,accepted` 收件箱，按**注入路由键**过滤——`to_machine` 为 NULL 或 == `--machine` 且 `to_agent` 为 NULL 或 == `--agent` 才注入（NULL = 不限定；`--machine`/`--agent` 缺省 None = 不限定路由，**不做隐式 hostname 探测**——hostname 漂移会破坏路由可复现性）；每单列 from 工作位标注 / note 四字段摘要 / docs 名单 / 可下钻会话数 / 单据 id。
- **cursor-rules**：每条 active 记忆一个 `.cursor/rules/` 文件（不含 L0/项目共享/交接单段，连请求都不发）。
- **零漂移硬断言**：无活跃单时 agents-md 输出逐字节不变；gen 参数缺省时既有行为逐字节不变（冻结契约 #5 门槛）。
- 拉取有 LIST_LIMIT 上限，命中出 stderr 截断警告（不阻塞）。无缓存失效问题：agents-md 实时生成，gen_cache 仅 L0。

## 11. 服务接口全景

### 11.1 REST（30 route 项 / 36 个 method handler，role 矩阵在 api.rs）

| 路由 | 方法 | 权限 |
|---|---|---|
| `/api/search` | GET | 已认证 reader+（?q/&limit/&offset/&scope=（含尾星）/&status/&since/&until/&explain=1；M47 起 additive `graph_hits` 键） |
| `/api/memories` | GET/POST | list（全过滤参数）· save（恒 pending） |
| `/api/memories/upsert-by-source` | POST | writer+（mtime 仲裁，响应含 skipped_stale；新 source 受门禁） |
| `/api/memories/{id}` | GET/PATCH | 读 · 编辑（版本链） |
| `/api/memories/{id}/status` | POST | admin+（审核裁决） |
| `/api/memories/{id}/versions` | GET | 读 |
| `/api/memories/{id}/rollback/{version_no}` | POST | admin+ |
| `/api/capture` | POST | writer+（transcripts/事件；transcripts 落请求者名下 owner——未鉴权/单 token 恒 "default"，payload owner 字段忽略） |
| `/api/index` | GET | 读（索引视图） |
| `/api/graph` | GET | 读（图谱邻域查询 ?seed=&hops=1\|2&scope=——ACL 同 index_view + 行级 fail-closed 两道；seed 悬空 404 / hops 越界或非数字 400；additive REST-only） |
| `/api/admin/embed-backfill` | POST | 超管（向量回填） |
| `/api/stats` | GET | 已认证 |
| `/api/l0` | GET | 已认证（[gen] l0=false → 404） |
| `/api/transcripts/{id}` | GET | 已认证（T0 原文回溯，双语义：`:id` = ULID 行 id 直读（行 owner 门）或 URL 编码 `lt:t:` 指针（`?owner=` 必带且 == 请求者，缺/空 400；两代指针分径——新格式哈希门控 exact/changed / 旧格式行 id 回表；无行 200+missing 与 404 分层）；`?max_chars=` 钳 [1,24000] 缺省 24000；**M46 起窄放行**见 §11.1.1；原文未脱敏——本人租户限制是安全边界） |
| `/api/handoffs` | POST/GET | 已认证（建单 from_user=请求者强制，工作位校验：from==to 须 machine/agent 至少一项差异否则 400；列表 `?direction=in\|out\|all` + `?status=` 缺省活跃单，超管全量；响应不含 bundle 全文） |
| `/api/handoffs/{id}` | GET | from/to/超管可读（全量 bundle；越权 404——存在性不泄露；additive `declined` 键） |
| `/api/handoffs/{id}/accept` | POST | 仅 to（非 pending 409） |
| `/api/handoffs/{id}/done` | POST | to + from + 超管（非 accepted 409；from 关单=收回读权的正当场景） |
| `/api/handoffs/{id}/cancel` | POST | from + 超管（任意态；幂等：cancelled 再 cancel 204） |
| `/api/handoffs/{id}/redirect` | POST | pending 态 from+超管 / accepted 态仅超管（body `{to_user}` 改单不换 id；to 方不可原地改道——脱手走 decline/forward） |
| `/api/handoffs/{id}/decline` | POST | 仅 to 且 pending（body `{reason}`；单保持 pending 归 from 处置，不自动 cancel） |
| `/api/acl`、`/api/acl/{scope}` | GET / PUT·DELETE | **仅超管** |
| `/api/project-team`、`/api/project-team/{project}` | GET / PUT·DELETE | **仅超管**（项目归属映射：PUT UPSERT body `{team}` 回读行 DTO / DELETE 幂等 204；promote L2 的目标解析表） |
| `/api/users`、`/api/users/{u}/…` | GET/POST · POST reset-token/disable/enable · DELETE | **仅超管**（建/重置一次性返回 token；最后超管行禁删——单语句条件判定） |
| `/mcp` | POST | streamable-http MCP（多用户模式仅超管直连；非 `/api` REST 面，不计入 30 route 项——lib.rs `route_service` 挂载） |

#### 11.1.1 交接单通道与 transcripts 窄放行（M46）

交接单是**独立通道**（新表 + 新端点 + 单播语义），与记忆体系（promote/审核/检索/ACL）完全解耦，唯一交点是建单时读 from 的记忆/会话。核心设计约束：

- **自包含 bundle**：docs 与 memory_snapshots 均为**定稿快照**内联提交（服务端禁代取——代取会绕过 from 的行级可见性）；建单后不可编辑（无 PATCH），改内容 = cancel 重开；forward 靠快照复制传递，原文指针不随链传递。
- **放行不变式 `owner == from_user`**：交接通道只能搬运 from 自己的 transcripts——无此不变式则交接单是越权泄露管道。`GET /api/transcripts/{id}` 行级守卫扩展（两径同款）：

```sql
-- 既有：row.owner = :me
-- 新增放行（OR 叠加）：
EXISTS (SELECT 1 FROM handoffs h
        WHERE h.status IN ('pending','accepted')
          AND h.to_user = :me
          AND h.from_user = :row_owner            -- 不变式
          AND json_contains(h.session_refs, :machine, :session_id))
```

- `lt:t:` 指针的 `?owner=` 参数随之放宽为 `owner != 请求者` 当且仅当上述放行成立；放行不成立的既有语义逐字节不变。多张活跃单引用同会话：EXISTS 天然 OR；done/cancel 即刻收权。session_refs 存 `(machine, session_id)` 键而非行 id——**免疫 Rewrite**（同会话重捕获换行 id 后按键回查仍命中）。
- **状态机**：`pending ──accept(to)──> accepted ──done(to|from|超管)──> done`；decline（仅 to，保持 pending 归 from 处置）/ redirect（pending 改 to_user 单据不换 id；accepted 仅超管）/ cancel（from/超管任意态）；forward = 建新单 + parent_handoff_id 指回原单。
- **场景覆盖**：跨用户接力（单播授权 + 收权完整）；同人跨机器 / 同机跨 agent（无跨人授权，owner==me 恒放行——功能收敛为**起点快照 + 定向注入**，machine/agent 是注入路由键）；跨库/跨服务器不适用（库内实体）。
- **影子库防线**：handoffs 无版本链、无检索面、不进 dream/检索/export——防演化成第二记忆库。v1 REST-only（无 MCP 工具、无 UI 页——留后手）。

### 11.2 MCP 工具（5 个，wire 冻结——spec §A4-3 授权 additive 键）

`mem_search(query, type?, scope?)`（scope 支持尾星前缀值语法；无时间参数；**M47 起返回包络 `{hits, graph_hits?}`**——`hits` 条目形状与排序不变，`graph_hits` 为实体图谱独立上下文块：命中实体的 1-2 跳关系子图线性化文本，每条 `src_name → predicate → dst_name` + `source_memory_id` 下钻锚 + `src_status` 溯源记忆当前状态；disabled / scope 无锚 / 实体无匹配时键缺席）、`mem_get(id)`（additive `sources_readable` 键——存在可下钻指针（`lt:t:` 或记忆指针族 `lt:e:`/`lt:promote:`/`lt:generalize:` 任一）→ true）、`mem_add`（恒 pending）、`mem_capture(kind, payload?)`（会话流水归档，经 core 门面单点）、`mem_source(id)`（聚合回溯：`lt:t:` 指针 T0 原文 + 记忆指针族三前缀按 id 回表——status ∈ exact/changed（+note）/missing；未命中 → null）。

stdio（DirectBackend 进程内直调 core）与 http（RestBackend→REST，被 REST 全部治理语义覆盖）双传输同工具面；指针解析原语单点在 core `tpointer`。实体图谱查询侧起步用关键词/规范化名子串匹配（LLM 抽查询实体递延）；**不做**图路加权重排、结果集注入、兜底触发——graph_hits 是独立上下文块，怎么用由消费方决定（避开 M21 死因：图信号与向量信号同排序冗余竞争）。

### 11.3 Web UI（零 JS，html_escape 全覆盖，22 路由）

`/`（home）、`/review`（审核队列——含 promote 低置信 pending 提议 + 「自动批准（dream）」观测段）、`/stats`、`/acl`、`/users`（账号管理，token 一次性显示）、`/project-team`（项目归属管理，303 PRG）、`/memories/{id}`（详情）、`/graph`（SVG 邻域页：种子居中两环辐射、边深浅映射 weight、节点点击换种子——种子本体 reader 门）+ `/ui/export` 与 `/ui/export/download`（超管门，逐条口径与 CLI 同源）+ 12 个 POST（edit/status/rollback/acl-set/acl-delete/users-create/users-reset-token/users-disable/users-enable/users-delete/project-team-set/project-team-delete）+ `/login`（提示页——仅鉴权开启时入路由，不计入 ui::router 的 22 项）。管理入口顶部导航仅超管可见（无鉴权信任态同屏）。

### 11.4 CLI（15 顶层子命令 + config 3 子命令）

`serve` · `local`（8421 网关） · `save` · `search`（表格/CSV/JSON 三态输出） · `get` · `index` · `export`（`--with-transcripts` 追加 T0 原文） · `gen`（`--project`/`--machine`/`--agent`，见 §10） · `config`（子命令 `init` 建骨架 / `show` 查看 / `set` 设 server_url·gateway_bind…） · `doctor`（连通性自检：REST /api/index + MCP /mcp initialize，失败退出码 1） · `embed`（向量回填，--batch 缺省 32） · `import`（Agent session 历史导入：--path/--since/--limit/--dry-run） · `pull`（共享记忆 OKF 文件树拉取——离线检索兜底，--out 缺省 `[client] shared_cache_dir` → `~/.lingtai/shared-cache`） · `watch`（跨机双向同步） · `eval`（§13，全套旗标）。全局 `--log-level`（缺省 warn）/ `--config`。客户端配置 `~/.lingtai/config.toml`（`[client]`：server_url/gateway_bind/auth_token/memory_dir/shared_cache_dir/watch_scope/default_user）。

## 12. 同步、采集与集成

- **watch**：定时 pull（`/api/memories?status=active`，分页）+ push（upsert-by-source，mtime 仲裁：服务器较新 → `skipped_stale` 跳过）；**初始对齐 pull-then-push**（防旧本地覆盖新服务器）；auto memory 目录文件事件防抖触发 push / 定时 pull。命中 require_approval 时 push 落 pending（§8.2）。配置 `shared_cache_dir` 后顺带刷 OKF 共享树。
- **多 Agent 会话采集（`lingtai-ingest`）**：registry 10 家可解析 agent（claude-code / codex / gemini-cli / opencode / pi / cursor / trae 同文件双实例 / workbuddy / deepseek-harness / qoder）+ 2 个 stub 等格式样本（qwen-office / doubao-work——registry 报错指路）。公共层 extract.rs：30min 窗/20 消息切段、24k 截断、凭据脱敏必过滤、at 时间保真、machine=`hostname -s`。三个消费面同键幂等收敛 `(owner, machine, session_id)`：
  - `lingtai import`：存量历史一次性导入（--since/--limit/--dry-run）；
  - serve `ingest_sched`：增量调度（`[ingest]` agents/interval_secs=300/quiet_secs=120；`agents` 空 = 不 spawn；水位复用 dream_state `ingest:<agent>:<path>` 键；事件 `ingest.scan`）；
  - session-end hook：Claude Code 会话结束上报（见下）。
- **离线共享缓存（`lingtai pull`）**：从 serve 拉共享记忆 OKF 文件树落 `shared_cache_dir`（MEMORY.md / profile.md / manifest.toml；原子落盘 + manifest），断网时本地树兜底检索。
- **hooks**（`integrations/claude-code/`）：
  - `session-start.sh`：拉 gen（agents-md，含交接单注入段）注入会话起点（`--machine`/`--agent` 同源上报）；LINGTAI_USER 定 scope。
  - `session-end.sh`：上报 transcripts（SessionEnd → capture）。
  - `precompact.sh`：明文 stdout 输出压缩前上下文提示（**Claude Code PreCompact 契约**：不支持 additionalContext；`{` 开头输出会被 JSON 解析无回退——故恒明文）；自截断 120 行 / 9500 字符（10k 限制内）。
  - `settings.example.json`：mcpServers.lingtai（`lingtai local`）+ 三 hook 模板；`CLAUDE-memory.md`：记忆使用规范（会话启动检索序 type=user+semantic 先行）。

## 13. 检索质量评测（`lingtai eval`）

- 自起**临时 serve**（tempdir + 随机端口 + 子进程，退出全清）跑确定性数据集 `synth-zh-100`（seed 固定）：词法簇（共享关键词）+ 改写簇（同义表述、词法零重叠），跨 scope 播种。指标：recall@k（--k）与 MRR，**分列词法/改写子集**——改写子集差值 = 混合增益；纯 BM25 态改写子集 recall≈0 是框架自检。
- **外部基准（M19）**：`--dataset-file <path>`（与 `--suite` 互斥）加载单 JSON 数据集 `{memories, queries}`——确定性校验（重复 id / 悬空 gold / 空 gold / 坏 JSON 带定位报错）；报告 additive `dataset` 溯源块；scope-prefix sanity 拆信号（外部集探针零命中报 n/a 不误报）。转换脚本 = `cargo run -p lingtai-cli --example convert_bench`（LOCOMO/LongMemEval → loader schema，单测经 `cargo test -p lingtai-cli --examples` 进门）。
- 注入面：`--embedding-url/--embedding-model`、`LINGTAI_EVAL_EXTRA_TOML` 注入任意配置段（A/B 权重/rrf_k/type_weights 的官方途径）、`--json` 机读、`--seed/--adopt`。
- **执行效率（M28）**：①`--data-dir <PATH>` 预热库跨臂复用（目录含 `eval-seed-map.json` 语料指纹；双守卫明确报错；**铁律：多臂每臂 `cp -r` 副本**——检索命中触 `touch_accessed` 回写，共路径互污 recency 底账）②`--warmup-secs <N>` 图边集收敛等待（8 样本轮询 `/api/graph`，连续两间隔三读数持平 = converged；配 `[llm.chat]` 让 link pass 产边后才有意义）③播种/异质化并发 8，**打分保持串行**——recency 回写时序是跨臂可比性前提。LLM 臂提速另见 `[llm.chat] enable_thinking`。
- **QA-judge（M29）**：`--qa-judge` 在检索打分之上加 LLM-as-judge 读数（业界 Mem0/Zep QA 口径）——每查询检索 top-5 命中作上下文 → chat 生成简答 → judge 严格 0/1（非法输出按 0 计 + `judge_parse_fail` 计数不剔分母）→ 报告 additive `qa_judge{score,n,judge_parse_fail,judge_model}` 块（旗标关 = 键不出现）。QA 链嵌在逐查询循环内串行执行；两类查询不进 QA 分母——HTTP 400 语法类 skip 与缺 answer。数据集 queries 可带 `answer`（参考答案）；chat 配置与 serve 同源（eval 进程内解析 `LINGTAI_EVAL_EXTRA_TOML` 的 `[llm.chat]` 段）。**同模型局限**：生成器与 judge 共用同一端点（自评偏差已知，`judge_model` 键留溯源）。
- opt-in 细化旗标（均仅 `--qa-judge` 开时生效，缺省关 = 零漂移）：`--qa-context-date`（M33 生成上下文日期前缀——日期源 = 命中 sources 首个 `lt:t:` 指针回溯 transcript at，无指针不猜日期）、`--qa-bootstrap-context`（M36 QA 上下文分层前置——主检索后追加 type=user/semantic 两路 top-3 模拟会话启动分层读取；检索打分不受影响）、`--qa-per-query`（M38 报告加 per_query 数组——需与 --qa-judge 同给）。
- 这是 M12 校准与后续调参的实证基座（全量实测表在 README「检索质量评测」节）。

## 14. 存储与运维

- **备份**：`[backup] strategy="snapshot" interval_secs=300 keep=24`——SQLite 文件快照滚动保留；PG 走 `pg_dump -Fc`（密码经 **PGPASSWORD env** 不进 argv；pg_dump 路径可经 PG_DUMP_BIN 覆盖；缺失启动 warn）。**pg_search 形态灾备**：dump 产物内嵌 bm25 索引 DDL 与扩展项——恢复目标库必须具备 pg_search ≥ 0.25 + `shared_preload_libraries='pg_search'`（否则 restore 建索引处硬失败，正确拦下"恢复到跑不了 BM25 的库"）；paradedb 镜像全新库 restore 的 `schema "paradedb" already exists` 为已知良性 ignore。恢复链路有验收冒烟（accept-m3 段 B：dump → 全新库 restore → connect → bm25 命中）。
- **PG 三件套部署**：三形态——paradedb 官方镜像（自带 pg_search+pgvector+preload）/ 既有 PG 装 deb/rpm/pkg（PG15+，`shared_preload_libraries='pg_search'` 必需）/ 托管 PG 无法 preload → `bm25_backend="tantivy"` 逃生舱。connect 教义：`CREATE EXTENSION IF NOT EXISTS pg_search` + extversion ≥ 0.25 代际门（R-M16-6）+ v9 索引自愈。详见 README「PostgreSQL 团队部署」节。
- **图引擎适配层**：`GraphBackend` 独立 trait（`graph_neighborhood` / `sync_edges` / `rebuild_graph` 三法）三实现——**RelationalGraph**（递归 CTE，双后端通用，缺省零漂移）、**AgeGraph**（Apache AGE openCypher，PG 同库同事务强一致镜像；openCypher 无参数绑定——字符串值经 `cypher_escape` 转义拼接，seed id 走白名单）、**Neo4jGraph**（neo4rs bolt 原生 `$param` 绑定——注入结构性闭死；跨服务**最终一致**：边写经 `EdgeMirrorHook` 追写镜像，失败 warn + 计数不回滚，启动 rebuild 全量收敛；hops 钳 1..=2 白名单两条字面语句分派）。**memory_edges 表恒为事实源**：图引擎只作查询面镜像，节点元数据实时自 memories 表装配；检索融合路径零触碰。**图/存储后端解耦**：权威键 `[storage.graph] graph_backend`（未设回落 `[storage.postgres] graph_backend`），`"neo4j"` 与存储正交（sqlite/PG + Neo4j 均合法；sqlite+age 启动拒绝——同库同事务前提），`[storage.graph.neo4j] {uri,user,password}` 三键必填。三实现同数据同查询集合一致由真容器用例锁定。
- **PG 单写者守卫**：PG 形态 connect 成功 = 已取 session advisory lock（专用守卫连接长持）；同库第二实例启动 fail-fast 明确报错——「一库一 serve」由机器级互斥强制（守卫恒占 max_pool 1 条）。**周期探活**：serve 启动 spawn 周期任务（缺省 30s，`guard_probe_secs` 可配，0 = 关闭）经守卫连接自检 `pg_locks` 锁持有（既探活又验锁在，探针 10s 超时封顶），失联/失锁/超时 → `error!` + `exit(1)` fail-closed（宁可停服不可双写）；成功静默零日志。部署注记：勿对 lingtai 角色开 `idle_session_timeout`（静默掐守卫 = split-brain 窗口）。SQLite 形态零触碰（tantivy 文件锁）。
- **DSN 安全**：日志/错误链全程 `redact_dsn`；`strip_dsn_password` 用于展示。
- **doctor**：探测 serve 健康（连通/索引/鉴权三态行；黑洞地址 5s 超时判 FAIL 不挂起）。
- **export**：Markdown 逃生舱（按 scope/status 导出记忆层；`--with-transcripts` opt-in 追加 T0 原文——`--transcript-max-chars` 缺省 24000 沿 dream 24k 口径、0 不截断，截断行标 `truncated`/`chars_total` 不静默；本地直读 = 文件系统权限即授权）。UI 侧 `/ui/export` 页 + `/ui/export/download` 单文件下载（逐条口径与 CLI 同源复用）。
- **cleanup-tmp.sh**：残留清理（dry-run 缺省；`--yes <path>` + `--count N` 锁 + 24h 年龄保护）。
- **测试环境**（开发机，2026-11-24 起**单容器三库矩阵** + Neo4j）：colima dev profile 上 `lingtai-pg17-all` @127.0.0.1:15436 一个 PG17 三合一实例（age 1.7.0 + pg_search 0.27.0 + vector 0.8.7，compose 定义 `environments/pg17-all/`）以 database 隔离承载三路 PG 测试矩阵（`lingtai_test` pg_search 主路径 / `lingtai_tantivy` 逃生舱夹具 / `lingtai_age` AGE 图）+ 实例级引导（`lingtai_ro` 仅 CONNECT 角色 / `lingtai_noext` / `lingtai_test_restore` 库，容器重建后重做）+ Neo4j 容器 @17687 + `LINGTAI_ACCEPT_PG_DSN`（验收，指向 15436）；PATH 前置 `/opt/homebrew/opt/libpq/bin`；机器级步骤在项目记忆 lingtai-pg-test-env。此前 15432/15433/15434 三容器布局已退役。

## 15. 安全面

### 15.1 redact 模式库（redact.rs，16+ 模式）

连接串（postgres/mysql/redis 等 user:pass@）、api_key 赋值族（含 password=）、Bearer、JWT（eyJ...）、`sk-`、`AIza[0-9A-Za-z_-]{35}`、`AKIA...`、`gh*`/`glpat`、`xox[abprse]`（Slack）、**无 scheme 凭据对** `user:pass@host`、**截断 PEM 块**（BEGIN 无 END；行长守卫 {1,4096}）。命中替换 `[REDACTED:<kind>]` 并计数。

**已知漏检面（README 声明）**：泛化赋值键、低熵 token、拆分变形、IPv6 userinfo；保守误吃面：`mailto:`、Windows 路径 `C:\Users\foo@bar.com`。静态正则的边界如实文档化，不做虚假承诺。

### 15.2 其它

- 密钥不进日志/argv（pg_dump、DSN 见 §14）；LLM api_key 仅进客户端构造。
- L0/dream 的 LLM 输入侧 redact 是底账链路的唯一防线（L0 元数据 machine/session_id/agent 不滤——与 dream 同口径，非凭据类）。
- UI html_escape 全覆盖；SQL 全程参数化绑定（含时间过滤边界归一串）。
- transcripts 原文未脱敏，租户隔离（owner 门 + 交接单窄放行不变式 owner==from_user）是其安全边界。

## 16. 配置参考（全部节/键/缺省；example 冻结=零生效键只注释）

| 节.键 | 缺省 | 说明 |
|---|---|---|
| `server.bind` | `0.0.0.0:8420` | 监听 |
| `server.auth_token` | 无 | bootstrap 超管（可选；users 表多用户的管理通道） |
| `[auth]`（任意形态，含空段） | — | **已移除（M15）**：出现即启动报错附迁移指引；账号走 users 表 |
| `storage.data_dir` | `./data` | SQLite 目录/索引/快照 |
| `storage.backend` | `sqlite` | `postgres` 时须 `[storage.postgres] dsn`（缺失/连不上启动报错**不回退**）+ `max_pool=8` |
| `storage.postgres.bm25_backend` | `pg_search` | BM25 通道：`pg_search`（内置，需 ≥ 0.25 + preload）/ `tantivy`（逃生舱）；未知值启动报错 |
| `storage.postgres.graph_backend` | `relational` | 图谱查询面引擎（**回落键**）：`relational` / `age`（PG 专用，需 `CREATE EXTENSION age`）/ `neo4j`（参数在 `[storage.graph.neo4j]`） |
| `storage.postgres.guard_probe_secs` | 30 | 守卫连接 split-brain 探活周期秒；失联/失锁/超时 → fail-closed 退出；**0=关**。见 §14 |
| `storage.graph.graph_backend` | 无（回落 postgres 键） | **权威键**（两键同设以本键为准）；`neo4j` 与存储后端正交（sqlite/PG + Neo4j 合法，sqlite+age 启动拒绝） |
| `storage.graph.neo4j.uri/user/password` | 无 | `graph_backend = "neo4j"` 时三键必填（缺任一启动指名报错） |
| `backup.strategy/interval_secs/keep` | `snapshot/300/24` | 快照滚动 |
| `llm.chat.base_url/model/api_key` | 无=能力关 | OpenAI 兼容；eval `--qa-judge` 同源消费 |
| `llm.chat.enable_thinking` | 不发送 | 思考模式开关透传——关思考实测大幅提速；缺省请求体零漂移 |
| `llm.embedding.base_url/model/api_key/dims` | 无=纯 BM25 | dims 缺省 1024 |
| `llm.reranker.base_url/api_key/format/model` | 无=不精排 | 双形态：`format` 缺省 `"tei"` / `"cohere"`；`model` 仅 cohere 形态透传；未知 format 启动明确报错 |
| `dream.schedule_secs` | 3600 | 调度间隔 |
| `dream.default_user` | `default` | owner=="default" 的 dream 落库映射用户（encode 落点/audit 反解/profile 聚合三处同源映射） |
| `dream.audit_sample` | 20 | 0=关 |
| `dream.upgrade_scan` | 2000 | 0=关（含批准对账） |
| `dream.merge_scan` | 1000 | 0=关 |
| `dream.decay_soft_days` | 90 | ×0.9 地板 0.1；0=关软级 |
| `dream.decay_hard_days` | 180 | 且 conf<0.2 → conflict 提议；两参全 0=整级关 |
| `dream.redact` | true | LLM 管道双重过滤开关 |
| `dream.audit_on_write` | true | M43 on-write 矛盾钩子开关 |
| `dream.profile` | true | 画像级开关 |
| `dream.promote` | true | 晋升级总开关（false=整体短路；缺省零漂移由 ACL 资格门保证） |
| `dream.promote_scan` | 500 | 每轮候选上限（无水位近窗；0=关） |
| `dream.promote_confidence_floor` | 0.7 | L1 低置信人审阈 |
| `dream.generalize_confidence_floor` | 0.8 | L2 泛化人审阈（比 L1 严） |
| `dream.promote_dedup_sim` | 0.6 | 目标库前置查重下限（L1/L2 共用） |
| `dream.entity_graph.enabled` | **false** | M47 实体图谱总开关（成本闸门；false=整体 skip 不消费水位，重新启用从水位续扫） |
| `dream.entity_graph.hops` | 1 | 实体邻接遍历跳数上限（查询面参数；钳 1..=2 防深链爆炸） |
| `dream.link.top_n` | 8 | 链接级 knn 候选邻居数；0=关该级 |
| `dream.link.sim_floor` | 0.35 | 链接级候选余弦下限 |
| `governance.require_approval` | `[]`=直通 | scope 前缀门禁列表 |
| `gen.l0` | true | L0 端点开关（false→404） |
| `gen.l0_sessions` | 8 | 输入窗口 |
| `gen.l0_lines` | 15 | 产出行数上限 |
| `ingest.agents` | `[]` | 启用的 adapter 名（空 = 不 spawn 采集调度） |
| `ingest.interval_secs` | 300 | 扫描间隔（钳 ≥1） |
| `ingest.quiet_secs` | 120 | 会话静默判定（mtime 距今超过才算写完） |
| `search.recency_weight` | 0.1 | w_r |
| `search.confidence_weight` | 0.0 | w_c（实测有害因子） |
| `search.recency_tau_days` | 30 | τ |
| `search.rrf_k` | 60 | RRF 常数（0 钳 1） |
| `search.query_rewrite` | false | BM25 路查询改写（双重闸：需 `[llm.chat]`；失败回落原查询） |
| `search.graph_weight` | 0.0 | 检索图路开关——**值仅开关语义：>0 即开，不缩放贡献**；0=整体短路零漂移 |
| `search.edge_weight_floor` | 0.0 | 图路边级门槛——0=不过滤、>0 首道淘汰 weight<floor 的边；**>1 合法=图路等价全关** |
| `search.rerank_top` | 20 | 精排窗口（0 钳 1） |
| `search.bm25_road_weight` | 1.0 | RRF BM25 路权重（0=该路零贡献；负值钳 0；NaN 报错；inf 合法） |
| `search.vec_road_weight` | 1.0 | RRF 向量路权重（图路第三路恒不加权） |
| `search.rerank_context` | `plain` | 精排文本上下文：`plain` / `meta`（追加日期+tags）；未知值解析即报错 |
| `search.query_rewrite_roads` | `bm25` | 查询改写喂哪几路：`bm25` / `both` |
| `search.hybrid_recall` | 30 | 两路召回条数（0 钳 1；over-fetch 窗受 CAP 200 钳制） |
| `search.mmr_lambda` | 0.0 | MMR 多样性重排 λ：>0 时对精排/加权窗做 MMR 选择出 limit 条；缺省关（R-M45-3） |
| `search.type_weights.<type>` | 无子表=全 1 | M36 type 路由权重：五 type 显式键，混合排序段逐行乘 w_type；0 = 不合法（解析拒） |

服务端缺省 sqlite；**团队部署模板 `config.server.example.toml`**（PG 三件套前提：服务端装 pgvector + 缺省模式下 pg_search（≥ 0.25 + `shared_preload_libraries`，三形态部署见 §14/README），缺失启动报错；部署机 PATH 有 pg_dump，缺失 warn）。

## 17. 冻结契约与兼容铁则（动任何东西前必读）

1. **`scripts/accept-m1.sh` 永冻结**（用户契约）；accept-m2..m9 与 **accept-m30 起新增的各验收脚本** **房冻**——修改须控制器显式授权并记 SDD 账本（修订处在脚本内注释标记 R-XX-N；R-M10-5 先例唯一例外）。**R-SCRPT-1（2026-11-25 用户裁定「测试脚本合并去重精简」）**：accept-m1（永冻结身份保留）与 m2/m5/m7/m8/m9 归档至 `scripts/archive/`（内容零改动，仅 cd 基准上移一级保持可跑；早期面已被 cargo e2e 大半覆盖）；m3/m30/m31/m32/m44/m46 保留在 `scripts/` 并库化去重——公共骨架函数上收 `scripts/lib.sh`（**lib.sh 自身房冻**：被全部保留面 source，修改视同修改所有验收脚本）。历史修订要点（详见脚本内注释与 spec）：m9 三角色账号供给随 M15 账号入库改 bootstrap+建号（三角色行为断言原样保留）；m3 段 B 的 PG 目标切 pg_search 主路径 + 追加灾备冒烟 + 跨后端断言标注集合级；m2/m5/m7 政策性断言随 M30 自动批准政策修订（m5 段 2/3 改自动批准 + 等价即并，断言强度不降反增）；m2 「不进 /review 待审段」断言随观测段收窄为待审段切片。
2. **`config.example.toml` 零生效键**：只许注释（`example_config_effective_keys_frozen` 测试锁定）；sed 目标串 `8420` / `./data` / `interval_secs = 300` 不可触碰。
3. **MCP wire 稳定**：工具签名/参数形状不变（新能力走 REST-only 可选参数——explain、since/until 先例——或 scope 值内语法）。已授权扩展面：M31 新增第五件 `mem_source(id)` 与 `mem_get` 的 additive `sources_readable` 键（spec §A4-3，非破例是明示授权）；M47 `mem_search` 返回包络对象化 `{hits, graph_hits?}`（R-M47-6 记档破例——工具名/参数名/hits 条目形状不动，数组顶层无法 additive 挂键，旧索引式消费者按 `.hits` 适配，公告归 M47 文档面）。
4. **M1 行为契约**（accept-m1 锁定）：工具语义、save 返回 ULID（stdout 末行）、审核缺省等。
5. **兼容铁则**：单 token / 无鉴权 + 缺省配置 = 既有行为**零漂移**（全部既有测试 + 验收脚本不改照绿是每批门槛）。
6. `/api/stats` dream 段恒五键（accept-m7 冻结断言）。

## 18. 测试与验收体系

- **全量口径（2026-11-24 实跑）**：1085 个测试通过 / 41 suites（cargo test --workspace --all-targets；含 PG 真库参数化等价）。标准入口 `scripts/test-all.sh` 四段：① workspace 测试（`--all-targets`——plain `cargo test` 不执行 example 单测，M19 教训）② `-p lingtai-cli --examples` 独立段 ③ clippy -D warnings ④ fmt --check；日志 tee `target/test-all.log`，尾行 `== test-all EXIT rc=N ==` 完成标记；fail-fast 带段名。关键性质：双后端逐测试等价、恒等式锁定（explain/recall）、行为级断言（wiremock 请求体/计数、库行级、版本链行数、逐字节输出比对）。
- **测试容器矩阵（2026-11-24 起单容器三库，§14 有全景）**：`lingtai-pg17-all` @15436 三路 database——`LINGTAI_TEST_PG_DSN`→lingtai_tantivy（逃生舱夹具）/ `LINGTAI_TEST_PGSEARCH_DSN`→lingtai_test（pg_search 主路径）/ `LINGTAI_TEST_AGE_DSN`→lingtai_age（AGE 图）+ Neo4j `LINGTAI_TEST_NEO4J_URI` @17687 承载三图实现等价矩阵。容器未起时 PG/图用例**静默降级** skip（测试数不变——全绿 ≠ 双后端真跑了，跑前 `docker --context colima-dev ps` 确认）。M15 起 serve 多用户夹具全部走 DB 建号（生产同链路）。lingtai-cli watch daemon deadline 两例为负载敏感用例（高压偶发超时台账在案）。
- **验收脚本 12 个**（端到端锁行为；房冻规约见 §17；R-SCRPT-1 后布局：早期 6 个在 `scripts/archive/`，活跃 6 个 + 公共骨架在 `scripts/`）：**活跃面**——accept-m3（双后端存储抽象，挂 `LINGTAI_ACCEPT_PG_DSN` 指向 15436，段 B 含灾备冒烟）+ accept-m30（四管道自动批准 + audit 三分支 + /review 观测面全链）+ accept-m31（T0 原文回溯全链——REST 双语义 + MCP mem_source + 多用户 owner 门）+ accept-m32（组织批——encode 项目打标 + 团队画像 + gen 项目分组）+ accept-m44（晋升级 L1/L2 全链——授权面/三臂/泛化/events 白盒/MCP 三前缀冒烟/gen 项目节）+ accept-m46（交接单全链——跨用户状态机/越权对照/同人两例与 gen 注入路由/零漂移对照），公共骨架 `scripts/lib.sh`（free_port/fixed_or_free/wait_http/wait_for/hash16/urlencode/fetch/pass/fail；超时次数经 `WAIT_HTTP_TRIES`/`WAIT_FOR_TRIES` 调，调用点零改动）；**归档面**——accept-m1（M1 基线契约，永冻结身份保留）与 m2/m5/m7/m8/m9（早期里程碑面，功能已被 test-all 的 cargo e2e 大半覆盖，内容零改动）。另有 cleanup-tmp.sh（残留清理）与 devlog-bootstrap.sh（自举链）。
- **SDD 流程**（superpowers:subagent-driven-development）：每任务实现者→审查者→修复回合（≤5）→整分支终审；裁决链（R-XX-N）全部记 `.superpowers/sdd/<plan>/progress.md`——本文档任何条目的"为什么"都在那里。
- 流程备忘：全量测试跨进程共享 PG 测试库会互 truncate 制造假失败——全量应排队执行。

## 19. 部署形态与手动验收清单

**形态 A 单机**：`lingtai serve`（sqlite）+ Claude Code hooks 指本机；`lingtai local` 8421 网关可选。
**形态 B 团队**：服务器 PG 三件套（事实表 + pgvector + pg_search——paradedb 镜像 / deb+rpm+pkg + preload / 托管 PG 走 tantivy 逃生舱，见 §14），`config.server.example.toml` 模板；成员配 `~/.lingtai/config.toml`（server_url+token）+ watch 同步；管理员用 UI 审核/ACL。同一 PG 库只跑一个 serve 实例（session advisory lock 启动强制，第二实例明确报错退出——见 §14 单写者守卫）。

**待人工验收**（需真实环境，README 有完整清单）：双机 watch 同步；Claude Code 全链路（SessionEnd→transcripts→dream→review→gen + PreCompact 三项）；真实 PG 服务器部署（含 pg_search 三形态之一 + pg_dump 备份恢复演练——恢复目标库须具备 pg_search + preload）；多用户三角色走查；内网 vLLM/Embedding/Reranker 实探（reranker 形状探测定 `format` 取值——tei/cohere 双形态在管，其余形状仍不进管线）；图引擎部署实探（AGE 扩展安装 + `graph_backend="age"`，或独立 Neo4j 实例 + `[storage.graph] graph_backend="neo4j"`——三实现同查询面）；LOCOMO/LongMemEval 真基线实跑（转换命令链见 README）；多 Agent 采集实机矩阵（fixture 落地的 adapter 待真机验证——见 §12）。

## 20. 已知边界与远期路线

**已知边界**（均有测试或文档锁定，改动需过对应门槛）：

- over-fetch 截断语义（§6.1——极端同分挤占下界内项仍可能被截）；redact 漏检面（§15.1）；L0 owner 口径与"未经审核"定位（§9）；亚 µs 时间滑窗（§6.3）；reranker 其余形状端点不进管线（tei/cohere 双形态在管）。
- transcripts 租户隔离固有边界——**default_user 撞名**（配置为具名 owner 同名值时同落 `personal:alice`，audit 反解恒取 default、画像单键后写覆盖——版本链留痕可回滚）与 **/mcp 共享 default 租户**（直挂面无逐请求身份，采集恒落 default，其 rewrite 联动跨库全量命中——直挂面仅超管故撞键面窄）。
- pg_search 形态：TopK 两列 (score,id) 下推 0.27.0 不支持（tiebreak 在 Rust 侧）；pdb.jieba 把空格作 token（查询侧必须预分词数组，已内化）；paradedb 每表单 bm25 索引（加列须 DROP+CREATE）；extversion ≥ 0.25 代际门；并发首连迁移/自愈 CREATE INDEX 竞态 fail-closed 可重试（根除留 pg_advisory_lock 候选）；跨后端 BM25 分数/排序不逐位可比（集合级口径——tantivy title×2 boost / pdb.jieba 子词召回面 / snippet 无高亮三项差异，README「跨后端已知差异」节）。
- 记忆图谱（M21/M23/M24 面）：边 `weight` 按 weight 缩放贡献仍无 eval 证据（门式消费已闭合，缩放递延矩阵实跑）；类型化边（`kind` 列）递延；link pass 无向量屏障期已处理行每轮重扫（运维：先 embed backfill）；图路真基线 eval 矩阵实跑挂人工待办；检索融合路不做结果注入的边界保持（显式图查询走 `/api/graph` 独立面）。
- 实体图谱（M47 面）：实体合并起步精确匹配（规范化名），别名/模糊合并递延（`entity_aliases` 表 additive 远期——质量读数后再议）；查询侧实体识别起步用关键词/规范化名子串匹配（LLM 抽查询实体递延）；实体图不进检索排序（graph_hits 是独立上下文块——形态纪律）；AGE/Neo4j 镜像递延（起步 SQLite/PG 邻接表为事实源）；验收门：人审实体准确率 ≥80% 起步。
- 交接单（M46 面）：通知被动性——接收方不开会话不知有单（主动推送是独立子系统）；跨库/跨服务器交接不适用（库内实体）；co-from / 多接收人不做（一对多 = 多张单）；原文未脱敏责任边界 = 交接双方信任 + from 对所交接内容负全责。

**远期候选**：多模态记忆；skill/resource 统一上下文包；MCP 会话层每工具身份；stats UI 下钻；gen --all-scopes；迁移外套 pg_advisory_lock 根除并发首连竞态；更强嵌入模型选型（A 组实证缺失 gold 双路 top-100 都进不了——嵌入模型召回极限是 r@20 天花板本质路径）；交接单主动推送（webhook/IM）；实体别名/模糊合并与图引擎镜像（读数后议）；typed `kind` 记忆边。

---

*维护约定：本文档随里程碑滚动更新（每个 M 完成时同步对应架构面）；与 spec/README 冲突时以 spec 权威条款为准。「为什么」的逐项裁决（R-XX-N）在 `.superpowers/sdd/<plan>/progress.md`，逐里程碑修订账在 spec §12.1–12.43。*
