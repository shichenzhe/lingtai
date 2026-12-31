// OAuth 授权流套件：HTTP 面 → 超管同意（client 名含注入载荷 + 发码 + 换令牌）
// → 拒绝 → 普通用户 → 失效参数 → 英文 → 无 JS → bootstrap 两臂。
// 每条 check 都是一句行为断言——改同意页或授权端点前先读懂它锁的是什么。
const crypto = require("node:crypto");
const fs = require("node:fs");
const http = require("node:http");
const path = require("node:path");

const consentState = (page) =>
  page.evaluate(() => {
    const body = document.getElementById("page-body");
    const form = body.querySelector('form[action="/oauth/authorize"]');
    const req = body.querySelector(".oac-request");
    return {
      title: document.title,
      lang: document.documentElement.lang,
      req: req ? req.textContent : null,
      reqBold: req ? [...req.querySelectorAll("b")].map((b) => b.textContent) : null,
      injected: body.querySelectorAll("img,script,iframe,i,u").length,
      xss: window.__xss === 1,
      alerts: [...body.querySelectorAll(".lt-alert")].map((a) => ({
        shown: getComputedStyle(a).display !== "none",
        text: a.textContent.trim(),
      })),
      formShown: form ? getComputedStyle(form).display !== "none" : null,
      method: form?.getAttribute("method") ?? null,
      action: form?.getAttribute("action") ?? null,
      hidden: form
        ? Object.fromEntries([...form.querySelectorAll('input[type="hidden"]')].map((i) => [i.name, i.value]))
        : null,
      buttons: form
        ? [...form.querySelectorAll('button[type="submit"]')].map((b) => ({ name: b.name, value: b.value, text: b.textContent }))
        : null,
      overflow: document.documentElement.scrollWidth > document.documentElement.clientWidth,
      detail: body.querySelector(".oac-detail")?.textContent ?? null,
    };
  });

// 同意页就绪：表单出现，或出错横幅出现
const settle = (page) =>
  page.waitForFunction(
    () => {
      const body = document.getElementById("page-body");
      if (!body) return false;
      const form = body.querySelector('form[action="/oauth/authorize"]');
      if (form && getComputedStyle(form).display !== "none") return true;
      return [...body.querySelectorAll(".lt-alert")].some((a) => getComputedStyle(a).display !== "none");
    },
    null,
    { timeout: 15000 },
  );

