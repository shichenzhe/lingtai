# 写面保留 `lt:` 指针命名空间 + 伪造提案行读路径（批 N 六级）实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 客户端写面拒一切以 `lt:` 打头的 `sources` 条目 / `source`；存量伪造提案行的两条读路径（单开互斥、置顶位回填）加同 scope 判定；三处取行路径「先触 recency 后判权」改成先判权。

**Architecture:** 判定单点在类型层（`is_reserved_pointer` 按前缀判），三个客户端入口（MCP 工具层、`DirectBackend::add`、upsert-by-source 入口）换用它；领域咽口保持只守提案两族（dream 经它合法地落其他 `lt:` 族行）。存量数据不动：存储层的四个单开互斥查询与 `open_proposal_for` 加同 scope 条件（两后端），服务端的置顶位回填比对目标 scope；读路径一律「静默读 → 判权 → 通过后才响读」。零 schema 迁移、零依赖；`source_view` 的 memory 条目多一个 additive 键 `scope`。

**Tech Stack:** Rust（edition 2024 / 1.91）、axum、rmcp、sqlx / rusqlite、Playwright（`scripts/ui-verify`）。

**Spec:** `docs/specs/2026-12-19-lt-namespace-guard.md`

## Global Constraints

- 客户端写面（REST save、MCP `memory_add` 两形态、upsert-by-source）拒一切以 `lt:` 打头的 `sources` 条目 / `source`，按**前缀**判（裸 `lt:`、未知族同样命中；区分大小写）；领域咽口 `MemoryService::add` / `update` 只守「提案行只经 `propose_*` 出生」。
- 拒法是报错点名条目（`CoreError::Invalid` → REST 400 / MCP `invalid_params`），文案 `sources entry uses a reserved pointer prefix (the lt: namespace is system-owned): {entry}`；不静默剥离。
- 存储层不校验：`propose_*`、dream 各 pass 与测试夹具在那一层造合法指针行；测试里的 `lt:` 指针行一律经门面或存储层造，不经写面。
- 存量数据不动：跨 scope 的伪造提案行靠读路径的同 scope 判定消旁效，不做迁移、不批量驳回。
- 判权先于副作用：无读权的取行请求不触任何行的 `last_accessed_at`；有读权的普通用户成功路径应答与触 recency 的行为不变（超管与无身份的 `source_view` 下钻不再触被指向行 recency——直连形态的只读旁效，如实入档）。工具层持有行预检（`ensure_identity_row`）在直连形态不在本批，记已知边界。
- 零 schema 迁移、零依赖；`source_view` 的 memory 条目多一个 additive 键 `scope`；MCP 工具描述不改。
- 注释：rustdoc ≤3 行；不做批次编号考古（代码注释里不写批次名，文档里用日期）；文案协议层英文。
- 提交信息、文档、注释用中文；技术术语与代码标识符保持原文。
- 一个检出一个 `CARGO_TARGET_DIR`（本批 `/private/tmp/lt-n6-target`）；git 一律 `git -C <检出>`。

## 执行约定

- 检出：`/private/tmp/lt-n6-wt`（分支 `lt-namespace-guard`，基线 main `7f16af09`）；下文的 `<检出>` 指它。
- 所有 `cargo` 命令在检出根执行，`CARGO_TARGET_DIR=/private/tmp/lt-n6-target`（命令里已带）。
- 编辑由数据驱动：`node /tmp/lt-n6-ctrl/n6/apply.js <检出> <步骤号> --write` 落盘（缺省干跑，锚点须恰一次；replace_all 须恰期望次数）；落盘后 `cargo fmt --all`，再 `node /tmp/lt-n6-ctrl/n6/sync.js <检出> <步骤号>` 核对每个片段在盘上逐字节在场；不在场 = rustfmt 改了格式，把定形采纳回片段并重生成本计划——计划里的代码与盘面因此不分歧。
- 提交信息全文在 `/tmp/lt-n6-ctrl/msg-N.txt`（附录 A 收录）。提交后核对分支、父提交与 status。
- 测试夹具里的 `lt:` 指针行一律经门面（`lt.add(NewMemory { … })`）或存储层造，不经写面。
- PG 用例在未设 `LINGTAI_TEST_PG_DSN` 时由夹具跳过；全量门（`scripts/test-all.sh`）恒注入 DSN，由控制者在批次收口时跑。
- 预期计数：lingtai-types +1、lingtai-store lib +1、server proposals 17 → 20、lingtai-mcp lib +4 与 tests/direct +1（lib 的四条：下钻先判权后触 recency、特权与无身份下钻不触、多指针行被拒不触任何被指向行、缺 scope 的条目不放行）、server serve +1（任务 6：带 embedder 的三臂 recency）；ui-verify 管理控制台套件每形态 +1。

## 开工前冲突扫描（任务两两共享文件或接口）

| 任务对 / 任务内 | 一方产出 | 另一方消费 | 结论 |
|---|---|---|---|
| 1 ↔ 2 | 无共享文件；任务 1 不动提案落库路径 | 任务 2 的用例经存储层直种伪造行（`sources` 带 `lt:edit:`）——不经写面，不受整族保留影响 | 一致 |
| 1 ↔ 3 | 任务 1 把 upsert 入口守卫换成整族判定（`is_reserved_pointer` + `reserved_pointer_msg`） | 任务 3 在其后加 `source` 空白判定与探测改写，锚点取任务 1 落盘后的邻接行（`let type_ = match …` 与判存块），不与任务 1 的替换段重叠 | 一致；执行序 1 → 3 |
| 1 ↔ 3（夹具） | 任务 1 给 `tests/proposals.rs` 换两处 `lt:file:` 普通键 | 任务 3 在同一文件尾追加三条用例（append） | 一致（append 与前序替换互不影响） |
| 1 ↔ 4 | 任务 1 改 `mcp/src/lib.rs` 的 `memory_add` 工具层守卫与导入行 | 任务 4 改同文件的 `source_view` 工具函数（相隔约 50 行，锚点不重叠）；任务 1 在 `tests/direct.rs` 末尾 append 一条用例，任务 4 在同文件改一行键集断言 | 一致；执行序 1 → 4 |
| 2 ↔ 3 | 任务 2：单开互斥与 `open_proposal_for` 只认同 scope 在席提案 | 任务 3 用例 `pinned_backfill_ignores_cross_scope_target` 断言「伪造行不占互斥 → 合法提案落库」与「409 点名同 scope 在席提案」 | 一致；执行序 2 → 3 |
| 3 ↔ 4 | 任务 3：REST 单条 GET 缺省分支无读权不触 recency | 任务 4：网关形态 `source_view` 经 `GET /api/memories/{id}` 取行与回表——无读权时上游 403、不触 recency；直连形态由任务 4 自己的静默读与按条目 scope 判权闭合 | 一致（两面独立成立，不互为前提） |
| 1 内 | 领域咽口只守提案两族、文案函数改名 | MCP / REST / server 用例按新名断言（提案族的拒绝走三个客户端入口，文案是整族文案）；`lingtai-memory` 的三条用例跟改名断言提案文案 | 一致 |
| 1 内（夹具） | 整族保留后 `lt:` 条目进不了写面 | 六个 server 测试文件换 `file:` / `import:` 键；MCP 两个播种辅助与冒烟播种改经门面（pending / active 与原落点同态）；ui-verify K 段改页面边界补指针 | 一致；普查漏网位由步骤 1.3 的两组测试兜底（红即补改，不放宽判定） |
| 2 内 | 互斥查询绑定 `target.scope`（事务内已取到目标行） | `open_proposal_for` 签名不变、用子查询取目标 scope（无目标行 → NULL → 无命中 → None） | 一致 |
| 3 内 | GET：静默读 → 判权 → 响读；`lt.get` 与静默读的在场语义相同（只差 recency 回写） | 用例以存储层直种行（`last_accessed_at` 起初为空）断言被拒不触、有读权触、不在场 404 | 一致 |
| 3 内 | upsert：`source` 空白 400；探测改 `memories_by_source_prefix`（候选整行、id 升序、静默） | 用例以前缀邻居行断言探测不触 recency、空 source 400 零写入；首个精确命中的次序与旧实现（`memories_by_source` + 逐行读）同为 id 升序 | 一致 |
| 4 内 | `SourceEntry.scope` 仅 memory 构造带值 | 工具层按条目 scope 判权；键集断言加 `scope`；transcript / error / memory-missing 条目不带键（既有键集断言不变） | 一致 |
| 4 内（裁定） | 超管与无身份不进逐条判权循环（既有结构），回表改静默读后这两类身份的下钻不再触被指向行 recency | 全局约束「有读权的成功路径触 recency 行为不变」按身份拆写：普通用户不变，超管 / 无身份如实入档 | 已裁（见规格 §二-8） |

---

### Task 1：写面整族保留 `lt:` 指针命名空间（类型层 + 三个客户端入口 + 夹具随动）

**Files:**
- Modify: `crates/lingtai-types/src/model.rs`（整族判定三件 + 提案文案函数改名 + 单元用例）
- Modify: `crates/lingtai-memory/src/service.rs`（领域咽口只跟改名）
- Modify: `crates/lingtai-memory/tests/proposals.rs`（三处文案调用跟改名）
- Modify: `crates/lingtai-mcp/src/lib.rs`、`crates/lingtai-mcp/src/direct.rs`（MCP 工具层与后端入口换判定）
- Modify: `crates/lingtai-server/src/api/memories.rs`（upsert 入口换判定）
- Modify: `crates/lingtai-mcp/src/lib_tests.rs`、`crates/lingtai-mcp/tests/direct.rs`、`crates/lingtai-mcp/tests/rest.rs`、`crates/lingtai-mcp/tests/smoke_stdio.rs`（用例随动与新增）
- Modify: `crates/lingtai-server/tests/proposals.rs`、`crates/lingtai-server/tests/serve.rs`、`crates/lingtai-server/tests/prospective.rs`、`crates/lingtai-server/tests/acl_matrix.rs`、`crates/lingtai-server/tests/pinned.rs`、`crates/lingtai-server/tests/governance.rs`、`crates/lingtai-server/tests/occurred_at.rs`（用例随动与夹具换键）
- Modify: `scripts/ui-verify/suite-console.cjs`（浏览器级套件 K 段）

**Interfaces:**
- Consumes:
  - 既有：`is_reserved_proposal_pointer(&str) -> bool`、`reserved_proposal_pointer(&[String]) -> Option<&str>`（语义不变）
  - 既有：`CoreError::Invalid(String)` → REST 400 / MCP `invalid_params` 的现成映射
- Produces:
  - `pub const POINTER_NAMESPACE_PREFIX: &str = "lt:"`
  - `pub fn is_reserved_pointer(source: &str) -> bool`（`starts_with(POINTER_NAMESPACE_PREFIX)`）
  - `pub fn reserved_pointer(sources: &[String]) -> Option<&str>`（第一条命中的条目）
  - `pub fn reserved_pointer_msg(entry: &str) -> String`（`sources entry uses a reserved pointer prefix (the lt: namespace is system-owned): {entry}`）
  - `pub fn reserved_proposal_pointer_msg(entry: &str) -> String`（原 `reserved_pointer_msg`，提案两族的文案不变）

- [ ] **Step 1.1：先写红：类型层单元用例，MCP 工具层 / REST 两条既有用例扩族并翻转正向对照，网关用例加族，MCP 直连新增一条两入口用例**

共 20 处：

第 1 处 —— 文件：`crates/lingtai-types/src/model.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
        assert!(
            reserved_pointer_msg("lt:edit:01AB").contains("lt:edit:01AB"),
            "文案点名条目"
        );
    }
}
````

````rust
        assert!(
            reserved_proposal_pointer_msg("lt:edit:01AB").contains("lt:edit:01AB"),
            "文案点名条目"
        );
    }

    /// 整族判定：已知六族、裸 `lt:` 与未知族都命中；条目中部、大写、缺冒号
    /// 与普通串不命中；文案逐字钉死。
    #[test]
    fn reserved_pointer_matches_whole_namespace() {
        use super::*;
        let hit = |s: &str| is_reserved_pointer(s);
        for s in [
            "lt:edit:01AB",
            "lt:deprecate:01CD",
            "lt:t:mac-1:s-1:0123456789abcdef",
            "lt:e:01AB",
            "lt:file:a.md",
            "lt:profile:default",
            "lt:promote:01AB",
            "lt:generalize:01AB",
            "lt:edit:lt:deprecate:01AB",
            "lt:",
            "lt:x:1",
        ] {
            assert!(hit(s), "{s} 须命中");
        }
        for s in [
            "file:a.md",
            "file:lt:edit:01AB",
            " lt:edit:01AB",
            "LT:edit:01AB",
            "lt",
            "edits:01AB",
            "",
        ] {
            assert!(!hit(s), "{s} 不得命中");
        }
        assert_eq!(reserved_pointer(&[]), None);
        let sources = ["file:a.md".to_string(), "lt:t:mac:s:ab".to_string()];
        assert_eq!(reserved_pointer(&sources), Some("lt:t:mac:s:ab"));
        assert_eq!(
            reserved_pointer_msg("lt:file:a.md"),
            "sources entry uses a reserved pointer prefix (the lt: namespace is system-owned): lt:file:a.md",
            "文案逐字（协议层英文，点名条目）"
        );
        assert_eq!(POINTER_NAMESPACE_PREFIX, "lt:");
    }
}
````


第 2 处 —— 文件：`crates/lingtai-mcp/src/lib_tests.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
    /// direct 形态的保留指针拒绝（判定在工具层，两形态同为 invalid_params；
    /// 网关形态见 tests/rest.rs）：两族、裸前缀、嵌套前缀、两族并存、混在
    /// 普通条目里都拒——invalid_params + 文案点名条目 + 零行；其余照常入库。
    #[tokio::test]
    async fn memory_add_rejects_reserved_proposal_pointers() {
````

````rust
    /// direct 形态的保留指针拒绝（判定在工具层，两形态同为 invalid_params；
    /// 网关形态见 tests/rest.rs）：提案两族与其余 `lt:` 族、裸前缀、嵌套前缀、
    /// 混在普通条目里都拒——invalid_params + 文案点名条目 + 零行；其余照常入库。
    #[tokio::test]
    async fn memory_add_rejects_reserved_pointers() {
````


第 3 处 —— 文件：`crates/lingtai-mcp/src/lib_tests.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
            format!("{EDIT_PROPOSAL_POINTER_PREFIX}01ABCDEFGH2JKLMNOPQ"),
            format!("{DEPRECATE_PROPOSAL_POINTER_PREFIX}01ABCDEFGH2JKLMNOPQ"),
            EDIT_PROPOSAL_POINTER_PREFIX.to_string(),
            format!("{EDIT_PROPOSAL_POINTER_PREFIX}{DEPRECATE_PROPOSAL_POINTER_PREFIX}x"),
        ] {
````

````rust
            format!("{EDIT_PROPOSAL_POINTER_PREFIX}01ABCDEFGH2JKLMNOPQ"),
            format!("{DEPRECATE_PROPOSAL_POINTER_PREFIX}01ABCDEFGH2JKLMNOPQ"),
            EDIT_PROPOSAL_POINTER_PREFIX.to_string(),
            format!("{EDIT_PROPOSAL_POINTER_PREFIX}{DEPRECATE_PROPOSAL_POINTER_PREFIX}x"),
            "lt:t:mac-1:s-1:0123456789abcdef".to_string(),
            "lt:".to_string(),
            "lt:x:1".to_string(),
        ] {
````


第 4 处 —— 文件：`crates/lingtai-mcp/src/lib_tests.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
                .contains("reserved proposal pointer prefix: lt:deprecate:x"),
````

````rust
                .contains(&reserved_pointer_msg("lt:deprecate:x")),
````


第 5 处 —— 文件：`crates/lingtai-mcp/src/lib_tests.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
            err.message.contains(&format!(
                "reserved proposal pointer prefix: {EDIT_PROPOSAL_POINTER_PREFIX}"
            )),
            "点名第一条保留指针：{}",
````

````rust
            err.message
                .contains(&reserved_pointer_msg(EDIT_PROPOSAL_POINTER_PREFIX)),
            "点名第一条保留指针：{}",
````


第 6 处 —— 文件：`crates/lingtai-mcp/src/lib_tests.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
        // 正向对照：其余指针族与普通 source 照常入库
        let sources = [
            "lt:t:mac-1:s-1",
            "lt:e:01ABCDEFGH2JKLMNOPQ",
            "lt:edits:01ABCDEFGH2JKLMNOPQ",
        ]
        .map(String::from)
        .to_vec();
        let dto = srv.memory_add(add(sources.clone()), bob).await.unwrap().0;
        assert_eq!(dto.sources, sources, "其余指针族照常入库");
    }
````

````rust
        // 其余 `lt:` 族同样拒（点名条目）
        for entry in [
            "lt:e:01ABCDEFGH2JKLMNOPQ".to_string(),
            "lt:file:a.md".to_string(),
            "lt:edits:01ABCDEFGH2JKLMNOPQ".to_string(),
        ] {
            let err = srv
                .memory_add(add(vec![entry.clone()]), bob.clone())
                .await
                .err()
                .unwrap_or_else(|| panic!("{entry} 须被拒绝"));
            assert_eq!(err.code, ErrorCode::INVALID_PARAMS, "{entry}");
            assert!(
                err.message.contains(&reserved_pointer_msg(&entry)),
                "文案：{}",
                err.message
            );
        }
        // 正向对照：条目中部、大写、缺冒号与普通 source 照常入库
        let sources = ["file:lt:edit:01AB", "LT:t:mac-1:s-1", "lt", "file:a.md"]
            .map(String::from)
            .to_vec();
        let dto = srv.memory_add(add(sources.clone()), bob).await.unwrap().0;
        assert_eq!(dto.sources, sources, "非保留条目照常入库");
    }
````


