# 同步、采集与集成（integrations）

[English](integrations.md) | 简体中文

> **定位**：本文件是 LingTai 同步采集集成面的权威文档——watch 同步、离线共享缓存（`lingtai pull`）、多 Agent 会话采集（`lingtai-ingest`）、他牌记忆/rules 导入（`lingtai import`）与 Agent 客户端接入面（MCP 客户端全景 + Claude Code 接入物：hooks 三脚本 / settings 模板 / 记忆规范）。接入物源码在 `integrations/claude-code/`（hooks 在其 `hooks/` 子目录）。

## 1. watch 同步

- **watch**：定时 pull（`/api/memories?status=active`，分页）+ push（upsert-by-source，mtime 仲裁：服务器较新 → `skipped_stale` 跳过）；**初始对齐 pull-then-push**（防旧本地覆盖新服务器）；auto memory 目录文件事件防抖触发 push / 定时 pull；**删除不传播**（Remove 事件跳过——文件删除只发生在本地）。命中 require_approval 时 push 落 pending（写入治理见 [architecture.md](architecture.md)）。配置 `shared_cache_dir` 后顺带刷 OKF 共享树。集群部署时（[deployment.md](deployment.md) §7 形态 C）成员侧 `server_url` / `LINGTAI_URL` 指 nginx 负载均衡地址即可——watch / `lingtai local` 网关照旧。

## 2. 离线共享缓存（`lingtai pull`）

- **离线共享缓存（`lingtai pull`）**：从 serve 拉共享记忆 OKF 文件树落 `shared_cache_dir`（MEMORY.md / profile.md / manifest.toml；原子落盘 + manifest），断网时本地树兜底检索。**快照视图语义**（服务端消失本地随之消失）；**非空且无 manifest 的目录拒绝覆盖**（防误删用户文件）。

## 3. 多 Agent 会话采集（`lingtai-ingest`）

- **多 Agent 会话采集（`lingtai-ingest`）**：registry 11 家可解析 agent（claude-code / codex / gemini-cli / opencode / pi / cursor / trae 同文件双实例 / workbuddy / deepseek-harness / qoder + **docs = 本地目录文档摄取〔M74，GAP-8 薄做〕**）+ 2 个 stub 等格式样本（qwen-office / doubao-work——registry 报错指路）。**docs 形态**：`lingtai ingest docs --path <目录>` 递归吃 `.md` + `.pdf`（M87，D5 第一步：pdf-extract 文本抽取，纯 Rust 零二进制；抽取失败文件级跳过——warn 不阻断整批；**pdf 的 rel_path/session_key 保留 `.pdf` 扩展——同目录 a.md/a.pdf 不互覆**，md 维持去扩展），每文件独立段（跨目录同名不互覆；ts = mtime；md 整文件一条消息，pdf 按字符边界分块 ≤20k 字符多段——多块时 session_key 带 `-pNNN` 块序后缀，块间不撞 transcripts upsert 键，长文档全量进库），markdown 内图片/链接引用纯文本天然保留（M70 精神）；无默认根（CLI 必填 `--path`）；**serve 增量调度经 `[ingest.roots]` 通道已通**（M75：`[ingest.roots] docs = ["<目录>"]` + `agents` 含 `"docs"` 即增量摄取；键存在即完全取代默认根）。公共层 extract.rs：30min 窗/20 消息切段、24k 截断、凭据脱敏必过滤、at 时间保真、machine=`hostname -s`。**会话图片引用占位（M70）**：claude-code adapter 对 message content 顶层与 tool_result 内的 image part 产占位行 `[图片 sha256=<64hex> mime=<m> bytes=<n>]`（指纹 = base64 解码后字节的 sha256；坏 base64/非 base64 形态退化 `sha256=?`），图片本体留源 JSONL（session_key+指纹可重扫定位），检索面不解码；tool_result 的 text 仍剥离（M35 契约不变）。三个消费面同键幂等收敛 `(owner, machine, session_id)`：
  - `lingtai ingest`：存量历史一次性导入（--since/--limit/--dry-run）；
  - serve `ingest_sched`：增量调度（`[ingest]` agents/interval_secs=300/quiet_secs=120；`agents` 空 = 不 spawn；水位复用 dream_state `ingest:<agent>:<path>` 键；事件 `ingest.scan`）；
  - session-end hook：Claude Code 会话结束上报（见本文 §4）。

  **docs 内嵌图片识别（M82，可选 `[llm.vision]`）**：给 docs 摄取配一个 VLM 端点，摄取时把 markdown 内嵌图片引用替换为带描述的占位行（沿 M70 占位行先例，此番携带描述文本）：

  ```markdown
  ![架构图](assets/arch.png)          # 替换前（未配置/失败时也保持此形态）
  [图片 alt="架构图" path="assets/arch.png" sha256="<16hex>"] 一张三层架构示意图，图中文字为……
  ```

  - **serve 路**：服务端配置 `[llm.vision]`（base_url/model/api_key——OpenAI 兼容多模态端点）+ M75 `[ingest.roots]` docs 增量调度；描述缓存落 `<data_dir>/imgcache/`。
  - **CLI 路**：**客户端**配置 `~/.lingtai/config.toml` 同形 `[llm.vision]` 段，`lingtai ingest docs --path <目录>` 消费；缓存落 `~/.lingtai/imgcache/`。**`lingtai config set` 未开此键通道——须手编 TOML**（见 [docs/configuration.zh-CN.md](configuration.zh-CN.md) §10）。
  - 边界集：仅识别内嵌**相对路径**引用 `![alt](rel)`——`http(s)://` 与绝对路径原样跳过；预处理 = 长边 >1568 等比缩 + JPEG q85（小图透传；GIF 取首帧）；缓存键 = **原图** sha256（图未变不再触发描述）；思考模型须配 `enable_thinking = false`。全链 fail-open：读取/解码/VLM 失败保留原行并计数（CLI 摘要行仅非零时附 `图片描述 X/失败 Y`）——文件摄取永不阻断。
  - PDF 摄取已裁定递延（内嵌图 + OCR 无成熟 Rust 件）——外部先转 markdown 再落 docs 根。

  各家 adapter 带实测**默认扫描根**（`default_roots()`，缺省用存在者；全缺时 `ingest` 报错列出默认根，用 `--path <root>` 指定）；SQLite 形态源一律**只读打开**（缺表/缺库 = 空扫描非错误）。

