# 奥卡姆程序批 J 一级：业务发生时间 `occurred_at`（2026-12-13）

**性质**：奥卡姆退役程序的批 J（总账：[`2026-12-12-occam-program.md`](2026-12-12-occam-program.md) 第 14 项）。不是退役而是补齐：给记忆加一列业务发生时间，让 Agent 看得到「这件事什么时候发生」，时间过滤按它走。不动任何 prompt。**实施计划**：`docs/superpowers/plans/2026-12-13-occam-j-occurred-at.md`。本文件是记档位（范围、设计、涟漪清单、裁定；收口时把 SDD 账本的终态裁决段滚进 §八）。

> **用户裁定**：as-of 不删，业务时间读取另立批 J（2026-12-12）；先做一级，字段名 `occurred_at`；时间过滤换轴取甲——现有 `since` / `until` 直接改成按发生时间过滤，不另加参数对（2026-12-13）。

> **规划评审后补记（2026-12-13）**：实施计划经独立评审（4 条 Critical、10 条 Important）后修订，本文件据此补了这些缺口：`memory_edit` / `memory_deprecate` 提案行的派生（R-J-13）、行为门 B 的三段口径与行为门 A 的边界处置（R-J-14、R-J-15）、文档表三处漏项、「不在清单内」一句的事实更正、§七的相对时间窗边界与两条欠账。计划的第 2 轮定向复审（Critical 与 Important 全部处置到位）之后又改了两处判据：行为门 A 的「同向」改取同向对占比（R-J-18），B-3 的通过线在换轴前的副本上恒真、改成健全性线加参照臂（R-J-14 修订）。

## 一、判定依据

| 事实 | 读码与读数依据 |
|---|---|
| Agent 现在看不到任何时间 | `MemoryDto`（`crates/lingtai-mcp/src/lib.rs`）只有 `modified_at`，没有 `created_at`，更没有发生时间 |
| 时间过滤压在 `created_at` | `since` / `until` 与查询改写的 `TIME:` 窗经 `TimeRange` 落在 `created_at` 闭区间，落点见 §3.5。回填的旧会话、导入的记录、upgrade 的产物因此被当成「写入那天发生的」 |
| 这条路量过，有效 | 归档 spec `docs/archive/specs/2026-11-15-agent-memory-hub-design.md`：评测 `--qa-context-date` 臂给生成上下文每条命中前缀事件日期，真实时间分布语料上 temporal 分项 69.2% → 72.3%（n=65，带日期命中 98% 以上）；`modified_at` 全为播种日的语料上为 0。原文结论「temporal 修复需事件时间进记忆体」。但日期靠 `lt:t:` 指针逐条回溯会话（`crates/lingtai-cli/src/cli/commands/eval/qa.rs` 的 `hit_event_dates`，按其注释预算约 6500 次 REST 调用），只在 eval 里有 |
| 一级不需要 LLM | encode 的调用点上会话行就在手里（`crates/lingtai-dream/src/encode.rs`，`parse_items(&raw, &scope, &source, …)` 的调用处持有 `t`），`t.at` 读出即规范形态（UTC Z 定宽串，两后端同形），与 `created_at` 同形 |
| 没有就地存量行 | 两后端都拒绝打开旧版本库（`crates/lingtai-store/src/sqlite/migrations.rs`、`src/pg/migrations.rs` 的最低版本拒绝门）。缺值行只来自旧备份还原、旧导出导入、data-only 拷贝 |

业界对标（产品做法 → 本仓现状 → 差距 → 修正）：

| 产品 | 做法 | 来源档次 | 对本批的意义 |
|---|---|---|---|
| Zep / Graphiti | 双时态：业务时间（`valid_at` / `invalid_at`）与系统时间（`created_at` / `expired_at`）分列，检索可问「现在为真」或「某时刻为真」 | Graphiti README 已核实原文（本会话早先读取）；Zep 文档为检索摘要 | 一级 = 只做 `valid_at` 单边。没有失效边，这是二级的差距，按一级读数再定 |
| mem0 | 写入时判 ADD / UPDATE / DELETE；记忆带创建、更新时间 | 检索摘要与知识面，未读原文 | 未见业务发生时间轴，一级不欠它什么 |
| Claude Code 自动记忆 | 索引行加主题文件，无时间过滤 | 已核实原文 | 不构成对标要求 |

结论：一级的做法（发生时间单列、可按它过滤）与成熟产品一致，没有多做的。

## 二、目标与非目标

**目标**

1. 记忆带业务发生时间 `occurred_at`：encode 产出自动取会话段的事件时间，显式写入可选带。
2. `MemoryDto` 带 `occurred_at`，`memory_search` 命中、`memory_get` 等读面都看得到。
3. `since` / `until`（含查询改写的 `TIME:` 窗）改成按发生时间过滤。
4. 评测 `--qa-context-date` 的日期源改为直接读列，指针回溯退役。

**非目标**

