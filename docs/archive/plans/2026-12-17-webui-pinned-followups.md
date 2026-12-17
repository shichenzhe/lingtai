# 批 N 二级（置顶标记补两处）实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 详情页对提案行给出「提案 / 目标已置顶」标注并让批准确认点明目标与置顶态；裁决队列左右栏对置顶的一侧给出「置顶行」tag。

**Architecture:** 纯静态前端：三个 tag 助手从 `review.js` 上提到 `common.js`（函数体不变）供审核面 / 裁决单侧卡 / 详情页共用；详情页自己补取目标行置顶位并落到与列表面同名的键上。零服务端、零 i18n 新键。

**Tech Stack:** 原生 ES Module（零构建链）+ `scripts/ui-verify.sh`（playwright-core 无头 Chromium）。

**Spec:** `docs/archive/specs/2026-12-17-webui-pinned-followups.md`

## Global Constraints

- 零 Rust、零 schema、零 i18n 新键、零新依赖；改动面限定 `crates/lingtai-server/static/js/common.js`、`review.js`、`memory-detail.js` 与 `scripts/ui-verify/suite-pages.cjs`。
- 三个 tag 助手的函数体逐字迁移（只加 `export`）。
- 代码注释 ≤3 行、不写里程碑编号考古注释（迁入 `common.js` 的块重写为无编号的三行注释）。
- 不在工作树里建 `target/`；构建一律带 `CARGO_TARGET_DIR=/private/tmp/lt-n2-target`，用 `--manifest-path /private/tmp/lt-n2-wt/Cargo.toml`，不 `cd`。
- git 一律 `git -C /private/tmp/lt-n2-wt …`，不设 `GIT_DIR`；每次提交后核对分支、父提交与 status。
- 提交信息中文；不推送、不合并。

---

### Task 1: tag 助手上提 + 详情页提案标注 + 裁决单侧卡置顶 tag

**Files:**
- Modify: `crates/lingtai-server/static/js/common.js:71`（`export function busy` 之前插入三助手）
- Modify: `crates/lingtai-server/static/js/review.js:6`（import）、`:78-91`（删三个本地助手）、`:168`（`sideCard` 头行）
- Modify: `crates/lingtai-server/static/js/memory-detail.js:5`（import）、`:155` 之后（`reload` 补取）、`:171` 之后（`propTags`）、`:175`（头部）、`:312` 之后（`setStatus` 文案）

**Interfaces:**
- Consumes: 无（首批任务）。
- Produces: `common.js` 三个导出 `proposalTag(m)` / `pinnedTag(m)` / `targetPinnedTag(m)`（m = MemoryDto 同形；返回带尾随空格的 HTML 串或空串）；详情页加载后 `state.m.proposal_target_pinned` 在提案行上为布尔。

- [ ] **Step 1: `common.js` 插入三个导出助手**

在 `export function busy(btn) {` 这一行的正上方插入下面的块（块前、块后各留一个空行）：

```js
// 提案 / 置顶标注 tag（审核面与详情页共用；m = MemoryDto 同形）：提案行
// 「⚠ 提案」、行自身置顶「置顶行」、提案行且目标置顶「目标已置顶」（置顶
// 行上的提案不自动应用、恒留人审）。尾随空格供标题格拼接。
export const proposalTag = (m) => m.proposal_kind
  ? `<span class="lt-tag gold" title="${esc(t("rev.proposal.tip", { id: m.proposal_target?.slice(0, 8) ?? "?" }))}">⚠ ${t("rev.proposal.tag")}</span> `
  : "";
export const pinnedTag = (m) => m.pinned
  ? `<span class="lt-tag gold" title="${esc(t("rev.pinned.tip"))}">📌 ${t("rev.pinned.tag")}</span> `
  : "";
export const targetPinnedTag = (m) => m.proposal_kind && m.proposal_target_pinned === true
  ? `<span class="lt-tag gold" title="${esc(t("rev.pinned.target.tip", { id: m.proposal_target?.slice(0, 8) ?? "?" }))}">📌 ${t("rev.pinned.target.tag")}</span> `
  : "";
```