## 4. Agent 客户端接入（MCP）

lingtai 经 MCP 可接入**任意支持 MCP 的 Agent 客户端**——Claude Code、Codex CLI、Cursor、OpenCode、Gemini CLI、Windsurf、VS Code 等。MCP 之外，采集面另支持 13 家会话/文档源导入（11 家实现 adapter〔含 M74 docs 文档形态〕+ 2 stub——见 §3）。

### 4.1 通用 MCP 接入（任意客户端）

两种接入形态覆盖一切 MCP 客户端（按客户端配置形态任选）：

- **stdio 网关形态**：JSON 形客户端注册 `mcpServers.lingtai` 条目 / TOML 形客户端注册 `[mcp_servers.lingtai]` 段，启动命令为 `lingtai local`——每台机器的 stdio MCP 网关（缺省 `127.0.0.1:8421`），统一转发 serve；
- **http 形态**：指向 serve 端点 `http://<host>:8420/mcp`（streamable-http MCP；多用户模式普通用户直连 `/mcp` 自 M76 起被工具层身份钳制下可用——scope 锁 `personal:<sub>`、capture owner 强制、行级门；team/project 共享库作业的完整形态仍是持本人 token 的 local 网关，见 [architecture.md](architecture.md) §5）。

### 4.2 Claude Code 深度集成（`integrations/claude-code/`）

Claude Code 是集成最深的客户端：提供**完整集成物**（MCP settings 模板 + hooks 三脚本 + 记忆规范）；`lingtai install claude-code`（§4.6）自动接线，下述三步为手动方式（MCP wire 全貌见 [docs/api.md](api.md)）。目录实况：`hooks/`（三脚本）+ `settings.example.json` + `CLAUDE-memory.md`。

1. **MCP**：把 `settings.example.json` 的 `mcpServers.lingtai` 复制进项目（或 `~/.claude/settings.json`）；`env.LINGTAI_URL` 指向 serve 地址。
2. **Hooks**：把 settings 模板三处 hook 命令中的 `/path/to` 替换为本仓库实际路径；可选 env 见下方各脚本行（`LINGTAI_USER` / `LINGTAI_URL` / `LINGTAI_TOKEN`）。
3. **记忆规范**：把 `CLAUDE-memory.md` 并入项目 `CLAUDE.md`——先检索后回答、semantic 需两个独立场景验证等铁则见 §4.5。

