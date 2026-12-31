// 管理控制台套件：标准弹框 / 范围标签 / 记忆写入面 / 团队与项目 / 订阅 /
// 审计 / 导出 / 系统设置——对真实 serve 的浏览器级行为断言。
// 每条 check 都是一句行为断言——改页面前先读懂它锁的是什么。
const http = require("node:http");
const path = require("node:path");

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

/** 弹框形态快照：尺寸 / 标题 / 关闭按钮 / 底栏按钮序与对齐。 */
const dialogShape = (page, sel) =>
  page.evaluate((s) => {
    const dlg = document.querySelector(s);
    if (!dlg) return null;
    const r = dlg.getBoundingClientRect();
    const foot = dlg.querySelector(".lt-modal-foot");
    const close = dlg.querySelector(".lt-modal-close");
    const head = dlg.querySelector(".lt-modal-head");
    return {
      width: Math.round(r.width),
      title: head?.querySelector(".lt-modal-title")?.textContent.trim() ?? "",
      headIcon: !!head?.querySelector(".icon"),
      closeVisible: !!close && close.getBoundingClientRect().width > 0,
      closeRightInset: close ? Math.round(r.right - close.getBoundingClientRect().right) : null,
      footAlign: foot ? getComputedStyle(foot).justifyContent : "",
      buttons: foot ? [...foot.querySelectorAll("button")].map((b) => b.textContent.trim()) : [],
    };
  }, sel);

