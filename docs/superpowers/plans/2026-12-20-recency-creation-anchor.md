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
- Modify: `crates/lingtai-cli/src/cli/commands/eval/metrics.rs`（新增借出字段的 `DumpedCase<'a>`〔derive `serde::Serialize`；`ScoredCase` 本身不动〕与纯函数 `dump_lines`）
- Modify: `crates/lingtai-cli/src/cli/commands/eval/mod.rs`（检索打分循环结束处接落盘；两个落盘口函数 `retrieval_dump_path` / `write_retrieval_dump` 放在 `skip_summary_line` 之后——各带自己的 rustdoc，不插在别的函数的文档块与函数之间）
- Test: `crates/lingtai-cli/src/cli/commands/eval/metrics.rs`（文件内 `dump_tests` 模块：纯函数一条）、`crates/lingtai-cli/src/cli/commands/eval/tests/retrieval_dump.rs`（新：路径解析一条 + 进程内端到端两条〔写文件 / 写失败〕+ 命令行级接线一条；在 `tests/mod.rs` 注册）

**Interfaces:**
- Produces: `pub(super) fn dump_lines(cases: &[ScoredCase]) -> String`——每条用例一行 JSON：`{"idx":<下标>,"subset":"<子集>","gold":[…],"ranked":[…]}`，行间 `\n` 分隔、末尾带 `\n`；空输入 → 空串。
- Produces: 环境变量 `LINGTAI_EVAL_RETRIEVAL_DUMP=<路径>`——设了即把 `dump_lines` 的产物整文件写出（创建 / 截断；写不了就带着路径报错中止，不静默）；不设 = 零漂移（不建文件、报告不变）。

- [ ] **Step 1: 写红测（纯函数）** `dump_lines_one_json_object_per_case_with_idx`：两条用例（子集名、gold、ranked 各不相同）→ 输出恰两行、每行能被 `serde_json` 解析、第 `i` 行的 `idx == i`、`gold` / `ranked` / `subset` 与输入逐项相等；空输入 → `""`。
- [ ] **Step 2: 跑红** `cargo test -p lingtai-cli dump_lines` → 编译错（函数不存在）。
- [ ] **Step 3: 实现** 新增 `DumpedCase<'a> { idx, subset, gold, ranked }`（借出字段、derive `serde::Serialize`——`ScoredCase` 本身不加 derive）；`dump_lines` 用 `serde_json::to_string` 逐条写它（接线见 Step 5）。
- [ ] **Step 4: 跑绿**。
- [ ] **Step 5: 端到端用例**（`eval/tests/retrieval_dump.rs`，进程内——落盘路径作参数传给 `eval_body_sow(..., Some(&path))`，不碰进程环境变量）：路径设了 → 文件行数 == 进打分的查询数、每行 `idx` 连续从 0 起、`ranked` 都非空；路径传 `None` → 路径上没有文件、报告去掉 `latency` 后与设了的那一遍相同。夹具目录用 `tempfile::tempdir()`（目录须先在场——落盘口对写不了的路径响亮报错，这本身是要的行为；首版用 `TempSubdir`〔目录由被测代码建〕而该用例不给 `--data-dir`，ENOENT）。另两条：`dump_lines_one_json_object_per_case_with_idx`（纯函数逐行形状）、`retrieval_dump_path_reads_non_empty_env_value`（未设 / 空串 → None，非空 → 路径）。审查修复回合再补：`retrieval_dump_write_failure_is_loud`（目录不在场 → `Err`，错误链带文件名与那个目录、路径上没有文件）、`retrieval_dump_is_written_by_the_cli_when_env_is_set`（命令行级接线——`std::process::Command::new(cli_exe())` 跑 `eval --suite synth-zh-10 --json --data-dir <临时目录>` 并设环境变量 → 文件 10 行、`idx` 自 0 连续；要真二进制在场，用完整 `cargo test -p lingtai-cli` 跑、勿 `--bin` 缩围）；端到端用例补 `ranked` 非空断言。接线：`execute()` 读 `LINGTAI_EVAL_RETRIEVAL_DUMP` → `retrieval_dump_path` → `eval_body_sow` / `run_eval` / `run_eval_with_bin` 末尾加参 `retrieval_dump: Option<&Path>`，打分循环后 `write_retrieval_dump`（既有调用位 `tests/pipeline.rs`、`tests/wire_e2e.rs` 各补 `None`）。
- [ ] **Step 6: 提交** `feat(eval): 检索逐题明细落盘口——LINGTAI_EVAL_RETRIEVAL_DUMP`