**skill 分发（`lingtai gen --target skill-md`，M55）**：把 active procedural 记忆编译为 agentskills.io 兼容的 `lingtai-<id>/SKILL.md` 目录树，Claude Code（及 agentskills 生态）原生装载——同一批记忆的第三分发形态，与 agents-md（通用 Agent 客户端）/ cursor-rules（Cursor）并列（一次沉淀多端分发）。两种落盘形态：**项目级**——缺省 `--out` 落项目 `./.claude/skills`；**用户级**——`--out ~/.claude/skills`（跨项目的个人 skill 池）。产物是当前 active 集快照：记忆变更/删除后重跑 gen 即同步。暴露面提示：`--scope` 省略时拉取跨全部 scope——personal 记忆落盘项目目录后 `.claude/skills` 一进 git 即暴露，用 `--scope` 自限（项目级形态适合 `team:`/`project:` scope 记忆、用户级形态适合 personal）。完整形态与边界见 [docs/api.md](api.md) §5。

### 4.3 hooks 三脚本

- **`hooks/session-start.sh`**：注入 `lingtai index` 记忆索引（≤200 行目录视图，细节由 Agent 经 MCP 按需深读）；`LINGTAI_USER` 定 scope（缺省 `personal:default`）；lingtai 缺失 / 失败 / 空索引均静默退出 0，绝不阻塞会话。
- **`hooks/session-end.sh`**：读 stdin JSON 的 `transcript_path` / `session_id`，经 curl 直连 `POST /api/capture` 归档底账（不走 CLI——`LINGTAI_URL` 上报地址、`LINGTAI_TOKEN` 显式带凭证，serve 未开鉴权则不注入）。
- **`hooks/precompact.sh`**：明文 stdout 输出压缩前上下文提示（**Claude Code PreCompact 契约**：不支持 additionalContext；`{` 开头输出会被 JSON 解析无回退——故恒明文；官方每 hook 注入上限 **10000 字符**，超限保留前 10k + 追加官方截断标记）；自截断 120 行 / 9500 字符（留官方计法余量）；lingtai 缺失 / 失败 / 空索引静默退出 0，绝不阻塞压缩。

### 4.4 settings 模板（`settings.example.json`）

- `mcpServers.lingtai`：command `lingtai` + args `local`（每台机器的 stdio MCP 网关），env 注 `LINGTAI_URL`（token 经 `LINGTAI_TOKEN` 注入——env 优先于 `~/.lingtai/config.toml` 的 `[client] auth_token`，serve 未开鉴权则不配置不发送；模板内注释键用后须删）。
- 三 hook 模板：`SessionStart` / `SessionEnd` 直接挂对应脚本；`PreCompact` 带 `matcher: "manual|auto"`——两种压缩触发方式都过 precompact.sh。

### 4.5 记忆规范（`CLAUDE-memory.md`）

并入项目 `CLAUDE.md` 的 Agent 使用规范（按文件现行内容）：

- 会话启动检索：直接 `mem_search` 全类型混合检索（type 路由经评测判负淘汰，不按 type 分轮；配置 reranker 时命中自动重排，episodic 与 semantic 同池参与）；需要过程细节/出处时 `mem_source` 顺指针下钻——semantic 的 `lt:e:` 条目到情景原件（可再下钻），episodic 的 `lt:t:` 条目到 transcript 原文。
- 涉及既往工作/偏好/教训的问题，先 `mem_search` 检索再回答；用户说"记住这条 / 以后都这样"时调 `mem_add`（type 按 episodic=单次事件、procedural=固定流程、semantic=已验证规律选择；未经两个独立场景验证不得标 semantic）。
- 发现既有记忆有误/过时，不要在其上堆积相矛盾的 `mem_add`——改为提案修正：`mem_edit(id, ...)`（body/title/tags/confidence 至少一项；未传字段继承目标现值）或 `mem_deprecate(id, reason)`（reason 必填）。两者只创建 **pending 提案**——提案过门禁靠人审，人工批准前记忆不被改动（批准走既有审核面；deprecate 批准后记忆置 conflict——退出检索但可溯源）。提案进度用 `mem_get` 回查提案行，目标原件经 `mem_source` 顺 `lt:edit:` / `lt:deprecate:` 指针回溯。
- 检索命中的记忆在任务中实际被采纳（用到/采信）或判定无用/有误时，随手调 `mem_feedback(memory_id, signal, query?)` 上报——`signal` 二元：`"adopted"`（命中被采纳）/ `"rejected"`（无用或不对）；判断即报、无需攒批，`query` 尽量带原查询（供检索质量分析）。
- 新会话注入的【LingTai 记忆索引】只是目录，细节用 `mem_get` 深读；上下文压缩（/compact 或自动压缩）前会再次注入该索引——压缩后若发现线索丢失，以 `mem_search` 找回而非臆造。
- 服务端不可达时（MCP 调用失败 / `lingtai doctor` FAIL）fallback 到共享记忆本地副本：先读 `<shared_cache_dir>/MEMORY.md` 总索引，按 scope 定位后读子目录 `MEMORY.md`，或直接 Grep 该树（frontmatter 的 scope/type/tags 均可作 grep 锚点）。副本为 `manifest.toml` 的 `generated_at` 时刻快照，引用时如实标注；离线期间写操作不可用（如实告知用户，不臆造写入成功）。

