# 批 N 二十六级：列表页接共用加载助手——首次加载失败的空态、重取留旧行；助手收尾（重取期间的键盘可达、bfcache 恢复后重验、转圈定位）

> 状态：进行中（2026-12-25 开工；分支 `list-pages-load`，基线 main `5b0624d7`——批 N 二十五级的合并点收口；三个任务：T0 两份套件的同形夹具收进 harness → T1 十三个列表页接共用加载助手 → T2 加载助手收尾）
> 主题：十三个列表页模块的加载函数同形——`state.loading = true; render();` 之后经动作包装 `guard` 取数、直接写 `state`，收尾一行兜底复位。于是首次加载失败时横幅挂着、骨架常转（没有失败空态，403 与 5xx 不分）；动作之后的重读闪成骨架、失败后骨架留在屏上（旧内容回不来）；两次重读并发时各自写 `state`；行读答 401 时已在跳登录、页面却挂着「未登录」的横幅。本批把这十三页接到批 N 二十四 / 二十五级定型的助手 `load` 上，同批定型 `emptyState` 的签名与第三个键「无权查看」、`loadError: null` 的显式声明，并把上一批规格 §七-10 … 13 一并做掉：重取期间页面主体置 `inert`、bfcache 恢复后页面重验、转圈随视口居中与遮罩的光标、两份套件的同形夹具收进 harness。只动前端、验证脚本与文档。
> 来源：批 N 二十五级规格 `docs/specs/2026-12-24-shared-load-reload.md` §七-1（并入批 N 二十四级规格 `docs/specs/2026-12-24-detail-pages-first-load.md` 的 Ruling R-24-5 / R-24-6 与 §七-1、§七-2）与 §七-10 … 13——仓库主人在那一批的合并确认点选了「合并然后继续」，选项说明写明「接着做下一批：13 个列表页模块接共用加载助手（带上本批规格 §七-10 … 13）」。

## 一、问题与事实

行号取自基线 `5b0624d7` 的源码（2026-12-25 逐处读过；盘点清单一份在批次控制目录，引文逐条对回源文件）。

