# 批 N 十二级 实施计划：审核页批量面的边角收尾——跨页重取、上限检查、确认正文点名

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 审核页批量批准的跨页重取改成并行、单飞、带核对态；以重取完成后的选择集为准；重取答 404 的行跳过并说明；上限检查挪到剔除之后；确认正文点名被排除的置顶行上的提案、随批的提案按改写 / 下线分报。

**Architecture:** 只动前端 `review.js` 的批量流程（`batchSetStatus` 与三个辅助函数）、`i18n.js` 两语七个键与 `app.css` 的转圈规则；wire 不变（`POST /api/memories/status-batch` 的请求体与应答逐位不动），服务端只加一条单元用例。行为由浏览器级页面套件守（套件先行、五份红证据、变异核验）。

**Tech Stack:** 原生 ES Module 前端（无框架、无构建）、Playwright 页面套件（`scripts/ui-verify/`）、Rust 单元用例。

**Spec:** `docs/specs/2026-12-21-review-batch-edges.md`（§二 设计、§三 边界、§四 验收口径、§六 门与审查链、§七 后续账）。

## Global Constraints

- 注释：说明「是什么 + 非显然为什么」，简短；禁止里程碑编号考古注释。
- 用户可见文案双语（`i18n.js` 中英各一份）+ 键集守卫随动（`i18n_js_dict_keys_parity` / `i18n_js_keys_bidirectional_guard`）。
- 测试测行为不测私有细节。
- wire 不变：`POST /api/memories/status-batch` 的请求体与应答结构不动。
- 服务端对单条读的语义：「不存在 404；403 只对在场条目出」。
- 页面套件的新段落先在未改的实现上整段跑一遍（红测兼做夹具自检）；每段都显式勾上别页那条——没有别页选中条目就不会重取、确认框立刻弹出。

---

### Task 1: 服务端单元用例——`batch_failure` 的 `code` 映射

**Files:**
- Modify: `crates/lingtai-server/src/api/memories.rs`（`#[cfg(test)] mod tests` 末尾）

- [ ] **Step 1: 写用例**

```rust
    /// 批量失败项的结构化 `code` 按 `CoreError` 变体映射，`error` 原文照旧带出；
    /// 认不出的（非 `CoreError`）与存储故障两变体都落 `error`（兜底）。
    #[test]
    fn batch_failure_code_by_variant() {
        fn code(e: anyhow::Error) -> String {
            batch_failure("01TEST", &e)["code"]
                .as_str()
                .unwrap()
                .to_string()
        }
        let cases = [
            (CoreError::NotFound("memory x".into()), "not_found"),
            (CoreError::Invalid("bad".into()), "invalid"),
            (
                CoreError::IllegalTransition("no".into()),
                "illegal_transition",
            ),
            (CoreError::Stale("changed".into()), "stale"),
            (CoreError::Db("disk".into()), "error"),
            (CoreError::Io(std::io::Error::other("disk io")), "error"),
        ];
        for (e, want) in cases {
            assert_eq!(code(e.into()), want);
        }
        let other = batch_failure("01TEST", &anyhow::anyhow!("disk io error"));
        assert_eq!(other["code"].as_str(), Some("error"));
        assert_eq!(
            (
                other["ok"].as_bool(),
                other["id"].as_str(),
                other["error"].as_str()
            ),
            (Some(false), Some("01TEST"), Some("disk io error"))
        );
    }
```
- [ ] **Step 2: 跑绿**

Run: `cargo test -p lingtai-server --lib batch_failure`
Expected: `test api::memories::tests::batch_failure_code_by_variant ... ok`、`test result: ok. 1 passed`

- [ ] **Step 3: Commit**（`test: 批 N 十二级测试侧——…`，与 Task 2 的套件同一笔）

---

### Task 2: 页面套件与控制台套件（测试先行）

**Files:**
- Modify: `scripts/ui-verify/suite-pages.cjs`（审核页段尾：批 N 十一级尾段的「重取期间连点批量」「两份重取一败一成」两条退役、「重取失败」那条补「批量按钮恢复可用」，新增十三条 + 整分支终审修复波次七条；夹具辅助 `offPlain` / `offPlainOnPage`）
- Modify: `scripts/ui-verify/suite-console.cjs`（「新建团队：清单与右侧信息条显示名称 + 代码」断言前加软等待）

**Interfaces:**
- Consumes: 夹具 `mk` / `mkProposal` / `approve` / `patchPin` / `api` / `openReview` / `turnTo` / `select` / `peekDialog` / `xUntil`、请求记录 `posts` / `gets`、`allow4xx`（均为套件既有）；文案键与 DOM 钩子由 Task 3 产出（`rev.batch.gone` / `rev.batch.checking` / `rev.batch.proposal.edit` / `rev.batch.proposal.deprecate` / `rev.batch.pinned.names` / `rev.batch.pinned.more` / `rev.batch.pinned.sep`；`[data-batch-checking]`、`button[data-batch]` 的 `disabled`）。
- Produces: 运行时断言 145 → 163。

- [ ] **Step 1: 写夹具辅助**（第 2 页上的普通待审行——接口候选 ∩ 页面在场行：页边界上修改时间并列的行在两次列表请求间会互换）

```javascript
    // 第 2 页（offset = 页宽 100）上的普通待审行：不在当前页、不是提案、目标也没
    // 置顶——当「重取答 404 的别页行」或「让剔除后仍超限的别页普通行」
    const offPlain = async () => (await api("/api/memories?status=pending&limit=100&offset=100")).json
      .filter((m) => m.status === "pending" && !m.proposal_kind && m.proposal_target_pinned !== true)
      .map((m) => m.id);
    // 翻到第 2 页之后调用：接口读到的第 2 页普通行里、此刻页面上在场的那些（页边界上
    // 修改时间并列的行在两次列表请求间会互换——只取交集，勾选才等得到）
    const offPlainOnPage = async () => {
      const shown = new Set(await rpage.$$eval("input[data-sel]", (els) => els.map((e) => e.dataset.sel)));
      return (await offPlain()).filter((id) => shown.has(id));
    };
```
- [ ] **Step 2: 写断言**（`xUntil` 上移到 `turnTo` 之后；下面是 A 段到上限段尾的终稿——点名的几条在分报段之前、驳回那一段在分报段之后）

