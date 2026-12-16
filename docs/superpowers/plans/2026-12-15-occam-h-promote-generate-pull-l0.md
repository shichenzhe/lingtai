# 奥卡姆批 H 实施计划：promote 降可选、generate 收缩、pull 与 L0 退役、类型写入意图

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 四子项一次收口——`dream.promote` 缺省翻 false（能力保留）、generate 只留 agents-md / claude-md、`lingtai pull` 与 L0 会话摘要面退役即删、MCP `memory_add` 的 `type` 改可选缺省 episodic；文档两语与 frozen-contracts 随动。

**Architecture:** 删除为主的批次：H1 是单点缺省翻转 + 夹具显式化；H3 服务端/store 面与 CLI 面分两任务（契约三方法、两后端实现、测试替身、三个测试文件、generate 的 L0 段）；H4 是参数可选化。每个任务的验证面独立可跑。

**Tech Stack:** Rust workspace（dream / server / store / cli / mcp 五 crate）、双语 YAML locales、markdown 双语文档。

**Spec:** `docs/specs/2026-12-15-occam-h-promote-generate-pull-l0.md`（裁定 R-H-1…5 以 spec 为准；行号对批 D′ 尖端 `4d805d3c`）。

## Global Constraints

- 工作树 `/private/tmp/lt-occam2-wt`（分支 `occam-h-promote-generate-pull-l0`）；`CARGO_TARGET_DIR=/private/tmp/lt-occam2-target`，跑 cargo 前先 `export CARGO_INCREMENTAL=0`。
- 环境前缀（每条 shell 命令）：`export PATH="/opt/homebrew/opt/libpq/bin:/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"`。
- 实现者不提交——报告写结论，提交由控制者审后做；git 一律 `git -C /private/tmp/lt-occam2-wt`。
- 代码注释中文、rustdoc ≤ 3 行、不写里程碑编号与流程词汇；测试命令统一 `cargo test -p <crate> --bin lingtai|<target>`（lingtai-cli 是纯 bin crate，无 `--lib`）。
- **不动面**：promote.rs 本体、`dream.promote` 六键、`lt:promote:`/`lt:generalize:` 指针解析、`/api/dream/runs` 回放、kind 目录与 audit 白名单、`list_all_active` 面、import 侧 `--format` 五值、`MemoryType` 枚举与全部读面/UI、`stats.js`。
- 夹具显式化铁则：凡行为依赖 `dream.promote` 缺省值的测试，显式写 `promote: true`（或 false），不依赖全局缺省。
- locales 键集守卫（i18n.rs 精确键数断言）随键增删同步改数。

---

### Task 1: H1——`dream.promote` 缺省翻 false（代码与测试）

**Files:**
- Modify: `crates/lingtai-server/src/config.rs:1026-1027`（缺省 + 注释）
- Modify: `crates/lingtai-dream/tests/promote.rs`（夹具显式 promote=true）
- Modify: `crates/lingtai-server/src/dream_sched.rs` 测试区（:637/:649 两测的夹具）
- Modify: `crates/lingtai-server/src/config.rs` 测试区（`:917` promote=false 零漂移测保留；**新增**缺省断言测）

**Interfaces:** 无跨任务接口；后续任务的测试不得依赖 promote 缺省开。

- [ ] **Step 1: 写失败的新缺省断言测**

在 `config.rs` 测试区（`:917` 所在模块）加一例（逐字）：

```rust
#[test]
fn dream_promote_defaults_off() {
    let d = DreamCfg::default();
    assert!(!d.promote, "promote 缺省关（显式开才跑）——缺省翻转眼见 2026-12-15");
    // 其余五键缺省不动
    assert_eq!(d.promote_scan, 500);
    assert!((d.promote_confidence_floor - 0.7).abs() < f32::EPSILON);
    assert!((d.generalize_confidence_floor - 0.8).abs() < f32::EPSILON);
    assert!(d.generalize_require_approval);
    assert!((d.promote_dedup_sim - 0.6).abs() < f32::EPSILON);
}
```

（若 DreamCfg 字段类型与字面量类型不齐〔f32/f64〕，以编译器为准微调断言写法，语义不变。）

- [ ] **Step 2: 跑它确认红**