第 7 处 —— 文件：`crates/lingtai-server/tests/proposals.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
/// REST save：`sources` 带保留提案指针 → 400、文案点名条目、零写入；
/// 其余 `lt:` 指针族照常 201。
#[tokio::test]
async fn save_rejects_reserved_proposal_pointers() {
````

````rust
/// REST save：`sources` 带保留指针（`lt:` 打头——提案两族与其余族、裸前缀）
/// → 400、文案点名条目、零写入；条目中部、大写与缺冒号的相邻串照常 201。
#[tokio::test]
async fn save_rejects_reserved_pointers() {
````


第 8 处 —— 文件：`crates/lingtai-server/tests/proposals.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
    for entry in [
        format!("lt:edit:{t}"),
        format!("lt:deprecate:{t}"),
        "lt:edit:".to_string(),
        format!("lt:edit:lt:deprecate:{t}"),
    ] {
        let resp = save_sources(&app, &format!(r#"["{entry}"]"#)).await;
````

````rust
    for entry in [
        format!("lt:edit:{t}"),
        format!("lt:deprecate:{t}"),
        "lt:edit:".to_string(),
        format!("lt:edit:lt:deprecate:{t}"),
        "lt:t:mac-1:s-1:0123456789abcdef".to_string(),
        format!("lt:e:{t}"),
        "lt:".to_string(),
        "lt:x:1".to_string(),
    ] {
        let resp = save_sources(&app, &format!(r#"["{entry}"]"#)).await;
````


第 9 处 —— 文件：`crates/lingtai-server/tests/proposals.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
    // 正向对照：多一个字符的相邻前缀照常入库
    let resp = save_sources(&app, &format!(r#"["lt:edits:{t}"]"#)).await;
    assert_eq!(resp.status(), StatusCode::CREATED, "lt:edits: 不是保留前缀");
}
````

````rust
    // 正向对照：条目中部、大写与缺冒号的相邻串照常入库
    let resp = save_sources(
        &app,
        &format!(r#"["file:lt:edit:{t}","LT:t:x","ltedits:{t}"]"#),
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::CREATED,
        "非 lt: 打头的条目不是保留指针"
    );
}
````


第 10 处 —— 文件：`crates/lingtai-server/tests/proposals.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
/// upsert-by-source：`source` 是保留提案指针 → 入口 400，先于判存探测——
/// 新建臂到不了（零写入）；库里有同 source 的存量伪造行时更新臂也到不了，
/// 且有无存量行同答（探不出存量行）。
````

````rust
/// upsert-by-source：`source` 是保留指针（`lt:` 打头）→ 入口 400，先于判存
/// 探测——新建臂到不了（零写入）；库里有同 source 的存量伪造行时更新臂也
/// 到不了，且有无存量行同答（探不出存量行）。
````


第 11 处 —— 文件：`crates/lingtai-server/tests/proposals.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
    for source in [
        pointer.clone(),
        "lt:edit:".to_string(),
        format!("lt:deprecate:{t}"),
    ] {
        let resp = upsert_source(&app, &source, body).await;
````

````rust
    for source in [
        pointer.clone(),
        "lt:edit:".to_string(),
        format!("lt:deprecate:{t}"),
        "lt:t:mac-1:s-1:0123456789abcdef".to_string(),
        "lt:file:a.md".to_string(),
        "lt:".to_string(),
    ] {
        let resp = upsert_source(&app, &source, body).await;
````


第 12 处 —— 文件：`crates/lingtai-server/tests/proposals.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
    // 正向对照：其余 `lt:` 打头的 source 照常新建（入口只拒两个保留前缀）
    let resp = upsert_source(&app, "lt:file:a.md", "普通条目的正文，长度足够通过校验").await;
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "lt: 打头的普通 source 照常 upsert"
    );
    assert_eq!(json_body(resp).await["created"], true, "新建");
````

````rust
    // 正向对照：非 `lt:` 打头的 source 照常新建
    let resp = upsert_source(&app, "file:a.md", "普通条目的正文，长度足够通过校验").await;
    assert_eq!(resp.status(), StatusCode::OK, "普通 source 照常 upsert");
    assert_eq!(json_body(resp).await["created"], true, "新建");
````


第 13 处 —— 文件：`crates/lingtai-server/tests/proposals.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
&call("lt:file:a.md")
````

````rust
&call("file:a.md")
````


第 14 处 —— 文件：`crates/lingtai-mcp/tests/rest.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
/// 网关形态（`lingtai local` = MemServer + RestBackend）的保留指针拒绝：
/// 判定在工具层——`sources` 带保留提案指针时不出上游（`POST /api/memories`
/// 零命中），答 INVALID_PARAMS 且文案点名条目；普通 source 照常出上游。
/// 判定若只在领域咽口，网关会把上游 400 包成 internal_error。
````

````rust
/// 网关形态（`lingtai local` = MemServer + RestBackend）的保留指针拒绝：
/// 判定在工具层——`sources` 带 `lt:` 打头的保留指针时不出上游（`POST /api/memories`
/// 零命中），答 INVALID_PARAMS 且文案点名条目；普通 source 照常出上游。
/// 判定若只在领域咽口，网关会把上游 400 包成 internal_error。
````


第 15 处 —— 文件：`crates/lingtai-mcp/tests/rest.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
        DEPRECATE_PROPOSAL_POINTER_PREFIX, EDIT_PROPOSAL_POINTER_PREFIX, reserved_pointer_msg,
````

````rust
        DEPRECATE_PROPOSAL_POINTER_PREFIX, EDIT_PROPOSAL_POINTER_PREFIX, is_reserved_pointer,
        reserved_pointer_msg,
````


第 16 处 —— 文件：`crates/lingtai-mcp/tests/rest.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
        vec!["file:a.md".to_string(), "lt:deprecate:x".to_string()],
    ];
````

````rust
        vec!["file:a.md".to_string(), "lt:deprecate:x".to_string()],
        vec!["lt:t:mac-1:s-1:0123456789abcdef".to_string()],
        vec!["lt:".to_string()],
    ];
````


第 17 处 —— 文件：`crates/lingtai-mcp/tests/rest.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
        let named = sources
            .iter()
            .find(|s| {
                s.starts_with(EDIT_PROPOSAL_POINTER_PREFIX)
                    || s.starts_with(DEPRECATE_PROPOSAL_POINTER_PREFIX)
            })
            .expect("每条用例都带保留指针");
````

````rust
        let named = sources
            .iter()
            .find(|s| is_reserved_pointer(s))
            .expect("每条用例都带保留指针");
````


第 18 处 —— 文件：`crates/lingtai-mcp/tests/rest.rs`——下面这段旧文全文须恰出现 **4** 次，全文把它**全部替换**为下面的文本（替换前须恰出现期望的次数）：

````rust
"lt:file:a.md"
````

````rust
"file:a.md"
````


第 19 处 —— 文件：`crates/lingtai-mcp/tests/direct.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
"sources": ["lt:file:a.md"],
````

````rust
"sources": ["file:a.md"],
````


第 20 处 —— 文件：`crates/lingtai-mcp/tests/direct.rs`——把下面的文本接在文件末尾（文件以换行结尾，文本以空行开头）：

````rust

/// 客户端入口整族拒：`lt:` 打头的条目（各已知族、裸前缀、未知族）在工具层与
/// 后端入口（REST save 所走的路径）都被拒——文案点名条目、零写入；条目中部、
/// 大写、缺冒号与普通条目照常入库（领域咽口不在此列：dream 经它落指针行）。
#[tokio::test]
async fn client_entries_reject_whole_lt_namespace() -> anyhow::Result<()> {
    use lingtai_types::model::{CoreError, reserved_pointer_msg};
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let backend = Arc::new(DirectBackend::with_defaults(lt.clone()));
    let ms = MemServer::new(backend.clone(), "personal:default");
    let (srv_tx, cli_tx) = tokio::io::duplex(4096);
    let srv = tokio::spawn(async move {
        ms.serve(srv_tx).await.unwrap().waiting().await.unwrap();
    });
    let client = ().serve(cli_tx).await?;
    let body = "带指针的写入正文。";
    let call = |sources: serde_json::Value| {
        rmcp::model::CallToolRequestParams::new("memory_add").with_arguments(
            serde_json::json!({
                "type": "episodic",
                "body": body,
                "sources": sources,
            })
            .as_object()
            .unwrap()
            .clone(),
        )
    };
    for entry in [
        "lt:t:mac-1:s-1:0123456789abcdef",
        "lt:e:01ABCDEFGH2JKLMNOPQ",
        "lt:file:a.md",
        "lt:",
        "lt:x:1",
    ] {
        // 工具层（MCP 两形态同答）
        let err = match client.call_tool(call(serde_json::json!([entry]))).await {
            Err(rmcp::ServiceError::McpError(e)) => e,
            Err(other) => panic!("{entry} 须是工具错，实际：{other}"),
            Ok(_) => panic!("{entry} 须经工具层被拒"),
        };
        assert_eq!(
            err.code,
            rmcp::model::ErrorCode::INVALID_PARAMS,
            "{entry} 须 invalid_params：{err}"
        );
        assert!(
            err.message.contains(&reserved_pointer_msg(entry)),
            "{entry} 文案点名条目：{}",
            err.message
        );
        // 后端入口（绕过工具层；REST save 走这里）：混在普通条目里也拒
        let err = backend
            .add(MemoryAddRequest {
                type_: "episodic".into(),
                body: body.into(),
                title: None,
                scope: None,
                tags: vec![],
                sources: vec!["file:a.md".into(), entry.into()],
                expires_at: None,
                trigger_at: None,
                confidence: None,
                occurred_at: None,
            })
            .await
            .expect_err("后端入口须拒");
        assert!(
            matches!(
                err.downcast_ref::<CoreError>(),
                Some(CoreError::Invalid(s)) if s == &reserved_pointer_msg(entry)
            ),
            "{entry}：Invalid 且点名条目：{err:#}"
        );
    }
    assert!(
        lt.store
            .list_memories(None, None, None, None, None, 10, 0)
            .await
            .unwrap()
            .is_empty(),
        "拒绝零写入"
    );

    // 正向对照：非 `lt:` 打头的条目照常入库（应答原样带回 sources）
    let sources = ["file:lt:edit:01AB", "LT:t:mac:s:ab", "lt", "file:a.md"]
        .map(String::from)
        .to_vec();
    let got = client
        .call_tool(call(serde_json::json!(sources.clone())))
        .await?;
    let v = got.structured_content.expect("memory_add 结构化输出");
    assert_eq!(
        v["sources"],
        serde_json::json!(sources),
        "非保留条目照常入库：{v}"
    );

    client.cancel().await?;
    srv.await?;
    Ok(())
}
````


Run:

```bash
CARGO_TARGET_DIR=/private/tmp/lt-n6-target cargo test -p lingtai-types reserved_pointer
```

Expected: 编译失败（E0425 / E0432：`is_reserved_pointer`、`reserved_pointer`、`POINTER_NAMESPACE_PREFIX`、`reserved_proposal_pointer_msg` 尚未定义）——红。

- [ ] **Step 1.2：转绿：类型层加整族三件并把提案文案函数改名；MCP 工具层、`DirectBackend::add`、upsert 入口换判定；领域咽口跟改名**

共 10 处：

第 1 处 —— 文件：`crates/lingtai-types/src/model.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
/// 保留提案指针被拒时的文案（协议层英文；条目原样带入）。
pub fn reserved_pointer_msg(entry: &str) -> String {
    format!("sources entry uses a reserved proposal pointer prefix: {entry}")
}
````

````rust
/// 保留提案指针被拒时的文案（协议层英文；条目原样带入）。
pub fn reserved_proposal_pointer_msg(entry: &str) -> String {
    format!("sources entry uses a reserved proposal pointer prefix: {entry}")
}

/// `sources` 的系统指针命名空间：`lt:` 打头的条目只由系统侧写入（capture /
/// dream / propose_*），客户端写面一律拒——按前缀判，裸 `lt:` 与未知族同样命中。
pub const POINTER_NAMESPACE_PREFIX: &str = "lt:";

/// 是否保留指针：以 `lt:` 打头即命中（含裸前缀、嵌套前缀与未知族）。
pub fn is_reserved_pointer(source: &str) -> bool {
    source.starts_with(POINTER_NAMESPACE_PREFIX)
}

/// `sources` 里第一条保留指针（客户端写面拒绝时取它点名）。
pub fn reserved_pointer(sources: &[String]) -> Option<&str> {
    sources
        .iter()
        .map(String::as_str)
        .find(|s| is_reserved_pointer(s))
}

/// 保留指针被拒时的文案（协议层英文；条目原样带入）。
pub fn reserved_pointer_msg(entry: &str) -> String {
    format!(
        "sources entry uses a reserved pointer prefix (the lt: namespace is system-owned): {entry}"
    )
}
````


第 2 处 —— 文件：`crates/lingtai-memory/src/service.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
    NewEvent, NewMemory, ProposalKind, ProposalPatch, is_reserved_proposal_pointer,
    proposal_kind_of, reserved_pointer_msg, reserved_proposal_pointer,
````

````rust
    NewEvent, NewMemory, ProposalKind, ProposalPatch, is_reserved_proposal_pointer,
    proposal_kind_of, reserved_proposal_pointer, reserved_proposal_pointer_msg,
````


第 3 处 —— 文件：`crates/lingtai-memory/src/service.rs`——下面这段旧文全文须恰出现 **2** 次，全文把它**全部替换**为下面的文本（替换前须恰出现期望的次数）：

````rust
CoreError::Invalid(reserved_pointer_msg(entry))
````

````rust
CoreError::Invalid(reserved_proposal_pointer_msg(entry))
````


第 4 处 —— 文件：`crates/lingtai-memory/tests/proposals.rs`——下面这段旧文全文须恰出现 **3** 次，全文把它**全部替换**为下面的文本（替换前须恰出现期望的次数）：

````rust
reserved_pointer_msg(
````

````rust
reserved_proposal_pointer_msg(
````


第 5 处 —— 文件：`crates/lingtai-mcp/src/lib.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
use lingtai_types::model::{ProposalPatch, reserved_pointer_msg, reserved_proposal_pointer};
````

````rust
use lingtai_types::model::{ProposalPatch, reserved_pointer, reserved_pointer_msg};
````


第 6 处 —— 文件：`crates/lingtai-mcp/src/lib.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
        // 保留的提案指针在工具层拒（两形态同为 invalid_params）：网关形态
        // 的上游 400 会被包成 internal_error，direct 形态带指针的长正文会
        // 先耗一次抽取调用；领域咽口（MemoryService::add）保留作纵深
        if let Some(entry) = reserved_proposal_pointer(p.sources.as_deref().unwrap_or_default()) {
            return Err(ErrorData::invalid_params(reserved_pointer_msg(entry), None));
        }
````

````rust
        // 保留指针（lt: 命名空间）在工具层拒（两形态同为 invalid_params）：网关
        // 形态的上游 400 会被包成 internal_error，direct 形态带指针的长正文
        // 会先耗一次抽取调用；领域咽口只守提案两族，其余族由这里的入口守
        if let Some(entry) = reserved_pointer(p.sources.as_deref().unwrap_or_default()) {
            return Err(ErrorData::invalid_params(reserved_pointer_msg(entry), None));
        }
````


第 7 处 —— 文件：`crates/lingtai-mcp/src/direct.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
    ProposalPatch, reserved_pointer_msg, reserved_proposal_pointer,
````

````rust
    ProposalPatch, reserved_pointer, reserved_pointer_msg,
````


第 8 处 —— 文件：`crates/lingtai-mcp/src/direct.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
        // 保留的提案指针在入口拒：REST save 与 MCP direct 形态都经这里，先于
        // 抽取与置信度判定——被拒的请求不花 LLM 调用；领域咽口保留作纵深
        if let Some(entry) = reserved_proposal_pointer(&req.sources) {
            return Err(CoreError::Invalid(reserved_pointer_msg(entry)).into());
        }
````

````rust
        // 保留指针（lt: 命名空间）在入口拒：REST save 与 MCP direct 形态都经
        // 这里，先于抽取与置信度判定——被拒的请求不花模型调用；领域咽口只守
        // 提案两族，其余族由这里的入口守
        if let Some(entry) = reserved_pointer(&req.sources) {
            return Err(CoreError::Invalid(reserved_pointer_msg(entry)).into());
        }
````


第 9 处 —— 文件：`crates/lingtai-server/src/api/memories.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
    CoreError, Memory, MemoryStatus, MemoryType, NewMemory, ProposalPatch,
    is_reserved_proposal_pointer, reserved_pointer_msg,
};
use serde::Deserialize;
````

````rust
    CoreError, Memory, MemoryStatus, MemoryType, NewMemory, ProposalPatch, is_reserved_pointer,
    reserved_pointer_msg,
};
use serde::Deserialize;
````


第 10 处 —— 文件：`crates/lingtai-server/src/api/memories.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
    // source 是保留的提案指针即拒，先于判存探测：探测按 source 前缀扫全库，
    // 不先拒会多出「某 source 上有没有别人的在途提案」的探测旁路
    if is_reserved_proposal_pointer(&req.source) {
        return error_response(anyhow::Error::new(CoreError::Invalid(
            reserved_pointer_msg(&req.source),
        )));
    }
````

````rust
    // source 是保留指针（lt: 命名空间）即拒，先于判存探测：探测按 source 前缀
    // 扫全库，不先拒会多出「某 source 上有没有别人的行」的探测旁路
    if is_reserved_pointer(&req.source) {
        return error_response(anyhow::Error::new(CoreError::Invalid(
            reserved_pointer_msg(&req.source),
        )));
    }
````


Run:

```bash
CARGO_TARGET_DIR=/private/tmp/lt-n6-target cargo test -p lingtai-types reserved_pointer &&
CARGO_TARGET_DIR=/private/tmp/lt-n6-target cargo test -p lingtai-memory --test proposals &&
CARGO_TARGET_DIR=/private/tmp/lt-n6-target cargo test -p lingtai-mcp --lib memory_add_rejects &&
CARGO_TARGET_DIR=/private/tmp/lt-n6-target cargo test -p lingtai-mcp --test rest rest_memory_add_rejects_reserved_pointer &&
CARGO_TARGET_DIR=/private/tmp/lt-n6-target cargo test -p lingtai-mcp --test direct -- reserved_pointer client_entries &&
CARGO_TARGET_DIR=/private/tmp/lt-n6-target cargo test -p lingtai-server --test proposals reserved_pointer
```

Expected: 依次：types 1 passed（`reserved_pointer_matches_whole_namespace`；既有用例名不含子串 `reserved_pointer`，另跑 `cargo test -p lingtai-types reserved_proposal_pointer` 1 passed）；memory proposals 19 passed（18 个 `#[tokio::test]` + 1 个普通 `#[test]`）；mcp lib 1 passed；mcp rest 1 passed；mcp direct 3 passed（N5 两条 + `client_entries_reject_whole_lt_namespace`）；server proposals 3 passed（save / upsert 入口 / writer 门次序）。

- [ ] **Step 1.3：夹具随动：`lt:` 指针行一律经门面或存储层造——server tests 六个文件里拿 `lt:file:` / `lt:import:` 当普通 upsert 键的位换键；MCP 直连测试的两个播种辅助与冒烟测试的带指针行改经门面**

共 12 处：

第 1 处 —— 文件：`crates/lingtai-server/tests/serve.rs`——下面这段旧文全文须恰出现 **14** 次，全文把它**全部替换**为下面的文本（替换前须恰出现期望的次数）：

````rust
"lt:file:
````

````rust
"file:
````


第 2 处 —— 文件：`crates/lingtai-server/tests/serve.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
播种一条带 `lt:file:` source 的 active 条目
````

````rust
播种一条带 `file:` source 的 active 条目
````


第 3 处 —— 文件：`crates/lingtai-server/tests/prospective.rs`——下面这段旧文全文须恰出现 **8** 次，全文把它**全部替换**为下面的文本（替换前须恰出现期望的次数）：

````rust
"lt:file:
````

````rust
"file:
````


第 4 处 —— 文件：`crates/lingtai-server/tests/acl_matrix.rs`——下面这段旧文全文须恰出现 **7** 次，全文把它**全部替换**为下面的文本（替换前须恰出现期望的次数）：

````rust
"lt:file:
````

````rust
"file:
````


第 5 处 —— 文件：`crates/lingtai-server/tests/pinned.rs`——下面这段旧文全文须恰出现 **5** 次，全文把它**全部替换**为下面的文本（替换前须恰出现期望的次数）：

````rust
"lt:import:
````

````rust
"import:
````


第 6 处 —— 文件：`crates/lingtai-server/tests/governance.rs`——下面这段旧文全文须恰出现 **6** 次，全文把它**全部替换**为下面的文本（替换前须恰出现期望的次数）：

````rust
"lt:file:
````

````rust
"file:
````


第 7 处 —— 文件：`crates/lingtai-server/tests/occurred_at.rs`——下面这段旧文全文须恰出现 **2** 次，全文把它**全部替换**为下面的文本（替换前须恰出现期望的次数）：

````rust
"lt:file:
````

````rust
"file:
````


第 8 处 —— 文件：`crates/lingtai-mcp/tests/direct.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
/// 升格产物形态的持有记忆：semantic + sources 携指针（M30 升格同款）。
async fn upgraded_semantic(b: &DirectBackend, sources: Vec<String>) -> MemoryDto {
    b.add(MemoryAddRequest {
        type_: "semantic".into(),
        body: "升格所得语义记忆正文。".into(),
        title: Some("T2 语义".into()),
        scope: Some("personal:default".into()),
        tags: vec![],
        sources,
        expires_at: None,
        trigger_at: None,
        confidence: None,
        occurred_at: None,
    })
    .await
    .unwrap()
}
````

````rust
/// 升格产物形态的持有记忆：semantic + sources 携指针（M30 升格同款）。
/// 指针行是系统侧产物，经门面播种（写面拒一切 `lt:` 条目）；与写面落点同态（pending）。
async fn upgraded_semantic(
    b: &DirectBackend,
    sources: Vec<String>,
) -> lingtai_types::model::Memory {
    b.lt.add(NewMemory {
        type_: MemoryType::Semantic,
        body: "升格所得语义记忆正文。".into(),
        title: Some("T2 语义".into()),
        scope: "personal:default".into(),
        confidence: 0.5,
        status: MemoryStatus::Pending,
        tags: vec![],
        sources,
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
        pinned: None,
    })
    .await
    .unwrap()
}
````


第 9 处 —— 文件：`crates/lingtai-mcp/tests/direct.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
/// 晋升/泛化产物形态的持有记忆（M44）：semantic + 目标库 scope
/// （project:/team:）+ sources 携指针。
async fn shared_semantic(b: &DirectBackend, scope: &str, sources: Vec<String>) -> MemoryDto {
    b.add(MemoryAddRequest {
        type_: "semantic".into(),
        body: "晋升/泛化所得语义记忆正文。".into(),
        title: Some("M44 语义".into()),
        scope: Some(scope.into()),
        tags: vec![],
        sources,
        expires_at: None,
        trigger_at: None,
        confidence: None,
        occurred_at: None,
    })
    .await
    .unwrap()
}
````

````rust
/// 晋升/泛化产物形态的持有记忆（M44）：semantic + 目标库 scope
/// （project:/team:）+ sources 携指针。指针行经门面播种（写面拒一切 `lt:`
/// 条目）；与写面落点同态（pending）。
async fn shared_semantic(
    b: &DirectBackend,
    scope: &str,
    sources: Vec<String>,
) -> lingtai_types::model::Memory {
    b.lt.add(NewMemory {
        type_: MemoryType::Semantic,
        body: "晋升/泛化所得语义记忆正文。".into(),
        title: Some("M44 语义".into()),
        scope: scope.into(),
        confidence: 0.5,
        status: MemoryStatus::Pending,
        tags: vec![],
        sources,
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
        pinned: None,
    })
    .await
    .unwrap()
}
````


第 10 处 —— 文件：`crates/lingtai-mcp/tests/smoke_stdio.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
use lingtai_memory::Lingtai;
````

````rust
use lingtai_memory::Lingtai;
use lingtai_types::model::{MemoryStatus, MemoryType, NewMemory};
````


第 11 处 —— 文件：`crates/lingtai-mcp/tests/smoke_stdio.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
async fn tools_list_and_roundtrip_over_duplex() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let lt = Arc::new(Lingtai::open(dir.path())?);
    // 对齐 run() 无鉴权装配（R-B15-2：缺省 auto-approve——add 即 active
    // 可检索，测试往返语义与生产 local 网关一致）
    let backend = Arc::new(DirectBackend::new(
        lt,
````

````rust
async fn tools_list_and_roundtrip_over_duplex() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let lt = Arc::new(Lingtai::open(dir.path())?);
    // 对齐 run() 无鉴权装配（R-B15-2：缺省 auto-approve——add 即 active
    // 可检索，测试往返语义与生产 local 网关一致）；lt 留在手上——带指针的行
    // 经门面播种（memory_add 拒一切 lt: 条目）
    let backend = Arc::new(DirectBackend::new(
        Arc::clone(&lt),
````


第 12 处 —— 文件：`crates/lingtai-mcp/tests/smoke_stdio.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
    // 带 lt:t: 指针的记忆：memory_get → sources_readable=true + source_view 回溯
    // （direct 面：scope personal:hjx 反解 owner=hjx，会话无行 → missing+note）
    let traced = client
        .call_tool(
            CallToolRequestParams::new("memory_add").with_arguments(args(serde_json::json!({
                "type": "episodic",
                "body": "带指针的记忆正文",
                "sources": ["lt:t:mac-smoke:s-1:0123456789abcdef"],
            }))),
        )
        .await?;
    assert_ne!(traced.is_error, Some(true));
    let traced_v = traced.structured_content.expect("memory_add 结构化输出");
    let traced_id = traced_v["id"].as_str().expect("id").to_string();
````

````rust
    // 带 lt:t: 指针的记忆：memory_get → sources_readable=true + source_view 回溯
    // （direct 面：scope personal:hjx 反解 owner=hjx，会话无行 → missing+note）。
    // 指针行是系统侧产物，经门面播种（memory_add 拒一切 lt: 条目）
    let traced = lt
        .add(NewMemory {
            type_: MemoryType::Episodic,
            body: "带指针的记忆正文".into(),
            scope: "personal:hjx".into(),
            confidence: 0.8,
            status: MemoryStatus::Active,
            sources: vec!["lt:t:mac-smoke:s-1:0123456789abcdef".into()],
            ..Default::default()
        })
        .await?;
    let traced_id = traced.id;
````


Run:

```bash
CARGO_TARGET_DIR=/private/tmp/lt-n6-target cargo test -p lingtai-mcp &&
CARGO_TARGET_DIR=/private/tmp/lt-n6-target cargo test -p lingtai-server --test serve --test prospective --test acl_matrix --test pinned --test governance --test occurred_at --test proposals
```

Expected: 两组全绿（PG 用例在未设 DSN 时照常 skip）——若有用例仍因 `sources` / `source` 带 `lt:` 被拒而红，那是普查漏掉的夹具：把它改成经门面（`lt.add(NewMemory { … })`）或存储层造，并在报告里列出（不改生产代码、不放宽判定）。

- [ ] **Step 1.4：浏览器级套件随动：K 段改「普通行 + `page.route` 把页面内的单条读取补上指针」，并加一条「写面送 `lt:` 条目 400、点名条目」**

共 3 处：

第 1 处 —— 文件：`scripts/ui-verify/suite-console.cjs`——找到下面这段锚点（须恰出现一次），在它**之后**插入下面的文本：

````javascript
    if (waitSel) await page.waitForSelector(waitSel, { timeout: 15000 });
    return page;
  };
````

````javascript

  /** 打开一条记忆的详情页，页面内对它的单条读取改写成带指针：`lt:` 条目写面
   *  不收，指针行只能由系统侧产出——浏览器级夹具在页面边界补上（服务端数据不变）。 */
  const openPointerDetail = async (key, id, sources) => {
    const page = await newPage(browser, key);
    await page.route(`**/api/memories/${id}`, async (route) => {
      if (route.request().method() !== "GET") { await route.continue(); return; }
      const resp = await route.fetch();
      if (resp.status() !== 200) { await route.fulfill({ response: resp }); return; }
      const body = await resp.json();
      body.sources = sources;
      await route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify(body) });
    });
    await page.goto(base + `/?token=${boot}`);
    await page.waitForSelector(".lt-sider nav");
    await page.goto(base + `/app/memories/detail?id=${id}`);
    return page;
  };
````


第 2 处 —— 文件：`scripts/ui-verify/suite-console.cjs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````javascript
    const pointer = `lt:t:mac-1:sess-admin-1:${"a".repeat(16)}`;
    const mem = await api("/api/memories", {
      method: "POST",
      body: JSON.stringify({
        type: "semantic", title: "溯源记忆", body: "来自管理员会话的一条记忆。",
        scope: `personal:${me}`, sources: [pointer],
      }),
    });
    if (mem.status >= 300) throw new Error("seed memory failed " + mem.status + " " + mem.text);
    const page = await openApp(
      "console-pointer",
      `/app/memories/detail?id=${mem.json.id}`,
      'a[href*="/app/transcripts/detail"]',
    );
````

````javascript
    const pointer = `lt:t:mac-1:sess-admin-1:${"a".repeat(16)}`;
    // 写面不收 `lt:` 打头的条目：400、文案点名条目
    const refused = await api("/api/memories", {
      method: "POST",
      body: JSON.stringify({
        type: "semantic", title: "溯源记忆", body: "来自管理员会话的一条记忆。",
        scope: `personal:${me}`, sources: [pointer],
      }),
    });
    check(
      "记忆写入：lt: 打头的 sources 条目被拒（400、文案点名条目）",
      refused.status === 400 && String(refused.json?.error ?? "").includes(pointer),
      JSON.stringify({ status: refused.status, error: refused.json?.error ?? refused.text }),
    );
    // 指针行由系统侧产出：种一条普通记忆，页面内的单条读取补上指针
    const mem = await api("/api/memories", {
      method: "POST",
      body: JSON.stringify({
        type: "semantic", title: "溯源记忆", body: "来自管理员会话的一条记忆。",
        scope: `personal:${me}`,
      }),
    });
    if (mem.status >= 300) throw new Error("seed memory failed " + mem.status + " " + mem.text);
    const page = await openPointerDetail("console-pointer", mem.json.id, [pointer]);
    await page.waitForSelector('a[href*="/app/transcripts/detail"]', { timeout: 15000 });
````


第 3 处 —— 文件：`scripts/ui-verify/suite-console.cjs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````javascript
    const danaMem = await api("/api/memories", {
      method: "POST",
      body: JSON.stringify({
        type: "semantic", title: "他人会话的记忆", body: "来自达娜会话的一条记忆。",
        scope: "personal:dana",
        sources: [`lt:t:mac-9:sess-dana-1:${"b".repeat(16)}`],
      }),
    });
    if (danaMem.status >= 300) throw new Error("seed dana memory failed " + danaMem.status + " " + danaMem.text);
    const page2 = await openApp(
      "console-pointer-other",
      `/app/memories/detail?id=${danaMem.json.id}`,
      'a[href*="/app/transcripts/detail"]',
    );
````

````javascript
    const danaMem = await api("/api/memories", {
      method: "POST",
      body: JSON.stringify({
        type: "semantic", title: "他人会话的记忆", body: "来自达娜会话的一条记忆。",
        scope: "personal:dana",
      }),
    });
    if (danaMem.status >= 300) throw new Error("seed dana memory failed " + danaMem.status + " " + danaMem.text);
    const page2 = await openPointerDetail(
      "console-pointer-other",
      danaMem.json.id,
      [`lt:t:mac-9:sess-dana-1:${"b".repeat(16)}`],
    );
    await page2.waitForSelector('a[href*="/app/transcripts/detail"]', { timeout: 15000 });
````


Run:

```bash
scripts/ui-verify.sh --suite console --build --bin /private/tmp/lt-n6-target/debug/lingtai
```

Expected: 两种交付形态各全过，管理控制台套件每形态比基线多 1 条（新增「记忆写入：lt: 打头的 sources 条目被拒」）。退出码 3 = 工具链缺失（跳过）：在报告里写明，由控制者补跑。

- [ ] **Step 1.5：提交**

```bash
git -C <检出> add crates/lingtai-types/src/model.rs crates/lingtai-memory/src/service.rs crates/lingtai-memory/tests/proposals.rs crates/lingtai-mcp/src/lib.rs crates/lingtai-mcp/src/direct.rs crates/lingtai-server/src/api/memories.rs crates/lingtai-mcp/src/lib_tests.rs crates/lingtai-mcp/tests/direct.rs crates/lingtai-mcp/tests/rest.rs crates/lingtai-mcp/tests/smoke_stdio.rs crates/lingtai-server/tests/proposals.rs crates/lingtai-server/tests/serve.rs crates/lingtai-server/tests/prospective.rs crates/lingtai-server/tests/acl_matrix.rs crates/lingtai-server/tests/pinned.rs crates/lingtai-server/tests/governance.rs crates/lingtai-server/tests/occurred_at.rs scripts/ui-verify/suite-console.cjs
git -C <检出> commit -F /tmp/lt-n6-ctrl/msg-1.txt
rtk proxy git -C <检出> log --oneline -1 | cut -c1-80
rtk proxy git -C <检出> status --short
```

提交信息见附录 A 的第 1 条；提交后核对：分支是 `lt-namespace-guard`、父提交是上一步的提交、status 干净。

### Task 2：存储层：提案单开互斥与在途提案查询加同 scope 判定（两后端）

**Files:**
- Modify: `crates/lingtai-store/src/sqlite/memories.rs`、`crates/lingtai-store/src/pg/memories.rs`（`propose_memory_edit` / `propose_memory_deprecation` 的单开互斥查询）
- Modify: `crates/lingtai-store/src/sqlite/conflicts.rs`、`crates/lingtai-store/src/pg/conflicts.rs`（`open_proposal_for`）
- Test: `crates/lingtai-store/src/dual_tests/memories.rs`（双后端等价用例 +1）

**Interfaces:**
- Consumes:
  - `StoreBackend::open_proposal_for(&self, target_id: &str) -> anyhow::Result<Option<String>>`（签名不变）
  - 既有：`propose_memory_edit` / `propose_memory_deprecation` 事务内已取到目标行 `target`（`target.scope` 可直接绑定）
- Produces:
  - 语义：单开互斥与 `open_proposal_for` 只认 `status = 'pending'` **且与目标同 scope** 的提案行；跨 scope 的行不占互斥、不被点名

- [ ] **Step 2.1：先写红：双后端等价用例——跨 scope 的伪造提案行不被点名、不占互斥；同 scope 的照旧点名与互斥**

文件：`crates/lingtai-store/src/dual_tests/memories.rs`——找到下面这段锚点（须恰出现一次），在它**之后**插入下面的文本：

````rust
            .unwrap_or_else(|e| panic!("[{name}] archive: {e}"));
        assert!(
            b.open_proposal_for(&t.id).await.unwrap().is_none(),
            "[{name}] 提案归档后 → None"
        );
    }
}
````

