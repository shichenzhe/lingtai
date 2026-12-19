# 指针消费位绑定属主 + 画像轮归档行容错 + 保留期豁免收紧（批 N 七级）实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** dream 的四个 `lt:` 指针消费位（升格批准对账、升格参与资格判重、晋升 / 泛化防重①、画像件探测）加「承载行与目标同库」判定；归档的画像件不再让画像轮整轮中止；SQLite 保留期「被引用豁免」的两条现存绕过收掉、两后端逐断言等价。

**Architecture:** 判定都在消费位的 Rust 代码里做——取行一律静默读或复用本就返回整行的查询，比 scope 字符串精确相等；不改存储契约签名、不做迁移。画像轮把探测提前到 LLM 调用之前并返回 `Probe::{Absent, ArchivedOnly, Row}`，归档这一类逐 owner 失败转成计数 `skipped_archived`（报告字段 + 事件 additive 键 + 日志字段）。保留期豁免的 SQL 两侧改成元素级、`lt:t:` 前缀锚定、精确子串（SQLite `json_each` + `substr` + `instr`；PG `jsonb_array_elements_text` + `starts_with` + `strpos`）。

**Tech Stack:** Rust（edition 2024 / 1.91）、rusqlite（bundled，JSON1 `json_each`）、sqlx / PostgreSQL（`jsonb`）、wiremock（dream 集成测试的假 chat）。

**Spec:** `docs/archive/specs/2026-12-19-lt-consumer-scope-guard.md`

## Global Constraints

- 四个消费位的「属主一致」判定一律比对承载行与目标的 scope 字符串**精确相等**：升格对账与资格判重比原件的 scope；晋升比目标库 `project:<project>`；泛化比映射到的 team；画像比归纳库。
- 消费位的判定一律静默读，不触任何行的 `last_accessed_at`、不做 N+1 回读：三个按指针取行的消费位（升格判重、晋升 / 泛化防重、画像探测）都用本就返回整行的 `memories_by_source_prefix`（一次查询、id 升序）；升格对账复用轮首的全量快照，目标的 scope 取自同一份快照。
- 存量数据不动：跨库的指针行不删、不改状态、不落版本——本批只是让消费位不再认领它们。
- 状态口径不变：资格判重与晋升 / 泛化判重①仍认任意状态的承载行；画像件探测只把归档行排除在「可更新」之外，pending / conflict 行照旧走 update。
- 归档画像件这一类逐 owner 失败转成计数（`ProfileReport::skipped_archived`），不加循环层兜底；`profile_pass` 的 `Err` 语义不变（整轮不可达或底账读写失败）。
- 保留期豁免两后端逐断言等价：元素级、`lt:t:` 前缀锚定、精确子串——SQLite 用 `json_each` + `substr` + `instr`，PG 用 `jsonb_array_elements_text` + `starts_with` + `strpos`，两侧都不用 LIKE 匹配用户串；存储契约的签名不动。
- 零 schema 迁移、零依赖；`dream.profile` 事件多一个 additive 键 `skipped_archived`；REST / MCP 的路由、应答与工具描述不改；`static/` 与 Web 路由文件零改动。
- 注释：rustdoc ≤3 行；不做批次编号考古（代码注释里不写批次名，文档里用日期）；日志与错误文案协议层英文。
- 提交信息、文档、注释用中文；技术术语与代码标识符保持原文。
- 一个检出一个 `CARGO_TARGET_DIR`（本批 `/private/tmp/lt-n7-target`）；git 一律 `git -C <检出>`。
- 测试夹具里的存量指针行一律直接经存储层落库（`lt.store.add_memory(&NewMemory { … })`），不经门面、不经写面。

## 执行约定

- 检出：`/private/tmp/lt-n7-wt`（分支 `lt-consumer-scope-guard`，基线 main `3a02e045`）；下文的 `<检出>` 指它。
- 所有 `cargo` 命令在检出根执行，`CARGO_TARGET_DIR=/private/tmp/lt-n7-target`（命令里已带）。
- 编辑由数据驱动：`node /tmp/lt-n7-ctrl/n7/apply.js <检出> <步骤号> --write` 落盘（缺省干跑，锚点须恰一次）；落盘后 `cargo fmt --all`，再 `node /tmp/lt-n7-ctrl/n7/sync.js <检出> <步骤号>` 核对每个片段在盘上逐字节在场；不在场 = rustfmt 改了格式，把定形采纳回片段并重生成本计划——计划里的代码与盘面因此不分歧。
- 提交信息全文在 `/tmp/lt-n7-ctrl/msg-N.txt`（附录 A 收录）。提交后核对分支、父提交与 status。
- 测试夹具里的存量指针行一律直接经存储层落库（`lt.store.add_memory(&NewMemory { … })`），不经门面、不经写面。
- PG 用例在未设 `LINGTAI_TEST_PG_DSN` 时由夹具跳过（`skip-warn`，用例数不变）；全量门（`scripts/test-all.sh`）恒注入 DSN，PG 臂由控制者在变异核验与全量门里复核。
- 行为门不适用：不动 prompt、解析语义与检索排序，判定全在 LLM 输出之后的确定性代码里，由 mock chat 的集成用例覆盖。
- 预期计数：lingtai-store lib +1（dual_tests::compliance 8 → 9）；lingtai-dream tests/upgrade 18 → 20、tests/promote 16 → 18、tests/profile 13 → 16。合计 +8，全量门 2471 → 2479。

## 开工前冲突扫描（任务两两共享文件或接口）

| 对 | 共享面 | 核过的结论 |
|---|---|---|
| 任务 1 × 任务 2 / 3 / 4 | 无共享文件、无接口往来（任务 1 只动 lingtai-store 的两条 SQL 与其 rustdoc、一条 store 用例） | 无冲突。任务 1 改的两条存储契约签名不动，dream 侧零感知 |
| 任务 2 × 任务 3 | 同 crate（lingtai-dream）、不同文件（`upgrade.rs` / `promote.rs`）；都用 `lt.store` 的按 source 取行口，但任务 2 与任务 3 都改用 `memories_by_source_prefix`（取整行） | 无冲突。任务 3 的 `--lib` 会连任务 2 的 lib 单测一起跑（任务 2 不改 lib 单测） |
| 任务 2 × 任务 4 | 同 crate、不同文件（`upgrade.rs` / `profile.rs`） | 无冲突。`ProfileReport` 的消费方只有 `dream_sched.rs`（任务 4 自己改）与测试 |
| 任务 3 × 任务 4 | 同 crate、不同文件 | 无冲突 |
| 任务 1–4 × 任务 5 | 任务 5 只写文档，文字取自规格 §二 的设计 1–7 | 一致：升格同库、晋升 / 泛化目标库、画像本人库与 `skipped_archived`、保留期元素级精确匹配。任务 5 的十二处锚点在基线里各恰一次（已数过） |
| 任务 4 内部 | 九处编辑同文件 `profile.rs`：模块文档两段、`ProfileReport` 字段、`profile_pass` 累加、`inputs.is_empty()` 之后插入、`existing` 改写、`probe_by_source` 整体替换、事件 payload | 锚点互不重叠；`existing` 的改写依赖同一步里插入的 `probe` 绑定（同一步落盘，编译时同时在场）。`ArchivedOnly` 在 LLM 调用前返回，`match probe { Probe::Row(m) => Some(m), _ => None }` 里不会走到归档行 |

逐任务自洽：

| 任务 | 用例断言 | 对照的代码 | 结论 |
|---|---|---|---|
| 1 | 七条过期行：两条合法指针豁免、五条被清（无引用 + 四种形似而非） | SQLite `json_each` + `substr` 前缀 + `instr`；PG `starts_with` + `strpos` | 一致。`s-split` 的两个元素 `lt:t:mac1` / `x<id>` 各自都不满足「`lt:t:` 打头且含行 id」；`s_under` 对 `sXunder` 精确子串不中 |
| 2 | 对账 1 归档 / 1 保持；判重 0、成簇 1；存量用例 `skipped_dup` 1、批准后 `reconciled_archived` 1 | `status_by_id` 带目标 scope、不等即 `continue`；`referenced_in_own_scope` 比原件 scope | 一致。两个单候选用例都依赖「簇只留 ≥2 名成员」（`upgrade.rs:560` `clusters.retain`，已核） |
| 3 | ⑯ `(1, 1, 0)`；⑰ 第二轮 `(2, 1, 1)` | L1 `row.scope == target`；L2 `row.scope == *team` | 一致。⑰ 第一轮 `(2, 1)` 是改前就成立的对照 |
| 4 | ⑴ `(created, updated) == (2, 0)`；⑵ `skipped_archived == 1` 且本轮只有 bob 的一次调用、下一轮全零；⑶ `(1, 0, 0)` | 探测只认 `m.scope == scope`、跳过归档行；`ArchivedOnly` 在 LLM 前返回并写水位 | 一致。⑴ 的 `created == 2` 含 mallory 自己那一轮（伪造行的键是 `lt:profile:default`，不算 mallory 的画像件，是她的输入）——owners 序 `default` < `mallory`；⑵ 初稿的 `skipped_unchanged == 1` 来自假 chat 恒回同一份画像（派发前预演改掉：第二轮换一份画像正文，bob 走 `updated == 1`——见步骤 4.1） |
| 5 | 无用例（文档） | — | 锚点唯一性已数过；两处删除后所在列表的前一条成为末条（列表无编号） |

审查口径自查：没有不断言任何东西的用例；两个测试辅助（`semantic_pointing`、`pointer_row`）形状相近但分属两个集成测试文件、各自文件内既有辅助都是同款手写 `NewMemory` 字面量，不抽公共 crate。

开工裁定（控制者先裁，进账本）：

- **R-7-1** `new.validate()` 失败路径保留 `?`：画像件是 user 型，校验只可能败在 scope 形状上，而 scope 出自 `scope_of_owner` / team owner 串——实际走不到。
- **R-7-2** 不加循环层兜底（未知错误计数后继续）：没有可测的注入口；R-7-1 与归档转计数之后，剩余 `Err` 按契约只有全局性故障，中止是对的。
- **R-7-3** 对账跳过跨库指针记 `debug`：存量行稳态下每个升格轮都会撞到，`warn` 会刷屏。
- **R-7-4** 保留期豁免不按 owner 绑定：要给两条存储契约加参数（波及两实现与测试替身），批 N 六级之后合法行的 owner 天然一致——记规格 §七。
- **R-7-5** `legacy_pending_cross_scope_proposal_is_not_cleaned` 的预期 `skipped_dup` 2 → 1 是行为变化，不是用例迁就：bob 侧原件重新获得升格资格。
- **R-7-6** 行为门不适用；ui-verify 与 accept-m3 不重跑（`static/` 与 Web 路由文件零改动、serve 路由与应答零改动），收口时以 `git diff --stat` 的空输出为据。

---

### Task 1：存储层：保留期「被引用豁免」两后端统一成元素级精确匹配

**Files:**
- Modify: `crates/lingtai-store/src/sqlite/compliance.rs`（`RETENTION_CANDIDATES` 常量与其 rustdoc）
- Modify: `crates/lingtai-store/src/pg/compliance.rs`（`RETENTION_CANDIDATES_WHERE` 常量与其 rustdoc、`purge_expired_transcripts_ids` 的 rustdoc 一句）
- Test: `crates/lingtai-store/src/dual_tests/compliance.rs`（+1 条双后端用例）

**Interfaces:**
- Consumes:
  - 既有：trait `StoreBackend::upsert_transcript_tristate_timed(&NewTranscript, Option<&str>) -> TranscriptUpsert`（`Some(RFC3339)` 以事件时间落库——两后端同口）
  - 既有：`b.set_dream_state(key, value)`、`b.add_memory(&NewMemory)`、`b.count_expired_transcripts(retention_days, now)`、`b.purge_expired_transcripts_ids(retention_days, batch, now)`、`b.get_transcript(id)`
  - 既有：夹具 `harness().await`（`cases`：sqlite 恒在；设了 `LINGTAI_TEST_PG_DSN` 才有 pg）、`nt(session_id, content)`（owner default、machine mac1）、`nm_scope(body, scope)`（缺省 pending，须显式置 active）
- Produces:
  - 行为：active 记忆的 sources **元素**以 `lt:t:` 打头、且含转录行 id 或含 `:<session_id>:`，才豁免；两后端同断言
  - wire：`purge_expired_transcripts_ids` / `count_expired_transcripts` 的签名与应答不变

- [ ] **Step 1.1：先写红：一条双后端用例——合法两形态照旧豁免，四种形似而非的引用不再豁免**

文件：`crates/lingtai-store/src/dual_tests/compliance.rs`——把下面的文本接在文件末尾（文件以换行结尾，文本以空行开头）：

````rust

