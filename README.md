# LingTai 灵台

> 灵台清明，万念有序。

LingTai 是面向个人与团队的 Agent 记忆中枢服务：以可插拔存储后端（**缺省 SQLite** 单机零配置；团队部署可切 PostgreSQL 三件套——事实表 + pgvector 向量 + pg_search BM25，M3 起、M16 起三件套，见「PostgreSQL 团队部署」节）为唯一事实源沉淀记忆与会话底账（transcripts），经 MCP/REST 统一供 Claude Code、Codex、Cursor 等客户端检索与写入；会话只注入 ≤200 行记忆索引，细节由 Agent 按需深读。

## 架构总览

五层结构：**L0 底账层**为可插拔存储后端（M3 起 `StoreBackend` 契约：**缺省 SQLite**（WAL）单机零配置；团队部署可切 **PostgreSQL** 三件套——事实表 + pgvector 向量 + pg_search（ParadeDB）BM25，部署模板见 `config.server.example.toml`），存 memories / memory_versions / transcripts / events / 向量缓存（sqlite 侧 `mem_vec`（sqlite-vec vec0 虚拟表）、PG 侧 `memory_vectors`（pgvector HNSW））与 PG 侧 BM25 索引（pg_search `USING bm25`，migration v9），配快照备份（sqlite `.db` / PG `.dump`）与 Markdown 导出逃生舱（sqlite 专属，R-M3-10）；**L1 服务层**是 `lingtai serve`（REST + MCP streamable-http + Web UI + 备份循环），为唯一写入点，检索 BM25 分路——SQLite 形态本地 tantivy（jieba 中文分词）、PG 形态缺省 pg_search 内置（M16，本地 tantivy 索引目录在该形态不再参与；tantivy 为显式逃生舱），配置 `[llm.embedding]` 后升级为混合检索（BM25 + 向量余弦 + RRF 融合 + 条件精排，M2-9）；**L2 提炼层**（M2 起 `lingtai-dream`）做会话流水→情景的编码与矛盾审计（语义/程序级升级为远期）；**L3 适配层**面向 Claude Code / Codex / Cursor 等，MCP 为主、文件标准兜底（本仓库交付 `lingtai local` 本地网关与 Claude Code 接入物）；**L4 治理层**（后续里程碑）做资产化、所有权与 ACL。索引目录与导出 Markdown 均为可随时重建的视图，损坏即重建。

Workspace 布局（cargo workspace，Rust 1.85 / edition 2024）：

```
lingtai/
├── crates/
│   ├── lingtai-core/   # 纯库：model（类型/状态机）、backend（StoreBackend 契约）、sqlite / pg（双后端实现）、index（tantivy）、export（Markdown 导出）、llm（chat/embedding/reranker 客户端）、vector（Embedder/Reranker 注入与 RRF 融合）、reasons（reason 常量）
│   ├── lingtai-dream/  # L2 离线提炼：encode（transcripts→episodic）+ audit（矛盾审计）
│   ├── lingtai-mcp/    # MCP 工具（mem_search / mem_get / mem_add / mem_capture / mem_source）+ RestBackend / DirectBackend
│   ├── lingtai-serve/  # axum：REST /api + MCP /mcp + Web UI（搜索/审核队列/详情编辑与回滚/统计页）+ 快照备份
│   └── lingtai-cli/    # 二进制 lingtai：serve | local | save | search | get | index | export | gen | embed | watch | config | doctor | eval
├── config.example.toml # serve 配置示例
├── integrations/claude-code/  # Claude Code 接入物（hooks / settings / 记忆规范）
└── data/               # 运行时数据目录（gitignore）
```

运行模式：

| 模式 | 命令 | 部署位置 | 职责 |
|---|---|---|---|
| 服务模式 | `lingtai serve` | 内网服务器 | REST + MCP(http) + Web UI；唯一写入点；快照备份 |
| 本地网关 | `lingtai local` | 每台个人电脑 | stdio MCP（Claude Code 等）+ `/mcp` http 反代（默认 `127.0.0.1:8421`），统一转发 serve |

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
./target/release/lingtai doctor   # 连通性自检（REST + MCP 握手；失败退出码 1）
```

`lingtai export` 可随时把数据目录导出为 Markdown 树（逃生舱，不走 REST，直接读 `--data-dir`）。sqlite 专属（R-M3-10）：数据目录须已有 `lingtai.db`，缺失时**报错退出**（不静默新建空库导出空树）；PG 后端的逃生舱 = pg_dump 快照。

缺省只导**记忆层**（memories 全状态：episodic/semantic/user/feedback + 画像）。`--with-transcripts` 追加导出 **T0 原文**（transcripts 表 → `transcripts/<owner>/<id>.md`，frontmatter 含 owner/machine/project/session_id/agent/at/truncated/chars_total；Letta 式分组件导出）：单行按 `--transcript-max-chars`（缺省 24000 chars，沿 dream 各 pass 的 24k 口径；`0` = 不截断）截断，截断行 frontmatter 标 `truncated: true` + 原始长度，不静默截。本地直读 = 文件系统权限即授权（能读 data-dir 本就能读 sqlite 原文，不引入新暴露面）；owner 含路径分隔符的行跳过并 warn（防越出导出根）。重复导出幂等覆盖（upsert 换新 ULID 后旧行文件残留，与记忆导出同款口径）。

## Claude Code 接入

接入物在 `integrations/claude-code/`：

| 文件 | 用途 |
|---|---|
| `settings.example.json` | MCP server + SessionStart/SessionEnd/PreCompact hooks 配置模板 |
| `hooks/session-start.sh` | 会话启动时注入 `lingtai index` 记忆索引（≤200 行；lingtai 缺失或失败均静默退出 0，绝不阻塞会话） |
| `hooks/session-end.sh` | 会话真正结束时读 stdin JSON 的 `transcript_path` / `session_id`，构造 transcript 载荷 POST `/api/capture` 归档底账 |
| `hooks/precompact.sh` | 上下文压缩（`/compact` 手动与自动压缩）前把记忆索引作为压缩摘要指令注入（≤10000 字符；lingtai 缺失或失败均静默退出 0，绝不阻塞压缩） |
| `CLAUDE-memory.md` | 给 Agent 的记忆使用规范（何时 `mem_search` / `mem_add` / `mem_get`；M32 起含会话启动检索序——先 `type=user`（画像）+ `type=semantic`（知识块）） |

接入步骤：

1. **MCP**：确保 `lingtai` 在 PATH，将 `settings.example.json` 中 `mcpServers.lingtai` 复制进项目 `.claude/settings.json`（或 `~/.claude/settings.json`）；`env.LINGTAI_URL` 指向 serve 地址（示例值 `http://lingtai.internal:8420` 换成你的）。
2. **Hooks**：把 `hooks` 三处命令中的 `/path/to` 替换为本仓库实际路径（即这三个脚本的真实绝对路径）。可选环境变量：`LINGTAI_USER`（session-start / precompact 索引 scope 用，缺省 `default`）、`LINGTAI_URL`（session-start 与 precompact 的 `lingtai index` 及 session-end 的上报地址都用它；缺省时 `lingtai index` 改读 `~/.lingtai/config.toml`，session-end 回落 `http://127.0.0.1:8420`）、`LINGTAI_TOKEN`（M8：serve 开启鉴权时的凭证——session-start / precompact 经 CLI 自动注入，session-end 直连 curl 显式携带；缺省不发送）。
3. **记忆规范**：把 `CLAUDE-memory.md` 内容并入项目 `CLAUDE.md`（或 `~/.claude/CLAUDE.md`），让 Agent 遵守先检索、后回答，以及 semantic 类型需两个独立场景验证的铁则。**会话启动检索序约定（M32，spec §A3-1——纯消费方约定，不改服务端检索行为）**：先 `mem_search type=user`（画像——长期偏好快速进入状态）+ `mem_search type=semantic`（知识块——已验证规则），需要过程细节再全类型检索（episodic 单次场景）。

MCP 工具五件套（参数 JSON key 统一为 `type`，与 CLI `--type`、REST 查询参数 `?type=` 一致）：`mem_search(query, type?, scope?)`（检索）、`mem_get(id)`（按 id 深读）、`mem_add(type, body, title?, scope?, tags?, sources?)`（写入）、`mem_capture(kind, payload?)`（会话流水归档）、`mem_source(id)`（M31：按 id 聚合回溯该记忆 sources 里的指针，M34 起两类——`lt:t:` transcript 指针回溯 T0 原文 + `lt:e:` 簇指针下钻关联记忆条目；**M44 起记忆指针族扩为三前缀**（R-M44-8）：再加 `lt:promote:`（L1 晋升件→个人库原件）与 `lt:generalize:`（L2 泛化件→项目库原件），按 id 回表同径同语义——见「项目晋升（promote）」节）——`{memory: {id, title?, type, scope}, sources: [{kind, pointer, ...}]}`：kind="transcript" 条目 `{kind, pointer, status, content?, truncated, pointer_hash?, note?}`，status ∈ exact（原文逐字节在场）/ changed（哈希不等——回当前最新行 + 指针旧哈希 + note「已非编码时原文」）/ missing（无行 / team scope 等不可回溯 + note 说明，与 404 不同义）；kind="memory" 条目（M34 `lt:e:` 升格簇指针；M44 起记忆指针族三前缀——`lt:e:`/`lt:promote:`/`lt:generalize:` 同形下钻）`{kind, pointer, id, type, title?, status, excerpt}`——status 为原件**行状态**（pending/active/conflict/archived——archived 亦可下钻：M30 升格同轮归档的原件仍可溯源）或 missing（无行 + note 说明），excerpt = body 前 200 字符（UTF-8 边界），**不递归**（Agent 对条目 id 显式 mem_get 全文 / mem_source 再下钻 T0）；两类条目按持有记忆 sources 序混排，非指针 source 不进聚合；未命中记忆回 null。rest 形态（`lingtai local` 网关）走下方 transcripts 端点聚合，direct 形态（serve 直挂 `/mcp`）进程内直调 core 同一解析——两形态同 schema；正文 24k 字符截断与端点同界。**治理注记（M31 终审 I-1）**：direct 形态无身份链、行级门锚 = 记忆 scope owner（多用户部署下超管经 `/mcp` 可按 scope 回溯他人租户 T0 原文；rest 形态同场景被端点 `?owner=` == 请求者门从严 404）——与 M18 mem_capture 直挂面同款 trusted-operator 口径，身份进 MCP 会话递延。`mem_get` 响应 M31 起 additive 附 `sources_readable` 键（存在可下钻指针——`lt:t:` 或记忆指针族（`lt:e:`/`lt:promote:`/`lt:generalize:`）任一在场 → true，M34 起两类、M44 终审起三前缀族；Agent 可感知可回溯性，配 mem_source 消费；旧客户端忽略新键）。

transcript 归档语义（M2 起；M18 租户隔离）：`kind="transcript"` 的 capture（SessionEnd hook 与 `mem_capture` 同一服务端路径）按 `(owner, machine, session_id)` **upsert**——同一会话重传全量只保留最新一行、行 id 换新 ULID；存量重复行由库迁移 v2 自动去重并加唯一索引兜底。**owner = 呈递 token 解析出的用户名**（M18，R-M18-1）：多用户部署 alice/bob 同 `(machine, session_id)` 各归各租户两行共存、互不替换；未鉴权/单 token 恒 `"default"`（单 token 超管映射身份，与 `[dream] default_user` 无关）；请求体任何 `owner` 字段服务端忽略——租户不可客户端声明。存量行由迁移 v10 回填 `owner='default'` 并换代唯一索引 `(owner, machine, session_id)`——default 租户内 v2 去重语义原样成立（零漂移）。M14 起替换带**三态判定**（Unchanged=逐字节相同 / Growth=新内容以旧内容为前缀 / Rewrite=其余，纯字节无启发式）：**Rewrite**（回退/分叉/改写）触发旧 source 记忆**软失效联动**——按「精确旧格式 `lt:t:<machine>:<date>:<old_id>` + 新格式前缀 `lt:t:<machine>:<session_id>:`」双查询命中 status ∈ {pending, active} 者批量置 `conflict`（不删除、版本链留快照可人工回滚；actor=`capture`，reason `transcript rewritten: session re-captured (machine=<m>, session=<s>)`；落一条 `memories.invalidated` 审计事件，memory_ids 截断 100 + 溢出计数）。M18 起失效目标按 owner 归属过滤：**具名 owner 只软失效本人 `personal:<owner>` 库及其项目子树（`personal:<owner>:<project>` 三段，M32 起含 encode 项目打标产物）的命中**（alice 的 rewrite 不动 bob 的记忆）；`"default"` 共享租户保持 M14 全量前缀命中（存量部署 owner 恒 default 的零漂移形态——超管/未鉴权面照旧跨库联动）。已 conflict 跳过（幂等，连续重报不堆版本链）、archived 不动；`[dream] invalidate_on_rewrite = false` 可只判定不联动（缺省 true——缺省行为变化经用户显式批准，spec §12.10）。联动在 capture 运行期生效：REST `POST /api/capture` 与 MCP `mem_capture`（direct 直连 / 经网关转发）同经 core 门面单点，两面行为一致；响应形状不变（REST 恒 204 无体、MCP 工具回 `ok`），联动结果经 `memories.invalidated` 事件与记忆 conflict 状态可观测。Unchanged/Growth 如实判定但无副作用（增长语义交给归并级收敛、同内容全链路 NOOP）。**旧格式精确键的可达性边界**：精确键由"被替换行"构造——首次 M14 起 Rewrite 后行 id 已换，指向更早（已消亡）行 id 的旧格式记忆在经人审恢复为 active 后，后续 Rewrite 不再被联动命中（新格式前缀键无此问题，可反复再失效）；属"精确旧格式 + 不迁移"设计的固有边界，残留条目人工处理。其余 kind 照旧追加 events 表。

**T0 原文回溯（M31，`GET /api/transcripts/:id` 双语义）**：Agent 沿记忆里的 `lt:t:` 指针回读 transcript 原文的 REST 端点（已认证全局门，reader+；`:id` 双语义——前缀判别 `lt:t:`）：

- **ULID 行 id**：直读该行 + 行 owner 门（`row.owner == 请求者` → 200 exact；他人行/无行 → **404 同文案同码**，越权 ≠ 不存在不区分不泄漏）；
- **`lt:t:` 指针串**（URL 编码进路径段，`: → %3A`）：**`?owner=` 必带**（缺/空串 → 400 带指引文案）且必须 == 请求者本人（他人 owner → 404 防探测）；两代指针分径——新格式 `lt:t:<machine>:<session>:<hash16>` 按内容寻址哈希门控（匹配 → 200 exact；不等〔Growth/Rewrite 后〕→ 200 changed + **当前最新行内容** + `pointer_hash`〔指针旧哈希〕，不静默对照）、旧格式 `lt:t:<machine>:<date>:<id>` 末段行 id 回表；两径在场行均再叠**行级 owner 守卫**（旧格式回落回表不做 owner 过滤是 core 解析合同，租户收口在端点层，不过 → 404）；指针解析无行 → **200 + status=missing + 内容键全 null**（端点可达、内容缺席——与 404〔行不存在/无权限〕语义分层，missing 是指针解析结果而非错误）。
- 响应 schema：`{status: exact|changed|missing, id, owner, machine, project, session_id, agent, at, content, truncated, pointer_hash?}`（`pointer_hash` 仅 changed 附带）；`?max_chars=` 钳 [1, 24000] 缺省 24000（按 UTF-8 字符边界截断，`truncated` 如实标记）。transcript 原文**未脱敏**（dream 输入侧才脱敏）——本人租户限制是安全边界，不做 redact。
- 与 `GET /api/l0` 的关系：**原文层 vs 摘要层分立**（R-M31-1）——`/api/l0` 是 LLM 中文摘要（gen 消费、gen_cache 缓存、滚动窗口），`/api/transcripts/:id` 是原文直读（非 LLM 非缓存，指针精确回溯），两者不并族。

PreCompact 输出契约（M7 起，2026-11 实查 code.claude.com/docs/en/hooks § PreCompact）：PreCompact **不支持** `hookSpecificOutput.additionalContext`（该字段官方仅文档化于 SessionStart/UserPromptSubmit/Pre/PostToolUse/Stop 等事件）；受支持的注入通道是 exit 0 且不阻塞时 stdout **纯文本**整体作为压缩摘要（compaction summary）的 instructions（每 hook ≤10000 字符，超出截断）。故 `precompact.sh` 沿 session-start 的纯文本 stdout 形态、不走 JSON——stdout 一旦以 `{` 开头会被按 JSON 输出解析，字段尽数丢弃且不再进入压缩指令，等于注入失效。索引为空时不输出任何内容。

## CLI 参考

二进制名 `lingtai`（`crates/lingtai-cli`）。客户端命令（save/search/get/index/gen/embed/watch/local/doctor）按 `LINGTAI_URL` 环境变量 > `~/.lingtai/config.toml` > 内置默认的优先级定位服务端；鉴权凭证同链（M8）：`LINGTAI_TOKEN` 环境变量 > `[client] auth_token` > 不发送（服务端鉴权关闭时无须配置）。全局选项：`-l/--log-level <error|warn|info|debug|trace>`（缺省 `warn`，日志一律走 stderr）与 `--config <PATH>`（客户端配置文件路径覆盖）。

| 子命令 | 参数 | 说明 |
|---|---|---|
| `lingtai serve` | `--config <PATH>`（可选） | 启动 REST/UI/MCP 服务；**此处 --config 是服务端 TOML**（[server]/[storage]/[backup]/[llm.*]，LLM 段可选、缺省能力关闭），缺省内置默认（bind `0.0.0.0:8420`、`./data`） |
| `lingtai local` | `--config <PATH>`（可选） | 本地网关：stdio MCP server + `/mcp` http 反代；**此处 --config 是网关客户端配置文件**，缺省 `~/.lingtai/config.toml`；mem_add 无 scope 的缺省落点 `personal:<[client] default_user>`（M41，缺省 personal:default） |
| `lingtai save <TEXT>` | `--type <TYPE>`（缺省 episodic）、`--title <TITLE>`、`--scope <SCOPE>`（缺省服务端回填 `personal:default`）、`--tags <TAGS>`（逗号分隔） | 保存一条记忆；成功时最后一行打印新记忆的 ULID id |
| `lingtai search <QUERY>` | `--type <TYPE>`、`--scope <SCOPE>`、`--limit <N>`（缺省 20）、`--csv`、`--json` | 全文检索；默认表格输出（id/类型/状态/标题或摘要，含 id 列可 grep），`--csv`/`--json` 切换格式（同给时 --json 优先） |
| `lingtai get <ID>` | | 按 id 读取单条记忆，打印 JSON；未命中退出码 1 |
| `lingtai index` | `--scope <SCOPE>`（缺省 `personal:default`）、`--max-lines <N>`（缺省 200） | 打印 scope 索引视图（MEMORY.md 列表文本，原文无前后缀） |
| `lingtai export` | `--out <DIR>`（缺省 `./export`）、`--data-dir <DIR>`（缺省 `./data`）、`--with-transcripts`、`--transcript-max-chars <N>`（缺省 24000，`0` 不截断） | 直连数据目录导出 Markdown（不走 REST）；sqlite 专属——缺 `lingtai.db` 报错退出，PG 逃生舱 = pg_dump（R-M3-10）；缺省只导记忆层，`--with-transcripts` 追加 T0 原文（`transcripts/<owner>/<id>.md`） |
| `lingtai gen` | `--target <agents-md\|cursor-rules>`（必填）、`--out <PATH>`、`--scope <SCOPE>`、`--project <SLUG>`（M44，仅 agents-md 生效，缺省 `$PWD` 目录名） | 从 active 记忆生成 Agent 规则文件（走 REST，见下节） |
| `lingtai config` | `init` / `show` / `set <KEY> <VALUE>` | 客户端配置管理（key：`server_url`、`gateway_bind`、`memory_dir`、`shared_cache_dir`、`watch_scope`、`default_user`、`auth_token`，写 `[client]` section；`auth_token` 在 show 输出中脱敏为尾 4 位） |
| `lingtai doctor` | | 连通性检测：GET `/api/index` + POST `/mcp` initialize 握手（均携带已配置 token），表格输出 OK/FAIL + 后端显示一行（`x-lingtai-storage` 头，M4）+ 鉴权探测一行（M8：401 时提示配置 `LINGTAI_TOKEN`/`[client] auth_token` 或 token 被拒）；任一检查失败退出码 1 |
| `lingtai embed` | `--batch <N>`（缺省 32）、`--config <PATH>`（全局） | 向量嵌入回填：REST 调 `POST /api/admin/embed-backfill`（服务端持有 embedder，CLI 保持远程消费方），stdout 一行摘要 |
| `lingtai watch` | `--dir <PATH>`（缺省 `[client] memory_dir`）、`--debounce-ms <N>`（缺省 2000）、`--pull-secs <N>`（缺省 30） | auto memory 目录跨机双向同步（走 REST，见下节） |
| `lingtai pull` | `--out <PATH>`（缺省 `[client] shared_cache_dir`，再缺省 `~/.lingtai/shared-cache`） | 共享记忆 OKF 文件树拉取（离线检索兜底，spec 2026-11-24）：REST 拉全部可见 active 记忆，过滤 `personal:` 前缀后按 scope-first 树落盘（两级 MEMORY.md 索引 + manifest.toml 快照元信息）；`lt:profile:` 画像单键渲染 `profile.md`；原子落盘（临时目录 rename 换入，失败不产生半树）；非空无 manifest 的目录拒绝 |
| `lingtai import` | `<AGENT>`（必填）、`--path <ROOT>`（覆盖默认扫描根）、`--since <RFC3339>`（mtime 过滤）、`--limit <N>`、`--dry-run`（零请求只打印摘要）、`--config <PATH>`（全局） | Agent session 历史导入（多 Agent 采集，走 REST `POST /api/capture`）：切段/脱敏/时间保真由 lingtai-ingest 公共层统一施加，幂等可重放（同键 exact 替换无版本污染）；stdout 一行摘要（会话/段/请求/跳过/脱敏命中/at 范围）。已实现 7 家：`claude-code` / `pi` / `opencode` / `codex` / `gemini-cli` / `cursor` / `trae`；`qoder` / `qwen-office` / `doubao-work` / `workbuddy` / `deepseek-harness` 暂未支持（等待格式样本，非零退出指路） |
| `lingtai eval` | `--suite <NAME>`（缺省 `synth-zh-100`；与 `--dataset-file` 互斥）、`--dataset-file <PATH>`（M19 外部基准数据集 JSON，见「检索质量评测」节）、`--k <LIST>`（逗号分隔，缺省 `5,20`）、`--embedding-url <URL>` + `--embedding-model <M>`（成对可选）、`--json`、`--seed <N>`（缺省 42）、`--adopt <N>`（缺省 0；M17 采纳注入——gold 前 N 条 GET 触访问时间戳，recency A/B 度量用）、`--data-dir <PATH>`（M28 预热库跨臂复用，见「eval 执行效率」段）、`--warmup-secs <N>`（缺省 0；M28 图边集收敛等待上限秒）、`--qa-judge`（M29 LLM-as-judge QA 评测层：检索 top-5 上下文 → chat 生成 → judge 0/1 打分；需数据集 queries 带 answer + env 的 `[llm.chat]` 段，见「QA-judge 评测层」节）；env `LINGTAI_EVAL_EXTRA_TOML`（可选，追加进临时 serve 配置——调优 A/B 用，LLM 臂 `[llm.chat]` 注入同此） | 检索质量评测：自起临时 serve（tempdir + 随机端口 + 结束全清，sqlite 态，不碰真实库），seeded 确定性数据集（词法簇 + 改写簇，跨 scope 播种）或外部基准数据集（LOCOMO/LongMemEval 转换产物），输出 recall@k / MRR 两子集分列表格或 JSON（见「检索质量评测」节） |

`--type` 取值：`episodic | semantic | procedural | feedback | user`。

### `lingtai gen`：Agent 规则文件生成（M2）

把 serve 里 **active** 的 semantic（规则）与 procedural（流程）记忆渲染成 Agent 可直接消费的规则文件。gen 是纯 REST 消费方（`GET /api/memories?type=&status=active&scope=&limit=200`，semantic 与 procedural 各拉一次，limit 固定 200；任一列表命中 200 条上限时 stderr 提示「结果可能截断」），不直连数据目录：

```bash
export LINGTAI_URL=http://127.0.0.1:8420
lingtai gen --target agents-md                 # 写 ./AGENTS.md
lingtai gen --target agents-md --scope team:eng --out docs/AGENTS.md
lingtai gen --target cursor-rules              # 写 ./.cursor/rules/lingtai-<id>.md
```

- `--target agents-md`：单文件，头部 `# LingTai Agent Memories` + 元信息行（scope 或 `all scopes`、条目数），正文分 `## 规则（semantic）` / `## 流程（procedural）` 两节（空节写「（无）」）；每条 `### <标题>` + 正文 + 尾行 `> 来源: <id>`（可回查底账）。**M32（spec §A1-3）semantic 清单按 project 分组**：scope 带第三段的条目落 `## 项目：<project>` 小节（project 按字典序、同 project 归并一小节），无段条目留规则节原位——全部条目无 project 段时输出与 M32 前逐字节一致（零漂移）；project 段进标题行前归一换行/连续空白（防 markdown 标题注入）。
- **项目共享两节（M44，spec Part D-1）**：`--project <slug>` 显式指定项目（缺省取 `$PWD` 目录名 basename），额外拉 `project:<slug>` 库的 active semantic/procedural（`--scope` 之外的第二查询面），非空时在既有节之后追加 `## 项目共享规则：<slug>（semantic）` / `## 项目共享流程：<slug>（procedural）` 两节（slug 进 `## ` 层级行按 M32 同款归一——仅展示，不改拉取键）；**未指定/双空列表时不追加任何字节**（缺省零漂移铁则）；拉取失败降级省段不阻塞（L0 同款）。项目库内容经 dream 晋升级自动充实（见「项目晋升（promote）」节），gen 项目段即晋升产物的 Agent 消费面。
- **L0 段（M13）**：agents-md 头部（元信息行后、规则节前）含 `## 最近会话摘要（L0·未经审核）` 段——服务端 `GET /api/l0` 对 transcripts 最近 N 个会话（`[gen] l0_sessions`，缺省 8）做 LLM 中文摘要（≤ `[gen] l0_lines` 行，缺省 15），**未经人工审核**（与 active 记忆的审核队列不同层——滚动层，标注在标题里如实声明）；**owner 口径**（M18）：窗口按请求者身份——`GET /api/l0` 返回**该 owner** 的最近 N 个会话（owner = token 用户名；未鉴权/单 token 恒 `"default"` = 改前全局行为；他人行不进窗口、不占窗口名额；`--scope` 参数不参与——L0 是底账视图不是记忆库视图，与 `[dream] default_user` 无关）。请求成功且摘要非空才含该段；`[gen] l0 = false`（端点 404）、LLM 失败（503）、网络错 → stderr 一行提示 + **降级省段，不阻塞其余段**；零 transcripts 的空摘要同样无该段（空库输出与 M13 前逐字节一致）。服务端按输入指纹（所选会话行的 `(id, content)` 哈希 + 行数）缓存于 `gen_cache` 表——指纹命中直接回放不触 LLM，同会话重捕获即变指纹重算；`gen_cache` 表若被 DROP，重启自愈补建**空表**（缓存行不恢复——纯缓存，下一请求重算补齐；M10 自愈教义：表是结构，行是数据）。cursor-rules 目标**不含** L0 段。
- `--target cursor-rules`：每条一文件 `<out>/lingtai-<id>.md`（id 为 ULID，文件名安全），frontmatter 仅 `description` 一键（无 paths/triggers），stdout 汇总打印全部生成路径与总数；生成前先清理 `<out>` 内旧的 `lingtai-*.md`（只清本工具命名空间——重生成不留幽灵规则，用户自己的其他文件不动；0 条重生成同样清理且不新建目录）。
- `--scope` 省略时跨全部 scope（该查询参数整个不传）——多用户模式下经 M10 行级可见谓词自动收口为**该 token 可读**的 scope（他人 personal 库不参与生成，语义更安全）；pending/conflict/archived 记忆一律不参与生成。
- 0 条 active 记忆：agents-md 仍写文件（两节均「（无）」）；cursor-rules 打印 0 条、不创建输出目录。
- 无标题的条目以正文前 30 字作展示标题（与 search 表格同口径）。

### `lingtai watch`：auto memory 跨机同步（M2-10）

把本机 auto memory 目录与 serve 双向同步，多台机器共享同一份文件记忆。watch 是纯 REST 消费方（push：`POST /api/memories/upsert-by-source`；pull：`GET /api/memories?status=active&scope=`，`limit=200&offset=` 分页循环到短页拉全量；服务端分页异常（忽略 offset 同页重复，或单 scope 活跃条目病态庞大恒满页）时同页重复或拉满 32 轮即 **warn 留痕并停止翻页**——不重试、不补拉，须人工排查服务端，M4-A4），不直连数据目录：

```bash
# 一次性配置：同步目录指向 Claude Code 的 autoMemoryDirectory 同一目录
lingtai config set memory_dir ~/.claude/memories/<project-dir>
lingtai config set watch_scope personal:hjx     # 可选，缺省 personal:default
lingtai watch                                    # 前台常驻；ctrl-c 优雅退出
lingtai watch --dir /path/to/dir --debounce-ms 2000 --pull-secs 30
```

- **Claude Code 接入**：把 Claude Code 设置的 `autoMemoryDirectory` 与 `[client] memory_dir` 指向**同一目录**（即该目录下的 `memories/` 子树），Claude Code 写的 auto memory 会被 watch 推到 serve，其他机器 `lingtai watch` 拉回本地同目录，Claude Code 即可直接读到。
- **类型映射**（收紧规则）：仅 `<dir>/memories/**.md` 同步为 **episodic** 记忆（source=`lt:file:<相对路径>`、tags=`["auto-memory"]`、title=首个 `# ` 标题行或文件名、body=全文原样、status=active、confidence=0.6）；**其余一律忽略**——含根目录 `MEMORY.md`（列表视图，不属同步语料）与其他未知路径。upsert 更新既有条目时：title 缺省（或空串）**保旧值**（不抹空）；tags 为**整体替换**语义（非合并——请求给什么就是什么，缺省即空数组）。
- **防回环**（内容比对守门）：两侧内容相同 → 双向 no-op（不写盘、不上传）；内容不同 → 时间新者胜（文件 mtime vs 条目 modified_at），输者仅 warn。不做裸 mtime 推拉——pull 落盘会推高文件 mtime，若无内容比对会与下一轮 push 互相"更新"形成死循环。服务器条目 body 即比较基准，无侧车状态文件。
- **服务端终审仲裁**（R-M2-15）：push 落库前服务端以请求 `mtime` 与条目 `modified_at` 做最终仲裁——条目较新且内容不同 → 拒更新（响应 `skipped_stale: true`，watch 据此 warn「服务端较新已保留」：本地文件不动，等服务端内容经下一轮 pull 落盘）；内容相同 → no-op（不 bump `modified_at`、不留版本）。push 前的列表比对只看第一页（200 条），窗口之外的条目会被盲推，由此兜底——旧内容绝不覆盖服务端较新条目（pull 侧已分页拉全量，不受窗口截断影响）。
- **守护行为**：启动先做一次全量对齐（**先 pull 后 push**——pull 自带时间仲裁，离线机器的旧文件不会在仲裁前盲推覆盖服务端较新内容；本地较新的内容随后由 push 扫描推上去，与 watcher 注册无缝衔接）；此后文件变更经 notify 防抖（`--debounce-ms`）触发 push，每 `--pull-secs` 秒 pull 一轮服务端更新。单次 push/pull 失败仅 warn，下一轮重试。
- **删除不传播**：本地删文件不会删服务端条目（记忆"只翻转不删除"的既有语义；不再需要的条目走审核端点置 archived）。同理，条目被审核置 archived 后，对应文件的后续编辑不会自动生效（upsert 保持条目 archived 状态、pull 只拉 active——保持人工归档决定，需要恢复走审核端点/回滚）。
- **写入门禁交互（M12）**：服务端配 `[governance] require_approval` 命中 `watch_scope` 时，watch push 的新条目落 `pending` 待审（响应 `status` 键如实反映）——此时 pull 拉不到该条（pull 只拉 active），文件侧与服务端暂时不一致属预期，`/review` 批准后下一轮 pull 落盘对齐。

