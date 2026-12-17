# 批 N（WebUI 置顶开关 + 审核面置顶标记）Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** WebUI 三个页面补齐置顶操作与可见性：列表页行内开关 + 只看置顶筛选、详情页开关与头 tag、审核页「置顶行 / 目标已置顶」标记；服务端仅一个 additive DTO 字段。

**Architecture:** 服务端在 REST 列表面给提案行回填 `proposal_target_pinned`（目标行一次批取），前端三文件消费既有 `pinned` 键与 `PATCH {pinned}`；ui-verify 断言锁行为。

**Tech Stack:** axum/serde（Rust，无新依赖）、vanilla JS（static/）、Playwright（ui-verify）。

**Spec:** `docs/archive/specs/2026-12-17-webui-pinned-toggle.md`（本分支首笔提交；冲突以规格为准）

## Global Constraints

- 零 schema / 零新路由 / 零新依赖；普通行与 MCP 面 wire 零漂移（新字段 `skip_serializing_if = "Option::is_none"` + `default`，MCP 两形态恒 `None`）。
- rustdoc 注释 ≤3 行（是什么 + 非显然为什么）；禁止里程碑编号考古注释。
- i18n 键每行一个、zh/en 同键集（守卫 `tests/static_ui.rs` `i18n_dict_keys`）；📌 emoji 只进 JS 模板，不进 i18n 值。
- 表格行有点击跳转（`tr.rowlink` / `td.rowlink`）——新按钮一律 `ev.stopPropagation()`。
- 所有 cargo 在工作树 `/private/tmp/lt-webui-pin-wt` 里跑，且每个 Bash 调用显式带前缀 `CARGO_TARGET_DIR=/private/tmp/lt-webui-pin-target`（环境变量不跨调用持久）。
- 提交信息中文；每个任务以「实现 + 自测 + commit + 报告」收束；报告写 `.superpowers/sdd/2026-12-17-webui-pinned-toggle/task-N-report.md`（状态 / 提交号 / 测试一行摘要 / 疑虑）。
- 本批不碰 CLI、store 契约、MCP 工具 schema 语义面；`lingtai-cli` 测试口径的坑（`--bin lingtai`）与本批无关，勿顺手改。

---

### Task 1: 服务端 `proposal_target_pinned` 字段 + REST 列表回填 + docs

**Files:**
- Modify: `crates/lingtai-mcp/src/lib.rs`（MemoryDto 字段，插在 `proposal_target` 之后）
- Modify: `crates/lingtai-mcp/src/direct.rs`（`to_dto` 设 `None`）
- Modify: `crates/lingtai-mcp/src/lib_tests.rs`（3 处 `MemoryDto {` 字面量补 `None`）
- Modify: `crates/lingtai-server/src/api/mod.rs`（`to_dto` 设 `None`）
- Modify: `crates/lingtai-server/src/api/memories.rs`（列表处理器回填）
- Modify: `docs/api.md` 与 `docs/api.zh-CN.md`（§1.1 提案 bullet 各补一句）
- Test: `crates/lingtai-server/tests/proposals.rs`（新测试，追加文件末尾）

**Interfaces:**
- Consumes: store 批取 `lt.store.memories_by_ids(&[String]) -> Vec<Memory>`（与 `count_memories_ranged` 同一转发面，`views.rs:284`）；sources 派生 `lingtai_types::model::proposal_kind_of(&m.sources) -> Option<(ProposalKind, String)>`。
- Produces: `MemoryDto.proposal_target_pinned: Option<bool>`（REST 列表面提案行恒 Some(bool)；其余一切面 None = wire 缺键）。后续任务（review.js）按「缺键=非提案行 / true / false」三态消费。

- [ ] **Step 1: MemoryDto 加字段**（`crates/lingtai-mcp/src/lib.rs`，锚点 = 既有 `proposal_target` 字段）

```rust
    /// 提案目标记忆 id（与 `proposal_kind` 成对呈现——review 面渲染
    /// "批准将改写目标 #<id>"）。
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub proposal_target: Option<String>,
    /// 提案目标行的置顶位（**仅 REST 列表面在提案行上携带**，其余面恒
    /// 缺席）：目标行 `pinned` 的快照，目标已删按 `false`。review 面据此
    /// 渲染「目标已置顶」（置顶行上的提案不自动应用、恒留人审）。
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub proposal_target_pinned: Option<bool>,
```