```javascript
      // 核对态：重取不在当前页的选中条目期间两个批量按钮禁用、批量条显示「核对中」；
      // 核对中再点（程序触发的点击也点不动）不发第二次重取；放行后只出一份确认、
      // 一次确认只发一次批量请求、不出「读取失败」提示、之后不复开。前置：别页那条
      // 提案仍在待审面。新行靠翻页两次刷进当前页（整页导航会丢选择集）
      const xStill3 = (await api(`/api/memories/${xOld.p}`)).json.status === "pending";
      let xBusy = { disabled: null, checking: null, busybar: null, held: -1, gets: -1, posts: -1, reopened: -1, tips: null, first: null };
      if (xStill3) {
        const xMate = await mk("审核页 · 跨页核对的同页普通行"); // 最新 → 第 1 页首位
        await turnTo(1, xOld.p);
        await select([xOld.p]);
        await turnTo(-1, xMate);
        await select([xMate]); // 选择集 = {xOld.p（第 2 页）, xMate}
        await rpage.waitForFunction(() => !document.querySelector("#lt-message .item"), null, { timeout: 10000 }).catch(() => null);
        let xGate;
        const xHold = new Promise((r) => { xGate = r; });
        const xHeldN = [];
        await rpage.route(`**/api/memories/${xOld.p}`, async (route) => {
          if (route.request().method() !== "GET") { await route.continue(); return; }
          xHeldN.push(route);
          await xHold; await route.continue();
        });
        const xPb = posts.length;
        gets.length = 0;
        await rpage.click('button[data-batch="active"]');
        await xUntil(() => xHeldN.length >= 1); // 重取已扣住 = 页面处于核对态
        // 核对态的读数与「再点」在同一次页面内求值里取（整页重渲染会让元素句柄失效）
        xBusy.disabled = await rpage.evaluate(() => {
          const btns = [...document.querySelectorAll("button[data-batch]")];
          const ok = btns.length === 2 && btns.every((b) => b.disabled);
          btns.find((b) => b.dataset.batch === "active")?.click(); // 核对中再点「批量批准」：禁用的按钮点不动
          return ok ? "both" : `n=${btns.length} disabled=${JSON.stringify(btns.map((b) => b.disabled))}`;
        });
        xBusy.checking = await rpage.textContent("[data-batch-checking]").catch(() => null);
        // 转圈的边框 / 旋转动画 / 尺寸按 computed style 读，行内不带 style（尺寸由
        // 样式表给）；指示带 role="status"、批量条标 aria-busy
        xBusy.busybar = await rpage.evaluate(() => {
          const ind = document.querySelector("[data-batch-checking]");
          const spin = ind?.querySelector(".spin") ?? null;
          const cs = spin ? getComputedStyle(spin) : null;
          return {
            role: ind?.getAttribute("role") ?? null,
            bar: !!document.querySelector("[data-batch-bar]"),
            busy: document.querySelector("[data-batch-bar]")?.getAttribute("aria-busy") ?? null,
            border: cs?.borderTopWidth ?? null, top: cs?.borderTopColor ?? null, right: cs?.borderRightColor ?? null,
            anim: cs?.animationName ?? null, w: cs?.width ?? null, h: cs?.height ?? null, inline: spin?.getAttribute("style") ?? null,
          };
        });
        await rpage.waitForTimeout(300); // 再点之后给第二份重取（若发了）进扣留队列的时间
        xBusy.held = xHeldN.length;
        xBusy.gets = gets.filter((u) => u === `/api/memories/${xOld.p}`).length;
        xGate();
        await rpage.waitForSelector("#lt-confirm[open]");
        xBusy.first = await rpage.textContent("#lt-confirm .lt-confirm-text");
        await rpage.click("#lt-confirm [data-ok]");
        await rpage.waitForFunction((id) => !document.querySelector(`button[data-status="active"][data-id="${id}"]`),
          xMate, { timeout: 15000 }).catch(() => null);
        await rpage.waitForTimeout(400);
        xBusy.posts = posts.filter((x, i) => i >= xPb && x.url === "/api/memories/status-batch").length;
        xBusy.reopened = await rpage.$$eval("dialog[open]", (d) => d.length);
        xBusy.tips = await rpage.$$eval("#lt-message .item", (els) => els.map((e) => e.textContent.trim()));
        await rpage.unroute(`**/api/memories/${xOld.p}`);
      }
      check("审核页：重取不在当前页的选中条目期间两个批量按钮禁用、批量条显示「核对中」、再点不发第二次重取；放行后只出一份确认、一次确认只发一次批量请求、之后不复开",
        xStill3 && xBusy.disabled === "both" && /正在核对选中的行/.test(xBusy.checking ?? "")
          && xBusy.held === 1 && xBusy.gets === 1 && xBusy.posts === 1 && xBusy.reopened === 0
          && !!xBusy.tips && !xBusy.tips.some((x) => /读取失败/.test(x))
          && /将把选中的 1 条记忆置为启用/.test(xBusy.first ?? "")
          && (await api(`/api/memories/${xOld.p}`)).json.status === "pending",
        JSON.stringify(xBusy));
      check("审核页：核对态的转圈图标有样式（computed style：边框、旋转动画、尺寸）且不带行内样式、核对指示带 role=\"status\"、批量条标 aria-busy=\"true\"",
        xStill3 && xBusy.busybar?.role === "status" && xBusy.busybar.bar === true && xBusy.busybar.busy === "true"
          && xBusy.busybar.border === "2px" && xBusy.busybar.top !== xBusy.busybar.right
          && xBusy.busybar.anim === "antspin" && xBusy.busybar.w === "11px" && xBusy.busybar.h === "11px"
          && xBusy.busybar.inline === null,
        JSON.stringify(xBusy.busybar));

      // 重取期间取消勾选本页的选中行：确认正文第一行与请求体都以重取完成后的选择集
      // 为准（点击时刻的快照会把它照发）。前置同上
      const xStill6 = (await api(`/api/memories/${xOld.p}`)).json.status === "pending";
      let xLive = { first: null, post: null, keep: null, drop: null };
      if (xStill6) {
        const xLMate1 = await mk("审核页 · 重取期间保留的普通行");
        const xLMate2 = await mk("审核页 · 重取期间取消的普通行"); // 最新 → 第 1 页首位
        xLive.keep = xLMate1;
        xLive.drop = xLMate2;
        await turnTo(1, xOld.p);
        await select([xOld.p]);
        await turnTo(-1, xLMate2);
        await select([xLMate1, xLMate2]); // 选择集 = {xOld.p（第 2 页）, xLMate1, xLMate2}
        await rpage.waitForFunction(() => !document.querySelector("#lt-message .item"), null, { timeout: 10000 }).catch(() => null);
        let xGateL;
        const xHoldL = new Promise((r) => { xGateL = r; });
        await rpage.route(`**/api/memories/${xOld.p}`, async (route) => {
          if (route.request().method() !== "GET") { await route.continue(); return; }
          await xHoldL; await route.continue();
        });
        await rpage.click('button[data-batch="active"]');
        await rpage.uncheck(`input[data-sel="${xLMate2}"]`); // 核对期间取消勾选
        xGateL();
        await rpage.waitForSelector("#lt-confirm[open]");
        xLive.first = await rpage.textContent("#lt-confirm .lt-confirm-text");
        await rpage.click("#lt-confirm [data-ok]");
        await rpage.waitForFunction((id) => !document.querySelector(`button[data-status="active"][data-id="${id}"]`),
          xLMate1, { timeout: 15000 }).catch(() => null);
        xLive.post = posts.filter((x) => x.url === "/api/memories/status-batch").at(-1);
        await rpage.unroute(`**/api/memories/${xOld.p}`);
      }
      check("审核页：重取期间取消勾选本页的选中行 → 确认正文第一行与请求体都以重取完成后的选择集为准（被取消的那条不发出、仍在待审面）",
        xStill6 && /将把选中的 1 条记忆置为启用/.test(xLive.first ?? "")
          && (xLive.first ?? "").includes("1 条的目标是置顶行，不随批量批准")
          && !!xLive.post && JSON.stringify(xLive.post.body.ids) === JSON.stringify([xLive.keep])
          && (await api(`/api/memories/${xLive.drop}`)).json.status === "pending",
        JSON.stringify(xLive));

      // 别页选中的行已不在（重取答 404——读接口「不存在 404；403 只对在场条目出」）：
      // 该行跳过并从选择集清掉，其余照常出确认，确认正文第二行报「已不在」（提示条在
      // 模态遮罩之下、传不到）；不出「读取失败」。取消后再点批量不再重读它（别页的
      // 幽灵选中没法取消勾选——不清掉会让每次批量都读失败，直到整页刷新）。前置同上
      const xStill7 = (await api(`/api/memories/${xOld.p}`)).json.status === "pending";
      let xGone = { first: null, tips: null, second: null, rereads: -1, post: null, mate: null };
      if (xStill7) {
        const xGMate = await mk("审核页 · 幽灵选中的同页普通行"); // 最新 → 第 1 页首位
        xGone.mate = xGMate;
        await turnTo(1, xOld.p);
        await select([xOld.p]);
        await turnTo(-1, xGMate);
        await select([xGMate]); // 选择集 = {xOld.p（第 2 页）, xGMate}
        await rpage.waitForFunction(() => !document.querySelector("#lt-message .item"), null, { timeout: 10000 }).catch(() => null);
        const xGPath = `/api/memories/${xOld.p}`;
        allow4xx.add(xGPath); // 有意制造的 404：在「无 4xx-5xx」守卫上放行本路径，用完即撤
        let xArmG = true;
        await rpage.route(`**${xGPath}`, async (route) => {
          if (!xArmG || route.request().method() !== "GET") { await route.continue(); return; }
          xArmG = false;
          await route.fulfill({ status: 404, contentType: "application/json", body: JSON.stringify({ error: "memory gone probe" }) });
        });
        const xGPb = posts.length;
        await rpage.click('button[data-batch="active"]');
        await rpage.waitForSelector("#lt-confirm[open]", { timeout: 8000 }).catch(() => null);
        xGone.first = await rpage.$eval("#lt-confirm[open] .lt-confirm-text", (e) => e.textContent).catch(() => null); // 没开框时是 null（关着的确认框还留着上一份正文）
        xGone.tips = await rpage.$$eval("#lt-message .item", (els) => els.map((e) => e.textContent.trim()));
        await rpage.click("#lt-confirm [data-cancel]").catch(() => null); // 取消：选择集保留，看下一次批量
        await rpage.unroute(`**${xGPath}`);
        allow4xx.delete(xGPath);
        gets.length = 0;
        await rpage.click('button[data-batch="active"]');
        await rpage.waitForSelector("#lt-confirm[open]");
        xGone.second = await rpage.textContent("#lt-confirm .lt-confirm-text");
        xGone.rereads = gets.filter((u) => u === xGPath).length;
        await rpage.click("#lt-confirm [data-ok]");
        await rpage.waitForFunction((id) => !document.querySelector(`button[data-status="active"][data-id="${id}"]`),
          xGMate, { timeout: 15000 }).catch(() => null);
        xGone.post = posts.filter((x, i) => i >= xGPb && x.url === "/api/memories/status-batch").at(-1);
      }
      check("审核页：不在当前页的选中条目重取答 404 → 该行跳过并从选择集清掉、其余照常出确认、确认正文第二行报「已不在」且不出「读取失败」；取消后再点批量不再重读它",
        xStill7 && (xGone.first ?? "").split("\n")[0] === "将把选中的 1 条记忆置为启用。"
          && (xGone.first ?? "").split("\n")[1] === "1 条选中的行已不在——已跳过"
          && !/读取失败/.test((xGone.tips ?? []).join("|"))
          && /将把选中的 1 条记忆置为启用/.test(xGone.second ?? "")
          && !/不随批量/.test(xGone.second ?? "") && !/已不在/.test(xGone.second ?? "")
          && xGone.rereads === 0 && !!xGone.post && JSON.stringify(xGone.post.body.ids) === JSON.stringify([xGone.mate])
          && (await api(`/api/memories/${xOld.p}`)).json.status === "pending",
        JSON.stringify(xGone));

      // 核对期间本页选中的行全取消勾选、别页那条又已不在（重取答 404）→ 选择集
      // 清空：不出确认框（不出「将把选中的 0 条」）、不发批量请求；「已不在」照常
      // 提示。提示 2.8 秒后自动消失——放行后先等它出现再读。前置同上
      const xStill10 = (await api(`/api/memories/${xOld.p}`)).json.status === "pending";
      let xNone = { routed: false, shown: false, tips: null, dialog: false, first: null, posts: -1 };
      if (xStill10) {
        const xNMate = await mk("审核页 · 选择集清空的随批普通行"); // 最新 → 第 1 页首位
        await turnTo(1, xOld.p);
        await select([xOld.p]);
        await turnTo(-1, xNMate);
        await select([xNMate]); // 选择集 = {xOld.p（第 2 页）, xNMate}
        await rpage.waitForFunction(() => !document.querySelector("#lt-message .item"), null, { timeout: 10000 }).catch(() => null);
        const xNPath = `/api/memories/${xOld.p}`;
        allow4xx.add(xNPath); // 有意制造的 404：在「无 4xx-5xx」守卫上放行本路径，用完即撤
        let xArmN = true;
        let xGateN;
        const xHoldN = new Promise((r) => { xGateN = r; });
        await rpage.route(`**${xNPath}`, async (route) => {
          if (!xArmN || route.request().method() !== "GET") { await route.continue(); return; }
          xArmN = false;
          await xHoldN;
          await route.fulfill({ status: 404, contentType: "application/json", body: JSON.stringify({ error: "memory gone probe" }) });
        });
        const xNPb = posts.length;
        await rpage.click('button[data-batch="active"]');
        await xUntil(() => xArmN === false); // 重取已扣住 = 页面处于核对态
        xNone.routed = true;
        await rpage.uncheck(`input[data-sel="${xNMate}"]`); // 核对期间取消勾选本页唯一选中的行
        xGateN();
        xNone.shown = await rpage.waitForFunction(() => /已不在/.test(document.querySelector("#lt-message")?.textContent ?? ""), null, { timeout: 8000 })
          .then(() => true, () => false);
        xNone.tips = await rpage.$$eval("#lt-message .item", (els) => els.map((e) => e.textContent.trim()));
        xNone.dialog = await rpage.waitForSelector("#lt-confirm[open]", { timeout: 3000 }).then(() => true, () => false);
        if (xNone.dialog) {
          xNone.first = await rpage.textContent("#lt-confirm .lt-confirm-text");
          await rpage.click("#lt-confirm [data-cancel]");
        }
        await rpage.waitForTimeout(300);
        xNone.posts = posts.filter((x, i) => i >= xNPb && x.url === "/api/memories/status-batch").length;
        await rpage.unroute(`**${xNPath}`);
        allow4xx.delete(xNPath);
      }
      check("审核页：核对期间本页选中的行全取消勾选、别页那条又已不在 → 选择集清空后不出确认框、不发批量请求，「已不在」照常提示",
        xStill10 && xNone.routed && xNone.shown && /1 条选中的行已不在/.test((xNone.tips ?? []).join("|"))
          && !/读取失败/.test((xNone.tips ?? []).join("|"))
          && xNone.dialog === false && xNone.posts === 0
          && (await api(`/api/memories/${xOld.p}`)).json.status === "pending",
        JSON.stringify(xNone));

      // 重取答 404、其余选中的全是置顶行上的提案 → 全被剔除：不出确认框、不发批量
      // 请求；「已不在」与置顶排除都走提示条（没有模态遮罩，提示条传得到）。整页
      // 导航清空选择集，从头来
      const xStill12 = (await api(`/api/memories/${xOld.p}`)).json.status === "pending";
      let xGA = { off: -1, shown: false, tips: null, dialog: false, posts: -1 };
      if (xStill12) {
        const xGANew = await mk("审核页 · 全被剔除的在场锚点"); // 最新 → 第 1 页首位
        await turnTo(1, xOld.p);
        const xOffR = (await offPlainOnPage())[0] ?? null;
        xGA.off = xOffR ? 1 : 0;
        if (!xOffR) await turnTo(-1, xGANew);
        if (xOffR) {
          await select([xOld.p, xOffR]);
          await turnTo(-1, xGANew);
          await rpage.waitForFunction(() => !document.querySelector("#lt-message .item"), null, { timeout: 10000 }).catch(() => null);
          const xGAPath = `/api/memories/${xOffR}`;
          allow4xx.add(xGAPath); // 有意制造的 404：在「无 4xx-5xx」守卫上放行本路径，用完即撤
          await rpage.route(`**${xGAPath}`, async (route) => {
            if (route.request().method() !== "GET") { await route.continue(); return; }
            await route.fulfill({ status: 404, contentType: "application/json", body: JSON.stringify({ error: "memory gone probe" }) });
          });
          const xGAPb = posts.length;
          await rpage.click('button[data-batch="active"]');
          xGA.shown = await rpage.waitForFunction(() => /置顶行，不随批量批准/.test(document.querySelector("#lt-message")?.textContent ?? ""), null, { timeout: 8000 })
            .then(() => true, () => false);
          xGA.tips = await rpage.$$eval("#lt-message .item", (els) => els.map((e) => e.textContent.trim()));
          xGA.dialog = await rpage.waitForSelector("#lt-confirm[open]", { timeout: 3000 }).then(() => true, () => false);
          if (xGA.dialog) await rpage.click("#lt-confirm [data-cancel]");
          await rpage.waitForTimeout(300);
          xGA.posts = posts.filter((x, i) => i >= xGAPb && x.url === "/api/memories/status-batch").length;
          await rpage.unroute(`**${xGAPath}`);
          allow4xx.delete(xGAPath);
        }
      }
      check("审核页：重取答 404、其余选中的全是置顶行上的提案 → 全被剔除后不出确认框、不发批量请求，「已不在」与置顶排除都走提示条",
        xStill12 && xGA.off === 1 && xGA.shown && /1 条选中的行已不在/.test((xGA.tips ?? []).join("|"))
          && /1 条的目标是置顶行，不随批量批准/.test((xGA.tips ?? []).join("|"))
          && xGA.dialog === false && xGA.posts === 0
          && (await api(`/api/memories/${xOld.p}`)).json.status === "pending",
        JSON.stringify(xGA));

      // 重取期间别的流程先开了框（这里是单条批准的确认）：批量让位——放行后仍只有
      // 那一个框、正文没被改写成批量的，确认后只发单条那一次状态请求、不发批量
      // 请求（dialog[open] 让位守卫——核对态关不掉的触发源：行内单条批准在核对期间
      // 仍可点）。前置同上
      const xStill5 = (await api(`/api/memories/${xOld.p}`)).json.status === "pending";
      let xYield = { solo: null, first: null, dialogs: -1, after: null, status: null, batch: -1, reopened: -1 };
      if (xStill5) {
        const xYMate = await mk("审核页 · 跨页让位的同页普通行"); // 随批的那一条：没有它，批量只剩被排除的置顶行提案、走不到确认框
        const xSolo = await mkProposal("审核页 · 跨页让位的同页提案", false); // 最新 → 第 1 页首位
        xYield.solo = xSolo.p;
        await turnTo(1, xOld.p);
        await select([xOld.p]);
        await turnTo(-1, xSolo.p);
        await select([xYMate]); // 选择集 = {xOld.p（第 2 页）, xYMate}——放行后若不让位，会开出「将把选中的 1 条…」的批量确认
        await rpage.waitForFunction(() => !document.querySelector("#lt-message .item"), null, { timeout: 10000 }).catch(() => null);
        let xGate3;
        const xHold3 = new Promise((r) => { xGate3 = r; });
        await rpage.route(`**/api/memories/${xOld.p}`, async (route) => {
          if (route.request().method() !== "GET") { await route.continue(); return; }
          await xHold3; await route.continue();
        });
        const xPb3 = posts.length;
        await rpage.click('button[data-batch="active"]'); // 批量：卡在重取别页那条
        await rpage.click(`button[data-status="active"][data-id="${xSolo.p}"]`); // 单条批准先开框
        await rpage.waitForSelector("#lt-confirm[open]");
        xYield.first = await rpage.textContent("#lt-confirm .lt-confirm-text");
        xGate3(); // 放行批量的重取
        await rpage.waitForTimeout(400);
        xYield.dialogs = await rpage.$$eval("dialog[open]", (d) => d.length);
        xYield.after = await rpage.textContent("#lt-confirm .lt-confirm-text");
        await rpage.click("#lt-confirm [data-ok]");
        await rpage.waitForFunction((id) => !document.querySelector(`button[data-status="active"][data-id="${id}"]`),
          xSolo.p, { timeout: 15000 }).catch(() => null);
        await rpage.waitForTimeout(400);
        const xSent = posts.slice(xPb3);
        xYield.status = xSent.filter((x) => x.url.endsWith("/status"));
        xYield.batch = xSent.filter((x) => x.url === "/api/memories/status-batch").length;
        xYield.reopened = await rpage.$$eval("dialog[open]", (d) => d.length);
        await rpage.unroute(`**/api/memories/${xOld.p}`);
      }
      check("审核页：重取期间单条批准先开了确认框 → 批量让位（仍只有一个框、正文没被改写、确认后只发单条那一次状态请求、不发批量请求）",
        xStill5 && xYield.first !== null && /批准将改写目标/.test(xYield.first) && !/将把选中的/.test(xYield.first)
          && xYield.dialogs === 1 && xYield.after === xYield.first
          && JSON.stringify(xYield.status) === JSON.stringify([{ url: `/api/memories/${xYield.solo}/status`,
            body: { status: "active", expected_target_pinned: false } }])
          && xYield.batch === 0 && xYield.reopened === 0
          && (await api(`/api/memories/${xOld.p}`)).json.status === "pending",
        JSON.stringify(xYield));

      // 不在当前页的选中条目并行重取：两份重取同时在途（串行读时第二份要等第一份
      // 返回才发出）。整页导航清空选择集，从头来：选两条第 1 页的行，再翻到第 2 页
      const xStill9 = (await api(`/api/memories/${xOld.p}`)).json.status === "pending";
      let xPar = { held: -1, first: null, after: null };
      if (xStill9) {
        const xP1 = await mk("审核页 · 并行重取一");
        const xP2 = await mk("审核页 · 并行重取二");
        await openReview([xP1, xP2]);
        await select([xP1, xP2]);
        await turnTo(1, xOld.p); // 第 2 页：两条选中行都不在当前页
        await rpage.waitForFunction(() => !document.querySelector("#lt-message .item"), null, { timeout: 10000 }).catch(() => null);
        const xParHeld = [];
        let xGateP;
        const xHoldP = new Promise((r) => { xGateP = r; });
        const xParRoute = async (route) => {
          if (route.request().method() !== "GET") { await route.continue(); return; }
          xParHeld.push(route);
          await xHoldP; await route.continue();
        };
        await rpage.route(`**/api/memories/${xP1}`, xParRoute);
        await rpage.route(`**/api/memories/${xP2}`, xParRoute);
        await rpage.click('button[data-batch="active"]');
        await xUntil(() => xParHeld.length >= 2);
        await rpage.waitForTimeout(300);
        xPar.held = xParHeld.length;
        xGateP();
        await rpage.waitForSelector("#lt-confirm[open]", { timeout: 8000 }).catch(() => null);
        xPar.first = await rpage.$eval("#lt-confirm[open] .lt-confirm-text", (e) => e.textContent).catch(() => null);
        await rpage.click("#lt-confirm [data-cancel]").catch(() => null); // 取消：选择集留给下一小节（它以整页导航开场）
        xPar.after = await rpage.evaluate(() => ({
          checking: document.querySelectorAll("[data-batch-checking]").length,
          bar: !!document.querySelector("[data-batch-bar]"),
          busy: document.querySelector("[data-batch-bar]")?.getAttribute("aria-busy") ?? null,
        }));
        await rpage.unroute(`**/api/memories/${xP1}`, xParRoute);
        await rpage.unroute(`**/api/memories/${xP2}`, xParRoute);
      }
      check("审核页：不在当前页的选中条目并行重取——两份重取同时在途",
        xStill9 && xPar.held === 2 && /将把选中的 2 条记忆置为启用/.test(xPar.first ?? ""), JSON.stringify(xPar));
      check("审核页：核对结束后批量条的核对指示消失、aria-busy 复位（批量条仍在）",
        xStill9 && xPar.after?.checking === 0 && xPar.after?.bar === true && xPar.after?.busy === null,
        JSON.stringify(xPar.after));

      // 核对期间经翻页新勾选的别页行也补读：第 1 页选甲（普通行）→ 翻到第 2 页
      //（甲成别页行）→ 点批量（重取甲被扣住）→ 在第 2 页勾上置顶行上的提案乙 →
      // 翻回第 1 页 → 放行：乙不在当前页、也没读过 → 补读一次，确认正文按它的
      // 置顶位排除并点名，请求体只有甲。整页导航清空选择集，从头来
      const xStill11 = (await api(`/api/memories/${xOld.p}`)).json.status === "pending";
      let xRr = { routed: false, rereads: -1, text: null, danger: null, post: null, mate: null };
      if (xStill11) {
        const xRMate = await mk("审核页 · 补读的随批普通行");
        xRr.mate = xRMate;
        await openReview([xRMate]);
        await select([xRMate]);
        await turnTo(1, xOld.p); // 第 2 页：甲成别页行，乙在场
        await rpage.waitForFunction(() => !document.querySelector("#lt-message .item"), null, { timeout: 10000 }).catch(() => null);
        const xRMPath = `/api/memories/${xRMate}`;
        let xArmR = true;
        let xGateR;
        const xHoldR = new Promise((r) => { xGateR = r; });
        await rpage.route(`**${xRMPath}`, async (route) => {
          if (route.request().method() !== "GET") { await route.continue(); return; }
          if (xArmR) { xArmR = false; await xHoldR; }
          await route.continue();
        });
        await rpage.click('button[data-batch="active"]');
        await xUntil(() => xArmR === false); // 重取甲已扣住 = 页面处于核对态
        xRr.routed = true;
        await select([xOld.p]); // 第 2 页：核对期间勾上置顶行上的提案
        await turnTo(-1, xRMate); // 翻回第 1 页：选择集 = {甲（当前页）, 乙（别页）}
        gets.length = 0;
        xGateR();
        await rpage.waitForSelector("#lt-confirm[open]", { timeout: 8000 }).catch(() => null);
        xRr.text = await rpage.$eval("#lt-confirm[open] .lt-confirm-text", (e) => e.textContent).catch(() => null); // 没开框时是 null（$eval 不等元素）
        xRr.danger = await rpage.$eval("#lt-confirm[open] [data-ok]", (b) => b.classList.contains("danger")).catch(() => null);
        xRr.rereads = gets.filter((u) => u === `/api/memories/${xOld.p}`).length;
        if (xRr.text) await rpage.click("#lt-confirm [data-ok]");
        await rpage.waitForFunction((id) => !document.querySelector(`button[data-status="active"][data-id="${id}"]`),
          xRMate, { timeout: 15000 }).catch(() => null);
        xRr.post = posts.filter((x) => x.url === "/api/memories/status-batch").at(-1);
        await rpage.unroute(`**${xRMPath}`);
      }
      check("审核页：核对期间翻页后新勾选的别页行也补读——确认正文按它的置顶位排除并点名、请求体只有随批的行",
        xStill11 && xRr.routed && xRr.rereads === 1
          && /将把选中的 1 条记忆置为启用/.test(xRr.text ?? "")
          && (xRr.text ?? "").includes("1 条的目标是置顶行，不随批量批准")
          && (xRr.text ?? "").includes("不随批量的是：审核页 · 跨页置顶目标")
          && xRr.danger === true
          && !!xRr.post && JSON.stringify(xRr.post.body.ids) === JSON.stringify([xRr.mate])
          && (await api(`/api/memories/${xOld.p}`)).json.status === "pending",
        JSON.stringify(xRr));
      // 确认正文点名被排除的行：两条都点名；四条时列前三条并带总数。期望逐字写
      //（编辑类提案行的标题继承目标行；这里的标题都短，截断另有两条）
      const nmA = await mkProposal("审核页 · 点名甲", true);
      const nmB = await mkProposal("审核页 · 点名乙", true);
      const nmMate = await mk("审核页 · 点名随批的普通行");
      await openReview([nmA.p, nmB.p, nmMate]);
      await select([nmA.p, nmB.p, nmMate]);
      await rpage.click('button[data-batch="active"]');
      const nmConf = await peekDialog();
      check("审核页：置顶行上的提案被排除时确认正文点名（两条都点名）",
        nmConf.text.includes("2 条的目标是置顶行，不随批量批准")
          && nmConf.text.includes("不随批量的是：审核页 · 点名甲、审核页 · 点名乙")
          && nmConf.danger === true,
        JSON.stringify(nmConf));
      const nmFour = [];
      for (const n of ["丙", "丁", "戊", "己"]) nmFour.push(await mkProposal(`审核页 · 点名${n}`, true));
      const nmMate4 = await mk("审核页 · 点名四条的随批普通行");
      await openReview([...nmFour.map((x) => x.p), nmMate4]);
      await select([...nmFour.map((x) => x.p), nmMate4]);
      await rpage.click('button[data-batch="active"]');
      const nmConf4 = await peekDialog();
      const nmLine = (nmConf4.text ?? "").split("\n").find((l) => l.startsWith("不随批量的是：")) ?? "";
      check("审核页：被排除的置顶行提案超过三条 → 确认正文列前三条并带总数（「等 4 条」）、第四条不列",
        nmConf4.text.includes("4 条的目标是置顶行，不随批量批准")
          && nmLine === "不随批量的是：审核页 · 点名丙、审核页 · 点名丁、审核页 · 点名戊 等 4 条",
        JSON.stringify({ nmLine }));

      // 点名取行标题：超过 24 字截断并带「…」（编辑类提案行的标题继承目标行）
      const nmLongTitle = "审核页 · 点名超长标题的目标行——这一段用来超过二十四个字的截断线并再多出一些";
      const nmLong = await mkProposal(nmLongTitle, true);
      const nmLongMate = await mk("审核页 · 点名超长标题的随批普通行"); // 只选置顶行上的提案时不出确认框：带一条随批的普通行
      await openReview([nmLong.p, nmLongMate]);
      await select([nmLong.p, nmLongMate]);
      await rpage.click('button[data-batch="active"]');
      const nmConfL = await peekDialog();
      check("审核页：点名取行标题，超过 24 字截断并带「…」",
        nmConfL.text.includes("将把选中的 1 条记忆置为启用") && nmConfL.text.includes("1 条的目标是置顶行，不随批量批准")
          && (nmConfL.text ?? "").split("\n").find((l) => l.startsWith("不随批量的是：")) === "不随批量的是：审核页 · 点名超长标题的目标行——这一段用来超…",
        JSON.stringify(nmConfL));

      // 被排除的置顶行上的提案没有标题（目标行无标题、补丁也不带标题）→ 点名取
      // 正文头（同列表行），同样按 24 字截断；不出「（无题）」。提案行的正文是补丁正文
      const nmNoTitle = await api("/api/memories", { method: "POST",
        body: JSON.stringify({ type: "semantic", title: null, body: "审核页 · 点名无标题目标行的正文", scope: "team:demo" }) });
      if (nmNoTitle.status >= 300) throw new Error("seed failed " + nmNoTitle.status + " " + nmNoTitle.text);
      await approve(nmNoTitle.json.id);
      await patchPin(nmNoTitle.json.id, true);
      const nmNoTitleP = (await api(`/api/memories/${nmNoTitle.json.id}/edit-proposal`, { method: "POST",
        body: JSON.stringify({ body: PROPOSAL_BODY }) })).json.id;
      const nmNoTitleMate = await mk("审核页 · 点名无标题的随批普通行");
      await openReview([nmNoTitleP, nmNoTitleMate]);
      await select([nmNoTitleP, nmNoTitleMate]);
      await rpage.click('button[data-batch="active"]');
      const nmConfN = await peekDialog();
      check("审核页：被排除的置顶行上的提案没有标题 → 点名取正文头并按 24 字截断（不出「无题」）",
        nmConfN.text.includes("将把选中的 1 条记忆置为启用") && nmConfN.text.includes("1 条的目标是置顶行，不随批量批准")
          && (nmConfN.text ?? "").split("\n").find((l) => l.startsWith("不随批量的是：")) === "不随批量的是：审核页批量批准验证的提案修改内容，长度足够通过校…"
          && !nmConfN.text.includes("无题"),
        JSON.stringify(nmConfN));

      // 点名归一空白（多行标题 / 正文不断开点名行）、去首尾空白（正文头路径的
      // headOf 不 trim——补丁正文以空白开头的不罕见）、按码点截断到 24（表情这类
      // 代理对不被切开）；归一去首尾后恰 24 个码点的照全文出、不加省略号（判长是
      // 「多于 24」不是「不少于 24」）。点名顺序同勾选先后
      const nmWsA = await mk("审核页 · 点名多行标题行  \n第二行续写再续一点😀后续内容");
      await approve(nmWsA);
      await patchPin(nmWsA, true);
      const nmWsAP = (await api(`/api/memories/${nmWsA}/edit-proposal`, { method: "POST",
        body: JSON.stringify({ body: PROPOSAL_BODY }) })).json.id;
      const nmWsBT = await api("/api/memories", { method: "POST",
        body: JSON.stringify({ type: "semantic", title: null, body: "审核页 · 点名无标题多行正文的目标行", scope: "team:demo" }) });
      if (nmWsBT.status >= 300) throw new Error("seed failed " + nmWsBT.status + " " + nmWsBT.text);
      await approve(nmWsBT.json.id);
      await patchPin(nmWsBT.json.id, true);
      const nmWsBP = (await api(`/api/memories/${nmWsBT.json.id}/edit-proposal`, { method: "POST",
        body: JSON.stringify({ body: "  审核页 · 归一后不超长的正文头  \n第二行接着写完" }) })).json.id;
      const nmWsMate = await mk("审核页 · 点名归一的随批普通行");
      await openReview([nmWsAP, nmWsBP, nmWsMate]);
      await select([nmWsAP, nmWsBP, nmWsMate]);
      await rpage.click('button[data-batch="active"]');
      const nmConfW = await peekDialog();
      check("审核页：点名归一空白、去首尾空白并按码点截断——多行标题不断开点名行、表情不被切开；归一去首尾后恰 24 个码点的照全文出、不加省略号",
        nmConfW.text.includes("将把选中的 1 条记忆置为启用") && nmConfW.text.includes("2 条的目标是置顶行，不随批量批准")
          && (nmConfW.text ?? "").split("\n").find((l) => l.startsWith("不随批量的是：")) === "不随批量的是：审核页 · 点名多行标题行 第二行续写再续一点😀…、审核页 · 归一后不超长的正文头 第二行接着写完",
        JSON.stringify(nmConfW));

      // 随批的在途提案按类分报：改写与下线各一行、不出「改写或下线」；只有下线类时
      // 只出下线那一行
      const spT1 = await mk("审核页 · 分报的改写目标");
      await approve(spT1);
      const spEdit = (await api(`/api/memories/${spT1}/edit-proposal`, { method: "POST",
        body: JSON.stringify({ body: PROPOSAL_BODY }) })).json.id;
      const spT2 = await mk("审核页 · 分报的下线目标");
      await approve(spT2);
      const spDep = (await api(`/api/memories/${spT2}/deprecate-proposal`, { method: "POST",
        body: JSON.stringify({ reason: "内容过时应废弃" }) })).json.id;
      const spMate = await mk("审核页 · 分报的随批普通行");
      await openReview([spEdit, spDep, spMate]);
      await select([spEdit, spDep, spMate]);
      await rpage.click('button[data-batch="active"]');
      const spConf = await peekDialog();
      check("审核页：随批的同时有改写与下线两类提案 → 两行各报各的数、不出「改写或下线」",
        spConf.text.includes("将把选中的 3 条记忆置为启用")
          && spConf.text.includes("其中 1 条是在途提案——批准会改写目标行")
          && spConf.text.includes("其中 1 条是在途提案——批准会下线目标行")
          && !spConf.text.includes("改写或下线") && spConf.danger === false,
        JSON.stringify(spConf));
      await openReview([spDep]); // 整页导航清空选择集
      await select([spDep]);
      await rpage.click('button[data-batch="active"]');
      const spConf2 = await peekDialog();
      check("审核页：随批的只有下线类提案 → 只出「下线」那一行、不出「改写」",
        spConf2.text.includes("将把选中的 1 条记忆置为启用")
          && spConf2.text.includes("其中 1 条是在途提案——批准会下线目标行")
          && !spConf2.text.includes("改写") && spConf2.danger === false,
        JSON.stringify(spConf2));

      // 批量驳回：不重取不在当前页的选中条目、确认正文报条数、转 danger、请求体
      // 恰为 ids / status / reason（不带「期望未置顶」）；两条都离开待审面。上限按
      // 选择集条数在确认前判（见下一段）。整页导航清空选择集，从头来
      const xStillRej = (await api(`/api/memories/${xOld.p}`)).json.status === "pending";
      let rA = null;
      let rB = null;
      let xRej = { still: xStillRej, gets: -1, first: null, danger: null, responded: null, post: null, st: null };
      if (xStillRej) {
        rA = await mk("审核页 · 批量驳回一");
        rB = await mk("审核页 · 批量驳回二");
        await openReview([rA, rB]);
        await select([rA, rB]);
        await turnTo(1, xOld.p); // 第 2 页：两条选中行都不在当前页
        await rpage.waitForFunction(() => !document.querySelector("#lt-message .item"), null, { timeout: 10000 }).catch(() => null);
        const xRjPb = posts.length;
        gets.length = 0;
        await rpage.click('button[data-batch="archived"]');
        await rpage.waitForSelector("#lt-confirm[open]");
        xRej.first = await rpage.$eval("#lt-confirm[open] .lt-confirm-text", (e) => e.textContent);
        xRej.danger = await rpage.$eval("#lt-confirm[open] [data-ok]", (b) => b.classList.contains("danger"));
        xRej.gets = gets.filter((u) => u === `/api/memories/${rA}` || u === `/api/memories/${rB}`).length;
        // 先注册再点确认：等这次批量请求的应答——两条行的状态要在服务端处理完之后读
        const xRjResp = rpage.waitForResponse(
          (r) => r.request().method() === "POST" && r.url().endsWith("/api/memories/status-batch"), { timeout: 20000 });
        await rpage.click("#lt-confirm [data-ok]");
        xRej.responded = await xRjResp.then(() => true, () => false);
        await rpage.waitForFunction(() => !document.querySelector("#lt-confirm[open]"), null, { timeout: 8000 }).catch(() => null);
        xRej.post = posts.slice(xRjPb).find((x) => x.url === "/api/memories/status-batch") ?? null;
        xRej.st = [(await api(`/api/memories/${rA}`)).json.status, (await api(`/api/memories/${rB}`)).json.status];
        const xRejBack = await mk("审核页 · 批量驳回后的回页锚点"); // 最新 → 第 1 页首位
        await turnTo(-1, xRejBack); // 回第 1 页（下一段的翻页从第 1 页起）
      }
      check("审核页：批量驳回不重取不在当前页的选中条目——确认正文报条数、转 danger，请求体恰为 ids / status / reason（不带「期望未置顶」），两条都离开待审面",
        xRej.still && xRej.gets === 0 && xRej.first === "将把选中的 2 条记忆置为禁用。" && xRej.danger === true
          && !!xRej.post && JSON.stringify(xRej.post.body) === JSON.stringify({ ids: [rA, rB], status: "archived", reason: "review batch" })
          && xRej.responded === true && JSON.stringify(xRej.st) === JSON.stringify(["archived", "archived"]),
        JSON.stringify(xRej));

      // 上限检查在剔除之后：选中 101 条，其中置顶行上的提案被排除后不超限 → 照常
      // 出确认并发出去（检查在剔除之前的话会被「超出单批上限」拦下、不出确认框）。
      // 放在本段最后：确认会把当前页选中的行整批批掉
      const xStill8 = (await api(`/api/memories/${xOld.p}`)).json.status === "pending";
      const xLimNew = await mk("审核页 · 上限检查的页首行"); // 最新 → 第 1 页首位
      let xLimit = { first: null, dialog: false, responded: null, post: null, tips: null, selected: -1 };
      let xRejLim = { off: -1, ready: false, total: -1, shown: false, dialog: false, gets: -1, posts: -1, tips: null };
      let xLimGone = { shown: false, dialog: false, posts: -1, tips: null };
      if (xStill8) {
        await rpage.waitForFunction(() => !document.querySelector("#lt-message .item"), null, { timeout: 10000 }).catch(() => null);
        await turnTo(1, xOld.p);
        // 第 2 页上：置顶行上的提案、一条重取答 404 的普通行、若干条普通行——补到
        //「置顶行上的提案全被剔除后恰剩 101 条」（第 1 页全选里混着前面各段留下的
        // 置顶行上的提案，随批的不足 100）
        const xOff2 = await offPlainOnPage();
        xRejLim.off = xOff2.length;
        const xOnPage = (await api("/api/memories?status=pending&limit=100&offset=0")).json;
        const xNeed = 101 - xOnPage.filter((m) => m.proposal_target_pinned !== true).length;
        xRejLim.ready = xOff2.length >= xNeed + 1;
        xRejLim.total = xOnPage.length + 2 + xNeed;
        if (xRejLim.ready) {
          const [xLimR, ...xLimQs] = xOff2;
          await select([xOld.p, xLimR, ...xLimQs.slice(0, xNeed)]);
          await turnTo(-1, xLimNew);
          await rpage.check("input[data-sel-all]"); // 第 1 页全选（一页 100 行）
          // 批量驳回不重取：确认前按选择集条数判上限 → 报超限、不出确认框、不发请求
          gets.length = 0;
          const xRLPb = posts.length;
          await rpage.click('button[data-batch="archived"]');
          xRejLim.shown = await rpage.waitForFunction(() => /超出单批上限/.test(document.querySelector("#lt-message")?.textContent ?? ""), null, { timeout: 8000 })
            .then(() => true, () => false);
          xRejLim.tips = await rpage.$$eval("#lt-message .item", (els) => els.map((e) => e.textContent.trim()));
          xRejLim.gets = gets.filter((u) => /^\/api\/memories\/[^/?]+$/.test(u)).length;
          await rpage.waitForTimeout(300);
          xRejLim.posts = posts.length - xRLPb;
          xRejLim.dialog = await rpage.waitForSelector("#lt-confirm[open]", { timeout: 3000 }).then(() => true, () => false);
          if (xRejLim.dialog) await rpage.click("#lt-confirm [data-cancel]");
          await rpage.waitForFunction(() => !document.querySelector("#lt-message .item"), null, { timeout: 10000 }).catch(() => null); // 驳回的超限提示散去再读下两条
          // 批量批准：404 那条跳过、置顶行上的提案被剔除后仍剩 101 条 → 超限早退——
          // 不出确认框、不发请求，「已不在」与超限都走提示条
          const xLGPath = `/api/memories/${xLimR}`;
          allow4xx.add(xLGPath); // 有意制造的 404：在「无 4xx-5xx」守卫上放行本路径，用完即撤
          let xArmLG = true;
          await rpage.route(`**${xLGPath}`, async (route) => {
            if (route.request().method() !== "GET" || !xArmLG) { await route.continue(); return; }
            xArmLG = false;
            await route.fulfill({ status: 404, contentType: "application/json", body: JSON.stringify({ error: "memory gone probe" }) });
          });
          const xLGPb = posts.length;
          await rpage.click('button[data-batch="active"]');
          xLimGone.shown = await rpage.waitForFunction(() => document.querySelectorAll("#lt-message .item").length >= 2, null, { timeout: 8000 })
            .then(() => true, () => false);
          xLimGone.tips = await rpage.$$eval("#lt-message .item", (els) => els.map((e) => e.textContent.trim()));
          await rpage.waitForTimeout(300);
          xLimGone.posts = posts.length - xLGPb;
          xLimGone.dialog = await rpage.waitForSelector("#lt-confirm[open]", { timeout: 3000 }).then(() => true, () => false);
          if (xLimGone.dialog) await rpage.click("#lt-confirm [data-cancel]");
          await rpage.unroute(`**${xLGPath}`);
          allow4xx.delete(xLGPath);
          await rpage.waitForFunction(() => !document.querySelector("#lt-message .item"), null, { timeout: 10000 }).catch(() => null);
          await openReview([xLimNew]); // 整页导航清空选择集（下面的原流程从空选择集起）
          await turnTo(1, xOld.p);
        }
        await select([xOld.p]); // 第 2 页：置顶目标的提案
        await turnTo(-1, xLimNew);
        await rpage.check("input[data-sel-all]"); // 第 1 页全选（一页 100 行）
        xLimit.selected = await rpage.$$eval("input[data-sel]:checked", (els) => els.length);
        await rpage.click('button[data-batch="active"]');
        xLimit.dialog = await rpage.waitForSelector("#lt-confirm[open]", { timeout: 8000 }).then(() => true, () => false);
        if (xLimit.dialog) {
          xLimit.first = await rpage.textContent("#lt-confirm .lt-confirm-text");
          const xLimPb = posts.length; // 本段的批量请求从这条起记（请求在发出时就进 posts）
          const xLimResp = rpage.waitForResponse(
            (r) => r.request().method() === "POST" && r.url().endsWith("/api/memories/status-batch"), { timeout: 20000 });
          await rpage.click("#lt-confirm [data-ok]");
          // 等这次批量请求的应答回来——100 条的应答不是常数时间；硬等待会让后面的读数
          // 在本段请求还没发出时取到上一段的请求
          xLimit.responded = await xLimResp.then(() => true, () => false);
          await rpage.waitForTimeout(300); // 应答之后的重读
          xLimit.post = posts.slice(xLimPb).find((x) => x.url === "/api/memories/status-batch") ?? null;
        } else {
          xLimit.tips = await rpage.$$eval("#lt-message .item", (els) => els.map((e) => e.textContent.trim()));
        }
      }
      const xLimN = /将把选中的 (\d+) 条记忆置为启用/.exec(xLimit.first ?? "");
      const xLimSkip = /(\d+) 条的目标是置顶行/.exec(xLimit.first ?? "");
      check("审核页：选中 101 条、剔除置顶行上的提案后不超限 → 照常出确认（第一行条数 + 被排除条数 = 101）、请求体条数 = 第一行条数",
        xStill8 && xLimit.selected === 100 && xLimit.dialog && xLimit.responded === true && !!xLimN && !!xLimSkip
          && Number(xLimN[1]) + Number(xLimSkip[1]) === 101 && Number(xLimN[1]) <= 100
          && !!xLimit.post && xLimit.post.body.ids.length === Number(xLimN[1])
          && !xLimit.post.body.ids.includes(xOld.p)
          && (await api(`/api/memories/${xOld.p}`)).json.status === "pending",
        JSON.stringify(xLimit));
      check("审核页：批量驳回不重取、上限在确认前判——选中百余条（置顶行上的提案全被剔除后恰超限 1 条的那份选择集）点「批量驳回」→ 确认前即报超限、不出确认框、不发请求、不读单条",
        xStill8 && xRejLim.ready && xRejLim.shown
          && (xRejLim.tips ?? []).includes(`选中 ${xRejLim.total} 条超出单批上限 100——请分批处理`)
          && xRejLim.gets === 0 && xRejLim.posts === 0 && xRejLim.dialog === false,
        JSON.stringify(xRejLim));
      check("审核页：重取答 404、置顶行上的提案被剔除后仍超限 → 不出确认框、不发批量请求，「已不在」与超限都走提示条",
        xStill8 && xRejLim.ready && xLimGone.shown && (xLimGone.tips ?? []).length === 2
          && (xLimGone.tips ?? []).includes("1 条选中的行已不在——已跳过")
          && (xLimGone.tips ?? []).includes("选中 101 条超出单批上限 100——请分批处理")
          && xLimGone.dialog === false && xLimGone.posts === 0
          && (await api(`/api/memories/${xOld.p}`)).json.status === "pending",
        JSON.stringify(xLimGone));
```
- [ ] **Step 3: 控制台套件的等待修正**

