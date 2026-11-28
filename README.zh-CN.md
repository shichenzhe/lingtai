# LingTai 灵台

[English](README.md) | 简体中文

> 灵台清明，万念有序。

自托管的 Agent 记忆中枢服务（Rust workspace）：以可插拔存储后端（**缺省 SQLite** 单机零配置；团队部署切 PostgreSQL 三件套——事实表 + pgvector 向量 + pg_search BM25）为唯一事实源沉淀记忆与会话底账，经 MCP / REST 统一供 Claude Code、Codex、Cursor 等客户端检索与写入；会话只注入 ≤200 行记忆索引，细节由 Agent 按需深读。

## 特性

- **交接通道**：跨用户 / 跨机 / 跨 Agent 的会话交接单——自包含 bundle + 可下钻会话原文 + gen 注入
- **实体图谱 + 消歧**：dream 从记忆抽「实体-谓词-实体」三元组图，三级判同（canonical/别名精确命中 → 一次保守批量 LLM 判同——same 落别名、canonical 名永不改）；检索结果附 `graph_hits` 独立上下文块（候选名集 = canonical ∪ 别名）
- **as-of 读**：`GET /api/memories/{id}?at=<RFC3339>` 回 T 时刻的行形态，版本链快照直取重建（additive `as_of`/`as_of_version` 双键、quiet 读——M57）
- **Transcripts 保留（M83）**：原始会话层自动过期——默认启用 30 天（`[transcripts] retention_days`，业界对齐 Claude Code 本地转录清理口径），tombstone 式（content 清空、元数据与 `lt:t:` 指针链保留），被 active 引用与 dream 未提炼豁免；`0` 恢复永续
- **记忆 TTL（M85）**：逐条可选过期时刻——REST save / MCP `mem_add` 收可选绝对 `expires_at`（RFC3339，缺省永续），过期行读面动态隐身（列表/检索缺省滤、`include_expired=true` 可见、get 带字段直取），数据不动可逆（无清理 pass、版本链可回滚）
- **治理包（M86）**：矛盾裁决 REST 面（`GET /api/conflicts` 审阅队列 + `POST /api/conflicts/{id}/resolve` 人工终态——四分支状态机、版本链可回滚）；dream run 审计资源（`run_id` 调度轮贯穿 + `GET /api/dream/runs` 聚合/明细只读面）；TTL 后的 untrusted 隔离（capture 可选 `untrusted` 标记——行照常落库、提炼跳过防污染）；布尔 NOT 检索（`not_type`/`not_scope` 排除段）；命中级引用 sources（`SearchHit.sources` 溯源指针）
- **多 Agent 采集**：10 家 Agent 会话原始数据导入（+ 2 stub），切段 / 脱敏 / 时间保真公共层
- **他牌记忆/rules 导入**：`lingtai import` 导入 Cursor / Windsurf / `.clinerules` / `CLAUDE.md` 规则与记忆文件（五格式 + auto 嗅探、`import:` source 键、直 active）——与 `gen` 的 agents-md / claude-md（M88，marker 段合并不覆写用户手写内容）/ cursor-rules / skill-md 分发构成双向闭环（M59）
- **LDAP 登录 + 多 token**：企业 LDAP/AD 认证——REST / UI 表单 / CLI `lingtai login` 三面自助接入、JIT 建号；一机一枚 token，可单枚吊销（v16 `user_tokens`）
- **MCP OAuth（远程托管形态）**：内置轻量 AS——授权码 + PKCE S256、public client 动态注册、零 JS 同意页；JWT（HS256，super claim 跟随授权者）走第五认证通道（M73）。非超管直连会话在工具层被服务端钳制——scope 锁 `personal:<sub>`、owner 强制、行级门；/mcp 超管专用门退役（M76–M78）
- **嵌入微调数据管线**：`lingtai gen --target finetune-data`——LLM 生成查询 + 检索挖 hard negatives 产 FlagEmbedding 契约 JSONL，附训练/验收/切生产配方（M77）
- **判别小模型分级**：`[llm.chat_small]` 把 dream 判别/抽取类 pass（audit / audit_write / entity / link / merge / promote）路由到更便宜的 OpenAI 兼容端点，encode/upgrade/profile 留主 `[llm.chat]`——不配置 = 全走主模型零漂移（M82）
- **文档图片识别**：`[llm.vision]` 给 docs 摄取配 OpenAI 兼容多模态端点——markdown 内嵌相对路径图片引用替换为描述占位行（`[图片 alt=… path=… sha256=…] <描述>`，沿 M70 占位行先例），原图 sha256 键缓存、长边 1568 + JPEG q85 预处理、失败 fail-open（M82）
- **PDF 摄取（M87）**：docs 通道直吃 `.pdf`——`lingtai ingest docs --path` 与 serve `[ingest.roots]` 同通道 md/pdf 混合递归，pdf-extract 纯 Rust 文本抽取（零外部二进制），抽取失败文件级跳过；pdf 键域独立（rel_path 保扩展）防与 md 同名互覆
- **per-user 数据导出与抹除**：GDPR 面——jsonl/md 双格式导出（本人或超管）+ 分层抹除（M56：个人数据物理删、审计流匿名化、tombstone 自证；共享团队资产不删）
- **Agent 自编辑（过门禁提案）**：agent 经 `mem_edit` / `mem_deprecate` 产编辑/废弃提案（M51）——提案恒落 pending 人审，批准经既有审核面单事务生效
- **反馈信号**：`mem_feedback` / `POST /api/feedback` 采集逐条采纳/否决信号（M52）；聚合净负优先排序，闭环检索质量
- **记忆分层**：dream 十级 pass 离线固化（encode / audit / upgrade / merge / profile / decay / link / entity / promote），LLM 产出自动批准生效
- **项目晋升**：personal → project → team 两级共享知识晋升（双活、指针可溯源）
- **混合检索 + rerank**：BM25 + 向量两路 RRF 融合，条件精排 / MMR / 查询改写——未配置时零漂移

