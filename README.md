# LingTai 灵台

> 灵台清明，万念有序。

LingTai 是面向个人与团队的 Agent 记忆中枢服务（Rust workspace，6 crates）：以可插拔存储后端（**缺省 SQLite** 单机零配置；团队部署可切 PostgreSQL 三件套——事实表 + pgvector 向量 + pg_search BM25）为唯一事实源沉淀记忆与会话底账（transcripts），经 MCP/REST 统一供 Claude Code、Codex、Cursor 等客户端检索与写入；会话只注入 ≤200 行记忆索引，细节由 Agent 按需深读。

本文是**使用手册**：怎么装、怎么接、怎么配、怎么用、怎么验。设计原理与逐里程碑修订账见 [design.md](design.md)（实现现状全景，§16 配置全参考 / §17 冻结契约 / §18 测试体系）；现行权威 spec 在 `docs/specs/`；「为什么」的裁决链账本在 `.superpowers/sdd/<plan>/progress.md`。

> 本文按 main 分支代码现状编写（2026-11-25，M46 交接通道 + M47 实体图谱落地后）。关键数字：**CLI 15 子命令 · REST 30 路由 · MCP 工具五件套 · dream 十级 pass · 存储迁移 v1..v14 · 多 Agent 采集 10 实现 + 2 stub**。

## 架构总览

五层结构：**L0 底账层**为可插拔存储后端（`StoreBackend` 契约：缺省 SQLite（WAL）单机零配置；团队部署切 PostgreSQL 三件套），存核心表（memories / memory_versions / transcripts / events / 向量缓存 / scope_acl / dream_state / gen_cache / users / memory_edges / project_team / handoffs / entities / entity_relations），配快照备份（sqlite `.db` / PG `.dump`）与 Markdown 导出逃生舱（sqlite 专属）；**L1 服务层**是 `lingtai serve`（REST 30 路由 + MCP streamable-http + Web UI 零 JS + 备份循环 + dream/ingest 调度），为唯一写入点，检索 BM25 分路——SQLite 形态本地 tantivy（jieba 中文分词），PG 形态缺省 pg_search 内置（tantivy 为显式逃生舱）；配置 `[llm.embedding]` 后升级为混合检索；**L2 提炼层**（`lingtai-dream`）做会话流水→记忆的离线固化：十级 pass（编码/矛盾审计/升级/归并/画像/衰减/链接/实体图谱/晋升，encode 内另挂 on-write 矛盾钩子），LLM 产出自动批准直接生效（M30 政策）；**L3 适配层**面向 Claude Code / Codex / Cursor 等：MCP 为主（五件套工具 + `lingtai local` 本地网关 + hooks 三脚本）、文件标准兜底（watch / pull / export）；**L4 治理层**做资产化、所有权与 ACL（token 鉴权 / 多用户账号 / scope ACL / 写入门禁）。索引目录与导出 Markdown 均为可随时重建的视图，损坏即重建。

Workspace 布局（cargo workspace，Rust 1.85 / edition 2024）：

```
lingtai/
├── crates/
│   ├── lingtai-core/    # 领域内核：model（类型/状态机）、backend（StoreBackend 契约）、sqlite/pg（双后端逐测试等价）、
│   │                    # graph（GraphBackend 三实现：relational/AGE/Neo4j）、index（tantivy BM25 + jieba）、vector（RRF 融合）、
│   │                    # llm、redact、tpointer（lt:t: 等指针解析）、export（Markdown 逃生舱）
│   ├── lingtai-dream/   # L2 离线提炼十 pass：encode（内挂 audit_write 钩子）/ audit / upgrade / merge / profile /
│   │                    # decay / link / entity（M47 实体三元组）/ promote（M44 晋升与泛化）
│   ├── lingtai-ingest/  # 多 Agent 会话采集适配层（adapters/ 10 实现 + 2 stub）+ 切段/脱敏/时间保真公共层
│   ├── lingtai-mcp/     # MCP 工具五件套 + DirectBackend（stdio 直调）/ RestBackend（网关转发）两形态
│   ├── lingtai-serve/   # axum：REST /api + MCP /mcp + Web UI（搜索/审核/详情/ACL/用户/统计/交接）+ 备份 + 调度 + auth
│   └── lingtai-cli/     # 二进制 lingtai：serve | local | save | search | get | index | export | gen | embed |
│                        # watch | import | pull | eval | config | doctor（15 子命令）
├── config.example.toml          # serve 配置示例（零生效键，全注释）
├── config.server.example.toml   # 团队 PG 部署模板
├── integrations/claude-code/    # Claude Code 接入物（hooks 三脚本 / settings 模板 / 记忆规范）
├── environments/pg17-all/       # 测试容器定义（PG17 三合一）
└── data/                        # 运行时数据目录（gitignore）
```

运行模式：

| 模式 | 命令 | 部署位置 | 职责 |
|---|---|---|---|
| 服务模式 | `lingtai serve` | 内网服务器（或本机） | REST + MCP(http) + Web UI；唯一写入点；快照备份；dream/ingest 离线调度 |
| 本地网关 | `lingtai local` | 每台个人电脑 | stdio MCP（Claude Code 等）+ `/mcp` http 反代（默认 `127.0.0.1:8421`），统一转发 serve |

**存储迁移账（v1..v14，SQLite `PRAGMA user_version` / PG `schema_migrations`，双后端 SCHEMA_VERSION = 14）**：

| 版本 | 内容 |
|---|---|
| v1 | 四张核心表 memories / memory_versions / transcripts / events |
| v2 | transcripts 按 (machine, session_id) 去重 + 唯一索引 |
| v3 | dream_state 键值水位表 |
| v4 | PG memory_vectors + pgvector 扩展 |
| v5 | SQLite mem_vec 迁 sqlite-vec vec0 虚拟表 |
| v6 | scope_acl 权限表 |
| v7 | gen_cache 生成物缓存（当前仅 L0） |
| v8 | users 用户账号表（token 只存 sha256 hex） |
| v9 | PG 专属 pg_search bm25 索引（仅 pg_search 模式执行 DDL，tantivy 逃生舱空集照记账） |
| v10 | transcripts owner 列 + 唯一索引换代 (owner, machine, session_id)（租户隔离） |
| v11 | memory_edges 边表（M21 图谱化，无向边 canonical 序） |
| v12 | project_team 归属表（M44 项目 → 团队映射） |
| v13 | handoffs 交接单表（M46，双索引收件箱/发件箱） |
| v14 | entities + entity_relations 实体图谱两表（M47） |

**自愈教义**：版本账 ≥N 而表/列/索引缺失（被 DROP 等）→ 重启/重连时 info 日志 + 单事务幂等补建**空表**——结构自愈、数据不恢复（账号/授权行按 runbook 重建，向量行 `lingtai embed` 回填）。前向守卫：库版本高于程序版本时拒绝打开（防旧程序开新库）。

## 快速开始

```bash
# 1. 构建
cargo build --release
# 2. 配置（可选；不生成则用内置默认：bind 0.0.0.0:8420、数据目录 ./data）
cp config.example.toml config.toml
# 3. 启动服务
./target/release/lingtai serve --config config.toml
# 4. 客户端接入（本机另开终端）：
#    `lingtai config set server_url http://127.0.0.1:8420`（写 ~/.lingtai/config.toml），或直接用环境变量：
export LINGTAI_URL=http://127.0.0.1:8420
./target/release/lingtai save "用户偏好 TOML 配置而非 YAML" --type semantic --title "配置格式偏好" --tags prefs
./target/release/lingtai search "配置偏好"
./target/release/lingtai get <ULID>
./target/release/lingtai doctor   # 连通性自检（REST /api/index + MCP /mcp 握手 + 后端/鉴权探测；失败退出码 1）
```

**写入与审核生命周期**：`lingtai save`、REST `POST /api/memories`、MCP `mem_add` 的新记忆**恒落 pending**，经 Web UI `/review` 页或 REST `POST /api/memories/{id}/status` 人工裁决后 active；dream 各管道的 LLM 产出按 M30 自动批准政策直接 active（见「dream 离线固化」节）。唯一例外是 watch push（upsert-by-source 新 source 直落 active，可被 `[governance] require_approval` 门禁拦成 pending）。任何自动动作都可经版本链回滚翻案。

`lingtai export` 可随时把数据目录导出为 Markdown 树（逃生舱，不走 REST，直读 `--data-dir`）。sqlite 专属：数据目录须已有 `lingtai.db`，缺失时报错退出（不静默新建空库）；PG 后端的逃生舱 = pg_dump 快照。缺省只导记忆层（全状态 + 画像）；`--with-transcripts` 追加 T0 原文（`transcripts/<owner>/<id>.md`，frontmatter 含 owner/machine/project/session_id/agent/at/truncated/chars_total），单行按 `--transcript-max-chars`（缺省 24000，`0` = 不截断）截断并如实标记，不静默截。重复导出幂等覆盖。

## 接入 Claude Code

接入物在 `integrations/claude-code/`：

| 文件 | 用途 |
|---|---|
| `settings.example.json` | MCP server + SessionStart/SessionEnd/PreCompact hooks 配置模板 |
| `hooks/session-start.sh` | 会话启动注入 `lingtai index` 记忆索引（≤200 行；lingtai 缺失或失败均静默退出 0，绝不阻塞会话） |
| `hooks/session-end.sh` | 会话结束读 stdin JSON 的 `transcript_path` / `session_id`，POST `/api/capture` 归档底账 |
| `hooks/precompact.sh` | `/compact`（手动与自动）压缩前把记忆索引作为压缩摘要指令注入（≤10000 字符；静默退出 0 绝不阻塞） |
| `CLAUDE-memory.md` | 给 Agent 的记忆使用规范（何时 mem_search / mem_add / mem_get；含会话启动检索序——先 `type=user` 画像 + `type=semantic` 知识块，需要过程细节再全类型检索） |

接入步骤：

1. **MCP**：确保 `lingtai` 在 PATH，将 `settings.example.json` 中 `mcpServers.lingtai`（即 `lingtai local` 网关）复制进项目 `.claude/settings.json`（或 `~/.claude/settings.json`）；`env.LINGTAI_URL` 指向 serve 地址。
2. **Hooks**：把 `hooks` 三处命令中的 `/path/to` 替换为本仓库实际路径。可选环境变量：`LINGTAI_USER`（索引 scope，缺省 `default`）、`LINGTAI_URL`（上报地址；缺省时 CLI 读 `~/.lingtai/config.toml`，session-end 回落 `http://127.0.0.1:8420`）、`LINGTAI_TOKEN`（serve 开鉴权时的凭证；CLI 自动注入，session-end 直连 curl 显式携带）。
3. **记忆规范**：把 `CLAUDE-memory.md` 并入项目 `CLAUDE.md`，让 Agent 遵守先检索后回答、semantic 需两个独立场景验证等铁则。

### MCP 工具五件套

参数 JSON key 统一为 `type`，与 CLI `--type`、REST `?type=` 一致：

| 工具 | 语义 |
|---|---|
| `mem_search(query, type?, scope?)` | 检索（scope 支持尾星前缀语法）。**返回包络（M47 起 breaking，R-M47-6）**：`{"hits": [...], "graph_hits": [...]?}`——旧版为裸数组，外部按数组索引消费的客户端需迁到 `.hits`；`graph_hits` 为实体图谱独立上下文块（见「实体图谱」节，功能关闭时不出现该键） |
| `mem_get(id)` | 按 id 深读单条记忆；additive 附 `sources_readable` 键（存在可下钻指针时为 true） |
| `mem_add(type, body, title?, scope?, tags?, sources?)` | 写入，恒落 pending 待审 |
| `mem_capture(kind, payload?)` | 会话流水归档（SessionEnd hook 同一服务端路径） |
| `mem_source(id)` | 按记忆 sources 聚合回溯指针：`lt:t:` transcript 指针回溯 T0 原文 + `lt:e:`/`lt:promote:`/`lt:generalize:` 记忆指针族下钻关联条目（不递归——对条目 id 显式 mem_get 全文）；未命中回 null |

**指针族（sources 里的可回溯指针）**：记忆的 `sources` 数组携带指针，`mem_source` / `GET /api/transcripts/:id` 消费：

| 指针 | 指向 | 产侧 |
|---|---|---|
| `lt:t:<machine>:<session_id>:<hash16>` | transcript 原文行（T0；内容寻址 FNV-1a 64 哈希） | capture 上传（旧格式 `lt:t:<machine>:<date>:<id>` 存量不迁移） |
| `lt:e:<id>` | 升格簇的 episodic 原件 | dream upgrade |
| `lt:file:<相对路径>` | watch 同步的源文件 | watch push |
| `lt:profile:<user>` | 画像件的聚合输入库 | dream profile |
| `lt:promote:<原id>` / `lt:generalize:<原id>` | 晋升/泛化的个人库（/项目库）原件 | dream promote（M44） |

direct 形态（serve 直挂 `/mcp`，进程内直调 core）与 rest 形态（`lingtai local` 网关转发）同 schema；正文 24k 字符截断同界。治理注记：多用户部署下 serve 直挂 `/mcp` **仅超管可用**（rmcp 会话层不携带逐请求身份），普通成员走 `lingtai local` 网关或 CLI 直连 REST。

**`mem_source` 回溯语义细节**：`kind="transcript"` 条目 `{kind, pointer, status, content?, truncated, pointer_hash?, note?}`——status ∈ **exact**（原文逐字节在场）/ **changed**（哈希不等——回当前最新行 + 指针旧哈希 + note「已非编码时原文」，不静默对照）/ **missing**（无行 / team scope 等不可回溯 + note 说明，与 404 不同义）；`kind="memory"` 条目 `{kind, pointer, id, type, title?, status, excerpt}`——status 为原件**行状态**（pending/active/conflict/archived——archived 亦可下钻：M30 升格同轮归档的原件仍可溯源）或 missing（无行 + note），excerpt = body 前 200 字符，**不递归**（Agent 对条目 id 显式 mem_get 全文 / mem_source 再下钻 T0）；两类条目按持有记忆 sources 序混排，非指针 source 不进聚合。direct 形态无身份链、行级门锚 = 记忆 scope owner（多用户部署下超管经 `/mcp` 可按 scope 回溯他人租户 T0 原文；rest 形态同场景被端点 `?owner=` == 请求者门从严 404）。`mem_get` 的 `sources_readable` 键：`lt:t:` 或记忆指针族任一在场 → true，Agent 可感知可回溯性，旧客户端忽略新键。

### transcript 归档与 T0 原文回溯

`kind="transcript"` 的 capture 按 `(owner, machine, session_id)` **upsert**——同一会话重传全量只保留最新一行。**owner = 呈递 token 解析出的用户名**，请求体任何 owner 字段服务端忽略（租户不可客户端声明）；未鉴权/单 token 恒 `"default"`。替换带三态判定（Unchanged / Growth / Rewrite）：**Rewrite**（回退/分叉/改写）触发旧 source 记忆**软失效联动**——命中 status ∈ {pending, active} 者批量置 conflict（不删除、版本链可回滚、落 `memories.invalidated` 审计事件）；具名 owner 只软失效本人库的命中（alice 的 rewrite 不动 bob 的记忆），`[dream] invalidate_on_rewrite = false` 可只判定不联动。Unchanged/Growth 无副作用。

**T0 原文回溯（`GET /api/transcripts/:id` 双语义端点）**：Agent 沿记忆里的 `lt:t:` 指针回读 transcript 原文。`:id` 为 ULID 行 id 时直读该行（行 owner == 请求者 → 200，他人行/无行 → 404 同文案，越权 ≠ 不存在不区分）；为 `lt:t:` 指针串（`: → %3A` URL 编码）时 `?owner=` 必带且必须 == 请求者，按内容寻址哈希门控（匹配 → exact；不等 → changed + 当前最新行 + pointer_hash；无行 → 200 + missing——指针解析结果而非错误）。响应含 `{status, id, owner, machine, project, session_id, agent, at, content, truncated, pointer_hash?}`，`?max_chars=` 钳 [1,24000] 缺省 24000。原文**未脱敏**（本人租户限制是安全边界）。**M46 交接通道扩展**：pending/accepted 交接单的 to 方可沿 session_refs 下钻 from 方会话原文（窄放行，见「交接通道」节）。

与 `GET /api/l0` 的关系：**原文层 vs 摘要层分立**——`/api/l0` 是 LLM 中文摘要（gen 消费、gen_cache 缓存、按请求者 owner 过滤的滚动窗口，`[gen] l0 = false` 时 404），`/api/transcripts/:id` 是原文直读，两者不并族。

**PreCompact 输出契约**：PreCompact 不支持 `hookSpecificOutput.additionalContext`（官方仅文档化于 SessionStart/UserPromptSubmit 等事件）；受支持的注入通道是 exit 0 且不阻塞时 stdout **纯文本**整体作为压缩摘要 instructions。故 `precompact.sh` 走纯文本 stdout、不走 JSON——stdout 以 `{` 开头会被按 JSON 解析、字段尽数丢弃，等于注入失效。索引为空时不输出任何内容。

