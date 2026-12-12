# M86 A 组治理包设计（A2/A3/A4/A6/A7）— 2026-11-28

**性质**：竞品差距第二轮 backlog 第一梯队「A 组治理包」领取（剔除 A1——已由对线 M85 领取）。五条整包一里程碑。基线锚点侦察已做（worktree `m86-a-governance`，基点 main `3e7fd3b`）。

**总原则**：全 additive、零漂移铁则（缺省配置既有行为零变）、MCP wire 不触碰（五条全 REST-only / core additive）、双后端等价（SQLite/PG 逐测试同断言）。

---

## A7 布尔 NOT 检索（M62 复合过滤补排除）

**现状**：`MemFilter { type_: Option<Vec<MemoryType>>, status, scope: Option<Vec<String>>, time }`（index.rs:155）——字段内 OR、跨字段 AND；serve `split_multi_param`（api.rs:391，空段/超 64 段 400）。

**设计**：
- `MemFilter` 加 `not_type: Option<Vec<MemoryType>>` + `not_scope: Option<Vec<String>>`（serde default）。
- 语义：`NOT (字段匹配任一排除值)`，与正面过滤跨字段 AND 组合；not_scope 段语法与 M62 正面 scope 完全一致（含段级星 `personal:alice*`——排除即 `NOT (scope = ? OR substr(scope,1,len) = ? …)`）。
- REST 入参：独立参数 `not_type` / `not_scope`（与 type/scope 对称的多值逗号段；不采用段内负号混合语法——语义清晰优先）。校验复用 `split_multi_param` 全规则（空段 400 / >64 段 400 / 纯星段仅 scope 面沿用正面规则）。
- 下推：BM25 面双后端 SQL 下推（sqlite `list_memories_ranged` :1292 / pg `list_memories_inner` :1051 各加 NOT 组合）；**knn 前置过滤不扩展**（KnnFilter 维持现状）——向量候选在融合后后滤排除项，结果正确性无损、向量候选利用率降（记档：召回窗口固定，极端全排场景结果为空属预期语义）。
- MCP wire 单值机械 vec 化面（direct.rs:207-217）**不加 not 参数**（REST-only）。

## A6 外部上下文隔离（untrusted 标记）

**现状**：transcripts 表列 `id/machine/project/session_id/agent/content/at/purged_at/owner`（sqlite.rs:67-75，owner 由 v10 ALTER）；encode 门 `unprocessed_transcripts(after_id, limit)`（backend.rs:1493）按行 id 升序全局扫描。

**设计**：
- transcripts 加列 `untrusted INTEGER NOT NULL DEFAULT 0`（v21 迁移批，双后端；M83 `purged_at` 同款列添加先例）。
- 写入面：`NewTranscript` 加 `untrusted: bool`（serde default false）；REST `POST /api/capture` additive 参数 `untrusted`（缺省 false 零漂移）。MCP `mem_capture` 面递延（记档）。
- encode 门：`unprocessed_transcripts` 查询加 `WHERE untrusted = 0` 下推（不可信会话不进提炼——污染隔离在源头）。audit pass 抽样源是 active episodic，untrusted 未提炼故天然无交集，无需另挡。
- 查询/溯源面：`lt:t:` 指针解析与 `GET /api/transcripts` 对 untrusted 行**照常可用**（隔离的是提炼不是删除）；transcripts 列表投影顺带回 `untrusted` 位（additive）。
- ingest CLI 旗标递延（REST 参数在，CLI 可后跟）。

## A3 冲突裁决面（矛盾对审阅队列 + 人工裁决终态）

**现状**：无独立矛盾对表。`audit_write` NewSuspect 分支（新条置 Conflict，reason=`audit_write: suspect contradiction vs <旧id>`，audit_write.rs:331-347）**不落任何事件**；audit pass Unverifiable 分支同样人审无队列面；对侧关联仅存于版本链 reason 字符串。

**设计**：
- 新表 `conflicts`（v21 迁移批）：`id TEXT PRIMARY KEY`（ULID，单调生成于序列化域内——R-M64-8 教训）/ `owner TEXT NOT NULL` / `kind TEXT NOT NULL`（`on_write_suspect` | `audit_unverifiable`）/ `left_id TEXT NOT NULL` / `right_id TEXT`（on_write: left=旧条 right=新条；unverifiable: left=记忆 id，right NULL）/ `status TEXT NOT NULL DEFAULT 'open'` / `evidence TEXT`（LLM 裁决理由摘要，**脱敏后**入表——redact.rs 通道）/ `resolution TEXT` / `resolved_by TEXT` / `resolved_at TEXT` / `created_at TEXT NOT NULL`。
- 落表接线：`audit_write` NewSuspect 分支 + `audit_pass` Unverifiable 分支各加落行 + 事件 additive（新 kind `conflicts.opened`，payload `conflict_id/left/right/kind`）。既有置 Conflict 行为不变。
- REST 两路由：
  - `GET /api/conflicts?status=open|resolved|all&limit=`——审阅队列（owner 硬门：本人库；超管全量——沿 transcripts 列表 M53 门形态）。
  - `POST /api/conflicts/:id/resolve`——body `{action: confirm|dismiss, keep?: left|right}`。confirm 必带 keep（on_write 双侧时）：被弃侧走既有 archived 链（reason=`conflict resolved by <actor>: keep <kept_id>`，版本链可回滚），kept 侧与 dismiss 场景下处于 Conflict 态的记忆恢复 active；unverifiable 单侧 confirm = 恢复 active。事件 `conflicts.resolved`（payload additive）。裁决走 M78 effective_owner 语义（operator 可追）。
- 队列行为：一 conflict 行单次裁决（resolved 后不可再裁——409）；目标记忆已被外部变更（非 Conflict 态且非 active）时 409 记档。

