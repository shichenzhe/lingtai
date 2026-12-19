# 写面拒绝保留的提案指针（批 N 五级）实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 提案行只经 `propose_*` 出生——写面（REST save、MCP `memory_add` 两形态、upsert-by-source、CLI、hooks）不再能造出带保留提案指针（`lt:edit:` / `lt:deprecate:`）的行。

**Architecture:** 类型层一个按前缀的判定单点；领域层两个咽口（`MemoryService::add` 创建、`MemoryService::update` 编辑）加 upsert-by-source 入口一处 fail-fast（先于判存探测）。存量伪造行不动数据，批准仍由 apply 事务的同 scope 守卫拦（422）。错误走现成映射：`CoreError::Invalid` → REST 400 / MCP `invalid_params`。

**Tech Stack:** Rust（edition 2024 / 1.91）、axum、rmcp、tokio 测试。

**Spec:** `docs/archive/specs/2026-12-18-write-face-pointer-guard.md`

## Global Constraints

- 只拒两个提案指针前缀 `lt:edit:` / `lt:deprecate:`，按**前缀**判（裸前缀、嵌套前缀都算）；`lt:t:` / `lt:e:` / `lt:promote:` / `lt:generalize:` / `lt:` 与普通串照常。
- 拒法是报错点名条目（`CoreError::Invalid` → REST 400 / MCP `invalid_params`），不静默剥离。
- 存储层 `add_memory` / `update_memory` 不校验：`propose_*` 与测试夹具在那一层造合法提案行。
- 存量伪造行不动数据：批准仍由 apply 事务的同 scope 守卫拒（422）。
- 零 schema、零依赖、零 UI 改动（无 i18n 新键）；MCP 工具描述不改（错误文案已点名前缀与条目）。
- 注释：rustdoc ≤3 行；不做批次编号考古（代码注释里不写批次名，文档里用日期）；文案协议层英文。
- 提交信息、文档、注释用中文；技术术语与代码标识符保持原文。
- 一个检出一个 `CARGO_TARGET_DIR`（本批 `/private/tmp/lt-n5-target`）；git 一律 `git -C <检出>`。

## 执行约定

- 检出：`/private/tmp/lt-n5-wt`（分支 `write-face-pointer-guard`，基线 main `4442320d`）；下文的 `<检出>` 指它。
- 所有 `cargo` 命令在检出根执行，`CARGO_TARGET_DIR=/private/tmp/lt-n5-target`（命令里已带）。
- 编辑由数据驱动：`node /tmp/lt-n5-ctrl/n5/apply.js <检出> <步骤号> --write` 落盘（缺省干跑，锚点须恰一次）；落盘后 `cargo fmt --all`，再 `node /tmp/lt-n5-ctrl/n5/sync.js <检出> <步骤号>` 核对每个片段在盘上逐字节在场；不在场 = rustfmt 改了格式，把定形采纳回片段并重生成本计划——计划里的代码与盘面因此不分歧。
- 提交信息全文在 `/tmp/lt-n5-ctrl/msg-N.txt`（附录 A 收录）。提交后核对分支、父提交与 status。
- 预期计数：lingtai-types +1、memory proposals 18 → 19、server proposals 13 → 16、lingtai-mcp lib +1——全量门 2450 → 2456 / 0 / 99。

## 开工前冲突扫描（任务两两共享文件或接口）

| 任务对 / 任务内 | 一方产出 | 另一方消费 | 结论 |
|---|---|---|---|
| 1 ↔ 2 | 三个函数的签名 | `add` / `update` 守卫与三条用例按同名同型调用 | 一致 |
| 1 ↔ 3 | `is_reserved_proposal_pointer` / `reserved_pointer_msg` | upsert 入口守卫、MCP 用例 | 一致 |
| 2 ↔ 3 | `add` 咽口（save / memory_add / upsert 新建臂汇于此） | 任务 3 的用例在步骤 3.2 已有三分绿、只有入口守卫那段红 | 一致；两任务不共享文件 |
| 1 内 | 实现按前缀判 | 用例里 `lt:edits:01AB` 不命中、裸前缀与嵌套前缀命中 | 一致 |
| 2 内 | `add` 落库前拒、`update` 只拒旧值里没有的 | 用例的三段（拒 / 普通并入 / 旧值自带保留） | 一致 |
| 3 内 | 入口守卫先于探测 | upsert 用例的「有存量行也 400、存量行不被改写」 | 一致 |
| 4 内 | 二十三处子串替换 | 两语成对（api 6 + 6、architecture 2 + 2、configuration 1 + 1、frozen-contracts 1 + 1），另有 CLAUDE.md、specs 索引、批 N 四级规格各一 | 一致 |
| 5 ↔ 1–3（任务审查后追加） | 守卫只改求值次序、加固只动测试 | 变异清单的旧串取自任务 1–3 的落盘文本（M8 / M13 取自订正后的守卫） | 一致 |

---

### Task 1：类型层：保留提案指针的判定与文案

**Files:**
- Modify: `crates/lingtai-types/src/model.rs`——`is_proposal_memory` 之后加三个函数；`proposal_kind_of_parses_two_families` 之后加一条单元用例

**Interfaces:**
- Consumes:
  - 同文件已有的 `EDIT_PROPOSAL_POINTER_PREFIX` / `DEPRECATE_PROPOSAL_POINTER_PREFIX`（`model.rs:292-295`）
- Produces:
  - `pub fn is_reserved_proposal_pointer(source: &str) -> bool`
  - `pub fn reserved_proposal_pointer(sources: &[String]) -> Option<&str>`
  - `pub fn reserved_pointer_msg(entry: &str) -> String`

- [ ] **Step 1.1：写失败的单元用例**

文件：`crates/lingtai-types/src/model.rs`——找到下面这段锚点（须恰出现一次），在它**之后**插入下面的文本：

````rust
        assert!(!is_proposal_memory(&[]));
        assert!(is_proposal_memory(&["lt:edit:01AB".to_string()]));
    }
````

````rust

    /// 保留提案指针判定——按前缀：两族指针、裸前缀、嵌套前缀都命中并返回该
    /// 条目；其余指针族与普通串不命中。
    #[test]
    fn reserved_proposal_pointer_matches_by_prefix() {
        use super::*;
        let hit = |s: &str| reserved_proposal_pointer(&[s.to_string()]).is_some();
        for s in [
            "lt:edit:01AB",
            "lt:deprecate:01CD",
            "lt:edit:",
            "lt:deprecate:",
            "lt:edit:lt:deprecate:01AB",
        ] {
            assert!(hit(s), "{s} 须命中");
        }
        for s in [
            "lt:t:01AB",
            "lt:e:01AB",
            "lt:promote:01AB",
            "lt:generalize:01AB",
            "lt:edits:01AB",
            "lt:",
            "file:a.md",
            "file:lt:edit:01AB",
            "",
        ] {
            assert!(!hit(s), "{s} 不得命中");
        }
        assert_eq!(reserved_proposal_pointer(&[]), None);
        let sources = ["file:a.md".to_string(), "lt:deprecate:01CD".to_string()];
        assert_eq!(
            reserved_proposal_pointer(&sources),
            Some("lt:deprecate:01CD"),
            "返回命中的那条，不是首条"
        );
        assert!(
            reserved_pointer_msg("lt:edit:01AB").contains("lt:edit:01AB"),
            "文案点名条目"
        );
    }
````

- [ ] **Step 1.2：跑测试，确认它红**

Run:

```bash
CARGO_TARGET_DIR=/private/tmp/lt-n5-target cargo test -p lingtai-types reserved_proposal_pointer
```

Expected: 编译失败（E0433 / E0425：`reserved_proposal_pointer`、`reserved_pointer_msg` 未找到）

- [ ] **Step 1.3：写最小实现**

文件：`crates/lingtai-types/src/model.rs`——找到下面这段锚点（须恰出现一次），在它**之后**插入下面的文本：

````rust
/// 是否提案行（目标行嵌套提案检查与门面批准分支共用）。
pub fn is_proposal_memory(sources: &[String]) -> bool {
    proposal_kind_of(sources).is_some()
}
````

````rust

/// 是否保留的提案指针：以 `lt:edit:` / `lt:deprecate:` 开头即命中（含空
/// id 残形与嵌套前缀）——提案行只经 `propose_*` 出生，写面按前缀拒。
pub fn is_reserved_proposal_pointer(source: &str) -> bool {
    source.starts_with(EDIT_PROPOSAL_POINTER_PREFIX)
        || source.starts_with(DEPRECATE_PROPOSAL_POINTER_PREFIX)
}

/// `sources` 里第一条保留的提案指针（写面 / 编辑面拒绝时取它点名）。
pub fn reserved_proposal_pointer(sources: &[String]) -> Option<&str> {
    sources
        .iter()
        .map(String::as_str)
        .find(|s| is_reserved_proposal_pointer(s))
}

/// 保留提案指针被拒时的文案（协议层英文；条目原样带入）。
pub fn reserved_pointer_msg(entry: &str) -> String {
    format!("sources entry uses a reserved proposal pointer prefix: {entry}")
}
````

- [ ] **Step 1.4：跑测试，确认它绿**

Run:

```bash
CARGO_TARGET_DIR=/private/tmp/lt-n5-target cargo test -p lingtai-types reserved_proposal_pointer && CARGO_TARGET_DIR=/private/tmp/lt-n5-target cargo test -p lingtai-types
```

Expected: `reserved_proposal_pointer_matches_by_prefix` 过；lingtai-types 全绿

- [ ] **Step 1.5：提交**

```bash
git -C <检出> add crates/lingtai-types/src/model.rs
git -C <检出> commit -F /tmp/lt-n5-ctrl/msg-1.txt
rtk proxy git -C <检出> log --oneline -1 | cut -c1-80
rtk proxy git -C <检出> status --short
```

提交信息见附录 A 的第 1 条；提交后核对：分支是 `write-face-pointer-guard`、父提交是上一步的提交、status 干净。

### Task 2：服务层：创建咽口与编辑咽口

**Files:**
- Modify: `crates/lingtai-memory/src/service.rs`——`add` 落库前拒、`update` 拒新增、删 `add_reviewed` 里不再可达的守卫
- Modify: `crates/lingtai-memory/tests/proposals.rs`——存量行经 `lt.store.add_memory` 直种、行数用 `lt.store.list_memories`（`dyn StoreBackend` 上的方法，不必导入）；文件尾两条用例改写为三条

**Interfaces:**
- Consumes:
  - 任务 1 的三个函数
- Produces:
  - `MemoryService::add` / `update` 对保留提案指针答 `CoreError::Invalid(reserved_pointer_msg(条目))`；`add_reviewed` 不再自带指针判定

- [ ] **Step 2.1：写失败的用例（文件尾两条改写为三条）**

文件：`crates/lingtai-memory/tests/proposals.rs`——找到下面这段锚点（须恰出现一次），从它这一行起截到文件尾，再接上下面的文本：

````rust
/// 写面自带的提案指针行不进用户写入面自动审：提案的自动应用只有自动审
````

````rust
/// 写面咽口：`sources` 带保留提案指针（两族、裸前缀、嵌套前缀、两族并存）
/// 的行在落库前拒——`add` 与经它的 `add_reviewed` 同口径；其余 `lt:`
/// 指针族照常。
#[tokio::test]
async fn add_rejects_reserved_proposal_pointers() {
    let dir = tempdir();
    let lt = lt(&dir);
    let t = active(&lt, "personal:u1").await;
    let with_sources = |sources: Vec<String>| NewMemory {
        sources,
        ..default_episodic("personal:u1")
    };
    let mut cases = Vec::new();
    for prefix in [
        EDIT_PROPOSAL_POINTER_PREFIX,
        DEPRECATE_PROPOSAL_POINTER_PREFIX,
    ] {
        for id in [t.id.as_str(), ""] {
            cases.push(vec![format!("{prefix}{id}")]);
        }
    }
    cases.push(vec![
        "file:a.md".to_string(),
        format!("{EDIT_PROPOSAL_POINTER_PREFIX}{DEPRECATE_PROPOSAL_POINTER_PREFIX}01AB"),
    ]);
    // 两族并存：点名第一条保留指针
    cases.push(vec![
        format!("{EDIT_PROPOSAL_POINTER_PREFIX}{}", t.id),
        format!("{DEPRECATE_PROPOSAL_POINTER_PREFIX}{}", t.id),
    ]);
    for sources in cases {
        // 预期点名的条目 = 清单里第一条以保留前缀打头的（混在普通条目里也点名它）
        let reserved = |s: &String| {
            s.starts_with(EDIT_PROPOSAL_POINTER_PREFIX)
                || s.starts_with(DEPRECATE_PROPOSAL_POINTER_PREFIX)
        };
        let entry = sources.iter().find(|s| reserved(s)).cloned().unwrap();
        let err = lt
            .add(with_sources(sources))
            .await
            .expect_err("写面带保留指针应拒");
        assert!(
            matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Invalid(s))
                if s == &reserved_pointer_msg(&entry)),
            "Invalid 且文案点名条目：{err:#}"
        );
    }

    // add_reviewed 同口径：带自动审策略也拒，不留 pending 行
    let err = lt
        .add_reviewed(
            with_sources(vec![format!("{EDIT_PROPOSAL_POINTER_PREFIX}{}", t.id)]),
            Some(&review_policy(0.5)),
        )
        .await
        .expect_err("add_reviewed 带保留指针应拒");
    assert!(
        matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Invalid(_))),
        "add_reviewed 同口径：{err:#}"
    );
    assert_eq!(
        lt.store
            .list_memories(None, None, None, None, None, 100, 0)
            .await
            .unwrap()
            .len(),
        1,
        "库内只有目标行，拒绝零写入"
    );

    // 正向对照：其余指针族与普通 source 照常入库
    for source in [
        "lt:t:mac-1:s-1",
        "lt:e:01AB",
        "lt:promote:01AB",
        "lt:edits:01AB",
        "lt:",
        "file:a.md",
    ] {
        let out = lt
            .add(with_sources(vec![source.to_string()]))
            .await
            .unwrap();
        assert_eq!(out.sources, vec![source.to_string()], "{source} 照常入库");
    }
}

/// 越界面回归（存量伪造行）：写面拒绝保留指针之前落库的跨 scope 伪造提案行
/// 留在库里——批准仍由 apply 事务的同 scope 守卫拒，edit / deprecate 两种
/// 指针都拒、两个目标都不动。行经存储层直种（写面已拒，造不出）。
#[tokio::test]
async fn legacy_forged_cross_scope_proposal_is_rejected_on_approve() {
    let dir = tempdir();
    let lt = lt(&dir);
    let victim = active(&lt, "personal:victim").await;
    let team_memory = active(&lt, "team:core").await;
    for pointer in [
        format!("{EDIT_PROPOSAL_POINTER_PREFIX}{}", team_memory.id),
        format!("{DEPRECATE_PROPOSAL_POINTER_PREFIX}{}", victim.id),
    ] {
        let row = lt
            .store
            .add_memory(&NewMemory {
                sources: vec![pointer],
                ..default_episodic("personal:attacker")
            })
            .await
            .unwrap();
        let err = lt
            .set_status(&row.id, MemoryStatus::Active, "attacker", "approve")
            .await
            .unwrap_err();
        assert!(
            matches!(err.downcast_ref::<CoreError>(),
                Some(CoreError::IllegalTransition(s)) if s.contains("outside its scope")),
            "跨 scope 提案拒：{err:#}"
        );
    }
    let fresh = lt.get(&victim.id).await.unwrap().unwrap();
    assert_eq!(
        fresh.status,
        MemoryStatus::Active,
        "别的个人库的目标状态不动"
    );
    let fresh = lt.get(&team_memory.id).await.unwrap().unwrap();
    assert_eq!(fresh.body, team_memory.body, "团队库的目标正文不动");
}

/// 静默读一行（不触 recency）——「被拒不触行 recency」断言的取数口。
async fn quiet_row(lt: &Lingtai, id: &str) -> Memory {
    lt.store
        .get_memory_quiet(id)
        .await
        .unwrap()
        .expect("行在场")
}

/// 编辑咽口：会改 `sources` 的编辑面（upsert 更新臂）把客户端的 source 并进
/// 既有行后走 `update`——旧值里没有的保留提案指针拒；旧值自带的照常保留
/// （存量行可编辑，合法提案行的 PATCH 沿用旧 sources 不被误拒）。
#[tokio::test]
async fn update_rejects_new_reserved_proposal_pointer() {
    let dir = tempdir();
    let lt = lt(&dir);
    let t = active(&lt, "personal:u1").await;
    let row = lt
        .add(NewMemory {
            sources: vec!["lt:".to_string()],
            ..default_episodic("personal:u1")
        })
        .await
        .unwrap();
    // 新增保留指针 → Invalid 且文案点名条目，行不动、不触行 recency
    let before = quiet_row(&lt, &row.id).await.last_accessed_at;
    for pointer in [
        format!("{EDIT_PROPOSAL_POINTER_PREFIX}{}", t.id),
        format!("{DEPRECATE_PROPOSAL_POINTER_PREFIX}{}", t.id),
        DEPRECATE_PROPOSAL_POINTER_PREFIX.to_string(),
        format!("{EDIT_PROPOSAL_POINTER_PREFIX}{DEPRECATE_PROPOSAL_POINTER_PREFIX}x"),
    ] {
        let mut m = default_episodic("personal:u1");
        m.sources = vec!["lt:".to_string(), pointer.clone()];
        let err = lt
            .update(&row.id, &m, "u1", "upsert")
            .await
            .expect_err("新增保留指针应拒");
        assert!(
            matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Invalid(s))
                if s == &reserved_pointer_msg(&pointer)),
            "Invalid 且文案点名条目：{err:#}"
        );
    }
    let fresh = quiet_row(&lt, &row.id).await;
    assert_eq!(fresh.sources, vec!["lt:".to_string()], "行不动");
    assert_eq!(fresh.body, row.body, "行不动");
    assert_eq!(
        fresh.last_accessed_at, before,
        "被拒不触行 recency（旧值走静默读）"
    );

    // 正向对照：普通 source 照常并入
    let mut m = default_episodic("personal:u1");
    m.sources = vec!["lt:".to_string(), "file:a.md".to_string()];
    let out = lt.update(&row.id, &m, "u1", "upsert").await.unwrap();
    assert_eq!(
        out.sources,
        vec!["lt:".to_string(), "file:a.md".to_string()],
        "普通 source 照常并入"
    );

    // 旧值自带的保留指针照常保留
    let legacy = lt
        .store
        .add_memory(&NewMemory {
            sources: vec![format!("{EDIT_PROPOSAL_POINTER_PREFIX}{}", t.id)],
            ..default_episodic("personal:u1")
        })
        .await
        .unwrap();
    let mut m = default_episodic("personal:u1");
    m.sources = legacy.sources.clone();
    let out = lt.update(&legacy.id, &m, "u1", "patch").await.unwrap();
    assert_eq!(out.sources, legacy.sources, "旧值自带的保留指针照常保留");

    // 组合情形：旧值自带保留指针（存量伪造行），再新增另一个 → 拒并点名
    // 新增的那条，不触行 recency（判成「旧值没有保留指针才拒」会漏掉这里）
    let added = format!("{DEPRECATE_PROPOSAL_POINTER_PREFIX}{}", t.id);
    let mut m = default_episodic("personal:u1");
    m.sources = vec![legacy.sources[0].clone(), added.clone()];
    let before = quiet_row(&lt, &legacy.id).await.last_accessed_at;
    let err = lt
        .update(&legacy.id, &m, "u1", "upsert")
        .await
        .expect_err("旧值有、再新增另一个保留指针应拒");
    assert!(
        matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Invalid(s))
            if s == &reserved_pointer_msg(&added)),
        "Invalid 且点名新增的那条：{err:#}"
    );
    let fresh = quiet_row(&lt, &legacy.id).await;
    assert_eq!(fresh.sources, legacy.sources, "行不动");
    assert_eq!(fresh.last_accessed_at, before, "被拒不触行 recency");
}
````

- [ ] **Step 2.2：跑测试，确认红**

Run:

```bash
CARGO_TARGET_DIR=/private/tmp/lt-n5-target cargo test -p lingtai-memory --test proposals
```

Expected: 19 条里红 2：`add_rejects_reserved_proposal_pointers`（写面照常落库，`expect_err` 恐慌）与 `update_rejects_new_reserved_proposal_pointer`（新增指针被并入）；`legacy_forged_cross_scope_proposal_is_rejected_on_approve` 已绿——它钉的是 apply 事务的同 scope 守卫

- [ ] **Step 2.3：写实现（同一文件五处）**

共 5 处：

