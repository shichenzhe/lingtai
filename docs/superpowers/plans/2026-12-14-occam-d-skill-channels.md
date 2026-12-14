# 批 D：Skill 通道取一 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 把 active procedural 记忆到 Agent 的通道收成「hook 目录 + `memory_get` 读全文」一条：删 `lingtai generate --target skill-md`、删 MCP 工具 `skill_list` / `skill_read`、MCP Skills 扩展改显式开启。

**Architecture:** 纯退役加一处缺省翻转，不动存储与检索。`crates/lingtai-mcp` 少两件 `#[tool]`，渲染单点 `skill_render.rs` 全留（供给面与 hook 都在用）；`crates/lingtai-cli` 少一个 `generate` 目标；`[mcp] skills_supply` 缺省 `true` → `false`；接入物只改会话启动 hook 的 Skill 块。`lingtai local` 降可选不在本计划（规格书 §六裁定 1）。

**Tech Stack:** Rust 2024（rmcp 3.12、clap）、bash hook、Markdown 文档两语。

**Spec:** `docs/specs/2026-12-14-occam-d-skill-channels.md`

## Global Constraints

- MCP 工具恰十件，按名排序为：`handoff_accept`、`handoff_get`、`handoff_list`、`memory_add`、`memory_deprecate`、`memory_edit`、`memory_get`、`memory_search`、`reminder_ack`、`source_view`。
- `[mcp] skills_supply` 缺省 `false`（`McpCfg::default`、`MemServer::new`、`lingtai local` 两面的写死值、两份样例配置四处一致）。显式 `true` 时的行为与现在完全相同。
- `render_skill_catalog` 的行格式为 `<id>：<description>`（全角冒号、其后不留空格；`description` 仍取 `skill_description`）。
- 会话启动 hook 的 Skill 块逐字如下（`session-start.sh`）：

```bash
# skill 目录注入（会话启动推送——启动时看不到就不会被选用）：active
# procedural 记忆单列一类、库内直读（改即生效）；截 30 行控注入体积。
skill_catalog="$(lingtai skills --scope "personal:${LINGTAI_USER:-default}" --max-lines 30 2>/dev/null || true)"
if [ -n "$skill_catalog" ]; then
  echo ""
  echo "【LingTai Skill 目录】以下为可复用技能（active procedural 记忆，执行任务前可对照选用）："
  echo "$skill_catalog"
  echo "读全文调用 MCP 工具 memory_get（id 即每行冒号前的标识）；这里最多列最近修改的 30 条，找更多用 memory_search（type=procedural）。"
fi
```

- 到期目录行格式为 `<id>：<body 首行>（due <trigger_at>）`（同样去掉 `lingtai-` 前缀，规格书裁定 8）；hook 到期提醒块的提示句逐字为：
  `echo "读详情调用 MCP 工具 memory_get（id 即每行冒号前的标识）；处理完成后调用 reminder_ack 摘除提醒。"`
- `crates/lingtai-cli/locales/cli.yml` 删键 `gen.skill_done`，键数守卫 83 → 82。
- MCP Skills 扩展的代码行为不动：四个方法、`supply_skills` / `supply_scope`、`subscription.rs`、`render_skill_md` 一族、`MemoryBackend::list_skills` 与 `list_events_since` 全留。
- `lingtai local` 除 `skills_supply` 的两处写死值外不动；`lingtai install` 不动。
- 注释：rustdoc 不超过三行；新写或重写的注释里不出现里程碑编号与过程词（M95、T4、批 D、spec §x 之类）；不再出现「与 gen 落盘同源」「skill_read 同口径」「skill_list 工具」这类指向已删通道的现行表述——历史记档（`docs/milestones*.md`、`docs/archive/`、`docs/specs/`、`docs/superpowers/plans/`）不改。
- 用户可见文案两语同步；提交信息与文档用中文，标识符保持原文；提交不带署名尾注。
- 工作树 `/private/tmp/lt-occam2-wt`，分支 `occam-d-skill-local`，`CARGO_TARGET_DIR=/private/tmp/lt-occam2-target`；每条命令先 `export PATH="/opt/homebrew/opt/libpq/bin:/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"`。

---

### Task 0: 基线（控制者执行）

**Files:** 无代码改动；产出合并提交、规格书与计划的提交、账本、改前二进制。

- [ ] 在合并后的树上全量门 ALL PASS（私有库、LDAP 容器由包装脚本起停），按实测改写 `docs/testing.md` 与 `docs/testing.zh-CN.md` 的全量标准校准句（合并点的读数与来由），提交合并。
- [ ] 提交规格书与本计划。
- [ ] 从合并提交树构建 debug 二进制，拷到 `/tmp/lt-occam-d-ctrl/bin/lingtai-pre`（行为门的改前臂与阳性对照用）。
- [ ] 建账本 `.superpowers/sdd/2026-12-14-occam-d-skill-channels/progress.md`（主工作区，不入库），写入开工前的计划自检表。

