# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## 项目定位

LingTai（灵台）是自托管的 Agent 记忆中枢服务（Rust workspace，12 crates，edition 2024 / Rust 1.91）：以可插拔存储后端（缺省 SQLite 单机零配置；团队部署 PostgreSQL 三件套）为唯一事实源沉淀记忆与会话底账，经 MCP/REST 供 Claude Code、Codex、Cursor 等客户端检索写入。五层架构：L0 底账（存储）→ L1 服务（serve）→ L2 提炼（dream）→ L3 适配（MCP/hooks）→ L4 治理。

**注意仓库边界**：本目录（`lingtai/`）是 git 仓库根，自持全部文档——docs/ 板块与 README 为现行事实权威（以代码为准），`docs/archive/`（已归档的 specs 与实施 plans）、`docs/specs/`（仍在修订的在飞账本）与 `.superpowers/sdd/` 为过程产出记录；父目录 `../` 仅为本仓库的宿主目录，不放任何文档。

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
scripts/ui-verify.sh                          # Web UI 浏览器级行为验证（可选工具链，不进 test-all；见 docs/testing.md §4.3）
```

### 测试环境与陷阱

- **按改动面分级验证**（`docs/testing.md` §3.7）：一批只跑它的改动面能弄坏的——新增 / 改动的用例红绿、fmt、clippy、受影响 crate 的 `cargo test -p <crate> --all-targets`。全量 `scripts/test-all.sh` 是**推送前与跨 crate 改动**（store 契约 / 迁移 / types / 工具链）的门，不是每批的步骤；accept-m3、浏览器级、变异核验、整分支终审各按 §3.7 的触发行，修复波次只重跑它动到的面。
- **PG/LDAP 真库测试**依赖容器（colima dev profile），DSN 缺省值已内置于 test-all.sh——**单容器两库矩阵**：`lingtai-pg17-all`（PG17 三合一 age+pg_search+vector——镜像定义仍带 AGE 扩展，测试矩阵不再使用 AGE 库）@15436 一个实例承载两路 database——`LINGTAI_TEST_PG_DSN`→`/lingtai_tantivy`（tantivy 逃生舱路径）、`LINGTAI_TEST_PGSEARCH_DSN`→`/lingtai_test`（pg_search 主路径）；LDAP 真库矩阵 = `lingtai-openldap-test`@1389（`LINGTAI_TEST_LDAP_URL`，**非常驻**——跑前起、跑完 down，起停见 `environments/ldap/README.md`）。实例级引导（`lingtai_ro` 角色 / `lingtai_noext` / `lingtai_test_restore` 库）容器重建后须重做（机器级步骤见项目记忆 lingtai-pg-test-env）。容器环境定义在 `environments/`（`pg17-all/`、`ldap/`、`cluster/`）。
- **经 test-all.sh 跑时容器未起是响亮红，不是降级**——脚本恒注入并 export 两路 PG DSN 与 LDAP URL，用例的「env 未设即跳过」门不触发（PG 报「已设但连接失败」）；静默跳过（skip-warn、测试数不变）只发生在裸 `cargo test` 且环境变量未设时。跑前用 `docker --context colima-dev ps` 确认容器活着。
- **全量测试跨进程共享 PG 测试库会互 truncate 制造假失败**——全量应排队执行，勿并行。**中断重跑前先清 lingtai% 库的 idle 客户端后端**（`pg_terminate_backend`）——测试进程被杀后 colima 代理半开连接会让 PG 守卫锁滞留 40+ 分钟，残留即假红（connect 即拒 / 计数翻倍）。另全量跑时勿在同一 15436 实例上并行跑 PG 多臂评测（实证相撞；评测走 sqlite 副本不冲突）——守卫锁本身按 **database** 互斥（PG advisory lock 的键空间是库级的，PG17 实测同实例跨库不互斥），相撞的确切机理未定位。
- **plain `cargo test --workspace` 不执行 example 单测**（只编译）——全量口径必须 `--all-targets`。
- **全量门不执行浏览器；唯一的 JS 是跑批器自检 `scripts/ui-verify/run.test.cjs`（毫秒到秒级、不起浏览器；缺 node 在裸 cargo test 下跳过、经 test-all 跑时是响亮红——恒注入 `LINGTAI_TEST_NODE_REQUIRED=1`）**——cargo 对 `static/` 的守卫是源码标记断言。改 `static/`、`ui.rs`/`auth.rs` 的 `/app`、`/static`、`/login` 路由或 OAuth 授权流后须另跑 `scripts/ui-verify.sh`（真浏览器对真 serve，源码树形态与发布形态替身各一遍；工具链缺失退出码 3 = 跳过，改过 static/ 带 `--build`）。
- `LINGTAI_TEST_PG_RESTORE_DSN` 勿配只读用户（快照 restore 用例会 42501 红）。

## 架构

### Crate 拓扑（依赖方向：types/store/llm ← search/graph/identity ← memory ← dream/mcp ← server/cli；ingest 零 lingtai 依赖独立叶）

| Crate | 职责 |
|---|---|
| `lingtai-store` | 存储基础设施：StoreBackend 异步契约 + sqlite/pg 双形态实现 + 13 窄 Repository 视图（禁止传整 Store）与双方言共享 IR。 |
| `lingtai-llm` | OpenAI 兼容 LLM 客户端：chat/embed/rerank 三端口 + 共享 http 构造器；手写 reqwest 不引 SDK，缺省 60s 总超时（五槽位可选键 `timeout_secs`，须 ≥ 1）。 |
| `lingtai-memory` | 记忆域核心：事件常量单点 + MemoryService/LedgerService + 跨域 hooks 端口 + `Lingtai` 组合门面（装配与 pub 方法族转发）。 |
| `lingtai-search` | 检索域：SearchEngine BM25/向量双路融合 + 条件 rerank + transcripts 段通道 + tantivy/jieba 索引与余弦/RRF/时间加权纯函数。 |
| `lingtai-graph` | 图谱域（实体面）：GraphService + graph_hits 管线（记忆边图谱的查询后端已退役）。 |
| `lingtai-identity` | 身份域：AuthStep 有序链 + login_core 六步管道（三面共用，内含失败登录滑动窗限流）+ 内置 OAuth AS + JWT/LDAP 原语（手写不引 SDK）。 |
| `lingtai-dream` | L2 离线提炼六 pass（encode→entity→promote 等；PASS_ORDER 执行序单点），transcripts 沉淀为记忆，入库前对照源段做写入时校验并挂横向矛盾对账。 |
| `lingtai-mcp` | MCP 工具十件套（memory_*/source_*/reminder_*/handoff_* 前缀）；direct（进程内直调门面）与 rest（网关转发）双形态同 schema。 |
| `lingtai-server` | axum 组合根：REST `/api` + MCP `/mcp` + Web UI + 五形态鉴权装配 + dream/备份/ingest 调度 + 治理审计。 |
| `lingtai-cli` | 唯一二进制 `lingtai`：名词-动词树 16 顶层子命令（serve/local/memory/session/eval 等）。 |
| `lingtai-ingest` | 多 Agent 会话采集适配层：13 个注册名（10 个 Agent 会话适配器 + `docs` 通道 + 2 个 stub：qwen-office / doubao-work）+ 切段/脱敏/时间保真公共层；零 lingtai 依赖独立叶。 |

各 crate 内部文件结构、迁移史与裁决考古见 docs/architecture.md；里程碑时间线见 docs/milestones.md。

### 关键结构决策

- **serve 是唯一写入点**；`lingtai local` 是每台机器的 MCP 网关——单进程双监听（stdio + 本地挂载的 streamable-http 端点 127.0.0.1:8421），两面都经 REST `/api/*` 调 serve。REST save / MCP memory_add 先落 pending：有鉴权且未配阈值时留人审；无鉴权部署未配 `[governance] auto_approve_min_confidence` 时缺省注入自动审 min=0.5（置信度达标的非 procedural 写入同调用内自动批 active；提案的自动应用只有自动审一条路且带置顶前置条件）；写面整族保留 `lt:` 指针命名空间（`sources` / `source` 以 `lt:` 打头的写入答 400 / `invalid_params`，按前缀判、区分大小写——提案行只经 `propose_*` 出生由领域层守，`lt:` 条目不来自客户端由三个客户端入口守）；apply 事务内校验提案行与目标同 scope（存量伪造行批准 422）、已应用的提案行不再被批准（链上有 `"proposal applied"` 快照的行答 422、不看状态列；存量 = 回滚守卫之前回到待审的行）；`"proposal applied"` 是保留 reason（提案行「已应用」的事实源——apply 事务归档提案行时落的快照 reason；通用状态路径带上它答 400、批量面逐条 `invalid`）；dream 四管道自动批准直 active（安全网 = 版本链可回滚 + events 审计；encode 的写入时校验判相反且给不出更正的候选留 pending）。
- **双后端等价铁则**：同一套行为语义在 SQLite 与 PG 上逐测试等价。PG 形态 BM25 缺省走 pg_search（内置），tantivy 是逃生舱。
- **PG 单写者守卫**：session advisory lock 启动强制 + 守卫连接周期探活，失联/失锁 fail-closed 退出。
- **transcripts 按 `(owner, machine, session_id)` upsert**，Rewrite 触发旧 source 记忆软失效联动（置 conflict 不删除）；owner 由 token 解析，租户不可客户端声明。
- **指针族**：`lt:t:`（transcript T0 原文）、`lt:e:`（encode 簇）、`lt:promote:`/`lt:generalize:`（晋升/泛化）、`lt:edit:`/`lt:deprecate:`（提案→目标原件），消费面 = REST `GET /api/transcripts/:id`（双语义）+ MCP `source_view`。
- **回滚留痕**：store 的 `rollback_memory` 是回滚的唯一落库点——还原行、快照旧行、落 `memories.rolled_back`（payload 恰四键 `memory_id` / `version_no` / `from_status` / `to_status`，`from_status` 取事务内被快照的旧行状态）在同一事务里，事件写不进去则整个回滚失败（PG 侧取事件写序锁、事务内等行锁的上限 5 秒）；服务层成功后同步索引、title / body 变了或这一行没有向量行才重嵌向量（store 的 `rollback_memory` 带回事务内读到的前像与有无向量行 `RolledBack { memory, previous, has_vector }` 据此判定；嵌入失败只告警）；归档行离开归档态有两个正门：回滚（内容回退；`from_status` 为 archived 的那一支即经回滚取消归档）与恢复转移 `restore_archived`（只翻状态位、留痕 `restore from archive`、发 `memories.restored`），都不补落 approved / invalidated。回滚事务里另判两件事：请求可带 `expected_latest_version`（确认时看到的链上最新快照号——行锁之后比对，不符 409、什么都不写；畸形 body 与负数 400）；已应用的提案行（带指针且链上有 `"proposal applied"` 快照）不离开归档态（422）。服务端自有的事件域（种类目录的域表）对 `POST /api/capture` 保留——kind 首段落在域表里的非 transcript 事件答 400 零写入，超管同拒（按域派生、不手抄清单；`capture_event` 的生产调用点唯一 = serve 的采集 handler）。

### 运行时配置

- 服务端：`config.example.toml`（本地）/ `config.server.example.toml`（团队 PG）；`[llm.*]` 全部可选——未配置 = 能力关闭不报错（降级铁则：检索退化纯 BM25、L0/generate 降级省段）。
- 客户端：`LINGTAI_URL` / `LINGTAI_TOKEN` 环境变量 > `~/.lingtai/config.toml` > 内置默认。
- Claude Code 接入物在 `integrations/claude-code/`（hooks 三脚本 + settings 模板 + CLAUDE-memory.md 记忆规范）。

## 文档权威序（冲突时从左到右优先）

1. **docs/ 板块**（事实权威，以代码为准）：architecture.md（架构全景/数据模型/六 pass/安全/已知边界）/ api.md（81 路由条目 + MCP 十件套 + 可选的原生 skills 面）/ configuration.md（配置全参考）/ testing.md（评测/验收/容器矩阵/测试精简记档）/ deployment.md（存储运维/部署形态）/ integrations.md（同步/采集/Claude Code 接入）/ frozen-contracts.md（历史冻结契约档案）/ milestones.md（里程碑索引）——**每个里程碑完成时须滚动更新对应板块**
2. **README.md**：入口（定位 / 特性速览 / Quickstart 三步 / 文档地图——CLI 速查与配置示例已移 docs/api.md、docs/configuration.md）
3. `docs/archive/`（已收口的 specs 与实施 plans，2026-12-12 归档）、`docs/specs/`（仍在修订的在飞账本）与 `.superpowers/sdd/` 账本为**过程产出记录**（历史档案，不作现行事实源；冲突时以 docs/ 板块与代码为准）

**「为什么」的账本**在 `.superpowers/sdd/<plan>/progress.md`（SDD 流程：实现者→审查者→修复回合→整分支终审；裁决链 R-XX-N 全记录）。

## 设计原则

- 限界上下文 = crate 边界。依赖红线：identity 不依赖 search/dream；dream 不依赖
  server/mcp/cli；除 server/cli 外任何 crate 不得依赖 mcp/server；lingtai-types 零 IO。
- 单一职责硬上限：生产文件 < 2000 行；对外 pub trait ≤ 20 方法（Backend 契约除外，
  收归 lingtai-store 内部）。
- 组合根唯一（server/cli）；新增能力先定归属域再动代码。

## 防返工规约（成本复盘沉淀，全账见 docs/archive/specs/2026-12-07-30day-retrospective.md）

- **计划断言先验证**：spec/plan/brief 中的事实断言（文件/行号/符号名/现状描述/前提）落笔前逐一 grep/读码核过；未核的推断显式标注「推断」并列入开工复核清单——照错误断言实现 = 整轮返工。
- **行为门**：LLM prompt / 解析语义 / 检索可见性 / 接线类改动，merge 前须附行为证据（真模型多采样矩阵、调用方核实）——四门全绿只证组装正确，不证行为有效。
- **结构事实走原始命令**：git 拓扑/父指针/进程活性等结构事实验证一律 `rtk proxy` 原始命令（或 cat-file / ps 全量输出）；rtk 过滤后的显示层读数不得作为行动依据。
- **全局变更附涟漪清单**：改名/默认值/契约扩位类批次 plan 必附消费面普查（src/tests/docs 双语/integrations/config/scripts/生成物显式枚举）与终扫 grep 面；测试种子夹具显式置所需状态，不依赖全局默认语义。
- **SDD 账本兜底**：批次收官时把 progress.md 终态裁决段滚动进该批次的 spec 记档（`.superpowers/` 不入库，损坏或换机即失——已有账本数字噪声损坏实例），并把存续事实滚进 docs/ 板块。新 spec 仍落 `docs/specs/`、实施 plan 落 `docs/superpowers/plans/`；批次收口后的下一次文档巡检把它们整体挪进 `docs/archive/`（存量已于 2026-12-12 归档）。

## 设计模式（本仓既定用法）

- Repository 视图：消费方经 `store.memories()` 等窄视图访问，禁止传递整 Store。
- Strategy：SqlDialect（lingtai-store::query_ir——两后端 WHERE 方言差异面）、AuthStep 链。
- Template Method：调度器共享骨架（sched.rs spawn_tick_loop）。
- Schema 单源：MCP `#[tool]`+schemars 单源生成，direct/rest 只实现不重复声明。
- 双后端等价测试 = 参数化矩阵（case 单份 × 两后端）。

## 代码规范

- 注释：rustdoc ≤3 行（是什么+非显然为什么）；禁止里程碑编号考古注释；深语义进
  docs/architecture.md，代码留一行指针。
- 命名：CLI 名词-动词；MCP 域前缀（memory_*/source_*/reminder_*/handoff_*）；
  事件常量单一前缀；两后端 schema 版本常量显式异名。
- lingtai-store 契约新增方法一律不写缺省实现（编译期强制两形态覆盖）。
- 测试测行为不测私有细节；用户可见文案双语 + locales 键集守卫测试随动。

## 语言

与用户交流、提交信息、文档、代码注释均使用中文（沿仓库现状）；技术术语与代码标识符保持原文。
