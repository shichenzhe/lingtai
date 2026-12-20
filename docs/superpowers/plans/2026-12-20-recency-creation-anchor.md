# recency 定稿 + 检索回表冗余读 + 保留期豁免按属主绑定 实施计划（批 N 九级）

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 让 recency 反映「最近被用到或最近才写下」，去掉 REST 检索回表的冗余响读，并让保留期的「被引用豁免」只认转录属主自己库里的引用。

**Architecture:** 排序锚点的改动落在 `lingtai-search` 的 `weight_parts` 单点（两路加权与纯 BM25 重排共用）；REST 回表在 `lingtai-server` 抽成单点取行函数 `hit_rows`（两个分支各自整形）改走存储层静默读；保留期的属主绑定落在两后端的候选谓词，owner→scope 映射的单源下沉到 `lingtai-types`。评测仪器补一个逐题明细落盘口，供本批与日后的检索 A/B 做逐题配对。

**Tech Stack:** Rust（edition 2024）、SQLite / PG 双后端、serde_json、tokio。

**Spec:** `docs/specs/2026-12-20-recency-creation-anchor.md`（规格是权威，计划是它的论证；冲突以规格为准）

## Global Constraints

- 双后端等价铁则：保留期候选谓词在 SQLite 与 PG 上逐断言等价（dual tests 一份用例 × 两后端）。
- `lingtai-store` 契约方法改签名不写缺省实现；窄视图（`views.rs`）与两后端的 `backend_bridge.rs` 同步；测试转发桥（memory `tests/hybrid.rs`、mcp `tests/direct.rs`、graph `tests/graph_hits.rs`）三处同步。
- 依赖红线：`lingtai-types` 零 IO；store 不依赖 dream（所以映射函数下沉到 types）。
- 前缀匹配不用 LIKE（owner 里的 `_` / `%` 会被当通配）——用 `substr` 精确比较（两方言的写法已探针验证，见 Task 4）。
- wire 零变化：`/api/search` 的应答形状不变（`MemoryDto` 不带 `last_accessed_at`）；评测报告在未设 `LINGTAI_EVAL_RETRIEVAL_DUMP` 时逐字节不变。
- rustdoc ≤ 3 行；不写里程碑编号考古注释；用户可见文案双语。
- 注释、文档、提交信息用中文；技术术语与代码标识符保持原文。
- **行为门期间不跑 cargo**：A/B 的混合检索臂（本机 omlx 的 bge-m3）跑的时候不在同一台机器上起 cargo 构建 / 测试（嵌入调用被拖慢会让臂降级成纯 BM25，读数作废）。

---

### Task 1: 评测仪器——检索逐题明细落盘口（控制者内联实现）

**Files:**
- Modify: `crates/lingtai-cli/src/cli/commands/eval/metrics.rs`（`ScoredCase` 加 `serde::Serialize`；新增纯函数 `dump_lines`）
- Modify: `crates/lingtai-cli/src/cli/commands/eval/mod.rs`（检索打分循环结束处接落盘）
- Test: `crates/lingtai-cli/src/cli/commands/eval/metrics.rs`（单测）、`crates/lingtai-cli/src/cli/commands/eval/tests/`（既有夹具上加一条端到端用例）

**Interfaces:**
- Produces: `pub(super) fn dump_lines(cases: &[ScoredCase]) -> String`——每条用例一行 JSON：`{"idx":<下标>,"subset":"<子集>","gold":[…],"ranked":[…]}`，行间 `\n` 分隔、末尾带 `\n`；空输入 → 空串。
- Produces: 环境变量 `LINGTAI_EVAL_RETRIEVAL_DUMP=<路径>`——设了即把 `dump_lines` 的产物整文件写出（创建 / 截断；写不了就带着路径报错中止，不静默）；不设 = 零漂移（不建文件、报告不变）。