### Task 1: 退役 MCP 工具 `skill_list` 与 `skill_read`

**Files:**
- Modify: `crates/lingtai-mcp/src/lib.rs`（两个 `#[tool]`、入参与响应结构、模块头注释、`MemServer` 的 rustdoc、`all_tools` 一带注释）
- Modify: `crates/lingtai-mcp/src/lib_tests.rs`
- Modify: `crates/lingtai-mcp/tests/direct.rs`、`crates/lingtai-mcp/tests/rest.rs`、`crates/lingtai-mcp/tests/smoke_stdio.rs`
- Modify: `crates/lingtai-cli/src/cli/commands/local.rs`（一例）
- Modify: `crates/lingtai-server/tests/mcp_stateless.rs`（借 `skill_list` 当对照工具的断言）

**Interfaces:**
- Consumes: 无。
- Produces: `MemServer::all_tools()` 恰十件（名单同 Global Constraints）；`MemoryBackend::list_skills` 不变（`lingtai skills` 与供给面继续用）。

- [ ] **Step 1: 先改清单锁，确认红**

三处清单锁（`tests/smoke_stdio.rs` 的 `tools_list_and_roundtrip_over_duplex`、`tests/rest.rs` 与 `tests/direct.rs` 的 `tools_list…` 用例，各有一句 `assert_eq!(tools.tools.len(), 12, "十二件套总数锁死：{names:?}")` 与紧随的名单）：`12` → `10`、注释与断言文案里的「十二件套」→「十件套」、名单去掉 `"skill_list"` 与 `"skill_read"` 两行。

Run: `cargo test -p lingtai-mcp --test smoke_stdio tools_list_and_roundtrip_over_duplex`
Expected: FAIL（实际 12，期望 10）。

- [ ] **Step 2: 删两个工具与结构**

`crates/lingtai-mcp/src/lib.rs`：

- 删 `async fn skill_list` 与 `async fn skill_read` 两个 `#[tool]` 方法（含各自的 rustdoc 与 `description`）。
- 删结构 `SkillListParams`、`SkillReadParams`、`SkillBrief`、`SkillListResponse`、`SkillReadResponse`（「工具入参 schema」一节里的五个）。
- 模块头注释里「技能两件 `skill_list`/`skill_read`」一句删掉；`MemServer` 的 rustdoc「把 [`MemoryBackend`] 暴露为十二个固定工具（…含 skill 投影两件 skill_list/skill_read——授权扩展面；…）」改成十个，去掉 skill 投影那一段。
- 供给面里提到工具的注释改到现状（只改说法，不改代码）：`supply_skills` 的 rustdoc「（与 gen 落盘/skill_read 逐字节同源）」「TTL 二次门（skill_row_expired，与 skill_read 同口径——…）」；`supply_scope` 的 rustdoc「可见性钳制…非超管 → resolve_scope 单点…（无过滤全库——skill_list 工具自由路径同款语义…）」——改写成不提工具的说法（钳制规则本身一字不变：非超管缺省回填本人库，超管 / 无身份不过滤）；该函数 rustdoc 末尾「skill_list 工具内既有同款块**不拢入**…」整段删掉。`resources/read` 与 `list_skills` 等注释里「与 gen 落盘/skill_read 逐字节同源」「与 skill_list 工具 name+description 同源」同样改掉（渲染单点仍是 [`render_skill_md`]）。供给面那一段顶上的栏注释「与 gen 落盘 / skill_read 工具构成**第三消费通道**」改成「原生 skills 通道（缺省关，`[mcp] skills_supply` 开）」。

- [ ] **Step 3: 清测试**