第 1 处 —— 文件：`crates/lingtai-memory/src/service.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
    NewEvent, NewMemory, ProposalKind, ProposalPatch, proposal_kind_of,
};
````

````rust
    NewEvent, NewMemory, ProposalKind, ProposalPatch, is_reserved_proposal_pointer,
    proposal_kind_of, reserved_pointer_msg, reserved_proposal_pointer,
};
````


第 2 处 —— 文件：`crates/lingtai-memory/src/service.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
    /// 新增记忆：先落底账（事实源）再进索引，索引失败仅 warn 不阻断
    /// （bm25_native 形态跳过 tantivy 写入）。expires_at/trigger_at/occurred_at
    /// 归一单点在此：非法值 Invalid fail-fast，不静默落永续/普通记忆。
    pub async fn add(&self, m: NewMemory) -> Result<Memory> {
        let m = match m.expires_at {
````

````rust
    /// 新增记忆：先落底账再进索引，索引失败仅 warn 不阻断（bm25_native 跳过
    /// tantivy 写入）。expires_at/trigger_at/occurred_at 归一单点在此：非法值
    /// Invalid fail-fast；`sources` 带保留提案指针同拒（提案行只经 propose_* 出生）。
    pub async fn add(&self, m: NewMemory) -> Result<Memory> {
        // 所有写面汇于此（REST save / MCP memory_add 两形态 / upsert 新建臂 /
        // CLI / hooks）：保留的提案指针在落库前拒
        if let Some(entry) = reserved_proposal_pointer(&m.sources) {
            return Err(CoreError::Invalid(reserved_pointer_msg(entry)).into());
        }
        let m = match m.expires_at {
````


第 3 处 —— 文件：`crates/lingtai-memory/src/service.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
    /// 用户写入面自动审（仅判落 pending 的行）：无 policy / procedural /
    /// 带提案指针 / 低置信 / 矛盾预检命中（同 scope active BM25 top-5 排除
    /// 自命中、分数 ≥ floor）留 pending 落 `memories.added`；通过则翻
    /// Active 落 `memories.approved`（payload 可复演决策）。
````

````rust
    /// 用户写入面自动审（仅判落 pending 的行）：无 policy / procedural / 低置信 /
    /// 矛盾预检命中留 pending 落 `memories.added`；通过则翻 Active 落
    /// `memories.approved`（payload 可复演决策）。
````


第 4 处 —— 文件：`crates/lingtai-memory/src/service.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
        // 带提案指针的行不进用户写入面自动审：提案的自动应用只有自动审
        // 一条路（带判定器与置顶前置条件）——写面自带的指针行留 pending 人审
        if proposal_kind_of(&mem.sources).is_some() {
            self.audit_memory_added(&mem).await;
            return Ok(mem);
        }
````

文本为空——即删除锚点那一段。


第 5 处 —— 文件：`crates/lingtai-memory/src/service.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
    /// 编辑记忆：store 整体更新（旧行快照入版本链）成功后同步索引；
    /// 索引失败仅 warn 不回滚（索引是可重建缓存）。
    pub async fn update(
        &self,
        id: &str,
        m: &NewMemory,
        actor: &str,
        reason: &str,
    ) -> Result<Memory> {
````

````rust
    /// 编辑记忆：store 整体更新（旧行快照入版本链）成功后同步索引；
    /// 索引失败仅 warn 不回滚（索引是可重建缓存）。不得给既有行新增
    /// 保留提案指针（旧值里已有的照常保留）——违者 `Invalid`。
    pub async fn update(
        &self,
        id: &str,
        m: &NewMemory,
        actor: &str,
        reason: &str,
    ) -> Result<Memory> {
        // upsert 更新臂并入的 source 出自客户端，是现状唯一会动 sources 的
        // 编辑面；静默读旧值只为比对，不触行 recency
        if m.sources.iter().any(|s| is_reserved_proposal_pointer(s))
            && let Some(old) = self.store.memories().get_memory_quiet(id).await?
            && let Some(entry) = m
                .sources
                .iter()
                .find(|s| is_reserved_proposal_pointer(s) && !old.sources.contains(s))
        {
            return Err(CoreError::Invalid(reserved_pointer_msg(entry)).into());
        }
````


- [ ] **Step 2.4：跑测试，确认全绿**

Run:

```bash
CARGO_TARGET_DIR=/private/tmp/lt-n5-target cargo test -p lingtai-memory --test proposals && CARGO_TARGET_DIR=/private/tmp/lt-n5-target cargo test -p lingtai-memory
```

Expected: proposals 19 / 19；lingtai-memory 全绿

- [ ] **Step 2.5：提交**

```bash
git -C <检出> add crates/lingtai-memory/src/service.rs crates/lingtai-memory/tests/proposals.rs
git -C <检出> commit -F /tmp/lt-n5-ctrl/msg-2.txt
rtk proxy git -C <检出> log --oneline -1 | cut -c1-80
rtk proxy git -C <检出> status --short
```

提交信息见附录 A 的第 2 条；提交后核对：分支是 `write-face-pointer-guard`、父提交是上一步的提交、status 干净。

### Task 3：适配层：upsert 入口 fail-fast 与 REST / MCP 回归用例

**Files:**
- Modify: `crates/lingtai-server/src/api/memories.rs`——upsert-by-source 处理函数在 `guard_of` 之后、判存探测之前拒保留指针
- Modify: `crates/lingtai-server/tests/proposals.rs`——夹具 `rows_in` 与存量行直种用 `lt.store.list_memories` / `lt.store.add_memory`；文件尾追加一个夹具与三条用例
- Modify: `crates/lingtai-mcp/src/lib_tests.rs`——m76 模块 `assert_denied` 之前插一条用例

**Interfaces:**
- Consumes:
  - 任务 1 的 `is_reserved_proposal_pointer` / `reserved_pointer_msg`；任务 2 的两个咽口
- Produces:
  - REST：带保留指针的 save / upsert 答 400；MCP `memory_add` 答 `invalid_params`

- [ ] **Step 3.1：写用例（REST 三条 + MCP 一条）**

共 2 处：

第 1 处 —— 文件：`crates/lingtai-server/tests/proposals.rs`——把下面的文本接在文件末尾（文件以换行结尾，文本以空行开头）：

````rust

// ---- 写面拒绝保留的提案指针 ----

/// 某 scope 内的全部行（不分 status）。
async fn rows_in(lt: &Lingtai, scope: &str) -> Vec<lingtai_types::model::Memory> {
    lt.store
        .list_memories(None, None, Some(&[scope.to_string()]), None, None, 100, 0)
        .await
        .unwrap()
}

/// 行的最近访问时刻（静默读，自身不触 recency）。
async fn last_accessed(lt: &Lingtai, id: &str) -> Option<String> {
    lt.store
        .get_memory_quiet(id)
        .await
        .unwrap()
        .unwrap()
        .last_accessed_at
}

/// 以 bootstrap 身份 REST save，`sources` 是现成的 JSON 数组字面量。
async fn save_sources(app: &axum::Router, sources: &str) -> axum::http::Response<Body> {
    bearer(
        app,
        BOOTSTRAP,
        "POST",
        "/api/memories",
        &format!(
            r#"{{"type":"episodic","body":"带指针的写面行正文，长度足够通过校验","sources":{sources}}}"#,
        ),
    )
    .await
}

/// 以 bootstrap 身份 upsert-by-source（`mtime` 取远期，不走 stale 拒更）。
async fn upsert_source(app: &axum::Router, source: &str, body: &str) -> axum::http::Response<Body> {
    bearer(
        app,
        BOOTSTRAP,
        "POST",
        "/api/memories/upsert-by-source",
        &format!(r#"{{"source":"{source}","body":"{body}","mtime":9999999999.0}}"#),
    )
    .await
}

/// REST save：`sources` 带保留提案指针 → 400、文案点名条目、零写入；
/// 其余 `lt:` 指针族照常 201。
#[tokio::test]
async fn save_rejects_reserved_proposal_pointers() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let t = make_target(&app, "写面拒绝用例的目标记忆，长度足够通过校验").await;
    for entry in [
        format!("lt:edit:{t}"),
        format!("lt:deprecate:{t}"),
        "lt:edit:".to_string(),
        format!("lt:edit:lt:deprecate:{t}"),
    ] {
        let resp = save_sources(&app, &format!(r#"["{entry}"]"#)).await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{entry} → 400");
        assert!(
            json_body(resp).await["error"]
                .as_str()
                .unwrap()
                .contains(&entry),
            "文案点名条目"
        );
    }
    let resp = save_sources(&app, r#"["file:a.md","lt:deprecate:x"]"#).await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "混在普通条目里也拒");
    assert_eq!(
        rows_in(&lt, "personal:default").await.len(),
        1,
        "拒绝零写入，库内只有目标行"
    );

    // 正向对照：多一个字符的相邻前缀照常入库
    let resp = save_sources(&app, &format!(r#"["lt:edits:{t}"]"#)).await;
    assert_eq!(resp.status(), StatusCode::CREATED, "lt:edits: 不是保留前缀");
}

/// upsert-by-source：`source` 是保留提案指针 → 入口 400，先于判存探测——
/// 新建臂到不了（零写入）；库里有同 source 的存量伪造行时更新臂也到不了，
/// 且有无存量行同答（探不出存量行）。
#[tokio::test]
async fn upsert_by_source_rejects_reserved_pointer_at_entry() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let t = make_target(&app, "upsert 入口用例的目标记忆，长度足够通过校验").await;
    let pointer = format!("lt:edit:{t}");
    let body = "想并入既有条目的正文，长度足够通过校验";

    // 新建臂到不了：零写入
    for source in [
        pointer.clone(),
        "lt:edit:".to_string(),
        format!("lt:deprecate:{t}"),
    ] {
        let resp = upsert_source(&app, &source, body).await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{source} → 400");
    }
    assert_eq!(rows_in(&lt, "personal:default").await.len(), 1, "零写入");

    // 存量伪造行（写面拒绝保留指针之前经写面造出）：不先拒就会走更新臂改写它
    let legacy_body = "写面拒绝保留指针之前的伪造行正文，长度足够通过校验";
    let legacy = lt
        .store
        .add_memory(&NewMemory {
            body: legacy_body.into(),
            sources: vec![pointer.clone()],
            ..Default::default()
        })
        .await
        .unwrap();
    let before = last_accessed(&lt, &legacy.id).await;
    assert_eq!(before, None, "夹具自证：存量行的 last_accessed_at 起初为空");
    let resp = upsert_source(&app, &pointer, body).await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "有存量行也 400");
    assert_eq!(
        last_accessed(&lt, &legacy.id).await,
        before,
        "入口先于判存探测：被拒的请求不触行 recency"
    );
    let fresh = lt.get(&legacy.id).await.unwrap().unwrap();
    assert_eq!(fresh.body, legacy_body, "存量伪造行不被改写");

    // 正向对照：其余 `lt:` 打头的 source 照常新建（入口只拒两个保留前缀）
    let resp = upsert_source(&app, "lt:file:a.md", "普通条目的正文，长度足够通过校验").await;
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "lt: 打头的普通 source 照常 upsert"
    );
    assert_eq!(json_body(resp).await["created"], true, "新建");
}

/// 双用户链路（回归）：普通用户经写面造不出指向他人 scope 的提案行——
/// save 400、本人库零行；库里留着写面拒绝保留指针之前的伪造行（经存储层
/// 直种）时，批准仍 422、他人目标不动。
#[tokio::test]
async fn user_cannot_forge_cross_scope_proposal_via_write_face() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let bob = create_user(&app, BOOTSTRAP, "bob").await;
    let victim_body = "他人个人库里的目标记忆，长度足够通过校验";
    let victim = make_target(&app, victim_body).await;

    let resp = bearer(
        &app,
        &bob,
        "POST",
        "/api/memories",
        &format!(
            r#"{{"type":"episodic","body":"伪造提案行的正文，长度足够通过校验","sources":["lt:edit:{victim}"]}}"#
        ),
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::BAD_REQUEST,
        "写面带保留指针 → 400"
    );
    assert!(rows_in(&lt, "personal:bob").await.is_empty(), "本人库零行");

    // 存量伪造行：批准仍被 apply 事务的同 scope 守卫拒
    let legacy = lt
        .store
        .add_memory(&NewMemory {
            body: "写面拒绝保留指针之前的伪造行正文，长度足够通过校验".into(),
            scope: "personal:bob".into(),
            sources: vec![format!("lt:edit:{victim}")],
            ..Default::default()
        })
        .await
        .unwrap();
    let resp = bearer(
        &app,
        &bob,
        "POST",
        &format!("/api/memories/{}/status", legacy.id),
        r#"{"status":"active"}"#,
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::UNPROCESSABLE_ENTITY,
        "存量伪造行批准 → 422：{}",
        body_string(resp).await
    );
    let fresh = lt.get(&victim).await.unwrap().unwrap();
    assert_eq!(fresh.body, victim_body, "他人目标不动");
    assert_eq!(fresh.status, MemoryStatus::Active, "他人目标状态不动");
}

/// 次序：入口守卫在 writer 门之前——对目标 scope 只有读权的用户带保留指针
/// 来 upsert 答 400（不是 403）；同一身份换普通 source 仍被 writer 门 403。
#[tokio::test]
async fn upsert_reserved_pointer_is_rejected_before_the_writer_gate() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let bob = create_user(&app, BOOTSTRAP, "bob").await;
    let t = make_target(&app, "只读次序用例的目标记忆，长度足够通过校验").await;
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PUT",
        "/api/acl/personal:default",
        r#"{"user":"bob","role":"reader"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "ACL 限 reader 应落行");
    // 夹具自证：bob 对 personal:default 确有读权（读得到夹具的目标行）
    let resp = bearer(&app, &bob, "GET", &format!("/api/memories/{t}"), "").await;
    assert_eq!(resp.status(), StatusCode::OK, "reader 读得到目标 scope");
    let call = |source: &str| {
        format!(
            r#"{{"source":"{source}","scope":"personal:default","body":"只读用户的写入正文，长度足够通过校验","mtime":9999999999.0}}"#
        )
    };
    let resp = bearer(
        &app,
        &bob,
        "POST",
        "/api/memories/upsert-by-source",
        &call("lt:edit:"),
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::BAD_REQUEST,
        "入口 400 先于 writer 门 403：{}",
        body_string(resp).await
    );
    // 同一身份、普通 source：writer 门照旧 403（门还在）
    let resp = bearer(
        &app,
        &bob,
        "POST",
        "/api/memories/upsert-by-source",
        &call("lt:file:a.md"),
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::FORBIDDEN,
        "普通 source 仍被 writer 门拒：{}",
        body_string(resp).await
    );
    // 两都被拒：请求写的 scope 里只有夹具的目标行，bob 的本人库零行
    assert_eq!(
        rows_in(&lt, "personal:default").await.len(),
        1,
        "personal:default 零新行"
    );
    assert!(rows_in(&lt, "personal:bob").await.is_empty(), "本人库零行");
}
````


第 2 处 —— 文件：`crates/lingtai-mcp/src/lib_tests.rs`——找到下面这段锚点（须恰出现一次），在它**之前**插入下面的文本：

````rust
    /// 授权拒绝断言共用：invalid_params + 「身份无权」文案（不静默改写）。
    /// Ok 型走 `.err()`（免 Debug 约束——rmcp::Json 无 Debug 实现）。
    fn assert_denied<T>(res: Result<T, ErrorData>, ctx: &str) {
````

````rust

    /// direct 形态的保留指针拒绝（判定在工具层，两形态同为 invalid_params；
    /// 网关形态见 tests/rest.rs）：两族、裸前缀、嵌套前缀、两族并存、混在
    /// 普通条目里都拒——invalid_params + 文案点名条目 + 零行；其余照常入库。
    #[tokio::test]
    async fn memory_add_rejects_reserved_proposal_pointers() {
        use lingtai_types::model::{
            DEPRECATE_PROPOSAL_POINTER_PREFIX, EDIT_PROPOSAL_POINTER_PREFIX, reserved_pointer_msg,
        };
        let (srv, lt, _dir) = server().await;
        let bob = id("bob", false);
        let add = |sources: Vec<String>| {
            let mut params = add_params(None);
            params.0.sources = Some(sources);
            params
        };
        for entry in [
            format!("{EDIT_PROPOSAL_POINTER_PREFIX}01ABCDEFGH2JKLMNOPQ"),
            format!("{DEPRECATE_PROPOSAL_POINTER_PREFIX}01ABCDEFGH2JKLMNOPQ"),
            EDIT_PROPOSAL_POINTER_PREFIX.to_string(),
            format!("{EDIT_PROPOSAL_POINTER_PREFIX}{DEPRECATE_PROPOSAL_POINTER_PREFIX}x"),
        ] {
            let err = srv
                .memory_add(add(vec![entry.clone()]), bob.clone())
                .await
                .err()
                .unwrap_or_else(|| panic!("{entry} 须被拒绝"));
            assert_eq!(
                err.code,
                ErrorCode::INVALID_PARAMS,
                "{entry} 须 invalid_params"
            );
            assert!(
                err.message.contains(&reserved_pointer_msg(&entry)),
                "{entry} 文案：{}",
                err.message
            );
        }
        let err = srv
            .memory_add(
                add(vec!["file:a.md".to_string(), "lt:deprecate:x".to_string()]),
                bob.clone(),
            )
            .await
            .err()
            .expect("混在普通条目里也拒");
        assert_eq!(
            err.code,
            ErrorCode::INVALID_PARAMS,
            "混在普通条目里也是 invalid_params"
        );
        assert!(
            err.message
                .contains("reserved proposal pointer prefix: lt:deprecate:x"),
            "文案：{}",
            err.message
        );
        // 两族并存也拒，点名第一条保留指针
        let err = srv
            .memory_add(
                add(vec![
                    format!("{EDIT_PROPOSAL_POINTER_PREFIX}01ABCDEFGH2JKLMNOPQ"),
                    format!("{DEPRECATE_PROPOSAL_POINTER_PREFIX}01ABCDEFGH2JKLMNOPQ"),
                ]),
                bob.clone(),
            )
            .await
            .err()
            .expect("两族并存也拒");
        assert_eq!(
            err.code,
            ErrorCode::INVALID_PARAMS,
            "两族并存也是 invalid_params"
        );
        assert!(
            err.message.contains(&format!(
                "reserved proposal pointer prefix: {EDIT_PROPOSAL_POINTER_PREFIX}"
            )),
            "点名第一条保留指针：{}",
            err.message
        );
        assert!(
            lt.store
                .list_memories(None, None, None, None, None, 10, 0)
                .await
                .unwrap()
                .is_empty(),
            "拒绝零写入"
        );

        // 空数组与不传等价：照常入库
        let mut plain = add_params(None);
        plain.0.sources = Some(vec![]);
        srv.memory_add(plain, bob.clone()).await.unwrap();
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


- [ ] **Step 3.2：跑测试，确认只有入口守卫那段红**

Run:

```bash
CARGO_TARGET_DIR=/private/tmp/lt-n5-target cargo test -p lingtai-server --test proposals; CARGO_TARGET_DIR=/private/tmp/lt-n5-target cargo test -p lingtai-mcp --lib memory_add_rejects
```

Expected: server proposals 16 条里红 1：`upsert_by_source_rejects_reserved_pointer_at_entry` 的「有存量行也 400」断言——没有入口守卫时请求走更新臂，答 200 并改写存量行。其余三条新用例与 MCP 那条已绿：save / memory_add / upsert 新建臂都汇于任务 2 的 `MemoryService::add`，它们是端到端层面的回归钉

- [ ] **Step 3.3：写实现**

共 2 处：

第 1 处 —— 文件：`crates/lingtai-server/src/api/memories.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
use lingtai_types::model::{CoreError, Memory, MemoryStatus, MemoryType, NewMemory, ProposalPatch};
````

````rust
use lingtai_types::model::{
    CoreError, Memory, MemoryStatus, MemoryType, NewMemory, ProposalPatch,
    is_reserved_proposal_pointer, reserved_pointer_msg,
};
````


第 2 处 —— 文件：`crates/lingtai-server/src/api/memories.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    let type_ = match MemoryType::from_str(req.type_.as_deref().unwrap_or("episodic")) {
````

````rust
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    // source 是保留的提案指针即拒，先于判存探测：探测按 source 前缀扫全库，
    // 不先拒会多出「某 source 上有没有别人的在途提案」的探测旁路
    if is_reserved_proposal_pointer(&req.source) {
        return error_response(anyhow::Error::new(CoreError::Invalid(
            reserved_pointer_msg(&req.source),
        )));
    }
    let type_ = match MemoryType::from_str(req.type_.as_deref().unwrap_or("episodic")) {
````


- [ ] **Step 3.4：跑测试，确认全绿**

Run:

```bash
CARGO_TARGET_DIR=/private/tmp/lt-n5-target cargo test -p lingtai-server --test proposals; CARGO_TARGET_DIR=/private/tmp/lt-n5-target cargo test -p lingtai-mcp --lib
```

Expected: server proposals 16 / 16；lingtai-mcp lib 全绿（多一条 `memory_add_rejects_reserved_proposal_pointers`）

- [ ] **Step 3.5：提交**

```bash
git -C <检出> add crates/lingtai-server/src/api/memories.rs crates/lingtai-server/tests/proposals.rs crates/lingtai-mcp/src/lib_tests.rs
git -C <检出> commit -F /tmp/lt-n5-ctrl/msg-3.txt
rtk proxy git -C <检出> log --oneline -1 | cut -c1-80
rtk proxy git -C <检出> status --short
```

提交信息见附录 A 的第 3 条；提交后核对：分支是 `write-face-pointer-guard`、父提交是上一步的提交、status 干净。

### Task 4：文档随动（两语）与账本更正

**Files:**
- Modify: `CLAUDE.md`（serve 写入点一条）
- Modify: `docs/api.md`、`docs/api.zh-CN.md`（save 小节、upsert-by-source 分支、提案小节两条、审计留痕小节、`memory_add` 工具表行）
- Modify: `docs/architecture.md`、`docs/architecture.zh-CN.md`（自动审细节、apply 事务守卫段）
- Modify: `docs/configuration.md`、`docs/configuration.zh-CN.md`（`auto_approve_min_confidence` 行）
- Modify: `docs/frozen-contracts.md`、`docs/frozen-contracts.zh-CN.md`（第 14 条后加第 15 条）
- Modify: `docs/specs/README.md`（现存文件表加本批行）
- Modify: `docs/archive/specs/2026-12-18-pinned-apply-precondition.md`（§七-1 补更正与去向）

**Interfaces:**
- Consumes:
  - 任务 1–3 落地的行为
- Produces:
  - 无代码接口

- [ ] **Step 4.1：落文档编辑（二十三处子串替换，两语成对）**

共 23 处：

第 1 处 —— 文件：`CLAUDE.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
（置信度达标的非 procedural 写入同调用内自动批 active；`sources` 带提案指针的行除外——恒留 pending，提案的自动应用只有自动审一条路且带置顶前置条件）；apply 事务内校验提案行与目标同 scope（伪造的跨 scope 提案行 422）
````

````md
（置信度达标的非 procedural 写入同调用内自动批 active；提案的自动应用只有自动审一条路且带置顶前置条件）；写面拒绝保留的提案指针（`sources` 以 `lt:edit:` / `lt:deprecate:` 打头的写入答 400 / `invalid_params`——提案行只经 `propose_*` 出生）；apply 事务内校验提案行与目标同 scope（存量伪造行批准 422）
````


第 2 处 —— 文件：`docs/api.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
A row whose `sources` carries a proposal pointer (`lt:edit:` / `lt:deprecate:`) is exempt too — it stays pending whatever the confidence: the only automatic apply of a proposal is the proposal auto-review, which carries the pin precondition.
````

````md
A write whose `sources` carries a reserved proposal pointer (`lt:edit:` / `lt:deprecate:`) never lands at all: the write face rejects it before the row exists (`400`, nothing written — checked at the backend entry, before extraction and confidence judging, so no model call is spent; see the edit-proposal notes below).
````


第 3 处 —— 文件：`docs/api.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
- new sources fall under the `[governance] require_approval` gate — matching writes land pending, non-matching land active.
````

````md
- new sources fall under the `[governance] require_approval` gate — matching writes land pending, non-matching land active.
- a `source` that starts with a reserved proposal pointer (`lt:edit:` / `lt:deprecate:`) is rejected at the entry — `400`, nothing written, and before the existence probe, so a reserved pointer cannot be used to probe for a pending proposal either (since 2026-12-19).
````


第 4 处 —— 文件：`docs/api.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
Write-face rows carrying a proposal pointer (`lt:edit:` / `lt:deprecate:`) never enter the confidence auto-approval (they stay pending); rejecting such pointers at the write faces themselves is on the follow-up list.
````

````md
Since 2026-12-19 the write faces reject a reserved proposal pointer outright: REST save, MCP `memory_add` (both forms) and upsert-by-source answer `400` / `invalid_params` when a `sources` entry starts with `lt:edit:` or `lt:deprecate:` (the bare prefix and a nested prefix included), naming the entry — proposal rows are born only through `propose_*`. On MCP the check is made in the tool layer, so the `lingtai local` gateway answers `invalid_params` as well, not the `internal_error` it gives an upstream rejection. PATCH never adds one (it reuses the row's existing `sources`). A forged row that predates the guard stays in the ledger untouched: approval is still stopped by the same-scope check above, but its other side effects remain — a pending one sits in its owner's review queue and holds the one-open-proposal mutex on its target whichever scope that target is in, one created active through upsert is searchable, and for both the `proposal_target_pinned` backfill (single GET and list) still reads the target (one bit). They are listed under known boundaries in architecture §10; the read-path fix is on the follow-up list.
````


第 5 处 —— 文件：`docs/api.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
atomic facts (additive `extracted_ids`) | `type?, body, title?, scope?, tags?, sources?, confidence?, expires_at?, trigger_at?, occurred_at?` |
````

````md
atomic facts (additive `extracted_ids`); a `sources` entry starting with a reserved proposal pointer (`lt:edit:` / `lt:deprecate:`) is rejected (`invalid_params`, nothing written — checked in the tool layer, so both forms agree; since 2026-12-19) | `type?, body, title?, scope?, tags?, sources?, confidence?, expires_at?, trigger_at?, occurred_at?` |
````


第 6 处 —— 文件：`docs/api.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
`sources` 带提案指针（`lt:edit:` / `lt:deprecate:`）的行同样豁免——不论置信度恒留 pending：提案的自动应用只有提案自动审一条路，且带置顶前置条件。
````

````md
`sources` 带保留提案指针（`lt:edit:` / `lt:deprecate:`）的写入根本落不了库：写面在行存在之前就拒（`400`、零写入——判定在后端入口，先于抽取与置信度判定，不花模型调用；见下文 edit-proposal 小节）。
````


第 7 处 —— 文件：`docs/api.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
- 新 source 受 `[governance] require_approval` 门禁约束——命中范围的写入落 pending，未命中的直接落 active。
````

````md
- 新 source 受 `[governance] require_approval` 门禁约束——命中范围的写入落 pending，未命中的直接落 active。
- `source` 以保留的提案指针打头（`lt:edit:` / `lt:deprecate:`）在入口即拒——`400`、零写入，且先于判存探测，所以保留指针也探不出有没有在途提案（2026-12-19 起）。
````


第 8 处 —— 文件：`docs/api.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
写面自带提案指针（`lt:edit:` / `lt:deprecate:`）的行不进置信度自动批（恒留 pending）；在写面入口直接拒绝这类指针已记后续账。
````

````md
2026-12-19 起写面直接拒绝保留的提案指针：REST save、MCP `memory_add`（两形态）与 upsert-by-source 遇 `sources` 里以 `lt:edit:` 或 `lt:deprecate:` 打头的条目（含裸前缀与嵌套前缀）答 `400` / `invalid_params`，文案点名该条目——提案行只经 `propose_*` 出生。MCP 的判定在工具层，所以 `lingtai local` 网关同样答 `invalid_params`（而不是它对上游拒绝一贯答的 `internal_error`）。PATCH 沿用行上既有的 `sources`，不会新增。守卫之前落库的伪造行留在底账里不动：批准仍被上面的同 scope 检查拦下，但其余旁效还在——pending 形态的留在属主的待审队列里、占着目标行上的单开互斥（不论目标在哪个 scope）；经 upsert 造出的 active 形态可检索；两种形态的单条与列表 `proposal_target_pinned` 回填都仍会为它读目标（1 bit）。清单见 architecture §10 已知边界，读路径修复记在后续账。
````


第 9 处 —— 文件：`docs/api.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
（additive `extracted_ids`） | `type?, body, title?, scope?, tags?, sources?, confidence?, expires_at?, trigger_at?, occurred_at?` |
````

````md
（additive `extracted_ids`）；`sources` 里以保留的提案指针（`lt:edit:` / `lt:deprecate:`）打头的条目被拒（`invalid_params`、零写入——判定在工具层、两形态一致；2026-12-19 起） | `type?, body, title?, scope?, tags?, sources?, confidence?, expires_at?, trigger_at?, occurred_at?` |
````


第 10 处 —— 文件：`docs/architecture.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
A row whose `sources` carries a proposal pointer (`lt:edit:` / `lt:deprecate:` — client-writable on the write faces) never enters this confidence auto-approval and stays pending: the only automatic apply of a proposal is the proposal auto-review below, which carries the pin precondition (since 2026-12-18).
````

````md
A write whose `sources` carries a reserved proposal pointer (`lt:edit:` / `lt:deprecate:`) never gets this far: `MemoryService::add` — the choke point every write face funnels through — rejects it before the ledger write, and `MemoryService::update` rejects a reserved pointer the old row did not already carry (`CoreError::Invalid`, since 2026-12-19); the direct backend checks it again at its own entry (`DirectBackend::add` — the path REST save takes), before extraction and confidence judging, so a rejected write never spends a model call; MCP checks the same pair in the tool layer before any backend is reached, so both forms answer `invalid_params`. Proposal rows are born only through `propose_*`, so the only automatic apply of a proposal is the proposal auto-review below, which carries the pin precondition.
````


第 11 处 —— 文件：`docs/architecture.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
`sources` 里带提案指针的行（`lt:edit:` / `lt:deprecate:`——写面的 `sources` 客户端可带）不进这道置信度自动批、恒留 pending：提案的自动应用只有下文的提案自动审一条路，且带置顶前置条件（2026-12-18 起）。
````

````md
`sources` 里带保留提案指针（`lt:edit:` / `lt:deprecate:`）的写入走不到这里：所有写面汇于的 `MemoryService::add` 在落库前就拒，`MemoryService::update` 拒旧值里没有的保留指针（`CoreError::Invalid`，2026-12-19 起）；direct 后端在自己的入口（`DirectBackend::add`——REST save 走的就是这里）再判一次，先于抽取与置信度判定，被拒的写入不花模型调用；MCP 在调后端之前用同一对函数在工具层判，两形态同答 `invalid_params`。提案行只经 `propose_*` 出生，所以提案的自动应用只有下文的提案自动审一条路，且带置顶前置条件。
````


第 12 处 —— 文件：`docs/configuration.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
So are rows whose `sources` carry a proposal pointer (`lt:edit:` / `lt:deprecate:`) — they stay pending whatever the confidence (the only automatic apply of a proposal is the proposal auto-review, which carries the pin precondition).
````

````md
A write whose `sources` carries a reserved proposal pointer (`lt:edit:` / `lt:deprecate:`) never reaches this policy: the write faces reject it before the row exists (`400` / `invalid_params`; the only automatic apply of a proposal is the proposal auto-review, which carries the pin precondition).
````


第 13 处 —— 文件：`docs/configuration.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
`sources` 带提案指针（`lt:edit:` / `lt:deprecate:`）的行同样豁免——不论置信度恒留 pending（提案的自动应用只有提案自动审一条路，且带置顶前置条件）。
````

````md
`sources` 带保留提案指针（`lt:edit:` / `lt:deprecate:`）的写入到不了这道策略——写面在落库前就拒（`400` / `invalid_params`；提案的自动应用只有提案自动审一条路，且带置顶前置条件）。
````


第 14 处 —— 文件：`docs/frozen-contracts.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
and the guard keeps that scope equal to the target's.
````

````md
and the guard keeps that scope equal to the target's.
15. **Announced wire tightening on the write faces** (2026-12-19, the write-face pointer guard batch): a write whose `sources` carries a reserved proposal pointer — an entry starting with `lt:edit:` or `lt:deprecate:`, the bare prefix and a nested prefix included — is rejected instead of landing pending. REST save and upsert-by-source answer `400`, MCP `memory_add` (both forms) answers `invalid_params` — the check is made in the tool layer, so the `lingtai local` gateway does not turn it into the `internal_error` it gives an upstream rejection; the message names the offending entry and nothing is written. upsert-by-source rejects at the entry, before its existence probe. PATCH is unaffected (it reuses the row's existing `sources`). The proposal auto-review is unaffected: proposal rows are born only through `propose_*`. A forged row that predates this item stays in the ledger untouched: approval is still rejected by item 14's same-scope guard (422), but its other side effects remain (a pending one stays in its owner's review queue and holds the one-open-proposal mutex on its target across scopes; one created active through upsert is searchable; for both the `proposal_target_pinned` backfill still reads the target).
````


第 15 处 —— 文件：`docs/frozen-contracts.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
守卫让那个 scope 恒等于目标所在 scope。
````

````md
守卫让那个 scope 恒等于目标所在 scope。
15. **写面的预告性收紧**（2026-12-19，写面拒绝保留的提案指针批）：`sources` 带保留提案指针的写入——以 `lt:edit:` 或 `lt:deprecate:` 打头的条目，含裸前缀与嵌套前缀——由「落 pending」改为拒绝。REST save 与 upsert-by-source 答 `400`，MCP `memory_add`（两形态）答 `invalid_params`——判定在工具层，`lingtai local` 网关不会像对上游拒绝那样把它包成 `internal_error`；文案点名该条目，零写入。upsert-by-source 在入口即拒，先于判存探测。PATCH 不受影响（沿用行上既有的 `sources`）。提案自动审不受影响：提案行只经 `propose_*` 出生。本条之前落库的伪造行留在底账里不动：批准时仍被第 14 条的同 scope 守卫拒（422），但其余旁效还在（pending 形态的留在属主待审队列里、跨 scope 占着目标行上的单开互斥；经 upsert 造出的 active 形态可检索；两种形态的 `proposal_target_pinned` 回填都仍会为它读目标）。
````


第 16 处 —— 文件：`docs/specs/README.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md

## 约定
````

````md
| `2026-12-18-write-face-pointer-guard.md` | 批 N 五级：写面拒绝保留的提案指针（提案行只经 `propose_*` 出生）——规格；执行轨迹与门读数在 §六 | 实施中（2026-12-18 开工，分支 `write-face-pointer-guard`，基线 main `4442320d`） |

## 约定
````


第 17 处 —— 文件：`docs/archive/specs/2026-12-18-pinned-apply-precondition.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
`/status` 在 apply 前对目标行 scope 再判 Admin（403，顺带收掉存在性探测）；越权尝试留痕。
````

````md
`/status` 在 apply 前对目标行 scope 再判 Admin（403，顺带收掉存在性探测）；越权尝试留痕。**更正与去向（2026-12-18，批 N 五级开工普查）**：上文「`lingtai-mcp/src/lib_tests.rs`（19 处指针）、`tests/direct.rs`（9）、`tests/smoke_stdio.rs`、`lingtai-server/tests/mcp_identity.rs`（6）、`tests/mcp_team_access.rs` 等用指针造数据」是按字面量计数得出的，不实——经写面造指针行的只有 `lingtai-memory/tests/proposals.rs` 的两条本批用例，其余是 `propose_*` 合法流程的断言或纯函数用例。第 1 条与「REST 面的双用户跨 scope 回归用例」已由批 N 五级落地（`2026-12-18-write-face-pointer-guard.md`）；`/status` 对目标行再判 Admin、越权尝试留痕、存量伪造行的巡检记在该规格 §七。
````


第 18 处 —— 文件：`docs/api.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
proposal rows are always created in the target's scope, write faces accept client-supplied `sources`, and approval rights are checked on the proposal row's scope — the guard makes that scope the target's.
````

````md
proposal rows are always created in the target's scope and approval rights are checked on the proposal row's scope; a client-supplied pointer can only be a forged row from before the write faces started rejecting reserved pointers — the guard makes that scope the target's.
````


第 19 处 —— 文件：`docs/api.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
合法提案行恒创建在目标所在 scope，写面接受客户端自带的 `sources`，批准权查的是提案行所在 scope——守卫让那个 scope 恒等于目标所在 scope。
````

````md
合法提案行恒创建在目标所在 scope，批准权查的是提案行所在 scope；客户端自带的指针只可能是写面开始拒绝保留指针之前的伪造行——守卫让那个 scope 恒等于目标所在 scope。
````


第 20 处 —— 文件：`docs/api.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
and write-face rows carrying a proposal pointer never enter the confidence auto-approval
````

````md
and the write faces reject a reserved proposal pointer outright — no such row can enter the confidence auto-approval
````


第 21 处 —— 文件：`docs/api.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
写面自带提案指针的行不进置信度自动批）
````

````md
写面直接拒绝保留的提案指针，这样的行进不了置信度自动批）
````


第 22 处 —— 文件：`docs/architecture.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
write faces accept client-supplied `sources`, and approval rights are checked on the proposal row's scope; the guard makes that scope the target's; a mismatch answers 422
````

````md
approval rights are checked on the proposal row's scope, and a client-supplied pointer can only be a row forged before the write faces started rejecting reserved proposal pointers (`MemoryService::add` / `update`); the guard makes that scope the target's; a mismatch answers 422
````


第 23 处 —— 文件：`docs/architecture.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
写面接受客户端自带的 `sources`，批准权查的是提案行所在 scope；守卫让那个 scope 恒等于目标所在 scope；不符答 422
````

````md
批准权查的是提案行所在 scope，客户端自带的指针只可能是写面开始拒绝保留提案指针（`MemoryService::add` / `update`）之前的伪造行；守卫让那个 scope 恒等于目标所在 scope；不符答 422
````


- [ ] **Step 4.2：终扫旧句、核两语成对**

Run:

```bash
grep -n 'is exempt too\|on the follow-up list\|同样豁免——不论置信度\|已记后续账\|带提案指针的行除外\|carries a proposal pointer) never enter\|不进置信度自动批）\|write faces accept client-supplied\|写面接受客户端自带的' CLAUDE.md docs/api.md docs/api.zh-CN.md docs/architecture.md docs/architecture.zh-CN.md docs/configuration.md docs/configuration.zh-CN.md; git -C <检出> diff --stat
```

Expected: 第一条 grep 零命中（旧句的专属片段；`docs/frozen-contracts*.md` 第 14 条是历史档案、不动，不在扫描面内；「恒留 pending」在置顶 / 团队库的语境里是合法用法，不作扫描词）；`git diff --stat` 是 11 个文档文件（另有重生成的计划文件）

- [ ] **Step 4.3：提交**

```bash
git -C <检出> add CLAUDE.md docs
git -C <检出> commit -F /tmp/lt-n5-ctrl/msg-4.txt
rtk proxy git -C <检出> log --oneline -1 | cut -c1-80
rtk proxy git -C <检出> status --short
```

提交信息见附录 A 的第 4 条；提交后核对：分支是 `write-face-pointer-guard`、父提交是上一步的提交、status 干净。

### Task 5：审查修复、测试加固与变异核验

**Files:**
- Modify: `crates/lingtai-memory/src/service.rs`——`update` 守卫先判有无保留指针，命中才静默读旧值（任务审查 Minor）
- Modify: `crates/lingtai-memory/tests/proposals.rs`——`update` 用例的拒绝清单补裸前缀与嵌套前缀（任务审查 Minor）
- Modify: `crates/lingtai-types/src/model.rs`——单元用例的负例清单补一条「指针出现在条目中部」
- Modify: `crates/lingtai-server/tests/proposals.rs`——upsert 用例的正向对照换成 `lt:` 打头的普通 source
- Modify: `crates/lingtai-mcp/src/lib_tests.rs`——混入普通条目那条断言补错误码（任务审查 Minor）

**Interfaces:**
- Consumes:
  - 任务 1–3 的实现
- Produces:
  - 无代码接口（守卫只改求值次序，对外行为不变）

- [ ] **Step 5.1：两处审查修复 + 三处测试加固**

共 5 处：

第 1 处 —— 文件：`crates/lingtai-memory/src/service.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
        if let Some(old) = self.store.memories().get_memory_quiet(id).await?
            && let Some(entry) = m
````

````rust
        if m.sources.iter().any(|s| is_reserved_proposal_pointer(s))
            && let Some(old) = self.store.memories().get_memory_quiet(id).await?
            && let Some(entry) = m
````


第 2 处 —— 文件：`crates/lingtai-memory/tests/proposals.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
        format!("{DEPRECATE_PROPOSAL_POINTER_PREFIX}{}", t.id),
    ] {
        let mut m = default_episodic("personal:u1");
````

````rust
        format!("{DEPRECATE_PROPOSAL_POINTER_PREFIX}{}", t.id),
        DEPRECATE_PROPOSAL_POINTER_PREFIX.to_string(),
        format!("{EDIT_PROPOSAL_POINTER_PREFIX}{DEPRECATE_PROPOSAL_POINTER_PREFIX}x"),
    ] {
        let mut m = default_episodic("personal:u1");
````


第 3 处 —— 文件：`crates/lingtai-types/src/model.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
            "lt:edits:01AB",
            "lt:",
            "file:a.md",
````

````rust
            "lt:edits:01AB",
            "lt:",
            "file:a.md",
            "file:lt:edit:01AB",
````


第 4 处 —— 文件：`crates/lingtai-server/tests/proposals.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
    // 正向对照：普通 source 照常新建
    let resp = upsert_source(&app, "file:a.md", "普通条目的正文，长度足够通过校验").await;
    assert_eq!(resp.status(), StatusCode::OK, "普通 source 照常 upsert");
````

````rust
    // 正向对照：其余 `lt:` 打头的 source 照常新建（入口只拒两个保留前缀）
    let resp = upsert_source(&app, "lt:file:a.md", "普通条目的正文，长度足够通过校验").await;
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "lt: 打头的普通 source 照常 upsert"
    );
````


第 5 处 —— 文件：`crates/lingtai-mcp/src/lib_tests.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
            .expect("混在普通条目里也拒");
````

````rust
            .expect("混在普通条目里也拒");
        assert_eq!(
            err.code,
            ErrorCode::INVALID_PARAMS,
            "混在普通条目里也是 invalid_params"
        );
````


- [ ] **Step 5.2：跑测试，确认全绿**

Run:

```bash
CARGO_TARGET_DIR=/private/tmp/lt-n5-target cargo test -p lingtai-types; CARGO_TARGET_DIR=/private/tmp/lt-n5-target cargo test -p lingtai-memory --test proposals; CARGO_TARGET_DIR=/private/tmp/lt-n5-target cargo test -p lingtai-server --test proposals; CARGO_TARGET_DIR=/private/tmp/lt-n5-target cargo test -p lingtai-mcp --lib
```

Expected: lingtai-types 29 / 29；memory proposals 19 / 19；server proposals 16 / 16；lingtai-mcp lib 60 / 60——五处加固对现行实现恒绿，它们的用处是杀下面的变异

- [ ] **Step 5.3：提交**

```bash
git -C <检出> add crates/lingtai-memory/src/service.rs crates/lingtai-memory/tests/proposals.rs crates/lingtai-types/src/model.rs crates/lingtai-server/tests/proposals.rs crates/lingtai-mcp/src/lib_tests.rs
git -C <检出> commit -F /tmp/lt-n5-ctrl/msg-5.txt
rtk proxy git -C <检出> log --oneline -1 | cut -c1-80
rtk proxy git -C <检出> status --short
```

提交信息见附录 A 的第 5 条；提交后核对：分支是 `write-face-pointer-guard`、父提交是上一步的提交、status 干净。

- [ ] **Step 5.4：变异核验（在独立检出 /private/tmp/lt-n5-mut、独立缓存 /private/tmp/lt-n5-target-mut 上跑，不与本批检出共用缓存——两棵树共用一个 target 目录时 cargo 会复用对方的测试二进制）**

Run:

```bash
node /tmp/lt-n5-ctrl/n5/mut.js /private/tmp/lt-n5-mut（逐条：还原 → 改一处 → 跑对应那组测试 → 红 = killed）
```

Expected: 全 killed；survives 的逐条裁定（等价变异写明理由）

| 编号 | 文件 | 改动（旧 → 新） | 跑哪组测试 | 该由谁杀 |
|---|---|---|---|---|
| M1 | `crates/lingtai-types/src/model.rs` | `        \|\| source.starts_with(DEPRECATE_PROPOSAL_POINTER_PREFIX) ⏎ ` → `（空）` | `types` | 单元用例（lt:deprecate: 两形须命中） |
| M2 | `crates/lingtai-types/src/model.rs` | `source.starts_with(EDIT_PROPOSAL_POINTER_PREFIX)` → `source.starts_with("lt:edit")` | `types` | 单元用例（lt:edits:01AB 不得命中） |
| M3 | `crates/lingtai-types/src/model.rs` | `source.starts_with(EDIT_PROPOSAL_POINTER_PREFIX)` → `source.contains(EDIT_PROPOSAL_POINTER_PREFIX)`；`source.starts_with(DEPRECATE_PROPOSAL_POINTER_PREFIX)` → `source.contains(DEPRECATE_PROPOSAL_POINTER_PREFIX)` | `types` | 单元用例（file:lt:edit:01AB 不得命中——任务 5 补的负例） |
| M4 | `crates/lingtai-types/src/model.rs` | `        .find(\|s\| is_reserved_proposal_pointer(s)) ⏎ ` → `        .next() ⏎ ` | `types` | 单元用例（返回命中的那条，不是首条；负例不得命中） |
| M5 | `crates/lingtai-types/src/model.rs` | `format!("sources entry uses a reserved proposal pointer prefix: {entry}")` → `format!("sources entry uses a reserved proposal pointer prefix")` | `types` | 单元用例（文案点名条目） |
| M6 | `crates/lingtai-types/src/model.rs` | `source.starts_with(EDIT_PROPOSAL_POINTER_PREFIX)` → `source.starts_with("lt:")`；`        \|\| source.starts_with(DEPRECATE_PROPOSAL_POINTER_PREFIX) ⏎ ` → `（空）` | `types` | 单元用例（lt:t: / lt:e: / lt:promote: / lt: / 普通串不得命中——过宽判定） |
| M7 | `crates/lingtai-memory/src/service.rs` | `        if let Some(entry) = reserved_proposal_pointer(&m.sources) { ⏎ ` → `        if let Some(entry) = reserved_proposal_pointer(&m.sources).filter(\|_\| false) { ⏎ ` | `memory` | add_rejects_reserved_proposal_pointers（add 守卫失效） |
| M8 | `crates/lingtai-memory/src/service.rs` | `            && let Some(old) = self.store.memories().get_memory_quiet(id).await? ⏎ ` → `            && let Some(old) = self.store.memories().get_memory_quiet(id).await?.filter(\|_\| false) ⏎ ` | `memory` | update_rejects_new_reserved_proposal_pointer（update 守卫失效） |
| M9 | `crates/lingtai-memory/src/service.rs` | `                .find(\|s\| is_reserved_proposal_pointer(s) && !old.sources.contains(s)) ⏎ ` → `                .find(\|s\| is_reserved_proposal_pointer(s)) ⏎ ` | `memory` | update_rejects_new_reserved_proposal_pointer（旧值自带的保留指针被误拒） |
| M10 | `crates/lingtai-server/src/api/memories.rs` | `    if is_reserved_proposal_pointer(&req.source) { ⏎ ` → `    if false { ⏎ ` | `server` | upsert_by_source_rejects_reserved_pointer_at_entry（入口守卫失效：有存量行答 200 并被改写） |
| M11 | `crates/lingtai-server/src/api/memories.rs` | `    if is_reserved_proposal_pointer(&req.source) { ⏎ ` → `    if false { ⏎ `；`    let res: anyhow::Result<UpsertAction> = async { ⏎ ` → `    if is_reserved_proposal_pointer(&req.source) { ⏎         return error_response(anyhow::Error::new(CoreError::Invalid( ⏎             reserved_pointer_msg(&req.source), ⏎         ))); ⏎     } ⏎     let res: anyhow::Result<UpsertAction> = async { ⏎ ` | `server` | upsert_by_source_rejects_reserved_pointer_at_entry（守卫挪到判存探测之后：被拒的请求触了行 recency） |
| M12 | `crates/lingtai-server/src/api/memories.rs` | `    if is_reserved_proposal_pointer(&req.source) { ⏎ ` → `    if req.source.starts_with("lt:") { ⏎ ` | `server` | upsert_by_source_rejects_reserved_pointer_at_entry（入口判定过宽——任务 5 把正向对照换成 lt:file:a.md） |
| M13 | `crates/lingtai-memory/src/service.rs` | `        if m.sources.iter().any(\|s\| is_reserved_proposal_pointer(s)) ⏎ ` → `        if m.sources.iter().any(\|_\| false) ⏎ ` | `memory` | update_rejects_new_reserved_proposal_pointer（短路条件恒假：update 守卫失效） |

「跑哪组测试」对应 mut.js 里的分组：types = `cargo test -p lingtai-types reserved_proposal_pointer`，memory = `cargo test -p lingtai-memory --test proposals`，server = `cargo test -p lingtai-server --test proposals`，mcp = `cargo test -p lingtai-mcp --test rest rest_memory_add_rejects_reserved_pointer`（网关形态），mcpl = `cargo test -p lingtai-mcp --lib memory_add_rejects`（direct 形态单测），mcpd = `cargo test -p lingtai-mcp --test direct memory_add_reserved_pointer_skips`（抽取不调用）。

### Task 6：整分支终审的修复波次（I-1 / I-2 文档 / Minor 采纳项）

**Files:**
- Modify: `crates/lingtai-mcp/src/lib.rs`——`memory_add` 加工具层判定（两形态同为 invalid_params）；导入两个函数
- Modify: `crates/lingtai-mcp/tests/rest.rs`——追加网关形态用例（上游零命中）
- Modify: `crates/lingtai-mcp/tests/direct.rs`——追加「带保留指针的长正文不耗抽取调用」用例
- Modify: `crates/lingtai-mcp/src/lib_tests.rs`——用例文档改写、补两族并存一条
- Modify: `crates/lingtai-memory/tests/proposals.rs`——写面用例补两族并存；编辑面用例补组合情形与「被拒不触 recency」
- Modify: `crates/lingtai-types/src/model.rs`——两处注释的「双前缀」改「嵌套前缀」
- Modify: `crates/lingtai-store/src/sqlite/memories.rs` / `crates/lingtai-store/src/pg/memories.rs` / `crates/lingtai-memory/src/service.rs`——三处旧注释措辞（Minor M-1）
- Modify: `crates/lingtai-server/tests/proposals.rs`——追加「入口守卫先于 writer 门」次序用例（Minor M-4）

**Interfaces:**
- Consumes:
  - 任务 1 的 `reserved_proposal_pointer` / `reserved_pointer_msg`
- Produces:
  - 无新接口（工具层判定与领域咽口同一对函数、同一文案）

- [ ] **Step 6.1：先落测试（红）**

共 8 处：

第 1 处 —— 文件：`crates/lingtai-mcp/tests/rest.rs`——把下面的文本接在文件末尾（文件以换行结尾，文本以空行开头）：

````rust

/// 网关形态（`lingtai local` = MemServer + RestBackend）的保留指针拒绝：
/// 判定在工具层——`sources` 带保留提案指针时不出上游（`POST /api/memories`
/// 零命中），答 INVALID_PARAMS 且文案点名条目；普通 source 照常出上游。
/// 判定若只在领域咽口，网关会把上游 400 包成 internal_error。
#[tokio::test]
async fn rest_memory_add_rejects_reserved_pointer_in_tool_layer() -> anyhow::Result<()> {
    use lingtai_types::model::{
        DEPRECATE_PROPOSAL_POINTER_PREFIX, EDIT_PROPOSAL_POINTER_PREFIX, reserved_pointer_msg,
    };
    let server = MockServer::start().await;
    let edit = format!("{EDIT_PROPOSAL_POINTER_PREFIX}01ABCDEFGH2JKLMNOPQ");
    let deprecate = format!("{DEPRECATE_PROPOSAL_POINTER_PREFIX}01ABCDEFGH2JKLMNOPQ");
    let cases: Vec<Vec<String>> = vec![
        vec![edit.clone()],
        vec![deprecate.clone()],
        vec![format!(
            "{EDIT_PROPOSAL_POINTER_PREFIX}{DEPRECATE_PROPOSAL_POINTER_PREFIX}x"
        )],
        vec!["file:a.md".to_string(), "lt:deprecate:x".to_string()],
    ];
    // 带保留指针的请求一次都不该出上游（命中即 verify 红）
    for sources in &cases {
        Mock::given(method("POST"))
            .and(path("/api/memories"))
            .and(matchers::body_partial_json(
                serde_json::json!({ "sources": sources }),
            ))
            .respond_with(ResponseTemplate::new(400).set_body_json(serde_json::json!({
                "error": "upstream must not be reached"
            })))
            .expect(0)
            .mount(&server)
            .await;
    }
    // 正向对照：普通 source 照常出上游（应答带上游回的 sources）
    let mut plain = dto_json("01JD6WQ0MV7Z2XK5N8YTF3ABCD");
    plain["sources"] = serde_json::json!(["lt:file:a.md"]);
    Mock::given(method("POST"))
        .and(path("/api/memories"))
        .and(matchers::body_partial_json(serde_json::json!({
            "sources": ["lt:file:a.md"]
        })))
        .respond_with(ResponseTemplate::new(201).set_body_json(plain))
        .expect(1)
        .mount(&server)
        .await;

    let backend = Arc::new(RestBackend {
        base: reqwest::Url::parse(&server.uri())?,
        auth_token: None,

        timeout: None,
    });
    let ms = MemServer::new(backend, "personal:default");
    let (server_transport, client_transport) = tokio::io::duplex(4096);
    let server_handle = tokio::spawn(async move {
        ms.serve(server_transport).await?.waiting().await?;
        anyhow::Ok(())
    });
    let client = ().serve(client_transport).await?;
    let call = |sources: serde_json::Value| {
        CallToolRequestParams::new("memory_add").with_arguments(
            serde_json::json!({
                "type": "episodic",
                "body": "网关形态的写入正文",
                "sources": sources,
            })
            .as_object()
            .unwrap()
            .clone(),
        )
    };
    for sources in &cases {
        let named = sources
            .iter()
            .find(|s| {
                s.starts_with(EDIT_PROPOSAL_POINTER_PREFIX)
                    || s.starts_with(DEPRECATE_PROPOSAL_POINTER_PREFIX)
            })
            .expect("每条用例都带保留指针");
        let err = match client.call_tool(call(serde_json::json!(sources))).await {
            Err(rmcp::ServiceError::McpError(e)) => e,
            Err(other) => panic!("{sources:?} 须是工具错，实际：{other}"),
            Ok(_) => panic!("{sources:?} 须被拒绝"),
        };
        assert_eq!(
            err.code,
            rmcp::model::ErrorCode::INVALID_PARAMS,
            "{sources:?} 须 invalid_params：{err}"
        );
        assert!(
            err.message.contains(&reserved_pointer_msg(named)),
            "{sources:?} 文案点名条目：{}",
            err.message
        );
    }

    let got = client
        .call_tool(call(serde_json::json!(["lt:file:a.md"])))
        .await?;
    let v = got.structured_content.expect("memory_add 结构化输出");
    assert_eq!(
        v["sources"],
        serde_json::json!(["lt:file:a.md"]),
        "普通 source 照常出上游，应答原样带回：{v}"
    );

    client.cancel().await?;
    server_handle.await??;
    // 拒绝的每条零命中、正向对照恰一次
    server.verify().await;
    Ok(())
}
````


第 2 处 —— 文件：`crates/lingtai-mcp/tests/direct.rs`——找到下面这段锚点（须恰出现一次），在它**之前**插入下面的文本：

````rust
/// 未注入 extractor（缺省 None）→ 长文本也直通现状路径（零漂移）。
````

````rust
/// 保留指针的长正文不耗抽取调用：`memory_add` 在工具层拒，到不了
/// `DirectBackend::add` 的抽取分支——判定若只在领域咽口，带指针的长正文
/// 会先花掉一次 LLM 拆分才被拒（这里钉住：`/chat/completions` 零命中）。
/// 页内正向对照：同一装配换成普通 source 的长正文会花一次抽取。
#[tokio::test]
async fn memory_add_reserved_pointer_skips_the_extract_call() -> anyhow::Result<()> {
    use lingtai_types::model::{EDIT_PROPOSAL_POINTER_PREFIX, reserved_pointer_msg};
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let llm = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&llm)
        .await;
    let cfg = ChatCfg {
        base_url: llm.uri(),
        model: "m".into(),
        api_key: None,
        enable_thinking: None,
    };
    let ex = AddExtractor::new(
        ChatClient::new(&cfg).unwrap(),
        ExtractCfg {
            min_chars: 10,
            max_items: 8,
        },
    );
    let b = DirectBackend::with_defaults(lt.clone()).with_extractor(Some(Arc::new(ex)));
    // 抽取器槽位留在手上：页内正向对照要换抽取器（后端随后被 Arc 包进服务器）
    let slot = b.extractor_slot();
    let ms = MemServer::new(Arc::new(b), "personal:default");
    let (srv_tx, cli_tx) = tokio::io::duplex(4096);
    let srv = tokio::spawn(async move {
        ms.serve(srv_tx).await.unwrap().waiting().await.unwrap();
    });
    let client = ().serve(cli_tx).await?;
    let entry = format!("{EDIT_PROPOSAL_POINTER_PREFIX}01ABCDEFGH2JKLMNOPQ");
    let err = match client
        .call_tool(
            rmcp::model::CallToolRequestParams::new("memory_add").with_arguments(
                serde_json::json!({ "type": "episodic", "body": long_body(), "sources": [entry] })
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        )
        .await
    {
        Err(rmcp::ServiceError::McpError(e)) => e,
        Err(other) => panic!("须是工具错，实际：{other}"),
        Ok(_) => panic!("带保留指针的长正文须被拒"),
    };
    assert_eq!(
        err.code,
        rmcp::model::ErrorCode::INVALID_PARAMS,
        "invalid_params：{err}"
    );
    assert!(
        err.message.contains(&reserved_pointer_msg(&entry)),
        "文案点名条目：{}",
        err.message
    );
    assert!(
        lt.store
            .list_memories(None, None, None, None, None, 10, 0)
            .await
            .unwrap()
            .is_empty(),
        "零写入"
    );

    // 页内正向对照：换上指向另一个假 chat 的抽取器——普通 source 的长正文
    // 照常花一次抽取并拆成多行（夹具自证：抽取器确实接在这条装配上）
    let llm2 = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "choices": [{"message": {"role": "assistant", "content":
                "[{\"body\":\"拆分事实一的正文内容足够长\",\"type\":\"semantic\",\"tags\":[]},{\"body\":\"拆分事实二的正文内容足够长\",\"type\":\"semantic\",\"tags\":[]}]"}}]
        })))
        .expect(1)
        .mount(&llm2)
        .await;
    let cfg2 = ChatCfg {
        base_url: llm2.uri(),
        model: "m".into(),
        api_key: None,
        enable_thinking: None,
    };
    *slot.write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(AddExtractor::new(
        ChatClient::new(&cfg2).unwrap(),
        ExtractCfg {
            min_chars: 10,
            max_items: 8,
        },
    )));
    let got = client
        .call_tool(
            rmcp::model::CallToolRequestParams::new("memory_add").with_arguments(
                serde_json::json!({
                    "type": "episodic",
                    "body": long_body(),
                    "sources": ["lt:file:a.md"],
                })
                .as_object()
                .unwrap()
                .clone(),
            ),
        )
        .await?;
    let v = got.structured_content.expect("memory_add 结构化输出");
    assert_eq!(
        v["extracted_ids"].as_array().map(|a| a.len()),
        Some(2),
        "普通 source 的长正文照常抽取：{v}"
    );

    client.cancel().await?;
    srv.await?;
    // 保留指针那次零命中；正向对照恰一次
    llm.verify().await;
    llm2.verify().await;
    Ok(())
}
````


第 3 处 —— 文件：`crates/lingtai-mcp/src/lib_tests.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
    /// 写面咽口（MCP 两形态同 schema）：`sources` 带保留提案指针 →
    /// invalid_params + 文案点名条目 + 零行；其余 `lt:` 指针族照常入库。
````

````rust
    /// direct 形态的保留指针拒绝（判定在工具层，两形态同为 invalid_params；
    /// 网关形态见 tests/rest.rs）：两族、裸前缀、嵌套前缀、两族并存、混在
    /// 普通条目里都拒——invalid_params + 文案点名条目 + 零行；其余照常入库。
````


第 4 处 —— 文件：`crates/lingtai-mcp/src/lib_tests.rs`——找到下面这段锚点（须恰出现一次），在它**之后**插入下面的文本：

````rust
        assert!(
            err.message
                .contains("reserved proposal pointer prefix: lt:deprecate:x"),
            "文案：{}",
            err.message
        );
````

````rust
        assert!(
            err.message
                .contains("reserved proposal pointer prefix: lt:deprecate:x"),
            "文案：{}",
            err.message
        );
        // 两族并存也拒，点名第一条保留指针
        let err = srv
            .memory_add(
                add(vec![
                    format!("{EDIT_PROPOSAL_POINTER_PREFIX}01ABCDEFGH2JKLMNOPQ"),
                    format!("{DEPRECATE_PROPOSAL_POINTER_PREFIX}01ABCDEFGH2JKLMNOPQ"),
                ]),
                bob.clone(),
            )
            .await
            .err()
            .expect("两族并存也拒");
        assert_eq!(
            err.code,
            ErrorCode::INVALID_PARAMS,
            "两族并存也是 invalid_params"
        );
        assert!(
            err.message.contains(&format!(
                "reserved proposal pointer prefix: {EDIT_PROPOSAL_POINTER_PREFIX}"
            )),
            "点名第一条保留指针：{}",
            err.message
        );
````


第 5 处 —— 文件：`crates/lingtai-memory/tests/proposals.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
/// 写面咽口：`sources` 带保留提案指针（两族、裸前缀、双前缀）的行在落库前
````

````rust
/// 写面咽口：`sources` 带保留提案指针（两族、裸前缀、嵌套前缀、两族并存）
/// 的行在落库前拒——`add` 与经它的 `add_reviewed` 同口径；其余 `lt:`
/// 指针族照常。
````


第 6 处 —— 文件：`crates/lingtai-memory/tests/proposals.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
    cases.push(vec![
        "file:a.md".to_string(),
        format!("{EDIT_PROPOSAL_POINTER_PREFIX}{DEPRECATE_PROPOSAL_POINTER_PREFIX}01AB"),
    ]);
````

````rust
    cases.push(vec![
        "file:a.md".to_string(),
        format!("{EDIT_PROPOSAL_POINTER_PREFIX}{DEPRECATE_PROPOSAL_POINTER_PREFIX}01AB"),
    ]);
    // 两族并存：点名第一条保留指针
    cases.push(vec![
        format!("{EDIT_PROPOSAL_POINTER_PREFIX}{}", t.id),
        format!("{DEPRECATE_PROPOSAL_POINTER_PREFIX}{}", t.id),
    ]);
````


第 7 处 —— 文件：`crates/lingtai-memory/tests/proposals.rs`——找到下面这段锚点（须恰出现一次），从它这一行起截到文件尾，再接上下面的文本：

````rust
/// 编辑咽口：会改 `sources` 的编辑面（upsert 更新臂）把客户端的 source 并进
````

````rust
/// 静默读一行（不触 recency）——「被拒不触行 recency」断言的取数口。
async fn quiet_row(lt: &Lingtai, id: &str) -> Memory {
    lt.store
        .get_memory_quiet(id)
        .await
        .unwrap()
        .expect("行在场")
}

/// 编辑咽口：会改 `sources` 的编辑面（upsert 更新臂）把客户端的 source 并进
/// 既有行后走 `update`——旧值里没有的保留提案指针拒；旧值自带的照常保留
/// （存量行可编辑，合法提案行的 PATCH 沿用旧 sources 不被误拒）。
#[tokio::test]
async fn update_rejects_new_reserved_proposal_pointer() {
    let dir = tempdir();
    let lt = lt(&dir);
    let t = active(&lt, "personal:u1").await;
    let row = lt
        .add(NewMemory {
            sources: vec!["lt:".to_string()],
            ..default_episodic("personal:u1")
        })
        .await
        .unwrap();
    // 新增保留指针 → Invalid 且文案点名条目，行不动、不触行 recency
    let before = quiet_row(&lt, &row.id).await.last_accessed_at;
    for pointer in [
        format!("{EDIT_PROPOSAL_POINTER_PREFIX}{}", t.id),
        format!("{DEPRECATE_PROPOSAL_POINTER_PREFIX}{}", t.id),
        DEPRECATE_PROPOSAL_POINTER_PREFIX.to_string(),
        format!("{EDIT_PROPOSAL_POINTER_PREFIX}{DEPRECATE_PROPOSAL_POINTER_PREFIX}x"),
    ] {
        let mut m = default_episodic("personal:u1");
        m.sources = vec!["lt:".to_string(), pointer.clone()];
        let err = lt
            .update(&row.id, &m, "u1", "upsert")
            .await
            .expect_err("新增保留指针应拒");
        assert!(
            matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Invalid(s))
                if s == &reserved_pointer_msg(&pointer)),
            "Invalid 且文案点名条目：{err:#}"
        );
    }
    let fresh = quiet_row(&lt, &row.id).await;
    assert_eq!(fresh.sources, vec!["lt:".to_string()], "行不动");
    assert_eq!(fresh.body, row.body, "行不动");
    assert_eq!(
        fresh.last_accessed_at, before,
        "被拒不触行 recency（旧值走静默读）"
    );

    // 正向对照：普通 source 照常并入
    let mut m = default_episodic("personal:u1");
    m.sources = vec!["lt:".to_string(), "file:a.md".to_string()];
    let out = lt.update(&row.id, &m, "u1", "upsert").await.unwrap();
    assert_eq!(
        out.sources,
        vec!["lt:".to_string(), "file:a.md".to_string()],
        "普通 source 照常并入"
    );

    // 旧值自带的保留指针照常保留
    let legacy = lt
        .store
        .add_memory(&NewMemory {
            sources: vec![format!("{EDIT_PROPOSAL_POINTER_PREFIX}{}", t.id)],
            ..default_episodic("personal:u1")
        })
        .await
        .unwrap();
    let mut m = default_episodic("personal:u1");
    m.sources = legacy.sources.clone();
    let out = lt.update(&legacy.id, &m, "u1", "patch").await.unwrap();
    assert_eq!(out.sources, legacy.sources, "旧值自带的保留指针照常保留");

    // 组合情形：旧值自带保留指针（存量伪造行），再新增另一个 → 拒并点名
    // 新增的那条，不触行 recency（判成「旧值没有保留指针才拒」会漏掉这里）
    let added = format!("{DEPRECATE_PROPOSAL_POINTER_PREFIX}{}", t.id);
    let mut m = default_episodic("personal:u1");
    m.sources = vec![legacy.sources[0].clone(), added.clone()];
    let before = quiet_row(&lt, &legacy.id).await.last_accessed_at;
    let err = lt
        .update(&legacy.id, &m, "u1", "upsert")
        .await
        .expect_err("旧值有、再新增另一个保留指针应拒");
    assert!(
        matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Invalid(s))
            if s == &reserved_pointer_msg(&added)),
        "Invalid 且点名新增的那条：{err:#}"
    );
    let fresh = quiet_row(&lt, &legacy.id).await;
    assert_eq!(fresh.sources, legacy.sources, "行不动");
    assert_eq!(fresh.last_accessed_at, before, "被拒不触行 recency");
}
````


第 8 处 —— 文件：`crates/lingtai-server/tests/proposals.rs`——把下面的文本接在文件末尾（文件以换行结尾，文本以空行开头）：

````rust

/// 次序：入口守卫在 writer 门之前——对目标 scope 只有读权的用户带保留指针
/// 来 upsert 答 400（不是 403）；同一身份换普通 source 仍被 writer 门 403。
#[tokio::test]
async fn upsert_reserved_pointer_is_rejected_before_the_writer_gate() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let bob = create_user(&app, BOOTSTRAP, "bob").await;
    let t = make_target(&app, "只读次序用例的目标记忆，长度足够通过校验").await;
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PUT",
        "/api/acl/personal:default",
        r#"{"user":"bob","role":"reader"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "ACL 限 reader 应落行");
    // 夹具自证：bob 对 personal:default 确有读权（读得到夹具的目标行）
    let resp = bearer(&app, &bob, "GET", &format!("/api/memories/{t}"), "").await;
    assert_eq!(resp.status(), StatusCode::OK, "reader 读得到目标 scope");
    let call = |source: &str| {
        format!(
            r#"{{"source":"{source}","scope":"personal:default","body":"只读用户的写入正文，长度足够通过校验","mtime":9999999999.0}}"#
        )
    };
    let resp = bearer(
        &app,
        &bob,
        "POST",
        "/api/memories/upsert-by-source",
        &call("lt:edit:"),
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::BAD_REQUEST,
        "入口 400 先于 writer 门 403：{}",
        body_string(resp).await
    );
    // 同一身份、普通 source：writer 门照旧 403（门还在）
    let resp = bearer(
        &app,
        &bob,
        "POST",
        "/api/memories/upsert-by-source",
        &call("lt:file:a.md"),
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::FORBIDDEN,
        "普通 source 仍被 writer 门拒：{}",
        body_string(resp).await
    );
    // 两都被拒：请求写的 scope 里只有夹具的目标行，bob 的本人库零行
    assert_eq!(
        rows_in(&lt, "personal:default").await.len(),
        1,
        "personal:default 零新行"
    );
    assert!(rows_in(&lt, "personal:bob").await.is_empty(), "本人库零行");
}
````


Run:

```bash
CARGO_TARGET_DIR=/private/tmp/lt-n5-target cargo test -p lingtai-mcp --test rest rest_memory_add_rejects_reserved_pointer; CARGO_TARGET_DIR=/private/tmp/lt-n5-target cargo test -p lingtai-mcp --test direct memory_add_reserved_pointer_skips; CARGO_TARGET_DIR=/private/tmp/lt-n5-target cargo test -p lingtai-mcp --lib memory_add_rejects; CARGO_TARGET_DIR=/private/tmp/lt-n5-target cargo test -p lingtai-memory --test proposals; CARGO_TARGET_DIR=/private/tmp/lt-n5-target cargo test -p lingtai-server --test proposals upsert_reserved_pointer_is_rejected_before
```

Expected: 红 2：网关形态用例（上游被命中后答 internal_error——`err.code` 断言红，随后 verify 也红）、抽取用例（`/chat/completions` 被命中一次，verify 红）。其余绿（direct 形态单测、memory proposals 19、server proposals 17）——它们钉的是既有实现，用处是杀下面的变异

- [ ] **Step 6.2：落工具层判定与注释小修**

共 7 处：

第 1 处 —— 文件：`crates/lingtai-mcp/src/lib.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
use lingtai_types::model::ProposalPatch;
````

````rust
use lingtai_types::model::{ProposalPatch, reserved_pointer_msg, reserved_proposal_pointer};
````


第 2 处 —— 文件：`crates/lingtai-mcp/src/lib.rs`——找到下面这段锚点（须恰出现一次），在它**之前**插入下面的文本：

````rust
        let req = MemoryAddRequest {
````

````rust
        // 保留的提案指针在工具层拒（两形态同为 invalid_params）：网关形态
        // 的上游 400 会被包成 internal_error，direct 形态带指针的长正文会
        // 先耗一次抽取调用；领域咽口（MemoryService::add）保留作纵深
        if let Some(entry) = reserved_proposal_pointer(p.sources.as_deref().unwrap_or_default()) {
            return Err(ErrorData::invalid_params(reserved_pointer_msg(entry), None));
        }
````


第 3 处 —— 文件：`crates/lingtai-types/src/model.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
/// id 残形与双前缀）——提案行只经 `propose_*` 出生，写面按前缀拒。
````

````rust
/// id 残形与嵌套前缀）——提案行只经 `propose_*` 出生，写面按前缀拒。
````


第 4 处 —— 文件：`crates/lingtai-types/src/model.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
    /// 保留提案指针判定——按前缀：两族指针、裸前缀、双前缀都命中并返回该
````

````rust
    /// 保留提案指针判定——按前缀：两族指针、裸前缀、嵌套前缀都命中并返回该
````


第 5 处 —— 文件：`crates/lingtai-store/src/sqlite/memories.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
        // 同 scope 守卫：提案行只能作用于本 scope 的目标（合法提案行由
        // propose_* 恒落在目标同 scope；写面的 `sources` 客户端可带指针，
        // 跨 scope 的伪造行在这里拒——批准权查的是提案行所在 scope）
````

````rust
        // 同 scope 守卫：提案行只能作用于本 scope 的目标（合法提案行由
        // propose_* 恒落在目标同 scope；跨 scope 的是写面拒绝保留指针之前
        // 的存量伪造行，或目标 / 提案行事后被迁了 scope——批准权查的是
        // 提案行所在 scope）
````


第 6 处 —— 文件：`crates/lingtai-store/src/pg/memories.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
        // 同 scope 守卫：提案行只能作用于本 scope 的目标（合法提案行由
        // propose_* 恒落在目标同 scope；写面的 `sources` 客户端可带指针，
        // 跨 scope 的伪造行在这里拒——批准权查的是提案行所在 scope）
````

````rust
        // 同 scope 守卫：提案行只能作用于本 scope 的目标（合法提案行由
        // propose_* 恒落在目标同 scope；跨 scope 的是写面拒绝保留指针之前
        // 的存量伪造行，或目标 / 提案行事后被迁了 scope——批准权查的是
        // 提案行所在 scope）
````


第 7 处 —— 文件：`crates/lingtai-memory/src/service.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
                // `target_pinned`：应用时目标已置顶。内置的两条自动路径（自动
                // 审、写面置信度自动批）都进不到这里——true 只出自非内置自动
                // 路径的批准；知情确认以请求是否带键为准，不以 actor 为准
````

````rust
                // `target_pinned`：应用时目标已置顶。内置自动路径进不到这里
                // ——写面已拒带指针的行，提案的自动应用只有自动审一条路、
                // 恒带置顶前置条件；true 只出自非内置自动路径的批准，知情
                // 确认以请求是否带键为准，不以 actor 为准
````


- [ ] **Step 6.3：跑测试，确认全绿；clippy 与 fmt**

Run:

```bash
CARGO_TARGET_DIR=/private/tmp/lt-n5-target cargo test -p lingtai-types; CARGO_TARGET_DIR=/private/tmp/lt-n5-target cargo test -p lingtai-memory --test proposals; CARGO_TARGET_DIR=/private/tmp/lt-n5-target cargo test -p lingtai-server --test proposals; CARGO_TARGET_DIR=/private/tmp/lt-n5-target cargo test -p lingtai-mcp --lib; CARGO_TARGET_DIR=/private/tmp/lt-n5-target cargo test -p lingtai-mcp --test rest; CARGO_TARGET_DIR=/private/tmp/lt-n5-target cargo test -p lingtai-mcp --test direct
```

Expected: types 29；memory proposals 19（两条既有用例各加一段，条数不变）；server proposals 17；lingtai-mcp lib 60、rest +1、direct +1 全绿；clippy（types / store / memory / server / mcp 全目标 `-D warnings`）与 `cargo fmt --check` 清

- [ ] **Step 6.4：提交**

```bash
git -C <检出> add crates
git -C <检出> commit -F /tmp/lt-n5-ctrl/msg-6.txt
rtk proxy git -C <检出> log --oneline -1 | cut -c1-80
rtk proxy git -C <检出> status --short
```

提交信息见附录 A 的第 6 条；提交后核对：分支是 `write-face-pointer-guard`、父提交是上一步的提交、status 干净。

- [ ] **Step 6.5：变异核验（M14 / M15 / M16 / M17 / M19 五条新增，连同原十三条在修复后的尖端上重跑）**

Run:

```bash
node /tmp/lt-n5-ctrl/n5/mut.js /private/tmp/lt-n5-mut
```

Expected: 全 killed；survives 的逐条裁定（等价变异写明理由）

| 编号 | 文件 | 改动（旧 → 新） | 跑哪组测试 | 该由谁杀 |
|---|---|---|---|---|
| M14 | `crates/lingtai-memory/src/service.rs` | `                .find(\|s\| is_reserved_proposal_pointer(s) && !old.sources.contains(s)) ⏎ ` → `                .find(\|s\| is_reserved_proposal_pointer(s) && !old.sources.iter().any(\|s\| is_reserved_proposal_pointer(s))) ⏎ ` | `memory` | update_rejects_new_reserved_proposal_pointer 的组合情形（旧值自带一个、再新增另一个——「旧值无保留指针才拒」会放过） |
| M15 | `crates/lingtai-memory/src/service.rs` | `            && let Some(old) = self.store.memories().get_memory_quiet(id).await? ⏎ ` → `            && let Some(old) = self.store.memories().get_memory(id).await? ⏎ ` | `memory` | update_rejects_new_reserved_proposal_pointer 的「被拒不触行 recency」两处断言 |
| M16 | `crates/lingtai-mcp/src/lib.rs` | `        if let Some(entry) = reserved_proposal_pointer(p.sources.as_deref().unwrap_or_default()) { ⏎ ` → `        if let Some(entry) = reserved_proposal_pointer(p.sources.as_deref().unwrap_or_default()).filter(\|_\| false) { ⏎ ` | `mcp` | rest_memory_add_rejects_reserved_pointer_in_tool_layer（工具层判定失效：上游被命中、答 internal_error） |
| M17 | `crates/lingtai-mcp/src/lib.rs` | `        if let Some(entry) = reserved_proposal_pointer(p.sources.as_deref().unwrap_or_default()) { ⏎ ` → `        if let Some(entry) = p.sources.as_deref().unwrap_or_default().iter().find(\|s\| s.starts_with("lt:")) { ⏎ ` | `mcpl` | memory_add_rejects_reserved_proposal_pointers 的正向对照（lt:t: / lt:e: / lt:edits: 须照常入库——工具层判定过宽） |
| M19 | `crates/lingtai-server/src/api/memories.rs` | `    if is_reserved_proposal_pointer(&req.source) { ⏎         return error_response(anyhow::Error::new(CoreError::Invalid( ⏎             reserved_pointer_msg(&req.source), ⏎         ))); ⏎     } ⏎ ` → `（空）`；`    let actor = guard.actor().unwrap_or_else(\|\| "watch".to_string()); ⏎ ` → `    if is_reserved_proposal_pointer(&req.source) { ⏎         return error_response(anyhow::Error::new(CoreError::Invalid( ⏎             reserved_pointer_msg(&req.source), ⏎         ))); ⏎     } ⏎     let actor = guard.actor().unwrap_or_else(\|\| "watch".to_string()); ⏎ ` | `server` | upsert_reserved_pointer_is_rejected_before_the_writer_gate（入口守卫挪到 writer 门之后：reader 答 403） |

「跑哪组测试」对应 mut.js 里的分组：types = `cargo test -p lingtai-types reserved_proposal_pointer`，memory = `cargo test -p lingtai-memory --test proposals`，server = `cargo test -p lingtai-server --test proposals`，mcp = `cargo test -p lingtai-mcp --test rest rest_memory_add_rejects_reserved_pointer`（网关形态），mcpl = `cargo test -p lingtai-mcp --lib memory_add_rejects`（direct 形态单测），mcpd = `cargo test -p lingtai-mcp --test direct memory_add_reserved_pointer_skips`（抽取不调用）。

- [ ] **Step 6.6：文档与规格：两语成对的订正——I-1（两形态同答、判定在工具层）、I-2（存量伪造行的其余旁效）、M-2（嵌套前缀）、M-5（§3 签名表）、M-7（规格事实 3 / 4）、M-8（冻结契约第 14 条互指、部署升级须知）、M-9（只保留提案两族的裁定，入规格边界；architecture 已知边界随收口）**

共 29 处：

第 1 处 —— 文件：`docs/api.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
(the bare prefix and a doubled prefix included), naming the entry — proposal rows are born only through `propose_*`. PATCH never adds one
````

````md
(the bare prefix and a nested prefix included), naming the entry — proposal rows are born only through `propose_*`. On MCP the check is made in the tool layer, so the `lingtai local` gateway answers `invalid_params` as well, not the `internal_error` it gives an upstream rejection. PATCH never adds one
````


第 2 处 —— 文件：`docs/api.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
A forged row that predates the guard stays in the ledger untouched and is still stopped on approval by the same-scope check above.
````

````md
A forged row that predates the guard stays in the ledger untouched: approval is still stopped by the same-scope check above, but its other side effects remain — a pending one sits in its owner's review queue and holds the one-open-proposal mutex on its target whichever scope that target is in, one created active through upsert is searchable, and for both the `proposal_target_pinned` backfill (single GET and list) still reads the target (one bit). They are listed under known boundaries in architecture §10; the read-path fix is on the follow-up list.
````


第 3 处 —— 文件：`docs/api.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
failure or <2 facts → raw single entry (fail-open) |
````

````md
failure or <2 facts → raw single entry (fail-open); a `sources` entry starting with a reserved proposal pointer (`lt:edit:` / `lt:deprecate:`) is rejected (`invalid_params`, nothing written — checked in the tool layer so both forms agree) |
````


第 4 处 —— 文件：`docs/api.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
is rejected (`invalid_params`, nothing written — since 2026-12-19)
````

````md
is rejected (`invalid_params`, nothing written — checked in the tool layer, so both forms agree; since 2026-12-19)
````


第 5 处 —— 文件：`docs/api.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
（含裸前缀与双前缀）答 `400` / `invalid_params`，文案点名该条目——提案行只经 `propose_*` 出生。
````

````md
（含裸前缀与嵌套前缀）答 `400` / `invalid_params`，文案点名该条目——提案行只经 `propose_*` 出生。MCP 的判定在工具层，所以 `lingtai local` 网关同样答 `invalid_params`（而不是它对上游拒绝一贯答的 `internal_error`）。
````


第 6 处 —— 文件：`docs/api.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
守卫之前落库的伪造行留在底账里不动，批准时仍被上面的同 scope 检查拦下。
````

````md
守卫之前落库的伪造行留在底账里不动：批准仍被上面的同 scope 检查拦下，但其余旁效还在——pending 形态的留在属主的待审队列里、占着目标行上的单开互斥（不论目标在哪个 scope）；经 upsert 造出的 active 形态可检索；两种形态的单条与列表 `proposal_target_pinned` 回填都仍会为它读目标（1 bit）。清单见 architecture §10 已知边界，读路径修复记在后续账。
````


第 7 处 —— 文件：`docs/api.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
响应 = 首行 + additive `extracted_ids` 含全部 id）；失败或 <2 条回退原文单条（fail-open） |
````

````md
响应 = 首行 + additive `extracted_ids` 含全部 id）；失败或 <2 条回退原文单条（fail-open）；`sources` 里以保留的提案指针（`lt:edit:` / `lt:deprecate:`）打头的条目被拒（`invalid_params`、零写入——判定在工具层，两形态一致） |
````


第 8 处 —— 文件：`docs/api.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
打头的条目被拒（`invalid_params`、零写入——2026-12-19 起）
````

````md
打头的条目被拒（`invalid_params`、零写入——判定在工具层、两形态一致；2026-12-19 起）
````


第 9 处 —— 文件：`docs/frozen-contracts.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
a row whose `sources` carries a proposal pointer no longer enters the write-face confidence auto-approval (it stays pending) — so an applied event's
````

````md
a row whose `sources` carries a proposal pointer no longer enters the write-face confidence auto-approval (it stays pending; superseded by item 15 — such a write is now rejected outright) — so an applied event's
````


第 10 处 —— 文件：`docs/frozen-contracts.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
an entry starting with `lt:edit:` or `lt:deprecate:`, the bare prefix and a doubled prefix included — is rejected instead of landing pending. REST save and upsert-by-source answer `400`, MCP `memory_add` (both forms) answers `invalid_params`; the message names the offending entry and nothing is written.
````

````md
an entry starting with `lt:edit:` or `lt:deprecate:`, the bare prefix and a nested prefix included — is rejected instead of landing pending. REST save and upsert-by-source answer `400`, MCP `memory_add` (both forms) answers `invalid_params` — the check is made in the tool layer, so the `lingtai local` gateway does not turn it into the `internal_error` it gives an upstream rejection; the message names the offending entry and nothing is written.
````


第 11 处 —— 文件：`docs/frozen-contracts.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
A forged row that predates this item stays in the ledger untouched and is still rejected on approval by item 14's same-scope guard (422).
````

````md
A forged row that predates this item stays in the ledger untouched: approval is still rejected by item 14's same-scope guard (422), but its other side effects remain (a pending one stays in its owner's review queue and holds the one-open-proposal mutex on its target across scopes; one created active through upsert is searchable; for both the `proposal_target_pinned` backfill still reads the target).
````


第 12 处 —— 文件：`docs/frozen-contracts.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
`sources` 带提案指针的行不再进写面的置信度自动批（恒留 pending）——applied 事件的
````

````md
`sources` 带提案指针的行不再进写面的置信度自动批（恒留 pending；此行为已被第 15 条取代——这样的写入现在直接被拒）——applied 事件的
````


第 13 处 —— 文件：`docs/frozen-contracts.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
以 `lt:edit:` 或 `lt:deprecate:` 打头的条目，含裸前缀与双前缀——由「落 pending」改为拒绝。REST save 与 upsert-by-source 答 `400`，MCP `memory_add`（两形态）答 `invalid_params`；文案点名该条目，零写入。
````

````md
以 `lt:edit:` 或 `lt:deprecate:` 打头的条目，含裸前缀与嵌套前缀——由「落 pending」改为拒绝。REST save 与 upsert-by-source 答 `400`，MCP `memory_add`（两形态）答 `invalid_params`——判定在工具层，`lingtai local` 网关不会像对上游拒绝那样把它包成 `internal_error`；文案点名该条目，零写入。
````


第 14 处 —— 文件：`docs/frozen-contracts.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
本条之前落库的伪造行留在底账里不动，批准时仍被第 14 条的同 scope 守卫拒（422）。
````

````md
本条之前落库的伪造行留在底账里不动：批准时仍被第 14 条的同 scope 守卫拒（422），但其余旁效还在（pending 形态的留在属主待审队列里、跨 scope 占着目标行上的单开互斥；经 upsert 造出的 active 形态可检索；两种形态的 `proposal_target_pinned` 回填都仍会为它读目标）。
````


第 15 处 —— 文件：`docs/deployment.md`——找到下面这段锚点（须恰出现一次），在它**之前**插入下面的文本：

````md
- **Upgrade note — 2026-12-17, pinned tier**:
````

````md
- **Upgrade note — 2026-12-19, the write-face pointer guard batch**: no config key, tool name, parameter, or event kind changed and nothing fails at startup, but one announced tightening takes effect (the recorded exception: [frozen-contracts.md](frozen-contracts.md) item 15): a write whose `sources` carries a reserved proposal pointer (`lt:edit:` / `lt:deprecate:`) now answers `400` / MCP `invalid_params` instead of landing pending — REST save, upsert-by-source and MCP `memory_add` in both forms. Only a client bug or a forgery attempt sends such an entry; proposals are made through `memory_edit` / `memory_deprecate` or the REST proposal routes. No data is migrated: forged rows that predate the upgrade stay in the ledger and are still blocked on approval (422).
````


第 16 处 —— 文件：`docs/deployment.zh-CN.md`——找到下面这段锚点（须恰出现一次），在它**之前**插入下面的文本：

````md
- **升级须知——2026-12-17，置顶记忆档**：
````

````md
- **升级须知——2026-12-19，写面拒绝保留的提案指针批**：没有增删配置键、工具名、参数与事件种类，启动不会失败，但有一处通告式收紧生效（破例记档见 [frozen-contracts.zh-CN.md](frozen-contracts.zh-CN.md) 第 15 条）：`sources` 带保留提案指针（`lt:edit:` / `lt:deprecate:`）的写入由「落 pending」改为答 `400` / MCP `invalid_params`——REST save、upsert-by-source 与两形态的 MCP `memory_add`。只有客户端 bug 或伪造尝试才会送这种条目；提案走 `memory_edit` / `memory_deprecate` 或 REST 的提案路由。不做数据迁移：升级之前落库的伪造行留在底账里，批准时仍被拒（422）。
````


第 17 处 —— 文件：`docs/architecture.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
rejects a reserved pointer the old row did not already carry (`CoreError::Invalid`, since 2026-12-19).
````

````md
rejects a reserved pointer the old row did not already carry (`CoreError::Invalid`, since 2026-12-19); the direct backend checks it again at its own entry (`DirectBackend::add` — the path REST save takes), before extraction and confidence judging, so a rejected write never spends a model call; MCP checks the same pair in the tool layer before any backend is reached, so both forms answer `invalid_params`.
````


第 18 处 —— 文件：`docs/architecture.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
the guard makes that scope the target's; a mismatch answers 422), and an optional expected pin state
````

````md
the guard makes that scope the target's; a mismatch answers 422 — the remaining side effects of such a row are listed under known boundaries in §10), and an optional expected pin state
````


第 19 处 —— 文件：`docs/architecture.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
拒旧值里没有的保留指针（`CoreError::Invalid`，2026-12-19 起）。
````

````md
拒旧值里没有的保留指针（`CoreError::Invalid`，2026-12-19 起）；direct 后端在自己的入口（`DirectBackend::add`——REST save 走的就是这里）再判一次，先于抽取与置信度判定，被拒的写入不花模型调用；MCP 在调后端之前用同一对函数在工具层判，两形态同答 `invalid_params`。
````


第 20 处 —— 文件：`docs/architecture.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
守卫让那个 scope 恒等于目标所在 scope；不符答 422），以及可选的期望置顶态
````

````md
守卫让那个 scope 恒等于目标所在 scope；不符答 422——这类行其余的旁效见 §10 已知边界），以及可选的期望置顶态
````


第 21 处 —— 文件：`docs/archive/specs/2026-12-18-write-face-pointer-guard.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
对裸前缀（空 id 残形）与双前缀答 `None`——按它判会漏掉这两种形态，写面须按**前缀**拒。
````

````md
对裸前缀（空 id 残形）与嵌套前缀（一条目里两个前缀相叠）答 `None`——按它判会漏掉这两种形态，写面须按**前缀**拒。（`proposal_kind_of` 注释里的「双前缀」另有所指——两条目各命中一族；本批一律称单条目相叠为「嵌套前缀」，终审 Minor M-2。）
````


第 22 处 —— 文件：`docs/archive/specs/2026-12-18-write-face-pointer-guard.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
、upsert-by-source 新建臂（`api/memories.rs:1280`）、CLI、dream 五处。
````

````md
、upsert-by-source 新建臂（`api/memories.rs:1280`）、dream 五处。生产里的 CLI 不直接调门面（初稿把 `local` ×4、`list_active`、`embed` 列为写面，不对——终审 Minor M-7）：`lingtai memory add` 经 MCP 后端（`sources` 恒空），`lingtai local` 是网关；源文件里 `lt.add(` 的其余调用点全在 `#[cfg(test)]` 模块里。
````


第 23 处 —— 文件：`docs/archive/specs/2026-12-18-write-face-pointer-guard.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
`update` 的其余调用方是 dream 的 profile 更新，不涉及提案指针。
````

````md
`update` 的其余调用方是 dream 的 profile 更新，不涉及提案指针。还有一处不经 `update` 却会整体改 `sources` 的（终审 Minor M-7 补）：rollback（`facade.rs:269` → `MemoryService::rollback` → 存储层 `rollback_memory`，快照整体覆盖）——它只能恢复该行历史上带过的值：守卫之前落库的伪造行回滚后仍是伪造行（批准由 apply 守卫拦），写面新行回滚不出保留指针。
````


第 24 处 —— 文件：`docs/archive/specs/2026-12-18-write-face-pointer-guard.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
7. 错误映射现成：`CoreError::Invalid` → REST 400（`api/mod.rs:379`）、MCP `invalid_params`（`mcp/src/lib.rs:516`）。
````

````md
7. 错误映射：`CoreError::Invalid` → REST 400（`api/mod.rs:379`）、MCP direct 形态 `invalid_params`（`err_data`，`mcp/src/lib.rs:514-521`）。**网关形态不然**（初稿写「映射现成」，只核了 direct——整分支终审 I-1 抓到）：`RestBackend` 把上游非 2xx 包成 anyhow 错误，`err_data` 落 `internal_error`；所以判定另加在工具层（§二-8）。
````


第 25 处 —— 文件：`docs/archive/specs/2026-12-18-write-face-pointer-guard.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
（静默读旧值只为比对，不触行 recency）；旧值自带的照常保留
````

````md
（静默读旧值只为比对，不触行 recency；旧值自带一个、再新增另一个也拒，点名新增的那条）；旧值自带的照常保留
````


第 26 处 —— 文件：`docs/archive/specs/2026-12-18-write-face-pointer-guard.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
由「落 pending（或并入既有行）」变为 400 / 工具错，文案点名该条目。
````

````md
由「落 pending（或并入既有行）」变为 400 / `invalid_params`，文案点名该条目。
8. **工具层同答**（终审 I-1）：`MemServer::memory_add` 在调后端之前用同一对函数判定，命中即 `invalid_params`——`lingtai local` 网关与 direct 形态同答；顺带让带保留指针的长正文不再先花一次抽取调用（终审 Minor M-6）。领域咽口保留作纵深。次序同 REST save：授权门在前。REST save 不经工具层（处理函数直达 `st.mcp.backend.add`），所以 `DirectBackend::add` 入口另有一道同样的判定——先于抽取与置信度判定（定向复审 Minor-5：此前 REST save 仍先花一次判定调用才 400）。
````


第 27 处 —— 文件：`docs/archive/specs/2026-12-18-write-face-pointer-guard.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
- 只拒两个提案指针前缀；`lt:t:` / `lt:e:` / `lt:promote:` / `lt:generalize:` / `lt:` 与普通串照常。
````

````md
- 只拒两个提案指针前缀；`lt:t:` / `lt:e:` / `lt:promote:` / `lt:generalize:` / `lt:` 与普通串照常。**只保留提案两族是本批的范围裁定，不是「其余族伪造无害」**（终审 Minor M-9 的初稿写成了后者，定向复审 Important-1 订正）：其余 `lt:` 族在 dream 与合规面有**不看 scope 的按前缀消费位**，伪造它们能产生跨 scope 效应——`lt:e:<他人原件 id>` 让升格轮归档他人 active、未置顶的 episodic 原件（`upgrade.rs` 的 `reconcile_archived`）；升格 / 晋升 / 泛化的判重探测会被任意 scope 里的伪造指针挡住，该原件不再被蒸馏或晋升；`lt:profile:<用户>` 让画像轮的单键探测先探到伪造者的行并把它当作既有画像条目更新（落点迁到目标用户的 scope）；`lt:t:` 指针让他人该 session 的转录豁免保留期清理。这是基线既有的提权面，本批零回归、也没有收它；处置记 §七置顶（消费位加属主过滤；写面是否整族保留 `lt:` 交仓库主人裁定）。指针回溯面（检索的事件日期面、转录指针读）按承载行属主 / 请求者收窄，不在此列。
````


第 28 处 —— 文件：`docs/archive/specs/2026-12-18-write-face-pointer-guard.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
- 不做、记后续账：`/status` 在 apply 前对目标行再判 Admin（入站已拒，探测需要一枚存量伪造行）；越权尝试留痕（入站拒绝是入参校验失败，按业界惯例不进安全审计）；存量伪造行的巡检。
````

````md
- 存量伪造行（终审 I-2）：不动数据；批准仍由 apply 守卫拦，但其余旁效对存量行持续成立。pending 形态的（经 save / `memory_add` 造出）留在属主待审队列、跨 scope 占目标的单开互斥（互斥查询不看 scope，目标所在 scope 的 admin 无权解除）；active 形态的（经 upsert 造出——写面直接落 active）不占互斥、但可检索；两种形态的 `proposal_target_pinned` 回填都读目标（1 bit，归档也消不掉）。读路径修复与巡检记 §七。
- 不做、记后续账：`/status` 在 apply 前对目标行再判 Admin（入站已拒，探测需要一枚存量伪造行）；越权尝试留痕（入站拒绝是入参校验失败，按业界惯例不进安全审计）；`memory_add` 的 `sources` 参数描述与工具描述（prompt 面，须附行为证据）；`source_view.rs` 的指针族字面量换常量（既有）。
````


第 29 处 —— 文件：`docs/archive/specs/2026-12-18-write-face-pointer-guard.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
- 整分支终审：见本节末。
````

````md
- 整分支终审（opus，范围 `4442320d..88614878`）与修复波次：见下「终审与修复波次」。
````


- [ ] **Step 6.7：重生成实施计划（含任务 6）并提交文档**

```bash
git -C <检出> add docs
git -C <检出> commit -F /tmp/lt-n5-ctrl/msg-7.txt
rtk proxy git -C <检出> log --oneline -1 | cut -c1-80
rtk proxy git -C <检出> status --short
```

提交信息见附录 A 的第 7 条；提交后核对：分支是 `write-face-pointer-guard`、父提交是上一步的提交、status 干净。

### Task 7：定向复审后的第二轮修复（Important-1 / 2 与 Minor 1–10）

**Files:**
- Modify: `crates/lingtai-mcp/src/direct.rs`——`DirectBackend::add` 入口拒绝保留指针（REST save 所走的路径；先于抽取与置信度判定）
- Modify: `crates/lingtai-mcp/tests/direct.rs`——追加后端入口用例；工具层用例补页内正向对照
- Modify: `crates/lingtai-mcp/src/lib_tests.rs`——删重复断言、补空数组用例
- Modify: `crates/lingtai-memory/tests/proposals.rs`——写面用例的文档注释收成三行
- Modify: `crates/lingtai-server/tests/proposals.rs`——reader 次序用例补「读得到」自证、零行断言查对 scope
- Modify: `crates/lingtai-store/src/sqlite/memories.rs` / `crates/lingtai-store/src/pg/memories.rs`——apply 同 scope 守卫的注释不再说过头
- Modify: 规格与 api / architecture / deployment / frozen-contracts 两语——Important-1（M-9 那句事实断言改准）、Minor-5 / 6 / 7 / 8 / 10

**Interfaces:**
- Consumes:
  - 任务 1 的 `reserved_proposal_pointer` / `reserved_pointer_msg`
- Produces:
  - 无新接口（后端入口判定与工具层、领域咽口同一对函数、同一文案）

- [ ] **Step 7.1：先落后端入口用例（红）**

文件：`crates/lingtai-mcp/tests/direct.rs`——找到下面这段锚点（须恰出现一次），在它**之前**插入下面的文本：

````rust
/// 未注入 extractor（缺省 None）→ 长文本也直通现状路径（零漂移）。
````

````rust
/// 后端入口的保留指针拒绝（REST save 经 `st.mcp.backend.add` 直达这里，不经
/// 工具层）：`DirectBackend::add` 在抽取与置信度判定之前拒，被拒的请求不花
/// 模型调用；错误是 `CoreError::Invalid` 且文案点名条目。
#[tokio::test]
async fn backend_add_reserved_pointer_skips_the_extract_call() -> anyhow::Result<()> {
    use lingtai_mcp::LlmConfidenceJudge;
    use lingtai_types::model::{
        CoreError, DEPRECATE_PROPOSAL_POINTER_PREFIX, reserved_pointer_msg,
    };
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    // 抽取器与判定器指向同一枚零命中的桩：两类模型调用一起钉住
    let llm = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&llm)
        .await;
    let cfg = ChatCfg {
        base_url: llm.uri(),
        model: "m".into(),
        api_key: None,
        enable_thinking: None,
    };
    let ex = AddExtractor::new(
        ChatClient::new(&cfg).unwrap(),
        ExtractCfg {
            min_chars: 10,
            max_items: 8,
        },
    );
    let judge = LlmConfidenceJudge::new(ChatClient::new(&cfg).unwrap());
    let b = DirectBackend::with_defaults(lt.clone())
        .with_extractor(Some(Arc::new(ex)))
        .with_judge(Some(Arc::new(judge)));
    let entry = format!("{DEPRECATE_PROPOSAL_POINTER_PREFIX}01ABCDEFGH2JKLMNOPQ");
    let req = |body: &str, sources: Vec<String>| MemoryAddRequest {
        type_: "episodic".into(),
        body: body.into(),
        title: None,
        scope: None,
        tags: vec![],
        sources,
        expires_at: None,
        trigger_at: None,
        confidence: None,
        occurred_at: None,
    };
    // 短正文够不着抽取门（min_chars 10）：这一发只有置信度判定可能花调用
    let err = b
        .add(req("短正文。", vec!["file:a.md".into(), entry.clone()]))
        .await
        .expect_err("带保留指针的写入须被拒");
    assert!(
        matches!(
            err.downcast_ref::<CoreError>(),
            Some(CoreError::Invalid(s)) if s == &reserved_pointer_msg(&entry)
        ),
        "Invalid 且点名条目：{err:#}"
    );
    // 长正文：抽取分支同样到不了
    let err = b
        .add(req(&long_body(), vec!["file:a.md".into(), entry.clone()]))
        .await
        .expect_err("带保留指针的写入须被拒");
    assert!(
        matches!(
            err.downcast_ref::<CoreError>(),
            Some(CoreError::Invalid(s)) if s == &reserved_pointer_msg(&entry)
        ),
        "Invalid 且点名条目：{err:#}"
    );
    assert!(
        lt.store
            .list_memories(None, None, None, None, None, 10, 0)
            .await
            .unwrap()
            .is_empty(),
        "零写入"
    );
    // 抽取与置信度判定一次都没发生
    llm.verify().await;
    // 正向对照：去掉保留指针、判定器换到另一枚桩——同样的短正文会花一次
    // 判定（上面的零命中不是因为这条路径本就不调判定器）
    let llm2 = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "choices": [{"message": {"role": "assistant", "content": "{\"confidence\": 0.9}"}}]
        })))
        .expect(1)
        .mount(&llm2)
        .await;
    let cfg2 = ChatCfg {
        base_url: llm2.uri(),
        model: "m".into(),
        api_key: None,
        enable_thinking: None,
    };
    let b2 = DirectBackend::with_defaults(lt.clone()).with_judge(Some(Arc::new(
        LlmConfidenceJudge::new(ChatClient::new(&cfg2).unwrap()),
    )));
    b2.add(req("短正文。", vec!["file:a.md".into()]))
        .await
        .expect("普通 source 的短正文照常落库");
    llm2.verify().await;
    Ok(())
}

````

Run:

```bash
CARGO_TARGET_DIR=/private/tmp/lt-n5-target cargo test -p lingtai-mcp --test direct backend_add_reserved_pointer
```

Expected: 红在 wiremock verify——`/chat/completions` 被命中 1 次（REST save 所走的后端入口此前不拒，带指针的长正文先花一次抽取，再被领域咽口拒）

- [ ] **Step 7.2：落 `DirectBackend::add` 入口判定；两处存储层注释改准**

共 4 处：

第 1 处 —— 文件：`crates/lingtai-mcp/src/direct.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
use lingtai_types::model::{
    CoreError, HandoffStatus, Memory, MemoryStatus, MemoryType, NewEvent, NewMemory, NewTranscript,
    ProposalPatch,
};
````

````rust
use lingtai_types::model::{
    CoreError, HandoffStatus, Memory, MemoryStatus, MemoryType, NewEvent, NewMemory, NewTranscript,
    ProposalPatch, reserved_pointer_msg, reserved_proposal_pointer,
};
````


第 2 处 —— 文件：`crates/lingtai-mcp/src/direct.rs`——找到下面这段锚点（须恰出现一次），在它**之前**插入下面的文本：

````rust
        let type_ = MemoryType::from_str(&req.type_)?;
````

````rust
        // 保留的提案指针在入口拒：REST save 与 MCP direct 形态都经这里，先于
        // 抽取与置信度判定——被拒的请求不花 LLM 调用；领域咽口保留作纵深
        if let Some(entry) = reserved_proposal_pointer(&req.sources) {
            return Err(CoreError::Invalid(reserved_pointer_msg(entry)).into());
        }
````


第 3 处 —— 文件：`crates/lingtai-store/src/sqlite/memories.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
        // 同 scope 守卫：提案行只能作用于本 scope 的目标（合法提案行由
        // propose_* 恒落在目标同 scope；跨 scope 的只可能是写面开始拒绝
        // 保留指针之前的存量伪造行——批准权查的是提案行所在 scope）
````

````rust
        // 同 scope 守卫：提案行只能作用于本 scope 的目标（合法提案行由
        // propose_* 恒落在目标同 scope；跨 scope 的是写面拒绝保留指针之前
        // 的存量伪造行，或目标 / 提案行事后被迁了 scope——批准权查的是
        // 提案行所在 scope）
````


第 4 处 —— 文件：`crates/lingtai-store/src/pg/memories.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
        // 同 scope 守卫：提案行只能作用于本 scope 的目标（合法提案行由
        // propose_* 恒落在目标同 scope；跨 scope 的只可能是写面开始拒绝
        // 保留指针之前的存量伪造行——批准权查的是提案行所在 scope）
````

````rust
        // 同 scope 守卫：提案行只能作用于本 scope 的目标（合法提案行由
        // propose_* 恒落在目标同 scope；跨 scope 的是写面拒绝保留指针之前
        // 的存量伪造行，或目标 / 提案行事后被迁了 scope——批准权查的是
        // 提案行所在 scope）
````


- [ ] **Step 7.3：测试自证补强**

共 5 处：

第 1 处 —— 文件：`crates/lingtai-mcp/src/lib_tests.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
        assert!(
            err.message
                .contains("reserved proposal pointer prefix: lt:deprecate:x"),
            "文案：{}",
            err.message
        );
        assert!(
            err.message
                .contains("reserved proposal pointer prefix: lt:deprecate:x"),
            "文案：{}",
            err.message
        );
````

````rust
        assert!(
            err.message
                .contains("reserved proposal pointer prefix: lt:deprecate:x"),
            "文案：{}",
            err.message
        );
````


第 2 处 —— 文件：`crates/lingtai-mcp/src/lib_tests.rs`——找到下面这段锚点（须恰出现一次），在它**之前**插入下面的文本：

````rust
        // 正向对照：其余指针族与普通 source 照常入库
````

````rust
        // 空数组与不传等价：照常入库
        let mut plain = add_params(None);
        plain.0.sources = Some(vec![]);
        srv.memory_add(plain, bob.clone()).await.unwrap();
````


第 3 处 —— 文件：`crates/lingtai-memory/tests/proposals.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
/// 写面咽口：`sources` 带保留提案指针（两族、裸前缀、嵌套前缀、两族并存）
/// 的行在落库前拒——`add` 与经它的 `add_reviewed` 同口径；其余 `lt:` 指针族
/// 照常。
/// 拒——`add` 与经它的 `add_reviewed` 同口径；其余 `lt:` 指针族照常。
````

````rust
/// 写面咽口：`sources` 带保留提案指针（两族、裸前缀、嵌套前缀、两族并存）
/// 的行在落库前拒——`add` 与经它的 `add_reviewed` 同口径；其余 `lt:`
/// 指针族照常。
````


第 4 处 —— 文件：`crates/lingtai-mcp/tests/direct.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
/// 保留指针的长正文不耗抽取调用：`memory_add` 在工具层拒，到不了
/// `DirectBackend::add` 的抽取分支——判定若只在领域咽口，带指针的长正文
/// 会先花掉一次 LLM 拆分才被拒（这里钉住：`/chat/completions` 零命中）。
#[tokio::test]
async fn memory_add_reserved_pointer_skips_the_extract_call() -> anyhow::Result<()> {
    use lingtai_types::model::{EDIT_PROPOSAL_POINTER_PREFIX, reserved_pointer_msg};
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let llm = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&llm)
        .await;
    let cfg = ChatCfg {
        base_url: llm.uri(),
        model: "m".into(),
        api_key: None,
        enable_thinking: None,
    };
    let ex = AddExtractor::new(
        ChatClient::new(&cfg).unwrap(),
        ExtractCfg {
            min_chars: 10,
            max_items: 8,
        },
    );
    let b = DirectBackend::with_defaults(lt.clone()).with_extractor(Some(Arc::new(ex)));
    let ms = MemServer::new(Arc::new(b), "personal:default");
    let (srv_tx, cli_tx) = tokio::io::duplex(4096);
    let srv = tokio::spawn(async move {
        ms.serve(srv_tx).await.unwrap().waiting().await.unwrap();
    });
    let client = ().serve(cli_tx).await?;
    let entry = format!("{EDIT_PROPOSAL_POINTER_PREFIX}01ABCDEFGH2JKLMNOPQ");
    let err = match client
        .call_tool(
            rmcp::model::CallToolRequestParams::new("memory_add").with_arguments(
                serde_json::json!({ "type": "episodic", "body": long_body(), "sources": [entry] })
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        )
        .await
    {
        Err(rmcp::ServiceError::McpError(e)) => e,
        Err(other) => panic!("须是工具错，实际：{other}"),
        Ok(_) => panic!("带保留指针的长正文须被拒"),
    };
    assert_eq!(
        err.code,
        rmcp::model::ErrorCode::INVALID_PARAMS,
        "invalid_params：{err}"
    );
    assert!(
        err.message.contains(&reserved_pointer_msg(&entry)),
        "文案点名条目：{}",
        err.message
    );
    assert!(
        lt.store
            .list_memories(None, None, None, None, None, 10, 0)
            .await
            .unwrap()
            .is_empty(),
        "零写入"
    );

    client.cancel().await?;
    srv.await?;
    // 抽取调用一次都没发生
    llm.verify().await;
    Ok(())
}

````

````rust
/// 保留指针的长正文不耗抽取调用：`memory_add` 在工具层拒，到不了抽取分支
/// （判定若只在领域咽口，会先花掉一次 LLM 拆分才被拒——钉住零命中）；
/// 页内正向对照：换成普通 source 的长正文会花一次抽取。
#[tokio::test]
async fn memory_add_reserved_pointer_skips_the_extract_call() -> anyhow::Result<()> {
    use lingtai_types::model::{EDIT_PROPOSAL_POINTER_PREFIX, reserved_pointer_msg};
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let llm = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&llm)
        .await;
    let cfg = ChatCfg {
        base_url: llm.uri(),
        model: "m".into(),
        api_key: None,
        enable_thinking: None,
    };
    let ex = AddExtractor::new(
        ChatClient::new(&cfg).unwrap(),
        ExtractCfg {
            min_chars: 10,
            max_items: 8,
        },
    );
    let b = DirectBackend::with_defaults(lt.clone()).with_extractor(Some(Arc::new(ex)));
    // 抽取器槽位留在手上：页内正向对照要换抽取器（后端随后被 Arc 包进服务器）
    let slot = b.extractor_slot();
    let ms = MemServer::new(Arc::new(b), "personal:default");
    let (srv_tx, cli_tx) = tokio::io::duplex(4096);
    let srv = tokio::spawn(async move {
        ms.serve(srv_tx).await.unwrap().waiting().await.unwrap();
    });
    let client = ().serve(cli_tx).await?;
    let entry = format!("{EDIT_PROPOSAL_POINTER_PREFIX}01ABCDEFGH2JKLMNOPQ");
    let err = match client
        .call_tool(
            rmcp::model::CallToolRequestParams::new("memory_add").with_arguments(
                serde_json::json!({ "type": "episodic", "body": long_body(), "sources": [entry] })
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        )
        .await
    {
        Err(rmcp::ServiceError::McpError(e)) => e,
        Err(other) => panic!("须是工具错，实际：{other}"),
        Ok(_) => panic!("带保留指针的长正文须被拒"),
    };
    assert_eq!(
        err.code,
        rmcp::model::ErrorCode::INVALID_PARAMS,
        "invalid_params：{err}"
    );
    assert!(
        err.message.contains(&reserved_pointer_msg(&entry)),
        "文案点名条目：{}",
        err.message
    );
    assert!(
        lt.store
            .list_memories(None, None, None, None, None, 10, 0)
            .await
            .unwrap()
            .is_empty(),
        "零写入"
    );

    // 页内正向对照：换上指向另一个假 chat 的抽取器——普通 source 的长正文
    // 照常花一次抽取并拆成多行（夹具自证：抽取器确实接在这条装配上）
    let llm2 = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "choices": [{"message": {"role": "assistant", "content":
                "[{\"body\":\"拆分事实一的正文内容足够长\",\"type\":\"semantic\",\"tags\":[]},{\"body\":\"拆分事实二的正文内容足够长\",\"type\":\"semantic\",\"tags\":[]}]"}}]
        })))
        .expect(1)
        .mount(&llm2)
        .await;
    let cfg2 = ChatCfg {
        base_url: llm2.uri(),
        model: "m".into(),
        api_key: None,
        enable_thinking: None,
    };
    *slot.write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(AddExtractor::new(
        ChatClient::new(&cfg2).unwrap(),
        ExtractCfg {
            min_chars: 10,
            max_items: 8,
        },
    )));
    let got = client
        .call_tool(
            rmcp::model::CallToolRequestParams::new("memory_add").with_arguments(
                serde_json::json!({
                    "type": "episodic",
                    "body": long_body(),
                    "sources": ["lt:file:a.md"],
                })
                .as_object()
                .unwrap()
                .clone(),
            ),
        )
        .await?;
    let v = got.structured_content.expect("memory_add 结构化输出");
    assert_eq!(
        v["extracted_ids"].as_array().map(|a| a.len()),
        Some(2),
        "普通 source 的长正文照常抽取：{v}"
    );

    client.cancel().await?;
    srv.await?;
    // 保留指针那次零命中；正向对照恰一次
    llm.verify().await;
    llm2.verify().await;
    Ok(())
}
````


第 5 处 —— 文件：`crates/lingtai-server/tests/proposals.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust

/// 次序：入口守卫在 writer 门之前——对目标 scope 只有读权的用户带保留指针
/// 来 upsert 答 400（不是 403）；同一身份换普通 source 仍被 writer 门 403。
#[tokio::test]
async fn upsert_reserved_pointer_is_rejected_before_the_writer_gate() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let bob = create_user(&app, BOOTSTRAP, "bob").await;
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PUT",
        "/api/acl/personal:default",
        r#"{"user":"bob","role":"reader"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "ACL 限 reader 应落行");
    let call = |source: &str| {
        format!(
            r#"{{"source":"{source}","scope":"personal:default","body":"只读用户的写入正文，长度足够通过校验","mtime":9999999999.0}}"#
        )
    };
    let resp = bearer(
        &app,
        &bob,
        "POST",
        "/api/memories/upsert-by-source",
        &call("lt:edit:"),
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::BAD_REQUEST,
        "入口 400 先于 writer 门 403：{}",
        body_string(resp).await
    );
    // 同一身份、普通 source：writer 门照旧 403（门还在）
    let resp = bearer(
        &app,
        &bob,
        "POST",
        "/api/memories/upsert-by-source",
        &call("lt:file:a.md"),
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::FORBIDDEN,
        "普通 source 仍被 writer 门拒：{}",
        body_string(resp).await
    );
    assert!(
        rows_in(&lt, "personal:bob").await.is_empty(),
        "两都被拒，零行"
    );
}
````

````rust

/// 次序：入口守卫在 writer 门之前——对目标 scope 只有读权的用户带保留指针
/// 来 upsert 答 400（不是 403）；同一身份换普通 source 仍被 writer 门 403。
#[tokio::test]
async fn upsert_reserved_pointer_is_rejected_before_the_writer_gate() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let bob = create_user(&app, BOOTSTRAP, "bob").await;
    let t = make_target(&app, "只读次序用例的目标记忆，长度足够通过校验").await;
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PUT",
        "/api/acl/personal:default",
        r#"{"user":"bob","role":"reader"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "ACL 限 reader 应落行");
    // 夹具自证：bob 对 personal:default 确有读权（读得到夹具的目标行）
    let resp = bearer(&app, &bob, "GET", &format!("/api/memories/{t}"), "").await;
    assert_eq!(resp.status(), StatusCode::OK, "reader 读得到目标 scope");
    let call = |source: &str| {
        format!(
            r#"{{"source":"{source}","scope":"personal:default","body":"只读用户的写入正文，长度足够通过校验","mtime":9999999999.0}}"#
        )
    };
    let resp = bearer(
        &app,
        &bob,
        "POST",
        "/api/memories/upsert-by-source",
        &call("lt:edit:"),
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::BAD_REQUEST,
        "入口 400 先于 writer 门 403：{}",
        body_string(resp).await
    );
    // 同一身份、普通 source：writer 门照旧 403（门还在）
    let resp = bearer(
        &app,
        &bob,
        "POST",
        "/api/memories/upsert-by-source",
        &call("lt:file:a.md"),
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::FORBIDDEN,
        "普通 source 仍被 writer 门拒：{}",
        body_string(resp).await
    );
    // 两都被拒：请求写的 scope 里只有夹具的目标行，bob 的本人库零行
    assert_eq!(
        rows_in(&lt, "personal:default").await.len(),
        1,
        "personal:default 零新行"
    );
    assert!(rows_in(&lt, "personal:bob").await.is_empty(), "本人库零行");
}
````


- [ ] **Step 7.4：跑测试，确认全绿；clippy 与 fmt**

Run:

```bash
CARGO_TARGET_DIR=/private/tmp/lt-n5-target cargo test -p lingtai-types; CARGO_TARGET_DIR=/private/tmp/lt-n5-target cargo test -p lingtai-memory --test proposals; CARGO_TARGET_DIR=/private/tmp/lt-n5-target cargo test -p lingtai-server --test proposals; CARGO_TARGET_DIR=/private/tmp/lt-n5-target cargo test -p lingtai-mcp --lib; CARGO_TARGET_DIR=/private/tmp/lt-n5-target cargo test -p lingtai-mcp --test rest; CARGO_TARGET_DIR=/private/tmp/lt-n5-target cargo test -p lingtai-mcp --test direct
```

Expected: types 29；memory proposals 19；server proposals 17；lingtai-mcp lib 60、rest 48、direct 48（+1 后端入口用例）全绿；clippy（types / store / memory / server / mcp 全目标 `-D warnings`）与 `cargo fmt --check` 清

- [ ] **Step 7.5：提交**

```bash
git -C <检出> add crates
git -C <检出> commit -F /tmp/lt-n5-ctrl/msg-8.txt
rtk proxy git -C <检出> log --oneline -1 | cut -c1-80
rtk proxy git -C <检出> status --short
```

提交信息见附录 A 的第 8 条；提交后核对：分支是 `write-face-pointer-guard`、父提交是上一步的提交、status 干净。

- [ ] **Step 7.6：变异核验（M20 新增；连同前十八条在修复后的尖端上重跑）**

Run:

```bash
node /tmp/lt-n5-ctrl/n5/mut.js /private/tmp/lt-n5-mut
```

Expected: 全 killed；survives 的逐条裁定（等价变异写明理由）

| 编号 | 文件 | 改动（旧 → 新） | 跑哪组测试 | 该由谁杀 |
|---|---|---|---|---|
| M20 | `crates/lingtai-mcp/src/direct.rs` | `        if let Some(entry) = reserved_proposal_pointer(&req.sources) { ⏎ ` → `        if let Some(entry) = reserved_proposal_pointer(&req.sources).filter(\|_\| false) { ⏎ ` | `mcpdb` | backend_add_reserved_pointer_skips_the_extract_call（后端入口判定失效：抽取被调用一次） |

「跑哪组测试」对应 mut.js 里的分组：types = `cargo test -p lingtai-types reserved_proposal_pointer`，memory = `cargo test -p lingtai-memory --test proposals`，server = `cargo test -p lingtai-server --test proposals`，mcp = `cargo test -p lingtai-mcp --test rest rest_memory_add_rejects_reserved_pointer`（网关形态），mcpl = `cargo test -p lingtai-mcp --lib memory_add_rejects`（direct 形态单测），mcpd = `cargo test -p lingtai-mcp --test direct memory_add_reserved_pointer_skips`（抽取不调用）。

- [ ] **Step 7.7：文档与规格订正（两语成对）**

共 14 处：

第 1 处 —— 文件：`docs/archive/specs/2026-12-18-write-face-pointer-guard.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
**只保留提案两族**是裁定（终审 Minor M-9 入档）：它们是单开互斥与 apply 的判据；其余 `lt:` 族客户端可写，伪造只伤伪造者自己的行——指针回溯按承载行的属主 / 请求者收窄，dream 侧只动承载行（architecture 两语的已知边界）。
````

````md
**只保留提案两族是本批的范围裁定，不是「其余族伪造无害」**（终审 Minor M-9 的初稿写成了后者，定向复审 Important-1 订正）：其余 `lt:` 族在 dream 与合规面有**不看 scope 的按前缀消费位**，伪造它们能产生跨 scope 效应——`lt:e:<他人原件 id>` 让升格轮归档他人 active、未置顶的 episodic 原件（`upgrade.rs` 的 `reconcile_archived`）；升格 / 晋升 / 泛化的判重探测会被任意 scope 里的伪造指针挡住，该原件不再被蒸馏或晋升；`lt:profile:<用户>` 让画像轮的单键探测先探到伪造者的行并把它当作既有画像条目更新（落点迁到目标用户的 scope）；`lt:t:` 指针让他人该 session 的转录豁免保留期清理。这是基线既有的提权面，本批零回归、也没有收它；处置记 §七置顶（消费位加属主过滤；写面是否整族保留 `lt:` 交仓库主人裁定）。指针回溯面（检索的事件日期面、转录指针读）按承载行属主 / 请求者收窄，不在此列。
````


第 2 处 —— 文件：`docs/archive/specs/2026-12-18-write-face-pointer-guard.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
（`mcp/src/lib.rs:1012`、`direct.rs:261` / `:727`）
````

````md
（`mcp/src/lib.rs:1018`、`direct.rs:261` / `:732`）
````


第 3 处 —— 文件：`docs/archive/specs/2026-12-18-write-face-pointer-guard.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
- 存量伪造行（终审 I-2）：不动数据；批准仍由 apply 守卫拦，但其余旁效对存量行持续成立——留属主待审队列、跨 scope 占目标的单开互斥（互斥查询不看 scope，目标所在 scope 的 admin 无权解除）、`proposal_target_pinned` 回填读目标（1 bit，归档也消不掉）。两条读路径的修复与巡检记 §七，紧随其后另开一批。
````

````md
- 存量伪造行（终审 I-2）：不动数据；批准仍由 apply 守卫拦，但其余旁效对存量行持续成立。pending 形态的（经 save / `memory_add` 造出）留在属主待审队列、跨 scope 占目标的单开互斥（互斥查询不看 scope，目标所在 scope 的 admin 无权解除）；active 形态的（经 upsert 造出——写面直接落 active）不占互斥、但可检索；两种形态的 `proposal_target_pinned` 回填都读目标（1 bit，归档也消不掉）。读路径修复与巡检记 §七。
````


第 4 处 —— 文件：`docs/archive/specs/2026-12-18-write-face-pointer-guard.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
顺带让带保留指针的长正文不再先花一次抽取调用（终审 Minor M-6）。领域咽口保留作纵深。次序同 REST save：授权门在前。
````

````md
顺带让带保留指针的长正文不再先花一次抽取调用（终审 Minor M-6）。领域咽口保留作纵深。次序同 REST save：授权门在前。REST save 不经工具层（处理函数直达 `st.mcp.backend.add`），所以 `DirectBackend::add` 入口另有一道同样的判定——先于抽取与置信度判定（定向复审 Minor-5：此前 REST save 仍先花一次判定调用才 400）。
````


第 5 处 —— 文件：`docs/api.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
but its other side effects remain — it sits in its owner's pending review queue, holds the one-open-proposal mutex on its target whichever scope that target is in, and the `proposal_target_pinned` backfill still reads the target for it (one bit). The read paths are on the follow-up list (spec `docs/archive/specs/2026-12-18-write-face-pointer-guard.md` §7).
````

````md
but its other side effects remain — a pending one sits in its owner's review queue and holds the one-open-proposal mutex on its target whichever scope that target is in, one created active through upsert is searchable, and for both the `proposal_target_pinned` backfill (single GET and list) still reads the target (one bit). They are listed under known boundaries in architecture §10; the read-path fix is on the follow-up list.
````


第 6 处 —— 文件：`docs/api.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
但其余旁效还在——它留在属主的待审队列里、占着目标行上的单开互斥（不论目标在哪个 scope）、单条与列表的 `proposal_target_pinned` 回填仍会为它读目标（1 bit）。两条读路径的修复记在后续账（规格 `docs/archive/specs/2026-12-18-write-face-pointer-guard.md` §七）。
````

````md
但其余旁效还在——pending 形态的留在属主的待审队列里、占着目标行上的单开互斥（不论目标在哪个 scope）；经 upsert 造出的 active 形态可检索；两种形态的单条与列表 `proposal_target_pinned` 回填都仍会为它读目标（1 bit）。清单见 architecture §10 已知边界，读路径修复记在后续账。
````


第 7 处 —— 文件：`docs/frozen-contracts.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
but its other side effects remain (it stays in its owner's pending queue, holds the one-open-proposal mutex on its target across scopes, and the `proposal_target_pinned` backfill still reads the target for it).
````

````md
but its other side effects remain (a pending one stays in its owner's review queue and holds the one-open-proposal mutex on its target across scopes; one created active through upsert is searchable; for both the `proposal_target_pinned` backfill still reads the target).
````


第 8 处 —— 文件：`docs/frozen-contracts.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
但其余旁效还在（留在属主的待审队列里、跨 scope 占着目标行上的单开互斥、`proposal_target_pinned` 回填仍会为它读目标）。
````

````md
但其余旁效还在（pending 形态的留在属主待审队列里、跨 scope 占着目标行上的单开互斥；经 upsert 造出的 active 形态可检索；两种形态的 `proposal_target_pinned` 回填都仍会为它读目标）。
````


第 9 处 —— 文件：`docs/api.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
the write face rejects it before the row exists (`400`, nothing written — see the edit-proposal notes below).
````

````md
the write face rejects it before the row exists (`400`, nothing written — checked at the backend entry, before extraction and confidence judging, so no model call is spent; see the edit-proposal notes below).
````


第 10 处 —— 文件：`docs/api.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
写面在行存在之前就拒（`400`、零写入——见下文 edit-proposal 小节）。
````

````md
写面在行存在之前就拒（`400`、零写入——判定在后端入口，先于抽取与置信度判定，不花模型调用；见下文 edit-proposal 小节）。
````


第 11 处 —— 文件：`docs/architecture.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
MCP checks the same pair in the tool layer before any backend is reached, so both transports answer `invalid_params` and a long body carrying a reserved pointer never spends the extraction call.
````

````md
the direct backend checks it again at its own entry (`DirectBackend::add` — the path REST save takes), before extraction and confidence judging, so a rejected write never spends a model call; MCP checks the same pair in the tool layer before any backend is reached, so both forms answer `invalid_params`.
````


第 12 处 —— 文件：`docs/architecture.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
MCP 在调后端之前用同一对函数在工具层判，两形态同答 `invalid_params`，带保留指针的长正文也不会先花掉一次抽取调用。
````

````md
direct 后端在自己的入口（`DirectBackend::add`——REST save 走的就是这里）再判一次，先于抽取与置信度判定，被拒的写入不花模型调用；MCP 在调后端之前用同一对函数在工具层判，两形态同答 `invalid_params`。
````


第 13 处 —— 文件：`docs/deployment.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
REST save, upsert-by-source and MCP `memory_add` on both transports. Only a client bug or a forgery attempt sends such an entry; proposals are made through `memory_edit` / `memory_deprecate` or the REST edit-proposal routes.
````

````md
REST save, upsert-by-source and MCP `memory_add` in both forms. Only a client bug or a forgery attempt sends such an entry; proposals are made through `memory_edit` / `memory_deprecate` or the REST proposal routes.
````


第 14 处 —— 文件：`docs/deployment.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````md
REST save、upsert-by-source 与两种传输上的 MCP `memory_add`。
````

````md
REST save、upsert-by-source 与两形态的 MCP `memory_add`。
````


- [ ] **Step 7.8：重生成实施计划（含任务 7）并提交文档**

```bash
git -C <检出> add docs
git -C <检出> commit -F /tmp/lt-n5-ctrl/msg-9.txt
rtk proxy git -C <检出> log --oneline -1 | cut -c1-80
rtk proxy git -C <检出> status --short
```

提交信息见附录 A 的第 9 条；提交后核对：分支是 `write-face-pointer-guard`、父提交是上一步的提交、status 干净。

### Task 8：定向复审 #2 的可选小修（N2-1 后端入口用例钉「先于置信度判定」/ N2-3 rustdoc 收三行）

**Files:**
- Modify: `crates/lingtai-mcp/tests/direct.rs`——后端入口用例 `backend_add_reserved_pointer_skips_the_extract_call` 挂判定器、多发一发短正文、补页内正向对照；它与工具层用例的 rustdoc 各收成三行

**Interfaces:**
- Consumes:
  - 任务 7 的后端入口用例；既有接口 `DirectBackend::with_judge` 与 `LlmConfidenceJudge`（`lingtai_mcp::LlmConfidenceJudge::new(ChatClient)`，判定与抽取都打 `/chat/completions`）
- Produces:
  - 无新接口、无新用例函数（direct 二进制仍 48 条）；变异清单新增 M21

- [ ] **Step 8.1：改后端入口用例与两处 rustdoc（终态代码见任务 7.1 / 7.3 的代码块——两份片段已重导成盘面终态）。改了什么：① 后端入口用例给后端挂上 `LlmConfidenceJudge`，与抽取器指向同一枚 `expect(0)` 的桩；把请求收成闭包 `req(body, sources)`，多发一发够不着抽取门的短正文（`"短正文。"`，min_chars 10）——这一发只有置信度判定可能花调用；原有的长正文那发、`Invalid` 且点名条目的断言、零写入断言不动。② 页内正向对照：另起一枚 `expect(1)` 的桩（应答 `{"confidence": 0.9}`），只挂判定器的后端用普通 source 发同样的短正文——恰一次判定，证明零命中不是因为这条路径本就不调判定器。③ 工具层用例的 rustdoc 四行收三行；后端入口用例的 rustdoc 写成三行。**

- [ ] **Step 8.2：跑测试，确认全绿；clippy 与 fmt**

Run:

```bash
CARGO_TARGET_DIR=/private/tmp/lt-n5-target cargo test -p lingtai-mcp --test direct; cargo clippy -p lingtai-mcp --all-targets -- -D warnings; cargo fmt --all -- --check
```

Expected: direct 48 / 48（用例数不变）；clippy 与 fmt 干净；`git status --short` 只有 `crates/lingtai-mcp/tests/direct.rs`

- [ ] **Step 8.3：提交**

```bash
git -C <检出> add crates
git -C <检出> commit -F /tmp/lt-n5-ctrl/msg-10.txt
rtk proxy git -C <检出> log --oneline -1 | cut -c1-80
rtk proxy git -C <检出> status --short
```

提交信息见附录 A 的第 10 条；提交后核对：分支是 `write-face-pointer-guard`、父提交是上一步的提交、status 干净。

- [ ] **Step 8.4：变异核验（M21 新增——入口判定挪到置信度判定之后；连同 M20 在新提交上重跑。其余十九条的变异文件与杀死它们的用例都不在 `tests/direct.rs` 里，沿 `7103a920` 上的读数）**

Run:

```bash
node /tmp/lt-n5-ctrl/n5/mut.js /private/tmp/lt-n5-mut M20,M21
```

Expected: 两条全 killed，都红在后端入口用例的 wiremock verify（M21：短正文那发的判定被花掉一次）

| 编号 | 文件 | 改动（旧 → 新） | 跑哪组测试 | 该由谁杀 |
|---|---|---|---|---|
| M20 | `crates/lingtai-mcp/src/direct.rs` | `        if let Some(entry) = reserved_proposal_pointer(&req.sources) { ⏎ ` → `        if let Some(entry) = reserved_proposal_pointer(&req.sources).filter(\|_\| false) { ⏎ ` | `mcpdb` | backend_add_reserved_pointer_skips_the_extract_call（后端入口判定失效：抽取被调用一次） |
| M21 | `crates/lingtai-mcp/src/direct.rs` | `        if let Some(entry) = reserved_proposal_pointer(&req.sources) { ⏎             return Err(CoreError::Invalid(reserved_pointer_msg(entry)).into()); ⏎         } ⏎ ` → `（空）`；`            .resolve_confidence(type_.as_str(), req.title.as_deref(), &req.body) ⏎             .await; ⏎ ` → `            .resolve_confidence(type_.as_str(), req.title.as_deref(), &req.body) ⏎             .await; ⏎         if let Some(entry) = reserved_proposal_pointer(&req.sources) { ⏎             return Err(CoreError::Invalid(reserved_pointer_msg(entry)).into()); ⏎         } ⏎ ` | `mcpdb` | backend_add_reserved_pointer_skips_the_extract_call（入口判定挪到置信度判定之后：短正文那发的判定被花掉一次） |

「跑哪组测试」对应 mut.js 里的分组：types = `cargo test -p lingtai-types reserved_proposal_pointer`，memory = `cargo test -p lingtai-memory --test proposals`，server = `cargo test -p lingtai-server --test proposals`，mcp = `cargo test -p lingtai-mcp --test rest rest_memory_add_rejects_reserved_pointer`（网关形态），mcpl = `cargo test -p lingtai-mcp --lib memory_add_rejects`（direct 形态单测），mcpd = `cargo test -p lingtai-mcp --test direct memory_add_reserved_pointer_skips`（抽取不调用）。

- [ ] **Step 8.5：门（代码尖端全量门 + accept-m3）后落收口记档，重生成实施计划（含任务 8）并提交文档**

```bash
git -C <检出> add docs
git -C <检出> commit -F /tmp/lt-n5-ctrl/msg-11.txt
rtk proxy git -C <检出> log --oneline -1 | cut -c1-80
rtk proxy git -C <检出> status --short
```

提交信息见附录 A 的第 11 条；提交后核对：分支是 `write-face-pointer-guard`、父提交是上一步的提交、status 干净。

## 附录 A：提交信息

````
msg-0.txt
docs: 批 N 五级规格与实施计划——写面拒绝保留的提案指针（提案行只经 propose_* 出生；MemoryService::add / update 两个咽口 + upsert-by-source 入口 fail-fast）
````

````
msg-1.txt
feat(types): 保留提案指针的判定三件——提案行只经 propose_* 出生，写面要按前缀拒 lt:edit: / lt:deprecate:

is_reserved_proposal_pointer（按前缀判：proposal_kind_of 对裸前缀与双前缀答 None，按它判会漏这两种形态）、reserved_proposal_pointer（返回命中条目，拒绝时点名用）、reserved_pointer_msg（协议层英文文案）。测试 reserved_proposal_pointer_matches_by_prefix 覆盖两族 / 裸前缀 / 双前缀命中，与其余指针族（lt:t: / lt:e: / lt:promote: / lt:generalize: / lt:edits: / lt:）及普通串不命中。计划「执行约定」里落盘核对器的说明订正为「片段在盘上逐字节在场核对」随本笔。
````

````
msg-10.txt
test(mcp): 后端入口用例钉住「先于置信度判定」并补正向对照；两处测试文档注释收三行（定向复审第二轮的 Minor）

定向复审 #2（opus，范围 466ad78e..39378dfb）判「可合并」（0 Critical / 0 Important），两条可选小修落实：
- N2-1：后端入口用例 backend_add_reserved_pointer_skips_the_extract_call 此前只钉抽取（没配判定器）——文档写的「先于抽取与置信度判定」里，置信度那一半没有用例守。现给后端挂上 LlmConfidenceJudge，与抽取器指向同一枚零命中的桩；多发一发够不着抽取门的短正文（min_chars 10，这一发只有置信度判定可能花调用）。页内正向对照：去掉保留指针、判定器换到另一枚 expect(1) 的桩，同样的短正文花一次判定——证明零命中不是因为这条路径本就不调判定器。
- N2-3：工具层与后端入口两条用例的 rustdoc 各收成三行。
只动测试文件，生产代码零差异。direct 48 / 48、clippy 与 fmt 干净；变异 M20 / M21 在本提交上重跑与新增的结果随后记档。
````

````
msg-11.txt
docs: 写面拒绝保留的提案指针——收口记档（architecture 已知边界两条、规格 §四 / §六 / §七、里程碑与全量标准校准；定向复审第二轮的文档面小修）

第二轮定向复审（opus，范围 466ad78e..39378dfb）判「可合并」（0 Critical / 0 Important），合并前要做的都在本提交，零生产代码改动：
- architecture §10 已知边界补两条（两语）：写面守卫之前的存量伪造提案行（三种旁效按形态）；其余 lt: 指针族客户端可写、被 dream / 合规面按前缀信任而不看 scope（基线既有的跨 scope 提权面，本批没有引入、也没有收）。第二条按复审的五处订正逐处读码核实后落笔：reconcile_archived 的承载行须 active 且 semantic；判重探测没有 scope 也没有 status 谓词（pending 的伪造行就够）；画像单键探测取 id 最小的首见行，承载行已归档时更新被拒、整轮画像在该 owner 处中止并每轮重演；SQLite 的保留期豁免 session 形态不要求 lt:t: 前缀；前提按条目分写（记忆 id / 用户名 / session id）。另补 source_view 回表先于读权门触被指向行 recency 一处。
- 规格：§三 同步补准上面几处条件；§四 门读数与审查链；§六 终审与修复波次（两轮定向复审的处置、红绿表、变异表）；§七 后续账（lt: 信任面收口置顶——写面是否整族保留 lt: 待仓库主人裁定）；§一 行号统一取基线并在节首注明（复审 N2-4）；状态头改为等合并令。
- 部署须知与冻结契约第 15 条两语：「instead of landing pending / 由『落 pending』改为拒绝」改准为「落库」——upsert-by-source 的新建臂缺省落 active、命中既有行时是并入（复审 N2-2）。
- 里程碑索引两语补本批行；testing 两语全量标准校准句 2460 / 99（分支代码尖端 5f9cf38a）；specs 索引状态。
门读数（代码尖端 5f9cf38a）：全量门 2460 / 0 / 99（288 秒）、accept-m3 ALL PASS、ui-verify 653 / 653 按面等价沿用（static/ 与 Web 路由文件相对 4442320d 零差异）、变异二十条全 killed（十九条在 7103a920 上，M20 / M21 在 5f9cf38a 上）。实施计划补任务 8；被任务 8 改写过的两条片段重导成盘面终态。
````

````
msg-2.txt
fix(memory): 写面与编辑面拒绝保留的提案指针——MemoryService::add 落库前拒，update 拒旧值里没有的保留指针条目

add 是所有写面的汇点（REST save / MCP memory_add 两形态 / upsert 新建臂 / CLI / hooks / dream），在这里拒等于一并覆盖、新增写面天然在内。update 拒「旧值里没有的保留提案指针条目」（静默读旧值只为比对，不触行 recency）；旧值自带的照常保留——合法提案行的 PATCH 沿用旧 sources 走 update，不得被误拒。
删 add_reviewed 里「带提案指针的行留 pending」的守卫：add 先拒，它不再可达。存储层 add_memory / update_memory 不校验——propose_* 与测试夹具在那一层造合法提案行。存量伪造行不动数据：批准仍由 apply 事务的同 scope 守卫拒（422）。
测试（tests/proposals.rs，18 → 19）：两条经写面造指针行的用例改写为 add_rejects_reserved_proposal_pointers / update_rejects_new_reserved_proposal_pointer / legacy_forged_cross_scope_proposal_is_rejected_on_approve（存量行改经存储层直种）。计划随执行订正重生成（订正三条记在规格 §六）。
````

````
msg-3.txt
fix(server): upsert-by-source 入口拒绝保留的提案指针（先于判存探测）+ REST / MCP 回归用例

source 以 lt:edit: / lt:deprecate: 打头即 400。判存探测按 source 前缀扫全库：不先拒，同 source 上有存量行就答 200（走更新臂改写它）、没有就新建，二者可分——多出一条「某 source 上有没有别人的在途提案」的探测旁路；入口先拒之后两种情况同答。
用例：server/tests/proposals.rs 追加三条（13 → 16）——save_rejects_reserved_proposal_pointers / upsert_by_source_rejects_reserved_pointer_at_entry / user_cannot_forge_cross_scope_proposal_via_write_face（双用户链路：普通用户 save 400、本人库零行；存量伪造行经 REST 批准 422、他人目标不动）；lingtai-mcp lib_tests.rs 加 memory_add_rejects_reserved_proposal_pointers（invalid_params、文案点名条目、零行）。upsert 用例另钉「入口先于判存探测」：被拒的请求不触存量行的 last_accessed_at（探测走 lt.get 会刷新它）。计划随执行订正重生成。
````

````
msg-4.txt
docs: 写面拒绝保留的提案指针——CLAUDE.md / api 两语（save、upsert-by-source 分支、提案小节两条、审计留痕小节、memory_add 工具表）/ architecture 两语（自动审细节、apply 事务守卫段）/ configuration 两语 auto_approve_min_confidence / frozen-contracts 两语第 15 条随动；specs 索引加本批行；批 N 四级规格 §七-1 补涟漪普查的更正与去向
````

````
msg-5.txt
fix(memory): 写面拒绝保留的提案指针——update 守卫先判有无保留指针再读旧值（任务审查 Minor）；四处测试加固

update 的守卫原先无条件多读一次旧值；改成 m.sources 里确有保留提案指针才静默读（绝大多数编辑零额外读），对外行为不变。
测试加固四处：单元用例负例补「指针出现在条目中部」（file:lt:edit:01AB——杀 starts_with 写成 contains 的变异）；update 用例的拒绝清单补裸前缀与双前缀（任务审查 Minor）；upsert 用例正向对照从 file:a.md 换成 lt:file:a.md（杀入口判定见 lt: 就拒的变异）；MCP 用例混入普通条目那条断言补错误码（任务审查 Minor）。
````

````
msg-6.txt
fix(mcp): memory_add 在工具层拒绝保留的提案指针——两形态同为 invalid_params；终审修复波次

整分支终审（opus）I-1：规格与对外通告写「MCP memory_add 两形态答 invalid_params」，实际只有 direct 形态如此——lingtai local 网关跑的是 RestBackend，上游 400 被 bail! 包成 anyhow，err_data 落 internal_error；网关形态此前没有用例，任务审查没发现。入参错答成「服务端内部错误」，网关的 Agent 会重试而不是改入参。修法沿 handoff_list「工具层校验、两形态一致」的先例：MemServer::memory_add 在调后端之前判定，命中即 invalid_params + 同一文案；领域咽口（MemoryService::add）保留作纵深。顺带收掉 Minor M-6——带保留指针的长正文此前在 direct 形态会先花掉一次 LLM 抽取调用才被拒。
用例：网关形态（MemServer + RestBackend 指 wiremock）——带保留指针的四条用例上游 POST /api/memories 零命中、答 INVALID_PARAMS 且点名条目，普通 source 照常出上游恰一次；direct 形态带抽取器——长正文 + 保留指针时 /chat/completions 零命中。两条在修复前都红。
Minor 采纳：M-1 三处旧注释（apply 同 scope 守卫的两处存储层注释、target_pinned 审计注释）；M-2「双前缀」一词两义——本批的函数、测试与文案改称「嵌套前缀」（proposal_kind_of 里既有的「双前缀」指两族并存，不动），写面补两族并存用例；M-3 编辑咽口补组合情形（旧值自带一个保留指针、再新增另一个 → 拒并点名新增的）与「被拒不触行 recency」断言；M-4 upsert 入口守卫先于 writer 门（reader 带保留指针答 400、换普通 source 仍 403）。
不采纳 M-11（单条文案按条目说话是对的）；M-5 的参数描述与工具描述是 prompt 面改动、须附行为证据，留后续账。
````

````
msg-7.txt
docs: 写面拒绝保留的提案指针——终审修复波次的两语订正与实施计划补任务 6

整分支终审（opus）判「修完再合」，文档面按裁定订正（两语成对）：
- I-1：api 提案小节、工具清单与冻结契约第 15 条写明 MCP 的判定在工具层——lingtai local 网关与 direct 形态同答 invalid_params，不是网关对上游拒绝一贯答的 internal_error；architecture 自动审细节同步。
- I-2：api 提案小节与冻结契约第 15 条末句如实写存量伪造行——批准仍被 apply 事务的同 scope 守卫拦，但其余旁效还在（留属主待审队列、跨 scope 占目标的单开互斥、proposal_target_pinned 回填读目标 1 bit），读路径修复记后续账。
- Minor：M-2「双前缀」一词两义，本批文案改称「嵌套前缀」；M-5 §3 签名表随 §3.2 更新；M-7 规格事实 3（生产里的 CLI 不直接调门面）与事实 4（rollback 整体恢复 sources、不经 update）改准；M-8 冻结契约第 14 条加「已被第 15 条取代」的互指、部署文档升级须知补一行（沿批 H 的体例）；M-9「只保留提案两族」的裁定入规格边界。
- 规格 §一-7 如实记更正：初稿写「错误映射现成」，只核了 direct 形态。
- 实施计划补任务 6（修复波次：测试先行、工具层判定、五条新变异）；被任务 6 改写过的早期片段重导成盘面终态（沿任务 5 的约定——计划里的代码与盘面同源）。
门读数、收口记档随其后的收口提交。
````

````
msg-8.txt
fix(mcp): DirectBackend::add 入口拒绝保留的提案指针——REST save 不再先花模型调用；定向复审第二轮的测试补强

定向复审（opus，范围 88614878..466ad78e）判「还需修（轻）」：代码面可合并，订正全在文档与测试，生产代码只此一处。
Minor-5：REST save 不经工具层（处理函数直达 st.mcp.backend.add），带保留指针的写入此前仍先花一次置信度判定调用（开了 extract_on_add 且正文够长再加一次抽取）才 400。DirectBackend::add 入口加一道与工具层同对函数、同文案的判定，先于抽取与置信度判定；工具层判定留给网关形态，领域咽口保留作纵深。用例：后端直调（绕过工具层）带指针的长正文——/chat/completions 零命中、CoreError::Invalid 且点名条目；修复前红在被命中一次。
测试自证补强：reader 次序用例补「bob 对目标 scope 确有读权」的读得到断言，零行断言改查请求写的 scope（原查本人库——写入若真放行也照绿）；工具层抽取用例补页内正向对照（同一装配换普通 source 的长正文会花一次抽取并拆成两行）；MCP 单测删重复断言、补「空数组与不传等价」；写面用例的文档注释收成三行。
存储层 apply 同 scope 守卫的注释不再说过头：跨 scope 的提案行除了守卫之前的存量伪造行，还有目标 / 提案行事后被迁了 scope的情形，同样 422。
````

````
msg-9.txt
docs: 写面拒绝保留的提案指针——定向复审第二轮的两语订正（其余 lt: 指针族的跨 scope 效应如实入档）

Important-1：规格边界里「其余 lt: 族客户端可写，伪造只伤伪造者自己的行」不成立（终审 Minor M-9 的初稿、我照代码注释的范围写宽了）。读码核实：dream 与合规面有五处不看 scope 的按前缀消费位——upgrade 的 reconcile_archived 归档的是被指向的原件（任意 scope）；升格 / 晋升 / 泛化的判重探测会被任意 scope 里的伪造指针挡住；画像轮的单键探测先探到伪造者的行并更新它；lt:t: 指针让他人该 session 的转录豁免保留期清理。这是基线既有的提权面，本批零回归、也未收它；规格 §三 改准，处置（消费位加属主过滤；写面是否整族保留 lt: 交仓库主人裁定）置后续账。
Minor：REST save 的入口判定入档（api 自动批条、architecture 自动审细节两语）；存量伪造行分 pending / active 两种形态如实写（api 提案小节、冻结契约第 15 条、规格边界）；api 提案小节的后续账改指 architecture §10（在飞规格路径归档后会成死链）；中英对齐（both forms、「提案路由」、「单条与列表」）；规格里的行号锚点随本波插入的行更新。
实施计划补任务 7。
````