````rust

/// 单开互斥与 `open_proposal_for` 只认与目标同 scope 的在席提案：跨 scope 的
/// 伪造提案行（守卫之前的存量）不占互斥、也不被点名；同 scope 的照旧——edit 与
/// deprecate 两族指针各验一遍（两条落库路径各有一个互斥查询）。
#[tokio::test]
async fn proposal_mutex_and_lookup_are_scope_bound() {
    let h = harness().await;
    for (name, b) in &h.cases {
        // 一、edit 指针的伪造行：pending、指针指向目标（守卫之前经写面造得出的形态）
        let t = active_memory(b.as_ref(), "personal:u1").await;
        b.add_memory(&NewMemory {
            body: "跨 scope 的伪造提案行正文".into(),
            scope: "personal:u2".into(),
            sources: vec![format!("{EDIT_PROPOSAL_POINTER_PREFIX}{}", t.id)],
            ..Default::default()
        })
        .await
        .unwrap_or_else(|e| panic!("[{name}] seed forged: {e}"));
        assert!(
            b.open_proposal_for(&t.id).await.unwrap().is_none(),
            "[{name}] 跨 scope 的伪造行不被点名"
        );
        let p = b
            .propose_memory_edit(
                &t.id,
                &patch_of("同 scope 的合法提案正文，长度足够通过校验"),
            )
            .await
            .unwrap_or_else(|e| panic!("[{name}] 伪造行不占互斥：{e}"));
        assert_eq!(p.scope, "personal:u1", "[{name}] 合法提案与目标同 scope");
        assert_eq!(
            b.open_proposal_for(&t.id).await.unwrap().as_deref(),
            Some(p.id.as_str()),
            "[{name}] 同 scope 的在席提案照旧点名"
        );
        // 同 scope 的在席提案照旧互斥（deprecate 也被 edit 挡住）
        assert!(
            b.propose_memory_deprecation(&t.id, "同 scope 在席提案互斥")
                .await
                .is_err(),
            "[{name}] 同 scope 在席 → 互斥"
        );
        // 二、deprecate 指针的伪造行：deprecate 落库路径上的互斥查询同样只认同 scope
        let t2 = active_memory(b.as_ref(), "personal:u1").await;
        b.add_memory(&NewMemory {
            body: "跨 scope 的伪造废弃提案行正文".into(),
            scope: "personal:u2".into(),
            sources: vec![format!("{DEPRECATE_PROPOSAL_POINTER_PREFIX}{}", t2.id)],
            ..Default::default()
        })
        .await
        .unwrap_or_else(|e| panic!("[{name}] seed forged deprecate: {e}"));
        assert!(
            b.open_proposal_for(&t2.id).await.unwrap().is_none(),
            "[{name}] 跨 scope 的伪造废弃行不被点名"
        );
        let p2 = b
            .propose_memory_deprecation(&t2.id, "同 scope 的合法废弃提案理由")
            .await
            .unwrap_or_else(|e| panic!("[{name}] 伪造废弃行不占互斥：{e}"));
        assert_eq!(
            p2.scope, "personal:u1",
            "[{name}] 合法废弃提案与目标同 scope"
        );
        assert_eq!(
            b.open_proposal_for(&t2.id).await.unwrap().as_deref(),
            Some(p2.id.as_str()),
            "[{name}] 同 scope 的在席废弃提案照旧点名"
        );
        assert!(
            b.propose_memory_edit(&t2.id, &patch_of("被在席废弃提案挡住的编辑正文"))
                .await
                .is_err(),
            "[{name}] 同 scope 在席废弃提案 → 互斥"
        );
        // 三、指针指向不存在的 id：目标不在场，恒不点名（哪怕伪造行就在目标本该
        // 所在的 scope 里）——点名查询按目标的 scope 收窄
        let ghost = "01GHOSTTARGET0000000000000";
        b.add_memory(&NewMemory {
            body: "指向不存在目标的伪造提案行正文".into(),
            scope: "personal:u1".into(),
            sources: vec![format!("{EDIT_PROPOSAL_POINTER_PREFIX}{ghost}")],
            ..Default::default()
        })
        .await
        .unwrap_or_else(|e| panic!("[{name}] seed ghost: {e}"));
        assert!(
            b.open_proposal_for(ghost).await.unwrap().is_none(),
            "[{name}] 目标不在场 → 不点名"
        );
    }
}
````

Run:

```bash
CARGO_TARGET_DIR=/private/tmp/lt-n6-target cargo test -p lingtai-store --lib proposal_mutex_and_lookup_are_scope_bound
```

Expected: FAIL：「跨 scope 的伪造行不被点名」断言红（sqlite 用例；PG 用例在未设 DSN 时由夹具跳过）。

- [ ] **Step 2.2：转绿：四个单开互斥查询加 `m.scope = 目标 scope`；`open_proposal_for` 加 `m.scope = (SELECT scope FROM memories WHERE id = 目标 id)`（签名不变）；两处文档注释随动**

共 6 处：

第 1 处 —— 文件：`crates/lingtai-store/src/sqlite/memories.rs`——下面这段旧文全文须恰出现 **2** 次，全文把它**全部替换**为下面的文本（替换前须恰出现期望的次数）：

````rust
        let open: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM memories m WHERE m.status = 'pending' \
             AND EXISTS (SELECT 1 FROM json_each(m.sources) je WHERE je.value IN (?1, ?2)))",
            params![edit_ptr, dep_ptr],
````

````rust
        // 单开互斥只认与目标同 scope 的在席提案（跨 scope 的伪造行不占位）
        let open: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM memories m WHERE m.status = 'pending' AND m.scope = ?3 \
             AND EXISTS (SELECT 1 FROM json_each(m.sources) je WHERE je.value IN (?1, ?2)))",
            params![edit_ptr, dep_ptr, target.scope],
````


第 2 处 —— 文件：`crates/lingtai-store/src/pg/memories.rs`——下面这段旧文全文须恰出现 **2** 次，全文把它**全部替换**为下面的文本（替换前须恰出现期望的次数）：

````rust
        let open: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM memories m WHERE m.status = 'pending' \
             AND EXISTS (SELECT 1 FROM jsonb_array_elements_text(m.sources) AS je(val) \
             WHERE je.val IN ($1, $2)))",
        )
        .bind(&edit_ptr)
        .bind(&dep_ptr)
````

````rust
        // 单开互斥只认与目标同 scope 的在席提案（跨 scope 的伪造行不占位）
        let open: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM memories m WHERE m.status = 'pending' AND m.scope = $3 \
             AND EXISTS (SELECT 1 FROM jsonb_array_elements_text(m.sources) AS je(val) \
             WHERE je.val IN ($1, $2)))",
        )
        .bind(&edit_ptr)
        .bind(&dep_ptr)
        .bind(&target.scope)
````


第 3 处 —— 文件：`crates/lingtai-store/src/sqlite/conflicts.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
    /// 目标记忆的在席提案行 id（pending + sources 含
    /// `lt:edit:`/`lt:deprecate:` 指针）——与 propose 单开互斥检查同
    /// 判据（json_each 双前缀 IN）。
    pub(crate) fn open_proposal_for(&self, target_id: &str) -> anyhow::Result<Option<String>> {
        let conn = self.inner.conn.lock().unwrap();
        let edit_ptr = format!("{EDIT_PROPOSAL_POINTER_PREFIX}{target_id}");
        let dep_ptr = format!("{DEPRECATE_PROPOSAL_POINTER_PREFIX}{target_id}");
        conn.query_row(
            "SELECT m.id FROM memories m WHERE m.status = 'pending' \
             AND EXISTS (SELECT 1 FROM json_each(m.sources) je \
               WHERE je.value IN (?1, ?2)) LIMIT 1",
            params![edit_ptr, dep_ptr],
            |r| r.get(0),
        )
````

````rust
    /// 目标记忆的在席提案行 id（pending + sources 含
    /// `lt:edit:`/`lt:deprecate:` 指针 + 与目标同 scope）——与 propose 单开
    /// 互斥检查同判据（json_each 双前缀 IN）。
    pub(crate) fn open_proposal_for(&self, target_id: &str) -> anyhow::Result<Option<String>> {
        let conn = self.inner.conn.lock().unwrap();
        let edit_ptr = format!("{EDIT_PROPOSAL_POINTER_PREFIX}{target_id}");
        let dep_ptr = format!("{DEPRECATE_PROPOSAL_POINTER_PREFIX}{target_id}");
        conn.query_row(
            "SELECT m.id FROM memories m WHERE m.status = 'pending' \
             AND m.scope = (SELECT scope FROM memories WHERE id = ?3) \
             AND EXISTS (SELECT 1 FROM json_each(m.sources) je \
               WHERE je.value IN (?1, ?2)) LIMIT 1",
            params![edit_ptr, dep_ptr, target_id],
            |r| r.get(0),
        )
````


第 4 处 —— 文件：`crates/lingtai-store/src/pg/conflicts.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
    /// 目标记忆的在席提案行 id（sqlite 同形——jsonb 存在性双前缀判据，
    /// 与 propose 单开互斥检查同源）。
    pub(crate) async fn open_proposal_for(
        &self,
        target_id: &str,
    ) -> anyhow::Result<Option<String>> {
        let edit_ptr = format!("{EDIT_PROPOSAL_POINTER_PREFIX}{target_id}");
        let dep_ptr = format!("{DEPRECATE_PROPOSAL_POINTER_PREFIX}{target_id}");
        let id: Option<String> = sqlx::query_scalar(
            "SELECT m.id FROM memories m WHERE m.status = 'pending' \
             AND EXISTS (SELECT 1 FROM jsonb_array_elements_text(m.sources) AS je(val) \
               WHERE je.val IN ($1, $2)) LIMIT 1",
        )
        .bind(&edit_ptr)
        .bind(&dep_ptr)
````

````rust
    /// 目标记忆的在席提案行 id（sqlite 同形——jsonb 存在性双前缀 + 与目标
    /// 同 scope 判据，与 propose 单开互斥检查同源）。
    pub(crate) async fn open_proposal_for(
        &self,
        target_id: &str,
    ) -> anyhow::Result<Option<String>> {
        let edit_ptr = format!("{EDIT_PROPOSAL_POINTER_PREFIX}{target_id}");
        let dep_ptr = format!("{DEPRECATE_PROPOSAL_POINTER_PREFIX}{target_id}");
        let id: Option<String> = sqlx::query_scalar(
            "SELECT m.id FROM memories m WHERE m.status = 'pending' \
             AND m.scope = (SELECT scope FROM memories WHERE id = $3) \
             AND EXISTS (SELECT 1 FROM jsonb_array_elements_text(m.sources) AS je(val) \
               WHERE je.val IN ($1, $2)) LIMIT 1",
        )
        .bind(&edit_ptr)
        .bind(&dep_ptr)
        .bind(target_id)
````


第 5 处 —— 文件：`crates/lingtai-store/src/sqlite/memories.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
    /// validate → 单开提案检查（json_each 精确等值双前缀）→ 插提案行。
````

````rust
    /// validate → 单开提案检查（json_each 精确等值双前缀、同 scope）→ 插提案行。
````


第 6 处 —— 文件：`crates/lingtai-store/src/pg/memories.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
    /// 双前缀检查 → INSERT pending 提案行）。
````

````rust
    /// 双前缀、同 scope 检查 → INSERT pending 提案行）。
````


Run:

```bash
CARGO_TARGET_DIR=/private/tmp/lt-n6-target cargo test -p lingtai-store --lib proposal
```

Expected: 全绿（既有提案用例 + `proposal_mutex_and_lookup_are_scope_bound`）。

- [ ] **Step 2.3：提交**

```bash
git -C <检出> add crates/lingtai-store/src/sqlite/memories.rs crates/lingtai-store/src/pg/memories.rs crates/lingtai-store/src/sqlite/conflicts.rs crates/lingtai-store/src/pg/conflicts.rs crates/lingtai-store/src/dual_tests/memories.rs
git -C <检出> commit -F /tmp/lt-n6-ctrl/msg-2.txt
rtk proxy git -C <检出> log --oneline -1 | cut -c1-80
rtk proxy git -C <检出> status --short
```

提交信息见附录 A 的第 2 条；提交后核对：分支是 `lt-namespace-guard`、父提交是上一步的提交、status 干净。

### Task 3：服务端读路径：单条 GET 判权先于响读；置顶位回填比对 scope；upsert 判存探测静默读、`source` 空白即 400

**Files:**
- Modify: `crates/lingtai-server/src/api/memories.rs`（`get_memory` 缺省分支、列表回填、`upsert_by_source`）
- Test: `crates/lingtai-server/tests/proposals.rs`（+3 条用例）

**Interfaces:**
- Consumes:
  - 任务 2：`open_proposal_for` 与单开互斥只认同 scope 的在席提案
  - 既有：`lt.store.get_memory_quiet(&id)`（静默读）、`lt.store.memories_by_ids(&ids)`（批取、id 升序）、`lt.store.memories_by_source_prefix(&prefix)`（候选整行、id 升序、静默）
  - 既有：`ScopeGuard::denied(&scope, Role::Reader)` → `Option<denied>`（`.rest()` 得 403 应答）
- Produces:
  - wire：单条 GET 缺省分支无读权 403 且不触任何行的 `last_accessed_at`；成功路径应答体不变；不在场 404 不变
  - wire：提案行的 `proposal_target_pinned` 在目标行 scope ≠ 提案行 scope 时恒为 `false`（单条与列表同口径）
  - wire：upsert-by-source 的 `source` 去空白后为空 → 400，文案 `parameter source must not be empty`（source 两侧带反引号）

- [ ] **Step 3.1：先写红：三条用例——GET 判权次序、置顶位回填的同 scope 判定（含伪造行不占互斥与 409 点名）、upsert 探测静默与空白 source**

文件：`crates/lingtai-server/tests/proposals.rs`——把下面的文本接在文件末尾（文件以换行结尾，文本以空行开头）：

````rust

// ---- 取行路径：判权先于副作用；存量伪造提案行的读路径 ----

/// 单条 GET 缺省分支：静默读 → 判读权 → 通过后才响读。无读权的请求 403 且
/// 不触该行 `last_accessed_at`；有读权照常 200 并触；不在场 404。
#[tokio::test]
async fn get_memory_authorizes_before_touching_recency() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let bob = create_user(&app, BOOTSTRAP, "bob").await;
    // 经存储层直种：last_accessed_at 起初为空
    let t = lt
        .store
        .add_memory(&NewMemory {
            body: "判权先于副作用的用例目标记忆，长度足够通过校验".into(),
            status: MemoryStatus::Active,
            ..Default::default()
        })
        .await
        .unwrap()
        .id;
    assert_eq!(
        last_accessed(&lt, &t).await,
        None,
        "夹具自证：起初未触 recency"
    );

    // bob 对 personal:default 无读权：403，且不触 recency
    let resp = bearer(&app, &bob, "GET", &format!("/api/memories/{t}"), "").await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN, "无读权 → 403");
    assert_eq!(
        last_accessed(&lt, &t).await,
        None,
        "被拒的读取不触该行 last_accessed_at"
    );

    // 有读权：200、应答体照常、触 recency
    let resp = bearer(&app, BOOTSTRAP, "GET", &format!("/api/memories/{t}"), "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(v["id"], t.as_str());
    assert_eq!(v["status"], "active");
    assert!(
        last_accessed(&lt, &t).await.is_some(),
        "有读权的读取触 recency"
    );

    // 不在场：404
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "GET",
        "/api/memories/01NOSUCHMEMORY00000000",
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND, "不在场 → 404");
}

/// 置顶位回填只认同 scope 的目标：存量伪造提案行（跨 scope、指针指向他人置顶
/// 目标）单条 GET 与列表都答 `proposal_target_pinned = false`——不为他人的行
/// 泄露那 1 bit；伪造行不占互斥、不被点名，同 scope 的合法提案照常 true。
#[tokio::test]
async fn pinned_backfill_ignores_cross_scope_target() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let bob = create_user(&app, BOOTSTRAP, "bob").await;
    // 他人（bootstrap）的置顶目标
    let t = make_target(&app, "置顶位回填的他人目标记忆，长度足够通过校验").await;
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PATCH",
        &format!("/api/memories/{t}"),
        r#"{"pinned":true}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "置顶 PATCH → 200");
    // 存量伪造提案行：bob 的库里、指针指向他人的目标
    let forged = lt
        .store
        .add_memory(&NewMemory {
            body: "存量伪造提案行的正文，长度足够通过校验".into(),
            scope: "personal:bob".into(),
            sources: vec![format!("lt:edit:{t}")],
            ..Default::default()
        })
        .await
        .unwrap();
    // bob 读自己的行：指针照常解析，置顶位不外露
    let resp = bearer(
        &app,
        &bob,
        "GET",
        &format!("/api/memories/{}", forged.id),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "属主读自己的行");
    let v = json_body(resp).await;
    assert_eq!(v["proposal_target"], t.as_str(), "指针照常解析");
    assert_eq!(v["proposal_target_pinned"], false, "他人目标的置顶位不外露");
    let rows = json_body(bearer(&app, &bob, "GET", "/api/memories?status=pending", "").await).await;
    let row = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == forged.id.as_str())
        .expect("伪造行在 bob 的 pending 列表");
    assert_eq!(row["proposal_target_pinned"], false, "列表同一口径");
    // 同 scope 的合法提案：照常落库（伪造行不占互斥）、照常答 true
    let resp = propose_edit(&app, &t, "同 scope 合法提案的修改内容，长度足够通过校验").await;
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "伪造行不占互斥 → 合法提案落库"
    );
    let pid = json_body(resp).await["id"].as_str().unwrap().to_string();
    let v =
        json_body(bearer(&app, BOOTSTRAP, "GET", &format!("/api/memories/{pid}"), "").await).await;
    assert_eq!(v["proposal_target_pinned"], true, "同 scope → true");
    // 再提一条 → 409 点名同 scope 的在席提案（不是伪造行）
    let resp = propose_edit(&app, &t, "第二条合法提案的修改内容，长度足够通过校验").await;
    assert_eq!(resp.status(), StatusCode::CONFLICT, "同 scope 在席 → 409");
    assert_eq!(
        json_body(resp).await["existing_proposal_id"],
        pid.as_str(),
        "点名同 scope 的在席提案"
    );
}

