#!/usr/bin/env node
// run.cjs（ui-verify 跑批器）的常设自检：零依赖（只用 node: 内置模块）、不起浏览器、
// 不读仓库的索引、不写仓库目录——夹具索引在进程内组装，黑盒趟落在系统临时目录下的
// 临时根里。入口是 cargo 守卫（static_ui.rs）或手工 `node scripts/ui-verify/run.test.cjs`；
// 输出与 run.cjs 同款（每条断言一行 PASS/FAIL、末行 == n/n passed ==），退出码
// 0 全绿 / 1 有红 / 2 自检自身异常。
//
// 先 chdir 进临时目录再 require run.cjs：缺 require.main 守卫时 main 会在 require 时
// 跑起来——临时目录里没有仓库，以「不在仓库内运行」的用法错退出，起不了浏览器。
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { spawnSync } = require("node:child_process");

const RUN = path.join(__dirname, "run.cjs");
/** 夹具索引的断言名与归属（次序即索引里的次序）——名字与真实套件无关，只求覆盖 #static / 台 / 台内场景三种归属。 */
const FIX_NAMES = [
  "静态资产全部可达且与源码树字节一致",
  "壳页全部可达、zh 形态与源码树字节一致",
  "列表首屏可达",
  "畸形输入被拒",
  "/app/audit 审核页可达",
  "切回标签页重验",
  "OAuth 回调可达",
];
const FIX_OWNER = ["#static", "#static", "list-load", "probe-malformed", "shell-return", "shell-return", "list-load"];
/** 自检自身异常（退出码 2）时保留下来的临时目录：提到模块作用域，main 外面的 catch 才够得着打指针。 */
let kept = null;