/// 保留期「被引用豁免」只认**元素级精确**的 `lt:t:` 指针（双后端逐断言
/// 等价）：合法两形态（旧行 id 指针、内容寻址指针）照旧豁免；四种形似
/// 而非的引用不再豁免——①元素含 `:<session_id>:` 但没有 `lt:t:` 前缀
/// （不以 `lt:` 打头，写面不拦）；②`LT:t:` 大小写变体（写面判定区分
/// 大小写，不拦）；③行 id 恰被切断分布在相邻两个元素之间；④session id
/// 里的 `_` 被当成单字符通配（`s_under` 对上 `sXunder`）。改前 ①②③ 在
/// sqlite 上整列 LIKE 命中、④ 在两后端的 LIKE 模式下命中——持有者引用
/// 的那条转录免于清理。
#[tokio::test]
async fn retention_exemption_requires_exact_lt_t_pointer_equivalent_across_backends() {
    let h = harness().await;
    for (name, b) in &h.cases {
        // 七条过期行同属 default owner；造行序 = ULID 时序（2ms 间隔——
        // 水位比较依赖 id 序 = 生成序）
        let mut ids = Vec::new();
        for (i, sess) in [
            "s-by-id",
            "s-by-session",
            "s-bare",
            "s-no-prefix",
            "s-upper",
            "s-split",
            "s_under",
        ]
        .iter()
        .enumerate()
        {
            ids.push(
                b.upsert_transcript_tristate_timed(
                    &nt(sess, &format!("内容{i}")),
                    Some("2026-10-19T00:00:00Z"),
                )
                .await
                .unwrap()
                .record
                .id,
            );
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        // 水位盖过全部行（已提炼——排除「未提炼」豁免的干扰）
        b.set_dream_state("enc:o:default", ids.last().unwrap())
            .await
            .unwrap();

        // 合法两形态：照旧豁免
        let mut m = nm_scope("旧行 id 指针", "personal:default");
        m.status = MemoryStatus::Active;
        m.sources = vec![format!("lt:t:mac1:20261019:{}", ids[0])];
        b.add_memory(&m).await.unwrap();
        let mut m = nm_scope("内容寻址指针", "personal:default");
        m.status = MemoryStatus::Active;
        m.sources = vec!["lt:t:mac1:s-by-session:0123456789abcdef".to_string()];
        b.add_memory(&m).await.unwrap();

        // 形似而非的四种引用：不豁免
        let mut m = nm_scope("无 lt:t: 前缀", "personal:default");
        m.status = MemoryStatus::Active;
        m.sources = vec!["x:mac1:s-no-prefix:0123456789abcdef".to_string()];
        b.add_memory(&m).await.unwrap();
        let mut m = nm_scope("大小写变体", "personal:default");
        m.status = MemoryStatus::Active;
        m.sources = vec!["LT:t:mac1:s-upper:0123456789abcdef".to_string()];
        b.add_memory(&m).await.unwrap();
        let mut m = nm_scope("行 id 跨元素切断", "personal:default");
        m.status = MemoryStatus::Active;
        m.sources = vec!["lt:t:mac1".to_string(), format!("x{}", ids[5])];
        b.add_memory(&m).await.unwrap();
        let mut m = nm_scope("下划线不当通配", "personal:default");
        m.status = MemoryStatus::Active;
        m.sources = vec!["lt:t:mac1:sXunder:0123456789abcdef".to_string()];
        b.add_memory(&m).await.unwrap();

        let now = "2026-11-28T12:00:00.000000000Z";
        assert_eq!(
            b.count_expired_transcripts(30, now).await.unwrap(),
            5,
            "{name}：预警口径——只有两条合法指针豁免"
        );
        assert_eq!(
            b.purge_expired_transcripts_ids(30, 100, now)
                .await
                .unwrap()
                .len(),
            5,
            "{name}：清理口径同预警"
        );
        for (i, why) in [(0, "旧行 id 指针"), (1, "内容寻址指针")] {
            let row = b.get_transcript(&ids[i]).await.unwrap().unwrap();
            assert!(
                row.purged_at.is_none() && !row.content.is_empty(),
                "{name}：{why} 豁免"
            );
        }
        for (i, why) in [
            (2, "无引用"),
            (3, "无 lt:t: 前缀"),
            (4, "LT:t: 大小写变体"),
            (5, "行 id 跨元素切断"),
            (6, "下划线不当通配"),
        ] {
            let row = b.get_transcript(&ids[i]).await.unwrap().unwrap();
            assert!(
                row.purged_at.is_some() && row.content.is_empty(),
                "{name}：{why} 不豁免"
            );
        }
    }
}
````

Run:

```bash
CARGO_TARGET_DIR=/private/tmp/lt-n7-target cargo test -p lingtai-store --lib -- retention_exemption_requires_exact
```

Expected: 红在 sqlite 臂：`retention_exemption_requires_exact_lt_t_pointer_equivalent_across_backends` 的「预警口径——只有两条合法指针豁免」断言不成立（改前答 1 而不是 5——无 `lt:t:` 前缀、`LT:t:` 大小写变体、行 id 跨元素切断、下划线通配四种都被整列 LIKE 当成引用）。未设 `LINGTAI_TEST_PG_DSN` 时 pg 臂由夹具跳过并打 `skip-warn`，属正常。

- [ ] **Step 1.2：转绿：SQLite 候选谓词改 `json_each` 元素级 + `substr` 前缀锚定 + `instr` 精确子串，PG 侧 `LIKE` 换 `starts_with` + `strpos`；两侧 rustdoc 写成与代码一致**

共 3 处：

第 1 处 —— 文件：`crates/lingtai-store/src/sqlite/compliance.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust

impl SqliteStore {
    /// 保留期候选谓词（两档豁免内嵌，
    /// [`SqliteStore::purge_expired_transcripts_ids`] 与
    /// [`SqliteStore::count_expired_transcripts`] 共用单点）：
    /// - `purged_at IS NULL`：tombstone 行不再入候选（幂等）；
    /// - `at < ?cutoff`：保留期外（cutoff 归一 Z 纳秒串字典序直比）；
    /// - **dream 水位豁免**：`id <= COALESCE((SELECT value
    ///   FROM dream_state WHERE key='enc:o:'||owner), '')`——行 id 超
    ///   该 owner 行水位（或无水位 → COALESCE 空串，非空 ULID 恒 `>`
    ///   空串 → 谓词 false）即未提炼不清理；
    /// - **被引用豁免**：NOT EXISTS active 记忆 sources 含
    ///   `lt:t:` 指针，**双形态**：①旧行 id 指针
    ///   （LIKE 锚定：`%"lt:t:%<id>%`——26 位 ULID 与内容寻址 16 位
    ///   hex 域不同不误收）②内容寻址指针
    ///   `lt:t:<machine>:<session_id>:<hash>`（LIKE 冒号双锚定：
    ///   `%:<session_id>:%`——session 前有 machine 层不可前缀锚定；
    ///   双冒号天然防 session 前缀包含误配〔`:conv-w01` 不会命中
    ///   `:conv-w012:`〕。同 session 多段共享豁免 = 粒度变粗，保守
    ///   安全侧。session_id 含 `_` 时 LIKE 单字符通配可宽一档误配，
    ///   同为保守侧，记档接受）。非 active 引用不豁免。
    ///   **双后端形态微差**（终审 Minor-1）：sqlite 整列 LIKE（sources
    ///   为 TEXT）理论上可跨 JSON 相邻元素边界误配（id 恰被切断分布在
    ///   两元素间）——后果 = 多豁免一行不清，**保守安全侧**；PG 侧
    ///   `RETENTION_CANDIDATES_WHERE` 走 `jsonb_array_elements_text`
    ///   元素级精确匹配。语义同为「宁多留勿误清」。
    const RETENTION_CANDIDATES: &str = "
      SELECT t.id FROM transcripts t
      WHERE t.purged_at IS NULL AND t.at < ?1
        AND t.id <= COALESCE(
          (SELECT s.value FROM dream_state s WHERE s.key = 'enc:o:' || t.owner),
          '')
        AND NOT EXISTS (
          SELECT 1 FROM memories m
          WHERE m.status = 'active'
            AND (m.sources LIKE '%\"lt:t:%' || t.id || '%'
                 OR m.sources LIKE '%:' || t.session_id || ':%')
        )";
````

````rust

impl SqliteStore {
    /// 保留期候选谓词（两档豁免内嵌，
    /// [`SqliteStore::purge_expired_transcripts_ids`] 与
    /// [`SqliteStore::count_expired_transcripts`] 共用单点）：
    /// - `purged_at IS NULL`：tombstone 行不再入候选（幂等）；
    /// - `at < ?cutoff`：保留期外（cutoff 归一 Z 纳秒串字典序直比）；
    /// - **dream 水位豁免**：`id <= COALESCE((SELECT value
    ///   FROM dream_state WHERE key='enc:o:'||owner), '')`——行 id 超
    ///   该 owner 行水位（或无水位 → COALESCE 空串，非空 ULID 恒 `>`
    ///   空串 → 谓词 false）即未提炼不清理；
    /// - **被引用豁免**：NOT EXISTS active 记忆的 sources 元素是
    ///   `lt:t:` 指针，**双形态**：①旧行 id 指针（元素含行 id——26 位
    ///   ULID 与内容寻址 16 位 hex 域不同不误收）②内容寻址指针
    ///   `lt:t:<machine>:<session_id>:<hash>`（元素含
    ///   `:<session_id>:`——session 前有 machine 层不可前缀锚定；双冒号
    ///   天然防 session 前缀包含误配〔`:conv-w01` 不会命中
    ///   `:conv-w012:`〕。同 session 多段共享豁免 = 粒度变粗，保守
    ///   安全侧）。非 active 引用不豁免。元素级 + `instr` 精确子串——
    ///   不用整列 LIKE（会跨相邻元素边界匹配，且 SQLite LIKE 对 ASCII
    ///   大小写不敏感、把 session_id 里的 `_` 当通配，两条都是保留期
    ///   绕过面）；与 PG `RETENTION_CANDIDATES_WHERE` 逐断言等价。
    const RETENTION_CANDIDATES: &str = "
      SELECT t.id FROM transcripts t
      WHERE t.purged_at IS NULL AND t.at < ?1
        AND t.id <= COALESCE(
          (SELECT s.value FROM dream_state s WHERE s.key = 'enc:o:' || t.owner),
          '')
        AND NOT EXISTS (
          SELECT 1 FROM memories m
          WHERE m.status = 'active'
            AND EXISTS (
              SELECT 1 FROM json_each(m.sources) je
              WHERE substr(je.value, 1, 5) = 'lt:t:'
                AND (instr(je.value, t.id) > 0
                     OR instr(je.value, ':' || t.session_id || ':') > 0)
            )
        )";
````


第 2 处 —— 文件：`crates/lingtai-store/src/pg/compliance.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
    /// `RETENTION_CANDIDATES` 同语义——两档豁免内嵌：dream 水位
    /// `enc:o:<owner>` COALESCE 空串即全豁免；active 记忆 sources 的
    /// `lt:t:` 行 id 指针，sources 是 JSONB 须经
    /// `jsonb_array_elements_text` 元素级匹配——LIKE 直打列上无
    /// `jsonb ~~ text` 操作符）。cutoff/now 绑 TIMESTAMPTZ（列型）。
````

````rust
    /// `RETENTION_CANDIDATES` 同语义——两档豁免内嵌：dream 水位
    /// `enc:o:<owner>` COALESCE 空串即全豁免；active 记忆 sources 的
    /// `lt:t:` 指针双形态，sources 是 JSONB 须经
    /// `jsonb_array_elements_text` 元素级匹配——LIKE 直打列上无
    /// `jsonb ~~ text` 操作符）。cutoff/now 绑 TIMESTAMPTZ（列型）。
````


第 3 处 —— 文件：`crates/lingtai-store/src/pg/compliance.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
/// transcripts 保留候选谓词的
/// 共享 WHERE 段——purge 与 count 两语句**单点共用**（防「首轮预警计数
/// 与实际清理」语义漂移，对齐 SQLite `RETENTION_CANDIDATES` 的同款
/// 收口；$1 = cutoff）。两档豁免内嵌：dream 水位 `enc:o:<owner>`
/// （COALESCE 空串 = 无水位全豁免）；active 记忆 sources 的 `lt:t:`
/// 指针**双形态**：旧行 id 指针 + 内容寻址指针
/// `lt:t:<session_id>:<hash>`（前缀精确锚定 `lt:t:<session_id>:`，
/// 同 session 多段共享豁免——保守安全侧）——sources 是 JSONB，
/// LIKE 直打列上无 `jsonb ~~ text` 操作符，须经
/// `jsonb_array_elements_text` 元素级匹配（元素级精确 vs
/// sqlite 整列 LIKE 的形态微差见 sqlite 侧注——语义
/// 同为「宁多留勿误清」）。
const RETENTION_CANDIDATES_WHERE: &str = "t.purged_at IS NULL AND t.at < $1
   AND t.id <= COALESCE(
     (SELECT s.value FROM dream_state s
      WHERE s.key = 'enc:o:' || t.owner),
     '')
   AND NOT EXISTS (
     SELECT 1 FROM memories m
     WHERE m.status = 'active'
       AND EXISTS (
         SELECT 1 FROM jsonb_array_elements_text(m.sources) AS je(val)
         WHERE je.val LIKE 'lt:t:%'
           AND (je.val LIKE '%' || t.id || '%'
                OR je.val LIKE '%:' || t.session_id || ':%')
       )
   )";
````

````rust
/// transcripts 保留候选谓词的
/// 共享 WHERE 段——purge 与 count 两语句**单点共用**（防「首轮预警计数
/// 与实际清理」语义漂移，对齐 SQLite `RETENTION_CANDIDATES` 的同款
/// 收口；$1 = cutoff）。两档豁免内嵌：dream 水位 `enc:o:<owner>`
/// （COALESCE 空串 = 无水位全豁免）；active 记忆 sources 的 `lt:t:`
/// 指针**双形态**：旧行 id 指针（元素含行 id）+ 内容寻址指针
/// `lt:t:<machine>:<session_id>:<hash>`（元素含 `:<session_id>:`，
/// 同 session 多段共享豁免——保守安全侧）。sources 是 JSONB，须经
/// `jsonb_array_elements_text` 元素级匹配；子串用 `strpos` 精确判——
/// 不把 `t.id` / `t.session_id` 拼进 LIKE 模式（`_` / `%` 会成通配，
/// 宽一档误配成豁免）；与 SQLite 侧逐断言等价。
const RETENTION_CANDIDATES_WHERE: &str = "t.purged_at IS NULL AND t.at < $1
   AND t.id <= COALESCE(
     (SELECT s.value FROM dream_state s
      WHERE s.key = 'enc:o:' || t.owner),
     '')
   AND NOT EXISTS (
     SELECT 1 FROM memories m
     WHERE m.status = 'active'
       AND EXISTS (
         SELECT 1 FROM jsonb_array_elements_text(m.sources) AS je(val)
         WHERE starts_with(je.val, 'lt:t:')
           AND (strpos(je.val, t.id) > 0
                OR strpos(je.val, ':' || t.session_id || ':') > 0)
       )
   )";
````


Run:

```bash
CARGO_TARGET_DIR=/private/tmp/lt-n7-target cargo test -p lingtai-store --lib -- dual_tests::compliance export_purge
```

Expected: 全绿：`dual_tests::compliance` 9 条（既有 8 + 新 1）与 `sqlite::tests::export_purge` 8 条（它是 lib 的内联测试模块，没有独立的测试目标）。PG 臂由控制者带 DSN 复核。

- [ ] **Step 1.3：格式与 lint**

Run:

```bash
cargo fmt --all &&
cargo clippy -p lingtai-store --all-targets -- -D warnings
```

Expected: fmt 无改动；clippy 零告警。

- [ ] **Step 1.4：提交**

```bash
git -C <检出> add crates/lingtai-store/src/sqlite/compliance.rs crates/lingtai-store/src/pg/compliance.rs crates/lingtai-store/src/dual_tests/compliance.rs
git -C <检出> commit -F /tmp/lt-n7-ctrl/msg-1.txt
rtk proxy git -C <检出> log --oneline -1 | cut -c1-80
rtk proxy git -C <检出> status --short
```

提交信息见附录 A 的第 1 条；提交后核对：分支是 `lt-consumer-scope-guard`、父提交是上一步的提交、status 干净。

### Task 2：dream upgrade：批准对账与参与资格判重只认同库指针

**Files:**
- Modify: `crates/lingtai-dream/src/upgrade.rs`（`reconcile_archived`、`upgrade_pass` 步骤 2 的判重、新私有函数 `referenced_in_own_scope`）
- Test: `crates/lingtai-dream/tests/upgrade.rs`（+2 条用例；存量用例 `legacy_pending_cross_scope_proposal_is_not_cleaned` 的预期随行为变化并加延伸段）

**Interfaces:**
- Consumes:
  - 既有：`lt.store.memories_by_source_prefix(&prefix) -> Vec<Memory>`（元素级前缀命中的整行、id 升序、任意 scope 与状态、静默——免 N+1 回读）、`lt.store.get_memory_quiet(&id) -> Option<Memory>`（用例断言取行）
  - 既有：`lt.set_status(id, MemoryStatus, actor, reason)`、`lt.store.add_memory(&NewMemory)`、`lt.store.upsert_vector(id, dims, &[f32])`
  - 既有（测试辅助，文件内已有）：`upsert_transcript`、`active_episodic_in_scope`、`semantics_of`、`versions_of`、`chat_returning`、常量 `UPGRADE_TRUE`
  - 既有事实：`cluster_candidates` 只留成员数 ≥2 的簇（单候选不成簇、不触 LLM）。
- Produces:
  - 行为：`reconcile_archived` 只归档「承载行与目标同 scope」的 `lt:e:` 目标；跨库指针 debug 级跳过、不动目标
  - 行为：参与资格判重只认「承载行 scope == 原件 scope」的 `lt:e:` 引用（任意状态）；别库的引用不再把原件计入 `skipped_dup`
  - 报告字段语义不变（`reconciled_archived` / `skipped_dup` / `clusters_scanned` / `proposals_created`）。

- [ ] **Step 2.1：先写红：两条新用例 + 存量跨库用例的预期改动与延伸段**

共 3 处：

第 1 处 —— 文件：`crates/lingtai-dream/tests/upgrade.rs`——把下面的文本接在文件末尾（文件以换行结尾，文本以空行开头）：

````rust

/// 一条 active semantic，sources 是指向 `targets` 各行 id 的 `lt:e:` 指针
///（直接经存储层落库——存量行的形态不经门面）。
async fn semantic_pointing(
    lt: &Lingtai,
    scope: &str,
    title: &str,
    body: &str,
    targets: &[&Memory],
) -> Memory {
    lt.store
        .add_memory(&NewMemory {
            type_: MemoryType::Semantic,
            scope: scope.into(),
            title: Some(title.into()),
            body: body.into(),
            confidence: 0.6,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: targets.iter().map(|m| format!("lt:e:{}", m.id)).collect(),
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        })
        .await
        .unwrap()
}

/// 批准对账只认同库指针：存量伪造行（mallory 库里的 active semantic，
/// `lt:e:` 指向 bob 的原件）跑升格轮后，bob 的原件保持 active、伪造行
/// 原样；同库对照——bob 库里指向另一条原件的 semantic 让那条原件照旧
/// 被对账归档。改前：按 id 归档，不看 scope——伪造行指向谁、谁的原件
/// 就被归档。
#[tokio::test]
async fn reconciliation_ignores_cross_scope_pointer_rows() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let t1 = upsert_transcript(&lt, "s-victim", "会话一内容").await;
    std::thread::sleep(Duration::from_millis(2));
    let t2 = upsert_transcript(&lt, "s-own", "会话二内容").await;
    let victim = active_episodic_in_scope(
        &lt,
        "personal:bob",
        "连接池治理乙",
        "数据库连接经常耗尽，部署 pgbouncer 中间件缓解。",
        &t1,
    )
    .await;
    let own = active_episodic_in_scope(
        &lt,
        "personal:bob",
        "索引治理",
        "慢查询先看执行计划，再补覆盖索引并复查。",
        &t2,
    )
    .await;
    let forged = semantic_pointing(
        &lt,
        "personal:mallory",
        "伪造的跨库规则",
        "2026-12-19 之前经写面造出的跨库指针行。",
        &[&victim],
    )
    .await;
    let _bob_rule = semantic_pointing(
        &lt,
        "personal:bob",
        "索引治理规则",
        "慢查询先看执行计划，再补覆盖索引并复查生效。",
        &[&own],
    )
    .await;

    // 单候选不成簇（clusters 只留 ≥2 名成员）：本轮不触 LLM
    let (_s, chat) = chat_returning(UPGRADE_TRUE).await;
    let rep = upgrade_pass(Arc::clone(&lt), &chat, 50, false)
        .await
        .unwrap();

    assert_eq!(rep.reconciled_archived, 1, "只有同库原件被对账归档");
    assert_eq!(
        (rep.skipped_dup, rep.proposals_created),
        (0, 0),
        "跨库引用不算判重；单候选不成簇"
    );
    let got = lt
        .store
        .get_memory_quiet(&victim.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        got.status,
        MemoryStatus::Active,
        "跨库指针不认：原件保持 active"
    );
    let got = lt.store.get_memory_quiet(&own.id).await.unwrap().unwrap();
    assert_eq!(got.status, MemoryStatus::Archived, "同库指针照旧归档");
    let got = lt
        .store
        .get_memory_quiet(&forged.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (got.status.clone(), got.scope.as_str()),
        (MemoryStatus::Active, "personal:mallory"),
        "伪造行原样"
    );
    assert!(
        versions_of(dir.path(), &forged.id).is_empty(),
        "伪造行不落版本"
    );
}

/// 参与资格判重只认同库引用：bob 的两条近向量原件里有一条被 mallory
/// 库的存量伪造行以 `lt:e:` 指着。对账守卫归上一条用例；这里钉判重——
/// 对账已修、只把判重改坏时红在 `skipped_dup`。改前（两道都没修）这一
/// 轮先把它跨库归档，它进不了候选窗，剩下的单成员不成簇；改后两条都
/// 入候选、照常成簇，产物落 bob 的库。
#[tokio::test]
async fn cross_scope_reference_does_not_mask_upgrade_eligibility() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    let t1 = upsert_transcript(&lt, "s-b1", "会话一内容").await;
    std::thread::sleep(Duration::from_millis(2));
    let t2 = upsert_transcript(&lt, "s-b2", "会话二内容").await;
    let b1 = active_episodic_in_scope(
        &lt,
        "personal:bob",
        "连接池治理甲",
        "数据库连接耗尽，用 pgbouncer 做中间件后缓解。",
        &t1,
    )
    .await;
    let b2 = active_episodic_in_scope(
        &lt,
        "personal:bob",
        "连接池治理乙",
        "数据库连接经常耗尽，部署 pgbouncer 中间件缓解。",
        &t2,
    )
    .await;
    lt.store
        .upsert_vector(&b1.id, 2, &[0.99, 0.1])
        .await
        .unwrap();
    lt.store
        .upsert_vector(&b2.id, 2, &[0.98, 0.12])
        .await
        .unwrap();
    let forged = semantic_pointing(
        &lt,
        "personal:mallory",
        "伪造的跨库规则",
        "2026-12-19 之前经写面造出的跨库指针行。",
        &[&b1],
    )
    .await;

    let (_s, chat) = chat_returning(UPGRADE_TRUE).await;
    let rep = upgrade_pass(Arc::clone(&lt), &chat, 50, false)
        .await
        .unwrap();

    assert_eq!(rep.skipped_dup, 0, "跨库引用不算判重");
    assert_eq!(
        (rep.clusters_scanned, rep.proposals_created),
        (1, 1),
        "bob 的两条原件照常成簇升格"
    );
    let rule = semantics_of(&lt, MemoryStatus::Active)
        .await
        .into_iter()
        .find(|m| m.scope == "personal:bob")
        .expect("规则落在 bob 的库");
    let mut want = vec![format!("lt:e:{}", b1.id), format!("lt:e:{}", b2.id)];
    want.sort();
    let mut got = rule.sources.clone();
    got.sort();
    assert_eq!(got, want, "产物指向簇内两条原件");
    for m in [&b1, &b2] {
        assert_eq!(
            lt.store
                .get_memory_quiet(&m.id)
                .await
                .unwrap()
                .unwrap()
                .status,
            MemoryStatus::Archived,
            "同库规则的原件同轮被对账归档"
        );
    }
    let got = lt
        .store
        .get_memory_quiet(&forged.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(got.status, MemoryStatus::Active, "伪造行原样");
}
````


第 2 处 —— 文件：`crates/lingtai-dream/tests/upgrade.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
    assert_eq!(rep.skipped_dup, 2);
````

````rust
    // 只认同库引用：alice 侧成员被滤除；bob 侧原件不再被 alice 库的提议
    // 压制（重新获得升格资格——单候选不成簇，本轮仍不产提议）
    assert_eq!(rep.skipped_dup, 1);
````


第 3 处 —— 文件：`crates/lingtai-dream/tests/upgrade.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
        "不得动存量提议（无版本行）"
    );
    for m in [&a, &b] {
        assert_eq!(
            lt.store.get_memory(&m.id).await.unwrap().unwrap().status,
            MemoryStatus::Active,
            "提议未批准，原件不得被对账归档"
        );
    }
}
````

````rust
        "不得动存量提议（无版本行）"
    );
    for m in [&a, &b] {
        assert_eq!(
            lt.store.get_memory(&m.id).await.unwrap().unwrap().status,
            MemoryStatus::Active,
            "提议未批准，原件不得被对账归档"
        );
    }

    // 人工批准这枚存量跨库提议之后：提议行所在库（alice）的原件照旧被
    // 对账归档；bob 侧原件不被跨库指针归档（单候选不成簇，不触 LLM）
    lt.set_status(&legacy.id, MemoryStatus::Active, "alice", "approve legacy")
        .await
        .unwrap();
    let (_s2, chat2) = chat_returning(UPGRADE_TRUE).await;
    let rep = upgrade_pass(Arc::clone(&lt), &chat2, 50, false)
        .await
        .unwrap();
    assert_eq!(rep.reconciled_archived, 1, "只归档同库原件");
    assert_eq!(
        lt.store
            .get_memory_quiet(&a.id)
            .await
            .unwrap()
            .unwrap()
            .status,
        MemoryStatus::Archived,
        "alice 库的原件照旧被对账归档"
    );
    assert_eq!(
        lt.store
            .get_memory_quiet(&b.id)
            .await
            .unwrap()
            .unwrap()
            .status,
        MemoryStatus::Active,
        "bob 库的原件不被跨库指针归档"
    );
}
````