module.exports = async (ctx) => {
  const { browser, base, boot, shots, check, newPage, api, codeLoginUrl, allow4xx, drain, until, holdNext, failNext, failGets, waitBanner, snapScript, through401, scene } = ctx;

  /** 登录后的页面：?code= 换 cookie（#20），再等指定元素出现。落地页一出来先等它的请求落定再导航走——建文档时并行发出的读（身份探测、
   *  角标）还在途就被导航中止，会记成 reqfail；等不到上限也照常往下走。 */
  const openApp = async (key, url, waitSel) => {
    const page = await newPage(browser, key);
    await page.goto(base + (await codeLoginUrl("root")));
    await page.waitForSelector(".lt-sider nav");
    await drain(page);
    await page.goto(base + url);
    if (waitSel) await page.waitForSelector(waitSel, { timeout: 15000 });
    return page;
  };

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
    await page.goto(base + (await codeLoginUrl("root")));
    await page.waitForSelector(".lt-sider nav");
    await page.goto(base + `/app/memories/detail?id=${id}`);
    return page;
  };

  // ---- A. 标准弹框（用户页：新建 / 行内校验 / 重名 / 密钥 / 确认） ----
  await scene("console-modal", [], async () => {
    const page = await openApp("console-modal", "/app/users", "#btn-new");
    let userPosts = 0;
    page.on("request", (r) => {
      if (r.method() === "POST" && new URL(r.url()).pathname === "/api/users") userPosts += 1;
    });

    // 形态：标题左上无图标、关闭按钮右上、底栏右对齐、按钮「关闭 / 保存」
    await page.click("#btn-new");
    await page.waitForSelector("#lt-modal-form[open]");
    const s = await dialogShape(page, "#lt-modal-form");
    check(
      "标准弹框：宽 520、标题在左上且无标题图标",
      s?.width === 520 && s.title === "新建用户" && !s.headIcon,
      JSON.stringify(s),
    );
    check(
      "标准弹框：右上角有可见的关闭按钮",
      !!s?.closeVisible && s.closeRightInset >= 0 && s.closeRightInset <= 32,
      JSON.stringify(s),
    );
    check(
      "标准弹框：底栏右对齐、按钮依次为「关闭 / 保存」",
      s?.footAlign === "flex-end" && s.buttons.join("|") === "关闭|保存",
      s ? s.buttons.join(" | ") : "no dialog",
    );
    // 姓名必填：带必填星号；只填用户名提交 → 字段下行内报错、不发请求
    const required = await page.evaluate(() => {
      const f = document.querySelector('#lt-modal-form [data-field="display_name"]');
      return {
        marked: !!f?.querySelector("label .req"),
        singleColumn: (() => {
          const a = f?.getBoundingClientRect();
          const b = document.querySelector('#lt-modal-form [data-field="username"]')?.getBoundingClientRect();
          return !!a && !!b && Math.abs(a.width - b.width) < 1 && a.top > b.bottom;
        })(),
      };
    });
    check("新建用户：姓名必填（星号标记）且表单单列排布", required.marked && required.singleColumn, JSON.stringify(required));
    await page.fill('#lt-modal-form [name="username"]', "carol");
    await page.click("#modal-ok");
    await sleep(200);
    const err = await page.evaluate(() => {
      const f = document.querySelector('#lt-modal-form [data-field="display_name"]');
      const e = f?.querySelector(".lt-field-error");
      return {
        shown: !!e && e.getBoundingClientRect().height > 0,
        text: e?.textContent.trim() ?? "",
        stillOpen: !!document.querySelector("#lt-modal-form[open]"),
      };
    });
    check(
      "新建用户：姓名留空提交 → 字段行内报错、弹框不关、不发请求",
      err.shown && /姓名/.test(err.text) && err.stillOpen && userPosts === 0,
      JSON.stringify(err) + ` posts=${userPosts}`,
    );
    await page.screenshot({ path: path.join(shots, "console-user-modal-error.png") });
    // 补全姓名 → 保存成功 → 令牌一次可见弹框（同一套标准壳）
    await page.fill('#lt-modal-form [name="display_name"]', "卡罗尔");
    await page.click("#modal-ok");
    await page.waitForSelector("#lt-secret[open]", { timeout: 10000 });
    check("新建用户：补全姓名后保存 → 进入令牌一次可见弹框", userPosts === 1, `posts=${userPosts}`);
    const sec = await dialogShape(page, "#lt-secret");
    check("令牌弹框：同一套标准壳（右上关闭按钮在位）", !!sec?.closeVisible && sec.headIcon === false, JSON.stringify(sec));
    // 模态开着时点模态里的按钮出提示条（复制 → 「已复制」/ 复制失败）：提示条宿主挂在开着的模态下、仍按视口定位（顶 12px、水平居中）、
    // 中心点的命中是提示条自己而不是遮罩；关掉模态后宿主挪回 body（修前宿主挂在 body 下——被 top layer 的遮罩压暗，中心点命中落到
    // <dialog> 上）。提示 2.8 秒后自撤，入场动画 0.25 秒——等动画走完再量
    await page.click("#secret-copy");
    await page.waitForSelector("#lt-message .item", { timeout: 8000 });
    await page.waitForTimeout(400);
    const toast = await page.evaluate(() => {
      const host = document.getElementById("lt-message");
      const item = host?.querySelector(".item");
      const dlg = document.querySelector("dialog[open]");
      const r = item?.getBoundingClientRect();
      const hit = r ? document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2) : null;
      return {
        hostInDialog: !!dlg && host?.parentElement === dlg, dialog: dlg?.id ?? null,
        top: r?.top ?? null, cx: r ? r.x + r.width / 2 : null, vw: innerWidth,
        hit: hit ? `${hit.tagName.toLowerCase()}${hit.id ? "#" + hit.id : ""}` : null,
        hitInItem: !!hit && item.contains(hit), text: item?.textContent.trim() ?? null,
      };
    });
    await page.click("#lt-secret .lt-modal-close");
    await page.waitForFunction(() => !document.querySelector("#lt-secret[open]"));
    // dialog 的 close 事件是排队派发的：等宿主挪回 body（限时 → false，落在断言上）
    const hostBack = await page.waitForFunction(() => document.getElementById("lt-message")?.parentElement === document.body, null, { timeout: 3000 })
      .then(() => true, () => false);
    check("提示条在开着的模态里：令牌弹框里点「复制」出提示条 → 宿主挂在开着的模态下、仍按视口定位（顶 12px、水平居中）、中心点的命中是提示条自己而不是遮罩；关掉弹框后宿主挪回 body",
      toast.hostInDialog && toast.dialog === "lt-secret" && Math.abs(toast.top - 12) <= 1 && Math.abs(toast.cx - toast.vw / 2) <= 1 && toast.hitInItem && hostBack,
      JSON.stringify({ ...toast, hostBack }));
    const carol = (await api("/api/users")).json.find((u) => u.username === "carol");
    check("新建用户：落库姓名与提交一致", carol?.display_name === "卡罗尔", JSON.stringify(carol));
    // 列表显示姓名、无姓名回落用户名
    const nameCell = await page.evaluate(() => {
      const row = document.querySelector('tr[data-x="carol"]');
      return row?.children[1]?.textContent.trim() ?? "";
    });
    check("用户清单：显示姓名", nameCell === "卡罗尔", nameCell);

    // 重名：行内报在用户名字段下、弹框不关（服务端唯一性约束的界面呈现）
    allow4xx.add("/api/users");
    await page.click("#btn-new");
    await page.waitForSelector("#lt-modal-form[open]");
    await page.fill('#lt-modal-form [name="username"]', "carol");
    await page.fill('#lt-modal-form [name="display_name"]', "重名");
    await page.click("#modal-ok");
    await page.waitForFunction(() => {
      const e = document.querySelector('#lt-modal-form [data-field="username"] .lt-field-error');
      return e && e.getBoundingClientRect().height > 0;
    });
    const dup = await page.evaluate(() => ({
      text: document.querySelector('#lt-modal-form [data-field="username"] .lt-field-error')?.textContent.trim() ?? "",
      open: !!document.querySelector("#lt-modal-form[open]"),
    }));
    allow4xx.delete("/api/users");
    check("新建用户：重名 → 用户名字段行内报错、弹框不关", /已存在/.test(dup.text) && dup.open, JSON.stringify(dup));
    // 右上关闭按钮 = 放弃（不落库）；Esc 同义
    await page.click("#lt-modal-form .lt-modal-close");
    await page.waitForFunction(() => !document.querySelector("#lt-modal-form[open]"));
    await page.click("#btn-new");
    await page.waitForSelector("#lt-modal-form[open]");
    await page.keyboard.press("Escape");
    await page.waitForFunction(() => !document.querySelector("#lt-modal-form[open]"));
    check("标准弹框：关闭按钮与 Esc 都能收起弹框", true);

    // 确认框：取消 / 确定；上次「确定」之后重开再按 Esc 不得被当成确认
    for (const u of ["dave", "erin"]) {
      const r = await api("/api/users", {
        method: "POST",
        body: JSON.stringify({ username: u, is_admin: false, display_name: `姓名${u}` }),
      });
      if (r.status >= 300) throw new Error("seed user failed " + r.status + " " + r.text);
    }
    await page.goto(base + "/app/users/detail?username=dave");
    await page.waitForSelector("#btn-delete");
    await page.click("#btn-delete");
    await page.waitForSelector("#lt-confirm[open]");
    const cf = await dialogShape(page, "#lt-confirm");
    check(
      "确认框：图标 + 标题、底栏「取消 + 具体动词」右对齐",
      // 危险操作的确认键用具体动词（删除），不用泛化的「确定」
      cf?.headIcon === true && cf.buttons.length === 2 && cf.buttons[0] === "取消" && cf.buttons[1] === "删除"
        && cf.footAlign === "flex-end",
      JSON.stringify(cf),
    );
    await page.screenshot({ path: path.join(shots, "console-confirm.png") });
    await page.click("#lt-confirm [data-cancel]");
    await page.waitForFunction(() => !document.querySelector("#lt-confirm[open]"));
    check("确认框：取消 → 不执行", (await api("/api/users")).json.some((u) => u.username === "dave"));
    await page.click("#btn-delete");
    await page.waitForSelector("#lt-confirm[open]");
    await page.click("#lt-confirm [data-ok]");
    await page.waitForFunction(() => location.pathname === "/app/users", null, { timeout: 10000 });
    check("确认框：确定 → 用户已删除", !(await api("/api/users")).json.some((u) => u.username === "dave"));

    await page.goto(base + "/app/users/detail?username=erin");
    await page.waitForSelector("#btn-delete");
    await page.click("#btn-delete");
    await page.waitForSelector("#lt-confirm[open]");
    await page.keyboard.press("Escape");
    await page.waitForFunction(() => !document.querySelector("#lt-confirm[open]"));
    await sleep(400);
    check(
      "确认框：上一次点过「确定」后，重开按 Esc 仍是取消（不误删）",
      (await api("/api/users")).json.some((u) => u.username === "erin"),
    );

    // 删除用户的 DELETE 在途期间「删除用户」按钮进 busy：disabled、文案含「执行中」；程序再点（按钮原样点）
    // 不开第二份确认框、只发一次 DELETE；放行后跳回用户清单、用户已删
    {
      const delUser = "ivan";
      const seeded = await api("/api/users", {
        method: "POST", body: JSON.stringify({ username: delUser, is_admin: false, display_name: "姓名ivan" }),
      });
      if (seeded.status >= 300) throw new Error("seed user failed " + seeded.status + " " + seeded.text);
      const delPath = `/api/users/${delUser}`;
      let delGate;
      const delHold = new Promise((r) => { delGate = r; });
      const delHeld = [];
      const delHandler = async (route) => {
        if (route.request().method() !== "DELETE") return route.continue();
        delHeld.push(route);
        await delHold; await route.continue();
      };
      let delDeletes = 0;
      const countDel = (r) => { if (r.method() === "DELETE" && new URL(r.url()).pathname === delPath) delDeletes += 1; };
      page.on("request", countDel);
      await page.route(`**${delPath}`, delHandler);
      await page.goto(base + `/app/users/detail?username=${delUser}`);
      await page.waitForSelector("#btn-delete");
      await page.click("#btn-delete");
      await page.waitForSelector("#lt-confirm[open]");
      await page.click("#lt-confirm [data-ok]");
      const delHeldOk = await until(() => delHeld.length >= 1);
      const delDuring = await page.$eval("#btn-delete", (b) => ({ disabled: b.disabled, text: b.textContent.trim() }));
      await page.evaluate(() => document.querySelector("#btn-delete")?.click()); // 按钮原样点（禁用的按钮点不动）
      await sleep(300);
      const delAfterClick = { deletes: delDeletes, held: delHeld.length, dialogs: await page.$$eval("dialog[open]", (d) => d.length) };
      if (delAfterClick.dialogs > 0) { // 红 / 变异阶段多出来的确认框：取消，不挡后面的流程
        await page.evaluate(() => { document.querySelectorAll("#lt-confirm [data-cancel]").forEach((b) => b.click()); });
        await page.waitForFunction(() => !document.querySelector("#lt-confirm[open]"));
      }
      delGate();
      const delLeft = await page.waitForFunction(() => location.pathname === "/app/users", null, { timeout: 10000 }).then(() => true, () => false);
      page.off("request", countDel);
      await page.unroute(`**${delPath}`, delHandler);
      await api(delPath, { method: "DELETE" }); // 夹具收尾：红阶段没删成也不留给后面的场景
      check("删除用户：DELETE 在途期间「删除用户」按钮进 busy——disabled、文案含「执行中」；程序再点不开第二份确认框、只发一次 DELETE；放行后跳回用户清单、用户已删",
        delHeldOk && delDuring.disabled === true && delDuring.text.includes("执行中")
          && delAfterClick.deletes === 1 && delAfterClick.held === 1 && delAfterClick.dialogs === 0
          && delLeft && !(await api("/api/users")).json.some((u) => u.username === delUser),
        JSON.stringify({ delHeldOk, delDuring, delAfterClick, delLeft }));
    }
    await page.context().close();
  });
  // ---- B. 范围友好显示：线值 personal:x / team:x / project:x 一律显示
  // 「个人：姓名」「团队：名称」「项目：名称」，线值进悬停提示与详情 code 位 ----
  await scene("console-scope", [], async () => {
    // 建数据：带名称的团队与项目 + 三个范围各一条记忆 + 带姓名的用户
    for (const [path, body] of [
      ["/api/teams", { code: "demo", name: "演示团队" }],
      ["/api/projects", { code: "portal", name: "门户项目", teams: ["team:demo"] }],
    ]) {
      const r = await api(path, { method: "POST", body: JSON.stringify(body) });
      if (r.status >= 300) throw new Error(`seed ${path} failed ${r.status} ${r.text}`);
    }
    const mk = async (title, scope) => {
      const r = await api("/api/memories", {
        method: "POST",
        body: JSON.stringify({ type: "semantic", title, body: `${title} 的正文，用于范围标签验证。`, scope }),
      });
      if (r.status >= 300) throw new Error("seed memory failed " + r.status + " " + r.text);
      return r.json.id;
    };
    const teamMem = await mk("团队记忆", "team:demo");
    await mk("个人记忆", "personal:default");

    const page = await openApp("console-scope", "/app/memories", "#filter-form");
    // 纯函数矩阵：名称表 = 服务端 meta（按可见范围解析）+ 页面自报的用户清单
    const pure = await page.evaluate(async () => {
      const s = await import("/static/js/scope.js");
      await s.loadScopeNames();
      s.rememberUsers([{ username: "carol", display_name: "卡罗尔" }]);
      return {
        list: [
          "personal:default", "personal:carol", "personal:eric", "team:demo", "project:portal",
          "team:eng", "team:*", "project:*", "weird", "",
        ].map((x) => [x, s.scopeLabel(x)]),
        html: s.scopeHtml("team:demo"),
      };
    });
    check(
      "范围标签：各类线值的人读名称",
      JSON.stringify(pure.list) === JSON.stringify([
        ["personal:default", "个人：默认账号"],
        ["personal:carol", "个人：卡罗尔"],
        ["personal:eric", "个人：eric"],
        ["team:demo", "团队：演示团队"],
        ["project:portal", "项目：门户项目"],
        ["team:eng", "团队：eng"],
        ["team:*", "团队（全部）"],
        ["project:*", "项目（全部）"],
        ["weird", "weird"],
        ["", ""],
      ]),
      JSON.stringify(pure.list),
    );
    check(
      "范围标签：标记带类型色、名称转义、线值进悬停提示",
      /class="lt-scope k-team"/.test(pure.html) && /title="team:demo"/.test(pure.html) && pure.html.includes("演示团队"),
      pure.html,
    );
    // 记忆库页：筛选下拉与表格列都走友好标签
    const opts = await page.evaluate(() =>
      [...document.querySelectorAll('#filter-form select[name="scope"] option')]
        .map((o) => [o.value, o.textContent.trim()]));
    check(
      "记忆库：范围下拉显示友好名称",
      opts.some(([v, l]) => v === "team:demo" && l === "团队：演示团队")
        && opts.some(([v, l]) => v === "personal:default" && l === "个人：默认账号"),
      JSON.stringify(opts),
    );
    const cell = await page.evaluate((id) => {
      const tr = document.querySelector(`tr[data-x="${id}"]`);
      const el = tr?.querySelector("td .lt-scope");
      return el ? { text: el.textContent.trim(), title: el.getAttribute("title") } : null;
    }, teamMem);
    check(
      "记忆库：表格范围列显示友好标签、线值只在悬停提示里",
      cell?.text === "团队演示团队" && cell.title === "team:demo",
      JSON.stringify(cell),
    );
    await page.screenshot({ path: path.join(shots, "console-scope-memories.png"), fullPage: true });

    // 详情页：友好标签 + 线值 code 位
    await page.goto(base + `/app/memories/detail?id=${teamMem}`);
    await page.waitForSelector(".mem-detail .lt-scope");
    const kv = await page.evaluate(() => document.querySelector(".mem-detail .lt-scope").parentElement.textContent);
    check("记忆详情：范围显示友好标签并保留线值", kv.includes("演示团队") && kv.includes("team:demo"), kv);

    // 审核队列（待审记忆）与检索命中行
    await page.goto(base + "/app/review");
    await page.waitForSelector(".lt-table .lt-scope");
    const revCells = await page.evaluate(() => [...document.querySelectorAll(".lt-table .lt-scope")].map((e) => e.textContent.trim()));
    check(
      "审核队列：范围列显示友好标签",
      revCells.includes("团队演示团队") && revCells.includes("个人默认账号"),
      JSON.stringify(revCells),
    );
    // 检索只出启用态记忆：先把团队记忆批准启用（其余待审记忆留给审核队列断言）
    const approved = await api(`/api/memories/${teamMem}/status`, {
      method: "POST", body: JSON.stringify({ status: "active" }),
    });
    if (approved.status >= 300) throw new Error("approve failed " + approved.status + " " + approved.text);
    await page.goto(base + "/app/search?q=" + encodeURIComponent("团队记忆"));
    await page.waitForSelector(".lt-hit .lt-scope");
    const hit = await page.evaluate(() => document.querySelector(".lt-hit .lt-scope").textContent.trim());
    check("检索命中行：范围显示友好标签", hit === "团队演示团队", hit);

    // 自由输入范围的位置给建议清单（datalist）：检索 / 实体
    for (const [url, sel] of [
      ["/app/search", 'input[name="scope"]'],
      ["/app/entities", 'input[name="scope"]'],
    ]) {
      await page.goto(base + url);
      await page.waitForSelector(sel);
      const sug = await page.evaluate((s) => {
        const input = document.querySelector(s);
        const list = input?.getAttribute("list");
        const vals = list ? [...document.querySelectorAll(`#${CSS.escape(list)} option`)].map((o) => o.value) : [];
        const label = list
          ? [...document.querySelectorAll(`#${CSS.escape(list)} option`)].find((o) => o.value === "team:demo")?.textContent ?? ""
          : "";
        return { has: !!list, demo: vals.includes("team:demo"), label };
      }, sel);
      check(`${url.split("?")[0]}：范围输入框带建议清单（友好名称）`, sug.has && sug.demo && sug.label === "团队：演示团队", JSON.stringify(sug));
    }

    // ACL 页：范围下拉与授权表
    await page.goto(base + "/app/acl");
    await page.waitForSelector('#toolbar select[name="scope"]');
    const aclOpts = await page.evaluate(() =>
      [...document.querySelectorAll('#toolbar select[name="scope"] option')].map((o) => [o.value, o.textContent.trim()]));
    const grant = await api("/api/acl/team%3Ademo", {
      method: "PUT", body: JSON.stringify({ user: "carol", role: "writer" }),
    });
    if (grant.status >= 300) throw new Error("seed grant failed " + grant.status + " " + grant.text);
    await page.reload();
    await page.waitForSelector(".lt-table tbody tr");
    const newText = (await page.textContent("#btn-new")).trim();
    // 新增与更新是同一张表单（PUT 幂等），但入口只该有一个「新增」——更新走行内编辑
    check(
      "权限页：页头按钮为「新增授权」（更新走行内编辑按钮）",
      newText.endsWith("新增授权") && !newText.includes("/"),
      newText,
    );
    const rowBtns = await page.evaluate(() => [...document.querySelectorAll(".lt-table tbody tr:first-child button")].map((b) => b.textContent.trim()));
    check("权限页：授权行带「编辑 / 删除」操作", rowBtns.join("|") === "编辑|删除", rowBtns.join("|"));
    check(
      "权限页：范围下拉显示友好名称",
      aclOpts.some(([v, l]) => v === "team:demo" && l === "团队：演示团队")
        && aclOpts.some(([v, l]) => v === "project:portal" && l === "项目：门户项目"),
      JSON.stringify(aclOpts),
    );
    await page.context().close();
  });
  // ---- C. 记忆写入面：置信度由服务端判定，界面不给手填 ----
  await scene("console-compose", [], async () => {
    // 在册但还没有数据的团队——新建记忆时也要能选到它的范围
    const seed = await api("/api/teams", { method: "POST", body: JSON.stringify({ code: "empty", name: "空团队" }) });
    if (seed.status >= 300) throw new Error("seed team failed " + seed.status + " " + seed.text);
    const page = await openApp("console-compose", "/app/memories", "#btn-new");
    await page.click("#btn-new");
    await page.waitForSelector("#lt-modal-form[open]");
    const compose = await page.evaluate(() => ({
      names: [...document.querySelectorAll("#lt-modal-form [data-field]")].map((f) => f.dataset.field),
      note: document.querySelector("#lt-modal-form [data-note]")?.textContent ?? "",
      buttons: [...document.querySelectorAll("#lt-modal-form .lt-modal-foot button")].map((b) => b.textContent.trim()),
      scopeOpts: [...document.querySelectorAll('#lt-modal-form select[name="scope"] option')].map((o) => [o.value, o.textContent.trim()]),
    }));
    check(
      "新建记忆：表单不再提供置信度输入",
      !compose.names.includes("confidence") && ["title", "body", "type", "scope", "tags"].every((n) => compose.names.includes(n)),
      compose.names.join(","),
    );
    check("新建记忆：注明置信度由系统自动判定", /自动判定/.test(compose.note), compose.note);
    check(
      "新建记忆：底栏「关闭 / 保存」、范围下拉含在册无数据的团队（友好名称）",
      compose.buttons.join("|") === "关闭|保存"
        && compose.scopeOpts.some(([v, l]) => v === "team:empty" && l === "团队：空团队"),
      JSON.stringify([compose.buttons, compose.scopeOpts]),
    );
    await page.screenshot({ path: path.join(shots, "console-compose.png") });
    await page.fill('#lt-modal-form [name="title"]', "界面新建的记忆");
    await page.fill('#lt-modal-form [name="body"]', "从界面新建的一条记忆，置信度不该由这里决定。");
    await page.selectOption('#lt-modal-form [name="scope"]', "team:empty");
    await page.click("#modal-ok");
    await page.waitForFunction(() => !document.querySelector("#lt-modal-form[open]"), null, { timeout: 10000 });
    await sleep(300);
    const created = (await api("/api/memories?scope=team%3Aempty")).json.find((m) => m.title === "界面新建的记忆");
    check(
      "新建记忆：落库置信度取服务端判定值（未配置模型 = 缺省 0.5）",
      created && created.confidence === 0.5 && created.body.startsWith("从界面新建"),
      JSON.stringify(created),
    );
    // 详情页编辑表单同样不给改置信度
    await page.goto(base + `/app/memories/detail?id=${created.id}`);
    await page.waitForSelector("#btn-edit");
    await page.click("#btn-edit");
    await page.waitForSelector("#lt-modal-form[open]");
    const editNames = await page.evaluate(() => [...document.querySelectorAll("#lt-modal-form [data-field]")].map((f) => f.dataset.field));
    check("编辑记忆：表单不再提供置信度输入", !editNames.includes("confidence"), editNames.join(","));
    await page.context().close();
  });

  // ---- D. 团队·项目：新建 / 编辑信息 / 批量成员 / 项目归属 / 删除 ----
  await scene("console-teams", ["console-modal", "console-scope"], async () => {
    for (const u of ["frank", "grace"]) {
      const r = await api("/api/users", {
        method: "POST", body: JSON.stringify({ username: u, is_admin: false, display_name: `姓名${u}` }),
      });
      if (r.status >= 300) throw new Error("seed user failed " + r.status + " " + r.text);
    }
    let teamPosts = 0;
    const page = await openApp("console-teams", "/app/teams", "#btn-new-team");
    page.on("request", (r) => {
      if (r.method() === "POST" && new URL(r.url()).pathname === "/api/teams") teamPosts += 1;
    });
    const modalFields = () =>
      page.evaluate(() => ({
        names: [...document.querySelectorAll("#lt-modal-form [data-field]")].map((f) => f.dataset.field),
        labels: [...document.querySelectorAll("#lt-modal-form .lt-field > label")].map((l) => l.textContent.replace("*", "").trim()),
        addon: document.querySelector("#lt-modal-form .lt-input-addon")?.textContent ?? "",
        required: [...document.querySelectorAll("#lt-modal-form [data-field]")].map((f) => [f.dataset.field, !!f.querySelector("label .req")]),
        buttons: [...document.querySelectorAll("#lt-modal-form .lt-modal-foot button")].map((b) => b.textContent.trim()),
      }));
    const fieldError = (name) =>
      page.evaluate((n) => {
        const e = document.querySelector(`#lt-modal-form [data-field="${n}"] .lt-field-error`);
        return e && e.getBoundingClientRect().height > 0 ? e.textContent.trim() : "";
      }, name);
    const waitClosed = () => page.waitForFunction(() => !document.querySelector("#lt-modal-form[open]"), null, { timeout: 10000 });
    const confirmAndGo = () =>
      page.waitForSelector("#lt-confirm[open]").then(() => page.click("#lt-confirm [data-ok]"));

    // 新建团队：代码前置 team: 定死、名称必填、不要首名成员、标签不带括号说明
    await page.click("#btn-new-team");
    await page.waitForSelector("#lt-modal-form[open]");
    const f1 = await modalFields();
    check(
      "新建团队：代码前置 team:（只录代码）、名称必填、无首名成员字段",
      f1.addon === "team:" && f1.names.join() === "code,name,visibility,note" && f1.required.filter(([, r]) => r).map(([n]) => n).join() === "code,name",
      JSON.stringify(f1),
    );
    check(
      "新建团队：标签为「代码 / 名称 / 可见性 / 备注」（不带括号说明）、底栏「关闭 / 保存」",
      f1.labels.join("|") === "代码|名称|可见性|备注" && f1.buttons.join("|") === "关闭|保存",
      JSON.stringify(f1),
    );
    await page.screenshot({ path: path.join(shots, "console-team-new.png") });
    await page.fill('#lt-modal-form [name="code"]', "platform");
    await page.click("#modal-ok");
    await sleep(200);
    check("新建团队：只填代码不填名称 → 名称行内报错、不发请求", /名称/.test(await fieldError("name")) && teamPosts === 0, await fieldError("name"));
    await page.fill('#lt-modal-form [name="name"]', "平台工程");
    await page.fill('#lt-modal-form [name="note"]', "负责基础设施");
    await page.click("#modal-ok");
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

    // 重名（代码已占用）：前端预检 → 行内报错、不发请求
    await page.click("#btn-new-team");
    await page.waitForSelector("#lt-modal-form[open]");
    await page.fill('#lt-modal-form [name="code"]', "platform");
    await page.fill('#lt-modal-form [name="name"]', "重名团队");
    await page.click("#modal-ok");
    await sleep(200);
    check("新建团队：代码已占用 → 代码行内报错、不发请求", /已存在/.test(await fieldError("code")) && teamPosts === 1, await fieldError("code"));
    // 页面不知道的占用（别处刚建）→ 服务端 409 落到代码字段
    await api("/api/teams", { method: "POST", body: JSON.stringify({ code: "shadow", name: "影子团队" }) });
    await page.fill('#lt-modal-form [name="code"]', "shadow");
    allow4xx.add("/api/teams");
    await page.click("#modal-ok");
    await page.waitForFunction(() => {
      const e = document.querySelector('#lt-modal-form [data-field="code"] .lt-field-error');
      return e && e.getBoundingClientRect().height > 0;
    });
    allow4xx.delete("/api/teams");
    check("新建团队：服务端判重（409）→ 代码字段行内报错、弹框不关", /已存在/.test(await fieldError("code")), await fieldError("code"));
    await page.keyboard.press("Escape");
    await waitClosed();

    // 编辑团队信息：代码不可编辑，名称 / 可见性 / 备注可编辑
    await page.click("#btn-edit-team");
    await page.waitForSelector("#lt-modal-form[open]");
    const ef = await page.evaluate(() => ({
      codeDisabled: document.querySelector('#lt-modal-form [name="code"]')?.disabled ?? null,
      names: [...document.querySelectorAll("#lt-modal-form [data-field]")].map((f) => f.dataset.field),
      visOpts: [...document.querySelectorAll('#lt-modal-form select[name="visibility"] option')].map((o) => o.textContent.trim()),
    }));
    check(
      "编辑团队信息：代码不可编辑，名称 / 可见性 / 备注可编辑",
      ef.codeDisabled === true && ef.names.join() === "code,name,visibility,note" && ef.visOpts.join("|") === "内部|私有",
      JSON.stringify(ef),
    );
    await page.fill('#lt-modal-form [name="name"]', "平台工程部");
    await page.click("#modal-ok");
    await waitClosed();
    check("编辑团队信息：名称保存后信息条更新", (await page.textContent("#team-info")).includes("平台工程部"), await page.textContent("#team-info"));

    // 批量添加成员：候选带姓名、可搜索、去重（Set）、排除既有成员
    await page.click("#btn-add-members");
    await page.waitForSelector("#lt-modal-form[open]");
    const candidates = () =>
      page.evaluate(() => [...document.querySelectorAll('#lt-modal-form [data-multi="users"] input[type="checkbox"]')].map((c) => c.value));
    const all = (await candidates()).sort();
    check(
      "批量添加成员：候选 = 在册用户（带姓名），尚无成员被排除",
      all.join() === ["carol", "erin", "frank", "grace", "root"].sort().join()
        && /卡罗尔/.test(await page.textContent('#lt-modal-form [data-multi="users"]')),
      all.join(","),
    );
    await page.fill('#lt-modal-form [data-search]', "卡罗尔");
    check("批量添加成员：按姓名搜索命中", (await candidates()).join() === "carol", (await candidates()).join());
    await page.click('#lt-modal-form [data-act="all"]');
    await page.fill('#lt-modal-form [data-search]', "erin");
    await page.check('#lt-modal-form [data-multi="users"] input[value="erin"]');
    await page.fill('#lt-modal-form [data-search]', "");
    const picked = await page.evaluate(() => ({
      count: document.querySelector('#lt-modal-form [data-multi="users"] [data-count]')?.textContent ?? "",
      tags: [...document.querySelectorAll('#lt-modal-form [data-multi="users"] .lt-multi-tag')].map((x) => x.textContent.trim()),
    }));
    check("批量添加成员：已选计数与标签（跨搜索保留）", picked.count.includes("2") && picked.tags.join().includes("卡罗尔"), JSON.stringify(picked));
    await page.selectOption('#lt-modal-form [name="role"]', "writer");
    await page.click("#modal-ok");
    await waitClosed();
    await page.waitForSelector('tr[data-user="erin"]');
    const memberRows = await page.evaluate(() =>
      [...document.querySelectorAll("tr[data-user]")].map((tr) => [tr.dataset.user, tr.querySelector("td:nth-child(2)").textContent.trim(), tr.querySelector("td:nth-child(3)").textContent.trim()]));
    check(
      "批量添加成员：两名成员入库、统一角色、显示姓名",
      memberRows.length === 2 && memberRows.some(([u, n, r]) => u === "carol" && n.includes("卡罗尔") && r === "读写")
        && memberRows.some(([u, , r]) => u === "erin" && r === "读写"),
      JSON.stringify(memberRows),
    );
    await page.click("#btn-add-members");
    await page.waitForSelector("#lt-modal-form[open]");
    check("批量添加成员：再开时已排除既有成员", (await candidates()).sort().join() === "frank,grace,root", (await candidates()).join());
    await page.click('#lt-modal-form [data-act="all"]');
    await page.click("#modal-ok");
    await waitClosed();
    await page.waitForSelector('tr[data-user="grace"]');

    // 单个成员：编辑角色 / 移除
    await page.click('tr[data-user="frank"] [data-edit]');
    await page.waitForSelector("#lt-modal-form[open]");
    await page.selectOption('#lt-modal-form [name="role"]', "admin");
    await page.click("#modal-ok");
    await waitClosed();
    const frankRole = await page.textContent('tr[data-user="frank"] td:nth-child(3)');
    check("成员：行内编辑角色", frankRole.trim() === "管理", frankRole);
    // 勾选表格批量移除
    await page.check('tr[data-user="carol"] input[data-sel]');
    await page.check('tr[data-user="grace"] input[data-sel]');
    const rmDisabled = await page.evaluate(() => !!document.querySelector("#btn-remove-members")?.disabled);
    await page.click("#btn-remove-members");
    const cfText = await page.textContent("#lt-confirm .lt-modal-body");
    await confirmAndGo();
    await page.waitForFunction(() => !document.querySelector('tr[data-user="carol"]'), null, { timeout: 10000 });
    const left = (await api("/api/teams/team%3Aplatform/members")).json.map((m) => m.user).sort();
    check(
      "成员：勾选两行批量移除（确认框点名人数），其余保留",
      !rmDisabled && /2/.test(cfText) && left.join() === "erin,frank,root",
      JSON.stringify([cfText, left]),
    );

    // 项目：新建（代码前置 project:、默认归属当前团队）→ 编辑 → 改归属 → 移出本团队 → 删除
    await page.click('.lt-tabs [data-tab="projects"]');
    await page.click("#btn-new-project");
    await page.waitForSelector("#lt-modal-form[open]");
    const pf = await page.evaluate(() => ({
      names: [...document.querySelectorAll("#lt-modal-form [data-field]")].map((f) => f.dataset.field),
      labels: [...document.querySelectorAll("#lt-modal-form .lt-field > label")].map((l) => l.textContent.replace("*", "").trim()),
      addon: document.querySelector("#lt-modal-form .lt-input-addon")?.textContent ?? "",
      pickedTeam: document.querySelector('#lt-modal-form select[name="team"]')?.value ?? null,
      teamOpts: [...document.querySelectorAll('#lt-modal-form select[name="team"] option')].map((o) => o.textContent.trim()),
      visOpts: [...document.querySelectorAll('#lt-modal-form select[name="visibility"] option')].map((o) => o.textContent.trim()),
    }));
    check(
      "新建项目：代码前置 project:、名称必填、默认归属当前团队（可不归属）、带可见性与备注",
      pf.addon === "project:" && pf.names.join() === "code,name,team,visibility,note" && pf.pickedTeam === "team:platform"
        && pf.labels.join("|") === "代码|名称|所属团队|可见性|备注"
        && pf.teamOpts[0] === "不归属团队" && pf.teamOpts.includes("平台工程部"),
      JSON.stringify(pf),
    );
    await page.screenshot({ path: path.join(shots, "console-project-new.png") });
    await page.fill('#lt-modal-form [name="code"]', "site");
    await page.fill('#lt-modal-form [name="name"]', "站点项目");
    await page.fill('#lt-modal-form [name="note"]', "对外站点");
    await page.click("#modal-ok");
    await waitClosed();
    await page.waitForSelector('tr[data-project="site"]');
    // 记忆数异步补齐（各范围取一次总数）：等到计数就位再读行
    await page.waitForFunction(() => [...document.querySelectorAll('tr[data-project="site"] td')].some((td) => td.textContent.trim() === "0"), null, { timeout: 10000 });
    const prow = await page.evaluate(() => [...document.querySelectorAll('tr[data-project="site"] td')].map((td) => td.textContent.replace(/\s+/g, " ").trim()));
    check(
      "项目：清单行显示名称 + 代码、备注、可见性、记忆数",
      prow[0].includes("站点项目") && prow[0].includes("project:site") && prow.some((c) => c.includes("对外站点"))
        && prow.some((c) => c === "内部") && prow.some((c) => c === "0"),
      JSON.stringify(prow),
    );
    const projectTeams = async (slug) => (await api("/api/projects")).json.find((x) => x.project === slug)?.teams;

    // 换归属（项目与团队一对一）——页面重载后才认识新建的团队
    await api("/api/teams", { method: "POST", body: JSON.stringify({ code: "mobile", name: "移动端" }) });
    await page.reload();
    const selectTeam = async (team) => {
      await page.click(`.lt-teamlist [data-team="team:${team}"]`);
      await page.waitForFunction((tm) => document.getElementById("team-info")?.textContent.includes(tm), `team:${team}`);
    };
    const projectsTab = async () => {
      await page.click('.lt-tabs [data-tab="projects"]');
      await page.waitForSelector("#btn-new-project");
    };
    await page.waitForSelector(".lt-teamlist [data-team]");
    await selectTeam("platform");
    await projectsTab();
    await page.waitForSelector('tr[data-project="site"]');
    await page.click('tr[data-project="site"] [data-editp]');
    await page.waitForSelector("#lt-modal-form[open]");
    const epc = await page.evaluate(() => document.querySelector('#lt-modal-form [name="code"]')?.disabled ?? null);
    await page.selectOption('#lt-modal-form [name="team"]', "team:mobile");
    await page.click("#modal-ok");
    await waitClosed();
    await page.waitForFunction(() => !document.querySelector('tr[data-project="site"]'), null, { timeout: 10000 });
    check(
      "编辑项目：代码不可编辑；可更换所属团队（一对一，原团队清单随之移除）",
      epc === true && JSON.stringify(await projectTeams("site")) === JSON.stringify(["team:mobile"]),
      JSON.stringify(await projectTeams("site")),
    );

    // 移出本团队 → 进入「未归属项目」→ 可再挂回团队
    await selectTeam("mobile");
    await projectsTab();
    await page.waitForSelector('tr[data-project="site"]');
    await page.click('tr[data-project="site"] [data-detach]');
    await confirmAndGo();
    await page.waitForFunction(() => !document.querySelector('tr[data-project="site"]'), null, { timeout: 10000 });
    await page.click('.lt-teamlist [data-team="__unassigned__"]');
    await page.waitForSelector('tr[data-project="site"]');
    const looseOps = await page.evaluate(() => [...document.querySelectorAll('tr[data-project="site"] button')].map((b) => b.textContent.trim()));
    check(
      "项目：移出本团队后进入「未归属项目」入口（不再有「移出本团队」操作）",
      JSON.stringify(await projectTeams("site")) === "[]" && !looseOps.some((x) => x.includes("移出")),
      JSON.stringify([await projectTeams("site"), looseOps]),
    );
    await page.click('tr[data-project="site"] [data-editp]');
    await page.waitForSelector("#lt-modal-form[open]");
    await page.selectOption('#lt-modal-form [name="team"]', "team:mobile");
    await page.click("#modal-ok");
    await waitClosed();
    await page.waitForFunction(() => !document.querySelector('tr[data-project="site"]'), null, { timeout: 10000 });
    check(
      "未归属项目：编辑可重新指定所属团队",
      JSON.stringify(await projectTeams("site")) === JSON.stringify(["team:mobile"]),
      JSON.stringify(await projectTeams("site")),
    );
    await selectTeam("mobile");

    // 仍被项目引用的团队不能删（服务端 409 → 横幅点名项目）
    await selectTeam("mobile");
    allow4xx.add("/api/teams/team%3Amobile");
    await page.click("#btn-delete-team");
    await confirmAndGo();
    await page.waitForSelector("#lt-alert", { state: "visible" });
    allow4xx.delete("/api/teams/team%3Amobile");
    const teamDelMsg = await page.textContent("#lt-alert");
    check(
      "删除团队：仍被项目引用 → 报错点名项目名称、团队保留",
      /站点项目/.test(teamDelMsg) && !!(await page.$('.lt-teamlist [data-team="team:mobile"]')),
      teamDelMsg,
    );

    // 范围下仍有记忆的项目不能删
    const keep = await api("/api/projects", {
      method: "POST", body: JSON.stringify({ code: "keep", name: "留痕项目", teams: ["team:mobile"] }),
    });
    if (keep.status >= 300) throw new Error("seed project failed " + keep.status + " " + keep.text);
    const km = await api("/api/memories", {
      method: "POST", body: JSON.stringify({ type: "semantic", title: "留痕", body: "这条记忆让项目范围非空，从而不能删除。", scope: "project:keep" }),
    });
    if (km.status >= 300) throw new Error("seed memory failed " + km.status + " " + km.text);
    await page.reload();
    await page.waitForSelector(".lt-teamlist [data-team]");
    await selectTeam("mobile");
    await page.click('.lt-tabs [data-tab="projects"]');
    await page.waitForSelector('tr[data-project="keep"]');
    // 范围下有记忆：页面已知条数，点「删除」直接拒绝——不再先出确认框再报错
    await page.waitForFunction(
      () => [...document.querySelectorAll('tr[data-project="keep"] td')].some((td) => td.textContent.trim() === "1"),
      null,
      { timeout: 10000 },
    );
    await page.click('tr[data-project="keep"] [data-delp]');
    await page.waitForFunction(() => {
      const a = document.getElementById("lt-alert");
      return a && a.style.display !== "none" && a.textContent.length > 10;
    }, null, { timeout: 10000 });
    const keepMsg = await page.textContent("#lt-alert");
    check(
      "删除项目：范围下仍有记忆 → 不出确认框、报错点名条数、项目保留",
      !(await page.$("#lt-confirm[open]")) && /记忆/.test(keepMsg) && !!(await page.$('tr[data-project="keep"]')),
      keepMsg,
    );

    // 无引用的团队可删
    await selectTeam("platform");
    await page.click("#btn-delete-team");
    await confirmAndGo();
    await page.waitForFunction(() => !document.querySelector('.lt-teamlist [data-team="team:platform"]'), null, { timeout: 10000 });
    check(
      "删除团队：无项目引用 → 清单移除、成员授权行一并清除",
      !(await api("/api/teams")).json.some((x) => x.team === "team:platform")
        && (await api("/api/teams/team%3Aplatform/members")).json.length === 0,
    );
    await page.screenshot({ path: path.join(shots, "console-teams.png"), fullPage: true });
    await page.context().close();
  });
  // ---- D2. 团队页：结构 / 布局 / 交互回归 ----
  // 这一节锁的是「功能能用、但呈现层坏掉」的那类缺陷：团队视图多出一张常驻
  // 骨架卡、未归属视图有死按钮、项目表操作列被裁、窄屏溢出、勾选与搜索丢焦点、
  // 时间列是 UTC、天花板 409 甩原始英文、网址不记状态——源码标记断言看不见。
  await scene("console-teams-2", [], async () => {
    const must = (r, what) => {
      if (r.status >= 300) throw new Error(`seed failed ${what} ${r.status} ${r.text}`);
    };
    const LONG_NAME = "布局回归用的长名称团队（看左栏截断与悬停提示）";
    const LONG_NOTE = "这是一段用来验证折叠的团队备注。".repeat(16);
    const WIDE_NOTE = "这是一条很长的项目备注，用来确认备注列再宽也不会把操作列挤出卡片。" + "继续加长。".repeat(8);
    for (const [u, name] of [["nobody", null], ["sam", "萨姆"], ["tall", "高个"], ["anonx", null]]) {
      must(
        await api("/api/users", {
          method: "POST", body: JSON.stringify({ username: u, is_admin: false, ...(name ? { display_name: name } : {}) }),
        }),
        `user ${u}`,
      );
    }
    for (const [code, name, visibility, note] of [
      ["layout", LONG_NAME, "internal", LONG_NOTE],
      ["vault", "保险库", "private", null],
      ["later", "后手", "internal", null],
    ]) {
      must(
        await api("/api/teams", {
          method: "POST", body: JSON.stringify({ code, name, visibility, ...(note ? { note } : {}) }),
        }),
        `team ${code}`,
      );
    }
    for (const user of ["nobody", "sam", "tall"]) {
      must(
        await api(`/api/teams/team%3Alayout/members/${user}`, { method: "PUT", body: JSON.stringify({ role: "reader" }) }),
        `member ${user}`,
      );
    }
    for (const [code, name, teams, note] of [
      ["wide", "宽备注项目", ["team:layout"], WIDE_NOTE],
      ["plain", "素项目", ["team:layout"], null],
      ["free1", "散落项目", [], null],
    ]) {
      must(
        await api("/api/projects", {
          method: "POST", body: JSON.stringify({ code, name, teams, ...(note ? { note } : {}) }),
        }),
        `project ${code}`,
      );
    }
    must(
      await api("/api/memories", {
        method: "POST",
        body: JSON.stringify({ type: "semantic", title: "占位记忆", body: "这条记忆让项目范围非空，从而不能删除。", scope: "project:wide" }),
      }),
      "memory",
    );

    const page = await openApp("console-teams-2", "/app/teams", ".team-grid");
    // 就位 = 面板已出且不再加载（没有面板的空态 / 失败态则看整页）。旧页面底部
    // 那张常驻骨架卡不在此列——由下面的「不残留骨架卡」断言单独点名
    const settled = () =>
      page.waitForFunction(() => {
        const p = document.getElementById("panel");
        return p ? !p.querySelector(".lt-spinmask") : !document.querySelector("#page-body .lt-spinmask");
      }, null, { timeout: 10000 });
    const dupIds = () =>
      page.evaluate(() => {
        const seen = new Set();
        const dup = [];
        for (const el of document.querySelectorAll("#page-body [id]")) {
          if (seen.has(el.id)) dup.push(el.id);
          seen.add(el.id);
        }
        return dup;
      });
    const teamSel = (team) => `.lt-teamlist [data-team="${team.startsWith("__") ? team : `team:${team}`}"]`;
    const goTeam = async (team, tab) => {
      await page.click(teamSel(team));
      await settled();
      if (tab) await page.click(`.lt-tabs [data-tab="${tab}"]`);
    };
    const fieldError = (name) =>
      page.evaluate((n) => {
        const e = document.querySelector(`#lt-modal-form [data-field="${n}"] .lt-field-error`);
        return e && e.getBoundingClientRect().height > 0 ? e.textContent.trim() : "";
      }, name);
    const waitClosed = () => page.waitForFunction(() => !document.querySelector("#lt-modal-form[open]"), null, { timeout: 10000 });
    // 每行操作按钮是否整列落在卡片可视范围内
    const opsInCard = () =>
      page.evaluate(() => {
        const card = document.querySelector("#panel .lt-card").getBoundingClientRect();
        return [...document.querySelectorAll("#panel tbody tr")].map((tr) => {
          const btns = [...tr.querySelectorAll("td:last-child button")];
          const first = btns[0].getBoundingClientRect();
          const last = btns[btns.length - 1].getBoundingClientRect();
          return {
            project: tr.dataset.project,
            inside: first.left >= card.left - 1 && last.right <= card.right + 1,
            actions: btns.map((b) => b.textContent.trim()).join("|"),
          };
        });
      });

    // 新建的团队当场按名称归位（排序用各行自己的名称，不查旧清单）
    await page.click("#btn-new-team");
    await page.waitForSelector("#lt-modal-form[open]");
    await page.fill('#lt-modal-form [name="code"]', "zq");
    await page.fill('#lt-modal-form [name="name"]', "阿队伍");
    await page.click("#modal-ok");
    await page.waitForFunction(() => !document.querySelector("#lt-modal-form[open]"), null, { timeout: 10000 });
    await page.waitForSelector(teamSel("zq"));
    check(
      "新建团队：保存后清单立即按名称排序（不必等下次刷新）",
      (await page.$eval(".lt-teamlist [data-team]", (b) => b.dataset.team)) === "team:zq",
      await page.$$eval(".lt-teamlist [data-team]", (els) => els.map((b) => b.dataset.team).join(",")),
    );

    // 首次使用（零团队零项目）：主区该是「还没有团队」大空态 + 醒目的新建入口，
    // 而不是落在「未归属项目」上让人先建项目
    await page.route(/\/api\/(teams|projects)$/, (route) =>
      route.fulfill({ status: 200, contentType: "application/json", body: "[]" }),
    );
    await page.reload();
    await page.waitForSelector(".team-grid");
    await settled();
    const first = await page.evaluate(() => ({
      text: document.getElementById("page-body").textContent.replace(/\s+/g, " "),
      unassigned: document.querySelectorAll('.lt-teamlist [data-team="__unassigned__"]').length,
      newProject: document.querySelectorAll("#btn-new-project").length,
      spin: document.querySelectorAll("#page-body .lt-spinmask").length,
    }));
    await page.unroute(/\/api\/(teams|projects)$/);
    check(
      "团队页首次使用：主区是「还没有团队」大空态，不出现「未归属项目」与「新建项目」",
      /还没有团队/.test(first.text) && first.unassigned === 0 && first.newProject === 0 && first.spin === 0,
      JSON.stringify(first),
    );

    await page.reload();
    await page.waitForSelector(".lt-teamlist [data-team]");
    await settled();
    await goTeam("layout");
    await sleep(500); // 等记忆数补齐
    const struct = await page.evaluate(() => ({
      panels: document.querySelectorAll("#panel").length,
      spin: document.querySelectorAll("#page-body .lt-spinmask").length,
    }));
    check(
      "团队视图：只有一个面板、记忆数补齐后不残留骨架卡、无重复 id",
      struct.panels === 1 && struct.spin === 0 && (await dupIds()).length === 0,
      JSON.stringify([struct, await dupIds()]),
    );
    const tip = await page.getAttribute(teamSel("layout"), "title");
    check("左栏团队名被截断时有完整名称的悬停提示", tip === LONG_NAME, String(tip));

    // 未归属视图：只有一个「新建项目」入口，且点了能开弹框
    await goTeam("__unassigned__");
    const loose = await page.evaluate(() => ({
      newProject: document.querySelectorAll("#btn-new-project").length,
      dup: [...document.querySelectorAll("#page-body [id]")].map((e) => e.id).filter((id, i, a) => a.indexOf(id) !== i),
    }));
    await page.click("#btn-new-project");
    await page.waitForSelector("#lt-modal-form[open]");
    await page.keyboard.press("Escape");
    await waitClosed();
    check("未归属项目视图：只有一个「新建项目」入口且能打开弹框", loose.newProject === 1 && loose.dup.length === 0, JSON.stringify(loose));

    // 项目表：备注再长、窗口再窄，每行操作按钮都整列可见
    await goTeam("layout", "projects");
    await page.waitForSelector('tr[data-project="wide"]');
    const rows1280 = await opsInCard();
    const scroll1280 = await page.$eval("#panel .lt-tablewrap", (w) => w.classList.contains("is-scrollable"));
    const noteCell = await page.evaluate(() => {
      const el = document.querySelector('tr[data-project="wide"] .cell-note');
      return { has: !!el, title: el?.getAttribute("title") ?? "" };
    });
    check(
      "项目表（1280）：备注随行显示并带完整悬停提示，操作按钮整列可见",
      !scroll1280 && rows1280.length === 2 && rows1280.every((r) => r.inside && r.actions.split("|").length === 3)
        && noteCell.has && noteCell.title === WIDE_NOTE,
      JSON.stringify([rows1280, noteCell]),
    );
    await page.setViewportSize({ width: 1024, height: 768 });
    await sleep(250);
    const rows1024 = await opsInCard();
    const scroll1024 = await page.$eval("#panel .lt-tablewrap", (w) => w.classList.contains("is-scrollable"));
    await page.setViewportSize({ width: 1280, height: 900 });
    await sleep(200);
    const scrollBack = await page.$eval("#panel .lt-tablewrap", (w) => w.classList.contains("is-scrollable"));
    check(
      "项目表（1024 宽窗口）：操作列仍钉在可见范围，表格可横向滚动时给出投影提示",
      rows1024.length === 2 && rows1024.every((r) => r.inside) && scroll1024 && !scrollBack,
      JSON.stringify([rows1024, scroll1024, scrollBack]),
    );
    const modified = await page.evaluate(() => {
      const cell = document.querySelector('tr[data-project="wide"] td:nth-child(4)');
      return { text: cell.textContent.trim(), title: cell.querySelector("[title]")?.getAttribute("title") ?? "" };
    });
    check(
      "项目表：修改时间是相对形态并带绝对时间悬停（不再是原始 UTC 串）",
      !/^\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}$/.test(modified.text) && /^\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}$/.test(modified.title),
      JSON.stringify(modified),
    );

    // 窄窗口：整页不横向溢出，页头按钮留在视口内
    for (const w of [900, 600, 390]) {
      await page.setViewportSize({ width: w, height: 860 });
      await sleep(250);
      const narrow = await page.evaluate(() => ({
        doc: document.documentElement.scrollWidth,
        win: window.innerWidth,
        right: Math.max(
          document.querySelector("#btn-new-team")?.getBoundingClientRect().right ?? 0,
          document.querySelector("#btn-delete-team")?.getBoundingClientRect().right ?? 0,
          document.querySelector("#btn-new-project")?.getBoundingClientRect().right ?? 0,
        ),
      }));
      check(
        `团队页（${w}px 宽窗口）：无横向溢出，「新建 / 删除团队 / 新建项目」都在视口内`,
        narrow.doc <= narrow.win && narrow.right <= narrow.win,
        JSON.stringify(narrow),
      );
    }
    await page.setViewportSize({ width: 1280, height: 900 });
    await sleep(200);

    // 记忆数补齐只更新数字，不重画整页（标记法：计数回来前后卡片与左栏是同一批节点）
    await page.route(/\/api\/memories\?scope=/, async (route) => {
      await sleep(900);
      await route.continue();
    });
    await page.reload(); // 同网址 goto 只会当锚点跳转，不会重载
    await page.waitForSelector('tr[data-project="wide"]');
    const before = await page.evaluate(() => {
      document.querySelector("#panel .lt-card").dataset.mark = "old";
      document.querySelector(".lt-teamlist").dataset.mark = "old";
      return [...document.querySelectorAll('tr[data-project="wide"] td')].some((td) => td.textContent.trim() === "1");
    });
    await page.waitForFunction(
      () => [...document.querySelectorAll('tr[data-project="wide"] td')].some((td) => td.textContent.trim() === "1"),
      null,
      { timeout: 10000 },
    );
    await page.unroute(/\/api\/memories\?scope=/);
    const kept = await page.evaluate(() => ({
      card: document.querySelector("#panel .lt-card")?.dataset.mark ?? "",
      list: document.querySelector(".lt-teamlist")?.dataset.mark ?? "",
    }));
    check("记忆数补齐：只更新数字，不重画整页", !before && kept.card === "old" && kept.list === "old", JSON.stringify([before, kept]));

    // 可见性天花板：下有内部项目的团队不能直接改私有——字段下点名项目，不发请求
    let teamPuts = 0;
    page.on("request", (r) => {
      if (r.method() === "PUT" && new URL(r.url()).pathname.startsWith("/api/teams/")) teamPuts += 1;
    });
    await goTeam("layout");
    await page.click("#btn-edit-team");
    await page.waitForSelector("#lt-modal-form[open]");
    await page.selectOption('#lt-modal-form [name="visibility"]', "private");
    await page.click("#modal-ok");
    await sleep(300);
    const ceiling = {
      err: await fieldError("visibility"),
      puts: teamPuts,
      open: await page.$eval("#lt-modal-form", (d) => d.open),
    };
    await page.keyboard.press("Escape");
    await waitClosed();
    check(
      "编辑团队：下有内部项目时改成私有 → 可见性字段下点名项目、不发请求",
      /宽备注项目/.test(ceiling.err) && ceiling.puts === 0 && ceiling.open,
      JSON.stringify(ceiling),
    );
    // 页面不知道的内部项目（别处刚建）→ 服务端 409 的明细同样落成本地化提示
    must(
      await api("/api/projects", { method: "POST", body: JSON.stringify({ code: "late", name: "后到的项目", teams: ["team:later"] }) }),
      "project late",
    );
    await goTeam("later");
    await page.click("#btn-edit-team");
    await page.waitForSelector("#lt-modal-form[open]");
    await page.selectOption('#lt-modal-form [name="visibility"]', "private");
    allow4xx.add("/api/teams/team%3Alater");
    await page.click("#modal-ok");
    await page.waitForFunction(() => {
      const e = document.querySelector('#lt-modal-form [data-field="visibility"] .lt-field-error');
      return e && e.getBoundingClientRect().height > 0;
    });
    allow4xx.delete("/api/teams/team%3Alater");
    const fallback = await fieldError("visibility");
    await page.keyboard.press("Escape");
    await waitClosed();
    check(
      "编辑团队：服务端判天花板（409）→ 同样点名项目，不甩「HTTP 409 … (spec §4)」",
      /后到的项目/.test(fallback) && !/HTTP|ceiling|spec/.test(fallback),
      fallback,
    );
    // 私有团队下建项目：可见性自动落到私有；硬选内部 → 字段下点名团队、不发请求
    let projectPosts = 0;
    page.on("request", (r) => {
      if (r.method() === "POST" && new URL(r.url()).pathname === "/api/projects") projectPosts += 1;
    });
    await goTeam("vault", "projects");
    await page.click("#btn-new-project");
    await page.waitForSelector("#lt-modal-form[open]");
    const autoVis = await page.$eval('#lt-modal-form [name="visibility"]', (s) => s.value);
    await page.fill('#lt-modal-form [name="code"]', "vp1");
    await page.fill('#lt-modal-form [name="name"]', "越界项目");
    await page.selectOption('#lt-modal-form [name="visibility"]', "internal");
    await page.click("#modal-ok");
    await sleep(300);
    const pv = { err: await fieldError("visibility"), posts: projectPosts };
    await page.keyboard.press("Escape");
    await waitClosed();
    check(
      "私有团队下新建项目：可见性默认私有；硬选内部 → 字段下点名团队、不发请求",
      autoVis === "private" && /保险库/.test(pv.err) && pv.posts === 0,
      JSON.stringify([autoVis, pv]),
    );

    // 成员表：勾选不重建面板——焦点留在原复选框，Tab 顺延到同一行的下一个控件
    await goTeam("layout", "members");
    const joined = await page.evaluate(() => {
      const cell = document.querySelector('tr[data-user="sam"] td:nth-child(4)');
      return { text: cell.textContent.trim(), title: cell.querySelector("[title]")?.getAttribute("title") ?? "" };
    });
    check(
      "成员表：加入时间是相对形态并带绝对时间悬停",
      !/^\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}$/.test(joined.text) && /^\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}$/.test(joined.title),
      JSON.stringify(joined),
    );
    await page.focus('tr[data-user="sam"] input[data-sel]');
    await page.keyboard.press("Space");
    await sleep(150);
    const tick = await page.evaluate(() => ({
      same: document.activeElement === document.querySelector('tr[data-user="sam"] input[data-sel]'),
      checked: document.querySelector('tr[data-user="sam"] input[data-sel]').checked,
      remove: document.querySelector("#btn-remove-members")?.textContent.trim() ?? "",
      disabled: document.querySelector("#btn-remove-members")?.disabled ?? null,
    }));
    await page.keyboard.press("Tab");
    const next = await page.evaluate(() => ({
      row: document.activeElement?.closest("tr")?.dataset.user ?? "",
      edit: document.activeElement?.hasAttribute("data-edit") ?? false,
    }));
    check(
      "成员表：勾选后焦点留在原复选框，Tab 顺延到同一行的「编辑」",
      tick.same && tick.checked && !tick.disabled && /1/.test(tick.remove) && next.row === "sam" && next.edit,
      JSON.stringify([tick, next]),
    );
    // 筛选：输入即筛、焦点始终在输入框；回车不跳转；无匹配给筛选空态并可一键清空
    const url0 = page.url();
    await page.click("#m-toolbar input[name=q]");
    await page.keyboard.type("萨");
    await page.waitForFunction(() => document.querySelectorAll("#panel tbody tr").length === 1);
    const hit = await page.evaluate(() => ({
      user: document.querySelector("#panel tbody tr")?.dataset.user ?? "",
      focused: document.activeElement === document.querySelector("#m-toolbar input[name=q]"),
    }));
    await page.keyboard.press("Enter");
    await page.keyboard.type("克斯"); // 「萨克斯」谁也不匹配
    await page.waitForFunction(() => document.querySelectorAll("#panel tbody tr").length === 0);
    const miss = await page.evaluate(() => ({
      focused: document.activeElement === document.querySelector("#m-toolbar input[name=q]"),
      empty: document.querySelector("#panel .lt-empty")?.textContent.trim() ?? "",
      toolbar: !!document.querySelector("#m-toolbar"),
    }));
    await page.click("#btn-m-reset");
    const cleared = await page.evaluate(() => ({
      rows: document.querySelectorAll("#panel tbody tr").length,
      q: document.querySelector("#m-toolbar input[name=q]").value,
    }));
    check(
      "成员筛选：输入即筛（不必点搜索）、焦点始终在输入框、回车不跳转、无匹配给筛选空态、一键清空",
      hit.user === "sam" && hit.focused && miss.focused && /筛选/.test(miss.empty) && miss.toolbar
        && cleared.rows === 3 && cleared.q === "" && page.url() === url0,
      JSON.stringify([hit, miss, cleared]),
    );
    // 增删改后：其它勾选保留，焦点回到触发弹框的那一行
    await page.check('tr[data-user="nobody"] input[data-sel]');
    await page.check('tr[data-user="tall"] input[data-sel]');
    await page.focus('tr[data-user="nobody"] [data-edit]');
    await page.keyboard.press("Enter");
    await page.waitForSelector("#lt-modal-form[open]");
    await page.selectOption('#lt-modal-form [name="role"]', "writer");
    await page.click("#modal-ok");
    await waitClosed();
    await page.waitForFunction(
      () => document.querySelector('tr[data-user="nobody"] td:nth-child(3)')?.textContent.trim() === "读写",
      null,
      { timeout: 10000 },
    );
    const afterEdit = await page.evaluate(() => ({
      checked: [...document.querySelectorAll("input[data-sel]")].filter((c) => c.checked).map((c) => c.dataset.sel).sort().join(),
      focus: document.activeElement?.closest("tr")?.dataset.user + ":" + (document.activeElement?.hasAttribute("data-edit") ? "edit" : "other"),
    }));
    check(
      "改一个成员的角色后：其它勾选保留，焦点回到同一行的「编辑」",
      afterEdit.checked === "nobody,sam,tall" && afterEdit.focus === "nobody:edit", // sam 是上一步勾上的
      JSON.stringify(afterEdit),
    );
    // 空团队：没有成员就不摆筛选工具栏
    await goTeam("vault");
    const bare = await page.evaluate(() => {
      const toolbar = document.querySelector("#m-toolbar");
      return {
        toolbar: !!toolbar && !toolbar.hidden,
        text: document.querySelector("#panel")?.textContent.replace(/\s+/g, " ") ?? "",
      };
    });
    check("空团队：成员为空时不显示筛选工具栏，直接给空态", !bare.toolbar && /还没有成员/.test(bare.text), JSON.stringify(bare));

    // 快速连点两个团队：面板跟着最后点的团队走，不被先发后到的响应盖回去
    await page.route(/\/api\/teams\/team%3Alayout\/members/, async (route) => {
      await sleep(1500);
      await route.continue();
    });
    await page.evaluate(([a, b]) => {
      document.querySelector(a).click();
      document.querySelector(b)?.click();
    }, [teamSel("layout"), teamSel("vault")]);
    await sleep(2600);
    await page.unroute(/\/api\/teams\/team%3Alayout\/members/);
    const race = await page.evaluate(() => ({
      active: document.querySelector(".lt-teamlist button.active")?.dataset.team ?? "",
      rows: document.querySelectorAll("#panel tbody tr").length,
    }));
    check("快速连点两个团队：面板跟着最后点的团队走", race.active === "team:vault" && race.rows === 0, JSON.stringify(race));

    // 网址记当前团队与页签：切团队保持页签、刷新还原
    await goTeam("layout", "projects");
    const hash1 = await page.evaluate(() => location.hash);
    await goTeam("vault");
    const hash2 = await page.evaluate(() => ({ hash: location.hash, tab: document.querySelector(".lt-tabs .active")?.dataset.tab ?? "" }));
    await page.reload();
    await page.waitForSelector(".lt-teamlist [data-team]");
    await settled();
    const hash3 = await page.evaluate(() => ({
      hash: location.hash,
      active: document.querySelector(".lt-teamlist button.active")?.dataset.team ?? "",
      tab: document.querySelector(".lt-tabs .active")?.dataset.tab ?? "",
    }));
    check(
      "网址记当前团队与页签：切团队保持页签、刷新还原",
      hash1 === "#team:layout/projects" && hash2.hash === "#team:vault/projects" && hash2.tab === "projects"
        && hash3.hash === "#team:vault/projects" && hash3.active === "team:vault" && hash3.tab === "projects",
      JSON.stringify([hash1, hash2, hash3]),
    );

    // 删除守卫：横幅点名项目名称；切到别的团队后旧横幅清掉
    await goTeam("layout");
    allow4xx.add("/api/teams/team%3Alayout");
    await page.click("#btn-delete-team");
    await page.waitForSelector("#lt-confirm[open]");
    await page.click("#lt-confirm [data-ok]");
    await page.waitForSelector("#lt-alert", { state: "visible" });
    allow4xx.delete("/api/teams/team%3Alayout");
    const refusedTeam = await page.textContent("#lt-alert");
    await goTeam("vault");
    const bannerGone = await page.evaluate(() => document.getElementById("lt-alert").style.display === "none");
    check(
      "删除团队被拒：横幅点名项目名称（不是代码）；切到别的团队后横幅清掉",
      /宽备注项目/.test(refusedTeam) && !/HTTP/.test(refusedTeam) && bannerGone,
      JSON.stringify([refusedTeam, bannerGone]),
    );

    // 删除团队的 DELETE 在途期间「删除团队」按钮进 busy：disabled、文案含「执行中」；程序再点（按钮原样点）
    // 不开第二份确认框、只发一次 DELETE；放行后清单移除
    {
      must(await api("/api/teams", { method: "POST", body: JSON.stringify({ code: "held", name: "在途删除团队" }) }), "team held");
      const delPath = "/api/teams/team%3Aheld";
      let delGate;
      const delHold = new Promise((r) => { delGate = r; });
      const delHeld = [];
      const delHandler = async (route) => {
        if (route.request().method() !== "DELETE") return route.continue();
        delHeld.push(route);
        await delHold; await route.continue();
      };
      let delDeletes = 0;
      const countDel = (r) => { if (r.method() === "DELETE" && new URL(r.url()).pathname === delPath) delDeletes += 1; };
      page.on("request", countDel);
      await page.route(`**${delPath}`, delHandler);
      await page.reload(); // 团队是经接口建的：清单要重读才有它
      await page.waitForSelector(teamSel("held"));
      await settled();
      await goTeam("held");
      await page.click("#btn-delete-team");
      await page.waitForSelector("#lt-confirm[open]");
      await page.click("#lt-confirm [data-ok]");
      const delHeldOk = await until(() => delHeld.length >= 1);
      const delDuring = await page.$eval("#btn-delete-team", (b) => ({ disabled: b.disabled, text: b.textContent.trim() }));
      await page.evaluate(() => document.querySelector("#btn-delete-team")?.click()); // 按钮原样点（禁用的按钮点不动）
      await sleep(300);
      const delAfterClick = { deletes: delDeletes, held: delHeld.length, dialogs: await page.$$eval("dialog[open]", (d) => d.length) };
      if (delAfterClick.dialogs > 0) { // 红 / 变异阶段多出来的确认框：取消，不挡后面的流程
        await page.evaluate(() => { document.querySelectorAll("#lt-confirm [data-cancel]").forEach((b) => b.click()); });
        await page.waitForFunction(() => !document.querySelector("#lt-confirm[open]"));
      }
      delGate();
      const delGone = await page.waitForFunction(() => !document.querySelector('.lt-teamlist [data-team="team:held"]'), null, { timeout: 10000 })
        .then(() => true, () => false);
      page.off("request", countDel);
      await page.unroute(`**${delPath}`, delHandler);
      await api("/api/teams/team%3Aheld", { method: "DELETE" }); // 夹具收尾：红阶段没删成也不留给后面的流程
      check("删除团队：DELETE 在途期间「删除团队」按钮进 busy——disabled、文案含「执行中」；程序再点不开第二份确认框、只发一次 DELETE；放行后清单移除",
        delHeldOk && delDuring.disabled === true && delDuring.text.includes("执行中")
          && delAfterClick.deletes === 1 && delAfterClick.held === 1 && delAfterClick.dialogs === 0
          && delGone && !(await api("/api/teams")).json.some((x) => x.team === "team:held"),
        JSON.stringify({ delHeldOk, delDuring, delAfterClick, delGone }));
    }
    await goTeam("layout", "projects");
    await page.waitForFunction(
      () => [...document.querySelectorAll('tr[data-project="wide"] td')].some((td) => td.textContent.trim() === "1"),
      null,
      { timeout: 10000 },
    );
    await page.click('tr[data-project="wide"] [data-delp]');
    await sleep(400);
    const refusedProject = await page.evaluate(() => ({
      confirm: !!document.querySelector("#lt-confirm[open]"),
      alert: document.getElementById("lt-alert").style.display !== "none" ? document.getElementById("lt-alert").textContent.trim() : "",
      kept: !!document.querySelector('tr[data-project="wide"]'),
    }));
    check(
      "删除项目：范围内有记忆时不再先出确认框，直接点名条数拒绝",
      !refusedProject.confirm && /记忆/.test(refusedProject.alert) && /1/.test(refusedProject.alert) && refusedProject.kept,
      JSON.stringify(refusedProject),
    );
    await page.click('tr[data-project="plain"] [data-detach]');
    await page.waitForSelector("#lt-confirm[open]");
    const detachBody = await page.textContent("#lt-confirm .lt-modal-body");
    await page.click("#lt-confirm [data-cancel]");
    await page.waitForFunction(() => !document.querySelector("#lt-confirm[open]"));
    await page.click('tr[data-project="plain"] [data-delp]');
    await page.waitForSelector("#lt-confirm[open]");
    const deleteBody = await page.textContent("#lt-confirm .lt-modal-body");
    await page.click("#lt-confirm [data-cancel]");
    await page.waitForFunction(() => !document.querySelector("#lt-confirm[open]"));
    check(
      "确认框文案：「移出本团队」讲明后果（未归属、成员失去授权），删除项目讲明前提",
      /未归属/.test(detachBody) && /授权/.test(detachBody) && /无记忆/.test(deleteBody),
      JSON.stringify([detachBody, deleteBody]),
    );

    // 批量添加成员：没有显示名的用户只出现一次
    await goTeam("layout", "members");
    await page.click("#btn-add-members");
    await page.waitForSelector("#lt-modal-form[open]");
    const anon = await page.evaluate(() => {
      const label = document.querySelector('#lt-modal-form [data-multi="users"] label:has(input[value="anonx"])');
      return {
        name: label?.querySelector(".lb")?.textContent.trim() ?? "",
        code: label?.querySelector(".code")?.textContent.trim() ?? "",
      };
    });
    await page.keyboard.press("Escape");
    await waitClosed();
    check("批量添加成员：没有显示名的用户只出现一次", anon.name === "anonx" && anon.code === "", JSON.stringify(anon));

    // 团队备注：超过三行先折叠，可展开收起
    const measureNote = () =>
      page.evaluate(() => {
        const n = document.querySelector("#team-info .team-note");
        const btn = document.querySelector('#team-info [data-act="toggle-note"]');
        const lh = parseFloat(getComputedStyle(n).lineHeight) || 20;
        return { h: Math.round(n.getBoundingClientRect().height), three: Math.round(lh * 3), label: btn?.textContent.trim() ?? "", hidden: btn?.hidden ?? null };
      });
    await goTeam("layout");
    const noteFolded = await measureNote();
    await page.click('#team-info [data-act="toggle-note"]');
    const noteOpen = await measureNote();
    check(
      "团队备注：超过三行先折叠，可展开收起",
      noteFolded.h <= noteFolded.three + 2 && noteFolded.hidden === false && /展开/.test(noteFolded.label)
        && noteOpen.h > noteOpen.three + 2 && /收起/.test(noteOpen.label),
      JSON.stringify([noteFolded, noteOpen]),
    );

    // 首屏加载失败：出「加载失败」+ 重试，不再骨架常转
    await page.route(/\/api\/teams$/, (route) =>
      route.fulfill({ status: 500, contentType: "application/json", body: JSON.stringify({ error: "boom" }) }),
    );
    allow4xx.add("/api/teams");
    await page.reload();
    await page.waitForSelector(".team-block");
    await settled();
    await drain(page); // 与主读并行的 /api/projects、/api/users 读可能还在途：落定之后再读画面、撤路由
    const broke = await page.evaluate(() => ({
      text: document.getElementById("page-body").textContent.replace(/\s+/g, " "),
      retry: !!document.querySelector('#page-body [data-act="retry"]'),
    }));
    await page.unroute(/\/api\/teams$/);
    await page.click('#page-body [data-act="retry"]');
    await page.waitForSelector(".lt-teamlist [data-team]");
    await settled();
    allow4xx.delete("/api/teams");
    check(
      "首屏加载失败：出「加载失败」+ 重试（不再骨架常转），重试即恢复",
      /加载失败/.test(broke.text) && broke.retry && !!(await page.$(teamSel("layout"))),
      JSON.stringify(broke),
    );
    await page.screenshot({ path: path.join(shots, "console-teams-layout.png"), fullPage: true });
    await page.context().close();

    // 非超管直开：出「仅超级管理员」空态——不再骨架常转 + 原始英文横幅
    const plain = await api("/api/users", {
      method: "POST", body: JSON.stringify({ username: "plainx", is_admin: false, display_name: "普通人" }),
    });
    must(plain, "user plainx");
    for (const p of ["/api/teams", "/api/projects", "/api/users"]) allow4xx.add(p);
    const p2 = await newPage(browser, "console-teams-plain");
    await p2.goto(base + (await codeLoginUrl("plainx")));
    await p2.waitForSelector(".lt-sider nav");
    await drain(p2);
    await p2.goto(base + "/app/teams");
    await p2.waitForFunction(() => !document.querySelector("#page-body .lt-spinmask"), null, { timeout: 10000 });
    await drain(p2); // 三条读都答 403：先落地的那条就出了空态，其余的可能还在途——落定之后再读画面、撤白名单
    const forbidden = await p2.evaluate(() => ({
      text: document.getElementById("page-body").textContent.replace(/\s+/g, " "),
      spin: document.querySelectorAll("#page-body .lt-spinmask").length,
    }));
    for (const p of ["/api/teams", "/api/projects", "/api/users"]) allow4xx.delete(p);
    check(
      "非超管直开团队页：出「仅超级管理员」空态，不再骨架常转 + 原始英文横幅",
      /仅超级管理员/.test(forbidden.text) && !/HTTP|403/.test(forbidden.text) && forbidden.spin === 0,
      JSON.stringify(forbidden),
    );
    await p2.context().close();
  });
  // ---- E. 订阅：事件类型是可搜索多选（服务端目录单源，带中文名称） ----
  await scene("console-webhooks", [], async () => {
    const page = await openApp("console-webhooks", "/app/webhooks", "#btn-new");
    const bodies = [];
    page.on("request", (r) => {
      if (r.method() === "POST" && new URL(r.url()).pathname === "/api/webhooks") bodies.push(r.postDataJSON());
    });
    await page.click("#btn-new");
    await page.waitForSelector("#lt-modal-form[open]");
    const visible = () =>
      page.evaluate(() => [...document.querySelectorAll('#lt-modal-form [data-multi="kinds"] .lt-multi-opt')].map((o) => [
        o.querySelector(".lb").textContent.trim(), o.querySelector(".code").textContent.trim(),
      ]));
    const form = await page.evaluate(() => ({
      names: [...document.querySelectorAll("#lt-modal-form [data-field]")].map((f) => f.dataset.field),
      buttons: [...document.querySelectorAll("#lt-modal-form .lt-modal-foot button")].map((b) => b.textContent.trim()),
      labels: [...document.querySelectorAll("#lt-modal-form .lt-field > label")].map((l) => l.textContent.replace("*", "").trim()),
      groups: [...document.querySelectorAll('#lt-modal-form [data-multi="kinds"] .lt-multi-group')].map((g) => g.textContent.trim()),
    }));
    const all = await visible();
    const catalog = (await api("/api/events/kinds")).json;
    check(
      "新建订阅：事件类型为可搜索多选——选项 = 服务端目录全集 + 各域通配，按域分组",
      form.names.join() === "url,kinds,extra,secret" && form.buttons.join("|") === "关闭|保存"
        && form.groups.length === catalog.domains.length && all.length >= catalog.kinds.length + catalog.domains.length
        && all.every(([, code]) => catalog.kinds.some((k) => k.kind === code) || code.endsWith(".*")),
      JSON.stringify({ names: form.names, buttons: form.buttons, groups: form.groups, n: all.length }),
    );
    check(
      "新建订阅：每个选项都是「中文名称 + 线值」，名称与目录一致",
      all.every(([lb, code]) => lb && lb !== code)
        && all.some(([lb, code]) => code === "memories.approved" && lb === catalog.kinds.find((k) => k.kind === "memories.approved").zh)
        && !/[a-z]/.test(form.labels.join("")),
      JSON.stringify([all.slice(0, 4), form.labels]),
    );
    await page.screenshot({ path: path.join(shots, "console-webhook-new.png") });
    // 按中文名称搜索 → 勾选；按线值搜索也能命中
    await page.fill('#lt-modal-form [data-search]', "批准");
    const hit = await visible();
    check(
      "新建订阅：按中文名称搜索命中对应类型",
      hit.some(([, code]) => code === "memories.approved") && hit.every(([lb, code]) => lb.includes("批准") || code.includes("批准")),
      JSON.stringify(hit),
    );
    await page.check('#lt-modal-form [data-multi="kinds"] input[value="memories.approved"]');
    await page.fill('#lt-modal-form [data-search]', "team.created");
    check("新建订阅：按线值搜索同样命中", (await visible()).some(([, code]) => code === "team.created"), JSON.stringify(await visible()));
    await page.check('#lt-modal-form [data-multi="kinds"] input[value="team.created"]');
    await page.fill('#lt-modal-form [data-search]', "");
    const picked = await page.evaluate(() => ({
      count: document.querySelector('#lt-modal-form [data-multi="kinds"] [data-count]')?.textContent ?? "",
      tags: [...document.querySelectorAll('#lt-modal-form [data-multi="kinds"] .lt-multi-tag')].map((x) => x.textContent.trim()),
    }));
    check("新建订阅：已选标签显示中文名称", picked.count.includes("2") && picked.tags.some((x) => x.includes("批准")), JSON.stringify(picked));
    await page.fill('#lt-modal-form [name="url"]', "https://example.invalid/hook");
    await page.click("#modal-ok");
    await page.waitForFunction(() => !document.querySelector("#lt-modal-form[open]"), null, { timeout: 10000 });
    check(
      "新建订阅：提交的 kinds = 勾选项的线值",
      bodies.length === 1 && JSON.stringify([...bodies[0].kinds].sort()) === JSON.stringify(["memories.approved", "team.created"]),
      JSON.stringify(bodies),
    );
    // 密钥一次可见弹框 → 关闭；清单的「事件过滤」列显示中文名称（线值在悬停提示）
    await page.waitForSelector("#lt-secret[open]");
    await page.click("#lt-secret .lt-modal-close");
    await page.waitForFunction(() => !document.querySelector("#lt-secret[open]"));
    const cell = await page.evaluate(() => {
      const tags = [...document.querySelectorAll(".lt-table tbody tr:first-child td:nth-child(2) [data-kind]")];
      return tags.map((x) => [x.textContent.trim(), x.getAttribute("data-kind")]);
    });
    check(
      "订阅清单：事件过滤列显示中文名称、线值在标记上",
      cell.length === 2 && cell.some(([lb, k]) => k === "memories.approved" && lb.includes("批准")),
      JSON.stringify(cell),
    );
    // 编辑：回填既有勾选；加一个域通配 + 一条清单外的自定义类型
    await page.click('[data-op="edit"]');
    await page.waitForSelector("#lt-modal-form[open]");
    const pre = await page.evaluate(() => [...document.querySelectorAll('#lt-modal-form [data-multi="kinds"] input:checked')].map((c) => c.value).sort());
    await page.fill('#lt-modal-form [data-search]', "user.*");
    await page.check('#lt-modal-form [data-multi="kinds"] input[value="user.*"]');
    await page.fill('#lt-modal-form [name="extra"]', "custom.thing, custom.thing");
    await page.click("#modal-ok");
    await page.waitForFunction(() => !document.querySelector("#lt-modal-form[open]"), null, { timeout: 10000 });
    const saved = (await api("/api/webhooks")).json[0]?.kinds ?? [];
    check(
      "编辑订阅：回填既有勾选；域通配与自定义类型一并保存（去重）",
      JSON.stringify(pre) === JSON.stringify(["memories.approved", "team.created"])
        && JSON.stringify([...saved].sort()) === JSON.stringify(["custom.thing", "memories.approved", "team.created", "user.*"]),
      JSON.stringify([pre, saved]),
    );
    await page.context().close();
  });

  // ---- F. 审计事件：类型给中文标题，筛选条件不中英混排 ----
  await scene("console-audit", ["console-scope"], async () => {
    const page = await openApp("console-audit", "/app/audit", "#toolbar");
    const read = () =>
      page.evaluate(() => {
        const opts = (sel) => [...document.querySelectorAll(sel + " option")].map((o) => o.textContent.trim());
        return {
          kinds: [...document.querySelectorAll(".lt-table tbody tr.rowlink")].map((tr) => {
            const k = tr.querySelector("td:nth-child(2) [data-kind]");
            return k ? [k.textContent.trim(), k.getAttribute("data-kind")] : [tr.children[1].textContent.trim(), null];
          }),
          labels: [...document.querySelectorAll("#toolbar label")].map((l) => l.textContent.trim()),
          domainOpts: opts('#toolbar select[name="domain"]'),
          kindOpts: opts('#toolbar select[name="kind"]'),
        };
      });
    const a = await read();
    const catalog = (await api("/api/events/kinds")).json;
    // 类型下拉 = 目录 ∩ 审计浏览白名单（白名单外的目录项——如采集事件——不列）
    const auditKinds = (await api("/api/audit?limit=1")).json.kinds ?? [];
    check(
      "审计事件：类型列显示中文标题（线值在悬停提示）",
      a.kinds.length > 0
        && a.kinds.every(([lb, k]) => lb && (!k || lb === (catalog.kinds.find((x) => x.kind === k)?.zh ?? lb)))
        && a.kinds.some(([, k]) => k === "team.created"),
      JSON.stringify(a.kinds.slice(0, 6)),
    );
    // 没有通用译名的专有名词可留在中文里（与服务端 kind_catalog.rs 的
    // ZH_PROPER_NOUNS 同步；那边扩表这边会先红）
    const ZH_PROPER_NOUNS = ["LDAP"];
    const hasLatin = (x) => /[A-Za-z]/.test(ZH_PROPER_NOUNS.reduce((acc, w) => acc.replaceAll(w, ""), x));
    const latin = [...a.labels, ...a.domainOpts, ...a.kindOpts].filter(hasLatin);
    check(
      "审计事件：筛选条件的标签与选项不中英混排（仅登记的专有名词除外）",
      latin.length === 0 && a.domainOpts.length >= 5 && auditKinds.length > 0
        && a.kindOpts.length >= auditKinds.length + 1,
      JSON.stringify({ labels: a.labels, latin: latin.slice(0, 8), n: [a.domainOpts.length, a.kindOpts.length] }),
    );
    check(
      "审计事件：类型下拉按域分组，选中某域后只列该域类型",
      (await page.$$('#toolbar select[name="kind"] optgroup')).length >= 5,
      JSON.stringify(a.kindOpts.slice(0, 5)),
    );
    await page.selectOption('#toolbar select[name="domain"]', "team");
    const narrowed = await page.evaluate(() => ({
      opts: [...document.querySelectorAll('#toolbar select[name="kind"] option')].map((o) => o.value),
      groups: [...document.querySelectorAll('#toolbar select[name="kind"] optgroup')].map((g) => g.getAttribute("data-domain")),
    }));
    check(
      "审计事件：选域「团队」后类型下拉只剩团队域",
      narrowed.groups.join() === "team" && narrowed.opts.length >= 3 && narrowed.opts.filter((k) => k).every((k) => k.startsWith("team.")),
      JSON.stringify(narrowed),
    );
    await page.selectOption('#toolbar select[name="kind"]', "team.created");
    await page.click('#toolbar button[type="submit"]');
    await page.waitForFunction(() => {
      const rows = [...document.querySelectorAll(".lt-table tbody tr.rowlink")];
      return rows.length > 0 && rows.every((tr) => tr.querySelector("[data-kind]")?.getAttribute("data-kind") === "team.created");
    }, null, { timeout: 10000 });
    check("审计事件：按类型筛选生效（全部为「团队已创建」）", true);
    // 展开行显示类型中文标题与载荷
    await page.click(".lt-table tbody tr.rowlink");
    await page.waitForSelector("tr[data-detail]");
    const detail = await page.textContent("tr[data-detail]");
    check("审计事件：展开行可见载荷", /team/.test(detail), detail.slice(0, 80));
    await page.screenshot({ path: path.join(shots, "console-audit.png"), fullPage: true });
    await page.context().close();
  });

  // ---- G. 导出：范围用勾选（可搜索多选），不再手敲线值 ----
  await scene("console-export", ["console-scope"], async () => {
    const page = await openApp("console-export", "/app/export", "#export-form");
    const opts = await page.evaluate(() => [...document.querySelectorAll('#export-form [data-multi="scope"] .lt-multi-opt')].map((o) => [
      o.querySelector(".lb").textContent.trim(), o.querySelector("input").value,
    ]));
    check(
      "导出：范围为勾选清单（可见范围 + 在册团队 / 项目，带友好名称）",
      opts.some(([lb, v]) => v === "team:demo" && lb === "团队：演示团队") && opts.some(([lb, v]) => v === "personal:default" && lb === "个人：默认账号"),
      JSON.stringify(opts),
    );
    const urls = [];
    page.on("request", (r) => {
      if (new URL(r.url()).pathname === "/api/export") urls.push(r.url());
    });
    await page.check('#export-form [data-multi="scope"] input[value="team:demo"]');
    await page.check('#export-form [data-multi="scope"] input[value="personal:default"]');
    const [dl] = await Promise.all([
      page.waitForEvent("download", { timeout: 20000 }),
      page.click('#export-form button[type="submit"]'),
    ]);
    const qs = new URL(urls[0]).searchParams;
    const file = path.join(ctx.work, "dl-two-scopes.md");
    await dl.saveAs(file);
    const md = require("node:fs").readFileSync(file, "utf8");
    check(
      "导出：勾选两个范围 → 请求带两个范围、文档头列出、只含这两个范围",
      (qs.get("scope") ?? "").split(",").sort().join() === "personal:default,team:demo"
        && /scope filter: .*personal:default/.test(md) && /team:demo/.test(md) && !md.includes("scope: project:"),
      JSON.stringify([qs.get("scope"), md.split("\n").slice(0, 6)]),
    );
    await page.context().close();
  });

  // ---- H. 系统设置：模型接入在界面配置（页签 / 存库、加密、脱敏、即时生效） ----
  await scene("console-settings", [], async () => {
    const page = await openApp("console-settings", "/app/settings", "#settings [data-slot]");
    const puts = [], tests = [];
    page.on("request", (r) => {
      const u = new URL(r.url()).pathname;
      if (r.method() === "PUT" && u === "/api/system/settings/llm") puts.push(JSON.parse(r.postData() ?? "null"));
      if (r.method() === "POST" && u === "/api/system/settings/llm/test") tests.push(JSON.parse(r.postData() ?? "null"));
    });
    /** 当前看得见的槽位卡片——页签切换只换显示，一次只有一张。 */
    const visibleSlots = (p) =>
      p.evaluate(() =>
        [...document.querySelectorAll("#settings [data-slot]")]
          .filter((c) => c.getBoundingClientRect().height > 0)
          .map((c) => c.dataset.slot));
    const shape = await page.evaluate(() => ({
      menu: [...document.querySelectorAll(".lt-sider nav a")].map((a) => [a.getAttribute("href"), a.textContent.trim()]).filter(([h]) => h === "/app/settings"),
      tabs: [...document.querySelectorAll("#settings [data-tab]")].map((b) => [
        b.dataset.tab,
        b.classList.contains("active"),
        b.querySelector(".lt-tag")?.textContent.trim() ?? "",
      ]),
      hash: location.hash,
      slots: [...document.querySelectorAll("#settings [data-slot]")].map((c) => [
        c.dataset.slot,
        c.querySelector(".lt-card-head span")?.textContent.trim(),
        [...c.querySelectorAll("label")].map((l) => l.textContent.trim()),
        [...c.querySelectorAll("button")].map((b) => b.textContent.trim()),
        c.querySelector("[data-note]")?.textContent.trim() ?? "",
      ]),
      // 接口形态的两个选项带专有名词（TEI / Cohere），单列出来单独核
      format: (() => {
        const sel = document.querySelector('#settings [data-slot="reranker"] select[name="format"]');
        return sel ? [sel.value, [...sel.options].map((o) => o.textContent.trim())] : null;
      })(),
      modelHidden: document.querySelector('#settings [data-slot="reranker"] [data-field="reranker.model"]')?.hidden ?? null,
      latin: [...document.querySelectorAll("#settings label, #settings .lt-card-head span, #settings select option, #settings .lt-tag, #settings [data-tab]")]
        .filter((x) => !x.closest('[data-field="reranker.format"]'))
        .map((x) => x.textContent.trim()).filter((x) => /[A-Za-z]/.test(x)),
      banner: !!document.querySelector("#settings [data-restart]"),
    }));
    check(
      "系统设置：五个页签各带来源标签，缺省落在主模型、网址记着页签",
      shape.tabs.map((t) => t[0]).join() === "chat,chat_small,embedding,reranker,vision"
        && shape.tabs.every((t) => t[2] === "未配置")
        && shape.tabs.filter((t) => t[1]).map((t) => t[0]).join() === "chat"
        && shape.hash === "#chat",
      JSON.stringify([shape.tabs, shape.hash]),
    );
    check(
      "系统设置：一次只显示当前页签的那张卡片",
      (await visibleSlots(page)).join() === "chat" && shape.slots.length === 5,
      JSON.stringify([await visibleSlots(page), shape.slots.length]),
    );
    check(
      "系统设置：管理菜单有「系统设置」，每个槽位带名称、字段与操作",
      shape.menu.length === 1 && shape.menu[0][1] === "系统设置"
        && shape.slots.map((s) => s[0]).join() === "chat,chat_small,embedding,reranker,vision"
        && shape.slots.filter((s) => s[0] !== "reranker").every((s) => s[2].slice(0, 2).join("|") === "服务地址|模型名")
        && shape.slots.every((s) => s[2][0] === "服务地址" && s[2].includes("访问密钥"))
        && shape.slots.every((s) => s[3].includes("测试连接") && s[3].includes("保存")),
      JSON.stringify(shape),
    );
    // 形态选项里的英文只许是登记过的专有名词（与字典例外表同口径）
    const FORMAT_NAMES = ["TEI", "Hugging", "Face", "Cohere", "Jina", "Xinference", "omlx"];
    const formatLatin = (shape.format?.[1] ?? []).join(" ").match(/[A-Za-z]+/g) ?? [];
    check(
      "系统设置：重排槽有接口形态下拉（TEI 缺省 / Cohere 两项），TEI 形态下不出模型名",
      shape.format?.[0] === "tei" && shape.format[1].length === 2
        && /^TEI/.test(shape.format[1][0]) && /^Cohere/.test(shape.format[1][1])
        && formatLatin.every((w) => FORMAT_NAMES.includes(w))
        && shape.modelHidden === true,
      JSON.stringify(shape.format) + ` modelHidden=${shape.modelHidden} latin=${formatLatin.join(",")}`,
    );
    check(
      "系统设置：槽位名称、字段、选项、按钮纯中文（不中英混排）；未保存改动时无重启提示",
      shape.latin.length === 0 && !shape.banner,
      JSON.stringify({ latin: shape.latin, banner: shape.banner }),
    );
    const dims = (await api("/api/system/settings/llm")).json.vector_dims;
    const embedNote = await page.$eval('#settings [data-slot="embedding"]', (c) => c.textContent);
    check("系统设置：向量模型一栏注明本库锁定的向量维度", String(dims).length > 0 && embedNote.includes(`${dims}`), `${dims}`);

    // 切页签：显示对应卡片、网址同步；没保存的输入切走再切回还在
    const chat = '#settings [data-slot="chat"]';
    await page.fill(`${chat} [name="model"]`, "draft-keep");
    await page.click('#settings [data-tab="vision"]');
    const switched = { hash: await page.evaluate(() => location.hash), visible: await visibleSlots(page) };
    await page.click('#settings [data-tab="chat"]');
    const draftKept = await page.$eval(`${chat} [name="model"]`, (el) => el.value);
    check(
      "系统设置：切页签 → 显示对应卡片、网址同步；没保存的输入切走再切回还在",
      switched.hash === "#vision" && switched.visible.join() === "vision" && draftKept === "draft-keep",
      JSON.stringify([switched, draftKept]),
    );

    // 行内校验：地址留空提交 → 字段下报错，不发请求
    await page.fill(`${chat} [name="base_url"]`, "");
    await page.fill(`${chat} [name="model"]`, "probe-model");
    await page.click(`${chat} button[type="submit"]`);
    await sleep(200);
    const bad = await page.evaluate((sel) => {
      const f = document.querySelector(`${sel} [data-field="chat.base_url"] .lt-field-error`);
      return { shown: !!f && f.getBoundingClientRect().height > 0, text: f?.textContent.trim() ?? "" };
    }, chat);
    check("系统设置：地址不合法 → 行内报错、不发请求", bad.shown && /地址/.test(bad.text) && puts.length === 0, JSON.stringify(bad) + ` puts=${puts.length}`);

    // 保存：整槽写入（密钥随请求明文一次，之后只回尾号）
    await page.fill(`${chat} [name="base_url"]`, "http://127.0.0.1:9/v1");
    await page.fill(`${chat} [name="api_key"]`, "sk-test-1234567890");
    await page.click(`${chat} button[type="submit"]`);
    await page.waitForFunction((sel) => {
      const c = document.querySelector(sel);
      return c?.querySelector("[data-source]")?.textContent.includes("系统设置");
    }, chat, { timeout: 10000 });
    const afterSave = (await api("/api/system/settings/llm")).json;
    const dom = await page.content();
    check(
      "系统设置：保存后存库（读接口只回「已设置」与尾号）、卡片标「来自系统设置」、热加载即时生效（无重启提示）",
      puts.length === 1 && puts[0].chat?.model === "probe-model" && puts[0].chat?.api_key === "sk-test-1234567890"
        && afterSave.saved.chat?.api_key_set === true && afterSave.saved.chat?.api_key_hint === "…7890"
        && !("restart_required" in afterSave)
        && afterSave.running?.chat?.model === "probe-model"
        && !dom.includes("sk-test-1234567890")
        && !dom.includes("data-restart"),
      JSON.stringify([puts[0], afterSave.saved.chat, afterSave.running?.chat?.model]),
    );

    // 密钥留空再保存 = 沿用已存密钥；测试连接不带已存密钥明文、结果页内可见
    await page.fill(`${chat} [name="model"]`, "probe-model-2");
    await page.click(`${chat} button[type="submit"]`);
    await page.waitForFunction(() => document.querySelector('#settings [data-slot="chat"] [name="model"]')?.value === "probe-model-2", null, { timeout: 10000 });
    const kept = (await api("/api/system/settings/llm")).json.saved.chat;
    await page.click(`${chat} [data-op="test"]`);
    await page.waitForFunction((sel) => /连接/.test(document.querySelector(`${sel} [data-result]`)?.textContent ?? ""), chat, { timeout: 30000 });
    const testOut = await page.$eval(`${chat} [data-result]`, (el) => ({ text: el.textContent.trim(), ok: el.classList.contains("ok") }));
    check(
      "系统设置：密钥留空保存即沿用；测试连接发未保存的表单值（不带已存密钥），失败结果页内可见",
      puts.length === 2 && !("api_key" in puts[1].chat) && kept.api_key_set === true && kept.api_key_hint === "…7890"
        && tests.length === 1 && tests[0].slot === "chat" && tests[0].config.model === "probe-model-2"
        && !("api_key" in tests[0].config) && !testOut.ok && /连接失败/.test(testOut.text),
      JSON.stringify([puts[1], kept, tests[0], testOut]),
    );

    // 清除密钥：显式清空（请求带空串）
    await page.click(`${chat} [data-op="clearkey"]`);
    const clearHint = await page.$eval(`${chat} [data-keyhint]`, (el) => el.textContent.trim());
    await page.click(`${chat} button[type="submit"]`);
    await page.waitForFunction((sel) => !/尾号/.test(document.querySelector(`${sel} [data-keyhint]`)?.textContent ?? ""), chat, { timeout: 10000 });
    const noKey = (await api("/api/system/settings/llm")).json.saved.chat;
    check(
      "系统设置：清除密钥 → 保存后不再带密钥",
      /不带密钥/.test(clearHint) && puts.length === 3 && puts[2].chat?.api_key === "" && noKey.api_key_set === false,
      JSON.stringify([puts[2]?.chat, noKey]),
    );

    // 清除覆盖：确认后整槽回配置文件基线
    await page.click(`${chat} [data-op="clear"]`);
    await page.waitForSelector("#lt-confirm[open]");
    await page.click("#lt-confirm .lt-modal-foot button.primary");
    await page.waitForFunction((sel) => document.querySelector(`${sel} [data-source]`)?.textContent.includes("未配置"), chat, { timeout: 10000 });
    const cleared = (await api("/api/system/settings/llm")).json;
    check(
      "系统设置：清除覆盖（确认框）→ 该槽回到配置文件基线",
      puts.at(-1)?.chat === null && cleared.saved.chat === null,
      JSON.stringify([puts.at(-1), cleared.saved.chat]),
    );

    // 重排槽：假端点两种形状——Cohere 形态收 documents、TEI 形态收 texts，
    // 形状不符回 422（真服务就是这样拒的）
    const rerankCalls = [];
    const rerankFake = http.createServer((req, res) => {
      let raw = "";
      req.on("data", (c) => { raw += c; });
      req.on("end", () => {
        let body = null;
        try { body = raw ? JSON.parse(raw) : {}; } catch { /* 非 JSON 体 */ }
        rerankCalls.push({ url: req.url, body, auth: req.headers.authorization ?? null });
        const reply = (code, payload) => {
          res.writeHead(code, { "content-type": "application/json" });
          res.end(JSON.stringify(payload));
        };
        if (req.url === "/v1/rerank" && Array.isArray(body?.documents)) {
          reply(200, { results: [{ index: 0, relevance_score: 0.9 }, { index: 1, relevance_score: 0.1 }] });
        } else if (req.url === "/rerank" && Array.isArray(body?.texts)) {
          reply(200, [{ index: 0, score: 0.9 }, { index: 1, score: 0.1 }]);
        } else {
          reply(422, { detail: "shape mismatch" });
        }
      });
    });
    await new Promise((r) => rerankFake.listen(0, "127.0.0.1", r));
    const rerankBase = `http://127.0.0.1:${rerankFake.address().port}`;
    const waitResult = (sel) =>
      page.waitForFunction((s) => /连接/.test(document.querySelector(`${s} [data-result]`)?.textContent ?? ""), sel, { timeout: 30000 });
    const readResult = (sel) =>
      page.$eval(`${sel} [data-result]`, (el) => ({ text: el.textContent.trim(), ok: el.classList.contains("ok") }));

    // Cohere 形态：切形态出模型名；测试连接按该形态发请求并打通
    await page.click('#settings [data-tab="reranker"]');
    const rr = '#settings [data-slot="reranker"]';
    await page.selectOption(`${rr} select[name="format"]`, "cohere");
    const modelShown = await page.$eval(`${rr} [data-field="reranker.model"]`, (el) => !el.hidden);
    await page.fill(`${rr} [name="base_url"]`, `${rerankBase}/v1`);
    await page.fill(`${rr} [name="model"]`, "bge-reranker-v2-m3");
    await page.fill(`${rr} [name="api_key"]`, "sk-rerank-1234567890");
    await page.click(`${rr} [data-op="test"]`);
    await waitResult(rr);
    const rrTest = await readResult(rr);
    const rrReq = rerankCalls.at(-1) ?? {};
    check(
      "系统设置：重排选 Cohere 形态 → 出模型名；测试连接按该形态发请求（带模型名与密钥）并打通",
      modelShown && rrTest.ok && /连接成功/.test(rrTest.text)
        && rrReq.url === "/v1/rerank" && Array.isArray(rrReq.body?.documents)
        && rrReq.body?.model === "bge-reranker-v2-m3" && rrReq.auth === "Bearer sk-rerank-1234567890",
      JSON.stringify([modelShown, rrTest, rrReq.url, rrReq.body, rrReq.auth]),
    );

    // 保存：形态随表单入库；页签标签随之变；带页签的网址刷新后表单回填已存形态
    await page.click(`${rr} button[type="submit"]`);
    await page.waitForFunction(() => document.querySelector('#settings [data-tab="reranker"] .lt-tag')?.textContent.includes("系统设置"), null, { timeout: 10000 });
    const rrSaved = (await api("/api/system/settings/llm")).json.saved.reranker;
    const rrPut = puts.at(-1)?.reranker ?? {};
    check(
      "系统设置：重排保存 → 形态入库、页签标签变「来自系统设置」",
      rrPut.format === "cohere" && rrPut.model === "bge-reranker-v2-m3"
        && rrSaved?.format === "cohere" && rrSaved?.model === "bge-reranker-v2-m3"
        && rrSaved?.api_key_hint === "…7890",
      JSON.stringify([rrPut, rrSaved]),
    );
    await page.reload();
    await page.waitForSelector(`${rr} select[name="format"]`);
    const afterReload = await page.evaluate((sel) => ({
      hash: location.hash,
      format: document.querySelector(`${sel} select[name="format"]`)?.value,
      model: document.querySelector(`${sel} [name="model"]`)?.value,
      keyHint: document.querySelector(`${sel} [data-keyhint]`)?.textContent.trim() ?? "",
    }), rr);
    check(
      "系统设置：带页签的网址刷新后仍落在重排页签，已存形态 / 模型名 / 密钥提示回填",
      afterReload.hash === "#reranker" && (await visibleSlots(page)).join() === "reranker"
        && afterReload.format === "cohere" && afterReload.model === "bge-reranker-v2-m3"
        && /尾号 …7890/.test(afterReload.keyHint) && /留空则保持不变/.test(afterReload.keyHint),
      JSON.stringify(afterReload),
    );

    // 直达链接按网址落页签；页内只改锚点同样切换
    await page.goto(`${base}/app/settings#vision`);
    // 首页签的卡片此时是隐藏的（当前页签是视觉）——只等元素挂上
    await page.waitForSelector("#settings [data-slot]", { state: "attached" });
    const deep = { hash: await page.evaluate(() => location.hash), visible: await visibleSlots(page) };
    await page.evaluate(() => { location.hash = "#reranker"; });
    const deep2 = { hash: await page.evaluate(() => location.hash), visible: await visibleSlots(page) };
    check(
      "系统设置：直达链接按网址落页签；页内只改锚点同样切换",
      deep.hash === "#vision" && deep.visible.join() === "vision"
        && deep2.hash === "#reranker" && deep2.visible.join() === "reranker",
      JSON.stringify([deep, deep2]),
    );

    // TEI 形态：没有模型名概念——字段收起、请求不带模型名，照样能测通
    await page.selectOption(`${rr} select[name="format"]`, "tei");
    const teiHidden = await page.$eval(`${rr} [data-field="reranker.model"]`, (el) => el.hidden);
    await page.fill(`${rr} [name="base_url"]`, rerankBase);
    await page.click(`${rr} [data-op="test"]`);
    await waitResult(rr);
    const teiTest = await readResult(rr);
    const teiProbe = tests.at(-1) ?? {};
    const teiReq = rerankCalls.at(-1) ?? {};
    check(
      "系统设置：重排切回 TEI 形态 → 模型名收起；表单与请求都不带模型名，测试连接照样打通",
      teiHidden && !("model" in teiProbe.config) && teiProbe.config?.format === "tei"
        && teiTest.ok && teiReq.url === "/rerank" && Array.isArray(teiReq.body?.texts)
        && !("model" in (teiReq.body ?? {})),
      JSON.stringify([teiHidden, teiProbe, teiTest, teiReq.url, teiReq.body]),
    );
    const teiPut = page.waitForResponse((r) => r.request().method() === "PUT" && new URL(r.url()).pathname === "/api/system/settings/llm");
    await page.click(`${rr} button[type="submit"]`);
    await teiPut;
    await sleep(300); // 等卡片按保存结果重画
    const teiSaved = (await api("/api/system/settings/llm")).json.saved.reranker;
    check(
      "系统设置：TEI 形态保存 → 不要求模型名，形态入库",
      !("model" in (puts.at(-1)?.reranker ?? {})) && puts.at(-1)?.reranker?.format === "tei"
        && teiSaved?.format === "tei",
      JSON.stringify([puts.at(-1)?.reranker, teiSaved]),
    );

    // 清除重排覆盖：页签标签回「未配置」
    await page.click(`${rr} [data-op="clear"]`);
    await page.waitForSelector("#lt-confirm[open]");
    await page.click("#lt-confirm .lt-modal-foot button.primary");
    await page.waitForFunction(() => document.querySelector('#settings [data-tab="reranker"] .lt-tag')?.textContent.includes("未配置"), null, { timeout: 10000 });
    const rrCleared = (await api("/api/system/settings/llm")).json.saved.reranker;
    check("系统设置：清除重排覆盖（确认框）→ 页签标签回「未配置」", puts.at(-1)?.reranker === null && rrCleared === null, JSON.stringify([puts.at(-1), rrCleared]));

    // 向量槽：更换模型并保存 → 卡片里提示强制重嵌并给出命令（库里已有向量
    // 仍是旧模型算的，缺行回填管不到）；首次配置不出提示；没换模型再保存
    // 不堆叠；清除覆盖后提示消失
    const putLlm = () => page.waitForResponse((r) => r.request().method() === "PUT" && new URL(r.url()).pathname === "/api/system/settings/llm", { timeout: 15000 });
    await page.click('#settings [data-tab="embedding"]');
    const emb = '#settings [data-slot="embedding"]';
    await page.fill(`${emb} [name="base_url"]`, "http://127.0.0.1:9/v1");
    await page.fill(`${emb} [name="model"]`, "embed-old");
    let saved = putLlm();
    await page.click(`${emb} button[type="submit"]`);
    await saved;
    await page.waitForFunction((sel) => document.querySelector(sel)?.querySelector("[data-source]")?.textContent.includes("系统设置"), emb, { timeout: 10000 });
    const hintAfterFirst = await page.$$(`${emb} [data-reembed-hint]`);
    await page.fill(`${emb} [name="model"]`, "embed-new");
    saved = putLlm();
    await page.click(`${emb} button[type="submit"]`);
    await saved;
    await page.waitForFunction((sel) => {
      const c = document.querySelector(sel);
      return c?.querySelector('[name="model"]')?.value === "embed-new" && !c?.querySelector('button[type="submit"]')?.disabled;
    }, emb, { timeout: 10000 });
    const hint = await page.$eval(`${emb} [data-reembed-hint]`, (el) => ({
      text: el.textContent.trim(),
      code: el.querySelector("code")?.textContent.trim() ?? "",
      shown: el.getBoundingClientRect().height > 0,
    }));
    saved = putLlm();
    await page.click(`${emb} button[type="submit"]`);
    await saved;
    await page.waitForFunction((sel) => !document.querySelector(sel)?.querySelector('button[type="submit"]')?.disabled, emb, { timeout: 10000 });
    const hintCount = await page.$$eval(`${emb} [data-reembed-hint]`, (els) => els.length);
    await page.click(`${emb} [data-op="clear"]`);
    await page.waitForSelector("#lt-confirm[open]");
    await page.click("#lt-confirm .lt-modal-foot button.primary");
    await page.waitForFunction((sel) => document.querySelector(sel)?.querySelector("[data-source]")?.textContent.includes("未配置"), emb, { timeout: 10000 });
    const hintAfterClear = await page.$$(`${emb} [data-reembed-hint]`);
    check(
      "系统设置：更换向量模型并保存 → 提示强制重嵌并给出命令；首次配置不出提示、没换模型再保存不堆叠、清除后消失",
      hintAfterFirst.length === 0 && hint.shown && /旧模型/.test(hint.text) && hint.code === "lingtai embed --force"
        && hintCount === 1 && hintAfterClear.length === 0 && puts.at(-1)?.embedding === null,
      JSON.stringify({ hint, hintCount, afterFirst: hintAfterFirst.length, afterClear: hintAfterClear.length }),
    );
    // 清除覆盖后回落到配置文件里的另一个向量模型：同样是「换了向量模型」
    // （库里的向量仍是覆盖那个模型算的）→ 提示照出。这一段要配置文件里有
    // 向量模型基线：重启 serve 带上 [llm.embedding]
    const hintShown = () => page.$eval(`${emb} [data-reembed-hint]`, (el) => el.getBoundingClientRect().height > 0).catch(() => false);
    await ctx.serve.stop();
    ctx.serve.extraToml = ["[llm.embedding]", 'base_url = "http://127.0.0.1:9/v1"', 'model = "baseline-embed"'];
    await ctx.serve.start();
    await page.reload();
    await page.waitForFunction(
      (sel) => document.querySelector(sel)?.querySelector("[data-source]")?.textContent.includes("配置文件"),
      emb, { timeout: 15000 },
    );
    const hintOnBaseline = await hintShown();
    await page.fill(`${emb} [name="base_url"]`, "http://127.0.0.1:9/v1");
    await page.fill(`${emb} [name="model"]`, "embed-override");
    saved = putLlm();
    await page.click(`${emb} button[type="submit"]`);
    await saved;
    await page.waitForFunction((sel) => {
      const c = document.querySelector(sel);
      return c?.querySelector('[name="model"]')?.value === "embed-override" && !c?.querySelector('button[type="submit"]')?.disabled;
    }, emb, { timeout: 10000 });
    const hintOnOverride = await hintShown();
    await page.click(`${emb} [data-op="clear"]`);
    await page.waitForSelector("#lt-confirm[open]");
    const clearedToBaseline = putLlm();
    await page.click("#lt-confirm .lt-modal-foot button.primary");
    await clearedToBaseline;
    await page.waitForFunction(
      (sel) => document.querySelector(sel)?.querySelector("[data-source]")?.textContent.includes("配置文件"),
      emb, { timeout: 10000 },
    );
    await sleep(400);
    const hintAfterClearToBaseline = await hintShown();
    check(
      "系统设置：清除向量模型覆盖、回落到配置文件里的另一个模型 → 同样提示强制重嵌",
      hintOnBaseline === false && hintOnOverride && hintAfterClearToBaseline
        && puts.at(-1)?.embedding === null,
      JSON.stringify({ hintOnBaseline, hintOnOverride, hintAfterClearToBaseline, lastPut: puts.at(-1) }),
    );
    // 收尾：撤掉基线，后续段落回到没有模型基线的 serve
    await ctx.serve.stop();
    ctx.serve.extraToml = [];
    await ctx.serve.start();
    await new Promise((r) => rerankFake.close(r));
    await page.screenshot({ path: path.join(shots, "console-settings.png"), fullPage: true });
    await page.context().close();
  });

  // ---- I. 其余模块的表单弹框同一套规范（交接单：新建 / 改派） ----
  await scene("console-handoff", [], async () => {
    const page = await openApp("console-handoff", "/app/handoffs", "#btn-new");
    let posts = 0;
    page.on("request", (r) => {
      if (r.method() === "POST" && new URL(r.url()).pathname === "/api/handoffs") posts += 1;
    });
    await page.click("#btn-new");
    await page.waitForSelector("#lt-modal-form[open]");
    const s = await dialogShape(page, "#lt-modal-form");
    check(
      "交接单：新建弹框走标准壳——宽 520、标题左上无图标、底栏「关闭 / 保存」",
      s?.width === 520 && s.title === "新建交接单" && !s.headIcon && s.closeVisible
        && s.footAlign === "flex-end" && s.buttons.join("|") === "关闭|保存",
      JSON.stringify(s),
    );
    const labels = await page.evaluate(() => [...document.querySelectorAll("#lt-modal-form .lt-field > label")].map((l) => l.textContent.trim()));
    check(
      "交接单：表单字段纯中文（受赠人 / 团队池 / 受赠机器 / 受赠代理 / 续交的上一份交接单 / 现状 / 决策 / 后续步骤 / 注意事项）",
      labels.join("|") === "受赠人|团队池|受赠机器|受赠代理|续交的上一份交接单|*现状（一行一句）|*决策（一行一条）|*后续步骤（一行一条）|*注意事项（一行一条）",
      labels.join("|"),
    );
    await page.fill('#lt-modal-form [name="to_user"]', "bob");
    await page.click("#modal-ok");
    await sleep(200);
    const errs = await page.evaluate(() => [...document.querySelectorAll("#lt-modal-form .lt-field-error")]
      .filter((e) => e.getBoundingClientRect().height > 0).map((e) => e.textContent.trim()));
    check(
      "交接单：只填受赠人提交 → 四个必填长文本各自行内报错、弹框不关、不发请求",
      errs.length === 4 && errs.every((x) => x.includes("请输入")) && posts === 0
        && !!(await page.$("#lt-modal-form[open]")),
      JSON.stringify(errs) + ` posts=${posts}`,
    );
    await page.click("#lt-modal-form .lt-modal-close");
    await page.waitForFunction(() => !document.querySelector("#lt-modal-form[open]"));
    await page.context().close();
  });
  // ---- J. 人读姓名与原文可读性：所有者 / 收发人显示姓名；超管可读他人底账行 ----
  await scene("console-people", [], async () => {
    // 建号（带姓名）→ 以其身份落一条底账 → 超管自己落一条、发给 TA 一张交接单
    const seed = async (path, opts, token) => {
      const r = await api(path, opts, token);
      if (r.status >= 300) throw new Error(`seed ${path} failed ${r.status} ${r.text}`);
      return r;
    };
    await seed("/api/users", {
      method: "POST", body: JSON.stringify({ username: "dana", display_name: "达娜" }),
    });
    const dana = (await seed("/api/users/dana/reset-token", { method: "POST" })).json.token;
    const cap = await seed("/api/transcripts", {
      method: "POST",
      body: JSON.stringify({
        machine: "mac-9", project: "lingtai", session_id: "sess-dana-1", agent: "claude-code",
        content: "达娜的一次会话记录。",
      }),
    }, dana);
    await seed("/api/transcripts", {
      method: "POST",
      body: JSON.stringify({
        machine: "mac-1", project: "lingtai", session_id: "sess-admin-1", agent: "claude-code",
        content: "管理员自己的一次会话记录。",
      }),
    });
    const handoff = await seed("/api/handoffs", {
      method: "POST",
      body: JSON.stringify({
        to_user: "dana", from_machine: "mac-9", from_agent: "claude-code",
        note: { state: "s", decisions: "d", next_steps: "n", pitfalls: "p" },
        docs: [], memory_snapshots: [], session_refs: [],
      }),
    });

    // 超管视角的清单：他人的行显示姓名、是可点进详情的链接、不再带「仅本人可读」标
    const page = await openApp("console-people", "/app/transcripts", ".lt-table tbody tr");
    const rows = await page.evaluate((sids) =>
      [...document.querySelectorAll(".lt-table tbody tr")]
        .filter((tr) => sids.some((s) => tr.textContent.includes(s)))
        .map((tr) => {
          const who = tr.querySelector("td:nth-child(2) [data-user]");
          return {
            sid: sids.find((s) => tr.textContent.includes(s)) ?? null,
            user: who?.dataset.user ?? null,
            name: who?.textContent.trim() ?? null,
            title: who?.getAttribute("title") ?? null,
            link: tr.classList.contains("rowlink"),
            x: tr.dataset.x ?? null,
            tag: tr.querySelector("td:nth-child(2) .lt-tag")?.textContent.trim() ?? null,
          };
        }), ["sess-dana-1", "sess-admin-1"]);
    const otherRow = rows.find((r) => r.sid === "sess-dana-1") ?? null;
    const ownRow = rows.find((r) => r.sid === "sess-admin-1") ?? null;
    check(
      "会话底账：他人的行显示姓名，是可点进详情的链接、不带任何不可读标记（超管可读他人底账）",
      otherRow?.name === "达娜" && otherRow.title === "dana" && otherRow.tag === null
        && otherRow.link === true && typeof otherRow.x === "string" && otherRow.x.length > 0,
      JSON.stringify(otherRow),
    );
    check(
      "会话底账：本人的行照常是可点进详情的链接",
      ownRow?.link === true && typeof ownRow.x === "string" && ownRow.x.length > 0,
      JSON.stringify(ownRow),
    );
    await page.screenshot({ path: path.join(shots, "console-people-transcripts.png"), fullPage: true });

    // 超管点他人的行 → 详情页读到原文（界面不再落 404）
    await page.click(`.lt-table tbody tr[data-x="${cap.json.id}"]`);
    await page.waitForSelector(".kv", { timeout: 8000 }).catch(() => {});
    const superReadsOther = await page.evaluate(() => ({
      path: location.pathname,
      body: document.body.innerText,
      owner: document.querySelector(".kv [data-user]")?.dataset.user ?? null,
    }));
    check(
      "会话详情：超管点他人的行能读到原文与所有者姓名",
      superReadsOther.path === "/app/transcripts/detail"
        && superReadsOther.body.includes("达娜的一次会话记录。") && superReadsOther.owner === "dana",
      JSON.stringify({ path: superReadsOther.path, owner: superReadsOther.owner }),
    );
    await page.screenshot({ path: path.join(shots, "console-people-transcript-other.png"), fullPage: true });

    // 服务端口到端：超管读他人行 200；普通用户读他人行仍是 404（租户门不因超管通道而松）
    const superGet = await api(`/api/transcripts/${cap.json.id}`);
    const ownerGet = await api(`/api/transcripts/${cap.json.id}`, {}, dana);
    await api("/api/users", { method: "POST", body: JSON.stringify({ username: "erin", display_name: "艾琳" }) });
    const erin = (await api("/api/users/erin/reset-token", { method: "POST" })).json.token;
    const thirdGet = await api(`/api/transcripts/${cap.json.id}`, {}, erin);
    check(
      "底账读门：超管读他人行 200；本人读本人行 200；第三方读他人行 404",
      superGet.status === 200 && superGet.json.content === "达娜的一次会话记录。"
        && ownerGet.status === 200 && thirdGet.status === 404,
      JSON.stringify({ super: superGet.status, owner: ownerGet.status, third: thirdGet.status }),
    );

    // 详情页：所有者本人视角
    const own = await newPage(browser, "console-people-owner");
    await own.goto(base + (await codeLoginUrl("dana")));
    await own.waitForSelector(".lt-sider nav");
    await own.goto(base + `/app/transcripts/detail?id=${cap.json.id}`);
    await own.waitForSelector(".kv", { timeout: 8000 }).catch(() => {});
    const detailOwner = await own.evaluate(() => {
      const el = document.querySelector(".kv [data-user]");
      return el ? { text: el.textContent.trim(), user: el.dataset.user } : null;
    });
    check(
      "会话详情：所有者本人看到的是自己的姓名",
      detailOwner?.text === "达娜" && detailOwner.user === "dana",
      JSON.stringify(detailOwner),
    );
    await own.context().close();

    // 交接单：收发人与详情里的受赠人
    const who = (sel) => page.evaluate((s) => {
      const el = document.querySelector(s);
      return el
        ? { text: el.textContent.trim(), user: el.dataset.user, title: el.getAttribute("title") }
        : null;
    }, sel);
    await page.goto(base + "/app/handoffs");
    await page.waitForSelector(`.lt-table tbody tr[data-x="${handoff.json.id}"]`, { timeout: 8000 });
    const pair = await page.evaluate((id) =>
      [...document.querySelectorAll(`.lt-table tbody tr[data-x="${id}"] td:nth-child(2) [data-user]`)]
        .map((e) => [e.dataset.user, e.textContent.trim()]), handoff.json.id);
    check(
      "交接单：收发人显示姓名（姓名未登记的一侧回落用户名）",
      pair.length === 2 && pair.some(([u, n]) => u === "dana" && n === "达娜"),
      JSON.stringify(pair),
    );
    await page.click(`.lt-table tbody tr[data-x="${handoff.json.id}"]`);
    await page.waitForSelector(".kv", { timeout: 8000 }).catch(() => {});
    const to = await who(".kv [data-user='dana']");
    check("交接单详情：受赠人显示姓名", to?.text === "达娜", JSON.stringify(to));
    await page.context().close();

    // 非超管视角的同事姓名：同队成员经 /api/me/peers 进入姓名表
    await seed("/api/users", { method: "POST", body: JSON.stringify({ username: "fay", display_name: "费伊" }) });
    const fay = (await seed("/api/users/fay/reset-token", { method: "POST" })).json.token;
    await seed("/api/teams", { method: "POST", body: JSON.stringify({ code: "peers", name: "同侪团队" }) });
    for (const u of ["dana", "fay"]) {
      await seed(`/api/teams/team%3Apeers/members/${u}`, {
        method: "PUT", body: JSON.stringify({ role: "writer" }),
      });
    }
    const h2 = await seed("/api/handoffs", {
      method: "POST",
      body: JSON.stringify({
        to_user: "dana", from_machine: "mac-9", from_agent: "claude-code",
        note: { state: "s", decisions: "d", next_steps: "n", pitfalls: "p" },
        docs: [], memory_snapshots: [], session_refs: [],
      }),
    }, fay);
    const danaPage = await openApp("console-peers", "/app/handoffs", `.lt-table tbody tr[data-x="${h2.json.id}"]`);
    const fromName = await danaPage.evaluate((id) =>
      document.querySelector(`.lt-table tbody tr[data-x="${id}"] td:nth-child(2) [data-user="fay"]`)?.textContent.trim() ?? null, h2.json.id);
    check(
      "交接单：非超管看得到同队同事的姓名（/api/me/peers 进姓名表）",
      fromName === "费伊",
      JSON.stringify(fromName),
    );
    await danaPage.context().close();
  });
  // ---- K. 溯源指针链接：记忆详情页 → 会话详情页（指针径带 owner=范围所有者） ----
  await scene("console-pointer", ["console-people"], async () => {
    const me = (await api("/api/me/profile")).json.username;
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
    const href = await page.evaluate(() =>
      document.querySelector('a[href*="/app/transcripts/detail"]')?.getAttribute("href") ?? "");
    check(
      "记忆详情：本人范围的溯源链接带 owner=本人",
      href.includes(`owner=${me}`),
      JSON.stringify({ href, me }),
    );
    await page.click('a[href*="/app/transcripts/detail"]');
    await page.waitForSelector(".kv", { timeout: 8000 }).catch(() => {});
    const shown = await page.evaluate(() => ({
      path: location.pathname,
      // 元信息块逐项（行号 / 所有者 / 会话 …）拼成一行
      kv: [...document.querySelectorAll(".kv")].map((e) => e.textContent.replace(/\s+/g, " ").trim()).join(" | "),
    }));
    check(
      "记忆详情：溯源指针链接能打开会话详情（指针径自带 owner，不再 400）",
      shown.path === "/app/transcripts/detail" && !!shown.kv && shown.kv.includes("sess-admin-1"),
      JSON.stringify(shown),
    );
    await page.screenshot({ path: path.join(shots, "console-pointer-transcript.png"), fullPage: true });
    await page.context().close();

    // 他人个人范围的记忆：链接带范围所有者，超管顺着读得到那条会话的当前原文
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
    const href2 = await page2.evaluate(() =>
      document.querySelector('a[href*="/app/transcripts/detail"]')?.getAttribute("href") ?? "");
    check("记忆详情：他人范围的溯源链接带 owner=范围所有者", href2.includes("owner=dana"), JSON.stringify({ href2 }));
    await page2.click('a[href*="/app/transcripts/detail"]');
    await page2.waitForSelector(".kv", { timeout: 8000 }).catch(() => {});
    const shown2 = await page2.evaluate(() => ({
      path: location.pathname,
      body: document.body.innerText,
      owner: document.querySelector(".kv [data-user]")?.dataset.user ?? null,
    }));
    check(
      "会话详情：超管顺着他人范围的溯源链接读到那条会话的原文",
      shown2.path === "/app/transcripts/detail"
        && shown2.body.includes("达娜的一次会话记录。") && shown2.owner === "dana",
      JSON.stringify({ path: shown2.path, owner: shown2.owner }),
    );
    await page2.context().close();
  });

  // ---- 审计摘要的治理位：两个应用类型的摘要把目标置顶位与
  // 知情位前置，再是提案与目标的短 id；存量事件（没有知情位键）不出知情 tag ----
  await scene("console-audit-brief", [], async () => {
    const mkRow = async (title) => {
      const r = await api("/api/memories", {
        method: "POST",
        body: JSON.stringify({ type: "semantic", title, body: `${title} 的正文，用于浏览器级验证。`, scope: "team:demo" }),
      });
      if (r.status >= 300) throw new Error("seed failed " + r.status + " " + r.text);
      const a = await api(`/api/memories/${r.json.id}/status`, {
        method: "POST", body: JSON.stringify({ status: "active" }),
      });
      if (a.status >= 300) throw new Error("approve seed failed " + a.status + " " + a.text);
      return r.json.id;
    };
    const propose = async (target, body) => {
      const r = await api(`/api/memories/${target}/edit-proposal`, { method: "POST", body: JSON.stringify({ body }) });
      if (r.status >= 300) throw new Error("proposal seed failed " + r.status + " " + r.text);
      return r.json.id;
    };
    // 两条应用事件：知情批准置顶目标上的提案（目标已置顶 + 带键）、不带键的批准
    const pinnedT = await mkRow("审计摘要 · 置顶目标");
    const pin = await api(`/api/memories/${pinnedT}`, { method: "PATCH", body: JSON.stringify({ pinned: true }) });
    if (pin.status >= 300) throw new Error("pin seed failed " + pin.status + " " + pin.text);
    const informedP = await propose(pinnedT, "审计摘要验证用的提案内容，长度足够通过校验");
    const informed = await api(`/api/memories/${informedP}/status`, {
      method: "POST",
      body: JSON.stringify({ status: "active", reason: "review batch", expected_target_pinned: true }),
    });
    if (informed.status >= 300) throw new Error("informed approval failed " + informed.status + " " + informed.text);
    const plainT = await mkRow("审计摘要 · 未置顶目标");
    const plainP = await propose(plainT, "审计摘要验证用的第二条提案内容，长度足够通过校验");
    const plain = await api(`/api/memories/${plainP}/status`, { method: "POST", body: JSON.stringify({ status: "active" }) });
    if (plain.status >= 300) throw new Error("plain approval failed " + plain.status + " " + plain.text);
    const audit = (await api("/api/audit?kind=memory.edit_applied&limit=200")).json;
    const evOf = (pid) => (audit.events ?? []).find((e) => e.payload?.proposal_id === pid);
    const informedEv = evOf(informedP);
    const plainEv = evOf(plainP);
    if (!informedEv || !plainEv) throw new Error("applied events missing " + JSON.stringify(Object.keys(audit)));

    const page = await openApp("console-audit-brief", "/app/audit", "#toolbar");
    await page.selectOption('#toolbar select[name="kind"]', "memory.edit_applied");
    await page.click('#toolbar button[type="submit"]');
    // 软等待：限时内成立 → true，超时 → false（不抛）——条件不成立落在断言上，
    // 不让套件异常中止（与页面套件 8e 段同口径）
    const eventually = (fn, arg, ms = 10000) =>
      page.waitForFunction(fn, arg, { timeout: ms }).then(() => true, () => false);
    const brief = (id) => page.evaluate((x) => {
      const td = document.querySelector(`tr[data-x="${x}"] td:nth-child(4)`);
      if (!td) return { tags: [], code: [], row: false };
      return {
        tags: [...td.querySelectorAll(".lt-tag")].map((s) => s.textContent.trim()),
        code: [...td.querySelectorAll("code")].map((c) => c.textContent.trim()),
        row: true,
      };
    }, id);
    const rowsShown = await eventually((ids) => ids.every((x) => !!document.querySelector(`tr[data-x="${x}"]`)),
      [informedEv.id, plainEv.id]);
    const ib = await brief(informedEv.id);
    check("审计摘要：知情批准置顶目标的应用事件——「目标已置顶」「知情确认」两个位 tag 在前，其后是提案与目标的短 id",
      rowsShown && ib.tags.join("|") === "目标已置顶|知情确认" && ib.code.length === 2
        && ib.code[0] === informedP.slice(0, 12) && ib.code[1] === pinnedT.slice(0, 12),
      JSON.stringify(ib));
    const pb = await brief(plainEv.id);
    check("审计摘要：不带键的批准——摘要带「无知情确认」，不出「目标已置顶」",
      rowsShown && pb.tags.join("|") === "无知情确认" && pb.code.join() === [plainP.slice(0, 12), plainT.slice(0, 12)].join(),
      JSON.stringify(pb));
    // 展开行：全量载荷含知情位与调用方 reason
    await page.click(`tr[data-x="${informedEv.id}"]`);
    const detailShown = await eventually((id) => !!document.querySelector(`tr[data-detail="${id}"] pre`), informedEv.id);
    const detail = detailShown ? await page.textContent(`tr[data-detail="${informedEv.id}"] pre`) : "";
    check("审计摘要：展开行的载荷含知情位与调用方 reason",
      detailShown && detail.includes('"expected_target_pinned": true') && detail.includes('"reason": "review batch"'),
      detail.slice(0, 200));
    await page.screenshot({ path: path.join(shots, "console-audit-brief.png"), fullPage: true });
    // 存量形态：把审计应答里的知情位键摘掉再查——摘要不出任何知情 tag
    //（对照是上面同一条事件带「无知情确认」：差别只在键在不在）
    await page.route(/\/api\/audit\?/, async (route) => {
      const resp = await route.fetch();
      const body = await resp.json();
      for (const e of body.events ?? []) delete e.payload.expected_target_pinned;
      await route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify(body) });
    });
    await page.click('#toolbar button[type="submit"]');
    // 等这一行重读完成且不出知情 tag——等待条件与断言条件对齐
    const legacyDone = await eventually((id) => {
      const td = document.querySelector(`tr[data-x="${id}"] td:nth-child(4)`);
      return !!td && ![...td.querySelectorAll(".lt-tag")].some((s) => s.textContent.includes("知情"));
    }, plainEv.id);
    const legacy = await brief(plainEv.id);
    check("审计摘要：存量应用事件（载荷没有知情位键）——摘要不出任何知情 tag、短 id 照旧",
      legacyDone && legacy.tags.length === 0 && legacy.code.join() === pb.code.join(), JSON.stringify(legacy));
    await page.context().close();
  });
  // ---- 审计摘要的回滚分支：回滚落的 memories.rolled_back 在审计页有本地化标题，
  // 摘要是记忆的短 id 加回滚到的版本号与状态变化（两语）；状态名认不得的线值
  // 回落原样（不落原型链） ----
  await scene("console-audit-rollback", [], async () => {
    const title = "审计摘要 · 回滚";
    const r = await api("/api/memories", {
      method: "POST",
      body: JSON.stringify({ type: "semantic", title, body: `${title} 的正文，用于浏览器级验证。`, scope: "team:demo" }),
    });
    if (r.status >= 300) throw new Error("seed failed " + r.status + " " + r.text);
    const rid = r.json.id;
    // → active → archived（v1 = 建行时的 pending 行，v2 = 归档前的 active 快照）→ 回滚 /2
    // 恢复：恰一条回滚事件
    for (const [st, body] of [["active", {}], ["archived", { reason: "人工归档，用于浏览器级验证" }]]) {
      const x = await api(`/api/memories/${rid}/status`, { method: "POST", body: JSON.stringify({ status: st, ...body }) });
      if (x.status >= 300) throw new Error("status seed failed " + x.status + " " + x.text);
    }
    const rb = await api(`/api/memories/${rid}/rollback/2`, { method: "POST" });
    if (rb.status >= 300) throw new Error("rollback seed failed " + rb.status + " " + rb.text);
    const audit = (await api("/api/audit?kind=memories.rolled_back&limit=200")).json;
    const ev = (audit.events ?? []).find((e) => e.payload?.memory_id === rid);
    if (!ev) throw new Error("rolled_back event missing " + JSON.stringify(audit).slice(0, 300));

    const page = await openApp("console-audit-rollback", "/app/audit", "#toolbar");
    const eventually = (fn, arg, ms = 10000) =>
      page.waitForFunction(fn, arg, { timeout: ms }).then(() => true, () => false);
    const short = rid.slice(0, 12);
    // 选类型、查询、读那一行：类型列（第 2 列）与摘要列（第 4 列）的文本与短 id
    const queryAndRead = async () => {
      await page.selectOption('#toolbar select[name="kind"]', "memories.rolled_back");
      await page.click('#toolbar button[type="submit"]');
      const shown = await eventually((id) => !!document.querySelector(`tr[data-x="${id}"]`), ev.id);
      const row = await page.evaluate((x) => {
        const tr = document.querySelector(`tr[data-x="${x}"]`);
        if (!tr) return { row: false };
        return {
          row: true,
          kind: (tr.querySelector("td:nth-child(2) span")?.textContent ?? "").trim(),
          brief: (tr.querySelector("td:nth-child(4)")?.textContent ?? "").trim(),
          code: [...tr.querySelectorAll("td:nth-child(4) code")].map((c) => c.textContent.trim()),
        };
      }, ev.id);
      return { shown, ...row };
    };
    const zh = await queryAndRead();
    check("审计摘要：回滚事件的类型列是「记忆已回滚」",
      zh.shown && zh.kind === "记忆已回滚", JSON.stringify(zh));
    check("审计摘要：回滚事件的摘要以记忆的短 id 开头、点名回滚到的版本号与「禁用 → 启用」",
      zh.shown && zh.code.join() === short && zh.brief === `${short} 回滚到第 2 版：禁用 → 启用`, JSON.stringify(zh));
    // 英文：切语言 cookie 后重开页面（筛选状态不进 URL——重新选类型、查询）
    await page.context().addCookies([{ name: "lt-lang", value: "en", url: base }]);
    await page.reload();
    await page.waitForSelector("#toolbar");
    const en = await queryAndRead();
    check("审计摘要（en）：回滚事件的类型列是「Memory rolled back」",
      en.shown && en.kind === "Memory rolled back", JSON.stringify(en));
    check("审计摘要（en）：摘要以短 id 开头、点名版本号与「Archived → Active」",
      en.shown && en.code.join() === short && en.brief === `${short} Rolled back to v2: Archived → Active`, JSON.stringify(en));
    // 防御：状态名认不得的线值回落原样——把审计应答里的 from_status 改写成原型链上的
    // 键 constructor 再查；对照是上面同一条事件的真实线值 Archived（对象查表会把这种
    // 键取成函数、摘要里露出函数源码）
    await page.route(/\/api\/audit\?/, async (route) => {
      const resp = await route.fetch();
      const body = await resp.json();
      for (const e of body.events ?? []) {
        if (e.payload && e.payload.memory_id === rid) e.payload.from_status = "constructor";
      }
      await route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify(body) });
    });
    await page.click('#toolbar button[type="submit"]');
    const oddShown = await eventually((id) => {
      const td = document.querySelector(`tr[data-x="${id}"] td:nth-child(4)`);
      return !!td && (td.textContent ?? "").includes("constructor") && !(td.textContent ?? "").includes("function");
    }, ev.id);
    const odd = await page.evaluate((x) => (document.querySelector(`tr[data-x="${x}"] td:nth-child(4)`)?.textContent ?? "").trim(), ev.id);
    check("审计摘要：状态名认不得的线值回落原样——改写成 constructor 的 from_status 显示线值本身，不出函数源码",
      oddShown && odd === `${short} Rolled back to v2: constructor → Active`, odd);
    await page.context().close();
  });
  // ---- 审计摘要的恢复分支：归档行恢复转移落的 memories.restored 在审计页有本地化标题，
  // 摘要是记忆的短 id 加「从归档恢复」与状态变化（两语；状态名走与回滚那支同一个共享映射） ----
  await scene("console-audit-restore", [], async () => {
    const title = "审计摘要 · 恢复";
    const r = await api("/api/memories", {
      method: "POST",
      body: JSON.stringify({ type: "semantic", title, body: `${title} 的正文，用于浏览器级验证。`, scope: "team:demo" }),
    });
    if (r.status >= 300) throw new Error("seed failed " + r.status + " " + r.text);
    const rid = r.json.id;
    // → active → archived（v1 = 建行时的 pending 行，v2 = 归档前的 active 快照）→ POST /restore
    // 恢复转移：恰一条恢复事件（from_status 恒 archived、to_status = 归档前的 active）
    for (const [st, body] of [["active", {}], ["archived", { reason: "人工归档，用于浏览器级验证" }]]) {
      const x = await api(`/api/memories/${rid}/status`, { method: "POST", body: JSON.stringify({ status: st, ...body }) });
      if (x.status >= 300) throw new Error("status seed failed " + x.status + " " + x.text);
    }
    const rs = await api(`/api/memories/${rid}/restore`, { method: "POST" });
    if (rs.status >= 300) throw new Error("restore seed failed " + rs.status + " " + rs.text);
    const audit = (await api("/api/audit?kind=memories.restored&limit=200")).json;
    const ev = (audit.events ?? []).find((e) => e.payload?.memory_id === rid);
    if (!ev) throw new Error("restored event missing " + JSON.stringify(audit).slice(0, 300));
    if (ev.payload?.to_status !== "active") throw new Error("restore seed: to_status " + JSON.stringify(ev.payload));

    const page = await openApp("console-audit-restore", "/app/audit", "#toolbar");
    const eventually = (fn, arg, ms = 10000) =>
      page.waitForFunction(fn, arg, { timeout: ms }).then(() => true, () => false);
    const short = rid.slice(0, 12);
    // 选类型、查询、读那一行：类型列（第 2 列）与摘要列（第 4 列）的文本与短 id
    const queryAndRead = async () => {
      await page.selectOption('#toolbar select[name="kind"]', "memories.restored");
      await page.click('#toolbar button[type="submit"]');
      const shown = await eventually((id) => !!document.querySelector(`tr[data-x="${id}"]`), ev.id);
      const row = await page.evaluate((x) => {
        const tr = document.querySelector(`tr[data-x="${x}"]`);
        if (!tr) return { row: false };
        return {
          row: true,
          kind: (tr.querySelector("td:nth-child(2) span")?.textContent ?? "").trim(),
          brief: (tr.querySelector("td:nth-child(4)")?.textContent ?? "").trim(),
          code: [...tr.querySelectorAll("td:nth-child(4) code")].map((c) => c.textContent.trim()),
        };
      }, ev.id);
      return { shown, ...row };
    };
    const zh = await queryAndRead();
    check("审计摘要：恢复事件的类型列是「归档记忆已恢复」",
      zh.shown && zh.kind === "归档记忆已恢复", JSON.stringify(zh));
    check("审计摘要：恢复事件的摘要以记忆的短 id 开头、点名「从归档恢复」与「禁用 → 启用」",
      zh.shown && zh.code.join() === short && zh.brief === `${short} 从归档恢复：禁用 → 启用`, JSON.stringify(zh));
    // 英文：切语言 cookie 后重开页面（筛选状态不进 URL——重新选类型、查询）
    await page.context().addCookies([{ name: "lt-lang", value: "en", url: base }]);
    await page.reload();
    await page.waitForSelector("#toolbar");
    const en = await queryAndRead();
    check("审计摘要（en）：恢复事件的类型列是「Archived memory restored」",
      en.shown && en.kind === "Archived memory restored", JSON.stringify(en));
    check("审计摘要（en）：恢复事件的摘要以短 id 开头、点名「Restored from archive」与「Archived → Active」",
      en.shown && en.code.join() === short && en.brief === `${short} Restored from archive: Archived → Active`, JSON.stringify(en));
    await page.context().close();
  });
  // ---- L0. 列表页接共用加载助手（页面套件「列表页接共用加载助手」那一段的镜像，挑三条）：用户页首次加载答 500 的空态、
  // 非超管打开用户页的真实 403、记忆页重取失败留旧行 ----
  // 修前：首次加载失败停在骨架上（只有横幅）、403 与 500 不分家；重读先画骨架。只读不建数据（另建一个非超管账号）。
  // 放在详情页加载段之前：那一段建的账号与吊销令牌的动作不扰动它，它也不扰动前面按条数立的断言
  await scene("console-list-load", ["console-scope"], async () => {
    const lv = (page) => page.evaluate(() => ({
      empty: document.querySelector("#page-body > .lt-empty")?.textContent?.trim() ?? null,
      skeleton: document.querySelectorAll("#page-body .skeleton").length,
      spinmask: document.querySelectorAll("#page-body .lt-spinmask").length,
      refetch: document.querySelector("#page-body").classList.contains("lt-refetch"),
      rows: document.querySelectorAll("#page-body table tbody tr").length,
      banner: document.querySelector("#lt-alert")?.style.display ?? "",
      bannerText: document.querySelector("#lt-alert [data-text]")?.textContent ?? "",
    }));
    const page = await openApp("console-list-load", "/app/users", "#btn-new");
    await drain(page);
    // C1 首次加载答 500：清单读一律改写（首次加载的失败流程统一用 failGets，见 harness 里的说明；这个页面加载时只有页面主读读它），页面主体出「加载失败」的空态
    allow4xx.add("/api/users");
    const undoU = await failGets(page, "/api/users", 500, "list load probe");
    await page.goto(base + "/app/users");
    const uSeen = await waitBanner(page, "list load probe");
    const u = await lv(page);
    await drain(page);
    await undoU();
    allow4xx.delete("/api/users");
    check("用户页首次加载：清单读答 500——页面主体是「加载失败」的空态（不是骨架、不是「暂无」；失败空态带「重试」按钮，文案以其起头），原因在顶部横幅里",
      uSeen && /^加载失败/.test(u.empty ?? "") && u.skeleton === 0 && u.spinmask === 0 && u.banner === "flex" && u.bannerText === "HTTP 500 list load probe",
      JSON.stringify({ seen: uSeen, ...u }));

    // C3 重取失败留旧行：筛选表单提交起一次重读，清单读答 500 一次——旧行留着（行数不变、没有骨架），原因在顶部横幅里
    await page.goto(base + "/app/memories");
    const mReady = await page.waitForFunction(() => {
      const b = document.querySelector("#page-body");
      return !!b && b.children.length > 0 && !b.querySelector(".lt-spinmask");
    }, null, { timeout: 15000 }).then(() => true, () => false);
    await drain(page);
    const mBefore = await lv(page);
    allow4xx.add("/api/memories");
    const undoM = await failNext(page, /\/api\/memories\?/, 500, "list reload probe");
    await page.evaluate(() => { document.querySelector("#filter-form").requestSubmit(); });
    const mSeen = await waitBanner(page, "list reload probe");
    const m = await lv(page);
    await drain(page);
    await undoM();
    allow4xx.delete("/api/memories");
    check("记忆页重取失败：筛选提交起的重读答 500——旧行留在屏上（行数不变、没有骨架、空态没变），原因在顶部横幅里",
      mReady && mBefore.rows > 0 && mSeen && m.rows === mBefore.rows && m.skeleton === 0 && m.spinmask === 0 && m.empty === mBefore.empty
        && !m.refetch && m.banner === "flex" && m.bannerText === "HTTP 500 list reload probe",
      JSON.stringify({ ready: mReady, seen: mSeen, before: { rows: mBefore.rows, empty: mBefore.empty }, ...m }));
    await page.context().close();

    // C2 非超管打开用户页（清单读真实答 403）：空态说「无权查看」，服务端原话在顶部横幅里
    const ida = await api("/api/users", { method: "POST", body: JSON.stringify({ username: "ida", display_name: "艾达" }) });
    const idaTok = ida.status >= 300 ? null : (await api("/api/users/ida/reset-token", { method: "POST" })).json.token;
    const other = await newPage(browser, "console-list-load-403");
    if (idaTok) {
      await other.goto(base + (await codeLoginUrl("ida")));
      await other.waitForSelector(".lt-sider nav");
      allow4xx.add("/api/users");
      await drain(other);
      await other.goto(base + "/app/users");
      const oSettled = await other.waitForFunction(() => !!document.querySelector("#page-body > .lt-empty"), null, { timeout: 8000 })
        .then(() => true, () => false);
      const o = await lv(other);
      await drain(other);
      allow4xx.delete("/api/users");
      check("用户页首次加载：非超管打开（清单读真实答 403）——空态说「无权查看」、骨架不在，服务端原话在顶部横幅里",
        oSettled && o.empty === "无权查看" && o.skeleton === 0 && o.spinmask === 0 && o.banner === "flex" && /^HTTP 403 /.test(o.bannerText),
        JSON.stringify({ settled: oSettled, ...o }));
    } else {
      check("用户页首次加载：非超管打开（清单读真实答 403）——空态说「无权查看」、骨架不在，服务端原话在顶部横幅里",
        false, `夹具没建起来：建号答 ${ida.status}`);
    }
    await other.context().close();
  });

  // ---- L. 详情页加载：三个姊妹详情页首次加载失败 / 没带定位参数出空态；重读失败留旧行、重取不画骨架；行读答 401 跳转前画面不动 ----
  // 修前：首次加载失败停在骨架上（只有横幅）、没带定位参数时页面主体空白、动作之后的重读失败同样停在骨架上；
  // 会话详情页对指针缺行（端点答 200 + status=missing）照常渲染一张空卡片。放在套件末尾——本段建的用户 /
  // 交接单 / 会话与撤单、吊销令牌的动作不扰动前面按条数立的断言
  await scene("console-detail-load", [], async () => {
    const seed = async (p, opts) => {
      const r = await api(p, opts);
      if (r.status >= 300) throw new Error(`seed ${p} failed ${r.status} ${r.text}`);
      return r;
    };
    await seed("/api/users", {
      method: "POST", body: JSON.stringify({ username: "gail", display_name: "盖尔" }),
    });
    const gailTok = (await seed("/api/users/gail/reset-token", { method: "POST" })).json.token;
    await seed("/api/users", {
      method: "POST", body: JSON.stringify({ username: "hank", display_name: "汉克" }),
    });
    const cap = await seed("/api/transcripts", {
      method: "POST",
      body: JSON.stringify({
        machine: "mac-1", project: "lingtai", session_id: "sess-load-1", agent: "claude-code",
        content: "加载探针的会话记录。",
      }),
    });
    const handoff = await seed("/api/handoffs", {
      method: "POST",
      body: JSON.stringify({
        to_user: "gail", from_machine: "mac-1", from_agent: "claude-code",
        note: { state: "s", decisions: "d", next_steps: "n", pitfalls: "p" },
        docs: [], memory_snapshots: [], session_refs: [],
      }),
    });
    const me = (await api("/api/me/profile")).json.username;
    const view = (page) => page.evaluate(() => {
      const body = document.querySelector("#page-body");
      const spinEl = document.querySelector(".lt-refetch-spin .lt-spin"); // 重取转圈：内容区里的 sticky 真元素，显示着且在转
      return {
        empty: document.querySelector("#page-body .lt-empty")?.textContent?.trim() ?? null,
        skeleton: document.querySelectorAll("#page-body .skeleton").length,
        banner: document.querySelector("#lt-alert")?.style.display ?? "",
        bannerText: document.querySelector("#lt-alert [data-text]")?.textContent ?? "",
        sub: document.querySelector("#page-actions")?.parentElement?.querySelector("p.sub")?.textContent ?? "",
        // 重取遮罩与转圈：页面主体带 lt-refetch、aria-busy，转圈元素在转
        refetch: body.classList.contains("lt-refetch"),
        busy: body.getAttribute("aria-busy"),
        spin: spinEl && spinEl.getClientRects().length > 0 ? getComputedStyle(spinEl).animationName : "none",
        // 交接单的撤单入口在不在——重取期间行在屏上的直接判据
        cancel: !!document.querySelector("[data-act=cancel]"),
      };
    });
    // 软等待：限时内成立 → true，超时 → false（不抛）
    const settled = (page) => page.waitForFunction(() => !!document.querySelector("#page-body .lt-empty"), null, { timeout: 8000 })
      .then(() => true, () => false);

    const page = await openApp("console-detail-load", "/app/transcripts", ".lt-table tbody tr");
    await page.addInitScript(snapScript()); // 卸载前的画面快照：段内注册一次，之后的每个导航都带
    // 本段每条流程读到画面之后、收尾（撤白名单 / 撤拦截 / 导航 / 关上下文）之前先放干在途请求——主读之外并行发出的
    // 请求可能还在途，原由见 run.cjs 里 drain 的注释。两条重读流程尤其要等：那时页面的 networkidle 早已触发过
    await drain(page);

    // ---- 会话详情页 ----
    // 首次加载行读答 404（不存在的行，真实应答）：页面主体是空态而不是停在骨架上；原因在顶部横幅里
    const goneT = "/api/transcripts/01NOPE-detail";
    allow4xx.add(goneT);
    await page.goto(base + "/app/transcripts/detail?id=01NOPE-detail");
    const t404Settled = await settled(page);
    const t404 = await view(page);
    await drain(page);
    allow4xx.delete(goneT);
    check("会话详情首次加载：行读答 404——页面主体是「未找到该会话记录」的空态、骨架不在、原因在顶部横幅里",
      t404Settled && t404.empty === "未找到该会话记录" && t404.skeleton === 0 && t404.banner === "flex" && /HTTP 404/.test(t404.bannerText),
      JSON.stringify({ settled: t404Settled, ...t404 }));
    // 首次加载行读答 500（把行读应答改写一次）：空态说「加载失败」——不是「未找到」
    const tPath = `/api/transcripts/${cap.json.id}`;
    allow4xx.add(tPath);
    const undoT = await failNext(page, tPath, 500);
    await page.goto(base + `/app/transcripts/detail?id=${cap.json.id}`);
    const t500Settled = await settled(page);
    const t500 = await view(page);
    await drain(page);
    await undoT();
    allow4xx.delete(tPath);
    check("会话详情首次加载：行读答 500——空态说「加载失败」（不说「未找到」；带「重试」按钮，文案以其起头）、骨架不在、原因在顶部横幅里",
      t500Settled && /^加载失败/.test(t500.empty ?? "") && t500.skeleton === 0 && t500.banner === "flex" && /HTTP 500/.test(t500.bannerText),
      JSON.stringify({ settled: t500Settled, ...t500 }));
    // 取到行之后提炼产出卡照旧加载完（主卡先出、附卡后取）：不停在「加载中」——这一条会话没有提炼产出的记忆，
    // 附卡标题是「提炼产出（0）」。加载收进共用助手时这一步挪到了助手返回之后，这条断言钉住它没有被挪丢
    await page.goto(base + `/app/transcripts/detail?id=${cap.json.id}`);
    const tRelsSettled = await page.waitForFunction(() => [...document.querySelectorAll("#page-body .lt-card-head > span")]
      .some((e) => e.textContent.trim().startsWith("提炼产出（")), null, { timeout: 8000 }).then(() => true, () => false);
    check("会话详情：取到行之后提炼产出卡加载完（不停在「加载中」）——这一条会话没有提炼产出的记忆，附卡标题是「提炼产出（0）」",
      tRelsSettled, JSON.stringify({ settled: tRelsSettled }));
    // 指针缺行：溯源指针所指的会话行不在库中——端点答 200 + status=missing（指针径带 owner，同记忆详情页
    // 溯源链接的形态）。空态说明原委，不再是一张空卡片；没有失败，也就没有横幅
    const pointer = `lt:t:mac-1:sess-load-none:${"c".repeat(16)}`;
    const miss = await api(`/api/transcripts/${encodeURIComponent(pointer)}?owner=${encodeURIComponent(me)}`);
    await drain(page);
    await page.goto(base + `/app/transcripts/detail?id=${encodeURIComponent(pointer)}&owner=${encodeURIComponent(me)}`);
    const tmGone = await page.waitForFunction(() => {
      const b = document.getElementById("page-body");
      const e = b?.querySelector(".lt-empty");
      return !!b && !b.querySelector(".lt-spinmask") && (!e || !e.textContent.includes("加载中"));
    }, null, { timeout: 8000 }).then(() => true, () => false);
    const tm = await view(page);
    await drain(page);
    check("会话详情：指针所指的会话行已不在库中（端点答 200 + missing）——空态说明原委、不再是一张空卡片，没有横幅",
      miss.status === 200 && miss.json?.status === "missing" && tmGone && tm.empty === "指针所指的会话行已不在库中，无法回溯原文"
        && tm.skeleton === 0 && tm.banner === "none",
      JSON.stringify({ api: miss.status, dto: miss.json?.status ?? null, settled: tmGone, ...tm }));
    // URL 没带 id：页面主体是空态，不留空白；没有横幅；副标题照旧提示缺少编号参数
    await page.goto(base + "/app/transcripts/detail");
    const tnSettled = await settled(page);
    const tn = await view(page);
    await drain(page);
    check("会话详情首次加载：URL 没带 id——页面主体是「未找到该会话记录」的空态、骨架不在、没有横幅（副标题照旧提示缺少编号参数）",
      tnSettled && tn.empty === "未找到该会话记录" && tn.skeleton === 0 && tn.banner === "none" && tn.sub === "缺少编号参数",
      JSON.stringify({ settled: tnSettled, ...tn }));

    // 行读答 401（首次加载）：api() 已在跳登录——跳转之前画面与横幅都不动（骨架还在，不出空态「加载失败」、
    // 不出横幅「未登录」）；随后落到登录页。画面取自卸载前的快照
    allow4xx.add(tPath);
    const t401run = await through401(page, tPath, () => page.goto(base + `/app/transcripts/detail?id=${cap.json.id}`), { reenter: "root" });
    allow4xx.delete(tPath);
    check("会话详情首次加载：行读答 401——跳转之前的画面不出「加载失败」也不出横幅（骨架留着），随后落到登录页",
      t401run.landed && !!t401run.snap && t401run.snap.path === "/app/transcripts/detail"
        && t401run.snap.skeleton > 0 && t401run.snap.empty === null && t401run.snap.banner === "none",
      JSON.stringify(t401run));

    // ---- 交接单详情页 ----
    const hPath = `/api/handoffs/${handoff.json.id}`;
    const goneH = "/api/handoffs/01NOPE-detail";
    allow4xx.add(goneH);
    await page.goto(base + "/app/handoffs/detail?id=01NOPE-detail");
    const h404Settled = await settled(page);
    const h404 = await view(page);
    await drain(page);
    allow4xx.delete(goneH);
    check("交接单详情首次加载：行读答 404——页面主体是「未找到该交接单」的空态、骨架不在、原因在顶部横幅里",
      h404Settled && h404.empty === "未找到该交接单" && h404.skeleton === 0 && h404.banner === "flex" && /HTTP 404/.test(h404.bannerText),
      JSON.stringify({ settled: h404Settled, ...h404 }));
    allow4xx.add(hPath);
    const undoH = await failNext(page, hPath, 500);
    await page.goto(base + `/app/handoffs/detail?id=${handoff.json.id}`);
    const h500Settled = await settled(page);
    const h500 = await view(page);
    await drain(page);
    await undoH();
    allow4xx.delete(hPath);
    check("交接单详情首次加载：行读答 500——空态说「加载失败」（不说「未找到」；带「重试」按钮，文案以其起头）、骨架不在、原因在顶部横幅里",
      h500Settled && /^加载失败/.test(h500.empty ?? "") && h500.skeleton === 0 && h500.banner === "flex" && /HTTP 500/.test(h500.bannerText),
      JSON.stringify({ settled: h500Settled, ...h500 }));
    // 行读答 401（首次加载）：同会话详情页——跳转之前画面不动，随后落到登录页
    allow4xx.add(hPath);
    const h401run = await through401(page, hPath, () => page.goto(base + `/app/handoffs/detail?id=${handoff.json.id}`), { reenter: "root" });
    allow4xx.delete(hPath);
    check("交接单详情首次加载：行读答 401——跳转之前的画面不出「加载失败」也不出横幅（骨架留着），随后落到登录页",
      h401run.landed && !!h401run.snap && h401run.snap.path === "/app/handoffs/detail"
        && h401run.snap.skeleton > 0 && h401run.snap.empty === null && h401run.snap.banner === "none",
      JSON.stringify(h401run));
    await page.goto(base + "/app/handoffs/detail");
    const hnSettled = await settled(page);
    const hn = await view(page);
    await drain(page);
    check("交接单详情首次加载：URL 没带 id——页面主体是「未找到该交接单」的空态、骨架不在、没有横幅（副标题照旧提示缺少编号参数）",
      hnSettled && hn.empty === "未找到该交接单" && hn.skeleton === 0 && hn.banner === "none" && hn.sub === "缺少编号参数",
      JSON.stringify({ settled: hnSettled, ...hn }));
    // 重取不画骨架：撤单之后页面重读，行读被扣住——取数期间旧行留在屏上（不是骨架），页面主体
    // 带重取的遮罩与转圈（lt-refetch + aria-busy）、没有空态与横幅；放行之后遮罩撤掉、撤单入口退场
    const handoff2 = await seed("/api/handoffs", {
      method: "POST",
      body: JSON.stringify({
        to_user: "gail", from_machine: "mac-1", from_agent: "claude-code",
        note: { state: "s", decisions: "d", next_steps: "n", pitfalls: "p" },
        docs: [], memory_snapshots: [], session_refs: [],
      }),
    });
    const h2Path = `/api/handoffs/${handoff2.json.id}`;
    await page.goto(base + `/app/handoffs/detail?id=${handoff2.json.id}`);
    await page.waitForSelector('#page-body [data-act="cancel"]', { timeout: 8000 });
    const h2Hold = await holdNext(page, h2Path);
    await page.click('#page-body [data-act="cancel"]');
    await page.waitForSelector("#lt-confirm[open]");
    await page.click("#lt-confirm [data-ok]");
    const h2Held = await until(() => h2Hold.gate.held);
    const h2During = await view(page);
    h2Hold.gate.release();
    const h2Settled = await page.waitForFunction(() => {
      const b = document.querySelector("#page-body");
      return !!b && !b.classList.contains("lt-refetch") && !document.querySelector('#page-body [data-act="cancel"]');
    }, null, { timeout: 8000 }).then(() => true, () => false);
    await drain(page);
    const h2After = await view(page);
    await h2Hold.undo();
    const h2Server = await api(h2Path);
    check("交接单详情重取：撤单之后的重读取数期间旧行留在屏上（撤单入口还在）——不是骨架，页面主体带重取遮罩与转圈（lt-refetch + aria-busy），没有空态与横幅；落定后遮罩撤掉、撤单入口退场",
      h2Held && h2During.cancel === true && h2During.skeleton === 0 && h2During.refetch === true && h2During.busy === "true" && h2During.spin === "antspin"
        && h2During.empty === null && h2During.banner === "none"
        && h2Settled && h2After.refetch === false && h2After.busy === null && h2After.skeleton === 0
        && h2After.empty !== "未找到该交接单" && h2After.empty !== "加载失败" && h2Server.json?.status === "cancelled",
      JSON.stringify({ held: h2Held, settled: h2Settled, server: h2Server.json?.status ?? null, during: h2During, after: h2After }));
    // 重读失败而页面仍有旧行：撤单之后页面重读，行读被改写成 500 一次——旧行一直留在屏上
    // （不出空态、不停在骨架上）。撤单那一次写已经落下，页面留着的是它之前的行；拦截挂在加载之后
    await page.goto(base + `/app/handoffs/detail?id=${handoff.json.id}`);
    await page.waitForSelector('#page-body [data-act="cancel"]', { timeout: 8000 });
    allow4xx.add(hPath);
    const undoH2 = await failNext(page, hPath, 500);
    await page.click('#page-body [data-act="cancel"]');
    await page.waitForSelector("#lt-confirm[open]");
    await page.click("#lt-confirm [data-ok]");
    const hrBanner = await waitBanner(page, "detail load probe");
    const hr = await view(page);
    const hrRow = await page.evaluate(() => !!document.querySelector("#page-body .actions-row"));
    await drain(page);
    await undoH2();
    allow4xx.delete(hPath);
    const hrAfter = await api(hPath);
    check("交接单详情重读失败：旧行一直留在屏上（不出空态、没有骨架），原因在顶部横幅里；服务端那一张已是撤单态",
      hrBanner && hrRow && hr.skeleton === 0 && hr.empty !== "未找到该交接单" && hr.empty !== "加载失败" && hrAfter.json?.status === "cancelled",
      JSON.stringify({ seen: hrBanner, row: hrRow, ...hr, server: hrAfter.json?.status ?? null }));

    // ---- 用户详情页 ----
    // 用户不存在：令牌清单读答 404（真实应答）——两个读里它先失败
    const goneU = "/api/users/01NOPE/tokens";
    allow4xx.add(goneU);
    await page.goto(base + "/app/users/detail?username=01NOPE");
    const u404Settled = await settled(page);
    const u404 = await view(page);
    await drain(page);
    allow4xx.delete(goneU);
    check("用户详情首次加载：用户不存在（令牌清单读答 404）——页面主体是「未找到该用户」的空态、骨架不在、原因在顶部横幅里",
      u404Settled && u404.empty === "未找到该用户" && u404.skeleton === 0 && u404.banner === "flex" && /HTTP 404/.test(u404.bannerText),
      JSON.stringify({ settled: u404Settled, ...u404 }));
    // 令牌清单读答 500（改写一次；/api/users 同时被同事姓名表取，不碰它）：空态说「加载失败」
    const uPath = "/api/users/hank/tokens";
    allow4xx.add(uPath);
    const undoU = await failNext(page, uPath, 500);
    await page.goto(base + "/app/users/detail?username=hank");
    const u500Settled = await settled(page);
    const u500 = await view(page);
    await drain(page);
    await undoU();
    allow4xx.delete(uPath);
    check("用户详情首次加载：令牌清单读答 500——空态说「加载失败」（不说「未找到」；带「重试」按钮，文案以其起头）、骨架不在、原因在顶部横幅里",
      u500Settled && /^加载失败/.test(u500.empty ?? "") && u500.skeleton === 0 && u500.banner === "flex" && /HTTP 500/.test(u500.bannerText),
      JSON.stringify({ settled: u500Settled, ...u500 }));
    // 令牌清单读答 401（该路径的 GET 一律改写成 401）：跳转之前画面不动（骨架留着、没有横幅），随后落到登录页
    allow4xx.add(uPath);
    const u401run = await through401(page, uPath, () => page.goto(base + "/app/users/detail?username=hank"), { reenter: "root" });
    allow4xx.delete(uPath);
    check("用户详情首次加载：令牌清单读答 401——跳转之前的画面不出「加载失败」也不出横幅（骨架留着），随后落到登录页",
      u401run.landed && !!u401run.snap && u401run.snap.path === "/app/users/detail"
        && u401run.snap.skeleton > 0 && u401run.snap.empty === null && u401run.snap.banner === "none",
      JSON.stringify(u401run));
    // 非超管打开用户详情页：两个读都答 403（真实应答）——空态说「无权查看」，原因在横幅里
    const other = await newPage(browser, "console-detail-load-403");
    await other.goto(base + (await codeLoginUrl("gail")));
    await other.waitForSelector(".lt-sider nav");
    allow4xx.add("/api/users");
    allow4xx.add(uPath);
    await drain(other);
    await other.goto(base + "/app/users/detail?username=hank");
    const u403Settled = await settled(other);
    const u403 = await view(other);
    await drain(other);
    allow4xx.delete("/api/users");
    allow4xx.delete(uPath);
    await other.context().close();
    check("用户详情首次加载：非超管打开（两个读都答 403）——空态说「无权查看」（「未找到」只留给 404）、骨架不在、原因在顶部横幅里",
      u403Settled && u403.empty === "无权查看" && u403.skeleton === 0 && u403.banner === "flex" && /HTTP 403/.test(u403.bannerText),
      JSON.stringify({ settled: u403Settled, ...u403 }));
    await page.goto(base + "/app/users/detail");
    const unSettled = await settled(page);
    const un = await view(page);
    await drain(page);
    check("用户详情首次加载：URL 没带用户名——页面主体是「未找到该用户」的空态、骨架不在、没有横幅（副标题照旧提示缺少用户名参数）",
      unSettled && un.empty === "未找到该用户" && un.skeleton === 0 && un.banner === "none" && un.sub === "缺少用户名参数",
      JSON.stringify({ settled: unSettled, ...un }));
    // 重读失败而页面仍有旧行：吊销一枚令牌之后页面重读，令牌清单读被改写成 500 一次——旧行一直留在屏上；
    // 服务端那枚令牌已吊销
    await page.goto(base + "/app/users/detail?username=hank");
    await page.waitForSelector("#page-body [data-tk]", { timeout: 8000 });
    allow4xx.add(uPath);
    const undoU2 = await failNext(page, uPath, 500);
    await page.click("#page-body [data-tk]");
    const urBanner = await waitBanner(page, "detail load probe");
    const ur = await view(page);
    const urRow = await page.evaluate(() => !!document.querySelector("#page-body #btn-edit"));
    await drain(page);
    await undoU2();
    allow4xx.delete(uPath);
    const urTokens = await api(uPath);
    check("用户详情重读失败：吊销令牌之后的重读失败——旧行一直留在屏上（不出空态、没有骨架），原因在顶部横幅里；服务端那枚令牌已吊销",
      urBanner && urRow && ur.skeleton === 0 && ur.empty !== "未找到该用户" && ur.empty !== "加载失败"
        && Array.isArray(urTokens.json) && urTokens.json.length === 0,
      JSON.stringify({ seen: urBanner, row: urRow, ...ur, tokens: Array.isArray(urTokens.json) ? urTokens.json.length : null }));

    // ---- 英文：共用的「加载失败」键是英文 ----
    await page.context().addCookies([{ name: "lt-lang", value: "en", url: base }]);
    allow4xx.add(hPath);
    const undoE = await failNext(page, hPath, 500);
    await page.goto(base + `/app/handoffs/detail?id=${handoff.json.id}`);
    const enSettled = await settled(page);
    const en = await view(page);
    await drain(page);
    await undoE();
    allow4xx.delete(hPath);
    check("en：详情页首次加载 500 的空态以「Failed to load」起头（失败空态带「重试」按钮，文案以其起头）",
      enSettled && /^Failed to load/.test(en.empty ?? ""), JSON.stringify({ settled: enSettled, ...en }));
    await page.context().close();
  });
};
