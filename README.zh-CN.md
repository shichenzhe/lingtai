# LingTai 灵台

[English](README.md) | 简体中文

> 灵台清明，万念有序。

**这是什么**：自托管的 Agent 记忆中枢服务（Rust workspace）。长期记忆与会话底账（transcripts）沉淀进同一个可插拔存储后端，作为唯一事实源——缺省 SQLite，单机零配置；团队部署切 PostgreSQL 三件套（事实表 + pgvector 向量 + pg_search BM25）。客户端（Claude Code、Codex、Cursor 等）经 MCP / REST 检索与写入；会话只注入 ≤200 行记忆索引，细节由 Agent 按需深读。

**给谁看**：想让编码 agent 跨会话记住事情的人——单机自用，或团队共用。**项目状态**：活跃开发中；重构期契约面（wire 面=预告性破坏、绝不静默漂移）记录于[契约文件](docs/frozen-contracts.zh-CN.md)。

## 特性

### 记忆核心

- **分层记忆**：离线管线自动把会话蒸馏成结构化记忆——六 pass 提炼，产出可回滚、全程审计
- **置顶记忆**：人可逐条置顶任何 active 记忆——置顶档每次会话启动全文注入，带单条与总量预算；只有人能置顶 / 取消，dream 不自动归档置顶行、对它的提案恒留人审（CLI `lingtai memory pin / unpin / pinned`，或 WebUI 的行内开关）
- **混合检索**：关键词与语义双路融合，可选精排与查询改写（效果见下方评测结果）
- **记忆 TTL**：每条可设过期时刻，过期自动隐去、数据可逆
- **到期触发**：约定/待办可挂到期时刻，后台扫描到期提醒、会话启动注入（TTL 的镜像——到点浮现 vs 到点消失）
- **历史回读**：任意记忆可回到过去任一时刻的形态
- **会话保留**：原始记录缺省 30 天自动过期（可调、可关），提炼后的记忆长存

### 治理

- **人工把关**：agent 的编辑与弃用在个人库按与新增写入相同的自动审策略生效（同调用内应用，版本链可回滚）；团队 / 项目库仍待人审；提炼产出自动生效但版本链可回滚
- **矛盾裁决**：检测到记忆冲突自动进审阅队列，人工终态
- **防投毒**：四层相互独立的防线——未批准的写入对检索不可见、写入时矛盾预检把可疑行标记进人审、溯源指针把每条记忆追到来源、不可信采集整体跳过提炼（防御矩阵见 docs/architecture.zh-CN.md §8.4）
- **数据权利（GDPR）**：双格式导出、分层抹除

### 图谱与协作

- **实体图谱**：自动抽取实体关系，检索附加图谱上下文（不干扰排序）
- **会话交接**：跨用户、跨机、跨 Agent 的交接单；Agent 经 MCP 列单读单（`handoff_list` / `handoff_get`），只在用户明确同意后代为接手（`handoff_accept`）；Claude Code 会话启动即注入活跃交接单目录
- **知识晋升**：个人 → 项目 → 团队两级共享

### 接入

- **多源采集**：10 家 agent 产品会话 + 本地文档（md/pdf）摄取
- **他牌迁入**：Cursor、Windsurf、`CLAUDE.md` 等规则与记忆导入，与五类分发 target 构成双向闭环
- **一行接入**：`lingtai install` 直连五大客户端；任意 MCP 客户端均可接入
- **企业认证**：LDAP/AD 登录（带失败登录限流与审计）、一机一枚 token；远程 MCP 走 OAuth

### 进阶

- **模型分级**：判别任务路由小模型；文档图片识别；嵌入微调数据产出
- **评测**：内置公共基准与回归评测（结果见下）