- `src/lib_tests.rs`：删 `list_params`、`read_params` 两个辅助函数与 `skill_list_identity_clamps_scope`、`skill_read_identity_row_gate`、`skill_read_expired_row_is_null` 三个用例；`assert_clamped` 若因此无人用则一并删；清理不再使用的 `use`。
- `tests/direct.rs`：删 `skill_list_and_read_wire_projection`、`skill_list_limit_clamp`；`tools_coverage_direct` 里去掉 `skill_row` 的播种、`skill_name`、名单里的两个名字、调用矩阵里的两行（`("skill_list", json!({}))` 与 `("skill_read", …)`）；`list_skills_limit_and_scope_filter` 是后端契约用例，保留。
- `tests/rest.rs`：`tools_coverage_rest` 同款处理（名单两行、调用矩阵两行、mock 路由里 `skill_list` 与 `skill_read` 的两段）；`skill_dto_json` 若仍被 `rest_backend_list_skills_forwards_*` 用则留；`rest_backend_skill_render_matches_direct_face` 保留。
- `tests/smoke_stdio.rs`：清单锁改十件；既有的退役锁（`tools_list_and_roundtrip_over_duplex` 里 `memory_feedback` / `session_capture` 两名须报未知工具的循环）加上 `skill_list` / `skill_read` 两名；`skills_list_and_read_resource_over_stdio_gateway` 是扩展面的用例，保留；注释里点名 `skill_list` / `skill_read` 的地方改掉。
- `crates/lingtai-cli/src/cli/commands/local.rs`：`upstream_mcp_skill_list_reads_direct_face` 借 `skill_list` 验证「8421 面读的是上游直连面」——改成借 `memory_search`（先经 REST 播一条记忆，再从 8421 面调 `memory_search` 断言命中），用例名随之改。
- `crates/lingtai-server/tests/mcp_stateless.rs`：凡借 `tools/call skill_list` 作对照的断言改用 `memory_search` 或删掉该对照（扩展面自身的断言不动）。

- [ ] **Step 4: 跑测试**

Run: `cargo test -p lingtai-mcp && cargo test -p lingtai-server --test mcp_stateless --test serve --test acl_matrix && cargo test -p lingtai-cli --bin lingtai local`
Expected: 全绿。

Run: `cargo clippy --workspace --all-targets -- -D warnings && cargo fmt --all -- --check`
Expected: 无输出（通过）。

- [ ] **Step 5: Commit**

```bash
git add crates/lingtai-mcp crates/lingtai-cli/src/cli/commands/local.rs crates/lingtai-server/tests/mcp_stateless.rs
git commit -m "refactor(mcp): 退役 skill_list 与 skill_read 两个工具——工具面收到十件，清单锁与覆盖矩阵随动，借用的用例改用 memory_search"
```

### Task 2: 目录行给裸 id，hook 改指 `memory_get`

**Files:**
- Modify: `crates/lingtai-mcp/src/skill_render.rs`（`render_skill_catalog`、`render_due_catalog` 与文件头、函数注释）
- Modify: `crates/lingtai-mcp/src/lib_tests.rs`（Skill 目录与到期目录的渲染用例）
- Modify: `crates/lingtai-cli/src/cli/commands/skills.rs`、`due.rs`（模块注释）
- Modify: `integrations/claude-code/hooks/session-start.sh`（Skill 块与到期提醒块的提示句）
- Modify: `crates/lingtai-cli/src/cli/commands/install.rs`（`session_start_hook_emits_skill_catalog_block`）

**Interfaces:**
- Consumes: Task 1 的终态（工具面十件）。
- Produces: `lingtai_mcp::render_skill_catalog(&[MemoryDto]) -> String`，每行 `<id>：<description>`；`render_due_catalog(&[MemoryDto]) -> String`，每行 `<id>：<body 首行>（due <trigger_at>）`；hook 输出同 Global Constraints。

> 控制者补充（2026-12-14）：逐字的注释目标文本、到期目录行的改法与 `due.rs` 的处理见派单简报的「控制者补充」一节（账本记了出处），要点已并入下列步骤。

- [ ] **Step 1: 先改三个目录渲染用例，确认红**

`src/lib_tests.rs` 的 `skill_catalog_lines_are_name_description_pairs`：期望行从 `lingtai-<id>：<description>` 改为 `<id>：<description>`；`due_catalog_lines_are_body_head_with_due_stamp`：两行期望去掉 `lingtai-` 前缀；`skill_catalog_empty_is_empty_string` 不变。

Run: `cargo test -p lingtai-mcp --lib catalog`
Expected: 上述两个用例 FAIL。

- [ ] **Step 2: 改渲染**

```rust
/// skill 目录行渲染（会话启动 hook 用）：每条 active procedural
/// 一行 `<id>：<description>`——行首直接给 `memory_get` 能用的记忆 id，
/// description 与 SKILL.md frontmatter 同源（路由触发对）；空集 → 空串。
/// 末行不带换行，注入方自行定界。
pub fn render_skill_catalog(mems: &[MemoryDto]) -> String {
    mems.iter()
        .map(|m| format!("{}：{}", m.id, skill_description(m)))
        .collect::<Vec<_>>()
        .join("\n")
}
```

同文件 `render_due_catalog` 的 `format!` 改成 `"{}：{}（due {}）"`（三个实参不变），rustdoc 改到现状。其余注释改到现状：文件头「四通道**逐字节同源**的单点」改成「原生 skills 供给面（`skills_supply`）与 hook 目录的渲染单点」；`render_skill_md` 的 rustdoc 去掉「沿 gen 条目惯例」；`skill_name_to_id` 的「与 gen write_skill_dirs 同款口径」去掉；`skill_row_expired` 的「skill_read 的行级门——…与目录面缺省隐身互为镜像」改成「供给面的过期门（与 `lingtai skills` 列表同口径）」。函数体都不动。