async function main() {
  const was = process.cwd();
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "lingtai-ui-selftest-"));
  kept = tmp;
  process.chdir(tmp);
  const mod = require("./run.cjs");

  /** 失败读数的展示：JSON 优先，展不开的退 String。 */
  const show = (v) => {
    try {
      const s = JSON.stringify(v);
      return s === undefined ? String(v) : s;
    } catch {
      return String(v);
    }
  };
  /** 原始值比对（Object.is——区分 0 与 -0、认 NaN）。 */
  const eq = (got, want, what) => {
    if (!Object.is(got, want)) throw new Error(`${what}：期望 ${show(want)}，实际 ${show(got)}`);
  };
  /** 逐项比对（数组 / 纯对象，按 JSON 序）。 */
  const same = (got, want, what) => {
    if (JSON.stringify(got) !== JSON.stringify(want)) throw new Error(`${what}：期望 ${show(want)}，实际 ${show(got)}`);
  };
  /** 条件成立，否则带说明红。 */
  const ok = (v, what) => {
    if (!v) throw new Error(what || "条件不成立");
  };
  /** 断言体里统一用：回 UsageError 的 message，抛了别的 / 没抛都算这条断言红。 */
  const usageThrow = (fn) => {
    try {
      fn();
    } catch (e) {
      if (e instanceof mod.UsageError) return e.message;
      throw new Error(`抛的不是 UsageError：${e && e.message}`);
    }
    throw new Error("没有抛 UsageError");
  };

  /** 夹具索引的 units：#static 在最前（writeIndex 的次序契约），台带台内场景。 */
  const fixtureUnits = () => [
    { id: "#static", kind: "scene", parent: null, needs: [], ms: null, total: null },
    { id: "list-load", kind: "stage", parent: null, needs: [], ms: 3, total: 9 },
    { id: "probe-malformed", kind: "scene", parent: "list-load", needs: [], ms: 2, total: 2 },
    { id: "shell-return", kind: "scene", parent: "list-load", needs: ["probe-malformed"], ms: 2, total: 2 },
  ];
  /** writeIndex 的 run 形参形态：units 不带 #static——它由 owner 里的归属触发、writeIndex 补到最前。 */
  const fixtureRun = () => ({
    units: fixtureUnits().filter((u) => u.id !== "#static"),
    results: FIX_NAMES.map((name, i) => ({ name, ok: name !== "畸形输入被拒", unit: FIX_OWNER[i] })),
  });
  /** 夹具索引（loadIndex / makePlanner / resolve 的入参）：指纹取当前源文件的，loadIndex 才认。 */
  const fixtureIndex = () => ({
    suite: "pages",
    generatedAt: "2026-12-29T00:00:00.000Z",
    sources: mod.sourcePrints("pages"),
    allPass: false,
    units: fixtureUnits(),
    names: [...FIX_NAMES],
    owner: [...FIX_OWNER],
  });
  /** 临时根（自检自己的目录下按标签各起一个，互不共用）。 */
  const root = (tag) => {
    const p = path.join(tmp, tag);
    fs.mkdirSync(p, { recursive: true });
    return p;
  };
  /** 往临时根写索引文件（原文落盘，不经 JSON.stringify——坏 JSON 的用例也要走这里）。 */
  const writeIxText = (p, text) => {
    fs.mkdirSync(path.dirname(mod.indexPath(p, "pages")), { recursive: true });
    fs.writeFileSync(mod.indexPath(p, "pages"), text);
  };
  /** 夹具索引按 writeIndex 的落盘形态（JSON、1 空格缩进、末尾换行）写进临时根。 */
  const writeIx = (p, ix) => writeIxText(p, JSON.stringify(ix, null, 1) + "\n");
  /** 断言名清单文件（--only-file 的入参）：临时目录里、绝对路径。 */
  const listFile = (name, text) => {
    const p = path.join(tmp, name);
    fs.writeFileSync(p, text);
    return p;
  };
  /** resolve 的 opt 形参：只给 resolve 读的四份筛选键。 */
  const sel = (o) => ({ scene: [], only: [], onlyFile: [], ignoreCase: false, ...o });
  /** 黑盒趟的临时根：static/js 空目录过「在仓库内运行」与语法门，索引由 writeIndex 写出（指纹与当前源文件相符）。 */
  const cliRoot = (tag) => {
    const p = root(tag);
    fs.mkdirSync(path.join(p, "crates", "lingtai-server", "static", "js"), { recursive: true });
    const r = mod.writeIndex(p, "pages", fixtureRun());
    if (r.dup.length) throw new Error(`夹具索引写出去了重名：${r.dup.join(" | ")}`);
    return p;
  };
  /** 黑盒起 node run.cjs（环境原样继承；--root 点名临时根，不读仓库）。失败分成因报：起不来 / 超时 / 被信号终止。 */
  const cli = (p, args) => {
    const r = spawnSync(process.execPath, [RUN, "--root", p, ...args], { encoding: "utf8", timeout: 120000 });
    if (r.error) {
      if (r.error.code === "ETIMEDOUT") throw new Error(`子进程超时（上限 120000 毫秒）：${r.error.message}`);
      throw new Error(`子进程起不来：${r.error.message}`);
    }
    if (r.signal && r.status === null) throw new Error(`子进程被信号终止：${r.signal}`);
    return { code: r.status, out: r.stdout || "", err: r.stderr || "" };
  };

  // 断言名是契约（次序按规格表）；一条断言体里抛的错只红这一条，后面的照跑
  const assertions = [
    ["exports：跑批器导出纯调度函数、被 require 时不跑 main", () => {
      for (const k of ["EXIT_OK", "EXIT_FAIL", "EXIT_ERROR", "EXIT_SKIP", "UsageError", "STATIC_UNIT", "isAbortErrorText", "requestFailureLine", "hasSelection", "parseArgs", "indexPath", "sourcePrints", "loadIndex", "writeIndex", "makeUnits", "makePlanner", "near", "onlyRegex", "resolve", "plannedIds", "planLine", "planForms", "judgeRun", "keepsIndex", "missingOf", "verdict"]) {
        const t = typeof mod[k];
        if (t !== "function" && t !== "number" && t !== "string") throw new Error(`${k} 不在导出里（typeof ${t}）`);
      }
    }],
    ["requestFailureLine：预期中止白名单——登记了的路径 + 中止类 errorText 不入报错袋（null）；没登记的照旧入；登记了但 errorText 不是中止类照旧入；按 pathname 认（带查询串的 URL 也算登记了的）；空名单一律入", () => {
      const allow = new Set(["/api/memories"]);
      ok(mod.isAbortErrorText("net::ERR_ABORTED") && !mod.isAbortErrorText("net::ERR_CONNECTION_REFUSED") && !mod.isAbortErrorText(""), "中止类的 errorText 只有 net::ERR_ABORTED");
      eq(mod.requestFailureLine(allow, "http://127.0.0.1:1/api/memories?limit=21&offset=0", "net::ERR_ABORTED"), null, "登记了的中止不入袋");
      eq(mod.requestFailureLine(allow, "http://127.0.0.1:1/api/memories", "net::ERR_ABORTED"), null, "登记了的路径不带查询串也不入袋");
      eq(mod.requestFailureLine(allow, "http://127.0.0.1:1/api/memories/01A", "net::ERR_ABORTED"), "reqfail /api/memories/01A net::ERR_ABORTED", "登记是整个 pathname 相等——前缀相同不算");
      eq(mod.requestFailureLine(allow, "http://127.0.0.1:1/api/other", "net::ERR_ABORTED"), "reqfail /api/other net::ERR_ABORTED", "没登记的中止照旧入袋");
      eq(mod.requestFailureLine(allow, "http://127.0.0.1:1/api/memories", "net::ERR_CONNECTION_REFUSED"), "reqfail /api/memories net::ERR_CONNECTION_REFUSED", "登记了但 errorText 不是中止类照旧入袋");
      eq(mod.requestFailureLine(allow, "http://127.0.0.1:1/api/memories", ""), "reqfail /api/memories ", "登记了但没有 errorText 照旧入袋");
      eq(mod.requestFailureLine(new Set(), "http://127.0.0.1:1/api/memories", "net::ERR_ABORTED"), "reqfail /api/memories net::ERR_ABORTED", "空名单");
    }],
    ["parseArgs：--list 与 --audit 同给是用法错", () => {
      eq(usageThrow(() => mod.parseArgs(["--list", "--audit"])), "--list 与 --audit 不能一起用", "message");
    }],
    ["parseArgs：--audit 叠 --only / --only-file 是用法错", () => {
      for (const extra of [["--only", "x"], ["--only-file", "f"]]) {
        eq(usageThrow(() => mod.parseArgs(["--audit", ...extra])), "--audit 只能叠加 --scene（按单元查，不按断言名）", `--audit 叠 ${extra[0]} 的 message`);
      }
    }],
    ["parseArgs：--ignore-case 没有 --only 时是用法错", () => {
      eq(usageThrow(() => mod.parseArgs(["--ignore-case"])), "--ignore-case 只作用于 --only 的正则——先给 --only", "message");
    }],
    ["parseArgs：未知参数、取值非法、缺参数值各是用法错", () => {
      eq(usageThrow(() => mod.parseArgs(["--nope"])), "未知参数 --nope", "--nope");
      eq(usageThrow(() => mod.parseArgs(["--form", "x"])), "--form 取值非法：x", "--form x");
      eq(usageThrow(() => mod.parseArgs(["--suite", "x"])), "--suite 取值非法：x", "--suite x");
      eq(usageThrow(() => mod.parseArgs(["--only"])), "--only 缺参数值", "--only 缺值");
    }],
    ["parseArgs：不给参数时三份筛选清单是空的、不带开关", () => {
      const o = mod.parseArgs([]);
      same(o.scene, [], "scene");
      same(o.only, [], "only");
      same(o.onlyFile, [], "onlyFile");
      eq(o.list, false, "list");
      eq(o.audit, false, "audit");
      eq(o.ignoreCase, false, "ignoreCase");
      eq(o.build, false, "build");
      eq(o.keep, false, "keep");
      eq(o.suite, "all", "suite");
      eq(o.root, null, "root");
      eq(o.form, process.platform === "darwin" ? "both" : "dev", "form（按平台算，不断言字面）");
    }],
    ["hasSelection：三份清单任一非空就算有筛选", () => {
      eq(mod.hasSelection({ scene: ["a"], only: [], onlyFile: [] }), true, "scene 非空");
      eq(mod.hasSelection({ scene: [], only: ["a"], onlyFile: [] }), true, "only 非空");
      eq(mod.hasSelection({ scene: [], only: [], onlyFile: ["a"] }), true, "onlyFile 非空");
      eq(mod.hasSelection({ scene: [], only: [], onlyFile: [] }), false, "全空");
    }],
    ["indexPath：索引在根下 target/ui-verify/ 里按套件名落文件", () => {
      const r = path.join(tmp, "any-root");
      eq(mod.indexPath(r, "pages"), path.join(r, "target", "ui-verify", "index-pages.json"), "indexPath");
    }],
    ["loadIndex：没有索引文件是用法错", () => {
      const m = usageThrow(() => mod.loadIndex(root("a8"), "pages"));
      ok(m.startsWith("没有 pages 套件的索引"), `message 该以「没有 pages 套件的索引」起头：${m}`);
      ok(m.includes("先不带筛选参数把这个套件跑一遍"), `message 该含指引：${m}`);
    }],
    ["loadIndex：索引不是合法的 JSON 是用法错", () => {
      const p = root("a9");
      writeIxText(p, "{ not json");
      ok(usageThrow(() => mod.loadIndex(p, "pages")).includes("索引不是合法的 JSON"), "message");
    }],
    ["loadIndex：索引的形不对是用法错", () => {
      const p = root("a10");
      writeIxText(p, '{"suite":"pages"}');
      ok(usageThrow(() => mod.loadIndex(p, "pages")).includes("索引的形不对"), "message");
    }],
    ["loadIndex：断言名重名的索引是用法错", () => {
      const p = root("a11");
      const ix = fixtureIndex();
      ix.names = [...FIX_NAMES, "列表首屏可达"];
      ix.owner = [...FIX_OWNER, "list-load"];
      writeIx(p, ix);
      ok(usageThrow(() => mod.loadIndex(p, "pages")).includes("断言名重复：列表首屏可达"), "message");
    }],
    ["loadIndex：套件文件在索引写下之后改过是过期", () => {
      const p = root("a12");
      const ix = fixtureIndex();
      ix.sources = { ...ix.sources, "run.cjs": "0".repeat(64) };
      writeIx(p, ix);
      ok(usageThrow(() => mod.loadIndex(p, "pages")).includes("索引过期：run.cjs 在索引写下之后改过"), "message");
    }],
    ["loadIndex：指纹相符的索引原样读回", () => {
      const p = root("a13");
      const fix = fixtureIndex();
      writeIx(p, fix);
      const ix = mod.loadIndex(p, "pages");
      same(ix.units, fix.units, "units");
      same(ix.names, fix.names, "names");
      same(ix.owner, fix.owner, "owner");
      same(ix.sources, mod.sourcePrints("pages"), "sources");
    }],
    ["writeIndex：#static 的条目在最前", () => {
      const p = root("a14");
      const withStatic = mod.writeIndex(p, "pages", fixtureRun());
      eq(withStatic.dup.length, 0, "夹具不该带重名");
      const ix1 = JSON.parse(fs.readFileSync(withStatic.file, "utf8"));
      eq(ix1.units[0].id, "#static", "有 #static 归属时 units[0]");
      const run = fixtureRun();
      run.results = run.results.filter((r) => r.unit !== "#static");
      const without = mod.writeIndex(p, "pages", run);
      const ix2 = JSON.parse(fs.readFileSync(without.file, "utf8"));
      ok(!ix2.units.some((u) => u.id === "#static"), "没有 #static 归属时不该出现在 units 里");
    }],
    ["writeIndex：断言名重名时不写", () => {
      const p = root("a15");
      const run = { units: [], results: ["a", "b", "a", "b"].map((n) => ({ name: n, ok: true, unit: "x" })) };
      const r = mod.writeIndex(p, "pages", run);
      eq(r.dup.length, 2, "dup 条数");
      ok(!fs.existsSync(r.file), "文件不该写出");
    }],
    ["writeIndex：写下的索引 loadIndex 读得回、指纹与条目次序不变", () => {
      const p = root("a16");
      const run = fixtureRun();
      mod.writeIndex(p, "pages", run);
      const ix = mod.loadIndex(p, "pages");
      eq(ix.units.map((u) => u.id).join(" "), "#static list-load probe-malformed shell-return", "units 的 id 次序");
      same(ix.names, FIX_NAMES, "names");
      same(ix.owner, FIX_OWNER, "owner");
      eq(ix.allPass, run.results.every((r) => r.ok), "allPass 与 results 的 ok 对得上");
    }],
    ["makeUnits：id 不合法、前置不是数组、id 重复、前置指向更晚的单元各是用法错", () => {
      ok(usageThrow(() => mod.makeUnits(null).scene("BAD_ID", [], async () => {})).includes("单元 id 只用小写字母、数字与连字符"), "id 不合法");
      ok(usageThrow(() => mod.makeUnits(null).scene("ok-id", "nope", async () => {})).includes("前置要写成数组"), "前置不是数组");
      const dup = mod.makeUnits(null);
      dup.scene("same-id", [], async () => {});
      ok(usageThrow(() => dup.scene("same-id", [], async () => {})).includes("单元 id 重复"), "id 重复");
      ok(usageThrow(() => mod.makeUnits(null).scene("later", ["earlier"], async () => {})).includes("没有在它之前声明"), "前置指向更晚的单元");
    }],
    ["makeUnits：计划外的单元跳过、台内场景随台整份带到、次序是调用序", async () => {
      const ran = [];
      const stageIn = [];
      const u1 = mod.makeUnits({ run: new Set(["list-load", "shell-return"]), whole: new Set() });
      await u1.stage("list-load", [], async (scene) => {
        ran.push("list-load");
        stageIn.push(u1.current().id);
        await scene("probe-malformed", [], async () => { ran.push("probe-malformed"); });
        await scene("shell-return", [], async () => { ran.push("shell-return"); });
      });
      eq(ran.join(" "), "list-load shell-return", "计划外的单元跳过");
      eq(stageIn.join(" "), "list-load", "台体内 current() 是台");
      eq(u1.current(), null, "出台后 current() 是 null");
      eq(u1.size, 3, "size（声明数不随筛选变）");
      const ran2 = [];
      const u2 = mod.makeUnits({ run: new Set(["list-load"]), whole: new Set(["list-load"]) });
      await u2.stage("list-load", [], async (scene) => {
        ran2.push("list-load");
        await scene("probe-malformed", [], async () => { ran2.push("probe-malformed"); });
        await scene("shell-return", [], async () => { ran2.push("shell-return"); });
      });
      eq(ran2.join(" "), "list-load probe-malformed shell-return", "台内场景随台整份带到");
      eq(u2.size, 3, "size");
    }],
    ["makePlanner：选台内场景带上它的台与前置、run 是插入序", () => {
      const ix = fixtureIndex();
      const p1 = mod.makePlanner(ix)(["shell-return"]);
      same([...p1.run], ["shell-return", "list-load", "probe-malformed"], "run（插入序）");
      eq(p1.whole.size, 0, "whole 空");
      same([...mod.makePlanner(ix)(["probe-malformed"]).run], ["probe-malformed", "list-load"], "只选 probe-malformed 的 run");
    }],
    ["makePlanner：选台是整台——whole 里有它、台内场景都进 run", () => {
      const p = mod.makePlanner(fixtureIndex())(["list-load"]);
      same([...p.whole], ["list-load"], "whole");
      same([...p.run], ["probe-malformed", "list-load", "shell-return"], "run");
    }],
    ["resolve：--scene 的 id 不在索引里、正则不合法、没有断言名匹配、断言名对不上各是用法错", () => {
      const ix = fixtureIndex();
      eq(usageThrow(() => mod.resolve(ix, sel({ scene: ["nope"] }), "pages")), "--scene nope：pages 套件的索引里没有这个单元", "--scene nope 的 message");
      ok(usageThrow(() => mod.resolve(ix, sel({ only: ["["] }), "pages")).includes("--only [：正则不合法"), "--only [ 的 message");
      eq(usageThrow(() => mod.resolve(ix, sel({ only: ["nope-xyz"] }), "pages")), "--only nope-xyz：pages 套件里没有断言名匹配", "--only nope-xyz 的 message");
      const near = listFile("near.list", "切回标签页重验X\n");
      eq(usageThrow(() => mod.resolve(ix, sel({ onlyFile: [near] }), "pages")), "断言名对不上：切回标签页重验X（名字最相近的几条：切回标签页重验）", "断言名对不上的 message");
    }],
    ["resolve：--only 以 / 起头的串是匹配这个路径片段的普通正则", () => {
      const ix = fixtureIndex();
      same(mod.resolve(ix, sel({ only: ["/app/audit"] }), "pages").exact, ["/app/audit 审核页可达"], "/app/audit 的命中");
      ok(usageThrow(() => mod.resolve(ix, sel({ only: ["/重验/i"] }), "pages")).includes("没有断言名匹配"), "/重验/i 不当带标志的写法读");
    }],
    ["resolve：--ignore-case 让 --only 不分大小写", () => {
      const ix = fixtureIndex();
      ok(usageThrow(() => mod.resolve(ix, sel({ only: ["oauth"] }), "pages")).includes("没有断言名匹配"), "开关关着时 oauth 没有匹配");
      same(mod.resolve(ix, sel({ only: ["oauth"], ignoreCase: true }), "pages").exact, ["OAuth 回调可达"], "开关开着");
    }],
    ["resolve：--only-file 逐行读全名，# 起头与空行不计，读不了、里面没有断言名都是用法错", () => {
      const ix = fixtureIndex();
      const f = listFile("names.list", "# 注释\n\n切回标签页重验\n");
      same(mod.resolve(ix, sel({ onlyFile: [f] }), "pages").exact, ["切回标签页重验"], "逐行读全名、注释与空行不计");
      ok(usageThrow(() => mod.resolve(ix, sel({ onlyFile: [path.join(tmp, "nope.list")] }), "pages")).includes("读不了"), "读不了的 message");
      const empty = listFile("empty.list", "# 只有注释\n\n");
      ok(usageThrow(() => mod.resolve(ix, sel({ onlyFile: [empty] }), "pages")).includes("里没有断言名"), "里面没有断言名的 message");
    }],
    ["resolve：计划不带索引、roots 与 exact 去重保序", () => {
      const ix = fixtureIndex();
      const f = listFile("dup.list", "切回标签页重验\n");
      const p = mod.resolve(ix, sel({ only: ["重验"], onlyFile: [f] }), "pages");
      same(Object.keys(p).sort(), ["exact", "regexes", "roots", "run", "whole"], "返回值的键");
      same(p.exact, ["切回标签页重验"], "exact 去重保序");
      same([...p.roots], ["shell-return"], "roots");
      eq(p.regexes.length, 1, "regexes 条数");
      eq(p.regexes[0].re, "重验", "regexes[0].re");
      ok(p.regexes[0].rx instanceof RegExp, "regexes[0].rx 是正则");
    }],
    ["plannedIds：按索引 units 的声明序列出——计划来自 makePlanner（审计循环的形态）", () => {
      const ix = fixtureIndex();
      eq(mod.plannedIds(mod.makePlanner(ix)(["shell-return"]), ix).join(" "), "list-load probe-malformed shell-return", "声明序");
    }],
    ["planLine：按执行序打，整台与前置的个数对得上", () => {
      const ix = fixtureIndex();
      const byOnly = mod.resolve(ix, sel({ only: ["重验"] }), "pages");
      eq(mod.planLine(byOnly, ix), "选中 1 个单元、1 条断言 → 执行 3 个单元（含前置 2 个）：list-load probe-malformed shell-return", "--only 重验 的计划行");
      const twoScenes = mod.resolve(ix, sel({ scene: ["#static", "list-load"] }), "pages");
      eq(mod.planLine(twoScenes, ix), "选中 2 个单元、0 条断言 → 执行 4 个单元（整台 1 个）：#static list-load probe-malformed shell-return", "--scene '#static' --scene list-load 的计划行");
      const staticOnly = mod.resolve(ix, sel({ scene: ["#static"] }), "pages");
      eq(mod.planLine(staticOnly, ix), "选中 1 个单元、0 条断言 → 执行 1 个单元：#static", "--scene '#static' 的计划行");
    }],
    ["planForms：both 在 darwin 上展开成 dev + shipped", () => {
      same(mod.planForms("both", "darwin"), ["dev", "shipped"], "读数");
    }],
    ["planForms：both 在非 darwin 上只剩 dev", () => {
      same(mod.planForms("both", "linux"), ["dev"], "读数");
    }],
    ["planForms：单值形态不展开——dev 原样，shipped 只在 darwin 上留", () => {
      same(mod.planForms("dev", "linux"), ["dev"], "dev @ linux");
      same(mod.planForms("dev", "darwin"), ["dev"], "dev @ darwin");
      same(mod.planForms("shipped", "darwin"), ["shipped"], "shipped @ darwin");
      // shipped 的剔除对任何含 shipped 的形态列表都做；提示行与末尾的 skipped 都按结果里有没有 shipped 判
      same(mod.planForms("shipped", "win32"), [], "shipped @ 非 darwin 被剔掉");
    }],
    ["judgeRun：抛错那条红算 thrown、场景外断言单列且抛错那条不算", () => {
      const thrownOnly = mod.judgeRun([{ name: "脚本执行未抛异常", ok: false, unit: null }]);
      eq(thrownOnly.thrown, true, "thrown");
      same(thrownOnly.outside, [], "outside 里没有抛错那条");
      const withOutside = mod.judgeRun([
        { name: "脚本执行未抛异常", ok: false, unit: null },
        { name: "畸形输入被拒", ok: true, unit: null },
      ]);
      eq(withOutside.thrown, true, "thrown");
      same(withOutside.outside, ["畸形输入被拒"], "outside 恰是那条的名字");
      const green = mod.judgeRun([
        { name: "脚本执行未抛异常", ok: true, unit: null },
        { name: "列表首屏可达", ok: true, unit: "list-load" },
      ]);
      eq(green.thrown, false, "thrown");
      same(green.outside, [], "outside");
    }],
    ["keepsIndex：声明过单元、没抛错、没有场景外断言三者齐备才写索引", () => {
      eq(mod.keepsIndex({ units: [{}], thrown: false, outside: 0 }), true, "三者齐备");
      eq(mod.keepsIndex({ units: [], thrown: false, outside: 0 }), false, "没声明单元");
      eq(mod.keepsIndex({ units: [{}], thrown: true, outside: 0 }), false, "抛过错");
      eq(mod.keepsIndex({ units: [{}], thrown: false, outside: 2 }), false, "outside 是 0 以外的数");
    }],
    ["missingOf：精确名没跑到逐条列出、正则一条都没匹配时报那条正则", () => {
      const p = { exact: ["切回标签页重验", "没跑到的那条"], regexes: [{ re: "nope-xyz", rx: mod.onlyRegex("nope-xyz") }] };
      same(mod.missingOf(p, ["切回标签页重验"]), ["没跑到的那条", "--only nope-xyz（匹配的断言一条都没跑到）"], "读数");
      const hit = { exact: [], regexes: [{ re: "重验", rx: mod.onlyRegex("重验") }] };
      same(mod.missingOf(hit, ["切回标签页重验"]), [], "正则匹配到了就不出现");
    }],
    ["missingOf：都跑到了是空", () => {
      const p = { exact: ["列表首屏可达", "切回标签页重验"], regexes: [{ re: "重验", rx: mod.onlyRegex("重验") }] };
      same(mod.missingOf(p, ["列表首屏可达", "切回标签页重验", "畸形输入被拒"]), [], "读数");
    }],
    ["verdict：有失败 1、重名或没跑到 2、其余 0", () => {
      eq(mod.verdict({ failed: ["x"], missing: [], dupNames: [] }), mod.EXIT_FAIL, "有失败");
      eq(mod.verdict({ failed: [], missing: ["x"], dupNames: [] }), mod.EXIT_ERROR, "选中却没跑到");
      eq(mod.verdict({ failed: [], missing: [], dupNames: ["x"] }), mod.EXIT_ERROR, "断言名重复");
      eq(mod.verdict({ failed: [], missing: [], dupNames: [] }), mod.EXIT_OK, "都空");
      eq(mod.verdict({ failed: ["x"], missing: ["y"], dupNames: ["z"] }), mod.EXIT_FAIL, "三者都非空");
    }],
    ["cli：--list 按索引列出单元与断言名、退出码 0", () => {
      const c = cli(cliRoot("b1"), ["--list", "--suite", "pages"]);
      eq(c.code, 0, `退出码（stderr 首行：${c.err.split("\n")[0]}）`);
      for (const want of ["== 索引：", "[stage] list-load（", "[scene] probe-malformed（", ...FIX_NAMES]) {
        ok(c.out.includes(want), `标准输出缺「${want}」`);
      }
      ok(!c.out.includes("工作目录"), "标准输出不该有工作目录行");
    }],
    ["cli：--list 叠 --scene 打筛选行（执行序）", () => {
      const c = cli(cliRoot("b2"), ["--list", "--suite", "pages", "--scene", "shell-return"]);
      eq(c.code, 0, `退出码（stderr 首行：${c.err.split("\n")[0]}）`);
      ok(c.out.includes("== 筛选：选中 1 个单元、0 条断言 → 执行 3 个单元（含前置 2 个）：list-load probe-malformed shell-return =="), "筛选行");
    }],
    ["cli：--list --audit 是用法错——退出码 2、带用法", () => {
      // parseArgs 就抛、根没被读，空目录即可
      const c = cli(root("b3"), ["--list", "--audit"]);
      eq(c.code, 2, `退出码（stderr 首行：${c.err.split("\n")[0]}）`);
      ok(c.err.includes("--list 与 --audit 不能一起用"), "标准错误的 message");
      ok(c.err.includes("用法：scripts/ui-verify.sh [--form dev|shipped|both]"), "标准错误带用法");
    }],
    ["cli：--ignore-case 没有 --only 是用法错——退出码 2", () => {
      const c = cli(cliRoot("b4"), ["--list", "--suite", "pages", "--ignore-case"]);
      eq(c.code, 2, `退出码（stderr 首行：${c.err.split("\n")[0]}）`);
      ok(c.err.includes("--ignore-case 只作用于 --only 的正则"), "标准错误的 message");
    }],
    ["cli：根下没有 static 目录——退出码 2 并点名", () => {
      const c = cli(root("b5"), ["--list", "--suite", "pages"]);
      eq(c.code, 2, `退出码（stderr 首行：${c.err.split("\n")[0]}）`);
      ok(c.err.includes("不在仓库内运行"), "标准错误点名");
    }],
    ["cli：索引不是合法的 JSON——退出码 2、带用法", () => {
      const p = cliRoot("b6");
      writeIxText(p, "{ not json");
      const c = cli(p, ["--list", "--suite", "pages"]);
      eq(c.code, 2, `退出码（stderr 首行：${c.err.split("\n")[0]}）`);
      ok(c.err.includes("索引不是合法的 JSON"), "标准错误的 message");
      ok(!c.out.includes("工作目录"), "标准输出不该有工作目录行");
    }],
  ];

  const results = [];
  /** 记一条断言的读数，并按 run.cjs 的同款行（PASS/FAIL + 两空格 + 读数）打印。 */
  const record = (name, pass, detail = "") => {
    results.push({ name, ok: pass });
    console.log(`${pass ? "PASS" : "FAIL"}  ${name}${detail ? "  — " + detail : ""}`);
  };
  for (const [name, fn] of assertions) {
    try {
      await fn();
      record(name, true);
    } catch (e) {
      record(name, false, String(e && e.message || e).split("\n")[0].slice(0, 300));
    }
  }
  const failed = results.filter((r) => !r.ok).length;
  // 不调 process.exit：经管道捕获时它不等标准输出写完，而末行是 cargo 守卫要解析的契约；
  // 这里没有挂事件循环的东西（子进程都是 spawnSync、没有定时器），设好退出码自然结束
  if (failed) {
    console.log(`临时目录保留：${tmp}`);
    console.log(`== ${results.length - failed}/${results.length} passed ==`);
    process.exitCode = 1;
    return;
  }
  process.chdir(was);
  fs.rmSync(tmp, { recursive: true, force: true });
  console.log(`== ${results.length}/${results.length} passed ==`);
  process.exitCode = 0;
}

main().catch((e) => {
  console.error(`自检自身异常：${e && e.stack || e}`);
  if (kept) console.error(`临时目录保留：${kept}`);
  process.exitCode = 2;
});