## REST API 速览

30 个 route（一 route 可多 method）；权限三层：鉴权中间件（无鉴权 = 信任态放行）→ scope 级 `ScopeGuard`（reader/writer/admin，见「安全与多用户治理」节）→ 管理面仅超管。所有 `/api/*` 响应带 `x-lingtai-storage: sqlite|postgres` 只读头。

| 路由 | 方法 | 权限 | 语义 |
|---|---|---|---|
| `/api/search` | GET | reader+ | 检索（`?type=&scope=&limit=&since=&until=&explain=1`；响应 additive `graph_hits` 块——实体图谱开启且有锚时） |
| `/api/memories` | GET / POST | list=reader+ · save=writer+ | 列表 / 保存（save 恒 pending） |
| `/api/memories/upsert-by-source` | POST | writer+ | watch push 落点（mtime 仲裁；新 source 受 require_approval 门禁） |
| `/api/memories/{id}` | GET / PATCH | reader+ / writer+ | 读单条 / 编辑（版本链） |
| `/api/memories/{id}/status` | POST | admin+ | 审核裁决（置 active / conflict / archived） |
| `/api/memories/{id}/versions` | GET | reader+ | 版本链 |
| `/api/memories/{id}/rollback/{version_no}` | POST | admin+ | 回滚（archived 复活唯一正门） |
| `/api/capture` | POST | writer+ | transcripts/事件归档（owner = token 身份，不可声明） |
| `/api/index` | GET | reader+ | 索引视图（session-start hook 消费） |
| `/api/admin/embed-backfill` | POST | **仅超管** | 向量嵌入回填（`lingtai embed` 消费） |
| `/api/graph` | GET | reader+ | 记忆图谱邻域查询（`?seed=&hops=1\|2&scope=`） |
| `/api/stats` | GET | 已认证 | 运营统计（dream 段恒五键） |
| `/api/l0` | GET | 已认证 | L0 会话摘要（本人 owner 窗口；`[gen] l0=false` → 404） |
| `/api/transcripts/{id}` | GET | 已认证 | T0 原文回溯（ULID 直读 / `lt:t:` 指针双语义；交接单窄放行） |
| `/api/handoffs`（+`/{id}` 与 accept/done/cancel/redirect/decline 五动作） | POST/GET 等 | 见「交接通道」节 | 交接单（7 路由） |
| `/api/acl`（+ `PUT/DELETE /api/acl/{scope}`） | GET / PUT / DELETE | **仅超管** | scope 授权行管理 |
| `/api/project-team`（+ `/{project}`） | GET / PUT / DELETE | **仅超管** | project → team 归属表 |
| `/api/users`（+ `/{u}/reset-token`、`/{u}/disable`、`/{u}/enable`、DELETE `/{u}`） | GET/POST/DELETE | **仅超管** | 用户账号管理（token 一次性返回；最后超管行禁删 409） |

挂载面：REST `/api` + MCP `/mcp`（streamable-http；多用户模式仅超管直连）+ Web UI（`/` 搜索、`/review` 审核、`/memories/{id}` 详情与版本、`/stats`、`/acl`、`/users`、`/project-team`、`/graph` SVG 邻域页、`/ui/export` 导出——全部零 JS）+ `/login` 提示页（仅鉴权开启时）。

## 配置参考

**服务端配置**（`lingtai serve --config`；完整注释示例见 `config.example.toml`——冻结契约：该文件零生效键，只作注释字典；团队 PG 模板见 `config.server.example.toml`）：

```toml
[server]
bind = "0.0.0.0:8420"     # 监听地址
# auth_token = "<长随机串>" # Token 鉴权（M8）：缺省不写 = 关闭；写入非空值 = 开启（bootstrap 超管通道）。
#                           # 多用户账号已迁库（M15），出现旧 [auth] 段启动报错——账号由超管经 POST /api/users 创建

[storage]
backend = "sqlite"        # sqlite（缺省）| postgres（团队部署；dsn 缺失/连不上启动报错，绝不回退 sqlite）
data_dir = "./data"       # sqlite 库/tantivy 索引/快照目录（postgres 时仅承载快照）

[backup]
strategy = "snapshot"     # 仅支持 snapshot
interval_secs = 300       # 快照间隔
keep = 24                 # 保留份数
```

可选配置段（整段缺省 = 能力关闭，降级铁则：缺什么降什么，不报错）：

| 节 | 键 | 一句话语义 |
|---|---|---|
| `[storage.postgres]` | dsn（必填）/ max_pool（8）/ bm25_backend（pg_search 缺省 \| tantivy 逃生舱）/ graph_backend（M23 回落键）/ guard_probe_secs（M25 探活，缺省 30，0 = 关） | PG 团队部署，见「团队部署」节 |
| `[storage.graph]`（+ `[storage.graph.neo4j]`） | graph_backend（relational \| age \| neo4j，M24 权威键）；neo4j 三键 uri/user/password 必填 | 图谱查询面引擎选择，见「图谱查询面」节 |
| `[llm.chat]` | base_url / model / api_key / enable_thinking（M28） | dream/查询改写/QA-judge 的 chat 端点（OpenAI 兼容） |
| `[llm.embedding]` | base_url / model / dims（1024） | 混合检索向量路 + dream link/entity 候选 |
| `[llm.reranker]` | base_url / api_key / format（tei 缺省 \| cohere）/ model | 条件精排（M26 双形态） |
| `[dream]` | schedule_secs（3600，0 = 关）/ default_user / audit_sample（20）/ audit_on_write（true）/ upgrade_scan（2000）/ merge_scan（1000）/ decay_soft_days（90）/ decay_hard_days（180）/ redact（true）/ profile（true）/ promote 五键（promote / promote_scan=500 / promote_confidence_floor=0.7 / generalize_confidence_floor=0.8 / promote_dedup_sim=0.6） | dream 十级开关与水位参数，见「dream 离线固化」节 |
| `[dream.link]` | top_n（8）/ sim_floor（0.35） | 记忆图谱链接级，见「记忆图谱」节 |
| `[dream.entity_graph]` | enabled（**缺省 false**）/ hops（1，钳 1..=2） | 实体图谱 pass 开关（成本闸门须显式开启），见「实体图谱」节 |
| `[ingest]` | agents（空 = 不启动调度）/ interval_secs（300）/ quiet_secs（120） | 多 Agent 增量采集调度，见「lingtai import 与多 Agent 采集」节 |
| `[governance]` | require_approval（前缀模式列表） | 写入门禁（watch push 新 source 落 pending），见「安全与多用户治理」节 |
| `[gen]` | l0（true）/ l0_sessions（8）/ l0_lines（15） | L0 会话摘要层（`GET /api/l0`；false = 端点 404，gen 降级省段） |
| `[search]` | recency_weight（0.1）/ confidence_weight（0）/ recency_tau_days（30）/ rrf_k（60）/ bm25_road_weight / vec_road_weight（1.0/1.0）/ hybrid_recall（30）/ rerank_top（20）/ rerank_context（plain \| meta）/ query_rewrite（false）/ query_rewrite_roads（bm25）/ graph_weight（0 = 图路关）/ edge_weight_floor（0）/ mmr_lambda（0.0 = MMR opt-in） | 检索调优，见「混合检索与向量召回」节；改值用 eval 同 seed A/B |
| `[search.type_weights]` | 五 type 显式键（正浮点，缺省无子表 = identity） | type 路由加权（M36）：混合排序段逐行乘 type_w；实测 ×1.5 档画像面 +20 点，**不进生产缺省**，画像/偏好密集负载可开 |

**快照与停机**：快照两步原子写（先 `.tmp` 再 rename，强退至多留残留，启动自动清扫）；serve 优雅退出——首个 SIGINT/SIGTERM 停止接入、在途请求排空（10s 超时强退，退出码 0），排空期内第二个信号立即退出。

**客户端配置**（`~/.lingtai/config.toml`，`lingtai config` 命令管理；`env LINGTAI_URL` 覆盖 server_url、`env LINGTAI_TOKEN` 覆盖 auth_token）：

```toml
[client]
server_url = "http://127.0.0.1:8420"   # 服务端地址；env LINGTAI_URL 可覆盖
gateway_bind = "127.0.0.1:8421"        # `lingtai local` 的 http 反代监听地址
memory_dir = ""                        # `lingtai watch` 的同步根目录（空 = 未启用；与 Claude Code autoMemoryDirectory 同目录）
watch_scope = "personal:default"       # `lingtai watch` 同步的 scope
# default_user = "default"             # `lingtai local` 网关 mem_add 无 scope 的缺省落点用户段（落 personal:<default_user>）
# shared_cache_dir = ""                # `lingtai pull` 缺省输出目录（再缺省 ~/.lingtai/shared-cache）；配置后 watch 顺带刷 OKF 树
# auth_token = "<serve 的 auth_token>" # 鉴权凭证：env LINGTAI_TOKEN 优先；空/缺省 = 不发送；config show 展示为尾 4 位脱敏
```

## CLI 参考

二进制名 `lingtai`（`crates/lingtai-cli`）。客户端命令按 `LINGTAI_URL` 环境变量 > `~/.lingtai/config.toml` > 内置默认的优先级定位服务端；鉴权凭证同链：`LINGTAI_TOKEN` > `[client] auth_token` > 不发送。全局选项：`-l/--log-level <error|warn|info|debug|trace>`（缺省 warn，日志走 stderr，stdout 是数据通道）与 `--config <PATH>`（客户端配置路径覆盖；serve/local 子命令另带同名 --config 且语义不同——以子命令语义为准）。

| 子命令 | 参数 | 说明 |
|---|---|---|
| `lingtai serve` | `--config <PATH>`（可选） | 启动 REST/UI/MCP 服务；此处 --config 是**服务端 TOML**，缺省内置默认（bind `0.0.0.0:8420`、`./data`） |
| `lingtai local` | `--config <PATH>`（可选） | 本地网关：stdio MCP server + `/mcp` http 反代；此处 --config 是**网关客户端配置**，缺省 `~/.lingtai/config.toml`；mem_add 无 scope 缺省落 `personal:<[client] default_user>` |
| `lingtai save <TEXT>` | `--type`（缺省 episodic）、`--title`、`--scope`（缺省服务端回填 `personal:default`）、`--tags`（逗号分隔） | 保存一条记忆（恒 pending）；成功时最后一行打印新记忆 ULID |
| `lingtai search <QUERY>` | `--type`、`--scope`、`--limit`（缺省 20）、`--csv`、`--json` | 全文检索；默认表格输出（含 id 列），--json 优先于 --csv |
| `lingtai get <ID>` | | 按 ULID 读取单条记忆，打印 JSON；未命中退出码 1 |
| `lingtai index` | `--scope`（缺省 `personal:default`）、`--max-lines`（缺省 200） | 打印 scope 索引视图（MEMORY.md 列表文本） |
| `lingtai export` | `--out`（缺省 `./export`）、`--data-dir`（缺省 `./data`）、`--with-transcripts`、`--transcript-max-chars`（缺省 24000，0 不截断） | 直连数据目录导出 Markdown（不走 REST）；sqlite 专属，PG 逃生舱 = pg_dump |
| `lingtai gen` | `--target <agents-md\|cursor-rules>`（必填）、`--out`、`--scope`、`--project <SLUG>`（仅 agents-md）、`--machine <M>` / `--agent <A>`（仅 agents-md，交接单注入路由键） | 从 active 记忆生成 Agent 规则文件（走 REST，见下专节） |
| `lingtai config` | `init` / `show` / `set <KEY> <VALUE>` | 客户端配置管理（key：`server_url`、`gateway_bind`、`memory_dir`、`shared_cache_dir`、`watch_scope`、`default_user`、`auth_token`，写 `[client]`；auth_token 在 show 中尾 4 位脱敏） |
| `lingtai doctor` | | 连通性检测：GET `/api/index` + POST `/mcp` initialize 握手，表格输出 OK/FAIL + 后端显示一行（`x-lingtai-storage` 头）+ 鉴权探测一行；任一失败退出码 1 |
| `lingtai embed` | `--batch <N>`（缺省 32） | 向量嵌入回填：REST 调 `POST /api/admin/embed-backfill`（服务端持有 embedder），幂等可重复 |
| `lingtai watch` | `--dir`（缺省 `[client] memory_dir`）、`--debounce-ms`（缺省 2000）、`--pull-secs`（缺省 30） | auto memory 目录跨机双向同步（走 REST，见下专节） |
| `lingtai pull` | `--out`（缺省 `[client] shared_cache_dir`，再缺省 `~/.lingtai/shared-cache`） | 共享记忆 OKF 文件树拉取（离线检索兜底，见下专节） |
| `lingtai import` | `<AGENT>`（必填）、`--path`、`--since <RFC3339>`、`--limit <N>`、`--dry-run` | Agent session 历史导入（多 Agent 采集，走 REST `POST /api/capture`；幂等可重放；见下专节） |
| `lingtai eval` | `--suite`（缺省 synth-zh-100，与 `--dataset-file` 互斥）、`--dataset-file`、`--k`（缺省 5,20）、`--embedding-url/--embedding-model`（成对）、`--json`、`--seed`（42）、`--adopt`、`--data-dir`、`--warmup-secs`、`--pg-dsn`（与 `--data-dir` 互斥）、`--qa-judge`、`--qa-context-date`、`--qa-bootstrap-context`、`--qa-per-query`；env `LINGTAI_EVAL_EXTRA_TOML` | 检索质量评测（自起临时 serve，不碰真实库），见「检索质量评测」节 |

`--type` 取值：`episodic | semantic | procedural | feedback | user`。

### `lingtai gen`：Agent 规则文件生成

把 serve 里 **active** 的 semantic（规则）与 procedural（流程）记忆渲染成 Agent 可直接消费的规则文件。gen 是纯 REST 消费方（每类各拉一次 `status=active&limit=200`，任一命中上限时 stderr 提示截断），不直连数据目录：

```bash
export LINGTAI_URL=http://127.0.0.1:8420
lingtai gen --target agents-md                 # 写 ./AGENTS.md
lingtai gen --target agents-md --scope team:eng --out docs/AGENTS.md
lingtai gen --target agents-md --project lingtai --machine mac-1 --agent claude-code
lingtai gen --target cursor-rules              # 写 ./.cursor/rules/lingtai-<id>.md
```

agents-md 结构（各段失败均降级省段不阻塞，缺省空集时输出逐字节不变）：

- **规则/流程两节**：`## 规则（semantic）` / `## 流程（procedural）`，每条 `### <标题>` + 正文 + 尾行 `> 来源: <id>`；M32 起 semantic 清单按 project 分组（scope 第三段落 `## 项目：<project>` 小节）。`--scope` 省略时跨全部 scope（多用户模式下按行级可见谓词自动收口为该 token 可读的 scope）。
- **L0 段**：头部含 `## 最近会话摘要（L0·未经审核）`——`GET /api/l0` 对该 owner 最近 N 个会话（`[gen] l0_sessions` 缺省 8）做 LLM 中文摘要（≤15 行），未经人工审核的滚动层；**owner 口径：按请求者身份过滤**（owner = token 用户名，他人行不进窗口不占名额；未鉴权/单 token 恒 `"default"`），`--scope` 参数不参与——L0 是底账视图不是记忆库视图；结果按输入指纹缓存（gen_cache，同会话重捕获即变指纹重算），`[gen] l0 = false` / LLM 失败 / 空库时省段。cursor-rules 目标不含 L0 段。
- **项目共享两节（M44，`--project`）**：缺省取 `$PWD` 目录名，显式指定 slug 后追加拉取 `project:<slug>` 库，非空时追加 `## 项目共享规则：<slug>` / `## 项目共享流程：<slug>` 两节——项目库内容经 dream 晋升级自动充实（见「项目晋升」节），未指定或双空列表时不追加任何字节。
- **交接单段（M46）**：追加 `## 发给我的活跃交接单`——拉 `GET /api/handoffs?direction=in&status=pending,accepted` 收件箱活跃单，按 `--machine`/`--agent` 路由过滤（单的 `to_machine`/`to_agent` 为 NULL = 该维不限定恒匹配；参数缺省 = 不限定路由，**不做隐式 hostname 探测**），每单列 from 工作位 / note 四字段摘要 / docs 名单 / 可下钻会话数 / 单据 id。cursor-rules 目标不拉交接单、L0、项目两节。

`--target cursor-rules`：每条一文件 `<out>/lingtai-<id>.md`（frontmatter 仅 description），生成前清理 `<out>` 内旧的 `lingtai-*.md`（只清本工具命名空间）；0 条不创建目录。0 条 active 记忆时 agents-md 仍写文件（两节均「（无）」）；无标题条目以正文前 30 字作展示标题。

### `lingtai watch`：auto memory 跨机同步