### `lingtai pull`：共享记忆 OKF 本地缓存（离线兜底）

服务端在线时预热的**共享记忆本地文件副本**——`lingtai serve` 不可用时 Agent 以纯文件方式（Read/Grep）检索兜底（spec `2026-11-24-lingtai-offline-shared-cache-design.md`）。纯 REST 消费方，不直连数据目录：

- **拉取面**：`GET /api/memories?status=active` 无 scope 全量（M10 行级可见谓词收口）→ 客户端过滤 `personal:` 前缀（含显式 ACL 分享面）→ 全五类 + `lt:profile:` 画像，active-only。
- **树组织（scope-first）**：scope 段直映目录（`team:eng:proj` → `team/eng/proj/`），单条文件 `<type>/<ULID>.md`（frontmatter：id/type/scope/status/title/tags/modified_at + 尾行 `> 来源: <id>` 可回查），画像单键 `profile.md`；每 scope 一份 `MEMORY.md` 子索引（按 type 分节）+ 根 `MEMORY.md` 总索引 + `manifest.toml`（generated_at/server_url/identity/计数——副本新鲜度的唯一事实）。scope 段非法或命中保留字（五 type 名 + 三个文件名）跳过并 warn。
- **原子与幂等**：内存组装整树 → 同父临时目录 → rename 换入；重跑即重建（服务端消失的条目本地文件随之消失——快照视图语义，区别于 watch 的"删除不传播"）；非空无 manifest 的目录报错拒绝（防误删用户文件）。
- **watch 叠加（可选）**：`lingtai config set shared_cache_dir <DIR>` 显式配置后，`lingtai watch` 启动对齐后与每 `--pull-secs` 周期顺带刷该目录（纯单向，push 面不变）；未配置 = 零漂移。
- **离线语义（只读兜底）**：检索走文件树；写操作 fail-fast（无本地暂存队列——离线写回传需第二套冲突仲裁，不做）；personal 面 auto memory 本就经 watch 双向同步覆盖。

### 多 Agent session 采集（`lingtai import` + `[ingest]`）

多 Agent 会话原始数据采集分两条路，**同键幂等收敛**（去重键 `(owner, machine, session_id)` upsert，内容一致判 exact 替换无版本污染，重复导入/多路并发都安全）：

1. **首次历史导入**：`lingtai import <agent>`（CLI 走 REST `POST /api/capture`，与 session-end hook 同端点）：

```bash
lingtai import pi --dry-run          # 先看摘要：会话/段/跳过/脱敏命中/at 范围（零请求）
lingtai import pi                    # 真跑；幂等可重放
lingtai import claude-code --limit 5 --since 2026-11-01T00:00:00Z
lingtai import opencode --path /path/to/other/machine/data   # 导别机数据
```

2. **持续增量采集**：serve 内置 `ingest_sched` 调度器（配置节 `[ingest]`），定时扫描各 Agent 存储目录，会话文件**静默后**（mtime 距今 > `quiet_secs` 且 (mtime,size) 与水位不同）自动入库；与 Claude Code session-end hook 并行不冲突（hook 抓即时，调度抓漏网与其余 Agent）。水位复用 `dream_state` kv（键前缀 `ingest:`），稳态安静（全零轮不落事件），有动作轮落 `events` 表 `kind="ingest.scan"`：

```toml
[ingest]
agents = ["claude-code", "pi", "opencode"]   # 空 = 不启动调度（缺省）
interval_secs = 300                            # 扫描间隔（缺省）
quiet_secs = 120                               # 会话静默判定（缺省）
```

**支持矩阵**（12 家；spec `docs/superpowers/specs/2026-11-23-multi-agent-ingest-design.md` §5.4）：

| Agent | 默认扫描根（macOS） | 形态 | 状态 |
|---|---|---|---|
| claude-code | `~/.claude/projects/**/*.jsonl` | JSONL 事件流 | ✅ 实测 |
| pi | `~/.pi/agent/sessions/<cwd>/*.jsonl` | JSONL 事件流 v3 | ✅ 实测 |
| opencode | `~/.local/share/opencode/opencode.db` | SQLite 三表（只读） | ✅ 实测 |
| codex | `~/.codex/sessions/**/rollout-*.jsonl` | JSONL rollout | fixture（待实机） |
| gemini-cli | `~/.gemini/tmp/<hash>/`（最大 json） | JSON history | fixture（待实机） |
| cursor / trae | `~/Library/Application Support/{Cursor,Trae}/User/workspaceStorage/<hash>/state.vscdb` | SQLite ItemTable 宽键扫描 | fixture（待实机） |
| workbuddy | `~/.workbuddy/projects/**/*.jsonl` + `~/.codebuddy/projects/**/*.jsonl`（双根，引擎兼容两套 config 目录名） | JSONL（Claude Code 同构假设：目录布局实证同构；行结构按引擎对标假设，待真样本校正） | 落地（待实测） |
| deepseek-harness | `~/.dsh/sessions/<折叠路径>/<session-id>/session.v4.jsonl.zstd` | **zstd 多 frame 追加流** JSONL 事件（`user/message` 按 `source.kind=="user"` 滤框架注入、`assistant/message` 正文在 `data.message.content` 取 text 剥 reasoning；epoch 毫秒转 RFC3339） | ✅ 实测（真样本逆向：2 会话 4 消息） |
| qoder | `~/.qoder-cn/projects/**/*.jsonl` + `~/.qoder/projects/**/*.jsonl`（国内/国际双版；`QODERCN_CONFIG_DIR`/`QODER_CONFIG_DIR` 环境变量可覆盖配置目录） | JSONL（官方文档实证发现层；行结构按 Claude Code 同构假设，待真样本校正；`<sid>/state.json` 状态目录天然跳过） | 落地（待实测） |
| qwen-office / doubao-work | — | 未知 | 等待格式样本（报错指路） |

**公共规则**（lingtai-ingest `extract.rs`，自 M35 convert_devlog 提升）：30min 时间窗 / 20 条消息切段；`session_id = <key>-w<NNN>`；`at` = 窗首消息原 timestamp（时间保真，绝不用墙钟；IDE 库无逐消息时间时 mtime 兜底）；`[U]/[A]` 角色前缀拼接；24k chars 截断；内置凭据脱敏正则组**必过滤无开关**（命中计数进摘要）；`machine` 统一 `hostname -s`。SQLite 源一律只读打开；坏文件逐因计数跳过不静默。

## 配置参考

**serve 配置**（`lingtai serve --config`；全部键可缺省，见 `config.example.toml`）：

```toml
[server]
bind = "0.0.0.0:8420"     # 监听地址
# auth_token = "<长随机串>" # Token 鉴权（M8）：缺省不写 = 关闭（现状兼容）；
#                           # 写入非空值 = 开启（bootstrap 超管通道，见"安全：Token 鉴权"节）
#                           # ——多用户账号已迁库（M15），不再有 [auth] 配置段：
#                           # 由超管经 POST /api/users 创建（见安全节的用户管理小节）

[storage]
backend = "sqlite"        # 存储后端（M3-4）：sqlite（缺省）| postgres（团队部署）
data_dir = "./data"       # sqlite 库/tantivy 索引/快照目录（postgres 时承载快照；
                          # tantivy 逃生舱时仍承载索引缓存——见「PostgreSQL 团队部署」节）

# [ingest]                                      # 增量采集调度（多 Agent 采集节）；整段缺省 = agents 空 = 不调度
# agents = ["claude-code", "pi", "opencode"]    # 启用的 Agent（registry 按名解析）
# interval_secs = 300                           # 扫描间隔（秒，缺省 300）
# quiet_secs = 120                              # 会话静默判定（秒，缺省 120；mtime 距今不足不采）

# [storage.postgres]                          # 仅 backend = "postgres" 时消费
# dsn = "postgresql://user:pass@host:5432/lingtai"  # 必填：缺失或连不上启动即报错，不回退 sqlite
# max_pool = 8                                # 可选：连接池上限（缺省 8；M20 起单写者守卫
#                                             # 连接恒占 1 条，业务可用 = max_pool − 1，钳 ≥2）
# bm25_backend = "pg_search"                  # 可选（M16）：BM25 通道——"pg_search"（缺省，
#                                             # BM25 内置 PG：connect 预建扩展 + bm25 索引，
#                                             # 需 pg_search ≥ 0.25 + shared_preload_libraries）|
#                                             # "tantivy"（逃生舱：无法安装 pg_search 的环境
#                                             # 沿用本地 tantivy，行为 = M16 前现状）；未知值
#                                             # 启动报错。详见「PostgreSQL 团队部署」节
# graph_backend = "relational"                # 可选（M23，M24 起为回落键）：图谱查询面
#                                             # （/api/graph 与 /graph）的图引擎——
#                                             # "relational"（缺省：既有递归 CTE，零漂移）|
#                                             # "age"（Apache AGE openCypher 镜像，PG 专用：
#                                             # 需 DBA 先 CREATE EXTENSION age，扩展缺席启动
#                                             # 明确报错不静默回落）| "neo4j"（M24：Neo4j
#                                             # Cypher 镜像，任意存储可用，连接参数在
#                                             # [storage.graph.neo4j]）；未知值启动报错。
#                                             # M24 权威键 = [storage.graph] graph_backend
#                                             #（未设回落本键，SQLite 部署经权威键可选
#                                             # neo4j），详见「图谱查询面」节
# guard_probe_secs = 30                       # 可选（M25）：守卫连接 split-brain 探活
#                                             # 周期秒——serve 周期经守卫连接自身自检
#                                             # advisory lock 持有（既探活又验证锁在）：
#                                             # 失联/失锁 → error! + 立即退出 exit(1)
#                                             # fail-closed（宁可停服不可双写）。缺省 30 =
#                                             # 缺省开启（M25 语义修订：成功静默零日志，
#                                             # 可观察面不变，仅 PG 侧每周期一条轻查询）；
#                                             # 0 = 关闭逃生舱（回 M20 行为）。见部署节
# [storage.graph]                             # 可选（M24）：图谱面权威段（全注释示例）
# graph_backend = "neo4j"                     # 取值域同上；与存储后端正交——sqlite 库 +
#                                             # Neo4j 图合法（解耦首例），sqlite + age 启动
#                                             # 拒绝（AGE 依赖同库 PG 同事务前提）
# [storage.graph.neo4j]                       # graph_backend = "neo4j" 时三键必填，缺任一
#                                             # 启动指名报错；连不上明确报错不静默回落
# uri = "neo4j://127.0.0.1:7687"              # bolt 端口缺省 7687（uri userinfo 凭据不解析
#                                             # ——认证走 user/password 两键）
# user = "neo4j"
# password = "<长随机串>"

[backup]
strategy = "snapshot"     # M1 仅支持 snapshot
interval_secs = 300       # 快照间隔
keep = 24                 # 保留份数

# LLM 能力（M2，整段可选；降级铁则：缺省=能力关闭，不报错——
# 无 [llm.chat] 时 dream 跳过，无 [llm.embedding] 时向量召回关闭，
# 无 [llm.reranker] 时不精排）
[llm.chat]
base_url = "http://127.0.0.1:11434/v1"   # OpenAI 兼容根（含 /v1 前缀）
model = "qwen2.5:14b"
api_key = "sk-..."                        # 可选；无鉴权服务可省略
# enable_thinking = false                 # 可选（M28）：思考模式开关透传——Some 时
                                          # 请求体追加 chat_template_kwargs.enable_
                                          # thinking（omlx Qwen3 系思考模型关思考提速，
                                          # 实测 10×+）；缺省不发送该键零漂移。详见
                                          # 「检索质量评测」节 eval 执行效率段

[llm.embedding]
base_url = "http://127.0.0.1:11434/v1"
model = "bge-m3"
dims = 1024                               # 可选（R-M3-6，M3-4）：向量维度，缺省
                                          # 1024（bge-m3 口径）——须与模型输出一致

[llm.reranker]                            # 可选精排（M2-9；M26 起双形态）
base_url = "http://127.0.0.1:8080"        # rerank 服务根：POST {base}/rerank。TEI 形状
                                          # 服务根无 /v1（如 :8080）；cohere 形态根含
                                          # /v1 前缀、与 embeddings 同口径（如 omlx
                                          # http://127.0.0.1:8002/v1）
api_key = "sk-..."                        # 可选
format = "tei"                            # 请求/响应形态（M26）：缺省 "tei" = 现状逐
                                          # 字节零漂移（未配键的既有部署零影响）——body
                                          # {query, texts} → [{index, score}]；
                                          # "cohere" = 主流 /v1/rerank 端点（omlx 实测）
                                          # ——body {model?, query, documents} →
                                          # {results:[{index, relevance_score}]}（杂项
                                          # 字段忽略）；未知值启动明确报错（不自动探测）
# model = "bge-reranker-v2-m3"            # 可选，仅 cohere 形态：请求透传 model 字段，
                                          # 未配则省略该字段（端点要求 model 的部署——
                                          # 如 omlx 无 model 即 422——须显式配置）

[dream]
schedule_secs = 3600      # dream 调度间隔（秒）；0 = 关闭调度（M35 终审
                           # F-1：不 spawn 调度循环，启动单次 info——评测
                           # 冻结库用此值）
default_user = "default"  # owner=="default"（未鉴权/单 token 部署的恒定
                           # owner）的 dream 落库映射用户（M18 scope_of_owner）：
                           # encode 落点 / audit 指针反解 / profile 聚合库三处
                           # 同源映射 personal:<default_user>——改前行为保持
                           # （配置过非 "default" 值的存量部署落点零漂移）；
                           # 具名 owner 恒落 personal:<owner> 不受此键影响，
                           # 水位键恒按原始 owner 命名空间（缺省 "default"）
audit_sample = 20         # 纠错级每轮随机抽查条数（0 = 关闭纠错级）
audit_on_write = true     # M43：on-write 横向对账——encode 每条新记忆入库后
                           # 对照同 scope 既有记忆找矛盾（纯向量 knn 近邻 top-5
                           # + 余弦智能门 0.35〔与 [dream.link] sim_floor 同域，
                           # M21 校准〕+ LLM 裁决五值 verdict）：supersede_old
                           # = 旧条归档（reason 落款 superseded by <新条id>，
                           # M30 §B1 自动批准，软删可回滚）+ memories.approved
                           # pipeline=audit_on_write 事件；new_suspect = 新条
                           # conflict 进 /review 人工裁决（不拒新）；其余
                           # verdict 不动作。失败计数跳过不阻断 encode 主路
                           # （轮日志 on_write_* 观测）；false = 钩子整体短路
                           # （encode 行为零漂移——关态事件 payload 仍带四个
                           # on_write_*: 0 additive 计数键）；缺省 true（有意
                           # 行为变更——矛盾发现从 audit 采样运气改为写入即查）
upgrade_scan = 2000       # 升级级每轮扫描的最近 active episodic 窗口（0 = 关闭升级级）
merge_scan = 1000         # 归并级每轮扫描的最近 active 记忆窗口（0 = 关闭归并级）
decay_soft_days = 90      # 衰减级软降阈值（天，M7）：unaccessed 超此天数 →
                           # confidence ×0.9（地板 0.1；user/feedback 永不衰减；0 = 关软级）
decay_hard_days = 180     # 衰减级硬提议阈值（天，M7）：unaccessed 超此天数且
                           # confidence <0.2 → conflict 提议人工裁决（两参全 0 = 整级关闭）
redact = true             # M11：LLM 五级管道敏感信息双重过滤（输入侧 + 产出
                           # body；命中计报告 redacted；false = 直通；缺省 true）
profile = true            # M12：画像级开关（归并后同轮归纳 personal:<default_user>
                           # 画像 → lt:profile:<user> pending upsert；false = 跳过；
                           # 缺省 true）
promote = true            # M44：晋升级总开关（dream 第八位，link 之后同轮——
                           # L1 personal→project 晋升 + L2 project→team 泛化）；
                           # false = 整体短路零漂移；缺省 true——无 project ACL
                           # 行的部署晋升级全程零动作（资格门 + R-M44-9 结构性
                           # 零资格短路保证——无 project ≥Writer 行且映射空 →
                           # 扫描前全零轮返回，零事件零日志；见
                           # 「项目晋升（promote）」节）
promote_scan = 500        # M44：晋升级每轮候选上限（无水位、取最近 active 记忆
                           # 窗口；0 = 关闭晋升级；缺省 500）
promote_confidence_floor = 0.7   # M44：L1 低置信人审阈值——LLM 判 worth 而
                           # confidence < 此值 → project 库 pending 人审（≥ 此值
                           # 直接 active）；缺省 0.7；消费时钳 [0,1]，NaN 启动报错
generalize_confidence_floor = 0.8 # M44：L2 泛化低置信人审阈值（缺省 0.8——比
                           # L1 严，team 广播面更宽误泛化代价更高）；钳 [0,1]，
                           # NaN 启动报错
promote_dedup_sim = 0.6   # M44：目标库前置查重相似度下限（L1/L2 共用）——
                           # 目标库 knn top-1 余弦 ≥ 此值 → deduped 跳过；缺省
                           # 0.6；钳 [0,1]，NaN 启动报错

[dream.link]              # M21：链接级（dream 第七位，decay 之后同轮）——
                           # memory↔memory 边生产，见「记忆图谱（M21）」节
top_n = 8                 # 每条新记忆取的 knn 候选邻居数（0 = 关闭该级；
                           # 无 [llm.embedding] 时整个链接级 skip）
sim_floor = 0.35          # 候选余弦下限（近邻低于此分不成候选）

[search]                  # 检索参数（M5-T1 加权 + M12 rrf_k；整段可省）
recency_weight = 0.1      # recency 加权强度 w_r（0 = 关 recency 因子）。M12 校准
                           # 落定缺省 0.1——eval 全局最优 0/0 与冻结 accept-m5 §1
                           # （验收缺省加权在位）冲突，冻结兼容域内取最优；
                           # w_c 是实测有害因子故缺省 0（实测表见「检索质量
                           # 评测」节），需要时显式给键即开
confidence_weight = 0.0   # confidence 加权强度 w_c（0 = 关 confidence 因子）
recency_tau_days = 30     # recency 时间常数 τ，天（0 = 关 recency 因子；单独开
                           # recency_weight 即得可用 τ，无需同时配）
rrf_k = 60                # RRF 融合常数 k（M12 新键；缺省 60 = 业界常用。
                           # 两路按 1/(k+rank) 求和；k 越大位次差越平缓——与
                           # 非零加权组合时杠杆放大，k=600+0.2/0.2 实测 R@5
                           # 塌到 0.412。0 钳 1；改值用 eval 同 seed A/B）
graph_weight = 0.0        # 检索图路开关（M21）：> 0 即开（**值仅开关语义
                           # ——0.01 与 100.0 行为相同**，值不进融合公式）；
                           # 缺省 0 = 图路关闭，检索路径逐字节不变。见
                           # 「记忆图谱（M21）」节
edge_weight_floor = 0.0   # 图路边 weight 门槛（M22）：值域 [0,1]，缺省 0 =
                           # 不过滤（图路现状零漂移）；> 0 时 weight < floor
                           # 的边不贡献邻居（**纯门不缩放**）；**> 1 等价图路
                           # 全关**（合法配置非报错）。与 graph_weight 两门
                           # 串联：graph_weight 开图路、本键筛边。见
                           # 「记忆图谱（M21）」节
query_rewrite = false     # M17：BM25 路查询改写（双重闸——还需 [llm.chat]
                           # 在场，缺任一即关不报错；缺省 false = 零漂移）。
                           # 开后 BM25 路查询先经 LLM 关键词化，向量路保持
                           # 原查询；失败回落原查询；explain=1 顶层附
                           # rewritten_query。见「混合检索与向量召回」节

# [governance]             # 写入门禁（M12，整段可选；缺省空列表 = 现状直通）
# require_approval = ["team:*"]  # 命中列表的**新写入**落 pending 进人工审核
                           # （前缀语义与检索 scope 尾星一致：team:* 命中
                           # team:eng；无尾星按精确等值）。功能落点 = watch push
                           # （upsert-by-source 新 source，现状唯一直落 active
                           # 的写入面）；REST save / MCP mem_add 恒 pending
                           # （M1 审核队列语义，早于本门禁）；PATCH 与 upsert
                           # 的 update 分支是编辑既有，不设门；超管同受门。
                           # 详见「安全」节的写入门禁小节

# 生成物配置（M13，整段可选——L0 会话摘要层；缺省 = l0 开 / 8 会话 /
# 15 行）。GET /api/l0 对该 owner（请求者身份）最近 N 个会话做 LLM 中文
# 摘要供 `lingtai gen`（agents-md）头部段消费——未经审核的滚动层，
# owner 口径（M18：按请求者身份过滤，未鉴权/单 token 恒 "default" 租户
# = 改前全局口径）；结果按输入指纹缓存（gen_cache 表，命中不触 LLM，
# cache_key 按 owner 命名空间 `l0:o=<owner>:s=N:l=L`）。
# 依赖 [llm.chat]：未配置时有 transcripts 即 503（gen 降级省段）。
# [gen]
# l0 = true                 # 端点开关（false = GET /api/l0 404——配置性
#                           # 关停 = 能力不存在；gen 侧降级省段不阻塞）
# l0_sessions = 8           # 输入窗口：最近会话数 N（不足 N 返回现有全部）
# l0_lines = 15             # 产出行数上限（system prompt 约束 + 服务端钳制）
```

**快照与停机（运维口径）**：快照两步原子写（M6-B2）——先落 `<正式名>.tmp` 再 rename，强退/断电至多留下 `.tmp` 残留（启动时自动清扫；恢复与轮转只认正式名 `lingtai-*.{db,dump}`）。serve 优雅退出：首个 SIGINT/SIGTERM 停止接入新请求、在途请求排空（10s 超时强退，退出码 0）；**排空期内第二个信号 → warn 一句并立即退出**（M6-B3，退出码 0——等不及排空时再敲一次即可）。

**客户端配置**（`~/.lingtai/config.toml`，`lingtai config` 命令管理；文件不存在则全默认；`env LINGTAI_URL` 可覆盖 `server_url`、`env LINGTAI_TOKEN` 可覆盖 `auth_token`）：

```toml
[client]
server_url = "http://127.0.0.1:8420"   # 服务端地址；env LINGTAI_URL 可覆盖
gateway_bind = "127.0.0.1:8421"        # `lingtai local` 的 http 反代监听地址
memory_dir = ""                        # `lingtai watch` 的同步根目录（空 = 未启用；与 Claude Code autoMemoryDirectory 同目录）
watch_scope = "personal:default"       # `lingtai watch` 同步的 scope
# default_user = "default"             # M41：`lingtai local` 网关 mem_add 无 scope 的缺省落点用户段
                                       # （落 personal:<default_user>——与上游 serve [dream] default_user
                                       # 的 encode 落点对齐；上游配过非 "default" 值时此处同值声明，
                                       # 缺省 "default" = personal:default 现状不变）
# auth_token = "<serve 的 auth_token>" # 鉴权凭证（M8）：env LINGTAI_TOKEN 优先；空/缺省 = 不发送
                                       # （服务端鉴权关闭时无须配置；config show 展示为尾 4 位脱敏）
```

## dream 离线固化（M2/M5/M7/M12/M30）

`lingtai serve` 内置 dream 调度器（`[dream]` 配置，整段可缺省；未配置 `[llm.chat]` 时 LLM 五级启动单次 warn 后跳过、绝不刷屏——**衰减级纯规则无 LLM 依赖，无 chat 也照常运行；链接级（M21）降级纯规则边照跑**——候选来自 knn 规则，LLM 只精化 weight/reason，需 `[llm.embedding]` 在场，见「记忆图谱」节；**晋升级（M44）无 chat 时 pass 内部自 skip**（`skipped_reason = "no chat"`，零写入零报错，单次 warn），每 `schedule_secs` 秒一轮，八级同轮先后执行：

**自动批准政策（M30，spec `2026-11-21-memory-tier-alignment-and-autoapproval` Part B）**：四条 LLM 提炼管道产出**零人工直接生效**——人工质控收窄至 DELETE 类（decay 硬提议）与 unverifiable 兜底，安全网从「事前人审」换位为「版本链可回滚 + 事件可回放」：

| 管道 | M30 前 | M30 政策后 |
|---|---|---|
| encode | pending 人审 | **自动批准生效**（产出直接 active，confidence 沿 LLM 产出不做门——confidence 是遥测字段非批准门，R-M30-6） |
| upgrade | 「升级永不自动生效」 | **自动批准 + 同轮对账归档原件**（提议直接 active + `upgraded to <id>` 落款归档） |
| merge | candidate 进 `/review` 人工终审 | **LLM 判等价即执行**：早入者版本链快照后 archived（`merge: superseded by <晚者id>`），晚入者保持 active——软删（archived + 可回滚）不算 DELETE 类，归自动执行 |
| profile | 恒 pending（R-M12-3） | **自动批准**（归纳直接 active；update 分支非新批准） |
| audit | contradictory → conflict 人工终审 | **三分支仲裁**（见下「纠错级」）：新代旧 / 作废 / coexist 不动 / unverifiable 兜底进 `/review` |

- **`memories.approved` 审计事件**：encode/upgrade/profile/audit 四管道产新条自动批准时逐条照落（actor=`dream`，payload 带 `memory_id` / `pipeline` / `reason`（`auto:` 前缀）——additive 区分人工批准；人工经 REST/UI 的裁决不落本事件，R-M30-10；merge 自动归档不产新批准、不落本事件）。`/review` 页「自动批准（dream）」段回放最近 20 条（行链 `/memories/{id}`）。
- **`/review` 队列新语义（R-M30-5）**：队列 = decay 硬提议 + unverifiable 兜底 + 存量未裁行；四管道产出不再进队列。
- **回滚操作指引（rollback 是 archived 复活的唯一正门）**：自动批准/自动归档的任何条目可回滚——详情页「版本历史」回滚到动作落款（`upgraded to` / `merge: superseded by` / `audit: superseded by` / `audit: contradicted`）之前的版本，或 REST `POST /api/memories/{id}/rollback/{version_no}`；REST 状态机拒绝 archived 直接翻 active（`set_status` 守卫），复活一律走 rollback（追加快照、不截断版本链——merge 的翻案防重判锚恒在）。升级 semantic 仍 active 时先把它移出 active（驳回/标矛盾）再回滚原件，否则下一轮对账按幂等语义再次归档。

