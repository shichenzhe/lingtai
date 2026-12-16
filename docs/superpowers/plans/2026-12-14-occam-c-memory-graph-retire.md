# 奥卡姆退役批 C：记忆边图谱退役 实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 删掉记忆边图谱的全部生产面——dream `link` pass（八 pass 收七）、`memory_edges` 的写入链与读取链、`GET /api/graph` 与图谱后端三实现、`[dream.link]` / `[storage.graph]` / `[storage.postgres] graph_backend` 三处配置与 serve 装配、`/app/graph` 页与入口、评测记忆臂的边集轮询、AGE 与 Neo4j 两路真库测试矩阵。`memory_edges` 表停写不删；实体图（`entity` pass、`entities` / `entity_relations` 两表、`GET /api/graph/entities`、`/app/entities`、`graph_hits`、`[dream.entity_graph]`）与 `dream.link` 事件常量、种类目录项、审计白名单项一字不动。

**Architecture:** 纯删除，按依赖方向自上而下切六刀，每刀删到编译通过为止：① dream `link` pass 与调度器分派臂；② REST 读面；③ `/app/graph` 页与入口；④ 配置结构体与 serve 装配；⑤ `lingtai-graph` 的后端适配层与门面四方法；⑥ `StoreBackend` 的边契约两方法。每刀先写或改退役锁并确认红，再删，再确认绿。存量表的清除与自愈路径（purge、合规清除、v11 自愈）原本靠边 DAO 的测试覆盖，DAO 删后改用直 SQL 夹具补位，不让这些路径失去覆盖。一个退役锁文件 `crates/lingtai-server/tests/retired_memory_graph.rs` 跨②③④三刀累积。

**Tech Stack:** Rust 2024（workspace 12 crates，SQLite / PG 双后端）、axum、原生 JS 前端（`crates/lingtai-server/static/`，`i18n.js` 双语字典）、toml 严格配置（`deny_unknown_fields`）、playwright 浏览器级脚本（`scripts/ui-verify/`）、bash。

**Spec:** `docs/specs/2026-12-14-occam-c-memory-graph-retire.md`（总账 `docs/specs/2026-12-12-occam-program.md`）

## Global Constraints

- 退役即删：不留开关、不留别名、不加兼容期（spec R-C-1）。
- **不动实体图**：`entity` pass、`entities` / `entity_relations` / `entity_aliases` 三表及其 DAO、`GET /api/graph/entities`（路径不改名，R-C-3）、`/api/entities*`、`/app/entities`、`js/entities.js`、`js/vendor/cytoscape.min.js`（R-C-5）、`graph_hits` 管线、`[dream.entity_graph]` 两键。
- **`memory_edges` 表停写不删**（R-C-2）：建表迁移、v11 自愈迁移、`purge_ir.rs` 的表序与删行、两后端合规清除里的删行、`PurgeCounts.edges` 键、`schema_status.rs` 的表清单断言全部保留。
- **存量只读面保留**（spec §3.9）：`lingtai_dream::EVENT_DREAM_LINK` 常量、`kind_catalog.rs` 的 `dream.link` 目录项、`api/audit.rs` 白名单里的 `EVENT_DREAM_LINK`；`dual_tests/events.rs`、`tests/dream_runs.rs`、`tests/serve.rs` 里用这个 kind 当存量事件的用例不动。
- `lingtai_dream::PASS_ORDER` 恰七项且顺序为：`encode`、`audit`、`upgrade`、`merge`、`profile`、`entity`、`promote`（字面量见 Task 1）。
- dream 调度器的启动判据不动（R-C-9）：循环存活、`schedule_secs = 0` 关调度、`chat` 缺席不设门，三处语义一字不改；`dream_sched.rs` 里「LLM 五级（encode/audit/upgrade/merge/profile）」的说法是另一组五级，不动。
- `StoreBackend` 契约不再含 `edges_for` 与 `replace_edges`；`ensure_edge_hops` 留给 `relations_from_entities`（名字不改，报错文案改）。
- 三个配置键删除后靠 `deny_unknown_fields` 报 `unknown field`，不改解析层；**两份样例配置都带着 `storage.postgres.graph_backend`**（spec R-C-4）。
- 注释规范：rustdoc ≤ 3 行；不写里程碑编号考古注释（新写或重写的注释里不要出现 M23、R-C-4、spec §12.19 这类编号）；注释、提交信息、文档用中文，标识符保持原文。
- lint 门：`cargo clippy --workspace --all-targets -- -D warnings` 与 `cargo fmt --all -- --check` 必须过。删代码后变成未使用的夹具、`use`、常量、依赖一并删（`--all-targets` 下测试代码的 dead_code 同样是红）。
- 生产文件 < 2000 行（`lingtai-graph/src/lib.rs` 的 2771 行超限随本批消失）。
- **示例配置随配置结构体所在的同一任务改**（Task 4）：两件参考配置各有一把「生效键集 = 全键清单、生效值 = 代码缺省」的守卫测试。
- 实现者只跑定向测试，**不跑** `scripts/test-all.sh`、`scripts/accept-m3.sh`、`scripts/ui-verify.sh`——全量门与浏览器级验证由控制者在 Task 11 统一跑。实现者跑双后端用例时不设 `LINGTAI_TEST_*` 环境变量（PG 臂 skip-warn、只跑 sqlite 臂是预期读数）；PG 臂由全量门真跑。
- 结构性 git 事实（父指针、拓扑）用 `rtk proxy git …` 原始命令看。
- 每条 Bash 命令前缀（本机 `rtk`、`cargo`、`node` 不在缺省 PATH）：

```bash
export PATH="/opt/homebrew/opt/libpq/bin:/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
export CARGO_TARGET_DIR=/private/tmp/lt-occam2-target
cd /private/tmp/lt-occam2-wt
```

- 工作目录一律 `/private/tmp/lt-occam2-wt`（分支 `occam-c-memory-graph-retire`）。不 `git pull`、不 push、不合并到 main；不碰 `/private/tmp/lt-fix5-wt`（别的会话的在飞工作树）；不读任何 `build/` 目录（`environments/pg17-all/build/` 被权限规则拒绝读，也不要借 docker 构建上下文绕）。
- 提交信息不带署名尾行（沿仓库现状）。
- `docs/milestones*.md` 不动（合并后的收口记档由控制者加行）；`docs/testing.md` / `.zh-CN.md` 的全量门校准句（「全量标准」那一句的通过数与目标数）不让实现者动。
- `environments/pg17-all/Dockerfile` 与同目录 `docker-compose.yml` 本批**不动**（见文末「开工复核清单 / 欠账」第 1 条）。

---

### Task 0: 工作树、分支与文档落档

**Files:**
- 工作树 `/private/tmp/lt-occam2-wt`，分支 `occam-c-memory-graph-retire`，尖端 `9ec76455`（spec 已提交：`docs/specs/2026-12-14-occam-c-memory-graph-retire.md`）
- 本计划：`docs/superpowers/plans/2026-12-14-occam-c-memory-graph-retire.md`

**Interfaces:**
- Produces: 后续所有任务的工作目录与构建缓存 `/private/tmp/lt-occam2-target`。

这一步由控制者完成，不派实现者：工作树与 spec 提交已就位，计划随本步提交；提交时把总账 `docs/specs/2026-12-12-occam-program.md` 的 C 行与 `docs/specs/README.md` 的批 C 行里的「实施计划待写」改成「实施计划已落」。

---

### Task 1: dream `link` pass 退役——八 pass 收七

**Files:**
- Delete: `crates/lingtai-dream/src/link.rs`、`crates/lingtai-dream/tests/link.rs`
- Modify: `crates/lingtai-dream/src/lib.rs`（模块声明、再导出、`PASS_ORDER`、头注释 pass 表、`EVENT_DREAM_LINK` 的注释）
- Modify: `crates/lingtai-dream/src/entity.rs`、`crates/lingtai-dream/src/promote.rs`、`crates/lingtai-dream/src/cross_check.rs`（注释里对链接级的提及；`cross_check.rs` 一处测试名）
- Modify: `crates/lingtai-dream/Cargo.toml`、`crates/lingtai-dream/tests/encode.rs`（注释里的 pass 数）
- Modify: `crates/lingtai-server/src/dream_sched.rs`（`"link"` 分派臂、`DreamLoop` 两字段、捕获、启动日志两字段、`link_touched`、注释与测试夹具）
- Modify: `crates/lingtai-server/src/run.rs`（启动告警文案）、`crates/lingtai-server/tests/serve.rs`（`llm_log_path_none_configured` 的断言）、`crates/lingtai-server/src/api/audit.rs`（注释）
- Modify（注释）: `crates/lingtai-search/src/engine.rs`（两处拿 link 级作类比的 rustdoc）

**Interfaces:**
- `lingtai_dream::PASS_ORDER: &[&str]` 的值为 `&["encode", "audit", "upgrade", "merge", "profile", "entity", "promote"]`。
- Removed: `lingtai_dream::link` 模块、`lingtai_dream::{link_pass, LinkReport, LINK_SYSTEM_PROMPT}`。
- Kept: `lingtai_dream::EVENT_DREAM_LINK`（值不变，rustdoc 标已退役）。
- 本任务之后 `[dream.link]` 段仍可解析（`LinkCfg` 留到 Task 4 随另两处配置一并删）；调度器不再读它。

- [ ] **Step 1: 先改锁测试，确认它失败**

`crates/lingtai-dream/src/lib.rs` 的 `pass_order_tests::pass_order_matches_sched_sequence`，期望值改成七项：

```rust
    /// 变异锁：序本身即契约——防静默漂移（新增 pass 须同步此序与 dream_sched）
    #[test]
    fn pass_order_matches_sched_sequence() {
        assert_eq!(
            crate::PASS_ORDER,
            &["encode", "audit", "upgrade", "merge", "profile", "entity", "promote"]
        );
    }
```

```bash
export PATH="/opt/homebrew/opt/libpq/bin:/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
export CARGO_TARGET_DIR=/private/tmp/lt-occam2-target
cd /private/tmp/lt-occam2-wt
cargo test -p lingtai-dream --lib pass_order_matches_sched_sequence
```

Expected: FAIL——断言消息里左侧八项（含 `"link"`）、右侧七项。

- [ ] **Step 2: `crates/lingtai-dream/src/lib.rs`**

1. 首行 `//! lingtai-dream：L2 离线提炼八 pass。` 改 `//! lingtai-dream：L2 离线提炼七 pass。`；pass 表删 `link` 一行（`//! | link | [`link_pass`] | …`）。
2. `PASS_ORDER` 改成：

```rust
/// 提炼 pass 执行序（serve dream_sched 顺序 await 的单点权威；cross_check 为 encode 内挂不在序）
pub const PASS_ORDER: &[&str] = &["encode", "audit", "upgrade", "merge", "profile", "entity", "promote"];
```

3. 事件常量的 rustdoc（现三行列举三个已退役常量）改成：

```rust
/// dream pass 的落库事件 kind（值 = events 表 wire 契约，落库与消费面一律
/// 引常量勿手抄字面量；常量序 = 定义序非执行序）。DECAY / FEEDBACK / LINK /
/// QUALITY 四个 pass 已退役，常量留给存量事件与只读目录。
```

并在 `pub const EVENT_DREAM_LINK: &str = "dream.link";` 上方加一行 `// pass 已退役：常量留给存量事件与只读目录`（常量位置不动）。`event_kind_locks` 两个测试不动。
4. 删 `pub mod link;` 与 `pub use link::{LINK_SYSTEM_PROMPT, LinkReport, link_pass};`。

- [ ] **Step 3: 删两个文件**

删 `crates/lingtai-dream/src/link.rs`、`crates/lingtai-dream/tests/link.rs`。

- [ ] **Step 4: dream crate 注释里的链接级提及**

逐条做「现文片段 → 改文片段」的子串替换（行号是尖端 `9ec76455` 的读数，按片段定位）：

`crates/lingtai-dream/src/entity.rs`
- L2：`//! link 之后同轮）：水位驱动的` → `//! profile 之后同轮）：水位驱动的`
- L5–6：`沿既有逐 owner 水位模式；link pass 形态` + 换行 + `//! 参照——本 pass 输入是**记忆**不是 transcripts，` → `沿既有逐 owner 水位模式；` + 换行 + `//! 本 pass 输入是**记忆**不是 transcripts，`
- L8–9：`恒等锚——见 link 模块文档的映射论证，` → `恒等锚；`
- L20：`pass 签名无 redact 开关，link 同款保守恒脱敏）` → `pass 签名无 redact 开关，保守恒脱敏）`
- L125：`（双数组小对象，远小于 link 批量块）` → `（双数组小对象）`
- L140：`（link 成员字段同额：120/480）` → `（120/480）`
- L154：`（link 幂等安全）` → `（重放安全）`
- L227：`/// 单轮实体抽取（link 之后同轮）：` → `/// 单轮实体抽取（profile 之后同轮）：`
- L253–255：`（个人规模全表拉取，link/profile 先例）：` → `（个人规模全表拉取，profile 先例）：`；`（恒等锚论证见 link 模块文档——实体` + 换行 + `    // 图谱的输入是记忆不是 transcripts，不并 transcript_owners()）` → `（实体图谱的` + 换行 + `    // 输入是记忆不是 transcripts，不并 transcript_owners()）`
- L475：`（恒脱敏 + 截断后的受控形态；link 成员字段同款）` → `（恒脱敏 + 截断后的受控形态）`
- L44、L111、L648 的 `link` 指别名补链 `link_entity_alias`，不动。

`crates/lingtai-dream/src/promote.rs`
- L67：`//!    link 先例；缺向量无从比对即空簇）` → `//!    缺向量无从比对即空簇）`
- L82：`零写入零报错——link 无 embedder 同款降级铁则）；` → `零写入零报错）；`
- L429–430：`（进程生命周期只提示一次——link 无 embedder 同款，` + 换行 + `/// 稳态不刷屏）` → `（进程生命周期只提示一次，稳态不刷屏）`
- L508–509：`（个人规模全表拉取，link/profile` + 换行 + `    // 先例）` → `（个人规模全表拉取，profile 先例）`
- L788–789：`内存全量比对，link` + 换行 + `        // 先例；缺向量无从比对即空簇）` → `内存全量比对；缺向量无从比对即空簇）`
- L927：`profile/link 同款` → `profile 同款`

`crates/lingtai-dream/src/cross_check.rs`
- L24–25：`返回（与 link 级「无 embedder` + 换行 + `//!    整级 skip」同语义，单次 warn 可 grep）` → `返回（单次 warn 可 grep）`
- L103–104：`——与 link 级 `sim_floor`` + 换行 + `/// （「语义相关成边」门槛，serve 缺省 0.35）**同值同域**：` → `（[-1,1] 域的语义相关门槛，serve 缺省 0.35）：`
- L161–162：`（进程生命周期只提示一次，与 link 级` + 换行 + `/// `warn_no_embedder_once` 同风格——稳态不刷屏，可 grep）` → `（进程生命周期只提示一次——稳态不刷屏，可 grep）`
- L257–258：`Gated（与 link 级「无` + 换行 + `            // embedder 整级 skip」同语义；单次 warn 可 grep）` → `Gated（单次 warn 可 grep）`
- L726–728（测试的 rustdoc）：`——0.35` + 换行 + `    /// 与 link 级 `sim_floor`（「语义相关成边」门槛，serve` + 换行 + `    /// 缺省 0.35）同值同域；域内锚` → `——0.35 即语义相关门槛（serve 缺省值）；域内锚`
- L732 测试名 `score_gate_is_cosine_domain_link_sim_floor_value` → `score_gate_is_cosine_domain_semantic_relevance_gate`；L735 断言文案 `"与 link 级 sim_floor 同值同域（校准的语义相关门槛）"` → `"0.35 = 校准的语义相关门槛（余弦域）"`。

其余四处：`crates/lingtai-dream/Cargo.toml` L9 `8 pass 传参` → `7 pass 传参`；`crates/lingtai-dream/tests/encode.rs` L2875 `八 pass 事件经` → `七 pass 事件经`；`crates/lingtai-server/src/api/audit.rs` L74 `在役八 pass` → `在役七 pass`；`crates/lingtai-server/src/config/tests.rs` L1130 注释 `（第八 pass 整体短路）` → `（第七 pass 整体短路）`（pass 位次的注释随 pass 数走，配置结构体本身留到 Task 4）。

同类的悬空引用还有四处（都是拿 link 级作类比，link 删后没有指代对象）：

- `crates/lingtai-dream/src/entity.rs` L524–525：`沿结论重放（link 幂等` + 换行 + `/// 安全；结论解析失败` → `沿结论重放（幂等` + 换行 + `/// 安全；结论解析失败`
- `crates/lingtai-dream/tests/cross_check.rs` L836：`/// 返回（与 link 级「无 embedder 整级 skip」同语义）：近邻向量在场也不` → `/// 返回（无查询向量源即 Gated）：近邻向量在场也不`；L852：`"无 embedder → Gated（检索前提缺席，与 link 级整级 skip 同语义）"` → `"无 embedder → Gated（检索前提缺席）"`
- `crates/lingtai-dream/tests/promote.rs` L183：`（link 测试同款只读直查）` → `（只读直查）`
- `crates/lingtai-dream/tests/entity.rs` L76：`/// 同 link/merge 测试先例以独立连接只读直查；at 升序）。` → `/// 同 merge 测试先例以独立连接只读直查；at 升序）。`

`src/entity.rs` L945–950、L1162 的键前缀清单里保留 `"lk:o:"`（存量水位键仍在库里，防撞的前缀族照旧列全）。

- [ ] **Step 5: `crates/lingtai-server/src/dream_sched.rs`**

删：
- `DreamLoop` 的 `link_top_n: usize,`、`link_sim_floor: f64,` 两字段；`spawn_dream_scheduler` 里的捕获 `let link_top_n = cfg.dream.link.top_n;`、`let link_sim_floor = cfg.dream.link.sim_floor;`；启动 `tracing::info!` 与 `DreamLoop { … }` 构造里的 `link_top_n,`、`link_sim_floor,`；`dream_tick` 解构里的同两项。
- 分派臂 `"link" => { … }` 整臂（从 `            "link" => {` 到它的 `            }`，含 `dispatch_lock::note_dispatched(pass)` 与 `lingtai_dream::link_pass(…)` 调用）。
- `fn link_touched(rep: &lingtai_dream::LinkReport) -> bool { … }` 连同上方三行 rustdoc。
- 测试夹具里的 `link_top_n: 0,`、`link_sim_floor: 0.35,` 两行。

改（子串替换）：
- 模块头 L4–6：`、\n//! 链接级 [`lingtai_dream::link_pass`]、实体级\n//! [`lingtai_dream::entity_pass`]` → `、实体级\n//! [`lingtai_dream::entity_pass`]`
- 模块头 L10–11：`profile →\n//! link → entity → promote 同轮先后执行` → `profile →\n//! entity → promote 同轮先后执行`
- 模块头 L30–32：删 `链接级无 chat 也照跑：chat 缺席降级纯规则边\n//! （weight 0.5），embedder 缺席整体 skip（pass 内单次 warn，稳态安\n//! 静）。`，接成 `…下一轮自动生效）。实体级与晋升级在 …`
- L53：`small = audit/cross_check/entity/link/merge/promote` → `small = audit/cross_check/entity/merge/promote`
- L144–145：`profile → link →\n/// entity → promote 同轮）` → `profile →\n/// entity → promote 同轮）`
- L216–217：`// 下一轮即生效）；各级各走各的降级——LLM 五级静默跳过，\n                // 链接级无嵌入器整级 skip` → `// 下一轮即生效）；各级各走各的降级——LLM 五级静默跳过`
- L278、L281：`八 pass 同轮` → `七 pass 同轮`；`run_id 与八 pass 语义注释随臂原文平移` → `run_id 与七 pass 语义注释随臂原文平移`
- L319：`八 pass 调用序表驱动` → `七 pass 调用序表驱动`；L327：`门外套跑三级（link/entity/promote）无门` → `门外套跑两级（entity/promote）无门`
- L541：`实体图谱）：link 之后同轮——` → `实体图谱）：profile 之后同轮——`
- L579：`（spec §2.1）：link/entity 之后收尾` → `（spec §2.1）：entity 之后收尾`
- 测试注释 L871 `dream_tick 八臂实际分派名序` → `dream_tick 七臂实际分派名序`；L891 `dream_tick 表驱动循环八臂记录序逐位恒等` → `dream_tick 表驱动循环七臂记录序逐位恒等`；L892 `八臂全` → `七臂全`；L906–908 `（扫描/\n        // 开关全零（link\n        // top_n 0 关、entity disabled、promote=false、profile=\n        // false）——八臂逐名入臂即返回` → `（扫描/\n        // 开关全零（entity disabled、promote=false、profile=\n        // false）——七臂逐名入臂即返回`

`dream_dispatch_sequence_locked_to_pass_order` 的断言是拿记录序比对 `PASS_ORDER`，两处同任务内改动后自然转绿。

- [ ] **Step 6: 启动告警文案（`crates/lingtai-server/src/run.rs` L45）**

```rust
    tracing::warn!("dream LLM 四级将跳过：未配置 llm.chat");
```

跟着这句文案走的锁在 `crates/lingtai-server/tests/serve.rs` 的 `llm_log_path_none_configured`（L1038–1050）：注释 L1041 `// 无 chat 只关 LLM 五级；链接级降级纯规则边（需嵌入器）` → `// 无 chat 只关 LLM 四级`；断言 L1043 `"dream LLM 五级将跳过：未配置 llm.chat"` → `"dream LLM 四级将跳过：未配置 llm.chat"`；删 L1046–1047 两行（`assert!(out.contains("链接级降级纯规则边"), "{out}");` 与 `assert!(out.contains("需嵌入器"), "{out}");`）。

`crates/lingtai-search/src/engine.rs` 两处拿 link 级作类比的 rustdoc（link 删后没有指代对象）：L467–468 `/// 嵌入器是否在场（link pass 的候选源门控：无 embedder → 链接级\n    /// 整体 skip——降级铁则）。presence-only 探查（读快照不克隆），` → `/// 嵌入器是否在场（无 embedder → 向量路整体 skip——降级铁则）。\n    /// presence-only 探查（读快照不克隆），`；L721–722 `（调用方门控跳过——与 link 级「无 embedder 整级\n    /// skip」同语义）` → `（调用方门控跳过——embedder 缺席即整级\n    /// skip）`。`has_embedder` 本身留着（`backfill_sched.rs`、dream `promote.rs` 在用）。

- [ ] **Step 7: 定向测试与 lint**

```bash
export PATH="/opt/homebrew/opt/libpq/bin:/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
export CARGO_TARGET_DIR=/private/tmp/lt-occam2-target
cd /private/tmp/lt-occam2-wt
cargo fmt --all
cargo test -p lingtai-dream
cargo test -p lingtai-server --lib dream_sched
cargo test -p lingtai-server --test dream_sched --test dream_runs
cargo test -p lingtai-server --test serve llm_log_path
cargo test -p lingtai-server --test serve stats_dream_section_stays_six_keys_with_link_events
cargo check --workspace --all-targets
cargo clippy -p lingtai-dream -p lingtai-server --all-targets -- -D warnings
cargo fmt --all -- --check
grep -rnE 'link_pass|LinkReport|LINK_SYSTEM_PROMPT|link_top_n|link_sim_floor|八 pass|link pass|链接级' crates/lingtai-dream crates/lingtai-server/src crates/lingtai-search
```

Expected：Step 1 的锁转绿；`cargo test -p lingtai-dream` 全过（`tests/link.rs` 已不在目标里）；`--lib dream_sched` 含 `dream_dispatch_sequence_locked_to_pass_order` 全过；`stats_dream_section_stays_six_keys_with_link_events` 原样全过（它直接往 events 表写 `EVENT_DREAM_LINK`，是「常量留着、消费面照常」的证据，一行不改）；check / clippy / fmt 干净；末尾 grep 零命中（`LinkCfg` 与 `dream.link.` 的命中留到 Task 4 清）。

- [ ] **Step 8: 提交**

```bash
export PATH="/opt/homebrew/opt/libpq/bin:/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
export CARGO_TARGET_DIR=/private/tmp/lt-occam2-target
cd /private/tmp/lt-occam2-wt
git add -A crates/lingtai-dream crates/lingtai-server crates/lingtai-search
git commit -m "refactor(dream): link pass 退役——dream 八 pass 收七，调度器分派臂与链接级参数捕获随删，启动告警改四级；EVENT_DREAM_LINK 常量留给存量事件"
```

---

### Task 2: REST `GET /api/graph` 退役