- 不动任何 prompt，不从正文抽显式日期（「上周上线了 X」记的是被告知的时间）。
- 不做二级：有效期、失效边、`?at=` 的业务时间。as-of 的 `?at=` 原样保留——它答的是「系统在 T 时刻记了什么」，与业务时间正交。
- 不回填存量缺值行。
- 不动 WebUI、`memory view`、`memory profile` 的日期（注入面要单独过行为门）。
- 不加排序键，不建索引，不加 CLI 旗标（`memory add` 现无 `--trigger-at`，`memory search` 现无 `--since`）。

## 三、设计

### 3.1 语义与不变量

- **`occurred_at` = 这条记忆所述的事发生（或被得知）的时刻**，RFC3339 UTC Z 定宽串，与 `created_at` 同形。
- `NewMemory.occurred_at: Option<String>`：`Some` = 设值（写入前归一）；`None` = 缺省——**插入取创建时刻，更新保留旧值**。
- 读出面恒有值：库里为空时回落 `created_at`。
- 时间谓词统一写成 `COALESCE(occurred_at, created_at)`，两种方言都支持，不新增方言分支。
- 归一单点 `normalize_occurred_at`（`crates/lingtai-store/src/backend/validators.rs`，与 `normalize_trigger_at` 同族同形）。`MemoryService::add`（`crates/lingtai-memory/src/service.rs`）里与 `expires_at` / `trigger_at` 并列成第三个归一块，覆盖 direct、rest、dream、upsert 的 create 分支；编辑面（PATCH、upsert 的 update 分支）在 handler 归一，沿「update 路径 store 不再归一」的既有口径。非法形态 400 / Invalid，不校验必须未来或过去。

### 3.2 存储与迁移

| 项 | 内容 |
|---|---|
| 列 | `memories.occurred_at`：SQLite `TEXT`，PG `TIMESTAMPTZ`，可空 |
| 版本 | SQLite v28（`migrate_v28`）、PG v29（`MIGRATE_V29`）；`column_exists` 守卫幂等；纯加列、零回填；建表全形同步带列 |
| 插入 | 两后端 `add_memory` 的 INSERT 加一列，值 `COALESCE(?新值, ?created_at)` |
| 更新 | 两后端 `update_memory` 的 UPDATE 加一段 `occurred_at = COALESCE(?新值, occurred_at)`。不新增 store 契约方法 |
| 读出 | `MEMORY_COLS` 尾部加列（两后端各一个常量）；`row_to_memory` 缺值回落 `created_at` |
| 版本快照 | `memory_snapshot_json` 加第 13 键；`SnapshotRow`（rollback 解析）加可空字段，rollback 的 UPDATE 写 `COALESCE(?快照值, occurred_at)`；`parse_snapshot_full`（as-of）缺键回落快照里的 `created_at` |
| 索引 | 不建 |

`Memory.occurred_at: String`，恒有值。

### 3.3 写入面

| 面 | `occurred_at` | 落点 |
|---|---|---|
| encode | 会话行的 `at`（`parse_items` 加一个入参） | `crates/lingtai-dream/src/encode.rs` |
| upgrade | 簇成员里最早的一个 | `crates/lingtai-dream/src/upgrade.rs` 的 `build_proposal` |
| promote（复制、泛化） | 继承原件 | `crates/lingtai-dream/src/promote.rs` 两处 |
| audit 的更正条 | 继承被更正的旧条（讲的是同一件事） | `crates/lingtai-dream/src/audit_pass.rs` |
| `memory_edit` / `memory_deprecate` 的提案行 | 继承目标原件（讲的是同一件事） | `crates/lingtai-store/src/sqlite/memories.rs`、`src/pg/memories.rs` 的 `propose_memory_edit` / `propose_memory_deprecation` |
| profile | 不设 | `crates/lingtai-dream/src/profile.rs` |
| REST `POST /api/memories`、MCP `memory_add` | 可选键 `occurred_at`（additive）；`memory_add` 拆分抽取出的每一条继承请求值 | `MemoryAddRequest`、`MemoryAddParams`（`crates/lingtai-mcp/src/lib.rs`，两面单源）；`crates/lingtai-mcp/src/direct.rs` 两处 |
| PATCH | 可选键；传 = 归一设值，不传 = 保留 | `PatchMemoryRequest`（`crates/lingtai-server/src/api/memories.rs`） |
| upsert-by-source | 可选键；update 分支不传保旧，create 分支不争取创建时刻 | `UpsertBySourceRequest` |
| 导出、镜像导入 | frontmatter 加 `occurred_at:` 键，**仅当发生时间 ≠ 创建时间时写**；镜像解析读回，经 upsert 请求透传；他牌导入格式不设 | `crates/lingtai-store/src/export.rs`；`crates/lingtai-cli/src/cli/commands/memories/import_mem/{parsers.rs,mod.rs}` |

### 3.4 读出面