Run:

```bash
CARGO_TARGET_DIR=/private/tmp/lt-n7-target cargo test -p lingtai-dream --test upgrade
```

Expected: 三处红：`reconciliation_ignores_cross_scope_pointer_rows`（「跨库指针不认：原件保持 active」不成立——改前按 id 归档）、`cross_scope_reference_does_not_mask_upgrade_eligibility`（「bob 的两条原件照常成簇升格」不成立——改前答 `(0, 0)`：轮首对账先把被指着的那条原件跨库归档，它进不了候选窗；`skipped_dup` 那条断言在改前是空过的，它钉的是「对账已修、只把判重改坏」）、`legacy_pending_cross_scope_proposal_is_not_cleaned`（改前 `skipped_dup` 为 2）。17 passed / 3 failed；其余 17 条照旧绿。

- [ ] **Step 2.2：转绿：`status_by_id` 的值带上 scope，取到目标后先比 scope；判重换成 `referenced_in_own_scope`（一次取整行、比 scope）**

共 9 处：

第 1 处 —— 文件：`crates/lingtai-dream/src/upgrade.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
/// 批准对账（幂等）：扫 active 且 sources 含 `lt:e:` 指针的
/// semantic，指针原件仍 active 且 `type==episodic`（type 守卫：`lt:e:` 误指/
````

````rust
/// 批准对账（幂等）：扫 active 且 sources 含 `lt:e:` 指针的
/// semantic，指针原件与承载行**同 scope**（跨库指针——存量伪造行、
/// 聚类门前的历史提议——不认）且仍 active、`type==episodic`（type 守卫：`lt:e:` 误指/
````


第 2 处 —— 文件：`crates/lingtai-dream/src/upgrade.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
//! 1. **对账**：扫 active 且 sources 含 `lt:e:` 指针的 semantic，逐指针取
//!    原件——仍 active 且 `type==episodic`（type 守卫：`lt:e:` 误指或
````