`crates/lingtai-cli/src/cli/commands/skills.rs` 模块注释改为：

```rust
//! skills 子命令：active procedural 记忆的 skill 目录面
//! （`<id>：<description>` 行目录——会话启动 hook 注入用；description
//! 与原生 skills 的 frontmatter 同源）。原文无前后缀，注入方自行定界。
```

- [ ] **Step 3: 改 hook 与它的用例**

`integrations/claude-code/hooks/session-start.sh` 的 Skill 块替换成 Global Constraints 里的逐字文本（块之前的注释两行一并替换）；到期提醒块的提示句换成 Global Constraints 里的逐字文本。`crates/lingtai-cli/src/cli/commands/due.rs` 的模块注释第 1–3 行去掉 `lingtai-` 前缀。

`crates/lingtai-cli/src/cli/commands/install.rs` 的 `session_start_hook_emits_skill_catalog_block`：桩 `lingtai` 输出的目录行改成裸 id 形态，断言里「读全文调用 MCP 工具 skill_read」「skill_list」换成新提示句里的三段（`memory_get`、`最近修改的 30 条`、`memory_search`），并加两条缺席断言：输出不含 `skill_read`、不含 `skill_list`。

Run: `cargo test -p lingtai-mcp --lib && cargo test -p lingtai-cli --bin lingtai session_start_hook && bash -n integrations/claude-code/hooks/session-start.sh`
Expected: 全绿、`bash -n` 无输出。

- [ ] **Step 4: Commit**

```bash
git add crates/lingtai-mcp/src/skill_render.rs crates/lingtai-mcp/src/lib_tests.rs crates/lingtai-cli/src/cli/commands/skills.rs crates/lingtai-cli/src/cli/commands/due.rs crates/lingtai-cli/src/cli/commands/install.rs integrations/claude-code/hooks/session-start.sh
git commit -m "feat(mcp,hooks): Skill 与到期目录行给裸 id，会话启动 hook 的读全文提示改指 memory_get；渲染单点的注释改到现状"
```

### Task 3: 退役 `generate` 的 `skill-md` 目标

**Files:**
- Modify: `crates/lingtai-cli/src/cli/args.rs`（`GenerateTarget`、`GenerateArgs.out` 的注释、`Command::Generate` 与 `Command::Skills` 的注释、三个用例）
- Modify: `crates/lingtai-cli/src/cli/commands/generate.rs`（`SkillMd` 臂、`write_skill_dirs`、`DEFAULT_SKILLS_DIR`、`use` 行、用例）
- Modify: `crates/lingtai-cli/locales/cli.yml`、`crates/lingtai-cli/src/cli/i18n.rs`（键数守卫）

**Interfaces:**
- Consumes: 无。
- Produces: `GenerateTarget` 四个变体 `AgentsMd | ClaudeMd | CursorRules | FinetuneData`；`lingtai generate --target skill-md` 被 clap 拒绝。

- [ ] **Step 1: 加退役锁，确认红**

`args.rs` 测试模块里，把 `generate_target_skill_md_parses` 与 `generate_target_skill_md_rejects_underscore_alias` 两例换成：

```rust
    #[test]
    fn generate_target_skill_md_is_rejected() {
        // skill-md 目标已退役：flag 值不再是合法值域（与不存在的值同样被拒）
        assert!(Cli::try_parse_from(["lingtai", "generate", "--target", "skill-md"]).is_err());
    }
```

Run: `cargo test -p lingtai-cli --bin lingtai generate_target_skill_md`
Expected: FAIL（`skill-md` 仍被接受）。

- [ ] **Step 2: 删目标**

`args.rs`：删 `GenerateTarget::SkillMd` 变体；`target` 字段注释改成 `生成目标：agents-md | claude-md | cursor-rules | finetune-data`；`out` 字段注释去掉「skill-md 缺省 ./.claude/skills；」；`Command::Generate` 的注释「Cursor rules / skills / 微调 JSONL」去掉 skills；`Command::Skills` 的注释去掉「与 skill_list 工具同源」之类的话（改成「description 与原生 skills 的 frontmatter 同源」）；`Command::Due` 的注释里行格式去掉 `lingtai-` 前缀。`generate_target_claude_md_parses` 的注释里「skill-md 同款先例」改掉。加一条四个变体的穷尽性参照：`default_single_file_out_dispatches_by_target` 一类用例不动即可。