`MemoryDto` 加 `occurred_at`（恒在，不 skip）。两处 `to_dto`（`crates/lingtai-mcp/src/direct.rs`、`crates/lingtai-server/src/api/mod.rs`）同步。`memory_search` 命中、`memory_get`、REST 列表与详情自动带上。交接单的 `memory_snapshots` 是客户端经读面组装后原样透传的 JSON，accept 不重建记忆行，不需改代码。

### 3.5 时间过滤换轴（甲）

| 落点 | 现状 | 改为 |
|---|---|---|
| `crates/lingtai-store/src/query_ir.rs`（列表下推，双方言共享 IR） | `created_at >= / <=` | `COALESCE(occurred_at, created_at) >= / <=` |
| `crates/lingtai-store/src/sqlite/retrieval.rs`（`knn_ranged`） | 同上 | 同上 |
| `crates/lingtai-store/src/pg/retrieval.rs`（`knn_ranged`、pg_search 下推） | `m.created_at` / `created_at` | 同上（带别名） |
| `crates/lingtai-search/src/engine.rs` 两处内存后过滤 | `range.contains_created(&m.created_at)` | `range.contains(&m.occurred_at)` |
| `crates/lingtai-types/src/query.rs` | `TimeRange::contains_created` | 改名 `contains`。实现本就是通用的定宽串比较；`crates/lingtai-server/src/feedback.rs` 两处对 `events.at` 的用法随改名，语义不变 |

查询改写的 `TIME:` 窗走同一个 `TimeRange`，自动跟随。时间过滤不在场时谓词不参与，结果零变化。`GET /api/transcripts` 的 `since` / `until` 作用在会话的 `at` 上，不动。

仓内唯一依赖创建时间语义的调用方是 eval bisect 的 memory 臂（`crates/lingtai-mcp/src/rest.rs` 的 `search_until_graded`）。它的播种走 REST save（`eval/seeding.rs`）、不带发生时间，回落后读数不变。

### 3.6 评测的日期源

`--qa-context-date` 臂的日期从命中的 `occurred_at` 取日期面。`hit_event_dates` 与 `RestBackend::transcript_at`（仓内仅此一处使用）连同其测试一并删除。覆盖率只升不降：upgrade、promote 的产物带 `lt:e:` / `lt:promote:` 指针，指针回溯取不到日期，列取得到。

### 3.7 线协议与文档口径

- additive 键：`MemoryDto.occurred_at`；`memory_add`、REST save、PATCH、upsert 的 `occurred_at`；版本快照第 13 键。
- 语义变更（形状不变）：`since` / `until` 的口径由「`created_at` 闭区间」改为「发生时间闭区间，缺值回落创建时间」。`memory_add`、`memory_search` 的工具描述随改——面向模型的文本，过行为门 C。
- 记入 `docs/frozen-contracts.md`：additive 键条目与这条语义变更条目。

## 四、涟漪清单

**生产代码**

| crate | 文件 | 动作 |
|---|---|---|
| types | `src/model.rs` | `Memory.occurred_at: String`；`NewMemory.occurred_at: Option<String>` |
| types | `src/query.rs` | `contains_created` → `contains`；`TimeRange` 文档 |
| store | `src/sqlite/migrations.rs`、`src/sqlite/mod.rs` | `migrate_v28`、DDL 基线；`SQLITE_SCHEMA_VERSION` 27 → 28 |
| store | `src/pg/migrations.rs`、`src/pg/mod.rs` | `MIGRATE_V29`、建表全形、自愈探针；`PG_SCHEMA_VERSION` 28 → 29 |
| store | `src/sqlite/memories.rs`、`src/pg/memories.rs` | `MEMORY_COLS`、INSERT、UPDATE、rollback UPDATE、`row_to_memory`、`memory_snapshot_json`、`SnapshotRow`、`parse_snapshot_full`；两处提案行继承目标原件的发生时间 |
| store | `src/query_ir.rs`、`src/sqlite/retrieval.rs`、`src/pg/retrieval.rs` | §3.5 谓词 |
| store | `src/backend/validators.rs` | `normalize_occurred_at` |
| store | `src/backend/{trait_def.rs,search_contract.rs}`、`src/sqlite/memories.rs` 的列表文档 | 注释口径 |
| store | `src/export.rs` | frontmatter `occurred_at:` |
| memory | `src/service.rs` | `add` 的第三个归一块 |
| search | `src/engine.rs` | 两处后过滤换字段 |
| dream | `src/{encode.rs,upgrade.rs,promote.rs,audit_pass.rs,profile.rs}` | §3.3 |
| mcp | `src/lib.rs`、`src/direct.rs` | DTO 键；`MemoryAddRequest` / `MemoryAddParams` 键；`memory_add`、`memory_search` 描述；两处构造；`to_dto` |
| mcp | `src/rest.rs` | 删 `transcript_at`；`search_until_graded` 注释 |
| server | `src/api/mod.rs`、`src/api/memories.rs` | `to_dto`；PATCH、upsert 的请求体与合并段 |
| server | `src/feedback.rs` | 改名随动 |
| server | `src/api/users.rs` | 用户数据导出的 `memory_jsonl` 加 `occurred_at` 字段 |
| cli | `src/cli/commands/memories/import_mem/{parsers.rs,mod.rs}` | 镜像格式读回与透传 |
| cli | `src/cli/commands/eval/{qa.rs,mod.rs}` | §3.6 |