````rust
//! 1. **对账**：扫 active 且 sources 含 `lt:e:` 指针的 semantic，逐指针取
//!    原件——承载行与原件**同 scope**（跨库指针是存量伪造行或聚类门前的
//!    历史提议，debug 级跳过）、仍 active 且 `type==episodic`（type 守卫：
//!    `lt:e:` 误指或
````


第 3 处 —— 文件：`crates/lingtai-dream/src/upgrade.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
//!    无从判定）；`lt:e:<id>` 已被任一记忆 sources 引用者 skipped_dup
````

````rust
//!    无从判定）；`lt:e:<id>` 已被同库记忆的 sources 引用者 skipped_dup
//!    （别库的引用——存量伪造行、跨库历史提议——不算）
````


第 4 处 —— 文件：`crates/lingtai-dream/src/upgrade.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
        let ptr = format!("lt:e:{}", m.id);
        if !lt.store.memories_by_source(&ptr).await?.is_empty() {
            tracing::debug!(memory_id = %m.id,
                "dream upgrade: already referenced by a memory's sources; skip");
            report.skipped_dup += 1;
            continue;
        }
````

````rust
        if referenced_in_own_scope(&lt, m).await? {
            tracing::debug!(memory_id = %m.id,
                "dream upgrade: already referenced by a memory's sources in its own scope; skip");
            report.skipped_dup += 1;
            continue;
        }
````


第 5 处 —— 文件：`crates/lingtai-dream/src/upgrade.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
    // 2. 窗口 + 参与资格滤除（无 lt:t: 指针不参与；已被 lt:e: 引用者 dup）
````

````rust
    // 2. 窗口 + 参与资格滤除（无 lt:t: 指针不参与；已被同库 lt:e: 引用者 dup）
````


第 6 处 —— 文件：`crates/lingtai-dream/src/upgrade.rs`——找到下面这段锚点（须恰出现一次），在它**之前**插入下面的文本：

````rust
/// 窗口聚类（实现取简）：
````

````rust
/// `lt:e:<id>` 指针是否被**同库**行承载（参与资格判重）：跨库引用——
/// 存量伪造行、聚类门前的历史提议——不压制本库原件的升格资格；任意
/// 状态的承载行都算。
async fn referenced_in_own_scope(lt: &Lingtai, episodic: &Memory) -> anyhow::Result<bool> {
    Ok(lt
        .store
        .memories_by_source_prefix(&format!("lt:e:{}", episodic.id))
        .await?
        .iter()
        .any(|row| row.scope == episodic.scope))
}

````


第 7 处 —— 文件：`crates/lingtai-dream/src/upgrade.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
    let mut status_by_id: HashMap<String, (MemoryStatus, MemoryType, bool)> = all
        .iter()
        .map(|m| (m.id.clone(), (m.status.clone(), m.type_.clone(), m.pinned)))
        .collect();
````

````rust
    let mut status_by_id: HashMap<String, (MemoryStatus, MemoryType, bool, String)> = all
        .iter()
        .map(|m| {
            (
                m.id.clone(),
                (m.status.clone(), m.type_.clone(), m.pinned, m.scope.clone()),
            )
        })
        .collect();
````


第 8 处 —— 文件：`crates/lingtai-dream/src/upgrade.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
            let Some((status, type_, pinned)) = status_by_id.get(id) else {
                continue; // 指针悬空：幂等不动
            };
````

````rust
            let Some((status, type_, pinned, target_scope)) = status_by_id.get(id) else {
                continue; // 指针悬空：幂等不动
            };
            if target_scope != &sem.scope {
                // 跨库指针（存量伪造行、聚类门前的历史提议）：归档只对同库
                // 原件生效。存量行稳态下每轮都会撞到——debug 级，不进告警面
                tracing::debug!(memory_id = %id, semantic_id = %sem.id,
                    target_scope = %target_scope, semantic_scope = %sem.scope,
                    "dream upgrade reconcile: lt:e: pointer crosses scope; skip archiving");
                continue;
            }
````


第 9 处 —— 文件：`crates/lingtai-dream/src/upgrade.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
            status_by_id.insert(
                id.to_string(),
                (MemoryStatus::Archived, type_.clone(), *pinned),
            );
````

````rust
            status_by_id.insert(
                id.to_string(),
                (
                    MemoryStatus::Archived,
                    type_.clone(),
                    *pinned,
                    target_scope.clone(),
                ),
            );
````


Run:

```bash
CARGO_TARGET_DIR=/private/tmp/lt-n7-target cargo test -p lingtai-dream --test upgrade &&
CARGO_TARGET_DIR=/private/tmp/lt-n7-target cargo test -p lingtai-dream --lib
```

Expected: 20 passed（既有 18 + 新 2）；lib 单测照旧全绿。

- [ ] **Step 2.3：格式与 lint（落盘后 rustfmt 可能改了新片段的排版——按任务说明的交接项把定形采纳回片段）**

Run:

```bash
cargo fmt --all &&
cargo clippy -p lingtai-dream --all-targets -- -D warnings
```

Expected: fmt 只动本任务新写的行；clippy 零告警。

- [ ] **Step 2.4：提交**

```bash
git -C <检出> add crates/lingtai-dream/src/upgrade.rs crates/lingtai-dream/tests/upgrade.rs
git -C <检出> commit -F /tmp/lt-n7-ctrl/msg-2.txt
rtk proxy git -C <检出> log --oneline -1 | cut -c1-80
rtk proxy git -C <检出> status --short
```

提交信息见附录 A 的第 2 条；提交后核对：分支是 `lt-consumer-scope-guard`、父提交是上一步的提交、status 干净。

### Task 3：dream promote：晋升 / 泛化的指针防重①只认目标库

**Files:**
- Modify: `crates/lingtai-dream/src/promote.rs`（L1 与 L2 的防重①、模块文档两处）
- Test: `crates/lingtai-dream/tests/promote.rs`（+2 条用例、+1 个辅助 `pointer_row`）

**Interfaces:**
- Consumes:
  - 既有：`lt.store.memories_by_source_prefix(&prefix) -> Vec<Memory>`（前缀命中的完整行，id 升序，任意 scope 与状态——scope 已在返回的行里）
  - 既有：`lt.store.set_acl(scope, user, Role)`、`lt.store.set_project_team(slug, team_scope)`、`lt.store.get_memory_quiet(&id)`
  - 既有（测试辅助，文件内已有）：`add_semantic`、`add_semantic_at`、`attach_embedder`、`memories_in`、`chat_returning`、常量 `CONF_FLOOR` / `DEDUP_SIM`
  - 任务 2 之后的工作树（本任务不改 `upgrade.rs`）。
- Produces:
  - 行为：L1 防重①只认 scope == 目标库 `project:<project>` 的 `lt:promote:<id>` 指针行；L2 只认 scope == 映射到的 team 的 `lt:generalize:<id>` 指针行
  - 状态口径不变（任意状态的指针行都算）；`promote_pass` 的签名、报告结构与事件不变。

- [ ] **Step 3.1：先写红：两条用例——别库的伪造指针行不压制晋升；映射改过的 team 重新获得泛化**

文件：`crates/lingtai-dream/tests/promote.rs`——把下面的文本接在文件末尾（文件以换行结尾，文本以空行开头）：

````rust

/// 存量指针行：直接经存储层落库（不经门面——2026-12-19 之前经写面
/// 造出的行的形态），sources 是给定的单条指针。
async fn pointer_row(lt: &Lingtai, scope: &str, pointer: &str) -> Memory {
    lt.store
        .add_memory(&NewMemory {
            type_: MemoryType::Semantic,
            scope: scope.into(),
            title: Some("存量指针宿主".into()),
            body: "别库里的存量指针行，不该压制目标库的晋升或泛化。".into(),
            confidence: 0.5,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![pointer.to_string()],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        })
        .await
        .unwrap()
}

/// ⑯ 判重①只认目标库的指针行（L1）：alice 的语义记忆已被 mallory 库里
/// 的存量伪造行以 `lt:promote:<id>` 指着——改前判重命中、alice 永远晋不
/// 了升；改后照常晋升到 `project:lingtai`，伪造行原样。
#[tokio::test]
async fn l1_pointer_row_in_other_scope_does_not_mask_promotion() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    lt.store
        .set_acl("project:lingtai", "alice", Role::Writer)
        .await
        .unwrap();
    let orig = add_semantic(
        &lt,
        "personal:alice:lingtai",
        "连接池治理",
        "连接池耗尽时用 pgbouncer 缓解，并配置池上限与超时。",
    )
    .await;
    let forged = pointer_row(&lt, "personal:mallory", &format!("lt:promote:{}", orig.id)).await;

    let (_server, chat) =
        chat_returning(r#"{"worth_sharing": true, "confidence": 0.9, "reason": "跨人通用"}"#).await;
    let rep = promote_pass(
        Arc::clone(&lt),
        Some(chat),
        20,
        CONF_FLOOR,
        CONF_FLOOR,
        DEDUP_SIM,
        false,
        false,
    )
    .await
    .unwrap();
    assert_eq!(
        (rep.l1.candidates, rep.l1.promoted, rep.l1.skipped_promoted),
        (1, 1, 0),
        "别库的指针行不算已晋升"
    );

    let promoted = memories_in(&lt, "project:lingtai", &MemoryStatus::Active).await;
    assert_eq!(promoted.len(), 1, "产物落在目标库");
    assert!(
        promoted[0]
            .sources
            .contains(&format!("lt:promote:{}", orig.id))
    );
    let got = lt
        .store
        .get_memory_quiet(&forged.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (got.status.clone(), got.scope.as_str()),
        (MemoryStatus::Active, "personal:mallory"),
        "伪造行原样"
    );
}

/// ⑰ 判重①只认映射到的 team 库的指针行（L2）：两个项目当年泛化到
/// `team:old`，映射改到 `team:eng` 之后——改前两条候选都算「已泛化」、
/// `team:eng` 永远拿不到泛化件；改后照常泛化一次，`team:old` 的旧产物
/// 原样。
#[tokio::test]
async fn l2_pointer_rows_in_old_team_scope_do_not_mask_generalization_after_remap() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    let _embedder_srv = attach_embedder(&lt).await;
    lt.store
        .set_project_team("lingtai", "team:old")
        .await
        .unwrap();
    lt.store
        .set_project_team("mcp-gateway", "team:old")
        .await
        .unwrap();
    let a = add_semantic_at(
        &lt,
        "project:lingtai",
        "限流治理",
        "对外接口统一按令牌桶限流，突发上限两倍且秒级收敛。",
        Some("2024-03-01T00:00:00Z"),
    )
    .await;
    lt.store.upsert_vector(&a.id, 2, &[1.0, 0.0]).await.unwrap();
    let b = add_semantic_at(
        &lt,
        "project:mcp-gateway",
        "限流治理等价",
        "网关对外接口统一按令牌桶限流，突发上限两倍并秒级收敛。",
        Some("2025-04-02T00:00:00Z"),
    )
    .await;
    lt.store
        .upsert_vector(&b.id, 2, &[0.99, 0.1])
        .await
        .unwrap();
    let judge = r#"{"org_level": true, "confidence": 0.9, "reason": "跨项目通用"}"#;

    // 第一轮：映射指向 team:old——等价对泛化成 team:old 里的一条产物
    let (_s1, chat1) = chat_returning(judge).await;
    let rep = promote_pass(
        Arc::clone(&lt),
        Some(chat1),
        20,
        CONF_FLOOR,
        CONF_FLOOR,
        DEDUP_SIM,
        false,
        false,
    )
    .await
    .unwrap();
    assert_eq!(
        (
            rep.l2.candidates,
            rep.l2.generalized,
            rep.l2.skipped_promoted
        ),
        (2, 1, 1),
        "第一轮夹具：等价对泛化成 team:old 的一条产物，另一名簇成员计已泛化"
    );
    assert_eq!(
        memories_in(&lt, "team:old", &MemoryStatus::Active)
            .await
            .len(),
        1
    );

    // 映射改到 team:eng
    lt.store
        .set_project_team("lingtai", "team:eng")
        .await
        .unwrap();
    lt.store
        .set_project_team("mcp-gateway", "team:eng")
        .await
        .unwrap();

    let (_s2, chat2) = chat_returning(judge).await;
    let rep = promote_pass(
        Arc::clone(&lt),
        Some(chat2),
        20,
        CONF_FLOOR,
        CONF_FLOOR,
        DEDUP_SIM,
        false,
        false,
    )
    .await
    .unwrap();
    assert_eq!(
        (
            rep.l2.candidates,
            rep.l2.generalized,
            rep.l2.skipped_promoted
        ),
        (2, 1, 1),
        "旧 team 库的指针行不算已泛化——新 team 库照常泛化一次"
    );
    let eng = memories_in(&lt, "team:eng", &MemoryStatus::Active).await;
    assert_eq!(eng.len(), 1, "team:eng 拿到泛化件");
    let mut want = vec![
        format!("lt:generalize:{}", a.id),
        format!("lt:generalize:{}", b.id),
    ];
    want.sort();
    let mut got = eng[0].sources.clone();
    got.sort();
    assert_eq!(got, want, "产物指向两条候选");
    assert_eq!(
        memories_in(&lt, "team:old", &MemoryStatus::Active)
            .await
            .len(),
        1,
        "旧产物原样"
    );
}
````