把本机 auto memory 目录与 serve 双向同步，多台机器共享同一份文件记忆（纯 REST 消费方）：

```bash
lingtai config set memory_dir ~/.claude/memories/<project-dir>   # 与 Claude Code autoMemoryDirectory 同一目录
lingtai config set watch_scope personal:hjx                      # 可选，缺省 personal:default
lingtai watch                                                    # 前台常驻；ctrl-c 优雅退出
```

- **Claude Code 接入**：把 Claude Code 设置的 `autoMemoryDirectory` 与 `[client] memory_dir` 指向**同一目录**（即该目录下的 `memories/` 子树），Claude Code 写的 auto memory 会被 watch 推到 serve，其他机器 `lingtai watch` 拉回本地同目录，Claude Code 即可直接读到。
- 仅 `<dir>/memories/**.md` 同步为 episodic 记忆（source=`lt:file:<相对路径>`、tags=`["auto-memory"]`）；根目录 `MEMORY.md` 与其余路径一律忽略。upsert 更新时 title 缺省保旧值、tags 整体替换。
- **防回环**：两侧内容相同 → 双向 no-op；不同 → 时间新者胜（文件 mtime vs 条目 modified_at），输者仅 warn。**服务端终审仲裁**：push 落库前以请求 mtime 与条目 modified_at 仲裁——服务端较新且内容不同 → 拒更新（`skipped_stale: true`），旧内容绝不覆盖服务端。
- **守护行为**：启动先全量对齐（**先 pull 后 push**）；此后变更经 notify 防抖触发 push，每 `--pull-secs` 秒 pull 一轮。单次失败仅 warn 下轮重试。
- **删除不传播**：本地删文件不删服务端条目（记忆"只翻转不删除"）；条目被审核置 archived 后，对应文件的后续编辑不自动生效。
- **门禁交互**：`[governance] require_approval` 命中 `watch_scope` 时 push 新条落 pending——pull 只拉 active，批准前文件侧与服务端暂时不一致属预期。
- **共享缓存叠加**：`[client] shared_cache_dir` 配置后，watch 启动对齐后与每轮 pull 顺带单向刷新该 OKF 树（见下节）。

### `lingtai pull`：共享记忆 OKF 本地缓存（离线兜底）

服务端在线时预热的**共享记忆本地文件副本**——serve 不可用时 Agent 以纯文件方式（Read/Grep）检索兜底：

- 拉取 `GET /api/memories?status=active` 全量（行级可见谓词收口）→ 过滤 `personal:` 前缀 → 全五类 + 画像落树。
- **树组织（scope-first）**：scope 段直映目录（`team:eng:proj` → `team/eng/proj/`），单条文件 `<type>/<ULID>.md`（frontmatter + 尾行来源 id），画像单键 `profile.md`；每 scope 一份 `MEMORY.md` 子索引 + 根总索引 + `manifest.toml`（副本新鲜度的唯一事实）。
- **原子与幂等**：内存组装整树 → 临时目录 rename 换入；重跑即重建（服务端消失的条目本地随之消失——快照视图语义，区别于 watch 的删除不传播）；非空无 manifest 的目录报错拒绝（防误删用户文件）。
- **离线语义（只读兜底）**：检索走文件树；写操作 fail-fast（无本地暂存队列）；personal 面 auto memory 本就经 watch 双向同步覆盖。

### `lingtai import` 与多 Agent 采集

多 Agent 会话原始数据采集分两条路，**同键幂等收敛**（去重键 `(owner, machine, session_id)` upsert，重复导入/多路并发安全）：

1. **首次历史导入**：`lingtai import <agent>`（走 REST `POST /api/capture`，与 session-end hook 同端点）：

```bash
lingtai import pi --dry-run          # 先看摘要：会话/段/跳过/脱敏命中/at 范围（零请求）
lingtai import pi                    # 真跑；幂等可重放
lingtai import claude-code --limit 5 --since 2026-11-01T00:00:00Z
lingtai import opencode --path /path/to/other/machine/data   # 导别机数据
```

2. **持续增量采集**：serve 内置 `ingest_sched` 调度器（`[ingest]` 配置节），定时扫描各 Agent 存储目录，会话文件**静默后**（mtime 距今 > `quiet_secs` 且 (mtime,size) 与水位不同）自动入库；与 session-end hook 并行不冲突（hook 抓即时，调度抓漏网与其余 Agent）。水位复用 `dream_state` kv（键前缀 `ingest:`），稳态安静，有动作轮落 `ingest.scan` 事件：

```toml
[ingest]
agents = ["claude-code", "pi", "opencode"]   # 空 = 不启动调度（缺省）
interval_secs = 300                            # 扫描间隔（缺省）
quiet_secs = 120                               # 会话静默判定（缺省）
```

**支持矩阵**（10 实现 + 2 stub）：

| Agent | 默认扫描根（macOS） | 形态 | 状态 |
|---|---|---|---|
| claude-code | `~/.claude/projects/**/*.jsonl` | JSONL 事件流 | ✅ 实测 |
| pi | `~/.pi/agent/sessions/<cwd>/*.jsonl` | JSONL 事件流 v3 | ✅ 实测 |
| opencode | `~/.local/share/opencode/opencode.db` | SQLite 三表（只读） | ✅ 实测 |
| deepseek-harness | `~/.dsh/sessions/<折叠路径>/<session-id>/session.v4.jsonl.zstd` | zstd 多 frame 追加流 JSONL | ✅ 实测（真样本逆向） |
| codex | `~/.codex/sessions/**/rollout-*.jsonl` | JSONL rollout | fixture（待实机） |
| gemini-cli | `~/.gemini/tmp/<hash>/`（最大 json） | JSON history | fixture（待实机） |
| cursor / trae | `~/Library/Application Support/{Cursor,Trae}/User/workspaceStorage/<hash>/state.vscdb` | SQLite ItemTable 宽键扫描 | fixture（待实机） |
| workbuddy | `~/.workbuddy/projects/**/*.jsonl` + `~/.codebuddy/projects/**/*.jsonl`（双根） | JSONL（Claude Code 同构假设） | 落地（待实测） |
| qoder | `~/.qoder-cn/projects/**/*.jsonl` + `~/.qoder/projects/**/*.jsonl`（国内/国际双根；`QODERCN_CONFIG_DIR`/`QODER_CONFIG_DIR` 可覆盖） | JSONL（Claude Code 同构假设） | 落地（待实测） |
| qwen-office / doubao-work | — | 未知 | stub——报错指路，等待格式样本 |

**公共规则**（lingtai-ingest `extract.rs`）：30min 时间窗 / 20 条消息切段；`session_id = <key>-w<NNN>`；`at` = 窗首消息原 timestamp（时间保真，绝不用墙钟）；24k chars 截断；内置凭据脱敏正则组**必过滤无开关**（命中计数进摘要）；`machine` 统一 `hostname -s`。SQLite 源一律只读打开；坏文件逐因计数跳过不静默。

## dream 离线固化

`lingtai serve` 内置 dream 调度器（`[dream] schedule_secs`，缺省 3600；0 = 关闭调度——评测冻结库用此值），每轮按序执行**十级 pass**。未配置 `[llm.chat]` 时 LLM 级 pass 启动单次 warn 后跳过（衰减级纯规则、链接级降级规则边照跑；晋升级/实体级 pass 内部自 skip）；**自动批准政策（M30，spec `2026-11-21-memory-tier-alignment-and-autoapproval` Part B）**：四条 LLM 提炼管道产出**零人工直接生效**——人工质控收窄至 DELETE 类（decay 硬提议）与 unverifiable 兜底，安全网从「事前人审」换位为「版本链可回滚 + 事件可回放」：

| 管道 | 产出落点 |
|---|---|
| encode / upgrade / profile | 直接 active（confidence 是遥测字段非批准门）；逐条落 `memories.approved` 审计事件（pipeline 区分） |
| merge | LLM 判等价即执行：早入者版本链快照后 archived，晚入者保持 active（软删可回滚，不算 DELETE 类） |
| audit | 三分支仲裁（见下）：新代旧 / 作废 / coexist 不动 / unverifiable 兜底进 `/review` |

`/review` 队列 = decay 硬提议 + unverifiable 兜底 + 存量未裁行；「自动批准（dream）」段回放最近 20 条 `memories.approved`。**回滚操作指引**：rollback 是 archived 复活的唯一正门（详情页「版本历史」或 REST `POST /api/memories/{id}/rollback/{version_no}`）；升级 semantic 仍 active 时先把它移出 active 再回滚原件，否则下一轮对账会再次归档。

### 十级 pass 一览

同轮顺序：**encode（内挂 audit_write 钩子）→ audit → upgrade → merge → profile → decay → link → entity → promote**（9 个 pass 函数 + 1 个 on-write 钩子）。逐 owner 水位键存 `dream_state` kv 表，稳态安静零重送。

| pass | 干什么 | 水位/幂等 |
|---|---|---|
| encode | 逐 owner 扫未处理 transcripts（24k 截断 + 脱敏）→ LLM 编码 active episodic；scope 经 `scope_of_owner` 映射（default → `personal:<default_user>`，具名 → `personal:<owner>`）；**项目打标**：产三段子 scope `personal:<owner>:<project>`（LLM 判断 + transcript 行 project 列 + 目录名三级 fallback）；按内容寻址 transcript 指针判重（同会话同内容重捕获 NOOP） | `enc:o:<owner>` + 哈希水位 |
| audit_write（M43 钩子） | encode 每条新记忆入库后对照同 scope 近邻（knn top-5）+ LLM 矛盾裁决：supersede_old = 旧条归档新条批准；new_suspect = 新条 conflict 进 `/review`；失败跳过不阻断 encode 主路 | `audit_on_write` 缺省 true |
| audit | 每轮随机抽 `audit_sample`（缺省 20）条 active episodic 对照底账原文，LLM 裁决：contradictory+correction → **新代旧**（correction 落新条 active、旧条归档）；contradictory 无 correction → 作废旧条；coexist → 双 active 不动；unverifiable → conflict 兜底进 `/review`。两代指针分径（旧格式按行 id 回表；新格式按内容哈希门控，Growth/Rewrite 后优雅跳过） | 无水位随机抽样 |
| upgrade | 先对账归档存量 `lt:e:` 原件；扫最近 `upgrade_scan`（2000）条 active episodic，同 scope 分桶聚类（余弦 > 0.80 连通或 BM25 近邻退化）、须跨 ≥2 session → LLM 判 upgrade → semantic 提议**直接 active**（confidence 0.6、继承 project 段、sources=成员 `lt:e:` 指针）+ 同轮归档全部簇原件 | `ug:` 假簇记忆化 |
| merge | 最近 `merge_scan`（1000）条 active 记忆按（同 type、同 scope）取近邻对 → LLM 判等价 → **早入者归档、晚入者不动**；near_miss 只计数并记忆化供人工翻案 | `nm:`/`mj:` memo |
| profile | 逐 owner（∪ team 持有者）聚合 user/feedback 型 active 记忆 → LLM 归纳画像，以 `lt:profile:<user>` 单键 upsert active user 型记忆（自动批准）；team 画像落 `team:<name>` 主库，隐私边界 = 不含成员 personal 库 | `pf:o:<owner>` |
| decay | **纯规则无 LLM**：unaccessed > `decay_soft_days`（90）→ confidence ×0.9（地板 0.1，直写不进版本链）；confidence < 0.2 且 > `decay_hard_days`（180）→ conflict 硬提议进 `/review`（**永不自动归档**）；user/feedback 型永不衰减 | `decay_cursor` 游标批 500 |
| link | memory↔memory 无向边生产：knn 规则候选（top 8、余弦 ≥ 0.35）→ LLM 确认或降级规则边（weight 0.5）；无向量屏障（水位不推过无向量新记忆）；详见「记忆图谱」节 | `lk:o:<owner>` |
| entity（M47） | 新 active 记忆 LLM 抽「实体-谓词-实体」三元组 → entities + entity_relations 两表（带溯源记忆 id）；`[dream.entity_graph] enabled` 缺省 **false**（逐记忆一次 LLM 调用的成本闸门）；详见「实体图谱」节 | `ent:o:<owner>` |
| promote（M44） | L1 personal→project 晋升 + L2 project→team 泛化（同轮紧随）；详见「项目晋升」节 | 无水位；`pv:`/`gv:` 内容寻址 memo |

**开关与观测**：`audit_sample = 0` 关纠错级、`upgrade_scan/merge_scan = 0` 关对应级、`profile = false` 关画像级、decay 两参全 0 关衰减级、`[dream.link] top_n = 0` 关链接级、`[dream.entity_graph] enabled = false` 关实体级、`promote = false` 或 `promote_scan = 0` 关晋升级。事件：`dream.encode` / `dream.profile` / `dream.link` **逐 owner 各落一条**（payload 带 owner 键），`dream.audit` / `dream.upgrade` / `dream.merge` / `dream.decay` 每轮一条（有动作才落），`dream.entity` / `dream.promote` 非全零轮一条；`memories.approved` 自动批准事件逐条落。**`/api/stats` 的 dream 段保持五键冻结**（encode/audit/upgrade/merge/decay——accept-m7 断言）；画像/链接/实体/晋升最新报告经 `events_tail` 与 events 表回放可见。外部消费注记：`dream.merge` payload 的 `conflicts_flagged` 已更名 `merged`；`dream.audit` 的 `conflicts` 拆为 `superseded`/`coexist`/`unverifiable` 三键。

### 幂等与翻案语义（运维要点）

- **水位铁则**：各 pass 水位只推进已成功处理的部分——单条 LLM/解析失败计数跳过（坏条不重试），ChatClient 不可达整轮失败、水位不动、下轮重试同一批；encode 的本人水位只推进本人已处理的最大行 id（混窗内他人行不推高），本窗零本人行时游标推进到窗尾（防低频 owner 饥饿）。memo/水位只在产出落定后写——LLM 失败轮不落 memo，下轮重试同输入（稳态零重送 LLM、零事件堆积）。
- **人工翻案后的防重**：merge 归档被人工翻回 active（= "误判"裁决）后，该对不再重复归档，直到任一成员**被编辑**才解锁重判（翻案/否决翻转自身不构成编辑）；decay 硬提议被否决后按版本链 `decay candidate:` 前缀判重整条跳过——人工把 confidence 调回 ≥0.2 后判据自然不再命中。upgrade 假簇（upgrade=false）按成员集记忆化：成员集不变则 10 轮内不重送，成员变化自然形成新键照常送裁。
- **rollback 是 archived 复活的唯一正门**：REST 状态机拒绝 archived 直接翻 active（`set_status` 守卫），复活一律走 rollback（追加快照、不截断版本链——翻案防重判锚恒在）。
- **`audit_sample` 重估指引**：缺省 20 不动（零漂移）。政策后纠错级是唯一主动质控面（错误梦稿最长存活一个 audit 抽样周期）——密度按端点吞吐实测定（`audit_sample` × 每轮耗时 vs `schedule_secs` 预算）；同一 source 族跨连续轮次反复 superseded（链式收敛）时应加密度或加防护。

### 敏感信息过滤（M11，`[dream] redact` 缺省 true）

dream 的 LLM 管道做**双重脱敏**：①输入侧——送 LLM 的文本先过 core 正则库 `redact_text`（api key 前缀族 / AKIA / Google AIza / ghp_ / glpat- / xoxb- / JWT / Bearer / password 赋值 / 带凭证连接串 / 无 scheme 凭据对 / 私钥块 → `[REDACTED:<类>]`），顺序先脱敏后截断；②产出侧——encode/upgrade/profile 产出入库前再过一遍。命中计数入各级报告。`redact = false` 直通（测试用）；`mem_add` / watch 等人工写入**不过滤**（用户自决）。

**已知漏检面**（固定静态正则族的能力边界，宁漏检不误伤）：只认 `password/passwd/pwd` 三键名赋值；低熵无前缀 token（裸 base64/hex）不命中；拆分/变形/编码后的凭据不命中；IPv6 userinfo 不命中；保守误吃面——`mailto:` 单冒号 URI 与 Windows 路径（`C:\Users\foo@bar.com`）会被当凭据对误替换。强需求走部署层（前置过滤器/网关审计），core 规则族保持零配置零误伤基线。

## 项目晋升（promote，M44）

dream 第十位 pass：把个人经验沉淀为**项目共享知识**，再把项目知识泛化为**团队级共享知识**——两级都由 LLM 判定器 + 置信路由把关，低置信进人工审核。共享语义边界：**值得共享 = 项目里任何人（不只是本人）都该知道**；个人偏好、单人临时经验、尚不确定的猜测不晋升。

**L1 相：personal → project**。取最近 `promote_scan`（500）条 active 窗口内的**三段 personal 子 scope**（`personal:<owner>:<project>`——encode 项目打标产物）semantic/procedural 记忆，逐条过四步：