**测试**

字面量构造点随编译器补字段：`Memory { … }` 约 55 处（store 5 / memory 2 / search 1 / graph 10 / dream 17 / mcp 1 / server 3 / cli 16）；`NewMemory { … }` 生产代码 17 处、测试与夹具约 34 处；`MemoryAddRequest { … }` 约 28 处（生产 2 处：`memory_add` 的请求组装、CLI `memory add`；其余是测试与 eval 播种）。专项：

| 面 | 内容 |
|---|---|
| 双后端矩阵 | 插入缺省、显式设值、更新保留、更新设值、读回退；快照 13 键往返与旧 12 键快照回退；rollback 还原 |
| 时间过滤 | `since` / `until` 命中「发生时间在窗内、创建时间在窗外」的行；缺值行按创建时间命中；列表与检索两条路 |
| 派生 | encode 取 `at`；upgrade 取最早；promote、audit 继承 |
| 写入面 | save、PATCH、upsert 的键：设值、非法 400、不传保留；两处 `to_dto` 键守卫 |
| 导出导入 | `occurred_at:` 往返；发生时间 = 创建时间时不写该行 |
| 改名与改写随动 | `crates/lingtai-store/src/sqlite/tests/schema_status.rs` 的「12 键全行往返」；`crates/lingtai-store/src/backend/tests.rs`；`crates/lingtai-search/src/engine.rs` 内嵌测试；eval 的 `qa_context_date_*` 三例；`crates/lingtai-mcp/src/rest.rs` 的 `transcript_at_maps_endpoint_states` |

**文档**

| 文件 | 动作 |
|---|---|
| `docs/api.md`、`docs/api.zh-CN.md` | DTO 键；save、PATCH、upsert 请求体键；`since` / `until` 口径（列表与检索两处）；as-of 快照键说明；`memory_add`、`memory_search` 条目 |
| `docs/architecture.md`、`docs/architecture.zh-CN.md` | 数据模型列；迁移账 v28（PG v29）与头部版本区间；版本快照 13 键；自愈清单；Graphiti 对标段改成「已落单边 `occurred_at`，有效期 / 失效边仍递延」 |
| `docs/deployment.md`、`docs/deployment.zh-CN.md` | 当前 schema 版本行（SQLite 27 / PG 28 → 28 / 29） |
| `docs/frozen-contracts.md`、`docs/frozen-contracts.zh-CN.md` | additive 键条目；`since` / `until` 语义变更条目 |
| `docs/testing.md`、`docs/testing.zh-CN.md` | `--qa-context-date` 日期源改列；本批行为门读数 |
| `docs/milestones.md`、`docs/milestones.zh-CN.md` | 新增条目 |
| `docs/specs/README.md`、总账 | 登记与状态 |
| `scripts/accept-m3.sh` | 段 C 剔除键加 `occurred_at`（DTO 多一键） |

**不在清单内**：`config*.toml`（无新配置键）、`integrations/`（`CLAUDE-memory.md` 只提到 `trigger_at`，本批不补 `occurred_at` 写入指引——接入物改动须单独过行为门，记为欠账）、`static/`、`CLAUDE.md`、`README*.md`；`crates/lingtai-cli/src/cli/commands/pull.rs`（离线文件树的 frontmatter 只带 `modified_at`，该命令由批 H 退役）。

## 五、验证与行为门

