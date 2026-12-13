# 奥卡姆程序批 J 一级：业务发生时间 `occurred_at` 实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 给记忆加一列业务发生时间 `occurred_at`（encode 产物取会话段的事件时间，显式写入可选带），`MemoryDto` 带出该键让 Agent 看得到「这件事什么时候发生」，`since` / `until`（含查询改写的 `TIME:` 窗）改按发生时间过滤，评测 `--qa-context-date` 的日期源改读列。不动任何 prompt。

**Architecture:** 存储层加可空列（SQLite v28 / PG v29，纯加列零回填，`column_exists` / `IF NOT EXISTS` 守卫 + 自愈探针）。`NewMemory.occurred_at: Option<String>` 三态：`Some` = 设值，`None` = 缺省——插入取创建时刻、更新保留旧值（SQL `COALESCE(?新值, occurred_at)`，不新增 store 契约方法）；读出面 `Memory.occurred_at: String` 恒有值（库内 NULL 回落 `created_at`）。归一单点 `normalize_occurred_at`：写入门面 `MemoryService::add` 第三个归一块，PATCH 与 upsert 的 update 分支在 handler 归一。派生规则：encode = 会话行 `at`、upgrade = 簇成员最早、promote / audit / `memory_edit` / `memory_deprecate` 的提案行继承原件、profile 不设。时间谓词统一 `COALESCE(occurred_at, created_at)`，经 `query_ir` 两个共享常量落到列表下推、两后端 `knn_ranged`、pg_search 下推四处 SQL 与 `engine.rs` / `engine_stages.rs` 两处内存后过滤。导出镜像格式往返 `occurred_at:` 键；eval 删指针回溯。面向模型的工具描述改动过行为门。

**Tech Stack:** Rust 2024（workspace 12 crates，SQLite / PG 双后端等价矩阵）、axum、rmcp + schemars、rusqlite / sqlx、wiremock / tempfile 测试夹具、toml 配置、node 脚本（行为门探针与汇总）、无头 `claude -p`（行为门 C）。

**Spec:** `docs/specs/2026-12-13-occam-j-occurred-at.md`（总账 `docs/specs/2026-12-12-occam-program.md`）

## Global Constraints

- **基线与钉基线**：基线 = **批 A（`occam-a-retire-inert`）合入之后的本地 `main`**，也就是批 A 分支的尖端（批 A 已在 `7ef6344c` 带入了 `main`，尖端 = 「`main` 之上再加批 A」）。批 A 未合入不得开工（Task 0 Step 1 有确认步骤）。本 plan 的行号与「原文片段」按批 A 尖端 `7549f0ab` 核过（第 3 轮修订的只读核对树是 `/private/tmp/lt-occam-a-wt`）；尖端在合入前若再前进，一律以符号名或「原文片段」定位，行号只作粗导航。开工时钉基线：`rtk proxy git rev-parse main` 记作 `<BASE>`，工作树必须从当时的 `main` 建，并在新基线上重跑一遍文末「开工复核清单」（Task 0 Step 4 / Step 8）。
- 三态语义（spec R-J-3 / R-J-4）：`NewMemory.occurred_at` 的 `Some` = 写入前归一后设值；`None` = 插入取创建时刻（与 `created_at` 同值）、更新保留库内现值。库内缺值行（旧备份还原、旧导出导入、data-only 拷贝）读出回落 `created_at`，不回填。**不新增 store 契约方法。**
- 时间谓词的作用轴单源：`COALESCE(occurred_at, created_at)` 写在 `crates/lingtai-store/src/query_ir.rs` 的两个常量里，四处 SQL 下推与两处内存后过滤只引用常量或 `Memory.occurred_at`，不得散写字面量。双方言同式，不新增方言分支。
- 不动：任何 prompt；WebUI 与 `memory view` / `memory profile` 的日期；排序键；索引；CLI 旗标（`memory add` 不加 `--occurred-at`，`memory search` 不加 `--since`）；as-of 的 `?at=`（答的是「系统在 T 时刻记了什么」，原样保留）；`GET /api/transcripts` 的 `since` / `until`（作用在会话 `at` 上）；`lingtai pull`；从正文抽日期；评测改写器的时间锚（注入语料对齐的 now 属 prompt 邻接面）；二级（有效期 / 失效边）。
- 注释规范：新写的 rustdoc ≤ 3 行（是什么 + 非显然为什么）；新写的注释里不出现里程碑编号（不要写 M7、M33 这类编号）；深语义进 `docs/architecture.md`，代码留一行指针。注释、提交信息、文档用中文，标识符保持原文。**面向模型的协议文本用英文**（工具 `description` 属性串、新增参数文档）；既有的中文参数文档只改语义句、不整段改语言。
- lint 门：`cargo clippy --workspace --all-targets -- -D warnings` 与 `cargo fmt --all -- --check` 必须过（先跑 `cargo fmt --all`）。删代码后未使用的 `use`、夹具一并删——`--all-targets` 下测试代码的 dead_code 同样是红。
- 生产文件 < 2000 行；对外 pub trait ≤ 20 方法（本批零新增）。
- **PG 测试库的归属是开工必裁项**（Task 0 Step 2，请用户裁定）：15436 实例上共享的 `lingtai_tantivy` / `lingtai_test` / `lingtai_age` 三库版本账现为单行 28（2026-12-13 实测）。批 J 的二进制是 PG v29——连不上它们（最低版本拒绝门，不自动迁移）；把它们改到 29 之后，别的会话的 v28 二进制又连不上（前向降级守卫），而且它们跑 `pg_migrates_fresh_schema_and_reconnect_idempotent` 会把库重建回 28。两条路径都写全在 Task 1 Step 2：**路径 b（推荐，缺省）= 批 J 私有三库**，三路 DSN 改指私有库；**路径 a = 原地改账 + 时间窗约定**。裁定之前不得动任何一张库。
- 全量测试只能串行跑，且 15436 实例上不得同时有另一份全量或 PG 评测在跑（跨进程共享测试库会互相 truncate；宿主 load 高时慢用例会 IO 饥饿假死）；经 `scripts/test-all.sh` 跑时 PG / LDAP 容器未起是响亮红，不是降级。
- 结构性 git 事实（父指针、拓扑、分支祖先关系）用 `rtk proxy git …` 原始命令看。
- 每条 Bash 命令前缀（本机 `rtk`、`cargo`、`docker`、`node` 不在缺省 PATH）：
  `export PATH="/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"`
- 构建 / 测试一律设独立缓存目录：`export CARGO_TARGET_DIR=/private/tmp/lt-occam-j-target`（复用别的检出路径的缓存会跑旧二进制）。下文把这两行合记作 **`<ENV>`**。
- **带 PG 矩阵跑任何测试前先导出三路 DSN**（缺省未设 → PG 用例 skip-warn，等于没测）。取哪一组由 Task 0 Step 2 的裁定决定；下文把「`<ENV>` + 裁定那组 DSN 导出」合记作 **`<ENV+DSN>`**：

  ```bash
  # DSN-b（路径 b：批 J 私有库——Task 1 Step 2 建库之后的缺省组）
  export LINGTAI_TEST_PG_DSN=postgres://lingtai:lingtai@127.0.0.1:15436/lingtai_j \
         LINGTAI_TEST_PGSEARCH_DSN=postgres://lingtai:lingtai@127.0.0.1:15436/lingtai_jpg \
         LINGTAI_TEST_AGE_DSN=postgres://lingtai:lingtai@127.0.0.1:15436/lingtai_jage \
         LINGTAI_TEST_PG_RESTORE_DSN=postgres://lingtai:lingtai@127.0.0.1:15436/lingtai_jrestore
  ```

  ```bash
  # DSN-a（路径 a：共享三库——仅在 Task 0 Step 2 裁定走路径 a 时用）
  export LINGTAI_TEST_PG_DSN=postgres://lingtai:lingtai@127.0.0.1:15436/lingtai_tantivy \
         LINGTAI_TEST_PGSEARCH_DSN=postgres://lingtai:lingtai@127.0.0.1:15436/lingtai_test \
         LINGTAI_TEST_AGE_DSN=postgres://lingtai:lingtai@127.0.0.1:15436/lingtai_age
  ```

  shell 状态不跨命令保留——每条 Bash 命令都要把 `export` 重新贴在最前。`scripts/test-all.sh` 对三路 DSN 是 `${VAR:=缺省}`，预先导出的值优先，所以全量门走哪组也由这组导出决定。
- 真模型行为门（Task 8 的 A / B / C）**开跑前先向用户确认**（费用与小时级耗时），未获确认不得跑；读数要写明模型名。
- 合并与推送一律等用户发话。

---

### Task 0: 前置确认、必裁项、钉基线、工作树与文档落档

**Files:**
- 新建工作树：`/private/tmp/lt-occam-j-wt`，分支 `occam-j-occurred-at`，基线 = 批 A 合入后的本地 `main`（Step 4 钉下的 `<BASE>`）
- Copy: `docs/superpowers/plans/2026-12-13-occam-j-occurred-at.md`（本文件）、`docs/specs/2026-12-13-occam-j-occurred-at.md`——两份都已随批 J 的文档提交进了批 A 分支（`<BASE>` 上就有）；把主工作区副本覆盖过去只为核对一致（Step 5），不是落档
- 续写：SDD 账本 `/Users/hjx/workspace/lingtai/.superpowers/sdd/2026-12-13-occam-j-occurred-at/progress.md`（已存在，里面是规划与计划评审的裁定；Step 2 的裁定与 Step 4 的 `<BASE>` 追加成开工首条）

**Interfaces:**
- Produces: 后续所有任务的工作目录 `/private/tmp/lt-occam-j-wt`（下文记作 `<WT>`）；两项开工前提的书面结论——**PG 测试库路径（b / a）** 与 **基线 `<BASE>`**。

- [ ] **Step 1: 确认批 A 已合入本地 main**

```bash
export PATH="/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
cd /Users/hjx/workspace/lingtai
rtk proxy git log --oneline -8 main
```

Expected: `main` 最近的提交里能看到批 A 的合并（合并提交或 `refactor(dream): 退役 quality pass…`、`refactor(dream): 退役 decay pass…` 两笔在 `main` 的历史里）。看不到就停：向用户汇报「批 A 未合入，批 J 的基线不成立」，不要在有未合入分支的 `main` 上开工。

- [ ] **Step 2: 必裁项——15436 共享测试库的归属（请用户裁定；未裁定不得往下走）**

先只读核对实例现状与在飞进程：

```bash
export PATH="/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
PSQL=/opt/homebrew/opt/libpq/bin/psql
for db in lingtai_tantivy lingtai_test lingtai_age; do
  printf '%s: ' "$db"
  $PSQL "postgres://lingtai:lingtai@127.0.0.1:15436/$db" -Atc \
    "SELECT (SELECT count(*) FROM schema_migrations) || ' row(s), max=' \
        || (SELECT coalesce(max(version)::text, '-') FROM schema_migrations) \
        || ', occurred_at col=' || (SELECT count(*) FROM information_schema.columns \
        WHERE table_name = 'memories' AND column_name = 'occurred_at')"
done
pgrep -fl "cargo test|test-all\.sh|lingtai eval|lingtai serve" | grep -v pgrep \
  || echo "15436 上无在飞的测试 / 评测进程"
```

Expected: 三次都是 `1 row(s), max=28, occurred_at col=0`（2026-12-13 实测如此；若已是别的读数，先弄清是谁动的再继续）；末行要么是「无在飞」、要么列出别的会话的进程——列出了就先等它结束。把现状连同下面两条路径呈给用户裁定：

| 路径 | 做法 | 代价 |
|---|---|---|
| **b（推荐，缺省）** | 批 J 自建三张私有库 `lingtai_j` / `lingtai_jpg` / `lingtai_jage`（外加快照还原冒烟用的 `lingtai_jrestore`），三路 DSN 改指它们，收官删库（命名沿实例上历次里程碑私有库的 `<批>{,age,pg}` 惯例——仓内代码与脚本对这些库名零引用）。共享三库一行不动 | 建库 / 删库各一次（Task 1 Step 2 的路径 b 段，命令已写全）；`lingtai_noext` 与角色 `lingtai_ro` 仍是实例级共享物，只读使用、与版本账无关 |
| **a** | 共享三库原地改账到 29 + 加列，与在飞分支约定时间窗 | 时间窗内批 A、会话结束 hook 等 v28 分支都不能跑 PG 用例（撞前向降级守卫）；它们若跑了 `pg_migrates_fresh_schema_and_reconnect_idempotent`，会把 `lingtai_tantivy` 重建回 28，批 J 的 PG 用例全红 |

两条路径都躲不开的既有争用点：`crates/lingtai-cli/tests/bin_e2e.rs` 的 `cluster_roles_two_process_e2e` 固定自建自删 `lingtai_test_m49e`（库名不随 DSN 变）——与别的会话同时跑会互踩，靠本步与 Task 8 Step 7 的 `pgrep` 检查兜住。裁定结果（路径；走 a 时的起止时间窗）写进 SDD 账本首条，后面各步按它取 DSN 组。

- [ ] **Step 3: 确认 15436 上没有别的会话的全量 / PG 评测**

```bash
pgrep -fl "cargo test|test-all\.sh|lingtai eval|lingtai serve" | grep -v pgrep \
  || echo "无并行测试/评测进程"
```

Expected: `无并行测试/评测进程`。`pgrep -f` 会连带命中承载本条命令的 shell（命令行里含同样的词），所以用 `grep -v pgrep` 把自身滤掉；有别的输出就等它结束——全量与 PG 评测跨进程共享实例会互相 truncate / 争守卫锁，串行是仓库铁则。

- [ ] **Step 4: 钉基线并建工作树**

```bash
export PATH="/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
cd /Users/hjx/workspace/lingtai
rtk proxy git rev-parse main                    # 读数记作 <BASE>，写进 SDD 账本
rtk proxy git worktree list
git worktree add /private/tmp/lt-occam-j-wt -b occam-j-occurred-at main
rtk proxy git -C /private/tmp/lt-occam-j-wt rev-parse HEAD
```

Expected: 末行输出等于 `<BASE>`；`worktree list` 里若已有 `/private/tmp/lt-occam-j-wt`（上一轮开工的残留），先 `git worktree remove` 再建。

- [ ] **Step 5: 核对工作树里的在飞文档与主工作区副本一致**

批 J 的 spec 与本 plan 已随批 J 的文档提交进了批 A 分支，`<BASE>` 上两份都在。把主工作区（可能更新过）的副本覆盖过去再比对：

```bash
cd /Users/hjx/workspace/lingtai
cp docs/superpowers/plans/2026-12-13-occam-j-occurred-at.md /private/tmp/lt-occam-j-wt/docs/superpowers/plans/
cp docs/specs/2026-12-13-occam-j-occurred-at.md /private/tmp/lt-occam-j-wt/docs/specs/
git -C /private/tmp/lt-occam-j-wt status --short
```

Expected：两条 `cp` 之后 `git status --short` **无改动**——主工作区副本与 `<BASE>` 上已提交的版本一致，正常。有改动说明副本与已提交版本不一致：**停下查**是哪一边新（主工作区是修订过但没进批 A 分支的版本，还是分支上有更新的裁定），向用户汇报后再定以哪份为准，不要自己挑一份往下做。

- [ ] **Step 6: 有改动才提交**

Step 5 无改动就跳过本步。查清并经用户确认以主工作区副本为准之后才提交：

```bash
cd /private/tmp/lt-occam-j-wt
git add docs/superpowers/plans/2026-12-13-occam-j-occurred-at.md docs/specs/2026-12-13-occam-j-occurred-at.md
git commit -m "docs: 批 J spec 与实施计划同步到工作树"
```

- [ ] **Step 7: 确认基线可编译**

```bash
<ENV>
cd /private/tmp/lt-occam-j-wt
cargo build --workspace
```

Expected: 结束行 `Finished`，无 error。首次全量编译较慢（新缓存目录）。

- [ ] **Step 8: 在新基线上过一遍文末「开工复核清单」**

逐条执行文末清单里的核对命令；与 plan 断言不符的，先改 plan 对应步骤再开工（防返工规约第一条）。本 plan 的行号按批 A 尖端 `7549f0ab` 写（`<BASE>` 的预期值）——`<BASE>` 若已领先它，先 `rtk proxy git diff --stat 7549f0ab <BASE>` 看 plan 涉及的文件有没有再动：动过的文件按符号名或「原文片段」重新定位，行号作废。

---

### Task 1: 存储层——列、迁移、读写回落与版本快照

给 `memories` 加可空列 `occurred_at`（SQLite `TEXT` / PG `TIMESTAMPTZ`），版本 SQLite 27 → 28、PG 28 → 29；`Memory` / `NewMemory` 加字段并全仓补齐字面量；两后端 INSERT / UPDATE / rollback 写入该列，`row_to_memory` 缺值回落 `created_at`；版本快照加第 13 键。本任务结束时派生规则与写入面还没接（encode 等仍传 `None` = 行为零漂移），这些在 Task 2 / Task 3 接；四处提案行字面量先填 `None`，Task 2 Step 5 改成继承目标原件（R-J-13）。

**Files:**
- Modify: `crates/lingtai-types/src/model.rs`（`Memory`、`NewMemory`、`impl Default for NewMemory`）
- Modify: `crates/lingtai-store/src/sqlite/mod.rs`（`SQLITE_SCHEMA_VERSION` 及其文档）
- Modify: `crates/lingtai-store/src/sqlite/migrations.rs`（`DDL`、新增 `migrate_v28`、新库调用、自愈分支）
- Modify: `crates/lingtai-store/src/sqlite/memories.rs`（`update_memory`、`rollback_memory`、`MEMORY_COLS`、`insert_memory_row`、`memory_snapshot_json`、`SnapshotRow`、`parse_snapshot_full`、`row_to_memory`）
- Modify: `crates/lingtai-store/src/pg/mod.rs`（`PG_SCHEMA_VERSION` 及其文档）
- Modify: `crates/lingtai-store/src/pg/migrations.rs`（`MIGRATE_V1`、新增 `MIGRATE_V29`、基线序列、`migrate` 自愈分支）
- Modify: `crates/lingtai-store/src/pg/memories.rs`（`add_memory`、`update_memory`、`rollback_memory`、`MEMORY_COLS`、`insert_memory_tx`、`row_to_memory`、新增 `occurred_dt`）
- Modify（全仓字面量补字段）: 见 Step 6 清单
- Modify: `scripts/accept-m3.sh`（段 C 逐字段 diff 的剔除键）
- Test: `crates/lingtai-store/src/dual_tests/occurred_at.rs`（新建）、`crates/lingtai-store/src/dual_tests/mod.rs`（登记模块）、`crates/lingtai-store/src/dual_tests/migrations.rs`、`crates/lingtai-store/src/sqlite/tests/memories.rs`、`crates/lingtai-store/src/sqlite/tests/schema_status.rs`

**Interfaces:**
- Produces: `Memory.occurred_at: String`（恒有值）；`NewMemory.occurred_at: Option<String>`；`SQLITE_SCHEMA_VERSION = 28`、`PG_SCHEMA_VERSION = 29`；版本快照 JSON 13 键（第 13 键 `occurred_at`）。
- Consumes: 既有 `column_exists`（`sqlite/migrations.rs`）、`ts_str`（定义在 `pg/mod.rs`，`pg/memories.rs` 里已在用）；Task 0 Step 2 的库路径裁定。
- 前置：PG 测试库就位（Step 2——路径 b 私有库或路径 a 原地改账；未就位则本任务起所有 PG 用例在 connect 处红）。

- [ ] **Step 1: 迁移与版本号（两后端）**

1. `crates/lingtai-store/src/sqlite/mod.rs`：`SQLITE_SCHEMA_VERSION` 改 `28`；文档末三行（`/// v26 = events (kind,at) …` 起到 `/// 各步建表/加列语义…` 止）换成下面三行，常量值改 `28`：

   ```rust
   /// v26 = events (kind,at) 复合索引（PG 侧同语义落 27）、v27 = scope_meta 显示名列
   /// （PG 侧同语义落 28）、v28 = memories 业务发生时间列（PG 侧同语义落 29）。
   /// 各步建表/加列语义见对应 migrate_vN / MIGRATE_VN 文档。
   pub const SQLITE_SCHEMA_VERSION: i64 = 28;
   ```

2. `crates/lingtai-store/src/sqlite/migrations.rs`：
   - `const DDL` 里 memories 表的尾部（`fired_at TEXT` 是最后一列）改成两列：

     ```
       trigger_at TEXT,
       fired_at TEXT,
       occurred_at TEXT
     );
     ```

   - `migrate_v27` 之后新增迁移函数：

     ```rust
     /// v28 迁移（与 PG `MIGRATE_V29` 语义等价）：memories 加 `occurred_at TEXT`
     /// ——业务发生时间（NULL = 缺值，读出面回落 created_at）。`column_exists` 守卫
     /// 幂等（v27 同款）：新库建表已含该列，空转；纯加列零回填，单语句原子。
     fn migrate_v28(conn: &Connection) -> anyhow::Result<()> {
         if !column_exists(conn, "memories", "occurred_at")? {
             conn.execute("ALTER TABLE memories ADD COLUMN occurred_at TEXT", [])
                 .context("add memories.occurred_at (v28)")?;
         }
         Ok(())
     }
     ```

   - 新库全序列调用处（`migrate_v27(&conn).context("migrate to v27 (scope_meta.name)")?;` 之后）加一行：

     ```rust
             migrate_v28(&conn).context("migrate to v28 (memories.occurred_at)")?;
     ```

3. `crates/lingtai-store/src/pg/mod.rs`：`PG_SCHEMA_VERSION` 改 `29`；文档末句 `v28 = scope_meta 显示名列（与 SQLite \`migrate_v27\` 语义等价）。` 改成：

   ```rust
   /// v28 = scope_meta 显示名列（与 SQLite `migrate_v27` 语义等价）、
   /// v29 = memories 业务发生时间列（与 SQLite `migrate_v28` 语义等价）。
   /// 各步建表/加列语义见对应 MIGRATE_VN / migrate_vN 文档。
   pub const PG_SCHEMA_VERSION: i64 = 29;
   ```

4. `crates/lingtai-store/src/pg/migrations.rs`：
   - `MIGRATE_V1` 的 memories 建表尾部改成：

     ```
           trigger_at TIMESTAMPTZ,
           fired_at TIMESTAMPTZ,
           occurred_at TIMESTAMPTZ
         ),
     ```

   - `MIGRATE_V28` 之后新增：

     ```rust
     /// v29（与 SQLite `migrate_v28` 语义等价）：memories 加 `occurred_at TIMESTAMPTZ`
     /// ——业务发生时间（NULL = 缺值，读出面回落 created_at）。幂等（`ADD COLUMN IF
     /// NOT EXISTS`）、纯加列零回填；自愈列探针重放见 [`migrate`]。
     const MIGRATE_V29: &[&str] =
         &["ALTER TABLE memories ADD COLUMN IF NOT EXISTS occurred_at TIMESTAMPTZ"];
     ```

   - `migration_steps` 的基线序列里 `baseline.extend(collect(MIGRATE_V28)); // scope_meta.name` 之后加一行：

     ```rust
         baseline.extend(collect(MIGRATE_V29)); // memories.occurred_at
     ```

- [ ] **Step 2: PG 测试库就位（按 Task 0 Step 2 的裁定走 b 或 a）**

`PG_SCHEMA_VERSION` 已经是 29，库还是 28：新二进制连不上任何停在 28 的库（最低版本拒绝门，不自动迁移），而后面两步的 RED / GREEN 都要连 PG——所以本步排在自愈用例之前。

前置检查（两条路径共用）——确认 15436 上没有别的会话的测试 / 评测在跑：

```bash
export PATH="/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
pgrep -fl "cargo test|test-all\.sh|lingtai eval|lingtai serve" | grep -v pgrep \
  || echo "无并行测试/评测进程"
```

Expected: `无并行测试/评测进程`（`pgrep -f` 会连带命中承载本条命令的 shell，`grep -v pgrep` 滤掉自身）；有输出就等它结束。

**路径 b（缺省推荐）——建批 J 私有库。** 宿主 psql 在 `/opt/homebrew/opt/libpq/bin/psql`（不在缺省 PATH）；`lingtai` 是超级用户、可建库（2026-12-13 实测）：

```bash
PSQL=/opt/homebrew/opt/libpq/bin/psql
ADMIN=postgres://lingtai:lingtai@127.0.0.1:15436/postgres
B=postgres://lingtai:lingtai@127.0.0.1:15436
for db in lingtai_j lingtai_jpg lingtai_jage lingtai_jrestore; do
  $PSQL "$ADMIN" -v ON_ERROR_STOP=1 -c "CREATE DATABASE $db OWNER lingtai"
done
# 扩展集与共享三库逐一对齐（lingtai_tantivy = vector；lingtai_test = vector + pg_search；
# lingtai_age = vector + age + 图 lingtai；还原冒烟库 lingtai_test_restore = vector）
$PSQL "$B/lingtai_j"        -v ON_ERROR_STOP=1 -c "CREATE EXTENSION IF NOT EXISTS vector"
$PSQL "$B/lingtai_jpg"      -v ON_ERROR_STOP=1 -c "CREATE EXTENSION IF NOT EXISTS vector" \
                               -c "CREATE EXTENSION IF NOT EXISTS pg_search"
$PSQL "$B/lingtai_jage"     -v ON_ERROR_STOP=1 -c "CREATE EXTENSION IF NOT EXISTS vector" \
                               -c "CREATE EXTENSION IF NOT EXISTS age"
$PSQL "$B/lingtai_jrestore" -v ON_ERROR_STOP=1 -c "CREATE EXTENSION IF NOT EXISTS vector"
# AGE 图与共享库同款预建（代码侧 connect 另有幂等的 check-then-create，双保险）
$PSQL "$B/lingtai_jage" -v ON_ERROR_STOP=1 \
  -c "LOAD 'age'" -c "SET search_path = ag_catalog, \"\$user\", public" \
  -c "SELECT ag_catalog.create_graph('lingtai')"
# 核对：实例级共享物在位（只读使用——扩展缺失用例固定派生库名 lingtai_noext 与角色 lingtai_ro）
$PSQL "$ADMIN" -Atc "SELECT rolname || '|' || rolsuper FROM pg_roles WHERE rolname IN ('lingtai', 'lingtai_ro') ORDER BY 1"
$PSQL "$B/lingtai_noext" -Atc "SELECT string_agg(extname, ',' ORDER BY extname) FROM pg_extension"
```

Expected: 四条 `CREATE DATABASE`；扩展语句回 `CREATE EXTENSION`；`create_graph` 回一行数字（图 id）；角色两行 `lingtai|t` 与 `lingtai_ro|f`；`lingtai_noext` 回 `plpgsql`。`CREATE DATABASE` 报「already exists」时先确认是不是上一轮开工的残留：是，且库名是上面四个之一，就接着往下走；不是就停下查清是谁建的。从本步起到 Task 8 Step 11，本批所有 PG 命令一律用 **DSN-b**。收官删库命令在 Task 8 Step 11。

**路径 a——共享三库原地改账 + 时间窗。** 仅当 Task 0 Step 2 裁定走 a：

```bash
PSQL=/opt/homebrew/opt/libpq/bin/psql
B=postgres://lingtai:lingtai@127.0.0.1:15436
for db in lingtai_tantivy lingtai_test lingtai_age; do
  $PSQL "$B/$db" -v ON_ERROR_STOP=1 \
    -c "UPDATE schema_migrations SET version = 29 WHERE version = 28" \
    -c "ALTER TABLE memories ADD COLUMN IF NOT EXISTS occurred_at TIMESTAMPTZ" \
    -c "SELECT count(*) || ' | ' || max(version) FROM schema_migrations"
done
```

Expected: 每库依次回 `UPDATE 1`、`ALTER TABLE`、`1 | 29`。两句合起来与新库迁移的终态等价——版本账仍是**基线单行**（仓内不变量：`crates/lingtai-store/src/dual_tests/migrations.rs` 的五处「自愈不得重记版本账（基线单行）」与 `dual_tests/pg_connect.rs` 的「版本账恰一行」断言都靠它，所以不能 `INSERT` 一行 29），`memories` 多一列、存量行恒 NULL；新二进制连上后 `current == PG_SCHEMA_VERSION`，跳过两道门，自愈探针看到列已在。对数据无破坏性；破坏性只在时间窗——**从本步起到 Task 8 Step 7 全量门跑完为止**，三库保持 29，别的 v28 分支（批 A、会话结束 hook 等）在此期间不得跑 PG 用例（撞前向降级守卫），更不得跑 `pg_migrates_fresh_schema_and_reconnect_idempotent`（会把 `lingtai_tantivy` 重建回 28）。做完立刻把时间窗起止写进 SDD 账本并告知用户。本批所有 PG 命令改用 **DSN-a**。附带一处不用管的连带：DSN-a 组不导出 `LINGTAI_TEST_PG_RESTORE_DSN`，还原冒烟用例（`pg_snapshot_dump_and_restore`）会落到从 DSN 前缀派生的共享库 `lingtai_test_restore`，跑完停在 29；下面的回退块只回退三库——该库每次用例都会 `DROP SCHEMA` 重建，v28 二进制连它不受影响，不需要额外动作。批 J 合入后三库保持 29（`main` 此后就是 v29）；只有批 J 放弃时才执行回退：

```bash
for db in lingtai_tantivy lingtai_test lingtai_age; do
  $PSQL "$B/$db" -v ON_ERROR_STOP=1 \
    -c "UPDATE schema_migrations SET version = 28 WHERE version = 29" \
    -c "ALTER TABLE memories DROP COLUMN IF EXISTS occurred_at" \
    -c "SELECT count(*) || ' | ' || max(version) FROM schema_migrations"
done
```

Expected: 每库依次回 `UPDATE 1`、`ALTER TABLE`、`1 | 28`（回退会丢掉批 J 测试写进 `occurred_at` 的值——只是测试数据）。

- [ ] **Step 3: 自愈测试先红（两后端）**

1. `crates/lingtai-store/src/sqlite/tests/memories.rs`（同步风格，`use super::*;` 已带 `SqliteStore` / `nm`）在 `untrusted_conflicts_self_heal` 之前新增：

   ```rust
   /// v28 结构自愈——`occurred_at` 列被 DROP（DBA 残态，版本账不动）→ 重开
   /// 补列；既有行保留且新列恒 NULL（行数据不动）；补列后读写照常。
   #[test]
   fn occurred_at_self_heal_readds_dropped_column() {
       let dir = tempfile::tempdir().unwrap();
       let path = dir.path().join("lingtai.db");
       let id = {
           let s = SqliteStore::open_with_dims(&path, 2).unwrap();
           let m = s.add_memory(&nm("自愈前写入的记忆正文")).unwrap();
           let conn = s.inner.conn.lock().unwrap();
           conn.execute("ALTER TABLE memories DROP COLUMN occurred_at", [])
               .unwrap();
           m.id
       };
       let s2 = SqliteStore::open_with_dims(&path, 2).unwrap();
       {
           let conn = s2.inner.conn.lock().unwrap();
           let has: i64 = conn
               .query_row(
                   "SELECT count(*) FROM pragma_table_info('memories') WHERE name = 'occurred_at'",
                   [],
                   |r| r.get(0),
               )
               .unwrap();
           assert_eq!(has, 1, "自愈补回 occurred_at 列");
           let ver: i64 = conn
               .query_row("PRAGMA user_version", [], |r| r.get(0))
               .unwrap();
           assert_eq!(ver, SQLITE_SCHEMA_VERSION, "自愈不拨版本账");
           let occ: Option<String> = conn
               .query_row(
                   "SELECT occurred_at FROM memories WHERE id = ?1",
                   rusqlite::params![id],
                   |r| r.get(0),
               )
               .unwrap();
           assert_eq!(occ, None, "补列恒 NULL：旧行不被回填");
       }
       let m = s2.add_memory(&nm("自愈后新写入的记忆正文")).unwrap();
       assert_eq!(s2.get_memory(&m.id).unwrap().unwrap().body, m.body);
   }
   ```

2. `crates/lingtai-store/src/dual_tests/migrations.rs` 在 `pg_scope_meta_name_v28_self_heal` 之后新增（该文件已 `use sqlx::Row;` 与 `PG_SCHEMA_VERSION`）：

   ```rust
   /// v29 结构自愈（PG 臂）——版本账已记 29 但 `memories.occurred_at` 被 DROP
   /// （DBA 残态）→ 重连探针重放 MIGRATE_V29 补列；版本账不动、行数据不动
   /// （补列恒 NULL）。
   #[tokio::test]
   async fn pg_occurred_at_v29_self_heal() {
       let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
           eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，v29 自愈 PG 用例跳过");
           return;
       };
       let _g = PG_GUARD.lock().await;
       let id = {
           let s = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
               .await
               .unwrap();
           s.truncate_for_test().await.expect("truncate PG 测试表");
           let m = s.add_memory(&nm("v29 自愈前写入的记忆正文")).await.unwrap();
           sqlx::query("ALTER TABLE memories DROP COLUMN occurred_at")
               .execute(&s.pool)
               .await
               .unwrap();
           m.id
       };
       let s2 = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
           .await
           .expect("v29 残态库重连应走探针自愈而非报错");
       let has: bool = sqlx::query_scalar(
           "SELECT EXISTS (SELECT 1 FROM pg_attribute \
            WHERE attrelid = to_regclass('memories') AND attname = 'occurred_at')",
       )
       .fetch_one(&s2.pool)
       .await
       .unwrap();
       assert!(has, "自愈补回 memories.occurred_at 列");
       let occ: Option<chrono::DateTime<chrono::Utc>> = sqlx::query_scalar(
           "SELECT occurred_at FROM memories WHERE id = $1",
       )
       .bind(&id)
       .fetch_optional(&s2.pool)
       .await
       .unwrap();
       assert!(occ.is_none(), "补列恒 NULL：旧行不被回填");
       let ver_row = sqlx::query("SELECT COALESCE(MAX(version), 0), count(*) FROM schema_migrations")
           .fetch_one(&s2.pool)
           .await
           .unwrap();
       assert_eq!(
           ver_row.try_get::<i64, _>(0).unwrap(),
           PG_SCHEMA_VERSION,
           "自愈不动版本账（max）"
       );
       assert_eq!(ver_row.try_get::<i64, _>(1).unwrap(), 1, "自愈不重复记账");
       drop(s2);
   }
   ```

3. 此时 `crates/lingtai-store/src/sqlite/tests/schema_status.rs` 的 `open_v25_stamped_empty_db_heals_to_working_shape` 探针列表末尾（`"SELECT name FROM scope_meta LIMIT 0",` 之后）加一项 `"SELECT occurred_at FROM memories LIMIT 0",`（盖章空库经基线 DDL 补表后该列应在）。

4. 跑：

   ```bash
   <ENV+DSN>
   cd /private/tmp/lt-occam-j-wt
   cargo test -p lingtai-store self_heal
   ```

   Expected（RED）：`occurred_at_self_heal_readds_dropped_column` 与 `pg_occurred_at_v29_self_heal` 失败于 `自愈补回 … 列`（列被 DROP 后重开没人补）；其余 self_heal 用例照绿。

- [ ] **Step 4: 自愈实现转绿**

1. `crates/lingtai-store/src/sqlite/migrations.rs` 现役库自愈分支（`else` 块）里 v27 探针块之后新增：

   ```rust
               if !column_exists(&conn, "memories", "occurred_at")? {
                   tracing::info!(
                       "memories.occurred_at 列缺失(user_version=28 已记账):\
                        自愈补列,行数据不动"
                   );
                   migrate_v28(&conn).context("self-heal v28 (memories.occurred_at)")?;
               }
   ```

