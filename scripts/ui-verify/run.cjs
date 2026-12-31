#!/usr/bin/env node
// Web UI 浏览器级行为验证：对真实 serve 进程跑无头 Chromium。入口是
// scripts/ui-verify.sh（负责定位 playwright-core），用法与前置见
// docs/testing.md §4.3。
//
// 两种交付形态各跑一遍——源码树形态（static/ 走磁盘）与发布形态替身
// （沙箱屏蔽源码树 static/，只靠二进制内嵌副本）：只验前者会漏掉发布
// 形态的回归。退出码：0 全过 / 1 有失败项 / 2 脚本自身异常 / 3 前置缺失。
//
// 只跑指定断言（--scene / --only / --ignore-case / --only-file / --list / --audit，docs/testing.md §4.3）：
// 套件把流程声明成场景（scene——自带文档的一段流程）与台（stage——共用一个作用域的区域，
// 直写的语句是前置段、进台就跑，台里的场景可单独跳过）；筛选只执行选中的单元与它们
// 声明的前置。断言名是运行时拼的自由文本，按名选要过「索引」——不带筛选的全量跑写下
// target/ui-verify/index-<套件>.json（不入库，带套件与 run.cjs 的 sha256；缺失或过期退出码 2）。
const fs = require("node:fs");
const net = require("node:net");
const os = require("node:os");
const path = require("node:path");
const { spawn, spawnSync, execFileSync } = require("node:child_process");
const { checkScriptSyntax } = require("./syntax-check.cjs");
const crypto = require("node:crypto");