- 四门与全量门 `scripts/test-all.sh`（串行）。不改 `static/`，不跑 `scripts/ui-verify.sh`。
- **行为门 A（上下文带日期，真模型）**：LoCoMo `--sow pipeline` 臂（会话带显式事件时间，encode 后发生时间早于创建时间），同一库上 `--qa-context-date` 开与关各 3 次采样。通过线：temporal 分项均值增量 ≥ +2 点且同向对占比 S > 1/2（S =（开臂高于关臂的两两对数 + 平局 × 0.5）/（开臂次数 × 关臂次数）；效应为真时 S 的期望约 0.80、无效应时 0.50，与采样数无关）；QA 总分均值不低于基线 −1 点。同时报带日期命中的占比、逐题配对表（两臂按题聚合的正确率与翻转的题），以及「每次开臂都高于关臂均值」这条更强的旁证。**边界处置（预先约定）**：均值增量落在 [+1, +2)，或 S ≤ 1/2——不判不通过，先向用户申请追加 3 对采样（到 6×6），之后用全部样本按两条通过线重判，两轮读数都报（3×3 采样下单次得分的标准误约 2.6 个点，不追加就判会把真效应误杀或把噪声放行）。若单次采样成本允许，可以直接跑 6×6。**执行时的改判（2026-12-13，用户裁定，R-J-19）**：本条原写的母库建不出来——生产 encode prompt 在 LoCoMo 上逐段 `[]`（docs/testing.md §2.1 的 M91 一节），且这份 `locomo10.json` 没有逐轮时间戳。实际按评测侧替代配方跑（派生逐轮时间戳的数据集 + 评测专用域适配 encode prompt + `retention_days = 0`，不动产品代码），读数作参照、通过线不变，直接 6×6；读数在 docs/testing.md §2.6。
- **行为门 B（检索可见性）**：同一个 pipeline 播种库复制两份，一份把 `occurred_at` 置空（即换轴前的语义）。
  - **B-1**：查询改写**关闭**的配置下，时间过滤不在场的查询逐条结果相同（查询改写是温度 0.2 的 LLM 调用，开着时两臂的关键词采样本身就会不同，逐条比对不可达）。**执行时的改判（2026-12-13，R-J-20）**：这条通过线以「检索逐条可复现」为前提，现行引擎不满足（尾部位次跨进程、跨次本就不同，见 §七）。判「不适用（仪器限制）」，放行依据是组内底噪对照、分值逐条比对、读码普查与 B-2 聚合读数四条独立证据（§八）。
  - **B-2**：非时间限定查询的 r@5 / r@20 / MRR 各跑 3 次，只报原始读数与同臂三次的离散度，由人判，不设数值带。
  - **B-3**：查询改写出 `TIME:` 窗的查询分绝对窗与相对窗两段。绝对窗报读数加健全性线：换轴前的副本（`occurred_at` 置空）r@5 / r@20 ≈ 0（旧轴按创建时间过滤，对绝对窗是盲的），换轴后的副本两者都 > 0（否则接线或数据有问题，停下查）；另跑一个参照臂（换轴后的副本、查询改写关闭，即同一问题集不带时间过滤），报两者之比作为带窗后保留了多少，由人判，不设固定比例。相对窗的落差如实报读数并写明成因（见 §七）。
- **行为门 C（工具描述）**：无头 `claude -p` 接 MCP，各 5 次采样。(1) 用户口述一件过去的事，看 Agent 是否带 `occurred_at` 写入，通过线 ≥ 4/5 且日期正确；(2) 用户问某件事是什么时候，看回答里的日期，通过线 ≥ 4/5 与命中 `occurred_at` 一致；这一场景换一个独立库（与 (1) 共库时，回答里的日期可能来自 (1) 写入的正文而不是 `occurred_at` 键）。时间限定检索里 Agent 是否传 `since` / `until` 只记读数，不作通过线（查询改写在服务端兜底）。**执行时的改判（2026-12-13，R-J-21）**：第一场景的每份采样各用全新的空库与独立端口——共库时第二份起 Agent 会先 `memory_search` 命中前一份的行而不再写入，量到的是去重行为而不是工具描述。读数在 docs/testing.md §2.6。
- 终扫 grep 面（生产代码与现行文档应为零命中，历史记档除外）：`contains_created`、`created_at 闭区间`、`closed interval on created_at`、`hit_event_dates`、`transcript_at`。

## 六、裁定

| 编号 | 裁定 |
|---|---|
| R-J-1 | 字段名 `occurred_at`（用户定） |
| R-J-2 | 时间过滤换轴取甲：现有 `since` / `until` 改按发生时间，不另加参数对 |
| R-J-3 | 缺值回落 `created_at`：插入缺省、读出回退、谓词 `COALESCE`；不回填 |
| R-J-4 | `Some` 设值、`None` 缺省（插入取创建时刻、更新保留）；不新增 store 契约方法 |
| R-J-5 | 派生规则：encode = 会话行 `at`；upgrade = 簇成员最早；promote、audit 继承；profile 不设 |
| R-J-6 | `occurred_at` 进版本快照（第 13 键），rollback 随内容字段还原，as-of 从快照取 |
| R-J-7 | 一级不动 prompt，不从正文抽日期 |
| R-J-8 | as-of 的 `?at=` 保留不动 |
| R-J-9 | 评测 `--qa-context-date` 日期源改列，指针回溯退役 |
| R-J-10 | 导出仅在发生时间 ≠ 创建时间时写 `occurred_at:` |
| R-J-11 | WebUI 与注入目录面的日期不在本批 |
| R-J-12 | 日期面按 UTC（系统无用户时区） |
| R-J-13 | `memory_edit` / `memory_deprecate` 的提案行继承目标原件的 `occurred_at` |
| R-J-14 | 行为门 B 三段口径：B-1 在查询改写关的配置下逐条比对；B-2 只报读数与离散度、由人判；B-3 对绝对时间窗只设健全性线（换轴前 ≈ 0、换轴后 > 0）并报参照臂之比、由人判，相对窗落差记读数（§五） |
| R-J-15 | 行为门 A 的边界处置：边界结果先追加采样到 6×6 再判（§五） |
| R-J-16 | 行为门 C 的第二场景用独立库（§五） |
| R-J-17 | PG 测试库：批 J 把 schema 升到 v29，与仍在 v28 的在飞分支互斥（双向都会被打红）；缺省给批 J 建三张私有测试库，**须用户裁定后开工** |
| R-J-18 | 行为门 A 的「同向」取同向对占比 S > 1/2：期望随采样数稳定；不取「每次开臂都高于关臂均值」——那是对样本数取合取，追加采样反而更难过（§五） |
| R-J-19 | 行为门 A 的母库按评测侧替代配方（用户裁定）：plan 写的母库前提在 LoCoMo 上不成立；派生逐轮时间戳的数据集、评测专用域适配 encode prompt、`retention_days = 0` 三个评测侧器件，不动产品代码；读数作参照、通过线不变，直接 6×6（§五） |
| R-J-20 | 行为门 B-1 判「不适用（仪器限制）」：字面通过线以检索逐条可复现为前提，现行引擎不满足；放行依据是四条独立证据，不是字面读数（§五、§八） |
| R-J-21 | 行为门 C 的第一场景每份采样用全新的空库与独立端口（§五） |
| R-J-22 | PG 测试库走私有库（R-J-17 的落地，用户裁定）：`lingtai_j` / `lingtai_jpg` / `lingtai_jage` / `lingtai_jrestore`，共享三库不动，收官删库 |
| R-J-23 | 终审 Minor 8 / 9（`occurred_dt` 对不可解析输入静默回落、亚 µs 输入无跨后端钉）记欠账、不在本批：两处都不是本批引入的可达行为差异（§七） |