/// upsert 判存探测走静默读：前缀扫到的候选行（sources 仅前缀相同的邻居）不被触
/// recency；`source` 空白即 400（空串的前缀扫描命中全库），零写入、零触碰。
#[tokio::test]
async fn upsert_probe_is_quiet_and_blank_source_is_rejected() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    // 前缀邻居：sources = ["file:a.md2"]，不是精确命中
    let neighbor = lt
        .store
        .add_memory(&NewMemory {
            body: "前缀邻居行的正文，长度足够通过校验".into(),
            sources: vec!["file:a.md2".into()],
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(
        last_accessed(&lt, &neighbor.id).await,
        None,
        "夹具自证：邻居行起初未触 recency"
    );

    // source 空白 → 400、文案点名参数、零写入、不触任何行
    for source in ["", "   "] {
        let resp = upsert_source(&app, source, "空 source 的请求正文，长度足够通过校验").await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{source:?} → 400");
        let body = body_string(resp).await;
        assert!(
            body.contains("parameter `source` must not be empty"),
            "文案点名参数：{body}"
        );
    }
    assert_eq!(rows_in(&lt, "personal:default").await.len(), 1, "零写入");
    assert_eq!(
        last_accessed(&lt, &neighbor.id).await,
        None,
        "被拒的请求不触任何行"
    );

    // 精确 source 是新键 → 新建；邻居行（只是前缀相同）不被触 recency
    let resp = upsert_source(&app, "file:a.md", "精确命中的新条目正文，长度足够通过校验").await;
    assert_eq!(resp.status(), StatusCode::OK, "新建 → 200");
    assert_eq!(json_body(resp).await["created"], true, "新建");
    assert_eq!(
        last_accessed(&lt, &neighbor.id).await,
        None,
        "探测不触候选行 recency"
    );
}
````

Run:

```bash
CARGO_TARGET_DIR=/private/tmp/lt-n6-target cargo test -p lingtai-server --test proposals -- get_memory_authorizes pinned_backfill upsert_probe
```

Expected: 三条全红：`get_memory_authorizes_before_touching_recency`（「被拒的读取不触该行 last_accessed_at」）、`pinned_backfill_ignores_cross_scope_target`（「他人目标的置顶位不外露」答了 true）、`upsert_probe_is_quiet_and_blank_source_is_rejected`（空 source 答了 200）。

- [ ] **Step 3.2：转绿：GET 缺省分支改「静默读 → 判读权 → 响读」并抽 404 应答为 `memory_not_found`；单条与列表的置顶位回填比对目标 scope；upsert 加 `source` 空白判定、判存探测改 `memories_by_source_prefix` 一次静默查询**

共 5 处：

第 1 处 —— 文件：`crates/lingtai-server/src/api/memories.rs`——找到下面这段锚点（须恰出现一次），在它**之前**插入下面的文本：

````rust
/// GET /api/memories/{id}：按条目 scope 判 reader（不存在 404；403 只对
````

````rust
/// 单条不在场的 404 应答（缺省分支两处共用）。
fn memory_not_found(id: &str) -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(serde_json::json!({ "error": format!("memory {id} not found") })),
    )
        .into_response()
}

````


第 2 处 —— 文件：`crates/lingtai-server/src/api/memories.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
    match p.at.as_deref() {
        // 缺省分支：lt.get 触本行 recency；提案行在 DTO 上回填目标置顶位
        None => match st.lt.get(&id).await {
            Ok(Some(m)) => {
                if let Some(d) = guard.denied(&m.scope, Role::Reader) {
                    return d.rest();
                }
                let mut dto = to_dto(&m);
                // 目标 quiet 读（不触目标行 recency），行不在按 false——与列
                // 表面同一语义；非提案行不带键
                if let Some((_, target)) = lingtai_types::model::proposal_kind_of(&m.sources) {
                    let pinned = match st.lt.store.get_memory_quiet(&target).await {
                        Ok(t) => t.map(|t| t.pinned).unwrap_or(false),
                        Err(e) => return error_response(e),
                    };
                    dto.proposal_target_pinned = Some(pinned);
                }
                (StatusCode::OK, Json(dto)).into_response()
            }
            Ok(None) => (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({ "error": format!("memory {id} not found") })),
            )
                .into_response(),
            Err(e) => error_response(e),
        },
````

````rust
    match p.at.as_deref() {
        // 缺省分支：静默读 → 判读权 → 通过后才响读（lt.get 触本行 recency）——
        // 无读权的请求不触任何行的 last_accessed_at；提案行在 DTO 上回填目标置顶位
        None => match st.lt.store.get_memory_quiet(&id).await {
            Ok(None) => memory_not_found(&id),
            Ok(Some(quiet)) => {
                if let Some(d) = guard.denied(&quiet.scope, Role::Reader) {
                    return d.rest();
                }
                match st.lt.get(&id).await {
                    Ok(Some(m)) => {
                        let mut dto = to_dto(&m);
                        // 目标 quiet 读（不触目标行 recency）；目标行不在、或不在提案
                        // 行的 scope（存量伪造行）都按无置顶位——不为他人的行泄露那 1
                        // bit；非提案行不带键
                        if let Some((_, target)) =
                            lingtai_types::model::proposal_kind_of(&m.sources)
                        {
                            let pinned = match st.lt.store.get_memory_quiet(&target).await {
                                Ok(t) => t.filter(|t| t.scope == m.scope).map(|t| t.pinned),
                                Err(e) => return error_response(e),
                            };
                            dto.proposal_target_pinned = Some(pinned.unwrap_or(false));
                        }
                        (StatusCode::OK, Json(dto)).into_response()
                    }
                    // 静默读与响读之间被并发删除：与不在场同答
                    Ok(None) => memory_not_found(&id),
                    Err(e) => error_response(e),
                }
            }
            Err(e) => error_response(e),
        },
````


第 3 处 —— 文件：`crates/lingtai-server/src/api/memories.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
        // 提案行的目标置顶标注：REST 审核面渲染「目标已置顶」的依据——
        // 目标行一次批取（无提案行零额外查询）；目标已删按 false；
        // 普通行不带键（skip None → wire 零漂移）。
        let mut dtos: Vec<MemoryDto> = mems.iter().map(to_dto).collect();
        let target_ids: Vec<String> = mems
            .iter()
            .filter_map(|m| lingtai_types::model::proposal_kind_of(&m.sources).map(|(_, t)| t))
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        if !target_ids.is_empty() {
            let pinned: std::collections::HashMap<String, bool> = lt
                .store
                .memories_by_ids(&target_ids)
                .await?
                .into_iter()
                .map(|m| (m.id, m.pinned))
                .collect();
            for (dto, m) in dtos.iter_mut().zip(mems.iter()) {
                if let Some((_, t)) = lingtai_types::model::proposal_kind_of(&m.sources) {
                    dto.proposal_target_pinned = Some(pinned.get(&t).copied().unwrap_or(false));
                }
            }
        }
````

````rust
        // 提案行的目标置顶标注：REST 审核面渲染「目标已置顶」的依据——
        // 目标行一次批取（无提案行零额外查询）；目标已删、或目标不在提案行
        // 的 scope（存量伪造行）都按 false；普通行不带键（skip None → wire
        // 零漂移）。
        let mut dtos: Vec<MemoryDto> = mems.iter().map(to_dto).collect();
        let target_ids: Vec<String> = mems
            .iter()
            .filter_map(|m| lingtai_types::model::proposal_kind_of(&m.sources).map(|(_, t)| t))
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        if !target_ids.is_empty() {
            let targets: std::collections::HashMap<String, Memory> = lt
                .store
                .memories_by_ids(&target_ids)
                .await?
                .into_iter()
                .map(|m| (m.id.clone(), m))
                .collect();
            for (dto, m) in dtos.iter_mut().zip(mems.iter()) {
                if let Some((_, t)) = lingtai_types::model::proposal_kind_of(&m.sources) {
                    dto.proposal_target_pinned = Some(
                        targets
                            .get(&t)
                            .filter(|tgt| tgt.scope == m.scope)
                            .map(|tgt| tgt.pinned)
                            .unwrap_or(false),
                    );
                }
            }
        }
````


第 4 处 —— 文件：`crates/lingtai-server/src/api/memories.rs`——找到下面这段锚点（须恰出现一次），在它**之前**插入下面的文本：

````rust
    let type_ = match MemoryType::from_str(req.type_.as_deref().unwrap_or("episodic")) {
        Ok(t) => t,
        Err(e) => return error_response(anyhow::Error::new(e)),
    };
````

````rust
    // source 空白即拒：前缀扫描对空串命中全库
    if req.source.trim().is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "parameter `source` must not be empty" })),
        )
            .into_response();
    }
````


第 5 处 —— 文件：`crates/lingtai-server/src/api/memories.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
    // 判存（提到权限门外）：前缀扫描后逐条核对 sources **精确含**该 source
    // （memories_by_source 是前缀匹配，`lt:file:a.md` 会误中 `lt:file:a.md2`）
    let existing = {
        let probed: anyhow::Result<Option<lingtai_types::model::Memory>> = async {
            let ids = lt.store.memories_by_source(&req.source).await?;
            let mut found = None;
            for id in ids {
                if let Some(m) = lt.get(&id).await.ok().flatten()
                    && m.sources.iter().any(|s| s == &req.source)
                {
                    found = Some(m);
                    break;
                }
            }
            Ok(found)
        }
        .await;
        match probed {
            Ok(v) => v,
            Err(e) => return error_response(e),
        }
    };
````

````rust
    // 判存：前缀扫描取完整候选行，按 sources **精确含**该 source 取首个命中
    // （前缀匹配，`file:a.md` 会误中 `file:a.md2`）。候选行走静默读——探测不触
    // 它们的 recency（stale 跳过与内容相同 no-op 同样不触）
    let existing = match lt.store.memories_by_source_prefix(&req.source).await {
        Ok(rows) => rows
            .into_iter()
            .find(|m| m.sources.iter().any(|s| s == &req.source)),
        Err(e) => return error_response(e),
    };
````


Run:

```bash
CARGO_TARGET_DIR=/private/tmp/lt-n6-target cargo test -p lingtai-server --test proposals
```

Expected: 20 passed（既有 17 + 新 3）。

- [ ] **Step 3.3：提交**

```bash
git -C <检出> add crates/lingtai-server/src/api/memories.rs crates/lingtai-server/tests/proposals.rs
git -C <检出> commit -F /tmp/lt-n6-ctrl/msg-3.txt
rtk proxy git -C <检出> log --oneline -1 | cut -c1-80
rtk proxy git -C <检出> status --short
```

提交信息见附录 A 的第 3 条；提交后核对：分支是 `lt-namespace-guard`、父提交是上一步的提交、status 干净。

### Task 4：`source_view`：memory 条目带 `scope` 键；回表静默读；下钻先判权后触 recency

**Files:**
- Modify: `crates/lingtai-mcp/src/source_view.rs`（`SourceEntry.scope` additive 键 + 六个构造随动）
- Modify: `crates/lingtai-mcp/src/direct.rs`（`source` 的记忆指针族回表改静默读）
- Modify: `crates/lingtai-mcp/src/lib.rs`（工具层 `source_view` 的逐条判权）
- Test: `crates/lingtai-mcp/src/lib_tests.rs`（+1 条用例与 `last_accessed` 辅助）、`crates/lingtai-mcp/tests/direct.rs`、`crates/lingtai-mcp/tests/rest.rs`（memory 条目键集断言加 `scope`）

**Interfaces:**
- Consumes:
  - 既有：`authorize_row(&guard, id, scope, Role::Reader) -> Result<(), ErrorData>`（access.rs；超管与无身份恒放行）
  - 既有：`lt.store.get_memory_quiet(&id)`（静默读）、`MemoryDto.scope: String`
- Produces:
  - `SourceEntry` 新增 `pub scope: Option<String>`（`#[serde(skip_serializing_if = "Option::is_none")]`；仅 `kind="memory"` 且行在场时携带，值为被指向行的 scope）
  - wire：`source_view` 的 memory 条目多一个 `scope` 键；transcript / error / memory-missing 条目不变
  - 语义：无读权的下钻不触被指向行 `last_accessed_at`；有读权的普通用户下钻触（算一次访问）；超管与无身份的下钻不触（直连形态此前会触——只读旁效）

- [ ] **Step 4.1：先写红：单元用例（被拒的下钻不触被指向行；有读权的下钻触；条目带 scope 键）与两处键集断言加 `scope`**

共 3 处：

第 1 处 —— 文件：`crates/lingtai-mcp/src/lib_tests.rs`——找到下面这段锚点（须恰出现一次），在它**之后**插入下面的文本：

````rust
        assert!(
            srv.source_view(Parameters(SourceViewParams { id: alice_mem.id }), root)
                .await
                .unwrap()
                .0
                .is_some(),
            "超管 source_view 他人行自由"
        );
    }
````

````rust

    /// 行的最近访问时刻（静默读，自身不触 recency）。
    async fn last_accessed(lt: &Lingtai, id: &str) -> Option<String> {
        lt.store
            .get_memory_quiet(id)
            .await
            .unwrap()
            .unwrap()
            .last_accessed_at
    }

    /// 记忆指针族条目的下钻先判权后触 recency：本人行带 `lt:e:<他人行 id>` 时
    /// 报错且不触被指向行；指向本人库里的行时照常聚合、下钻算被指向行一次
    /// 访问；memory 条目带 additive 键 `scope`。
    #[tokio::test]
    async fn source_view_memory_entry_authorizes_before_touching_recency() {
        let (srv, lt, _dir) = server().await;
        let bob = id("bob", false);
        let alice_mem = seed(&lt, "personal:alice", "alice 的记忆原文。", vec![]).await;
        let crafted = seed(
            &lt,
            "personal:bob",
            "本人行植入他人指针。",
            vec![format!("lt:e:{}", alice_mem.id)],
        )
        .await;
        assert_eq!(
            last_accessed(&lt, &alice_mem.id).await,
            None,
            "夹具自证：起初未触 recency"
        );

        // 无读权：拒，且被指向行不被触 recency
        assert_denied(
            srv.source_view(
                Parameters(SourceViewParams {
                    id: crafted.id.clone(),
                }),
                bob.clone(),
            )
            .await,
            "lt:e: 植入他人指针",
        );
        assert_eq!(
            last_accessed(&lt, &alice_mem.id).await,
            None,
            "被拒的下钻不触被指向行 last_accessed_at"
        );

        // 有读权的普通用户（指向本人库里的行）：聚合照常、条目带 scope、
        // 下钻算被指向行一次访问
        let own = seed(&lt, "personal:bob", "bob 自己的原件。", vec![]).await;
        let legit = seed(
            &lt,
            "personal:bob",
            "bob 自己的升格产物。",
            vec![format!("lt:e:{}", own.id)],
        )
        .await;
        let r = srv
            .source_view(
                Parameters(SourceViewParams {
                    id: legit.id.clone(),
                }),
                bob,
            )
            .await
            .unwrap()
            .0
            .expect("本人指针聚合");
        assert_eq!(r.sources.len(), 1);
        assert_eq!(r.sources[0].id.as_deref(), Some(own.id.as_str()));
        assert_eq!(r.sources[0].scope.as_deref(), Some("personal:bob"));
        assert!(
            last_accessed(&lt, &own.id).await.is_some(),
            "有读权的下钻触被指向行 recency"
        );
        assert_eq!(
            last_accessed(&lt, &alice_mem.id).await,
            None,
            "被拒的那次始终没触"
        );
    }
````


第 2 处 —— 文件：`crates/lingtai-mcp/tests/direct.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
            "excerpt", "id", "kind", "pointer", "status", "title", "type"
````

````rust
            "excerpt", "id", "kind", "pointer", "scope", "status", "title", "type"
````


第 3 处 —— 文件：`crates/lingtai-mcp/tests/rest.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
            "excerpt", "id", "kind", "pointer", "status", "title", "type"
````

````rust
            "excerpt", "id", "kind", "pointer", "scope", "status", "title", "type"
````


Run:

```bash
CARGO_TARGET_DIR=/private/tmp/lt-n6-target cargo test -p lingtai-mcp --lib source_view_memory_entry
```

Expected: 编译失败（E0609：`SourceEntry` 没有 `scope` 字段）——红。

- [ ] **Step 4.2：转绿：`SourceEntry` 加 `scope`（memory 构造带值、其余五处 None）；直连形态回表改静默读；工具层按条目 scope 判读权，通过后才 `backend.get`；存储层测试替身的读失败毒针加进 `get_memory_quiet`（回表改走静默读后原注入点失效，用例断言不动）**

共 13 处：

第 1 处 —— 文件：`crates/lingtai-mcp/src/source_view.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
///   `{kind, pointer, id, type, title?, status, excerpt}`——status 为原件
````

````rust
///   `{kind, pointer, id, type, title?, status, excerpt, scope}`——status 为原件
````


第 2 处 —— 文件：`crates/lingtai-mcp/src/source_view.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
    #[serde(skip_serializing_if = "Option::is_none")]
    pub excerpt: Option<String>,
    // ---- kind="error"专有键 ----
````

````rust
    #[serde(skip_serializing_if = "Option::is_none")]
    pub excerpt: Option<String>,
    /// 被指向行的 scope——工具层判读权用（回表走静默读，判权须先于触该行
    /// recency）；仅 memory 条目携带。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    // ---- kind="error"专有键 ----
````


第 3 处 —— 文件：`crates/lingtai-mcp/src/source_view.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
            excerpt: Some(memory_excerpt(&row.body)),
            error: None,
````

````rust
            excerpt: Some(memory_excerpt(&row.body)),
            scope: Some(row.scope.clone()),
            error: None,
````


第 4 处 —— 文件：`crates/lingtai-mcp/src/source_view.rs`——下面这段旧文全文须恰出现 **4** 次，全文把它**全部替换**为下面的文本（替换前须恰出现期望的次数）：

````rust
            excerpt: None,
            error: None,
````

````rust
            excerpt: None,
            scope: None,
            error: None,
````


第 5 处 —— 文件：`crates/lingtai-mcp/src/source_view.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
            excerpt: None,
            error: Some(msg.to_string()),
````

````rust
            excerpt: None,
            scope: None,
            error: Some(msg.to_string()),
````