- [ ] **Step 2: 四个构造位补 `proposal_target_pinned: None,`**（编译逼出，缺一处编不过）

位置（grep `MemoryDto {` 共 5 处命中 = 3 处字面量 + 2 处 `-> MemoryDto {` fn 签名——**只改字面量**）：`crates/lingtai-mcp/src/direct.rs` 的 `to_dto`、`crates/lingtai-server/src/api/mod.rs` 的 `to_dto`（插在 `proposal_target: ...map(|(_, t)| t),` 行后）、`crates/lingtai-mcp/src/lib_tests.rs` 三处字面量（约 :168 / :1151 / :1203）。

- [ ] **Step 3: REST 列表回填**（`crates/lingtai-server/src/api/memories.rs`；`MemoryDto` 已在 :8 import）

替换（恰一处——列表 fn 主路径/窄路径汇合点）：

```rust
        Ok((mems.iter().map(to_dto).collect(), total))
```

为：

```rust
        // 提案行的目标置顶标注：REST 审核面渲染「目标已置顶」的依据——
        // 目标行一次批取（无提案行零额外查询）；目标已删按 false；
        // 普通行不带键（skip None → wire 零漂移）。
        let mut dtos: Vec<MemoryDto> = mems.iter().map(to_dto).collect();
        let target_ids: Vec<String> = mems
            .iter()
            .filter_map(|m| lingtai_types::model::proposal_kind_of(&m.sources).map(|(_, t)| t))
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
        Ok((dtos, total))
```

- [ ] **Step 4: 写失败先行的验证测试**（追加到 `crates/lingtai-server/tests/proposals.rs` 末尾；复用文件内既有 `make_target` / `propose_edit` / `bearer` / `json_body` 助手与 `BOOTSTRAP` 常量）

```rust
/// 批 N：REST 列表面在提案行上标注目标置顶位（审核面「目标已置顶」
/// 的依据）——置顶目标 true、非置顶目标 false（提案行上 bool 恒在）、
/// 普通行不带键（skip None → wire 零漂移）。
#[tokio::test]
async fn list_annotates_proposal_target_pinned() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);

    let t = make_target(&app, "置顶提案目标标注验证的原始正文内容").await;

    // 前提：无提案行时，列表任意行都不带该键
    let rows =
        json_body(bearer(&app, BOOTSTRAP, "GET", "/api/memories?status=active", "").await).await;
    let arr = rows.as_array().unwrap();
    assert!(!arr.is_empty(), "active 列表非空（make_target 已落行）");
    assert!(
        arr.iter()
            .all(|m| m.get("proposal_target_pinned").is_none()),
        "普通行不带 proposal_target_pinned 键"
    );

    // 目标置顶 + 提案落库 → 提案行 proposal_target_pinned = true
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PATCH",
        &format!("/api/memories/{t}"),
        r#"{"pinned":true}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "置顶 PATCH → 200");
    let resp = propose_edit(&app, &t, "提案修改后的全新内容，长度足够通过校验").await;
    assert_eq!(resp.status(), StatusCode::OK, "提案落库 → 200");
    let rows =
        json_body(bearer(&app, BOOTSTRAP, "GET", "/api/memories?status=pending", "").await).await;
    let prop = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["proposal_target"] == t.as_str())
        .expect("提案行在 pending 列表");
    assert_eq!(prop["proposal_kind"], "edit");
    assert_eq!(prop["proposal_target_pinned"], true, "置顶目标 → true");

    // 目标取消置顶 → false（提案行上 bool 恒在）
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PATCH",
        &format!("/api/memories/{t}"),
        r#"{"pinned":false}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "取消置顶 PATCH → 200");
    let rows =
        json_body(bearer(&app, BOOTSTRAP, "GET", "/api/memories?status=pending", "").await).await;
    let prop = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["proposal_target"] == t.as_str())
        .expect("提案行在 pending 列表");
    assert_eq!(prop["proposal_target_pinned"], false, "非置顶目标 → false");
}
```

注意：若 `make_target` 的实现与断言前提冲突（例如它自带 scope 导致列表可见性问题），按文件内既有用法微调测试前提，不改 `make_target` 本体——改动须在报告里说明。

- [ ] **Step 5: 跑测试与门**

