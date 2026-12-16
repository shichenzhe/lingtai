# 奥卡姆批 F 实施计划：audit pass 改写入时校验

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 把 audit 的判决原样挪到 encode 入库之前、每条候选记忆做一次，并退役按轮随机抽查的 audit pass。

**Architecture:** 新模块 `lingtai_dream::write_check`（判决器 + 连续失败熔断器）由 `encode_owner` 在条目级判重之后、`lt.add` 之前逐条调用；四种判决的处置、四个计数与 `memories.added` 落点都在 encode 侧。audit pass 的调度臂、配置键、store 抽样方法、统计回放与统计页行随唯一调用方一并删除；事件常量、种类目录项、审计白名单项留作历史只读。

**Tech Stack:** Rust workspace（lingtai-dream / lingtai-server / lingtai-store），wiremock，tracing，axum；验证走 `scripts/test-all.sh` 与真模型行为门。

**Spec:** `docs/specs/2026-12-15-occam-f-write-time-check.md`（测量记录 `docs/specs/2026-12-15-occam-f-measurement.md`）

## Global Constraints

- 判决 prompt 逐字沿用：`CHECK_SYSTEM_PROMPT` 与抽查 pass 的 `AUDIT_SYSTEM_PROMPT` 是同一份字节（单测 `check_prompt_is_the_retired_audit_prompt` 比的是本计划给的同一份字面量；基线两份字面量的同一性由整分支终审用字节比对核过）；输出上限 4096。
- `[dream] audit_on_write`（缺省 `true`）同管两道写入时检查；`[dream] audit_sample` 与 `[governance] audit_auto_confidence` 硬删——存量配置带键启动失败并报出键名，不设兼容期。
- 有问题的记忆不丢弃：相反无更正留 pending，落 `memories.added`（actor `dream`）；不落 approved、不做横向对账。不可证不拦（预登记规则三：这一判在测量里误拦多），照写 active。
- 判定失败放行并计 `check_errors`；连续 5 次失败后本轮余下条目不再校验。
- `/api/stats` dream 段恒六键；`audit` 进退役键组恒 null、不回放。
- `dream.audit` 事件常量、种类目录项、审计浏览白名单项保留并标注已退役；`invalidation.by_audit`、`ConflictKind::AuditUnverifiable` 与评审页「审计不可证」标签保留。
- 沿仓库规范：注释与文案用中文；rustdoc ≤ 3 行；不写里程碑编号与流程词汇；生产文件 < 2000 行；测试测行为不测私有细节。
- 真模型行为门一律串行跑（代理账户有限流），通过线先于读数定死。

---

## 文件结构