```javascript
await waitClosed();
    // 保存后的清单与信息条是异步刷新的（refresh → fetchLists → renderAll）：等两边
    // 都出现新团队再读——此前紧跟 waitClosed 读，宿主高负载时偶红
    const teamShown = await page.waitForFunction(() => {
      const item = document.querySelector('.lt-teamlist [data-team="team:platform"]')?.textContent ?? "";
      const info = document.querySelector("#team-info")?.textContent ?? "";
      return item.includes("平台工程") && item.includes("team:platform")
        && info.includes("平台工程") && info.includes("team:platform");
    }, null, { timeout: 10000 }).then(() => true, () => false);
    const listItem = await page.evaluate(() => document.querySelector('.lt-teamlist [data-team="team:platform"]')?.textContent.replace(/\s+/g, " ").trim() ?? "");
    check(
      "新建团队：清单与右侧信息条显示名称 + 代码",
      teamShown && listItem.includes("平台工程") && listItem.includes("team:platform")
        && (await page.textContent("#team-info")).includes("平台工程") && (await page.textContent("#team-info")).includes("team:platform"),
      listItem,
    );
```
- [ ] **Step 4: 在未改的前端上跑红**

Run: `scripts/ui-verify.sh --form dev --suite pages --bin <本工作树缓存>/debug/lingtai`
Expected（五份红证据，各自红在要修的那一点）：首轮套件 × 未改实现 143 / 152（九条红）；自查补的四条里「选择集清空」一条 155 / 156（其余三条的行为已在实现里，红由变异给）；「已不在」改进确认正文一轮 155 / 156；整分支终审修复波次一轮 160 / 163（三条红各自红在要修的那一点——转圈样式与 a11y、批量条标记、点名归一；另四条新断言在未改实现上绿，判别力由变异给）；定向复审尾项一轮 162 / 163（点名一条红在要去的首尾空白上）

