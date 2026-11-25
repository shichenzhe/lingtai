# LingTai 灵台

> 灵台清明，万念有序。

LingTai 是自托管的 Agent 记忆中枢服务（Rust workspace，6 crates：core / dream / ingest / mcp / serve / cli，edition 2024 / Rust 1.85）：以可插拔存储后端（**缺省 SQLite** 单机零配置；团队部署切 PostgreSQL 三件套——事实表 + pgvector 向量 + pg_search BM25）为唯一事实源沉淀记忆与会话底账（transcripts），经 MCP/REST 统一供 Claude Code、Codex、Cursor 等客户端检索与写入；会话只注入 ≤200 行记忆索引，细节由 Agent 按需深读。

**一句话架构（五层）**：L0 底账（可插拔存储，迁移账 v1..v14，快照备份 + Markdown 导出逃生舱）→ L1 服务（`lingtai serve`：REST 30 路由 + MCP streamable-http + Web UI 零 JS，唯一写入点）→ L2 提炼（dream 十级 pass：会话流水 → 记忆离线固化，LLM 产出自动批准生效）→ L3 适配（MCP 五件套 + `lingtai local` 本地网关 + hooks 三脚本 + 文件标准兜底）→ L4 治理（token 鉴权 / 多用户账号 / scope ACL / 写入门禁）。

**关键特性**：

| 特性 | 一句话 |
|---|---|
| 交接通道（M46） | 跨用户/跨机/跨 Agent 的会话交接单：结构化 bundle + 可下钻会话原文 + gen 注入 |
| 实体图谱（M47） | 从记忆抽取「实体-谓词-实体」三元组图，检索结果附 `graph_hits` 独立上下文块 |
| 多 Agent 采集 | 多家 Agent 会话原始数据导入（10 实现 + 2 stub），切段/脱敏/时间保真公共层 |
| 记忆分层（M30-M32） | dream 离线固化自动批准：encode / audit / upgrade / merge / profile / decay / link / entity / promote |
| 项目晋升（M44） | personal → project → team 两级共享知识晋升（双活、指针可溯源） |
| 混合检索 + rerank | BM25 + 向量两路 RRF 融合，条件精排 / MMR / 查询改写，未配置时零漂移 |

Workspace 六 crate（依赖方向 core ← dream/ingest/mcp ← serve/cli）：

| crate | 职责一行 |
|---|---|
| `lingtai-core` | 领域内核（无 axum 依赖面）：双后端（sqlite/pg 逐测试等价）、GraphBackend 三实现（relational/AGE/Neo4j）、tantivy BM25 + jieba、RRF 融合、redact、tpointer 指针解析 |
| `lingtai-dream` | L2 离线提炼十级 pass（encode / audit / upgrade / merge / profile / decay / link / entity / promote，encode 内挂 audit_write 钩子） |
| `lingtai-ingest` | 多 Agent 会话采集适配层（`adapters/`）+ 切段/脱敏/时间保真公共层 |
| `lingtai-mcp` | MCP 工具五件套（direct 进程内直调 / rest 网关转发两形态同 schema） |
| `lingtai-serve` | axum：REST `/api` + MCP `/mcp` + Web UI 零 JS + 备份 + dream/ingest 调度 + auth + governance |
| `lingtai-cli` | 二进制 `lingtai`：15 子命令（见下速查表） |

关键数字（main @ 257fb2d，2026-11-25）：**CLI 15 子命令 · REST 30 路由 · MCP 工具五件套 · dream 十级 pass（9 个 pass 函数 + encode 内挂 audit_write 钩子）· 存储迁移 v1..v14 · 多 Agent 采集 10 实现 + 2 stub**。

本文是**使用手册（入口）**：怎么装、怎么接、怎么配、怎么用、怎么验——每个话题给最小可用信息 + 指针，详情由 docs/ 七板块承接。文档权威序：docs/ 板块（以代码为准的事实权威）> 本 README；`docs/specs/` 与 `.superpowers/sdd/` 为过程产出记录（历史档案，不作现行事实源）。

## Quickstart