```bash
cd /private/tmp/lt-webui-pin-wt
CARGO_TARGET_DIR=/private/tmp/lt-webui-pin-target cargo test -p lingtai-server --test proposals
CARGO_TARGET_DIR=/private/tmp/lt-webui-pin-target cargo test -p lingtai-mcp --lib
CARGO_TARGET_DIR=/private/tmp/lt-webui-pin-target cargo test -p lingtai-server --test static_ui
CARGO_TARGET_DIR=/private/tmp/lt-webui-pin-target cargo fmt -p lingtai-mcp -p lingtai-server -- --check
```

预期：proposals 全绿（新测试在 Step 2/3 未完成前会编译失败——先写测试跑一次红再实现也可）；mcp --lib 全绿（字面量补齐后）；static_ui 全绿（未动前端，冒烟）；fmt 干净。

- [ ] **Step 6: docs 两语**——`docs/api.md` §1.1「Gated proposals」的 DTO 标注 bullet（约 :116，锚点 `derived from the sources pointer`）末尾追加一句：

```
 The list face additionally annotates proposal rows with `proposal_target_pinned` (bool — a snapshot of the target row's `pinned`, `false` when the target row is gone; the key is absent on non-proposal rows), which the review face renders as the "target pinned" marker.
```

`docs/api.zh-CN.md` 同位 bullet（约 :116，锚点 `自 sources 指针派生`）末尾追加：

```
 列表面在提案行上额外标注 `proposal_target_pinned`（布尔——目标行 `pinned` 的快照，目标已删按 `false`；普通行不带该键），审核面据此渲染「目标已置顶」标记。
```

- [ ] **Step 7: Commit**

```bash
cd /private/tmp/lt-webui-pin-wt && git add -A && git commit -m "feat(api): 提案行标注目标置顶位 proposal_target_pinned——REST 列表面提案行恒带（skip None 普通行零漂移）、目标行一次批取 memories_by_ids、MCP 两形态恒 None wire 零漂移；api.md 两语提案 bullet 随动"
```

---

### Task 2: 记忆列表页置顶开关 + 只看置顶筛选（memories.js + i18n）

**Files:**
- Modify: `crates/lingtai-server/static/js/memories.js`
- Modify: `crates/lingtai-server/static/js/i18n.js`（mem.* 与 common.* 新键 9 对）

**Interfaces:**
- Consumes: Task 1 无依赖（列表行 DTO 的 `pinned` 键批 L 已恒在）；`PATCH /api/memories/{id}` body `{pinned: bool}`；`api()` / `guard` / `message`（common.js 既有）。
- Produces: 行内 `button[data-pin="<id>"]`（pinned 行带 `primary` 类）与筛选控件 `select[name="pinned"]`（`""`=全部 / `"1"`=已置顶）；Task 4 的断言按这两个选择器取。

- [ ] **Step 1: filters 状态与 URL-as-state**（三处各一行 + 一处改一行）

- `const filters = { scope: "", type: "", status: "", include_expired: false, order: "" };` → 加 `, pinned: false`。
- `loadUrl()` 内 `filters.include_expired = p.get("include_expired") === "1";` 之后加 `filters.pinned = p.get("pinned") === "1";`
- `syncUrl()` 内 `if (filters.include_expired) qs.set("include_expired", "1");` 之后加 `if (filters.pinned) qs.set("pinned", "1");`
- `reload()` 内 `if (filters.include_expired) qs.set("include_expired", "true");` 之后加 `if (filters.pinned) qs.set("pinned", "true");`（URL 存 `1`、请求发 `true`——与 include_expired 同款双形态，axum serde bool 只认 true/false）。

- [ ] **Step 2: 筛选栏加字段**（render() 的 filterBar，插在 include_expired 的 `.lt-field` 块之后）

```html
      <div class="lt-field"><label>${t("mem.f.pinned")}</label>
        <select class="lt-select" name="pinned">
          <option value="">${t("mem.opt.all")}</option>
          <option value="1"${filters.pinned ? " selected" : ""}>${t("mem.opt.pinned")}</option>
        </select></div>
```

`form.onsubmit` 的 `filters.include_expired = Boolean(f.get("include_expired"));` 之后加 `filters.pinned = Boolean(f.get("pinned"));`；`btn-reset` 处理器的 `filters.include_expired = false;` 之后加 `filters.pinned = false;`。

- [ ] **Step 3: 表格加置顶开关列**