- [ ] **Step 5: Commit**（`test: 批 N 十二级测试侧——…`；整分支终审修复的断言是 `test: 批 N 十二级测试侧（四）——…`；定向复审尾项的夹具是 `test: 批 N 十二级测试侧（五）——…`）

---

### Task 3: 前端实现——批量流程重写与文案键

**Files:**
- Modify: `crates/lingtai-server/static/js/review.js`（`headOf`、`state.batchBusy`、批量条模板、`offPageSelected` / `rereadOffPage` / `namesOf`、`batchSetStatus`；`batchSeq` 删除）
- Modify: `crates/lingtai-server/static/js/i18n.js`（两语七个键；`rev.batch.proposal.tip` 删除）
- Modify: `crates/lingtai-server/static/css/app.css`（`.spin` 基础规则 + 尺寸各自给）

- [ ] **Step 1: 实现——行标题共用函数与核对态字段**

```javascript
// 行标题（列表格与批量确认的点名共用）：缺标题取正文头，再没有出「无题」
const headOf = (m) => m.title?.trim() || (m.body ?? "").slice(0, 46) || t("rev.untitled");
```
```javascript
  // 批量流程核对选中条目的期间（重取不在当前页的选中条目）：两个批量按钮
  // 禁用，批量入口单飞
  batchBusy: false,
```
- [ ] **Step 2: 实现——批量条模板（核对期间两个按钮禁用、批量条显示核对中并带 `role="status"` / `aria-busy`）与转圈样式**