### Task 2: recency 锚点取最近访问、创建、修改里最晚的一个（控制者内联实现；A/B 门在后）

**Files:**
- Modify: `crates/lingtai-search/src/engine.rs`（`weight_parts` 旁新增 `recency_anchor_days_ago`；`weight_parts` 的 recency 输入改走它；两处 rustdoc 改写）
- Modify: `crates/lingtai-search/src/vector.rs`（`recency_boost` 首参的文档：起算点是「recency 锚点」）、`crates/lingtai-store/src/backend/search_contract.rs`（`HitExplain` 的 rustdoc：`recency_boost` 缺失的条件从「从未访问」改成「锚点缺失」）
- Modify（涟漪，实现时清点出来的）: `crates/lingtai-memory/tests/hybrid.rs`——七条用例靠「从未访问 → 无 recency 信号」造对照（`hybrid_recency_boost_ranks_recently_accessed_first_on_equal_rrf`、`hybrid_confidence_weight_ranks_high_confidence_first_on_equal_rrf`、`hybrid_type_weights_combined_with_search_weights_full_identity`、`explain_identity_fused_path`、`explain_degraded_pure_bm25_shape`、`bm25_pure_path_weighted_consistently`、`reweight_metadata_failure_keeps_bm25_order_no_panic`）：对照行的写入时间经新助手 `age_write_times(dir, id, 3650)` 回拨十年（τ = 30 天下加成在 f32 恰为 0.0），断言与意图不变；另加 `explain_recency_missing_when_anchor_unparseable`（三个时间都坏 → `recency_boost` 缺失、恒等式保持）；`crates/lingtai-search/src/engine/engine_stages.rs` 的注释随动。
- Test: `crates/lingtai-search/src/engine/recency_anchor_tests.rs`（新测试模块，`#[cfg(test)] mod recency_anchor_tests;`——两条用例与助手 `anchor_row` / `anchor_now`；engine.rs 内联测试模块会把它顶过生产文件 2000 行硬上限）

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
  - `hit_rows_backfill_is_a_quiet_read`：临时 SQLite 库落一行 active 记忆（`last_accessed_at` 为空）→ 造一条指向它的 `SearchHit`（`score: 0.0`、`snippet` 空、`explain: None`、`sources` 空）→ `hit_rows` 返回 1 条、id 相符，且 `lt.store.get_memory_quiet(id).last_accessed_at == None`；指向不存在的 id → 空集；两条命中（一条在场、一条不在场）→ 只回在场那条、顺序保持。实现首版漏了「全部不在场 → 空集」这条断言（审查 Minor），修复回合补上。
  - `search_handler_backfill_goes_through_hit_rows`：`include_str!("search.rs")` 里不出现 `lt.get(&h.id)`（两处回表都经 `hit_rows`——逐调用位守卫，与 `static/` 的源码标记断言同款）。
- [ ] **Step 2: 跑红** `cargo test -p lingtai-server --lib api::search::tests`（函数不存在；源码标记断言在改之前是红的——两处 `lt.get(&h.id)` 还在）。
- [ ] **Step 3: 实现**。
- [ ] **Step 4: 跑绿**；`cargo test -p lingtai-server --lib` 与检索相关的既有集成用例（`cargo test -p lingtai-server --test search` 等，按实际文件名）全绿。
- [ ] **Step 5: 提交** `fix(server): REST 检索回表改静默读——命中行的访问时刻只由引擎的命中回写写`

### Task 4: 保留期「被引用豁免」按属主绑定（控制者内联实现；Ruling R-9-2 修订）