1. **编码级**（`encode_pass`）：**逐 owner 扫描**（M18）——owners 集 = transcripts `DISTINCT owner`（字典序确定性，空串 owner 行防御剔除），各 owner 以本人水位 `dream_state` `enc:o:<owner>` 扫未处理的 transcripts（`unprocessed_transcripts` 全局扫描后按 owner 过滤，只处理本人行），逐条（content 截断 24k chars）交 LLM 提炼为 episodic 记忆（**M30 起直接 active**（自动批准）；scope 经 `scope_of_owner` 映射：owner=="default" → `personal:<default_user>`（**改前落点保持**，R-M18-2）；具名 owner → `personal:<owner>`——修掉"所有人的 transcripts 都编码进默认用户库"的串库；**M32 起产侧项目打标**（spec §A1-2）：encode prompt 增可选 `project` 字段指引（从 transcript 判断当前项目名，slug 形态短标识符；判断不出省略字段，不虚构），LLM 产出合法 project（trim 非空、不含冒号、≤64 chars——非法按空防呆不报错）时条目落**三段子 scope** `personal:<owner>:<project>`，无/非法 project → 两段 base 零漂移；**M44 目录名 fallback（R-M44-E2）**：LLM 判断不出项目时先退 transcript 行 `project` 列（hooks 上报的目录名 `basename $PWD`，parse 层消费——目录名不进 prompt、不改 LLM 契约），列值合法 slug 时仍落三段子 scope（项目缺省链第三档：元素级 → 顶层包裹 → 目录名 → base），空/非法列 → base 两段与 pre-M44 逐字节一致；判重命中面同步扩为 base 精确 ∪ `base:` 前缀子树，见「scope 三段约定」节），按 sources 中的 transcript 指针幂等判重（裁定 R-M2-3；M14 起判重**内容寻址化**——source 为 `lt:t:<machine>:<session_id>:<hash16>`（content 的 FNV-1a 64 十六进制），另以 dream_state `enc:o:<owner>:t:<machine>:<session_id>` 记该 owner 该会话最近已编码哈希：同会话重捕获同内容（Unchanged）换行 id 后仍整条 NOOP 不再全量重编码，Growth 后哈希变照常重编码、与旧条目并存由归并级收敛；M14 前旧格式 `lt:t:<machine>:<date>:<id>` 存量 source 不迁移不受扰（纠错级照旧按末段行 id 回表），纠错级对新格式指针走**哈希门控精确对照**（见纠错级条目），升级级跨场景判定对新格式直取指针中的 session 段）。**水位命名空间与迁移**（M18）：旧全局键 `encode_watermark` / `enc:t:<m>:<s>` 仅对 owner=="default" 迁移读取——新键缺而旧键在 → 沿用旧值并写新键（旧键留痕不动），具名 owner 无水位从头扫。**水位推进铁则**：本人水位只推进本人已处理的最大行 id（混窗内他人行不推高）；本窗**零本人行**时游标推进到窗尾（防饥饿裁剪，R-M18-9——字面铁则在多 owner 稳态会永久饥饿低频 owner，窗内无本人行故不跳过任何本人行，不变式「水位 X ⟹ 无未处理本人行 id ≤ X」严格保持；纯游标推进不落事件不计报告）。单条 LLM/解析失败计数跳过且水位推进（坏条不重试；哈希水位只在编码成功（含空产出）时推进——parse_fail 不记，重捕获同内容可再试一次）；ChatClient 不可达整轮失败、水位不动、下轮重试同一批。逐 owner 各落一条 `dream.encode` 事件（payload 增 additive `owner` 键），调度层消费聚合报告（各 owner 计数之和，口径零漂移）。
2. **纠错级**（`audit_pass`，编码后同轮）：随机抽 `audit_sample` 条 active episodic 记忆（`ORDER BY RANDOM()`，无水位、每轮独立抽查），从 sources 的首个 `lt:t:` 指针取 transcript 原文（截断 24k chars）交 LLM 裁决（M30 起四值 verdict：`consistent|contradictory|coexist|unverifiable`，contradictory 可附 `correction`——从流水原文提取的正确事实表述）——**两代指针分径（M14 起）**：旧格式 `lt:t:<machine>:<date>:<id>` 照旧按末段行 id 回表（行 id 全局唯一，记忆显式引用的行，无需 owner）；新格式 `lt:t:<machine>:<session_id>:<hash16>` 走**哈希门控精确对照**——**owner 从记忆 scope `personal:<owner>` 反解**（M18，R-M18-5：反解与 encode 落库映射同源互逆——scope 用户段 == `default_user` → owner "default"，否则自映射），取**该 owner** 该会话最新行（`latest_transcript_for(owner, …)`——他人库记忆指向本人会话时该 owner 名下查无行，跨租户隔离天然成立），行内容的 FNV-1a 64 == hash16（编码时原文逐字节在场）才对照，不等（Growth/Rewrite 后行内容已非编码时原文）或查无行 → 计 `skipped_no_transcript` 优雅跳过（拿改写后的行硬对照会产伪矛盾，跳过是诚实行为；新格式编码产物的纠错覆盖由此恢复——同哈希可对照、变了就跳过）；非 personal scope（team 等）的新格式指针无从归属 owner → 计 `skipped_non_personal` 独立明细跳过（M18 新增 additive 键——多租户下「无从归属」与「悬空指针」是不同观察面，不串 owner）。**M30 三分支仲裁**（spec §B2，推翻 M2「contradictory → conflict 人工终审」）：① `contradictory` + correction → **新代旧**（UPDATE 语义）——correction 落新条 active（type/scope/tags/sources/confidence 沿旧条，照落 `memories.approved` 事件 pipeline=audit），旧条归档（reason `audit: superseded by <新条id>`，版本链快照可回滚）；② `contradictory` 无 correction → audit 自身无新内容不产新条，只作废旧条（reason `audit: contradicted, no successor`）；③ `coexist`（两者皆真：视角/时间尺度不同）→ 双 active 不动作；④ `unverifiable` → 证据链断裂不硬裁，置 `conflict` 兜底进 `/review`（reason `audit: unverifiable, needs human review`——安全阀保持人工可见；conflict 状态保留给本分支与 decay 硬提议）；⑤ `consistent` 不动。四值均计 `checked`；①②计 `superseded`、③计 `coexist`、④计 `unverifiable`（M30 起报告/事件字段由单一 `conflicts` 拆三）。单条失败计数跳过，ChatClient 不可达整轮失败（无状态，下轮重新独立抽样）。
3. **升级级**（`upgrade_pass`，M5，纠错后同轮）：每轮开头先做**对账归档**（M30 起承担双份：既清存量 `lt:e:` 指针的原件，也同轮归档本轮自动批准提议的簇原件——复用全量重入，行为等价 + 并发容忍）——扫 active 且 sources 含 `lt:e:` 指针的 semantic，指针原件仍 active 且 `type==episodic`（M6 起守卫：`lt:e:` 误指或类型被改的非 episodic 目标 warn 跳过不归档）则归档（`set_status(Archived)`，actor=`dream`，reason `upgraded to <semantic_id>`，版本链快照可回滚；幂等）。随后取最近 `upgrade_scan` 条 active episodic 窗口（无水位）：无 `lt:t:` 指针者不参与；`lt:e:<id>` 已被引用者跳过（`skipped_dup`，重跑幂等）；聚类（裁定 R-M5-4，实现取简——窗口成员全部有向量行则两两余弦 > 0.80 连通，否则整批退化 BM25 交叉检索近似：互为批内 top-5 且分超低阈才连边，等价由 LLM 兜底；**M22 same-scope 门（R-M22-1）**：候选生成层先按 scope 分桶再桶内连通——组内恒同 scope，跨租户〔跨 scope〕组不再出现于新提议（R-M18-11 跨 scope 聚类边界就此根治；存量 pending 历史跨 scope 提议不清理——断新增不溯往，人工批准面仍可处置））；簇须跨 ≥2 个不同 session 的 transcript 指针（场景独立性，同会话重复不升格）；合格簇交 LLM 裁决，`upgrade=true` → **M30 自动批准**（spec §B1，推翻 M5「升级永不自动生效」）：semantic 提议**直接 active**（confidence 0.6、scope=簇成员多数 scope、**M32 起继承簇成员的 project 段**（spec §A1-2 升级侧，R-M32-3：upgrade 输入是记忆簇而非 transcript 上下文，LLM 无从判项目——继承簇成员〔episodic 原件〕scope 第三段语义干净；任一成员带 project 段 → 提议落同 project 子 scope，多成员不一致取字典序最小〔确定性〕；全无 project 段 → 两段多数 scope 零漂移）、sources=全部成员 `lt:e:<id>`，照落 `memories.approved` 事件 pipeline=upgrade），同轮对账归档全部簇原件——指针语义、幂等、可回滚不变，无 REST 批准环节。`upgrade=false` 的簇记忆化进 dream_state（`ug:<簇成员 id 排序哈希>` 键，M6 起）：成员集不变则 10 轮内不重送（每轮递减、衰减到期重判一次），簇成员变化（新增/归档）自然形成新键照常送裁——稳态零重送 LLM、零事件堆积。单簇失败（HTTP 4xx/5xx、坏 JSON/校验失败）计数跳过，ChatClient 不可达整轮失败（无状态，下轮重扫窗口）；`upgrade_scan = 0` 关闭升级级（含对账）。
4. **归并级**（`merge_pass`，M5，升级后同轮）：取最近 `merge_scan` 条 active 记忆窗口（无水位、全类型全 scope；conflict/archived/pending 不参与）按（同 type、同 scope）分组，组内取近邻对——有向量行的成员走既有 KNN（k=3，type/scope/active 过滤随查询下推，R-M4-1），无向量行退化 BM25 交叉检索近似（实现取简，等价由 LLM 兜底）；去重对集在送 LLM 前过两道 dream_state 记忆化滤除（M6 起，被剔除的对不计数不落事件）：其一是**近而未等价滤除**（`nm:<早者>:<晚者>` 键）——上轮判 `equivalent=false` 的对成员未再编辑（modified_at 水位未推进）即整对剔除，事件仅在新对/过期对时落；其二是**翻案防重判滤除**（`mj:<早者>:<晚者>` 键，值=`<代数>:<水位>`；M30 判重锚迁移）——早入者版本链中已存在 `merge: superseded by <该晚者id>` 快照的对 = 已自动归并过且被人工翻案（翻回 active = "误判"裁决；archived 复活走 rollback），存量兼容：晚入者版本链中存在旧前缀 `merge candidate: ~<该早者id>` 快照（M30 前提议且人工否决）的存量对同样剔除——人工已裁的对不重复归档；任一成员**后来被编辑**（水位推进且代数未变）→ 解锁重判（M6 修复"later 编辑不解锁"），翻案/否决翻转自身不构成编辑、再次归并推进代数照旧抑制；解锁分支的 `mj:` 记忆刷新延迟到 LLM 裁决落点（M6 起：判不等价时连同 `nm:` 一起刷新、判等价由代数推进自愈、瞬时失败不写——失败不得吞掉编辑解锁）。**边界**：翻案后 <1 个 merge 检测间隔内落在窗口内的成员编辑会被首次检测一次性吸收（按当时水位抑制到下一次成员写入——保守、可由再编辑恢复）。滤除后的对集逐对交 LLM 裁决 `{"equivalent": bool, "reason": "..."}`。`equivalent=true` → **M30 等价即并**（spec §B1，推翻 R-M5-2「conflict 人工终审」）：早入者（created_at 较早；并列取 id 小者，结果确定）版本链快照后归档（`set_status(Archived)`，actor=`dream`，reason `merge: superseded by <晚者id>`——软删可回滚，不算 DELETE 类），**晚入者不动**（保留侧保持 active）；自动动作的全部可观测面 = `dream.merge` 事件的 `merged` 计数 + 版本链快照（不产 `memories.approved` 事件——merge 不产新批准，R-M30-10）；被归档者下一轮自动退出 active 窗口，同对不会重复归档（幂等）；同一成员在本轮多个等价对中只归档一次。`equivalent=false`（近邻但不等价）→ near_miss：只计数、在 `dream.merge` 事件 payload 记对（早者/晚者 id + 依据）并记忆化，不动状态，供人工翻。单对失败计数跳过，ChatClient 不可达整轮失败（无状态，下轮重扫窗口）；`merge_scan = 0` 关闭归并级。
5. **画像级**（`profile_pass`，M12，归并后同轮，`[dream] profile = true` 缺省开；**M18 起逐 owner**）：owners 集 = transcripts `DISTINCT owner` ∪ memories 中 personal 前缀持有者经逆映射的 owner 集（画像件本身是 personal 持有者 → owner 不因 transcripts 清空而丢轮）∪ **team scope 持有者**（M32，spec §A2——`team:` 前缀库取前两段 `team:<name>` 为 team owner，子 scope `team:eng:proj` 归 `team:eng`〔R-M32-7〕）；各 owner 聚合 `scope_of_owner(owner)` 库（owner=="default" → `personal:<default_user>` 改前行为保持；具名 → `personal:<owner>`；**team owner**〔M32，spec §A2〕= `team:<name>` 主库 ∪ `team:<name>:*` 子树——尾星前缀下推 SQL 命中 + 内存「精确 ∪ 冒号后继」收紧〔star 前缀会误中 `team:engx` 同名前缀异 team，前两段归属口径不容混入〕；**隐私边界**：team 画像输入不含成员 personal 库——成员个人素材只进本人轮，跨库聚合递延〔R-M32-5〕）的 **user/feedback 型 active 记忆**（**排除既有画像件本身**——sources 含 `lt:profile:` 键者是派生物而非素材，纳入会让画像自我引用漂移；排除后本级的写入/批准翻转也不扰动输入水位）→ title/body 先过 M11 脱敏、序列化截断 24k chars 后交 LLM 归纳（system 常量要求只输出 `{"profile": "...", "tags": [...]}`）→ 以 `lt:profile:<该库用户段>` 为 source **单键 upsert** 一条 **active user 型画像记忆**（confidence 0.6——纯遥测字段；**M30 自动批准**，spec §B1，推翻 R-M12-3「提议恒 pending」；default owner + `default_user="hjx"` 仍落 `personal:hjx` 内 `lt:profile:hjx`——存量部署画像原地续更零漂移，具名 alice → `personal:alice` 内 `lt:profile:alice`；**team owner**〔M32〕画像落 team 主 scope `team:<name>` 库内、source 键 `lt:profile:team:<name>`〔owner 串即 user 段，与 personal 键族天然不相交〕，水位键 `pf:o:team:<name>` 专属命名空间，`dream.profile` 事件 payload 的 `owner` 键记 `team:<name>`〔additive 两形态，R-M32-6〕；team owner 不走 `scope_of_owner` 映射——default_user 语义不适用 team）。幂等三层：①**内容不变不更新**——归纳文本与既有画像 (title, body, tags) 一致则 no-op（不 update、不刷 modified_at、不留版本快照）；②**存在则同 id 版本链更新**——内容变化时 `update`（旧行快照入 memory_versions，actor=`dream`，reason `dream profile distillation` 可 grep），落点沿新建同 active（update 非新批准——不另落 `memories.approved` 事件），旧画像版本链可回滚；③**输入水位稳态安静**（M6 同款）——dream_state `pf:o:<owner>` 键（M18 owner 命名空间；owner=="default" 迁移读旧 `pf:<default_user>` 键——新键缺而旧键在沿用旧值并写新键，旧键留痕；具名 owner 无水位从头归纳）记输入集（排除画像件的 user/feedback 行，任意状态）最大 modified_at，水位未动的轮次整级跳过（零重送 LLM、零事件）；memo 只在归纳落定后写——LLM 失败轮（宕机整轮 Err / HTTP 4xx/5xx 与坏 JSON 计数跳过）不落 memo，下轮重试同输入。逐 owner 各落一条 `dream.profile` 事件（payload 增 additive `owner` 键），调度层消费聚合报告（各 owner 计数之和）。画像件的 `lt:profile:` 指针族与升级级 `lt:e:` 对账扫描无交叉（对账只认 semantic 型 + `lt:e:` 前缀源）。写后 spawn 后台嵌入（同编码/升格级）。
6. **衰减级**（`decay_pass`，M7，画像后同轮收尾）：**纯规则无 LLM**——长期无人访问的记忆逐级退场。窗口（`stale_memories`）扫 type ∈ {episodic, semantic, procedural} 且 active 且距上次访问超龄（`last_accessed_at` 判龄、NULL 回落 `created_at`；**user/feedback 型永不衰减**铁则在 SQL 层即排除；pending/conflict/archived 非 active 天然不参与）。逐条软硬同轮串行：**软衰减**——unaccessed > `decay_soft_days` 且 confidence > 0.1 → confidence ×0.9（地板 0.1 钳制，已地板短路仅计 `skipped_floor`）；写回走 store 专用 `adjust_confidence` 直写（裁定 R-M7-1：**不进版本链快照、不刷 modified_at**——高频数值微调进版本链会淹没人工编辑史，刷 modified_at 会把记忆浮回归并/升级窗口并解锁记忆化水位；confidence 不在 tantivy 索引 schema，无需索引同步；审计由 `dream.decay` 事件聚合承担）。衰减可逆无破坏，confidence 降低经 M5-T1 检索加权公式自然降权（零改动联动）。**硬提议**——confidence（取软级先行 ×0.9 后的落点值）< 0.2 且 unaccessed > `decay_hard_days` → 置 `conflict`（actor=`dream`，reason `decay candidate: <n>d unaccessed, confidence <0.2`，版本链快照可回滚，`/review` 冲突段终审；**铁则：硬提议永不自动归档**）。幂等两半（R-M7-2，与 merge candidate 同模式——后者为 M30 前历史手法，M30 起归并改等价即并直接归档，见归并级条目）：conflict 置位后自动退出 active 窗口不重置；人工否决（翻回 active）后按版本链 `decay candidate:` 前缀判重——整条跳过（不重提、不再软降、不进计数；人工把 confidence 调回 ≥0.2 后判据自然不再命中）。底账读写失败整轮 Err（无状态，下轮重扫窗口）；`decay_soft_days = 0` 关软级、`decay_hard_days = 0` 关硬级、两参全 0 关闭整级（缺省 90/180）。事件 payload（M10-B）恒含三计数键（`soft_decayed` / `hard_proposed` / `skipped_floor`）+ 两侧明细键：`soft_decayed_ids` / `hard_proposed_ids` 的 memory_id 截断列表**常态附带**（各保序前 100 条，裁定 R-M10-4；不再仅在溢出时附——R-M10-5，常规轮次同样可审计到条），真溢出时另附 `_omitted` 溢出计数——可定位到条又不让 payload 无界膨胀；`/api/stats` dream 段对 payload 原样透传。
7. **链接级**（`link_pass`，M21，衰减后同轮收尾）：memory↔memory 无向边生产（检索图路的边源）——两阶段（knn 规则候选 → LLM 确认或降级规则边）、逐 owner 水位（`lk:o:<owner>`）、`[dream.link] top_n`/`sim_floor` 两键；完整口径（边模型、降级链、无向量屏障、eval A/B、运维注记）见「记忆图谱（M21）」节。
8. **晋升级**（`promote_pass`，M44，链接后同轮收尾）：**personal → project 知识晋升（L1 相）+ project → team 跨项目泛化（L2 相，同轮紧随）**——近窗 active 的三段 personal semantic/procedural 记忆逐条「资格门（writer/admin ACL 行）→ 防重三路 → LLM 判定 → 置信路由」落 `project:<slug>` 共享库，L2 再把 project 库知识泛化到 `team:<name>`（目标经 project_team 归属表）；高置信自动 active（`memories.approved` 事件 pipeline=promote/generalize）、低置信 pending 进 `/review`、判否写内容寻址 memo；**原件双活永不改动**（R-M44-3）。无 chat 整轮自 skip、`promote = false` / `promote_scan = 0` 关闭；完整口径（判定器、防重、等价簇、配置五键）见「项目晋升（promote）」节。

**敏感信息过滤（M11，`[dream] redact`，缺省 true）**：dream 的 LLM 五级管道（编码/纠错/升级/归并/画像；晋升级 M44 起同接——判定器输入的记忆 title/body 过本开关先脱敏后截断 120/480 chars；衰减级纯规则无 LLM 不接——链接级 M21 起接入 LLM 确认，但对 LLM 输入**恒脱敏**不受本开关，保守偏差见「记忆图谱」节）做**双重脱敏**——①**输入侧**：送 LLM 的文本（transcript content、记忆 title/body）先过 core 共享正则库 `redact_text`（`crates/lingtai-core/src/redact.rs`：api key 前缀族 / AKIA / Google `AIza` 35 位 / ghp_ / glpat- / xoxb- 及 xoxe- / JWT / Bearer / password 赋值 / 带凭证连接串 / 无 scheme 凭据对 `user:pass@host` / 私钥块（含截断半截）——命中替换为 `[REDACTED:<类>]` 标记），顺带保护 LLM 服务日志；顺序**先脱敏后截断**（24k 窗口不被脱敏标记挤占失真）；②**产出侧**：encode/upgrade 产出的 memory title/body 与 profile 产出的画像 body 入库前再过一遍（LLM 回显/补全的凭据由第二道网兜住）。命中计数入各级报告与事件 payload 的 `redacted` 字段。`redact = false` 直通（测试/调试用）。`mem_add` / watch 等人工手动写入**不过滤**（用户自决）。

**已知漏检面（M12，spec §12.8-2 声明段）**：`redact_text` 是**固定静态正则族**，以下形态在其能力边界之外，如实声明（过滤策略的取舍：宁可漏检不可误伤正文——过度激进的模糊规则会把正常工程文本打烂）：

- **泛化赋值键**：只认 `password/passwd/pwd` 三键名——`secret`、`token`、`api_key`、`access_key` 等其它键名的赋值不命中（前缀族规则只兜 `sk-`/`AKIA`/`AIza` 等已知形状）；
- **低熵 token**：无已知前缀、长度不足阈值或字符集混合的随机串（如裸 base64/hex 密钥、`openssl rand -hex` 直贴）不命中——静态正则无法区分密钥与正常哈希/编码文本；
- **拆分/变形**：凭据被空格、换行、转义或编码（base64/URL-encode）打散后不命中；
- **IPv6 userinfo**：`root:secret@[::1]:5432` 这类方括号字面量主机形态的凭据对不命中（host 字符类不认 `[`——R1 已声明）；
- **保守误吃面**（过度脱敏方向，非漏检但同属边界）：无 scheme 凭据对规则会把 `mailto:john@example.com` 这类单冒号 URI、以及 `C:\Users\foo@bar.com` 这类 Windows 路径（盘符 `C:` 被当 user 位、反斜杠路径当 pass 位）当作 `user:pass@host` 误替换（安全性优先，方向可控，与 mailto 同族）。

升级建议：对上述面的强需求走部署层（如 dream 前置的自定义过滤器/网关审计），core 规则族保持零配置零误伤的基线。

八级事件（actor=`dream`，报告字段入 payload）：`dream.encode` / `dream.profile` / `dream.link` **逐 owner 各落一条**（M18——payload 增 additive `owner` 键；M21 链接级非全零轮才落；**调度层**消费各 owner 计数之和的聚合报告；`/api/stats` encode 段按 kind 取**最新一条**事件——多 owner 部署显示最近处理的那位 owner 的报告，payload 的 `owner` 键标识归属，全量经 `events_tail` 与 events 表回放可见），`dream.audit` / `dream.upgrade` / `dream.merge` / `dream.decay` 每轮一条（audit payload 增 additive `skipped_non_personal` 键，**M30 起 `conflicts` 拆 `superseded`/`coexist`/`unverifiable` 三计数**；归并级 near_miss 对随 payload 落——仅新对/过期对，记忆化滤除后的稳态轮不落；衰减级仅在有实际动作——软降或硬提议非零——时落，地板短路纯计数的稳态轮不落；画像级全零报告的稳态轮不落）；`dream.promote` 每轮一条（M44——**非全零轮才落**，payload `{owners, l1, l2}`：owners = 本轮 L1 送判候选的 owner 去重升序集，l1/l2 为两相计数面〔candidates/promoted/pending_proposed/declined/deduped/skipped_* 与 l2 的 no_team_mapping/generalized〕）；**`memories.approved` 事件**（M30，见上文自动批准政策段——四管道产新条自动批准时逐条照落，`/review` 观测段回放；M44 起晋升级/泛化级高置信落 active 同照落——pipeline=promote / generalize）。`audit_sample = 0` 关闭纠错级、`upgrade_scan = 0` 关闭升级级、`merge_scan = 0` 关闭归并级、`profile = false` 关闭画像级（M12，缺省开）、`decay_soft_days`/`decay_hard_days` 单键 0 关该级（两参全 0 关闭衰减级）、`[dream.link] top_n = 0` 关闭链接级（M21）、`promote = false` 或 `promote_scan = 0` 关闭晋升级（M44，缺省开）。**运营面注**：`/api/stats` 的 `dream` 段保持五级键集（encode/audit/upgrade/merge/decay——accept-m7 冻结断言），画像级、链接级与晋升级最新报告不进该段、经 `events_tail` 与 events 表回放可见。

**M30 对外可观测变更公告（外部消费方注意）**：`dream.merge` 事件 payload 的 `conflicts_flagged` 键**更名 `merged`**（M30 等价即并后语义变为自动归并计数；内部遥测面无 wire 冻结，消费 events payload 的外部脚本需同步更名）；`dream.audit` payload 的 `conflicts` 键拆为 `superseded`/`coexist`/`unverifiable` 三键。

**audit_sample 重估指引（M30，R-M30-8）**：缺省 20 不动（零漂移）。政策后纠错级是**唯一主动质控面**（四管道自动批准后，错误梦稿最长存活一个 audit 抽样周期）——密度需求按端点吞吐实测定（`audit_sample` × 每轮耗时 vs `schedule_secs` 预算），调参留运行时配置不加缺省。**链式风险观测条件**：同一 source 族（`lt:t:<machine>:<session>` 指针）跨连续轮次反复 `superseded`（audit 新代旧的链式收敛——每链同时刻恰一 active，结构上界存在）时应加密度或加防护（遥测见此形态 → 实现派生标记 + 抽样跳过桶，T5 递延项）。

## 项目晋升（promote）（M44）

dream 第八位 pass（链接级之后同轮收尾）：把个人经验沉淀为**项目共享知识**，再把项目知识泛化为**团队级共享知识**——两级都由 LLM 判定器 + 置信路由把关，低置信进人工审核。共享的语义边界：**值得共享 = 项目里任何人（不只是本人）都该知道**；个人偏好、单人临时经验、尚不确定的猜测不晋升（判定器 prompt 明示）。

**L1 相：personal → project 晋升**。每轮取最近 `promote_scan`（缺省 500）条 active 记忆窗口内的**三段 personal 子 scope**（`personal:<owner>:<project>`——encode 项目打标产物，含 M44 目录名 fallback）semantic/procedural 记忆（episodic 单场记忆、画像件、反馈不晋——共享库收跨人通用的知识与流程），逐条：

1. **资格门（R-M44-2）**：`scope_acl` 上 `(project:<slug>, owner)` 行角色 **writer|admin** 才可晋（在 `/acl` 页维护）——reader = 观察者不晋；无行不晋；**超管旁路不获资格**（本 pass 只读原始 ACL 行，不构造 serve 的超管判定——共享是成员的授权行为而非管理员的行政行为）。
2. **防重三路（LLM 前置，R-M44-7）**：①已晋升指针——目标库 sources 前缀 `lt:promote:<原id>` 命中 → 跳过；②否决 memo——dream_state `pv:<id>:<hash16>`（title+body 的内容寻址 FNV-1a）在场 → 跳过（**原件被编辑 → hash 变 → memo 失配可重判**，编辑救回）；③目标库前置查重——`project:<slug>` 库 knn top-1 余弦 ≥ `promote_dedup_sim`（缺省 0.6）→ deduped（候选无向量或未配 embedder 时本路跳过）。
3. **判定**：单条送 LLM（title/body 先脱敏后截断 120/480 chars），输出 `{worth_sharing, confidence, reason}`。
4. **路由**：worth 且 confidence ≥ `promote_confidence_floor`（缺省 0.7）→ `project:<slug>` 落新条 **active**（type/title/body/tags 逐字复制原件，confidence 0.5，sources = [`lt:promote:<原id>`]，照落 `memories.approved` 事件 pipeline=promote + M43 on-write 横向对账钩子）；worth 而低置信 → 同形 **pending** 提议（进 `/review` 待审段人工裁决，无 approved 事件）；!worth → 写 `pv:` 否决 memo（同内容不再送判）。

**L2 相：project → team 泛化（同轮紧随 L1）**。同一快照内两段 `project:<slug>` 的 active semantic/procedural 记忆，目标 team scope 经 **project_team 归属表**（迁移 v12：project slug → `team:<name>`；`/project-team` 页或 `/api/project-team` 维护，无映射 → 跳过不强造目标）解析；防重三路同形（指针前缀 `lt:generalize:<id>` / memo `gv:<id>:<hash16>` / team 库 knn ≥ 0.6）；**等价簇**：其它 project scope 中与候选余弦 ≥ 0.6（同一 promote_scan 近窗内；阈值系 promote_dedup_sim 共用）的记忆作**判定器输入信号**（payload 附 equivalents 摘要——多项目各自沉淀的等价知识是「组织级通用」的证据），**零写入**（等价件不动不标不归并）；判定输出 `{org_level, confidence, reason}`，org_level 且 confidence ≥ `generalize_confidence_floor`（缺省 **0.8**，比 L1 严——team 广播面更宽误泛化代价更高）→ team scope 落新条 active（sources = 候选自身 + 等价簇成员各一条 `lt:generalize:<id>` 指针——簇成员经防重①不再重复泛化；`memories.approved` pipeline=generalize）；低置信 → pending 进 `/review`；!org_level → `gv:` memo。

**双活铁则（R-M44-3）**：晋升是**复制不是搬运**——原件永不改动（无 set_status/update 调用），个人库记忆晋升后原位保留；删原件不级联（副本独立存活），`mem_source` 经 `lt:promote:`/`lt:generalize:` 指针仍可溯源（无行如实 missing）。

**失败语义（沿编码级）**：无 `[llm.chat]` → 整轮自 skip（`skipped_reason = "no chat"`，零写入零报错，单次 warn 稳态安静）；chat 不可达 → 整轮 Err 下轮重扫同窗（无水位——三路防重保证幂等不丢不重）；单条 HTTP 4xx/5xx / 解析失败 → 计数跳过继续（解析失败**不写 memo**——坏输出是模型问题非内容问题，下轮重试）。

**观测**：非全零轮落单条 `dream.promote` 事件（payload `{owners, l1, l2}` 两相计数面；`/api/stats` dream 段五键冻结不含本 pass——经 `events_tail` / events 表回放）；调度日志 info 行（l1_promoted / l1_pending / l2_generalized 等关键计数）。**配置五键**（`[dream]`，见「配置参考」）：`promote`（缺省 true——无 project ACL 行的部署全程零动作，缺省零漂移）/ `promote_scan`（缺省 500，0 = 关）/ `promote_confidence_floor`（0.7）/ `generalize_confidence_floor`（0.8）/ `promote_dedup_sim`（0.6）——三浮点键消费时钳 [0,1]，NaN 启动明确报错。

**消费面**：`lingtai gen --project <slug>` 把 `project:<slug>` 库渲染进 AGENTS.md 项目共享两节（见「lingtai gen」节）；检索/watch 等 `--scope` 面天然支持（`project:<slug>` 走「其余前缀共享 scope」默认 reader 可见）。**已知边界（REST/成员网关路径）**：经 REST 后端（`RestBackend`）接 MCP 的部署里，成员对 L1 晋升件 `mem_source` 会**硬错误**——`lt:promote:` 指针回溯个人库原件走 `GET /api/memories/{id}`，行级 reader ACL 下非本人（晋升者）非超管一律 403，越权信号按 M34 doctrine 显式呈错不静默折叠；L2 `lt:generalize:` 指针无此问题（project scope 对成员默认 reader 可见，正常解析）。直连（direct/stdio）面不受影响。多团队部署的完整运维序（建号 → ACL → project_team → 门禁）见「安全」节的「多团队部署纪律」小节。

## 混合检索与向量召回（M2-9）

配置 `[llm.embedding]` 后，REST `/api/search`、MCP `mem_search` 与 Web UI 搜索页（`/`，M4 起同切）从纯 BM25 升级为**混合检索**（同步 BM25 语义保留在门面 `Lingtai::search`，M1 契约不动；wire 不变，仅排序变优；未配置 embedding 时 UI 行为等价 BM25）：

**BM25 分路（M16，spec §12.12-2）**：BM25 一路的取数经单一接线点 `Lingtai::bm25_channel` 分路——`StoreBackend::bm25_native()` 为真的后端先走引擎内置通道 `StoreBackend::bm25_search(query_tokens, filter, cap) -> anyhow::Result<Option<Vec<SearchHit>>>`（**None = 该后端无内置通道，门面回落本地 tantivy `Indexer::search`**——sqlite 全链路 / PG tantivy 逃生舱；**Some = 后端承担 BM25**——pg_search 形态，hits 已按 `(score DESC, id ASC)` 确定性排序；**Err = 错误通道**，SQL 失败原样上抛而非吞错降级，fail-closed）；查询串先经 `Indexer::tokenize_query` 预分词成 token 数组（同源同版本分词器，规避 pg_search jieba 空格 token 陷阱）。融合与纯 BM25 降级路两消费面同源本口。门面 async 形态 `Lingtai::bm25_search(q, filter, limit) -> Result<Vec<SearchHit>>`（Option 已在通道内收敛）是 dream 升级/归并级的相似检索消费口——pg_search 形态下同步 M1 契约口 `Lingtai::search` 对应的本地 tantivy 是空索引（该形态不写不查），dream 的检索语义必须走 async 口；sqlite/逃生舱形态两口语义逐字节一致。