## 七、已知边界与欠账

**已知边界**

- 旧版本库升级须重建（既有裁定）。经 data-only 拷贝、旧备份还原、旧导出导入进来的行没有发生时间，回落创建时间，日期 = 入库日。**eval 老库用拷贝手法带过来时，`--qa-context-date` 臂读到的是常数日期**，行为门必须用新二进制重新播种。
- hook 整会话采集的行，`at` 是会话结束时刻（服务端墙钟）；长会话的发生时间偏晚。
- 一级记的是「被告知的时间」。正文写了显式日期而与告知时间不同的，不在一级范围。
- `COALESCE` 谓词不走单列索引。pg_search 路上的时间条件大概率不再下推进段扫描，改为取出后过滤（推断，未实测）；功能不变。
- 带 `since` / `until` 的调用，对「带发生时间且与创建时间不同」的行，结果与换轴前不同。这是本批的目的，对调用方是语义变更。
- 相对时间窗在换轴后会对回填语料筛空：查询改写把「最近」「上个月」按服务端当前时刻换算成绝对窗，而回填会话的发生时间可能在几个月前；这类问题的命中减少是换轴的直接后果（换轴前这些窗作用在入库日上，只是恰好不筛空）。评测语料的事件时间离当前日期越远，这一效应越大——行为门 B-3 因此只对绝对时间窗判通过线。（行为门 B-3 的读数：相对窗带窗后 r@5 保留 17%、r@20 保留 24%，n=7；绝对窗问题从旧轴的 r@5 0.04 升到 0.96，高于不带过滤的 0.72。见 docs/testing.md §2.6。）
- **检索结果的尾部位次跨进程、跨次不可复现**（批前既有，行为门 B-1 查出）：排序只比分值、不带平局裁决；融合分的精确平局（`1/(60+r)`）再乘按毫秒连算的时效项（取异步回写的 `last_accessed_at`），先后取决于各条记忆上次被命中的时刻；纯 BM25 形态下 tantivy 原始分在不同进程间还差在浮点末位上（怀疑成因是段布局，未核实）。任意两个进程之间，20 个命中的清单有差异的题在混合检索缺省配置下占 18%–43%（多为尾部相邻位次互换，前五位不同的约 2%），纯 BM25 下占 5%–10%；前五位与聚合读数基本不受影响。
- **查询改写器的两处既有观察**（行为门 B-3 查出，非本批）：「by ⟨日期⟩」「as of ⟨日期⟩」句式可能给出倒挂窗，被 `TimeRange::from_rewrite_pair` 按倒挂弃档（fail-open），检索实际不带时间过滤；在应当出窗的问题上，每遍有 2.8%–4.5% 没出窗（246 题三遍实测）。
- `memory_edit` / `memory_deprecate` 提案行的发生时间取自目标原件；目标本身是缺值行（旧备份还原）时随回落值。
- 精排的日期段、cross_check、StaleBench 仍按 `lt:t:` 指针回溯取事件日期（见欠账）：`--qa-context-date` 改读列之后，这几处与 QA 上下文的日期源不再同源；指针取不到日期的产物（upgrade、promote）在这几处仍然没有日期。

**欠账候选（各记触发条件）**