Run:

```bash
CARGO_TARGET_DIR=/private/tmp/lt-n7-target cargo test -p lingtai-dream --test promote
```

Expected: 两处红：`l1_pointer_row_in_other_scope_does_not_mask_promotion`（「别库的指针行不算已晋升」——改前答 `(1, 0, 1)`）、`l2_pointer_rows_in_old_team_scope_do_not_mask_generalization_after_remap`（第二轮答 `(2, 0, 2)`）。其余 16 条照旧绿。

- [ ] **Step 3.2：转绿：两处防重①由「非空」改成「存在 scope 等于目标库的行」；模块文档两处同步**

共 4 处：

第 1 处 —— 文件：`crates/lingtai-dream/src/promote.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
        // 防重①：已晋升指针（任一 lt:promote:<id> 前缀命中）
        if !lt
            .store
            .memories_by_source_prefix(&format!("lt:promote:{}", m.id))
            .await?
            .is_empty()
        {
            report.l1.skipped_promoted += 1;
            continue;
        }
````

````rust
        // 防重①：已晋升指针（目标库 `project:<project>` 里的 lt:promote:<id>
        // 前缀命中——别库的同键行是存量伪造，不压制晋升）
        if lt
            .store
            .memories_by_source_prefix(&format!("lt:promote:{}", m.id))
            .await?
            .iter()
            .any(|row| row.scope == target)
        {
            report.l1.skipped_promoted += 1;
            continue;
        }
````


第 2 处 —— 文件：`crates/lingtai-dream/src/promote.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
        // 防重①：已泛化指针（候选或作为簇成员被先行泛化——sources 多
        // 指针使两者都命中）
        if !lt
            .store
            .memories_by_source_prefix(&format!("lt:generalize:{}", m.id))
            .await?
            .is_empty()
        {
            report.l2.skipped_promoted += 1;
            continue;
        }
````

````rust
        // 防重①：已泛化指针（映射到的 team 库里的 lt:generalize:<id> 前缀
        // 命中——候选或作为簇成员被先行泛化，多指针使两者都命中；映射
        // 改过之后旧 team 库里的产物不算数，新 team 库重新获得泛化）
        if lt
            .store
            .memories_by_source_prefix(&format!("lt:generalize:{}", m.id))
            .await?
            .iter()
            .any(|row| row.scope == *team)
        {
            report.l2.skipped_promoted += 1;
            continue;
        }
````


第 3 处 —— 文件：`crates/lingtai-dream/src/promote.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
//! 3. **防重三路（LLM 前置）**：①已晋升指针——sources 前缀
//!    `lt:promote:<id>` 任一命中 → `skipped_promoted`（ULID 定长，前缀
//!    不误中他条）；②否决 memo——dream_state `pv:<id>:<hash16>`
````

````rust
//! 3. **防重三路（LLM 前置）**：①已晋升指针——sources 前缀
//!    `lt:promote:<id>` 在**目标库** `project:<project>` 任一命中 →
//!    `skipped_promoted`（别库的同键行是存量伪造，不算；ULID 定长，前缀
//!    不误中他条）；②否决 memo——dream_state `pv:<id>:<hash16>`
````


第 4 处 —— 文件：`crates/lingtai-dream/src/promote.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
//! 3. **防重三路（同 L1 形）**：①已泛化指针——sources 前缀
//!    `lt:generalize:<id>` 任一命中 → `skipped_promoted`（候选与等价
//!    簇成员都挂指针，簇成员跨轮不重复泛化）；②泛化否决 memo
````

````rust
//! 3. **防重三路（同 L1 形）**：①已泛化指针——sources 前缀
//!    `lt:generalize:<id>` 在**映射到的 team 库**任一命中 →
//!    `skipped_promoted`（候选与等价簇成员都挂指针，簇成员跨轮不重复
//!    泛化；映射变更后旧 team 库的产物不算数）；②泛化否决 memo
````


Run:

```bash
CARGO_TARGET_DIR=/private/tmp/lt-n7-target cargo test -p lingtai-dream --test promote &&
CARGO_TARGET_DIR=/private/tmp/lt-n7-target cargo test -p lingtai-dream --lib
```

Expected: 18 passed（既有 16 + 新 2）；lib 单测照旧全绿。

- [ ] **Step 3.3：格式与 lint**

Run:

```bash
cargo fmt --all &&
cargo clippy -p lingtai-dream --all-targets -- -D warnings
```

Expected: fmt 只动本任务新写的行；clippy 零告警。

- [ ] **Step 3.4：提交**

```bash
git -C <检出> add crates/lingtai-dream/src/promote.rs crates/lingtai-dream/tests/promote.rs
git -C <检出> commit -F /tmp/lt-n7-ctrl/msg-3.txt
rtk proxy git -C <检出> log --oneline -1 | cut -c1-80
rtk proxy git -C <检出> status --short
```

提交信息见附录 A 的第 3 条；提交后核对：分支是 `lt-consumer-scope-guard`、父提交是上一步的提交、status 干净。

### Task 4：dream profile：画像件探测绑定本人库、提前到 LLM 之前；归档的画像件转计数

**Files:**
- Modify: `crates/lingtai-dream/src/profile.rs`（`ProfileReport`、`profile_pass` 的累加、`profile_owner`、`probe_by_source`、新私有枚举 `Probe`、`finish_with_event`、模块文档）
- Modify: `crates/lingtai-server/src/dream_sched.rs`（画像臂 `info` 日志加一个字段）
- Test: `crates/lingtai-dream/tests/profile.rs`（+3 条用例、+2 个辅助 `rows_with_key` / `profile_body`）

**Interfaces:**
- Consumes:
  - 既有：`lt.store.memories_by_source_prefix(&prefix) -> Vec<Memory>`（元素级前缀命中的整行、id 升序、静默）、`lt.store.get_memory_quiet(&id) -> Option<Memory>`（用例断言取行）、`lt.store.add_memory(&NewMemory)`、`lt.store.set_dream_state(key, value)`、`lt.store.list_memories(…)`
  - 既有：`lt.set_status(id, MemoryStatus, actor, reason)`；存储层 `update_memory` 的归档守卫——行已归档而本次写会把状态带离 archived 时返回 `CoreError::IllegalTransition`
  - 既有（测试辅助，文件内已有）：`new_mem`、`seed_mixture`、`chat_returning`、`sent_user_messages`、`profile_event_payloads`、常量 `PROFILE_JSON`
  - 任务 3 之后的工作树（本任务不改 `upgrade.rs` / `promote.rs`）。
- Produces:
  - crate 私有：`enum Probe { Absent, ArchivedOnly, Row(Box<Memory>) }`；`probe_by_source(lt, source, scope) -> anyhow::Result<Probe>`（只认 `m.scope == scope` 且精确含键的行，取首见的未归档行；只有归档行 → `ArchivedOnly`）
  - pub：`ProfileReport` 新增字段 `skipped_archived: usize`（结构体仍是 `Copy`，其余字段不变）
  - 事件：`dream.profile` payload 多一个 additive 键 `skipped_archived`
  - 行为：本库只有已归档的画像件 → 不调 LLM、不更新、不复活，计 `skipped_archived`，水位推进（下一轮安静），事件照落；`profile_pass` 的 `Err` 语义不变

- [ ] **Step 4.1：先写红：三条用例，外加报告结构体的新字段——它只是让测试可编译的脚手架（此时恒 0，没有行为）：别库的伪造行不当锚；归档画像件不中止整轮且不调 LLM、后面的 owner 照常更新；同库归档行与未归档行并存时更新落在未归档行**

共 2 处：

第 1 处 —— 文件：`crates/lingtai-dream/tests/profile.rs`——把下面的文本接在文件末尾（文件以换行结尾，文本以空行开头）：

````rust

/// 库里 sources 精确含 `key` 的行（任意 scope，id 升序）。
async fn rows_with_key(lt: &Lingtai, key: &str) -> Vec<Memory> {
    lt.store
        .list_memories(None, None, None, None, None, 100, 0)
        .await
        .unwrap()
        .into_iter()
        .filter(|m| m.sources.iter().any(|s| s == key))
        .collect()
}

/// 假 chat 回的那份画像正文（`PROFILE_JSON` 的 `profile` 字段）。
fn profile_body() -> String {
    serde_json::from_str::<serde_json::Value>(PROFILE_JSON).unwrap()["profile"]
        .as_str()
        .unwrap()
        .to_string()
}

/// 画像件探测绑定本人库：别库里的同键行（2026-12-19 之前经写面造出
/// 的存量伪造行）不当锚——default 的归纳产物落在自己的库，伪造行的
/// scope、正文、状态、modified_at 原样。改前：首见的伪造行被当作既有
/// 画像件「更新」——default 的画像正文被写进 mallory 的行。
#[tokio::test]
async fn profile_probe_binds_to_own_library_and_ignores_forged_row_in_other_scope() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let mut m = new_mem(
        MemoryType::User,
        "personal:mallory",
        "伪造的 default 画像，正文不该被改写。",
        MemoryStatus::Active,
    );
    m.sources = vec![profile_source("default")];
    let forged = lt.store.add_memory(&m).await.unwrap();
    seed_mixture(&lt).await;

    let (_server, chat) = chat_returning(PROFILE_JSON).await;
    let report = profile_pass(Arc::clone(&lt), &chat, "default", true)
        .await
        .unwrap();
    assert_eq!(
        (report.created, report.updated),
        (2, 0),
        "default 与 mallory 各在自己的库新建画像件，没有行被更新"
    );

    let mine = rows_with_key(&lt, &profile_source("default")).await;
    assert_eq!(mine.len(), 2, "default 的画像件 + mallory 的伪造行");
    let own = mine
        .iter()
        .find(|m| m.scope == "personal:default")
        .expect("default 库里有了自己的画像件");
    assert_eq!(own.body, profile_body());
    assert_eq!(own.status, MemoryStatus::Active);
    let got = lt
        .store
        .get_memory_quiet(&forged.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(got.scope, "personal:mallory");
    assert_eq!(got.body, "伪造的 default 画像，正文不该被改写。");
    assert_eq!(got.status, MemoryStatus::Active);
    assert_eq!(got.modified_at, forged.modified_at, "伪造行原样");
}

/// 第二轮换的画像：`profile` 正文与 `PROFILE_JSON` 不同。
const PROFILE_JSON_CHANGED: &str =
    "{\"profile\":\"偏好详尽的代码注释与完整的事故复盘，重视可回滚。\",\"tags\":[\"偏好\"]}";