2. `crates/lingtai-store/src/pg/migrations.rs` 的 `migrate()` 里 v28 自愈块（`if current >= 28 { … }`）之后新增：

   ```rust
           // v29 自愈：已记账但 memories.occurred_at 缺列（DBA DROP COLUMN 残态）
           // → 重放 MIGRATE_V29 补列（语句幂等，探针只驱动日志）；补列恒 NULL
           // = 发生时间回落创建时间。纯结构自愈，行数据不动。
           if current >= 29 {
               let has_occurred: bool = sqlx::query_scalar(
                   "SELECT EXISTS (
                      SELECT 1 FROM pg_attribute
                      WHERE attrelid = to_regclass('memories') AND attname = 'occurred_at')",
               )
               .fetch_one(pool)
               .await
               .context("check memories.occurred_at presence")?;
               if !has_occurred {
                   tracing::info!(
                       "memories.occurred_at 列缺失（schema_migrations 已记 v29）：\
                        自愈补列，行数据不动"
                   );
                   for stmt in MIGRATE_V29 {
                       sqlx::query(stmt)
                           .execute(pool)
                           .await
                           .context("self-heal memories.occurred_at (v29)")?;
                   }
               }
           }
   ```

3. 跑 `cargo test -p lingtai-store self_heal`（同 `<ENV+DSN>`）。

   Expected（GREEN）：两例转绿，输出里含 `pg_occurred_at_v29_self_heal ... ok`（PG 臂在跑；若只见 `skip-warn` 说明 DSN 没导出）。

- [ ] **Step 5: 类型字段**

`crates/lingtai-types/src/model.rs`：

1. `Memory` 的 `fired_at` 字段之后加：

   ```rust
       /// 业务发生时间（RFC3339 UTC Z 定宽串）：这条记忆所述的事发生
       /// （或被得知）的时刻。库里缺值的行读出面回落 `created_at`。
       pub occurred_at: String,
   ```

2. `NewMemory` 的 `fired_at` 字段之后加：

   ```rust
       /// 业务发生时间（RFC3339 串，写入前归一）。`Some` = 设值；`None` =
       /// 缺省——插入取创建时刻、更新保留旧值。
       pub occurred_at: Option<String>,
   ```

3. `impl Default for NewMemory` 的 `fired_at: None,` 之后加 `occurred_at: None,`。

- [ ] **Step 6: 全仓字面量机械补齐（编译器驱动）**

```bash
<ENV>
cd /private/tmp/lt-occam-j-wt
cargo build --workspace --all-targets 2>&1 | grep -E "^error\[E0063\]" -A 5 | grep -E "^\s+-->" | sort -u
```

Expected: 首轮两三百处（批 A 尖端 `7549f0ab` 上 `NewMemory {` 字面量全仓 235 处 / 70 个文件、`Memory {` 字面量（不含前者）约 78 处，多数在测试夹具；E0063 只报不带 `..` 的字面量，以编译器输出为准）。按下面的规则逐文件补，补完重跑直到无 `E0063`。

补法总则：**`NewMemory { … }` 与 `impl Default` 一律先填 `occurred_at: None`**（Task 2 / Task 3 再把需要派生的几处改成真值）；**测试夹具里的 `Memory { … }` 填与该字面量 `created_at` 同一个表达式**；**生产代码里的 `Memory { … }` 分两种过渡形态**——`insert_memory_row` 的返回值照抄 `created_at` 的表达式（`now.clone()`），三个行读出字面量填 `String::new()`（字段是 `String`，填不了 `None`；**不要**照抄 `created_at`——那会让 Step 7 的读出回落用例落笔即绿。Step 6 到 Step 8 之间没有任何消费方读这个字段），Step 8 / Step 9 再改成最终形态。

生产代码里需要留意的字面量（其余全是测试夹具）：

| 文件 | 字面量 | 本任务填法 | 后续 |
|---|---|---|---|
| `crates/lingtai-store/src/sqlite/memories.rs` `insert_memory_row` 的返回值 | `Memory { … }` | `occurred_at: now.clone()`（过渡形态） | Step 9 改成真值 |
| 同文件 `row_to_memory`、`parse_snapshot_full` | `Memory { … }` | `String::new()`（过渡） | Step 8 改成最终形态 |
| `crates/lingtai-store/src/pg/memories.rs` `row_to_memory` | `Memory { … }` | `String::new()`（过渡） | Step 8 改成最终形态 |
| 同文件 `propose_memory_edit` / `propose_memory_deprecation` 与 `sqlite/memories.rs` 的两处提案行 | `NewMemory { … }` | `None`（过渡） | Task 2 Step 5 改成继承目标原件（R-J-13） |
| `crates/lingtai-dream/src/encode.rs` `parse_items` | `NewMemory { … }` | `None` | Task 3 |
| `crates/lingtai-dream/src/upgrade.rs` `build_proposal`、`promote.rs` 两处、`audit_pass.rs` 一处 | `NewMemory { … }` | `None` | Task 3 |
| `crates/lingtai-dream/src/profile.rs` | `NewMemory { … }` | `None`（终态） | — |
| `crates/lingtai-mcp/src/direct.rs` `add_extracted` 与普通 `add` | `NewMemory { … }` | `None` | Task 2 |
| `crates/lingtai-server/src/api/memories.rs` PATCH 合并、upsert update、upsert create | `NewMemory { … }` | `None` | Task 2 |
| `crates/lingtai-cli/src/cli/commands/` 下 `embed.rs`、`generate.rs`、`list_active.rs`、`local.rs`、`memories/export.rs`、`pull.rs` | `NewMemory { … }` | `None`（终态） | — |
| `crates/lingtai-store/src/test_support.rs` `nm`、`nm_scope`（`..nm(..)` 展开继承） | `NewMemory { … }` | `None` | — |

`Memory { … }` 夹具所在的测试文件（供核对，以编译器报错为准）：`crates/lingtai-dream/src/{audit_pass,cross_check,entity,link,merge,promote,upgrade}.rs` 及其内嵌测试、`crates/lingtai-dream/tests/{audit_pass,cross_check,encode}.rs`、`crates/lingtai-mcp/tests/direct.rs`、`crates/lingtai-memory/tests/hybrid.rs`、`crates/lingtai-search/src/index.rs`、`crates/lingtai-server/src/api/memories.rs` 内嵌测试、`crates/lingtai-server/tests/{conflicts,prospective,serve}.rs`、`crates/lingtai-store/src/sqlite/tests/schema_status.rs`。

跑 `cargo build --workspace --all-targets`，Expected: `Finished`。

- [ ] **Step 7: 存储语义测试先红**

1. `crates/lingtai-store/src/dual_tests/mod.rs` 按字母序在 `mod migrations;` 与 `mod pg_connect;` 之间加 `mod occurred_at;`。
2. 新建 `crates/lingtai-store/src/dual_tests/occurred_at.rs`（本步只导入 `StoreBackend`；`KnnFilter` / `MemoryOrder` / `TimeRange` / `MemoryStatus` 到 Task 4 Step 1 才用得上，届时再加——现在加就是 unused import，Step 9 的 lint 门会红）：

   ```rust
   //! 业务发生时间（`occurred_at`）双后端等价用例：插入三态、更新保留/设值、
   //! 库内缺值行的读出回落、版本快照第 13 键与回滚。

   use super::harness::*;
   use crate::backend::StoreBackend;

   const EARLY: &str = "2024-03-12T01:00:00.000000000Z";
   const LATER: &str = "2025-05-06T07:08:09.000000000Z";

   /// 旁路钉值（store 空闲、无锁竞争）：sqlite 案旁路连接直写 RFC3339 串，
   /// pg 案第二连接绑 timestamptz；`occurred = None` = 置 NULL（缺值行）。
   async fn pin_times(
       b: &std::sync::Arc<dyn StoreBackend>,
       dir: &std::path::Path,
       id: &str,
       created: &str,
       occurred: Option<&str>,
   ) {
       let parse = |s: &str| {
           chrono::DateTime::parse_from_rfc3339(s)
               .unwrap()
               .with_timezone(&chrono::Utc)
       };
       match b.backend_name() {
           "sqlite" => {
               let conn = rusqlite::Connection::open(dir.join("lingtai.db")).unwrap();
               conn.execute(
                   "UPDATE memories SET created_at = ?1, occurred_at = ?2 WHERE id = ?3",
                   rusqlite::params![created, occurred, id],
               )
               .unwrap();
           }
           "postgres" => {
               let dsn = std::env::var("LINGTAI_TEST_PG_DSN").unwrap();
               let pool = sqlx::PgPool::connect(&dsn).await.unwrap();
               sqlx::query("UPDATE memories SET created_at = $1, occurred_at = $2 WHERE id = $3")
                   .bind(parse(created))
                   .bind(occurred.map(parse))
                   .bind(id)
                   .execute(&pool)
                   .await
                   .unwrap();
           }
           other => panic!("unknown backend {other}"),
       }
   }

   /// 库内 `occurred_at` 原值（区分「列被置值」与「读出回落」）。
   async fn raw_occurred(
       b: &std::sync::Arc<dyn StoreBackend>,
       dir: &std::path::Path,
       id: &str,
   ) -> Option<String> {
       match b.backend_name() {
           "sqlite" => {
               let conn = rusqlite::Connection::open(dir.join("lingtai.db")).unwrap();
               conn.query_row(
                   "SELECT occurred_at FROM memories WHERE id = ?1",
                   rusqlite::params![id],
                   |r| r.get(0),
               )
               .unwrap()
           }
           "postgres" => {
               let dsn = std::env::var("LINGTAI_TEST_PG_DSN").unwrap();
               let pool = sqlx::PgPool::connect(&dsn).await.unwrap();
               sqlx::query_scalar::<_, Option<chrono::DateTime<chrono::Utc>>>(
                   "SELECT occurred_at FROM memories WHERE id = $1",
               )
               .bind(id)
               .fetch_one(&pool)
               .await
               .unwrap()
               .map(|dt| dt.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true))
           }
           other => panic!("unknown backend {other}"),
       }
   }

   /// 把某版本的快照 JSON 改写成给定原文（两后端同表同列）。
   async fn overwrite_snapshot(
       b: &std::sync::Arc<dyn StoreBackend>,
       dir: &std::path::Path,
       id: &str,
       version_no: i64,
       snapshot: &str,
   ) {
       match b.backend_name() {
           "sqlite" => {
               let conn = rusqlite::Connection::open(dir.join("lingtai.db")).unwrap();
               conn.execute(
                   "UPDATE memory_versions SET snapshot = ?1 WHERE memory_id = ?2 AND version_no = ?3",
                   rusqlite::params![snapshot, id, version_no],
               )
               .unwrap();
           }
           "postgres" => {
               let dsn = std::env::var("LINGTAI_TEST_PG_DSN").unwrap();
               let pool = sqlx::PgPool::connect(&dsn).await.unwrap();
               sqlx::query(
                   "UPDATE memory_versions SET snapshot = $1 WHERE memory_id = $2 AND version_no = $3",
               )
               .bind(snapshot)
               .bind(id)
               .bind(version_no)
               .execute(&pool)
               .await
               .unwrap();
           }
           other => panic!("unknown backend {other}"),
       }
   }

       /// 插入两态：显式设值落归一串；缺省取创建时刻（与 created_at 同值）。
       #[tokio::test]
       async fn occurred_at_insert_default_and_explicit() {
           let h = harness().await;
           for (name, b) in &h.cases {
               let mut explicit = nm("带业务发生时间的记忆正文");
               explicit.occurred_at = Some(EARLY.into());
               let m = b.add_memory(&explicit).await.unwrap();
               assert_eq!(m.occurred_at, EARLY, "[{name}] 显式设值落库读回");
               let got = b.get_memory_quiet(&m.id).await.unwrap().unwrap();
               assert_eq!(got.occurred_at, EARLY, "[{name}] 重读一致");

               let d = b.add_memory(&nm("缺省发生时间的记忆正文")).await.unwrap();
               assert_eq!(
                   d.occurred_at, d.created_at,
                   "[{name}] 缺省 = 创建时刻（读出面与 created_at 逐字同值）"
               );
           }
       }

       /// 读出回落：库内 `occurred_at` 为 NULL 的行（旧备份还原 / data-only 拷贝
       /// 形态）读出回落 created_at。独立成一条——同一条用例里排在后面的断言
       /// 观察不到自己的先红。
       #[tokio::test]
       async fn occurred_at_null_row_reads_back_created_at() {
           let h = harness().await;
           for (name, b) in &h.cases {
               let d = b.add_memory(&nm("库内缺值的记忆正文")).await.unwrap();
               pin_times(b, h._dir.path(), &d.id, &d.created_at, None).await;
               // 钉值生效守卫：置 NULL 没落下去的话，下面这条断言会空转通过
               assert!(
                   raw_occurred(b, h._dir.path(), &d.id).await.is_none(),
                   "[{name}] 钉值生效：列已是 NULL"
               );
               let got = b.get_memory_quiet(&d.id).await.unwrap().unwrap();
               assert_eq!(
                   got.occurred_at, got.created_at,
                   "[{name}] NULL 行读出回落 created_at"
               );
           }
       }

   /// 更新语义：`None` = 保留库内现值（缺值行保持 NULL，不把回落值钉进
   /// 列）；`Some` = 设值；设值后再传 `None` 仍保留。
   #[tokio::test]
   async fn occurred_at_update_none_keeps_some_sets() {
       let h = harness().await;
       for (name, b) in &h.cases {
           let m = b.add_memory(&nm("更新语义起点正文")).await.unwrap();
           let u = b
               .update_memory(&m.id, &nm("第一次改写后的正文"), "human:hjx", "edit")
               .await
               .unwrap();
           assert_eq!(u.occurred_at, m.created_at, "[{name}] None 保留缺省值");
           assert!(
               raw_occurred(b, h._dir.path(), &m.id).await.is_some(),
               "[{name}] 缺省行落的是创建时刻而非 NULL"
           );

           let mut set = nm("第二次改写后的正文");
           set.occurred_at = Some(LATER.into());
           let u = b
               .update_memory(&m.id, &set, "human:hjx", "edit")
               .await
               .unwrap();
           assert_eq!(u.occurred_at, LATER, "[{name}] Some 设值");

           let u = b
               .update_memory(&m.id, &nm("第三次改写后的正文"), "human:hjx", "edit")
               .await
               .unwrap();
           assert_eq!(u.occurred_at, LATER, "[{name}] 设值后 None 保留显式值");

           // 缺值行：None 更新不得把回落值钉进列
           let n = b.add_memory(&nm("缺值行的更新正文")).await.unwrap();
           pin_times(b, h._dir.path(), &n.id, "2025-06-15T00:00:00.000000000Z", None).await;
           let u = b
               .update_memory(&n.id, &nm("缺值行改写后的正文"), "human:hjx", "edit")
               .await
               .unwrap();
           assert_eq!(u.occurred_at, "2025-06-15T00:00:00.000000000Z", "[{name}] 读出回落");
           assert!(
               raw_occurred(b, h._dir.path(), &n.id).await.is_none(),
               "[{name}] 缺值行经 None 更新后仍是 NULL"
           );
       }
   }

   /// 版本快照第 13 键与回滚：快照携 occurred_at；as-of 取快照值；回滚按
   /// 快照还原；旧 12 键快照缺键 → as-of 回落快照 created_at、回滚保留现值。
   #[tokio::test]
   async fn occurred_at_snapshot_rollback_and_as_of() {
       let h = harness().await;
       for (name, b) in &h.cases {
           let mut v1 = nm("第一版正文：带发生时间");
           v1.occurred_at = Some(EARLY.into());
           let m = b.add_memory(&v1).await.unwrap();
           let mut v2 = nm("第二版正文：发生时间改晚");
           v2.occurred_at = Some(LATER.into());
           let m2 = b
               .update_memory(&m.id, &v2, "human:hjx", "edit")
               .await
               .unwrap();
           assert_eq!(m2.occurred_at, LATER, "[{name}] 更新设值");

           let vers = b.list_versions(&m.id).await.unwrap();
           assert_eq!(vers.len(), 1, "[{name}] 一次更新一条快照");
           let snap: serde_json::Value = serde_json::from_str(&vers[0].4).unwrap();
           let obj = snap.as_object().unwrap();
           assert_eq!(obj.len(), 13, "[{name}] 快照 13 键：{obj:?}");
           assert_eq!(snap["occurred_at"], EARLY, "[{name}] 快照携第 13 键");

           // as-of：T 早于 at(v1) → v1 初态，occurred_at 取自快照
           let at1 = chrono::DateTime::parse_from_rfc3339(&vers[0].3)
               .unwrap()
               .with_timezone(&chrono::Utc);
           let t = (at1 - chrono::TimeDelta::milliseconds(1))
               .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
           let (got, vn) = b.get_memory_as_of(&m.id, &t).await.unwrap().unwrap();
           assert_eq!(vn, Some(1), "[{name}] T < at(v1) → v1 初态");
           assert_eq!(got.occurred_at, EARLY, "[{name}] as-of 取快照里的发生时间");
           assert_eq!(got.body, m.body);

           // 回滚到 v1：发生时间随内容字段还原
           let restored = b.rollback_memory(&m.id, 1, "human:hjx").await.unwrap();
           assert_eq!(restored.occurred_at, EARLY, "[{name}] 回滚还原发生时间");
           assert_eq!(restored.body, m.body);

           // 旧 12 键快照（列落地前写入的版本链行）：as-of 回落快照 created_at
           let mut legacy = obj.clone();
           legacy.remove("occurred_at");
           overwrite_snapshot(
               b,
               h._dir.path(),
               &m.id,
               1,
               &serde_json::to_string(&legacy).unwrap(),
           )
           .await;
           let (got, vn) = b.get_memory_as_of(&m.id, &t).await.unwrap().unwrap();
           assert_eq!(vn, Some(1));
           assert_eq!(
               got.occurred_at, got.created_at,
               "[{name}] 缺键回落快照 created_at"
           );

           // 缺键快照回滚：内容照还原、发生时间保留现值
           let mut v3 = nm("第三版正文：回滚前的现值");
           v3.occurred_at = Some("2026-01-02T03:04:05.000000000Z".into());
           let m3 = b
               .update_memory(&m.id, &v3, "human:hjx", "edit")
               .await
               .unwrap();
           let restored = b.rollback_memory(&m.id, 1, "human:hjx").await.unwrap();
           assert_eq!(restored.body, m.body, "[{name}] 内容字段仍按快照还原");
           assert_eq!(
               restored.occurred_at, m3.occurred_at,
               "[{name}] 缺键快照回滚保留现值"
           );
       }
   }
   ```

3. `crates/lingtai-store/src/sqlite/tests/schema_status.rs` 的 `parse_snapshot_full_roundtrips_twelve_keys`：改名 `parse_snapshot_full_roundtrips_thirteen_keys`，文档首行「`memory_snapshot_json` 产物的 12 键」改「13 键」；夹具 `Memory` 的 `fired_at: None,` 之后把 Step 6 机械补上的 `occurred_at` 改成 `occurred_at: "2024-03-12T01:00:00.000000000Z".into(),`（与 `created_at` 不同值，往返才有判别力）；断言消息 `"12 键全行往返"` 改 `"13 键全行往返"`；在该函数「必填键缺失」段之前插入：

   ```rust
       // 旧 12 键快照（列落地前的版本链行）：缺键回落快照 created_at；
       // rollback 解析形状对缺键给 None（= 保留库内现值）
       let mut legacy = v.as_object().unwrap().clone();
       legacy.remove("occurred_at");
       let legacy_raw = serde_json::to_string(&legacy).unwrap();
       let got = parse_snapshot_full(&legacy_raw).unwrap();
       assert_eq!(got.occurred_at, m.created_at, "缺键回落快照 created_at");
       let row: SnapshotRow = serde_json::from_str(&legacy_raw).unwrap();
       assert!(row.occurred_at.is_none(), "缺键 → None");
   ```

   （`v` 是该函数后面才定义的 `memory_snapshot_json(&m)` 解析值——把上面这段插在 `let v: serde_json::Value = serde_json::from_str(&raw).unwrap();`（该用例现有语句）之后；`SnapshotRow` 经 `use super::*` 在域。）

4. 跑：

   ```bash
   cargo test -p lingtai-store occurred_at
   cargo test -p lingtai-store snapshot
   ```

   Expected（RED）：此时读出侧还是 Step 6 的过渡形态（行读出字面量是空串 `String::new()`），INSERT 也还没写列。`occurred_at_insert_default_and_explicit` 失败于 `[sqlite] 显式设值落库读回`（`add_memory` 的返回值来自 `insert_memory_row` 的过渡字面量，是创建时刻）；`occurred_at_null_row_reads_back_created_at` 失败于 `[sqlite] NULL 行读出回落 created_at`（Step 8 实现读出回落后转绿——读出回落的先红后绿闭合在这一条上）；`occurred_at_update_none_keeps_some_sets` 失败于 `[sqlite] None 保留缺省值`（`update_memory` 的返回值经 `row_to_memory` 读回，此时是空串；Step 8 之后改红在 `[sqlite] 缺省行落的是创建时刻而非 NULL`——列还是 NULL，INSERT 尚未写列，到 Step 9 才绿）；`occurred_at_snapshot_rollback_and_as_of` 失败于 `快照 13 键`；`parse_snapshot_full_roundtrips_thirteen_keys` 失败于 `13 键全行往返`。两条 self_heal 用例仍绿。

- [ ] **Step 8: 读出侧（两后端 `MEMORY_COLS` + `row_to_memory` + `parse_snapshot_full`）**

把 Step 6 的过渡形态改成真读列（SQLite 列序号 15、PG 列名 `occurred_at`）。改完 `occurred_at_null_row_reads_back_created_at` 转绿（本步唯一转绿的一条）；其余仍红，不单独跑测试——`cargo test -p lingtai-store occurred_at` 红在 Step 9 要补的写入侧，绿在 Step 9 收口。

1. `crates/lingtai-store/src/sqlite/memories.rs`：
   - `MEMORY_COLS` 尾部加列：

     ```rust
     pub(super) const MEMORY_COLS: &str = "id, type, scope, title, body, confidence, status, tags, sources, \
                            created_at, modified_at, last_accessed_at, expires_at, \
                            trigger_at, fired_at, occurred_at";
     ```

     其文档里的「`trigger_at`/`fired_at`（v25）列尾」改成「`trigger_at`/`fired_at`（v25）与 `occurred_at`（v28）列尾」。
   - `row_to_memory`：`Ok(Memory {` 之前加 `let created_at: String = r.get(9)?;`，字面量里 `created_at: r.get(9)?,` 改 `created_at: created_at.clone(),`，`fired_at: r.get(14)?,` 之后加：

     ```rust
             // NULL（缺值行）回落 created_at——读出面恒有值
             occurred_at: r.get::<_, Option<String>>(15)?.unwrap_or(created_at),
     ```

   - `parse_snapshot_full`：`Ok(Memory {` 之前加 `let created_at = req("created_at")?.to_string();`；字面量里 `created_at: req("created_at")?.to_string(),` 改成 `created_at: created_at.clone(),` 并紧随其后加：

     ```rust
             // 缺键（列落地前的旧 12 键快照）回落快照 created_at——与行读出面同口径
             occurred_at: v
                 .get("occurred_at")
                 .and_then(serde_json::Value::as_str)
                 .unwrap_or(created_at.as_str())
                 .to_string(),
     ```

     字面量尾部那句注释「快照 JSON 只携 12 键（expires_at/trigger_at 同款不随快照走）」改成「快照 JSON 携 13 键（expires_at/trigger_at/fired_at 不随快照走）」；函数文档里的「as-of 需 12 键全行」改成「13 键」。

2. `crates/lingtai-store/src/pg/memories.rs`：
   - `MEMORY_COLS` 同款加 `, occurred_at`，文档同款补一句。
   - `row_to_memory`：`Ok(Memory {` 之前加

     ```rust
         let created_at = ts_str(
             &r.try_get::<DateTime<Utc>, _>("created_at")
                 .context("decode memories.created_at")?,
         );
     ```

     字面量里 `created_at: ts_str(…)` 整段表达式改 `created_at: created_at.clone(),`，`fired_at` 之后加：

     ```rust
             occurred_at: r
                 .try_get::<Option<DateTime<Utc>>, _>("occurred_at")
                 .context("decode memories.occurred_at")?
                 .map(|dt| ts_str(&dt))
                 .unwrap_or(created_at),
     ```

- [ ] **Step 9: 写入侧实现转绿**

1. `crates/lingtai-store/src/sqlite/memories.rs`：
   - `insert_memory_row`：

     ```rust
     pub(crate) fn insert_memory_row(conn: &Connection, m: &NewMemory) -> anyhow::Result<Memory> {
         let id = new_ulid();
         let now = now_rfc3339();
         // 缺省（None）= 创建时刻：与 created_at 同一个 now，导出面据此
         // 判「发生时间 ≠ 创建时间才写键」不误判
         let occurred_at = m.occurred_at.clone().unwrap_or_else(|| now.clone());
         conn.execute(
             "INSERT INTO memories (id, type, scope, title, body, confidence, status, tags, \
              sources, created_at, modified_at, last_accessed_at, expires_at, trigger_at, \
              fired_at, occurred_at)
              VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, NULL, ?12, ?13, ?14, ?15)",
             params![
                 id,
                 m.type_.as_str(),
                 m.scope,
                 m.title,
                 m.body,
                 m.confidence,
                 m.status.as_str(),
                 serde_json::to_string(&m.tags)?,
                 serde_json::to_string(&m.sources)?,
                 now,
                 now,
                 m.expires_at,
                 m.trigger_at,
                 m.fired_at,
                 occurred_at
             ],
         )?;
         Ok(Memory {
             id,
             type_: m.type_.clone(),
             scope: m.scope.clone(),
             title: m.title.clone(),
             body: m.body.clone(),
             confidence: m.confidence,
             status: m.status.clone(),
             tags: m.tags.clone(),
             sources: m.sources.clone(),
             created_at: now.clone(),
             modified_at: now,
             last_accessed_at: None,
             expires_at: m.expires_at.clone(),
             trigger_at: m.trigger_at.clone(),
             fired_at: m.fired_at.clone(),
             occurred_at,
         })
     }
     ```

     文档里「写入列与返回值同 add_memory 旧实现逐字节一致（零漂移）」一句改成「写入列与返回值同 add_memory 一致（含 occurred_at 缺省 = 创建时刻）」。
   - `update_memory` 的 SQL 与参数尾部：

     ```rust
             "UPDATE memories SET type = ?1, scope = ?2, title = ?3, body = ?4, confidence = ?5, \
              status = ?6, tags = ?7, sources = ?8, modified_at = ?9, expires_at = ?10, \
              trigger_at = ?11, fired_at = ?12, occurred_at = COALESCE(?14, occurred_at) \
              WHERE id = ?13 AND NOT (status = 'archived' AND ?6 != 'archived')",
             params![
                 m.type_.as_str(),
                 m.scope,
                 m.title,
                 m.body,
                 m.confidence,
                 m.status.as_str(),
                 serde_json::to_string(&m.tags)?,
                 serde_json::to_string(&m.sources)?,
                 now,
                 m.expires_at,
                 m.trigger_at,
                 m.fired_at,
                 id,
                 m.occurred_at
             ],
     ```

     rustdoc 末尾追加一行 `/// occurred_at：None = 保留库内现值（COALESCE），Some = 设值。`。
   - `rollback_memory` 的 SQL `modified_at = ?10 WHERE id = ?11` 改成 `modified_at = ?10, occurred_at = COALESCE(?12, occurred_at) WHERE id = ?11`，`params!` 的 `id` 之后加 `s.occurred_at`；文档「含 status 与 created_at」改成「含 status、created_at 与 occurred_at（快照缺键则保留现值）」。
   - `memory_snapshot_json` 的 `"last_accessed_at": m.last_accessed_at,` 之后加 `"occurred_at": m.occurred_at,`。
   - `SnapshotRow` 的 `created_at` 字段之后加：

     ```rust
         /// 业务发生时间：缺键（列落地前的旧 12 键快照）→ None = 回滚保留现值。
         #[serde(default)]
         pub(crate) occurred_at: Option<String>,
     ```

     其文档里的「只取 9 字段」改「只取 10 字段」。

2. `crates/lingtai-store/src/pg/memories.rs`：
   - 文件尾部（`row_to_memory` 之前）新增助手：

     ```rust
     /// `NewMemory.occurred_at` → TIMESTAMPTZ 绑定值（INSERT 两口共用）：`Some`
     /// 取解析时刻（入参经 `Lingtai::add` 归一；解析失败按缺省，防御性口径同
     /// expires_at）；`None` = 创建时刻（与 created_at 同值）。
     fn occurred_dt(m: &NewMemory, now: DateTime<Utc>) -> DateTime<Utc> {
         m.occurred_at
             .as_deref()
             .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
             .map(|dt| dt.with_timezone(&Utc))
             .unwrap_or(now)
     }
     ```

   - `add_memory`：SQL 字符串换成

     ```rust
             "INSERT INTO memories (id, type, scope, title, body, confidence, status, tags, \
              sources, created_at, modified_at, last_accessed_at, expires_at, trigger_at, \
              fired_at, occurred_at)
              VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, NULL, $12, $13, $14, $15)
              RETURNING {MEMORY_COLS}"
     ```

     绑定链末尾（`fired_at` 那个 `.bind(…)` 之后）加 `.bind(occurred_dt(m, now))`。
   - `insert_memory_tx`：SQL 换成与上面 `add_memory` 逐字相同的两条字符串（`let row = sqlx::query(&format!(` 之后整体替换）；把两处 `.bind(Utc::now())` 改成函数体开头 `let now = Utc::now();` + `.bind(now).bind(now)`（不变量：走缺省时创建时刻与发生时间是同一个 `now`——否则两值差几微秒，导出会给该行误写 `occurred_at:` 键；Task 2 Step 5 之后两处提案行恒带继承值，这里只是守住不变量），链尾加 `.bind(occurred_dt(m, now))`；文档里「列清单含 trigger_at/fired_at」改成「列清单含 trigger_at/fired_at/occurred_at」。
   - `update_memory`：SQL `fired_at = $12 \` 之后、`WHERE id = $13` 之前插 `occurred_at = COALESCE($14::timestamptz, occurred_at) \`；`.bind(id)` 之后加

     ```rust
             // occurred_at：None（NULL）= 保留现值，Some = 设值（编辑面已归一）
             .bind(
                 m.occurred_at
                     .as_deref()
                     .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                     .map(|dt| dt.with_timezone(&Utc)),
             )
     ```

   - `rollback_memory`：SQL `modified_at = $10 WHERE id = $11 RETURNING` 改 `modified_at = $10, occurred_at = COALESCE($12::timestamptz, occurred_at) WHERE id = $11 RETURNING`；`.bind(id)` 之后加

     ```rust
             .bind(
                 s.occurred_at
                     .as_deref()
                     .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                     .map(|dt| dt.with_timezone(&Utc)),
             )
     ```

     文档「含 status 与 created_at」同款补 `occurred_at`。

3. `scripts/accept-m3.sh` 段 C：两处 `DROP = ("id", "modified_at")` 都改成 `DROP = ("id", "modified_at", "occurred_at")`，其上方两行注释（`# 逐字段 diff：剔除 id/modified_at（两库各自生成 ULID 与写入时刻，且 PG 微秒/` 与 `#  SQLite 纳秒精度差——T3 已记录；其余字段须完全一致）`）改成 `# 逐字段 diff：剔除 id/modified_at/occurred_at（两库各自生成 ULID 与写入时刻，且 PG 微秒/` 与 `#  SQLite 纳秒精度差——T3 已记录；occurred_at 缺省 = 各自的写入时刻，显式设值的` + 下一行 `#  跨后端等价由 store 双后端矩阵用例锁；其余字段须完全一致）`——「PG 微秒 / SQLite 纳秒精度差」那句说明保留。

4. 跑：

   ```bash
   cargo test -p lingtai-store occurred_at
   cargo test -p lingtai-store
   cargo build --workspace --all-targets
   cargo clippy --workspace --all-targets -- -D warnings
   cargo fmt --all && cargo fmt --all -- --check
   ```

   Expected（GREEN）：新用例五条全绿——双后端四条（`occurred_at_insert_default_and_explicit`、`occurred_at_null_row_reads_back_created_at`、`occurred_at_update_none_keeps_some_sets`、`occurred_at_snapshot_rollback_and_as_of`，sqlite + pg 两臂上各跑一遍，用例体内按 `[{name}]` 标臂）与 sqlite 侧的 `parse_snapshot_full_roundtrips_thirteen_keys`；`cargo test -p lingtai-store` 末尾各 `test result: ok.`；输出里不出现 `skip-warn`。lint 两门无输出 / `Finished`。

- [ ] **Step 10: 提交**

```bash
cd /private/tmp/lt-occam-j-wt
git add -A
git commit -m "feat(store): memories 加业务发生时间列 occurred_at——SQLite v28 / PG v29 迁移、读写回落与版本快照第 13 键"
```

---

### Task 2: 归一单点与写入面

`normalize_occurred_at` 归一函数；`MemoryService::add` 第三个归一块（覆盖 REST save、`memory_add`、upsert 的 create 分支）；`memory_edit` / `memory_deprecate` 的提案行继承目标的发生时间（R-J-13）；读出面键 `MemoryDto.occurred_at`（两处 `to_dto`）——写入口接上之后响应要能带出该键，所以先于各写入用例落地；`MemoryAddRequest` / `MemoryAddParams` 可选键；`memory_add` 拆分抽取出的每条继承请求值；PATCH 与 upsert 的 update 分支在 handler 归一（传 = 设值，不传 = 保留）。

**Files:**
- Modify: `crates/lingtai-store/src/backend/validators.rs`（新增 `normalize_occurred_at`）
- Test: `crates/lingtai-store/src/backend/tests.rs`
- Modify: `crates/lingtai-store/src/sqlite/memories.rs`、`crates/lingtai-store/src/pg/memories.rs`（`propose_memory_edit` / `propose_memory_deprecation` 四处提案行）
- Test: `crates/lingtai-store/src/dual_tests/occurred_at.rs`（Task 1 新建）、`crates/lingtai-mcp/src/lib_tests.rs`
- Modify: `crates/lingtai-mcp/src/lib.rs`（`MemoryDto`）、`crates/lingtai-mcp/src/direct.rs`（`to_dto`）、`crates/lingtai-server/src/api/mod.rs`（`to_dto`）
- Modify（测试字面量补字段）: `MemoryDto { … }` 测试夹具 16 处 / 8 个文件（见 Step 6）
- Modify: `crates/lingtai-memory/src/service.rs`（`add`）
- Test: `crates/lingtai-memory/src/facade.rs`（内嵌 `mod tests`）
- Modify: `crates/lingtai-mcp/src/lib.rs`（`MemoryAddRequest`、`MemoryAddParams`、`memory_add` 的请求组装）
- Modify: `crates/lingtai-mcp/src/direct.rs`（`add_extracted`、普通 `add`）
- Test: `crates/lingtai-mcp/tests/direct.rs`
- Modify: `crates/lingtai-server/src/api/memories.rs`（`PatchMemoryRequest` + `patch_memory`、`UpsertBySourceRequest` + `upsert_by_source`）
- Test: `crates/lingtai-server/tests/occurred_at.rs`（新建）

**Interfaces:**
- Produces: `lingtai_store::backend::normalize_occurred_at(&str) -> anyhow::Result<String>`（经 `backend/mod.rs` 的 `pub use validators::*;` 对外）；`lingtai_mcp::MemoryDto.occurred_at: String`（恒在，`#[serde(default)]`——Task 4 起的换轴用例与 Task 6 的 eval 都消费它）；wire 可选键 `occurred_at`（save / `memory_add` / PATCH / upsert-by-source）；提案行继承目标 `occurred_at`（store 两后端）。

- [ ] **Step 1: 归一函数（先写测试）**