```javascript
  <div data-batch-bar${state.batchBusy ? ' aria-busy="true"' : ""} style="display:flex; justify-content:flex-end; align-items:center; gap:8px; padding:8px 16px; border-top:1px solid rgba(128,128,128,.15)">
    <span class="text-body-3">${t("rev.batch.selected", { n: state.selected.size })}</span>
    ${state.batchBusy ? `<span class="text-body-3" data-batch-checking role="status"><span class="spin"></span> ${t("rev.batch.checking")}</span>` : ""}
    <button class="lt-btn sm primary" data-batch="active" ${state.selected.size && !state.batchBusy ? "" : "disabled"}>${t("rev.batch.approve")}</button>
    <button class="lt-btn sm danger" data-batch="archived" ${state.selected.size && !state.batchBusy ? "" : "disabled"}>${t("rev.batch.archive")}</button>
```
```css
/* 行内转圈：边框与动画共用一套（按钮里、审核页批量条的核对指示里），尺寸与排布各自给 */
.spin {
  border-radius: 50%;
  border: 2px solid currentColor; border-top-color: transparent;
  animation: antspin .8s linear infinite;
}
.lt-btn .spin { width: 13px; height: 13px; }
[data-batch-checking] .spin { display: inline-block; vertical-align: -2px; width: 11px; height: 11px; }
```
- [ ] **Step 3: 实现——三个辅助函数**