`generate.rs`：删 `use lingtai_mcp::{MemoryDto, render_skill_md};` 里的 `render_skill_md`（只留 `MemoryDto`）及其上方四行注释；删 `DEFAULT_SKILLS_DIR` 及其注释；删 `run` 里 `GenerateTarget::SkillMd => { … }` 整臂；删 `write_skill_dirs` 及其 rustdoc；删用例 `skill_md_frontmatter_exactly_two_keys`、`skill_md_description_falls_back_to_body_headline`、`skill_md_description_yaml_escaped`、`skill_md_description_truncated_at_300_chars`、`skill_md_title_absent_body_headline_not_truncated_for_heading`、`skill_md_headline_whitespace_normalized`、`skill_md_provenance_footer`、`write_skill_dirs_creates_and_cleans_ghost`、`write_skill_dirs_rejects_hostile_ids`、`write_skill_dirs_empty_input_cleans_and_writes_nothing`、`skill_md_e2e_active_procedural_only_and_byte_exact`、`skill_md_e2e_scope_filter_limits_to_personal_a`、`skill_md_e2e_second_run_cleans_ghost_dir`，以及只被它们用的辅助函数（`skill_dto` 等——以 clippy 的未使用告警为准）。文件头模块注释没有提 skill-md，不动。

`locales/cli.yml`：删 `gen.skill_done` 键（三行）。`cli/i18n.rs` 的键数守卫 `assert_eq!(count, 83, "cli.yml 键数应为 83，实际 {count}")` 改成 82。

Run: `cargo test -p lingtai-cli --bin lingtai generate && cargo test -p lingtai-cli --bin lingtai i18n`
Expected: 全绿。

Run: `cargo build -p lingtai-cli --bin lingtai && "$CARGO_TARGET_DIR/debug/lingtai" generate --help | grep -c skill-md; "$CARGO_TARGET_DIR/debug/lingtai" generate --target skill-md --out /tmp/lt-d-unused >/dev/null 2>&1; echo "rc=$?"`
Expected: 第一段输出 `0`；第二段 `rc=2`（clap 拒绝无效值）且没有创建 `/tmp/lt-d-unused`。

Run: `cargo clippy --workspace --all-targets -- -D warnings && cargo fmt --all -- --check`
Expected: 通过。

- [ ] **Step 3: Commit**

```bash
git add crates/lingtai-cli
git commit -m "refactor(cli): 退役 generate 的 skill-md 目标——删 write_skill_dirs 与落盘用例，文案键 83 → 82"
```

### Task 4: `[mcp] skills_supply` 缺省改 `false`

**Files:**
- Modify: `crates/lingtai-server/src/config.rs`（`McpCfg` 的注释与 `Default`）
- Modify: `crates/lingtai-server/src/config/tests.rs`（`config_mcp_skills_supply_defaults_true_and_overridable`）
- Modify: `crates/lingtai-mcp/src/lib.rs`（`MemServer::new`、`skills_supply` 字段注释、供给面顶上的栏注释补「缺省关」）、`src/lib_tests.rs`（`MemServer::new` 缺省关的用例）
- Modify: `crates/lingtai-mcp/tests/smoke_stdio.rs`（`skills_list_and_read_resource_over_stdio_gateway` 的夹具显式置 `skills_supply: true`——全仓唯一一处经 `MemServer::new` 构造又走供给面的用例；其余测试夹具都是显式写 `true` 的字面量，不动）
- Modify: `crates/lingtai-cli/src/cli/commands/local.rs`（两处写死值）
- Modify: `config.example.toml`、`config.server.example.toml`

**Interfaces:**
- Consumes: 无。
- Produces: `McpCfg::default().skills_supply == false`；`MemServer::new(..).skills_supply == false`。

> 控制者补充（2026-12-14）：读码排查的波及面与新增用例见派单简报的「控制者补充」一节（账本记了出处）。

- [ ] **Step 1: 改配置用例，确认红**

`config/tests.rs` 的 `config_mcp_skills_supply_defaults_true_and_overridable` 改名为 `config_mcp_skills_supply_defaults_false_and_overridable`，rustdoc 改为（三行以内、不带过程词）：

```rust
/// `[mcp]` 节解析：段缺失 = 缺省 `skills_supply: false`（原生 skills
/// 通道显式开启）；显式 `true` 生效。
```

断言改成：`ServeConfig::default()` 与「段缺失」两处为 `false`，显式 `true` 为 `true`，显式 `false` 为 `false`。

Run: `cargo test -p lingtai-server --lib config_mcp_skills_supply`
Expected: FAIL（缺省仍是 true）。

- [ ] **Step 2: 翻缺省**

`config.rs`：

```rust
    /// 原生 skills 通道开关（缺省关）：true 广告 skills / resources
    /// 能力位并供给四个方法；false 不广告、四方法答 method_not_found。
    pub skills_supply: bool,
```

