# LingTai 灵台

[English](README.md) | 简体中文

> 灵台清明，万念有序。

**这是什么**：自托管的 Agent 记忆中枢服务（Rust workspace）。长期记忆与会话底账（transcripts）沉淀进同一个可插拔存储后端，作为唯一事实源——缺省 SQLite，单机零配置；团队部署切 PostgreSQL 三件套（事实表 + pgvector 向量 + pg_search BM25）。客户端（Claude Code、Codex、Cursor 等）经 MCP / REST 检索与写入；会话只注入 ≤200 行记忆索引，细节由 Agent 按需深读。

**给谁看**：想让编码 agent 跨会话记住事情的人——单机自用，或团队共用。**项目状态**：活跃开发中；对外接口与配置面受[冻结契约](docs/frozen-contracts.zh-CN.md)约束保持稳定。

## 特性

### 记忆核心

- **分层记忆**：离线管线（`dream`）经十级 pass（encode、audit、upgrade、merge、profile、decay、link、entity、promote）把原始转录蒸馏成 curated 记忆；LLM 产出经自动批准生效，版本链可回滚、全程审计
- **混合检索**：BM25 与向量两路 RRF 融合，可选精排（rerank）/ MMR / 查询改写；未配置向量时自动退化为纯 BM25，不报错
- **as-of 读**：`GET /api/memories/{id}?at=<RFC3339>` 按版本链快照重建记忆在 T 时刻的形态
- **记忆 TTL**：每条记忆可设过期时刻（`expires_at`，REST save 与 MCP `mem_add` 均可传，缺省永续）；过期行从列表与检索中隐去（`include_expired=true` 可见），数据保留、可逆
- **Transcripts 保留**：原始会话层自动过期，缺省 30 天（`[transcripts] retention_days`）；tombstone 式（content 清空、元数据与指针链保留），被引用与未提炼的豁免；`0` 恢复永续

### 治理

- **矛盾裁决**：`GET /api/conflicts` 审阅队列 + `POST /api/conflicts/{id}/resolve` 人工终态；版本链可回滚
- **dream run 审计**：每轮提炼带 `run_id`，`GET /api/dream/runs` 聚合与明细只读
- **untrusted 隔离**：capture 可选 `untrusted` 标记，防投毒——行照常落库、提炼跳过，读取不受影响
- **布尔排除**：检索支持 `not_type` / `not_scope` 排除段
- **命中级引用**：`SearchHit.sources` 溯源指针
- **数据导出与抹除（GDPR）**：jsonl/md 双格式导出（本人或超管）；分层抹除——个人数据物理删、审计流匿名化、共享团队资产不删
- **Agent 自编辑（提案门禁）**：agent 经 `mem_edit` / `mem_deprecate` 产提案，恒落 pending 人审，批准单事务生效
- **反馈信号**：`mem_feedback` 采集逐条采纳/否决信号，聚合按净负优先排序

### 图谱、交接、晋升

- **实体图谱 + 消歧**：从记忆抽取「实体-谓词-实体」三元组；同名判定三级递进——canonical 与别名精确命中优先，未命中走一次保守 LLM 批量判同，判 same 只落别名、canonical 名永不改写。检索结果附加 `graph_hits` 独立上下文块（不参与排序）
- **交接通道**：跨用户 / 跨机 / 跨 Agent 的会话交接单——自包含 bundle + 可下钻原文 + gen 注入
- **项目晋升**：curated 知识两级共享，personal → project → team；复制而非移动，指针可溯源

### 采集与客户端