```javascript
// 不在当前页行里、也还没重取到的选中条目（选择集跨页保留）
function offPageSelected(rows) {
  const onPage = new Set(state.pending.rows.map((m) => m.id));
  return [...state.selected].filter((id) => !onPage.has(id) && !rows.has(id));
}

// 批量前重取不在当前页的选中条目：并行读，读到的行按 id 回表。404 = 行已不在
//（读接口「不存在 404；403 只对在场条目出」）——从选择集里清掉、计入 gone 后跳过：
// 别页的行已不在待审面就渲染不出它的勾选框，留着会让每次批量都读失败，直到整页
// 刷新。其它失败抛出，由调用方整批不发（状态未知的行不进批量）。读完按当时的
// 选择集再算一遍没读过的别页选中条目，直到没有——核对期间新勾选的别页行补读；
// 每一轮要么读到一个行、要么移出一个行、要么抛出，必然收敛。
async function rereadOffPage() {
  const rows = new Map();
  let gone = 0;
  for (let todo = offPageSelected(rows); todo.length; todo = offPageSelected(rows)) {
    const got = await Promise.all(todo.map((id) =>
      api(`/api/memories/${encodeURIComponent(id)}`).then((m) => [id, m], (e) => [id, e])));
    for (const [id, r] of got) {
      if (!(r instanceof Error)) rows.set(id, r);
      else if (r.status === 404) {
        state.selected.delete(id);
        gone++;
      } else throw r;
    }
  }
  return { rows, gone };
}

// 确认正文里点名用：行标题归一空白并去首尾后超过 24 个码点截断（按码点——不切开
// 表情这类代理对；归一——多行标题 / 正文不断开点名行，正文头不以空白起止）；最多
// 列三条，多了带总数。顺序同请求体的条目顺序（勾选的先后）。items = 被点名的那几行
function namesOf(items) {
  const names = items.slice(0, 3).map((m) => {
    const cps = [...headOf(m).replace(/\s+/g, " ").trim()];
    return cps.length > 24 ? `${cps.slice(0, 24).join("")}…` : cps.join("");
  });
  return items.length > 3
    ? t("rev.batch.pinned.more", { titles: names.join(t("rev.batch.pinned.sep")), n: items.length })
    : names.join(t("rev.batch.pinned.sep"));
}
```
- [ ] **Step 4: 实现——批量函数**（「确认之后」的 25 行逐字保留）

