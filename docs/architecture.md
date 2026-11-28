# LingTai Architecture Overview

English | [简体中文](architecture.zh-CN.md)

> **About this document**: The architecture panorama of LingTai — data model, scope and authentication, retrieval subsystem, Dream offline pipeline, write governance, security posture, and known boundaries. Implementation status matches the current code (state as of 2026-11-27). For the API surface see `docs/api.md`; for deployment and storage operations see `docs/deployment.md`; the authoritative clauses of the frozen contracts (stats five keys / MCP wire / zero-drift rule) live in `docs/frozen-contracts.md`; process output records (historical specs) live in `docs/specs/`. Per-item "why" rulings are recorded in `.superpowers/sdd/<plan>/progress.md`.
>
> **Quick numbers**: 6 crates + 1 integration directory; 19 core tables (including the edge table, the three entity-graph tables, the two membership/tier tables, the multi-token table, and the conflicts adjudication table; vector storage and the PG-side bm25 index sit outside the core tables; migrations v1..v22); REST 58 route entries (70 method handlers) + 29 UI routes + MCP 8 tools; CLI 19 top-level subcommands (`config` carries 3 subcommands of its own); dream ten passes (9 pass functions + the encode built-in on-write audit hook); graph-engine adapter with 3 implementations (Relational / AGE / Neo4j).

---

## 1. Project Positioning and Design Principles

LingTai is a **self-hosted (intranet-first) Agent memory hub**: an individual shares context/memory/experience across machines and across Agents; a team shares by scope internally. Agents read and write over MCP; humans review and govern via the Web UI (zero JS) and REST; all LLM calls go to **self-deployed** endpoints (vLLM / OpenAI-compatible chat, Embedding, and TEI-shaped Reranker are each configured independently), with zero external SaaS dependencies.

Design principles (derived from early pain points, established at kickoff):

1. **Auditable ledger** — every memory lands in the store traceably, the version chain supports rollback, and every action enters the events audit stream.
2. **Human quality control narrowed to DELETE-class** (the auto-approval policy) — REST save / MCP `mem_add` always land pending; dream pipeline outputs are auto-approved straight to active (safety net = rollback-able version chain + replayable events, see §7); the upsert-by-source new-source branch remains the only other write surface landing active directly (gated by require_approval, see §8).
3. **Escape hatch** — Markdown export + plain single-file SQLite; at any moment the data does not belong to the system.
4. **Degradation rule** — LLM unconfigured = capability off, never an error; retrieval degrades to pure BM25 in the vectorless state; when the endpoint is unavailable, L0 summarization drops that segment while gen still emits the rest.
5. **Dual-backend equivalence** — one set of behavioral semantics, test-by-test equivalent on SQLite and PostgreSQL (retrieval, filtering, and migration included).

## 2. Overall Architecture

### 2.1 Workspace Topology

```
lingtai/
├── crates/
│   ├── lingtai-core     # 存储抽象 + 领域内核（无 axum 依赖面）
│   │   ├── backend.rs   #   StoreBackend async trait（23+ 方法）+ TimeRange/ScopeSel/Role 等
│   │   ├── sqlite.rs    #   rusqlite + on_blocking_pool；PRAGMA user_version 迁移账（v1..v22）
│   │   ├── pg.rs        #   sqlx（无宏）；schema_migrations 迁移账；pgvector HNSW
│   │   │                #   + pg_search BM25（pdb.jieba/预分词数组查询/TopK 下推
│   │   │                #   + Rust tiebreak；tantivy 逃生舱同文件分叉）
│   │   │                #   + session advisory lock 单写者守卫 + 周期探活
│   │   ├── graph.rs     #   GraphBackend 适配层：三法 × 三实现 Relational（递归 CTE）/
│   │   │                #   Age（openCypher，cypher_escape 转义）/ Neo4j（bolt 原生
│   │   │                #   参数绑定 + EdgeMirrorHook 最终一致镜像）
│   │   ├── lib.rs       #   Lingtai 门面：hybrid_search/BM25 分路/加权/explain/
│   │   │                #   行级过滤谓词 + 实体图谱查询面（graph_hits）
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
│   ├── lingtai-ingest   # 多 Agent 会话采集适配层：adapters/ 11 家 registry（M74 增 docs 文档形态）
│   │                    #   （claude-code/codex/gemini-cli/opencode/pi/cursor/
│   │                    #   trae/workbuddy/deepseek-harness/qoder/docs）+ extract.rs
│   │                    #   公共层（切段/24k 截断/凭据脱敏/at 保真）+ vision.rs
│   │                    #   （M82 docs 内嵌图片 VLM 描述：占位行替换沿 M70 先例，
│   │                    #   原图 sha256 缓存/1568 缩放 + JPEG q85/全链 fail-open）
│   ├── lingtai-dream    # L2 离线提炼十 pass：encode（内挂 audit_write on-write
│   │                    #   钩子）/audit/upgrade/merge/profile/decay/link/entity/
│   │                    #   promote（enc:o:/ug:/nm:/mj:/pf:o:/lk:o:/ent:o:/pv:/gv:/
│   │                    #   lt:e:/lt:profile:/lt:promote:/lt:generalize: 指针与水位键）
│   ├── lingtai-mcp      # MCP 双传输：DirectBackend(stdio) / RestBackend(http)
│   │                    #   工具八件套 mem_search/mem_get/mem_add/mem_capture/
│   │                    #   mem_source/mem_edit/mem_deprecate/mem_feedback
│   │                    #   （mem_edit/mem_deprecate 过门禁提案；mem_feedback 反馈信号）
│   │                    #   + 工具层身份钳制（M76：MemIdentity/resolve_scope/行级门）
│   ├── lingtai-serve    # axum：REST + /mcp streamable-http + 零 JS UI + auth +
│   │                    #   备份调度 + dream_sched（十 pass；M82 判别/生成双客户端
│   │                    #   路由 [llm.chat_small]）/ ingest_sched（增量采集；M82
│   │                    #   [llm.vision] → docs 图片描述，缓存 <data_dir>/imgcache）
│   │                    #   + governance + l0；集群角色分派：role=api 无状态副本
│   │                    #   ×N + worker 调度器持有者（守卫降位「一库一调度器
│   │                    #   持有者」，api 不持锁可与持锁 worker 并存）
│   └── lingtai-cli      # lingtai 二进制（19 顶层子命令 + config 3 子命令）
├── integrations/claude-code/   # hooks：session-start / session-end / precompact
│                               #   + settings.example.json + CLAUDE-memory.md
├── environments/pg17-all/      # 测试容器 compose（PG17 三合一 age+pg_search+vector）
├── scripts/                    # test-all.sh 标准入口 + accept-m3.sh（PG serve 验收）
│                               #   + lib.sh 骨架 + devlog-bootstrap.sh；11 验收 + cleanup-tmp 归档 archive/
├── config.example.toml         # 单机示例（冻结：零生效键）
└── config.server.example.toml  # PG 团队部署模板
```

### 2.2 Runtime Modes and Ports

| Mode | Command | Storage | Description |
|---|---|---|---|
| Standalone serve | `lingtai serve` | default SQLite (`data_dir`) | Full-featured, runs on one machine |
| Team serve | `lingtai serve --config server.toml` | `[storage] backend="postgres"` | The trio: fact tables + pgvector + pg_search BM25; pg_dump backups |
| Local gateway | `lingtai local` | pure REST client | **8421** serves streamable-http MCP (RestBackend, same stdio surface); the local MCP access point for Agent clients; performs no storage |
| Two-machine sync | `lingtai watch` | local SQLite ↔ serve | Scheduled pull+push reconciliation sync |

serve defaults to port **8420**; the local gateway to **8421**. watch's `interval_secs` is client-side configuration.

### 2.3 Technology Choices (Why)

- **rusqlite + sqlite-vec 0.1.9**: zero-config standalone; vec0 virtual tables (MATCH/k syntax, no OR REPLACE, cannot ORDER BY distance, zero vectors must be NULL — all of these limitations are already internalized in the implementation).
- **sqlx + pgvector (pg16, HNSW, `<=>` cosine)**: team scale + SQL push-down filtering (scope/ACL/time all go into WHERE).
- **PG-mode BM25 = pg_search (ParadeDB)**: the memories data and the full-text index share one database (`USING bm25` index + pdb.jieba tokenization, same dictionary lineage as jieba-rs on the tantivy side); queries use Rust-pre-tokenized token arrays + `|||` (OR) to sidestep the whitespace-token trap, TopK push-down + Rust-side (score, id) tiebreak. tantivy is retained for the **sqlite full pipeline** (zero behavior change) and the **PG tantivy escape hatch** (`bm25_backend="tantivy"`, for managed PG that cannot preload); "BM25 always tantivy" is retired in PG mode (retained in SQLite mode). The query-side tantivy **whitespace chunking** semantics stay as-is (dodging QueryParser phrase semantics — whole natural-language sentences would zero-hit).
- **axum + zero-JS UI**: the review pages need no frontend build chain; html_escape covers everything.
- **Graph-engine adapter**: the `GraphBackend` trait has three implementations — default Relational (recursive CTE, zero dependencies on both backends), Apache AGE (same-database, same-transaction strongly-consistent mirror on PG), Neo4j (neo4rs bolt native parameter binding, cross-service eventually-consistent mirror); the memory_edges table is always the source of truth, graph engines only mirror the query/display surface — the retrieval fusion path is untouched (switching graph engines does not change retrieval behavior). See docs/deployment.md for details.
- **tokio fully async**; rusqlite isolated via `on_blocking_pool`.

## 3. Data Model