- **多 Agent 采集**：10 家 agent 产品会话导入（另 2 家等格式样本），统一切段、凭证脱敏、时间保真
- **文档摄取**：`docs` 通道递归本地 `.md` 与 `.pdf` 目录（`lingtai ingest docs --path`，或 serve 端 `[ingest.roots]` 增量调度）；PDF 文本抽取纯 Rust 实现，失败文件跳过
- **他牌导入**：`lingtai import` 导入 Cursor、Windsurf、`.clinerules`、`CLAUDE.md` 等规则与记忆文件（五格式自动嗅探，落地即 active）
- **双向回注**：`gen` 反向分发五类 target（agents-md / claude-md / cursor-rules / skill-md / finetune-data）——与他牌导入构成闭环；写入 `CLAUDE.md` 走 marker 段合并，不覆写用户手写内容
- **一行接入**：`lingtai install claude-code|codex|cursor|gemini-cli|opencode`（对称卸载）；其他 MCP 客户端经 stdio 网关或 http 端点接入
- **LDAP 登录 + 多 token**：企业 LDAP/AD 认证，REST / UI 表单 / CLI `lingtai login` 三面自助、JIT 建号；一机一枚 token，可单枚吊销
- **MCP OAuth**：内置授权服务器——授权码 + PKCE + refresh token，public client 动态注册，零 JS 同意页。非超管直连在工具层被钳制：scope 锁 `personal:<sub>`、owner 强制、行级门

### 模型与评测

- **小模型分级**：`[llm.chat_small]` 把 dream 判别/抽取类 pass（audit、entity、link、merge、promote 等）路由到更便宜的 OpenAI 兼容端点，生成类 pass 留主 `[llm.chat]`；不配置则全走主模型
- **文档图片识别**：`[llm.vision]` 给 docs 摄取配多模态端点，内嵌图片替换为描述占位行；原图 sha256 键缓存，失败不阻塞
- **嵌入微调管线**：`lingtai gen --target finetune-data` 产 FlagEmbedding 契约 JSONL（LLM 生成查询 + 检索挖 hard negatives），附训练与切生产配方
- **公共基准评测**：`lingtai eval` 对 LoCoMo / LongMemEval（用户自备）跑本地检索与 QA 评测——对外可比数字，对内回归护栏

## Quickstart

### 1. 装

系统要求：macOS 或 Linux；Rust 1.85+。单机形态仅依赖 SQLite（内置，零外部服务）；团队形态需 PostgreSQL（含 pgvector 与 pg_search 扩展——见部署文档）。

```bash
cargo build --release          # 产物 ./target/release/lingtai
```

### 2. 起（SQLite 零配置即用）

```bash
./target/release/lingtai serve    # 缺省 bind 0.0.0.0:8420、数据目录 ./data；REST /api + MCP /mcp + Web UI
./target/release/lingtai doctor   # 连通性自检，任一握手失败退出码 1
```

另开终端冒烟：

```bash
export LINGTAI_URL=http://127.0.0.1:8420
./target/release/lingtai save "用户偏好 TOML 配置而非 YAML" --type semantic --title "配置格式偏好" --tags prefs
./target/release/lingtai search "配置偏好"   # save 恒落 pending，结果 STATUS=pending 属正常
./target/release/lingtai get <ULID>          # ULID 取自 save 末行 / search 表格 id 列
```

浏览器打开 `http://127.0.0.1:8420/` 即 Web UI（`/` 搜索、`/review` 审核、`/stats`、`/acl`、`/users`、`/graph`，全部零 JS）。客户端寻址可落盘免每次 export：`lingtai config set server_url http://127.0.0.1:8420`。REST / MCP / CLI 全参考见 **docs/api.zh-CN.md**，配置全参考见 **docs/configuration.zh-CN.md**，团队 PG 模板与部署形态见 **docs/deployment.zh-CN.md**。

### 3. 接入 Claude Code

接入物在 `integrations/claude-code/`（hooks 三脚本 + settings 模板 + 记忆规范）：

1. **MCP**：把 `settings.example.json` 的 `mcpServers.lingtai` 复制进项目（或 `~/.claude/settings.json`）；`env.LINGTAI_URL` 指向 serve 地址。
2. **Hooks**：把三处 hook 命令中的 `/path/to` 替换为本仓库实际路径；可选 env：`LINGTAI_USER`（索引 scope）/ `LINGTAI_URL` / `LINGTAI_TOKEN`（serve 开鉴权时的凭证）。
3. **记忆规范**：把 `CLAUDE-memory.md` 并入项目 `CLAUDE.md`（先检索后回答、semantic 需两个独立场景验证等铁则）。