各特性详情按下方文档地图进对应板块。

## Quickstart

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
./target/release/lingtai search "配置偏好"   # save 恒落 pending，search 结果 STATUS=pending 属正常
./target/release/lingtai get <ULID>          # ULID 取自 save 末行 / search 表格 id 列
```

浏览器打开 `http://127.0.0.1:8420/` 即 Web UI（`/` 搜索、`/review` 审核、`/stats`、`/acl`、`/users`、`/graph`，全部零 JS）；客户端寻址可落盘免每次 export：`lingtai config set server_url http://127.0.0.1:8420`。REST 路由 / MCP wire / CLI 全参考 → **docs/api.zh-CN.md**；配置全参考 → **docs/configuration.zh-CN.md**；团队 PG 模板 `config.server.example.toml` 与部署形态 → **docs/deployment.zh-CN.md**。

### 3. 接入 Claude Code

接入物在 `integrations/claude-code/`（hooks 三脚本 + settings 模板 + 记忆规范；详情与陷阱 → **docs/integrations.zh-CN.md**）：

1. **MCP**：把 `settings.example.json` 的 `mcpServers.lingtai` 复制进项目（或 `~/.claude/settings.json`）；`env.LINGTAI_URL` 指向 serve 地址。
2. **Hooks**：把三处 hook 命令中的 `/path/to` 替换为本仓库实际路径；可选 env：`LINGTAI_USER`（索引 scope）/ `LINGTAI_URL` / `LINGTAI_TOKEN`（serve 开鉴权时的凭证）。
3. **记忆规范**：把 `CLAUDE-memory.md` 并入项目 `CLAUDE.md`（先检索后回答、semantic 需两个独立场景验证等铁则）。

Claude Code / Codex / Cursor / Gemini CLI / OpenCode 一行接入：`lingtai install claude-code|codex|cursor|gemini-cli|opencode`（对称卸载 `lingtai uninstall`；写入落点见 **docs/integrations.zh-CN.md** §4.6）。其他 MCP 客户端：客户端全景与通用 MCP 两形态接入（stdio 网关 / http 端点）见 **docs/integrations.zh-CN.md**——任意支持 MCP 的客户端均可接入。

## 文档

文档权威序：docs/ 板块（以代码为准的事实权威）> 本 README；`docs/specs/` 与 `.superpowers/sdd/` 为过程产出记录（历史档案，不作现行事实源）。

| 文档 | 内容 |
|---|---|
| README.zh-CN.md（本文） | 入口：装 / 起 / 接三步 + 特性一览 + 测试入口 |
| docs/architecture.zh-CN.md | 架构全景：五层 / 数据模型 / 检索管线 / dream 十级 pass / 记忆与实体图谱 / 交接 / 晋升 / 安全治理 / 已知边界 |
| docs/api.zh-CN.md | REST 52 路由全参考 + MCP wire + CLI 19 子命令全表 + 溯源指针族 |
| docs/configuration.zh-CN.md | 配置全参考（服务端 / 客户端 / `[llm.*]` / `[dream]` / `[search]` / `[ingest]` / `[governance]`） |
| docs/deployment.zh-CN.md | 部署形态：SQLite / PG 三件套三形态 / 单写者守卫 / 快照灾备 / 图引擎 |
| docs/integrations.zh-CN.md | 客户端全景（MCP 两形态接入）+ 多 Agent 采集支持矩阵 + 他牌记忆/rules 导入（`lingtai import`，五格式）+ Claude Code 深度集成与 hooks + watch / pull 消费面 |
| docs/testing.zh-CN.md | 测试体系 / 容器矩阵 / 测试陷阱 / accept 验收 / eval 评测 |
| docs/frozen-contracts.zh-CN.md | 冻结契约条款全文（accept 脚本冻结 / config 零生效键 / MCP wire 稳定 / 零漂移铁则 / stats 五键） |
| `docs/specs/`（四件） | 过程产出记录（历史档案）：主 spec 汇总 / 记忆分层与自动批准 / 交接通道 / 实体图谱——不作现行事实源，现行方案见 docs/ 板块 |

「为什么」的账本（裁决链全记录）：`.superpowers/sdd/<plan>/progress.md`。

## 测试

```bash
scripts/test-all.sh   # 标准入口四段 fail-fast：workspace 测试（--all-targets）/ examples / clippy / fmt
                      # 日志落 target/test-all.log，尾行 `== test-all EXIT rc=N ==` 是完成标记
```

PG / 图引擎真库用例依赖容器矩阵（单容器三库 `lingtai-pg17-all` @15436 + Neo4j @17687，DSN 缺省值已内置于脚本）；**容器未起时用例静默降级只跑 sqlite——全绿 ≠ 双后端真跑了**。测试陷阱、accept-m3 验收与 eval 评测全貌 → **docs/testing.zh-CN.md**。
