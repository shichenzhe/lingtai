# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## 项目定位

LingTai（灵台）是自托管的 Agent 记忆中枢服务（Rust workspace，12 crates〔12-crate 目标构成已达成——批 13b 原领域内核 crate 退役〕，edition 2024 / Rust 1.85）：以可插拔存储后端（缺省 SQLite 单机零配置；团队部署 PostgreSQL 三件套）为唯一事实源沉淀记忆与会话底账，经 MCP/REST 供 Claude Code、Codex、Cursor 等客户端检索写入。五层架构：L0 底账（存储）→ L1 服务（serve）→ L2 提炼（dream）→ L3 适配（MCP/hooks）→ L4 治理。

**注意仓库边界**：本目录（`lingtai/`）是 git 仓库根，自持全部文档——docs/ 板块与 README 为现行事实权威（以代码为准），`docs/specs/` 与 `.superpowers/sdd/` 为过程产出记录；父目录 `../` 仅为本仓库的宿主目录，不放任何文档。

## 常用命令

```bash
# 构建与冒烟
cargo build --release
./target/release/lingtai serve                # REST + MCP(http) + Web UI，bind 0.0.0.0:8420
./target/release/lingtai doctor               # 连通性自检（REST + MCP 握手，失败退出码 1）

# 全量验证（标准入口，四段：workspace 测试 / examples / clippy / fmt）
scripts/test-all.sh                           # 日志落 target/test-all.log，尾行 `== test-all EXIT rc=N ==` 是完成标记

# 单测（标准 cargo 方式）
cargo test -p lingtai-memory <test_name>
cargo test -p lingtai-server --lib             # 单 crate

# Lint
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check

# 验收（端到端；契约见 docs/frozen-contracts.md）
scripts/accept-m3.sh                           # PG serve 端到端验收（cargo 补不上的面）
```

### 测试环境与陷阱

- **PG/图引擎真库测试**依赖容器（colima dev profile），DSN 缺省值已内置于 test-all.sh——**单容器三库矩阵（2026-11-24 起）**：`lingtai-pg17-all`（PG17 三合一 age+pg_search+vector）@15436 一个实例承载三路 database——`LINGTAI_TEST_PG_DSN`→`/lingtai_tantivy`（tantivy 逃生舱路径）、`LINGTAI_TEST_PGSEARCH_DSN`→`/lingtai_test`（pg_search 主路径）、`LINGTAI_TEST_AGE_DSN`→`/lingtai_age`（AGE 图引擎，库上已 `CREATE EXTENSION age` + `create_graph('lingtai')`）；`LINGTAI_TEST_NEO4J_URI`@17687（独立 Neo4j 容器，**R-PERF-1 2026-12-02 起缺省不注入**——用户裁定「Neo4j 暂不需要，保留适配代码」，未设置即 skip-warn 跳过，要跑真库显式注入 URI）。实例级引导（`lingtai_ro` 角色 / `lingtai_noext` / `lingtai_test_restore` 库）容器重建后须重做（机器级步骤见项目记忆 lingtai-pg-test-env）。容器环境定义在 `environments/pg17-all/`。
- **容器未起时用例静默降级**（skip-warn 只跑 sqlite，测试数不变）——全绿 ≠ 双后端真跑了。跑前用 `docker --context colima-dev ps` 确认容器活着。
- **全量测试跨进程共享 PG 测试库会互 truncate 制造假失败**——全量应排队执行，勿并行。**中断重跑前先清 lingtai% 库的 idle 客户端后端**（`pg_terminate_backend`）——测试进程被杀后 colima 代理半开连接会让 PG 守卫锁滞留 40+ 分钟，残留即假红（connect 即拒 / 计数翻倍）。另 M20 守卫锁是**实例级**：任何 lingtai serve/评测与 test-all 同 15436 实例互斥（评测走 sqlite 副本不冲突，PG 多臂评测撞）。
- **plain `cargo test --workspace` 不执行 example 单测**（只编译；M19 教训）——全量口径必须 `--all-targets`。
- `LINGTAI_TEST_PG_RESTORE_DSN` 勿配只读用户（快照 restore 用例会 42501 红）。