1. **两路召回**：BM25 top30 与向量余弦 top30（M27 W1 起两路召回条数经 `[search] hybrid_recall` 可配，缺省 30 = 现状逐字节零漂移；0 钳 1；融合前过滤在场〔行级 ACL/时间区间〕时召回窗受 CAP 200 钳制 `min(200, max(recall, 3×limit))`——M10-B 口径不变，无过滤分支裸槽位〔显式配置自主，超大值自担候选面开销〕）。向量路对候选记忆按 MemFilter 过滤（type/scope 过滤 + active/pending 可见性——conflict/archived 不得经向量路浮现）。KNN pre-filter（M4 起，R-M4-1 双轨）：被过滤项占满 top-30 槽时窗口外的合格项照常召回——PG 侧把过滤下推进 KNN SQL（JOIN memories + 事务内 `SET LOCAL hnsw.iterative_scan = strict_order`，pgvector 0.8 迭代扫描语义），sqlite-vec 侧 over-fetch 迭代扩窗（k→3k→9k 上限，窗内过滤后仍不足即真不足）。旧的"过滤项占满 top-30 少召回"边界已修。
2. **RRF 融合**：两路 id 列表按 `1/(k+rank)` 求和、降序——k 缺省 60（业界常用），M12 起 `[search] rrf_k` 可配（`1..∞`；0 钳 1；eval 矩阵显示权重全关下 k ∈ {1,60,600} 读数持平，60 保留）。M27 W2 起两路权重经 `[search] bm25_road_weight` / `vec_road_weight` 可配（f64，缺省 1.0/1.0 等权 = 现状逐字节零漂移）——融合分 = `w_bm25·1/(k+rank_bm25) + w_vec·1/(k+rank_vec)`；0 = 该路零贡献（条目仍入池分恒 0，不剔除——融合面对两路召回并集保持完整）；负值钳 0；NaN 启动明确报错；inf 合法（该路独大）。k 越大两路位次差越平缓——**注意与加权的交互**：k 拉大意味着 RRF 分数带被压缩，非零权重的重排杠杆相对放大（实测 0.2/0.2 + k=600 时 R@5 塌到 0.412，见调优指南表）。M21 起融合后可叠加第三路**图路**（`[search] graph_weight`，缺省 0 关——值仅开关语义），见「记忆图谱（M21）」节。
3. **recency/confidence 加权（M5-T1，M12 校准后缺省 0.1/0/τ30）**：融合分（及纯 BM25 降级路径分）乘 `1 + w_r·exp(-距上次访问天数/τ) + w_c·confidence` 后**稳定重排**——只改相对序，不改召回集与 wire（`[search]` 加权诸键见配置段；任一加权键 0 = 对应因子关闭，负值钳 0）。从未访问（`last_accessed_at` 为 NULL）无 recency 信号、不加成；精排窗取**加权后**的前 20 条。全 0 时序与分值与 M2-9 完全一致（core 门面缺省即全 0）。M12 落定说明：eval 矩阵的全局最优是 0/0，但与**冻结 accept-m5 §1**冲突（该段验收「缺省 recency 加权在位」——启动日志 `search weighting enabled` + 同分平手下刚访问者反超，w_r=0 即 FAIL）；冻结兼容域内取最优 0.1/0（w_c 是实测有害因子：0.1 即压词法 R@5 至 0.844；w_r=0.1 近乎无害），R-M5-3 的 0.2/0.2 温和缺省退役——实测表见「检索质量评测」节调优指南。锚测试语义：M2-T9 名次敏感断言按 spec §12.2-3 授权更新（本任务实测锚断言均为成员断言，零改动全绿）。
4. **条件精排**：仅配置 `[llm.reranker]` 时，把（加权后的）融合序前 20 条送 `/rerank` 改写顺序（M26 起双形态：缺省 `format = "tei"`——`{query, texts}` → `[{index, score}]`；`"cohere"`——`{model?, query, documents}` → `{results:[{index, relevance_score}]}`，两形态响应都归位为按 score 降序的 `(输入序号, score)`）；精排文本上下文（M27 W6，`[search] rerank_context`）：缺省 "plain" = 嵌入文本形态 title+\n\n+body（现状零漂移），"meta" 在其后追加 `\n[YYYY-MM-DD] tags: a,b`（tags 空止于 `]`）——给 reranker 时间/标签上下文（时序查询判新旧），嵌入写入格式不动（改它使全库存量向量失效），未知值 TOML 解析即报错。rerank 失败仅 warn、保持加权序。**MMR 多样性选择段（M44，`[search] mmr_lambda`）**：`mmr_lambda > 0` 且 embedder 在场时，对精排/加权窗（`min(200, limit×4)`）做 MMR 选择出 limit 条——`score = λ·cos(q,d) − (1−λ)·max cos(d, 已选)`，两项同余弦域（R-M44-6 返工锚：rel 用融合分则与 div 异域、λ 标定失真），候选向量库内现取零新嵌入调用，候选窗截取仍用融合序。治多主题查询第二主题挤出（读数：cross 双中 20→25/40、qa cross +10pp、qa overall +3.9pp、r@5 +1.7pp、mrr +3.7pp、fact +4.5pp、temporal/profile 零回退、r@20 −0.9pp；六臂 0.9-0.98 高原峰在 λ=0.9）。**缺省 0.0 = opt-in**（R-M45-3 终裁：读数占优但缺省变更=部署升级即变检索序，等真实部署反馈再议；推荐值 0.9——O(N) 顾虑已由 M45 `vectors_for` 批口消除，MMR 消费点读面 O(窗内候选数)）；λ=0 / 无 embedder 两态短路零漂移；超界/NaN 启动校验拒。观测：`explain=1` 命中带 `pre_mmr_rank`（MMR 前加权序排名——键在=选择段执行过，值 vs 呈现位=位移）。**reranker 叠加态注**：reranker 开启时 MMR 作用于精排后窗但打分仍用 cos(q,d)（融合分不参与）——λ=1 精确值下选择序=纯语义序，精排提升的非语义近邻可能被让位（现评测 reranker 关闭态，叠加读数未生成）。
5. **降级铁则**：未配置 `[llm.embedding]` → 等价纯 BM25（**同样加权**，一致性）；查询嵌入失败 → warn 后纯 BM25（同样加权）；任何检索失败不因向量路而放大。
6. **命中回写（M5-T1）**：hybrid 命中 id 经 `StoreBackend::touch_accessed` **异步批量回写** `last_accessed_at`（`UPDATE ... WHERE id IN`，sqlite/PG 等价；收口在 `hybrid_search` 内部——REST `/api/search`、MCP `mem_search`、UI 搜索共用一处，不重复回写）；回写失败仅 warn、绝不阻塞或失败检索响应。`get` 单条读取的顺带刷新（M1 既有语义）保留，两写同值幂等。`lingtai local` 直连路径（不经 serve）不注入权重，保持 M1 行为。

**查询改写（M17，spec §12.13）**：`[search] query_rewrite = true`（**缺省 false = 零漂移**）且 `[llm.chat]` 在场——**双重闸**，缺任一即不注入不报错（开关开但 chat 缺失 → 启动单次 warn「查询改写关闭（降级铁则）」；chat 配置无效 → 同款单次 warn）。开启后 BM25 分路的查询串（pg_search 与 tantivy 两形态同享）先经 chat 改写为关键词形式（system 约束提炼实体/术语/同义关键词、空格分隔、至多 20 词；产物清洗 = trim → 剥首尾引号/反引号 → 空白折叠 → 256 字符截断，清洗后为空 → 原查询）；**向量路与查询嵌入缺省恒用原查询**（嵌入模型吃自然语言，关键词化反而丢语义，R-M17-2；M27 W3 起经 `[search] query_rewrite_roads` 可配——缺省 "bm25" 即此现状零漂移，"both" = 改写产物同时喂向量路的查询嵌入〔原查询废弃〕，改写器缺席/失败回落时 both ≡ 缺省〔回落产物即原查询〕，未知值 TOML 解析即报错）；查询嵌入失败的纯 BM25 降级路同为 BM25 执行点，吃改写产物（R-M17-8）。改写器缺席/调用失败 → 仅 warn 回落原查询，检索永不因改写失败而失败；status conflict/归档空结果早退在改写之前（空结果不烧 LLM 调用，R-M17-7）。**`rewritten_query` 为 REST-only additive**：`GET /api/search?explain=1` 响应在改写器注入时顶层附 `rewritten_query`（= BM25 路实际吃到的查询，失败回落时等于原查询）；conflict/归档过滤的空结果早退路径不带该字段（R-M17-7——早退在改写之前，带外恒 None）；无 explain 参数响应形状零变化，MCP wire 冻结不动。

**M27 校准实证注记（A 组实验，2026-11-21，LOCOMO 同 seed 双臂，bge-m3 端点）**——四键缺省的实证背书：①**召回窗 30→100 双臂负收益**：纯混合臂 MRR −2.8%、+rerank 臂 −1.8%；两臂 r@20 逐位同 0.6936 自证机理——等权 RRF 的**双路弱共识**（BM25 rank40 + vec rank45，RRF 分 ≈ 0.0195）挤出**单路强命中**（rank3，RRF 分 ≈ 0.0159），污染的是 top-20 集合本身，rerank 救不回；`hybrid_recall` 缺省 30 由此获实证背书，键留作扫参逃生舱。②**rerank_top 20→50 零差异**（r@20 0.7160→0.7165，噪声级）——精排窗不是瓶颈，r@20 天花板在双路召回并集覆盖率与嵌入模型极限。③**缺失的 gold 连两路 top-100 都进不了**（嵌入/词法双弱）——扩窗/调序都救不了，换更强嵌入模型才是本质路径。四键缺省（1.0/1.0、"plain"、"bm25"、30）与 M26 行为逐字节一致；扫参工作流同调优指南（`LINGTAI_EVAL_EXTRA_TOML` 注入 `[search]` 段、同 seed A/B、一次只动一个参数）。

**嵌入时机**：REST `POST /api/memories` 与 MCP `mem_add` 在 add 成功后内联 await 重嵌（失败仅 warn——save 永不因嵌入失败而失败）；`PATCH` 改 title/body 后同样内联重新嵌入（覆盖向量行）；Web UI 编辑（`/ui/memories/{id}/edit`）与版本回滚（`/ui/memories/{id}/rollback`）在写成功后同样内联重嵌（失败仅 warn，不阻断 303 重定向）；`POST /api/memories/upsert-by-source`（watch 同步，服务端 mtime 仲裁）在 add/update 后同样内联嵌入（同内容 no-op 与陈旧拒更新两分支内容未变、不重嵌）；dream 编码级与升级级每条记忆 add 后 `tokio::spawn` 后台嵌入（批处理不串行等嵌入）。嵌入文本 = `title + 空行 + body`。

**回填**：历史记忆与嵌入失败漏掉的行用 `lingtai embed` 补齐（幂等，可重复执行）：

```bash
lingtai embed                # 全库缺向量行分批（32/批）嵌入
lingtai embed --batch 8
```

向量与索引同为**可重建缓存**：向量行存在 SQLite `mem_vec` 表（库迁移 v5 起为 sqlite-vec `vec0` 虚拟表，维度在开库时固定、默认 1024 = bge-m3 口径），删表后重开库即自愈补建空表（M4-A1：表缺失但版本已记账 → info 日志 + 按当前 dims 补建），`lingtai embed` 即可全量重建。

**向量引擎（M3-3；M4 起 KNN pre-filter 下推，R-M4-1）**：混合检索的向量路由 `StoreBackend::knn`（带 `KnnFilter`）下推——SQLite 侧 sqlite-vec（`vec0` 虚拟表余弦 KNN，over-fetch 扩窗后窗内过滤），PG 侧 pgvector（`<=>` 余弦距离 + HNSW 索引 + 迭代扫描，过滤下推进 SQL）；两后端良定义向量上的序与分值一致。

**scope 前缀递归检索（M11，R-M11-2）**：`scope` 参数支持尾星语法 `team:eng*` = **前缀匹配**（逐字符 `starts_with`，无分隔符感知——`team:eng*` 同样命中 `team:engops` 这类无冒号的更长 scope；要**按段**过滤子树请用 `team:eng:*`，只命中 `team:eng:be` 等带冒号分隔的子层，不误吞 `team:engops`）。生效面：REST `/api/search` 与 `/api/memories` 列表、MCP `mem_search`（scope 参数透传同语法）、UI 搜索；实现三面同语义——SQL 列表侧 `substr(scope, 1, :n) = :p`（双后端逐字节精确比较，不用 LIKE——避 SQLite LIKE 大小写陷阱，M10-B 教训）、BM25 索引侧前缀 term 匹配、knn 候选侧 SQL 同式下推。纯星 `*`（空前缀 = 匹配一切）→ 400。**前缀只扩候选集**：行级 ACL 过滤不受影响（M10 的可见谓词照逐行判，两层正交——`personal:*` 检索对普通用户仍只见本人的库 + 显式授权行；带 `scope=` 请求的 reader 门按**星剥离后的基 scope** 判：`personal:alice*` 对无 ACL 行的 bob 是 403，即使更深层有显式授权行——门与谓词两层中取严）。

**检索可解释（M11，R-M11-3）**：`GET /api/search?explain=1`（或 `true`）时每条命中附 `explain` 对象——分路贡献分解 `{bm25_rank, vec_rank, rrf, recency_boost, confidence_w, final}`（恒等式 `final = rrf × (1 + recency_boost? + confidence_w)` 与 M5-T1 加权公式一致，测试锁定）。降级路字段缺失形态如实呈现：无 embedder（纯 BM25 路降级）→ `vec_rank` 缺失；从未访问 / recency 因子关 → `recency_boost` 缺失；被 over-fetch/行级过滤滤掉的条目不出现。**REST-only 可选参数**：MCP wire 零变化；无参数时响应形状零变化（不带 explain 键）。

**时间区间过滤（M13，spec §12.9-1）**：`GET /api/memories` 与 `GET /api/search` 增可选查询参数 `since` / `until`——RFC3339 **必须带时区**（`2026-11-18T00:00:00Z` 或 `2026-11-18T08:00:00+08:00` 均可，同一时刻等价），**闭区间**（两端取等恰好命中），作用 `created_at`（记忆形成时间；不取受审核/touch 干扰的 modified_at）。非法格式 / 无时区 / 空串 → 400。与既有过滤栈（scope 前缀 / status / 行级 ACL）AND 组合；列表侧时间谓词下推 SQL（分页窗口在全部谓词过滤后的行集上取，分页精确），检索侧两路候选**融合前**过滤——pgvector 与 pg_search（M16）侧 SQL 下推 `created_at BETWEEN`，sqlite-vec 与 tantivy 侧按 M10 over-fetch 形状（窗口 3×、CAP 200）后过滤。**REST-only 可选参数**（沿 explain 先例）：MCP `mem_search` 不加时间参数；无参数行为零漂移。双后端语义等价的根基：SQLite 侧 created_at 为定宽 UTC 纳秒串（字典序 = 时间序），入参先归一成同形态再比；PG 侧 TIMESTAMPTZ 原生时刻比较——`+08:00` 与 `Z` 表达的同一时刻命中同一行（双后端参数化测试锁定）。

**存储后端上报（M4-B3 / R-M4-2）**：serve 给所有 `/api/*` 响应统一注入只读头 `x-lingtai-storage: sqlite|postgres`（中间件一层，只增不改、向后兼容——既有客户端与验收脚本 grep 断言不受影响；UI 页与 `/mcp` 不带）；`lingtai doctor` 探测该头并在表格后输出一行后端显示，头缺失（M4 前旧版服务端）显示"未知"、不构成 FAIL。

## 记忆图谱（M21：memory_edges + dream link pass + 检索图路）

记忆间的关联以**无类型加权无向边**落库（`memory_edges` 表，迁移 v11，SQLite/PG 双后端同形），由 dream 第七级 link pass 生产，检索侧以 RRF 第三路消费——三块口径如下。

**边模型**：`(src_id, dst_id, weight, reason, created_at)`，主键 `(src_id, dst_id)`；**canonical 无向存储**——写入前两端 id 按字典序排序、小者为 src（防 A→B/B→A 双向重复边，任意查询面对称；`canonical_edge` 纯函数为写入方共用口）。`weight ∈ (0,1]` 关联强度（LLM 确认值或规则降级恒 0.5，Rust 侧校验 + 表级 CHECK 双保险）；`reason` 记产边依据（规则边 `rule:knn`、LLM 边为一句话判定摘录，审计可解释）。**类型化边（SIMILAR/EVOLVES/RELATES）递延**——LLM 类型判定不稳定（M17 教训），演化语义已由 memory_versions/upgrade 聚类承载不重复建设，`kind` 列 additive 远期可补。**scope 纪律（R-M21-5）**：边两端必须同 scope，写入时校验、跨 scope 明确报错（M18 租户口径；knn 候选已按 scope 下推，防御层兜底跳过计数不报错）。**逻辑状态不断边**：conflict/archived/pending 不删边——边是底账事实，状态是视图维度，浮现与否由检索侧谓词把门；记忆**物理清理**时边级联删（`delete_edges_touching`；当前生产路径无物理删行——decay hard 是置 conflict——级联口作为未来清理路径的挂点交付）。

**link pass（dream 第七级，衰减后同轮收尾）**——两阶段产边，沿 M18 逐 owner 水位（`lk:o:<owner>` 新键族，首扫全量候选）：

1. **候选 = 纯规则**（便宜且确定，无 LLM 参与候选生成）：对水位后新记忆（本人 scope、任意状态）逐条 knn 取 top `top_n`（缺省 8）邻居，余弦 ≥ `sim_floor`（缺省 0.35）成候选；候选邻居仅取可见行（active/pending——conflict/archived 死行不成候选）。
2. **确认 = LLM 增强**：`[llm.chat]` 在场时候选对分块（≤24k chars/块）送 LLM 批判，要求与候选序对位的 JSON 数组 `{"related","weight","reason"}`（M17 同款强校验清洗：逐条目解析，非法值剔除不整体失败）。
3. **降级铁则**：chat 缺席 / 块失败（HTTP 4xx/5xx、坏 JSON）/ 条目非法被剔 → 该候选降级**规则边**（weight 恒 0.5、reason 恒 `rule:knn`——候选是边的事实源，LLM 只精化 weight/reason）；**无 `[llm.embedding]` → 整 pass skip**（无候选源；报告记 `skipped_reason`，单次 warn 零写入零报错）；`[dream.link] top_n = 0` 关闭该级（全零报告不消费水位，重新启用不丢存量）。
4. **无向量屏障**：无向量的新记忆视为未处理——水位只推到首个无向量新记忆**前**（堵 serve 调度竞态：encode 同 tick 后台嵌入未落库时，无屏障版会把新记忆水位永久推过）；向量落库即屏障消失、下轮补产边。
5. **写入与事件**：`replace_edges` 逐种子**触达端全换**（canonical 序下种子 A 的边分散两列，删除按 src OR dst——幂等重跑；全拒绝种子换入空集，零候选种子不触替换）。事件 `dream.link` 逐 owner 一条（非全零轮才落；payload：`owner` + `candidates`/`confirmed`/`rejected`/`rule_fallback` 四计数）；**`/api/stats` dream 段保持五键冻结**，link 报告经 `events_tail` 与 events 表回放可见。link 对 LLM 输入（候选对 title/body）**恒脱敏**，不受 `[dream] redact` 开关（M11 安全默认的保守偏差）。

**检索图路（RRF 第三路）**：`[search] graph_weight`（缺省 0 = 关；负值钳 0）。**值仅开关语义：> 0 即开，0.01 与 100.0 行为相同**——值不进融合公式（RRF 各路同构按 `1/(k+rank)` 贡献，连续缩放无 eval 证据支持——M12 教训），改值即换门不换强度。开启时（且两路命中并集非空）：对 BM25/向量两路命中集取 **1 跳邻居**（`edges_for` 递归 CTE 下推，双后端等价），邻居按「其最高 ranked 端点的 rank + 1」派生 rank 排成第三路叠加进 RRF（`rrf_add_road`——同分按 id 升序确定；邻居已在两路召回中者分数累加取最优，不重复占槽）。**浮现 fail-closed**：邻居须过与两路融合前过滤同判定的行级 ACL（M10 ScopeView）+ 时间区间谓词（M13）+ 候选在场——不可见邻居不贡献、不外泄、**不占序位**（不推后可见邻居的贡献分）。缺省 0 / 边表空 / 邻居全被滤 → 检索路径逐字节不变（零额外查询零额外加载）；边查询失败仅 warn 跳过图路（检索不因边表故障失败）。**边级门槛（M22，`[search] edge_weight_floor`）**：与 `graph_weight` **两门串联**——`graph_weight` 开图路，`edge_weight_floor` 在图路内筛边（graph_weight=0 时 floor 无从生效——门关零查询）。值域 [0,1]，缺省 0 = 不过滤（图路现状逐字节零漂移）；> 0 时为图路过滤链**首道**边级淘汰——参与融合的边 weight < floor 则其邻居不贡献（被淘汰邻居不进 explain `graph_by_id`，口径同其它被滤项：未贡献即不出现；先于在场/ACL/时间窗判定，边级淘汰省后续逐项过滤）。**> 1 等价图路全关**（表级 CHECK 保证 weight ∈ (0,1] 恒 ≤ 1，floor > 1 全部边淘汰——合法配置非报错）。**纯门不缩放**——按 weight 连续缩放图路贡献需 M21 图路 A/B 矩阵证据（M12 教训：无证据不调参），递延至矩阵实跑后有据再议。**纯 BM25 降级路无图路**——图路种子需两路召回集（无 embedder / 查询嵌入失败的降级路径不触图路段）。explain additive：`GET /api/search?explain=1` 命中可附 `graph_rank`（派生 rank；图路关/无边证据时字段不出现，缺省世界响应形状零变化）。边表 `weight` 字段自 M22 起有检索面消费方（上列门槛的**门式**消费——M21 终审「weight 未消费」递延闭合；按 weight 缩放贡献仍递延矩阵证据）。

**eval A/B（图路贡献对比）**：`LINGTAI_EVAL_EXTRA_TOML` 注入 `[search] graph_weight` 对开/关两臂同 seed 跑 eval，diff `--json` 的 recall@k / MRR。**注意需先让 dream link pass 产边**——eval 临时 serve 不配 `[dream]`（缺省调度 3600s，首 tick 落在播种前的空库上，评测窗内无后续轮），开臂需同注入短调度 dream（无 chat → link pass 降级规则边；配 `[llm.chat]` 则走真 LLM 确认）：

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

注记：①合成语料无显式关联结构，图路收益依赖 link pass 从 knn 近邻自举边（把「向量近邻」显式化为跨查询可见的边）；**2026-11-21 矩阵实跑结论：开臂负收益**（r@5 0.835→0.740，paraphrase 子集 -40%——knn 自举边在此类语料上是噪声放大器，跨簇弱相关假边拉低 top-k）——生产缺省 0（关）为实证背书，`edge_weight_floor` 高门救回实验留后续；②评测窗内边逐步落库（首查询时边集可能未满），A/B 是方向性对比非严格同边集对照（严格对照需 eval 预热边集，递延）；③规则边无 LLM 成本，`sim_floor` 调低可提高边密度。

**运维注记（先回填向量，再开图路）**：无向量屏障语义下，**向量缺行时屏障上方的已处理记忆每轮重扫**——已获 LLM 确认的种子每轮重复 LLM 确认调用与 `dream.link` 事件落库（边本身幂等全换不重复，但 LLM 开销与事件条数随轮次累积）。存量库升级到 M21 后先回填向量（`lingtai embed`，或 `POST /api/admin/embed-backfill`——add 内联嵌入失败漏掉的行由此补齐），屏障消失后重复扫描停，再开 `[search] graph_weight` 收图路收益。另有**升级首扫 LLM 突发**：`[dream.link]` 缺省 `top_n = 8` 即开——chat 与 embedding 同时在场的存量部署升级后**首个 dream 轮**会对全量存量候选跑一遍 LLM 确认（幂等一次性，此后水位接管）；不接受该一次性开销可将 `[dream.link] top_n` 置 `0`（零候选 = link pass 空转关停，边表维持现状）。

## 实体图谱（M47：entities/entity_relations + dream entity pass + graph_hits 消费块）

**与 M21 记忆图谱的本质分工**：M21 边回答「这条记忆与哪条相似」（memory↔memory，检索加权第三路——已判负关闭态）；实体图谱回答「实体在全部记忆里的关系网」（实体节点 + 类型化有向关系，Mem0 graph 方式的 lingtai 形态）——**不做检索重排**，以 `graph_hits` 独立上下文块返回，融合在消费方（agent 自己拼 prompt）。

**图模型（迁移 v14）**：`entities`（`(scope, name)` 唯一，name 规范化=小写折叠，type 可空）+ `entity_relations`（四元主键 `(src_id, dst_id, predicate, source_memory_id)` 有向不折叠，predicate ≤4 词）。**每条关系带 `source_memory_id` 溯源**（lingtai 特色——审计与消歧翻案的依据）+ 溯源记忆状态标注（`src_status`：active/pending/archived/conflict——实体面不滤状态，消费方自行判断证据新鲜度）。scope 纪律同 M18（实体/关系挂 owner scope，跨 scope 不可见）。

**产图（dream entity pass，link 之后同轮）**：`[dream.entity_graph] enabled`（**缺省 false**——逐记忆一次 LLM 抽取调用，成本闸门须显式开启；`hops` 查询面参数钳 1..=2）。水位 `ent:o:<owner>` 首扫全量、增量只扫新 active；LLM 抽三元组（归一名/≤4 词谓词/空数组正常/8 实体上限四约束）+ M17 清洗（坏 JSON/空名/自环/悬空端点剔除计数）；规范化名精确匹配合并（**消歧从简起步**——别名/模糊合并递延）；幂等重抽零重复行。**升级首扫 LLM 突发**同 link 教训：存量库开启后首轮对全量 active 逐条抽取（幂等一次性）——347 段 devlog 库实测 ≈2.9 秒/条。

**消费（`graph_hits` 独立块）**：REST `GET /api/search?scope=personal:<owner>` 响应 additive 键 `graph_hits`（enabled 且查询 token 与实体名互相包含匹配命中时出现——无 scope 参数的请求无锚不出现，这是「实体图是 scope 资产」的锚定语义）；条目 `{"src_name","predicate","dst_name","source_memory_id","src_status"}`——线性化关系陈述（`sdd —使用→ progress.md` 形态）+ 溯源下钻。**MCP `mem_search` 返回包络演进（Breaking，R-M47-6）**：结构化输出从裸数组改为 `{"hits": [...], "graph_hits": [...]?}` 对象——数组顶层无法 additive 挂键，包络是参照 Mem0（results+graph_results）的唯一通路；工具名/参数名/hits 条目形状逐项不动，**外部数组索引式消费者需按 `.hits` 迁移**（outputSchema 已声明 graph_hits 非 required——严格校验客户端在 disabled 缺省态不违例）。

**不做（形态纪律，R-M47-2）**：图路加权重排（M21 死因不复用）/ 结果集注入 / 服务端兜底触发——「弱结果时用图」是消费方策略，服务端恒返回有匹配就填。

**读数（devlog 库 748 条回填实测，2026-11-24）**：2607 实体 / 2447 关系 / 0 LLM 失败 / 417 invalid 清洗剔除；**人审 20 条随机关系 85% 合理**（≥80% 门过——瑕疵形态：字段名实体化〔vec/pending〕、撞名泛化〔t2〕、个别幻觉，收口径是 prompt 迭代面）；B 类全 miss 查询找回：2/2 条经 graph_hits 带回 gold 实体圈（8/26 条关系陈述）。team/project scope 恒空图（R-M47-5 递延——owners 仅 personal 持有者，扩展与 M32 晋升体系联动）。

## 图谱查询面（M23 适配层 + /api/graph + SVG 邻域页；M24 Neo4j 第三实现）

M21 边表之上的**图谱查询/展示面**（spec §12.19/§12.20）：`GET /api/graph` 邻域查询（REST JSON）+ `GET /graph` SVG 邻域页（零 JS 服务端渲染）+ 图引擎适配层（`GraphBackend` trait 三法）——**三实现**：RelationalGraph（缺省，既有递归 CTE）/ AgeGraph（M23，Apache AGE openCypher）/ **Neo4jGraph（M24，专业图数据库首例——M23「接专业图库 = 加实现」承诺的兑现实例，见下「专业图数据库扩展点」）**。**缺省零漂移**：不配置任何新键时行为与 M22 完全一致——既有检索图路（`edges_for` 直调）零触碰，图引擎面只服务新查询/展示 API（R-M23-6）；边由 dream link pass 生产（见上节），查询面消费现成边表。

### `GET /api/graph`：邻域查询（additive REST-only）

| 参数 | 必填 | 语义 |
|---|---|---|
| `seed` | 是 | 种子记忆 id（ULID）；悬空（库内无此记忆）→ 404 |
| `hops` | 否 | `1` \| `2`，缺省 1（R-M21-6 两跳钳制延续）；`0`/越界/非数字 → 400 |
| `scope` | 否 | 查询视角 scope：显式参数 > 本人 personal 缺省 > 无鉴权回退 `personal:default`（index_view 同款归一） |

响应 200 `application/json`（nodes 按 id 升序、edges 按 `(src,dst)` 升序确定性输出；`src/dst` 为 canonical 存储序——字典序小者为 src，与 `memory_edges` 表同源；`title` 可 null）：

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

- **ACL 语义（M10/M21 口径 fail-closed）**：scope 级 Reader 门（denied → 403，`Denial` 同款形状）+ 行级两道（图后端 `only_scope` 过滤 + handler 层 ScopeView 第二道防御纵深）——**不可见节点不返回、其边不外泄**（库里即便存在跨 scope 漂移边，被滤节点与其全部边都不出现在响应里）。
- **404 vs 空集**：seed 悬空 → 404（handler 查 memories 表判定存在性，与图后端解耦——R-M23-9）；seed 在库但 scope 视角下无关联 → 200 空集（`{"nodes":[],"edges":[]}`，过滤而非 404/403）。
- 错误形态：400 `{"error": "parameter `hops` must be 1 or 2; got 3"}`；缺 `seed` 参数 → 400（提取器拒绝）。

### `GET /graph`：SVG 邻域页（零 JS）

同一套参数与门（hops 预检 400 / scope guard / 种子悬空 404 页 / 行级 fail-closed），**服务端渲染 SVG**（沿 ui.rs 零 JS 先例，R-M23-4）：种子居中、1 跳邻居内环 / 2 跳外环的确定性辐射布局（纯函数，非力导向）；边深浅/线宽映射 weight（重边更粗更深）；reason 经 `<title>` 悬停提示；**节点 href = 以该节点为新种子的链接**——点击即在图上「游走」（纯链接跳转，页面零 JavaScript）；页首给 1 跳/2 跳切换链接与种子详情链接。缺 `seed` 进引导页（200 + 零 JS GET 表单）。本页渲染种子标题，故加**种子本体 reader 门**（对不可见 scope 的种子 403——标题不外泄，比 API 面严一格）。所有用户文本经 svg_escape/html_escape（title 含 `<script>` 等不外泄原文）。

> **边界**：`[search] edge_weight_floor`（M22）只作用于**检索融合路**——`/api/graph` 与 `/graph` 展示面**全边显示**（所见即边表事实，不受 floor 筛选）。

### `graph_backend`：图引擎选择（M23 回落键 + M24 权威键 `[storage.graph]`）

两键一层：**`[storage.graph] graph_backend`（M24 权威键，任意存储消费）**——未设时回落 `[storage.postgres] graph_backend`（M23 键，既有 PG 部署零漂移），两键同设以权威键为准。PG 部署沿旧键即可；SQLite 部署选图引擎走权威键。

```toml
# PG 部署（M23 形态——回落键）：
[storage.postgres]
graph_backend = "relational"   # 缺省：既有递归 CTE（edges_for 语义）——零漂移
# graph_backend = "age"        # Apache AGE openCypher 镜像（PG 专用）

# Neo4j 部署（M24——权威键，与存储后端正交，sqlite/PG 库均可）：
[storage.graph]
graph_backend = "neo4j"

[storage.graph.neo4j]
uri = "neo4j://127.0.0.1:7687"   # bolt 端口缺省 7687（uri userinfo 里的凭据不解析
                                 # ——认证走 user/password 两键）
user = "neo4j"
password = "<长随机串>"
```

