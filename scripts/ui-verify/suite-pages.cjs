// 页面套件：登录提示态 / 退役路由 / 侧栏与角色裁剪 / 记忆图谱页 / 导出页 /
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
  const { browser, base, boot, work, shots, check, newPage, api, allow4xx, serve } = ctx;

  // ---- A. 未登录面 ----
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
  for (const p of ["/app/graph", "/app/export"]) {
    const r = await fetch(base + p);
    check(
      `静态页 ${p} → 200 html`,
      r.status === 200 && (r.headers.get("content-type") || "").includes("text/html"),
    );
  }
  {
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
      "登录提示态（zh）：含令牌鉴权指引 / ?token= / 两种请求头",
      /令牌鉴权/.test(zh) &&
        zh.includes("?token=<token>") &&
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
  }

  // ---- 建数据：S–A–B 链 + 孤点 X；bob 普通账号、root 超管账号 ----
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
  const A = await mk("链中");
  const B = await mk("链尾");
  const X = await mk("孤点");
  const bobTok = (
    await api("/api/users", { method: "POST", body: JSON.stringify({ username: "bob", is_admin: false }) })
  ).json.token;
  const rootTok = (
    await api("/api/users", { method: "POST", body: JSON.stringify({ username: "root", is_admin: true }) })
  ).json.token;
  // 图谱边没有 REST 写入口：停服后直插 sqlite，再起服
  await serve.stop();
  const db = path.join(serve.dataDir, "lingtai.db");
  const sq = (v) => String(v).replace(/'/g, "''"); // SQL 字面量转义
  const edge = (a, b, w, reason) =>
    execFileSync(
      "sqlite3",
      [
        db,
        `INSERT INTO memory_edges (src_id, dst_id, weight, reason, created_at) VALUES ('${sq(a)}','${sq(b)}',${w},'${sq(reason)}','2026-01-01T00:00:00Z');`,
      ],
    );
  edge(S, A, 0.95, "rule:knn");
  edge(A, B, 0.5, "dream:link <i>&'注'入</i>");
  await serve.start();

  // ---- B. 超管：侧栏 / 图谱页 ----
  {
    const page = await newPage(browser, "super");
    await page.goto(base + `/?token=${rootTok}`);
    await page.waitForSelector(".lt-sider nav");
    check("?token= 换 cookie 后落静态工作台", page.url().startsWith(base + "/app/search"), page.url());
    await sleep(300);
    const hrefs = await page.$$eval(".lt-sider nav a", (as) => as.map((a) => a.getAttribute("href")));
    check(
      "侧栏含 /app/graph 与 /app/export",
      hrefs.includes("/app/graph") && hrefs.includes("/app/export"),
      hrefs.join(" "),
    );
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

    await page.goto(base + "/app/graph");
    await page.waitForSelector("#gph-form");
    const prompt = await page.textContent("#page-body");
    check(
      "图谱页无 seed：引导文案 + 实体页链接",
      /指定一条种子记忆/.test(prompt) && !!(await page.$('a[href="/app/entities"]')),
    );

    await page.goto(base + `/app/graph?seed=${S}&hops=2`);
    await page.waitForSelector("#gph-canvas canvas", { timeout: 15000 });
    await sleep(300);
    const st = await cyState(page);
    check(
      "图谱页：3 节点 2 边渲染",
      st && st.nodes.length === 3 && st.edges.length === 2,
      st ? `${st.nodes.length}n ${st.edges.length}e` : "no cy",
    );
    const c = st.nodes.find((n) => n.id === S).p; // 布局中心 = 种子位置
    const dist = (n) => Math.hypot(n.p.x - c.x, n.p.y - c.y);
    const seed = st.nodes.find((n) => n.id === S);
    const hop1 = st.nodes.find((n) => n.id === A);
    const hop2 = st.nodes.find((n) => n.id === B);
    check(
      "布局：节点位置有限（渲染成功）",
      st.nodes.every((n) => Number.isFinite(n.p.x) && Number.isFinite(n.p.y)),
      JSON.stringify(st.nodes.map((n) => [n.id.slice(-4), Math.round(n.p.x), Math.round(n.p.y), n.cls])),
    );
    check(
      "布局：跳数成环（种子 < 1 跳 < 2 跳）",
      seed && hop1 && hop2 && dist(seed) < dist(hop1) && dist(hop1) < dist(hop2),
      [seed, hop1, hop2].map((n) => n && dist(n).toFixed(1)).join(" < "),
    );
    check(
      "样式类：seed / hop1 / hop2",
      seed.cls.includes("seed") && hop1.cls.includes("hop1") && hop2.cls.includes("hop2"),
    );
    check(
      "节点框固定 132×40",
      st.nodes.every((n) => n.w === 132 && n.h === 40),
      JSON.stringify(st.nodes.map((n) => [n.w, n.h])),
    );
    check(
      "标签按 12 码点截断加省略号（完整标题另存 title 供悬停）",
      st.nodes.every((n) => [...n.label].length <= 12 && (n.title.length <= 12 || n.label.endsWith("…"))) &&
        [...seed.title].length > 12 &&
        seed.title.includes("<b>含标记</b>"),
      JSON.stringify(st.nodes.map((n) => [n.label, n.title])),
    );
    check(
      "描边按跳数强调：种子 2.0/1.0、1 跳 1.5/0.8、2 跳 1.2/0.55",
      parseFloat(seed.bw) === 2 &&
        parseFloat(seed.bo) === 1 &&
        parseFloat(hop1.bw) === 1.5 &&
        parseFloat(hop1.bo) === 0.8 &&
        parseFloat(hop2.bw) === 1.2 &&
        parseFloat(hop2.bo) === 0.55,
      JSON.stringify([seed, hop1, hop2].map((n) => [n.bw, n.bo])),
    );
    const ew = await page.evaluate(() => {
      const cy = window.__cys[window.__cys.length - 1];
      return cy.edges().map((e) => ({ w: e.style("width"), o: e.style("line-opacity") }));
    });
    const heavy = ew.filter((e) => parseFloat(e.w) > 3.5 && e.o > 0.8).length;
    const light = ew.filter((e) => parseFloat(e.w) < 3 && e.o < 0.7).length;
    check(
      "边样式：weight → 线宽/不透明度（重边粗且深、轻边细且浅）",
      ew.length === 2 && heavy === 1 && light === 1,
      JSON.stringify(ew),
    );
    const meta = await page.textContent(".mem-detail");
    check(
      "元信息行：种子标题经转义（不出现 <b> 元素）、scope、跳数",
      !(await page.$(".mem-detail b")) && meta.includes("<b>含标记</b>") && meta.includes("team:demo") && meta.includes("2 跳"),
    );
    // 悬停边 → reason 浮层（reason 含 HTML 字符，须以文本呈现）
    const box = await (await page.$("#gph-canvas")).boundingBox();
    const e0 = st.edges[0].rp;
    if (!e0) check("边中点可取（renderedMidpoint）", false, JSON.stringify(st));
    await page.mouse.move(box.x + e0.x, box.y + e0.y);
    await sleep(200);
    const tipVisible = await page.isVisible(".gph-tip");
    const tipText = tipVisible ? await page.textContent(".gph-tip") : "";
    check("悬停边 → reason 浮层", tipVisible && /权重/.test(tipText), tipText.slice(0, 50));
    check("浮层内无注入元素", !(await page.$(".gph-tip i")));
    await page.screenshot({ path: path.join(shots, "graph-light.png"), fullPage: true });
    // 点击节点 = 换种子
    const nA = hop1.rp;
    const nCy = await page.evaluate(() => window.__cys.length);
    await page.mouse.click(box.x + nA.x, box.y + nA.y);
    await page.waitForFunction((n) => window.__cys.length > n, nCy, { timeout: 15000 });
    check("点击节点 → 以该节点为新种子（URL 同步）", page.url().includes(`seed=${A}`), page.url());
    const st2 = await cyState(page);
    const seed2 = st2.nodes.find((n) => n.id === A);
    check(
      "换种子后布局重算：A 为 seed 类且其余节点为 hop1（A 的直接邻居）",
      !!seed2?.cls.includes("seed") &&
        st2.nodes.filter((n) => n.id !== A).every((n) => n.cls.includes("hop1")),
      JSON.stringify(st2?.nodes.map((n) => [n.id.slice(-4), n.cls])),
    );
    const inst = await page.evaluate(() => window.__cys.map((c) => c.destroyed()));
    check(
      "换种子后旧实例已销毁（共 2 个实例，旧者 destroyed=true）",
      inst.length === 2 && inst[0] === true && inst[1] === false,
      JSON.stringify(inst),
    );

    await page.reload();
    await page.waitForSelector("#gph-canvas canvas", { timeout: 15000 });
    check("刷新后仍以 A 为种子", (await cyState(page)).nodes.find((n) => n.id === A)?.cls.includes("seed"));
    // 深色主题
    await page.evaluate(() => {
      localStorage.setItem("lt-theme", "dark");
    });
    await page.reload();
    await page.waitForSelector("#gph-canvas canvas", { timeout: 15000 });
    await sleep(300);
    await page.screenshot({ path: path.join(shots, "graph-dark.png"), fullPage: true });
    // 空态 / 缺失种子
    await page.goto(base + `/app/graph?seed=${X}`);
    await page.waitForSelector(".lt-empty");
    check("无关联边 → 空态文案", /暂无关联边/.test(await page.textContent("#page-body")));
    allow4xx.add("/api/memories/01NOPE");
    await page.goto(base + "/app/graph?seed=01NOPE");
    await page.waitForSelector("#lt-alert", { state: "visible" });
    allow4xx.clear();
    const alert = await page.textContent("#lt-alert");
    check(
      "种子不存在 → 横幅 404 且离开骨架态",
      /404/.test(alert) && !!(await page.$("#gph-form")) && !(await page.$(".lt-spinmask")),
    );
    // 工具栏提交
    await page.fill('#gph-form input[name="seed"]', S);
    await page.selectOption('#gph-form select[name="hops"]', "1");
    await page.click('#gph-form button[type="submit"]');
    await page.waitForSelector("#gph-canvas canvas", { timeout: 15000 });
    check("工具栏提交 → 查询生效（1 跳 = 2 节点）", (await cyState(page)).nodes.length === 2);
    // 竞态：旧请求晚到不得覆盖新种子的结果（扣住 S 的邻域响应，期间改查孤点 X）
    {
      let release;
      const held = new Promise((r) => {
        release = r;
      });
      const pattern = "**/api/graph?*";
      await page.route(pattern, async (route) => {
        if (route.request().url().includes(`seed=${S}&`)) await held;
        await route.continue();
      });
      await page.goto(base + `/app/graph?seed=${S}&hops=2`);
      await page.waitForSelector(".lt-spinmask");
      await page.fill('#gph-form input[name="seed"]', X);
      await page.click('#gph-form button[type="submit"]');
      await page.waitForSelector(".lt-empty", { timeout: 10000 });
      release();
      await sleep(800);
      const after = await page.evaluate(() => ({
        empty: !!document.querySelector(".lt-empty"),
        canvas: !!document.querySelector("#gph-canvas"),
        meta: document.querySelector(".mem-detail .v")?.textContent ?? "",
      }));
      check("竞态：旧请求晚到不覆盖新结果（X 的空态保持）", after.empty && !after.canvas, JSON.stringify(after));
      await page.unroute(pattern);
    }
    // 详情页入口
    await page.goto(base + `/app/memories/detail?id=${S}`);
    await page.waitForSelector(".actions-row");
    const glink = await page.$eval(".actions-row", (el) => {
      const a = el.querySelector('a[href^="/app/graph"]');
      return a ? a.getAttribute("href") : null;
    });
    check("记忆详情页有图谱入口", glink === `/app/graph?seed=${S}`, glink);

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
      "导出（缺省）：文档头 + 记忆节 + 4 条记忆、无 transcripts 节",
      md.includes("# lingtai memory export") &&
        md.includes("## memories") &&
        ["链头", "链中", "链尾", "孤点"].every((k) => md.includes(k)) &&
        !md.includes("## transcripts"),
    );
    check(
      "导出后留在本页且出成功提示",
      page.url().endsWith("/app/export") && /导出已开始下载/.test(await page.textContent("body")),
    );
    await page.fill('#export-form input[name="max_chars"]', "-1");
    await page.click('#export-form button[type="submit"]');
    await page.waitForSelector("#lt-alert", { state: "visible" });
    check("非法 max_chars → 页内横幅、不发请求", /非负整数/.test(await page.textContent("#lt-alert")));
    await page.screenshot({ path: path.join(shots, "export.png"), fullPage: true });
    await page.context().close();
  }

  // ---- D. 普通用户 bob ----
  {
    const page = await newPage(browser, "bob");
    await page.goto(base + `/?token=${bobTok}`);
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
    check("普通用户：工作台组保留图谱入口", hrefs.includes("/app/graph"));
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
    await page.context().close();
  }

  // ---- E. 回归：既有页面无 JS 报错且离开骨架态 ----
  {
    const page = await newPage(browser, "regress");
    await page.goto(base + `/?token=${rootTok}`);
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
    // 语言切换（en）下图谱页文案
    await page.context().addCookies([{ name: "lt-lang", value: "en", url: base }]);
    await page.goto(base + `/app/graph?seed=${S}`);
    await page.waitForSelector("#gph-canvas canvas", { timeout: 15000 });
    const enTitle = await page.title();
    const enBody = await page.textContent("#page-body");
    check("en：图谱页 title 服务端换译", enTitle === "Memory graph · LingTai", enTitle);
    check("en：图谱页正文英文", /Graph neighborhood/.test(enBody) && /nodes/.test(enBody));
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
    await page.context().close();
  }

  // ---- F. bootstrap 超管（auth_token，无 users 行）开个人设置页 ----
  // 有效凭据的「我是谁」必须成功：停在原页看说明，不被 401 分流踢去登录
  // 提示页。本段不设 4xx 白名单——/api/me/profile 回 401 即套件转红。
  {
    const page = await newPage(browser, "boot-profile");
    await page.goto(base + `/?token=${boot}`);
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
  }

  // ---- F2. 时间显示：绝对时间按浏览器时区换算 ----
  // 服务端时间戳恒 UTC（RFC3339 …Z）；界面上的绝对时间要换算到浏览器时区——
  // 「截 ISO 串」显示的是 UTC 墙钟，比本地慢一个时差。本段把浏览器时区钉在
  // UTC+8、用固定的接口载荷验渲染，读数不依赖本机时区。
  {
    const AT = "2026-06-15T23:30:00.000000000Z"; // UTC 23:30 = 次日 07:30（UTC+8）
    const LOCAL = "2026-06-16 07:30:00";
    const page = await newPage(browser, "time-local", { timezoneId: "Asia/Shanghai" });
    await page.goto(base + `/?token=${rootTok}`);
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
  }

  // ---- G. 鉴权关闭形态（没配 auth_token）：无登录身份，也就没有自助面 ----
  // /api/me/* 恒 401 是既有契约（本段只对它放行 4xx）；页面须显示说明而不是
  // 被 401 分流踢去 /login——该形态下 /login 是 404，用户会落到空白页。
  {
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
    // 面，本形态恒 401——页面不得经 api() 去取（401 分流会把页面踢去登录
    // 提示页），须照常停在原页。详情页用不存在的行：数据面 404 是预期
    check(
      "鉴权关闭：/api/me/peers 仍 401（契约不变）",
      (await fetch(base + "/api/me/peers")).status === 401,
    );
    for (const [p, data] of [
      ["/app/transcripts", null],
      ["/app/transcripts/detail?id=01NOPE", "/api/transcripts/01NOPE"],
      ["/app/handoffs", null],
      ["/app/handoffs/detail?id=01NOPE", "/api/handoffs/01NOPE"],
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
    }
    await page.context().close();
    allow4xx.delete("/api/me/profile");
  }
};