1. **十三个列表页模块的加载函数同形**：`async function reload()`（`search.js` 叫 `run()`）都是 `state.loading = true; render();` → `await guard(async () => { 取数; state.xxx = …; state.loading = false; render(); })` → `if (state.loading) state.loading = false;`。十三处的范围：`acl.js:28-54`、`audit.js:87-103`、`entities.js:21-35`、`handoffs.js:23-35`、`memories.js:77-109`、`profile.js:20-46`、`review.js:48-62`、`search.js:44-63`、`stats.js:43-66`、`system.js:156-172`、`transcripts.js:33-54`、`users.js:17-26`、`webhooks.js:23-34`。
2. **兜底复位行之后没有 `render()`**：十三处的 `if (state.loading) state.loading = false;` 的下一行都是函数结尾的 `}`。所以失败之后的画面是：首次加载 = 骨架常转 + 顶部横幅；动作 / 翻页 / 改筛选之后的重读 = 旧内容先被骨架冲掉，失败后骨架留在屏上。
3. **渲染的三种形态**：十页是 `$("page-body").innerHTML = state.loading ? 骨架 : 内容`（`acl.js:61`、`audit.js:149`、`entities.js:217`、`handoffs.js:79`、`memories.js:275`、`review.js:241`、`system.js:148`、`transcripts.js:108`、`users.js:61`、`webhooks.js:72`），三元之后的绑定代码对「工具栏不在」要么判空、要么遍历空集——只有 `audit.js:177` 另有一行 `if (state.loading) return; // 骨架态没有工具栏可绑`，因为紧跟着的 `$("audit-domain").onchange`（`:180`）没有判空；`profile.js:57` 与 `stats.js:170` 是 `if (state.loading || !state.profile|data)` 画整页骨架；`search.js:101` 只把结果区换成骨架，搜索框常在。
4. **取数回调里直接写 `state` 的特例**：`audit.js` 的 `fetchPage()`（`:69-85`）写 `state.audited / total / hits` 并调 `syncGroups()`（`:63-67`，写 `state.groups`），`reload()` 在 `:95-98` 把越界的 offset 回 0 重查、`:89` 置模块级 `expanded = null`；`review.js` 的 `loadSeg()`（`:65-69`）写 `state[key].hasMore / rows`；`memories.js:94-98` 的空页回退写 `state.offset`；`stats.js:55-61` 先写 `state.runs` 再判主面（主面被拒就抛），`:58-59` 置模块级 `expandedRun = null; runDetail.clear()`。
5. **不走整页加载的局部取数**（本批不动）：`review.js` 的 `turn()`（`:72-79`，单段翻页——自己的 `guard`，失败横幅、行不动）与 `entities.js` 的 `toggleDetail`（`:37-53`，行展开——自己的错误面）。
6. **`profile.js` 的身份门在取数之前**（`:23-34`）：先画骨架，再等 `selfFace` 的结论——`"gone"` 跳 `/login`、`"off"` 出说明态（`state.authOff`），其余才取数。
7. **`search.js` 的 `run()`**：空 `q` 早退（`:46`）；`state.searched = true; syncUrl(); render();`（`:48-50`）之后取数；首屏 `:173-178`——URL 带 `q` 就 `run()`，否则渲染提示并补范围建议。
8. **`stats.js` 的并行形态被守卫钉着**：`Promise.allSettled([…])`（`:49-54`，runs 段失败只隐去本段）——源码标记守卫 `m116_dream_runs_ui_markers`（`crates/lingtai-server/tests/static_ui.rs:818-828`）钉着字面 `Promise.allSettled`（`:825`）。
9. **没有一页用助手**：十三个模块都只从 `init()` 的返回对象解构 `{ guard }`（`profile.js:17` 是 `{ guard, selfFace }`），没有一处 import 或调用 `load` / `emptyState`。`guard`（`static/js/common.js:591-600`）对任何抛出的错都 `banner(e.message)`——行读答 401 时列表页在跳登录的同时挂上「未登录（跳转登录页）」的横幅（四个详情页这一处已由批 N 二十五级改掉）。
10. **`emptyState` 的现签名与守卫**：`common.js:133-137` 的 `emptyState(err, notFound, loadFail)`——没有错误对象或 404 说「未找到」，其余（含 403）说「加载失败」；源码标记守卫 `a_failed_first_load_renders_an_empty_state_instead_of_the_skeleton`（`static_ui.rs:2342`）钉着签名与判据（`:2360-2364`）和四个详情页的调用行 `emptyState(state.loadError, t("x.notfound"), t("common.loadfail"))`（`:2393-2398`）。通用键 `common.loadfail` 在 `static/js/i18n.js:67` / `:1121`。
11. **`loadError: null` 的显式声明只有记忆详情页有**（`memory-detail.js:11`）：三个姊妹页（`transcript-detail.js:7`、`handoff-detail.js:7`、`user-detail.js:8`）与十三个列表页的 `state` 都没有——键由助手动态加上。
12. **既有测试**：没有守卫钉「兜底复位行各恰一处」；页面套件 E 段（`scripts/ui-verify/suite-pages.cjs:2978-3015`）是列表页唯一的加载回归，等待条件 = `#page-body` 有子节点且没有 `.lt-spinmask`（失败空态同样满足，分不出「加载失败」与「暂无」）；两条 403 流程现期望「加载失败」（`suite-console.cjs:2693-2695` 用户详情页非超管的真实 403、`suite-pages.cjs:1725-1726` 记忆详情页的改写 403）——批 N 二十四级规格 §七-1 点名「届时一并改」。
13. **两份套件的同形夹具**：页面套件（`suite-pages.cjs:299-388`）与控制台套件（`suite-console.cjs:2388-2479`）各有一份 `until` / `holdNext` / `unauthGets` / `SNAP` / `through401`，差别在计时原语（`until`：`dpage.waitForTimeout(20)` `:312` 对 `setTimeout(20)` `:2422`）、绑定的页面（前者的 `holdNext` / `unauthGets` 闭包里写死 `dpage`，后者收 `(page, p)`）、快照字段（页面套件多 `row` / `refetch`，`:364-376` 对 `:2452-2462`）与 `through401` 的收尾（控制台套件版在流程末尾带着令牌回应用并清快照，`:2466-2479`；页面套件版不回，`:380-388`）；`failNext` / `probeBanner` 只在控制台套件（`:2405-2419`）。调用点：页面套件 `until` 1（`:398`）、`holdNext` 1（`:396`）、`unauthGets` 1（`:381`）、`SNAP` 2（`:364` / `:377`）、`through401` 2（`:424` / `:437`）；控制台套件 `until` 1（`:2609`）、`holdNext` 1（`:2605`）、`unauthGets` 1（`:2467`）、`SNAP` 2（`:2452` / `:2481`）、`through401` 3（`:2547` / `:2579` / `:2673`）、`failNext` 6、`probeBanner` 2。体量：`run.cjs` 495 行、`suite-pages.cjs` 3311 行、`suite-console.cjs` 2736 行（按换行计数）。
14. **bfcache 在套件的浏览器里是关着的**：本机 playwright-core 1.64.1 给 Chromium 的默认开关里有 `--disable-back-forward-cache`（`lib/coreBundle.js:36215`，`chromiumSwitches`）；`run.cjs:391-393` 的 `chromium.launch(...)` 没有摘掉它。已装的引擎只有 Chromium 与它的 headless shell（`~/Library/Caches/ms-playwright` 下没有 firefox / webkit）。
15. **页面主体的祖先链**：`init()`（`common.js:516-553`）搭的是 `body > .lt-layout > [aside.lt-sider, .lt-main > (header.lt-header, .lt-content > (.lt-pagehead, #lt-alert, #page-body))]`——横幅在 `#page-body` 之外。样式表里能给固定定位造包含块的属性只出现在关键帧与转圈自身（`app.css:245` `antspin`、`:402` `antfade`、`:528`、`:572`），`.fade-in` 只有 `teams.js:412` / `:548` 在用——不是 `#page-body` 的祖先。
16. **重取样式与它的守卫**：`app.css:579-594`——`.lt-refetch { position: relative; min-height: 88px; }`，遮罩 `::after`（`position: absolute; inset: 0`）、转圈 `::before`（`position: absolute; inset: 0; margin: auto; z-index: 1`）都以整个页面主体的 padding box 定位；源码标记守卫 `a_reload_keeps_the_old_row_and_drops_stale_completions`（`static_ui.rs:2440`）钉着这三段字面（`:2556-2570`）与 `load` 里的七段（`:2447-2475`）。
17. **范围外的两个模块**：`oauth-consent.js` 自带一次性的 `load()`（`:80-100`，没有 `guard` / 骨架 / `state.loading`，失败面独立 `:73-78`）；`teams.js` 自有加载器（`reload({ fromUrl })` `:146-166`，`state.loadError` `:18`，403 → `team.load.forbidden`「仅超级管理员可以管理团队与项目」且不带重试、其余失败带 `RETRY("retry")`，`:235-240`）。
18. **`guard` 在接入之后的去留**：只有加载函数在用 `guard` 的七个模块是 audit、handoffs、search、stats、system、transcripts、users（各 1 处调用）——接入后它们的解构里不再需要 `guard`；其余六个（acl 2、entities 3、memories 2、profile 2、review 5、webhooks 4）的动作流程照旧用。

