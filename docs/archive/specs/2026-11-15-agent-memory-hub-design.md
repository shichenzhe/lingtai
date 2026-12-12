# LingTai（灵台）设计方案

> 灵台清明，万念有序。

- 日期：2026-11-15（v2，服务化修订：去 git、自建 UI）
- 状态：已落地（随实现演进，本文件为主 spec 汇总；现行方案以 ../architecture.md 为全景——design.md 已于 2026-11-25 拆分为 docs/ 板块）
- 英文名：LingTai
- 定位：Rust 全栈自建的个人/团队 Agent 心识中枢（记忆与上下文共享）

## 0. 命名

**灵台**：道家讲"灵台清明"，修仙体系中"灵台"是心神所居、神识清明之处；《西游记》又有"灵台方寸山，斜月三星洞"——暗指一个"心"字。

对 Agent 而言：**记忆是沉淀，上下文是当下心念，灵台负责让二者清明有序。** 本方案的职责恰与此对应——SQLite 底账是沉淀（记），会话注入是当下（念），Dreaming 提炼与纠错是清明（序）。

## 1. 背景与目标

### 1.1 痛点

1. **个人**：跨电脑、跨 Agent（Claude Code / Codex CLI / Cursor / 自建 Agent）的上下文、记忆与经验无法共享。Claude Code 的 auto memory 官方明确是机器本地的，每台电脑各记各的。
2. **团队**：团队内部的上下文、记忆和经验没有沉淀与共享机制——规范散落在聊天记录里，踩过的坑每人重新踩一遍。

### 1.2 目标形态

- 内网服务器自托管中心服务，个人侧先跑通跨设备跨 Agent 闭环（M1），再向团队、跨部门演进（M3）。
- 公司上下文不出内网；个人非敏感记忆可选公网实例（M3 后评估）。
- **Rust 单 workspace 自建**：一个二进制、零 Python/Node 运行时依赖；**无 git 依赖**，人机界面为自建 Web UI。

### 1.3 v2 架构决策（相对 v1）

| 决策 | v1 | v2 | 理由 |
|---|---|---|---|
| 事实源 | git 仓库存 Markdown | **SQLite（服务端）** | 实时同步、权限自主、非开发者可用 UI |
| 人机界面 | CLI + Markdown 文件 | **自建 Web UI**（CLI 保留） | 团队/跨部门评审靠 UI 审核队列，不靠 git MR |
| 版本/回滚 | git 历史 | `memory_versions` 快照表 + UI 回滚 | 自建但可控 |
| 逃生舱 | `git clone` | `lingtai export` 一键导出 Markdown 树 | 保留"随时弃服务"的退路 |
| 部署 | local（本地索引+git 同步）/ serve | **serve 为中心**；local 为本地双传输网关（stdio + http MCP） | 无 git 同步后本地独立模式失去意义 |

## 2. 设计原则（来源与推导）

| 原则 | 来源 |
|---|---|
| 永远保留原始底账：Transcripts 无损存档，上层记忆可随时对照重建 | Anthropic《The components of agent memory》（四层金字塔） |
| 顶层做目录、底层做仓库：会话只注入 ≤200 行索引（MEMORY.md 视图），细节按需检索 | 同上 + Claude Code 生产实践（200 行 / 25KB 注入上限） |
| 记忆分类：情景（episodic）/ 语义（semantic）/ 程序（procedural）+ user/feedback | 《Agent 记忆体系分类》认知分层模型 |
| 升级铁则：语义记忆须 ≥2 独立场景 + 置信度门控；程序记忆允许一次成型；显式指令直通 | 同上（触发编码分级约束） |
| 冲突不自动覆盖：双版本 + conflict 状态 + 人工裁决 | 同上 + Anthropic 错误记忆级联崩溃实验（月见山案例） |
| 只记隐性规则，不记易变事实；给强模型目标而非死板规则 | Anthropic 记忆筛选哲学 |
| 单一事实源 + 可重建视图：SQLite 为源；tantivy 索引与 Markdown 导出均为可随时重建的视图 | 工程取舍（替代 v1 的"文件即资产"） |
| 中心服务 + 备份 + 导出逃生舱：服务是唯一事实源，则备份与导出为一等公民 | 服务化架构的必然责任 |
| 记忆服务化 + MCP 统一接入 | mem0/OpenMemory 的服务形态 + AGENTS.md 跨工具标准 |

## 3. 总体架构

```
┌────────────────────────────────────────────────────────────┐
│ L4 治理层（M3）     资产化(记忆/Skill/Wiki)、所有权、版本、    │
│                    ACL、Agent 绑定（TencentDB 治理模型）      │
├────────────────────────────────────────────────────────────┤
│ L3 适配层           Claude Code / Codex / Cursor / 自建 Agent │
│                    MCP 为主 + AGENTS.md 文件标准兜底          │
├────────────────────────────────────────────────────────────┤
│ L2 提炼层（Dreaming）会话流水→情景→(≥2场景)→语义/程序；        │
│                    对照底账纠错；去重/衰减/死链修复            │
├────────────────────────────────────────────────────────────┤
│ L1 服务层           lingtai serve：REST + MCP(http) + Web UI  │
│                    检索：tantivy BM25 → +向量+Reranker（M2）  │
├────────────────────────────────────────────────────────────┤
│ L0 底账层           SQLite（WAL）：memories / versions /      │
│                    transcripts / events；litestream 备份；    │
│                    export → Markdown 树（逃生舱）             │
└────────────────────────────────────────────────────────────┘
```

写入模型：**serve 是唯一写入点**（中心单写者，规避 SQLite 多写冲突；客户端一律经 API/MCP 写入）。读取模型：索引（tantivy）与 UI 均为库之上的视图，损坏即重建。

## 4. Workspace 与二进制

```
lingtai/                          # cargo workspace
├── crates/
│   ├── lingtai-core/             # 纯库：无协议 IO
│   │    ├── model/               #   记忆类型状态机、schema 定义与迁移
│   │    ├── store/               #   SQLite DAO：memories/versions/transcripts/events
│   │    └── index/               #   tantivy + jieba-rs（可重建缓存）+ M2 向量
│   ├── lingtai-mcp/              # MCP 工具定义与实现（rmcp）
│   │                             #   同一套工具，三处挂载：serve(http)、local(http)、local(stdio)
│   ├── lingtai-serve/            # axum：REST API + MCP http + Web UI(htmx) + 备份任务
│   ├── lingtai-dream/            # 离线管道：编码/聚合/纠错/保洁 + 提示词模板
│   └── lingtai-cli/              # binary: lingtai（serve | save | search | get | sync |
│                                 #         dream | gen | export | watch）
└── Cargo.toml
```

### 4.1 运行模式

| 模式 | 命令 | 部署位置 | 职责 |
|---|---|---|---|
| 服务模式 | `lingtai serve` | 内网服务器 | REST + MCP(http) + Web UI；唯一写入点；dream 定时管道；备份 |
| 本地网关 | `lingtai local` | 每台个人电脑 | MCP 双传输网关：stdio（Claude Code 等）+ http（`127.0.0.1:8421/mcp`，Cursor/自建 Agent 等），统一转发 serve 并吸收重试；本机工具只配本地地址，serve 寻址/变更只改网关配置；`watch` 子命令做 auto memory 目录双向同步（M2） |

CLI 子命令：`lingtai serve | local | save | search | get | sync | dream | gen | export | watch`（gen = 生成 AGENTS.md/rules 文件，M2；export = 导出 Markdown 树）。

### 4.2 技术选型

| 组件 | 选型 | 说明 |
|---|---|---|
| 运行时 | tokio | |
| Web/API/UI | axum + htmx（服务端渲染） | 全栈 Rust，无 Node 工具链 |
| MCP | rmcp（官方 Rust SDK） | http（streamable）+ stdio 双传输 |
| 存储 | rusqlite（WAL） | 唯一事实源；中心单写者模型 |
| 备份 | litestream（或定时 snapshot） | SQLite 流复制到内网存储 |
| 全文检索 | tantivy + jieba-rs | 中文分词；索引目录为可重建缓存 |
| 向量检索（M2） | sqlite-vec 或 usearch 绑定 | embedding 服务就绪后启用 |
| LLM | reqwest，三服务分开配置 | chat（vLLM）/ embedding / reranker 各自 base_url |
| CLI | clap derive | |
| ID | ulid | 时间有序，可作溯源指针 |

## 5. 数据模型（L0）

### 5.1 SQLite Schema（核心表）

```sql
CREATE TABLE memories (
  id          TEXT PRIMARY KEY,      -- ULID
  type        TEXT NOT NULL,         -- episodic|semantic|procedural|feedback|user
  scope       TEXT NOT NULL,         -- personal:<user> | team:<name>（M3）
  title       TEXT,
  body        TEXT NOT NULL,         -- Markdown 正文
  confidence  REAL NOT NULL DEFAULT 0,
  status      TEXT NOT NULL,         -- active|pending|conflict|archived
  tags        TEXT,                  -- JSON array
  sources     TEXT,                  -- JSON array：溯源指针 lt:t:<机器>:<日期>:<transcript_id>
  created_at  TEXT NOT NULL,
  modified_at TEXT NOT NULL,
  last_accessed_at TEXT
);

CREATE TABLE memory_versions (       -- 每次修改前存整条快照：UI 版本历史 / diff / 回滚
  id INTEGER PRIMARY KEY,
  memory_id TEXT NOT NULL REFERENCES memories(id),
  version_no INTEGER NOT NULL,
  snapshot TEXT NOT NULL,            -- 修改前整条 JSON
  actor TEXT NOT NULL,               -- human:<用户> | agent:<工具> | dream
  reason TEXT,
  at TEXT NOT NULL
);

CREATE TABLE transcripts (           -- append-only 会话流水底账
  id TEXT PRIMARY KEY,               -- ULID
  machine TEXT, project TEXT, session_id TEXT,
  agent TEXT,                        -- claude-code|codex|cursor|custom
  content TEXT NOT NULL,             -- JSONL；可 gzip
  at TEXT NOT NULL
);

CREATE TABLE events (                -- hooks 上报、审计日志
  id TEXT PRIMARY KEY, kind TEXT, actor TEXT,
  payload TEXT, at TEXT NOT NULL
);

CREATE TABLE users (...);            -- M3：用户、团队、ACL、Agent 绑定
```

### 5.2 状态机与生命周期

```
捕获 ──► episodic(pending) ──► active（自动，编码完成后）
              │ ≥2 独立同主题 + confidence ≥ 阈值（Dreaming 聚合）
              ▼
semantic/procedural(pending) ──► active（高置信自动 / 低置信 UI 审核队列人工确认）
任意状态 ──► conflict（与既有条目矛盾，双版本并存，UI 人工裁决，不自动覆盖）
active ──► archived（90 天未访问降权 → 归档；错误条目对照底账改写，versions 留痕可回滚）
```

升级铁则（材料一）：语义禁止单次跳级；程序允许一次成型（明确敲定的流程）；用户显式指令直接入库。

### 5.3 Markdown 导出视图（逃生舱）

`lingtai export --out <dir>` 全量导出为 v1 目录结构的 Markdown + frontmatter 树（personal/\<user\>/memories、team/\<团队\>/wiki 等），frontmatter 字段与表列一一对应。导出件可直接被人阅读、可被任何工具消费、可作为灾难恢复的输入（`lingtai import`）。**这是"服务可弃"承诺的兑现机制。**缺省只导记忆层（memories 全状态）；`--with-transcripts` opt-in 追加 T0 原文（`transcripts/<owner>/<id>.md`，frontmatter 含 owner/machine/project/session_id/agent/at/truncated/chars_total——Letta 式分组件导出）：单行按 `--transcript-max-chars` 截断（缺省 24000 chars 沿 dream 24k 口径，`0` 不截断），截断行标 `truncated: true` + 原始长度不静默；owner 含路径分隔符跳过防越出；本地直读 = 文件系统权限即授权，不引入新暴露面。UI 面：`/ui/export` 页 + `/ui/export/download` 单文件 Markdown 附件下载（仅超管，scope 过滤/T0 开关/截断上限表单化；逐条口径与 CLI 同源——`memory_md`/`transcript_md` 复用）。

### 5.4 内外网双轨

- 公司上下文（项目流水、团队记忆、规则）只在內网 serve 实例。
- 个人非敏感记忆可选公网自托管实例（家用电脑接入）；敏感内容永不出内网。以 `scope` 字段 + 实例隔离双重保证。

## 6. 服务接口与检索（L1）

### 6.1 MCP 工具集（一套工具，双端点）

`mem_search(query, scope?, type?)`、`mem_get(id)`、`mem_add(type, content, sources?)`、`mem_capture(event)`。

挂载点二选一：直连 serve 的 http MCP（`http://<server>:8420/mcp`），或连本机 `lingtai local` 网关（stdio 或 `http://127.0.0.1:8421/mcp`）。推荐各工具统一配本地网关——serve 地址变更、断线重试由网关吸收，工具配置一次成型。

REST（自建 Agent 与 hooks）：`POST /capture`、`GET /search`、`GET /memories/{id}`、`POST /memories`。

Web UI（htmx）：
- M1：浏览 / 搜索 / 条目详情（只读）
- M2：编辑、**审核队列**（pending/conflict 待裁决，含 diff 视图与批准/驳回）、版本历史与回滚
- M3：用户/团队/权限管理、Agent 绑定（loadout）

### 6.2 检索分级

| 阶段 | 召回 | 精排 |
|---|---|---|
| M1 | tantivy BM25（jieba 中文分词） | 无 |
| M2 | BM25 + 向量（embedding 服务）双路召回 | Reranker 精排（三服务分开配置，均内网自有） |

注入遵循"顶层目录"原则：会话启动只给索引视图（MEMORY.md 渲染，≤200 行 / 25KB），Agent 经 MCP 按需深读。

## 7. Dreaming 离线管道（L2）

serve 内定时任务（M2），四级，全部写库留痕：

1. **编码**：扫描新 transcripts → chat LLM 过滤闲聊/临时内容 → 产出 `episodic` 条目（带 sources 溯源指针）。
2. **聚合**：按主题召回同主题情景记忆 ≥2 条 → 归纳 `semantic` / 提炼 `procedural` 草稿（pending + confidence）→ 高置信自动 active，低置信进 UI 审核队列。
3. **纠错**：对照 transcripts 底账抽查既有条目；矛盾 → `conflict`、双版本保留、UI 人工裁决。
4. **保洁**：合并高相似条目、修 wiki 死链、长期未访问降权归档。

质量门控沿用材料一：跨场景验证、冲突检测、置信度评分、人工复核通道（由 UI 审核队列承担）。

## 8. 工具适配（L3）

| 工具 | 注入 | 捕获 | 检索 |
|---|---|---|---|
| Claude Code | SessionStart hook 调 `lingtai search --index` 注入索引视图；`autoMemoryDirectory` 保留本地（M1），M2 由 `lingtai watch` 双向同步到服务（本地目录变缓存） | Stop / PreCompact hook：transcripts 归档 + `lingtai save` 摘要；显式"记住 X"即时 mem_add | MCP（stdio，`lingtai local` 代理） |
| Codex CLI | AGENTS.md（M2 `lingtai gen` 从 semantic+skills 生成） | `lingtai save` 手动/别名；定时读 Codex 会话文件归档 | MCP（http） |
| Cursor | `.cursor/rules/*.md`（gen 生成） | 手动/定时 | MCP（http，本地网关或直连 serve） |
| 自建 Agent | API 拉取 scope 内索引 | REST `/capture`（本地网关或直连 serve） | REST `/search` |

## 9. 配置

```toml
# 服务端 ~/config/lingtai.toml
[server]
bind = "0.0.0.0:8420"

[storage]
data_dir = "/data/lingtai"        # lingtai.db + tantivy 索引 + 导出默认目录

[backup]
strategy = "litestream"           # litestream | snapshot
target = "s3://internal-backup/lingtai"   # 或内网 NFS 路径
interval_secs = 300               # snapshot 模式用

[llm.chat]                        # vLLM（OpenAI 兼容），dream 管道用
base_url = "http://vllm.internal:8000/v1"
model = "..."
[llm.embedding]                   # M2 向量召回
base_url = "http://embed.internal:8001/v1"
model = "..."
[llm.reranker]                    # M2 精排
base_url = "http://rerank.internal:8002/v1"
model = "..."

[index]
backend = "tantivy"               # M1: bm25；M2: +vector+rerank

[dream]                           # M2
schedule = "0 3 * * *"
confidence_threshold = 0.75

# 客户端（个人电脑）~/.config/lingtai.toml
[client]
server_url = "http://lingtai.internal:8420"
gateway_bind = "127.0.0.1:8421"   # local 网关 http MCP 监听地址（stdio 无需端口）
[claude]
watch_memory_dir = false          # M2 开启 auto memory 双向同步
```

## 10. 里程碑

| 里程碑 | 范围 | 验收标准 | 规模估算 |
|---|---|---|---|
| **M1 个人闭环** | lingtai-core（schema/store/tantivy）+ serve（REST + MCP http + 只读 UI + litestream 备份）+ CLI（save/search/get/export）+ 本地网关（stdio + http 双传输）+ Claude Code 全套接入（hook 注入 + MCP 读写） | **两台电脑上的 Claude Code 经同一 serve 共享记忆**：A 机 `lingtai save`/mem_add，B 机 mem_search 命中且 SessionStart 注入同一索引；`lingtai export` 产出可读 Markdown 树；杀库进程后由备份恢复；Cursor 经本地网关 http MCP 完成一次 mem_search | ~3-4k 行，2 周 |
| **M2 管道+全工具+UI 编辑** | lingtai-dream（编码+纠错）+ UI 编辑/审核队列/版本回滚 + gen 生成器（AGENTS.md/rules）+ Codex/Cursor/自建接入 + `watch` 双向同步 + 向量与 Reranker | 新会话结束 T+1 内自动产出 episodic；conflict 条目在 UI 完成一次人工裁决；auto memory 目录两台机器双向同步；四类工具同库读写 | +3k 行，2-3 周 |
| **M3 团队化** | users/团队/ACL + UI 权限管理 + Agent 绑定（loadout）+ 聚合升级 + wiki 交叉链接 + 公网个人实例评估 | 团队成员在 UI 审核一条 semantic 规则并全团队注入；按 scope 隔离个人/团队空间 | 按需 |

## 11. 风险与对策

| 风险 | 对策 |
|---|---|
| **serve 单点**（唯一事实源） | litestream 流复制 + `lingtai export` 周期导出 + 启动时从备份恢复演练纳入 M1 验收；内网服务器可用性由公司基础设施保障 |
| SQLite 损坏 | WAL + 定期 snapshot；litestream 保留多时间点副本；导出件兜底 |
| 版本历史/审核 UI 自建成本 | M1 只读、M2 才做编辑与审核；htmx 服务端渲染控制复杂度 |
| 失去 git MR 评审 | UI 审核队列（M2）承担人工复核通道；此前团队评审以 UI 待审列表 + 人工批准的简化流程过渡 |
| rmcp 迭代快 | 协议面收敛在 lingtai-mcp 单 crate；必要时可降级为仅 http |
| 中文检索质量 | tantivy+jieba 成熟组合；M2 双路召回+Reranker 兜底 |
| Dreaming 误判（错误记忆级联） | 底账无损 + sources 溯源 + conflict 不自动覆盖 + versions 快照可回滚（月见山教训的四重防线） |
| 内网三模型服务变更 | 配置化三 endpoint，运行时健康检查，缺失时降级（无 embedding → BM25 only；无 chat → dream 跳过） |

## 12. 参考

### 12.1 M3 修订：存储后端抽象（2026-11-16，用户裁定）

L0 事实源升级为**可插拔双后端**，四根支柱：

1. **`lingtai local` 维持纯代理**（M1 语义不变：stdio MCP + http 反代转发 serve，自身不持有数据）。
2. **serve 存储后端可配置**：`[storage] backend = "sqlite" | "postgres"`。**团队部署约定走 postgres**（新增 `config.server.example.toml` PG 部署模板为第一推荐路径）；二进制内置缺省保持 sqlite（零依赖可跑、冻结验收契约兼容——accept-m1.sh 以 sed 消费 config.example.toml，example 不得含 backend 键，见裁定 R-M3-1）。backend=postgres 且 dsn 缺失/连不上 → 启动明确报错，**不静默回退**。
3. **BM25 恒为 tantivy 嵌入式**（两后端通用，可重建缓存教义不变）。
4. **向量随后端分流**：postgres → pgvector（vector 列 + HNSW 余弦索引，KNN 下推 SQL）；sqlite → sqlite-vec（vec0 虚拟表替换内存余弦全量扫描）。RRF 融合（k=60）/TEI reranker/降级铁则全部不变。

实现约束：Store 层抽 `StoreBackend` async trait（SQLite 以 rusqlite+spawn_blocking 桥接，PG 用 sqlx PgPool）；迁移系统双轨（SQLite user_version / PG schema_migrations，语义等价 v1..v4）；tags/sources 在 PG 侧用 JSONB；ULID 恒为 TEXT 主键（wire 兼容）；备份双轨（VACUUM INTO / pg_dump 子进程）；export 逃生舱走 trait 读路径两后端通用。**不做 sqlite→PG 存量迁移工具**（项目无存量部署承诺；需要时 export+脚本）。测试矩阵：PG 套件挂 `LINGTAI_TEST_PG_DSN` env，未设 skip-warn；accept-m3 双后端各跑核心四段。