**Files:**
- Create: `crates/lingtai-server/tests/retired_memory_graph.rs`（退役锁，本任务只含路由一条；Task 3、Task 4 往里加）
- Delete: `crates/lingtai-server/tests/graph.rs`（整文件都是 `GET /api/graph` 的用例，夹具文件内私有）
- Modify: `crates/lingtai-server/src/api/mod.rs`（路由、`graph_view` 引入、`apply_graph_row_visibility`、三条 `use`）
- Modify: `crates/lingtai-server/src/api/graph.rs`（删记忆边邻域面，留实体邻域面）
- Modify: `crates/lingtai-server/tests/acl_matrix.rs`、`crates/lingtai-server/tests/entities_graph.rs`（去记忆边断言与夹具）
- Modify（注释）: `crates/lingtai-identity/src/guard.rs`、`crates/lingtai-search/src/engine/engine_stages.rs`、`crates/lingtai-server/Cargo.toml`

**Interfaces:**
- Removed: 路由 `GET /api/graph`、处理器 `api::graph::graph_view`、wire 类型 `GraphNodeDto` / `GraphEdgeDto` / `GraphResponseDto`、`api::apply_graph_row_visibility`。
- Kept: 路由 `GET /api/graph/entities` 与处理器 `entity_graph_view`、`GraphQuery`、`api::resolve_graph_hops`。
- `.route(` 计数由 68 变 67（整仓 REST 由 80 route 项 / 100 handler 变 79 / 99——文档在 Task 9、Task 10 改）。
- 门面四方法（`graph_neighborhood` 等）留到 Task 5 删；本任务之后它们没有调用方。

- [ ] **Step 1: 先写退役锁，确认它失败**

新建 `crates/lingtai-server/tests/retired_memory_graph.rs`：

```rust
//! 记忆边图谱退役锁：REST `GET /api/graph` 摘线后带凭证断言 404（防复活）；
//! 实体图谱的 `GET /api/graph/entities` 路径不改名，行为由 tests/entities_graph.rs
//! 承载。`/app/graph` 页与 `neo4j_password` 密钥位的锁随后并入本文件。

mod common;

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use common::{DataDir, authed_test_app};
use tower::ServiceExt;

const BOOTSTRAP: &str = "0123456789abcdef0123456789abcdef";

/// 带 Bearer 凭证的请求（任意 method；tests/retired_feedback.rs 同款）。
async fn req(app: &axum::Router, method: &str, uri: &str) -> axum::http::Response<Body> {
    app.clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(uri)
                .header("authorization", format!("Bearer {BOOTSTRAP}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
}

/// 记忆图谱邻域面摘线：带凭证断言路由层的 404 且响应体为空（应用层的
/// 「目标不存在」404 带 JSON `error` 体——原样复活路由不会假绿）。
#[tokio::test]
async fn api_graph_route_is_404_with_credential() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);
    for uri in [
        "/api/graph",
        "/api/graph?seed=01AAAAAAAAAAAAAAAAAAAAAAAA&hops=1",
    ] {
        let resp = req(&app, "GET", uri).await;
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(status, StatusCode::NOT_FOUND, "GET {uri} 应已摘线");
        assert!(
            bytes.is_empty(),
            "GET {uri} 应是路由层的 404（空响应体），实际：{}",
            String::from_utf8_lossy(&bytes)
        );
    }
}
```

```bash
export PATH="/opt/homebrew/opt/libpq/bin:/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
export CARGO_TARGET_DIR=/private/tmp/lt-occam2-target
cd /private/tmp/lt-occam2-wt
cargo test -p lingtai-server --test retired_memory_graph
```

Expected: FAIL——`GET /api/graph 应已摘线`，实际状态 200。

- [ ] **Step 2: `crates/lingtai-server/src/api/mod.rs`**

1. 删 `use std::collections::HashSet;`（L77）、`use lingtai_graph::SubGraph;`（L87）；`use lingtai_store::backend::{Role, ScopeView};` → `use lingtai_store::backend::Role;`；`use graph::{entity_graph_view, graph_view};` → `use graph::entity_graph_view;`。
2. 删路由与它上方两行注释：

```rust
        // （spec §12.19）图谱邻域查询面（additive——既有路由
        // 与 MCP wire 零触碰；消费方 /app/graph 静态页）
        .route("/api/graph", get(graph_view))
```

3. `resolve_graph_hops` 的 rustdoc 改成：

```rust
/// 实体图谱邻域查询的 hops 参数解析：缺省 1；`0`/越界（>2）→
/// `Err(文案)`（调用方出 400——与存储契约 `relations_from_entities`
/// 的 hops 域同口径的 handler 侧预检）。
```

4. 删 `pub(crate) fn apply_graph_row_visibility(sub: &mut SubGraph, view: &ScopeView) { … }` 连同上方 rustdoc。

- [ ] **Step 3: `crates/lingtai-server/src/api/graph.rs`**

文件头改成（删 `use lingtai_graph::SubGraph;`，`use super::{…}` 去掉 `apply_graph_row_visibility`）：

```rust
use std::sync::Arc;

use axum::Extension;
use axum::Json;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use lingtai_store::backend::Role;
use serde::Deserialize;

use crate::AppState;
use crate::auth::AuthContext;

use super::{error_response, guard_of, resolve_graph_hops};

// ---- GET /api/graph/entities 实体图谱邻域查询面 ----
```

删：`GraphNodeDto`、`GraphEdgeDto`、`graph_view`、`GraphResponseDto` 四项连同各自的 rustdoc 与分节注释（`// ---- （spec §12.19）GET /api/graph 图谱邻域查询面 ----`、`// 查询形态复用面：…`、`// ---- （spec 2026-11-28-lingtai-m89-entity-graph）：…` 两行）。`GraphQuery` 挪到 `entity_graph_view` 上方，rustdoc 压成一行：

```rust
/// 邻域查询参数（实体名 seed / hops / scope 三字段）。
#[derive(Deserialize)]
pub(super) struct GraphQuery {
    seed: String,
    hops: Option<u32>,
    scope: Option<String>,
}
```

`EntityNodeDto` 的 rustdoc 去掉 `，GraphNodeDto 的\n/// rename 先例`，改成 ````/// 实体邻域节点 wire 形态：`{id,name,type,degree}`——键序即裁定文案原序；`type` 可空 null。````；`entity_graph_view` rustdoc 里 `ACL 同 graph_view guard 模式：` → `ACL 走 scope 级 Reader 门：`；函数体里 `// scope 归一 + Reader 门（graph_view 同款）` → `// scope 归一 + Reader 门`。原「查询形态复用 [`GraphQuery`]（快审 F5…）」四行注释删。

- [ ] **Step 4: 测试面**

1. 删 `crates/lingtai-server/tests/graph.rs`。
2. `crates/lingtai-server/tests/acl_matrix.rs`：
   - `use lingtai_store::backend::{NewEdge, Role, Visibility};` → `use lingtai_store::backend::{Role, Visibility};`
   - `matrix_m48_private_tightening_and_row_override` 的 rustdoc（现九行）整体换成：

```rust
/// private 收紧 × 显式行开缝 × 超管旁路 × 无鉴权零漂移：project:x 两条
/// （px 主体 + px2 邻居）配 private 档位与显式行 (carol, reader)，team:open
/// 锚点作 internal 对照；非成员不见、开缝者恰 Reader、超管恒见。
```

   - 函数体删：`let a = seed_mem(…)`（「戊锚开放邻居正文」那条，只为记忆边而建）；从 `    // 同 scope 合法边 px–px2` 到漂移边直插块的收尾 `    }`（两次 `replace_edges` 与 `rusqlite` 直插）；从 `    // graph 面（apply_graph_row_visibility 吃同一视图）` 到函数末尾 `}` 之前的整段图邻域断言。`px`、`px2`、`s` 被列表/检索断言使用，保留。
3. `crates/lingtai-server/tests/entities_graph.rs`：
   - 删 `use lingtai_store::backend::NewEdge;` 与 `set_edges` 夹具（连同 rustdoc「同 src 边集全换（M23 记忆面夹具——tests/graph.rs 同款手法）」）。
   - 模块头 L3 `夹具沿 tests/graph.rs M23 先例精简` → `夹具文件内私有`；L9 `（graph_view guard 同款）` → `（scope 级 Reader 门）`；L32 `——graph_view 同款缺省）` → `——scope 级 Reader 门的缺省）`；L301–302 的 `denied 403（graph_view` / `guard 同款；` → `denied 403（scope 级` / `Reader 门；`。
   - 分节注释（`// ---- ⑦TTL 过期源记忆的边从两邻域面隐身` 起五行）换成：

```rust
// ---- ⑦TTL 过期源记忆的边从实体邻域面隐身 ----
//
// graph_hits 已滤，本测锁 `entity_neighborhood` 装配面（按 source_memory_id）。
// 口径：expires_at 非空且 ≤ now 即隐身；解析失败 fail-open 不滤；滤边不滤
// seed 孤点。
```

   - `neighborhood_hides_edges_from_expired_memories`：删「夹具：记忆面（M23）」整段（`m_peer`、`m_dirty` 的创建与 `set_edges(…)` 调用）；删「记忆面断言（/api/graph，按其 DTO…）」整段到「过期种子回到无边空态」断言止；fail-open 块改成（`m_dirty` 在块内建，实体面的脏 TTL 断言原样保留）：

```rust
    // ---- fail-open：脏 expires_at（绕过写入面直写）解析失败不滤 ----
    {
        let m_dirty = add_mem(&lt, "personal:default", "脏 TTL 源").await;
        let conn = rusqlite::Connection::open(dir.path().join("lingtai.db")).unwrap();
        conn.execute(
            "UPDATE memories SET expires_at = 'not-a-time' WHERE id = ?1",
            rusqlite::params![m_dirty],
        )
        .unwrap();
        // 实体面：脏 TTL 源的边照常
        lt.store
            .insert_relation(&e_seed, &e_legacy, "mentions", &m_dirty, "personal:default")
            .await
            .unwrap();
        let resp = get(&app, "/api/graph/entities?seed=lingtai").await;
        assert_eq!(resp.status(), StatusCode::OK);
        let v = json_body(resp).await;
        let preds: Vec<&str> = v["edges"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["predicate"].as_str().unwrap())
            .collect();
        assert!(
            preds.contains(&"mentions"),
            "脏 TTL 解析失败 fail-open 不滤（实体面）：{v}"
        );
    }
}
```

   实体面断言段（`GET /api/graph/entities?seed=lingtai` 与 `?seed=legacy` 两段）一字不动。
4. 三处注释：`crates/lingtai-identity/src/guard.rs` L314–315 `与图/UI 面的内存谓词\n    /// （`apply_graph_row_visibility`）——语义一致。` → `——语义一致。`；`crates/lingtai-search/src/engine/engine_stages.rs` L309–310 `// 回归两路（BM25+向量）融合；edges_for 本体保留（/api/graph\n        // 与图投影三实现消费）。` → `// 回归两路（BM25+向量）融合。`；`crates/lingtai-server/Cargo.toml` L29 `——GraphBackend/graph_hits_anchor 面` → `——graph_hits_anchor 面`。

- [ ] **Step 5: 定向测试与 lint**

```bash
export PATH="/opt/homebrew/opt/libpq/bin:/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
export CARGO_TARGET_DIR=/private/tmp/lt-occam2-target
cd /private/tmp/lt-occam2-wt
cargo fmt --all
cargo test -p lingtai-server --test retired_memory_graph --test retired_ui --test entities_graph
cargo test -p lingtai-server --test acl_matrix matrix_m48
cargo test -p lingtai-server --lib
cargo check --workspace --all-targets
cargo clippy -p lingtai-server -p lingtai-identity -p lingtai-search --all-targets -- -D warnings
cargo fmt --all -- --check
grep -rnE 'graph_view|GraphNodeDto|GraphEdgeDto|apply_graph_row_visibility' crates
grep -c '\.route(' crates/lingtai-server/src/api/mod.rs
```

Expected：退役锁转绿；`entities_graph` 六例全过（含改后的 TTL 用例）；`matrix_m48_private_tightening_and_row_override` 过；`--lib` 全绿；两条 grep：第一条零命中，第二条输出 `67`。

- [ ] **Step 6: 提交**

```bash
export PATH="/opt/homebrew/opt/libpq/bin:/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
export CARGO_TARGET_DIR=/private/tmp/lt-occam2-target
cd /private/tmp/lt-occam2-wt
git add -A crates
git commit -m "refactor(server): GET /api/graph 退役——摘路由与处理器、删 apply_graph_row_visibility，加带凭证 404 的退役锁；ACL 矩阵与 TTL 隐身用例去掉记忆边断言，实体图谱路由不动"
```

---

### Task 3: `/app/graph` 页与入口退役（前端 + 浏览器级脚本）

**Files:**
- Delete: `crates/lingtai-server/static/html/graph.html`、`crates/lingtai-server/static/js/graph.js`
- Modify: `crates/lingtai-server/static/js/common.js`、`static/js/memory-detail.js`、`static/js/i18n.js`、`static/css/app.css`
- Modify: `crates/lingtai-server/src/ui.rs`、`crates/lingtai-server/locales/ui.yml`
- Modify: `crates/lingtai-server/tests/static_ui.rs`、`tests/retired_memory_graph.rs`（加页锁）、`tests/retired_ui.rs`（模块文档）
- Modify: `scripts/ui-verify/suite-pages.cjs`、`scripts/ui-verify/suite-console.cjs`、`scripts/ui-verify/run.cjs`

**Interfaces:**
- Removed: 页面 `/app/graph`（删壳页后由 `/app/{*path}` 的缺文件分支答服务端 404）、`MENU` 的 `/app/graph` 行、`ICONS.graph`、记忆详情页的「图谱邻域」按钮、i18n 键 `gph.*` 二十一键 / `nav.graph` / `mem.graph.link`、壳页标题键 `shell.title.graph`、`.gph-tip` 样式。
- Kept: `static/js/vendor/cytoscape.min.js`、`js/entities.js`（图区 `#ent-graph`）、`window.__cys` 捕获钩子。
- 工作台页数由 22 变 21（文档在 Task 9、Task 10 改）。
- 浏览器级行为由控制者在 Task 11 跑 `scripts/ui-verify.sh` 验证；实现者只做 `node --check` 级语法验证。

- [ ] **Step 1: 先改两把锁，确认它们失败**

1. `crates/lingtai-server/tests/static_ui.rs` 的 `nav_menu_entries_and_role_trim_markers` 整个函数换成：

```rust
#[test]
fn nav_menu_entries_and_role_trim_markers() {
    // 侧栏：导出入口指向静态页（Rust 版 /graph、/graph/entities、
    // /ui/export 已退役——不得残留死链；记忆图谱页连同入口一并退役）；
    // 管理组按 is_super 裁剪
    let common = std::fs::read_to_string("static/js/common.js").expect("common.js readable");
    for marker in [
        "/app/export",     // 导出入口（管理组，超管裁剪面）
        "trimMenuForRole", // 角色裁剪函数
        "is_super",        // profile 键消费
        "export:",         // ICONS 图标键（防漏加静默降级）
    ] {
        assert!(common.contains(marker), "common.js 缺侧栏标记 {marker:?}");
    }
    for legacy in [
        "/graph/entities",
        "/ui/export",
        "[\"/graph\"",
        "/app/graph", // 记忆图谱页已退役
        "graph:",     // 其图标键随入口删除
    ] {
        assert!(
            !common.contains(legacy),
            "common.js 残留已退役入口 {legacy:?}"
        );
    }
    let i18n = std::fs::read_to_string("static/js/i18n.js").expect("i18n.js readable");
    // 双侧存在：zh/en 字典各至少一次（成对性另由键集守卫锁定）
    assert!(i18n.matches("nav.export").count() >= 2, "i18n 缺双语键 nav.export");
    for retired in ["nav.graph", "mem.graph.link", "\"gph."] {
        assert!(
            !i18n.contains(retired),
            "i18n 残留已退役键 {retired:?}"
        );
    }
}
```

2. `crates/lingtai-server/tests/retired_memory_graph.rs` 末尾追加：

```rust
/// `/app/graph` 页退役：壳页删除后由 `/app/{*path}` 的缺文件分支答 404
/// （服务端 not_found，不是前端的未知路径处理）。
#[tokio::test]
async fn app_graph_page_is_404() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let resp = req(&app, "GET", "/app/graph").await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND, "/app/graph 应已摘线");
}
```

```bash
export PATH="/opt/homebrew/opt/libpq/bin:/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
export CARGO_TARGET_DIR=/private/tmp/lt-occam2-target
cd /private/tmp/lt-occam2-wt
cargo test -p lingtai-server --test static_ui nav_menu_entries_and_role_trim_markers
cargo test -p lingtai-server --test retired_memory_graph app_graph_page_is_404
```

Expected：两条都 FAIL——第一条报 `common.js 残留已退役入口 "/app/graph"`，第二条报 `/app/graph 应已摘线`（实际 200）。

- [ ] **Step 2: 删页面与入口**

1. 删 `static/html/graph.html`、`static/js/graph.js`。
2. `static/js/common.js`：删 `MENU` 里的 `  ["/app/graph", "graph", t("nav.graph")],` 一行与 `ICONS` 里的 `  graph: '<circle cx="5" …` 一行（`graph` 图标键只有那一行在用）。
3. `static/js/memory-detail.js`：删 `<a class="lt-btn sm" href="/app/graph?seed=${encodeURIComponent(m.id)}">${t("mem.graph.link")}</a>` 一行。
4. `static/js/i18n.js`：按键名删行，zh、en 字典各一份——`gph.` 前缀二十一键（`gph.nbr.h1` 到 `gph.count`；zh 在「login.failed」之后、「exp.title」之前，en 同序）、`nav.graph`、`mem.graph.link`。
5. `static/css/app.css`：删 `/* 记忆图谱：悬停浮层（节点元数据 / 边 reason） */` 与 `.gph-tip { … }` 整块。
6. `crates/lingtai-server/src/ui.rs`：删 `SHELL_TITLE_KEYS` 里的 `    ("记忆图谱 · 灵台", "shell.title.graph"),`；`crates/lingtai-server/locales/ui.yml`：删 `shell.title.graph:` 段三行（zh、en 各一行）。

- [ ] **Step 3: `crates/lingtai-server/tests/static_ui.rs` 其余改动**

1. 静态资产路由用例里的 `        ("/app/graph", "text/html; charset=utf-8"),` 一行删。
2. `graph_and_export_pages_wired`（连 rustdoc）整体换成两例：

```rust
/// 导出页的静态移植面：壳页引自己的模块，模块消费导出数据面端点，文案键
/// 双语在场。
#[test]
fn export_page_wired() {
    let read = |p: &str| std::fs::read_to_string(p).unwrap_or_else(|e| panic!("{p} readable: {e}"));
    let export_html = read("static/html/export.html");
    assert!(
        export_html.contains("/static/js/export.js"),
        "export.html 应引 export.js"
    );
    let export_js = read("static/js/export.js");
    for marker in ["/api/export?", "with_transcripts", "max_chars"] {
        assert!(export_js.contains(marker), "export.js 缺标记 {marker:?}");
    }
    let i18n = read("static/js/i18n.js");
    for key in ["exp.title", "exp.t0"] {
        assert!(i18n.matches(key).count() >= 2, "i18n 缺双语键 {key:?}");
    }
}

/// cytoscape 前端库的唯一消费方是实体页：壳页引 vendored 文件、模块在
/// 关系非空时渲染图区。
#[test]
fn entity_page_owns_vendored_cytoscape() {
    let html =
        std::fs::read_to_string("static/html/entities.html").expect("entities.html readable");
    assert!(
        html.contains("vendor/cytoscape.min.js"),
        "entities.html 应引 vendored cytoscape"
    );
    let js = std::fs::read_to_string("static/js/entities.js").expect("entities.js readable");
    assert!(js.contains("#ent-graph"), "entities.js 应有图区容器 #ent-graph");
}
```

3. 删 `graph_layout_keeps_hop_rings`、`graph_labels_truncated_and_old_canvas_freed`、`graph_stale_responses_do_not_land` 三例（连 rustdoc）。
4. `scope_values_render_through_scope_module` 的条目表里删 `static/js/graph.js` 那一条（四行）。
5. `crates/lingtai-server/tests/retired_ui.rs` 模块头 L10–11 的 `图谱两页对应 `/app/graph` 与 `/app/entities`，导出页对应` 改成 `实体图谱页对应 `/app/entities`，导出页对应`，并在该句后补 `；已退役的 `GET /api/graph` 与 `/app/graph` 由 tests/retired_memory_graph.rs 锁`。

- [ ] **Step 4: 浏览器级脚本（只改不跑）**

`scripts/ui-verify/suite-pages.cjs`
1. L1 头注释 `/ 侧栏与角色裁剪 / 记忆图谱页 / 导出页 /` → `/ 侧栏与角色裁剪 / 实体页图区 / 导出页 /`。
2. L49 退役路由清单开头加两项：`"/api/graph", "/api/graph?seed=01AAAAAAAAAAAAAAAAAAAAAAAA",`。
3. L53–59 的 `for (const p of ["/app/graph", "/app/export"]) {…}` 改成先断言退役再留导出页：

```js
  {
    const r = await fetch(base + "/app/graph");
    check("退役页 /app/graph → 404", r.status === 404, `status=${r.status}`);
  }
  for (const p of ["/app/export"]) {
```

4. L94 的分节注释 `// ---- 建数据：S–A–B 链 + 孤点 X；bob 普通账号、root 超管账号 ----` → `// ---- 建数据：S（标题含 HTML 字符）；bob 普通账号、root 超管账号 ----`；L106–108 的 `const A = …`、`const B = …`、`const X = …` 三行删（只被图谱页用到），`S` 留给记忆详情页的断言。L115–129 建数据：直插的从「图谱边」换成「实体图」——

```js
  // 实体图没有 REST 写入口：停服后直插 sqlite，再起服（team:demo 下两实体一关系）
  await serve.stop();
  const db = path.join(serve.dataDir, "lingtai.db");
  const sq = (v) => String(v).replace(/'/g, "''"); // SQL 字面量转义
  const E1 = "01J9AAAAAAAAAAAAAAAAAAAAAA0";
  const E2 = "01J9BBBBBBBBBBBBBBBBBBBBBB0";
  const run = (sql) => execFileSync("sqlite3", [db, sql]);
  run(`INSERT INTO entities (id, name, scope, type, created_at) VALUES ('${E1}','lingtai','team:demo','project','2026-01-01T00:00:00Z');`);
  run(`INSERT INTO entities (id, name, scope, type, created_at) VALUES ('${E2}','postgresql','team:demo',NULL,'2026-01-01T00:00:00Z');`);
  run(`INSERT INTO entity_relations (src_id, dst_id, predicate, source_memory_id, scope, created_at) VALUES ('${E1}','${E2}','依赖','${sq(S)}','team:demo','2026-01-01T00:00:00Z');`);
  await serve.start();
```

5. L131 分节注释 `// ---- B. 超管：侧栏 / 图谱页 ----` → `// ---- B. 超管：侧栏 / 实体页图区 ----`；L139–143 的「侧栏含 /app/graph 与 /app/export」改成两条：

```js
    check("侧栏含 /app/export", hrefs.includes("/app/export"), hrefs.join(" "));
    check("侧栏无记忆图谱入口", !hrefs.includes("/app/graph"), hrefs.join(" "));
```

6. 删 L182（`    await page.goto(base + "/app/graph");`）到 L343（竞态块的收尾 `    }`）整段，原位放入：

```js
    // 实体页图区（cytoscape 的唯一消费方）：team:demo 下两实体一关系
    await page.goto(base + "/app/entities");
    await page.waitForSelector("#toolbar input[name='scope']");
    await page.fill("#toolbar input[name='scope']", "team:demo");
    await page.click("#toolbar button[type='submit']");
    await page.waitForSelector("tr.rowlink");
    await page.click("tr.rowlink");
    await page.waitForSelector("#ent-graph canvas", { timeout: 15000 });
    await sleep(300);
    const est = await cyState(page);
    check(
      "实体页图区：2 节点 1 边渲染",
      est && est.nodes.length === 2 && est.edges.length === 1,
      est ? `${est.nodes.length}n ${est.edges.length}e` : "no cy",
    );
```

7. L344–351（「记忆详情页有图谱入口」）换成：

```js
    // 记忆详情页：标题含 HTML 字符须以文本呈现（原图谱页的转义断言挪到这里）
    await page.goto(base + `/app/memories/detail?id=${S}`);
    await page.waitForSelector(".actions-row");
    const headText = await page.textContent("#page-body .lt-card-head span");
    check(
      "记忆详情页：标题经转义（不出现 <b> 元素）",
      !(await page.$("#page-body .lt-card-head b")) && headText.includes("<b>含标记</b>"),
      headText,
    );
    // 记忆详情页不再有图谱入口
    const glink = await page.$eval(".actions-row", (el) => {
      const a = el.querySelector('a[href^="/app/graph"]');
      return a ? a.getAttribute("href") : null;
    });
    check("记忆详情页无图谱入口", glink === null, String(glink));
```