## A4 dream 审计资源（run_id 贯穿 + 只读 REST 化）

**现状**：十 pass 事件（`dream.encode` … `dream.promote`）payload 各自带计数键但**无 run id**——同轮调度与跨轮事件无法区分聚合；serve 无任何 dream 路由（观测面仅 `/api/stats` 冻结五键）。

**设计**：
- run_id 注入：`dream_sched` 每轮首生成 ULID 存 `Lingtai` 进程内 `run_context`（`Arc<RwLock<Option<String>>>`，轮尾 clear）；**单点注入验证先行**——若十 pass 事件均走 `lt.append_event` 门面单点，则门面读 context 自动向 payload 注 `run_id` additive 键（十 pass 零改动）；非单点则 fallback 十处显式传参（实现首步定夺，spec 不预绑）。
- 手动/并发语义：scheduler 单轮串行（现状），run_context 生命周期与轮对齐；CLI `lingtai dream` 直跑路径置 None（无 run 语义，事件不带 run_id——与 legacy 桶同形）。
- REST 两路由（只读，**不做手动触发**——不在 backlog 本意，重操作递延）：
  - `GET /api/dream/runs?limit=`——events 按 `dream.*` 倒序按 run_id 聚合：每 run 行 `{run_id, started_at, passes: [{kind, at, payload 计数摘要}]}`；无 run_id 的历史事件归 `run_id: null` legacy 桶（单行聚合或省略——实现取省略，记档）。
  - `GET /api/dream/runs/:id`——单 run 十 pass 明细（全 payload）。
- `/api/stats` 冻结五键零触碰。

## A2 结论级引用（SearchHit 补 sources + 消费面核验）

**现状**：`SearchHit { id, score, snippet, explain }`（index.rs:86-93）无 sources；但 REST `/api/search` 与 MCP mem_search 消费面均 `get` 回填 `MemoryDto`（**已含 sources**，mcp lib.rs:42）——**消费面大半已覆盖，A2 实质缩窄**（backlog 立项核验点看的是 core 结构体，防误报复核漏了消费面）。

**设计**：
- `SearchHit` 加 `pub sources: Vec<String>`（serde `default` + `skip_serializing_if` 空——序列化 additive 稳定）；组装点 lib.rs:1975 就地 `m.sources.clone()`（该处已有 Memory 行，零额外查询）。
- 消费面核验（T6 落实）：explain 路径（REST `?explain=1` 若回 SearchHit 原生结构则直接受益）与 `graph_hits` 面的 sources 可见性，补测试锁定；REST 非 explain 路与 MCP 面维持 MemoryDto 现状（已覆盖，零改动）。
- **记档**：A2 在 backlog 防误报复核表补一行（消费面已覆盖事实），防后续重复立项放大。

---

## 迁移与版本

- v21 一批（A6 untrusted 列 + A3 conflicts 表），sqlite（`sqlite.rs:115` SCHEMA_VERSION）与 pg（`pg.rs:90`）**双双升 21**（双后端独立常量坑——M83 教训，两处都改+迁移阶梯+自愈探针）。
- **撞号预警**：在飞 M85（记忆级 TTL）大概率同升 v21——合并时后到者 rebase 改号 v22（开线即记，合并协议处理）。

## 路由与文档滚动

- REST 路由 +4（`GET /api/conflicts`、`POST /api/conflicts/:id/resolve`、`GET /api/dream/runs`、`GET /api/dream/runs/:id`）——api.md 以现值为基数滚动（M73 七处滚动先例，T7 全库核）。
- 事件 kind +2（`conflicts.opened` / `conflicts.resolved`）——architecture/api 事件面滚动。
- docs 双语滚动：api.md（路由+参数+事件）、architecture.md（治理面）、configuration.md（若 capture 参数入示例注释——零生效键铁则注意）、backlog round2 回标五条领取状态。
- README 特性速览：治理包一条 bullet（A 组五条）。

## 任务切分（七任务）

1. **T1 A7 NOT 过滤**：MemFilter 扩展 + 双后端下推 + serve 入参 + 等价测试。
2. **T2 v21 迁移批 + A6 隔离**：双后端列/表迁移 + NewTranscript/capture 参数 + encode 门下推 + untrusted 行零提炼断言。
3. **T3 A3 落表逻辑**：audit_write/audit 两分支落 conflicts + `conflicts.opened` 事件 + 测试。
4. **T4 A3 REST 裁决面**：队列/裁决两路由 + 状态机四分支 + owner 门 + 测试。
5. **T5 A4 run_id**：context 单点注入（先验证单点性）+ dream runs 两路由 + 测试。
6. **T6 A2 sources**：SearchHit 字段 + 组装填充 + explain/graph_hits 面核验 + 测试 + backlog 防误报补行。
7. **T7 docs 滚动**：双语四板块 + backlog 回标 + README。

## 零漂移锚（全任务门槛）

- 缺省无参数：搜索/capture/dream 行为逐字节不变；既有全量测试+验收脚本不改照绿。
- MCP wire 零触碰（八工具签名/参数/响应形状不变）。
- `/api/stats` 冻结五键不动；`config.example.toml` 零生效键不动（A 组五条**无新配置键**——untrusted 是请求参数非配置）。

## 递延池（记档不领）

- MCP `mem_capture` untrusted 参数（wire additive 可行但本线 REST-only 收口）；ingest CLI `--untrusted` 旗标；A3 冲突对 LLM 证据全文持久化（现摘要）；A4 手动触发 `POST /api/dream/run`；A7 knn 前置 NOT 下推；A2 `source_excerpts`（指针→原文摘录懒惰解析，Honcho 式引用片段）。