1. **资格门**：`scope_acl` 上 `(project:<slug>, owner)` 行角色 **writer|admin** 才可晋（`/acl` 页维护）；reader = 观察者不晋，超管旁路不获资格（共享是成员的授权行为）。
2. **防重三路**：目标库 sources 前缀 `lt:promote:<原id>` 命中跳过；dream_state `pv:<id>:<hash16>` 否决 memo 在场跳过（原件被编辑 → hash 变 → memo 失配可重判）；目标库 knn top-1 余弦 ≥ `promote_dedup_sim`（0.6）→ deduped。
3. **判定**：单条送 LLM（先脱敏后截断 120/480 chars），输出 `{worth_sharing, confidence, reason}`。
4. **路由**：worth 且 confidence ≥ `promote_confidence_floor`（0.7）→ `project:<slug>` 落新条 **active**（type/title/body/tags 逐字复制原件，sources=[`lt:promote:<原id>`]，落 `memories.approved` pipeline=promote）；worth 而低置信 → **pending** 进 `/review`；!worth → 写 `pv:` memo。

**L2 相：project → team 泛化**（同轮紧随）。project 库 active semantic/procedural 经 **project_team 归属表**（`/project-team` 页或 `/api/project-team` 维护，无映射跳过不强造目标）解析目标 `team:<name>`；防重三路同形（`lt:generalize:` / `gv:` memo / knn ≥ 0.6）；**等价簇**——其它 project scope 中余弦 ≥ 0.6 的记忆作判定器输入信号（多项目各自沉淀等价知识 = 组织级通用的证据），零写入；org_level 且 confidence ≥ `generalize_confidence_floor`（**0.8**，比 L1 严）→ team scope 落新条 active；低置信 pending；!org_level → `gv:` memo。

**双活铁则**：晋升是**复制不是搬运**——原件永不改动，删原件不级联，`mem_source` 经 `lt:promote:`/`lt:generalize:` 指针仍可溯源。无 `[llm.chat]` 整轮自 skip；chat 不可达整轮 Err 下轮重扫（三路防重保证幂等）。配置五键见配置参考 `[dream]`——无 project ACL 行的部署晋升级全程零动作（缺省零漂移）。

**消费面**：`lingtai gen --project <slug>` 把项目库渲染进 AGENTS.md 共享两节；检索/watch 等 `--scope` 面天然支持。**已知边界**：经 REST 后端接 MCP 的部署里，成员对 L1 晋升件 `mem_source` 会硬错误（`lt:promote:` 回溯个人库原件，行级 reader ACL 下非本人非超管 403 显式呈错）；L2 指针无此问题；direct 形态不受影响。

## 混合检索与向量召回

配置 `[llm.embedding]` 后，REST `/api/search`、MCP `mem_search` 与 Web UI 搜索页从纯 BM25 升级为**混合检索**（wire 不变，仅排序变优；未配置 embedding 时行为等价 BM25）：

**BM25 分路（M16）**：BM25 一路经单一接线点分路——PG 后端 `bm25_native()` 为真走引擎内置 pg_search 通道（None = 回落本地 tantivy：sqlite 全链路 / PG 逃生舱；Err = 原样上抛 fail-closed）；查询串先经 jieba 预分词成 token 数组（同源同版本分词器，规避 pg_search jieba 空格 token 陷阱）。

1. **两路召回**：BM25 top30 与向量余弦 top30（`[search] hybrid_recall` 可配，缺省 30；过滤在场时召回窗受 CAP 200 钳制）。向量路 KNN pre-filter 双轨下推（PG 迭代扫描 SQL / sqlite-vec over-fetch 扩窗 k→3k→9k）——被过滤项占满 top-30 槽时窗口外合格项照常召回。
2. **RRF 融合**：两路按 `w·1/(k+rank)` 求和降序——k 缺省 60（`[search] rrf_k`），路权缺省 1.0/1.0（`bm25_road_weight`/`vec_road_weight`）；0 = 该路零贡献不剔除，NaN 启动报错。**k 与加权交互注意**：k 拉大压缩 RRF 分数带，非零权重的重排杠杆放大（实测 0.2/0.2 + k=600 时 R@5 塌到 0.412）——调 k 时权重必须同屏看。
3. **recency/confidence 加权**：融合分乘 `1 + w_r·exp(-距上次访问天数/τ) + w_c·confidence` 后稳定重排（只改相对序不改召回集与 wire）。M12 校准落定缺省 **0.1/0/τ30**（eval 全局最优 0/0 与冻结 accept-m5 §1「缺省 recency 加权在位」冲突，冻结兼容域内取最优；w_c 是实测有害因子——0.1 即压词法 R@5 至 0.844）。
4. **条件精排**：配置 `[llm.reranker]` 时把加权序前 20 条（`rerank_top`）送 rerank 服务改写顺序（M26 双形态：缺省 tei `{query, texts}` → `[{index, score}]`；cohere `{model?, query, documents}` → `{results:[{index, relevance_score}]}`）；`rerank_context = "meta"` 在精排文本后追加事件日期 + tags（日期顺 `lt:t:` 指针回溯 transcript at——事件时间）。失败仅 warn 保持加权序。
5. **MMR 多样性选择（M44，`[search] mmr_lambda`）**：> 0 且 embedder 在场时对精排/加权窗做 MMR 选择出 limit 条（score = λ·cos(q,d) − (1−λ)·max cos(d, 已选)），治多主题查询第二主题挤出；**缺省 0.0 = opt-in**（R-M45-3 终裁：等真实部署反馈再议，推荐值 0.9）；`explain=1` 命中带 `pre_mmr_rank` 可观测。
6. **查询改写（M17）**：`query_rewrite = true`（缺省 false）且 `[llm.chat]` 在场（双重闸）——BM25 路查询先经 LLM 关键词化（向量路缺省恒用原查询，`query_rewrite_roads = "both"` 可改）；失败回落原查询；`explain=1` 顶层附 `rewritten_query`（REST-only additive）。M45 ticket：改写产物含 DSL 字符（`error:`、孤立引号）不再 400——走 lenient 通路挽救。
7. **降级铁则**：未配置 embedding → 等价纯 BM25（同样加权）；查询嵌入失败 → warn 后纯 BM25；任何检索失败不因向量路而放大。
8. **命中回写**：hybrid 命中 id 异步批量回写 `last_accessed_at`（失败仅 warn）；`get` 单条读取顺带刷新。

**scope 前缀递归检索**：scope 参数支持尾星语法——`team:eng*` 是逐字符前缀（会命中 `team:engops`），按段过滤子树用 `team:eng:*`；纯星 `*` → 400。生效面：REST 检索与列表、MCP `mem_search`、UI 搜索。前缀只扩候选集——行级 ACL 过滤不受影响（带 scope 的 reader 门按星剥离后的基 scope 判）。

**检索可解释（explain）**：`GET /api/search?explain=1` 每条命中附 `explain` 对象 `{bm25_rank, vec_rank, rrf, recency_boost, confidence_w, final}`（恒等式与加权公式一致，测试锁定）；图路命中可附 `graph_rank`；MMR 执行过带 `pre_mmr_rank`。

**时间区间过滤**：`GET /api/memories` 与 `/api/search` 增可选 `since`/`until`——RFC3339 必须带时区，闭区间，作用 `created_at`；非法格式 400；与 scope/status/行级 ACL AND 组合（REST-only，MCP wire 不动）。

**存储后端上报**：serve 给所有 `/api/*` 响应注入只读头 `x-lingtai-storage: sqlite|postgres`；`lingtai doctor` 探测该头显示后端一行。

**嵌入时机与回填**：REST/MCP/UI 的写入路径内联重嵌（失败仅 warn，save 永不因嵌入失败失败）；dream 编码/升级后 spawn 后台嵌入。历史漏掉的行用 `lingtai embed` 补齐（幂等）。向量与索引同为**可重建缓存**：SQLite `mem_vec`（sqlite-vec vec0 虚拟表）/ PG `memory_vectors`（pgvector HNSW）删表后重开库自愈补建空表，`lingtai embed` 全量重建；`[llm.embedding] dims` 须与模型输出一致（切维度 = 删向量表 → 重启 → 回填）。

## 记忆图谱（M21：memory_edges + link pass + 检索图路）

记忆间的关联以**无类型加权无向边**落库（`memory_edges` 表，迁移 v11，双后端同形），由 dream link pass 生产，检索侧以 RRF 第三路消费。

- **边模型**：`(src_id, dst_id, weight, reason, created_at)`，canonical 无向存储（字典序小者为 src）；`weight ∈ (0,1]`（LLM 确认值或规则边恒 0.5）；`reason` 记产边依据。**scope 纪律**：边两端必须同 scope，写入校验。类型化边（SIMILAR/EVOLVES/RELATES）递延——演化语义已由版本链/upgrade 承载。
- **link pass**：两阶段（knn 规则候选 → LLM 确认或降级规则边）；逐 owner 水位；chat 缺席/块失败 → 降级规则边；无 `[llm.embedding]` → 整 pass skip；`[dream.link] top_n = 0` 关闭。事件 `dream.link` 逐 owner 一条（非全零轮）。
- **检索图路（RRF 第三路）**：`[search] graph_weight`（缺省 0 = 关）。**值仅开关语义：> 0 即开**，改值即换门不换强度；开启时对两路命中集取 1 跳邻居叠加进 RRF，**浮现 fail-closed**（邻居须过行级 ACL + 时间谓词，不可见不贡献不占序位）。**边级门槛（M22，`edge_weight_floor`）**：与 graph_weight 两门串联（floor 在图路内筛边，weight < floor 的边不贡献；> 1 等价图路全关——合法配置非报错）。纯 BM25 降级路无图路。
- **运维注记（先回填向量再开图路）**：无向量屏障语义下，向量缺行时屏障上方已处理记忆每轮重扫（LLM 开销随轮累积）——存量库先 `lingtai embed` 回填再开 `graph_weight`。另升级首扫 LLM 突发：`[dream.link]` 缺省即开，存量部署首个 dream 轮对全量存量候选跑一遍 LLM 确认（幂等一次性；不接受可先置 `top_n = 0`）。
- **eval A/B 与实测结论**：`LINGTAI_EVAL_EXTRA_TOML` 注入 `[search] graph_weight` + 短调度 dream 对开/关两臂同 seed 跑 eval（注意需先让 link pass 产边——开臂需同注入短调度 dream；`--warmup-secs` 可等边集收敛）：

```bash
# 关（基线——graph_weight 缺省 0，无需注入）
lingtai eval --suite synth-zh-100 --seed 42 --json \
  --embedding-url http://127.0.0.1:11434/v1 --embedding-model bge-m3 > /tmp/g-off.json
# 开：同 seed 同数据，注入 graph_weight + 短调度 dream（embedder 在场、无 chat
# → 降级规则边，评测进行中边逐步落库）
LINGTAI_EVAL_EXTRA_TOML=$'[search]\ngraph_weight = 0.5\n\n[dream]\nschedule_secs = 2\n\n[dream.link]\ntop_n = 8\nsim_floor = 0.3\n' \
  lingtai eval --suite synth-zh-100 --seed 42 --json \
  --embedding-url http://127.0.0.1:11434/v1 --embedding-model bge-m3 > /tmp/g-on.json
```

  2026-11-21 矩阵实跑结论：**开臂负收益**（r@5 0.835→0.740，paraphrase 子集 -40%——knn 自举边在合成语料上是噪声放大器，跨簇弱相关假边拉低 top-k），生产缺省 0 为实证背书；规则边无 LLM 成本，`sim_floor` 调低可提高边密度。

## 图谱查询面（M23/M24：/api/graph + SVG 邻域页 + 图引擎适配层）

M21 边表之上的查询/展示面：`GET /api/graph` 邻域查询 + `GET /graph` SVG 邻域页（零 JS）+ `GraphBackend` 三实现。**缺省零漂移**：不配置任何新键时行为不变。

| 参数 | 必填 | 语义 |
|---|---|---|
| `seed` | 是 | 种子记忆 id（ULID）；悬空 → 404 |
| `hops` | 否 | `1` \| `2`，缺省 1；越界 → 400 |
| `scope` | 否 | 查询视角 scope：显式参数 > 本人 personal 缺省 > 无鉴权回退 `personal:default` |

ACL fail-closed：scope 级 reader 门（denied → 403）+ 行级两道（图后端过滤 + handler 层第二道防御纵深）——**不可见节点不返回、其边不外泄**（库里即便存在跨 scope 漂移边，被滤节点与其全部边都不出现在响应里）。seed 悬空 → 404（与图后端解耦的存在性判定）；seed 在库但 scope 视角下无关联 → 200 空集（过滤而非 404）。错误形态：`{"error": "parameter `hops` must be 1 or 2; got 3"}`；缺 seed 参数 → 400。响应 200 `application/json`（nodes 按 id 升序、edges 按 (src,dst) 升序确定性输出；src/dst 为 canonical 存储序）：

```json
{
  "nodes": [
    {"id": "01JAAAA…", "title": "连接池治理复盘", "scope": "team:eng", "type": "semantic", "status": "active"},
    {"id": "01JBBBB…", "title": null, "scope": "team:eng", "type": "episodic", "status": "pending"}
  ],
  "edges": [
    {"src": "01JAAAA…", "dst": "01JBBBB…", "weight": 0.8, "reason": "llm:confirmed 同主题复盘"}
  ]
}
```

SVG 页同一套参数与门，服务端渲染（种子居中辐射布局、边深浅映射 weight、reason 悬停、**节点 href = 以该节点为新种子的链接**——点击即「游走」）；本页渲染种子标题故加种子本体 reader 门（对不可见 scope 的种子 403——标题不外泄）。注意：`edge_weight_floor` 只作用于检索融合路——展示面全边显示。

**图引擎选择**（`[storage.graph] graph_backend` 为 M24 权威键，任意存储消费；未设回落 `[storage.postgres] graph_backend` 旧键）：

| 引擎 | 一致性 | 适用 |
|---|---|---|
| `relational`（缺省） | 表即图（递归 CTE），强一致 | 零配置；SQLite/PG 通用 |
| `age` | 同库同事务强一致（图写失败整批回滚） | PG 专用：DBA 先 `CREATE EXTENSION age;`（PG16 线 v1.5+ 实测），扩展缺席启动明确报错；连接预算 = max_pool + 2 |
| `neo4j` | 跨服务最终一致（表恒为源，镜像失败 warn + 计数，启动 rebuild 收敛） | 任意存储可用（sqlite + Neo4j 合法；sqlite + age 拒绝）；`[storage.graph.neo4j]` 三键 uri/user/password 必填，缺任一启动指名报错 |

纪律：`memory_edges` 表恒为 source of truth，图只是查询面镜像（启动 rebuild + 写路径同步）；节点元数据实时自 memories 表装配。AGE 部署细节：非超级用户会话无 LOAD 权限时 DBA 可设 `session_preload_libraries = 'age'` 免逐会话 LOAD（启动报错文案含此提示）。Neo4j 部署：`docker run -e NEO4J_AUTH=neo4j/<password> -p 7687:7687 neo4j:5`（community 版即可——注意 community 版**无多 database**，数据恒落缺省 `neo4j` 库，多套环境不能靠分库隔离）；图由 serve 启动自动 rebuild（幂等清空重灌），无需手工导入。已知边界：TLS/集群未验证；图数据无独立备份（表恒为源，可 rebuild 重建）。`GraphBackend` 是独立扩展点——接第四个引擎 = 新实现 + 挂载分支，消费面零改动。

## 实体图谱（M47：entities/entity_relations + entity pass + graph_hits）

**与 M21 记忆图谱的本质分工**：M21 边回答「这条记忆与哪条相似」（memory↔memory，检索加权第三路——已判负关闭态）；实体图谱回答「实体在全部记忆里的关系网」（实体节点 + 类型化有向关系，Mem0 graph 方式的 lingtai 形态）——**不做检索重排**，以 `graph_hits` 独立上下文块返回，融合在消费方（agent 自己拼 prompt）。