第 6 处 —— 文件：`crates/lingtai-mcp/src/direct.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
    /// ）走 `get_memory` 按 id 取关联记忆行（语义原样延展：
````

````rust
    /// ）走静默读按 id 取关联记忆行（不触该行 recency；语义原样延展：
````


第 7 处 —— 文件：`crates/lingtai-mcp/src/direct.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
match self.lt.get(tid).await {
````

````rust
match self.lt.store.get_memory_quiet(tid).await {
````


第 8 处 —— 文件：`crates/lingtai-mcp/src/lib.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
            // 记忆指针族条目按 id 回表逐条判读权（防 sources 手工植入他人指针后
            // 经聚合下钻泄漏）。
            for e in &r.sources {
                if e.kind != "memory" {
                    continue;
                }
                if let Some(tid) = e.id.as_deref()
                    && let Some(row) = self.backend.get(tid).await.map_err(err_data)?
                {
                    authorize_row(&guard, tid, &row.scope, Role::Reader)?;
                }
            }
````

````rust
            // 记忆指针族条目逐条判读权（防 sources 手工植入他人指针后经聚合
            // 下钻泄漏）：按条目自带的 scope 判，通过才回表触该行 recency——
            // 下钻算被指向行一次访问，无读权的请求不触被指向行。
            for e in &r.sources {
                if e.kind != "memory" {
                    continue;
                }
                if let (Some(tid), Some(scope)) = (e.id.as_deref(), e.scope.as_deref()) {
                    authorize_row(&guard, tid, scope, Role::Reader)?;
                    self.backend.get(tid).await.map_err(err_data)?;
                }
            }
````


第 9 处 —— 文件：`crates/lingtai-mcp/tests/direct.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
    async fn get_memory_quiet(
        &self,
        id: &str,
    ) -> anyhow::Result<Option<lingtai_types::model::Memory>> {
        lingtai_store::backend::StoreBackend::get_memory_quiet(self.inner.as_ref(), id).await
    }
````

````rust
    async fn get_memory_quiet(
        &self,
        id: &str,
    ) -> anyhow::Result<Option<lingtai_types::model::Memory>> {
        // 下钻回表走本口（静默读）：读失败同样注入——entry 须完整透传因果链
        if id == self.poison_memory_id {
            return Err(anyhow::anyhow!("injected read failure (poison memory row)")
                .context("sqlite read memories"));
        }
        lingtai_store::backend::StoreBackend::get_memory_quiet(self.inner.as_ref(), id).await
    }
````


第 10 处 —— 文件：`crates/lingtai-mcp/tests/direct.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
/// 底账读失败（lt:e: 分径，get_memory）同款隔离：毒簇指针 → error
````

````rust
/// 底账读失败（lt:e: 分径，静默读回表）同款隔离：毒簇指针 → error
````


第 11 处 —— 文件：`crates/lingtai-mcp/src/direct.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
//! 必须自带）。扩 `lt:e:` 簇指针：`get_memory` 按 id 取关联记忆行
````

````rust
//! 必须自带）。扩 `lt:e:` 簇指针：静默读按 id 取关联记忆行
````


第 12 处 —— 文件：`crates/lingtai-mcp/tests/direct.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
/// 委托包装（失败注入专用，沿 core lib.rs 测试 TouchFail 先例）：
/// `latest_transcript_for` 命中 `poison_session`、`get_memory` 命中
/// `poison_memory_id` → Err（注入口径），其余全量转发真实 sqlite 后端
/// ——direct 面回溯的「基础设施失败」= 底账读失败（无 HTTP 层），注入即
/// 模拟 rest 面 5xx 的同类。
````

````rust
/// 委托包装（失败注入专用，沿 core lib.rs 测试 TouchFail 先例）：
/// `latest_transcript_for` 命中 `poison_session`、`get_memory` 与
/// `get_memory_quiet` 命中 `poison_memory_id` → Err（注入口径），其余全量
/// 转发真实 sqlite 后端——direct 面回溯的「基础设施失败」= 底账读失败
/// （无 HTTP 层），注入即模拟 rest 面 5xx 的同类。
````


第 13 处 —— 文件：`crates/lingtai-mcp/src/lib_tests.rs`——找到下面这段锚点（须恰出现一次），在它**之后**插入下面的文本：

````rust
            "被拒的那次始终没触"
        );
    }
````

````rust

    /// 特权与无身份的下钻不触被指向行（直连形态的只读旁效，如实入档）：
    /// 工具层对这两类身份不做逐条判权、也不回表响读，回表本身走静默读——
    /// 此前回表是响读，会触一次。
    #[tokio::test]
    async fn source_view_privileged_drilldown_does_not_touch_recency() {
        let (srv, lt, _dir) = server().await;
        let alice_mem = seed(&lt, "personal:alice", "alice 的记忆原文。", vec![]).await;
        let crafted = seed(
            &lt,
            "personal:bob",
            "本人行植入他人指针。",
            vec![format!("lt:e:{}", alice_mem.id)],
        )
        .await;
        assert_eq!(
            last_accessed(&lt, &alice_mem.id).await,
            None,
            "夹具自证：起初未触 recency"
        );
        for (who, root) in [("超管", id("root", true)), ("无身份", IdentityPart(None))] {
            let r = srv
                .source_view(
                    Parameters(SourceViewParams {
                        id: crafted.id.clone(),
                    }),
                    root,
                )
                .await
                .unwrap()
                .0;
            assert!(r.is_some(), "{who}：下钻照常聚合");
            assert_eq!(
                last_accessed(&lt, &alice_mem.id).await,
                None,
                "{who}：下钻不触被指向行 last_accessed_at"
            );
        }
    }
````


Run:

```bash
CARGO_TARGET_DIR=/private/tmp/lt-n6-target cargo test -p lingtai-mcp
```

Expected: 全绿（lib 单测 + direct / rest / smoke_stdio / handoffs / judge 五个集成测试二进制）。

- [ ] **Step 4.3：提交**

```bash
git -C <检出> add crates/lingtai-mcp/src/source_view.rs crates/lingtai-mcp/src/direct.rs crates/lingtai-mcp/src/lib.rs crates/lingtai-mcp/src/lib_tests.rs crates/lingtai-mcp/tests/direct.rs crates/lingtai-mcp/tests/rest.rs
git -C <检出> commit -F /tmp/lt-n6-ctrl/msg-4.txt
rtk proxy git -C <检出> log --oneline -1 | cut -c1-80
rtk proxy git -C <检出> status --short
```

提交信息见附录 A 的第 4 条；提交后核对：分支是 `lt-namespace-guard`、父提交是上一步的提交、status 干净。

### Task 5：文档随动（两语成对）：写面整族保留 `lt:` 指针命名空间 + 伪造提案行读路径

**Files:**
- Modify: `docs/api.md`、`docs/api.zh-CN.md`（save / upsert-by-source 条目、提案段、as-of 段、工具表与工具说明、指针族表——12 处 × 两语）
- Modify: `docs/architecture.md`、`docs/architecture.zh-CN.md`（§7.3 自动审细节、§8.2 单开互斥、§10 已知边界两条改写 + 两条新增——7 处 × 两语）
- Modify: `docs/frozen-contracts.md`、`docs/frozen-contracts.zh-CN.md`（第 15 条改整族口径 + 新增第 16 条）
- Modify: `docs/deployment.md`、`docs/deployment.zh-CN.md`（§4.3 升级须知加本批一条）
- Modify: `CLAUDE.md`（关键结构决策里的括注改整族口径）
- Modify: `docs/configuration.md`、`docs/configuration.zh-CN.md`（`auto_approve_min_confidence` 行里的保留指针句改整族口径——文档随动清单之外、规格之内的随动）

**Interfaces:**
- Consumes:
  - 任务 1–4 落地的行为（规格 §二）：整族判定与文案、单开互斥与置顶位回填同 scope、单条 GET 先判权、upsert 的 `source` 空白 400 与静默探测、`source_view` 的 memory 条目 additive 键 `scope`
  - 基线 main 的现行文档原文：锚点按内容定位（规格 §一 的行号取自基线，落笔时已逐处对码）
- Produces:
  - 现行文档与代码一致：写面整族保留、领域咽口只守提案两族（不变量两句）、存量伪造行的读路径同 scope、三处取行路径先判权；不在本批的项如实记为已知边界（`ensure_identity_row` 直连形态先取行后判、dream / 合规面消费位对存量行的效应）
  - frozen-contracts 第 16 条（三类 wire 变化、行为变化与不变项的契约记档）；deployment 升级须知一条
  - **不在本任务**：milestones 新行、testing 的全量标准校准句与 ui-verify 计数、docs/specs/README 的状态段——收口时填读数

- [ ] **Step 5.1：文档随动落盘：先干跑（每一处都须打印「干跑」行、不得出现「锚点出现 N 次」），再 `--write`；两语逐处对照同一处的语义一致**

共 45 处：

第 1 处 —— 文件：`docs/api.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
A write whose `sources` carries a reserved proposal pointer (`lt:edit:` / `lt:deprecate:`) never lands at all: the write face rejects it before the row exists (`400`, nothing written — checked at the backend entry, before extraction and confidence judging, so no model call is spent; see the edit-proposal notes below).
````

````md
A write whose `sources` carries an entry starting with the `lt:` pointer namespace never lands at all: the write face rejects it before the row exists (`400`, nothing written, naming the entry — checked at the backend entry, before extraction and confidence judging, so no model call is spent; the whole namespace is system-owned — §3's pointer family and the edit-proposal notes below).
````


第 2 处 —— 文件：`docs/api.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
`sources` 带保留提案指针（`lt:edit:` / `lt:deprecate:`）的写入根本落不了库：写面在行存在之前就拒（`400`、零写入——判定在后端入口，先于抽取与置信度判定，不花模型调用；见下文 edit-proposal 小节）。
````

````md
`sources` 里以 `lt:` 指针命名空间打头的条目，这样的写入根本落不了库：写面在行存在之前就拒（`400`、零写入、文案点名该条目——判定在后端入口，先于抽取与置信度判定，不花模型调用；整个命名空间系统专属，见 §3 的指针族表与下文 edit-proposal 小节）。
````


第 3 处 —— 文件：`docs/api.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
- a `source` that starts with a reserved proposal pointer (`lt:edit:` / `lt:deprecate:`) is rejected at the entry — `400`, nothing written, and before the existence probe, so a reserved pointer cannot be used to probe for a pending proposal either (since 2026-12-19).
````

````md
- a `source` that starts with the `lt:` pointer namespace is rejected at the entry — `400`, nothing written, the message naming the value (the same `sources entry uses a reserved pointer prefix …` text as the other write faces); a `source` that is blank after trimming — empty or whitespace-only — is rejected the same way with ``parameter `source` must not be empty`` (a blank prefix would match the whole library). Both are checked before the writer gate, the type parsing and the existence probe, so neither a reserved pointer nor a blank key can be used to probe for a pending proposal — or for any other row (since 2026-12-19);
- the existence probe is a quiet read: it takes the candidate rows whose sources start with the key in one silent query and picks the first exact match in ascending id order — a row that merely shares the prefix no longer has its `last_accessed_at` touched, and neither does the existing row on any upsert path (the probe used to touch it on every call; the update arm rewrites content and is not an access; since 2026-12-19).
````


第 4 处 —— 文件：`docs/api.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
- `source` 以保留的提案指针打头（`lt:edit:` / `lt:deprecate:`）在入口即拒——`400`、零写入，且先于判存探测，所以保留指针也探不出有没有在途提案（2026-12-19 起）。
````

````md
- `source` 以 `lt:` 指针命名空间打头在入口即拒——`400`、零写入，文案点名该值（与其余写面同一条 `sources entry uses a reserved pointer prefix …`）；`source` 去空白后为空（空串或纯空白）同样拒，文案 ``parameter `source` must not be empty``（空白前缀会命中全库）。两道判定都先于 writer 门、类型解析与判存探测，所以保留指针与空白键都探不出有没有在途提案、也探不出别的行（2026-12-19 起）；
- 判存探测走静默查询：一次静默查询取 sources 以该键打头的候选行，按 id 升序取首个精确命中——只是前缀相同的候选行不再被触 `last_accessed_at`，既有行在任何 upsert 路径上都不再被触（此前探测每次调用都触它；更新臂改写内容，不算一次访问；2026-12-19 起）。
````


第 5 处 —— 文件：`docs/api.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
Since 2026-12-19 the write faces reject a reserved proposal pointer outright: REST save, MCP `memory_add` (both forms) and upsert-by-source answer `400` / `invalid_params` when a `sources` entry starts with `lt:edit:` or `lt:deprecate:` (the bare prefix and a nested prefix included), naming the entry — proposal rows are born only through `propose_*`. On MCP the check is made in the tool layer, so the `lingtai local` gateway answers `invalid_params` as well, not the `internal_error` it gives an upstream rejection. PATCH never adds one (it reuses the row's existing `sources`). A forged row that predates the guard stays in the ledger untouched: approval is still stopped by the same-scope check above, but its other side effects remain — a pending one sits in its owner's review queue and holds the one-open-proposal mutex on its target whichever scope that target is in, one created active through upsert is searchable, and for both the `proposal_target_pinned` backfill (single GET and list) still reads the target (one bit). They are listed under known boundaries in architecture §10; the read-path fix is on the follow-up list.
````

````md
Since 2026-12-19 the write faces reject the whole `lt:` pointer namespace outright: REST save, MCP `memory_add` (both forms) and upsert-by-source answer `400` / `invalid_params` when a `sources` entry — or upsert's `source` — starts with `lt:` (a bare `lt:`, an unknown family and a nested prefix included), naming the entry in the message `sources entry uses a reserved pointer prefix (the lt: namespace is system-owned): {entry}`. The check is a case-sensitive prefix match: an entry starting with `LT:` is not a pointer and is accepted, and so is one that carries `lt:` in the middle (`file:lt:edit:01AB`). The namespace is system-owned — its rows are produced only by capture, the dream passes and `propose_*` — and the invariant is two sentences: proposal rows are born only through `propose_*` (held at the domain layer — `MemoryService::add` / `update` keep guarding the two proposal families only, because the dream passes legitimately land the other families through them), and `lt:` entries never come from a client (held at the three client entries: the MCP tool layer, the backend entry `DirectBackend::add` that REST save takes, and the upsert entry). On MCP the check is made in the tool layer, so the `lingtai local` gateway answers `invalid_params` as well, not the `internal_error` it gives an upstream rejection. PATCH never adds one (it reuses the row's existing `sources`). A forged row that predates the guards stays in the ledger untouched (no data migration): approval is still stopped by the same-scope check above, and since 2026-12-19 its read paths are scope-bound as well — the one-open-proposal mutex and the 409's `existing_proposal_id` count only a pending proposal row in the target's scope, and the `proposal_target_pinned` backfill (single GET and list alike) reads `false` when the target row is not in the proposal row's scope — so the one effect left is that a pending forged row sits in its owner's review queue, where the admin of that scope archives it. The remaining edges are listed under known boundaries in architecture §10.
````


第 6 处 —— 文件：`docs/api.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
2026-12-19 起写面直接拒绝保留的提案指针：REST save、MCP `memory_add`（两形态）与 upsert-by-source 遇 `sources` 里以 `lt:edit:` 或 `lt:deprecate:` 打头的条目（含裸前缀与嵌套前缀）答 `400` / `invalid_params`，文案点名该条目——提案行只经 `propose_*` 出生。MCP 的判定在工具层，所以 `lingtai local` 网关同样答 `invalid_params`（而不是它对上游拒绝一贯答的 `internal_error`）。PATCH 沿用行上既有的 `sources`，不会新增。守卫之前落库的伪造行留在底账里不动：批准仍被上面的同 scope 检查拦下，但其余旁效还在——pending 形态的留在属主的待审队列里、占着目标行上的单开互斥（不论目标在哪个 scope）；经 upsert 造出的 active 形态可检索；两种形态的单条与列表 `proposal_target_pinned` 回填都仍会为它读目标（1 bit）。清单见 architecture §10 已知边界，读路径修复记在后续账。
````

````md
2026-12-19 起写面直接拒绝整个 `lt:` 指针命名空间：REST save、MCP `memory_add`（两形态）与 upsert-by-source 遇 `sources` 里——或 upsert 的 `source`——以 `lt:` 打头的条目（含裸 `lt:`、未知族与嵌套前缀）答 `400` / `invalid_params`，文案点名该条目：`sources entry uses a reserved pointer prefix (the lt: namespace is system-owned): {entry}`。判定按前缀、区分大小写——`LT:` 打头的条目不是指针，照常接受；条目中部带 `lt:` 的（如 `file:lt:edit:01AB`）同样照常接受。命名空间系统专属——它的行只由 capture、dream 各 pass 与 `propose_*` 产生——不变量是两句：提案行只经 `propose_*` 出生（领域层守——`MemoryService::add` / `update` 仍只守提案两族，dream 各 pass 经它们合法地落其余族）；`lt:` 条目不来自客户端（三个客户端入口守：MCP 工具层、REST save 所走的后端入口 `DirectBackend::add`、upsert 入口）。MCP 的判定在工具层，所以 `lingtai local` 网关同样答 `invalid_params`（而不是它对上游拒绝一贯答的 `internal_error`）。PATCH 沿用行上既有的 `sources`，不会新增。守卫之前落库的伪造行留在底账里不动（不做数据迁移）：批准仍被上面的同 scope 检查拦下，且 2026-12-19 起读路径也按 scope 判——单开互斥与 409 的 `existing_proposal_id` 只认目标所在 scope 的 pending 提案行，`proposal_target_pinned` 回填（单条与列表同口径）在目标行不在提案行所在 scope 时读作 `false`——所以只剩一种效应：pending 形态的伪造行留在属主的待审队列里，由该 scope 的 admin 归档即清。其余边界见 architecture §10 已知边界。
````


第 7 处 —— 文件：`docs/api.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
**409** single-open-proposal mutex (body carries `existing_proposal_id`, the pending proposal row already open on the target, so the client can link to it)
````

````md
**409** single-open-proposal mutex (body carries `existing_proposal_id`, the pending proposal row already open on the target in the target's scope, so the client can link to it; since 2026-12-19 a pending proposal row in another scope — a row forged before the guards, or a legitimate one whose target was moved to another scope afterwards — neither holds the mutex nor is named)
````


第 8 处 —— 文件：`docs/api.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
**409** 单开提案互斥（body 带 `existing_proposal_id`，即目标上已在席的 pending 提案行 id，前端可跳转该提案）
````

````md
**409** 单开提案互斥（body 带 `existing_proposal_id`，即目标上、且在目标所在 scope 已在席的 pending 提案行 id，前端可跳转该提案；2026-12-19 起别的 scope 里的 pending 提案行——守卫之前造出的伪造行，或目标事后被迁了 scope 的合法提案行——既不占互斥、也不被点名）
````


第 9 处 —— 文件：`docs/api.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
`false` when the target row is gone; the key is absent on non-proposal rows
````

````md
`false` when the target row is gone or sits in another scope than the proposal row; the key is absent on non-proposal rows
````


第 10 处 —— 文件：`docs/api.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
目标已删按 `false`；
````

````md
目标已删、或目标不在提案行所在 scope 按 `false`；
````


第 11 处 —— 文件：`docs/api.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
a target row that is gone reads `false`; a failing target read fails like the list face)
````

````md
a target row that is gone, or that sits in another scope than the proposal row (a forged row — no bit about someone else's row leaks), reads `false`; a failing target read fails like the list face)
````


第 12 处 —— 文件：`docs/api.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
目标行已不在按 `false`；目标读失败与列表面同样报错）
````

````md
目标行已不在、或目标不在提案行所在 scope（伪造行——不为他人的行泄露那 1 bit）按 `false`；目标读失败与列表面同样报错）
````


第 13 处 —— 文件：`docs/api.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
and the write faces reject a reserved proposal pointer outright — no such row can enter the confidence auto-approval)
````

````md
and the write faces reject every `lt:` entry outright — no proposal row can enter the confidence auto-approval)
````


第 14 处 —— 文件：`docs/api.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
写面直接拒绝保留的提案指针，这样的行进不了置信度自动批）
````

````md
写面直接拒绝一切 `lt:` 条目，提案行进不了置信度自动批）
````


第 15 处 —— 文件：`docs/api.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
- the as-of read is **quiet** — it does not touch `last_accessed_at` (the plain GET still feeds recency).
````

````md
- the as-of read is **quiet** — it does not touch `last_accessed_at` (the plain GET still feeds recency, but only on a request that passes the read gate: since 2026-12-19 its default branch reads the row quietly first, judges `reader` on the row's scope, and only then reads it aloud — a denied request answers 403 without touching the row's `last_accessed_at`; the 404 / 403 order is unchanged, a row that is not there answers 404 and 403 only when it is, and so is the success response).
````


第 16 处 —— 文件：`docs/api.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
- as-of 是 **quiet 读**，不影响 `last_accessed_at`（普通 GET 仍计入 recency）。
````

````md
- as-of 是 **quiet 读**，不影响 `last_accessed_at`（普通 GET 仍计入 recency，但只对过了读权门的请求：2026-12-19 起缺省分支先静默读行、对行所在 scope 判 `reader`、通过后才响读——被拒的请求答 403，不触该行的 `last_accessed_at`；404 / 403 次序不变，行不在场答 404、在场才 403，成功应答体同样不变）。
````


第 17 处 —— 文件：`docs/api.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
a `sources` entry starting with a reserved proposal pointer (`lt:edit:` / `lt:deprecate:`) is rejected (`invalid_params`, nothing written — checked in the tool layer so both forms agree) |
````

````md
a `sources` entry starting with the `lt:` pointer namespace — the whole namespace since 2026-12-19, not only the proposal families — is rejected (`invalid_params`, nothing written — checked in the tool layer so both forms agree) |
````


第 18 处 —— 文件：`docs/api.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
`sources` 里以保留的提案指针（`lt:edit:` / `lt:deprecate:`）打头的条目被拒（`invalid_params`、零写入——判定在工具层，两形态一致） |
````

````md
`sources` 里以 `lt:` 指针命名空间打头的条目被拒——2026-12-19 起是整个命名空间，不再只是提案两族（`invalid_params`、零写入——判定在工具层，两形态一致） |
````


第 19 处 —— 文件：`docs/api.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
no hit → null. A purged pointer resolves to `status=purged` with an explanatory note (§1.4).
````

````md
no hit → null. A `kind:"memory"` entry carries `{kind, pointer, id, type, title?, status, excerpt, scope}` — `scope` (the pointed row's scope, additive since 2026-12-19, on both forms) rides only a memory entry whose row is in the store and is absent on `missing` ones. Since 2026-12-19 the drill-down authorizes before it touches anything: on the direct form the read-back is a quiet read, the tool layer judges `reader` on the scope the entry itself carries, and only a permitted request then reads the pointed row aloud — a drill-down counts as one access on the pointed row, a denied one touches nothing. One read side effect narrows: on the direct form a super-admin's or a no-identity session's drill-down no longer touches the pointed row's `last_accessed_at` (it used to — those sessions skip the per-entry check, so they no longer read the pointed row aloud at all); on the gateway form the read-back still goes through REST `GET /api/memories/{id}`, which touches the pointed row whenever the gateway's token may read it. A purged pointer resolves to `status=purged` with an explanatory note (§1.4).
````


第 20 处 —— 文件：`docs/api.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
未命中 → null。purged 指针解析为 `status=purged` 并附说明 note（§1.4）。
````

````md
未命中 → null。`kind:"memory"` 条目携带 `{kind, pointer, id, type, title?, status, excerpt, scope}`——`scope`（被指向行的 scope，2026-12-19 起 additive，两形态同）只在行在场的 memory 条目上携带，`missing` 条目不带。2026-12-19 起下钻先判权后触：直连形态的回表走静默读，工具层按条目自带的 scope 判 `reader`，通过后才回表响读被指向行——下钻算被指向行一次访问，被拒的下钻什么都不触。有一处读旁效收窄：直连形态下超管与无身份会话的下钻不再触被指向行的 `last_accessed_at`（此前会触——这两类身份不进逐条判权，也就不再回表响读被指向行）；网关形态的回表仍经 REST `GET /api/memories/{id}`，网关 token 有读权即照触。purged 指针解析为 `status=purged` 并附说明 note（§1.4）。
````


第 21 处 —— 文件：`docs/api.md`——找到下面这段锚点（须恰出现一次），在它**之后**插入下面的文本：

````md
`lt:file:` / `lt:profile:` exist only as the sources data plane and never go through pointer resolution back to the store.
````

````md


The client write faces accept no `lt:` entry at all (since 2026-12-19, the whole namespace): save and `memory_add` reject any `sources` entry starting with `lt:`, upsert-by-source rejects such a `source` — `400` / `invalid_params`, nothing written. The table above is the namespace's producer list — system side only (`lt:file:` has no producer any more); a bare `lt:` or an unknown family is rejected the same way, and the check is case-sensitive (`LT:` is an ordinary entry).
````


第 22 处 —— 文件：`docs/api.zh-CN.md`——找到下面这段锚点（须恰出现一次），在它**之后**插入下面的文本：

````md
`lt:file:` / `lt:profile:` 只作 sources 数据面，不经指针解析回表。
````

````md


客户端写面不收任何 `lt:` 打头的条目（2026-12-19 起，整个命名空间）：save 与 `memory_add` 拒一切以 `lt:` 打头的 `sources` 条目，upsert-by-source 拒这样的 `source`——`400` / `invalid_params`、零写入。上表即该命名空间的生产者清单——全在系统侧（`lt:file:` 现已无生产者）；裸 `lt:` 与未知族同样被拒，判定区分大小写（`LT:` 是普通条目）。
````


第 23 处 —— 文件：`docs/api.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
a `sources` entry starting with a reserved proposal pointer (`lt:edit:` / `lt:deprecate:`) is rejected (`invalid_params`, nothing written — checked in the tool layer, so both forms agree; since 2026-12-19)
````

````md
a `sources` entry starting with the `lt:` pointer namespace is rejected (`invalid_params`, nothing written — checked in the tool layer, so both forms agree; since 2026-12-19, the whole namespace)
````


第 24 处 —— 文件：`docs/api.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
`sources` 里以保留的提案指针（`lt:edit:` / `lt:deprecate:`）打头的条目被拒（`invalid_params`、零写入——判定在工具层、两形态一致；2026-12-19 起）
````

````md
`sources` 里以 `lt:` 指针命名空间打头的条目被拒（`invalid_params`、零写入——判定在工具层、两形态一致；2026-12-19 起整族）
````


第 25 处 —— 文件：`docs/architecture.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
A write whose `sources` carries a reserved proposal pointer (`lt:edit:` / `lt:deprecate:`) never gets this far: `MemoryService::add` — the choke point every write face funnels through — rejects it before the ledger write, and `MemoryService::update` rejects a reserved pointer the old row did not already carry (`CoreError::Invalid`, since 2026-12-19); the direct backend checks it again at its own entry (`DirectBackend::add` — the path REST save takes), before extraction and confidence judging, so a rejected write never spends a model call; MCP checks the same pair in the tool layer before any backend is reached, so both forms answer `invalid_params`.
````

````md
A write whose `sources` carries an entry starting with the `lt:` pointer namespace never gets this far (since 2026-12-19 the whole namespace): the three client entries reject it before any row exists, all with `CoreError::Invalid` — the direct backend at its own entry (`DirectBackend::add` — the path REST save takes), before extraction and confidence judging, so a rejected write never spends a model call; MCP in the tool layer before any backend is reached, so both forms answer `invalid_params`; and the upsert-by-source entry. The domain choke point `MemoryService::add` / `update` keeps guarding the two proposal families only (the dream passes land the other families through it): `add` rejects a reserved proposal pointer before the ledger write, `update` rejects one the old row did not already carry.
````


第 26 处 —— 文件：`docs/architecture.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
`sources` 里带保留提案指针（`lt:edit:` / `lt:deprecate:`）的写入走不到这里：所有写面汇于的 `MemoryService::add` 在落库前就拒，`MemoryService::update` 拒旧值里没有的保留指针（`CoreError::Invalid`，2026-12-19 起）；direct 后端在自己的入口（`DirectBackend::add`——REST save 走的就是这里）再判一次，先于抽取与置信度判定，被拒的写入不花模型调用；MCP 在调后端之前用同一对函数在工具层判，两形态同答 `invalid_params`。
````

````md
`sources` 里以 `lt:` 指针命名空间打头的条目，这样的写入走不到这里（2026-12-19 起整个命名空间）：三个客户端入口在行存在之前就拒，一律 `CoreError::Invalid`——direct 后端在自己的入口（`DirectBackend::add`——REST save 走的就是这里），先于抽取与置信度判定，被拒的写入不花模型调用；MCP 在调后端之前在工具层判，两形态同答 `invalid_params`；upsert-by-source 入口同样。领域咽口 `MemoryService::add` / `update` 仍只守提案两族（dream 各 pass 经它落其余族）：`add` 在落库前拒保留的提案指针，`update` 拒旧值里没有的。
````


第 27 处 —— 文件：`docs/architecture.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
- At most one open proposal per target (edit/deprecate alike); audit events
````

````md
- At most one open proposal per target in the target's scope (edit/deprecate alike; since 2026-12-19 the mutex query and the 409's `existing_proposal_id` count only a pending proposal row that shares the target's scope — a cross-scope row — forged before the guards, or a legitimate one whose target was moved to another scope afterwards — neither holds the mutex nor is named); audit events
````


第 28 处 —— 文件：`docs/architecture.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
- 每目标同时至多一条 open 提案（edit/deprecate 不分）；审计事件
````

````md
- 每目标同时至多一条 open 提案，且在目标所在 scope（edit/deprecate 不分；2026-12-19 起互斥查询与 409 的 `existing_proposal_id` 只认与目标同 scope 的 pending 提案行——跨 scope 的行——守卫之前造出的伪造行，或目标事后被迁了 scope 的合法提案行——既不占互斥、也不被点名）；审计事件
````


第 29 处 —— 文件：`docs/architecture.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
- **forged proposal rows that predate the write-face guard**: until 2026-12-19 the write faces accepted a client-supplied `sources` entry starting with `lt:edit:` / `lt:deprecate:`, so a row pointing at any id could be created in any scope the caller could write to. Those rows stay in the ledger untouched (no data migration): they cannot rewrite another scope's memory — the apply transaction's same-scope guard answers 422 — but three side effects remain, by form. A pending one (made through save or `memory_add`) sits in its owner's review queue and holds the one-open-proposal mutex on its target; the mutex query does not look at scope, so a cross-scope row blocks legitimate proposals in the target's scope until the forger's scope admin archives it (or the forger flips it to conflict, which frees the mutex). One created active (upsert-by-source lands active by default) holds no mutex but is searchable. For every form, the `proposal_target_pinned` backfill (single GET and list) reads the target regardless of scope and row status — one bit, not removed by archiving the row. The read paths and an inspection pass are on the follow-up list.
````

````md
- **forged proposal rows that predate the write-face guards**: until 2026-12-19 the write faces accepted a client-supplied `sources` entry starting with `lt:edit:` / `lt:deprecate:`, so a row pointing at any id could be created in any scope the caller could write to. Those rows stay in the ledger untouched (no data migration, no bulk rejection): they cannot rewrite another scope's memory — the apply transaction's same-scope guard answers 422 — and since the same day their read paths are scope-bound too. The one-open-proposal mutex and the 409's `existing_proposal_id` count only a pending proposal row in the target's scope, so a cross-scope row no longer blocks legitimate proposals on its target; the `proposal_target_pinned` backfill (single GET and list alike) reads `false` when the target row is not in the proposal row's scope, so the one bit about someone else's row no longer leaks. The one effect left is that a pending forged row sits in its owner's review queue — the queue is that row's own list, and the admin of its scope archives it to clear it; a forged row created active through upsert (upsert-by-source lands active by default) holds no mutex and stays searchable like any of its owner's rows. An inspection pass over the stock is not built (follow-up list).
````


第 30 处 —— 文件：`docs/architecture.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
- **写面守卫之前的伪造提案行**：2026-12-19 之前写面接受客户端自带的 `sources` 条目，以 `lt:edit:` / `lt:deprecate:` 打头即可在调用方有写权的任意 scope 里造出指向任意 id 的行。这些行留在底账里不动（不做数据迁移）：改不了别的 scope 的记忆（apply 事务的同 scope 守卫答 422），但三种旁效按形态还在。pending 形态的（经 save 或 `memory_add` 造出）留在属主的待审队列里、占着目标行上的单开互斥——互斥查询不看 scope，跨 scope 的伪造行会一直堵住目标所在 scope 的合法提案，直到伪造行所在 scope 的 admin 归档它（或伪造者自己把它翻成 conflict——翻完不再占互斥）；经 upsert-by-source 造出的 active 形态（缺省落 active）不占互斥，但可检索。无论哪种形态，`proposal_target_pinned` 回填（单条与列表）都为它读目标、不看 scope 也不看行状态——1 bit，归档该行也消不掉。读路径修复与存量巡检记在后续账。
````

````md
- **写面守卫之前的伪造提案行**：2026-12-19 之前写面接受客户端自带的 `sources` 条目，以 `lt:edit:` / `lt:deprecate:` 打头即可在调用方有写权的任意 scope 里造出指向任意 id 的行。这些行留在底账里不动（不做数据迁移、不批量驳回）：改不了别的 scope 的记忆（apply 事务的同 scope 守卫答 422），且同日起读路径也按 scope 判。单开互斥与 409 的 `existing_proposal_id` 只认目标所在 scope 的 pending 提案行——跨 scope 的伪造行不再堵住目标所在 scope 的合法提案；`proposal_target_pinned` 回填（单条与列表同口径）在目标行不在提案行所在 scope 时读作 `false`——不为他人的行泄露那 1 bit。只剩一种效应：pending 形态的伪造行留在属主的待审队列里——队列就是它的清单，该 scope 的 admin 归档即清；经 upsert-by-source 造出的 active 形态（缺省落 active）不占互斥，像属主的任何一行一样可检索。存量巡检命令没有做（记后续账）。
````


第 31 处 —— 文件：`docs/architecture.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
- **the other `lt:` pointer families are writable and trusted by prefix outside the proposal surface**: only `lt:edit:` / `lt:deprecate:` are rejected by the write faces (2026-12-19). The other families (`lt:t:`, `lt:e:`, `lt:promote:`, `lt:generalize:`, `lt:profile:` …) can be supplied by any client, and the dream / compliance consumers below key on the prefix without looking at scope.
````

````md
- **stock `lt:` pointer rows are still trusted by prefix outside the proposal surface**: since 2026-12-19 the write faces reject every entry starting with `lt:` — the whole namespace, a bare prefix, an unknown family and a nested prefix included; save, `memory_add` in both forms and upsert-by-source, each at its client entry — while the domain choke point (`MemoryService::add` / `update`) keeps guarding the proposal families only, because the dream passes land the other families through it. A client can therefore no longer forge a row of the other families (`lt:t:`, `lt:e:`, `lt:promote:`, `lt:generalize:`, `lt:profile:` …); rows forged before that day stay in the ledger, and the dream / compliance consumers below still key on the prefix without looking at scope, so for those stock rows the effects stand.
````


第 32 处 —— 文件：`docs/architecture.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
- **提案面之外，其余 `lt:` 指针族客户端可写、且被按前缀信任**：写面只拒 `lt:edit:` / `lt:deprecate:`（2026-12-19）。其余族（`lt:t:`、`lt:e:`、`lt:promote:`、`lt:generalize:`、`lt:profile:` 等）任何客户端都能带，下面这些 dream / 合规面的消费位按前缀判定、不看 scope。
````

````md
- **提案面之外，存量的 `lt:` 指针行仍被按前缀信任**：2026-12-19 起写面拒一切以 `lt:` 打头的条目——整个命名空间，含裸前缀、未知族与嵌套前缀；save、两形态的 `memory_add` 与 upsert-by-source 各在客户端入口判，领域咽口（`MemoryService::add` / `update`）仍只守提案两族——dream 各 pass 经它落其余族。所以客户端再也造不出其余族（`lt:t:`、`lt:e:`、`lt:promote:`、`lt:generalize:`、`lt:profile:` 等）的伪造行；那天之前造的留在底账里，下面这些 dream / 合规面的消费位仍按前缀判定、不看 scope，对这些存量行效应仍在。
````


第 33 处 —— 文件：`docs/architecture.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
`source_view`'s read-back for the memory pointer families reads the pointed row before the tool layer's per-row read check (the gateway form goes through the same serve route) — content is blocked, but the pointed row's `last_accessed_at` is touched.
````

````md
`source_view`'s read-back for the memory pointer families no longer touches the pointed row ahead of the read check (since 2026-12-19 the direct form reads back quietly and the tool layer judges each entry on its own `scope` first; the gateway form is covered by the REST single-row GET's change) — closed for stock rows too.
````


第 34 处 —— 文件：`docs/architecture.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
`source_view` 对记忆指针族的回表先于工具层的逐条读权门取被指向的行（网关形态走的 serve 路由同样先读后判）——内容被拦下，但被指向行的 `last_accessed_at` 被触了一次。
````

````md
`source_view` 对记忆指针族的回表不再先于读权门触被指向的行（2026-12-19 起直连形态回表走静默读，工具层先按条目自带的 `scope` 逐条判；网关形态由 REST 单条 GET 的改动覆盖）——对存量行也已收。
````


第 35 处 —— 文件：`docs/architecture.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
Forging a pointer therefore reaches across scopes — archiving or suppressing another user's row, turning a forged row into their profile entry or stalling their profile round, keeping their transcripts past retention. By item it needs the target's memory id, the user name, or the session id, and a write right on some scope (an id in another user's personal scope cannot be read through the API, so it has to come from a scope the forger can read, or from elsewhere). Pre-existing; the pointer-guard batch neither introduced nor closed it. Owner-scoped probes (the encode dedup precedent) and a ruling on reserving the whole `lt:` family at the write faces are on the follow-up list.
````

````md
Of these effects the `source_view` one is closed; the others stand for stock rows — a pointer forged before that day still archives or suppresses another user's row, turns a forged row into their profile entry or stalls their profile round, keeps their transcripts past retention. By item it needs the target's memory id, the user name, or the session id, and a write right on some scope (an id in another user's personal scope cannot be read through the API, so it has to come from a scope the forger can read, or from elsewhere). Pre-existing. Reserving the whole `lt:` family at the write faces landed on 2026-12-19 — a new forged row is no longer reachable, so only stock rows keep these effects; owner-scoped probes at the consumers above (the encode dedup precedent), the profile round's abort on a single `?`, and tightening SQLite's retention exemption to the `lt:t:` prefix are the next batch — not done here.
````


第 36 处 —— 文件：`docs/architecture.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
所以伪造一个指针能跨 scope 生效——归档或压制他人的行、把伪造行变成他人的画像件或卡住他人的画像轮、让他人的转录超期保留。按条目看，前提是目标的记忆 id、用户名或 session id，加上在某个 scope 上有写权（他人个人库里的 id 经 API 读不到，只能来自伪造者读得到的 scope 或别的途径）。基线既有；写面拒绝保留指针这一批既没有引入、也没有收它。处置（探测位加属主过滤——encode 判重的先例；以及写面是否整族保留 `lt:` 的裁定）记在后续账。
````

````md
这些效应里 `source_view` 这一项已收，其余几项对存量行仍在——那天之前伪造的指针仍能归档或压制他人的行、把伪造行变成他人的画像件或卡住他人的画像轮、让他人的转录超期保留。按条目看，前提是目标的记忆 id、用户名或 session id，加上在某个 scope 上有写权（他人个人库里的 id 经 API 读不到，只能来自伪造者读得到的 scope 或别的途径）。基线既有。写面整族保留 `lt:` 已于 2026-12-19 落地——新造的伪造行已不可达，只剩存量行带着这些效应；上面这些消费位加属主过滤（encode 判重的先例）、画像轮的单 `?` 中止、SQLite 保留期豁免收紧到 `lt:t:` 前缀是下一批——本批没有做。
````


第 37 处 —— 文件：`docs/architecture.md`——找到下面这段锚点（须恰出现一次），在它**之前**插入下面的文本：

````md

- **Failed-login throttle** (§4.2):
````

````md

- **`source_view` drill-down recency narrows for two identities**: since 2026-12-19 the direct form's read-back of the memory pointer family is a quiet read, and a super-admin's or a no-identity session's drill-down no longer touches the pointed row's `last_accessed_at` (it used to — those sessions skip the tool layer's per-entry check and so no longer read the pointed row aloud at all). A normal user's permitted drill-down still counts as one access on the pointed row; the gateway form is unchanged (its read-back goes through REST `GET /api/memories/{id}`). A read side effect only, recorded as it is.
- **the tool layer's holding-row precheck on the direct form still reads before it judges**: `ensure_identity_row` (shared by several tools — the by-id precheck of `source_view` / `memory_edit` / `memory_deprecate` / `reminder_ack`) fetches the row through `backend.get` and judges the role on the row's scope afterwards, and on the direct form `backend.get` is a read that feeds `last_accessed_at` — a request without read rights still touches the holding row's recency (§4.4). Not changed on 2026-12-19: the backend contract (`MemoryBackend`) has no quiet read, so adding one belongs to a batch of its own; the gateway form is covered by the REST single-row GET's change (the `source_view` drill-down itself is covered — the item above).
````


第 38 处 —— 文件：`docs/architecture.zh-CN.md`——找到下面这段锚点（须恰出现一次），在它**之前**插入下面的文本：

````md

- **失败登录限流**（§4.2）：
````

````md

- **`source_view` 下钻的 recency 对两类身份收窄**：2026-12-19 起直连形态对记忆指针族的回表走静默读，超管与无身份会话的下钻不再触被指向行的 `last_accessed_at`（此前会触——这两类身份不进工具层的逐条判权，也就不再回表响读被指向行）。有读权的普通用户下钻仍算被指向行一次访问；网关形态不变（回表仍经 REST `GET /api/memories/{id}`）。只读旁效，如实记档。
- **工具层持有行预检在直连形态仍是「先取行、后判权」**：`ensure_identity_row`（多个工具共用——`source_view` / `memory_edit` / `memory_deprecate` / `reminder_ack` 的按 id 预检）先经 `backend.get` 取行、再对行所在 scope 判角色，而直连形态的 `backend.get` 是触 `last_accessed_at` 的响读——无读权的请求仍会触持有行的 recency（§4.4）。2026-12-19 这一批没有改：后端契约（`MemoryBackend`）没有静默读口，加口另批处理；网关形态由 REST 单条 GET 的改动覆盖（`source_view` 的下钻本身已收——见上一条）。
````


第 39 处 —— 文件：`docs/frozen-contracts.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
15. **Announced wire tightening on the write faces** (2026-12-19, the write-face pointer guard batch): a write whose `sources` carries a reserved proposal pointer — an entry starting with `lt:edit:` or `lt:deprecate:`, the bare prefix and a nested prefix included — is rejected instead of being written (it used to land pending through save and `memory_add`, and active — or merged into the existing row — through upsert-by-source). REST save and upsert-by-source answer `400`, MCP `memory_add` (both forms) answers `invalid_params` — the check is made in the tool layer, so the `lingtai local` gateway does not turn it into the `internal_error` it gives an upstream rejection; the message names the offending entry and nothing is written. upsert-by-source rejects at the entry, before its existence probe. PATCH is unaffected (it reuses the row's existing `sources`). The proposal auto-review is unaffected: proposal rows are born only through `propose_*`. A forged row that predates this item stays in the ledger untouched: approval is still rejected by item 14's same-scope guard (422), but its other side effects remain (a pending one stays in its owner's review queue and holds the one-open-proposal mutex on its target across scopes; one created active through upsert is searchable; for both the `proposal_target_pinned` backfill still reads the target).
````

````md
15. **Announced wire tightening on the write faces** (2026-12-19, the write-face pointer guard batch; the same day's widening from the two proposal families to the whole `lt:` namespace is item 16): a write whose `sources` carries a reserved pointer — an entry starting with `lt:`, the bare prefix and a nested prefix included — is rejected instead of being written (it used to land pending through save and `memory_add`, and active — or merged into the existing row — through upsert-by-source). REST save and upsert-by-source answer `400`, MCP `memory_add` (both forms) answers `invalid_params` — the check is made in the tool layer, so the `lingtai local` gateway does not turn it into the `internal_error` it gives an upstream rejection; the message names the offending entry and nothing is written. upsert-by-source rejects at the entry, before its existence probe. PATCH is unaffected (it reuses the row's existing `sources`). The proposal auto-review is unaffected: proposal rows are born only through `propose_*`. A forged row that predates these items stays in the ledger untouched: approval is still rejected by item 14's same-scope guard (422), and since item 16 its read paths are scope-bound too — the one-open-proposal mutex and the `proposal_target_pinned` backfill no longer reach across scopes for it; what remains is its place in its owner's review queue.
16. **The `lt:` namespace reserved whole — three announced wire changes and several shape-unchanged behaviour changes** (2026-12-19, the `lt:` namespace guard batch): (a) item 15's tightening widens from the two proposal families to the whole `lt:` pointer namespace — a `sources` entry (REST save, MCP `memory_add` in both forms) or a `source` (upsert-by-source) starting with `lt:` answers `400` / `invalid_params` and nothing is written; a bare `lt:`, an unknown family and a nested prefix are rejected the same way, the check is a case-sensitive prefix match (`LT:` is an ordinary entry, and so is an entry carrying `lt:` in the middle), the message reads `sources entry uses a reserved pointer prefix (the lt: namespace is system-owned): {entry}`, and on MCP it is made in the tool layer, so the `lingtai local` gateway answers `invalid_params` as well. The namespace is system-owned — its rows come only from capture, the dream passes and `propose_*`; the domain choke point (`MemoryService::add` / `update`) keeps guarding the proposal families only, because the dream passes land the other families through it. Unchanged by it: PATCH adds no pointer (it reuses the row's `sources`), `lingtai memory import` writes `import:` keys only (a mirror entry's original `sources` are not sent), and `propose_*` and the dream passes land pointer rows as before. (b) upsert-by-source answers `400` when `source` is blank after trimming (``parameter `source` must not be empty``) — a blank prefix used to match the whole library; its existence probe is a quiet read from here on (a row that merely shares the prefix is no longer touched). (c) `source_view`'s `kind:"memory"` entries gain the additive key `scope` (the pointed row's scope; present only when the pointed row is in the store — an older wire without the key is unaffected). Behaviour change with an unchanged shape: on the direct `/mcp` form a super-admin's or a no-identity session's `source_view` drill-down no longer touches the pointed row's `last_accessed_at` (it used to) — the read-back is a quiet read and those sessions skip the per-entry check, so they no longer read the pointed row aloud; a normal user's permitted drill-down still counts as one access on the pointed row, a denied one touches nothing, and the gateway form is unchanged (its read-back goes through REST `GET /api/memories/{id}`). Also shape unchanged: a forged proposal row that predates item 15 no longer reaches across scopes on the read paths — the one-open-proposal mutex and the 409's `existing_proposal_id` count only a pending proposal in the target's scope, and `proposal_target_pinned` (single GET and list) reads `false` for a target in another scope; and the REST single-row GET's default branch now judges the read right before it reads a row aloud (a denied request touches no `last_accessed_at`; the 404 / 403 order and the success response are unchanged). No data is migrated: stock forged rows stay in the ledger, and the only effect left is a pending one's place in its owner's review queue (the admin of that scope archives it).
````


第 40 处 —— 文件：`docs/frozen-contracts.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
15. **写面的预告性收紧**（2026-12-19，写面拒绝保留的提案指针批）：`sources` 带保留提案指针的写入——以 `lt:edit:` 或 `lt:deprecate:` 打头的条目，含裸前缀与嵌套前缀——由「落库」改为拒绝（此前经 save 与 `memory_add` 落 pending，经 upsert-by-source 落 active 或并入既有行）。REST save 与 upsert-by-source 答 `400`，MCP `memory_add`（两形态）答 `invalid_params`——判定在工具层，`lingtai local` 网关不会像对上游拒绝那样把它包成 `internal_error`；文案点名该条目，零写入。upsert-by-source 在入口即拒，先于判存探测。PATCH 不受影响（沿用行上既有的 `sources`）。提案自动审不受影响：提案行只经 `propose_*` 出生。本条之前落库的伪造行留在底账里不动：批准时仍被第 14 条的同 scope 守卫拒（422），但其余旁效还在（pending 形态的留在属主待审队列里、跨 scope 占着目标行上的单开互斥；经 upsert 造出的 active 形态可检索；两种形态的 `proposal_target_pinned` 回填都仍会为它读目标）。
````

````md
15. **写面的预告性收紧**（2026-12-19，写面拒绝保留的提案指针批；同日由提案两族扩到整个 `lt:` 命名空间，见第 16 条）：`sources` 带保留指针的写入——以 `lt:` 打头的条目，含裸前缀与嵌套前缀——由「落库」改为拒绝（此前经 save 与 `memory_add` 落 pending，经 upsert-by-source 落 active 或并入既有行）。REST save 与 upsert-by-source 答 `400`，MCP `memory_add`（两形态）答 `invalid_params`——判定在工具层，`lingtai local` 网关不会像对上游拒绝那样把它包成 `internal_error`；文案点名该条目，零写入。upsert-by-source 在入口即拒，先于判存探测。PATCH 不受影响（沿用行上既有的 `sources`）。提案自动审不受影响：提案行只经 `propose_*` 出生。第 15 条之前落库的伪造行留在底账里不动：批准时仍被第 14 条的同 scope 守卫拒（422），且自第 16 条起读路径也按 scope 判——单开互斥与 `proposal_target_pinned` 回填都不再为它跨 scope 生效；剩下的只有它在本属主待审队列里的位置。
16. **`lt:` 命名空间整族保留——三处通告式 wire 变化与若干处形状不变的行为变化**（2026-12-19，写面保留 `lt:` 命名空间批）：（a）第 15 条的收紧由提案两族扩到整个 `lt:` 指针命名空间——`sources` 条目（REST save、两形态的 MCP `memory_add`）或 `source`（upsert-by-source）以 `lt:` 打头即答 `400` / `invalid_params`、零写入；裸 `lt:`、未知族与嵌套前缀同样被拒，判定是区分大小写的前缀匹配（`LT:` 是普通条目，条目中部带 `lt:` 的也是），文案为 `sources entry uses a reserved pointer prefix (the lt: namespace is system-owned): {entry}`，MCP 的判定在工具层，所以 `lingtai local` 网关同样答 `invalid_params`。命名空间系统专属——它的行只出自 capture、dream 各 pass 与 `propose_*`；领域咽口（`MemoryService::add` / `update`）仍只守提案两族，因为 dream 各 pass 经它落其余族。不随之变的：PATCH 不新增指针（沿用行上既有的 `sources`）、`lingtai memory import` 只写 `import:` 键（镜像条目原有的 `sources` 不上送）、`propose_*` 与 dream 各 pass 照常落指针行。（b）upsert-by-source 的 `source` 去空白后为空答 `400`（``parameter `source` must not be empty``）——空白前缀此前会命中全库；它的判存探测自此走静默查询（只是前缀相同的行不再被触）。（c）`source_view` 的 `kind:"memory"` 条目多一个 additive 键 `scope`（被指向行的 scope；仅被指向行在场时携带——旧 wire 缺键不受影响）。形状不变的行为变化：直连 `/mcp` 形态下超管与无身份会话的 `source_view` 下钻不再触被指向行的 `last_accessed_at`（此前会触）——回表走静默读，这两类身份又不进逐条判权，所以不再回表响读被指向行；有读权的普通用户下钻仍算被指向行一次访问，被拒的下钻什么都不触，网关形态不变（回表仍经 REST `GET /api/memories/{id}`）。同样形状不变的还有：第 15 条之前落库的伪造提案行在读路径上不再跨 scope 生效——单开互斥与 409 的 `existing_proposal_id` 只认目标所在 scope 的 pending 提案，`proposal_target_pinned`（单条与列表）对别的 scope 里的目标读作 `false`；REST 单条 GET 的缺省分支自此先判读权、通过才响读（被拒的请求不触任何行的 `last_accessed_at`；404 / 403 次序与成功应答不变）。不做数据迁移：存量伪造行留在底账里，只剩 pending 形态在本属主待审队列里的位置这一种效应（该 scope 的 admin 归档即清）。
````


第 41 处 —— 文件：`docs/deployment.md`——找到下面这段锚点（须恰出现一次），在它**之后**插入下面的文本：

````md
No data is migrated: forged rows that predate the upgrade stay in the ledger and are still blocked on approval (422).
````

````md

- **Upgrade note — 2026-12-19, the `lt:` namespace guard batch**: no config key, tool name, parameter, or event kind changed, nothing fails at startup, and nothing is migrated (the recorded exception: [frozen-contracts.md](frozen-contracts.md) item 16). Two kinds of request start answering `400`: a write-face request carrying an `lt:` entry — REST save and upsert-by-source; MCP `memory_add` in both forms answers `invalid_params` — and an upsert-by-source whose `source` is blank (``parameter `source` must not be empty``). Only a client bug or a forgery attempt sends one: the `lt:` namespace is system-owned (capture, the dream passes, `propose_*`), proposals go through `memory_edit` / `memory_deprecate` or the REST proposal routes, and `lingtai memory import` writes `import:` keys only. One accepted loss: stock rows whose sources carry `lt:file:` (left by the retired `watch` sync, which has no producer any more) can no longer be upserted by key — nothing produces them. A client that relied on sending an `lt:` entry must switch its key. Additive and otherwise harmless: `source_view`'s memory entries carry a `scope` key, and upsert-by-source's existence probe is a quiet read (a row that merely shares the prefix is no longer touched).
````


第 42 处 —— 文件：`docs/deployment.zh-CN.md`——找到下面这段锚点（须恰出现一次），在它**之后**插入下面的文本：

````md
不做数据迁移：升级之前落库的伪造行留在底账里，批准时仍被拒（422）。
````

````md

- **升级须知——2026-12-19，写面保留 `lt:` 指针命名空间批**：没有增删配置键、工具名、参数与事件种类，启动不会失败，也不做数据迁移（破例记档见 [frozen-contracts.zh-CN.md](frozen-contracts.zh-CN.md) 第 16 条）。两类请求开始答 `400`：带 `lt:` 条目的写面请求——REST save 与 upsert-by-source；两形态的 MCP `memory_add` 答 `invalid_params`——以及 `source` 空白的 upsert-by-source（``parameter `source` must not be empty``）。只有客户端 bug 或伪造尝试才会送这种请求：`lt:` 命名空间系统专属（capture、dream 各 pass、`propose_*`），提案走 `memory_edit` / `memory_deprecate` 或 REST 的提案路由，`lingtai memory import` 只写 `import:` 键。一处接受的损失：sources 带 `lt:file:` 的存量行（已退役的 `watch` 同步留下的，现已无生产者）不能再按键 upsert——本来就没有东西生产它们。依赖「送 `lt:` 条目」用法的客户端须换键。additive、其余无害：`source_view` 的 memory 条目多一个 `scope` 键；upsert-by-source 的判存探测走静默查询（只是前缀相同的行不再被触）。
````


第 43 处 —— 文件：`CLAUDE.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
写面拒绝保留的提案指针（`sources` 以 `lt:edit:` / `lt:deprecate:` 打头的写入答 400 / `invalid_params`——提案行只经 `propose_*` 出生）
````

````md
写面整族保留 `lt:` 指针命名空间（`sources` / `source` 以 `lt:` 打头的写入答 400 / `invalid_params`，按前缀判、区分大小写——提案行只经 `propose_*` 出生由领域层守，`lt:` 条目不来自客户端由三个客户端入口守）
````


第 44 处 —— 文件：`docs/configuration.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
A write whose `sources` carries a reserved proposal pointer (`lt:edit:` / `lt:deprecate:`) never reaches this policy: the write faces reject it before the row exists (`400` / `invalid_params`; the only automatic apply of a proposal is the proposal auto-review, which carries the pin precondition).
````

````md
A write whose `sources` carries an entry starting with the `lt:` pointer namespace never reaches this policy: the write faces reject it before the row exists (`400` / `invalid_params`; the only automatic apply of a proposal is the proposal auto-review, which carries the pin precondition).
````


第 45 处 —— 文件：`docs/configuration.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
`sources` 带保留提案指针（`lt:edit:` / `lt:deprecate:`）的写入到不了这道策略——写面在落库前就拒（`400` / `invalid_params`；提案的自动应用只有提案自动审一条路，且带置顶前置条件）。
````

````md
`sources` 里以 `lt:` 指针命名空间打头的条目，这样的写入到不了这道策略——写面在落库前就拒（`400` / `invalid_params`；提案的自动应用只有提案自动审一条路，且带置顶前置条件）。
````


Run:

```bash
node /tmp/lt-n6-ctrl/n6/apply.js <检出> 5.1 &&
node /tmp/lt-n6-ctrl/n6/apply.js <检出> 5.1 --write
```

Expected: 干跑 45 处全部通过；落盘后 `rtk proxy git -C <检出> diff --stat` 恰 11 个文档文件（docs/ 两语 + CLAUDE.md），无代码文件；`grep -n 'reserved proposal pointer' docs/api.md docs/api.zh-CN.md CLAUDE.md` 零命中，architecture / deployment / frozen-contracts 里只剩仍成立的表述（§7.3 领域咽口守提案两族、§8.2 的括注、批 N 五级的升级须知与 frozen-contracts 第 14 条对第 15 条的引用）。

```bash
git -C <检出> add docs/api.md docs/api.zh-CN.md docs/architecture.md docs/architecture.zh-CN.md docs/frozen-contracts.md docs/frozen-contracts.zh-CN.md docs/deployment.md docs/deployment.zh-CN.md CLAUDE.md docs/configuration.md docs/configuration.zh-CN.md
git -C <检出> commit -F /tmp/lt-n6-ctrl/msg-5.txt
rtk proxy git -C <检出> log --oneline -1 | cut -c1-80
rtk proxy git -C <检出> status --short
```

提交信息见附录 A 的第 5 条；提交后核对：分支是 `lt-namespace-guard`、父提交是上一步的提交、status 干净。

### Task 6：终审修复波次：`source_view` 先全判后全触、单条 GET 响读后复判、upsert 三臂的 recency 用例、文档对码

**Files:**
- Modify: `crates/lingtai-mcp/src/lib.rs`（`source_view` 的下钻前置抽成 `permitted_pointees`：先全判、后逐行响读；缺 scope 的 memory 条目不放行）
- Test: `crates/lingtai-mcp/src/lib_tests.rs`（+2 条：多指针行被拒不触任何被指向行；带 id 缺 scope 的条目被拒）
- Test: `crates/lingtai-server/tests/serve.rs`（+1 条：配了 embedder 时只有重嵌的两臂触 recency）
- Modify: `crates/lingtai-server/src/api/memories.rs`（单条 GET 响读后按现 scope 复判；upsert 更新臂删并入死分支；路由注释收三行）
- Modify: `crates/lingtai-memory/src/service.rs`、`crates/lingtai-mcp/src/direct.rs`、`crates/lingtai-mcp/src/source_view.rs`（注释随动；`source_view.rs` 两处 rustdoc 的直连取行改静默读——复审尾项）
- Modify: `docs/api.md`、`docs/api.zh-CN.md`、`docs/architecture.md`、`docs/architecture.zh-CN.md`、`docs/frozen-contracts.md`、`docs/frozen-contracts.zh-CN.md`、`docs/deployment.md`、`docs/deployment.zh-CN.md`（两语成对）

**Interfaces:**
- Consumes:
  - 既有：`authorize_row(&guard, id, scope, Role::Reader) -> Result<(), ErrorData>`、`guard.denied(&scope, Role)`
- Produces:
  - `fn permitted_pointees(guard: &ScopeGuard, entries: &[SourceEntry]) -> Result<Vec<String>, ErrorData>`（crate 私有）
  - 语义：直连形态的 `source_view` 对非特权身份先判完全部 memory 条目再响读——被拒的下钻不触任何被指向行；带 id 缺 scope 的条目答 `internal_error`（不放行）

- [ ] **Step 6.1：先写用例：两条 `source_view` 单元用例（此步在 mcp lib 上是红——`permitted_pointees` 尚不存在）与一条带 embedder 的 upsert 用例（如实钉住现状，落地即绿）**

共 2 处：

第 1 处 —— 文件：`crates/lingtai-mcp/src/lib_tests.rs`——找到下面这段锚点（须恰出现一次），在它**之后**插入下面的文本：

````rust
            assert_eq!(
                last_accessed(&lt, &alice_mem.id).await,
                None,
                "{who}：下钻不触被指向行 last_accessed_at"
            );
        }
    }
````

````rust

    /// 多指针行被整体拒绝时不触任何被指向行：条目先全判、后逐行响读——排在
    /// 被拒条目前面、本就可读的那一行也不触（「判一条触一条」会先触它）。
    #[tokio::test]
    async fn source_view_denied_drilldown_touches_no_pointee_of_a_multi_pointer_row() {
        let (srv, lt, _dir) = server().await;
        let bob = id("bob", false);
        let own = seed(&lt, "personal:bob", "bob 自己的原件。", vec![]).await;
        let alice_mem = seed(&lt, "personal:alice", "alice 的记忆原文。", vec![]).await;
        let crafted = seed(
            &lt,
            "personal:bob",
            "本人行带本人指针与植入的他人指针。",
            vec![format!("lt:e:{}", own.id), format!("lt:e:{}", alice_mem.id)],
        )
        .await;
        assert_eq!(
            last_accessed(&lt, &own.id).await,
            None,
            "夹具自证：起初未触 recency"
        );

        assert_denied(
            srv.source_view(
                Parameters(SourceViewParams {
                    id: crafted.id.clone(),
                }),
                bob.clone(),
            )
            .await,
            "多指针行里的他人指针",
        );
        assert_eq!(
            last_accessed(&lt, &own.id).await,
            None,
            "被拒的下钻不触任何被指向行——包括排在前面、本就可读的那一行"
        );
        assert_eq!(last_accessed(&lt, &alice_mem.id).await, None);

        // 对照臂：只带本人指针的行放行，被指向行算一次访问
        let legit = seed(
            &lt,
            "personal:bob",
            "bob 自己的升格产物。",
            vec![format!("lt:e:{}", own.id)],
        )
        .await;
        srv.source_view(
            Parameters(SourceViewParams {
                id: legit.id.clone(),
            }),
            bob,
        )
        .await
        .unwrap()
        .0
        .expect("本人指针聚合");
        assert!(
            last_accessed(&lt, &own.id).await.is_some(),
            "放行的下钻触被指向行 recency"
        );
    }

    /// 下钻前置对「带 id 缺 scope」的 memory 条目不放行（fail-closed）：它不是
    /// 任何构造器的产物，但不判权的条目不得进应答；原件不在场的条目（两键都
    /// 不带）没有可判、可触的行，照常跳过。
    #[tokio::test]
    async fn source_view_memory_entry_without_scope_is_refused() {
        let (srv, lt, _dir) = server().await;
        let bob = id("bob", false);
        let guard = srv.access(&bob).await.unwrap();

        async fn entry_of(srv: &MemServer, m: &Memory) -> SourceEntry {
            let dto = srv.backend.get(&m.id).await.unwrap().expect("行在场");
            SourceEntry::memory(&format!("lt:e:{}", m.id), &dto)
        }
        let own = seed(&lt, "personal:bob", "bob 自己的原件。", vec![]).await;
        let alien = seed(&lt, "personal:alice", "alice 的记忆原文。", vec![]).await;
        let own_entry = entry_of(&srv, &own).await;
        let alien_entry = entry_of(&srv, &alien).await;
        let mut scopeless = own_entry.clone();
        scopeless.scope = None;

        // 完整条目：本人行放行并点名；他人行拒绝
        assert_eq!(
            permitted_pointees(&guard, &[own_entry]).unwrap(),
            vec![own.id.clone()]
        );
        assert!(
            permitted_pointees(&guard, &[alien_entry]).is_err(),
            "他人行拒绝"
        );
        // 原件不在场（memory_missing）：没有可判、可触的行
        let missing =
            SourceEntry::memory_missing("lt:e:01MISSING0000000000000", NOTE_MEMORY_MISSING);
        assert!(permitted_pointees(&guard, &[missing]).unwrap().is_empty());
        // 带 id 缺 scope：不放行
        let err = permitted_pointees(&guard, &[scopeless]).unwrap_err();
        assert_eq!(err.code, ErrorCode::INTERNAL_ERROR, "{err}");
    }

````


第 2 处 —— 文件：`crates/lingtai-server/tests/serve.rs`——找到下面这段锚点（须恰出现一次），在它**之后**插入下面的文本：

````rust
        assert_eq!(resp.status(), expect, "body: {body}");
    }
}
````

````rust

/// 判存探测不触 recency；配了 embedder 时只有重嵌的两臂（新建 / 更新）经
/// 响读刷新 last_accessed_at——内容相同与 stale 跳过两臂不重嵌、也不触。
#[tokio::test]
async fn upsert_by_source_touches_recency_only_where_it_reembeds() {
    let dir = DataDir::new();
    let server = MockServer::start().await;
    // 只有重嵌的两臂会打嵌入端点：更新臂一次、新建臂一次
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": [{"index": 0, "embedding": [0.1, 0.2]}]
        })))
        .expect(2)
        .mount(&server)
        .await;
    let (lt, app) = state_with_embedder(dir.path(), Some(embedder_for(&server.uri())));
    let m = upsert_seed(&lt, "file:memories/arms.md", "服务端正文").await;
    assert_eq!(
        last_accessed(&lt, &m.id).await,
        None,
        "夹具自证：播种不经读面"
    );

    // 内容相同 no-op：不重嵌、不触
    let v = push_upsert(&app, "file:memories/arms.md", "服务端正文", fresh_mtime()).await;
    assert_eq!(
        (v["created"].as_bool(), v["skipped_stale"].as_bool()),
        (Some(false), Some(false)),
        "{v}"
    );
    assert_eq!(last_accessed(&lt, &m.id).await, None, "no-op 臂不触");

    // stale 跳过：不重嵌、不触
    let v = push_upsert(&app, "file:memories/arms.md", "过时的推送正文", 1000.0).await;
    assert_eq!(v["skipped_stale"], true, "{v}");
    assert_eq!(last_accessed(&lt, &m.id).await, None, "stale 跳过臂不触");

    // 更新臂：落库后重嵌，重嵌是一次响读——现状如实
    let v = push_upsert(
        &app,
        "file:memories/arms.md",
        "第二版文件正文",
        fresh_mtime(),
    )
    .await;
    assert_eq!(
        (v["created"].as_bool(), v["skipped_stale"].as_bool()),
        (Some(false), Some(false)),
        "{v}"
    );
    assert!(
        last_accessed(&lt, &m.id).await.is_some(),
        "更新臂重嵌经响读，触该行 last_accessed_at"
    );

    // 新建臂同理：新行一落库就带上访问时刻
    let v = push_upsert(
        &app,
        "file:memories/arms-new.md",
        "另一份文件正文",
        fresh_mtime(),
    )
    .await;
    assert_eq!(v["created"], true, "{v}");
    assert!(
        last_accessed(&lt, v["id"].as_str().unwrap())
            .await
            .is_some(),
        "新建臂重嵌经响读"
    );
    server.verify().await;
}