### 3.1 The Nineteen Core Tables (SQLite DDL authoritative form; PG mirrors the shape)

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
  -- 触发旧 source 记忆软失效联动（置 conflict 不删除，行为细节见 §8.1 capture 行；
  -- 具名 owner 只失效本人库，default 共享租户保持全量命中）
  -- owner 列即 L0 摘要的过滤维度（§9：本人最近 N 会话）
  -- 读面（M53）：GET /api/transcripts 列表/检索——owner 硬门 + 等值×4 +
  -- q 子串 + 时间窗 + 摘要投影（content 不出库），全文经 {id} 端点下钻
);
events (                          -- 审计流（append-only；唯一 UPDATE 例外 = M56 purge 的
                                  --   匿名化改写：actor / 白名单 user.* payload.username →
                                  --   human:purged:<sha8(u)>——行不删、append-only 语义保持，
                                  --   见 §5 per-user 生命周期与 §8.3）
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
  --          ea:<owner>:<hash16> 判同否决 memo（M57：待判名集×canonical 集
  --          内容寻址——集不变不重送 LLM）、
  --          nm:/mj: 归并 memo、ug:<簇哈希> 升级否决、pv:/gv: 晋升/泛化否决、
  --          generation:watermark、decay_cursor、
  --          ingest:<agent>:<path> 增量采集水位（ingest_sched 复用）
  --          （audit 无水位——每轮随机独立抽样）
);
gen_cache (                       -- v7：服务端生成物缓存（当前仅 L0）
  cache_key TEXT PRIMARY KEY,     -- 服务端常量派生（键式样见 §9），无用户输入面
  payload TEXT NOT NULL,          -- 已脱敏已钳行的摘要 JSON
  fingerprint TEXT NOT NULL,      -- FNV-1a 64：所选 N 行 (id,content) 哈希 + N
  updated_at TEXT NOT NULL
);
users (                           -- v8：用户账号（M50 v16 起 token 外移 user_tokens）
  username TEXT PRIMARY KEY,      -- 白名单 ^[a-z0-9][a-z0-9_-]{0,31}$（API 写入面收口）
  is_admin BOOLEAN NOT NULL,      -- 全局超管（旁路一切 scope ACL；PATCH /api/users/{u} 可改——最后超管锁死）
  created_at TEXT NOT NULL,
  disabled_at TEXT                -- 软禁用（非空即认证失效；行保留可再启用——禁用用户全部 token 齐失效）
);
user_tokens (                     -- v16：多 token 并存（一台机器一枚，互不踢）
  id INTEGER PRIMARY KEY,         -- sqlite rowid / PG bigserial（单枚吊销的定向键）
  username TEXT NOT NULL REFERENCES users(username),
  token_hash TEXT NOT NULL UNIQUE,-- sha256(token) hex——等值查表即安全查表；明文永不落库（v8 迁入首行 label='migrated'）
  label TEXT NOT NULL,            -- 人读用途面（"login@macbook" / migrated / reset / created；入口钳 128 字符）
  created_at TEXT NOT NULL,
  expires_at TEXT                 -- v17（M54）：到期（RFC3339，NULL = 永久）；认证 JOIN 过滤 null-or-future
  -- idx_user_tokens_username(username)：认证 JOIN 与按用户吊销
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
handoffs (                        -- v13：交接单底账（跨用户会话交接通道，REST 面见 docs/api.md）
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
entity_aliases (                  -- v18（M57）：实体别名表（三级判同的级 2 精确解析面）
  id TEXT PRIMARY KEY,
  canonical_id TEXT NOT NULL REFERENCES entities(id),
  alias TEXT NOT NULL,            -- 存归一形态（写入前 normalize_entity_name——与 canonical 名同口径）
  source TEXT NOT NULL,           -- 写者标记（provenance-on-every-mapping 惯例；v1 唯一写者 dream.entity；
                                  -- confidence 递延——判同保守二值无置信可记，prompt 升级产置信后 additive 补列）
  scope TEXT NOT NULL, created_at TEXT NOT NULL,
  UNIQUE (scope, alias)           -- 同 scope 同归一别名至多一行（跨 scope 同名是不同行——scope 纪律）；
                                  -- 别名与 canonical 名不相交由写入路径校验（撞任何既有 canonical 名 → Invalid——
                                  -- 别名指到两个实体的歧义消不掉），库层不设跨表约束
);
```

Vector storage (outside the core tables): on the SQLite side a `mem_vec` vec0 virtual table (created by migration v5; dims = DEFAULT_DIMS=1024 locked at open, the bge-m3 convention); on the PG side `memory_vectors` (v4) + an HNSW index. The PG side also carries a full-text index (v9, pg_search-specific): `idx_memories_bm25 ON memories USING bm25 ((id::pdb.literal), (title::pdb.jieba), (body::pdb.jieba), type, scope, status, created_at)` — `id::pdb.literal` serves as the tiebreaker and the filter columns are configured in one pass (paradedb allows only one bm25 index per table); tantivy escape-hatch mode skips the DDL but still records version 9 (a mid-flight switch to pg_search is self-healed and rebuilt by connect).

**v20 transcripts tombstone (M83)** — the raw-session layer gains a `purged_at` column (NULL = live; TEXT on SQLite, TIMESTAMPTZ on PG). Retention is **on by default**: `[transcripts] retention_days = 30` (R-M83-1, the user ruling and the industry anchor — Claude Code local `cleanupPeriodDays` 30 / cloud 30 / Codex Chronicle >6h / Copilot 90d-tiered; the distilled layer stays long-lived, only the raw layer is short). Expiry is a tombstone, never a delete: `content` blanked + `purged_at` stamped in one statement, the row and all metadata columns stay — the `lt:t:` row-id pointer consumers (`GET /api/transcripts/{id}`, MCP `mem_source`) answer 200 + `status=purged` instead of a broken 404; second-generation content-addressed pointers degrade through the changed→purged path (also unbroken). Two exemptions keep content: **referenced** (an active memory's `sources` names the row id inside an `lt:t:` pointer — non-active references do not exempt) and **not-yet-encoded** (row id beyond the owner's dream watermark `enc:o:<owner>`, or no watermark — never encoded). The scheduler (retention_sched.rs, scheduler-holding roles) batches ≤500 rows per tick oldest-first, warns the pending count before the first round (legacy-library fate visibility; export is the escape hatch), appends a `transcripts.purged` event per productive round, and excludes tombstones from the dream encode candidate set.

**v21 memory TTL (M85)** — `memories` gains an `expires_at` column (NULL = permanent; TEXT on SQLite, TIMESTAMPTZ on PG). Expiry is **read-side dynamic invisibility**, never a state change: rows past `expires_at` drop out of listings and search by default (`include_expired=true` surfaces them; `GET /api/memories/{id}` still returns the row with the field — TTL means invisible-to-retrieval, not gone). Write faces take an optional absolute RFC3339 key (REST save body / MCP `mem_add` additive key; normalized to UTC on store, invalid → 400). No dream cleanup pass, no status mutation (the industry's distilled-layer-stays-long consensus + the soft-invalidation iron rule: version chain stays rollback-able, events stay auditable; volume governance for the big raw layer already belongs to M83). Filtering lands as SQL pushdown on the list face and a post-fusion retain on the search face (the M10-TA2 row-filter slot; candidate metadata is already loaded there — missing-metadata rows pass through, an availability-side fail-open that keeps the no-TTL-data world byte-identical).

**v22 governance batch (M86)** — two additive moves. `transcripts` gains an `untrusted` flag (`INTEGER NOT NULL DEFAULT 0` on SQLite / boolean on PG): the A6 external-context marker, set by the capture face's optional payload key (a request parameter, not a config key) — the row still lands and reads normally (`lt:t:` provenance unaffected), the dream encode gate excludes it in SQL pushdown (`untrusted = 0`), so untrusted sessions never enter distillation (anti-poisoning: a scraped/pasted external context cannot contaminate the distilled layer). The nineteenth core table `conflicts` (the A3 adjudication queue substrate): `id/owner/kind/left_id/right_id/status/evidence/resolution/resolved_by/resolved_at/created_at` — `kind` a two-source enum (`on_write_suspect` = the encode-embedded audit_write hook's new-entry suspicion / `audit_unverifiable` = the audit pass's unverifiable fallback), `status` three-state (`open` → `resolved`/`dismissed`, one-shot terminal), CHECK enums as the library-level backstop beyond the DAO; `evidence` stores the redacted LLM verdict summary. Pure additive column + table, zero backfill.

### 3.2 Migration Ledger v1..v22

| Version | Content |
|---|---|
| v1 | Four core tables (memories/memory_versions/transcripts/events) |
| v2 | transcripts dedup by (machine, session_id) + unique index (paying down an early ruling debt) |
| v3 | dream_state watermark table |
| v4 | PG memory_vectors + pgvector extension/index |
| v5 | SQLite mem_vec vec0 virtual table |
| v6 | scope_acl |
| v7 | gen_cache |
| v8 | users (accounts into the database) |
| v9 | PG-specific pg_search bm25 index (DDL executed only in pg_search mode; the tantivy escape hatch records the version with an empty set) |
| v10 | transcripts gains the owner column + unique-index generational change to `(owner, machine, session_id)` + an `(owner, at DESC)` index (tenant isolation; the two backends' version numbers re-align from here — SQLite `user_version` 8→10 skips the PG-specific v9) |
| v11 | memory_edges edge table + `idx_edges_dst` (graph-ification; undirected edges in canonical storage order + weight CHECK) |
| v12 | project_team ownership table (project→team mapping; the resolution source for promote L2) |
| v13 | handoffs handoff-note table + inbox/outbox dual indexes (the cross-user session handoff channel) |
| v14 | entities + entity_relations, the two entity-graph tables (directed triples + provenance) |
| v15 | team_members member entity + scope_meta visibility tiers (member subtree inheritance + the GitLab-style ceiling) |
| v16 | user_tokens multi-token table — the users.token_hash single column moves in as the first row (label='migrated') then the column is dropped (SQLite goes through a table rebuild: an inline-UNIQUE column cannot be DROPped); the auth equality lookup becomes user_tokens JOIN users (old tokens upgrade imperceptibly) |
| v17 | user_tokens gains the `expires_at` expiry column (TEXT RFC3339, NULL = permanent — a pure additive ALTER, existing rows untouched, both backends); the auth equality lookup's JOIN adds `(expires_at IS NULL OR expires_at > now)` — an expired token answers 401 the same as an unknown one (M54 SEC-1: TTL is optional per login, no global default) |
| v18 | entity_aliases entity-alias table (M57 Part A) — `UNIQUE(scope, alias)`, alias stored in normalized form, canonical_id foreign-keyed to entities, source writer marker; a pure additive table with zero backfill — the default world holds no alias data and existing query paths are unchanged (zero drift; the three-level same-judgment and the semantics live in §7's entity row) |
| v19 | webhooks event-delivery subscription table (M64) — url/secret (plaintext row: an HMAC shared secret must reach the receiver, masking lives at the management face)/kinds JSON array (empty = all, `prefix.*` wildcard)/enabled/last_delivered_id delivery cursor (create anchors at the then-max event id — new subscriptions start from creation time, no history replay); pure additive, zero backfill |
| v20 | transcripts gains the `purged_at` tombstone column (M83 — semantics in the §3.1 v20 paragraph) |
| v21 | memories gains the `expires_at` TTL column + the `idx_memories_ttl` partial index (M85 — semantics in the §3.1 v21 paragraph) |
| v22 | transcripts gains the `untrusted` flag + the conflicts adjudication table (M86 — semantics in the §3.1 v22 paragraph) |

SQLite uses `PRAGMA user_version`, PG uses the `schema_migrations` table (no macros, hand-written migrations). **Self-healing doctrine**: at connect/open, if the version ledger is ≥N but a table/column/index is missing → info log + idempotent rebuild in a single transaction (data is not recovered): v6/v7/v11/v13/v14/v15 rebuild a probe-missing table together with its indexes in one replayed transaction (an empty v8 users table gets the bootstrap super-admin account rebuilt; an emptied v11 edge table is rebuilt by the link pass rescan; v13 handoff notes are not recovered — lost active notes void the release, and recipients request a new note; lost v15 membership/tier rows are not recovered — re-grant / fall back to the default internal, a lost tier row falling back to internal is a drift toward openness, an acceptable self-heal semantic; a v16 probe-missing user_tokens table — or a residual users.token_hash column — replays the v16 step to converge the shape, tokens themselves are not recovered: affected users log in again / get a token re-issued, same family as the v8 empty-table rebuild); a v17→v18 library upgrades in place imperceptibly, and a probe-missing v18 entity_aliases table self-heals by replaying the CREATE (single idempotent statement, both backends — the alias mappings themselves are not recovered: the entity watermark is already past, so rows re-accumulate only from newly extracted memories); in v9 pg_search mode, a missing `idx_memories_bm25` is verified and rebuilt (hard dependency of the BM25 channel; the tantivy escape hatch is not probed); the v10 column probe replays in a single transaction whenever the owner column is missing or either index is missing (ALTER only when the column is missing, indexes always run — guarding against a "half-healed" state). Forward guard: user_version > SCHEMA_VERSION refuses to open.

### 3.3 Memory State Machine and Lifecycle

```
            ┌────────── human 批准（/review 或 POST status）──────────┐
新建写入 ──> pending ────────────────────────────────────────────────> active <── dream 管道直批（自动批准：
              ^  ^                                                   │        encode/upgrade/profile 产新条 + audit 分支① correction）
              │  │                                                   ├─ audit ④ unverifiable ──> conflict（兜底人审）
              │  │ require_approval 命中的直通写入                   ├─ decay 硬提议（180d 且 conf<0.2）──> conflict
              │  └──（未命中门 = 唯一其余直落 active 写入面）         ├─ merge 等价即并（早入者）/ audit ①②（contradictory）/ upgrade 同轮对账归档原件（`upgraded to <sem_id>`）──> archived
              └───────────────────── 版本链 rollback 可回任意快照 ──┘ └─ 人工归档 ──> archived
```

- **Effectiveness semantics for machine writes**: REST save / MCP `mem_add` always land pending; dream pipeline outputs are auto-approved straight to active (rollback-able version chain + replayable `memories.approved` events as the safety net); the upsert-by-source new-source branch remains the only other write surface landing active directly (gated by the §8 require_approval gate; lands directly when the gate does not match).
- Every edit (PATCH), status flip (status), and rollback (rollback) appends a memory_versions snapshot; actor records the identity (`human:<user>` / `dream` / `sync:<machine>`).
- user/feedback types never enter decay (the stability guarantee for profile raw material).
- **As-of reads (M57)**: the additive REST parameter `GET /api/memories/{id}?at=<RFC3339, timezone mandatory>` rebuilds **the row's form at time T** from the chain — the first snapshot with `at > T` fetched directly (no replay; the snapshot-N "state before the N-th change" invariant survives rollback, so as-of crosses rollbacks correctly); the response carries the additive keys `as_of` (normalized T echoed) / `as_of_version` (the hit snapshot's version_no, JSON null for the current row); a quiet read that does not touch last_accessed_at; without `at`, byte-for-byte the current GET. Full parameter/error semantics and the known boundaries (the decay confidence blind spot / last_accessed_at exclusion / clock-rollback ordering) in [docs/api.md](api.md) §1.
- **Graphiti semantic alignment (honest)**: against Zep/Graphiti's bi-temporal model, LingTai's as-of answers **"what did this memory look like at T"** on a single **system-time** axis ordered by change (the snapshot-chain row form); a conflict/archived memory's on-chain snapshot `at` plays the role of Graphiti's `invalid_at` (soft invalidation keeps the row — conflict/archived is a status flip, the pre-flip form stays chained). LingTai does **not** claim business-time "which facts were true at T" — that needs `valid_at` inside the memory body (the directional gap marked 2026-11-15, deferred as an independent line); edge-level dual-time columns are likewise deferred (entity_relations carry only created_at — LingTai models change history as row-level snapshot chains, not edge attributes; a shape difference recorded as-is).

## 4. Scope and Access Control

### 4.1 scope Namespaces

- `personal:<user>`: **private by default** — visible and writable only by the owner (and the super-admin); explicit ACL rows can open it up.
- `team:<name>`: **authenticated-reader by default** — any authenticated user can read; writing requires writer/admin.
- Others (`project:<x>` etc.): the same semantics as team.
- The super-admin (an `is_admin` row in users / the bootstrap auth_token's "default") bypasses all scope ACLs.
- **Third-segment project sub-scopes**: `team:<group>:<project>` / `personal:<owner>:<project>` — `validate`'s split_once naturally lets them through (zero mechanism change); retrieval filters the subtree by segment with the trailing-star prefix (`?scope=personal:alice*`). Producer-side tagging: the encode prompt judges an optional `project` field (slug form; omitted when undecidable, never fabricated) + upgrade inherits the third segment from cluster members (multiple members take the lexicographically smallest); consumer side: gen agents-md groups sections by project. **Visibility/permission is adjudicated by the first-segment owner** (`personal:bob2` is not a sub-scope — colon-delimited); the SQL predicate matches the in-memory version exactly. **ACL exact-match semantics**: ACL rows do not inherit into subtrees — a holder of a `personal:alice` base row still cannot see the `personal:alice:lingtai` subtree (scope_acl hits on exact equality, fail-closed); sharing a subtree is an explicit `set_acl(personal:xxx:proj)` action (automatic inheritance would silently spread the grant to all future project subtrees).
- **Shared-root visibility tiers (scope_meta)**: the two-segment roots of shared scopes (`team:<name>` / `project:<slug>`) carry an openness tier `private | internal`; a **missing row = the internal default** (= the status quo, zero drift). The tier tightens the read fallback for non-member authenticated users — a private root's subtree is invisible to non-members (expressed as an empty set, not a 403); internal roots keep the authenticated-reader default. **Third-segment sub-scopes follow the root**: `team:<group>:<project>` carries no independent tier — visibility is adjudicated by the owning two-segment root's tier. **Member subtree inheritance** (team_members): a member row `(team:<name>, user, role)` makes that root's subtree visible to the member (inheritance semantics come from membership) — **explicit row > member row > tier**: members and explicit ACL rows on a private root stay visible (intentional grants keep the crack open, fail-closed exception semantics unchanged). **`personal:*` is rejected from tiers** (400 at the write surface) — personal privacy semantics are independent and never enter the tier face. Root names follow the username whitelist `^[a-z0-9][a-z0-9_-]{0,31}$` (no colon = guarantees a two-segment root; `_` is legal — subtree matching uses substr byte-exact equality, not LIKE, so wildcard semantics never apply).

### 4.2 Row-Level Filter Predicate (cross-ledger read gating)

List/search inject at the SQL layer (identical shape on both backends; subtree matching uses **substr byte-exact equality**, not LIKE — `_` is a single-character LIKE wildcard and whitelist-legal (`a_b`), so `LIKE 'team:foo_bar:%'` would over-match the `team:fooXbar` subtree; substr equality is byte-exact and wildcard semantics never apply, the same gauge as the personal channel's earlier ruling):

```sql
(scope = :personal_me                                            -- ① personal exact/subtree (third segment follows the owner)
 OR (substr(scope, 1, length(:personal_me)) = :personal_me
     AND substr(scope, length(:personal_me) + 1, 1) = ':')
 OR scope IN (SELECT scope FROM scope_acl WHERE "user" = :me)    -- ② explicit ACL row (row > tier)
 OR EXISTS (SELECT 1 FROM team_members t WHERE t."user" = :me    -- ③ member channel
            AND (scope = t.team
                 OR (substr(scope, 1, length(t.team)) = t.team
                     AND substr(scope, length(t.team) + 1, 1) = ':')))
 OR (substr(scope, 1, 9) <> 'personal:'                          -- ④ non-personal fallback
     AND NOT EXISTS (SELECT 1 FROM scope_meta m                  --    private tightening
                     WHERE m.visibility = 'private'
                       AND (memories.scope = m.scope
                            OR (substr(memories.scope, 1, length(m.scope)) = m.scope
                                AND substr(memories.scope, length(m.scope) + 1, 1) = ':')))))
```

Key points: the super-admin skips; no-auth mode skips (= status quo, everything visible); the four-channel decision tree — ① personal first-segment adjudication or explicit row (unchanged) ② an exact explicit ACL row hit is visible (**row > tier**, preserved) ③ member root exact ∪ colon-subtree ④ a non-personal scope whose two-segment root is in the private-root set → invisible (tier tightening), otherwise visible (internal fallback = the status quo). Isolation is expressed as **invisible (empty set), not 403** (403 lives only on write faces and the management surface). Hybrid retrieval over-fetches on both roads (BM25/knn) and applies the same-semantics in-memory predicate before fusion (`ScopeView::is_visible` is the isomorphic decision tree; the SQL/in-memory two expressions × sqlite/pg two backends are locked four-way equivalent by parameterized tests).

### 4.3 scope Prefix Syntax

`?scope=team:eng*` with a trailing star = recursive prefix (matches `team:eng`, `team:engops`...); no trailing star = exact equality. Empty star / pure star → 400. REST list/search and the MCP `mem_search` scope parameter share the same syntax (syntax inside the value, wire untouched).

### 4.4 ACL and the Management Surface

`/api/acl` (GET list / PUT·DELETE `/api/acl/{scope}`) is **super-admin only** (v1 simplification ruling). The UI `/acl` page carries the same authority.

The membership & tier management surface (all additive, all super-admin, the same gauge as /api/acl and /api/users; the no-auth trust state passes through like every existing management face):

| Endpoint | Semantics |
|---|---|
| `GET /api/teams` | Team-root aggregation (distinct: team_members roots ∪ scope_meta's `team:` roots, ascending), rows `{team, members, visibility}` (missing row = internal) |
| `GET /api/teams/{team}/members` | Member list (`(team, user)` ascending, passed through in DAO order) |
| `PUT /api/teams/{team}/members/{user}` body `{role}` | UPSERT member (the first member implicitly creates the team; 200 returns the row DTO; write-side whitelist gate: team root name and user name follow the username whitelist) |
| `DELETE /api/teams/{team}/members/{user}` | Delete row (idempotent 204) |
| `GET /api/scope-meta` | All tier rows (scope ascending, passed through in DAO order) |
| `PUT /api/scope-meta/{scope}` body `{visibility}` | Set tier (200 returns `{scope, visibility}`; ceiling-validated, violations 409) |
| `DELETE /api/scope-meta/{scope}` | Delete row = back to the default internal (idempotent 204; the project side is validated as a tier-change to internal) |
| `PUT /api/project-team/{project}` (existing mount) | Attach/rewrite the mapping (ceiling collection point 3) |

- **Permission gates**: two 403 faces — `"teams"` (the member face) / `"scope-meta"` (the tier face), reusing the `management_denied` base, 403 bodies same-source (`{"error":"forbidden for scope <face> as admin"}`).
- **The ceiling's four collection points (GitLab-style monotonicity)**: invariant = a mapped project's tier must be **≤** its team's tier (openness partial order internal > private). **Both sides of every write are validated**; violations answer **409** with the violating details in the body, **no cascade, no silent rewrite**:

| # | Write point | Validation |
|---|---|---|
| 1 | `PUT /api/scope-meta/project:x` tier change | Look up the mapped team; a target tier more open than the team → 409 (naming the mapping) |
| 2 | `PUT /api/scope-meta/team:eng` tighten to private | Reverse-look-up projects mapped to the team; any more open (internal) row → 409 (listing what must tighten first) |
| 3 | `PUT /api/project-team/{project}` attach a new mapping | Target team private and the project tier more open → 409 |
| 4 | `DELETE /api/scope-meta/project:x` (back to the default internal) | **Validated as a tier-change to internal** — deletion drops the ledger face back to the default, equally a write point that can break the invariant (team-side deletion is exempt — falling back to internal can never violate) |

- 409 shape: `{"error": "ceiling violation: project visibility must not exceed mapped team (spec §4)", "violations": [{"project": "<slug>", "team": "team:<name>"}, ...]}`. Boundaries: an unmapped project sets tiers freely (no ceiling); `personal:*` is rejected (400); explicit ACL rows override tiers; on the promote chain internal → private is the tightening direction and always legal (an inverted state cannot exist from the root).
- **UI (zero JS)**: the `/teams` page — member roster + tier-setting forms + ceiling-409 detail display; the three form write paths run the same validation as REST (bypass face sealed), 303 PRG.
- **Audit event family**: `team.member_added` / `team.member_removed` / `team.member_role_changed` / `scope_meta.visibility_changed` (minimal payloads: target team/user/visibility; failures warn only and never block the main operation); project_team events reuse `project.team.set`. The frozen `/api/stats` five keys are untouched (new kinds replay via events/events_tail only).

## 5. Authentication (Four Modes + OAuth Authorization Layer, Progressive, Backward Compatible)

> OAuth is **not a fifth login mode** — it is an authorization layer stacked on top of the existing forms (the browser flow rides on the login session; the issued JWT is a fifth credential channel). See the OAuth bullet below the table.

| Mode | Identity source | Identity |
|---|---|---|
| No auth (default) | no auth key configured | Fully open (intranet trust period; the x-lingtai-actor header is a display name only) |
| Bootstrap single token | `[server] auth_token = "..."` | Always maps to the super-admin **"default"** (constant-time comparison, never stored) |
| Multi-user (accounts in the users table) | users table (the super-admin creates accounts via `POST /api/users` / UI `/users`; the legacy `[auth]` config section was removed in M15 — legacy keys such as `tokens`/`admins` are rejected at the TOML parse layer, and an `[auth]` section without the ldap sub-key — i.e. an empty section, neither legal sub-key present (since M73 `oauth` is the second legal sub-key) — still fails startup with migration guidance attached) | token → `sha256` equality lookup on **user_tokens** (v16, JOIN users with `disabled_at IS NULL`; since v17 also `expires_at` null-or-future) → username; `is_admin` = super-admin bypass; disabled rows invalidate immediately (all of that user's tokens at once) |
| LDAP login (M50) | enterprise LDAP/AD (`[auth.ldap]`, dual bind forms: direct-bind `dn_template` or service-account search `user_base`+`user_filter`) | username+password → LDAP bind verification → **JIT account creation** (never super-admin) or an existing same-name account → a token is issued into user_tokens; identity authority rests with the LDAP password — no source distinction |

- **Three channels**: `Authorization: Bearer <t>` / `X-Lingtai-Token: <t>` headers; hitting `?token=<t>` once on any browser page exchanges it for an **HttpOnly SameSite=Lax** cookie.
- Bootstrap token comparison is **constant-time** (XOR fold); the users-table path is a sha256 equality lookup on user_tokens (empty credentials early-return, skipping the probe); the same token hitting both sources logs a **warn at startup, not a crash** (bootstrap wins; 2^256 is theoretically unreachable); an empty-string auth_token fails startup (config errors must not be silent).
- The username whitelist is `^[a-z0-9][a-z0-9_-]{0,31}$` (no colons — the scope delimiter); the reserved name `default` cannot be created; the bootstrap token whitelist is `[A-Za-z0-9-._~+/=]` (user tokens are server-generated and always hex, naturally compliant).
- **401 (unauthenticated) / 403 (authenticated, unauthorized)** are strictly distinguished.
- Credential effective timing: bootstrap requires a config change + restart; user tokens take effect **immediately** on create/issue/revoke/disable/enable (no restart); `reset-token` = revoke **all** of that user's tokens + issue one new (the "reset = nuke" mental model holds under multi-token).
- **Multi-token semantics (v16)**: one row per token in user_tokens, each labeled (login label / `migrated` / `reset` / `created`, clamped at 128 chars) — one person, multiple machines, each machine logs in and holds its own token, none kicks another; single-token revocation is targeted by row id, idempotent 204; a deleted user's rows are cascade-cleaned before the users row (hand-written three-statement order, both backends).
- **TTL and transport-face hardening (M54)**: token TTL is **optional per login** — the `POST /api/auth/login` body key `expires_in_secs` / CLI `lingtai login --ttl-secs` (server-side clamp 60s..365d, default = permanent, zero drift; JIT account creation honors it too) — landing in `user_tokens.expires_at` (v17) and enforced at authentication; reset-token keeps issuing a permanent token. Transport face: `[server] cookie_secure = true` appends `Secure` to the login cookie (HTTPS reverse-proxy deployments; key in [docs/configuration.md](configuration.md) §1); startup warns once when no auth is configured on a non-loopback bind (the default `0.0.0.0:8420` qualifies — the intranet-trust positioning made visible, never fires for the authenticated forms); the nginx access-log recipe keeping `?token=` out of logs is in [docs/deployment.md](deployment.md) §5.
- **The login pipeline is implemented once, shared by three faces** (REST `POST /api/auth/login` / Web UI `/login` form / CLI `lingtai login` over REST): the auth middleware admits these login endpoints **unauthenticated** while `[auth.ldap]` is configured (a gated open bit — one holds no token before logging in; unconfigured, the middleware answers `POST /api/auth/login` 404 outright, while `POST /login` without credentials falls to the non-GET 401 arm — 404 only for a valid-credentialed request that reaches the handler; with auth off entirely, `/login` is not mounted); unconfigured `[auth.ldap]` → 404 (capability not exposed — zero drift); missing body fields 422; username whitelist/reserved-name 400 (checked before the LDAP call); wrong credentials 401; upstream unreachable/timeout 503 (honest upstream errors); disabled account 403 (no auto-reenable); pass → JIT creation (audited `user.created`) or continue; token 32-byte hex, sha256 into user_tokens, audited `user.ldap_login` + `user.token_issued`. With `[auth.ldap]` configured, GET `/login` renders a username+password form (zero JS; success sets the auth cookie + 302 `/`); unconfigured, the page is byte-for-byte the M8 notice page, and POST is answered per caller — no credentials → the existing 401, valid credentials → 404 at the handler; the existing `?token=` exchange flow is unchanged (two UI login paths coexist). CLI `lingtai login [--label]` reads the password hidden (or `LINGTAI_PASSWORD`), writes the token to `[client] auth_token`, prints only the last 4 digits.
- Password handling (LDAP): never into logs, never into argv, never into audit payloads or error bodies (503 carries a generic message); **failed logins emit no audit event** — brute-force auditing belongs to the LDAP server's logs (an honestly recorded boundary); each login opens one fresh LDAP connection, used and dropped (no pool), timeout default 5s.
- Management surface: the nine `/api/users` method endpoints (list/create/reset-token/disable/enable/delete/PATCH is_admin/tokens list/token revoke) + the UI `/users` page, super-admin only; tokens from create/reset/login are returned or cookie-set once (plaintext never stored/logged/evented); disabling/deleting the last super-admin row is rejected by a single conditional statement (409; enable is the exception and is always allowed; PATCH demoting the last super-admin including oneself → 409, same single-statement lock); nine `user.*` audit event kinds — created/token_reset/disabled/enabled/deleted/role_changed/token_revoked carry the target username (+ role_changed adds is_admin, token_revoked adds the row id); the login pair ldap_login/token_issued carries username + machine label (never a password), and token_issued additionally carries `expires_in_secs` (the clamped effective value) when a login TTL was requested (M54; absent for permanent tokens).
- **/mcp direct connection**: the M9-T4 super-admin-only gate is retired (M76, R-M76-4) — tool-layer identity propagation (auth_mw injects MemIdentity, extracted to the tools through rmcp extensions) plus the **scope/owner/row-level three-level clamp** holds the line: for a non-super-admin, scope is always `personal:<sub>` (an explicitly out-of-bounds scope → tool error invalid_params, the "identity clamp" message — never silently rewritten), mem_capture owner is forced to the session sub, and the by-id direct-fetch tools sit behind a row-level gate sealing cross-library fetches. A normal user's credentials (JWT/static token/cookie) connecting directly are **usable under clamping** — the old "bypasses ACLs under super-admin identity" hole is now closed at the tool layer instead of the door; super-admin direct connection stays free; no-auth stays fully open (the status quo, zero drift). Normal-user Agents may still go through the local gateway (8421, REST identity holding that user's token — the full form for team/project shared-library reads/writes) or REST. Deferred (R-M76-7): fine-grained team/project ACLs on the MCP face, auditing the original owner value (~~proposal actor linkage~~ closed by M80: proposal/feedback/capture events from a non-super direct session carry the session username as actor, aligned with the REST human:<user> convention; no-identity/gateway sessions keep the "agent" status quo). Note (M78): the M51 configured-owner self-check gate behind `mem_edit`/`mem_deprecate`/`mem_feedback` is identity-aware — a non-super-admin session is judged by the session identity (proposals/feedback on one's own rows are usable; a default `[dream] default_user` ("default") not aligned to the account no longer blocks with "outside operator scope"); super-admin/no identity still judges by the configured owner (the status quo).
- **Per-user lifecycle: export / layered erasure (M56)** — `GET /api/users/{u}/export?format=jsonl|md` (super admin or the user themselves — a normal user is forced to `u == requester`, the M53 owner hard gate; trusted states read by predicate per R-M56-12) + `POST /api/users/{u}/purge` (super admin only; scope `memories` default / `full`) form the GDPR/offboarding face. Erasure is **layered** (R-M56-1, the GDPR-mainstream form): the personal data body is **physically deleted** (the `personal:<u>` subtree: memories + version chain + vectors + touching edges + the personal entity graph; the full tier adds transcripts + handoffs), **shared assets survive** (R-M56-5: project/team scopes stay even when user-authored — promoted content is a team asset), and the events audit stream is **never deleted, only anonymized** — `actor` and the whitelisted `user.*` payload usernames rewrite to `human:purged:<sha256(username)[..8]>` (same person = same stamp, irreversible, distinguishable); this anonymization UPDATE is **the sole UPDATE face on the append-only events table**, recorded as such in §3.1/§8.3 (GDPR Art.30 makes the processing record an obligation — deleting audit would violate it). Surviving shared-scope version-chain actors are anonymized likewise. A `user.purged` **tombstone** event lands in the same transaction (actor = the operating super admin; payload = scope + ten counts + username_purged) — the erasure's own evidence; purge is idempotent (empty-set rerun = all-zero counts + one more tombstone) and **orthogonal to account deletion** (it never touches users/user_tokens rows — "reset" semantics; offboarding end state = purge + the existing `DELETE /api/users/{u}`; runbook in [docs/deployment.md](deployment.md) §6). Known boundary: pointers in surviving rows may dangle after a purge — the tolerance envelope is recorded in §12.
- **OAuth authorization layer (M73)**: `[auth.oauth]` present enables the built-in lightweight AS — authorization code + **PKCE S256** (plain rejected) + public-client dynamic registration (persisted in dream_state kv under `oauth:client:{id}` — no new tables) + a zero-JS consent page reusing the /login session (the LDAP form mode is the browser flow's full support face — a bootstrap-token-only mode has no form; that OAuth browser-flow broken link is a known deferred boundary). `POST /oauth/token` issues a **JWT HS256, 60min default** (`token_ttl_secs`; a value below 60 fails startup), its `super` claim following the authorizing identity's level; `Bearer <JWT>` is a **fifth credential channel** injecting AuthContext (is_super from the super claim, full REST ACL). **The /mcp direct-connection gate (changed in M76)**: the M9-T4 gate is retired — a normal-user JWT connects directly usable under clamping (see the /mcp direct-connection bullet above), a super-admin JWT stays free (M73's "eliminating the long-term-token distribution face for MCP clients" benefit preserved). Prerequisites: `[server] auth_token` present (auth off + the section present fails startup); the whole section absent = every OAuth face 404 / JWT channel inert (zero drift); `issuer` is derived from the Host header (a reverse proxy must pass Host through). A credential-less /mcp 401 carries a `WWW-Authenticate` resource_metadata discovery anchor. Fine-grained scope clamping stays deferred (R-M73-8); of it, the "MCP tool-layer identity propagation" item landed in M76 (see the /mcp direct-connection bullet above).
- **OAuth seven-step data flow (condensed; full version in docs/specs/2026-11-28-lingtai-m73-mcp-oauth-design.md §2)**:

```
MCP client                                          lingtai serve
  ① GET /mcp no credentials ────────────→ 401 + WWW-Authenticate(resource_metadata)
  ② GET /.well-known/oauth-protected-resource → {authorization_servers:[self]}
  ③ GET /.well-known/oauth-authorization-server → AS metadata
  ④ POST /oauth/register (first time) ───→ client_id (kv-persisted)
  ⑤ browser GET /oauth/authorize?...&code_challenge=S256
       └→ /login (if not logged in) → consent page → 302 redirect_uri?code&state
  ⑥ POST /oauth/token (code+verifier) ───→ JWT access_token (60min, super claim)
  ⑦ GET /mcp Authorization: Bearer <JWT> → verify → MCP session (M76: M9-T4 gate retired —
       a normal-user JWT usable under tool-layer clamping, a super-admin JWT free; the JWT rides full REST ACL)
```

## 6. Retrieval Subsystem (hybrid)

### 6.1 Pipeline (`Lingtai::hybrid_search`)

```
query ──┬─> BM25 分路（单一接线点 Lingtai::bm25_channel）──候选 ids─┐
        │   （可选：LLM 查询改写，[search] query_rewrite 缺省关； │
        │    query_rewrite_roads="both" 时改写产物同喂向量路；    │
        │    M60 双产物：次行 TIME: 时间档，fail-open，显式优先） │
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
                〔图路第三路已废弃：2026-11-25 真实语料
                A/B 判负（MRR -19.4% 且与权重无关），spec §12.17/12.18 废止〕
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
              − (1−λ)·max cos(d,已选)，两项同余弦域；缺省 0.0 = 关
                          ↓
              截断 limit 返回
```

- **BM25 road (single wiring point)**: `StoreBackend` gains `bm25_native() -> bool` and `bm25_search(query_tokens, filter, cap)` — **None = no built-in channel, the facade falls back to local tantivy** (sqlite always false / the PG escape hatch); **Some = backend-owned** (pg_search mode); **Err = error channel**, SQL failures propagate as-is fail-closed, never swallowed into degraded service. Query strings are pre-tokenized via `Indexer::tokenize_query` (same jieba-rs lineage as the indexing side); in pg_search mode the pre-fusion filters (status/scope trailing star/type/created_at/row-level ACL) all push down into SQL WHERE; an empty token array = 0 hits; in pg_search mode all tantivy writes are skipped and dream similarity searches reroute to `Lingtai::bm25_search`. **Cross-backend equivalence criterion (set-level)**: the same data under the same query yields equivalent hit-id sets; BM25 scores and ordering need not match bit-for-bit (RRF only takes rank). pg_search mode has no highlighting; the snippet falls back to `excerpt_plain` (first 100 characters of the body).
- **over-fetch CAP** = `min(200, max(recall, 3×limit))` (recall = the two roads' recall slots, `[search] hybrid_recall` default 30; the unfiltered branch uses bare slots): while scope/time filters are in flight both roads widen their windows, filtering happens before fusion, and truncation semantics stay consistent with the row-level-gate doctrine. When **private roots are in flight** (scope_meta holds private rows) the visibility predicate counts as a filter in flight and both roads (the fusion road and the pure-BM25 degraded road) widen their windows by the same multiplier/cap — the smaller the visible subset's share, the wider the window, widening until `limit` fills (an identity merge into the existing view trigger: a view in scope already triggered widening, zero new behavior). **Deferred**: tantivy boolean-filter composition push-down (composing per-request boolean filters from snapshots into the index query — architecturally symmetric to the pg_search SQL push-down, zero materialization) is the later optimization path; trigger condition: private deployments' coverage share grows past what widening can compensate.
- Degradation: no `[llm.embedding]` → pure BM25; no reranker → no reranking; vector dims must match the model (`dims` default 1024).
- **explain**: `/api/search?explain=1` attaches `{bm25_rank?, vec_rank?, rrf, recency_boost?, confidence_w, final}` to each hit (fields for missing roads are simply absent; identity tests lock this in). REST-only optional parameter.
- **Hit-level citation (`SearchHit.sources`, M86 A2)**: the core hit struct gains a `sources` provenance-pointer list (serde skip-empty — an empty array grows no key, wire additive zero-drift; `explain` likewise skip-None aligned). Backfilled at the two facade choke points (the fusion road assembles from the by-id candidate metadata, zero extra queries; the pure-BM25 degraded road batch-fetches `memories_by_ids` ≤limit after truncation, failure warns and leaves empty — availability-side degradation). The tantivy / pg_search engine roads construct it empty for the facade to fill (both tracks equivalent); the M1 sync-contract face and dream's `bm25_search` keep sources permanently empty (no provenance consumer there). REST/MCP consumer faces still return MemoryDto (which has carried `sources` all along) — this field closes the core-struct completeness gap so direct SearchHit consumers need no second `mem_source`/per-id get (the Honcho conclusion-level citation form).
- **Retrieval graph road — removed** (2026-11-25): the real-corpus A/B measured a uniform negative gain (MRR -19.4% at both w=0.1/0.3 — weight-independent: the third RRF road itself pollutes ranking; dream-link edges are same-topic weak consensus, not same-gold equivalence). `graph_weight`/`edge_weight_floor`/`rrf_add_road`/explain `graph_rank` removed; spec §12.17/12.18 repealed. The edge layer stays (`memory_edges`, link pass, `/api/graph`, AGE/Neo4j projections) — shared infrastructure this road never owned exclusively.

### 6.2 Parameters and Calibrated Defaults

`[search]`: `recency_weight=0.1`, `confidence_weight=0.0`, `recency_tau_days=30`, `rrf_k=60`, `mmr_lambda=0.0` (MMR diversity rerank), `bm25_road_weight=1.0` / `vec_road_weight=1.0`, `rerank_context="plain"`, `query_rewrite=false`, `query_rewrite_roads="bm25"`, `hybrid_recall=30`, `rerank_top=20`, no `[search.type_weights]` sub-table. (The retrieval graph road — `graph_weight` / `edge_weight_floor` — **removed 2026-11-25**: the real-corpus A/B measured a uniform negative gain at both w=0.1 and w=0.3 — MRR 0.8531→0.688 (-19.4%), r@5 0.9725→0.9450 — the dream-link "same-topic" weak consensus crowds out strong hits; spec §12.17/12.18 repealed. The edge layer itself stays: `memory_edges`, the dream link pass, `/api/graph`, and the AGE/Neo4j graph projections are unaffected.)

Calibration conclusions (synth-zh-100 / seed 42 measured + the group-A LOCOMO experiments; the README tuning guide holds the full tables):
- All weights off (0/0) is the eval global optimum, but the frozen accept-m5 §1 asserts "default recency weighting in place" → take the optimum inside the freeze-compatible domain, **0.1/0**.
- **w_c is a measured harmful factor** (0.1 alone pushes lexical recall@5 down to ~0.84); k×weight interactions exist (at k=600 + 0.2/0.2, R@5 collapses to ~0.41). Change parameters with same-seed eval A/B (injected via `LINGTAI_EVAL_EXTRA_TOML`).
- Group-A findings: hybrid_recall 30→100 is a negative gain in both arms (the default 30 is empirically backed); rerank_top 20→50 makes zero difference; MMR λ=0.9 shows a reading but the default stays 0 (final ruling — production defaults stay untouched until readings land).

### 6.3 Time Filtering

- `GET /api/memories` and `GET /api/search` accept optional `since` / `until`: RFC3339 **must carry a timezone**; illegal or timezone-less → 400; **closed interval**; target column **created_at** (memory formation time — modified_at is polluted by review/touch and is not business time).
- Timezone normalization: inputs normalize to UTC fixed-width strings before parameterized binding (parameterized throughout, no injection surface); +08:00 and Z at the same instant yield the same result (measured on both backends).
- Sub-µs edge: PG timestamptz encoding truncates to µs while SQLite ns lexicographic order is exact → on the since side the PG binding layer **rounds up to the next µs**; both backends and both roads (knn/BM25) judge identically (the cost is that rows inside the sub-µs sliding window are consistently excluded; noted in the contract documentation).
- MCP `mem_search` does **not** take time parameters (wire frozen, following the explain REST-only precedent).

## 7. Dream Offline Consolidation Pipeline (ten passes, `lingtai-dream`)

Scheduling (`dream_sched`, `[dream] schedule_secs = 3600` default) runs one round in the order: encode → audit → upgrade → merge → profile → decay → link → entity → promote (9 pass functions + **audit_write**: an on-write hook built into encode, not an independent pass slot). Without `[llm.chat]`, LLM-level stages auto-skip (one startup warn, not a flood); decay is pure rules and runs as usual; link without chat degrades to rule edges and still runs (needs an embedder); promote/entity self-skip inside the pass when chat is absent. **redact defaults on** (`[dream] redact = true`): double filtering on the LLM input side and the produced body; false = pass-through — link always redacts LLM input regardless of this switch (conservative bias); promote's judgment input goes through this switch (redact first, then truncate at 120/480 chars).

**Run identity (`run_id`, M86 A4)**: the scheduler mints a lowercase ULID at each round's head and sets it as the facade's run context; every event the round's passes write through `Lingtai::append_event` (dream.* reports plus in-pass conflicts.opened / memories.approved) carries the same additive `run_id` payload key — one round = one run, rounds naturally isolated. The context clears at the round's tail: events outside a scheduler round (REST/MCP user faces, login/ingest/retention/webhook schedulers, manual adjudication) and the CLI direct-run path carry no run key, byte-identical with history. The read face is `GET /api/dream/runs` (+ `/{id}` detail) — events grouped by run_id into run rows (no synthetic runs for pre-A4 history).

**LLM routing — small vs main (M82 `[llm.chat_small]`)**: `dream_sched` builds a two-client `DreamChats` (discriminative/extraction vs generative tiering, the Graphiti convention — discriminative passes are short-verdict calls that a cheap model serves; the passes that author memory bodies keep the main model's quality). Invariant: **small is Some iff main is Some** — unconfigured, or configured but invalid (single warn), small falls back to the main client's same Arc instance (zero drift: not configuring it is byte-identical to today). Both None without `[llm.chat]` = no dream.

| pass | client |
|---|---|
| encode — summarization body | main `[llm.chat]` |
| encode → **audit_write** hook (on-write contradiction adjudication) | small `[llm.chat_small]` |
| audit (sampling cross-check) | small |
| upgrade (semantic distillation) | main |
| merge (equivalence adjudication) | small |
| profile (user/portrait summarization) | main |
| decay | no LLM (pure rules) |
| link — LLM confirm stage (no chat → rule edges) | small |
| entity (triple extraction + disambiguation) | small |
| promote (L1/L2 eligibility judgment) | small |

The scheduler-started info log carries the additive `chat_small` field (whether explicitly configured); retrieval-side consumers of `[llm.chat]` (query rewrite, L0) are untouched by this split.

**Auto-approval policy (ruling provenance recorded in the SDD ledger)**: the four pipelines' outputs take effect **with zero human touch** — encode/upgrade/profile produce new entries directly active + per-entry `memories.approved` audit events (the payload carries the pipeline / an `auto:`-prefixed reason; the `/review` page's "Auto-approved (dream)" section replays the latest 20); merge merges on equivalence (the earlier entry is soft-deleted to archive, no new approval produced); audit arbitrates via three branches. Human quality control narrows to DELETE-class (decay hard proposals) and the unverifiable fallback — the safety net = the rollback-able version chain + replayable events; the `/review` queue = decay hard proposals + unverifiable + legacy unadjudicated rows. confidence becomes a telemetry field; REST save / MCP mem_add stay always-pending, unchanged.

**Why an entity graph (the value story)**: vector retrieval answers "what is similar to X" — but the relational questions users actually ask ("how do A and B relate", "who was involved in deciding X") are precisely what similarity ranking answers poorly. The dream entity pass fills that gap: it extracts "entity-predicate-entity" triples from memories (every relation carrying its `source_memory_id` provenance), and retrieval hits attach `graph_hits` as an independent context block — the linearized text of the matched entities' 1-2 hop relation subgraph — so an Agent can bring the whole relation network into the prompt without multi-round retrieval. Division of labor with the memory-edge graph (the `memory_edges` table + graph-engine adapter): memory edges answer "which memories are similar"; the entity graph answers "what relation network surrounds the entities". Since M57 the dream side runs **three-level same-judgment** (alias/disambiguation — see the entity row below) and the query side (`search_graph_hits`) matches tokens against the candidate name set = **canonical names ∪ aliases** (an alias hit resolves to its canonical id into the seed — the `graph_hits` wire is unchanged, aliases are consumed inside the matching process; the alias pull is fail-open). `[dream.entity_graph] enabled` defaults **false** — a cost gate (one LLM call per memory), switched on explicitly. Since M89 the entity graph also has a **direct REST read face**: `GET /api/graph/entities?seed=<name>&hops=1|2&scope=` returns the seeded neighborhood with in-subgraph undirected `degree` per node and directed triples with provenance (REST-only, MCP wire untouched; a ledger-fact gauge — no status filtering, unlike graph_hits which annotates `src_status` for the retrieval block).

**Empirical contrast (QA-judge)**: on the devqa dataset (218 queries; entity library 2978 entities / 2695 relations), the two-arm QA-judge reading turns this story into data — the control arm (retrieval top-5 body text as context) scored 0.5275, the graph arm (the same hits plus the `graph_hits` triple text in context) 0.5596 — **+3.2pp (relative +6.1%)**, with `graph_hits` covering 211/218 queries (96.3%). Read against the retrieval graph road (removed, §6.1): stuffing the graph **into** ranking (a third RRF road) measured -19.4% MRR and the road was removed; placing the graph **outside** ranking (an independent context block) measures +3.2pp on QA — the graph's value is consumed outside ranking. Honesty notes: n=218, a positive point estimate is not strong significance (+7 questions ≈ 0.94σ); generation and judging share one model (self-eval bias — the known QA-judge limitation, see docs/testing.md); strengthening paths (multi-seed runs / a different-model judge / per-subset attribution) remain open.

| pass | What it does | Idempotency / watermark technique |
|---|---|---|
| **encode** | **Per-owner**: owners = transcripts DISTINCT owner (lexicographic determinism); each owner's transcripts → LLM-encoded into **active episodic** memories (auto-approved); scope mapped via `scope_of_owner`: owner=="default" → `personal:<default_user>`, named → `personal:<owner>`; **producer-side project tagging**: the prompt judges an optional `project` (slug); valid → three-segment sub-scope `personal:<owner>:<project>`, absent/invalid → the base two segments, zero drift; dedup hit surface = base exact ∪ the `base:` subtree; over-long input truncated by characters at 24k; the candidate gate excludes `untrusted = 1` rows in SQL pushdown (M86 A6 — untrusted external-context sessions never enter distillation, anti-poisoning; reads and `lt:t:` provenance unaffected) | Per-owner cursor `enc:o:<owner>` (when this window holds zero rows for the owner, push to the window end — anti-starvation); dedup is **content-addressed**: source = `lt:t:<machine>:<session_id>:<hash16>` (FNV-1a 64), and `enc:o:<owner>:t:<machine>:<session_id>` records the session's most recently encoded hash — re-capturing the same session with the same content (Unchanged) is a whole-entry NOOP with zero LLM calls; a same-hash hit skips + the `memories_by_source` double check; the hash watermark advances only when encoding succeeds (including empty output) |
| **audit_write (on-write audit hook)** | After each new memory from encode lands: same-scope near neighbors + LLM contradiction adjudication — supersede → the new replaces the old (new entry active + old entry archived) / new_suspect → conflict into /review; failures skip without blocking the encode main road | No watermark; `[dream] audit_on_write` defaults on |
| **audit** | Each round randomly samples `audit_sample=20` active episodic entries and cross-checks them against the ledger for correction (the hallucination defense line — the only proactive quality-control surface since auto-approval); two pointer generations take separate paths: the old format looks rows up by row id; the new format goes through **hash gating** — the owner is reverse-derived from the memory's scope, the latest row of that owner's session is taken, and the cross-check happens only when the row content hash == the pointer's hash16 (the original text present byte-for-byte); on mismatch or a missing row it skips gracefully and counts `skipped_no_transcript` (guarding against fabricated contradictions); new-format pointers on non-personal scopes count `skipped_non_personal`. **Three-branch arbitration**: contradictory+correction → the new replaces the old; contradictory without correction → void the old entry (no new entry produced); coexist → both stay active untouched; unverifiable → conflict fallback into /review. The `conflicts` counter splits into the three keys `superseded`/`coexist`/`unverifiable` | No watermark: each round `random_active_episodic` (`ORDER BY RANDOM()`) samples independently (entries whose state changed naturally exit the sampling pool) |
| **upgrade** | episodic → semantic distillation: the LLM judges generalizable → the semantic proposal lands directly active (**the proposal scope inherits the cluster members' project segment** — inconsistent members take the lexicographically smallest) + the `lt:e:<source-id>` pointer into sources + **same-round reconciliation archives** the original episodic (signed `upgraded to <id>`; type-guard: only episodic gets archived) | `lt:e:` pointers; the reconciliation scan recognizes only semantic type + the lt:e: prefix (`lt:profile:` stays out of the scan); `ug:` false-cluster memoization (no resubmission for 10 rounds while the member set is unchanged) |
| **merge** | Equivalent-pair detection → **merge on equivalence**: the earlier entry snapshots into the version chain then archives (soft delete is rollback-able and does not count as DELETE-class), the later entry stays active; the `dream.merge` event's `merged` counter | `nm:`/`mj:` memoization + the `generation:watermark` dual factors guard against "revival after edit"; the dedup anchor = the earlier entry's chain `merge: superseded by` signature |
| **profile** | Per-owner (∪team): owners = transcripts DISTINCT owner ∪ memories' personal holders ∪ **team-scope holders** (a `team:`-prefixed ledger contributes its first two segments; sub-scopes roll up to the first-segment team); personal rounds aggregate the owner's own ledger, team rounds aggregate the `team:<name>` main ledger ∪ the `team:<name>:*` subtree (privacy boundary: members' personal ledgers excluded) for **user/feedback-type active** memories (profile entries themselves excluded to prevent self-reference) → LLM summarization in Chinese → an **active user-type profile** upserted under the single key `lt:profile:<that ledger's user segment>` (auto-approved; no-op when content is unchanged; the same id's version chain is rollback-able — the update branch emits no approved event; one `dream.profile` event per owner) | `pf:o:<owner>` input watermark (max modified_at — status flips advance the watermark too); team owners go straight into the `pf:o:team:<name>` namespace; the memo is written only after the summarization settles (failed rounds retry) |
| **decay** | Soft decay: `decay_soft_days=90` unvisited → confidence ×0.9 (floor 0.1); hard proposal: `decay_hard_days=180` and confidence<0.2 → a conflict proposal for human adjudication (**never auto-archives** — the system-wide sole DELETE-class human-review gate); user/feedback types exempt | `decay_cursor` watermark; the event payload carries the soft_decayed/hard_proposed detail lists (each truncated at 100 + an overflow count) |
| **link** | memory↔memory undirected edge production (the edge source for the memory-edge graph surface — consumed by `/api/graph` and the graph-engine projections): two stages — knn rule candidates (top_n=8, cosine ≥ sim_floor=0.35, visible rows) → with `[llm.chat]` present an LLM judges related/weight/reason; when absent, on blocked failures, or on illegal entries it degrades to rule edges (weight fixed at 0.5, reason `rule:knn`); no embedder → the whole pass skips; canonical order + `replace_edges` full-swap per touched endpoint for idempotency; cross-scope refused; one `dream.link` event per owner | `lk:o:<owner>` per-owner watermark (the first scan is a full sweep); **no-vector barrier** — the watermark only advances up to the first vectorless new memory (guarding against encode's same-tick embedding race causing permanent skips); rows above the barrier are rescanned every round (ops: run the embed backfill first — the link pass needs vectors) |
| **entity** (eighth position, same round after link) | For each new active memory, the LLM extracts "entity-predicate-entity" triples → entity names normalized (case folding) + **three-level same-judgment (M57 phase two)**: ① exact hit on the scope's canonical names reuses the id → ② exact hit on an alias (entity_aliases, v18) resolves to its canonical id → ③ the unresolved remainder goes through **one batched conservative LLM disambiguation** ("same" only when clearly the same real-world object) — a `same` verdict lands the new name as an alias row (source=`dream.entity`; **the canonical name is never rewritten**, preserving the UNIQUE(scope,name) merge invariant and id stability), `distinct` / no-chat / failure falls back to creating a new entity (counted and skipped, the watermark not rolled back); relations merged into entities/entity_relations (**every relation carries source_memory_id provenance** — Mem0 lacks this, a LingTai differentiator; directed triples do not fold direction; scope discipline as everywhere else — invisible across scopes). Asynchronous graph production does not block the add main road (Mem0 extracts synchronously at add time — the dream async form shares the encode/link philosophy); without chat the disambiguation step degrades to pure exact matching (zero drift). `[dream.entity_graph] enabled` defaults **false** (a cost gate — one LLM call per memory; the default is revisited once readings land; aliases accumulate only while the pass is enabled); self-skips inside the pass without chat; event `dream.entity` (payload carries the additive `aliases_linked`/`disambiguated` counters — a disambiguation mis-merge has no manual correction surface at v1, observable through these counters plus the alias rows' source provenance) | `ent:o:<owner>` watermark (the first sweep backfills the stock at full — the watermark starts from zero); re-extracting the same memory does not duplicate entities (UNIQUE(scope,name) idempotent merge); the disambiguation veto memo `ea:<owner>:<hash16>` (the promote `pv:` precedent — an unchanged (pending-names × canonical-set) content hash is not resubmitted to the LLM; cost converges: disambiguation runs only on exact-miss names, so a rich alias library reaches a steady state of zero judgment LLM calls) |
| **promote** (ninth position, same-round finale after entity) | **L1 personal→project promotion + L2 project→team generalization (immediately following in the same round)**: a near window (`promote_scan=500`, no watermark) of active three-segment personal semantic/procedural entries, each through "eligibility gate (the four-parameter `is_member`: an explicit scope_acl `(project:<slug>, owner)` row with writer\|admin **or** member-default ≥Writer — the four-parameter extension adds subtree eligibility via membership; readers observe / no row and no membership means no promotion / the super-admin bypass earns no eligibility. The member-default channel has zero production consumers today: L1 targets `project:<slug>`, which never sits inside a `team:` root subtree, so it cannot hit; the L2 phase carries no eligibility gate — by design, the authorization carrier is the project_team mapping admin surface; locked by pure-function tests as forward infrastructure for R2/L4) → triple dedup defense (`lt:promote:<id>` pointer / `pv:<id>:<hash16>` content-addressed veto memo〔editing rescues〕/ target-ledger knn top-1 ≥ `promote_dedup_sim=0.6`) → the LLM judges worth_sharing + confidence": ≥ `promote_confidence_floor=0.7` → a `project:<slug>` new entry **active** (verbatim copy, confidence 0.5, `memories.approved` + the on-write reconciliation hook); low confidence → **pending** into /review; !worth → a `pv:` memo. L2: two-segment project candidates resolve the team target via the **project_team ownership table (v12)** (skip when unmapped); the equivalent cluster serves only as a judgment signal with **zero writes**; org_level+confidence ≥ `generalize_confidence_floor=0.8` (stricter than L1) → team-scope active (sources = one `lt:generalize:<id>` each for the candidate + cluster members); **dual-alive invariant**: originals are never modified, and deleting the original does not cascade (`mem_source` traces provenance). One `dream.promote` event per non-all-zero round | No watermark (the triple dedup defense carries the idempotency — when chat is unreachable the whole round returns Err and the next round rescans the same window, neither losing nor duplicating); `pv:`/`gv:` content-addressed memos (title+body FNV-1a — editing the original breaks the hash match and auto-unlocks re-judgment); single-entry LLM failures count and skip (parse failures write no memo); **structural zero-eligibility short-circuit**: no `project:` ACL rows at writer-or-above and an empty mapping → an early return before scanning on an all-zero round (a quiet steady state on default deployments) |

- The dream segment of `/api/stats` always carries exactly five keys (encode/audit/upgrade/merge/decay — locked by the accept-m7 frozen assertion), each taking the **latest** event payload of that kind — once encode-level per-owner events multiply, the segment shows the report of the **most recently processed owner** (only the scheduling layer consumes the aggregated report; the payload's additive `owner` key marks attribution, and the full set is replayable via events_tail/the events table); `dream.profile`, `dream.link`, `dream.entity`, `dream.promote` are visible via events_tail (outside the frozen stats five keys).
- Kill switches: `[dream] profile = false` skips the profile stage; `audit_sample`/`upgrade_scan`/`merge_scan` at 0 disables the corresponding stage; `[dream.link] top_n = 0` disables the link stage; `promote = false` or `promote_scan = 0` disables the promote stage; `[dream.entity_graph] enabled = false` (the default) short-circuits the whole stage — re-enabling resumes from the last watermark without losing stock. The three float keys (promote_confidence_floor/generalize_confidence_floor/promote_dedup_sim) clamp to [0,1] at consumption; NaN fails startup validation with an error.

## 8. Write Paths and Governance

### 8.1 Write-Surface Panorama (who writes, landing in which state)

| Entry | Landing |
|---|---|
| REST `POST /api/memories` (save) | Always **pending** (the review contract; locked by accept-m5) |
| MCP `mem_add` (direct / gateway) | Always **pending** (hardcoded in direct.rs) |
| dream encode/upgrade/profile/audit output | **Directly active** (the auto-approval policy — the four pipelines take effect with zero human touch + `memories.approved` events; merge archives the earlier entry on equivalence-merge) |
| dream entity pass | Produces **entities/entity_relations/entity_aliases three-table rows** (not memory writes; M57 the disambiguation step additionally lands alias rows, source=`dream.entity`; the entity surface does not filter memory status — relations are ledger facts of the extraction surface, and archived/conflict provenance memories are weighed by the consumer) |
| The on-write audit hook (inside encode) | supersede → the new entry active + the old entry archived; new_suspect → conflict into /review |
| REST `POST /api/memories/upsert-by-source` **new-source branch** | **The only write surface that may land active directly** (required by watch sync's mtime arbitration semantics) — gated by require_approval (see below) |
| The same endpoint's update branch / `PATCH` (edit existing) | Keeps the old state (edits are rollback-able via the version chain, no gate) |
| MCP `mem_edit` / `mem_deprecate` + REST edit-proposal / deprecate-proposal | Creates an independent **pending proposal row** (full-content snapshot; `sources` carries `lt:edit:` / `lt:deprecate:` pointers to the target) — the target row is untouched while the proposal is open; proposal rows are not retrievable (the pending filter covers them), same as any pending write |
| `POST /{id}/status` / rollback | Human adjudication actions themselves |
| UI forms | All of them edit/adjudicate/rollback (no create form) |
| `POST /api/capture` / MCP `mem_capture` | transcripts/events (not memory writes); both go through the core facade `capture_transcript` as a single point — three-state adjudication (Unchanged/Growth/Rewrite, pure byte comparison) + on Rewrite with `[dream] invalidate_on_rewrite` (default true), old-source memories are **soft-invalidated** to conflict (`memories.invalidated` event audit; behavior identical on the REST and MCP direct sides; REST always 204, MCP replies "ok" unchanged) |

**The conflict adjudication flow (M86 A3)**: the dream side's two suspicion branches land rows — audit_write's new_suspect (on_write_suspect, old-left/new-right pair) and the audit pass's unverifiable fallback (audit_unverifiable, left = the memory id, right null) — each setting the target(s) to Conflict **and** appending a `conflicts.opened` audit event as the conflicts row lands (the queue = `GET /api/conflicts`, M53-owner-gated with the explicit-other-owner 403 tightening). Human adjudication is the terminal single point `Lingtai::resolve_conflict` (REST `POST /api/conflicts/{id}/resolve`): a four-branch state machine — two-sided confirm keeps one side (Conflict→active restored) and archives the other through the version-chain snapshot (reason-signed, rollback-able); one-sided confirm restores the target; dismiss restores both present sides as a false positive; the row goes resolved/dismissed one-shot (re-adjudication 409). Memory migration + row terminal state commit in one DAO transaction, the search index syncs per migrated row (Conflict/Archived immediately invisible to retrieval, R-M2-4), and `conflicts.resolved` audits the terminal (warn-not-fail). The version chain is the safety net throughout — every abandon is a snapshot, every restore is a flip, nothing is ever deleted.

**The gated self-edit form (M51)**: agents organize/edit memories only by proposal — `mem_edit` / `mem_deprecate` (MCP) and the REST proposal endpoints create a pending proposal row (proposal → human review → effect); approval still flows through the single adjudication face (`POST /{id}/status` / the UI status button, Admin gate unchanged), where the core facade detects a proposal row and applies it in **one transaction** (edit: version-chain snapshot then full-content rewrite + re-embed; deprecate: target to conflict — "outdated but traceable"; the proposal row archives in the same transaction; rejection archives the proposal row only, the target untouched). At most one open proposal per target (edit/deprecate alike); audit events `memory.edit_proposed` / `memory.deprecate_proposed` / `memory.edit_applied` / `memory.deprecate_applied` record the proposal lifecycle without memory bodies. Trust boundary (declared): on the direct face, team/project-scope targets are proposable by the operator (the trusted-operator doctrine — the approval gate stays Admin); personal targets carry an owner self-check mirroring mem_source.

### 8.2 The require_approval Write Gate

```toml
[governance]
require_approval = ["team:*"]   # scope 前缀列表；缺省空 = 现状直通（零漂移）
```

- Prefix semantics match retrieval's trailing star (`team:*` matches `team:eng`); empty-string/pure-star entries **fail startup**.
- Matched **new writes** (functional landing spots = upsert-by-source new-source / watch push) land **pending** for human review — anti-poisoning: team-scope sync writes are no longer review-exempt.
- **The super-admin is equally gated** (governance switches do not discriminate by identity); REST save / MCP mem_add are pending anyway (the gate is semantically redundant for them).
- watch hitting the gate: push lands pending, pull only pulls active → no sync before approval (the expected governance behavior).
- Bypass matrix (13 entries verified one by one): no bypass and no over-reach — the only `MemoryStatus::Active` creation point in all production code is the gated upsert branch; dream system writes bypass REST and are untouched by user gates, and users have no path to borrow dream as a bypass.

### 8.3 Audit

The events table is append-only: dream passes, review actions, ACL changes, gate interceptions, user lifecycle and login events — all fully recorded (kind/actor/payload/at); consumed by `/api/stats` and the UI `/stats`, `/review`. The user face carries nine `user.*` kinds (created / token_reset / disabled / enabled / deleted / role_changed / token_revoked / ldap_login / token_issued — M50 adds the last four; payload = target username, role_changed appends is_admin, token_revoked appends the row id, the login pair appends the machine label; **failed logins emit nothing** — brute-force auditing belongs to the LDAP server, see §5); tokens themselves never appear in any payload. One recorded UPDATE exception (M56): the purge path's anonymization rewrite — `actor` and the whitelisted `user.*` payload usernames → `human:purged:<sha8>` — is the **only** face that ever UPDATEs an events row; rows are never deleted, other kinds' payloads are never touched, and the rewrite is idempotent (already-purged forms are not recomputed); everywhere else the append-only contract holds untouched. A tenth kind `user.purged` lands as the purge tombstone (actor = the operating super admin, payload = scope + ten counts + username_purged).

**The feedback signal flow (M52)**: retrieval quality closes its loop on the events stream — collection is `POST /api/feedback` / MCP `mem_feedback`, landing **additively** as `memory.feedback` event rows (payload `{memory_id, signal: adopted|rejected, query?}` — zero migrations, the `/api/stats` five-key freeze untouched); the drill-down is `GET /api/feedback/summary` (per-memory net-negative-first aggregation). The consumption side is deliberately deferred to phase two (spec §0 R-M52-7): decay/merge do not read feedback weights yet — with zero collected signal stock, wiring decay to feedback is meaningless (accumulate first); the phase-two sketch is a `feedback_net = adopted − rejected` decay-factor input alongside `last_accessed_at`/`confidence`.

## 9. The L0 Session Summary Layer

The **rolling summary of recent sessions** that has not been reviewed — the bottommost context layer of gen output (clearly distinguished from the review layer):

- `GET /api/l0` (an authenticated global gate, reader+; `[gen] l0=false` → 404): returns `{summary, sessions, generated_at, cached}`.
- Input: **owner-based scoping** — the window filters by the requester's identity (owner = the token's username; no-auth mode is always `"default"`; unrelated to the `[dream] default_user` config — L0 is a ledger view, not a memory-store view), taking the requester's own most recent `l0_sessions=8` sessions — deduped by (owner, machine, session_id), at descending; other people's rows neither enter the window nor occupy slots; zero own rows returns the empty-summary shape.
- Pipeline: input redact → a Chinese system prompt (constant) → the LLM ≤ `l0_lines=15` lines → the output redacted again + the line count clamped.
- Cache (the gen_cache table): fingerprint = the FNV-1a hash of the selected N rows' (id,content) + N (re-capturing the same session changes the fingerprint and triggers a recompute; at does not participate — immune to clock perturbation); on a hit it replays directly without touching the LLM.
- On LLM failure the endpoint **reports 503 honestly** (three paths: chat unconfigured / upstream error / empty output); the gen side drops the segment and does not block.
- cache_key is server-side constant-derived (`l0:o=<owner>:s=8:l=15`); query-parameter injection is fully ignored; POST is 405.

## 10. Generated Artifacts (`lingtai gen`)

CLI gen pulls and generates over REST (agents-md defaults to `./AGENTS.md`; claude-md defaults to `./CLAUDE.md`; cursor-rules defaults to `./.cursor/rules/`; skill-md defaults to `./.claude/skills` — one sedimentation, multi-client distribution: agents-md for generic Agent clients, claude-md for Claude Code's natively-loaded project instructions, cursor-rules for Cursor, skill-md for Claude Code and the agentskills.io-compatible ecosystem):

- **agents-md**: meta info + a `## Recent Session Summary (L0 · unreviewed)` section (when L0 is available) + semantic/procedural memory listings (pulling `/api/memories?type=semantic|procedural&scope=`) + **two project-sharing sections**: `--project <slug>` pulls `scope=project:<slug>` semantic/procedural and appends a project-shared section (defaulting to the basename of $PWD, the same gauge as the hooks session-end project column) + **a `## Active handoff notes addressed to me` section**: pulls `GET /api/handoffs?direction=in&status=pending,accepted` (the inbox) and filters by the **injection routing keys** — a note is injected only when `to_machine` is NULL or == `--machine` and `to_agent` is NULL or == `--agent` (NULL = unrestricted; `--machine`/`--agent` default to None = unrestricted routing, **no implicit hostname probing** — hostname drift would break routing reproducibility); each note lists the from-workstation annotation / a four-field note summary / the docs roster / the count of drill-down-able sessions / the note's id.
- **claude-md** (M88, D1 back-injection): byte-identical rendering to agents-md (same sections, same best-effort L0/project/handoff pulls — locked by a byte-equality test on the section content), but the file-level write is **marker-section merge** semantics: gen converges exactly one `<!-- lingtai:memories -->…<!-- /lingtai:memories -->` section and never touches anything outside it — CLAUDE.md's ecological slot is a human-and-agent co-written file, so user-authored content is preserved verbatim (the same convergence algorithm as install's memory-spec section in `~/.claude/CLAUDE.md`, deliberately different marker names so install and gen never strip each other's section); agents-md keeps whole-file overwrite (its slot is a pure generated artifact, the M59 round-trip design).
- **cursor-rules**: one `.cursor/rules/` file per active memory (no L0/project-share/handoff sections; those requests are not even sent).
- **skill-md** (M55): each active **procedural** memory becomes one skill directory `<out>/lingtai-<id>/SKILL.md` (semantic does not enter the skill surface — it is "what", not "how"); frontmatter carries exactly the agentskills.io open standard's two required keys `name` (`lingtai-<id>`) / `description` (headline capped at 300 chars, YAML-quote-escaped against injection). Governance fully reuses the memory flows: active-only (approval = the existing pending→active gate), content revision = the M51 proposal flow, versioning = memory_versions. Clean-then-build — stale `lingtai-` prefixed directories are recycled before writing, so the tree is always a snapshot of the current active set (rerun gen to re-sync; snapshot, not a subscription); known boundaries and Claude Code wiring forms in [docs/api.md](api.md) §5 and [docs/integrations.md](integrations.md) §4.2.
**finetune-data** (M77, GAP-9 endgame data pipeline): `lingtai gen --target finetune-data` exports a FlagEmbedding-format training JSONL from active memories (LLM-generated queries via `LINGTAI_FINETUNE_CHAT_TOML` + retrieval-mined hard negatives); the training itself is external — recipe in [recipes/finetune-bge-m3.md](recipes/finetune-bge-m3.md).
- **Zero-drift hard assertions**: with no active notes, the agents-md output is byte-for-byte unchanged; with gen parameters defaulted, the existing behavior is byte-for-byte unchanged (the frozen contract's "compatibility rule" threshold; clauses in docs/frozen-contracts.md).
- Pulls carry a LIST_LIMIT cap; on a hit, a stderr truncation warning appears (non-blocking). No cache-invalidation concerns: agents-md is generated live; gen_cache is L0-only.

## 11. Security Posture

### 11.1 The redact Pattern Library (redact.rs, 16+ patterns)

Connection strings (postgres/mysql/redis etc. user:pass@), the api_key assignment family (incl. password=), Bearer, JWT (eyJ...), `sk-`, `AIza[0-9A-Za-z_-]{35}`, `AKIA...`, `gh*`/`glpat`, `xox[abprse]` (Slack), **scheme-less credential pairs** `user:pass@host`, **truncated PEM blocks** (BEGIN without END; line-length guard {1,4096}). Hits are replaced with `[REDACTED:<kind>]` and counted.

**Known miss surface (declared in the README)**: generalized assignment keys, low-entropy tokens, split mutations, IPv6 userinfo; the conservative false-positive surface: `mailto:`, Windows paths `C:\Users\foo@bar.com`. The boundaries of static regexes are documented honestly — no false promises.

### 11.2 Others

- Secrets never enter logs/argv (pg_dump, DSNs — see docs/deployment.md); the LLM api_key enters only the client constructor.
- Per-user rate limiting (M68): `[server] rate_limit_per_min > 0` mounts a 60s fixed-window counter keyed by **token fingerprint** (first 16 hex of sha256(token); extraction shares the auth three channels, no identity-table resolution; super-admin not exempt) as one middleware layer over `/api/*` + `/mcp` — over-quota answers HTTP 429 + `Retry-After` + `X-RateLimit-Limit`/`X-RateLimit-Remaining` (transport-level guard, MCP wire unchanged); default 0 = not mounted (zero drift); token-less requests pass through uncounted. Key in [docs/configuration.md](configuration.md) §1.
- The LLM-input-side redact of L0/dream is the sole defense line of the ledger chain (L0 metadata machine/session_id/agent is not filtered — the same gauge as dream, non-credential class).
- UI html_escape covers everything; SQL is parameterized throughout (including the time-filter boundary-normalized strings).
- transcripts raw text is not redacted; tenant isolation (the owner gate + the handoff-note narrow-release invariant owner==from_user) is its security boundary.

## 12. Known Boundaries and Long-Term Roadmap

**Known boundaries** (each locked by tests or documentation; changes must clear the corresponding threshold):

- over-fetch truncation semantics (§6.1 — under extreme score ties, in-window items may still be truncated); the redact miss surface (§11.1); the L0 owner-based scoping and its "unreviewed" positioning (§9); the sub-µs time sliding window (§6.3); other reranker shapes are not in the pipeline (the tei/cohere dual forms are in).
- transcripts tenant-isolation inherent boundaries — **default_user name collision** (when configured to a named owner's same-name value, both land in `personal:alice`; audit reverse-derivation always takes default; the profile's single key is later-write-overwrites — the version chain keeps the trail, rollback-able) and **the /mcp shared default tenant** (narrowed in M76: the direct-mount surface now carries per-request identity — a non-super-admin direct-mount session's captures are owner-clamped to the session sub and land in that user's ledger; only super-admin/no-auth direct-mount sessions [carrying no clamping identity] keep landing captures in default, with their rewrite linkage hitting across ledgers at full breadth — the collision surface = the super-admin/no-auth face).
- pg_search mode: TopK two-column (score,id) push-down is unsupported at 0.27.0 (tiebreak on the Rust side); pdb.jieba treats spaces as tokens (the query side must use pre-tokenized arrays — internalized); paradedb allows a single bm25 index per table (adding columns requires DROP+CREATE); the extversion ≥ 0.25 generational gate; concurrent first-connect migration/self-heal CREATE INDEX races fail-closed and are retryable (eradication deferred to a pg_advisory_lock candidate); cross-backend BM25 scores/ordering are not bit-comparable (the set-level criterion — tantivy's title×2 boost / pdb.jieba's subword recall surface / no snippet highlighting, three differences; the README's "cross-backend known differences" section).
- Memory-edge graph (the `memory_edges` table and graph-engine adapter surface): scaling edge contributions by `weight` has no remaining consumption surface since the retrieval graph road's removal (§6.1 — the real-corpus A/B verdict was negative); typed edges (a `kind` column) deferred; during the link pass's no-vector barrier period, processed rows are rescanned every round (ops: run the embed backfill first); the retrieval fusion road keeps its no-result-injection boundary (explicit graph queries go through the separate `/api/graph` surface).
- As-of reads (M57): confidence's decay soft level writes bypass the version chain (the standing R-M7-1 ruling — the as-of-rebuilt confidence is the value at the last chained change; audit compensation in `dream.decay` events); `last_accessed_at` is excluded from as-of semantics (not chained — the snapshot value is incidental, returned as-is); clock rollback can put the chain's `at` out of step with version_no (no in-DB guard — as-of treats `at` as the authoritative order); system-time only, not business-time (the Graphiti alignment paragraph in §3.3).
- Entity graph: entity merging is the §7 three-level same-judgment (canonical exact → alias exact → conservative batched LLM disambiguation; aliases landed in entity_aliases v18, canonical names never rewritten); a disambiguation mis-merge has **no manual correction surface at v1** (observable via the `dream.entity` event's `aliases_linked`/`disambiguated` counters; a REST alias-management face deferred); disambiguation quality rides on the LLM's conservative gauge (the `ea:` memo dampens flapping); the `ea:` memo's hit rate decays as the entity set grows (content-addressed over the pending-names × full-canonical set — a growing canonical set changes the hash, so re-judgment after new entities arrive is the natural behavior, not a bug); aliases accumulate only while the entity pass is enabled (default false); query-side entity recognition remains keyword/normalized-name substring matching over canonical ∪ aliases (LLM extraction of query entities deferred); the entity graph does not enter retrieval ranking (graph_hits is an independent context block — form discipline); AGE/Neo4j mirroring deferred (SQLite/PG adjacency tables as the source of truth to start); acceptance gate: human-reviewed entity accuracy ≥80% to start.
- Handoff notes: notification passivity — a recipient who never opens a session does not know a note exists (active push is a separate subsystem); cross-ledger/cross-server handoffs not applicable (in-ledger entities); co-from / multiple recipients not supported (one-to-many = multiple notes); raw text is not redacted — the responsibility boundary = mutual trust between the two parties + the sender bears full responsibility for what is handed off.
- per-user purge pointer dangling (M56, spec §3): `lt:t:` / `lt:e:` / `lt:promote:` / `lt:generalize:` / `lt:edit:` / `lt:deprecate:` pointers carried by **surviving** rows (and `entity_relations.source_memory_id`, which has no FK) may target purged rows — tolerated by the existing faces (the M51 open-proposal check reads surviving-row sources only and never resolves targets back; encode/mem_source pointer consumption answers a deleted row with the same 404 as a missing one); no cascade cleanup ships with v1 — the boundary is recorded, not silently absorbed. The one face the purge rewrites instead of tolerating: a surviving handoff note's `parent_handoff_id` pointing at a purged note is nulled before the DELETE (R-M56-10 — parent is audit metadata, nulling belongs to this same dangling-tolerance family; a third party's note is never FK-blocked by someone else's purge). Also an accepted boundary: event payload keys outside the anonymization whitelist (`memory.feedback`'s `query`, the login pair's `machine` label) are retained as-is — the actor link is already severed by the `human:purged:<sha8>` rewrite and these payloads have no read face beyond the DB itself.

**Long-term candidates**: multimodal memory (step one landed in M70: claude-code session-image reference placeholders — fingerprint references with payloads left in the source, see docs/integrations.md §3; step two landed in M82 for the **docs face**: `[llm.vision]` describes markdown inline images into placeholder lines at ingest time — see docs/integrations.md §3; the remaining path is caption/vision backfill for the session-JSONL face); per-tool identity at the MCP session layer; stats UI drill-down; gen --all-scopes; wrapping migrations in pg_advisory_lock to eradicate the concurrent first-connect race; stronger embedding-model selection (the group-A evidence gap: gold items do not make the top-100 on either road — the embedding model's recall ceiling is the essential path behind the r@20 cap; GAP-9 step two: the M58 public-benchmark runner is in place, with LoCoMo/LongMemEval readings feeding the selection directly — see docs/testing.md §1.1); handoff-note active push over IM (the webhook half landed in M64 — events-table fan-out to subscribed HTTP endpoints, pull-cursor + HMAC-signed at-least-once; see docs/api.md /api/webhooks); graph-engine mirroring (revisit after readings); typed `kind` memory edges; an entity REST management face (alias manual add/remove and mis-merge correction); business-time valid_at inside the memory body.

---

*Maintenance convention: this document rolls forward with each milestone (the corresponding architecture surface is synced when each milestone completes); wherever it disagrees with the code, the code prevails; README is the entry-point quick view and yields to this document on conflict. Per-item "why" rulings live in `.superpowers/sdd/<plan>/progress.md`; the per-milestone revision ledger lives in the main spec's §12 under `docs/specs/` (process output records).*