## 架构

> **12-crate 目标构成已达成（2026-12-04 批 13b：原领域内核 crate 退役）**：本表为终态描述；重构过程档案见 `docs/specs/` 与 `.superpowers/sdd/` 账本。

### Crate 拓扑（依赖方向：types/store/llm ← search/graph/identity ← memory ← dream/mcp ← server/cli；ingest 零 lingtai 依赖独立叶）

| Crate | 职责 |
|---|---|
| `lingtai-store` | 存储基础设施：StoreBackend 异步契约 + sqlite/pg 双形态实现 + 13 窄 Repository 视图（禁止传整 Store）与双方言共享 IR。 |
| `lingtai-llm` | OpenAI 兼容 LLM 客户端：chat/embed/rerank 三端口 + 共享 http 构造器；手写 reqwest 不引 SDK，缺省 60s 总超时。 |
| `lingtai-memory` | 记忆域核心：事件常量单点 + MemoryService/LedgerService + 跨域 hooks 端口 + `Lingtai` 组合门面（装配与 57 pub 方法族转发）。 |
| `lingtai-search` | 检索域：SearchEngine BM25/向量双路融合 + 条件 rerank + transcripts 段通道 + tantivy/jieba 索引与余弦/RRF/时间加权纯函数。 |
| `lingtai-graph` | 图谱域：GraphBackend 三实现（关系 CTE / AGE / Neo4j 镜像）+ GraphService + graph_hits 管线。 |
| `lingtai-identity` | 身份域：AuthStep 有序链 + login_core 六步管道（三面共用）+ 内置 OAuth AS + JWT/LDAP 原语（手写不引 SDK）。 |
| `lingtai-dream` | L2 离线提炼十一 pass（encode→entity→promote 等；PASS_ORDER 执行序单点），transcripts 沉淀为记忆并挂矛盾审计。 |
| `lingtai-mcp` | MCP 工具十一件套（memory_*/session_*/source_*/skill_*/reminder_* 前缀）；direct（进程内直调门面）与 rest（网关转发）双形态同 schema。 |
| `lingtai-server` | axum 组合根：REST `/api` + MCP `/mcp` + Web UI + 五形态鉴权装配 + dream/备份/ingest 调度 + 治理审计。 |
| `lingtai-cli` | 唯一二进制 `lingtai`：名词-动词树 16 顶层子命令（serve/local/memory/session/eval 等）。 |
| `lingtai-ingest` | 多 Agent 会话采集适配层：13 家适配器（claude-code/codex/docs 等）+ 切段/脱敏/时间保真公共层；零 lingtai 依赖独立叶。 |

各 crate 内部文件结构、迁移史与裁决考古见 docs/architecture.md；里程碑时间线见 docs/milestones.md。

### 关键结构决策

- **serve 是唯一写入点**；`lingtai local` 是每台机器的 stdio MCP 网关（默认 127.0.0.1:8421）反代 serve。REST save / MCP memory_add 恒落 pending 待审（M30 政策），dream 四管道自动批准直 active（安全网 = 版本链可回滚 + events 审计）。
- **双后端等价铁则**：同一套行为语义在 SQLite 与 PG 上逐测试等价。PG 形态 BM25 缺省走 pg_search（内置），tantivy 是逃生舱；图谱面与存储面正交（sqlite + Neo4j 合法，sqlite + age 拒绝）。
- **PG 单写者守卫**（M20/M25）：session advisory lock 启动强制 + 守卫连接周期探活，失联/失锁 fail-closed 退出。
- **transcripts 按 `(owner, machine, session_id)` upsert**，Rewrite 触发旧 source 记忆软失效联动（置 conflict 不删除）；owner 由 token 解析，租户不可客户端声明。
- **指针族**：`lt:t:`（transcript T0 原文）、`lt:e:`（encode 簇）、`lt:promote:`/`lt:generalize:`（M44 晋升/泛化）、`lt:edit:`/`lt:deprecate:`（M51 提案→目标原件），消费面 = REST `GET /api/transcripts/:id`（双语义）+ MCP `source_view`。