以上三步可一行代劳：`lingtai install claude-code`（另有 `codex` / `cursor` / `gemini-cli` / `opencode`；对称卸载 `lingtai uninstall`；写入落点见 **docs/integrations.zh-CN.md** §2.2）。其他 MCP 客户端的接入形态（stdio 网关 / http 端点）亦见该文档。

## 文档

文档权威序：docs/ 板块（以代码为准）> 本 README；`docs/specs/` 与 `.superpowers/sdd/` 为过程档案，不作现行事实源。各文档双语（`X.md` 英文、`X.zh-CN.md` 中文），开头均有导读。

| 文档 | 内容 |
|---|---|
| README.zh-CN.md（本文） | 入口：装 / 起 / 接三步 + 特性一览 + 评测结果 |
| docs/architecture.zh-CN.md | 架构全景（含五层架构、检索管线、dream 十 pass 三张图）：五层 / 数据模型（19 表）/ 检索 / 提炼 / 图谱 / 交接 / 晋升 / 安全 / 已知边界 |
| docs/api.zh-CN.md | 接口全景：REST 58 路由 / MCP 8 工具 / Web UI 29 路由 / CLI 19 子命令 + 溯源指针族 |
| docs/configuration.zh-CN.md | 配置全参考：服务端 / 客户端 / `[llm.*]` / `[dream]` / `[search]` / `[ingest]` / `[governance]` 逐键说明 |
| docs/deployment.zh-CN.md | 部署形态（含拓扑图）：SQLite / PG 三件套 / 单写者守卫 / 快照灾备 / schema 迁移 / 图引擎 |
| docs/integrations.zh-CN.md | 客户端接入 + 13 适配器采集矩阵 + 他牌导入 + Claude Code 深度集成 + watch / pull |
| docs/testing.zh-CN.md | 测试体系 / 容器矩阵 / 测试陷阱 / 验收 / 评测全貌与完整读数 |
| docs/frozen-contracts.zh-CN.md | 冻结契约条款全文 |
| `docs/specs/`（四件） | 过程档案：主 spec 汇总 / 记忆分层 / 交接通道 / 实体图谱 |

「为什么」的裁决账本：`.superpowers/sdd/<plan>/progress.md`。

## 测试

```bash
scripts/test-all.sh   # 标准入口四段 fail-fast：workspace 测试（--all-targets）/ examples / clippy / fmt
                      # 日志落 target/test-all.log，尾行 `== test-all EXIT rc=N ==` 是完成标记
```

PG / 图引擎真库用例依赖容器矩阵（`lingtai-pg17-all` @15436 + Neo4j @17687）；**容器未起时静默降级只跑 sqlite——全绿 ≠ 双后端真跑了**。测试陷阱与验收细节 → **docs/testing.zh-CN.md**。

### 评测结果（公共基准）

LoCoMo 与 LongMemEval（检索 = 本地 bge-m3-mlx-8bit 混合 BM25+向量；QA judge = 本地 Qwen3.6-35B 严格 0/1；QA 上下文 top-5；数据集用户自备、永不内置）：

| 数据集 | 检索 R@5 / R@20 / MRR | QA（严格 0/1） |
|---|---|---|
| LoCoMo | 0.5193 / 0.7172 / 0.4287 | **0.4225** |
| LongMemEval oracle | 0.4981 / 0.7186 / 0.5154 | **0.4262** |

- **跨系统可比性**：本 QA judge 严格 0/1（Mem0 类基准按数值 ≥0.5 计正确）——两种口径的数字不可直接对比。QA 上下文窗为 top-5（加窗在本仓库实测为负收益）。
- **天花板如实披露**：bge-m3 下 r@20 ≈ 0.716–0.719——三独立语料交叉印证（gold 双路 top-100 都不进），公共基准 QA 准确率被此封顶。
- **嵌入选型终局**：Qwen3-Embedding 族两轮 A/B（0.6B 双召回位负 6-7pp；8B 满血持平判负）——bge-m3 留任默认；抬升天花板的剩余路径是领域微调。
- 完整读数（六类分层、选型全臂、图路 A/B）→ **docs/testing.zh-CN.md**。

## 许可

[MIT](LICENSE)