## 二、设计

### 1. `common.js`：`emptyState` 定型、新增 `loadView`

```js
/* 加载失败的空态：没有错误对象（URL 没带定位参数、或读成功却没有行）与读答 404 →「未找到」，那一句由页面用静态键引用
   传入；403 →「无权查看」；其它失败（5xx / 网络失败）→「加载失败」——原因在顶部横幅里，空态不重复它。读答 401 在加载
   助手 load 里早退（画面不动、直接跳登录），到不了这里。列表页不传「未找到」——列表端点答 404 是路由错，同说「加载失败」 */
export const emptyState = (err, notFound = t("common.loadfail")) =>
  `<div class="lt-empty">${(!err || err.status === 404) ? notFound
    : err.status === 403 ? t("common.noperm") : t("common.loadfail")}</div>`;
/* 页面主体的加载三态：加载中 → 骨架；首次加载失败（成功加载过之前，没有可留的旧内容）→ 失败空态；其余回 null、页面自己
   画内容。重取失败时 loadError 照样记着——旧内容留屏、原因在横幅里，不出空态 */
export const loadView = (state, skeleton) => {
  if (state.loading) return skeleton;
  if (state.loadError && !state.loaded) return emptyState(state.loadError);
  return null;
};
```

- `emptyState` 的两个通用键在助手里取（调用时取 `t()`，随语言切换）；页面只在有「未找到」这一态时传那一句。文案表加一个键 `common.noperm`：zh「无权查看」、en「No permission to view」（紧挨 `common.loadfail`，两表各一行；双向键集守卫 `i18n_js_keys_bidirectional_guard` 扫的就是 `static/js` 里的静态 `t("…")`，引用落在 `common.js`）。
- 「通用键与按页文案怎么分工」（Ruling R-24-6 留的问题）：空态只给分类，原因（服务端原话）在横幅里；`teams.js` 的按页文案「仅超级管理员可以管理团队与项目」不动——它不走助手、那句话带着页面自己的管理语义。
- `loadView` 是十三个列表页共用的渲染分叉，读的是助手独管的三个键（`loading` / `loadError` / `loaded`）。「首次加载失败」判成 `state.loadError && !state.loaded`：`loaded` 由助手在第一次成功时置真、此后不再复位（批 N 二十五级 §二-1），所以重取失败时页面照旧画旧内容、横幅说原因。
- 四个详情页的渲染分叉不动（它们的「未找到」要带各自的句子，且首屏 `loading: true` 在 `reload()` 之前就画骨架）。

### 2. 十三个列表页接入

通则（逐页差异见下表）：

- **G1 加载函数**：`await load(state, render, async () => { …取数…; return { … }; });`——去掉开头的 `state.loading = true; render();`、`guard` 包装、回调里的 `state.loading = false; render();` 与收尾的兜底复位行。`load` 从 `init()` 的返回对象解构，与四个详情页同一惯例（`const { guard, load } = app;`）；只有加载函数在用 `guard` 的七个模块改成 `const { load } = app;`。
- **G2 `fn` 一律返回结果**：由取数结果派生的字段都进返回对象，回调里不写 `state`——直接写 `state` 的回调得不到过期保护（批 N 二十五级 §二-3）。查询参数在回调开头同步读，那时读到的就是这一次的筛选与页码。
- **G3 页码回退进返回值**：memories 的空页回退（退一页重取）与 audit 的越界回 0——回退后的 `offset` 随结果返回，成功才落到 `state`；失败时页码与屏上的旧行保持一致。
- **G4 模块级界面态的复位**写在回调最后一个 `await` 之后、`return` 之前（audit 的 `expanded = null`、stats 的 `expandedRun = null; runDetail.clear()`）。这类复位都是无条件的（置空 / 清空），两次加载先后到达不改变结果；重取失败时展开态跟着旧内容留在屏上。
- **G5 加载之前的既有步骤留在 `load` 之前、次序不变**：memories / transcripts 的 `syncUrl()`、search 的 `state.searched = true; syncUrl();`、profile 的「先画骨架、过身份门」（`state.loading = true; render();` 留着——等 `selfFace` 的那一会儿页面不能空白；其后的 `load` 见 `state.loaded` 还是假，再置一次 `loading` 并渲染，无害）。
- **G6 渲染**：十页是 `const pending = loadView(state, 骨架); if (pending) { $("page-body").innerHTML = pending; return; }`——骨架之后的绑定代码在骨架态与失败态都没有东西可绑，随早退一起跳过，`audit.js:177` 那一行因此多余、删掉；profile 是 `if (pending || !state.profile) { … }`、stats 是 `if (pending || !state.data) { … }`，花括号里都是 `$("page-body").innerHTML = pending ?? 骨架; return;`（没有行也没有错误的那一格是理论态，留骨架）；search 是 `let results = loadView(state, 骨架);`，回 `null` 才走原有的三个分支。
- **G7 `state` 声明加 `loadError: null`**（Ruling R-24-5 的统一：十三个列表页与三个姊妹详情页都照记忆详情页的写法声明；`loaded` / `loadSeq` 是助手的内部账、页面不读，不声明）。
- **G8 import**：`loadView` 是模块级导出，各页加进 `./common.js` 的 import 清单。

