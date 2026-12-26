#!/usr/bin/env node
// Web UI 浏览器级行为验证：对真实 serve 进程跑无头 Chromium。入口是
// scripts/ui-verify.sh（负责定位 playwright-core），用法与前置见
// docs/testing.md §4.3。
//
// 两种交付形态各跑一遍——源码树形态（static/ 走磁盘）与发布形态替身
// （沙箱屏蔽源码树 static/，只靠二进制内嵌副本）：只验前者会漏掉发布
// 形态的回归。退出码：0 全过 / 1 有失败项 / 2 脚本自身异常 / 3 前置缺失。
const fs = require("node:fs");
const net = require("node:net");
const os = require("node:os");
const path = require("node:path");
const { spawn, spawnSync, execFileSync } = require("node:child_process");
const { checkScriptSyntax } = require("./syntax-check.cjs");

const EXIT_OK = 0;
const EXIT_FAIL = 1;
const EXIT_ERROR = 2;
const EXIT_SKIP = 3;
/** 夹具用的 bootstrap 超管 token——任意十六进制串，不是真实凭据。 */
const BOOT = "0123456789abcdef0123456789abcdef";
const SANDBOX_EXEC = "/usr/bin/sandbox-exec";
/** 套件只连自己起的 127.0.0.1 上的 serve，浏览器不经代理：系统配了 PAC 而取不到时（不在内网、VPN 断开），
 *  完整 Chromium 的首次导航会卡在代理解析上——另一个浏览器的导航偶发超时就是它。 */
const NO_PROXY = "--no-proxy-server";
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

const FORM_LABEL = { dev: "源码树形态", shipped: "发布形态替身" };
const SUITE_LABEL = {
  pages: "页面套件",
  oauth: "OAuth 授权流套件",
  console: "管理控制台套件",
};

const USAGE = `用法：scripts/ui-verify.sh [--form dev|shipped|both] [--suite pages|oauth|console|all]
                       [--bin <二进制>] [--build] [--keep]
  --form    跑哪种交付形态（缺省 macOS 上 both，其余平台 dev——替身依赖 sandbox-exec）
  --suite   pages / oauth / console / all（缺省 all）
  --bin     lingtai 二进制（缺省 <仓库>/target/debug/lingtai）
  --build   先跑 cargo build -p lingtai-cli（改过 Rust 或 static/ 后用：
            发布形态替身验证的是二进制里的内嵌副本）
  --keep    成功时也保留工作目录（截图与数据；失败时一律保留并打印路径）`;

function usageExit(msg) {
  console.error(`${msg}\n\n${USAGE}`);
  process.exit(EXIT_ERROR);
}

function parseArgs(argv) {
  const opt = {
    form: process.platform === "darwin" ? "both" : "dev",
    suite: "all",
    bin: null,
    build: false,
    keep: false,
    root: null,
  };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    const val = () => {
      if (i + 1 >= argv.length) usageExit(`${a} 缺参数值`);
      return argv[++i];
    };
    if (a === "--form") opt.form = val();
    else if (a === "--suite") opt.suite = val();
    else if (a === "--bin") opt.bin = val();
    else if (a === "--build") opt.build = true;
    else if (a === "--keep") opt.keep = true;
    else if (a === "--root") opt.root = val(); // 供 ui-verify.sh 传入
    else usageExit(`未知参数 ${a}`);
  }
  if (!["dev", "shipped", "both"].includes(opt.form)) usageExit(`--form 取值非法：${opt.form}`);
  if (!Object.keys(SUITE_LABEL).concat("all").includes(opt.suite)) usageExit(`--suite 取值非法：${opt.suite}`);
  return opt;
}

/** 前置缺失：打印安装指引后以「跳过」退出（与 test-all 的 skip-warn 同精神）。 */
function skip(msg) {
  console.log(`\n== 前置缺失，跳过（退出码 ${EXIT_SKIP}）==\n${msg}`);
  process.exit(EXIT_SKIP);
}

