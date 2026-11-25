# 同步、采集与集成（integrations）

> **定位**：本文件是 LingTai 同步采集集成面的权威文档——watch 同步、离线共享缓存（`lingtai pull`）、多 Agent 会话采集（`lingtai-ingest`）与 Claude Code 接入物（hooks 三脚本 / settings 模板 / 记忆规范）。接入物源码在 `integrations/claude-code/`（hooks 在其 `hooks/` 子目录）。

## 1. watch 同步

- **watch**：定时 pull（`/api/memories?status=active`，分页）+ push（upsert-by-source，mtime 仲裁：服务器较新 → `skipped_stale` 跳过）；**初始对齐 pull-then-push**（防旧本地覆盖新服务器）；auto memory 目录文件事件防抖触发 push / 定时 pull。命中 require_approval 时 push 落 pending（写入治理见 [architecture.md](architecture.md)）。配置 `shared_cache_dir` 后顺带刷 OKF 共享树。

## 2. 离线共享缓存（`lingtai pull`）

- **离线共享缓存（`lingtai pull`）**：从 serve 拉共享记忆 OKF 文件树落 `shared_cache_dir`（MEMORY.md / profile.md / manifest.toml；原子落盘 + manifest），断网时本地树兜底检索。

## 3. 多 Agent 会话采集（`lingtai-ingest`）

- **多 Agent 会话采集（`lingtai-ingest`）**：registry 10 家可解析 agent（claude-code / codex / gemini-cli / opencode / pi / cursor / trae 同文件双实例 / workbuddy / deepseek-harness / qoder）+ 2 个 stub 等格式样本（qwen-office / doubao-work——registry 报错指路）。公共层 extract.rs：30min 窗/20 消息切段、24k 截断、凭据脱敏必过滤、at 时间保真、machine=`hostname -s`。三个消费面同键幂等收敛 `(owner, machine, session_id)`：
  - `lingtai import`：存量历史一次性导入（--since/--limit/--dry-run）；
  - serve `ingest_sched`：增量调度（`[ingest]` agents/interval_secs=300/quiet_secs=120；`agents` 空 = 不 spawn；水位复用 dream_state `ingest:<agent>:<path>` 键；事件 `ingest.scan`）；
  - session-end hook：Claude Code 会话结束上报（见本文 §4）。

## 4. Claude Code 接入物（`integrations/claude-code/`）

目录实况：`hooks/`（三脚本）+ `settings.example.json` + `CLAUDE-memory.md`。

### 4.1 hooks 三脚本

- **`hooks/session-start.sh`**：拉 gen（agents-md，含交接单注入段）注入会话起点（`--machine`/`--agent` 同源上报）；LINGTAI_USER 定 scope。
- **`hooks/session-end.sh`**：上报 transcripts（SessionEnd → capture）。
- **`hooks/precompact.sh`**：明文 stdout 输出压缩前上下文提示（**Claude Code PreCompact 契约**：不支持 additionalContext；`{` 开头输出会被 JSON 解析无回退——故恒明文）；自截断 120 行 / 9500 字符（10k 限制内）。

### 4.2 settings 模板（`settings.example.json`）

- `mcpServers.lingtai`：command `lingtai` + args `local`（每台机器的 stdio MCP 网关），env 注 `LINGTAI_URL`（token 经 `LINGTAI_TOKEN` 注入——env 优先于 `~/.lingtai/config.toml` 的 `[client] auth_token`，serve 未开鉴权则不配置不发送；模板内注释键用后须删）。
- 三 hook 模板：`SessionStart` / `SessionEnd` 直接挂对应脚本；`PreCompact` 带 `matcher: "manual|auto"`——两种压缩触发方式都过 precompact.sh。

### 4.3 记忆规范（`CLAUDE-memory.md`）

随 gen 注入 / 会话引用的使用规范（按文件现行内容）：

- 会话启动检索：直接 `mem_search` 全类型混合检索（M36 终局裁定 A3-1 type 路由判负，不按 type 分轮；配置 reranker 时命中自动重排，episodic 与 semantic 同池参与）；需要过程细节/出处时 `mem_source` 顺指针下钻——semantic 的 `lt:e:` 条目到情景原件（可再下钻），episodic 的 `lt:t:` 条目到 transcript 原文。
- 涉及既往工作/偏好/教训的问题，先 `mem_search` 检索再回答；用户说"记住这条 / 以后都这样"时调 `mem_add`（type 按 episodic=单次事件、procedural=固定流程、semantic=已验证规律选择；未经两个独立场景验证不得标 semantic）。
- 新会话注入的【LingTai 记忆索引】只是目录，细节用 `mem_get` 深读；上下文压缩（/compact 或自动压缩）前会再次注入该索引——压缩后若发现线索丢失，以 `mem_search` 找回而非臆造。
- 服务端不可达时（MCP 调用失败 / `lingtai doctor` FAIL）fallback 到共享记忆本地副本：先读 `<shared_cache_dir>/MEMORY.md` 总索引，按 scope 定位后读子目录 `MEMORY.md`，或直接 Grep 该树（frontmatter 的 scope/type/tags 均可作 grep 锚点）。副本为 `manifest.toml` 的 `generated_at` 时刻快照，引用时如实标注；离线期间写操作不可用（如实告知用户，不臆造写入成功）。