- [ ] **Step 2: `review.js` 改 import、删本地助手、单侧卡头行加 tag**

2a. 第 6 行 import 末尾加三个名字，整行改为：

```js
import { $, api, esc, fmtAt, init, message, confirmAction, busy, loadScopeNames, scopeHtml, proposalTag, pinnedTag, targetPinnedTag } from "./common.js";
```

2b. 删除第 78–91 行这 14 行（从 `// 提案行标注（批 15b A4b）：proposal_kind 在场 = 提案行——⚠ 标签 +` 到 `targetPinnedTag` 的收尾 `  : "";`），删后第 77 行的 `}` 与 `// 记忆段卡片（分页化：…` 之间只留一个空行。

2c. `sideCard` 里的头行（原第 168 行）：

```js
  const head = `<div class="side-h">${label} <code>${esc(id.slice(0, 12))}</code></div>`;
```

改为：

```js
  // 头行带置顶标注：置顶旧条被新条压过是最需要标记的裁决（留右 = 弃置置顶旧条）
  const head = `<div class="side-h">${label} <code>${esc(id.slice(0, 12))}</code>${m ? pinnedTag(m) : ""}</div>`;
```

- [ ] **Step 3: `memory-detail.js` 取数与标注**

3a. 第 5 行 import 末尾加两个名字，整行改为：

```js
import { $, api, esc, fmtAt, init, message, confirmAction, busy, modalForm, relAt, loadScopeNames, scopeHtml, actorTitle, proposalTag, targetPinnedTag } from "./common.js";
```

3b. `reload()` 里 `]);` 之后、`state.loading = false;` 之前插入：

```js
    // 提案行补取目标行的置顶位，落到与列表面同名的键上（单条 GET 不带
    // 列表面的回填）；目标取不到（已抹除 / 无权）按未置顶，批准交服务端裁决
    if (state.m.proposal_kind && state.m.proposal_target) {
      const target = await api(`/api/memories/${encodeURIComponent(state.m.proposal_target)}`).catch(() => null);
      state.m.proposal_target_pinned = target?.pinned === true;
    }
```

3c. `render()` 里 `const vers = [...state.vers].sort((a, b) => b.version_no - a.version_no);` 之后插入：

```js
  // 提案标注（审核面同款）：提案行「⚠ 提案」+ 目标置顶「目标已置顶」
  const propTags = (proposalTag(m) + targetPinnedTag(m)).trimEnd();
```

3d. 头部 tags 行（原第 175 行）整行改为（只在行尾追加 `${propTags ? …}`）：

```js
    <span class="extra">${TYPE_TAG[m.type] ?? esc(m.type)} ${STATUS_TAG[m.status] ?? esc(m.status)}${m.pinned ? ` <span class="lt-tag gold">📌 ${t("common.pinned.tag")}</span>` : ""}${propTags ? ` ${propTags}` : ""}
```

3e. `setStatus()` 里 `}[status] ?? { title: t("mem.st.fallback.title"), … };` 这一行之后、`if (!(await confirmAction(conf))) return;` 之前插入：

```js
  // 提案行转启用 = 改写 / 下线目标行：正文点明目标；目标置顶时转 danger
  //（置顶行上的提案不自动应用——这一下是人工裁决）
  if (status === "active" && state.m?.proposal_kind && state.m.proposal_target) {
    conf.body = t("rev.proposal.tip", { id: state.m.proposal_target });
    if (state.m.proposal_target_pinned === true) {
      conf.body += `\n${t("rev.pinned.target.tip", { id: state.m.proposal_target })}`;
      conf.danger = true;
    }
  }
```

- [ ] **Step 4: 语法门**

Run（在 `/private/tmp/lt-n2-wt` 下）：

```bash
node -e 'const { checkScriptSyntax } = require("./scripts/ui-verify/syntax-check.cjs"); const bad = checkScriptSyntax(["crates/lingtai-server/static/js"]); console.log(bad.length ? bad.join("\n") : "SYNTAX OK");'
```

Expected: `SYNTAX OK`

- [ ] **Step 5: 重建二进制并跑页面套件（既有断言零回归）**