const EXIT_OK = 0;
const EXIT_FAIL = 1;
const EXIT_ERROR = 2;
const EXIT_SKIP = 3;
/** main 建好的工作目录（main 外面的顶层异常接不住 main 的局部量——提到模块作用域，异常退出时打保留指针；未建 = null）。 */
let workDir = null;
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
                       [--scene <id>…] [--only <正则>…] [--ignore-case] [--only-file <文件>…] [--list] [--audit]
  --form    跑哪种交付形态（缺省 macOS 上 both，其余平台 dev——替身依赖 sandbox-exec）
  --suite   pages / oauth / console / all（缺省 all）
  --bin     lingtai 二进制（缺省 <仓库>/target/debug/lingtai）
  --build   先跑 cargo build -p lingtai-cli（改过 Rust 或 static/ 后用：
            发布形态替身验证的是二进制里的内嵌副本）
  --keep    成功时也保留工作目录（截图与数据；失败时一律保留并打印路径）
  --scene   只跑指定的场景 / 台（可重复），连同它们声明的前置
  --only    只跑断言名匹配这个正则的断言所在的单元（可重复；JS 正则；可与 --scene 叠加）
  --ignore-case  让 --only 的正则不分大小写（要与 --only 同用；--only-file / --scene 是精确匹配，不受影响）
  --only-file 断言名清单文件：每行一条全名，# 起头与空行不计（变异批把预登记会红的名字写进来）
  --list    只列索引（单元、断言名、上次的用时），不跑；可叠加 --scene / --only 只列匹配的
  --audit   隔离自检：逐个单元单独跑（带声明的前置）并与全量读数比对；可叠加 --scene 只查几个
            筛选、--list 与 --audit 读的是不带筛选参数的全量跑写下的索引
            （<仓库>/target/ui-verify/index-<套件>.json）；套件或 run.cjs 改过就先全量跑一遍
            带筛选时配 --suite 点名套件（缺省 all）：单元 id 与断言名只在某一个套件里，筛选对每个选中的套件都要命中`;

/** 用法 / 参数 / 索引一类的错：退出码 2（脚本自身异常），与「断言红」分开。 */
class UsageError extends Error {}

function usageExit(msg) {
  throw new UsageError(msg);
}

const hasSelection = (opt) => opt.scene.length > 0 || opt.only.length > 0 || opt.onlyFile.length > 0;

function parseArgs(argv) {
  const opt = {
    form: process.platform === "darwin" ? "both" : "dev",
    suite: "all",
    bin: null,
    build: false,
    keep: false,
    root: null,
    scene: [],
    only: [],
    onlyFile: [],
    list: false,
    ignoreCase: false,
    audit: false,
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
    else if (a === "--scene") opt.scene.push(val());
    else if (a === "--only") opt.only.push(val());
    else if (a === "--only-file") opt.onlyFile.push(val());
    else if (a === "--ignore-case") opt.ignoreCase = true;
    else if (a === "--list") opt.list = true;
    else if (a === "--audit") opt.audit = true;
    else usageExit(`未知参数 ${a}`);
  }
  if (!["dev", "shipped", "both"].includes(opt.form)) usageExit(`--form 取值非法：${opt.form}`);
  if (!Object.keys(SUITE_LABEL).concat("all").includes(opt.suite)) usageExit(`--suite 取值非法：${opt.suite}`);
  if (opt.list && opt.audit) usageExit("--list 与 --audit 不能一起用");
  if (opt.audit && (opt.only.length || opt.onlyFile.length)) {
    usageExit("--audit 只能叠加 --scene（按单元查，不按断言名）");
  }
  if (opt.ignoreCase && !opt.only.length) usageExit("--ignore-case 只作用于 --only 的正则——先给 --only");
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

/** 静态资产与壳页全量比对：每个文件可达、且与源码树字节一致。两条断言名是纯字面——它们是索引与
 *  --only-file 清单的键，不随 static/ 的文件数变；计数进 detail。 */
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
    `静态资产全部可达且与源码树字节一致`,
    bad.length === 0,
    bad.length ? bad.slice(0, 8).join(" | ") + stale : `共 ${files.length} 个文件`,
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
    `壳页全部可达、zh 形态与源码树字节一致`,
    badShell.length === 0,
    badShell.length ? badShell.slice(0, 8).join(" | ") + stale : `共 ${shells.length} 页`,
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

/** 请求中止那一类失败的 errorText：页面自己 abort() 的读在 Chromium 里报 net::ERR_ABORTED（playwright-core 1.64.1 实测）。 */
const ABORT_ERROR_TEXTS = new Set(["net::ERR_ABORTED"]);
const isAbortErrorText = (text) => ABORT_ERROR_TEXTS.has(text);

/** requestfailed 入不入页面的报错袋：路径登记了「预期中止」（按 pathname，形同 allow4xx）且 errorText 是中止那一类 → null（不入袋）；
 *  别的一律入袋——回入袋的那一行（路径 + errorText）。 */
function requestFailureLine(allowAbort, url, errorText) {
  const { pathname } = new URL(url);
  return allowAbort.has(pathname) && isAbortErrorText(errorText) ? null : `reqfail ${pathname} ${errorText}`;
}

/** 浏览器夹具：建上下文（zh-CN + 记录报错 + 捕获 cytoscape 实例）与 REST 助手。 */
function makeHarness({ browser, base, check, chromium, unitNow = () => null }) {
  const errors = {};
  /** 页面键 → 开它的单元的 id（收尾断言的归属）。 */
  const owners = new Map();
  /** 脚本故意触发的负向用例（期望 4xx）路径——不计入「无 4xx」。 */
  const allow4xx = new Set();
  /** 预期中止的路径（按 pathname）：页面自己中止的读——加载助手起新加载时中止被顶掉的旧读、读请求的缺省超时——
   *  requestfailed 的 errorText 是中止那一类时不入报错袋；用完即撤，别的一律照旧入袋（判据在 requestFailureLine）。 */
  const allowAbort = new Set();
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
    page.on("requestfailed", (r) => {
      const line = requestFailureLine(allowAbort, r.url(), r.failure()?.errorText ?? "");
      if (line) bag.push(line);
    });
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
    owners.set(key, unitNow() ? unitNow().id : null);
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

  /** 一次性登录码登录 URL（#20：`?token=` 换发已退役，`?code=` 是唯一的
   *  URL 登录通道）。按用户名签一枚新码拼 `/?code=<码>`——码一次性、
   *  短时效，每次导航各签一枚；签发走超管 REST（POST
   *  /api/users/{username}/login-code），token 缺省夹具超管。 */
  async function codeLoginUrl(username, token = BOOT) {
    // 404（用户行不存在——单 token 模式的 users 表无初始行）→ 以超管权
    // lazy 建同名管理员再签（"default" 是保留名建不出，调用方须传真名）。
    let r = await api(
      `/api/users/${encodeURIComponent(username)}/login-code`,
      { method: "POST", body: JSON.stringify({}) },
      token,
    );
    if (r.status === 404) {
      const cr = await api(
        "/api/users",
        { method: "POST", body: JSON.stringify({ username, is_admin: true }) },
        token,
      );
      if (cr.status < 300 || cr.status === 409) {
        r = await api(
          `/api/users/${encodeURIComponent(username)}/login-code`,
          { method: "POST", body: JSON.stringify({}) },
          token,
        );
      }
    }
    if (r.status !== 201)
      throw new Error(`login-code mint(${username}) → ${r.status} ${r.text}`);
    // 落地 /app/search（非根）：签发缺省 path_prefix=/app → 换发 Set-Cookie
    // 带 Path=/app 限定——goto 根路径拿不到 cookie 会一直跳登录；裸 /app
    // 不是路由（壳页挂 /app/*）。/app/search 命中 Path、段① 剥参 302 后
    // 工作台带着 cookie 渲染。
    return `/app/search?code=${encodeURIComponent(r.json.code)}`;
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
      // reenter 是用户名（#20 后登录 URL 靠一次性码，令牌进不了 URL）
      await page.goto(base + (await codeLoginUrl(reenter)));
      await page.waitForSelector(".lt-sider nav");
      await page.evaluate(() => sessionStorage.removeItem("__ltUiVerifySnap"));
    }
    return { landed, snap };
  };

  return { errors, owners, allow4xx, allowAbort, newPage, api, codeLoginUrl, check, drain, until, holdNext, unauthGets, failNext, failGets, waitBanner, snapScript, through401, armUnload, bfcacheBrowser, launchArgsOf };
}

const STATIC_UNIT = "#static"; // sweepStatic 那两条断言的归属（伪单元：不是套件声明出来的）
const sha256 = (buf) => crypto.createHash("sha256").update(buf).digest("hex");
const seconds = (ms) => (Math.round(ms / 100) / 10).toFixed(1);

/** 索引：不带筛选的全量跑写下的「断言名 → 单元」——断言名是运行时拼的自由文本，静态扫源码认不出模板串。
 *  落 <仓库>/target/ui-verify/index-<套件>.json（不入库），带套件与 run.cjs 的 sha256：对不上就是过期。 */
function indexPath(root, suite) {
  return path.join(root, "target", "ui-verify", `index-${suite}.json`);
}

function sourcePrints(suite) {
  return {
    [`suite-${suite}.cjs`]: sha256(fs.readFileSync(path.join(__dirname, `suite-${suite}.cjs`))),
    "run.cjs": sha256(fs.readFileSync(__filename)),
  };
}

function loadIndex(root, suite) {
  const file = indexPath(root, suite);
  const how = `先不带筛选参数把这个套件跑一遍：scripts/ui-verify.sh --suite ${suite}`;
  if (!fs.existsSync(file)) throw new UsageError(`没有 ${suite} 套件的索引（${file}）——${how}`);
  let ix;
  try {
    ix = JSON.parse(fs.readFileSync(file, "utf8"));
  } catch (e) {
    throw new UsageError(`索引不是合法的 JSON（${file}）：${e.message}——删掉它，${how}`);
  }
  if (ix.suite !== suite || !Array.isArray(ix.units) || !Array.isArray(ix.names) || !Array.isArray(ix.owner)) {
    throw new UsageError(`索引的形不对（${file}）——删掉它，${how}`);
  }
  const dup = ix.names.filter((n, i) => ix.names.indexOf(n) !== i);
  if (dup.length) {
    throw new UsageError(`${suite} 套件的索引里断言名重复：${dup.slice(0, 3).join(" | ")}——按名选认不出归哪个单元；删掉它，${how}`);
  }
  for (const [name, got] of Object.entries(sourcePrints(suite))) {
    if (!ix.sources || ix.sources[name] !== got) {
      throw new UsageError(`索引过期：${name} 在索引写下之后改过——${how}`);
    }
  }
  return ix;
}

/** 索引只在「套件没抛错、没有场景外的断言、套件声明过单元」的全量趟之后写。断言名重复的不写（按名选认不出
 *  归哪个单元）：回 dup，调用处报出来、退出码 2。 */
function writeIndex(root, suite, run) {
  const names = run.results.map((r) => r.name);
  const dup = names.filter((n, i) => names.indexOf(n) !== i);
  const file = indexPath(root, suite);
  if (dup.length) return { file, dup };
  const units = run.units.map((u) => ({ id: u.id, kind: u.kind, parent: u.parent, needs: u.needs, ms: u.ms, total: u.total }));
  const owner = run.results.map((r) => r.unit);
  // #static 的条目放最前：它执行上最先（sweepStatic 在套件声明之前跑）——--list、计划行与审计次序都按
  // units 的这个次序（= 执行序）
  if (owner.includes(STATIC_UNIT)) units.unshift({ id: STATIC_UNIT, kind: "scene", parent: null, needs: [], ms: null, total: null });
  const ix = {
    suite,
    generatedAt: new Date().toISOString(),
    sources: sourcePrints(suite),
    allPass: run.results.every((r) => r.ok),
    units,
    names,
    owner,
  };
  fs.mkdirSync(path.dirname(file), { recursive: true });
  const tmp = `${file}.${process.pid}.tmp`;
  fs.writeFileSync(tmp, JSON.stringify(ix, null, 1) + "\n");
  fs.renameSync(tmp, file);
  return { file, dup };
}

/** 这趟结果要不要写索引：声明过单元、没抛错、没有场景外的断言三者齐备——缺一就不写。 */
function keepsIndex(run) {
  return run.units.length > 0 && !run.thrown && !run.outside;
}

/** 场景调度：套件把流程声明成场景（scene——自带文档的一段流程）与台（stage——共用一个作用域的区域：直写的
 *  语句是前置段、进台就跑，台里的场景可单独跳过）。filter 为 null 时全部照序执行；带了只执行计划里的单元
 *  （run = 要执行的单元，whole = 整个都跑的台）。声明在执行时核：id 唯一、前置只指向更早声明的单元。 */
function makeUnits(filter) {
  const declared = new Map();
  const stack = [];
  const current = () => (stack.length ? stack[stack.length - 1] : null);
  const register = (kind, id, needs, parent) => {
    if (typeof id !== "string" || !/^[a-z0-9][a-z0-9-]*$/.test(id)) {
      throw new UsageError(`单元 id 只用小写字母、数字与连字符：${id}`);
    }
    if (!Array.isArray(needs)) throw new UsageError(`单元 ${id} 的前置要写成数组`);
    if (declared.has(id)) throw new UsageError(`单元 id 重复：${id}`);
    for (const n of needs) {
      if (!declared.has(n)) {
        throw new UsageError(`单元 ${id} 的前置 ${n} 没有在它之前声明——前置只能指向更早的单元`);
      }
    }
    const u = { id, kind, parent, needs: [...needs], ms: 0, total: 0, nested: 0 };
    declared.set(id, u);
    return u;
  };
  const execute = async (u, fn, arg) => {
    if (filter && !filter.run.has(u.id) && !(u.parent && filter.whole.has(u.parent))) return;
    stack.push(u);
    const parent = stack.length > 1 ? stack[stack.length - 2] : null;
    const t0 = Date.now();
    try {
      await fn(arg);
    } finally {
      const ms = Date.now() - t0;
      u.total = ms; // 含台内场景
      u.ms = ms - u.nested; // 只算这个单元自己的语句（台 = 前置段）
      if (parent) parent.nested += ms;
      stack.pop();
    }
  };
  return {
    current,
    get size() {
      return declared.size;
    },
    list: () => [...declared.values()],
    scene: (id, needs, fn) => execute(register("scene", id, needs, null), fn),
    stage: (id, needs, fn) => {
      const u = register("stage", id, needs, null);
      return execute(
        u,
        fn,
        (cid, cneeds, cfn) => execute(register("scene", cid, cneeds, u.id), cfn),
      );
    },
  };
}

/** 计划：根单元 + 传递前置。add = 整份带到（是台就连台内场景一起）；enter = 只进台（跑它的前置段，
 *  不带动别的台内场景）。 */
function makePlanner(ix) {
  const byId = new Map(ix.units.map((u) => [u.id, u]));
  const run = new Set();
  const whole = new Set();
  const entered = new Set();
  const enter = (id) => {
    if (entered.has(id)) return;
    entered.add(id);
    const u = byId.get(id);
    run.add(id);
    if (u.parent) enter(u.parent);
    for (const n of u.needs) add(n);
  };
  const add = (id) => {
    const u = byId.get(id);
    if (!u) throw new UsageError(`索引里的前置指向了不存在的单元：${id}`);
    if (u.kind === "stage" && !whole.has(id)) {
      whole.add(id);
      for (const c of ix.units) if (c.parent === id) add(c.id);
    }
    enter(id);
  };
  return (roots) => {
    for (const r of roots) add(r);
    return { run, whole };
  };
}

/** 断言名对不上时给提示：与它前缀相同最长的几条（至少 4 个字符）。 */
function near(names, want) {
  const score = (n) => {
    let i = 0;
    while (i < n.length && i < want.length && n[i] === want[i]) i += 1;
    return i;
  };
  const best = Math.max(0, ...names.map(score));
  if (best < 4) return "（没有名字相近的断言——用 --list 看全名）";
  const hits = names.filter((n) => score(n) === best).slice(0, 5);
  return `（名字最相近的几条：${hits.join(" | ")}）`;
}

/** --only 的正则：串就是正则的源文本，读法不随内容变——以 / 起头的写法（如 '/app/audit'）是匹配这个路径片段的
 *  普通正则，不收 /正则/标志（那种写法与路径片段同形，分不开）。不分大小写由 --ignore-case 给。 */
function onlyRegex(re, ignoreCase) {
  return new RegExp(re, ignoreCase ? "i" : "");
}

/** 把命令行的筛选解成计划：--scene 的 id、--only-file 的全名、每条 --only 正则都必须命中，否则 UsageError
 *  （退出码 2，先于起浏览器）。筛选对选中的每个套件都生效——id / 断言名在哪个套件里就配 --suite 点名它。 */
function resolve(ix, opt, suite) {
  const byName = new Map(ix.names.map((n, i) => [n, ix.owner[i]])); // 重名在 loadIndex 里已经拒了
  const problems = [];
  const roots = new Set();
  const exact = [];
  for (const id of opt.scene) {
    if (ix.units.some((u) => u.id === id)) roots.add(id);
    else problems.push(`--scene ${id}：${suite} 套件的索引里没有这个单元`);
  }
  for (const file of opt.onlyFile) {
    let text;
    try {
      text = fs.readFileSync(file, "utf8");
    } catch (e) {
      problems.push(`--only-file ${file} 读不了：${e.message}`);
      continue;
    }
    const lines = text.split("\n").map((l) => l.trim()).filter((l) => l && !l.startsWith("#"));
    if (!lines.length) problems.push(`--only-file ${file} 里没有断言名（每行一条全名，# 起头与空行不计）`);
    exact.push(...lines);
  }
  for (const re of opt.only) {
    let rx;
    try {
      rx = onlyRegex(re, opt.ignoreCase);
    } catch (e) {
      problems.push(`--only ${re}：正则不合法（${e.message}）`);
      continue;
    }
    const hit = ix.names.filter((n) => rx.test(n));
    if (hit.length) exact.push(...hit);
    else problems.push(`--only ${re}：${suite} 套件里没有断言名匹配`);
  }
  const picked = new Set();
  for (const n of exact) {
    if (picked.has(n)) continue;
    picked.add(n);
    if (byName.has(n)) roots.add(byName.get(n));
    else problems.push(`断言名对不上：${n}${near(ix.names, n)}`);
  }
  if (problems.length) throw new UsageError(problems.join("\n"));
  const plan = makePlanner(ix)([...roots]);
  return { ...plan, exact: [...picked], regexes: opt.only.map((re) => ({ re, rx: onlyRegex(re, opt.ignoreCase) })), roots: [...roots] };
}