| 动作 | 文件 | 职责 |
|---|---|---|
| 新建 | `crates/lingtai-dream/src/write_check.rs` | 判决 prompt、四值判决、一次裁决调用、产出侧脱敏、连续失败熔断器 |
| 新建 | `crates/lingtai-dream/tests/write_check.rs` | 接线行为测试（请求形状、四种处置、失败放行、熔断、开关短路、脱敏、长段同源） |
| 改 | `crates/lingtai-dream/src/encode.rs` | 入库循环接校验；报告与事件 payload 四键；pending 分支 |
| 改 | `crates/lingtai-dream/src/{lib,common,upgrade,merge,profile,cross_check}.rs` | 模块登记；`PASS_ORDER` 七 → 六；`session_hint_of` 迁 `common`；文档措辞 |
| 删 | `crates/lingtai-dream/src/audit_pass.rs`、`crates/lingtai-dream/tests/audit_pass.rs` | 抽查 pass 本体与其测试 |
| 改 | `crates/lingtai-dream/tests/{encode,redact,cross_check,merge}.rs` | 三条横向对账测试随调用序改；两处报告字面量；两条 audit 脱敏用例换成写入时校验的 |
| 改 | `crates/lingtai-server/src/dream_sched.rs` | 去 audit 分派臂与两个轮参数；encode 轮日志带四计数 |
| 改 | `crates/lingtai-server/src/{config,governance}.rs`、`src/config/tests.rs` | 两个键删除；键集守卫与退役键拒解析测试 |
| 改 | `crates/lingtai-server/src/api/{mod,kind_catalog,audit,dream}.rs` | 退役键组三项；目录项与白名单项标注 |
| 改 | `crates/lingtai-server/static/js/{stats,i18n}.js` | 统计页去 audit 行；encode 摘要带 `check_pending` / `check_errors` |
| 改 | `crates/lingtai-server/tests/{dream_sched,serve}.rs` | 调度器集成测试；统计接口存量 `dream.audit` 事件不回放 |
| 改 | `crates/lingtai-store/src/backend/trait_def.rs`、`sqlite/memories.rs`、`pg/memories.rs`、`sqlite/backend_bridge.rs`、`pg/backend_bridge.rs`、`views.rs`、`dual_tests/memories.rs`、`sqlite/tests/queries.rs` | `random_active_episodic` 随唯一调用方删除 |
| 改 | `crates/lingtai-graph/tests/graph_hits.rs`、`crates/lingtai-memory/tests/hybrid.rs`、`crates/lingtai-mcp/tests/direct.rs` | 三处测试包装的委托方法删除 |
| 改 | `config.example.toml`、`config.server.example.toml`、`scripts/devlog-bootstrap.sh` | 两个键的示例与生成行删除；`audit_on_write` 注释改写 |
| 改 | `docs/`（两语）、`README*.md`、`CLAUDE.md` | pass 数、audit 段、配置参考、统计键、测试与验收口径 |

---

### Task 1: 写入时校验模块与 encode 接线

**Files:**
- Create: `crates/lingtai-dream/src/write_check.rs`
- Create: `crates/lingtai-dream/tests/write_check.rs`
- Modify: `crates/lingtai-dream/src/encode.rs`（`EncodeReport`、`encode_pass` 聚合、`encode_owner` 入库循环、`dream.encode` payload）
- Modify: `crates/lingtai-dream/src/lib.rs`（`pub mod write_check;` 与根再导出）
- Modify: `crates/lingtai-dream/tests/encode.rs`（`chat_sequence` 夹具、三条横向对账测试、两处 `EncodeReport` 字面量）

**Interfaces:**
- Consumes: `crate::common::{complete_metered, strip_code_fence}`、`crate::redact::redact_text`。
- Produces:
  - `pub const CHECK_SYSTEM_PROMPT: &str`、`pub const CHECK_MAX_TOKENS: u32 = 4096`、`pub const CHECK_FAIL_STREAK: usize = 5`
  - `pub enum Verdict { Consistent, Coexist, Contradictory, Unverifiable }`
  - `pub enum Outcome { Decided { verdict: Verdict, reason: String, correction: String }, Failed { error: String } }`（修复回合：失败原因带回调用点记日志）
  - `pub struct StreakBreaker`：`allows(&self) -> bool`、`record(&mut self, ok: bool) -> bool`（刚打开时返回 true）
  - `pub async fn write_check(chat: &ChatClient, title: Option<&str>, body: &str, transcript: &str, redact: bool, redacted: &mut usize) -> Outcome`
  - `EncodeReport` 四键：`check_checked`、`check_corrected`、`check_pending`、`check_errors`（`dream.encode` 事件 payload 同名四键；指标 `lingtai_dream_llm_tokens_total{pass="check"}`）。