```bash
CARGO_TARGET_DIR=/private/tmp/lt-n2-target cargo build --manifest-path /private/tmp/lt-n2-wt/Cargo.toml -p lingtai-cli --bin lingtai
/private/tmp/lt-n2-wt/scripts/ui-verify.sh --form both --suite pages --bin /private/tmp/lt-n2-target/debug/lingtai
```

Expected: 尾行 `== N/N passed ==`，零失败（pages 99 × 两形态，沙箱自检是否计入以尾行为准）。重点看「置顶：审核面待审置顶行带「置顶行」tag」「置顶：审核面提案行带「目标已置顶」tag」两条仍绿——它们证明助手迁移后审核面两 tag 在场。

- [ ] **Step 6: 核对改动面并提交**

```bash
rtk proxy git -C /private/tmp/lt-n2-wt status --short
```

Expected: 恰三个文件 `M crates/lingtai-server/static/js/common.js`、`review.js`、`memory-detail.js`（`review.js` 净减）。

```bash
git -C /private/tmp/lt-n2-wt add crates/lingtai-server/static/js/common.js crates/lingtai-server/static/js/review.js crates/lingtai-server/static/js/memory-detail.js
git -C /private/tmp/lt-n2-wt commit -m "feat(webui): 置顶标记补两处——详情页提案标注（提案 / 目标已置顶 tag + 批准确认点明目标与置顶态）、裁决队列单侧卡「置顶行」tag；三个 tag 助手从 review.js 上提 common.js 供三处共用；零服务端、零 i18n 新键"
```

提交后核对：`rtk proxy git -C /private/tmp/lt-n2-wt log --oneline -2`、`rtk proxy git -C /private/tmp/lt-n2-wt status --short`（空）、分支仍是 `webui-pinned-followups`。

---

### Task 2: ui-verify 置顶面段加五处断言

**Files:**
- Modify: `scripts/ui-verify/suite-pages.cjs`（置顶面段 C2，块内三处插入；行号对 Task 1 之后的树——本任务不动该文件前的行号仍成立）

**Interfaces:**
- Consumes: Task 1 的渲染——详情页头部 tag 文本 `⚠ 提案` / `📌 目标已置顶`、确认框 `#lt-confirm[open]` 的 `.lt-confirm-text` 与 `[data-ok]` 的 `danger` 类；裁决队列展开行 `tr[data-detail="<cid>"]` 内两个 `.conflict-side`，头行 `.side-h` 内的 `.lt-tag`。
- Produces: 无（末批任务）。

- [ ] **Step 1: 加「目标未置顶的提案行」种子**

置顶面段里 `if (pr.status >= 300) throw new Error("proposal seed failed " + pr.status + " " + pr.text);` 这一行的正下方插入：

```js
    // 目标未置顶的提案行（反例：无置顶 tag、确认文案不带置顶）
    const tTarget2 = await mk("置顶 · 提案目标二");
    await approve(tTarget2);
    const pr2 = await api(`/api/memories/${tTarget2}/edit-proposal`, {
      method: "POST",
      body: JSON.stringify({ body: "第二条提案修改后的全新内容，长度足够通过校验" }),
    });
    if (pr2.status >= 300) throw new Error("proposal seed failed " + pr2.status + " " + pr2.text);
```

- [ ] **Step 2: 加详情页三处断言**

置顶面段里 `check("置顶：审核面提案行带「目标已置顶」tag", !!revTags.target, JSON.stringify(revTags.target));` 这一行的正下方、`await page.screenshot({ path: path.join(shots, "pins-review.png"), fullPage: true });` 的正上方插入〔执行订正：任务审查后截图行上移到紧贴该 check 行之后（`76d2c558`）——下面的详情页断言会把页面导航走；现在代码块落在截图行之后〕：