- `"relational"`（**缺省**）：RelationalGraph——既有 `edges_for` 递归 CTE 的封装（复用不重实现），SQLite 与 PG 通用；**不写任何键 = M22 前行为逐字节不变**。
- `"age"`：AgeGraph——Apache AGE openCypher 查询面镜像，**PG 专用**（图与业务表同库同事务前提——sqlite + age 启动明确拒绝报错）。**前置**：DBA 先 `CREATE EXTENSION age;`（见下部署注记）；**扩展缺席 → serve 启动明确报错不静默回落**（文案含建扩展指引与改回 relational 的提示——配置语义明确铁则）。
- `"neo4j"`（M24）：Neo4jGraph——Neo4j 原生 Cypher 查询面镜像（`neo4rs` bolt 驱动，全程原生 `$param` 参数绑定——无 AGE openCypher 的文本转义拼接面，注入结构性闭死）。**任意存储可用**（图后端与存储后端解耦首例）：`sqlite 库 + Neo4j 图`、`PG 库 + Neo4j 图` 都是合法组合；`[storage.graph.neo4j]` 三键 `uri/user/password` 必填——缺任一启动指名报错，连不上启动明确报错（点名配置键 + 脱敏 uri）不静默回落。
- 未知取值启动报错（serve/cli 两入口同源收口）。
- 等价矩阵（R-M23-7 / R-M24-5）：sqlite / PG+relational / PG+age / \*+neo4j 下 `/api/graph` 与 `/graph` 同形可用；三实现同数据同查询的节点/边**集合**一致（集合级口径，顺序已由装配层确定性排序收口——等价性由真容器用例锁定）。

#### 一致性级别：AGE 同事务强一致 vs Neo4j 跨服务最终一致（选型关键差异）

| 图引擎 | 与事实表的事务关系 | 一致性级别 | 图写失败时 |
|---|---|---|---|
| relational | 表即图（递归 CTE 直查同一张表） | 强（同一查询） | —（无独立图写） |
| age | 同库**同事务**（`replace_edges` 事务内钩子） | **强一致**：表图同生共死 | 图写失败 = 整批回滚（表也不落——宁可无图不可漂移） |
| neo4j | **跨服务**独立进程，无跨库事务 | **最终一致**：表先提交恒为源，镜像随后追写 | 表照常提交；镜像失败 **warn + 计数**（`mirror_failure_count`）不回滚不报错，允许暂时落后，**serve 启动 rebuild 全量收敛** |

选型口径：要「图与表永不脱节」选 AGE（代价：PG 同库约束 + openCypher 无参数绑定的转义面）；要「专业图库原生查询 + 存储/图自由组合」选 Neo4j（代价：接受镜像短暂落后窗口——启动 rebuild 收敛；失败计数目前仅 warn 日志面——运维暴露面为递延项）。两边 `memory_edges` 表恒为 source of truth（R-M23-2），图永远只是查询面镜像——跨引擎一致性由架构保证而非逐实现自觉。

### AGE 部署注记

生产（DBA 面，一次性）：

1. PG 装 Apache AGE 扩展（**PG16 线，v1.5.0-rc0 实测**——官方 `apache/age` 镜像，或源码 `make install`；lingtai 不自动装扩展）；
2. 目标库 `CREATE EXTENSION age;`（库级一次；图 `'lingtai'` 由 serve 启动自动创建，幂等）；
3. serve 配置 `[storage.postgres] graph_backend = "age"`。非超级用户会话无 `LOAD` 权限时，DBA 可设 `session_preload_libraries = 'age'` 免逐会话 LOAD（启动报错文案含此提示）。

**数据口径（R-M23-2）**：`memory_edges` 表恒为 source of truth——AGE 图只是查询面镜像：serve 启动全量 rebuild 一次 + 边写路径同事务增量同步（`replace_edges` 内嵌钩子，表图同生共死）；**AGE 只供拓扑**——节点元数据（title/scope/type/status）实时自 memories 表装配（`update_memory`/`set_status` 改表即刻反映，无「陈旧至重启」窗口）。openCypher 文本无参数绑定通道，字符串值经转义拼接（`$` 美元转义防 `$$` 引用逃逸、NUL 拒绝）+ seed id 白名单——注入面在构造上闭死。

**连接预算（DBA 面）**：`graph_backend = "age"` 时进程总连接 = `max_pool` + 2（AGE 专用小池 max 2 独立计量，与 M20 守卫连接语义并列）——PG 侧 `max_connections` 预算按此口径估。

本地 AGE 测试（2026-11-24 起）：`lingtai-pg17-all` @127.0.0.1:15436 的 `lingtai_age` 库（env `LINGTAI_TEST_AGE_DSN`，缺省已内置于 `scripts/test-all.sh`；AGE 1.7.0，库上预建 `age` 扩展与 `lingtai` 图）。该容器为 PG17 三合一（age + pg_search + vector，compose 定义在 `environments/pg17-all/`，构建含 GitHub 源码编译 AGE——DockerHub 不可达环境的引导路径；机器级步骤见项目记忆 `lingtai-pg-test-env`）。

### Neo4j 部署注记（M24）

生产（一次性）：

1. 部署 Neo4j 5（**community 版即可**——lingtai 只用单 database；注意 community 版**无多 database**，数据恒落缺省 `neo4j` 库，多套环境不能靠分库隔离）。容器形态：`docker run -e NEO4J_AUTH=neo4j/<password> -p 7687:7687 -p 7474:7474 neo4j:5`（7687 bolt / 7474 http）；
2. serve 配置 `[storage.graph] graph_backend = "neo4j"` + `[storage.graph.neo4j] {uri, user, password}`（三键必填，缺任一启动指名报错；连不上启动明确报错点名配置键 + 脱敏 uri，不静默回落 relational）；
3. 图由 serve 启动自动 rebuild（幂等清空重灌），无需手工导入。

**数据口径（R-M23-2 / R-M24-1）**：与 AGE 同纪律——`memory_edges` 表恒为 source of truth，Neo4j 图只是查询面镜像；差异在事务关系（见上「一致性级别」表）。边写路径 `replace_edges` 表提交后经镜像钩子（`EdgeMirrorHook`）追写：**镜像全换语义**——删种子触达边 + MERGE 新边集，**同一 Neo4j 事务原子**（与表侧全换对齐，无删后建前的中间可见态，防 stale 边残留）；失败自消化（warn + `mirror_failure_count` 计数，永不向表写路径回传失败——表已提交不可也不需回滚）。**元数据自表装配**（R-M24-3，沿 M23 架构）：Cypher 只供拓扑（顶点 `Memory {id}`、边 `RELATES {weight,reason}`，无向边按 canonical 存储序定向），title/scope/type/status 实时自 memories 表读（图后端持 StoreBackend 引用——故跨 sqlite/PG 通用），改表即刻反映无「陈旧至重启」窗口。

**注入与连接面**：全程原生 `$param` 参数绑定（id/weight/reason/种子列表无一拼接）；唯一例外是变长路径深度 `*1..{hops}`（Neo4j 语法不支持参数位）——hops 已钳 1..=2，按白名单分派两条字面语句，无用户数据进文本。`neo4rs` 池**惰性建连**（构造成功 ≠ 服务可达）——serve 启动以显式事务单发探测（BEGIN 一次往返不重试）逼出真实握手，连不上快败明确报错；写路径恒走显式事务单发不重试（绕开驱动对普通 run 的瞬态退避重试——死端口秒败不拖 60s），读路径自动重试（只读无副作用）。

**当前边界（递延项）**：认证走 user/password 两键（TLS / `neo4j+s` 加密协议族未实测）；集群（causal cluster）与 Enterprise 多 database 未验证；图数据无独立备份策略（表恒为源——任意时刻可 rebuild 重建，Neo4j 侧数据可弃）。

本地测试容器（`lingtai-neo4j-test` @127.0.0.1:17687 bolt / 17474 http，env `LINGTAI_TEST_NEO4J_URI`，`neo4j:5` 镜像 + `NEO4J_AUTH=neo4j/lingtai-neo4j`；机器级引导步骤见项目记忆 `lingtai-pg-test-env`）。

### 专业图数据库扩展点（R-M23-1 适配层价值——M24 已兑现）

`GraphBackend` 是独立 trait（不扩 StoreBackend——存储面已大）：`graph_neighborhood(seed, hops, only_scope)` / `sync_edges(batch)` / `rebuild_graph()` 三法。M23 立此扩展点时的承诺是「**接 Neo4j / NebulaGraph 等专业图库 = 新增一个实现，serve/api/UI 零改动**」——**M24 兑现**：Neo4jGraph（spec §12.20）作为首个专业图数据库实现接入，trait 三法签名零改动，`GET /api/graph` wire、`/graph` SVG 页、MCP、stats 全部零触碰——门面 `Lingtai::graph_neighborhood` 委托当前挂载的实现，`graph_backend` 取值域随之扩展一位。实现增量只有三处：新实现本体（`Neo4jGraph`）+ open 链挂载分支（配置解析 + attach + 启动 rebuild）+ 跨服务镜像钩子（`EdgeMirrorHook`——AGE 的同事务内嵌同步不适用于跨进程，故另开镜像槽由门面 `replace_edges` 表提交后分派）。接第四个引擎（NebulaGraph 等）仍是同款动作：新实现 + 挂载分支，消费面零改动。任何实现都遵循同一套纪律：`memory_edges` 表恒为事实源、图只是查询面镜像（启动 rebuild + 写路径同步）——跨引擎一致性由架构保证而非逐实现自觉。

## 检索质量评测：`lingtai eval`（M11）

`lingtai eval` 是检索质量的**可复现评测框架**：自起一套临时 serve（tempdir 数据目录 + 随机端口 + 子进程 spawn，评测结束 SIGTERM 优雅退出、临时目录全清——不触碰真实库与 `~/.lingtai` 配置；CI 无 PG 也照跑，临时 serve 固定 sqlite 态），用 **seeded 确定性数据集**（同 seed 同数据，gold 由生成器构造而非人工标注）经 REST 播种后逐查询打分，输出 **recall@k 与 MRR，词法 / 改写两子集分列**。

```bash
lingtai eval                                    # synth-zh-100，k=5,20，纯 BM25 态，表格输出
lingtai eval --suite synth-zh-10 --k 5 --json --seed 7
lingtai eval --embedding-url http://127.0.0.1:11434/v1 --embedding-model bge-m3   # 混合检索态
```

**数据集（`synth-zh-<N>`，N = 查询数，10..=1000，查询配比词法:改写 = 3:2）**：

- **词法簇**：每簇 3 条记忆共享一个**独占关键词**（如「灰度发布」）+ 各自独立填充内容，gold = 簇成员集；查询 = 关键词（及自然语变体）——考的是 BM25 本职的关键词命中与排序。
- **phrase/分块机制（tantivy QueryParser 的真实行为）**：单个无空格 chunk 内的多 token 查询会生成 **phrase 查询**（token 序列相邻匹配，非 OR）——整块自然语（如「关于X的记录」）会因虚词不在语料而零命中；空格切开的多个 chunk 才是 OR 组合（真实用户输入形态，eval 的词法变体查询即按此带空格构造）。调参读数异常时先想起这条：查询措辞的分块方式本身就会改变命中面。
- **改写簇**：中文同义模板对，查询与 gold 正文**词法零重叠**（如查询「数据库连接池耗尽」vs 正文「后台链接经常不够用，排队严重」）；gold = 该簇 2 条记忆——词法检索对它们**天然不可见**。
- 跨 scope 播种（`team:eng` / `personal:eval` / `team:qa` / `personal:beta` 四槽轮转）；评测收尾顺带断言一次 `team:*` 前缀检索（命中全部落 team 子树，报告的 `scope-prefix sanity` 位）。

**两子集的设计含义（R-M11-4）**：纯 BM25 态下**改写子集 recall ≈ 0 是设计使然**——它是"混合增益的零点"：同一 seed 跑两轮（无 `--embedding-*` vs 有），改写子集 recall 的差值就是**向量召回带来的净增益**；词法子集则验证关键词路径没有被混合融合（RRF、加权、精排）拖坏。框架自检已进 cargo 测试（`tests/eval_selfcheck.rs`：suite=10 纯 BM25 态，词法 recall ≥ 0.9 + 改写 ≤ 0.1 + 同 seed 指标逐字节复现）。

**输出**：表格（缺省）或 `--json`（报告含 `suite/seed/adopt/mode/queries/corpus/vectors/k/subsets.{lexical,paraphrase,all}/scope_prefix_ok/probe_hits/dataset.{source,memories,queries,subsets,skipped_queries}`；`adopt` = M17 `--adopt` 值，缺省 0）。M19 起 `dataset` 溯源块披露数据集来源——synth 路径 `dataset.source="synth"`；`--dataset-file` 路径 `dataset.source=文件路径` 且 `suite="external"`、`seed=0`（文件路径/不适用语义收编进 dataset 块，suite 回归 synth 套件名语义），`dataset.subsets` = 数据集实际出现的子集名（首见序去重）。`scope-prefix sanity` 三态（M19 拆信号）：`OK`（探针有命中且全落 team 子树）/ `n/a (probe hits: 0)`（探针零命中——空命中 ≠ 越界泄漏，无从断言；仅外部数据集可能出现）/ `FAIL`（有越界命中，或 synth 路径探针零命中——四槽轮转保证有成员，零命中即异常）；`probe_hits` 字段披露探针命中数。`mode = embedding(<model>)` 时若 `vectors = 0`，说明嵌入端点未真正生效（add 内联嵌入失败），改写子集读数没有增益意义——表格模式会给出提示行。

**调优指南：用 eval 对比配置效果**

eval 的价值在于**同 seed、同数据、只变一个配置维度**的 A/B 对比。两个典型用法：

1. **embedding 有 / 无（混合检索值不值得开）**：

   ```bash
   lingtai eval --suite synth-zh-100 --seed 42 --json > /tmp/bm25.json
   lingtai eval --suite synth-zh-100 --seed 42 --json \
     --embedding-url http://127.0.0.1:11434/v1 --embedding-model bge-m3 > /tmp/hybrid.json
   ```

   对比两份 JSON 的 `subsets`：`lexical` 应基本持平（词法路径无回归），`paraphrase` 的 recall@k / MRR 差值即混合增益。若改写子集仍为 0，先看 `vectors` 是否为 0（嵌入端点未生效），再看部署日志的 `llm.embedding ready`。

2. **检索加权（`[search]` 的 w_r / w_c / τ）与 rrf_k**：eval 临时 serve 的 `[search]` 走缺省值（M12 校准落定 = 0.1/0/τ30 + k60），语料经异质化（confidence 0.4..0.9 + 部分记忆带 recency 访问信号）；CLI flag 面保持精简，加权 / rrf_k A/B 经环境变量 `LINGTAI_EVAL_EXTRA_TOML` 把改写过的配置段原样注入临时 serve：

   ```bash
   # 基线（缺省 0.1/0/τ30——recency 在位；真全关需 env 注入双 0）
   lingtai eval --suite synth-zh-100 --seed 42 --json > /tmp/w-off.json
   # 开加权（或 rrf_k）
   LINGTAI_EVAL_EXTRA_TOML=$'[search]\nrecency_weight = 0.1\nconfidence_weight = 0.1\n' \
     lingtai eval --suite synth-zh-100 --seed 42 --json > /tmp/w-on.json
   # 扫 rrf_k
   LINGTAI_EVAL_EXTRA_TOML=$'[search]\nrrf_k = 600\n' \
     lingtai eval --suite synth-zh-100 --seed 42 --json > /tmp/k600.json
   ```

   **M12 默认值校准实测表**（synth-zh-100 / seed 42 / 假嵌入端点混合态——模板对近邻向量，同端点可按 eval.rs 的 PARA_TEMPLATES 复刻；改写子集 = 加权读数面）。落定：**w_r=0.1 / w_c=0 / τ=30（惯性）/ rrf_k=60**。

   | w_r | w_c | k | 词法 R@5 | 词法 MRR | 改写 R@5 | 改写 MRR | 全量 MRR |
   |-----|-----|-----|---------|----------|----------|----------|----------|
   | 0 | 0 | 60 | **1.000** | **1.000** | **1.000** | 0.946 | **0.978** |
   | 0.1 | 0 | 60 | 0.933 | 0.942 | **1.000** | **0.967** | 0.952 |
   | 0.1 | 0.1 | 60 | 0.844 | 0.881 | **1.000** | 0.946 | 0.907 |
   | 0 | 0.1 | 60 | 0.839 | 0.868 | **1.000** | 0.929 | 0.892 |
   | 0.2 | 0.2 | 60 | 0.811 | 0.863 | **1.000** | 0.865 | 0.864 |
   | 0 | 0 | 1 | **1.000** | **1.000** | **1.000** | 0.950 | 0.980 |
   | 0 | 0 | 600 | **1.000** | **1.000** | **1.000** | 0.942 | 0.977 |
   | 0.2 | 0.2 | 1 | 0.906 | 0.825 | **1.000** | 0.975 | 0.885 |
   | 0.2 | 0.2 | 600 | 0.489 | 0.791 | 0.412 | 0.397 | 0.634 |

   取舍要点：① eval 全局最优是 0/0（每项指标最佳），但**冻结 accept-m5 §1** 验收「缺省 recency 加权在位」（启动日志 + 同分平手重排，w_r=0 即 FAIL）——冻结兼容域内取最优 **0.1/0**；② 伤害主要来自 w_c（confidence 因子把 RRF 共识序打散：0.1 即压词法 R@5 至 0.839），w_r=0.1 近乎无害（词法 R@5 −0.067，改写 MRR +0.021 在 seed 噪声内）；③ 权重全关下 k ∈ {1,60,600} 读数持平（±0.008），60 保留；④ **k × 权重交互**是 M11 终审所见「k=600 recall 塌陷」的真因——k 拉大压缩 RRF 分数带，权重杠杆相对放大（0.2/0.2 + k=600 改写 R@5 塌到 0.412）：调 k 时权重必须同屏看。

   判读口径：recall@k 对加权**不敏感是正常的**（加权只重排不扩召回，R-M5-3），要看的是 MRR 与小 k 档（R@5）的相对变化；纯 BM25 态下词法查询只命中 gold（语料按关键词干净构造），加权读数面是**混合检索态**。若改写子集 MRR 在加权开时反降，说明 w_r / w_c 压过了向量相似度本征序，回调（同一 env 变量注入再测）。坏 TOML 表现为临时 serve 启动失败（就绪超时，错误信息带 serve.log 尾部）。

   **扫参挂账（M32，spec §A3-2）**：「type 路由 A/B」（检索按 type 分层/加权——画像/知识块优先于情景细节）进 eval 扫参待办（复用 LOCOMO 通道与 M28 预热库基建）；有证据再议实施——M12 教训：无 eval 证据不动检索行为。消费方侧的轻量替代已落地为提示层约定（见「Claude Code 接入」A3-1）。

3. **recency 采纳 A/B（`--adopt N` 度量轨，M17）**：`--adopt` 之前的 recency 读数只有语料异质化的均匀底噪——每第 3 条记忆被 GET 刷 `last_accessed_at`（M11 起调参信号），两臂同在、gold 与非 gold 无差别，`recency_weight` 读不出定向差异。`lingtai eval --adopt <N>`（缺省 0 = 零漂移）在种子完成后、首条评测查询之前，对**每个查询 gold 集前 N 条**发 `GET /api/memories/{id}` 触服务端 touch（get 底账语义），给 gold 前缀注入定向行为历史，使 `[search]` recency 旋钮首次可在「gold 被访问过」的差异信号上 A/B；stderr 打一行 `adoption injected: X items (gold 前 N 条/查询)`，`--json` 报告新增 `adopt` 字段（既有键不变）。**纯 eval 度量轨**——生产零新旋钮，`recency_weight` 生产缺省沿 M12 校准 0.1 不动（R-M12-5 冻结兼容域；是否调整留矩阵数据说话）：

   ```bash
   # 采纳矩阵：recency_weight × {0, 0.1, 0.3}（× --adopt 1 vs 缺省 0 两臂）
   # 需真实 embedding 端点——recency 读数面是混合检索态
   for w in 0 0.1 0.3; do
     LINGTAI_EVAL_EXTRA_TOML=$'[search]\nrecency_weight = '"$w"$'\n' \
       lingtai eval --suite synth-zh-100 --seed 42 --adopt 1 --json \
       --embedding-url http://127.0.0.1:11434/v1 --embedding-model bge-m3 \
       > /tmp/adopt-w$w.json
   done
   ```

   饱和警示：N≥3 时本合成语料全量触达——每条记忆都是某查询的 gold（词法簇 3 条 = gold 全体、改写簇 2 条 = gold 全体），差异信号归零；`--adopt 1` 差异最大、`--adopt 2` 次之（仅词法第三成员留差异）。矩阵示例因此取 `--adopt 1`。

   判读注记：recency 衰减为天粒度（τ=30 天），单次 eval 内全部 touch 同落当日桶——差分信号是 gold 前缀条目（`--adopt N` 的前 N 条，N 的选取受上列饱和边界约束）`last_accessed_at` 的有/无（当日访问 exp(-Δ/τ) ≈ 1 满额加成 vs 无信号不加成）；语料异质化每第 3 条已 GET，是两臂同在的均匀底噪。

   通用法：**一次只动一个参数，同 seed 跑两轮，diff `--json` 输出**——这就是 eval 校准全部检索魔法数字的工作流。

**eval 执行效率（M28）：预热库复用 / warmup 收敛 / 播种并发 / thinking 关闭**

peer 会话效率诊断三慢因：①每臂全量重播种+重嵌入（嵌入与超参无关却臂臂重付）②播种/异质化/打分全 for-await 串行 ③LLM 臂每查询秒级调用。M28 四刀对应（spec §12.24）：

1. **`--data-dir <PATH>` 预热库跨臂复用**：目录存在且含可解析 `eval-seed-map.json` → 复用该库（stderr `reusing prebuilt store at <PATH> (N memories)`），**跳过播种/异质化/`--adopt` 三段**（ids 读自 seed-map——重复嵌入与播种开销整段消失）；目录不存在 → 建库播种后写 seed-map（`{"memories": N, "ids": [...]}`，`memories` 是建库数据集语料数指纹），跑完**不删**（缺省 tempdir 照删，零漂移）。

   ```bash
   # 首跑：建库播种（本臂照常评测，库与 seed-map 落盘）
   lingtai eval --suite synth-zh-100 --seed 42 --data-dir /tmp/eval-store --json > /tmp/arm-a.json
   # 后续各臂：先 cp -r 副本再分别指向（铁律，见下）
   cp -r /tmp/eval-store /tmp/eval-store-armB
   LINGTAI_EVAL_EXTRA_TOML=$'[search]\nrrf_k = 600\n' \
     lingtai eval --suite synth-zh-100 --seed 42 \
       --data-dir /tmp/eval-store-armB --json > /tmp/arm-b.json
   ```

   **铁律：多臂对比必须每臂 `cp -r` 副本**——每次检索命中都触发 `touch_accessed` 回写（M5-T1），共享同路径的臂会互相污染 recency 底账，A/B 读数不可比。**双守卫**（都明确报错退出）：seed-map 指纹不符（`memories` 数与当前数据集不符 = 换过 `--suite`/`--dataset-file` 而目录没换，重播会叠加语料、沿用会错位打分；同 suite 换 `--seed` 语料条数恒等（条数纯由 n 决定，seed 只选填充句），指纹与库实况双守卫都拦不住，会静默错位打分——换 seed 必须换目录）；库实况不符（`GET /api/stats` memories 数 ≠ seed-map 记录 = 删库留 map / 库损坏，复用会拿空库打全零报告）。播种路另有**空库守卫**：`--data-dir` 目录非空而无有效 seed-map（首跑崩溃残留）→ 拒绝重播防语料叠加。复用时 `--adopt N > 0` 打 stderr 提示跳过（`--adopt N skipped on prebuilt store (adoption needs fresh run)`——注入只在播种路有意义）。

   **边界**：复用不适用 recency A/B 轨——库内 `last_accessed_at`/`created_at` 是首跑时刻的，重放即时间戳漂移（`--adopt`/`recency_weight` 实验走缺省临时库每臂重播）；confidence 异质化同理跳过（`confidence_weight` 轨同理不适用）。

2. **`--warmup-secs <N>`（缺省 0 不等待）**：播种/复用完成后、首查询前，以 8 个均匀样本（scope 与播种 SCOPES 槽位对齐——缺省查询回落 `personal:default` 会恒读 0 边假收敛）轮询 `GET /api/graph` 汇总边数，5s 间隔，**连续两个间隔三读数持平 = converged**，或 N 秒上限 = timeout；stderr 一行 `warmup: edges=<total> waited=<secs> (converged|timeout)`；两态都继续评测（等待是收敛优化不是正确性前提）。图路实验（`graph_weight > 0` 的读数依赖 dream link pass 产边）配 `[llm.chat]` 时此旗标才有意义——无 LLM 恒 0 边立即收敛。

3. **播种/异质化并发 8**（tokio JoinSet 窗口；ids 按请求序归位保「ids ↔ 语料下标」映射，乱序归位有锁测试）；**打分循环保持串行**——检索命中的 recency 回写有时序性，跨臂可比性要求打分序列可复现，并发打分不可行（递延边界，已文档化在此）。

4. **`[llm.chat]` `enable_thinking`（M28 新键，缺省不发送零漂移）**：`enable_thinking = false` 时 chat 请求体追加 `"chat_template_kwargs": {"enable_thinking": false}`——omlx 网关 Qwen3 系思考模型的关思考开关。实测（omlx 网关）：**Qwen3.6-35B-A3B-4bit 关思考后 0.077s 出 content（11 token）vs qwen3.8-27b-4bit 秒级（10×+ 提速）**——旧结论「Qwen3.6 thinking 不可用」就此修正（当时不知有此开关）。eval LLM 臂（查询改写 / dream / 图路产边都吃 chat）经 `LINGTAI_EVAL_EXTRA_TOML` 注入整段：

   ```bash
   LINGTAI_EVAL_EXTRA_TOML=$'[llm.chat]\nbase_url = "http://127.0.0.1:8002/v1"\nmodel = "Qwen3.6-35B-A3B-4bit"\nenable_thinking = false\n' \
     lingtai eval --suite synth-zh-100 --seed 42 \
       --data-dir /tmp/eval-store-llm --warmup-secs 60 --json > /tmp/arm-llm.json
   ```

   注：边产自 dream link pass——需 `[llm.embedding]` 在场（无 embedder 整级 skip，spec §12.17；缺省 eval serve 无任何 LLM 段时恒 0 边、warmup 三读数持平即收敛），chat 在场 LLM 确认边、缺席降级规则边（weight 0.5）。`[llm.chat]` 注入 + 预热库 + `--warmup-secs` 组合即图路实验工作流（`graph_weight` 经同款 env 注入）；查询改写臂（`[search] query_rewrite`）注入本段即吃关思考提速。

### 外部基准数据集（M19：公开基准对齐，`--dataset-file`）

eval 支持外部基准数据集（LOCOMO / LongMemEval 形态）——检索质量首次有**外部锚点**：synth 套件是构造数据、考相对回归；公开基准的读数可与论文/他人方案横比。v1 口径 = **检索对齐**（gold 证据召回的 recall@k / MRR）；答案生成评分自 M29 起可选叠加（`--qa-judge`，见下节「QA-judge 评测层」）。

```bash
lingtai eval --dataset-file <path.json> --k 3,5 --json
# 与 --suite 互斥（同给报错）；缺省两不给 = synth-zh-100（零漂移）
```

- **文件 schema（单 JSON；确定性校验——重复 memory id / 悬空 gold / 空 gold / 坏 JSON 均带索引或行列位置报错，非法数据不进管线）**：`{"memories":[{"id","title?","body","tags?"}],"queries":[{"q","gold":[memory-id],"subset?","answer?"}]}`。gold 引用 memory id（加载时映射成语料下标，与 synth 走同一评测管线）；`answer`（M29 起，可选）= 参考答案，`--qa-judge` 判分锚（convert_bench 已透传 LOCOMO；缺键 = 无 QA 读数，旗标开才要求）；`--k`/`--json`/`--adopt`/`LINGTAI_EVAL_EXTRA_TOML`/`--embedding-*` 对外部数据集同样生效；subset 缺省 `all`，自定义子集名（如 LOCOMO 的 multi-hop）只计入 `all` 分列——词法/改写二分是 synth 专属构造，不套用外部基准。
- **报告溯源**：此路径 `dataset.source=文件路径`、`suite="external"`、`seed=0`；`scope-prefix sanity` 只断「有命中时无越界」——外部集探针（首条**可执行**查询 + `team:*` 前缀）零命中时报 `n/a (probe hits: 0)`，不误报 FAIL（synth 路径仍含非空断言，见本节「输出」段三态说明）。
- **单查询 400 skip（查询语法类）**：自然英语问句含 `10:30` 等冒号时间时，tantivy QueryParser 按 `字段:值` 解析 → `GET /api/search` 400。此类**单查询失败降级为 skip+计数**（与转换器「不造假」哲学同构：不虚构零分读数、也不整体中止无报告）——报告 `dataset.skipped_queries` 计数 + stderr 一行汇总（首条示例截断），跳过项不进 recall/MRR 分母；表格模式同步给提示行。降级面最小：**仅 400 一类**，连接错 / 5xx 等其余失败仍硬中断（eval 自起 serve，5xx = 自身缺陷，静默吞掉反而掩盖回归）。synth 查询恒安全（`skipped_queries` 恒 0），该机制读数只出现在外部数据集路径。

**LOCOMO 基线读数（2026-11-21 实跑，bge-m3 端点 + 混合检索态）**：5882 记忆库 / 1650 评测查询（323 语法类 skip）——**MRR 0.4274 / recall@5 0.5181 / recall@20 0.7157**；scope 探针零越界。归因三臂：纯 BM25 臂 MRR 0.2963 / r@5 0.3579（词法失配弱信号），**混合+reranker 臂 MRR 0.6403 / r@5 0.6820（精排 +49.8% MRR——最大提升杠杆，r@20 持平证窗外天花板）**；reranker 生产配置见 `[llm.reranker]`（M26 起双形态）——该臂 A 组实验经适配代理桥接 cohere 端点取得，**Cohere 形态直连与适配代理逐位复现（M26 实证：r@5 / r@20 / MRR delta=0.00e+00）**，直连路径语义等价、代理可退役。附：`--adopt` 采纳轨在两基准均零差异（synth 结构性饱和 + LOCOMO 会话内 gold 密度抵消——度量轨需 gold 稀疏语料）；`[search] recency_weight` 0.3 vs 0 基线噪声级差异（M12 生产缺省 0.1 维持实证背书）。