| 页面 | 回调返回 | 随动的局部函数 / 备注 |
|---|---|---|
| acl | `{ rows, users, scopes }` | `rememberUsers / Teams / Projects` 是名称表缓存、照旧在回调里调；三条对普通用户 403 的 `.catch(() => [])` 照旧 |
| audit | `{ ...page, offset, groups }` | `fetchPage(offset = state.offset)` 回 `{ audited, total, hits }`；`syncGroups()` 改成纯函数 `groupsFor(audited)`（目录 ∩ 审计白名单）；越界回 0 的重查结果覆盖进同一份、`offset` 回 0 |
| entities | `{ rows, total }` | 查询参数照旧在加载之前构建 |
| handoffs | `{ rows }` | — |
| memories | `{ total, hasNext, rows, offset }` | 空页回退后的页码随结果返回（G3） |
| profile | `{ profile, tokens }` | 身份门留在 `load` 之前（G5） |
| review | `{ pending, conflicts, queue }` | `loadSeg` 改名 `fetchSeg(key, base, page)`、回 `{ hasMore, rows }`；回调按段浅合并 `{ ...state.pending, ...取回的段 }`——段上的页码 / 偏移不动（重取沿用当前页，现状如此）；`turn()` 改 `Object.assign(state[key], await fetchSeg(...))`（合并落进当时的活对象） |
| search | `{ hasNext, hits, graphHits }` | 空 `q` 早退与 `searched` / `syncUrl()` 留在 `load` 之前（G5） |
| stats | `{ data, runs }` | `Promise.allSettled` 形态不动；主面被拒先抛，再复位展开态（G4）——被拒的那一次不再写 `state.runs`（改前写了但不渲染） |
| system | `{ cfg, backup }` | — |
| transcripts | `{ total, hasNext, rows }` | — |
| users | `{ rows }` | — |
| webhooks | `{ rows, domains }` | — |

**重取的触发面**：接上之后，凡调用加载函数的地方都是重取——动作成功之后的 `await reload()`（acl 删改、users 新建 / 改密、webhooks 增改、handoffs 撤单、review 批准 / 裁决……）、翻页与筛选提交（memories / transcripts / handoffs / entities / audit / search）、置顶开关（memories）。客户端筛选的页面（acl / users / webhooks）不触发重读，照旧只 `render()`。

### 3. 四个详情页随动

- 四处调用行改成新签名：`emptyState(state.loadError, t("mem.notfound"))`（会话 / 交接单 / 用户分别是 `tr.notfound` / `hdo.notfound` / `usr.notfound`）——第三个实参退役，通用键在助手里取。
- 三个姊妹页的 `state` 加 `loadError: null`（G7）。

### 4. 两份套件的同形夹具收进 harness（T0）

`run.cjs` 的 `makeHarness` 新增（一律收 `page` 作首参）：

| 名字 | 取代 | 说明 |
|---|---|---|
| `until(pred, ms)` | 页面 `:311-316`、控制台 `:2421-2426` | 计时原语统一用 `setTimeout(20)`（不占页面的执行队列） |
| `holdNext(page, path)` | 页面 `:340-351`、控制台 `:2436-2447` | 扣住一个路径的下一次 GET；`{ gate, undo }` |
| `unauthGets(page, path)` | 页面 `:353-359`、控制台 `:2428-2434` | 一个路径的 GET 一律改写成 401；返回撤销函数 |
| `failNext(page, path, status, error)` | 控制台 `:2405-2414` | 把一个路径的下一次 GET 应答改写成给定的状态码与 `error` 文案；之后原样放行 |
| `waitBanner(page, text)` | 控制台 `:2416-2419`（`probeBanner`） | 等横幅出现且含给定文案——失败出口的重渲染与横幅在同一个任务里先后落定 |
| `snapScript()` | 页面 `:364-376`、控制台 `:2452-2462` | 卸载前画面快照的脚本文本（`page.addInitScript` 用）；字段取两份的并集：`path` / `row` / `empty` / `skeleton` / `refetch` / `banner` / `bannerText` |
| `through401(page, path, go, { reenter })` | 页面 `:380-388`、控制台 `:2466-2479` | 一条「读答 401」的流程；`reenter` 给令牌时流程末尾带着它回应用并清快照（控制台套件的三处），不给就不回（页面套件的两处） |

两份套件里的局部副本删掉、调用点改用 harness 的；`refetchView`（页面套件，读的是记忆详情页自己的按钮）与 `view` / `settled`（控制台套件，读的是详情页段自己的判据）留在各段。这一步只动验证脚本，门 = 浏览器级全套在没改产品代码的尖端上读数不变。

### 5. 加载助手收尾（T2）

- **5.1 重取期间页面主体置 `inert`**：`load` 的重取分支（加 `lt-refetch` 与 `aria-busy` 的那一支）加 `body.inert = true;`，`settle()` 撤掉（`body.inert = false;`）。遮罩只挡指针、键盘与读屏照样进得来——置 `inert` 之后三面收成一处；侧栏、顶栏与横幅都在 `#page-body` 之外，重取期间照常可用。`aria-busy` 留着（撤的时候一并撤）。401 早退的那一帧带着 `inert` 进 bfcache，由 5.2 在恢复时解开。
- **5.2 bfcache 恢复后页面重验**：新增导出 `refetchOnRestore(reload)`——

  ```js
  // 后退 / 前进回到本页（bfcache 恢复）：恢复出来的是离开前的那一帧——数据可能已旧，401 早退的那一次加载也停在跳转之前。
  // 让页面把自己的加载重跑一遍；一份文档只登记一次
  export const refetchOnRestore = (reload) =>
    addEventListener("pageshow", (e) => { if (e.persisted) reload(); });
  ```

  十三个列表页与四个详情页在首次加载的调用点旁各登记一行（`refetchOnRestore(reload);`，search 是 `refetchOnRestore(run);`）。登记的是页面自己的加载函数、不是助手替它重放上一次的 `fn`：只有页面知道怎么把加载完整地重跑——会话详情页要按 `landed` 决定取不取提炼产出（批 N 二十五级 §七-1 的「后取也要门」），个人资料页要先过身份门。普通的后退（离开时没有在途加载）同样重验——主流做法是恢复即重验（§五），这里的差别只在没有陈旧度概念：一律重跑。