async function freePort() {
  return new Promise((resolve, reject) => {
    const srv = net.createServer();
    srv.unref();
    srv.on("error", reject);
    srv.listen(0, "127.0.0.1", () => {
      const { port } = srv.address();
      srv.close(() => resolve(port));
    });
  });
}

function walk(dir, rel = "") {
  const out = [];
  for (const ent of fs.readdirSync(dir, { withFileTypes: true })) {
    const r = rel ? `${rel}/${ent.name}` : ent.name;
    if (ent.isDirectory()) out.push(...walk(path.join(dir, ent.name), r));
    else out.push(r);
  }
  return out.sort();
}

/**
 * 一个 serve 进程：临时数据目录 + 指定端口；oauth=true 时开 `[auth.oauth]`；
 * authOff=true 时不写 auth_token（鉴权关闭形态——可在 stop() 后改再 start()）。
 */
class Serve {
  constructor({ bin, work, port, sandbox, oauth }) {
    Object.assign(this, { bin, work, port, sandbox, oauth });
    this.authOff = false;
    // 额外配置段（如向量模型基线）：stop() 后设、下一次 start() 写进配置
    this.extraToml = [];
    this.base = `http://127.0.0.1:${port}`;
    this.dataDir = path.join(work, "data");
    this.proc = null;
  }

  async start() {
    if (this.proc) return;
    fs.mkdirSync(this.dataDir, { recursive: true });
    const toml = path.join(this.work, "probe.toml");
    fs.writeFileSync(
      toml,
      [
        // data_dir 属于 [storage] 段——写在顶层会被静默忽略并回落到
        // 相对 cwd 的 ./data
        "[storage]",
        `data_dir = "${this.dataDir}"`,
        "[server]",
        `bind = "127.0.0.1:${this.port}"`,
        ...(this.authOff ? [] : [`auth_token = "${BOOT}"`]),
        ...(this.oauth
          ? [
              "[auth.oauth]",
              'signing_key = "ui-verify-signing-key-0123456789abcdef"',
              "token_ttl_secs = 3600",
            ]
          : []),
        ...this.extraToml,
        "[backup]",
        "interval_secs = 3600",
        "[dream]",
        "schedule_secs = 0",
        "",
      ].join("\n"),
    );
    const argv = this.sandbox
      ? [SANDBOX_EXEC, "-f", this.sandbox, this.bin]
      : [this.bin];
    this.proc = spawn(argv[0], [...argv.slice(1), "serve", "--config", toml], {
      cwd: this.work,
      stdio: ["ignore", "pipe", "pipe"],
    });
    this.proc.stderr.on("data", () => {});
    for (let i = 0; i < 120; i++) {
      try {
        const r = await fetch(`${this.base}/login`, { redirect: "manual" });
        if (r.status) return;
      } catch {
        /* 尚未监听 */
      }
      if (this.proc.exitCode !== null) {
        throw new Error(`serve 进程提前退出（exit ${this.proc.exitCode}）`);
      }
      await sleep(150);
    }
    throw new Error("serve 在 18 秒内未就绪");
  }

  async stop() {
    if (!this.proc) return;
    const p = this.proc;
    await new Promise((resolve) => {
      p.on("exit", resolve);
      p.kill("SIGTERM");
      setTimeout(resolve, 5000);
    });
    this.proc = null;
  }
}

/**
 * 发布形态替身用的沙箱配置：屏蔽源码树 static/ 的读访问。返回配置路径；
 * 并先验证屏蔽确实生效——没生效的话「发布形态」会静默退化成源码树形态。
 * 规则里写真实路径：沙箱按真实路径匹配，仓库若在软链之下（如 /tmp 下的
 * worktree），逻辑路径写进规则屏蔽不到。
 */