- [ ] **Step 1: 写红测（纯函数）** `dump_lines_one_json_object_per_case_with_idx`：两条用例（子集名、gold、ranked 各不相同）→ 输出恰两行、每行能被 `serde_json` 解析、第 `i` 行的 `idx == i`、`gold` / `ranked` / `subset` 与输入逐项相等；空输入 → `""`。
- [ ] **Step 2: 跑红** `cargo test -p lingtai-cli dump_lines` → 编译错（函数不存在）。
- [ ] **Step 3: 实现** `ScoredCase` derive `serde::Serialize`；`dump_lines` 用 `serde_json::to_string` 写 `DumpedCase { idx, subset, gold, ranked }`。
- [ ] **Step 4: 跑绿**。
- [ ] **Step 5: 端到端用例**（沿用既有 eval 夹具）：设 `LINGTAI_EVAL_RETRIEVAL_DUMP` 跑一次内置套件（查询数取最小）→ 文件行数 == 进打分的查询数、每行 `idx` 连续从 0 起、`ranked` 都非空；不设 → 路径上没有文件、报告 JSON 与不设时相同。eval 测试经 `tests/mod.rs` 的 `cli_exe()` 起子进程跑命令——环境变量用 `Command::env` 传给子进程；若沿用的助手只继承当前环境，就照 `tests/serve_toml.rs:158–174` 的「存旧值 → 设 → 跑 → 还原」写法。
- [ ] **Step 6: 提交** `feat(eval): 检索逐题明细落盘口——LINGTAI_EVAL_RETRIEVAL_DUMP`

### Task 2: recency 锚点取最近访问、创建、修改里最晚的一个（控制者内联实现；A/B 门在后）

**Files:**
- Modify: `crates/lingtai-search/src/engine.rs`（`weight_parts` 旁新增 `recency_anchor_days_ago`；`weight_parts` 的 recency 输入改走它；两处 rustdoc 改写）
- Modify: `crates/lingtai-search/src/vector.rs`（`recency_boost` 首参的文档：起算点是「recency 锚点」）、`crates/lingtai-store/src/backend/search_contract.rs`（`HitExplain` 的 rustdoc：`recency_boost` 缺失的条件从「从未访问」改成「锚点缺失」）
- Test: `crates/lingtai-search/src/engine.rs`（测试模块内新增用例）

**Interfaces:**
- Produces: `fn recency_anchor_days_ago(m: &Memory, now: chrono::DateTime<chrono::Utc>) -> Option<f64>`——锚点 = `last_accessed_at`、`created_at`、`modified_at` 三个 RFC3339 串里可解析者的最晚者；都不可解析 → `None`；天数为 `now` 与锚点各自取整到秒后的秒差 / 86_400（与现有的毫秒差 / 86_400_000 数值相等——精确平局不被毫秒差打破）。
- Consumes: `crate::vector::SearchWeights`（不动）、`crate::vector::recency_boost`（不动）。

- [ ] **Step 1: 写红测** `recency_anchor_takes_latest_of_access_creation_and_modification`：`now = 2026-12-20T00:00:00Z`、`w_r = 0.1`、`τ = 30`、`w_c = 0`——
  - 只有创建 / 修改时间（`2026-12-20T00:00:00Z`，访问为 None）→ `boost == Some(0.1)`（改前是 `None`——红点）；
  - 访问晚于修改（修改 12-01、访问 12-10）→ boost 等于按 10 天算的值（`0.1·exp(−10/30)`）；
  - 修改晚于访问（访问 12-01、修改 12-10）→ boost 等于按 10 天算的值；
  - 三个都不可解析 → `None`；
  - recency 因子关（`w_r = 0`）→ `None`（既有行为）。
  另一条 `recency_anchor_days_ago_hand_computed`：三个都在时取最晚；访问不可解析、创建 / 修改可解析 → 用它们；与既有算法（访问时刻的毫秒差 / 86_400_000）在只有访问时刻可解析时逐位相等。
- [ ] **Step 2: 跑红** `cargo test -p lingtai-search recency_anchor`。
- [ ] **Step 3: 实现**。
- [ ] **Step 4: 跑绿**；`cargo test -p lingtai-search` 全绿（既有 `weight_parts_second_granularity_stable` 不动）。
- [ ] **Step 5: 提交** `fix(search): recency 锚点取最近访问、创建、修改里最晚的一个——新行与最近被命中的行同权起步`
- [ ] **Step 6: A/B 行为门**（控制者；规则预登记在规格 §四 第 2 条；臂在 Task 1 的二进制与本任务二进制上各建一次；读数记进规格 §六）。