**Files:**
- Modify: `crates/lingtai-types/src/pointer.rs`（新增 `scope_of_owner`、`owner_of_scope_with_default` 与一条往返单测；顶部补 `use crate::DEFAULT_OWNER;`）
- Modify: `crates/lingtai-dream/src/common.rs`（两个同名函数改转调，签名与可见性不变）
- Modify: `crates/lingtai-store/src/backend/trait_def.rs`（两方法加 `default_user: &str`；rustdoc 补属主绑定）
- Modify: `crates/lingtai-store/src/views.rs`（窄视图转发）
- Modify: `crates/lingtai-store/src/sqlite/compliance.rs`（候选谓词常量改成函数 `retention_candidates(owner_bind)`，两个调用位加绑定）
- Modify: `crates/lingtai-store/src/pg/compliance.rs`（候选谓词常量改成函数 `retention_candidates_where(trust)`，两个调用位加绑定）
- Modify: `crates/lingtai-store/src/sqlite/backend_bridge.rs`、`crates/lingtai-store/src/pg/backend_bridge.rs`（桥接转发）
- Modify: `crates/lingtai-server/src/retention_sched.rs`、`crates/lingtai-server/src/run.rs`（传 `cfg.dream.default_user`）
- Modify（测试转发桥三处）: `crates/lingtai-memory/tests/hybrid.rs`（`TouchFail`）、`crates/lingtai-mcp/tests/direct.rs`（`TraceFail` 与 `:807` 的调用位）、`crates/lingtai-graph/tests/graph_hits.rs`（`TouchFail`）
- Modify（既有调用位补 `"default"`）: `crates/lingtai-store/src/dual_tests/compliance.rs`（七处：`count` 两处、`purge` 五处）、`crates/lingtai-store/src/sqlite/tests/export_purge.rs`（十处）
- Test: `crates/lingtai-store/src/dual_tests/compliance.rs`（新增矩阵用例）、`crates/lingtai-types/src/pointer.rs`（单测）

**Interfaces:**
- Produces（types；`pointer.rs` 顶部的导入块变成 `use crate::DEFAULT_OWNER;` + 既有的 `use crate::model::TranscriptRecord;`）:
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
  单测（放进 `pointer.rs` 既有的 `mod tests`）:
  ```rust
  /// owner → scope → owner 往返：信任态 owner 随 `default_user` 落库又折回
  /// `"default"`，具名 owner 自映射；三段子 scope 取首段。
  #[test]
  fn scope_of_owner_round_trips_with_default_user() {
      let cases = [
          ("default", "default", "personal:default"),
          ("default", "dan", "personal:dan"),
          ("alice", "dan", "personal:alice"),
          ("b_ob", "default", "personal:b_ob"),
      ];
      for (owner, default_user, scope) in cases {
          assert_eq!(scope_of_owner(owner, default_user), scope);
          assert_eq!(
              owner_of_scope_with_default(scope, default_user).as_deref(),
              Some(owner)
          );
          assert_eq!(
              owner_of_scope_with_default(&format!("{scope}:proj"), default_user).as_deref(),
              Some(owner),
              "三段子 scope 取首段 owner"
          );
      }
      assert_eq!(owner_of_scope_with_default("team:dan", "dan"), None);
      assert_eq!(owner_of_scope_with_default("personal::proj", "dan"), None);
  }
  ```
- Produces（dream；两个函数体改成转调，rustdoc 末行注明「实现是 [`lingtai_types::pointer`] 的单源转调」）:
  ```rust
  pub fn scope_of_owner(owner: &str, default_user: &str) -> String {
      lingtai_types::pointer::scope_of_owner(owner, default_user)
  }

  pub fn owner_of_scope_str(scope: &str, default_user: &str) -> Option<String> {
      lingtai_types::pointer::owner_of_scope_with_default(scope, default_user)
  }
  ```