以上为速览；逐项能力、接口与配置全参考见[文档地图](#文档)。

## 评测结果（公共基准）

模型（全部本地运行）：嵌入 `bge-m3-mlx-8bit`；精排 `bge-reranker-v2-m3`（仅「混合+精排」行启用）；QA 生成与判分 `Qwen3.6-35B-A3B-4bit`（严格 0/1）。QA 上下文 top-5；数据集 LoCoMo 与 LongMemEval oracle，用户自备。

| 检索形态 | LoCoMo R@5/R@20/MRR | LoCoMo QA | LongMemEval R@5/R@20/MRR | LongMemEval QA |
|---|---|---|---|---|
| 纯 BM25（仅关键词） | 0.3579 / 0.4891 / 0.2964 | 0.2806 | 0.3965 / 0.5613 / 0.3900 | 0.3429 |
| 混合（BM25+向量 RRF） | 0.5193 / 0.7172 / 0.4287 | 0.4225 | 0.4981 / 0.7186 / 0.5154 | 0.4262 |
| 混合（千问嵌入 0.6B+官方前缀） | 0.5082 / 0.7029 / 0.4127 | 0.4094 | — | — |
| 混合（千问嵌入 8B，4096 维+官方前缀） | **0.5718** / **0.7563** / 0.4585 | **0.4595** | — | — |
| 混合+精排（rerank） | **0.6826** / 0.7172 / **0.6409** | **0.5266** | **0.5513** / 0.7186 / **0.5231** | **0.4452** |
| 混合+精排（千问 reranker 0.6B） | 0.6648 / 0.7172 / 0.5703 | 0.5096 | — | — |
| 混合+宽上下文（top-200，融合窗 240） | 0.4928 / 0.6871 / 0.4154 | **0.6199** | — | — |

- 向量路（BM25→混合）在两语料上都带来约 +23pp 的 R@20 召回；精排增益不对称——LoCoMo（多跳为主）MRR +49.5%、QA +10.4pp，LongMemEval（多会话/时序为主）MRR +1.5%、QA +1.9pp。精排只在窗口内重排，不改召回并集（R@20 恒定）。
- **纯 BM25 那一行早于 2026-12-14 的大小写折叠。** 此后两后端的 BM25 都折大小写，`macOS` 与 `macos` 在两形态上返回同一集合（PG 上大写查询词原先是零命中）。用仓库自己的评测入口重跑 LoCoMo 检索臂，改前 → 改后：0.3576 / 0.4891 / 0.2964 → 0.3685 / 0.5023 / 0.3103。表里保留折叠前的那一行，是因为它的 QA 列量在同一份折叠前的检索上；PG 在公共题集上的配对增益是 +5.8pp R@5、+7.8pp R@20（读数与配对噪声行见 testing §2.7）。混合行没有重跑——它们的 BM25 路随同一改动。
- **千问嵌入对照（LoCoMo）**：0.6B（官方前缀、dims 1024）比 bge-m3 低 1.1–1.6pp；**8B（4096 维+官方前缀）全面超越 bge-m3**——R@5 +5.3pp、R@20 +3.9pp、QA +3.7pp。中文自有语料上 8B 持平（两轮选型见 testing §2.3）——bge-m3 中文留任，英文重负载场景换 Qwen3-8B 有现实收益（代价 4096 维+推理慢数倍）。千问 reranker 0.6B 的 MRR 比 bge-reranker-v2-m3 低 7.1pp，bge reranker 留任。
- **自有语料（devqa，本仓库生产会话数据）**：258 问 × 1325 记忆——混合检索 sqlite R@5/MRR 0.8359/0.7918、PG 0.8776/0.8386、PG+精排 0.9102/0.9057（R@20 三臂持平 ~0.942）；另一冻结库（219 问 × 1342）混合基线 R@5/R@20/MRR 0.9312/0.9702/0.8388、QA 0.8394——真实分布语料的召回与 QA 显著高于对抗性公共基准。
- **图谱补全（graph_hits）**：实体图谱以独立上下文块附加（不参与排序）。自有语料 A/B（218 问；实体库 2978 实体/2695 关系）：QA 0.5275 → 0.5596（+3.2pp），覆盖 96.3% 查询——单次读数，弱显著。对照：把图放进排序（第三路 RRF）曾实测 MRR -19.4%，已移除——图的价值在排序之外消费。
- **跨系统可比性**：本 QA judge 严格 0/1（Mem0 类基准按数值 ≥0.5 计正确），两种口径不可直接对比；Mem0 基准的上下文窗是 top-200——同口径对照下（LoCoMo、宽融合窗）QA **0.6199**，窗口曲线 5→20→200 为 0.4225 / 0.5405 / 0.6199（宽上下文窗是 QA 正增益；与伤排序的融合窗是两层不同窗口，见 testing）。可比半边：`--judge-form lenient` 以公开 ≥0.5 口径跑 judge（宽松臂读数可直接对照 Mem0/Zep 公开数字），且每份 eval 报告自动带检索 P50/P95/P99 延迟（testing.md §2.1 同口径表），与 `/metrics` token 计量互补。
- **召回天花板（如实）**：r@20 ≈ 0.716–0.719 三语料一致，是缺省融合窗（hybrid_recall=30）的构造性上限——宽融合窗下 R@100 0.8619 / R@200 0.9103 可召回深位 gold，代价是排序读数下降；嵌入模型的受限面在 R@200 之外的深尾。
- 完整读数（六类分层、嵌入选型全臂、图路 A/B）→ **docs/testing.zh-CN.md**。

## Quickstart

### 1. 装

一键安装（预编译产物，GitHub Releases；macOS arm64/x64 + Linux x64/arm64 + Windows x64）：

```bash
curl -fsSL https://raw.githubusercontent.com/shichenzhe/lingtai/main/install.sh | sh
```

Windows（PowerShell）：

```powershell
irm https://raw.githubusercontent.com/shichenzhe/lingtai/main/install.ps1 | iex
```

缺省装 `~/.local/bin`（Windows `%LOCALAPPDATA%\lingtai\bin`）；unix 下不在 PATH 时自动追加 shell rc（Windows 经注册表写用户 PATH）；重跑即升级。指定版本 `--version vX.Y.Z` / `$LINGTAI_VERSION`；镜像基座 `$LINGTAI_DOWNLOAD_BASE`；自定目录 `--install-dir`。Linux 产物要求 glibc ≥ 2.35 + libssl3——2022 后主流发行版满足，但 RHEL/Alma/Rocky 9（glibc 2.34）不满足；更多见 docs/deployment.zh-CN.md「分发与安装」。

或用 Docker（镜像 `ghcr.io/shichenzhe/lingtai`——linux amd64/arm64 多架构，由发布管线发布）：

```bash
docker pull ghcr.io/shichenzhe/lingtai:latest
docker run -p 8420:8420 ghcr.io/shichenzhe/lingtai:latest          # 零配置 SQLite serve
# 团队 PostgreSQL 一键 compose：deploy/compose/（db 镜像 lingtai-pg17-all：pg_search + pgvector + Apache AGE，本地构建——environments/cluster/README.md）
```

源码构建（备选）：`cargo build --release`（Rust 1.91+，产物 `./target/release/lingtai`）。

### 2. 起（SQLite 零配置即用）

```bash
lingtai serve    # 缺省 bind 0.0.0.0:8420、数据目录 ./data；REST /api + MCP /mcp + Web UI
lingtai doctor   # 连通性自检，任一握手失败退出码 1
```

另开终端冒烟：

```bash
export LINGTAI_URL=http://127.0.0.1:8420
lingtai memory add "用户偏好 TOML 配置而非 YAML" --type semantic --title "配置格式偏好" --tags prefs
lingtai memory search "配置偏好"   # 零配置 serve 自动批准写入（STATUS=active）；开鉴权且未设 [governance] auto_approve_min_confidence 时新记忆留 pending 待审
lingtai memory get <ULID>          # ULID 取自 memory add 末行 / search 表格 id 列
```

浏览器打开 `http://127.0.0.1:8420/` 即 Web UI——`/` 跳转 `/app` 静态工作台（检索、记忆、审核、统计、实体与管理页；原生 JS 走 REST，无构建步骤）。工作台随二进制一起交付：静态资源在构建期内嵌，运行时若工作目录（或源码树）下有 `static/` 则磁盘文件优先。客户端寻址可落盘免每次 export：`lingtai config set server_url http://127.0.0.1:8420`。REST / MCP / CLI 全参考见 **docs/api.zh-CN.md**，配置全参考见 **docs/configuration.zh-CN.md**，团队 PG 模板与部署形态见 **docs/deployment.zh-CN.md**。

### 3. 接入 Claude Code

接入物在 `integrations/claude-code/`（hooks 三脚本 + settings 模板 + 记忆规范）：

1. **MCP**：把 `settings.example.json` 的 `mcpServers.lingtai` 复制进项目（或 `~/.claude/settings.json`）；`url` 指向 serve 地址（`…/mcp`），开鉴权时确保会话环境可见 `LINGTAI_TOKEN`（未开鉴权删除 `headers` 段）。
2. **Hooks**：把三处 hook 命令中的 `/path/to` 替换为本仓库实际路径；可选 env：`LINGTAI_USER`（索引 scope）/ `LINGTAI_URL` / `LINGTAI_TOKEN`（serve 开鉴权时的凭证）。
3. **记忆规范**：把 `CLAUDE-memory.md` 并入项目 `CLAUDE.md`（先检索后回答、semantic 需两个独立场景验证等铁则）。

以上三步可一行代劳：`lingtai install claude-code`（另有 `codex` / `cursor` / `gemini-cli` / `opencode`；对称卸载 `lingtai uninstall`；写入落点见 **docs/integrations.zh-CN.md** §2.2）。其他 MCP 客户端的接入形态（http 端点为缺省 / stdio 网关可选）亦见该文档。

## 文档

文档权威序：docs/ 板块（以代码为准）> 本 README；`docs/archive/`（已收口的 specs 与实施 plans，2026-12-12 归档）、`docs/specs/`（在飞的 spec）与 `.superpowers/sdd/` 为过程产出记录，不作现行事实源。各文档双语（`X.md` 英文、`X.zh-CN.md` 中文），开头均有导读。

| 文档 | 内容 |
|---|---|
| README.zh-CN.md（本文） | 入口：特性一览 + 评测结果 + 装 / 起 / 接三步 |
| docs/architecture.zh-CN.md | 架构全景（含五层架构、检索管线、dream 六 pass 三张图）：五层 / 数据模型（19 表）/ 检索 / 提炼 / 图谱 / 交接 / 晋升 / 安全 / 已知边界 |
| docs/api.zh-CN.md | 接口全景：REST 81 路由条目 / MCP 10 工具 + 可选的原生 skills 面 / Web UI：`/app` 工作台（21 页）/ CLI 15 顶层子命令 + 溯源指针族 |
| docs/configuration.zh-CN.md | 配置全参考：服务端 / 客户端 / `[llm.*]` / `[dream]` / `[search]` / `[ingest]` / `[governance]` 逐键说明 |
| docs/deployment.zh-CN.md | 部署形态（含拓扑图）：SQLite / PG 三件套 / 单写者守卫 / 快照灾备 / schema 迁移 |
| docs/integrations.zh-CN.md | 客户端接入 + 采集矩阵（13 个注册名：10 个 Agent 会话适配器 + docs 通道 + 2 个 stub）+ 他牌导入 + Claude Code 深度集成 |
| docs/testing.zh-CN.md | 测试体系 / 容器矩阵 / 测试陷阱 / 验收 / 评测全貌与完整读数 |
| docs/frozen-contracts.zh-CN.md | 重构期契约面 + 凭价值存续的设计裁定 |
| docs/milestones.zh-CN.md | 里程碑索引：逐里程碑 / 批次记落了什么、落在哪里（提交、合并、spec） |
| `docs/specs/` | 仍在修订中的 spec 与账本——批次收口后把存续事实滚进板块，下一次文档巡检时挪进归档 |
| `docs/archive/` | 过程产出记录（已冻结）：85 份 spec / 设计文档（`specs/`）+ 8 份实施 plan（`plans/`）——过往批次的「为什么」，不作现行事实源 |

「为什么」的裁决账本：`.superpowers/sdd/<plan>/progress.md`。

## 测试

```bash
scripts/test-all.sh   # 标准入口四段 fail-fast：workspace 测试（--all-targets）/ examples / clippy / fmt
                      # 日志落 target/test-all.log，尾行 `== test-all EXIT rc=N ==` 是完成标记
```

PG / LDAP 真库用例依赖容器矩阵（`lingtai-pg17-all` @15436 + `lingtai-openldap-test` @1389）。经 `scripts/test-all.sh` 跑时 DSN 恒被注入，所以**容器未起是响亮红，不会降级只跑 sqlite**——在日志里 grep `skip-warn` 可确认没有用例被跳过。静默跳过（用例只跑 sqlite、测试数不变）只发生在裸 `cargo test` 且环境变量未设时。测试陷阱与验收细节 → **docs/testing.zh-CN.md**。

## 许可

[MIT No Claude（NC-1.1）](LICENSE)——MIT 变体，附加禁止 Anthropic 及其 Claude 模型使用、复制或以本软件训练；人类被许可方使用 Claude Code（或其他 Agent）接入自己的部署不受影响。不符合 OSI 开源定义，SPDX 无对应标识符。