### Task 3: REST 检索回表两处改静默读（控制者内联实现）

**Files:**
- Modify: `crates/lingtai-server/src/api/search.rs`（取行循环抽成一个自由函数 `hit_rows`，两个分支各自整形；文件内新增测试模块）
- Test: `crates/lingtai-server/src/api/search.rs` 文件内新增 `#[cfg(test)] mod tests`（api 目录的既有惯例是文件内联测试模块——`memories.rs:1601`、`transcripts.rs:542` 等）

**Interfaces:**
- Produces: `pub(crate) async fn hit_rows<'a>(lt: &Lingtai, hits: &'a [SearchHit]) -> anyhow::Result<Vec<(&'a SearchHit, lingtai_types::model::Memory)>>`——逐命中走存储层静默读 `lt.store.get_memory_quiet`，行不在场跳过（与现状同），顺序同 `hits`。
- Consumes: `crate::api::to_dto`（search.rs 里经 `super::to_dto` 引入；不动）、`StoreBackend::get_memory_quiet`（批 N 八级已在）。`SearchHit` 是 `lingtai_store::backend::SearchHit`（search.rs 经 `lingtai_search::index::SearchHit` 用到；字段 `id` / `score` / `snippet` / `explain: Option<HitExplain>` / `sources`）。
- 两个分支的整形留在 handler 里：无 explain 分支 `dtos.push(to_dto(&m))`；explain 分支 `serde_json::to_value(to_dto(&m))` 后按 `h.explain` 并入 `explain` 键——应答形状不变。

- [ ] **Step 1: 写红测**（search.rs 的测试模块）
  - `hit_rows_backfill_is_a_quiet_read`：临时 SQLite 库落一行 active 记忆（`last_accessed_at` 为空）→ 造一条指向它的 `SearchHit`（`score: 0.0`、`snippet` 空、`explain: None`、`sources` 空）→ `hit_rows` 返回 1 条、id 相符，且 `lt.store.get_memory_quiet(id).last_accessed_at == None`；指向不存在的 id → 空集；两条命中（一条在场、一条不在场）→ 只回在场那条、顺序保持。
  - `search_handler_backfill_goes_through_hit_rows`：`include_str!("search.rs")` 里不出现 `lt.get(&h.id)`（两处回表都经 `hit_rows`——逐调用位守卫，与 `static/` 的源码标记断言同款）。
- [ ] **Step 2: 跑红** `cargo test -p lingtai-server --lib api::search::tests`（函数不存在；源码标记断言在改之前是红的——两处 `lt.get(&h.id)` 还在）。
- [ ] **Step 3: 实现**。
- [ ] **Step 4: 跑绿**；`cargo test -p lingtai-server --lib` 与检索相关的既有集成用例（`cargo test -p lingtai-server --test search` 等，按实际文件名）全绿。
- [ ] **Step 5: 提交** `fix(server): REST 检索回表改静默读——命中行的访问时刻只由引擎的命中回写写`

### Task 4: 保留期「被引用豁免」按属主绑定（派实现者，sonnet）