/// 归档的画像件不更新、不复活、不调 LLM、不中止整轮：alice 归档了自己
/// 的画像件之后输入再变——她这一轮计 `skipped_archived`、水位推进、不
/// 调 LLM；排在后面的 bob 同轮照常更新。改前：alice 的 `lt.update` 撞
/// 归档守卫报错，单 `?` 中止整轮，bob 饿死，下一轮重演。
#[tokio::test]
async fn profile_archived_row_skips_without_llm_and_does_not_starve_later_owners() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    for (scope, body) in [
        ("personal:alice", "alice 的偏好甲。"),
        ("personal:bob", "bob 的偏好甲。"),
    ] {
        lt.add(new_mem(MemoryType::User, scope, body, MemoryStatus::Active))
            .await
            .unwrap();
    }
    let (_server, chat) = chat_returning(PROFILE_JSON).await;
    let report = profile_pass(Arc::clone(&lt), &chat, "default", true)
        .await
        .unwrap();
    assert_eq!(report.created, 2, "两位 owner 各自建了画像件");

    // alice 归档自己的画像件；之后两边的输入都再变
    let alice_profile = rows_with_key(&lt, &profile_source("alice")).await.remove(0);
    lt.set_status(
        &alice_profile.id,
        MemoryStatus::Archived,
        "alice",
        "不再需要画像",
    )
    .await
    .unwrap();
    // 归档本身会刷 modified_at——「原样」以归档后的行为基线
    let alice_archived = lt
        .store
        .get_memory_quiet(&alice_profile.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(alice_archived.status, MemoryStatus::Archived);
    for (scope, body) in [
        ("personal:alice", "alice 的偏好乙。"),
        ("personal:bob", "bob 的偏好乙。"),
    ] {
        lt.add(new_mem(MemoryType::User, scope, body, MemoryStatus::Active))
            .await
            .unwrap();
    }

    // 第二轮换一份画像：内容变了才走更新分支（内容未变先短路，走不到
    // 归档守卫）
    let (server, chat) = chat_returning(PROFILE_JSON_CHANGED).await;
    let report = profile_pass(Arc::clone(&lt), &chat, "default", true)
        .await
        .unwrap();
    assert_eq!(report.skipped_archived, 1, "{report:?}");
    assert_eq!(report.updated, 1, "排在 alice 后面的 bob 照常更新");
    // alice 的这一轮没有调 LLM：本轮唯一的请求是 bob 的
    let sent = sent_user_messages(&server).await;
    assert_eq!(sent.len(), 1, "本轮只有 bob 的一次调用");
    assert!(sent[0].contains("bob 的偏好乙"));
    assert!(!sent[0].contains("alice 的偏好乙"));
    // 归档行原样
    let got = lt
        .store
        .get_memory_quiet(&alice_profile.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(got.status, MemoryStatus::Archived);
    assert_eq!(got.body, alice_archived.body);
    assert_eq!(got.modified_at, alice_archived.modified_at, "归档行原样");
    // 跳过进事件
    let alice_last = profile_event_payloads(dir.path())
        .into_iter()
        .rfind(|p| p["owner"] == "alice")
        .expect("alice 落了事件");
    assert_eq!(alice_last["skipped_archived"], 1);

    // 下一轮安静（水位已推进）
    let report = profile_pass(Arc::clone(&lt), &chat, "default", true)
        .await
        .unwrap();
    assert_eq!(report, ProfileReport::default(), "{report:?}");
    assert_eq!(
        server.received_requests().await.unwrap().len(),
        1,
        "安静轮零调用"
    );
}

/// 同库既有归档行又有未归档行（存量重复键）：更新落在未归档的那条
/// （id 序在后），归档行不被碰。改前：首见的归档行被拿去 `lt.update` →
/// 报错中止整轮。
#[tokio::test]
async fn profile_update_targets_non_archived_row_and_leaves_archived_row_alone() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let mut m = new_mem(
        MemoryType::User,
        "personal:default",
        "归档的旧画像，不该被改写。",
        MemoryStatus::Archived,
    );
    m.sources = vec![profile_source("default")];
    let archived = lt.store.add_memory(&m).await.unwrap();
    // 2ms 间隔钉死 id 序 = 生成序（同一毫秒内的 ULID 先后不定）
    std::thread::sleep(std::time::Duration::from_millis(2));
    let mut m = new_mem(
        MemoryType::User,
        "personal:default",
        "在用的旧画像。",
        MemoryStatus::Active,
    );
    m.sources = vec![profile_source("default")];
    let active = lt.store.add_memory(&m).await.unwrap();
    seed_mixture(&lt).await;

    let (_server, chat) = chat_returning(PROFILE_JSON).await;
    let report = profile_pass(Arc::clone(&lt), &chat, "default", true)
        .await
        .unwrap();
    assert_eq!(
        (report.updated, report.created, report.skipped_archived),
        (1, 0, 0),
        "{report:?}"
    );
    let got = lt
        .store
        .get_memory_quiet(&active.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (got.status.clone(), got.body.as_str()),
        (MemoryStatus::Active, profile_body().as_str())
    );
    let got = lt
        .store
        .get_memory_quiet(&archived.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(got.status, MemoryStatus::Archived);
    assert_eq!(got.body, "归档的旧画像，不该被改写。");
    assert_eq!(got.modified_at, archived.modified_at, "归档行原样");
}
````


第 2 处 —— 文件：`crates/lingtai-dream/src/profile.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
    pub skipped_parse_fail: usize,
````

````rust
    pub skipped_parse_fail: usize,
    /// 本库只有已归档的画像件（人已处置）：不更新、不复活、不调 LLM，
    /// 水位照推进。
    pub skipped_archived: usize,
````


Run:

```bash
CARGO_TARGET_DIR=/private/tmp/lt-n7-target cargo test -p lingtai-dream --test profile
```

Expected: 13 passed / 3 failed（新字段已在、恒 0，所以是断言红而不是编译错）。三处红：`profile_probe_binds_to_own_library_and_ignores_forged_row_in_other_scope`（改前把 mallory 的伪造行当既有画像件更新——答 `(0, 1)`）、`profile_archived_row_skips_without_llm_and_does_not_starve_later_owners`（改前第二轮 `unwrap()` 在 `IllegalTransition` 上 panic：alice 的 `lt.update` 撞归档守卫，整轮中止，bob 没被处理）、`profile_update_targets_non_archived_row_and_leaves_archived_row_alone`（同上）。其余 13 条照旧绿。

- [ ] **Step 4.2：转绿：探测加 scope 参数并返回 `Probe`（未归档优先）；探测提前到 LLM 调用之前，`ArchivedOnly` 分支计数、写水位、落事件后返回；`ProfileReport` / 累加 / 事件 payload / 调度层日志加 `skipped_archived`；模块文档同步**

共 9 处：

第 1 处 —— 文件：`crates/lingtai-dream/src/profile.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
//! 4. **单键 upsert**（幂等 = 内容不变不更新，版本链不动）：
//!    探测 sources **精确含** `lt:profile:<库用户段>` 的既有条目
//!    （`memories_by_source` 是前缀匹配，`lt:profile:default` 会误中
//!    `lt:profile:default2`——逐条核对精确成员，与 REST upsert 端点同款）：
//!    - 无 → `lt.add`（active user 型——政策：profile 自动批准
````

````rust
//! 4. **单键 upsert**（幂等 = 内容不变不更新，版本链不动）：
//!    探测**本人库**（scope 精确相等）sources **精确含**
//!    `lt:profile:<库用户段>` 的既有条目（按前缀取整行——
//!    `lt:profile:default` 会误中 `lt:profile:default2`，逐条核对
//!    精确成员，与 REST upsert 端点同款；别库的同键行——存量伪造或
//!    错位——不当锚；同库多行取首见的未归档行）。探测在 LLM 调用**之前**：
//!    - 无 → `lt.add`（active user 型——政策：profile 自动批准
````


第 2 处 —— 文件：`crates/lingtai-dream/src/profile.rs`——找到下面这段锚点（须恰出现一次），在它**之后**插入下面的文本：

````rust
//!      pending」），但 update 非新批准——不另落 approved 事件。
````

````rust
//!    - 本库只有**已归档**的行 → 不更新、不复活、不调 LLM：计
//!      `skipped_archived`，水位照推进（下轮安静，直到输入再变）。
````


第 3 处 —— 文件：`crates/lingtai-dream/src/profile.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
//! 失败分类沿编码级（encode.rs）：ChatClient 不可达（连接错误，含 DNS）
//! → 整轮 `Err`（含未处理的后续 owner；调度层 warn，下轮重试）；HTTP
//! 4xx/5xx 与 JSON 解析/校验失败 → 计数跳过（事件照落、memo 不写）。
````

````rust
//! 失败分类沿编码级（encode.rs）：ChatClient 不可达（连接错误，含 DNS）
//! → 整轮 `Err`（含未处理的后续 owner；调度层 warn，下轮重试）；HTTP
//! 4xx/5xx 与 JSON 解析/校验失败 → 计数跳过（事件照落、memo 不写）。
//! 逐 owner 的已知失败类（画像件已归档）同样转成计数，不中止整轮；此外
//! `Err` 只剩整轮不可达、底账读写失败，以及一处窄窗——探测与更新之间
//! 隔着归纳调用，期间被归档的行在 update 处报错中止本轮一次（下一轮按
//! 已归档跳过）；产出的 `validate` 恒过（正文非空、置信度与类型在界
//! 内），不另计。
````


第 4 处 —— 文件：`crates/lingtai-dream/src/profile.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
        total.skipped_parse_fail += rep.skipped_parse_fail;
````

````rust
        total.skipped_parse_fail += rep.skipped_parse_fail;
        total.skipped_archived += rep.skipped_archived;
````


第 5 处 —— 文件：`crates/lingtai-dream/src/profile.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
    if inputs.is_empty() {
        // 空素材：全零报告（memo 推进——下轮安静），不触 LLM 不落事件
        lt.store.set_dream_state(&memo_key, &watermark).await?;
        return Ok(report);
    }
````

````rust
    if inputs.is_empty() {
        // 空素材：全零报告（memo 推进——下轮安静），不触 LLM 不落事件
        lt.store.set_dream_state(&memo_key, &watermark).await?;
        return Ok(report);
    }

    // 画像件探测提前到 LLM 之前：本库只有已归档的画像件 → 人已处置，
    // 不更新、不复活、不调 LLM；水位照推进（下轮安静，直到输入再变）
    let probe = probe_by_source(lt, &source, &scope).await?;
    if matches!(probe, Probe::ArchivedOnly) {
        report.skipped_archived += 1;
        tracing::debug!(
            owner,
            "dream profile: profile row is archived; skip distilling"
        );
        lt.store.set_dream_state(&memo_key, &watermark).await?;
        finish_with_event(lt, owner, &source, &report).await?;
        return Ok(report);
    }
````


第 6 处 —— 文件：`crates/lingtai-dream/src/profile.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
    // 4. 单键 upsert：探测 sources 精确含该键的既有条目（前缀探测 + 精确核对）
    let existing = probe_by_source(lt, &source).await?;
````

````rust
    // 4. 单键 upsert：画像件已在 LLM 调用之前探测（本人库、未归档优先）
    let existing = match probe {
        Probe::Row(m) => Some(*m),
        // ArchivedOnly 已在 LLM 调用前返回
        _ => None,
    };
````


第 7 处 —— 文件：`crates/lingtai-dream/src/profile.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
/// 探测 sources **精确含** `source` 的既有条目（`memories_by_source` 前缀
/// 匹配——`lt:profile:a` 会误中 `lt:profile:ab`，逐条核对精确成员；与
/// REST upsert-by-source 端点同款手法）。取首见（探测序确定）。
async fn probe_by_source(lt: &Lingtai, source: &str) -> anyhow::Result<Option<Memory>> {
    for id in lt.store.memories_by_source(source).await? {
        if let Some(m) = lt.store.get_memory_quiet(&id).await?
            && m.sources.iter().any(|s| s == source)
        {
            return Ok(Some(m));
        }
    }
    Ok(None)
}

````

````rust
/// 画像件探测结果（[`probe_by_source`]）。
#[derive(Debug)]
enum Probe {
    /// 本库没有该键的行 → 新建。
    Absent,
    /// 本库只有已归档的行——人已处置，不更新、不复活。
    ArchivedOnly,
    /// 本库有未归档的行（首见）→ 幂等比对 / 版本链更新。
    Row(Box<Memory>),
}

/// 探测**本库**（`scope` 精确相等）sources 精确含 `source` 的画像件
/// （前缀取整行后逐条核对精确成员；别库的同键行不当锚，同库多行取首见
/// 的未归档行）。一次静默查询，不触 recency。
async fn probe_by_source(lt: &Lingtai, source: &str, scope: &str) -> anyhow::Result<Probe> {
    let mut archived_only = false;
    for m in lt.store.memories_by_source_prefix(source).await? {
        if m.scope != scope || !m.sources.iter().any(|s| s == source) {
            continue;
        }
        if m.status == MemoryStatus::Archived {
            archived_only = true;
            continue;
        }
        return Ok(Probe::Row(Box::new(m)));
    }
    Ok(if archived_only {
        Probe::ArchivedOnly
    } else {
        Probe::Absent
    })
}

````


第 8 处 —— 文件：`crates/lingtai-dream/src/profile.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
        "skipped_parse_fail": report.skipped_parse_fail,
````

````rust
        "skipped_parse_fail": report.skipped_parse_fail,
        "skipped_archived": report.skipped_archived,
````


第 9 处 —— 文件：`crates/lingtai-server/src/dream_sched.rs`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````rust
                                skipped_unchanged = rep.skipped_unchanged,
                                skipped_llm_error = rep.skipped_llm_error,
                                skipped_parse_fail = rep.skipped_parse_fail,
                                "dream profile pass done"
                            )
````

````rust
                                skipped_unchanged = rep.skipped_unchanged,
                                skipped_llm_error = rep.skipped_llm_error,
                                skipped_parse_fail = rep.skipped_parse_fail,
                                skipped_archived = rep.skipped_archived,
                                "dream profile pass done"
                            )
````


Run:

```bash
CARGO_TARGET_DIR=/private/tmp/lt-n7-target cargo test -p lingtai-dream --test profile &&
CARGO_TARGET_DIR=/private/tmp/lt-n7-target cargo test -p lingtai-dream --lib &&
CARGO_TARGET_DIR=/private/tmp/lt-n7-target cargo test -p lingtai-server --lib
```

Expected: `tests/profile.rs` 16 passed（既有 13 + 新 3）；dream lib 单测照旧全绿；server lib 单测照旧全绿（调度层只是多了一个日志字段）。

- [ ] **Step 4.3：格式与 lint**

Run:

```bash
cargo fmt --all &&
cargo clippy -p lingtai-dream -p lingtai-server --all-targets -- -D warnings
```

Expected: fmt 只动本任务新写的行；clippy 零告警。

- [ ] **Step 4.4：提交**

```bash
git -C <检出> add crates/lingtai-dream/src/profile.rs crates/lingtai-dream/tests/profile.rs crates/lingtai-server/src/dream_sched.rs
git -C <检出> commit -F /tmp/lt-n7-ctrl/msg-4.txt
rtk proxy git -C <检出> log --oneline -1 | cut -c1-80
rtk proxy git -C <检出> status --short
```

提交信息见附录 A 的第 4 条；提交后核对：分支是 `lt-consumer-scope-guard`、父提交是上一步的提交、status 干净。

### Task 5：架构文档两语：存续事实随代码滚动

**Files:**
- Modify: `docs/architecture.md`（升格幂等一句、画像产出一句、晋升一句、保留期豁免一句、已知边界一条改写、已知微差一条删除）
- Modify: `docs/architecture.zh-CN.md`（同上六处的中文对应）

**Interfaces:**
- Consumes:
  - 任务 1–4 落地后的行为（规格 §二 的设计 1–7）。
  - 既有文档约定：两语逐条对应、同一行内改写（每处都是单行 bullet）。
- Produces:
  - 文档：两语各六处与代码一致；「被引用豁免谓词两后端有微差」一条删除（已无差异）。

- [ ] **Step 5.1：落盘十二处替换（六处追加一句、两处已知边界整行改写、两处删除），逐处核对两语对应**