```javascript
// pending 段批量批准/驳回（M101 C2）：status-batch 恒 200 语义——
// 部分失败逐条上报（fail 计数 + 前若干条 error 文案）；单批上限 100 数的是
// 实际发出的条数（批准时在剔除之后判）。
async function batchSetStatus(status) {
  if (!state.selected.size || state.batchBusy) return; // 核对期间单飞
  const conf = status === "active"
    ? { title: t("rev.batch.approve.title"), body: "", okText: t("rev.batch.approve.ok") }
    : { title: t("rev.batch.archive.title"), body: t("rev.batch.archive.body", { n: state.selected.size }), danger: true, okText: t("rev.batch.archive.ok") };
  let ids;
  let expected;
  if (status === "active") {
    // 批准时的在途提案（详情页同口径的知情确认，批量的形态）：目标置顶的不随
    // 批量——置顶行上的提案恒留人审，逐条点行内「批准」或打开详情页裁决；其余
    // 随批量并声明「确认时目标未置顶」，确认期间目标被置顶的由服务端逐条答 stale。
    // 不在当前页的选中条目批量前重取后再判（当前页的行用加载时的置顶位）；
    // 核对期间两个批量按钮禁用
    state.batchBusy = true;
    let rows;
    let gone;
    try {
      render();
      ({ rows, gone } = await rereadOffPage());
    } catch {
      message(t("rev.batch.reread.fail"), false);
      return;
    } finally {
      state.batchBusy = false;
      render();
    }
    // 已有弹框开着（重取期间别的流程到了确认）：这份让位
    if (document.querySelector("dialog[open]")) return;
    // 重取答 404 的行已跳过：出确认框时写进正文（提示条在模态遮罩之下、2.8 秒
    // 即散，传不到）；不出确认框的早退路径走提示条
    const goneTip = () => {
      if (gone) message(t("rev.batch.gone", { n: gone }), false);
    };
    ids = [...state.selected]; // 以重取完成后的选择集为准（核对期间取消勾选的不进批量）
    if (!ids.length) { goneTip(); return; } // 核对期间选中的行都没了：没有要发的，不出确认框
    const byId = new Map(state.pending.rows.map((m) => [m.id, m]));
    for (const m of rows.values()) byId.set(m.id, m);
    // 状态未知的行（当前页行与重取到的行都对不上）不当普通行发：整批不发
    if (ids.some((id) => !byId.has(id))) {
      message(t("rev.batch.reread.fail"), false);
      return;
    }
    const props = ids.map((id) => byId.get(id)).filter(isLiveProposal);
    const pinnedProps = props.filter((m) => m.proposal_target_pinned === true);
    if (pinnedProps.length) {
      const skip = new Set(pinnedProps.map((m) => m.id));
      ids = ids.filter((id) => !skip.has(id));
      if (!ids.length) {
        goneTip();
        message(t("rev.batch.pinned.skip", { n: pinnedProps.length }), false);
        return;
      }
    }
    if (ids.length > 100) {
      goneTip();
      message(t("rev.batch.toomany", { n: ids.length }));
      return;
    }
    conf.body = t("rev.batch.approve.body", { n: ids.length }); // 第一行报实际发出的条数（被排除的不计）
    if (gone) conf.body += `\n${t("rev.batch.gone", { n: gone })}`; // 跳过的行紧跟第一行
    // 随批的在途提案按类分报——改写与下线轻重不同，各报一行，没有的那类不出
    const sent = new Set(ids);
    const batchProps = props.filter((m) => sent.has(m.id));
    const edits = batchProps.filter((m) => m.proposal_kind !== "deprecate").length;
    const retires = batchProps.length - edits;
    if (edits) conf.body += `\n${t("rev.batch.proposal.edit", { n: edits })}`;
    if (retires) conf.body += `\n${t("rev.batch.proposal.deprecate", { n: retires })}`;
    if (pinnedProps.length) {
      // 被排除的条数一行、点名一行（最多三条，多了带总数）
      conf.body += `\n${t("rev.batch.pinned.skip", { n: pinnedProps.length })}`;
      conf.body += `\n${t("rev.batch.pinned.names", { titles: namesOf(pinnedProps) })}`;
      conf.danger = true;
    }
    if (batchProps.length) expected = { expected_target_pinned: false };
  } else {
    ids = [...state.selected];
    if (ids.length > 100) {
      message(t("rev.batch.toomany", { n: ids.length }));
      return;
    }
  }
  if (!(await confirmAction(conf))) return;
  await guard(async () => {
    const r = await api("/api/memories/status-batch", {
      method: "POST",
      body: JSON.stringify({ ids, status, reason: "review batch", ...expected }),
    });
    // stale 单独报（目标置顶态与加载时不符、未批准——重读后逐条裁决），不计进
    // 通用失败；其余失败照旧逐条上报
    const fails = (r.results ?? []).filter((x) => !x.ok);
    const stale = fails.filter((x) => x.code === "stale");
    const rest = fails.filter((x) => x.code !== "stale");
    if (stale.length) message(t("rev.batch.stale", { n: stale.length }), false);
    if (rest.length) {
      message(t("rev.batch.fail", {
        ok: ids.length - fails.length,
        fail: rest.length,
        first: rest[0]?.error ?? "",
      }), false); // 失败提示用错误样式（此前落在成功样式上）
    } else if (ids.length > fails.length) {
      // 有条目 stale 时成功条目照样报数（stale 已单独提示、不计进失败）
      message(t("rev.batch.done", { n: ids.length - fails.length }));
    }
    state.selected.clear();
    await reload();
  });
}
```
- [ ] **Step 5: 实现——文案键两语**