- [x] **Step 1: 写模块单测**（`write_check.rs` 的 `tests`）：prompt 逐字锁；四种判决解析（裸 / 围栏 / 闲聊包裹 / 字段缺省）；坏 JSON、未知 verdict、空串归解析失败；熔断器只在连续失败时触发、触发后本轮内不自愈。
- [x] **Step 2: 写接线测试**（`tests/write_check.rs`，12 条）：
  - `consistent_memory_is_written_active_and_checked`（请求体 = `{memory:{title,body}, transcript_content}`、prompt 逐字、`max_tokens == 4096`、四计数进事件）
  - `contradiction_with_correction_replaces_body`（正文换更正、标题不带）
  - `contradiction_without_correction_stays_pending_and_unverifiable_passes`（相反无更正留 pending 并落 `memories.added`；不可证照写 active 并落 approved；判别端点恰两次调用）
  - `failed_check_call_lets_memory_through`、`unparseable_verdict_lets_memory_through`、`unreachable_judge_lets_memory_through`
  - `consecutive_failures_stop_checking_for_the_rest_of_the_round`（六条记忆、调用止于阈值、六条全 active）
  - `audit_on_write_false_skips_the_check_entirely`、`all_product_types_are_checked`
  - `check_input_is_redacted_before_it_reaches_the_judge`、`correction_from_judge_is_redacted_before_it_is_stored`（含关态直通）、`check_sees_the_same_truncated_transcript_as_the_encoder`
- [x] **Step 3: 跑新测试确认是红的**：`cargo test -p lingtai-dream --test write_check` → 编译错（`EncodeReport` 无 `check_*` 字段）。
- [x] **Step 4: 实现模块与接线**

入库循环的关键段（条目级判重之后、`lt.add` 之前；下面是审查前的形态，现行代码已把这一段抽成 `write_check::check_and_apply`，以 `encode.rs` 为准）：

```rust
let mut held = None;
if audit_on_write {
    if !check_breaker.allows() {
        report.check_errors += 1;
    } else {
        match write_check(chat_audit, m.title.as_deref(), &m.body, &content, redact, &mut report.redacted).await {
            CheckOutcome::Decided { verdict, reason, correction } => {
                check_breaker.record(true);
                report.check_checked += 1;
                match verdict {
                    CheckVerdict::Consistent | CheckVerdict::Coexist => {}
                    CheckVerdict::Unverifiable => {
                        tracing::debug!(transcript_id = %t.id, owner, reason = %reason,
                            "dream encode: write check unverifiable; written as drafted");
                    }
                    CheckVerdict::Contradictory if !correction.trim().is_empty() => {
                        m.body = correction;
                        m.title = None;
                        report.check_corrected += 1;
                    }
                    verdict => {
                        m.status = MemoryStatus::Pending;
                        report.check_pending += 1;
                        held = Some((verdict, reason));
                    }
                }
            }
            CheckOutcome::Failed => {
                check_breaker.record(false);
                report.check_errors += 1;
            }
        }
    }
}
```

`lt.add` 成功后，`held` 非空的条目落 `memories.added`（actor `dream`，payload `{memory_id, scope}`）、记 debug 日志后 `continue`；其余条目（含有据、不可证与换了更正的）照旧落 approved → 后台嵌入 → 横向对账。熔断器 `StreakBreaker::default()` 在 `encode_pass` 的 owner 循环之前建，一轮一个、各 owner 共用（修复回合从 `encode_owner` 里提上来）。整分支终审后这一段抽成了 `write_check::check_and_apply`，更正与留审的判词随事件落库（规格书 §3.1「留痕」与 R-F-16；提交号见规格书 §八）。

- [x] **Step 5: 三条横向对账测试随调用序改**（提炼 → 校验 → 对账）：`audit_on_write_hook_supersedes_contradicting_old`（请求 3 次）、`audit_on_write_hook_llm_failure_skips_and_encodes`（500 落在对账调用上，`check_errors == 0`）、`encode_routes_audit_hook_to_chat_audit_client`（审计端点两次请求，system prompt 依次是 `CHECK_SYSTEM_PROMPT`、`CROSS_CHECK_SYSTEM_PROMPT`）。
- [x] **Step 6: 验证**：`cargo test -p lingtai-dream`（单测与各集成测试文件全绿）；`cargo build --workspace --all-targets`。
- [x] **Step 7: 提交**（提交 `a0c590f4`；实际落在规格书与本计划提交之前，见规格书 §八 的 R-F-22）。