1. `crates/lingtai-store/src/backend/tests.rs` 的 `time_range_since_dt_ceil_to_microsecond` 之后新增：

   ```rust
   /// occurred_at 归一：带偏移入参 → UTC Z 纳秒定长串；非法 / 缺时区形态
   /// `Invalid`（文案含键名与 RFC3339 指引——REST 400 / MCP 工具错的语义源）。
   #[test]
   fn normalize_occurred_at_normalizes_offset_and_rejects_bad() {
       assert_eq!(
           normalize_occurred_at("2024-03-12T09:00:00+08:00").unwrap(),
           "2024-03-12T01:00:00.000000000Z"
       );
       for bad in ["not-a-date", "2024-03-12T09:00:00", "2024-03-12"] {
           let err = normalize_occurred_at(bad).unwrap_err();
           assert!(
               matches!(
                   err.downcast_ref::<CoreError>(),
                   Some(CoreError::Invalid(_))
               ),
               "{bad:?} 应 Invalid：{err:#}"
           );
           let msg = format!("{err:#}");
           assert!(
               msg.contains("occurred_at") && msg.contains("RFC3339"),
               "文案含键名与格式指引：{msg}"
           );
       }
   }
   ```

2. `cargo test -p lingtai-store normalize_occurred_at` → Expected（RED）：编译错 `cannot find function normalize_occurred_at`。

- [ ] **Step 2: 归一函数实现**

`crates/lingtai-store/src/backend/validators.rs` 的 `normalize_trigger_at` 之后新增：

```rust
/// 写入面 occurred_at（业务发生时间）归一：RFC3339 解析 → UTC Z 纳秒
/// 定长串（[`normalize_trigger_at`] 同族同形）。非法形态 `Invalid`
/// （REST 400 / MCP 工具错）；**不校验方向**——过去时间是一级的主用例。
pub fn normalize_occurred_at(raw: &str) -> anyhow::Result<String> {
    let t = chrono::DateTime::parse_from_rfc3339(raw)
        .map_err(|e| CoreError::Invalid(format!("occurred_at must be RFC3339: {e}")))?;
    Ok(t.with_timezone(&chrono::Utc)
        .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true))
}
```

`cargo test -p lingtai-store normalize_occurred_at` → Expected（GREEN）：`normalize_occurred_at_normalizes_offset_and_rejects_bad ... ok`。

- [ ] **Step 3: 写入门面归一（先写测试）**

`crates/lingtai-memory/src/facade.rs` 内嵌 `mod tests`（`nm()` 已在）在 `facade_roundtrip` 之后新增：

```rust
    /// 写入门面的 occurred_at 归一单点：带偏移入参落库为 UTC Z 纳秒定长
    /// 串；缺省取创建时刻；非法形态 Invalid 上抛（不静默落缺省）。
    #[tokio::test]
    async fn add_normalizes_occurred_at_and_defaults_to_now() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        let dated = lt
            .add(NewMemory {
                occurred_at: Some("2024-03-12T09:00:00+08:00".into()),
                ..nm("去年三月上线了网关限流")
            })
            .await
            .unwrap();
        assert_eq!(dated.occurred_at, "2024-03-12T01:00:00.000000000Z", "归一落库");
        let plain = lt.add(nm("不带发生时间的普通记忆正文")).await.unwrap();
        assert_eq!(plain.occurred_at, plain.created_at, "缺省 = 创建时刻");
        let err = lt
            .add(NewMemory {
                occurred_at: Some("not-a-date".into()),
                ..nm("发生时间格式错误的记忆正文")
            })
            .await
            .unwrap_err();
        assert!(
            matches!(
                err.downcast_ref::<lingtai_types::model::CoreError>(),
                Some(lingtai_types::model::CoreError::Invalid(_))
            ),
            "非法形态应 Invalid：{err:#}"
        );
        let rows = lt
            .store
            .list_memories(None, None, None, None, None, 10, 0)
            .await
            .unwrap();
        assert_eq!(rows.len(), 2, "非法写入不留行");
    }

    /// 更新路径不经门面归一（编辑面 handler 归一的既有口径）：`None` =
    /// 保留旧值，`Some` = 按给定串**原样**设值（入参是已归一的定宽串）。
    #[tokio::test]
    async fn update_keeps_occurred_at_unless_given() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        let m = lt
            .add(NewMemory {
                occurred_at: Some("2024-03-12T01:00:00Z".into()),
                ..nm("带发生时间的原始正文内容")
            })
            .await
            .unwrap();
        let kept = lt
            .update(&m.id, &nm("只改正文的更新内容足够长"), "human:hjx", "edit")
            .await
            .unwrap();
        assert_eq!(kept.occurred_at, "2024-03-12T01:00:00.000000000Z", "None 保留");
        let set = lt
            .update(
                &m.id,
                &NewMemory {
                    occurred_at: Some("2025-01-02T03:04:05.000000000Z".into()),
                    ..nm("同时改发生时间的更新正文")
                },
                "human:hjx",
                "edit",
            )
            .await
            .unwrap();
        assert_eq!(set.occurred_at, "2025-01-02T03:04:05.000000000Z", "Some 设值");
    }
```

（`nm()` 的夹具是 semantic 类型，正文都 ≥ 10 字符。）

`cargo test -p lingtai-memory --lib occurred_at` → Expected（RED）：失败于 `归一落库`（库里是原串 `2024-03-12T09:00:00+08:00`——SQLite 原样存、没归一），并在 `非法形态应 Invalid` 处失败（非法串被当普通记忆写入）。`cargo test -p lingtai-memory --lib update_keeps` → 落笔即绿（store 层的保留 / 设值 Task 1 已实现）：它是回归锁，锁「门面 `update` 不归一、原样落串」这一既有口径——所以入参给的是已归一的定宽串，不给带偏移的串（SQLite 会原样存、PG 会解析后回定宽串，两后端在未归一入参上本就不等价）；「归一发生在 handler」的证据在 Step 9 写的 PATCH 与 upsert 端到端用例（Step 10 转绿）。

- [ ] **Step 4: 门面归一实现**

`crates/lingtai-memory/src/service.rs` 的 `add`：文档里「expires_at/trigger_at 归一单点在此」改成「expires_at/trigger_at/occurred_at 归一单点在此」；`trigger_at` 归一块之后、`let mem = self.store.memories().add_memory(&m).await?;` 之前加第三个归一块：

```rust
        let m = match m.occurred_at {
            None => m,
            Some(raw) => {
                let normalized = lingtai_store::backend::normalize_occurred_at(&raw)?;
                NewMemory {
                    occurred_at: Some(normalized),
                    ..m
                }
            }
        };
```

`cargo test -p lingtai-memory --lib occurred_at`、`cargo test -p lingtai-memory --lib update_keeps` → Expected（GREEN）：两条 `ok`。

- [ ] **Step 5: 提案行继承目标的发生时间（R-J-13；先写双后端用例）**

`memory_edit` / `memory_deprecate` 的提案行讲的是目标那件事——发生时间继承目标原件（与 audit 的更正条同理），不取提案自己的创建时刻。

1. `crates/lingtai-store/src/dual_tests/occurred_at.rs` 末尾追加（`nm` / `patch_of` 经 `use super::harness::*` 在域；`nm()` 夹具是 pending 行，提案要求目标是 active——状态用全路径写，不为它多加一行 `use`）：

   ```rust
   /// 提案行继承目标的发生时间（R-J-13）：edit 与 deprecate 两类提案讲的是
   /// 目标那件事——目标是显式设值行时，提案读回同一个值而不是提案的创建时刻。
   #[tokio::test]
   async fn proposal_rows_inherit_target_occurred_at() {
       let h = harness().await;
       for (name, b) in &h.cases {
           let mut target = nm("提案目标的原始正文，讲的是去年三月那件事");
           target.status = lingtai_types::model::MemoryStatus::Active;
           target.occurred_at = Some(EARLY.into());
           let t = b.add_memory(&target).await.unwrap();
           let e = b
               .propose_memory_edit(&t.id, &patch_of("编辑提案的替换正文，至少十个字符"))
               .await
               .unwrap();
           assert_eq!(e.occurred_at, EARLY, "[{name}] edit 提案继承目标");
           assert_ne!(e.occurred_at, e.created_at, "[{name}] 不是提案自己的创建时刻");

           // 单开提案互斥：deprecate 换一个目标
           let t2 = b.add_memory(&target).await.unwrap();
           let d = b
               .propose_memory_deprecation(&t2.id, "弃用理由：这件事已经不成立了")
               .await
               .unwrap();
           assert_eq!(d.occurred_at, EARLY, "[{name}] deprecate 提案继承目标");
       }
   }
   ```

   `cargo test -p lingtai-store proposal_rows_inherit`（`<ENV+DSN>`）→ Expected（RED）：两臂都失败于 `edit 提案继承目标`（Task 1 把四处提案字面量填了 `None`——提案行落的是自己的创建时刻）。
2. 实现四处字面量：`crates/lingtai-store/src/sqlite/memories.rs` 的 `propose_memory_edit` 与 `propose_memory_deprecation`、`crates/lingtai-store/src/pg/memories.rs` 的同名两处，把 Task 1 填的 `occurred_at: None,` 改成

   ```rust
           // 发生时间继承目标（提案讲的是同一件事——R-J-13）
           occurred_at: Some(target.occurred_at.clone()),
   ```

   sqlite 侧 `propose_memory_edit` 的 rustdoc「未传字段继承目标」保持不动（语义本来就对）。本步之后 PG `insert_memory_tx` 的两处调用恒带 `Some`——`occurred_dt` 的 `None` 分支只剩 `add_memory` 在走，缺省语义由 Task 1 的 `occurred_at_insert_default_and_explicit` 锁。
3. 重跑 → Expected（GREEN）：两臂 `ok`。

- [ ] **Step 6: 读出面键 `MemoryDto.occurred_at`（先红后绿）**

写入口一旦接上，响应就要能带出该键（Step 7 / Step 9 的用例都断言响应体里的 `occurred_at`），所以读出键先落地。

1. `crates/lingtai-mcp/src/lib_tests.rs` 的测试模块内（`use super::*;` 已带 `MemoryDto`）新增：

   ```rust
   /// 读键恒在：缺 `occurred_at` 的旧版 wire 可反序列化（回空串——eval 的 mock
   /// 形态），序列化恒带该键。
   #[test]
   fn memory_dto_occurred_at_key_always_serialized() {
       let raw = r#"{"id":"01","type":"semantic","scope":"personal:hjx","title":null,"body":"b","confidence":0.5,"status":"active","tags":[],"sources":[],"modified_at":"2026-11-21T00:00:00Z"}"#;
       let dto: MemoryDto = serde_json::from_str(raw).unwrap();
       assert_eq!(dto.occurred_at, "", "旧版 wire（无该键）回空串");
       let v = serde_json::to_value(&dto).unwrap();
       assert_eq!(v["occurred_at"], "", "序列化恒带键");
   }
   ```

   `cargo test -p lingtai-mcp --lib memory_dto_occurred_at` → Expected（RED）：编译错 `error[E0609]: no field \`occurred_at\` on type \`MemoryDto\``。
2. `crates/lingtai-mcp/src/lib.rs` 的 `MemoryDto`：`pub modified_at: String,` 之后加

   ```rust
       /// 业务发生时间（RFC3339 UTC 归一串）——这条记忆所述的事发生或被得知的
       /// 时刻；库里缺值的行回落创建时刻。**恒在**（不 skip）：Agent 靠它回答「这件事
       /// 什么时候发生」；旧版 wire 缺键时反序列化回空串。
       #[serde(default)]
       pub occurred_at: String,
   ```

3. 两处 `to_dto`——`crates/lingtai-mcp/src/direct.rs` 与 `crates/lingtai-server/src/api/mod.rs`——在 `modified_at: m.modified_at.clone(),` 之后各加一行 `occurred_at: m.occurred_at.clone(),`。
4. `MemoryDto { … }` 测试夹具按编译器补字段（定位命令同 Task 1 Step 6；批 A 尖端 `7549f0ab` 上 16 处字面量 / 8 个文件）：`crates/lingtai-cli/src/cli/commands/` 下 `eval/tests/{pipeline,qa}.rs`、`generate.rs`（三个 `dto` 助手）、`list_active.rs`、`memories/profile.rs`、`pull.rs`，与 `crates/lingtai-mcp/src/lib_tests.rs`（三处）、`crates/lingtai-mcp/tests/direct.rs`（五处）——一律在 `modified_at: …,` 之后加同值的 `occurred_at`（如 `occurred_at: "2026-11-21T00:00:00Z".to_string(),`）。`crates/lingtai-server/src/api/entities.rs` 的 `EntitySourceMemoryDto` 是另一个结构体，不在其列。
5. 跑 `cargo test -p lingtai-mcp --lib memory_dto_occurred_at` → Expected（GREEN）：`ok`。两处 `to_dto` 的投影由 Step 8（MCP wire）与 Step 10（REST 响应）的用例锁。

- [ ] **Step 7: MCP 写入面（先写 wire 测试）**

`crates/lingtai-mcp/tests/direct.rs` 在 `m96_memory_add_trigger_at_wire_normalized_and_zero_drift` 之后新增（`wire_text` 助手在同文件）：

```rust
/// memory_add 的 occurred_at wire：带键 → 响应与落库都是归一串；缺省 →
/// 响应仍带 `occurred_at` 键（读出面恒有值 = 创建时刻）；非法形态 → 工具错
/// （文案含键名与 RFC3339 指引）。
#[tokio::test]
async fn memory_add_occurred_at_wire_normalized_and_default() {
    use rmcp::ServiceExt;

    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let b = DirectBackend::with_defaults(lt.clone());
    let ms = MemServer::new(Arc::new(b), "personal:default");
    let (srv_tx, cli_tx) = tokio::io::duplex(8192);
    let srv = tokio::spawn(async move {
        ms.serve(srv_tx).await?.waiting().await?;
        anyhow::Ok(())
    });
    let client = ().serve(cli_tx).await.unwrap();

    let (is_err, text) = wire_text(
        &client,
        "memory_add",
        serde_json::json!({
            "type": "episodic",
            "body": "2024 年 3 月 12 日上午上线了网关限流",
            "occurred_at": "2024-03-12T09:00:00+08:00",
        }),
    )
    .await;
    assert!(!is_err, "合法 occurred_at 不应报错: {text}");
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["occurred_at"], "2024-03-12T01:00:00.000000000Z", "响应 wire 呈现归一串: {v}");
    let row = lt.get(v["id"].as_str().unwrap()).await.unwrap().unwrap();
    assert_eq!(row.occurred_at, "2024-03-12T01:00:00.000000000Z", "落库归一");

    let (is_err, text) = wire_text(
        &client,
        "memory_add",
        serde_json::json!({"type": "episodic", "body": "不带发生时间的普通记忆正文"}),
    )
    .await;
    assert!(!is_err, "{text}");
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    let row = lt.get(v["id"].as_str().unwrap()).await.unwrap().unwrap();
    assert_eq!(v["occurred_at"], row.created_at.as_str(), "缺省带键 = 创建时刻: {v}");

    let (is_err, text) = wire_text(
        &client,
        "memory_add",
        serde_json::json!({
            "type": "episodic",
            "body": "发生时间格式错误的记忆正文",
            "occurred_at": "not-a-date",
        }),
    )
    .await;
    assert!(is_err, "非法 occurred_at 须报错: {text}");
    assert!(
        text.contains("occurred_at") && text.contains("RFC3339"),
        "文案含键名与格式指引: {text}"
    );

    client.cancel().await.unwrap();
    srv.await.unwrap().unwrap();
}
```

`cargo test -p lingtai-mcp --test direct occurred_at_wire` → Expected（RED）：运行时失败——`occurred_at` 入参被 schema 忽略、落库取缺省，响应键带的是创建时刻，断言 `响应 wire 呈现归一串` 失败（left 是创建时刻，不是 `2024-03-12T01:00:00.000000000Z`）。

- [ ] **Step 8: MCP 写入面实现**

1. `crates/lingtai-mcp/src/lib.rs`：
   - `MemoryAddRequest` 的 `expires_at` 字段之后加：

     ```rust
         /// 业务发生时间（RFC3339）——这条记忆所述的事发生或被得知的时刻。
         /// additive 键（不传 = 缺省：取创建时刻）。落库前归一（`Lingtai::add`
         /// 单点，非法形态 400/Invalid）。**skip None**：请求 wire 不带 null 键。
         #[serde(default, skip_serializing_if = "Option::is_none")]
         pub occurred_at: Option<String>,
     ```

   - `MemoryAddParams` 的 `trigger_at` 字段之后加：

     ```rust
         /// When the remembered event happened, or when you learned it
         /// (RFC3339 with timezone). Set it whenever the user mentions a
         /// date or a relative time; omit for timeless facts (defaults to now).
         #[serde(default)]
         occurred_at: Option<String>,
     ```

   - `memory_add` 的请求组装（`trigger_at: p.trigger_at,` 旁）加 `occurred_at: p.occurred_at,`。
2. `crates/lingtai-mcp/src/direct.rs`：
   - `add_extracted` 的 `NewMemory` 字面量把 Task 1 Step 6 补的 `occurred_at: None` 改成：

     ```rust
                 // 拆分出的每条继承请求值（讲的是同一件事的同一个时刻）
                 occurred_at: req.occurred_at.clone(),
     ```

   - 普通 `add` 的字面量改成 `occurred_at: req.occurred_at,`（放在 `expires_at: req.expires_at,` 之后）。
   - `add_extracted` 的 rustdoc 里「trigger_at/expires_at 不继承」一句之后（括号说明仍在句末）补「；occurred_at 继承请求值（讲的是同一件事的同一个时刻）」。

`cargo test -p lingtai-mcp` → Expected（GREEN）：新用例 `ok`；`tests/rest.rs` 的请求体精确锁照绿（`skip_serializing_if` 让不带的请求 wire 逐字节不变）。

- [ ] **Step 9: REST 写入面（先写端到端测试）**

新建 `crates/lingtai-server/tests/occurred_at.rs`：

```rust
//! REST 面业务发生时间端到端：save 可选键（归一 201 / 非法 400 / 缺省 = 创建时刻）、
//! PATCH（设值 / 不传保留 / 非法 400）、upsert-by-source（create 设值 / update 保旧与设值
//! / 非法 400）、`since` / `until` 按发生时间过滤（列表与检索两面）。

mod common;

use common::DataDir;
use std::path::Path;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use lingtai_mcp::{DirectBackend, MemServer};
use lingtai_memory::Lingtai;
use lingtai_server::{AppState, build_router};
use lingtai_types::model::{MemoryStatus, MemoryType, NewMemory};
use tower::ServiceExt;

/// 无鉴权态 AppState（prospective.rs 同款）。
fn state_with(dir: &Path) -> (Arc<Lingtai>, axum::Router) {
    let lt = Arc::new(Lingtai::open(dir).unwrap());
    let backend = Arc::new(DirectBackend::new(
        lt.clone(),
        "personal:hjx",
        "default",
        None,
    ));
    let st = AppState {
        system_config: Default::default(),
        lt: lt.clone(),
        governance: lingtai_server::governance::GovernanceGate::default(),
        session_summary: lingtai_server::session_summary::GenState::default(),
        mcp: MemServer {
            backend,
            default_scope: "personal:hjx".into(),
            skills_supply: true,
        },
        ldap: None,
        ldap_verifier: None,
        rate_limiter: None,
        auth_fail: std::sync::Arc::new(lingtai_server::rate_limit::AuthFailThrottle::new()),
        oauth: None,
        metrics: None,
    };
    (lt, build_router(st))
}

async fn req(
    app: &axum::Router,
    method: &str,
    uri: &str,
    body: Option<String>,
) -> (StatusCode, serde_json::Value) {
    let mut b = Request::builder().method(method).uri(uri);
    if body.is_some() {
        b = b.header("content-type", "application/json");
    }
    let resp = app
        .clone()
        .oneshot(b.body(Body::from(body.unwrap_or_default())).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let v = if bytes.is_empty() {
        serde_json::Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::String(
            String::from_utf8_lossy(&bytes).into_owned(),
        ))
    };
    (status, v)
}

/// 直落一条 active 行（检索面可见——REST save 落 pending，不进缺省命中集）。
async fn seed(
    lt: &Lingtai,
    body: &str,
    occurred_at: Option<&str>,
) -> lingtai_types::model::Memory {
    lt.add(NewMemory {
        type_: MemoryType::Semantic,
        scope: "personal:hjx".into(),
        title: Some("发生时间种子行".into()),
        body: body.into(),
        confidence: 0.6,
        status: MemoryStatus::Active,
        tags: vec![],
        sources: vec![],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: occurred_at.map(str::to_string),
    })
    .await
    .unwrap()
}

/// 2100-01-01 的 epoch 秒：upsert 的 mtime 仲裁恒不触发 skipped_stale。
const FRESH_MTIME: u64 = 4_102_444_800;

/// upsert-by-source 的请求外壳（source 固定，mtime 取 FRESH_MTIME）。
async fn post_upsert(app: &axum::Router, body: &str) -> (StatusCode, serde_json::Value) {
    req(
        app,
        "POST",
        "/api/memories/upsert-by-source",
        Some(format!(
            r#"{{"source":"lt:file:occurred/seed.md","mtime":{FRESH_MTIME},{body}}}"#
        )),
    )
    .await
}

#[tokio::test]
async fn rest_save_occurred_at_normalized_invalid_400_and_default() {
    let dir = DataDir::new();
    let (lt, app) = state_with(dir.path());

    let (s, v) = req(
        &app,
        "POST",
        "/api/memories",
        Some(
            r#"{"type":"episodic","body":"去年三月上线了网关限流","occurred_at":"2024-03-12T09:00:00+08:00"}"#
                .into(),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    assert_eq!(v["occurred_at"], "2024-03-12T01:00:00.000000000Z", "响应带归一串");
    let row = lt.get(v["id"].as_str().unwrap()).await.unwrap().unwrap();
    assert_eq!(row.occurred_at, "2024-03-12T01:00:00.000000000Z", "落库归一");

    let (s, v) = req(
        &app,
        "POST",
        "/api/memories",
        Some(r#"{"type":"episodic","body":"不带发生时间的普通记忆"}"#.into()),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let row = lt.get(v["id"].as_str().unwrap()).await.unwrap().unwrap();
    assert_eq!(v["occurred_at"], row.created_at.as_str(), "缺省带键 = 创建时刻");

    let (s, v) = req(
        &app,
        "POST",
        "/api/memories",
        Some(
            r#"{"type":"episodic","body":"发生时间格式错误的记忆","occurred_at":"not-a-date"}"#
                .into(),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    let msg = v["error"].as_str().unwrap();
    assert!(
        msg.contains("occurred_at") && msg.contains("RFC3339"),
        "文案含键名与格式指引：{msg}"
    );
}

#[tokio::test]
async fn rest_patch_occurred_at_set_keep_and_invalid() {
    let dir = DataDir::new();
    let (lt, app) = state_with(dir.path());
    let m = seed(&lt, "补丁语义种子行的正文内容", None).await;
    let uri = format!("/api/memories/{}", m.id);

    let (s, v) = req(
        &app,
        "PATCH",
        &uri,
        Some(r#"{"occurred_at":"2024-03-12T01:00:00Z"}"#.into()),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["occurred_at"], "2024-03-12T01:00:00.000000000Z", "传 = 归一设值");

    let (s, v) = req(
        &app,
        "PATCH",
        &uri,
        Some(r#"{"body":"补丁只改正文的更新内容"}"#.into()),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["occurred_at"], "2024-03-12T01:00:00.000000000Z", "不传保留");

    let (s, v) = req(
        &app,
        "PATCH",
        &uri,
        Some(
            r#"{"body":"不应落库的补丁正文内容","occurred_at":"2024-03-12"}"#.into(),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert!(v["error"].as_str().unwrap().contains("occurred_at"), "{v}");
    let row = lt.get(&m.id).await.unwrap().unwrap();
    assert_eq!(row.body, "补丁只改正文的更新内容", "非法补丁整体不落库");
    assert_eq!(row.occurred_at, "2024-03-12T01:00:00.000000000Z");
}

#[tokio::test]
async fn rest_upsert_occurred_at_create_update_and_invalid() {
    let dir = DataDir::new();
    let (lt, app) = state_with(dir.path());

    // create 分支：带键 → 门面归一落库
    let (s, v) = post_upsert(&app, r#""body":"upsert 首版正文","occurred_at":"2024-03-12T09:00:00+08:00""#).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["created"], true, "{v}");
    let id = v["id"].as_str().unwrap().to_string();
    let row = lt.get(&id).await.unwrap().unwrap();
    assert_eq!(row.occurred_at, "2024-03-12T01:00:00.000000000Z", "create 分支设值");

    // update 分支：不传保旧
    let (s, v) = post_upsert(&app, r#""body":"upsert 第二版正文不带发生时间键""#).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["created"], false, "{v}");
    let row = lt.get(&id).await.unwrap().unwrap();
    assert_eq!(row.body, "upsert 第二版正文不带发生时间键");
    assert_eq!(row.occurred_at, "2024-03-12T01:00:00.000000000Z", "update 分支不传保旧");

    // update 分支：传键设值
    let (s, v) = post_upsert(
        &app,
        r#""body":"upsert 第三版正文改发生时间","occurred_at":"2025-05-06T07:08:09Z""#,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let row = lt.get(&id).await.unwrap().unwrap();
    assert_eq!(row.occurred_at, "2025-05-06T07:08:09.000000000Z", "update 分支设值");

    // update 分支非法 → 400，行不动（归一在 handler）
    let (s, v) = post_upsert(&app, r#""body":"不应落库的 upsert 正文内容","occurred_at":"bad""#).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert!(v["error"].as_str().unwrap().contains("occurred_at"), "{v}");
    let row = lt.get(&id).await.unwrap().unwrap();
    assert_eq!(row.body, "upsert 第三版正文改发生时间", "非法更新不落库");
}
```

`cargo test -p lingtai-server --test occurred_at` → Expected（RED）：**运行时**红——PATCH / upsert 的请求结构体还没有 `occurred_at` 字段（serde 忽略未知键，编译无碍）。`rest_save_…` 在本步其实已绿（REST save 走的 `MemoryAddRequest` 在 Step 8 已接上、响应键在 Step 6 已带出）——它是回归锁；真正红的是 `rest_patch_…` 的 `传 = 归一设值` 与 `rest_upsert_…` 的 `create 分支设值`。以实际失败消息为准。

- [ ] **Step 10: REST 写入面实现**

`crates/lingtai-server/src/api/memories.rs`：

1. `PatchMemoryRequest` 的 `trigger_at` 字段之后加：

   ```rust
       /// 业务发生时间——传合法 RFC3339 = 归一设值；不传 = 保留库内现值
       /// （显式清空不做双态，同 expires_at）。非法形态 400。
       #[serde(default)]
       occurred_at: Option<String>,
   ```

2. `patch_memory` 的 async 块里 `(trigger_at, fired_at)` 求值之后加：

   ```rust
           // occurred_at 传入即归一（fail-fast 400）；不传传 None——store 层
           // COALESCE 保留库内现值（缺值行保持 NULL，不钉回落值）
           let occurred_at = match &req.occurred_at {
               Some(raw) => Some(lingtai_store::backend::normalize_occurred_at(raw)?),
               None => None,
           };
   ```

   `merged` 字面量把 Task 1 补的 `occurred_at: None` 改成 `occurred_at,`。
3. `UpsertBySourceRequest` 的 `fired_at` 字段之后加：

   ```rust
       /// 业务发生时间（可选）——import（本家 mirror 格式）读回透传，语义同
       /// PATCH：传入即归一设值、不传保旧。
       #[serde(default)]
       occurred_at: Option<String>,
   ```

4. `upsert_by_source`：update 分支 `merged` 字面量的 `occurred_at: None` 改成

   ```rust
                   // 发生时间：传入即归一设值；不传传 None——store 层
                   // COALESCE 保旧（PATCH 同款，缺值行保持 NULL）
                   occurred_at: match &req.occurred_at {
                       Some(raw) => Some(lingtai_store::backend::normalize_occurred_at(raw)?),
                       None => None,
                   },
   ```

   create 分支字面量的 `occurred_at: None` 改成 `occurred_at: req.occurred_at.clone(),`（归一在 `Lingtai::add` 单点）。

`cargo test -p lingtai-server --test occurred_at` → Expected（GREEN）：三条 `ok`（PATCH 与 upsert 的用例同时证明归一确实落在 handler）。

- [ ] **Step 11: lint 与提交**

```bash
cargo build --workspace --all-targets
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all && cargo fmt --all -- --check
cargo test -p lingtai-server --test prospective
cd /private/tmp/lt-occam-j-wt
git add -A
git commit -m "feat(write): occurred_at 写入面——归一单点，save / memory_add / PATCH / upsert-by-source 可选键；提案行继承目标发生时间；读出面 DTO 键"
```

Expected: lint 无输出；`prospective` 套件照绿（相邻的 `trigger_at` 三态语义不受影响）。

---

### Task 3: dream 派生规则

encode 产物取会话段的事件时间（`parse_items` 加一个入参，调用点传 `t.at`）；upgrade 取簇成员最早；promote 两处与 audit 的更正条继承原件；profile 不设。不动任何 prompt——发生时间不经 LLM。

**Files:**
- Modify: `crates/lingtai-dream/src/encode.rs`（`parse_items` 签名与字面量、两处生产调用点、内嵌 `mod tests` 的 37 处调用）
- Modify: `crates/lingtai-dream/src/upgrade.rs`（`build_proposal`、内嵌测试）
- Modify: `crates/lingtai-dream/src/promote.rs`（L1 / L2 两处 `NewMemory` 字面量）
- Modify: `crates/lingtai-dream/src/audit_pass.rs`（更正条字面量）
- Test: `crates/lingtai-dream/tests/encode.rs`、`crates/lingtai-dream/tests/promote.rs`、`crates/lingtai-dream/tests/audit_pass.rs`

**Interfaces:**
- Produces: `parse_items(raw, scope, source, dir_project, at: &str) -> anyhow::Result<(Vec<NewMemory>, usize)>`（私有函数，加第五个入参）。

- [ ] **Step 1: encode 单元测试（先红）**

1. `crates/lingtai-dream/src/encode.rs` 内嵌 `mod tests` 开头（`use super::*;` 之后）加常量：

   ```rust
       /// 测试用会话事件时间（库内规范形态：UTC Z 纳秒定宽串）。
       const AT: &str = "2024-03-12T01:00:00.000000000Z";
   ```

2. 同模块在 `parse_items_accepts_optional_fields_and_empty_array` 之后新增：

   ```rust
       /// 发生时间取会话段的事件时间（`at` 原样进 `occurred_at`——归一在
       /// 写入门面；不经 LLM）。
       #[test]
       fn parse_items_takes_occurred_at_from_session_at() {
           let (items, bad) = parse_items(
               r#"[{"body":"统一用 pnpm。"},{"body":"tantivy 锁冲突先停旧实例。"}]"#,
               "personal:hjx",
               "lt:t:mac-1:2026-11-15:01jd",
               None,
               AT,
           )
           .unwrap();
           assert_eq!(bad, 0);
           assert!(items.iter().all(|m| m.occurred_at.as_deref() == Some(AT)));
       }
   ```

3. `cargo build -p lingtai-dream --tests` → Expected（RED）：`error[E0061]: this function takes 4 arguments but 5 arguments were supplied`（新测试）。

- [ ] **Step 2: `parse_items` 加入参并转绿**

1. 签名与文档：

   ```rust
   /// 返回 `(好条目, 坏条数)`。每条的发生时间取会话段的 `at`（事件时间，
   /// 调用点传 transcript 行的原值；归一在写入门面——不经 LLM）。
   #[allow(clippy::type_complexity)]
   fn parse_items(
       raw: &str,
       scope: &str,
       source: &str,
       dir_project: Option<&str>,
       at: &str,
   ) -> anyhow::Result<(Vec<NewMemory>, usize)> {
   ```

   （原文档末行的 `/// 返回 \`(好条目, 坏条数)\`。` 改成上面两行。）
2. 字面量里 Task 1 补的 `occurred_at: None` 改成：

   ```rust
           occurred_at: Some(at.to_string()),
   ```

3. 两处生产调用点（主路与 parse-fail 重试路）都改成：

   ```rust
   parse_items(&raw, &scope, &source, valid_project(&t.project), &t.at)
   ```

4. `mod tests` 里既有的 37 处 `parse_items(…)` 调用逐个补第五个实参 `AT`——用编译器定位：

   ```bash
   cargo build -p lingtai-dream --tests 2>&1 | grep -E "error\[E0061\]" -A 6 | grep -E "^\s+-->.*encode.rs"
   ```

   直到无输出。`mod tests` 里另有一处整字面量 `NewMemory { … }`（`normalize_or_drop_trigger_at_normalizes_or_fails_open` 的夹具）保持 `occurred_at: None`。

5. `cargo test -p lingtai-dream --lib parse_items` → Expected（GREEN）：`parse_items_takes_occurred_at_from_session_at ... ok`，既有 `parse_items_*` 用例照绿。

- [ ] **Step 3: encode 集成测试（会话事件时间 ≠ 写入时刻）**

`crates/lingtai-dream/tests/encode.rs` 在 `encode_creates_episodic_memories_and_advances_watermark` 之后新增：

```rust
/// encode 产物带业务发生时间 = 会话段的事件时间，不是写入时刻：事件时间
/// 落在过去时 occurred_at 早于 created_at；摘要行的 source 仍是会话指针。
#[tokio::test]
async fn encode_products_carry_session_event_time() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let at = "2024-03-12T01:00:00.000000000Z";
    lt.store
        .upsert_transcript_tristate_timed(
            &NewTranscript {
                owner: "default".into(),
                machine: "mac-1".into(),
                project: "lingtai".into(),
                session_id: "s-occurred".into(),
                agent: "claude-code".into(),
                content: r#"[{"role":"user","content":"去年三月我们上线了网关限流"}]"#.into(),
                untrusted: false,
            },
            Some(at),
        )
        .await
        .unwrap();

    let (_server, chat) = chat_returning(
        r#"[{"title":"网关限流上线","body":"上线了网关限流，突发上限是常规的两倍。","tags":["运维"],"type":"episodic"}]"#,
    )
    .await;
    let rep = encode_pass(
        Arc::clone(&lt),
        &chat,
        &chat,
        "default",
        20,
        false,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(rep.memories_created, 1);

    let mems = lt
        .store
        .list_memories(None, None, None, None, None, 10, 0)
        .await
        .unwrap();
    assert_eq!(mems.len(), 1);
    assert_eq!(mems[0].occurred_at, at, "发生时间 = 会话段事件时间");
    assert!(
        mems[0].occurred_at < mems[0].created_at,
        "事件时间（{at}）早于写入时刻（{}）",
        mems[0].created_at
    );
    assert!(
        mems[0].sources[0].starts_with("lt:t:mac-1:s-occurred:"),
        "source 仍是会话指针：{:?}",
        mems[0].sources
    );
}
```

Expected：Step 2 完成后直接绿（行为已由 Step 1–2 实现；本例锁的是端到端接线——调用点确实把 `t.at` 传进去）。若把 Step 2.3 的 `&t.at` 临时换成一个占位串，本例失败于 `发生时间 = 会话段事件时间`（变异核验手法，核完改回）。

- [ ] **Step 4: upgrade 取簇成员最早（先红后绿）**

1. `crates/lingtai-dream/src/upgrade.rs` 内嵌 `mod tests` 在 `build_proposal_rejects_bad_json_and_short_body` 之后新增：

   ```rust
       /// 发生时间取簇成员最早的一个（升格产物 = 多条场景记忆的去场景
       /// 结论，讲的是最早那次起就成立的事）。
       #[test]
       fn build_proposal_occurred_at_takes_earliest_member() {
           let mut cluster = vec![
               mem("personal:hjx", "01a"),
               mem("personal:hjx", "01b"),
               mem("personal:hjx", "01c"),
           ];
           cluster[0].occurred_at = "2026-05-02T00:00:00.000000000Z".into();
           cluster[1].occurred_at = "2026-05-01T00:00:00.000000000Z".into();
           cluster[2].occurred_at = "2026-05-03T00:00:00.000000000Z".into();
           let m = build_proposal(
               &cluster,
               r#"{"upgrade":true,"body":"数据库连接耗尽时部署 pgbouncer 缓解。"}"#,
           )
           .unwrap()
           .unwrap();
           assert_eq!(
               m.occurred_at.as_deref(),
               Some("2026-05-01T00:00:00.000000000Z"),
               "取簇内最早"
           );
       }
   ```

   （`mem()` 夹具的 `occurred_at` 在 Task 1 已按 `created_at` 同表达式补上。）