- **图模型（迁移 v14）**：`entities`（`(scope, name)` 唯一，name 规范化小写折叠，type 可空）+ `entity_relations`（四元主键有向不折叠，predicate ≤4 词）；**每条关系带 `source_memory_id` 溯源**（审计与消歧翻案的依据）+ 溯源记忆状态标注（实体面不滤状态，消费方自行判断证据新鲜度）。scope 纪律同 M18。
- **产图（dream entity pass，link 之后同轮）**：`[dream.entity_graph] enabled`（**缺省 false**——逐记忆一次 LLM 抽取调用，成本闸门须显式开启）。水位 `ent:o:<owner>` 首扫全量、增量只扫新 active；抽取约束：名词性独立概念（字段名/参数名/状态值/版本号锚不抽）、实体名具体自含（M47 人审瑕疵反推的 prompt 收口径）、predicate ≤4 词、归一名精确匹配合并（消歧从简起步——别名/模糊合并递延）、幂等重抽零重复。**升级首扫 LLM 突发**同 link 教训：存量库开启后首轮对全量 active 逐条抽取（347 段 devlog 库实测 ≈2.9 秒/条）。
- **消费（`graph_hits` 独立块）**：REST `GET /api/search?scope=personal:<owner>` 响应 additive 键 `graph_hits`（enabled 且查询 token 与实体名互相包含匹配时出现——无 scope 参数的请求无锚不出现，「实体图是 scope 资产」）；条目 `{"src_name","predicate","dst_name","source_memory_id","src_status"}`——线性化关系陈述 + 溯源下钻。匹配带 2 字符长度门（单字 token 与单字实体名的互含是噪声主源，≥2 字符的既有匹配不变）。**MCP `mem_search` 返回包络（Breaking，R-M47-6）**：裸数组 → `{"hits": [...], "graph_hits": [...]?}`——工具名/参数/hits 条目形状不动，数组索引式消费者迁 `.hits`。**fail-open**：graph_hits 是独立上下文块——实体图存储抖动丢块 warn，不拖垮主检索。
- **不做（形态纪律）**：图路加权重排（M21 死因不复用）/ 结果集注入 / 服务端兜底触发——「弱结果时用图」是消费方策略。
- **读数（devlog 库 748 条回填实测，2026-11-24）**：2607 实体 / 2447 关系 / 0 LLM 失败；人审 20 条随机关系 85% 合理（≥80% 门过）；B 类全 miss 查询 2/2 经 graph_hits 带回 gold 实体圈。team/project scope 恒空图（实体级仅 personal 持有者，扩展与晋升体系联动递延）。

## 交接通道（M46：跨用户/跨机/跨 Agent 会话交接单）

**要解决的问题**：已认证用户 alice 的会话/工作做到一半，交接给另一用户 bob（或自己另一台机器/另一个 Agent）接力继续。交接物 = 结构化交接说明 + 产出文档 + 选定记忆快照 + 可下钻的会话原文。三类场景同一机制覆盖：

1. **跨用户**：alice → bob 团队接力——单播授权 + 收权语义完整。
2. **同人跨机器**：A 机器 → B 机器接续——L0 滚动摘要 ≠ 任务起点快照；交接单提供显式 bundle + 定向注入（`to_machine` 路由）。
3. **同人跨 Agent**：claude-code → codex——同款定向注入（`to_agent` 路由）。

不适用：跨库/跨服务器孤岛（handoff 是库内实体——那属 export 逃生舱/库间同步命题）。

**数据模型（迁移 v13，`handoffs` 表）**：自包含 bundle——`note`（JSON 四字段 `{state, decisions, next_steps, pitfalls}`，键必须齐值可空）、`docs`（`[{name, path?, content}]` 文档定稿快照）、`memory_snapshots`（`[{id, type, title, body, src_scope}]` 记忆内联快照）、`session_refs`（`[{machine, session_id}]` 可下钻会话键）；`from_user/to_user` + `from_machine/from_agent/to_machine/to_agent` 工作位标注与注入路由键；`parent_handoff_id` forward 链；状态机 `pending | accepted | done | cancelled`。**建单唯一性校验**：完全相同工作位交给自己 → 400；同人单要求 machine/agent 至少一项不同（场景 2/3 合法）。**不可变定稿**：建单后内容不可编辑（无 PATCH）——改内容 = cancel 重开。

**REST API（7 路由）**：

| 路由 | 方法 | 权限 | 语义 |
|---|---|---|---|
| `/api/handoffs` | POST | 已认证 | 建单；`from_user` 强制 = 请求者（快照内联提交，服务端禁代取——代取是超管视角，绕过 from 的行级可见性）；审计 `handoff.created` |
| `/api/handoffs` | GET | 已认证 | 列表：`?direction=in\|out\|all`（缺省 all）+ `?status=`（缺省仅 pending,accepted 活跃单；显式传参查历史）；超管全量；响应不含 docs/memory 全文（列表瘦身，详情读） |
| `/api/handoffs/{id}` | GET | from / to / 超管 | 全量 bundle；越权 404（存在性不泄露）；附 `declined` 键（自审计回查最近 decline） |
| `.../accept` | POST | 仅 to | 非 pending 409 |
| `.../done` | POST | to + from + 超管 | 非 accepted 409；from 关单 = 收回读权的正当场景 |
| `.../cancel` | POST | from + 超管 | 任意态；cancelled 再 cancel 幂等 204 |
| `.../redirect` | POST | pending 态 from+超管；accepted 态仅超管 | 改派 `to_user`（单据不换 id）；to 方不可原地改道（脱手走 decline/forward） |
| `.../decline` | POST | 仅 to 且 pending | 附 `{reason}`；单保持 pending 归 from 处置 |

**状态机与动作语义**：

```
pending ──accept(to)──> accepted ──done(to|from|超管)──> done
   │  │                    │
   │  └─decline(to)：保持 pending（reason 记审计，归 from 处置）
   ├─redirect(from/超管)：pending 态原地改 to_user，bundle 不动；accepted 态仅超管
   └─cancel(from/超管)：任意态 ──> cancelled
forward = 二次交接：任何已认证用户建新单，parent_handoff_id 指回原单；
          bundle 由新 from 重新生成（可复制原单内容）；原文指针不随链传递
```

**建单示例（alice → bob）**：

```console
curl -X POST -H "Authorization: Bearer <alice-token>" -H "Content-Type: application/json" \
     -d '{
       "to_user": "bob",
       "note": {"state": "支付模块迁移做到一半", "decisions": "选了双写灰度", "next_steps": "切换读流量", "pitfalls": "旧表还有定时任务在写"},
       "docs": [{"name": "迁移方案.md", "path": "docs/plan.md", "content": "# 迁移方案…"}],
       "memory_snapshots": [{"id": "01JAAA…", "type": "semantic", "title": "双写灰度纪律", "body": "…", "src_scope": "personal:alice:pay"}],
       "session_refs": [{"machine": "mac-1", "session_id": "abc123"}]
     }' http://127.0.0.1:8420/api/handoffs
# → 201 {…}；bob 侧 `lingtai gen --target agents-md` 出现「发给我的活跃交接单」段
#   → accept 后可沿 session_refs 下钻 alice 的会话原文（?owner=alice 放行径）→ done 后即刻收权
```

**transcripts 窄放行（唯一既有安全面开孔）**：pending/accepted 单的 to 方可沿 `session_refs` 下钻 from 方会话原文（行 id 直读与 `lt:t:` 指针两径同款）——放行不变式 `owner == from_user`（交接通道只能搬运 from 自己的 transcripts，防洗白越权泄露：alice 建单引用 carol 的会话 → bob 下钻 404）；done/cancel 即刻收权（下钻即刻 404）；session_refs 存会话键而非行 id——免疫 Rewrite 换行 id。原文未脱敏，安全边界 = 交接双方信任，from 对所交接内容负全责。

**agents-md 注入（消费体验）**：`lingtai gen --target agents-md` 追加「发给我的活跃交接单」段（见「lingtai gen」节）——to 方开会话即见单，machine/agent 是注入路由键（NULL = 不限定）。**已知边界（认账不修）**：通知被动性——接收方不开会话不知有单；主动推送（邮件/IM/webhook）是独立子系统不属本通道。

**forward（二次交接）**：任何已认证用户建新单、`parent_handoff_id` 指回原单；bundle 由新 from 重新生成（可复制原单内容），原文指针不随链传递（新单 session_refs 只能引用新 from 自己的会话）。

**边界裁定**：无鉴权/单 token 模式端点照常工作（身份恒 default，缺省参数建单恒 400——显式传 machine/agent 差异的同人单合法，单人自用跨机交接正是场景 2）；co-from/多接收人 v1 不做（一对多 = 多张单）；**v1 REST-only**（无 MCP 工具、无 UI 页——留后手）；记忆体系零触碰（不 promote、不开 ACL、不进 dream/检索/export/版本链——防演化成第二记忆库）。端到端验收见 `scripts/accept-m46.sh`。

## 检索质量评测：`lingtai eval`

可复现评测框架：自起临时 serve（tempdir + 随机端口 + 结束全清，sqlite 态，不碰真实库与 `~/.lingtai`；CI 无 PG 照跑），seeded 确定性数据集经 REST 播种后逐查询打分，输出 recall@k 与 MRR（词法/改写两子集分列）。

```bash
lingtai eval                                    # synth-zh-100，k=5,20，纯 BM25 态，表格输出
lingtai eval --suite synth-zh-10 --k 5 --json --seed 7
lingtai eval --embedding-url http://127.0.0.1:11434/v1 --embedding-model bge-m3   # 混合检索态
```

**数据集（`synth-zh-<N>`，N = 10..=1000，词法:改写 = 3:2）**：词法簇——每簇 3 条记忆共享独占关键词，考 BM25 本职；改写簇——中文同义模板对，查询与 gold 词法零重叠（词法检索对其天然不可见）。**phrase/分块机制（tantivy QueryParser 的真实行为）**：单个无空格 chunk 内的多 token 查询会生成 phrase 查询（token 序列相邻匹配，非 OR）——整块自然语会因虚词不在语料而零命中；空格切开的多个 chunk 才是 OR 组合（真实用户输入形态）。调参读数异常时先想起这条：查询措辞的分块方式本身就会改变命中面。**两子集的设计含义**：纯 BM25 态下改写子集 recall ≈ 0 是设计使然——它是「混合增益的零点」：同 seed 两轮（无/有 `--embedding-*`）改写子集 recall 差值 = 向量召回净增益；词法子集验证关键词路径没被混合融合拖坏。跨 scope 播种四槽轮转 + 收尾 `team:*` 前缀探针断言。

**报告与判读**：`--json` 含 `suite/seed/adopt/mode/queries/corpus/vectors/k/subsets.{lexical,paraphrase,all}/scope-prefix sanity/probe_hits/dataset` 溯源块（`dataset.source` 披露数据集来源——synth 路径 `source="synth"`，外部数据集 `source=文件路径` 且 `suite="external"`、`seed=0`）；`scope-prefix sanity` 三态——`OK`（探针有命中且全落 team 子树）/ `n/a (probe hits: 0)`（探针零命中——空命中 ≠ 越界泄漏，仅外部数据集可能出现）/ `FAIL`（有越界命中，或 synth 路径探针零命中即异常）。`mode = embedding(<model>)` 且 `vectors = 0` 说明嵌入端点未生效（add 内联嵌入失败），改写子集读数没有增益意义——表格模式会给出提示行。判读口径：recall@k 对加权不敏感是正常的（加权只重排不扩召回），要看 MRR 与小 k 档相对变化。框架自检已进 cargo 测试（`tests/eval_selfcheck.rs`：suite=10 纯 BM25 态，词法 recall ≥ 0.9 + 改写 ≤ 0.1 + 同 seed 指标逐字节复现）。

**调优工作流**：eval 的价值在**同 seed、同数据、只变一个配置维度**的 A/B 对比——`LINGTAI_EVAL_EXTRA_TOML` 把改写过的配置段注入临时 serve（坏 TOML 表现为临时 serve 启动失败）：

```bash
# 基线 vs 开加权（或扫 rrf_k / graph_weight / mmr_lambda 同款）
lingtai eval --suite synth-zh-100 --seed 42 --json > /tmp/w-off.json
LINGTAI_EVAL_EXTRA_TOML=$'[search]\nrecency_weight = 0.1\nconfidence_weight = 0.1\n' \
  lingtai eval --suite synth-zh-100 --seed 42 --json > /tmp/w-on.json
```

M12 校准结论（synth-zh-100 / seed 42 / 假嵌入端点混合态实测表）：

| w_r | w_c | k | 词法 R@5 | 词法 MRR | 改写 R@5 | 改写 MRR | 全量 MRR |
|-----|-----|-----|---------|----------|----------|----------|----------|
| 0 | 0 | 60 | **1.000** | **1.000** | **1.000** | 0.946 | **0.978** |
| 0.1 | 0 | 60 | 0.933 | 0.942 | **1.000** | **0.967** | 0.952 |
| 0.1 | 0.1 | 60 | 0.844 | 0.881 | **1.000** | 0.946 | 0.907 |
| 0 | 0.1 | 60 | 0.839 | 0.868 | **1.000** | 0.929 | 0.892 |
| 0 | 0 | 600 | **1.000** | **1.000** | **1.000** | 0.942 | 0.977 |
| 0.2 | 0.2 | 600 | 0.489 | 0.791 | 0.412 | 0.397 | 0.634 |

落定 **w_r=0.1 / w_c=0 / τ=30（惯性）/ rrf_k=60**：伤害主要来自 w_c（confidence 因子把 RRF 共识序打散）；w_r=0.1 近乎无害（词法 R@5 −0.067，改写 MRR +0.021 在 seed 噪声内）；k ∈ {1,60,600} 权重全关下读数持平（±0.008）。**k × 权重交互**是「k=600 recall 塌陷」的真因——k 拉大压缩 RRF 分数带，权重杠杆相对放大（0.2/0.2 + k=600 改写 R@5 塌到 0.412）：调 k 时权重必须同屏看。M27 校准实证（LOCOMO 同 seed 双臂）：召回窗 30→100 双臂负收益（MRR −2.8%——等权 RRF 的双路弱共识挤出单路强命中），`hybrid_recall` 缺省 30 获实证背书；`rerank_top` 20→50 零差异——精排窗不是瓶颈，天花板在双路召回并集覆盖率与嵌入模型极限。

`--adopt <N>`（缺省 0）为 recency 旋钮度量轨：种子后对每查询 gold 前缀 N 条发 GET 触服务端访问时间戳，给 gold 注入定向行为历史，使 `[search] recency_weight` 首次可在「gold 被访问过」的差异信号上 A/B（stderr 打 `adoption injected`，报告加 `adopt` 字段）。饱和警示：N≥3 时合成语料全量触达（每条记忆都是某查询的 gold），差异信号归零——取 `--adopt 1` 差异最大：

```bash
# 采纳矩阵：recency_weight × {0, 0.1, 0.3}（需真实 embedding 端点——recency 读数面是混合检索态）
for w in 0 0.1 0.3; do
  LINGTAI_EVAL_EXTRA_TOML=$'[search]\nrecency_weight = '"$w"$'\n' \
    lingtai eval --suite synth-zh-100 --seed 42 --adopt 1 --json \
    --embedding-url http://127.0.0.1:11434/v1 --embedding-model bge-m3 \
    > /tmp/adopt-w$w.json
done
```

**通用法：一次只动一个参数，同 seed 跑两轮，diff `--json` 输出。**

**执行效率（M28）**：①`--data-dir <PATH>` 预热库跨臂复用——首跑建库播种后写 seed-map，后续臂复用跳过播种/嵌入（**铁律：多臂对比必须每臂 `cp -r` 副本**——共享路径会因 touch_accessed 回写互相污染 recency 底账；双守卫：seed-map 指纹不符 / 库实况不符均明确报错退出；换 seed 必须换目录；复用不适用 recency/`--adopt` A/B 轨——库内时间戳是首跑时刻的）：

```bash
# 首跑：建库播种（本臂照常评测，库与 seed-map 落盘）
lingtai eval --suite synth-zh-100 --seed 42 --data-dir /tmp/eval-store --json > /tmp/arm-a.json
# 后续各臂：先 cp -r 副本再分别指向
cp -r /tmp/eval-store /tmp/eval-store-armB
LINGTAI_EVAL_EXTRA_TOML=$'[search]\nrrf_k = 600\n' \
  lingtai eval --suite synth-zh-100 --seed 42 --data-dir /tmp/eval-store-armB --json > /tmp/arm-b.json
```

②`--warmup-secs <N>` 播种后以 8 个均匀样本轮询 `GET /api/graph` 汇总边数（5s 间隔，连续两个间隔持平 = converged，或 N 秒上限 timeout，两态都继续评测）——图路实验（依赖 link pass 产边）配短调度 dream 时才有意义；③播种/异质化并发 8，打分循环保持串行（recency 回写时序性，跨臂可比性要求打分序列可复现）；④`[llm.chat] enable_thinking = false` 关思考提速（omlx Qwen3 系实测 10×+）——eval LLM 臂（查询改写 / dream / 图路产边 / QA 生成与判分都吃 chat）经同款 env 注入整段，与 `--data-dir`/`--warmup-secs` 组合即 LLM 臂工作流。

**PG 形态评测（`--pg-dsn`，2026-11-25）**：临时 serve 起在 postgres 后端（dsn 原样透传、`max_pool = 2`、`bm25_backend` 缺省 pg_search 主路径——逃生舱臂不经 `LINGTAI_EVAL_EXTRA_TOML` 配 `[storage.postgres]`，会整表替换丢 dsn）；与 `--data-dir` 互斥（sqlite 目录语义不并存）。**空库起步铁律**：每次评测要求空库（非空即明确报错——ids 播种序无法从非空库恢复），多臂对比每臂独立 database（`CREATE DATABASE lingtai_eval_arm1/arm2 …`，与 sqlite 的 `cp -r` 副本同语义——recency 回写互污）；M20 advisory lock 是实例级：评测期间该 PG 实例上不得有其他 lingtai serve（跨 database 也互斥 fail-fast）。生产日志评测集的 PG 克隆示例（dev-pipeline 数据，端点按环境换）：