**QA-judge 首读数（2026-11-22 实跑，`--qa-judge`，judge_model=Qwen3.6-35B-A3B-4bit——同模型自评局限，跨 judge 模型不可直接横比）**：同库同 seed 三臂，n=1297（1529 有 answer − 232 HTTP 400 类 skip）、judge_parse_fail=0——**BM25 单路 28.2%（检索消融臂）/ 混合基线 42.6% / 混合+reranker 52.8%（精排 +10.3 点 QA——检索面最大杠杆在 QA 面复现）**；检索读数三臂均复现上段基线（噪声级差）。业界对照：Mem0 论文 LOCOMO LLM-judge base 66.9% / graph 68.4%（judge 模型与本文不同）；第三方复现 Mem0 50% 出头——lingtai 52.8% 落第三方复现区间。QA 面对检索质量弹性显著（检索 MRR +44% → QA +14.4 点；精排 MRR +49.8% → QA +10.3 点）。

**Temporal 实验四臂（2026-11-22 实跑，M33）**：同库同 seed 四臂（base / ctx〔`--qa-context-date` 生成上下文日期前缀〕/ rr〔`[search] rerank_context = "meta"` 精排时间上下文〕/ both）——全量 52.58-52.81%（±0.2 点噪声带）、**cat2（temporal 类，n=283）24.38% → 23.32-24.03%（三变体臂全部不升反微降）**：temporal 低成本补法在 QA 面判负（信号阈值 2 点的 1/10）。**机制解释**：库内 5882 条记忆 `modified_at` 全为播种日（同一天）——日期前缀是常数零信息量；cat2 全类最低（24% vs cat4 72%）是结构性短板，修复需事件时间进记忆体（Zep 双时间轴/Graphiti valid_at 领域——图 2.0 重议的判据面+1），排序/上下文级补法已排除。读数注意：日期前缀给的是回写时刻（modified_at）非事件时刻——语义语料有真实事件时间分布时该实验需重跑。

**真实语料基准 + temporal 判负推翻（2026-11-22 采集/23 重跑实跑，M35——M33「读数注意」的重跑兑现）**：语料 = lingtai 自举开发流水线真实产物（8 会话 348MB → 347 段脱敏 transcripts，时间保真 11-15~22 → **dream 全链跑真**四层产出：库 1342 行 = episodic 1322〔1227 active + 95 archived〕/ semantic 11 / user 7 + feedback 2，个人/团队画像另存非 memories 行）；时间源已修正为**事件时间**（`lt:t:` 指针回溯 transcript `at`，非 `modified_at`）。同库同 seed 四臂（M33 同协议，n=238，judge=Qwen3.6-35B-A3B-4bit 同模型自评，**dream 调度真关**〔`schedule_secs = 0`——终审修复 F-1 后才是合法 off 值，修复前 `0` 被 `.max(1)` 钳成 1 秒 tick 致库漂移，首跑读数作废重跑；四臂终点库数 1342 不变实证静止〕）：

| 臂 | r@5 | MRR | QA 总分 | temporal(n=65) | fact(n=133) | cross(n=40) |
|---|---|---|---|---|---|---|
| base | .866 | .822 | 71.8% | 69.2% | 78.2% | 55.0% |
| ctx | .866 | .822 | 73.1% | 72.3%（+3.1） | 76.7% | 62.5% |
| rr | .912 | .914 | 75.2% | 75.4%（+6.2） | 76.7% | 70.0% |
| both | .912 | .914 | **75.2%** | **73.8%（+4.6）** | 75.9% | **75.0%** |

**M33 判负推翻**：temporal 分项三变体全正增量且全超 2 点信号阈值——「常数零信息量」系 LOCOMO 语义语料同日播种的失真，真实事件时间分布下日期前缀/精排时间上下文携带真信息；cross-topic 受益最大（both +20 点：时间锚区分不同期同主题事件）；reranker 检索杠杆在高基线复现（MRR +11.2%）。事件时间回溯覆盖 98%+（ctx 18/both 19 无日期命中，stderr 计数不静默）。脚注：temporal 为宽口径（严格时间表述仅 ~5 条，余为里程碑序语义——开发语料时间轴本就是里程碑形，构成数字见 SDD 台账）；gold 面 379 次引用（cross 80 / fact 220 / temporal 79）/ 294 唯一 id **全 episodic+active**——type 路由 A3-2 载体局限记录；同源自举语料 + 同模型 judge 亲和局限（跨语料泛化 ERP 第二源接入后复核）。复现：`scripts/devlog-bootstrap.sh` 全链 + `generate_devqa` 产 /tmp/devqa.json + M33 同款四臂评测（产物 /tmp/devt2-*.json；首跑漂移版 /tmp/devt-*.json 留作对照）。

**Type 路由终局四臂（2026-11-23 实跑，M36——A3/A3-2 兑现：四层记忆 spec §A3「分层检索路由」降级实验项的证据闭环）**：dev 库 + devqa2（265 queries 含高层任务面新 subset profile〔gold 限 user+feedback〕/ knowledge〔限 semantic〕——修 M35 gold 全 episodic 载体局限），四臂同库同 seed（judge=Qwen3.6-35B-A3B-4bit，dream 真关静止门过）：

| 臂 | MRR | QA 总 | profile(15) | knowledge(11) | temporal(64) | fact(133) | cross(40) |
|---|---|---|---|---|---|---|---|
| base | .813 | 76.0% | 80.0% | 90.9% | 87.5% | 78.2% | 45.0% |
| tws（加权×1.5） | .751 | 76.4% | **100%（+20）** | 90.9% | 89.1% | 78.2% | 37.5% |
| twl（×3.0） | .703 | 76.4% | **100%（+20）** | 90.9% | 87.5% | 77.4% | 42.5% |
| ly（消费分层） | .817 | 66.2% | 93.3% | **100%（+9.1）** | 75.0% | 69.9% | 20.0% |

**A3 终局裁定**：①**服务端温和加权（`[search.type_weights]` ×1.5 档）是唯一净收益形态**——画像面 +20 点大赚 + 事实面稳（fact ±0，检索 MRR -7.6% 未传导 QA）+ 代价集中 cross（-7.5，n=40 小样本 3 条）——**不进生产缺单**（缺省 identity 零漂移不变），画像/偏好密集负载可开；②强加权（×3.0）无边际收益（profile 饱和后 cross/temporal 仍伤）判负；③**A3-1 消费层两步分层调用判负**——高层小赚（+9.1/+13.3）远不抵事实面大伤（总分 -9.8、cross -25、temporal -12.5：前置 6 条高层挤占主路证据位）——「会话启动先查画像/知识块」的提示层建议不再推荐落地；④knowledge 面加权无信号（库内 semantic 仅 11 条，检索本就易盖住——载体规模局限）。脚注：高层 subset 小样本（11/15）方差大、单 dataset 单 judge 同源自举语料（R-M36-2：QA 面判负 ≠ 冷启动场景无价值——任务面未覆盖）；矩阵首轮跑于旧 release 二进制作废重跑（评测前 rebuild + 旗标验证教训记档）。产物 /tmp/devt4-*.json + /tmp/devqa2.json。

**两基准转换（离线一次性，转换脚本零网络；数据源与镜像细节见脚本文件头注释）**：

```bash
cargo run -p lingtai-cli --example convert_bench -- locomo <locomo10.json> <out.json>
cargo run -p lingtai-cli --example convert_bench -- longmemeval <longmemeval_oracle.json> <out.json>
lingtai eval --dataset-file <out.json> --k 3,5 --json
```

- **LOCOMO**（ACL 2024）：官方 `data/locomo10.json`（GitHub `snap-research/locomo`；schema 已对照实测核对）——会话轮次 → memory（id 锚 `dia_id`），QA evidence → gold（无证据/悬空引用跳过并计数，**不造假 gold**）；category → subset（1=multi-hop、5=adversarial 官方代码消歧，2/3/4 保守记 cat2/3/4）。真实 locomo10.json 全量离线转换——**转换器级对账（非 eval 实跑）**：5882 memories / 1973 queries（跳过 13 条无证据/悬空，与原始 1986 QA 对账吻合）。
- **LongMemEval**（ICLR 2025）：HF `xiaowu0162/longmemeval-cleaned`——gold 优先轮级 `has_answer: true` 证据（官方明示的 turn-level recall 锚点），退化为证据会话全部轮；两者皆无（abstention 题）跳过计数。**schema 对照官方仓库 README「Dataset Format」编写，官方样本未实测**（本机 HF 直连不可达——真数据实跑见下「人工待办」）。
- **会话级退化 gold 的 recall 上限注记**：无轮级证据的 LongMemEval 题目 gold = 证据会话**全部轮次**（可达数十条），recall@k 分子受 `min(k, |gold|)` 钳制——|gold|=30 时 recall@5 上限 5/30≈0.17，读数低是 gold 粒度使然、不是检索差；跨方案对比必须同 gold 粒度横比（轮级 `has_answer` 优先正是为尽量规避此退化）。
- 转换脚本单测：`cargo test -p lingtai-cli --examples`（cargo 对 example 目标裸 `cargo test` 只编译不执行——单独命令进门，M19 起为验证必跑项）；**M42 起全量验证固化入口为 `scripts/test-all.sh`**——四段 fail-fast：workspace 双 DSN 测试（`--all-targets` 口径，997/0 基线）+ example 单测独立段 + clippy `-D warnings` + fmt --check，输出全程落 `target/test-all.log` 并以显式 EXIT 标记行收尾（后台静默终止可察觉）；双 DSN 缺省指向本机双容器矩阵（15432/15433/15434/17687），沿既有 `LINGTAI_TEST_*` 环境变量名可覆盖。

**真基线实跑（人工待办——网络不可控，不进 CI）**：

```bash
# 1) 下载数据（HF 直连不可达时走镜像：export HF_ENDPOINT=https://hf-mirror.com，
#    或把 huggingface.co 域名直接替换为 hf-mirror.com）
#    LOCOMO:     https://github.com/snap-research/locomo  -> data/locomo10.json
#    LongMemEval: https://huggingface.co/datasets/xiaowu0162/longmemeval-cleaned
#                 -> longmemeval_oracle.json
# 2) 转换（上节命令）   3) 跑基线：
lingtai eval --dataset-file locomo.json      --k 3,5,10 --json > /tmp/locomo-bm25.json
lingtai eval --dataset-file longmemeval.json --k 3,5,10 --json > /tmp/lme-bm25.json
```

两基准的基线数字（纯 BM25 / 混合检索两态）待人工实跑后补记于此。补数字时须并注两条读数语义边界（口径差，非检索缺陷）：

- **会话级退化 gold 的 recall 上限**（见上节注记）：LongMemEval 无轮级证据题目 gold = 整会话全部轮，recall@k 受 `min(k, |gold|)` 钳制。
- **英文语料大小写敏感**：索引 jieba 分词无 LowerCaser，问句句首 `What` 对正文小写 `what` 不命中——英文基准横比读数系统性偏低；与其他方案（多数做了大小写归一）对比时须意识到这一口径差。

### QA-judge 评测层（M29：`--qa-judge`，LLM-as-judge 读数）

M19 外部基准的 v1 口径是检索对齐（gold 证据召回）；`--qa-judge` 在检索打分之上叠加**答案生成评分**（LLM-as-judge——业界 Mem0/Zep 的 QA 口径）：检索 top-5 命中（title+body）拼上下文 → chat 生成简答 → judge 严格输出 0/1 打分。报告 additive 新增 `qa_judge` 块（旗标关 = 键不出现，缺省报告逐字节零漂移）：

```json
"qa_judge": { "score": 0.62, "n": 1327, "judge_parse_fail": 3, "judge_model": "Qwen3.6-35B-A3B-4bit" }
```

- **链路语义**：每查询 **2 次 LLM 调用**（生成 `max_tokens=256` + judge `max_tokens=8`——judge prompt 要求严格只输出 `0`/`1` 单字符；非法输出按 0 分计 + `judge_parse_fail` 计数，不剔分母——宽解析会把模型发挥当读数）；上下文 = 检索命中前 **5** 条（`QA_CONTEXT_TOP=5`）的 title+body；两类查询**不进 QA 分母**——HTTP 400 语法类 skip 与缺 answer（见下条；`n` = 实际进链查询数）；chat 调用失败硬中断（配置性失败不静默记 0 毒化读数）；进度每 100 查询打一行 stderr（`qa-judge: N/M done`，stdout 数据通道不受影响）。`--k` 最大值 < 5 时 QA 上下文随之收窄（stderr 提示行 `note: --k max < 5 → QA context narrowed to <N> hits`）。
- **answer 依赖**：数据集 queries 需带 `answer` 字段（参考答案）——LOCOMO 的 `convert_bench` 已透传（String 原样；**整数形态归一为字符串**——原始实测 6 条如年份 `2022`；bool/null/无键 = 无 answer，产物键不出现）；synth 套件不产 answer。**部分缺失 → 该查询跳过 QA 链**（不进 QA 分母、chat 零调用，检索打分照常）+ stderr 一行计数（`qa-judge: N queries skipped (no answer)`）——LOCOMO 444 条 adversarial 类无 answer 属数据本性；**有效 answer 为 0**（全缺/全空白）才在播种前明确报错（不跑评测）。LongMemEval 分支暂不透传 answer（brief 范围只接 LOCOMO）。
- **chat 配置源**：`LINGTAI_EVAL_EXTRA_TOML` 的 `[llm.chat]` 段——与被测 serve **同一份注入**（eval 进程内解析同一字符串，零新 env）；无 env / 无 chat 段 / 坏 TOML 都明确报错（文案带配置指引）。`enable_thinking = false` 用法见上「eval 执行效率」段（Qwen3.6-35B-A3B 实测 0.077s/次——1650 查询 × 2 调用的量级前提）。
- **同模型局限（读数必读）**：生成器与 judge **共用同一 `[llm.chat]` 端点**——自评偏差已知（同模型倾向认可自己的生成风格），QA 分读数**必须带 `judge_model` 限定引用**（`judge_model` 键即为此留的溯源位）。独立 judge 模型是未来配置扩展（如 EXTRA_TOML 另立 `[llm.judge]` 段），非当前承诺。
- **业界口径对齐**：Mem0 论文 LOCOMO LLM-judge **66.9%**（graph 68.4%）——第三方复现 50% 出头、judge 模型不一致的批评在案（arXiv:2504.19413）；Zep 主基准是 DMR/LongMemEval 而**非 LOCOMO**（arXiv:2501.13956，其 temporal-reasoning 分项即 QA 分口径）。**lingtai QA 分与 Mem0 同口径可横比**（检索→生成→judge 0/1）；读数需带 `judge_model` 限定——跨 judge 模型的数字不可直接对比（Mem0 论文读数本身的 judge 模型限定同样适用）。

用法（LOCOMO 带 answer 重转换 + QA 臂）：

```bash
# 1) 重转换（M19 时期的旧产物无 answer 键——M29 起转换器透传；加载器向后
#    兼容旧产物，仅 --qa-judge 需要 answer）
cargo run -p lingtai-cli --example convert_bench -- locomo <locomo10.json> /tmp/locomo.json
# 2) QA 臂（混合检索 + chat 生成/判分；--data-dir 预热库复用 / --warmup-secs 照常可用）
LINGTAI_EVAL_EXTRA_TOML=$'[llm.chat]\nbase_url = "http://127.0.0.1:8002/v1"\nmodel = "Qwen3.6-35B-A3B-4bit"\nenable_thinking = false\n\n[llm.embedding]\nbase_url = "http://127.0.0.1:11434/v1"\nmodel = "bge-m3"\n' \
  lingtai eval --dataset-file /tmp/locomo.json --k 3,5,20 --qa-judge --json > /tmp/locomo-qa.json
```

## 运营统计（M7）

serve 提供只读统计面（运维/验收用，零配置零 JS）：

- **`GET /api/stats`**（M7 起 wire 唯一新增端点，只读、携带 `x-lingtai-storage` 头）：`memories` 总数与 `by_type`/`by_status` 分布（单条聚合查询，SQLite `json_group_object` / PG `jsonb_object_agg` 各取原生写法，双后端等价）、`transcripts` / `vectors` 行数、`dream` 五级（encode/audit/upgrade/merge/decay——键集为 accept-m7 冻结断言；M12 画像级与 M21 链接级不进本段，其 `dream.profile` / `dream.link` 事件经 `events_tail` 与 events 表回放可见）各自**最新一条**报告 payload（裁定 R-M7-3：从 events 表回放，单一事实源，不另存状态；该级从未落事件 → `null`）、`events_tail` 最近 20 条事件 `{kind, actor, at}`（最新在前）。
- **UI `/stats`**（顶部导航"统计"）：同一数据的零 JS 页面——计数分布表、dream 五级最新报告（pretty JSON）、最近事件表；所有动态文本经 `html_escape`。

## M1 验收口径

自动验收（四段全绿输出 `ALL PASS`、退出码 0；失败信息带段落名）：

```bash
bash scripts/accept-m1.sh
```

脚本覆盖（固定使用 18420/8421 端口与 mktemp 临时数据目录，不触碰 `./data`）：

1. **双客户端共享**：`serve` 起库 → A 机 `lingtai save` → A/B 机（不同 cwd）`lingtai search`、`lingtai get`、REST `/api/index?scope=` 均命中，Web UI 首页/详情页 200；
2. **MCP http（serve）**：`/mcp` `initialize` → `notifications/initialized` → `tools/call mem_search` 命中（rmcp 0.6.4 stateful 模式实测协议，需 accept 双类型头与会话 id）；
3. **本地网关**：`lingtai local` 起 stdio MCP + `127.0.0.1:8421` http 反代，经反代完成同样 MCP 流程命中；
4. **export + 备份恢复**：`lingtai export` 产出 `personal/hjx/memories/<id>.md`；取最新快照覆盖 `lingtai.db`（先清 WAL/SHM）重启 serve 后 `/api/memories/<id>` 读回验收条目。

人工验收清单：

- [x] `echo '<initialize JSON-RPC>' | lingtai local` stdio 握手成功（2026-11-15 本机实测：返回 `serverInfo.name = "lingtai"`，补发 `notifications/initialized` 后干净退出 0）
- [ ] 会话结束后 transcripts 表新增一行（**待部署环境验证**：需 Claude Code 实机 SessionEnd hook（hook 名即 `SessionEnd`，见 `settings.example.json`）触发 `/api/capture`，见 `integrations/claude-code/`）
- [x] 浏览器 `http://127.0.0.1:18420/` 搜索/详情可用（2026-11-15 本机实测：脚本第 1 段对 UI 首页与详情页断言 200）
- [ ] Claude Code 新会话注入与 `mem_search`（**待部署环境验证**：按上文接入步骤配置 MCP server 与 SessionStart hook 后实机确认）

脚本 4 段 + 本机清单 2 项通过 = **代码就绪**；spec §10 的 M1 判定标准（两台真实电脑的 Claude Code 注入同一索引 + Cursor 经网关 `mem_search` + transcripts 落库）在剩余 2 个部署环境清单项完成前保持 **OPEN**。

## M2 验收口径

自动验收（四段全绿输出 `ALL PASS`、退出码 0；失败信息带段落名；serve 与假 LLM stub 均用随机端口（空闲预检 + 冲突换端口重试），mktemp 数据目录，不触碰 `./data`）：

```bash
bash scripts/accept-m2.sh
```

四段与 spec §10 M2 验收四条的映射（**「四类工具同库读写」**由 MCP/REST/UI/gen 四类消费方共同覆盖：MCP 走 `accept-m1.sh` 的 `mem_search` 同库命中，REST 为本脚本第 1/2 段的 curl 读写，UI 为第 2 段的表单裁决，gen 为第 3 段的 CLI 只读消费）：

| spec §10 M2 验收条 | 脚本段 | 关键断言 |
|---|---|---|
| T+1 管道：会话底账上传后离线提炼为记忆 | 1) T+1 管道 | python3 假 LLM stub（R-M2-13，固定回执的 `/chat/completions`）+ `[dream] schedule_secs=1` → `POST /api/capture` 归档一条 transcript → ≥2 轮调度后 `GET /api/memories?type=episodic&status=pending` 含 stub 固定标题，且 sources 带 `lt:t:<machine>:<date>:<id>` 指针 |
| 审核闭环：pending/conflict 的人工裁决 | 2) 审核闭环 | `POST /api/memories/{id}/status` 批准 → `/review` 不再含其 id；同端点造 conflict → `/review` 矛盾段含 → `POST /ui/memories/{id}/status`（表单 status=active）裁决 → 详情页显示 active |
| 四类工具同库读写（MCP/REST/UI/gen） | 1–3 段联合（见上注） | 第 3 段收口：CLI `save` 语义规则 + REST 批准后 `lingtai gen --target agents-md` 从同一库产出，文件含该条标题与 `> 来源: <id>`（gen 只收 active 的 semantic/procedural，第 2 段的 episodic 梦稿按设计不入规则文件） |
| watch 跨机同步：auto memory 双向同步 | 4) watch 同步 | tempdir A 预写 `memories/x.md` → `lingtai watch` 初始对齐 push（服务端出现 `lt:file:memories/x.md` 的 active 条目）→ B 机 watch 初始对齐 pull → 两侧文件逐字节一致（R-M2-14：只靠初始对齐，不依赖 notify 事件；watch 以固定时长截停） |

人工验收清单：

- [ ] 两台真机 watch 对同步步步验证（**待部署环境验证**）：A/B 两台机器各自 `lingtai watch` 指向同一 serve 与 scope；A 机在 auto memory 目录新增/修改 `memories/*.md` → B 机在一个 pull 周期（缺省 30s）内出现同内容文件；反向亦然。同时复核两条边界：本地删除不传播到对端（README 上文「删除不传播」）；一端离线期间的旧文件在恢复后不得覆盖对端已推送的新内容（时间新者胜）。
- [ ] reranker 形状探测结果回填（**待内网探测**）：内网 rerank 服务形状 = ______。已实现双形态（M26）：TEI `/rerank`（`{query, texts}` → `[{index, score}]`）与 Cohere 形态（`{model?, query, documents}` → `{results:[{index, relevance_score}]}`），经 `[llm.reranker] format` 显式指定（不自动探测）；Jina 等其他形状仍 **defer**——不配置该段即不精排，不阻塞 M2 验收。
- [ ] 内网 vLLM / Embedding 真实配置示例（**待部署环境回填**）：`[llm.chat]`（vLLM OpenAI 兼容端点，如 `base_url = "http://<内网地址>:8000/v1"` + `model = "<部署模型名>"`）与 `[llm.embedding]`（同款形状）在真机连通后的实测值回填：______。配置生效判据：serve 启动日志出现 `llm.chat ready` / `llm.embedding ready`，dream 调度器启动并在有 transcripts 后产出 pending 记忆。

脚本 4 段全绿 = **代码就绪**；spec §10 的 M2 判定标准在上述 3 个部署环境清单项完成前保持 **OPEN**。

## M3 验收口径（双后端存储抽象）

自动验收三段（全绿输出 `ALL PASS`、退出码 0；失败信息带段落名；serve 随机端口 + mktemp 数据目录，PG 段自建 `lingtai_accept_<pid>` 独立库并自清——库/进程/临时目录零残留）：

```bash
# PG 段可选：挂 LINGTAI_ACCEPT_PG_DSN（独立于 cargo 测试的 LINGTAI_TEST_PG_DSN，
# 验收自建独立库，不碰共享测试库）；未设只 SKIP 不 FAIL（R-M3-4）。
# M16（R-M16-2 修订）：目标环境为带 pg_search 的 PG 服务端——2026-11-24 起
# 指向单容器三库矩阵的 lingtai-pg17-all @15436（PG17 三合一，缺省 bm25 配置
# = 真实缺省 pg_search 主路径）。
# tantivy 逃生舱路径由 cargo 测试矩阵承载（15436/lingtai_tantivy 库，
# LINGTAI_TEST_PG_DSN），验收脚本不再覆盖。
export LINGTAI_ACCEPT_PG_DSN='postgres://lingtai:lingtai@127.0.0.1:15436/lingtai_test'
bash scripts/accept-m3.sh
```

| 脚本段 | 覆盖 | 关键断言 |
|---|---|---|
| A) sqlite 后端（永远跑） | 存储抽象不回归：显式 `backend = "sqlite"` 下核心链原样成立 | 启动能力日志 `storage=sqlite vectors=sqlite-vec`；save→search 命中→PATCH 编辑→status 批准→gen AGENTS.md 含条目（标题 + `> 来源: <id>`）→快照 `backups/lingtai-*.db` 存在 |
| B) PG 后端（env 门控） | StoreBackend 的 PG 实现走同一 wire（R-M3-4/7）；M16 起 pg_search 主路径 | 脚本自建 `lingtai_accept_<pid>` 库 + `CREATE EXTENSION vector`（pg_search 扩展与 bm25 索引由 serve 连接侧自建，migration v9），`backend = "postgres"`（**bm25_backend 不写 = 缺省 pg_search**，R-M16-2）起 serve（能力日志 `storage=postgres vectors=pgvector`）→ **与段 A 完全相同的断言序列**（search 命中为集合级口径——R-M16-3：跨后端不比 BM25 排序/分数）→ 快照产物 `backups/lingtai-*.dump` 非空 → **灾备冒烟**（M16 追加项 7）：pg_dump 产物 pg_restore 进全新库 → 起 serve connect → `/api/search` 命中核心链条目（bm25 通道在恢复库上工作；pg_dump/pg_restore 缺失仅这两断言 SKIP 提示，同时核对启动日志的「快照不可用」warn）；收尾 `DROP DATABASE ... WITH (FORCE)` |
| C) 两后端等价抽检 | 同输入序列两库行为一致 | 3 条不同 type 记忆各自 status 流转（semantic 批准 / procedural 批准→矛盾→裁决 / feedback 批准→归档）+ 一次 PATCH 编辑，分别打两库 → `GET /api/memories/{id}` 响应逐字段一致（id/时间戳除外——两库各自生成 ULID 与写入时刻，且 PG 微秒/SQLite 纳秒精度差）；scope 列表归一化后集合一致 |

人工验收清单（真 PG 服务器部署项；本机容器路径已由脚本 B/C 段覆盖）：

- [ ] 真 PG 服务器部署（**待部署环境验证**）：按「PostgreSQL 团队部署」节三形态之一部署（paradedb 官方镜像 / deb+rpm+pkg / 托管 PG 逃生舱）→ 建库与专用角色（角色需 CREATEDB 或由 DBA 预建库）→ 拷贝 `config.server.example.toml` 改 dsn → `lingtai serve --config` 启动 → 确认启动日志出现 `storage=postgres vectors=pgvector`（需 `-l info`）。
- [ ] pgvector 扩展安装（R-M3-3 前提）：Debian/Ubuntu `apt install postgresql-16-pgvector`，或直接用 `pgvector/pgvector:pg16` 镜像（paradedb 镜像自带两者）；连接角色有 `CREATE EXTENSION` 权限或 DBA 预建 `CREATE EXTENSION vector`——服务端缺失时 serve 启动明确报错，不降级。
- [ ] pg_search 扩展安装（M16 前提，缺省 `bm25_backend="pg_search"` 时）：pg_search ≥ 0.25 且 `shared_preload_libraries = 'pg_search'`（paradedb 官方镜像预配；既有 PG 装 deb/rpm/pkg 后改 postgresql.conf 重启）——缺失或版本过旧时 serve 启动明确报错（附三形态部署指引），不降级；无法 preload 的托管 PG 设 `bm25_backend = "tantivy"` 逃生舱。详见「PostgreSQL 团队部署」节。
- [ ] pg_dump 前提（快照）：部署机 PATH 有 pg_dump 且版本不低于服务端大版本（`apt install postgresql-client`；macOS `brew install libpq` 后把 `/opt/homebrew/opt/libpq/bin` 加入 PATH，或设 `PG_DUMP_BIN` 指路）。缺失仅快照不可用：启动单次 warn + 备份循环逐轮跳过，读写检索不受影响。pg_search 形态库的恢复目标库还须具备 pg_search + preload（见「PostgreSQL 团队部署」节灾备口径）。
- [ ] HNSW/dims 换模型重建向量表：换不同维度的嵌入模型时——先停 serve → PG 侧 `DROP TABLE memory_vectors`（HNSW 索引随表消亡）、sqlite 侧删 `mem_vec` → `[llm.embedding] dims` 改为新模型输出维度 → 重启 serve（M4-A1 自愈：检测到表缺失但版本已记账 → info 日志 + 按新 dims 补建空表与 HNSW 索引）→ `lingtai embed` 全量回填（幂等）。维度在开库时固定，查询向量不符明确报错（R-M3-6）。
- [ ] `lingtai embed` 回填实测：重建向量表后执行 `lingtai embed`，确认缺向量行补齐、混合检索恢复向量路召回。

脚本 A 段全绿 +（env 设时）B/C 段全绿 = **代码就绪**；真 PG 服务器部署清单项在完成前保持 **OPEN**。

## M5 验收口径（检索加权与 dream 升级/归并）

自动验收四段（全绿输出 `ALL PASS`、退出码 0；任一失败立即退出且信息带段落名；serve 与假 LLM stub 均用随机端口（空闲预检 + 冲突换端口重试）+ mktemp 数据目录，不触碰 `./data`；裁定 R-M5-8：sqlite 单后端即可——双后端等价已由 accept-m3 锁定，不设 PG 段）：

```bash
bash scripts/accept-m5.sh
```

stub 按 system prompt 分派四种固定回执（编码器/审计员/升格器/归并器；归并器按两条正文是否均含 `m5merge` 锚点判等价——脚本里只有归并链造的等价对含该锚点，其余近邻对一律判不等价）；`[search]` 三键与 `[dream]` `upgrade_scan`/`merge_scan` 全部吃缺省值（M12 校准后缺省加权 0.1/0/τ30——recency 因子在位（§1 的重排与日志断言依赖它）、confidence 因子退役；升级窗口 2000、归并窗口 1000）——验收的就是缺省行为；`audit_sample = 0`（纠错级不掺和本脚本）。

| 脚本段 | 覆盖 | 关键断言 |
|---|---|---|
| 1) 加权检索 | M5-T1：同分平手被 recency 信号重排 | 两条等长同构正文（仅甲/乙一字差）的语义记忆 BM25 精确平手；批准后只 get 触后入者（单条读取顺带刷新 `last_accessed_at`），先入者从未访问（NULL = 无 recency 信号）→ `/api/search` 缺省温和权重下刚访问者反超排前；启动日志含 `search weighting enabled`（缺省温和启用在位） |
| 2) 升级链 | M5-T2：跨场景 episodic → 语义升格全链（M30 自动批准改版） | 两个不同 session 各归档一条 transcript（同机跨场景）→ encode 产出两条 **active** episodic（`lt:t:` 指针，M30 直批）→ 升级级聚类（BM25 互近邻退化路径）+ LLM 判 upgrade → semantic 提议**直接 active**（confidence 0.6、sources=成员 `lt:e:` 指针）+ **同轮对账归档两原件**（版本链 reason `upgraded to <semantic_id>`）+ `memories.approved` 事件（pipeline=upgrade）→ `lingtai gen` 产物含新规则标题与来源 id |
| 3) 归并链 | M5-T3：等价对自动归并（M30 等价即并改版） | 两条近同义语料批准后 → 归并级 LLM 判 equivalent → **早入者 C 自动归档**（reason `merge: superseded by D`，版本链快照可回滚）、后入者 D 保持 active、`dream.merge` 事件 `merged=1`——无 conflict 队列/人工终审环节 |
| 4) 幂等重跑 | 两级重扫零新建 | 记录全库 `(id,status)` 快照 → dream 再空转 ≥3 轮（无新 transcript、升级窗口无 active episodic、剩余近邻对全为 near_miss）→ 快照逐位不变（零新建、零新置位） |