**审查后的修复回合**（提交 `c1e9c5c5`；评审 Important 1 / Minor 13，详见账本与 `task-1-report.md`）：接线测试补一条同 scope 的 active 近邻，让「留 pending 的条目不进横向对账」有会红的断言；`correction` / `reason` 的显式 `null` 容忍为空串；换了更正的条目再判一次重并摘掉触发时刻；四个计数挪到入库成功之后；熔断器提到轮级；失败告警带 transcript / owner、熔断打开时告警一次。接线测试 12 → 16 条，变异核验六处全杀。

### Task 2: audit pass 退役（dream、server、store 与其余 crate 一个提交，保证每个提交都能构建）

**Files:** 见「文件结构」里标「删」「改」的源码、测试、配置示例与脚本行（文档在 Task 3）。

**Interfaces:**
- Consumes: Task 1 的 `write_check`。
- Produces: `PASS_ORDER = ["encode","upgrade","merge","profile","entity","promote"]`；`crate::common::session_hint_of(&Memory) -> Option<String>`（`pub(crate)`）；`DREAM_RETIRED_KINDS: [&str; 3]`；`DreamCfg` 与 `GovernanceCfg` 不再含两个退役键。

- [x] **Step 1: dream crate**：删 `audit_pass.rs` 与其测试；`lib.rs` 去 audit 行（模块表、`PASS_ORDER`、序锁、常量注释标退役）；`session_hint_of` 及其两条单测迁 `common.rs`（`owner_of_scope_str` 的「前缀须精确为 personal:」断言并入既有单测）；`upgrade.rs` 改从 `common` 引入；`cross_check.rs` / `encode.rs` / `merge.rs` / `profile.rs` 文档里对 audit 的指代改写（对账 prompt 的出处指向 `write_check::CHECK_SYSTEM_PROMPT`）。
- [x] **Step 2: 脱敏测试**：`tests/redact.rs` 删两条 audit 用例（覆盖面由 Task 1 的两条写入时校验脱敏测试接上，模块文档注明）。
- [x] **Step 3: server**：`dream_sched.rs` 去 audit 分派臂、`sample_touched`、两个轮参数与启动日志字段（「LLM 五级」→「四级」、「七臂」→「六臂」）；`config.rs` / `governance.rs` 删两个键；`config/tests.rs` 键集清单去 `dream.audit_sample`、三处用 `upgrade_scan` 顶替、新增 `retired_audit_keys_are_rejected_with_key_name`；`api/mod.rs` 退役键组加 `EVENT_DREAM_AUDIT`；`api/{kind_catalog,audit}.rs` 两处条目加退役标注；`api/dream.rs` 两处注释；`static/js/stats.js` 去 `PASS_NAME.audit` 与摘要键、`ERR_PAYLOAD_KEYS` 加 `check_errors`、encode 摘要加 `check_pending` / `check_errors`；`static/js/i18n.js` 删两语 `stat.pass.audit`。
- [x] **Step 4: server 测试**：`tests/dream_sched.rs` 的 `dream_scheduler_runs_audit_after_encode_same_tick` 换成 `dream_scheduler_checks_memory_before_write_same_tick`（判相反无更正的记忆留 pending、无 approved、落 `memories.added`）；三处 `audit_sample = 0` 删除；`tests/serve.rs` 的统计用例造一条存量 `dream.audit` 事件并断言恒 null。
- [x] **Step 5: store**：`random_active_episodic` 从 trait、两实现、两桥接、`views.rs`、双后端等价测试、sqlite 单测删除；三处跨 crate 测试包装（graph / memory / mcp）的委托方法删除。
- [x] **Step 6: 配置示例与脚本**：两份 `config*.example.toml` 删 `audit_sample` 行与 `audit_auto_confidence` 注释块、改写 `audit_on_write` 注释与 `chat_small` 路由说明；`scripts/devlog-bootstrap.sh` 删生成行。
- [x] **Step 7: 验证**：`cargo fmt --all`；`cargo clippy --workspace --all-targets -- -D warnings` 零告警；`cargo test -p lingtai-dream`、`-p lingtai-store`、`-p lingtai-server --lib`、`--test dream_sched`、`--test serve stats`、`--test retired_feedback --test prospective` 全绿。
- [x] **Step 8: 提交**（提交 `d2e55f9b`）。