`Default` 里 `skills_supply: false`。`lib.rs` 的 `MemServer::new` 里 `skills_supply: false`，字段注释同步（「缺省关；`[mcp] skills_supply` 开」）。`local.rs` 生产代码里的两处写死值（`run_gateway` 的 stdio 面 `MemServer { … skills_supply: true }` 与 `mcp_router` 的 http 面）改 `false`；同文件测试里构造 `MemServer` 的四处 `skills_supply: true` 是用例自己的显式取值，不动。文件头模块注释若提到 skills 一并核对。

两份样例配置的 `[mcp]` 段：

```toml
[mcp]
skills_supply = false       # 原生 MCP skills 通道（io.modelcontextprotocol/skills）：
                            # 缺省关。想让 Claude Code / OpenCode 把 active procedural
                            # 记忆当原生技能装载时设 true（true = 广告 skills/resources
                            # 能力位并供给 skills/list、skills/get、resources/list、
                            # resources/read；false = 四方法答 method_not_found）
```

`config.example.toml` 那一处的既有注释按同义改写（保持该文件的注释列宽）。

Run: `cargo test -p lingtai-mcp && cargo test -p lingtai-server --lib && cargo test -p lingtai-server --test mcp_stateless --test serve --test system && cargo test -p lingtai-cli --bin lingtai`
Expected: 全绿。若有用例靠「缺省开」通过，把该用例的夹具显式置 `skills_supply = true`，或把断言改成「缺省不广告」——以用例本意为准，在报告里逐条列出（读码排查的结论是只有 `smoke_stdio.rs` 那一处）。

Run: `cargo clippy --workspace --all-targets -- -D warnings && cargo fmt --all -- --check`
Expected: 通过。

- [ ] **Step 3: Commit**

```bash
git add crates/lingtai-server/src/config.rs crates/lingtai-server/src/config/tests.rs crates/lingtai-mcp/src/lib.rs crates/lingtai-mcp/src/lib_tests.rs crates/lingtai-mcp/tests/smoke_stdio.rs crates/lingtai-cli/src/cli/commands/local.rs config.example.toml config.server.example.toml
git commit -m "feat(config): [mcp] skills_supply 缺省改 false——原生 MCP skills 通道改为显式开启，网关两面随缺省，样例配置随动"
```

### Task 5: 文档（上）——架构与接口

**Files:**
- Modify: `docs/architecture.md`、`docs/architecture.zh-CN.md`
- Modify: `docs/api.md`、`docs/api.zh-CN.md`

- [ ] **Step 1: 架构两语**

- L3 一行（两语 L53）：「MCP 十二件套工具面」→「十件套」。
- 接口表（`architecture.md` L38「12 tools (wire frozen) + skills supply face (SEP-2640)」及中文对应行）：「10 tools (wire frozen) + optional native skills face (off by default)」/「10 个工具（wire 冻结）+ 可选的原生 skills 面（缺省关）」。
- 架构图两行注释（英文 L258、L270；中文 L228、L233）：「the twelve tools …」→「the ten tools …」；「`[mcp] skills_supply` 把门 / gates」后补「缺省关」。架构图里专述两件工具的注释（英文 `+ skill_list/skill_read (in-store skill channel — …` 起三行；中文 `+ skill_list/skill_read（库内直读 skill 通道：…` 那一长行）整段删掉。
- 「第三消费通道」一段（英文 L1148 起、中文 L1068 起）整段重写为现状：procedural 记忆到 Agent 的通道收成两条——会话启动 hook 的 Skill 目录（`lingtai skills`，截 30 行）加 `memory_get` 读全文；原生 MCP skills（`io.modelcontextprotocol/skills`）是显式开启的可选通道（`[mcp] skills_supply`，缺省关；客户端覆盖 Claude Code 公测、OpenCode 实验开关）。文件形态的 `generate --target skill-md` 与两件工具 `skill_list` / `skill_read` 已于 2026-12-14 退役，记档在 `docs/specs/2026-12-14-occam-d-skill-channels.md`。
- 全文搜 `skill_list`、`skill_read`、`skill-md`、`generate --target skill`：现行表述里不再出现（退役记档句除外）。

- [ ] **Step 2: 接口两语**