三步走：装 → 起 → 接。

### 1. 装

```bash
cargo build --release          # 产物 ./target/release/lingtai（Rust 1.85+）
```

### 2. 起（SQLite 零配置即用）

```bash
./target/release/lingtai serve    # 缺省 bind 0.0.0.0:8420、数据目录 ./data；REST /api + MCP /mcp + Web UI（零 JS）
./target/release/lingtai doctor   # 连通性自检（REST /api/index + MCP /mcp initialize 握手；任一失败退出码 1）
```

另开终端冒烟：

```bash
export LINGTAI_URL=http://127.0.0.1:8420
./target/release/lingtai save "用户偏好 TOML 配置而非 YAML" --type semantic --title "配置格式偏好" --tags prefs
./target/release/lingtai search "配置偏好"
./target/release/lingtai get <ULID>
```

客户端寻址也可落盘：`lingtai config set server_url http://127.0.0.1:8420`（写 `~/.lingtai/config.toml`，此后免每次 export）。浏览器打开 `http://127.0.0.1:8420/` 即 Web UI（`/` 搜索、`/review` 审核、记忆详情与版本、`/stats`、`/acl`、`/users`、`/project-team`、`/graph`，全部零 JS）。REST 挂载面 `/api`（30 路由）+ MCP `/mcp`（streamable-http）；路由全参考 → **docs/api.md**。

写入与审核生命周期一句话：`save` / REST `POST /api/memories` / MCP `mem_add` 的新记忆**恒落 pending**，经 Web UI `/review` 页或 REST `POST /api/memories/{id}/status` 人工裁决后 active；dream 各管道的 LLM 产出按 M30 自动批准政策直接 active（唯一例外：watch push 新 source 直落 active，可被 `[governance] require_approval` 门禁拦成 pending）。任何自动动作都可经版本链回滚翻案。

### 3. 接入 Claude Code

接入物在 `integrations/claude-code/`：

| 文件 | 用途 |
|---|---|
| `settings.example.json` | MCP server + SessionStart/SessionEnd/PreCompact hooks 配置模板 |
| `hooks/session-start.sh` | 会话启动注入 `lingtai index` 记忆索引（≤200 行；lingtai 缺失或失败均静默退出 0，绝不阻塞会话） |
| `hooks/session-end.sh` | 会话结束读 stdin JSON 的 `transcript_path` / `session_id`，POST `/api/capture` 归档底账 |
| `hooks/precompact.sh` | `/compact`（手动与自动）压缩前注入记忆索引（≤10000 字符；纯文本 stdout 契约，不走 JSON） |
| `CLAUDE-memory.md` | Agent 记忆使用规范（会话启动 `mem_search` 全类型混合检索、`mem_add` 的 type 语义纪律、服务端不可达时的共享缓存 fallback） |

三步接入：

1. **MCP**：确保 `lingtai` 在 PATH，把 `settings.example.json` 中 `mcpServers.lingtai`（即 `lingtai local` 本地网关）复制进项目 `.claude/settings.json`（或 `~/.claude/settings.json`）；`env.LINGTAI_URL` 指向 serve 地址。
2. **Hooks**：把 `hooks` 三处命令中的 `/path/to` 替换为本仓库实际路径。可选环境变量：`LINGTAI_USER`（索引 scope，缺省 `default`）、`LINGTAI_URL`（session-end 直连 curl 的上报地址）、`LINGTAI_TOKEN`（serve 开鉴权时的凭证）。
3. **记忆规范**：把 `CLAUDE-memory.md` 并入项目 `CLAUDE.md`，让 Agent 遵守先检索后回答、semantic 需两个独立场景验证等铁则。

**MCP 工具五件套**（参数 key 统一 `type`，与 CLI `--type`、REST `?type=` 一致）：