- Produces（契约，两方法都不写缺省实现；rustdoc 的「被引用豁免」一条补「引用行须落在转录属主自己的库——`scope_of_owner(t.owner, default_user)` 或其三段子 scope」）:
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
- Produces（SQLite：常量 `RETENTION_CANDIDATES` 改成关联函数；`owner_bind` 是「信任态 owner」参数的 `?N` 序号，`owner_bind + 1` 是 `default_user` 的序号。既有 rustdoc 的属主豁免一条之后补属主绑定一句，文件内指向 `[`Self::RETENTION_CANDIDATES`]` 的链接改成新名字）:
  ```rust
  fn retention_candidates(owner_bind: usize) -> String {
      format!(
          "
      SELECT t.id FROM transcripts t
      WHERE t.purged_at IS NULL AND t.at < ?1
        AND t.id <= COALESCE(
          (SELECT s.value FROM dream_state s WHERE s.key = 'enc:o:' || t.owner),
          '')
        AND NOT EXISTS (
          SELECT 1 FROM memories m
          WHERE m.status = 'active'
            AND substr(m.scope, 1, 9) = 'personal:'
            AND (substr(m.scope, 10) = CASE WHEN t.owner = ?{0} THEN ?{1} ELSE t.owner END
                 OR substr(m.scope, 10, length(CASE WHEN t.owner = ?{0} THEN ?{1} ELSE t.owner END) + 1)
                    = CASE WHEN t.owner = ?{0} THEN ?{1} ELSE t.owner END || ':')
            AND EXISTS (
              SELECT 1 FROM json_each(m.sources) je
              WHERE substr(je.value, 1, 5) = 'lt:t:'
                AND (instr(je.value, t.id) > 0
                     OR instr(je.value, ':' || t.session_id || ':') > 0)
            )
        )",
          owner_bind,
          owner_bind + 1
      )
  }
  ```
  调用位：`purge_expired_transcripts_ids` 多一个参数 `default_user: &str`，语句里的 `Self::RETENTION_CANDIDATES` 换成 `Self::retention_candidates(4)`，绑定 `params![cutoff, now_rfc3339, batch, lingtai_types::DEFAULT_OWNER, default_user]`；`count_expired_transcripts` 同样多参数，`Self::retention_candidates(2)`，绑定 `params![cutoff, lingtai_types::DEFAULT_OWNER, default_user]`。
- Produces（PG：模块级常量 `RETENTION_CANDIDATES_WHERE` 改成模块级函数；`trust` 是 `$n` 序号，purge 传 4、count 传 2；rustdoc 同步补属主绑定一句）:
  ```rust
  fn retention_candidates_where(trust: usize) -> String {
      format!(
          "t.purged_at IS NULL AND t.at < $1
     AND t.id <= COALESCE(
       (SELECT s.value FROM dream_state s
        WHERE s.key = 'enc:o:' || t.owner),
       '')
     AND NOT EXISTS (
       SELECT 1 FROM memories m
       WHERE m.status = 'active'
         AND substr(m.scope, 1, 9) = 'personal:'
         AND (substr(m.scope, 10) = CASE WHEN t.owner = ${trust} THEN ${} ELSE t.owner END
              OR substr(m.scope, 10, length(CASE WHEN t.owner = ${trust} THEN ${} ELSE t.owner END) + 1)
                 = CASE WHEN t.owner = ${trust} THEN ${} ELSE t.owner END || ':')
         AND EXISTS (
           SELECT 1 FROM jsonb_array_elements_text(m.sources) AS je(val)
           WHERE starts_with(je.val, 'lt:t:')
             AND (strpos(je.val, t.id) > 0
                  OR strpos(je.val, ':' || t.session_id || ':') > 0)
         )
     )",
          trust + 1,
          trust + 1,
          trust + 1
      )
  }
  ```
  调用位：两处 `{RETENTION_CANDIDATES_WHERE}` 换成 `{}` + `retention_candidates_where(4)` / `(2)`；`.bind(i64::from(batch))` 之后补 `.bind(lingtai_types::DEFAULT_OWNER).bind(default_user)`，count 的 `.bind(cutoff_dt)` 之后同样补两个绑定。
- Consumes: 服务端 `cfg.dream.default_user`（`crates/lingtai-server/src/config.rs` 的 `DreamCfg::default_user`）；`pub fn spawn_retention_scheduler(state: AppState, cfg: &TranscriptsCfg, default_user: &str) -> tokio::task::JoinHandle<()>`（`RetentionLoop` 多一个 `default_user: String` 字段，`tick` 多一个 `default_user: &str` 参数），`run.rs:719` 的调用位传 `&cfg.dream.default_user`。
- 夹具助手（`lingtai_store::test_support`，dual test 文件经 `use super::harness::*;` 已在域内）：`nt_owner(owner, session_id, content)`、`nm_scope(body, scope)`（`status` 缺省 Pending——引用行要显式置 `Active`）、`harness()`（`cases` = sqlite + 可选 pg）、`b.set_dream_state(key, value)`、`b.upsert_transcript_tristate_timed(&nt, Some(at))`、`b.get_transcript(id)`。