8. L417 `check("普通用户：工作台组保留图谱入口", hrefs.includes("/app/graph"));` → `check("普通用户：工作台组无记忆图谱入口", !hrefs.includes("/app/graph"), hrefs.join(" "));`
9. L469–476（en 下图谱页文案两条）换成：

```js
    // 语言切换（en）下实体页 title
    await page.context().addCookies([{ name: "lt-lang", value: "en", url: base }]);
    await page.goto(base + "/app/entities");
    await page.waitForSelector("#toolbar input[name='scope']");
    const enTitle = await page.title();
    check("en：实体页 title 服务端换译", enTitle === "Entities · LingTai", enTitle);
```

L470 原有的 `addCookies` 一行包含在上面（不要重复加）。`cyState`、`window.__cys` 捕获钩子、`S` 的播种与两个账号（`bobTok`、`rootTok`）都不动。

`scripts/ui-verify/suite-console.cjs`：L291 注释 `（datalist）：检索 / 实体 / 图谱` → `（datalist）：检索 / 实体`；删 L295 `` [`/app/graph?seed=${teamMem}`, 'input[name="scope"]'], `` 一行。
`scripts/ui-verify/run.cjs` L362：`页面套件要用 sqlite3 命令直插图谱边——请先安装 sqlite3` → `页面套件要用 sqlite3 命令直插实体图数据——请先安装 sqlite3`。

- [ ] **Step 5: 定向测试与 lint**

```bash
export PATH="/opt/homebrew/opt/libpq/bin:/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
export CARGO_TARGET_DIR=/private/tmp/lt-occam2-target
cd /private/tmp/lt-occam2-wt
node --check scripts/ui-verify/suite-pages.cjs
node --check scripts/ui-verify/suite-console.cjs
node --check scripts/ui-verify/run.cjs
cargo fmt --all
cargo test -p lingtai-server --test static_ui --test retired_memory_graph --test retired_ui
cargo test -p lingtai-server --lib shell_title_key_covers_every_static_shell
cargo test -p lingtai-server --lib ui_yml_has_no_dead_keys
cargo check --workspace --all-targets
cargo clippy -p lingtai-server --all-targets -- -D warnings
cargo fmt --all -- --check
grep -rnE 'gph\.|nav\.graph|mem\.graph\.link|shell\.title\.graph|graph\.html|graph\.js' crates/lingtai-server/static crates/lingtai-server/src crates/lingtai-server/locales
```

Expected：三条 `node --check` 无输出（退出码 0）；Step 1 的两把锁转绿，`static_ui` 全绿（含 `i18n_js_dict_keys_parity`、`i18n_js_keys_bidirectional_guard`、新 `entity_page_owns_vendored_cytoscape`）；两条 `--lib` 过；末尾 grep 零命中。

- [ ] **Step 6: 提交**

```bash
export PATH="/opt/homebrew/opt/libpq/bin:/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
export CARGO_TARGET_DIR=/private/tmp/lt-occam2-target
cd /private/tmp/lt-occam2-wt
git add -A crates/lingtai-server scripts/ui-verify
git commit -m "refactor(web): /app/graph 页与入口退役——删壳页、模块、文案键与图标，记忆详情页去图谱邻域按钮；浏览器级页面套件改验实体页图区与退役 404"
```

---

### Task 4: 配置、装配与 `neo4j_password` 密钥位退役

**Files:**
- Modify: `crates/lingtai-server/src/config.rs`、`crates/lingtai-server/src/lib.rs`（再导出）、`crates/lingtai-server/src/storage.rs`
- Modify: `config.example.toml`、`config.server.example.toml`
- Modify: `crates/lingtai-server/src/config/tests.rs`、`crates/lingtai-server/tests/dream_sched.rs`、`crates/lingtai-server/tests/system.rs`、`crates/lingtai-server/tests/retired_memory_graph.rs`
- Modify: `crates/lingtai-server/src/api/system.rs`、`crates/lingtai-server/static/js/system.js`、`crates/lingtai-server/static/js/i18n.js`

**Interfaces:**
- Removed: 结构体 `LinkCfg` / `GraphCfg` / `Neo4jCfg`、字段 `DreamCfg.link` / `StorageCfg.graph` / `PostgresCfg.graph_backend`、`SecretsConfigured.neo4j_password`、serve 装配函数 `attach_neo4j` / `mount_neo4j`。
- `/api/system/config` 的 wire：`auth.secrets` 少 `neo4j_password` 一个键（九类里去一类，余八类）；前端 `system.js` 的密钥表同步少一行。
- `open_lingtai` 不再按图后端分形态：SQLite 走 `Lingtai::open_with_dims`，PG 走守卫或无守卫连接后 `Lingtai::open_with_backend`。
- 残留的 `[storage.postgres] graph_backend`、`[storage.graph]`（含 `neo4j` 子表）、`[dream.link]` 一律在 TOML 解析层被拒并指名键：依次报 `unknown field \`graph_backend\``、`unknown field \`graph\``、`unknown field \`link\``。

- [ ] **Step 1: 先写两把锁，确认它们失败**

1. `crates/lingtai-server/src/config/tests.rs`，在 `retired_feedback_keys_are_rejected` 之后新增：

```rust
/// 已退役的记忆图谱配置（图后端回落键、图谱权威段、Neo4j 连接参数、
/// 链接级参数段）：配置里残留即解析失败并指名键（不设兼容期）。
#[test]
fn retired_memory_graph_keys_are_rejected() {
    for (src, key) in [
        (
            "[storage.postgres]\ngraph_backend = \"relational\"\n",
            "graph_backend",
        ),
        ("[storage.graph]\ngraph_backend = \"neo4j\"\n", "graph"),
        (
            "[storage.graph.neo4j]\nuri = \"neo4j://127.0.0.1:7687\"\n",
            "graph",
        ),
        ("[dream.link]\ntop_n = 4\n", "link"),
    ] {
        let err = toml::from_str::<ServeConfig>(src).expect_err("退役键应被拒");
        assert!(
            err.to_string().contains(&format!("unknown field `{key}`")),
            "已退役键应被拒且指名：{src:?}（{key}）→ {err}"
        );
    }
}
```

2. `crates/lingtai-server/tests/retired_memory_graph.rs` 末尾追加：

```rust
/// `/api/system/config` 的密钥位随 Neo4j 连接参数退役：`auth.secrets`
/// 不再有 `neo4j_password` 键（删键而非恒 false——读图能区分「未配」与
/// 「已退役」）。
#[tokio::test]
async fn system_config_drops_neo4j_password_flag() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let resp = req(&app, "GET", "/api/system/config").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert!(
        v["auth"]["secrets"].get("neo4j_password").is_none(),
        "secrets 不应有 neo4j_password：{}",
        v["auth"]["secrets"]
    );
}
```

```bash
export PATH="/opt/homebrew/opt/libpq/bin:/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
export CARGO_TARGET_DIR=/private/tmp/lt-occam2-target
cd /private/tmp/lt-occam2-wt
cargo test -p lingtai-server --lib retired_memory_graph_keys_are_rejected
cargo test -p lingtai-server --test retired_memory_graph system_config_drops_neo4j_password_flag
```

Expected：两条都 FAIL——第一条 `退役键应被拒`（四段配置现在都能解析），第二条 `secrets 不应有 neo4j_password`。

- [ ] **Step 2: `crates/lingtai-server/src/config.rs`**

删：`DreamCfg.link` 字段（连三行 rustdoc）；`LinkCfg` 结构体与它的 `impl Default`；`StorageCfg.graph` 字段（连 rustdoc）；`GraphCfg`、`Neo4jCfg` 两个结构体（连 rustdoc 与 derive）；`PostgresCfg.graph_backend` 字段（连 rustdoc）；`StorageCfg::default` 里的 `graph: GraphCfg::default(),`（连上方两行注释）；`PostgresCfg::default` 里的 `graph_backend: "relational".into(),`（连上方两行注释）；`DreamCfg::default` 里的 `link: LinkCfg::default(),`。

改（子串替换）：
- DreamCfg rustdoc：`接 `link`\n///（链接级第七位参数，见 [`LinkCfg`]——整段缺省时链接级照跑缺省参数）。\n/// 接 `audit_on_write`` → `接 `audit_on_write``
- DreamCfg rustdoc：`[`EntityGraphCfg`]——link 之后同轮的` → `[`EntityGraphCfg`]——profile 之后同轮的`
- `promote` 字段：`true = link 之后同轮跑` → `true = entity 之后同轮跑`
- `entity_graph` 字段：`[`EntityGraphCfg`]）——link 之后同轮的三元组抽取 pass。` → `[`EntityGraphCfg`]）——profile 之后同轮的三元组抽取 pass。`
- `EntityGraphCfg` rustdoc：`实体图谱）：link 之后\n/// 同轮的三元组抽取 pass 参数。` → `实体图谱）：profile 之后\n/// 同轮的三元组抽取 pass 参数。`；`enabled` 字段：`true = link 之后同轮跑` → `true = profile 之后同轮跑`

`crates/lingtai-server/src/lib.rs` 的 `pub use config::{…}` 去掉 `GraphCfg`、`LinkCfg`、`Neo4jCfg` 三个名（其余不动，交给 rustfmt 排版）。

- [ ] **Step 3: 两份样例配置同步删键**

- `config.example.toml`：删 `[storage.postgres]` 段里的 `graph_backend = "relational"  # …` 一行及其后六行续注释（L120–126）；删「图谱面权威段」注释块 L133–143 连同其后的空行（L144；`guard_probe_secs` 注释后已有一个空行，保留那一个）；删 `[dream.link]` 段四行（L269–275）连同其后的空行（L276）。
- `config.server.example.toml`：删 `graph_backend = "relational"  # …` 一行及四行续注释（L95–99）；删注释块 L105–114 连同其后的空行（L115）；删 `[dream.link]` 段（L157–160）连同其后的空行（L161）。

- [ ] **Step 4: `crates/lingtai-server/src/storage.rs`**

1. 模块头 L1–2 `（`open_lingtai`——图后端\n//! 挂载/守卫探活）` → `（`open_lingtai`）`；删 `use lingtai_graph::GraphBackend;`。
2. `open_lingtai` 的 rustdoc 删「（spec §12.20）图后端选择**前置统一收口**…」一段（L60–63 及其前的那行 `///`）。函数体换成：

```rust
/// 未知 backend 取值同样报错。
pub async fn open_lingtai(cfg: &ServeConfig) -> anyhow::Result<(Arc<Lingtai>, StorageKind)> {
    let dims = embedding_dims(cfg);
    let data_dir = PathBuf::from(&cfg.storage.data_dir);
    let kind = StorageKind::parse(&cfg.storage.backend)?;
    // 集群角色校验第 1 刀（storage 分派前，sqlite 形态
    // bm25 传 None）——role ∈ {api, worker} 仅支持 PG；PG 分支 bm25
    // 解析后二次调用（幂等无害），补第 2 刀 api 禁 tantivy。
    validate_cluster_role(cfg, None)?;
    let lt = match kind {
        StorageKind::Sqlite => Lingtai::open_with_dims(&data_dir, dims)
            .with_context(|| format!("open lingtai sqlite data dir {}", data_dir.display()))?,
        StorageKind::Postgres => {
            let pg = &cfg.storage.postgres;
            let dsn = pg.dsn.as_deref().ok_or_else(|| {
                anyhow::anyhow!(
                    "storage.backend = \"postgres\" 但 [storage.postgres] dsn 未配置\
                     （R-M3-1：明确报错退出，不回退 sqlite）"
                )
            })?;
            // bm25_backend 归一（未知取值启动报错，
            // serve/cli 两入口同源经本工厂收口——cli 的 serve 子命令读同
            // 形 TOML 后走 [`crate::run`] → 本函数）
            let bm25 = lingtai_store::pg::Bm25Backend::parse(&pg.bm25_backend)?;
            // api 禁 tantivy（分派前已查过 sqlite 面，
            // 函数幂等——all+PG 二次调用无害）。
            validate_cluster_role(cfg, Some(bm25))?;
            // 守卫降位——api 角色走 unguarded（不持锁不占
            // 守卫连接，同库可与持锁 worker 并存）；all/worker 照旧持锁
            // （advisory lock 语义 = 一库一调度器持有者，fail-fast
            // 不回归）
            let store = if cfg.server.role.runs_schedulers() {
                PgStore::connect_with_pool(dsn, dims, pg.max_pool, bm25).await?
            } else {
                PgStore::connect_with_pool_unguarded(dsn, dims, pg.max_pool, bm25).await?
            };
            // 守卫连接 split-brain 探活——周期经守卫连接自身跑锁持有自检；
            // 失败/失锁 → 生产闭包 error! + exit(1) fail-closed（宁可停服
            // 不可双写；测试注入面在 lingtai-store pg 用例）。guard_probe_secs=0
            // → 不 spawn（逃生舱，回退为不探活）；成功静默零日志。api 角色不持
            // 守卫连接，不 spawn 探活（core 侧对 None 形态亦短路——双保险）。
            let _probe = if cfg.server.role.runs_schedulers() {
                store.spawn_guard_probe(
                    pg.guard_probe_secs,
                    Arc::new(|msg: &str| {
                        tracing::error!("{msg}");
                        std::process::exit(1);
                    }),
                )
            } else {
                None
            };
            Lingtai::open_with_backend(&data_dir, Arc::new(store))
                .await
                .with_context(|| {
                    format!(
                        "open lingtai on postgres store (data dir {})",
                        data_dir.display()
                    )
                })?
        }
    };
    Ok((Arc::new(lt), kind))
}
```

3. 删 `attach_neo4j`、`mount_neo4j` 两个函数（连 rustdoc）。`use anyhow::Context;` 仍被用，留。

- [ ] **Step 5: `/api/system/config` 的密钥位**

- `crates/lingtai-server/src/api/system.rs`：`SecretsConfigured` 删 `pub neo4j_password: bool,`；构造处删 `neo4j_password: cfg.storage.graph.neo4j.password.is_some(),`；wire 处删 `"neo4j_password": s.neo4j_password,`；rustdoc `九类 secrets` → `八类 secrets`。
- `crates/lingtai-server/static/js/system.js`：`SECRET_KEYS` 删 `  ["neo4j_password", () => t("system.sec.neo4j_password")],`；注释 `密钥九位键序` → `密钥八位键序`。
- `crates/lingtai-server/static/js/i18n.js`：按键名删 `system.sec.neo4j_password` 两行（zh「图数据库密码」、en「Neo4j password」）。

- [ ] **Step 6: 其余测试面**

`crates/lingtai-server/src/config/tests.rs`
1. 删 L362–581 整段：两行分节注释（`// ---- M23（spec §12.19）…`、`// ---- M24（spec §12.20）…`）与九项——`config_graph_backend_defaults_to_relational`、`config_storage_graph_section_parses`、`factory_postgres_unknown_graph_backend_errors_clearly`、`factory_postgres_age_backend_opens_end_to_end`、夹具 `neo4j_env_cfg`、`factory_sqlite_age_rejected_clearly`、`factory_neo4j_missing_params_error_names_key`、`factory_neo4j_unreachable_errors_clearly`、`factory_sqlite_neo4j_opens_end_to_end`（各连 rustdoc）。
2. `reference_config_effective_keys`：删 `"storage.postgres.graph_backend",`、`"dream.link.top_n",`、`"dream.link.sim_floor",` 三项与注释 `// [dream.link] / [dream.entity_graph]` 里的 `[dream.link] / `（注释留 `// [dream.entity_graph]`）；rustdoc `（67 具名——` → `（73 具名——`；rustdoc `[auth.oauth]`/`[search.type_weights]`/\n/// `[storage.graph]` 族与可选键如 `server.auth_token`/\n/// `dream.encode_prompt`）` → `[auth.oauth]`/`[search.type_weights]` 与可选键如\n/// `server.auth_token`/`dream.encode_prompt`）`。
3. `assert_capability_sections_documented`：删 `"[storage.graph]",`、`"[storage.graph.neo4j]",` 两项。
4. `example_config_effective_keys_frozen` rustdoc `（80 具名键）` → `（73 具名键）`；`server_example_template_parses` rustdoc `（81 具名键——` → `（74 具名键——`。
5. `unknown_keys_are_rejected_in_every_section`：删 `"[storage.graph]",`、`"[storage.graph.neo4j]",`、`"[dream.link]",` 三项（这三段现在报的是段名 `graph` / `link` 而不是 `bogus_key`，不删会把它们误记成「未拒未知键的段」）。

`crates/lingtai-server/tests/dream_sched.rs`：删 L101–112（`// 链接级参数（M21，第七位）…` 起到 `assert_eq!(cfg.dream.link.sim_floor, 0.35);` 止）。
`crates/lingtai-server/tests/system.rs`：密钥清单删 `        "neo4j_password",` 一行。

- [ ] **Step 7: 定向测试与 lint**

```bash
export PATH="/opt/homebrew/opt/libpq/bin:/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
export CARGO_TARGET_DIR=/private/tmp/lt-occam2-target
cd /private/tmp/lt-occam2-wt
cargo fmt --all
cargo test -p lingtai-server --lib config::tests
cargo test -p lingtai-server --test retired_memory_graph --test dream_sched --test system
cargo test -p lingtai-server --test static_ui
cargo test -p lingtai-server --lib
cargo check --workspace --all-targets
cargo clippy -p lingtai-server --all-targets -- -D warnings
cargo fmt --all -- --check
grep -rnE 'LinkCfg|GraphCfg|Neo4jCfg|neo4j_password|dream\.link\.|graph_backend|attach_neo4j|mount_neo4j' crates/lingtai-server crates/lingtai-cli config.example.toml config.server.example.toml
```

Expected：Step 1 的两把锁转绿；`config::tests` 全绿（含 `example_config_effective_keys_frozen`、`server_example_template_parses`、`repo_config_samples_parse_strictly`、`unknown_keys_are_rejected_in_every_section`）；`--lib` 全绿；末尾 grep 只剩两把锁自己——`crates/lingtai-server/src/config/tests.rs` 的 `retired_memory_graph_keys_are_rejected`（ TOML 片段里的 `graph_backend`）与 `crates/lingtai-server/tests/retired_memory_graph.rs` 的 `system_config_drops_neo4j_password_flag`（缺席断言里的 `neo4j_password`）。（`lingtai-graph`、`lingtai-memory`、`lingtai-store` 里提到 `graph_backend` 的 rustdoc 随 Task 5 / Task 6 删，本任务的 grep 不扫这三个 crate。）

- [ ] **Step 8: 提交**

```bash
export PATH="/opt/homebrew/opt/libpq/bin:/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
export CARGO_TARGET_DIR=/private/tmp/lt-occam2-target
cd /private/tmp/lt-occam2-wt
git add -A crates/lingtai-server config.example.toml config.server.example.toml
git commit -m "refactor(server): 图谱配置与装配退役——删 [dream.link] / [storage.graph] / [storage.postgres] graph_backend 三处配置，open 链收成不分形态，/api/system/config 去 neo4j_password；两份样例配置同步删键，加退役键拒绝锁"
```

---

### Task 5: 图谱后端适配层与门面四方法退役

**Files:**
- Modify: `crates/lingtai-graph/src/lib.rs`（整文件换成模块声明 + 再导出）、`crates/lingtai-graph/src/service.rs`、`crates/lingtai-graph/Cargo.toml`
- Modify: 根 `Cargo.toml`、`Cargo.lock`（去 `neo4rs`；lock 由构建自动收敛）
- Modify: `crates/lingtai-memory/src/facade.rs`（四方法、别名 import、两处注释）
- Delete: `crates/lingtai-memory/tests/graph_default.rs`（缺省 `RelationalGraph` 与 `graph_neighborhood` 的用例）

**Interfaces:**
- Removed: `lingtai_graph::{GraphBackend, GraphBackendKind, GraphEdge, GraphNode, SubGraph, EdgeMirrorHook, RelationalGraph, AgeGraph, Neo4jGraph}`；`GraphService::{graph, edge_mirror}` 两字段与 `set_graph_backend` / `set_edge_mirror` / `replace_edges` / `graph_neighborhood` 四方法；`Lingtai::{set_graph_backend, set_edge_mirror, replace_edges, graph_neighborhood}`；workspace 依赖 `neo4rs`。
- Kept: `lingtai_graph::{GraphService, graph_hits_anchor, GraphHit, EntityNode, EntitySubGraph, MIN_MATCH_CHARS}`；`GraphService::{new, set_entity_graph_query, entity_graph_enabled, entity_graph_hops, search_graph_hits, entity_neighborhood}`；`Lingtai` 的 `pub graph: GraphService` 字段与五个实体面方法。
- 本刀没有可先写的行为锁：契约删除由编译器把关——门面与服务先删调用面（此时无人调用，编译仍过），再删定义；`cargo check --workspace --all-targets` 过即绿。`tests/graph_hits.rs` 十例不动，是实体面未受影响的证据。

- [ ] **Step 1: `crates/lingtai-graph/src/lib.rs` 整文件替换**

```rust
//! 图谱域（实体面）：检索 graph_hits 管线（[`hits`]）与图谱域服务
//! （[`service::GraphService`]——实体图谱查询面参数与邻域装配）。记忆边
//! 图谱的查询后端适配层已退役；`memory_edges` 表停写不删。

pub mod hits;
pub mod service;

pub use hits::{EntityNode, EntitySubGraph, GraphHit, MIN_MATCH_CHARS, graph_hits_anchor};
pub use service::GraphService;
```

（2771 行里的三实现、`GraphBackendKind`、`EdgeMirrorHook`、AGE / Neo4j 真库夹具与全部内嵌测试随整文件消失；`hits.rs` 不动。）

- [ ] **Step 2: `crates/lingtai-graph/src/service.rs`**

模块头换成：

```rust
//! 图谱域服务：实体图谱查询面参数 + store 视图——Lingtai 门面实体图谱方法族
//! 与检索 graph_hits 的领域实现（门面方法一行委托，setter 由 serve 启动
//! 注入）。
```

imports：`use lingtai_store::backend::{Entity, NewEdge, StoreBackend, normalize_entity_name};` 去掉 `NewEdge`；删 `use crate::{EdgeMirrorHook, GraphBackend, RelationalGraph, SubGraph};`。结构体与 `new` 换成：

```rust
/// 图谱域服务（owned 形态持 [`Store`] 视图——与 Lingtai 门面 store 槽
/// 同一后端 Arc）。实体图谱参数槽保留 RwLock（setter 运行时注入语义
/// 不变）；读取克隆快照，不跨 await 持锁。
pub struct GraphService {
    /// 实体图谱查询面参数（`[dream.entity_graph]` 的消费侧快照，产图侧
    /// 接线同键）：`(enabled, hops)`。缺省 `(false, 1)` = graph_hits 恒空
    /// （REST/MCP wire 键不出现，零漂移）；serve 启动经
    /// [`Self::set_entity_graph_query`] 注入，REST `/api/search` 与 MCP
    /// memory_search 两面同读本槽（配置单点，不各自持配置副本）。hops
    /// 消费时钳 `1..=2`（0 → 1、>2 → 2——`ensure_edge_hops` / serve
    /// `DreamCfg::entity_graph_hops` 同口径）。
    entity_graph: RwLock<(bool, u32)>,
    /// 存储视图（from_arc 共享同一后端 Arc）。
    store: Store,
}

impl GraphService {
    /// 缺省装配：实体图谱查询面关（enabled=false，`[dream.entity_graph]` 缺省一致）。
    pub fn new(store: Arc<dyn StoreBackend>) -> Self {
        Self {
            entity_graph: RwLock::new((false, 1)),
            store: Store::from_arc(store),
        }
    }
```

（`entity_graph` 字段连 rustdoc 原样保留；`graph`、`edge_mirror` 两字段连 rustdoc 删。）删四个方法：`set_graph_backend`、`set_edge_mirror`、`replace_edges`、`graph_neighborhood`（各连 rustdoc）。`set_entity_graph_query` 起到文件末尾的方法不动，只改两处提及：
- `expired_ids` 的 rustdoc：`TTL 过期记忆 id 集（双处样板收口：\n    /// [`Self::graph_neighborhood`] 与 [`Self::entity_neighborhood`] 共用\n    /// 同口径）：` → `TTL 过期记忆 id 集（[`Self::entity_neighborhood`] 的\n    /// TTL 滤边样板）：`
- `entity_neighborhood` 体内的注释 `批取样板收口进\n        // [`Self::expired_ids`]——本面与 graph_neighborhood 共用同口径）：` → `批取样板收口进\n        // [`Self::expired_ids`]——与 graph_hits 同口径）：`

- [ ] **Step 3: 依赖**

`crates/lingtai-graph/Cargo.toml` 改成：