module.exports = async (ctx) => {
  const { browser, base, boot, shots, check, newPage, codeLoginUrl, allow4xx, staticDir, scene } = ctx;
  const form = (pairs) => new URLSearchParams(pairs).toString();

  // Node 侧请求：手工带 cookie，重定向不跟随（读 3xx 的 Location——页内 fetch
  // 的 redirect:"manual" 拿到的是 opaque 响应，读不了头）
  async function req(p, { method = "GET", cookie = "", body, type } = {}) {
    const headers = {};
    if (cookie) headers.cookie = cookie;
    if (type) headers["content-type"] = type;
    const r = await fetch(base + p, { method, headers, body, redirect: "manual" });
    const text = await r.text();
    let json = null;
    try {
      json = JSON.parse(text);
    } catch {
      /* 非 JSON 体 */
    }
    return { status: r.status, json, text, location: r.headers.get("location"), type: r.headers.get("content-type") };
  }

  // 回调地址用真实回环监听（贴近 MCP 本地客户端形态；page.route 拦不到
  // 302 跳过去的跨源回调）
  const hits = [];
  const cbServer = http.createServer((rq, rs) => {
    hits.push(rq.url);
    rs.end("<!doctype html><html><body>callback</body></html>");
  });
  await new Promise((res) => cbServer.listen(0, "127.0.0.1", res));
  const REDIRECT = `http://127.0.0.1:${cbServer.address().port}/callback`;
  try {
    const STATE = "st-7f3a-验证 空格&符号"; // state 含非 ASCII 与保留字符——核往返保真
    const verifier = crypto.randomBytes(32).toString("base64url"); // 43 字符
    const challenge = crypto.createHash("sha256").update(verifier).digest("base64url");
    const authQuery = (clientId, extra = {}) =>
      form({
        client_id: clientId,
        redirect_uri: REDIRECT,
        response_type: "code",
        code_challenge: challenge,
        code_challenge_method: "S256",
        state: STATE,
        ...extra,
      });

    // #20 后 ?token= 换发退役：登录 URL 靠一次性码（参数 = 用户名）
    async function login(page, username) {
      await page.goto(base + (await codeLoginUrl(username)));
      await page.waitForSelector(".lt-sider nav");
    }
    // 最近一次回调请求解析出的 URL
    const lastCallback = () => new URL(hits[hits.length - 1], REDIRECT);

    // ---- 建数据：两个 client（其一名字含 HTML 字符与引号）+ 两个账号 ----
    const evilName = `<img src=x onerror="window.__xss=1">测试&"'<b>客户端</b>`;
    const reg = async (client_name) => {
      const r = await req("/oauth/register", {
        method: "POST",
        type: "application/json",
        body: JSON.stringify({ client_name, redirect_uris: [REDIRECT] }),
      });
      if (r.status !== 201) throw new Error("register failed " + r.status + " " + r.text);
      return r.json.client_id;
    };
    const evil = await reg(evilName);
    const plain = await reg("测试客户端");
    const mkUser = async (username, is_admin) =>
      (
        await req("/api/users", {
          method: "POST",
          cookie: `lingtai_auth=${boot}`,
          type: "application/json",
          body: JSON.stringify({ username, is_admin }),
        })
      ).json.token;
    const carolTok = await mkUser("carol", false);
    const rootTok = await mkUser("root", true);

    // 授权查询串两条（已注册的 client / 未注册的 client）：HTTP 面与后面几个场景共用。场景是闭包，
    // 声明在场景里的变量出不去，所以这两条留在场景外
    const q = authQuery(evil);
    const bad = authQuery("01aaaaaaaaaaaaaaaaaaaaaaaa");

    // ---- A. HTTP 面 ----
    await scene("oauth-http", [], async () => {
      let r = await req(`/oauth/authorize?${q}`);
      check(
        "匿名 GET /oauth/authorize → 302 /login?next=",
        r.status === 302 && /^\/login\?next=%2Foauth%2Fauthorize%3F/.test(r.location || ""),
        `${r.status} ${r.location}`,
      );
      // bootstrap cookie 直接经 ?code= 换发拿（HTTP 面不开浏览器页；?token= 已退役）
      const ex = await fetch(base + (await codeLoginUrl("root")), { redirect: "manual" });
      const superCookie = `lingtai_auth=${/lingtai_auth=([^;]+)/.exec(ex.headers.get("set-cookie") || "")?.[1]}`;
      check("bootstrap ?code= 换 cookie", ex.status === 302 && !superCookie.endsWith("=undefined"), `${ex.status}`);
      r = await req(`/oauth/authorize?${q}`, { cookie: superCookie });
      check("超管 cookie GET /oauth/authorize → 303", r.status === 303, `${r.status}`);
      check("303 目标 = /app/oauth/consent + 原查询串逐字", r.location === `/app/oauth/consent?${q}`, r.location);
      check("303 响应体不含 HTML", !r.text.includes("<"), r.text.slice(0, 80));
      r = await req(`/api/oauth/consent?${q}`);
      check(
        "匿名 GET /api/oauth/consent → 401 JSON（非 302）",
        r.status === 401 && r.json?.error === "unauthorized" && !r.location,
        `${r.status} ${r.text}`,
      );
      r = await req(`/api/oauth/consent?${q}`, { cookie: superCookie });
      check(
        "超管 GET /api/oauth/consent → 200（client 名原样 JSON、resource null、is_super true）",
        r.status === 200 && r.json?.client_name === evilName && r.json?.resource === null && r.json?.is_super === true,
        r.text.slice(0, 160),
      );
      check("JSON 响应体不含 HTML 转义残留（名字按原文回）", r.text.includes("<img src=x"), r.text.slice(0, 120));
      r = await req(`/api/oauth/consent?${bad}`, { cookie: superCookie });
      check("未注册 client → 400 中文错误 JSON", r.status === 400 && r.json?.error === "client_id 未知或未注册", r.text);
      r = await req("/app/oauth/consent");
      const shell = fs.readFileSync(path.join(staticDir, "html/oauth/consent.html"));
      check(
        "匿名 GET /app/oauth/consent → 200，壳页与源码树字节一致",
        r.status === 200 && /text\/html/.test(r.type || "") && Buffer.compare(Buffer.from(r.text, "utf8"), shell) === 0,
        `${r.status} ${r.type}`,
      );
      r = await req("/app/oauth/consent", { cookie: "lt-lang=en" });
      check(
        "en 壳页：title 服务端换译",
        r.status === 200 && r.text.includes("<title>Authorize · LingTai</title>") && r.text.includes('<html lang="en"'),
        "",
      );
      r = await req("/static/js/oauth-consent.js");
      check(
        "/static/js/oauth-consent.js 与源码树字节一致",
        r.status === 200 && r.text === fs.readFileSync(path.join(staticDir, "js/oauth-consent.js"), "utf8"),
        `${r.status}`,
      );
      r = await req("/static/app.css");
      check("旧 /static/app.css → 404（已摘线）", r.status === 404, `${r.status}`);
    });

    // ---- B. 超管同意（client 名含注入载荷）----
    await scene("oauth-super", [], async () => {
      const page = await newPage(browser, "super");
      await login(page, "root");
      await page.goto(`${base}/oauth/authorize?${q}`);
      await settle(page);
      const st = await consentState(page);
      const u = new URL(page.url());
      check("浏览器落 /app/oauth/consent（303 自动跟随）", u.pathname === "/app/oauth/consent", page.url());
      check(
        "页面查询串保真（state / challenge / redirect_uri 往返）",
        u.searchParams.get("state") === STATE &&
          u.searchParams.get("code_challenge") === challenge &&
          u.searchParams.get("redirect_uri") === REDIRECT,
        u.search.slice(0, 120),
      );
      check("zh 壳页 title", st.title === "授权 · 灵台", st.title);
      check("请求句：应用 <名> 请求访问 灵台记忆服务。", st.req === `应用 ${evilName} 请求访问 灵台记忆服务。`, st.req);
      check(
        "client 名以纯文本落在 <b>（原文逐字）",
        st.reqBold?.[0] === evilName && st.reqBold?.[1] === "灵台记忆服务",
        JSON.stringify(st.reqBold),
      );
      check(
        "注入不生效：页面无 img/script/iframe 元素、onerror 未执行",
        st.injected === 0 && !st.xss,
        JSON.stringify([st.injected, st.xss]),
      );
      check(
        "超管警示横幅可见",
        st.alerts.some((a) => a.shown && /管理员级权限/.test(a.text)),
        JSON.stringify(st.alerts).slice(0, 160),
      );
      check(
        "表单可见，method=post action=/oauth/authorize",
        st.formShown === true && st.method === "post" && st.action === "/oauth/authorize",
      );
      const expect = Object.fromEntries(new URLSearchParams(q));
      check(
        "隐藏域条数 = 携带的参数条数，且值与 authorize 参数逐项相等",
        st.hidden &&
          Object.keys(st.hidden).length === Object.keys(expect).length &&
          Object.entries(expect).every(([k, v]) => st.hidden[k] === v),
        `${Object.keys(st.hidden || {}).length} vs ${Object.keys(expect).length} ${JSON.stringify(st.hidden).slice(0, 200)}`,
      );
      check("隐藏域不含 decision", st.hidden && !("decision" in st.hidden));
      check(
        "两枚提交按钮：decision=approve/deny，文案 同意/拒绝",
        JSON.stringify(st.buttons) ===
          JSON.stringify([
            { name: "decision", value: "approve", text: "同意" },
            { name: "decision", value: "deny", text: "拒绝" },
          ]),
        JSON.stringify(st.buttons),
      );
      check("布局无横向溢出", st.overflow === false);
      await page.screenshot({ path: path.join(shots, "consent-zh.png"), fullPage: true });

      // 「同意」→ POST → 302 回调带 code + state
      const before = hits.length;
      await page.click('form button[value="approve"]');
      await page.waitForURL((url) => url.href.startsWith(REDIRECT), { timeout: 15000 });
      const cb = lastCallback();
      check("同意：只发一次回调请求", hits.length - before === 1, String(hits.length - before));
      check(
        "同意 → 302 回调：code 26 字符 + iss + state 保真",
        /^[0-9a-z]{26}$/.test(cb.searchParams.get("code") || "") &&
          !!cb.searchParams.get("iss") &&
          cb.searchParams.get("state") === STATE,
        page.url().slice(0, 140),
      );
      const tok = await req("/oauth/token", {
        method: "POST",
        type: "application/x-www-form-urlencoded",
        body: form({
          grant_type: "authorization_code",
          code: cb.searchParams.get("code"),
          client_id: evil,
          code_verifier: verifier,
          redirect_uri: REDIRECT,
        }),
      });
      const claims = tok.json?.access_token
        ? JSON.parse(Buffer.from(tok.json.access_token.split(".")[1], "base64url").toString("utf8"))
        : null;
      check(
        "静态页回传的 code 可换令牌（PKCE 校验通过）",
        tok.status === 200 && (tok.json?.access_token || "").split(".").length === 3,
        `${tok.status} ${tok.text.slice(0, 100)}`,
      );
      check(
        "令牌 claims：sub=授权者、super=true、aud 缺省",
        claims && claims.sub === "root" && claims.super === true && claims.aud === "lingtai-mcp",
        JSON.stringify(claims),
      );
      await page.context().close();
    });

    // ---- C. 拒绝 ----
    await scene("oauth-deny", [], async () => {
      const page = await newPage(browser, "deny");
      await login(page, "root");
      const q2 = authQuery(plain);
      await page.goto(`${base}/oauth/authorize?${q2}`);
      await settle(page);
      const st = await consentState(page);
      check("普通 client 名：请求句", st.req === "应用 测试客户端 请求访问 灵台记忆服务。", st.req);
      await page.click('form button[value="deny"]');
      await page.waitForURL((url) => url.href.startsWith(REDIRECT), { timeout: 15000 });
      const cb = lastCallback();
      check(
        "拒绝 → 302 回调：error=access_denied + iss + state，无 code",
        cb.searchParams.get("error") === "access_denied" &&
          !!cb.searchParams.get("iss") &&
          cb.searchParams.get("state") === STATE &&
          !cb.searchParams.get("code"),
        page.url().slice(0, 140),
      );
      await page.context().close();
    });

    // ---- D. 普通用户（非超管）+ resource indicator ----
    await scene("oauth-normal", [], async () => {
      const page = await newPage(browser, "normal");
      await login(page, "carol");
      const q3 = authQuery(plain, { resource: "https://lingtai.test/mcp" });
      await page.goto(`${base}/oauth/authorize?${q3}`);
      await settle(page);
      const st = await consentState(page);
      check(
        "普通用户：请求句显示 resource indicator",
        st.req === "应用 测试客户端 请求访问 https://lingtai.test/mcp。",
        st.req,
      );
      check("普通用户：无超管警示横幅", st.alerts.every((a) => !a.shown), JSON.stringify(st.alerts).slice(0, 160));
      check("resource 入隐藏域", st.hidden?.resource === "https://lingtai.test/mcp", JSON.stringify(st.hidden).slice(0, 200));
      await page.context().close();
    });

    // ---- E. 失效参数 / 无参数（出错不出表单）----
    await scene("oauth-invalid", [], async () => {
      const page = await newPage(browser, "invalid");
      await login(page, "root");
      allow4xx.add("/api/oauth/consent");
      await page.goto(`${base}/app/oauth/consent?${bad}`);
      await settle(page);
      const st = await consentState(page);
      check(
        "未注册 client：出错横幅（双语键文案）",
        st.alerts.some((a) => a.shown && /授权请求无效或已失效/.test(a.text)),
        JSON.stringify(st.alerts).slice(0, 160),
      );
      check("未注册 client：横幅带服务端错误原文", /client_id 未知或未注册/.test(st.detail || ""), st.detail);
      check("未注册 client：不出表单（fail-closed）", st.formShown === null, String(st.formShown));
      let calls = 0;
      const count = (rq) => {
        if (new URL(rq.url()).pathname === "/api/oauth/consent") calls++;
      };
      page.on("request", count);
      await page.goto(`${base}/app/oauth/consent`);
      await settle(page);
      page.off("request", count);
      const st2 = await consentState(page);
      check(
        "直接打开（无参数）：出错横幅且不发请求",
        calls === 0 &&
          st2.alerts.some((a) => a.shown && /授权请求无效/.test(a.text)) &&
          st2.formShown === null,
        `calls=${calls} ${JSON.stringify(st2.alerts).slice(0, 120)}`,
      );
      // 超长 client 名：不撑破布局
      const long = await reg("L".repeat(400));
      await page.goto(`${base}/oauth/authorize?${authQuery(long)}`);
      await settle(page);
      const st3 = await consentState(page);
      check(
        "400 字符长 client 名：请求句完整且无横向溢出",
        st3.req === `应用 ${"L".repeat(400)} 请求访问 灵台记忆服务。` && st3.overflow === false,
        `overflow=${st3.overflow}`,
      );
      await page.context().close();
    });

    // ---- F. 英文 ----
    await scene("oauth-en", [], async () => {
      const page = await newPage(browser, "en");
      await login(page, "root");
      await page.context().addCookies([{ name: "lt-lang", value: "en", url: base }]);
      await page.goto(`${base}/oauth/authorize?${authQuery(plain)}`);
      await settle(page);
      const st = await consentState(page);
      check(
        "en：title 服务端换译 + lang",
        st.title === "Authorize · LingTai" && st.lang === "en",
        `${st.title} / ${st.lang}`,
      );
      check("en：请求句", st.req === "The app 测试客户端 is requesting access to LingTai memory service.", st.req);
      check(
        "en：超管警示",
        st.alerts.some((a) => a.shown && /^⚠Warning: your account is an administrator/.test(a.text)),
        JSON.stringify(st.alerts).slice(0, 200),
      );
      check("en：按钮 Allow / Deny", st.buttons?.map((b) => b.text).join(",") === "Allow,Deny", JSON.stringify(st.buttons));
      check(
        "en：页面无 zh 残留（授权/请求访问/同意/拒绝）",
        !/授权|请求访问|同意|拒绝/.test(await page.textContent("#page-body")),
      );
      await page.screenshot({ path: path.join(shots, "consent-en.png"), fullPage: true });
      await page.context().close();
    });

    // ---- G. 无 JS：壳页给提示，不出表单 ----
    // 登录态靠 ?code= 换 cookie（纯 HTTP 重定向，不需要 JS；?token= 已退役）
    await scene("oauth-nojs", [], async () => {
      const page = await newPage(browser, "nojs", { javaScriptEnabled: false });
      await page.goto(base + (await codeLoginUrl("root")));
      await page.waitForURL((url) => url.pathname === "/app/search", { timeout: 15000 });
      await page.goto(`${base}/oauth/authorize?${authQuery(plain)}`);
      check("无 JS：HTTP 303 仍落到同意页", new URL(page.url()).pathname === "/app/oauth/consent", page.url());
      const txt = await page.textContent("body");
      check(
        "无 JS：显示双语提示",
        /需要启用 JavaScript/.test(txt) && /JavaScript is required/.test(txt),
        txt.slice(0, 120),
      );
      check("无 JS：无表单", (await page.$("form")) === null);
      await page.screenshot({ path: path.join(shots, "consent-nojs.png"), fullPage: true });
      await page.context().close();
    });

    // ---- H. bootstrap 超管（auth_token，无 users 行）：同意页同样走得通 ----
    // 全程不设 4xx 白名单：有效凭据的 /api/me/profile 须 200（回 401 即转红）
    await scene("oauth-bootstrap", [], async () => {
      const page = await newPage(browser, "bootstrap");
      await page.goto(base + (await codeLoginUrl("root")));
      await page.waitForSelector(".lt-sider nav");
      await page.goto(`${base}/oauth/authorize?${authQuery(plain)}`);
      await settle(page);
      const st = await consentState(page);
      check(
        "bootstrap 超管：同意页渲染 + 超管警示",
        st.req === "应用 测试客户端 请求访问 灵台记忆服务。" &&
          st.alerts.some((a) => a.shown && /管理员级权限/.test(a.text)),
        JSON.stringify(st.alerts).slice(0, 160),
      );
      check("bootstrap 超管：表单可见", st.formShown === true);
      await page.context().close();
    });

    // ---- I. 文档配方：授权 URL 直接附 &code=<一次性登录码>（#20 后
    // ?token= 配方退役；?code= 段① 在任意页面消费，authorize 路径同样有效——
    // 换 cookie 后 302 剥 code、其余查询串原样保留，授权流接着走）----
    await scene("oauth-booturl", [], async () => {
      const page = await newPage(browser, "booturl");
      await page.goto(`${base}/oauth/authorize?${q}&code=${encodeURIComponent((await codeLoginUrl("root")).split("code=")[1])}`);
      await settle(page);
      const st = await consentState(page);
      const u = new URL(page.url());
      check(
        "授权 URL 附 code：换 cookie 后落到同意页，URL 已剥离 code",
        u.pathname === "/app/oauth/consent" && !u.searchParams.has("code") && u.searchParams.get("state") === STATE,
        page.url().slice(0, 100),
      );
      check(
        "授权 URL 附 code：同意页渲染（超管警示 + 表单 + 参数保真）",
        st.alerts.some((a) => a.shown && /管理员级权限/.test(a.text)) &&
          st.formShown === true &&
          st.hidden?.state === STATE &&
          st.hidden?.client_id === evil,
        JSON.stringify(st.hidden).slice(0, 160),
      );
      await page.context().close();
    });
  } finally {
    cbServer.close();
  }
};