- [ ] **Step 1: 写红测**（追加在 `crates/lingtai-store/src/dual_tests/compliance.rs` 文件末尾；与 types 的往返单测一起落）
  ```rust
  /// 保留期「被引用豁免」按属主绑定（双后端逐断言等价）：引用行必须落在
  /// 转录属主自己的库——`scope_of_owner(t.owner, default_user)` 或其三段
  /// 子 scope。改前任何 scope 的 active 引用都能豁免任何 owner 的转录。
  /// 第二阶段同一库换 `default_user = "dan"`：owner `"default"` 的转录不再被
  /// `personal:default` 族豁免；第三阶段是它的正向对照——`personal:dan` 里的
  /// 引用豁免 owner `"default"` 的新转录，换回 `"default"` 就不豁免。
  #[tokio::test]
  async fn retention_exemption_binds_to_transcript_owner_across_backends() {
      let h = harness().await;
      for (name, b) in &h.cases {
          // (转录 owner, session, 引用行 scope, default_user = "default" 时豁免)
          let table: [(&str, &str, &str, bool); 9] = [
              ("default", "s-own", "personal:default", true),
              ("default", "s-sub", "personal:default:proj", true),
              ("default", "s-other", "personal:bob", false),
              ("default", "s-proj", "project:default", false),
              ("default", "s-team", "team:default", false),
              ("alice", "s-alice", "personal:alice", true),
              ("default", "s-prefix", "personal:defaultx", false),
              ("b_ob", "s-literal", "personal:b_ob", true),
              ("b_ob", "sXwild", "personal:bXob", false),
          ];
          // 造行序 = ULID 时序（2ms 间隔——水位比较依赖 id 序 = 生成序）
          let mut ids = Vec::new();
          for (i, (owner, sess, _, _)) in table.iter().enumerate() {
              ids.push(
                  b.upsert_transcript_tristate_timed(
                      &nt_owner(owner, sess, &format!("内容{i}")),
                      Some("2026-10-19T00:00:00Z"),
                  )
                  .await
                  .unwrap()
                  .record
                  .id,
              );
              std::thread::sleep(std::time::Duration::from_millis(2));
          }
          for (i, (_, sess, scope, _)) in table.iter().enumerate() {
              let mut m = nm_scope(&format!("引用{i}"), scope);
              m.status = MemoryStatus::Active;
              m.sources = vec![format!("lt:t:mac1:{sess}:0123456789abcdef")];
              b.add_memory(&m).await.unwrap();
          }
          // 水位盖过每个 owner 的最后一条行（已提炼——排除「未提炼」豁免的干扰）
          for owner in ["default", "alice", "b_ob"] {
              let last = table.iter().rposition(|(o, _, _, _)| *o == owner).unwrap();
              b.set_dream_state(&format!("enc:o:{owner}"), &ids[last])
                  .await
                  .unwrap();
          }

          // 第一阶段：default_user = "default"
          let now = "2026-11-28T12:00:00.000000000Z";
          assert_eq!(
              b.count_expired_transcripts(30, now, "default")
                  .await
                  .unwrap(),
              5,
              "{name}：预警口径——他人库 / 非 personal / 前缀包含 / 下划线通配对照的引用不豁免"
          );
          let purged = b
              .purge_expired_transcripts_ids(30, 100, now, "default")
              .await
              .unwrap();
          assert_eq!(purged.len(), 5, "{name}：清理口径同预警");
          let purged: std::collections::HashSet<&str> = purged.iter().map(String::as_str).collect();
          for (i, (_, _, scope, exempt)) in table.iter().enumerate() {
              let row = b.get_transcript(&ids[i]).await.unwrap().unwrap();
              assert_eq!(
                  purged.contains(ids[i].as_str()),
                  !*exempt,
                  "{name}：第 {i} 行（{scope}）"
              );
              if *exempt {
                  assert!(
                      row.purged_at.is_none() && !row.content.is_empty(),
                      "{name}：第 {i} 行豁免"
                  );
              } else {
                  assert!(
                      row.purged_at.is_some() && row.content.is_empty(),
                      "{name}：第 {i} 行被清"
                  );
              }
          }

          // 第二阶段：同一库换 default_user = "dan"——owner "default" 的转录
          // 只被 personal:dan 族豁免：第 0、1 行的引用行不再算数
          let purged = b
              .purge_expired_transcripts_ids(30, 100, now, "dan")
              .await
              .unwrap();
          assert_eq!(purged.len(), 2, "{name}：第二阶段只清 owner default 的两条");
          assert!(
              purged.contains(&ids[0]) && purged.contains(&ids[1]),
              "{name}：被清的是第 0、1 行：{purged:?}"
          );
          for i in [5usize, 7] {
              let row = b.get_transcript(&ids[i]).await.unwrap().unwrap();
              assert!(
                  row.purged_at.is_none() && !row.content.is_empty(),
                  "{name}：第二阶段第 {i} 行（具名 owner）仍豁免"
              );
          }
          assert_eq!(
              b.purge_expired_transcripts_ids(30, 100, now, "dan")
                  .await
                  .unwrap()
                  .len(),
              0,
              "{name}：幂等"
          );
          assert_eq!(
              b.count_expired_transcripts(30, now, "dan").await.unwrap(),
              0
          );

          // 第三阶段：新落一条 owner "default" 的过期转录，引用行在
          // personal:dan（水位抬到它）——default_user = "dan" 时豁免
          std::thread::sleep(std::time::Duration::from_millis(2));
          let dan = b
              .upsert_transcript_tristate_timed(
                  &nt_owner("default", "s-dan", "内容dan"),
                  Some("2026-10-19T00:00:00Z"),
              )
              .await
              .unwrap()
              .record
              .id;
          let mut m = nm_scope("引用dan", "personal:dan");
          m.status = MemoryStatus::Active;
          m.sources = vec!["lt:t:mac1:s-dan:0123456789abcdef".to_string()];
          b.add_memory(&m).await.unwrap();
          b.set_dream_state("enc:o:default", &dan).await.unwrap();
          assert_eq!(
              b.count_expired_transcripts(30, now, "dan").await.unwrap(),
              0,
              "{name}：第三阶段——personal:dan 的引用豁免 owner default 的转录"
          );
          assert_eq!(
              b.purge_expired_transcripts_ids(30, 100, now, "dan")
                  .await
                  .unwrap()
                  .len(),
              0,
              "{name}：第三阶段清理口径同预警"
          );
          assert_eq!(
              b.count_expired_transcripts(30, now, "default")
                  .await
                  .unwrap(),
              1,
              "{name}：第三阶段——default_user = \"default\" 时 personal:dan 是他人的库，不豁免"
          );
      }
  }
  ```
  行表怎么读：第 0、1 行是同属主的两段 / 三段 scope（豁免）；第 2 行他人库、第 3、4 行非 personal scope、第 6 行前缀包含（`personal:defaultx`）都不豁免；第 5 行是具名 owner（豁免）；第 7、8 行验 owner 里的 `_` 按字面——`personal:b_ob` 豁免、`personal:bXob` 不豁免（LIKE 写法下模式 `personal:b_ob%` 会通配命中后者；对照行的用户段必须与模式等长——首版写成 `bXb`，三个字符对四个字符的模式 LIKE 也不配，对照空转，审查 Important）。第三阶段是信任态映射的正向对照：`personal:dan` 里的引用豁免 owner `default` 的新转录，换回 `default_user = "default"` 就不豁免。