```bash
export PATH="/opt/homebrew/opt/libpq/bin:/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
export CARGO_INCREMENTAL=0 CARGO_TARGET_DIR=/private/tmp/lt-occam2-target
cd /private/tmp/lt-occam2-wt && cargo test -p lingtai-server dream_promote_defaults_off
```

预期：FAIL（缺省仍是 true）。

- [ ] **Step 3: 翻缺省**

`config.rs:1026-1027`：

```rust
            // 晋升级缺省关（个人/缺省团队部署零收益纯成本，显式开）+ 500/0.7/0.8/0.6
            promote: false,
```

- [ ] **Step 4: 夹具显式化**

`crates/lingtai-dream/tests/promote.rs` 与 `dream_sched.rs` 两测里所有构造 `DreamCfg`（直接字面量或 `..Default::default()`）并期望 promote 跑起来的夹具，加 `promote: true`；`:917` 的 promote=false 零漂移测已显式 false、不动。

- [ ] **Step 5: 验证**

```bash
cargo test -p lingtai-dream --test promote 2>&1 | tail -3
cargo test -p lingtai-server dream_promote 2>&1 | tail -3
cargo test -p lingtai-server dream_sched 2>&1 | tail -3
```

预期：promote 16 测全绿（显式 true 下语义零漂移）、缺省断言绿、调度两测绿。

---

### Task 2: H3 服务端与 store 面——L0 退役即删

**Files（删除整文件 × 3）:**
- Delete: `crates/lingtai-server/src/session_summary.rs`（446 行）
- Delete: `crates/lingtai-server/tests/session_summary.rs`（8 测）、`tests/llm_propagation.rs`、`tests/hot_reload.rs`（取证面唯系 /api/l0，spec §3.3）

**Files（编辑）:**
- Modify: `crates/lingtai-server/src/api/mod.rs:195`（删 `/api/l0` 路由行）
- Modify: `crates/lingtai-server/src/lib.rs:76/118`、`src/run.rs:344/682`（删 gen 装配与热刷新面）
- Modify: `crates/lingtai-server/src/llm_settings.rs:225/248/300/381`（删 gen_chat 重建分支；模块自身的 7 个单测若引用 gen_chat 随动改，命题不涉 gen 的不动）
- Modify: `crates/lingtai-server/src/config.rs`（删 `GenCfg` 结构、`[gen]` 段解析与文档注释 `:331-333`、Settings 里的 gen 字段；**新增**未知键拒绝测：带 `[gen] l0 = true` 的 TOML → 启动/加载失败且报文点名键——沿批 F 删键测试先例，落在 config.rs 测试区）
- Modify: `crates/lingtai-store/src/backend/trait_def.rs:526/:566/:570`（删 `recent_session_transcripts` / `get_gen_cache` / `set_gen_cache` 三契约方法及其 rustdoc）
- Modify: `crates/lingtai-store/src/sqlite/migrations.rs:145-152/:837-843`（删 gen_cache DDL 与自愈块——**不加新迁移、存量表留存**；若 DDL 所在迁移序号是历史账 v7、删除会破坏两后端 schema 版本对账，则改为「迁移账原样保留、仅删自愈块」——以两后端迁移测试全绿为准）
- Modify: `crates/lingtai-store/src/pg/migrations.rs:100`（同上对应）
- Modify: `crates/lingtai-graph/tests/graph_hits.rs:1189-1229`、`crates/lingtai-memory/tests/hybrid.rs:5376-5408`（删测试替身的三方法转发）

**Interfaces:** 删除后 `MemoryBackend` 契约方法数减少；lingtai-store 契约新增/删除方法一律两形态编译期强制覆盖——删方法后全仓编译即验证。

- [ ] **Step 1: 删三个测试文件与 session_summary.rs、路由行、装配四处**（编辑清单见上；`grep -rn "session_summary\|GenState\|GenCfg\|/api/l0" crates/` 清零为准——`docs/` 归 Task 5）
- [ ] **Step 2: 契约三方法删 + 两后端实现删 + 替身删**，然后 `cargo build --workspace 2>&1 | tail -3` 预期零错（编译器把漏删的转发与调用全数报出）
- [ ] **Step 3: config 加 `[gen]` 拒绝测**（逐字骨架，报文格式沿仓库「未知配置键」现例）：