/// upsert-by-source 的最小请求体（scope 同 upsert_seed），返回应答 JSON。
async fn push_upsert(
    app: &axum::Router,
    source: &str,
    body: &str,
    mtime: f64,
) -> serde_json::Value {
    let resp = post_json(
        app,
        "/api/memories/upsert-by-source",
        &format!(
            r#"{{"source":"{source}","title":"服务端标题","body":"{body}","type":"episodic","scope":"personal:hjx","tags":["auto-memory"],"mtime":{mtime}}}"#
        ),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    json_body(resp).await
}

/// 行的最近访问时刻（静默读，自身不触 recency）。
async fn last_accessed(lt: &Lingtai, id: &str) -> Option<String> {
    lt.store
        .get_memory_quiet(id)
        .await
        .unwrap()
        .expect("条目在场")
        .last_accessed_at
}

````


Run:

```bash
CARGO_TARGET_DIR=/private/tmp/lt-n6-target cargo test -p lingtai-server --test serve upsert_by_source_touches_recency_only
```

Expected: serve 用例 ok——现状即绿：no-op 与 stale 跳过两臂不触 `last_accessed_at`，更新臂与新建臂经重嵌的响读触（嵌入端点恰被打两次）。`cargo test -p lingtai-mcp --lib source_view` 此时编译失败（E0425：`permitted_pointees` 未定义）——预期的红，6.2 转绿。

- [ ] **Step 6.2：转绿：下钻前置抽成 `permitted_pointees`（先全判、后由调用方逐行响读；带 id 缺 scope 的条目不放行），工具层循环换用它**

共 2 处：

第 1 处 —— 文件：`crates/lingtai-mcp/src/lib.rs`——找到下面这段锚点（须恰出现一次），在它**之前**插入下面的文本：

````rust
// ---- 工具入参 schema（参数名即跨任务契约） ----
````

````rust
/// 非特权身份 `source_view` 的下钻前置：memory 条目先全判读权（按条目自带
/// 的 scope），返回放行条目指向的行 id——调用方拿到它之后才逐行响读（下钻
/// 算一次访问）。任一条无读权即整体拒绝，被指向的行一行都不触。
fn permitted_pointees(
    guard: &ScopeGuard,
    entries: &[SourceEntry],
) -> Result<Vec<String>, ErrorData> {
    let mut permitted = Vec::new();
    for e in entries {
        if e.kind != "memory" {
            continue;
        }
        match (e.id.as_deref(), e.scope.as_deref()) {
            (Some(tid), Some(scope)) => {
                authorize_row(guard, tid, scope, Role::Reader)?;
                permitted.push(tid.to_string());
            }
            // 原件不在场的条目（memory_missing）：没有可判、可触的行
            (None, None) => {}
            // 带 id 缺 scope 不是任何构造器的产物：不判权的条目不得进应答
            _ => {
                return Err(ErrorData::internal_error(
                    "source_view memory entry carries no scope; refusing to return it",
                    None,
                ));
            }
        }
    }
    Ok(permitted)
}

````


第 2 处 —— 文件：`crates/lingtai-mcp/src/lib.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
            // 记忆指针族条目逐条判读权（防 sources 手工植入他人指针后经聚合
            // 下钻泄漏）：按条目自带的 scope 判，通过才回表触该行 recency——
            // 下钻算被指向行一次访问，无读权的请求不触被指向行。
            for e in &r.sources {
                if e.kind != "memory" {
                    continue;
                }
                if let (Some(tid), Some(scope)) = (e.id.as_deref(), e.scope.as_deref()) {
                    authorize_row(&guard, tid, scope, Role::Reader)?;
                    self.backend.get(tid).await.map_err(err_data)?;
                }
            }
````

````rust
            // 记忆指针族条目先全判读权、后逐行响读（防 sources 手工植入他人
            // 指针后经聚合下钻泄漏）：按条目自带的 scope 判——下钻算被指向行
            // 一次访问，被拒的请求不触任何被指向行
            for tid in permitted_pointees(&guard, &r.sources)? {
                self.backend.get(&tid).await.map_err(err_data)?;
            }
````


Run:

```bash
CARGO_TARGET_DIR=/private/tmp/lt-n6-target cargo test -p lingtai-mcp
```

Expected: 全绿（lib 单测含新增两条 + direct / rest / smoke_stdio / handoffs / judge 五个集成测试二进制）。

- [ ] **Step 6.3：加固与随动：单条 GET 响读后按现 scope 复判（闭合静默读与响读之间的 scope 迁移窗口——无专属用例，窗口造不出）；upsert 更新臂删掉判存改精确命中以来的并入死分支；路由注释收三行；三处注释随动**

共 6 处：

第 1 处 —— 文件：`crates/lingtai-server/src/api/memories.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
/// GET /api/memories/{id}：按条目 scope 判 reader（不存在 404；403 只对
/// 在场条目出）。缺省分支先静默读、判 reader，通过后才 `lt.get` 触本行
/// recency；带提案指针的行在 DTO 上回填 `proposal_target_pinned`（目标
/// quiet 读，行不在或不在提案行的 scope 按 false——与列表面同语义）。
/// `?at=` 是 additive 的 as-of 历史读（quiet、不带回填），在 DTO 之上组装
/// `as_of` / `as_of_version`；空串 400、RFC3339 须带时区。键义见 docs/api.md。
````

````rust
/// GET /api/memories/{id}：按条目 scope 判 reader（不存在 404；403 只对在场
/// 条目出）；缺省分支静默读 → 判权 → 响读，提案行回填 `proposal_target_pinned`。
/// `?at=` 是 additive 的 as-of 历史读（quiet、不带回填）。键义见 docs/api.md。
````


第 2 处 —— 文件：`crates/lingtai-server/src/api/memories.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
                match st.lt.get(&id).await {
                    Ok(Some(m)) => {
                        let mut dto = to_dto(&m);
````

````rust
                match st.lt.get(&id).await {
                    Ok(Some(m)) => {
                        // 静默读与响读之间行被迁 scope：按响读到的现 scope 复判
                        if let Some(d) = guard.denied(&m.scope, Role::Reader) {
                            return d.rest();
                        }
                        let mut dto = to_dto(&m);
````


第 3 处 —— 文件：`crates/lingtai-server/src/api/memories.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
                let mut sources = old.sources.clone();
                if !sources.contains(&req.source) {
                    sources.push(req.source.clone());
                }
````

````rust
                // 判存按 source 精确命中才算既有行，sources 原样沿用
                let sources = old.sources.clone();
````


第 4 处 —— 文件：`crates/lingtai-memory/src/service.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
        // upsert 更新臂并入的 source 出自客户端，是现状唯一会动 sources 的
        // 编辑面；静默读旧值只为比对，不触行 recency
````

````rust
        // 调用方并入的提案指针若不在旧值里即拒——现状的编辑面（PATCH、upsert
        // 更新臂）都沿用旧 sources，这里是纵深；静默读旧值只为比对，不触行 recency
````


第 5 处 —— 文件：`crates/lingtai-mcp/src/direct.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
    /// / get_memory 透传的 store Err——进程内回溯的「基础设施失败」）折
````

````rust
    /// / get_memory_quiet 透传的 store Err——进程内回溯的「基础设施失败」）折
````


第 6 处 —— 文件：`crates/lingtai-mcp/src/direct.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
                // 非条目也非查询）。get_memory 本就不管 status（archived
                // 放行），无需额外改动。
````

````rust
                // 非条目也非查询）。静默读同样不管 status（archived 放行），
                // 无需额外改动。
````


Run:

```bash
CARGO_TARGET_DIR=/private/tmp/lt-n6-target cargo test -p lingtai-server --test proposals &&
CARGO_TARGET_DIR=/private/tmp/lt-n6-target cargo test -p lingtai-server --test serve upsert_by_source &&
CARGO_TARGET_DIR=/private/tmp/lt-n6-target cargo test -p lingtai-memory --test proposals
```

Expected: 全绿。复判那一句与死分支的删除都没有专属用例：前者是只有竞态窗口里才可达的加固，后者删的是恒不成立的分支（既有 upsert 用例覆盖 sources 不变）。

- [ ] **Step 6.4：提交代码与用例**

```bash
git -C <检出> add crates/lingtai-mcp/src/lib.rs crates/lingtai-mcp/src/lib_tests.rs crates/lingtai-server/tests/serve.rs crates/lingtai-server/src/api/memories.rs crates/lingtai-memory/src/service.rs crates/lingtai-mcp/src/direct.rs
git -C <检出> commit -F /tmp/lt-n6-ctrl/msg-6a.txt
rtk proxy git -C <检出> log --oneline -1 | cut -c1-80
rtk proxy git -C <检出> status --short
```

提交信息见附录 A 的第 6a 条；提交后核对：分支是 `lt-namespace-guard`、父提交是上一步的提交、status 干净。

- [ ] **Step 6.5：文档两语成对改句：I-1（upsert 只有探测静默——配了 embedder 时重嵌的两臂仍触 recency）、M-1（被拒的下钻什么都不触——直连形态先全判后响读；网关形态逐条先判后读）、I-2（已知边界补直连 `memory_get` 与 REST 三条写面）、M-3（upsert-by-source 的跨 scope 存在性应答）、M-10（混版本：旧网关把上游 400 包成 `internal_error`——实测）。任务 5 审查的两条 Minor（跨 scope 行的出身、第 16 条标题）由 `fix5.js` 就地改 5.1 的片段与文档**

共 14 处：

第 1 处 —— 文件：`docs/api.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
and neither does the existing row on any upsert path (the probe used to touch it on every call; the update arm rewrites content and is not an access; since 2026-12-19).
````

````md
and the probe itself no longer touches the existing row on any upsert path (it used to on every call; since 2026-12-19). One read side effect sits outside the probe: the create and update arms re-embed the row afterwards, and with an embedder configured that re-embed reads the row aloud, so those two arms still refresh its `last_accessed_at` (not in a deployment without an embedder); the unchanged and skipped-stale arms touch nothing either way.
````


第 2 处 —— 文件：`docs/api.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
，既有行在任何 upsert 路径上都不再被触（此前探测每次调用都触它；更新臂改写内容，不算一次访问；2026-12-19 起）。
````

````md
，判存探测本身在任何 upsert 路径上都不再触既有行（此前探测每次调用都触它；2026-12-19 起）。探测之外仍有一处读旁效：新建臂与更新臂落库后会重嵌，配了 embedder 时重嵌是一次响读——这两臂仍会刷新该行的 `last_accessed_at`（没配 embedder 的部署里不触）；内容相同 no-op 与 stale 跳过两臂什么都不触。
````


第 3 处 —— 文件：`docs/api.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
only a permitted request then reads the pointed row aloud — a drill-down counts as one access on the pointed row, a denied one touches nothing.
````

````md
only a permitted request then reads the pointed rows aloud — every entry is judged before any pointed row is read, a drill-down counts as one access on each pointed row, and a denied one touches nothing.
````


第 4 处 —— 文件：`docs/api.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
which touches the pointed row whenever the gateway's token may read it.
````

````md
which touches the pointed row whenever the gateway's token may read it (entry by entry — each is judged by REST before it is read, so when a later entry is denied, the entries before it may already count as an access).
````


第 5 处 —— 文件：`docs/api.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
通过后才回表响读被指向行——下钻算被指向行一次访问，被拒的下钻什么都不触。
````

````md
通过后才回表响读被指向行——先判完全部条目再响读，下钻算每个被指向行一次访问，被拒的下钻什么都不触。
````


第 6 处 —— 文件：`docs/api.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
网关 token 有读权即照触。
````

````md
网关 token 有读权即对该条照触（逐条先判后读——靠后的条目被拒时，排在它前面的条目可能已各算一次访问）。
````


第 7 处 —— 文件：`docs/frozen-contracts.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
a normal user's permitted drill-down still counts as one access on the pointed row, a denied one touches nothing, and the gateway form is unchanged
````

````md
a normal user's permitted drill-down still counts as one access on each pointed row, and a denied one touches nothing (every entry is judged before any pointed row is read aloud); the gateway form is unchanged
````


第 8 处 —— 文件：`docs/frozen-contracts.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
有读权的普通用户下钻仍算被指向行一次访问，被拒的下钻什么都不触，网关形态不变
````

````md
有读权的普通用户下钻仍算每个被指向行一次访问，被拒的下钻什么都不触（先判完全部条目才响读）；网关形态不变
````


第 9 处 —— 文件：`docs/architecture.md`——找到下面这段锚点（须恰出现一次），在它**之后**插入下面的文本：

````md
(the `source_view` drill-down itself is covered — the item above).
````

````md
- **two more places keep the same shape and are likewise unchanged**: on the direct form `memory_get` itself reads the row through `backend.get` and only then judges `reader` on it, so a request without read rights still touches the row it asked for (same reason as above — the backend contract has no quiet read; the gateway form goes through the REST single-row GET and is covered). On REST three write faces read aloud before the writer gate — `PATCH /api/memories/{id}` and the two proposal routes fetch the row with `lt.get` first — so a denied write request touches the target row's recency; the other by-id routes (status, reminder ack, versions, rollback) go through the quiet read.
````


第 10 处 —— 文件：`docs/architecture.zh-CN.md`——找到下面这段锚点（须恰出现一次），在它**之后**插入下面的文本：

````md
（`source_view` 的下钻本身已收——见上一条）。
````

````md
- **同形态还有两处，同样没有改**：直连形态的 `memory_get` 本身先经 `backend.get` 取行、再对它判 `reader`——无读权的取行请求仍会触它点名的那一行（原因同上，后端契约没有静默读口；网关形态经 REST 单条 GET，已被覆盖）；REST 侧三条写面先响读、后过 writer 门——`PATCH /api/memories/{id}` 与两条提案路由都先 `lt.get` 取行——被拒的写请求会触目标行的 recency；其余按 id 的路由（status、reminder ack、versions、rollback）都走静默读。
````


第 11 处 —— 文件：`docs/api.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
the two proposal routes, `POST /api/conflicts/{id}/resolve`).
````