- **5.3 转圈与光标**（`app.css`）：转圈 `.lt-refetch::before` 的 `position: absolute` 改 `fixed`（`inset: 0; margin: auto` 不变——以视口居中，长页面滚过之后仍在首屏；`#page-body` 的祖先链上没有能给固定定位造包含块的属性，§一-15）；遮罩 `.lt-refetch::after` 加 `cursor: progress`。

### 6. 行为对照

| 场景 | 改前 | 改后 |
|---|---|---|
| 首次加载 5xx / 网络失败 | 骨架常转 + 横幅 | 「加载失败」空态 + 横幅（原因） |
| 首次加载 403 | 骨架常转 + 横幅 | 「无权查看」空态 + 横幅（服务端原话） |
| 首次加载 404 | 骨架常转 + 横幅 | 「加载失败」空态 + 横幅 |
| 首次加载 401 | 骨架 +「未登录」横幅，跳登录 | 骨架不动、没有横幅，跳登录 |
| 动作 / 翻页 / 筛选之后的重读 | 旧内容换成骨架 | 旧行留屏 + 遮罩与转圈（`aria-busy`、`inert`） |
| 重读失败 | 骨架留在屏上 + 横幅 | 旧行 + 横幅 |
| 两次重读并发 | 各写各的、各弹各的横幅 | 最近一次的落定，其余连同错误一起丢弃 |
| 重取期间的键盘 | 进得去（遮罩只挡指针） | 焦点与 Tab 都进不来（`inert`） |
| 后退 / 前进回到本页 | 离开前那一帧原样（401 早退的那一帧 = 转不停的骨架 / 旧行加遮罩） | 页面重跑自己的加载 |
| 长页面滚过之后的重取转圈 | 落在首屏之外，只看到内容被压暗 | 随视口居中；遮罩上光标是 progress |

## 三、边界与裁定

1. **`oauth-consent.js` 不接助手**：一次性的取数、没有重读、没有骨架，失败面是它自己的（`invalid` 警示卡 + 错误原文，`:73-78`）——接 `load` 要为它凭空造骨架与 `state.loading`，换不来东西。
2. **`teams.js` 不动**：自有加载器（分区重画、焦点还回 `again` 的 `refresh()` `:170-176`）、按页的 403 文案与重试入口，与助手是两种形；把它接过来是另一批的活。
3. **局部取数留 `guard`**：review 的 `turn()`、entities 的 `toggleDetail`、stats 的 run 明细等不是页面加载（没有骨架与重取语义），失败面是横幅、行不动。
4. **失败空态的出路与重试入口不做**（批 N 二十五级 §七-2，待仓库主人裁定）；只读 GET 的一次自动重试同样不做。5.2 的恢复后重验是一条事实上的重试路径（后退再前进即重试），不替代它。
5. **401 早退之后跳转被用户中止**（Esc / 停止）：没有事件可挂，那一帧仍是转不停的骨架 / 旧行加遮罩——现在还带 `inert`——刷新即恢复；bfcache 形态由 5.2 解开。记 §七。
6. **重取失败时的页码**：页码在重读开始之前就变了（翻页按钮直接写 `state.offset`），失败后 pager 画的是新页码、行是旧的——改前的形态更差（骨架留在屏上），不为它另开设计。
7. **review 的 `turn()` 不带序号**：两次翻页并发时后到的覆盖（现状）；本批只把合并落进当时的活对象（§二-2 表）。
8. **Firefox / Safari 没量**：本机给 playwright 装的引擎只有 Chromium（§一-14），套件也只跑它；`inert` 与固定定位伪元素的支持面按一手文档（§五），实机表现记 §七。
9. **bfcache 的真实往返**：套件的浏览器里 bfcache 是关着的（§一-14）。套件用合成的 `PageTransitionEvent("pageshow", { persisted: true })` 验页面的响应；真实往返另起一个浏览器（摘掉那个开关）做探针，连跑二十次量稳定性——二十次都如预期就把一条真实往返写进套件（harness 加一个按需起浏览器的入口），否则留探针读数、记 §七。探针在 T2 动手之前跑。
10. **验收分级**：只动前端、验证脚本与文档——不跑全量门；分级门 = fmt、clippy、`cargo test -p lingtai-server --all-targets`、浏览器级全套 `--build`。推送前欠的那一次全量沿账（预期随新守卫条数变，收口时写）。
11. **外壳的身份信息不随恢复刷新**：换人登录之后后退回来，页面主体重验了，侧栏与顶栏还是离开前的身份画的（`init()` 一次性注入；`selfFace` 也是离开前探的结论——个人资料页的身份门按旧结论走、随后的取数由服务端按新会话判）。刷新即正。记 §七。
12. **记忆详情页的 `state.openDiff = null` 留在 `load` 之前**（批 N 二十四级 §七-4、二十五级 §七-3 的「届时一并看」）：那一行在重读一开始就收起版本对比——版本链可能已变，对比展开着没有意义；重取期间旧行留屏、对比已收起，失败后也收起，无害。不按 G4 挪进返回值：返回语句 `return { m, vers };` 钉在两条守卫的字面里，挪了只换来字面改动。缺的那条断言与配它的变异本批补上（§四 的 D1 / FL9）。
13. **`aria-busy` 留着**：`inert` 已让读屏读不到子树，重取期间它没有可播报的对象——留作状态标记（守卫与套件都读它），不为它另开改动。

## 四、验证计划

每个任务自己走一遍「先落断言（红）→ 实现（绿）→ 任务审查」；变异核验在三个任务都落完的代码尖端上整批跑（修复波次改了实现就在新尖端重跑）。

### T0：夹具收进 harness