```rust
#[test]
fn gen_section_removed_startup_fails_naming_key() {
    let toml = "[gen]\nl0 = true\n";
    // 解析入口与批 F 删键测同款；断言 err 包含 "gen" 与 "l0"
}
```

（具体断言形态对齐 `:917` 邻近的既有删键测试写法。）

- [ ] **Step 4: 验证**

```bash
cargo test -p lingtai-store 2>&1 | tail -3
cargo test -p lingtai-memory --test hybrid 2>&1 | tail -3
cargo test -p lingtai-graph --test graph_hits 2>&1 | tail -3
cargo test -p lingtai-server 2>&1 | tail -3   # 删除三文件后套件数随动，红零为准
```

预期：四 crate 全绿（PG 系测试在 test-all 阶段真库跑，这里 sqlite 面 + 编译面）。

---

### Task 3: H3 CLI 面——`pull` 删、generate 收缩、L0 段删

**Files（删除整文件）:**
- Delete: `crates/lingtai-cli/src/cli/commands/pull.rs`（852 行、16 测全在其中）

**Files（编辑）:**
- Modify: `crates/lingtai-cli/src/cli/args.rs`——删 `Pull` 变体（:69）与 `PullArgs`（:496-503）；`GenerateTarget` 删 `CursorRules`（:731-732）/ `FinetuneData`（:735-736）两值；`GenerateArgs` 删 finetune 三键（:407-415）；**`--project` / `--machine` / `--agent` 保留**（spec §3.2：保留臂的 project_shared / handoff_digests 消费）
- Modify: `crates/lingtai-cli/src/main.rs:113`（删 Pull 分发臂）
- Modify: `crates/lingtai-cli/src/config/settings.rs`——删 `shared_cache_dir` 五处（字段 :75、缺省 :85、set 分派 :205、show :220、消费 :229-232）；`:207` 未知键报文五键并列改四键（逐字）：

```rust
                "未知配置项: {}.{}, 可选: server_url, gateway_bind, default_user, auth_token",
```

- Modify: `crates/lingtai-cli/src/cli/commands/generate.rs`——删 CursorRules 臂（:302-319）、FinetuneData 臂（:320-358）、`gen_finetune_data:393`、`finetune_chat_cfg:367`、`DEFAULT_CURSOR_RULES_DIR:99`、`write_cursor_rules:1039`、`render_cursor_rule:1082` 及 finetune 常量；删 L0 段（`fetch_l0:584`、头部段渲染 :233-239、注释 :10、`gen.l0_unavailable` 消费）；合并臂其余（semantic/procedural 段、项目共享段、交接单摘要段、marker 合并）不动
- Modify: `crates/lingtai-cli/locales/cli.yml`——删 7 键：`pull.done`（:81）、`gen.l0_unavailable`（:217）、`gen.cursor_done`（:229）、`gen.finetune_done`（:232）、`gen.finetune_limit_note`（:235）、`gen.ft_mem_fail`（:238）、`gen.ft_parse_fail`（:241）；**保留** `gen.truncation` / `truncation_joiner` / `project_unavailable` / `handoff_unavailable` / `generated`（保留臂消费）
- Modify: `crates/lingtai-cli/src/cli/i18n.rs` 键数守卫（现 87 → 删 7 键后的实际数，实现时以脚本点数为准）
- Modify: `crates/lingtai-cli/src/cli/commands/mod.rs:13`（删 `pub mod pull;` 声明）

**Interfaces:** `lingtai pull` 不再是合法子命令；`generate --target cursor-rules|finetune-data` clap 拒绝。

- [ ] **Step 1: args 解析测试改判（先红）**——`args.rs` 测试区：批 D 先例（:1201-1202 skill-md 拒绝测）同款加四例断言 clap 拒绝：`pull` 子命令、`--target cursor-rules`、`--target finetune-data`、`--epochs`（finetune 键）；既有 Pull/generate 解析正测删除。跑 `cargo test -p lingtai-cli --bin lingtai args` 预期新例红（值还在）。
- [ ] **Step 2: settings 加 `shared_cache_dir` 拒绝测**（先红）——set 分派删掉后该键落入未知键 bail；断言报文含 `shared_cache_dir` 与四键清单。
- [ ] **Step 3: 删除与编辑**（清单见 Files；`grep -rn "Pull\b\|pull::\|CursorRules\|FinetuneData\|finetune\|fetch_l0\|l0_unavailable" crates/lingtai-cli/` 清零为准——`gen_finetune` 之外的 `finetune` 命中若属 import 侧格式名〔`--format finetune-data`？〕则保留：**import 的 `--format` 五值不动**，只删 generate 侧）
- [ ] **Step 4: generate 测试删改**——删 cursor 5 测、finetune 2 测、L0 3 测；`agents_md*` 18 测与 `claude_md*` 3 测里断言 L0 头部段的行随动删（两文件头部段没了）；handoff/shared 8 测不动
- [ ] **Step 5: 验证**