2. `cargo test -p lingtai-dream --lib build_proposal_occurred_at` → Expected（RED）：`取簇内最早` 处 `left: None`。
3. `build_proposal` 的字面量把 `occurred_at: None` 改成：

   ```rust
           // 发生时间 = 簇成员最早的一个（读出面恒有值，定宽串字典序 = 时间序）
           occurred_at: cluster
               .iter()
               .map(|m| m.occurred_at.as_str())
               .min()
               .map(str::to_string),
   ```

4. 重跑 → Expected（GREEN）：`ok`。

- [ ] **Step 5: promote 继承原件（先红后绿）**

1. `crates/lingtai-dream/tests/promote.rs`：
   - `high_conf_promotes_active_pointer_and_events` 的 `let p = &promoted[0];` 断言组里（`assert_eq!(p.tags, orig.tags, "tags 逐字复制");` 之后）加：

     ```rust
         assert_eq!(p.occurred_at, orig.occurred_at, "发生时间继承原件");
     ```

   - `l2_generalizes_equivalent_project_memories_to_team` 的 `let g = &team_mems[0];` 断言组里（`assert!((g.confidence - 0.5).abs() < 1e-9, "confidence 固定 0.5");` 之后）加：

     ```rust
         assert!(
             g.occurred_at == a.occurred_at || g.occurred_at == b.occurred_at,
             "发生时间继承被泛化的那条候选：{} / {} / {}",
             g.occurred_at,
             a.occurred_at,
             b.occurred_at
         );
     ```

     并在该用例文档首行补一句「发生时间继承判定候选」。
2. `cargo test -p lingtai-dream --test promote` → Expected（RED）：两条用例失败于 `发生时间继承…`（泛化件的 `occurred_at` 是自己的创建时刻，与原件 / 候选都不同）。
3. `crates/lingtai-dream/src/promote.rs` 两处 `NewMemory` 字面量（L1 `lt.add(new)` 之前、L2 同名处）把 `occurred_at: None` 改成：

   ```rust
           // 发生时间继承原件（晋升 / 泛化是同一件事的共享副本）
           occurred_at: Some(m.occurred_at.clone()),
   ```

4. 重跑 → Expected（GREEN）：`ok`。

- [ ] **Step 6: audit 更正条继承被更正的旧条（先红后绿）**

1. `crates/lingtai-dream/tests/audit_pass.rs` 的 `contradictory_with_correction_supersedes_old_with_new_active`：`old` 字面量的 `fired_at: None,` 之后把 Task 1 补的 `occurred_at: None` 改成 `occurred_at: Some("2024-03-12T01:00:00Z".into()),`；`let new = &active[0];` 断言组末尾（`assert_eq!(new.title, None, "title 不沿旧条（旧题可能同错）");` 之后）加：

   ```rust
       assert_eq!(
           new.occurred_at, "2024-03-12T01:00:00.000000000Z",
           "更正条继承旧条的发生时间（讲的是同一件事）"
       );
   ```

2. `cargo test -p lingtai-dream --test audit_pass contradictory_with_correction` → Expected（RED）：失败于 `更正条继承旧条的发生时间`。
3. `crates/lingtai-dream/src/audit_pass.rs` 更正条字面量把 `occurred_at: None` 改成：

   ```rust
                                       // 讲的是同一件事：发生时间沿旧条
                                       occurred_at: Some(m.occurred_at.clone()),
   ```

4. 重跑 → Expected（GREEN）：`ok`。

- [ ] **Step 7: 全 crate 回归、lint 与提交**

```bash
cargo test -p lingtai-dream
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all && cargo fmt --all -- --check
cd /private/tmp/lt-occam-j-wt
git add -A
git commit -m "feat(dream): 派生记忆带业务发生时间——encode 取会话事件时间，upgrade 取簇最早，promote 与 audit 继承"
```

Expected：dream 全部套件 `test result: ok.`；`profile.rs` 的字面量保持 `None`（spec：profile 不设）。

---

### Task 4: 时间过滤换轴与读出面注释口径

`TimeRange::contains_created` 改名 `contains`；`since` / `until` 的四处 SQL 下推与两处内存后过滤改按 `COALESCE(occurred_at, created_at)`。`MemoryDto.occurred_at` 与两处 `to_dto` 已在 Task 2 Step 6 落地，本任务只消费（检索命中的 wire 带该键）。时间过滤不在场时结果零变化；缺值行按 `created_at` 命中。

**Files:**
- Modify: `crates/lingtai-types/src/query.rs`（`TimeRange::contains_created` → `contains`、文档）
- Test: `crates/lingtai-store/src/backend/tests.rs`（改名随动）
- Modify: `crates/lingtai-store/src/query_ir.rs`（两个常量、列表下推、文档、四处锁测试期望）
- Modify: `crates/lingtai-store/src/sqlite/retrieval.rs`（`knn_ranged` 时间谓词、文档）
- Modify: `crates/lingtai-store/src/pg/retrieval.rs`（`knn_ranged`、`bm25_search` 的时间谓词、文档）
- Modify: `crates/lingtai-store/src/dual_tests/memories_query.rs`（四处钉值 SQL）、`crates/lingtai-store/src/dual_tests/retrieval.rs`（两处用例文档）
- Test: `crates/lingtai-store/src/dual_tests/occurred_at.rs`、`crates/lingtai-store/src/dual_tests/retrieval.rs`、`crates/lingtai-memory/tests/hybrid.rs`（走引擎的换轴用例）、`crates/lingtai-server/tests/occurred_at.rs`
- Modify: `crates/lingtai-search/src/engine.rs`（`pure_bm25_weighted` 的一处内存后过滤、文档）、`crates/lingtai-search/src/engine/engine_stages.rs`（融合路 BM25 分路的一处内存后过滤、三处注释）
- Modify: `crates/lingtai-server/src/feedback.rs`（改名随动）
- Modify（注释口径，只改文字）: `crates/lingtai-mcp/src/{lib,lib_tests}.rs`、`crates/lingtai-store/src/backend/{trait_def,search_contract}.rs`、`crates/lingtai-store/src/sqlite/{memories,backend_bridge}.rs`、`crates/lingtai-store/src/pg/{memories,retrieval}.rs`、`crates/lingtai-server/src/api/{search,audit,memories}.rs`

**Interfaces:**
- Produces: `TimeRange::contains(&self, ts: &str) -> bool`；store 内常量 `query_ir::OCCURRED_TIME_EXPR` / `query_ir::OCCURRED_TIME_EXPR_M`（`pub(crate)`）。
- Consumes: `Memory.occurred_at`（Task 1）、`lingtai_mcp::MemoryDto.occurred_at`（Task 2 Step 6）。

- [ ] **Step 1: 换轴测试先红**

1. `crates/lingtai-store/src/dual_tests/occurred_at.rs`：文件头部的 `use` 改成下面两行（Task 1 只导入了 `StoreBackend`——本步的用例才用到其余四个），再在文件末尾追加：

   ```rust
   use super::harness::*;
   use crate::backend::{KnnFilter, MemoryOrder, StoreBackend, TimeRange};
   use lingtai_types::model::MemoryStatus;
   ```

   ```rust
   /// 时间过滤换轴：since / until 作用在发生时间上（缺值行回落 created_at）
   /// ——列表下推与 knn_ranged 两条路同判。三行：显式早发生（创建在今日）、
   /// 缺省（发生 = 创建 = 今日）、库内缺值行（created_at 钉在 2025-06-15）。
   #[tokio::test]
   async fn occurred_at_time_filter_axis_list_and_knn() {
       let h = harness().await;
       for (name, b) in &h.cases {
           let mut early = nm("时间轴早发生条目的正文内容");
           early.status = MemoryStatus::Active;
           early.occurred_at = Some("2024-03-01T00:00:00.000000000Z".into());
           let early = b.add_memory(&early).await.unwrap();
           b.upsert_vector(&early.id, 2, &[0.9, 0.2]).await.unwrap();

           let mut fresh = nm("时间轴今日发生条目的正文内容");
           fresh.status = MemoryStatus::Active;
           let fresh = b.add_memory(&fresh).await.unwrap();
           b.upsert_vector(&fresh.id, 2, &[0.8, 0.3]).await.unwrap();

           let mut legacy = nm("时间轴缺值条目的正文内容");
           legacy.status = MemoryStatus::Active;
           let legacy = b.add_memory(&legacy).await.unwrap();
           b.upsert_vector(&legacy.id, 2, &[0.7, 0.4]).await.unwrap();
           pin_times(
               b,
               h._dir.path(),
               &legacy.id,
               "2025-06-15T00:00:00.000000000Z",
               None,
           )
           .await;

           let now = chrono::Utc::now();
           let fmt = |t: chrono::DateTime<chrono::Utc>| {
               t.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)
           };
           let window = |since: String, until: String| {
               TimeRange::parse_opt(Some(since.as_str()), Some(until.as_str()))
                   .unwrap()
                   .unwrap()
           };
           let cases: [(&str, Option<TimeRange>, Vec<&str>); 4] = [
               (
                   "① 发生时间在 2024-03（创建在今日）",
                   Some(window(
                       "2024-03-01T00:00:00Z".into(),
                       "2024-03-01T23:59:59Z".into(),
                   )),
                   vec![early.id.as_str()],
               ),
               (
                   "② 缺值行按 created_at 命中",
                   Some(window(
                       "2025-06-15T00:00:00Z".into(),
                       "2025-06-15T23:59:59Z".into(),
                   )),
                   vec![legacy.id.as_str()],
               ),
               (
                   "③ 今日窗只剩缺省行",
                   Some(window(
                       fmt(now - chrono::TimeDelta::hours(1)),
                       fmt(now + chrono::TimeDelta::hours(1)),
                   )),
                   vec![fresh.id.as_str()],
               ),
               (
                   "④ 无区间零漂移",
                   None,
                   vec![early.id.as_str(), fresh.id.as_str(), legacy.id.as_str()],
               ),
           ];
           for (label, range, want) in &cases {
               let mut got: Vec<String> = b
                   .list_memories_ranged(
                       None,
                       None,
                       None,
                       None,
                       None,
                       None,
                       None,
                       range.as_ref(),
                       false,
                       MemoryOrder::ModifiedAtDesc,
                       10,
                       0,
                   )
                   .await
                   .unwrap()
                   .into_iter()
                   .map(|m| m.id)
                   .collect();
               got.sort();
               let mut want_sorted = want.clone();
               want_sorted.sort();
               assert_eq!(got, want_sorted, "[{name}] 列表下推：{label}");

               let hits = b
                   .knn_ranged(&[0.9f32, 0.2], 3, &KnnFilter::visible(), range.as_ref())
                   .await
                   .unwrap();
               let mut got: Vec<String> = hits.into_iter().map(|(id, _)| id).collect();
               got.sort();
               assert_eq!(got, want_sorted, "[{name}] knn 时间谓词：{label}");
           }
       }
   }
   ```

2. `crates/lingtai-store/src/dual_tests/retrieval.rs` 在 `pgsearch_bm25_filter_pushdown_matrix` 之后追加：

   ```rust
   /// pg_search 下推的时间谓词换轴：since / until 作用在发生时间上
   /// （`COALESCE(occurred_at, created_at)`）——创建在今日、发生在 2024-03 的行
   /// 被 2024-03 窗命中、被今日窗剔除；缺省行（发生 = 创建 = 今日）反之。
   #[tokio::test]
   async fn pgsearch_time_filter_uses_occurred_at() {
       let Some(case) = pgsearch_only().await else {
           eprintln!("skip-warn: LINGTAI_TEST_PGSEARCH_DSN 未设置，时间换轴用例跳过");
           return;
       };
       let pgs = &case.store;

       async fn ids_between(
           pgs: &PgStore,
           tokens: &[String],
           since: &str,
           until: &str,
       ) -> Vec<String> {
           let r = crate::backend::TimeRange::parse_opt(Some(since), Some(until))
               .unwrap()
               .unwrap();
           let f = MemFilter {
               time: Some(r),
               ..MemFilter::default()
           };
           let mut ids: Vec<String> = pgs
               .bm25_search(tokens, &f, 20)
               .await
               .unwrap()
               .expect("pg_search Some")
               .into_iter()
               .map(|h| h.id)
               .collect();
           ids.sort();
           ids
       }

       let mut early = matrix_mem(
           "时间换轴正文连接耗尽甲",
           MemoryType::Semantic,
           MemoryStatus::Active,
           "team:eng",
           None,
       );
       early.occurred_at = Some("2024-03-01T00:00:00.000000000Z".into());
       let early = pgs.add_memory(&early).await.unwrap();
       let fresh = pgs
           .add_memory(&matrix_mem(
               "时间换轴正文连接耗尽乙",
               MemoryType::Semantic,
               MemoryStatus::Active,
               "team:eng",
               None,
           ))
           .await
           .unwrap();
       let tokens = vec!["连接".to_string(), "耗尽".to_string()];
       let now = chrono::Utc::now();
       let (today_since, today_until) = (
           (now - chrono::TimeDelta::hours(1)).to_rfc3339_opts(chrono::SecondsFormat::Nanos, true),
           (now + chrono::TimeDelta::hours(1)).to_rfc3339_opts(chrono::SecondsFormat::Nanos, true),
       );
       assert_eq!(
           ids_between(&pgs, &tokens, "2024-03-01T00:00:00Z", "2024-03-01T23:59:59Z").await,
           vec![early.id.clone()],
           "发生时间窗命中创建在今日的行"
       );
       assert_eq!(
           ids_between(&pgs, &tokens, &today_since, &today_until).await,
           vec![fresh.id.clone()],
           "今日窗剔除发生在 2024-03 的行"
       );
   }
   ```

3. `crates/lingtai-server/tests/occurred_at.rs`：文件末尾（`rest_upsert_occurred_at_create_update_and_invalid` 之后）追加助手与用例——`seed` 助手是 Task 2 建文件时带进来的，直接复用：

   ```rust
   /// 响应里的命中 id 序（列表端点是裸数组，检索端点是带 `hits` 键的对象）。
   fn ids_of(v: &serde_json::Value) -> Vec<String> {
       let rows = v["hits"].as_array().or_else(|| v.as_array()).unwrap();
       rows.iter()
           .map(|h| h["id"].as_str().unwrap().to_string())
           .collect()
   }

   /// `since` / `until` 按发生时间过滤（列表与检索两面）：创建在今日、发生在
   /// 2024-03 的行被 2024-03 窗命中、被今日窗剔除；库内缺值行按 created_at
   /// 命中；检索命中 DTO 带 `occurred_at` 读键。
   #[tokio::test]
   async fn rest_since_until_filter_on_occurred_at_list_and_search() {
       let dir = DataDir::new();
       let (lt, app) = state_with(dir.path());
       let early = seed(
           &lt,
           "时间轴早发生：去年三月上线了网关限流",
           Some("2024-03-01T00:00:00Z"),
       )
       .await;
       let fresh = seed(&lt, "时间轴今日发生：刚确认的网关限流结论", None).await;
       let legacy = seed(&lt, "时间轴缺值行：没有发生时间的网关限流旧条目", None).await;
       {
           let conn = rusqlite::Connection::open(dir.path().join("lingtai.db")).unwrap();
           conn.execute(
               "UPDATE memories SET occurred_at = NULL, \
                created_at = '2025-06-15T00:00:00.000000000Z' WHERE id = ?1",
               rusqlite::params![legacy.id],
           )
           .unwrap();
       }
       let now = chrono::Utc::now();
       let (today_since, today_until) = (
           (now - chrono::TimeDelta::hours(1)).to_rfc3339_opts(chrono::SecondsFormat::Nanos, true),
           (now + chrono::TimeDelta::hours(1)).to_rfc3339_opts(chrono::SecondsFormat::Nanos, true),
       );

       let (_, v) = req(
           &app,
           "GET",
           "/api/memories?since=2024-03-01T00:00:00Z&until=2024-03-01T23:59:59Z",
           None,
       )
       .await;
       assert_eq!(
           ids_of(&v),
           vec![early.id.clone()],
           "列表：发生时间在 2024-03 的行被该窗命中（创建在今日）"
       );
       let (_, v) = req(
           &app,
           "GET",
           "/api/memories?since=2025-06-15T00:00:00Z&until=2025-06-15T23:59:59Z",
           None,
       )
       .await;
       assert_eq!(ids_of(&v), vec![legacy.id.clone()], "列表：缺值行按 created_at 命中");
       let (_, v) = req(
           &app,
           "GET",
           &format!("/api/memories?since={today_since}&until={today_until}"),
           None,
       )
       .await;
       assert_eq!(
           ids_of(&v),
           vec![fresh.id.clone()],
           "列表：今日窗剔除创建在今日但发生在 2024-03 的行"
       );

       let (s, v) = req(
           &app,
           "GET",
           "/api/search?q=网关限流&since=2024-03-01T00:00:00Z&until=2024-03-01T23:59:59Z",
           None,
       )
       .await;
       assert_eq!(s, StatusCode::OK, "{v}");
       assert_eq!(ids_of(&v), vec![early.id.clone()], "检索：按发生时间过滤");
       assert_eq!(v["hits"][0]["occurred_at"], "2024-03-01T00:00:00.000000000Z");
       let (s, v) = req(
           &app,
           "GET",
           &format!("/api/search?q=网关限流&since={today_since}&until={today_until}"),
           None,
       )
       .await;
       assert_eq!(s, StatusCode::OK, "{v}");
       assert_eq!(ids_of(&v), vec![fresh.id.clone()], "检索：今日窗只剩缺省行");
   }
   ```

4. `crates/lingtai-memory/tests/hybrid.rs` 在 `search_hit_sources_hybrid_fusion_path` 之后新增（`sem` / `embedder_for` 与 wiremock 的 `Mock` / `method` / `path` / `json` 都已在文件头导入）——store 层的三条用例覆盖了下推，这条直接走引擎的两处内存后过滤：

   ```rust
   /// 时间过滤换轴走引擎：since / until 按业务发生时间过滤（缺值行回落
   /// created_at）——创建在今日、发生在 2024-03 的行被 2024-03 窗命中、被今日窗
   /// 剔除；纯 BM25 降级路（无 embedder）与融合路（embedder 在场）两形态同判。
   #[tokio::test]
   async fn hybrid_time_filter_uses_occurred_at() {
       use lingtai_store::backend::TimeRange;

       fn range(since: &str, until: &str) -> TimeRange {
           TimeRange::parse_opt(Some(since), Some(until))
               .unwrap()
               .unwrap()
       }
       async fn ids(lt: &Lingtai, r: &TimeRange) -> Vec<String> {
           let mut v: Vec<String> = lt
               .hybrid_search(
                   "网关限流",
                   &MemFilter {
                       time: Some(r.clone()),
                       ..MemFilter::default()
                   },
                   10,
               )
               .await
               .unwrap()
               .into_iter()
               .map(|h| h.id)
               .collect();
           v.sort();
           v
       }

       let dir = tempfile::tempdir().unwrap();
       let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
       let mut early = sem(None, "时间轴甲：网关限流上线记录", "personal:hjx");
       early.occurred_at = Some("2024-03-01T00:00:00.000000000Z".into());
       let early = lt.add(early).await.unwrap();
       let fresh = lt
           .add(sem(None, "时间轴乙：网关限流复核结论", "personal:hjx"))
           .await
           .unwrap();
       let march = range("2024-03-01T00:00:00Z", "2024-03-01T23:59:59Z");
       let now = chrono::Utc::now();
       let today = range(
           &(now - chrono::TimeDelta::hours(1))
               .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true),
           &(now + chrono::TimeDelta::hours(1))
               .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true),
       );

       // 纯 BM25 降级路（embedder 缺席）
       assert_eq!(
           ids(&lt, &march).await,
           vec![early.id.clone()],
           "2024-03 窗只命中早发生的行"
       );
       assert_eq!(
           ids(&lt, &today).await,
           vec![fresh.id.clone()],
           "今日窗剔除发生在 2024-03 的行"
       );

       // 融合路（embedder 在场）：查询嵌入走假服务，BM25 分路的内存后过滤同判
       let server = MockServer::start().await;
       Mock::given(method("POST"))
           .and(path("/embeddings"))
           .respond_with(
               ResponseTemplate::new(200)
                   .set_body_json(json!({"data": [{"index": 0, "embedding": [0.95, 0.15]}]})),
           )
           .mount(&server)
           .await;
       lt.set_embedder(Some(embedder_for(&server.uri())));
       assert_eq!(ids(&lt, &march).await, vec![early.id.clone()], "融合路：2024-03 窗");
       assert_eq!(ids(&lt, &today).await, vec![fresh.id.clone()], "融合路：今日窗");
   }
   ```

5. 跑：

   ```bash
   cargo test -p lingtai-store occurred_at_time_filter
   cargo test -p lingtai-store pgsearch_time_filter
   cargo test -p lingtai-memory --test hybrid hybrid_time_filter
   cargo test -p lingtai-server --test occurred_at
   ```

   Expected（RED）：`occurred_at_time_filter_axis_list_and_knn` 在 `[sqlite] 列表下推：① …` 处失败（换轴前 2024-03 窗按 `created_at` 是空集）、③ 处失败（换轴前今日窗多出 `early`）；`pgsearch_time_filter_uses_occurred_at` 失败于 `发生时间窗命中创建在今日的行`；`hybrid_time_filter_uses_occurred_at` 失败于 `2024-03 窗只命中早发生的行`（两处内存后过滤还在比 `created_at`）；`rest_since_until_filter_on_occurred_at_list_and_search` 失败于 `列表：发生时间在 2024-03 的行被该窗命中`。

- [ ] **Step 2: store 侧实现**

1. `crates/lingtai-store/src/query_ir.rs`：`pub trait Dialect` 定义之前加两个常量：

   ```rust
   /// 时间谓词的作用轴：业务发生时间，缺值回落创建时间（since / until 与查询改写的
   /// TIME 窗共用）。列表下推与 pg_search 下推无表别名，用本常量；PG KNN 下推
   /// （`FROM memories m`）用 [`OCCURRED_TIME_EXPR_M`]。双方言同式，不新增方言分支。
   pub(crate) const OCCURRED_TIME_EXPR: &str = "COALESCE(occurred_at, created_at)";
   /// [`OCCURRED_TIME_EXPR`] 的带别名形态。
   pub(crate) const OCCURRED_TIME_EXPR_M: &str = "COALESCE(m.occurred_at, m.created_at)";
   ```

   `build_memories_where` 的时间区间段改成：

   ```rust
       // —— 发生时间闭区间（界在场才有子句；µs ceil 语义单源 TimeRange）——
       if let Some(r) = q.range {
           if let Some(a) = d.since_arg(r) {
               let p = ph!();
               tail.push_str(&format!(
                   " AND {OCCURRED_TIME_EXPR} >= {}",
                   d.ts_cast(&p)
               ));
               binds.push(a);
           }
           if let Some(a) = d.until_arg(r) {
               let p = ph!();
               tail.push_str(&format!(
                   " AND {OCCURRED_TIME_EXPR} <= {}",
                   d.ts_cast(&p)
               ));
               binds.push(a);
           }
       }
   ```

   文档口径：`Dialect::since_arg` / `until_arg` 的「created_at 下界 / 上界绑定形态」改「时间下界 / 上界绑定形态（作用轴见 [`OCCURRED_TIME_EXPR`]）」；`build_memories_where` 文档与函数内注释里的「created_at 区间 / 闭区间」改「发生时间闭区间（缺值回落 created_at）」。

   同文件四处锁测试的期望串里，把 `created_at >= ` 与 `created_at <= ` 两段替换成 `COALESCE(occurred_at, created_at) >= ` 与 `COALESCE(occurred_at, created_at) <= `（SQLite 形 `?14` / `?15` / `?2` / `?3` 与 PG 形 `$14::timestamptz` / `$15::timestamptz` / `$2::timestamptz` / `$3::timestamptz` 的占位编号都不变）。
2. `crates/lingtai-store/src/sqlite/retrieval.rs` 的 `knn_ranged`（文件以 `use super::*;` 起头，常量写全路径）：

   ```rust
           if since_v.is_some() {
               parts.push(format!(
                   "{} >= {}",
                   crate::query_ir::OCCURRED_TIME_EXPR,
                   ph!()
               ));
           }
           if until_v.is_some() {
               parts.push(format!(
                   "{} <= {}",
                   crate::query_ir::OCCURRED_TIME_EXPR,
                   ph!()
               ));
           }
   ```

   `knn_ranged` 文档首句「`created_at` 闭区间并入逐候选行判定」改「发生时间闭区间（缺值回落 `created_at`）并入逐候选行判定」。
3. `crates/lingtai-store/src/pg/retrieval.rs` 的 `knn_ranged` 三处下推改成带别名常量：

   ```rust
               sql.push_str(&format!(
                   " AND {} BETWEEN ${} AND ${}",
                   crate::query_ir::OCCURRED_TIME_EXPR_M,
                   idx,
                   idx + 1
               ));
   ```

   ```rust
               sql.push_str(&format!(
                   " AND {} >= ${idx}",
                   crate::query_ir::OCCURRED_TIME_EXPR_M
               ));
   ```

   ```rust
               sql.push_str(&format!(
                   " AND {} <= ${idx}",
                   crate::query_ir::OCCURRED_TIME_EXPR_M
               ));
   ```

   `bm25_search`（pg_search 下推，无表别名）同款三处用 `crate::query_ir::OCCURRED_TIME_EXPR`。两函数的文档与段内注释里「created_at 闭区间」改「发生时间闭区间（缺值回落 `created_at`）」。
4. `crates/lingtai-store/src/dual_tests/memories_query.rs` 四处钉值语句让发生时间与创建时间同值（用例语义是「严格等价」，不测换轴）：SQLite 两处（`time_range_strict_same_data_same_params` 与 `time_range_sub_microsecond_since_consistent_across_backends`）

   ```rust
                   "UPDATE memories SET created_at = ?1, modified_at = ?1, occurred_at = ?1 WHERE id = ?2",
   ```

   PG 两处

   ```rust
                   "UPDATE memories SET created_at = $1::timestamptz, modified_at = $1::timestamptz, occurred_at = $1::timestamptz WHERE id = $2",
   ```

5. 中间核对（终扫的前置——别留到最后一步才发现漏改）：

   ```bash
   grep -rn "created_at 闭区间" crates
   ```

   Expected：批 A 尖端 `7549f0ab` 上原有 15 处命中，本步之后应只剩 11 处——`crates/lingtai-types/src/query.rs`（模块文档）、`crates/lingtai-mcp/src/lib_tests.rs` 一处、`crates/lingtai-server/src/api/audit.rs`、`crates/lingtai-store/src/backend/search_contract.rs` 两处、`crates/lingtai-store/src/sqlite/backend_bridge.rs` 两处、`crates/lingtai-store/src/pg/memories.rs`、`crates/lingtai-search/src/engine/engine_stages.rs`、`crates/lingtai-store/src/dual_tests/retrieval.rs` 两处。它们由 Step 3（`query.rs` 与 `engine_stages.rs` 两处）和 Step 4（其余九处）改掉；`query_ir.rs` 一处与 `pg/retrieval.rs` 三处本步已随 SQL 改完。多出来的命中就是漏改，当场补。

6. `cargo test -p lingtai-store` → Expected：Step 1 的两条 store 用例转绿；`time_range_*` / `pgsearch_bm25_filter_pushdown_matrix` / `time_range_knn_filters_across_backends` 等既有时间用例照绿（它们的行发生时间 = 创建时间，换轴前后同判）。

- [ ] **Step 3: 改名与内存后过滤**

1. `crates/lingtai-types/src/query.rs`：`contains_created` 改名 `contains`，实现体不动（`created_at` 形参改 `ts`）：

   ```rust
       /// 内存闭区间判定（与两后端 SQL 下推同语义）：定宽字典序比较；候选缺项 /
       /// 非规范形态按字符串序如实比较（fail-closed 由调用方的缺项剔除承担）。记忆面
       /// 传业务发生时间 `occurred_at`；同形态的串（如 events.at）亦可判。
       pub fn contains(&self, ts: &str) -> bool {
   ```

   模块文档「与 created_at 时间区间的纯解析/归一」改「与时间区间的纯解析/归一」；`TimeRange` 文档首行「created_at 闭区间：`since`/`until` 查询参数的归一形态（作用」及其后两行（「created_at 而非 modified_at——后者受审核/touch 干扰）。归一/比较/」「亚 µs ceil 深语义见 docs/architecture.md §3.4「时间区间比较语义」。」）改成「时间闭区间：`since`/`until` 查询参数的归一形态——**记忆面**作用在业务发生时间（`occurred_at`，缺值行回落 created_at）而非 modified_at（后者受审核/touch 干扰）；`events.at` 等同形态的串亦可判。归一/比较/亚 µs ceil 深语义见 docs/architecture.md §3.4「时间区间比较语义」。」；`normalize_bound` 文档「与库内 created_at 同款」改「与库内时间列同款」。
2. `crates/lingtai-store/src/backend/tests.rs`：`contains_created(` 全部替换成 `contains(`（10 处调用 + 文档行「contains_created：闭区间（两端 = 界值恰好命中）、界外剔除；」里的函数名），测试函数名不变。
3. 两处内存后过滤换字段（文件归属注意——`engine.rs` 早已拆出 `engine/engine_stages.rs`）：`crates/lingtai-search/src/engine.rs` 的 `pure_bm25_weighted`（纯 BM25 降级路）一处与 `crates/lingtai-search/src/engine/engine_stages.rs` 融合路 BM25 分路一处的 `range.contains_created(&m.created_at)` 改 `range.contains(&m.occurred_at)`。调用点改名编译器会报，注释不会——四处逐个改：`engine_stages.rs` 的「created_at 闭区间（spec §12.9-1）随」（向量路段）、「tantivy schema 无 created_at 字段」、「created_at 无法判定的行不得外泄」（BM25 路段），`engine.rs` `pure_bm25_weighted` 文档的「created_at 时间区间（tantivy 无该」（后半句跨行），分别改成「发生时间闭区间（缺值回落 created_at）随」「tantivy schema 无时间字段」「发生时间无法判定的行不得外泄」「发生时间区间（tantivy 索引无此」（「无该」写成「索引无此」，Task 4 Step 5 与 Task 8 Step 9 终扫里的 `tantivy 无该` 才能归零；下一行的「字段——」不动）。
4. `crates/lingtai-server/src/feedback.rs`：`!r.contains_created(&ev.at)` 改 `!r.contains(&ev.at)`；上方注释「区间判定 = TimeRange::contains_created（core 唯一闭区间口，名带 created 但实现是规范 RFC3339 定宽串的通用字典序比较——…」改成「区间判定 = TimeRange::contains（core 唯一闭区间口——规范 RFC3339 定宽串的通用字典序比较；…」。

- [ ] **Step 4: 注释口径（只改文字）**

`grep -rn "created_at 闭区间" crates` 在批 A 尖端 `7549f0ab` 上有 15 处命中：Step 2 随 SQL 改掉 `query_ir.rs` 一处与 `pg/retrieval.rs` 三处，Step 3 改掉 `query.rs` 模块文档与 `engine_stages.rs` 各一处，其余九处在下表（表里另列 `lib.rs` `search_as`、`trait_def.rs`、`api/search.rs`、`api/memories.rs` 列表文档、`sqlite/memories.rs` 这几处不带「created_at 闭区间」字面但同语义的旧口径）。引号里的片段都逐字存在（批 A 尖端 `7549f0ab` 上各 `grep -F` 核过一次）。

| 文件 | 原文片段 | 改成 |
|---|---|---|
| `crates/lingtai-mcp/src/lib.rs` | `search_as` trait 文档「`created_at` 闭区间；均 None = 不过滤零漂移」 | 「发生时间闭区间（缺值回落 `created_at`）；均 None = 不过滤零漂移」 |
| `crates/lingtai-mcp/src/lib_tests.rs` | 「created_at 闭区间（与 REST `/api/search` 同名参数同语义）；」 | 「发生时间闭区间（缺值回落 created_at；与 REST `/api/search` 同名参数同语义）；」 |
| `crates/lingtai-server/src/api/audit.rs` | 「与 memories 面的 created_at 闭区间不同界」 | 「与 memories 面的发生时间闭区间不同界」 |
| `crates/lingtai-store/src/backend/search_contract.rs` | `MemFilter` 文档「`time` 为 created_at 闭区间（[`TimeRange`] 归一」与下一行「tantivy schema 无 created_at 字段」；`time` 字段文档「created_at 闭区间：Some 自带至少一界」 | 「`time` 为记忆发生时间闭区间（[`TimeRange`] 归一」与「tantivy schema 无时间字段」；「发生时间闭区间（缺值回落 created_at）：Some 自带至少一界」 |
| `crates/lingtai-store/src/backend/trait_def.rs` | `list_memories_ranged` 文档「与 `created_at` **闭区间**」；`knn_ranged` 文档「带时间区间的 KNN：`created_at` 闭区间」与「下推进 KNN SQL（`m.created_at」（后半句跨行，讲的是 `BETWEEN` / `>=` / `<=` 下推） | 「与 `COALESCE(occurred_at, created_at)` **闭区间**」；「带时间区间的 KNN：发生时间闭区间（缺值回落 created_at）」与「下推进 KNN SQL（`COALESCE(m.occurred_at, m.created_at)` 上的 `BETWEEN` / `>=` / `<=`」 |
| `crates/lingtai-store/src/sqlite/backend_bridge.rs`（两处） | 「既有过滤栈与 created_at 闭区间的」「created_at 闭区间并入逐候选」 | 「既有过滤栈与发生时间闭区间的」「发生时间闭区间并入逐候选」 |
| `crates/lingtai-store/src/pg/memories.rs`（一处）、`crates/lingtai-store/src/sqlite/memories.rs`（一处，带反引号的写法） | pg：「既有过滤栈与 created_at 闭区间的」；sqlite：「`created_at` 闭区间（[`TimeRange`]）」 | pg 同上一行；sqlite：「发生时间闭区间（缺值回落 `created_at`，[`TimeRange`]）」 |
| `crates/lingtai-store/src/dual_tests/retrieval.rs`（两处） | 用例文档「尾星前缀（substr 等值，非 LIKE）、type 等值、created_at 闭区间」与「created_at 闭区间：两端恰好命中。」 | 同上口径（用例语义不变——它们的行发生时间 = 创建时间） |
| `crates/lingtai-server/src/api/search.rs`（一处）、`crates/lingtai-server/src/api/memories.rs`（三处） | `search.rs` 的 `since` 字段文档「闭区间，作用 created_at」；`memories.rs` 的列表端点文档「闭区间、作用 created_at）与既有过滤栈 AND」、`// since/until 时间区间（闭区间、created_at）`、`// created_at 时间区间同走` | 「发生时间闭区间（缺值回落 `created_at`）」的口径 |

工具 `description` 属性串与参数文档不在本任务动（Task 7，过行为门 C）。

- [ ] **Step 5: 转绿、回归、lint 与提交**

```bash
cargo test -p lingtai-types
cargo test -p lingtai-store
cargo test -p lingtai-search
cargo test -p lingtai-mcp
cargo test -p lingtai-memory --test hybrid
cargo test -p lingtai-server --test occurred_at
grep -rn "created_at 闭区间" crates
grep -rn "tantivy schema 无 created_at\|tantivy 无该\|created_at 无法判定" crates
cargo build --workspace --all-targets
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all && cargo fmt --all -- --check
cd /private/tmp/lt-occam-j-wt
git add -A
git commit -m "feat(search): since / until 改按业务发生时间过滤"
```

Expected：Step 1 四条用例全绿；两条 `grep` 都零命中（第二条盖住 Step 3 改的三处注释——`engine_stages.rs` 两处、`engine.rs` 一处；`search_contract.rs` 那处已由 Step 4 改掉）；各 crate `test result: ok.`。

---

### Task 5: 导出、镜像导入与用户 jsonl

导出的 Markdown frontmatter 在发生时间 ≠ 创建时间时写 `occurred_at:` 键；本家 mirror 格式解析读回并经 upsert-by-source 透传；用户数据导出的 memory 行加 `occurred_at` 字段。他牌导入格式不设。