- **正文事件时间抽取**：让 encode 或后置 pass 读出「上周上线了 X」里的真实日期。触发条件：行为门 A 的错例里「被告知时间 ≠ 事件时间」是主要错因。
- **二级：有效期与失效边**（对标 Graphiti 的 `invalid_at`）。触发条件：一级读数达标，且 StaleBench 同槽位判定召回（现约 0.33）够用。
- **WebUI 显示发生时间；`memory view` / `memory profile` 的日期换成发生时间**。触发条件：用户提出；注入面单独过行为门。（附带：`crates/lingtai-server/static/js/memories.js` 的「创建」列渲染 `MemoryDto` 没有的 `created_at` 键，恒显示「—」，批前既有。）
- **cross_check、StaleBench、精排日期段（`SearchEngine::event_date_of`）的事件日期解析改读列**（现在仍走指针回溯，prompt 邻接面）。触发条件：下一次动 encode 的 cross_check 或精排日期段。
- **`integrations/claude-code/CLAUDE-memory.md` 补 `occurred_at` 写入指引**（用户提到日期或可换算的相对时间时带上）。触发条件：用户提出；接入物改动须单独过行为门。
- **评测的查询改写器注入与语料对齐的当前时刻**（让相对时间窗落在语料的时间范围内）。触发条件：相对时间窗的检索成为评测或真实使用中的实际问题；属 prompt 邻接面。
- **检索平局裁决稳定化**（排序键加确定性次键）：让逐条比对检索结果的评测与回归可达。触发条件：用户提出，或再一次需要行为门 B-1 这类逐条比对。
- **查询改写的 `TIME:` 协议对单侧窗的约束**（「by / as of + 日期」应产出只含上界的窗；提高出窗稳定性）。触发条件：下一次动改写 prompt 或 `TIME:` 协议；属 prompt 邻接面。
- **`occurred_dt` 对不可解析输入静默回落、亚 µs 输入无跨后端钉**（R-J-23）。触发条件：出现绕过门面直调 `add_memory` 的调用方，或动 store 的时间解析。
- **`scripts/accept-m3.sh` 播种一条显式发生时间的行参与段 C 的逐字段 diff**（`occurred_at` 现在不在比对字段里）。触发条件：下一次动验收脚本。

## 八、收口记档（2026-12-13）

**执行形态**：SDD（实现者 → 任务级评审 → 整分支终审），分支 `occam-j-occurred-at`，分支点 main `0abb4439`。Task 0（工作树、私有测试库、基线）与 Task 8（真模型行为门、全量门、验收脚本、终扫）由控制者执行；Task 1–7 各由一个实现者完成并过任务级评审（Task 7 一轮修复）；整分支终审后一笔清理提交并过定向复审。

**提交序列**（相对分支点）：`4ad0fd0f` 存储列与迁移 → `bcb35510` 写入面 → `25ac7177` dream 派生 → `c9504219` `since` / `until` 换轴 → `7fbc053e` 导出 → `227ee26d` 评测日期源 → `add3ec83` 工具描述与板块文档 → `09af2f7d` Task 7 评审修复 → `20d5077e` 终审清理 → `17ce680a` spec 改判记档 → `46a0de67` 合并 main（会话结束 hook 批次合入后的主干，一处冲突）→ `256aef78` 行为门读数记档 → `add8042e` 收口记档（本节）→ 合入本地 main，合并提交 `68146600`（`--no-ff`，见下文「合入」）。

**执行中的改判**（均已落回上文正文）：

1. **行为门 A 的母库口径**（R-J-19）。plan 写的母库（LoCoMo `--sow pipeline` + 生产 encode prompt）建不出来，两处前提都不成立：生产 encode prompt 在生活化语料上逐段 `[]`（docs/testing.md §2.1 的 M91 一节，起草时漏引）；这份 `locomo10.json` 没有逐轮 `timestamp`，评测管线对缺时间的轮次用合成序列，encode 产物即使有，发生时间也对不上题目问的日期。历史「+3.1 点」的读数出自自举语料（8 个 Claude Code 会话、temporal 仅 65 题且单次跑），起草时把两份语料的前提混在了一起。改用评测侧三个器件（不动产品代码）后由用户裁定：读数作参照、通过线不变，直接 6×6。
2. **行为门 C 的第一场景每份采样用全新的空库**（R-J-21）。共库时第二份起 Agent 先 `memory_search` 命中前一份的行而不再 `memory_add`，量到的是去重行为。
3. **行为门 B-1 判「不适用（仪器限制）」**（R-J-20）。字面通过线以检索逐条可复现为前提，现行引擎不满足。放行依据是四条独立证据：同臂底噪对照（平衡设计下跨臂与同臂配对的差异题数没有差别；第一批临时加跑的纯 BM25 对照偏高约 18 题、没有重现，读数表里如实保留）、逐条分值比对（两臂共有命中的融合分 98.95% 相等，其余只差在浮点末位或方向均衡）、读码普查（检索与排序只在进行时间过滤时读 `occurred_at`）、B-2 的聚合读数（两臂均值差 ≤ 0.04pp）。读数在 docs/testing.md §2.6。
4. **PG 测试库走私有四库**（R-J-22，R-J-17 的落地，用户裁定）：共享三库一行不动。
5. Task 2 的请求键加位让 24 处 `MemoryAddRequest` / `MemoryAddParams` 构造点要补 `occurred_at: None`（22 测试 + 2 生产：`cli/commands/memories/add.rs`、`eval/seeding.rs`），任务书漏列；CLI 面不加旗标。
6. Task 6 连带删除 `TranscriptView.at` 字段（`transcript_at` 删后无读取方；仅 Deserialize 的私有结构体）。
7. Task 7 评审一轮修复：权威 DDL 新末列行的尾逗号（两语）与中文工具表 `memory_add` 行缺 `occurred_at` 语义句，都是 plan 原文的缺口。
8. 终审修复任务书的一处 Rust 原始字符串字面量引号计数有误（发出的 JSON 未闭合），实现者改写后经复审确认；任务书里的文档正文由控制者逐字起草、实现者照抄。