```bash
cargo test -p lingtai-cli --bin lingtai generate 2>&1 | tail -3
cargo test -p lingtai-cli --bin lingtai args 2>&1 | tail -3
cargo test -p lingtai-cli --bin lingtai i18n 2>&1 | tail -3
cargo test -p lingtai-cli 2>&1 | tail -3
cargo clippy --workspace --all-targets -- -D warnings 2>&1 | tail -3
cargo fmt --all -- --check && echo FMT_OK
```

预期：generate 剩余测试全绿、四例拒绝测绿、键集守卫过（新键数）、clippy 零告警、fmt 干净。

---

### Task 4: H4——MCP `memory_add` type 可选化

**Files:**
- Modify: `crates/lingtai-mcp/src/lib.rs:733-737`（serde default）与 `:943`（工具描述）
- Test: `crates/lingtai-mcp/src/direct.rs` 测试区或 `crates/lingtai-mcp/tests/direct.rs`（加省略 type 一例）

**Interfaces:** wire 面参数 `type` 从必填变可选（缺省 `episodic`）——additive，schemars schema 随动。

- [ ] **Step 1: 写失败测试**——direct 集成测试加一例（逐字骨架）：

```rust
#[tokio::test]
async fn memory_add_omitted_type_lands_episodic() {
    // 现有夹具同款起库；params 不带 type 字段调用 add；
    // 断言：成功且落库行 type = "episodic"
}
```

- [ ] **Step 2: 跑红**：`cargo test -p lingtai-mcp omitted_type` 预期反序列化失败（缺字段）。
- [ ] **Step 3: 实现**——`MemoryAddParams`：

```rust
    /// 记忆类型（wire 参数名 `type`，与 memory_search 一致）。省略 = episodic；
    /// 升格 semantic 归服务端 dream 管线，不必自行标注。
    #[serde(rename = "type", default = "default_memory_type")]
    r#type: String,
```

（同文件加 `fn default_memory_type() -> String { "episodic".into() }`；schemars 会把 default 带进 schema。）工具描述 `:943` 里 `type is one of episodic|semantic|procedural|feedback|user; ` 这半句替换为（逐字）：

```text
type is optional (omit = episodic; semantic promotion is the server dream pipeline's job — do not self-assign; user for durable profile facts, procedural for workflows);
```

描述其余部分（`>=10 chars`、`confidence` 句、`occurred_at` 句）逐字不动。
- [ ] **Step 4: 验证**：`cargo test -p lingtai-mcp 2>&1 | tail -3` 全绿（新增例绿 + 既有 memory_add 用例全带 type 不受影响）。

---

### Task 5: 文档两语 + 接入物 + frozen-contracts

**Files（两语成对动，语义规格按 spec §3.5；每处编辑遵守「改后 grep 旧句零残留」）:**