### 4.6 快捷接入命令（`lingtai install` / `lingtai uninstall`）

`lingtai install <target>` 一键接入对应客户端——自动写入客户端侧集成物（MCP 注册 / hooks / 记忆规范）；`lingtai uninstall <target>` 对称卸载，只移除 install 写入的内容。五个 target：

| target | install 写入落点 |
|---|---|
| `claude-code` | MCP 注册 `~/.claude.json`（`mcpServers.lingtai`）+ hooks 三脚本 `~/.lingtai/hooks/`（`session-start.sh` / `session-end.sh` / `precompact.sh`，0755）+ hooks 配置 `~/.claude/settings.json`（SessionStart / SessionEnd / PreCompact merge）+ 记忆规范 `~/.claude/CLAUDE.md`（marker 段） |
| `codex` | `~/.codex/config.toml` 的 `[mcp_servers.lingtai]` 段 |
| `cursor` | `~/.cursor/mcp.json` 的 `mcpServers.lingtai` 键 |
| `gemini-cli` | `~/.gemini/settings.json` 的 `mcpServers.lingtai` 键（M63） |
| `opencode` | `~/.config/opencode/opencode.json` 的 `mcp.servers.lingtai` 键——OpenCode V2 两级键路径（`mcp` 下直挂服务器名的 V1 扁平形已废弃，不写），条目为异构形态 `{"type": "local", "command": ["<exe>", "local"]}`（argv 数组，M63） |

形态：五 target 注册的都是 **stdio 网关** `lingtai local`——`command` 为 install 运行时 lingtai 二进制的绝对路径（客户端拉起不依赖 PATH），command/args 两键形 `args = ["local"]`、OpenCode argv 数组形同列；写入的客户端配置不含任何凭证，凭证收敛在 `~/.lingtai/config.toml`（由 `local` 网关与 CLI 面读取）。已知边界：OpenCode 落点固定 `~/.config/opencode/opencode.json`，不读 `XDG_CONFIG_HOME` 重定向（五 target 中唯一 XDG 规范消费者）。

语义：install 重跑幂等（同段/键整体替换、hooks 条目收敛为恰一组、记忆规范 marker 段恒恰一段；客户端配置 JSON 损坏或 marker 段未闭合时报错——报错前已完成的部分写入就地保留，单步各自幂等，重跑收敛）；uninstall 对称移除 install 写入物——不动用户其他配置，无已安装内容即幂等无操作。装完重启客户端生效，`lingtai doctor` 验证服务端连通（未配置服务端地址先 `lingtai config init` + `lingtai config set server_url <serve 地址>`）。服务端开了 LDAP（M50）时凭证半步同样自助：`lingtai login`（用户名+密码 → token 写入 `[client] auth_token`，文件不存在骨架起步）替代管理员发 token——install 接线，login 递凭证。

§4.1–4.2 为手动方式（需要自定义路径 / 只接部分面时选用）。

## 5. 他牌记忆/rules 导入（`lingtai import`，M59）

`lingtai import` 把他牌记忆/rules 文件导入灵台——`gen` 的反向通道，与他牌规则格式闭环（业界参照：Claude `/import`、Codex `/import`、`/init` 吸收 `.cursor/rules`/`.windsurf`/`.clinerules`）。五格式（外加 `auto`）：

| 格式 | 源形态 | 解析 |
|---|---|---|
| `mirror` | 灵台自家 `memory_md`/OKF 条目 | frontmatter `type` / `scope` / `tags`（JSON 数组）/ `sources`（JSON）无损映射到条目 + body；`title` = frontmatter 键或首个 `# ` 标题 |
| `cursor-rules` | `.cursor/rules/*.mdc` | frontmatter `description`（title 参考位：首 `# ` 标题优先，缺席取 description 截 300 字符）/ `globs`（→ tags；数组与逗号/空格分隔串两形都吃）；body 即 content |
| `windsurf` | `.windsurf/rules/*.md` | frontmatter `trigger` / `description` → tags；body 即 content |
| `clinerules` | `.clinerules` 与自由 markdown（`CLAUDE.md` 式） | R-M59-2 拆条：每个 `## ` 二级标题一条（title = 标题文本），`### ` 三级子节归并入父条（不单独拆），无 `## ` 的文件整文件一条（title = 文件名 stem） |
| `agents-md` | 灵台 gen 产物 `AGENTS.md`（往返） | 头部 `> scope: <s>｜共 N 条` 行 → scope 缺省；`## 规则（semantic）` / `## 流程（procedural）` / `## 项目：<p>` 节 → type/scope 映射（项目节条目 scope=`project:<p>`、type 沿所在父节）；节内 `### <title>` 逐条；`> 来源: <ULID>` 尾注行剥离出 body；L0 摘要节与交接单节跳过（非记忆条目） |