- 表头（`<thead><tr>` 内，`<th>${t("mem.h.title")}</th>` 之前）加：`<th style="width:36px"></th>`
- 行（`state.rows.map` 里，`<tr class="rowlink" ...>` 的第一个 `<td>` 之前）加：

```html
          <td style="white-space:nowrap"><button class="lt-btn sm${m.pinned ? " primary" : ""}" data-pin="${esc(m.id)}" title="${m.pinned ? t("mem.pin.tip.on") : t("mem.pin.tip.off")}">📌</button></td>
```

- [ ] **Step 4: 开关接线**（render() 末尾、行点击绑定之后加）

```js
  for (const b of document.querySelectorAll("button[data-pin]")) {
    b.onclick = async (ev) => {
      ev.stopPropagation(); // 行点击进详情——按钮先吃掉事件
      const id = b.dataset.pin;
      const on = b.classList.contains("primary");
      await guard(async () => {
        await api(`/api/memories/${encodeURIComponent(id)}`, {
          method: "PATCH",
          body: JSON.stringify({ pinned: !on }),
        });
        message(on ? t("mem.pin.done.off") : t("mem.pin.done.on"));
        reload();
      });
    };
  }
```

- [ ] **Step 5: i18n 新键 9 对**（键每行一个；zh 表：`"mem.f.expired"` 行后插 2 键、`"mem.btn.edit"` 行前插 6 键、`"common.area.default"` 同组内插 1 键；en 表同位同序）

zh：

```
    "mem.f.pinned": "置顶",
    "mem.opt.pinned": "已置顶",
    "mem.btn.pin": "置顶",
    "mem.btn.unpin": "取消置顶",
    "mem.pin.done.on": "已置顶",
    "mem.pin.done.off": "已取消置顶",
    "mem.pin.tip.on": "点击取消置顶",
    "mem.pin.tip.off": "点击置顶",
    "common.pinned.tag": "置顶",
```

en：

```
    "mem.f.pinned": "Pinned",
    "mem.opt.pinned": "Pinned only",
    "mem.btn.pin": "Pin",
    "mem.btn.unpin": "Unpin",
    "mem.pin.done.on": "Pinned",
    "mem.pin.done.off": "Unpinned",
    "mem.pin.tip.on": "Click to unpin",
    "mem.pin.tip.off": "Click to pin",
    "common.pinned.tag": "Pinned",
```

（zh 值全是纯中文 + 无占位符——不动 `ZH_LATIN_EXEMPT`。）

- [ ] **Step 6: 门**

```bash
cd /private/tmp/lt-webui-pin-wt
CARGO_TARGET_DIR=/private/tmp/lt-webui-pin-target cargo test -p lingtai-server --test static_ui
```

预期：i18n_dict_keys 全绿（zh/en 键集一致、无重复）。JS 语法由 Task 4 的 ui-verify 与本批门禁兜底（`node --check` 对带 import 的文件恒 0，不作依据）。

- [ ] **Step 7: Commit**

```bash
cd /private/tmp/lt-webui-pin-wt && git add -A && git commit -m "feat(web): 记忆列表页置顶开关与只看置顶筛选——行首 data-pin 按钮两态（primary=置顶）、筛选栏 pinned 三值（缺省全部）、URL-as-state pinned=1；i18n 九键双语"
```

---

### Task 3: 详情页开关 + 审核面置顶标记（memory-detail.js / review.js + i18n）

**Files:**
- Modify: `crates/lingtai-server/static/js/memory-detail.js`
- Modify: `crates/lingtai-server/static/js/review.js`
- Modify: `crates/lingtai-server/static/js/i18n.js`（rev.* 新键 4 对；复用 Task 2 的 mem.* / common.* 键）

**Interfaces:**
- Consumes: 详情页 `state.m`（reload() 后含 `pinned`）；review 行 DTO `pinned`（恒在）与 Task 1 的 `proposal_target_pinned`（提案行 Some / 其余缺键）；`t()` 的 `{id}` 插值（`rev.proposal.tip` 同款先例）。
- Produces: 审核面两 tag 的文本「置顶行」「目标已置顶」（Task 4 断言按这两个串取）。

- [ ] **Step 1: 详情页动作区**（`.actions-row` 内，`btn-edit` 按钮行之后加一行）