- [ ] **Step 2: 跑红** `cargo test -p lingtai-store --lib dual_tests::compliance::retention_exemption_binds -- --nocapture`（PG 臂要先 `source` 含两路 DSN 的 env 文件）——先因签名编译红（E0061）；契约与调用位补上参数、谓词未改时再跑：九行全被引用豁免，`count` 得 0 对 5 的断言红。
- [ ] **Step 3: 实现** types（两个函数 + 单测）→ dream 转调 → 契约与窄视图 → 两后端谓词与桥接 → 服务端 → 三处测试转发桥与其余调用位。
- [ ] **Step 4: 跑绿**：`cargo test -p lingtai-types`、`cargo test -p lingtai-dream`、`cargo test -p lingtai-store --lib`（`export_purge.rs` 是 lib 内联测试模块，含在内）、`cargo test -p lingtai-memory --test hybrid`、`cargo test -p lingtai-mcp --test direct`、`cargo test -p lingtai-graph --test graph_hits`、`cargo test -p lingtai-server --lib`、`cargo clippy -p lingtai-types -p lingtai-dream -p lingtai-store -p lingtai-memory -p lingtai-mcp -p lingtai-graph -p lingtai-server --all-targets -- -D warnings`、`cargo fmt --all -- --check`。
- [ ] **Step 5: 提交** `fix(store): 保留期「被引用豁免」按属主绑定——引用行须落在转录属主自己的 scope 族`

