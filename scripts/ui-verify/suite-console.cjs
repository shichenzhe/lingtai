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
  const { browser, base, boot, shots, check, newPage, api, allow4xx } = ctx;

  /** 登录后的页面：?token= 换 cookie，再等指定元素出现。 */
  const openApp = async (key, url, waitSel) => {
    const page = await newPage(browser, key);
    await page.goto(base + `/?token=${boot}`);
    await page.waitForSelector(".lt-sider nav");
    await page.goto(base + url);
    if (waitSel) await page.waitForSelector(waitSel, { timeout: 15000 });
    return page;
  };

  // ---- A. 标准弹框（用户页：新建 / 行内校验 / 重名 / 密钥 / 确认） ----
  {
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
    await page.click("#lt-secret .lt-modal-close");
    await page.waitForFunction(() => !document.querySelector("#lt-secret[open]"));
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
    await page.context().close();
  }
  // ---- B. 范围友好显示：线值 personal:x / team:x / project:x 一律显示
  // 「个人：姓名」「团队：名称」「项目：名称」，线值进悬停提示与详情 code 位 ----
  {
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

    // 自由输入范围的位置给建议清单（datalist）：检索 / 实体 / 图谱
    for (const [url, sel] of [
      ["/app/search", 'input[name="scope"]'],
      ["/app/entities", 'input[name="scope"]'],
      [`/app/graph?seed=${teamMem}`, 'input[name="scope"]'],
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
  }
  // ---- C. 记忆写入面：置信度由服务端判定，界面不给手填 ----
  {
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
  }

  // ---- D. 团队·项目：新建 / 编辑信息 / 批量成员 / 项目归属 / 删除 ----
  {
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
    const listItem = await page.evaluate(() => document.querySelector('.lt-teamlist [data-team="team:platform"]')?.textContent.replace(/\s+/g, " ").trim() ?? "");
    check(
      "新建团队：清单与右侧信息条显示名称 + 代码",
      listItem.includes("平台工程") && listItem.includes("team:platform")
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
      all.join() === ["carol", "erin", "frank", "grace"].sort().join()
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
    check("批量添加成员：再开时已排除既有成员", (await candidates()).sort().join() === "frank,grace", (await candidates()).join());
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
      !rmDisabled && /2/.test(cfText) && left.join() === "erin,frank",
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
      "删除团队：仍被项目引用 → 报错点名项目、团队保留",
      /site/.test(teamDelMsg) && !!(await page.$('.lt-teamlist [data-team="team:mobile"]')),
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
    allow4xx.add("/api/projects/keep");
    await page.click('tr[data-project="keep"] [data-delp]');
    await confirmAndGo();
    await page.waitForFunction(() => {
      const a = document.getElementById("lt-alert");
      return a && a.style.display !== "none" && a.textContent.length > 10;
    }, null, { timeout: 10000 });
    const keepMsg = await page.textContent("#lt-alert");
    allow4xx.delete("/api/projects/keep");
    check(
      "删除项目：范围下仍有记忆 → 报错点名条数、项目保留",
      /记忆/.test(keepMsg) && !!(await page.$('tr[data-project="keep"]')),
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
  }
  // ---- E. 订阅：事件类型是可搜索多选（服务端目录单源，带中文名称） ----
  {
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
  }

  // ---- F. 审计事件：类型给中文标题，筛选条件不中英混排 ----
  {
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
  }

  // ---- G. 导出：范围用勾选（可搜索多选），不再手敲线值 ----
  {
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
  }

  // ---- H. 系统设置：模型接入在界面配置（页签 / 存库、加密、脱敏、即时生效） ----
  {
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
    await new Promise((r) => rerankFake.close(r));
    await page.screenshot({ path: path.join(shots, "console-settings.png"), fullPage: true });
    await page.context().close();
  }

  // ---- I. 其余模块的表单弹框同一套规范（交接单：新建 / 改派） ----
  {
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
      "交接单：表单字段纯中文（受赠人 / 受赠机器 / 受赠代理 / 续交的上一份交接单 / 现状 / 决策 / 后续步骤 / 注意事项）",
      labels.join("|") === "*受赠人|受赠机器|受赠代理|续交的上一份交接单|*现状（一行一句）|*决策（一行一条）|*后续步骤（一行一条）|*注意事项（一行一条）",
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
  }
  // ---- J. 人读姓名与原文可读性：所有者 / 收发人显示姓名；超管可读他人底账行 ----
  {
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
    await own.goto(base + `/?token=${dana}`);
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
  }
  // ---- K. 溯源指针链接：记忆详情页 → 会话详情页（指针径带 owner=范围所有者） ----
  {
    const me = (await api("/api/me/profile")).json.username;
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
        sources: [`lt:t:mac-9:sess-dana-1:${"b".repeat(16)}`],
      }),
    });
    if (danaMem.status >= 300) throw new Error("seed dana memory failed " + danaMem.status + " " + danaMem.text);
    const page2 = await openApp(
      "console-pointer-other",
      `/app/memories/detail?id=${danaMem.json.id}`,
      'a[href*="/app/transcripts/detail"]',
    );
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
  }
};