```bash
docker exec lingtai-pg17-all psql -U lingtai -d postgres -c "CREATE DATABASE lingtai_eval"
LINGTAI_EVAL_EXTRA_TOML=$'[llm.embedding]\nbase_url = "http://127.0.0.1:8002/v1"\nmodel = "bge-m3-mlx-8bit"\napi_key = "…"\n' \
  lingtai eval --dataset-file /tmp/devqa-m43.json --pg-dsn postgres://lingtai:lingtai@127.0.0.1:15436/lingtai_eval --json
```

**外部基准数据集（M19，`--dataset-file`）**：LOCOMO / LongMemEval 形态——检索质量首次有外部锚点：synth 套件是构造数据、考相对回归；公开基准的读数可与论文/他人方案横比。schema：`{"memories":[{"id","title?","body","tags?"}],"queries":[{"q","gold":[memory-id],"subset?","answer?"}]}`（重复 id / 悬空 gold / 空 gold / 坏 JSON 确定性带位置报错，非法数据不进管线；subset 缺省 `all`，自定义子集名只计入 `all` 分列——词法/改写二分是 synth 专属构造）。与 `--suite` 互斥，缺省两不给 = synth。转换脚本离线一次性（转换器零网络；LOCOMO 取官方 `data/locomo10.json`——GitHub `snap-research/locomo`，QA evidence → gold 不造假、category → subset 官方代码消歧；LongMemEval 取 HF `xiaowu0162/longmemeval-cleaned` 的 oracle 版，gold 优先轮级 `has_answer: true` 证据、退化整会话轮）：

```bash
cargo run -p lingtai-cli --example convert_bench -- locomo <locomo10.json> <out.json>
cargo run -p lingtai-cli --example convert_bench -- longmemeval <longmemeval_oracle.json> <out.json>
lingtai eval --dataset-file <out.json> --k 3,5 --json
```

**真基线实跑（人工待办——网络不可控，不进 CI）**：HF 直连不可达时走镜像（`export HF_ENDPOINT=https://hf-mirror.com`，或把 huggingface.co 域名直接替换为 hf-mirror.com）；下载数据 → 转换 → `lingtai eval --dataset-file <out.json> --k 3,5,10 --json`。补数字时须并注两条读数语义边界（口径差，非检索缺陷）：①LongMemEval 无轮级证据题 gold = 整会话全部轮——recall@k 受 `min(k, |gold|)` 钳制（|gold|=30 时 recall@5 上限 ≈0.17），读数低是 gold 粒度使然，跨方案对比必须同 gold 粒度；②英文语料大小写敏感（索引 jieba 分词无 LowerCaser——句首 `What` 对正文小写 `what` 不命中），英文基准横比读数系统性偏低；③单查询 400（时间冒号 `10:30` 被当字段解析）降级 skip + 计数不进分母不造假（`dataset.skipped_queries` + stderr 汇总；连接错/5xx 仍硬中断——eval 自起 serve，5xx = 自身缺陷）。

**QA-judge 评测层（M29，`--qa-judge`）**：检索打分之上叠加答案生成评分（LLM-as-judge，业界 Mem0/Zep 口径）——检索 top-5 上下文（title+body）→ chat 生成简答（max_tokens=256）→ judge 严格输出 0/1 单字符（max_tokens=8；非法输出按 0 分计 + `judge_parse_fail` 计数，不剔分母——宽解析会把模型发挥当读数）；每查询 2 次 LLM 调用，报告 additive `qa_judge` 块 `{score, n, judge_parse_fail, judge_model, by_subset?}`（旗标关 = 键不出现）。依赖：数据集 queries 带 `answer`（LOCOMO 转换已透传——整数形态归一为字符串；部分缺失该查询跳过 QA 链不进分母，全缺才播种前报错）+ `LINGTAI_EVAL_EXTRA_TOML` 的 `[llm.chat]` 段（与被测 serve 同一份注入；无 env/无 chat 段明确报错带配置指引）。**同模型自评局限**——生成器与 judge 共用端点（同模型倾向认可自己的生成风格），读数必须带 `judge_model` 限定引用，跨 judge 模型数字不可直接横比；业界对照口径：Mem0 论文 LOCOMO LLM-judge 66.9%（judge 模型不同）——lingtai QA 分与 Mem0 同口径可横比（检索→生成→judge 0/1）。

```bash
# QA 臂（混合检索 + chat 生成/判分；--data-dir 预热库复用 / --warmup-secs 照常可用）
LINGTAI_EVAL_EXTRA_TOML=$'[llm.chat]\nbase_url = "http://127.0.0.1:8002/v1"\nmodel = "Qwen3.6-35B-A3B-4bit"\nenable_thinking = false\n\n[llm.embedding]\nbase_url = "http://127.0.0.1:11434/v1"\nmodel = "bge-m3"\n' \
  lingtai eval --dataset-file /tmp/locomo.json --k 3,5,20 --qa-judge --json > /tmp/locomo-qa.json
```

**opt-in QA 旗标**：`--qa-context-date`（M33/M35——生成上下文每条命中前缀事件日期，日期顺 `lt:t:` 指针回溯 transcript at，无指针不猜日期）；`--qa-bootstrap-context`（M36——生成上下文追加 type=user top-3 + type=semantic top-3 前置，模拟会话启动分层消费）；`--qa-per-query`（M38——报告加 per_query 逐查询分数明细，事后 join 可任意拆分）。三者仅 `--qa-judge` 开时生效，缺省关零漂移。

**实测基线读数**（带 judge_model 限定，跨 judge 不横比）：

- LOCOMO 检索对齐（2026-11-21，bge-m3 混合态，5882 库/1650 查询）：MRR 0.4274 / r@5 0.5181 / r@20 0.7157；归因——纯 BM25 臂 MRR 0.2963，**混合+reranker 臂 MRR 0.6403（精排 +49.8%，最大杠杆）**。
- LOCOMO QA-judge（2026-11-22，judge=Qwen3.6-35B-A3B-4bit，n=1297）：BM25 单路 28.2% / 混合 42.6% / 混合+reranker **52.8%**——落第三方复现 Mem0 的区间（Mem0 论文 66.9% 系另一 judge 模型）。
- 真实语料四臂（2026-11-23 重跑，M35——devlog 自举库 1342 行，事件时间源）：base 71.8% / ctx 73.1% / rr 75.2% / **both 75.2%**；temporal 分项 +4.6~+6.2 点——LOCOMO 上判负的 temporal 补法在真实事件时间分布下翻案成立（M33 判负系同日播种语料失真）。
- Type 路由终局（M36）：`[search.type_weights]` 温和加权 ×1.5 是唯一净收益形态（profile +20 点 / fact 持平 / 代价 cross 小样本）——**不进生产缺省**；消费层两步分层调用（A3-1 模拟）判负（事实面大伤）——「会话启动先查画像/知识块」的提示层建议不再推荐落地（接入物 `CLAUDE-memory.md` 尚未回改，暂沿 M32 旧文，随规范文件更新收敛）。

## 运营统计（M7）

- **`GET /api/stats`**（只读，携带 `x-lingtai-storage` 头）：memories 总数与 by_type/by_status 分布、transcripts/vectors 行数、dream 五级（encode/audit/upgrade/merge/decay——键集 accept-m7 冻结）各自最新一条报告 payload（该级从未落事件 → null）、`events_tail` 最近 20 条事件。
- **UI `/stats`**：同一数据的零 JS 页面（计数分布表、dream 报告 pretty JSON、最近事件表）。

## 团队部署

单机缺省 SQLite（零配置）；团队多机共享一套记忆库时切 PG 后端。PG 形态为**三件套**：事实表 + pgvector 向量 + pg_search（ParadeDB）BM25——memories 数据与全文索引同库，本地 tantivy 在该形态缺省不参与（保留为显式逃生舱）。

```toml
[storage]
backend = "postgres"
data_dir = "./data"      # pg_search 模式下仅承载快照目录

[storage.postgres]
dsn = "postgresql://user:pass@host:5432/lingtai"
max_pool = 8
bm25_backend = "pg_search"   # 缺省即 pg_search；"tantivy" = 逃生舱
```

完整模板见 `config.server.example.toml`。

### 部署三形态（pg_search 主路径）

| 形态 | 做法 | 适用 |
|---|---|---|
| ① paradedb 官方镜像 | `paradedb/paradedb`（自带 pg_search + pgvector + preload 预配） | 新部署最省事——一个容器三件套齐 |
| ② 既有 PG 装包 | ParadeDB deb/rpm/pkg（PG 15+）；postgresql.conf 设 `shared_preload_libraries = 'pg_search'`（必需，重启生效） | 已有 PG 服务器不想换库 |
| ③ 托管 PG（无法 preload） | `[storage.postgres] bm25_backend = "tantivy"` 逃生舱 | RDS/云 PG 等改不了 preload 的环境 |

**前提**：pgvector ≥ 0.8（KNN pre-filter 迭代扫描依赖）；pg_search ≥ 0.25（代际门——`USING bm25` 索引 + 新 API，过旧启动报错）；部署机 PATH 有 pg_dump（快照；缺失仅快照不可用，检索读写不受影响）；连接角色有权 `CREATE EXTENSION`（或 DBA 预建）——扩展缺失启动明确报错不降级。serve connect 教义：自动 `CREATE EXTENSION IF NOT EXISTS pg_search` + 建 bm25 索引（migration v9）+ 索引缺失自愈重建。

### 行为口径

- dsn 缺失/连不上（或 backend/bm25_backend 取未知值）→ 启动**明确报错退出**，绝不静默回退。
- **单写者守卫（M20）**：PG 形态「一库一 serve」由 session advisory lock 机器级强制——同库第二个 serve 实例启动明确报错退出；守卫恒占 max_pool 1 条连接（业务可用 = max_pool − 1，钳 ≥2）。
- **守卫探活（M25）**：守卫连接周期自检 advisory lock 持有（缺省 30s，`guard_probe_secs` 可配，0 = 关）——失联/失锁 → error + 立即 exit(1) fail-closed（宁可停服不可双写）。部署建议：勿对 lingtai 角色开 `idle_session_timeout`；跨网段长空闲链路调低服务端 `tcp_keepalives_idle`——探活是兜底止损，keepalive 纪律是第一道防线。
- 启动能力日志一行 `storage=postgres vectors=pgvector`（warn 级缺省不可见，`-l info` 可见）。
- 快照产物：postgres `backups/lingtai-*.dump`（`pg_dump -Fc`）；备份轮转两种后缀统一计数；两后端同走临时名 + rename 原子写。
- `[llm.embedding] dims` 传给后端建/校验向量表——维度开库时固定，查询向量不符明确报错；切维度重建向量缓存后 `lingtai embed` 回填。

### 快照与灾备口径（pg_search 形态）

pg_search 形态库的 pg_dump 产物**内嵌 bm25 索引 DDL 与扩展项**——恢复目标库所在服务端必须具备 pg_search（≥ 0.25）+ preload，否则 restore 硬失败（正确拦下「恢复到跑不了 BM25 的库」的错误操作）。已知良性噪声：paradedb 镜像全新库 restore 时 `schema "paradedb" already exists` 一条被 ignore，属预期。恢复后 serve connect 直接服务（迁移账已记 + 自愈校验索引在场）；`accept-m3.sh` 段 B 内置灾备冒烟（dump → restore → connect → 检索命中）。tantivy 逃生舱形态的 dump 不含 bm25 DDL，恢复目标只须 vector。

### 已知边界（pg_search 形态，如实记录）

- TopK 两列下推不支持 → `(score DESC, id ASC)` 确定性排序第二键在 Rust 侧稳定排序完成。
- pg_search 索引侧 jieba 复合词与子词并留 → 跨后端**召回面**有差（代际语义差非缺陷；命中 id 集合等价由测试锁定——BM25 分数与排序不要求跨后端逐位一致，RRF 只取 rank 层吸收）。
- pg_search 形态命中无 tantivy 式高亮 snippet → 回落纯文本摘要。
- 每表单 bm25 索引 → 未来查询面加列须 DROP + 重建（重建期间 BM25 通道不可用，安排停机窗口）。
- BM25 字段 boost：tantivy title ×2，pg_search 无——查询词只在 title/body 一侧出现时两侧 #1 可能不同。

### systemd 部署示例（server 侧）

```ini
# /etc/systemd/system/lingtai.service
[Unit]
Description=LingTai memory hub (lingtai serve)
After=network.target

[Service]
User=lingtai
WorkingDirectory=/srv/lingtai
ExecStart=/usr/local/bin/lingtai serve --config /etc/lingtai/config.toml
Restart=on-failure
RestartSec=3

[Install]
WantedBy=multi-user.target
```

```bash
sudo systemctl daemon-reload && sudo systemctl enable --now lingtai
```

## 安全与多用户治理

> **单 token vs 多用户**：`[server] auth_token` 为 bootstrap 超管通道——持有 token 即获得读写与审核裁决的全部权限（映射为超管用户 "default"）；需要按用户区分身份、限制写面/裁决权时，由超管经「用户账号管理」接口建号分配（账号入库，旧 `[auth]` 配置段已移除——出现即启动报错）。另：token 若含 `+`，经 `?token=` 交换时需 URL 编码为 `%2B`（header/cookie 通道不受影响；服务端生成的用户 token 恒为 hex，天然无此问题）。

LingTai 面向内网部署：**默认零鉴权**（内网信任期零迁移成本）；跨网段暴露或不可信网络可达前，先开 Token 鉴权。

### Token 鉴权（M8）

```toml
[server]
bind = "0.0.0.0:8420"
auth_token = "<长随机串>"   # 缺省不写 = 关闭；空串启动明确报错
```

- **覆盖面**：开启后除 `/login` 提示页外无任何端点豁免——REST `/api/*`、MCP `/mcp`、Web UI 全部要求 token。启动日志出现 `auth enabled (token auth)`（info 级）；关闭态行为与既往逐字节一致。
- **凭证通道**（三通道并列，服务端恒时比较）：`Authorization: Bearer <token>`（推荐）；`X-Lingtai-Token: <token>`（等价通道）；cookie `lingtai_auth`（UI 专属，HttpOnly + SameSite=Lax）。`?token=` 查询参数仅是浏览器 UI 的换 cookie 流——程序化客户端一律走 header（误用 query token 的 API 请求得到 302+Set-Cookie 而非数据，fail-closed）。
- **UI 登录流**（零 JS）：首次访问任意页 302 到 `/login`；任意页地址带 `?token=<token>` → 验证通过 Set-Cookie 并 302 回原页（token 参数剥离），本会话免带。POST 永不换 cookie——无凭证 POST 一律 401。
- **token 生成与存储**：bootstrap token 用 `openssl rand -hex 32` 自行生成（字符集限 ASCII 字母数字与 `-._~+/=`，非法字符启动报错）；客户端优先 `LINGTAI_TOKEN` 环境变量（不落盘）；写配置文件收紧 `0600`；**服务端只存哈希**（M15）——用户 token 库内只存 sha256 hex，明文永不落库/日志/事件。避免 `lingtai config set auth_token <值>` 直接敲在命令行（进 shell 历史）——用编辑器直改文件或从受控密钥文件读入环境变量。
- **轮换**：bootstrap token 改配置重启生效；用户 token 走 `POST /api/users/{u}/reset-token` 即时生效（旧 token 立即 401）。轮换时机：初次分发后、疑似泄漏后、`?token=` 浏览器历史暴露的缓解。
- **传输注意**：token 明文 HTTP 仅限可信内网；跨网段置于 TLS 反代之后（建议反代对下行 cookie 补 `Secure` 属性）；本服务自身无访问日志中间件，`?token=` 的暴露面在前置反代的访问日志——部署反代时请脱敏 query string；`?token=` 会留浏览器历史（零 JS 换 cookie 的取舍，一次换取即转 HttpOnly cookie）。
- **内网 → 跨网段演进路径**：①内网信任期零鉴权 → ②内网开 token → ③跨网段前置 TLS 反代 + token + 反代日志脱敏三层叠加。①→②只改 serve 配置一行；②→③只加反代不动 LingTai 配置。
- **客户端注入**：CLI 全命令统一收口注入双头（`Authorization: Bearer` + `X-Lingtai-Token`）；`lingtai local` 网关 stdio 侧同链注入、http 反代无凭证转发补 `X-Lingtai-Token`；hooks 三脚本走 CLI 自动注入。`lingtai export` 本地直连与 token 无关。`lingtai doctor` 附鉴权探测行（401+无 token 提示配置链 / 401+有 token 提示凭证被拒 / 2xx 报实际开关态）。