### Task 5: 文档两语（控制者用替换脚本落，逐锚点恰好命中一次）

**Files:**
- Modify: `docs/architecture.md`、`docs/architecture.zh-CN.md`（排序公式的 Δdays 定义与 recency 定性；保留期豁免的描述；§10「谁写 `last_accessed_at`」一条里去掉 REST 检索回表的冗余读、补「回表静默」）
- Modify: `docs/api.md`、`docs/api.zh-CN.md`（`/api/search` 条目：命中行的访问时刻由引擎命中回写）
- Modify: `docs/configuration.md`、`docs/configuration.zh-CN.md`（`search.recency_weight` 一行：recency 锚点 = 最近访问、创建、修改里可解析的最晚者）
- Modify: `docs/testing.md`、`docs/testing.zh-CN.md`（§1.4 补 `LINGTAI_EVAL_RETRIEVAL_DUMP`；§1.5 每臂副本铁律补「锚点也读写入时刻」的做法；§2.6 的检索不稳定机理段补 2026-12-20 更新——任务 2 审查的跨任务面提示，对码时补进本清单；§2 新小节记本批 A/B 读数；全量标准校准句）
- Modify: `docs/deployment.md`、`docs/deployment.zh-CN.md`（保留期豁免口径，若该处有描述）
- Modify: `docs/frozen-contracts.md`、`docs/frozen-contracts.zh-CN.md`（第 18 条：recency 锚点、检索回表静默读、保留期豁免按属主绑定）
- Modify: `docs/specs/README.md`（新规格行）、`docs/milestones.md`、`docs/milestones.zh-CN.md`（新行）

- [ ] **Step 1: 逐处对码**（现有文案的事实锚点：行号与原文），写替换脚本、干跑。
- [ ] **Step 2: 落盘后逐字节核对**（新文 == 片段、旧文零残留、无制表符）再提交 `docs: recency 定稿 + 检索回表静默读 + 保留期豁免按属主绑定——架构 / API / 配置 / 测试 / 部署 / 冻结契约两语随动`

### Task 6: 门与收口（控制者）

- [ ] 变异核验（独立检出 + 独立缓存）：M1 锚点只看创建时间；M2 锚点只看访问时刻（回退）；M3 `hit_rows` 改回 `lt.get`（响读）；M4 explain 分支绕过 `hit_rows` 直接 `lt.get(&h.id)`（逐调用位——由源码标记断言杀）；M4b 无 explain 分支同样绕过；M5 SQLite 谓词去掉属主条件；M6 PG 谓词去掉属主条件；M7 属主条件改成 `LIKE :scope || '%'`（下划线通配陷阱）；M8 信任态 owner 比较对象写成 `default_user`（而不是 `DEFAULT_OWNER`）；M9 `dump_lines` 的 `idx` 从 1 起；M10 落盘口的路径解析不再判空；M10b `execute()` 里把环境变量读到的路径丢掉（恒不写——命令行级接线用例杀）；M11 保留期属主条件去掉三段子 scope 的冒号后继支（只认两段精确相等）；审查修复回合追加：M3b `hit_rows` 遇行不在场改成报错、M7b 等值支改成 `LIKE`（owner 里的 `_` 成通配——行表第 8 行杀）、M12 锚点取最早而不是最晚、M13 写失败被吞、M14 落盘的 `ranked` 恒空——每条都要有点名用例的 FAILED 行（判决脚本按全路径用例名匹配，另记杀点断言消息）。
- [ ] 尖端全量门 `scripts/test-all.sh`（完成标记 `== test-all EXIT rc=0 ==`；读数 = `^test result:` 行求和 + `Running` 段计数）。
- [ ] ui-verify：`static/`、`ui.rs` / `auth.rs` 的 Web 路由、OAuth 流零 diff 则不跑（记依据）。
- [ ] 收口记档：规格头与 §六、规格索引、里程碑两语、testing 校准句两语。
