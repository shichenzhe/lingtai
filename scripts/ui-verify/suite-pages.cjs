// 页面套件：登录提示态 / 退役路由 / 侧栏与角色裁剪 / 实体页图区 / 导出页 /
// 既有页面回归 / bootstrap 超管的个人设置页 / 鉴权关闭形态的个人设置面。
// 每条 check 都是一句行为断言——改页面前先读懂它锁的是什么。
const fs = require("node:fs");
const path = require("node:path");
const { execFileSync } = require("node:child_process");

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// 最近一个 cytoscape 实例的布局与样式快照
const cyState = (page) =>
  page.evaluate(() => {
    const cy = window.__cys[window.__cys.length - 1];
    if (!cy) return null;
    const r = (n) => n.renderedPosition();
    return {
      nodes: cy.nodes().map((n) => ({
        id: n.id(),
        cls: n.classes(),
        p: n.position(),
        rp: r(n),
        label: n.data("label"),
        title: n.data("title"),
        w: n.width(),
        h: n.height(),
        bw: n.style("border-width"),
        bo: n.style("border-opacity"),
      })),
      edges: cy
        .edges()
        .map((e) => ({ src: e.source().id(), dst: e.target().id(), rp: e.renderedMidpoint() })),
    };
  });

module.exports = async (ctx) => {
  const { browser, base, boot, work, shots, check, newPage, api, codeLoginUrl, allow4xx, allowAbort, serve, drain, until, holdNext, failNext, failGets, waitBanner, snapScript, through401, unauthGets, armUnload, bfcacheBrowser, launchArgsOf, errors, scene, stage } = ctx;

  // ---- A. 未登录面 ----
  await scene("a-unauth", [], async () => {
    const r0 = await fetch(base + "/login", { redirect: "manual" });
    check(
      "GET /login 未配置 LDAP → 303",
      r0.status === 303,
      `status=${r0.status} location=${r0.headers.get("location")}`,
    );
    check(
      "GET /login 分流目标 = /app/login?notice=token",
      r0.headers.get("location") === "/app/login?notice=token",
    );
    for (const p of ["/graph", "/graph/entities", "/ui/export", "/ui/export/download", "/review", "/memories/01AAAA"]) {
      const r = await api(p);
      check(`退役路由 ${p} → 404`, r.status === 404, `status=${r.status}`);
    }
    // 记忆图谱数据面须是路由层 404（响应体为空）——处理器若还在，答的是带 JSON 的 404
    for (const p of ["/api/graph", "/api/graph?seed=01AAAAAAAAAAAAAAAAAAAAAAAA"]) {
      const r = await api(p);
      check(
        `退役路由 ${p} → 404 空体`,
        r.status === 404 && r.text === "",
        `status=${r.status} body=${JSON.stringify(r.text).slice(0, 80)}`,
      );
    }
    {
      const r = await fetch(base + "/app/graph");
      check("退役页 /app/graph → 404", r.status === 404, `status=${r.status}`);
    }
    for (const p of ["/app/export"]) {
      const r = await fetch(base + p);
      check(
        `静态页 ${p} → 200 html`,
        r.status === 200 && (r.headers.get("content-type") || "").includes("text/html"),
      );
    }
  });
  await scene("login-notice", [], async () => {
    const page = await newPage(browser, "login");
    await page.goto(base + "/login");
    await page.waitForSelector("#notice", { state: "visible" });
    const zh = await page.textContent("#notice");
    check(
      "登录提示态（zh）：URL 落 /app/login?notice=token",
      page.url().endsWith("/app/login?notice=token"),
      page.url(),
    );
    check(
      "登录提示态（zh）：含一次性登录码指引 / ?code= / 两种请求头（#20 后 ?token= 指引退役）",
      /令牌鉴权/.test(zh) &&
        zh.includes("?code=<login-code>") &&
        zh.includes("Authorization: Bearer <token>") &&
        zh.includes("X-Lingtai-Token: <token>"),
      JSON.stringify(zh).slice(0, 500),
    );
    check("登录提示态：表单收起", !(await page.isVisible("#login-form")));
    await page.screenshot({ path: path.join(shots, "login-notice-zh.png"), fullPage: true });
    await page.context().addCookies([{ name: "lt-lang", value: "en", url: base }]);
    await page.reload();
    await page.waitForSelector("#notice", { state: "visible" });
    const en = await page.textContent("#notice");
    check(
      "登录提示态（en）：英文文案",
      /token authentication/.test(en) && en.includes("Browser (Web UI)"),
      en.slice(0, 60),
    );
    check("登录提示态（en）：无 zh 残留", !/鉴权|浏览器|请求头/.test(en));
    await page.screenshot({ path: path.join(shots, "login-notice-en.png"), fullPage: true });
    await page.context().close();
  });

  // ---- 建数据：S（标题含 HTML 字符）与另三条记忆；bob 普通账号、root 超管账号 ----
  // 两个账号都用 POST /api/users 建（有 users 表行）；bootstrap 身份没有
  // users 行，另由 F 段单独验（个人设置页的无档案形态）
  const mk = async (title, scope = "team:demo") => {
    const r = await api("/api/memories", {
      method: "POST",
      body: JSON.stringify({ type: "semantic", title, body: `${title} 的正文，用于浏览器级验证。`, scope }),
    });
    if (r.status >= 300) throw new Error("seed failed " + r.status + " " + r.text);
    return r.json.id;
  };
  const S = await mk("链头 · <b>含标记</b> 的标题"); // 标题含 HTML 字符——核 XSS 转义
  // 另三条记忆（链中 / 链尾 / 孤点）：导出页的「四条具名记忆」断言要用
  await mk("链中");
  await mk("链尾");
  await mk("孤点");
  const bobTok = (
    await api("/api/users", { method: "POST", body: JSON.stringify({ username: "bob", is_admin: false }) })
  ).json.token;
  const rootTok = (
    await api("/api/users", { method: "POST", body: JSON.stringify({ username: "root", is_admin: true }) })
  ).json.token;
  // 实体图没有 REST 写入口：停服后直插 sqlite，再起服（team:demo 下两实体一关系）
  await serve.stop();
  const db = path.join(serve.dataDir, "lingtai.db");
  const sq = (v) => String(v).replace(/'/g, "''"); // SQL 字面量转义
  const E1 = "01J9AAAAAAAAAAAAAAAAAAAAA0";
  const E2 = "01J9BBBBBBBBBBBBBBBBBBBBB0";
  const run = (sql) => execFileSync("sqlite3", [db, sql]);
  run(`INSERT INTO entities (id, name, scope, type, created_at) VALUES ('${E1}','lingtai','team:demo','project','2026-01-01T00:00:00Z');`);
  run(`INSERT INTO entities (id, name, scope, type, created_at) VALUES ('${E2}','postgresql','team:demo',NULL,'2026-01-01T00:00:00Z');`);
  run(`INSERT INTO entity_relations (src_id, dst_id, predicate, source_memory_id, scope, created_at) VALUES ('${E1}','${E2}','依赖','${sq(S)}','team:demo','2026-01-01T00:00:00Z');`);
  await serve.start();

  // ---- 列表页接共用加载助手：首次加载失败的空态（500 / 403 / 404）、重取留旧内容、重取失败留旧内容、读答 401 跳转前画面不动、
  // 检索换词留旧命中 ----
  // 修前：首次加载失败停在骨架上（只有横幅）；每次重读都先画骨架——旧内容闪掉；读答 401 时横幅先出「未登录」再跳走；
  // 检索换词时上一个词的命中先清空。同样放在存量流程之前（理由见下一段）。读数是页面级的：骨架与转圈在 #page-body 里数，
  // 空态只认 #page-body 的直接子元素（卡片里嵌套的空态不算），行数是表格的 tbody 行、命中数是检索结果卡
  await stage("list-load", [], async (scene) => {
    const lpage = await newPage(browser, "list-load");
    await lpage.goto(base + (await codeLoginUrl("root")));
    await lpage.waitForSelector(".lt-sider nav");
    await lpage.addInitScript(snapScript()); // 卸载前的画面快照：段内注册一次，之后的每个导航都带
    const lv = (pg) => pg.evaluate(() => {
      const body = document.querySelector("#page-body");
      return {
        skeleton: document.querySelectorAll("#page-body .skeleton").length,
        spinmask: document.querySelectorAll("#page-body .lt-spinmask").length,
        refetch: body.classList.contains("lt-refetch"),
        inert: body.inert,
        busy: body.getAttribute("aria-busy"),
        empty: document.querySelector("#page-body > .lt-empty")?.textContent?.trim() ?? null,
        rows: document.querySelectorAll("#page-body table tbody tr").length,
        hits: document.querySelectorAll("#page-body .lt-hit").length,
        banner: document.querySelector("#lt-alert")?.style.display ?? "",
        bannerText: document.querySelector("#lt-alert [data-text]")?.textContent ?? "",
      };
    });
    // 等页面主体离开骨架态；等重取遮罩撤掉（限时不成立落在断言上，不抛）
    const lvLoaded = (pg) => pg.waitForFunction(() => {
      const b = document.querySelector("#page-body");
      return !!b && b.children.length > 0 && !b.querySelector(".lt-spinmask");
    }, null, { timeout: 15000 }).then(() => true, () => false);
    const lvQuiet = (pg) => pg.waitForFunction(() => {
      const b = document.querySelector("#page-body");
      return !!b && !b.classList.contains("lt-refetch");
    }, null, { timeout: 8000 }).then(() => true, () => false);
    // 重取转圈的名义盒（视口坐标；cx / cy 是中心）：改后画在内容区里的 sticky 真元素上（.lt-refetch-spin .lt-spin，直接量）；改前是
    // #page-body 的 ::before 伪元素——只能经 CDP 取盒。转圈在旋转，方块的轴对齐包围盒随角度变大（对角线最长）——量的是名义盒
    // （排版尺寸 26×26，不受 transform 影响；视觉是圆），以包围盒的中心为中心；伪元素同理（中心取四个变换后顶点的均值）。
    // 真元素优先、没有再量伪元素，读数里注明来源（src）
    const spinBox = async (pg) => {
      const real = await pg.evaluate(() => {
        const el = document.querySelector(".lt-refetch-spin .lt-spin");
        if (!el) return null;
        const r = el.getBoundingClientRect();
        const cx = r.x + r.width / 2; const cy = r.y + r.height / 2;
        const w = el.offsetWidth; const h = el.offsetHeight;
        return { x: cx - w / 2, y: cy - h / 2, w, h, cx, cy };
      });
      if (real) return { src: "element", ...real };
      const cdp = await pg.context().newCDPSession(pg);
      try {
        const doc = await cdp.send("DOM.getDocument");
        const { nodeId } = await cdp.send("DOM.querySelector", { nodeId: doc.root.nodeId, selector: "#page-body" });
        const { node } = await cdp.send("DOM.describeNode", { nodeId, depth: 1 });
        const before = node.pseudoElements?.find((p) => p.pseudoType === "before")?.nodeId ?? 0;
        const q = before ? (await cdp.send("DOM.getBoxModel", { nodeId: before })).model.content : null;
        if (!q) return null;
        const nominal = await pg.evaluate(() => {
          const cs = getComputedStyle(document.querySelector("#page-body"), "::before");
          return { w: parseFloat(cs.width), h: parseFloat(cs.height) };
        });
        const cx = (q[0] + q[2] + q[4] + q[6]) / 4;
        const cy = (q[1] + q[3] + q[5] + q[7]) / 4;
        return { src: "pseudo", x: cx - nominal.w / 2, y: cy - nominal.h / 2, w: nominal.w, h: nominal.h, cx, cy };
      } finally {
        await cdp.detach();
      }
    };
    // 一块盒是否整个落在矩形 r 里（半像素容差）；r 已与视口求过交
    const boxInside = (b, r) => !!b && b.x >= r.x - 0.5 && b.y >= r.y - 0.5 && b.x + b.w <= r.right + 0.5 && b.y + b.h <= r.bottom + 0.5;
    const boxIntersects = (a, b) => !!a && !!b && a.x < b.right && a.x + a.w > b.x && a.y < b.bottom && a.y + a.h > b.y;
    const boxCenter = (b) => (b ? { cx: b.cx, cy: b.cy } : {});

    // 十三个路由与各自的主读。带查询串的主读用正则（glob 里的 ? 是单字符通配）；白名单按路径名挂
    const LISTS = [
      ["acl", "/app/acl", "/api/acl", "/api/acl"],
      ["audit", "/app/audit", /\/api\/audit(\?|$)/, "/api/audit"],
      ["entities", "/app/entities", /\/api\/entities(\?|$)/, "/api/entities"],
      ["handoffs", "/app/handoffs", /\/api\/handoffs\?/, "/api/handoffs"],
      ["memories", "/app/memories", /\/api\/memories\?/, "/api/memories"],
      ["profile", "/app/profile", "/api/me/profile", "/api/me/profile"],
      ["review", "/app/review", /\/api\/memories\?status=/, "/api/memories"],
      ["search", `/app/search?q=${encodeURIComponent("列表页")}`, /\/api\/search\?/, "/api/search"],
      ["stats", "/app/stats", "/api/stats", "/api/stats"],
      ["system", "/app/system", "/api/system/config", "/api/system/config"],
      ["transcripts", "/app/transcripts", /\/api\/transcripts\?/, "/api/transcripts"],
      ["users", "/app/users", "/api/users", "/api/users"],
      ["webhooks", "/app/webhooks", "/api/webhooks", "/api/webhooks"],
    ];
    // L1 首次加载答 500：页面主体是「加载失败」的空态——不是骨架、不是各页的「暂无」；原因在顶部横幅里。
    // 首次加载的失败一律用 failGets（一条路径上的 GET 全改写）：有的路径一个页面上读两次（init 的身份探测、
    // 侧栏角标），failNext 只改写下一次，改写到的未必是页面主读
    await scene("list-first-load", [], async () => {
      for (const [name, route, main, allow] of LISTS) {
        allow4xx.add(allow);
        const undo = await failGets(lpage, main, 500, "list load probe");
        await lpage.goto(base + route);
        const seen = await waitBanner(lpage, "list load probe");
        const v = await lv(lpage);
        await drain(lpage);
        await undo();
        allow4xx.delete(allow);
        check(`列表页首次加载答 500：${name}——页面主体是「加载失败」的空态（不是骨架、不是「暂无」；失败空态带「重试」按钮，文案以其起头），原因在顶部横幅里`,
          seen && /^加载失败/.test(v.empty ?? "") && v.skeleton === 0 && v.spinmask === 0 && v.banner === "flex" && v.bannerText === "HTTP 500 list load probe",
          JSON.stringify({ seen, ...v }));
      }
      // 失败空态「重试」按钮的点击重入（修前按钮无接线：点击无反应）：users 扣住 500 出空态——点击后清单读恰重发一次
      // （性能条目计数 +1）、空态还在（读又答 500、失败出口重接线）；夹具撤掉后再点一次——行落地、横幅收起、空态不在
      {
        allow4xx.add("/api/users");
        const undoRetry = await failGets(lpage, "/api/users", 500, "retry probe");
        await lpage.goto(base + "/app/users");
        const seen = await waitBanner(lpage, "retry probe");
        const button = await lpage.waitForFunction(() => !!document.querySelector("#page-body [data-lt-retry]"), null, { timeout: 8000 }).then(() => true, () => false);
        const reads = () => lpage.evaluate(() => performance.getEntriesByType("resource").filter((r) => r.name.includes("/api/users")).length).catch(() => -1);
        const before = await reads();
        const clicked = button ? await lpage.click("#page-body [data-lt-retry]", { timeout: 8000 }).then(() => true, () => false) : false;
        const reissued = clicked ? await lpage.waitForFunction(
          (n) => performance.getEntriesByType("resource").filter((r) => r.name.includes("/api/users")).length > n,
          before, { timeout: 8000 },
        ).then(() => true, () => false) : false;
        await drain(lpage);
        const stillEmpty = await lpage.waitForFunction(() => !!document.querySelector("#page-body [data-lt-retry]"), null, { timeout: 8000 }).then(() => true, () => false);
        await undoRetry();
        const healed = stillEmpty ? await lpage.click("#page-body [data-lt-retry]", { timeout: 8000 }).then(() => true, () => false) : false;
        const landed = healed ? await lpage.waitForFunction(() => document.querySelectorAll("#page-body table tbody tr").length > 0, null, { timeout: 15000 }).then(() => true, () => false) : false;
        await drain(lpage);
        const v = await lv(lpage);
        allow4xx.delete("/api/users");
        check("失败空态「重试」按钮的点击重入：users 扣住 500 时点击——清单读恰重发一次、空态还在；夹具撤掉后再点——行落地、横幅收起（修前按钮无接线，点击无反应）",
          seen && button && clicked && reissued && stillEmpty && healed && landed
            && v.rows > 0 && v.empty === null && v.skeleton === 0 && v.banner === "none",
          JSON.stringify({ seen, button, clicked, reissued, stillEmpty, healed, landed, before, after: before + 1, ...v }));
      }
      // L2 首次加载答 403（改写）：空态说「无权查看」——有没有登录身份不改变结果，不说「加载失败」；原因在顶部横幅里
      for (const [name, route, main, allow] of LISTS) {
        allow4xx.add(allow);
        const undo = await failGets(lpage, main, 403, "list denied probe");
        await lpage.goto(base + route);
        const seen = await waitBanner(lpage, "list denied probe");
        const v = await lv(lpage);
        await drain(lpage);
        await undo();
        allow4xx.delete(allow);
        check(`列表页首次加载答 403：${name}——空态说「无权查看」（不说「加载失败」）、骨架不在，原因在顶部横幅里`,
          seen && v.empty === "无权查看" && v.skeleton === 0 && v.spinmask === 0 && v.banner === "flex" && v.bannerText === "HTTP 403 list denied probe",
          JSON.stringify({ seen, ...v }));
      }
    });
    // 读请求的缺省超时（api.js：GET / HEAD 没带 signal 的读 30 秒中止；写请求不设缺省——超时只是客户端放弃，服务端可能已提交，
    // 报「失败」会误导）。页面里的时钟由 page.clock 驱动：装上之后拨快，setTimeout 跟着走。memories 的主读扣住、打开页面、拨过 30 秒：
    // 客户端中止这次读——空态「加载失败」、横幅「请求超时」，不是骨架（修前没有缺省超时：一直骨架）。角标轮询与时钟一起被拨快，
    // /api/stats 那条读不扣、照常放行。被中止的读是页面自己的行为：登记「预期中止」不入报错袋，收尾断言只看别的
    await scene("api-timeout", [], async () => {
      const tpage = await newPage(browser, "api-timeout");
      await tpage.clock.install();
      await tpage.goto(base + (await codeLoginUrl("root")));
      await tpage.waitForSelector(".lt-sider nav");
      await drain(tpage);
      const fails = [];
      let statsDone = 0;
      const onStats = (r) => { if (new URL(r.url()).pathname === "/api/stats") statsDone += 1; };
      // 从这里起算（登录那份文档的角标读不算）：下面只数 memories 这份文档的
      tpage.on("requestfailed", (r) => fails.push(`${new URL(r.url()).pathname} ${r.failure()?.errorText ?? ""}`));
      tpage.on("requestfinished", onStats);
      allowAbort.add("/api/memories");
      const hold = await holdNext(tpage, /\/api\/memories\?/);
      await tpage.goto(base + "/app/memories");
      const held = await until(() => hold.gate.held);
      await until(() => statsDone >= 1, 4000); // 角标那一条读先落定（它也挂着 30 秒的计时器，别让它被同一次拨快中止）
      const before = await lv(tpage);
      await tpage.clock.fastForward(30_001); // 过了缺省的 30 秒
      const aborted = await until(() => fails.length > 0, 3000);
      const seen = await waitBanner(tpage, "请求超时");
      const after = await lv(tpage);
      hold.gate.release(); // 被中止的读上挂着的桩：放行不抛、服务端也收不到它（实测）
      await drain(tpage);
      await hold.undo();
      allowAbort.delete("/api/memories");
      tpage.off("requestfinished", onStats);
      check("读请求的缺省超时：memories 首次加载的主读扣住、时钟拨过 30 秒——客户端中止这次读，空态「加载失败」（带「重试」按钮，文案以其起头）、横幅「请求超时」（不是骨架）；恰一次预期的中止、没有别的失败读",
        held && before.skeleton > 0 && before.empty === null && aborted && fails.length === 1 && fails[0] === "/api/memories net::ERR_ABORTED"
          && seen && after.skeleton === 0 && after.spinmask === 0 && /^加载失败/.test(after.empty ?? "") && after.banner === "flex" && after.bannerText === "请求超时",
        JSON.stringify({ held, before, aborted, fails, seen, after }));
      // 写请求不设缺省：页面上经同一个封装发一个 POST、扣住、拨过 60 秒——还在途、没报超时；放行之后照常落地（桩应答，不动夹具）
      const MADE = "01APROBE0000000000000000";
      const post = { sent: false, release: null };
      const openPost = new Promise((r) => { post.release = r; });
      const postStub = async (route) => {
        if (route.request().method() !== "POST") return route.continue();
        post.sent = true;
        await openPost;
        await route.fulfill({ status: 201, contentType: "application/json", body: JSON.stringify({ id: MADE }) });
      };
      await tpage.route("**/api/memories", postStub);
      await tpage.evaluate(() => {
        import("/static/js/api.js").then(({ api }) => {
          window.__post = api("/api/memories", { method: "POST", body: JSON.stringify({ type: "semantic", title: "超时探针", body: "写请求不设缺省超时", scope: "team:demo" }) })
            .then((r) => { window.__postResult = { ok: r }; }, (e) => { window.__postResult = { err: e.message, timeout: e.timeout === true }; });
        });
      });
      const sentPost = await until(() => post.sent, 4000);
      const failsBefore = fails.length;
      await tpage.clock.fastForward(60_000);
      await sleep(300); // 真时间：给微任务落定的机会
      const pending = await tpage.evaluate(() => window.__postResult === undefined);
      const failsMid = fails.length - failsBefore; // 这一段里新增的失败读（期望 0）
      post.release();
      const landed = await tpage.waitForFunction(() => window.__postResult !== undefined, null, { timeout: 5000 }).then(() => true, () => false);
      const result = await tpage.evaluate(() => window.__postResult);
      await tpage.unroute("**/api/memories", postStub);
      await drain(tpage);
      check("写请求不设缺省超时：同一个封装发的 POST 扣住、时钟拨过 60 秒——请求仍在途、没有报超时；放行之后照常落地",
        sentPost && pending && failsMid === 0 && landed && result?.ok?.id === MADE && !result?.timeout,
        JSON.stringify({ sentPost, pending, failsMid, landed, result }));
      await tpage.context().close();
    });
    // L2 真实的 403：普通用户的会话打开只有超管能读的五页（页面路由本身答 200、读答 403）——空态同说「无权查看」，
    // 服务端原话在顶部横幅里
    await scene("list-load-403", [], async () => {
      const bobPage = await newPage(browser, "list-load-403");
      await bobPage.goto(base + (await codeLoginUrl("bob")));
      await bobPage.waitForSelector(".lt-sider nav");
      for (const [name, route, allows] of [
        ["acl", "/app/acl", ["/api/acl", "/api/users", "/api/teams", "/api/projects"]],
        ["audit", "/app/audit", ["/api/audit"]],
        ["system", "/app/system", ["/api/system/config", "/api/system/backup"]],
        ["users", "/app/users", ["/api/users"]],
        ["webhooks", "/app/webhooks", ["/api/webhooks"]],
      ]) {
        for (const p of allows) allow4xx.add(p);
        await drain(bobPage);
        await bobPage.goto(base + route);
        const got = await bobPage.waitForFunction(() => !!document.querySelector("#page-body > .lt-empty"), null, { timeout: 8000 })
          .then(() => true, () => false);
        const v = await lv(bobPage);
        await drain(bobPage);
        for (const p of allows) allow4xx.delete(p);
        check(`列表页首次加载：普通用户打开 ${name}（真实 403）——空态说「无权查看」、骨架不在，服务端原话在顶部横幅里`,
          got && v.empty === "无权查看" && v.skeleton === 0 && v.spinmask === 0 && v.banner === "flex" && /^HTTP 403 /.test(v.bannerText),
          JSON.stringify({ settled: got, ...v }));
      }
      await bobPage.context().close();
    });
    // L3 首次加载答 404：列表没有「未找到」这一态——同样说「加载失败」
    await scene("list-load-404", [], async () => {
      allow4xx.add("/api/users");
      const undo = await failGets(lpage, "/api/users", 404, "list gone probe");
      await lpage.goto(base + "/app/users");
      const seen = await waitBanner(lpage, "list gone probe");
      const v = await lv(lpage);
      await drain(lpage);
      await undo();
      allow4xx.delete("/api/users");
      check("列表页首次加载答 404：users——列表没有「未找到」这一态，空态同说「加载失败」，原因在顶部横幅里",
        seen && v.empty === "加载失败" && v.skeleton === 0 && v.spinmask === 0 && v.banner === "flex" && v.bannerText === "HTTP 404 list gone probe",
        JSON.stringify({ seen, ...v }));
    });
    // 骨架转圈的居中不走 transform：骨架卡里的转圈以 translate(-50%,-50%) 居中、又挂旋转动画（只改 transform）——居中与旋转各写各的属性，
    // 互不覆盖。扣住首次加载的主读 → 骨架停在屏上 → 相隔约 300 毫秒取两次包围盒与计算样式的 transform 矩阵：包围盒的中心不动
    // （转的是方块、中心不漂；旋转中的方块包围盒会变大，中心不变）、落在骨架卡内，矩阵在转（b / c 分量非零——只转不平移）。
    // 修前居中与旋转都写在 transform 上：动画的隐式起点是居中平移、终点是旋转，两者按矩阵分解插值——转圈在 0.8 秒里平移着走、到点跳回
    await scene("skeleton-spin", [], async () => {
      const hold = await holdNext(lpage, /\/api\/memories\?/);
      await lpage.goto(base + "/app/memories");
      const seen = await lpage.waitForSelector("#page-body .lt-spinmask .lt-spin", { timeout: 8000 }).then(() => true, () => false);
      const read = () => lpage.evaluate(() => {
        const spin = document.querySelector("#page-body .lt-spinmask .lt-spin");
        if (!spin) return null;
        const r = spin.getBoundingClientRect();
        const card = spin.closest(".lt-spinmask").getBoundingClientRect();
        const m = /matrix\(([^)]+)\)/.exec(getComputedStyle(spin).transform);
        const [a, b, c, d, e, f] = m ? m[1].split(",").map(Number) : [1, 0, 0, 1, 0, 0];
        return {
          cx: r.x + r.width / 2, cy: r.y + r.height / 2, w: r.width, h: r.height,
          a, b, c, d, e, f, card: { x: card.x, y: card.y, right: card.right, bottom: card.bottom },
        };
      });
      const r1 = await read();
      await sleep(300);
      const r2 = await read();
      hold.gate.release();
      await lvLoaded(lpage);
      await drain(lpage);
      await hold.undo();
      const drift = r1 && r2 ? Math.hypot(r2.cx - r1.cx, r2.cy - r1.cy) : null;
      const inside = (p) => !!p && p.cx >= p.card.x && p.cx <= p.card.right && p.cy >= p.card.y && p.cy <= p.card.bottom;
      check("列表页骨架：转圈的包围盒中心在动画中途两次读数里不动（≤ 0.5 像素）、落在骨架卡内，且计算样式的 transform 矩阵在转（b / c 分量非零）",
        seen && !!r1 && !!r2 && drift <= 0.5 && inside(r1) && inside(r2)
          && [r1, r2].some((p) => Math.abs(p.b) > 0.1 || Math.abs(p.c) > 0.1),
        JSON.stringify({ seen, drift, 第一次: r1, 第二次: r2 }));
    });

    // 下面几段的数据：检索只出启用态记忆，而 mk 经 REST save 落 pending——单独建一条并批准；会话 / 交接单两页各种一行，
    // 重取留旧行的断言要有行可留
    const lsRow = await mk("列表页加载探针 · 检索用");
    const lsOn = await api(`/api/memories/${lsRow}/status`, { method: "POST", body: JSON.stringify({ status: "active" }) });
    const lsTr = await api("/api/transcripts", {
      method: "POST",
      body: JSON.stringify({ machine: "mac-list", project: "lingtai", session_id: "sess-list-load", agent: "claude-code", content: "列表页加载探针的会话记录。" }),
    });
    const lsHo = await api("/api/handoffs", {
      method: "POST",
      body: JSON.stringify({ to_user: "bob", from_machine: "mac-list", from_agent: "claude-code", note: { state: "s", decisions: "d", next_steps: "n", pitfalls: "p" }, docs: [], memory_snapshots: [], session_refs: [] }),
    });
    check("列表页加载段的数据夹具：一条检索得出的记忆（批准启用）、一行会话、一张交接单",
      lsOn.status === 200 && lsTr.status === 200 && lsHo.status === 201,
      JSON.stringify({ 批准: lsOn.status, 会话: lsTr.status, 交接单: lsHo.status }));

    // 六个带服务端筛选表单的页面：提交表单起一次重读（requestSubmit，不碰页面主体里的按钮）
    const FORMS = [
      ["memories", "/app/memories", "#filter-form", /\/api\/memories\?/, "/api/memories"],
      ["transcripts", "/app/transcripts", "#filter-form", /\/api\/transcripts\?/, "/api/transcripts"],
      ["handoffs", "/app/handoffs", "#filter-form", /\/api\/handoffs\?/, "/api/handoffs"],
      ["entities", "/app/entities", "#toolbar", /\/api\/entities(\?|$)/, "/api/entities"],
      ["audit", "/app/audit", "#toolbar", /\/api\/audit(\?|$)/, "/api/audit"],
      ["search", `/app/search?q=${encodeURIComponent("检索用")}`, "#search-form", /\/api\/search\?/, "/api/search"],
    ];
    const submit = (form) => lpage.evaluate((sel) => { document.querySelector(sel).requestSubmit(); }, form);
    const same = (a, b) => a.rows === b.rows && a.hits === b.hits && a.empty === b.empty;
    const brief = (v) => ({ rows: v.rows, hits: v.hits, empty: v.empty, skeleton: v.skeleton, refetch: v.refetch, busy: v.busy, banner: v.banner });

    // L4 重取留旧内容：重读被扣住时旧内容留在屏上（不是骨架），页面主体带重取遮罩与 aria-busy，没有横幅；放行之后遮罩撤掉、内容照旧
    await scene("list-refetch", [], async () => {
      for (const [name, route, form, main] of FORMS) {
        await lpage.goto(base + route);
        const ready = await lvLoaded(lpage);
        await drain(lpage);
        const before = await lv(lpage);
        const hold = await holdNext(lpage, main);
        await submit(form);
        const held = await until(() => hold.gate.held);
        const during = await lv(lpage);
        hold.gate.release();
        const settled = await lvQuiet(lpage);
        await drain(lpage);
        const after = await lv(lpage);
        await hold.undo();
        check(`列表页重取：${name}——重读被扣住时旧内容留在屏上（不是骨架），页面主体带重取遮罩与 aria-busy，没有横幅；放行之后遮罩撤掉、内容照旧`,
          ready && before.skeleton === 0 && held && during.skeleton === 0 && during.spinmask === 0 && during.refetch && during.busy === "true"
            && same(during, before) && during.banner === "none"
            && settled && !after.refetch && after.busy === null && after.skeleton === 0 && after.spinmask === 0 && same(after, before) && after.banner === "none",
          JSON.stringify({ ready, held, settled, before: brief(before), during, after: brief(after) }));
      }
      // L5 重取失败留旧内容：旧内容留在屏上（行数不变、没有骨架、空态没变），原因在顶部横幅里
      for (const [name, route, form, main, allow] of FORMS) {
        await lpage.goto(base + route);
        const ready = await lvLoaded(lpage);
        await drain(lpage);
        const before = await lv(lpage);
        allow4xx.add(allow);
        const undo = await failNext(lpage, main, 500, "list reload probe");
        await submit(form);
        const seen = await waitBanner(lpage, "list reload probe");
        const v = await lv(lpage);
        await drain(lpage);
        await undo();
        allow4xx.delete(allow);
        check(`列表页重取失败：${name}——旧内容留在屏上（行数不变、没有骨架、空态没变），原因在顶部横幅里`,
          ready && before.skeleton === 0 && seen && v.skeleton === 0 && v.spinmask === 0 && same(v, before) && !v.refetch && v.busy === null
            && v.banner === "flex" && v.bannerText === "HTTP 500 list reload probe",
          JSON.stringify({ ready, seen, before: brief(before), ...v }));
      }
      // L5 的另一半：重取答 403 而页面有旧行——不说「无权查看」顶掉旧行，旧行留着，原因在顶部横幅里
      {
        await lpage.goto(base + "/app/memories");
        const ready = await lvLoaded(lpage);
        await drain(lpage);
        const before = await lv(lpage);
        allow4xx.add("/api/memories");
        const undo = await failNext(lpage, /\/api\/memories\?/, 403, "list reload denied probe");
        await submit("#filter-form");
        const seen = await waitBanner(lpage, "list reload denied probe");
        const v = await lv(lpage);
        await drain(lpage);
        await undo();
        allow4xx.delete("/api/memories");
        check("列表页重取失败：memories 重取答 403——旧行留着（不出「无权查看」的空态、没有骨架），原因在顶部横幅里",
          ready && before.rows > 0 && seen && v.rows === before.rows && v.skeleton === 0 && v.spinmask === 0 && v.empty === before.empty
            && v.banner === "flex" && v.bannerText === "HTTP 403 list reload denied probe",
          JSON.stringify({ ready, seen, before: brief(before), ...v }));
      }
    });

    // L6 重取答 401：页面有旧内容——跳转之前旧内容留在屏上（带重取遮罩），不出空态、不出横幅；随后落到登录页。
    // 画面取自卸载前的快照；每条流程末尾带着令牌回应用，下一条接着用这个页面
    await scene("list-read-401", [], async () => {
      for (const [name, route, form, main, allow] of [FORMS[0], FORMS[5]]) {
        await lpage.goto(base + route);
        const ready = await lvLoaded(lpage);
        await drain(lpage);
        const before = await lv(lpage);
        allow4xx.add(allow);
        const run = await through401(lpage, main, () => submit(form), { reenter: "root" });
        allow4xx.delete(allow);
        check(`列表页重取答 401：${name}——跳转之前旧内容留在屏上（带重取遮罩）、不出空态、不出横幅；随后落到登录页`,
          ready && run.landed && !!run.snap && run.snap.path === new URL(route, base).pathname
            && run.snap.rows === before.rows && run.snap.hits === before.hits && run.snap.skeleton === 0
            && run.snap.empty === null && run.snap.refetch && run.snap.banner === "none",
          JSON.stringify({ ready, before: brief(before), ...run }));
      }
      // L7 首次加载答 401：三种渲染形态各一页——跳转之前的画面不出空态也不出横幅（骨架留着）；随后落到登录页。
      // 检索页的主读带查询串——改写用正则（glob 里的 ? 是单字符通配，字符串路径匹配不到它）
      for (const [name, path, allow, route] of [
        ["users", "/api/users", "/api/users", "/app/users"],
        ["profile", "/api/me/tokens", "/api/me/tokens", "/app/profile"],
        ["search", /\/api\/search\?/, "/api/search", `/app/search?q=${encodeURIComponent("列表页")}`],
      ]) {
        allow4xx.add(allow);
        const run = await through401(lpage, path, () => lpage.goto(base + route), { reenter: "root" });
        allow4xx.delete(allow);
        check(`列表页首次加载答 401：${name}——跳转之前的画面不出「加载失败」也不出横幅（骨架留着）；随后落到登录页`,
          run.landed && !!run.snap && run.snap.path === new URL(route, base).pathname
            && run.snap.skeleton > 0 && run.snap.empty === null && run.snap.banner === "none",
          JSON.stringify(run));
      }

      // 夹具自检：上面五条流程（L6 两条、L7 三条）各在这个页面上留下一条读答 401 的请求——页面不读响应体就跳登录页，它等不到
      // 结束事件；页面跳登录页的那次跨文档导航要把在途账整个划掉（修前这五条一直积到这儿），否则这个页面之后每次 drain 都等满上限（每次白等 5 秒）
      {
        const t0 = Date.now();
        const settled = await drain(lpage);
        check("夹具：读答 401 跳转登录页的流程之后 drain 落定——不为旧文档留下的请求等满上限",
          settled === true,
          JSON.stringify({ settled, ms: Date.now() - t0 }));
      }
    });

    // 同一轮三条读都答 401（会话列表页首次加载：主读 /api/transcripts、外壳的在册用户 /api/users 与同事姓名 /api/me/peers）：
    // 去登录只发起一次——卸载前对话框恰弹一次；在途的身份面探共用——档案读恰一次（基线：没有这一步）。跳转被拦下时文档留着，
    // 三条读的错都是「正在跳登录」：画面停在骨架上，不出空态、不出横幅。另开一个页面——对话框登记在当前文档上，不能留给后面的流程
    // 不靠时序：探针那条档案读也扣住——三条读的结束事件都到齐（页面里三次 on401 都已走到现探）、现探确已被扣住之后才放行它。
    // 探在途期间在途位不清，后到的 401 只能共用它；档案读的计数器在三条读被扣住之后就挂上（建文档那一探已落定，不进读数）
    await scene("dedupe-401", [], async () => {
      const dpage = await newPage(browser, "dedupe-401");
      await dpage.goto(base + (await codeLoginUrl("root")));
      await dpage.waitForSelector(".lt-sider nav");
      await drain(dpage);
      const allow = ["/api/transcripts", "/api/users", "/api/me/peers"];
      allow.forEach((p) => allow4xx.add(p));
      const holds = [
        await holdNext(dpage, /\/api\/transcripts\?/, 401),
        await holdNext(dpage, /\/api\/users(\?|$)/, 401),
        await holdNext(dpage, /\/api\/me\/peers(\?|$)/, 401),
      ];
      dpage.goto(base + "/app/transcripts", { waitUntil: "commit" }).catch(() => {});
      const held = await until(() => holds.every((h) => h.gate.held));
      const profReads = { n: 0, on: null };
      profReads.on = (r) => { if (/\/api\/me\/profile(\?|$)/.test(r.url())) profReads.n += 1; };
      dpage.on("request", profReads.on); // 从三条读被扣住之后起算——建文档那一探在此之前已经落定（/api/users 与 /api/me/peers 都排在它之后才发出），不进读数
      // 探针那条档案读也扣住（放行时原样通过）：三条读的结束事件都到齐、现探确已被扣住之后才放行它——探在途期间后到的 401 都共用它，
      // 探落定之前谁也导航不了；计数器起算之后的档案读是这一轮的现探（恰一次），多出来的是另起的探
      const profHold = await holdNext(dpage, /\/api\/me\/profile(\?|$)/);
      // 结束事件只认 requestfinished：读答 401、页面不读响应体的读也走它（评审规格实测过的口径）。requestfailed 是 harness 记进
      // 报错账的失败读（被中止、拿不到应答），不算「读结束」——单独计数、断言为 0：真走了它，红落在这一条上，不等收尾的「控制台无报错」
      const ENDED_RX = /\/api\/(transcripts\?|users(\?|$)|me\/peers(\?|$))/;
      const ended = { n: 0, failed: 0, on: null, onFail: null };
      ended.on = (r) => { if (ENDED_RX.test(r.url())) ended.n += 1; };
      ended.onFail = (r) => { if (ENDED_RX.test(r.url())) ended.failed += 1; };
      dpage.on("requestfinished", ended.on);
      dpage.on("requestfailed", ended.onFail);
      const arm = await armUnload(dpage); // 放行三条读之前备好：不现探的变异形态下导航立刻发起，也要被拦在这一份文档上
      holds.forEach((h) => h.gate.release());
      const settled = await until(() => ended.n >= 3); // 三条读的结束事件都到齐
      const probed = await until(() => profHold.gate.held); // 现探那条读确已发出并被扣住——探已在途
      profHold.gate.release();
      const dialog = await until(() => arm.came() > 0);
      await drain(dpage);
      await new Promise((r) => setTimeout(r, 1200)); // 同一轮里迟到的导航（基线：另两条读各起一次）也要落进读数
      const came = arm.came();
      const profiles = profReads.n;
      const frame = await lv(dpage);
      const path = new URL(dpage.url()).pathname;
      dpage.off("request", profReads.on);
      dpage.off("requestfinished", ended.on);
      dpage.off("requestfailed", ended.onFail);
      holds.forEach((h) => h.undo());
      await profHold.undo();
      await arm.undo();
      allow.forEach((p) => allow4xx.delete(p));
      check("401 分流：同一轮三条读都答 401——去登录只发起一次（卸载前对话框恰弹一次）、在途的身份面探共用（现探的档案读恰一次）；跳转被拦下时文档停在骨架上、不出空态、不出横幅",
        held && settled && ended.failed === 0 && probed && dialog && came === 1 && profiles === 1 && path === "/app/transcripts"
          && frame.skeleton > 0 && frame.empty === null && frame.banner === "none",
        JSON.stringify({ held, settled: ended.n, failed: ended.failed, probed, dialog, came, profiles, path, ...frame }));
      await dpage.context().close();
    });

    // 探针违约（契约：探针不得 reject）：把探针换成 reject 的那一种，同一份文档里读答 401——违约在控制台报出来、这条 401 照旧去登录页
    // （不让编程错误把失效的会话留在原地）。那条报错是本流程预期的：从报错账里摘掉——摘掉的恰一条、打头的文案对得上；账里的其余
    // 交给收尾的「控制台无报错」。页面上下文里 import 到的 api.js 与页面模块是同一个模块实例（地址都不带查询串）
    await scene("probe-rejects", [], async () => {
      const gpage = await newPage(browser, "probe-rejects");
      await gpage.goto(base + (await codeLoginUrl("root")));
      await gpage.waitForSelector(".lt-sider nav");
      await gpage.goto(base + "/app/memories");
      const ready = await lvLoaded(gpage);
      await drain(gpage);
      await gpage.evaluate(async () => {
        const m = await import("/static/js/api.js");
        m.setFaceProbe(() => Promise.reject(new Error("probe contract violated (fixture)")));
      });
      allow4xx.add("/api/memories");
      // 提交加容错：页面不在（变异形态下已被带走）时提交不了——落在断言上（landed 为假），不抛
      const run = await through401(gpage, /\/api\/memories\?/, () => gpage.evaluate(() => document.querySelector("#filter-form")?.requestSubmit()));
      allow4xx.delete("/api/memories");
      const bag = errors["probe-rejects"] ?? [];
      const reported = bag.filter((s) => s.startsWith("console: face probe rejected")).length;
      const rest = bag.filter((s) => !s.startsWith("console: face probe rejected"));
      bag.splice(0, bag.length, ...rest); // 就地摘掉——夹具的监听闭包还往这个数组里记，换一个数组会让之后的报错漏出收尾检查
      check("探针违约：探针 reject 时读答 401 照旧去登录页，违约在控制台报出来（恰一条；摘掉它之后报错账里没有别的）",
        ready && run.landed && reported === 1 && rest.length === 0,
        JSON.stringify({ ready, landed: run.landed, reported, rest: rest.slice(0, 3) }));
      await gpage.context().close();
    });

    // 探针违约的另一种（契约：落定值须是带 face 字符串的对象）：把探针换成回 undefined 的那一种，同一份文档里读答 401——违约在控制台报出来、
    // 这条 401 照旧去登录页（不让编程错误把失效的会话留在原地）。报错同样从账里摘掉——摘掉的恰一条、打头的文案对得上。
    // 修前红在 landed：on401 里读 undefined 的 face 抛 TypeError，这条 401 既不去登录页、也不按失败落地（抛给调用方）。
    await scene("probe-malformed", [], async () => {
      const hpage = await newPage(browser, "probe-malformed");
      await hpage.goto(base + (await codeLoginUrl("root")));
      await hpage.waitForSelector(".lt-sider nav");
      await hpage.goto(base + "/app/memories");
      const ready = await lvLoaded(hpage);
      await drain(hpage);
      await hpage.evaluate(async () => {
        const m = await import("/static/js/api.js");
        m.setFaceProbe(() => undefined);
      });
      allow4xx.add("/api/memories");
      // 提交加容错：页面不在（变异形态下已被带走）时提交不了——落在断言上（landed 为假），不抛
      const run = await through401(hpage, /\/api\/memories\?/, () => hpage.evaluate(() => document.querySelector("#filter-form")?.requestSubmit()));
      allow4xx.delete("/api/memories");
      const bag = errors["probe-malformed"] ?? [];
      const reported = bag.filter((s) => s.startsWith("console: face probe malformed")).length;
      const rest = bag.filter((s) => !s.startsWith("console: face probe malformed"));
      bag.splice(0, bag.length, ...rest); // 就地摘掉——同上
      check("探针违约：探针回 undefined 时读答 401 照旧去登录页，违约在控制台报出来（恰一条；摘掉它之后报错账里没有别的）",
        ready && run.landed && reported === 1 && rest.length === 0,
        JSON.stringify({ ready, landed: run.landed, reported, rest: rest.slice(0, 3) }));
      await hpage.context().close();
    });

    // L9 检索页首屏（不带 q）：检索框之下是提示卡——不是骨架、不是字面 null（?code= 进来落的就是这一页）。
    // 渲染分叉的三支都以 loadView 回 null 为前提：未检索 → 提示卡 / 无命中 / 有命中；第一支写成空分支的话提示卡的赋值
    // 就落在够不着的一支上，页面主体拼出字面 null——首屏此前没有任何断言盖住
    await scene("search-first-screen", [], async () => {
      await lpage.goto(base + "/app/search");
      const ready = await lpage.waitForSelector("#page-body #search-form", { timeout: 8000 }).then(() => true, () => false);
      const v = await lpage.evaluate(() => {
        const body = document.querySelector("#page-body");
        return {
          q: new URL(location.href).searchParams.get("q"),
          cards: document.querySelectorAll("#page-body > .lt-empty").length,
          hint: document.querySelectorAll("#page-body > .lt-empty svg").length,
          skeleton: document.querySelectorAll("#page-body .skeleton").length,
          hits: document.querySelectorAll("#page-body .lt-hit").length,
          stray: /\bnull\b/.test(body?.textContent ?? ""),
        };
      });
      check("检索页首屏：不带 q 打开时页面主体是提示卡（检索框之下恰一张提示卡、没有骨架与命中），没有字面 null——?code= 进来落的就是这一页",
        ready && v.q === null && v.cards === 1 && v.hint === 1 && v.skeleton === 0 && v.hits === 0 && !v.stray, JSON.stringify({ ready, ...v }));
    });

    // L8 检索换词：第二个词的重读被扣住时，第一个词的命中留在屏上（遮罩之下，不是骨架）；放行之后换成新结果（无命中）
    await scene("search-requery", [], async () => {
      await lpage.goto(base + `/app/search?q=${encodeURIComponent("检索用")}`);
      const ready = await lvLoaded(lpage);
      await drain(lpage);
      const before = await lv(lpage);
      const hold = await holdNext(lpage, /\/api\/search\?/);
      await lpage.fill("#q", "不存在的词表zzqx");
      await submit("#search-form");
      const held = await until(() => hold.gate.held);
      const during = await lv(lpage);
      hold.gate.release();
      const settled = await lvQuiet(lpage);
      await drain(lpage);
      const after = await lv(lpage);
      await hold.undo();
      check("检索换词：第二个词的重读被扣住时第一个词的命中留在屏上（遮罩之下，不是骨架）；放行之后换成新结果（无命中）",
        ready && before.hits > 0 && held && during.hits === before.hits && during.skeleton === 0 && during.spinmask === 0
          && during.refetch && during.busy === "true" && during.banner === "none"
          && settled && after.hits === 0 && after.skeleton === 0 && after.spinmask === 0 && !after.refetch
          && typeof after.empty === "string" && after.empty.length > 0 && after.banner === "none",
        JSON.stringify({ ready, held, settled, before: brief(before), during, after: brief(after) }));
    });
    // ---- 加载助手收尾：重取期间键盘进不来 / 后退或前进回到本页时页面重验 / 401 早退那一帧在恢复时补跑 / 转圈与光标 ----
    // 合成恢复 = 页面上派发带 persisted 的 pageshow（套件缺省的浏览器里 bfcache 是关着的）；真实的往返另起一个浏览器量，排在最后
    const restore = (pg, persisted = true) =>
      pg.evaluate((p) => { dispatchEvent(new PageTransitionEvent("pageshow", { persisted: p })); }, persisted);
    // 数页面上路径匹配 re 的请求——一次重验 = 那条读多发一次
    const countGets = (pg, re) => {
      const c = { n: 0 };
      c.on = (r) => { if (re.test(r.url())) c.n += 1; };
      pg.on("request", c.on);
      c.off = () => pg.off("request", c.on);
      return c;
    };
    // ---- 回到本页的另两个触发面：合成「切回本页」「网络恢复」、把页面的时钟往前拨 ----
    // 无头下 bringToFront 不会让页面真的变隐藏 / 可见（实测 0 次 visibilitychange）——在页面上覆盖 document.visibilityState、派发
    // visibilitychange，派完删掉覆盖；vis 给 "hidden" 合成「离开」。网络恢复在 window 上派发 online
    const reshow = (pg, vis = "visible") =>
      pg.evaluate((v) => {
        Object.defineProperty(document, "visibilityState", { configurable: true, get: () => v });
        document.dispatchEvent(new Event("visibilitychange"));
        delete document.visibilityState;
      }, vis);
    const backOnline = (pg) => pg.evaluate(() => { dispatchEvent(new Event("online")); });
    // 把页面上的时钟往前拨 ms：只包一层 Date.now（同一个文档里可以重复拨）。切回 / 网络恢复的重验看「上一次落地之后过了多久」，
    // 等真时间太慢
    const age = (pg, ms) => pg.evaluate((x) => {
      if (!window.__uiAge) {
        const real = Date.now;
        let skew = 0;
        Date.now = () => real() + skew;
        window.__uiAge = (d) => { skew += d; };
      }
      window.__uiAge(x);
    }, ms);
    // 焦点读数：先把焦点放到 startSel（页面主体之外、排在它前面的一个控件），再对页面主体里的第一个按钮 focus()——页面主体
    // 带 inert 时聚焦不生效；最后从 startSel 起连按 Tab，数焦点落进页面主体的次数。起点控件不在时 hasStart 为假——那几项读数
    // 不算数（读它的断言在合取里带上 hasStart）
    const focusProbe = async (pg, startSel, presses = 6) => {
      const first = await pg.evaluate((sel) => {
        const body = document.querySelector("#page-body");
        const startEl = document.querySelector(sel); if (startEl) startEl.focus();
        const startedOutside = !body.contains(document.activeElement);
        const inBtn = document.querySelector("#page-body button"); if (inBtn) inBtn.focus();
        return { hasStart: !!startEl, startedOutside, focusInside: body.contains(document.activeElement) };
      }, startSel);
      await pg.evaluate((sel) => { const startEl = document.querySelector(sel); if (startEl) startEl.focus(); }, startSel);
      let landed = 0;
      for (let i = 0; i < presses; i++) {
        await pg.keyboard.press("Tab");
        if (await pg.evaluate(() => document.querySelector("#page-body").contains(document.activeElement))) landed += 1;
      }
      return { ...first, tabLandedInside: landed };
    };

    // 给页面主体里的一个元素打标记（挂在元素对象上）：之后还读得到 = 这一块没有被重画（重画会整块重写 innerHTML）
    const markEl = (pg, sel) => pg.evaluate((s) => { const el = document.querySelector(s); if (!el) return false; el.__uiMark = 1; return true; }, sel);
    const marked = (pg, sel) => pg.evaluate((s) => document.querySelector(s)?.__uiMark === 1, sel);
    // I1 重取期间键盘进不来：筛选提交起重读、重读被扣住——页面主体带 inert：对它里面的按钮 focus() 不生效、从页头按钮起
    // 连按 Tab 焦点不落进去；放行之后 inert 撤掉、聚焦照常。（「原来在里面的焦点被移走」不拿来当断言：重读开头的重渲染
    // 本来就换掉了整个页面主体，里面的控件连同焦点一起没了——修前修后都成立）
    await scene("refetch-inert", [], async () => {
      await lpage.goto(base + "/app/memories");
      const ready = await lvLoaded(lpage);
      await drain(lpage);
      const before = await lv(lpage);
      const hold = await holdNext(lpage, /\/api\/memories\?/);
      await lpage.evaluate(() => {
        document.querySelector("#filter-form input, #filter-form select").focus();
        document.querySelector("#filter-form").requestSubmit();
      });
      const held = await until(() => hold.gate.held);
      const during = await lv(lpage);
      const probe = await focusProbe(lpage, ".lt-pagehead .actions button");
      hold.gate.release();
      const settled = await lvQuiet(lpage);
      await drain(lpage);
      const after = await lv(lpage);
      const probeAfter = await focusProbe(lpage, ".lt-pagehead .actions button");
      await hold.undo();
      check("重取期间键盘进不来：memories——重读被扣住时页面主体带 inert：里面的按钮聚焦不了、从页头按钮起连按 Tab 焦点不落进去；放行之后 inert 撤掉、聚焦照常",
        ready && before.rows > 0 && held && during.inert && during.refetch && during.busy === "true"
          && during.skeleton === 0 && during.rows === before.rows
          && probe.hasStart && probe.startedOutside && !probe.focusInside && probe.tabLandedInside === 0
          && settled && !after.inert && !after.refetch && probeAfter.hasStart && probeAfter.focusInside && after.rows === before.rows && after.banner === "none",
        JSON.stringify({ ready, held, during, probe, settled, after, probeAfter }));
    });
    // I1 记忆详情页一条：置顶开关触发重读、行读被扣住——同样的读数（详情页的页头没有按钮时从顶栏的语言按钮起按）
    await scene("detail-inert", [], async () => {
      const dpage = await newPage(browser, "detail-inert");
      await dpage.goto(base + (await codeLoginUrl("root")));
      await dpage.waitForSelector(".lt-sider nav");
      const ivRow = await mk("重取期间键盘进不来 · 详情页");
      const ivPath = `/api/memories/${ivRow}`;
      await dpage.goto(base + `/app/memories/detail?id=${ivRow}`);
      const ready = await lvLoaded(dpage);
      await drain(dpage);
      const start = ".lt-pagehead .actions button, .lt-header #btn-lang";
      const hold = await holdNext(dpage, ivPath);
      await dpage.evaluate(() => {
        const pin = document.querySelector("#page-body .actions-row #btn-pin");
        pin.focus();
        pin.click();
      });
      const held = await until(() => hold.gate.held);
      const during = await lv(dpage);
      const probe = await focusProbe(dpage, start);
      hold.gate.release();
      const settled = await lvQuiet(dpage);
      await drain(dpage);
      const after = await lv(dpage);
      const probeAfter = await focusProbe(dpage, start);
      await hold.undo();
      check("重取期间键盘进不来：记忆详情页——置顶开关触发的重读被扣住时页面主体带 inert：里面的按钮聚焦不了、连按 Tab 焦点不落进去；放行之后 inert 撤掉、聚焦照常",
        ready && held && during.inert && during.refetch && during.skeleton === 0
          && probe.hasStart && probe.startedOutside && !probe.focusInside && probe.tabLandedInside === 0
          && settled && !after.inert && !after.refetch && probeAfter.hasStart && probeAfter.focusInside && after.banner === "none",
        JSON.stringify({ ready, held, during, probe, settled, after, probeAfter }));
      await api(ivPath, { method: "PATCH", body: JSON.stringify({ pinned: false }) });
      await dpage.context().close();
    });

    // I2′ 恢复后重验走后台：persisted: false 的 pageshow（首次加载那一次也是它）不起重读；persisted: true 让页面把自己的加载
    // 重跑一遍——重读在后台：扣住期间旧行留在屏上、没有遮罩、不置 inert；放行之后数据没变、页面主体没有重画（打过的标记还在）
    await scene("restore-background", [], async () => {
      await lpage.goto(base + "/app/memories");
      const ready = await lvLoaded(lpage);
      await drain(lpage);
      const before = await lv(lpage);
      const ROW = "#page-body table tbody tr";
      const markedBefore = await markEl(lpage, ROW);
      const gets = countGets(lpage, /\/api\/memories\?/);
      await restore(lpage, false);
      const quiet = await until(() => gets.n > 0, 600); // 600 毫秒内没有新读 → false
      const hold = await holdNext(lpage, /\/api\/memories\?/);
      await restore(lpage);
      const held = await until(() => hold.gate.held);
      const during = await lv(lpage);
      const markedDuring = await marked(lpage, ROW);
      hold.gate.release();
      await drain(lpage);
      const after = await lv(lpage);
      const stillMarked = await marked(lpage, ROW);
      await hold.undo();
      gets.off();
      check("恢复后重验走后台：memories——persisted: false 的 pageshow 不起重读；persisted: true 起一次重读——扣住期间旧行留在屏上、没有遮罩、不置 inert；放行之后数据没变、页面主体没有重画",
        ready && before.rows > 0 && markedBefore && !quiet && held && gets.n === 1
          && !during.refetch && !during.inert && during.busy === null && during.skeleton === 0 && during.spinmask === 0
          && during.rows === before.rows && markedDuring && stillMarked
          && !after.refetch && !after.inert && after.busy === null && after.rows === before.rows && after.banner === "none",
        JSON.stringify({ ready, quiet, held, gets: gets.n, markedBefore, during, markedDuring, stillMarked, after }));
    });
    // 团队页接上共用加载助手之后的同一条：合成恢复起一次后台重验——主读（/api/teams）扣住期间两栏都在、没有遮罩、不置 inert；
    // 放行之后数据没变：左栏 / 信息卡 / 面板都没有重画（打过的标记还在）、当前团队与页签保留、没有横幅；清单落地之后成员清单
    // 与记忆数各重取一次（回到本页时它们也是新的）。修前团队页没登记 refetchOnReturn：恢复不起重读（held 为假）。夹具经接口建
    // 两个团队（选中的不是首个——重验后回落到首个会被看出来）、一个归属项目与一名成员；页面登录的是 root（超管）
    await scene("teams-restore", [], async () => {
      const must = (r, what) => { if (r.status >= 300) throw new Error(`seed failed ${what} ${r.status} ${r.text}`); };
      for (const code of ["alpha", "zeta"]) {
        must(await api("/api/teams", { method: "POST", body: JSON.stringify({ code, name: `重验团队 ${code}` }) }), `team ${code}`);
      }
      must(await api("/api/projects", { method: "POST", body: JSON.stringify({ code: "rstp", name: "重验项目", teams: ["team:zeta"] }) }), "project");
      must(await api("/api/teams/team%3Azeta/members/bob", { method: "PUT", body: JSON.stringify({ role: "reader" }) }), "member");
      await lpage.goto(base + "/app/teams");
      const ready = await lpage.waitForFunction(() => !!document.querySelector('.lt-teamlist [data-team="team:zeta"]'), null, { timeout: 15000 }).then(() => true, () => false);
      // 选中不在首位的团队、切到「项目」页签：重验之后团队与页签都该原样保留
      await lpage.click('.lt-teamlist [data-team="team:zeta"]');
      await lpage.waitForFunction(() => document.getElementById("team-info")?.textContent.includes("team:zeta"), null, { timeout: 8000 });
      await lpage.click('.lt-tabs [data-tab="projects"]');
      await lpage.waitForFunction(() => document.querySelector('.lt-tabs [data-tab="projects"]')?.getAttribute("aria-selected") === "true", null, { timeout: 8000 });
      await drain(lpage);
      const teamView = () => lpage.evaluate(() => ({
        team: document.querySelector(".lt-teamlist button.active")?.dataset.team ?? "",
        tab: document.querySelector(".lt-tabs .active")?.dataset.tab ?? "",
        hash: location.hash,
        panel: !!document.getElementById("panel"),
        rows: document.querySelectorAll("#panel tbody tr").length,
      }));
      const before = { ...(await lv(lpage)), ...(await teamView()) };
      const SIDE = ".lt-teamlist", INFO = "#team-info", PANEL = "#panel .lt-card";
      const marks = () => Promise.all([SIDE, INFO, PANEL].map((s) => marked(lpage, s))).then((all) => all.every(Boolean));
      const markedBefore = (await markEl(lpage, SIDE)) && (await markEl(lpage, INFO)) && (await markEl(lpage, PANEL));
      const gets = countGets(lpage, /\/api\/teams(\?|$)/);
      const mgets = countGets(lpage, /\/api\/teams\/[^/?]+\/members$/);
      const cgets = countGets(lpage, /\/api\/memories\?scope=/);
      const hold = await holdNext(lpage, /\/api\/teams$/);
      await restore(lpage);
      const held = await until(() => hold.gate.held);
      const during = { ...(await lv(lpage)), ...(await teamView()) };
      const markedDuring = await marks();
      hold.gate.release();
      await drain(lpage);
      const after = { ...(await lv(lpage)), ...(await teamView()) };
      const stillMarked = await marks();
      await hold.undo();
      gets.off(); mgets.off(); cgets.off();
      check("恢复后重验走后台：团队页——persisted: true 起一次重读（/api/teams 恰一次）：扣住期间两栏都在、没有遮罩、不置 inert；放行之后数据没变、左栏 / 信息卡 / 面板没有重画（打过的标记还在），当前团队与页签保留、没有横幅；成员清单与记忆数各重取一次",
        ready && before.rows === 1 && before.team === "team:zeta" && before.tab === "projects" && markedBefore && held && gets.n === 1
          && !during.refetch && !during.inert && during.busy === null && during.skeleton === 0 && during.spinmask === 0
          && during.panel && during.rows === 1 && during.team === "team:zeta" && markedDuring
          && !after.refetch && !after.inert && after.busy === null && after.skeleton === 0 && after.spinmask === 0 && after.panel && after.rows === 1
          && stillMarked && after.team === "team:zeta" && after.tab === "projects" && after.hash === before.hash && after.banner === "none"
          && mgets.n === 1 && cgets.n === 2,
        JSON.stringify({ ready, before, markedBefore, held, gets: gets.n, mgets: mgets.n, cgets: cgets.n, during, markedDuring, after, stillMarked }));
    });
    // 团队页的后台重验让路（取回的数据变了、页面主体里有草稿）：画面不动——屏上还是离开前的那一帧（当前团队已被别处删掉：高亮 /
    // 信息卡 / 面板还是它，打过的标记还在），没有遮罩、不置 inert、没有错误横幅，出一句「有未提交的输入，已暂停自动刷新」；屏上看到
    // 的与页面内部一致——点「编辑团队」弹出的表单，名称字段是被删团队的名称（不是回落到的那一个；看完关掉，不改数据）。修前取数回调
    // 直接写回 state.team：让路的那一次画面没跟、state 里已换成回落的那一个，表单里就是它的名称。夹具另建两个团队（选中的不在首位、
    // 名下有一名成员——成员筛选框才在场），草稿 = 成员筛选框里打进去的字（可信事件）
    await scene("teams-held", [], async () => {
      const must = (r, what) => { if (r.status >= 300) throw new Error(`seed failed ${what} ${r.status} ${r.text}`); };
      const HELD = "有未提交的输入，已暂停自动刷新"; // common.load.held 的 zh 文案
      for (const [code, name] of [["hfirst", "让路甲"], ["hgone", "让路乙"]]) {
        must(await api("/api/teams", { method: "POST", body: JSON.stringify({ code, name }) }), `team ${code}`);
      }
      must(await api("/api/teams/team%3Ahgone/members/bob", { method: "PUT", body: JSON.stringify({ role: "reader" }) }), "member");
      await lpage.goto(base + "/app/teams");
      await lpage.waitForSelector('.lt-teamlist [data-team="team:hgone"]', { timeout: 15000 });
      await lpage.click('.lt-teamlist [data-team="team:hgone"]');
      await lpage.waitForFunction(() => document.getElementById("team-info")?.textContent.includes("team:hgone"), null, { timeout: 8000 });
      const FILTER = "#m-toolbar input[name=q]";
      await lpage.waitForSelector(FILTER, { timeout: 8000 });
      await lpage.click(FILTER);
      await lpage.keyboard.type("bo"); // 草稿：筛选框里打进去的字（匹配 bob）
      await lpage.waitForFunction(() => document.querySelectorAll("#panel tbody tr").length === 1, null, { timeout: 8000 });
      await drain(lpage);
      const teamView = () => lpage.evaluate(() => ({
        team: document.querySelector(".lt-teamlist button.active")?.dataset.team ?? "",
        info: document.getElementById("team-info")?.textContent.replace(/\s+/g, " ") ?? "",
        hash: location.hash,
        filter: document.querySelector("#m-toolbar input[name=q]")?.value ?? null,
      }));
      const before = { ...(await lv(lpage)), ...(await teamView()) };
      const ACTIVE = ".lt-teamlist button.active", INFO = "#team-info", PANEL = "#panel .lt-card";
      const marks = () => Promise.all([ACTIVE, INFO, PANEL].map((s) => marked(lpage, s))).then((all) => all.every(Boolean));
      const markedBefore = (await markEl(lpage, ACTIVE)) && (await markEl(lpage, INFO)) && (await markEl(lpage, PANEL));
      const gets = countGets(lpage, /\/api\/teams(\?|$)/);
      must(await api("/api/teams/team%3Ahgone", { method: "DELETE" }), "delete hgone");
      await restore(lpage);
      // 提示 2.8 秒即散：等到它出现再 drain（读数只看有没有出过）
      const toast = await lpage.waitForFunction((text) => [...document.querySelectorAll("#lt-message .item")].some((n) => n.textContent.includes(text)), HELD, { timeout: 8000 }).then(() => true, () => false);
      await drain(lpage);
      const during = { ...(await lv(lpage)), ...(await teamView()) };
      const stillMarked = await marks();
      gets.off();
      // 屏上看到的与页面内部一致：点「编辑团队」，表单的名称字段该是被删团队的名称；看完 Esc 关掉
      await lpage.click("#btn-edit-team", { timeout: 3000 }).catch(() => null);
      const formName = await lpage.evaluate(() => document.querySelector('#lt-modal-form [name="name"]')?.value ?? null);
      await lpage.keyboard.press("Escape");
      await lpage.waitForFunction(() => !document.querySelector("#lt-modal-form[open]"), null, { timeout: 8000 }).catch(() => null);
      check("后台重验让路的那一次画面不动、屏上看到的与页面内部一致：团队页——成员筛选框里有草稿、当前团队在别处被删之后恢复：出一句「有未提交的输入，已暂停自动刷新」；左栏高亮 / 信息卡 / 面板还是被删的那个团队（打过的标记还在）、没有遮罩、不置 inert、没有错误横幅；点「编辑团队」弹出的表单名称是被删团队的名称（不是回落到的那一个）",
        before.team === "team:hgone" && before.filter === "bo" && before.rows === 1 && markedBefore && gets.n === 1 && toast && stillMarked
          && !during.refetch && !during.inert && during.busy === null && during.skeleton === 0 && during.spinmask === 0 && during.banner === "none"
          && during.team === "team:hgone" && /让路乙/.test(during.info) && during.filter === "bo" && during.rows === 1 && during.hash === before.hash
          && formName === "让路乙",
        JSON.stringify({ before, markedBefore, gets: gets.n, toast, during, stillMarked, formName }));
    });
    // I2′ 个人设置页一条 + J1：这一页的 reload 开头有「首次加载先画骨架过身份门」的一步——恢复时的重读是重取，旧档案（编辑表单卡）
    // 留在屏上。重读走后台、不阻塞：输入框里打进去的草稿与焦点都留着、页面主体里的按钮能聚焦；数据没变，放行之后不重画
    await scene("profile-restore", [], async () => {
      const ppage = await newPage(browser, "profile-restore");
      await ppage.goto(base + (await codeLoginUrl("root")));
      await ppage.waitForSelector(".lt-sider nav");
      await ppage.goto(base + "/app/profile");
      const ready = await ppage.waitForFunction(() => !!document.querySelector("#page-body #profile-form"), null, { timeout: 8000 })
        .then(() => true, () => false);
      await drain(ppage);
      const before = await lv(ppage);
      const INPUT = "#page-body #profile-form input[name='display_name']";
      const DRAFT = "草稿未保存";
      const draftOf = () => ppage.evaluate((s) => document.querySelector(s)?.value ?? null, INPUT);
      const focusIn = () => ppage.evaluate((s) => document.activeElement === document.querySelector(s), INPUT);
      // 提示读数：预建提示宿主（message() 见宿主已在不另建），挂 MutationObserver 记下每一条出过的提示文案——提示 2.8 秒后自撤，事后数 DOM 数不到
      const watchToasts = () => ppage.evaluate(() => {
        let host = document.getElementById("lt-message");
        if (!host) {
          host = document.createElement("div");
          host.id = "lt-message";
          host.className = "lt-message";
          document.body.appendChild(host);
        }
        window.__toastObs?.disconnect(); // 再调一次是从这一步起重记：先摘掉上一个观察者，免得一条提示记两遍
        window.__toasts = [];
        window.__toastObs = new MutationObserver((ms) => {
          for (const m of ms) for (const n of m.addedNodes) if (n instanceof Element && n.classList.contains("item")) window.__toasts.push(n.textContent.trim());
        });
        window.__toastObs.observe(host, { childList: true });
      });
      const toasts = () => ppage.evaluate(() => window.__toasts.slice());
      const HELD = "有未提交的输入，已暂停自动刷新"; // common.load.held 的 zh 文案
      const FORM = "#page-body #profile-form";
      await watchToasts();
      await ppage.fill(INPUT, DRAFT); // fill 之后焦点在这个输入框里
      const draftBefore = await draftOf();
      const focusBefore = await focusIn();
      // 恢复时外壳也在同一条路径上读一次（回到本页探一次身份面，排在页面主读之后）：下面数的是「页面主读一条 + 外壳一条」
      const gets = countGets(ppage, /\/api\/me\/profile/);
      const hold = await holdNext(ppage, "/api/me/profile");
      await restore(ppage);
      const held = await until(() => hold.gate.held);
      const during = await lv(ppage);
      const formDuring = await ppage.evaluate(() => !!document.querySelector("#page-body #profile-form"));
      const draftDuring = await draftOf();
      const focusDuring = await focusIn();
      // 页面主体里的按钮能聚焦（没有置 inert）；读完把焦点放回输入框
      const btnFocus = await ppage.evaluate(() => {
        const b = document.querySelector("#page-body #profile-form button");
        if (!b) return false;
        b.focus();
        const ok = document.activeElement === b;
        document.querySelector("#page-body #profile-form input[name='display_name']").focus();
        return ok;
      });
      hold.gate.release();
      await drain(ppage);
      const after = await lv(ppage);
      const draftAfter = await draftOf();
      const focusAfter = await focusIn();
      await hold.undo();
      gets.off();
      check("恢复后重验走后台：个人设置页——persisted: true 之后重读被扣住时旧档案（编辑表单卡）留在屏上、没有遮罩、不置 inert（不是骨架）；放行之后数据没变、落地不重画",
        ready && before.rows > 0 && held && gets.n === 2 && formDuring && !during.refetch && !during.inert && during.busy === null
          && during.skeleton === 0 && draftDuring === DRAFT && !after.refetch && !after.inert && after.busy === null
          && after.skeleton === 0 && after.rows === before.rows && after.banner === "none",
        JSON.stringify({ ready, held, gets: gets.n, formDuring, before: brief(before), during, after: brief(after) }));
      check("恢复重验走后台不冲掉未提交的输入：个人设置页——重读被扣住时草稿还在、焦点还在输入框里、页面主体里的按钮能聚焦；放行之后草稿与焦点照旧",
        ready && held && draftBefore === DRAFT && focusBefore && draftDuring === DRAFT && focusDuring && btnFocus
          && draftAfter === DRAFT && focusAfter && after.banner === "none",
        JSON.stringify({ draftBefore, focusBefore, draftDuring, focusDuring, btnFocus, draftAfter, focusAfter }));
      const toastsAfter1 = await toasts();
      check("恢复重验走后台：个人设置页——数据没变、表单里有未提交的输入：不出提示（没变的那一支照旧什么都不出）",
        held && toastsAfter1.length === 0,
        JSON.stringify({ held, toastsAfter1 }));

      // J2 数据变了、而表单里有未提交的输入：不重画 + 一句提示（主流的保守近似——React Query 与表单库各管各的状态；这里没有组件树）。
      // 重读被扣住期间经 REST 改服务端的档案 → 放行：用户输入的值还在（服务端改掉的那一格没被盖掉）、表单元素还是原来那个（没重画）、
      // 出一句提示；草稿还在时再恢复一次——服务端那处改动还没落地，仍判「变了」再试一次（读恰一次）、仍不重画、提示不重复出。
      // 页面登录的是 root——档案要按 root 的令牌改（api 缺省用夹具超管的令牌，改到的是另一个人的档案）
      const CHANGED = "服务端改过的显示名";
      const meProfile = (method, body) => api("/api/me/profile", body === undefined ? { method } : { method, body: JSON.stringify(body) }, rootTok);
      const origName = (await meProfile("GET")).json?.display_name ?? "";
      await drain(ppage);
      await ppage.fill(INPUT, DRAFT);
      const formMarked2 = await markEl(ppage, FORM);
      await watchToasts(); // 从这一步起记提示
      const hold2 = await holdNext(ppage, "/api/me/profile");
      await restore(ppage);
      const held2 = await until(() => hold2.gate.held);
      const r = await meProfile("PATCH", { display_name: CHANGED });
      const draftDuring2 = await draftOf();
      hold2.gate.release();
      await drain(ppage);
      const draftAfter2 = await draftOf();
      const after2 = await lv(ppage);
      const formKept2 = await marked(ppage, FORM);
      const toastsAfter2 = await toasts();
      await hold2.undo();
      check("恢复重验走后台：个人设置页——服务端的档案变了、而表单里有未提交的输入：扣住期间草稿还在，放行之后不重画（表单元素还是原来那个）、用户输入的值还在（服务端改掉的那一格没被盖掉）、出一句提示",
        r.status < 300 && held2 && formMarked2 && draftDuring2 === DRAFT && draftAfter2 === DRAFT && draftAfter2 !== CHANGED
          && formKept2 && !after2.refetch && !after2.inert && after2.skeleton === 0 && after2.banner === "none"
          && toastsAfter2.length === 1 && toastsAfter2[0] === HELD,
        JSON.stringify({ patch: r.status, held2, formMarked2, draftDuring2, draftAfter2, formKept2, after: brief(after2), toastsAfter2 }));
      const gets2 = countGets(ppage, /\/api\/me\/profile/); // 页面主读一条 + 外壳一条（同上）
      const g0 = gets2.n;
      const hold3 = await holdNext(ppage, "/api/me/profile");
      await restore(ppage);
      const held3 = await until(() => hold3.gate.held);
      hold3.gate.release();
      await drain(ppage);
      const draftAgain = await draftOf();
      const formKept3 = await marked(ppage, FORM);
      const toastsAfter3 = await toasts();
      await hold3.undo();
      gets2.off();
      check("恢复重验走后台：个人设置页——输入仍未提交时再恢复一次：服务端那处改动还没落地，仍再试一次（读恰一次）、仍不重画、草稿还在；同一页连续触发只出一条提示",
        held3 && gets2.n - g0 === 2 && draftAgain === DRAFT && formKept3 && toastsAfter3.length === 1 && toastsAfter3[0] === HELD,
        JSON.stringify({ held3, gets: gets2.n - g0, draftAgain, formKept3, toastsAfter3 }));
      await meProfile("PATCH", { display_name: origName }); // 夹具的档案改回去
      await drain(ppage);

      // J3 后台重验失败不动画面：主读答 500——草稿还在、没有骨架与空态、原因在顶部横幅里
      await ppage.fill(INPUT, DRAFT);
      allow4xx.add("/api/me/profile");
      const undo = await failNext(ppage, "/api/me/profile", 500, "profile restore probe");
      await restore(ppage);
      const seen = await waitBanner(ppage, "profile restore probe");
      await drain(ppage);
      const v = await lv(ppage);
      const draftAfter3 = await draftOf();
      await undo();
      allow4xx.delete("/api/me/profile");
      check("后台重验失败不动画面：个人设置页——主读答 500：草稿还在、没有骨架与空态、原因在顶部横幅里",
        seen && draftAfter3 === DRAFT && v.skeleton === 0 && v.empty === null && v.rows === before.rows && !v.refetch && !v.inert
          && v.banner === "flex" && v.bannerText === "HTTP 500 profile restore probe",
        JSON.stringify({ seen, draftAfter3, ...v }));
      await ppage.context().close();
    });

    // 实体页几条：展开的行详情不在页面状态里（按需取回、写进当时的占位）。恢复重验走后台、数据没变：那一块不动、详情不重取；
    // 那一行的数据变了、或那一行已不在清单里，落地重画之后照旧：前者重取详情、后者收起占位；用户发起的重读失败收起占位（旧行与横幅照留），后台重验失败时展开的是完整详情卡——留着它、那一块不重画（屏上还是占位的照旧收起）。
    // 实体夹具：team:demo 下两实体一关系（段首直插）。行数只数清单行（tr.rowlink）——详情里还套着别名表与关系表
    await scene("entity-restore", [], async () => {
      const entView = (pg) => pg.evaluate(() => {
        const body = document.querySelector("#page-body");
        const tr = document.querySelector("#page-body tr[data-detail]");
        return {
          listRows: document.querySelectorAll("#page-body tr.rowlink").length,
          detail: !!tr,
          placeholder: !!tr?.querySelector(":scope > td > .lt-spinmask"),
          filled: !!tr?.querySelector(".lt-card-body") && !tr?.querySelector(".lt-spinmask"),
          spinmask: document.querySelectorAll("#page-body .lt-spinmask").length,
          refetch: body.classList.contains("lt-refetch"),
          banner: document.querySelector("#lt-alert")?.style.display ?? "",
          bannerText: document.querySelector("#lt-alert [data-text]")?.textContent ?? "",
        };
      });
      // 详情取回 = 展开行里有卡片体、没有转圈（页内条件用 waitForFunction——harness 的 until 只等页面外的条件，
      // 谓词回 Promise 时恒真）
      const detailFilled = (ms) => lpage.waitForFunction(() => {
        const tr = document.querySelector("#page-body tr[data-detail]");
        return !!tr?.querySelector(".lt-card-body") && !tr.querySelector(".lt-spinmask");
      }, null, { timeout: ms }).then(() => true, () => false);
      // 打开实体页、按 team:demo 筛选（夹具的实体在这个范围里——不带范围的清单对当前身份是空的）、展开第一行并等详情取回。
      // 回一句结论而不是布尔：断言红了的时候读数里直接看得出是哪一步没成（「行点不动」= 重取之后页面主体还是 inert——连锁类
      // 变异之下如此）；点行限时，等不到就落在这条断言上，不抛
      const openFirst = async () => {
        await lpage.goto(base + "/app/entities");
        await lvLoaded(lpage);
        await lpage.fill("#toolbar input[name='scope']", "team:demo");
        await submit("#toolbar");
        if (!(await lvQuiet(lpage))) return "筛选起的重读没有落定";
        await drain(lpage);
        const rows = await lpage.evaluate(() => document.querySelectorAll("#page-body tr.rowlink").length);
        if (!rows) return "筛选后的清单是空的";
        if (!(await lpage.click("tr.rowlink", { timeout: 3000 }).then(() => true, () => false))) return "行点不动";
        return (await detailFilled(8000)) ? "ok" : "详情没有取回";
      };
      {
        const ready = await openFirst();
        const before = await entView(lpage);
        const ROW = "#page-body tr[data-detail]";
        const markedBefore = await markEl(lpage, ROW);
        const gets = countGets(lpage, /\/api\/entities(\?|$)/);
        const dgets = countGets(lpage, /\/api\/entities\/[^/?]+(\?|$)/);
        const hold = await holdNext(lpage, /\/api\/entities(\?|$)/);
        await restore(lpage);
        const held = await until(() => hold.gate.held);
        const during = await entView(lpage);
        const markedDuring = await marked(lpage, ROW);
        hold.gate.release();
        await drain(lpage);
        const after = await entView(lpage);
        const stillMarked = await marked(lpage, ROW);
        await hold.undo();
        gets.off();
        dgets.off();
        check("恢复后重验走后台：实体页——展开一行之后恢复，数据没变：扣住期间那一行不动（没有遮罩）；放行之后列表不重画、展开行的详情不重取（详情读恰 0 次新增），展开行还在且里面不是转圈",
          ready === "ok" && held && markedBefore && gets.n === 1 && !during.refetch && !during.placeholder && markedDuring && stillMarked
            && after.detail && !after.placeholder && after.listRows === before.listRows && !after.refetch && dgets.n === 0 && after.banner === "none",
          JSON.stringify({ ready, held, gets: gets.n, dgets: dgets.n, markedBefore, markedDuring, stillMarked, during, after }));
      }
      {
        // 后台重验失败时展开的是完整详情卡（入口不渲染）：留着它、那一块不重画，原因进横幅——与加载助手「后台重验失败画面不动」的
        // 契约一致。打在展开行上的标记还读得到 = 那一块没有被重画
        const ready = await openFirst();
        const ROW = "#page-body tr[data-detail]";
        const markedBefore = await markEl(lpage, ROW);
        const before = await entView(lpage);
        allow4xx.add("/api/entities");
        const undo = await failNext(lpage, /\/api\/entities(\?|$)/, 500, "list restore probe");
        await restore(lpage);
        const seen = await waitBanner(lpage, "list restore probe");
        await drain(lpage);
        const v = await entView(lpage);
        const stillMarked = await marked(lpage, ROW);
        await undo();
        allow4xx.delete("/api/entities");
        check("恢复重验走后台：实体页·重读失败——旧行留着、展开的详情卡留着且那一块没有重画（里面不是转圈）、原因在顶部横幅里",
          ready === "ok" && seen && markedBefore && stillMarked && v.listRows === before.listRows && v.detail && !v.placeholder && v.spinmask === 0
            && !v.refetch && v.banner === "flex" && v.bannerText === "HTTP 500 list restore probe",
          JSON.stringify({ ready, seen, markedBefore, stillMarked, before, ...v }));
      }
      {
        // 切回标签页那一条触发面同理：时钟拨旧（数据已旧）之后切回，重验失败——详情卡留着
        const ready = await openFirst();
        const ROW = "#page-body tr[data-detail]";
        const markedBefore = await markEl(lpage, ROW);
        const before = await entView(lpage);
        await age(lpage, 60000);
        allow4xx.add("/api/entities");
        const undo = await failNext(lpage, /\/api\/entities(\?|$)/, 500, "entity tab probe");
        await reshow(lpage);
        const seen = await waitBanner(lpage, "entity tab probe");
        await drain(lpage);
        const v = await entView(lpage);
        const stillMarked = await marked(lpage, ROW);
        await undo();
        allow4xx.delete("/api/entities");
        check("切回重验走后台：实体页——重验失败：旧行留着、展开的详情卡留着且那一块没有重画（里面不是转圈）、原因在顶部横幅里",
          ready === "ok" && seen && markedBefore && stillMarked && v.listRows === before.listRows && v.detail && !v.placeholder && v.spinmask === 0
            && !v.refetch && v.banner === "flex" && v.bannerText === "HTTP 500 entity tab probe",
          JSON.stringify({ ready, seen, markedBefore, stillMarked, before, ...v }));
      }
      {
        // 那一行已不在清单里：重读的应答里摘掉展开的那一行（取真实应答来改，不是凭空造的清单）；放行之后那一行回到清单里。
        // 落地等的是「那条读发出去了」（不看遮罩——遮罩在不在不是这一条量的事）
        const ready = await openFirst();
        const openId = await lpage.evaluate(() => document.querySelector("#page-body tr[data-detail]")?.dataset.detail ?? null);
        const before = await entView(lpage);
        const rx = /\/api\/entities(\?|$)/;
        const gets = countGets(lpage, rx);
        const without = async (route) => {
          const resp = await route.fetch();
          const body = await resp.json();
          await route.fulfill({ status: 200, contentType: "application/json",
            body: JSON.stringify({ ...body, items: (body.items ?? []).filter((e) => e.id !== openId) }) });
        };
        await lpage.route(rx, without);
        await restore(lpage);
        const sent = await until(() => gets.n === 1);
        await drain(lpage);
        const mid = await entView(lpage);
        await lpage.unroute(rx, without);
        await restore(lpage);
        const back = await until(() => gets.n === 2);
        await drain(lpage);
        const after = await entView(lpage);
        gets.off();
        check("恢复后重验：实体页·那一行已不在清单里——落地后没有展开行；那一行之后再回到清单里时不会自己重新展开",
          ready === "ok" && !!openId && sent && back && !mid.refetch && !mid.detail && mid.spinmask === 0 && mid.listRows === before.listRows - 1
            && !after.refetch && !after.detail && after.spinmask === 0 && after.listRows === before.listRows && after.banner === "none",
          JSON.stringify({ ready, openId: !!openId, sent, back, mid, after }));
      }
      {
        // J7 那一行的数据变了才重取详情：重读的应答里把展开的那一行的名字改掉（取真实应答来改；那一行还在清单里）——
        // 落地重画之后详情重取恰一次，清单里带上了新的名字
        const ready = await openFirst();
        const openId = await lpage.evaluate(() => document.querySelector("#page-body tr[data-detail]")?.dataset.detail ?? null);
        const rx = /\/api\/entities(\?|$)/;
        const gets = countGets(lpage, rx);
        const dgets = countGets(lpage, /\/api\/entities\/[^/?]+(\?|$)/);
        const renamed = async (route) => {
          const resp = await route.fetch();
          const body = await resp.json();
          await route.fulfill({ status: 200, contentType: "application/json",
            body: JSON.stringify({ ...body, items: (body.items ?? []).map((e) => (e.id === openId ? { ...e, name: `${e.name} · 改` } : e)) }) });
        };
        await lpage.route(rx, renamed);
        await restore(lpage);
        const sent = await until(() => gets.n === 1);
        await drain(lpage);
        await lpage.unroute(rx, renamed);
        const filled = await detailFilled(6000);
        const v = await entView(lpage);
        const renamedOnScreen = await lpage.evaluate(() => [...document.querySelectorAll("#page-body tr.rowlink")].some((tr) => tr.textContent.includes(" · 改")));
        gets.off();
        dgets.off();
        check("恢复重验走后台：实体页——那一行的数据变了才重取详情（详情读恰多发一次）、展开行还在且里面不是转圈；落地重画带上了新的名字",
          ready === "ok" && !!openId && sent && dgets.n === 1 && filled && v.detail && !v.placeholder && !v.refetch && v.banner === "none" && renamedOnScreen,
          JSON.stringify({ ready, openId: !!openId, sent, dgets: dgets.n, filled, renamedOnScreen, ...v }));
      }
      {
        // 用户发起的重读在途（展开态还在——详情卡里加别名之后的重读：清单读扣着、展开行已重画成占位）时离开再回来：恢复重验起的
        // 那一次把在途的那次顶掉——客户端中止它的读（恰一次预期的 requestfailed），加别名流程自己的收尾随即把那一行收起（不留一个
        // 转不停的占位；修前那次重读跑完才收，期间靠恢复重验落地后的补取填占位）；数据没变时助手不重画，恢复落地后展开态已收起、不补取详情。
        // 加别名那一个写请求由路由替身应答（不动夹具）
        const ready = await openFirst();
        const rxAdd = /\/api\/entities\/[^/?]+\/aliases(\?|$)/;
        const stubAdd = (route) => (route.request().method() === "POST"
          ? route.fulfill({ status: 200, contentType: "application/json", body: "{}" })
          : route.continue());
        await lpage.route(rxAdd, stubAdd);
        const rx = /\/api\/entities(\?|$)/;
        const gets = countGets(lpage, rx);
        const dgets = countGets(lpage, /\/api\/entities\/[^/?]+(\?|$)/);
        const eFails = [];
        const onEFail = (r) => { if (rx.test(r.url())) eFails.push(r.failure()?.errorText ?? ""); };
        lpage.on("requestfailed", onEFail);
        const hold = await holdNext(lpage, rx);
        const sent = await lpage.evaluate(() => {
          const form = document.querySelector("#page-body tr[data-detail] form[data-add]");
          if (!form) return false;
          form.querySelector("input[name='alias']").value = "在途探针";
          form.requestSubmit();
          return true;
        });
        const held = await until(() => hold.gate.held);
        const during = await entView(lpage);
        allowAbort.add("/api/entities"); // 在途的那一条被恢复重验顶掉：客户端中止——预期
        await restore(lpage);
        const resent = await until(() => gets.n >= 2); // 在途的那一条 + 恢复重验的那一条
        await drain(lpage); // 恢复重验那一条落地（在途的那一条已被中止、划出在途账）
        const mid = await entView(lpage);
        hold.gate.release();
        await drain(lpage);
        allowAbort.delete("/api/entities");
        const v = await entView(lpage);
        await lpage.unroute(rxAdd, stubAdd);
        await hold.undo();
        gets.off();
        dgets.off();
        lpage.off("requestfailed", onEFail);
        check("恢复重验走后台：实体页——用户发起的重读在途时恢复，数据没变：在途的那一条被顶掉时客户端中止它（恰一次预期的 requestfailed），加别名流程自己的收尾把那一行收起（不留转不停的占位）；恢复落地后不补取详情；之后没有遮罩、转圈与横幅",
          ready === "ok" && sent && held && during.placeholder && resent && dgets.n === 0
            && eFails.length === 1 && eFails[0] === "net::ERR_ABORTED"
            && !mid.detail && !mid.placeholder && mid.spinmask === 0 && !mid.refetch && mid.banner === "none" && mid.listRows === during.listRows
            && v.spinmask === 0 && !v.refetch && v.banner === "none",
          JSON.stringify({ ready, sent, held, gets: gets.n, dgets: dgets.n, eFails, during, resent, mid, after: v }));
      }
      {
        // 上一条夹具的失败版：恢复那一次清单读答 500——屏上那一行还是占位，收尾把它收起（不留一个转不停的占位）。后台重验失败时
        // 只有屏上还是占位的才收起；展开着完整详情卡的留着卡片（上面两条）。在途的那一条扣着时不等请求归零（等不到）。放行之后
        // 加别名那一步的收尾（toggleDetail）会把已收起的那一行重新展开——这一条不量它
        const ready = await openFirst();
        const rxAdd = /\/api\/entities\/[^/?]+\/aliases(\?|$)/;
        const stubAdd = (route) => (route.request().method() === "POST"
          ? route.fulfill({ status: 200, contentType: "application/json", body: "{}" })
          : route.continue());
        await lpage.route(rxAdd, stubAdd);
        const rx = /\/api\/entities(\?|$)/;
        const hold = await holdNext(lpage, rx);
        const sent = await lpage.evaluate(() => {
          const form = document.querySelector("#page-body tr[data-detail] form[data-add]");
          if (!form) return false;
          form.querySelector("input[name='alias']").value = "在途探针";
          form.requestSubmit();
          return true;
        });
        const held = await until(() => hold.gate.held);
        const during = await entView(lpage);
        allow4xx.add("/api/entities");
        allowAbort.add("/api/entities"); // 在途的那一条被恢复重验顶掉：客户端中止——预期
        const undo = await failNext(lpage, rx, 500, "entity restore probe"); // 后登记的先应答：答给恢复那一次；在途的那一条已经扣着
        await restore(lpage);
        const seen = await waitBanner(lpage, "entity restore probe");
        const mid = await entView(lpage);
        hold.gate.release();
        await drain(lpage);
        allowAbort.delete("/api/entities");
        const v = await entView(lpage);
        await lpage.unroute(rxAdd, stubAdd);
        await hold.undo();
        await undo();
        allow4xx.delete("/api/entities");
        check("恢复重验走后台：实体页——用户发起的重读在途时恢复，恢复那一次失败：屏上的占位收起（不留一个转不停的占位）、旧行留着、原因在顶部横幅里；在途的那一条被顶掉之后放行没有遮罩与转圈",
          ready === "ok" && sent && held && during.placeholder && seen && !mid.detail && mid.spinmask === 0 && !mid.refetch
            && mid.listRows === during.listRows && mid.banner === "flex" && mid.bannerText === "HTTP 500 entity restore probe"
            && v.spinmask === 0 && !v.refetch && v.banner === "flex",
          JSON.stringify({ ready, sent, held, during, seen, mid, after: v }));
      }
    });

    // 整分支终审 I-1 的两条 + 用户发起的重读一条：审计页的展开态、统计页 runs 段的展开态与明细缓存都是模块级变量、不在 state 里。
    // 后台重验数据没变时助手不重画——屏上展开着的那一行要与变量一致（点同一行一次即收起）；数据变了才在落地之后收起。
    // 清单读由路由替身应答（审计页 / 统计页的 runs 段在套件里没有可展开的夹具）：两次应答逐字相同 = 数据没变，换了应答 = 数据变了
    await scene("audit-stats-restore", [], async () => {
      const rowView = (pg, rowSel) => pg.evaluate((sel) => {
        const body = document.querySelector("#page-body");
        const tr = document.querySelector("#page-body tr[data-detail]");
        return {
          rows: document.querySelectorAll(sel).length, detail: !!tr, spin: !!tr?.querySelector(".lt-spinmask"),
          refetch: body.classList.contains("lt-refetch"), inert: body.inert, busy: body.getAttribute("aria-busy"),
          banner: document.querySelector("#lt-alert")?.style.display ?? "",
        };
      }, rowSel);
      // 一个路径上的 GET 一律用给定的应答回（非 GET 原样放行）；换应答 = 改 s.body；读过几次 = s.reads
      const stubGets = async (pg, rx, body) => {
        const s = { body, reads: 0 };
        const handler = (route) => {
          if (route.request().method() !== "GET") return route.continue();
          s.reads += 1;
          return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify(s.body) });
        };
        await pg.route(rx, handler);
        return { s, undo: () => pg.unroute(rx, handler) };
      };
      const TOP = "#page-body > *";
      const clickRow = (pg, rowSel) => pg.click(rowSel, { timeout: 3000 }).then(() => true, () => false);
      {
        const apage = await newPage(browser, "restore-audit");
        await apage.goto(base + (await codeLoginUrl("root")));
        await apage.waitForSelector(".lt-sider nav");
        const ROW = "#page-body tr.rowlink", DET = "#page-body tr[data-detail]";
        const ev = (n) => ({ id: `01AU0AUDIT0000000000000${n}`, at: "2026-12-25T01:02:03Z", kind: "user.created", actor: "root", payload: { n } });
        const rxA = /\/api\/audit(\?|$)/;
        const list = (events) => ({ kinds: ["user.created"], total: events.length, events });
        const stub = await stubGets(apage, rxA, list([ev(1), ev(2), ev(3)]));
        const view = () => rowView(apage, ROW);
        const submitA = () => apage.evaluate(() => document.querySelector("#toolbar").requestSubmit());
        // 展开第一行：已经展开着就不再点（与前一条的尾态无关）
        const expand = async () => (await view()).detail
          || ((await clickRow(apage, ROW)) && (await apage.waitForSelector(DET, { timeout: 3000 }).then(() => true, () => false)));
        await apage.goto(base + "/app/audit");
        const ready = await lvLoaded(apage);
        await drain(apage);
        {
          const before = await view();
          const expandedOk = await expand();
          const markedBefore = await markEl(apage, TOP);
          const gets = countGets(apage, rxA);
          await restore(apage);
          const resent = await until(() => gets.n >= 1);
          await drain(apage);
          const same = await view();
          const stillMarked = await marked(apage, TOP);
          const clicked = await clickRow(apage, ROW);
          const after = await view();
          gets.off();
          check("恢复重验走后台：审计页——展开一行之后恢复，数据没变：页面主体没有重画、展开行还在；点同一行一次即收起",
            ready && before.rows === 3 && expandedOk && markedBefore && resent && gets.n === 1 && same.detail && !same.refetch && !same.inert
              && same.busy === null && same.banner === "none" && stillMarked && clicked && !after.detail && after.rows === 3 && !after.refetch,
            JSON.stringify({ ready, before, expandedOk, markedBefore, gets: gets.n, resent, same, stillMarked, clicked, after }));
        }
        {
          const expandedOk = await expand();
          const markedBefore = await markEl(apage, TOP);
          stub.s.body = list([ev(0), ev(1), ev(2), ev(3)]); // 服务端多了一条更新的
          const gets = countGets(apage, rxA);
          await restore(apage);
          const resent = await until(() => gets.n >= 1);
          await drain(apage);
          const v = await view();
          const stillMarked = await marked(apage, TOP);
          gets.off();
          check("恢复重验走后台：审计页——数据变了（清单里多了一条）：落地重画之后展开行收起、清单带上新的一条",
            ready && expandedOk && markedBefore && resent && gets.n === 1 && v.rows === 4 && !v.detail && !stillMarked
              && !v.refetch && !v.inert && v.busy === null && v.banner === "none",
            JSON.stringify({ ready, expandedOk, markedBefore, gets: gets.n, resent, stillMarked, ...v }));
        }
        {
          const rows0 = (await view()).rows;
          const expandedOk = await expand();
          const gets = countGets(apage, rxA);
          await submitA();
          const resent = await until(() => gets.n >= 1);
          await drain(apage);
          const after = await view();
          gets.off();
          check("审计页：展开一行之后提交筛选（用户发起的重读）——落地之后展开行收起",
            ready && expandedOk && resent && gets.n === 1 && after.detail === false && after.rows === rows0,
            JSON.stringify({ ready, rows0, expandedOk, gets: gets.n, resent, after }));
        }
        await stub.undo();
        await apage.context().close();
      }
      {
        const stpage = await newPage(browser, "restore-stats-runs");
        await stpage.goto(base + (await codeLoginUrl("root")));
        await stpage.waitForSelector(".lt-sider nav");
        const ROW = "#page-body tr[data-run]", DET = "#page-body tr[data-detail]";
        const run = (n, passCount) => ({
          run_id: `ui-run-${n}`, started_at: "2026-12-25T08:00:00Z", ended_at: "2026-12-25T08:00:03Z", pass_count: passCount,
          passes: Array.from({ length: passCount }, (_, i) => ({ kind: i % 2 ? "dream.entity" : "dream.encode", at: `2026-12-25T08:00:0${i}Z`, payload: {} })),
        });
        const rxs = /\/api\/stats(\?|$)/; // 统计页的主读与侧栏角标同路径：恢复时角标也读一次（排在页面主读之后）——下面数「主读一条 + 外壳一条」
        const list = await stubGets(stpage, /\/api\/dream\/runs(\?|$)/, [run("aaaa", 2)]);
        const detail = await stubGets(stpage, /\/api\/dream\/runs\/[^/?]+$/, run("aaaa", 2));
        const view = () => rowView(stpage, ROW);
        // 明细取回 = 展开行里有小表、没有转圈
        const filled = () => stpage.waitForFunction(() => {
          const tr = document.querySelector("#page-body tr[data-detail]");
          return !!tr && !tr.querySelector(".lt-spinmask") && !!tr.querySelector("table");
        }, null, { timeout: 6000 }).then(() => true, () => false);
        // 展开第一个 run：已经展开着（哪怕明细还在转）就只等明细取回，不再点（与前一条的尾态无关）
        const expand = async () => ((await view()).detail ? await filled() : ((await clickRow(stpage, ROW)) && (await filled())));
        await stpage.goto(base + "/app/stats");
        const ready = await lvLoaded(stpage);
        await drain(stpage);
        {
          const before = await view();
          const expandedOk = await expand();
          const markedBefore = await markEl(stpage, TOP);
          const d0 = detail.s.reads;
          const gets = countGets(stpage, rxs);
          await restore(stpage);
          const resent = await until(() => gets.n >= 1);
          await drain(stpage);
          const same = await view();
          const stillMarked = await marked(stpage, TOP);
          const clicked = await clickRow(stpage, ROW);
          const after = await view();
          gets.off();
          check("恢复重验走后台：统计页——展开一个 run 之后恢复，数据没变：页面主体没有重画、展开行还在且明细不重取；点同一行一次即收起",
            ready && before.rows === 1 && expandedOk && markedBefore && resent && gets.n === 2 && same.detail && !same.spin && !same.refetch
              && !same.inert && same.busy === null && same.banner === "none" && stillMarked && clicked && !after.detail
              && detail.s.reads === d0 && !after.refetch,
            JSON.stringify({ ready, before, expandedOk, markedBefore, gets: gets.n, resent, same, stillMarked, clicked, after, detailReads: detail.s.reads - d0 }));
        }
        {
          const expandedOk = await expand();
          const markedBefore = await markEl(stpage, TOP);
          list.s.body = [run("bbbb", 3), run("aaaa", 2)]; // 服务端多了一个更新的 run
          const gets = countGets(stpage, rxs);
          await restore(stpage);
          const resent = await until(() => gets.n >= 1);
          await drain(stpage);
          const v = await view();
          const stillMarked = await marked(stpage, TOP);
          gets.off();
          check("恢复重验走后台：统计页——run 列表变了（多了一个 run）：落地重画之后展开行收起、runs 段带上新的行",
            ready && expandedOk && markedBefore && resent && gets.n === 2 && v.rows === 2 && !v.detail && !stillMarked
              && !v.refetch && !v.inert && v.busy === null && v.banner === "none",
            JSON.stringify({ ready, expandedOk, markedBefore, gets: gets.n, resent, stillMarked, ...v }));
        }
        await list.undo();
        await detail.undo();
        await stpage.context().close();
      }
    });

    // 审计位按值筛选：工具栏两个下拉（目标置顶位 / 知情确认）→ 提交后清单读带对应的 payload=<key>=<value>（可重复，`!` 编成 %21）、
    // 选中态随重画留着；翻页不丢筛选；筛选一动偏移归零；重置 → 两个下拉回「全部」、请求不带 payload。
    // 清单读由路由替身应答（一行 user.created 夹具 × 一页，让「下一页」可点）并记下每次请求的 URL
    await scene("audit-payload-filter", [], async () => {
      const page = await newPage(browser, "audit-payload-filter");
      await page.goto(base + (await codeLoginUrl("root")));
      await page.waitForSelector(".lt-sider nav");
      const urls = [];
      const ev = (n) => ({ id: `01AU0PAYLOAD000000000000${String(n).padStart(2, "0")}`, at: "2026-12-25T01:02:03Z", kind: "user.created", actor: "root", payload: { n } });
      const s = { body: { kinds: ["memory.edit_applied", "user.created"], total: 200, events: Array.from({ length: 50 }, (_, i) => ev(i)) } };
      const handler = (route) => {
        if (route.request().method() !== "GET") return route.continue();
        urls.push(new URL(route.request().url()));
        return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify(s.body) });
      };
      await page.route(/\/api\/audit(\?|$)/, handler);
      await page.goto(base + "/app/audit");
      const ready = await page.waitForSelector("#toolbar", { timeout: 8000 }).then(() => true, () => false);
      await drain(page);
      const sel = (id, v) => page.selectOption(`#${id}`, v, { timeout: 3000 }).then(() => true, () => false);
      const submit = () => page.evaluate(() => document.querySelector("#toolbar").requestSubmit()).then(() => true, () => false);
      const clickNext = () => page.click('[data-pg="next"]', { timeout: 3000 }).then(() => true, () => false);
      const clickReset = () => page.click("#btn-reset", { timeout: 3000 }).then(() => true, () => false);
      const values = () => page.evaluate(() => ({ pinned: document.querySelector("#audit-pinned")?.value ?? null, informed: document.querySelector("#audit-informed")?.value ?? null }));
      // 提交并等那一次清单读落地；返回它的查询串读数（payload 参数全列、offset）
      const readAfter = async (act) => {
        const n = urls.length;
        const ok = await act();
        const sent = await until(() => urls.length > n);
        await drain(page);
        const u = urls.at(-1);
        return { ok, sent, path: u?.pathname ?? null, payloads: u?.searchParams.getAll("payload") ?? null, offset: u?.searchParams.get("offset") ?? null, values: await values() };
      };
      const has = await page.evaluate(() => !!document.querySelector("#audit-pinned") && !!document.querySelector("#audit-informed"));
      check("审计页工具栏：「目标置顶位」「知情确认」两个下拉在场、缺省都是「全部」；清单读不带 payload",
        ready && has && urls.length === 1 && JSON.stringify(await values()) === JSON.stringify({ pinned: "", informed: "" }) && (urls.at(-1)?.searchParams.has("payload") ?? true) === false,
        JSON.stringify({ ready, has, reads: urls.length, ...(await values()), payloads: urls.at(-1)?.searchParams.getAll("payload") ?? null }));
      {
        const picked = await sel("audit-pinned", "true");
        const r = await readAfter(submit);
        check("审计页：选「已置顶」提交 → 清单读带 payload=target_pinned=true（只这一个）、选中态留在下拉上",
          ready && picked && r.ok && r.sent && r.path === "/api/audit" && JSON.stringify(r.payloads) === JSON.stringify(["target_pinned=true"]) && r.values.pinned === "true" && r.values.informed === "",
          JSON.stringify({ ready, picked, ...r }));
      }
      {
        const picked = await sel("audit-informed", "!null");
        const r = await readAfter(submit);
        check("审计页：再选「知情」提交 → 两个 payload 参数都在（知情位的 ! 编成 %21）",
          ready && picked && r.ok && r.sent && JSON.stringify(r.payloads) === JSON.stringify(["target_pinned=true", "expected_target_pinned=!null"])
            // 线上的形态：URLSearchParams 把 `=` 与 `!` 都编成 %3D / %21（浏览器记下的资源 URL 原样可查）
            && (await page.evaluate(() => [...performance.getEntriesByType("resource")].some((e) => e.name.includes("/api/audit?") && e.name.includes("payload=expected_target_pinned%3D%21null")))),
          JSON.stringify({ ready, picked, ...r }));
      }
      {
        const r = await readAfter(clickNext);
        const clicked = r.ok;
        check("审计页：带筛选翻到下一页 → 请求带 offset=50、两个 payload 照带",
          ready && clicked && r.sent && r.offset === "50" && JSON.stringify(r.payloads) === JSON.stringify(["target_pinned=true", "expected_target_pinned=!null"]),
          JSON.stringify({ ready, clicked, ...r }));
      }
      {
        const picked = await sel("audit-pinned", "false");
        const r = await readAfter(submit);
        check("审计页：翻页之后改筛选提交 → 偏移归零、请求按新的筛选带 payload=target_pinned=false",
          ready && picked && r.ok && r.sent && r.offset === "0" && JSON.stringify(r.payloads) === JSON.stringify(["target_pinned=false", "expected_target_pinned=!null"]) && r.values.pinned === "false",
          JSON.stringify({ ready, picked, ...r }));
      }
      {
        const r = await readAfter(clickReset);
        const clicked = r.ok;
        check("审计页：重置 → 两个下拉回「全部」、清单读不带 payload、偏移归零",
          ready && clicked && r.sent && (r.payloads ?? []).length === 0 && r.offset === "0" && JSON.stringify(r.values) === JSON.stringify({ pinned: "", informed: "" }),
          JSON.stringify({ ready, clicked, ...r }));
      }
      await page.unroute(/\/api\/audit(\?|$)/, handler);
      await page.context().close();
    });

    // I2′ 会话详情页一条 + J7：提炼产出卡是在主卡之后另取的。恢复之后主读重发一次、走后台；数据没变时主卡不重画（打过的标记还在）、
    // 提炼产出不重取（那条读恰 0 次新增）、没有横幅；主读的数据变了才跟着多取一次
    await scene("detail-restore", [], async () => {
      const tpage = await newPage(browser, "detail-restore");
      await tpage.goto(base + (await codeLoginUrl("root")));
      await tpage.waitForSelector(".lt-sider nav");
      const trList = await api("/api/transcripts?limit=5&offset=0");
      const trId = Array.isArray(trList.json) ? trList.json[0]?.id ?? null : null;
      await tpage.goto(base + `/app/transcripts/detail?id=${encodeURIComponent(trId ?? "")}`);
      const ready = await lvLoaded(tpage);
      await drain(tpage);
      const mainCard = () => tpage.evaluate(() => !!document.querySelector("#page-body .mem-detail"));
      const mainBefore = await mainCard();
      const CARD = "#page-body .mem-detail";
      const markedBefore = await markEl(tpage, CARD);
      const REL = /\/api\/memories\?source=/;
      const MAIN = /\/api\/transcripts\/[^/?]+(\?|$)/;
      const gets = countGets(tpage, REL);
      const mgets = countGets(tpage, MAIN);
      await restore(tpage, false);
      const quiet = await until(() => gets.n > 0 || mgets.n > 0, 600);
      await restore(tpage);
      const relanded = await until(() => mgets.n >= 1);
      await drain(tpage);
      const after = await lv(tpage);
      const mainAfter = await mainCard();
      const stillMarked = await marked(tpage, CARD);
      check("恢复后重验走后台：会话详情页——persisted: false 不起重读；persisted: true 之后主读恰重发一次、数据没变：主卡没有重画（打过的标记还在）、提炼产出卡不重取（那条读恰 0 次新增），没有遮罩、没有横幅",
        !!trId && ready && mainBefore && markedBefore && !quiet && relanded && mgets.n === 1 && gets.n === 0
          && stillMarked && mainAfter && after.skeleton === 0 && !after.refetch && !after.inert && after.banner === "none",
        JSON.stringify({ hasId: !!trId, ready, mainBefore, quiet, relanded, mgets: mgets.n, gets: gets.n, stillMarked, mainAfter, after }));

      // J7 主读的数据变了才重取提炼产出：重读的应答里加一个字段（取真实应答来改）
      const changed = async (route) => {
        const resp = await route.fetch();
        const body = await resp.json();
        await route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ ...body, probe: "changed" }) });
      };
      await tpage.route(MAIN, changed);
      const added = gets.n; // 这一条只数「数据变了之后多出来的」那几次——前一段没变时发过的几次不计
      await restore(tpage);
      const refetched = await until(() => gets.n >= added + 1);
      await drain(tpage);
      await tpage.unroute(MAIN, changed);
      const v = await lv(tpage);
      const mainAfter2 = await mainCard();
      gets.off();
      mgets.off();
      check("恢复重验走后台：会话详情页——主读的数据变了才重取提炼产出（那条读恰多发一次），主卡还在、没有遮罩、没有横幅",
        !!trId && refetched && gets.n - added === 1 && mainAfter2 && v.skeleton === 0 && !v.refetch && !v.inert && v.banner === "none",
        JSON.stringify({ hasId: !!trId, refetched, added: gets.n - added, mainAfter2, ...v }));
      await tpage.context().close();
    });

    // J3 memories 一条：后台重验失败不动画面——主读答 500：旧行留着（打过的标记还在、页面主体没有重画）、没有骨架与空态，原因在顶部横幅里
    await scene("list-revalidate-fail", [], async () => {
      await lpage.goto(base + "/app/memories");
      const ready = await lvLoaded(lpage);
      await drain(lpage);
      const ROW = "#page-body table tbody tr";
      const markedBefore = await markEl(lpage, ROW);
      allow4xx.add("/api/memories");
      const undo = await failNext(lpage, /\/api\/memories\?/, 500, "list restore probe");
      await restore(lpage);
      const seen = await waitBanner(lpage, "list restore probe");
      await drain(lpage);
      const v = await lv(lpage);
      const stillMarked = await marked(lpage, ROW);
      await undo();
      allow4xx.delete("/api/memories");
      check("后台重验失败不动画面：memories——主读答 500：旧行留着、页面主体没有重画、没有骨架与空态，原因在顶部横幅里",
        ready && markedBefore && seen && stillMarked && v.rows > 0 && v.skeleton === 0 && v.empty === null && !v.refetch && !v.inert
          && v.banner === "flex" && v.bannerText === "HTTP 500 list restore probe",
        JSON.stringify({ ready, markedBefore, seen, stillMarked, ...v }));
    });

    // J4 后台重验答 401：跳转之前的那一帧——旧行在、没有遮罩、没有横幅（卸载前的快照读出来）；随后落到登录页
    await scene("restore-401", [], async () => {
      const upage = await newPage(browser, "restore-401");
      await upage.addInitScript(snapScript());
      await upage.goto(base + (await codeLoginUrl("root")));
      await upage.waitForSelector(".lt-sider nav");
      await upage.goto(base + "/app/memories");
      const ready = await lvLoaded(upage);
      await drain(upage);
      allow4xx.add("/api/memories");
      allow4xx.add("/api/stats");
      const run = await through401(upage, /\/api\/memories\?/, () => restore(upage));
      allow4xx.delete("/api/memories");
      allow4xx.delete("/api/stats");
      const snap = run.snap ?? {};
      check("后台重验答 401：memories——跳转之前旧行在、没有遮罩、没有横幅；随后落到登录页",
        ready && run.landed && snap.path === "/app/memories" && snap.rows > 0 && snap.skeleton === 0 && snap.empty === null
          && !snap.refetch && snap.banner === "none",
        JSON.stringify({ ready, landed: run.landed, snap }));
      await upage.context().close();
    });

    // I3 401 早退的那一帧在恢复时补跑（合成恢复；真实的往返在下面另一个浏览器上）。跳转被用户中止 = 卸载前对话框弹出即取消，
    // 文档留着。两种帧——首次加载答 401 停在骨架上；重取答 401 停在「旧行加遮罩」上（带 inert）
    await scene("unload-401-frames", [], async () => {
      await lpage.goto(base + (await codeLoginUrl("root")));
      await lpage.waitForSelector(".lt-sider nav");
      allow4xx.add("/api/users");
      // 主读先扣着：等页面把卸载前对话框备好，再放行答 401
      const hold = await holdNext(lpage, "/api/users", 401);
      lpage.goto(base + "/app/users", { waitUntil: "commit" }).catch(() => {});
      const held = await until(() => hold.gate.held);
      const skeleton = await lv(lpage);
      const arm = await armUnload(lpage);
      hold.gate.release();
      const dialog = await until(() => arm.came() > 0);
      const frame = await lv(lpage);
      await hold.undo();
      const gets = countGets(lpage, /\/api\/users(\?|$)/);
      // 恢复起的新加载会中止上一帧那条读（它答 401 后没读响应体、还没收到结束事件）——预期
      allowAbort.add("/api/users");
      await restore(lpage);
      const landed = await lvLoaded(lpage);
      await drain(lpage);
      allowAbort.delete("/api/users");
      const after = await lv(lpage);
      gets.off();
      await arm.undo();
      allow4xx.delete("/api/users");
      check("401 早退的那一帧在恢复时补跑：首次加载（users）——跳转被卸载前对话框拦下时停在骨架上（没有空态、没有横幅）；带 persisted 的 pageshow 之后骨架换成内容",
        held && dialog && skeleton.skeleton > 0 && frame.skeleton > 0 && frame.rows === 0 && frame.empty === null && frame.banner === "none"
          && landed && gets.n === 1 && after.skeleton === 0 && after.rows > 0 && after.banner === "none",
        JSON.stringify({ held, dialog, skeleton, frame, landed, gets: gets.n, after }));
    });
    await scene("revalidate-401-frames", [], async () => {
      await lpage.goto(base + "/app/memories");
      const ready = await lvLoaded(lpage);
      await drain(lpage);
      const before = await lv(lpage);
      allow4xx.add("/api/memories");
      const undo = await unauthGets(lpage, /\/api\/memories\?/);
      const arm = await armUnload(lpage);
      await submit("#filter-form");
      const dialog = await until(() => arm.came() > 0);
      const frame = await lv(lpage);
      await undo();
      const gets = countGets(lpage, /\/api\/memories\?/);
      // 恢复起的那一次重读是后台重验：读还没落地，遮罩与 inert 就在入口撤了；数据没变，落地之后旧行照旧、不重画
      const ROW = "#page-body table tbody tr";
      const markedBefore = await markEl(lpage, ROW);
      const hold = await holdNext(lpage, /\/api\/memories\?/);
      allowAbort.add("/api/memories"); // 恢复起的新加载会中止 401 早退那一帧的读（没读响应体、还没结束）——预期
      await restore(lpage);
      allowAbort.delete("/api/memories");
      const held = await until(() => hold.gate.held);
      const during = await lv(lpage);
      hold.gate.release();
      await drain(lpage);
      const after = await lv(lpage);
      const stillMarked = await marked(lpage, ROW);
      await hold.undo();
      gets.off();
      await arm.undo();
      allow4xx.delete("/api/memories");
      check("401 早退的那一帧在恢复时补跑：重取（memories）——跳转被卸载前对话框拦下时旧行加遮罩留在屏上（带 inert、没有空态、没有横幅）；带 persisted 的 pageshow 之后重读还没落地遮罩与 inert 就撤了（后台重验的入口），落地之后旧行照旧、不重画",
        ready && before.rows > 0 && dialog && frame.rows === before.rows && frame.refetch && frame.inert && frame.skeleton === 0
          && frame.empty === null && frame.banner === "none" && markedBefore && held
          && during.rows === before.rows && !during.refetch && !during.inert && during.busy === null && during.skeleton === 0
          && gets.n === 1 && stillMarked && after.rows === before.rows && !after.refetch && !after.inert && after.banner === "none",
        JSON.stringify({ ready, dialog, before, frame, markedBefore, held, during, gets: gets.n, stillMarked, after }));
    });

    // I4 转圈与光标：矮视口（高 160）下的长页面，重读被扣住、滚到页尾——转圈钉在视口中线（改后是内容区里的 sticky 真元素，长页面滚过
    // 仍钉得住），盒的中心落在视口里；指针落点（页面主体置 inert 之后命中穿到内容区）上的光标是 progress。夹具前提一并断言：转圈若
    // 按页面主体的盒子居中，滚到页尾之后它的中心在视口之外——页面不够长的话两种定位都落在视口里，这条断言分不出来
    await scene("list-refetch-view", ["detail-inert"], async () => {
      const spage = await newPage(browser, "list-refetch-view", { viewport: { width: 1280, height: 160 } });
      await spage.goto(base + (await codeLoginUrl("root")));
      await spage.waitForSelector(".lt-sider nav");
      await spage.goto(base + "/app/memories");
      const ready = await lvLoaded(spage);
      await drain(spage);
      const hold = await holdNext(spage, /\/api\/memories\?/);
      await spage.evaluate(() => {
        document.querySelector("#filter-form").requestSubmit();
        scrollTo(0, document.documentElement.scrollHeight);
      });
      const held = await until(() => hold.gate.held);
      const spin = await spinBox(spage); // 伪元素的盒只能经 CDP 取（改前的结构）；真元素直接量
      const view = await spage.evaluate(() => {
        const body = document.querySelector("#page-body");
        const r = body.getBoundingClientRect();
        // 探针点取主体四分之一处、视口中线上：转圈钉在内容区中线的视口中点上，取正中会落在转圈自己身上
        const el = document.elementFromPoint(r.x + r.width / 4, innerHeight / 2);
        return {
          scrollY, height: document.documentElement.scrollHeight, bodyH: r.height, refetch: body.classList.contains("lt-refetch"),
          hit: el ? { el: el.id || el.className.split(" ")[0] || el.tagName, cursor: getComputedStyle(el).cursor } : null,
        };
      });
      hold.gate.release();
      await lvQuiet(spage);
      await drain(spage);
      await hold.undo();
      await spage.context().close();
      const { cx, cy } = boxCenter(spin);
      // 滚到页尾时页面主体的下沿在视口底上方 24 像素（内容区的内边距）：按它的盒子居中的话，转圈中心的纵坐标是 (160 − 24) − 高度的一半
      const centeredInBody = 160 - 24 - view.bodyH / 2;
      check("转圈与光标：矮视口（高 160）下的长页面滚到页尾、重读被扣住——转圈（内容区里 sticky 的真元素）的中心落在视口里（按页面主体盒子居中的话在视口之外）；指针落点上的光标是 progress",
        ready && held && view.height > 600 && view.scrollY > 0 && view.refetch && !!spin && spin.src === "element" && centeredInBody < 0
          && cx > 0 && cx < 1280 && cy > 0 && cy < 160 && view.hit?.el === "lt-content" && view.hit?.cursor === "progress",
        JSON.stringify({ ready, held, ...view, 按盒子居中的纵坐标: centeredInBody, spin }));
    });

    // 重取转圈落在内容区：短页面（筛选结果为空的记忆列表，视口高 1200）重取被扣住——转圈整个落在 #page-body 矩形 ∩ 视口内（修前以视口
    // 居中：主体不到一屏时转圈落在页面主体之外）；窄视口宽 800（侧栏在左、内容区窄）——转圈落在内容区的内盒里、中心与内盒中心对齐、
    // 不压侧栏（修前按视口居中，偏向侧栏一侧）；宽 400（侧栏折成顶栏）同样落在内容区里、不压侧栏
    await scene("refetch-spin-place", [], async () => {
      // 短页面 = 主体的下沿在视口中线之上。空筛选的记忆列表主体下沿约 540：视口高 1200 时中线 600 在它之下才算短；缺省的 900 高
      // 视口里它不短（中线 450 在主体里），两种定位都落在主体里，这条断言分不出来。筛选组合「feedback × 已归档 × 置顶」在本套件的
      // 数据里必然为空
      const spage = await newPage(browser, "refetch-spin-short", { viewport: { width: 1280, height: 1200 } });
      await spage.goto(base + (await codeLoginUrl("root")));
      await spage.waitForSelector(".lt-sider nav");
      await spage.goto(base + "/app/memories");
      const ready = await lvLoaded(spage);
      await drain(spage);
      for (const [name, value] of Object.entries({ type: "feedback", status: "archived", pinned: "1" })) {
        await spage.selectOption(`#filter-form select[name="${name}"]`, value);
      }
      await spage.evaluate(() => { document.querySelector("#filter-form").requestSubmit(); });
      const landed = await lvQuiet(spage);
      await drain(spage);
      const empty = await spage.evaluate(() => ({
        rows: document.querySelectorAll("#page-body table tbody tr").length,
        emptyShown: !!document.querySelector("#page-body .lt-empty"),
        skeleton: document.querySelectorAll("#page-body .skeleton").length,
      }));
      const hold = await holdNext(spage, /\/api\/memories\?/);
      await spage.evaluate(() => { document.querySelector("#filter-form").requestSubmit(); });
      const held = await until(() => hold.gate.held);
      const during = await lv(spage);
      const spin = await spinBox(spage);
      const body = await spage.evaluate(() => {
        const r = document.querySelector("#page-body").getBoundingClientRect();
        return { x: r.x, y: r.y, right: r.right, bottom: r.bottom, vh: innerHeight };
      });
      hold.gate.release();
      await lvQuiet(spage);
      await drain(spage);
      await hold.undo();
      await spage.context().close();
      // 页面主体 ∩ 视口：主体整个在视口内时就是它自己的矩形
      const short = body.bottom < body.vh / 2;
      check("重取转圈落在内容区：短页面（筛选结果为空的记忆列表，视口高 1200）重取被扣住——转圈整个落在 #page-body 矩形 ∩ 视口内（主体不到一屏；修前以视口居中、落在主体之外）",
        ready && landed && empty.rows === 0 && empty.emptyShown && empty.skeleton === 0 && held && during.refetch && short && boxInside(spin, body),
        JSON.stringify({ ready, landed, ...empty, held, refetch: during.refetch, body, short, spin }));
      // 窄视口：量转圈、内容区的内盒（.lt-content 去掉内边距）与侧栏
      const narrow = async (width, key) => {
        const npage = await newPage(browser, key, { viewport: { width, height: 900 } });
        await npage.goto(base + (await codeLoginUrl("root")));
        await npage.waitForSelector(".lt-sider nav");
        await npage.goto(base + "/app/memories");
        const ok = await lvLoaded(npage);
        await drain(npage);
        const h = await holdNext(npage, /\/api\/memories\?/);
        await npage.evaluate(() => { document.querySelector("#filter-form").requestSubmit(); });
        const got = await until(() => h.gate.held);
        const sp = await spinBox(npage);
        const geo = await npage.evaluate(() => {
          const content = document.querySelector(".lt-content");
          const r = content.getBoundingClientRect();
          const cs = getComputedStyle(content);
          const box = (el) => { const q = el.getBoundingClientRect(); return { x: q.x, y: q.y, right: q.right, bottom: q.bottom, w: q.width, h: q.height }; };
          return {
            content: { x: r.x + parseFloat(cs.paddingLeft), y: r.y + parseFloat(cs.paddingTop), right: r.right - parseFloat(cs.paddingRight), bottom: r.bottom - parseFloat(cs.paddingBottom) },
            sider: box(document.querySelector(".lt-sider")), siderPos: getComputedStyle(document.querySelector(".lt-sider")).position,
            vw: innerWidth,
          };
        });
        h.gate.release();
        await lvQuiet(npage);
        await drain(npage);
        await h.undo();
        await npage.context().close();
        return { ok, got, sp, ...geo };
      };
      const w800 = await narrow(800, "refetch-spin-800");
      const c800 = boxCenter(w800.sp);
      const contentCx = (w800.content?.x + w800.content?.right) / 2;
      check("重取转圈落在内容区：视口宽 800（侧栏在左、内容区窄）重取被扣住——转圈落在内容区的内盒里、中心与内盒中心对齐（≤ 1 像素）、不压侧栏（修前按视口居中，偏离内盒中心）",
        w800.ok && w800.got && w800.siderPos === "sticky" && !!w800.sp
          && boxInside(w800.sp, w800.content) && Math.abs(c800.cx - contentCx) <= 1 && !boxIntersects(w800.sp, w800.sider),
        JSON.stringify({ ...w800, 转圈中心: c800.cx, 内盒中心: contentCx }));
      const w400 = await narrow(400, "refetch-spin-400");
      const c400 = boxCenter(w400.sp);
      const contentCx400 = (w400.content?.x + w400.content?.right) / 2;
      check("重取转圈落在内容区：视口宽 400（侧栏折成顶栏）重取被扣住——转圈落在内容区的内盒里、中心与内盒中心对齐（≤ 1 像素）、不压侧栏",
        w400.ok && w400.got && !!w400.sp
          && boxInside(w400.sp, w400.content) && Math.abs(c400.cx - contentCx400) <= 1 && !boxIntersects(w400.sp, w400.sider),
        JSON.stringify({ ...w400, 转圈中心: c400.cx, 内盒中心: contentCx400 }));
    });

    // 两个浏览器都不经代理（run.cjs 的 NO_PROXY）：系统配了 PAC 而取不到时，完整 Chromium 的首次导航卡在代理解析上。PAC 取得到的
    // 机器上带不带开关导航都通——流程红绿分不出开关在不在，这里读浏览器进程自己的启动参数（Windows 上没有 ps，不出这两条）
    if (process.platform !== "win32") {
      const mainArgs = await launchArgsOf(browser);
      check("浏览器不经代理：缺省的浏览器带 --no-proxy-server 起来（读浏览器进程的启动参数）",
        Array.isArray(mainArgs) && mainArgs.includes("--no-proxy-server"),
        JSON.stringify({ proxy: Array.isArray(mainArgs) ? mainArgs.filter((a) => /proxy/i.test(a)) : null, read: Array.isArray(mainArgs) }));
    }

    // 真实的 bfcache 往返（另一个浏览器，见 harness 的 bfcacheBrowser）：列表页 → 离开（整页导航）→ 后退。恢复出来的是离开前的
    // 那份文档（标记变量还在、pageshow.persisted = true），页面自己重验——主读恰重发一次、重验走后台（没有遮罩、不置 inert）、数据没变不重画
    await scene("list-bfcache", [], async () => {
      const bfc = await bfcacheBrowser("list-bfcache");
      if (bfc) {
        if (process.platform !== "win32") {
          const bfcArgs = await launchArgsOf(bfc);
          check("浏览器不经代理：bfcache 开着的那个浏览器带 --no-proxy-server 起来（读浏览器进程的启动参数）",
            Array.isArray(bfcArgs) && bfcArgs.includes("--no-proxy-server"),
            JSON.stringify({ proxy: Array.isArray(bfcArgs) ? bfcArgs.filter((a) => /proxy/i.test(a)) : null, read: Array.isArray(bfcArgs) }));
        }
        const SETUP_FAILED = Symbol("另一个浏览器的导航没有完成");
        const net = { live: new Set(), log: [], at: "登录导航", stuck: "" };
        const N1 = "bfcache 真实往返：列表页 → 离开 → 后退——恢复的是离开前的那份文档（pageshow.persisted = true），页面自己重验：主读恰重发一次、重验在后台（没有遮罩、不置 inert）、数据没变画面不动";
        const N2 = "bfcache 真实往返·401 帧：清 cookie → 重读答 401 → 登录页 → 后退——恢复出那一帧之后页面自己重验，再答 401、再去登录页（不停在带遮罩的旧行帧上）";
        try {
          const bpage = await newPage(bfc, "list-bfcache");
          // 恢复标记写进 sessionStorage：401 帧恢复之后页面随即重验、再去登录页，window 上的变量活不过那一次导航
          await bpage.addInitScript(() => {
            window.__ps = [];
            addEventListener("pageshow", (e) => {
              window.__ps.push(!!e.persisted);
              if (e.persisted) sessionStorage.setItem("__ltUiVerifyRestored", "1");
            });
          });
          // 夹具的导航软等：另一个浏览器的导航等不到 load 时（见过的一次：系统配了 PAC 而取不到，完整 Chromium 的首次导航卡在
          // 代理解析上——两个浏览器起时都已带 --no-proxy-server，见 run.cjs）不让后面的流程跟着中止。这一段的三次硬导航都走
          // 同一条软路：失败时记下是哪一次、导航记录与在途请求——两条断言落红、不抛
          bpage.on("request", (r) => { net.live.add(r); if (r.isNavigationRequest()) net.log.push("请求 " + new URL(r.url()).pathname); });
          bpage.on("requestfinished", (r) => net.live.delete(r));
          bpage.on("requestfailed", (r) => net.live.delete(r));
          bpage.on("response", (r) => { if (r.request().isNavigationRequest()) net.log.push("应答 " + r.status() + " " + new URL(r.url()).pathname); });
          const nav = (path, what) => {
            net.at = what;
            return bpage.goto(base + path, { timeout: 20000 }).then(() => true, (e) => {
              net.log.push("导航失败：" + String((e && e.message) || e).split("\n")[0].slice(0, 200).replace(/token=[\w-]+/g, "token=***"));
              return false;
            });
          };
          const sider = await nav((await codeLoginUrl("root")), "登录导航")
            && await bpage.waitForSelector(".lt-sider nav", { timeout: 8000 }).then(() => true, () => false);
          if (!sider || !(await nav("/app/memories", "去列表页"))) {
            net.stuck = "另一个浏览器的导航没有完成（" + net.at + "）：" + net.log.join(" → ") + "；在途 " + net.live.size + "：" +
              [...net.live].map((r) => new URL(r.url()).pathname + "(" + r.resourceType() + ")").slice(0, 12).join(", ");
            throw SETUP_FAILED;
          }
          const ready = await lvLoaded(bpage);
          await drain(bpage);
          await bpage.evaluate(() => { window.__mark = 1; });
          const before = await lv(bpage);

          // 离开之前给第一行打个标记：回来之后还在 = 恢复出来的那一帧原样留着
          const ROWM = "#page-body table tbody tr";
          const markedBefore = await markEl(bpage, ROWM);
          const gets = countGets(bpage, /\/api\/memories\?/);
          if (!(await nav("/app/profile", "离开（个人设置页）"))) throw SETUP_FAILED;
          const left = await bpage.waitForFunction(() => location.pathname === "/app/profile" && !!document.querySelector("#page-body")?.children.length, null, { timeout: 8000 }).then(() => true, () => false);
          await drain(bpage);
          // bfcache 恢复出来的那一帧不触发 load——只等到 commit
          await bpage.goBack({ waitUntil: "commit", timeout: 8000 }).catch(() => {});
          const shown = await bpage.waitForFunction(() => window.__ps?.at(-1) === true, null, { timeout: 8000 }).then(() => true, () => false);
          const settled = shown ? await until(() => gets.n >= 1) : false; // 先等那一条主读发出（后台重验不加 lt-refetch，lvQuiet 恒立即回真）；落地靠 drain
          await drain(bpage);
          const st = await bpage.evaluate(() => ({ path: location.pathname, mark: window.__mark ?? null })).catch(() => null);
          const after = await lv(bpage);
          gets.off();
          const stillMarked = await marked(bpage, ROWM);
          check(N1,
            ready && left && shown && settled && st?.path === "/app/memories" && st?.mark === 1 && gets.n === 1
              && after.rows === before.rows && !after.refetch && !after.inert && after.busy === null && after.skeleton === 0 && after.banner === "none"
              && markedBefore && stillMarked,
            JSON.stringify({ ready, left, shown, settled, ...st, gets: gets.n, markedBefore, stillMarked, before, after }));

          // 数据已旧的真实恢复：恢复之前把页面的时钟拨旧——真实恢复先发 visibilitychange（回到可见）、同一毫秒再发 pageshow
          // （persisted），两个触发面接连到、算同一次：主读仍恰重发一次、后台、画面不动。__ps 是每次 pageshow 的 persisted：
          // 这一份文档第 2 次恢复出来的
          const N1C = "bfcache 真实往返·数据已旧：恢复之前把页面的时钟拨旧——真实恢复先发 visibilitychange 再发 pageshow（persisted = true），两个触发算同一次：主读恰重发一次、没有遮罩、不置 inert、画面不动";
          await age(bpage, 60000);
          const gets3 = countGets(bpage, /\/api\/memories\?/);
          const left3 = await nav("/app/profile", "离开（个人设置页·数据已旧）")
            && await bpage.waitForFunction(() => location.pathname === "/app/profile" && !!document.querySelector("#page-body")?.children.length, null, { timeout: 8000 }).then(() => true, () => false);
          await drain(bpage);
          await bpage.goBack({ waitUntil: "commit", timeout: 8000 }).catch(() => {});
          const settled3 = await until(() => gets3.n >= 1); // 先等那一条主读发出，落地靠 drain
          await drain(bpage);
          const shown3 = await bpage.evaluate(() => (window.__ps ?? []).filter(Boolean).length).catch(() => -1) === 2;
          const after3 = await lv(bpage);
          gets3.off();
          const stillMarked3 = await marked(bpage, ROWM);
          check(N1C,
            left3 && shown3 && settled3 && gets3.n === 1 && after3.rows === before.rows && stillMarked3
              && !after3.refetch && !after3.inert && after3.busy === null && after3.skeleton === 0 && after3.banner === "none",
            JSON.stringify({ left3, shown3, settled3, gets: gets3.n, stillMarked3, after: after3 }));

          // N1′ 的草稿那一半在个人设置页上量（列表页的筛选栏没有文本输入框）：前进回到刚才离开的那一页（恢复的是同一份文档）→
          // 在显示名里打字 → 后退 → 再前进——草稿还在，主读恰重发一次、没有遮罩。每一步限时、失败落红不抛。焦点回不回得来
          // 由浏览器的 bfcache 决定、不是这一批的改动面：只记进读数，不当断言
          const N1B = "bfcache 真实往返·草稿：个人设置页 → 打字 → 后退 → 前进——恢复的是同一份文档（pageshow.persisted = true），页面自己重验：主读恰重发一次、没有遮罩、不置 inert；离开前打进去的草稿还在";
          const INPUT = "#page-body #profile-form input[name='display_name']";
          const DRAFT = "回来还在的草稿";
          const shownAgain = () => bpage.waitForFunction(() => window.__ps?.at(-1) === true, null, { timeout: 8000 }).then(() => true, () => false);
          const atPath = (p) => bpage.waitForFunction((x) => location.pathname === x, p, { timeout: 8000 }).then(() => true, () => false);
          await bpage.goForward({ waitUntil: "commit", timeout: 8000 }).catch(() => {});
          const fwd1 = (await shownAgain()) && (await bpage.waitForSelector(INPUT, { timeout: 8000 }).then(() => true, () => false));
          let back1 = false, fwd2 = false, pgets = { n: -1, off: () => {} }, draftAfter = null, focusAfter = null, pv = {};
          if (fwd1) {
            await drain(bpage);
            await bpage.fill(INPUT, DRAFT);
            await bpage.goBack({ waitUntil: "commit", timeout: 8000 }).catch(() => {});
            back1 = await atPath("/app/memories");
            await drain(bpage);
            pgets = countGets(bpage, /\/api\/me\/profile/); // 页面主读一条 + 外壳回到本页探身份面一条
            await bpage.goForward({ waitUntil: "commit", timeout: 8000 }).catch(() => {});
            fwd2 = await shownAgain();
            await drain(bpage);
            draftAfter = await bpage.evaluate((s) => document.querySelector(s)?.value ?? null, INPUT).catch(() => null);
            focusAfter = await bpage.evaluate((s) => document.activeElement === document.querySelector(s), INPUT).catch(() => null); // 读数
            pv = await lv(bpage).catch(() => ({}));
            pgets.off();
            await bpage.goBack({ waitUntil: "commit", timeout: 8000 }).catch(() => {});
            await atPath("/app/memories");
          }
          check(N1B,
            fwd1 && back1 && fwd2 && pgets.n === 2 && draftAfter === DRAFT
              && !pv.refetch && !pv.inert && pv.skeleton === 0 && pv.banner === "none",
            JSON.stringify({ fwd1, back1, fwd2, gets: pgets.n, draftAfter, focusAfter, ...pv }));

          // 401 早退的那一帧：清 cookie → 重读答 401 → 落到登录页 → 后退——恢复出来的是带遮罩与 inert 的旧行帧，页面重验时
          // 再答 401、再去登录页（修前停在这一帧上：遮罩不撤、点不动）
          allow4xx.add("/api/memories");
          allow4xx.add("/api/stats");
          allow4xx.add("/api/me/profile"); // 恢复时外壳也探一次身份面（common.js 的 shellReturn）——清了 cookie，这一条同样答 401
          allowAbort.add("/api/memories"); // 恢复出的那一帧自己重验：新加载中止 401 早退那条读（没读响应体、还没结束）——预期
          await bpage.context().clearCookies();
          await bpage.evaluate(() => { document.querySelector("#filter-form").requestSubmit(); });
          const landed = await bpage.waitForFunction(() => location.pathname === "/app/login", null, { timeout: 8000 }).then(() => true, () => false);
          await bpage.evaluate(() => sessionStorage.removeItem("__ltUiVerifyRestored"));
          const gets2 = countGets(bpage, /\/api\/memories\?/);
          await bpage.goBack({ waitUntil: "commit", timeout: 8000 }).catch(() => {});
          const again = await bpage.waitForFunction(() => location.pathname === "/app/login", null, { timeout: 8000 }).then(() => true, () => false);
          const shown2 = await bpage.evaluate(() => sessionStorage.getItem("__ltUiVerifyRestored") === "1").catch(() => false);
          await drain(bpage);
          allowAbort.delete("/api/memories");
          allow4xx.delete("/api/memories");
          allow4xx.delete("/api/stats");
          allow4xx.delete("/api/me/profile");
          gets2.off();
          check(N2,
            landed && shown2 && again && gets2.n === 1,
            JSON.stringify({ landed, shown2, again, gets: gets2.n, path: new URL(bpage.url()).pathname }));
        } catch (e) {
          if (e !== SETUP_FAILED) throw e;
          check(N1, false, net.stuck);
          check(N2, false, "同上一条——另一个浏览器的导航没有完成，这一条没有跑");
        } finally {
          await bfc.close();
        }
      }
    });

    // J5 记忆详情页的版本对比：展开一行对比之后恢复——数据没变：对比还展开着（页面主体没有重画）；数据变了（REST 取消那一行的置顶）：
    // 落地之后收起。用户发起的重取照旧在重读一开始就收起（详情页重读那一条量的）
    await scene("detail-diff-restore", [], async () => {
      const jpage = await newPage(browser, "detail-diff-restore");
      await jpage.goto(base + (await codeLoginUrl("root")));
      await jpage.waitForSelector(".lt-sider nav");
      const jRow = await mk("恢复重验 · 版本对比");
      const jPath = `/api/memories/${jRow}`;
      const jPin = await api(jPath, { method: "PATCH", body: JSON.stringify({ pinned: true }) }); // 置顶一次——版本链自此有一行，页面上才有对比按钮
      await jpage.goto(base + `/app/memories/detail?id=${jRow}`);
      const ready = await jpage.waitForSelector("#page-body [data-diff]", { timeout: 8000 }).then(() => true, () => false);
      await drain(jpage);
      const diffRows = () => jpage.evaluate(() => document.querySelectorAll("#page-body tr.diff-row").length);
      const opened = await jpage.click("#page-body [data-diff]", { timeout: 3000 }).then(() => diffRows(), () => -1);
      const DIFF = "#page-body tr.diff-row";
      const markedBefore = await markEl(jpage, DIFF);
      const mgets = countGets(jpage, new RegExp(`/api/memories/${jRow}(\\?|$)`));
      await restore(jpage);
      const relanded = await until(() => mgets.n >= 1);
      await drain(jpage);
      const sameOpen = await diffRows();
      const stillMarked = await marked(jpage, DIFF);
      // 没变的那一次恢复之后点同一行的对比按钮：一次须收起、再点一次重新展开（下一半量「变了之后落地收起」要从展开着起）——
      // 接线若把恢复也当成用户发起的重取（入口把 openDiff 清了而画面没动），这第一下点下去反而还是展开
      const toggled = await jpage.click("#page-body [data-diff]", { timeout: 3000 }).then(() => diffRows(), () => -1);
      const reopened = await jpage.click("#page-body [data-diff]", { timeout: 3000 }).then(() => diffRows(), () => -1);
      const unpin = await api(jPath, { method: "PATCH", body: JSON.stringify({ pinned: false }) }); // 那一行变了
      await restore(jpage);
      const relanded2 = await until(() => mgets.n >= 2);
      await drain(jpage);
      const afterOpen = await diffRows();
      const buttons = await jpage.evaluate(() => document.querySelectorAll("#page-body [data-diff]").length);
      mgets.off();
      check("恢复重验走后台：记忆详情页的版本对比——展开一行对比之后恢复，数据没变：对比还展开着（页面主体没有重画）、之后点同一行的对比按钮一次即收起（再点一次重新展开）；那一行变了（取消置顶）之后恢复：落地之后收起，版本行还在",
        ready && opened === 1 && markedBefore && relanded && sameOpen === 1 && stillMarked && toggled === 0 && reopened === 1 && jPin.status < 300 && unpin.status < 300
          && relanded2 && afterOpen === 0 && buttons > 0,
        JSON.stringify({ ready, opened, markedBefore, relanded, sameOpen, stillMarked, toggled, reopened, pin: jPin.status, unpin: unpin.status, relanded2, afterOpen, buttons }));
      await jpage.context().close();
    });

    // J6 票不漏：检索页带着查询词加载过 → 清空查询词提交（加载函数没走到 load 就返回）→ 恢复不起读；之后用户发起的检索照旧是
    // 前台重取（带遮罩与 inert）——没有被漏下来的票当成后台重验
    await scene("search-ticket", [], async () => {
      const spage = await newPage(browser, "search-ticket");
      await spage.goto(base + (await codeLoginUrl("root")));
      await spage.waitForSelector(".lt-sider nav");
      await spage.goto(base + `/app/search?q=${encodeURIComponent("列表页")}`);
      const ready = await spage.waitForFunction(() => document.querySelectorAll("#page-body .lt-hit").length > 0, null, { timeout: 8000 })
        .then(() => true, () => false);
      await drain(spage);
      const RX = /\/api\/search\?/;
      const gets = countGets(spage, RX);
      const send = () => spage.evaluate(() => document.querySelector("#search-form").requestSubmit());
      await spage.fill("#q", "");
      await send();
      await drain(spage);
      const afterClear = gets.n;
      await restore(spage);
      const quiet = await until(() => gets.n > afterClear, 600);
      await spage.fill("#q", "另一组词");
      const hold = await holdNext(spage, RX);
      await send();
      const held = await until(() => hold.gate.held);
      const during = await lv(spage);
      hold.gate.release();
      await drain(spage);
      const after = await lv(spage);
      await hold.undo();
      gets.off();
      check("恢复重验的票不漏：检索页——清空查询词之后恢复不起读；之后用户发起的检索照旧是前台重取（被扣住时带遮罩与 aria-busy、置 inert），放行之后撤掉",
        ready && afterClear === 0 && !quiet && held && during.refetch && during.busy === "true" && during.inert && during.skeleton === 0
          && !after.refetch && !after.inert && after.banner === "none",
        JSON.stringify({ ready, afterClear, quiet, held, during, after }));
      await spage.context().close();
    });

    // 十七个接了加载助手的页面各来一遍：加载过 → 给页面主体的第一个元素打标记 → 合成恢复 → 主读恰重发一遍、数据没变、
    // 页面主体没有重画（没有遮罩、不置 inert、没有横幅）。「没变」认的是加载回调返回值的规范化 JSON——哪个页面的返回值里
    // 带着每次都变的字段，这一条就在哪一页红
    await scene("shell-return", [], async () => {
      const vRow = await mk("恢复重验 · 十七页");
      const trList = await api("/api/transcripts?limit=5&offset=0");
      const trId = Array.isArray(trList.json) ? trList.json[0]?.id ?? "" : "";
      const hoNew = await api("/api/handoffs", {
        method: "POST",
        body: JSON.stringify({ to_user: "root", from_machine: "mac-list", from_agent: "claude-code", note: { state: "s", decisions: "d", next_steps: "n", pitfalls: "p" }, docs: [], memory_snapshots: [], session_refs: [] }),
      });
      const hoList = await api("/api/handoffs?limit=5&offset=0");
      const hoItems = Array.isArray(hoList.json) ? hoList.json : (hoList.json?.items ?? []);
      const hoId = hoNew.json?.id ?? hoItems[0]?.id ?? "";
      const usList = await api("/api/users");
      const userName = Array.isArray(usList.json) ? usList.json[0]?.username ?? "" : "";
      const reEsc = (s) => s.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
      const tail = (s) => new RegExp(reEsc(s) + "(\\?|$)");
      const P17 = [
        ...LISTS.map(([name, route, main]) => [name, route, main instanceof RegExp ? main : tail(main)]),
        ["memory-detail", `/app/memories/detail?id=${vRow}`, tail(`/api/memories/${vRow}`)],
        ["transcript-detail", `/app/transcripts/detail?id=${encodeURIComponent(trId)}`, /\/api\/transcripts\/[^/?]+(\?|$)/],
        ["handoff-detail", `/app/handoffs/detail?id=${encodeURIComponent(hoId)}`, /\/api\/handoffs\/[^/?]+(\?|$)/],
        ["user-detail", `/app/users/detail?username=${encodeURIComponent(userName)}`, /\/api\/users\/[^/?]+\/tokens(\?|$)/],
      ];
      const vpage = await newPage(browser, "restore-all-pages");
      await vpage.goto(base + (await codeLoginUrl("root")));
      await vpage.waitForSelector(".lt-sider nav");
      const FIRST = "#page-body > *";
      const AGAIN = { review: 2 }; // 恢复之后主读重发几条：缺省一条；审核页一次加载读两段
      // 外壳在回到本页时也读（common.js 的 init：恢复必刷审核角标、必探一次身份面；切回时距上一次读满 5 秒才读）——统计页与个人
      // 设置页的主读和它们是同一条路径。[恢复, 落地未到 5 秒切回, 过了之后切回] 时外壳另读几条
      const SHELL = { stats: [1, 0, 1], profile: [1, 0, 1] };
      for (const [name, route, main] of P17) {
        const gets = countGets(vpage, main); // 首载先数一遍（只记读数：侧栏角标、身份探测会让首载比恢复多读——stats / profile）
        await vpage.goto(base + route);
        const ready = await lvLoaded(vpage);
        await drain(vpage);
        const first = gets.n; // 别叫 base——那是 harness 的站点地址
        const markedBefore = await markEl(vpage, FIRST);
        await restore(vpage);
        const want = (AGAIN[name] ?? 1) + (SHELL[name]?.[0] ?? 0); // 主读几条 + 外壳几条：先等这些读都发出去，落地靠 drain
        const relanded = await until(() => gets.n >= first + want);
        await drain(vpage);
        const stillMarked = await marked(vpage, FIRST);
        const v = await lv(vpage);
        check(`恢复重验走后台：${name}——主读恰重发一遍、数据没变、页面主体没有重画（没有遮罩、不置 inert、没有横幅）`,
          ready && markedBefore && relanded && gets.n - first === want && stillMarked && !v.refetch && !v.inert && v.busy === null
            && v.skeleton === 0 && v.banner === "none",
          JSON.stringify({ ready, markedBefore, first, again: gets.n - first, relanded, stillMarked, ...v }));
        // 切回本页（合成 visibilitychange）：落地未到 5 秒不重验；把时钟拨旧之后重验一遍，口径同恢复那一条。这一份文档里的时钟
        // 还没拨过（每一页都是新文档）
        const base2 = gets.n;
        await reshow(vpage);
        await until(() => gets.n >= base2 + 1 + (SHELL[name]?.[1] ?? 0), 600);
        const freshReads = gets.n - base2;
        await age(vpage, 60000);
        await reshow(vpage);
        const want2 = (AGAIN[name] ?? 1) + (SHELL[name]?.[2] ?? 0);
        const relanded2 = await until(() => gets.n >= base2 + want2, 4000);
        await drain(vpage);
        const stillMarked2 = await marked(vpage, FIRST);
        const v2 = await lv(vpage);
        gets.off();
        check(`切回本页时重验：${name}——落地未到 5 秒不重验；过了之后切回：主读恰重发一遍、数据没变、页面主体没有重画（没有遮罩、不置 inert、没有横幅）`,
          freshReads === (SHELL[name]?.[1] ?? 0) && relanded2 && gets.n - base2 === want2 && stillMarked2 && !v2.refetch && !v2.inert && v2.busy === null
            && v2.skeleton === 0 && v2.banner === "none",
          JSON.stringify({ freshReads, again: gets.n - base2, relanded2, stillMarked2, ...v2 }));
      }
      await vpage.context().close();
    // ---- 外壳的切回即刷（common.js 的 init）：回到本页时审核角标、身份面、语言与主题跟上 ----
    // 三个触发面与页面主体的重验同款：恢复（带 persisted 的 pageshow）必刷角标、必探一次身份面；切回（visibilitychange 到可见）与网络恢复
    // （online）按陈旧度（角标与身份面同一道门）。身份面探出的身份形态与建文档时不同（换了人 / 权限面变了 / 有登录身份 ↔ 信任态 / 建文档时
    // 探不出结论或会话已失效而现在有了确定形态）才整页重载；外壳发起的整页重载遇到页面主体里的草稿就让路（恢复必探那一次不让路）；
    // 语言在别处切过整页重载；主题就地重套。这一块用真实的外壳：角标与身份面那两条读用替身接住（装在页面加载之前、应答随时换），
    // 期望按「建文档时各读一次 + 回到本页时读几次」数。重载与否看页面上的标记（window.__shellMark）在不在——重载之后是一份新文档
    {
      const RXS = /\/api\/stats(\?|$)/, RXP = /\/api\/me\/profile(\?|$)/;
      const me = (username, isSuper = true, displayName = null) => ({ username, display_name: displayName, email: null, created_at: null, disabled_at: null, is_super: isSuper, has_profile: true });
      const statsBody = (pending) => ({ memories: { by_status: { pending } }, invalidation: { conflict_open: 0 } });
      // 一个路径上的 GET 用 make() 此刻给的应答回（status + body；非 GET 原样放行）；读过几次 = bag.reads。应答里给了 hold（一个
      // promise）就先扣着这条读、等它落定再答——造「读在途」
      const reply = async (pg, rx, make) => {
        const bag = { reads: 0, polls: 0, done: 0 };
        const handler = async (route) => {
          if (route.request().method() !== "GET") return route.continue();
          // 轮询那一拍发起的读（带标记头，见下）照常应答、单独计数——「期望不另读」的断言里不再有轮询落进窗口的相位面
          if (route.request().headers()["x-ui-poll"]) bag.polls += 1;
          else bag.reads += 1;
          const r = make();
          if (r.hold) await r.hold;
          await route.fulfill({ status: r.status, contentType: "application/json", body: JSON.stringify(r.body) });
          bag.done += 1;
        };
        await pg.route(rx, handler);
        return { bag, undo: () => pg.unroute(rx, handler) };
      };
      const badge = (pg) => pg.evaluate(() => { const el = document.getElementById("nav-badge-review"); return { text: el?.textContent ?? null, hidden: el?.hidden ?? null }; });
      const theme = (pg) => pg.evaluate(() => document.documentElement.dataset.bsTheme ?? null);
      const htmlLang = (pg) => pg.evaluate(() => document.documentElement.lang);
      const hasAdmin = (pg) => pg.evaluate(() => !!document.querySelector('.lt-sider nav a[href="/app/users"]'));
      const hasProfileEntry = (pg) => pg.evaluate(() => !!document.querySelector('.lt-sider nav a[href="/app/profile"]'));
      // 打「没重载」的标记，同时备好「文档走的那一刻」的记录：pagehide 里把打上标记之后过了多少毫秒、文档的语言、cookie 里的语言、路径写进
      // sessionStorage（同源、重载之后读得到——harness 的卸载前快照是同一个手法）。想在重载的调用处记调用栈做不到：location.reload 是
      // location 自带的不可写属性、包不了。重复打标记时替换监听、不叠加
      const mark = (pg) => pg.evaluate(() => {
        window.__shellMark = "old document"; window.__shellMarkAt = performance.now();
        sessionStorage.removeItem("__shellGone");
        removeEventListener("pagehide", window.__shellGoneWriter);
        window.__shellGoneWriter = () => {
          const cookieLang = document.cookie.split("; ").find((c) => c.startsWith("lt-lang="))?.slice(8) ?? null;
          sessionStorage.setItem("__shellGone", JSON.stringify({ sinceMark: Math.round(performance.now() - window.__shellMarkAt), lang: document.documentElement.lang, cookieLang, path: location.pathname }));
        };
        addEventListener("pagehide", window.__shellGoneWriter);
      });
      const kept = (pg) => pg.evaluate(() => window.__shellMark === "old document");
      // 重载之后：新文档落成（标记没了、外壳与页面主体就位）并等读落定；限时不成立回 false（没有重载）。顺手读回上一份文档「走的那一刻」的
      // 记录，挂在 reloaded.gone 上（没重载或是 null）——哪一次重载来路不明时，详情里见得到标记打上之后过了多久、带着什么语言
      const reloaded = async (pg) => {
        const ok = await pg.waitForFunction(() => !window.__shellMark && !!document.querySelector(".lt-sider nav") && !!document.querySelector("#page-body")?.children.length, null, { timeout: 8000 }).then(() => true, () => false);
        await drain(pg);
        reloaded.gone = ok ? await pg.evaluate(() => JSON.parse(sessionStorage.getItem("__shellGone") ?? "null")).catch(() => null) : null;
        return ok;
      };
      // 让轮询那一拍跑一次（见下 addInitScript 里的门）：开门、触发这份文档里留下的 30 秒回调、关门；回留下的回调个数
      const pollTick = (pg) => pg.evaluate(() => {
        window.__pollOpen = true;
        try { const fns = window.__pollTicks ?? []; for (const f of fns) f(); return fns.length; } finally { window.__pollOpen = false; }
      });
      // 读数容错（与 D 组的 afterProbe 同款）：变异体之下「触发 → drain → 读页面」的这一拍可能起一次意外的重载——留 400 毫秒给可能已发起的
      // 导航、等它落定；之后读页面状态的几步各自兜错（读到 null 落在断言上，不把套件撞中止）
      const afterReturn = async (pg) => {
        await new Promise((r) => setTimeout(r, 400));
        await pg.waitForLoadState("load").catch(() => {});
      };
      // 等某条路径上比 n0 多读 n 次；限时不成立回 false
      const moreReads = (bag, n0, n) => until(() => bag.reads >= n0 + n, 4000);
      // 「读在途」：holdStats / holdProf 置为某个 deferred 时那条路径上新到的读都被扣着（等它的 promise），放行之前置回 null
      const deferred = () => { const d = {}; d.promise = new Promise((r) => { d.resolve = r; }); return d; };
      let pending = 5, who = me("root"), profStatus = 200, statsStatus = 200, holdStats = null, holdProf = null;
      const sh = await newPage(browser, "shell-return");
      // 轮询读可与切回读区分：这份文档里包一层 setInterval 与 fetch——30 秒那一拍（refreshReviewBadge）的回调执行期间发起的 /api/stats
      // 读带一个标记头，替身分开计（bag.polls）。应答不改；跑不跑由断言说了算——真节拍被门挡着（缺省关着，挡掉的记在 window.__pollHeld），
      // 要跑轮询那一拍的断言自己开门（pollTick：首载之后那条自检、段末那一条）。挡它的理由：真节拍由真实时间驱动，恰落在「拨钟 → 切回」
      // 之间并读成时角标的时刻被刷新、紧随的「期望读到」被陈旧度门挡掉（假红）；负向等待的窗口里一拍读成还会把修前 / 变异体的红洗绿。
      // 「标记头分得开读数」不再靠机会——自检断言显式盖住
      await sh.addInitScript(() => {
        const realSI = window.setInterval.bind(window);
        const realFetch = window.fetch.bind(window);
        let polling = false;
        window.setInterval = (fn, ms, ...rest) => {
          const tick = function (...a) { // 回调执行期间 polling 置真：这段时间里发起的 /api/stats 读带标记头（见下）
            if (ms === 30000 && !window.__pollOpen) { window.__pollHeld = (window.__pollHeld ?? 0) + 1; return undefined; } // 30 秒那一拍、门关着：不跑、只计数（别的间隔不受影响）
            polling = ms === 30000;
            try { return fn(...a); } finally { polling = false; }
          };
          if (ms === 30000) (window.__pollTicks ??= []).push(tick); // 30 秒那一拍的回调留句柄（包装之后的这个）：断言经 pollTick 触发它（见首载之后的自检与段末）
          return realSI(tick, ms, ...rest);
        };
        window.fetch = (input, init) => {
          const url = typeof input === "string" ? input : input.url;
          if (polling && /\/api\/stats(\?|$)/.test(url)) {
            const h = new Headers(init?.headers);
            h.set("x-ui-poll", "1");
            return realFetch(input, { ...init, headers: h });
          }
          return realFetch(input, init);
        };
      });
      const st = await reply(sh, RXS, () => ({ status: statsStatus, body: statsBody(pending), hold: holdStats?.promise ?? null }));
      const pr = await reply(sh, RXP, () => ({ status: profStatus, body: who, hold: holdProf?.promise ?? null }));
      await sh.goto(base + (await codeLoginUrl("root")));
      await sh.waitForSelector(".lt-sider nav");
      await drain(sh);
      const s0 = st.bag.reads, p0 = pr.bag.reads;
      // 一条「期望重载」的断言之后收敛夹具：没重载时（变异体下）把 cookie 的语言与替身里的身份改回这份文档建文档时的——否则
      // 下一次合成的恢复会带着上一条的残留起一次意外的重载（语言那一条是同步的），撞坏后面的步骤；重载了就记下新文档的身份
      let builtWho = who;
      const settle = async () => {
        if ((await kept(sh).catch(() => null)) === true) { // 读不到（变异体之下导航在途）按「没留着」收敛
          await sh.evaluate(() => { document.cookie = `lt-lang=${document.documentElement.lang}; path=/; max-age=31536000; samesite=lax`; });
          who = builtWho;
        } else {
          builtWho = who;
        }
      };
      await sh.goto(base + "/app/memories");
      const ready = await lvLoaded(sh);
      await drain(sh);
      const b5 = await badge(sh);
      check("外壳·首载：角标与身份面各读一次（首次加载的 pageshow 不带 persisted，不算回到本页）",
        ready && st.bag.reads - s0 === 1 && pr.bag.reads - p0 === 1 && b5.text === "5" && b5.hidden === false,
        JSON.stringify({ ready, stats: st.bag.reads - s0, profile: pr.bag.reads - p0, badge: b5 }));

      // 夹具自检：轮询那一拍由断言掌控。门的两面都读到：门关着时直接调这份文档里留下的 30 秒回调（= 真节拍来了、门没开）——回调不跑、
      // 只计数（被挡的拍数恰多出调用的次数，读没有发出）；开门再触发一拍——读带标记头、只计进 polls、不进 reads，角标那条读照常应答
      // （文档不重载）。基线即绿（只动夹具）；门那一行删掉时前一半红
      const pollReads0 = st.bag.reads, pollPolls0 = st.bag.polls;
      await age(sh, 60000);
      await mark(sh); // 「文档不重载」看的是这份文档有没有走掉：触发那一拍之前打标记
      const held0 = await sh.evaluate(() => window.__pollHeld ?? 0);
      const fnsClosed = await sh.evaluate(() => { const fns = window.__pollTicks ?? []; for (const f of fns) f(); return fns.length; }); // 门关着：直接调留下的回调
      const held1 = await sh.evaluate(() => window.__pollHeld ?? 0);
      const pollsClosed = st.bag.polls - pollPolls0; // 门关着调过之后 polls 的增量——应为 0
      const pollFns0 = await pollTick(sh);
      const pollGot0 = await until(() => st.bag.polls >= pollPolls0 + 1, 4000);
      await drain(sh);
      const pollKept0 = await kept(sh);
      check("夹具：轮询那一拍由断言掌控——门关着时留下的回调不跑、只计数（读不发出）；开门触发的一拍读带标记头、只计进 polls、不进 reads，文档不重载",
        fnsClosed >= 1 && held1 - held0 === fnsClosed && pollsClosed === 0 && pollGot0 && pollFns0 >= 1 && st.bag.polls - pollPolls0 === 1 && st.bag.reads === pollReads0 && pollKept0,
        JSON.stringify({ fns: fnsClosed, held: held1 - held0, pollsWhileClosed: pollsClosed, polled: pollGot0, polls: st.bag.polls - pollPolls0, reads: st.bag.reads - pollReads0, kept: pollKept0 }));

      // 角标：恢复必读、换成新值，文档不重载
      pending = 7;
      const c0 = st.bag.reads;
      await mark(sh);
      await restore(sh);
      const got = await moreReads(st.bag, c0, 1);
      await drain(sh);
      const b7 = await badge(sh), kept7 = await kept(sh);
      check("外壳·恢复即刷角标：persisted 的 pageshow 之后角标再读一次（不等 30 秒轮询）、换成新值；文档还是原来那一份",
        got && st.bag.reads - c0 === 1 && b7.text === "7" && b7.hidden === false && kept7,
        JSON.stringify({ got, reads: st.bag.reads - c0, badge: b7, kept: kept7 }));
      // 网络恢复：上一次读成未到 5 秒不另读（必读旗缺省为假，走陈旧度那道门）。负断言——修前也绿，配的变异是把缺省旗改成必读
      const c0n = st.bag.reads;
      await backOnline(sh);
      await until(() => st.bag.reads > c0n, 600);
      const freshNet = st.bag.reads - c0n;
      check("外壳·网络恢复：上一次读成未到 5 秒不另读（走陈旧度那道门）",
        freshNet === 0,
        JSON.stringify({ freshNet }));
      // 切回：上一次读成未到 5 秒不读；过了之后读
      const c1 = st.bag.reads;
      await reshow(sh);
      await until(() => st.bag.reads > c1, 600);
      const fresh = st.bag.reads - c1;
      pending = 9;
      await age(sh, 60000);
      await mark(sh);
      await reshow(sh);
      const got2 = await moreReads(st.bag, c1, 1);
      await drain(sh);
      const b9 = await badge(sh), kept9 = await kept(sh);
      check("外壳·切回即刷角标：上一次读成未到 5 秒不读；过了之后切回再读一次（不等 30 秒轮询）",
        fresh === 0 && got2 && st.bag.reads - c1 === 1 && b9.text === "9" && kept9,
        JSON.stringify({ fresh, got2, reads: st.bag.reads - c1, badge: b9, kept: kept9 }));
      // 变不可见不读；网络恢复读。时钟先拨旧：不拨的话这一步起的读被陈旧度挡掉，分不出「变可见」这道门在不在
      const c2 = st.bag.reads;
      pending = 11;
      await age(sh, 60000);
      await reshow(sh, "hidden");
      await until(() => st.bag.reads > c2, 600);
      const hiddenReads = st.bag.reads - c2;
      await backOnline(sh);
      const got3 = await moreReads(st.bag, c2, 1);
      await drain(sh);
      const b11 = await badge(sh), kept11 = await kept(sh);
      check("外壳·变不可见不读角标；网络恢复时再读一次",
        hiddenReads === 0 && got3 && st.bag.reads - c2 === 1 && b11.text === "11" && kept11,
        JSON.stringify({ hiddenReads, got3, reads: st.bag.reads - c2, badge: b11, kept: kept11 }));
      // 读失败不算读过：切回那次角标读答 500，紧接着的网络恢复会再读一次、换上新值（与页面主体的 landedAt 同款——失败不记时刻）。
      // 时钟先拨旧：切回那一次要读。修前红在 got4——那次读已把起读时刻记下，网络恢复那一次被陈旧度挡掉
      await age(sh, 60000);
      allow4xx.add("/api/stats"); // 故意触发的 500 不计入「无 4xx-5xx」；撤白名单之前先 drain
      statsStatus = 500;
      const cFail = st.bag.reads;
      await mark(sh);
      await reshow(sh);
      const failedRead = await moreReads(st.bag, cFail, 1);
      await drain(sh);
      statsStatus = 200; pending = 13;
      allow4xx.delete("/api/stats");
      await backOnline(sh);
      // 限 3 秒（不用 moreReads 的 4 秒）：修前 / 变异之下这一次读永远不来——等满上限只是少等 1 秒。轮询那一拍由门挡着（见首载之后的
      // 夹具自检），等的过程中不存在「被一拍轮询洗绿」的面
      const got4 = await until(() => st.bag.reads >= cFail + 2, 3000);
      await drain(sh);
      const b13 = await badge(sh), kept12 = await kept(sh);
      check("外壳·读失败不算读过：切回那次角标读答 500，紧接着的网络恢复会再读一次、换上新值",
        failedRead && got4 && st.bag.reads - cFail === 2 && b13.text === "13" && kept12,
        JSON.stringify({ failedRead, got4, reads: st.bag.reads - cFail, badge: b13, kept: kept12 }));

      // 在途去重（common.js 的 badgeInflight）：角标那条读被扣着未落定时，紧随其后的切回与网络恢复都不另起——在途的那次会带着新数据
      // 落定。时钟先拨旧：切回那一次要过陈旧度那道门。修前红在 extra——第二次切回与网络恢复各另起一条（那两条也到替身、也被扣着）。
      // 扣着的期间不 drain（在途账归不了零，drain 会等满上限）
      await age(sh, 60000);
      pending = 15;
      const holdA = deferred();
      holdStats = holdA;
      const c5 = st.bag.reads;
      await mark(sh);
      await reshow(sh);
      const heldA = await until(() => st.bag.reads >= c5 + 1, 3000);
      await reshow(sh);
      await backOnline(sh);
      await until(() => st.bag.reads > c5 + 1, 600);
      const extraA = st.bag.reads - c5 - 1;
      holdStats = null; holdA.resolve();
      await drain(sh);
      const b15 = await badge(sh), keptA = await kept(sh);
      check("外壳·在途不另读：角标那条读未落定时，紧随其后的切回与网络恢复都不另起；它落定之后角标换成新值",
        heldA && extraA === 0 && st.bag.reads - c5 === 1 && b15.text === "15" && keptA,
        JSON.stringify({ held: heldA, extra: extraA, reads: st.bag.reads - c5, badge: b15, kept: keptA }));
      // 在途时恢复必读照旧另起（必读不认在途：恢复出来的那一帧可能是旧的，在途的那条是上一轮发的）；两条都答 500 落定之后，下一次
      // 切回照旧读——失败也清在途。修前也绿（没有在途门）；配的变异是在途门不认必读（both）、失败不清位（got）
      await age(sh, 60000);
      allow4xx.add("/api/stats"); // 故意触发的 500 不计入「无 4xx-5xx」；撤白名单之前先 drain
      statsStatus = 500;
      const holdB = deferred();
      holdStats = holdB;
      const c6 = st.bag.reads;
      await mark(sh);
      await reshow(sh);
      const heldB = await until(() => st.bag.reads >= c6 + 1, 3000);
      await restore(sh);
      const bothB = await until(() => st.bag.reads >= c6 + 2, 3000);
      holdStats = null; holdB.resolve();
      await drain(sh);
      statsStatus = 200; pending = 17;
      allow4xx.delete("/api/stats");
      await age(sh, 60000);
      await reshow(sh);
      const gotB = await moreReads(st.bag, c6, 3);
      await drain(sh);
      const b17 = await badge(sh), keptB = await kept(sh);
      check("外壳·在途时恢复必读照旧另起；两条都失败落定之后，下一次切回照旧读（失败也清在途）",
        heldB && bothB && gotB && st.bag.reads - c6 === 3 && b17.text === "17" && keptB,
        JSON.stringify({ held: heldB, both: bothB, got: gotB, reads: st.bag.reads - c6, badge: b17, kept: keptB }));

      // 网络恢复也探身份面（与切回同一道门：距上一次探成满 5 秒才探、探在途时不另起）。修前红在 probed——网络恢复只读角标。
      // 时钟先拨旧：上一次探成是建文档那一次
      await age(sh, 60000);
      const pN = pr.bag.reads;
      await mark(sh);
      await backOnline(sh);
      const probedNet = await moreReads(pr.bag, pN, 1);
      await drain(sh);
      const keptNet = await kept(sh);
      // 紧接着未到 5 秒再来一次网络恢复不另探。负断言——修前也绿；配的变异是这一路不认陈旧度
      await backOnline(sh);
      await until(() => pr.bag.reads > pN + 1, 600);
      const freshNetId = pr.bag.reads - pN - 1;
      check("外壳·网络恢复也探身份面：上一次探成已过 5 秒，网络恢复时再探一次（同一个人、不重载）；紧接着未到 5 秒再来一次网络恢复不另探",
        probedNet && keptNet && pr.bag.reads - pN === 1 && freshNetId === 0,
        JSON.stringify({ probed: probedNet, kept: keptNet, fresh: freshNetId, reads: pr.bag.reads - pN }));
      await settle();

      // 身份面：恢复时再探一次——同一个人（只是显示名变了）不重载
      who = me("root", true, "改过的显示名");
      const p1 = pr.bag.reads;
      await mark(sh);
      await restore(sh);
      const probed = await moreReads(pr.bag, p1, 1);
      await drain(sh);
      const kept1 = await kept(sh);
      check("外壳·恢复时再探一次身份面：还是同一个人（只是显示名变了）——重读一次、不重载",
        probed && pr.bag.reads - p1 === 1 && kept1,
        JSON.stringify({ probed, reads: pr.bag.reads - p1, kept: kept1 }));
      await settle();
      // 换了人：整页重载，落在同一路径（这一次读两条：回到本页探的一次 + 新文档建文档时探的一次）
      who = me("someone-else");
      const p2 = pr.bag.reads;
      await mark(sh);
      await restore(sh);
      const re1 = await reloaded(sh);
      const path1 = new URL(sh.url()).pathname, kept2 = await kept(sh);
      check("外壳·恢复时换了人：整页重载，落在同一路径（这一次读两条：回到本页探的一次 + 新文档建文档时探的一次）",
        re1 && path1 === "/app/memories" && pr.bag.reads - p2 === 2 && !kept2,
        JSON.stringify({ reloaded: re1, path: path1, reads: pr.bag.reads - p2 }));
      await settle();
      // 权限面变了：整页重载，侧栏的管理入口按新身份裁掉；变回来入口回来
      const adminBefore = await hasAdmin(sh);
      who = me("someone-else", false);
      const p3 = pr.bag.reads;
      await mark(sh);
      await restore(sh);
      const re2 = await reloaded(sh);
      const adminAfter = await hasAdmin(sh);
      check("外壳·恢复时权限面变了（超管变成普通用户）：整页重载，侧栏的管理入口按新身份裁掉",
        adminBefore && re2 && !adminAfter && pr.bag.reads - p3 === 2,
        JSON.stringify({ adminBefore, reloaded: re2, adminAfter, reads: pr.bag.reads - p3 }));
      await settle();
      who = me("someone-else", true);
      const p4 = pr.bag.reads;
      await mark(sh);
      await restore(sh);
      const re3 = await reloaded(sh);
      const adminBack = await hasAdmin(sh);
      check("外壳·恢复时权限面变回来（普通用户变成超管）：整页重载，管理入口回来",
        re3 && adminBack && pr.bag.reads - p4 === 2,
        JSON.stringify({ reloaded: re3, adminBack, reads: pr.bag.reads - p4 }));
      await settle();
      // 探不出结论（档案读答 500）：不重载、侧栏照旧
      allow4xx.add("/api/me/profile"); // 故意触发的 500 不计入「无 4xx-5xx」；撤白名单之前先 drain
      profStatus = 500;
      const p5 = pr.bag.reads;
      await mark(sh);
      await restore(sh);
      const probed5 = await moreReads(pr.bag, p5, 1);
      await drain(sh);
      const kept5 = await kept(sh), admin5 = await hasAdmin(sh);
      profStatus = 200;
      allow4xx.delete("/api/me/profile");
      check("外壳·恢复时身份面探不出结论（档案读答 500）：不重载、侧栏照旧",
        probed5 && pr.bag.reads - p5 === 1 && kept5 && admin5,
        JSON.stringify({ probed5, reads: pr.bag.reads - p5, kept: kept5, admin: admin5 }));
      await settle();
      // 切回时也探身份面：上一次探成未到 5 秒不探；过了之后切回，换了人同样整页重载
      const p6 = pr.bag.reads;
      await reshow(sh);
      await until(() => pr.bag.reads > p6, 600);
      const freshId = pr.bag.reads - p6;
      who = me("third-person");
      await age(sh, 60000);
      await mark(sh);
      await reshow(sh);
      const re4 = await reloaded(sh);
      const kept6 = await kept(sh);
      check("外壳·切回时也探身份面：上一次探成未到 5 秒不探；过了之后切回，换了人同样整页重载",
        freshId === 0 && re4 && !kept6,
        JSON.stringify({ freshId, reloaded: re4, kept: kept6 }));
      await settle();
      // 探失败不算探过：切回那次身份面探答 500，未到 5 秒再切回会再探一次（同一个人、不重载）。时钟先拨旧：切回那一次要探
      await age(sh, 60000);
      allow4xx.add("/api/me/profile"); // 故意触发的 500 不计入「无 4xx-5xx」；撤白名单之前先 drain
      profStatus = 500;
      const pFail = pr.bag.reads;
      await mark(sh); // 上一条重载过：这是新文档，「没重载」的标记要重新打
      await reshow(sh);
      const failedProbe = await moreReads(pr.bag, pFail, 1);
      await drain(sh);
      profStatus = 200;
      allow4xx.delete("/api/me/profile");
      await reshow(sh);
      const got5 = await until(() => pr.bag.reads >= pFail + 2, 3000); // 同上：修前 / 变异之下这一次读不来，限 3 秒少等
      await drain(sh);
      const keptP = await kept(sh);
      check("外壳·探失败不算探过：切回那次身份面探答 500，未到 5 秒再切回会再探一次（同一个人、不重载）",
        failedProbe && got5 && pr.bag.reads - pFail === 2 && keptP,
        JSON.stringify({ failedProbe, got5, reads: pr.bag.reads - pFail, kept: keptP }));
      await settle();
      // 在途去重（common.js 的 identityInflight）：身份面那次探被扣着未落定时，紧随其后的切回与网络恢复都不另起（同角标那条读）；它落定
      // 之后同一个人、不重载。修前也绿；网络恢复那一步的牙靠变异（这一路不认在途）
      await age(sh, 60000);
      const holdC = deferred();
      holdProf = holdC;
      const p8 = pr.bag.reads;
      await mark(sh);
      await reshow(sh);
      const heldC = await until(() => pr.bag.reads >= p8 + 1, 3000);
      await reshow(sh);
      await backOnline(sh);
      await until(() => pr.bag.reads > p8 + 1, 600);
      const extraC = pr.bag.reads - p8 - 1;
      holdProf = null; holdC.resolve();
      await drain(sh);
      const keptC = await kept(sh);
      check("外壳·在途不另探：身份面那次探未落定时，紧随其后的切回与网络恢复都不另起；它落定之后同一个人、不重载",
        heldC && extraC === 0 && pr.bag.reads - p8 === 1 && keptC,
        JSON.stringify({ held: heldC, extra: extraC, reads: pr.bag.reads - p8, kept: keptC }));
      await settle();
      // 在途时恢复必探照旧另起（必探不认在途，同角标那条读）；两次都答 500 落定之后，下一次切回照旧探——失败也清在途。修前也绿；
      // 配的变异是在途门不认必探（both）、失败不清位（got）
      await age(sh, 60000);
      allow4xx.add("/api/me/profile"); // 故意触发的 500 不计入「无 4xx-5xx」；撤白名单之前先 drain
      profStatus = 500;
      const holdD = deferred();
      holdProf = holdD;
      const p9 = pr.bag.reads;
      await mark(sh);
      await reshow(sh);
      const heldD = await until(() => pr.bag.reads >= p9 + 1, 3000);
      await restore(sh);
      const bothD = await until(() => pr.bag.reads >= p9 + 2, 3000);
      holdProf = null; holdD.resolve();
      await drain(sh);
      profStatus = 200;
      allow4xx.delete("/api/me/profile");
      await age(sh, 60000);
      await reshow(sh);
      const gotD = await moreReads(pr.bag, p9, 3);
      await drain(sh);
      const keptD = await kept(sh);
      check("外壳·在途时恢复必探照旧另起；两次都失败落定之后，下一次切回照旧探（失败也清在途）",
        heldD && bothD && gotD && pr.bag.reads - p9 === 3 && keptD,
        JSON.stringify({ held: heldD, both: bothD, got: gotD, reads: pr.bag.reads - p9, kept: keptD }));
      await settle();
      // 探出 gone（档案读答 401、/api/stats 也答 401 = 会话已失效）算探成：5 秒内再切回不探，过了再探；探到 gone 不重载。修前也绿——
      // 这里原有一条「外壳·探出 gone 算探成：5 秒内再切回不探，过了再探（不重载）」——角标那条读曾改成 401 静默期间写的（夹具把档案与统计都
      // 答成 401、期望文档不动）。角标读回到 api() 之后，会话失效时切回那一拍就把文档带到登录页，「探出 gone 算探成」不再有
      // 可观察的行为面（字面仍由守卫钉着）；期望随动的那一条挪到段末——「外壳·会话失效时切回那一拍把页面带到登录页」

      // 合盖睡醒：切回那次身份面探不出结论（答 500，不算探过），紧接着的网络恢复会再探一次——探失败不记时刻，这一过得了陈旧度那道门——
      // 换了人就整页重载。修前红在 reNet——网络恢复不探身份面。时钟先拨旧：切回那一次要探
      await age(sh, 60000);
      allow4xx.add("/api/me/profile"); // 故意触发的 500 不计入「无 4xx-5xx」；撤白名单之前先 drain
      profStatus = 500;
      const pNet = pr.bag.reads;
      await mark(sh);
      await reshow(sh);
      const failedNet = await moreReads(pr.bag, pNet, 1);
      await drain(sh);
      profStatus = 200; who = me("someone-else");
      allow4xx.delete("/api/me/profile");
      await backOnline(sh);
      const reNet = await reloaded(sh);
      const keptNet2 = await kept(sh);
      check("外壳·切回那次探不出结论，紧接着的网络恢复会再探一次、换了人就整页重载（合盖睡醒）",
        failedNet && reNet && !keptNet2 && pr.bag.reads - pNet === 3,
        JSON.stringify({ failedProbe: failedNet, reloaded: reNet, reads: pr.bag.reads - pNet }));
      await settle();

      // 鉴权被关掉之后（有登录身份变成信任态：档案答 401、/api/stats 仍 200）：回到本页探到信任态就整页重载，新文档摘掉「个人设置」入口；
      // 信任态再变成有登录身份，同样重载、入口回来（后一半是既有行为的对照）。修前红在 reOff——on → off 不重载。时钟先拨旧：切回那一次要探。
      // 这一段里白名单不撤：新文档建文档时档案读也是 401
      allow4xx.add("/api/me/profile");
      profStatus = 401;
      await age(sh, 60000);
      const pOff = pr.bag.reads;
      await mark(sh);
      await reshow(sh);
      const reOff = await reloaded(sh);
      const entryOff = await hasProfileEntry(sh);
      profStatus = 200;
      allow4xx.delete("/api/me/profile");
      await mark(sh);
      await restore(sh);
      const reOn = await reloaded(sh);
      const entryOn = await hasProfileEntry(sh);
      check("外壳·鉴权被关掉之后：回到本页探到信任态就整页重载，新文档摘掉「个人设置」入口；信任态再变成有登录身份，同样重载、入口回来",
        reOff && !entryOff && reOn && entryOn && pr.bag.reads - pOff === 4,
        JSON.stringify({ reOff, entryOff, reOn, entryOn, reads: pr.bag.reads - pOff }));
      await settle();
      // 信任态（鉴权关闭的形态）变成了有登录身份：整页重载，「个人设置」入口回来。另一份文档：建文档时档案读答 401
      const sh2 = await newPage(browser, "shell-trust-return");
      let profStatus2 = 401;
      const pr2 = await reply(sh2, RXP, () => ({ status: profStatus2, body: me("root") }));
      allow4xx.add("/api/me/profile"); // 这一份文档建文档时档案读就是 401（合成信任态）
      await sh2.goto(base + (await codeLoginUrl("root")));
      await sh2.waitForSelector(".lt-sider nav");
      await sh2.goto(base + "/app/memories");
      const ready2 = await lvLoaded(sh2);
      await drain(sh2);
      allow4xx.delete("/api/me/profile");
      const entryBefore = await hasProfileEntry(sh2);
      profStatus2 = 200;
      await mark(sh2);
      await restore(sh2);
      const re5 = await reloaded(sh2);
      const entryAfter = await hasProfileEntry(sh2), kept7b = await kept(sh2);
      check("外壳·恢复时信任态变成了有登录身份：整页重载，「个人设置」入口回来",
        ready2 && !entryBefore && re5 && entryAfter && !kept7b,
        JSON.stringify({ ready2, entryBefore, reloaded: re5, entryAfter }));
      await sh2.context().close();

      // 建文档时探不出结论的文档（建文档时档案读答 500：侧栏全显、「个人设置」入口在）：回到本页时也探——仍探不出结论就照旧不动；
      // 之后探到有登录身份就整页重载，新文档按新身份裁掉管理入口。另一份文档。修前红在 probedU——这类文档回到本页不再探身份面
      const sh3 = await newPage(browser, "shell-unknown-built");
      let profStatus3 = 500, who3 = me("root");
      const pr3 = await reply(sh3, RXP, () => ({ status: profStatus3, body: who3 }));
      allow4xx.add("/api/me/profile"); // 这一份文档建文档时档案读答 500
      await sh3.goto(base + (await codeLoginUrl("root")));
      await sh3.waitForSelector(".lt-sider nav");
      await drain(sh3);
      const p3b = pr3.bag.reads;
      await sh3.goto(base + "/app/memories");
      const ready3 = await lvLoaded(sh3);
      await drain(sh3);
      const adminBuilt = await hasAdmin(sh3), entryBuilt = await hasProfileEntry(sh3);
      await mark(sh3);
      await restore(sh3);
      const probedU = await moreReads(pr3.bag, p3b, 2); // 建文档 1 + 回到本页 1
      await drain(sh3);
      const keptU = await kept(sh3), adminU = await hasAdmin(sh3);
      profStatus3 = 200; who3 = me("plain-user", false);
      allow4xx.delete("/api/me/profile");
      await age(sh3, 60000); // 时钟先拨旧：切回那一次要探
      await mark(sh3);
      await reshow(sh3);
      const reU = await reloaded(sh3);
      const adminAfterU = await hasAdmin(sh3);
      check("外壳·建文档时探不出结论的文档：回到本页时也探；仍探不出结论就照旧不动；之后探到有登录身份就整页重载，新文档按新身份裁掉管理入口",
        ready3 && adminBuilt && entryBuilt && probedU && keptU && adminU && reU && !adminAfterU && pr3.bag.reads - p3b === 4,
        JSON.stringify({ ready: ready3, adminBuilt, entryBuilt, probed: probedU, kept: keptU, admin: adminU, reloaded: reU, adminAfter: adminAfterU, reads: pr3.bag.reads - p3b }));
      await sh3.context().close();

      // 建文档时探不出结论的文档，之后探到信任态就整页重载，新文档摘掉「个人设置」入口。/api/stats 这一份不装替身——走真实服务端
      // （已登录，200）→ 探出信任态。又一份文档。修前红在 reT。这一段里白名单不撤：建文档时答 500、之后答 401、新文档建文档时也是 401
      const sh4 = await newPage(browser, "shell-unknown-trust");
      let profStatus4 = 500;
      const pr4 = await reply(sh4, RXP, () => ({ status: profStatus4, body: me("root") }));
      allow4xx.add("/api/me/profile"); // 建文档时档案读答 500
      await sh4.goto(base + (await codeLoginUrl("root")));
      await sh4.waitForSelector(".lt-sider nav");
      await drain(sh4);
      const p4b = pr4.bag.reads;
      await sh4.goto(base + "/app/memories");
      const ready4 = await lvLoaded(sh4);
      await drain(sh4);
      const entryBuiltT = await hasProfileEntry(sh4);
      profStatus4 = 401;
      await mark(sh4);
      await restore(sh4);
      const reT = await reloaded(sh4);
      const entryT = await hasProfileEntry(sh4);
      check("外壳·建文档时探不出结论的文档：之后探到信任态就整页重载，新文档摘掉「个人设置」入口",
        ready4 && entryBuiltT && reT && !entryT && pr4.bag.reads - p4b === 3, // 建文档 1 + 回到本页 1 + 新文档建文档时 1
        JSON.stringify({ ready: ready4, entryBuilt: entryBuiltT, reloaded: reT, entry: entryT, reads: pr4.bag.reads - p4b }));
      await sh4.context().close();
      allow4xx.delete("/api/me/profile");

      // 建文档那一探还在途时回到本页：另起文档——先进一份落 cookie 的文档、等它的建文档那一探落定，再上扣子进
      // /app/memories：这一份文档的档案读一发出就被扣住（过 5 秒仍未落定，face 还是初值 unknown）。上扣子之后撤掉——再来的档案读不扣
      const inflightDoc = async (key) => {
        const pg = await newPage(browser, key);
        let hold = null;
        const pr = await reply(pg, RXP, () => ({ status: 200, body: me("root"), hold: hold?.promise ?? null }));
        await pg.goto(base + (await codeLoginUrl("root")));
        await pg.waitForSelector(".lt-sider nav");
        await drain(pg); // 这一份文档的建文档那一探落定（没上扣子）
        const gate = deferred();
        hold = gate;
        const base0 = pr.bag.reads;
        await pg.goto(base + "/app/memories");
        const held = await until(() => pr.bag.reads >= base0 + 1, 4000); // 这一份文档的建文档那一探已发出并被扣住
        hold = null; // 之后新到的档案读不扣
        return { pg, bag: pr.bag, base: base0, held, release: () => gate.resolve() };
      };
      // 切回（软的那一路）：再探等建文档那一探落定之后才发（在途期间档案读恰一次），拿它落定的结论比——同一个人、不重载；它落定之后
      // 紧接着的那一次再探照发；排队的这一段里再来的切回被在途门挡住（在途位在排队之前置位）。修前红在 extra / keptDuring / kept /
      // reads：切回立刻另起一探（不等），它在建文档那一探落定之前就到了结论、拿初值当「建文档时的结论」比，放行之后白重载一次
      // （文档走掉，新文档建文档时又探一次）。时钟先拨旧：faceAt 是建文档时的时刻，拨过陈旧度那道门
      {
        const d = await inflightDoc("shell-probe-inflight");
        await age(d.pg, 60000);
        await mark(d.pg);
        await reshow(d.pg);
        await until(() => d.bag.reads >= d.base + 2, 600); // 等不到：再探不抢在建文档那一探落定之前
        // 排队的这一段里再来一次切回：在途位已置、在途门把它挡住——不另排一条（放行之后档案读仍是恰两次）。在途位置位挪到再探发出时的
        // 变异体之下，这一次会再排一条、放行后多探一次——读数落在 reads 上。这一发只是触发：上一个触发在会于第一窗口里起重载的变异体
        // 之下已经起了重载，这一发撞上就兜住——套件不在这里中止，读数照旧落在 kept / reads 上
        await reshow(d.pg).catch(() => null);
        await until(() => d.bag.reads >= d.base + 2, 600);
        const extra5 = d.bag.reads - d.base - 1; // 那一探还在途时另起的探——应为 0
        const kept5 = await kept(d.pg).catch(() => null);
        d.release(); // 放行建文档那一探：它落定之后紧接着的那一次再探发出（不扣）
        const probed5 = await moreReads(d.bag, d.base, 2);
        await new Promise((r) => setTimeout(r, 400)); // 再探落定到可能的重载发起之间隔着一拍（与 D 组同款）
        await d.pg.waitForLoadState("load").catch(() => {});
        const kept5b = await kept(d.pg).catch(() => null);
        await drain(d.pg).catch(() => null);
        check("外壳·建文档那一探还在途时切回：再探等它落定之后才发（在途期间档案读恰一次）、拿它落定的结论比——同一个人、不重载；它落定之后紧接着的那一次再探照发；排队期间再来的切回被在途门挡住、不另探",
          d.held && extra5 === 0 && kept5 === true && probed5 && kept5b === true && d.bag.reads - d.base === 2,
          JSON.stringify({ held: d.held, extra: extra5, keptDuring: kept5, probed: probed5, kept: kept5b, reads: d.bag.reads - d.base }));
        await d.pg.context().close();
      }
      // 恢复（必探那一路）：同样等它落定之后才发、拿它的结论比——不白重载。必探那一路不看在途与陈旧度，这一半先前的评审没有点到。
      // 修前红在 extra / kept：恢复立刻另起一探、拿初值当结论比，放行之后强制重载
      {
        const d = await inflightDoc("shell-probe-inflight-restore");
        await mark(d.pg);
        await restore(d.pg);
        await until(() => d.bag.reads >= d.base + 2, 600);
        const extra6 = d.bag.reads - d.base - 1;
        const kept6 = await kept(d.pg).catch(() => null);
        d.release();
        const probed6 = await moreReads(d.bag, d.base, 2);
        await new Promise((r) => setTimeout(r, 400));
        await d.pg.waitForLoadState("load").catch(() => {});
        const kept6b = await kept(d.pg).catch(() => null);
        await drain(d.pg).catch(() => null);
        check("外壳·建文档那一探还在途时恢复：必探的那一次也等它落定之后才发、拿它的结论比——同一个人、不重载",
          d.held && extra6 === 0 && kept6 === true && probed6 && kept6b === true && d.bag.reads - d.base === 2,
          JSON.stringify({ held: d.held, extra: extra6, keptDuring: kept6, probed: probed6, kept: kept6b, reads: d.bag.reads - d.base }));
        await d.pg.context().close();
      }

      // 同一轮里先切回再恢复（真实恢复的事件顺序）：两个触发算同一次——角标与身份面各读一次。时钟先拨旧：不并的话切回那次也会各发一条
      const c3 = st.bag.reads, p7 = pr.bag.reads;
      await age(sh, 60000);
      await mark(sh);
      await sh.evaluate(() => {
        Object.defineProperty(document, "visibilityState", { configurable: true, get: () => "visible" });
        document.dispatchEvent(new Event("visibilitychange"));
        delete document.visibilityState;
        dispatchEvent(new PageTransitionEvent("pageshow", { persisted: true }));
      });
      const both = await until(() => st.bag.reads >= c3 + 1 && pr.bag.reads >= p7 + 1, 4000);
      await drain(sh);
      const kept8 = await kept(sh);
      check("外壳·同一轮里先切回再恢复（真实恢复的事件顺序）：两个触发算同一次——角标与身份面各读一次",
        both && st.bag.reads - c3 === 1 && pr.bag.reads - p7 === 1 && kept8,
        JSON.stringify({ both, stats: st.bag.reads - c3, profile: pr.bag.reads - p7, kept: kept8 }));
      await settle();

      // 语言在别处切过：恢复与切回都整页重载，新文档按新语言建（上下文是 zh-CN、建文档时没有 cookie：建文档时是 zh）
      const lang0 = await htmlLang(sh);
      await sh.evaluate(() => { document.cookie = "lt-lang=en; path=/; max-age=31536000; samesite=lax"; });
      await mark(sh);
      await restore(sh);
      const re6 = await reloaded(sh), gone6 = reloaded.gone;
      const lang1 = await htmlLang(sh), kept9b = await kept(sh);
      check("外壳·恢复时语言在别处切过：整页重载，新文档按新语言建",
        lang0 === "zh" && re6 && lang1 === "en" && !kept9b,
        JSON.stringify({ lang0, reloaded: re6, gone: gone6, lang1 }));
      await settle();
      await sh.evaluate(() => { document.cookie = "lt-lang=zh; path=/; max-age=31536000; samesite=lax"; });
      await mark(sh);
      await reshow(sh);
      const re7 = await reloaded(sh), gone7 = reloaded.gone;
      const lang2 = await htmlLang(sh), kept10 = await kept(sh);
      check("外壳·切回时语言在别处切过：同样整页重载，新文档按新语言建",
        re7 && lang2 === "zh" && !kept10,
        JSON.stringify({ reloaded: re7, gone: gone7, lang2 }));
      await settle();

      // 主题在别处切过：恢复与切回都就地重套、不重载。读数容错（合并终审的范围外观察④）：变异体之下这一拍可能起一次意外的
      // 重载（先前的变异跑批两次都中止在这里）——drain 之后留一拍等可能已发起的导航落定，读页面状态的几步各自兜错
      await sh.evaluate(() => { localStorage.setItem("lt-theme", "dark"); });
      await mark(sh);
      await restore(sh);
      await drain(sh).catch(() => null);
      await afterReturn(sh);
      const t1 = await theme(sh).catch(() => null), keptT = await kept(sh).catch(() => null);
      check("外壳·恢复时主题在别处切过：就地重套、不重载",
        t1 === "dark" && keptT,
        JSON.stringify({ theme: t1, kept: keptT }));
      // 切回那一条换成「当前套着的另一档」：修前这一份文档一直是浅色，写死浅色的话修前也绿、分不出（修前红第一遍 16 条里只有它没红）
      const cur = await theme(sh).catch(() => null);
      const next = cur === "dark" ? "light" : "dark";
      await sh.evaluate((v) => { localStorage.setItem("lt-theme", v); }, next);
      await mark(sh);
      await reshow(sh);
      await drain(sh).catch(() => null);
      await afterReturn(sh);
      const t2 = await theme(sh).catch(() => null), keptT2 = await kept(sh).catch(() => null);
      check("外壳·切回时主题在别处切过：同样就地重套、不重载",
        cur === "dark" && t2 === "light" && keptT2,
        JSON.stringify({ before: cur, theme: t2, kept: keptT2 }));

      // 会话已失效时切回（档案与统计都答 401——身份面探出 gone，不重载）：角标那条读答 401，文档被带到登录页——回到本页的两个触发面
      // （切回 / 恢复）走同一条读，下一条是恢复那一拍。评审裁定过的基线：这条读静默、文档留在原页
      profStatus = 401; statsStatus = 401;
      allow4xx.add("/api/me/profile"); allow4xx.add("/api/stats"); // 故意触发的 401 不计入「无 4xx-5xx」；文档走掉之后再撤
      await age(sh, 60000);
      const gS = st.bag.reads, gP = pr.bag.reads;
      await mark(sh);
      await reshow(sh);
      const goneLanded = await sh.waitForFunction(() => location.pathname === "/app/login", null, { timeout: 8000 }).then(() => true, () => false);
      await drain(sh).catch(() => null);
      profStatus = 200; statsStatus = 200;
      allow4xx.delete("/api/me/profile"); allow4xx.delete("/api/stats");
      check("外壳·会话失效时切回那一拍把页面带到登录页：档案与统计都答 401（探出 gone、不重载），角标读答 401 就走",
        goneLanded,
        JSON.stringify({ landed: goneLanded, stats: st.bag.reads - gS, profile: pr.bag.reads - gP }));

      // 会话失效时（这一条读答 401）角标那条读把页面带到登录页：它回到 api()，401 经封装的统一处置（去登录只发起一次、先现探身份面）。
      // 换一份没有登记回到本页重验的文档（设置页）——页面上只有外壳这一条读会答 401。评审裁定过的基线：这条读静默、
      // 文档还是原来那一份。放在段末：文档会走掉
      await sh.goto(base + "/app/settings");
      await sh.waitForSelector(".lt-sider nav");
      await drain(sh);
      statsStatus = 401;
      allow4xx.add("/api/stats"); // 故意触发的 401 不计入「无 4xx-5xx」；文档走掉之后再撤
      const c4 = st.bag.reads;
      await mark(sh);
      await restore(sh);
      const landed = await sh.waitForFunction(() => location.pathname === "/app/login", null, { timeout: 8000 }).then(() => true, () => false);
      await drain(sh).catch(() => null);
      statsStatus = 200;
      allow4xx.delete("/api/stats");
      check("外壳·会话失效时角标读把页面带到登录页：回到本页那一拍读答 401，落到 /app/login（设置页没有页面主体的重验——只有外壳这条读）",
        landed && st.bag.reads - c4 >= 1,
        JSON.stringify({ landed, reads: st.bag.reads - c4, polls: st.bag.polls }));

      // 会话失效后只剩 30 秒轮询在跑的页面（评审接回的用例）：换一份没有登记回到本页重验的文档（设置页），不切回、不恢复，
      // 直接触发轮询那一拍（这份文档里包 setInterval 时留下的回调；时钟先往前拨，过陈旧度那道门）——角标那条读答 401 就走。档案与统计
      // 都答 401 = 会话真失效（身份面现探出 gone）。评审裁定过的基线：这条读静默、文档还是原来那一份。放在段末：文档会走掉
      await sh.goto(base + "/app/settings");
      await sh.waitForSelector(".lt-sider nav");
      await drain(sh);
      profStatus = 401; statsStatus = 401;
      allow4xx.add("/api/me/profile"); allow4xx.add("/api/stats"); // 故意触发的 401 不计入「无 4xx-5xx」；文档走掉之后再撤
      await age(sh, 60000);
      const pollBase = st.bag.polls, profBasePoll = pr.bag.reads;
      const vis = await sh.evaluate(() => document.visibilityState);
      const heldTicks = await sh.evaluate(() => window.__pollHeld ?? 0); // 这一份文档里被门挡掉的真节拍数（读数，不进判据）
      const ticks = await pollTick(sh); // 开门触发轮询那一拍（真节拍被门挡着）
      const pollLanded = await sh.waitForFunction(() => location.pathname === "/app/login", null, { timeout: 8000 }).then(() => true, () => false);
      await drain(sh).catch(() => null);
      profStatus = 200; statsStatus = 200;
      allow4xx.delete("/api/me/profile"); allow4xx.delete("/api/stats");
      check("外壳·会话失效后只剩 30 秒轮询的页面也被带到登录页：不切回不恢复，轮询那一拍读答 401 就走（档案与统计都答 401，现探出 gone、不重载）",
        vis === "visible" && ticks >= 1 && pollLanded && st.bag.polls - pollBase >= 1,
        JSON.stringify({ vis, ticks, held: heldTicks, landed: pollLanded, polls: st.bag.polls - pollBase, profile: pr.bag.reads - profBasePoll }));
      await sh.context().close();

      // 外壳发起的整页重载给草稿让路（common.js 的 reloadShell）。另一份文档——检索页的查询框里打着字（fill 发的是可信事件）：
      // 切回时身份面照探，探到换了人也不重载——整份文档停在离开前那一帧（打进去的字还在、侧栏还是建文档时那个身份的）；提交之后
      // （查询框随重画换掉）再切回，换了人照样整页重载。修前红在 keptD1（基线：切回探到换了人直接重载，草稿随整页重载丢掉）
      const sd = await newPage(browser, "shell-draft-yield");
      let whoD = me("root"), pendingD = 5;
      const stD = await reply(sd, RXS, () => ({ status: 200, body: statsBody(pendingD) }));
      const prD = await reply(sd, RXP, () => ({ status: 200, body: whoD }));
      await sd.goto(base + (await codeLoginUrl("root")));
      await sd.waitForSelector(".lt-sider nav");
      await drain(sd);
      const pD = prD.bag.reads;
      await sd.goto(base + `/app/search?q=${encodeURIComponent("列表页")}`);
      const readyD = await lvLoaded(sd);
      await drain(sd);
      const SGET = /\/api\/search\?/;
      const sgets = countGets(sd, SGET);
      // 探落定到重载发起之间隔着一拍：读页面状态之前先等这一探落定、再留 400 毫秒给可能的重载，读数本身容错——重载了（基线 / 变异体下）
      // 这一条红在判据上，不把套件撞中止（探之后紧跟着的 evaluate 会撞上导航）
      const afterProbe = async (n0) => {
        const settled = await until(() => prD.bag.done >= n0, 4000);
        await new Promise((r) => setTimeout(r, 400));
        await sd.waitForLoadState("load").catch(() => {}); // 400 毫秒里已经发起的重载：等它落定，之后的读页面不再撞上导航
        return settled;
      };
      const qValue = async () => sd.evaluate(() => document.querySelector("#q")?.value ?? null).catch(() => null);
      await sd.fill("#q", "没提交的草稿词");
      whoD = me("draft-other", false);
      await age(sd, 60000); // 时钟先拨旧：切回那一次要探
      const dD0 = prD.bag.done;
      await mark(sd);
      await reshow(sd);
      const probedD = await moreReads(prD.bag, pD, 1);
      const settledD = await afterProbe(dD0 + 1);
      const keptD1 = await kept(sd).catch(() => null);
      const draftD1 = await qValue();
      const adminD1 = await hasAdmin(sd).catch(() => null);
      const g1 = sgets.n; // 变异体下上一步已重载过：新文档建文档那一次读已计入，提交那一次要从基线往后数
      await sd.press("#q", "Enter"); // 提交：用户发起的重取，落地整块重画（查询框换成新元素）——草稿随之没了
      const submittedD = await until(() => sgets.n >= g1 + 1, 4000);
      await drain(sd);
      await age(sd, 60000);
      await mark(sd); // 变异体下上一步已重载过：这是新文档，「没重载」的标记要重新打
      await reshow(sd);
      const reD1 = await reloaded(sd), goneD1 = reloaded.gone; // gone：上一份文档走的那一刻的记录（见 mark）
      const adminD2 = await hasAdmin(sd).catch(() => null);
      check("外壳·换人重载给草稿让路：检索页的查询框里打着字时切回——身份面照探、不重载，打进去的字还在、侧栏还是旧身份的；提交之后再切回，换了人照样整页重载",
        readyD && probedD && settledD && keptD1 === true && draftD1 === "没提交的草稿词" && adminD1 === true && submittedD && reD1 && adminD2 === false && prD.bag.reads - pD === 4, // 检索页建文档 1 + 让路那一次 1 + 提交之后切回 1 + 新文档建文档时 1
        JSON.stringify({ ready: readyD, probed: probedD, settled: settledD, kept: keptD1, draft: draftD1, admin: adminD1, submitted: submittedD, reloaded: reD1, gone: goneD1, adminAfter: adminD2, reads: prD.bag.reads - pD }));
      // 恢复必核、不让路（与页面主体「恢复必验那一条路不受影响」同款）：查询框里打着字时恢复，换了人照样整页重载——草稿随重载丢掉。
      // 修前也绿；配的变异是让路认必探
      await sd.fill("#q", "第二份没提交的草稿");
      whoD = me("draft-third");
      const pD2 = prD.bag.reads;
      await mark(sd);
      await restore(sd);
      const reD2 = await reloaded(sd), goneD2 = reloaded.gone; // gone：上一份文档走的那一刻的记录（见 mark）
      const draftD2 = await qValue();
      check("外壳·恢复必核、不让路：查询框里打着字时恢复，换了人照样整页重载",
        reD2 && draftD2 !== null && draftD2 !== "第二份没提交的草稿" && prD.bag.reads - pD2 === 2,
        JSON.stringify({ reloaded: reD2, gone: goneD2, draft: draftD2, reads: prD.bag.reads - pD2 }));
      // 语言重载给草稿让路：查询框里打着字时在别处切过语言，切回不重载、文档还是旧语言；主题与角标不靠重载，照旧跟上；提交之后再切回，
      // 照旧整页重载、新文档按新语言建（上下文是 zh-CN、建文档时没有 cookie：建文档时是 zh）。修前红在 keptD3
      await sd.fill("#q", "第三份没提交的草稿");
      await sd.evaluate(() => { document.cookie = "lt-lang=en; path=/; max-age=31536000; samesite=lax"; localStorage.setItem("lt-theme", "dark"); });
      pendingD = 7;
      await age(sd, 60000);
      const dD3 = prD.bag.done;
      await mark(sd);
      await reshow(sd);
      const settledD3 = await afterProbe(dD3 + 1);
      await drain(sd);
      const keptD3 = await kept(sd).catch(() => null), langD3 = await htmlLang(sd).catch(() => null), themeD3 = await theme(sd).catch(() => null);
      const bD3 = await badge(sd).catch(() => ({ text: null }));
      const draftD3 = await qValue();
      const g0 = sgets.n;
      await sd.press("#q", "Enter");
      const submittedD3 = await until(() => sgets.n >= g0 + 1, 4000);
      await drain(sd);
      await age(sd, 60000);
      await mark(sd);
      await reshow(sd);
      const reD3 = await reloaded(sd), goneD3 = reloaded.gone; // gone：上一份文档走的那一刻的记录（见 mark）
      const langD4 = await htmlLang(sd).catch(() => null);
      sgets.off();
      check("外壳·语言重载给草稿让路：查询框里打着字时在别处切过语言，切回不重载、文档还是旧语言；主题与角标照旧跟上；提交之后再切回，照旧整页重载、新文档按新语言建",
        settledD3 && keptD3 === true && langD3 === "zh" && themeD3 === "dark" && bD3.text === "7" && draftD3 === "第三份没提交的草稿" && submittedD3 && reD3 && langD4 === "en",
        JSON.stringify({ settled: settledD3, kept: keptD3, lang: langD3, theme: themeD3, badge: bD3, draft: draftD3, submitted: submittedD3, reloaded: reD3, gone: goneD3, langAfter: langD4 }));
      // 开着模态框时重载让路：模态框挂在 body 下、不在页面主体里，hasDraft() 不认它；重载会把模态框连同里面的输入一起丢掉——所以
      // 让路的条件另有一条「有开着的模态框」。表单模态经产品的 modalForm 开（各页面的建单 / 编辑表单都是它）；模态框里打着字、页面
      // 主体里没有草稿时切回——身份面照探、不重载，模态框还开着、打进去的字还在、侧栏还是旧身份的；关掉模态框之后再切回，换了人
      // 照样整页重载。修前红在 keptD5（让路的判据原先只认页面主体里的控件）
      const MODAL = "dialog[open] form#modal-form input[name='note']";
      const openedD = await sd.evaluate(async (sel) => {
        const { modalForm } = await import("/static/js/common.js");
        modalForm({ title: "探针表单", fields: [{ name: "note", label: "备注" }], onSubmit: () => {} }); // 不返回句柄：关它按元素找
        return !!document.querySelector(sel);
      }, MODAL);
      await sd.fill(MODAL, "模态框里的草稿");
      whoD = me("modal-other", false);
      const pD5 = prD.bag.reads;
      await age(sd, 60000); // 时钟先拨旧：切回那一次要探
      const dD5 = prD.bag.done;
      await mark(sd);
      await reshow(sd);
      const probedD5 = await moreReads(prD.bag, pD5, 1);
      const settledD5 = await afterProbe(dD5 + 1);
      const keptD5 = await kept(sd).catch(() => null);
      const valD5 = await sd.evaluate((sel) => document.querySelector(sel)?.value ?? null, MODAL).catch(() => null);
      const adminD5 = await hasAdmin(sd).catch(() => null);
      const closedD = await sd.evaluate(() => { document.getElementById("lt-modal-form")?.close(); return !document.querySelector("dialog[open]"); }); // 关掉模态框（页面主体里的查询框没动过：没有草稿）
      await age(sd, 60000);
      await mark(sd);
      await reshow(sd);
      const reD5 = await reloaded(sd), goneD5 = reloaded.gone; // gone：上一份文档走的那一刻的记录（见 mark）
      const adminD6 = await hasAdmin(sd).catch(() => null);
      check("外壳·开着模态框时重载让路：表单模态里打着字时切回——身份面照探、不重载，模态框还开着、打进去的字还在、侧栏还是旧身份的；关掉模态框之后再切回，换了人照样整页重载",
        openedD && probedD5 && settledD5 && keptD5 === true && valD5 === "模态框里的草稿" && adminD5 === true && closedD === true && reD5 && adminD6 === false && prD.bag.reads - pD5 === 3, // 让路那一次 1 + 关掉之后切回 1 + 新文档建文档时 1
        JSON.stringify({ opened: openedD, probed: probedD5, settled: settledD5, kept: keptD5, value: valD5, admin: adminD5, closed: closedD, reloaded: reD5, gone: goneD5, adminAfter: adminD6, reads: prD.bag.reads - pD5 }));
      await sd.context().close();
    }

    });

    // K1 助手级时序矩阵（后台重验那一面）：真实浏览器里直接 import common.js 的 load 与 refetchOnReturn——state 与 render 是替身，
    // fn 的完成时刻由测试控制；读的是真实 #page-body 上的遮罩、inert 与真实横幅。宿主用导出页：它的模块不登记 pageshow
    // （登记了的页面，合成恢复时页面自己的处理器会抢票——团队页接上回到本页重验之后不能再当宿主）。登记只有一份、靶子可换——
    // 多个替身各登记一次也会互相抢票
    await scene("restore-matrix", [], async () => {
      const kpage = await newPage(browser, "restore-matrix");
      await kpage.goto(base + (await codeLoginUrl("root")));
      await kpage.waitForSelector(".lt-sider nav");
      await kpage.goto(base + "/app/export");
      const kReady = await lvLoaded(kpage);
      await drain(kpage);
      const kMatrix = await kpage.evaluate(async () => {
        const { load, refetchOnReturn } = await import("/static/js/common.js");
        const body = document.querySelector("#page-body");
        const alert = document.querySelector("#lt-alert");
        const unhandled = [];
        addEventListener("unhandledrejection", (e) => { unhandled.push(String(e.reason?.message ?? e.reason)); e.preventDefault(); });
        const defer = () => {
          let resolve, reject;
          const promise = new Promise((a, b) => { resolve = a; reject = b; });
          return { promise, resolve, reject };
        };
        const view = () => ({
          refetch: body.classList.contains("lt-refetch"),
          busy: body.getAttribute("aria-busy"),
          inert: body.inert,
          banner: alert.style.display,
          bannerText: alert.querySelector("[data-text]")?.textContent ?? "",
        });
        const tidy = () => {
          body.classList.remove("lt-refetch");
          body.removeAttribute("aria-busy");
          body.inert = false;
          alert.style.display = "none";
        };
        const tick = () => new Promise((r) => setTimeout(r, 0));
        const restore = () => dispatchEvent(new PageTransitionEvent("pageshow", { persisted: true }));
        const snap = (r) => JSON.stringify({ n: r.st.n, loadError: r.st.loadError?.message ?? null, loaded: r.st.loaded === true, loading: r.st.loading === true });
        let target = null;
        refetchOnReturn(async (a) => {
          const t = target;
          if (!t) return;
          t.arg = JSON.stringify(a);
          if (t.thrower) throw new Error("加载函数在 load 之前抛出");
          if (t.skip) return;
          t.last = await load(t.st, t.render, (sig) => t.run(sig)); // 把加载助手给的 signal 透传给替身：被顶掉的那次看得到自己被中止
          return t.last;
        });
        const rig = (run) => {
          const r = { st: { n: 0 }, run, renders: 0, last: "没跑", arg: "没调", sigs: [] };
          r.render = () => { r.renders += 1; };
          return r;
        };
        const prime = async (r) => { await load(r.st, r.render, async () => ({ n: 1 })); return r; };
        const unauth = () => Object.assign(new Error("unauth"), { status: 401, redirecting: true }); // 带「正在跳登录」的标记
        const out = {};
        { // A：后台 × 没变——不盖遮罩、不置 inert、入口不渲染；落地回 "same"，渲染次数不变、state 不动
          tidy();
          const r = await prime(rig());
          const d = defer();
          r.run = () => d.promise;
          const r0 = r.renders, s0 = snap(r);
          target = r; restore(); await tick();
          const during = { ...view(), renders: r.renders - r0 };
          d.resolve({ n: 1 }); await tick(); target = null;
          out.A = { arg: r.arg, during, last: r.last, renders: r.renders - r0, stateSame: snap(r) === s0, after: view() };
        }
        { // B：后台 × 变了——入口不渲染；落地回 true、重画一次、state 并入
          tidy();
          const r = await prime(rig());
          const d = defer();
          r.run = () => d.promise;
          const r0 = r.renders;
          target = r; restore(); await tick();
          const during = { refetch: view().refetch, inert: view().inert, renders: r.renders - r0 };
          d.resolve({ n: 2 }); await tick(); target = null;
          out.B = { during, last: r.last, renders: r.renders - r0, n: r.st.n };
        }
        { // C：后台 × 失败——回 false、不重画、记下错误、出横幅
          tidy();
          const r = await prime(rig());
          r.run = () => Promise.reject(new Error("boom"));
          const r0 = r.renders;
          target = r; restore(); await tick(); await tick(); target = null;
          out.C = { last: r.last, renders: r.renders - r0, n: r.st.n, loadError: r.st.loadError?.message ?? null, ...view() };
        }
        { // D：后台 × 正在跳登录的 401——回 false、什么都不动（state 与放之前相同；不记错误、不出横幅）
          tidy();
          const r = await prime(rig());
          r.run = () => Promise.reject(unauth());
          const r0 = r.renders, s0 = snap(r);
          target = r; restore(); await tick(); await tick(); target = null;
          out.D = { last: r.last, renders: r.renders - r0, stateSame: snap(r) === s0, n: r.st.n, ...view() };
        }
        { // E：后台重验在途时用户发起重取——前台照旧盖遮罩；后台那次的 signal 被中止（它的完成迟到了照旧按序号丢弃）；前台落地
          tidy();
          const r = await prime(rig());
          const d1 = defer(), d2 = defer();
          r.run = (sig) => { r.sigs.push(sig); return d1.promise; };
          target = r; restore(); await tick(); target = null;
          const during = { ...view(), renders: r.renders };
          r.run = (sig) => { r.sigs.push(sig); return d2.promise; };
          const p2 = load(r.st, r.render, (sig) => r.run(sig));
          const fgDuring = { ...view(), aborted: r.sigs.map((s) => s?.aborted === true) };
          const beforeStale = r.renders;
          d1.resolve({ n: 9 }); await tick();
          const stale = { last: r.last, n: r.st.n, renders: r.renders - beforeStale, aborted: r.sigs.map((s) => s?.aborted === true) };
          d2.resolve({ n: 2 });
          out.E = { during, fgDuring, stale, r2: await p2, n: r.st.n };
        }
        { // F：用户发起的重取在途时恢复——后台入口撤掉前台留下的遮罩；前台那次的 signal 被中止（完成迟到照旧丢弃）、后台那次照常落地
          tidy();
          const r = await prime(rig());
          const d1 = defer(), d2 = defer();
          r.run = (sig) => { r.sigs.push(sig); return d1.promise; };
          const p1 = load(r.st, r.render, (sig) => r.run(sig));
          const fgDuring = { ...view() };
          r.run = (sig) => { r.sigs.push(sig); return d2.promise; };
          target = r; restore(); await tick(); target = null;
          const during = { ...view(), aborted: r.sigs.map((s) => s?.aborted === true) };
          d1.resolve({ n: 7 }); await tick();
          const stale = { r1: await p1, n: r.st.n, aborted: r.sigs.map((s) => s?.aborted === true) };
          d2.resolve({ n: 3 }); await tick();
          out.F = { fgDuring, during, stale, last: r.last, n: r.st.n };
        }
        { // G：用户发起的重取 × 数据没变——照旧盖遮罩、置 inert、入口与落地各渲染一次
          tidy();
          const r = await prime(rig());
          const d = defer();
          const r0 = r.renders;
          const p = load(r.st, r.render, () => d.promise);
          const during = { ...view(), renders: r.renders - r0 };
          d.resolve({ n: 1 });
          out.G = { during, last: await p, renders: r.renders - r0, after: view() };
        }
        { // H：票遇首载那一帧——没有成功加载过，照旧走首载分支（置 loading、不盖遮罩）；实参照样传给加载函数
          tidy();
          const r = rig();
          const d = defer();
          r.run = () => d.promise;
          target = r; restore(); await tick();
          const during = { ...view(), loading: r.st.loading === true, renders: r.renders };
          d.resolve({ n: 1 }); await tick(); target = null;
          out.H = { arg: r.arg, during, last: r.last, loaded: r.st.loaded === true };
        }
        { // I：加载函数没走到 load——票在它落定之后收回，之后的加载照旧是前台
          tidy();
          const r = await prime(rig());
          target = { skip: true }; restore(); await tick(); await tick(); target = null;
          const d = defer();
          const p = load(r.st, r.render, () => d.promise);
          const during = { ...view() };
          d.resolve({ n: 1 });
          out.I = { last: await p, during, after: view() };
        }
        { // J：加载函数在 load 之前抛出——照样收票
          tidy();
          const r = await prime(rig());
          target = { thrower: true }; restore(); await tick(); await tick(); target = null;
          const d = defer();
          const p = load(r.st, r.render, () => d.promise);
          const during = { ...view() };
          d.resolve({ n: 1 });
          out.J = { last: await p, during, after: view(), unhandled: unhandled.slice() };
        }
        tidy();
        return out;
      }).catch((e) => ({ error: String(e).slice(0, 300) }));
      // 修前 matrix 里没有这些键——断言条件全用严格比较与可选链，「缺键」只能红、不会抛
      const A = kMatrix.A ?? {}, B = kMatrix.B ?? {}, C = kMatrix.C ?? {}, D = kMatrix.D ?? {}, E = kMatrix.E ?? {}, F = kMatrix.F ?? {}, G = kMatrix.G ?? {};
      const H = kMatrix.H ?? {}, I = kMatrix.I ?? {}, J = kMatrix.J ?? {};
      check("加载助手·恢复重验：有票且加载过——不盖遮罩、不置 inert、入口不渲染；数据没变回 \"same\"、不重画、state 不动；加载函数收到的实参是 { background: true }",
        kReady && A.arg === '{"background":true}' && A.during?.refetch === false && A.during?.busy === null && A.during?.inert === false
          && A.during?.renders === 0 && A.during?.banner === "none" && A.last === "same" && A.renders === 0 && A.stateSame === true && A.after?.refetch === false,
        JSON.stringify(kMatrix));
      check("加载助手·恢复重验：数据变了——入口不渲染，落地回 true、重画一次、state 并入新结果",
        kReady && B.during?.refetch === false && B.during?.inert === false && B.during?.renders === 0 && B.last === true && B.renders === 1 && B.n === 2,
        JSON.stringify(kMatrix));
      check("加载助手·恢复重验：失败——回 false、不重画、记下错误、横幅带原因；答 401——回 false、什么都不动",
        kReady && C.last === false && C.renders === 0 && C.n === 1 && C.loadError === "boom" && C.banner === "flex" && C.bannerText === "boom"
          && D.last === false && D.renders === 0 && D.n === 1 && D.stateSame === true && D.banner === "none",
        JSON.stringify(kMatrix));
      check("加载助手·恢复重验：后台重验在途时用户发起重取——前台照旧盖遮罩、置 inert，后台那次的 signal 被中止（迟到的完成照旧按序号丢弃、不落地）；前台在途时恢复——前台那次的 signal 被中止（完成照旧丢弃）、后台那次照常落地",
        kReady && E.during?.refetch === false && E.during?.inert === false && E.fgDuring?.refetch === true && E.fgDuring?.inert === true && E.fgDuring?.busy === "true"
          && E.stale?.last === false && E.stale?.n === 1 && E.stale?.renders === 0 && E.r2 === true && E.n === 2
          && E.fgDuring?.aborted?.[0] === true && E.fgDuring?.aborted?.[1] === false && E.stale?.aborted?.[0] === true
          && F.fgDuring?.refetch === true && F.during?.refetch === false && F.during?.inert === false && F.stale?.r1 === false && F.stale?.n === 1
          && F.last === true && F.n === 3 && F.during?.aborted?.[0] === true && F.stale?.aborted?.[1] === false,
        JSON.stringify(kMatrix));
      check("加载助手·恢复重验：用户发起的重取照旧盖遮罩、置 inert、入口与落地各渲染一次（数据没变也重画）",
        kReady && G.during?.refetch === true && G.during?.busy === "true" && G.during?.inert === true && G.during?.renders === 1
          && G.last === true && G.renders === 2 && G.after?.refetch === false,
        JSON.stringify(kMatrix));
      check("加载助手·恢复重验：票遇首载那一帧不生效（照旧走首载分支、不盖遮罩）；加载函数没走到 load、或在 load 之前抛出时都收票——之后的加载照旧是前台",
        kReady && H.arg === '{"background":true}' && H.during?.loading === true && H.during?.refetch === false && H.during?.inert === false
          && H.during?.renders === 1 && H.last === true && H.loaded === true
          && I.last === true && I.during?.refetch === true && I.during?.inert === true && I.after?.refetch === false
          && J.last === true && J.during?.refetch === true && J.during?.inert === true && J.after?.refetch === false && J.unhandled?.[0] === "加载函数在 load 之前抛出",
        JSON.stringify(kMatrix));
      await kpage.context().close();
    });

    // K2 助手级时序矩阵（切回本页 / 网络恢复那两个触发面）：宿主、替身与读数口径同 K1——触发用合成事件（覆盖 visibilityState、
    // 派发 visibilitychange / online），陈旧度用页面内包一层的 Date.now 往前拨。草稿那一条这里造不出来（页面内派不出用户的事件），
    // 在 K3 的页面级流程里用 fill 量。读数键 A … O 对应规格 §四 的 K2-1 … K2-10
    await scene("visible-matrix", [], async () => {
      const wpage = await newPage(browser, "visible-matrix");
      await wpage.goto(base + (await codeLoginUrl("root")));
      await wpage.waitForSelector(".lt-sider nav");
      await wpage.goto(base + "/app/export");
      const wReady = await lvLoaded(wpage);
      await drain(wpage);
      const vMatrix = await wpage.evaluate(async () => {
        const { load, refetchOnReturn } = await import("/static/js/common.js");
        const body = document.querySelector("#page-body");
        const alert = document.querySelector("#lt-alert");
        const defer = () => {
          let resolve, reject;
          const promise = new Promise((a, b) => { resolve = a; reject = b; });
          return { promise, resolve, reject };
        };
        const view = () => ({
          refetch: body.classList.contains("lt-refetch"),
          busy: body.getAttribute("aria-busy"),
          inert: body.inert,
          banner: alert.style.display,
          bannerText: alert.querySelector("[data-text]")?.textContent ?? "",
        });
        const tidy = () => {
          body.classList.remove("lt-refetch");
          body.removeAttribute("aria-busy");
          body.inert = false;
          alert.style.display = "none";
        };
        const tick = () => new Promise((r) => setTimeout(r, 0));
        const restore = () => dispatchEvent(new PageTransitionEvent("pageshow", { persisted: true }));
        const override = (vis, fire) => {
          Object.defineProperty(document, "visibilityState", { configurable: true, get: () => vis });
          fire();
          delete document.visibilityState;
        };
        const reshow = (vis = "visible") => override(vis, () => document.dispatchEvent(new Event("visibilitychange")));
        const online = (vis = "visible") => override(vis, () => dispatchEvent(new Event("online")));
        const real = Date.now;
        let skew = 0;
        Date.now = () => real() + skew;
        const age = (ms) => { skew += ms; };
        const snap = (r) => JSON.stringify({ n: r.st.n, loadError: r.st.loadError?.message ?? null, loaded: r.st.loaded === true, loading: r.st.loading === true });
        let target = null;
        refetchOnReturn(async (a) => {
          const t = target;
          if (!t) return;
          t.arg = JSON.stringify(a);
          if (t.skip) return;
          t.last = await load(t.st, t.render, (sig) => t.run(sig)); // 把加载助手给的 signal 透传给替身：被顶掉的那次看得到自己被中止
          return t.last;
        });
        const rig = (run) => {
          const r = { st: { n: 0 }, run, renders: 0, last: "没跑", arg: "没调", reads: 0, sigs: [] };
          r.render = () => { r.renders += 1; };
          return r;
        };
        // 加载过一次、取数走 run、登记助手的靶子指向它（reads 数取数次数）
        const armed = async (run) => {
          const r = rig();
          r.run = () => { r.reads += 1; return run(); };
          await load(r.st, r.render, async () => ({ n: 1 }));
          target = r;
          return r;
        };
        const unauth = () => Object.assign(new Error("unauth"), { status: 401, redirecting: true }); // 带「正在跳登录」的标记
        const out = {};
        try {
          { // A：切回 × 陈旧 × 没变——走后台（实参 { background: true }、不盖遮罩、不置 inert、入口不渲染）；落地回 "same"、不重画、state 不动
            tidy();
            const d = defer();
            const r = await armed(() => d.promise);
            const r0 = r.renders, s0 = snap(r);
            age(60000); reshow(); await tick();
            const during = { ...view(), renders: r.renders - r0 };
            d.resolve({ n: 1 }); await tick(); target = null;
            out.A = { arg: r.arg, during, last: r.last, renders: r.renders - r0, stateSame: snap(r) === s0, reads: r.reads };
          }
          { // B：切回 × 陈旧 × 变了——入口不渲染；落地回 true、重画一次、state 并入新结果
            tidy();
            const d = defer();
            const r = await armed(() => d.promise);
            const r0 = r.renders;
            age(60000); reshow(); await tick();
            const during = { refetch: view().refetch, inert: view().inert, renders: r.renders - r0 };
            d.resolve({ n: 2 }); await tick(); target = null;
            out.B = { during, last: r.last, renders: r.renders - r0, n: r.st.n, reads: r.reads };
          }
          { // C：陈旧度的边界——落地后 4.9 秒切回不重验、再过 0.2 秒重验（没变 → "same"）；刚重验过的那一次也算落定——紧接着再切回不重验（登记助手照样调加载函数、入口没放行回 false）
            tidy();
            const r = await armed(async () => ({ n: 1 }));
            age(4900); reshow(); await tick(); await tick();
            const at4900 = r.reads;
            age(200); reshow(); await tick(); await tick();
            const at5100 = { reads: r.reads, last: r.last };
            reshow(); await tick(); await tick();
            out.C = { at4900, at5100, reads: r.reads, last: r.last };
            target = null;
          }
          { // D：可见门——离开（到 hidden）不重验；页面不可见时网络恢复不重验
            tidy();
            const r = await armed(async () => ({ n: 1 }));
            age(60000);
            reshow("hidden"); await tick(); await tick();
            const hidden = r.reads;
            online("hidden"); await tick(); await tick();
            out.D = { hidden, reads: r.reads };
            target = null;
          }
          { // E：网络恢复——落地未到陈旧度不重验；陈旧之后重验一遍（走后台、数据没变不重画）
            tidy();
            const d = defer();
            const r = await armed(() => d.promise);
            const r0 = r.renders, s0 = snap(r);
            online(); await tick(); await tick();
            const fresh = r.reads;
            age(60000); online(); await tick();
            const during = { ...view(), renders: r.renders - r0 };
            d.resolve({ n: 1 }); await tick(); target = null;
            out.E = { fresh, during, last: r.last, renders: r.renders - r0, stateSame: snap(r) === s0, reads: r.reads };
          }
          { // H：在途去重——切回起的那次重验在途时，紧随其后的恢复、再一次切回与网络恢复都不另起（读恰一次）；它落定之后恢复照旧重验
            tidy();
            const d = defer();
            const r = await armed(() => d.promise);
            age(60000); reshow(); await tick();
            const first = r.reads;
            restore(); await tick(); reshow(); await tick(); online(); await tick();
            const during = r.reads;
            d.resolve({ n: 1 }); await tick();
            const landed = { reads: r.reads, last: r.last, n: r.st.n };
            restore(); await tick(); await tick();
            out.H = { first, during, landed, after: r.reads };
            target = null;
          }
          { // I：用户发起的重取在途时切回——不另起、不顶掉：在途的那次照旧盖着遮罩并落地
            tidy();
            const r = rig();
            const d = defer();
            r.run = () => { r.reads += 1; return d.promise; };
            await load(r.st, r.render, async () => ({ n: 1 }));
            target = r;
            const fg = load(r.st, r.render, () => r.run());
            const fgDuring = { ...view() };
            age(60000); reshow(); await tick(); await tick();
            const during = { ...view(), reads: r.reads };
            d.resolve({ n: 5 });
            out.I = { fgDuring, during, landed: await fg, n: r.st.n, after: view(), reads: r.reads };
            target = null;
          }
          { // J：首载在途时切回——不另起
            tidy();
            const r = rig();
            const d = defer();
            r.run = () => { r.reads += 1; return d.promise; };
            target = r;
            const first = load(r.st, r.render, () => r.run());
            age(60000); reshow(); await tick(); await tick();
            const during = r.reads;
            d.resolve({ n: 1 });
            out.J = { during, landed: await first, loaded: r.st.loaded === true, reads: r.reads };
            target = null;
          }
          { // K：没成功加载过的页面——首载失败；紧接着切回就照首载分支重跑（置 loading、入口渲染、不盖遮罩）、成功落地；落地之后紧接着再切回：数据新，不重验
            // （reads 数的是全部取数：首载失败那一次 1、重跑那一次 1、第二次切回没放行不再发）
            tidy();
            const r = rig();
            r.run = async () => { r.reads += 1; throw new Error("boom"); };
            r.last = await load(r.st, r.render, () => r.run());
            const failed = { last: r.last, loadError: r.st.loadError?.message ?? null, loaded: r.st.loaded === true, renders: r.renders };
            target = r;
            const d = defer();
            r.run = () => { r.reads += 1; return d.promise; };
            reshow(); await tick();
            const during = { ...view(), loading: r.st.loading === true, renders: r.renders - failed.renders, arg: r.arg };
            d.resolve({ n: 1 }); await tick();
            const landed = { last: r.last, loaded: r.st.loaded === true, n: r.st.n, reads: r.reads }; // 第二次切回没放行时回调照样把 false 记进 last：落地那一刻的读数先存下来
            reshow(); await tick(); await tick(); target = null;
            out.K = { failed, during, landed, fresh: r.reads, after: r.last };
          }
          { // M：软票被拒之后紧跟恢复票——陈旧度不够被拒的：恢复照旧重验（读恰一次、落地）
            tidy();
            const r = await armed(async () => ({ n: 1 }));
            reshow(); await tick(); await tick(); // 刚落地：被拒
            const refused = r.reads;
            restore(); await tick(); await tick();
            out.M = { refused, reads: r.reads, last: r.last };
            target = null;
          }
          { // N：软票被拒之后紧跟恢复票——取数在途被拒的：恢复照旧顶掉在途的那次（它的 signal 被中止；完成迟到照旧丢弃）并落地
            tidy();
            const r = rig();
            const d = defer();
            r.run = (sig) => { r.reads += 1; r.sigs.push(sig); return d.promise; };
            await load(r.st, r.render, async () => ({ n: 1 }));
            target = r;
            const fg = load(r.st, r.render, (sig) => r.run(sig)); // 用户发起的重取：取数挂着
            const fgDuring = { ...view() };
            age(60000); reshow(); await tick(); await tick();
            const during = { ...view(), reads: r.reads };
            restore(); await tick();
            const bgDuring = { ...view(), reads: r.reads, aborted: r.sigs.map((s) => s?.aborted === true) };
            d.resolve({ n: 5 });
            out.N = { fgDuring, during, bgDuring, landed: await fg, reads: r.reads, n: r.st.n, after: view() };
            target = null;
          }
          { // O：失败不推迟下一次触发——切回起的那次重验失败（合盖睡醒：网络还没好）之后，网络恢复紧接着到：再试一次；再切回也再试；
            // 试成了就落地、横幅收起。三次触发一次都没被挡
            tidy();
            let fail = true;
            const r = await armed(async () => { if (fail) throw new Error("boom"); return { n: 1 }; });
            const r0 = r.renders;
            age(60000); reshow(); await tick(); await tick();
            const first = { reads: r.reads, last: r.last, ...view() };
            online(); await tick(); await tick();
            const second = { reads: r.reads, last: r.last, ...view() };
            fail = false; reshow(); await tick(); await tick();
            out.O = { first, second, third: { reads: r.reads, last: r.last, ...view() }, renders: r.renders - r0, n: r.st.n };
            target = null;
          }
          { // G / U：软票的失败出口——重验失败：回 false、不重画、记下错误、横幅带原因；答正在跳登录的 401：回 false、什么都不动
            tidy();
            const g = await armed(async () => { throw new Error("boom"); });
            const g0 = g.renders;
            age(60000); reshow(); await tick(); await tick(); target = null;
            out.G = { last: g.last, renders: g.renders - g0, n: g.st.n, loadError: g.st.loadError?.message ?? null, ...view(), reads: g.reads };
            tidy();
            const u = await armed(async () => { throw unauth(); });
            const u0 = u.renders, s0 = snap(u);
            age(60000); reshow(); await tick(); await tick(); target = null;
            out.U = { last: u.last, renders: u.renders - u0, stateSame: snap(u) === s0, n: u.st.n, ...view(), reads: u.reads };
          }
          { // L：加载函数没走到 load——票收回，之后的加载照旧是前台
            tidy();
            const r = rig();
            await load(r.st, r.render, async () => ({ n: 1 }));
            target = { skip: true };
            age(60000); reshow(); await tick(); await tick(); target = null;
            const d = defer();
            const p = load(r.st, r.render, () => d.promise);
            const during = { ...view() };
            d.resolve({ n: 1 });
            out.L = { last: await p, during, after: view() };
          }
          tidy();
        } finally {
          Date.now = real;
        }
        return out;
      }).catch((e) => ({ error: String(e).slice(0, 300) }));
      // 修前矩阵里没有这些键——断言条件全用严格比较与可选链，「缺键」只能红、不会抛
      const A = vMatrix.A ?? {}, B = vMatrix.B ?? {}, C = vMatrix.C ?? {}, D = vMatrix.D ?? {}, E = vMatrix.E ?? {}, H = vMatrix.H ?? {};
      const I = vMatrix.I ?? {}, J = vMatrix.J ?? {}, K = vMatrix.K ?? {}, G = vMatrix.G ?? {}, U = vMatrix.U ?? {}, L = vMatrix.L ?? {};
      const M = vMatrix.M ?? {}, N = vMatrix.N ?? {}, O = vMatrix.O ?? {};
      check("加载助手·切回本页：落地够久之后切回——走后台（实参 { background: true }、不盖遮罩、不置 inert、入口不渲染），数据没变回 \"same\"、不重画、state 不动；数据变了落地回 true、重画一次、state 并入新结果",
        wReady && A.arg === '{"background":true}' && A.reads === 1 && A.during?.refetch === false && A.during?.busy === null && A.during?.inert === false
          && A.during?.renders === 0 && A.during?.banner === "none" && A.last === "same" && A.renders === 0 && A.stateSame === true
          && B.reads === 1 && B.during?.refetch === false && B.during?.inert === false && B.during?.renders === 0 && B.last === true && B.renders === 1 && B.n === 2,
        JSON.stringify(vMatrix));
      check("加载助手·陈旧度：落地后 4.9 秒切回不重验、5.1 秒重验；刚重验过的那一次也算落定——紧接着再切回不重验",
        wReady && C.at4900 === 0 && C.at5100?.reads === 1 && C.at5100?.last === "same" && C.reads === 1 && C.last === false,
        JSON.stringify(vMatrix));
      check("加载助手·可见门：离开（visibilitychange 到 hidden）不重验；页面不可见时网络恢复不重验",
        wReady && D.hidden === 0 && D.reads === 0,
        JSON.stringify(vMatrix));
      check("加载助手·网络恢复：落地未到陈旧度不重验；陈旧之后重验一遍（走后台、数据没变不重画）",
        wReady && E.fresh === 0 && E.reads === 1 && E.during?.refetch === false && E.during?.inert === false && E.during?.renders === 0
          && E.last === "same" && E.renders === 0 && E.stateSame === true,
        JSON.stringify(vMatrix));
      check("加载助手·在途去重：切回起的那次重验在途时，紧随其后的恢复与再一次切回都不另起（读恰一次）；它落定之后恢复照旧重验",
        wReady && H.first === 1 && H.during === 1 && H.landed?.reads === 1 && H.landed?.last === "same" && H.landed?.n === 1 && H.after === 2,
        JSON.stringify(vMatrix));
      check("加载助手·切回不顶掉在途的加载：用户发起的重取在途时切回——不另起、在途的那次照旧盖着遮罩并落地；首载在途时切回——不另起",
        wReady && I.fgDuring?.refetch === true && I.fgDuring?.inert === true && I.during?.reads === 1 && I.during?.refetch === true && I.during?.inert === true
          && I.landed === true && I.n === 5 && I.after?.refetch === false && I.reads === 1
          && J.during === 1 && J.landed === true && J.loaded === true && J.reads === 1,
        JSON.stringify(vMatrix));
      check("加载助手·没成功加载过的页面：首载失败之后紧接着切回，照首载分支重跑一遍（置 loading、入口渲染、不盖遮罩），加载函数收到的实参是 { background: true }；成功落地——落地之后紧接着再切回：数据新，不重验",
        wReady && K.failed?.last === false && K.failed?.loadError === "boom" && K.failed?.loaded === false && K.during?.loading === true
          && K.during?.renders === 1 && K.during?.refetch === false && K.during?.inert === false && K.during?.arg === '{"background":true}'
          && K.landed?.last === true && K.landed?.loaded === true && K.landed?.n === 1 && K.landed?.reads === 2 && K.fresh === 2 && K.after === false,
        JSON.stringify(vMatrix));
      check("加载助手·被拒的软票之后紧跟恢复票：陈旧度不够被拒的——恢复照旧重验（读恰一次、落地）；取数在途被拒的——恢复照旧顶掉在途的那次（它的 signal 被中止、完成迟到照旧丢弃）并落地",
        wReady && M.refused === 0 && M.reads === 1 && M.last === "same"
          && N.fgDuring?.refetch === true && N.during?.reads === 1 && N.during?.refetch === true && N.bgDuring?.reads === 2 && N.bgDuring?.refetch === false
          && N.bgDuring?.aborted?.[0] === true && N.bgDuring?.aborted?.[1] === false
          && N.landed === false && N.reads === 2 && N.n === 5 && N.after?.refetch === false,
        JSON.stringify({ M, N }));
      check("加载助手·失败不推迟下一次触发：切回起的重验失败之后，网络恢复紧接着到——再试一次；再切回也再试；试成了就落地、横幅收起",
        wReady && O.first?.reads === 1 && O.first?.last === false && O.first?.banner === "flex" && O.first?.bannerText === "boom" && O.first?.refetch === false
          && O.second?.reads === 2 && O.second?.last === false && O.second?.banner === "flex" && O.third?.reads === 3 && O.third?.last === "same"
          && O.third?.banner === "none" && O.third?.refetch === false && O.renders === 0 && O.n === 1,
        JSON.stringify(O));
      check("加载助手·软票的失败出口：重验失败——回 false、不重画、记下错误、横幅带原因；答 401——回 false、什么都不动；加载函数没走到 load——票收回，之后的加载照旧是前台",
        wReady && G.reads === 1 && G.last === false && G.renders === 0 && G.n === 1 && G.loadError === "boom" && G.banner === "flex" && G.bannerText === "boom"
          && U.reads === 1 && U.last === false && U.renders === 0 && U.n === 1 && U.stateSame === true && U.banner === "none"
          && L.last === true && L.during?.refetch === true && L.during?.inert === true && L.after?.refetch === false,
        JSON.stringify(vMatrix));
      await wpage.context().close();

      // 页面级一条：切回重验在途时提交筛选（用户发起的重取）——被顶掉的那次后台读由客户端中止：恰一次预期的 requestfailed
      // （ERR_ABORTED，登记了「预期中止」不入报错袋）、没有别的失败读；新读落定、页面落的是新读的结果（桩在真实应答上改一行标题）。
      // 修前被顶掉的那次照旧跑完、靠序号丢弃——没有 requestfailed
      const apage = await newPage(browser, "visible-abort");
      await apage.goto(base + (await codeLoginUrl("root")));
      await apage.waitForSelector(".lt-sider nav");
      await apage.goto(base + "/app/memories");
      const aReady = await lvLoaded(apage);
      await drain(apage);
      const aBefore = await lv(apage);
      const AGET = /\/api\/memories\?/;
      const MARK = "新读落地探针";
      const aReads = []; // 每条主读：第一条扣住（不应答，等页面中止它）、第二条取真实应答改首行标题后应答
      const aStub = async (route) => {
        if (route.request().method() !== "GET") return route.continue();
        aReads.push(route.request().url());
        if (aReads.length === 1) return;
        const resp = await route.fetch();
        const body = await resp.json();
        const rows = Array.isArray(body) ? body : (body.items ?? []); // 记忆清单的应答体是数组
        const markedRows = rows.map((m, i) => (i === 0 ? { ...m, title: MARK } : m));
        // 应答头沿用真实应答（x-total-count 等），只摘掉体长度与压缩——正文改过了
        const headers = { ...resp.headers() };
        delete headers["content-length"];
        delete headers["content-encoding"];
        await route.fulfill({ status: resp.status(), contentType: "application/json", headers, body: JSON.stringify(Array.isArray(body) ? markedRows : { ...body, items: markedRows }) });
      };
      await apage.route(AGET, aStub);
      const fails = [];
      apage.on("requestfailed", (r) => fails.push(`${new URL(r.url()).pathname} ${r.failure()?.errorText ?? ""}`));
      allowAbort.add("/api/memories");
      await age(apage, 60000);
      await reshow(apage); // 切回：后台重验起读——被扣住
      const aHeld = await until(() => aReads.length === 1, 4000);
      const heldUrl = aReads[0] ?? "";
      await apage.selectOption("#filter-form select[name='status']", "pending");
      await apage.evaluate(() => { document.querySelector("#filter-form").requestSubmit(); }); // 提交筛选：起新加载、中止被顶掉的那次
      const aborted = await until(() => fails.length >= 1, 4000);
      const aBoth = await until(() => aReads.length >= 2, 4000);
      const settled = await lvQuiet(apage);
      await drain(apage);
      await sleep(300); // 被中止的那次若还有迟到的收尾，落进读数
      const after = await lv(apage);
      const marked = await apage.evaluate((s) => document.querySelector("#page-body")?.innerText.includes(s) ?? false, MARK);
      const urlStatus = new URL(apage.url()).searchParams.get("status");
      await apage.unroute(AGET, aStub);
      allowAbort.delete("/api/memories");
      check("加载助手·被顶掉的加载中止旧读（页面级）：切回重验在途时提交筛选——旧读被中止（恰一次预期的 requestfailed、没有别的失败读），新读落定、页面落的是新读的结果",
        aReady && aBefore.rows > 0 && aHeld && aborted && aBoth && settled
          && fails.length === 1 && fails[0] === "/api/memories net::ERR_ABORTED"
          && aReads.length === 2 && !/[?&]status=/.test(heldUrl) && /[?&]status=pending(&|$)/.test(aReads[1])
          && marked && urlStatus === "pending" && after.rows > 0 && after.skeleton === 0 && after.spinmask === 0 && !after.refetch && after.banner === "none",
        JSON.stringify({ aReady, before: brief(aBefore), aHeld, aborted, aBoth, settled, fails, reads: aReads, marked, urlStatus, after: brief(after), bannerText: after.bannerText }));
      await apage.context().close();
    });

    // K3 页面级：草稿让路（检索页的查询框里打着字）、模态框里的输入不算草稿（挂在 body 下）、数据变了落地重画、重验失败画面不动、
    // 首次加载失败的页面自愈。切回 / 网络恢复用合成事件、陈旧度用拨时钟（夹具见上）；草稿走 fill（发的是可信事件）
    await scene("visible-others", [], async () => {
      // 检索页：查询框里打着字（没提交）→ 切回、网络恢复都不重验，打进去的字还在；提交之后（查询框随重画换掉）切回照常重验
      const qpage = await newPage(browser, "visible-draft");
      await qpage.goto(base + (await codeLoginUrl("root")));
      await qpage.waitForSelector(".lt-sider nav");
      await qpage.goto(base + `/app/search?q=${encodeURIComponent("列表页")}`);
      const qReady = await lvLoaded(qpage);
      await drain(qpage);
      const QGET = /\/api\/search\?/;
      const qgets = countGets(qpage, QGET);
      const q0 = qgets.n;
      await qpage.fill("#q", "没提交的草稿词");
      const afterFill = qgets.n - q0; // 打字不发读
      await age(qpage, 60000);
      await reshow(qpage);
      await until(() => qgets.n > q0, 600);
      const afterReshow = qgets.n - q0;
      await backOnline(qpage);
      await until(() => qgets.n > q0, 600);
      const afterOnline = qgets.n - q0;
      const draftAfter = await qpage.evaluate(() => document.querySelector("#q")?.value ?? null);
      await qpage.press("#q", "Enter"); // 提交：用户发起的重取，落地整块重画（查询框换成新元素）
      const submitted = await until(() => qgets.n >= q0 + 1);
      await drain(qpage);
      await age(qpage, 60000);
      await reshow(qpage);
      const relanded = await until(() => qgets.n >= q0 + 2, 4000);
      await drain(qpage);
      const qv = await lv(qpage);
      qgets.off();
      check("切回本页时让路：检索页的查询框里打着字——切回与网络恢复都不重验（主读不增）、打进去的字还在；提交之后（控件随重画换掉）切回照常重验",
        qReady && afterFill === 0 && afterReshow === 0 && afterOnline === 0 && draftAfter === "没提交的草稿词" && submitted && relanded
          && qgets.n - q0 === 2 && !qv.refetch && !qv.inert && qv.banner === "none",
        JSON.stringify({ qReady, afterFill, afterReshow, afterOnline, draftAfter, submitted, relanded, gets: qgets.n - q0, ...qv }));
      await qpage.context().close();

      // 记忆列表页（en 界面——选项文案是 ASCII）：下拉框经真实键盘改选（type-ahead：聚焦之后按选项首字母 p → 「Pinned only」）→ 切回、网络恢复
      // 都不重验，选中的值还在；提交筛选之后（控件随重画换掉）切回照常重验。Playwright 的 selectOption 发的是合成事件（isTrusted=false）、
      // 方向键在这个无头环境里只开菜单不改值——两条都造不出草稿；按选项首字母这一条改选且 change 事件可信
      const spage = await newPage(browser, "visible-select");
      await spage.context().addCookies([{ name: "lt-lang", value: "en", url: base }]);
      await spage.goto(base + (await codeLoginUrl("root")));
      await spage.waitForSelector(".lt-sider nav");
      await spage.goto(base + "/app/memories");
      const sReady = await lvLoaded(spage);
      await drain(spage);
      const SSEL = "#filter-form select[name='pinned']";
      const sgets = countGets(spage, /\/api\/memories\?/);
      const s0 = sgets.n;
      await spage.focus(SSEL);
      await spage.keyboard.press("KeyP");
      const selAfterKey = await spage.evaluate((s) => document.querySelector(s)?.value ?? null, SSEL);
      const sAfterKey = sgets.n - s0; // 改选不发读
      await age(spage, 60000);
      await reshow(spage);
      await until(() => sgets.n > s0, 600);
      const sAfterReshow = sgets.n - s0;
      await backOnline(spage);
      await until(() => sgets.n > s0, 600);
      const sAfterOnline = sgets.n - s0;
      const selAfter = await spage.evaluate((s) => document.querySelector(s)?.value ?? null, SSEL);
      await spage.click("#filter-form button[type='submit']"); // 提交筛选：用户发起的重取，落地整块重画（下拉框换成新元素）
      const sSubmitted = await until(() => sgets.n >= s0 + 1, 4000);
      await drain(spage);
      const selAfterSubmit = await spage.evaluate((s) => document.querySelector(s)?.value ?? null, SSEL);
      await age(spage, 60000);
      await reshow(spage);
      const sRelanded = await until(() => sgets.n >= s0 + 2, 4000);
      await drain(spage);
      const sv = await lv(spage);
      sgets.off();
      check("切回本页时让路：下拉框经真实键盘改选——切回与网络恢复都不重验（主读不增）、选中的值还在；提交之后（控件随重画换掉）切回照常重验",
        sReady && selAfterKey === "1" && sAfterKey === 0 && sAfterReshow === 0 && sAfterOnline === 0 && selAfter === "1"
          && sSubmitted && selAfterSubmit === "1" && sRelanded && sgets.n - s0 === 2 && !sv.refetch && !sv.inert && sv.skeleton === 0 && sv.banner === "none",
        JSON.stringify({ sReady, selAfterKey, afterKey: sAfterKey, afterReshow: sAfterReshow, afterOnline: sAfterOnline, selAfter, submitted: sSubmitted, selAfterSubmit, relanded: sRelanded, gets: sgets.n - s0, ...sv }));
      await spage.context().close();

      // Webhook 页：新建模态框（挂在 body 下、在页面主体之外）里打着字 → 切回：清单照常重验一遍，模态框与打进去的字都还在
      const hpage = await newPage(browser, "visible-modal");
      await hpage.goto(base + (await codeLoginUrl("root")));
      await hpage.waitForSelector(".lt-sider nav");
      await hpage.goto(base + "/app/webhooks");
      const hReady = await lvLoaded(hpage);
      await drain(hpage);
      const HGET = /\/api\/webhooks(\?|$)/;
      const hgets = countGets(hpage, HGET);
      const h0 = hgets.n;
      await hpage.click("#btn-new");
      const MURL = "dialog[open] input[name='url']";
      const modalOpened = await hpage.waitForSelector(MURL, { timeout: 5000 }).then(() => true, () => false);
      await hpage.fill(MURL, "https://example.test/hook-draft");
      await age(hpage, 60000);
      await reshow(hpage);
      const hRelanded = await until(() => hgets.n >= h0 + 1, 4000);
      await drain(hpage);
      const modal = await hpage.evaluate((s) => ({ open: !!document.querySelector("dialog[open]"), value: document.querySelector(s)?.value ?? null }), MURL);
      const hv = await lv(hpage);
      hgets.off();
      check("切回本页时重验：模态框里打着字不算草稿——Webhook 页打开新建模态框、在里面打字之后切回：清单重验一遍（主读恰多发一次），模态框还在、打进去的字还在",
        hReady && modalOpened && hRelanded && hgets.n - h0 === 1 && modal.open && modal.value === "https://example.test/hook-draft"
          && !hv.refetch && !hv.inert && hv.banner === "none",
        JSON.stringify({ hReady, modalOpened, hRelanded, again: hgets.n - h0, modal, ...hv }));
      await hpage.context().close();

      // 记忆列表页：① 服务端的数据变了 → 切回：落地重画（列表带上新的一条、首行上的标记不在了）；② 重验答 500：旧行留屏、
      // 原因进横幅、没有遮罩；紧接着网络恢复就再试一次
      const cpage = await newPage(browser, "visible-changed");
      await cpage.goto(base + (await codeLoginUrl("root")));
      await cpage.waitForSelector(".lt-sider nav");
      await cpage.goto(base + "/app/memories");
      const MGET = /\/api\/memories\?/;
      const ROW1 = "#page-body table tbody tr";
      const cReady = await lvLoaded(cpage);
      await drain(cpage);
      const cgets = countGets(cpage, MGET);
      const c0 = cgets.n;
      const rowMarked = await markEl(cpage, ROW1);
      const TITLE = "切回时重验 · 服务端新写的一条";
      const made = await mk(TITLE);
      await age(cpage, 60000);
      await reshow(cpage);
      const cRelanded = await until(() => cgets.n >= c0 + 1, 4000);
      await drain(cpage);
      const cv = await lv(cpage);
      const hasNew = await cpage.evaluate((s) => document.querySelector("#page-body")?.innerText.includes(s) ?? false, TITLE);
      const rowKept = await marked(cpage, ROW1);
      check("切回本页时重验：服务端的数据变了——落地重画：列表带上新的一条、离开前打在首行上的标记不在了、没有遮罩",
        cReady && rowMarked && cRelanded && cgets.n - c0 === 1 && hasNew && !rowKept && !cv.refetch && !cv.inert && cv.busy === null
          && cv.banner === "none" && cv.skeleton === 0,
        JSON.stringify({ cReady, rowMarked, made: !!made, cRelanded, again: cgets.n - c0, hasNew, rowKept, ...cv }));
      const c1 = cgets.n;
      await markEl(cpage, ROW1);
      allow4xx.add("/api/memories"); // 故意触发的 500 不计入「无 4xx-5xx」；撤白名单之前先 drain，免得晚到的应答被记下
      const undoFail = await failNext(cpage, MGET, 500, "重验失败探针");
      await age(cpage, 60000);
      await reshow(cpage);
      const failSeen = await waitBanner(cpage, "重验失败探针");
      await drain(cpage);
      await undoFail();
      allow4xx.delete("/api/memories");
      const fv = await lv(cpage);
      const rowStayed = await marked(cpage, ROW1);
      const c2 = cgets.n;
      await backOnline(cpage); // 紧接着网络恢复：失败不推迟下一次触发——再试一次
      const retried = await until(() => cgets.n >= c2 + 1, 4000);
      await drain(cpage);
      const rowStayed2 = await marked(cpage, ROW1);
      const v2 = await lv(cpage);
      cgets.off();
      check("切回本页时重验失败：旧行留屏（标记还在）、画面不动、原因进横幅、没有遮罩；网络恢复紧接着到就再试一次——没变不重画、横幅收起",
        failSeen && c2 - c1 === 1 && retried && cgets.n - c2 === 1 && rowStayed && fv.rows === cv.rows && !fv.refetch && !fv.inert && fv.busy === null
          && fv.banner === "flex" && fv.bannerText === "HTTP 500 重验失败探针" && rowStayed2 && v2.rows === cv.rows && !v2.refetch && v2.banner === "none",
        JSON.stringify({ failSeen, again: c2 - c1, retried, gets: cgets.n - c2, rowStayed, rowStayed2, failed: fv, retriedView: v2 }));
      await cpage.context().close();

      // 记忆列表页：首次加载答 500 → 失败空态留在屏上；撤掉改写之后——紧接着切回就重试（失败不推迟下一次触发）：清单读恰多发一次、行出来了
      const fpage = await newPage(browser, "visible-retry");
      await fpage.goto(base + (await codeLoginUrl("root")));
      await fpage.waitForSelector(".lt-sider nav");
      allow4xx.add("/api/memories"); // 同上：故意触发的首载 500
      const undoBoot = await failGets(fpage, MGET, 500, "首载失败探针");
      await fpage.goto(base + "/app/memories");
      const bootFailed = await waitBanner(fpage, "首载失败探针");
      const f0v = await lv(fpage);
      await drain(fpage);
      await undoBoot();
      allow4xx.delete("/api/memories");
      const fgets = countGets(fpage, MGET);
      const f0 = fgets.n;
      await reshow(fpage); // 紧接着切回：失败不推迟下一次触发——重试
      const healed = await until(() => fgets.n >= f0 + 1, 4000);
      await lvLoaded(fpage);
      await drain(fpage);
      const hv2 = await lv(fpage);
      fgets.off();
      check("切回本页时重验：首次加载失败的页面自愈——失败空态留在屏上（带「重试」按钮，文案以「加载失败」起头）；紧接着切回就重试：清单读恰多发一次、行出来了、横幅收起、没有骨架",
        bootFailed && /^加载失败/.test(f0v.empty ?? "") && f0v.skeleton === 0 && healed && fgets.n - f0 === 1 && hv2.rows > 0
          && hv2.empty === null && hv2.skeleton === 0 && hv2.spinmask === 0 && hv2.banner === "none" && !hv2.refetch,
        JSON.stringify({ bootFailed, first: f0v, healed, gets: fgets.n - f0, ...hv2 }));
      await fpage.context().close();
    });

    await lpage.context().close();
  });

  // ---- 共用加载助手的重取行为：重取不画骨架 / 行读答 401 跳转前画面不动 / 助手的时序矩阵 ----
  // 放在存量流程之前：实现回退时存量流程会先超时中止（遮罩留下点不到按钮、重读之后的新状态出不来），
  // 放在后面就跑不到。段内的等待都是软等待——条件不成立落在断言上，不让套件异常中止
  await scene("detail-reload", [], async () => {
    const dpage = await newPage(browser, "detail-reload");
    await dpage.goto(base + (await codeLoginUrl("root")));
    await dpage.waitForSelector(".lt-sider nav");
    const openDetail = async (rid) => {
      await dpage.goto(base + `/app/memories/detail?id=${rid}`);
      await dpage.waitForSelector("#page-body .actions-row");
    };
    // 软等待：限时内成立 → true，超时 → false（不抛）
    const eventually = (fn, arg, ms = 15000) =>
      dpage.waitForFunction(fn, arg, { timeout: ms }).then(() => true, () => false);
    // 画面读数：重取遮罩与转圈（内容区里的 sticky 真元素，显示着且在转）、行在不在、骨架、空态、横幅
    const refetchView = () => dpage.evaluate(() => {
      const body = document.querySelector("#page-body");
      const spinEl = document.querySelector(".lt-refetch-spin .lt-spin");
      return {
        refetch: body.classList.contains("lt-refetch"),
        busy: body.getAttribute("aria-busy"),
        spin: spinEl && spinEl.getClientRects().length > 0 ? getComputedStyle(spinEl).animationName : "none",
        row: !!document.querySelector("#page-body .actions-row #btn-edit"),
        skeleton: document.querySelectorAll("#page-body .skeleton").length,
        empty: document.querySelector("#page-body > .lt-empty")?.textContent?.trim() ?? null,
        banner: document.querySelector("#lt-alert")?.style.display ?? "",
        bannerText: document.querySelector("#lt-alert [data-text]")?.textContent ?? "",
        // 置顶按钮中心的命中落在谁身上（el = id 或首个 class 或标签名，cursor = 它上面的光标）：遮罩期间页面主体带 inert，命中不在
        // 页面主体里——穿到它的父级（内容区 .lt-content），光标是忙碌光标；没有遮罩时命中的是按钮自己；按钮不在时 null
        hit: (() => {
          const b = document.querySelector("#page-body .actions-row #btn-pin");
          if (!b) return null;
          const r = b.getBoundingClientRect();
          const el = document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2);
          return el ? { el: el.id || el.className.split(" ")[0] || el.tagName, cursor: getComputedStyle(el).cursor } : null;
        })(),
      };
    });
    await dpage.addInitScript(snapScript()); // 卸载前的画面快照：段内注册一次，之后的每个导航都带

    // 重取不画骨架：置顶开关触发一次重读，行读被扣住——取数期间旧行留在屏上（不是骨架），页面主体带重取的
    // 遮罩与转圈（lt-refetch + aria-busy）、没有空态与横幅，页面主体挡住指针——置顶按钮中心的命中不在页面主体里、穿到它的父级（内容区 .lt-content）上
    // （光标是 progress；没有遮罩时命中的是按钮自己）；放行之后遮罩撤掉、置顶标注跟到页面上
    const rkRow = await mk("重取不画骨架 · 页面仍有旧行");
    const rkPath = `/api/memories/${rkRow}`;
    await openDetail(rkRow);
    const rkHold = await holdNext(dpage, rkPath);
    await dpage.click("#page-body .actions-row #btn-pin");
    const rkHeld = await until(() => rkHold.gate.held);
    const rkDuring = await refetchView();
    rkHold.gate.release();
    const rkSettled = await eventually(() => {
      const b = document.querySelector("#page-body");
      return !!b && !b.classList.contains("lt-refetch") && ((b.querySelector(".actions-row #btn-pin")?.textContent ?? "").includes("取消"));
    }, null, 8000);
    await drain(dpage);
    const rkAfter = await refetchView();
    await rkHold.undo();
    const rkPin = (await api(rkPath)).json.pinned;
    check("详情页重取：取数期间旧行留在屏上——不是骨架，页面主体带重取遮罩与转圈（lt-refetch + aria-busy），没有空态与横幅，指针进不来（命中穿到内容区、光标是 progress）",
      rkHeld && rkDuring.row && rkDuring.skeleton === 0 && rkDuring.refetch && rkDuring.busy === "true"
        && rkDuring.spin === "antspin" && rkDuring.empty === null && rkDuring.banner === "none"
      && rkDuring.hit?.el === "lt-content" && rkDuring.hit?.cursor === "progress",
      JSON.stringify({ held: rkHeld, ...rkDuring }));
    check("详情页重取：取数落定之后遮罩撤掉、置顶标注跟到页面上",
      rkSettled && !rkAfter.refetch && rkAfter.busy === null && rkAfter.row && rkAfter.skeleton === 0 && rkPin === true,
      JSON.stringify({ settled: rkSettled, pinned: rkPin, ...rkAfter }));
    await api(rkPath, { method: "PATCH", body: JSON.stringify({ pinned: false }) });

    // 重读之后版本对比收起：展开一行版本对比，置顶开关触发重读——扣住期间旧行在、对比已收起（重读一开始就重渲染，
    // 不等落定）；落地之后仍收起，版本行还在、可以再点开。上面的流程置顶过一次，这一条的版本链自此有一行
    await openDetail(rkRow);
    const d1Btn = await dpage.waitForSelector("#page-body [data-diff]", { timeout: 8000 }).then(() => true, () => false);
    if (d1Btn) await dpage.click("#page-body [data-diff]");
    const d1Open = await dpage.evaluate(() => document.querySelectorAll("#page-body tr.diff-row").length);
    const d1Hold = await holdNext(dpage, `${rkPath}/versions`);
    await dpage.click("#page-body .actions-row #btn-pin");
    const d1Held = await until(() => d1Hold.gate.held);
    const d1During = await refetchView();
    const d1DuringDiff = await dpage.evaluate(() => document.querySelectorAll("#page-body tr.diff-row").length);
    d1Hold.gate.release();
    const d1Settled = await eventually(() => {
      const b = document.querySelector("#page-body");
      return !!b && !b.classList.contains("lt-refetch") && !!b.querySelector(".actions-row #btn-edit");
    }, null, 8000);
    await drain(dpage);
    const d1After = await dpage.evaluate(() => ({
      diff: document.querySelectorAll("#page-body tr.diff-row").length,
      buttons: document.querySelectorAll("#page-body [data-diff]").length,
    }));
    await d1Hold.undo();
    await api(rkPath, { method: "PATCH", body: JSON.stringify({ pinned: false }) });
    check("详情页重读之后版本对比收起：扣住期间旧行在、对比已收起；落地之后仍收起（版本行还在，可以再点开）",
      d1Btn && d1Open > 0 && d1Held && d1During.row && d1During.skeleton === 0 && d1During.refetch
        && d1Settled && d1DuringDiff === 0 && d1After.diff === 0 && d1After.buttons > 0,
      JSON.stringify({ btn: d1Btn, open: d1Open, held: d1Held, row: d1During.row, skeleton: d1During.skeleton,
        refetch: d1During.refetch, during: d1DuringDiff, settled: d1Settled, ...d1After }));

    // 行读答 401（首次加载）：api() 已在跳登录——跳转之前画面与横幅都不动（骨架还在，不出空态「加载失败」、
    // 不出横幅「未登录」）；随后落到登录页。画面取自卸载前的快照
    const raFirst = await mk("401 · 首次加载");
    const raFirstPath = `/api/memories/${raFirst}`;
    allow4xx.add(raFirstPath);
    const raRun1 = await through401(dpage, raFirstPath, () => dpage.goto(base + `/app/memories/detail?id=${raFirst}`));
    allow4xx.delete(raFirstPath);
    check("详情页首次加载行读答 401：跳转之前的画面不出「加载失败」也不出横幅（骨架留着）；随后落到登录页",
      raRun1.landed && !!raRun1.snap && raRun1.snap.path === "/app/memories/detail"
        && raRun1.snap.skeleton > 0 && raRun1.snap.empty === null && raRun1.snap.banner === "none",
      JSON.stringify(raRun1));

    // 行读答 401（重取）：有旧行，置顶开关触发重读、行读答 401——跳转之前旧行留在屏上（带重取遮罩），不出空态、
    // 不出横幅；随后落到登录页。服务端那一次置顶已经落下，收尾复位
    const raAgain = await mk("401 · 重取");
    const raAgainPath = `/api/memories/${raAgain}`;
    await openDetail(raAgain);
    allow4xx.add(raAgainPath);
    const raRun2 = await through401(dpage, raAgainPath, () => dpage.click("#page-body .actions-row #btn-pin"));
    allow4xx.delete(raAgainPath);
    await api(raAgainPath, { method: "PATCH", body: JSON.stringify({ pinned: false }) });
    check("详情页重取行读答 401：跳转之前旧行留在屏上（带重取遮罩）、不出空态、不出横幅；随后落到登录页",
      raRun2.landed && !!raRun2.snap && raRun2.snap.path === "/app/memories/detail"
        && raRun2.snap.row && raRun2.snap.skeleton === 0 && raRun2.snap.empty === null && raRun2.snap.refetch && raRun2.snap.banner === "none",
      JSON.stringify(raRun2));
    // 两条 401 流程之后页面停在登录页上——带着令牌回到应用（下面的时序矩阵接着用这个页面）；快照键顺手清掉
    await dpage.goto(base + (await codeLoginUrl("root")));
    await dpage.waitForSelector(".lt-sider nav");
    await dpage.evaluate(() => sessionStorage.removeItem("__ltUiVerifySnap"));

    // 时序矩阵：真实浏览器里直接 import common.js 的 load——state 与 render 是替身，fn 的完成时刻由测试控制
    // （不靠真实网络与点击的次序）；读的是真实 #page-body 上的重取遮罩与真实横幅。单独嵌一段、与上面的流程
    // 共用这个页面；只借页面主体与横幅两个元素，不碰列表页自己的状态
    {
      const mpage = dpage; // 两条 401 流程之后页面已带着令牌回到应用
      await mpage.goto(base + "/app/memories");
      // 等列表页自己的加载过去（它还画骨架：lt-spinmask）；限时不成立落在断言上，不抛
      const rmReady = await mpage.waitForFunction(() => {
        const b = document.querySelector("#page-body");
        return !!b && !b.querySelector(".lt-spinmask");
      }, null, { timeout: 15000 }).then(() => true, () => false);
      const rmMatrix = await mpage.evaluate(async () => {
        const { load } = await import("/static/js/common.js");
        const body = document.querySelector("#page-body");
        const alert = document.querySelector("#lt-alert");
        const defer = () => {
          let resolve, reject;
          const promise = new Promise((a, b) => { resolve = a; reject = b; });
          return { promise, resolve, reject };
        };
        const fresh = () => {
          const st = { n: 0 };
          let renders = 0;
          return { st, render: () => { renders += 1; }, renders: () => renders };
        };
        const view = () => ({
          refetch: body.classList.contains("lt-refetch"),
          busy: body.getAttribute("aria-busy"),
          banner: alert.style.display,
          bannerText: alert.querySelector("[data-text]")?.textContent ?? "",
        });
        const tidy = () => {
          body.classList.remove("lt-refetch");
          body.removeAttribute("aria-busy");
          alert.style.display = "none";
        };
        const out = {};
        { // E：首次加载置 loading、不加重取遮罩；成功后 loaded；之后的加载是重取——loading 不动，只加类与 aria-busy
          tidy(); // 场景隔离：上一个场景留在真实页面主体上的类与横幅不带进来
          const c = fresh();
          const d1 = defer();
          const p1 = load(c.st, c.render, () => d1.promise);
          const first = { ...view(), loading: c.st.loading };
          d1.resolve({ n: 1 });
          const r1 = await p1;
          const n1 = c.st.n;
          const d2 = defer();
          const p2 = load(c.st, c.render, () => d2.promise);
          const again = { ...view(), loading: c.st.loading };
          d2.resolve({ n: 2 });
          const r2 = await p2;
          out.E = { first, r1, n1, loaded: c.st.loaded === true, again, r2, n: c.st.n, after: view() };
        }
        { // B：两次加载并发、先起的晚到成功——丢弃，state 停在最近那次的结果上
          tidy(); // 场景隔离：上一个场景留在真实页面主体上的类与横幅不带进来
          const c = fresh();
          const d1 = defer();
          const d2 = defer();
          const p1 = load(c.st, c.render, () => d1.promise);
          const p2 = load(c.st, c.render, () => d2.promise);
          d2.resolve({ n: 2 });
          const r2 = await p2;
          const rendersAt2 = c.renders();
          d1.resolve({ n: 1 });
          const r1 = await p1;
          out.B = { r1, r2, n: c.st.n, rendersAfterStale: c.renders() - rendersAt2, ...view() };
        }
        { // C：两次加载并发、先起的晚到失败——丢弃，不写 loadError、不出横幅
          tidy(); // 场景隔离：上一个场景留在真实页面主体上的类与横幅不带进来
          const c = fresh();
          const d1 = defer();
          const d2 = defer();
          const p1 = load(c.st, c.render, () => d1.promise);
          const p2 = load(c.st, c.render, () => d2.promise);
          d2.resolve({ n: 2 });
          const r2 = await p2;
          d1.reject(new Error("stale one"));
          const r1 = await p1;
          out.C = { r1, r2, n: c.st.n, loadError: c.st.loadError?.message ?? null, ...view() };
        }
        { // G：重取失败留旧行——loadError 记下、遮罩撤掉、loading 复位、横幅
          tidy(); // 场景隔离：上一个场景留在真实页面主体上的类与横幅不带进来
          const c = fresh();
          await load(c.st, c.render, async () => ({ n: 1 }));
          const r = await load(c.st, c.render, () => Promise.reject(new Error("boom")));
          out.G = { r, n: c.st.n, loadError: c.st.loadError?.message ?? null, loading: c.st.loading, ...view() };
        }
        { // D：后起的先失败落地（loadError 与横幅是它的），先起的晚到成功——丢弃，不覆盖那次失败
          tidy(); // 场景隔离：上一个场景留在真实页面主体上的类与横幅不带进来
          const c = fresh();
          await load(c.st, c.render, async () => ({ n: 1 }));
          const d1 = defer();
          const d2 = defer();
          const p1 = load(c.st, c.render, () => d1.promise);
          const p2 = load(c.st, c.render, () => d2.promise);
          d2.reject(new Error("late two"));
          const r2 = await p2;
          const landed = { n: c.st.n, loadError: c.st.loadError?.message ?? null, ...view() };
          d1.resolve({ n: 9 });
          const r1 = await p1;
          const after = { n: c.st.n, loadError: c.st.loadError?.message ?? null, ...view() };
          out.D = { r2, r1, landed, after };
        }
        { // F：正在跳登录的 401（带 redirecting）不落地——首次加载停在 loading、重取留着遮罩；都不写 loadError、不出横幅
          tidy(); // 场景隔离：上一个场景留在真实页面主体上的类与横幅不带进来
          const c = fresh();
          const unauth = () => Object.assign(new Error("unauth"), { status: 401, redirecting: true }); // 带「正在跳登录」的标记
          const r1 = await load(c.st, c.render, () => Promise.reject(unauth()));
          const first = { r1, loading: c.st.loading, loaded: c.st.loaded === true, loadError: c.st.loadError?.message ?? null, ...view() };
          const c2 = fresh();
          await load(c2.st, c2.render, async () => ({ n: 1 }));
          const d = defer();
          const p2 = load(c2.st, c2.render, () => d.promise);
          d.reject(unauth());
          const r2 = await p2;
          const again = { r2, n: c2.st.n, loadError: c2.st.loadError?.message ?? null, ...view() };
          out.F = { first, again };
        { // H：答 401 而没有「正在跳登录」的标记（信任态的「无身份」——api() 的 401 分流先探身份面，探出信任态就按普通失败抛）——
          // 按普通失败落地：回 false、记 loadError、出横幅
          tidy();
          const c3 = fresh();
          const r3 = await load(c3.st, c3.render, () => Promise.reject(Object.assign(new Error("unauth without identity"), { status: 401 })));
          out.H = { r3, loadError: c3.st.loadError?.message ?? null, ...view() };
        }
        }
        tidy();
        return out;
      }).catch((e) => ({ error: String(e).slice(0, 300) }));
      // 修前 matrix 里没有这些键——断言条件全用严格比较与可选链，「缺键」只能红、不会抛
      const rmE = rmMatrix.E ?? {}, rmB = rmMatrix.B ?? {}, rmC = rmMatrix.C ?? {}, rmD = rmMatrix.D ?? {}, rmF = rmMatrix.F ?? {}, rmG = rmMatrix.G ?? {}, rmH = rmMatrix.H ?? {};
      check("加载助手：首次加载置 loading、不加重取遮罩；成功后 loaded；之后的加载是重取——loading 不动，只给页面主体加 lt-refetch 与 aria-busy，落定后撤掉",
        rmReady && rmE.first?.loading === true && rmE.first?.refetch === false && rmE.first?.banner === "none"
          && rmE.r1 === true && rmE.n1 === 1 && rmE.loaded === true
          && rmE.again?.loading === false && rmE.again?.refetch === true && rmE.again?.busy === "true"
          && rmE.r2 === true && rmE.n === 2 && rmE.after?.refetch === false && rmE.after?.busy === null,
        JSON.stringify(rmMatrix));
      check("加载助手：两次加载并发、先起的晚到成功——丢弃，state 停在最近那次的结果上",
        rmB.r2 === true && rmB.r1 === false && rmB.n === 2 && rmB.rendersAfterStale === 0 && rmB.refetch === false && rmB.banner === "none",
        JSON.stringify(rmMatrix));
      check("加载助手：两次加载并发、先起的晚到失败——丢弃，不写 loadError、不出横幅",
        rmC.r2 === true && rmC.r1 === false && rmC.n === 2 && rmC.loadError === null && rmC.banner === "none" && rmC.refetch === false,
        JSON.stringify(rmMatrix));
      check("加载助手：后起的先失败落地（loadError 与横幅是它的），先起的晚到成功——丢弃，不覆盖那次失败",
        rmD.r2 === false && rmD.landed?.n === 1 && rmD.landed?.loadError === "late two" && rmD.landed?.banner === "flex"
          && /late two/.test(rmD.landed?.bannerText ?? "") && rmD.landed?.refetch === false
          && rmD.r1 === false && rmD.after?.n === 1 && rmD.after?.loadError === "late two"
          && rmD.after?.banner === "flex" && /late two/.test(rmD.after?.bannerText ?? ""),
        JSON.stringify(rmMatrix));
      check("加载助手：重取失败留旧行——loadError 记下、遮罩撤掉、loading 复位、横幅",
        rmG.r === false && rmG.n === 1 && rmG.loadError === "boom" && rmG.loading === false && rmG.refetch === false
          && rmG.banner === "flex" && /boom/.test(rmG.bannerText ?? ""),
        JSON.stringify(rmMatrix));
      check("加载助手：正在跳登录的 401（带 redirecting）不落地——首次加载停在 loading、重取留着遮罩；都不写 loadError、不出横幅",
        rmF.first?.r1 === false && rmF.first?.loading === true && rmF.first?.loaded === false && rmF.first?.loadError === null
          && rmF.first?.banner === "none" && rmF.first?.refetch === false
          && rmF.again?.r2 === false && rmF.again?.n === 1 && rmF.again?.loadError === null
          && rmF.again?.refetch === true && rmF.again?.banner === "none",
        JSON.stringify(rmMatrix));
      check("加载助手：答 401 而没有「正在跳登录」的标记（信任态的「无身份」）——按普通失败落地：回 false、记 loadError、出横幅",
        rmH.r3 === false && rmH.loadError === "unauth without identity" && rmH.banner === "flex" && /unauth without identity/.test(rmH.bannerText ?? ""),
        JSON.stringify(rmMatrix));

      await drain(mpage);
      await mpage.context().close();
    }
  });

  // ---- B. 超管：侧栏 / 实体页图区 ----
  await scene("super", [], async () => {
    const page = await newPage(browser, "super");
    await page.goto(base + (await codeLoginUrl("root")));
    await page.waitForSelector(".lt-sider nav");
    check("?code= 换 cookie 后落静态工作台", page.url().startsWith(base + "/app/search"), page.url());
    await sleep(300);
    const hrefs = await page.$$eval(".lt-sider nav a", (as) => as.map((a) => a.getAttribute("href")));
    check("侧栏含 /app/export", hrefs.includes("/app/export"), hrefs.join(" "));
    check("侧栏无记忆图谱入口", !hrefs.includes("/app/graph"), hrefs.join(" "));
    check(
      "侧栏无已退役 Rust 页入口",
      !hrefs.some((h) => h === "/graph" || h === "/graph/entities" || h === "/ui/export"),
    );
    // 侧栏分组标题：sider 恒为深色底，两个主题下都须取浅色文字
    //（浅色主题曾因取 --ant-text-4 而不可见）
    const groupStyle = () =>
      page.evaluate(() => {
        const el = document.querySelector(".lt-menu-group");
        if (!el) return null;
        const cs = getComputedStyle(el);
        return {
          color: cs.color,
          opacity: cs.opacity,
          siderBg: getComputedStyle(document.querySelector(".lt-sider")).backgroundColor,
          text: el.textContent,
        };
      });
    const gsLight = await groupStyle();
    check(
      "浅色主题：侧栏分组标题取浅色文字（在深色 sider 上可见）",
      !!gsLight && /rgba\(255, 255, 255/.test(gsLight.color) && parseFloat(gsLight.opacity) >= 0.5,
      JSON.stringify(gsLight),
    );
    await page.screenshot({ path: path.join(shots, "sider-light.png"), clip: { x: 0, y: 0, width: 420, height: 520 } });
    await page.evaluate(() => localStorage.setItem("lt-theme", "dark"));
    await page.reload();
    await page.waitForSelector(".lt-menu-group");
    const gsDark = await groupStyle();
    check(
      "深色主题：侧栏分组标题取浅色文字",
      !!gsDark && /rgba\(255, 255, 255/.test(gsDark.color),
      JSON.stringify(gsDark),
    );
    await page.evaluate(() => localStorage.setItem("lt-theme", "auto"));
    await page.reload();
    await page.waitForSelector(".lt-sider nav");

    // 实体页图区（cytoscape 的唯一消费方）：team:demo 下两实体一关系
    await page.goto(base + "/app/entities");
    await page.waitForSelector("#toolbar input[name='scope']");
    await page.fill("#toolbar input[name='scope']", "team:demo");
    await page.click("#toolbar button[type='submit']");
    // 实体页点行走软路（规格 2026-12-25-list-pages-load §七-23）：加载助手的行为回退之下这里等不到行、或行点不动——落一条红并带读数，
    // 不让后面的流程跟着中止；断言名与判据不变
    const soft = (p) => p.then(() => true, () => false);
    const ent = { ready: await soft(page.waitForSelector("tr.rowlink", { timeout: 8000 })) };
    ent.clicked = !!ent.ready && await soft(page.click("tr.rowlink", { timeout: 8000 }));
    ent.drawn = ent.clicked && await soft(page.waitForSelector("#ent-graph canvas", { timeout: 15000 }));
    await sleep(300);
    const est = ent.drawn ? await cyState(page) : null;
    check(
      "实体页图区：2 节点 1 边渲染",
      ent.drawn && est && est.nodes.length === 2 && est.edges.length === 1,
      `${JSON.stringify(ent)} ${est ? `${est.nodes.length}n ${est.edges.length}e` : "no cy"}`,
    );

    // 记忆详情页：标题含 HTML 字符须以文本呈现（原图谱页的转义断言挪到这里）
    await page.goto(base + `/app/memories/detail?id=${S}`);
    await page.waitForSelector(".actions-row");
    const headText = await page.textContent("#page-body .lt-card-head span");
    check(
      "记忆详情页：标题经转义（不出现 <b> 元素）",
      !(await page.$("#page-body .lt-card-head b")) && headText.includes("<b>含标记</b>"),
      headText,
    );
    // 记忆详情页不再有图谱入口
    const glink = await page.$eval(".actions-row", (el) => {
      const a = el.querySelector('a[href^="/app/graph"]');
      return a ? a.getAttribute("href") : null;
    });
    check("记忆详情页无图谱入口", glink === null, String(glink));

    // ---- C. 导出页（超管）----
    await page.goto(base + "/app/export");
    await page.waitForSelector("#export-form");
    // 附带底账的提示挂在勾选框所在字段下：明示底账不受范围过滤、含他人的
    {
      const hint = await page.evaluate(() => {
        const cb = document.querySelector('#export-form input[name="with_transcripts"]');
        const box = cb ? cb.closest(".lt-field") : null;
        const el = box ? box.querySelector(".lt-field-hint") : null;
        return el ? { text: el.textContent, shown: el.offsetParent !== null } : null;
      });
      check(
        "导出页：附带底账勾选框下有提示（不受范围过滤、含他人的）",
        !!hint &&
          hint.shown &&
          hint.text.includes("不受上方范围过滤") &&
          hint.text.includes("包括其他人的"),
        JSON.stringify(hint),
      );
    }
    const [dl] = await Promise.all([
      page.waitForEvent("download", { timeout: 20000 }),
      page.click('#export-form button[type="submit"]'),
    ]);
    const name = dl.suggestedFilename();
    const file = path.join(work, "dl-default.md");
    await dl.saveAs(file);
    const md = fs.readFileSync(file, "utf8");
    check("导出（缺省）：附件名 lingtai-export-*.md", /^lingtai-export-\d{8}-\d{6}\.md$/.test(name), name);
    check(
      "导出（缺省）：文档头 + 记忆节（含夹具的四条具名记忆）、无 transcripts 节",
      md.includes("# lingtai memory export") &&
        md.includes("## memories") &&
        ["链头", "链中", "链尾", "孤点"].every((k) => md.includes(k)) &&
        !md.includes("## transcripts"),
    );
    check(
      "导出后留在本页且出成功提示",
      page.url().endsWith("/app/export") && /导出已开始下载/.test(await page.textContent("body")),
    );
    // zip 形态（OKF 树形）：勾 ZIP 单选提交，断下载产物为 zip（附件名 + 落盘文件 PK 魔数——
    // 网络层 body 捕获对 blob 下载路径不可靠，读 Playwright 落盘的下载文件）
    {
      const [download, resp] = await Promise.all([
        page.waitForEvent("download", { timeout: 20000 }),
        page.waitForResponse(
          (r) => new URL(r.url()).pathname === "/api/export" && r.request().method() === "GET",
          { timeout: 20000 },
        ),
        (async () => {
          await page.evaluate(() => {
            const radio = document.querySelector('#export-form input[name="archive"][value="zip"]');
            if (radio) radio.click();
          });
          await page.click('#export-form button[type="submit"]');
        })(),
      ]);
      const ct = resp.headers()["content-type"] ?? "";
      check("导出（zip）：响应为 application/zip 附件流", ct.includes("application/zip"), ct);
      check(
        "导出（zip）：附件名 lingtai-export-*.zip",
        /lingtai-export-\d{8}-\d{6}\.zip$/.test(download.suggestedFilename()),
        download.suggestedFilename(),
      );
      const head = fs.readFileSync(await download.path()).subarray(0, 4).toString("hex");
      check("导出（zip）：下载文件前 4 字节为 ZIP 魔数（50 4b 03 04）", head === "504b0304", head);
    }
    await page.fill('#export-form input[name="max_chars"]', "-1");
    await page.click('#export-form button[type="submit"]');
    await page.waitForSelector("#lt-alert", { state: "visible" });
    check("非法 max_chars → 页内横幅、不发请求", /非负整数/.test(await page.textContent("#lt-alert")));
    await page.screenshot({ path: path.join(shots, "export.png"), fullPage: true });
    await page.context().close();
  });

  // ---- C2. 置顶面：记忆页开关与筛选 / 详情页开关 / 审核面标记 ----
  await scene("pins-archive-review", [], async () => {
    const patchPin = async (id, on) => {
      const r = await api(`/api/memories/${id}`, {
        method: "PATCH",
        body: JSON.stringify({ pinned: on }),
      });
      if (r.status >= 300) throw new Error("pin seed failed " + r.status + " " + r.text);
    };
    // mk 经 REST save 恒落 pending（有鉴权形态 auto_approve 恒 None——
    // governance effective_auto_review_policy 的审核队列语义），种子的
    // 「两 active」前提须显式批 active：pending→active 走 set_status 审核
    // 正门。断言 ④ 的「gold tag 归零」（pending 状态 tag 同为 gold 类）与
    // 断言 ⑥ 的唯一「置顶行」待审行（否则四条种子全挤进待审面）都以
    // 甲乙 tTarget 不在待审面为前提。
    const approve = async (id) => {
      const r = await api(`/api/memories/${id}/status`, {
        method: "POST",
        body: JSON.stringify({ status: "active" }),
      });
      if (r.status >= 300) throw new Error("approve seed failed " + r.status + " " + r.text);
    };
    const pinA = await mk("置顶 · 验证甲");
    await patchPin(pinA, true);
    await approve(pinA);
    const pinB = await mk("置顶 · 验证乙");
    await approve(pinB);
    const pendPin = await mk("置顶 · 待审行");
    await patchPin(pendPin, true);
    const tTarget = await mk("置顶 · 提案目标");
    await patchPin(tTarget, true);
    await approve(tTarget);
    const pr = await api(`/api/memories/${tTarget}/edit-proposal`, {
      method: "POST",
      body: JSON.stringify({ body: "提案修改后的全新内容，长度足够通过校验" }),
    });
    if (pr.status >= 300) throw new Error("proposal seed failed " + pr.status + " " + pr.text);
    // 目标未置顶的提案行（反例：无置顶 tag、确认文案不带置顶）
    const tTarget2 = await mk("置顶 · 提案目标二");
    await approve(tTarget2);
    const pr2 = await api(`/api/memories/${tTarget2}/edit-proposal`, {
      method: "POST",
      body: JSON.stringify({ body: "第二条提案修改后的全新内容，长度足够通过校验" }),
    });
    if (pr2.status >= 300) throw new Error("proposal seed failed " + pr2.status + " " + pr2.text);

    const page = await newPage(browser, "pins");
    await page.goto(base + (await codeLoginUrl("root")));
    await page.waitForSelector(".lt-sider nav");

    // 1) 列表页：按钮列在场，甲=primary、乙=非 primary
    await page.goto(base + "/app/memories");
    await page.waitForSelector("button[data-pin]");
    const pinState = await page.evaluate(({ a, b }) => {
      const st = {};
      for (const btn of document.querySelectorAll("button[data-pin]")) {
        const title = btn.closest("tr")?.querySelector("td.strong")?.textContent ?? "";
        if (title.includes(a)) st.a = btn.classList.contains("primary");
        if (title.includes(b)) st.b = btn.classList.contains("primary");
      }
      return st;
    }, { a: "置顶 · 验证甲", b: "置顶 · 验证乙" });
    check("置顶：列表开关列两态（甲 primary / 乙非 primary）",
      pinState.a === true && pinState.b === false, JSON.stringify(pinState));

    // 2) 点击乙的开关：PATCH 在途期间开关 disabled（图标键不换文案——列宽固定，换成「执行中」会把列撑宽
    //    一瞬）、程序再点（按钮原样点、强置可用后点）不发第二个 PATCH；放行后 PATCH 200、行重画、primary 态
    //    翻转（reload 后行序会挪，按标题找）。在途读数与再点都在同一段页面内求值里取
    let pinGate;
    const pinHold = new Promise((r) => { pinGate = r; });
    const pinRoute = `**/api/memories/${pinB}`;
    const pinHeld = [];
    const holdPinPatch = async (route) => {
      if (route.request().method() !== "PATCH") return route.continue();
      pinHeld.push(route);
      await pinHold; await route.continue();
    };
    let pinPatches = 0;
    let pinPatchResps = 0;
    const isPinPatch = (r) => r.method() === "PATCH" && r.url().endsWith(`/api/memories/${pinB}`);
    const countPinPatch = (req) => { if (isPinPatch(req)) pinPatches += 1; };
    const countPinPatchResp = (resp) => { if (isPinPatch(resp.request())) pinPatchResps += 1; };
    page.on("request", countPinPatch);
    page.on("response", countPinPatchResp);
    await page.route(pinRoute, holdPinPatch);
    const pinRespP = page.waitForResponse(
      (r) => r.url().endsWith(`/api/memories/${pinB}`) && r.request().method() === "PATCH", { timeout: 15000 });
    await page.evaluate(() => {
      for (const btn of document.querySelectorAll("button[data-pin]")) {
        const title = btn.closest("tr")?.querySelector("td.strong")?.textContent ?? "";
        if (title.includes("置顶 · 验证乙")) { btn.__pinMark = 1; btn.click(); } // 打上标记再点：放行后行重画 = 标记不在了
      }
    });
    const pinHeldOk = await until(() => pinHeld.length >= 1);
    const pinDuring = await page.evaluate(() => {
      for (const btn of document.querySelectorAll("button[data-pin]")) {
        const title = btn.closest("tr")?.querySelector("td.strong")?.textContent ?? "";
        if (title.includes("置顶 · 验证乙")) return { disabled: btn.disabled, text: btn.textContent.trim() };
      }
      return null;
    });
    await page.evaluate(() => { // 按钮原样点（禁用的按钮点不动）
      for (const btn of document.querySelectorAll("button[data-pin]")) {
        const title = btn.closest("tr")?.querySelector("td.strong")?.textContent ?? "";
        if (title.includes("置顶 · 验证乙")) btn.click();
      }
    });
    await page.waitForTimeout(300);
    await page.evaluate(() => { // 强置可用再点
      for (const btn of document.querySelectorAll("button[data-pin]")) {
        const title = btn.closest("tr")?.querySelector("td.strong")?.textContent ?? "";
        if (title.includes("置顶 · 验证乙")) { btn.disabled = false; btn.click(); }
      }
    });
    await page.waitForTimeout(300);
    const pinAfterClick = { patches: pinPatches, held: pinHeld.length };
    pinGate();
    const pinResp = await pinRespP;
    // 扣住的 PATCH 全部应答（红 / 变异阶段多出来的那几个各起一次重读）、它们起的重读全部落定之后才进下一段
    const pinAllAnswered = await until(() => pinPatchResps >= pinPatches);
    // 放行后行重画（打过的标记不在了）且 primary 态翻转
    const pinFlipped = await page.waitForFunction(() => {
      for (const btn of document.querySelectorAll("button[data-pin]")) {
        const title = btn.closest("tr")?.querySelector("td.strong")?.textContent ?? "";
        if (title.includes("置顶 · 验证乙")) return btn.classList.contains("primary") && btn.__pinMark !== 1;
      }
      return false;
    }, null, { timeout: 15000 }).then(() => true, () => false);
    await drain(page);
    page.off("request", countPinPatch);
    page.off("response", countPinPatchResp);
    await page.unroute(pinRoute, holdPinPatch);
    check("置顶：点击开关 → PATCH 200", pinResp.status() === 200, String(pinResp.status()));
    check("置顶：列表页 PATCH 在途期间开关 disabled（图标键不换文案）、程序再点（按钮原样点、强置可用后点）不发第二个 PATCH；放行后行重画、primary 态翻转",
      pinHeldOk && !!pinDuring && pinDuring.disabled === true && pinDuring.text === "📌"
        && pinAfterClick.patches === 1 && pinAfterClick.held === 1 && pinAllAnswered && pinFlipped
        && (await api(`/api/memories/${pinB}`)).json.pinned === true,
      JSON.stringify({ pinHeldOk, pinDuring, pinAfterClick, pinAllAnswered, pinFlipped }));

    // 3) 只看置顶：筛选提交 → 行全为置顶态且 URL pinned=1
    //（URL 在 reload 的 fetch 前就 replaceState 同步——只等 URL 会在骨架期
    // 计数得 0 行、[].every 恒真（619/621 首跑两形态同败的竞态）；
    // 改为单点等「URL=1 且无骨架且行已渲染」再取数。重取期间旧行留在屏上、页面主体带 lt-refetch
    // 遮罩——还要等遮罩撤掉，否则读到的是上一次筛选的行）
    await page.selectOption('select[name="pinned"]', "1");
    await page.click("#filter-form button[type='submit']");
    const filtered = await (
      await page.waitForFunction(() => {
        if (new URLSearchParams(location.search).get("pinned") !== "1") return null;
        if (document.querySelector(".lt-spinmask") || document.querySelector("#page-body.lt-refetch")) return null;
        const rows = [...document.querySelectorAll("tr.rowlink")];
        return rows.length > 0
          ? {
              n: rows.length,
              allPin: rows.every((r) => r.querySelector("button[data-pin]")?.classList.contains("primary")),
            }
          : null;
      }, null, { timeout: 15000, polling: 200 })
    ).jsonValue();
    check("置顶：只看置顶 → 行全为置顶态且 URL pinned=1",
      filtered.n >= 2 && filtered.allPin, JSON.stringify(filtered));

    // 4) 详情页：开关文案随态 + 头部置顶 tag；点取消置顶后两者退场。PATCH 在途期间按钮进 busy（disabled、
    //    文案含「执行中」）、程序再点（按钮原样点、强置可用后点）不发第二个 PATCH；放行后 PATCH 200、页面重画
    await page.goto(base + `/app/memories/detail?id=${pinA}`);
    await page.waitForSelector("#btn-pin");
    check("置顶：详情页开关文案=取消置顶 且 头部带置顶 tag",
      (await page.textContent("#btn-pin")).includes("取消置顶")
        && (await page.evaluate(() => [...document.querySelectorAll("#page-body .lt-tag")].some((s) => s.textContent.includes("置顶")))),
      await page.textContent("#btn-pin"));
    let pinGateD;
    const pinHoldD = new Promise((r) => { pinGateD = r; });
    const pinRouteD = `**/api/memories/${pinA}`;
    const pinHeldD = [];
    const holdPinPatchD = async (route) => {
      if (route.request().method() !== "PATCH") return route.continue();
      pinHeldD.push(route);
      await pinHoldD; await route.continue();
    };
    let pinPatchesD = 0;
    let pinPatchRespsD = 0;
    const isPinPatchD = (r) => r.method() === "PATCH" && r.url().endsWith(`/api/memories/${pinA}`);
    const countPinPatchD = (req) => { if (isPinPatchD(req)) pinPatchesD += 1; };
    const countPinPatchRespD = (resp) => { if (isPinPatchD(resp.request())) pinPatchRespsD += 1; };
    page.on("request", countPinPatchD);
    page.on("response", countPinPatchRespD);
    await page.route(pinRouteD, holdPinPatchD);
    const pinRespPD = page.waitForResponse((r) => r.request().method() === "PATCH", { timeout: 15000 });
    await page.evaluate(() => { document.querySelector("#btn-pin").__pinMark = 1; document.querySelector("#btn-pin").click(); }); // 打上标记再点：放行后页面重画 = 标记不在了
    const pinHeldDok = await until(() => pinHeldD.length >= 1);
    const pinDuringD = await page.$eval("#btn-pin", (b) => ({ disabled: b.disabled, text: b.textContent.trim() }));
    await page.evaluate(() => document.querySelector("#btn-pin")?.click()); // 按钮原样点（禁用的按钮点不动）
    await page.waitForTimeout(300);
    await page.evaluate(() => { const b = document.querySelector("#btn-pin"); b.disabled = false; b.click(); }); // 强置可用再点
    await page.waitForTimeout(300);
    const pinAfterClickD = { patches: pinPatchesD, held: pinHeldD.length };
    pinGateD();
    const unpinResp = await pinRespPD;
    // 扣住的 PATCH 全部应答、它们起的重读全部落定之后才进下一段（红 / 变异阶段多出来的那几个各起一次重读）
    const pinAllAnsweredD = await until(() => pinPatchRespsD >= pinPatchesD);
    const pinSettledD = await page.waitForFunction(
      () => {
        const t = document.querySelector("#btn-pin")?.textContent ?? "";
        return t.includes("置顶") && !t.includes("取消") && !t.includes("执行中")
          && document.querySelector("#btn-pin").__pinMark !== 1
          && ![...document.querySelectorAll("#page-body .lt-tag")].some((s) => s.textContent.includes("置顶"));
      },
      null, { timeout: 15000 },
    ).then(() => true, () => false);
    await drain(page);
    page.off("request", countPinPatchD);
    page.off("response", countPinPatchRespD);
    await page.unroute(pinRouteD, holdPinPatchD);
    check("置顶：详情页点击取消置顶 → PATCH 200", unpinResp.status() === 200, String(unpinResp.status()));
    check("置顶：详情页 PATCH 在途期间开关进 busy——disabled、文案含「执行中」；程序再点（按钮原样点、强置可用后点）不发第二个 PATCH；放行后页面重画、开关文案回到「置顶」、头部置顶 tag 退场",
      pinHeldDok && pinDuringD.disabled === true && pinDuringD.text.includes("执行中")
        && pinAfterClickD.patches === 1 && pinAfterClickD.held === 1 && pinAllAnsweredD && pinSettledD
        && (await api(`/api/memories/${pinA}`)).json.pinned === false,
      JSON.stringify({ pinHeldDok, pinDuringD, pinAfterClickD, pinAllAnsweredD, pinSettledD }));

    // 4b) PATCH 答 5xx：原因上横幅，按钮恢复可用、文案回到「置顶」——在途态不留在失败路径上（桩一次失败）
    allow4xx.add(`/api/memories/${pinA}`);
    let pinFailArm = true;
    const failPinPatch = async (route) => {
      if (!pinFailArm || route.request().method() !== "PATCH") return route.continue();
      pinFailArm = false;
      await route.fulfill({ status: 500, contentType: "application/json", body: JSON.stringify({ error: "pin patch probe" }) });
    };
    await page.route(pinRouteD, failPinPatch);
    await page.click("#btn-pin");
    const pinFailSeen = await waitBanner(page, "pin patch probe");
    const pinAfterFail = await page.$eval("#btn-pin", (b) => ({ disabled: b.disabled, text: b.textContent.trim() }));
    await page.unroute(pinRouteD, failPinPatch);
    allow4xx.delete(`/api/memories/${pinA}`);
    check("置顶：详情页置顶 PATCH 答 500 → 原因上横幅、按钮恢复可用（文案回到「置顶」，不留「执行中」）",
      pinFailSeen && pinAfterFail.disabled === false && pinAfterFail.text.includes("置顶")
        && !pinAfterFail.text.includes("执行中") && !pinAfterFail.text.includes("取消"),
      JSON.stringify({ pinFailSeen, pinAfterFail }));

    // 4c) 详情页归档的 POST 在途同款：确认之后 POST 被扣住期间「禁用」按钮 disabled、文案含「执行中」，程序再点
    //    （按钮原样点）不开第二份确认框、不发第二个 POST；放行后行重读——头部状态 tag 变「禁用」、「禁用」按钮退场、
    //    「恢复」入口出现
    const stHold = await mk("置顶 · 归档请求在途的行");
    await approve(stHold);
    const stPath = `/api/memories/${stHold}/status`;
    let stGate;
    const stHoldP = new Promise((r) => { stGate = r; });
    const stHeld = [];
    const holdStatus = async (route) => {
      if (route.request().method() !== "POST") return route.continue();
      stHeld.push(route);
      await stHoldP; await route.continue();
    };
    let stPosts = 0;
    const countStPost = (req) => { if (req.method() === "POST" && req.url().endsWith(stPath)) stPosts += 1; };
    page.on("request", countStPost);
    await page.route(`**${stPath}`, holdStatus);
    await page.goto(base + `/app/memories/detail?id=${stHold}`);
    await page.waitForSelector("#btn-archive");
    await page.click("#btn-archive");
    await page.waitForSelector("#lt-confirm[open]");
    await page.click("#lt-confirm [data-ok]");
    const stHeldOk = await until(() => stHeld.length >= 1);
    const stDuring = await page.$eval("#btn-archive", (b) => ({ disabled: b.disabled, text: b.textContent.trim() }));
    await page.evaluate(() => document.querySelector("#btn-archive")?.click()); // 按钮原样点（禁用的按钮点不动）
    await page.waitForTimeout(300);
    const stAfterClick = { posts: stPosts, held: stHeld.length, dialogs: await page.$$eval("dialog[open]", (d) => d.length) };
    if (stAfterClick.dialogs > 0) { // 红 / 变异阶段多出来的确认框：取消，不挡后面的流程
      await page.evaluate(() => { document.querySelectorAll("#lt-confirm [data-cancel]").forEach((b) => b.click()); });
      await page.waitForFunction(() => !document.querySelector("#lt-confirm[open]"));
    }
    stGate();
    const stSettled = await page.waitForFunction(() =>
      [...document.querySelectorAll("#page-body .lt-card .lt-card-head .lt-tag")].some((s) => s.textContent.trim() === "禁用"),
      null, { timeout: 15000 }).then(() => true, () => false);
    page.off("request", countStPost);
    await page.unroute(`**${stPath}`, holdStatus);
    const stAfter = await page.evaluate(() => ({
      archive: !!document.querySelector("#btn-archive"),
      restore: !!document.querySelector("#btn-restore"),
    }));
    check("置顶：详情页归档的 POST 在途期间「禁用」按钮进 busy——disabled、文案含「执行中」；程序再点不开第二份确认框、不发第二个 POST；放行后行重读（状态 tag「禁用」、「禁用」按钮退场、「恢复」入口出现）",
      stHeldOk && stDuring.disabled === true && stDuring.text.includes("执行中")
        && stAfterClick.posts === 1 && stAfterClick.held === 1 && stAfterClick.dialogs === 0
        && stSettled && !stAfter.archive && stAfter.restore
        && (await api(`/api/memories/${stHold}`)).json.status === "archived",
      JSON.stringify({ stHeldOk, stDuring, stAfterClick, stSettled, ...stAfter }));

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
        if (!out.self && title.includes("置顶 · 待审行")
          && tags.some((x) => x.includes("置顶行")) && !tags.some((x) => x.includes("目标已置顶"))) {
          out.self = { title: title.slice(0, 30), tags };
        }
        if (tags.some((x) => x.includes("目标已置顶"))) out.target = { tags };
      }
      return out;
    });
    check("置顶：审核面待审置顶行带「置顶行」tag",
      !!revTags.self && revTags.self.title.includes("置顶 · 待审行"), JSON.stringify(revTags.self));
    check("置顶：审核面提案行带「目标已置顶」tag", !!revTags.target, JSON.stringify(revTags.target));
    // 截图落在审核面取数之后——下方详情页断言会把页面导航走
    await page.screenshot({ path: path.join(shots, "pins-review.png"), fullPage: true });
    // 7+8) 详情页：在途提案行带「提案」+「目标已置顶」tag，批准确认点明目标与
    // 置顶态（确认键「批准」、目标置顶转 danger）；目标未置顶的提案行无置顶
    // tag、文案不带置顶。这两个确认框都点取消——提案行留 pending。目标置顶位
    // 随提案行自身回填：全程记录请求，证明不回查目标行
    const approveConfirm = async (pid) => {
      const hits = [];
      const onReq = (req) => hits.push(req.url());
      page.on("request", onReq);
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
        ok: await page.$eval("#lt-confirm [data-ok]", (b) => b.textContent.trim()),
      };
      await page.click("#lt-confirm [data-cancel]");
      await page.waitForFunction(() => !document.querySelector("#lt-confirm[open]"));
      page.off("request", onReq);
      return { ...out, hits };
    };
    const onPinned = await approveConfirm(pr.json.id);
    // 正向对照：监听确在记录、本行被读了两次（加载 + 弹框前重取）——否则
    // 「不请求目标行」在监听没挂上时恒真（重取带 ?quiet=true，比对路径时去掉查询串）
    const selfGets = onPinned.hits.filter((u) => u.split("?")[0].endsWith(`/api/memories/${pr.json.id}`)).length;
    check("置顶：详情页打开与弹框前重取都不请求目标行（置顶位随提案行回填）",
      selfGets >= 2 && !onPinned.hits.some((u) => u.split("?")[0].endsWith(`/api/memories/${tTarget}`)),
      JSON.stringify({ selfGets, hits: onPinned.hits }));
    check("置顶：详情页提案行带「提案」与「目标已置顶」tag",
      onPinned.tags.some((x) => x.includes("提案")) && onPinned.tags.some((x) => x.includes("目标已置顶")),
      JSON.stringify(onPinned.tags));
    check("置顶：详情页批准确认点明目标与置顶态、确认键为「批准」且转 danger",
      onPinned.text.includes(`批准将改写目标 #${tTarget}`) && onPinned.text.includes("已置顶")
        && onPinned.ok === "批准" && onPinned.danger === true,
      JSON.stringify(onPinned));
    const onPlain = await approveConfirm(pr2.json.id);
    check("置顶：目标未置顶的提案行无置顶 tag、确认文案不带置顶",
      onPlain.tags.some((x) => x.includes("提案")) && !onPlain.tags.some((x) => x.includes("置顶"))
        && onPlain.text.includes(`批准将改写目标 #${tTarget2}`) && !onPlain.text.includes("已置顶")
        && onPlain.danger === false,
      JSON.stringify(onPlain));

    // 批准在途提案的读期间按钮进 busy：弹框前重取本行的读被扣住时「批准启用」disabled、文案含「执行中」；程序再点
    //（按钮原样点）不发起第二轮读、不开框；放行后确认框出现（正文照常点明目标、目标此时未置顶不转 danger）；取消
    // 之后按钮恢复可用、再点照常开框。行留在待审（两次都取消）
    {
      const bSel = "#btn-approve";
      const bRowPath = `/api/memories/${pr2.json.id}`;
      let bGate;
      const bHold = new Promise((r) => { bGate = r; });
      const bHeld = [];
      const bRoute = `**${bRowPath}?quiet=true`; // 弹框前的重取是静默读（?quiet=true）
      const bHandler = async (route) => {
        if (route.request().method() !== "GET") return route.continue();
        bHeld.push(route);
        await bHold; await route.continue();
      };
      let bReads = 0;
      const countBRead = (req) => { if (req.method() === "GET" && req.url().endsWith(`${bRowPath}?quiet=true`)) bReads += 1; };
      page.on("request", countBRead);
      await page.route(bRoute, bHandler);
      await page.click(bSel);
      const bHeldOk = await until(() => bHeld.length >= 1);
      const bDuring = await page.$eval(bSel, (b) => ({ disabled: b.disabled, text: b.textContent.trim() }));
      const bReads1 = bReads;
      await page.evaluate((s) => document.querySelector(s)?.click(), bSel); // 按钮原样点（禁用的按钮点不动）
      await page.waitForTimeout(300);
      const bMid = { reads: bReads, dialogs: await page.$$eval("dialog[open]", (d) => d.length) };
      bGate();
      const bDialog = await page.waitForSelector("#lt-confirm[open]", { timeout: 8000 }).then(() => true, () => false);
      const bText = bDialog ? await page.textContent("#lt-confirm .lt-confirm-text") : "";
      if (bDialog) {
        await page.click("#lt-confirm [data-cancel]");
        await page.waitForFunction(() => !document.querySelector("#lt-confirm[open]"));
      }
      // 关框只摘掉 open 属性，恢复落在 close 事件之后的同一个任务里：等到按钮可用再读
      const bRestored = await page.waitForFunction((s) => { const b = document.querySelector(s); return !!b && !b.disabled; }, bSel, { timeout: 8000 })
        .then(() => true, () => false);
      const bAfter = await page.$eval(bSel, (b) => ({ disabled: b.disabled, text: b.textContent.trim(), focus: document.activeElement === b }));
      page.off("request", countBRead);
      await page.unroute(bRoute, bHandler);
      // 再点照常开框（读不再扣住）：读一遍正文、取消
      let bAgain = null;
      if (bDialog) {
        await page.click(bSel);
        const again = await page.waitForSelector("#lt-confirm[open]", { timeout: 8000 }).then(() => true, () => false);
        if (again) {
          bAgain = { text: await page.textContent("#lt-confirm .lt-confirm-text") };
          await page.click("#lt-confirm [data-cancel]");
          await page.waitForFunction(() => !document.querySelector("#lt-confirm[open]"));
        }
      }
      check("置顶：详情页批准在途提案的读期间「批准启用」进 busy——重取被扣住时 disabled、文案含「执行中」；程序再点不发起第二轮读、不开框；放行后确认框出现；取消后按钮恢复可用（焦点回到按钮上）、再点照常开框",
        bHeldOk && bDuring.disabled === true && bDuring.text.includes("执行中") && bReads1 === 1 && bMid.reads === 1 && bMid.dialogs === 0
          && bDialog && bText.includes(`批准将改写目标 #${tTarget2}`) && !bText.includes("已置顶")
          && bRestored && bAfter.disabled === false && bAfter.text === "批准启用" && bAfter.focus === true && !!bAgain && bAgain.text === bText,
        JSON.stringify({ bHeldOk, bDuring, bReads1, bMid, bDialog, bText, bRestored, bAfter, bAgain }));
    }

    // 8b) 弹框前重取目标位：页面加载后目标才被置顶——确认文案与 danger 跟上
    //（页面不重载，头部 tag 仍是加载时的快照）
    await page.goto(base + `/app/memories/detail?id=${pr2.json.id}`);
    await page.waitForSelector("#btn-approve");
    await patchPin(tTarget2, true);
    await page.click("#btn-approve");
    await page.waitForSelector("#lt-confirm[open]");
    const late = {
      text: await page.textContent("#lt-confirm .lt-confirm-text"),
      danger: await page.$eval("#lt-confirm [data-ok]", (b) => b.classList.contains("danger")),
    };
    await page.click("#lt-confirm [data-cancel]");
    await page.waitForFunction(() => !document.querySelector("#lt-confirm[open]"));
    check("置顶：页面加载后目标才被置顶 → 弹框前重取，确认文案与 danger 跟上",
      late.text.includes("已置顶") && late.danger === true, JSON.stringify(late));

    // 8b') 反向：目标取消置顶后弹框前重取跟上——文案回落、danger 解除
    //（落值的 true → false 方向；页面仍不重载）
    await patchPin(tTarget2, false);
    await page.click("#btn-approve");
    await page.waitForSelector("#lt-confirm[open]");
    const unpinned = {
      text: await page.textContent("#lt-confirm .lt-confirm-text"),
      danger: await page.$eval("#lt-confirm [data-ok]", (b) => b.classList.contains("danger")),
    };
    await page.click("#lt-confirm [data-cancel]");
    await page.waitForFunction(() => !document.querySelector("#lt-confirm[open]"));
    check("置顶：页面加载后目标取消置顶 → 弹框前重取，文案回落、danger 解除",
      !unpinned.text.includes("已置顶") && unpinned.danger === false, JSON.stringify(unpinned));
    // 8d) 知情确认的前置条件：弹框前重取说「未置顶」，但重取到确认之间目标被
    // 置顶——批准请求带上确认框据以渲染的置顶态，服务端判不符答 409（提案
    // 不应用），页面提示状态已变并重读本行（tag 与下一次确认文案跟上）。
    // 造法：扣住弹框前那次重取——先按真实数据取回（此时目标未置顶），在
    // 响应抵达页面之前把目标置顶；之后放行（重读那次直接走）
    const targetBefore = (await api(`/api/memories/${tTarget2}`)).json.body;
    let raceArmed = true;
    await page.route(`**/api/memories/${pr2.json.id}?quiet=true`, async (route) => {
      if (!raceArmed || route.request().method() !== "GET") { await route.continue(); return; }
      raceArmed = false;
      const resp = await route.fetch();
      await patchPin(tTarget2, true);
      await route.fulfill({ response: resp });
    });
    let stalePost = null;
    let staleStatus = 0;
    const selfGets8d = [];
    const onStale = async (resp) => {
      if (resp.request().method() !== "POST" || !/\/status$/.test(resp.url())) return;
      stalePost = resp.request().postData();
      staleStatus = resp.status();
    };
    const onSelf = (req) => {
      if (req.method() === "GET" && req.url().split("?")[0].endsWith(`/api/memories/${pr2.json.id}`)) selfGets8d.push(req.url()); // 弹框前重取是静默读、409 后的重读是响读——按路径名计
    };
    page.on("response", onStale);
    page.on("request", onSelf);
    await page.click("#btn-approve");
    await page.waitForSelector("#lt-confirm[open]");
    const raced = {
      text: await page.textContent("#lt-confirm .lt-confirm-text"),
      danger: await page.$eval("#lt-confirm [data-ok]", (b) => b.classList.contains("danger")),
    };
    // 8d 有意制造的 409：在「无 4xx-5xx」守卫上放行本路径，用完即撤
    //（suite-console 负向用例同款；守卫按 pathname 全局判）
    const statusPath8d = `/api/memories/${pr2.json.id}/status`;
    allow4xx.add(statusPath8d);
    await page.click("#lt-confirm [data-ok]");
    // 软等待：红阶段（请求不带键 → 200 照常应用）没有 err 轻提示、tag 也不
    // 跟上——让四条 check 清晰地红，而不是以超时中止套件
    // 等待与取文本是同一次页面内求值：轻提示 2.8 秒后自动移除，分两步取会
    // 偶发扑空（假红）
    const staleTip = await page.waitForFunction(() =>
      document.querySelector("#lt-message .item.err")?.textContent ?? null, null, { timeout: 15000 })
      .then((h) => h.jsonValue()).catch(() => "");
    await page.waitForFunction(() =>
      [...document.querySelectorAll("#page-body .lt-card .lt-card-head .lt-tag")]
        .some((s) => s.textContent.includes("目标已置顶")), null, { timeout: 15000 }).catch(() => null);
    page.off("response", onStale);
    page.off("request", onSelf);
    await page.unroute(`**/api/memories/${pr2.json.id}?quiet=true`);
    allow4xx.delete(statusPath8d);
    check("置顶：重取到确认之间目标被置顶 → 确认框未点明置顶，批准请求带确认时看到的置顶态与提案内容版本、服务端答 409",
      !raced.text.includes("已置顶") && raced.danger === false
        && staleStatus === 409 && JSON.parse(stalePost ?? "{}").expected_target_pinned === false
        && JSON.parse(stalePost ?? "{}").expected_proposal_version === 0,
      JSON.stringify({ staleStatus, stalePost, raced }));
    check("置顶：409 → 页面提示确认期间被改过（提案未应用）",
      /确认期间被改过/.test(staleTip ?? ""), String(staleTip));
    check("置顶：409 → 重读本行（弹框前重取 + 重读两次）",
      selfGets8d.length === 2, JSON.stringify(selfGets8d));
    const afterRow = await api(`/api/memories/${pr2.json.id}`);
    const afterTarget = await api(`/api/memories/${tTarget2}`);
    check("置顶：409 后提案仍在途、目标正文未被改写、置顶位在",
      afterRow.json.status === "pending" && afterTarget.json.body === targetBefore
        && afterTarget.json.pinned === true,
      JSON.stringify({ status: afterRow.json.status, body: afterTarget.json.body }));
    // 恢复 8c 的前提（目标未置顶；页面上的置顶位由 8c 扣住的那次重取刷新）
    await patchPin(tTarget2, false);

    // 8c) 批准落地后的提案行（已应用 → 归档）：头部是终态标注「已应用」。
    // 批准这一下顺带验重入保护：把弹框前重取本行的 GET 扣住，期间再点一次
    // 「批准启用」——读期间按钮进了 busy（禁用），把按钮强置可用后再点（禁用失效时的
    // 第二份流程）。确认框是同一个实例，两份流程都在的话一次确认会双双落地；
    // 先点的那份让位
    let statusPosts = 0;
    const countStatus = (req) => { if (req.method() === "POST" && /\/status$/.test(req.url())) statusPosts += 1; };
    page.on("request", countStatus);
    let release;
    const gate = new Promise((r) => { release = r; });
    // 路由不在放行后撤：处理函数还在途时 unroute 会让路由被自动处理，随后
    // 的 continue() 撞「Route is already handled」——上下文收尾时随页一起走
    // 扣取对象必须就是弹框前重取的那个 URL：对不上时弹框会在第二次点击前
    // 出现，第二次点击被模态遮罩挡住——套件以超时中止，而不是清晰的红
    await page.route(`**/api/memories/${pr2.json.id}?quiet=true`, async (route) => {
      // 只扣 GET 本行（弹框前的那次重取）
      if (route.request().method() !== "GET") { await route.continue(); return; }
      await gate; await route.continue();
    });
    await page.click("#btn-approve");
    await page.evaluate(() => { const b = document.querySelector("#btn-approve"); b.disabled = false; b.click(); }); // 强置可用再点
    release();
    await page.waitForSelector("#lt-confirm[open]");
    await page.click("#lt-confirm [data-ok]");
    // 批准落地后页面重读本行：以头部状态 tag 变成「禁用」为准（两种实现下都成立——
    // 等待不成立要落在断言上，不让套件异常中止）
    const rereadDone = await page.waitForFunction(() =>
      [...document.querySelectorAll("#page-body .lt-card .lt-card-head .lt-tag")].some((s) => s.textContent.trim() === "禁用"),
      null, { timeout: 15000 }).then(() => true, () => false);
    page.off("request", countStatus);
    check("置顶：重取期间再点「批准启用」（按钮强置可用后的第二份流程）→ 先点的让位：只出一份弹框、只发一次状态请求",
      statusPosts === 1, `status POST × ${statusPosts}`);
    const applied = await page.$eval("#page-body .lt-card .lt-card-head", (h) =>
      [...h.querySelectorAll(".lt-tag")].map((s) => s.textContent.trim()));
    check("置顶：批准后的提案行头部带「已应用」标注，不带「提案」与置顶标注（已应用 → 归档）",
      rereadDone && applied.some((x) => x.includes("已应用")) && !applied.some((x) => x.includes("提案"))
        && !applied.some((x) => x.includes("置顶")), JSON.stringify(applied));

    // 记忆列表页：已应用的提案行（归档）在标题格带「已应用」标注——读的是列表 DTO 的 proposal_applied
    // （服务端在归档 × 带指针的行上按版本链判；列表页不读版本链）；tooltip 同详情页的历史陈述；
    // 不出在途的「提案」标注。修前：列表 DTO 没有已应用位、标题格不出标注
    await page.goto(base + "/app/memories?status=archived");
    await page.waitForFunction((id) => !!document.querySelector(`tr.rowlink[data-x="${id}"]`), pr2.json.id, { timeout: 15000 });
    await drain(page);
    const listApplied = await page.evaluate((id) => {
      const td = document.querySelector(`tr.rowlink[data-x="${id}"] td.strong`);
      return td ? [...td.querySelectorAll(".lt-tag")].map((s) => ({ text: s.textContent.trim(), title: s.title })) : null;
    }, pr2.json.id);
    check("归档面：记忆列表页已应用的提案行标题格带「已应用」标注（列表 DTO 的 proposal_applied），不出「提案」",
      !!listApplied && listApplied.some((x) => x.text === "已应用" && x.title.includes(`当次改写了目标行 #${tTarget2.slice(0, 8)}`))
        && !listApplied.some((x) => x.text.includes("提案")),
      JSON.stringify(listApplied));

    // 8c') 详情页的提案内容版本令牌取自页面上的版本链（审核时看到的那一份）：页面加载之后
    // 提案正文被 PATCH 过——点击时看到的仍是旧正文、令牌是加载时的 0，服务端答 409、页面
    // 提示并重读本行（版本链跟上 v1）；重读之后再确认带 1、提案应用、目标拿到改过的正文。
    // 令牌若取自弹框前的重取（或弹框前另读一次版本链）就是 1——请求照常通过、提案被应用
    //（软等待：红阶段没有 err 轻提示，让断言清晰地红而不是以超时中止套件）
    const pvTarget = await mk("详情页 · 提案内容版本的目标");
    await approve(pvTarget);
    const pvPropR = await api(`/api/memories/${pvTarget}/edit-proposal`, {
      method: "POST", body: JSON.stringify({ body: "详情页 · 提案内容版本的初始提案内容，长度足够通过校验" }),
    });
    if (pvPropR.status >= 300) throw new Error("proposal seed failed " + pvPropR.status + " " + pvPropR.text);
    const pvProp = pvPropR.json.id;
    await page.goto(base + `/app/memories/detail?id=${pvProp}`);
    await page.waitForSelector("#btn-approve");
    const pvEdits = [];
    const onPvPost = async (resp) => {
      if (resp.request().method() === "POST" && resp.url().endsWith(`/api/memories/${pvProp}/status`)) {
        pvEdits.push({ status: resp.status(), body: resp.request().postData() });
      }
    };
    page.on("response", onPvPost);
    const pvStatusPath = `/api/memories/${pvProp}/status`;
    allow4xx.add(pvStatusPath); // 有意制造的 409：在「无 4xx-5xx」守卫上放行本路径，用完即撤
    const pvPatched = await api(`/api/memories/${pvProp}`, {
      method: "PATCH", body: JSON.stringify({ body: "详情页 · 页面加载之后被改过的提案内容，长度足够通过校验" }),
    });
    if (pvPatched.status >= 300) throw new Error("proposal patch failed " + pvPatched.status + " " + pvPatched.text);
    await page.click("#btn-approve");
    await page.waitForSelector("#lt-confirm[open]");
    await page.click("#lt-confirm [data-ok]");
    const pvTip = await page.waitForFunction(() =>
      document.querySelector("#lt-message .item.err")?.textContent ?? null, null, { timeout: 15000 })
      .then((h) => h.jsonValue()).catch(() => "");
    // 重读本行：版本链卡片出现 v1（以改写快照的「对比」按钮为准）
    const pvReread = await page.waitForFunction(() => !!document.querySelector('[data-diff="1"]'), null, { timeout: 15000 })
      .then(() => true, () => false);
    check("详情页：页面加载后提案正文被改 → 批准请求带页面看到的令牌 0、服务端答 409、提示并重读本行",
      pvEdits.length === 1 && pvEdits[0].status === 409 && JSON.parse(pvEdits[0].body).expected_proposal_version === 0
        && /确认期间被改过/.test(pvTip ?? "") && pvReread, JSON.stringify({ pvEdits, pvTip, pvReread }));
    // 红阶段（请求不带键 → 200 照常应用）行已归档、没有「批准启用」按钮——按钮不在就不再点，
    // 让第二条断言清晰地红
    let pvApplied = false;
    const pvBtnAgain = await page.$("#btn-approve");
    if (pvBtnAgain) {
      await pvBtnAgain.click();
      await page.waitForSelector("#lt-confirm[open]");
      await page.click("#lt-confirm [data-ok]");
      // 应用落地后页面重读本行：以头部「已应用」标注为准（软等待）
      pvApplied = await page.waitForFunction(() =>
        [...document.querySelectorAll("#page-body .lt-card .lt-card-head .lt-tag")].some((s) => s.textContent.includes("已应用")),
        null, { timeout: 15000 }).then(() => true, () => false);
    }
    allow4xx.delete(pvStatusPath);
    page.off("response", onPvPost);
    check("详情页：重读后再确认 → 请求带链上最新快照号 1、提案应用、目标拿到改过的正文",
      pvEdits.length === 2 && pvEdits[1].status === 200 && JSON.parse(pvEdits[1].body).expected_proposal_version === 1
        && pvApplied
        && (await api(`/api/memories/${pvTarget}`)).json.body === "详情页 · 页面加载之后被改过的提案内容，长度足够通过校验",
      JSON.stringify({ pvEdits, pvApplied }));
    // 8d) 详情页的版本链读不到（桩 /versions 答 500）：令牌无从取——点「批准」不开框、不发状态
    // 请求、提示（审核页同一句）；读恢复后重读照常出确认框、请求带链上最新号。降级成空链的话
    // 令牌是 0——没改过的提案照常通过（软等待：红阶段确认框已开、没有 err 轻提示）
    const vfTarget = await mk("详情页 · 版本链读不到的目标");
    await approve(vfTarget);
    const vfPropR = await api(`/api/memories/${vfTarget}/edit-proposal`, {
      method: "POST", body: JSON.stringify({ body: "详情页 · 版本链读不到的提案内容，长度足够通过校验" }),
    });
    if (vfPropR.status >= 300) throw new Error("proposal seed failed " + vfPropR.status + " " + vfPropR.text);
    const vfProp = vfPropR.json.id;
    const vfVersionsPath = `/api/memories/${vfProp}/versions`;
    allow4xx.add(vfVersionsPath); // 有意制造的 500：在「无 4xx-5xx」守卫上放行本路径，用完即撤
    const vfUndo = await failNext(page, vfVersionsPath, 500, "probe");
    await page.goto(base + `/app/memories/detail?id=${vfProp}`);
    await page.waitForSelector("#btn-approve");
    vfUndo();
    const vfPosts = [];
    const onVfPost = async (resp) => {
      if (resp.request().method() === "POST" && resp.url().endsWith(`/api/memories/${vfProp}/status`)) {
        vfPosts.push({ status: resp.status(), body: resp.request().postData() });
      }
    };
    page.on("response", onVfPost);
    await page.click("#btn-approve");
    const vfTip = await page.waitForFunction(() =>
      document.querySelector("#lt-message .item.err")?.textContent ?? null, null, { timeout: 15000 })
      .then((h) => h.jsonValue()).catch(() => "");
    await page.waitForTimeout(300);
    const vfDialogs = await page.$$eval("dialog[open]", (d) => d.length);
    check("详情页：版本链读不到 → 点「批准」不开框、不发状态请求、提示（审核页同一句）",
      /版本链读取失败/.test(vfTip ?? "") && vfDialogs === 0 && vfPosts.length === 0,
      JSON.stringify({ vfTip, vfDialogs, posts: vfPosts.length }));
    if (vfDialogs > 0) { // 红阶段的确认框：取消，不挡后面的流程
      await page.click("#lt-confirm [data-cancel]");
      await page.waitForFunction(() => !document.querySelector("#lt-confirm[open]"));
    }
    allow4xx.delete(vfVersionsPath);
    // 读恢复后：先把提案改一次（链上 v1），重开页面 → 确认框照常、请求带链上最新号 1、提案应用
    const vfPatched = await api(`/api/memories/${vfProp}`, {
      method: "PATCH", body: JSON.stringify({ body: "详情页 · 读恢复之后链上有了 v1 的提案内容，长度足够通过校验" }),
    });
    if (vfPatched.status >= 300) throw new Error("proposal patch failed " + vfPatched.status + " " + vfPatched.text);
    await page.goto(base + `/app/memories/detail?id=${vfProp}`);
    await page.waitForSelector("#btn-approve");
    let vfApplied = false;
    const vfBtn = await page.$("#btn-approve");
    if (vfBtn) {
      await vfBtn.click();
      await page.waitForSelector("#lt-confirm[open]");
      await page.click("#lt-confirm [data-ok]");
      vfApplied = await page.waitForFunction(() =>
        [...document.querySelectorAll("#page-body .lt-card .lt-card-head .lt-tag")].some((s) => s.textContent.includes("已应用")),
        null, { timeout: 15000 }).then(() => true, () => false);
    }
    page.off("response", onVfPost);
    check("详情页：版本链读恢复后重读 → 批准照常出确认框、请求带链上最新快照号 1、提案应用",
      vfPosts.length === 1 && vfPosts[0].status === 200 && JSON.parse(vfPosts[0].body).expected_proposal_version === 1
        && vfApplied
        && (await api(`/api/memories/${vfTarget}`)).json.body === "详情页 · 读恢复之后链上有了 v1 的提案内容，长度足够通过校验",
      JSON.stringify({ vfPosts, vfApplied }));
    await page.context().close();
    // 8e) 归档面与提案行终态：归档行的主操作是「恢复」（恢复转移——只翻状态位、
    // 不撤回归档后的编辑），「启用」退役；已应用的提案行是终局——不提供恢复；
    // 被驳回的提案行可恢复、恢复后重新待审；版本链判不出就不出标注与入口；
    // 矛盾态的提案行 tooltip 如实（不会被应用）。段内的等待都是软等待——条件
    // 不成立落在断言上（清晰的红），不让套件异常中止
    {
      const dpage = await newPage(browser, "archive-restore");
      await dpage.goto(base + (await codeLoginUrl("root")));
      await dpage.waitForSelector(".lt-sider nav");
      // 详情页写请求与恢复 / 回滚应答的读数：归档行的「恢复」发的是恢复端点（只翻状态位——既不是
      // 回滚也不是状态翻转）；版本链的「回滚到此版」照旧发回滚
      const posts = [];
      let rollbackStatus = null;
      // 回滚请求体另记一份：前置条件键（expected_latest_version = 页面看到的链上最新快照号）的读数
      const rbBodies = [];
      // 恢复请求的读数：应答状态、请求体、应答行（恢复后的那一行——恢复不撤回归档后的编辑，
      // 应答行里那些编辑原样在）
      let restoreStatus = null;
      const restoreBodies = [];
      let restoreRow = null;
      // 每条流程起头清一次读数（回滚那几项一并清——「这条流程里没有回滚请求」也要是干净的读数）
      const resetWrites = () => {
        posts.length = 0;
        rollbackStatus = null;
        rbBodies.length = 0;
        restoreStatus = null;
        restoreBodies.length = 0;
        restoreRow = null;
      };
      dpage.on("request", (req) => {
        if (req.method() !== "POST") return;
        posts.push(req.url().replace(base, ""));
        if (/\/rollback\/\d+$/.test(req.url())) rbBodies.push(req.postData());
        if (/\/restore$/.test(req.url())) restoreBodies.push(req.postData());
      });
      dpage.on("response", (res) => {
        if (/\/rollback\/\d+$/.test(res.url())) rollbackStatus = res.status();
        if (/\/restore$/.test(res.url())) {
          restoreStatus = res.status();
          restoreRow = res.json().catch(() => null);
        }
      });
      // 页面上这一行的读数：标题、置顶按钮文案、置信度（恢复后「归档后的编辑原样在」要核重读后的页面）
      const rowView = () => dpage.evaluate(() => ({
        title: document.querySelector("#page-body .lt-card .lt-card-head span")?.textContent?.trim() ?? "",
        pin: document.querySelector("#page-body .actions-row #btn-pin")?.textContent?.trim() ?? "",
        conf: [...document.querySelectorAll("#page-body .kv")]
          .find((kv) => kv.querySelector(".k")?.textContent?.trim() === "置信度")?.querySelector(".v")?.textContent?.trim() ?? "",
      }));
      const pick = (r) => r && ({ status: r.status, title: r.title, type: r.type, scope: r.scope, confidence: r.confidence, pinned: r.pinned });
      const head = () => dpage.evaluate(() => ({
        tags: [...document.querySelectorAll("#page-body .lt-card .lt-card-head .lt-tag")]
          .map((s) => [s.textContent.trim(), s.getAttribute("title") ?? ""]),
        buttons: [...document.querySelectorAll("#page-body .actions-row button")].map((b) => b.id),
      }));
      const openDetail = async (rid) => {
        await dpage.goto(base + `/app/memories/detail?id=${rid}`);
        await dpage.waitForSelector("#page-body .actions-row");
      };
      // 软等待：限时内成立 → true，超时 → false（不抛）
      const eventually = (fn, arg, ms = 15000) =>
        dpage.waitForFunction(fn, arg, { timeout: ms }).then(() => true, () => false);
      const dialogOpen = () => eventually(() => !!document.querySelector("#lt-confirm[open]"), null, 8000);
      const readDialog = async () => ({
        text: await dpage.textContent("#lt-confirm[open] .lt-confirm-text"),
        danger: await dpage.$eval("#lt-confirm[open] [data-ok]", (b) => b.classList.contains("danger")),
      });
      const waitClosed = () => eventually(() => !document.querySelector("#lt-confirm[open]"));
      // 轻提示 2.8 秒即散：等待与取文本是同一次页面内求值（不经 eventually——
      // 它只回布尔、丢掉页面函数的返回值）
      const readTip = () => dpage.waitForFunction(() =>
        document.querySelector("#lt-message .item")?.textContent ?? null, null, { timeout: 15000 })
        .then((h) => h.jsonValue()).catch(() => "");
      const editProposal = async (target, body) => {
        const r = await api(`/api/memories/${target}/edit-proposal`, { method: "POST", body: JSON.stringify({ body }) });
        if (r.status >= 300) throw new Error("proposal seed failed " + r.status + " " + r.text);
        return r.json.id;
      };
      const setRow = async (rid, status, reason) => {
        const r = await api(`/api/memories/${rid}/status`, { method: "POST", body: JSON.stringify(reason ? { status, reason } : { status }) });
        if (r.status >= 300) throw new Error("status seed failed " + r.status + " " + r.text);
      };
      const has = (h, id) => h.buttons.includes(id);

      // 已应用的提案行（8c 的 pr2）：终局——没有「恢复」也没有「启用」；tooltip
      // 以历史陈述点明当次改写了哪个目标行与撤销去处
      await openDetail(pr2.json.id);
      const done = await head();
      check("归档面：已应用的提案行没有「恢复」与「启用」按钮",
        !has(done, "btn-restore") && !has(done, "btn-enable"), JSON.stringify(done.buttons));
      const doneTip = done.tags.find(([tx]) => tx.includes("已应用"))?.[1] ?? "";
      check("归档面：「已应用」的 tooltip 以历史陈述点明当次改写了哪个目标行与撤销去处",
        doneTip.includes(`当次改写了目标行 #${tTarget2.slice(0, 8)}`) && doneTip.includes("目标行的版本链回滚")
          && !doneTip.includes("已被改写"), doneTip);
      check("归档面：「已应用」行头部带「已应用」标注、不出「提案」标注",
        done.tags.some(([tx]) => tx.includes("已应用")) && !done.tags.some(([tx]) => tx.includes("提案")), JSON.stringify(done.tags));
      check("归档面：「已应用」行来源区的提案指针链接到目标行",
        (await dpage.$$eval("#page-body a", (as) => as.map((a) => a.getAttribute("href"))))
          .some((href) => href === `/app/memories/detail?id=${tTarget2}`), tTarget2);

      // 已应用之后这条归档行被置顶、再改标题（详情页的置顶与编辑按钮对归档行
      // 也在；两次 PATCH 各落一条新快照）——仍是终局：标注与入口不因版本链多出
      // 非应用快照而翻掉（「已应用」看的是链上有没有应用快照，不是最新一条）
      const pinRes = await api(`/api/memories/${pr2.json.id}`, { method: "PATCH", body: JSON.stringify({ pinned: true }) });
      const titleRes = await api(`/api/memories/${pr2.json.id}`, { method: "PATCH", body: JSON.stringify({ title: "归档面 · 应用后改的标题" }) });
      const latestReason = (await api(`/api/memories/${pr2.json.id}/versions`)).json.at(-1)?.reason;
      await openDetail(pr2.json.id);
      await eventually(() => !!document.querySelector("#page-body .actions-row #btn-pin"), null);
      const afterEdit = await head();
      check("归档面：已应用的提案行之后被置顶、改标题（版本链多出非应用快照）——仍标「已应用」、不出「未应用」与「恢复」",
        pinRes.status === 200 && titleRes.status === 200 && latestReason === "edit via PATCH"
          && afterEdit.tags.some(([tx]) => tx === "已应用") && !afterEdit.tags.some(([tx]) => tx.includes("未应用"))
          && !has(afterEdit, "btn-restore") && !has(afterEdit, "btn-enable"),
        JSON.stringify({ pin: pinRes.status, title: titleRes.status, latestReason, tags: afterEdit.tags, buttons: afterEdit.buttons }));
      // 夹具收尾：取消置顶（后面的段按待审面取行，不碰这条归档行）
      await api(`/api/memories/${pr2.json.id}`, { method: "PATCH", body: JSON.stringify({ pinned: false }) });
      // 已应用提案行的版本链：回到非归档状态的回滚不提供（终局——同页的「回滚到此版」
      // 不能把已应用的提案变回在途）；归档后编辑落下的归档态快照照常可回退；卡片带说明。
      // 重开详情页——页面上的版本链要与下面的接口读数是同一条链
      await openDetail(pr2.json.id);
      const pr2Chain = (await api(`/api/memories/${pr2.json.id}/versions`)).json;
      const rbOffered = await dpage.$$eval("[data-rb]", (els) => els.map((b) => Number(b.dataset.rb)));
      const openSnaps = pr2Chain.filter((x) => x.snapshot?.status && x.snapshot.status !== "archived").map((x) => x.version_no);
      const archivedSnaps = pr2Chain.filter((x) => x.snapshot?.status === "archived").map((x) => x.version_no);
      const finalNote = await dpage.textContent("#page-body");
      check("归档面：已应用的提案行版本链不提供回到非归档状态的回滚（归档后的内容修改仍可回退），卡片带说明",
        openSnaps.length > 0 && archivedSnaps.length > 0
          && openSnaps.every((x) => !rbOffered.includes(x)) && archivedSnaps.every((x) => rbOffered.includes(x))
          && rbOffered.length === archivedSnaps.length
          && finalNote.includes("已应用的提案是终局") && finalNote.includes("目标行的版本链回滚"),
        JSON.stringify({ openSnaps, archivedSnaps, rbOffered }));

      // 被驳回的提案行（未应用）：头部「未应用」；有「恢复」无「启用」；确认
      // 点明恢复为待审、恢复后重新待审（不带版本号——恢复不回到某一版）；确认后发
      // 恢复端点、行回到待审
      const tTarget3 = await mk("归档面 · 被驳回提案的目标");
      await approve(tTarget3);
      const prU = await editProposal(tTarget3, "被驳回的提案内容，长度足够通过校验");
      await setRow(prU, "archived");
      resetWrites();
      await openDetail(prU);
      const rejected = await head();
      check("归档面：被驳回的提案行头部带「未应用」、不出「提案」；有「恢复」无「启用」",
        rejected.tags.some(([tx]) => tx.includes("未应用")) && !rejected.tags.some(([tx]) => tx.includes("提案"))
          && has(rejected, "btn-restore") && !has(rejected, "btn-enable"), JSON.stringify(rejected));
      let rejectedConf = null;
      if (has(rejected, "btn-restore")) {
        await dpage.click("#btn-restore");
        if (await dialogOpen()) rejectedConf = await readDialog();
      }
      // 链上最大快照号（不是链长——夹具的链从 1 连续时两者相等，改出非连续链时只有前者还对）
      const lastVersion = (await api(`/api/memories/${prU}/versions`)).json.at(-1)?.version_no;
      check("归档面：恢复未应用的提案——确认正文写明恢复为待审、恢复后重新待审；不带版本号、不提撤回；不转 danger",
        !!rejectedConf && rejectedConf.text.includes("恢复为待审") && !/第 \d+ 版/.test(rejectedConf.text)
          && !rejectedConf.text.includes("撤回") && rejectedConf.text.includes("重新进入待审面")
          && rejectedConf.danger === false,
        JSON.stringify({ ...(rejectedConf ?? { text: "确认框没有出现" }), lastVersion }));
      let tipPromise = Promise.resolve("");
      if (rejectedConf) {
        tipPromise = readTip();
        await dpage.click("#lt-confirm [data-ok]");
        await waitClosed();
      }
      // 回到待审的页面信号：详情页出「批准启用」按钮
      const backToPending = rejectedConf
        ? await eventually(() => !!document.querySelector("#page-body .actions-row #btn-approve")) : false;
      check("归档面：确认恢复 → 发的是恢复请求（恰一次、既不是回滚也不是状态翻转）且 200",
        backToPending && posts.length === 1 && posts[0] === `/api/memories/${prU}/restore`
          && restoreStatus === 200 && rbBodies.length === 0,
        JSON.stringify({ posts, restoreStatus, rollbacks: rbBodies.length, backToPending }));
      check("归档面：恢复未应用的提案——恢复请求体带页面看到的链上最新快照号（前置条件）",
        restoreBodies.length === 1 && JSON.parse(restoreBodies[0] ?? "null")?.expected_latest_version === lastVersion,
        JSON.stringify(restoreBodies));
      const restored = backToPending ? await head() : rejected;
      check("归档面：恢复后提案行回到待审、头部重新带「提案」tag、不出终态标注、不再有「恢复」",
        backToPending && restored.tags.some(([tx]) => tx.includes("提案")) && !restored.tags.some(([tx]) => tx.includes("应用"))
          && has(restored, "btn-approve") && !has(restored, "btn-restore"), JSON.stringify(restored));
      check("归档面：恢复后提示「已恢复」", backToPending && /已恢复/.test(await tipPromise), await tipPromise);
      const back = await api(`/api/memories/${prU}`);
      check("归档面：恢复后的提案行在服务端是待审、指针还在（重新是在途提案）",
        backToPending && back.json.status === "pending" && back.json.proposal_kind === "edit"
          && back.json.proposal_target === tTarget3,
        JSON.stringify({ status: back.json.status, kind: back.json.proposal_kind, target: back.json.proposal_target }));
      // 恢复自己进链、留痕的是 memories.restored：归档时仍在途的提案行回到待审——事件里的 to_status 也是待审
      const prUChain = (await api(`/api/memories/${prU}/versions`)).json;
      const prURestoredEv = (await api("/api/audit?kind=memories.restored&limit=200")).json.events
        ?.find((e) => e.payload?.memory_id === prU);
      check("归档面：恢复未应用的提案后——版本链多一条 `restore from archive`、审计事件 memories.restored 的 to_status 是待审",
        prUChain.length === lastVersion + 1 && prUChain.at(-1)?.reason === "restore from archive"
          && prUChain.at(-1)?.snapshot?.status === "archived"
          && prURestoredEv?.payload?.from_status === "archived" && prURestoredEv?.payload?.to_status === "pending",
        JSON.stringify({ tail: prUChain.slice(-1).map((x) => [x.reason, x.snapshot?.status]), ev: prURestoredEv?.payload ?? null }));
      await dpage.goto(base + "/app/review");
      check("归档面：恢复后的提案行回到审核页待审面",
        backToPending && await eventually((x) =>
          !!document.querySelector(`button[data-status="active"][data-id="${x}"]`), prU), "");

      // 审核页行内「归档」的确认正文与详情页同口径：归档后的去处是「恢复」、
      // 没有「启用」（只读文案后取消——不发请求）
      let rowArchiveConf = { text: "（审核页没出该行的归档按钮）" };
      if (await eventually((x) => !!document.querySelector(`button[data-status="archived"][data-id="${x}"]`), prU)) {
        await dpage.click(`button[data-status="archived"][data-id="${prU}"]`);
        if (await dialogOpen()) {
          rowArchiveConf = await readDialog();
          await dpage.click("#lt-confirm [data-cancel]");
          await waitClosed();
        }
      }
      check("归档面：审核页行内「归档」的确认文案同样说「恢复」、不说「再启用」",
        rowArchiveConf.text.includes("恢复") && !rowArchiveConf.text.includes("再启用"), rowArchiveConf.text);

      // 状态列回到待审的已应用提案行（旧版本经 REST 回滚复活的存量；夹具直改库，照当时的形态——
      // 行翻回待审、链上补一条归档态的回滚快照）：详情页不出「批准启用」，头部标「已应用」终态、
      // 不出在途的「提案」标注；版本链卡片换一条说明（不能再批准、出路、撤销去处）；非归档快照
      // 不出「回滚到此版」、归档态快照照常。服务端同一规则在 apply 事务里（422）——批准入口
      // 不出，这段不发批准请求
      const rvTarget = await mk("已应用守卫 · 目标");
      await approve(rvTarget);
      const rv = await editProposal(rvTarget, "已应用守卫 · 提案内容，长度足够通过校验");
      await setRow(rv, "active");
      // 直写库照既有做法停服再起服（sqlite3 CLI 不等锁，serve 的调度器此刻可能写库）
      await serve.stop();
      run(`INSERT INTO memory_versions (memory_id, version_no, snapshot, actor, reason, at)
           SELECT memory_id, 2, json_set(snapshot, '$.status', 'archived'), 'human:bob', 'rollback', at
           FROM memory_versions WHERE memory_id = '${rv}' AND version_no = 1`);
      run(`UPDATE memories SET status = 'pending' WHERE id = '${rv}'`);
      await serve.start();
      const rvRow = (await api(`/api/memories/${rv}`)).json;
      const rvChain = (await api(`/api/memories/${rv}/versions`)).json;
      await openDetail(rv);
      await eventually(() => !!document.querySelector("#page-body .actions-row #btn-edit"), null);
      const rvHead = await head();
      check("已应用守卫：夹具——提案行的状态列回到待审、指针还在，链上留着应用快照与一条归档态的回滚快照",
        rvRow.status === "pending" && rvRow.proposal_kind === "edit" && rvChain.length === 2
          && rvChain[0].proposal_applied === true && rvChain[1].proposal_applied === false
          && rvChain[0].snapshot?.status === "pending"
          && rvChain[1].snapshot?.status === "archived",
        JSON.stringify({ status: rvRow.status, chain: rvChain.map((x) => [x.reason, x.proposal_applied, x.snapshot?.status]) }));
      // 「恢复」入口只在归档态出，对 pending 行恒真——不在这条里断言；它不出由上面「归档面：恢复后
      // 提案行回到待审……不再有「恢复」」那条覆盖
      check("已应用守卫：状态列回到待审的已应用提案行不出「批准启用」",
        !has(rvHead, "btn-approve"), JSON.stringify(rvHead.buttons));
      const rvTip = rvHead.tags.find(([tx]) => tx === "已应用")?.[1] ?? "";
      check("已应用守卫：头部标「已应用」终态、不出在途的「提案」标注；tooltip 是过去时并点明撤销去处",
        rvHead.tags.some(([tx]) => tx === "已应用") && !rvHead.tags.some(([tx]) => tx.includes("提案"))
          && rvTip.includes(`当次改写了目标行 #${rvTarget.slice(0, 8)}`) && rvTip.includes("目标行的版本链回滚"),
        JSON.stringify(rvHead.tags));
      const rvText = await dpage.textContent("#page-body");
      check("已应用守卫：版本链卡片的说明点明不能再批准、出路与撤销去处；状态标注仍是待审",
        rvText.includes("不能再批准") && rvText.includes("审核队列里禁用")
          && rvText.includes("目标行的版本链回滚") && rvText.includes("待审")
          && !rvText.includes("已应用的提案是终局"),
        rvText.slice(0, 600));
      const rvOffered = await dpage.$$eval("[data-rb]", (els) => els.map((b) => Number(b.dataset.rb)));
      check("已应用守卫：回到非归档状态的版本不出「回滚到此版」，归档态快照照常出",
        !rvOffered.includes(1) && rvOffered.includes(2) && rvOffered.length === 1, JSON.stringify(rvOffered));

      // 普通归档行：有「恢复」无「启用」；确认写明恢复为启用——目标状态取归档前那一版的状态
      //（归档行还能被编辑，编辑落下的归档态快照是链上最新一条，目标状态要跳过它）；确认后发
      // 恢复端点 200、行回到启用；归档后的编辑（标题 / 置信度 / 置顶位）原样保留；全程没有
      // 回滚与状态翻转请求
      const plain = await mk("归档面 · 普通归档行");
      await approve(plain);
      // 归档原因带尖括号 / & / 引号：确认框正文整体转义一次——原因值要原字传进去
      const archiveReason = '人工归档 <b>& "备注"';
      await setRow(plain, "archived", archiveReason);
      // 归档之后这条行被编辑一次（详情页的编辑按钮对归档行也在）——链上多一条
      // 归档态快照，成为最新一条
      const pinAfterArchive = await api(`/api/memories/${plain}`, { method: "PATCH", body: JSON.stringify({ pinned: true }) });
      const editAfterArchive = await api(`/api/memories/${plain}`, { method: "PATCH", body: JSON.stringify({ title: "归档面 · 归档后改的标题", confidence: 0.9 }) });
      const plainChain = (await api(`/api/memories/${plain}/versions`)).json;
      // 夹具读数：最新一条是编辑落下的归档态快照；归档前那一版 = 链上最后一条非归档快照
      const plainLatest = plainChain.at(-1)?.version_no;
      const plainLatestState = plainChain.at(-1)?.snapshot?.status;
      const plainVersion = plainChain.filter((x) => x.snapshot?.status && x.snapshot.status !== "archived").at(-1)?.version_no;
      resetWrites();
      await openDetail(plain);
      const archived = await head();
      check("归档面：普通归档行有「恢复」无「启用」，头部不出提案类标注",
        has(archived, "btn-restore") && !has(archived, "btn-enable")
          && archived.tags.every(([tx]) => !tx.includes("提案") && !tx.includes("应用")), JSON.stringify(archived));
      let plainConf = null;
      if (has(archived, "btn-restore")) {
        await dpage.click("#btn-restore");
        if (await dialogOpen()) plainConf = await readDialog();
      }
      check("归档面：普通归档行的恢复确认写明恢复为启用（目标状态跳过归档后编辑落下的最新一条、取归档前那一版的状态）；不带版本号、不转 danger、不提提案",
        editAfterArchive.status === 200 && plainLatestState === "archived" && plainVersion < plainLatest
          && !!plainConf && plainConf.text.includes("恢复为启用") && !plainConf.text.includes("恢复为禁用")
          && !/第 \d+ 版/.test(plainConf.text) && !plainConf.text.includes("提案") && plainConf.danger === false,
        JSON.stringify({ edit: editAfterArchive.status, plainVersion, plainLatest, plainLatestState,
          ...(plainConf ?? { text: "确认框没有出现" }) }));
      check("归档面：恢复确认不提撤回（正文里没有标题 / 置信度 / 置顶位 / 类型 / 所属范围那几项），点明恢复后状态与归档原因（人工归档的行不出自动提炼的警示）",
        pinAfterArchive.status === 200 && !!plainConf && !plainConf.text.includes("撤回")
          && !plainConf.text.includes("标题") && !plainConf.text.includes("置信度") && !plainConf.text.includes("置顶位")
          && !plainConf.text.includes("类型") && !plainConf.text.includes("所属范围")
          && plainConf.text.includes("恢复为启用") && plainConf.text.includes(`归档原因：${archiveReason}`)
          && !plainConf.text.includes("自动提炼"),
        JSON.stringify({ pin: pinAfterArchive.status, ...(plainConf ?? { text: "确认框没有出现" }) }));
      // 读的是 textContent：转义一次 → 原字；转义两次 → 显示成实体原文
      check("归档面：恢复确认里的归档原因按原字显示（带尖括号 / & / 引号的原因不被转义两次）",
        !!plainConf && plainConf.text.includes(`归档原因：${archiveReason}`)
          && !plainConf.text.includes("&lt;") && !plainConf.text.includes("&amp;"),
        plainConf?.text ?? "确认框没有出现");
      if (plainConf) {
        await dpage.click("#lt-confirm [data-ok]");
        await waitClosed();
      }
      // 回到启用的页面信号：详情页出「禁用」按钮
      const backToActive = plainConf
        ? await eventually(() => !!document.querySelector("#page-body .actions-row #btn-archive")) : false;
      const revived = backToActive ? await head() : archived;
      const plainBody = restoreBodies.at(-1) ? JSON.parse(restoreBodies.at(-1)) : null;
      check("归档面：普通归档行确认恢复 → 恢复 200、行回到启用、不再有「恢复」；全程没有回滚与状态翻转请求；请求体只有 expected_latest_version 一个键",
        backToActive && restoreStatus === 200 && posts.length === 1 && posts[0] === `/api/memories/${plain}/restore`
          && rbBodies.length === 0 && !!plainBody && JSON.stringify(Object.keys(plainBody)) === JSON.stringify(["expected_latest_version"])
          && revived.buttons.includes("btn-archive") && !revived.buttons.includes("btn-restore"),
        JSON.stringify({ posts, restoreStatus, body: plainBody, buttons: revived.buttons }));
      check("归档面：普通归档行的恢复——恢复请求体带页面看到的链上最新快照号（是链上最后一条）",
        plainBody?.expected_latest_version === plainLatest && plainLatest > plainVersion,
        JSON.stringify({ body: plainBody, plainLatest, plainVersion }));

      // 恢复不撤回归档后的编辑：应答行、重读的行、重读后的页面三处都核（置顶位 / 标题 / 置信度
      // 都是归档后改的——回滚会把它们撤掉，恢复原样保留）
      const plainAfter = backToActive ? (await api(`/api/memories/${plain}`)).json : null;
      const plainRespRow = restoreStatus === 200 ? await restoreRow : null;
      const plainPage = backToActive ? await rowView() : null;
      check("归档面：归档后置顶过、改过标题与置信度的行——恢复后这三项保持原样（应答行、重读的行与页面三处都核）",
        !!plainAfter && !!plainRespRow && plainAfter.status === "active" && plainRespRow.status === "active"
          && plainRespRow.pinned === true && plainAfter.pinned === true
          && plainRespRow.title === "归档面 · 归档后改的标题" && plainAfter.title === "归档面 · 归档后改的标题"
          && plainRespRow.confidence === 0.9 && plainAfter.confidence === 0.9
          && plainPage.title === "归档面 · 归档后改的标题" && plainPage.pin.includes("取消置顶") && plainPage.conf === "0.90",
        JSON.stringify({ resp: pick(plainRespRow), row: pick(plainAfter), page: plainPage }));

      // 恢复自己进链：多一条 `restore from archive`、它的快照是归档态；审计事件是 memories.restored、
      // payload 恰三键（恢复不是回滚——不落 memories.rolled_back）
      const plainChainAfter = (await api(`/api/memories/${plain}/versions`)).json;
      const plainRestoredEv = (await api("/api/audit?kind=memories.restored&limit=200")).json.events
        ?.find((e) => e.payload?.memory_id === plain);
      const plainRolledEv = (await api("/api/audit?kind=memories.rolled_back&limit=200")).json.events
        ?.find((e) => e.payload?.memory_id === plain);
      check("归档面：恢复后版本链多一条 `restore from archive`、它的快照是归档态（恢复自己进链）",
        plainChainAfter.length === plainLatest + 1 && plainChainAfter.at(-1)?.version_no === plainLatest + 1
          && plainChainAfter.at(-1)?.reason === "restore from archive"
          && plainChainAfter.at(-1)?.snapshot?.status === "archived" && plainChainAfter.at(-1)?.proposal_applied === false,
        JSON.stringify({ tail: plainChainAfter.slice(-1).map((x) => [x.version_no, x.reason, x.snapshot?.status, x.proposal_applied]), plainLatest }));
      check("归档面：恢复落的是 `memories.restored` 审计事件、payload 恰 memory_id / from_status / to_status 三键（禁用 → 启用），不落 memories.rolled_back",
        !!plainRestoredEv && plainRestoredEv.kind === "memories.restored"
          && JSON.stringify(Object.keys(plainRestoredEv.payload).sort()) === JSON.stringify(["from_status", "memory_id", "to_status"])
          && plainRestoredEv.payload.from_status === "archived" && plainRestoredEv.payload.to_status === "active"
          && !plainRolledEv,
        JSON.stringify({ ev: plainRestoredEv ? { kind: plainRestoredEv.kind, payload: plainRestoredEv.payload } : null, rolled: !!plainRolledEv }));

      // 归档后类型与所属范围都变了的行：所属范围经同步 / 导入通道（按来源落库的
      // 更新分支——详情页没有改所属范围的入口，PATCH 也不经 scope；它按请求值
      // 写类型，所以先改范围），类型经详情页的编辑（PATCH）——恢复只翻状态位：
      // 确认框不提这两项、不提撤回，恢复后它们保持归档后的值
      const movedSrc = `probe://archive-face-${Date.now()}`;
      const upsert = (body, scope, mtime) => api("/api/memories/upsert-by-source", {
        method: "POST",
        body: JSON.stringify({ source: movedSrc, title: "归档面 · 归档后类型与所属范围都变了", body, scope, type: "semantic", mtime }),
      });
      const movedCreated = await upsert("按来源落库的正文——建行时的内容。", "team:demo", Date.now() / 1000);
      const moved = movedCreated.json?.id;
      if (moved) await setRow(moved, "archived");
      const scopeAfterArchive = moved ? await upsert("按来源落库的正文——归档后被同步通道改过一次。", "team:other", Date.now() / 1000 + 100) : { status: 0 };
      const typeAfterArchive = moved
        ? await api(`/api/memories/${moved}`, { method: "PATCH", body: JSON.stringify({ type: "episodic" }) }) : { status: 0 };
      const movedRow = moved ? (await api(`/api/memories/${moved}`)).json : null;
      check("归档面：夹具——归档后类型（经编辑）与所属范围（经按来源落库的更新分支）都变了、仍是归档态",
        movedCreated.status === 200 && typeAfterArchive.status === 200 && scopeAfterArchive.status === 200
          && movedRow?.type === "episodic" && movedRow?.scope === "team:other" && movedRow?.status === "archived",
        JSON.stringify({ created: movedCreated.status, type: typeAfterArchive.status, scope: scopeAfterArchive.status,
          skippedStale: scopeAfterArchive.json?.skipped_stale,
          row: movedRow && { type: movedRow.type, scope: movedRow.scope, status: movedRow.status } }));
      // 恢复的目标状态 = 链上最新一条非归档快照里的状态（归档动作自己那条快照）
      const movedTarget = moved
        ? (await api(`/api/memories/${moved}/versions`)).json.filter((x) => x.snapshot?.status && x.snapshot.status !== "archived").at(-1)?.snapshot?.status
        : null;
      const movedTargetName = { active: "启用", pending: "待审", conflict: "矛盾" }[movedTarget] ?? movedTarget;
      resetWrites();
      let movedConf = null;
      if (moved) {
        await openDetail(moved);
        if (await eventually(() => !!document.querySelector("#btn-restore"), null, 8000)) {
          await dpage.click("#btn-restore");
          if (await dialogOpen()) movedConf = await readDialog();
        }
      }
      check("归档面：归档后类型与所属范围都变过的行——恢复确认写明恢复为归档前那一版的状态、不提这两项、不提撤回（恢复不动内容）",
        !!movedConf && movedConf.text.includes(`恢复为${movedTargetName}`)
          && !movedConf.text.includes("类型") && !movedConf.text.includes("所属范围") && !movedConf.text.includes("撤回"),
        JSON.stringify({ movedTarget, ...(movedConf ?? { text: "确认框没有出现" }) }));
      let movedAfter = null;
      if (movedConf) {
        await dpage.click("#lt-confirm [data-ok]");
        await waitClosed();
        await eventually(() => !document.querySelector("#page-body .actions-row #btn-restore"), null, 15000);
        movedAfter = (await api(`/api/memories/${moved}`)).json;
      }
      const movedRespRow = restoreStatus === 200 ? await restoreRow : null;
      check("归档面：确认恢复后类型与所属范围保持归档后的值、行离开归档态回到目标状态（应答行与重读的行都核）",
        !!movedAfter && !!movedRespRow && movedAfter.type === "episodic" && movedAfter.scope === "team:other"
          && movedTarget !== "archived" && !!movedTarget && movedAfter.status === movedTarget
          && movedRespRow.type === "episodic" && movedRespRow.scope === "team:other" && movedRespRow.status === movedTarget,
        JSON.stringify({ row: pick(movedAfter), resp: pick(movedRespRow), movedTarget }));

      // 禁用确认文案：说可在详情页恢复，不再说「再启用」
      let disableConf = { text: "（行没有回到启用，禁用按钮不在）" };
      if (backToActive) {
        await dpage.click("#btn-archive");
        if (await dialogOpen()) {
          disableConf = await readDialog();
          await dpage.click("#lt-confirm [data-cancel]");
          await waitClosed();
        }
      }
      check("归档面：禁用确认文案说「可在详情页恢复」、不再说「再启用」",
        disableConf.text.includes("恢复") && !disableConf.text.includes("再启用"), disableConf.text);

      // 没有可恢复的版本：版本链为空（取数失败的降级同形）与每条快照都是
      // 归档态 / 解析失败——两种都不出「恢复」（把版本链应答改写成这两种形态）；
      // plain 此刻是归档态（恢复没成时它本就还在归档态——幂等归档）
      await setRow(plain, "archived");
      const versionUrl = `**/api/memories/${plain}/versions`;
      for (const [label, chain] of [
        ["版本链为空", []],
        ["快照都是归档态或解析失败", [
          { version_no: 2, actor: "human:root", reason: "r", at: "2026-01-01T00:00:00Z", snapshot: null },
          { version_no: 1, actor: "human:root", reason: "s", at: "2026-01-01T00:00:00Z", snapshot: { status: "archived" } },
        ]],
      ]) {
        await dpage.route(versionUrl, (route) => route.fulfill({
          status: 200, contentType: "application/json", body: JSON.stringify(chain),
        }));
        await openDetail(plain);
        const noRevive = await head();
        check(`归档面：${label}的归档行不出「恢复」`,
          !noRevive.buttons.includes("btn-restore") && !noRevive.buttons.includes("btn-enable"), JSON.stringify(noRevive.buttons));
        await dpage.unroute(versionUrl);
      }
      // 对照：同一行放行真实版本链 → 「恢复」回来（上面的「不出」是版本链判定的
      // 结果，不是按钮根本没渲染过）
      await openDetail(plain);
      check("归档面：同一行放行真实版本链后「恢复」回来",
        (await head()).buttons.includes("btn-restore"), "");

      // 自动提炼归档的行：dream 归档没有翻案记忆（置顶是唯一豁免）——恢复确认
      // 带警示（恢复不撤置顶——警示直接说「请置顶」，不再说「恢复之后再置顶」）。
      // 浏览器级造不出 dream 的归档留痕（REST 的 actor 是账号），把版本链
      // 应答里归档那条快照改写成 actor=dream；放行真实应答后警示消失（对照）
      await dpage.route(versionUrl, async (route) => {
        const resp = await route.fetch();
        const body = await resp.json();
        for (const x of body) if (x.snapshot?.status && x.snapshot.status !== "archived") {
          x.actor = "dream"; x.reason = "upgraded to 01mdreamsemantic";
        }
        await route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify(body) });
      });
      await openDetail(plain);
      let dreamConf = null;
      if (await eventually(() => !!document.querySelector("#page-body .actions-row #btn-restore"), null)) {
        await dpage.click("#btn-restore");
        if (await dialogOpen()) {
          dreamConf = await readDialog();
          await dpage.click("#lt-confirm [data-cancel]");
          await waitClosed();
        }
      }
      check("归档面：自动提炼归档的行——恢复确认带归档原因与「可能再次归档、要长期保留请置顶」的警示；不出「恢复会撤回归档后的置顶」",
        !!dreamConf && dreamConf.text.includes("归档原因：upgraded to 01mdreamsemantic")
          && dreamConf.text.includes("自动提炼") && dreamConf.text.includes("可能再次归档")
          && dreamConf.text.includes("请置顶") && !dreamConf.text.includes("恢复之后再置顶")
          && !dreamConf.text.includes("撤回") && dreamConf.danger === false,
        dreamConf?.text ?? "确认框没有出现");
      await dpage.unroute(versionUrl);
      await openDetail(plain);
      const plainAgain = await head();
      let plainConfAgain = null;
      if (has(plainAgain, "btn-restore")) {
        await dpage.click("#btn-restore");
        if (await dialogOpen()) {
          plainConfAgain = await readDialog();
          await dpage.click("#lt-confirm [data-cancel]");
          await waitClosed();
        }
      }
      check("归档面：同一行放行真实版本链后恢复确认不再带自动提炼的警示（对照）",
        !!plainConfAgain && !plainConfAgain.text.includes("自动提炼")
          && plainConfAgain.text.includes("归档原因：status change via REST"),
        plainConfAgain?.text ?? "确认框没有出现");

      // 矛盾态的提案行：详情页带「提案」tag、tooltip 说不会被应用；审核页
      // 矛盾段同一文案
      const tTarget4 = await mk("归档面 · 矛盾态提案的目标");
      await approve(tTarget4);
      const prC = await editProposal(tTarget4, "进矛盾段的提案内容，长度足够通过校验");
      await setRow(prC, "conflict");
      await openDetail(prC);
      const conflicted = await head();
      const conflictedTip = conflicted.tags.find(([tx]) => tx.includes("提案"))?.[1] ?? "";
      check("归档面：矛盾态的提案行在详情页带「提案」tag，tooltip 说不会被应用、不是将来时",
        conflicted.tags.some(([tx]) => tx.includes("提案")) && conflictedTip.includes("不会被应用")
          && !conflictedTip.includes("批准将"), JSON.stringify(conflicted));
      await dpage.goto(base + "/app/review");
      const conflictRowShown = await eventually((x) =>
        !!document.querySelector(`button[data-status="active"][data-id="${x}"]`), prC);
      const rowTip = conflictRowShown ? await dpage.$eval(`button[data-status="active"][data-id="${prC}"]`,
        (b) => b.closest("tr").querySelector(".lt-tag[title]")?.getAttribute("title") ?? "") : "";
      check("归档面：审核页矛盾段的提案行 tooltip 同样说不会被应用",
        conflictRowShown && rowTip.includes("不会被应用") && !rowTip.includes("批准将"), rowTip || "行没出现");
      // 收尾：本段造的两条提案行离开待审面与矛盾面——后面的批量段按待审段首页
      // 全选，多一条在途行会改变那一页的选择集
      await setRow(prU, "archived");
      await setRow(prC, "archived");

      // 版本链「回滚到此版」的确认点明状态变化：带指针的归档行回滚到待审态快照 =
      // 重新是在途提案——不能只像是一次无变化的内容回退（取消，不发请求）
      await openDetail(prU);
      posts.length = 0;
      let rbConf = null;
      if (await eventually(() => !!document.querySelector("[data-rb]"), null)) {
        const vno = await dpage.$eval("[data-rb]", (b) => b.dataset.rb);
        await dpage.click(`[data-rb="${vno}"]`);
        if (await dialogOpen()) {
          rbConf = await readDialog();
          await dpage.click("#lt-confirm [data-cancel]");
          await waitClosed();
        }
      }
      check("归档面：版本链「回滚到此版」的确认点明状态将变为待审、带指针的行追加「重新进入待审面」的备注；取消不发请求",
        !!rbConf && rbConf.text.includes("状态也将由「禁用」变为「待审」") && rbConf.text.includes("重新进入待审面")
          && posts.length === 0,
        JSON.stringify({ ...(rbConf ?? { text: "确认框没有出现" }), posts }));

      // 版本链「回滚到此版」的请求同样带前置条件：目标版本是链上最新一条（第二次编辑
      // 之前的状态）——请求体带页面看到的链上最新快照号，回滚 200、标题回到第一次编辑后
      const rbRow = await mk("归档面 · 版本链回滚的行");
      await approve(rbRow);
      const rbEdit1 = await api(`/api/memories/${rbRow}`, { method: "PATCH", body: JSON.stringify({ title: "版本链回滚 · 第一次改的标题" }) });
      const rbEdit2 = await api(`/api/memories/${rbRow}`, { method: "PATCH", body: JSON.stringify({ title: "版本链回滚 · 第二次改的标题" }) });
      const rbLatest = (await api(`/api/memories/${rbRow}/versions`)).json.at(-1)?.version_no;
      resetWrites();
      await openDetail(rbRow);
      const rbOfferedRow = await dpage.$$eval("[data-rb]", (els) => els.map((b) => Number(b.dataset.rb)));
      if (rbOfferedRow.includes(rbLatest)) {
        await dpage.click(`[data-rb="${rbLatest}"]`);
        if (await dialogOpen()) {
          await dpage.click("#lt-confirm [data-ok]");
          await waitClosed();
        }
      }
      await eventually((x) => document.querySelector("#page-body .lt-card .lt-card-head span")?.textContent?.trim() === x,
        "版本链回滚 · 第一次改的标题");
      const rbAfter = (await api(`/api/memories/${rbRow}`)).json;
      check("归档面：版本链「回滚到此版」确认后——请求体带链上最新快照号、回滚 200、内容回到目标版本之前的那一版",
        rbEdit1.status === 200 && rbEdit2.status === 200 && rbLatest === 3 && rbOfferedRow.includes(rbLatest)
          && rollbackStatus === 200 && posts.length === 1 && posts[0] === `/api/memories/${rbRow}/rollback/${rbLatest}`
          && JSON.parse(rbBodies.at(-1) ?? "null")?.expected_latest_version === rbLatest
          && rbAfter.title === "版本链回滚 · 第一次改的标题",
        JSON.stringify({ posts, rollbackStatus, body: rbBodies.at(-1), title: rbAfter.title, rbLatest }));

      // 恢复的前置条件：页面打开之后、点确认之前，这条归档行被别处改过（置顶一次，
      // 版本链多一条）。恢复请求带页面看到的旧快照号，服务端答 409、什么都不写；页面
      // 提示并重读本行，行仍是归档态、不出「已恢复」
      const racedRow = await mk("归档面 · 确认期间被改过的归档行");
      await approve(racedRow);
      await setRow(racedRow, "archived");
      await openDetail(racedRow);
      const racedSeen = await eventually(() => !!document.querySelector("#page-body .actions-row #btn-restore"), null, 8000);
      const racedSeenLatest = (await api(`/api/memories/${racedRow}/versions`)).json.at(-1)?.version_no;
      const racedPin = await api(`/api/memories/${racedRow}`, { method: "PATCH", body: JSON.stringify({ pinned: true }) });
      const racedChainLen = (await api(`/api/memories/${racedRow}/versions`)).json.length;
      resetWrites();
      let racedGets = 0;
      const onRacedGet = (req) => {
        if (req.method() === "GET" && req.url().endsWith(`/api/memories/${racedRow}`)) racedGets += 1;
      };
      dpage.on("request", onRacedGet);
      // 有意制造的 409：在「无 4xx-5xx」守卫上放行本路径，用完即撤（8d 同款）
      const racedPath = `/api/memories/${racedRow}/restore`;
      allow4xx.add(racedPath);
      let racedTipPromise = Promise.resolve("");
      if (racedSeen) {
        await dpage.click("#btn-restore");
        if (await dialogOpen()) {
          // 轻提示 2.8 秒即散：先起等待、再点确认
          racedTipPromise = readTip();
          await dpage.click("#lt-confirm [data-ok]");
          await waitClosed();
        }
      }
      const racedTip = await racedTipPromise;
      // 提示条逐条叠放、各自 2.8 秒即散：「不出『已恢复』」要看过这条流程里出现过的每一条——
      // 首条出现后再轮询约 2 秒取并集（成功提示要等 restoreArchived 回 true 之后才发，晚于首条）
      const racedTips = new Set([racedTip]);
      for (let i = 0; i < 20; i += 1) {
        for (const tx of await dpage.evaluate(() =>
          [...document.querySelectorAll("#lt-message .item")].map((n) => n.textContent ?? ""))) racedTips.add(tx);
        await dpage.waitForTimeout(100);
      }
      // 重读的页面信号：别处那次置顶跟到页面上（置顶按钮变成「取消置顶」）；软等待——
      // 不成立落在下面的断言上（清晰的红），不让套件异常中止
      const racedReloaded = await eventually(() =>
        document.querySelector("#page-body .actions-row #btn-pin")?.textContent?.includes("取消置顶"), null);
      dpage.off("request", onRacedGet);
      allow4xx.delete(racedPath);
      const racedAfter = (await api(`/api/memories/${racedRow}`)).json;
      check("归档面：确认之前行被别处改过——恢复请求带页面看到的旧快照号、服务端答 409",
        racedSeen && racedPin.status === 200 && racedChainLen === racedSeenLatest + 1 && restoreStatus === 409
          && posts.length === 1 && posts[0] === racedPath
          && JSON.parse(restoreBodies.at(-1) ?? "null")?.expected_latest_version === racedSeenLatest,
        JSON.stringify({ racedSeenLatest, racedChainLen, posts, restoreStatus, body: restoreBodies.at(-1) }));
      check("归档面：409 → 页面提示「确认期间被改过、没有恢复」并重读本行（这条流程里不出「已恢复」、不出「没有回滚」）",
        /被改过，没有恢复/.test(racedTip) && ![...racedTips].some((x) => /已恢复/.test(x))
          && ![...racedTips].some((x) => /没有回滚/.test(x)) && racedReloaded && racedGets >= 1,
        JSON.stringify({ tip: racedTip, tips: [...racedTips], gets: racedGets, reloaded: racedReloaded }));
      check("归档面：409 之后行仍是归档态、版本链没有多出回滚那一条",
        racedAfter.status === "archived" && racedAfter.pinned === true
          && (await api(`/api/memories/${racedRow}/versions`)).json.length === racedChainLen,
        JSON.stringify({ status: racedAfter.status, pinned: racedAfter.pinned }));
      await api(`/api/memories/${racedRow}`, { method: "PATCH", body: JSON.stringify({ pinned: false }) });

      // 加载时两次读之间落进一次写：版本链请求到达时先扣住、经接口置顶这条行（落一条快照）再放行。
      // 详情页先取版本链、再取行——取回的是置顶之后的行；令牌（链上最新号）不晚于它所对照的那次
      // 行读：页面看得到那次置顶，确认按它算，请求带相符的期望值照常 200、置顶留在行上（恢复不撤回
      // 归档后的编辑）。两样并行取（终审前的实现）会是「旧行 + 新令牌」——页面看不到置顶、
      // 确认框照常发出；那时若恢复还撤回置顶，就是悄悄撤掉
      const loadRace = await mk("归档面 · 加载时两次读之间落进一次写的行");
      await approve(loadRace);
      await setRow(loadRace, "archived");
      const loadRaceSeen = (await api(`/api/memories/${loadRace}/versions`)).json.length;
      let loadRacePin = null;
      const loadRaceVersions = `**/api/memories/${loadRace}/versions`;
      const holdVersions = async (route) => {
        await new Promise((r) => setTimeout(r, 150)); // 行读若与链读并行，此刻早已返回
        loadRacePin = await api(`/api/memories/${loadRace}`, { method: "PATCH", body: JSON.stringify({ pinned: true }) });
        await route.continue();
      };
      await dpage.route(loadRaceVersions, holdVersions);
      await openDetail(loadRace);
      await dpage.unroute(loadRaceVersions, holdVersions);
      // 页面信号：那次置顶跟到了页面上（置顶按钮是「取消置顶」）
      const loadRacePinned = await eventually(() =>
        document.querySelector("#page-body .actions-row #btn-pin")?.textContent?.includes("取消置顶"), null, 8000);
      resetWrites();
      let loadRaceDialog = null;
      // 软等待：恢复入口在场才点（缺席落在下面的断言上——不让套件等满点击超时后异常中止、丢掉其后的断言）
      const loadRaceEntry = await eventually(() => !!document.querySelector("#page-body .actions-row #btn-restore"), null, 8000);
      if (loadRaceEntry) {
        await dpage.click("#btn-restore");
        if (await dialogOpen()) {
          loadRaceDialog = await readDialog();
          await dpage.click("#lt-confirm [data-ok]");
          await waitClosed();
        }
      }
      // 恢复请求在确认框关掉之后才发出：等到它的应答（最多 10 秒；等不到落在下面的断言上）
      for (let i = 0; i < 100 && restoreStatus === null; i += 1) await dpage.waitForTimeout(100);
      const loadRaceChain = (await api(`/api/memories/${loadRace}/versions`)).json.length;
      const loadRaceRow = (await api(`/api/memories/${loadRace}`)).json;
      check("归档面：加载时两次读之间落进一次写——页面取回的是那次写之后的行（置顶跟到页面上）",
        loadRaceSeen === 2 && loadRacePin?.status === 200 && loadRacePinned,
        JSON.stringify({ loadRaceSeen, pin: loadRacePin?.status, pinned: loadRacePinned }));
      check("归档面：按页面上看到的那一行确认——请求带相符的期望值、恢复 200、归档后的置顶留在行上",
        loadRaceEntry && !!loadRaceDialog && !/撤回/.test(loadRaceDialog.text) && restoreStatus === 200 && posts.length === 1
          && posts[0] === `/api/memories/${loadRace}/restore`
          && JSON.parse(restoreBodies.at(-1) ?? "null")?.expected_latest_version === loadRaceSeen + 1
          && loadRaceChain === loadRaceSeen + 2 && loadRaceRow.status === "active" && loadRaceRow.pinned === true,
        JSON.stringify({ entry: loadRaceEntry, dialog: loadRaceDialog?.text, posts, restoreStatus, body: restoreBodies.at(-1), chain: loadRaceChain,
          row: pick(loadRaceRow) }));

      // 弹框期间页面重读：置顶请求在途时仍能点开恢复（置顶的应答被扣到确认框打开之后才放行，
      // 页面在弹框期间重读）——点确认时发的是弹框前看到的令牌：服务端答 409、行没被恢复。
      // 令牌若在发请求时才取（终审前的实现），带的是重读之后的新号——按没看到过的那一行确认、照常通过。
      // 置顶开关在途期间进了 busy（禁用）——点开恢复的是另一个按钮，不受影响
      const dlgRace = await mk("归档面 · 弹框期间页面重读的行");
      await approve(dlgRace);
      await setRow(dlgRace, "archived");
      const dlgSeen = (await api(`/api/memories/${dlgRace}/versions`)).json.length; // 批准、归档各落一条
      let releasePatch = null;
      let patchFetched = false;
      const holdPatch = async (route) => {
        if (route.request().method() !== "PATCH") return route.continue();
        const resp = await route.fetch(); // 服务端已提交；应答先扣着
        patchFetched = true;
        await new Promise((r) => { releasePatch = r; });
        await route.fulfill({ response: resp });
      };
      await dpage.route(`**/api/memories/${dlgRace}`, holdPatch);
      await openDetail(dlgRace);
      await dpage.click("#page-body .actions-row #btn-pin");
      for (let i = 0; i < 100 && !patchFetched; i += 1) await dpage.waitForTimeout(100);
      resetWrites();
      // 弹框前页面上的链上最新号就是弹框前看到的那条链的长度；有意制造的 409 在「无 4xx-5xx」
      // 守卫上放行本路径，用完即撤
      const dlgPath = `/api/memories/${dlgRace}/restore`;
      allow4xx.add(dlgPath);
      let dlgOld = null;
      let dlgReloaded = false;
      let dlgNow = null; // 重读完成之后、点确认之前再读一次的确认框
      const dlgTips = new Set();
      const dlgEntry = await eventually(() => !!document.querySelector("#page-body .actions-row #btn-restore"), null, 8000);
      if (dlgEntry && patchFetched) {
        await dpage.click("#btn-restore");
        if (await dialogOpen()) {
          dlgOld = await readDialog();
          releasePatch();
          // 页面在弹框期间重读：置顶跟到页面上（置顶按钮是「取消置顶」），确认框还开着
          dlgReloaded = await eventually(() =>
            document.querySelector("#page-body .actions-row #btn-pin")?.textContent?.includes("取消置顶")
              && !!document.querySelector("#lt-confirm[open]"), null, 8000);
          // 重读完成、点确认之前再读一次确认框：正文与弹框时读到的相同——弹框期间的页面重读改不了已弹出的确认框
          dlgNow = await readDialog();
          const first = readTip();
          await dpage.click("#lt-confirm [data-ok]");
          await waitClosed();
          dlgTips.add(await first);
          // 提示条逐条叠放、各自 2.8 秒即散：取这条流程里出现过的每一条（含置顶那条成功提示）
          for (let i = 0; i < 20; i += 1) {
            for (const tx of await dpage.evaluate(() =>
              [...document.querySelectorAll("#lt-message .item")].map((n) => n.textContent ?? ""))) dlgTips.add(tx);
            await dpage.waitForTimeout(100);
          }
        }
      }
      // 恢复请求在确认框关掉之后才发出：等到它的应答（最多 10 秒；等不到落在下面的断言上）
      for (let i = 0; i < 100 && restoreStatus === null; i += 1) await dpage.waitForTimeout(100);
      const dlgAfter = (await api(`/api/memories/${dlgRace}`)).json;
      const dlgChain = (await api(`/api/memories/${dlgRace}/versions`)).json.length;
      await dpage.unroute(`**/api/memories/${dlgRace}`, holdPatch);
      allow4xx.delete(dlgPath);
      check("归档面：弹框期间页面重读——重读改不了已弹出的确认框（重读完成之后、点确认之前读到的正文与弹框时相同），重读完成时确认框还开着",
        patchFetched && dlgEntry && !!dlgOld && dlgReloaded && !!dlgNow && dlgNow.text === dlgOld.text && dlgNow.danger === dlgOld.danger,
        JSON.stringify({ patchFetched, entry: dlgEntry, dialog: dlgOld?.text, afterReload: dlgNow?.text, reloaded: dlgReloaded }));
      check("归档面：弹框期间页面重读——点确认发的是弹框前看到的令牌、服务端答 409、页面提示并重读（这条流程里不出「已恢复」、不出「没有回滚」）",
        restoreStatus === 409 && posts.length === 1 && posts[0] === dlgPath
          && JSON.parse(restoreBodies.at(-1) ?? "null")?.expected_latest_version === dlgSeen
          && [...dlgTips].some((x) => /被改过，没有恢复/.test(x)) && ![...dlgTips].some((x) => /已恢复/.test(x))
          && ![...dlgTips].some((x) => /没有回滚/.test(x)),
        JSON.stringify({ status: restoreStatus, posts, body: restoreBodies.at(-1), tips: [...dlgTips] }));
      check("归档面：409 之后行仍是归档态（置顶留在行上）、版本链没有多出回滚那一条",
        dlgAfter.status === "archived" && dlgAfter.pinned === true && dlgChain === dlgSeen + 1,
        JSON.stringify({ status: dlgAfter.status, pinned: dlgAfter.pinned, chain: dlgChain, seen: dlgSeen }));

      // 加载时写落在版本链读之后、行读之前：行读请求到达时先扣住、经接口置顶这条行（落一条快照）再
      // 放行。令牌取自放行之前的版本链（旧号），行读取回的却是置顶之后的行——页面看得到那次置顶、
      // 请求带的还是旧号：服务端答 409（假过期）、什么都不写，页面提示并重读本行。
      // 这是「令牌不晚于行读」的代价面：多一次重读，换的是不按没看到过的那一行确认
      const rowRace = await mk("归档面 · 加载时写落在链读之后的行");
      await approve(rowRace);
      await setRow(rowRace, "archived");
      const rowRaceSeen = (await api(`/api/memories/${rowRace}/versions`)).json.length; // 批准、归档各落一条
      let rowRacePin = null;
      const rowRaceRoute = `**/api/memories/${rowRace}`;
      const holdRow = async (route) => {
        if (route.request().method() !== "GET") return route.continue();
        rowRacePin = await api(`/api/memories/${rowRace}`, { method: "PATCH", body: JSON.stringify({ pinned: true }) });
        await route.continue();
      };
      await dpage.route(rowRaceRoute, holdRow);
      await openDetail(rowRace);
      await dpage.unroute(rowRaceRoute, holdRow);
      // 页面信号：那次置顶跟到了页面上（置顶按钮是「取消置顶」）
      const rowRacePinned = await eventually(() =>
        document.querySelector("#page-body .actions-row #btn-pin")?.textContent?.includes("取消置顶"), null, 8000);
      resetWrites();
      const rowRacePath = `/api/memories/${rowRace}/restore`;
      allow4xx.add(rowRacePath); // 有意制造的 409：在「无 4xx-5xx」守卫上放行本路径，用完即撤
      let rowRaceDialog = null;
      let rowRaceTipPromise = Promise.resolve("");
      // 软等待：恢复入口在场才点（缺席落在下面的断言上——不让套件等满点击超时后异常中止）
      const rowRaceEntry = await eventually(() => !!document.querySelector("#page-body .actions-row #btn-restore"), null, 8000);
      if (rowRaceEntry) {
        await dpage.click("#btn-restore");
        if (await dialogOpen()) {
          rowRaceDialog = await readDialog();
          rowRaceTipPromise = readTip(); // 轻提示 2.8 秒即散：先起等待、再点确认
          await dpage.click("#lt-confirm [data-ok]");
          await waitClosed();
        }
      }
      const rowRaceTip = await rowRaceTipPromise;
      // 提示条逐条叠放、各自 2.8 秒即散：「不出『已恢复』」要看过这条流程里出现过的每一条
      const rowRaceTips = new Set([rowRaceTip]);
      for (let i = 0; i < 20; i += 1) {
        for (const tx of await dpage.evaluate(() =>
          [...document.querySelectorAll("#lt-message .item")].map((n) => n.textContent ?? ""))) rowRaceTips.add(tx);
        await dpage.waitForTimeout(100);
      }
      // 重读的页面信号：版本链表格多出置顶那一条
      const rowRaceReloaded = await eventually((n) =>
        document.querySelectorAll("#page-body table tbody tr").length === n, rowRaceSeen + 1, 8000);
      allow4xx.delete(rowRacePath);
      const rowRaceAfter = (await api(`/api/memories/${rowRace}`)).json;
      const rowRaceChain = (await api(`/api/memories/${rowRace}/versions`)).json.length;
      check("归档面：加载时写落在链读之后——页面取回的是那次写之后的行（置顶跟到页面上）",
        rowRaceSeen === 2 && rowRacePin?.status === 200 && rowRacePinned,
        JSON.stringify({ rowRaceSeen, pin: rowRacePin?.status, pinned: rowRacePinned }));
      check("归档面：令牌旧、行新——请求带旧快照号、服务端答 409、页面提示并重读本行（这条流程里不出「已恢复」、不出「没有回滚」）",
        rowRaceEntry && !!rowRaceDialog && restoreStatus === 409
          && posts.length === 1 && posts[0] === rowRacePath
          && JSON.parse(restoreBodies.at(-1) ?? "null")?.expected_latest_version === rowRaceSeen
          && [...rowRaceTips].some((x) => /被改过，没有恢复/.test(x)) && ![...rowRaceTips].some((x) => /已恢复/.test(x))
          && ![...rowRaceTips].some((x) => /没有回滚/.test(x))
          && rowRaceReloaded,
        JSON.stringify({ entry: rowRaceEntry, dialog: rowRaceDialog?.text, posts, status: restoreStatus, body: restoreBodies.at(-1), tips: [...rowRaceTips], reloaded: rowRaceReloaded }));
      check("归档面：假过期重读之后行仍是归档态、置顶留在行上、版本链没有多出回滚那一条",
        rowRaceAfter.status === "archived" && rowRaceAfter.pinned === true && rowRaceChain === rowRaceSeen + 1,
        JSON.stringify({ status: rowRaceAfter.status, pinned: rowRaceAfter.pinned, chain: rowRaceChain, seen: rowRaceSeen }));
      await api(`/api/memories/${rowRace}`, { method: "PATCH", body: JSON.stringify({ pinned: false }) });

      // 首次加载行读失败（行的 id 不存在，真实应答 404）：页面主体是一张空态而不是停在骨架上；
      // 原因在顶部横幅里（guard 写的服务端文案），空态只说状态。有意打开一个不存在的行——行读与
      // 版本链读两个路径都在「无 4xx-5xx」守卫上放行，用完即撤
      const goneView = async () => dpage.evaluate(() => ({
        empty: document.querySelector("#page-body .lt-empty")?.textContent?.trim() ?? null,
        skeleton: document.querySelectorAll("#page-body .skeleton").length,
        banner: document.querySelector("#lt-alert")?.style.display ?? "",
        bannerText: document.querySelector("#lt-alert [data-text]")?.textContent ?? "",
      }));
      const goneId = "01NOPE-gone-detail";
      const gonePaths = [`/api/memories/${goneId}`, `/api/memories/${goneId}/versions`];
      for (const p of gonePaths) allow4xx.add(p);
      await dpage.goto(base + `/app/memories/detail?id=${goneId}`);
      const goneSettled = await eventually(() => !!document.querySelector("#page-body .lt-empty"), null, 8000);
      await drain(dpage); // 与主读并行的 /versions 读可能还在途：落定之后再读画面、撤白名单
      const gone = await goneView();
      for (const p of gonePaths) allow4xx.delete(p);
      check("详情页首次加载：行读答 404——页面主体是「未找到该记忆」的空态、骨架不在、原因在顶部横幅里",
        goneSettled && gone.empty === "未找到该记忆" && gone.skeleton === 0 && gone.banner === "flex" && /HTTP 404/.test(gone.bannerText),
        JSON.stringify({ settled: goneSettled, ...gone }));

      // 首次加载行读答 500（把行读应答改写一次）：空态说「加载失败」——不是「未找到」；原因在横幅里
      const failPath = `/api/memories/${plain}`;
      allow4xx.add(failPath);
      let failArm = true;
      const failRoute = async (route) => {
        if (!failArm || route.request().method() !== "GET") return route.continue();
        failArm = false;
        await route.fulfill({ status: 500, contentType: "application/json", body: JSON.stringify({ error: "detail load probe" }) });
      };
      await dpage.route(`**${failPath}`, failRoute);
      await dpage.goto(base + `/app/memories/detail?id=${plain}`);
      const failSettled = await eventually(() => !!document.querySelector("#page-body .lt-empty"), null, 8000);
      await drain(dpage); // 并行的 /versions 读落定之后再读画面、撤路由与白名单
      const fail = await goneView();
      await dpage.unroute(`**${failPath}`, failRoute);
      allow4xx.delete(failPath);
      check("详情页首次加载：行读答 500——空态说「加载失败」（不说「未找到」；带「重试」按钮，文案以其起头）、骨架不在、原因在顶部横幅里",
        failSettled && /^加载失败/.test(fail.empty ?? "") && fail.skeleton === 0 && fail.banner === "flex" && /HTTP 500/.test(fail.bannerText),
        JSON.stringify({ settled: failSettled, ...fail }));

      // 首次加载行读答 403（把行读应答改写一次——在场但没有读权的行，服务端答的就是 403）：空态说「无权查看」
      // ——有没有登录身份不改变结果；「未找到」只留给 404、其余失败才是「加载失败」；原因在横幅里
      const deniedPath = `/api/memories/${plain}`;
      allow4xx.add(deniedPath);
      let deniedArm = true;
      const deniedRoute = async (route) => {
        if (!deniedArm || route.request().method() !== "GET") return route.continue();
        deniedArm = false;
        await route.fulfill({ status: 403, contentType: "application/json", body: JSON.stringify({ error: "detail denied probe" }) });
      };
      await dpage.route(`**${deniedPath}`, deniedRoute);
      await dpage.goto(base + `/app/memories/detail?id=${plain}`);
      const deniedSettled = await eventually(() => !!document.querySelector("#page-body .lt-empty"), null, 8000);
      await drain(dpage); // 并行的 /versions 读落定之后再读画面、撤路由与白名单
      const denied = await goneView();
      await dpage.unroute(`**${deniedPath}`, deniedRoute);
      allow4xx.delete(deniedPath);
      check("详情页首次加载：行读答 403——空态说「无权查看」（「未找到」只留给 404）、骨架不在、原因在顶部横幅里",
        deniedSettled && denied.empty === "无权查看" && denied.skeleton === 0 && denied.banner === "flex" && /HTTP 403/.test(denied.bannerText),
        JSON.stringify({ settled: deniedSettled, ...denied }));

      // URL 没带 id：页面主体不再是空白——同一张「未找到该记忆」的空态；没有横幅（没有失败可言）；副标题照旧提示缺少编号参数
      await dpage.goto(base + "/app/memories/detail");
      const noIdSettled = await eventually(() => !!document.querySelector("#page-body .lt-empty"), null, 8000);
      const noId = await goneView();
      const noIdSub = await dpage.evaluate(() =>
        document.querySelector("#page-actions")?.parentElement?.querySelector("p.sub")?.textContent ?? "");
      check("详情页首次加载：URL 没带 id——页面主体是「未找到该记忆」的空态、骨架不在、没有横幅（副标题照旧提示缺少编号参数）",
        noIdSettled && noId.empty === "未找到该记忆" && noId.skeleton === 0 && noId.banner === "none" && noIdSub === "缺少编号参数",
        JSON.stringify({ settled: noIdSettled, ...noId, sub: noIdSub }));

      // 重读失败而页面仍有旧行：置顶开关触发一次重读，行读被改写成 500 一次——旧行一直留在屏上（不出空态、没有骨架），
      // 原因在顶部横幅里。置顶那一次写已经落下，页面留着的是它之前的行
      const reread = await mk("重读失败 · 页面仍有旧行");
      const rereadPath = `/api/memories/${reread}`;
      allow4xx.add(rereadPath);
      let rereadArm = true;
      const rereadRoute = async (route) => {
        if (!rereadArm || route.request().method() !== "GET") return route.continue();
        rereadArm = false;
        await route.fulfill({ status: 500, contentType: "application/json", body: JSON.stringify({ error: "detail reread probe" }) });
      };
      await openDetail(reread); // 先让页面正常加载——拦截挂在加载之后，只改写开关触发的那一次重读
      await dpage.route(`**${rereadPath}`, rereadRoute);
      await dpage.click("#page-body .actions-row #btn-pin");
      // 横幅与失败出口的重渲染在同一个任务里先后落定：等到横幅出现，页面主体就是它的终态
      const rereadBanner = await eventually((needle) => {
        const el = document.querySelector("#lt-alert");
        return el?.style.display === "flex" && (el.querySelector("[data-text]")?.textContent ?? "").includes(needle);
      }, "detail reread probe", 8000);
      await drain(dpage); // 重读期间并行发出的读落定之后再读画面、撤路由与白名单
      const rereadView = await goneView();
      const rereadRow = await dpage.evaluate(() => !!document.querySelector("#page-body .actions-row #btn-edit"));
      await dpage.unroute(`**${rereadPath}`, rereadRoute);
      allow4xx.delete(rereadPath);
      await api(rereadPath, { method: "PATCH", body: JSON.stringify({ pinned: false }) });
      check("详情页重读失败：旧行一直留在屏上（不出空态、没有骨架），原因在顶部横幅里",
        rereadBanner && rereadRow && rereadView.skeleton === 0 && rereadView.empty !== "未找到该记忆" && rereadView.empty !== "加载失败",
        JSON.stringify({ seen: rereadBanner, row: rereadRow, ...rereadView }));

      // 英文：标注与按钮都是英文（防漏译上屏裸键）
      await dpage.context().addCookies([{ name: "lt-lang", value: "en", url: base }]);
      await openDetail(pr2.json.id);
      const enDone = await head();
      check("归档面：英文下终态标注是「Applied」、恢复入口不出现",
        enDone.tags.some(([tx]) => tx === "Applied") && !enDone.buttons.includes("btn-restore"), JSON.stringify(enDone.tags));
      // 英文：首次加载行读 404 的空态是英文
      const enGoneId = "01NOPE-gone-detail-en";
      const enGonePaths = [`/api/memories/${enGoneId}`, `/api/memories/${enGoneId}/versions`];
      for (const p of enGonePaths) allow4xx.add(p);
      await dpage.goto(base + `/app/memories/detail?id=${enGoneId}`);
      const enGoneSettled = await eventually(() => !!document.querySelector("#page-body .lt-empty"), null, 8000);
      await drain(dpage); // 与主读并行的 /versions 读可能还在途：落定之后再读画面、撤白名单
      const enGoneText = await dpage.textContent("#page-body .lt-empty").catch(() => null);
      for (const p of enGonePaths) allow4xx.delete(p);
      check("详情页首次加载：英文下行读 404 的空态是「Memory not found」",
        enGoneSettled && enGoneText?.trim() === "Memory not found", JSON.stringify({ settled: enGoneSettled, text: enGoneText }));
      // 状态列回到待审的已应用行在英文下同样不出批准入口，卡片说明是英文
      await openDetail(rv);
      await eventually(() => !!document.querySelector("#page-body .actions-row #btn-edit"), null);
      const enRvHead = await head();
      check("已应用守卫：英文下头部是「Applied」、不出「批准启用」、卡片说明点明不能再批准",
        enRvHead.tags.some(([tx]) => tx === "Applied") && !enRvHead.buttons.includes("btn-approve")
          && (await dpage.textContent("#page-body")).includes("cannot be approved again"),
        JSON.stringify(enRvHead));
      // 收尾：复活的行经通用状态翻转归档（卡片说明指的出路就是它）；后面「第 1 页全选」的
      // 批量段不再靠分页把它隔在外页
      await setRow(rv, "archived", "已应用守卫：收尾");
      const rvClosed = (await api(`/api/memories/${rv}`)).json;
      check("已应用守卫：复活的行可以经通用状态翻转归档（卡片说明指的出路）",
        rvClosed.status === "archived", JSON.stringify({ status: rvClosed.status }));
      await openDetail(plain);
      const restoreBtn = await dpage.$("#btn-restore");
      check("归档面：英文下归档行的主操作是「Restore」",
        !!restoreBtn && (await dpage.$eval("#btn-restore", (b) => b.textContent.trim())) === "Restore",
        restoreBtn ? "" : "没有「恢复」按钮");
      // 英文：恢复确认的正文——恢复为 Active、归档后的修改保留、不带版本号（取消，不发请求）
      let enConf = null;
      if (restoreBtn) {
        await dpage.click("#btn-restore");
        if (await dialogOpen()) {
          enConf = await readDialog();
          await dpage.click("#lt-confirm [data-cancel]");
          await waitClosed();
        }
      }
      check("归档面：英文下恢复确认写明「Restore to Active?」与归档后的修改保留、不带版本号",
        !!enConf && enConf.text.includes("Restore to Active?") && enConf.text.includes("Edits made after archiving are kept")
          && !/v\d+/.test(enConf.text) && enConf.danger === false,
        enConf?.text ?? "确认框没有出现");
      await dpage.screenshot({ path: path.join(shots, "archive-restore-en.png"), fullPage: true });
      await dpage.context().close();
    }
    // 10) 审核页批准入口的知情确认：单条批准在途提案 = 详情页
    // 同一份确认（点明目标与置顶态、目标置顶转 danger、请求带前置条件键）；
    // 普通待审行不带键；409 提示并重读；批量批准——目标置顶的提案不进批量、
    // 其余提案带「期望未置顶」、确认期间目标被置顶的逐条 stale 并提示
    const tPlain = await mk("审核页 · 未置顶目标的提案目标");
    await approve(tPlain);
    const prPlain = await api(`/api/memories/${tPlain}/edit-proposal`, {
      method: "POST",
      body: JSON.stringify({ body: "审核页单条批准验证的提案修改内容，长度足够通过校验" }),
    });
    if (prPlain.status >= 300) throw new Error("proposal seed failed " + prPlain.status + " " + prPlain.text);
    const plain2 = await mk("审核页 · 普通待审行");
    const rpage = await newPage(browser, "review-approve");
    await rpage.goto(base + (await codeLoginUrl("root")));
    await rpage.waitForSelector(".lt-sider nav");
    const posts = [];
    const gets = [];
    rpage.on("request", (req) => {
      if (req.method() === "GET") gets.push(req.url().replace(base, ""));
      if (req.method() === "POST" && /\/api\/memories\/(status-batch|[^/]+\/status)$/.test(req.url())) {
        posts.push({ url: req.url().replace(base, ""), body: JSON.parse(req.postData() ?? "{}") });
      }
    });
    // 某一行的单条读计数：弹框前 / 批量前「看一眼」的重取是静默读（`?quiet=true`——不刷该行的 last_accessed_at，
    // 应答与缺省读同形）；缺省的响读页面不该发。按 URL 原文各计各的
    const quietReads = (id) => gets.filter((u) => u === `/api/memories/${id}?quiet=true`).length;
    const loudReads = (id) => gets.filter((u) => u === `/api/memories/${id}`).length;
    // 审核页加载到指定行都在场（待审段按页取）
    const openReview = async (ids) => {
      await rpage.goto(base + "/app/review");
      await rpage.waitForSelector("td.rowlink");
      await rpage.waitForFunction((want) => want.every((id) =>
        document.querySelector(`button[data-status="active"][data-id="${id}"]`)), ids, { timeout: 15000 });
    };
    // 读当前打开的确认框 → 取消（不发请求）；peekConfirm = 点某行的「批准」+ 读
    const peekDialog = async () => {
      await rpage.waitForSelector("#lt-confirm[open]");
      const out = {
        text: await rpage.textContent("#lt-confirm .lt-confirm-text"),
        danger: await rpage.$eval("#lt-confirm [data-ok]", (b) => b.classList.contains("danger")),
        ok: await rpage.$eval("#lt-confirm [data-ok]", (b) => b.textContent.trim()),
      };
      await rpage.click("#lt-confirm [data-cancel]");
      await rpage.waitForFunction(() => !document.querySelector("#lt-confirm[open]"));
      return out;
    };
    const peekConfirm = async (id) => {
      await rpage.click(`button[data-status="active"][data-id="${id}"]`);
      return peekDialog();
    };
    // 点「批准」→ 确认 → 等该行离开待审面
    const approveRow = async (id) => {
      await rpage.click(`button[data-status="active"][data-id="${id}"]`);
      await rpage.waitForSelector("#lt-confirm[open]");
      await rpage.click("#lt-confirm [data-ok]");
      await rpage.waitForFunction((x) => !document.querySelector(`button[data-status="active"][data-id="${x}"]`),
        id, { timeout: 15000 });
    };
    // 轻提示（2.8 秒后自动移除——等待与取文本是同一次页面内求值）
    const errTip = () => rpage.waitForFunction(() =>
      document.querySelector("#lt-message .item.err")?.textContent ?? null, null, { timeout: 15000 })
      .then((h) => h.jsonValue()).catch(() => "");
    const PROPOSAL_BODY = "审核页批量批准验证的提案修改内容，长度足够通过校验";
    // 建一条 active 目标（按需置顶）并对它提一条 edit 提案
    const mkProposal = async (title, pinned) => {
      const t = await mk(title);
      await approve(t);
      if (pinned) await patchPin(t, true);
      const r = await api(`/api/memories/${t}/edit-proposal`, { method: "POST", body: JSON.stringify({ body: PROPOSAL_BODY }) });
      if (r.status >= 300) throw new Error("proposal seed failed " + r.status + " " + r.text);
      return { t, p: r.json.id };
    };
    await openReview([pr.json.id, prPlain.json.id, plain2]);
    gets.length = 0;
    const rvPlain = await peekConfirm(prPlain.json.id);
    check("审核页：单条批准在途提案 → 确认正文点明目标、确认键为「批准」、未置顶不转 danger；弹框前重取本行、不回查目标行",
      rvPlain.text.includes(`批准将改写目标 #${tPlain}`) && !rvPlain.text.includes("已置顶")
        && rvPlain.ok === "批准" && rvPlain.danger === false
        && quietReads(prPlain.json.id) === 1 && loudReads(prPlain.json.id) === 0
        && !gets.some((u) => u.split("?")[0] === `/api/memories/${tPlain}`), // 目标行一次都不读（带不带 ?quiet=true 都算）
      JSON.stringify({ rvPlain, gets }));
    await approveRow(prPlain.json.id);
    // 同一次点击内的相邻两项：approveRow 那次点击的版本链读（最后一个 V）之后紧跟着本行读
    // （整体 indexOf/lastIndexOf 比较对 [V, R, V, R] 与 [R, V, R, V] 都为真——次序反了照样绿）
    {
      const vPath = `/api/memories/${prPlain.json.id}/versions`;
      const rPath = `/api/memories/${prPlain.json.id}?quiet=true`; // 弹框前的重取是静默读
      const vi = gets.lastIndexOf(vPath);
      const ri = vi < 0 ? -1 : gets.indexOf(rPath, vi);
      check("审核页：单条批准在途提案在弹框前先读版本链、再重取本行（同一次点击内两次读相邻、链在前——静默读）",
        vi >= 0 && ri === vi + 1,
        JSON.stringify({ gets, vi, ri }));
    }
    check("审核页：单条批准在途提案的请求体带确认时看到的置顶态（未置顶）与提案内容版本（新鲜提案是 0）",
      JSON.stringify(posts.at(-1)) === JSON.stringify({ url: `/api/memories/${prPlain.json.id}/status`,
        body: { status: "active", expected_target_pinned: false, expected_proposal_version: 0 } }), JSON.stringify(posts.at(-1)));
    const rvPinned = await peekConfirm(pr.json.id);
    check("审核页：单条批准目标置顶的提案 → 确认正文点明目标与置顶态、转 danger",
      rvPinned.text.includes(`批准将改写目标 #${tTarget}`) && rvPinned.text.includes("已置顶")
        && rvPinned.danger === true && rvPinned.ok === "批准", JSON.stringify(rvPinned));
    await approveRow(pr.json.id);
    check("审核页：知情批准置顶行上的提案 → 请求体带 expected_target_pinned: true 与提案内容版本、提案应用",
      JSON.stringify(posts.at(-1)?.body) === JSON.stringify({ status: "active", expected_target_pinned: true, expected_proposal_version: 0 })
        && (await api(`/api/memories/${tTarget}`)).json.body === "提案修改后的全新内容，长度足够通过校验",
      JSON.stringify(posts.at(-1)));
    const rvRow = await peekConfirm(plain2);
    check("审核页：普通待审行走通用确认文案、不提目标、不转 danger",
      rvRow.text.includes("批准生效") && !rvRow.text.includes("改写目标") && rvRow.danger === false, JSON.stringify(rvRow));
    await approveRow(plain2);
    check("审核页：普通待审行的批准请求体不带前置条件键（wire 逐位不变）",
      JSON.stringify(posts.at(-1)?.body) === JSON.stringify({ status: "active" }), JSON.stringify(posts.at(-1)));

    // 批准在途提案的读期间按钮进 busy：弹框前读版本链、重取本行——重取被扣住时被点的「批准」disabled、
    // 文案含「执行中」；程序再点（按钮原样点）不发起第二轮读、不开框；放行后确认框出现（正文照常点明目标、
    // 目标未置顶不转 danger）；取消之后按钮恢复可用、再点照常开框。行留在待审（两次都取消）
    {
      const rvBusy = await mkProposal("审核页 · 读期间按钮进 busy 的目标", false);
      await openReview([rvBusy.p]);
      let rvBusyGate;
      const rvBusyHold = new Promise((r) => { rvBusyGate = r; });
      const rvBusyRoute = `**/api/memories/${rvBusy.p}?quiet=true`; // 扣的是弹框前的静默重取
      const rvBusyHeld = [];
      const rvBusyHandler = async (route) => {
        if (route.request().method() !== "GET") return route.continue();
        rvBusyHeld.push(route);
        await rvBusyHold; await route.continue();
      };
      const rvBusySel = `button[data-status="active"][data-id="${rvBusy.p}"]`;
      // 这条流程里的读：版本链 + 本行各算一次（第二轮读会让计数翻倍）
      const rvBusyReads = () => gets.filter((u) => u === `/api/memories/${rvBusy.p}?quiet=true` || u === `/api/memories/${rvBusy.p}/versions`).length;
      await rpage.route(rvBusyRoute, rvBusyHandler);
      gets.length = 0;
      await rpage.click(rvBusySel);
      const rvBusyHeldOk = await until(() => rvBusyHeld.length >= 1);
      const rvBusyDuring = await rpage.$eval(rvBusySel, (b) => ({ disabled: b.disabled, text: b.textContent.trim() }));
      const rvBusyReads1 = rvBusyReads();
      await rpage.evaluate((sel) => document.querySelector(sel)?.click(), rvBusySel); // 按钮原样点（禁用的按钮点不动）
      await rpage.waitForTimeout(300);
      const rvBusyMid = { reads: rvBusyReads(), dialogs: await rpage.$$eval("dialog[open]", (d) => d.length) };
      rvBusyGate();
      const rvBusyDialog = await rpage.waitForSelector("#lt-confirm[open]", { timeout: 8000 }).then(() => true, () => false);
      const rvBusyText = rvBusyDialog ? await rpage.textContent("#lt-confirm .lt-confirm-text") : "";
      if (rvBusyDialog) {
        await rpage.click("#lt-confirm [data-cancel]");
        await rpage.waitForFunction(() => !document.querySelector("#lt-confirm[open]"));
      }
      // 关框只摘掉 open 属性，恢复落在 close 事件之后的同一个任务里：等到按钮可用再读
      const rvBusyRestored = await rpage.waitForFunction((sel) => { const b = document.querySelector(sel); return !!b && !b.disabled; }, rvBusySel, { timeout: 8000 })
        .then(() => true, () => false);
      const rvBusyAfter = await rpage.$eval(rvBusySel, (b) => ({ disabled: b.disabled, text: b.textContent.trim(), focus: document.activeElement === b }));
      await rpage.unroute(rvBusyRoute, rvBusyHandler);
      // 再点照常开框（读不再扣住）：读一遍正文、取消
      const rvBusyAgain = rvBusyDialog ? await peekConfirm(rvBusy.p) : null;
      check("审核页：批准在途提案的读期间「批准」进 busy——重取被扣住时 disabled、文案含「执行中」；程序再点不发起第二轮读、不开框；放行后确认框出现；取消后按钮恢复可用（焦点回到按钮上）、再点照常开框",
        rvBusyHeldOk && rvBusyDuring.disabled === true && rvBusyDuring.text.includes("执行中")
          && rvBusyReads1 === 2 && rvBusyMid.reads === 2 && rvBusyMid.dialogs === 0
          && rvBusyDialog && rvBusyText.includes(`批准将改写目标 #${rvBusy.t}`) && !rvBusyText.includes("已置顶")
          && rvBusyRestored && rvBusyAfter.disabled === false && rvBusyAfter.text === "批准" && rvBusyAfter.focus === true
          && !!rvBusyAgain && rvBusyAgain.text === rvBusyText,
        JSON.stringify({ rvBusyHeldOk, rvBusyDuring, rvBusyReads1, rvBusyMid, rvBusyDialog, rvBusyText, rvBusyRestored, rvBusyAfter, rvBusyAgain }));
    }

    // 409：弹框前重取说「未置顶」，重取到确认之间目标被置顶——带确认时看到的
    // 置顶态发出去，服务端答 409，页面提示并重读本页
    const rvRace = await mkProposal("审核页 · 竞态目标", false);
    await openReview([rvRace.p]);
    let rvRaceArmed = true;
    await rpage.route(`**/api/memories/${rvRace.p}?quiet=true`, async (route) => {
      if (!rvRaceArmed || route.request().method() !== "GET") { await route.continue(); return; }
      rvRaceArmed = false;
      const resp = await route.fetch();
      await patchPin(rvRace.t, true);
      await route.fulfill({ response: resp });
    });
    let rvRaceStatus = 0;
    const rvOnRace = async (resp) => {
      if (resp.request().method() === "POST" && resp.url().endsWith(`/api/memories/${rvRace.p}/status`)) rvRaceStatus = resp.status();
    };
    rpage.on("response", rvOnRace);
    const rvRacePath = `/api/memories/${rvRace.p}/status`;
    allow4xx.add(rvRacePath); // 有意制造的 409：在「无 4xx-5xx」守卫上放行本路径，用完即撤
    await rpage.click(`button[data-status="active"][data-id="${rvRace.p}"]`);
    await rpage.waitForSelector("#lt-confirm[open]");
    const rvRaced = await rpage.textContent("#lt-confirm .lt-confirm-text");
    await rpage.click("#lt-confirm [data-ok]");
    const rvRaceTip = await errTip();
    const rvRaceTag = await rpage.waitForFunction((id) =>
      [...document.querySelectorAll(`tr:has(button[data-id="${id}"]) .lt-tag`)].some((s) => s.textContent.includes("目标已置顶")),
      rvRace.p, { timeout: 15000 }).then(() => true).catch(() => false);
    rpage.off("response", rvOnRace);
    await rpage.unroute(`**/api/memories/${rvRace.p}?quiet=true`);
    allow4xx.delete(rvRacePath);
    check("审核页：重取到确认之间目标被置顶 → 批准请求带确认时看到的置顶态与提案内容版本、服务端答 409",
      !rvRaced.includes("已置顶") && rvRaceStatus === 409
        && JSON.stringify(posts.at(-1)?.body) === JSON.stringify({ status: "active", expected_target_pinned: false, expected_proposal_version: 0 }),
      JSON.stringify({ rvRaceStatus, rvRaced, post: posts.at(-1) }));
    check("审核页：409 → 页面提示确认期间被改过并重读本页（行上带「目标已置顶」tag）",
      /确认期间被改过/.test(rvRaceTip ?? "") && rvRaceTag, JSON.stringify({ rvRaceTip, rvRaceTag }));

    // 重取到确认之间提案正文被改：弹框前先读版本链（令牌 0）、再重取本行——扣住这次重取，
    // 按真实数据取回之后、响应抵达页面之前把提案正文 PATCH 掉。确认发出的仍是令牌 0，
    // 服务端答 409，页面提示并重读本页（提案仍在途、链上 v1、目标未改写）。令牌若取自
    // 弹框之后、或根本不带键——请求照常通过、提案被应用（软等待：红阶段没有 err 轻提示）
    const vrRace = await mkProposal("审核页 · 提案内容版本竞态目标", false);
    await openReview([vrRace.p]);
    let vrArmed = true;
    await rpage.route(`**/api/memories/${vrRace.p}?quiet=true`, async (route) => {
      if (!vrArmed || route.request().method() !== "GET") { await route.continue(); return; }
      vrArmed = false;
      const resp = await route.fetch();
      await api(`/api/memories/${vrRace.p}`, { method: "PATCH", body: JSON.stringify({ body: "审核页 · 确认之间被改过的提案内容，长度足够通过校验" }) });
      await route.fulfill({ response: resp });
    });
    let vrStatus = 0;
    const vrOn = async (resp) => {
      if (resp.request().method() === "POST" && resp.url().endsWith(`/api/memories/${vrRace.p}/status`)) vrStatus = resp.status();
    };
    rpage.on("response", vrOn);
    const vrPath = `/api/memories/${vrRace.p}/status`;
    allow4xx.add(vrPath); // 有意制造的 409：在「无 4xx-5xx」守卫上放行本路径，用完即撤
    const vrListBefore = gets.filter((u) => u.startsWith("/api/memories?status=pending")).length;
    await rpage.click(`button[data-status="active"][data-id="${vrRace.p}"]`);
    await rpage.waitForSelector("#lt-confirm[open]");
    await rpage.click("#lt-confirm [data-ok]");
    const vrTip = await errTip();
    // 重读本页：待审面重新拉取（之后行仍在场——提案没被应用）
    const vrReread = await until(() => gets.filter((u) => u.startsWith("/api/memories?status=pending")).length > vrListBefore, 15000);
    rpage.off("response", vrOn);
    await rpage.unroute(`**/api/memories/${vrRace.p}?quiet=true`);
    allow4xx.delete(vrPath);
    check("审核页：重取到确认之间提案正文被改 → 批准请求带确认时看到的令牌 0、服务端答 409、提示并重读本页（提案仍在途、链上 v1、目标未改写）",
      vrStatus === 409 && posts.at(-1)?.body?.expected_proposal_version === 0
        && /确认期间被改过/.test(vrTip ?? "") && vrReread
        && (await api(`/api/memories/${vrRace.p}`)).json.status === "pending"
        && (await api(`/api/memories/${vrRace.p}/versions`)).json.length === 1
        && (await api(`/api/memories/${vrRace.t}`)).json.body !== "审核页 · 确认之间被改过的提案内容，长度足够通过校验",
      JSON.stringify({ vrStatus, post: posts.at(-1), vrTip, vrReread }));

    // 版本链读不到 → 不批准：不出确认框、不发状态请求、提示；读恢复后照常出确认框
    const tfCase = await mkProposal("审核页 · 版本链读不到的目标", false);
    await openReview([tfCase.p]);
    const tfVersionsPath = `/api/memories/${tfCase.p}/versions`;
    allow4xx.add(tfVersionsPath); // 有意制造的 500：同上
    const tfUndo = await failNext(rpage, tfVersionsPath, 500, "probe");
    const tfPosts = posts.length;
    await rpage.click(`button[data-status="active"][data-id="${tfCase.p}"]`);
    const tfTip = await errTip();
    await rpage.waitForTimeout(300);
    const tfDialogs = await rpage.$$eval("dialog[open]", (d) => d.length);
    tfUndo();
    allow4xx.delete(tfVersionsPath);
    check("审核页：提案的版本链读不到 → 不批准（不出确认框、不发状态请求）并提示",
      /版本链读取失败/.test(tfTip ?? "") && tfDialogs === 0 && posts.length === tfPosts,
      JSON.stringify({ tfTip, tfDialogs, posts: posts.length - tfPosts }));
    // 红阶段（不读版本链）确认框已开着：先取消，下面的「读恢复后」才有框可开
    if (tfDialogs > 0) {
      await rpage.click("#lt-confirm [data-cancel]");
      await rpage.waitForFunction(() => !document.querySelector("#lt-confirm[open]"));
    }
    const tfOk = await peekConfirm(tfCase.p);
    check("审核页：版本链读恢复后 → 批准照常出确认框",
      /批准将改写目标/.test(tfOk.text), JSON.stringify(tfOk));

    // 页面加载之后提案正文被改（点击之前）：弹框前重取到的行与列表行内容不同——审核人看到的
    // 已过期：不开框、不发状态请求、提示并重读本页；提案仍在途。不比对的话令牌是点击时读的
    // 1、列表行是旧的，确认照常通过——批准的是没看到过的内容（软等待：红阶段没有 err 轻提示）
    const svCase = await mkProposal("审核页 · 加载后被改的提案的目标", false);
    await openReview([svCase.p]);
    const svPatched = await api(`/api/memories/${svCase.p}`, {
      method: "PATCH", body: JSON.stringify({ body: "审核页 · 页面加载之后被改过的提案内容，长度足够通过校验" }),
    });
    if (svPatched.status >= 300) throw new Error("proposal patch failed " + svPatched.status + " " + svPatched.text);
    const svPosts = posts.length;
    const svListBefore = gets.filter((u) => u.startsWith("/api/memories?status=pending")).length;
    await rpage.click(`button[data-status="active"][data-id="${svCase.p}"]`);
    const svTip = await errTip();
    await rpage.waitForTimeout(300);
    const svDialogs = await rpage.$$eval("dialog[open]", (d) => d.length);
    const svReread = await until(() => gets.filter((u) => u.startsWith("/api/memories?status=pending")).length > svListBefore, 15000);
    check("审核页：页面加载后提案正文被改 → 点击批准不开框、不发状态请求、提示在你看到之后被改过并重读本页（提案仍在途）",
      /在你看到之后被改过/.test(svTip ?? "") && svDialogs === 0 && posts.length === svPosts && svReread
        && (await api(`/api/memories/${svCase.p}`)).json.status === "pending",
      JSON.stringify({ svTip, svDialogs, posts: posts.length - svPosts, svReread }));
    if (svDialogs > 0) { // 红阶段的确认框：取消，不挡后面的流程
      await rpage.click("#lt-confirm [data-cancel]");
      await rpage.waitForFunction(() => !document.querySelector("#lt-confirm[open]"));
    }
    // 重读之后再点：列表行已是改过的那份——照常出确认框
    const svAgain = await peekConfirm(svCase.p);
    check("审核页：重读之后再点批准 → 照常出确认框（列表行已是改过的那份）",
      /批准将改写目标/.test(svAgain.text), JSON.stringify(svAgain));

    // 加载后目标才被置顶：弹框前重取拿到置顶态——确认带置顶提示、转 danger、请求带 true（软等待：没应用成就是断言红）
    const rvLateCase = await mkProposal("审核页 · 加载后置顶的目标", false);
    await openReview([rvLateCase.p]);
    await patchPin(rvLateCase.t, true);
    const rvLate = await peekConfirm(rvLateCase.p);
    await rpage.click(`button[data-status="active"][data-id="${rvLateCase.p}"]`);
    await rpage.waitForSelector("#lt-confirm[open]");
    await rpage.click("#lt-confirm [data-ok]");
    await rpage.waitForFunction((x) => !document.querySelector(`button[data-status="active"][data-id="${x}"]`), rvLateCase.p, { timeout: 15000 })
      .catch(() => null);
    check("审核页：加载后目标才被置顶 → 弹框前重取拿到置顶态（确认带置顶提示、转 danger、请求带 true 与提案内容版本、提案应用）",
      rvLate.text.includes("已置顶") && rvLate.danger === true
        && JSON.stringify(posts.at(-1)?.body) === JSON.stringify({ status: "active", expected_target_pinned: true, expected_proposal_version: 0 })
        && (await api(`/api/memories/${rvLateCase.t}`)).json.body === PROPOSAL_BODY,
      JSON.stringify({ rvLate, post: posts.at(-1) }));

    // 批量批准：目标置顶的提案不进批量（留在待审面）、其余提案带「期望未置顶」
    const select = async (ids) => { for (const id of ids) await rpage.check(`input[data-sel="${id}"]`); };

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
    const plain3 = await mk("审核页 · 批量普通行");
    const bPlain = await mkProposal("审核页 · 批量未置顶目标", false);
    const bPinned = await mkProposal("审核页 · 批量置顶目标", true);
    await openReview([plain3, bPlain.p, bPinned.p]);
    await select([plain3, bPlain.p, bPinned.p]);
    gets.length = 0; // 批量前后的单条读取都记在 gets 里
    await rpage.click('button[data-batch="active"]');
    const batchConf = await peekDialog();
    check("审核页：批量批准的确认正文第一行报实际发出的条数、第二行只报实际随批的在途提案、报置顶行提案条数、转 danger",
    batchConf.text.includes("将把选中的 2 条记忆置为启用") && batchConf.text.includes("其中 1 条是在途提案")
        && batchConf.text.includes("1 条的目标是置顶行，不随批量批准") && batchConf.danger === true, JSON.stringify(batchConf));
    // 当前页的行用加载时的置顶位（回查置顶位会让「加载后才置顶」的行在确认前就被排除，走不到
    // stale 那条路）：普通行与被剔除的置顶行提案不回查；随批的提案读链之后重取本行一次——
    // 只为与加载时的行比对内容，置顶位不从它取；别页选中的另见跨页那几条
    check("审核页：批量前不重取当前页的普通行与被剔除的置顶行提案（当前页的行用加载时的置顶位）；随批的提案读链之后重取本行一次",
      ![plain3, bPinned.p].some((id) => quietReads(id) + loudReads(id) > 0)
        && quietReads(bPlain.p) === 1 && loudReads(bPlain.p) === 0
        && gets.indexOf(`/api/memories/${bPlain.p}/versions`) < gets.indexOf(`/api/memories/${bPlain.p}?quiet=true`),
      JSON.stringify(gets));
    // 取消后选中态保留（选择集在页面状态里）——再点一次并确认
    await rpage.click('button[data-batch="active"]');
    await rpage.waitForSelector("#lt-confirm[open]");
    await rpage.click("#lt-confirm [data-ok]");
    await rpage.waitForFunction((id) => !document.querySelector(`button[data-status="active"][data-id="${id}"]`), bPlain.p, { timeout: 15000 });
    const batchPost = posts.filter((p) => p.url === "/api/memories/status-batch").at(-1);
    check("审核页：批量批准的请求体不含置顶行上的提案、其余提案带「期望未置顶」与逐行的提案内容版本（只列随批的提案）",
      !!batchPost && [...batchPost.body.ids].sort().join() === [plain3, bPlain.p].sort().join()
        && batchPost.body.expected_target_pinned === false && batchPost.body.status === "active"
        && batchPost.body.expected_proposal_versions?.[bPlain.p] === 0
        && JSON.stringify(Object.keys(batchPost.body.expected_proposal_versions ?? {})) === JSON.stringify([bPlain.p])
        && gets.includes(`/api/memories/${bPlain.p}/versions`),
      JSON.stringify(batchPost));
    // 重读后置顶行上的提案回到待审面（软等待：被应用了就是断言红，不截断后面的断言）
    const stayed = await rpage.waitForFunction((id) => !!document.querySelector(`button[data-status="active"][data-id="${id}"]`),
      bPinned.p, { timeout: 15000 }).then(() => true, () => false);
    const stillPinned = await api(`/api/memories/${bPinned.p}`);
    const bTarget = await api(`/api/memories/${bPlain.t}`);
    const qTarget = await api(`/api/memories/${bPinned.t}`);
    check("审核页：批量后置顶行上的提案仍在待审面与在途、目标未被改写；未置顶目标的提案已应用",
      stayed && stillPinned.json.status === "pending" && qTarget.json.body !== PROPOSAL_BODY && bTarget.json.body === PROPOSAL_BODY,
      JSON.stringify({ stayed, status: stillPinned.json.status, q: qTarget.json.body, b: bTarget.json.body }));

    // 批量 stale：加载后目标才被置顶——确认时行数据仍是「未置顶」，服务端对该条
    // 答 stale，页面单独提示并重读（行上带「目标已置顶」tag）
    const sCase = await mkProposal("审核页 · 批量竞态目标", false);
    await openReview([sCase.p]);
    await patchPin(sCase.t, true);
    await select([sCase.p]);
    await rpage.click('button[data-batch="active"]');
    const rvStaleConf = await peekDialog();
    await rpage.click('button[data-batch="active"]');
    await rpage.waitForSelector("#lt-confirm[open]");
    await rpage.click("#lt-confirm [data-ok]");
    // 提示不分成败样式一并数（通用失败提示此前是成功样式——一并计入条数）
    const tipsNow = () => rpage.waitForFunction(() => {
      const els = [...document.querySelectorAll("#lt-message .item")];
      return els.length ? els.map((e) => e.textContent.trim()) : null;
    }, null, { timeout: 15000 }).then((h) => h.jsonValue()).catch(() => []);
    await tipsNow();
    await rpage.waitForTimeout(300); // 两条提示若同步连发，稳定后再取一次
    const rvStaleTips = await rpage.$$eval("#lt-message .item", (els) => els.map((e) => e.textContent.trim()));
    const rvStaleTag = await rpage.waitForFunction((id) =>
      [...document.querySelectorAll(`tr:has(button[data-id="${id}"]) .lt-tag`)].some((s) => s.textContent.includes("目标已置顶")),
      sCase.p, { timeout: 15000 }).then(() => true).catch(() => false);
    check("审核页：批量批准的确认正文报在途提案条数、目标未置顶不转 danger",
      rvStaleConf.text.includes("其中 1 条是在途提案") && !rvStaleConf.text.includes("不随批量批准") && rvStaleConf.danger === false,
      JSON.stringify(rvStaleConf));
    check("审核页：批量里确认期间目标被置顶 → 该条 stale、页面单独提示（恰一条）并重读（提案仍在途）",
      rvStaleTips.length === 1 && /1 条与确认时看到的不一致/.test(rvStaleTips[0] ?? "") && rvStaleTag
        && (await api(`/api/memories/${sCase.p}`)).json.status === "pending", JSON.stringify({ rvStaleTips, rvStaleTag }));

      // stale 与成功混合：一条 stale、一条成功 → stale 单独提示，成功的条数照样
      // 报数（此前这个形态只出 stale 提示，另一条成功与否不可见）
      const mxMate = await mk("审核页 · 批量 stale 混成功的普通行");
      const mxCase = await mkProposal("审核页 · 批量 stale 混成功的目标", false);
      await openReview([mxCase.p, mxMate]);
      await select([mxCase.p, mxMate]);
      await patchPin(mxCase.t, true); // 页面行数据仍是「未置顶」→ 确认后该条 stale
      await rpage.click('button[data-batch="active"]');
      const mxConf = await peekDialog();
      await rpage.click('button[data-batch="active"]');
      await rpage.waitForSelector("#lt-confirm[open]");
      await rpage.click("#lt-confirm [data-ok]");
      await rpage.waitForFunction((id) => !document.querySelector(`button[data-status="active"][data-id="${id}"]`),
        mxMate, { timeout: 15000 }).catch(() => null);
      await rpage.waitForTimeout(400); // 两条提示若不同步连发，稳定后再取
      const mxTips = await rpage.$$eval("#lt-message .item", (els) => els.map((e) => e.textContent.trim()));
      check("审核页：批量里一条 stale、一条成功 → stale 单独提示，成功的条数照样报数",
        mxTips.length === 2 && mxTips.some((x) => /1 条与确认时看到的不一致/.test(x))
          && mxTips.some((x) => /批量完成：1 条已处理/.test(x))
          && (await api(`/api/memories/${mxMate}`)).json.status === "active"
          && (await api(`/api/memories/${mxCase.p}`)).json.status === "pending",
        JSON.stringify({ mxConf, mxTips }));

      // 提案内容版本的竞态：令牌在弹框之前读（令牌 0）、确认之前提案正文被 PATCH——
      // 请求体仍带 0，服务端对该条答 stale，页面单独提示并重读（提案仍在途、目标未改写）
      const pvB = await mkProposal("审核页 · 批量提案内容版本竞态目标", false);
      await openReview([pvB.p]);
      await select([pvB.p]);
      const pvBPosts = posts.filter((x) => x.url === "/api/memories/status-batch").length;
      // 令牌在这次点击里、弹框之前读；弹框开着时（不取消——取消再点会重读令牌）改提案正文，再确认
      await rpage.click('button[data-batch="active"]');
      await rpage.waitForSelector("#lt-confirm[open]");
      const pvBConf = { text: await rpage.textContent("#lt-confirm .lt-confirm-text") };
      await api(`/api/memories/${pvB.p}`, { method: "PATCH", body: JSON.stringify({ body: "审核页 · 批量确认之间被改过的提案内容，长度足够通过校验" }) });
      await rpage.click("#lt-confirm [data-ok]");
      await tipsNow();
      await rpage.waitForTimeout(300);
      const pvBTips = await rpage.$$eval("#lt-message .item", (els) => els.map((e) => e.textContent.trim()));
      const pvBPost = posts.filter((x) => x.url === "/api/memories/status-batch").at(-1);
      check("审核页：批量确认之间提案正文被改 → 请求体带弹框前读到的令牌 0、该条 stale、单独提示并重读（提案仍在途、目标未改写）",
        pvBConf.text.includes("其中 1 条是在途提案")
          && posts.filter((x) => x.url === "/api/memories/status-batch").length === pvBPosts + 1
          && pvBPost?.body.expected_proposal_versions?.[pvB.p] === 0
          && pvBTips.length === 1 && /1 条与确认时看到的不一致/.test(pvBTips[0] ?? "")
          && (await api(`/api/memories/${pvB.p}`)).json.status === "pending"
          && (await api(`/api/memories/${pvB.t}`)).json.body !== "审核页 · 批量确认之间被改过的提案内容，长度足够通过校验",
        JSON.stringify({ pvBPost, pvBTips }));

      // 随批提案的版本链读不到 → 整批不发、提示；两个批量按钮恢复可用；读恢复后照常
      const tfB = await mkProposal("审核页 · 批量版本链读不到的目标", false);
      await openReview([tfB.p]);
      await select([tfB.p]);
      const tfBVersions = `/api/memories/${tfB.p}/versions`;
      allow4xx.add(tfBVersions); // 有意制造的 500：同上
      const tfBUndo = await failNext(rpage, tfBVersions, 500, "probe");
      const tfBPosts = posts.length;
      await rpage.click('button[data-batch="active"]');
      const tfBTip = await errTip();
      await rpage.waitForTimeout(300);
      const tfBDialogs = await rpage.$$eval("dialog[open]", (d) => d.length);
      const tfBBtns = await rpage.$$eval('button[data-batch="active"]', (b) => !b[0].disabled);
      tfBUndo();
      allow4xx.delete(tfBVersions);
      check("审核页：批量里提案的版本链读不到 → 整批不发（不出确认框、不发请求）、提示、按钮恢复",
        /版本链读取失败/.test(tfBTip ?? "") && tfBDialogs === 0 && posts.length === tfBPosts && tfBBtns,
        JSON.stringify({ tfBTip, tfBDialogs, posts: posts.length - tfBPosts, tfBBtns }));
      if (tfBDialogs > 0) { // 红阶段的确认框：取消，不挡后面的流程
        await rpage.click("#lt-confirm [data-cancel]");
        await rpage.waitForFunction(() => !document.querySelector("#lt-confirm[open]"));
      }

    // 页面加载之后随批的提案正文被改（点批量之前）：读链之后重取本行与加载时的行内容不同
    // → 整批不发（不出确认框、不发请求）、提示、重读本页、两个批量按钮恢复；提案仍在途
    const svB = await mkProposal("审核页 · 批量加载后被改的提案的目标", false);
    await openReview([svB.p]);
    await select([svB.p]);
    const svBPatched = await api(`/api/memories/${svB.p}`, {
      method: "PATCH", body: JSON.stringify({ body: "审核页 · 批量：页面加载之后被改过的提案内容，长度足够通过校验" }),
    });
    if (svBPatched.status >= 300) throw new Error("proposal patch failed " + svBPatched.status + " " + svBPatched.text);
    const svBPosts = posts.length;
    const svBListBefore = gets.filter((u) => u.startsWith("/api/memories?status=pending")).length;
    await rpage.click('button[data-batch="active"]');
    const svBTip = await errTip();
    await rpage.waitForTimeout(300);
    const svBDialogs = await rpage.$$eval("dialog[open]", (d) => d.length);
    const svBBtns = await rpage.$$eval('button[data-batch="active"]', (b) => !b[0].disabled);
    const svBReread = await until(() => gets.filter((u) => u.startsWith("/api/memories?status=pending")).length > svBListBefore, 15000);
    check("审核页：批量里页面加载后被改的提案 → 整批不发（不出确认框、不发请求）、提示在你看到之后被改过、重读本页、按钮恢复",
      /在你看到之后被改过/.test(svBTip ?? "") && svBDialogs === 0 && posts.length === svBPosts && svBReread && svBBtns
        && (await api(`/api/memories/${svB.p}`)).json.status === "pending",
      JSON.stringify({ svBTip, svBDialogs, posts: posts.length - svBPosts, svBReread, svBBtns }));
    if (svBDialogs > 0) { // 红阶段的确认框：取消，不挡后面的流程
      await rpage.click("#lt-confirm [data-cancel]");
      await rpage.waitForFunction(() => !document.querySelector("#lt-confirm[open]"));
    }

    // 选中的只有目标置顶的提案：不出确认框、直接提示、不发批量请求
    const onlyPinned = await mkProposal("审核页 · 仅置顶行提案的批量", true);
    await openReview([onlyPinned.p]);
    await select([onlyPinned.p]);
    const postsBeforeOnly = posts.length;
    await rpage.click('button[data-batch="active"]');
    const onlyTip = await errTip();
    const onlyDialog = await rpage.$$eval("#lt-confirm[open]", (d) => d.length);
    if (onlyDialog) await rpage.click("#lt-confirm [data-cancel]").catch(() => null);
    check("审核页：选中的只有目标置顶的提案 → 不出确认框、直接提示「不随批量批准」、未发批量请求",
      /1 条的目标是置顶行，不随批量批准/.test(onlyTip ?? "") && onlyDialog === 0 && posts.length === postsBeforeOnly
        && (await api(`/api/memories/${onlyPinned.p}`)).json.status === "pending",
      JSON.stringify({ onlyTip, onlyDialog, posts: posts.length - postsBeforeOnly }));

    // 下线类提案的动词（批准 = 下线目标行，不是「改写」）
    const tDep = await mk("审核页 · 下线提案目标");
    await approve(tDep);
    const prDep = await api(`/api/memories/${tDep}/deprecate-proposal`, { method: "POST",
      body: JSON.stringify({ reason: "内容过时应废弃" }) });
    if (prDep.status >= 300) throw new Error("proposal seed failed " + prDep.status + " " + prDep.text);
    await openReview([prDep.json.id, onlyPinned.p]);
    const rvOnDep = await peekConfirm(prDep.json.id);
    check("审核页：下线类提案的确认正文是「下线目标」、不是「改写」",
      rvOnDep.text.includes(`批准将下线目标 #${tDep}`) && !rvOnDep.text.includes("改写"), JSON.stringify(rvOnDep));

      // 提案 tag 的 tooltip 按类型取动词（与确认正文同一个函数）；编辑类拿仍在
      // 待审面的 onlyPinned 那条对照
      const rvTagSel = (id) => `tr:has(button[data-id="${id}"]) span.lt-tag[title^="批准将"]`;
      const rvDepTip = await rpage.$eval(rvTagSel(prDep.json.id), (el) => el.title).catch(() => null);
      const rvEditTip = await rpage.$eval(rvTagSel(onlyPinned.p), (el) => el.title).catch(() => null);
      check("审核页：提案 tag 的 tooltip 按类型取动词——下线类「批准将下线目标」、编辑类「批准将改写目标」",
        rvDepTip === `批准将下线目标 #${tDep.slice(0, 8)}` && rvEditTip === `批准将改写目标 #${onlyPinned.t.slice(0, 8)}`,
        JSON.stringify({ rvDepTip, rvEditTip }));


    // 重入保护：把弹框前重取扣住，期间再点一次「批准」。读期间按钮进了 busy（禁用）——
    // 把按钮强置可用后再点（禁用失效时的第二份流程，让位守卫是最后一道）。确认框是同一个
    // 实例，两份流程都在的话一次确认会双双落地——先点的那份让位，所以只发一次状态请求
    // （详情页同款断言）。busy 之前第二下是真点得下去的；现在点不下去由上面的读期间断言验
    let depGate;
    const depHold = new Promise((r) => { depGate = r; });
    const depHeld = [];
    await rpage.route(`**/api/memories/${prDep.json.id}?quiet=true`, async (route) => {
      if (route.request().method() !== "GET") { await route.continue(); return; }
      depHeld.push(route);
      await depHold; await route.continue();
    });
    const postsBefore = posts.length;
    const depSel = `button[data-status="active"][data-id="${prDep.json.id}"]`;
    await rpage.click(depSel);
    const depHeldOk = await until(() => depHeld.length >= 1); // 重取已扣住 = 读已在途、按钮已进 busy
    // 强制可用再点（同一段页面内求值里读在途态）：第二份流程起得来，先点的让位
    const depDuring = await rpage.evaluate((sel) => {
      const b = document.querySelector(sel);
      const during = { disabled: b.disabled, text: b.textContent.trim() };
      b.disabled = false;
      b.click();
      return during;
    }, depSel);
    depGate();
    await rpage.waitForSelector("#lt-confirm[open]");
    await rpage.click("#lt-confirm [data-ok]");
    await rpage.waitForFunction((x) => !document.querySelector(`button[data-status="active"][data-id="${x}"]`),
      prDep.json.id, { timeout: 15000 }).catch(() => null);
    await rpage.waitForTimeout(400);
    const reopened = await rpage.$$eval("dialog[open]", (d) => d.length);
    // 路由不在放行后撤：处理函数还在途时 unroute 会让路由被自动处理
    await rpage.unroute(`**/api/memories/${prDep.json.id}?quiet=true`);
    check("审核页：重取期间再点「批准」（按钮强置可用后的第二份流程）→ 读期间按钮在 busy（disabled、「执行中」）；先点的让位：只出一份弹框、一次确认只发一次状态请求、之后不复开",
      depHeldOk && depDuring.disabled === true && depDuring.text.includes("执行中")
        && posts.length === postsBefore + 1 && reopened === 0,
      JSON.stringify({ depHeldOk, depDuring, posts: posts.length - postsBefore, reopened }));

    // 跨页选中：选择集跨页保留——不在当前页的选中条目批量批准前并行重取（核对期间
    // 两个批量按钮禁用）、以重取完成后的选择集为准再判；批量驳回不重取
    //（待审面缺省按修改时间降序：先建的行落在后页）
    const xOld = await mkProposal("审核页 · 跨页置顶目标", true); // 先建 → 第 2 页
    let xFillLast = null; // 最新的填充行（确定在第 1 页——翻回时的在场锚点；最旧的那条与 xOld.p 同在第 2 页）
    for (let i = 0; i < 105; i++) {
      xFillLast = await mk(`审核页 · 跨页填充 ${i}`);
    }
    const xNew = await mkProposal("审核页 · 跨页未置顶目标", false);
    const xPlain = await mk("审核页 · 跨页普通行");
    // 翻页并等到位：先等页码变成期望页、再等目标行在场。只等行的话，翻页前就
    // 在旧页上的行（最旧的填充行与 xOld.p 同在第 2 页）会让等待空转——实测翻页请求被
    // 延迟时 32 毫秒即返回、页码未变，随后的批量落在哪一页取决于时序
    // 页码可读才返回：上一小节的批量会触发整页重读，加载态下不渲染分页器
    const rvPageNo = () => rpage.waitForFunction(() => {
      const el = document.querySelector('button[data-seg="pending"][data-dir="1"]')?.parentElement?.querySelector("span");
      const m = /(\d+)/.exec(el?.textContent ?? "");
      return m ? Number(m[1]) : null;
    }, null, { timeout: 15000 }).then((h) => h.jsonValue());
    const turnTo = async (dir, id) => {
      const from = await rvPageNo();
      if (!Number.isInteger(from)) throw new Error("pager not rendered");
      await rpage.click(`button[data-seg="pending"][data-dir="${dir}"]`);
      await rpage.waitForFunction((want) => {
        const el = document.querySelector('button[data-seg="pending"][data-dir="1"]')?.parentElement?.querySelector("span");
        const m = /(\d+)/.exec(el?.textContent ?? "");
        return !!m && Number(m[1]) === want;
      }, from + dir, { timeout: 15000 });
      await rpage.waitForFunction((x) => !!document.querySelector(`button[data-status="active"][data-id="${x}"]`),
        id, { timeout: 15000 });
    };
      const xUntil = async (cond, ms = 5000) => {
        const t0 = Date.now();
        while (!cond() && Date.now() - t0 < ms) await rpage.waitForTimeout(20);
        return cond();
      };
    await openReview([xNew.p, xPlain]);
    await select([xNew.p, xPlain]); // 第 1 页：未置顶目标的提案 + 普通行
    await turnTo(1, xOld.p); // 第 2 页：置顶目标的提案
    await select([xOld.p]);
    await turnTo(-1, xNew.p); // 翻回第 1 页（选择集保留）
    gets.length = 0;
    await rpage.click('button[data-batch="active"]');
    const xConf = await peekDialog();
    check("审核页：跨页选中的置顶行提案也进知情确认——第一行报实际发出的条数、第二行只报实际随批的在途提案、第三行点明置顶行提案条数、转 danger",
    xConf.text.includes("将把选中的 2 条记忆置为启用") && xConf.text.includes("其中 1 条是在途提案")
        && xConf.text.includes("1 条的目标是置顶行，不随批量批准") && xConf.danger === true, JSON.stringify(xConf));
    // 别页那条（置顶行提案，被剔除）只在批量前重取一次；当前页随批的提案读链之后重取本行一次
    // （比对内容）；当前页的普通行不回查
    check("审核页：跨页批量只重取不在当前页的选中条目与随批的提案（当前页的普通行不回查）",
      quietReads(xOld.p) === 1 && loudReads(xOld.p) === 0
        && quietReads(xNew.p) === 1 && loudReads(xNew.p) === 0
        && quietReads(xPlain) + loudReads(xPlain) === 0, JSON.stringify(gets));
    // 取消后选择态保留——再点一次并确认
    await rpage.click('button[data-batch="active"]');
    await rpage.waitForSelector("#lt-confirm[open]");
    await rpage.click("#lt-confirm [data-ok]");
    await rpage.waitForFunction((id) => !document.querySelector(`button[data-status="active"][data-id="${id}"]`),
      xNew.p, { timeout: 15000 });
    const xPost = posts.filter((x) => x.url === "/api/memories/status-batch").at(-1);
    check("审核页：跨页批量的请求体不含别页的置顶行提案、其余提案带「期望未置顶」与提案内容版本；别页那条仍在途、目标未被改写",
      !!xPost && JSON.stringify([...xPost.body.ids].sort()) === JSON.stringify([xNew.p, xPlain].sort())
        && xPost.body.expected_target_pinned === false
        && xPost.body.expected_proposal_versions?.[xNew.p] === 0
        && JSON.stringify(Object.keys(xPost.body.expected_proposal_versions ?? {})) === JSON.stringify([xNew.p])
        && (await api(`/api/memories/${xOld.p}`)).json.status === "pending"
        && (await api(`/api/memories/${xOld.t}`)).json.body !== PROPOSAL_BODY
        && (await api(`/api/memories/${xNew.t}`)).json.body === PROPOSAL_BODY, JSON.stringify(xPost));

    // 危险形态：当前页只选了普通行（批里没有别的提案 → 不带键）——别页选中的
    // 置顶行提案若漏判，会随批量被直接应用。前置：别页那条仍在待审面（上一条
    // 断言若已红——它被应用掉了——这里直接判红，不截断后面的段）
    const xPlain2 = await mk("审核页 · 跨页普通行二");
    const xStill2 = (await api(`/api/memories/${xOld.p}`)).json.status === "pending";
    let xConf2 = null;
    let xPost2 = null;
    if (xStill2) {
      await openReview([xPlain2]);
      await select([xPlain2]);
      await turnTo(1, xOld.p);
      await select([xOld.p]);
      await turnTo(-1, xPlain2);
      await rpage.click('button[data-batch="active"]');
      xConf2 = await peekDialog();
      await rpage.click('button[data-batch="active"]');
      await rpage.waitForSelector("#lt-confirm[open]");
      await rpage.click("#lt-confirm [data-ok]");
      await rpage.waitForFunction((id) => !document.querySelector(`button[data-status="active"][data-id="${id}"]`),
        xPlain2, { timeout: 15000 });
      xPost2 = posts.filter((x) => x.url === "/api/memories/status-batch").at(-1);
    }
    // 随批的没有在途提案就不出第二行（第二行说的是「其中」——第一行实际发出的那几条里）
    check("审核页：当前页只选普通行时，别页选中的置顶行提案不进不带键的批量——仍在途、目标未被改写；随批没有在途提案就不出第二行",
    xStill2 && xConf2.text.includes("将把选中的 1 条记忆置为启用") && !xConf2.text.includes("在途提案")
    && xConf2.text.includes("1 条的目标是置顶行，不随批量批准") && xConf2.danger === true
        && !!xPost2 && JSON.stringify(xPost2.body.ids) === JSON.stringify([xPlain2])
        && xPost2.body.expected_target_pinned === undefined
        && xPost2.body.expected_proposal_versions === undefined
        && (await api(`/api/memories/${xOld.p}`)).json.status === "pending"
        && (await api(`/api/memories/${xOld.t}`)).json.body !== PROPOSAL_BODY,
      JSON.stringify({ xStill2, xConf2, xPost2 }));

    // 重取失败 → 整批不发（状态未知的行不进批量）。前置：别页那条提案仍在
    // 待审面（上一条断言若已红——它被应用掉了——这里直接判红，不截断后面的段）
    const xStill = (await api(`/api/memories/${xOld.p}`)).json.status === "pending";
    const postsBeforeX = posts.length;
    let xFailTip = null;
    let xFailEnabled = false; // 核对态已复位（两个批量按钮都可用）
    let xFailDialog = -1;
    if (xStill) {
      await turnTo(1, xOld.p);
      await select([xOld.p]);
      await turnTo(-1, xFillLast);
      const xFailPath = `/api/memories/${xOld.p}`;
      allow4xx.add(xFailPath); // 有意制造的 500：在「无 4xx-5xx」守卫上放行本路径，用完即撤
      let xArm = true;
      await rpage.route(`**/api/memories/${xOld.p}?quiet=true`, async (route) => {
        if (!xArm || route.request().method() !== "GET") { await route.continue(); return; }
        xArm = false;
        await route.fulfill({ status: 500, contentType: "application/json", body: JSON.stringify({ error: "reread probe" }) });
      });
      await rpage.click('button[data-batch="active"]');
      xFailTip = await errTip();
      xFailDialog = await rpage.$$eval("#lt-confirm[open]", (d) => d.length);
      xFailEnabled = await rpage.$$eval("button[data-batch]", (bs) => bs.length === 2 && bs.every((b) => !b.disabled));
      await rpage.unroute(`**/api/memories/${xOld.p}?quiet=true`);
      allow4xx.delete(xFailPath);
    }
    check("审核页：不在当前页的选中条目重取失败 → 整批不发（提示、不出确认框、未发批量请求）、批量按钮恢复可用",
      xStill && /读取失败——未执行批量/.test(xFailTip ?? "") && xFailDialog === 0 && xFailEnabled
        && posts.length === postsBeforeX
        && (await api(`/api/memories/${xOld.p}`)).json.status === "pending",
      JSON.stringify({ xStill, xFailTip, xFailDialog, xFailEnabled, posts: posts.length - postsBeforeX }));

      // 核对态：重取不在当前页的选中条目期间两个批量按钮禁用、批量条显示「核对中」；
      // 核对中再点（程序触发的点击也点不动）不发第二次重取；放行后只出一份确认、
      // 一次确认只发一次批量请求、不出「读取失败」提示、之后不复开。前置：别页那条
      // 提案仍在待审面。新行靠翻页两次刷进当前页（整页导航会丢选择集）
      const xStill3 = (await api(`/api/memories/${xOld.p}`)).json.status === "pending";
      let xBusy = { disabled: null, checking: null, busybar: null, held: -1, gets: -1, posts: -1, reopened: -1, tips: null, first: null, live: null, liveAfter: null };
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
        await rpage.route(`**/api/memories/${xOld.p}?quiet=true`, async (route) => {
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
        // 读屏播报走常驻的 live region：挂在 body 下、不在批量条（aria-busy 区）里；核对时文本含「正在核对」。
        // 在元素上留个记号——之后的流程走完它还在（常驻，不随 render() 重建）。样式按 computed style 读（视觉隐藏）
        xBusy.live = await rpage.evaluate(() => {
          const el = document.querySelector("[data-batch-live]");
          if (!el) return null;
          el.dataset.probe = "kept";
          const cs = getComputedStyle(el);
          return {
            parent: el.parentElement?.tagName ?? null, inBusy: !!el.closest('[aria-busy="true"]'),
            role: el.getAttribute("role"), live: el.getAttribute("aria-live"), text: el.textContent,
            cls: el.className, w: cs.width, h: cs.height, overflow: cs.overflow, pos: cs.position,
          };
        });
        // 转圈的边框 / 旋转动画 / 尺寸按 computed style 读，行内不带 style（尺寸由
        // 样式表给）；指示不带 role（播报归 live region）、批量条标 aria-busy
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
        xBusy.gets = quietReads(xOld.p);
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
        // 整个批量走完（核对 → 确认 → 提交 → 重读）：播报清空、区域还是那一个
        xBusy.liveAfter = await rpage.evaluate(() => {
          const el = document.querySelector("[data-batch-live]");
          return el ? { text: el.textContent, kept: el.dataset.probe === "kept" } : null;
        });
        await rpage.unroute(`**/api/memories/${xOld.p}?quiet=true`);
      }
      check("审核页：重取不在当前页的选中条目期间两个批量按钮禁用、批量条显示「核对中」、再点不发第二次重取；放行后只出一份确认、一次确认只发一次批量请求、之后不复开",
        xStill3 && xBusy.disabled === "both" && /正在核对选中的行/.test(xBusy.checking ?? "")
          && xBusy.held === 1 && xBusy.gets === 1 && xBusy.posts === 1 && xBusy.reopened === 0
          && !!xBusy.tips && !xBusy.tips.some((x) => /读取失败/.test(x))
          && /将把选中的 1 条记忆置为启用/.test(xBusy.first ?? "")
          && (await api(`/api/memories/${xOld.p}`)).json.status === "pending",
        JSON.stringify(xBusy));
      // 模板里的核对指示只是视觉指示（转圈 + 文案）：读屏播报归常驻 live region，它自己不再带
      // role="status"（批量条整段随 render() 重建，带正文新建的 status 区域读屏不播；它是 aria-busy 区的后代）
      check("审核页：核对态的转圈图标有样式（computed style：边框、旋转动画、尺寸）且不带行内样式、核对指示只是视觉指示（不带 role=\"status\"）、批量条标 aria-busy=\"true\"",
        xStill3 && xBusy.busybar?.role === null && xBusy.busybar.bar === true && xBusy.busybar.busy === "true"
          && xBusy.busybar.border === "2px" && xBusy.busybar.top !== xBusy.busybar.right
          && xBusy.busybar.anim === "antspin" && xBusy.busybar.w === "11px" && xBusy.busybar.h === "11px"
          && xBusy.busybar.inline === null,
        JSON.stringify(xBusy.busybar));
      check("审核页：核对指示由常驻 live region 播报——在 body 下、不在 aria-busy 区里、role=status、核对时文本含『正在核对』、核对完清空；批量条标 aria-busy=true",
        xStill3 && !!xBusy.live && xBusy.live.parent === "BODY" && xBusy.live.inBusy === false
          && xBusy.live.role === "status" && xBusy.live.live === "polite" && /正在核对/.test(xBusy.live.text)
          && xBusy.live.cls === "lt-live" && xBusy.live.w === "1px" && xBusy.live.h === "1px"
          && xBusy.live.overflow === "hidden" && xBusy.live.pos === "absolute"
          && xBusy.busybar?.busy === "true"
          && !!xBusy.liveAfter && xBusy.liveAfter.text === "" && xBusy.liveAfter.kept === true,
        JSON.stringify({ live: xBusy.live, liveAfter: xBusy.liveAfter, busy: xBusy.busybar?.busy }));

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
        await rpage.route(`**/api/memories/${xOld.p}?quiet=true`, async (route) => {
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
        await rpage.unroute(`**/api/memories/${xOld.p}?quiet=true`);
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
      let xGone = { first: null, tips: null, second: null, rereads: -1, post: null, mate: null, toast: null, hostBack: null };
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
        await rpage.route(`**${xGPath}?quiet=true`, async (route) => {
          if (!xArmG || route.request().method() !== "GET") { await route.continue(); return; }
          xArmG = false;
          await route.fulfill({ status: 404, contentType: "application/json", body: JSON.stringify({ error: "memory gone probe" }) });
        });
        const xGPb = posts.length;
        await rpage.click('button[data-batch="active"]');
        await rpage.waitForSelector("#lt-confirm[open]", { timeout: 8000 }).catch(() => null);
        xGone.first = await rpage.$eval("#lt-confirm[open] .lt-confirm-text", (e) => e.textContent).catch(() => null); // 没开框时是 null（关着的确认框还留着上一份正文）
        xGone.tips = await rpage.$$eval("#lt-message .item", (els) => els.map((e) => e.textContent.trim()));
        // 提示条在开着的模态里：确认框开着时出一条提示（页面自己的 message()）→ 宿主 #lt-message 挂在 dialog[open] 之下、提示条仍按视口
        // 定位（顶 12px）、提示条中心点的命中是提示条自己而不是遮罩（修前宿主挂在 body 下、被 top layer 的遮罩压着：命中落在 <dialog>
        // 上）；取消关掉确认框之后宿主挪回 body（关着的 dialog 是 display:none，不挪回提示条会随模态消失）。提示 2.8 秒后自撤——量完就取消
        xGone.toast = await rpage.evaluate(() => new Promise((resolve) => {
          import("/static/js/common.js").then(({ message }) => {
            message("提示条探针", false);
            setTimeout(() => {
              const host = document.getElementById("lt-message");
              const item = host?.querySelector(".item");
              const dlg = document.querySelector("dialog[open]");
              const r = item?.getBoundingClientRect();
              const hit = r ? document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2) : null;
              resolve({
                hostInDialog: !!dlg && host?.parentElement === dlg, top: r ? r.top : null,
                hit: hit ? `${hit.tagName.toLowerCase()}${hit.id ? "#" + hit.id : ""}.${String(hit.className).split(" ")[0]}` : null,
                hitInItem: !!hit && item.contains(hit),
              });
            }, 400); // 入场动画（0.25 秒）走完再量
          });
        }));
        await rpage.click("#lt-confirm [data-cancel]").catch(() => null); // 取消：选择集保留，看下一次批量
        // dialog 的 close 事件是排队派发的：等宿主挪回 body（限时 → false，落在断言上）
        xGone.hostBack = await rpage.waitForFunction(() => document.getElementById("lt-message")?.parentElement === document.body, null, { timeout: 3000 })
          .then(() => true, () => false);
        await rpage.unroute(`**${xGPath}?quiet=true`);
        allow4xx.delete(xGPath);
        gets.length = 0;
        await rpage.click('button[data-batch="active"]');
        await rpage.waitForSelector("#lt-confirm[open]");
        xGone.second = await rpage.textContent("#lt-confirm .lt-confirm-text");
        xGone.rereads = quietReads(xOld.p) + loudReads(xOld.p);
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
      check("审核页：确认框开着时出提示条 → 宿主挂在开着的模态里、提示条仍按视口定位（顶 12px）、中心点的命中是提示条自己而不是遮罩；关掉确认框后宿主挪回 body",
        xStill7 && !!xGone.toast && xGone.toast.hostInDialog && xGone.toast.top !== null && Math.abs(xGone.toast.top - 12) <= 1
          && xGone.toast.hitInItem && xGone.hostBack === true,
        JSON.stringify(xGone.toast));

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
        await rpage.route(`**${xNPath}?quiet=true`, async (route) => {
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
        await rpage.unroute(`**${xNPath}?quiet=true`);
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
          await rpage.route(`**${xGAPath}?quiet=true`, async (route) => {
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
          await rpage.unroute(`**${xGAPath}?quiet=true`);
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
        await rpage.route(`**/api/memories/${xOld.p}?quiet=true`, async (route) => {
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
        await rpage.unroute(`**/api/memories/${xOld.p}?quiet=true`);
      }
      check("审核页：重取期间单条批准先开了确认框 → 批量让位（仍只有一个框、正文没被改写、确认后只发单条那一次状态请求、不发批量请求）",
        xStill5 && xYield.first !== null && /批准将改写目标/.test(xYield.first) && !/将把选中的/.test(xYield.first)
          && xYield.dialogs === 1 && xYield.after === xYield.first
          && JSON.stringify(xYield.status) === JSON.stringify([{ url: `/api/memories/${xYield.solo}/status`,
            body: { status: "active", expected_target_pinned: false, expected_proposal_version: 0 } }])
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
        await rpage.route(`**/api/memories/${xP1}?quiet=true`, xParRoute);
        await rpage.route(`**/api/memories/${xP2}?quiet=true`, xParRoute);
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
        await rpage.unroute(`**/api/memories/${xP1}?quiet=true`, xParRoute);
        await rpage.unroute(`**/api/memories/${xP2}?quiet=true`, xParRoute);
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
        await rpage.route(`**${xRMPath}?quiet=true`, async (route) => {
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
        xRr.rereads = quietReads(xOld.p);
        if (xRr.text) await rpage.click("#lt-confirm [data-ok]");
        await rpage.waitForFunction((id) => !document.querySelector(`button[data-status="active"][data-id="${id}"]`),
          xRMate, { timeout: 15000 }).catch(() => null);
        xRr.post = posts.filter((x) => x.url === "/api/memories/status-batch").at(-1);
        await rpage.unroute(`**${xRMPath}?quiet=true`);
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
        xRej.gets = quietReads(rA) + loudReads(rA) + quietReads(rB) + loudReads(rB);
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

      // ---- 翻页 / 进度 / 提交态的读数助手（下面几段共用） ----
      // 翻一页：只等页码变——不去等某一行在场（补的行落在哪一页由条数定）
      const turnPage = async (dir) => {
        const from = await rvPageNo();
        if (!Number.isInteger(from)) throw new Error("pager not rendered");
        await rpage.click(`button[data-seg="pending"][data-dir="${dir}"]`);
        await rpage.waitForFunction((want) => {
          const el = document.querySelector('button[data-seg="pending"][data-dir="1"]')?.parentElement?.querySelector("span");
          const m = /(\d+)/.exec(el?.textContent ?? "");
          return !!m && Number(m[1]) === want;
        }, from + dir, { timeout: 15000 });
      };
      // 一页页往后翻直到指定行在场（选择集跨页保留）；已在当前页就不翻。没有下一页可翻仍不在场 → false
      const turnUntil = async (id) => {
        for (let i = 0; i < 12; i++) {
          if (await rpage.$(`button[data-status="active"][data-id="${id}"]`)) return true;
          const next = await rpage.$('button[data-seg="pending"][data-dir="1"]');
          if (!next || (await next.isDisabled())) break;
          await turnPage(1);
        }
        return !!(await rpage.$(`button[data-status="active"][data-id="${id}"]`));
      };
      // 翻回第 1 页
      const turnHome = async () => {
        for (let i = 0; i < 12 && (await rvPageNo()) !== 1; i++) await turnPage(-1);
        return (await rvPageNo()) === 1;
      };
      // 提交态的页面读数：两个批量按钮的禁用情况、进行态文案、live region 文本、批量条的 aria-busy 与计数、勾选数、开着的框
      const sendRead = () => rpage.evaluate(() => {
        const btns = [...document.querySelectorAll("button[data-batch]")];
        return {
          disabled: btns.length === 2 && btns.every((b) => b.disabled) ? "both" : `n=${btns.length} disabled=${JSON.stringify(btns.map((b) => b.disabled))}`,
          enabled: btns.length === 2 && btns.every((b) => !b.disabled),
          sending: document.querySelector("[data-batch-sending]")?.textContent.trim() ?? null,
          checking: document.querySelectorAll("[data-batch-checking]").length,
          live: document.querySelector("[data-batch-live]")?.textContent ?? null,
          busy: document.querySelector("[data-batch-bar]")?.getAttribute("aria-busy") ?? null,
          bar: document.querySelector("[data-batch-bar]")?.textContent.replace(/\s+/g, " ").trim() ?? null,
          checked: document.querySelectorAll("input[data-sel]:checked").length,
          dialogs: document.querySelectorAll("dialog[open]").length,
        };
      });
      // 进度文案的记录器：body 子树一有变动就抄一份批量条上 [data-batch-sending] 与 live region 的当前文本
      //（相邻相同只留一份）；progRead 取走整条序列。每次 render() 在各自的任务里——抄得到每一块的那一句
      const progArm = () => rpage.evaluate(() => {
        window.__prog = [];
        const read = () => {
          const bar = document.querySelector("[data-batch-sending]")?.textContent.trim() ?? null;
          const live = document.querySelector("[data-batch-live]")?.textContent ?? null;
          const last = window.__prog.at(-1);
          if (last && last.bar === bar && last.live === live) return;
          window.__prog.push({ bar, live });
        };
        const mo = new MutationObserver(read);
        mo.observe(document.body, { childList: true, subtree: true, characterData: true });
        read();
        window.__progStop = () => { mo.disconnect(); return window.__prog; };
      });
      const progRead = () => rpage.evaluate(() => window.__progStop());
      const progBars = (prog) => (prog ?? []).map((p) => p.bar).filter(Boolean);
      // 提交期间那几句的 live region 文本（只取批量条上也在报进度的那一刻——核对那一句另有断言）
      const progLives = (prog) => (prog ?? []).filter((p) => p.bar).map((p) => p.live);

      // 批量前重取不在当前页的选中条目——有上限的并行（任一时刻在途 ≤ 6）、条数不变：第 1 页选 13 条新的普通行、
      // 翻到第 2 页（都成了别页行）、把这 13 条的读全扣住，扣住期间数在途——没有上限的并行会让 13 条同时在途。
      // 放行后 13 条各读到一次、确认正文报 13 条（取消：不发批量）
      {
        const qIds = [];
        for (let i = 0; i < 13; i++) qIds.push(await mk(`审核页 · 限并发重取 ${i}`)); // 最新 → 第 1 页
        await openReview([qIds[0], qIds[12]]);
        await select(qIds);
        await turnPage(1); // 第 2 页：13 条选中行都不在当前页
        await rpage.waitForFunction(() => !document.querySelector("#lt-message .item"), null, { timeout: 10000 }).catch(() => null);
        const qHeld = [];
        let qGate;
        const qHold = new Promise((r) => { qGate = r; });
        const qRoute = async (route) => {
          if (route.request().method() !== "GET") { await route.continue(); return; }
          qHeld.push(route);
          await qHold; await route.continue();
        };
        for (const id of qIds) await rpage.route(`**/api/memories/${id}?quiet=true`, qRoute);
        const qPb = posts.length;
        gets.length = 0;
        await rpage.click('button[data-batch="active"]');
        await xUntil(() => qHeld.length >= 6); // 受限时凑满 6 条在途就停在这里等放行
        await rpage.waitForTimeout(400); // 没受限的话其余的会在这段时间里继续进扣留队列
        const qInflight = qHeld.length;
        qGate();
        await rpage.waitForSelector("#lt-confirm[open]", { timeout: 8000 }).catch(() => null);
        const qFirst = await rpage.$eval("#lt-confirm[open] .lt-confirm-text", (e) => e.textContent).catch(() => null);
        await rpage.click("#lt-confirm [data-cancel]").catch(() => null);
        const qTotal = qIds.reduce((n, id) => n + quietReads(id), 0);
        for (const id of qIds) await rpage.unroute(`**/api/memories/${id}?quiet=true`, qRoute);
        check("审核页：跨页选 13 条、只有不在当前页的被重取 → 任一时刻在途的重取 ≤ 6、总数不变",
          qInflight === 6 && qTotal === 13 && /将把选中的 13 条记忆置为启用/.test(qFirst ?? "") && posts.length === qPb,
          JSON.stringify({ qInflight, qTotal, qFirst, posts: posts.length - qPb }));
      }

      // 提交期间的进行态与防重复提交：扣住批量 POST，确认之后两个批量按钮禁用、批量条出「正在提交」（同一句进
      // live region）；扣住期间程序再点——按钮原样点、再把按钮强置可用后点（禁用条件失效时入口守卫是最后一道）
      // ——不出第二份确认框、不发第二个 POST；放行后进行态复位、选择集清空、再勾选一条即可用
      {
        const sA = await mk("审核页 · 提交期间的普通行一");
        const sB = await mk("审核页 · 提交期间的普通行二");
        await openReview([sA, sB]);
        await select([sA, sB]);
        await rpage.waitForFunction(() => !document.querySelector("#lt-message .item"), null, { timeout: 10000 }).catch(() => null);
        const sHeld = [];
        let sGate;
        const sHold = new Promise((r) => { sGate = r; });
        const sRoute = async (route) => {
          if (route.request().method() !== "POST") { await route.continue(); return; }
          sHeld.push(route);
          await sHold; await route.continue();
        };
        await rpage.route("**/api/memories/status-batch", sRoute);
        const sPb = posts.length;
        const sListBefore = gets.filter((u) => u.startsWith("/api/memories?status=pending")).length;
        await rpage.click('button[data-batch="active"]');
        await rpage.waitForSelector("#lt-confirm[open]");
        await rpage.click("#lt-confirm [data-ok]");
        await xUntil(() => sHeld.length >= 1); // 批量 POST 已扣住 = 页面处于提交态
        // 提交态的读数与「再点」在同一段页面内求值里取（整页重渲染会让元素句柄失效）
        const sDuring = await sendRead();
        await rpage.evaluate(() => { document.querySelector('button[data-batch="active"]')?.click(); }); // 按钮原样点（禁用的按钮点不动）
        await rpage.waitForTimeout(300);
        const sAfterClick = { ...(await sendRead()), held: sHeld.length, posts: posts.length - sPb };
        let sForced = null;
        if (sAfterClick.dialogs === 0) { // 上一击没开出确认框才有第二击（开着框再点会在同一个 <dialog> 上重开、抛错）
          await rpage.evaluate(() => { const b = document.querySelector('button[data-batch="active"]'); b.disabled = false; b.click(); }); // 强置可用再点
          await rpage.waitForTimeout(300);
          sForced = { ...(await sendRead()), held: sHeld.length, posts: posts.length - sPb };
        }
        // 红 / 变异阶段多出来的确认框：取消，不挡后面的流程
        await rpage.evaluate(() => { document.querySelectorAll("#lt-confirm [data-cancel]").forEach((b) => b.click()); });
        sGate();
        await rpage.waitForFunction((x) => !document.querySelector(`button[data-status="active"][data-id="${x}"]`), sA, { timeout: 15000 }).catch(() => null);
        await rpage.waitForTimeout(400);
        const sAfter = await sendRead();
        await rpage.unroute("**/api/memories/status-batch", sRoute);
        const sRelist = await until(() => gets.filter((u) => u.startsWith("/api/memories?status=pending")).length > sListBefore, 15000);
        await rpage.check("input[data-sel]"); // 复位之后再勾选一条：两个批量按钮可用
        const sReenabled = await rpage.$$eval("button[data-batch]", (bs) => bs.length === 2 && bs.every((b) => !b.disabled));
        check("审核页：批量提交期间——两个批量按钮禁用、批量条出进行态（同一句进 live region）；扣住 POST 期间程序再点（按钮原样点、把按钮强置可用再点）不出第二份确认框、不发第二个 POST；放行后进行态复位、选择集清空、再勾选即可用",
          sDuring.disabled === "both" && /正在提交第 1\/1 批/.test(sDuring.sending ?? "") && sDuring.checking === 0
            && /正在提交第 1\/1 批/.test(sDuring.live ?? "") && sDuring.busy === "true" && sDuring.dialogs === 0
            && sAfterClick.dialogs === 0 && sAfterClick.held === 1 && sAfterClick.posts === 1
            && !!sForced && sForced.dialogs === 0 && sForced.held === 1 && sForced.posts === 1
            && sAfter.sending === null && sAfter.checking === 0 && sAfter.live === "" && sAfter.busy === null
            && /已选 0 条/.test(sAfter.bar ?? "") && sAfter.checked === 0 && sAfter.dialogs === 0
            && sRelist && sReenabled === true
            && (await api(`/api/memories/${sA}`)).json.status === "active" && (await api(`/api/memories/${sB}`)).json.status === "active",
          JSON.stringify({ sDuring, sAfterClick, sForced, sAfter, sRelist, sReenabled }));
      }

      // 自动分块：选百余条不再报超限——确认之后按 100 切块、顺序提交（上一个落定才发下一个）、进度文案按批出现，
      // 全部落定后按累计的逐条结果出既有的提示；每块请求体只带本块的条目与本块提案的令牌表项。四段（每段从
      // 整页导航起——清空选择集）：① 批准 101 条 → 100 + 1，随批的在途提案只在一块里（令牌表只列本块的）；② 批准
      // 百余条、其中一条重取答 404、置顶行上的提案被剔除 → 仍 101 → 100 + 1，「已不在」进确认正文；③ 驳回百余条
      // → 100 + 余数，第 1 块扣住时第 2 块不发；④ 驳回的第 2 块请求本身失败 → 停下。
      // 待审面按修改时间降序：先补足普通行（四段各消耗一百余条），置顶行上的提案与在途提案建在补的行之前（更旧 →
      // 落在后页）；每段翻到它们那一页选上、翻回第 1 页全选——第 1 页的全选都在补的普通行里（没有提案、不被剔除）
      const page1Ids = async () => (await api("/api/memories?status=pending&limit=100&offset=0")).json.map((m) => m.id);
      const pendingCount = async () => {
        let n = 0;
        for (let off = 0; off < 6000; off += 100) {
          const rows = (await api(`/api/memories?status=pending&limit=100&offset=${off}`)).json;
          n += rows.length;
          if (rows.length < 100) break;
        }
        return n;
      };
      // 当前页（按页码取同一页的接口读数）上在场的普通行——页边界上修改时间并列的行在两次列表请求间会互换，只取交集
      const plainOnPage = async () => {
        const p = await rvPageNo();
        const shown = new Set(await rpage.$$eval("input[data-sel]", (els) => els.map((e) => e.dataset.sel)));
        return (await api(`/api/memories?status=pending&limit=100&offset=${(p - 1) * 100}`)).json
          .filter((m) => m.status === "pending" && !m.proposal_kind && m.proposal_target_pinned !== true)
          .map((m) => m.id)
          .filter((id) => shown.has(id));
      };
      const checkedIds = () => rpage.$$eval("input[data-sel]:checked", (els) => els.map((e) => e.dataset.sel));
      const listGets = () => gets.filter((u) => u.startsWith("/api/memories?status=pending")).length;
      const batchPostsSince = (from) => posts.slice(from).filter((x) => x.url === "/api/memories/status-batch");
      const cPin = await mkProposal("审核页 · 分块的置顶目标", true); // 置顶行上的提案：各段被剔除、留在待审面
      const cProp = await mkProposal("审核页 · 分块的在途提案目标", false); // 未置顶目标的提案：① 段随批
      const cFill = Math.max(0, 480 - (await pendingCount()));
      for (let i = 0; i < cFill; i++) await mk(`审核页 · 分块填充 ${i}`);

      // ① 批准 101 条：后页选置顶行上的提案（被剔除）与一条未置顶目标的提案，第 1 页全选普通行（100 条）
      let c1 = { ready: false, selected: -1, page1: null, dialog: false, first: null, danger: null, posts: null, prog: null, after: null, relist: null, tips: null };
      {
        await openReview([(await page1Ids())[0]]);
        const c1Found = await turnUntil(cPin.p);
        if (c1Found) {
          await rpage.waitForFunction(() => !document.querySelector("#lt-message .item"), null, { timeout: 10000 }).catch(() => null);
          await select([cPin.p, cProp.p]);
          await turnHome();
          await rpage.check("input[data-sel-all]");
        }
        c1.page1 = await checkedIds();
        c1.selected = c1.page1.length;
        c1.ready = c1Found && c1.selected === 100 && !c1.page1.includes(cPin.p) && !c1.page1.includes(cProp.p);
        if (c1.ready) {
          const c1Pb = posts.length;
          gets.length = 0;
          await progArm();
          await rpage.click('button[data-batch="active"]');
          c1.dialog = await rpage.waitForSelector("#lt-confirm[open]", { timeout: 8000 }).then(() => true, () => false);
          if (c1.dialog) {
            c1.first = await rpage.textContent("#lt-confirm .lt-confirm-text");
            c1.danger = await rpage.$eval("#lt-confirm [data-ok]", (b) => b.classList.contains("danger"));
            await rpage.click("#lt-confirm [data-ok]");
            await rpage.waitForFunction((x) => !document.querySelector(`button[data-status="active"][data-id="${x}"]`), c1.page1[0], { timeout: 20000 }).catch(() => null);
            await rpage.waitForTimeout(500); // 应答之后的重读与收尾
          }
          c1.prog = await progRead();
          c1.posts = batchPostsSince(c1Pb);
          c1.tips = await rpage.$$eval("#lt-message .item", (els) => els.map((e) => e.textContent.trim()));
          c1.after = await sendRead();
          c1.relist = await until(() => listGets() > 0, 15000);
        }
      }
      {
        const sizes = (c1.posts ?? []).map((p) => p.body.ids.length);
        const idss = (c1.posts ?? []).map((p) => p.body.ids);
        const keys = (c1.posts ?? []).map((p) => Object.keys(p.body.expected_proposal_versions ?? {}));
        const firstN = Number(/将把选中的 (\d+) 条/.exec(c1.first ?? "")?.[1]);
        const sent = [...c1.page1, cProp.p].sort();
        const propChunk = idss.findIndex((ids) => ids.includes(cProp.p)); // 随批的提案所在的那一块
        check("审核页：选中百余条、剔除置顶行上的提案后恰 101 条 → 照常出确认（第一行条数 + 被排除条数 = 选择集条数）、请求恰 2 个（100 + 1）、每个请求体的 expected_proposal_versions 只含本块的提案 id",
          c1.ready && c1.dialog && c1.danger === true && (c1.first ?? "").split("\n")[0] === "将把选中的 101 条记忆置为启用。"
            && (c1.first ?? "").includes("其中 1 条是在途提案——批准会改写目标行")
            && (c1.first ?? "").includes("1 条的目标是置顶行，不随批量批准") && firstN + 1 === 102
            && JSON.stringify(sizes) === JSON.stringify([100, 1])
            && (c1.posts ?? []).every((p) => p.body.status === "active" && p.body.reason === "review batch" && p.body.expected_target_pinned === false)
            && propChunk >= 0 && JSON.stringify(keys[propChunk]) === JSON.stringify([cProp.p]) && keys[1 - propChunk].length === 0
            && c1.posts[propChunk].body.expected_proposal_versions[cProp.p] === 0
            && JSON.stringify([...idss.flat()].sort()) === JSON.stringify(sent) && !idss.flat().includes(cPin.p)
            && progBars(c1.prog).join("|") === "正在提交第 1/2 批…|正在提交第 2/2 批…"
            && progLives(c1.prog).join("|") === "正在提交第 1/2 批…|正在提交第 2/2 批…"
            && (c1.tips ?? []).includes("批量完成：101 条已处理")
            && c1.after?.sending === null && /已选 0 条/.test(c1.after?.bar ?? "") && c1.after?.live === "" && c1.relist
            && (await api(`/api/memories/${cPin.p}`)).json.status === "pending"
            && (await api(`/api/memories/${cProp.t}`)).json.body === PROPOSAL_BODY,
          JSON.stringify(c1));
      }

      // ② 批准百余条：后页选置顶行上的提案（被剔除）与两条普通行（第一条重取答 404 → 跳过），第 1 页全选 →
      // 101 条 → 100 + 1；「已不在」进确认正文第二行、不出提示条
      let c2 = { ready: false, selected: -1, gone: null, mate: null, dialog: false, first: null, posts: null, tips: null, gets: -1, after: null };
      {
        const c2Top = (await page1Ids())[0];
        await openReview([c2Top]);
        const c2Found = await turnUntil(cPin.p);
        let c2Plain = [];
        if (c2Found) {
          await rpage.waitForFunction(() => !document.querySelector("#lt-message .item"), null, { timeout: 10000 }).catch(() => null);
          c2Plain = (await plainOnPage()).slice(0, 2);
          if (c2Plain.length === 2) await select([cPin.p, ...c2Plain]);
          await turnHome();
          await rpage.check("input[data-sel-all]");
        }
        c2.gone = c2Plain[0] ?? null;
        c2.mate = c2Plain[1] ?? null;
        const c2On1 = new Set(await checkedIds());
        c2.selected = c2On1.size;
        c2.ready = c2Found && c2Plain.length === 2 && c2.selected === 100 && !c2On1.has(cPin.p) && !c2Plain.some((id) => c2On1.has(id));
        if (c2.ready) {
          const c2Path = `/api/memories/${c2.gone}`;
          allow4xx.add(c2Path); // 有意制造的 404：在「无 4xx-5xx」守卫上放行本路径，用完即撤
          const c2Route = (route) => (route.request().method() !== "GET"
            ? route.continue()
            : route.fulfill({ status: 404, contentType: "application/json", body: JSON.stringify({ error: "memory gone probe" }) }));
          await rpage.route(`**${c2Path}?quiet=true`, c2Route);
          const c2Pb = posts.length;
          gets.length = 0;
          await rpage.click('button[data-batch="active"]');
          c2.dialog = await rpage.waitForSelector("#lt-confirm[open]", { timeout: 8000 }).then(() => true, () => false);
          if (c2.dialog) {
            c2.first = await rpage.textContent("#lt-confirm .lt-confirm-text");
            await rpage.click("#lt-confirm [data-ok]");
            await rpage.waitForFunction((x) => !document.querySelector(`button[data-status="active"][data-id="${x}"]`), c2Top, { timeout: 20000 }).catch(() => null);
            await rpage.waitForTimeout(500);
          }
          c2.gets = gets.filter((u) => u === `${c2Path}?quiet=true`).length; // 重取只读它一次（答 404 后从选择集清掉）
          c2.posts = batchPostsSince(c2Pb);
          c2.tips = await rpage.$$eval("#lt-message .item", (els) => els.map((e) => e.textContent.trim()));
          c2.after = await sendRead();
          await rpage.unroute(`**${c2Path}?quiet=true`, c2Route);
          allow4xx.delete(c2Path);
        }
      }
      {
        const c2Sizes = (c2.posts ?? []).map((p) => p.body.ids.length);
        const c2Ids = (c2.posts ?? []).flatMap((p) => p.body.ids);
        check("审核页：选百余条、重取答 404 的行跳过、置顶行上的提案被剔除 → 确认正文第一行报实际条数、第二行报『已不在』、POST 恰 ceil(n/100) 个（100 + 1）、全部落账、选择集清空；404 的行与置顶行上的提案仍在待审面",
          c2.ready && c2.dialog && (c2.first ?? "").split("\n").slice(0, 2).join("|") === "将把选中的 101 条记忆置为启用。|1 条选中的行已不在——已跳过"
            && (c2.first ?? "").includes("1 条的目标是置顶行，不随批量批准")
            && JSON.stringify(c2Sizes) === JSON.stringify([100, 1])
            && (c2.posts ?? []).every((p) => JSON.stringify(Object.keys(p.body)) === JSON.stringify(["ids", "status", "reason"]) && p.body.status === "active" && p.body.reason === "review batch")
            && c2Ids.length === 101 && !c2Ids.includes(c2.gone) && !c2Ids.includes(cPin.p) && c2Ids.includes(c2.mate)
            && (c2.tips ?? []).includes("批量完成：101 条已处理") && !(c2.tips ?? []).some((x) => /读取失败/.test(x))
            && c2.gets === 1 && /已选 0 条/.test(c2.after?.bar ?? "") && c2.after?.sending === null
            && (await api(`/api/memories/${c2.gone}`)).json.status === "pending" && (await api(`/api/memories/${cPin.p}`)).json.status === "pending"
            && (await api(`/api/memories/${c2.mate}`)).json.status === "active",
          JSON.stringify(c2));
      }

      // ③ 驳回百余条：第 2 页选两条普通行、第 1 页全选 → 102 条 → 100 + 2；第 1 块的 POST 扣住期间第 2 块不发
      //（上一个落定才发下一个），期间两个批量按钮禁用、批量条与 live region 都是「正在提交第 1/2 批」
      let c3 = { ready: false, selected: -1, page1: null, mates: null, top: null, dialog: false, first: null, danger: null, held: -1, during: null, posts: null, prog: null, tips: null, gets: -1, after: null };
      {
        const c3Top = (await page1Ids())[0];
        await openReview([c3Top]);
        const c3Next = await rpage.$('button[data-seg="pending"][data-dir="1"]');
        const c3HasNext = !!c3Next && !(await c3Next.isDisabled());
        let c3Plain = [];
        if (c3HasNext) {
          await turnPage(1);
          c3Plain = (await plainOnPage()).slice(0, 2);
          if (c3Plain.length === 2) await select(c3Plain);
          await turnHome();
          await rpage.check("input[data-sel-all]");
        }
        c3.page1 = await checkedIds();
        c3.selected = c3.page1.length;
        c3.mates = c3Plain; // 别页那两条先勾——选择集按勾选先后排，它们落在第 1 块
        c3.top = c3Top;
        c3.ready = c3HasNext && c3Plain.length === 2 && c3.selected === 100 && !c3Plain.some((id) => c3.page1.includes(id));
        if (c3.ready) {
          const c3Held = [];
          let c3Gate;
          const c3Hold = new Promise((r) => { c3Gate = r; });
          const c3Route = async (route) => {
            if (route.request().method() !== "POST") { await route.continue(); return; }
            c3Held.push(route);
            await c3Hold; await route.continue();
          };
          await rpage.route("**/api/memories/status-batch", c3Route);
          const c3Pb = posts.length;
          gets.length = 0;
          await progArm();
          await rpage.click('button[data-batch="archived"]');
          c3.dialog = await rpage.waitForSelector("#lt-confirm[open]", { timeout: 8000 }).then(() => true, () => false);
          if (c3.dialog) {
            c3.first = await rpage.textContent("#lt-confirm .lt-confirm-text");
            c3.danger = await rpage.$eval("#lt-confirm [data-ok]", (b) => b.classList.contains("danger"));
            await rpage.click("#lt-confirm [data-ok]");
            await xUntil(() => c3Held.length >= 1); // 第 1 块已扣住
            await rpage.waitForTimeout(400); // 第 2 块若不等上一块落定就发，会在这段时间里进扣留队列
            c3.held = c3Held.length;
            c3.during = await sendRead();
            c3Gate();
            await rpage.waitForFunction((x) => !document.querySelector(`button[data-status="active"][data-id="${x}"]`), c3Top, { timeout: 20000 }).catch(() => null);
            await rpage.waitForTimeout(500);
          }
          c3.gets = gets.filter((u) => /^\/api\/memories\/[^/]+$/.test(u)).length; // 驳回不重取：不读单条（带不带查询串都算）
          c3.posts = batchPostsSince(c3Pb);
          c3.prog = await progRead();
          c3.tips = await rpage.$$eval("#lt-message .item", (els) => els.map((e) => e.textContent.trim()));
          c3.after = await sendRead();
          await rpage.unroute("**/api/memories/status-batch", c3Route);
        }
      }
      {
        const c3Sizes = (c3.posts ?? []).map((p) => p.body.ids.length);
        const c3Ids = (c3.posts ?? []).flatMap((p) => p.body.ids);
        const c3Sent = [...c3.page1, ...c3.mates].sort();
        check("审核页：选百余条点『批量驳回』→ 确认正文报总数、POST 恰 ceil(n/100) 个、每个 ≤ 100 且顺序发（上一个落定才发下一个）、进度文案按序出现、全部落账、选择集清空",
          c3.ready && c3.dialog && c3.danger === true && c3.first === "将把选中的 102 条记忆置为禁用。" && c3.gets === 0
            && JSON.stringify(c3Sizes) === JSON.stringify([100, 2])
            && (c3.posts ?? []).every((p) => JSON.stringify(Object.keys(p.body)) === JSON.stringify(["ids", "status", "reason"]) && p.body.status === "archived" && p.body.reason === "review batch")
            && JSON.stringify([...c3Ids].sort()) === JSON.stringify(c3Sent)
            && c3.held === 1 && c3.during?.disabled === "both" && /正在提交第 1\/2 批/.test(c3.during?.sending ?? "")
            && /正在提交第 1\/2 批/.test(c3.during?.live ?? "") && c3.during?.busy === "true" && c3.during?.checking === 0
            && progBars(c3.prog).join("|") === "正在提交第 1/2 批…|正在提交第 2/2 批…"
            && progLives(c3.prog).join("|") === "正在提交第 1/2 批…|正在提交第 2/2 批…"
            && (c3.tips ?? []).includes("批量完成：102 条已处理")
            && /已选 0 条/.test(c3.after?.bar ?? "") && c3.after?.sending === null && c3.after?.live === ""
            && (await api(`/api/memories/${c3.mates[0]}`)).json.status === "archived" && (await api(`/api/memories/${c3.mates[1]}`)).json.status === "archived"
            && (await api(`/api/memories/${c3.top}`)).json.status === "archived",
          JSON.stringify(c3));
      }

      // ④ 驳回百余条、第 2 块的请求本身失败（500——拿不到逐条结果）→ 停下：第 1 块的 100 条照常落账并提示，
      // 第 2 块那一条（选择集按勾选先后排：第 1 页全选的最后一条）保持选中（勾选态与计数都在）、仍待审；提示写明
      // 前几批已提交与失败的那一批；进行态复位
      let c4 = { ready: false, selected: -1, page1: null, mate: null, unsent: null, top: null, dialog: false, first: null, posts: null, tips: null, after: null, unsentChecked: null };
      {
        const c4Top = (await page1Ids())[0];
        await openReview([c4Top]);
        const c4Next = await rpage.$('button[data-seg="pending"][data-dir="1"]');
        const c4HasNext = !!c4Next && !(await c4Next.isDisabled());
        let c4Plain = [];
        if (c4HasNext) {
          await turnPage(1);
          c4Plain = (await plainOnPage()).slice(0, 1);
          if (c4Plain.length === 1) await select(c4Plain);
          await turnHome();
          await rpage.check("input[data-sel-all]");
        }
        c4.page1 = await checkedIds();
        c4.selected = c4.page1.length;
        c4.mate = c4Plain[0] ?? null;
        c4.unsent = c4.page1.at(-1) ?? null; // 第 2 块 = 101 条里的最后一条
        c4.top = c4Top;
        c4.ready = c4HasNext && c4Plain.length === 1 && c4.selected === 100 && !c4.page1.includes(c4.mate);
        if (c4.ready) {
          const c4Path = "/api/memories/status-batch";
          allow4xx.add(c4Path); // 有意制造的 500：同上
          let c4N = 0;
          const c4Route = async (route) => {
            if (route.request().method() !== "POST") { await route.continue(); return; }
            c4N += 1;
            if (c4N === 2) {
              await route.fulfill({ status: 500, contentType: "application/json", body: JSON.stringify({ error: "chunk probe" }) });
              return;
            }
            await route.continue();
          };
          await rpage.route(`**${c4Path}`, c4Route);
          const c4Pb = posts.length;
          await rpage.click('button[data-batch="archived"]');
          c4.dialog = await rpage.waitForSelector("#lt-confirm[open]", { timeout: 8000 }).then(() => true, () => false);
          if (c4.dialog) {
            c4.first = await rpage.textContent("#lt-confirm .lt-confirm-text");
            await rpage.click("#lt-confirm [data-ok]");
            await rpage.waitForFunction((x) => !document.querySelector(`button[data-status="active"][data-id="${x}"]`), c4Top, { timeout: 20000 }).catch(() => null);
            await rpage.waitForTimeout(500);
          }
          c4.posts = batchPostsSince(c4Pb);
          c4.tips = await rpage.$$eval("#lt-message .item", (els) => els.map((e) => e.textContent.trim()));
          c4.after = await sendRead();
          c4.unsentChecked = await rpage.$eval(`input[data-sel="${c4.unsent}"]`, (e) => e.checked).catch(() => null);
          await rpage.unroute(`**${c4Path}`, c4Route);
          allow4xx.delete(c4Path);
        }
      }
      {
        const c4Sizes = (c4.posts ?? []).map((p) => p.body.ids.length);
        const c4First = (c4.posts ?? [])[0]?.body.ids ?? [];
        check("审核页：自动分块提交时某一批的请求本身失败 → 停下：已提交的批照常落账并提示、未提交的条目保持选中（勾选态与计数都在）、提示写明前几批已提交与失败的那一批、进行态复位",
          c4.ready && c4.dialog && c4.first === "将把选中的 101 条记忆置为禁用。"
            && JSON.stringify(c4Sizes) === JSON.stringify([100, 1])
            && c4First.length === 100 && c4First[0] === c4.mate && c4First.slice(1).every((id) => c4.page1.includes(id))
            && (c4.posts ?? [])[1]?.body.ids.join() === c4.unsent
            && (c4.tips ?? []).some((x) => /第 2 批提交失败（共 2 批，前 1 批已提交）：HTTP 500 chunk probe——未提交的条目保持选中/.test(x))
            && (c4.tips ?? []).includes("批量完成：100 条已处理")
            && (await api(`/api/memories/${c4.top}`)).json.status === "archived" && (await api(`/api/memories/${c4.mate}`)).json.status === "archived"
            && (await api(`/api/memories/${c4.unsent}`)).json.status === "pending"
            && c4.after?.sending === null && c4.after?.checking === 0 && c4.after?.busy === null && c4.after?.live === ""
            && /已选 1 条/.test(c4.after?.bar ?? "") && c4.after?.checked === 1 && c4.unsentChecked === true && c4.after?.enabled === true,
          JSON.stringify(c4));
      }
    await rpage.context().close();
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
    await qpage.goto(base + (await codeLoginUrl("root")));
    await qpage.waitForSelector(".lt-sider nav");
    await qpage.goto(base + "/app/review");
    await qpage.waitForSelector(`button[data-qexp="${CID}"]`);
    // 展开前：行内 id 单元格对置顶的一侧带「置顶行」tag（键盘流不展开也能看到）
    const rowPins = await qpage.$$eval(`tr[data-cid="${CID}"] td:nth-child(3) .lt-tag`, (ts) =>
      ts.map((x) => ({ text: x.textContent.trim(), tip: x.title })));
    check("裁决队列：未展开的行内置顶一侧带「置顶行」tag（键盘流可见）",
      rowPins.length === 1 && rowPins[0].text.includes("置顶行") && rowPins[0].tip === "人工置顶的常驻行",
      JSON.stringify(rowPins));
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
  });

  // ---- D. 普通用户 bob ----
  await scene("bob", [], async () => {
    const page = await newPage(browser, "bob");
    await page.goto(base + (await codeLoginUrl("bob")));
    await page.waitForSelector(".lt-sider nav");
    await page
      .waitForFunction(() => !document.querySelector('.lt-sider nav a[href="/app/export"]'), null, { timeout: 10000 })
      .catch(() => {});
    const hrefs = await page.$$eval(".lt-sider nav a", (as) => as.map((a) => a.getAttribute("href")));
    check(
      "普通用户：管理组（含 export）整组被裁",
      !hrefs.some((h) =>
        ["/app/acl", "/app/users", "/app/teams", "/app/webhooks", "/app/audit", "/app/export", "/app/system"].includes(h),
      ),
      hrefs.join(" "),
    );
    check("普通用户：工作台组保留检索与实体入口", hrefs.includes("/app/search") && hrefs.includes("/app/entities"), hrefs.join(" "));
    check("普通用户：工作台组无记忆图谱入口", !hrefs.includes("/app/graph"), hrefs.join(" "));
    await page.goto(base + "/app/export");
    await page.waitForSelector("#export-form");
    allow4xx.add("/api/export");
    await page.click('#export-form button[type="submit"]');
    await page.waitForSelector("#lt-alert", { state: "visible" });
    allow4xx.clear();
    check(
      "普通用户直连导出页：提交 → 403 横幅、留在本页",
      /403/.test(await page.textContent("#lt-alert")) && page.url().endsWith("/app/export"),
    );

    // 角色位随行下发（viewer_role——服务端按请求者对该行 scope 的有效角色算）：bob 对 team:demo 是兜底
    // Reader。审核页：待审 / 矛盾行在场，但没有行内裁决按钮、行首出「需要管理员权限」的说明；勾选框不可勾、
    // 全选不可用、两个批量按钮 disabled。修前：按钮无条件出、勾选框可勾——点了 403
    await page.goto(base + "/app/review");
    await page.waitForSelector("#page-body td.rowlink");
    await drain(page);
    const rvRole = await page.evaluate(() => ({
      rows: document.querySelectorAll("#page-body tr:has(td.rowlink)").length,
      buttons: document.querySelectorAll("#page-body button[data-status]").length,
      sels: document.querySelectorAll("#page-body input[data-sel]").length,
      selsDisabled: [...document.querySelectorAll("#page-body input[data-sel]")].every((c) => c.disabled),
      selAll: (() => {
        const c = document.querySelector("#page-body input[data-sel-all]");
        return c ? { disabled: c.disabled, title: c.title } : null;
      })(),
      batch: [...document.querySelectorAll("#page-body button[data-batch]")].map((b) => b.disabled),
      notes: [...document.querySelectorAll("#page-body td [data-role-note]")].map((n) => n.textContent.trim()),
    }));
    check("普通用户：审核页有待审行但没有行内裁决按钮（角色位 reader），操作格出「需要管理员权限」说明",
      rvRole.rows > 0 && rvRole.buttons === 0 && rvRole.notes.length === rvRole.rows
        && rvRole.notes.every((x) => x === "需要管理员权限"),
      JSON.stringify(rvRole));
    check("普通用户：审核页行首勾选框不可勾（待审段每行一只、全 disabled）、全选不可用、两个批量按钮 disabled",
      rvRole.sels > 0 && rvRole.selsDisabled && !!rvRole.selAll && rvRole.selAll.disabled === true
        && rvRole.selAll.title === "需要管理员权限" && rvRole.batch.length === 2 && rvRole.batch.every(Boolean),
      JSON.stringify(rvRole));

    // team:demo 待审行（链头 S）的详情页：没有批准 / 禁用 / 恢复 / 编辑 / 置顶，版本链不出「回滚到此版」，
    // 操作区出两句权限说明
    await page.goto(base + `/app/memories/detail?id=${S}`);
    await page.waitForSelector("#page-body .mem-detail");
    await drain(page);
    const dtReader = await page.evaluate(() => ({
      approve: !!document.querySelector("#btn-approve"),
      archive: !!document.querySelector("#btn-archive"),
      restore: !!document.querySelector("#btn-restore"),
      edit: !!document.querySelector("#btn-edit"),
      pin: !!document.querySelector("#btn-pin"),
      rb: document.querySelectorAll("#page-body [data-rb]").length,
      notes: [...document.querySelectorAll("#page-body .actions-row [data-role-note]")].map((n) => n.textContent.trim()),
    }));
    check("普通用户：team:demo 待审行的详情页没有批准 / 禁用 / 编辑 / 置顶按钮、版本链不出回滚，操作区出权限说明",
      !dtReader.approve && !dtReader.archive && !dtReader.restore && !dtReader.edit && !dtReader.pin && dtReader.rb === 0
        && dtReader.notes.includes("需要管理员权限：批准 / 禁用 / 恢复 / 回滚")
        && dtReader.notes.includes("需要本范围的编辑权限：编辑 / 置顶"),
      JSON.stringify(dtReader));

    // team:demo 的矛盾态行（有版本链、不带提案指针）：批准 / 禁用 / 恢复都不出（状态不在那三态里），
    // 版本链上的「回滚到此版」按 admin 收起——操作区照出「需要管理员权限」那句。修前：这句只看待审 /
    // 启用 / 可恢复三态，矛盾行的回滚入口静默消失、只剩编辑权限那句。正向对照：超管开同一行看得到回滚键
    const cRow = await mk("team:demo · 矛盾态的行");
    const cSet = await api(`/api/memories/${cRow}/status`, { method: "POST", body: JSON.stringify({ status: "conflict" }) });
    const cVers = await api(`/api/memories/${cRow}/versions`);
    await page.goto(base + `/app/memories/detail?id=${cRow}`);
    await page.waitForSelector("#page-body .mem-detail");
    await drain(page);
    const dtConflict = await page.evaluate(() => ({
      status: document.querySelector("#page-body .lt-card-head .extra")?.textContent ?? "",
      approve: !!document.querySelector("#btn-approve"),
      archive: !!document.querySelector("#btn-archive"),
      restore: !!document.querySelector("#btn-restore"),
      rb: document.querySelectorAll("#page-body [data-rb]").length,
      diffs: document.querySelectorAll("#page-body [data-diff]").length,
      notes: [...document.querySelectorAll("#page-body .actions-row [data-role-note]")].map((n) => n.textContent.trim()),
    }));
    const rpage = await newPage(browser, "bob-conflict-root");
    await rpage.goto(base + (await codeLoginUrl("root")));
    await rpage.waitForSelector(".lt-sider nav");
    await rpage.goto(base + `/app/memories/detail?id=${cRow}`);
    await rpage.waitForSelector("#page-body .mem-detail");
    await drain(rpage);
    const rbAdmin = await rpage.$$eval("#page-body [data-rb]", (els) => els.length);
    await rpage.context().close();
    check("普通用户：team:demo 矛盾态行的详情页不出「回滚到此版」（角色位 reader），操作区照出「需要管理员权限」那句（修前只剩编辑权限那句）",
      cSet.status === 200 && Array.isArray(cVers.json) && cVers.json.length >= 1 && /矛盾/.test(dtConflict.status)
        && !dtConflict.approve && !dtConflict.archive && !dtConflict.restore && dtConflict.rb === 0 && dtConflict.diffs >= 1
        && dtConflict.notes.includes("需要管理员权限：批准 / 禁用 / 恢复 / 回滚")
        && dtConflict.notes.includes("需要本范围的编辑权限：编辑 / 置顶")
        && rbAdmin >= 1,
      JSON.stringify({ cSet: cSet.status, vers: cVers.json?.length, rbAdmin, dtConflict }));

    // 记忆列表：team:demo 行没有置顶键（行首出锁定说明）；本人 personal:bob 的行照出
    const mineR = await api("/api/memories", {
      method: "POST",
      body: JSON.stringify({ type: "semantic", title: "bob 自己的待审行", body: "本人库的待审行正文，用于浏览器级验证。", scope: "personal:bob" }),
    }, bobTok);
    const mine = mineR.json?.id;
    await page.goto(base + "/app/memories?scope=team%3Ademo");
    await page.waitForSelector("#page-body tr.rowlink");
    await drain(page);
    const pinTeam = await page.evaluate(() => ({
      rows: document.querySelectorAll("#page-body tr.rowlink").length,
      pins: document.querySelectorAll("#page-body button[data-pin]").length,
      locks: [...document.querySelectorAll("#page-body [data-pin-locked]")].map((n) => n.title),
    }));
    await page.goto(base + "/app/memories?scope=personal%3Abob");
    await page.waitForFunction((id) => !!document.querySelector(`tr.rowlink[data-x="${id}"]`), mine, { timeout: 15000 });
    await drain(page);
    const pinMine = await page.evaluate((id) => {
      const tr = document.querySelector(`tr.rowlink[data-x="${id}"]`);
      return { pins: tr ? tr.querySelectorAll("button[data-pin]").length : -1, locks: document.querySelectorAll("#page-body [data-pin-locked]").length };
    }, mine);
    check("普通用户：记忆列表 team:demo 行没有置顶键、行首出锁定说明（角色位 reader）；本人 personal:bob 的行照出置顶键（admin）",
      mineR.status === 201 && !!mine && pinTeam.rows > 0 && pinTeam.pins === 0 && pinTeam.locks.length === pinTeam.rows
        && pinTeam.locks.every((x) => x === "置顶需要本范围的编辑权限") && pinMine.pins === 1 && pinMine.locks === 0,
      JSON.stringify({ mineR: mineR.status, pinTeam, pinMine }));

    // 本人 personal:bob 的待审行（admin）：详情页按钮照出——批准 / 编辑 / 置顶（归档只对启用行出），不出权限说明
    await page.goto(base + `/app/memories/detail?id=${mine}`);
    await page.waitForSelector("#page-body .mem-detail");
    await drain(page);
    const dtMine = await page.evaluate(() => ({
      approve: !!document.querySelector("#btn-approve"),
      edit: !!document.querySelector("#btn-edit"),
      pin: !!document.querySelector("#btn-pin"),
      notes: [...document.querySelectorAll("#page-body .actions-row [data-role-note]")].map((n) => n.textContent.trim()),
    }));
    check("普通用户：本人 personal:bob 的待审行详情页照出批准 / 编辑 / 置顶按钮（角色位 admin），不出权限说明",
      dtMine.approve && dtMine.edit && dtMine.pin && dtMine.notes.length === 0, JSON.stringify(dtMine));

    // 真实 403 走既有分支到真实服务端（详情页的 403 流程此前是改写应答）：超管个人库的行 bob 无读权——
    // 版本链与行两次读都答 403（路径挂白名单）；空态说「无权查看」、骨架不在、服务端原话在顶部横幅里
    const rootRow = await mk("超管个人库 · bob 无读权的行", "personal:root");
    allow4xx.add(`/api/memories/${rootRow}`);
    allow4xx.add(`/api/memories/${rootRow}/versions`);
    await page.goto(base + `/app/memories/detail?id=${rootRow}`);
    const got403 = await page.waitForFunction(() => !!document.querySelector("#page-body > .lt-empty"), null, { timeout: 8000 })
      .then(() => true, () => false);
    const v403 = await page.evaluate(() => ({
      empty: document.querySelector("#page-body > .lt-empty")?.textContent?.trim() ?? null,
      skeleton: document.querySelectorAll("#page-body .skeleton").length,
      spinmask: document.querySelectorAll("#page-body .lt-spinmask").length,
      banner: document.querySelector("#lt-alert")?.style.display ?? "",
      bannerText: document.querySelector("#lt-alert [data-text]")?.textContent ?? "",
    }));
    await drain(page);
    allow4xx.delete(`/api/memories/${rootRow}`);
    allow4xx.delete(`/api/memories/${rootRow}/versions`);
    check("普通用户打开他人个人库的记忆详情（真实 403）——空态说「无权查看」、骨架不在，服务端原话在顶部横幅里",
      got403 && v403.empty === "无权查看" && v403.skeleton === 0 && v403.spinmask === 0 && v403.banner === "flex"
        && /^HTTP 403 forbidden for scope personal:root as reader/.test(v403.bannerText),
      JSON.stringify(v403));
    await page.context().close();
  });

  // ---- E. 回归：既有页面无 JS 报错且离开骨架态 ----
  await scene("regress", [], async () => {
    const page = await newPage(browser, "regress");
    await page.goto(base + (await codeLoginUrl("root")));
    await page.waitForSelector(".lt-sider nav");
    for (const p of [
      "/app/search",
      "/app/memories",
      "/app/entities",
      "/app/transcripts",
      "/app/review",
      "/app/handoffs",
      "/app/stats",
      "/app/profile",
      "/app/audit",
      "/app/system",
      "/app/acl",
      "/app/users",
      "/app/teams",
      "/app/webhooks",
    ]) {
      await page.goto(base + p);
      await page
        .waitForFunction(
          () => {
            const b = document.getElementById("page-body");
            return b && b.children.length > 0 && !b.querySelector(".lt-spinmask");
          },
          null,
          { timeout: 15000 },
        )
        .catch(() => {});
      const ready = await page.evaluate(() => {
        const b = document.getElementById("page-body");
        return !!b && b.children.length > 0 && !b.querySelector(".lt-spinmask");
      });
      check(`回归 ${p} 渲染完成`, ready);
    }
    // 统计页：提炼管道卡的分母与管道表的行数同取自在役级——退役的级
    // 不占位（分母曾写死 4）
    await page.goto(base + "/app/stats");
    await page.waitForFunction(
      () => [...document.querySelectorAll("#page-body .lt-stat .value")].some((v) =>
        /^\d+ \/ \d+$/.test(v.textContent.trim()),
      ),
      null,
      { timeout: 15000 },
    );
    const statDream = await page.evaluate(() => {
      const card = [...document.querySelectorAll("#page-body .lt-stat")].find((c) =>
        /^\d+ \/ \d+$/.test(c.querySelector(".value")?.textContent.trim() ?? ""),
      );
      const head = [...document.querySelectorAll("#page-body .lt-card-head > span:first-child")].find(
        (s) => /提炼管道|dream pipelines/.test(s.textContent),
      );
      return {
        value: card?.querySelector(".value")?.textContent.trim() ?? "",
        title: head?.textContent.trim() ?? "",
        rows: head
          ? head.closest(".lt-card").querySelectorAll("table")[0].querySelectorAll("tbody tr").length
          : -1,
      };
    });
    check(
      "统计页：提炼管道卡分母 = 管道表行数",
      /^\d+ \/ \d+$/.test(statDream.value) &&
        statDream.value.split(" / ")[1] === String(statDream.rows) &&
        statDream.rows >= 1,
      JSON.stringify(statDream),
    );
    // 语言切换（en）下实体页 title
    await page.context().addCookies([{ name: "lt-lang", value: "en", url: base }]);
    await page.goto(base + "/app/entities");
    await page.waitForSelector("#toolbar input[name='scope']");
    const enTitle = await page.title();
    check("en：实体页 title 服务端换译", enTitle === "Entities · LingTai", enTitle);
    await page.goto(base + "/app/export");
    await page.waitForSelector("#export-form");
    check("en：导出页 title 换译", (await page.title()) === "Export · LingTai", await page.title());
    {
      const enHint = await page.evaluate(() => {
        const cb = document.querySelector('#export-form input[name="with_transcripts"]');
        const box = cb ? cb.closest(".lt-field") : null;
        const el = box ? box.querySelector(".lt-field-hint") : null;
        return el ? el.textContent : "";
      });
      check(
        "en：导出页附带底账提示换译",
        enHint.includes("ignore the scope filter above") && enHint.includes("other people"),
        enHint,
      );
    }
    await page.goto(base + "/app/stats");
    // 卡名与表名两处都在场再读（等到一处就读两处——高负载下偶发只读到一处）
    await page.waitForFunction(
      () => [...document.querySelectorAll("#page-body .lt-stat .label, #page-body .lt-card-head > span:first-child")]
        .filter((n) => n.textContent.trim() === "dream pipelines").length >= 2,
      null,
      { timeout: 15000 },
    );
    const enStat = await page.evaluate(() =>
      [...document.querySelectorAll("#page-body .lt-stat .label, #page-body .lt-card-head > span:first-child")]
        .map((n) => n.textContent.trim())
        .filter((s) => /dream pipelines/.test(s)),
    );
    check(
      "en：统计页提炼管道的卡名与表名不带级数",
      enStat.length === 2 && enStat.every((s) => s === "dream pipelines"),
      JSON.stringify(enStat),
    );
    await page.context().close();
  });

  // ---- F. bootstrap 超管（auth_token，无 users 行）开个人设置页 ----
  // 有效凭据的「我是谁」必须成功：停在原页看说明，不被 401 分流踢去登录
  // 提示页。本段不设 4xx 白名单——/api/me/profile 回 401 即套件转红。
  await scene("boot-profile", [], async () => {
    const page = await newPage(browser, "boot-profile");
    // bootstrap 超管 = auth_token 注入身份 default（直注 cookie）——码换发
    // 身份必带一枚 login-code 令牌（签发即落 user_tokens），令牌表空态
    // 断言要用无令牌身份
    await page.context().addCookies([{ name: "lingtai_auth", value: boot, url: base }]);
    await page.goto(base + "/app/profile");
    await page.waitForSelector(".lt-sider nav");
    await page.goto(base + "/app/profile");
    await page.waitForSelector("#profile-noprofile", { timeout: 15000 }).catch(() => {});
    const note = async () =>
      (await page.$("#profile-noprofile")) ? (await page.textContent("#profile-noprofile")) : "";
    const body = async () => ((await page.$("#page-body")) ? page.textContent("#page-body") : "");
    check(
      "bootstrap 超管：/app/profile 停在原页",
      new URL(page.url()).pathname === "/app/profile",
      page.url(),
    );
    const zh = await note();
    check(
      "bootstrap 超管：显示无档案说明、不出编辑表单",
      /没有个人档案/.test(zh) && (await page.$("#profile-form")) === null,
      zh.slice(0, 80),
    );
    check("bootstrap 超管：令牌表照常渲染（空态）", /（无令牌）/.test(await body()));
    await page.screenshot({ path: path.join(shots, "profile-noprofile.png"), fullPage: true });
    await page.context().addCookies([{ name: "lt-lang", value: "en", url: base }]);
    await page.goto(base + "/app/profile");
    await page.waitForSelector("#profile-noprofile", { timeout: 15000 }).catch(() => {});
    const en = await note();
    check("en：无档案说明英文", /no profile/.test(en) && !/档案|账号/.test(en), en.slice(0, 80));
    await page.context().close();
  });

  // ---- F2. 时间显示：绝对时间按浏览器时区换算 ----
  // 服务端时间戳恒 UTC（RFC3339 …Z）；界面上的绝对时间要换算到浏览器时区——
  // 「截 ISO 串」显示的是 UTC 墙钟，比本地慢一个时差。本段把浏览器时区钉在
  // UTC+8、用固定的接口载荷验渲染，读数不依赖本机时区。
  await scene("time-local", [], async () => {
    const AT = "2026-06-15T23:30:00.000000000Z"; // UTC 23:30 = 次日 07:30（UTC+8）
    const LOCAL = "2026-06-16 07:30:00";
    const page = await newPage(browser, "time-local", { timezoneId: "Asia/Shanghai" });
    await page.goto(base + (await codeLoginUrl("root")));
    await page.waitForSelector(".lt-sider nav");
    const pinned = await page.evaluate((at) => new Date(at).getHours(), AT);
    check("时间显示：夹具前提——浏览器时区钉在 UTC+8", pinned === 7, String(pinned));
    // ① 共享的格式化函数对各种输入形态的输出
    const fn = await page.evaluate(async (at) => {
      const m = await import("/static/js/common.js");
      const out = {};
      try {
        out.z = m.fmtAt(at);
        out.offset = m.fmtAt("2026-06-16T07:30:00+08:00");
        out.naiveT = m.fmtAt("2026-06-15T23:30:00");
        out.naiveSpace = m.fmtAt("2026-06-15 23:30:00");
        out.dateOnly = m.fmtAt("2026-06-15");
        out.empty = m.fmtAt(null);
        out.emptyDash = m.fmtAt("", "—");
        out.junk = m.fmtAt("not-a-time");
        out.old = m.relTime(at);
        out.oldAt = m.relAt(at);
      } catch (e) {
        out.err = String(e);
      }
      return out;
    }, AT);
    check(
      "时间显示：UTC 时间戳换算到浏览器时区（UTC 23:30 → 次日 07:30）",
      fn.z === LOCAL,
      JSON.stringify(fn),
    );
    check("时间显示：带偏移量的时间戳同样换算", fn.offset === LOCAL, String(fn.offset));
    check(
      "时间显示：无时区标记的裸串按 UTC 读（服务端全系统 UTC）",
      fn.naiveT === LOCAL && fn.naiveSpace === LOCAL,
      `${fn.naiveT} | ${fn.naiveSpace}`,
    );
    check("时间显示：只有日期的值不换算", fn.dateOnly === "2026-06-15", String(fn.dateOnly));
    check(
      "时间显示：空值回落（缺省空串，可指定占位）",
      fn.empty === "" && fn.emptyDash === "—",
      `${JSON.stringify(fn.empty)} | ${fn.emptyDash}`,
    );
    check("时间显示：认不出的串原样显示", fn.junk === "not-a-time", String(fn.junk));
    check(
      "相对时间：超过 30 天只剩日期，日期与悬停的绝对时间都按浏览器时区",
      fn.old === "2026-06-16" && fn.oldAt === `<span title="${LOCAL}">2026-06-16</span>`,
      `${fn.old} | ${fn.oldAt}`,
    );
    // ② 真页面对固定载荷的渲染：三种既有写法（直出绝对值 / 空值占位 / 相对形态）各验一处
    const json = (body) => (route) =>
      route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify(body) });
    const cells = () => page.$$eval("#page-body tbody td", (tds) => tds.map((x) => x.textContent.trim()));
    await page.route(/\/api\/users$/, json([{ username: "u1", is_admin: false, created_at: AT }]));
    await page.goto(base + "/app/users");
    await page.waitForSelector("#page-body table");
    const userCells = await cells();
    check("用户清单：创建时间是浏览器时区", userCells.includes(LOCAL), JSON.stringify(userCells));
    await page.route(
      /\/api\/handoffs\?/,
      json([
        {
          id: "h-0000000000000001",
          from_user: "default",
          to_user: "default",
          status: "open",
          created_at: AT,
          closed_at: null,
        },
      ]),
    );
    await page.goto(base + "/app/handoffs");
    await page.waitForSelector("#page-body table");
    const handoffCells = await cells();
    check(
      "交接单清单：创建时间换算，未关闭回落占位「—」",
      handoffCells.includes(LOCAL) && handoffCells.includes("—"),
      JSON.stringify(handoffCells),
    );
    await page.route(
      /\/api\/transcripts\?/,
      json([
        {
          id: "t-0001",
          at: AT,
          owner: "default",
          machine: "mac-1",
          session_id: "sess-1",
          agent: "claude-code",
          excerpt: "一段摘要",
        },
      ]),
    );
    await page.goto(base + "/app/transcripts");
    await page.waitForSelector("#page-body table");
    const atCell = await page.$eval("#page-body tbody tr td", (td) => ({
      text: td.textContent.trim(),
      title: td.querySelector("span")?.title ?? "",
    }));
    check(
      "会话底账：相对时间的日期与悬停的绝对时间都按浏览器时区",
      atCell.text === "2026-06-16" && atCell.title === LOCAL,
      JSON.stringify(atCell),
    );
    await page.context().close();
  });

  // ---- G. 鉴权关闭形态（没配 auth_token）：无登录身份，也就没有自助面 ----
  // /api/me/* 恒 401 是既有契约（本段只对它放行 4xx）；页面须显示说明而不是
  // 被 401 分流踢去 /login——该形态没有登录入口（/login 只有说明页），用户被带去也无济于事。
  await scene("authoff", [], async () => {
    await serve.stop();
    serve.authOff = true;
    await serve.start();
    check(
      "鉴权关闭：/api/me/profile 仍 401（契约不变）",
      (await fetch(base + "/api/me/profile")).status === 401,
    );
    allow4xx.add("/api/me/profile");
    const page = await newPage(browser, "authoff");
    await page.goto(base + "/app/search");
    await page.waitForSelector(".lt-sider nav");
    await page
      .waitForFunction(() => !document.querySelector('.lt-sider nav a[href="/app/profile"]'), null, { timeout: 10000 })
      .catch(() => {});
    check(
      "鉴权关闭：侧栏摘掉「个人设置」入口",
      (await page.$('.lt-sider nav a[href="/app/profile"]')) === null,
    );
    const note = async () =>
      (await page.$("#profile-noprofile")) ? (await page.textContent("#profile-noprofile")) : "";
    await page.goto(base + "/app/profile");
    await page.waitForSelector("#profile-noprofile", { timeout: 15000 }).catch(() => {});
    check("鉴权关闭：/app/profile 停在原页", new URL(page.url()).pathname === "/app/profile", page.url());
    const zh = await note();
    check("鉴权关闭：显示未开启鉴权的说明", /未开启鉴权/.test(zh), zh.slice(0, 80));
    await page.screenshot({ path: path.join(shots, "profile-authoff.png"), fullPage: true });
    // 建文档时探不出结论的文档（建文档那一次档案读答 500 → 结论 unknown：「个人设置」入口还在——夹具前提）在信任态下经 api()
    // 读到 401：不去 /login（该形态没有登录入口，/login 只有说明页），停在原页、按普通失败落地。基线：被带去 /login。两条都先等建文档那一探落定再撤改写
    {
      const undoProbe = await failNext(page, "/api/me/profile", 500, "probe down");
      allow4xx.add("/api/me/tokens");
      await page.goto(base + "/app/profile");
      await drain(page);
      await undoProbe();
      const entryKept = (await page.$('.lt-sider nav a[href="/app/profile"]')) !== null;
      const banner = await waitBanner(page, "HTTP 401");
      const cPath = new URL(page.url()).pathname;
      const cEmpty = await page.textContent("#page-body .lt-empty").catch(() => null);
      const cSkeleton = await page.$$eval("#page-body .skeleton", (els) => els.length).catch(() => -1);
      await page.screenshot({ path: path.join(shots, "profile-authoff-unknown-401.png"), fullPage: true });
      allow4xx.delete("/api/me/tokens");
      check("鉴权关闭·建文档时探不出结论：/app/profile 主读答 401 不去登录页——停在原页，空态说「加载失败」、原因在顶部横幅里（HTTP 401）",
        entryKept && cPath === "/app/profile" && banner && /加载失败/.test(cEmpty ?? "") && cSkeleton === 0,
        JSON.stringify({ entryKept, path: cPath, empty: cEmpty?.trim() ?? null, skeleton: cSkeleton, banner }));
      await drain(page);
    }
    {
      // 同一类文档打开交接单页：页面加载流程里的同事姓名读（/api/me/peers）先答 401——不去 /login、停在原页；再点「新建」，
      // /api/me/teams 真答 401——建单模态照常打开（团队下拉只剩占位项）。基线：一打开就被带去 /login，页面上没有「新建」按钮
      // （读数全部容错——基线与变异体下这一条红在读数上，不中止套件；「新建」那一下点击也容错：变异体若在页面就位之后才把文档
      //   带走，点击等不到按钮——原先这一下没有容错，30 秒超时把套件主流程截断，那条断言给不出红、其后的断言没跑）
      const undoProbe = await failNext(page, "/api/me/profile", 500, "probe down");
      allow4xx.add("/api/me/teams");
      allow4xx.add("/api/me/peers");
      await page.goto(base + "/app/handoffs");
      const ready = await page.waitForSelector("#btn-new", { timeout: 8000 }).then(() => true, () => false);
      await drain(page);
      await undoProbe();
      const entryKept = ready && (await page.$('.lt-sider nav a[href="/app/profile"]')) !== null;
      const hPath = new URL(page.url()).pathname;
      const clicked = ready ? await page.click("#btn-new", { timeout: 8000 }).then(() => true, () => false) : false;
      const opened = await page.waitForSelector("#lt-modal-form[open]", { timeout: 8000 }).then(() => true, () => false);
      const bPath = new URL(page.url()).pathname;
      const teamOpts = await page.$$eval('#lt-modal-form [name="to_team"] option', (os) => os.map((o) => o.textContent.trim())).catch(() => null);
      await page.evaluate(() => document.getElementById("lt-modal-form")?.close()).catch(() => {});
      await drain(page);
      allow4xx.delete("/api/me/teams");
      allow4xx.delete("/api/me/peers");
      check("鉴权关闭·建文档时探不出结论：交接单页停在原页（同事姓名读答 401 不去登录页），点「新建」读 /api/me/teams 答 401 也不去——建单模态照常打开（团队下拉只剩占位项）",
        entryKept && clicked && hPath === "/app/handoffs" && bPath === "/app/handoffs" && opened && Array.isArray(teamOpts) && teamOpts.length === 1,
        JSON.stringify({ ready, entryKept, path: hPath, clicked, afterClick: bPath, opened, teamOpts }));
    }
    await page.context().addCookies([{ name: "lt-lang", value: "en", url: base }]);
    await page.goto(base + "/app/profile");
    await page.waitForSelector("#profile-noprofile", { timeout: 15000 }).catch(() => {});
    const en = await note();
    check(
      "en：未开启鉴权说明英文",
      /Authentication is off/.test(en) && !/鉴权|登录/.test(en),
      en.slice(0, 80),
    );
    // 同事姓名表消费页（会话 / 交接单的列表与详情）：/api/me/peers 属自助
    // 面，本形态恒 401——页面先问身份、无身份就不取（基线：经 api() 去取会被 401 分流踢去登录
    // 提示页；现在 api() 的 401 分流先探身份面，探出信任态只按失败落地——不取是省一次注定失败的读），须照常停在原页。详情页用不存在的行：数据面 404 是预期
    check(
      "鉴权关闭：/api/me/peers 仍 401（契约不变）",
      (await fetch(base + "/api/me/peers")).status === 401,
    );
    for (const [p, data, empty] of [
      ["/app/transcripts", null, null],
      ["/app/transcripts/detail?id=01NOPE", "/api/transcripts/01NOPE", "Transcript not found"],
      ["/app/handoffs", null, null],
      ["/app/handoffs/detail?id=01NOPE", "/api/handoffs/01NOPE", "Handoff not found"],
    ]) {
      if (data) allow4xx.add(data);
      await page.goto(base + p);
      await page
        .waitForFunction(
          () => {
            const b = document.getElementById("page-body");
            return b && b.children.length > 0 && !b.querySelector(".lt-spinmask");
          },
          null,
          { timeout: 15000 },
        )
        .catch(() => {});
      check(`鉴权关闭：${p} 停在原页`, page.url() === base + p, page.url());
      // 详情页首次加载 404：页面主体是空态而不是停在骨架上；这个上下文带英文 cookie——文案是英文的
      if (empty) {
        const text = await page.textContent("#page-body .lt-empty").catch(() => null);
        check(`鉴权关闭：${p} 首次加载 404 的空态是「${empty}」`, text?.trim() === empty, JSON.stringify({ text }));
      }
    }
    await page.context().close();
    allow4xx.delete("/api/me/profile");
  });
};