### 用户账号管理（M15：账号入库，users 表）

账号存库（迁移 v8）：`users(username 主键, token_hash 唯一, is_admin, created_at, disabled_at)`——token 库内只存 sha256 hex；`disabled_at` 非空即软禁用。由超管统一创建与分配（**仅超管**可管用户；无鉴权模式按信任态开放）：

```console
# 建号（201 响应一次性返回 token——明文不再可见，错过只能重置）
curl -X POST -H "Authorization: Bearer <超管token>" -H "Content-Type: application/json" \
     -d '{"username":"bob","is_admin":false}' http://127.0.0.1:8420/api/users
# → {"username":"bob","token":"<64位hex>"}
```

| 端点 | 语义 |
|---|---|
| `GET /api/users` | 列表（无 token_hash） |
| `POST /api/users` `{username, is_admin?}` | 建号 → 201 + `{username, token}`（一次性返回）；同名 409 |
| `POST /api/users/{u}/reset-token` | 换新 token（旧 token 即时 401） |
| `POST /api/users/{u}/disable` / `enable` | 软禁用（认证即时失效）/ 启用 |
| `DELETE /api/users/{u}` | 物理删 + 该用户 scope_acl 行级联清理（memories/events 软数据不动） |

**Web UI `/users` 页**（仅超管可见；零 JS）：账号列表 + 建号表单 + 逐行重置/禁用/删除；建号与重置的 token 在结果页一次性显示（刷新即失）。**最后超管锁死**：对最后一个 `is_admin=true` 行执行 disable/delete 一律 409 拒绝（enable 恒放行）——bootstrap "default" 是配置身份不入库，新库永远有兜底入口。审计五类事件全落 events（`user.created` / `user.token_reset` / `user.disabled` / `user.enabled` / `user.deleted`，payload 不含 token）。username 白名单 `^[a-z0-9][a-z0-9_-]{0,31}$`（禁冒号）；保留名 `default` 不可建。users 表 DROP 后重启自愈补建**空表**（账号不恢复，按 runbook 重建）。

**从 `[auth]` 配置段迁移（runbook）**：①保留/补上 `[server] auth_token`，删除 `[auth]` 段（不删启动报错，报错文案即指引）；②以 bootstrap 超管登录 UI 或 REST 按旧账号清单逐人建号（原 admins 勾 is_admin），一次性 token 经安全渠道分发；③旧 token 自此失效，成员各自更新 `LINGTAI_TOKEN` / 配置文件；④原 `personal:<user>` / ACL 授权不受影响。

### scope ACL 与权限模型（M9/M10）

身份之上按 **scope**（记忆归属域：`personal:<user>` 个人库、`team:<name>` 团队库）做角色授权。ACL 行存库（迁移 v6）：`scope_acl(scope, user, role)`，同一用户同一 scope 一个角色，role 限 `reader|writer|admin`。表 DROP 后自愈补建**空表**（授权行按需重配）。

**权限模型**（角色由低到高）：

| 角色 | 能力 |
|---|---|
| （无权限） | 对该 scope 无任何操作（含读） |
| reader | 读 / 检索 / `lingtai gen` / `/api/index` |
| writer | reader + 写入 / 编辑 / watch 推拉 / transcripts 上传 / embed 回填 |
| admin | writer + 审核裁决 / 回滚；ACL 管理另仅限超管（v1 简化裁定） |

**角色矩阵**（全端点执行；核心行）：

| 路由 | 所需角色 |
|---|---|
| `GET /api/memories?scope=` / `/api/search?scope=` / `/api/index` | reader（查询参数 scope） |
| `GET /api/memories/{id}` · versions · UI 详情 | reader（条目所在 scope；越权与不存在同 404/200 [] 不区分） |
| `POST /api/memories` · PATCH · upsert-by-source · UI 编辑 | writer（body scope；upsert 迁库时新旧 scope 都须 writer） |
| `POST /api/memories/{id}/status` · rollback · UI 裁决/回滚 | admin（条目所在 scope） |
| `POST /api/capture` · `POST /api/admin/embed-backfill` | writer（本人 `personal:<user>`；显式降权行可封禁受损 token） |
| 无 scope 的列表/检索 · UI `/`、`/review` | 已认证 + **行级可见谓词**（见下） |
| `GET /api/stats` | 已认证（聚合口径，无逐行正文） |
| `GET /api/l0` / `GET /api/transcripts/{id}` | 已认证 + owner 级收口（本人会话窗/本人行；交接单窄放行见「交接通道」节） |
| `/api/acl` · `/api/project-team` · `/api/users` 系列 | **仅超管** |

**行级可见性（M10）**：无 scope 参数的列表/检索/UI，对普通用户按行级可见谓词过滤——`(非 personal scope) ∪ (personal:<me>) ∪ (显式 ACL 行)`：他人 personal 库默认不可见（私有），本人库与 `team:*` 等共享 scope 可见，显式 ACL 行可分享指定用户。列表 SQL 谓词下推（分页精确），检索融合后内存过滤（过滤后不足即真不足）。**超管与无鉴权/单 token 模式不过滤**。`lingtai gen --scope` 省略时同理只生成该 token 可读的 scope。

**默认策略**（无 ACL 行时；判定优先级：超管旁路 > 显式 ACL 行 > `personal:` 前缀默认 > 其余前缀默认）：`personal:<user>` → 私有（仅本人 admin）；`team:*` 及其余非 personal 前缀共享 scope → 已认证用户 reader；单 token/无鉴权 + 无 ACL 行 = 现状全权（零漂移）。403 语义：`{"error":"forbidden for scope <s> as <role>"}`。

**actor 审计**：有身份模式 versions/events 一律记 `human:<user>`（以 token 解析为准，不可伪造——`x-lingtai-actor` 头与 UI actor 字段被忽略）；无鉴权部署头/表单仍生效。

**管理面**（仅超管）：REST `/api/acl`（GET 列表 / PUT 覆盖 / DELETE 幂等删）+ Web UI `/acl` 页；`/ui/export` 数据导出页（scope 前缀过滤 + 可选 transcripts + 截断上限表单，GET 直达下载，单文件 Markdown 与 `lingtai export` 口径一致）。**开鉴权/调整权限前先审计**：`GET /api/acl` 过一遍全量授权行，清掉遗留/拼错的行（PUT 覆盖/DELETE 幂等，可安全清理；无鉴权模式下该端点同样可读——升级前审计不留窗口）。

```console
curl -H "Authorization: Bearer <超管token>" http://127.0.0.1:8420/api/acl            # 列表
curl -X PUT -H "Authorization: Bearer <超管token>" -H "Content-Type: application/json" \
     -d '{"user":"bob","role":"writer"}' http://127.0.0.1:8420/api/acl/team:eng      # 新增/覆盖
curl -X DELETE -H "Authorization: Bearer <超管token>" \
     "http://127.0.0.1:8420/api/acl/team:eng?user=bob"                               # 删除（幂等）
```

```text
# 配方示例：团队 eng 库全员可读、两名工程师可写、一人可裁决；个人库各自私有
PUT /api/acl/team:eng  {"user":"alice","role":"admin"}    # 裁决 + 回滚
PUT /api/acl/team:eng  {"user":"bob",  "role":"writer"}   # 写入 + 编辑
# 其余成员不落行 → 默认 reader；personal:<user> 不落行 → 默认仅本人 admin
```

**MCP 消费面治理**：`lingtai local` 网关与 CLI 直连 REST 的 MCP 工具走 `/api/*`——矩阵全量生效；serve 直挂 `/mcp` **多用户模式下仅超管可用**（M9-T4）。多用户部署的成员会话采集请走 REST `POST /api/capture`（SessionEnd hook 经 CLI/网关）——落本人 owner；经直挂 `/mcp` 的 `mem_capture` 恒落共享 `"default"` 租户且 Rewrite 软失效跨库全量命中（暴露面窄但如实记录）。

**跨部门/跨网段前检查单**：①开多用户 token 身份（`POST /api/users` 逐人建号，弃用共享单 token）；②审计存量授权（`GET /api/acl` 清遗留行）；③按最小权限落 ACL（不给"顺手 admin"）；④认知跨库可见口径（personal 私有、team 可见、显式行分享）；⑤收敛 MCP 消费（成员走网关/CLI 直连 REST；hooks/watch 配专用非超管 token）；⑥跨网段再加 TLS 反代 + 日志脱敏。

### scope 三段约定：项目子 scope（M32）

scope 支持第三段项目维度：`team:<组>:<项目>` / `personal:<owner>:<项目>`——配合尾星前缀检索即可按项目过滤子树：

```bash
lingtai search "部署" --scope 'personal:alice:lingtai'   # 精确：该项目库
lingtai search "部署" --scope 'personal:alice*'          # 尾星：alice 的 base + 全部项目子树
```

- **产侧打标**：encode prompt 判断项目名（判断不出退 transcript 行 project 列——hooks 上报的 `$PWD` 目录名）；upgrade 继承簇成员的 project 段。REST/MCP 手写任意 scope 不受限。
- **消费侧**：`lingtai gen` 把带 project 段的 semantic 分组渲染 `## 项目：<project>` 小节（`--project` 另拉项目库渲染共享两节）；dream 晋升级以三段 personal 子 scope 为 L1 候选——项目打标是晋升管道的原料。
- **可见性判主**：三段子 scope 归首段 owner（`personal:alice:lingtai` 对 alice 本人全权，对他人同 `personal:alice` 私有口径）。**ACL 行不继承子树**——bob 持 `personal:alice` reader 行时子树仍不可见（fail-closed：分享子树是显式动作 `PUT /api/acl/personal:alice:lingtai`）。

### 写入门禁 require_approval（M12）

身份与 ACL 之外的内容治理开关（防投毒模式的轻量实现）：配置一组 scope 模式（前缀语义与检索尾星一致；**缺省空列表 = 直通零漂移**），命中列表的**新写入**落 pending 进人工审核：

```toml
[governance]
require_approval = ["team:*", "project:*"]   # 共享库的新写入一律待审；personal:* 不受影响
```

- 功能落点是 `POST /api/memories/upsert-by-source` 的**新 source 分支**（watch push，唯一现状直落 active 的写入面）；REST save 与 MCP mem_add 恒 pending（M1 审核队列语义，早于本门禁）；PATCH 与 upsert 的 update 分支是编辑既有，不设门；**超管同受门**（治理开关不分身份）；UI 无新建表单。
- 配置错误（空串条目、纯星 `*`）启动即拒。与 dream 无交集（dream 自动批准属系统管道政策，非用户写入投毒面）。

### 多团队部署纪律（M44：身份 → 授权 → 归属 → 门禁的运维序）

多人共享一个 serve 实例时的操作员 runbook——**按序逐项**，乱序的典型代价是混库或越权：

1. **users 表建号**：配 `[server] auth_token` 起 bootstrap 超管，`POST /api/users` 或 `/users` 页逐人建号——**每人各自 token**。
2. **成员 Agent 走 local 网关持本人身份**：每台成员机 `lingtai local` + `LINGTAI_TOKEN` 配**本人** token。**不要把 bootstrap token 发给成员共用**——它恒为超管且经它采集的 transcripts 恒落共享 default 租户（多人共用 = 经验混库 + 越权读写，是多用户部署第一大忌）。
3. **开写入门禁**：`[governance] require_approval = ["team:*", "project:*"]`——共享面不走免审直通。
4. **`/acl` 页维护项目成员**：project scope 逐人落行——**writer 行 = 晋升资格**（reader = 观察者不晋，无行不晋，超管旁路不获资格）；成员的 encode 产物落三段子 scope 本人全权。
5. **`/project-team` 页维护项目归属**：project slug → `team:<name>`——L2 泛化的目标解析表（REST：GET 列表 / PUT upsert `{team}` / DELETE 幂等删；审计 `project.team.set`/`delete`）。
6. **晋升管道的三前提**（缺一则对应相空转不报错）：`[llm.chat]` 在场；encode 项目打标在产三段子 scope；L2 另需 project_team 映射行。观测走 `dream.promote` 事件与 `/review` 待审段。
7. **watch 与门禁交互**：成员机 `watch_scope` 指本人三段子 scope；push 命中门禁落 pending、pull 只拉 active——批准前暂不一致属预期。

## 验收与测试

### 全量验证：`scripts/test-all.sh`

标准入口，四段 fail-fast（任一段失败立即退出且信息带段名；输出全程 tee 进 `target/test-all.log`，尾行 `== test-all EXIT rc=N ==` 是完成标记——日志尾无 EXIT 行 = 进程被静默终止，须排查而不是当成功）：

1. `cargo test --workspace --all-targets -- --show-output`（**全量口径必须 `--all-targets`**——plain `cargo test --workspace` 对 example 目标只编译不执行，M19 教训；`--show-output` 使 skip-warn 降级信号进日志）
2. `cargo test -p lingtai-cli --examples`（example 单测独立段，双保险）
3. `cargo clippy --workspace --all-targets -- -D warnings`
4. `cargo fmt --all -- --check`

**测试容器矩阵（单容器三库，2026-11-24 起）**：`lingtai-pg17-all`（PG17 三合一 age+pg_search+vector）@127.0.0.1:**15436** 一个实例承载三路 database（compose 定义在 `environments/pg17-all/`）——`LINGTAI_TEST_PG_DSN` → `/lingtai_tantivy`（逃生舱路径）、`LINGTAI_TEST_PGSEARCH_DSN` → `/lingtai_test`（pg_search 主路径）、`LINGTAI_TEST_AGE_DSN` → `/lingtai_age`（AGE 图，库上预建 age 扩展与图）；Neo4j 独立容器 @17687（`LINGTAI_TEST_NEO4J_URI`）。此前 15432/15433/15434 三容器布局已退役。DSN 缺省已内置于 test-all.sh，沿既有环境变量名可覆盖。

**测试陷阱（必读）**：

- 容器未起时 PG/图用例**静默降级**（skip-warn 只跑 sqlite，测试数不变）——**全绿 ≠ 双后端真跑了**。跑前用 `docker --context colima-dev ps` 确认容器活着。
- 全量测试跨进程共享 PG 测试库会互 truncate 制造假失败——**全量应排队执行，勿并行**。
- 三库严格分立勿混指：tantivy 库上不容 PgSearch 模式 connect（会建 bm25 索引污染「逃生舱不建索引」对照断言）。
- `LINGTAI_TEST_PG_RESTORE_DSN` 勿配只读用户（快照 restore 用例会 42501 红）——不配即从主 DSN 派生，缺省即可。
- 实例级引导（`lingtai_ro` 角色 / `lingtai_noext` / `lingtai_test_restore` 库）容器重建后须重做。

### 里程碑验收脚本（冻结口径）

验收脚本 12 个端到端锁行为（R-SCRPT-1 精简布局）：**活跃面** `scripts/` 下 accept-m3 / m30 / m31 / m32 / m44 / m46 + 公共骨架 `scripts/lib.sh`（free_port/wait_http/wait_for 等骨架函数收编，超时次数经 `WAIT_HTTP_TRIES`/`WAIT_FOR_TRIES` 调）；**归档面** `scripts/archive/` 下 accept-m1（永冻结身份保留）/ m2 / m5 / m7 / m8 / m9（早期里程碑面，功能已被 test-all 的 cargo e2e 大半覆盖；内容零改动，cd 基准上移一级保持可跑）。另有 `scripts/cleanup-tmp.sh`（验收残留清理，见文末）与 `scripts/devlog-bootstrap.sh`（自举语料流水线——把本仓开发会话经 ingest 采集 → dream 全链跑真 → 生成 devqa 评测集，评测节「真实语料四臂」读数的复现入口）。冻结与修订规则见文末「冻结契约说明」。

#### M1 验收口径

```bash
bash scripts/archive/accept-m1.sh
```

脚本覆盖（固定使用 18420/8421 端口与 mktemp 临时数据目录，不触碰 `./data`）：

1. **双客户端共享**：serve 起库 → A 机 save → A/B 机（不同 cwd）search、get、REST `/api/index` 均命中，Web UI 首页/详情页 200；
2. **MCP http（serve）**：`/mcp` initialize → notifications/initialized → tools/call mem_search 命中（rmcp stateful 模式，需双类型头与会话 id）；
3. **本地网关**：`lingtai local` 起 stdio MCP + `127.0.0.1:8421` http 反代，经反代完成同样 MCP 流程；
4. **export + 备份恢复**：export 产出 `personal/hjx/memories/<id>.md`；取最新快照覆盖 `lingtai.db`（先清 WAL/SHM）重启 serve 后读回验收条目。

人工验收清单：

- [x] stdio MCP 握手成功（本机实测：`serverInfo.name = "lingtai"`，补发 initialized 后干净退出 0）
- [ ] 会话结束后 transcripts 表新增一行（待部署环境验证：需 Claude Code 实机 SessionEnd hook 触发 `/api/capture`）
- [x] 浏览器 UI 搜索/详情可用（本机实测：脚本第 1 段断言 200）
- [ ] Claude Code 新会话注入与 `mem_search`（待部署环境验证：按接入步骤配置后实机确认）