````md
the two proposal routes, `POST /api/conflicts/{id}/resolve`). upsert-by-source has a face of its own: a key that hits an existing row in another scope while the caller lacks writer on the old scope answers `403`, where a new key answers `200` — so a writer can tell whether a `source` key exists in a library they cannot write.
````


第 12 处 —— 文件：`docs/api.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
两条提案路由、`POST /api/conflicts/{id}/resolve`）。
````

````md
两条提案路由、`POST /api/conflicts/{id}/resolve`）。upsert-by-source 另有一面：`source` 键命中别的 scope 里的既有行、而调用者对那个旧 scope 没有 writer 权时答 `403`，新键答 `200`——写者据此能分辨某个 `source` 键在它无权写的库里是否存在。
````


第 13 处 —— 文件：`docs/deployment.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
(a row that merely shares the prefix is no longer touched).
````

````md
(a row that merely shares the prefix is no longer touched). Mixed versions: an older `lingtai local` gateway still checks the two proposal families only and lets the other `lt:` families through to the new serve, whose `400` it wraps as MCP `internal_error` (`POST /api/memories failed: 400 Bad Request: …`) — the entry is still refused, only the error code is opaque; upgrade the gateways as well.
````


第 14 处 —— 文件：`docs/deployment.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
（只是前缀相同的行不再被触）。
````

````md
（只是前缀相同的行不再被触）。混版本：旧版 `lingtai local` 网关仍只认提案两族，其余 `lt:` 族会放过工具层、由新 serve 答 `400`，网关把它包成 MCP `internal_error`（`POST /api/memories failed: 400 Bad Request: …`）——条目照样被拒，只是错误码不透明；网关也一并升级。
````


- [ ] **Step 6.6：提交文档与计划**

```bash
git -C <检出> add docs/api.md docs/api.zh-CN.md docs/architecture.md docs/architecture.zh-CN.md docs/frozen-contracts.md docs/frozen-contracts.zh-CN.md docs/deployment.md docs/deployment.zh-CN.md docs/superpowers/plans/2026-12-19-lt-namespace-guard.md
git -C <检出> commit -F /tmp/lt-n6-ctrl/msg-6b.txt
rtk proxy git -C <检出> log --oneline -1 | cut -c1-80
rtk proxy git -C <检出> status --short
```

提交信息见附录 A 的第 6b 条；提交后核对：分支是 `lt-namespace-guard`、父提交是上一步的提交、status 干净。

- [ ] **Step 6.7：文档三处措辞：冻结契约第 16 条的括注点明是直连形态（网关逐条读，括注在那里不成立）；`api.md:27` 的新句改大写起句；`source_view` 条目的「先判权后触」收窄到被指向行（直连形态的持有行预检仍是先取后判——已知边界）**

共 5 处：

第 1 处 —— 文件：`docs/frozen-contracts.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
a denied one touches nothing (every entry is judged before any pointed row is read aloud); the gateway form is unchanged
````