| 工具 | 一句话语义 |
|---|---|
| `mem_search(query, type?, scope?)` | 检索。**M47 起返回包络 `{"hits", "graph_hits"?}`（R-M47-6 breaking）**——旧裸数组消费者迁 `.hits`；`graph_hits` 为实体图谱独立上下文块（功能关闭时不出现） |
| `mem_get(id)` | 按 id 深读单条（additive `sources_readable` 键标注可回溯性） |
| `mem_add(type, body, title?, scope?, tags?, sources?)` | 写入，恒落 pending 待审 |
| `mem_capture(kind, payload?)` | 会话流水归档（SessionEnd hook 同一服务端路径） |
| `mem_source(id)` | 按 sources 回溯指针：`lt:t:` transcript T0 原文 + `lt:e:` / `lt:promote:` / `lt:generalize:` 记忆指针族下钻（不递归） |

接入细节与陷阱 → **docs/integrations.md**；MCP wire 全貌 → **docs/api.md**。

## 配置最小集

- **本地 SQLite 零配置即用**：不生成配置 = 内置默认（bind `0.0.0.0:8420`、数据目录 `./data`、无鉴权）。
- 需要定制时的最小 `[server]` 段（完整注释示例 `config.example.toml`——冻结契约：该文件零生效键，只作注释字典）：

```toml
[server]
bind = "0.0.0.0:8420"
# auth_token = "<长随机串>"   # Token 鉴权：缺省不写 = 关闭；写入非空值 = 开启（bootstrap 超管通道）
#                             # 生成建议 openssl rand -hex 32；多用户账号由超管经 POST /api/users 建号入库（旧 [auth] 段已移除，出现即启动报错）
```

- **客户端配置**：`lingtai config set <KEY> <VALUE>`（写 `~/.lingtai/config.toml` 的 `[client]`；key：`server_url` / `gateway_bind` / `memory_dir` / `shared_cache_dir` / `watch_scope` / `default_user` / `auth_token`）。寻址链：`env LINGTAI_URL` > 配置文件 > 内置默认；鉴权凭证同链（`env LINGTAI_TOKEN` > `[client] auth_token` > 不发送）。
- **降级铁则**：`[llm.*]` 全部可选——未配置 = 能力关闭不报错（检索退化纯 BM25、L0/gen 降级省段）。

全部键的完整参考（服务端 `[storage]` / `[backup]` / `[dream]` / `[ingest]` / `[search]` / `[governance]` / `[gen]` + PG 与图引擎）→ **docs/configuration.md**；团队 PG 模板见 `config.server.example.toml`。

## CLI 速查表

二进制 `lingtai`（`crates/lingtai-cli`）。全局选项：`-l/--log-level <error|warn|info|debug|trace>`（缺省 warn，日志走 stderr，stdout 是数据通道）与 `--config <PATH>`（客户端配置路径覆盖；serve/local 的 --config 语义不同，以子命令为准）。

| 子命令 | 一句话语义 |
|---|---|
| `lingtai serve` | 启动 REST / MCP(http) / Web UI 服务（--config 为服务端 TOML；缺省 bind `0.0.0.0:8420`、`./data`） |
| `lingtai local` | 本地网关：stdio MCP server + `/mcp` http 反代（缺省 `127.0.0.1:8421`），统一转发 serve |
| `lingtai save <TEXT>` | 保存一条记忆（恒 pending；`--type` / `--title` / `--scope` / `--tags`；成功时末行打印 ULID） |
| `lingtai search <QUERY>` | 全文检索（`--type` / `--scope` / `--limit` / `--csv` / `--json`；默认表格输出含 id 列） |
| `lingtai get <ID>` | 按 ULID 读单条记忆，打印 JSON；未命中退出码 1 |
| `lingtai index` | 打印 scope 索引视图（MEMORY.md 列表文本；`--scope` 缺省 `personal:default`、`--max-lines` 缺省 200） |
| `lingtai export` | 直连数据目录导出 Markdown 逃生舱（不走 REST；sqlite 专属，PG 逃生舱 = pg_dump；`--with-transcripts` 追加 T0 原文） |
| `lingtai gen` | 从 active 记忆生成 Agent 规则文件（`--target agents-md \| cursor-rules` 必填；`--project` / `--machine` / `--agent` 注入路由） |
| `lingtai config` | 客户端配置管理（`init` / `show` / `set <KEY> <VALUE>`；auth_token 展示尾 4 位脱敏） |
| `lingtai doctor` | 连通性检测：GET `/api/index` + POST `/mcp` initialize 握手；任一失败退出码 1 |
| `lingtai embed` | 向量嵌入回填（REST 调 `POST /api/admin/embed-backfill`，服务端持有 embedder；幂等） |
| `lingtai watch` | auto memory 目录跨机双向同步（`--dir` / `--debounce-ms` / `--pull-secs`；启动先 pull 后 push） |
| `lingtai pull` | 共享记忆 OKF 文件树拉取（离线检索兜底；快照视图语义——服务端消失本地随之消失） |
| `lingtai import <AGENT>` | Agent session 历史导入（`--path` / `--since` / `--limit` / `--dry-run`；幂等可重放，走 `POST /api/capture`） |
| `lingtai eval` | 检索质量评测（自起临时 serve 不碰真实库；recall@k / MRR；`--qa-judge` 答案评分层） |