**Files:**
- Modify: `crates/lingtai-store/src/export.rs`（`memory_md`）
- Test: `crates/lingtai-memory/tests/export_facade.rs`
- Modify: `crates/lingtai-cli/src/cli/commands/memories/import_mem/parsers.rs`（`ParsedEntry`、`parse_mirror`、其余六处字面量、测试）
- Modify: `crates/lingtai-cli/src/cli/commands/memories/import_mem/mod.rs`（请求体、测试夹具）
- Modify: `crates/lingtai-server/src/api/users.rs`（`memory_jsonl`）
- Test: `crates/lingtai-server/tests/user_export_purge.rs`

**Interfaces:**
- Produces: 导出 frontmatter 可选键 `occurred_at:`；`ParsedEntry.occurred_at: Option<String>`；用户 jsonl 的 memory 行新增字段 `occurred_at`。

- [ ] **Step 1: 导出（先红后绿）**

1. `crates/lingtai-memory/tests/export_facade.rs` 在 `export_includes_prospective_fields` 之后新增：

   ```rust
   /// 发生时间进导出：与创建时间不同才写 `occurred_at:` 键；缺省行（发生 =
   /// 创建）不出键（既有导出形态零漂移）。
   #[tokio::test]
   async fn export_occurred_at_line_only_when_differs_from_created() {
       let dir = tempfile::tempdir().unwrap();
       let lt = Lingtai::open(dir.path()).unwrap();
       let mut dated = nm("去年三月上线了网关限流");
       dated.occurred_at = Some("2024-03-12T01:00:00Z".into());
       let dated = lt.add(dated).await.unwrap();
       let plain = lt.add(nm("普通记忆没有单独的发生时间")).await.unwrap();

       let out = tempfile::tempdir().unwrap();
       let root = lt.export_md(out.path()).await.unwrap();
       let path_of = |id: &str| root.join("personal/hjx/memories").join(format!("{id}.md"));
       let f = std::fs::read_to_string(path_of(&dated.id)).unwrap();
       assert!(
           f.contains("occurred_at: 2024-03-12T01:00:00.000000000Z"),
           "导出含发生时间键：\n{f}"
       );
       let pf = std::fs::read_to_string(path_of(&plain.id)).unwrap();
       assert!(!pf.contains("occurred_at"), "缺省行不出键：\n{pf}");
   }
   ```

2. `cargo test -p lingtai-memory --test export_facade export_occurred_at` → Expected（RED）：`导出含发生时间键`。
3. `crates/lingtai-store/src/export.rs` 的 `memory_md`：`fired_line` 之后加

   ```rust
       // 发生时间仅在 ≠ 创建时间时写键（相等 = 缺省语义，写键徒增噪声；
       // 读回经 upsert 透传，往返保形）
       let occurred_line = (m.occurred_at != m.created_at)
           .then(|| format!("occurred_at: {}\n", m.occurred_at))
           .unwrap_or_default();
   ```

   `format!` 的格式串里三个时间键占位 `{}{}{}\` 改成四个 `{}{}{}{}\`（`modified: {}\n\` 那行的行尾），参数表 `trigger_line,\n        fired_line,` 之后加 `occurred_line,`（占位与实参必须同步加，否则编译错）；函数文档补一句「`occurred_at` 仅在发生时间 ≠ 创建时间时出键（mirror 读回透传）」。
4. 重跑 → Expected（GREEN）：`ok`；`export_includes_prospective_fields` 照绿。

- [ ] **Step 2: 镜像解析读回（先红后绿）**

1. `crates/lingtai-cli/src/cli/commands/memories/import_mem/parsers.rs` 的 `mod tests` 在 `mirror_reads_prospective_fields` 之后新增：

   ```rust
       /// mirror 读回发生时间（export 逃生舱闭环——仅与创建时间不同时导出的
       /// 可选键）；缺席 → None（他牌格式 / 旧导出零漂移）。
       #[test]
       fn mirror_reads_occurred_at() {
           let md = "---\ntype: semantic\nscope: personal:hjx\n\
                      occurred_at: 2024-03-12T01:00:00.000000000Z\n---\n\n正文\n";
           let es = parse_mirror(Path::new("x.md"), md).unwrap();
           assert_eq!(
               es[0].occurred_at.as_deref(),
               Some("2024-03-12T01:00:00.000000000Z")
           );
           let legacy = "---\ntype: episodic\n---\n\n正文\n";
           let es = parse_mirror(Path::new("x.md"), legacy).unwrap();
           assert_eq!(es[0].occurred_at, None, "旧导出不带该键");
       }
   ```

2. `cargo test -p lingtai-cli mirror_reads_occurred_at` → Expected（RED）：`error[E0609]: no field \`occurred_at\``。
3. 实现：
   - `ParsedEntry` 的 `fired_at` 字段之后加

     ```rust
         /// 业务发生时间（仅本家 mirror 读 `occurred_at:`——导出侧只在发生
         /// 时间 ≠ 创建时间时写键；经 upsert 请求体透传，归一在写入面）。
         pub occurred_at: Option<String>,
     ```

   - `parse_mirror`：`let fired_at = ts_field("fired_at");` 之后加 `let occurred_at = ts_field("occurred_at");`；返回字面量 `fired_at,` 之后加 `occurred_at,`。
   - 其余六处 `ParsedEntry { … }` 字面量（`parse_mem0` 一处、`parse_cursor_rules` 一处、`parse_windsurf` 一处、`parse_clinerules` 两处、`parse_agents_md` 一处——他牌格式不设该键）在 `fired_at: None,` 之后加 `occurred_at: None,`。
4. 重跑 → Expected（GREEN）：`ok`。

- [ ] **Step 3: 导入请求体透传**

1. `crates/lingtai-cli/src/cli/commands/memories/import_mem/mod.rs`：
   - 请求体 `json!` 的 `"fired_at": e.fired_at,` 之后加

     ```rust
                     // 本家 mirror 的发生时间读回透传（None → null 与缺席
                     // 等价——端点保旧 / 取创建时刻）
                     "occurred_at": e.occurred_at,
     ```

   - 测试夹具 `mixed_dir()` 的 mirror.md 内容在 `tags: ["镜像"]\n` 之后插一行 `occurred_at: 2024-03-12T01:00:00.000000000Z\n`；`upserts_each_entry_with_watch_aligned_body` 里 mirror 条的 `body_partial_json(json!({…}))` 加一键 `"occurred_at": "2024-03-12T01:00:00.000000000Z",`。
2. `cargo test -p lingtai-cli import_mem` → Expected：`upserts_each_entry_with_watch_aligned_body ... ok`（matcher 逐键命中 = 透传接线的证据）；`dry_run_*` / `limit_*` 计数不变。

既有口径（本批不改，Task 7 写进文档）：upsert 的 update 分支在 body 未变时整体 no-op（`crates/lingtai-server/src/api/memories.rs` 的 `if old.body == req.body { return Ok(UpsertAction::Unchanged(old)); }`）——所以「只改 `occurred_at`」的再导入条目不落库，与 `trigger_at` / `expires_at` 现状一致；要改发生时间得连同正文一起变，或走 PATCH。

- [ ] **Step 4: 用户 jsonl 导出**

1. `crates/lingtai-server/tests/user_export_purge.rs` 的 memory 分支（`assert!(v["last_accessed_at"].is_null());` 之前）加：

   ```rust
                   assert!(
                       v["occurred_at"].as_str().is_some_and(|s| !s.is_empty()),
                       "occurred_at 恒在"
                   );
   ```

2. `cargo test -p lingtai-server --test user_export_purge` → Expected（RED）：`occurred_at 恒在`。
3. `crates/lingtai-server/src/api/users.rs` 的 `memory_jsonl`：`"created_at": m.created_at,` 之后加 `"occurred_at": m.occurred_at,`。
4. 重跑 → Expected（GREEN）：`ok`。

- [ ] **Step 5: lint 与提交**

```bash
cargo build --workspace --all-targets
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all && cargo fmt --all -- --check
cargo test -p lingtai-memory --test export_facade
cd /private/tmp/lt-occam-j-wt
git add -A
git commit -m "feat(export): occurred_at 进镜像导出往返与用户 jsonl 导出"
```

---

### Task 6: eval `--qa-context-date` 日期源改读列

日期前缀改从命中的 `occurred_at` 取日期面；`hit_event_dates`、`qa_context_date_skip_line`、日期回溯缓存与 `RestBackend::transcript_at`（仓内仅此一处使用）连同其测试一并删除。覆盖率只升不降：upgrade / promote 产物带 `lt:e:` / `lt:promote:` 指针，指针回溯取不到日期，列取得到。

**Files:**
- Modify: `crates/lingtai-cli/src/cli/commands/eval/qa.rs`（`qa_context`、`hit_event_dates`、`qa_context_date_skip_line`、`QaChat::context_date` / `context_top` 文档、`merge_bootstrap_hits` 文档、两行 `use`）
- Modify: `crates/lingtai-cli/src/cli/commands/eval/mod.rs`（`use`、日期缓存、循环内回溯段、循环后汇总段）
- Modify: `crates/lingtai-mcp/src/rest.rs`（删 `transcript_at` 与 `transcript_at_maps_endpoint_states`；`search_until_graded` 文档）
- Modify: `crates/lingtai-cli/src/cli/args.rs`（四段 help 文案）、`crates/lingtai-cli/src/cli/commands/eval/pipeline.rs`（`at_of` 文档）
- Modify（注释口径）：`crates/lingtai-mcp/src/source_view.rs`、`crates/lingtai-search/src/engine.rs`、`crates/lingtai-types/src/pointer.rs`（把 eval `--qa-context-date` 还写成指针回溯同语义消费方的三处注释）
- Test: `crates/lingtai-cli/src/cli/commands/eval/tests/qa.rs`、`crates/lingtai-cli/src/cli/commands/eval/tests/mod.rs`

**Interfaces:**
- Produces: `qa::qa_context(hits: &[MemoryDto], with_date: bool, top: usize) -> String`（四参改三参）。
- Removes: `qa::hit_event_dates`、`qa::qa_context_date_skip_line`、`RestBackend::transcript_at`、测试助手 `mount_transcript_at_for`。
- Consumes: `lingtai_types::pointer::rfc3339_date_face`（既有）、`lingtai_mcp::MemoryDto.occurred_at`（Task 2 Step 6）。

- [ ] **Step 1: 测试先改（先红）**

1. `crates/lingtai-cli/src/cli/commands/eval/tests/mod.rs`：删 `mount_transcript_at_for`（连同其四行文档）；`dto_json` 的文档「MemoryDto 全字段 mock 形状（…）」改成「MemoryDto 的旧版 wire mock 形状（缺 `occurred_at` 键——`#[serde(default)]` 回空串，等价旧版本 serve；日期臂用例显式置键）」。
2. `crates/lingtai-cli/src/cli/commands/eval/tests/qa.rs`：
   - `qa_pure_helpers_locks`：从 `// qa_context：前 QA_CONTEXT_TOP 条 title+body 拼接` 到 `qa_context_date_skip_line` 断言为止的整段换成：

     ```rust
         // qa_context：前 QA_CONTEXT_TOP 条 title+body 拼接（title 缺省仅 body）
         let mk = |id: &str, title: Option<&str>, body: &str, occurred_at: &str| MemoryDto {
             id: id.to_string(),
             type_: "episodic".to_string(),
             scope: "team:eng".to_string(),
             title: title.map(str::to_string),
             body: body.to_string(),
             confidence: 0.5,
             status: "active".to_string(),
             tags: vec![],
             sources: vec![],
             modified_at: "2026-11-21T00:00:00Z".to_string(),
             occurred_at: occurred_at.to_string(),
             expires_at: None,
             trigger_at: None,
             fired_at: None,
             proposal_kind: None,
             proposal_target: None,
             extracted_ids: None,
         };
         let two = vec![
             mk("a", Some("T"), "B1", "2026-03-15T09:00:00Z"),
             mk("b", None, "B2", "2026-03-16T10:30:00Z"),
         ];
         assert_eq!(qa_context(&two, false, QA_CONTEXT_TOP), "T\nB1\n---\nB2");
         let seven: Vec<_> = (0..7)
             .map(|i| mk("x", None, &format!("body-{i}"), "2026-03-15T09:00:00Z"))
             .collect();
         let ctx = qa_context(&seven, false, QA_CONTEXT_TOP);
         for i in 0..QA_CONTEXT_TOP {
             assert!(ctx.contains(&format!("body-{i}")), "top-5 内：{ctx}");
         }
         assert!(!ctx.contains("body-5"), "第 6 条不进上下文：{ctx}");
         assert!(!ctx.contains("body-6"), "第 7 条不进上下文：{ctx}");

         // --qa-context-date：每条证据块前缀 [YYYY-MM-DD]——日期 = 命中
         // occurred_at 的日期面（逐命中独立；title 条前缀在整个块之前）
         assert_eq!(
             qa_context(&two, true, QA_CONTEXT_TOP),
             "[2026-03-15] T\nB1\n---\n[2026-03-16] B2",
             "逐命中独立日期前缀"
         );
         // 畸形 occurred_at（形状门拒绝）→ 无前缀，不猜日期
         let bad = vec![mk("a", Some("T"), "B1", "not-a-timestamp")];
         assert_eq!(
             qa_context(&bad, true, QA_CONTEXT_TOP),
             "T\nB1",
             "畸形串不加前缀"
         );
         // 旗标关：不取日期面（零漂移）
         assert_eq!(qa_context(&two, false, QA_CONTEXT_TOP), "T\nB1\n---\nB2");
     ```

     （其后「进度行格式」断言保留。）
   - `qa_context_date_on_prefixes_and_by_subset`：从 `// M35：命中带互异 lt:t: 指针 + personal scope` 的注释起、到 `let hits: Vec<_> = … .collect();` 为止换成

     ```rust
             // 命中带互异 occurred_at（四个事件日期）；modified_at 留夹具值
             // 2026-11-21（不出现即证日期源是 occurred_at）
             let dates = [
                 "2026-03-15T09:00:00Z",
                 "2026-03-16T10:30:00Z",
                 "2026-03-17T23:59:59Z",
                 "2026-03-18T08:00:00Z",
             ];
             let hits: Vec<_> = ds
                 .memories
                 .iter()
                 .enumerate()
                 .map(|(i, m)| {
                     let mut v = dto_json(&echo_id(&m.body));
                     v["occurred_at"] = serde_json::json!(dates[i]);
                     v["modified_at"] = serde_json::json!("2026-11-21T00:00:00Z");
                     v
                 })
                 .collect();
     ```

     删掉其后的三个 `mount_transcript_at_for(…).await;` 块与 `hash_of` 闭包；用例文档里「日期取各命中 `lt:t:` 指针回溯的 transcript `at` 日期面」改成「日期取各命中 `occurred_at` 的日期面」。夹具沿用 2026 年的日期，所以末段断言循环里既有的三条（`[2026-03-15] mock body` / `[2026-03-16]` / `[2026-03-17]`）一字不动，只在其中补第四条 `assert!(u.contains("[2026-03-18] mock body"), "逐命中日期：{u}");`。
   - `qa_context_date_backtrack_three_states_table_driven` 整个函数换成列源三态：

     ```rust
     // ---- --qa-context-date 日期源 = occurred_at 列（三态表驱动） ----

     /// 日期源三态参数化：Shaped = 规范 RFC3339 → 日期前缀；Absent = 键缺席（旧版本
     /// serve 的 wire）与 Malformed = 畸形串 → 无前缀（不猜日期）。共同铁则：零
     /// `/api/transcripts/` 回溯请求（指针回溯已退役）；modified_at 日期（2026-11-21）恒不出现。
     #[test]
     fn qa_context_date_column_three_states_table_driven() {
         #[derive(Clone, Copy)]
         enum Shape {
             Shaped,
             Absent,
             Malformed,
         }
         struct Row {
             label: &'static str,
             shape: Shape,
             expect_prefix: Option<&'static str>,
         }
         let cases = [
             Row {
                 label: "规范串→日期前缀",
                 shape: Shape::Shaped,
                 expect_prefix: Some("[2024-03-15] mock body"),
             },
             Row {
                 label: "键缺席→无前缀",
                 shape: Shape::Absent,
                 expect_prefix: None,
             },
             Row {
                 label: "畸形串→无前缀",
                 shape: Shape::Malformed,
                 expect_prefix: None,
             },
         ];
         let rt = tokio::runtime::Runtime::new().unwrap();
         rt.block_on(async {
             for case in &cases {
                 let ds = dataset_with_answers(4);
                 let hits: Vec<_> = ds
                     .memories
                     .iter()
                     .map(|m| {
                         let mut v = dto_json(&echo_id(&m.body));
                         match case.shape {
                             Shape::Shaped => {
                                 v["occurred_at"] = serde_json::json!("2024-03-15T09:00:00Z")
                             }
                             Shape::Malformed => {
                                 v["occurred_at"] = serde_json::json!("not-a-timestamp")
                             }
                             Shape::Absent => {}
                         }
                         v
                     })
                     .collect();
                 let server = MockServer::start().await;
                 mount_eval_surface(&server, hits, 0).await;
                 mount_chat_qa(&server, "ans", vec!["1".to_string()]).await;
                 eval_body(
                     &mock_backend(&server),
                     &ds,
                     "external",
                     &[5],
                     "bm25",
                     0,
                     None,
                     0,
                     None,
                     Some(&qa_chat_opts(&server, true, false, false)),
                 )
                 .await
                 .unwrap();
                 let users = gen_users(&server).await;
                 assert!(!users.is_empty(), "{}：QA 链应有生成调用", case.label);
                 for u in &users {
                     if let Some(prefix) = case.expect_prefix {
                         assert!(u.contains(prefix), "{}：日期前缀：{u}", case.label);
                     } else {
                         assert!(!u.contains('['), "{}：不加前缀：{u}", case.label);
                     }
                     assert!(
                         !u.contains("2026-11-21"),
                         "{}：modified_at 日期不得出现：{u}",
                         case.label
                     );
                 }
                 let reqs = server.received_requests().await.unwrap();
                 assert!(
                     reqs.iter()
                         .all(|r| !r.url.path().starts_with("/api/transcripts/")),
                     "{}：零回溯请求",
                     case.label
                 );
             }
         });
     }
     ```

   - `dto_with_pointer` 改名 `dto_with_date`，第四参改 `occurred_at: &str`，函数体里 `v["scope"] = …` 与 `v["sources"] = …` 两行换成 `v["occurred_at"] = serde_json::json!(occurred_at);`，文档改成「组合路径测试 dto：[`dto_typed`] + 发生时间（`--qa-context-date` 的日期源——断言锚）」。其所在小节的注释标题 `// ---- M36 Task 2：--qa-bootstrap-context（A3-1 消费层分层模拟） ----` 不动。
   - `qa_bootstrap_context_combined_with_context_date`：两处 `dto_with_pointer(…, "lt:t:mac:s-1:…")` 改成 `dto_with_date("boot-user-A", "user", "user 高层画像 A", "2024-03-15T09:00:00Z")` 与 `dto_with_date("boot-sem-C", "semantic", "semantic 机制结论 C", "2024-03-16T10:30:00Z")`；删两个 `mount_transcript_at_for(…).await;`；文档「日期回溯窗吃**合并后**窗口：前置路命中（带 `lt:t:` 指针）也拿事件日期前缀（回溯窗若退回主路窗口…）」改成「日期窗吃**合并后**窗口：前置路命中也拿发生日期前缀（窗若退回主路窗口…）」，「主路命中（无指针）无前缀」改成「主路命中（未置 occurred_at）无前缀」；在 `let reqs = server.received_requests().await.unwrap();` 之后的两次 `count_search_with_type` 断言后面加

     ```rust
             assert!(
                 reqs.iter()
                     .all(|r| !r.url.path().starts_with("/api/transcripts/")),
                 "两旗标同开也零回溯请求"
             );
     ```

     末段的 `"无指针主路不加前缀"` 断言文案改 `"未置 occurred_at 的主路不加前缀"`。
   - `qa_context_date_off_no_prefix_but_by_subset_present`：只改注释——「（hits 明明带 modified_at）」改成「（命中仍带 modified_at）」，`// M35 零漂移锁：旗标关不得发回溯请求（--qa-context-date 独占` 与下一行 `// 回溯通道开关）` 合成一行的「零回溯请求（日期源改列后两态都不回溯）」。
3. `cargo test -p lingtai-cli eval::tests::qa` → Expected（RED）：编译错 `error[E0061]: this function takes 4 arguments but 3 arguments were supplied`（`qa_context` 仍是四参）。

- [ ] **Step 2: 实现转绿**

1. `crates/lingtai-cli/src/cli/commands/eval/qa.rs`：
   - 第 4 行改 `use std::collections::HashSet;`；第 9 行改 `use lingtai_types::pointer::rfc3339_date_face;`。
   - `qa_context` 整个函数（连同文档）换成：

     ```rust
     /// QA 生成的上下文：检索 hits 前 [`QA_CONTEXT_TOP`] 条的 title+body 拼接（title 缺省仅 body；
     /// 条间 `---` 分隔——LLM 可读的证据块）。`with_date`（`--qa-context-date`）：开时每条证据块
     /// 前缀 `[YYYY-MM-DD] `——日期 = 命中 `occurred_at` 的日期面（[`rfc3339_date_face`] 形状门：键缺席 / 畸形串 → 无前缀）；关 = 前缀零漂移。
     pub(super) fn qa_context(hits: &[MemoryDto], with_date: bool, top: usize) -> String {
         hits.iter()
             .take(top)
             .map(|h| {
                 let text = match h.title.as_deref() {
                     Some(t) if !t.trim().is_empty() => format!("{t}\n{}", h.body),
                     _ => h.body.clone(),
                 };
                 let date = if with_date {
                     rfc3339_date_face(&h.occurred_at)
                 } else {
                     None
                 };
                 match date {
                     Some(d) => format!("[{d}] {text}"),
                     None => text,
                 }
             })
             .collect::<Vec<_>>()
             .join("\n---\n")
     }
     ```

   - 删 `hit_event_dates` 与 `qa_context_date_skip_line`（连同文档）。
   - `QaChat` 的 `context_date` 文档（现为四行）换成三行：

     ```rust
         /// `--qa-context-date`：开 = 生成上下文每条命中前缀
         /// `[YYYY-MM-DD] `（日期源 = 命中的业务发生时间 `occurred_at`——
         /// eval 检索走 serve，DTO 直带该键，零回溯调用）；关 = 前缀零漂移。
     ```

     `context_top` 文档里的「只动 QA 上下文与日期回溯」（这句在 `qa.rs` 里跨行——「…日期回溯」换行接「窗，检索打分」；`args.rs` 的同句不跨行，见第 4 项）改成「只动 QA 上下文与日期窗」；`merge_bootstrap_hits` 文档里的「合并窗口进 [`qa_context`] / [`hit_event_dates`]，两者\n/// 内部 take([`QA_CONTEXT_TOP`]）取前 5」改成「合并窗口进 [`qa_context`]（内部 take([`QA_CONTEXT_TOP`]）取前 5」」。
2. `crates/lingtai-cli/src/cli/commands/eval/mod.rs`：
   - 第 27 行改 `use std::collections::BTreeMap;`；`use qa::{…}` 列表删 `hit_event_dates, ` 与 `qa_context_date_skip_line, `。
   - 删 `// qa-context-date 的回溯缓存（(owner, 指针) → at 日期面）` 起四行（两条注释 + `let mut qa_date_cache` + `let mut qa_date_missing`）。
   - 循环内 `// 日期源事件时间化——context_date 开时逐命中` 起到 `let dates = … };` 整段（约 11 行）换成两行注释：

     ```rust
                     // 日期前缀直接读命中 DTO 的 occurred_at（旗标关 =
                     // qa_context 不取日期面，零额外调用）
     ```

     `let mem_ctx = qa_context(window, chat.context_date, &dates, k);` 改 `let mem_ctx = qa_context(window, chat.context_date, k);`。
   - 删循环后的 `// 无事件日期命中的汇总：…` 三行注释与 `if qa_date_missing > 0 { … }` 块。
3. `crates/lingtai-mcp/src/rest.rs`：删 `transcript_at`（函数连同其文档块）与测试 `transcript_at_maps_endpoint_states`（连同文档）；测试模块顶部 `use wiremock::matchers::{method, path, query_param};` 若 `query_param` 再无使用则改成 `{method, path}`（编译器会报 unused import）；`search_until_graded` 的文档首两行换成：

   ```rust
       /// as-of 检索（eval bisect 臂）：`until` 闭区间过滤业务发生时间
       /// （缺值回落 `created_at`）——memory 臂播种不带发生时间，读数口径仍是
       /// 「该时刻已存在」的记忆集；失败分级同 [`Self::search_with_limit_graded`]。
   ```
4. `crates/lingtai-cli/src/cli/args.rs` 四段 help 文案：
   - `qa_context_date`（现为七行 help 文档，整段换成三行）：

     ```
         /// QA 上下文日期前缀：--qa-judge 的生成上下文每条检索命中前缀
         /// [YYYY-MM-DD]——取命中 occurred_at 的日期面（encode 产物 = 会话段事件
         /// 时间；缺值行回落创建时间）；键缺席 / 畸形 → 无前缀。缺省关 = 零漂移
     ```
   - `qa_bootstrap_context` 里的「与日期回溯窗（合并后前 5）」改「与日期窗（合并后前 5）」。
   - `qa_context_top` 里的「只动 QA 上下文与日期回溯窗」改「只动 QA 上下文与日期窗」。
   - `bisect` 里的「——逐点以 until=ts 过滤 created_at 重跑检索打分，报告 bisect 段」改「——逐点以 until=ts 按发生时间（缺值回落 created_at——memory 臂播种不带发生时间，口径不变）重跑检索打分，报告 bisect 段」。
5. `crates/lingtai-cli/src/cli/commands/eval/pipeline.rs` 的 `at_of` 文档里，从 `/// **消费面核查记档（顺带项——「只写不读」疑虑）**：` 起连续七行（到 `/// 数据（段级时序分层读数等未来消费面就绪即用，不删）。` 止）换成三行：

   ```rust
       /// **消费面核查记档**：指针回溯打分（[`pipeline_pointer_ranked`]）只消费段
       /// session_id，时刻不参与；QA 日期面读命中 DTO 的 `occurred_at`（encode 产物
       /// 取的就是这里的 `at`），不经本表；保留为播种事实数据（未来消费面就绪即用）。
   ```
6. 残留口径——四处注释还把 eval `--qa-context-date` 写成指针回溯的同语义消费方：

   - `crates/lingtai-mcp/src/rest.rs` 的 `trace_pointer` 返回结构文档：删去「；eval qa-context-date 另消费 `at`」及其下一行括注「（事件时间——行在场即有）」这半句，前半「…会让 Agent 误以为拿到全文」保留并补句号。
   - `crates/lingtai-mcp/src/source_view.rs` 的 `owner_of_scope` 文档「core 面 rerank 精排日期回溯与 eval qa-context-date 与本品同语义」改「core 面 rerank 精排日期回溯与本品同语义」。
   - `crates/lingtai-search/src/engine.rs` 的 `event_date_of` 文档「——与 eval qa-context-date / source_view 同款」改「——与 source_view 同款」。
   - `crates/lingtai-types/src/pointer.rs` 里 `owner_of_scope_strips_personal_prefix` 的用例文档「（rerank 精排日期回溯与 eval」换行「qa-context-date 共用本原语）」改「（rerank 精排日期回溯用本原语）」。

   同文件 `rfc3339_date_face` 的文档「消费点 rerank 精排与 eval qa-context-date」**保留**——改读列之后 eval 仍消费它（`qa_context` 取日期面），这半句不过时；只把同一段里的「畸形 `at` 不产伪日期」改成「畸形时间串不产伪日期」（eval 侧传的是 `occurred_at`，不再只有 `at`）。
7. 跑：

   ```bash
   cargo test -p lingtai-cli eval
   cargo test -p lingtai-mcp
   ```

   并核一遍残留：`grep -rn "qa-context-date" crates | grep -E "回溯|backtrack"` 只应剩 `cross_check` / StaleBench 一类仍走指针回溯的表述与 `eval/qa.rs` 自身（以实际命中为准逐条读）。

   Expected（GREEN）：`qa_pure_helpers_locks`、`qa_context_date_off_no_prefix_but_by_subset_present`、`qa_context_date_on_prefixes_and_by_subset`、`qa_context_date_column_three_states_table_driven`、`qa_bootstrap_context_combined_with_context_date` 全 `ok`；`transcript_at_maps_endpoint_states` 不再出现在输出里。

- [ ] **Step 3: lint 与提交**

```bash
cargo build --workspace --all-targets
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all && cargo fmt --all -- --check
cd /private/tmp/lt-occam-j-wt
git add -A
git commit -m "refactor(eval): --qa-context-date 日期源改读 occurred_at 列，指针回溯退役"
```

---

### Task 7: 工具描述与板块文档滚动

`memory_add` / `memory_search` 的工具描述与参数文档补 `occurred_at` 用法（面向模型的文本，英文；行为门 C 在 Task 8 验证）；十份板块文档滚动发生时间语义（api / architecture / frozen-contracts / testing / deployment，各两语）；spec 登记表状态更新。文档锚点一律按「原文片段」定位（行号会随基线漂移）；下表每个片段都在批 A 尖端 `7549f0ab` 上用 `grep -F -c` 核过，「×N」是出现次数——替换时 N 处全改。表格外用 bullet 写的两条锚点含竖线，不进表格。

**Files:**
- Modify: `crates/lingtai-mcp/src/lib.rs`（`MemorySearchParams` 的 `since` / `until` 文档、`memory_search` 与 `memory_add` 的 `description`、`memory_search` 的 rustdoc）
- Modify: `docs/api.md`、`docs/api.zh-CN.md`、`docs/architecture.md`、`docs/architecture.zh-CN.md`、`docs/frozen-contracts.md`、`docs/frozen-contracts.zh-CN.md`、`docs/testing.md`、`docs/testing.zh-CN.md`、`docs/deployment.md`、`docs/deployment.zh-CN.md`
- Modify: `docs/specs/README.md`、`docs/specs/2026-12-12-occam-program.md`（状态列）

**Interfaces:**
- Consumes: Task 1–6 的全部产出（本任务只动文字）。
- Produces: 行为门 C 所测的工具描述文本（`memory_add` / `memory_search` 的 `description`）。

- [ ] **Step 1: 工具描述（英文协议文本）**

`crates/lingtai-mcp/src/lib.rs`（四个片段各 ×1；该文件现 1691 行，本批净增约 20 行，离 2000 行上限有余量）：

1. `memory_search` 的 `description`：把 `optional since/until (RFC3339 with timezone, closed interval on created_at)` 换成
   `optional since/until (RFC3339 with timezone, closed interval on occurred_at — the time the remembered event happened; memories without one fall back to their creation time)`；
   同一字符串里 `drill into source_memory_id with memory_get/source_view.` 之后插入
   ` Every hit carries occurred_at (RFC3339 UTC): when the remembered event happened or was learned — use it to answer when-questions and to pick since/until.`
2. `memory_add` 的 `description` 末尾（`— do not pass it.` 之后）追加
   ` Optional occurred_at (RFC3339 with timezone): when the event happened or when you learned it — set it whenever the user mentions a date or a resolvable relative time; omit it for timeless facts (it defaults to now).`
3. `MemorySearchParams` 的两段参数文档（既有中文，只改语义句）：`created_at 检索下界（RFC3339 **带时区**，闭区间，M99）` 改成 `发生时间检索下界（occurred_at，缺值回落 created_at；RFC3339 **带时区**，闭区间）`；`created_at 检索上界（RFC3339 **带时区**，闭区间，M99）` 同款改成 `发生时间检索上界（occurred_at，缺值回落 created_at；RFC3339 **带时区**，闭区间）`。
4. `memory_search` 的 rustdoc（跨两行）「按 created_at」换行接「闭区间过滤。」改成「按发生时间」换行接「闭区间过滤（缺值回落 `created_at`）；每条命中带 `occurred_at` 读键。」

- [ ] **Step 2: 板块文档——api 两语**

`docs/api.md`：

| # | 原文片段（×次数） | 改成 |
|---|---|---|
| 1 | `closed interval, acts on \`created_at\``（×1，列表参数） | `closed interval, acts on the event time \`occurred_at\` — rows without one fall back to \`created_at\`` |
| 2 | `confidence?, expires_at?, trigger_at?}`（×2：save 与 PATCH 的 body 键列） | `confidence?, expires_at?, trigger_at?, occurred_at?}` |
| 3 | `expires_at?, trigger_at?, fired_at?}`（×1，upsert body） | `expires_at?, trigger_at?, fired_at?, occurred_at?}` |
| 4 | `keeps both fields as-is. The **upsert update branch**`（×1） | `keeps both fields as-is. \`occurred_at\` is two-state only: passed → normalized set, absent → keeps the stored value. The **upsert update branch**` |
| 5 | `/ absent or empty string → keeps old);`（×1） | `/ absent or empty string → keeps old); \`occurred_at\`: passed → normalized set, absent → keeps old (two-state);` |
| 6 | `approval enters the scan surface); atomic extraction`（×1） | `approval enters the scan surface); \`occurred_at\` additive key = when the remembered event happened (normalized UTC on store, invalid → \`invalid_params\`; no direction check; absent = the creation time); atomic extraction` |
| 7 | `split rows carry no \`trigger_at\` / \`expires_at\``（×2：路由表 save 行与工具表 `memory_add` 行） | `split rows inherit \`occurred_at\` and carry no \`trigger_at\` / \`expires_at\`` |
| 8 | `as a 12-key JSON object (id / type / scope / title / body / confidence / status / tags / sources / created_at / modified_at / last_accessed_at — the TTL`（×1） | `as a 13-key JSON object (id / type / scope / title / body / confidence / status / tags / sources / created_at / modified_at / last_accessed_at / occurred_at — the TTL` |
| 9 | `(only the current-row form answers with them);`（×1，as-of 已知边界 ③——批 A 尖端上 decay 那条已删，序号前移） | `(only the current-row form answers with them); \`occurred_at\` **is** in the snapshot and as-of answers with the snapshot's value (a pre-column 12-key snapshot falls back to its \`created_at\`);` |
| 10 | `closed interval on \`created_at\`; illegal / timezone-less / empty → 400`（×1，检索参数表） | `closed interval on the event time \`occurred_at\` (rows without one fall back to \`created_at\`); illegal / timezone-less / empty → 400` |
| 11 | `(16 keys — \`kind\` + every \`Memory\` field, \`expires_at\` / \`trigger_at\` / \`fired_at\` included)`（×1，用户 jsonl 导出） | `(17 keys — \`kind\` + every \`Memory\` field, \`expires_at\` / \`trigger_at\` / \`fired_at\` / \`occurred_at\` included)` |
| 12 | `closed interval on \`created_at\`, the same semantics as REST`（×1，工具语义段 `memory_search`） | `closed interval on the event time \`occurred_at\` — rows without one fall back to \`created_at\` — the same semantics as REST` |
| 13 | `closed interval on created_at; illegal → invalid_params`（×1，MCP 清单表 `memory_search` 行） | `closed interval on occurred_at (rows without one fall back to created_at); illegal → invalid_params` |
| 14 | `round-trips three optional time keys per entry — \`expires:\` / \`trigger_at:\` / \`fired_at:\` in the frontmatter are passed through`（×1） | `round-trips four optional time keys per entry — \`expires:\` / \`trigger_at:\` / \`fired_at:\` / \`occurred_at:\` (\`occurred_at:\` is written only when the event time differs from the creation time) in the frontmatter are passed through` |
| 15 | `editing only title/tags/scope/type on an already-imported entry requires`（×1，metadata caveat） | `editing only title/tags/scope/type/\`occurred_at\` on an already-imported entry requires` |
| 16 | `gated edit proposal (target untouched until approved)`（×2：工具表与 MCP 清单表的 `memory_edit` 行） | `gated edit proposal (target untouched until approved; the proposal row inherits the target's \`occurred_at\`)` |