共 12 处：

第 1 处 —— 文件：`docs/architecture.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````markdown
- Idempotency: `lt:e:` pointers; the reconciliation scan recognizes only semantic type + the lt:e: prefix (`lt:profile:` stays out of the scan); `ug:` false-cluster memoization (no resubmission for 10 rounds while the member set is unchanged).
````

````markdown
- Idempotency: `lt:e:` pointers; the reconciliation scan recognizes only semantic type + the lt:e: prefix (`lt:profile:` stays out of the scan); `ug:` false-cluster memoization (no resubmission for 10 rounds while the member set is unchanged). The pointer is honoured only inside its own ledger: a carrying row in another scope neither archives the original (reconciliation requires the carrying row to have the target's scope) nor suppresses its upgrade (the eligibility dedup counts `lt:e:` references from the pointed memory's own scope only).
````


第 2 处 —— 文件：`docs/architecture.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````markdown
- Output: LLM summarization in Chinese → an **active user-type profile** upserted under the single key `lt:profile:<that ledger's user segment>` (auto-approved; no-op when content is unchanged; the same id's version chain is rollback-able — the update branch emits no approved event; one `dream.profile` event per owner). The upsert keeps the row's `pinned` (the whole-row overwrite writes the "keep" default): a pinned profile row's body still evolves with the profile round — pinning a profile row makes its full text resident, not frozen at one version (§3.6).
````

````markdown
- Output: LLM summarization in Chinese → an **active user-type profile** upserted under the single key `lt:profile:<that ledger's user segment>` (auto-approved; no-op when content is unchanged; the same id's version chain is rollback-able — the update branch emits no approved event; one `dream.profile` event per owner). The upsert keeps the row's `pinned` (the whole-row overwrite writes the "keep" default): a pinned profile row's body still evolves with the profile round — pinning a profile row makes its full text resident, not frozen at one version (§3.6). The single-key probe is bound to the owner's own ledger (a row carrying the key in another ledger is neither taken as the anchor nor updated), takes the first non-archived row (pending and conflict entries are still updated — a content change flips them back to active; their disposition is an open item), and runs before the induction call (the unchanged-content comparison uses the row as probed before the call); an archived profile entry is the user's call — left alone, counted as `skipped_archived` (event key of the same name), watermark advanced, no LLM call, and the round moves on to the next owner; an entry archived while the induction call is in flight still aborts that round once (the next round skips it as archived).
````


第 3 处 —— 文件：`docs/architecture.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````markdown
- ≥ `promote_confidence_floor=0.7` → a `project:<slug>` new entry **active** (verbatim copy, confidence 0.5, `memories.approved` + the on-write reconciliation hook); low confidence → **pending** into /review; !worth → a `pv:` memo.
````

````markdown
- ≥ `promote_confidence_floor=0.7` → a `project:<slug>` new entry **active** (verbatim copy, confidence 0.5, `memories.approved` + the on-write reconciliation hook); low confidence → **pending** into /review; !worth → a `pv:` memo. The already-promoted / already-generalized pointer guard counts pointer rows only in the target ledger (`project:<slug>`, or the mapped team for L2) — a pointer row in another ledger does not suppress, and a remapped team regains generalization.
````


第 4 处 —— 文件：`docs/architecture.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````markdown
- Two exemptions keep content: **referenced** (an active memory's `sources` names the row id inside an `lt:t:` pointer — non-active references do not exempt; both pointer generations match: an old row-id pointer by id, a second-generation content-addressed pointer through its session_id segment) and **not-yet-encoded** (row id beyond the owner's dream watermark `enc:o:<owner>`, or no watermark — never encoded).
````

````markdown
- Two exemptions keep content: **referenced** (an active memory's `sources` names the row id inside an `lt:t:` pointer — non-active references do not exempt; both pointer generations match: an old row-id pointer by id, a second-generation content-addressed pointer through its session_id segment) and **not-yet-encoded** (row id beyond the owner's dream watermark `enc:o:<owner>`, or no watermark — never encoded). The referenced match is element-level and exact on both backends (the element must start with `lt:t:`; a source without the prefix, an `LT:t:` case variant, an id split across two adjacent elements and `_` / `%` wildcard readings do not exempt).
````


第 5 处 —— 文件：`docs/architecture.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````markdown
- **stock `lt:` pointer rows are still trusted by prefix outside the proposal surface**: since 2026-12-19 the write faces reject every entry starting with `lt:` — the whole namespace, a bare prefix, an unknown family and a nested prefix included; save, `memory_add` in both forms and upsert-by-source, each at its client entry — while the domain choke point (`MemoryService::add` / `update`) keeps guarding the proposal families only, because the dream passes land the other families through it. A client can therefore no longer forge a row of the other families (`lt:t:`, `lt:e:`, `lt:promote:`, `lt:generalize:`, `lt:profile:` …); rows forged before that day stay in the ledger, and the dream / compliance consumers below still key on the prefix without looking at scope, so for those stock rows the effects stand. The upgrade pass's `reconcile_archived` archives the episodic original an `lt:e:` pointer names, in any scope; the carrying row must itself be active and semantic (a write that lands pending never qualifies — the realistic birth paths are upsert-by-source with `type=semantic`, or an auto-approved write), the original must be active and unpinned, and the pass only runs with both models configured and `upgrade_scan > 0`. The upgrade / promote / generalize dedup probes carry no scope and no status predicate — a pending forged row is enough to make the pass treat the pointed memory as already distilled or promoted. The profile pass's single-key probe takes the smallest-id row whose sources hold exactly `lt:profile:<user>` (the user segment may be `team:<name>`), whatever its scope or status, and updates it in place — so it takes effect only while the target has no profile entry yet, or when the forged row is the older one: the forged row becomes the target's profile entry, in the target's scope, carrying the model's inducted text (the forger's text survives only as the first version snapshot); ids are time-ordered, so a forged row created after the target's entry is never probed while that entry exists. If the probed row has been archived, the update is refused and the error aborts the whole profile round at that owner — later owners in the same round are skipped, the watermark is not written, and once the input has moved every round repeats it, one wasted induction call each. The transcript retention exemption honours such a pointer from any active row: on PostgreSQL an `lt:t:` source naming the transcript id or the session id; on SQLite the session-id form needs no `lt:` prefix at all. `source_view`'s read-back for the memory pointer families no longer touches the pointed row ahead of the read check (since 2026-12-19 the direct form reads back quietly and the tool layer judges each entry on its own `scope` first; the gateway form is covered by the REST single-row GET's change) — closed for stock rows too. Of these effects the `source_view` one is closed; the others stand for stock rows — a pointer forged before that day still archives or suppresses another user's row, turns a forged row into their profile entry or stalls their profile round, keeps their transcripts past retention. By item it needs the target's memory id, the user name, or the session id, and a write right on some scope (an id in another user's personal scope cannot be read through the API, so it has to come from a scope the forger can read, or from elsewhere). Pre-existing. Reserving the whole `lt:` family at the write faces landed on 2026-12-19 — a new forged row is no longer reachable, so only stock rows keep these effects; owner-scoped probes at the consumers above (the encode dedup precedent), the profile round's abort on a single `?`, and tightening SQLite's retention exemption to the `lt:t:` prefix are the next batch — not done here.
````

````markdown
- **stock `lt:` pointer rows outside the proposal surface: consumers bind pointers to the owner's ledger; two faces are left** (updated 2026-12-19, the consumer scope-binding batch): since 2026-12-19 the write faces reject every entry starting with `lt:` — the whole namespace, a bare prefix, an unknown family and a nested prefix included; save, `memory_add` in both forms and upsert-by-source, each at its client entry — while the domain choke point (`MemoryService::add` / `update`) keeps guarding the proposal families only, because the dream passes land the other families through it. A client can therefore no longer forge a row of the other families (`lt:t:`, `lt:e:`, `lt:promote:`, `lt:generalize:`, `lt:profile:` …); rows forged before that day stay in the ledger, and the dream / compliance consumers now bind each pointer to the carrying row's ledger, the way the encode dedup always has: the upgrade pass's `reconcile_archived` archives an `lt:e:` target only when the carrying row has the target's scope (a cross-scope pointer is skipped at debug level — stock rows recur every round); the upgrade eligibility dedup counts `lt:e:` references from the pointed memory's own scope only, so a pointer in another ledger no longer masks upgrade; the promote / generalize pointer guard counts pointer rows only in the target ledger (`project:<slug>`, or the mapped team), so a forged row in another ledger no longer suppresses promotion and a remapped team regains generalization; the profile pass probes its own ledger only (a row carrying the key in another ledger is neither taken as the anchor nor updated), takes the first non-archived row, and leaves an archived profile entry alone — `skipped_archived`, watermark advanced, no induction call, no abort at a single `?` — except the narrow window of an entry archived while the induction call is in flight, which still aborts that round once (see the profile pass above); the transcript retention "referenced" exemption is an element-level exact match on both backends (the element must start with `lt:t:` and name the transcript id or hold `:<session_id>:`), which closes SQLite's two live bypasses — a source without the `lt:t:` prefix, an `LT:t:` case variant — together with LIKE wildcard readings of `_` / `%`. `source_view`'s read-back for the memory pointer families no longer touches the pointed row ahead of the read check (since 2026-12-19 the direct form reads back quietly and the tool layer judges each entry on its own `scope` first; the gateway form is covered by the REST single-row GET's change). What still stands for stock rows: the retention exemption is not bound to the transcript's owner — an active row in any ledger whose `lt:t:` element names that transcript's id or holds its `:<session_id>:` segment keeps it past retention (reachable only through a stock forged row carrying the target's transcript id or session id); and the stock rows themselves are neither cleaned nor rejected — inspection and bulk disposition await the repository owner's ruling. Pre-existing.
````


第 6 处 —— 文件：`docs/architecture.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````markdown
  - the transcript-retention "referenced" exemption predicate differs slightly by backend — SQLite matches the whole `sources` TEXT column with LIKE (it can theoretically straddle two adjacent JSON elements, and a `_` inside a session_id widens one notch), PG matches element by element through `jsonb_array_elements_text`; the difference is intentional and conservative (a false match only keeps one more row).
````

文本为空——即删除锚点那一段。


第 7 处 —— 文件：`docs/architecture.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````markdown
- 幂等：`lt:e:` 指针；对账扫描只认 semantic 型 + lt:e: 前缀（`lt:profile:` 不入扫描）；`ug:` false 簇记忆化（成员集不变 10 轮不重送）。
````

````markdown
- 幂等：`lt:e:` 指针；对账扫描只认 semantic 型 + lt:e: 前缀（`lt:profile:` 不入扫描）；`ug:` false 簇记忆化（成员集不变 10 轮不重送）。指针只在同库内被认：承载行在别的 scope 时，既不归档原件（对账要求承载行与目标同 scope），也不压制原件的升格（参与资格判重只认原件所在 scope 的 `lt:e:` 引用）。
````


第 8 处 —— 文件：`docs/architecture.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````markdown
- 产出：LLM 中文归纳 → `lt:profile:<该库用户段>` 单键 upsert 的 **active user 型画像**（自动批准；内容不变 no-op；同 id 版本链可回滚——update 分支不落 approved 事件；逐 owner 一条 `dream.profile` 事件）。画像轮的 upsert 不冲掉置顶位——正文照常随画像轮演进，置顶一条画像行 = 画像全文常驻、不是冻结在某一版（§3.6）。
````

````markdown
- 产出：LLM 中文归纳 → `lt:profile:<该库用户段>` 单键 upsert 的 **active user 型画像**（自动批准；内容不变 no-op；同 id 版本链可回滚——update 分支不落 approved 事件；逐 owner 一条 `dream.profile` 事件）。画像轮的 upsert 不冲掉置顶位——正文照常随画像轮演进，置顶一条画像行 = 画像全文常驻、不是冻结在某一版（§3.6）。单键探测绑定 owner 自己的库（别的库里的同键行不当锚、不更新），同库多行取首见的未归档行（pending / conflict 行照旧被更新——内容变化时会翻回 active，处置口径记后续账），且在归纳调用之前探测（「内容未变」比对的是探测时刻取回的那一行）；画像件已归档是人的处置——不动，计 `skipped_archived`（事件同名键），水位照推进，不调 LLM，本轮接着处理下一位 owner；归纳调用进行期间才被归档的行仍会让本轮报错一次（下一轮按已归档跳过）。
````


第 9 处 —— 文件：`docs/architecture.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````markdown
- ≥ `promote_confidence_floor=0.7` → `project:<slug>` 新条 **active**（逐字复制、confidence 0.5、`memories.approved` + on-write 对账钩子）；低置信 → **pending** 进 /review；!worth → `pv:` memo。
````

````markdown
- ≥ `promote_confidence_floor=0.7` → `project:<slug>` 新条 **active**（逐字复制、confidence 0.5、`memories.approved` + on-write 对账钩子）；低置信 → **pending** 进 /review；!worth → `pv:` memo。已晋升 / 已泛化的指针防重只认目标库（`project:<slug>`；L2 是映射到的 team）里的指针行——别库的指针行不压制，映射改过的 team 重新获得泛化。
````


第 10 处 —— 文件：`docs/architecture.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````markdown
- 两档豁免保内容：**被引用**（active 记忆 `sources` 的 `lt:t:` 指针含行 id——非 active 引用不豁免；两代指针都匹配：旧行 id 指针按 id、新代内容寻址指针按 session_id 段）与 **未提炼**（行 id 超 owner dream 水位 `enc:o:<owner>`，或无水位——从未提炼）。
````

````markdown
- 两档豁免保内容：**被引用**（active 记忆 `sources` 的 `lt:t:` 指针含行 id——非 active 引用不豁免；两代指针都匹配：旧行 id 指针按 id、新代内容寻址指针按 session_id 段）与 **未提炼**（行 id 超 owner dream 水位 `enc:o:<owner>`，或无水位——从未提炼）。被引用的匹配两后端都是元素级精确匹配（元素须以 `lt:t:` 打头；无前缀的 source、`LT:t:` 大小写变体、行 id 跨相邻两个元素切断、`_` / `%` 通配读法都不豁免）。
````


第 11 处 —— 文件：`docs/architecture.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````markdown
- **提案面之外，存量的 `lt:` 指针行仍被按前缀信任**：2026-12-19 起写面拒一切以 `lt:` 打头的条目——整个命名空间，含裸前缀、未知族与嵌套前缀；save、两形态的 `memory_add` 与 upsert-by-source 各在客户端入口判，领域咽口（`MemoryService::add` / `update`）仍只守提案两族——dream 各 pass 经它落其余族。所以客户端再也造不出其余族（`lt:t:`、`lt:e:`、`lt:promote:`、`lt:generalize:`、`lt:profile:` 等）的伪造行；那天之前造的留在底账里，下面这些 dream / 合规面的消费位仍按前缀判定、不看 scope，对这些存量行效应仍在。升格轮的 `reconcile_archived` 归档 `lt:e:` 指针指向的 episodic 原件——任意 scope；承载行自身须是 active 且 semantic（落 pending 的写入够不着——现实的出生路径是 upsert-by-source 送 `type=semantic`，或被自动审的写入），原件须 active 且未置顶，且这一轮只在配了主模型与小模型、`upgrade_scan > 0` 时才跑。升格 / 晋升 / 泛化的判重探测没有 scope 谓词也没有 status 谓词——pending 的伪造行就足以让这一轮把被指向的记忆当作「已蒸馏 / 已晋升」。画像轮的单键探测取 sources 恰含 `lt:profile:<用户>` 的 id 最小的行（用户段可以是 `team:<name>`），不看 scope 也不看状态，并就地更新——所以只在目标尚无画像件、或伪造行比目标的画像件更早时才生效：伪造行变成目标的画像件，落点迁到目标的 scope，正文是模型给目标归纳的（伪造者的正文只留作版本链第一版的快照）；id 按时间有序，目标已有画像件之后才造的伪造行探不到。承载行已被归档时更新被拒，错误在该 owner 处中止整轮画像——同轮里排在后面的 owner 一并不处理，水位不写，输入水位一旦前移此后每轮都重演，每轮白花一次归纳调用。转录保留期豁免认任意 active 行上的这类指针：PG 要求 `lt:t:` 打头的 source 里含转录 id 或 session id；SQLite 的 session 形态连 `lt:t:` 前缀都不要求。`source_view` 对记忆指针族的回表不再先于读权门触被指向的行（2026-12-19 起直连形态回表走静默读，工具层先按条目自带的 `scope` 逐条判；网关形态由 REST 单条 GET 的改动覆盖）——对存量行也已收。这些效应里 `source_view` 这一项已收，其余几项对存量行仍在——那天之前伪造的指针仍能归档或压制他人的行、把伪造行变成他人的画像件或卡住他人的画像轮、让他人的转录超期保留。按条目看，前提是目标的记忆 id、用户名或 session id，加上在某个 scope 上有写权（他人个人库里的 id 经 API 读不到，只能来自伪造者读得到的 scope 或别的途径）。基线既有。写面整族保留 `lt:` 已于 2026-12-19 落地——新造的伪造行已不可达，只剩存量行带着这些效应；上面这些消费位加属主过滤（encode 判重的先例）、画像轮的单 `?` 中止、SQLite 保留期豁免收紧到 `lt:t:` 前缀是下一批——本批没有做。
````

````markdown
- **提案面之外的存量 `lt:` 指针行：消费位已绑定属主，残留两面**（2026-12-19 消费位绑定批更新）：2026-12-19 起写面拒一切以 `lt:` 打头的条目——整个命名空间，含裸前缀、未知族与嵌套前缀；save、两形态的 `memory_add` 与 upsert-by-source 各在客户端入口判，领域咽口（`MemoryService::add` / `update`）仍只守提案两族——dream 各 pass 经它落其余族。所以客户端再也造不出其余族（`lt:t:`、`lt:e:`、`lt:promote:`、`lt:generalize:`、`lt:profile:` 等）的伪造行；那天之前造的留在底账里，dream / 合规面的消费位现在按 encode 判重的既有先例把每条指针绑定到承载行所在的库：升格轮的 `reconcile_archived` 只在承载行与目标同 scope 时归档 `lt:e:` 指向的原件（跨库指针 debug 级跳过——存量行每轮都会撞到）；参与资格判重只认原件所在 scope 的 `lt:e:` 引用，别库的指针不再压制升格；晋升 / 泛化的指针防重只认目标库（`project:<slug>`，或映射到的 team）里的指针行，别库的伪造行不再压制晋升，映射改过的 team 重新获得泛化；画像轮只探测自己的库（别的库里的同键行不当锚、不更新），同库多行取首见的未归档行，画像件已归档则不动——计 `skipped_archived`、水位照推进、不调归纳、不再在单 `?` 处中止整轮（归纳调用进行期间才被归档的窄窗除外——仍会中止本轮一次，见上文画像轮一条）；转录保留期的「被引用」豁免两后端都是元素级精确匹配（元素须以 `lt:t:` 打头，且含转录 id 或 `:<session_id>:`），SQLite 的两条现存绕过——无 `lt:t:` 前缀的 source、`LT:t:` 大小写变体——与 LIKE 对 `_` / `%` 的通配读法一并收掉。`source_view` 对记忆指针族的回表不再先于读权门触被指向的行（2026-12-19 起直连形态回表走静默读，工具层先按条目自带的 `scope` 逐条判；网关形态由 REST 单条 GET 的改动覆盖）。对存量行仍在的：保留期豁免没有绑定转录的 owner——任何库里的 active 行，只要它的 `lt:t:` 元素含那条转录的 id 或 `:<session_id>:` 段，那条转录就超期保留（够得着的只有带目标转录 id 或 session id 的存量伪造行）；存量行本身既不清理也不驳回——巡检与批量处置等仓库主人的裁定。基线既有。
````


第 12 处 —— 文件：`docs/architecture.zh-CN.md`——找到下面这段锚点（须恰出现一次），把它**替换**为下面的文本：

````markdown
  - transcript 保留的「被引用」豁免谓词两后端有微差——SQLite 对整列 `sources` TEXT 做 LIKE 匹配（理论上可跨相邻两个 JSON 元素误配，session_id 含 `_` 时再宽一档），PG 经 `jsonb_array_elements_text` 逐元素匹配；该差异是有意为之且偏保守（误配的后果只是多留一行）。
````

文本为空——即删除锚点那一段。


Run:

```bash
rtk proxy git -C <检出> diff --stat
```

Expected: 两个文件各改 6 行（改写 5 行 + 删除 1 行）；`git diff` 里没有本任务以外的改动。

- [ ] **Step 5.2：提交**

```bash
git -C <检出> add docs/architecture.md docs/architecture.zh-CN.md
git -C <检出> commit -F /tmp/lt-n7-ctrl/msg-5.txt
rtk proxy git -C <检出> log --oneline -1 | cut -c1-80
rtk proxy git -C <检出> status --short
```

提交信息见附录 A 的第 5 条；提交后核对：分支是 `lt-consumer-scope-guard`、父提交是上一步的提交、status 干净。

## 附录 A：提交信息

````
msg-1.txt
fix(store): 保留期「被引用豁免」两后端统一成元素级精确匹配

SQLite 侧此前对整列 sources 做 LIKE：第二析取式不要求 `lt:t:` 前缀，且 SQLite 的 LIKE 对 ASCII 大小写不敏感——客户端写一条 `x:<session>:y`（不以 `lt:` 打头，写面不拦）或 `LT:t:<machine>:<session>:<hash>`（写面判定区分大小写，不拦），持有者引用的那条转录就免于清理；两条都是现存的保留期绕过。改成 json_each 元素级匹配：元素须以 `lt:t:` 打头，再用 instr 精确找行 id 或 `:<session_id>:`。PG 侧原本已是元素级、前缀已锚定，但把 t.id / t.session_id 直接拼进 LIKE 模式——session id 里的 `_` / `%` 是通配；换成 starts_with + strpos。两后端从此逐断言等价；合法两形态（旧行 id 指针、内容寻址指针）、「同 session 多段共享豁免」与「非 active 引用不豁免」不变，存储契约签名不动。

测试（dual_tests/compliance.rs，+1）：retention_exemption_requires_exact_lt_t_pointer_equivalent_across_backends——合法两形态照旧豁免；无 `lt:t:` 前缀、`LT:t:` 大小写变体、行 id 跨相邻元素切断、session id 下划线当通配四种形态不再豁免，两后端同断言。
````

````
msg-2.txt
fix(dream): 升格轮的批准对账与参与资格判重只认同库指针

批准对账 `reconcile_archived` 此前对每个 active semantic 行的 `lt:e:<id>` 按 id 归档目标，不看 scope——批 N 六级之前经写面造出的存量伪造行、以及聚类门之前产出又经人工批准的跨库提议，都能让别的库里的原件被归档。现在视图带上 scope，目标 scope 与承载行不等即跳过（debug 级：存量行稳态下每轮都会撞到，不进告警面）；同库的其余判定（active、episodic、未置顶）与次序不变。
参与资格判重此前 `memories_by_source("lt:e:<id>")` 非空即算重复——任意 scope、任意状态的引用都算。换成 `referenced_in_own_scope`：前缀命中的整行一次取回，承载行与原件同 scope 才算。encode 的判重早已按属主过滤（「判重范围裁定」），本批把同一口径推到升格轮。
行为变化（须记档）：`legacy_pending_cross_scope_proposal_is_not_cleaned` 的 `skipped_dup` 从 2 变 1——bob 侧原件不再被 alice 库的提议压制，重新获得升格资格（单候选不成簇，该用例本轮仍不产提议）；用例加延伸段：人工批准这枚存量跨库提议之后，alice 侧原件照旧被对账归档，bob 侧原件不动。
存量行不动：跨库的指针行不删、不改状态、不落版本。

测试（tests/upgrade.rs，18 → 20）：reconciliation_ignores_cross_scope_pointer_rows、cross_scope_reference_does_not_mask_upgrade_eligibility。夹具里的存量指针行直接经存储层落库。
````

````
msg-3.txt
fix(dream): 晋升 / 泛化的指针防重①只认目标库的指针行

L1 的 `lt:promote:<id>` 与 L2 的 `lt:generalize:<id>` 防重此前「任一命中」即算已晋升 / 已泛化——任意 scope、任意状态。这个口返回的本就是完整行，现在加一句 scope 等于目标库：L1 比 `project:<project>`，L2 比映射到的 team。存量伪造行（别库里的同键行）不再压制晋升；映射改过的 team 也不再被旧 team 库里的产物压住，重新获得泛化。状态口径与签名不变。

测试（tests/promote.rs，16 → 18）：l1_pointer_row_in_other_scope_does_not_mask_promotion、l2_pointer_rows_in_old_team_scope_do_not_mask_generalization_after_remap。夹具里的存量指针行直接经存储层落库。
````

````
msg-4.txt
fix(dream,server): 画像件探测绑定本人库；归档的画像件转计数，不再中止整轮

画像轮的单键探测此前 `memories_by_source` 前缀命中后取首见，任意 scope、任意状态。两个后果：① 批 N 六级之前经写面造出的存量伪造行（别库里的 `lt:profile:<用户>` 行）被当作既有画像件原地更新——目标的画像正文被写进伪造者的行；② 首见行已归档时 `lt.update` 撞存储层的归档守卫报 `IllegalTransition`，`profile_pass` 的单 `?` 在这一位 owner 处中止整轮——同轮里排在后面的 owner 一并不处理，水位不写，输入一旦前移此后每轮重演，每轮先白花一次归纳调用。②不需要伪造就能触发：owner 归档自己的画像行即可。
现在探测只认 scope 等于归纳库、且精确含键的行，同库多行取首见的未归档行（`Probe::{Absent, ArchivedOnly, Row}`）；探测提前到 LLM 调用之前，本库只有归档行时不调 LLM、不更新、不复活——计 `skipped_archived`，水位照推进（下一轮安静，直到输入再变），事件照落。`ProfileReport` 加字段 `skipped_archived`，`dream.profile` payload 加同名 additive 键，调度层日志加同名字段。已知的逐 owner 失败类只有归档一种，转成计数后模块文档的契约「`Err` 仅当整轮不可达或底账读写失败」成立；不加循环层兜底（没有可测的注入口）。

测试（tests/profile.rs，13 → 16）：profile_probe_binds_to_own_library_and_ignores_forged_row_in_other_scope、profile_archived_row_skips_without_llm_and_does_not_starve_later_owners、profile_update_targets_non_archived_row_and_leaves_archived_row_alone。
````

````
msg-5.txt
docs: 架构两语——指针消费位绑定属主、画像轮归档行容错、保留期豁免收紧

升格幂等、画像产出、晋升、保留期豁免四处各补一句与代码一致的事实；已知边界里「提案面之外的存量 `lt:` 指针行」一条改写成收口后的残留面（保留期豁免未绑定转录的 owner、存量行未巡检处置）；「被引用豁免谓词两后端有微差」一条删除——两后端已是元素级精确匹配、逐断言等价。
````