- 概览表（`api.md` L16）：「12 tools + skills supply face」→「10 tools + optional native skills face (off by default)」。
- §3 工具清单：删 `skill_list` 与 `skill_read` 两条；「Beyond the twelve tools」→「Beyond the ten tools」；§3 开头若有「十二件套 / twelve」计数句同步。
- §3.1：缺省改「off by default (`[mcp] skills_supply`, default false; set `true` to opt in)」；「byte-identical to `generate --target skill-md` output and `skill_read` (the third consumption channel; no second content path exists)」改成「rendered by the `render_skill_md` single source」；「the `skill_list` tool」「`skill_list` semantics」改成「the `lingtai skills` catalog」；「`lingtai local` … hard-codes `skills_supply: true`」改成「hard-codes the default (`false`)」；加一句客户端覆盖（Claude Code 公测、OpenCode 实验开关；Codex、Cursor、Gemini CLI 不支持——2026-12-14 官方清单）。
- Transports 段与各工具条目里「the `lingtai local` gateway never carries it」等不动（网关不在本批）。
- CLI 表：`generate` 行的目标清单去掉 `skill-md`，并加一句「`skill-md` was retired on 2026-12-14」；`lingtai skills` 行的行格式 `lingtai-<id>: description` 改 `<id>: description`，消费方写「the session-start hook」；`lingtai due` 行与 `GET /api/due` 说明里的行形态去掉 `lingtai-` 前缀（到期目录行同样改裸 id，规格书裁定 8）。
- 全文搜同 Step 1。

- [ ] **Step 3: Commit**

```bash
git add docs/architecture.md docs/architecture.zh-CN.md docs/api.md docs/api.zh-CN.md
git commit -m "docs: 批 D 文档（上）——架构与接口两语改十件工具、原生 skills 缺省关、删 skill-md 与两条工具"
```

### Task 6: 文档（下）——配置、接入、部署、契约、入口

**Files:**
- Modify: `docs/configuration.md`、`docs/configuration.zh-CN.md`
- Modify: `docs/integrations.md`、`docs/integrations.zh-CN.md`
- Modify: `docs/deployment.md`、`docs/deployment.zh-CN.md`（升级须知）
- Modify: `docs/frozen-contracts.md`、`docs/frozen-contracts.zh-CN.md`
- Modify: `README.md`、`README.zh-CN.md`、`CLAUDE.md`
- Modify: `docs/specs/README.md`、`docs/specs/2026-12-12-occam-program.md`

- [ ] **Step 1: 配置两语**

`[mcp]` 一节：`skills_supply` 的缺省列 `true` → `false`，说明改成「原生 MCP skills 通道（`io.modelcontextprotocol/skills`）：显式开启后全部 active procedural 记忆（排除 TTL 过期）投影为 MCP skill…；客户端覆盖 Claude Code（公测）与 OpenCode（实验开关）」；「`[mcp]` 段缺席」一行（L438）改成「原生 skills 通道**关**（缺省 false）；`skills_supply = true` 才是显式开启」；缺省速查表（L47）同步；「`config.example.toml` 以缺省值（`skills_supply = true`）携带此键」改成 false。升级须须知会缺省翻转。

- [ ] **Step 2: 接入两语**

- §1 表「分发回写 / Distribution back out」一行去掉 skills。
- §3.1 hook 一句里「`skills`」保留；若写了行格式则改裸 id；引述的到期提醒块提示句换成 Global Constraints 里的逐字文本。
- §3.4 整节重写，标题改「Skill distribution (session-start catalog + `memory_get`)」：内容为规格书 §3.4 与 §一之二的结论——一条推送通道（hook 目录块：行格式、30 条上限、读全文走 `memory_get`、找更多走 `memory_search` 的 `type=procedural`）；原生 MCP skills 是可选通道（开关、客户端覆盖、Claude Code 的加载行为一句）；没有 hook 的客户端靠规则文件（`generate` 的 `agents-md` / `claude-md` 流程节）与检索；`generate --target skill-md` 与 `skill_list` / `skill_read` 已退役，记档指向规格书；存量 `.claude/skills/lingtai-*` 目录的手工清理命令。
- §3.2 `settings.example.json` 的说明不动。

- [ ] **Step 3: 部署升级须知两语**

在既有的升级须知处加五条（规格书 §3.6 的四处锐边与一处输出变化——目录行不再带 `lingtai-` 前缀），中文英文各一份。

- [ ] **Step 4: 冻结契约两语**

「门槛（每批）」清单的第 4 条（2026-12-10 的描述更正，点名 `skill_list` / `skill_read` 与 `lingtai generate --target skill-md`）末尾加「——两个工具与该目标已于 2026-12-14 退役（见第 8 条）」。在其后加第 8 条：