**评审轨迹**：Task 1–7 的任务级评审全部过审（Task 1–4 各 Minor 3、Task 5–6 各 Minor 2，Critical / Important 均为 0；Task 7 Needs fixes → 一轮修复后过审：Important 2 + Minor 1，均 plan-mandated）。整分支终审（`0abb4439..09af2f7d`）Critical 0 / Important 4 / Minor 12：14 条在 `20d5077e` 收掉并经定向复审确认全部解决（`src/` 下产品代码零改动，唯一非注释改动是 `memory_search` 的 `description` 一行文案），Minor 8 / 9 记欠账（R-J-23）。任务评审的 Minor 中三条转进了终审修复波（`TimeRange` rustdoc 行数、`promote.rs` L2 继承断言收紧、`dto_json` 文档补回一句），其余记档未动。

**读数**：

| 验证 | 结果 |
|---|---|
| 全量门 `scripts/test-all.sh`（批 J 代码尖端 `20d5077e`） | ALL PASS，2267 过 / 0 失败 / 0 忽略（100 组结果行），652 秒；PG 三路零 skip |
| 全量门（合并 main 后的整树 `46a0de67`） | ALL PASS，2362 过 / 0 失败 / 0 忽略（101 组结果行），842 秒 |
| 全量门（最终尖端 `add8042e`，即合并提交的树） | ALL PASS，2362 过 / 0 失败 / 0 忽略（101 组结果行），499 秒 |
| 验收 `scripts/accept-m3.sh`（`20d5077e`） | ALL PASS，PG 段启用、无 SKIP（宿主 libpq 18.6 对容器 PG 17 可用） |
| 验收 `scripts/accept-m3.sh`（最终尖端 `add8042e`） | ALL PASS，exit 0，PG 段启用、无 SKIP |
| 终扫（七条 + 两条附加） | 零命中；合并 main 后复扫仍零 |
| 行为门 A | 三条通过线全过：cat2 +4.12pp（线 ≥ +2.00）、S = 1.00（36 / 36，线 > 1/2）、QA +1.80pp（线 ≥ −1.00）；母库是评测侧替代配方（R-J-19），读数作参照 |
| 行为门 B | B-1 不适用（仪器限制）；B-2 只报读数、两臂均值差 ≤ 0.04pp；B-3 两条健全性线成立，绝对窗 r@5 从旧轴的 0.04 到 0.96 |
| 行为门 C | C1 5 / 5、C2 5 / 5 通过；c3、c4 只报读数 |

逐门读数表在 docs/testing.md §2.6。

**与主干对齐后的整树**：`46a0de67` 把 main（`5551b8b3`，比分支点多 46 笔——会话结束 hook 批次）合进本分支。唯一冲突是 `docs/specs/README.md` 的两行状态；main 侧没有新增 `NewMemory {` / `MemoryDto {` 字面量，字段加位不产生语义冲突。`46a0de67` 上的全量门 ALL PASS——2362 过 / 0 失败 / 0 忽略（101 组结果行），842 秒；逐目标对 main 侧的合并点日志只多出本批的 23 个用例与 1 个目标，`crates/` 下本批的改动（116 文件、3133 行）与合并前逐行相同。`46a0de67` 之后只有文档提交；最终尖端 `add8042e` 上的复跑：全量门 ALL PASS——2362 过 / 0 失败 / 0 忽略（101 组结果行），499 秒，验收 ALL PASS。

**合入**：用户 2026-12-13 裁定「合并main」。以 `--no-ff` 合入本地 main，合并提交 `68146600`（父 `5551b8b3` + `add8042e`），树与 `add8042e` 相同；未推送。

**挂账（不在本批，触发条件见 §七）**：检索平局裁决稳定化；查询改写 `TIME:` 协议对单侧窗的约束与出窗稳定性；`occurred_dt` 两处（R-J-23）；`accept-m3.sh` 播种显式发生时间的行参与 diff；WebUI「创建」列恒显示「—」（并入 WebUI 显示发生时间）；任务评审记档未动的小项（upsert update 与 PATCH 对 `occurred_at: ""` 是 400 而非视同缺席；引擎路与 pg_search 下推用例没有 NULL 回落行的直接断言；导出 frontmatter 键序无显式断言）。