脚本 4 段 + 本机清单 2 项通过 = **代码就绪**；M1 判定标准（两台真实电脑的注入与检索）在剩余部署环境清单项完成前保持 **OPEN**。

#### M2 验收口径

```bash
bash scripts/archive/accept-m2.sh
```

四段全绿输出 `ALL PASS`（serve 与假 LLM stub 均随机端口 + mktemp 数据目录）。spec §10 M2 验收四条的映射（「四类工具同库读写」由 MCP/REST/UI/gen 四类消费方共同覆盖）：

| spec §10 M2 验收条 | 脚本段 | 关键断言 |
|---|---|---|
| T+1 管道：会话底账上传后离线提炼为记忆 | 1) T+1 管道 | python3 假 LLM stub + `[dream] schedule_secs=1` → capture 归档 transcript → ≥2 轮调度后 pending episodic 含 stub 固定标题，sources 带 `lt:t:` 指针 |
| 审核闭环：pending/conflict 的人工裁决 | 2) 审核闭环 | status 批准 → `/review` 不再含其 id；造 conflict → 矛盾段含 → UI 表单裁决 → 详情页 active |
| 四类工具同库读写（MCP/REST/UI/gen） | 1–3 段联合 | CLI save 语义规则 + REST 批准后 `lingtai gen` 从同一库产出，文件含标题与来源 id |
| watch 跨机同步 | 4) watch 同步 | tempdir A 预写文件 → watch 初始对齐 push（服务端出现 `lt:file:` 条目）→ B 机 watch pull → 两侧文件逐字节一致 |

人工验收清单：

- [ ] 两台真机 watch 对同步步步验证（待部署环境验证）：双向同步 + 复核「删除不传播」与「时间新者胜」两条边界。
- [ ] reranker 形状探测结果回填（待内网探测）：双形态已实现（TEI / Cohere，`[llm.reranker] format` 显式指定，不自动探测）；Jina 等其他形状 defer。
- [ ] 内网 vLLM / Embedding 真实配置示例回填（待部署环境验证）：生效判据 = serve 启动日志 `llm.chat ready` / `llm.embedding ready`。

脚本 4 段全绿 = **代码就绪**；上述 3 个部署环境清单项完成前保持 **OPEN**。

#### M3 验收口径（双后端存储抽象）

```bash
# PG 段可选：挂 LINGTAI_ACCEPT_PG_DSN（独立于 cargo 测试的 LINGTAI_TEST_PG_DSN，
# 验收自建独立库并自清）；未设只 SKIP 不 FAIL。
# M16 修订：目标环境为带 pg_search 的 PG 服务端——2026-11-24 起指向单容器
# 三库矩阵 lingtai-pg17-all @15436（缺省 bm25 配置 = 真实缺省 pg_search 主路径）。
export LINGTAI_ACCEPT_PG_DSN='postgres://lingtai:lingtai@127.0.0.1:15436/lingtai_test'
bash scripts/accept-m3.sh
```

| 脚本段 | 覆盖 | 关键断言 |
|---|---|---|
| A) sqlite 后端（永远跑） | 存储抽象不回归 | 启动能力日志；save→search→PATCH→批准→gen AGENTS.md 含条目→快照存在 |
| B) PG 后端（env 门控） | StoreBackend 的 PG 实现走同一 wire；M16 起 pg_search 主路径 | 自建 `lingtai_accept_<pid>` 库 → `backend = "postgres"`（bm25_backend 不写 = 缺省 pg_search）→ 与段 A 完全相同断言序列（search 命中为集合级口径）→ 快照 `lingtai-*.dump` 非空 → **灾备冒烟**（pg_dump → 全新库 restore → connect → `/api/search` bm25 命中）→ 收尾 DROP |
| C) 两后端等价抽检 | 同输入序列两库行为一致 | 3 条不同 type 各自 status 流转 + PATCH，分别打两库 → `GET /api/memories/{id}` 响应逐字段一致（id/时间戳除外） |

人工验收清单（真 PG 服务器部署项；本机容器路径已由脚本 B/C 段覆盖）：

- [ ] 真 PG 服务器部署：按「团队部署」节三形态之一部署 → 建库与专用角色 → 拷模板改 dsn → 启动确认 `storage=postgres vectors=pgvector`。
- [ ] pgvector 扩展安装（≥ 0.8）与 pg_search 扩展安装（≥ 0.25 + preload）——缺失时 serve 启动明确报错不降级；无法 preload 的托管 PG 设 tantivy 逃生舱。
- [ ] pg_dump 前提：部署机 PATH 有 pg_dump 且版本不低于服务端大版本（`apt install postgresql-client`；macOS `brew install libpq` 后把 `/opt/homebrew/opt/libpq/bin` 加入 PATH，或设 `PG_DUMP_BIN` 指路）——缺失仅快照不可用。
- [ ] HNSW/dims 换模型重建向量表：先停 serve → PG `DROP TABLE memory_vectors` / sqlite 删 `mem_vec` → dims 改新值 → 重启（自愈补建空表）→ `lingtai embed` 全量回填。

脚本 A 段全绿 +（env 设时）B/C 段全绿 = **代码就绪**；真 PG 部署清单项完成前保持 **OPEN**。

#### M5 验收口径（检索加权与 dream 升级/归并）

```bash
bash scripts/archive/accept-m5.sh
```

sqlite 单后端即可（双后端等价已由 accept-m3 锁定）。stub 按 system prompt 分派四种固定回执；`[search]` 三键与升级/归并窗口全部吃缺省值（验收的就是缺省行为）；`audit_sample = 0`（纠错级不掺和）。

| 脚本段 | 覆盖 | 关键断言 |
|---|---|---|
| 1) 加权检索 | 同分平手被 recency 信号重排 | 两条等长同构正文 BM25 精确平手；只 get 触后入者 → 缺省温和权重下刚访问者反超；启动日志含 `search weighting enabled` |
| 2) 升级链 | 跨场景 episodic → 语义升格全链（M30 自动批准改版） | 两个不同 session 各归档 transcript → encode 产出两条 active episodic → 聚类 + LLM 判 upgrade → semantic 提议直接 active + 同轮归档两原件 + `memories.approved` 事件 → gen 产物含新规则 |
| 3) 归并链 | 等价对自动归并（M30 等价即并改版） | 近同义语料批准 → LLM 判 equivalent → 早入者自动归档（`merge: superseded by`）、后入者 active、`dream.merge` 事件 merged=1——无 conflict 队列环节 |
| 4) 幂等重跑 | 两级重扫零新建 | 全库快照 → dream 再空转 ≥3 轮 → 快照逐位不变 |

人工验收清单（真 LLM 环境下的人工流；M30 后人工介入收窄至翻案与回滚）：

- [ ] 自动批准产物的复核与翻案：`/review`「自动批准（dream）」段回放最近 20 条——误批条目走版本历史回滚（rollback 是 archived 复活的唯一正门）；升级原件回滚前先移出 active 的升级件（顺序不能反）。
- [ ] merge 自动归并的翻案流：事件计数与归档落款可 grep 定位——误并翻回 active（archived 走 rollback），此后该对不再重复归档直到成员被编辑。
- [ ] audit 三分支的人工接管面：`/review` 矛盾段只见 unverifiable 兜底条目；人工核对 transcript 原文后裁决。

脚本 4 段全绿 = **代码就绪**；三段人工流清单项完成前保持 **OPEN**。

#### M7 验收口径（生命周期 + 运营 + 压缩注入）

```bash
bash scripts/archive/accept-m7.sh
```

sqlite 单后端；无 LLM stub（衰减级纯规则）。三项能力概述见上文各节（衰减级 / 运营统计 / PreCompact 注入）。

| 脚本段 | 覆盖 | 关键断言 |
|---|---|---|
| 1) 衰减级 | 两级语义 + 铁则 + 幂等 | 三条超龄数据（sqlite3 直改时间戳回拨）：老低置信 episodic 同轮软降且 <0.2 → conflict（reason 正则）；老中置信 semantic 数值下降但永不硬提议；老 user 型铁则不动。断言后 GET 刷访问时间定格 → 稳态零动作 |
| 2) stats | 端点全形状 + UI | `GET /api/stats` 顶层恰五键 / memories 恰三键 / dream 恰五级 / events_tail 恰 20 条最新在前 → UI `/stats` 200 |
| 3) precompact | 纯文本契约 + 铁则 | 有索引态 stdout 含指令行与索引条目、无 `additionalContext` 字样、无 `{` 开头行；PATH 无 lingtai → 静默 exit 0 零输出；索引空 → 零输出 |

人工验收清单（真 Claude Code 实机项）：

- [ ] 手动压缩注入：配好 PreCompact hook 后执行 `/compact`，确认摘要保留记忆线索引用、压缩后 mem_search 能按线索找回细节。
- [ ] 自动压缩注入：长会话触发自动压缩同款注入生效。
- [ ] 超限截断实机：索引超 9500 字符时注入仍以指令行开头、索引被自截并带截断标记。

脚本 3 段全绿 = **代码就绪**；实机清单项完成前保持 **OPEN**。

#### M8 验收口径（Token 鉴权 + 衰减扫描水位）

```bash
bash scripts/archive/accept-m8.sh
```

sqlite 单后端；CLI 一律 `--config` 沙箱配置 + `LINGTAI_URL=` 置空，隔离宿主机 env 与 `~/.lingtai/config.toml`。

| 脚本段 | 覆盖 | 关键断言 |
|---|---|---|
| 1) 兼容 | auth_token 缺省 = 现状零漂移 | m1 式核心链 + 关态 `/login` 404 + 启动日志无 `auth enabled` 行 + doctor 报「鉴权: 关闭」 |
| 2) 拒绝面 | 鉴权开无凭证 fail-closed | `/api` GET/POST 401（含 WWW-Authenticate）+ `POST /mcp` 401 + UI GET 302→`/login` + UI POST 401 |
| 3) 通过面 | 交换流 + 三通道 + CLI 注入链 | `?token=` 交换 302 回原路径 + Set-Cookie 精确属性串；cookie/Bearer/X-Lingtai-Token 三通道 200；CLI 全命令带 token 过；空 env save 被 401 拒；doctor 两态 |
| 4) 衰减水位 | 600 条两轮分批消化 | 600 条回拨 91d → `dream.decay` 首条 soft_decayed:500、次条 100（每轮钳 500 + 游标推进）→ 全部 active 且 confidence ≤0.45 |

人工验收清单（真浏览器实机项）：

- [ ] 真浏览器登录会话：302 `/login` → `?token=` 回跳原页且本会话免带；关浏览器重开重新走 `/login`。
- [ ] 错 token/半截 token 浏览器表现：错值停在 `/login` 不下发 cookie；无凭证深链 POST 得 401 错误页。

脚本 4 段全绿 = **代码就绪**；真浏览器清单项完成前保持 **OPEN**。

#### 后续里程碑验收要点（m9 / m30 / m31 / m32 / m44 / m46）

同款骨架（sqlite 单后端、随机端口、mktemp + trap 自清、全绿 `ALL PASS`、fail-fast 带段名）：

- **accept-m9**（五段）：多用户治理全链——单 token 兼容零漂移；建号（bootstrap 超管 + POST /api/users）→ PUT ACL 行全量核对 → 角色矩阵逐路由 403/放行对照 → 直挂 `/mcp` 多用户仅超管 403 硬化（普通 token 经网关全通）。
- **accept-m30**（五段）：四管道自动批准——encode/upgrade 直批 active + `memories.approved` 事件；merge 等价即并；audit 三分支仲裁（新代旧/作废/unverifiable 兜底进 `/review`）；`/review`「自动批准（dream）」观测段。
- **accept-m31**（四段）：T0 原文回溯——`GET /api/transcripts/:id` 双语义（行 id 直读 / 新旧两代指针：哈希匹配 exact、不等 changed、无行 missing）+ MCP `mem_source` 聚合 + owner 越权 404 分明。
- **accept-m32**（三段）：encode 产侧项目打标（假 chat 产 project 字段 → 三段子 scope；含冒号防呆落 base；尾星检索三面）+ 团队画像（team owner 归纳落 `team:<name>` 主库）+ gen 项目分组冒烟。
- **accept-m44**（六段）：晋升级全链——授权面（/api/acl + /api/project-team + UI）→ L1 三臂（高置信 active / 低置信 pending / 判否 memo）→ L2 泛化（等价簇信号 + team 落点）→ 双活原件不动 → mem_source 记忆指针族 → gen 项目共享两节。
- **accept-m46**（五段）：交接单端到端——建号 alice/bob/carol → 跨用户全链（建单 → 列表瘦身 → accept → 下钻放行 → done 收权）→ 状态机/越权对照（409/403/404 分明 + C3 防洗白）→ 同人两例（machine 差异单 + gen `--machine` 注入路由命中/不命中）→ 零漂移对照（无单用户 gen 输出与基准 diff 为空）。

### 多 Agent 采集验收清单

- [ ] `lingtai import claude-code --limit 3 --dry-run`：真数据摘要合理（会话/段/时间范围），脱敏计数如实
- [ ] `lingtai import pi --limit 3 --dry-run` / `lingtai import opencode --dry-run`：真数据跑通
- [ ] `lingtai import deepseek-harness --dry-run`：zstd 流真样本跑通（会话/段计数与真数据一致）
- [ ] `lingtai import qwen-office` → 非零退出 + "该 Agent 暂未支持，等待格式样本"（stub 家——qwen-office / doubao-work；qoder / workbuddy 已实现可真跑）
- [ ] 重复执行同一 import 两遍（真跑）：第二遍 requests=段数（exact 替换），`memory_versions` 行数不膨胀
- [ ] `[ingest] agents=["claude-code"] interval_secs=2 quiet_secs=0` 起 serve：新写一个 jsonl 进扫描目录并静默后，≤2 轮内 events 表出现 `ingest.scan` 且 transcripts 新增
- [ ] 进行中文件（mtime 持续更新）不被采集（`quiet_secs` 判定）
- [ ] `GET /api/l0` 摘要包含新导入 agent 的会话内容线索

### 验收残留清理（人工执行）

验收脚本一律 `mktemp -d` + trap 自清，正常路径零残留；但人工验收/评审冒烟常以 `mktemp -d /tmp/lingtai-<特征>.XXXX` 落盘，中断即残留。`scripts/cleanup-tmp.sh` 列出 TMPDIR 与 `/tmp` 中的 `lingtai-*` 残留目录（默认 **dry-run 只列出、且仅列 mtime ≥24h 前的**——进行中的冒烟目录有龄保护不动）：

```console
$ scripts/cleanup-tmp.sh                        # dry-run：列出（仅 24h 前的）
$ scripts/cleanup-tmp.sh --any-age              # dry-run：不限龄列出
$ scripts/cleanup-tmp.sh --yes --count N        # 全量删：删前回显清单，实扫数 ≠ N 整批拒删
$ scripts/cleanup-tmp.sh --yes <path>...        # 只删所列路径（须为扫描根内 lingtai-* 真目录）
```

**不存在盲删通道**——`--yes` 必须二选一：全量配 `--count N` 计数锁（防 dry-run 与删除之间清单漂移），或显式列路径（任一路径不是扫描根内 `lingtai-*` 真目录、或龄不足 24h 且未加 `--any-age`，整批拒删 fail-closed）。退出码：0 成功 / 1 拒删 / 2 用法错误。**人工执行**，不在任何自动流程中调用——删除不可逆，由人过目列表后再决定。

## 冻结契约说明

动任何冻结物前必读 design.md §17；要点：

- `scripts/accept-m1.sh` **永冻结**（用户契约；R-SCRPT-1 归档至 `scripts/archive/`，身份保留）；accept-m2..m9 / m30+ **房冻**——修改须控制器显式授权并记 SDD 账本（修订处在脚本内注释标记 R-XX-N）；`scripts/lib.sh`（公共骨架）同房冻。本 README 的验收描述与脚本行为一致，描述错误同样误导验收。
- `config.example.toml` **零生效键**：只许注释（测试 `example_config_effective_keys_frozen` 锁定）；sed 目标串 `8420` / `./data` / `interval_secs = 300` 不可触碰。
- **MCP wire 稳定**：工具签名/参数形状不变，新能力走 REST-only 可选参数或 additive 键。已记破例：R-M47-6 `mem_search` 返回包络 breaking（裸数组 → `{"hits", "graph_hits"?}`）。
- **零漂移铁则**：单 token / 无鉴权 + 缺省配置 = 既有行为零漂移；全部既有测试 + 验收脚本不改照绿是每批门槛。
- `/api/stats` dream 段恒五键（accept-m7 冻结断言）。
- 每个里程碑完成时 design.md 滚动更新；spec 权威条款冲突时以 spec 为准（文档权威序：spec > design.md > README）。