```toml
[package]
name = "lingtai-graph"
edition.workspace = true
rust-version.workspace = true
version.workspace = true
license.workspace = true

[dependencies]
lingtai-store.workspace = true
chrono.workspace = true
anyhow.workspace = true
tracing.workspace = true

[dev-dependencies]
lingtai-types.workspace = true
tokio.workspace = true
async-trait.workspace = true
tempfile.workspace = true
# tests/graph_hits.rs 的 TouchFail 全量转发 impl：latest_event_payloads
# 签名含 serde_json::Value（批 13b T5 实测所需——plan「graph Cargo 零改」
# 漏记此面，记档偏离）
serde_json.workspace = true
```

（`sqlx` 只被 AGE 实现用、`neo4rs` 只被 Neo4j 实现用，删；`async-trait` 只剩测试替身在用，降 dev-dep；`lingtai-types`、`tokio` 只剩 `tests/graph_hits.rs` 在用，降 dev-dep；原 dev-dep `lingtai-store = { path = "../lingtai-store", features = ["test-util"] }` 连两行注释删——它服务的 AGE 并发建图夹具已不在。）
根 `Cargo.toml` 删 L48–50（`# Neo4j bolt 驱动——GraphBackend 第三实现`、`# Neo4jGraph 的连接面（原生参数绑定，无转义拼接注入面）`、`neo4rs = "0.8"`）。

- [ ] **Step 4: `crates/lingtai-memory/src/facade.rs`**

- 删 `use lingtai_graph as graph;`（L11）；`use lingtai_store::backend::{MemoryOrder, NewEdge, ScopeView, StoreBackend, TranscriptUpsert, VersionRow};` 去掉 `NewEdge`。
- `graph` 字段 rustdoc `图谱域服务（查询后端/边镜像/实体图谱参数三槽 + 消费面方法族` → `图谱域服务（实体图谱查询面参数 + 消费面方法族`；构造处注释 `// 图谱域服务缺省装配（RelationalGraph 挂本 store / 边镜像\n            // None / 实体图谱查询面关——三槽缺省态见 GraphService::new）` → `// 图谱域服务缺省装配（实体图谱查询面关——缺省态见 GraphService::new）`。
- 删 `set_graph_backend`、`set_edge_mirror`、`replace_edges`、`graph_neighborhood` 四个方法（各连 rustdoc）；`set_entity_graph_query` 起的五个实体面方法不动。
- 删 `crates/lingtai-memory/tests/graph_default.rs`。

- [ ] **Step 5: 定向测试与 lint**

```bash
export PATH="/opt/homebrew/opt/libpq/bin:/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
export CARGO_TARGET_DIR=/private/tmp/lt-occam2-target
cd /private/tmp/lt-occam2-wt
cargo fmt --all
cargo test -p lingtai-graph
cargo test -p lingtai-memory --lib
cargo test -p lingtai-server --test entities_graph --test retired_memory_graph --test static_ui
cargo check --workspace --all-targets
cargo clippy -p lingtai-graph -p lingtai-memory --all-targets -- -D warnings
cargo fmt --all -- --check
grep -c -i neo4rs Cargo.lock
grep -rnE 'GraphBackend|GraphBackendKind|RelationalGraph|AgeGraph|Neo4jGraph|EdgeMirrorHook|graph_neighborhood|set_graph_backend|set_edge_mirror|neo4rs' crates Cargo.toml | grep -v '^crates/lingtai-store/'
wc -l crates/lingtai-graph/src/lib.rs
```

Expected：`lingtai-graph` 十例全过；memory `--lib` 全绿；server 三文件全绿；check / clippy / fmt 干净；`Cargo.lock` 的 neo4j 计数输出 `0`；grep 零命中（`lingtai-store` 里 `pg/mod.rs`、`pg/entity_graph.rs` 两条提到 `AgeGraph` 的 rustdoc 随 Task 6 的钩子一起删，本任务的 grep 先把它排除在外）；`lib.rs` 行数 9。

- [ ] **Step 6: 提交**

```bash
export PATH="/opt/homebrew/opt/libpq/bin:/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
export CARGO_TARGET_DIR=/private/tmp/lt-occam2-target
cd /private/tmp/lt-occam2-wt
git add -A Cargo.toml Cargo.lock crates/lingtai-graph crates/lingtai-memory
git commit -m "refactor(graph): 图谱后端适配层退役——删 GraphBackend 三实现与边镜像钩子，GraphService 与门面各减四方法，去 neo4rs 依赖；crate 只剩实体面"
```

---

### Task 6: 存储契约两方法退役（`edges_for` / `replace_edges`）

**Files:**
- Modify: `crates/lingtai-store/src/backend/{trait_def,rows,validators,mod,tests}.rs`、`crates/lingtai-store/src/views.rs`
- Modify: `crates/lingtai-store/src/sqlite/{entity_graph,backend_bridge,mod,memories,migrations}.rs`、`crates/lingtai-store/src/pg/{entity_graph,backend_bridge,mod,memories,migrations}.rs`
- Modify: `crates/lingtai-store/src/test_support.rs`、`src/dual_tests/{harness,entity_graph,migrations,compliance,pg_connect}.rs`、`src/sqlite/tests/{transcripts,export_purge}.rs`
- Modify（测试替身的转发）: `crates/lingtai-graph/tests/graph_hits.rs`、`crates/lingtai-memory/tests/hybrid.rs`、`crates/lingtai-mcp/tests/direct.rs`

**Interfaces:**
- Removed: `StoreBackend::{edges_for, replace_edges}`、行类型 `Edge` / `NewEdge`、`canonical_edge` / `ensure_edge_input` / `ensure_edge_scopes`、`EntitiesRef::{replace_edges, edges_for}`、PG 的 `EdgeSyncHook` 与 `PgStore::set_edge_sync` / `edge_sync` 字段、SQLite 侧 `row_to_edge` / `fetch_scope_map`、测试夹具 `test_support::new_edge`。
- Kept：`ensure_edge_hops`（`relations_from_entities` 两后端在用；报错文案去掉 `edges_for` 字样）、`PurgeCounts.edges`、`memory_edges` 的建表与自愈迁移、purge 与合规清除里的删行、`schema_status.rs` 的表清单。
- 新增测试夹具（都在 `cfg(test)` / `test-util` 门内）：异步 `test_support::{seed_edge, edges_touching}`（双后端用例直插 / 直数存量边行）、同步 `sqlite::tests::transcripts::{seed_edge, edges_touching}`。
- 本刀同样由编译器把关：契约方法一删，三处测试替身的转发与所有 DAO 用例立即编译红，逐处删净后转绿。

- [ ] **Step 1: 契约、行类型、校验、视图**

`crates/lingtai-store/src/backend/trait_def.rs`
- L1 `//! backend 契约本体：StoreBackend trait（120 法签名，方法族分档注释随体）。` → `//! backend 契约本体：StoreBackend trait（方法签名按方法族分档，注释随体）。`（原计数早已不准，不再写数）
- `memories_by_ids` rustdoc：`空（零漂移口径与 [`Self::edges_for`] 一致）。` → `空（零漂移口径）。`
- 删 `    // ---- memory_edges DAO ----` 分节与 `edges_for`、`replace_edges` 两个方法声明（连 rustdoc）。
- `relations_from_entities` rustdoc 里对 `[`ensure_edge_hops`]` 的引用不动。

`crates/lingtai-store/src/backend/rows.rs`：删 `Edge`、`NewEdge` 两个结构体（连 rustdoc）；`Entity` rustdoc 里 `匹配两侧共用同一判定源，[`canonical_edge`] 同式）` → `匹配两侧共用同一判定源）`。

`crates/lingtai-store/src/backend/validators.rs`
- 删 `canonical_edge`、`ensure_edge_input`（连 rustdoc）；删 `ensure_edge_scopes`（连 rustdoc）。
- 留下来的两个校验函数的 rustdoc 里有指向被删函数的链接，一并摘掉：L423–424 `` `insert_relation` 写入入参校验（两后端共用——[`ensure_edge_input`]\n/// 先例）： `` → `` `insert_relation` 写入入参校验（两后端共用）： ``；L444–445 `` 关系三方 scope 一致性校验（租户口径——[`ensure_edge_scopes`]\n/// 的两端实体 + 溯源记忆扩展）： `` → `` 关系三方 scope 一致性校验（租户口径）： ``。
- `ensure_edge_hops` 的 rustdoc 与报错文案改成：

```rust
/// 实体邻接遍历的 hops 域校验（两后端共用）：1..=2 之外明确报错
/// ——递归 CTE 的 2 跳钳制（深链爆炸防线），0 同为非法。
pub(crate) fn ensure_edge_hops(hops: u32) -> Result<(), CoreError> {
    if (1..=2).contains(&hops) {
        Ok(())
    } else {
        Err(CoreError::Invalid(format!(
            "hops = {hops} 越界（须 1..=2——邻接遍历 2 跳钳制）"
        )))
    }
}
```

- `ensure_relation_input` rustdoc：`（两后端共用——[`ensure_edge_input`]\n/// 先例）：` → `（两后端共用）：`；`ensure_relation_scopes` rustdoc：`（租户口径——[`ensure_edge_scopes`]\n/// 的两端实体 + 溯源记忆扩展）：` → `（租户口径，两端实体 + 溯源记忆\n/// 三方）：`

`crates/lingtai-store/src/backend/mod.rs` L36–42 的 `pub(crate) use validators::{…}` 去掉 `ensure_edge_input,`、`ensure_edge_scopes,`（`ensure_edge_hops` 留）。

`crates/lingtai-store/src/backend/tests.rs`：删 `// ---- 无向边 canonical 存储序 ----` 分节与 `canonical_edge_orders_lexicographically`、`ensure_edge_input_validates_weight_selfloop_dup` 两例；删 `ensure_edge_scopes_rejects_cross_scope_and_dangling`（连 rustdoc）；`ensure_edge_hops_bounds` 的 rustdoc 换成：

```rust
/// hops 域校验：1/2 放行，0/3/99 明确报错（文案含须为 1..=2 与
/// 钳制依据——dual_tests 的实体邻接用例经 DAO 间接锁定本守卫在两后端
/// 同触发）。
```

`crates/lingtai-store/src/views.rs`：import 去掉 `Edge`、`NewEdge`；删 `EntitiesRef` 里的 `replace_edges`、`edges_for` 两个方法。

- [ ] **Step 2: SQLite 侧**

`crates/lingtai-store/src/sqlite/entity_graph.rs`
- 删 `edges_for`（rustdoc 自 L5「邻居边查询」起）与 `replace_edges`（L47 起）两法；删 `row_to_edge`（L527–546）与 `fetch_scope_map`（L610–631）两个私有函数。
- 子串替换：L185 `SQLite 库级写锁兜底，[`Self::replace_edges`] 同口径的诚实边界）` → `SQLite 库级写锁兜底的诚实边界）`；L235 `递归 CTE 下推（[`Self::edges_for`] 同构——seed` → `递归 CTE 下推（seed`；L477 与 L550 的 `（fail-closed，[`row_to_edge`] 同口径）` → `（fail-closed）`；L569 `解析口径同 [`row_to_edge`]）` → `解析口径同 [`row_to_entity`]）`；L588 `；[`fetch_scope_map`] 的 entities 版——单条 IN` → `——单条 IN`。

`crates/lingtai-store/src/sqlite/backend_bridge.rs`：删 `edges_for`、`replace_edges` 两个转发（L1237–1250）。
`crates/lingtai-store/src/sqlite/mod.rs`：import 去掉 `Edge`、`NewEdge`、`canonical_edge`、`ensure_edge_input`、`ensure_edge_scopes`。
`crates/lingtai-store/src/sqlite/memories.rs`：`memories_by_ids` rustdoc `占位（[`SqliteStore::edges_for`] 同构），按 id 升序` → `占位，按 id 升序`；删 `    // ---- memory_edges DAO（trait 面 docs 见\n    // [`StoreBackend::edges_for`] 等三法；与 pg.rs 语义等价，dual_tests\n    // 参数化锁定） ----` 三行。
`crates/lingtai-store/src/sqlite/migrations.rs`：v11 迁移的 rustdoc `序：字典序小者为 src**，`canonical_edge` 归一后写入，防 A→B/B→A` → `序：字典序小者为 src**，存量行为归一写入，防 A→B/B→A`；L864–868 的 info 说明 `…既有边不恢复、link pass 重扫可重建` → `…既有边不恢复（记忆边图谱已退役，不再有新写入）`。

- [ ] **Step 3: PG 侧**

`crates/lingtai-store/src/pg/entity_graph.rs`
- 删 `edges_for`（rustdoc 自 L5「邻居边查询」起）与 `replace_edges`（rustdoc 自 L52「同 src 边集全换」起，含事务内的 `edge_sync` 钩子调用段）两法；删 `set_edge_sync` 与 `pub trait EdgeSyncHook { … }`（文件末尾，连 rustdoc）。
- 子串替换：L157 `` `= ANY($2)` 文本数组匹配（[`Self::edges_for`] 种子集同构；入参名 `` → `` `= ANY($2)` 文本数组匹配（入参名 ``；L221–222 `READ COMMITTED 逐语句快照的并发边界与 [`Self::replace_edges`]\n    /// 同口径：全库无生产 DELETE 路径 + serve 单写者守卫）→ INSERT` → `READ COMMITTED 逐语句快照的并发边界：全库无生产 DELETE 路径 + serve\n    /// 单写者守卫）→ INSERT`；L289–290 `递归 CTE 下推（[`Self::edges_for`] 同构\n    /// ——seed `= ANY($1)` 双侧、` → `递归 CTE 下推（seed `= ANY($1)` 双侧、`

`crates/lingtai-store/src/pg/backend_bridge.rs`：删 `edges_for`、`replace_edges` 两个转发（L450–464）。
`crates/lingtai-store/src/pg/mod.rs`：import 去掉 `Edge`、`NewEdge`、`canonical_edge`、`ensure_edge_input`、`ensure_edge_scopes`；删 `pub use entity_graph::EdgeSyncHook;`（L79）；删 `edge_sync` 字段（L185–190，连五行 rustdoc）与构造处的 `edge_sync: Arc::new(std::sync::RwLock::new(None)),`（L569）；`truncate_for_test` rustdoc 的 `memory_edges 入列（边行是测试数据——不清会跨用例残留，\n    /// edges_for 的去重边集断言会被污染）。` → `memory_edges 入列（存量边表的清除用例直插边行——不清会跨用例残留）。`
矩阵口径随手改（AGE 库退出矩阵后，描述现行布局的注释里的「三库」改「两库」）：`test_support.rs` L20 `（单容器三库矩阵下 =` → `（单容器两库矩阵下 =`；`dual_tests/pg_connect.rs` L71 `单容器三库矩阵（2026-11-24 起）` → `单容器两库矩阵（2026-11-24 起）`、L72 `（pgsearch/AGE 夹具，各自独立互斥锁）` → `（pgsearch 夹具，各自独立互斥锁）`、L536 `单容器三库布局下` → `单容器两库布局下`、L873 `（单容器三库矩阵下 =` → `（单容器两库矩阵下 =`；`pg/mod.rs` L531 `单容器三库矩阵` → `单容器两库矩阵`。带日期的历史句不动（`pg_connect.rs` L521「2026-11-24 布局修订（单容器三库 @15436）」、`test_support.rs` L86）。

`crates/lingtai-store/src/pg/memories.rs`：`memories_by_ids` rustdoc `文本数组（[`PgStore::edges_for`] 种子集同构），按 id 升序` → `文本数组，按 id 升序`。
`crates/lingtai-store/src/pg/migrations.rs`：v11 迁移 rustdoc 里 `字典序小者为 src**，`canonical_edge` 归一后写入，` → `字典序小者为 src**，存量行为归一写入，`；`读回经 [`Edge`] 归一 `DateTime<Utc>`，` → `读回归一 `DateTime<Utc>`，`；L1030–1031 的注释 `边数据不恢复：link pass 幂等全换可重扫重建（表是\n    // 结构，边是可再生产物）。` → `边数据不恢复（表是结构，记忆边图谱已退役、\n    // 不再有新写入）。`；L1042 的 info 文案 `空边表，既有边不恢复、link pass 重扫可重建` → `空边表，既有边不恢复（记忆边图谱已退役，不再有新写入）`。

- [ ] **Step 4: 测试夹具与存量表的用例**

`crates/lingtai-store/src/test_support.rs`：import 去掉 `NewEdge`；删 `new_edge`，原位放入：

```rust
/// 测试夹具：绕过写入面直插一条存量 `memory_edges` 行（边 DAO 已随记忆边
/// 图谱退役——清除类路径的用例改用直插；canonical 存储序由本函数保证）。
pub async fn seed_edge(b: &Arc<dyn StoreBackend>, dir: &std::path::Path, a: &str, z: &str) {
    let (src, dst) = if a <= z { (a, z) } else { (z, a) };
    match b.backend_name() {
        "sqlite" => {
            let conn = rusqlite::Connection::open(dir.join("lingtai.db")).unwrap();
            conn.execute(
                "INSERT INTO memory_edges (src_id, dst_id, weight, reason, created_at) \
                 VALUES (?1, ?2, 0.5, 'rule:knn', '2026-01-01T00:00:00Z')",
                rusqlite::params![src, dst],
            )
            .unwrap();
        }
        "postgres" => {
            let dsn = std::env::var("LINGTAI_TEST_PG_DSN").unwrap();
            let pool = sqlx::PgPool::connect(&dsn).await.unwrap();
            sqlx::query(
                "INSERT INTO memory_edges (src_id, dst_id, weight, reason, created_at) \
                 VALUES ($1, $2, 0.5, 'rule:knn', now())",
            )
            .bind(src)
            .bind(dst)
            .execute(&pool)
            .await
            .unwrap();
        }
        other => panic!("unknown backend {other}"),
    }
}

/// 测试夹具：直数 `memory_edges` 里触达 `id` 的存量行（任一端命中）。
pub async fn edges_touching(b: &Arc<dyn StoreBackend>, dir: &std::path::Path, id: &str) -> i64 {
    match b.backend_name() {
        "sqlite" => {
            let conn = rusqlite::Connection::open(dir.join("lingtai.db")).unwrap();
            conn.query_row(
                "SELECT COUNT(*) FROM memory_edges WHERE src_id = ?1 OR dst_id = ?1",
                rusqlite::params![id],
                |r| r.get(0),
            )
            .unwrap()
        }
        "postgres" => {
            let dsn = std::env::var("LINGTAI_TEST_PG_DSN").unwrap();
            let pool = sqlx::PgPool::connect(&dsn).await.unwrap();
            sqlx::query_scalar::<_, i64>(
                "SELECT COUNT(*) FROM memory_edges WHERE src_id = $1 OR dst_id = $1",
            )
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap()
        }
        other => panic!("unknown backend {other}"),
    }
}
```

`crates/lingtai-store/src/dual_tests/harness.rs`：再导出清单换成 `harness, nm, nm_scope, nt, nt_owner, patch_of, pg_only, pgsearch_only, pgsearch_under_guard, seed_edge, edges_touching`（去 `new_edge`）。

`crates/lingtai-store/src/dual_tests/entity_graph.rs`：L1 `（edges/entities/relations/aliases）` → `（entities/relations/aliases）`；删 L32–372（七例记忆边用例 `edges_roundtrip_canonical_and_bidirectional`、`edges_replace_full_swap_idempotent`、`edges_for_two_hops_and_cycle_terminate`、`edges_for_two_hops_from_large_end_seed`、`edges_for_cycle_from_large_end_seed`、`edges_for_rejects_hops_out_of_range`、`edges_reject_cross_scope_and_bad_weight`，各连 rustdoc）；首例 `missing_entities_return_none_or_err` 与 L374 起的实体用例不动。

`crates/lingtai-store/src/dual_tests/migrations.rs`：import 去掉 `canonical_edge`；rustdoc `重连单事务自愈补建（表 + 索引）；版本账不重记；补建后 DAO 可写。` → `…；补建后表可写。`；L58–70 的 DAO 尾巴换成：

```rust
    // 补建后表可写可读（空表形态；边 DAO 已退役，走直 SQL）
    let x = s2.add_memory(&nm("pg 自愈甲")).await.unwrap();
    let y = s2.add_memory(&nm("pg 自愈乙")).await.unwrap();
    sqlx::query(
        "INSERT INTO memory_edges (src_id, dst_id, weight, reason, created_at) \
         VALUES ($1, $2, 0.5, 'rule:knn', now())",
    )
    .bind(&x.id)
    .bind(&y.id)
    .execute(&s2.pool)
    .await
    .unwrap();
    let n: i64 =
        sqlx::query("SELECT COUNT(*) FROM memory_edges WHERE src_id = $1 OR dst_id = $1")
            .bind(&x.id)
            .fetch_one(&s2.pool)
            .await
            .unwrap()
            .try_get(0)
            .unwrap();
    assert_eq!(n, 1);
```

`crates/lingtai-store/src/dual_tests/compliance.rs` 的 `purge_user_data_memories_scope_equivalent_across_backends`：三处 `b.replace_edges(…)` 播种换成

```rust
        // 边：u1 内 1 条（随删）+ u2 间 1 条（保留）+ team 1 条（保留）
        seed_edge(b, h._dir.path(), &m1.id, &m2.id).await;
        seed_edge(b, h._dir.path(), &m4.id, &m5.id).await;
        seed_edge(b, h._dir.path(), &t1.id, &t2.id).await;
```

三处 `b.edges_for(…)` 断言换成：

```rust
        for id in [&m1.id, &m2.id] {
            assert_eq!(
                edges_touching(b, h._dir.path(), id).await,
                0,
                "[{name}] 触达 u1 记忆的边零残留"
            );
        }
        assert_eq!(
            edges_touching(b, h._dir.path(), &m4.id).await,
            1,
            "[{name}] 他人间边保留"
        );
        assert_eq!(
            edges_touching(b, h._dir.path(), &t1.id).await,
            1,
            "[{name}] team 边保留"
        );
```

`crates/lingtai-store/src/sqlite/tests/transcripts.rs`
- L151–152 分节注释 → `// ---- memory_edges（存量边表的自愈；边 DAO 已随记忆边图谱退役） ----`
- `v11_self_heal_recreates_dropped_edges_table`：rustdoc `版本不重拨；补建后 DAO 可写\n/// （空表重建，既有边不恢复` → `版本不重拨；补建后表可写\n/// （空表重建，既有边不恢复`；L188–198 的 DAO 尾巴换成：

```rust
    // 补建后表可写可读（空表形态；边 DAO 已退役，走直 SQL）
    let x = s2.add_memory(&nm("自愈后锚甲")).unwrap();
    let y = s2.add_memory(&nm("自愈后锚乙")).unwrap();
    seed_edge(&s2, &x.id, &y.id);
    assert_eq!(edges_touching(&s2, &x.id), 1);
```

- L253–267 的 `new_edge` 与 `_edges_count` 换成：

```rust
/// 测试夹具：直插一条存量 memory_edges 行（边 DAO 已随记忆边图谱退役；
/// 清除类路径的用例改用直插，canonical 存储序由本函数保证）。
pub(super) fn seed_edge(s: &SqliteStore, a: &str, z: &str) {
    let (src, dst) = if a <= z { (a, z) } else { (z, a) };
    let c = s.inner.conn.lock().unwrap();
    c.execute(
        "INSERT INTO memory_edges (src_id, dst_id, weight, reason, created_at) \
         VALUES (?1, ?2, 0.5, 'rule:knn', '2026-01-01T00:00:00Z')",
        rusqlite::params![src, dst],
    )
    .unwrap();
}

/// 测试夹具：memory_edges 里触达 `id` 的行数直查（任一端命中）。
pub(super) fn edges_touching(s: &SqliteStore, id: &str) -> i64 {
    let c = s.inner.conn.lock().unwrap();
    c.query_row(
        "SELECT COUNT(*) FROM memory_edges WHERE src_id = ?1 OR dst_id = ?1",
        rusqlite::params![id],
        |r| r.get(0),
    )
    .unwrap()
}
```

`crates/lingtai-store/src/sqlite/tests/export_purge.rs`：L2 → `use super::transcripts::{edges_touching, nt, nt_owner, seed_edge};`；L189–192 的三行播种换成

```rust
    // 边：u1 内 1 条（随删）+ u2 间 1 条（保留）+ team 1 条（保留）
    seed_edge(&s, &m1.id, &m2.id);
    seed_edge(&s, &m4.id, &m5.id);
    seed_edge(&s, &t1.id, &t2.id);
```

L301–321 的三处 `s.edges_for(…)` 断言换成：

```rust
    // 边：触达 u1 记忆零残留；他人/team 边保留
    for id in [&m1.id, &m2.id] {
        assert_eq!(edges_touching(&s, id), 0, "触达 u1 记忆的边零残留");
    }
    assert_eq!(edges_touching(&s, &m4.id), 1, "他人间边保留");
    assert_eq!(edges_touching(&s, &t1.id), 1, "team 边保留");
```