```html
        <button class="lt-btn sm" id="btn-pin">📌 ${m.pinned ? t("mem.btn.unpin") : t("mem.btn.pin")}</button>
```

头部 tags 区——精确锚点 `memory-detail.js:175`：

```html
    <span class="extra">${TYPE_TAG[m.type] ?? esc(m.type)} ${STATUS_TAG[m.status] ?? esc(m.status)}
```

在该 `${STATUS_TAG[...]}` 之后（同一 span 内）追加：

```html
${m.pinned ? ` <span class="lt-tag gold">📌 ${t("common.pinned.tag")}</span>` : ""}
```

（追加后整行过不了人眼审查时以「语义等价 + fmt 无关」为准——JS 无格式化门。）

- [ ] **Step 2: 详情页开关接线**（`$("btn-edit").onclick = openEdit;` 之后加）

```js
  const bp = $("btn-pin");
  if (bp) bp.onclick = async () => {
    const on = state.m.pinned;
    await guard(async () => {
      await api(`/api/memories/${encodeURIComponent(id)}`, {
        method: "PATCH",
        body: JSON.stringify({ pinned: !on }),
      });
      message(on ? t("mem.pin.done.off") : t("mem.pin.done.on"));
      await reload();
    });
  };
```

- [ ] **Step 3: 审核面两 tag**（`review.js`——`proposalTag` 定义之后加两个同款助手）

```js
// 置顶标注（批 N）：行自身置顶 →「置顶行」tag；提案行且目标置顶 →
// 「目标已置顶」tag（置顶行上的提案不自动应用、恒留人审）。
const pinnedTag = (m) => m.pinned
  ? `<span class="lt-tag gold" title="${esc(t("rev.pinned.tip"))}">📌 ${t("rev.pinned.tag")}</span> `
  : "";
const targetPinnedTag = (m) => m.proposal_kind && m.proposal_target_pinned === true
  ? `<span class="lt-tag gold" title="${esc(t("rev.pinned.target.tip", { id: m.proposal_target?.slice(0, 8) ?? "?" }))}">📌 ${t("rev.pinned.target.tag")}</span> `
  : "";
```

标题格（`memCard` 行模板里 `proposalTag(m)` 处）改为：

```js
${proposalTag(m)}${pinnedTag(m)}${targetPinnedTag(m)}${esc(head)}
```

- [ ] **Step 4: i18n 新键 4 对**（zh 表 `"rev.proposal.tip"` 行后插、en 表同位）

zh：

```
    "rev.pinned.tip": "人工置顶的常驻行",
    "rev.pinned.tag": "置顶行",
    "rev.pinned.target.tag": "目标已置顶",
    "rev.pinned.target.tip": "目标行 #{id} 已置顶——置顶行上的提案不自动应用，须人工裁决",
```

en：

```
    "rev.pinned.tip": "Manually pinned row",
    "rev.pinned.tag": "Pinned row",
    "rev.pinned.target.tag": "Target pinned",
    "rev.pinned.target.tip": "Target #{id} is pinned — proposals on pinned rows never auto-apply; decide manually",
```

- [ ] **Step 5: 门**

```bash
cd /private/tmp/lt-webui-pin-wt
CARGO_TARGET_DIR=/private/tmp/lt-webui-pin-target cargo test -p lingtai-server --test static_ui
```

- [ ] **Step 6: Commit**

```bash
cd /private/tmp/lt-webui-pin-wt && git add -A && git commit -m "feat(web): 详情页置顶开关（actions-row + 头部置顶 tag）、审核面「置顶行 / 目标已置顶」两 tag（proposal_target_pinned 三态消费）；i18n 四键双语"
```

---

### Task 4: ui-verify 置顶面断言段（suite-pages.cjs）

**Files:**
- Modify: `scripts/ui-verify/suite-pages.cjs`（新段「C2. 置顶面」：种子 + 六断言）

**Interfaces:**
- Consumes: 文件内既有顶层 `mk` / `api` / `newPage` / `check` / `rootTok`；Task 2 的 `button[data-pin]` / `select[name="pinned"]`；Task 3 的 tag 文本「置顶行」「目标已置顶」；`POST /api/memories/{id}/edit-proposal`（body 至少一项内容字段，提案行正文 ≥10 字符）。
- Produces: pages 套件 +6 断言（两交付形态 × 各 +6）；testing §4.3 读数随收口更新（本任务不写 testing）。