function makeSandbox(work, staticDir) {
  const real = fs.realpathSync(staticDir);
  const sb = path.join(work, "no-static.sb");
  fs.writeFileSync(
    sb,
    `(version 1)(allow default)(deny file-read* (subpath "${real}"))\n`,
  );
  const probe = spawnSync(
    SANDBOX_EXEC,
    ["-f", sb, "/bin/cat", path.join(real, "js", "api.js")],
    { encoding: "utf8" },
  );
  const effective = probe.status !== 0 && /Operation not permitted/.test(probe.stderr || "");
  return { sb, effective, probeErr: (probe.stderr || "").trim().split("\n")[0] };
}

/** 静态资产与壳页全量比对：每个文件可达、且与源码树字节一致。 */
async function sweepStatic({ base, check, staticDir, form }) {
  const files = walk(staticDir);
  const stale = form === "shipped" ? "（内嵌副本与源码树不一致：加 --build 重建二进制）" : "";
  const bad = [];
  for (const rel of files) {
    const url = `${base}/static/${rel.split("/").map(encodeURIComponent).join("/")}`;
    const r = await fetch(url);
    if (r.status !== 200) {
      bad.push(`${rel} → ${r.status}`);
      continue;
    }
    const served = Buffer.from(await r.arrayBuffer());
    if (Buffer.compare(served, fs.readFileSync(path.join(staticDir, rel))) !== 0) {
      bad.push(`${rel} 字节不一致`);
    }
  }
  check(
    `静态资产全部可达且与源码树字节一致（${files.length} 个文件）`,
    bad.length === 0,
    bad.length ? bad.slice(0, 8).join(" | ") + stale : "",
  );

  const shells = files.filter((f) => f.startsWith("html/") && f.endsWith(".html"));
  const badShell = [];
  for (const rel of shells) {
    const page = `/app/${rel.slice("html/".length, -".html".length)}`;
    const r = await fetch(base + page);
    const type = r.headers.get("content-type") || "";
    if (r.status !== 200 || !type.includes("text/html")) {
      badShell.push(`${page} → ${r.status} ${type}`);
      continue;
    }
    const served = Buffer.from(await r.arrayBuffer());
    if (Buffer.compare(served, fs.readFileSync(path.join(staticDir, rel))) !== 0) {
      badShell.push(`${page} zh 壳页字节不一致`);
    }
  }
  check(
    `壳页全部可达、zh 形态与源码树字节一致（${shells.length} 页）`,
    badShell.length === 0,
    badShell.length ? badShell.slice(0, 8).join(" | ") + stale : "",
  );
}

/** 这条请求是不是 page 主文档的跨文档导航请求（同文档导航不发请求事件——history.replaceState / pushState、改 hash 都量过）。
 *  request.frame() 对「发出时框架还没建」的导航请求会抛（Playwright 文档），抛了就不算。 */
function isMainDocNavigation(page, r) {
  try {
    return r.isNavigationRequest() && r.frame() === page.mainFrame();
  } catch {
    return false;
  }
}