`edges: 1` 的 `PurgeCounts` 断言（L247）不动。

- [ ] **Step 5: 三处测试替身的转发**

- `crates/lingtai-graph/tests/graph_hits.rs`：删 `TouchFail` 实现里的 `async fn edges_for(…)` 与 `async fn replace_edges(…)` 两个转发（各连紧邻其上的注释行）；其余转发与十个用例一行不动。
- `crates/lingtai-memory/tests/hybrid.rs`：删 `TouchFail` 实现里 `// M21：trait 扩口…` 起的两段——`edges_for` 与 `replace_edges` 转发；夹在中间的 `memories_by_ids` 转发（`// M23：trait 扩口（图谱查询面节点元数据批查）`）留。
- `crates/lingtai-mcp/tests/direct.rs`：删 `TraceFail` 实现里的 `edges_for`、`replace_edges` 两个转发。

- [ ] **Step 6: 定向测试与 lint**

```bash
export PATH="/opt/homebrew/opt/libpq/bin:/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
export CARGO_TARGET_DIR=/private/tmp/lt-occam2-target
cd /private/tmp/lt-occam2-wt
cargo fmt --all
cargo test -p lingtai-store --lib
cargo test -p lingtai-graph
cargo test -p lingtai-memory --test hybrid touch_accessed_failure_warns_but_search_succeeds
cargo test -p lingtai-memory --test hybrid reweight_metadata_failure
cargo test -p lingtai-mcp --test direct direct_source_view_store_failure_isolated_as_error_entry
cargo check --workspace --all-targets
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
grep -rnE 'replace_edges|edges_for|NewEdge|canonical_edge|EdgeSyncHook|set_edge_sync|edge_sync|row_to_edge|fetch_scope_map' crates
grep -rnE 'ensure_edge_' crates
```

Expected：`lingtai-store --lib` 全绿——日志里有一条 `skip-warn: LINGTAI_TEST_PG_DSN 未设置，双后端用例仅跑 sqlite`，`v11_self_heal_recreates_dropped_edges_table`、`purge_user_data_memories_scope_fk_order_and_shared_intact`、`ensure_edge_hops_bounds` 在列；`lingtai-graph` 十例全过；hybrid / direct 的替身用例全过；check / clippy / fmt 干净；第一条 grep 零命中，第二条的每一处都是 `ensure_edge_hops`——定义、`backend/mod.rs` 与 `sqlite/mod.rs`、`pg/mod.rs` 的再导出、`sqlite/entity_graph.rs` 与 `pg/entity_graph.rs` 的调用，外加 `lingtai-graph` 与 `crates/lingtai-server/src/config.rs` 注释里的同名引用；`ensure_edge_input` / `ensure_edge_scopes` 零残留。

- [ ] **Step 7: 提交**

```bash
export PATH="/opt/homebrew/opt/libpq/bin:/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
export CARGO_TARGET_DIR=/private/tmp/lt-occam2-target
cd /private/tmp/lt-occam2-wt
git add -A crates
git commit -m "refactor(store): 边契约两方法退役——StoreBackend 减 edges_for / replace_edges，行类型、写入校验与 PG 图同步钩子随删；存量边表的清除与自愈用例改直 SQL 夹具，三处测试替身去转发"
```

---

### Task 7: 评测预热——记忆臂的边集轮询退役

**Files:**
- Modify: `crates/lingtai-cli/src/cli/commands/eval/warmup.rs`、`eval/mod.rs`、`eval/seeding.rs`（新增提示纯函数）、`eval/qa.rs`（注释）、`crates/lingtai-cli/src/cli/args.rs`（帮助文案）
- Modify: `crates/lingtai-cli/src/cli/commands/eval/tests/mod.rs`、`eval/tests/seeding.rs`

**Interfaces:**
- Removed: `warmup::{graph_edge_total, warmup_summary_line, warmup_converge}`、常量 `WARMUP_SAMPLES` / `WARMUP_STABLE_INTERVALS`、测试替身 `mount_graph_rounds`。
- Kept: `--warmup-secs` 选项（缺省 0）、`warmup_encode_converge`、`warmup_encode_summary_line`、`WARMUP_INTERVAL_SECS`、`dream_encode_scanned_cumulative` 与它们在 `tests/pipeline.rs` 的用例、`cli/args.rs` 里 `--warmup-secs` 的解析用例。
- 行为：`--warmup-secs > 0` 只在 `--sow pipeline` 下等待 encode 累计扫描数；记忆臂不等，并在 stderr 打一行提示（沿同文件 `adopt_pipeline_note` 的「显式提示而非静默忽略」惯例——这一条提示超出 spec §3.6 的字面，见文末欠账第 9 条）。

- [ ] **Step 1: 先写锁，确认它失败**

`crates/lingtai-cli/src/cli/commands/eval/tests/seeding.rs` 末尾追加：

```rust
/// 记忆臂不再有预热等待（`--warmup-secs` 只对管线臂生效）：带 30 秒预算
/// 跑记忆臂，零 `/api/graph` 请求、打分照常跑完。
#[test]
fn memory_arm_warmup_secs_never_polls_graph() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .start_paused(true)
        .build()
        .unwrap();
    rt.block_on(async {
        let ds = dataset_n(16);
        let hits: Vec<_> = ds
            .memories
            .iter()
            .map(|m| dto_json(&echo_id(&m.body)))
            .collect();
        let server = MockServer::start().await;
        mount_eval_surface(&server, hits, 0).await;
        let report = eval_body(
            &mock_backend(&server),
            &ds,
            "synth",
            &[5],
            "bm25",
            0,
            None,
            30,
            None,
            None,
        )
        .await
        .unwrap();
        assert_eq!(report.dataset.skipped_queries, 0, "打分跑完");
        let reqs = server.received_requests().await.unwrap();
        assert_eq!(
            count_requests(&reqs, "GET", "/api/graph"),
            0,
            "记忆臂不再轮询 /api/graph"
        );
    });
}
```

```bash
export PATH="/opt/homebrew/opt/libpq/bin:/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
export CARGO_TARGET_DIR=/private/tmp/lt-occam2-target
cd /private/tmp/lt-occam2-wt
cargo test -p lingtai-cli memory_arm_warmup_secs_never_polls_graph
```

Expected: FAIL——`eval_body` 返回 `GET /api/graph failed: 404 …`（mock 面没有 `/api/graph`，现实现仍去轮询），`.unwrap()` panic。

- [ ] **Step 2: 删除面**

`crates/lingtai-cli/src/cli/commands/eval/warmup.rs`
- 模块头 `//! warmup 收敛等待（图边集与 dream encode 扫描数两间隔轮询）。` → `//! warmup 收敛等待（dream encode 累计扫描数轮询——只对管线臂生效）。`
- 删 `WARMUP_SAMPLES`（连 rustdoc）、`WARMUP_STABLE_INTERVALS`（连四行 rustdoc）、`graph_edge_total`、`warmup_summary_line`、`warmup_converge`（各连 rustdoc）；`use anyhow::{Context, Result, bail};` → `use anyhow::{Context, Result};`；删 `use super::SCOPES;`。
- `warmup_encode_converge` rustdoc：`对刚起 serve 的健康检查，[`warmup_converge`] 同口径）。` → `对刚起 serve 的健康检查）。`；`warmup_encode_summary_line` rustdoc：`（纯函数化供测试锁，[`warmup_summary_line`]\n/// 同款先例——stdout 是数据通道，进度语义走 stderr）` → `（纯函数化供测试锁——stdout 是数据通道，进度语义走 stderr）`。

`crates/lingtai-cli/src/cli/commands/eval/mod.rs`
- L62 → `use warmup::warmup_encode_converge;`；L58 起的 `use seeding::{…}` 清单末尾加 `warmup_memory_note`。
- `eval_body_sow` rustdoc：`seed-map。`--warmup-secs > 0`：播种/复用完成后、首查询前轮询\n/// /api/graph 边集至收敛或上限（见 [`warmup_converge`]）。` → `seed-map。`--warmup-secs > 0`：管线臂在播种/复用完成后、首查询前\n/// 等 dream encode 累计扫描数到目标（见 [`warmup_encode_converge`]）；记忆臂不等。`
- `run_eval` rustdoc：`` `warmup_secs` 见\n/// [`warmup_converge`]； `` → `` `warmup_secs` 见\n/// [`warmup_encode_converge`]； ``
- warmup 块（从 `    // warmup 收敛等待（--warmup-secs）：复用/播种两路径之后、首查询前。` 到 `match sow { … }` 的收尾 `    }`）换成：

```rust
    // warmup 收敛等待（--warmup-secs）：复用/播种两路径之后、首查询前。
    // 只有管线臂等（dream.encode 累计扫描数到目标）；记忆臂没有可等的
    // 对象——给了预算就明说一句，不静默忽略
    if warmup_secs > 0 {
        if let SowMode::Pipeline = sow {
            let target = pipe.as_ref().map(|p| p.segments.len()).unwrap_or(0);
            warmup_encode_converge(backend, warmup_secs, target).await?
        } else {
            eprintln!("{}", warmup_memory_note(warmup_secs));
        }
    }
```

`crates/lingtai-cli/src/cli/commands/eval/seeding.rs`：在 `adopt_pipeline_note` 之后加：

```rust
/// 记忆臂带 `--warmup-secs` 时的 stderr 提示：预热等待只对管线臂生效
/// （等的是 dream encode 累计扫描数）；纯函数化供测试锁。
pub(super) fn warmup_memory_note(secs: u64) -> String {
    format!("note: --warmup-secs {secs} ignored on --sow memory (the encode warmup is pipeline-sow only)")
}
```

`crates/lingtai-cli/src/cli/commands/eval/qa.rs` L330–331：`数据通道，进度走 stderr——纯函数化供测试锁，warmup_summary_line\n/// 同款先例）。` → `数据通道，进度走 stderr——纯函数化供测试锁）。`

`crates/lingtai-cli/src/cli/args.rs` L574–576 的帮助文案换成：

```rust
    /// 播种/复用完成后、首查询前的 encode 收敛等待上限秒数（只对
    /// --sow pipeline 生效：轮询 dream.encode 累计扫描数至播种段数，5s 间隔；
    /// 0=不等待）
```

- [ ] **Step 3: 测试面**

`crates/lingtai-cli/src/cli/commands/eval/tests/mod.rs`：L12 → `use super::warmup::warmup_encode_summary_line;`；删 `mount_graph_rounds`（连 rustdoc，L194–214）。
`crates/lingtai-cli/src/cli/commands/eval/tests/seeding.rs`
- L1 → `//! 预热库复用与播种面（复用判定 / 并发播种 / 复用守卫 / 记忆臂预热提示）。`
- 删三例（各连 rustdoc）：`warmup_converges_on_stable_edges`、`warmup_zero_edges_never_converges`、`warmup_graph_queries_carry_seeded_scope`。
- `adopt_skip_note` 的 rustdoc `纯函数断言——warmup_summary_line 同款先例）。` → `纯函数断言）。`
- Step 1 的锁之后追加格式锁：

```rust
/// 记忆臂预热提示的格式锁（eprintln 走 libtest 捕获，纯函数断言——
/// adopt_skip_note 同款先例）。
#[test]
fn warmup_memory_note_format() {
    assert_eq!(
        warmup_memory_note(30),
        "note: --warmup-secs 30 ignored on --sow memory (the encode warmup is pipeline-sow only)"
    );
}
```

- [ ] **Step 4: 定向测试与 lint**

```bash
export PATH="/opt/homebrew/opt/libpq/bin:/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
export CARGO_TARGET_DIR=/private/tmp/lt-occam2-target
cd /private/tmp/lt-occam2-wt
cargo fmt --all
cargo test -p lingtai-cli commands::eval::tests::seeding
cargo test -p lingtai-cli warmup
cargo test -p lingtai-cli cli::args
cargo check --workspace --all-targets
cargo clippy -p lingtai-cli --all-targets -- -D warnings
cargo fmt --all -- --check
grep -rnE 'warmup_converge|graph_edge_total|warmup_summary_line|WARMUP_SAMPLES|WARMUP_STABLE_INTERVALS|mount_graph_rounds|/api/graph' crates/lingtai-cli
```

Expected：`memory_arm_warmup_secs_never_polls_graph` 与 `warmup_memory_note_format` 过，seeding 其余用例全过；`warmup` 过滤命中 `tests/pipeline.rs` 的三例 encode 收敛用例全过；`cli::args` 全过（含 `--warmup-secs 30` 的解析断言）；check / clippy / fmt 干净；末尾 grep 零命中（`warmup_encode_converge`、`warmup_memory_note` 不匹配这些模式）。

- [ ] **Step 5: 提交**

```bash
export PATH="/opt/homebrew/opt/libpq/bin:/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
export CARGO_TARGET_DIR=/private/tmp/lt-occam2-target
cd /private/tmp/lt-occam2-wt
git add -A crates/lingtai-cli
git commit -m "refactor(eval): 记忆臂的边集预热退役——--warmup-secs 只对管线臂生效，记忆臂给预算时打一行提示；/api/graph 轮询与有状态替身随删"
```

---

### Task 8: 测试环境与容器编排（去 AGE 库与 Neo4j）

**Files:**
- Modify: `scripts/test-all.sh`（头注释、DSN 缺省与导出列表、段 1 横幅）
- Modify: `environments/cluster/docker-compose.yml`、`environments/cluster/README.md`、`environments/ldap/README.md`
- Modify: `deploy/compose/docker-compose.yml`（注释）、`crates/lingtai-server/tests/ldap_real.rs`（注释）
- Modify: `CLAUDE.md`（L37–38 测试矩阵两条；其余行在 Task 9）
- **不动**：`environments/pg17-all/Dockerfile` 与 `environments/pg17-all/docker-compose.yml`

**Interfaces:**
- `scripts/test-all.sh` 不再定义也不再导出 `LINGTAI_TEST_AGE_DSN`；Neo4j 的注释与示例行删除；导出列表为 `LINGTAI_TEST_PG_DSN LINGTAI_TEST_PGSEARCH_DSN LINGTAI_TEST_LDAP_URL`。
- 集群编排不再有 `neo4j` 服务与 `graph` profile：`docker compose config --services` 只列 `db lingtai-api-1 lingtai-api-2 lingtai-worker nginx`。
- 镜像定义不变（`lingtai-pg17-all` 仍是带 AGE 的三合一）——口径统一写成「镜像定义仍带 AGE 扩展、测试矩阵不再使用 AGE 库；去 AGE 的镜像定义待一次构建验证」。

- [ ] **Step 1: `scripts/test-all.sh`（子串替换）**

- L30：`**单容器三库矩阵**` → `**单容器两库矩阵**`；L31：`三矩阵以 database 隔离，` → `矩阵以 database 隔离，`
- L36：删 `#   LINGTAI_TEST_AGE_DSN       缺省 @15436/lingtai_age（AGE 图引擎）`
- L37–41：删 Neo4j 的五行注释（`#   LINGTAI_TEST_NEO4J_URI     缺省**不再注入**…` 到 `…适配代码零改动。`）
- L44：`export 三路 PG DSN 与 LDAP URL` → `export 两路 PG DSN 与 LDAP URL`；L47–48：`变量未设时；Neo4j 不在缺省矩阵（未设 URI 即 skip-warn）。判读口径：` → `变量未设时。判读口径：`
- L51–52：`lingtai-pg17-all @15436\n#      一容器（Neo4j @17687 已随 R-PERF-1 退出常驻矩阵，显式注入 URI 才跑）；` → `lingtai-pg17-all @15436\n#      一容器）；`
- L55–56：`实例级引导〔lingtai_ro 角色 / lingtai_noext /\n#      lingtai_test_restore 库 / lingtai_age 建 age 扩展与图〕容器重建后` → `实例级引导〔lingtai_ro 角色 / lingtai_noext /\n#      lingtai_test_restore 库〕容器重建后`
- L61：`3. 三库严格分立勿混指：` → `3. 两库严格分立勿混指：`
- L98：删 `: "${LINGTAI_TEST_AGE_DSN:=postgres://lingtai:lingtai@127.0.0.1:15436/lingtai_age}"`；L99–101：删 `# R-PERF-1（2026-12-02）：LINGTAI_TEST_NEO4J_URI 缺省注入移除…` 三行注释
- L103：`export LINGTAI_TEST_PG_DSN LINGTAI_TEST_PGSEARCH_DSN LINGTAI_TEST_AGE_DSN LINGTAI_TEST_LDAP_URL` → `export LINGTAI_TEST_PG_DSN LINGTAI_TEST_PGSEARCH_DSN LINGTAI_TEST_LDAP_URL`
- L141：`（单容器三库：PG-逃生舱 15436/lingtai_tantivy / PGSEARCH 15436/lingtai_test / AGE 15436/lingtai_age / LDAP 1389（非常驻，未起即红）；NEO4J 按 R-PERF-1 缺省不注入（显式设 URI 才跑）；--all-targets 口径；` → `（单容器两库：PG-逃生舱 15436/lingtai_tantivy / PGSEARCH 15436/lingtai_test / LDAP 1389（非常驻，未起即红）；--all-targets 口径；`

- [ ] **Step 2: 编排与说明文件**

- `environments/cluster/docker-compose.yml`：头注释 L3 `#  第三方浮动 tag 会随上游换代断栈;Neo4j 可选 profile)` → `#  第三方浮动 tag 会随上游换代断栈)`；删文件末尾的 `neo4j` 服务（注释行 `  neo4j:                            # 可选:图引擎镜像(--profile graph)` 起，到 `      - "7474:7474"` 止，连同其前的空行）。L26–27 的镜像说明「PG17 + pg_search 0.27 + AGE + vector」不动（镜像事实）。
- `environments/cluster/README.md`：L19 `；Neo4j 走 `--profile graph`）` → `）`；删文末「## 可选组件」整节（L99–105：空行、标题、空行、代码块四行），文件止于 L98。
- `environments/ldap/README.md`：L6 `与 pg17-all @15436 / neo4j @17687 并列的第三张测试矩阵` → `与 pg17-all @15436 并列的第二张测试矩阵`；L77 `静默降级沿 PG/Neo4J 先例` → `静默降级沿 PG 先例`。
- `deploy/compose/docker-compose.yml`：删 L10–13（`# 图引擎：缺省走关系 CTE…` 四行，含其后的 `#` 空注释行）；L31 `    # pg_search 需预载；AGE 由会话 LOAD` → `    # pg_search 需预载`。
- `crates/lingtai-server/tests/ldap_real.rs` L5：`（静默降级沿 PG/Neo4J 先例，` → `（静默降级沿 PG 先例，`。
- `CLAUDE.md`：
  - L37 整行换成：

```
- **PG/LDAP 真库测试**依赖容器（colima dev profile），DSN 缺省值已内置于 test-all.sh——**单容器两库矩阵**：`lingtai-pg17-all`（PG17 三合一 age+pg_search+vector——镜像定义仍带 AGE 扩展，测试矩阵不再使用 AGE 库）@15436 一个实例承载两路 database——`LINGTAI_TEST_PG_DSN`→`/lingtai_tantivy`（tantivy 逃生舱路径）、`LINGTAI_TEST_PGSEARCH_DSN`→`/lingtai_test`（pg_search 主路径）；LDAP 真库矩阵 = `lingtai-openldap-test`@1389（`LINGTAI_TEST_LDAP_URL`，**非常驻**——跑前起、跑完 down，起停见 `environments/ldap/README.md`）。实例级引导（`lingtai_ro` 角色 / `lingtai_noext` / `lingtai_test_restore` 库）容器重建后须重做（机器级步骤见项目记忆 lingtai-pg-test-env）。容器环境定义在 `environments/`（`pg17-all/`、`ldap/`、`cluster/`）。
```

  - L38：`脚本恒注入并 export 三路 PG DSN 与 LDAP URL` → `两路 PG DSN 与 LDAP URL`

- [ ] **Step 3: 验证（不跑全量、不构建镜像）**

```bash
export PATH="/opt/homebrew/opt/libpq/bin:/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
export CARGO_TARGET_DIR=/private/tmp/lt-occam2-target
cd /private/tmp/lt-occam2-wt
bash -n scripts/test-all.sh
docker compose -f environments/cluster/docker-compose.yml config --services
cargo test -p lingtai-server --test ldap_real --no-run
grep -rnE 'LINGTAI_TEST_AGE_DSN|LINGTAI_TEST_NEO4J_URI|lingtai_age|neo4j|Neo4j|graph_backend|profile graph' scripts environments/cluster environments/ldap deploy
grep -nE 'LINGTAI_TEST_AGE_DSN|LINGTAI_TEST_NEO4J_URI|lingtai_age|profile graph|三库|三路 PG' CLAUDE.md
```

Expected：`bash -n` 无输出；`config --services` 列出且只列出 `db`、`lingtai-api-1`、`lingtai-api-2`、`lingtai-worker`、`nginx`；`ldap_real` 编译通过；两条 grep 都零命中（`CLAUDE.md` L54、L67 里的 `Neo4j` 字样留给 Task 9）。

- [ ] **Step 4: 提交**

```bash
export PATH="/opt/homebrew/opt/libpq/bin:/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
export CARGO_TARGET_DIR=/private/tmp/lt-occam2-target
cd /private/tmp/lt-occam2-wt
git add scripts/test-all.sh environments/cluster environments/ldap deploy/compose/docker-compose.yml CLAUDE.md crates/lingtai-server/tests/ldap_real.rs
git commit -m "chore(env): 测试矩阵去 AGE 库与 Neo4j——test-all.sh 不再注入两路环境变量，集群编排删 neo4j 服务与 graph profile；镜像定义不动（去 AGE 待一次构建验证）"
```

---

### Task 9: 文档滚动（上半）——architecture、README、CLAUDE.md、配方与图

**Files:**
- Modify: `docs/architecture.md`、`docs/architecture.zh-CN.md`
- Modify: `README.md`、`README.zh-CN.md`
- Modify: `CLAUDE.md`（crate 表一行、pass 数、铁则一句、文档权威序一处；L37–38 已在 Task 8 改）
- Modify: `docs/recipes/llm-tiered-config.md`
- Modify: `docs/images/dream-passes.svg`、`docs/images/dream-passes.zh-CN.svg`、`docs/images/architecture-layers.svg`、`docs/images/architecture-layers.zh-CN.svg`、`docs/images/data-model.svg`、`docs/images/data-model.zh-CN.svg`
- **不动**：`docs/milestones*.md`（控制者在 Task 11 写）、`docs/archive/`、`docs/specs/`、`docs/testing*.md`（Task 10 只改口径句，校准句不动）

**Interfaces:**
- 口径：dream 七 pass（`encode`、`audit`、`upgrade`、`merge`、`profile`、`entity`、`promote`）；REST `79 route entries / 99 method handlers`、工作台 `21 pages`；记忆边图谱「2026-12-14 退役、`memory_edges` 停写不删」；`lk:o:` 水位键与 `dream.link` 事件是存量（清除路径与只读面保留）。
- 行号是分支尖端 `9ec76455` 的行号（Task 1–8 不碰这些文件）；带删除的文件按**自下而上**的顺序改，或一律按片段定位。英文与中文逐条成对，同一 Step 内改完。

- [ ] **Step 1: `docs/architecture.md`（英文）**

子串替换（`旧` → `新`）：

1. L36：`80 route entries (100 method handlers)` → `79 route entries (99 method handlers)`
2. L37：`(22 pages;` → `(21 pages;`
3. L40：`eight passes (8 pass functions;` → `seven passes (7 pass functions;`
4. L41：整格 `3 implementations (Relational / AGE / Neo4j)` → `` `entities` / `entity_relations` tables, adjacency walk, `graph_hits` pipeline (the memory-edge graph is retired) ``
5. L254：`eight passes: encode` → `seven passes: encode`；L256：`#   link / entity / promote (lib.rs` → `#   entity / promote (lib.rs`；L258：`merge / profile / link / entity / promote +` → `merge / profile / entity / promote +`；L261：`ug: nm: mj: pf:o: lk:o: ent:o: pv:` → `ug: nm: mj: pf:o: ent:o: pv:`；L292：`dream_sched (eight passes;` → `dream_sched (seven passes;`
6. L385–389（`- **Graph-engine adapter**:` 起的五行）换成一行：

```
- **Entity graph without a graph database**: the entity graph (`entities` / `entity_relations`, produced by the dream `entity` pass) is walked on the relational tables by recursive CTE and served by `GET /api/graph/entities`, `/api/entities*`, the `/app/entities` page, and the `graph_hits` context block. The memory-edge graph that used to sit here — `memory_edges` writes, the dream link pass, `GET /api/graph`, and the Apache AGE / Neo4j query projections — was retired on 2026-12-14 (Occam batch C); the `memory_edges` table stays in the schema, unwritten.
```