`--type` 取值：`episodic | semantic | procedural | feedback | user`。参数细节与各命令示例 → **docs/api.md**。

## 特性速览

每特性给最小可用信息，详情进对应板块。

### 交接通道（M46）→ docs/architecture.md

跨用户 / 同人跨机 / 同人跨 Agent 的会话交接（`handoffs` 表，迁移 v13）。交接单是自包含 bundle：`note` 四字段（state / decisions / next_steps / pitfalls）+ `docs` 定稿快照 + `memory_snapshots` 内联快照 + `session_refs` 可下钻会话键；状态机 `pending → accepted → done / cancelled`（accept 仅 to、done 为 to+from+超管、cancel 为 from+超管、decline 附 reason、redirect 改派）。建单内容不可变（无 PATCH——改内容 = cancel 重开）。安全核心：pending/accepted 单的 **to 方可沿 session_refs 下钻 from 方会话原文**（唯一既有安全面开孔；done/cancel 即刻收权；放行不变式 `owner == from_user` 防洗白）。消费面：`lingtai gen --target agents-md` 注入「发给我的活跃交接单」段（`--machine`/`--agent` 注入路由键，NULL = 该维不限定）。REST 7 路由、状态机全貌与边界裁定 → docs/architecture.md。

### 实体图谱（M47）→ docs/architecture.md

「实体在全部记忆里的关系网」（`entities` + `entity_relations` 两表，迁移 v14）：dream entity pass 从新 active 记忆抽「实体-谓词-实体」三元组，每条关系带溯源记忆 id。`[dream.entity_graph] enabled` **缺省 false**（逐记忆一次 LLM 调用的成本闸门，须显式开启）。消费 = `graph_hits` 独立上下文块（REST `/api/search` additive 键 + MCP `mem_search` 包络）——**不做检索重排**，融合在消费方（agent 自己拼 prompt）。与 M21 记忆图谱分工：M21 边回答「这条记忆与哪条相似」（memory↔memory，图路加权重排已实测判负关闭），实体图谱回答「实体的关系网」——不重排只供上下文。图模型、产图纪律与读数 → docs/architecture.md。

### dream 离线固化与记忆分层（M30-M32）→ docs/architecture.md

`lingtai serve` 内置 dream 调度（`[dream] schedule_secs` 缺省 3600）每轮按序跑**十级 pass**：encode（内挂 audit_write 矛盾钩子）→ audit → upgrade → merge → profile → decay → link → entity → promote。**自动批准政策（M30）**：encode / upgrade / profile 产出直接 active + 逐条 `memories.approved` 审计事件；merge 等价即并（早入者归档、晚入者保留）；audit 三分支仲裁（新代旧 / 作废 / unverifiable 兜底）——人工质控收窄至 `/review`（decay 硬提议 + unverifiable 兜底），安全网 = 版本链可回滚 + 事件可回放。各 pass 的水位键、幂等与翻案语义（rollback 是 archived 复活的唯一正门）、脱敏纪律 → docs/architecture.md。

### 项目晋升（M44）→ docs/architecture.md