```js
    // 7+8) 详情页：提案行带「提案」+「目标已置顶」tag，批准确认点明目标与
    // 置顶态（确认键 danger）；目标未置顶的提案行无置顶 tag、文案不带置顶。
    // 两个确认框都点取消——提案行留 pending（不真批准，不动目标行）
    const approveConfirm = async (pid) => {
      await page.goto(base + `/app/memories/detail?id=${pid}`);
      await page.waitForSelector("#btn-approve");
      const tags = await page.$eval("#page-body .lt-card .lt-card-head", (h) =>
        [...h.querySelectorAll(".lt-tag")].map((s) => s.textContent.trim()));
      await page.click("#btn-approve");
      await page.waitForSelector("#lt-confirm[open]");
      const out = {
        tags,
        text: await page.textContent("#lt-confirm .lt-confirm-text"),
        danger: await page.$eval("#lt-confirm [data-ok]", (b) => b.classList.contains("danger")),
      };
      await page.click("#lt-confirm [data-cancel]");
      await page.waitForFunction(() => !document.querySelector("#lt-confirm[open]"));
      return out;
    };
    const onPinned = await approveConfirm(pr.json.id);
    check("置顶：详情页提案行带「提案」与「目标已置顶」tag",
      onPinned.tags.some((x) => x.includes("提案")) && onPinned.tags.some((x) => x.includes("目标已置顶")),
      JSON.stringify(onPinned.tags));
    check("置顶：详情页批准确认点明目标与置顶态且确认键为 danger",
      onPinned.text.includes("批准将改写目标") && onPinned.text.includes("已置顶") && onPinned.danger === true,
      JSON.stringify(onPinned));
    const onPlain = await approveConfirm(pr2.json.id);
    check("置顶：目标未置顶的提案行无置顶 tag、确认文案不带置顶",
      onPlain.tags.some((x) => x.includes("提案")) && !onPlain.tags.some((x) => x.includes("置顶"))
        && onPlain.text.includes("批准将改写目标") && !onPlain.text.includes("已置顶") && onPlain.danger === false,
      JSON.stringify(onPlain));
```

- [ ] **Step 3: 加裁决队列种子与两处断言**

置顶面段里 `await page.screenshot({ path: path.join(shots, "pins-review.png"), fullPage: true });` 之后的 `await page.context().close();` 正下方、段的收尾 `}` 之前插入〔执行订正：截图行上移后，`close` 行的正上方是详情页断言块；插入点不变〕（`mk` / `patchPin` / `approve` 是本块内的助手，`run` / `sq` / `E1` / `rootTok` 在函数层）：

```js
    // 9) 裁决队列：置顶旧条被新条压过的矛盾对——冲突无 REST 写入口，沿实体图
    // 先例停服直插 sqlite 再起服；展开后置顶旧条栏带「置顶行」tag、新条栏无
    const cLeft = await mk("裁决 · 置顶旧条");
    await patchPin(cLeft, true);
    await approve(cLeft);
    const cRight = await mk("裁决 · 新条");
    await approve(cRight);
    const CID = E1.replace(/A/g, "C"); // 沿实体图种子的 26 位 id 形态
    await serve.stop();
    run(`INSERT INTO conflicts (id, owner, kind, left_id, right_id, status, evidence, created_at) VALUES ('${CID}','ui-verify','on_write_suspect','${sq(cLeft)}','${sq(cRight)}','open','裁决 · 置顶旧条被新条压过','2026-01-01T00:00:00Z');`);
    await serve.start();
    const qpage = await newPage(browser, "queue");
    await qpage.goto(base + `/?token=${rootTok}`);
    await qpage.waitForSelector(".lt-sider nav");
    await qpage.goto(base + "/app/review");
    await qpage.waitForSelector(`button[data-qexp="${CID}"]`);
    await qpage.click(`button[data-qexp="${CID}"]`);
    const sides = await (
      await qpage.waitForFunction((cid) => {
        const cards = document.querySelectorAll(`tr[data-detail="${cid}"] .conflict-side`);
        return cards.length === 2
          ? [...cards].map((s) => ({
              title: s.querySelector(".side-title")?.textContent ?? "",
              tags: [...s.querySelectorAll(".side-h .lt-tag")].map((x) => ({ text: x.textContent.trim(), tip: x.title })),
            }))
          : null;
      }, CID, { timeout: 15000, polling: 200 })
    ).jsonValue();
    check("裁决队列：展开矛盾对后左右两栏渲染",
      sides.length === 2 && sides[0].title.includes("置顶旧条") && sides[1].title.includes("新条"),
      JSON.stringify(sides));
    check("裁决队列：置顶旧条栏带「置顶行」tag、新条栏无",
      sides[0].tags.length === 1 && sides[0].tags[0].text.includes("置顶行")
        && sides[0].tags[0].tip === "人工置顶的常驻行" && sides[1].tags.length === 0,
      JSON.stringify(sides));
    await qpage.screenshot({ path: path.join(shots, "pins-queue.png"), fullPage: true });
    await qpage.context().close();
```