**Files:**
- Modify: `crates/lingtai-types/src/pointer.rs`（新增 `scope_of_owner`、`owner_of_scope_with_default`）
- Modify: `crates/lingtai-dream/src/common.rs`（两个同名函数改转调，签名与可见性不变）
- Modify: `crates/lingtai-store/src/backend/trait_def.rs`（两方法加 `default_user: &str`；rustdoc 补属主绑定）
- Modify: `crates/lingtai-store/src/views.rs`（窄视图转发）
- Modify: `crates/lingtai-store/src/sqlite/compliance.rs`、`crates/lingtai-store/src/pg/compliance.rs`（候选谓词）
- Modify: `crates/lingtai-store/src/sqlite/backend_bridge.rs`、`crates/lingtai-store/src/pg/backend_bridge.rs`（桥接转发）
- Modify: `crates/lingtai-server/src/retention_sched.rs`、`crates/lingtai-server/src/run.rs`（传 `cfg.dream.default_user`）
- Modify（测试转发桥与调用位）: `crates/lingtai-memory/tests/hybrid.rs`、`crates/lingtai-mcp/tests/direct.rs`、`crates/lingtai-graph/tests/graph_hits.rs`、`crates/lingtai-store/src/sqlite/tests/export_purge.rs`、`crates/lingtai-store/src/pg/` 下的保留期单测
- Test: `crates/lingtai-store/src/dual_tests/compliance.rs`（新增矩阵用例；既有两处调用位补 `"default"`）

**Interfaces:**
- Produces（types）:
  ```rust
  /// owner → 落库 scope：`"default"`（未鉴权 / 单 token 部署的恒定 owner）→
  /// `personal:<default_user>`；具名 owner → `personal:<owner>`。dream 落库与
  /// 保留期豁免的属主绑定共用的单源（[`owner_of_scope_with_default`] 的逆）。
  pub fn scope_of_owner(owner: &str, default_user: &str) -> String {
      if owner == DEFAULT_OWNER {
          format!("personal:{default_user}")
      } else {
          format!("personal:{owner}")
      }
  }

  /// [`scope_of_owner`] 的逆：`personal:<user>[:<project>]` 取首段 user；首段 ==
  /// `default_user` → owner `"default"`，否则自映射；非 personal scope / 空首段 → None。
  pub fn owner_of_scope_with_default(scope: &str, default_user: &str) -> Option<String> {
      let user = scope
          .strip_prefix("personal:")?
          .split(':')
          .next()
          .filter(|u| !u.is_empty())?;
      Some(if user == default_user {
          DEFAULT_OWNER.to_string()
      } else {
          user.to_string()
      })
  }
  ```
- Produces（契约，两方法都不写缺省实现）:
  ```rust
  async fn purge_expired_transcripts_ids(
      &self,
      retention_days: u32,
      batch: u32,
      now_rfc3339: &str,
      default_user: &str,
  ) -> anyhow::Result<Vec<String>>;

  async fn count_expired_transcripts(
      &self,
      retention_days: u32,
      now_rfc3339: &str,
      default_user: &str,
  ) -> anyhow::Result<u64>;
  ```
- Produces（SQLite 候选谓词；`owner_bind` 是「信任态 owner」参数的序号，`owner_bind + 1` 是 `default_user` 的序号；SQL 文本里没有花括号，可用 `format!` 拼）:
  ```text
        AND NOT EXISTS (
          SELECT 1 FROM memories m
          WHERE m.status = 'active'
            AND substr(m.scope, 1, 9) = 'personal:'
            AND (substr(m.scope, 10) = CASE WHEN t.owner = ?{owner_bind} THEN ?{owner_bind + 1} ELSE t.owner END
                 OR substr(m.scope, 10, length(CASE WHEN t.owner = ?{owner_bind} THEN ?{owner_bind + 1} ELSE t.owner END) + 1)
                    = CASE WHEN t.owner = ?{owner_bind} THEN ?{owner_bind + 1} ELSE t.owner END || ':')
            AND EXISTS (
              SELECT 1 FROM json_each(m.sources) je
              WHERE substr(je.value, 1, 5) = 'lt:t:'
                AND (instr(je.value, t.id) > 0
                     OR instr(je.value, ':' || t.session_id || ':') > 0)
            )
        )
  ```
  `purge_expired_transcripts_ids` 绑定序：`?1` cutoff、`?2` now、`?3` batch、`?4` `lingtai_types::DEFAULT_OWNER`、`?5` `default_user` → `owner_bind = 4`；`count_expired_transcripts` 绑定序：`?1` cutoff、`?2` `DEFAULT_OWNER`、`?3` `default_user` → `owner_bind = 2`。（乱序显式编号 + 按位绑定在 SQLite 上已探针验证。）