把个人经验沉淀为项目共享知识，再泛化为团队级：L1 `personal:<owner>:<project>` → `project:<slug>`（ACL **writer 资格门**——reader/无行/超管旁路不晋 + 防重三路 + 置信 ≥0.7 路由）；L2 `project:<slug>` → `team:<name>`（project_team 归属映射 + 等价簇信号 + 置信 ≥0.8 更严）。**双活铁则**：晋升是复制不是搬运——原件永不改动，`lt:promote:` / `lt:generalize:` 指针可溯源。消费：`lingtai gen --project <slug>` 渲染项目共享两节；检索 / watch 的 `--scope` 天然支持。晋升管道三前提与多团队运维序 → docs/architecture.md。

### 多 Agent 采集 → docs/integrations.md

会话原始数据两条采集路，同键幂等收敛（`(owner, machine, session_id)` upsert）：① `lingtai import <agent>` 首次历史导入；② serve 内置 ingest_sched 持续增量（`[ingest]` 配置节，会话文件静默后自动入库）。

```bash
lingtai import claude-code --dry-run    # 先看摘要：会话/段/跳过/脱敏命中（零请求）
lingtai import pi                       # 真跑；幂等可重放
lingtai import opencode --path /path/to/other/machine/data   # 导别机数据
```

支持矩阵：**10 实现**（claude-code / pi / opencode / deepseek-harness / codex / gemini-cli / cursor / trae / workbuddy / qoder）+ **2 stub**（qwen-office / doubao-work 报错指路等格式样本）。公共层纪律：30min/20 条切段、时间保真（at = 窗首消息原 timestamp，绝不用墙钟）、24k 截断、内置凭据脱敏正则组**必过滤无开关**、SQLite 源只读。各家默认扫描根与形态表 → docs/integrations.md。

### 混合检索与 rerank → docs/architecture.md

配置 `[llm.embedding]` 后检索升级为混合管线（wire 不变，仅排序变优）：BM25 / 向量两路召回（各 30）→ RRF 融合（k=60、路权 1.0/1.0）→ recency/confidence 加权（缺省 0.1/0/τ30，M12 校准落定）→ 条件精排（`[llm.reranker]`，tei/cohere 双形态）→ MMR 多样性（缺省 0 = opt-in）→ 查询改写（缺省关）。**降级铁则**：未配置 embedding = 等价纯 BM25。检索图路（`[search] graph_weight`）缺省 0 = 关（2026-11-21 矩阵实测开臂负收益）。scope 尾星前缀检索（`team:eng*` 逐字符前缀）；`explain=1` 全链路可解释；`?since=/until=` 时间区间过滤。管线七步、调参交互陷阱（k × 权重必须同屏看）→ docs/architecture.md。

### 检索质量评测（lingtai eval）→ docs/testing.md

可复现评测框架：自起临时 serve（tempdir + 随机端口，不碰真实库），seeded `synth-zh-<N>` 数据集（词法:改写 = 3:2），输出 recall@k 与 MRR 两子集分列。

```bash
lingtai eval                                    # synth-zh-100 纯 BM25 态，表格输出
lingtai eval --embedding-url http://127.0.0.1:11434/v1 --embedding-model bge-m3   # 混合检索态
```

调优工作流 = 同 seed 同数据只变一个维度的 A/B（`LINGTAI_EVAL_EXTRA_TOML` 注入配置段）。外部基准：`--dataset-file` 接 LOCOMO / LongMemEval（`convert_bench` example 转换）；`--qa-judge` 叠加 LLM-as-judge 答案评分（Mem0/Zep 口径）。实测基线读数与判读口径 → docs/testing.md。

### 溯源与 T0 原文回溯 → docs/api.md

记忆的 `sources` 数组携带可回溯指针，`mem_source` / `GET /api/transcripts/:id` 消费：

| 指针 | 指向 | 产侧 |
|---|---|---|
| `lt:t:<machine>:<session_id>:<hash16>` | transcript 原文行（T0；内容寻址） | capture 上传 |
| `lt:e:<id>` | 升格簇的 episodic 原件 | dream upgrade |
| `lt:file:<相对路径>` | watch 同步的源文件 | watch push |
| `lt:profile:<user>` | 画像件的聚合输入库 | dream profile |
| `lt:promote:<原id>` / `lt:generalize:<原id>` | 晋升/泛化的原件 | dream promote（M44） |