- [ ] **Step 4: 跑页面套件**

```bash
/private/tmp/lt-n2-wt/scripts/ui-verify.sh --form both --suite pages --bin /private/tmp/lt-n2-target/debug/lingtai
```

Expected: 尾行 `== N/N passed ==`、零失败；新五条断言名逐条在场（两形态各一遍 = pages 109 × 2〔执行订正：原稿写 104——漏计新开的 `queue` 页上下文自带的「控制台无报错/无 4xx-5xx」检查；整分支终审修复轮与定向复审修入共加四条断言，见文末〕）。失败时先判是产品问题还是仪器问题（种子身份、等待竞态），报告里写明。

- [ ] **Step 5: 核对改动面并提交**

```bash
rtk proxy git -C /private/tmp/lt-n2-wt status --short
```

Expected: 恰一个文件 `M scripts/ui-verify/suite-pages.cjs`。

```bash
git -C /private/tmp/lt-n2-wt add scripts/ui-verify/suite-pages.cjs
git -C /private/tmp/lt-n2-wt commit -m "test(ui-verify): 置顶面段加五断言——详情页提案行两 tag / 批准确认点明目标与置顶态（danger）/ 目标未置顶的提案行反例、裁决队列展开两栏与置顶旧条栏「置顶行」tag（冲突种子沿实体图先例直插 sqlite）"
```

提交后核对：`rtk proxy git -C /private/tmp/lt-n2-wt log --oneline -3`、`rtk proxy git -C /private/tmp/lt-n2-wt status --short`（空）、分支仍是 `webui-pinned-followups`。

---

## 修复轮（整分支终审后 `58ba167f` + 定向复审修入 `4969a104` + 续审修入 `3c60cb02`）

终审（opus）With fixes 两条 Important（F-1 归档提案行上的确认文案不实；F-2 规格记档缺口）与十条 Minor 之后，上文两个任务的代码块有三处与源码不再逐字一致——以源码与规格 §二 / §三 / §五 为准：

1. **Task 1 Step 3（`memory-detail.js`）**：3b 的补取条件、3c 的 `propTags`、3e 的确认文案块，前提统一改为模块内谓词 `isLiveProposal`（`status === "pending"` 且带提案指针）——只有 pending 提案行转启用才应用提案，归档的提案行（已应用或被驳回）是历史行，不做标注、确认走通用形态。3e 另加：弹框前重取目标置顶位（失败沿用加载时的值）、确认键用 `rev.st.approve.ok`。`app.css` 加一行 `.lt-modal .lt-confirm-text { white-space: pre-line; }`。定向复审修入再加：目标置位重取期间已有确认框开着（重复点击，或另点了回滚等入口）则本次流程让位——弹框是同一个实例，一次确认会让两份动作一起落地。续审修入再把守卫放宽到任何开着的 `<dialog>`（编辑表单、命令面板），并只认最后一次点击（点击序号 `approveSeq`——响应错峰时取消后不复开）。
2. **Task 2 Step 2（`suite-pages.cjs`）**：`approveConfirm` 多读确认键文本；两条既有断言改为核完整目标 id（「目标已置顶」那条并核确认键「批准」）；新增四条断言——页面加载后目标才被置顶则弹框前重取跟上、批准后的提案行不再带标注、归档提案行点「启用」走通用文案、重取期间连点「批准启用」只出一份弹框且只发一次状态请求（扣住重取的 GET 再连点）。终态 pages 每形态 109，全套 ui-verify 641/641。