/** 判读一趟套件的结果：thrown = 「脚本执行未抛异常」那条红着（套件本身抛了错）；outside = 场景外断言
 *  （unit 为空）的名字数组——抛错那条自己不算场景外。 */
function judgeRun(results) {
  const thrown = results.some((r) => r.name === "脚本执行未抛异常" && !r.ok);
  const outside = results.filter((r) => r.unit === null && r.name !== "脚本执行未抛异常").map((r) => r.name);
  return { thrown, outside };
}

/** 一个套件跑一遍：自己的 serve、自己的结果与调度器；filter 为 null = 全量。收尾断言归开那个页面键的单元。
 *  quiet = 不逐条打 PASS（隔离自检用：只看红的与每个单元的结论行）。 */
async function runSuite({ browser, chromium, bin, work, form, suite, staticDir, sandboxInfo, filter, tag, quiet = false }) {
  const suiteWork = path.join(work, tag ?? `${form}-${suite}`);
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
  const results = [];
  const units = makeUnits(filter);
  const check = (name, ok, detail = "", unit = units.current()) => {
    results.push({ name, ok, unit: unit ? unit.id : null });
    if (!ok || !quiet) console.log(`${ok ? "PASS" : "FAIL"}  ${name}${detail ? "  — " + detail : ""}`);
  };
  const harness = makeHarness({ browser, base, check, chromium, unitNow: units.current });
  try {
    await serve.start();
    if (suite === "pages" && (!filter || filter.run.has(STATIC_UNIT))) {
      await sweepStatic({
        base,
        staticDir,
        form,
        check: (name, ok, detail) => check(name, ok, detail, { id: STATIC_UNIT }),
      });
    }
    await require(`./suite-${suite}.cjs`)({
      ...harness,
      scene: units.scene,
      stage: units.stage,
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
    if (e instanceof UsageError) throw e;
    check("脚本执行未抛异常", false, String(e && e.stack || e).slice(0, 400), null);
  } finally {
    await serve.stop();
  }
  for (const [k, v] of Object.entries(harness.errors)) {
    const owner = harness.owners.get(k);
    check(
      `控制台无报错/无 4xx-5xx（${k}）`,
      v.length === 0,
      v.slice(0, 6).join(" | ").slice(0, 600),
      owner ? { id: owner } : null,
    );
  }
  const { thrown, outside } = judgeRun(results);
  if (!thrown && units.size && outside.length) {
    check(
      "断言都在场景 / 台里（场景外的断言恒跑、选不中）",
      false,
      outside.slice(0, 8).join(" | "),
      null,
    );
  }
  return { results, units: units.list(), thrown, outside: outside.length };
}

/** 计划里的单元按索引 units 的声明序列出——它就是执行序（makeUnits 按套件调用序执行，#static 的条目在最前）。
 *  索引显式传：计划对象不带索引——调用点给（守卫 ui_verify_plans_do_not_carry_the_index 钉着 run.cjs 里没有对它的属性读取）。 */
function plannedIds(plan, ix) {
  return ix.units.filter((u) => plan.run.has(u.id)).map((u) => u.id);
}

/** 筛选那一行（跑批与 --list 同一句式）：选中的根、带上的前置有几个（整台的台内场景算台的一部分，不算前置）、其中整台几个；
 *  单元按执行序列。索引与 plannedIds 同一个契约：显式传。 */
function planLine(p, ix) {
  const kids = ix.units.filter((u) => p.whole.has(u.parent)).map((u) => u.id);
  const carried = [...p.run].filter((id) => !p.roots.includes(id) && !kids.includes(id)).length;
  const whole = p.whole.size ? `，其中整台 ${p.whole.size} 个` : "";
  const paren = carried ? `（含前置 ${carried} 个${whole}）` : whole ? `（整台 ${p.whole.size} 个）` : "";
  return `选中 ${p.roots.length} 个单元、${p.exact.length} 条断言 → 执行 ${p.run.size} 个单元${paren}：${plannedIds(p, ix).join(" ")}`;
}

/** 实际要跑的交付形态序列：both 展开成 dev + shipped；非 darwin 平台去掉 shipped（替身依赖 macOS
 *  的 sandbox-exec）；单值形态不展开（shipped 同样只在 darwin 上留）。 */
function planForms(form, platform) {
  const forms = form === "both" ? ["dev", "shipped"] : [form];
  if (platform !== "darwin") {
    const i = forms.indexOf("shipped");
    if (i >= 0) forms.splice(i, 1);
  }
  return forms;
}

/** 选中却没跑到的条目：exact 里没出现在 ran 的断言名在前、regexes 里一条都没有断言名匹配的正则在后
 *  （次序同整份收集时：先精确名、后正则）。 */
function missingOf(p, ran) {
  const out = [];
  for (const n of p.exact) if (!ran.includes(n)) out.push(n);
  for (const { re, rx } of p.regexes) {
    if (!ran.some((n) => rx.test(n))) out.push(`--only ${re}（匹配的断言一条都没跑到）`);
  }
  return out;
}

/** 汇总退出码：有失败项 → EXIT_FAIL；断言名重复或选中却没跑到 → EXIT_ERROR；否则 EXIT_OK。失败优先于另两段。 */
function verdict({ failed, missing, dupNames }) {
  if (failed.length) return EXIT_FAIL;
  if (dupNames.length || missing.length) return EXIT_ERROR;
  return EXIT_OK;
}

/** --list：按索引列单元与断言名；带了筛选就标出命中与执行计划。 */
function printIndex(ix, opt, file) {
  const picked = hasSelection(opt) ? resolve(ix, opt, ix.suite) : null;
  console.log(
    `\n== 索引：${file}（写于 ${new Date(ix.generatedAt).toLocaleString("zh-CN", { hour12: false })}；` +
      `源文件指纹相符；那次全量${ix.allPass ? "全绿" : "有红"}）==`,
  );
  if (picked) console.log(`== 筛选：${planLine(picked, ix)} ==`);
  for (const u of ix.units) {
    const names = ix.names.filter((_, i) => ix.owner[i] === u.id);
    const mark = !picked ? "" : picked.whole.has(u.id) ? " → 整台" : picked.run.has(u.id) ? " → 执行" : "（跳过）";
    const pad = u.parent ? "      " : "    ";
    const parts = [`断言 ${names.length} 条`];
    if (u.kind === "stage") parts.push(`前置段 ${seconds(u.ms)} 秒`, `含台内场景 ${seconds(u.total)} 秒`);
    else if (u.ms !== null) parts.push(`上次 ${seconds(u.ms)} 秒`);
    console.log(`[${u.kind}] ${u.id}（${parts.join("，")}；前置 ${u.needs.length ? u.needs.join("、") : "无"}）${mark}`);
    for (const n of names) console.log(`${pad}${picked && picked.exact.includes(n) ? "*" : " "}${n}`);
  }
  if (!ix.units.length) console.log("（这个套件还没有声明场景 / 台）");
}

async function main() {
  const opt = parseArgs(process.argv.slice(2));
  const root = opt.root || process.cwd();
  const staticDir = path.join(root, "crates", "lingtai-server", "static");
  if (!fs.existsSync(staticDir)) usageExit(`不在仓库内运行：找不到 ${staticDir}`);

  const listOnly = opt.list;
  if (!listOnly && Number.parseInt(process.versions.node, 10) < 18) {
    skip(`需要 Node ≥ 18（用到内置 fetch），当前 ${process.versions.node}`);
  }
  let chromium;
  if (!listOnly) {
    try {
      ({ chromium } = require("playwright-core"));
    } catch {
      skip(
        "未找到 playwright-core。安装：\n" +
          '  npm i -g playwright-core && node "$(npm root -g)/playwright-core/cli.js" install chromium\n' +
          "装在别处时用环境变量 PLAYWRIGHT_NODE_PATH 指向它所在的 node_modules。",
      );
    }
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
  if (!listOnly && !fs.existsSync(bin)) {
    skip(`找不到二进制 ${bin}——加 --build 现场构建，或用 --bin 指定`);
  }
  // all = 磁盘上的全部套件（漏登记会静默少跑——static_ui 守卫逐个对账）
  const suites = opt.suite === "all" ? ["pages", "oauth", "console"] : [opt.suite];
  if (listOnly) {
    for (const suite of suites) printIndex(loadIndex(root, suite), opt, indexPath(root, suite));
    process.exit(EXIT_OK);
  }
  if (suites.includes("pages") && spawnSync("sqlite3", ["--version"]).status !== 0) {
    skip("页面套件要用 sqlite3 命令直插实体图数据——请先安装 sqlite3");
  }

  // 筛选与隔离自检先解析再起浏览器：索引缺失 / 过期、id / 全名 / 正则对不上都以退出码 2 收，不留浏览器进程、不建工作目录
  const filtered = !opt.audit && hasSelection(opt);
  const indexes = {};
  if (filtered || opt.audit) {
    for (const suite of suites) indexes[suite] = loadIndex(root, suite);
  }
  const plans = {};
  if (filtered) {
    for (const suite of suites) plans[suite] = resolve(indexes[suite], opt, suite);
  } else if (opt.audit) {
    for (const id of opt.scene) {
      if (!suites.some((s) => indexes[s].units.some((u) => u.id === id))) {
        throw new UsageError(`--audit --scene ${id}：选中的套件的索引里都没有这个单元`);
      }
    }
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

  const forms = planForms(opt.form, process.platform);
  if (["both", "shipped"].includes(opt.form) && !forms.includes("shipped")) {
    console.log("== 提示：发布形态替身依赖 macOS sandbox-exec，本平台只跑源码树形态 ==");
  }

  const work = fs.mkdtempSync(path.join(os.tmpdir(), "lingtai-ui-verify-"));
  workDir = work;
  console.log(`工作目录：${work}`);
  const results = [];
  const missing = []; // 选中却没跑到的断言名（或没命中的正则）
  const dupNames = []; // 重名的断言（有这样的套件不写索引）
  let auditN = 0;
  let auditBad = 0;
  /** 跑批器自己的门（沙箱自检）：不归任何单元。 */
  const record = (name, ok, detail = "") => {
    results.push({ name, ok });
    console.log(`${ok ? "PASS" : "FAIL"}  ${name}${detail ? "  — " + detail : ""}`);
  };

  let sandboxInfo = null;
  try {
    for (const form of forms) {
      if (form === "shipped") {
        sandboxInfo = makeSandbox(work, staticDir);
        console.log(`\n== [${FORM_LABEL[form]}] 沙箱自检 ==`);
        record(
          "发布形态替身：沙箱确实屏蔽了源码树 static/",
          sandboxInfo.effective,
          sandboxInfo.probeErr,
        );
        if (!sandboxInfo.effective) {
          throw new Error("沙箱未生效——「发布形态」会静默退化成源码树形态，中止");
        }
      }
      for (const suite of suites) {
        const head = `== [${FORM_LABEL[form]}] ${SUITE_LABEL[suite]} ==`;
        console.log(plans[suite] ? `\n== 筛选：${planLine(plans[suite], indexes[suite])} ==\n${head}` : `\n${head}`);
        const common = { browser, chromium, bin, work, form, suite, staticDir, sandboxInfo };
        if (opt.audit) {
          // 隔离自检：逐个单元按「只选它」算计划，另起 serve 从建数据跑一遍，与索引里的断言名序列逐位比
          const ix = indexes[suite];
          const targets = ix.units.filter((u) => !opt.scene.length || opt.scene.includes(u.id));
          if (!targets.length) console.log("== 这个套件里没有要查的单元 ==");
          for (const u of targets) {
            const plan = makePlanner(ix)([u.id]);
            console.log(`\n-- 审计 ${u.id}：计划 ${plannedIds(plan, ix).join(" ")} --`);
            const t0 = Date.now();
            const run = await runSuite({ ...common, filter: plan, tag: `audit-${form}-${suite}-${u.id}`, quiet: true });
            const expect = ix.names.filter((_, i) => plan.run.has(ix.owner[i]));
            const actual = run.results.map((r) => r.name);
            const red = run.results.filter((r) => !r.ok).map((r) => r.name);
            const lack = expect.filter((n) => !actual.includes(n));
            const extra = actual.filter((n) => !expect.includes(n));
            const order = !lack.length && !extra.length && expect.some((n, i) => n !== actual[i]);
            auditN += 1;
            const wall = seconds(Date.now() - t0);
            if (!lack.length && !extra.length && !order && !red.length) {
              console.log(`== 审计 ${u.id}：一致（断言 ${actual.length} 条，墙钟 ${wall} 秒）==`);
              continue;
            }
            auditBad += 1;
            console.log(
              `== 审计 ${u.id}：不一致（期望 ${expect.length} 条、实跑 ${actual.length} 条；` +
                `缺 ${lack.length}、多 ${extra.length}${order ? "、次序不同" : ""}、红 ${red.length}）==`,
            );
            for (const [what, arr] of [["缺", lack], ["多", extra], ["红", red]]) {
              for (const n of arr.slice(0, 6)) console.log(`   ${what}：${n}`);
            }
          }
          continue;
        }
        const t0 = Date.now();
        const run = await runSuite({ ...common, filter: plans[suite] ?? null });
        for (const r of run.results) results.push({ suite, ...r });
        // 逐套件读数——不带筛选的全量趟也打：断言数、红数、起跑时刻、墙钟，另列最慢的三个单元（total 含台内场景）
        const slow = run.units
          .filter((u) => u.total > 0)
          .sort((a, b) => b.total - a.total)
          .slice(0, 3)
          .map((u) => `${u.id} ${seconds(u.total)} 秒`);
        console.log(
          `== [${FORM_LABEL[form]}] ${SUITE_LABEL[suite]}读数：断言 ${run.results.length} 条、红 ${run.results.filter((r) => !r.ok).length} 条，` +
            `起 ${new Date(t0).toLocaleTimeString("zh-CN", { hour12: false })}，墙钟 ${seconds(Date.now() - t0)} 秒` +
            (slow.length ? `；最慢 ${slow.join("、")}` : "") +
            " ==",
        );
        if (plans[suite]) {
          const p = plans[suite];
          const ran = run.results.map((r) => r.name);
          missing.push(...missingOf(p, ran));
          // 过滤后的用时列表为空时省掉整段（只选 #static 一类时就是这样），不留空尾巴
          const timed = run.units.filter((u) => u.ms > 0).map((u) => `${u.id} ${seconds(u.ms)} 秒`);
          console.log(
            `== 筛选读数：实跑断言 ${ran.length} 条，墙钟 ${seconds(Date.now() - t0)} 秒` +
              (timed.length ? `；单元用时 ${timed.join("、")}` : "") +
              ` ==`,
          );
        } else if (keepsIndex(run)) {
          const ix = writeIndex(root, suite, run);
          if (ix.dup.length) {
            dupNames.push(...ix.dup);
            console.log(`== 索引没有写：${ix.file}——这个套件里有重名断言 ${ix.dup.length} 条：${ix.dup.slice(0, 3).join(" | ")} ==`);
          } else {
            console.log(`== 索引已更新：${ix.file} ==`);
          }
        } else if (!run.units.length) {
          console.log("== 提示：这个套件还没有声明场景 / 台——--scene / --only 选不中它 ==");
        }
      }
    }
  } finally {
    await browser.close();
  }

  if (opt.audit) {
    console.log(`\n== 审计合计：${auditN} 个单元，一致 ${auditN - auditBad}、不一致 ${auditBad} ==`);
    if (auditBad) {
      console.log(`工作目录保留：${work}`);
      process.exit(EXIT_FAIL);
    }
    if (opt.keep) {
      console.log(`工作目录已保留：${work}`);
    } else {
      fs.rmSync(work, { recursive: true, force: true });
    }
    process.exit(EXIT_OK);
  }

  const failed = results.filter((r) => !r.ok);
  const skipped = ["both", "shipped"].includes(opt.form) && !forms.includes("shipped");
  if (skipped) console.log("\n提示：发布形态替身未跑（非 macOS）。");
  console.log(`\n== ${results.length - failed.length}/${results.length} passed ==`);
  const code = verdict({ failed, missing, dupNames });
  if (missing.length) {
    console.log("选中却没跑到（套件在那条断言之前中止了，或单元声明与索引对不上）：");
    for (const m of missing) console.log(`  - ${m}`);
  }
  if (failed.length) {
    console.log(`失败项（工作目录保留：${work}）：`);
    for (const f of failed) console.log(`  - ${f.name}`);
    process.exit(code);
  }
  if (dupNames.length) {
    const uniq = dupNames.filter((n, i) => dupNames.indexOf(n) === i);
    console.log(`== 断言名重复 ${uniq.length} 条（索引没有写、按名选不了）：${uniq.slice(0, 8).join(" | ")} ==`);
    console.log(`工作目录保留：${work}`);
    process.exit(code);
  }
  if (missing.length) {
    console.log(`工作目录保留：${work}`);
    process.exit(code);
  }
  if (opt.keep) {
    console.log(`工作目录已保留：${work}`);
  } else {
    fs.rmSync(work, { recursive: true, force: true });
  }
  process.exit(code);
}

if (require.main === module) {
  main().catch((e) => {
    if (e instanceof UsageError) {
      console.error(`${e.message}\n\n${USAGE}`);
      process.exit(EXIT_ERROR);
    }
    console.error(`脚本自身异常：${e && e.stack || e}`);
    // 工作目录已建起来（异常在起浏览器之后）就一律保留并打指针——与失败退出的各分支同一待遇
    if (workDir) console.error(`工作目录保留：${workDir}`);
    process.exit(EXIT_ERROR);
  });
}

/** 供 run.test.cjs 与后续仪器 require 的导出面：常量、用法错与纯调度函数（起浏览器 / serve 的流程级不导出）。
 *  require 时不读 process.argv、不打印、不退出。 */
module.exports = {
  EXIT_OK,
  EXIT_FAIL,
  EXIT_ERROR,
  EXIT_SKIP,
  UsageError,
  STATIC_UNIT,
  isAbortErrorText,
  requestFailureLine,
  hasSelection,
  parseArgs,
  indexPath,
  sourcePrints,
  loadIndex,
  writeIndex,
  makeUnits,
  makePlanner,
  near,
  onlyRegex,
  resolve,
  plannedIds,
  planLine,
  planForms,
  judgeRun,
  keepsIndex,
  missingOf,
  verdict,
};