capture 按 `(owner, machine, session_id)` **upsert**（同会话重传只留最新行）；**owner = 呈递 token 解析出的用户名**，请求体 owner 字段服务端忽略（租户不可客户端声明）；Rewrite（回退/分叉/改写）触发旧 source 记忆软失效联动（置 conflict，不删除、可回滚）。双语义端点与交接单窄放行 → docs/api.md。

### 安全与多用户治理 → docs/architecture.md

默认零鉴权（内网信任态）；跨网段暴露前先开 `[server] auth_token`（bootstrap 超管通道，三凭证通道：Bearer / X-Lingtai-Token / cookie）。多用户：账号入库（users 表，token 只存 sha256），超管经 `POST /api/users` 建号（token 一次性返回）；scope ACL（reader | writer | admin，`/acl` 页维护）+ 行级可见谓词（他人 personal 库不可见）；写入门禁 `[governance] require_approval`（watch push 新 source 落 pending）。多团队部署 runbook 按序：建号 → 成员持本人 token 走 local 网关 → 开门禁 → 落 ACL → project-team 映射。角色矩阵、token 轮换与演进路径 → docs/architecture.md。

### Agent 消费面（gen / watch / pull）→ docs/integrations.md

```bash
lingtai gen --target agents-md                  # 把 active 规则/流程渲染成 ./AGENTS.md
lingtai config set memory_dir ~/.claude/memories/<project-dir>   # 与 Claude Code autoMemoryDirectory 同目录
lingtai watch                                   # 前台常驻；多机共享同一份文件记忆
lingtai pull                                    # 共享记忆 OKF 树落 ~/.lingtai/shared-cache（离线兜底）
```

- `lingtai gen --target agents-md`：把 active semantic / procedural 渲染成 AGENTS.md（规则/流程两节 + L0 会话摘要段 + 项目共享两节 + 交接单段；各段失败降级省段不阻塞）；`cursor-rules` 目标每条一文件。
- `lingtai watch`：auto memory 目录跨机双向同步（与 Claude Code `autoMemoryDirectory` 指向同一目录；时间新者胜 + 服务端终审仲裁；删除不传播）。
- `lingtai pull`：共享记忆 OKF 文件树落本地（离线时 Read/Grep 兜底；快照视图语义；非空无 manifest 目录拒绝覆盖）。

## 部署速览

| 形态 | 配置 | 适用 |
|---|---|---|
| SQLite 单机（缺省） | 零配置；`backend = "sqlite"` | 个人 / 单机自用 |
| PostgreSQL 团队 | `backend = "postgres"` + `[storage.postgres] dsn = "..."` | 多机共享一套记忆库（三件套：事实表 + pgvector + pg_search BM25） |

```toml
[storage]
backend = "postgres"
data_dir = "./data"            # pg_search 模式下仅承载快照目录

[storage.postgres]
dsn = "postgresql://user:pass@host:5432/lingtai"
max_pool = 8                   # bm25_backend 缺省 pg_search；"tantivy" = 显式逃生舱
```

行为口径一句话：PG dsn 缺失 / 连不上启动**明确报错**绝不回退 sqlite；**单写者守卫**（session advisory lock 启动强制 + 周期探活，失联失锁 fail-closed 退出）；快照两后端同走临时名 + rename 原子写；存储迁移账 v1..v14（前向守卫 + 空表结构自愈——数据不恢复，向量 `lingtai embed` 回填）。部署三形态（paradedb 官方镜像 / 既有 PG 装包 / 托管 PG tantivy 逃生舱）、systemd 示例、快照灾备口径 → **docs/deployment.md**。

## 测试与验收速览

```bash
scripts/test-all.sh   # 标准入口四段 fail-fast：workspace 测试（--all-targets）/ examples / clippy / fmt
                      # 日志落 target/test-all.log，尾行 `== test-all EXIT rc=N ==` 是完成标记
```