```javascript
  "rev.batch.proposal.edit": "其中 {n} 条是在途提案——批准会改写目标行",
  "rev.batch.proposal.deprecate": "其中 {n} 条是在途提案——批准会下线目标行",
  "rev.batch.pinned.names": "不随批量的是：{titles}",
  "rev.batch.pinned.more": "{titles} 等 {n} 条",
  "rev.batch.pinned.sep": "、",
  "rev.batch.gone": "{n} 条选中的行已不在——已跳过",
  "rev.batch.checking": "正在核对选中的行…",
  "rev.batch.proposal.edit": "{n} of them are open proposals — approving rewrites their target rows",
  "rev.batch.proposal.deprecate": "{n} of them are open proposals — approving retires their target rows",
  "rev.batch.pinned.names": "Kept out of the batch: {titles}",
  "rev.batch.pinned.more": "{titles} ({n} in total)",
  "rev.batch.pinned.sep": ", ",
  "rev.batch.gone": "{n} selected rows no longer exist — skipped",
  "rev.batch.checking": "Checking the selected rows…",
```
- [ ] **Step 6: 跑绿**

Run: 同 Task 2 Step 3
Expected: `== 163/163 passed ==`（连跑三遍）

- [ ] **Step 7: 静态守卫与 lint**

Run: `cargo test -p lingtai-server --test static_ui`；`cargo fmt --all -- --check`；`cargo clippy -p lingtai-server --all-targets -- -D warnings`
Expected: `42 passed`；无差异；rc 0

- [ ] **Step 8: Commit**（`feat: 批 N 十二级实现——…`；自查补的守卫与「已不在」改进正文是 `fix: 批 N 十二级实现（二）——…`；整分支终审修复是 `fix: 批 N 十二级实现（四）——…`；定向复审尾项是 `fix: 批 N 十二级实现（五）——…`）

---

### Task 4: 门与变异（读数由脚本从落盘文件读出；口径与逐条表见规格 §六）

- [ ] **Step 1: 变异核验**——52 条（前端 48 单变异 + 组合 1、服务端 3）：51 killed、1 预期存活（`F2`——入口早退去掉，按钮禁用兜住）；每条 killed 的杀点都对着它的目标断言（`mut_expect.py` 交叉断言）
- [ ] **Step 2: 浏览器级全套（两形态三套件，`--build`）**——751 / 751（261 秒；源码·页面套件 163、源码·OAuth 授权流套件 59、源码·管理控制台套件 153、发布·沙箱自检 1、发布·页面套件 163、发布·OAuth 授权流套件 59、发布·管理控制台套件 153）
- [ ] **Step 3: 全量门**——ALL PASS，2511 / 0 / 101（750 秒；四段 663 + 39 + 46 + 1；起跑瞬间宿主 load1 读数 5.19）
- [ ] **Step 4: accept-m3**——ALL PASS（17 秒）
- [ ] **Step 5: 审查链**——控制者自查（任务审查之前）量出四处「写了没守」与一处实现缺口 → 测试 `6d6eb5fa` + 实现 `d042017b`；任务审查（sonnet，只读）规格符合 ✅、质量 ✅（0 Critical / 2 Important / 4 Minor）→ 测试 `5ded62d4` + 实现 `efe36e42` 与规格订正；整分支终审（opus，只读）可以合并但还有一波（0 Critical / 3 Important / 11 Minor；独立推演 25 个情形，未找到发错请求 / 置顶行提案随批应用 / 核对态卡死的可达路径）→ 修复波次：测试 `1acbc2e9` + 实现 `15dd57aa` + 文档（一）`368c3a62`，M-3 / M-5 / M-6 / M-11 记规格；定向复审（opus，只读）可以收口（0 Critical / 0 Important / 6 Minor）——终审 14 条的处置逐条核过没有走样、实现侧三处改动没有引入可达缺陷、七条新断言的期望全部逐字或由夹具独立推得，修复 diff 里没有量出 Important → 复审尾项（控制者内联、不另派复审——证据是 TDD 与变异）：测试 `ead058f89` + 实现 `23d925f1`。复审尾项改了实现：此前在 `15dd57aa` 上预演的变异批、在 `efe36e42` 上读的三道门全部作废，终轮变异与三道门在 `23d925f1` 上整批重跑。

---

### Task 5: 文档

**Files:**
- Modify: `docs/api.md`、`docs/api.zh-CN.md`——跨页重取 / 404 / 上限各句加「批量批准」限定与「出确认框时」；工作台组 review 句加批量驳回不重取、上限在确认前判。
- Modify: `docs/architecture.md`、`docs/architecture.zh-CN.md`——已知边界补「提示条压在开着的模态之下」与「审核页批量批准的三个既有边界」（提交期间无进行态 / 重取走响读 / 重取无超时）。
- Modify: `docs/specs/2026-12-20-review-approve-pinned-precondition.md`——上一批规格五处退役 / 落地标注（逐条重取与连点让位由本批取代）。
- Modify: `docs/milestones.md`、`docs/milestones.zh-CN.md`——本批新行（读数由脚本从落盘文件读出）。
- Modify: `docs/testing.md`、`docs/testing.zh-CN.md`——全量标准校准句与页面套件清单句。
- Modify: `docs/specs/README.md`——索引行。
- Modify: 规格 `docs/specs/2026-12-21-review-batch-edges.md` §四（按实际断言清单订正）、§六（门与审查链，由 `spec_sec6.py` 生成）与 §七（后续账）；本实施计划由 `plan_gen.py` 按盘上代码与最终读数重新生成。

- [ ] **Step 1: 逐处对码后改写**（现文落笔前核过；读数不手抄）
- [ ] **Step 2: Commit**

```bash
git add docs/
git commit -m "docs: 批 N 十二级收口——门与审查链进规格 §六，里程碑、测试校准与规格索引随动，实施计划按最终读数生成"
```

---

## 自检（落笔时）

- 规格覆盖：§二 第 1–7 条 → Task 3（1、2、3、4、5）、Task 1（6）、Task 2 的控制台段（7）；§四 的每条断言 → Task 2 Step 2 的代码块（夹具辅助在 Step 1）。
- 占位扫描：没有占位符；代码块均从工作树盘上逐字抽取（生成器 `plan_gen.py`）。
- 一致性：文案键七处两语、DOM 钩子（`data-batch-checking` / `data-batch-bar` / `role="status"`），Task 2 引用的与 Task 3 产出的一致；`app.css` 的转圈规则与模板里的 `span.spin` 对得上。