/** 浏览器夹具：建上下文（zh-CN + 记录报错 + 捕获 cytoscape 实例）与 REST 助手。 */
function makeHarness({ browser, base, check, chromium }) {
  const errors = {};
  /** 脚本故意触发的负向用例（期望 4xx）路径——不计入「无 4xx」。 */
  const allow4xx = new Set();
  /** 每个页面的在途请求与它最近一次归零的时刻（watch 时建；drain 用）。 */
  const inflight = new WeakMap();

  function watch(page, bag) {
    page.on("console", (m) => {
      if (m.type() === "error" && !/^Failed to load resource/.test(m.text())) {
        bag.push("console: " + m.text());
      }
    });
    page.on("pageerror", (e) => bag.push("pageerror: " + e.message));
    page.on("response", (r) => {
      const u = new URL(r.url());
      if (r.status() >= 400 && !allow4xx.has(u.pathname)) {
        bag.push(`http ${r.status()} ${u.pathname}`);
      }
    });
    page.on("requestfailed", (r) =>
      bag.push(`reqfail ${new URL(r.url()).pathname} ${r.failure()?.errorText ?? ""}`),
    );
    /** 在途账：request 记入、requestfinished / requestfailed 划掉。主文档发出跨文档导航的请求时整账划掉——旧文档里还没结束的请求
     *  再也等不到结束事件（读答 401 的页面不读响应体就跳登录页，那条读如此；扣着没应答的、服务端还没答的也一样），不划掉
     *  账就归不了零，之后每次 drain 都等满上限。前提是「导航请求发出 ⇒ 文档会走」：发了请求而文档没走时账会少数
     *  （那种读之后照常结束，只是不再被等）——现有套件里没有这种流程。 */
    const st = { live: new Set(), idleSince: Date.now() };
    page.on("request", (r) => {
      if (isMainDocNavigation(page, r)) st.live.clear();
      st.live.add(r);
      st.idleSince = 0;
    });
    const done = (r) => {
      st.live.delete(r);
      if (!st.live.size) st.idleSince = Date.now();
    };
    page.on("requestfinished", done);
    page.on("requestfailed", done);
    inflight.set(page, st);
  }

  /** 等页面上的请求落定：在途数归零后再静满 500 毫秒才返回；限 5 秒，等不到也不抛。撤「期望 4xx」白名单、
   *  导航、关上下文之前调用——主读之外并行发出的请求若还在途，应答到达时白名单已撤会记成 4xx、被导航中止会记成
   *  reqfail。不用 networkidle：它是文档级的一次性状态，同一文档里再等就立刻返回。没经 newPage 建的页面没有在途记录，
   *  直接回 true。回「是否落定」：等到上限回 false（页面套件有一条自检断言看它）。 */
  async function drain(page, timeout = 5000) {
    const st = inflight.get(page);
    if (!st) return true;
    for (const t0 = Date.now(); Date.now() - t0 < timeout; await new Promise((r) => setTimeout(r, 25))) {
      if (!st.live.size && Date.now() - st.idleSince >= 500) return true;
    }
    return false;
  }

  /** 新建页面；报错落在 errors[key]（套件收尾时统一断言为空）。 */
  async function newPage(browser_, key, ctxOpts = {}) {
    const ctx = await browser_.newContext({
      acceptDownloads: true,
      viewport: { width: 1280, height: 900 },
      locale: "zh-CN",
      ...ctxOpts,
    });
    // 捕获 cytoscape 实例（包裹 window.cytoscape 的赋值——不改生产代码）
    await ctx.addInitScript(() => {
      let real;
      window.__cys = [];
      Object.defineProperty(window, "cytoscape", {
        configurable: true,
        get() {
          return real;
        },
        set(v) {
          real =
            typeof v === "function"
              ? function (...a) {
                  const cy = v(...a);
                  window.__cys.push(cy);
                  return cy;
                }
              : v;
        },
      });
    });
    const page = await ctx.newPage();
    watch(page, (errors[key] = []));
    return page;
  }

  /** REST 调用（Bearer 夹具超管；token 传空串即匿名）。 */
  async function api(p, opts = {}, token = BOOT) {
    const headers = {
      ...(opts.body ? { "content-type": "application/json" } : {}),
      ...(token ? { authorization: `Bearer ${token}` } : {}),
    };
    const r = await fetch(base + p, { ...opts, headers });
    const text = await r.text();
    let json = null;
    try {
      json = JSON.parse(text);
    } catch {
      /* 非 JSON 体 */
    }
    return { status: r.status, json, text };
  }


  /** 路由匹配式：字符串拼成 glob（"**" 加路径）；带查询串的路径传正则——glob 里的 ? 是单字符通配。 */
  const toMatch = (path) => (typeof path === "string" ? `**${path}` : path);

  /** 等页面外的条件成立（20 毫秒一次）；限时不成立 → false（落在断言上，不抛）。 */
  const until = async (pred, ms = 8000) => {
    for (const end = Date.now() + ms; !pred(); await new Promise((r) => setTimeout(r, 20))) {
      if (Date.now() > end) return false;
    }
    return true;
  };

  /** 把 page 上一个路径的下一次 GET 应答改写成给定的状态码与 error 文案（之后原样放行；非 GET 不碰）；返回撤销函数。 */
  const failNext = async (page, path, status, error = "detail load probe") => {
    let armed = true;
    const handler = async (route) => {
      if (!armed || route.request().method() !== "GET") return route.continue();
      armed = false;
      await route.fulfill({ status, contentType: "application/json", body: JSON.stringify({ error }) });
    };
    await page.route(toMatch(path), handler);
    return () => page.unroute(toMatch(path), handler);
  };

  /** 把 page 上一个路径的 GET 一律改写成给定的状态码与 error 文案，直到撤销（非 GET 不碰）；返回撤销函数。首次加载的失败流程
   *  用它而不是 failNext：有的路径一个页面上读两次（init 的身份探测与页面自己的读、侧栏角标与统计页自己的读），只改写
   *  下一次，改写到的未必是页面主读。 */
  const failGets = async (page, path, status, error = "detail load probe") => {
    const handler = (route) => (route.request().method() !== "GET"
      ? route.continue()
      : route.fulfill({ status, contentType: "application/json", body: JSON.stringify({ error }) }));
    await page.route(toMatch(path), handler);
    return () => page.unroute(toMatch(path), handler);
  };

  /** 等横幅出现且含给定文案，限时 → true / false（不抛）——失败出口的重渲染与横幅在同一个任务里先后落定：
   *  等到横幅，页面主体就是它的终态。 */
  const waitBanner = (page, text) => page.waitForFunction((want) => {
    const el = document.querySelector("#lt-alert");
    return el?.style.display === "flex" && (el.querySelector("[data-text]")?.textContent ?? "").includes(want);
  }, text, { timeout: 8000 }).then(() => true, () => false);

  /** page 上一个路径的 GET 一律改写成 401（非 GET 原样放行）；返回撤销函数。 */
  const unauthGets = async (page, path) => {
    const handler = (route) => (route.request().method() !== "GET"
      ? route.continue()
      : route.fulfill({ status: 401, contentType: "application/json", body: "{}" }));
    await page.route(toMatch(path), handler);
    return () => page.unroute(toMatch(path), handler);
  };

  /** 扣住 page 上一个路径的下一次 GET；「已扣住」看页面外的 gate.held。放行时原样通过——给了 status 就改写成那个应答（`{}` 体）：
   *  造「首次加载答 401、跳转被用户中止」的那一帧，要先把主读扣着、等页面把卸载前对话框备好再放。 */
  const holdNext = async (page, path, status = 0) => {
    const gate = { held: false, release: null };
    const open = new Promise((r) => { gate.release = r; });
    const handler = async (route) => {
      if (route.request().method() !== "GET" || gate.held) return route.continue();
      gate.held = true;
      await open;
      if (status) return route.fulfill({ status, contentType: "application/json", body: "{}" });
      await route.continue();
    };
    await page.route(toMatch(path), handler);
    return { gate, undo: () => page.unroute(toMatch(path), handler) };
  };

  /** 备好卸载前对话框：在当前文档上登记 beforeunload、在页面上点一下拿用户激活（没有它 Chromium 不出这个对话框）。之后页面
   *  发起的导航——读答 401 的跳转——弹出对话框即取消，等于用户按 Esc 的那一帧，文档留着；came() 是弹过的次数。只能登记在
   *  当前文档上（addInitScript 会让离开上一页时也弹框、导航被中止）。流程末尾 undo()。 */
  const armUnload = async (page) => {
    let came = 0;
    const onDialog = (d) => { came += 1; d.dismiss().catch(() => {}); };
    page.on("dialog", onDialog);
    await page.evaluate(() => {
      window.__ltUiVerifyUnload = (e) => { e.preventDefault(); e.returnValue = ""; };
      addEventListener("beforeunload", window.__ltUiVerifyUnload);
    });
    await page.mouse.click(700, 12); // 顶栏的空白处
    return {
      came: () => came,
      undo: async () => {
        await page.evaluate(() => removeEventListener("beforeunload", window.__ltUiVerifyUnload)).catch(() => {});
        page.off("dialog", onDialog);
      },
    };
  };

  /** 按需再起一个浏览器——bfcache 开着的那个：playwright-core 给 Chromium 的默认开关里有 --disable-back-forward-cache，这里摘掉它、
   *  用完整 Chromium 的新无头模式（headless shell 的往返不走缓存）。只有量「后退 / 前进回到本页」真实往返的流程用它，套件缺省的
   *  浏览器照旧。起不来回 null，原因记进 errors[key]（收尾断言为空时响亮红，不静默跳过）；流程末尾由调用方关掉。 */
  const bfcacheBrowser = async (key) => {
    try {
      return await chromium.launch({
        ...(process.env.LINGTAI_UI_CHROMIUM ? { executablePath: process.env.LINGTAI_UI_CHROMIUM } : { channel: "chromium" }),
        ignoreDefaultArgs: ["--disable-back-forward-cache"],
        args: [NO_PROXY],
      });
    } catch (e) {
      (errors[key] ??= []).push("bfcache 浏览器起不来：" + String((e && e.message) || e).slice(0, 300));
      return null;
    }
  };

  /** 浏览器进程的启动参数（经 CDP 的 SystemInfo.getProcessInfo 取浏览器进程号，再用 ps 读它的命令行）；读不到回 null。
   *  浏览器不经代理这件事与系统代理状态有关——光看导航通不通分不出启动参数在不在，套件直接读参数。 */
  const launchArgsOf = async (b) => {
    if (process.platform === "win32") return null;
    try {
      const cdp = await b.newBrowserCDPSession();
      const info = await cdp.send("SystemInfo.getProcessInfo");
      await cdp.detach();
      const pid = info.processInfo.find((p) => p.type === "browser")?.id;
      if (!pid) return null;
      return execFileSync("ps", ["-ww", "-o", "args=", "-p", String(pid)], { encoding: "utf8" }).trim().split(/\s+/).filter(Boolean);
    } catch {
      return null;
    }
  };

  /** 卸载前画面快照的脚本文本（page.addInitScript 用；一段流程里注册一次，之后的每个导航都带）。读答 401 时 api() 立刻跳登录，
   *  跳转之前的那一帧从页面外读不到（文档导航一开始页面就不可求值——探针量的：evaluate 无上限地挂住），也不扣导航；让页面自己
   *  在卸载前（pagehide）把画面写进 sessionStorage，登录页是同源、落地之后读出来。只写这一个键，没有页面主体的文档不写。
   *  页面主体的空态是 #page-body 的直接子元素（卡片里嵌套的空态不算）；row = 记忆详情页的编辑按钮在不在；
   *  rows / hits = 表格的 tbody 行数与检索命中卡数（列表页重取答 401 时比对旧行在不在）。 */
  const snapScript = () => `addEventListener("pagehide", () => {
  const body = document.querySelector("#page-body");
  if (!body) return;
  sessionStorage.setItem("__ltUiVerifySnap", JSON.stringify({
    path: location.pathname,
    row: !!document.querySelector("#page-body .actions-row #btn-edit"),
    empty: document.querySelector("#page-body > .lt-empty")?.textContent?.trim() ?? null,
    skeleton: document.querySelectorAll("#page-body .skeleton").length,
    rows: document.querySelectorAll("#page-body table tbody tr").length,
    hits: document.querySelectorAll("#page-body .lt-hit").length,
    refetch: body.classList.contains("lt-refetch"),
    banner: document.querySelector("#lt-alert")?.style.display ?? "",
    bannerText: document.querySelector("#lt-alert [data-text]")?.textContent ?? "",
  }));
});`;

  /** 一条「读答 401」的流程：挂 401 改写 → 清快照 → go() → 等落到登录页（/app/login）→ 读快照 → 撤改写。reenter 给令牌时末尾带着它
   *  回应用并清快照（页面停在登录页上，后面的流程接着用这个页面），不给就不回。「期望 4xx」白名单由调用方挂与撤。 */
  const through401 = async (page, path, go, { reenter = "" } = {}) => {
    const undo = await unauthGets(page, path);
    await page.evaluate(() => sessionStorage.removeItem("__ltUiVerifySnap"));
    await go();
    const landed = await page.waitForFunction(() => location.pathname === "/app/login", null, { timeout: 8000 })
      .then(() => true, () => false);
    const snap = await page.evaluate(() => JSON.parse(sessionStorage.getItem("__ltUiVerifySnap") ?? "null"))
      .catch(() => null);
    await undo();
    if (reenter) {
      await page.goto(base + `/?token=${reenter}`);
      await page.waitForSelector(".lt-sider nav");
      await page.evaluate(() => sessionStorage.removeItem("__ltUiVerifySnap"));
    }
    return { landed, snap };
  };

  return { errors, allow4xx, newPage, api, check, drain, until, holdNext, unauthGets, failNext, failGets, waitBanner, snapScript, through401, armUnload, bfcacheBrowser, launchArgsOf };
}