7. L428：`(the memory-graph substrate)` → `(legacy — no longer written since the memory-edge graph was retired on 2026-12-14; the table is kept, not dropped)`
8. L506：`  --   lk:o:<owner> link watermark, ent:o:<owner> entity watermark,` → 以下两行：

```
  --   lk:o:<owner> link watermark (legacy — the link pass is retired),
  --   ent:o:<owner> entity watermark,
```

9. L555：`(canonical storage order)` → 以下两行：

```
(canonical storage order;
                                   --   no longer written since 2026-12-14 — kept, not dropped)
```

10. L717：`an emptied edge table is rebuilt by the link pass rescan.` → `an emptied edge table is rebuilt empty (the link pass is retired — nothing writes new rows).`
11. L1067：整行换成：

```
- **The edge layer today**: the memory-edge graph — `memory_edges` writes, the dream link pass, `GET /api/graph`, and the AGE/Neo4j projections — was retired on 2026-12-14 with no ranking road ever returning; retrieval carries no graph ranking road, and the `memory_edges` table stays, unwritten.
```

12. L1162：`eight passes run in order` → `seven passes run in order`；L1164：`![Dream eight-pass flow]` → `![Dream seven-pass flow]`
13. L1168：`profile → link → entity → promote (8 pass functions + **cross_check**` → `profile → entity → promote (7 pass functions + **cross_check**`
14. L1169：` while the scheduler loop keeps running: link without chat degrades to rule edges when an embedder is present (it skips without one). The loop staying alive` → ` while the scheduler loop keeps running. The loop staying alive`
15. L1170：` — link always redacts LLM input regardless of this switch (conservative bias); promote's judgment input` → ` — promote's judgment input`；同一条：`applies only to the link / entity inputs).` → `applies only to the entity inputs).`
16. L1217：删表格行 `| link | memory↔memory edge production | \`lk:o:\` watermark + no-vector barrier |`；L1221：`of the eight passes (kill switches` → `of the seven passes (kill switches`
17. L1235–1236：删两行表格行 `| \`[dream.link] top_n\` | …` 与 `| \`[dream.link] sim_floor\` | …`
18. L1261：`(no query-vector source — the link pass's whole-pass-skip semantic)` → `(no query-vector source — a whole-pass skip)`
19. L1294–1299：删 `**link** — memory-edge production.` 整节（标题行、空行、三条 `- ` 子项、空行，到 `**entity**` 标题前为止）
20. L1300：`**entity** (seventh position, same round after link).` → `**entity** (sixth position, same round after profile).`
21. L1306：`(the link pass's member-field budgets) — the same 120/480 limits appear only on these two passes' LLM inputs.` → `(the entity pass's own budgets — these 120/480 limits appear on no other pass's LLM input).`
22. L1308：`shares the encode/link philosophy` → `shares the encode philosophy`
23. L1312：`**promote** (eighth position, same-round finale after entity).` → `**promote** (seventh position, same-round finale after entity).`
24. L1333：整行换成：

```
- No division of labor with a memory-edge graph: `memory_edges` (memory↔memory similarity edges) was retired on 2026-12-14 — the entity graph alone answers "what relation network surrounds the entities".
```

25. L1354：``  - `[dream.link] top_n = 0` disables the link stage; `promote = false` `` → ``  - `promote = false` ``
26. L1466：`the full matrix with provisioning, runbooks, and the graph-engine axis is` → `the full matrix with provisioning and runbooks is`
27. L1527：`losing starters, and AGE graph creation takes the same lock ([deployment.md](deployment.md) §4.3, the bootstrap lock);` → `losing starters ([deployment.md](deployment.md) §4.3, the bootstrap lock);`
28. L1529–1532（`- **Memory-edge graph** (the \`memory_edges\` table and graph-engine adapter surface):` 与三条子项）换成一行：

```
- **Memory-edge graph (retired)**: the `memory_edges` table and its rows stay in existing databases, unwritten — nothing reads them (purge and compliance deletes still clear them, `PurgeCounts.edges` stays as a key, possibly always 0 or the legacy count). Dropping the table together with its purge / compliance delete statements is a recorded debt for the next schema version.
```

29. L1543：`AGE/Neo4j mirroring is delivered (three graph-backend implementations — the relational adjacency backend plus the AGE and Neo4j projections, §2.4)` → `the AGE / Neo4j query projections of the memory-edge graph were retired on 2026-12-14 (the entity graph stays on the relational tables, §2.4)`
30. L1581：整行换成：

```
- Typed `kind` memory edges — moot: the memory-edge graph was retired on 2026-12-14 (`memory_edges` is kept unwritten; dropping the table is a recorded debt). (A former candidate here has landed and moved into the body: the entity REST management face for alias add/remove and mis-merge correction, in the entity-graph boundary above.)
```

31. L177–195（树里 `│   ├── lingtai-graph    # graph domain (depends on types+store, the Lingtai` 起到 `#   open chain)` 止）换成：

```
│   ├── lingtai-graph    # graph domain (depends on store; the Lingtai facade
│   │                    #   keeps one-line delegations; dev-deps = tempfile /
│   │                    #   serde_json / lingtai-types / tokio / async-trait) —
│   │   ├── lib.rs       #   module declarations + re-exports only (the
│   │   │                #   memory-edge GraphBackend adapter layer is retired)
│   │   ├── service.rs   #   GraphService — the entity-graph query slot
│   │   │                #   (enabled / hops) + search_graph_hits /
│   │   │                #   entity_neighborhood + the TTL filter; one-line
│   │   │                #   delegations off the Lingtai facade, the setter
│   │   │                #   injected by the serve open chain)
```

**不动**（历史记档或仍然为真）：L600（`unlike memory_edges`——schema 事实）、L689（v11 迁移行）、L1048（图排序路废除的历史读数）、L1348（`dream.link` 经 events_tail 可见——存量事件）、L1443（purge 清 `lk:o:<u>` 存量键）、L315（eight interval tick loops——调度器，与本批无关）。

- [ ] **Step 2: `docs/architecture.zh-CN.md`（与 Step 1 逐条成对）**

1. L36：`80 个 route 项（100 个 method handler）` → `79 个 route 项（99 个 method handler）`
2. L37：`（22 页；` → `（21 页；`
3. L40：`八 pass（8 个 pass 函数；` → `七 pass（7 个 pass 函数；`
4. L41：`3 实现（Relational / AGE / Neo4j）` → `` `entities` / `entity_relations` 两表 + 邻接遍历 + `graph_hits` 管线（记忆边图谱已退役） ``
5. L221：`L2 离线提炼八 pass：` → `L2 离线提炼七 pass：`；L222：`/audit/upgrade/merge/profile/link/entity/` → `/audit/upgrade/merge/profile/entity/`；L225：`#   link/entity/promote + cross_check（钩子）` → `#   entity/promote + cross_check（钩子）`；L227：`pf:o: lk:o:` → `pf:o:`；L249：`dream_sched（八 pass；` → `dream_sched（七 pass；`
6. L328–332（`- **图引擎适配层**：` 起的五行）换成一行：

```
- **实体图，无图数据库**：实体图（`entities` / `entity_relations`，由 dream `entity` pass 产出）直接在关系表上做递归 CTE 邻接遍历，经 `GET /api/graph/entities`、`/api/entities*`、`/app/entities` 页与 `graph_hits` 上下文块供给。此前此处的记忆边图谱——`memory_edges` 写入、dream link pass、`GET /api/graph` 与 Apache AGE / Neo4j 查询投影——已于 2026-12-14 退役（奥卡姆批 C）；`memory_edges` 表留在 schema 里停写不删。
```

7. L371：`（记忆图谱底座）` → `（存量——记忆边图谱 2026-12-14 退役后不再写入；表保留不删）`
8. L442：`  --   lk:o:<owner> 链接水位、ent:o:<owner> 实体水位、` → 以下一行（不拆行）：

```
  --   lk:o:<owner> 链接水位（存量——link pass 已退役）、ent:o:<owner> 实体水位、
```
9. L487：`（canonical 存储序）` → 以下两行：

```
（canonical 存储序；
                                   --   2026-12-14 起停写——保留不删）
```

10. L638：`边表清空后由 link pass 重扫重建。` → `边表清空后补建为空表（link pass 已退役——不再有新行写入）。`
11. L985：整行换成：

```
- **边层现状**：记忆边图谱——memory_edges 写入、dream link pass、`/api/graph`、AGE/Neo4j 投影——已于 2026-12-14 退役，图排序路从未回归；检索不设图排序路，`memory_edges` 表停写不删。
```

12. L1080：`八 pass 顺序执行（8 个 pass 函数；` → `七 pass 顺序执行（7 个 pass 函数；`；L1082：`![dream 八级 pass 流程]` → `![dream 七级 pass 流程]`
13. L1086：`profile → link → entity → promote（8 个 pass 函数 + **cross_check**` → `profile → entity → promote（7 个 pass 函数 + **cross_check**`
14. L1087：`调度循环照常运行：link 无 chat 时有嵌入器则降级为规则边（没有嵌入器则整级跳过）。循环保持存活` → `调度循环照常运行。循环保持存活`
15. L1088：删 `link 对 LLM 输入恒脱敏不受此开关（保守偏差）；`；`120/480 截断只用于 link / entity 的输入）` → `120/480 截断只用于 entity 的输入）`
16. L1133：删表格行 `| link | memory↔memory 连边 | \`lk:o:\` 水位 + 无向量屏障 |`；L1137：`八 pass 的可调参数` → `七 pass 的可调参数`
17. L1151–1152：删两行表格行 `| \`[dream.link] top_n\` | …` 与 `| \`[dream.link] sim_floor\` | …`
18. L1177：`（没有查询向量源——与 link pass 整级跳过同语义）` → `（没有查询向量源——整级跳过）`
19. L1210–1215：删 `**link**——记忆边生产。` 整节（标题行、空行、三条子项、空行）
20. L1216：`**entity**（第七位，link 后同轮）。` → `**entity**（第六位，profile 后同轮）。`
21. L1222：`（与 link pass 成员字段同额）——120/480 这两道限额只出现在这两个 pass 的 LLM 输入上。` → `——120/480 这两道限额不出现在其他 pass 的 LLM 输入上。`
22. L1224：`dream 异步形态与 encode/link 同哲学` → `dream 异步形态与 encode 同哲学`
23. L1228：`**promote**（第八位，entity 后同轮收尾）。` → `**promote**（第七位，entity 后同轮收尾）。`
24. L1249：整行换成：

```
- 不与记忆边图谱分工：`memory_edges`（memory↔memory 相似边）已于 2026-12-14 退役——「实体周围的关系网」由实体图独立回答。
```

25. L1271：``  - `[dream.link] top_n = 0` 关闭链接级；`promote = false` `` → ``  - `promote = false` ``
26. L1383：`完整矩阵含置备、runbook 与图引擎轴见` → `完整矩阵含置备与 runbook 见`
27. L1444：`不再有输家退出，AGE 建图同锁（[deployment.zh-CN.md]` → `不再有输家退出（[deployment.zh-CN.md]`
28. L1446：整行换成：

```
- **记忆边图谱（已退役）**：`memory_edges` 表与存量行留在库里、停写不删——没有任何读面（purge 与合规清除仍会删它的行，`PurgeCounts.edges` 键保留，读数可能恒为 0 或存量数）；连同 purge / 合规清除的删行一并移除整表，记为下一个 schema 版本的欠账。
```

29. L1455：`AGE/Neo4j 镜像已交付（图引擎三实现：关系邻接后端 + AGE / Neo4j 投影，见 §2.4）` → `记忆边图谱的 AGE / Neo4j 查询投影已于 2026-12-14 退役（实体图仍在关系表上，见 §2.4）`
30. L1493：整行换成：

```
- typed `kind` 记忆边——已无对象：记忆边图谱于 2026-12-14 退役（`memory_edges` 停写不删；整表移除记欠账）。（此处原有一项候选已落地、并入正文：实体 REST 管理面——别名增删与误合纠错，见上文实体图谱边界。）
```

31. L160–172（树里 `│   ├── lingtai-graph    # 图谱域（依赖 types+store，Lingtai 门面保留` 起到 `#   Lingtai 门面；setter 由 serve open 链注入）` 止）换成：

```
│   ├── lingtai-graph    # 图谱域（实体面；依赖 store，Lingtai 门面保留一行委托；
│   │                    #   dev-deps = tempfile / serde_json / lingtai-types /
│   │                    #   tokio / async-trait）——
│   │   ├── lib.rs       #   仅模块声明与再导出（记忆边的 GraphBackend 适配层已退役）
│   │   ├── service.rs   #   GraphService——实体图查询槽（enabled / hops）+
│   │   │                #   search_graph_hits / entity_neighborhood 与 TTL 过滤；
│   │   │                #   一行委托自 Lingtai 门面，setter 由 serve open 链注入）
```

**不动**：L268（八件 interval tick 循环）、L529、L612、L966、L1265、L1360（与英文 L600 / L689 / L1048 / L1348 / L1443 成对）。

- [ ] **Step 3: README ×2、`CLAUDE.md`、配方**

`README.md`
- L15：`eight passes, rollback-able` → `seven passes, rollback-able`
- L115：`(search, memories, review, stats, graph, admin pages;` → `(search, memories, review, stats, entities, admin pages;`
- L135：`REST 80 route entries` → `REST 79 route entries`；`(22 pages)` → `(21 pages)`
- L137：`/ schema migration / graph engine |` → `/ schema migration |`
- L154：`` @1389; Neo4j @17687 is opt-in via `LINGTAI_TEST_NEO4J_URI`). `` → `@1389).`

`README.zh-CN.md`
- L15：`八 pass 提炼` → `七 pass 提炼`
- L115：`（检索、记忆、审核、统计、图谱与管理页；` → `（检索、记忆、审核、统计、实体与管理页；`
- L134：`dream 八 pass 三张图` → `dream 七 pass 三张图`
- L135：`REST 80 路由条目` → `REST 79 路由条目`；`（22 页）` → `（21 页）`
- L137：`/ schema 迁移 / 图引擎 |` → `/ schema 迁移 |`
- L154：`；Neo4j @17687 经 \`LINGTAI_TEST_NEO4J_URI\` 显式开启）` → `）`

`CLAUDE.md`
- L54 整行换成：`` | `lingtai-graph` | 图谱域（实体面）：GraphService + graph_hits 管线（记忆边图谱的查询后端已退役）。 | ``
- L56：`L2 离线提炼八 pass` → `L2 离线提炼七 pass`
- L67：`tantivy 是逃生舱；图谱面与存储面正交（sqlite + Neo4j 合法，sqlite + age 拒绝）。` → `tantivy 是逃生舱。`
- L80：`架构全景/数据模型/八 pass/安全/已知边界` → `架构全景/数据模型/七 pass/安全/已知边界`；`api.md（80 路由条目` → `api.md（79 路由条目`

`docs/recipes/llm-tiered-config.md`
- L23：`# link 边精化 / merge / promote（含 encode 内挂 cross_check）。高频短` → `# merge / promote（含 encode 内挂 cross_check）。高频短`
- L55：`# 每小时一轮八 pass` → `# 每小时一轮七 pass`

- [ ] **Step 4: 图（六个 SVG，文本节点与一处连线）**

- `docs/images/dream-passes.svg`：L11 `dream offline distillation: eight passes` → `dream offline distillation: seven passes`；删 L73–81（`  <!-- link -->` 起的 link 分组、空行与它后面的 `<line x1="571" …/>`），把留下的 L71 `  <line x1="961" y1="262" x2="709" y2="262" stroke="#5F6368" stroke-width="1.6" marker-end="url(#arrow)"/>` 换成：

```
  <line x1="961" y1="262" x2="514" y2="262" stroke="#5F6368" stroke-width="1.6" marker-end="url(#arrow)"/>
```

（profile 直连 entity；空出的槽位不重排。）
- `docs/images/dream-passes.zh-CN.svg`：同行号同改法，标题 `dream 离线提炼：八级 pass` → `dream 离线提炼：七级 pass`。
- `docs/images/architecture-layers.svg` L34：`lingtai-dream: eight-pass offline consolidation` → `lingtai-dream: seven-pass offline consolidation`；`architecture-layers.zh-CN.svg` L34：`lingtai-dream：八 pass 离线固化` → `lingtai-dream：七 pass 离线固化`。
- `docs/images/data-model.svg` L70：`link edges (src · dst)` → `legacy edges (src · dst; no longer written)`；`data-model.zh-CN.svg` L70：`link 边（src · dst）` → `存量边（src · dst；已停写）`。

- [ ] **Step 5: 验证与提交**

```bash
export PATH="/opt/homebrew/opt/libpq/bin:/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
export CARGO_TARGET_DIR=/private/tmp/lt-occam2-target
cd /private/tmp/lt-occam2-wt
xmllint --noout docs/images/dream-passes.svg docs/images/dream-passes.zh-CN.svg docs/images/architecture-layers.svg docs/images/architecture-layers.zh-CN.svg docs/images/data-model.svg docs/images/data-model.zh-CN.svg
grep -nE 'link_pass|LinkReport|LinkCfg|dream\.link\.|link_top_n|link_sim_floor|GraphBackend|RelationalGraph|AgeGraph|Neo4jGraph|EdgeMirrorHook|EdgeSyncHook|graph_neighborhood|set_graph_backend|set_edge_mirror|replace_edges|edges_for|Neo4jCfg|GraphCfg|graph_backend|neo4rs|LINGTAI_TEST_AGE_DSN|LINGTAI_TEST_NEO4J_URI|/app/graph|graph\.html|graph\.js|gph\.|nav\.graph|mem\.graph\.link|shell\.title\.graph|warmup_converge|graph_edge_total|eight pass|eight-pass|8 pass|八 pass|八级 pass|\[dream\.link\]|storage\.graph|记忆图谱|graph-engine|图引擎|rebuild_graph|link 边精化|stats, graph|统计、图谱|Neo4j @17687|/ graph engine|/ 图引擎' docs/architecture.md docs/architecture.zh-CN.md README.md README.zh-CN.md CLAUDE.md docs/recipes/llm-tiered-config.md
grep -c 'link' docs/images/dream-passes.svg docs/images/dream-passes.zh-CN.svg
```

Expected：`xmllint` 无输出；第一条 grep **恰两行**命中——`docs/architecture.md` 与 `docs/architecture.zh-CN.md` 目录树里「记忆边的 `GraphBackend` 适配层已退役」各一行（写明已退役的记档句，允许项）；`grep -c 'link'` 两图各为 0。

```bash
export PATH="/opt/homebrew/opt/libpq/bin:/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
export CARGO_TARGET_DIR=/private/tmp/lt-occam2-target
cd /private/tmp/lt-occam2-wt
git add docs/architecture.md docs/architecture.zh-CN.md README.md README.zh-CN.md CLAUDE.md docs/recipes/llm-tiered-config.md docs/images
git commit -m "docs: 批 C 口径滚动（上半）——architecture 两语七 pass 与实体图小节改写、README 与 CLAUDE.md 的 pass 数 / 路由数 / 页数、配方注释、六张图去 link 节点"
```

---

### Task 10: 文档滚动（下半）——api、configuration、deployment、testing、frozen-contracts

**Files:**
- Modify: `docs/api.md`、`docs/api.zh-CN.md`
- Modify: `docs/configuration.md`、`docs/configuration.zh-CN.md`
- Modify: `docs/deployment.md`、`docs/deployment.zh-CN.md`
- Modify: `docs/testing.md`、`docs/testing.zh-CN.md`（**只改本任务列出的口径句**；全量门校准句——`Full-suite criteria` / `全量标准` 那一行——不动）
- Modify: `docs/frozen-contracts.md`、`docs/frozen-contracts.zh-CN.md`
- **不动**：`docs/milestones*.md`、`docs/specs/`、`docs/archive/`、`integrations/`（零引用）

**Interfaces:**
- 口径与 Task 9 一致；本任务新增三条：`GET /api/graph` 与 `/app/graph` 的退役记档（锁 `tests/retired_memory_graph.rs`）、三处配置键的升级须知（置顶在 deployment §4.3、清单在 configuration §16）、测试矩阵「镜像定义仍带 AGE 扩展、测试矩阵不再使用 AGE 库；去 AGE 的镜像定义待一次构建验证」。
- 行号是尖端 `9ec76455` 的行号（Task 1–9 不碰这些文件）；带删除的文件自下而上改，或按片段定位。

- [ ] **Step 1: `docs/api.md` 与 `docs/api.zh-CN.md`**

| 行 | `docs/api.md`（旧 → 新） | `docs/api.zh-CN.md`（旧 → 新） |
|---|---|---|
| L15 | `80 route entries / 100 method handlers` → `79 route entries / 99 method handlers`；`handoffs, graph, entities admin,` → `handoffs, entities admin + entity graph,` | `80 route 项 / 100 个 method handler` → `79 route 项 / 99 个 method handler`；`handoffs、graph、entities admin（实体管理）、` → `handoffs、实体图谱与 entities admin（实体管理）、` |
| L17 | `(22 pages)` → `(21 pages)`；`search / memories / entities / graph / transcripts /` → `search / memories / entities / transcripts /` | `（22 页）` → `（21 页）`；同一处去掉 `graph / ` |
| L20 | `## 1. REST (80 route entries / 100 method handlers)` → `(79 route entries / 99 method handlers)` | `## 1. REST（80 route 项 / 100 个 method handler）` → `（79 route 项 / 99 个 method handler）` |
| L22 | `` `api/mod.rs` 68 route entries / 83 handlers `` → `` 67 route entries / 82 handlers `` | `` `api/mod.rs` 68 项 / 83 handler `` → `` 67 项 / 82 handler `` |
| L276 | `### 1.7 graph, entity graph, entities admin, and observability` → `### 1.7 entity graph, entities admin, and observability` | `### 1.7 graph、实体图谱、实体管理与观测` → `### 1.7 实体图谱、实体管理与观测` |
| L280 | 删表格行 `| \`/api/graph\` | GET | reader (+ row-level fail-closed) | memory-graph neighborhood query |` | 删表格行 `| \`/api/graph\` | GET | reader（+ 行级 fail-closed） | 记忆图谱邻域查询 |` |
| L328 / L329 | `the six secret classes (api_key / service_password / postgres DSN / neo4j password / oauth signing_key / auth_token)` → `the five secret classes (api_key / service_password / postgres DSN / oauth signing_key / auth_token)` | `六类敏感值（api_key / service_password / postgres DSN / neo4j password / oauth signing_key / auth_token）` → `五类敏感值（api_key / service_password / postgres DSN / oauth signing_key / auth_token）` |
| L621 / L622 | `Pages (22):` → `Pages (21):` | `页面（22 页）：` → `页面（21 页）：` |

L291 的整条 bullet（`` - `GET /api/graph?seed=&hops=1|2&scope=` — the memory-graph neighborhood: `` / `` ——记忆图谱邻域： `` 起）换成退役记档：

英文：

```
- `GET /api/graph` (the memory-edge graph neighborhood) was retired on 2026-12-14 (Occam batch C) and answers a route-layer 404 (empty body) when a credential is presented — locked by `tests/retired_memory_graph.rs`; `GET /api/graph/entities` keeps its path and answers as before.
```

中文：

```
- `GET /api/graph`（记忆图谱邻域）已于 2026-12-14 退役（奥卡姆批 C），带凭证请求答路由层 404（空响应体）——由 `tests/retired_memory_graph.rs` 锁定；`GET /api/graph/entities` 路径不变、行为不变。
```

L623 / L624：删 `graph (memory-seeded neighborhood: the seed at the centre, hop rings, edge weight → thickness and darkness, click a node to re-seed; entered from the memory detail page or by memory id), ` / `、graph（记忆图谱：种子居中、跳数成环、边粗细深浅映射 weight、点击节点换种子；入口在记忆详情页，或直接输入记忆 id）`。

L627 / L628：在句末（`locked as retired by \`tests/retired_ui.rs\`.` / `锁为退役态。` 之后）追加一句：

英文：`` ``GET /api/graph`` and ``/app/graph`` are locked by `tests/retired_memory_graph.rs` (retired 2026-12-14, Occam batch C). ``

中文：`` `GET /api/graph` 与 `/app/graph` 由 `tests/retired_memory_graph.rs` 锁为退役态（2026-12-14，奥卡姆批 C）。 ``

- [ ] **Step 2: `docs/configuration.md` 与 `docs/configuration.zh-CN.md`（两语同行号）**