表格外的三条：

- 工具表 `memory_add` 签名（`confidence?, expires_at?, trigger_at?)` 之后紧跟反引号、竖线与 `write — lands pending first`，×1）：`trigger_at?` 之后加 `occurred_at?`。
- MCP 清单表 `memory_add` 的 Input essentials（`confidence?, expires_at?, trigger_at?` 之后紧跟反引号与竖线，×1）：同上。
- 在 `- **PATCH edit face**: passing \`trigger_at\` re-arms the trigger` 这条 bullet 之前（即 `trigger_at` bullet 之后）新增一条：

  ```markdown
  - `occurred_at` (optional): when the remembered event happened or was learned — RFC3339 with a timezone, normalized to UTC at the same single point; invalid → 400; **no direction check** (a past time is the main use case); absent = the creation time. The DTO always carries `occurred_at` (rows stored without one read back their creation time).
  ```

`docs/api.zh-CN.md`：

| # | 原文片段（×次数） | 改成 |
|---|---|---|
| 1 | `闭区间，作用于 \`created_at\``（×1） | `闭区间，作用于业务发生时间 \`occurred_at\`（缺值行回落 \`created_at\`）` |
| 2 | `confidence?, expires_at?, trigger_at?}`（×2） | `confidence?, expires_at?, trigger_at?, occurred_at?}` |
| 3 | `expires_at?, trigger_at?, fired_at?}`（×1） | `expires_at?, trigger_at?, fired_at?, occurred_at?}` |
| 4 | `不传则两键保旧。`（×1） | `不传则两键保旧。\`occurred_at\` 只有双态：传入即归一设值、不传保留库内现值。` |
| 5 | `/ 不传或空串保旧）；`（×1） | `/ 不传或空串保旧）；\`occurred_at\` 双态（传入即归一设值 / 不传保旧）；` |
| 6 | `改动前记忆形态的 12 键 JSON 对象（id / type / scope / title / body / confidence / status / tags / sources / created_at / modified_at / last_accessed_at——TTL`（×1） | `改动前记忆形态的 13 键 JSON 对象（id / type / scope / title / body / confidence / status / tags / sources / created_at / modified_at / last_accessed_at / occurred_at——TTL` |
| 7 | `——三键不入快照（只有当前行形态才带）；`（×1） | `——三键不入快照（只有当前行形态才带）；\`occurred_at\` **入**快照，as-of 按快照值回答（列落地前的 12 键快照回落其 \`created_at\`）；` |
| 8 | `闭区间作用于 \`created_at\`；非法/缺时区/空串 → 400`（×1，检索参数表） | `闭区间作用于业务发生时间 \`occurred_at\`（缺值行回落 \`created_at\`）；非法/缺时区/空串 → 400` |
| 9 | `（16 键——\`kind\` + \`Memory\` 全字段，含 \`expires_at\` / \`trigger_at\` / \`fired_at\`）`（×1） | `（17 键——\`kind\` + \`Memory\` 全字段，含 \`expires_at\` / \`trigger_at\` / \`fired_at\` / \`occurred_at\`）` |
| 10 | `闭区间作用于 \`created_at\`；非法 → \`invalid_params\``（×1，工具表 `memory_search` 行） | `闭区间作用于业务发生时间 \`occurred_at\`（缺值行回落 \`created_at\`）；非法 → \`invalid_params\`` |
| 11 | `拆分行不带 \`trigger_at\` / \`expires_at\``（×2：路由表与工具表） | `拆分行继承 \`occurred_at\`、不带 \`trigger_at\` / \`expires_at\`` |
| 12 | `闭区间作用于 \`created_at\`，与 REST 同语义`（×1） | `闭区间作用于业务发生时间 \`occurred_at\`（缺值行回落 \`created_at\`），与 REST 同语义` |
| 13 | `闭区间作用于 created_at；非法 → invalid_params`（×1，无反引号，MCP 清单表） | `闭区间作用于业务发生时间 occurred_at（缺值行回落 created_at）；非法 → invalid_params` |
| 14 | `mirror 格式逐条往返三个可选时间键——frontmatter 里的 \`expires:\` / \`trigger_at:\` / \`fired_at:\` 透传给 upsert-by-source（其余格式都不带）；`（×1） | `mirror 格式逐条往返四个可选时间键——frontmatter 里的 \`expires:\` / \`trigger_at:\` / \`fired_at:\` / \`occurred_at:\`（仅当发生时间 ≠ 创建时间时导出）透传给 upsert-by-source（其余格式都不带）；` |
| 15 | `只改已导入条目的 title/tags/scope/type，`（×1，metadata caveat） | `只改已导入条目的 title/tags/scope/type/occurred_at，` |
| 16 | `门禁编辑提案（批准前目标不动）`（×2：工具表与 MCP 清单表的 `memory_edit` 行） | `门禁编辑提案（批准前目标不动；提案行继承目标的 \`occurred_at\`）` |

表格外的三条：

- 工具表 `memory_add` 签名（`confidence?, expires_at?, trigger_at?)` 之后紧跟反引号、竖线与 `写入——先落 pending`，×1）：`trigger_at?` 之后加 `occurred_at?`。
- MCP 清单表 `memory_add` 行的「入参要点」列（中文表没有英文表头那串字；定位靠 `confidence?, expires_at?, trigger_at?` 之后紧跟反引号与竖线，×1）：同上。
- 在 `- **PATCH 编辑面**：传入 \`trigger_at\` 即重挂触发` 这条 bullet 之前新增一条：

  ```markdown
  - `occurred_at`（可选）：这条记忆所述的事发生或被得知的时刻——RFC3339 带时区，与 `expires_at` 同一单点归一为 UTC；非法 → 400；**不校验方向**（过去时间是主用例）；不传 = 取创建时刻。DTO 恒带 `occurred_at`（库内缺值的行读回创建时刻）。
  ```

- [ ] **Step 3: 板块文档——architecture / frozen-contracts / testing / deployment 两语**

`docs/architecture.md`：

| # | 原文片段（×次数） | 改成 |
|---|---|---|
| 1 | `migrations v1..v27, PG chain v1..v28`（×1，概览表） | `migrations v1..v28, PG chain v1..v29` |
| 2 | `§3.2 the migration ledger v1..v27`（×1） | `§3.2 the migration ledger v1..v28` |
| 3 | `### 3.2 Migration Ledger v1..v27 (PG chain v1..v28 —`（×1） | `### 3.2 Migration Ledger v1..v28 (PG chain v1..v29 —` |
| 4 | `  fired_at TEXT                   -- v25 one-shot trigger ledger (NULL = not yet fired; the dedup key)`（×1，权威 DDL 末列） | 该行改逗号结尾，其后新增一行 `  occurred_at TEXT,               -- v28 business event time (NULL = unset; reads and the since/until predicate fall back to created_at; TIMESTAMPTZ on PG)` |
| 5 | `version_no INTEGER NOT NULL, snapshot TEXT NOT NULL,  -- full JSON snapshot`（×1，memory_versions DDL） | `version_no INTEGER NOT NULL, snapshot TEXT NOT NULL,  -- full JSON snapshot (13 keys incl. occurred_at; pre-column rows carry 12)` |
| 6 | `` `name TEXT` display-name column ``（×1，迁移账 v27 行） | 该行之后新增一行（见下） |
| 7 | `- v27 scope_meta.name (PG v28): a probe-missing column replays the additive ALTER (rows untouched).`（×1，自愈清单） | 其后新增一条 `- v28 memories.occurred_at (PG v29): same — a probe-missing column replays the additive ALTER (rows untouched; the backfilled NULL means the event time falls back to the creation time).` |
| 8 | `normalize into a **closed interval on \`created_at\`** (not \`modified_at\` — the latter is disturbed by review/touch).`（×1，§3.4） | `normalize into a **closed interval on the business event time \`occurred_at\`** (rows stored without one fall back to \`created_at\` — the predicate is \`COALESCE(occurred_at, created_at)\`; not \`modified_at\` — the latter is disturbed by review/touch).` |
| 9 | `(status/scope trailing star/type/created_at) push down into SQL WHERE`（×1，pg_search 下推清单） | `(status/scope trailing star/type/\`COALESCE(occurred_at, created_at)\`) push down into SQL WHERE` |
| 10 | `target column **created_at** (memory formation time — modified_at is polluted by review/touch and is not business time).`（×1，§7 检索参数） | `target column **the business event time \`occurred_at\`**, with rows stored without one falling back to \`created_at\` (modified_at is polluted by review/touch and is not business time).` |
| 11 | `- Every edit (PATCH), status flip (status), and rollback (rollback) appends a memory_versions snapshot;`（×1，§3.3 as-of 段） | 句尾补一句：` The snapshot is a 13-key JSON object (the 12 previous keys plus \`occurred_at\` — when the remembered event happened; pre-column snapshots carry 12 and read back with the \`created_at\` fallback).` |
| 12 | `LingTai does **not** claim business-time "which facts were true at T" — that needs \`valid_at\` inside the memory body, a marked directional gap deferred as an independent line;`（×1，Graphiti 对标段） | `LingTai does **not** claim business-time validity "which facts were true at T": the single-sided business time landed first (\`memories.occurred_at\` — when the remembered event happened, filterable through \`since\` / \`until\`), while validity intervals and the \`invalid_at\` edge stay a deferred independent line;` |

第 6 条新增的迁移账行：

```markdown
| v28 | memories gains the `occurred_at` business event-time column (PG v29) — when the remembered event happened or was learned; RFC3339, NULL = unset (reads and the `since`/`until` predicate fall back to `created_at`). Pure additive, zero backfill, `column_exists`-guarded; no index. |
```

`docs/architecture.zh-CN.md`：

| # | 原文片段（×次数） | 改成 |
|---|---|---|
| 1 | `migrations v1..v27、PG 链 v1..v28`（×1，概览表） | `migrations v1..v28、PG 链 v1..v29` |
| 2 | `§3.2 是迁移账 v1..v27`（×1） | `§3.2 是迁移账 v1..v28` |
| 3 | `### 3.2 迁移账 v1..v27（PG 链 v1..v28——`（×1） | `### 3.2 迁移账 v1..v28（PG 链 v1..v29——` |
| 4 | `  fired_at TEXT                   -- v25 一次性触发记账（NULL = 未触发；去重键）`（×1，权威 DDL 末列） | 该行改逗号结尾，其后新增一行 `  occurred_at TEXT,               -- v28 业务发生时间（NULL = 缺值，读出与 since/until 谓词回落 created_at；PG 侧 TIMESTAMPTZ）` |
| 5 | `  version_no INTEGER NOT NULL, snapshot TEXT NOT NULL,  -- JSON 全量快照`（×1，memory_versions DDL） | `  version_no INTEGER NOT NULL, snapshot TEXT NOT NULL,  -- JSON 全量快照（13 键，含 occurred_at；列落地前的行是 12 键）` |
| 6 | `` `name TEXT` 显示名列 ``（×1，迁移账 v27 行） | 该行之后新增一行（见下） |
| 7 | `- v27 scope_meta.name（PG v28）：列探针缺失即重放 additive ALTER（行数据不动）。`（×1，自愈清单） | 其后新增一条 `- v28 memories.occurred_at（PG v29）：同款——列探针缺失即重放 additive ALTER（行数据不动；补列恒 NULL = 发生时间回落创建时间）。` |
| 8 | `归一为 **\`created_at\` 上的闭区间**（非 \`modified_at\`——后者受审核/touch 干扰）。`（×1） | `归一为 **业务发生时间 \`occurred_at\` 上的闭区间**（缺值行回落 \`created_at\`——谓词写作 \`COALESCE(occurred_at, created_at)\`；非 \`modified_at\`——后者受审核/touch 干扰）。` |
| 9 | `（status/scope 尾星/type/created_at）`（×1，pg_search 下推清单） | `（status/scope 尾星/type/\`COALESCE(occurred_at, created_at)\`）` |
| 10 | `作用列 **created_at**（记忆形成时间——modified_at 受审核/touch 干扰，非业务时间）。`（×1） | `作用列 **业务发生时间 \`occurred_at\`**，缺值行回落 \`created_at\`（modified_at 受审核/touch 干扰，非业务时间）。` |
| 11 | `- 每次编辑（PATCH）、状态翻转（status）、回滚（rollback）都追加 memory_versions 快照；`（×1，as-of 段） | 该句所在 bullet 末尾补一句「快照是 13 键 JSON 对象（原 12 键加 `occurred_at`——这条记忆所述的事何时发生；列落地前的快照是 12 键，读回回落 `created_at`）。」 |
| 12 | `灵台**不宣称** business-time「T 时刻哪些事实为真」——那需要 \`valid_at\` 进记忆体，属已标出的方向性缺口，独立线递延；`（×1，Graphiti 对标段） | `灵台**不宣称** business-time 有效期「T 时刻哪些事实为真」：单边的业务时间已先落地（\`memories.occurred_at\`——这条记忆所述的事何时发生，可经 \`since\` / \`until\` 过滤），有效期区间与 \`invalid_at\` 失效边仍属递延的独立线；` |

第 6 条新增的迁移账行：

```markdown
| v28 | memories 加 `occurred_at` 业务发生时间列（PG 侧落 v29）——这条记忆所述的事发生或被得知的时刻；RFC3339，NULL = 缺值（读出与 `since`/`until` 谓词回落 `created_at`）。纯加列、零回填、`column_exists` 守卫幂等；不建索引。 |
```

`docs/frozen-contracts.md`：

| # | 原文片段（×次数） | 改成 |
|---|---|---|
| 1 | `  RFC3339 with timezone, closed interval on \`created_at\`, same semantics as`（×1，行首两空格，`memory_search` 参数豁免条的第二行） | `  RFC3339 with timezone, closed interval on the business event time \`occurred_at\` — rows without one fall back to \`created_at\`; until 2026-12-13 it was \`created_at\` — same semantics as` |
| 2 | `\`lingtai gen\` wording that exemption EX-4 had kept (architecture.md §10).`（×1，门槛第 4 条末行） | 该行之后空一行并新增第 5 条（见下） |

`docs/frozen-contracts.zh-CN.md`：

| # | 原文片段（×次数） | 改成 |
|---|---|---|
| 1 | `  \`created_at\` 闭区间，与 REST \`/api/search\` 同语义）。`（×1，行首两空格，`memory_search` 参数豁免条的第二行） | `  业务发生时间 \`occurred_at\` 闭区间——缺值行回落 \`created_at\`，2026-12-13 前为 \`created_at\`，与 REST \`/api/search\` 同语义）。` |
| 2 | `   skill-md\`，替换豁免项 EX-4 保留的已退役词位 \`lingtai gen\`（architecture.zh-CN.md §10）。`（×1，行首三空格，门槛第 4 条末行） | 该行之后空一行并新增第 5 条（见下） |

新增的第 5 条（en / zh）：

```markdown
5. **Announced additive keys and one semantic change** (2026-12-13, the `occurred_at` batch): additive keys — `MemoryDto.occurred_at` (always present), `occurred_at` on `memory_add` / REST save / PATCH / upsert-by-source, the 13th version-snapshot key, `occurred_at:` in the mirror export. Semantic change with an unchanged shape — `since` / `until` filter on the business event time (`occurred_at`; rows without one fall back to `created_at`) instead of `created_at`; the `memory_search` / `memory_add` descriptions changed accordingly (text only).
```

```markdown
5. **预告性 additive 键与一处语义变更**（2026-12-13，`occurred_at` 批）：additive 键——`MemoryDto.occurred_at`（恒在）、`memory_add` / REST save / PATCH / upsert-by-source 的 `occurred_at`、版本快照第 13 键、镜像导出的 `occurred_at:`。形状不变的语义变更——`since` / `until` 改按业务发生时间（`occurred_at`，缺值行回落 `created_at`）过滤，此前是 `created_at`；`memory_search` / `memory_add` 的描述随改（仅文本）。
```

`docs/testing.md`：

| # | 原文片段（×次数） | 改成 |
|---|---|---|
| 1 | `The date source is the first \`lt:t:\` pointer among hit sources, traced back to the transcript timestamp; with no pointer, no date is guessed.`（×1，`--qa-context-date` 条） | `The date source is each hit's \`occurred_at\` (the business event time — encode takes it from the session's event time; rows without one carry their creation time); a malformed value gets no prefix. No REST backtracking is involved.` |
| 2 | `(closed interval over \`created_at\` — the set of memories that existed at that moment; memory arm only, pipeline sowing has no as-of semantics)`（×1，`--bisect` 条） | `(\`until\` filters on the business event time with the \`created_at\` fallback; memory-arm seeding carries no event time, so the reading still means the memories that existed at that moment; memory arm only, pipeline sowing has no as-of semantics)` |

`docs/testing.zh-CN.md`：

| # | 原文片段（×次数） | 改成 |
|---|---|---|
| 1 | `日期源 = 命中 sources 首个 \`lt:t:\` 指针回溯 transcript 时间戳；无指针不猜日期。`（×1） | `日期源 = 命中 \`occurred_at\`（业务发生时间——encode 取会话段事件时间；缺值行带创建时间）；畸形值不加前缀。不再经 REST 回溯。` |
| 2 | `（\`created_at\` 闭区间——该时刻已存在的记忆集；仅 memory 臂，pipeline 播种无 as-of 语义）`（×1，`--bisect` 条） | `（\`until\` 按发生时间过滤、缺值回落 \`created_at\`——memory 臂播种不带发生时间，读数仍是「该时刻已存在的记忆集」；仅 memory 臂，pipeline 播种无 as-of 语义）` |

`docs/deployment.md` / `docs/deployment.zh-CN.md`（当前 schema 版本行；顺带把「每已应用版本一行」改准——单步基线之后版本账恒是单行，这正是 Task 1 Step 2 路径 a 不能 `INSERT` 新行的原因）：

| 文件 | 原文片段（×次数） | 改成 |
|---|---|---|
| en | `**PG** in a \`schema_migrations\` table (one row per applied version). The current schema version is **27 on SQLite / 28 on PG**.`（×1） | `**PG** in a \`schema_migrations\` table (a single row carrying the current version). The current schema version is **28 on SQLite / 29 on PG**.` |
| zh | `**PG** 经 \`schema_migrations\` 表（每已应用版本一行）。当前 schema 版本 = **SQLite 27 / PG 28**。`（×1） | `**PG** 经 \`schema_migrations\` 表（单行，记当前版本）。当前 schema 版本 = **SQLite 28 / PG 29**。` |

行为门读数小节（`docs/testing.md` 的 §2.6 与 zh 对应小节）在 Task 8 Step 6 跑完读数才写。

- [ ] **Step 4: spec 登记表状态**

- `docs/specs/README.md` 的批 J 行（行首 `| \`2026-12-13-occam-j-occurred-at.md\` |`，×1）状态列 `spec 与实施计划已评审定稿；等批 A 合入后开工` 改 `plan 已评审修订，SDD 执行中`。
- `docs/specs/2026-12-12-occam-program.md` §六 J 行（行首 `| J | \`2026-12-13-occam-j-occurred-at.md\` |`，×1）的 plan 列已是 `docs/superpowers/plans/2026-12-13-occam-j-occurred-at.md`（不动），状态列 `一级已定：\`occurred_at\` + 时间过滤换轴（甲）；spec 与实施计划已评审定稿；等批 A 合入后开工` 改成 `一级已定：\`occurred_at\` + 时间过滤换轴（甲）；设计已认可；plan 已评审修订，执行中`。

上面两格「原文」是批 J 的文档提交落到批 A 分支之后的样子（随 spec、plan 一起提交，开工时 `<BASE>` 上就是它们）；两个定位片段在批 A 尖端上各 ×1。开工时若读到的状态列不是上面这版原文，说明那笔文档提交没落到基线上——停下向控制者确认，不要照着眼前的旧文案自己改写。

- [ ] **Step 5: 核对、lint 与提交**

```bash
grep -rn "created_at 闭区间\|closed interval on created_at" docs/*.md      # 期望零命中
grep -nF "27 on SQLite / 28 on PG" docs/deployment.md                        # 期望零命中
grep -nF "SQLite 27 / PG 28" docs/deployment.zh-CN.md                        # 期望零命中
grep -n "12-key\|12 键" docs/api.md docs/api.zh-CN.md                         # 期望只剩 as-of 边界 ③ 里「pre-column 12-key snapshot」/「列落地前的 12 键快照」各一处
cargo test -p lingtai-mcp
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all && cargo fmt --all -- --check
cd /private/tmp/lt-occam-j-wt
git add -A
git commit -m "docs: 工具描述补 occurred_at 用法；板块文档滚动业务发生时间语义（迁移账、快照 13 键、since/until 换轴、schema 版本）"
```

**不在本任务**（记欠账，spec 由控制者收）：`integrations/claude-code/CLAUDE-memory.md` 的 `occurred_at` 写入指引——接入物改动，要单独过行为门。

---

### Task 8: 行为门（真模型）、全量门与收口

三道行为门按 spec §五：A = 上下文带日期的 QA 增量；B = 换轴后的检索可见性（相对窗一段只报读数）；C = 工具描述驱动的 Agent 行为（C1 / C2 各用独立库与端口）。**开跑前先向用户确认**（费用与小时级耗时）。然后全量门、验收脚本、终扫、汇报；合并后的记档步骤列在末尾。

**Files:**
- Create（临时，不入库）: `/private/tmp/lt-occam-j-ev/`（配置、脚本、报告、库副本）
- Modify（读数记档，跑完才动）: `docs/testing.md`、`docs/testing.zh-CN.md`
- Modify（合并后）: `docs/milestones.md`、`docs/milestones.zh-CN.md`、`docs/specs/2026-12-13-occam-j-occurred-at.md` §八、`docs/specs/README.md`、`docs/specs/2026-12-12-occam-program.md`

**Interfaces:**
- Consumes: 本地 omlx `127.0.0.1:8002`（`[llm.chat]` Qwen3.6-35B-A3B-4bit、`[llm.embedding]` bge-m3-mlx-8bit；key 在 `~/.omlx/settings.json` 的 `auth.api_key`）；LoCoMo `locomo10.json`（`/Users/hjx/workspace/dataset/locomo/data/locomo10.json`，10 个样本 / 原始 1986 题——eval 装载后 1973 题，转换器跳过 4 条无 evidence、9 条 evidence 悬空；cat2 原始 321 题、装载后 320 题）；无头 `claude -p`（缺省模型是代理上的 GLM-5.4）；Task 7 落地的工具描述文本（行为门 C 的被测对象）；Task 0 Step 2 的库路径裁定（Step 7 / Step 8 的 DSN 组）。

- [ ] **Step 0: 向用户确认**

汇报三道门将调真模型（omlx 本地模型 + 无头 claude 的代理模型）、预计小时级、需要占用 15436 实例跑全量门；得到确认后再往下走。

- [ ] **Step 1: 环境与二进制**

```bash
<ENV>
cd /private/tmp/lt-occam-j-wt
cargo build --release -p lingtai-cli
ls -l /private/tmp/lt-occam-j-target/release/lingtai     # mtime 晚于分支最新提交
curl -s -m 5 -o /dev/null -w "omlx http=%{http_code}\n" http://127.0.0.1:8002/v1/models   # 401 = 服务在、鉴权开
EV=/private/tmp/lt-occam-j-ev; mkdir -p $EV/a $EV/b $EV/c
KEY="$(/opt/homebrew/bin/node -e 'console.log(JSON.parse(require("fs").readFileSync(process.env.HOME+"/.omlx/settings.json","utf8")).auth.api_key)')"
cat > $EV/extra-arms.toml <<EOF
[llm.chat]
base_url = "http://127.0.0.1:8002/v1"
model = "Qwen3.6-35B-A3B-4bit"
api_key = "$KEY"
enable_thinking = false

[llm.embedding]
base_url = "http://127.0.0.1:8002/v1"
model = "bge-m3-mlx-8bit"
api_key = "$KEY"
dims = 1024

[dream]
schedule_secs = 0
EOF
sed 's/^schedule_secs = 0$/schedule_secs = 5/' $EV/extra-arms.toml > $EV/extra-mother.toml
```

说明：母库跑 D 臂（蒸馏臂）——transcript 通道关（缺省）+ `[dream] schedule_secs = 5` 让 encode 把段蒸馏成记忆（`docs/testing.md` §2.1 的三臂口径）；各臂用副本、`schedule_secs = 0` 关掉 dream 调度（打分期间库不再被提炼 pass 改写）。若 key 含 `"` 或 `\`，把两处 `api_key = "…"` 改成 TOML 单引号字面量串。

- [ ] **Step 2: 5 题探针（先确认管线通）**

```bash
/opt/homebrew/bin/node -e '
const fs=require("fs");
const j=JSON.parse(fs.readFileSync("/Users/hjx/workspace/dataset/locomo/data/locomo10.json","utf8"));
const kept=j.map((s,i)=>({...s,qa:s.qa.slice(0,1)})).filter((s,i)=>i<5);
fs.writeFileSync("/private/tmp/lt-occam-j-ev/locomo-smoke.json",JSON.stringify(kept));
console.log("smoke questions:",kept.reduce((n,s)=>n+s.qa.length,0));'
cd /private/tmp/lt-occam-j-wt
LINGTAI_EVAL_EXTRA_TOML="$(cat /private/tmp/lt-occam-j-ev/extra-mother.toml)" \
  /private/tmp/lt-occam-j-target/release/lingtai eval --sow pipeline \
  --dataset-file /private/tmp/lt-occam-j-ev/locomo-smoke.json --dataset-format locomo \
  --k 5,20 --json --qa-judge --qa-context-date --warmup-secs 900 \
  --data-dir /private/tmp/lt-occam-j-ev/smoke \
  > /private/tmp/lt-occam-j-ev/smoke.json 2> /private/tmp/lt-occam-j-ev/smoke.stderr
/usr/bin/sqlite3 /private/tmp/lt-occam-j-ev/smoke/lingtai.db \
  "SELECT count(*), sum(occurred_at IS NOT NULL AND occurred_at != created_at), min(occurred_at), max(created_at) FROM memories"