- 改动面只有 `scripts/ui-verify/run.cjs`、`suite-pages.cjs`、`suite-console.cjs`（`git diff --stat` 里没有别的文件）。
- 浏览器级全套 `scripts/ui-verify.sh --build --bin <缓存>/debug/lingtai` 在没改产品代码的尖端上读数不变：963 / 963，没有增减断言。

### T1：列表页接入

**守卫**（`crates/lingtai-server/tests/static_ui.rs`，新用例一条，rustdoc ≤ 3 行）——十三个模块逐个断言：

| 编号 | 断言 | 配的变异 |
|---|---|---|
| (a) | `state` 声明里有 `loadError: null` | 删掉一个模块的那一项 |
| (b) | 解构自 `app` 的名字里有 `load`；`./common.js` 的 import 清单里有 `loadView` | 从解构 / import 里摘掉 |
| (c) | 加载函数体里有 `await load(state, render, async () => {`；回调体（去注释行）里没有给 `state` 的字段赋值、没有 `Object.assign(state`、有 `return {` | 回调里补一句 `state.rows = rows;`（浏览器级预期存活的正是这一种） |
| (d) | 模块里 `if (state.loading) state.loading = false;` 计数 0；加载函数体里没有 `guard(` | 把兜底复位行加回去 / 把 `load` 换回 `guard` |
| (e) | 渲染里有 `loadView(state, `；`$("page-body").innerHTML = state.loading` 计数 0 | 一个模块的渲染改回三元 |
| (f) | audit：`if (state.loading) return;` 计数 0、`fetchPage` 函数体不写 `state`；review：`fetchSeg` 函数体不写 `state`、`loadSeg(` 计数 0；search：空 `q` 早退那一行在 `load(` 之前 | 各加回一处直接写 `state` |

另断言 `common.js` 的 `emptyState` 新签名与判据、`loadView` 字面；`i18n.js` 的 `common.noperm` 两表（双语键集守卫随动）；四个详情页的调用行新签名与 `loadError: null`。随动的既有断言：`a_failed_first_load_renders_an_empty_state_instead_of_the_skeleton` 里 `emptyState` 的签名、判据两条与四个详情页的调用行（意图不变，字面随改写）。

**动手之前的探针**（读数落控制目录，写进 §六）：普通用户的会话逐个打开十三个路由，记每个主读的状态码——哪些页面对非超管是真实的 403（至少用户页：批 N 二十四级规格 §一 记了用户详情页对非超管是真实 403），夹具手法以读数为准。

**浏览器流程**（页面套件新段，排在存量流程之前——批 N 二十五级的教训：实现回退时存量流程会先超时中止）：

| 流程 | 覆盖 | 断言要点 |
|---|---|---|
| L1 首次加载答 500 | 十三个路由各一条 | 页面主体是「加载失败」空态；骨架 0、没有转圈；横幅带原因；不是各页的「暂无」 |
| L2 首次加载答 403 | 十三个路由各一条（改写）+ 真实 403 的路由（普通用户会话） | 空态是「无权查看」；骨架 0；横幅带服务端原话 |
| L3 首次加载答 404 | users 一条 | 列表没有「未找到」这一态——「加载失败」 |
| L4 重取留旧行 | memories / transcripts / handoffs / entities / audit / search（都有服务端的筛选表单） | 扣住重读：旧行在、骨架 0、`lt-refetch` + `aria-busy`、没有空态与横幅；放行之后遮罩撤掉、行在 |
| L5 重取失败留旧行 | 同上六页（500）；memories 另跑一条 403 | 旧行还在（行数不变）、骨架 0、没有空态、横幅带原因 |
| L6 重取答 401 | memories / search | 跳转前的快照：旧行在、遮罩在、没有空态、横幅没显示 |
| L7 首次加载答 401 | 三种渲染形态各一页（users / profile / search） | 快照：骨架在、没有空态、横幅没显示 |
| L8 检索换词 | search | 第二个词的重读被扣住时，第一个词的命中留在屏上（遮罩之下）；放行之后换成新命中 |
| D1 重读之后版本对比收起 | 记忆详情页（沿批 N 二十四级 §七-4 / 二十五级 §七-3） | 展开一行版本对比（`tr.diff-row` 在）→ 置顶开关触发重读：扣住期间旧行在、对比已收起；落地之后仍收起 |

控制台套件镜像三条（同样的 harness 夹具）：C1 首次加载答 500（users）、C2 非超管打开用户页的真实 403、C3 重取失败留旧行（memories）。随动的既有流程：`suite-console.cjs:2693-2695` 与 `suite-pages.cjs:1725-1726` 的两条 403 流程改期望「无权查看」。

**变异预登记**（浏览器级前端变异，在代码尖端上跑；判决 = 套件 rc≠0 且红的恰是预登记的那一组）：

| 变异 | 改什么 | 预期红 | 备注 |
|---|---|---|---|
| FL1 | `loadView` 的判据去掉 `&& !state.loaded` | L5、C3 | 重取失败出空态顶掉旧行 |
| FL2 | `emptyState` 去掉 403 支路 | L2 的十三条、C2，加两条随动的 403 流程 | |
| FL3 | `loadView` 的失败支路改成回骨架 | L1 / L2 / L3、C1 / C2 | 「首次加载失败停在骨架上」的回退 |
| FL4 | `users.js` 的渲染改回三元 | L1 / L2 / L3 的 users 条 | 单页回退 |
| FL5 | memories 的回调里补一句 `state.rows = rows;`、返回值照旧 | 浏览器级**预期存活** | 证的是守卫 (c) 的判别力（页面级流程没有并发的重读） |
| FL6 | `load` 的 401 支路改成落地（记错误、复位、出横幅） | L6 / L7，加批 N 二十五级的 401 流程 | 修前在列表页上存活的那一种 |
| FL7 | `search.js` 的 `run()` 在 `load` 之前清掉 `state.hits` / `state.graphHits` | L8 | 换词即清旧命中 |
| FL8 | audit 的 `fetchPage` 改回直接写 `state` | 浏览器级**预期存活** | 证的是守卫 (f) |
| FL9 | 删 `memory-detail.js` 的 `state.openDiff = null;` | D1 | 批 N 二十四级起预期存活的那一条，本批补上断言 |