- Produces（PG 候选谓词，同形；`{trust}` / `{trust + 1}` 是 `$n` 的序号）:
  ```text
     AND substr(m.scope, 1, 9) = 'personal:'
     AND (substr(m.scope, 10) = CASE WHEN t.owner = ${trust} THEN ${trust + 1} ELSE t.owner END
          OR substr(m.scope, 10, length(CASE WHEN t.owner = ${trust} THEN ${trust + 1} ELSE t.owner END) + 1)
             = CASE WHEN t.owner = ${trust} THEN ${trust + 1} ELSE t.owner END || ':')
  ```
  放在既有 `WHERE m.status = 'active'` 之后、`AND EXISTS (jsonb_array_elements_text …)` 之前。PG 绑定序：purge = cutoff `$1`、now `$2`、batch `$3`、`DEFAULT_OWNER` `$4`、`default_user` `$5`（`trust = 4`）；count = cutoff `$1`、`DEFAULT_OWNER` `$2`、`default_user` `$3`（`trust = 2`）。两处 `sqlx::query` 的 `.bind(...)` 顺序与序号一一对应。
- Consumes: 服务端 `cfg.dream.default_user`（`crates/lingtai-server/src/config.rs` 的 `DreamCfg::default_user`）；`pub fn spawn_retention_scheduler(state: AppState, cfg: &TranscriptsCfg) -> tokio::task::JoinHandle<()>` 加第三个参数 `default_user: &str`（`RetentionLoop` 随之多一个 `default_user: String` 字段），`run.rs:719` 的调用位传 `&cfg.dream.default_user`。
- 夹具助手（`lingtai_store::test_support`）：`nt(session_id, content)` → owner `default` 的转录；`nt_owner(owner, session_id, content)` → 指定 owner；`nm_scope(body, scope)` → 指定 scope 的 `NewMemory`；过期时间用 `upsert_transcript_tristate_timed(&nt, Some("2026-10-19T00:00:00Z"))` 给。

- [ ] **Step 1: 写红测（dual test，新用例）** `retention_exemption_binds_to_transcript_owner_across_backends`——七条过期行（`at = 2026-10-19T00:00:00Z`；造行序 = ULID 时序，2ms 间隔），每条只被一行 active 记忆按内容寻址指针 `lt:t:mac1:<session>:0123456789abcdef` 引用：
  | 行 | 转录 owner | session | 引用行的 scope | `default_user = "default"` 时 |
  |---|---|---|---|---|
  | 0 | default | s-own | `personal:default` | 豁免 |
  | 1 | default | s-sub | `personal:default:proj`（三段） | 豁免 |
  | 2 | default | s-other | `personal:bob` | 清 |
  | 3 | default | s-proj | `project:default` | 清 |
  | 4 | alice | s-alice | `personal:alice` | 豁免 |
  | 5 | default | s-prefix | `personal:defaultx`（前缀包含） | 清 |
  | 6 | bob | s-under | `personal:bob`（只验 `_` 不当通配：另有 `personal:bXb` 行不引用任何行，不在表内） | 豁免 |

  水位：`enc:o:default` = 最后一条 default owner 的行 id、`enc:o:alice` = 第 4 行 id、`enc:o:bob` = 第 6 行 id（排除「未提炼」豁免的干扰）。第一阶段 `count_expired_transcripts(30, now, "default") == 3`、`purge_expired_transcripts_ids(30, 100, now, "default")` 长度 3，逐行断言 `purged_at` / `content` 与表一致。第二阶段（同一库接着跑）：`purge_expired_transcripts_ids(30, 100, now, "dan")` 长度 2（第 0、1 行——owner `default` 现在映射到 `personal:dan`，它们的引用行不再算数），第 4、6 行仍豁免。