### 运行时配置

- 服务端：`config.example.toml`（本地）/ `config.server.example.toml`（团队 PG）；`[llm.*]` 全部可选——未配置 = 能力关闭不报错（降级铁则：检索退化纯 BM25、L0/generate 降级省段）。
- 客户端：`LINGTAI_URL` / `LINGTAI_TOKEN` 环境变量 > `~/.lingtai/config.toml` > 内置默认。
- Claude Code 接入物在 `integrations/claude-code/`（hooks 三脚本 + settings 模板 + CLAUDE-memory.md 记忆规范）。

## 文档权威序（冲突时从左到右优先）

1. **docs/ 板块**（事实权威，以代码为准）：architecture.md（架构全景/数据模型/十一 pass/安全/已知边界）/ api.md（61 路由 + MCP 十一件套 + skills 供给面）/ configuration.md（配置全参考）/ testing.md（评测/验收/容器矩阵/测试精简记档）/ deployment.md（存储运维/部署形态）/ integrations.md（同步/采集/Claude Code 接入）/ frozen-contracts.md（历史冻结契约档案——D2 裁定已全面解禁，现行验收门槛以「重构期规约」节为准）/ milestones.md（M1→M97+批 0-16 里程碑索引）——**每个里程碑完成时须滚动更新对应板块**
2. **README.md**：入口（定位 / 特性速览 / Quickstart 三步 / 文档地图——CLI 速查与配置示例已移 docs/api.md、docs/configuration.md）
3. `docs/specs/`（四件）与 `.superpowers/sdd/` 账本为**过程产出记录**（历史档案，不作现行事实源；冲突时以 docs/ 板块与代码为准）

**「为什么」的账本**在 `.superpowers/sdd/<plan>/progress.md`（SDD 流程：实现者→审查者→修复回合→整分支终审；裁决链 R-XX-N 全记录）。

## 重构期规约（2026-12-02 起；权威 = docs/specs/2026-12-02-lingtai-ddd-restructure-design.md）

- **原冻结契约已全面解除**（裁定 D2：未发布、无外部兼容负担）。现行门槛：
  test-all rc=0 + clippy -D warnings + fmt --check + accept-m3 绿，每批独立合并 main。
- 结构批（批 1-13）行为零漂移；CLI 命令树已按 spec §5.1 名词-动词化落地（批 13——命令更名
  为预告性破坏非漂移）；MCP 工具名批 11 已改毕；config.example.toml 零改。
- **批 14（收尾清洗批，2026-12-05）已收官**：旧命令名清尾 25 处+生产注释面编号全量清洗
  2724 处+事件常量 `EVENT_*` 前缀收口+`stage_assemble_and_touch` 改名+backend.rs 纵切
  （backend/ 目录七文件，全仓生产文件 <2000 行达标）+测试精简+docs 终态化。
  **测试精简判据优先于数字**（裁定 D3 预估 −15~25% 修正为实测 −0.7% 真值收口：全仓
  字面重复测试体 0 组 + 断言集合等价锁逐族映射 + llvm-cov 六域不降三重证——不得为凑
  数删行为覆盖；读数详见 docs/testing.md §3.6）。