守卫变异：§四 表里 (a)–(f) 的每一条、`common.js` 与详情页那几条各配一条，判决 = 失败的测试函数恰等预登记；表在断言落定后按实际条目补进 §六。

### T2：助手收尾

**动手之前的探针**：bfcache 真实往返（§三-9 的口径）——摘掉 `--disable-back-forward-cache` 另起浏览器，对真 serve 做二十次「列表页 → 离开 → 后退」，记 `pageshow.persisted`、恢复后有没有重发主读、帧是不是离开前的那一帧；另做「清 cookie → 列表页读答 401 → 落到登录页 → 后退」若干次，记恢复出来的那一帧。

**守卫**（随 `a_reload_keeps_the_old_row_and_drops_stale_completions` 的字面改写与新增）：`load` 的重取分支有 `body.inert = true;`、`settle()` 里有 `body.inert = false;`；`export const refetchOnRestore = (reload) =>` 的字面；十七个页面模块各有恰一处 `refetchOnRestore(`；`app.css` 的 `::before` 是 `position: fixed`、`::after` 有 `cursor: progress`。

**浏览器流程**（页面套件，接在 T1 的新段之后、存量流程之前）：

| 流程 | 断言要点 |
|---|---|
| I1 重取期间键盘进不来 | memories 与记忆详情页各一条：重读被扣住时 `#page-body` 带 `inert`、对它里面的按钮 `focus()` 不生效（`document.activeElement` 不在 `#page-body` 里）、连按 Tab 焦点不落进去；放行之后 `inert` 撤掉、`focus()` 生效 |
| I2 恢复后重验 | memories：扣住下一次主读 → 派发合成的 `pageshow`（`persisted: true`）→ 扣住发生（重读起了）、旧行加遮罩 → 放行 → 落地；`persisted: false` 的那一次不起重读；会话详情页一条：恢复后提炼产出跟着重取 |
| I3 401 早退的那一帧在恢复时得到补跑 | 首次加载答 401、跳转被卸载前对话框拦下（`beforeunload` + 取消 = 用户按 Esc 的那一帧）→ 派发 `persisted: true` 的 `pageshow` → 骨架换成内容、`inert` 撤掉 |
| I4 转圈与光标 | 矮视口（高 300）下的长页面：扣住重读、滚到页尾，转圈（`::before`，经 CDP `DOM.getBoxModel` 取伪元素的盒）的中心落在视口里；`getComputedStyle(#page-body, "::after").cursor === "progress"` |

批 N 二十五级「重取不画骨架」那条流程里的 `hit` 读数（置顶按钮中心的命中）随 `inert` 改：命中不再落在 `#page-body` 上，而是穿到它的父级——断言的字面随改写，意图（遮罩挡住指针）不变。

**变异预登记**：

| 变异 | 改什么 | 预期红 |
|---|---|---|
| FM1 | `load` 里删 `body.inert = true;` | I1、I3 |
| FM2 | `settle()` 里删 `body.inert = false;` | I1（放行之后 `focus()` 不生效）、I2 / I3 的后半 |
| FM3 | `refetchOnRestore` 去掉 `e.persisted` 判定 | I2（`persisted: false` 也起了重读） |
| FM4 | 删 memories 的 `refetchOnRestore(reload);` | I2 |
| FM5 | `::before` 改回 `position: absolute` | I4 |
| FM6 | 删 `cursor: progress` | I4 |

批 N 二十五级的十一条前端变异（M1–M11）与守卫变异在本批的代码尖端上整批重跑，预期红集按 T2 之后的套件重新对一遍。

**文档**：`docs/testing` 两语——页面套件 / 控制台套件的描述句与本批的预期数字；`docs/milestones` 两语——批次行与标题的日期区间。

## 五、对标（产品事实取一手出处；2026-12-25 取页核过原句，取页留档在批次控制目录的 `bench/`）