人工验收清单（真 LLM / 真实数据下的人工流；M30 后人工介入收窄至翻案与回滚）：

- [ ] **自动批准产物的复核与翻案**（待部署环境验证）：`/review` 页「自动批准（dream）」段回放最近 20 条 `memories.approved`（行链 `/memories/{id}`）——发现误批条目走详情页「版本历史」回滚（rollback 是 archived 复活的唯一正门；仍 active 的误批条目直接裁决 archived/conflict）。升级后发现规则有误或原件仍需独立存在时——**先把升级 semantic 移出 active**（驳回 archived 或标 conflict），再从被归档原件的详情页回滚到 `upgraded to <id>` 落款之前的版本（UI `回滚到此版` 或 REST `POST /api/memories/{id}/rollback/{version_no}`）；顺序不能反：semantic 仍 active 时先回滚原件，下一轮对账会按幂等语义再次归档它。
- [ ] **merge 自动归并的翻案流**（待部署环境验证）：`dream.merge` 事件（`merged` 计数）与被归档早入者的 `merge: superseded by <晚者id>` 落款可 grep 定位——误并时把早入者翻回 active（archived 须走 rollback 复活；或 PATCH 编辑后解锁重判），此后该对不再重复归档，直到任一成员被编辑才解锁重判（dream_state `mj:` 记忆化，见上文 dream 节归并级的幂等说明）。
- [ ] **audit 三分支的人工接管面**（待部署环境验证）：`/review` 矛盾段只见 `audit: unverifiable, needs human review` 兜底条目（新代旧/作废两类自动落定，见 events 的 `memories.approved` pipeline=audit 行与 `dream.audit` 的 `superseded` 计数）；对兜底条目人工核对 transcript 原文后裁决（active/archived），或经 rollback 还原 audit 新代旧的旧条。

脚本 4 段全绿 = **代码就绪**；真 LLM 环境下的三段人工流清单项在完成前保持 **OPEN**。

## M7 验收口径（生命周期 + 运营 + 压缩注入）

三项能力概述（细节见上文各节）：**衰减级**（dream 第五级，"dream 离线固化"节第 5 条）——纯规则无 LLM 的两级退场：unaccessed > `decay_soft_days`（缺省 90）→ confidence ×0.9（地板 0.1，`adjust_confidence` 直写不进版本链，R-M7-1）；confidence < 0.2 且 unaccessed > `decay_hard_days`（缺省 180）→ conflict 硬提议人工终审（reason `decay candidate: <n>d unaccessed, confidence <0.2`，前缀判重幂等 R-M7-2，永不自动归档）；**user/feedback 型永不衰减**（SQL 层铁则）；单键 0 关该级、两参全 0 关整级（配置见"配置参考" `[dream]` 两键）。**运营统计**（"运营统计（M7）"节）——`GET /api/stats`（wire 唯一新增只读端点）+ UI `/stats` 零 JS 页：计数分布、dream 五级最新报告（events 回放，R-M7-3）、最近 20 条事件。**PreCompact 注入**（"Claude Code 接入"节契约段）——压缩前把记忆索引以**纯文本 stdout** 注入压缩摘要指令（R-M7-7：PreCompact 不支持 `additionalContext`，`{` 开头即被按 JSON 解析丢弃）；注入量双保险（`--max-lines 120` + 9500 字符自截，指令行在前），铁则静默 exit 0 绝不阻塞压缩（R-M7-4）。

自动验收三段（全绿输出 `ALL PASS`、退出码 0；任一失败立即退出且信息带段落名；serve 随机端口 + mktemp 数据目录，不触碰 `./data`；sqlite 单后端即可——双后端等价已由 accept-m3 锁定，不设 PG 段；无 LLM stub——衰减级纯规则，无 `[llm.chat]` 时调度器每 tick 只跑 decay）：

```bash
bash scripts/accept-m7.sh
```

| 脚本段 | 覆盖 | 关键断言 |
|---|---|---|
| 1) 衰减级 | M7-T1 两级语义 + 铁则 + 幂等 | REST 造三条超龄数据（`sqlite3` 直改时间戳回拨——WAL 库外部短写）。老低置信 episodic（conf 0.15、回拨 320d>180）→ 同轮软降 0.135 且 <0.2 → conflict（版本链 reason 正则 `decay candidate: <n>d unaccessed, confidence <0.2`）；老中置信 semantic（conf 0.5、回拨 91d：>90 且 <180）→ confidence 数值下降（0.1≤c≤0.45）但**永不硬提议**（两级窗口区分度）；老 user 型（回拨 320d）→ 铁则不动（conf 恒 0.5）。断言后 GET 单条刷 `last_accessed_at` 定格 → dream 稳态零动作，(id,status) 全集快照经数轮重扫逐位不变（confidence 允许继续软降、不进快照） |
| 2) stats | M7-T2 端点全形状 + UI | 混合数据（六条四态五型 + 1 条 transcript + 25 条 probe 事件）→ `GET /api/stats` 顶层恰五键 / `memories` 恰三键 / `by_type`·`by_status` 与 `total` 及彼此计数一致 / `transcripts`=1·`vectors`=0 / `dream` 恰五级（四级 null + decay 非 null 恰三键）/ `events_tail` 恰 20 条截断、每项恰 `{kind,actor,at}`、最新在前 → UI `/stats` 200 含导航链接 |
| 3) precompact | M7-T3 纯文本契约（R-M7-7）+ 铁则 | 样例 stdin 喂 `precompact.sh`：有索引态 stdout 含两句指令行与 `memories/` 索引条目、无 `additionalContext` 字样、无 `{` 开头行；PATH 无 lingtai → 静默 exit 0 零输出；scope 索引为空 → 零输出；可执行位在位 |

人工验收清单（真 Claude Code 实机验证项；本机路径已由脚本段 3 的 stub 态覆盖）：

- [ ] **手动压缩注入**（待部署环境验证）：按"Claude Code 接入"节配好 `PreCompact` hook（`matcher: "manual|auto"`）后，会话中积累若干记忆 → 执行 `/compact` → 展开压缩摘要，确认摘要**保留了记忆线索的引用**（来自注入的两句指令 + 索引条目），且压缩后 `mem_search` / `mem_get` 能按线索找回细节。
- [ ] **自动压缩注入**（待部署环境验证）：长会话触发自动压缩（context 上限）同款注入生效（与手动压缩同一 hook、同 matcher）。
- [ ] **超限截断实机**（待部署环境验证）：记忆量大（索引超 9500 字符）时确认注入仍以指令行开头、索引被自截并带截断标记——压缩摘要不因超长注入而错乱。

脚本 3 段全绿 = **代码就绪**；真 Claude Code PreCompact 实机清单项在完成前保持 **OPEN**。

## M8 验收口径（Token 鉴权 + 衰减扫描水位）

三项能力概述（细节见上文各节）：**Token 鉴权**（"安全：Token 鉴权"节）——`[server] auth_token` 缺省关闭（现状逐字节一致）；开启后全端点无豁免（REST `/api/*`、MCP `/mcp`、Web UI），三通道并列（Bearer / X-Lingtai-Token / cookie），UI 走 `?token=` 换 HttpOnly cookie 的零 JS 登录流。**客户端注入链**（"客户端注入"bullet）——`LINGTAI_TOKEN` env > `[client] auth_token` > 不发送，CLI 全命令统一收口双头注入，doctor 附鉴权探测行。**衰减扫描水位**（"dream 离线固化"节第 5 条）——`stale_memories` 每轮钳 500 + `dream_state.decay_cursor` ULID 游标推进（窗口扫尽回卷开新纪元），大窗口分批消化不滞留重扫。

自动验收四段（全绿输出 `ALL PASS`、退出码 0；任一失败立即退出且信息带段落名；serve 随机端口（空闲预检 + 冲突换端口重试）+ mktemp 数据目录，不触碰 `./data`；sqlite 单后端即可——双后端等价已由 accept-m3 锁定，不设 PG 段；CLI 一律 `--config` 沙箱配置 + `LINGTAI_URL=` 置空，隔离宿主机 env 与 `~/.lingtai/config.toml`）：

```bash
bash scripts/accept-m8.sh
```

| 脚本段 | 覆盖 | 关键断言 |
|---|---|---|
| 1) 兼容 | auth_token 缺省 = 现状零漂移 | m1 式核心链（CLI save/search/get + `/api/index` + UI 两页 200）+ 关态 `/login` 404（新增路由本身不得出现）+ 启动日志无 `auth enabled` 行 + doctor 报"鉴权: 关闭" |
| 2) 拒绝面 | 鉴权开无凭证 fail-closed | `/api` GET 401（含 `WWW-Authenticate: Bearer`）+ `/api` POST 401 + `POST /mcp` 401 + UI GET 302→`/login`（引导响应不下发 cookie）+ UI POST 401（POST 永不 302 换 cookie）；启动日志 `auth enabled (token auth)` 行在位 |
| 3) 通过面 | 交换流 + 三通道 + CLI 注入链 | `?token=` 交换：302 回原路径（token 剥离、其余参数保留、无尾随 `?`）+ Set-Cookie 精确属性串（`lingtai_auth=<t>; HttpOnly; SameSite=Lax; Path=/`）；cookie 通道 UI 200 + Bearer/X-Lingtai-Token 双头 REST 200；UI 表单裁决 303（cookie 通道 POST）；CLI `LINGTAI_TOKEN` save/search/gen/doctor 全过（gen 产物含 title 与来源 id）；空 env（=不发送）save 被 401 拒；doctor 两态（带 token"已携带" / 无 token"开启但未配置"） |
| 4) 衰减水位 | 600 条两轮分批消化 | REST 造 600 条 → `sqlite3` 白盒批量批准 + created_at 回拨 91d（>soft 90 只软降、<hard 180 永不硬提议）→ `dream.decay` 事件首条 `soft_decayed:500`、次条 `soft_decayed:100`（每轮钳 500 + 游标推进后恰剩 100 = 水位分批推进的直接证据；无钳制则会落一条 600）→ 600 条全部 active 且 confidence ≤0.45 |

人工验收清单（真浏览器实机项；curl 侧已由脚本段 2/3 覆盖）：

- [ ] **真浏览器登录会话**（待部署环境验证）：浏览器访问任意页 → 302 `/login` 提示页 → 地址栏补 `?token=<t>` → 回跳原页且本会话内不再被引导（HttpOnly cookie 生效，页面 JS 读不到 cookie 值）；关闭浏览器重开后会话 cookie 失效、重新走 `/login`。
- [ ] **错 token/半截 token 浏览器表现**（待部署环境验证）：错值 `?token=` 停在 `/login`（不下发 cookie、不回跳原页），无凭证深链 POST（如详情页表单）得 401 错误页而非 302 重放。

脚本 4 段全绿 = **代码就绪**；真浏览器清单项在完成前保持 **OPEN**。

## 验收残留清理（人工执行）

验收脚本（accept-m1/m2/m3/m5/m7/m8/m9/m30/m31）一律 `mktemp -d` + trap 自清，正常路径零残留；但人工验收/评审冒烟常以 `mktemp -d /tmp/lingtai-<特征>.XXXX` 落盘，中断即残留。`scripts/cleanup-tmp.sh` 列出 TMPDIR 与 `/tmp` 中的 `lingtai-*` 残留目录（符号链接不追；默认 **dry-run 只列出、且仅列 mtime ≥24h 前的**——进行中的冒烟目录有龄保护不动）：

```console
$ scripts/cleanup-tmp.sh                        # dry-run：列出（仅 24h 前的）
$ scripts/cleanup-tmp.sh --any-age              # dry-run：不限龄列出
$ scripts/cleanup-tmp.sh --yes --count N        # 全量删：删前回显清单，实扫数 ≠ N 整批拒删
$ scripts/cleanup-tmp.sh --yes <path>...        # 只删所列路径（须为扫描根内 lingtai-* 真目录）
```

M8-T4 硬化语义（T3 评审 P2-1/P2-2/P3 清偿）：**不存在盲删通道**——`--yes` 必须二选一：全量配 `--count N` 计数锁（防 dry-run 与删除之间清单漂移；不符即零删除退出），或显式列路径（任一路径不是扫描根内的 `lingtai-*` 真目录、或龄不足 24h 且未加 `--any-age`，即整批拒删，fail-closed）。退出码：0 成功 / 1 拒删 / 2 用法错误。

**人工执行**，不在任何自动流程（验收脚本/CI）中调用——删除是不可逆操作，由人过目列表后再决定。

## systemd 部署示例（server 侧）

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

## PostgreSQL 团队部署（M3-4；M16 起三件套；M20 起单实例 advisory lock 强制）

单机缺省 SQLite（零配置，M1 行为不动）；团队多机共享一套记忆库时切 PG 后端。M16（spec §12.12）起 PG 形态为**三件套**：事实表 + pgvector 向量 + pg_search（ParadeDB）BM25——memories 数据与全文索引同库，本地 tantivy 索引目录在 PG 形态缺省不再参与（tantivy 保留为显式逃生舱）；SQLite 形态零变化。

```toml
[storage]
backend = "postgres"
data_dir = "./data"      # pg_search 模式下仅承载快照目录（BM25/向量全在库内；
                         # tantivy 逃生舱时仍承载索引缓存与快照）

[storage.postgres]
dsn = "postgresql://user:pass@host:5432/lingtai"
max_pool = 8
bm25_backend = "pg_search"   # 可选（M16）：缺省即 pg_search；"tantivy" = 逃生舱（见下）
```

完整模板见 `config.server.example.toml`（含 `[llm.*]`/`[dream]` 注释段，拷贝改 dsn 即用）。

**前提**：① pgvector 扩展 ≥ 0.8（R-M3-3，下限 M4 起——KNN pre-filter 的过滤下推依赖 `hnsw.iterative_scan` 迭代扫描，R-M4-1；更老版本不报错，但带过滤的 top-k 召回边界回退）；② 缺省 `bm25_backend="pg_search"` 时服务端 pg_search ≥ 0.25（代际门见下）；③ 部署机 PATH 有 pg_dump（快照；缺失启动 warn「快照不可用」、备份循环逐轮跳过——检索/读写不受影响）。连接角色有权 `CREATE EXTENSION`（或由 DBA 预建扩展）——扩展整体缺失时 serve 启动明确报错，不降级。

### 部署三形态（pg_search 主路径）

| 形态 | 做法 | 适用 |
|---|---|---|
| ① paradedb 官方镜像 | `paradedb/paradedb`（自带 pg_search + pgvector + `shared_preload_libraries` 预配；实测 v0.27.0 = PG 18.7 + pg_search 0.27.0 + vector 0.8.6） | 新部署最省事——一个容器三件套齐 |
| ② 既有 PG 装包 | ParadeDB 的 deb/rpm/pkg 包（**PG 15+，amd64/arm64**）；装包后在 postgresql.conf 设 **`shared_preload_libraries = 'pg_search'`（必需，重启生效）**；pgvector 为 pg_search 自身依赖一并安装 | 已有 PG 服务器不想换库 |
| ③ 托管 PG（无法 preload） | `[storage.postgres] bm25_backend = "tantivy"` **逃生舱**：BM25 沿用部署机本地 tantivy（行为 = M16 前现状——不探测 pg_search 扩展、不建 bm25 索引，data_dir 承载索引缓存） | RDS/云 PG 等改不了 preload 的环境 |

serve connect 教义（缺省 `pg_search` 模式）：`CREATE EXTENSION IF NOT EXISTS pg_search`（与 vector 同教义——失败启动明确报错、附上表三形态指引，不静默回退 tantivy）+ **extversion ≥ 0.25 代际门**（R-M16-6：0.25 起为新 API 代际——`USING bm25` 索引 + `|||`/`&&&` 操作符 + `pdb.score()`；0.17 旧 API `@@@`+JSON 不支持，版本过旧启动报错指引用 0.25+，不为旧 API 写双路径）。migration v9 建 bm25 索引：`CREATE INDEX IF NOT EXISTS idx_memories_bm25 ON memories USING bm25 ((id::pdb.literal), (title::pdb.jieba), (body::pdb.jieba), type, scope, status, created_at)`；自愈教义扩展——connect 时校验 `pg_indexes`，索引缺失（DBA DROP、tantivy 模式记账后中途切 pg_search 等）即 info 日志 + 重建。tantivy 逃生舱模式下 migration v9 跳过 DDL 但版本账照记 9（R-M16-1）——中途切 pg_search 由自愈补建索引兜底。

### 已知边界（pg_search 形态，如实记录）

- **TopK 两列下推不支持 → Rust 侧 tiebreak**：`ORDER BY pdb.score(id) DESC LIMIT n` 实证走 `TopKScanExecState` 下推；pg_search 0.27.0 不支持 (score, id) 两列下推——确定性排序 `(score DESC, id ASC)` 的第二键在 **Rust 侧稳定排序**完成。跨后端 BM25 分数体系本就不逐位可比（见下「跨后端已知差异」），同分时 id 升序是两后端共同的确定性约定。
- **jieba 空格 token 陷阱 → 查询必须预分词**：pg_search 的 jieba 分词把**空格本身作为 token**（`'偏好 Rust'::pdb.jieba` → `{偏好," ",rust}`）——查询串直传 `|||` 会因空格 token 污染 OR 集合（含空格的 body 全命中）。lingtai 的查询侧固定走 **Rust jieba-rs 预分词 token 数组** + `||| $1::text[]`（EXPLAIN 实证 `match_array conjunction_mode:false` = OR 语义）：与 tantivy 通道同源同版本分词器，天然规避该陷阱；空 token 数组 = 0 命中（安全边界）。
- **每表单 paradedb 索引 → 加列需 DROP+CREATE**：paradedb 每表仅允许一个 `USING bm25` 索引，过滤列（type/scope/status/created_at）与分词列（title/body）已一次配齐覆盖当前查询面；未来查询面加列（如 tags 进过滤）须 `DROP INDEX idx_memories_bm25` 后带新列重建（重建期间 BM25 通道不可用——安排在停机窗口或接受短暂降级）。
- **并发首连自愈竞态（R-M16-7）**：多实例同时对同一新建库首次 connect 时，迁移/自愈的 `CREATE INDEX` 理论上可能竞态撞车——失败即 fail-closed 报错、重试即收敛（与 v1..v8 迁移的既有暴露面同构）；根除方案（迁移外套 `pg_advisory_lock`）为后续候选。多实例同库非支持部署形态（serve 是唯一写入点教义；M20 起由 advisory lock 启动强制——同库第二实例明确报错退出，见「行为口径」单写者守卫条）。

### 跨后端已知差异（BM25 通道，非缺陷——代际语义差如实记录）

同数据同查询，SQLite(tantivy) 与 PG(pg_search) 的**命中 id 集合**等价（中文 OR 语义、四类预融合过滤一致；cargo 测试矩阵 `pgsearch_bm25_or_hit_set_matches_sqlite_tantivy` 锁定，R-M16-3 集合级口径）；**BM25 分数与排序不要求跨后端逐位一致**（实现与参数差异，RRF 融合只取 rank 层吸收）。三项并列的已知差异：

1. **字段 boost**：tantivy 侧 title 命中有 ×2 boost，pg_search 索引无字段 boost——查询词只在 title 或只在 body 出现时，两侧的 #1 可能不同（排序差已被 R-M16-3 集合级口径接受：命中集合仍等价）。
2. **复合词召回面**：pg_search 索引侧 `pdb.jieba` 缺省 `search_mode` 开 = 复合词**与子词并留**（如「南京市长江大桥」→ {南京, 京市, 南京市, 长江, 大桥, 长江大桥}），tantivy 侧查询 jieba-rs 只切复合词——复合词查询词（如「连接池」）在 pg 侧可因子词命中更多行：跨后端**召回面**有差（代际语义差，非缺陷；纯独立成词的查询词两侧召回一致）。
3. **snippet 退化**：pg_search 形态命中无 tantivy 式高亮 snippet——回落纯文本摘要（正文前 100 字 + 超长省略号，`excerpt_plain`，与向量路命中兜底同源）；tantivy 侧保留高亮。

### 快照与灾备口径（pg_search 形态）

快照产物 = `pg_dump -Fc`（`backups/lingtai-*.dump`，密码经 PGPASSWORD env 不进 argv；pg_dump 缺失启动 warn「快照不可用」）。**灾备注意（M16）**：pg_search 形态库的 pg_dump 产物**内嵌 bm25 索引 DDL**（`CREATE INDEX ... USING bm25`）与扩展项（`EXTENSION pg_search`/`vector`、paradedb schema）——**恢复目标库所在服务端必须具备 pg_search 扩展（≥ 0.25）且 `shared_preload_libraries = 'pg_search'`**，否则 restore 在建索引/建扩展处硬失败（这正确地拦下了「恢复到一个跑不了 BM25 的库」的错误操作）。已知良性噪声：paradedb 官方镜像的全新库（template1 已带 paradedb schema）restore 时 `schema "paradedb" already exists` 一条被 ignore，属预期（与 pg_search 扩展自带 schema 的预装机制相关，非数据问题）。恢复后 serve connect：迁移账已记 v9 + 自愈校验索引在场，直接服务——`accept-m3.sh` 段 B 已内置灾备冒烟（dump → 全新库 restore → connect → `/api/search` bm25 命中）。tantivy 逃生舱形态的 dump 不含 bm25 DDL（v9 跳过），恢复目标只须 vector。

**行为口径**：

- `backend = "postgres"` 而 dsn 缺失/连不上（或 backend 拼错、bm25_backend 取未知值）→ 启动**明确报错退出**，绝不静默回退 sqlite（连错库比报错更糟，R-M3-1）。
- **单写者守卫（M20，spec §12.16）**：PG 形态「一库一 serve」现已由 **session advisory lock 机器级强制**——connect 成功即取得 `pg_try_advisory_lock(0x4c494e4754410014)`（锁绑 PgStore 内专用守卫连接长持，随 serve 进程生命周期：连接断/进程退出锁自动释放，无需也不存在跨会话手动 UNLOCK）；同库第二个 serve 实例启动**明确报错退出**（退出码非 0，文案含 key、best-effort 持锁会话 pid@addr 诊断与「如确需多实例，请各自使用独立 PG 库」指引，不重试不自旋）——tantivy 本地文件锁只护本机 data_dir，跨机多写者缝由此关闭；SQLite 形态零触碰（tantivy 文件锁已是其单机守卫）。守卫恒占 `max_pool` 1 条连接（**业务可用 = max_pool − 1**；配置值钳 ≥2）；启动 info 一行 `advisory lock acquired (key 0x4c494e4754410014)`（`storage=` 行同款，`-l info` 可见）。
- **守卫连接 split-brain 探活（M25，spec §12.21）——M20 部署注记收口**：M20 曾注记「`idle_session_timeout`/NAT 静默掐断守卫连接 = 锁已释放而 serve 不自知」的单写者失效窗口；**该窗口已由周期探活守护（M25）**——serve 启动即 spawn 周期任务（缺省 30s），经**守卫连接自身**跑锁持有自检（`pg_locks` 查 advisory lock——既探活又验证锁在，TCP 半开与「连接活但锁被清」两态同覆盖；探针查询 10s 超时封顶，黑洞分区〔包静默丢弃无 RST/FIN〕挂起也按时判定）。失联/失锁/超时 → `tracing::error!`（split-brain 风险说明 + 排查指引）+ 进程立即 `exit(1)` **fail-closed**（宁可停服不可双写——单写者保证的运行期延伸）。**语义修订明示（M25 缺省行为增强，非零漂移）**：探活成功时**静默零日志**（可观察面不变，仅 PG 侧每周期一条轻查询）；`[storage.postgres] guard_probe_secs` 可配——**缺省 30**（周期秒），**0 = 关闭逃生舱**（回 M20 行为，split-brain 风险由部署侧自查承担）。M20 参数建议仍有效但性质已变：勿对 lingtai 的连接角色/库开 PG 14+ `idle_session_timeout`（缺省 0 不掐），跨网段长空闲链路调低服务端 `tcp_keepalives_idle`（如 60s）让守卫周期发 TCP keepalive——探活是**兜底止损**（掐断后 ≤ 一周期内检出并停服（黑洞态再加 10s 超时封顶）），keepalive/timeout 纪律是**减少无谓停服的第一道防线**（两层各司其职，不互替）。
- 启动能力日志一行：`storage=postgres vectors=pgvector`（sqlite 侧为 `storage=sqlite vectors=sqlite-vec`）——后端在用哪个引擎看这行日志；BM25 通道形态由配置决定（缺省 pg_search / 显式 tantivy），能力日志行不变；注意日志缺省 `warn` 级，该行需 `lingtai serve -l info`（或 `--log-level info`）启动才可见。`lingtai doctor` 亦可探测后端（M4 起：`/api/*` 响应头 `x-lingtai-storage` → 输出一行后端显示，只读头向后兼容，见"混合检索与向量召回"节）。
- 快照产物按后端命名：sqlite `backups/lingtai-*.db`（`VACUUM INTO`）、postgres `backups/lingtai-*.dump`（`pg_dump -Fc`）；备份轮转对两种后缀统一计数（sqlite→pg 迁移期同目录共存也不漏删）。两后端同走"临时名 + rename"原子写（M6-B2）：强退至多留 `.tmp` 残留（启动清扫，恢复只认正式名）。
- `[llm.embedding] dims`（可选，缺省 1024 = bge-m3 口径）传给两后端建/校验向量表（R-M3-6）：维度在开库时固定，查询向量与库内不符明确报错；**须与嵌入模型实际输出一致**，否则嵌入写入被拒。切维度需重建向量缓存（M4-A1 自愈：sqlite 删 `mem_vec` / PG `DROP TABLE memory_vectors` 后重启即按新 dims 补建空表，`lingtai embed` 回填）。bm25 索引与向量表独立——`DROP TABLE memory_vectors` 不动 bm25 索引，反之亦然。

## 安全：Token 鉴权（M8；M9 起多用户身份；M12 起写入门禁；M15 起账号入库）

> **单 token vs 多用户**：`[server] auth_token` 为 bootstrap 超管通道——持有 token 即获得读写与审核裁决的全部权限（服务端将其映射为超管用户 "default"）；需要按用户区分身份、限制写面/裁决权时，由该超管经下方「用户账号管理（M15，users 表）」的接口建号分配（**账号入库，不再走配置文件**——旧 `[auth]` 配置段已移除，出现即启动报错）。另：token 若含 `+`，经 `?token=` 交换时需 URL 编码为 `%2B`（header/cookie 通道不受影响；服务端生成的用户 token 恒为 hex，天然无此问题）。

LingTai 面向内网部署：**默认零鉴权**（内网信任期零迁移成本，M1 起现状行为不变）；跨网段暴露或不可信网络可达前，先开 Token 鉴权：

```toml
[server]
bind = "0.0.0.0:8420"
auth_token = "<长随机串>"   # 缺省不写 = 鉴权关闭；空串启动明确报错（配置错误不得静默）
```

- **覆盖面**：开启后除 `/login` 提示页（公开、零数据）外**无任何端点豁免**——REST `/api/*`、MCP `/mcp`、Web UI 全部要求 token。启动日志出现 `auth enabled (token auth)` 一行（info 级）；关闭态不打该行、行为与既往逐字节一致（`/login` 路由本身也不存在）。
- **凭证通道**（三通道并列，任一命中即过；服务端恒时比较，时序不泄露命中通道）：
  - `Authorization: Bearer <token>`——REST / MCP 客户端（推荐）；
  - `X-Lingtai-Token: <token>`——REST / MCP 客户端（不便设 Authorization 头时的等价通道）；
  - cookie `lingtai_auth`——UI 专属（HttpOnly + SameSite=Lax；MCP 协议面不走 cookie）。
  - `?token=` 查询参数**仅是浏览器 UI 的换 cookie 流**（见下），不是 API 凭证通道——程序化客户端请一律走 header（误用 query token 的 API 请求得到 302+Set-Cookie 而非数据，fail-closed）。
- **UI 登录流**（零 JS）：浏览器首次访问任意页被 302 到 `/login`（静态提示页，说明用法与 token 来源=serve 配置）；在任意页地址后带 `?token=<token>` 访问 → 验证通过即 Set-Cookie 并 302 回原页面（token 参数剥离、其余查询参数保留），本会话免带。POST 永不换 cookie（表单/JSON body 不会被 302 重放）——无凭证 POST 一律 401。
- **token 生成**：bootstrap 的 `auth_token` 用 `openssl rand -hex 32`（或等长随机 hex/base64url）自行生成。字符集限 ASCII 字母数字与 `-._~+/=`（M8-T3）：分号会截断 cookie 值致登录静默失败、空格/控制字符/非 ASCII 无法构造 Set-Cookie 头——含非法字符时**启动即明确报错**（配置错误不得静默，文案指引自助修复）。用户 token 由服务端生成（32 字节随机 → 64 位 hex，M15），字符集天然合规。
- **token 存储**（凭证落点最小化）：
  - 客户端优先 `LINGTAI_TOKEN` 环境变量（不落盘；`lingtai config show` 对配置文件值展示为尾 4 位脱敏）；
  - 写入配置文件时（serve 的 `--config` / 客户端 `~/.lingtai/config.toml`）收紧为 `0600`（`chmod 600 <config>`——token 即凭证，文件权限按秘密对待）；
  - **服务端只存哈希**（M15）：bootstrap token 常量时间内存比较不落库；用户 token 库内只存 `sha256(token)` hex（users 表唯一索引，等值查表），明文**永不落库/日志/事件**——建号/重置响应一次性返回，错过即只能重置。
  - 避免用 `lingtai config set auth_token <值>` 直接敲在命令行——完整 token 会进 shell 历史（`~/.zsh_history` 等）与进程列表；请用编辑器直改文件，或从受控密钥文件读入环境变量（`LINGTAI_TOKEN=$(cat /path/secret)`）。
- **轮换**：bootstrap token 改 serve 配置重启即生效；用户 token 走 `POST /api/users/{u}/reset-token` **即时生效**（旧 token 立即 401，无需重启）——cookie 持有者随旧 token 失效被重新引导到 `/login`。轮换时机参考：初次向团队成员分发后（消除分发通道残留）、任何疑似泄漏后、以及下方 `?token=` 浏览器历史暴露的缓解。
- **传输注意**：
  - token 明文 HTTP 仅限可信内网；跨网段请置于 TLS 反代（nginx/caddy 等）之后（`?token=` 与 Bearer 头均不构成链路加密）。TLS 反代场景建议由反代对下行 cookie 补 `Secure` 属性（覆写/追加）——本服务 cookie 缺省不带 `Secure` 是内网 http 兼容取舍（带上后内网 http 部署的浏览器会拒发 cookie）。
  - **本仓 `lingtai-serve` 自身无访问日志中间件**（不落任何请求 URL/查询串到磁盘），`?token=` 的服务端暴露面在**前置反代的访问日志**——部署反代时请对其访问日志脱敏 query string（如 nginx `map $request_uri` 重写 log 格式 / caddy 关闭或裁剪 access log），或限制日志读取面。
  - `?token=` 会留在**浏览器历史**中——这是零 JS 换 cookie 的取舍，一次换取后即转入 HttpOnly cookie（JS 不可读）。缓解：初次分发后轮换 token，或使用方清除该历史条目；「token 生成」与「轮换」成本都极低（改配置重启）。