- **批 15（语义正确性修复批，2026-12-05）已收官**：对抗性评审驱动（spec
  `docs/specs/2026-12-05-lingtai-b15-semantic-fixes-design.md`）——三裁决：
  R-B15-1 检索默认命中集仅 Active（pending 退出默认可见集，tantivy/pg_search/KNN
  同源收敛 + due 扫描对齐）、R-B15-2 无鉴权形态缺省注入 AutoReviewPolicy
  min=0.5（`governance::effective_auto_review_policy` 装配单点）、R-B15-3 L2
  team 泛化默认人审（`[dream.promote] l2_require_approval` 缺省 true）；另含
  promote 送判/共享同源化、cross_check 来源不对称门、link 裁决 idx 锚定、
  `POST /api/memories/status-batch` 批量审批、local 网关 60s 转发超时、hooks
  session-end outbox。**批 15b（递延三项收口，2026-12-06）已收官**：A4b review
  分页（list_conflicts offset/total + 提案行 proposal_kind/target 标注 + 409 body
  existing_proposal_id）、B2 encode 行级 fail 计数（逐条容错+水位收严+3 次封顶）、
  C2 dims 漂移启动 warn + 嵌入回填周期调度（`[search] backfill_secs` 缺省 300）；
  四段门禁全绿（test-all rc=0/clippy/fmt/accept-m3，错峰重跑解宿主 IO 饥饿），
  账本见 `.superpowers/sdd/2026-12-05-lingtai-b15-semantic-fixes/progress.md`。
- **批 16（encode 产出质量评测臂，2026-12-06）已收官**：评审解法五挂账项
  收口（spec `docs/specs/2026-12-06-lingtai-encode-quality-eval-design.md`，
  三裁决 R-Q1 只 encode / R-Q2 金标=LLM 草标+人工终审 / R-Q3 双轨门禁）——
  `lingtai eval --encode-quality` 评测臂（临时 serve + dream 调度调短 → 逐 case
  播种 → warmup 收敛 → `lt:t:eval-q:` 前缀取产出 → LLM-judge 四态 → 三读数
  gold_recall/precision/empty_case_pass）+ 19 条七类金标（`encode_gold.json`
  include_str! 内嵌、分布测试锁、维护只走人工 PR）+ `--draft-gold` 建库模式；
  首跑 0.889/0.667/3/3，读数不进 CI；观察项：sensitive 类零产出（明文凭据
  transcript 整段丢弃连带非密钥事实——encode redact 粒度，留待后续批）。
  四段门禁全绿，账本见 `.superpowers/sdd/2026-12-06-lingtai-encode-quality-eval/`。
- 历史裁决考古：`.superpowers/sdd/` 账本与 git 历史（archive 脚本已删）。

### 设计原则

- 限界上下文 = crate 边界。依赖红线：identity 不依赖 search/dream；dream 不依赖
  server/mcp/cli；除 server/cli 外任何 crate 不得依赖 mcp/server；lingtai-types 零 IO。
- 单一职责硬上限：生产文件 < 2000 行；对外 pub trait ≤ 20 方法（Backend 契约除外，
  收归 lingtai-store 内部）。
- 组合根唯一（server/cli）；新增能力先定归属域再动代码。

### 设计模式（本仓既定用法）

- Repository 视图：消费方经 `store.memories()` 等窄视图访问，禁止传递整 Store。
- Strategy：SqlDialect（lingtai-store::query_ir——两后端 WHERE 方言差异面）、AuthStep 链（批 9）。
- Template Method：调度器共享骨架（批 12 已落地——sched.rs spawn_tick_loop；五件 interval tick 循环同构化，backup sleep 形态不迁）。
- Schema 单源：MCP `#[tool]`+schemars 单源生成，direct/rest 只实现不重复声明。
- 双后端等价测试 = 参数化矩阵（case 单份 × 两后端）。

### 代码规范

- 注释：rustdoc ≤3 行（是什么+非显然为什么）；禁止里程碑编号考古注释；深语义进
  docs/architecture.md，代码留一行指针。
- 命名：CLI 名词-动词；MCP 域前缀（memory_*/session_*/source_*/reminder_*/skill_*）；
  事件常量单一前缀；两后端 schema 版本常量显式异名。
- lingtai-store 契约新增方法一律不写缺省实现（编译期强制两形态覆盖）。
- 测试测行为不测私有细节；用户可见文案双语 + locales 键集守卫测试随动。

## 语言

与用户交流、提交信息、文档、代码注释均使用中文（沿仓库现状）；技术术语与代码标识符保持原文。