1. **旧内容留到新数据到**——TanStack Query「Placeholder Query Data」（`/tmp/lt-n26-ctrl/bench/tsq-placeholder.html`）：`When the QueryKey changes, e.g. from ['todos', 1] to ['todos', 2], we can keep displaying "old" data instead of having to show a loading spinner while data is transitioning from one Query to the next.` 本仓改前：列表页每次重读都画骨架。修正：助手重取分支（批 N 二十五级）接进十三个列表页，渲染分叉收成 `loadView`（§二-1；L4 / L5 / L8）。
2. **回到页面即重验**——TanStack Query「Window Focus Refetching」（`bench/tanstack-focus.html`）：`If a user leaves your application and returns and the query data is stale, TanStack Query automatically requests fresh data for you in the background.` 本仓改前：后退回来是离开前的那一帧，401 早退的那一帧是坏的。修正：`refetchOnRestore`（§二-5.2；I2 / I3）。差别：那边按陈旧度判、这边没有陈旧度概念，一律重跑。
3. **bfcache 是什么**——MDN 术语表（`bench/mdn-bfcache.html`）：`The back/forward cache, or bfcache, is a performance-enhancing feature available in modern browsers that enables instant back and forward navigation between previously-visited pages. It does this by storing a complete snapshot of a page as the user navigates away from it` 与 `The snapshot contains the entire page in memory, including the JavaScript heap; in-progress code is paused when the user navigates away and resumed when they return to the page.`；`pageshow`（`bench/mdn-pageshow.html`）：`Returning to the page using the browser's forward or back buttons (including when restored from the bfcache).`，另有提醒 `Despite the name, the pageshow event does not fire when the page is actually shown to the user.`（后台标签页打开、预渲染也发——所以恢复后的重验不该出横幅打扰：重验走的是页面自己的加载函数，失败才有横幅，与本页刷新同义）。
4. **403 的语义**——MDN（`bench/mdn-403.html`）：`This status is similar to 401, except that for 403 Forbidden responses, authenticating or re-authenticating makes no difference. The request failure is tied to application logic, such as insufficient permissions to a resource or action.` 本仓改前：403 与 5xx 同说「加载失败」。修正：第三个键「无权查看」（§二-1；L2）。Ant Design 的 Result 组件给 403 的现成文案是 `Sorry, you are not authorized to access this page.`（`bench/antd-result.html`；本前端沿它的交互语汇）——空态里取短句「无权查看」/ `No permission to view`，与服务端原话（横幅）合起来是完整的说明；不出它那种整页 Result（带「返回」的出路仍待裁定，§三-4）。
5. **`inert`**——MDN（`bench/mdn-inert.html`）：`When an element is inert, it along with all of the element's descendants, including normally interactive elements such as links, buttons, and form controls are disabled because they cannot receive focus or be clicked.` 与 `An inert element, along with its descendants, gets removed from the tab order and accessibility tree.`；可达性提醒 `By default, there is no visual way to tell whether or not an element or its subtree is inert.` 本仓改前：重取期间只有遮罩，键盘进得来。修正：重取分支置 `inert`（§二-5.1；I1）——既有的遮罩与转圈就是那句提醒要的视觉提示。
6. **光标**——MDN `cursor`（`bench/mdn-cursor.html`）：`progress The program is busy in the background, but the user can still interact with the interface (in contrast to wait).` 本仓改前：遮罩上没有光标语义。修正：`cursor: progress`（§二-5.3；I4）——选它不选 `wait`，因为侧栏与顶栏在重取期间照常可用。
7. **加载态防闪烁**——Ant Design Spin（`bench/antd-spin.html`）：`delay Specifies a delay in milliseconds for loading state (prevent flush)`。本仓的骨架与重取遮罩都是立即出现，没有延迟。不跟：本地服务的重取通常几十毫秒（批 N 二十五级规格 §七-12 的读数），要不要给遮罩加延迟先量重取耗时的分布再议（§七）。
8. **没取到的**：web.dev 的 bfcache 篇与 Chrome 开发者文档的 bfcache 篇今天连接超时；React Router 文档的 `useRevalidator` 页（`api/hooks/useRevalidator`）里没有 bfcache 的句子——「框架路由器在 `pageshow(persisted)` 时重验」是推断，不引原句。

## 六、门与审查链

（收口时写：门读数、变异核验、审查链、裁定与成文通读订正——沿批 N 二十四 / 二十五级规格 §六 的成文；探针读数〔非超管逐页的状态码、bfcache 真实往返〕也落在这里。）

## 七、后续账

沿上一批规格 §七（按价值 ÷ 成本排；做完的不进新表，顺延的逐条标明去处）。

1. **失败空态的出路与重试入口、只读 GET 的一次自动重试**（待仓库主人裁定；沿上一批 §七-2 → 批 N 二十四级 §七-3）：本批之后十三个列表页与四个详情页的首次加载失败都落在同一张空态上，出路只有刷新或后退再前进；`teams.js` 的失败态带重试是同仓现成的形。
2. **写请求在途时动作按钮不禁用**（沿上一批 §七-5）：动作按钮统一经 `busy()` 另议。
3. **加载态延迟**（本批 §五-7）：先量重取耗时的分布（本地与远程部署各一），再定要不要给重取遮罩加延迟。
4. **401 早退之后跳转被中止的那一帧**（§三-5）：Esc / 停止之后没有事件可挂，骨架转不停 / 旧行加遮罩带 `inert`，刷新才恢复。
5. **Firefox / Safari 实机**（§三-8）：`inert`、固定定位的伪元素、`pageshow` 的 `persisted`——本机的 playwright 只装了 Chromium。
6. **外壳的身份信息不随 bfcache 恢复刷新**（§三-11）：换人登录之后后退回来，侧栏与顶栏还是旧身份画的。
7. **`teams.js`**（§三-2）：接助手、登记恢复后重验、通用键与按页 403 文案的分工收口；`oauth-consent.js` 不动。
8. **文档事实漂移**（沿上一批 §七-6）：`generate.rs` 的行数与拆分史；验证脚本体量（收口时把两份套件的行数滚到现行值）。
9. **骨架转圈的定位在动画里被改写**（沿上一批 §七-7，未实跑确认）：`app.css` 的 `antspin` 与 `.lt-spinmask .lt-spin` 的 `transform` 落在同一个属性上（重取转圈靠 `inset: 0; margin: auto` 居中，不依赖 `transform`，不在此列）。
10. **页面套件上一批的五条失败流程与 `openApp` 通用形态改用 `drain(page)`**（沿上一批 §七-4）；harness 对 `net::ERR_ABORTED` 的 `requestfailed` 要不要放行另议。
11. **批 N 二十二级规格 §七 的九条继续挂**（沿上一批 §七-8）。
12. **推送前欠的全量门**（沿上一批 §七-9）：预期随本批新增的守卫条数变，收口时写。
13. **bfcache 真实往返进套件**（§三-9）：探针不稳的话留探针读数，真实往返不进套件。
14. **review 的 `turn()` 不带序号、重取失败时的页码**（§三-6、§三-7）：两处都是现状，本批不动。