- `docs/architecture.md` / `.zh-CN.md`：L2 pass 清单与九 pass 描述里 promote 的「缺省开」口径改「缺省关、显式开」；L0 / `session_summary` / `gen_cache` / `/api/l0` 的全部段落、组件表行（`gen_cache` 表行改为「停用不删」一句或删行——与 §3.3 口径一致）、`[gen]` 提及面删除；`pull` / shared-cache 的提及面删除。
- `docs/api.md` / `.zh-CN.md`：REST 表删 `/api/l0` 条目与指标族 `pass="l0"` 行；CLI 表删 `pull` 行、`generate` 行改两 target；install 展开段与 memory_add 工具描述的 type 口径（§Task 4 的新句）；`lt:promote:` 指针族描述不动（解析面保留）。
- `docs/configuration.md` / `.zh-CN.md`：删 `[gen]` 段三键行（§12.9-2 节整节收掉）；`dream.promote` 缺省值 true → false；删 `client.shared_cache_dir` 行；键总数表随动。
- `docs/integrations.md` / `.zh-CN.md`：§5 离线共享缓存节删除（目录不留空——后续小节号重排）；§7/§8 里 generate 四 target 与 pull 的闭环提法改两 target；CLAUDE-memory.md 的离线 fallback 段对应描述随动。
- `README.md` / `.zh-CN.md`：特性速览与 Quickstart 里 pull / 离线副本 / L0 提法随动（先 grep 再改，无则记零改动）。
- `integrations/claude-code/CLAUDE-memory.md:10`：删离线 fallback 整条（install 嵌入的是文件内容、随文件走；install_tests 里 memspec 内容断言若有引用该段的行随动改判）。
- Delete: `docs/recipes/finetune-bge-m3.md`（整文件）。
- `config.example.toml` / `config.server.example.toml`：删 `[gen]` 段（:307-31x / :169-172）；`dream.promote` 行注释改「缺省关、显式开」。
- `docs/frozen-contracts.md`：例外档案加批 H 一条（四点：generate 两 target clap 拒绝、`pull` 子命令移除、`/api/l0` 路由与 `[gen]` 段键删除、`client.shared_cache_dir` 键删除——沿批 C/D/F 条目格式）。
- `docs/deployment.md` / `.zh-CN.md`：升级须知新条（R-H-5 四点合一 + CLAUDE-memory.md 规范段变了要重跑 `lingtai install claude-code`）。
- `docs/testing.md` / `.zh-CN.md`：评测臂「须显式关 promote」句改「缺省已关」；pull 系列 e2e 记档行删。

- [ ] **Step 1: 逐文件编辑**（每文件改完即 grep 验证旧句清零：`/api/l0`、`shared_cache_dir`、`gen.l0`、`lingtai pull`、`cursor-rules`（generate 语境）、`finetune-data`、离线 fallback 句）
- [ ] **Step 2: 全量残留扫描**：

```bash
cd /private/tmp/lt-occam2-wt
/usr/bin/grep -rn "api/l0\|shared_cache_dir\|finetune\|lingtai pull" docs/ README.md README.zh-CN.md config.example.toml config.server.example.toml integrations/ | /usr/bin/grep -v "docs/specs/\|docs/archive/\|docs/superpowers/\|memory import\|import 侧\|反向" | head -20
```

预期：除「import 反向面保留」与历史 spec/升级须知档案里的记载外零命中。

---

### Task 6: 门禁与收口（控制者执行）

- [ ] **Step 1: H-G1 确定性门汇总**——四例各自的测试已在 Task 1–4 落地（缺省断言、`[gen]` / `shared_cache_dir` 拒绝、四例 clap 拒绝、memory_add 省略 type）；控制者复跑并记读数。
- [ ] **Step 2: 变异抽样**——把 `dream.promote` 缺省临时改回 `true`，`dream_promote_defaults_off` 必红；改回。
- [ ] **Step 3: 全量门** `run-full-gate.sh final`（复用 `/tmp/lt-occam-dp-ctrl/run-full-gate.sh` 形态，控制目录 `/tmp/lt-occam-h-ctrl/`）；预期红零，目标数随删除的三个测试文件（session_summary / llm_propagation / hot_reload）与 pull 套件减少、用例总数按删改对账。
- [ ] **Step 4: 验收** `run-accept.sh final`，预期 ALL PASS。
- [ ] **Step 5: 浏览器级判定**：`static/` 本批零改动（stats.js 不动）——记录判定依据。
- [ ] **Step 6: 收口记档**：spec §八 + 状态行、testing 标准句校准、specs README 与总账 H 行、队列与账本收官、记忆更新；停在合并确认点（合并顺序 B → C → D → E → F → G → D′ → H）。

---

## 附记：与 spec 的对照

- §3.1 ⇔ Task 1；§3.3 服务端/store 面 ⇔ Task 2、CLI 面 ⇔ Task 3；§3.4 ⇔ Task 4；§3.5 ⇔ Task 5；§五验证 ⇔ 各任务 Step 验证 + Task 6；§六裁定 R-H-1…5 ⇔ 对应任务的 Files 与步骤。
- 不动面铁则（Global Constraints）承 spec §二非目标：promote 代码/事件/指针、list_all_active、import --format、MemoryType、stats.js。