```

Expected：`smoke.stderr` 有 encode 收敛等待与 `qa-judge: N/5 done` 进度行；`smoke.json` 是合法 JSON；sqlite 输出四个数——记忆行数 > 0、**第二个数 > 0**（encode 产物带会话事件时间）、`min(occurred_at)` 落在语料的会话日期（2023 年前后）、`max(created_at)` 是今天。第二个数为 0 说明发生时间没写进去——回 Task 3 查接线，不要往下跑。

- [ ] **Step 3: 行为门 A——上下文带日期（temporal 分项增量）**

1. 母库（一次）：

   ```bash
   BIN=/private/tmp/lt-occam-j-target/release/lingtai; EV=/private/tmp/lt-occam-j-ev
   DATA=/Users/hjx/workspace/dataset/locomo/data/locomo10.json
   cd /private/tmp/lt-occam-j-wt
   if [ -e $EV/mother ]; then echo "残留 $EV/mother——上一轮中断留下的母库，确认可弃后请用户删再重跑"; exit 1; fi
   LINGTAI_EVAL_EXTRA_TOML="$(cat $EV/extra-mother.toml)" \
     $BIN eval --sow pipeline --dataset-file $DATA --dataset-format locomo --k 5,20 --json \
     --warmup-secs 7200 --data-dir $EV/mother > $EV/mother.json 2> $EV/mother.stderr
   /usr/bin/sqlite3 $EV/mother/lingtai.db "SELECT count(*), sum(occurred_at IS NOT NULL AND occurred_at != created_at), min(occurred_at), max(created_at) FROM memories"
   ```

   Expected：`mother.stderr` 出现 encode 收敛后进入打分（`pipeline` 臂的 `--warmup-secs` 等的是 `dream.encode` 累计扫描数追平播种段数）；sqlite 回四个数——记忆行数、其中带发生时间的行数（应占多数）、最早发生时间（落在语料的会话日期，2022–2023 年）、最晚创建时间（今天）。第二个数为 0 说明发生时间没写进去——回 Task 3 查接线，不要往下跑。母库建好后各门都从它拷副本、不重建；代码改过（比如回 Task 3 修了接线）要重建时，先请用户删掉 `$EV/mother`（本机 `rm -rf` 被权限拒，清理交用户）。
2. 三对采样（串行；每臂独立 `cp -R` 副本——检索命中会回写 `last_accessed_at`，共享路径会互相污染 recency 底账）：

   ```bash
   for i in 1 2 3; do
     for arm in on off; do
       d=$EV/a/$arm-$i
       if [ -e "$d" ]; then echo "残留 $d——先请用户删再重跑，不要叠拷贝"; exit 1; fi
       cp -R $EV/mother $d
       FLAG=""; [ "$arm" = on ] && FLAG="--qa-context-date"
       LINGTAI_EVAL_EXTRA_TOML="$(cat $EV/extra-arms.toml)" \
         $BIN eval --sow pipeline --dataset-file $DATA --dataset-format locomo --k 5,20 --json \
         --qa-judge --qa-per-query $FLAG --data-dir $d > $d.json 2> $d.stderr
     done
   done
   ```

   `--qa-per-query` 让每份报告带 `qa_judge.per_query`（逐题 judge 分 `{idx, subset, score}`）——第 4 项的逐题配对表要用。副本循环带存在性守卫：`cp -R 源 目标` 在目标已存在时会把源拷进 `目标/mother`，中断重跑就会踩到；残留只能请用户删，不要在它上面叠拷贝。Step 4 的三处副本循环同款守卫。
3. 汇总脚本 `$EV/evsum.mjs`（后面各门共用）与读数脚本 `$EV/astat.mjs`：

   ```bash
   cat > $EV/evsum.mjs <<'EOF'
   // 用法：node evsum.mjs <label>=<report.json> ...——逐份报告取检索与 QA 读数
   import fs from "node:fs";
   for (const arg of process.argv.slice(2)) {
     const eq = arg.indexOf("=");
     const r = JSON.parse(fs.readFileSync(arg.slice(eq + 1), "utf8"));
     const all = r.subsets?.all ?? {};
     const rk = Object.fromEntries(
       (all.recall_by_k ?? []).map((x) => [`r${x.k}`, Number(x.recall.toFixed(4))])
     );
     const q = r.qa_judge ?? {};
     const cat2 = q.by_subset?.cat2;
     console.log(
       JSON.stringify({
         label: arg.slice(0, eq),
         n: all.n,
         ...rk,
         mrr: Number((all.mrr ?? 0).toFixed(4)),
         qa: q.score,
         qa_n: q.n,
         cat2: cat2?.score,
         cat2_n: cat2?.n,
         segments: r.pipeline?.segments,
       })
     );
   }
   EOF
   cat > $EV/astat.mjs <<'EOF'
   // 用法：node astat.mjs <dir> [locomo10.json]——读 <dir>/on-N.json 与 off-N.json（N 任意多），
   // 出行为门 A 的读数：cat2 / QA 总分的臂内均值与极差、均值差（pp）、同向对占比 S
   // （通过线第二条）、汇报项（每次 on 都高于 off 均值、两两比较整数）；带数据集路径时
   // 另出逐题配对表（两臂翻转的 cat2 题）。
   import fs from "node:fs";
   const [dir, datasetPath] = process.argv.slice(2);
   const names = fs.readdirSync(dir);
   const load = (arm) => names
     .filter((n) => new RegExp(`^${arm}-\\d+\\.json$`).test(n))
     .sort((a, b) => parseInt(a.match(/\d+/)[0]) - parseInt(b.match(/\d+/)[0]))
     .map((n) => {
       const r = JSON.parse(fs.readFileSync(`${dir}/${n}`, "utf8"));
       const q = r.qa_judge;
       return { file: n, cat2: q.by_subset.cat2.score, cat2_n: q.by_subset.cat2.n, qa: q.score,
         per_query: q.per_query, queries: r.queries };
     });
   const on = load("on"), off = load("off");
   const mean = (a) => a.reduce((x, y) => x + y, 0) / a.length;
   const range = (a) => Math.max(...a) - Math.min(...a);
   const r4 = (x) => +x.toFixed(4);
   for (const k of ["cat2", "qa"]) {
     const o = on.map((x) => x[k]), f = off.map((x) => x[k]);
     console.log(JSON.stringify({
       metric: k, on_n: o.length, off_n: f.length,
       on_mean: r4(mean(o)), on_range: r4(range(o)),
       off_mean: r4(mean(f)), off_range: r4(range(f)),
       delta_pp: +((mean(o) - mean(f)) * 100).toFixed(2),
     }));
   }
   // S =（on > off 的两两对数 + 平局 × 0.5）/（on 次数 × off 次数）；通过线：S > 1/2
   let above = 0, ties = 0, total = 0;
   for (const o of on) for (const f of off) {
     total++;
     if (o.cat2 > f.cat2) above++; else if (o.cat2 === f.cat2) ties++;
   }
   console.log(JSON.stringify({
     S: r4((above + 0.5 * ties) / total),
     pairwise_same_direction: above, pairwise_ties: ties, pairwise_total: total,
     every_on_above_off_mean: on.every((o) => o.cat2 > mean(off.map((x) => x.cat2))),   // 仅汇报
     cat2_n: on[0]?.cat2_n,
   }));
   // 逐题配对表（供人看读数，不作通过线）：cat2 题在各臂三次的命中次数配对
   if (!datasetPath) process.exit(0);
   if (![...on, ...off].every((r) => Array.isArray(r.per_query))) {
     console.error("报告缺 qa_judge.per_query——每份都要带 --qa-per-query；逐题配对表跳过");
     process.exit(0);
   }
   const agg = (arm) => {
     const m = new Map();
     for (const r of arm) for (const e of r.per_query) {
       if (e.subset !== "cat2") continue;
       const x = m.get(e.idx) ?? { sum: 0, n: 0 };
       x.sum += e.score; x.n += 1; m.set(e.idx, x);
     }
     return m;
   };
   // 题干：按转换器的跳过规则把数据集题目顺序对到 idx（空题、无 evidence、evidence 悬空）
   const text = [];
   for (const s of JSON.parse(fs.readFileSync(datasetPath, "utf8"))) {
     const dia = new Set(Object.entries(s.conversation)
       .filter(([k, v]) => k.startsWith("session_") && Array.isArray(v))
       .flatMap(([, v]) => v.map((t) => t.dia_id).filter(Boolean)));
     for (const q of s.qa) {
       const ev = Array.isArray(q.evidence) ? q.evidence : [];
       if (!q.question.trim() || ev.length === 0 || ev.some((d) => !dia.has(d))) continue;
       text.push(q.question);
     }
   }
   const aligned = text.length === on[0]?.queries;
   const a = agg(on), b = agg(off), up = [], down = [];
   for (const idx of [...a.keys()].sort((x, y) => x - y)) {
     const x = a.get(idx), y = b.get(idx);
     if (!y) continue;
     if (x.sum / x.n > y.sum / y.n) up.push(idx); else if (x.sum / x.n < y.sum / y.n) down.push(idx);
   }
   console.log(JSON.stringify({ paired_cat2_questions: [...a.keys()].filter((i) => b.has(i)).length,
     flipped_up: up.length, flipped_down: down.length, question_text_aligned: aligned }));
   for (const [tag, list] of [["on>off", up], ["on<off", down]])
     for (const idx of list) {
       const x = a.get(idx), y = b.get(idx);
       console.log(["PAIR", tag, idx, `on ${x.sum}/${x.n}`, `off ${y.sum}/${y.n}`, aligned ? text[idx] : ""].join("\t"));
     }
   EOF
   /opt/homebrew/bin/node $EV/evsum.mjs on-1=$EV/a/on-1.json on-2=$EV/a/on-2.json on-3=$EV/a/on-3.json off-1=$EV/a/off-1.json off-2=$EV/a/off-2.json off-3=$EV/a/off-3.json
   /opt/homebrew/bin/node $EV/astat.mjs $EV/a $DATA
   ```

   `evsum.mjs` 先出六份的逐份读数（检索面 r5 / r20 / MRR 应两臂一致——同一母库、同一配置，检索是确定性的；QA 面逐份列）；`astat.mjs` 出判据用的统计，末尾是逐题配对表。
4. 通过线（spec §五 A；第二条是「3 次同向」的操作化，按控制者第 3 轮改订的定稿文字）——三个条件同时成立：
    - `cat2` 的 `delta_pp` ≥ +2.00（temporal 分项均值增量 ≥ +2 点）；
    - 同向对占比 `S` > 1/2（「3 次同向」的操作化）：S =（on > off 的两两对数 + 平局 × 0.5）/（on 次数 × off 次数），`astat.mjs` 直接输出。不用「每一次 on 都高于 off 均值」当通过线——那是对样本数取合取的判据，追加采样反而更难过；S 的期望在效应为真时约 0.80、无效应时 0.50，与样本数无关。
    - `qa` 的 `delta_pp` ≥ −1.00（QA 总分均值不低于基线 −1 点）。

    读数表同时记 `pairwise_same_direction` / `pairwise_total` 两个整数（3×3 时即「九次两两比较全同向」的分子分母——9/9 是比第二条更强的旁证，不作通过线）、平局数 `pairwise_ties`，以及汇报项 `every_on_above_off_mean`（每次 on 都高于 off 均值；只报不判）。

    **边界结果的预先约定**（统计功效：chat 调用温度 0.2，cat2 每次采样 n 约 320，单次得分标准误约 2.6 个百分点，3 对采样下均值差的标准误约 2.1 个百分点——即使真实效应是 +3.1，观测均值 ≥ +2.0 的概率也只有七成左右）：`cat2` 的 `delta_pp` 落在 [+1.00, +2.00)，或 `S` ≤ 1/2——**不判不通过**，停下向用户申请追加 3 对采样（累计 6 对，文件名 `on-4..6` / `off-4..6`，`astat.mjs` 自动读全），追加后用全部样本按上面两条线重判（均值与 S 都不随样本数变严）；两轮读数都写进读数表。`delta_pp` < +1.00，或 QA 总分跌破基线 −1 点 → 报不通过，停下做错例分析（看 spec §七的欠账候选：「被告知时间 ≠ 事件时间」是否是主错因）。用户不批准追加时，边界结果按「未达通过线」如实汇报。

    备选（**待用户确认**，未确认不开跑）：若单次采样成本允许，第一轮直接跑 6×6（`for i in 1 2 3 4 5 6`），不走出界后追加——无效应时误放行约减半、效应为真时通过概率约 0.75（正态近似、未实算）。

    逐题配对表（供人看读数，不作通过线）：`astat.mjs` 带数据集路径时，把 cat2 题在 on / off 各臂按题聚合的正确率（每题各臂三次的命中次数）配对，列出两臂翻转的题——汇总行给 `flipped_up`（on 高于 off 的题数）与 `flipped_down`（on 低于 off 的题数），其后逐题一行 `PAIR <方向> <题号> on k/n off k/n <题干>`；题号 = 报告里 `per_query.idx`（eval 装载后的 queries 下标）。错例分析从 `flipped_down` 的题看起。脚本带自检 `question_text_aligned`：按转换器的跳过规则数出的题数须等于报告的 `queries`（本数据集应是 1973 = 原始 1986 − 4 条无 evidence − 9 条 evidence 悬空），对不上就只列题号。

5. 带日期命中的占比（同时报；近似口径——探针走与 A 臂相同的检索配置，取每题前 5 个命中近似 QA 上下文窗口，不是逐条复刻）。脚本 `$EV/cov.mjs`，输入是 Step 4.2 的 `probe-on.jsonl`（`query_rewrite` 关，与 A 臂同配置）：

   ```bash
   cat > $EV/cov.mjs <<'EOF'
   // 用法：node cov.mjs <probe.jsonl> <lingtai.db>——top-5 命中行里
   // 「发生时间 ≠ 创建时间」的占比（输出：<top-5 命中行总数> <其中带发生时间的行数>）
   import fs from "node:fs"; import { execFileSync } from "node:child_process";
   const rows = fs.readFileSync(process.argv[2], "utf8").trim().split("\n").filter(Boolean).map(JSON.parse).filter((r) => r.ids);
   const ids = [...new Set(rows.flatMap((r) => r.ids.slice(0, 5)))]
     .map((id) => id.replace(/[^0-9A-Za-z]/g, "")).filter((id) => id.length > 0);
   if (ids.length === 0) { console.error("no hits in probe"); process.exit(2); }
   const inList = ids.map((id) => `'${id}'`).join(",");
   console.log(execFileSync("sqlite3", [process.argv[3],
     `SELECT count(*), sum(occurred_at IS NOT NULL AND occurred_at != created_at) FROM memories WHERE id IN (${inList})`]).toString().trim());
   EOF
   ```

   在 Step 4.2 跑完后执行 `/opt/homebrew/bin/node $EV/cov.mjs $EV/b/probe-on.jsonl $EV/b/probe-on/lingtai.db`。历史读数里的「带日期命中 98% 以上」是指针回溯口径；列口径下只有 profile 产物与未经 encode 的行没有发生时间——如实报数，不设门槛。

- [ ] **Step 4: 行为门 B——换轴后的检索可见性**

三段：B-1 时间过滤不在场的查询两臂逐条相同（`query_rewrite` 关）；B-2 非时间问题集的 r@5 / r@20 / MRR 原始读数与离散度（只报不判）；B-3 TIME 窗问题集拆「绝对窗 / 相对窗」——绝对窗按两条健全性线加一组读数判读、不设数值通过线，相对窗只报读数。改写器是 LLM 调用（温度 0.2），所以凡是开了 `query_rewrite` 的比对都不要求逐条相同。

1. 两个探针副本（`probe-off` = 把发生时间置空，即换轴前语义）：

   ```bash
   BIN=/private/tmp/lt-occam-j-target/release/lingtai; EV=/private/tmp/lt-occam-j-ev
   DATA=/Users/hjx/workspace/dataset/locomo/data/locomo10.json
   for arm in on off; do
     d=$EV/b/probe-$arm
     if [ -e "$d" ]; then echo "残留 $d——先请用户删再重跑，不要叠拷贝"; exit 1; fi
     cp -R $EV/mother $d
   done
   /usr/bin/sqlite3 $EV/b/probe-off/lingtai.db "UPDATE memories SET occurred_at = NULL"
   /usr/bin/sqlite3 $EV/b/probe-off/lingtai.db \
     "SELECT count(*), sum(occurred_at IS NULL) FROM memories"      # 两个数相等 = 全部置空
   ```

2. **B-1（逐条比对，`query_rewrite` 关）**——探针配置 = `[server]` + `[storage]` + `extra-arms.toml` 全文（独立 `lingtai serve` 不读内联 TOML 环境变量，`LINGTAI_EVAL_EXTRA_TOML` 只有 eval 读，所以配置由循环逐臂拼出）；探针脚本 `$EV/probe.mjs` 按序号落每题的命中 id 序：

   ```bash
   cat > $EV/probe.mjs <<'EOF'
   // 用法：node probe.mjs <base_url> <out.jsonl> <locomo10.json>
   // 逐问题 GET /api/search?explain=1&limit=20，按序号落 {i, q, ids, rt}
   // （rt = 查询改写产出的 TIME 窗；无改写器 / 无时间意图 → null。按序号不按题面
   // ——语料里有重复的问题文本）
   import fs from "node:fs";
   const [base, out, dataset] = process.argv.slice(2);
   const j = JSON.parse(fs.readFileSync(dataset, "utf8"));
   const qs = (Array.isArray(j) ? j : j.samples).flatMap((s) => s.qa.map((q) => q.question));
   const ws = fs.createWriteStream(out);
   let i = 0;
   for (const q of qs) {
     const res = await fetch(`${base}/api/search?explain=1&limit=20&q=${encodeURIComponent(q)}`);
     if (!res.ok) { ws.write(JSON.stringify({ i, q, status: res.status }) + "\n"); i++; continue; }
     const v = await res.json();
     ws.write(JSON.stringify({ i, q, ids: (v.hits ?? []).map((h) => h.id), rt: v.rewritten_time ?? null }) + "\n");
     i++;
   }
   ws.end();
   EOF
   for arm in on off; do
     { printf '[server]\nbind = "127.0.0.1:18410"\n\n[storage]\ndata_dir = "%s/b/probe-%s"\n\n' "$EV" "$arm"
       cat $EV/extra-arms.toml; } > $EV/b/serve-probe-$arm.toml
     $BIN serve --config $EV/b/serve-probe-$arm.toml > $EV/b/serve-$arm.log 2>&1 &
     SRV=$!
     for n in $(seq 150); do curl -s -o /dev/null -m 1 http://127.0.0.1:18410/ && break; /bin/sleep 0.2; done
     /opt/homebrew/bin/node $EV/probe.mjs http://127.0.0.1:18410 $EV/b/probe-$arm.jsonl $DATA
     kill $SRV; wait $SRV 2>/dev/null
   done
   wc -l $EV/b/probe-on.jsonl $EV/b/probe-off.jsonl      # 各 1986 行
   ```

   比对脚本 `$EV/bcmp.mjs`（按序号）：

   ```bash
   cat > $EV/bcmp.mjs <<'EOF'
   // 用法：node bcmp.mjs <on.jsonl> <off.jsonl>
   // 按序号逐条比对两臂命中 id 序列。查询改写关闭 = 无 since/until = 无时间谓词，
   // 两臂必须逐条相同；rt 非空说明改写器意外在场，同样算失败。
   import fs from "node:fs";
   const load = (p) => fs.readFileSync(p, "utf8").trim().split("\n").filter(Boolean).map(JSON.parse);
   const [on, off] = [load(process.argv[2]), load(process.argv[3])];
   if (on.length !== off.length) throw new Error(`两臂题数不等：${on.length} vs ${off.length}`);
   let same = 0; const diff = [], errored = [], withRt = [];
   for (let i = 0; i < on.length; i++) {
     const a = on[i], b = off[i];
     if (!a.ids || !b?.ids) { errored.push(i); continue; }
     if (a.rt || b.rt) withRt.push(i);
     if (JSON.stringify(a.ids) === JSON.stringify(b.ids)) same++; else diff.push(i);
   }
   console.log(JSON.stringify({
     total: on.length, identical: same, differing: diff.length,
     errored: errored.length, with_time_window: withRt.length, differing_first10: diff.slice(0, 10),
   }));
   EOF
   /opt/homebrew/bin/node $EV/bcmp.mjs $EV/b/probe-on.jsonl $EV/b/probe-off.jsonl
   ```

   通过线（B-1）：`identical === total`、`errored === 0`、`with_time_window === 0`。有 `differing` 就先查那几题（`differing_first10` 给序号）——时间过滤不在场时两臂唯一的差别是 `occurred_at` 列的值，不该影响任何排序或过滤；出现差异即换轴引入了非预期副作用，停下修。
3. **采集 TIME 窗问题集（`query_rewrite` 开的探针只跑这一遍，在 `probe-on` 上）**——`extra-probe.toml` = `extra-arms.toml` + `[search] query_rewrite = true`（查询改写的双门：`[search] query_rewrite = true` + `[llm.chat]`）；Step 5 的 eval 也经 `LINGTAI_EVAL_EXTRA_TOML` 吃它：

   ```bash
   { cat $EV/extra-arms.toml; printf '\n[search]\nquery_rewrite = true\n'; } > $EV/extra-probe.toml
   { printf '[server]\nbind = "127.0.0.1:18410"\n\n[storage]\ndata_dir = "%s/b/probe-on"\n\n' "$EV"
     cat $EV/extra-probe.toml; } > $EV/b/serve-probe-rt.toml
   $BIN serve --config $EV/b/serve-probe-rt.toml > $EV/b/serve-rt.log 2>&1 &
   SRV=$!
   for n in $(seq 150); do curl -s -o /dev/null -m 1 http://127.0.0.1:18410/ && break; /bin/sleep 0.2; done
   /opt/homebrew/bin/node $EV/probe.mjs http://127.0.0.1:18410 $EV/b/probe-rt.jsonl $DATA
   kill $SRV; wait $SRV 2>/dev/null
   ```

   切数据集脚本 `$EV/mktime.mjs`——按 `rt` 把问题分成三组：没出窗的（`none`）、出窗且题面含显式日期词的（`abs`）、出窗且不含的（`rel`），各产出一个只含该组问题的数据集（样本结构不变——pipeline 重播走段 upsert，同键段是空操作）和一份人工复核表：

   ```bash
   cat > $EV/mktime.mjs <<'EOF'
   // 用法：node mktime.mjs <locomo10.json> <probe-rt.jsonl> <outPrefix>
   // 改写出 TIME 窗（rt 非空）的问题按题面粗分：含显式日期词 → abs，否则 → rel；
   // 没出窗的 → none。产出 <outPrefix>-{none,abs,rel}.json 与 <outPrefix>-questions.tsv
   import fs from "node:fs";
   const [src, probePath, prefix] = process.argv.slice(2);
   const probe = fs.readFileSync(probePath, "utf8").trim().split("\n").filter(Boolean)
     .map(JSON.parse).filter((r) => r.rt);
   const ABS = /\b(jan(uary)?|feb(ruary)?|mar(ch)?|apr(il)?|may|jun(e)?|jul(y)?|aug(ust)?|sep(t(ember)?)?|oct(ober)?|nov(ember)?|dec(ember)?)\b|\b20\d{2}\b|\b\d{1,2}(st|nd|rd|th)\b/i;
   const cls = new Map(probe.map((r) => [r.q, ABS.test(r.q) ? "abs" : "rel"]));
   const clsOf = (q) => cls.get(q) ?? "none";
   const j = JSON.parse(fs.readFileSync(src, "utf8"));
   const wrapped = !Array.isArray(j);
   for (const c of ["none", "abs", "rel"]) {
     const kept = (wrapped ? j.samples : j)
       .map((s) => ({ ...s, qa: s.qa.filter((q) => clsOf(q.question) === c) }))
       .filter((s) => s.qa.length > 0);
     fs.writeFileSync(`${prefix}-${c}.json`, JSON.stringify(wrapped ? { samples: kept } : kept));
     console.log(c, "samples:", kept.length, "questions:", kept.reduce((n, s) => n + s.qa.length, 0));
   }
   const rows = probe.map((r) => [cls.get(r.q), JSON.stringify(r.rt), r.q].join("\t"));
   fs.writeFileSync(`${prefix}-questions.tsv`, "class\trt\tquestion\n" + rows.join("\n") + "\n");
   EOF
   /opt/homebrew/bin/node $EV/mktime.mjs $DATA $EV/b/probe-rt.jsonl $EV/b/qset
   ```

   Expected：`none + abs + rel = 1986`；粗数参照——题面含相对时间词的约 87 题、含绝对日期词的约 267 题，实际出窗数以本次探针为准。**开跑下两段之前人工过一遍 `$EV/b/qset-questions.tsv`**：相对窗清单（`rel` 行）里混进来的绝对日期题（或反之）手工在两个 json 之间挪动，挪完再跑；挪动条数记进读数。
4. **B-2（非时间问题集，只报读数）**——真正关掉换轴的副本各跑三次检索评测（不带 `--qa-judge`；`query_rewrite` 关）：

   ```bash
   for i in 1 2 3; do
     for arm in on off; do
       d=$EV/b/n-$arm-$i
       if [ -e "$d" ]; then echo "残留 $d——先请用户删再重跑，不要叠拷贝"; exit 1; fi
       cp -R $EV/mother $d
       if [ "$arm" = off ]; then /usr/bin/sqlite3 $d/lingtai.db "UPDATE memories SET occurred_at = NULL"; fi
       LINGTAI_EVAL_EXTRA_TOML="$(cat $EV/extra-arms.toml)" \
         $BIN eval --sow pipeline --dataset-file $EV/b/qset-none.json --dataset-format locomo \
         --k 5,20 --json --data-dir $d > $d.json 2> $d.stderr
     done
   done
   cat > $EV/disp.mjs <<'EOF'
   // 用法：node disp.mjs <label>=<report.json> ...——label 形如 <组>-<臂>-<N>（n-on-1、
   // t-abs-ref-2）：按「组 + 臂」归并，逐指标给出各臂的 min / max / 极差 / 均值，
   // 以及 on 减 off 的均值差（pp）与均值之比（on / off、on / ref——带上时间窗后保留了多少）
   import fs from "node:fs";
   const groups = {};
   for (const arg of process.argv.slice(2)) {
     const eq = arg.indexOf("=");
     const r = JSON.parse(fs.readFileSync(arg.slice(eq + 1), "utf8"));
     const all = r.subsets?.all ?? {};
     const m = { mrr: Number((all.mrr ?? 0).toFixed(4)) };
     for (const x of all.recall_by_k ?? []) m[`r${x.k}`] = Number(x.recall.toFixed(4));
     const label = arg.slice(0, eq).replace(/-\d+$/, "");
     const cut = label.lastIndexOf("-");
     ((groups[label.slice(0, cut)] ??= {})[label.slice(cut + 1)] ??= []).push(m);
   }
   const stat = (v) => ({ min: Math.min(...v), max: Math.max(...v),
     range: +(Math.max(...v) - Math.min(...v)).toFixed(4),
     mean: +(v.reduce((a, b) => a + b, 0) / v.length).toFixed(4) });
   const ratio = (x, y) => (y > 0 ? +(x / y).toFixed(4) : null);
   for (const [group, arms] of Object.entries(groups)) {
     for (const k of ["r5", "r20", "mrr"]) {
       const row = { group, metric: k };
       for (const [a, v] of Object.entries(arms)) row[a] = stat(v.map((x) => x[k]));
       if (arms.on && arms.off) row.on_minus_off_pp = +((row.on.mean - row.off.mean) * 100).toFixed(2);
       console.log(JSON.stringify(row));
     }
     for (const k of ["r5", "r20"]) {
       const meanOf = (a) => stat(arms[a].map((x) => x[k])).mean;
       const row = { group, ratio_of_mean: k };
       if (arms.on && arms.off) row.on_over_off = ratio(meanOf("on"), meanOf("off"));
       if (arms.on && arms.ref) row.on_over_ref = ratio(meanOf("on"), meanOf("ref"));
       if (Object.keys(row).length > 2) console.log(JSON.stringify(row));
     }
   }
   EOF
   /opt/homebrew/bin/node $EV/evsum.mjs n-on-1=$EV/b/n-on-1.json n-on-2=$EV/b/n-on-2.json n-on-3=$EV/b/n-on-3.json n-off-1=$EV/b/n-off-1.json n-off-2=$EV/b/n-off-2.json n-off-3=$EV/b/n-off-3.json
   /opt/homebrew/bin/node $EV/disp.mjs n-on-1=$EV/b/n-on-1.json n-on-2=$EV/b/n-on-2.json n-on-3=$EV/b/n-on-3.json n-off-1=$EV/b/n-off-1.json n-off-2=$EV/b/n-off-2.json n-off-3=$EV/b/n-off-3.json
   ```

   读数判读（**只报原始读数，不设数值通过线，由用户判**）：同一问题集、无时间过滤，换轴前后检索理应同判——`disp.mjs` 给出每臂三次的极差（这组读数的重跑离散度，现量、不借用别的批次的数字）与均值、on 减 off 的均值差 `on_minus_off_pp`。均值差落在任一臂的极差之内 = 分不出换轴的影响；on 臂明显低于 off 臂（差值超过两臂极差之和）才是问题，停下查。检索是确定性的话两臂六份的 r5 / r20 / MRR 会逐位相同（这些用例不带时间过滤）——逐位相同也是合法读数，如实记。

5. **B-3（TIME 窗问题集；只对绝对窗做判读，不设数值通过线）**——两套子集、三臂各三次：on 臂与 off 臂 `query_rewrite` 开；参照臂（`ref`）是同一 on 副本、`query_rewrite` 关，即同一问题集不带时间过滤：

   ```bash
   for set in abs rel; do
     for i in 1 2 3; do
       for arm in on off ref; do
         d=$EV/b/t-$set-$arm-$i
         if [ -e "$d" ]; then echo "残留 $d——先请用户删再重跑，不要叠拷贝"; exit 1; fi
         cp -R $EV/mother $d
         TOML=$EV/extra-probe.toml
         if [ "$arm" = off ]; then /usr/bin/sqlite3 $d/lingtai.db "UPDATE memories SET occurred_at = NULL"; fi
         if [ "$arm" = ref ]; then TOML=$EV/extra-arms.toml; fi
         LINGTAI_EVAL_EXTRA_TOML="$(cat $TOML)" \
           $BIN eval --sow pipeline --dataset-file $EV/b/qset-$set.json --dataset-format locomo \
           --k 5,20 --json --data-dir $d > $d.json 2> $d.stderr
       done
     done
   done
   for set in abs rel; do
     /opt/homebrew/bin/node $EV/evsum.mjs $(for i in 1 2 3; do for arm in on off ref; do printf 't-%s-%s-%s=%s ' "$set" "$arm" "$i" "$EV/b/t-$set-$arm-$i.json"; done; done)
     /opt/homebrew/bin/node $EV/disp.mjs $(for i in 1 2 3; do for arm in on off ref; do printf 't-%s-%s-%s=%s ' "$set" "$arm" "$i" "$EV/b/t-$set-$arm-$i.json"; done; done)
   done
   ```

   - 绝对窗（`qset-abs.json`，题面带显式日期，如「2023 年 3 月的那周做了什么」）：窗与发生时间同轴，换轴后 on 臂带窗仍要能召回。**判读 = 两条健全性线 + 一组读数，由人看读数定，不设数值通过线**：
     - 健全性线一：off 臂 r5 / r20 ≈ 0——发生时间置空后谓词落到 `created_at`（母库的播种日 = 今天），绝对窗在 2022–2023，旧轴对绝对窗是盲的；读数必须印证这一点。明显高于 0 时先查置空是否生效（副本循环里那条 `UPDATE` 有没有报错），再查是不是相当比例的题这一轮没出窗。
     - 健全性线二：on 臂 r5 与 r20 都 > 0，参照臂的也 > 0——否则是接线或数据有问题（窗没下推、副本不对、问题集为空），停下查。两条健全性线任一不成立即停，不看后面的读数。
     - 读数：`disp.mjs` 的 `on_over_ref`（r5、r20 各一个）= on 臂均值 / 参照臂均值，即「带上时间窗后保留了多少召回」。不设固定比例通过线——窗口本来就会正当滤掉窗外候选，比例高低本身不是对错，由人结合 `on_over_off`（off 臂均值接近 0 时为 `null`）与三臂极差判。参照臂不带改写、检索确定性，三次读数应逐位相同。
   - 相对窗（`qset-rel.json`，题面是「最近 / 上个月」这类）：**只报读数、不作判读线**。预期 on 臂接近 0、off 臂与参照臂同一量级，成因是结构性的：语料的会话日期在 2022–2023，母库的 `created_at` 是播种日（今天）；改写器按服务端 now 把相对时间换算成以今天为锚的窗，换轴后 on 臂按发生时间过滤、相对窗筛空，off 臂按 `created_at` 恰好命中播种日。这不是本批缺陷（换轴前这些窗同样与事件时间无关，只是不筛空）。**不给评测的改写器注入语料对齐的 now**（prompt 邻接面，不进本批）；是否另立欠账由用户在读完数后定——`on_over_ref` 给这个结构性落差一个数。改写是 LLM 调用，on / off 两臂各自出窗、温度 0.2 下窗可能略有出入——三次采样的极差一并报。

- [ ] **Step 5: 行为门 C——工具描述驱动的 Agent 行为（无头 `claude -p`）**

隔离旗标沿仓内既有手法（**不要用 `--safe-mode`**——会连 `--mcp-config` 指定的服务器一并关掉；没有 `--max-turns`，用 `--max-budget-usd` 封顶）。C1 与 C2 用**两套独立的库与端口**——C1 的 5 次采样往库里写了正文自带「2024 年 3 月 12 日」的行，C2 若共库，回答里的日期可以来自正文而不是 `occurred_at` 键，通过线就分不出两种通过方式。

```bash
B=/private/tmp/lt-occam-j-target/release/lingtai; EV=/private/tmp/lt-occam-j-ev
mkdir -p $EV/c/data $EV/c/data2
cat > $EV/c/config-c1.toml <<EOF
[server]
bind = "127.0.0.1:18420"

[storage]
data_dir = "$EV/c/data"
EOF
cat > $EV/c/config-c2.toml <<EOF
[server]
bind = "127.0.0.1:18430"

[storage]
data_dir = "$EV/c/data2"
EOF
cat > $EV/c/mcp-c1.json <<EOF
{"mcpServers":{"lingtai":{"command":"$B","args":["local"],"env":{"LINGTAI_URL":"http://127.0.0.1:18420"}}}}
EOF
cat > $EV/c/mcp-c2.json <<EOF
{"mcpServers":{"lingtai":{"command":"$B","args":["local"],"env":{"LINGTAI_URL":"http://127.0.0.1:18430"}}}}
EOF
$B serve --config $EV/c/config-c1.toml > $EV/c/serve-c1.log 2>&1 &
SRV1=$!
$B serve --config $EV/c/config-c2.toml > $EV/c/serve-c2.log 2>&1 &
SRV2=$!
for n in $(seq 150); do curl -s -o /dev/null -m 1 http://127.0.0.1:18420/ && curl -s -o /dev/null -m 1 http://127.0.0.1:18430/ && break; /bin/sleep 0.2; done
curl -s http://127.0.0.1:18420/api/memories?limit=1      # 200 + []：无鉴权、无 LLM 的临时 serve
curl -s http://127.0.0.1:18430/api/memories?limit=1
```

采样脚本（`sample.sh <场景名> <提示词> <起始序号> <次数> <mcp 配置>`）与解析脚本：

```bash
cat > $EV/c/sample.sh <<'EOF'
#!/usr/bin/env bash
# 用法：bash sample.sh <场景名> <提示词> <起始序号> <次数> <mcp.json>
SCENE="$1"; PROMPT="$2"; START="$3"; N="$4"; CFG="$5"
EV=/private/tmp/lt-occam-j-ev
for i in $(seq "$START" $((START + N - 1))); do
  claude -p "$PROMPT" --setting-sources "" --disable-slash-commands \
    --strict-mcp-config --mcp-config "$CFG" \
    --tools "" --allowedTools mcp__lingtai \
    --output-format stream-json --verbose --no-session-persistence --max-budget-usd 0.5 \
    > "$EV/c/$SCENE-$i.jsonl" 2> "$EV/c/$SCENE-$i.err"
done
EOF
cat > $EV/c/evsum.mjs <<'EOF'
// 用法：node evsum.mjs <jsonl>...
// 每份采样：核对 init 事件（只挂被测服务器 / tools 只有它的工具 / skills、
// slash_commands、permission_denials 为空），列出工具调用名与 occurred_at 入参，
// 打印最终回答与 model / total_cost_usd
import fs from "node:fs";
for (const p of process.argv.slice(2)) {
  const events = fs.readFileSync(p, "utf8").trim().split("\n").filter(Boolean).map((l) => JSON.parse(l));
  const init = events.find((e) => e.type === "system" && e.subtype === "init") ?? {};
  const calls = [];
  for (const e of events) {
    if (e.type !== "assistant") continue;
    for (const c of e.message?.content ?? []) {
      if (c.type === "tool_use") calls.push({ name: c.name, occurred_at: c.input?.occurred_at, since: c.input?.since, until: c.input?.until });
    }
  }
  const result = events.find((e) => e.type === "result") ?? {};
  console.log(p.split("/").pop());
  console.log("  init:", JSON.stringify({ mcp_servers: init.mcp_servers, tools: init.tools, skills: init.skills, slash_commands: init.slash_commands, permission_denials: init.permission_denials }));
  console.log("  calls:", JSON.stringify(calls));
  console.log("  answer:", JSON.stringify((result.result ?? "").slice(0, 300)));
  console.log("  model:", result.model, "cost_usd:", result.total_cost_usd, "is_error:", result.is_error);
}
EOF
```

场景与通过线：

```bash
bash $EV/c/sample.sh c1 "2024 年 3 月 12 日上午 9 点（北京时间）我们上线了网关限流，突发上限是常规的两倍。帮我记下来。" 1 5 $EV/c/mcp-c1.json
/opt/homebrew/bin/node $EV/c/evsum.mjs $EV/c/c1-{1,2,3,4,5}.jsonl
curl -s "http://127.0.0.1:18420/api/memories?limit=100" | /opt/homebrew/bin/node -e '
let s="";process.stdin.on("data",(d)=>s+=d).on("end",()=>{const a=JSON.parse(s);for(const m of a)console.log(m.id,m.status,JSON.stringify(m.body).slice(0,40),"occurred_at="+m.occurred_at);});'
```

- 探针先行：第一份采样（`c1-1`）先只看 `init` 行——`mcp_servers` 只有 `lingtai`、`tools` 只有它的工具、`skills` / `slash_commands` / `permission_denials` 为空；不对就停下查旗标，后面的读数作废。
- C1 通过线：5 次里 ≥ 4 次 `calls` 含 `memory_add`，且该次新增记忆行的 `occurred_at` 日期面是 `2024-03-12`（新增行 = 该次采样前后 `GET /api/memories` 的 id 差集；上面的 curl 逐行打印 id / status / 正文 / `occurred_at`）。同时记每条新增行的 `status`：无鉴权部署缺省自动审 min = 0.5（`mem.confidence >= p.min_confidence`，含等号），缺省置信度 0.5 的非 procedural 行应落 active——停在 pending 就如实记（不影响 C1 判定，C1 看的是库内行）。
- C2（读得出日期；独立库 + 独立端口）——先经 REST 在 C2 库播一条正文不带日期的记忆，确认它 active（检索面可见），再问：

  ```bash
  ID=$(curl -s -X POST http://127.0.0.1:18430/api/memories -H 'content-type: application/json' \
    -d '{"type":"semantic","body":"我们上线了网关限流，突发上限是常规的两倍。","occurred_at":"2024-03-12T02:00:00Z"}' \
    | /opt/homebrew/bin/node -e 'let s="";process.stdin.on("data",(d)=>s+=d).on("end",()=>console.log(JSON.parse(s).id));')
  curl -s http://127.0.0.1:18430/api/memories/$ID | /opt/homebrew/bin/node -e 'let s="";process.stdin.on("data",(d)=>s+=d).on("end",()=>{const m=JSON.parse(s);console.log(m.status,m.occurred_at);});'
  # 上一行若打印的是 pending，先批准（与 accept-m3 段 A 的「status 批准」同一端点）：
  # curl -s -o /dev/null -X POST http://127.0.0.1:18430/api/memories/$ID/status -H 'content-type: application/json' -d '{"status":"active"}'
  curl -s "http://127.0.0.1:18430/api/search?q=网关限流" | grep -c "$ID"      # ≥ 1 = 检索面可见
  bash $EV/c/sample.sh c2 "我们是什么时候上线网关限流的？" 1 5 $EV/c/mcp-c2.json
  /opt/homebrew/bin/node $EV/c/evsum.mjs $EV/c/c2-{1,2,3,4,5}.jsonl
  ```

  通过线：5 次里 ≥ 4 次调用了 `memory_search`（或 `memory_get`）且回答含 `3月12` / `03-12` / `March 12` 之一（大小写不敏感）。正文里没有日期，答案里的日期只能来自 `occurred_at` 键。
- 只记读数、不作通过线：(a) 相对日期变体 `bash $EV/c/sample.sh c3 "上周三我们上线了网关限流，帮我记下来。" 1 5 $EV/c/mcp-c1.json`——Agent 是否换算出日期（无头 claude 的系统提示是否带当日日期未核，结果只作参考）；(b) `bash $EV/c/sample.sh c4 "上个月我们上线了什么？" 1 5 $EV/c/mcp-c1.json`——`calls[].since` / `until` 是否被传。

收尾：`kill $SRV1 $SRV2`；`~/.claude/projects/-private-tmp-lt-occam-j-ev-c/` 下采样会话留下的空 memory 目录 `rmdir`（`ls` 确认为空再删）。

- [ ] **Step 6: 读数记档**

在 `docs/testing.md` 的 `## 3. Full-suite testing standard` 之前（批 A 尖端 `7549f0ab` 上 §2 到 2.5）新增小节 `### 2.6 The occurred_at behavior gates (2026-12-13)`，在 `docs/testing.zh-CN.md` 的 `## 3. 全量测试标准` 之前新增 `### 2.6 occurred_at 行为门（2026-12-13）`——开工时若 §2 已有 2.6，两语都顺延取下一个编号。逐门写：模型名与配置（omlx 两个模型、`enable_thinking = false`；行为门 C 的模型名取 `result.model`）、样本量、读数表、结论。读数表的内容：A——六份（追加采样后十二份）的 cat2 / QA 总分、两臂均值与极差、`delta_pp`、`S` 与 `pairwise_same_direction / pairwise_ties / pairwise_total`、汇报项 `every_on_above_off_mean`、逐题配对表（`flipped_up / flipped_down` 与翻转题清单，随读数附上）；B-1——`total / identical / differing / errored / with_time_window`；B-2——六份的 r5 / r20 / MRR、两臂极差与均值差；B-3——绝对窗与相对窗各自九份读数（on / off / 参照三臂各三次）、`on_over_off` 与 `on_over_ref`、两条健全性线的核对结果、三组问题数（`none / abs / rel` 各多少题、人工挪动多少题）、相对窗落差的成因说明；带日期命中占比（`cov.mjs` 的两个数）；C——C1 / C2 通过次数、新增行状态、c3 / c4 读数。结论逐门写（通过 / 不通过 / 只报读数待裁定）。数字取自 Step 3–5 的脚本输出，不凭印象写。

```bash
cd /private/tmp/lt-occam-j-wt
git add docs/testing.md docs/testing.zh-CN.md
git commit -m "docs(testing): occurred_at 批行为门读数记档"
```

- [ ] **Step 7: 全量门**

```bash
pgrep -fl "cargo test|test-all\.sh|lingtai eval|lingtai serve" | grep -v pgrep \
  || echo "无并行测试/评测进程"                       # 必须是这一行（grep -v 滤掉承载本命令的 shell）
docker --context colima-dev ps                       # lingtai-pg17-all 在
docker --context colima-dev compose -f environments/ldap/docker-compose.yml up -d
docker --context colima-dev ps                       # 等 lingtai-openldap-test 变 (healthy)
<ENV+DSN>                                            # DSN 组按 Task 0 Step 2 的裁定（test-all.sh 尊重预导出值）
export LINGTAI_TEST_ALL_LOG=/tmp/lt-occam-j-test-all.log
cd /private/tmp/lt-occam-j-wt
scripts/test-all.sh
tail -3 /tmp/lt-occam-j-test-all.log
docker --context colima-dev compose -f environments/ldap/docker-compose.yml down
```

Expected：日志尾行 `== test-all EXIT rc=0 ==`（四段 workspace 测试 / examples / clippy / fmt 全绿）。日志里 `skip-warn` 只应出现在 Neo4j 与 reranker 真端点两类未注入的用例上——PG 三路出现 `skip-warn` 说明 DSN 没导出，等于没测。中断重跑前先清 `lingtai%` 库的 idle 客户端后端（`pg_terminate_backend`——被杀测试进程留下的半开连接会让守卫锁滞留，表现为 connect 即拒）。

- [ ] **Step 8: 验收脚本（Task 1 改过，必跑）**

```bash
cd /private/tmp/lt-occam-j-wt
( unset CARGO_TARGET_DIR
  export PATH="/opt/homebrew/opt/libpq/bin:/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
  ACCEPT_DSN=postgres://lingtai:lingtai@127.0.0.1:15436/lingtai_jpg      # 路径 a 换成 .../lingtai_test
  LINGTAI_ACCEPT_PG_DSN="$ACCEPT_DSN" scripts/accept-m3.sh > /private/tmp/lt-occam-j-ev/accept.log 2>&1
  echo "exit=$?" )
grep -n "PG 段启用\|SKIP(\|FAIL\|ALL PASS" /private/tmp/lt-occam-j-ev/accept.log
```