- 材料一：《Agent 记忆体系分类 · 触发编码 · 生命周期维护》（人人都是产品经理，2026-10-30）
- 材料二：《The components of agent memory》中文转述（Anthropic，2026-11；Datawhale 译介）
- [Claude Code 官方记忆文档](https://code.claude.com/docs/en/memory)（CLAUDE.md 层级 / AGENTS.md / auto memory / autoMemoryDirectory）
- [AGENTS.md 开放标准](https://agents.md)
- [mem0 / OpenMemory](https://github.com/mem0ai/mem0)、[OpenMemory 文档](https://docs.mem0.ai/openmemory/overview)
- [litestream](https://litestream.io/)（SQLite 流复制备份）
- 对比过的开源项目：TencentDB Agent Memory（治理模型）、OpenViking（目录化上下文库）、claude-mem（自动捕获）、Cognee（图谱，远期可选增强）

### 12.2 M5 修订：提炼第三级 + 归并提议 + 检索加权（2026-11-16，用户批准）

补齐 L2 提炼层承诺的第三级，并吸收 mem0 的归并与评分优点（安全版）：

1. **升级级（upgrade pass）**：dream 第三级。对窗口内 active episodic 做相似聚类（向量余弦优先，无 embedding 配置时 BM25 交叉检索近似），候选簇须跨 ≥2 不同 transcript 指针（"≥2 独立场景"铁则的机器判定）；LLM 裁决是否为可复用规则 → 产出 **pending semantic** 提议（sources 含全部参与 episodic 的 `lt:e:<id>` 指针），进人工审核队列——不自动生效。**批准联动走对账**：升级级每轮扫描已 active 且带 `lt:e:` 指针的 semantic，其指针原件仍 active 则自动归档（reason 指向升级件；版本链可回滚）——不在审核端点做魔法联动。幂等：episodic 已出现在任一提议（`memories_by_source("lt:e:<id>")` 命中）即跳过。
2. **归并提议（merge pass）**：dream 第四级。同 scope 同 type 的 active 记忆经 knn 近邻对 + LLM 等价裁决 → 等价对的**后入者置 conflict**（reason="merge candidate: ~<保留件 id>"），复用现有人工裁决流（接受→archived / 误判→active），不自动归档。近而未达等价的只记事件供人工翻。
3. **检索加权**：hybrid 融合分乘 `(1 + w_r·recency + w_c·confidence)`；recency = exp(-Δdays/τ)（Δ 基于 last_accessed_at，命中回写更新）；新配置 `[search] recency_weight=0.2 / confidence_weight=0.2 / recency_tau_days=30`（0=关）。默认温和启用；既有锚测试若名次敏感按新语义更新断言（检索质量改进的预期变化）。
4. 调度配置：`[dream] upgrade_scan=2000 / merge_scan=1000`（0=关；聚类窗口上限，防全量两两爆算）。

### 12.3 M7 修订：记忆生命周期 + 轻量运营 + 压缩前注入（2026-11-17，用户批准"继续产品级"）

1. **衰减级（decay pass，dream 第五级）**：纯规则无 LLM。两级：**软衰减**——`last_accessed_at` 距今 > `decay_soft_days`（默认 90）且 type ∈ {episodic, semantic, procedural}（user/feedback 永不衰减）→ confidence ×0.9（地板 0.1，已地板不再降），自动执行（可逆、无破坏；confidence 降低联动检索加权自然降权）。**硬提议**——confidence < 0.2 且未访问 > `decay_hard_days`（默认 180）→ 置 conflict（reason 前缀 `decay candidate:`，"180d unaccessed, confidence <0.2"），人工裁决（铁则：归档永不自动）。幂等：地板值短路；conflict 前缀判重（与 merge candidate 同模式）。配置 `[dream] decay_soft_days=90 / decay_hard_days=180`（0=关闭衰减级）。
2. **运营可见性**：`GET /api/stats`（只读新端点）——memories 总数与 by_type/by_status 分布、transcripts/vectors 计数、dream 五级最近一次报告（从 events 表 dream.* 事件取）、events 尾部 20 条；UI `/stats` 零 JS 一页表格。运营控制台的最小可用版。
3. **压缩前注入**：`integrations/claude-code/hooks/precompact.sh`——Claude Code PreCompact hook，stdout JSON `additionalContext` 注入 scope 记忆索引（复用 `lingtai index` 输出），防压缩丢记忆锚点；settings.example.json 加 hooks.PreCompact 段。脚本自测：喂样例 stdin JSON 断言输出结构。
> 勘误（2026-11-17，R-M7-7）：本条原设 JSON additionalContext 输出——官方 PreCompact 不支持该通道（stdout 以 { 开头会被 JSON 解析且不回退）；实现换轨为 stdout 纯文本（整体作为压缩 instructions，官方 10k 字符上限，脚本自截 9500 保指令行在前）。以实现与 accept-m7 断言为准。

### 12.4 M8 修订：API 鉴权 + 衰减扫描治理（2026-11-17，用户批准"继续"）

1. **Token 鉴权（最小可用）**：`[server] auth_token`（缺省空=鉴权关闭，完全向后兼容内网信任期；非空=全端点保护）。启用后 `/api/*`、`/mcp`（http POST）、UI 全部需凭证，三通道：`Authorization: Bearer <t>`（REST/MCP）、`X-Lingtai-Token`（hooks/curl 便利）、UI 浏览器走 `/?token=<t>` 一次换取 HttpOnly cookie（SameSite=Lax，表单自动携带；无凭证 GET → 302 到提示页，POST → 401）。校验恒时比较（XOR fold，不引依赖）。无豁免端点。
2. **客户端全链注入**：`LINGTAI_TOKEN` env > `[client] auth_token` 配置；CLI（resolve_client 全命令）、RestBackend（MCP mem_*）、local 网关反代、三个 hooks 脚本、doctor（新增鉴权探测行：无 token 预期 401/带 token 预期 200）全部携带。
3. **衰减扫描治理**：`stale_memories` 每轮钳制上限（500）+ dream_state 水位线推进（处理过的不重扫，环形到底回卷）——大库不再每轮全量。
4. 杂项：precompact.sh 注释措辞对齐官方实际行为；`scripts/cleanup-tmp.sh`（清理本机 TMPDIR 的 lingtai 验收残留目录，需人工执行）。

### 12.5 M9 修订：L4 治理最小可用——多用户身份 + scope ACL（2026-11-17，用户批准"继续"）

1. **身份层**：`[auth.tokens]` 配置表（token → 用户名），重启生效（凭据属部署层，v1 无 DB 管理 UI）；`[server] auth_token` 单用户模式保留并映射为超管 `default`（全权，与现状逐字节兼容）；两模式可并存。401=无/坏凭证，403=有身份无权限（新增 wire 语义，仅多用户模式出现）。
2. **权限模型**：`scope_acl(scope, user, role)` 三列（reader/writer/admin），库迁移 v6（两后端等价）。角色矩阵：reader=读/检索/gen/index；writer=reader+写入/编辑；admin=writer+审核裁决（approve/reject/conflict 裁决）/回滚/ACL 管理。**默认策略**：无 ACL 行的 `team:*` scope → 任意已认证用户 reader；`personal:<user>` → 仅该用户 admin（其余已认证用户无任何权限）；超管（auth_token 映射者与 `[auth] admins` 列表）全 scope admin。默认无 ACL + 单 token 部署 = 现状全权（零迁移成本）。
3. **执行面**：中间件解析 token→user 注入请求上下文（actor 解析贯穿 versions/events：人工操作 actor=`human:<user>`，取代 `human:anonymous`）；REST 全 handler / MCP mem_* / UI 表单 / watch / gen / embed 按 scope 与矩阵检查；dream 以内置 `dream` 身份运行（写 `personal:<default_user>` 视为该用户委托，不做 ACL 检查；事件 actor=dream 维持）。
4. **管理面**：`GET/PUT/DELETE /api/acl/{scope}`（仅 admin）+ UI `/acl` 页（admin 可视可改，零 JS 表单沿用）。

### 12.6 M10 修订：跨库读过滤 + 网关语义根治（2026-11-18，用户批准"继续"）

1. **跨库行级读过滤**：无 scope 参数的列表与检索对已认证用户按行过滤——可见谓词 = `scope 非personal 前缀` ∪ `personal:<本人>` ∪ `显式 ACL 行授权的 scope`（team 默认 reader 语义保持，personal 私有彻底收口）。列表端点 SQL 侧谓词（分页精确）；检索（BM25/混合）over-fetch 3× 融合后过滤再截断（knn prefilter 同款模式）。stats 聚合计数与事件尾维持 reader 可见（内网运营口径，README 注明）。
2. **local 网关 8421 根治**：http 端点从"裸反代上游 /mcp"改为**本地挂载 streamable-http MCP 服务**（与 stdio 面同用 RestBackend）——多用户模式下经 REST 全矩阵裁决（网关身份=其配置 token 的身份），8421 通道对非超管可用性恢复；stdio 面不变。
3. **scope_acl 表自愈**：connect/open 探测缺失（版本账 ≥6）即补建（M4-A 向量表同款教义，fail-closed → self-heal）。
4. **衰减审计明细**：dream.decay 事件 payload 附 memory_id 级明细（soft_decayed/hard_proposed 各截断 100 条，超出计数标注）——R-M7-1 的运营补救，版本链快照仍不进（微调高频语义不变）。

### 12.7 M11 修订：评测基建 + 记忆安全 + 检索增强（2026-11-18，用户批准；对照 2026-11-18 横纵研究）

1. **`lingtai eval` 检索质量评测**：CLI 自起临时 serve（tempdir + 随机端口，结束全清，不污染真实库），播种确定性合成数据集（seeded RNG，跨 scope/type 的关键词簇+同义改写簇，gold 标注 per query），跑检索出 recall@5/@20、MRR 报告（表格+JSON）。查询分词法子集（BM25 可答）与**改写子集**（依赖向量路）——报告分列，直接度量混合检索增益；`--embedding-url/--embedding-model` 可选注入临时 serve 配置（缺省纯 BM25 态评测）。为 RRF k、加权、阈值的调优提供回归数据。
2. **dream 敏感信息过滤**：core 共享正则库（api key 前缀族/AKIA/ghp_/glpat-/xoxb-/JWT/Bearer/password 赋值/带凭证连接串/私钥块）——四级管道的 LLM **输入侧**脱敏（顺带保护 LLM 服务日志）与产出 memory body 双重过滤；`[dream] redact = true` 默认开；替换标记 `[REDACTED:<类>]`；报告计 redacted 计数。
3. **scope 前缀递归检索**：`?scope=team:eng*` 尾星语法=前缀匹配（SQL 侧 substr 逐字节前缀——避 LIKE 大小写陷阱；向量/谓词路径同语义）；行级 ACL 过滤不受影响（前缀只扩候选，逐行权限照判）；MCP/UI 同语法；空前缀 400。
4. **检索可解释**：REST `/api/search?explain=1` 每条命中附分路贡献 {bm25_rank, vec_rank, rrf, recency_boost, confidence_w, final}（恒等式 final=rrf×(1+boost+w_c×conf) 测试锁定）；降级路缺路字段如缺失；MCP wire 不动。

### 12.8 M12 修订：检索参数配置化校准 + 写入门禁 + 画像归纳（2026-11-18，用户批准"继续"）

1. **检索参数配置化**：`[search] rrf_k = 60`（新键）；`recency_weight/confidence_weight` 默认值**以 eval 数据矩阵校准后落定**（0/0.1/0.2 三档 A/B，报告记录依据——M11 终审已证 0.2 压低混合态改写 MRR）。
2. **redact 扩族与双面文档**：补四模式（AIza[0-9A-Za-z_-]{35}/xoxe-/无 scheme 凭据对 `user:pass@host`/截断 PEM 块）；README 增"已知漏检面"声明（泛化赋值键/低熵 token 等静态正则边界，如實記錄）。
3. **require_approval 写入门禁**：`[governance] require_approval = ["team:*"]`（scope 前缀匹配列表，缺省空=现状直通）；命中列表的 writer 写入落 **pending**（REST/MCP/UI/watch 全路径），照常进人工审核——防投毒模式的轻量实现。
4. **dream 第六级 profile（画像归纳）**：定期聚合 `personal:<default_user>` 的 user/feedback 型 active 记忆 → LLM 归纳 → 以 `lt:profile:<user>` 为 source 的 **pending user 型画像记忆 upsert**（进审核队列；批准后旧画像版本链可回滚）。幂等沿 lt:e: 指针同款判重。

### 12.9 M13 修订：时间过滤 + L0 会话摘要（2026-11-18，用户批准"继续 M13"）

1. **检索/列表时间过滤**：`GET /api/memories` 与 `GET /api/search` 增可选查询参数 `since` / `until`（RFC3339 带时区，**闭区间**，作用于 `created_at`——记忆形成时间而非访问时间）；非法格式/无时区 → 400；与既有 scope（含前缀）/status/行级 ACL 组合为 AND。hybrid 两路候选在融合前过滤（pgvector 侧 SQL 下推 `created_at BETWEEN`；sqlite-vec 与 tantivy 侧按 M10 over-fetch 后过滤模式），截断语义与 scope 过滤一致。MCP `mem_search` 不加时间参数（MCP wire 冻结，沿 explain 的 REST-only 先例）。
2. **L0 会话摘要（未经审核的最近会话滚动层）**：新增 `GET /api/l0`（REST 矩阵 reader+），返回 `{summary, sessions, generated_at, cached}`——输入为 transcripts 最近 N 个会话（按 (machine, session_id) 去重、`at` 降序取前 N；**transcripts 无 scope 维度，L0 为服务端全局口径**，README 如实注明）；LLM system prompt 中文常量，产出 ≤ l0_lines 行中文摘要；输入侧 redact 先行（与 dream 四管同款）。缓存：migration v7 新表 `gen_cache(cache_key PRIMARY KEY, payload, fingerprint, updated_at)`，指纹 = 所选 N 行 (id, content) 的确定性哈希 + N 值——命中直接返回不触 LLM；LLM 失败端点如实 503。`lingtai gen`（AGENTS_MD 目标）头部新增 `## 最近会话摘要（L0·未经审核）` 段：`GET /api/l0` 成功才包含，404/503/开关关则无该段且**不阻塞其余段生成**（降级路径）；cursor rules 目标不加 L0。配置：serve `[gen]` 节三键 `l0=true` / `l0_sessions=8` / `l0_lines=15`（端点开关与参数；example 只注释）。
3. 兼容铁则照旧：无新参数/缺省配置行为零漂移；accept-m1..m9 冻结原样全过；M1 契约与 MCP wire 不变。

### 12.10 M14 修订：会话回退的软失效联动（范式 A，2026-11-19，用户批准"用范式 A 处理下"）

**问题**：transcripts 按 (machine, session_id) 整体替换（最新上报为准），但已固化的 `lt:t:` 记忆无联动——回退后旧分支记忆残留、重报内容被全量重编码（source 判重含行 id 跨不过重捕获）。业界对照：Zep Fact Invalidation / Mem0g 标记失效（软失效+时间可查），claude-mem 同款问题无解。

1. **替换三态**：`upsert_transcript` 在替换同 (machine, session_id) 行时返回被替换旧记录与判定——**Unchanged**（内容逐字节相同）/ **Growth**（新内容以旧内容为前缀，会话续写）/ **Rewrite**（非前缀，含回退/分叉）。判定纯字节比较，无启发式。
2. **Rewrite → 软失效联动**：旧 source 记忆（双查询：精确旧格式 `lt:t:<machine>:<date(old.at)>:<old.id>` + 新格式前缀 `lt:t:<machine>:<session_id>:`）中 status ∈ {pending, active} 者**批量置 conflict**（不删除、版本链留完整快照可回滚）——reason=`transcript rewritten: session re-captured (machine=<m>, session=<s>)`，actor=`capture`；已 conflict 跳过（幂等，重报不堆版本链）；archived 不动。事件审计一条（payload 列 memory_id 截断 100 + 溢出计数）。**Growth/Unchanged 不联动**（增长语义交给既有 merge 兜底；同内容全链路 NOOP）。
3. **encode 判重内容寻址化**：source 改 `lt:t:<machine>:<session_id>:<hash16>`（hash16 = content 的 FNV-1a 64 十六进制，非安全边界）；dream_state 新键 `enc:t:<machine>:<session_id>` 存最近已编码哈希——同哈希跳过（NOOP），配合 memories_by_source 判重双保险。Rewrite 后重编码产出新 source 条目（新旧并存，旧者已 conflict）；Growth 后重编码与旧并存由 merge 收敛（现状语义）。
4. **配置与缺省**：`[dream] invalidate_on_rewrite = true` 缺省开。缺省行为变化经用户显式批准记录在案（铁则例外裁定）；零漂移可实证维持——既有测试与七脚本不覆盖"Rewrite 重报"场景，须全量照绿为证。
5. **接线收口**：REST `/api/capture` 与 MCP `mem_capture`（DirectBackend 直连）同走 core 联动路径，两面行为一致。L0 无需改（指纹含 (id,content)，rewrite 后自动重算——M13 已有测试背书）。

### 12.11 M15 修订：账号入库 + 管理员统一管理面（2026-11-19，用户指令"用户账号分配不要走配置文件，改为走数据库存储，由管理员统一建和分配权限"）

1. **users 表（migration v8，两后端）**：`username TEXT PRIMARY KEY`（白名单 ^[a-z0-9][a-z0-9_-]{0,31}$ 沿用）、`token_hash TEXT NOT NULL UNIQUE`（sha256(token) hex——高熵 token 的等值索引即安全查表；token 明文**永不落库**）、`is_admin BOOLEAN NOT NULL`、`created_at TEXT NOT NULL`、`disabled_at TEXT NULL`（软禁用）。创建/重置时服务端生成 32 字节 hex token **一次性返回**。
2. **配置面**：`[server] auth_token` **保留** = bootstrap 超管通道（恒映射超管 "default"，常量时间比较照旧，缺省无鉴权模式不变）；`[auth] tokens` / `[auth] admins` **移除**——启动遇 `[auth]` 段即报错，错误信息附迁移指引（先以 bootstrap 超管登录 UI 重建账号；README 迁移 runbook）。显式破坏经用户批准在案（R-M14-5 同类程序）。
3. **管理端点（仅超管）**：`GET /api/users`（列表：username/is_admin/created_at/disabled_at，无 token_hash）；`POST /api/users {username, is_admin?}` → 201 + `{username, token}`（token 唯一一次可见）；`POST /api/users/{u}/reset-token` → 新 token（旧即失效）；`POST /api/users/{u}/disable` / `enable`；`DELETE /api/users/{u}`（物理删，scope_acl 同名行级联清理）。**锁死保护**：不可对最后一个 is_admin 用户执行 disable/delete/降级（bootstrap default 不占此名额——它是配置身份的兜底）。
4. **UI**：`/users` 零 JS 管理页（列表 + 建号表单 + 重置/禁用/启用/删除按钮，token 创建后页面显示一次，html_escape 全覆盖）。
5. **认证路径**：请求 token → sha256 → users 表等值查（disabled_at IS NULL）→ 身份（is_admin = 超管语义，旁路 scope ACL）；bootstrap token 命中 → 超管 default；三通道（Bearer / X-Lingtai-Token / cookie ?token= 换发）与 401/403 语义、/mcp 多用户仅超管、username 白名单全部不变。
6. **权限两层**：users.is_admin（全局超管）+ scope_acl（范围授权，M9 已在库）——管理员统一经 API/UI 分配，配置文件不再承载身份。
7. **审计**：`user.created` / `user.token_reset` / `user.disabled` / `user.enabled` / `user.deleted` 全落 events（actor=操作超管；payload 含目标 username，不含 token）。
8. **验收脚本**：accept-m8 只用 [server] auth_token **原样不动**；accept-m9 的 [auth] tokens 三角色段按 R-M10-5 程序修订为 DB 建号（行为断言尽量保留，仅换账号供给方式），修订授权=用户本轮指令，账本透明记录。m1 无鉴权面零影响。

### 12.12 M16 修订：PG 形态 BM25 内置化——pg_search（ParadeDB）（2026-11-19，用户指令"服务端存储支持使用sqlite+sqlite-vector；使用 PG 时，需要同时支持存储事实表、向量（pgvector) 和 BM25（pg_search (ParadeDB)）"）

**目标形态**：SQLite 形态零变化（事实表 + sqlite-vec + tantivy 本地 BM25）；PG 形态三件套全部内置 PG——事实表 + pgvector（knn 通道照旧）+ **pg_search BM25 通道**（memories 数据与全文索引同库，本地 tantivy 索引目录在 PG 形态下不再参与）。修订 M3 裁定 R-M3-1"BM25 恒 tantivy"于 PG 形态（SQLite 形态不变）。

1. **版本与部署要求**：pg_search ≥ 0.25（新 API 代际：`USING bm25`/`USING paradedb` 索引 + `|||`/`&&&` 操作符 + `pdb.score()`；0.17 旧 API `@@@`+JSON 配置不支持，启动探测 `pg_extension.extversion` < 0.25 报错指引升级）。部署三形态：paradedb/paradedb 官方镜像（自带 pg_search+pgvector）；已有 PG 装 deb/rpm/pgk（PG15+，amd64/arm64，**`shared_preload_libraries = 'pg_search'` 必需**，pgvector 为 pg_search 自身依赖）；无法 preload 的托管 PG → 逃生舱（见 5）。
2. **通道抽象（单一接线点）**：`StoreBackend` 增 `bm25_search(query, filter, overfetch_cap) -> Option<Vec<SearchHit>>`（含 rank 序与 score）与 `bm25_native() -> bool`。sqlite 实现 → `None`（Lingtai 回落本地 tantovy `Indexer`，行为逐字节现状）；pg 实现 → pg_search SQL。`Lingtai::hybrid_search` 的 BM25 分路由 `backend.bm25_search`，回落路径保持既有 tantivy 语义。RRF 融合**只取 rank**（k=60 可配），pg_search 与 tantivy 的 BM25 分数体系差异被 rank 层吸收——融合管道、recency/confidence 加权、explain 恒等式全部不动。
3. **索引 DDL（migration v9，仅 PG；已在 paradedb v0.27.0 容器实证）**：`CREATE INDEX IF NOT EXISTS idx_memories_bm25 ON memories USING bm25 ((id::pdb.literal), (title::pdb.jieba), (body::pdb.jieba), type, scope, status, created_at)`。分词 **jieba**（与 tantivy 侧 jieba-rs 同源词典；`search_mode` 缺省开=复合词+子词并留，如"南京市长江大桥"→{南京,京市,南京市,长江,大桥,长江大桥}，召回友好；**禁用 chinese_convert**——保字节忠实，redact 后原文入库分词；id 列 `pdb.literal` 为 tiebreaker 保留下推位）。每表仅一个 paradedb 索引，过滤列一次配齐。**陷阱（实证）：jieba 把空格本身作为 token（`'偏好 Rust'::pdb.jieba → {偏好," ",rust}`），查询串直传 `|||` 会因空格 token 污染 OR 集合（含空格 body 全命中）**——查询必须走预分词数组形式。
4. **查询形状（实证定型）**：`SELECT id, pdb.score(id) AS score FROM memories WHERE (title ||| $1::text[] OR body ||| $1::text[]) AND status = ANY($2) AND scope 前缀 AND 行级 ACL 谓词（与 knn 同款） AND created_at >= $3 AND <= $4 ORDER BY pdb.score(id) DESC LIMIT $cap`。`$1` 为 **Rust 侧 jieba-rs 预分词 token 数组**（与 tantivy 通道同源同版本分词器，过滤空白/标点 token）——两侧分词一致性由同源库保证，且天然规避空格 token 陷阱；EXPLAIN 实证底层 `match_array conjunction_mode:false`（OR 语义）。`ORDER BY` 只排 score（EXPLAIN 实证 `TopKScanExecState` 下推；两列下推 0.27.0 不支持），**确定性 tiebreak（score DESC, id ASC）在 Rust 侧稳定排序**。空 token 数组 = 0 命中（安全边界）。预融合过滤（状态/scope 前缀/ACL/时间闭区间）全部 SQL WHERE 下推。写路径**零改动**：实证 INSERT/UPDATE/DELETE 后索引即时可见。PG+pg_search 模式下 tantivy `Indexer` 写入跳过（`bm25_native()` 门控）。
5. **配置与启动教义**：`[storage.postgres] bm25_backend = "pg_search"`（缺省）| `"tantivy"`（逃生舱：无法安装 pg_search 的环境沿用本地 tantivy，行为=M16 前现状，不建索引不探测扩展）。connect 时 `CREATE EXTENSION IF NOT EXISTS pg_search`（与 vector 同教义：失败→明确错误附 DBA 预建指引）。自愈教义扩展：pg_search 模式下 connect 时校验 `idx_memories_bm25` 存在，缺失即 `CREATE INDEX IF NOT EXISTS` 重建（索引为 BM25 通道硬依赖，静默缺失不可接受）。
6. **等价性口径（语义变更，明示记录）**：同数据同查询，PG(pg_search) 与 SQLite(tantivy) 的**命中 id 集合**等价（中文 OR 语义、四类预融合过滤一致）；**BM25 分数与排序不要求跨后端逐位一致**（实现与参数差异），RRF rank 层收敛。既有跨后端顺序断言改集合级（sort 后比较），顺序断言仅限同后端内；该调整属 R-M10-5 程序下的语义修订，修订授权=用户本轮指令。
7. **验收与测试环境**：accept-m3/accept-m5 中涉 BM25 排序的断言按 6 的口径评估修订（R-M10-5 程序，行为断言尽量保留）；新容器 lingtai-pgsearch-test（paradedb v0.27.0）双容器矩阵——pgvector 容器验证 tantivy 逃生舱路径，pgsearch 容器验证主路径。REST/MCP wire/CLI **零变化**（存储内部优化）。
8. **风险与对策**：jieba 分词质量/性能对齐 jieba-rs（容器探针实测中文样例，分词差异如实记录于 README）；大事务索引可见性（探针验证 INSERT→查询时序）；paradedb 每表单索引限制（列一次配齐已覆盖当前查询面，未来加列需 DROP+CREATE——design.md 记录）；pg_search 版本代际断裂风险（启动 extversion 探测挡住）。

### 12.13 M17 修订：查询改写（BM25 路 LLM 关键词化）+ 采纳度量轨 `--adopt`（2026-11-20，用户队列指令「另一会话完成后依次实现建议改进点，再图谱化」——R-M17-1 方向批准，细节 SDD 自主裁定）

**查询改写**：`[search] query_rewrite` 新键（缺省 false = 零漂移）与 `[llm.chat]` 在场构成**双重闸**——缺任一即不注入改写器、不报错（开关开但 chat 缺失 → 启动单次 warn，降级铁则；chat 配置无效同款单次 warn）；core 门面 `set_query_rewriter` 注入槽（embedder/reranker 同款 `RwLock<Option<ChatClient>>`），开启后混合检索的 **BM25 分路**（pg_search 与 tantivy 两形态同享）查询串先经 chat 关键词化（system 约束提炼实体/术语/同义关键词、空格分隔、至多 20 词；产物清洗 = trim → 剥首尾引号/反引号 → 空白折叠 → 256 字符截断，清洗后为空 → 原查询），**向量路与查询嵌入恒用原查询**（嵌入模型吃自然语言，关键词化反而丢语义，R-M17-2）；查询嵌入失败的纯 BM25 降级路同为 BM25 执行点、吃改写产物（R-M17-8）；改写器缺席/调用失败 → 仅 warn 回落原查询，检索永不因改写失败而失败；status conflict/归档空结果早退上提到改写之前（空结果不烧 LLM 调用，R-M17-7，行为等价由既有测试锁定）。**wire 面 additive**：`hybrid_search_explain` 返回改 `ExplainOutcome { hits, rewritten_query }`（内部 pub API，唯一生产消费方 serve 同批适配）；REST `GET /api/search?explain=1` 在改写器注入时顶层附 `rewritten_query`（= BM25 路实际吃到的查询，失败回落时等于原查询；conflict/归档空结果早退路径不带——R-M17-7 早退在改写之前），无 explain 参数响应形状零变化，MCP wire 冻结不动（沿 explain/since 的 REST-only 先例）。**采纳度量轨**：`lingtai eval --adopt <N>`（u32 缺省 0 = 零漂移）在种子完成后、首条评测查询之前对每查询 gold 集前 N 条发 `GET /api/memories/{id}` 触服务端 `last_accessed_at`（get 底账语义，失败仅跳过），使 `LINGTAI_EVAL_EXTRA_TOML` 注入的 `[search] recency_weight` 旋钮首次可在 gold 的定向差异信号上 A/B（此前 recency 信号只有语料异质化的每第 3 条 GET——两臂同在的均匀底噪，gold 与非 gold 无差别，读不出定向差异）；stderr 一行 `adoption injected: X items (gold 前 N 条/查询)`、`--json` 报告 additive `adopt` 字段。**定位 = eval-only 度量轨，生产零新旋钮**（M12 教训：无证据不加权重）——`recency_weight` 生产缺省沿 R-M12-5 冻结兼容域 0.1 不动，是否调整留矩阵数据说话；采纳矩阵（`recency_weight` × {0, 0.1, 0.3} × `--adopt` 有/无）留待真实 embedding 端点人工实跑（沿 M12 校准同流程，命令示例见 README 检索质量评测节）；**饱和边界**：N≥3 时本合成语料全量触达——每条记忆都是某查询的 gold（词法簇 3 条 = gold 全体、改写簇 2 条 = gold 全体），差异信号归零，矩阵取 `--adopt 1`（差异最大，2 次之——仅词法第三成员留差异）。

### 12.14 M18 修订：transcripts 租户隔离——owner 列、capture 身份注入与四消费链 owner 化（2026-11-20，用户队列指令②「transcripts 底账按 owner（认证用户）隔离：schema owner 列 + capture 身份注入 + L0/dream encode/audit/profile 四消费链 owner 化；未鉴权/单 token 部署零漂移」——设计经队列授权呈报，细节 SDD 裁定 R-M18-N 记 progress.md）

**迁移与 upsert 键**：migration v10（SQLite `user_version` 8→10——跳过 PG 专属 v9 沿 M16 两轨分叉先例；PG `schema_migrations` 9→10——两轨自此重新对齐 10）给 transcripts 加 `owner TEXT NOT NULL DEFAULT 'default'`（PG 单语句 ALTER 带默认即回填；SQLite ALTER + 防御 UPDATE 幂等无害）并换代唯一索引 `(machine, session_id)` → `(owner, machine, session_id)`（owner 全 'default' 时与 v2 语义逐字节等价）+ 辅助索引 `(owner, at DESC)`；自愈照 M10-TA4/M4-C 教义扩展——connect/open 时列探针（SQLite `column_exists` / PG `pg_attribute`）见 owner 列缺失**或** v10 两索引任缺即重放，PG 重放包**单事务**（列缺才 ALTER、索引三句恒跑，任一步中断整体回滚——presence 探测不见"半愈"态），双后端自愈语义等价。upsert 键扩为 `(owner, machine, session_id)`：同 owner 同会话重捕获整行替换（M14 三态判定语义不动），跨 owner 同会话各行共存互不替换。**身份注入（R-M18-1）**：capture 的 owner 只取身份解析——REST `POST /api/capture` 取呈递 token 解析出的用户名（多用户 alice/bob 同 machine+session 各归各租户；单 token 超管映射身份与未鉴权恒 `"default"`，与 `[dream] default_user` 无关），请求体任何 `owner` 字段被 payload 反序列化天然忽略——**租户不可客户端声明**；MCP direct 面（serve 直挂 `/mcp`，rmcp 会话层无逐请求身份）恒 `"default"`（与未鉴权同口径）。core 门面 `capture_transcript` 校验 owner 非空（空串/纯空白 → Invalid/400）；M14 Rewrite 软失效联动按 owner 归属过滤——**具名 owner 只失效本人 `personal:<owner>` 库命中**（alice 的 rewrite 不动 bob 的记忆），**default 共享租户保持 M14 全量前缀命中**（存量部署 owner 恒 default 的零漂移必要形态；非 personal scope 的 lt:t 指针记忆归 default 租户语义，具名 owner 跳过——与 audit 非 personal skip 同构）。**四消费链 owner 化**：①**encode** 逐 owner 扫描——owners 集 = 新增 backend 方法 `transcript_owners()`（DISTINCT owner 字典序确定性，空串行防御剔除；`unprocessed_transcripts` 全局签名不动，每 owner 以本人水位扫一批后过滤本人行），episodic 落库 scope 经 `scope_of_owner(owner, default_user)` 单点映射：owner=="default" → `personal:<default_user>`（**default_user 保落点**——配置过非 "default" 值的存量部署（如验收环境 "accept"）落点零漂移，R-M18-2 评审修复裁定）、具名 owner → `personal:<owner>`（修掉"所有人的 transcripts 都编码进默认用户 personal 库"的串库）；②**audit** 新格式指针的 owner 从记忆 scope `personal:<owner>` 反解（`owner_of_scope` 为 encode 映射之逆、同源单点——scope 用户段 == default_user → owner "default"，否则自映射；非 personal / 空 user 段 → 计新增独立明细 `skipped_non_personal` 跳过，不与悬空指针 `skipped_no_transcript` 混桶），`latest_transcript_for(owner, …)` 取**该 owner** 会话最新行做哈希门控对照（他人库记忆指向本人会话 → 该 owner 名下查无行 → 诚实 skip，跨租户隔离天然成立；旧格式 id 回表不受影响——行 id 全局唯一无需 owner）；③**L0**（`GET /api/l0`）窗口按请求者身份过滤——**本人**最近 N 会话（他人行不进窗口、不占窗口名额；未鉴权/单 token 恒 "default" = 改前全局口径；与 `default_user` 配置无关——L0 是底账视图不是记忆库视图；端点保持已认证全局门、wire 响应形状零变化），cache_key `l0:o=<owner>:s=N:l=L`（R-M18-6，default 同款新格式——内部键非 wire 面，旧键自然失效重算一次）；④**profile** 逐 owner——owners = transcripts owners ∪ memories 中 personal 前缀持有者经逆映射的 owner 集（画像件本身是持有者 → owner 不因 transcripts 清空而丢轮；非 personal 库不成 owner），各 owner 聚合 `scope_of_owner(owner)` 库归纳、画像件落该库 `lt:profile:<该库用户段>` 单键 upsert（default owner 存量落点 `lt:profile:<default_user>` 零漂移、原地续更）。**水位命名空间与迁移（R-M18-4）**：encode 行水位 `enc:o:<owner>`、会话哈希水位 `enc:o:<owner>:t:<machine>:<session_id>`、profile 输入水位 `pf:o:<owner>`、L0 cache_key `l0:o=<owner>:…`——恒按**原始 owner** 命名空间（映射只作用于落库 scope 与 audit 反解，不进键）；旧全局键（`encode_watermark` / `enc:t:<m>:<s>` / `pf:<default_user>`）仅对 owner=="default" 迁移读取——新键缺而旧键在 → 沿用旧值**并写新键**（读时惰性一次性；旧键留痕不动永不清除），具名 owner 无水位从头扫。**防饥饿游标裁剪（R-M18-9）**：字面水位铁则「本人水位只推进本人已处理的最大行 id」在多 owner 稳态会**永久饥饿**低频 owner（batch 窗被高频 owner 的行墙占满 → 本人行永不出现在本人窗内）——裁剪为：本窗**零本人行**时游标推进到窗尾（窗内无本人行故不跳过任何本人行，不变式「水位 X ⟹ 无未处理本人行 id ≤ X」严格保持；纯游标推进不落事件不计报告，稳态安静）；交错 / 崩溃重放 / 迁移首扫三场景核查通过。**事件与聚合口径**：`dream.encode` / `dream.profile` 逐 owner 各落一条（payload 增 additive `owner` 键）、`dream.audit` 增 additive `skipped_non_personal`；encode_pass/profile_pass 返回各 owner 计数之和的**聚合报告**（调度层 `transcripts_scanned > 0` 门与日志口径零漂移）；**`/api/stats` dream 段五键冻结不动**（多条同 kind 事件取最新 payload 的聚合面语义不变，accept-m7 断言原样）。**零漂移铁则（R-M18-2）**：未鉴权/单 token（owner 恒 "default"）部署下全部既有行为不变——owner 列对 default 行是纯冗余维度、水位键迁移惰性一次性、L0 default 窗口 = 改前全局窗口、encode 落点经 default_user 映射保持、Rewrite 联动 default 全量命中保持；既有测试与 accept m1..m9 不改照绿为证（m2 capture 段重点盯验）。**MCP wire 冻结**：`mem_capture` 工具签名/参数形状零变化，owner 注入纯服务端内部行为（direct 面 `capture_event` 显式入参、恒填 "default"）。**已知边界**：①**default_user 撞名**——`default_user` 配置为某具名 owner 同名值（如 "alice"）时 owner=default 与 owner=alice 同落 `personal:alice`，audit 反解恒取 owner "default"（具名 alice 产物指针若 default 名下无同会话行则诚实 skip 不产伪矛盾）、画像单键两人轮次后写覆盖（版本链留痕可回滚）——属配置撞名非实现缺陷，台账记录；②**/mcp 共享 default 租户**——直挂面（M9-T4 起多用户模式仅超管）无逐请求身份，`mem_capture` 采集恒落共享 default 租户、其 rewrite 联动按 default 规则跨库全量命中（可命中他人 personal 库的同会话指针记忆；撞键面窄——须同 machine+session 前缀；直挂面仅超管故暴露面有限），多用户成员会话采集走 REST `/api/capture`（SessionEnd hook / local 网关）落本人 owner——README 治理节（MCP 面）注明。

### 12.15 M19 修订：公开基准对齐——eval 外部数据集加载器与离线转换脚本（2026-11-20，M19 队列指令「公开基准对齐」——口径与计划经队列批准，细节 SDD 裁定 R-M19-N 记 progress.md）

**口径（R-M19-1/2）**：v1 = **检索对齐**——外部基准上量的是 gold 证据召回的 recall@k / MRR（与既有 eval 度量同轴，方可跨方案横比；答案生成评分是 RAG-eval，远期）；**数据获取离线化**——加载器只吃本地 JSON 文件，基准原始数据下载（HF / hf-mirror）与真基线实跑挂人工待办，eval 保持确定性、无网络、CI 可跑。**互斥与零漂移（R-M19-3）**：`--dataset-file <path>` 与 `--suite` clap 层互斥（同给明确报错）；缺省两不给 → suite 缺省值沿既有（`synth-zh-100`），synth 路径行为逐字节不变。**加载器 schema 与确定性校验**：单 JSON `{"memories":[{"id","title?","body","tags?"}],"queries":[{"q","gold":[memory-id],"subset?"}]}`（未知字段忽略，前向兼容）；重复 memory id（报 `memories[i]` 与首见下标）、gold 悬空/空（空 gold 的 recall 分母 0——NaN 毒化均值，先行拒绝）/组内重复（均报 `queries[i]` 与 id）、坏 JSON/必填缺失（serde 行列位置）、空白退化值（id/body/q 空白、subset 显式空串）逐项带定位报错；gold 的 memory id → 语料下标映射进**既有 Dataset**（与 gen_dataset 同形态，不造第二套），body 经 REST add 走既有 NewMemory 校验、type 恒 episodic（无 ≥10 字符下限且评测查询不带 type 过滤——type 对指标惰性）；`--k`/`--json`/`--adopt`/`LINGTAI_EVAL_EXTRA_TOML`/`--embedding-*` 对两条来源同样生效（评测管线复用）。**subset 语义（R-M19-4）**：沿 schema 可选 `subset` 字段，缺省单子集 `all`；词法/改写二分是 synth 专属构造，外部基准的类别体系（LOCOMO category / LongMemEval question_type）不套用——自定义子集名仅计入 `all` 分列，synth 分列行为零漂移。**报告正式化（T1 评审移交收编）**：`EvalReport` additive `dataset:{source,memories,queries,subsets,skipped_queries}` 溯源块（synth → `source="synth"`；外部 → `source=文件路径`、`suite` 置 `"external"`（回归 synth 语义——suite 是 synth 套件名，外部数据集不是套件）、`seed` 置 0（外部文件逐字节确定，不适用 seed）；`subsets` = 实际出现的子集名首见序去重）；`--json` 既有键全保留（suite/seed 位置不动，仅外部路径取值收编）。**单查询 400 skip（M19 final review R-M19-6，终审实测复现）**：自然英语问句含 `10:30` 等冒号时间时 tantivy QueryParser 按 `字段:值` 解析 → `GET /api/search` 400——此类单查询失败降级为 **skip+计数**（与转换器「不造假」哲学同构：不虚构零分读数、也不整体中止无报告）：`dataset.skipped_queries` 计数 + stderr 一行汇总（首条示例截断），跳过项不进 recall/MRR 分母；降级面最小——**仅 400 一类**，连接错/5xx 等其余失败仍硬失败；synth 查询恒安全（该字段恒 0）。**sanity 拆信号（T1 评审移交）**：`scope_prefix_ok` 断言语义收敛为「**有命中时无越界**」（探针命中全部落 `team:` 子树）；空命中 ≠ 越界泄漏——外部数据集探针（无 lexical 子集时退用首条未跳过查询 + `team:*` 前缀——400 语法类查询重放必再 400，不能作探针）零命中降为信息位（additive `probe_hits` 字段 + 表格 `n/a (probe hits: 0)` 行），不再出误导 FAIL；synth 路径（有 lexical 子集，语料四槽轮转保证 team 槽有成员）非空断言保持——零命中仍 FAIL，零漂移。**转换脚本（R-M19-5，cargo example 形态——`scripts/` 惯例是自包含 shell，带 serde 依赖的 Rust 转换器唯有 example 目标可编译可测）**：`cargo run -p lingtai-cli --example convert_bench -- <locomo|longmemeval> <in.json> <out.json>`，离线一次性、零网络；example 单测经 `cargo test -p lingtai-cli --examples` 进门（cargo 对 example 目标裸 `cargo test` 只编译不执行——M19 起该命令为验证必跑项）。LOCOMO 映射：会话轮次 → memory（id=`<sample_id>-s<n>-t<m>` 锚 `dia_id`）、QA evidence → gold（无证据/悬空引用跳过逐因计数，**不造假 gold**）、category → subset（1=multi-hop、5=adversarial 官方 evaluation.py 消歧，2/3/4 保守记 cat2/3/4——不引入假精确）；LongMemEval 映射：gold 优先轮级 `has_answer:true`（官方明示 turn-level memory recall 锚点），退化为证据会话全部轮，两者皆无（abstention）跳过计数。**诚实边界**：LOCOMO schema 对照官方 `data/locomo10.json` 实测核对（真实数据离线全量转换——**转换器级对账（非 eval 实跑）**：5882 memories / 1973 queries，跳过 13 条与原始 1986 QA 逐条对账吻合）；LongMemEval schema 对照官方仓库 README「Dataset Format」编写，**官方样本未实测**（本机 HF 直连不可达、镜像限流——mini fixture 单测锁定，真基线实跑挂人工待办）；hf-mirror 提示（`HF_ENDPOINT=https://hf-mirror.com` 或域名直换）与实跑命令链进 README eval 节；**会话级退化 gold 的读数语义**——无轮级证据题目的 gold = 整会话全部轮（可达数十条），recall@k 受 `min(k,|gold|)` 钳制，跨方案对比须同 gold 粒度（README 已注记）。

### 12.16 M20 修订：PG 单写者 serve 守卫——session advisory lock（2026-11-20，M20 队列指令「advisory lock 单写者收口」——消除架构分析 D 项缺口「tantivy 本地锁只护本机 data_dir，跨机双 serve 对同一 PG 库无机器级互斥」，计划经队列批准，细节 SDD 裁定 R-M20-N 记 progress.md）

**守卫连接设计（R-M20-1）**：advisory lock 绑 PG 会话而 sqlx PgPool 多连接——锁不可打在「池」上（任意连接归还即可能释放、漂移到哪条连接不可控），故 `PgStore::connect_with_pool` 在迁移自愈成功后、返回句柄前，`pool.acquire()` 取一条**专用守卫连接**执行 `SELECT pg_try_advisory_lock($1)` 并长持存 PgStore（`_guard: Arc<PoolConnection<Postgres>>` 字段——不参与池化借还竞争；PgStore 原有 Clone 保留，克隆共享同一守卫句柄，不二次加锁不破坏唯一性，测试锚定）；**最后一个句柄 drop → 连接归还/关闭 → session 锁自动释放**（连接纪律：不显式 UNLOCK，全靠会话生命周期——serve 崩溃/强退同样释放，无孤儿锁）。**顺序裁定：先自愈后锁**——自愈是 migrate 内的只读诊断 + 修复（可与只读诊断并行），锁语义纯 serve 实例面，先取锁会把自愈的并行诊断也串成临界区。**fail-fast 文案（R-M20-2）**：`pg_try_advisory_lock` 返回 false → `anyhow::bail!`，文案 = 「serve 单写者守卫失败（M20）：session advisory lock 0x4c494e4754410014 被占——另一 serve 实例已持有此库；如确需多实例，请各自使用独立 PG 库；持锁会话 pid N@addr」——不重试不自旋不静默（明确报错铁则）；持锁方诊断 best-effort（`pg_locks ⋈ pg_stat_activity` 的 pid@client_addr，可见性受角色权限限制，取不到不阻塞主文案）；错误经 `open_lingtai` → `run` → cli `serve_cmd` → `main` 的 `?` 链**完整透出**（anyhow Debug 打印整链，serve 进程退出码非 0——机器级实证：双实例实测第二者 exit 1 + stderr 全文案，启动 info 一行 `advisory lock acquired (key 0x4c494e4754410014)` 于第一实例 `-l info` 日志在位）。**key magic（R-M20-3）**：固定常量 `SERVE_GUARD_ADVISORY_KEY: i64 = 0x4C49_4E47_5441_0014`——高 48 位 = `"LINGTA"` ASCII 应用指纹（与同库其他 advisory lock 使用方错开；实证 paradedb 自身的 `pg_search mutable sweep` 后台工作进程持同库 advisory lock，键位不同天然不撞）、低 16 位 `0x0014` = 引入里程碑 M20（留低位换代：改 key = 换锁语义 = 显式决策）；**非 DSN 派生**——同库同 key 才构成单写者互斥，跨库天然隔离；常量 pub，serve 启动 info 行与锁实现同源不漂移（serve 单测锁定字面量）。**零漂移（R-M20-4）**：sqlite 路零触碰（tantivy 文件锁已是其单机守卫）；PG 单实例现状 connect 成功路径无行为变化（新占 1 条池连接除外），info 行为 PG 分支 only 的能力日志（`auth enabled` 行同类，`log_storage_capabilities` 打出）。**池语义与钳 2 行为变化**：守卫恒占 max_pool 中 1 条连接（**业务可用 = max_pool − 1**），池下限钳 `max(1)` → `max(2)`——max_pool=1 时守卫占满池、业务查询无连接可借，钳 2 保「守卫 1 + 业务 ≥1」最低可用（现网缺省 8、测试 2/4、无人传 1，实际零漂移；serve 配置 doc/README/两模板注记同步 ≥2）。**部署注记（T2）**：守卫连接是长空闲会话——PG 14+ 的 `idle_session_timeout` **缺省 0（不掐），勿对 lingtai 的连接角色/库开启**：服务端静默掐断守卫连接 = 锁已释放而 serve 不自知（单写者保证失效；serve 运行中另一实例竟能启动，先查此参数）；NAT/防火墙激进空闲超时同理会静默掐长空闲 TCP，跨网段长空闲链路建议调低服务端 `tcp_keepalives_idle`（如 60s）让守卫连接周期发 TCP keepalive 保活（README 部署节 + design §14 注记）。**测试选型（跨会话手动 UNLOCK 不可行）**：session advisory lock 只能由持锁会话自身释放——PG 的解锁函数校验当前会话持锁，**跨会话手动 `pg_advisory_unlock` 不可行**（另开会话对他人 session 锁解锁无效）；故「drop 后可重连」断言不能靠手动 UNLOCK 抢跑，只能等真实释放——而 sqlx 0.8 `PoolConnection::drop` 走 spawn(return_to_pool)（含 ping 往返）有异步毫秒级窗口，定长 sleep 会在慢机上偶发假红，用**有界轮询（≤10s）**吸收归还窗口后断言重连成功；并发双实例语义用第二个 `PgStore::connect` 模拟（不必真起两个 serve 进程——锁在 connect 层，serve 启动链路呈现由 fail-fast 实证另行覆盖）；pg_locks 探针实证 objsubid 语义与直觉相反（1 = bigint 单参形态，2 = int,int 双参形态），持锁断言按 classid:objid 高/低 32 位对账。

### 12.17 M21 修订：图谱化——memory↔memory 边模型、dream link pass 与检索图路融合（2026-11-20，用户队列指令②「继续图谱化任务」——四步路线（边表 schema→dream 第七 pass 产边→RRF 第三路融合→M10 行级谓词对边生效）方向已批，细节 SDD 裁定 R-M21-N 记 progress.md）

**边模型（R-M21-1）**：新表 `memory_edges`——无类型加权边 `(src_id TEXT, dst_id TEXT, weight REAL NOT NULL, reason TEXT NOT NULL DEFAULT '', created_at)`，唯一约束 `(src_id, dst_id)`，**无向语义按 canonical 存储序**：写入前两端 id 字典序排序、小者为 src（防 A→B/B→A 双向重复边，任意查询面对称）；`weight ∈ (0,1]` 关联强度（产边方给定：LLM 确认值或规则降级恒 0.5）；`reason` 记产边依据（规则候选来源/LLM 判定摘录，审计可解释）。**类型化边递延**：SIMILAR/EVOLVES/RELATES 语义类型不加——LLM 类型判定不稳定（M17 改写清洗教训）、演化语义已由 memory_versions/upgrade 聚类承载不重复建设；加 `kind` 列 additive 远期可补不破 schema。**scope 纪律（R-M21-5）**：边两端必须同 scope（写入时校验，跨 scope 拒绝明确报错——M18 租户口径）；边删除联动 = 任一端记忆**物理清理**时边级联删（`delete_edges_touching`），逻辑状态（conflict/archived/pending）**不断边**——浮现与否由检索侧谓词把门（边是底账事实，状态是视图维度）。**迁移（R-M21-6）**：SQLite `user_version` 10→11、PG `schema_migrations` 10→11（沿迁移链惯例先 DDL 后记账 + 自愈教义列缺失补建）；StoreBackend 扩面最小三法：`edges_for(ids, hop) -> Vec<Edge>`（邻居查询，hop∈{1,2}，**递归 CTE 下推**——PG `WITH RECURSIVE` 与 SQLite `WITH RECURSIVE`（3.8.3+）双后端等价，2 跳钳制防深链爆炸）、`replace_edges(owner 范围内 batch)`（link pass 批量写：同 src 集合全换，幂等重跑）、`delete_edges_touching(id)`。**产边（R-M21-2）：dream 第七 pass `link`**，两阶段——①**候选=纯规则**：对新编码/新变更记忆取 knn top-ε 邻居（余弦阈值门，无 LLM 参与候选生成——候选必须便宜且确定）；②**确认=LLM 增强**：`[llm.chat]` 在场时对候选批判 related 与否 + weight + reason（结构化输出强校验清洗，M17 同款纪律），**chat 缺席降级为纯规则边**（weight 恒 0.5，reason 记 `rule:knn`——降级铁则：缺配置=能力降级不报错）；**无 embedder → link pass 整体 skip**（无候选源，报告记 skipped 原因）。**水位沿 M18 逐 owner 模式**：新键 `lk:o:<owner>`（本 pass 无旧键可迁移，各 owner 首扫全量候选；防饥饿游标裁剪 R-M18-9 同款纪律沿用）；pass 顺序 = 第七位挂 decay 之后（产边消费的是已编码稳定记忆集，不与 encode 竞争同轮新行）。**消费（R-M21-3）：检索 RRF 第三路**——`hybrid_search_inner` 融合段扩展：对两路（BM25/向量）已召回的命中记忆集取 1 跳邻居（`edges_for`；边 weight 检索路消费递延——link pass 产的 weight 字段当前仅审计面，检索路未消费），邻居按「其最高 ranked 端点的 rank + 1」派生 rank 构成第三路进 `rrf_fuse`（同分按 id 升序确定性）；**邻居浮现 fail-closed**——邻居记忆自身必须过同一 ScopeView（M10 行级 ACL）与时间谓词（M13 口径），不可见邻居不贡献不外泄（被过滤邻居不占 rank 槽）；**不做显式结果注入**（直接改召回集破坏零漂移语义，递归展开注入结果集递延）；邻居已在两路召回中者不重复计路（rank 取三路最优，rrf_fuse 既有语义天然处理）。**权重与零漂移（R-M21-4）**：`[search] graph_weight` 新键（缺省 0 = 图路关闭；`graph_weight ≤ 0` 或边表空 → 检索路径**逐字节不变**——图路短路先例 = `SearchWeights::all_disabled`，零额外查询零额外元数据加载）；graph_weight 为开关门：>0 即开（0.01 与 100.0 行为相同——值仅开关语义）、≤0 关；值不缩放贡献（RRF 1/(k+rank) 各路同构，连续缩放无 eval 证据支持——M12 教训；改值即换门不换强度；RRF k=60 同常数）。**冻结面不动**：`/api/stats` dream 五键、MCP wire 零触碰（link pass 事件 `dream.link` additive 进事件流，多 owner 逐条同 M18 encode 先例）；REST explain additive 加 graph 路 rank 分解（M11 `rrf_by_id` 快照同款，键隔离不破既有断言）；config.example.toml 新键全注释形态（零生效键铁则）。**eval 面**：`LINGTAI_EVAL_EXTRA_TOML` 注入 `graph_weight` 即可 A/B 图路贡献（M17 --adopt 同款度量轨哲学——不加生产缺省权重，M12 教训：无证据不调参）；合成语料无显式关联结构，图路收益的正读数依赖 link pass 先产边，矩阵实跑挂人工待办（README 命令示例）。**验收**：双后端逐测试等价（递归 CTE 语义对齐——SQLite/PG 递归 CTE 语法子集交集内实现）；零漂移由「缺省配置全量测试 + accept m1..m9 原样绿」背书；图路开启路径新增定向测试（邻居浮现/谓词 fail-closed/weight 门/双向 canonical 无重复/级联删/scope 校验拒绝）。

### 12.18 M22 修订：加固批——same-scope 聚类门、边 weight 门槛与测试补强（2026-11-20，用户指令「继续」采纳 M21 完结报告的 B+C 打包建议——细节 SDD 裁定 R-M22-N 记 progress.md）

**same-scope 聚类门（R-M22-1，根治 R-M18-11 递延）**：upgrade pass 聚类候选生成按 scope 过滤——组内全同 scope 才成组，跨 scope（跨租户）组不再出现于新提议；存量 pending 的历史跨 scope 提议不清理（人工批准面仍可处置——断新增不溯往）；单用户部署（全同 scope）行为零漂移。design §20 的 R-M18-11 已知边界条目随修收口为「已根治」。**边 weight 门槛（R-M22-2）**：`[search] edge_weight_floor`（f64 缺省 0.0 = 不过滤 = 现状逐字节零漂移）——图路邻居过滤链首道：参与融合的边 weight < floor 则其邻居不贡献（fail-closed 同 M10/M13 口径；值域 [0,1]，>1 合法=图路全关（README 明写），<0/NaN 启动明确报错）；**纯门不缩放**——缩放（weight 连续调制图路贡献）需 M21 图路 A/B 矩阵证据（M12 教训：无证据不调参），递延至矩阵实跑后有据再议；边表 weight 字段自此有检索面消费方（M21 终审 Minor「weight 未消费」闭合）。被 floor 淘汰的邻居不进 explain `graph_by_id`（口径同其它被滤邻居：未贡献即不出现）。**测试补强（R-M22-3/4/5）**：①link→search 单一端到端集成用例（种高相似记忆对 → link_pass 无 chat 降级产规则边 → hybrid_search 开门断言邻居浮现、关门对照——锁定闭环契约，M21 终审点名）；②图路×RERANK_TOP 精排窗组合测试（邻居分数处精排窗边界的构造场景，截断行为锁定为融合契约）；③`cargo test -p lingtai-cli --examples` 收编 accept-m9 尾部段（M19 起验证必跑项进门）；④M18 `authed_test_app` 夹具与 tests/users.rs 重复抽公共 helper（纯重构零行为）。冻结面全部不动（stats 五键/MCP wire/REST 形状）。

### 12.19 M23 修订：图谱显示搜索——AGE 图引擎适配层与邻域查询面（2026-11-20，用户指令「继续实现图谱显示搜索，初期使用 postgresql AGE，一样供适配层便于后续扩展专业图数据库」——细节 SDD 裁定 R-M23-N 记 progress.md）

**GraphBackend 适配层（R-M23-1，用户指令核心）**：独立 trait（不扩 StoreBackend）——`graph_neighborhood(seed_ids, hops, filter) -> SubGraph{nodes,edges}` + `sync_edges(batch)` + `rebuild_graph()`；实现矩阵 = **AgeGraph**（PG + Apache AGE 扩展，openCypher `MATCH (n)-[e*1..2]-(m)` 邻域查询）/ **RelationalGraph**（既有 edges_for 递归 CTE 封装——SQLite 与未显式配置 age 的 PG 的缺省实现）/ 远期 Neo4j 等专业图库（=加实现，架构上零改动的扩展点）。**cypher 拼接面的转义纪律（T2 评审 Critical-1 后固化）**：openCypher 文本无参数绑定通道（cypher `$$` 字面串不吃 SQL 参数，AGE v1.5 实测）——字符串值经 `cypher_escape` 转义后拼接（`$` 转为反斜杠 u0024 的四位十六进制转义——防值内裸 `$`/`$$` 提前闭合外层美元引用的数据驱动语句注入面；NUL 明确拒绝——AGE 词法器拒绝 `反斜杠 u0000`），seed id 走白名单（`[A-Za-z0-9_-]` 长 ≤128，白名单外 seed 串视同无匹配返回空集不报错——R-M23-9 种子语义统一）。**source of truth（R-M23-2）**：memory_edges 表恒为事实源——AGE 图是查询面镜像（serve 启动全量 rebuild + 边写同事务增量 sync），且 **AGE 只供拓扑（T2 评审后收紧）**：节点元数据 title/scope/type/status 实时自 memories 表装配（update_memory/set_status 改表即刻反映，无「陈旧至重启」窗口），图内顶点属性仅为拓扑锚（写面仍写、读不依赖）；理由：SQLite 部署无 AGE（表是唯一事实）、边与 memories 事务一致（AGE 独立存储避免跨存储事务）、AGE 缺席 fallback 零功能损失（降级铁则：缺配置=能力关闭不报错）。**配置（R-M23-5）**：`[storage.postgres] graph_backend = "relational"`（缺省=现状逐字节零漂移）`| "age"`——age 需扩展在场（`CREATE EXTENSION age`，README 注记），配置 age 而扩展缺席 → 启动明确报错不静默回落（配置语义明确铁则）。**REST 查询面（R-M23-3，additive REST-only——MCP wire 冻结，explain/since 先例）**：`GET /api/graph?seed=<id>&hops=1|2&scope=` → JSON `SubGraph{nodes:[{id,title,scope,type,status}],edges:[{src,dst,weight,reason}]}`；ACL 同 index_view guard 模式（scope 级 Reader 门 + 行级 ScopeView fail-closed——不可见节点不返回、其边不外泄，M10/M21 口径）；hops 钳 1..=2 越界/非数字 400；seed 悬空 404（handler 查 memories 表判定存在性，与图后端解耦——图后端对不可能存在的 seed 返回空集而非报错）。**UI 展示面（R-M23-4）**：ui.rs 零 JS 先例——服务端渲染 SVG 邻域图（种子居中、hop=1 内环/hop=2 外环辐射布局、边深浅映射 weight、reason title 悬停提示、节点 href 点击=以该节点为新种子的链接跳转——纯 HTML+SVG 零 JavaScript）；v1 最小辐射布局不做力导向。**检索融合路径零触碰（R-M23-6）**：M21 图路融合继续直调 edges_for（表为源）——AGE 面只服务新查询/展示 API；检索切 AGE 留证据再议（M12 教训）。**部署与测试（R-M23-7）**：测试第三容器 lingtai-age-test（127.0.0.1:15434）——DockerHub 不可达环境的源码编译引导（GitHub tag `PG16/v1.5.0-rc0` + pgvector/pgvector:pg16 基镜像 make install，Dockerfile 一次性引导产物）；等价矩阵扩容：AgeGraph 与 RelationalGraph 同数据同查询 SubGraph 节点/边**集合**一致（R-M16-7 集合级口径——openCypher 与递归 CTE 的边遍历顺序不要求逐位同）；SQLite 部署 API/UI 走 RelationalGraph 功能等价（三环境：sqlite / PG+relational / PG+age）。冻结面：/api/stats 五键、MCP wire、既有 REST 形状零触碰；config.example.toml 新键注释形态（零生效键铁则）。**边界注记（终审补）**：`edge_weight_floor`（M22）只作用于检索融合路——/api/graph 与 /graph 展示面全边显示不受 floor 筛选；age 模式进程总连接预算 = max_pool + 2（AGE 专用池独立计量）。

### 12.20 M24 修订：Neo4j GraphBackend——专业图数据库首例接入（2026-11-21，用户指令「按建议持续推进」——兑现 M23 适配层扩展点「接专业图库=加实现」；细节 SDD 裁定 R-M24-N 记 progress.md）

**第三实现（R-M24-1）**：Neo4jGraph 挂 GraphBackend trait（三法零改动——适配层设计的首例兑现验证）：`neo4rs` 驱动（bolt），`graph_neighborhood` 用原生 Cypher 可变长无向路径 `MATCH (a:Memory) WHERE a.id IN $ids MATCH (a)-[rels:RELATES*1..2]-(b:Memory) UNWIND rels … RETURN`（**原生参数绑定，无 AGE 的文本拼接转义面**——注入结构性闭死，R-M24-4；唯一例外：变长路径深度位 `*1..{hops}` 不可参数绑定〔Neo4j 语法限制〕——hops 已钳 1..=2，按白名单分派 1/2 两条字面语句，无用户数据进文本）。**写路径语句面**：`rebuild_graph` = DETACH DELETE 清空 + `sync_edges`（UNWIND 批 MERGE 端点/边 + SET 属性——幂等 upsert）全量重灌；**边写增量镜像是「全换」语义而非纯 MERGE**——`replace_edges` 表提交后经 `EdgeMirrorHook`（`after_edges_committed`）执行 `mirror_replace`：删种子触达边（无向匹配）+ MERGE 新边集，**同一 Neo4j 事务原子**（与表侧 replace 全换语义对齐，无删后建前中间可见态，防 stale 边残留）。**一致性级别差异（与 AGE 的关键不同，spec 明示）**：AGE 与业务表同库同事务（表图同生共死强一致）；Neo4j 跨进程无跨库事务——replace_edges 表写成功提交恒为源后追写镜像，**Neo4j 失败 warn + `mirror_failure_count` 计数不回滚表**（钩子自消化永不向表写路径回传失败；表恒为源 R-M23-2 纪律；镜像允许暂时落后，serve 启动 rebuild 全量收敛）——即「同事务强一致（AGE）vs 最终一致+重启收敛（Neo4j）」。**连接面快败纪律**：neo4rs 池惰性建连（构造成功 ≠ 服务可达）——attach 以显式事务 `start_txn`（BEGIN 单往返、不重试）逼出真实握手，连不上启动明确报错；写路径恒走显式事务单发不重试（绕开驱动 `Graph::run` 对瞬态失败的退避重试至 60s——死端口快败），读路径 `Graph::execute` 自动重试（只读无副作用）。**元数据自表装配**（R-M24-3 沿 M23 T2 修复后架构）：Cypher 只供拓扑（顶点 `Memory {id}`、边 `RELATES {weight,reason}`），title/scope/type/status 实时自 memories 表（图后端持 StoreBackend 引用——天然跨 sqlite/PG）。**配置（R-M24-2）**：`graph_backend` 扩值 `"neo4j"`（**权威键 `[storage.graph] graph_backend`**——未设回落 `[storage.postgres] graph_backend` M23 键，既有 PG 部署零漂移，两键同设以权威键为准）+ 新节 `[storage.graph.neo4j] {uri, user, password}`（三键必填，缺任一启动指名报错）；连不上启动明确报错（配置语义明确铁则）；**图后端与存储后端解耦首例**——SQLite 库 + Neo4j 图镜像是合法组合（配置面允许 [storage] sqlite + [storage.graph.neo4j] 并存；PG 库 + Neo4j 图同合法），sqlite + age 启动拒绝（AGE 同库同事务前提）。**等价矩阵（R-M24-5）**：relational / AGE / Neo4j 三实现同数据同查询节点/边**集合**一致（R-M16-7 口径）；测试 env `LINGTAI_TEST_NEO4J_URI`。冻结面零触碰（/api/graph wire、stats 五键、MCP 不动——消费门面不变）。新依赖 `neo4rs` 进 workspace（首个图数据库驱动，R-M24-6）。

### 12.21 M25 修订：守卫连接 split-brain 探活（2026-11-21，用户指令「按建议持续推进」——M20 终审递延项收口；细节 SDD 裁定 R-M25-N 记 progress.md）

**周期自检（R-M25-1/4）**：PG serve 启动时 spawn 周期任务（缺省 30s），经**守卫连接自身**（同连接才能发现 TCP 半开）跑锁持有自检：`SELECT 1 FROM pg_locks WHERE locktype='advisory' AND objsubid=1 AND (classid::bigint<<32|objid::bigint)=<key>`——既探活又验证锁仍在（连接活但锁被 DBA 清的极端态同覆盖；探针查询以 `tokio::time::timeout` **10s 封顶**——黑洞分区〔包静默丢弃无 RST/FIN〕下查询永不返回，超时 = 失败同路径，fail-closed 不被挂起）。查询失败（含超时）**或**锁不在 → `tracing::error!`（split-brain 风险说明 + 处置指引）+ `std::process::exit(1)` **fail-closed**（宁可停服不可双写——运行期「明确报错不静默」的延伸）。**缺省开启 30s = 有意的行为增强（语义修订，R-M25-2）**：成功静默零日志（可观察面不变，仅 PG 侧多 30s 一条轻查询）；`[storage.postgres] guard_probe_secs` 可配，**0 = 关闭逃生舱**（回 M20 行为）；sqlite 路零触碰。**测试（R-M25-3）**：`pg_terminate_backend` 杀守卫会话模拟 idle_session_timeout/NAT 静默掐断（真容器）；「判定退出」抽为可注入回调（生产绑 `process::exit`，测试绑 channel）——锁定判定逻辑而非 exit 本身。

### 12.22 M26 修订：Reranker 双形态 + rerank 窗可配（2026-11-21，A 组归因实验产出——reranker 为最大提升杠杆〔LOCOMO MRR +49.8%〕而 lingtai 仅 TEI 形态、主流端点 Cohere 形态；细节 SDD 裁定 R-M26-N 记 progress.md）

**双形态（R-M26-1/2）**：`[llm.reranker]` 新键 `format`——`"tei"`（**缺省，现状逐字节零漂移**；请求 `{query, texts}`）| `"cohere"`（请求 `{model?, query, documents}`、响应 `results:[{index, relevance_score}]}`）；路径复用 endpoint()（{base}/rerank）；两形态归一为 `(输入序号, score)` 按 score 降序稳定排序（同分保持端点返回序）；显式配置不自动探测。**rerank_top 窗口可配（follow-up db4da13）**：`[search] rerank_top`（缺省 20）——精排窗外的候选对 r@20 不可救（窗外天花板实证），扩窗留作扫参位。实证：LOCOMO Cohere 直连与适配代理 delta=0.00e+00 逐位复现（omlx 端点）。

### 12.23 M27 修订：检索管线校准第二波——RRF 路权 / rerank 上下文 / 改写双路 / 召回窗可配（2026-11-21，用户指令「按建议改动」——A 组召回窗实验负收益后的校准落地；细节 SDD 裁定 R-M27-N 记 progress.md）

**四键（R-M27-W2/W6/W3/W1，全部 `[search]` 段）**：`bm25_road_weight` / `vec_road_weight`（f64，缺省 1.0/1.0）——RRF 融合分 = `w_bm25·1/(k+rank_bm25) + w_vec·1/(k+rank_vec)`；0 = 该路零贡献（条目仍入池分恒 0，不剔除——融合面对两路召回并集保持完整）；负值钳 0；NaN 启动明确报错（配置错误不得静默）；inf 合法（该路独大，R-M27-2）；图路第三路恒不加权（rrf_add_road 机械补 1.0 实参，图路加权递延正收益证据，M22 口径）。`rerank_context`（"plain"|"meta"，缺省 "plain"）——plain = 精排文本 title+\n\n+body（嵌入文本形态，现状）；meta = 其后追加 `\n[YYYY-MM-DD] tags: a,b`（tags 空止于 `]`）——给 reranker 时间/标签上下文（时序查询判新旧）；**嵌入写入格式不动**（改它使全库存量向量失效）；未知值 TOML 解析即报错（serde 枚举拒绝，沿 M26 format 键先例）。`query_rewrite_roads`（"bm25"|"both"，缺省 "bm25"）——both = 改写产物同时喂向量路查询嵌入（原查询废弃）；改写器缺席/失败回落时 both ≡ 缺省（回落产物即原查询）。`hybrid_recall`（usize，缺省 30，0 钳 1）——两路召回条数；融合前过滤在场时 over-fetch 窗仍受 CAP 200 钳制（`min(200, max(recall, 3×limit))`，M10-B 口径不变），无过滤分支裸槽位（显式配置自主，R-M27-4）。**A 组实证背景（LOCOMO 同 seed 双臂，2026-11-21）**：召回窗 30→100 双臂负收益（纯混合 MRR −2.8% / +rerank −1.8%）——两臂 r@20 逐位同 0.6936 自证等权 RRF「双路弱共识」（BM25 rank40 + vec rank45 ≈ 0.0195）挤出单路强命中（rank3 ≈ 0.0159）、污染 top-20 集合本身 rerank 救不回（W2/W1 立项依据 + 缺省 30 背书）；rerank_top 20→50 零差异（r@20 0.7160→0.7165 噪声级）——精排窗不是瓶颈，r@20 天花板在双路召回并集覆盖率/嵌入模型极限；缺失 gold 连两路 top-100 都进不了（嵌入/词法双弱）——换更强嵌入模型才是本质路径。**缺省零漂移**：四键缺省（1.0/1.0、plain、bm25、30）与 M26 行为逐字节一致（rrf_fuse unity 位级测试锁 + rerank_text plain 恒等测试锁 + bm25 路缺省断言）；eval 扫参经 `LINGTAI_EVAL_EXTRA_TOML` 注入（README 注记与模板已载）。

### 12.24 M28 修订：eval 执行效率——thinking 透传 / 预热库 / warmup 收敛 / 播种并发（2026-11-21，用户指令「先优化 eval 执行效率+用 Qwen3.6-35B-A3B」+ peer 会话三慢因诊断；细节 SDD 裁定 R-M28-N 记 progress.md）

**thinking 透传（T1）**：`[llm.chat]` 新键 `enable_thinking`（Option<bool>，缺省 None 不发送——未配键的既有部署请求体逐字节零漂移，wiremock 零漂移锁测试）；Some(t) 时 complete() 请求体追加 `"chat_template_kwargs": {"enable_thinking": t}`——omlx 网关 Qwen3 系思考模型的关思考开关。实测：**Qwen3.6-35B-A3B-4bit 关思考后 0.077s 出 content（11 token）vs qwen3.8-27b-4bit 秒级（10×+ 提速）**——旧结论「Qwen3.6 thinking 不可用」就此修正（当时不知有此开关）。连带 Msg.content 改 Option<String>：content null/空（思考模型正文留在 reasoning_content）时显式 bail，文案带 `enable_thinking = false` 配置指引（不再 decode 炸 String）。**预热库（T2）**：eval 旗标 `--data-dir <PATH>`——目录存在且含可解析 `eval-seed-map.json`（`{"memories": N, "ids": [...]}`，memories = 建库数据集语料数指纹，ids 播种请求序）→ 复用库（stderr `reusing prebuilt store at <PATH> (N memories)`），**跳过播种/异质化/adopt 三段**（时间戳与 confidence 是 A/B 旋钮面，重放即漂移；adopt>0 打 stderr 提示行 `--adopt N skipped on prebuilt store`——注入只在播种路有意义）；不存在 → 建库播种后写 seed-map，目录不删（缺省 tempdir 照删，零漂移）。**双守卫**：指纹不符（换过 `--suite`/`--dataset-file` 而目录没换——重播叠加语料/沿用错位打分；同 suite 换 `--seed` 语料条数恒等，指纹与库实况双守卫都拦不住，会静默错位打分——换 seed 必须换目录）与库实况不符（`GET /api/stats` memories.total ≠ map.memories——删库留 map 的空库全零报告）均明确报错退出；播种路另有**空库守卫**（目录非空而无有效 seed-map = 首跑崩溃残留，拒播防语料叠加；仅 `--data-dir` 路径，缺省临时库零漂移）。**铁律：多臂对比必须每臂 `cp -r` 副本**——检索命中触 `touch_accessed` 回写（M5-T1），共路径互相污染 recency 底账。**warmup 收敛（T2）**：`--warmup-secs <N>`（缺省 0 不等待）——播种/复用完成后、首查询前，以 8 个均匀样本（scope 与 SCOPES 播种槽位对齐——缺省无参查询回退 personal:default 恒空读数，R-M28-2 修复）`GET /api/graph` 汇总边数轮询（5s 间隔），连续两个间隔三读数持平 = converged 或 N 秒上限 = timeout（R-M28-1 裁定「两个间隔不变」判据；budget 只计 sleep 间隔累计，graph GET 往返另计），stderr `warmup: edges=<total> waited=<secs> (converged|timeout)`；两态都继续评测（等待是收敛优化非正确性前提）。图路实验配 `[llm.chat]` 让 dream link pass 产边后此旗标才有意义（无 LLM 恒 0 边立即收敛）。**播种并发（T2）**：播种/异质化 tokio JoinSet 并发窗口 8，ids 按请求序归位（乱序归位锁测试）；**打分循环保持串行**——recency 回写时序是跨臂可比性前提，并发打分不可行（递延边界已文档化）。R-M11-5「同 seed 同数据」范围是数据集生成，created_at 系服务端墙钟本非确定——并发不破既有承诺。冻结面零触碰：CLI 旗标非 wire，warmup 读数走既有 `/api/graph` 不加 stats 键，config.example.toml 注释形态（零生效键铁则）。

### 12.25 M29 修订：QA-judge 评测层（2026-11-21，用户裁定「先不走图路按建议来」——图 2.0 搁置后的前置基建；细节 SDD 裁定记 progress.md）

**旗标语义**：eval 旗标 `--qa-judge` 在检索打分（recall@k/MRR）之上叠加 LLM-as-judge QA 读数——每查询**2 次 LLM 调用**：检索 top-5 命中（title+body，`QA_CONTEXT_TOP=5`；`--k` 最大值 < 5 时上下文收窄并打 stderr 提示行）拼上下文 → chat 生成简答（`max_tokens=256`）→ judge 严格输出 0/1（`max_tokens=8`；非法输出按 0 分计 + `judge_parse_fail` 计数、不剔分母——宁计 fail 不猜分）；报告 additive `qa_judge{score,n,judge_parse_fail,judge_model}` 块，旗标关 = 键不出现（缺省报告逐字节零漂移）；QA 链嵌既有逐查询循环内**串行**执行（recency 回写时序不受扰动），两类查询不进 QA 分母（`n` = 实际进链查询数）——HTTP 400 语法类 skip 与缺 answer（后者检索打分照常，跳过的仅 QA 链），chat 调用失败硬中断（配置性失败不静默记 0 毒化读数），进度每 100 查询一行 stderr。**answer 依赖**：数据集 queries 需带 `answer` 参考答案——convert_bench 透传 LOCOMO qa.answer（String 原样、**Number 归一为字符串**——原始实测 6 条整数形态如年份 2022；bool/null/无键 = 无 answer，产物键不出现；LongMemEval 分支暂不透传，零假数据原则），loader 向后兼容旧产物（缺键 = 无 QA 读数）；**部分缺失 → 该查询跳过 QA 链**（不进分母、chat 零调用，检索打分照常）+ stderr 计数行 `qa-judge: N queries skipped (no answer)`——LOCOMO 444 条 adversarial 类无 answer 属数据本性；**有效 answer 为 0**（全缺/全空白）→ 播种前明确报错不跑评测（synth 套件不产 answer 即此态）。chat 配置源 = `LINGTAI_EVAL_EXTRA_TOML` 的 `[llm.chat]` 段——与被测 serve 同一份注入（eval 进程内解析同一字符串，零新 env；无 env/无段/坏 TOML 明确报错；`enable_thinking=false` 实测 Qwen3.6-35B-A3B 0.077s/次是 1650×2 调用的量级前提）。**同模型局限（明示）**：生成器与 judge 共用同一 `[llm.chat]` 端点——自评偏差已知，`judge_model` 键留读数溯源（引用必带该限定），独立 judge 模型是未来配置扩展非当前承诺。**业界口径关系**：Mem0 LOCOMO LLM-judge 66.9%（graph 68.4%；第三方复现 50% 出头 + judge 模型不一致批评在案，arXiv:2504.19413）、Zep 主基准 DMR/LongMemEval 非 LOCOMO（arXiv:2501.13956）——lingtai QA 分与 Mem0 同口径（检索→生成→judge 0/1）可横比，读数需带 judge_model 限定。冻结面零触碰：CLI 旗标非 wire，报告键 additive（skip_serializing_if），config.example.toml 零新键。

### 12.26 M30 修订：四管道自动批准 + audit 三分支仲裁——人工质控收窄至 DELETE 类（2026-11-22，用户批准 spec `2026-11-21-memory-tier-alignment-and-autoapproval` Part B〔与主 spec 冲突处以该 spec 为准〕；细节 SDD 台账 `lingtai/.superpowers/sdd/2026-11-22-lingtai-m30-autoapproval/progress.md`）

**政策**（spec Part B）：四条 LLM 提炼管道产出零人工直接生效——encode 产 active（confidence 沿 LLM 产出不做门——遥测字段非批准门）；upgrade 提议直接 active + 同轮对账归档簇原件（「批准-归档绑定」铁则随批准自动化自然满足）；merge 等价即并（早入者 `merge: superseded by <晚者id>` 软删归档、晚入者保留——软删〔archived + 版本链可回滚〕不算 DELETE 类，归自动执行）；profile 归纳直接 active（update 分支非新批准）；audit 三分支仲裁替换「contradictory → conflict 人工终审」：①contradictory+correction 新代旧（UPDATE 语义，mem0 形态——correction 落新条 active + 旧条 `audit: superseded by <新id>` 归档）、②无 correction 作废旧条（`audit: contradicted, no successor`，不产新条）、③coexist 双 active 不动、④unverifiable conflict 兜底进 `/review`（证据链断裂不硬裁的安全阀）、⑤consistent 不动；conflict 状态保留给 ④ 与 decay 硬提议。`/review` 队列新语义 = decay 硬提议 + unverifiable + 存量未裁行。安全网换位（B4）：事前人审 → 版本链可回滚（rollback 是 archived 复活唯一正门，REST 状态机拒绝 archived 直接翻转）+ 事件可回放。**裁定摘引**：R-M30-1 推翻 M1「梦稿不轻信」（立场改为版本链兜底 + 事后回滚，错误梦稿最长存活一个 audit 抽样周期）；R-M30-2 推翻 M5「升级永不自动生效」；R-M30-3 推翻 R-M12-3「画像恒 pending」；R-M30-4 收窄 M2 audit 人工终审为三分支；R-M30-5 `/review` 队列语义收窄；R-M30-6 低置信例外路由不做门（confidence 无校准依据，对齐 mem0）；R-M30-7 团队画像输入不含隐性行为信号（M32）；R-M30-8 audit_sample 缺省 20 不动、密度按端点吞吐实测定（政策后 audit 是唯一主动质控面）、链式风险观测条件 = 同 source 族跨连续轮次反复 superseded 应加密度/防护；R-M30-9 A4 端点族关系 M31 裁定；R-M30-10 `memories.approved` 事件仅自动路径落（人工批准不落，现状零漂移）、「auto:」前缀只在事件 payload（版本链 reason 沿固定落款字面）；R-M30-11 MCP mem_add / REST save 恒 pending 不动；R-M30-12 merge/audit 报告字段改名（`merged`；`superseded`+`coexist`+`unverifiable`）——内部遥测面无 wire 冻结。**读数面**：`memories.approved` 审计事件（actor=`dream`，payload `{memory_id, pipeline, reason}`，四管道产新条逐条照落、merge 归档不产新批准不落）；`StoreBackend::list_events_by_kind(kind, limit)` 双后端读取口（events 行整读含 payload，`at DESC, id ASC`）；`/review` 页「自动批准（dream）」段回放最近 20 条（memory_id 行链 `/memories/{id}` 供复核与回滚导航，纯 additive 段）；`dream.merge` payload `conflicts_flagged`→`merged` 键更名（对外可观测变更公告）、`dream.audit` payload `conflicts` 拆三计数。**冻结面零漂移**：REST 端点行为 / MCP wire / stats 五键不动（`/review` 页纯 additive 段）；config.example.toml 零生效键；accept-m1..m9 政策性断言按 R-M10-5 程序逐 task 修订（m2 审核闭环〔T1〕、m5 段 2/3 自动批准+等价即并〔T2/T3，段 2 结构性重排——同 tick 对账下从 `lt:e:` 提议指针反解原件 id〕、m7 零改动、m2 段 2「不进待审段」断言观测面收窄〔T6 引入 `/review` approved 段使直批 id 合法出现在行链，全页 grep 收窄为待审段切片——design §17 M30 修订记录在案〕），新增 `accept-m30.sh`（encode/upgrade/merge/audit/profile 五路 + `/review` 队列构成收窄断言）进门冻结名单。实施六 task（encode/merge/upgrade/profile/audit/收口观测），逐 task commit：`c525c1a`（T1 encode）/ `15425b9`（T2 merge）/ `f47acca`（T3 upgrade）/ `26bbfbb`（T4 profile）/ `2de0669`（T5 audit）/ `4b10712`（T6 观测面 + accept-m30 + 文档 + 全量验证）/ `e01682b`（T6 修复回合：design §3.3 旧口径清偿 + accept-m30 pipeline 全集断言 + audit 链式风险注释——终审 Approved-with-deferred-items，4 Minor 全递延成立）。

### 12.27 M31 修订：T0 原文回溯——指针解析原语下沉 core + REST 双语义端点 + MCP mem_source 五件套（2026-11-22，用户批准 spec `2026-11-21-memory-tier-alignment-and-autoapproval` §A4〔R-M30-9 裁定的落地里程碑〕；细节 SDD 台账 `lingtai/.superpowers/sdd/2026-11-22-lingtai-m31-t0-lookthrough/progress.md`）

**政策**（spec §A4）：Agent 面可回溯 T0 原文——记忆 sources 里的 `lt:t:` transcript 指针从「死引用」变为「可回读」：指针解析原语（两代指针分径/残形守卫/FNV-1a 内容寻址哈希）自 dream 下沉 core 新模块 `tpointer` 单点（dream audit/upgrade 改消费同源，对照语义 `resolve_transcript` 本体不动），净新增展示语义复合 `resolve_pointer → PointerResolution::{Exact, Changed{current, pointer_hash}, Missing}`（展示面哈希不等**如实返回当前行 + 指针哈希**，与 audit 对照语义的「跳过防伪矛盾」分径）；REST 新端点 `GET /api/transcripts/{id}` 双语义（`:id` = ULID 行 id 直读〔行 owner 门，他人/无行同 404 不区分不泄漏〕或 URL 编码 `lt:t:` 指针〔`?owner=` 必带且 == 请求者：缺/空 400、他人 404 防探测；两代指针经 core 分径；Exact/Changed 在场行再叠**行级 owner 守卫**——旧格式/残形回落按行 id 回表不做 owner 过滤是 T1 audit 级合同，租户收口在端点层；无行 → **200+status=missing+内容键 null**，与 404〔行不存在/无权限〕语义分层〕；`?max_chars=` 钳 [1,24000] 缺省 24000 按 UTF-8 字符边界截断 + `truncated` 如实；原文未脱敏——本人租户限制是安全边界）；MCP 第五件 `mem_source(id)` 聚合回溯（`{memory:{id,title?,type,scope}, sources:[{pointer,status,content?,truncated,pointer_hash?,note?}]}`——exact 无 note / changed 附「已非编码时原文」note / missing 附「不在库中且 ≠404」note；team scope 等非 personal 无 owner 可定位 → missing 不回表）与 `mem_get` additive 键 `sources_readable`（存在 `lt:t:` 指针 → true；两形态〔RestBackend 走端点聚合 / DirectBackend 进程内直调 core 并自带同款行级门〕同 schema，正文 24k 截断同界）。**裁定摘引**：R-M31-1（R-M30-9 落定）transcripts 端点独立、与 `/api/l0` 分立不并族——原文层直读非 LLM 非缓存（原文层 vs 摘要层）；R-M31-2 端点双语义一端点两用，MCP rest 复用免另开复合端点；R-M31-3 missing = 200+status=missing（端点可达内容缺席）与 404（行不存在/无权限）语义分层——不撒谎不混淆；R-M31-4 `mem_get` 加 `sources_readable` 是 spec §A4-3 明示 additive（MCP wire 冻结面允许 spec 授权 additive 键——旧客户端忽略）；R-M31-5 team scope 指针 owner 反解无 personal owner → 标 missing 不回表（跨租户读递延，spec §A4 边界明示）；R-M31-6 audit 对照语义（filter 掉哈希不等）与 mem_source 展示语义（如实返回+changed 标注）分立——core 只搬解析原语 + 新增展示语义复合，dream 的 `resolve_transcript` 本体不动。**读数面**：`GET /api/transcripts/{id}` 响应 schema `{status: exact|changed|missing, id, owner, machine, project, session_id, agent, at, content, truncated, pointer_hash?}`（`pointer_hash` 仅 changed 附带）；MCP tools/list 五件套；`mem_get`/`mem_source` 聚合响应（note 文案 Agent 面中文）；T2 评审补强：旧格式指针跨 owner 404 测试（stash 回退实测 RED 铁证）+ 超管读他人行 404（原文直读面从严，与 stats 聚合口径不同面）。**冻结面零漂移**：dream 集成测试 112 条零改动全绿 = 原语挪位零行为漂移铁证；既有 REST 端点 / `/api/l0` / stats 五键 / UI 不动（api.rs 纯 additive 路由 + handler）；MCP 四件套签名/参数/wire 逐字节不动（mem_get 仅 additive 单键 + 第五件新增，spec §A4-3 授权）；config.example.toml 零新键；新增 `scripts/accept-m31.sh`（REST 双语义两代指针 + MCP 冒烟 + 多用户 owner 门全链端到端，sqlite 单后端无 LLM stub）进门冻结名单。**递延项**：direct 面跨租户对称性（`/mcp` 直挂 DirectBackend 无逐请求身份，mem_source 行级门锚点 = scope 反解 owner 而非请求者——多用户部署跨租户回溯 T0 与 mem_get/search 的 trusted-operator 既有水位同界，未降低；后续里程碑身份进 MCP 会话或限 default scope）；`default_user` 配置传播（非 `"default"` 值部署下 dream 产物指针经 MCP 反解恒优雅 missing——修复需跨 crate 配置管线）；`/mcp` 直挂 `default_scope="personal:default"` 硬编码与 default_user 的同类错位（M31 顺带发现，非本里程碑引入）；mem_source 单指针硬失败炸整聚合（Err 短路——若需 per-pointer error entry 递延）。实施四 task（core 挪基 / REST 端点 / MCP 五件套 / 收口），逐 task commit：`df9709d`（T1 tpointer 基建）/ `e148449`（T2 REST 双语义端点）+ `b5269a8`（T2 评审修复回合：指针路径行级 owner 守卫 Major-1）/ `127e35f`（T3 MCP mem_source + sources_readable）/ `c33aeda`（T4 accept-m31 + 文档 + spec §12.27 + 全量验证）。

### 12.28 M32 修订：组织批——项目子 scope 产侧打标 + 团队画像（2026-11-22，用户批准 spec `2026-11-21-memory-tier-alignment-and-autoapproval` §A1/§A2〔C3 组织批——A3 降级实验项仅两个零风险面：A3-1 提示层约定 + A3-2 扫参挂账〕；细节 SDD 台账 `lingtai/.superpowers/sdd/2026-11-22-lingtai-m32-organization/progress.md`）

**政策**（spec §A1 + §A2）：记忆组织维度加**项目**与**团队**两轴。①**A1-1 子 scope 约定**：`team:<组>:<项目>` / `personal:<owner>:<项目>` 三段（`validate` split_once 天然放行，零机制改动），检索面用 M11 尾星前缀递归按段过滤子树（`scope=personal:alice:lingtai` 精确 / `scope=personal:alice*` 子树）；②**A1-2 产侧打标**：encode prompt 增可选 `project` 字段（从 transcript 判断当前项目名，slug 形态短标识符，判断不出省略不虚构）——合法（trim 非空/不含冒号/≤64 chars，非法按空防呆不报错；`Option<String>` 化 null 容忍）时落三段子 scope，无/非法 → 两段 base 零漂移；判重命中面同步扩为 base 精确 ∪ `base:` 前缀子树（同 owner 子树；`owner_of_scope_str` 三段兼容取**首段** owner——修掉取整段退化 bug〔audit 哈希门控会查错 owner 全体退化 skip，R-M32-2〕，反解同源消费点全修：dream audit/profile/link、mcp mem_source、serve `role_for`、core `ScopeView::is_visible`、sqlite/pg SQL 可见性谓词〔substr 等值 + 冒号后继，`personal:bob2` 不误命中〕）；upgrade 侧**继承**簇成员（episodic 原件）scope 第三段（spec 字面「upgrade prompt 判 project」不可执行——其输入是记忆簇非 transcript 上下文，R-M32-3）——任一成员带 project → 提议落同 project 子 scope，多成员不一致取字典序最小（确定性），全无 → 多数 scope 两段零漂移；③**A1-3 消费侧**：gen agents-md 的 semantic 清单按 scope 第三段分组渲染 `## 项目：<project>` 小节（字典序、同 project 归并；无段条目留规则节原位；全无 project 段输出逐字节不变；project 段进标题行前归一换行防 markdown 注入）；④**A2 团队画像**：profile owners 集 ∪ **team scope 持有者**（`team:` 前缀库取前两段 `team:<name>`，子 scope 任意深度归首段 team，R-M32-7）；team 轮聚合 `team:<name>` 主库 ∪ `team:<name>:*` 子树的 user/feedback 型 active 记忆（排除 `lt:profile:` 派生物；尾星前缀下推 SQL + 内存「精确 ∪ 冒号后继」收紧——star 前缀会误中 `team:engx` 同名前缀异 team；**隐私边界**：不含成员 personal 库，R-M32-5）→ LLM 归纳 → `lt:profile:team:<name>` 单键 upsert 落 team 主 scope 库（active user 型，M30 自动批准 + `memories.approved` pipeline=profile）；水位键 `pf:o:team:<name>` 专属命名空间（personal owner 逆映射恒无冒号天然不撞；default 旧键迁移不适用 team）；`dream.profile` 事件 payload `owner` 键记 `team:<name>`（additive 两形态，R-M32-6）；⑤**A3 处置（降级实验项）**：A3-1 提示层约定进 `CLAUDE-memory.md` 模板 + README（会话启动先 `mem_search type=user`〔画像〕+ `type=semantic`〔知识块〕，需要过程细节再全类型检索——纯消费方约定不改服务端）；A3-2「type 路由 A/B」挂 eval 扫参待办（README 调优指南一行）——无 eval 证据不动检索行为（M12 教训）。**裁定摘引**：R-M32-1 子 scope 路线（非 tags——MemFilter 无 tags 过滤而尾星前缀递归现成，检索面零新机制）；R-M32-2 `owner_of_scope_str` 三段取首段；R-M32-3 upgrade 继承（prompt 判不可执行的具体化）；R-M32-4 A1-1 纯约定文档化（validate 天然放行）；R-M32-5 team 画像输入边界（不含 personal 库、不含隐性行为信号〔R-M30-7 沿〕）；R-M32-6 落库/事件/水位三键形态；R-M32-7 team owner = scope 前两段（子 scope 折叠）；R-M32-8 A3 两个零风险面处置。**T1 评审 I-1 裁定（ACL 精确口径）**：**ACL 行不继承子树**——bob 持 `personal:alice` base 行（reader）时 `personal:alice:lingtai` 子树行仍不可见（scope_acl 精确等值命中，fail-closed）；自动继承 = 分享 personal:alice 隐式扩散到未来所有 project 子树（授权面静默扩大更危险）；分享子树是显式动作 `set_acl(personal:xxx:proj)`——T4 在 core dual_tests 补双后端锁定断言。**冻结面零漂移**：无 project 产出的 encode、无 team 记忆的 profile owners 集行为逐字节不变（既有 dream 集成测试零改动全绿）；MCP wire / stats 五键 / REST 端点 / accept m1..m31 冻结面不动（受影响断言随裁定逐条更新：serve acl_matrix 的 `personal:alice:deep` 滤除断言按三段判主新语义更新）；config.example.toml 零新键；新增 `scripts/accept-m32.sh`（encode 打标端到端〔wiremock 产 project → 子 scope 白盒直查 + 尾星检索三面〕+ 团队画像端到端〔team:eng 素材 → 画像 active + 事件 owner=team:eng〕+ gen 分组冒烟，sqlite 单后端）进门冻结名单。**递延项**：`valid_project` 字符集宽松（只拒冒号/空白/超长——大小写/unicode slug 不归一，别名更名递延）；跨 scope 无 merge（pre-existing 放大面记档，gen 消费侧按各条目自身 scope 归并不受影响）；`team:` 前缀病态 owner（transcript owner 叫 `team:eng` 的用户名含冒号输入会被当 team 轮——username 白名单禁冒号，DB 直写/上游缺陷防御递延）；team 画像 LLM 输入的隐性行为信号（保守不包含，R-M30-7 沿）；profile 聚合对三段 user/feedback 的按需扩段（encode 只产 episodic，当前无三段 user/feedback 行）。实施四 task（encode 打标 / upgrade 继承 + gen 分组 / 团队画像 / 收口），逐 task commit：`f50d8f8`（T1 encode 项目打标 + owner 反解三段兼容 + SQL 可见性谓词子树扩展）/ `0df2dcc`（T2 upgrade 继承 + gen 分组 + T1 评审三项顺手修）/ `7bcdb99`（T3 团队画像全链）/ `073c421`（T4 accept-m32 + 文档 + spec §12.28 + T2/T3 顺手修〔profile 断言文案 T3-L1 / upgrade 畸形 4+ 段截断注释 T2-Minor / ACL 精确口径锁定断言 I-1〕+ 全量验证；T4 评审后追加尾星断言三行逐一包含强化）。

### 12.29 M33：temporal QA 增强实验——低成本补法判负（2026-11-22；立项 = 图 2.0 隐患分析净建议序第二项；细节 SDD 台账 `lingtai/.superpowers/sdd/2026-11-22-lingtai-m33-temporal-qa/progress.md`）

**基建**（948aa2e + 03dc442）：eval `--qa-context-date` 旗标（QA 生成上下文每条检索命中前缀 `[YYYY-MM-DD]`——取命中 `modified_at` 日期面，形状不符不猜日期；缺省关零漂移）；`qa_judge` 报告键 additive `by_subset` 分桶（R-M33-5：随 `--qa-judge` 恒出——报告面分层与日期前缀解耦，实验对照需要「无前缀+有分层」组合；无 subset 查询不进桶，`SUBSET_DEFAULT="all"` 哨兵跳过）。

**四臂实验**（同库 `/tmp/locomo-qa-pre` cp -r 副本、同 seed 42、reranker cohere 恒在）：base 52.58%/cat2 24.38%；ctx（日期前缀）52.81%/24.03%；rr（`rerank_context="meta"`）52.81%/23.32%；both 52.74%/24.03%——**全量 ±0.2 点噪声带（信号阈值 2 点的 1/10）、cat2 三变体全部不升反微降**：temporal 低成本补法（生成侧时间锚点/检索侧精排时间上下文）在 QA 面判负。

**机制根因**：库内 5882 条记忆 `modified_at` 全为播种日（同天）——日期前缀是常数零信息量；cat2（LOCOMO temporal 类，n=283）全类最低 24%（cat4 72%）是结构性短板。**判据面沉淀**（图 2.0 重议 +1）：低成本路径（排序/上下文级）已排除，temporal 修复需事件时间进记忆体——Zep 双时间轴（valid_at/invalid_at）/Graphiti 时序失效领域，或转换器侧事件时间提取；语义语料有真实时间分布时实验需重跑（modified_at 系回写时刻非事件时刻，R-M33-T1 caveat）。

**裁定**：R-M33-1 旗标非配置键（eval CLI 旗标避免 serve 零生效键）；R-M33-2 cat2=temporal 口径（LOCOMO 论文分类）；R-M33-3 信号阈值 >2 点（A 组噪声 ~0.7% 经验锚）；R-M33-4 M29 基线系无时间上下文链（对照面成立）；R-M33-5 by_subset 恒出解耦（实验中暴露的 T1 设计缺陷修正）。递延：`"all"` 哨兵显式碰撞不可区分；`hit_date` 只验形状不验历法（系统自产几乎不可触发）；测① 语料含 `[` 会假失败。

实施两 task 两 commit + 文档：`948aa2e`（T1 旗标+分层）/ `03dc442`（T1 fix 解耦）/ 本文档 commit（T2 读数落档——四臂数据 /tmp/locomo-t-{base,ctx,rr,both}.json）。

### 12.30 M34 修订：mem_source 扩 lt:e: 簇指针——分层下钻链贯通 + sources_readable 两类指针（2026-11-22，用户验收发现 spec `2026-11-21-memory-tier-alignment-and-autoapproval` §A4-2 实施遗漏〔字面只写 lt:t:，「取关联下层」的 T2→T1 中间层断链——非 spec 变更〕；细节 SDD 台账 `lingtai/.superpowers/sdd/2026-11-22-lingtai-m34-lte-pointer/progress.md`）

**政策**：mem_source 聚合响应 sources 数组混排两类条目（M34 前仅 lt:t:）——`kind="transcript"`（lt:t: 回溯，M31 现状 + additive kind 键）与 `kind="memory"`（lt:e: 簇指针关联记忆概要，新）：`{kind, pointer, id, type, title?, status, excerpt}`——status 为原件**行状态**（pending/active/conflict/archived；archived 亦可下钻——M30 升格同轮归档的原件仍可溯源）或 missing（无行 + note，沿 missing≠404 口径），excerpt = body 前 200 chars（UTF-8 边界）；**不递归**（Agent 对条目 id 显式 mem_get 全文 / mem_source 再下钻 T0——防响应爆炸）。两形态同 schema：rest 复用既有 `GET /api/memories/{id}`（serve 按面 get 无 status 滤——archived 本就可达，前置核实现场零放行改动；404 → missing 条目；空 id 残形跳过不进聚合——dream reconcile 同款跳过口径），direct 进程内 `get_memory` 同径（scope 无关——记忆行无 owner 分区，与 lt:t: 的 owner 门不同构）。`mem_get` 的 `sources_readable` 扩两类指针（R-M34-5）：`lt:t:`/`lt:e:` 任一在场 → true——语义 = 存在可下钻指针（仅含簇指针的升格 semantic 不再漏报）；additive 布尔单键，false → true 翻转仅发生在此前漏报的 lt:e:-only 场景。提示层模板（CLAUDE-memory.md 检索序条，沿 §A3-1 纯消费方约定先例）补一行：需要过程细节/出处时 mem_source 顺指针下钻——semantic 的 lt:e: 条目到情景原件（可再下钻），episodic 的 lt:t: 条目到 transcript 原文。

**裁定摘引**：R-M34-1 缺口定性（§A4-2 字面只写 lt:t:，「取关联下层」的 T2→T1 中间层漏做——用户验收发现非 spec 变更）；R-M34-2 archived 可达（lt:e: 溯源语义不受检索可见性限——按 id get 放行 archived；检索可见性由索引/列表路径 status 过滤承担，与按 id get 溯源通道本就分离，无行级放行改动）；R-M34-3 不递归（条目返回概要，Agent 显式下钻）；R-M34-4 kind 字段 additive（现状 lt:t: 条目加 kind 是 additive 变更——零漂移断言按 additive 后新 schema 键集精确钉死）；R-M34-5 sources_readable 两类指针（存在可下钻指针即 true——T1 终审递延项「仅 lt:e: 报 false 漏报」的收口）。

**递延**：rest 形态 lt:e: 越权硬 Err 口径（跨 scope 在场行 403——sanctioned 升格流簇成员同 scope〔M22 same-scope 聚类门 + M32 proposal_scope 继承〕，403 仅手造跨 scope 指针可触发；沿 rest.rs 模块约定非 2xx → Err 整聚合失败，显式呈错优于静默折叠——与 serve「越权 ≠ 不存在」403/404 二分 doctrine 一致，不折叠为 missing；direct 形态无 scope 门 = direct 面 mem_get 可读任意 id 的既有 trusted-operator 口径）；lt:e: 解析走 get 刷 last_accessed_at 语义（下钻即访问，recency 信号如实——与 mem_get/M31 source() 取持有记忆行同款）。

**实施**：两 task，commit `bb89cfd`（T1 mem_source 扩 lt:e: 两形态——SourceEntry 两形态单结构 + 10 测）/ `5803472`（T2 sources_readable 两类指针〔has_drilldown_pointer 改名〕+ 空 id 残形注释修正与两测钉死 + CLAUDE-memory.md/README 文档 + 全量验证：34 suites / 887 passed / 0 failed〔双 DSN 15432/15433 + AGE + Neo4j〕、clippy -D warnings 清零、fmt 干净、accept m1..m32 全过〔m1/m2/m3/m5/m7/m8/m9/m30/m31/m32 十脚本，m3 PG 段启用〕）。

### 12.31 M35 修订：真实语料基准 + 时间语义贯通——M33 temporal 判负推翻（2026-11-22，用户裁定「当前评测语料失真〔时间固定/语义窄〕，结论可能错误，需真实凭证数据」+ 语料源「两者都要」〔lingtai 自举先行、ERP 后接〕；细节 SDD 台账 `lingtai/.superpowers/sdd/2026-11-22-lingtai-m35-devpipeline-benchmark/progress.md`）

**政策**：四件套——①**采集器** `convert_devlog`（Claude Code jsonl → 脱敏正则组 → 30min 窗/20 条切段 → transcripts dataset，`at` 从 jsonl timestamp 透传）；②**自举管线** `devlog-bootstrap.sh`（真 serve + 真 LLM 全链跑真：Qwen3.6-35B-A3B encode〔16384 max_tokens + `{project,data}` 包裹容错 + prompt 澄清三修后 parse-fail 4%〕/ upgrade / merge / audit / profile；两门收敛判据〔dream.encode 事件 transcripts_scanned 累计 ≥ base+N 主门 + memories 总量 4 轮稳态次门〕）；③**时间贯通修正**（R-M35-1）：`--qa-context-date` 与 `[search] rerank_context="meta"` 的日期源 = 记忆 sources 首个 `lt:t:` 指针回溯的 transcript `at` **事件时间**（M31 REST 端点，(owner,指针) 跨查询缓存；无指针/owner 反解失败/回溯 missing → 无前缀不猜 + stderr 计数行不静默）；`modified_at` 字段本身不动（行回写语义）；④**QA 生成器** `generate_devqa`（双源：seed 台账事实 40 条 + LLM 派生扫库 199 条；subset 标注 fact/temporal/cross-topic；M 记号在场校验防 answer 无根）。

**语料构成**：lingtai 自举 8 会话 348MB → 347 段（时间保真 2026-11-15~22 真实分布，秒面对齐全数核对）→ 四层流水线全链产出：库 1342 行 = episodic 1322（1227 active + 95 archived）/ semantic 11 / user 7 + feedback 2（个人/团队画像另存非 memories 行）——**纯 AI 流水线真实产物库**，非 shortcut 播种。评测库 + 239 queries（fact 134 / temporal 65 / cross-topic 40）。

**四臂读数（真实事件时间口径，judge=Qwen3.6-35B-A3B-4bit 同模型自评，n=238；dream 调度真关——`schedule_secs = 0`，四臂终点库数 1342 不变实证静止；首跑版本因 0 被 `.max(1)` 钳成 1 秒 tick 致库漂移作废，终审 F-1 修复后重跑）**：

| 臂 | r@5 | r@20 | MRR | QA 总分 | temporal(n=65) | fact(n=133) | cross(n=40) |
|---|---|---|---|---|---|---|---|
| base | .8662 | .9352 | .8223 | 71.8% | 69.2% | 78.2% | 55.0% |
| ctx（QA 日期前缀） | .8662 | .9352 | .8223 | 73.1% | 72.3% | 76.7% | 62.5% |
| rr（精排时间上下文） | .9118 | .9352 | .9139 | 75.2% | 75.4% | 76.7% | 70.0% |
| both | .9118 | .9352 | .9139 | **75.2%** | **73.8%** | 75.9% | **75.0%** |

**M33 判负推翻**：temporal 分项三变体全正增量（ctx +3.1 / rr +6.2 / both +4.6 点，全超 R-M33-3 的 2 点信号阈值）——M33 的机制解释「日期前缀是常数零信息量（`modified_at` 全为播种日）」被证实为**语料失真所致**，非补法本身无效；修正后的机制：真实事件时间分布（11-15~22）下日期前缀/精排时间上下文携带真信息。cross-topic 受益最大（both +20 点——时间锚区分不同期同主题事件，开发语料同主题反复出现的结构特性）；事件时间回溯覆盖率 98%+（ctx 18/both 19 命中无日期，stderr 计数在案）；reranker 检索杠杆在高基线复现（MRR 0.822→0.914，+11.2%——vs LOCOMO +49.8%，高基线增益收窄合理）。**读数脚注**：temporal 65 为宽口径（严格时间表述仅 ~5 条——蒸馏记忆正文几乎不带显式时间表述，时间面在指针与 created_at；余为里程碑序/先后语义——语料时间轴本就是里程碑形，T3 裁定「量小不拆桶」）；ctx 全量 QA 增量 +1.3 点低于阈值但 temporal 分项 +3.1 超阈值（判据面以分项为准——M33 判据面同构）；漂移版首跑（库动中）增量幅度普遍更大（temporal +4.6~+9.2），静止版如实收窄，两者方向一致；同源自举语料 + 同模型 judge 的亲和局限（生成与判分共享语料空间，跨语料泛化未证——ERP 第二源接入后复核）。

**type 分层 gold 面（A3-2 载体首测事实）**：gold 379 次引用（cross 80 / fact 220 / temporal 79）/ 294 唯一 id **全部落在 episodic+active 记忆**（semantic/user/feedback 零 gold，无缺失 id）——QA 生成器产 gold 面偏 episodic，type 路由机制（A3-2）的 gold 分层读数在本语料无信号面，载体局限如实记录；检索命中面 type 分布与路由机制实现立下里程碑（M35 spec 递延池）。

**裁定摘引**：R-M35-1 时间源事件时间化（modified_at 不动——行回写语义，事件时间只在 T0 `at`）；R-M35-2 脱敏铁则（正则组 + QA 复扫全量零命中）；R-M35-3 dream 跑真（非 shortcut 播种——用户要的是 AI 流水线产物过完整生产线）；R-M35-4 语料源两步走（lingtai 自举搭协议，ERP 同格式转换器后接）；R-M35-5 type 分层基线（路由未实现则出 gold 面事实）。现场裁定：temporal 扩池（严格池 8 候选只 kept 5，缺口由顺序语义池补——「哪个里程碑/先后」即本语料的时间语义）；ENCODE_MAX_TOKENS 4096→16384（finish=length 截断铁证）；parse_items 容错 `{project,data}` 包裹（真实模型形态漂移，wiremock 盲区记录）；v4 库 10% parse-fail caveat 不打断（90% 覆盖对评测有效）。

**递延**：ERP 第二语料源接入（协议同款转换器）；type 路由机制实现（A3-2——gold 面单一化是下一载体问题）；eval 逐查询打分明细报告键（additive 候选——本次严格/顺序分数拆分因此只能记构成数字）；观测增强（dream encode warn 带输出体前 200 chars）；容错键名扩展；纯 AI 流水线 T3 入口依赖人工批准（与 encode 不产 user 型同族）；图 2.0 重议判据面（+1：QA 面时间信号已证，图结构面待议）。

**实施**：四 task 四 commit：`ff3c4d8`（T1 时间贯通修正 A/B 两面 + 8 测）/ `8835f25`+`cd5bc53`（T2 采集器 + bootstrap + fix round）/ `efa425f`+`516dc26`（T3 devqa 生成器 + M 记号在场校验 fix）/ 本文档 commit（T4 四臂评测矩阵 + 读数落档——评测产物 /tmp/devqa.json + /tmp/devt-{base,ctx,rr,both}.json + 库 /tmp/lingtai-devlog-v4）。

### 12.32 M36 修订：type 路由 A3 终局证据实验——四层 spec §A3/§C4 销账（2026-11-23，用户裁定递延池「type 路由机制」立项；细节 SDD 台账 `lingtai/.superpowers/sdd/2026-11-23-lingtai-m36-type-routing-ab/progress.md`）

**政策**：三面实验——①serve `[search.type_weights]`（五 type 正浮点权重子表，`deny_unknown_fields` + 拒 ≤0/NaN/inf；缺省无键 = identity 零漂移；挂混合排序加权段作第三因子 `final = fused × (1+b+cw) × w_type`，rerank 前——R-M36-1 核实现场；explain_parts 不含 type 因子记已知限制）；②eval `--qa-bootstrap-context` 旗标（A3-1 消费层模拟：user+semantic 双路 top-3 去重前置主路 top-5，只动 QA 生成上下文不动检索打分）；③generate_devqa 扩 profile（user+feedback 源）/ knowledge（semantic 源）subset——修 M35 gold 全 episodic 载体局限，gold 天然限高层 type。

**读数（dev 库 1342 + devqa2 265 queries 四臂同库同 seed，judge=Qwen3.6-35B-A3B-4bit，dream 真关静止门过）**：

| 臂 | MRR | QA 总 | profile(15) | knowledge(11) | temporal(64) | fact(133) | cross(40) |
|---|---|---|---|---|---|---|---|
| base | .813 | 76.0% | 80.0% | 90.9% | 87.5% | 78.2% | 45.0% |
| tws（×1.5） | .751 | 76.4% | **100%** | 90.9% | 89.1% | 78.2% | 37.5% |
| twl（×3.0） | .703 | 76.4% | **100%** | 90.9% | 87.5% | 77.4% | 42.5% |
| ly（消费分层） | .817 | 66.2% | 93.3% | **100%** | 75.0% | 69.9% | 20.0% |

**终局裁定（R-M36-7）**：①温和加权 ×1.5 唯一净收益形态（画像 +20 / fact ±0 / cross -7.5 小样本）——可选配置不进生产缺省；②强档 ×3.0 无边际收益判负；③A3-1 消费分层判负（总分 -9.8：高层前置挤占主路证据位，事实面大伤）——提示层建议不落地；④knowledge 面加权无信号（semantic 仅 11 条载体规模局限）。脚注：高层 subset 小样本方差；R-M36-2 任务面差异（QA 判负 ≠ 冷启动场景无价值）；首轮矩阵跑于旧 release 二进制作废重跑（rebuild + 旗标验证教训记档）。

**裁定摘引**：R-M36-1 权重挂点加权段（rerank 前——精排语义相关性不被 type 扭曲）；R-M36-5 终局裁定逻辑（预设三分支，实读数落在「高层面有信号但代价面分散」——裁定按读数细化如上）；R-M36-3 源尽即止（profile 15/knowledge 11）；R-M36-6 评测协议打包（静止门 1342 四臂全过）。

**实施**：三 task 三 commit：`71ed5a4`+`7e4fa90`（T1 type_weights + fix round）/ `a294e1e`+`4e0c1e7`（T2 bootstrap 旗标 + fix round）/ `4b79e38`（T3 profile/knowledge subset）；T4 评测+落档本文档 commit。评测产物 /tmp/devt4-*.json + /tmp/devqa2.json。

### 12.33 M37 修订：收尾批三件——降级路 type 因子 / eval per_query / encode warn 输出体（2026-11-23，用户裁定递延池三项推进；细节 SDD 台账 `lingtai/.superpowers/sdd/2026-11-23-lingtai-m37-closing-batch/progress.md`）

**政策**：①纯 BM25 降级路挂 type 因子（M36 终审 L-1 兑现）——`reweight_hits` 早退门扩 `all_disabled() && tw.is_identity()`（与 hybrid 段 De Morgan 互补）、主分支补 `× tw.of(&m.type_)`（by_id 缺项按 1）、Err 分支保持降级（注释记）；恒等式 `final = bm25 × (1+b+cw) × w_type` 两路同构。②eval `qa_judge.per_query` 逐查询报告键（M35「严格/顺序拆分只能记构成数字」根因修复）——`{idx, subset, score}` 数组随 `--qa-judge` 恒出（by_subset 先例）；skip 不进、parse_fail 按 0 记、`len == n` 结构性不变量（push 与 qa_n 同基本块）。③dream encode parse-fail warn 追加 `raw_head`（输出体前 200 chars，复用主链 `truncate_chars` UTF-8 边界安全）——为 R-M37-1 容错键名扩展收集实证样本。

**裁定**：R-M37-1 容错键名扩展继续递延（无实证样本——T3 落观测面收集，有样本再定键名）；R-M37-2 warn 输出体脱敏面（输入已过 redact 缺省 true；redact=false 部署属部署方裁定）。

**实施**：三 commit：`c3aed34`（T1 降级路因子，core 338/0）/ `6bd1d2d`（T2 per_query，cli 145/0）/ `5b21de7`（T3 warn 输出体，dream 179/0）；全量 922/0（34 suites，+8 测）；终审 APPROVE_WITH_RULINGS 零修复轮（4 Info 记档：per_query 体积面 LOCOMO ~8k 行有界 / 降级态基准连续性边界 M37 起 / raw_head 跨行归一属日志解析方 / 递延记档四处完整）。

### 12.34 M38 修订：per_query 收窄 + encode parse-fail 单次重试（2026-11-23，用户裁定推进两项递延；细节 SDD 台账 `lingtai/.superpowers/sdd/2026-11-23-lingtai-m38-perquery-narrow/progress.md`）

**政策**：①eval `qa_judge.per_query` 改 opt-in（`--qa-per-query` 旗标；`Option<Vec>` + skip_serializing_if 门；`--qa-per-query` 无 `--qa-judge` 顶层 bail 零副作用）——R-M37-3「恒出」裁定经用户授权反转（键落地未满一天零外部消费者，M37 终审 Info-1 体积面 LOCOMO ~8k 行收窄）。②dream encode parse-fail 单次重试——**R-M38-4 裁定反转的证据链**：v5 采集 6 条样本全为 `[` 单字符极早停（非键名变体）+ 同输入重放 3/3 成功（finish=stop 合法数组）→ 概率性 temperature 长尾，容错键名扩展判负（无样本支撑），重试是对症修法；重试同输入零状态泄漏（ChatClient 无状态），成功走原入库路（会话哈希水位照推），终局败 skip 推水位（现状）；`EncodeReport`/事件 payload additive `parse_retried`；llm_error（complete Err）不重试（不推水位语义保持）；两分类自洽（错误属性非尝试序号——重试中 5xx → llm_error 与首次对称）。

**实施**：两 commit：`19a1591`（T1 旗标，cli 147/0）/ `20feb26`（T2 重试，dream 183/0）；终审 APPROVE_WITH_RULINGS（0H/0M/1L 台账销项——样本 6 条即立项系重放证据已足、结论不翻）。

### 12.35 M39 修订：encode 扩型——纯 AI 流水线 T3 入口贯通（2026-11-23，用户批准推进递延池 #6；细节 SDD 台账 `lingtai/.superpowers/sdd/2026-11-23-lingtai-m39-encode-types/progress.md`）

**政策**：encode 直产 user/feedback 型（M35 活发现「画像靠人工批准续命」的正解环——mem_add 自动批准被 M30 有意排除外部输入面、profile 含 pending 绕审批语义，两环不动）。ENCODE_SYSTEM_PROMPT 增补 type 三值指引段（既有措辞零改动）；`RawItem.type` 白名单映射（`item_type` 纯函数：user/feedback 放行，**semantic/procedural 不开放**——升格/流程归纳是 upgrade/人工面治理语义；非法/缺失保守 episodic 缺省零漂移）；status 沿 M30 §B1 Active；upgrade（只扫 active episodic）/merge（type+scope 分组）/decay（user/feedback 排除）三管道无扰核实。

**闭环实证（T2 真跑）**：合成偏好段 capture → dream encode 产 **3 条 user 型**（active、`lt:t:` 指针——纯 AI 通路首批带指针 user 型）→ profile 管道自动聚合出画像件（`lt:profile:default`，准确归纳）——无人值守全链闭环；`memories.approved` 229 = 225+3+1 对账分毫不差（终审独立核验）。**读数边界（终审 L1 精确化）**：40 段真语料 0 user 产出非锚定失效——扫描仅 w039 有 1 条真实用户指令（「记一下不要用 default」），encode 未漏提炼但按指引保守路由 episodic（偏好/约束边界案例）；合成段 ×3 直打 types 全正确（锚定偏向解除——prompt 格式行示例不阻碍）。

**裁定摘引**：R-M39-1 方案选型（三环断流正解环）；R-M39-2 白名单三值（semantic/procedural 绕治理不开放）；R-M39-4 批准通道沿 M30。递延：type 分布遥测（自报 semantic/procedural 静默降级 episodic 无观测面——真跑分布检查可代，触发式后续）；prompt 偏好/约束边界路由精度（边界案例出现频度先观察）。

**实施**：`278c09d`（T1 扩型 + 5 测，dream 188/0）+ T2 控制器真跑（无代码）；全量 933/0（34 suites）；终审 APPROVE_WITH_RULINGS（0H/0M/4L/2I，收口两裁定已执行）。

### 12.36 M40 修订：观测微批——explain type_w 两路 + sched parse_retried 日志（2026-11-23，用户批准推进递延池 #1+#2；细节 SDD 台账 `lingtai/.superpowers/sdd/2026-11-23-lingtai-m40-observability-batch/progress.md`）

**政策**：①`HitExplain.type_w: Option<f32>`（serde additive，identity/未启用 → 键不出现）——hybrid/降级两路 attach 与分数乘同源同值；**语义裁定**：`Some(x) ⇔ 分数确实乘了 x`（行缺项乘 1 → `Some(1.0)` 算术诚实编码；Err 分支未乘 → None）——None 方案会把行缺项与因子未启用折叠、丢失漂移信号。恒等式 doc 四处统一 `final = rrf × (1+b+cw) × type_w`。②dream_sched encode 轮 info 日志补 `parse_retried`。

**实施**：`5856267`（微批 + 4 测）+ `ed7a6ad`（终审小修——serve:1242 第 4 处旧注释收口 + 块内 identity 回归锁〔serve 生产缺省 wire 形态：恒注入权重 → 块内 identity → 键不出现——对称比对检不出同变，单独相位直测〕）；全量 937/0（34 suites）；终审 PASS（2L 记档/1L 升格选修已修）。递延：L-2 姊妹行锚点不修（收紧方案引入跨测试耦合反而更差）。

### 12.37 M41 修订：MCP 面 robustness 三件——毒指针隔离 / default_user 传播 / direct 身份（2026-11-23，用户批准推进递延池 #7；细节 SDD 台账 `lingtai/.superpowers/sdd/2026-11-23-lingtai-m41-mcp-robustness/progress.md`）

**政策**：①**mem_source per-pointer 错误隔离**（M31 递延 M-2 兑现）——三分口径（R-M41-1）：403 越权及其余非 5xx 非 2xx → Fatal 整 Err（M34 doctrine 不吞；401 最窄分叉 upheld）；404 → 既有 missing entry；仅基础设施失败（传输错/5xx/解码漂移/direct 底账读错）→ `kind="error"` entry（`{kind, pointer, error}` 平铺三键，M34 kind=memory additive 先例）聚合整体 200；error 消息 `{e:#}` 全 anyhow 链（fix round Med-1——根因不丢）；目标记忆行本体获取仍整 Err（边界锁）。②**default_user 配置传播**（M31「default_scope 硬编码」）——`DEFAULT_SCOPE` 常量退役（全仓零引用），三处生产点接线：serve `/mcp` 直连 `dream_default_scope(&cfg)`、REST 回填经 `st.mcp.default_scope` 静态注入自动继承（api.rs 零改）、local 网关两面新 `[client] default_user` 键（缺省 "default"，生效键+README 文档化——local 只持 ClientSettings 读不到 serve TOML 的必要桥接）。③**direct 面身份**（M31「跨租户对称性」）——`DirectBackend.owner` 字段（缺省 "default" 零漂移；55 构造点机器实证补齐），serve `/mcp` 直连接 `dream_owner(&cfg)` 与 ② 同键同源（owner=accept ⟺ scope=personal:accept）；actor 位恒 "agent" 不动（与 owner 正交）；**现场修正记档**：local 网关两面均 RestBackend 无 direct 面，客户端声明 owner 违 R-M18-1——接线唯一落 serve。

**M31 递延销账**：三件全销；M-3 note 文案跨形态不对称按原裁定（有意不泄漏合并知悉）不销。

**实施**：四 commit：`73b490f`（T1 隔离+8 测）/ `4ae75af`（T1 fix 根因链+1 测）/ `504d8ac`（T2 传播+5 测）/ `adfb1bc`（T3 身份+3 测）+ `14f17da`（终审 F-1 两 example 限定词）；全量 954/0（34 suites，基线 937→954）+ clippy/fmt 清零。递延：run() 接线行为级锚（T2/T3/终审三处同名缺口——删 run() 一行无测试红，helper 单测+手工复刻用例是现行防线）；DirectBackend 构造函数减面（56 点手填的长期维护）；[client] default_user env 覆盖。

### 12.38 M42 修订：小件池四件——run() 锚 / 构造减面 / archived 钉死 / 验证固化（2026-11-23，用户裁定「小件池做了」；细节 SDD 台账 `lingtai/.superpowers/sdd/2026-11-23-lingtai-m42-smallpool/progress.md`）

**政策**：①**run() 接线行为级锚**（M41 F-2 兑现）——真调生产 `serve::run(cfg)` 集成测（accept 锚 + default 现状锁双形态），双 mutation 红验（owner 行/default_scope 行退化各红一处）；三 helper 参数化留 T3 复用。②**DirectBackend 构造减面**（M41 F-3）——`new(lt, scope, owner)` 三参 + `with_defaults(lt)` 缺省便利，**53 点**转换（M41 census 31 少计 cli/serve 测试面）；字段私有化（编译器禁字面量=结构性减面——全仓零外部读者双证）。③**archived 三层分离语义钉死**（M34 Minor-1 兑现，R-M42-4 极性追认）：检索面不可见 × **列表=管理面全量**（R-M2-1 有意设计，消费方显式 `?status=active`）× 按 id get 溯源可达——三突变独立复现全红点吻合。④**验证固化**——`scripts/test-all.sh` 四段 fail-fast（workspace `--all-targets` 997 口径/example 独立段/clippy/fmt + EXIT 标记 + env 覆盖）+ generate_devqa seed 透传门（冒号/凭据拦 + stderr 计数——R-M42-2 收紧：真 seed 40 恰 1 冒号条，重生成 39→38 预期收紧非回归）；**Med-1 修复**：`-- --show-output` 使 skip-warn 进日志（libtest 默认捕获吞通过用例 stderr——grep 0 恒真于任何容器状态的假阴性安全信号；修后 grep=5 实证）。

**实施**：五 commit：`0997cc9`（T1 锚）/ `cbe9ed3`（T2 减面）/ `776ccbb`（T3 钉死）/ `4420435`（T4 脚本+seed 门）/ `f31524b`（Med-1 show-output）；全仓 `--all-targets` 997/0（34 suites）+ example 39/0；四 task 评审全 PASS（各带台账级 Low/Info）。

### 12.39 M43 修订：on-write 横向对账——矛盾发现写入即查（2026-11-23，薄弱点序②用户批准推进；细节 SDD 台账 `lingtai/.superpowers/sdd/2026-11-23-lingtai-m43-onwrite-audit/progress.md`）

**政策**：既有 audit=纵向（记忆 vs 源 transcript 采样抽查），本修订补**横向**空缺（新记忆 vs 旧记忆矛盾——Mem0 式 ADD/UPDATE 决策面的 lingtai 形态）：encode 每条新记忆入库后挂钩子——同 scope **纯向量 knn 近邻 top-5**（初值 hybrid 检索 + RRF 域门 0.03，T1 fix1 根修换代：body 原文当查询串触发查询 DSL 语法炸 209 次，且矛盾对词面常不重叠 BM25 贡献本为零——knn 复用 link 级 M21 余弦域）→ **余弦智能门 0.35**（与 `[dream.link]` sim_floor 同值同域，门松方向安全=多花 LLM 调用不伤精度，LLM 终裁兜底）→ LLM 裁决五值 verdict：`Consistent/Coexist` 不动作、`SupersedeOld` 旧条 archived（M30 §B1 自动批准通道，事件 `memories.approved` `pipeline=audit_on_write`，reason 落款 `superseded by <新条id>`，软删可回滚）、`NewSuspect` 新条 conflict 进 /review 人工裁决（**不拒新**——capture 事实不被 LLM 单方面否决）、`Unverifiable` 不动作。失败语义沿编码级：单条 LLM 失败计数跳过不阻断 encode 主路（轮日志 `on_write_*` 观测）。

**安全边界**：`audit_on_write=false` 钩子整体短路（encode 行为零漂移——关态事件 payload 仍带四个 `on_write_*: 0` additive 计数键，非逐字节不变）；**缺省 true 是有意行为变更**（授权链：薄弱点对比②矛盾发现吞吐——矛盾治理从采样运气改为写入即查；翻案锚=本节，成本 caveat 见实施段实测读数）。与既有纵向 audit 采样管正交共存（互补不替代）。

**实施**：commit `afd4bf2`（T1 对账管线）+ `532a078`/`ad443bc`（T1 fix：knn 根修 + Active-only filter）+ `9c4f23e`（docs+读数）；端到端真 LLM 实证（T2）：矛盾语料三段（PG16 决策/MySQL 推翻决策/无关段）——B 入库触发对账，A 条 archived 事件 `pipeline=audit_on_write, reason="auto: superseded by 01m848544..."`，无关两条保持 active（负例无过度触发）；**修复后 e2e 复验 errors=0 / superseded 正确触发**（上轮同语料 errors=13/51）。**347 段 devlog 全量自举回归读数**：on_write_checked=770 / superseded=353（26.8% of created 1316）/ flagged=12 / errors=216（209 = body 原文当查询串触发查询 DSL 炸——T1 fix 根修；7 = LLM verdict 索引幻觉被 parse 校验拦）。**成本 caveat 实测回检**：59% 过门率（770/1316）——对账 LLM 调用数超过 encode 本身，立项时「智能门下实际远低」的预测被证伪（门松+语料演进密集双因，真实部署读数待积累）。superseded 抽样人审（6 对随机）：4 清晰合理 + 2 偏激进——约七成真演进三成激进，安全阀（软删可回滚 + 按 id 溯源可达）在位；链式收敛正常。**eval 回归**（对账库重新派生 dataset 258 queries vs 基线 265，同构播种口径；**deviation 记档**：plan 杠「by_subset 无回归」因跨重派生 query 集的噪声结构不可严判，实际判据为「无结构性塌方」，双侧子集读数同受 query 集差异影响——有利面 fact +3.6/profile +6.7 与不利面 -4.1pp 同源，归因声明双向适用）：recall@20 0.9416 vs 0.9452（-0.4pp **深排无损**）、recall@5 0.8359 vs 0.8771（-4.1pp）、mrr 0.7918 vs 0.8127、**qa 端到端 0.7510 vs 0.7605（-1.0pp）**——判据通过；temporal 子集 qa -13.7pp 为对账固有代价面；**knowledge 子集 11→5**（SourceExhausted——对账杀知识源 gold 锚的最具体精度代价数据点）。递延：merge.rs:436 / upgrade.rs:495 同根 body-as-query BM25 路待治；同轮近邻向量滞后竞态（on-write 形态固有，cross_check 嵌入+LLM 往返时延部分缓解）。

### 12.40 M44 修订：MMR 多样性重排——多主题查询的第二主题召回（2026-11-24，薄弱点序③；细节 SDD 台账 `lingtai/.superpowers/sdd/2026-11-24-lingtai-m44-mmr-rerank/progress.md`）

**政策**：立项前测量定性病因——cross-topic 40 条查询 top-5 gold 命中 {1/2 单边 miss: 20, 2/2 双中: 20, 0/2 全 miss: 0}：零全 miss 证明召回无缺，一半单边 miss 定位**单查询向量的多主题表达瓶颈**（「A 与 B 有何不同」的查询向量是折中点，top 窗被近主题垄断）——是选择段无多样性意识，不是检索缺。修法 = hybrid 管线尾段（融合→加权→reranker 可选→**MMR 选择段**→截断）加纯数学多样性选择：`score = λ·cos(q,d) − (1−λ)·max cos(d, 已选)`，候选窗（`min(200, limit×4)`）截取用融合序、窗内打分两项同余弦域，候选向量库内现取**零新嵌入调用**。方案裁定（R-M44-1）：MMR ✅ vs 查询分解 ❌（LLM 成本高一个量级）/ 图扩展二跳 ❌（M21 缓刑前科 + edges 同主题密集药不对症）。

**返工锚（R-M44-6，T2 读数驱动）**：T1 首版 rel 项取「窗内最大分归一的加权融合分」——「融合分 0.016 vs cos 1.0 量纲失衡」的论证对象本不存在（spec 公式两项全 cos 同域 0.7-1.0；失衡只在「融合分当 rel」自设形态成立——brief「λ=1 退化原序」条款间接绑死该选型，起草瑕疵责任在控制器）。异域后果实测：四臂扫描域内 cross 零增益微负（λ=0.9 双中 19 vs 基线 20）+ λ=0.5 all 塌 -6.1pp。返工（b685501）rel 回 cos 后同 λ 标定复位，读数全面转正。

**读数（devqa-m43 258 queries + m43-eval 播种库六臂）**：λ=0.9 vs 0——检索 r@5 +1.7pp（0.8359→0.8525）/ mrr +3.7pp（0.7932→0.8301）/ r@20 −0.9pp（<2pp 判据内）；qa 端到端 overall +3.9pp（0.7471→0.7860）/ **cross +10pp（0.45→0.55，立项靶心）** / fact +4.5pp / temporal·profile 零回退；cross 双中直测（m43-reg 原库）20→25/40。六臂 λ=0/0.5/0.7/0.9/0.95/0.98——0.9-0.98 高原区，峰定 0.9（R-M44-7：r@5 峰 + 双中最优 + mrr 距峰 0.2pp）。**缺省 0.0 opt-in**（R-M44-8：读数全面占优零回退，但 O(N) 向量全表读未优化——`get_all_vectors` 每查询全表读是开 λ 的隐含成本承诺，`vectors_for(ids)` 批口落地后议缺省；M12 纪律对称面）。

**实施**：`d208fc2`（T1 管线+函数）/ `b685501`（T2 读数驱动返工：rel 回同域 cos）/ `2f26a10`（watch flaky 宽容化，M44 期间判别定案）；T1 review PASS（0 High/1 Med/3 Low/4 Info——Med 即标定失联预警，被 T2 读数证实并返工闭环）。递延：`vectors_for(ids)` 批口（生产大库 O(N) 治本）/ HitExplain 无 MMR 字段（reranker 同款限制）/ reranker+MMR 叠加态隐性交互文档句（现评测 reranker 关）。同窗口事件：multi-agent-ingest 11 提交经监督会话合并入 main（42382be），M44 在途文件经 stash/pop 零损伤。

> **M45 终态注（F-3 补记）**：本节 R-M44-8 的「批口落地后议缺省」已由 M45 议毕——终裁 **R-M45-3 维持 0.0 opt-in**（变更策略考量，见 §12.42）；O(N) 顾虑已由 M45 `vectors_for` 批口消除，推荐值 0.9 三面在档。本节递延三项中的前两项（批口/HitExplain 字段）已由 M45 关死，第三项（叠加态文档句）随 §12.42 尾注补齐。

### 12.41 M44 修订（并行线）：项目晋升管道——personal→project→team 两级知识共享链（2026-11-23/24，用户批准 spec `2026-11-23-lingtai-m44-project-promotion`；细节 SDD 台账 `shu-yuanshen/.superpowers/sdd/2026-11-23-lingtai-m44-project-promotion/progress.md`）

**编号注记**：本线与 §12.40（MMR 线）同窗并行、同属 M44 综合批，修订节序顺延不重编；两线 `R-M44-N` 裁定号**各自独立命名空间**——本节所引均为项目晋升 spec 的编号（与 §12.40 的 MMR 裁定无涉）。

**政策**（spec Part A/B/C/D/E）：补「知识该共享而未共享」的结构缺口——A 踩的坑只落 A 的 `personal:a:<proj>`，B 的 Agent 检索不到（业界对照：Claude Code 的 repo CLAUDE.md 提交共享 / Zep group / Mem0 org 均有共享面，且目标 scope 恒显式声明、无 LLM 推断归属）。三空间语义（R-M44-1）：`personal` = 人的空间（T1+T2+T3 私有全层）、`project:<slug>` = 事的空间（**T2 共享半边**——M32 落的是个人半边，本节补齐）、`team:<组>` = 组织空间（T3 团队画像〔M32 A2 已落〕+ 组织级规范）；判别式 = 知识归属主体是人、是事、还是组织。①**L1 晋升**（dream 第八 pass `promote`，排 link 后；无 chat 自 skip）：候选 = active semantic/procedural 三段 personal；资格 = `scope_acl` 的 `project:<slug>` **writer/admin 行**（reader = 观察者不晋；超管旁路不获资格——共享是成员的授权行为，R-M44-2）；判定 = LLM 单条 `{worth_sharing, confidence}` + **置信路由**（≥0.7 直落 active〔M30 自动批准的跨库版 + `memories.approved` pipeline=promote〕/<0.7 落 pending 进 `/review`——与 R-M30-6「confidence 无门」不冲突：那是库内语境，晋升是跨人广播面，M30 spec 开放问题 1 预留的口）；三路防重（`lt:promote:` 指针前缀 / `pv:` 内容寻址否决 memo / 目标库 knn ≥0.6 前置查重）；**原件双活不动**（R-M44-7——不 set_status/update，本人检索继续命中个人库）。②**L2 泛化**：候选 = 两段 `project:<slug>` 精确；目标 = `project_team` 表映射（无映射跳过计 no_team_mapping）；双信号 = **跨项目等价簇**（其它 project 库同近窗余弦 ≥0.6 的记忆作 judge 输入——R-M22-1 显式豁免：其禁的是跨**个人库**聚类防私密外泄，此处源已广播、目标本共享，R-M44-6）+ LLM 直判组织级泛化；floor 0.8 高于 L1（广播面越大错判代价越大，R-M44-4）；产出 sources = 候选 + 簇成员各一 `lt:generalize:` 指针。③**管理面**（R-M44-5）：migration v12 `project_team` 表 + `/api/project-team` 三端点 + `/project-team` 零 JS 页（均仅超管，沿 /api/acl 先例；审计 `project.team.set/delete`）；成员维护复用 `/acl` 页（fused 形态——K8s RoleBinding/Google 共享云盘同构，成员关系只服务同一资源的访问与资格）。④**消费侧**：gen agents-md `--project`（缺省 basename $PWD）追加「项目共享规则/流程」两节（空则逐字节零追加）；mem_source 增 `lt:promote:`/`lt:generalize:` 记忆指针族（M34 lt:e: 语义原样延展：archived 放行、不递归）；`sources_readable` 同步三前缀族；检索零改动（默认宽域一次混合查——M36 实证两步分层判负）。⑤**encode 目录名 fallback**（R-M44-E2 有授权漂移）：LLM 输出无 project 且 transcript 行 project 列（hooks 的 basename $PWD）合法 slug → 落三段子 scope；元素级/顶层包裹/目录名/base 四级缺省链，其余路径逐字节零漂移。⑥**缺省零漂移短路**（R-M44-9，终审 F1 修复）：无任何 project writer ACL 行且映射空 → pass 结构性零资格提前返回（否则缺省部署每轮空事件违反冻结契约#1）。**冻结面**：MCP 五件套签名不动（新指针是 sources 数据面，R-M44-8）；`/api/stats` 五键不含 dream.promote（profile/link 先例）；config.example.toml 零生效键；`dream.promote` 单事件 payload `{owners[], l1{9 键}, l2{9 键}}` 经 events_tail。

**实施**（11 task SDD：DAO/迁移 → L1 → L2 → 配置接线 → REST → UI → MCP 指针 → encode fallback → gen → 文档 → accept-m44；每 task 实现者+审查者双审）：`ad23831`（v12+DAO）/ `750708d`（L1）/ `6b16ad6`（L2）/ `852c3f9`（配置+调度）/ `aa5cc08`（REST）/ `5c1a730`（UI）/ `d26fb49`（MCP 指针）/ `b65af65`（fallback）/ `385affe`（gen）/ `c69603f`（文档）/ `5d837e5`+`ae5bfd8`（accept-m44 + 基线 fmt/clippy 债务清理）/ `386fa4d`（opus 整分支终审修复波 F1-F7）；两轮并入并行线 main（`d2acebd`/`8b1117b`，冲突仅 README〔部署纪律节 + 采集验收清单双保留〕/export.rs 措辞；对方未提交 fmt WIP 经哈希逐文件验证 100% 被包含后还原，零损失），终态 `2beabe7` 快进 main。验证：workspace 1085/41 全绿 + accept-m44 ALL PASS（两连跑）+ clippy/fmt 门清零；accept-m1..m32 既有链合并后实跑复验。**递延项**：watch 与 `require_approval=["team:*","project:*"]` 跨机交互实跑（人工待办）；REST 路径成员对 `lt:promote:` 回溯 403 硬错（行级 ACL 把门——隐私正确，消费边界 README 已注；折 missing+note 属 M34 教义变更递延）；L2 等价簇仅同 promote_scan 近窗（plan 认可的近似）；`valid_project` 收纳空格/点（M32 既有口径独立议题）；约 20 条 cosmetic minor 见 SDD 台账分诊（无阻塞项）。

### 12.42 M45 修订：递延池三件——vectors_for 批口 / BM25 token 安全化 / run() 锚+explain（2026-11-24，用户指令「先做递延池小件」；细节 SDD 台账 `lingtai/.superpowers/sdd/2026-11-24-lingtai-m45-deferred-pool/progress.md`）

**政策**：M43/M44 递延池清点收口。①**vectors_for(ids) 批口**（M44 §12.40 递延）：trait 加批读（按输入序、缺向量静默缺席 R-M45-2、重复 id 首现去重、空集不触库），sqlite 动态 IN / PG `= ANY` 双轨，坏行口径与全量读逐字一致；MMR 消费点换用——O(库向量量)→O(窗内候选数)，效率锚实证（单次批取恰窗内数 + get_all_vectors 零调用）。②**BM25 token 安全化**（M43 §12.39 递延「merge/upgrade 同根」）：现场重估后修法从「knn 化」升级为**入口层单点清洗**——pg_search 轨实证免洗（`|||` 数组字面量无 DSL 面，直连 15433 探测判定性对照 + 字面量回归锁）；tantivy 轨唯一炸点，`search_lenient`（strict-first lenient 回落）构造性零漂移（合法查询走原路径逐字节不变 + 直通锁）；salvage 只开 `Lingtai::bm25_search` 入口（dream merge/upgrade 受益），REST hybrid/pure 保持严格（400 契约不动）——dream 宽 REST 严的分层是「机器语料 vs 用户查询」的信任面分叉，三处 doc 披露。③**run() MMR 行为锚 + HitExplain.pre_mmr_rank**（M44 终审 I1，M41 F-2/M42-① 同款缺口第三例关死）：spawn_run_serve_cfg 真起服锚（红验证亲手复现——注释接线行 hits[1] 断言红）；观测字段选 `pre_mmr_rank: Option<u32>`（前 rank 是唯一缺失半边——后 rank 冗余于 hits 序，bool 信息量不足；wire additive 沿 type_w 形态）。

**R-M45-3 mmr_lambda 缺省终裁：维持 0.0 opt-in**。R-M44-8 解锁条件（批口）已落地，重议材料：读数全面占优（M44 §12.40）+ O(N) 顾虑消 vs 缺省变更=所有部署升级即变检索序（M35 教训：冻结库形态依赖缺省可预期性）+ r@20 微损 + 真实使用面反馈空白。裁定：**变更策略问题非技术读数问题**——推荐值 0.9 已入 config.example/README，等真实部署反馈再议缺省。

**实施**：`9010d98`（T1 批口）/ `2753fe6`（T1 review 补：交错断言+doc 上限）/ `8f690bf`（T2 安全化）/ `ab69c4f`（T2 review 补：负断言收窄）/ `1d9abb0`（T3 锚+explain）；三 task scoped review 全 PASS（红验证/直通锁/等价换读逐行实证）。递延新增：hybrid 路 `rewrite_for_bm25` 产物 DSL 字符 400 暴露（M17 面）。

### 12.43 M47 修订：实体图谱——Mem0 方式的 lingtai 形态（2026-11-24，用户拍板「参照 mem0 的方式实现 graph 模式」〔图 2.0 判据 A no-go 的用户翻案——翻案锚：Mem0 消费形态（独立上下文块+融合在消费方）的增量面不进 top-k 指标体系，判据 A 读数量不到〕；细节 SDD 台账 `lingtai/.superpowers/sdd/2026-11-24-lingtai-m47-entity-graph/progress.md`）

**政策**：实体-关系三元组图（区别于 M21 记忆相似图）——`entities`（(scope,归一名) 唯一）+ `entity_relations`（四元主键有向 + **source_memory_id 溯源**〔lingtai 特色〕+ 溯源状态标注）；产图 = dream entity pass（link 后同轮，水位 `ent:o:<owner>` 首扫全量，LLM 三元组抽取四约束 + M17 清洗，规范化名精确合并——消歧从简起步别名递延）；消费 = search 的 `graph_hits` 独立块（token 互相包含匹配 → hops 1-2 子图 → 线性化五字段），**不做**重排/注入/兜底触发（R-M47-2——M21 死因回避，「弱结果用图」归消费方策略）。`[dream.entity_graph] enabled` 缺省 false（成本闸门）。**MCP 包络 Breaking（R-M47-6）**：mem_search 裸数组→`{hits, graph_hits?}`（Mem0 results+graph_results 形态的唯一通路；M11 冻结面逐项不动；outputSchema 声明 graph_hits 非 required——disabled 态不违自声明）。

**读数（devlog 库回填实测）**：748 条扫描 → 2607 实体 / 2447 关系 / 0 LLM 失败 / 417 invalid 清洗；**人审 85%（20 条随机、点估计——n=20 的 95%CI [64%,95%]，统计强度薄弱引用须带此限定；≥80% 门**——瑕疵形态字段实体化/撞名泛化/个别幻觉，prompt 收口径是迭代面）；B 类全 miss 查询找回 2/2（graph_hits 带回 gold 实体圈）；成本 ≈2.9 秒/条（首扫一次性，增量只对新记忆）。team/project scope 恒空图（R-M47-5 递延）。

**实施**：`0a1784c`（T1 存储 v14）/ `d5b8c29`（T2 entity pass）/ `e76fa47`（T3 消费面）/ `772956b`（T3 review Med：outputSchema requiredness）+ docs commit；三 task scoped review 全 PASS。让号注记：立项时号 M46，与并行 handoff 线撞号后用户裁定 A 让号为 M47（R-M47-4——分支早期名 m46-entity-graph 与 commit 0a1784c/d5b8c29 的 message 含旧号，历史保真不改写）。同窗递延：R-M47-7（m43-reg 副本上全 pass 开启时前序 pass 阻塞轮循环 + 副本状态漂移——回填以配置隔离绕过，机理待诊与 M47 正交）；匹配口径收窄（长度门/前缀锚定/查询侧 LLM 抽取）；additive 块 fail-closed 与主检索耦合的降级面。

### 12.44 R-GRAPH-AB 修订：M21 检索图路废弃（2026-11-25，用户裁定「清理 M21 无用代码和文档」——§12.17/§12.18 条款废止）

**判负证据**（真实语料 A/B，v4 devlog 冻结库 1342 记忆 + 8565 link 边、混合形态、219 LLM 派生查询）：`graph_weight=0.1` 与 `0.3` **同伤**——MRR 0.8531→0.6880/0.6888（-19.4%）、R@5 0.9725→0.9450，与权重无关 = 第三路 RRF 本身污染排序（link 边是「同主题」弱共识非「同 gold」等价，联想价值已被 R@20 召回并集〔基线 0.99〕覆盖）——与 A 组召回窗扩大判负同模式（弱共识挤强命中）。R-M22-2 递延的 A/B 矩阵兑现，答案为负。

**废止面**：`[search]` `graph_weight`/`edge_weight_floor` 两键、hybrid_search 图路段、`rrf_add_road`、explain `graph_rank` 键、图路专属测试 17+2 个、`dream/tests/link.rs` 图路消费段（降级为产边+读回数据层闭环）；曾配该两键的部署重启时 TOML 报 unknown key，按文案删除即可。

**保留面（共享设施，图路之外的消费方在）**：`memory_edges` 数据层 / dream link pass / `GET /api/graph`（M23）/ graph.rs 三实现（AGE/Neo4j 投影，用户裁定保留）/ M47 实体图谱（`entities_for`/`relations_from_entities` 独立实现，零依赖被废代码）。M47 graph_hits 的「独立上下文块不进排序」设计正是本判负的教训吸收。

**过程发现**（实现事实，随废入档）：图路只在完整混合形态生效——纯 BM25 降级路（embedder-None）early-return 在图路段之前；不配 `[llm.embedding]` 时库内有向量也不加载。