| 行 | 英文（旧 → 新） | 中文（旧 → 新） |
|---|---|---|
| L17 | ` / graph-authority keys)` → `)` | ` / 图谱权威键）` → `）` |
| L34 | `` \| `[storage]` / `[storage.postgres]` / `[storage.graph]` \| storage backend, BM25 channel, graph engine, guard probe \| `` → `` \| `[storage]` / `[storage.postgres]` \| storage backend, BM25 channel, guard probe \| `` | `` \| `[storage]` / `[storage.postgres]` / `[storage.graph]` \| 存储后端、BM25 通道、图引擎、守卫探活 \| `` → `` \| `[storage]` / `[storage.postgres]` \| 存储后端、BM25 通道、守卫探活 \| `` |
| L37 | `` \| `[dream]` / `[dream.link]` / `[dream.entity_graph]` \| `` → `` \| `[dream]` / `[dream.entity_graph]` \| `` | 同英文 |
| L167 | `## 3. Storage ([storage] / [storage.postgres] / [storage.graph])` → `## 3. Storage ([storage] / [storage.postgres])` | `## 3. 存储（[storage] / [storage.postgres] / [storage.graph]）` → `## 3. 存储（[storage] / [storage.postgres]）` |
| L176、L178、L179 | 删三行表格行（`storage.postgres.graph_backend`、`storage.graph.graph_backend`、`storage.graph.neo4j.uri/user/password`） | 同英文 |
| L207 | `/ entity / link / merge / promote;` → `/ entity / merge / promote;` | `/ entity / link / merge / promote；` → `/ entity / merge / promote；` |
| L217 | `## 6. dream offline consolidation ([dream] / [dream.link] / [dream.entity_graph])` → `([dream] / [dream.entity_graph])` | `## 6. dream 离线固化（[dream] / [dream.link] / [dream.entity_graph]）` → `（[dream] / [dream.entity_graph]）` |
| L239–243 | 删两行 `dream.link.top_n` / `dream.link.sim_floor` 表格行与其后的空行、`Link-tier degradation: …` 整段、再一个空行 | 删同两行、空行、`链接级降级：…` 整段、空行 |
| L413 | ` — link needs an embedder (rule edges without chat); retrieval unaffected` → `; retrieval unaffected` | `——link 需要嵌入器（无 chat 时降级为规则边）；检索不受影响` → `；检索不受影响` |

L444（`Locked by \`retired_feedback_keys_are_rejected\` …` / `由 … 的 \`retired_feedback_keys_are_rejected\` 锁定。`）之后、`**Unknown keys**` 段之前插入批 C 一块（前后各留一个空行）：

英文：

```
Retired with the memory-edge graph on 2026-12-14 (Occam batch C) — **a config that still carries one of them fails at startup**: the TOML parse is rejected with ``unknown field `<key>` `` naming the key. Delete these lines before upgrading:

- `storage.postgres.graph_backend` — retired with the graph-engine axis; the error names `graph_backend`. **Both sample configs carried `graph_backend = "relational"`**, so a deployment set up from either sample hits this on upgrade.
- `[storage.graph]` — the whole section (including its `neo4j` sub-table); the error names `graph`.
- `[dream.link]` — the whole section (`top_n` / `sim_floor`), retired with the dream link pass; the error names `link`.

Locked by `retired_memory_graph_keys_are_rejected` in `crates/lingtai-server/src/config/tests.rs`.
```

中文：

```
自 2026-12-14（奥卡姆批 C）起随记忆边图谱退役的三处配置——**存量配置残留即启动失败**：TOML 解析被拒并报 ``unknown field `<键名>` ``。升级前先删掉这些行：

- `storage.postgres.graph_backend`——随图引擎这条轴一并退役；报错指名 `graph_backend`。**两份样例配置都带着 `graph_backend = "relational"`**——照任一份样例配出来的部署升级时都会撞上。
- `[storage.graph]`——整段（含 `neo4j` 子表）；报错指名 `graph`。
- `[dream.link]`——整段（`top_n` / `sim_floor`），随 dream link pass 退役；报错指名 `link`。

由 `crates/lingtai-server/src/config/tests.rs` 的 `retired_memory_graph_keys_are_rejected` 锁定。
```

- [ ] **Step 3: `docs/deployment.md` 与 `docs/deployment.zh-CN.md`**

1. L5：`the single-writer guard, the graph-engine axis, credential/log hygiene` → `the single-writer guard, credential/log hygiene` / `单写者守卫、图引擎轴、凭证与日志卫生` → `单写者守卫、凭证与日志卫生`。
2. L33：`), and the graph engine defaults to the relational CTE — set \`[storage.postgres] graph_backend = "age"\` to use the AGE that ships in the same database (or run a separate Neo4j, see §3.4). Bringing the sample up` → `). Bringing the sample up` / `），图引擎缺省走关系 CTE，需要 AGE 时设 \`[storage.postgres] graph_backend = "age"\` 即可用库内自带的 AGE（或独立 Neo4j，见 §3.4）。把样例拉起共四步` → `）。把样例拉起共四步`。
3. L65 不动（镜像事实：`pg_search + pgvector + AGE`）。
4. L95–107（`### 3.4 Optional: graph engine` / `### 3.4 可选：图引擎` 整节，到 `**The \`memory_edges\` table is always the source of truth**` 段为止）换成：

英文：

```
### 3.4 Entity graph (no graph database)

The entity graph (`entities` / `entity_relations`, produced by the dream `entity` pass) is served from the relational tables by adjacency walk and exposed through `GET /api/graph/entities`, `/api/entities*`, the `/app/entities` page, and the `graph_hits` context block — there is no graph-engine axis and no graph configuration key. The memory-edge graph that used to sit here (`memory_edges` writes, the dream link pass, `GET /api/graph`, the Apache AGE / Neo4j query projections) was retired on 2026-12-14 (Occam batch C): the `memory_edges` table stays in the schema, unwritten, and the `lingtai-pg17-all` image still carries the AGE extension — nothing loads it.
```

中文：

```
### 3.4 实体图（无图数据库）

实体图（`entities` / `entity_relations`，由 dream `entity` pass 产出）直接在关系表上做邻接遍历，经 `GET /api/graph/entities`、`/api/entities*`、`/app/entities` 页与 `graph_hits` 上下文块暴露——没有图引擎这条轴，也没有图配置键。此前此处的记忆边图谱（`memory_edges` 写入、dream link pass、`/api/graph`、Apache AGE / Neo4j 查询投影）已于 2026-12-14 退役（奥卡姆批 C）：`memory_edges` 表留在 schema 里停写不删，`lingtai-pg17-all` 镜像仍带 AGE 扩展——没有任何代码再加载它。
```

5. L148（批 B 的 `**Upgrade note — config keys removed on 2026-12-13**` / `**升级须知——2026-12-13 起删除的配置键**`）**之前**插入批 C 的升级须知（置顶在批 B 之前）：

英文：

```
- **Upgrade note — config keys removed on 2026-12-14** (the memory-edge graph's retirement, Occam batch C): a config that still carries `graph_backend` under `[storage.postgres]`, the `[storage.graph]` section (with its `neo4j` sub-table), or the `[dream.link]` section **fails at startup** — the TOML parse is rejected and the error names the key (``unknown field `graph_backend` `` / ``unknown field `graph` `` / ``unknown field `link` ``). **Both sample configs carried `graph_backend = "relational"`**, so a deployment set up from either sample hits this on upgrade: delete the line before upgrading. In the same batch `GET /api/graph` and the `/app/graph` page were withdrawn (the entity-graph routes are untouched) and the `neo4j_password` flag left `/api/system/config`; the full removed-key list is in [configuration.md](configuration.md) §16.
```

中文：

```
- **升级须知——2026-12-14 起删除的配置键**（记忆边图谱退役，奥卡姆批 C）：配置里仍带 `[storage.postgres]` 段的 `graph_backend`、`[storage.graph]` 段（含 `neo4j` 子表）或 `[dream.link]` 段的，**启动失败**——TOML 解析被拒，错误指名该键（``unknown field `graph_backend` `` / ``unknown field `graph` `` / ``unknown field `link` ``）。**两份样例配置都带着 `graph_backend = "relational"`**，照任一份样例配出来的部署升级时都会撞上：升级前先删掉这一行。同批摘除了 `GET /api/graph` 与 `/app/graph` 页（实体图谱路由不动），`/api/system/config` 去掉 `neo4j_password` 密钥位；完整的已删键清单见 [configuration.zh-CN.md](configuration.zh-CN.md) §16。
```

6. L151：删 `` `graph_backend = "age"` takes the same lock for graph creation. `` / `` `graph_backend = "age"` 的建图取同一把锁。 ``（连同其后的一个空格）。
7. L214：删 `Under the AGE/Neo4j graph-engine deployment forms,` 起到 `(a restart suffices).` 止的整句（含尾随空格）/ 删 `AGE/Neo4j 图引擎形态下另有一条：` 起到 `重启即收敛。` 止的整句。
8. L239–240 / L238–239：`   built locally from environments/pg17-all/) + neo4j (optional service, --profile graph)` → `   built locally from environments/pg17-all/)`；`   由 environments/pg17-all/ 本地构建）+ neo4j（可选服务，--profile graph）` → `   由 environments/pg17-all/ 本地构建）`。
9. L246 / L245：删 ` — plus, with \`graph_backend = "age"\`, up to 2 AGE-only connections per process (§3.4)` / 删 `；\`graph_backend = "age"\` 时每进程另加至多 2 条 AGE 专用连接（§3.4）`。
10. L255 / L254：`(§4.3, the bootstrap lock), and AGE graph creation takes the same lock. Regression cases:` → `(§4.3, the bootstrap lock). Regression case:`；`(7 of 8 concurrent connectors failed before the fix, on a `pg_namespace_nspname_index` unique violation) and `age_attach_concurrent_on_fresh_database_creates_graph_once` (5 of 6 before).` → `(7 of 8 concurrent connectors failed before the fix, on a `pg_namespace_nspname_index` unique violation).` / `（§4.3 首连引导锁），AGE 建图同锁；回归用例` → `（§4.3 首连引导锁）。回归用例`；`（修复前 8 方并发 7 方失败，实为 `pg_namespace_nspname_index` 唯一约束冲突）与 `age_attach_concurrent_on_fresh_database_creates_graph_once`（修复前 6 方 5 败）。` → `（修复前 8 方并发 7 方失败，实为 `pg_namespace_nspname_index` 唯一约束冲突）。`
11. L293 / L292：`Not yet exercised on the real stack: the \`--profile graph\` Neo4j path and a rolling upgrade across image versions;` → `Not yet exercised on the real stack: a rolling upgrade across image versions;` / 删子串 `` `--profile graph` 的 Neo4j 路径，以及 ``。
12. L297 / L296：删整条 bullet（`- Graph engine deployment live probing (AGE extension install …` / `- 图引擎部署实探（…`）。

- [ ] **Step 4: `docs/testing.md` 与 `docs/testing.zh-CN.md`**

1. L105 / L107（`--warmup-secs` 的说明 bullet）整条换成：

英文：

```
- `--warmup-secs <N>` — after seeding / reuse and before the first query, the **pipeline-seeded** arm waits for the encode target: polls the cumulative `dream.encode` `transcripts_scanned` (summed over `GET /api/dream/runs`) until it reaches the seeded segment count — a deterministic target, not interval flatness (the per-round stats reading stays flat while an LLM round is in flight and false-converges; a finding from the §2.1 ablation). The memory-seeded arm has no warmup: the edge-set polling it used to do was retired with the memory-edge graph on 2026-12-14; passing the flag there only prints a stderr note.
```

中文：

```
- `--warmup-secs <N>`——播种/复用完成后、首查询前，**管线播种**臂等 encode 目标：轮询 `GET /api/dream/runs` 全量累计 `dream.encode` 的 `transcripts_scanned` 至播种段数——确定性目标而非间隔持平（stats 的逐轮读数在 LLM 轮在飞期间恒持平会伪收敛；§2.1 消融实测发现）。记忆播种臂没有预热等待：它原有的图边集轮询已随记忆边图谱于 2026-12-14 退役，带了这个旗标只在 stderr 打一行提示。
```

2. L659 / L656：`- 10 dedicated dream test files (eight passes;` → `- 9 dedicated dream test files (seven passes;` / `- dream 专测 10 文件（八个 pass；` → `- dream 专测 9 文件（七个 pass；`。
3. L682 / L679：`the memory-graph page (hop rings, label truncation, emphasis by hop, edge tooltip, re-seed, stale-response race, empty and 404 states), ` → `the retired \`/app/graph\` answering 404, the entity page's graph area (cytoscape, two nodes one relation), the memory detail page without the graph entry, ` / `记忆图谱页（跳数成环、标签截断、按跳数强调、边悬停浮层、换种子、旧响应竞态、空态与 404 态）、` → `退役页 \`/app/graph\` 答 404、实体页图区（cytoscape，两节点一关系）、记忆详情页无图谱入口、`。
4. L688 / L685：`(the pages suite inserts graph edges directly)` → `(the pages suite inserts entity-graph rows directly)` / `（页面套件直插图谱边）` → `（页面套件直插实体图数据）`。
5. L696 / L693：`carries the three-way PG test matrix` → `carries the two-way PG test matrix` / `以 database 隔离承载三路 PG 测试矩阵` → `以 database 隔离承载两路 PG 测试矩阵`；删 L699 / L696（`lingtai_age` 子项）；删 L701 / L698（`**Neo4j container** @17687` / `**Neo4j 容器** @17687` 整条）。
6. 删 L710 / L707（`LINGTAI_TEST_AGE_DSN` 一行）与 L712 / L709（`LINGTAI_TEST_NEO4J_URI` 一行）。
7. L717 / L714：`the PG/AGE/LDAP cases skip-warn` → `the PG/LDAP cases skip-warn` / `PG/AGE/LDAP 用例 skip-warn` → `PG/LDAP 用例 skip-warn`；`the three DSNs and the LDAP URL` → `the two DSNs and the LDAP URL` / `三路 DSN 与 LDAP URL` → `两路 DSN 与 LDAP URL`；`panic for PG/AGE;` → `panic for PG;` / `（PG/AGE 报「已设但连接失败」panic；` → `（PG 报「已设但连接失败」panic；`；删 ` Neo4j is the exception: its URI is not injected by default, so those cases skip-warn either way (§5.2).` / 删 `Neo4j 是例外：其 URI 缺省不注入，这类用例两种跑法下都是 skip-warn（见 §5.2）。`。
8. L718 / L715：删 ` / \`LINGTAI_TEST_AGE_DSN\``；`(Neo4j without an injected URI, the unset rerank URL,` → `(the unset rerank URL,` / `（未注入 URI 的 Neo4j、未设的 rerank URL、` → `（未设的 rerank URL、`。
9. L721 / L718：删 ` (an AGE copy needs \`CREATE EXTENSION age\` + \`create_graph\`)` / 删 `（AGE 副本须 \`CREATE EXTENSION age\` + \`create_graph\`），`。
10. L726 / L723：`The three bootstrap-lock cases against the real database (lingtai-store \`dual_tests/pg_connect.rs\` and the concurrent AGE graph-creation case in lingtai-graph) each create a **dedicated temporary database** (\`lingtai_test_boot_*\` / \`lingtai_test_ageboot_*\` carrying the process id,` → `The two bootstrap-lock cases against the real database (lingtai-store \`dual_tests/pg_connect.rs\`) each create a **dedicated temporary database** (\`lingtai_test_boot_*\` carrying the process id,` / `首连引导锁的三条真库用例（lingtai-store \`dual_tests/pg_connect.rs\`、lingtai-graph 的 AGE 并发建图）各建**独立临时库**（\`lingtai_test_boot_*\` / \`lingtai_test_ageboot_*\`，带进程号，` → `首连引导锁的两条真库用例（lingtai-store \`dual_tests/pg_connect.rs\`）各建**独立临时库**（\`lingtai_test_boot_*\`，带进程号，`。

**不动**：L619 / L616（里程碑读数里的 `PG/AGE/Neo4j 真跑`、`lingtai_age`——历史读数）、L557 的全量标准校准句、§2.4 的图排序路历史读数。

- [ ] **Step 5: `docs/frozen-contracts.md` 与 `docs/frozen-contracts.zh-CN.md`**

1. L49–50 / L41–42（图排序路铁则的末句）换成一行（保持三空格缩进）：

```
   The memory-edge layer was retired on 2026-12-14 (`memory_edges` stays in the schema, unwritten); the entity graph is the only graph surface.
```

```
   记忆边层已于 2026-12-14 退役（`memory_edges` 表停写不删）；实体图谱是唯一的图面。
```

2. 批 B 的例外记档 bullet（英文到 `  Record: \`docs/specs/2026-12-13-occam-b-feedback-retire.md\`.` 止；中文到 `…\`docs/specs/2026-12-13-occam-b-feedback-retire.md\`。` 止）之后、空行之前，加批 C 的例外记档：

英文（单行 bullet，续行缩进两空格）：

```
- **`GET /api/graph` and the `/app/graph` page withdrawn; three config entries and one secret flag removed** (2026-12-14, Occam batch C): the memory-edge graph (the dream link pass, the `memory_edges` read/write chain, and the Apache AGE / Neo4j query projections) was retired in one step, again with no deprecation window and under the same sanctioned deviation as batch B — the invariant above governs how existing routes evolve and has no provision for withdrawing one. The entity-graph routes are untouched: `GET /api/graph/entities` keeps its path (renaming would be pure ripple) and answers as before. In the same batch the config entries `storage.postgres.graph_backend`, `[storage.graph]` (with its `neo4j` sub-table), and `[dream.link]` were deleted — a stock config that still carries one fails at startup naming the key; **both sample configs carried `graph_backend = "relational"`**, so this is the first retirement that every sample-config deployment meets on upgrade. `/api/system/config` lost the `neo4j_password` flag from `auth.secrets` (configured booleans only, as before). Replacement path: memory-to-memory adjacency is no longer a product surface — `GET /api/graph/entities`, `/app/entities`, and the `graph_hits` block carry the entity graph. The `memory_edges` table stays in the schema, unwritten; dropping it is a recorded debt. Record: `docs/specs/2026-12-14-occam-c-memory-graph-retire.md`.
```

中文：

```
- **`GET /api/graph` 与 `/app/graph` 页摘除、三处配置与一个密钥位删除**（2026-12-14，奥卡姆批 C）：记忆边图谱（dream link pass、`memory_edges` 读写链、Apache AGE / Neo4j 查询投影）一步退役，同样不设弃用期、同样按批 B 的特例偏离处理——上方铁则规定的是既有路由如何演进，并没有「摘除一条路由」的条款。实体图谱路由不动：`GET /api/graph/entities` 路径不改（改名是纯涟漪），行为不变。同批删除三处配置——键 `storage.postgres.graph_backend`、`[storage.graph]`（含 `neo4j` 子表）与 `[dream.link]`——存量配置残留即启动失败并指名该键；**两份样例配置都带着 `graph_backend = "relational"`**，这是照样例配置的部署升级时人人会撞上的第一次退役。`/api/system/config` 的 `auth.secrets` 去掉 `neo4j_password` 位（照旧只回已配置布尔）。替代路径：记忆与记忆的邻接不再是产品面——实体图谱由 `GET /api/graph/entities`、`/app/entities` 与 `graph_hits` 块承载。`memory_edges` 表留在 schema 里停写不删；整表移除记欠账。记档：`docs/specs/2026-12-14-occam-c-memory-graph-retire.md`。
```

- [ ] **Step 6: 验证与提交**

```bash
export PATH="/opt/homebrew/opt/libpq/bin:/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
export CARGO_TARGET_DIR=/private/tmp/lt-occam2-target
cd /private/tmp/lt-occam2-wt
grep -cE 'link_pass|LinkCfg|dream\.link\.(top_n|sim_floor)|GraphBackend|GraphBackendKind|RelationalGraph|AgeGraph|Neo4jGraph|EdgeMirrorHook|EdgeSyncHook|graph_neighborhood|set_graph_backend|set_edge_mirror|replace_edges|edges_for|Neo4jCfg|GraphCfg|graph_backend|neo4rs|LINGTAI_TEST_AGE_DSN|LINGTAI_TEST_NEO4J_URI|lingtai_age|lingtai_test_ageboot|age_attach_concurrent|/api/graph([^/]|$)|/app/graph|graph\.html|graph\.js|warmup_converge|graph_edge_total|eight passes|eight-pass|8 pass|八 pass|八个 pass|\[dream\.link\]|storage\.graph|记忆图谱|graph-engine|图引擎|rebuild_graph|neo4j password|profile graph|AGE/Neo4j|PG/AGE|三路 PG|three-way PG|三图实现|三实现|three graph-backend|link / entity|link needs an embedder|memory graph page|记忆图谱页|22 pages|22 页|80 route|68 route|68 项|83 handler|six secret|六类敏感' docs/api.md docs/api.zh-CN.md docs/configuration.md docs/configuration.zh-CN.md docs/deployment.md docs/deployment.zh-CN.md docs/testing.md docs/testing.zh-CN.md docs/frozen-contracts.md docs/frozen-contracts.zh-CN.md
```

Expected（每文件恰这些行，全是退役记档句或历史读数行）：

```
docs/api.md:2
docs/api.zh-CN.md:2
docs/configuration.md:3
docs/configuration.zh-CN.md:3
docs/deployment.md:2
docs/deployment.zh-CN.md:2
docs/testing.md:2
docs/testing.zh-CN.md:2
docs/frozen-contracts.md:1
docs/frozen-contracts.zh-CN.md:1
```

（api 两语 = L291 退役记档 + 工作台节追加句；configuration 两语 = 批 C 块的三条 bullet；deployment 两语 = §3.4 新段 + 升级须知；testing 两语 = 里程碑读数那一行历史读数 + 页面套件的 `/app/graph` 404 一句；frozen-contracts 两语 = 批 C 例外记档。行数对不上就逐行看是漏改还是多改。）

```bash
export PATH="/opt/homebrew/opt/libpq/bin:/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
export CARGO_TARGET_DIR=/private/tmp/lt-occam2-target
cd /private/tmp/lt-occam2-wt
git add docs/api.md docs/api.zh-CN.md docs/configuration.md docs/configuration.zh-CN.md docs/deployment.md docs/deployment.zh-CN.md docs/testing.md docs/testing.zh-CN.md docs/frozen-contracts.md docs/frozen-contracts.zh-CN.md
git commit -m "docs: 批 C 口径滚动（下半）——api 两语路由表与退役记档、configuration 两语键表与升级清单、deployment 两语 §3.4 改实体图并置顶升级须知、testing 两语预热说明与容器矩阵、frozen-contracts 两语例外记档"
```

---

### Task 11: 全量门、浏览器级验证、行为门与终扫（控制者执行）

**Files:**
- Read: 全仓
- Modify（收口记档，最后一步）：`docs/specs/2026-12-14-occam-c-memory-graph-retire.md` §八、`docs/specs/README.md`（批 C 行状态）、`docs/specs/2026-12-12-occam-program.md`（总账 C 行状态）、`docs/testing.md` / `docs/testing.zh-CN.md`（**只有这一步**改全量门校准句——通过数与目标数换成实测值）

**Interfaces:**
- Consumes: Task 1–10 的分支尖端。
- Produces: 读数表（写进 spec §八）；分支尖端即合并确认点（R-C-10）。
- `docs/milestones*.md` 两语的行留给合并后的收口记档（要记合并提交号），本任务不写。

- [ ] **Step 1: 排队、容器与私有库**

确认没有别的会话在跑全量或验收（按 comm 与参数看进程，过滤掉承载本条命令的 shell）；PG 容器 `lingtai-pg17-all` 活着；LDAP 容器 `lingtai-openldap-test` 不在就起（`docker --context colima-dev compose -p lingtai-ldap -f environments/ldap/docker-compose.yml up -d --force-recreate`）。私有库重建三路：`lingtai_r`（tantivy 逃生舱路径）、`lingtai_rpg`（pg_search 主路径）、`lingtai_rrestore`（快照恢复；用户须可写）——扩展集与共享库 `lingtai_tantivy` / `lingtai_test` / `lingtai_test_restore` 逐一对齐；批 B / J 的私有库已删，本批不建 AGE 库。中断重跑前先清 `lingtai%` 库的 idle 客户端后端。

- [ ] **Step 2: 全量门（私有库，后台跑）**

```bash
export PATH="/opt/homebrew/opt/libpq/bin:/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
export CARGO_TARGET_DIR=/private/tmp/lt-occam2-target
mkdir -p /tmp/lt-occam-c-ctrl
export LINGTAI_TEST_PG_DSN=postgres://lingtai:lingtai@127.0.0.1:15436/lingtai_r \
       LINGTAI_TEST_PGSEARCH_DSN=postgres://lingtai:lingtai@127.0.0.1:15436/lingtai_rpg \
       LINGTAI_TEST_PG_RESTORE_DSN=postgres://lingtai:lingtai@127.0.0.1:15436/lingtai_rrestore \
       LINGTAI_TEST_ALL_LOG=/tmp/lt-occam-c-ctrl/test-all.log
cd /private/tmp/lt-occam2-wt
scripts/test-all.sh
```