- **内网 → 跨网段演进路径**：①内网信任期零鉴权（现状，零迁移成本）→ ②内网开 token（本机制，token 走明文 HTTP 但网络面可信）→ ③跨网段/不可信网络可达时，前置 TLS 反代（链路加密）+ token（身份鉴别）+ 反代访问日志脱敏（防 `?token=` 落盘）三层叠加。①→②只改 serve 配置一行；②→③只加反代、不动 LingTai 配置——鉴权语义与客户端注入链两步均零改动。
- **客户端注入**（M8）：凭证优先级 `LINGTAI_TOKEN` 环境变量 > `~/.lingtai/config.toml` 的 `[client] auth_token` > 不发送（未配置对鉴权关闭的服务端零影响）。CLI 全命令（save/search/get/index/gen/embed/watch/doctor）经统一收口注入 `Authorization: Bearer` + `X-Lingtai-Token` 双头；`lingtai local` 网关的 stdio 侧同链注入，http 反代为无凭证转发请求补 `X-Lingtai-Token`（下游自带凭证头则原样透传）；hooks 三脚本走 CLI 自动注入（session-end 直连 curl 显式带 `X-Lingtai-Token`）。`lingtai export` 本地直连数据目录、不经 REST，与 token 无关。`lingtai doctor` 附鉴权探测行：401+无 token 提示配置链 / 401+有 token 提示凭证被拒 / 2xx 报实际开关态。

### 用户账号管理（M15：账号入库，users 表）

多用户身份不再走配置文件（旧 `[auth] tokens`/`admins` 段**已移除**——serve 启动遇 `[auth]` 段即报错并附迁移指引，M15 起生效）。账号存库（迁移 v8，SQLite/PG 双后端同形）：`users(username 主键, token_hash 唯一, is_admin, created_at, disabled_at)`——token 库内只存 `sha256(token)` hex；`disabled_at` 非空即软禁用（凭证立即失效，行保留可再启用）。由超管统一创建与分配（**仅超管**可管用户，同 ACL 管理面的 v1 简化口径；无鉴权模式按信任态开放）：

```console
# 建号（201 响应一次性返回 token——明文不再可见，错过只能重置）
curl -X POST -H "Authorization: Bearer <超管token>" -H "Content-Type: application/json" \
     -d '{"username":"bob","is_admin":false}' http://127.0.0.1:8420/api/users
# → {"username":"bob","token":"<64位hex>"}
```

| 端点 | 语义 |
|---|---|
| `GET /api/users` | 列表（username/is_admin/created_at/disabled_at，按 username 升序；**无 token_hash**） |
| `POST /api/users` `{username, is_admin?}` | 建号 → 201 + `{username, token}`（token 服务端生成，一次性返回）；同名 409 |
| `POST /api/users/{u}/reset-token` | 换新 token（旧 token 即时 401）→ `{username, token}` |
| `POST /api/users/{u}/disable` / `enable` | 软禁用（认证即时失效）/ 启用（恢复路径，恒放行） |
| `DELETE /api/users/{u}` | 物理删 + 该用户的 scope_acl 行级联清理（memories/events 软数据不动）→ 204 |

**Web UI `/users` 页**（顶部导航「用户」链接，仅超管可见；零 JS、html_escape 全覆盖）：上表全部能力的表单化——账号列表（username/角色/创建时间/状态）+ 新建账号表单（username + `is_admin` 勾选）+ 逐行「重置 token / 禁用|启用 / 删除」按钮。禁用/启用/删除走 303 PRG 回本页；**建号与重置的 token 在结果页一次性显示**（横幅明示"仅此一次可见"，不走重定向——刷新即失，错过只能重置）；校验失败/同名/缺用户/最后超管锁死以横幅就地呈现（400/409/404）。非超管访问 → 403 HTML 页（导航亦不显示入口）；无鉴权模式下与 `/acl` 同口径开放（信任态）。

<!-- 截图位：/users 管理页（账号列表 + 建号表单 + 一次性 token 横幅）——
     建议占位：超管登录态整页截图，token 横幅以示例账号呈现（真实 token
     勿入图）；与 /acl 页同风格（零 JS 表单 + 内嵌样式） -->

- **最后超管锁死**（R-M15-4）：对最后一个 `is_admin=true` 的 users 行执行 disable/delete 一律 409 拒绝（enable 例外——恢复路径恒放行；reset 非移除路径恒允许）。bootstrap "default" 是配置身份不入 users 表 = 新库永远有兜底入口；库内至少保留一个超管行是账号体系完整性要求。锁死计数含已禁用的超管行；判定与写入/删除为**单语句条件 UPDATE/DELETE**（rows_affected 判定，并发语义注记见 trait 文档）。
- **审计**：五类事件全落 `events`——`user.created` / `user.token_reset` / `user.disabled` / `user.enabled` / `user.deleted`（actor=操作超管 `human:<user>`；payload 只含目标 username，不含 token）。
- **username 约束**：白名单 `^[a-z0-9][a-z0-9_-]{0,31}$` 沿用（禁冒号——scope 定界符注入面）；保留名 `default` 不可建（bootstrap 超管的固定身份名，占用会造成审计/scope 归属歧义）。
- **认证路径**：每请求 token → sha256 → users 表等值查（`disabled_at IS NULL` 过滤）→ 身份（`is_admin` = 超管，旁路一切 scope ACL）；bootstrap token 命中 → 超管 "default"。三通道（Bearer / `X-Lingtai-Token` / cookie）与 `?token=` 登录流、401/403 语义、`/mcp` 多用户仅超管全部不变——只换了查表位置。
- **users 表自愈**（M10-TA4 教义同 scope_acl）：版本账已记 v8 但表缺失（DROP 后重启）→ 重开/重连自动补建**空表**（info 日志）——账号不恢复，由 bootstrap 超管按下方 runbook 重建。
- **客户端不变**：`LINGTAI_TOKEN` env 注入链零改动（每成员各配各的 token）。

**从 `[auth]` 配置段迁移（runbook）**：旧配置段承载的账号不自动导入（账号由管理员显式重建，分配动作本身即是审计事件）——

1. serve 配置保留/补上 `[server] auth_token`（bootstrap 超管），**删除 `[auth]` 段**（不删则启动报错，报错文案即本 runbook 指引）；
2. 启动后以 bootstrap 超管登录 UI（任意页 `?token=<bootstrap>` 换 cookie，顶部导航「用户」进 `/users` 页），或走 REST：`POST /api/users`（或 `/users` 页建号表单）按旧 `[auth] tokens` 的 username 清单逐人建号（原 `admins` 列表内的勾选 `is_admin`），把一次性显示/返回的 token 经安全渠道分发给本人（UI 结果页明示"仅此一次可见"）；
3. 旧 `[auth]` 段的 token 自此失效（段已删）；成员各自更新 `LINGTAI_TOKEN` / `~/.lingtai/config.toml`；
4. 原 `personal:<user>` / ACL 授权不受影响（scope_acl 独立成表，用户名不变即延续）。

### scope ACL 与权限模型（M9）

身份之上按 **scope**（记忆的归属域：`personal:<user>` 个人库、`team:<name>` 团队库）做角色授权。ACL 行存库（迁移 v6，SQLite/PG 双后端同形）：`scope_acl(scope, user, role)`，主键 `(scope, user)`——同一用户在同一 scope 只有一个角色，重复保存即覆盖；`role` 限定 `reader|writer|admin`（库级 CHECK 约束兜底）。表自愈与向量表同款教义（M10-TA4）：版本账已记 v6 但表缺失（DROP 后重启）→ 重开/重连自动补建**空表**（info 日志）——数据丢失不恢复，授权行按需重配（`GET /api/acl` 审计 + PUT 重建）。

**权限模型**（角色由低到高，高层包含低层全部能力）：

| 角色 | 能力 |
|---|---|
| （无权限） | 对该 scope 无任何操作（含读） |
| reader | 读 / 全文与向量检索 / `lingtai gen` / `/api/index` 索引视图 |
| writer | reader + 写入 / 编辑 / watch 推拉 / transcripts 上传 / embed 回填 |
| admin | writer + 审核裁决（approve/reject/conflict）/ 回滚；ACL 管理另仅限超管（v1 简化裁定，scope-admin 管 ACL 留 L4 完整版） |

**角色矩阵**（M9-T3 起全端点执行；判定 scope 的取法逐路由注明）：

| 路由 | 所需角色 | 判定 scope |
|---|---|---|
| `GET /api/memories?scope=` / `GET /api/search?scope=` / `GET /api/index?scope=` | reader | 查询参数 scope（缺省落点见下） |
| `GET /api/memories/{id}` · `/versions` · UI 详情页 | reader | 条目所在 scope（不存在仍 404 / 200 `[]`——越权 ≠ 不存在） |
| `POST /api/memories` · `PATCH` · upsert-by-source · UI 编辑表单 | writer | body scope / 条目所在 scope（upsert 迁库时新旧 scope 都须 writer——防以同 source "接走"他人库条目） |
| `POST /api/memories/{id}/status` · rollback · UI 裁决/回滚表单（`/review` 按钮） | admin | 条目所在 scope |
| `POST /api/capture` · `POST /api/admin/embed-backfill` | writer | **本人 `personal:<user>`**（无 scope 参数的系统级写：owner 默认 admin 即全员可采集/回填，显式降权行可封禁受损 token；M18 起 capture 的 transcripts 落**请求者名下 owner**——未鉴权/单 token 恒 `"default"`，请求体 owner 字段服务端忽略） |
| `GET /api/memories`（无 scope）· `GET /api/search`（无 scope）· UI `/`（搜索）、`/review` | 已认证 + **行级可见谓词**（M10） | `(非 personal) ∪ (personal:<me>) ∪ (显式 ACL 行)`——personal 私有、team 可见（列表 SQL 下推 / 检索融合后内存过滤，两版语义一致；分页在过滤后行集上取） |
| `GET /api/stats` · UI `/stats` | 已认证（reader 全局门） | 聚合口径（计数分布 + dream 报告 + 事件尾），无逐行内容——不做按行过滤 |
| `GET /api/l0` | 已认证（reader 全局门） | L0 会话摘要（M13）——**owner 口径**（M18）：窗口按请求者身份过滤（**本人**最近 N 会话，他人行不进窗口；未鉴权/单 token 恒 `"default"` 租户 = 改前全局口径；端点保持全局门不加行级 ACL——窗口已按 owner 收口）；`[gen] l0 = false` 时端点 404 |
| `GET /api/transcripts/{id}` | 已认证（reader 全局门） | T0 原文回溯（M31，双语义端点）——**行级 owner 门严于全局门**：行 id 路径本人行 200 / 他人行与无行同 404；指针路径 `?owner=` 必须 == 请求者（缺/空 400、他人 404）+ 在场行 owner 守卫；指针无行 200+missing（不泄漏存在性）；超管读他人行同样 404（原文直读面从严，跨租户读递延显式 ACL） |
| `/api/acl` 三操作 · UI `/acl` | 超管 | —（`is_super`，v1 简化裁定） |
| `/api/project-team` 三操作（GET 列表 / PUT·DELETE `/api/project-team/{project}`）· UI `/project-team` | 超管 | —（`is_super`，M44 项目归属管理，与 `/api/acl` 同款门） |

执行口径（README 定稿裁定）：

- **无 scope 参数的落点**：有身份 → 本人 `personal:<user>`（"无 scope = 本人的库"——`lingtai save`、`lingtai index`、doctor 免配 `--scope` 即落本人库；单 token 身份恰为 `default`、无鉴权态沿用服务器缺省 `personal:default`，两者行为零漂移）。
- **跨库列表/检索的行级过滤（M10 收口）**：无 `scope=` 参数的 `GET /api/memories` 与 `GET /api/search`、UI `/` 搜索与 `/review` 队列，对**普通用户**按行级可见谓词过滤——`(非 personal scope) ∪ (personal:<me>) ∪ (显式 ACL 行)`：他人 `personal:` 库默认不可见（私有），本人库与 `team:*`（及其余非 personal 前缀共享 scope）可见，显式 ACL 行可把他人 personal 库分享给指定用户（行覆盖默认，R-M9-6）。实现两版语义一致（core 双后端参数化测试锁定）：列表在 SQL 谓词下推（`LIMIT/OFFSET` 分页窗口在过滤后的行集上取，分页精确）；检索在 BM25/knn 两路 over-fetch 3× → RRF 融合 → 内存谓词 → 截断（过滤后不足即真不足——与 KNN 扩窗同教义）。**超管与无鉴权/单 token 模式不过滤**（谓词=全可见，行为零漂移）。`GET /api/stats`（及 UI `/stats`）仍为聚合口径全局门（计数分布与 dream 报告，无逐行正文）。`lingtai gen --scope` 省略时同理只生成**该 token 可读**的 scope（跨库默认收口为可见集——语义更安全）。
- **403 语义**：`{"error":"forbidden for scope <s> as <role>"}`（REST）/ HTML 403 页（UI）；仅多用户模式可达（单 token 恒超管、无鉴权信任态放行——现状零漂移）。
- **actor 审计**（R-M9-5）：有身份模式 versions/events 一律记 `human:<user>`（真实身份以 token 解析为准，**不可伪造**——`x-lingtai-actor` 头与 UI 表单 `actor` 字段在该模式下被忽略）；无鉴权部署头/表单仍生效（M8 前行为兼容）。单 token 模式身份为 `default` → `human:default`——**从 M8 升级的单 token 用户注意**：versions/events 的 actor 不再取 `x-lingtai-actor` 头（审计改以 token 为准，属计划内语义变化，非漂移）。

**MCP 面**（M9-T4 收口；M10-TA3 网关根治）：`lingtai local` 网关与 CLI 直连 REST 的 MCP 工具走 `/api/*`——矩阵全量生效；serve 直挂的 `/mcp`（streamable-http）**多用户模式下仅超管可用**——rmcp 会话层不携带逐请求身份、工具层不逐条判 scope 角色（曾实测普通 token 可经直挂越权读写任意 scope），M9-T4 起鉴权中间件对非超管直挂 `/mcp` 一律 403。普通成员的 MCP 消费走 `lingtai local` 网关（**M10-TA3 起为本地挂载**：8421 直接提供 streamable-http MCP 服务，工具调用经 `RestBackend` 走上游 REST——通道身份 = 网关配置的 token，行级过滤与 403 语义全量生效；旧裸反代透传上游 `/mcp` 在多用户下随 M9-T4 一并不可用，已退役）或 CLI 直连 REST；单 token 模式（恒超管）与无鉴权关态直挂不受影响。**M18 治理注（直挂面仅超管，暴露面窄但如实记录）**：经 `/mcp` 的 `mem_capture` 采集在会话层无逐请求身份可传——transcripts 恒落**共享 `"default"` 租户**（与未鉴权部署同口径，R-M18-2），其 Rewrite 软失效联动按 default 共享租户规则**跨库全量命中**（可命中他人 personal 库的同会话 `lt:t:` 指针记忆——default 租户自 M14 起的既有语义；撞键面窄：须同 machine + session_id 前缀）。多用户部署的成员会话采集请走 REST `POST /api/capture`（SessionEnd hook 经 CLI / `lingtai local` 网关）——落本人 owner，四消费链隔离与 Rewrite 联动均按本人库判定。

**默认策略**（无 ACL 行时；显式行覆盖默认）。判定优先级（R-M9-6）：**超管旁路 > 显式 ACL 行 > `personal:` 前缀默认 > 其余前缀默认**——`global:x` 等任意非 `personal:` 前缀的 scope 同 `team:*` 口径（不做 deny-by-default：那会造出谁都无权初始化的 namespace 死区）：

- `personal:<user>` → **私有**：仅本人 admin，其余已认证用户无任何权限；
- `team:*`（及其余非 `personal:` 前缀的共享 scope）→ 已认证用户 reader（可读不可写）；
- 超管（users 表 `is_admin` 行 / bootstrap 的 "default"）→ 全 scope admin（显式行也不降权）；
- **单 token 或无鉴权部署 + 无 ACL 行 = 现状全权**（超管旁路一切 scope 限制，行为零漂移）。

**管理面**（M9-T2 起可用；**仅超管**可管——v1 简化裁定，scope-admin 管理 ACL 留 L4 完整版）：

```console
# REST（Bearer/X-Lingtai-Token 头 + 超管身份）
curl -H "Authorization: Bearer <超管token>" http://127.0.0.1:8420/api/acl            # 列表
curl -X PUT -H "Authorization: Bearer <超管token>" -H "Content-Type: application/json" \
     -d '{"user":"bob","role":"writer"}' http://127.0.0.1:8420/api/acl/team:eng      # 新增/覆盖
curl -X DELETE -H "Authorization: Bearer <超管token>" \
     "http://127.0.0.1:8420/api/acl/team:eng?user=bob"                               # 删除（幂等）
```

Web UI `/acl` 页（顶部导航「ACL」链接，与「用户」`/users` 同屏，仅超管可见）：现有授权列表 + 逐行删除 + 新增/更新表单（303 PRG、零 JS，XSS 转义沿用）。非超管访问管理面 → 403（`{"error":"forbidden for scope acl as admin"}`）；无鉴权模式下管理面同既有端点开放（内网信任态）。

Web UI `/ui/export` 数据导出页（仅超管，users 页同款门）：scope 前缀过滤 + 可选 transcripts 原文（T0）+ 截断上限的纯表单（零 JS），GET 提交直达 `/ui/export/download` 触发浏览器下载——单文件 Markdown（`text/markdown` 附件），逐条内容与 `lingtai export` CLI 的 frontmatter 口径完全一致（`memory_md`/`transcript_md` 同源复用），截断行标 `truncated`/`chars_total` 不静默。管理员视角全库导出（admin 本就是全库管理面，A4 隐私边界不扩面）；成员自助导出走 CLI（本地直读）或 REST `/api/memories`。

**开鉴权/调整权限前先审计**：对已运行实例开启多用户鉴权、或调整用户/ACL 前，先 `GET /api/acl` 过一遍全量授权行——确认没有意外授权（他人遗留的 writer/admin 行、拼错的 scope）。PUT 覆盖/DELETE 均幂等，可安全清理；无鉴权模式下该端点同样可读（信任态），升级前审计不留窗口。

**配方示例**：

```text
# 场景：团队 eng 库全员可读、两名工程师可写、一人可裁决；个人库各自私有
PUT /api/acl/team:eng  {"user":"alice","role":"admin"}    # 裁决 + 回滚
PUT /api/acl/team:eng  {"user":"bob",  "role":"writer"}   # 写入 + 编辑
# 其余成员不落行 → 默认 reader（可读不可写）
# personal:<user> 不落行 → 默认仅本人 admin（私有），无需逐人配置
```

注意：ACL 的 `user` 须匹配 users 表里的 username（白名单同口径校验）；为尚未建号的用户名落行是惰性行（无 token 解析到它，建号后即生效）。执行面（上表矩阵）自 M9-T3 起全端点生效：越权操作得 403（`{"error":"forbidden for scope <s> as <role>"}`；UI 面为同判 HTML 403 页），无鉴权/单 token 部署不受影响（信任态放行 / 恒超管——行为零漂移）。

**演进：跨部门/跨网段前检查单**（内网单团队 → 多部门共享、或不可信网络可达前逐项过）：

1. **开多用户 token 身份（M15 起走库）**：配 `[server] auth_token` 起 bootstrap 超管，`POST /api/users` 逐人建号（超管 `is_admin=true`）——弃用共享单 token（或至少认知：单 token = 持有者全员超管）；
2. **审计存量授权**：`GET /api/acl` 过全量行（见上方「开鉴权前先审计」），清掉遗留/拼错的行；
3. **按最小权限落 ACL**：默认策略已是最小（personal 私有、team 只读），写/裁决逐人显式授权（见上方配方示例）——不给"顺手 admin"；
4. **认知跨库可见口径（M10 起）**：无 scope 的列表/检索已按行级可见谓词收口（personal 私有、team 可见、显式行分享）；`/api/stats` 仍为聚合全局门（计数与报告，无逐行正文）——需要彻底隔离统计面时再收敛该端点；
5. **收敛 MCP 消费**：普通成员走 `lingtai local` 网关 / CLI 直连 REST（矩阵全量生效）；直挂 `/mcp` 多用户模式仅超管（M9-T4）。hooks/watch 等自动化链路配专用非超管 token——capture/embed 走本人 `personal:<user>` 的 writer 门，token 疑似泄漏时落显式降权行即可封禁；
6. **跨网段再加传输层**：TLS 反代 + 反代访问日志脱敏（`?token=` 落盘面），见上方 M8「内网 → 跨网段演进路径」。

### scope 三段约定：项目子 scope（M32，spec §A1-1 约定先行零机制改动）

scope 支持**第三段项目维度**：`team:<组>:<项目>` / `personal:<owner>:<项目>`（如 `team:eng:lingtai`、`personal:alice:lingtai`）——纯约定（`NewMemory::validate` 的 split_once 校验天然放行，R-M32-4 零机制改动），配合 M11 尾星前缀递归检索即可按项目过滤子树：

```bash
lingtai search "部署" --scope 'personal:alice:lingtai'   # 精确：该项目库
lingtai search "部署" --scope 'personal:alice:lingtai*'  # 尾星：字符前缀（该项目库 + 更深层子 scope）
lingtai search "部署" --scope 'personal:alice*'          # 尾星：alice 的 base + 全部项目子树
lingtai search "部署" --scope 'team:eng*'                # 尾星：eng 主库 + 全部项目子树
# REST / MCP mem_search 的 scope 参数同语法（值内语法，wire 不动）
```

- **产侧打标**（谁写三段）：① encode——prompt 判（LLM 从 transcript 判断当前项目名，slug 形态；判断不出省略不落，不虚构；**M44 起判断不出时退 transcript 行 project 列**〔hooks 上报的目录名 `basename $PWD`，parse 层消费不进 prompt——项目缺省链第三档：元素级 → 顶层包裹 → 目录名 → base，R-M44-E2〕）；② upgrade——继承（簇成员 episodic 原件 scope 的第三段；多成员不一致取字典序最小）。REST/MCP 手写任意 scope 不受限（含三段）；encode 的 project 段有防呆（trim 非空、不含冒号、≤64 chars）。**消费侧**：`lingtai gen`（agents-md）把带 project 段的 semantic 分组渲染为 `## 项目：<project>` 小节（无段条目留规则节原位；M44 起 `--project` 另拉项目库渲染共享两节，见「lingtai gen」节）；`lingtai index` / 检索 / watch 等 `--scope` 面天然支持（尾星语法既有）；**dream 晋升级以三段 personal 子 scope 为 L1 候选**（见「项目晋升（promote）」节——项目打标是晋升管道的原料）。项目名规范化（别名/更名）递延；跨项目知识块归属单选。
- **可见性判主**：三段子 scope 归**首段 owner**——`personal:alice:lingtai` 对 alice 是本人子树（可见/admin），对他人同 `personal:alice` 私有口径（无行不可见）；`personal:bob2` 不是 `personal:bob` 的子 scope（冒号定界）。SQL 可见性谓词与内存版同口径双后端锁定。
- **ACL 精确口径注记（T1 评审 I-1 裁定）**：**ACL 行不继承子树**——bob 持 `personal:alice` base 行（reader）时，`personal:alice:lingtai` 子树行**仍不可见**（scope_acl 按 scope 精确等值命中）。ACL 是显式授权面 fail-closed：自动继承会把 `personal:alice` 的授权静默扩散到未来所有 project 子树（授权面静默扩大更危险）；**分享子树是显式动作** `PUT /api/acl/personal:alice:lingtai`。双后端锁定断言在 core dual_tests。
- **检索门语义不变**：带 `scope=` 的 reader 门按星剥离后的基 scope 判（M11 既有），前缀只扩候选、行级谓词照逐行判。

### 写入门禁 require_approval（M12）

身份与 ACL 之外的一道**内容治理开关**（`[governance] require_approval`，spec §12.8-3——防投毒模式的轻量实现）：配置一组 scope 模式（前缀匹配语义与 M11 检索尾星一致——`team:*` 命中 `team:eng` 与 `team:engops`；无尾星条目按精确等值；**缺省空列表 = 现状直通，零漂移**），命中列表的**新写入**落 `pending` 进人工审核队列，照常走 `/review` 批准流。

```toml
[governance]
require_approval = ["team:*"]   # 团队库的新写入一律待审；personal:* 不受影响
```

- **收口面（R-M12-2：服务端写路径收口）**：功能落点是 `POST /api/memories/upsert-by-source` 的**新 source 分支**——watch push 的服务端落点，也是唯一现状直落 `active` 的写入面（`lingtai watch` 只走该端点上行，服务端收口自然覆盖；响应含 `status` 键如实反映落点状态，只增不改 wire）。命中 → `pending`；未命中 → `active`（现状）。
- **REST save 与 MCP `mem_add` 恒 pending**（M1 起的审核队列语义，早于本门禁）——命中与否都进人工审核，门禁对这两面天然满足、零行为变化。
- **编辑既有不设门**：`PATCH /api/memories/{id}` 与 upsert 的 update 分支（同 source 内容变化）是编辑既有条目——版本链可回滚，**新写入才是投毒面**（裁决 R-M12-2）。
- **UI 无新建表单**（只有编辑/裁决/回滚，均为编辑面）。
- **超管同受门**：门禁在身份/ACL 判定之后的写路径上，不区分角色（治理开关不分身份）。
- **配置错误启动报错**：空串条目与纯星 `*`（空前缀匹配一切，与空列表语义冲突）启动即拒。
- 与 dream 的关系：dream 各级（encode/upgrade/profile/audit）写库走门面直写（**M30 起直接 active**——自动批准政策，见「dream 离线固化」节），不经 REST 写路径——门禁与其无交集（dream 自动批准属系统管道政策，非用户写入投毒面）。

### 多团队部署纪律（M44：身份 → 授权 → 归属 → 门禁的运维序）

多人共享一个 serve 实例（个人库 + 项目库 + 团队库并存）时的操作员 runbook——**按序逐项**，每一步都是下一步的前提；乱序的典型代价是混库（他人经验编进你的库）或越权（共享 token 全员超管）：

1. **users 表建号**：serve 配 `[server] auth_token` 起 bootstrap 超管（恒映射 "default"），超管经 `POST /api/users` 或 UI `/users` 页逐人建号（需要管理权的勾 `is_admin`）——**每人各自 token**（服务端生成 64 位 hex，一次性返回，错过只能重置）；token 经安全渠道分发本人。
2. **成员 Agent 走 local 网关持本人身份**：每台成员机 `lingtai local`（8421）+ `LINGTAI_TOKEN` 配**本人** token（stdio MCP 与 http 反代同身份，行级过滤与 403 语义全量生效）。**不要把 bootstrap token 发给成员共用**——它恒为超管（旁路一切 ACL），且经它采集的 transcripts 恒落**共享 default 租户**：capture owner="default"、encode 落 `personal:<default_user>`、Rewrite 软失效按 default 租户**跨库全量命中**——多人共用 = 经验混进同一个库 + 越权读写所有人的库，是多用户部署的第一大忌。serve 直挂 `/mcp` 多用户模式仅超管可用（M9-T4），成员 MCP 一律走网关或 CLI 直连 REST。
3. **开写入门禁**：`[governance] require_approval = ["team:*", "project:*"]`——团队库与项目库的**新写入**落 pending 进 `/review`（防投毒：共享面不走免审直通；watch push〔upsert-by-source 新 source，唯一可直落 active 的写入面〕是本门唯一收口对象，REST save / MCP mem_add 本就恒 pending）。见上方「写入门禁 require_approval」小节。
4. **`/acl` 页维护项目成员**：项目 scope `project:<slug>` 逐人落行——**writer 行 = 晋升资格**（dream 晋升级只认 writer|admin 行，admin 亦可；**reader = 观察者**，可读项目库但不具晋升资格；无行不晋，超管旁路同样不获资格——共享是成员的授权行为）。成员的 encode 产物落三段 `personal:<owner>:<slug>` 子库，本人全权；writer 行授权的是「本人的该经验可被晋升进项目库」。
5. **`/project-team` 页维护项目归属**：project slug → `team:<name>`（如 `lingtai → team:eng`）——L2 泛化的目标解析表（无映射的项目不泛化，不强造目标）。页面零 JS、303 PRG、仅超管（与 `/acl` 同款门）；REST 三端点同权：

   | 端点 | 语义 |
   |---|---|
   | `GET /api/project-team` | 全量归属行（project 升序；`{project, team, created_at, modified_at}`） |
   | `PUT /api/project-team/{project}` body `{team}` | UPSERT（project 防呆：非空/无冒号/≤64 chars；team 须两段 `team:<name>`）→ 回读行 DTO；审计 `project.team.set` |
   | `DELETE /api/project-team/{project}` | 删行；行不存在同 204（幂等）；审计 `project.team.delete` |

   审计事件 actor=操作者（`human:<user>`），payload 只含 project/team。
6. **晋升管道的三前提**（缺一则对应相空转，不报错）：`[llm.chat]` 在场（判定器；缺席晋升级整轮 skip）；encode 项目打标在产三段子 scope（LLM 判不出时 M44 目录名 fallback 兜底——hooks 上报的 `$PWD` 目录名是合法 slug 即可）；L2 另需 project_team 映射行。运维观测走 `dream.promote` 事件（`events_tail`）与 `/review` 待审段（低置信 pending 提议）。见「项目晋升（promote）」节。
7. **watch 与门禁交互**：成员机 `lingtai watch` 的 `watch_scope` 指本人三段子 scope（如 `personal:alice:lingtai`——与 Claude Code autoMemoryDirectory 同目录配对）；push 命中 require_approval 模式的新条目落 **pending**、pull 只拉 **active**——批准前文件侧与服务端暂不一致属预期，`/review` 批准后下一轮 pull 落盘对齐（详见「lingtai watch」节的门禁交互注记）。

## 多 Agent 采集验收口径（`lingtai import` + `[ingest]`；spec 2026-11-23）

- [ ] `lingtai import claude-code --limit 3 --dry-run`：真数据摘要合理（会话/段/时间范围），脱敏计数如实（有凭据语料时 > 0）
- [ ] `lingtai import pi --limit 3 --dry-run` / `lingtai import opencode --dry-run`：真数据跑通
- [ ] `lingtai import qoder` → 非零退出 + "该 Agent 暂未支持，等待格式样本"
- [ ] 重复执行同一 import 两遍（真跑）：第二遍 requests=段数（exact 替换），`memory_versions` 行数不膨胀
- [ ] `[ingest] agents=["claude-code"] interval_secs=2 quiet_secs=0` 起 serve（root 覆盖面见 ingest_sched 测试）：新写一个 jsonl 进扫描目录并静默后，≤2 轮内 `events` 表出现 `ingest.scan` 且 `transcripts` 新增
- [ ] 进行中文件（mtime 持续更新）不被采集（`quiet_secs` 判定）
- [ ] `GET /api/l0` 摘要包含新导入 agent 的会话内容线索