````md
a denied one touches nothing (on the direct form every entry is judged before any pointed row is read aloud); the gateway form is unchanged
````


第 2 处 —— 文件：`docs/frozen-contracts.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
被拒的下钻什么都不触（先判完全部条目才响读）；网关形态不变
````

````md
被拒的下钻什么都不触（直连形态先判完全部条目才响读）；网关形态不变
````


第 3 处 —— 文件：`docs/api.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
resolve`). upsert-by-source has a face of its own:
````

````md
resolve`). Upsert-by-source has a face of its own:
````


第 4 处 —— 文件：`docs/api.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
Since 2026-12-19 the drill-down authorizes before it touches anything:
````

````md
Since 2026-12-19 the drill-down authorizes before it touches a pointed row:
````


第 5 处 —— 文件：`docs/api.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
2026-12-19 起下钻先判权后触：
````

````md
2026-12-19 起下钻对被指向行先判权后触：
````


- [ ] **Step 6.8：注释两处与用例对照臂：`MemoryService::update` 的注释不再读成穷举（dream 画像轮是第三个调用方，自带 `lt:profile:` 键）；`source_view.rs` 两处 rustdoc 的直连取行改 `get_memory_quiet`；带 embedder 的 upsert 用例补「没配 embedder 时更新臂也不触」的对照臂（文档括注「没配 embedder 的部署里不触」的行为证据）**

共 4 处：

第 1 处 —— 文件：`crates/lingtai-memory/src/service.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
        // 调用方并入的提案指针若不在旧值里即拒——现状的编辑面（PATCH、upsert
        // 更新臂）都沿用旧 sources，这里是纵深；静默读旧值只为比对，不触行 recency
````

````rust
        // 调用方并入的提案指针若不在旧值里即拒——现状的调用方都不带新的提案
        // 指针（PATCH、upsert 更新臂沿用旧 sources，dream 画像轮自带 lt:profile:），
        // 这里是纵深；静默读旧值只为比对，不触行 recency
````


第 2 处 —— 文件：`crates/lingtai-mcp/src/source_view.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
    /// 三前缀）命中构造：入参为原件行 DTO（direct 面
    /// `get_memory` / REST 面 `GET /api/memories/{id}` 的应答行——两形态
````

````rust
    /// 三前缀）命中构造：入参为原件行 DTO（direct 面
    /// `get_memory_quiet` / REST 面 `GET /api/memories/{id}` 的应答行——两形态
````


第 3 处 —— 文件：`crates/lingtai-mcp/src/source_view.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
/// `/api/memories/{id}` 聚合、direct 进程内 `resolve_pointer`/`get_memory`
````

````rust
/// `/api/memories/{id}` 聚合、direct 进程内 `resolve_pointer`/`get_memory_quiet`
````


第 4 处 —— 文件：`crates/lingtai-server/tests/serve.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
        "新建臂重嵌经响读"
    );
    server.verify().await;
}
````

````rust

    // 对照：没配 embedder 的部署里重嵌空转——更新臂同样不触
    let dir2 = DataDir::new();
    let (lt2, app2) = state_with_embedder(dir2.path(), None);
    let m2 = upsert_seed(&lt2, "file:memories/arms.md", "服务端正文").await;
    let v = push_upsert(
        &app2,
        "file:memories/arms.md",
        "第二版文件正文",
        fresh_mtime(),
    )
    .await;
    assert_eq!(v["created"], false, "{v}");
    assert_eq!(
        last_accessed(&lt2, &m2.id).await,
        None,
        "没配 embedder：更新臂不重嵌，也不触 last_accessed_at"
    );
    server.verify().await;
}
````


Run:

```bash
CARGO_TARGET_DIR=/private/tmp/lt-n6-target cargo test -p lingtai-server --test serve upsert_by_source_touches_recency_only &&
CARGO_TARGET_DIR=/private/tmp/lt-n6-target cargo test -p lingtai-mcp --lib source_view
```

Expected: 全绿（对照臂在现状上即绿；G11——重嵌在没配 embedder 时也先取行——须被它杀）。

- [ ] **Step 6.9：提交复审尾项（文档、注释与用例对照臂）**

```bash
git -C <检出> add docs/api.md docs/api.zh-CN.md docs/frozen-contracts.md docs/frozen-contracts.zh-CN.md crates/lingtai-memory/src/service.rs crates/lingtai-mcp/src/source_view.rs crates/lingtai-server/tests/serve.rs docs/superpowers/plans/2026-12-19-lt-namespace-guard.md
git -C <检出> commit -F /tmp/lt-n6-ctrl/msg-6c.txt
rtk proxy git -C <检出> log --oneline -1 | cut -c1-80
rtk proxy git -C <检出> status --short
```

提交信息见附录 A 的第 6c 条；提交后核对：分支是 `lt-namespace-guard`、父提交是上一步的提交、status 干净。

## 附录 A：提交信息

````
msg-1.txt
feat(types,mcp,server): 写面整族保留 lt: 指针命名空间——lt: 打头的条目不来自客户端

判定单点移到类型层：POINTER_NAMESPACE_PREFIX / is_reserved_pointer（按前缀 starts_with，裸 lt:、嵌套前缀与未知族同样命中，区分大小写）/ reserved_pointer（返回命中条目）/ reserved_pointer_msg（协议层英文文案，点名条目）。三个客户端入口换判定：MCP 工具层（两形态同为 invalid_params）、DirectBackend::add 入口（REST save 所走的路径，先于抽取与置信度判定）、upsert-by-source 入口（先于判存探测）。领域咽口 MemoryService::add / update 保持只守提案两族（文案函数改名 reserved_proposal_pointer_msg）——dream 五处经它们合法地落 lt:t: / lt:e: / lt:profile: / lt:promote: / lt:generalize: 行。不变量拆成两句：提案行只经 propose_* 出生（领域层守）；lt: 条目不来自客户端（三个客户端入口守）。
用例：types 新增 reserved_pointer_matches_whole_namespace；工具层与 REST 两条用例扩族并翻转正向对照（条目中部、大写、缺冒号照常入库）；网关用例加族；MCP 直连新增 client_entries_reject_whole_lt_namespace（工具层与后端入口各一遍、零写入、正向对照）。
夹具随动：lt: 指针行一律经门面或存储层造——server tests 六个文件里拿 lt:file: / lt:import: 当普通 upsert 键的位换成 file: / import:；MCP 直连测试的两个播种辅助与冒烟测试的带指针行改经门面；浏览器级套件 K 段改「普通行 + page.route 把页面内的单条读取补上指针」，并加一条「写面送 lt: 条目 400 点名条目」。
````

````
msg-2.txt
fix(store): 提案单开互斥与在途提案查询只认与目标同 scope 的行

propose_memory_edit / propose_memory_deprecation 的单开互斥查询（两后端各两处）加 m.scope = 目标 scope；open_proposal_for（两后端）加 m.scope = (SELECT scope FROM memories WHERE id = 目标 id)，签名不变。合法提案行的 scope 恒等于目标 scope（构造时取 target.scope），所以同 scope 的在途提案照旧互斥、照旧被点名；跨 scope 的行（写面守卫之前的存量伪造行，或目标事后被迁了 scope 的提案行）不再占互斥、也不再被点名——它们本来也批准不了（apply 事务的同 scope 守卫 422）。
测试：dual_tests 新增 proposal_mutex_and_lookup_are_scope_bound（跨 scope 伪造行不被点名、不占互斥；同 scope 的照旧点名与互斥）。
````

````
msg-3.txt
fix(server): 取行路径判权先于副作用——单条 GET、置顶位回填、upsert 判存探测

单条 GET 缺省分支改成「静默读 → 判读权 → 通过后才响读」：此前先 lt.get 后判权，无读权的请求也会触该行 last_accessed_at；现在被拒的读取不触任何行，有读权的成功路径应答体不变，404 / 403 次序不变（不在场 404、在场才 403）。404 应答抽成 memory_not_found（缺省分支两处共用，正文不变）。
置顶位回填（单条 GET 与列表）比对目标 scope：目标行不在提案行的 scope（存量伪造行）按无置顶位——此前只看目标行在不在，属主读自己库里的伪造行就能探到他人目标是否置顶。
upsert-by-source：source 去空白后为空即 400（此前空串的前缀扫描命中全库并逐行触 recency）；判存探测由「取 id 后逐行响读」改为 memories_by_source_prefix 一次静默查询——候选行只是前缀相同，探测不该触它们的 recency；取首个精确命中的次序不变（两后端都按 id 升序）。
测试（tests/proposals.rs，17 → 20）：get_memory_authorizes_before_touching_recency、pinned_backfill_ignores_cross_scope_target（含伪造行不占互斥、409 点名同 scope 在席提案）、upsert_probe_is_quiet_and_blank_source_is_rejected。
````

````
msg-4.txt
fix(mcp): source_view 的记忆指针族下钻先判权后触 recency——memory 条目带 additive 键 scope

直连形态的回表（direct.rs 对 lt:e: / lt:promote: / lt:generalize: 指针按 id 取关联行）由响读改静默读；工具层逐条判读权不再「先 backend.get 取行、再按行 scope 判」，改为按条目自带的 scope 判，通过后才 backend.get 触该行 recency——下钻算被指向行一次访问，无读权的请求不触被指向行。SourceEntry 加 additive 键 scope（仅 kind=memory 且行在场时携带）；transcript / error / memory-missing 条目不变。
直连形态的超管与无身份下钻此前经回表触被指向行 recency，现在不触（工具层对这两类身份零额外判定，本就不回表）——只读旁效，如实入档。工具层对持有行的预检（ensure_identity_row，直连形态先 get 后判）不在本批：后端契约没有静默读口，记已知边界。
测试：lib 单测新增 source_view_memory_entry_authorizes_before_touching_recency；两处 memory 条目键集断言加 scope。
````

````
msg-5.txt
docs: 写面整族保留 lt: 指针命名空间与伪造提案行读路径——api / architecture / frozen-contracts / deployment / configuration 两语随动

api：save / upsert-by-source 条目、提案段与两处 memory_add 行改整族口径——`sources` 条目或 upsert 的 `source` 以 `lt:` 打头即拒（REST 400 / MCP 两形态 invalid_params，`lingtai local` 网关同样；判定在工具层，后端入口先于抽取与置信度判定、upsert 入口先于 writer 门与判存探测），文案点名条目、区分大小写；领域咽口 `MemoryService::add` / `update` 仍只守提案两族（dream 经它合法地落其余族），不变量拆成两句；指针族表后注明客户端写面不收任何 `lt:` 条目；upsert 的 `source` 空白 400 与判存探测静默查询；单条 GET 缺省分支先判权后响读；`source_view` 的 memory 条目 additive 键 `scope` 与下钻先判权后触 recency；单开互斥 / `existing_proposal_id` 与 `proposal_target_pinned` 回填同 scope。
architecture：§10 已知边界两条改写——存量伪造提案行的读路径已收、只剩「留在属主待审队列」一条；其余 `lt:` 族新造的伪造行已不可达、存量行在 dream / 合规面消费位的效应仍在（属主过滤、画像轮单 `?` 中止、SQLite 保留期豁免收紧留待下一批，未修）；新增「工具层持有行预检 `ensure_identity_row` 直连形态仍是先取行后判（后端契约无静默读口，不在本批）」与「超管 / 无身份的 `source_view` 下钻不再触被指向行 recency」两条；§7.3 自动审细节与 §8.2 单开互斥随动。
frozen-contracts：第 15 条改整族口径，新增第 16 条记三类 wire 变化（`lt:` 整族保留、upsert `source` 空白 400、`source_view` memory 条目 additive 键 `scope`）、行为变化（超管 / 无身份的 `source_view` 下钻不触被指向行 recency）与不变项（PATCH 不新增指针、`lingtai memory import` 只写 `import:` 键、`propose_*` 与 dream 照常落指针行）。
deployment 升级须知加本批一条（零迁移、无配置键 / 工具名 / 参数 / 事件变化；带 `lt:` 条目或 `source` 空白的请求开始答 400；存量 `lt:file:` 行不能再按键 upsert，接受）。CLAUDE.md 关键结构决策的括注与 configuration 的 auto_approve_min_confidence 行改整族口径。读数与状态段（milestones 新行、testing 全量标准校准与 ui-verify 计数、specs/README 状态）收口时另填。
````

````
msg-6a.txt
fix(mcp,server,memory): 终审修复波次——source_view 先全判后全触、单条 GET 响读后复判 scope、upsert 三臂的 recency 用例

source_view（直连形态的非特权下钻）：逐条「判一条、触一条」改成先判完全部 memory 条目、再逐行响读——多指针行里靠后的条目被拒时，排在前面、本就可读的被指向行不再被触；下钻前置抽成 permitted_pointees，带 id 缺 scope 的 memory 条目不放行（答 internal_error；它不是任何构造器的产物，fail-closed），原件不在场的条目照常跳过。
单条 GET：静默读与响读之间行被迁 scope 的窗口闭合——响读后按现 scope 复判一句（无专属用例，窗口造不出）。upsert 更新臂删掉判存改精确命中以来恒不成立的并入分支（sources 原样沿用）；get_memory 路由注释收三行；三处注释随动静默读。
测试：lib 单测新增 source_view_denied_drilldown_touches_no_pointee_of_a_multi_pointer_row 与 source_view_memory_entry_without_scope_is_refused；server serve.rs 新增 upsert_by_source_touches_recency_only_where_it_reembeds——配了 embedder 时只有重嵌的两臂（新建 / 更新）经响读刷 last_accessed_at，内容相同与 stale 跳过两臂不触（文档此前写成「任何 upsert 路径都不触」，此为对码依据）。
````

````
msg-6b.txt
docs: 终审修复波次的两语订正——upsert 的 recency 表述、source_view 被拒不触的口径、已知边界补两处、混版本与存在性应答

api：upsert 的判存探测静默化只说探测本身——配了 embedder 时新建臂与更新臂的重嵌是一次响读，仍刷 last_accessed_at；source_view「被拒的下钻什么都不触」在直连形态成立（先全判后响读），网关形态逐条先判后读；upsert-by-source 的跨 scope 存在性应答（旧 scope 无写权 403、新键 200）补进「存在性泄露」那一条。
architecture：已知边界补同形态的两处——直连 memory_get 先取行后判权、REST 的 PATCH 与两条提案路由先 lt.get 后过 writer 门（后端契约没有静默读口，另批）。deployment：混版本实测——旧 lingtai local 网关放过非提案两族，新 serve 的 400 被它包成 internal_error（条目照样被拒，错误码不透明）。计划补任务 6。
````

````
msg-6c.txt
docs+test: 终审修复波次的定向复审尾项——冻结契约括注点明直连形态、两处措辞、两处注释、upsert 用例补无 embedder 对照臂

定向复审（opus）结论：修复波次全部处置、无新的 Critical / Important。本笔落它的四条 Minor 与两条批内陈旧引用：冻结契约第 16 条「先判完全部条目才响读」的括注点明是直连形态（网关逐条读）；api.md 新句改大写起句；source_view 条目的「先判权后触」收窄到被指向行（直连形态的持有行预检仍是先取后判，已知边界）；MemoryService::update 的注释不再读成穷举（dream 画像轮是第三个调用方，自带 lt:profile: 键）；source_view.rs 两处 rustdoc 的直连取行改 get_memory_quiet。
测试：upsert_by_source_touches_recency_only_where_it_reembeds 补对照臂——没配 embedder 的部署里更新臂不重嵌、也不触 last_accessed_at（文档括注的行为证据；变异 G11 钉住）。计划的任务 6 补 6.7–6.9。
````