- **容器矩阵一行**：单容器三库 `lingtai-pg17-all`（PG17 三合一 age + pg_search + vector）@127.0.0.1:**15436** 承载三路 database（`LINGTAI_TEST_PG_DSN` → `/lingtai_tantivy` 逃生舱路径、`LINGTAI_TEST_PGSEARCH_DSN` → `/lingtai_test` 主路径、`LINGTAI_TEST_AGE_DSN` → `/lingtai_age` 图引擎）+ Neo4j 独立容器 @17687。容器未起时用例**静默降级**（skip-warn 只跑 sqlite，测试数不变）——全绿 ≠ 双后端真跑了。
- **accept 活跃面一行**：`scripts/` 下活跃验收 = accept-m3（PG serve 端到端）+ 公共骨架 `lib.sh` + `test-all.sh` + `devlog-bootstrap.sh`；m1（永冻结身份保留）/m2/m5/m7/m8/m9/m30/m31/m32/m44/m46 与 cleanup-tmp 已归档 `scripts/archive/`（R-SCRPT-1/2，复跑直接 bash 路径）。

测试陷阱（并行互 truncate / `--all-targets` 口径 / 三库分立）与 eval 评测全貌 → **docs/testing.md**。

## 冻结契约速览

动任何冻结物前必读 **docs/frozen-contracts.md**（条款全文）。五条一行式：

1. **accept 脚本冻结**：`scripts/accept-m1.sh` **永冻结**（用户契约；R-SCRPT-1 归档 `scripts/archive/`，身份保留）；accept-m2..m9 / m30+ **房冻**——修改须控制器显式授权并记 SDD 账本（修订处在脚本内注释标记 R-XX-N）；`scripts/lib.sh`（公共骨架）同房冻。
2. **`config.example.toml` 零生效键**：只许注释（测试 `example_config_effective_keys_frozen` 锁定）；sed 目标串 `8420` / `./data` / `interval_secs = 300` 不可触碰。
3. **MCP wire 稳定**：工具签名 / 参数形状不变，新能力走 REST-only 可选参数或 additive 键（已记破例：R-M47-6 `mem_search` 返回包络 breaking）。
4. **零漂移铁则**：单 token / 无鉴权 + 缺省配置 = 既有行为零漂移；全部既有测试 + 验收脚本不改照绿是每批门槛。
5. **`/api/stats` dream 段恒五键**（accept-m7 冻结断言）。

## 文档地图

| 文档 | 内容 |
|---|---|
| README.md（本文） | 入口：装 / 起 / 接三步 + 配置最小集 + CLI 速查 + 特性速览 |
| docs/architecture.md | 架构全景：五层 / 数据模型 / 检索管线 / dream 十级 pass / 记忆与实体图谱 / 交接 / 晋升 / 安全治理 / 已知边界 |
| docs/api.md | REST 30 路由全参考 + MCP wire + CLI 参数细节 |
| docs/configuration.md | 配置全参考（服务端 / 客户端 / `[llm.*]` / `[dream]` / `[search]` / `[ingest]` / `[governance]`） |
| docs/deployment.md | 部署形态：SQLite / PG 三件套 / 三种部署形态 / systemd / 快照灾备 |
| docs/integrations.md | 多 Agent 采集支持矩阵 + Claude Code 接入 + gen / watch / pull 消费面 |
| docs/testing.md | 测试体系 / 容器矩阵 / 测试陷阱 / accept 验收 / eval 评测 |
| docs/frozen-contracts.md | 冻结契约条款全文 |
| `docs/specs/`（四件） | 过程产出记录（历史档案）：主 spec 汇总（2026-11-15）/ 记忆分层与自动批准（2026-11-21）/ M46 交接通道（2026-11-24）/ M47 实体图谱（2026-11-24）——不作现行事实源，现行方案见 docs/ 板块 |
| `.superpowers/sdd/<plan>/progress.md` | SDD 账本（R-XX-N 裁决链全记录，「为什么」的账） |