**扫尾与审查后的修复回合**：扫尾提交 `78edd7a2`；任务评审后的修复回合 `6a3ebe02`（评审意见与裁定见账本与 `task-2-report.md`）。

### Task 3: 文档两语随动

**Files:** `docs/architecture{,-zh-CN}.md`、`docs/configuration{,-zh-CN}.md`、`docs/api{,-zh-CN}.md`、`docs/testing{,-zh-CN}.md`、`docs/frozen-contracts{,-zh-CN}.md`、`docs/recipes/llm-tiered-config.md`、`README.md`、`README.zh-CN.md`、`CLAUDE.md`、`docs/specs/README.md`、总账 `docs/specs/2026-12-12-occam-program.md` 状态行、`docs/milestones{,-zh-CN}.md`。

- [x] **Step 1: 架构板块**：pass 数七 → 六（概览表、分层段、目录树、流程图说明、调度序、模型路由表、参数表）；「audit」小节换成「写入时校验」小节（判决器、四种处置、失败放行与熔断、四计数）；冲突表与生效路径表里 audit 的提法改写；kill switches 去两键；统计六键说明补 audit 退役；已知边界里的相关句随动。流程图 `docs/images/dream-passes.svg` 若画了 audit 节点则重画。
- [x] **Step 2: 配置板块**：两键删除；`audit_on_write` 语义扩写；`chat_small` 路由表加写入时校验。
- [x] **Step 3: API 板块**：`/api/stats` 六键说明（audit 退役恒 null）；事件种类目录里保留的退役条目一句；`invalidation.by_audit` 标只读历史。`dream.encode` payload 四键不逐键列在 API 板块（那里不逐键列 `dream.encode` 的 payload），落在架构板块 §7.4 与 §9.4。
- [x] **Step 4: 测试板块**：全量标准句随合并点读数校准（Task 4 填）；行为门读数落 §2；容器与评测口径里 audit 的提法随动。
- [x] **Step 5: 冻结契约档案、recipes、README 两语、CLAUDE.md**：pass 数与 audit 提法随动。
- [x] **Step 6: 终扫**：`grep -rnE "audit_sample|audit_auto_confidence|audit pass|七 pass|seven pass|AUDIT_SYSTEM_PROMPT|random_active_episodic|audit_pass"` 在 src / tests / static / scripts / docs / integrations / config*.toml 零命中（保留的历史提法须带「已退役」字样，逐一列进 ledger）。
- [x] **Step 7: 提交。**

### Task 4: 行为门、全量门与收口

- [x] **Step 1: 行为门 F-B-1**（真模型，串行）：新二进制 + 私有 serve，编码本地 Qwen3.6-35B（配置了 `enable_thinking = false`，端点仍推理）、判别 glm-5.4、语料 75 段；读 `dream.encode` 四计数；再用冻结二进制的 audit pass 对库里的 active episodic 全量复判一轮。
- [x] **Step 2: 行为门 F-B-2**：`lingtai eval --encode-quality`，同编码模型下校验开 / 关各两遍。
- [x] **Step 3: 行为门 F-B-3**：判别换 glm-5.3-flash，只记读数。
- [x] **Step 4: 全量门**：`scripts/test-all.sh`（私有 PG 库，与别的会话排队）；`scripts/ui-verify.sh`（动了 `static/`）；验收 `/tmp/lt-occam-c-ctrl/run-accept.sh`。
- [x] **Step 5: 整分支终审 → 一次修复 → 定向复审。**
- [x] **Step 6: 收口记档**：spec §八、测量记录、`docs/specs/README.md`、总账状态行、里程碑索引；停在合并确认点。