- [ ] **Step 1: 插入位置**——`// ---- D.`（普通用户段）之前、B 段（超管块）的闭 `}` 之后，插一个顶层块。种子先落、再开页面。

- [ ] **Step 2: 写入整段**（逐字）

```js
  // ---- C2. 置顶面：记忆页开关与筛选 / 详情页开关 / 审核面标记（批 N）----
  {
    const patchPin = async (id, on) => {
      const r = await api(`/api/memories/${id}`, {
        method: "PATCH",
        body: JSON.stringify({ pinned: on }),
      });
      if (r.status >= 300) throw new Error("pin seed failed " + r.status + " " + r.text);
    };
    const pinA = await mk("置顶 · 验证甲");
    await patchPin(pinA, true);
    const pinB = await mk("置顶 · 验证乙");
    const pendPin = await mk("置顶 · 待审行");
    await patchPin(pendPin, true);
    const tTarget = await mk("置顶 · 提案目标");
    await patchPin(tTarget, true);
    const pr = await api(`/api/memories/${tTarget}/edit-proposal`, {
      method: "POST",
      body: JSON.stringify({ body: "提案修改后的全新内容，长度足够通过校验" }),
    });
    if (pr.status >= 300) throw new Error("proposal seed failed " + pr.status + " " + pr.text);

    const page = await newPage(browser, "pins");
    await page.goto(base + `/?token=${rootTok}`);
    await page.waitForSelector(".lt-sider nav");

    // 1) 列表页：按钮列在场，甲=primary、乙=非 primary
    await page.goto(base + "/app/memories");
    await page.waitForSelector("button[data-pin]");
    const pinState = await page.evaluate((a, b) => {
      const st = {};
      for (const btn of document.querySelectorAll("button[data-pin]")) {
        const title = btn.closest("tr")?.querySelector("td.strong")?.textContent ?? "";
        if (title.includes(a)) st.a = btn.classList.contains("primary");
        if (title.includes(b)) st.b = btn.classList.contains("primary");
      }
      return st;
    }, "置顶 · 验证甲", "置顶 · 验证乙");
    check("置顶：列表开关列两态（甲 primary / 乙非 primary）",
      pinState.a === true && pinState.b === false, JSON.stringify(pinState));

    // 2) 点击乙的开关 → PATCH 200 → primary 态翻转（reload 后行序会挪，按标题找）
    const [pinResp] = await Promise.all([
      page.waitForResponse(
        (r) => r.url().includes("/api/memories/") && r.request().method() === "PATCH",
        { timeout: 15000 },
      ),
      page.evaluate(() => {
        for (const btn of document.querySelectorAll("button[data-pin]")) {
          const title = btn.closest("tr")?.querySelector("td.strong")?.textContent ?? "";
          if (title.includes("置顶 · 验证乙")) btn.click();
        }
      }),
    ]);
    check("置顶：点击开关 → PATCH 200", pinResp.status() === 200, String(pinResp.status()));
    await page.waitForFunction(() => {
      for (const btn of document.querySelectorAll("button[data-pin]")) {
        const title = btn.closest("tr")?.querySelector("td.strong")?.textContent ?? "";
        if (title.includes("置顶 · 验证乙")) return btn.classList.contains("primary");
      }
      return false;
    }, null, { timeout: 15000 });

    // 3) 只看置顶：筛选提交 → 行全为置顶态且 URL pinned=1
    await page.selectOption('select[name="pinned"]', "1");
    await page.click("#filter-form button[type='submit']");
    await page.waitForFunction(
      () => new URLSearchParams(location.search).get("pinned") === "1",
      null, { timeout: 15000 },
    );
    const filtered = await page.evaluate(() => {
      const rows = [...document.querySelectorAll("tr.rowlink")];
      return {
        n: rows.length,
        allPin: rows.every((r) => r.querySelector("button[data-pin]")?.classList.contains("primary")),
      };
    });
    check("置顶：只看置顶 → 行全为置顶态且 URL pinned=1",
      filtered.n >= 2 && filtered.allPin, JSON.stringify(filtered));

    // 4) 详情页：开关文案随态 + 头部置顶 tag；点取消置顶后两者退场
    await page.goto(base + `/app/memories/detail?id=${pinA}`);
    await page.waitForSelector("#btn-pin");
    check("置顶：详情页开关文案=取消置顶 且 头部带置顶 tag",
      (await page.textContent("#btn-pin")).includes("取消置顶")
        && [...document.querySelectorAll("#page-body .lt-tag.gold")].length > 0,
      await page.textContent("#btn-pin"));
    const [unpinResp] = await Promise.all([
      page.waitForResponse((r) => r.request().method() === "PATCH", { timeout: 15000 }),
      page.click("#btn-pin"),
    ]);
    check("置顶：详情页点击取消置顶 → PATCH 200", unpinResp.status() === 200, String(unpinResp.status()));
    await page.waitForFunction(
      () => {
        const t = document.querySelector("#btn-pin")?.textContent ?? "";
        return t.includes("置顶") && !t.includes("取消")
          && document.querySelectorAll("#page-body .lt-tag.gold").length === 0;
      },
      null, { timeout: 15000 },
    );

    // 5+6) 审核面：待审置顶行带「置顶行」tag；提案行带「目标已置顶」tag
    await page.goto(base + "/app/review");
    await page.waitForSelector("td.rowlink");
    await page.waitForFunction(
      () => document.body.textContent.includes("目标已置顶")
        && document.body.textContent.includes("置顶行"),
      null, { timeout: 15000 },
    );
    const revTags = await page.evaluate(() => {
      const out = { self: null, target: null };
      for (const tr of document.querySelectorAll(".lt-card tbody tr")) {
        const tags = [...tr.querySelectorAll(".lt-tag")].map((s) => s.textContent.trim());
        const title = tr.querySelector("td.strong")?.textContent ?? "";
        if (tags.some((x) => x.includes("置顶行")) && !tags.some((x) => x.includes("目标已置顶"))) {
          out.self = { title: title.slice(0, 30), tags };
        }
        if (tags.some((x) => x.includes("目标已置顶"))) out.target = { tags };
      }
      return out;
    });
    check("置顶：审核面待审置顶行带「置顶行」tag",
      !!revTags.self && revTags.self.title.includes("置顶 · 待审行"), JSON.stringify(revTags.self));
    check("置顶：审核面提案行带「目标已置顶」tag", !!revTags.target, JSON.stringify(revTags.target));
    await page.screenshot({ path: path.join(shots, "pins-review.png"), fullPage: true });
    await page.context().close();
  }
```