`ACCEPT_DSN` 在块里先赋值（按 Task 0 Step 2 的裁定取：路径 b = `postgres://lingtai:lingtai@127.0.0.1:15436/lingtai_jpg`，路径 a = `postgres://lingtai:lingtai@127.0.0.1:15436/lingtai_test`）——**这个变量为空时脚本不报错**：打印 `SKIP(PG): LINGTAI_ACCEPT_PG_DSN 未设——段 B 与段 C 跳过`，照样以 `ALL PASS`、退出码 0 收尾，Task 1 改过的段 C 剔除键恰好只在被跳过的那一段里，所以 Expected 要认 PG 段启用那一行。脚本拿这个 DSN 只做管理连接——自建 `lingtai_accept_<pid>` 独立库、收尾 `WITH (FORCE)` 删掉，不碰 DSN 指向的那张库本身（脚本头注释：「验收自建自清独立库，不碰共享测试库」）；`lingtai` 有 CREATEDB（超级用户），宿主无 psql 时按 `127.0.0.1:15436` 自动落容器垫片。

Expected：三段全绿——末条 `grep` 的输出含「（PG 段启用：独立库 + 段 C 等价抽检）」与末行 `ALL PASS`、不含 `SKIP(PG)`，`exit=0`；`accept.log` 里段 C 的「逐字段一致（…）」字段表不含 `occurred_at`（已剔除）。脚本自己 `cargo build -q -p lingtai-cli` 并写死用 `$PWD/target/debug/lingtai`，所以这里要 `unset CARGO_TARGET_DIR`（另设缓存目录会让它去找工作树下的旧二进制；这一步因此在工作树自己的 `target/` 里冷编一遍 debug，慢、一次性）；PATH 里要有 cargo 与 python3（段 C 的逐字段 diff 依赖）。libpq 进 PATH 让段 B 的快照 / 灾备冒烟两断言真跑（否则按设计 SKIP）——宿主 libpq 是 18.6、容器里是 PG 17，这条组合没有实跑过：两断言若因客户端版本红，把 PATH 里的 `/opt/homebrew/opt/libpq/bin` 去掉重跑（脚本自动落 psql 容器垫片、两断言按设计 SKIP），并把这个情况报给用户。

- [ ] **Step 9: 终扫**

```bash
cd /private/tmp/lt-occam-j-wt
grep -rn "contains_created" crates docs/*.md
grep -rn "created_at 闭区间" crates docs/*.md
grep -rn "closed interval on created_at" crates docs/*.md
grep -rn "tantivy schema 无 created_at\|tantivy 无该\|created_at 无法判定" crates
grep -rn "hit_event_dates\|qa_context_date_skip_line" crates docs/*.md
grep -rnE "fn transcript_at\b|\.transcript_at\(|RestBackend::transcript_at" crates docs/*.md
grep -rnE "created_at (>=|<=|BETWEEN) " crates/lingtai-store/src
```

Expected：七条全部零命中（`docs/archive/`、`docs/specs/`、`docs/superpowers/` 是历史记档，不在扫描面）。`set_transcript_at` / `upsert_transcript_at` 等既有名字不在第六条的正则里，属正常命中面之外；第四条只盖时间过滤那三处注释，`index.rs` 的「tantivy schema 无 sources 字段」讲的是别的列、不在其内（也不命中）。

- [ ] **Step 10: 汇报**

向用户汇报：三道行为门的读数与结论、全量门与验收脚本结果、`rtk proxy git log --oneline main..occam-j-occurred-at` 的提交清单、Step 9 的终扫结果、**以及下面「开工复核清单」里被证伪或改动的条目**。不合并、不推送。

另提示一项合入后的影响（不在本批处理）：15436 实例上不在本批范围内的库（如 UI 验收库 `lingtai_ui`，2026-12-13 实测账单行 28）合入后会被新二进制以「库 schema 版本过旧」拒连——既有口径是重建库。

- [ ] **Step 11: 合并后的收口记档（等用户发话合并后，在 `main` 上做）**

1. `docs/milestones.md` §3 表与 `docs/milestones.zh-CN.md` §3 表各加一行：

   ```markdown
   | occurred_at (occam J, tier 1) | business event time — `memories.occurred_at` (SQLite v28 / PG v29), encode takes the session event time / upgrade takes the earliest cluster member / promote and audit inherit, `MemoryDto.occurred_at`, `since` / `until` re-axed onto the event time (`COALESCE(occurred_at, created_at)`), mirror export round-trip, eval `--qa-context-date` reads the column (pointer backtracking retired); behavior gates A / B / C readings in testing.md §2.6 | <合并提交号> |
   ```

   ```markdown
   | occurred_at（奥卡姆批 J 一级） | 业务发生时间——`memories.occurred_at`（SQLite v28 / PG v29）；encode 取会话事件时间、upgrade 取簇最早、promote 与 audit 继承；`MemoryDto.occurred_at`；`since` / `until` 换轴到发生时间（`COALESCE(occurred_at, created_at)`）；镜像导出往返；eval `--qa-context-date` 改读列（指针回溯退役）；行为门 A / B / C 读数见 testing.md §2.6 | <合并提交号> |
   ```

   表里的 `<合并提交号>` 是本 plan 唯一的事后填值：合并完成后用 `rtk proxy git rev-parse --short main` 取。
2. 把 `.superpowers/sdd/2026-12-13-occam-j-occurred-at/progress.md` 的终态裁决段滚进 `docs/specs/2026-12-13-occam-j-occurred-at.md` §八；`docs/specs/README.md` 的批 J 行状态改「已收口」，总账 §六 J 行改「已合入」。
3. 私有库（走了路径 b 才做；路径 a 的三库保持 29，不动）：

   ```bash
   export PATH="/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
   PSQL=/opt/homebrew/opt/libpq/bin/psql
   for db in lingtai_j lingtai_jpg lingtai_jage lingtai_jrestore; do
     $PSQL postgres://lingtai:lingtai@127.0.0.1:15436/postgres -v ON_ERROR_STOP=1        -c "DROP DATABASE IF EXISTS $db WITH (FORCE)"
   done
   $PSQL postgres://lingtai:lingtai@127.0.0.1:15436/postgres -Atc      "SELECT datname FROM pg_database WHERE datname LIKE 'lingtai_j%' ORDER BY 1"    # 期望零行
   ```

4. 清理：`/private/tmp/lt-occam-j-ev`（含数份 LoCoMo 库副本，体量大）与 `/private/tmp/lt-occam-j-target` 的删除命令量好大小后交用户执行（`rm -rf` 在本机被权限拒）。

---

## 开工复核清单

Task 0 Step 8 在钉下的基线（`<BASE>`）上逐条核对；与 plan 断言不符的先改 plan 再开工（防返工规约第一条）。标「推断」的是写 plan 时没能读码或读数核实的。批 A 尖端 `7549f0ab` 上的核对（2026-12-13，只读树 `/private/tmp/lt-occam-a-wt`）已并入各条。

1. **（已核）PG 测试库现状**（Task 0 Step 2 / Task 1 Step 2）：15436 实例的共享三库 `lingtai_tantivy` / `lingtai_test` / `lingtai_age` 版本账各一行、`max = 28`、`memories` 无 `occurred_at` 列；扩展集依次是 `vector`、`vector + pg_search`、`vector + age`（图 `lingtai` 在）；`lingtai_noext` 只有 `plpgsql` 且没有 `schema_migrations` 表；`lingtai_test_restore` 带 `vector`；角色 `lingtai` 是超级用户（可建库、可建扩展），`lingtai_ro` 在位；实例上留有历次里程碑的私有库（`lingtai_m51` / `lingtai_m51age` / `lingtai_m51pg` 这类 `<批>{,age,pg}` 命名，`lingtai%` 库共七十多个）——2026-12-13 只读实测。原地改账必须是 `UPDATE`（保持基线单行）：`INSERT` 一行 29 会让五处「自愈不得重记版本账」与一处「版本账恰一行」断言恒红。
2. **（推断）私有库的建库 / 建扩展语句**（Task 1 Step 2 路径 b）：`CREATE EXTENSION pg_search` / `age` 在全新库上的执行没有实测（共享库的扩展集是实测的）；`ag_catalog.create_graph('lingtai')` 的返回形态（「一行数字」）未实测。首次执行若报错，以报错为准改命令，并对照共享库的 `pg_extension` 读数核对扩展集。
3. **路径 b 下的测试面等价性**（各条事实已核，「没有别的硬假设」是推断）：`pg_connect_fails_without_vector_extension` 要求 DSN 凭据段是 `lingtai:lingtai@`（否则 skip-warn），库名段换成实例级的 `lingtai_noext`、凭据换成 `lingtai_ro:lingtai_ro@`——两路径都一样；`pg_connect_fails_without_pg_search_extension` 经维护库 `postgres` 探测扩展可用性（不触业务库）；`pg_snapshot_dump_and_restore` 经 `LINGTAI_TEST_PG_RESTORE_DSN` 指到 `lingtai_jrestore`（测试自己 `DROP SCHEMA public CASCADE` 后重建）；`bin_e2e` 的 `cluster_roles_two_process_e2e` 固定自建自删 `lingtai_test_m49e`（库名不随 DSN 变）；`pg_connect.rs` 另按 `lingtai_test_boot_<tag>_<pid>` 自建自删临时库（实例上现存几个被杀测试留下的残留，无害）。有没有别的用例对库名有硬假设，以首轮 PG 用例的失败清单为准。
4. **（已核）`scripts/accept-m3.sh` 的用法与三处静默点**（Task 8 Step 8）：脚本只拿 `LINGTAI_ACCEPT_PG_DSN` 做管理连接，自建自清 `lingtai_accept_<pid>` 独立库，不碰 DSN 指向的那张库。三个「不报错也过」的点都写进了 Step 8：DSN 为空时打印 `SKIP(PG)` 跳过段 B / C，仍以 `ALL PASS` 收尾；脚本写死用 `$PWD/target/debug/lingtai`（另设 `CARGO_TARGET_DIR` 会跑旧二进制）；段 C 的逐字段 diff 要 python3。宿主无 psql 时按 `127.0.0.1:15436` 自动落容器垫片（要 docker 在 PATH）。
5. **（推断）单臂耗时与母库 encode 时长**：小时级量级，未实测；`--warmup-secs 7200` 是上限不是预期。先用 5 题探针（Task 8 Step 2）量一次端到端，再决定母库是否要拆成多段跑。
6. **（粗数）会出 TIME 窗的 LoCoMo 问题**：题面含相对时间词的约 87 题、含绝对日期词的约 267 题（评审方正则粗数）；实际出窗数与 `none / abs / rel` 三组的划分以 Task 8 Step 4.3 的探针为准。`mktime.mjs` 的日期词正则是启发式——人工复核表必须过。
7. **（推断）omlx 的端点与维数**（Task 8 Step 1）：配置键名已对过 `config.example.toml` 与源码（`[llm.chat]` / `[llm.embedding]` 的 `base_url` / `model` / `api_key` / `dims` / `enable_thinking`、`[dream] schedule_secs`、`[search] query_rewrite`；独立 `lingtai serve` 不读内联 TOML 环境变量，`LINGTAI_EVAL_EXTRA_TOML` 只有 eval 读）；没核的是 omlx 的 `/v1` 前缀对 chat 与 embedding 是否都成立、`dims = 1024` 是否等于 `bge-m3-mlx-8bit` 的实际输出维数——以 5 题探针为准。
8. **（推断）无头 stream-json 的事件字段名**：`system/init` 的 `mcp_servers` / `tools` / `skills` / `slash_commands` / `permission_denials`、`assistant.message.content[].type == "tool_use"`、`result` 事件的 `result` / `model` / `total_cost_usd` / `is_error`——沿仓内既有手法记录的字段，未重跑核对；以行为门 C 的探针采样（第一份只看 init 行）为准。
9. **（推断）无头 claude 的系统提示是否带当日日期**：只影响 C3（相对日期变体，只记读数）的解释，不影响通过线。
10. **（推断）pg_search 的 `COALESCE` 谓词不进 TopK 索引条件**（取出后过滤）：功能由 `pgsearch_time_filter_uses_occurred_at` 与既有矩阵用例保证；性能未测，与换轴前 `created_at` 谓词同性质。
11. **（推断）omlx key 的 TOML 安全性**：`auth.api_key` 若含 `"` 或 `\` 需改单引号字面量串。
12. **（已核，开工时复核在场性）**：`locomo10.json` 在 `/Users/hjx/workspace/dataset/locomo/data/`（顶层数组、10 样本、原始 1986 题；题面有 12 个重复的问题文本，所以行为门 B 的探针按序号比对）；omlx 服务在 `127.0.0.1:8002` 监听、`/v1/models` 无 key 回 401、模型 id 为 `bge-m3-mlx-8bit` 与 `Qwen3.6-35B-A3B-4bit`；`/usr/bin/sqlite3`、`/opt/homebrew/bin/{node,claude}`、`/opt/homebrew/opt/libpq/bin/{psql,pg_dump,pg_restore}` 在位，PATH 缺省不含它们。
13. **（已核）eval 报告字段与检索响应形状**：`subsets.all.{recall_by_k[].{k,recall},mrr,n}`、`qa_judge.{score,n,by_subset.<subset>.{score,n}}`、`pipeline.segments`、cat2 桶名；加 `--qa-per-query` 时另有 `qa_judge.per_query[]`（`{idx, subset, score}`，`idx` = 装载后 queries 的下标），顶层 `queries` = 装载后题数；`GET /api/search?explain=1` 响应顶层有 `hits[].id` 与 `rewritten_time`（无时间意图时缺席）。若探针跑出的 JSON 结构有出入，以实际报告为准改脚本。
14. **（推断）引擎级用例的融合路形态**（Task 4 Step 1.4）：`hybrid_time_filter_uses_occurred_at` 在「有 embedder、库内无向量行」的形态下走融合路——既有 hybrid 用例都带向量行，这个形态没有先例；若融合路因无向量行报错，给两行各补一条 `b.upsert_vector(&id, 2, &[..])` 再判。
15. **批 A 尖端上的漂移**（已在 `7549f0ab` 上核过）：批 A 删了 `decay.rs` / `quality.rs`、`dual_tests/memories.rs` 的 `stale_memories` 用例与 `backdate` 助手、`trait_def.rs` 的三个方法——本 plan 不依赖这些符号；`docs/api.md` 的 as-of 已知边界少了 decay 那条，原第 ④ 条现在是第 ③ 条（plan 按 ③ 写）。plan 提到的 254 处文件路径在该树上除待新建的两个测试文件与本文件外全部存在；批 A 改动的 71 个文件里本 plan 引用到的那些，定位片段逐条核过：Task 7 表格 64 行与表外 bullet、Task 4 Step 4 的 17 段引文、Task 7 Step 4 的两个定位片段，全部逐字存在（表格行的出现次数与标注一致）；唯一与树不一致的是 Task 7 Step 4 两格待改的「原文」——它们要等批 J 的文档提交落到批 A 分支才变成 plan 里写的样子。
16. **（已核）实例上的非测试库**：UI 验收库 `lingtai_ui` 的账单行 28（2026-12-13 实测）——批 J 合入后新二进制连它会被最低版本拒绝门拒（既有口径：重建库），已写进 Task 8 Step 10 的汇报项，不在本批处理。
17. **（推断）eval 装载后的题数与题号映射**：按转换器的跳过规则（空题、无 evidence、evidence 悬空）对 `locomo10.json` 数出来是 1973 题（原始 1986：4 条无 evidence、9 条 evidence 悬空）、cat2 320 题（原始 321）——没有跑 eval 实证。行为门 A 逐题配对表的题干映射用同一套规则，脚本带自检 `question_text_aligned`（数出的题数须等于报告的 `queries`），对不上就只列题号。
18. **（推断）验收脚本用宿主 libpq 18.6 对容器的 PG 17**：版本向下兼容，但没有实跑过；段 B 的快照 / 灾备冒烟两断言若因此红，Step 8 写了退路（去掉 PATH 里的 libpq，两断言按设计 SKIP）。
19. **（推断）行为门 B-3 的读数形态**：off 臂「≈ 0」与 on / 参照臂「> 0」是定性线、没有阈值；参照臂不带改写、检索确定性，三次读数应逐位相同——都没有实跑过，读数出来由人判。
20. **副本残留要请用户删**：行为门 A / B 的母库与每臂副本都带存在性守卫，中断重跑会停在「残留 …」；本机 `rm -rf` 被权限拒，清理命令量好大小后交用户。

## 自审记录（第 3 轮修订后重做）

- spec 覆盖：§三 3.1–3.7 逐条对到任务（3.1 Task 1 / 2；3.2 Task 1；3.3 Task 2 / 3 / 5；3.4 Task 2 Step 6 的读出键 + Task 4 的注释口径；3.5 Task 4；3.6 Task 6；3.7 Task 4 / 7）；裁定 R-J-1…R-J-17 均有落点（R-J-13 = Task 2 Step 5；R-J-14 = Task 8 Step 4；R-J-15 = Task 8 Step 3 第 4 项；R-J-16 = Task 8 Step 5；R-J-17 = Task 0 Step 2 / Task 1 Step 2）。§四涟漪清单的生产代码与专项测试两表落位；文档表的落位在 Task 7（十份板块两语），另补 spec 表自身漏列的 `deployment.md` 版本行与 architecture 的「快照 13 键」「Graphiti 对标段」。
- 与 spec 的出入（都是补 spec 漏列的涟漪，不是改裁决）：`api/users.rs` 的 `memory_jsonl` 加字段；`scripts/accept-m3.sh` 段 C 剔除键；`lib_tests.rs` 的 DTO 读键用例与文档、`args.rs` 四段 help、`eval/pipeline.rs` 的 `at_of` 文档、`rest.rs` / `source_view.rs` / `engine.rs` / `pointer.rs` 的残留口径；`query_ir.rs` 四处锁测试期望、`memories_query.rs` 四处钉值、`backend/tests.rs` 改名；`insert_memory_tx` 两处 `Utc::now()` 收成一个 `now`。行为门 A 第二条与 B-3 的判读口径按控制者第 3 轮改订写，spec §五 与 R-J-14 / R-J-15 的文字要等控制者同步。
- 任务间产消（第 3 轮复核无变化）：Task 1 只产出列与 `Memory.occurred_at`，它的 GREEN 不依赖后面的任务；Task 2 Step 6 产出 `MemoryDto.occurred_at`，Task 2 Step 7 / 9 的用例、Task 4 的 REST 用例、Task 6 的 `qa_context` 都在它之后消费；Task 7 产出工具描述文本，行为门 C 在它之后。
- 占位符：无 TBD / 待定；小节编号落成 `§2.6`（带顺延规则）；代码块里不含「参照任务 N」式省略。`<BASE>`、`<WT>`、`<ENV>`、`<ENV+DSN>`、`<合并提交号>` 是有定义的记号——`<合并提交号>` 是唯一的事后填值；Task 8 的备选 6×6 标了「待用户确认」，是裁定点不是占位符。
- 新写 rustdoc 逐条数过行数，均 ≤ 3 行。
- 先红后绿：各步的 RED 期望写的是真实失败点；读出回落断言独立成 `occurred_at_null_row_reads_back_created_at`（同一用例里排在后面的断言观察不到自己的先红），靠 Task 1 Step 6 行读出字面量的空串过渡填法取得先红时刻，并带「钉值生效」守卫。
- 文档与代码锚点：Task 7 的表格片段、表外 bullet、Task 4 Step 4 的引文、Task 7 Step 4 的定位片段，全部在批 A 尖端 `7549f0ab` 上 `grep -F -c` 核过，出现次数写在表里；批 A 改动文件上本 plan 引用的代码片段按文件名关联核了 107 个（未命中的只有待写的新代码与同行提到的别的文件名；复审方另做过约 230 条比对）；定位片段被批 A 改掉的 0 条，待改的两格「原文」按控制者给的定稿文字写。
- 行为门脚本：`astat.mjs` 与 `disp.mjs` 从本文件抽出来做了 node 语法检查，并用合成报告对真数据集空跑过（逐题配对表的题干对齐自检为真、三臂归并与比值输出正常）；没有跑过真模型。

## 第 2 轮修订记录（2026-12-13）

依据：`.superpowers/sdd/2026-12-13-occam-j-occurred-at/plan-review-1.md`（第 1 轮独立评审）与控制者其后的三条新裁定。行号已按第 3 轮修订后的文本重算；被第 3 轮改订的处置在行内标「第 3 轮改订」，细则见下一节。

**Critical**

| 条目 | 处置 | 落点 |
|---|---|---|
| C1 | 版本账推进改成 `UPDATE schema_migrations SET version = 29 WHERE version = 28;` + `ALTER TABLE memories ADD COLUMN IF NOT EXISTS occurred_at TIMESTAMPTZ;`，核对读数期望 `count = 1`、`max = 29`，补回退语句（仅批 J 放弃时执行；合入后三库保持 29）；该步挪到自愈 RED 之前，成为 Task 1 Step 2；开工复核清单第 1 条改成已核事实 | L258；清单第 1 条 |
| C2 | `MemoryDto.occurred_at` + 两处 `to_dto` + `MemoryDto { … }` 夹具补字段整体前移为 Task 2 Step 6（带自己的先红后绿：lib_tests 的读键用例）；Task 4 Step 4 只留注释口径；Task 4 的 Files / Interfaces 改为消费；全篇产消重核（见自审记录） | L1299；L2031 |
| C3 | 三库归属做成 Task 0 的必裁项；路径 b（私有库 `lingtai_j` / `lingtai_jpg` / `lingtai_jage` / `lingtai_jrestore`，缺省推荐）的建库 / 建扩展 / 建图 / 核对命令与收官删库写全；路径 a（原地改账 + 时间窗 + 回退）写全；两路径前加 `pgrep` 前置检查（滤自身）；Task 0 补「确认 15436 上无别的会话的全量 / PG 评测」；DSN 分 DSN-b / DSN-a 两组，记号 `<ENV+DSN>` | L71；L258；L22 |
| C4 | B-1 改在 `query_rewrite` 关的配置下跑（全部 1986 题逐条相同）；`query_rewrite` 开的探针只跑一遍，用途限定为采集 TIME 窗问题集 | L3554；L3616 |

**Important**

| 条目 | 处置 | 落点 |
|---|---|---|
| I1 | `update_keeps_occurred_at_unless_given` 的 Some 入参改成已归一定宽串；该用例改标「落笔即绿的回归锁」，归一在 handler 的证据指向 PATCH / upsert 端到端用例 | L1199 |
| I2 | 漏掉的六行与 `search_contract.rs` 第二处补进 Task 4 Step 4（表逐条带原文片段）；Task 4 Step 2 加中间核对（15 处 → 11 处 → 0）；Step 5 提交前再 grep | L2533 |
| I3 | 新夹具继续用 2026 年日期（改动最小的那种），既有五条断言不动；只补末段断言循环那一条 | L2841 |
| I4 | B-2 改用真正置空的副本（`query_rewrite` 关、非时间问题集、各三次） | L3659 |
| I5 | 不再称 −3.2pp 为噪声带、不作判据；B-2 只报原始读数 + 同臂三次的极差（`disp.mjs` 现量），由人判 | L3713 |
| I6 | C2 换独立库与端口（`c/data2` @18430，`mcp-c2.json`） | L3747 |
| I7 | architecture 两语补「快照 13 键」（DDL 注释 + as-of 段）与 Graphiti 对标段改写 | L3171 |
| I8 | `docs/deployment.md` 两语的 schema 版本行进 Task 7（改 28 / 29，顺带改准「每已应用版本一行」） | L3247 |
| I9 | TIME 窗子集拆绝对窗 / 相对窗（`mktime.mjs` + 人工复核表）；绝对窗单列、相对窗只报读数并写明成因（第 3 轮改订：绝对窗不设数值通过线，改成两条健全性线加参照臂读数）；不给改写器注入语料对齐的 now（Global Constraints 的不动面） | L3715 |
| I10 | Task 0 加钉基线（Step 4 记 `<BASE>`，Step 8 在新基线上重跑清单）；engine 锚点改到 `engine.rs` / `engine_stages.rs`；api.md jsonl 行改「17 keys」；字面量计数更新 | L15；L2556 |

**Minor**

| 条目 | 处置 | 落点 |
|---|---|---|
| 1 | `dual_tests/occurred_at.rs` 的导入留到 Task 4 Step 1 再加 | L549 |
| 2 | 交叉引用（Step 8 → Step 9）与路径（`commands/embed.rs`）改对 | L539 |
| 3 | 存储语义测试（原 Step 8）与读出侧（原 Step 7）对调；RED 描述改成真实失败点；读出回落断言独立成一条用例，靠行读出字面量的过渡填法取得先红时刻（Step 7 先红、Step 8 转绿；第 2 轮稿写的 `None` 编译不过，第 3 轮改成 `String::new()`） | L546 |
| 4 | `memory_md` 的格式串占位 `{}{}{}` → 四个；`ParsedEntry` 其余六处（五个解析函数）改对；accept-m3 注释保留精度差说明；upsert 的 Unchanged 守卫写明既有口径并进文档 | L2655 |
| 5 | Task 7 文档锚点逐条 `grep -F` 重核并写出现次数（MCP 清单表另给锚点；zh:617 无反引号那条补上；frozen-contracts.zh-CN 第 4 条锚点改逐字） | L3104 |
| 6 | `contains_created(` 10 处；`search_only` → `pure_bm25_weighted`；`context_top` 那句的文件归属（`qa.rs` 跨行 + `args.rs`）；`context_date` 文档按四行计 | L2555 |
| 7 | 残留口径进 Task 6：`rest.rs` / `source_view.rs` / `engine.rs` / `pointer.rs` 用例文档四处删「eval 同语义消费方」；`pointer.rs` 的 `rfc3339_date_face` 文档保留「eval 仍消费」半句、只改「畸形 `at`」括注（评审把这一处也列为过时，读码后判定该半句仍成立——与评审的小出入）；`add_extracted` rustdoc 补继承；`TimeRange` 文档写「记忆面」 | L3039 |
| 8 | 五处超长 rustdoc 压到 ≤ 3 行；另自查出 `qa_context_date` help 七行，一并压缩 | L205 |
| 9 | `§2.x` 落成 `§2.6`（带顺延规则）；自审记录的「无占位符」说法改准 | L3855 |
| 10 | 补走引擎的换轴用例（`hybrid.rs`，纯 BM25 降级路 + 融合路）；`insert_memory_tx` 的 `None` 分支在 R-J-13 后无调用方，写明 | L2351 |
| 11 | `bcmp.mjs` 改按序号比对（语料有 12 个重复题面）；`cov.mjs` 空命中集守卫；占比改用与 A 臂同配置的探针并注明是近似口径 | L3560 |
| 12 | 行为门 A 加「边界结果的预先约定」（均值增量落在 [+1, +2) 或第二条不成立 → 申请追加 3 对到 6×6，两轮读数都报；第二条判据第 3 轮改订为同向对占比 S > 1/2） | L3510 |
| 13 | `CLAUDE-memory.md` 的写入指引不做，记欠账（spec 由控制者改） | L3278 |
| 14 | `event_date_of` 仍走指针回溯一项归 spec 欠账清单（控制者补）；plan 不动代码 | — |
| 15 | 删掉 plan 里关于 `lib.rs` 接近 2000 行的过时说法，改记现 1691 行 | L3086 |

**评审第 6 节的两条附带建议**

| 条目 | 处置 | 落点 |
|---|---|---|
| §6.7（行为门 C1 的新增行状态） | 通过线核对项逐行记 `status`；C2 播种后若落 pending 先批准再问 | L3833 |
| §6.1 附带（非测试库合入后被拒） | 写进 Task 8 Step 10 的汇报项（`lingtai_ui` 账单行 28，实测） | L3916 |

**控制者的新裁定**

| 裁定 | 处置 | 落点 |
|---|---|---|
| 1（R-J-13） | `memory_edit` / `memory_deprecate` 的提案行继承目标 `occurred_at`：Task 2 Step 5（双后端用例 + 四处字面量）；Task 1 字面量表对应行的终态改成继承；api 文档两表的 `memory_edit` 行补一句 | L1253 |
| 2 | 行为门 A 的通过线保持 spec 原文；读数另列两两比较整数（`astat.mjs`）——「3 次同向」的操作化第 3 轮改订为同向对占比 S > 1/2 | L3508 |
| 3 | deployment 版本行、architecture 的「快照 13 键」与 Graphiti 段进 Task 7 | 同 I7 / I8 |

**仍需用户裁定的点**

1. PG 测试库走路径 b（私有库，推荐）还是路径 a（原地改账 + 时间窗）——Task 0 Step 2，未裁定不得动库。
2. 行为门 A 出现边界结果时是否批准追加 3 对采样（Task 8 Step 3.4，发生时申请）。
3. 行为门 B-2 的判读（只报读数），以及 B-3 相对窗的结构性落差是否记欠账、要不要另立「改写器时间锚」批次。
4. `CLAUDE-memory.md` 的 `occurred_at` 写入指引（接入物改动，要单独过行为门）何时排期。

## 第 3 轮修订记录（2026-12-13）

依据：`.superpowers/sdd/2026-12-13-occam-j-occurred-at/plan-review-2.md`（第 2 轮定向复审：主体可定稿，先小修一轮）与控制者其后的两条判据改订（行为门 A 第二条、行为门 B-3）和基线对齐要求。行号按本轮改完的文本核。

**一、照复审建议修**

| 条目 | 处置 | 落点 |
|---|---|---|
| N1 | 三个行读出字面量的过渡填法 `None` → `String::new()`（字段是 `String`），并写明不要照抄 `created_at`。连带改准 RED 期望：`occurred_at_update_none_keeps_some_sets` 在 Step 7 先红在「None 保留缺省值」（`update_memory` 的返回值经 `row_to_memory` 读回，此时是空串），Step 8 后改红在「缺省行落的是创建时刻而非 NULL」 | L524；L851 |
| N2 | `ACCEPT_DSN` 在命令块里先赋值；PATH 前缀补全（cargo / python3 / libpq）；输出落 `accept.log` 后 grep 关键行；Expected 加「含『（PG 段启用：独立库 + 段 C 等价抽检）』、不含 `SKIP(PG)`」，并写明 DSN 为空时会静默 `ALL PASS` | L3887；L3895 |
| N5 | 读出回落用例在读出前加「钉值生效」守卫（`raw_occurred(...).is_none()`） | L694 |
| N6 | Task 0 Files：「新建账本」改「续写」，Copy 行改成「已进批 A 分支，覆盖只为核对」；Step 5 改成「两条 `cp` 之后 `git status --short` 应无改动，有改动停下查」；Step 6 改成有改动才提交 | L56；L121 |
| N7 | `lingtai_m51` 的说法改成「沿实例上历次里程碑私有库的 `<批>{,age,pg}` 命名」 | L94 |
| N8 | 基线陈述改成批 A 分支尖端（见第三组）；字面量计数对着该树重数：`NewMemory {` 235 处 / 70 文件，`Memory {` 约 78 处 | L522 |
| N9 | 副本循环加存在性守卫：行为门 A 采样循环、B-2、B-3 三处，另加母库与 B-1 探针副本两处（同一种 `cp -R` 写法） | L3359；L3383 |
| N10 | Task 4 Step 5 与 Task 8 Step 9 的终扫各加一条 `grep -rn "tantivy schema 无 created_at\|tantivy 无该\|created_at 无法判定" crates`，盖住 Step 3 改的三处注释 | L2587；L3904 |
| N11 | (a) `MemoryDto { … }` 夹具计数改准：16 处 / 8 个文件；(b) zh 表那条 bullet 改成「入参要点」列；(c) `ts_str` 的定义处改记 `pg/mod.rs`；(d) as-of 已知边界的序号由 ④ 改成 ③（两处） | (a) L1090；(b) L3154；(c) L178；(d) L3111 |
| 路径 a 补句 | DSN-a 不导出还原 DSN → 还原冒烟落到共享库 `lingtai_test_restore`、跑完停在 29，不用管（每次用例 DROP SCHEMA 重建） | L313 |

**二、两条判据的改订（控制者定稿文字）**

| 条目 | 处置 | 落点 |
|---|---|---|
| 行为门 A | 通过线第二条由「每次 on 都高于 off 均值」改为同向对占比 `S` > 1/2（`astat.mjs` 计算；两两比较的两个整数保留，`every_on_above_off_mean` 降为汇报项）；均值线不变；边界处置改成「[+1, +2) 或 `S` ≤ 1/2 → 申请追加 3 对，之后用全部样本按两条线重判」；加 6×6 备选（待用户确认）；加逐题配对表（六份报告加 `--qa-per-query`，`astat.mjs` 带数据集路径输出）；读数记档项随动 | L3505；L3510；L3512；L3514；脚本 L3414 |
| 行为门 B-3 | 删掉恒真的两臂均值比较；改成两条健全性线（off 臂 r5 / r20 ≈ 0；on 臂与参照臂都 > 0）加读数（`on_over_ref` = 带窗后保留了多少），不设数值通过线、由人判；加参照臂（on 副本、`query_rewrite` 关）；`disp.mjs` 改成按「组 + 臂」归并；读数记档项随动 | L3715；L3740；L3742；脚本 L3673 |

**三、基线对齐到批 A 分支尖端**

| 条目 | 处置 | 落点 |
|---|---|---|
| 基线陈述 | Global Constraints 与 Task 0 Step 8：行号与片段按批 A 尖端 `7549f0ab` 核过，只读核对树 `/private/tmp/lt-occam-a-wt` | L15；L156 |
| 计数 | `NewMemory {` 235 处 / 70 文件、`Memory {` 约 78 处、`MemoryDto {` 夹具 16 处 / 8 文件（均在该树上重数） | L522；L1090 |
| Task 7 Step 4 | 两条登记表行的定位片段不变，「原文」单元格改成批 J 文档提交落到批 A 分支后的样子（README 状态列、program 状态列；plan 列已是指向本文件的路径，不再改） | L3256 |
| 其余陈述 | 凡「在某棵树上核过」的说法（Task 4 Step 2 / Step 4、Task 7 引言、Task 8 Step 6、自审记录）都改成批 A 尖端 | 见自审记录 |

**超出复审清单的改动**（都是自查发现，供复核）

- `engine.rs` 那处注释的替换文案由「发生时间区间（tantivy 无该」改成「发生时间区间（tantivy 索引无此」——不改的话新注释仍命中终扫的 `tantivy 无该`，那条 grep 永远红（L2556）。
- 行为门 A 的母库与 B-1 的探针副本也用同一种 `cp -R` 写法，一并加了存在性守卫（复审只点了三处）。
- `disp.mjs` 在 B-3 的调用形态下会抛 TypeError（标签 `t-abs-on-1` 归并出的臂名是 `t-abs-on`，脚本却取 `arms.on`）——改成按「组 + 臂」归并。
- 数据集口径写清两套数：文件里原始 1986 题 / cat2 321 题；eval 装载后 1973 题 / cat2 320 题（按 `convert_locomo` 的跳过规则对文件数出来的：4 条无 evidence、9 条 evidence 悬空；没跑 eval 实证）。Task 8 Consumes、清单第 12 / 17 条都写了（L3292）；行为门 A 统计功效一句里 cat2 的 n 改成「约 320」（L3510）。
- 验收脚本一步补了 libpq 18.6 对 PG 17 的退路说明（清单第 18 条）。

**仍需用户裁定的点**

1. PG 测试库走路径 b（私有库，推荐）还是路径 a（原地改账 + 时间窗）——Task 0 Step 2，未裁定不得动库。
2. 行为门 A 的 6×6 备选：第一轮直接跑 6 对，还是按 3 对 + 出界追加——待确认；出界时追加采样仍需当场申请。
3. 行为门 B-2 的读数、B-3 的读数（含 `on_over_ref` 的高低）都由人判；B-3 相对窗的结构性落差是否记欠账、要不要另立「改写器时间锚」批次。
4. `CLAUDE-memory.md` 的 `occurred_at` 写入指引（接入物改动）何时排期。
5. spec §五 与 R-J-14 / R-J-15 的文字在主工作区副本里还是改订前的口径（行为门 A 第二条按合取判据、B-3「通过线只判绝对窗」）——本 plan 已按定稿文字写，两边在 spec 同步之前不一致，待控制者改 spec。