- [ ] **Step 2: 跑红** `cargo test -p lingtai-store --lib dual_tests::compliance::retention_exemption_binds -- --nocapture`（函数签名编译错 = 红；补上参数后再跑，第 2、3、5 行被豁免 = 断言红）。
- [ ] **Step 3: 实现** types → dream 转调 → 契约与窄视图 → 两后端谓词与桥接 → 服务端 → 三处测试转发桥与其余调用位。
- [ ] **Step 4: 跑绿**：`cargo test -p lingtai-store --lib`（dual tests 的 PG 臂需要 `LINGTAI_TEST_PG_DSN` 与 `LINGTAI_TEST_PGSEARCH_DSN`，由控制者在派单时给出 source 的 env 文件）、`cargo test -p lingtai-memory --test hybrid`、`cargo test -p lingtai-mcp --test direct`、`cargo test -p lingtai-graph --test graph_hits`、`cargo test -p lingtai-server --lib`、`cargo clippy -p lingtai-store -p lingtai-types -p lingtai-dream -p lingtai-server --all-targets -- -D warnings`、`cargo fmt --all -- --check`。
- [ ] **Step 5: 提交** `fix(store): 保留期「被引用豁免」按属主绑定——引用行须落在转录属主自己的 scope 族`

### Task 5: 文档两语（控制者用替换脚本落，逐锚点恰好命中一次）

**Files:**
- Modify: `docs/architecture.md`、`docs/architecture.zh-CN.md`（排序公式的 Δdays 定义与 recency 定性；保留期豁免的描述；§10「谁写 `last_accessed_at`」一条里去掉 REST 检索回表的冗余读、补「回表静默」）
- Modify: `docs/api.md`、`docs/api.zh-CN.md`（`/api/search` 条目：命中行的访问时刻由引擎命中回写）
- Modify: `docs/configuration.md`、`docs/configuration.zh-CN.md`（`search.recency_weight` 一行：recency 锚点 = 最近访问与创建时间的较晚者）
- Modify: `docs/testing.md`、`docs/testing.zh-CN.md`（§1.4 补 `LINGTAI_EVAL_RETRIEVAL_DUMP`；§2 新小节记本批 A/B 读数；全量标准校准句）
- Modify: `docs/deployment.md`、`docs/deployment.zh-CN.md`（保留期豁免口径，若该处有描述）
- Modify: `docs/frozen-contracts.md`、`docs/frozen-contracts.zh-CN.md`（第 18 条：recency 锚点、检索回表静默读、保留期豁免按属主绑定）
- Modify: `docs/specs/README.md`（新规格行）、`docs/milestones.md`、`docs/milestones.zh-CN.md`（新行）

- [ ] **Step 1: 逐处对码**（现有文案的事实锚点：行号与原文），写替换脚本、干跑。
- [ ] **Step 2: 落盘后逐字节核对**（新文 == 片段、旧文零残留、无制表符）再提交 `docs: recency 定稿 + 检索回表静默读 + 保留期豁免按属主绑定——架构 / API / 配置 / 测试 / 部署 / 冻结契约两语随动`

### Task 6: 门与收口（控制者）

- [ ] 变异核验（独立检出 + 独立缓存）：M1 锚点只看创建时间；M2 锚点只看访问时刻（回退）；M3 `hit_rows` 改回 `lt.get`（响读）；M4 explain 分支绕过 `hit_rows` 直接 `lt.get(&h.id)`（逐调用位——由源码标记断言杀）；M4b 无 explain 分支同样绕过；M5 SQLite 谓词去掉属主条件；M6 PG 谓词去掉属主条件；M7 属主条件改成 `LIKE :scope || '%'`（下划线通配陷阱）；M8 信任态 owner 比较对象写成 `default_user`（而不是 `DEFAULT_OWNER`）；M9 `dump_lines` 的 `idx` 从 1 起；M10 落盘口不看环境变量恒写——每条都要有点名用例的 FAILED 行。
- [ ] 尖端全量门 `scripts/test-all.sh`（完成标记 `== test-all EXIT rc=0 ==`；读数 = `^test result:` 行求和 + `Running` 段计数）。
- [ ] ui-verify：`static/`、`ui.rs` / `auth.rs` 的 Web 路由、OAuth 流零 diff 则不跑（记依据）。
- [ ] 收口记档：规格头与 §六、规格索引、里程碑两语、testing 校准句两语。