- [ ] **Step 3: 静态检查**（真跑 ui-verify 是门禁阶段的事，此处只做语法与登记面检查）

```bash
cd /private/tmp/lt-webui-pin-wt
node scripts/ui-verify/syntax-check.cjs 2>/dev/null || node --experimental-vm-modules -e "require('./scripts/ui-verify/suite-pages.cjs')" 2>&1 | head -2 || true
grep -c 'check(' scripts/ui-verify/suite-pages.cjs
```

预期：语法检查不因本段报错（`node --check` 恒 0 不作依据，以 require 加载器 / syntax-check 输出为准）；`check(` 计数比改动前恰多 6。

- [ ] **Step 4: Commit**

```bash
cd /private/tmp/lt-webui-pin-wt && git add -A && git commit -m "test(ui-verify): 置顶面六断言——列表开关两态与点击翻转、只看置顶筛选含 URL、详情页开关与头 tag、审核面置顶行/目标已置顶 tag（种子四条：两 active 一 pending 一提案目标）"
```

---

## Execution Notes（控制器用，实现者可略读）

- 任务序 T1 → T2 → T3 → T4 串行派发；T2/T3 都只动 static/ 与 i18n.js，审查时按文件分别出包。
- 门禁（控制器跑，非实现者）：全量门 `scripts/test-all.sh`（共享库 v31，冷缓存）+ `scripts/ui-verify.sh --build --bin /private/tmp/lt-webui-pin-target/debug/lingtai`（dev 与 shipped 两形态；pages 套件数 = 存量 + 6/形态）。
- 收口（控制器）：testing §4.3 两语读数、specs README / milestones 两语本批行、规格 §五；停在合并确认点。
- 已知风险（预登记处置）：① 提案行标题可能为空（td.strong 显示 body 截断）——断言 5 按行内 tag 文本定位，不依赖标题；② 列表 reload 后行序挪动——所有断言按标题文本定位行，不按下标；③ `make_target` 的 scope 若非 super 可见会红 T1 测试——按报告里说明微调测试前提（不改助手本体）。