Expected: 尾行 `== test-all EXIT rc=0 ==`；按各目标结果行的 `passed` 求和与 `failed` 求和判读（不用 `grep FAIL`）；`panicked at` 只允许出现在 `env_restore_guard_survives_panic`；`grep -c 'skip-warn:'` 剩下的只有设计内的门控（未设的 rerank URL、缺 pg_dump/pg_restore 客户端），不得点名 `LINGTAI_TEST_PG_DSN` / `LINGTAI_TEST_PGSEARCH_DSN` / `LINGTAI_TEST_LDAP_URL`；日志里不出现 `LINGTAI_TEST_AGE_DSN` 与 `Neo4j` 的 skip-warn（两路矩阵已不在脚本里）。目标数预期比校准值 100 少 2（删 `lingtai-dream/tests/link.rs`、`lingtai-memory/tests/graph_default.rs`、`lingtai-server/tests/graph.rs` 三个测试目标，加 `lingtai-server/tests/retired_memory_graph.rs` 一个）——以实测为准。跑完核对重编单元数不为零（缓存跨检出路径复用会跑旧二进制）。

- [ ] **Step 3: 验收与浏览器级**

- `LINGTAI_ACCEPT_PG_DSN=postgres://lingtai:lingtai@127.0.0.1:15436/lingtai_rpg scripts/accept-m3.sh`：Expected 末行 `ALL PASS`。
- `scripts/ui-verify.sh --build --bin /private/tmp/lt-occam2-target/debug/lingtai`（缓存不在仓库 `target/` 时必须显式带 `--bin`，否则构建成功后仍报找不到二进制、退出码 3 是假跳过）：Expected 全套通过、退出码 0。人工看三处——侧栏与命令面板无「记忆图谱」、记忆详情页无「图谱邻域」按钮、`/app/entities` 图区仍能渲染。

- [ ] **Step 4: 行为门 C1（无需模型）**

(a) cargo 级锁一次跑齐：

```bash
export PATH="/opt/homebrew/opt/libpq/bin:/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
export CARGO_TARGET_DIR=/private/tmp/lt-occam2-target
cd /private/tmp/lt-occam2-wt
cargo test -p lingtai-server --test retired_memory_graph --test entities_graph --test static_ui --test retired_ui
cargo test -p lingtai-server --lib config
cargo test -p lingtai-server --lib dream_sched
cargo test -p lingtai-dream
cargo test -p lingtai-mcp --test smoke_stdio --test rest --test direct
```

Expected: 全绿——`retired_memory_graph` 三把锁（`/api/graph` 带凭证 404 空体、`/app/graph` 404、`/api/system/config` 无 `neo4j_password`）；`entities_graph` 原样全过（`/api/graph/entities` 仍 200）；`retired_memory_graph_keys_are_rejected` 与两份样例配置的键集守卫全过（样例删行后严格解析通过）；`pass_order_matches_sched_sequence` 与 `dream_dispatch_sequence_locked_to_pass_order` 锁住七项；MCP 三形态的 `tools/tools_coverage` 用例仍是十二件。

(b) 真二进制的启动探针（`debug/lingtai` 由 Step 3 的 `--build` 产出）：

```bash
export PATH="/opt/homebrew/opt/libpq/bin:/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
mkdir -p /tmp/lt-occam-c-c1/data
printf '[storage.postgres]\ngraph_backend = "relational"\n' > /tmp/lt-occam-c-c1/c1-graph-backend.toml
printf '[storage.graph]\ngraph_backend = "neo4j"\n' > /tmp/lt-occam-c-c1/c1-storage-graph.toml
printf '[dream.link]\ntop_n = 4\n' > /tmp/lt-occam-c-c1/c1-dream-link.toml
for f in c1-graph-backend c1-storage-graph c1-dream-link; do
  perl -e 'alarm shift; exec @ARGV' 8 /private/tmp/lt-occam2-target/debug/lingtai serve --config /tmp/lt-occam-c-c1/$f.toml
  echo "$f rc=$?"
done
```

Expected: 三次都是秒退、`rc` 非 0 且不是 142（142 = 超时，说明键被照收，是红），stderr 依次含 ``unknown field `graph_backend` ``、``unknown field `graph` ``、``unknown field `link` ``。

(c) 零图谱配置能起、读面只剩实体图。SQLite：

```bash
export PATH="/opt/homebrew/opt/libpq/bin:/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
cat > /tmp/lt-occam-c-c1/c1-sqlite.toml <<'EOF'
[server]
bind = "127.0.0.1:18420"

[storage]
backend = "sqlite"
data_dir = "/tmp/lt-occam-c-c1/data"
EOF
/private/tmp/lt-occam2-target/debug/lingtai serve --config /tmp/lt-occam-c-c1/c1-sqlite.toml > /tmp/lt-occam-c-c1/serve-sqlite.log 2>&1 &
echo $! > /tmp/lt-occam-c-c1/serve.pid
curl --retry 30 --retry-connrefused --retry-delay 1 -s -o /dev/null http://127.0.0.1:18420/api/index
curl -s -o /dev/null -w 'GET /api/graph -> %{http_code} %{size_download}\n' http://127.0.0.1:18420/api/graph
curl -s -o /dev/null -w 'GET /api/graph/entities -> %{http_code} %{size_download}\n' 'http://127.0.0.1:18420/api/graph/entities?seed=nope&hops=1'
curl -s -o /dev/null -w 'GET /app/graph -> %{http_code} %{size_download}\n' http://127.0.0.1:18420/app/graph
kill "$(cat /tmp/lt-occam-c-c1/serve.pid)"
```

Expected: `/api/graph` → `404 0`（路由层，空体）；`/api/graph/entities` → 响应体非空（应用层处理器在场——种子不存在时是带 JSON 的 4xx 或空态 200 都算）；`/app/graph` → `404`。PG（私有库，全量门跑完之后再做）同法：配置换 `[storage] backend = "postgres"` + `[storage.postgres] dsn = "postgres://lingtai:lingtai@127.0.0.1:15436/lingtai_rpg"`、`bind = "127.0.0.1:18421"`，三条读数相同。

- [ ] **Step 5: 行为门 C2（调用方核实）**

```bash
export PATH="/opt/homebrew/opt/libpq/bin:/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
export CARGO_TARGET_DIR=/private/tmp/lt-occam2-target
cd /private/tmp/lt-occam2-wt
grep -rnE '/api/graph(\?|"| |$)' integrations scripts crates config.example.toml config.server.example.toml docs/*.md docs/recipes | grep -v '/api/graph/entities'
grep -rnE '/app/graph' integrations scripts crates config.example.toml config.server.example.toml docs/*.md docs/recipes
cargo test -p lingtai-graph
cargo test -p lingtai-server --test serve graph_hits
cargo test -p lingtai-mcp --test smoke_stdio --test rest --test direct graph_hits
rtk proxy git diff "20 20 12 61 79 80 81 701 33 98 100 204 250 395 398 399 400git log --format=%H -1 -- docs/superpowers/plans/2026-12-14-occam-c-memory-graph-retire.md)"..HEAD --stat -- crates/lingtai-graph crates/lingtai-search/src/engine
```

Expected: 第一条 grep 只命中退役记档与锁——`crates/lingtai-server/tests/retired_memory_graph.rs`、`docs/api.md` / `docs/api.zh-CN.md` 各两行、`docs/deployment.md` / `docs/deployment.zh-CN.md` §3.4 各一行、`docs/frozen-contracts.md` / `docs/frozen-contracts.zh-CN.md` 各一行；第二条只命中 `tests/retired_memory_graph.rs`、`tests/static_ui.rs`（缺席断言）、`scripts/ui-verify/suite-pages.cjs`（404 断言）、上述文档的同一批行加 `docs/testing*.md` 页面套件一行；`integrations/`、两份样例配置、其余 `docs/*.md` 零命中。`lingtai-graph` 全绿、`graph_hits` 族全绿。`--stat` 里 `crates/lingtai-search/src/engine` 只有 Task 2 列的一处注释改动，`crates/lingtai-graph` 里 `tests/graph_hits.rs` 只少测试替身的两条转发——**这是与 spec §五「`graph_hits` 测试族一行未改」的已知出入**（`StoreBackend` 契约减两方法后替身必须随动，见文末「与规格的出入」第 2 条）；实体面的断言一条没动。

- [ ] **Step 6: 终扫**

```bash
export PATH="/opt/homebrew/opt/libpq/bin:/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
cd /private/tmp/lt-occam2-wt
SCOPE="crates integrations scripts config.example.toml config.server.example.toml environments deploy CLAUDE.md README.md README.zh-CN.md docs/*.md docs/recipes"
grep -rnE 'link_pass|LinkReport|LINK_SYSTEM_PROMPT|LinkCfg|dream\.link\.|link_top_n|link_sim_floor' $SCOPE
grep -rnE 'GraphBackend|GraphBackendKind|RelationalGraph|AgeGraph|Neo4jGraph|EdgeMirrorHook|EdgeSyncHook|graph_neighborhood|set_graph_backend|set_edge_mirror' $SCOPE
grep -rnE 'replace_edges|edges_for|NewEdge|canonical_edge|ensure_edge_' $SCOPE
grep -rnE 'Neo4jCfg|GraphCfg|graph_backend|neo4rs|LINGTAI_TEST_AGE_DSN|LINGTAI_TEST_NEO4J_URI' $SCOPE
grep -rnE '/api/graph(\?|"| |$)' $SCOPE | grep -v '/api/graph/entities'
grep -rnE '/app/graph|graph\.html|graph\.js|gph\.|nav\.graph|mem\.graph\.link|shell\.title\.graph' $SCOPE
grep -rnE 'warmup_converge|graph_edge_total' $SCOPE
grep -rnE '八 pass|eight pass|8 pass' $SCOPE
```

zsh 不拆未加引号的变量时把 `$SCOPE` 写成 `${=SCOPE}`。Expected（允许项之外零命中）：

| 模式 | 允许的命中 |
|---|---|
| 1（link pass 符号） | 无 |
| 2（图谱后端） | `docs/architecture.md`、`docs/architecture.zh-CN.md` 目录树各一行「`GraphBackend` 适配层已退役」 |
| 3（边契约） | 只有 `ensure_edge_hops`（`StoreBackend::relations_from_entities` 在用，Task 6 留） |
| 4（配置与依赖） | 只有文档的退役记档：`docs/configuration*.md` 批 C 块各三行、`docs/deployment*.md` 升级须知各一行、`docs/frozen-contracts*.md` 批 C 记档各一行 |
| 5（`/api/graph`） | Step 5 列的退役记档与锁 |
| 6（`/app/graph` 与前端键） | Step 5 列的退役记档、缺席断言与 404 断言 |
| 7（预热） | 无 |
| 8（八 pass） | 无（`docs/milestones*.md`、`docs/archive/`、`docs/specs/`、`docs/superpowers/` 不在扫描面里） |

- [ ] **Step 7: 整分支评审**

评审者读 `rtk proxy git diff "20 20 12 61 79 80 81 701 33 98 100 204 250 395 398 399 400git log --format=%H -1 -- docs/superpowers/plans/2026-12-14-occam-c-memory-graph-retire.md)"..HEAD`（不按任务切片，一次看全），对照本计划的 Global Constraints 与「与规格的出入」逐条核；重点看三处——Task 6 直 SQL 夹具的列名与两后端方言、Task 3 浏览器级脚本改写后的选择器、Task 4 新 `open_lingtai` 的守卫连接与图后端卸掉后的连接预算。发现的问题走修复回合。

- [ ] **Step 8: 收口记档**

把提交序列、执行中改判、评审轨迹、读数表（全量门通过数 / 目标数、验收、浏览器级、C1 三表、C2、终扫八模式）写进 spec §八；`docs/specs/README.md` 的批 C 行与总账 `docs/specs/2026-12-12-occam-program.md` 的 C 行改成「已收口，停在合并确认点（分支 `occam-c-memory-graph-retire`，未合入 main；全量门与行为门 C1 / C2 的读数；收口记档见批 C spec §八）」；`docs/testing.md` 的 `Full-suite criteria` 与 `docs/testing.zh-CN.md` 的对应句换成实测的通过数 / 目标数（校准日期 2026-12-14、校准点 = 分支尖端提交号，并写一句「退役批，净减 N 例：删 X、加 Y」——数字从提交序列里数）。

```bash
export PATH="/opt/homebrew/opt/libpq/bin:/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
cd /private/tmp/lt-occam2-wt
git add docs/specs/2026-12-14-occam-c-memory-graph-retire.md docs/specs/README.md docs/specs/2026-12-12-occam-program.md docs/testing.md docs/testing.zh-CN.md
git commit -m "docs(spec): 批 C 收口记档——§八 提交序列、执行中改判、评审轨迹与读数表；specs 索引与总账改状态；testing 两语全量标准校准到分支尖端"
```

到合并确认点停：不合并、不推送（R-C-10）。合并后的 `docs/milestones*.md` 两语补行、私有库与 `/tmp/lt-occam-c-*` 的清理、缓存目录的清理命令，沿前几批的收口手法。

---

## 与规格的出入（实现者与评审者须知）

1. **`/api/system/config` 的 `auth.secrets.neo4j_password` 密钥位端到端删除**（Task 4：后端 `api/system.rs`、前端 `system.js` / `i18n.js`，锁 `system_config_drops_neo4j_password_flag`）。spec 的涟漪清单没有列这一处；留着就是指向已删配置的恒 `false` 读数。
2. **spec §五 C2「`graph_hits` 的测试族一行未改」做不到**：`StoreBackend` 契约减两方法后，`crates/lingtai-memory/tests/hybrid.rs` 与 `crates/lingtai-graph/tests/graph_hits.rs` 的 `TouchFail`、`crates/lingtai-mcp/tests/direct.rs` 的 `TraceFail` 三处测试替身必须删掉两条转发（Task 6）。C2 的证据改成「替身转发之外一行未改、全绿」。
3. **spec 涟漪清单「`entities_graph.rs` 三例 TTL 隐身走的是记忆边端点」**实为一个用例的上下两半（`neighborhood_hides_edges_from_expired_memories`）——上半走 `/api/graph/entities` 保留，下半走 `/api/graph` 删（Task 2）。
4. **spec「hybrid 里已废图路的遗留用例删」无对象**：`crates/lingtai-memory/tests/hybrid.rs` L4911–4912 是两行空标题注释，没有这样的用例；那里只删替身转发。
5. **存量路径的覆盖改用直 SQL 夹具**（Task 6）：purge 与合规清除里的 `memory_edges` 删行、v11 自愈迁移原本由边 DAO 的用例覆盖，DAO 删后用 `seed_edge` / `edges_touching`（两后端异步夹具）与 sqlite 同步夹具补位，断言原样保留。另一种做法是删掉这些断言、`edges` 计数恒 0——本计划不取。
6. **`ensure_edge_hops` 留**（`relations_from_entities` 在用）→ spec 终扫模式 `ensure_edge_` 有豁免；报错文案里的 `edges_for` 字样改掉。
7. **C1「`/app/graph` 直接访问落到工作台的未知路径处理」**不准确：`/app/{*path}` 找不到壳页文件时答服务端 `not_found()`（不跳登录、不回工作台壳），锁的就是 404。
8. **评测记忆臂带 `--warmup-secs` 时在 stderr 打一行提示**（`warmup_memory_note`，Task 7）超出 spec §3.6 的字面——沿用同文件 `adopt_pipeline_note` 的「显式提示而非静默忽略」惯例；控制者不要这一条就划掉 Task 7 的两处对应内容，测试 `warmup_memory_note_format` 一并去掉。
9. **spec 涟漪清单没列、本计划一并改的涟漪**：`deploy/compose/docker-compose.yml` 两处注释、`static/app.css` 的 `.gph-tip`、`common.js` 的 `ICONS.graph`、`scripts/ui-verify/run.cjs` 一句提示文案、`docs/configuration*.md` L17 / L207 / L413、`docs/deployment*.md` L5 / L33 / L214、`README.md` L115 的页面清单、`docs/api*.md` 的敏感值类数（六类 → 五类）、`lingtai-graph` 的 `Cargo.toml`（`lingtai-types` / `tokio` / `async-trait` 降 dev-dep，删 `sqlx` / `neo4rs` 与 test-util dev-dep）、`cross_check` 的一个用例改名（`score_gate_is_cosine_domain_link_sim_floor_value` → `score_gate_is_cosine_domain_semantic_relevance_gate`）、文档里 spec 没点名的行（`architecture*.md` cross_check 与 link pass 的类比、`promote` 的位次、指向 deployment 的「图引擎轴」、`testing*.md` 的 dream 专测文件数、`frozen-contracts*.md` 图排序路铁则的末句）；以及代码注释里的悬空引用——`crates/lingtai-search/src/engine.rs` 两处与 `crates/lingtai-dream` 四处拿 link 级作类比的 rustdoc、`crates/lingtai-server/tests/serve.rs` 的 `llm_log_path_none_configured`（断言旧告警文案）、`crates/lingtai-store` 注释里的「单容器三库」口径（AGE 库退出矩阵后改两库）。
10. **锁文件与缺席断言是终扫的允许命中**（`tests/retired_memory_graph.rs`、`tests/static_ui.rs`、`scripts/ui-verify/suite-pages.cjs`、`tests/retired_ui.rs` 的模块文档）。
11. **顺带纠正的过时数字**：`crates/lingtai-server/src/config/tests.rs` 三处 rustdoc 里的生效键计数（67 / 80 / 81 → 73 / 73 / 74，数字以用例里的相等断言为准）；`crates/lingtai-store/src/backend/trait_def.rs` 首行「120 法」与现况不符（契约现有 131 个方法行）——本批不写新数字，去掉数字只留「方法族」的说法。
12. `dual_tests/events.rs` 不需要改（事件 kind 字面量 `dream.link` 在存量只读面）。

## 开工复核清单 / 欠账

**欠账（不并入本批）**

1. **`environments/pg17-all/Dockerfile` 去 AGE——本批不动，记欠账**（控制者变更的约束）。原因：验证这次改动要对新定义跑一次 `docker build`，而构建要读 `environments/pg17-all/build/` 下的 deb 产物，用户的全局权限规则 `Read(./build)` 拒绝读任何 build 目录（控制者实测 `ls` / `stat` 都被拒）；计划撰写者与后续实现者同样不能读，也不得借 docker 构建上下文绕过。按 spec R-C-8 的兜底处理。口径统一写成「镜像定义仍带 AGE 扩展、测试矩阵不再使用 AGE 库；去 AGE 的镜像定义待一次构建验证」（Task 8 的 `CLAUDE.md` L37、Task 10 的 deployment §3.4）。同目录 `environments/pg17-all/docker-compose.yml` 一并不动——它的 L14 注释「AGE 由会话 LOAD（lingtai after_connect 处理）」在本批之后过时（不再有代码 LOAD AGE），随这条欠账一起处理。
2. **`memory_edges` 整表 DROP**：连同 purge / 合规清除的删行与直 SQL 夹具，在下一个 schema 版本里一并移除（spec §七）。
3. **已建的 AGE 图与 AGE 扩展留在实例上**：在跑的 `lingtai-pg17-all` 仍是带 AGE 的镜像、`lingtai_age` 库不删；Neo4j @17687 容器在仓库里没有定义（测试矩阵已无引用），停不停由用户定。
4. **种类目录的 `retired` 标记**：webhook 订阅的种类选择器仍列 `dream.link`（与批 A / B 同一条欠账）。
5. **配置键的「已移除键迁移提示」**：跨批欠账（批 B 终审已记）；本批照旧拒绝并指名。
6. **项目记忆里的 `lingtai_age`**：用户侧记忆 `lingtai-pg-test-env` 的实例级引导步骤提到给 `lingtai_age` 建 age 扩展与图——仓库外，由控制者提醒用户更新。
7. **`docs/images/dream-passes*.svg` 第二行留白**：删 link 节点后 profile 直连 entity，空出的槽位不重排（重排牵动下方说明条的居中）；择机美化。
8. **`docs/architecture.md` L329 一带的目录树注释**仍写「镜像定义带 AGE」（事实），随第 1 条欠账收口时复核。

**开工前逐条复核（标「推断」的断言——照错误断言实现 = 整轮返工）**

- 配置键有效数（已用独立工具核过，不是推断）：`reference_config_effective_keys` 现有 76 项，删 3 项后 73；`config.example.toml` 的生效键同减为 73（三个缺省空数组键 `ingest.agents` / `governance.require_approval` / `server.trusted_proxies` 不进这份清单）；server 模板再多个 `storage.postgres.dsn` → 74。核对手法：homebrew `python3 -I` 配 `tomllib` 数两份样例的叶子键各 79，减去那 3 个数组键。以用例里的相等断言为准，对不上就改注释不改断言。
- Task 7 的 warmup 块用 `if let SowMode::Pipeline = sow`（单元变体模式不移动值，`sow` 之后照常可用；`SowMode` 派生 `Copy`、现行代码已有按值的 `sow == SowMode::Pipeline`）——已核，编译器若另有意见就改回 `match sow`。
- 「推断」浏览器级脚本新检查的行为（Task 3：实体页图区两节点一关系、记忆详情页转义检查）没有真浏览器跑过——由 Task 11 Step 3 的 `ui-verify.sh` 兜底；选择器 `#page-body .lt-card-head span` 取首个匹配的假设也在那里验。
- 「推断」Task 6 直 SQL 夹具的 PG 臂（`now()`、`query_scalar` 写法）没有真库执行过——实现者不设 `LINGTAI_TEST_*` 时 PG 臂 skip-warn，PG 臂由 Task 11 的全量门真跑。
- 「推断」本机工具可用性：`xmllint`、`perl`、`docker compose` 在缺省 PATH 上；不在就按「工具缺失」处理，不换写法硬绕。
- 行号全部是分支尖端 `9ec76455` 的行号；前面的任务改过同一文件时后面的行号会漂——按片段定位，行号只作路标。
- 路由数 79 / 99 与 `api/mod.rs` 的 67 / 82 由 80 / 100、68 / 83 各减一得出（`GET /api/graph` 一条路由一个 handler），Task 2 用 `.route(` 计数核对一半，整仓数以 Task 11 的文档数与代码对读为准。

## 规格覆盖对照表

| spec §二 目标 | 落到哪个任务 | 备注 |
|---|---|---|
| 1 删 `link` pass、`[dream.link]` 段 | Task 1（pass、`PASS_ORDER`、调度器分派臂、启动告警）+ Task 4（`LinkCfg`、样例配置、键清单） | 常量 `EVENT_DREAM_LINK` 留（目标 9） |
| 2 删写入链 | Task 6（`StoreBackend::replace_edges`、`EntitiesRef`、两后端实现与桥接、写入校验、`EdgeSyncHook`）+ Task 5（`GraphService::replace_edges`、`set_edge_mirror`）+ Task 1（唯一调用方） | 无独立行为锁，编译器即门 |
| 3 删读取链与图谱后端 | Task 2（REST 路由与处理器）+ Task 5（`GraphBackend` 三实现、`GraphBackendKind`、门面两方法、`neo4rs`）+ Task 6（`edges_for`、`Edge` 行类型） | 退役锁 `tests/retired_memory_graph.rs` |
| 4 删配置与装配 | Task 4（五处结构体或字段、`open_lingtai` 收一、sqlite + age 拒绝校验、`/api/system/config` 密钥位、两份样例） | 升级锐边写进 deployment / configuration / frozen-contracts |
| 5 删 `/app/graph` 页与入口 | Task 3 | cytoscape 保留 |
| 6 评测预热 | Task 7 | `--warmup-secs` 留给管线臂 |
| 7 测试环境与容器定义 | Task 8（`test-all.sh`、`CLAUDE.md` 矩阵、集群编排、LDAP 说明）；Dockerfile 记欠账 | 欠账第 1 条 |
| 8 `memory_edges` 停写不删 | Task 6（迁移、purge、合规清除、`PurgeCounts.edges`、`schema_status` 断言保留 + 直 SQL 夹具） | 无 DROP、无数据迁移 |
| 9 存量只读面保留 | Task 1（常量 rustdoc 标已退役；`kind_catalog.rs`、`api/audit.rs` 不动；`stats_dream_section_stays_six_keys_with_link_events` 原样跑绿） | |
| 10 文档口径滚动 | Task 9（architecture、README、CLAUDE.md、配方、图）+ Task 10（api、configuration、deployment、testing、frozen-contracts）+ Task 11（spec §八、校准句） | milestones 行合并后由控制者加 |

spec §四 涟漪清单逐行都有落点（上表 + 各任务的 Files）；清单外的涟漪见「与规格的出入」第 9 条。spec §五 验证逐条在 Task 11 Step 2–6。