`--format auto`（缺省）**逐文件**嗅探（混合目录合法），序：`.mdc` 扩展名 → cursor-rules；路径含 `.windsurf/` → windsurf；路径含 `.clinerules` → clinerules；正文含 agents-md 节头（`## 规则（semantic）` 或 `## 流程（procedural）`）→ agents-md；frontmatter `type:` 值为合法记忆类型 → mirror；其余 → clinerules（自由拆条兜底）。`--path`（缺省 `.`）吃目录（递归收集 `.md`/`.mdc`）或单文件；`--scope` / `--type` 为批级覆盖（连各格式解析值一并覆盖；type 缺省 `semantic`）；`--dry-run` 只解析 + 报告零网络；`--limit N` 至多导入条数（防误指大目录）。frontmatter 为手写简易解析（R-M59-5 零新依赖）：行级标量 `key: value`，支持引号串与 JSON 数组形 tags；嵌套/多行 YAML 不支持（遇不支持形跳过该键不炸）。

**source 键与幂等**：逐条经 `POST /api/memories/upsert-by-source` **直 active** 入库（watch 同族机器 source 语义——不走 REST save / mem_add 的 pending 通道；confidence 0.6），source 键 `import:<fmt>:<rel>#<n>`——每条唯一（`#<n>` = 文件内拆条序号，整文件条 `#0`；`rel` 相对 `--path` 根、分隔符统一 `/`）。同根重跑幂等：body 全同逐条计 `unchanged`（客户端内容比对守门零请求发出）、body 有变走服务端 update 分支（计 `updated`）；报告逐跑汇总 imported / updated / unchanged / skipped。`import:` 前缀刻意非 `lt:` 指针——`memories_by_source_prefix("import:")` 即批量认领口（下线/清理面）。边界：(a) 上送的 `mtime` 为文件 epoch 秒（f64，端点契约、与 watch 推送同形——参与 stale 仲裁）；(b) body 未变时 upsert 即 no-op——**只改已导入条目的 title/tags/scope/type 元数据，须先下线旧条目（source 前缀批量下线）再重导**；(c) `extra_sources`（mirror 条目原 `sources`、agents-md 条目来源 ULID）**不上送**（R-M59-7：冻结通道单 source 语义；溯源留驻源文件——往返溯源在文件侧保真）；(d) title/body/tags 过十条凭据 Redactor（他牌文件可能夹带 secret）；(e) 换 `--path` 根即换 `rel` ⇒ 铸新键新条目（幂等以「同根重跑」为前提）。安全网（R-M59-3）：版本链回滚 + source 前缀批量下线；配置了 governance `require_approval` 的写入仍按需拦。

**双向闭环**（一次沉淀、多格式互通——文字图）：

- **gen → 他牌**：`lingtai gen --target agents-md | claude-md | cursor-rules | skill-md` 把库内 active 记忆编译为 `AGENTS.md`（通用 Agent 客户端）、`CLAUDE.md`（M88 D1 回注——渲染与 agents-md 同构，marker 段合并不覆写用户手写内容；Claude Code 从项目根天然装载）、`.cursor/rules/*.mdc`（Cursor）、`.claude/skills` 目录树（Claude Code / agentskills 生态）——灵台记忆经他牌原生规则/skill 机制被消费；
- **他牌 → 灵台**：`lingtai import` 把他牌规则与记忆 markdown（`.cursor/rules`、`.windsurf/rules`、`.clinerules`、`CLAUDE.md` 等）以 `import:` source 键导回库——他牌规则成为可检索、可 dream 固化的记忆；
- **OKF 树**：`lingtai pull` 把共享记忆 OKF 文件树（mirror 格式 markdown）快照进 `shared_cache_dir` 供离线检索，`md` 导出面产出同款 mirror 格式——该树可在别处 `--format mirror` 重导入。