> 8. **CLI 目标 `lingtai generate --target skill-md`、MCP 工具 `skill_list` 与 `skill_read` 退役，`[mcp] skills_supply` 缺省翻关**（2026-12-14，奥卡姆批 D）：procedural 记忆到 Agent 的通道收成「会话启动 hook 的 Skill 目录 + `memory_get` 读全文」一条，原生 MCP skills（`io.modelcontextprotocol/skills`）改为显式开启。MCP 工具十二件收到十件——调用 `skill_list` / `skill_read` 得到工具不存在；`--target skill-md` 被 clap 拒绝；缺省能力位不再广告 skills / resources / list_changed / subscribe，四个供给方法答 `method_not_found`，显式 `skills_supply = true` 即恢复。会话启动 hook 的两个目录块（Skill 目录、到期提醒）行首改为裸记忆 id，`lingtai skills` 与 `lingtai due` 的输出随之不再带 `lingtai-` 前缀。此前落盘的 `.claude/skills/lingtai-*` 目录不再有工具清理，已安装的 hook 副本在重跑 `lingtai install claude-code` 之前仍指向已删工具。替代路径与升级须知：`docs/integrations.md` §3.4、`docs/deployment.md` 的升级小节。记档：`docs/specs/2026-12-14-occam-d-skill-channels.md`。

英文版同义。编号以文件当时实际条数为准（第 7 条是批 C 的路由摘除）。

- [ ] **Step 5: 入口**

- `README.md` L135 与 `README.zh-CN.md` L135 的文档地图一行：「MCP 12 tools + skills supply face」→「MCP 10 tools + optional native skills face」。
- `README.md` §3.3 / Quickstart 第 3 步若提到 skills 或工具数，同步；特性速览里没有技能条目则不加。
- `CLAUDE.md` crate 表 `lingtai-mcp` 行：「MCP 工具十二件套（memory_*/source_*/skill_*/reminder_*/handoff_* 前缀）」→「MCP 工具十件套（memory_*/source_*/reminder_*/handoff_* 前缀）」；「文档权威序」一行的「MCP 十二件套」（L80）改成十件套。

- [ ] **Step 6: 总账与在飞账本索引**

- `docs/specs/README.md`：加一行 `2026-12-14-occam-d-skill-channels.md`，主题「批 D：Skill 通道取一（删 `generate skill-md` 与 `skill_list` / `skill_read`、MCP Skills 扩展缺省关、hook 目录改指 `memory_get`；`lingtai local` 降可选挪到批 G 之后）」，状态「实施中」。
- `docs/specs/2026-12-12-occam-program.md` §六状态表：D 行指向本规格书与计划，状态「实施中」；§三拆批表 D 行的排序理由末尾加「读码后拆两段：Skill 一段先行，`lingtai local` 一段排在批 G 之后（批 D spec §六裁定 1）」；§五加一段「批 D 的结论」（规格书 §一之二的四行压缩）。

- [ ] **Step 7: Commit**

```bash
git add docs/configuration.md docs/configuration.zh-CN.md docs/integrations.md docs/integrations.zh-CN.md docs/deployment.md docs/deployment.zh-CN.md docs/frozen-contracts.md docs/frozen-contracts.zh-CN.md README.md README.zh-CN.md CLAUDE.md docs/specs/README.md docs/specs/2026-12-12-occam-program.md
git commit -m "docs: 批 D 文档（下）——配置、接入、部署升级须知、冻结契约第 8 条、README 与 CLAUDE.md、总账与在飞账本索引"
```

### Task 7: 行为门、终扫、全量门与收口（控制者执行）

**Files:** 控制目录 `/tmp/lt-occam-d-ctrl/`（行为门脚本、终扫脚本、全量门与验收的包装输出）；账本。

- [ ] **Step 1: 行为门 D1（无模型）**——`d1.py <pre|post> [hook 脚本]` 27 项：改前臂用 `bin/lingtai-pre` 加改前 hook 副本作阳性对照（已跑 27 / 27），改后臂用代码尖端的二进制与工作树现行的 hook 脚本。覆盖规格书 §五 D1 的各项，含到期目录行与到期块提示句（裁定 8）。
- [ ] **Step 2: 行为门 D2（真模型）**——`d2.sh <pre|post> <二进制> <hook 脚本> <采样次数> <端口基>`，两臂各 6 次交错起跑；开跑前在对话里报估时与费用；读数前先核 init 事件。
- [ ] **Step 3: 终扫**——`sweep-d.py`：`skill_list`、`skill_read`、`skill-md`、`skill_md`、`write_skill_dirs`、`DEFAULT_SKILLS_DIR`、`lingtai-<id>`、`十二件套|twelve tools|12 tools` 八个模式 × 源码 / 测试 / 脚本 / 接入物 / 样例配置 / 现行文档；允许项只有退役记档、缺席断言、冻结契约例外档案。
- [ ] **Step 4: 整分支终审**（代码面一位、文档面一位，opus）→ 一次修复派单 → 定向复审。
- [ ] **Step 5: 全量门、验收**——代码尖端上 `scripts/test-all.sh` ALL PASS、`scripts/accept-m3.sh` ALL PASS。
- [ ] **Step 6: 收口记档**——规格书 §八、§七补欠账、`docs/specs/README.md` 与总账改状态、`docs/testing*.md` 校准到分支尖端；提交；停在合并确认点。