async function main() {
  const opt = parseArgs(process.argv.slice(2));
  const root = opt.root || process.cwd();
  const staticDir = path.join(root, "crates", "lingtai-server", "static");
  if (!fs.existsSync(staticDir)) usageExit(`不在仓库内运行：找不到 ${staticDir}`);

  if (Number.parseInt(process.versions.node, 10) < 18) {
    skip(`需要 Node ≥ 18（用到内置 fetch），当前 ${process.versions.node}`);
  }
  let chromium;
  try {
    ({ chromium } = require("playwright-core"));
  } catch {
    skip(
      "未找到 playwright-core。安装：\n" +
        '  npm i -g playwright-core && node "$(npm root -g)/playwright-core/cli.js" install chromium\n' +
        "装在别处时用环境变量 PLAYWRIGHT_NODE_PATH 指向它所在的 node_modules。",
    );
  }

  // 语法门排在构建之前：坏脚本没必要等 cargo build 跑完再发现
  const broken = checkScriptSyntax([path.join(staticDir, "js"), __dirname]);
  if (broken.length) usageExit(`脚本有语法错误（改完再跑）：\n  ${broken.join("\n  ")}`);

  const bin = path.resolve(opt.bin || path.join(root, "target", "debug", "lingtai"));
  if (opt.build) {
    const r = spawnSync("cargo", ["build", "-p", "lingtai-cli"], { cwd: root, stdio: "inherit" });
    if (r.error) skip(`--build 需要 cargo 在 PATH 上（${r.error.code}）`);
    if (r.status !== 0) usageExit(`cargo build 失败（exit ${r.status}）`);
  }
  if (!fs.existsSync(bin)) {
    skip(`找不到二进制 ${bin}——加 --build 现场构建，或用 --bin 指定`);
  }
  // all = 磁盘上的全部套件（漏登记会静默少跑——static_ui 守卫逐个对账）
  const suites = opt.suite === "all" ? ["pages", "oauth", "console"] : [opt.suite];
  if (suites.includes("pages") && spawnSync("sqlite3", ["--version"]).status !== 0) {
    skip("页面套件要用 sqlite3 命令直插实体图数据——请先安装 sqlite3");
  }

  let browser;
  try {
    browser = await chromium.launch({
      args: [NO_PROXY],
      ...(process.env.LINGTAI_UI_CHROMIUM ? { executablePath: process.env.LINGTAI_UI_CHROMIUM } : {}),
    });
  } catch (e) {
    skip(
      "Chromium 起不来。按上面 playwright-core 的安装指引补浏览器，" +
        "或用环境变量 LINGTAI_UI_CHROMIUM 指定可执行文件。\n" +
        String(e && e.message || e).slice(0, 300),
    );
  }

  const forms =
    opt.form === "both" ? ["dev", "shipped"] : [opt.form];
  if (forms.includes("shipped") && process.platform !== "darwin") {
    console.log("== 提示：发布形态替身依赖 macOS sandbox-exec，本平台只跑源码树形态 ==");
    forms.splice(forms.indexOf("shipped"), 1);
  }

  const work = fs.mkdtempSync(path.join(os.tmpdir(), "lingtai-ui-verify-"));
  console.log(`工作目录：${work}`);
  const results = [];
  const check = (name, ok, detail = "") => {
    results.push({ name, ok });
    console.log(`${ok ? "PASS" : "FAIL"}  ${name}${detail ? "  — " + detail : ""}`);
  };

  let sandboxInfo = null;
  try {
    for (const form of forms) {
      if (form === "shipped") {
        sandboxInfo = makeSandbox(work, staticDir);
        console.log(`\n== [${FORM_LABEL[form]}] 沙箱自检 ==`);
        check(
          "发布形态替身：沙箱确实屏蔽了源码树 static/",
          sandboxInfo.effective,
          sandboxInfo.probeErr,
        );
        if (!sandboxInfo.effective) {
          throw new Error("沙箱未生效——「发布形态」会静默退化成源码树形态，中止");
        }
      }
      for (const suite of suites) {
        console.log(`\n== [${FORM_LABEL[form]}] ${SUITE_LABEL[suite]} ==`);
        const suiteWork = path.join(work, `${form}-${suite}`);
        const shots = path.join(suiteWork, "shots");
        fs.mkdirSync(shots, { recursive: true });
        const port = await freePort();
        const base = `http://127.0.0.1:${port}`;
        const serve = new Serve({
          bin,
          work: suiteWork,
          port,
          sandbox: form === "shipped" ? sandboxInfo.sb : null,
          oauth: suite === "oauth",
        });
        const harness = makeHarness({ browser, base, check, chromium });
        try {
          await serve.start();
          if (suite === "pages") await sweepStatic({ base, check, staticDir, form });
          await require(`./suite-${suite}.cjs`)({
            ...harness,
            browser,
            base,
            boot: BOOT,
            work: suiteWork,
            shots,
            serve,
            staticDir,
            form,
          });
        } catch (e) {
          check("脚本执行未抛异常", false, String(e && e.stack || e).slice(0, 400));
        } finally {
          await serve.stop();
        }
        for (const [k, v] of Object.entries(harness.errors)) {
          check(`控制台无报错/无 4xx-5xx（${k}）`, v.length === 0, v.slice(0, 6).join(" | ").slice(0, 600));
        }
      }
    }
  } finally {
    await browser.close();
  }

  const failed = results.filter((r) => !r.ok);
  const skipped = ["both", "shipped"].includes(opt.form) && !forms.includes("shipped");
  if (skipped) console.log("\n提示：发布形态替身未跑（非 macOS）。");
  console.log(`\n== ${results.length - failed.length}/${results.length} passed ==`);
  if (failed.length) {
    console.log(`失败项（工作目录保留：${work}）：`);
    for (const f of failed) console.log(`  - ${f.name}`);
    process.exit(EXIT_FAIL);
  }
  if (opt.keep) {
    console.log(`工作目录已保留：${work}`);
  } else {
    fs.rmSync(work, { recursive: true, force: true });
  }
  process.exit(EXIT_OK);
}

main().catch((e) => {
  console.error(`脚本自身异常：${e && e.stack || e}`);
  process.exit(EXIT_ERROR);
});
