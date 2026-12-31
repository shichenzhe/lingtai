# 批 N 二十六级：列表页接共用加载助手——首次加载失败的空态、重取留旧行；助手收尾（重取期间的键盘可达、bfcache 恢复后重验、转圈定位）

> 状态：已合入本地 main、未推送（2026-12-25 快进合并，合并点 `e7f75861`——没有合并提交，合并后没有重跑任何测试；没有动 store 契约 / 迁移 / types / 工具链——按验收分级不跑全量门，分级门两次 58 个目标 770 / 0 / 0、浏览器级全套 1121 / 1121、浏览器级前端变异 47 组（31 条变异）killed 41 / 预期存活 6 与守卫变异 68 / 68 的读数取自代码尖端 `2ebe37e2`〔其后只有文档提交：收口〕，推送尖端上欠的那一次全量在推送前跑，预期 2594 / 107；任务审查 T0 0 / 0 / 3 → T1 1 / 0 / 2 → T2 0 / 1 / 3、整分支终审 0 / 2 / 8、定向复审 0 / 0 / 6，处置都已落；分支 `list-pages-load`，基线 main `5b0624d7`）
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
- **G4 模块级界面态的复位**写在回调最后一个 `await` 之后、`return` 之前（audit 的 `expanded = null`、stats 的 `expandedRun = null; runDetail.clear()`）。这类复位都是无条件的（置空 / 清空），两次加载先后到达不改变结果；重取失败时展开态跟着旧内容留在屏上。实体页是另一形：展开行的详情不在 `state` 里（按需取回、写进当时的占位），重读一旦重渲染就留不住——`reload()` 记下展开的实体 id，列表落地之后照原样重取详情；这一次重读失败、或那一行已不在清单里，就把占位收起（旧行与横幅照留）；401 / 过期完成不落地时展开态不动（整分支终审的 I-1，Ruling R-26-13 / R-26-17）。
- **G5 加载之前的既有步骤留在 `load` 之前、次序不变**：memories / transcripts 的 `syncUrl()`、search 的 `state.searched = true; syncUrl();`、profile 的「先画骨架、过身份门」（`if (!state.loaded) { state.loading = true; render(); }`——只属于首次加载：等 `selfFace` 的那一会儿页面不能空白；恢复重验让 `reload()` 也在「已成功加载过」之后跑，那时不画骨架、旧档案留在屏上〔T2 任务审查的 I-1，Ruling R-26-10〕；首载之后的 `load` 见 `state.loaded` 还是假，再置一次 `loading` 并渲染，无害）。
- **G6 渲染**：十页是 `const pending = loadView(state, 骨架); if (pending) { $("page-body").innerHTML = pending; return; }`——骨架之后的绑定代码在骨架态与失败态都没有东西可绑，随早退一起跳过，`audit.js:177` 那一行因此多余、删掉；profile 是 `if (pending || !state.profile) { … }`、stats 是 `if (pending || !state.data) { … }`，花括号里都是 `$("page-body").innerHTML = pending ?? 骨架; return;`（没有行也没有错误的那一格是理论态，留骨架）；search 是 `let results = loadView(state, 骨架);`，回 `null` 才走原有的三个分支。
- **G7 `state` 声明加 `loadError: null`**（Ruling R-24-5 的统一：十三个列表页与三个姊妹详情页都照记忆详情页的写法声明；`loaded` / `loadSeq` 是助手的内部账、页面不读，不声明）。
- **G8 import**：`loadView` 是模块级导出，各页加进 `./common.js` 的 import 清单。

| 页面 | 回调返回 | 随动的局部函数 / 备注 |
|---|---|---|
| acl | `{ rows, users, scopes }` | `rememberUsers / Teams / Projects` 是名称表缓存、照旧在回调里调；三条对普通用户 403 的 `.catch(() => [])` 照旧 |
| audit | `{ ...page, offset, groups }` | `fetchPage(offset = state.offset)` 回 `{ audited, total, hits }`；`syncGroups()` 改成纯函数 `groupsFor(audited)`（目录 ∩ 审计白名单）；越界回 0 的重查结果覆盖进同一份、`offset` 回 0 |
| entities | `{ rows, total }` | 查询参数照旧在加载之前构建；落地后重取展开行的详情（G4） |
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

`run.cjs` 的 `makeHarness` 新增（动页面的夹具一律收 `page` 作首参；`until` / `snapScript` 不收）：

| 名字 | 取代 | 说明 |
|---|---|---|
| `until(pred, ms)` | 页面 `:311-316`、控制台 `:2421-2426` | 计时原语统一用 `setTimeout(20)`（不占页面的执行队列） |
| `holdNext(page, path, status = 0)` | 页面 `:340-351`、控制台 `:2436-2447` | 扣住一个路径的下一次 GET；`{ gate, undo }`。第三个参数是 T2 加的：给了就在放行时把应答改写成那个状态码（`{}` 体）——造「首次加载答 401、跳转被用户中止」的那一帧，要先把主读扣着、等页面把卸载前对话框备好再放 |
| `unauthGets(page, path)` | 页面 `:353-359`、控制台 `:2428-2434` | 一个路径的 GET 一律改写成 401；返回撤销函数 |
| `failNext(page, path, status, error)` | 控制台 `:2405-2414` | 把一个路径的下一次 GET 应答改写成给定的状态码与 `error` 文案；之后原样放行 |
| `failGets(page, path, status, error)` | T1 加的 | 把一个路径的 GET 一律改写成给定的状态码与 `error` 文案，直到撤销；返回撤销函数。首次加载的失败流程统一用它——有的路径一个页面上读两次（init 的身份探测与页面自己的读、侧栏角标与统计页自己的读），只改写下一次，改写到的未必是页面主读 |
| `waitBanner(page, text)` | 控制台 `:2416-2419`（`probeBanner`） | 等横幅出现且含给定文案——失败出口的重渲染与横幅在同一个任务里先后落定 |
| `snapScript()` | 页面 `:364-376`、控制台 `:2452-2462` | 卸载前画面快照的脚本文本（`page.addInitScript` 用）；字段取两份的并集：`path` / `row` / `empty` / `skeleton` / `refetch` / `banner` / `bannerText`；T1 起另加 `rows` / `hits`（表格 `tbody` 的行数与检索命中卡数——列表页重取答 401 时比对旧行在不在） |
| `through401(page, path, go, { reenter })` | 页面 `:380-388`、控制台 `:2466-2479` | 一条「读答 401」的流程；`reenter` 给令牌时流程末尾带着它回应用并清快照（控制台套件的三处），不给就不回（页面套件的两处）；读快照带软 catch（`.catch(() => null)`——并入时取了带 catch 的那一版） |
| `armUnload(page)` | T2 加的 | 在当前文档上登记 `beforeunload`（`preventDefault` + 空的 `returnValue`）、点一下顶栏拿用户激活；页面发起的导航弹出对话框即取消（等于用户按 Esc 的那一帧），文档留下；`{ came, undo }`。只能登记在当前文档上（`addInitScript` 会让离开上一页时也弹框） |
| `bfcacheBrowser(key)` | T2 加的 | 按需再起一个 bfcache 开着的浏览器（完整 Chromium 的新无头模式，摘掉 playwright-core 缺省的 `--disable-back-forward-cache`；`LINGTAI_UI_CHROMIUM` 设了就用那个可执行文件）；起不来回 `null` 并把原因记进 `errors[key]`——收尾断言响亮红，不静默跳过 |

两份套件里的局部副本删掉、调用点改用 harness 的；`refetchView`（页面套件，读的是记忆详情页自己的按钮）与 `view` / `settled`（控制台套件，读的是详情页段自己的判据）留在各段。这一步只动验证脚本，门 = 浏览器级全套在没改产品代码的尖端上读数不变。

### 5. 加载助手收尾（T2）

- **5.1 重取期间页面主体置 `inert`**：`load` 的重取分支（加 `lt-refetch` 与 `aria-busy` 的那一支）加 `body.inert = true;`，`settle()` 撤掉（`body.inert = false;`）。遮罩只挡指针、键盘与读屏照样进得来——置 `inert` 之后页面主体这一面收成一处（里面的控件聚焦不了、点不到、读屏读不到）；侧栏、顶栏与横幅都在 `#page-body` 之外，重取期间照常可用；页面级的键盘流（审核页的 j / k / Enter / 1 / 2 / d、命令面板）不受它管，重取期间照活、仍能对旧行操作——与改前同暴露面（整分支终审的 M-8；要不要在重取期间一并挂起记 §七-18）。`aria-busy` 留着（撤的时候一并撤）。401 早退的那一帧带着 `inert` 进 bfcache，由 5.2 在恢复时解开。
- **5.2 bfcache 恢复后页面重验**：新增导出 `refetchOnRestore(reload)`——

  ```js
  // 后退 / 前进回到本页（bfcache 恢复）：恢复出来的是离开前的那一帧——数据可能已旧，401 早退的那一次加载也停在跳转之前。
  // 让页面把自己的加载重跑一遍；一份文档只登记一次
  export const refetchOnRestore = (reload) =>
    addEventListener("pageshow", (e) => { if (e.persisted) reload(); });
  ```

  十三个列表页与四个详情页在首次加载的调用点旁各登记一行（`refetchOnRestore(reload);`，search 是 `refetchOnRestore(run);`）。登记的是页面自己的加载函数、不是助手替它重放上一次的 `fn`：只有页面知道怎么把加载完整地重跑——会话详情页要按 `landed` 决定取不取提炼产出（批 N 二十五级 §七-1 的「后取也要门」），个人资料页要先过身份门。普通的后退（离开时没有在途加载）同样重验——主流做法是恢复即重验（§五），这里的差别有两条：没有陈旧度概念，一律重跑；重跑的是页面自己的加载函数，重读开头就整块重画页面主体——未提交的输入（个人设置页的表单、筛选栏与检索框里打了字没提交的）随即丢失、焦点落回 `body`，放行之前页面主体 `inert`，每次后退 / 前进阻塞一个往返（§三-15，已知边界；修法三条待裁定）。
- **5.3 转圈与光标**（`app.css`）：转圈 `.lt-refetch::before` 的 `position: absolute` 改 `fixed`（`inset: 0; margin: auto` 不变——以视口居中，长页面滚过之后仍在首屏；`#page-body` 的祖先链上没有能给固定定位造包含块的属性，§一-15）；忙碌光标 `.lt-content:has(> .lt-refetch) { cursor: progress; }`——不挂遮罩的 `::after`（规格初稿的写法）：置 `inert` 之后页面主体连同它的伪元素都不再是命中落点，挂在 `::after` 上的规则用户看不到（Ruling R-26-2）。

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
| 长页面滚过之后的重取转圈 | 落在首屏之外，只看到内容被压暗 | 随视口居中；内容区上光标是 progress |
| 后退 / 前进回到实体页（有展开的行） | 离开前那一帧原样（展开的详情还在） | 列表重验；落地后展开行的详情重取、展开态留着；重读失败、或那一行已不在清单里则收起 |
| 后退 / 前进回来时页面主体里有未提交的输入 | 离开前那一帧原样（输入还在） | 重验把输入冲掉（已知边界，§三-15） |

## 三、边界与裁定

1. **`oauth-consent.js` 不接助手**：一次性的取数、没有重读、没有骨架，失败面是它自己的（`invalid` 警示卡 + 错误原文，`:73-78`）——接 `load` 要为它凭空造骨架与 `state.loading`，换不来东西。
2. **`teams.js` 不动**：自有加载器（分区重画、焦点还回 `again` 的 `refresh()` `:170-176`）、按页的 403 文案与重试入口，与助手是两种形；把它接过来是另一批的活。
3. **局部取数留 `guard`**：review 的 `turn()`、entities 的 `toggleDetail`、stats 的 run 明细等不是页面加载（没有骨架与重取语义），失败面是横幅、行不动。
4. **失败空态的出路与重试入口不做**（批 N 二十五级 §七-2，待仓库主人裁定）；只读 GET 的一次自动重试同样不做。5.2 的恢复后重验是一条事实上的重试路径（后退再前进即重试），不替代它。
5. **401 早退之后跳转被用户中止**（Esc / 停止）：没有事件可挂，那一帧仍是转不停的骨架 / 旧行加遮罩——现在还带 `inert`——刷新即恢复；bfcache 形态由 5.2 解开。记 §七。
6. **重取失败时的页码**：页码在重读开始之前就变了（翻页按钮直接写 `state.offset`），失败后 pager 画的是新页码、行是旧的——改前的形态更差（骨架留在屏上），不为它另开设计。
7. **review 的 `turn()` 不带序号**：两次翻页并发时后到的覆盖（现状）；本批只把合并落进当时的活对象（§二-2 表）。
8. **Firefox / Safari 没量**：本机给 playwright 装的引擎只有 Chromium（§一-14），套件也只跑它；`inert` 与固定定位伪元素的支持面按一手文档（§五），实机表现记 §七。
9. **bfcache 的真实往返**：套件的浏览器里 bfcache 是关着的（§一-14）。套件用合成的 `PageTransitionEvent("pageshow", { persisted: true })` 验页面的响应；真实往返另起一个浏览器（摘掉那个开关）做探针，连跑二十次量稳定性——二十次都如预期就把一条真实往返写进套件（harness 加一个按需起浏览器的入口），否则留探针读数、记 §七。探针在 T2 动手之前跑。读数：二十次全部走缓存、五次 401 帧全部如预期——两条真实往返进了套件（Ruling R-26-6）。
10. **验收分级**：只动前端、验证脚本与文档——不跑全量门；分级门 = fmt、clippy、`cargo test -p lingtai-server --all-targets`、浏览器级全套 `--build`。推送前欠的那一次全量沿账（预期 2594 / 107，见 §七-12）。
11. **外壳的身份信息不随恢复刷新**：换人登录之后后退回来，页面主体重验了，侧栏与顶栏还是离开前的身份画的（`init()` 一次性注入；`selfFace` 也是离开前探的结论——个人资料页的身份门按旧结论走、随后的取数由服务端按新会话判）。刷新即正。记 §七。
12. **记忆详情页的 `state.openDiff = null` 留在 `load` 之前**（批 N 二十四级 §七-4、二十五级 §七-3 的「届时一并看」）：那一行在重读一开始就收起版本对比——版本链可能已变，对比展开着没有意义；重取期间旧行留屏、对比已收起，失败后也收起，无害。不按 G4 挪进返回值：返回语句 `return { m, vers };` 钉在两条守卫的字面里，挪了只换来字面改动。缺的那条断言与配它的变异本批补上（§四 的 D1 / FL9）。
13. **`aria-busy` 留着**：`inert` 已让读屏读不到子树，重取期间它没有可播报的对象——留作状态标记（守卫与套件都读它），不为它另开改动。
14. **memories 页的恢复重跑不重取范围门面**（T2 任务审查的 M-3）：恢复帧直接调 `reload()`——行数据重读了，范围门面（`/api/scope-facets`）与范围 / 团队的名称表还是离开前那一份（模块级缓存、只在首载刷）。离开期间新建了团队 / 项目再后退回来，行是新的、范围下拉是旧的，刷新才正。不为它另开改动（每次恢复多一组读）；与 §七-6 同族。
15. **恢复重验冲掉未提交的输入、阻塞一个往返**（整分支终审的 I-2；Ruling R-26-14）：改前 bfcache 恢复的是离开前的那一帧，表单里的草稿还在；改后重读开头就整块重画页面主体——未提交的输入丢失〔个人设置页的表单是实测的（下面的读数）；检索框与五个列表页的筛选栏（`search.js` / `memories.js` / `transcripts.js` / `handoffs.js` / `audit.js` / `entities.js`）按同一机理推、没有单独量〕，焦点落回 `body`、页面主体里的选区随之没了，放行之前页面主体 `inert`、每次后退 / 前进阻塞一个往返（时长随往返延迟线性增长）。这是一条随本批合入的行为回退，合并确认点上向仓库主人点名。本批记档不修：三条候选修法（§七-15）都要动加载助手或新增「脏」的判定（程序设值与用户输入分不清、401 早退那一帧要与跳过重验互斥）。页面套件「恢复后重验：个人设置页」那条的读数里记着草稿的去向（`draft.before` 是打进去的字、`draft.after` 是服务端的值），不当断言。
16. **两条守卫的盲区**（整分支终审的 M-5；现尖端 0 命中，记档）：T1 守卫的 `state_writes` 不认 `state.rows.push(…)` / `delete state.x` / 前置 `++state.x`；空分支守卫对空函数体（`function f() {}`）、注释或字符串里的 `) { }` 会误报，对 `{ /* 注释 */ }`、`{ ; }` 漏报。都是结构性的近似。

## 四、验证计划

每个任务自己走一遍「先落断言（红）→ 实现（绿）→ 任务审查」；变异核验在三个任务都落完的代码尖端上整批跑（修复波次改了实现就在新尖端重跑）。

### T0：夹具收进 harness

  〔2026-12-31 二轮清账回标：见台账 #237〕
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
| (g) | search：未检索时的提示卡在渲染分叉的第一支里；profile：`reload` 的开头带首载判定；entities：列表落地后重取展开行的详情、重读失败或那一行已不在清单里时收起 | 把第一支改回空分支 / 去掉首载判定 / 改掉收尾的三行之一 |

另断言 `common.js` 的 `emptyState` 新签名与判据、`loadView` 字面；`i18n.js` 的 `common.noperm` 两表（双语键集守卫随动）；四个详情页的调用行新签名与 `loadError: null`。另有一个新用例 `page_scripts_have_no_empty_branch_bodies`（`static/js` 全目录没有空的分支体——`if (…) {` / `else {` 之后紧跟 `}`；只看结构，不认语义；T1 任务审查处置·二加的，配变异 GA17）。`state_writes` 认复合赋值与自增自减（同上，Ruling R-26-8；配变异 GA18）。随动的既有断言：`a_failed_first_load_renders_an_empty_state_instead_of_the_skeleton` 里 `emptyState` 的签名、判据两条与四个详情页的调用行（意图不变，字面随改写）。

**动手之前的探针**（读数落控制目录，写进 §六）：普通用户的会话逐个打开十三个路由，记每个主读的状态码——哪些页面对非超管是真实的 403（至少用户页：批 N 二十四级规格 §一 记了用户详情页对非超管是真实 403），夹具手法以读数为准。

**浏览器流程**（页面套件新段，排在存量流程之前——批 N 二十五级的教训：实现回退时存量流程会先超时中止）：

| 流程 | 覆盖 | 断言要点 |
|---|---|---|
| L1 首次加载答 500 | 十三个路由各一条 | 页面主体是「加载失败」空态；骨架 0、没有转圈；横幅带原因；不是各页的「暂无」 |
| L2 首次加载答 403 | 十三个路由各一条（改写）+ 真实 403 的 5 页（普通用户会话：acl / audit / system / users / webhooks——探针读数见 §六） | 空态是「无权查看」；骨架 0；横幅带服务端原话 |
| L3 首次加载答 404 | users 一条 | 列表没有「未找到」这一态——「加载失败」 |
| L4 重取留旧行 | memories / transcripts / handoffs / entities / audit / search（都有服务端的筛选表单） | 扣住重读：旧行在、骨架 0、`lt-refetch` + `aria-busy`、没有空态与横幅；放行之后遮罩撤掉、行在 |
| L5 重取失败留旧行 | 同上六页（500）；memories 另跑一条 403 | 旧行还在（行数不变）、骨架 0、没有空态、横幅带原因 |
| L6 重取答 401 | memories / search | 跳转前的快照：旧行在、遮罩在、没有空态、横幅没显示 |
| L7 首次加载答 401 | 三种渲染形态各一页（users / profile / search） | 快照：骨架在、没有空态、横幅没显示 |
| L8 检索换词 | search | 第二个词的重读被扣住时，第一个词的命中留在屏上（遮罩之下）；放行之后换成新命中 |
| D1 重读之后版本对比收起 | 记忆详情页（沿批 N 二十四级 §七-4 / 二十五级 §七-3） | 展开一行版本对比（`tr.diff-row` 在）→ 置顶开关触发重读：扣住期间旧行在、对比已收起；落地之后仍收起 |
| L9 检索页首屏 | search | 不带 `q` 打开：检索框之下恰一张提示卡、没有骨架与命中、页面主体的文本里没有字面 `null`（T1 任务审查处置·一补的——渲染分叉的第一支曾被写成空分支） |

控制台套件镜像三条（同样的 harness 夹具）：C1 首次加载答 500（users）、C2 非超管打开用户页的真实 403、C3 重取失败留旧行（memories）。随动的既有流程：`suite-console.cjs:2693-2695` 与 `suite-pages.cjs:1725-1726` 的两条 403 流程改期望「无权查看」。

**变异预登记**（浏览器级前端变异，在代码尖端上跑；判决 = 套件 rc≠0 且红的恰是预登记的那一组）：

| 变异 | 改什么 | 预期红 | 备注 |
|---|---|---|---|
| FL1 | `loadView` 的判据去掉 `&& !state.loaded` | L5、C3 | 重取失败出空态顶掉旧行 |
| FL2 | `emptyState` 去掉 403 支路 | L2 的十三条、C2，加两条随动的 403 流程 | |
| FL3 | `loadView` 的失败支路改成回骨架 | L1 / L2 / L3、C1 / C2 | 「首次加载失败停在骨架上」的回退 |
| FL4 | `users.js` 的渲染改回三元 | L1 / L2 / L3 的 users 条 | 单页回退 |
| FL5 | memories 的回调里补一句 `state.rows = rows;`、返回值照旧 | 浏览器级**预期存活** | 证的是守卫 (c) 的判别力（页面级流程没有并发的重读） |
| FL6 | `load` 的 401 支路改成落地（记错误、复位、出横幅） | L6 / L7，加批 N 二十五级的 401 流程 | 修前在列表页上存活的那一种；与上一批的 M6 是同一处改动，整批只跑一次、两处记 |
| FL7 | `search.js` 的 `run()` 在 `load` 之前清掉 `state.hits` / `state.graphHits` | L8 | 换词即清旧命中 |
| FL8 | audit 的 `fetchPage` 改回直接写 `state` | 浏览器级**预期存活** | 证的是守卫 (f) |
| FL9 | 删 `memory-detail.js` 的 `state.openDiff = null;` | D1 | 批 N 二十四级起预期存活的那一条，本批补上断言 |
| FL10 | `search.js` 渲染分叉的第一支改回空分支（提示卡的赋值落到够不着的一支上） | L9 | T1 任务审查处置补的 |

守卫变异：表里 (a)–(g) 的每一条、`common.js` 与详情页那几条各配一条（GA1–GA22），判决 = 失败的测试函数恰等预登记；表见 §六。

### T2：助手收尾

**动手之前的探针**：bfcache 真实往返（§三-9 的口径）——摘掉 `--disable-back-forward-cache` 另起浏览器，对真 serve 做二十次「列表页 → 离开 → 后退」，记 `pageshow.persisted`、恢复后有没有重发主读、帧是不是离开前的那一帧；另做「清 cookie → 列表页读答 401 → 落到登录页 → 后退」若干次，记恢复出来的那一帧。

**守卫**（随 `a_reload_keeps_the_old_row_and_drops_stale_completions` 的字面改写与新增）：`load` 的重取分支有 `body.inert = true;`、`settle()` 里有 `body.inert = false;`；`export const refetchOnRestore = (reload) =>` 的字面；十七个页面模块各有恰一处 `refetchOnRestore(`；`app.css` 的 `::before` 是 `position: fixed`、`.lt-content:has(> .lt-refetch)` 整段光标规则；实体页 `reload()` 收尾的三行（落地后重取展开行的详情；重读失败或那一行已不在清单里时收起——整分支终审处置补的，配 GA20–GA22）。

**浏览器流程**（页面套件，接在 T1 的新段之后、存量流程之前）：

| 流程 | 断言要点 |
|---|---|
| I1 重取期间键盘进不来 | memories 与记忆详情页各一条：重读被扣住时 `#page-body` 带 `inert`、对它里面的按钮 `focus()` 不生效（`document.activeElement` 不在 `#page-body` 里）、连按 Tab 焦点不落进去；放行之后 `inert` 撤掉、`focus()` 生效 |
| I2 恢复后重验 | memories：扣住下一次主读 → 派发合成的 `pageshow`（`persisted: true`）→ 扣住发生（重读起了）、旧行加遮罩 → 放行 → 落地；`persisted: false` 的那一次不起重读；会话详情页一条：恢复后提炼产出跟着重取；个人设置页一条（T2 任务审查处置·三补的）：重读被扣住时旧档案（编辑表单卡）留在屏上、不是骨架，读数里另记未提交草稿的去向（§三-15）；实体页三条（整分支终审处置补的）：展开一行之后恢复，列表落地时那一行重画成占位、随后详情重取（那条读恰多发一次）、展开行还在且里面不是转圈；重读失败时展开行收起、旧行与横幅照留；那一行已不在清单里（重读的应答里摘掉它）时落地后没有展开行、之后再回到清单里不自己重新展开 |
| I3a 401 早退的那一帧在恢复时得到补跑（首次加载） | 首次加载答 401（users）、跳转被卸载前对话框拦下（`beforeunload` + 取消 = 用户按 Esc 的那一帧）→ 停在骨架上（没有空态、没有横幅）→ 派发 `persisted: true` 的 `pageshow` → 骨架换成内容 |
| I3b 同上（重取） | 重读答 401（memories）、跳转同样被拦下 → 旧行加遮罩带 `inert` 留在屏上 → 恢复 → 重读落地、遮罩与 `inert` 撤掉（规格初稿把两件事写在同一行——`inert` 只在重取分支置，Ruling R-26-4） |
| I4 转圈与光标 | 矮视口（高 160）下的长页面：扣住重读、滚到页尾，转圈（`::before`，经 CDP `DOM.getBoxModel` 取伪元素的盒）的中心落在视口里；指针落点元素（命中穿过 `#page-body` 落到 `.lt-content`）的 computed cursor 是 `progress`（规格初稿写的是 `::after` 上的光标，Ruling R-26-2 / R-26-3） |
| I5 bfcache 真实往返 ×2 | 另一个浏览器（harness 的 `bfcacheBrowser`）：列表页 → 离开 → 后退——同一份文档、`pageshow.persisted = true`、主读恰重发一次、旧行留到落地、遮罩与 `inert` 撤掉；清 cookie → 重读答 401 → 登录页 → 后退——恢复出那一帧之后再答 401、再去登录页（Ruling R-26-6）。这一段的三次硬导航都走软路：等不到就两条落红并带导航记录与在途请求，不抛（Ruling R-26-11） |

批 N 二十五级「重取不画骨架」那条流程里的 `hit` 读数（置顶按钮中心的命中）随 `inert` 改：命中不再落在 `#page-body` 上，而是穿到它的父级 `.lt-content`（期望 `hit.el === "lt-content"`），另加一条「落点上的光标是 `progress`」（Ruling R-26-3）——意图（遮罩挡住指针）不变。

**变异预登记**：

| 变异 | 改什么 | 预期红 |
|---|---|---|
| FM1 | `load` 里删 `body.inert = true;` | I1、I3b（I3a 是首次加载那一帧，走不到重取分支） |
| FM2 | `settle()` 里删 `body.inert = false;` | I1（放行之后 `focus()` 不生效）、I2 / I3 的后半 |
| FM3 | `refetchOnRestore` 去掉 `e.persisted` 判定 | I2（`persisted: false` 也起了重读） |
| FM4 | 删 memories 的 `refetchOnRestore(reload);` | I2 |
| FM5 | `::before` 改回 `position: absolute` | I4 |
| FM6 | 删 `cursor: progress` | I4 |
| FM7 | 个人设置页的 `reload()` 去掉首载判定（恢复 / 重取也先画骨架） | I2 个人设置页 | T2 任务审查处置补的 |
| FE1 | `entities.js` 列表落地后不重取展开行的详情（收尾的第二行改成 `void open;`） | I2 实体页的成功条 | 整分支终审处置补的；与守卫变异 GA20 是同一处改动 |
| FE2 | 重读失败时不收起展开行的占位（第三行的条件尾加 `&& false`——裸文本形态 `landed \|\| state.loadError !== err0 && false`，`&&` 结合更紧、等价于 `landed`） | I2 实体页的重读失败条 | 同上（GA21） |
| FE3 | 那一行已不在清单里时不收起展开态（第三行去掉 `landed \|\| `） | I2 实体页的「那一行已不在清单里」条 | 同上（GA22） |

批 N 二十五级的十一条前端变异（M1–M11）与守卫变异在本批的代码尖端上整批重跑，预期红集按处置之后的套件重新对一遍：M11（遮罩不挡点击）在浏览器级改判为**预期存活**——置 `inert` 之后遮罩已不是指针屏障（「遮罩挡指针」这一条改由守卫字面与 I4 / 「详情页重取」的命中读数证）；M6 与 FL6 是同一处改动。整分支终审处置补 FE1 / FE2 / FE3（实体页落地后不重取详情 / 重读失败不收起占位 / 那一行已不在清单里不收起 → 实体页那三条）；守卫变异表见 §六。

**文档**：`docs/testing` 两语——页面套件 / 控制台套件的描述句与本批的预期数字；`docs/milestones` 两语——批次行与标题的日期区间。

## 五、对标（产品事实取一手出处；2026-12-25 取页核过原句，取页留档在批次控制目录的 `bench/`）

1. **旧内容留到新数据到**——TanStack Query「Placeholder Query Data」（`/tmp/lt-n26-ctrl/bench/tsq-placeholder.html`）：`When the QueryKey changes, e.g. from ['todos', 1] to ['todos', 2], we can keep displaying "old" data instead of having to show a loading spinner while data is transitioning from one Query to the next.` 本仓改前：列表页每次重读都画骨架。修正：助手重取分支（批 N 二十五级）接进十三个列表页，渲染分叉收成 `loadView`（§二-1；L4 / L5 / L8）。
2. **回到页面即重验**——TanStack Query「Window Focus Refetching」（`bench/tanstack-focus.html`）：`If a user leaves your application and returns and the query data is stale, TanStack Query automatically requests fresh data for you in the background.` 本仓改前：后退回来是离开前的那一帧，401 早退的那一帧是坏的。修正：`refetchOnRestore`（§二-5.2；I2 / I3）。差别：那边按陈旧度判、这边没有陈旧度概念，一律重跑；那边的数据不变时组件不重渲染、重取在后台进行，这边每次重取（含恢复重验）都整块重写页面主体并置 `inert`（§三-15；前半句是按 TanStack Query 文档的结构共享〔structural sharing〕推的，本批没有取页核原句）。
3. **bfcache 是什么**——MDN 术语表（`bench/mdn-bfcache.html`）：`The back/forward cache, or bfcache, is a performance-enhancing feature available in modern browsers that enables instant back and forward navigation between previously-visited pages. It does this by storing a complete snapshot of a page as the user navigates away from it` 与 `The snapshot contains the entire page in memory, including the JavaScript heap; in-progress code is paused when the user navigates away and resumed when they return to the page.`；`pageshow`（`bench/mdn-pageshow.html`）：`Returning to the page using the browser's forward or back buttons (including when restored from the bfcache).`，另有提醒 `Despite the name, the pageshow event does not fire when the page is actually shown to the user.`（后台标签页打开、预渲染也发——所以恢复后的重验不该出横幅打扰：重验走的是页面自己的加载函数，失败才有横幅，与本页刷新同义）。
4. **403 的语义**——MDN（`bench/mdn-403.html`）：`This status is similar to 401, except that for 403 Forbidden responses, authenticating or re-authenticating makes no difference. The request failure is tied to application logic, such as insufficient permissions to a resource or action.` 本仓改前：403 与 5xx 同说「加载失败」。修正：第三个键「无权查看」（§二-1；L2）。Ant Design 的 Result 组件给 403 的现成文案是 `Sorry, you are not authorized to access this page.`（`bench/antd-result.html`；本前端沿它的交互语汇）——空态里取短句「无权查看」/ `No permission to view`，与服务端原话（横幅）合起来是完整的说明；不出它那种整页 Result（带「返回」的出路仍待裁定，§三-4）。
5. **`inert`**——MDN（`bench/mdn-inert.html`）：`When an element is inert, it along with all of the element's descendants, including normally interactive elements such as links, buttons, and form controls are disabled because they cannot receive focus or be clicked.` 与 `An inert element, along with its descendants, gets removed from the tab order and accessibility tree.`；可达性提醒 `By default, there is no visual way to tell whether or not an element or its subtree is inert.` 本仓改前：重取期间只有遮罩，键盘进得来。修正：重取分支置 `inert`（§二-5.1；I1）——既有的遮罩与转圈就是那句提醒要的视觉提示。
6. **光标**——MDN `cursor`（`bench/mdn-cursor.html`）：`progress The program is busy in the background, but the user can still interact with the interface (in contrast to wait).` 本仓改前：遮罩上没有光标语义。修正：`cursor: progress`（§二-5.3；I4）——选它不选 `wait`，因为侧栏与顶栏在重取期间照常可用。
7. **加载态防闪烁**——Ant Design Spin（`bench/antd-spin.html`）：`delay Specifies a delay in milliseconds for loading state (prevent flush)`。本仓的骨架与重取遮罩都是立即出现，没有延迟。不跟：本地服务的重取通常几十毫秒（批 N 二十五级规格 §七-12 的读数），要不要给遮罩加延迟先量重取耗时的分布再议（§七）。
8. **没取到的**：web.dev 的 bfcache 篇与 Chrome 开发者文档的 bfcache 篇今天连接超时；React Router 文档的 `useRevalidator` 页（`api/hooks/useRevalidator`）里没有 bfcache 的句子——「框架路由器在 `pageshow(persisted)` 时重验」是推断，不引原句。

## 六、门与审查链

**门与审查链（终态）**（按验收分级——本批只动前端、验证脚本与文档，没有动 store 契约 / 迁移 / types / 工具链，不跑全量门。留档尖端：分级门跑了两次——第一次在 `dd605991` 上，第二次取自整分支终审处置的提交之前的工作树（即 `2ebe37e2` 的树）；浏览器级全套五次，分别在 T0 / T1 / T2 / T2 审查处置·三 / 整分支终审处置的提交之前的工作树上（即 `8ef4fe4e` / `81eca732` / `f49aae8c` / `d54f2e7c` / `2ebe37e2` 的树）；浏览器级变异的终轮与守卫变异都取自 `2ebe37e2`。这是本批在分支尖端上的门，不是为合并跑的。）

1. **提交链**（基线 main `5b0624d7` 之后、收口之前 9 笔，单线、没有合并提交；与 main 的 merge-base = `5b0624d7`——main 自本批开工以来没有前进）：`5d5955f0` 规格 → `8ef4fe4e` T0 → `81eca732` T1 → `f49aae8c` T2 → `07a196ae` T1 审查处置·一 → `47ddd7c8` T1 审查处置·二 → `d54f2e7c` T2 审查处置·三 → `dd605991` 处置·三·补 → `2ebe37e2` 整分支终审处置。规模：26 个文件 +1941 / −435，其中生产代码（`static/`）20 个文件 +253 / −258。体量（按换行计数，基线 → `2ebe37e2`）：`tests/static_ui.rs` 2642 → 2980、`suite-pages.cjs` 3311 → 4064、`suite-console.cjs` 2736 → 2737、`run.cjs` 495 → 638、`common.js` 707 → 724、`i18n.js` 2138 → 2140。

2. **TDD**（浏览器级；dev 形态；每一条红都逐条对过「红的是不是预期的那种红」）：
   - **动手之前的两个探针**（§四 的 T1 / T2 各要求一个；读数落批次控制目录的 `t1-probe1.out` / `t2-probe3.out` 与 `t2-probe1.out`）。① 非超管逐页的状态码：超管会话里十三个路由的主读全部 200；页面路由对普通用户也答 200，普通用户真实答 403 的是五页的主读——`/app/acl`（`/api/acl`、`/api/users`、`/api/teams`、`/api/projects` 四条都 403）、`/app/audit`（`/api/audit`）、`/app/system`（`/api/system/config` 与 `/api/system/backup`）、`/app/users`（`/api/users`）、`/app/webhooks`（`/api/webhooks`；服务端原话是「forbidden for scope users as admin」——范围名写成了 users，§七-20），其余八页对普通用户 200；修前这五页的画面相同：骨架 2 + 转圈 1 + 横幅「HTTP 403 forbidden for scope X as admin」。L2「真实 403」的五条按这份读数定路由。② bfcache 真实往返（完整 Chromium 的新无头模式，引擎 156.0.8078.4）：「记忆列表页 → 离开（整页导航去个人设置页）→ 后退」二十次全部 `恢复=/app/memories | 同一份文档=true | pageshow=[false,true] | pagehide=1 | 恢复后主读=0`（`goBack` 7–17 毫秒；修前恢复出来的是离开前的那一份文档、回来之后不重发主读）；「清 cookie → 筛选提交起重读、答 401 → 落到登录页 → 后退」五次全部 `登录页=/app/login?notice=token | 后退后=/app/memories | pageshow=[false,true] | 骨架=0 | 行=4 | 遮罩=true | 横幅=none`（修前停在 401 早退的那一帧上）；主文档响应头 `cache-control: no-cache`。headless shell（套件缺省的浏览器）上同样的二十次全是新文档（`同一份文档=false | pageshow=[false] | 恢复后主读=1`——playwright-core 的默认开关 `--disable-back-forward-cache` 起作用）。
   - **T0** 只动验证脚本，没有红：全套 `--build` 在 T0 提交之前的工作树上 963 / 963（源码树形态页面 237、OAuth 59、控制台 185，发布形态替身沙箱自检 1、页面 237、OAuth 59、控制台 185），与批 N 二十五级尖端逐段同数——夹具收进 harness 没有改变任何一条断言的结果。
   - **T1** 红（HEAD `8ef4fe4e` + 未提交 4，产品代码未动）：dev 形态 484 / 541（红 57：L1 × 13、L2 × 13、真实 403 × 5、L3 × 1、L4 × 6、L5 × 7、L6 × 2、L7 × 3、L8 × 1，随动的 2 条 403 流程，控制台镜像 C1–C3 共 3 条；另加 1 条我写错的夹具断言——交接单的创建答 201 不是 200，当场订正。读数与「修前事实」逐条吻合：首次加载失败是骨架（users 2 条、memories 3 条）+ 转圈 1、页级空态 null；重读被扣住时画面是骨架（行数掉到 0）；读答 401 时横幅先出「未登录（跳转登录页）」；检索换词先清命中。D1 在修前是绿的——它钉的是既有行为，红集在变异 FL9 上）；守卫 48 / 2（红在新用例与随动的旧用例）。绿：守卫 50 / 0；全套 `--form both` 在 T1 提交之前的工作树上 1083 / 1083（源码树形态页面 292、OAuth 59、控制台 190，发布形态替身沙箱自检 1、页面 292、OAuth 59、控制台 190）。
   - **T2** 红（HEAD `81eca732` + 未提交 3）：第一遍 dev 形态 544 / 554（红 10），第二遍只跑页面套件 295 / 305（红 10）；守卫 49 / 2（红在 `load` 的字面随动的那条与新用例）。绿：守卫 51 / 0；全套第一次 1107 / 1109（2 条红——恢复标记读的是 `window` 上的变量，活不过那次导航；改成读页面上留下来的标记），第二次 1109 / 1109（源码树形态页面 305、OAuth 59、控制台 190，发布形态替身沙箱自检 1、页面 305、OAuth 59、控制台 190）。
   - **三次审查处置**：T1 审查处置·一——红：守卫 50 / 1（红在新加的字面）、页面套件 305 / 306（红 1 条，恰是 L9）；绿：守卫 51 / 0、页面套件 306 / 306。处置·二（新守卫 `page_scripts_have_no_empty_branch_bodies`、`state_writes` 认复合赋值与自增自减）没有独立的行为断言——红绿 = 变异 GA18 的「补之前存活、补之后被杀」（它把回调里的旁路写入换成复合赋值 `state.rows += rows;`：处置·二之前守卫 51 / 0 存活、之后 51 / 1、红在列表页守卫）；守卫 52 / 0。T2 审查处置·三——红：页面套件 304 / 308（4 条红：个人设置页那条读出骨架、一次性演示变异〔登录地址指向没人监听的端口 9〕带来的真实往返两条与该页面键的收尾）；绿：全套 `--form both --build` 1115 / 1115（源码树形态页面 308、OAuth 59、控制台 190，发布形态替身沙箱自检 1、页面 308、OAuth 59、控制台 190）、守卫 52 / 0（第一次 51 / 1——红在控制器自己写错的守卫字面上：实现里 `reload` 的开头带一行注释而字面没带它；改成去注释取函数体）。
   - **整分支终审处置**——红（HEAD `2ebe37e2~1` + 未提交 2，实现未改）：页面套件 308 / 311（红 3 条，恰是实体页三条：成功条 `dgets:0`、`filled:false`；重读失败那条展开行留着转圈；第三条 `after.detail:true`——留着的展开态把回到清单里的那一行重画成占位）；绿：页面套件 311 / 311、守卫 52 / 0。

3. **源码标记守卫**（`crates/lingtai-server/tests/static_ui.rs`）：新增三个用例——`list_pages_load_through_the_shared_helper`（十三个列表页模块：`state` 里声明 `loadError: null`、从 `init()` 的返回对象解构 `load`、import `loadView`、经 `load` 加载且回调只返回结果、兜底复位行与加载函数里的 `guard(` 归零、渲染经 `loadView`；audit / review 的局部取数函数；检索页提示卡所在的分支；个人设置页 `reload` 的首载判定；实体页 `reload()` 收尾的三行；另钉 `emptyState` 的签名与判据、`loadView` 的体、`i18n.js` 的 `common.noperm` 两表、四个详情页的调用行）、`a_page_revalidates_when_restored_from_the_back_forward_cache`（`refetchOnRestore` 的导出字面、十七个页面模块各恰一处登记）、`page_scripts_have_no_empty_branch_bodies`（`static/js` 全目录没有空的分支体）。随动的既有用例：`a_failed_first_load_renders_an_empty_state_instead_of_the_skeleton`（`emptyState` 的签名与判据、四个详情页的调用行）、`a_reload_keeps_the_old_row_and_drops_stale_completions`（`load` 的重取分支与 `settle()` 里的 `inert`、`app.css` 的重取样式）。`static_ui` 目标现 52 条。判别力由守卫变异证（第 6 条）。

4. **分级门**（按改动面；这是本批在分支尖端上的分级门，不是全量门）。跑了两次。**第一次**在 `dd605991` 上：fmt `--check` rc=0、clippy（workspace、`-D warnings`）rc=0、`cargo test -p lingtai-server --all-targets` 58 个目标 770 / 0 / 0（12:50:09 → 12:57:45，456 秒）。**第二次**在整分支终审处置的提交之前的工作树（即 `2ebe37e2` 的树）上：fmt rc=0、clippy rc=0、同一条命令 58 个目标 770 / 0 / 0（14:23:19 → 14:31:14，475 秒）。读数 = 上一批的 767 + 本批新增的 3 条。

5. **浏览器级全套**（`scripts/ui-verify.sh --build`，两种交付形态 × 三套件 + 沙箱自检）：T0 963 / 963（与上一批尖端逐段同数）→ T1 1083 / 1083 → T2 1109 / 1109 → T2 审查处置·三 1115 / 1115 → 整分支终审处置 1121 / 1121（14:10:47 → 14:21:19；源码树形态页面 311、OAuth 59、控制台 190，发布形态替身沙箱自检 1、页面 311、OAuth 59、控制台 190；两种交付形态逐段同数）。页面套件从 237 条到 311 条：净增 74 = 本批新写的 67 条断言 + 2 条改名 + 7 条新页面键的收尾断言（T0 的夹具收进 harness 不增减）。控制台套件从 185 条到 190 条：镜像三条、1 条改名、2 条收尾。两条真实往返依赖完整 Chromium（harness 的 `bfcacheBrowser` 用 `channel: "chromium"`、摘掉 playwright-core 缺省的 `--disable-back-forward-cache`；`LINGTAI_UI_CHROMIUM` 设了就用那个可执行文件——指向 headless shell 时往返不走缓存、这两条红；浏览器起不来把原因记进该页面键的收尾断言，不静默跳过）。

6. **变异核验**（每条新断言都配「修前存活」的变异并实跑；判决器的预登记在实跑之前落笔）：
   - **浏览器级前端变异**（dev 形态；每条变异落进工作树、跑完复原，跑批器在每条之前断言工作树干净）。终轮在 `2ebe37e2` 上整批跑：14:39:16 → 16:41:46（整批实跑 45 次套件运行；M6 与 FL6 是同一处改动——只跑 FL6，判决表里 2 组读的是 FL6 的读数），对照同一尖端上的绿读数（页面套件 311 / 311、控制台套件 190 / 190）。判决 = 套件 rc≠0 且红的恰是预登记的那一组（多一条、少一条都算判决不过）；FM2 / M3 / M8 是连锁类（一次重取之后同一文档上的用户级操作全部点不动，或重取的结果不再落地），要求核心集全红、多出来的红逐条归因。**47 组（31 条变异）：killed 41、预期存活 6、判决不过 0。** 预期存活的三条：FL5 / FL8 证的是守卫 (c) / (f) 的判别力（页面级流程没有并发的重读），M11（遮罩不挡点击）在置 `inert` 之后已不是指针屏障——「遮罩挡指针」这一条由守卫字面与命中读数证。
     - **预登记订正**（提交态的读数上四组；订正前的判决输出留档 `fm-judge-final.out`——那一次判决器判到 36 组、其中 9 组判决不过，走到别名 M6 那一条才炸，其后的 M7–M11 没有判到、判决书没有写成）：多出来的红逐条对过断言条件与读数，都是同机理的相邻断言——FL4 × pages 加 users 的真实 403 一条（users 的渲染改回三元，那一页也停在骨架）；FL7 × pages 加 search 的「重取 / 重取失败 / 重取答 401」三条（`run()` 在 `load` 之前清命中，扣住 / 失败 / 401 那一帧命中数都是 0）；FM3 × pages 加六条（`pageshow` 不认 `persisted`，首次加载那一次 `pageshow` 也起重读：401 早退的首次加载那一帧被第二次读换成内容；详情页首次加载答 500 / 403 的第二次读照常成功、空态不出；归档面两条「加载时落进一次写」的夹具按「加载期间恰一次读」扣住版本链 / 行读，第二次读让置顶再落一条快照，按条数立的三个条件不成立）；M2 × pages 加两条（上一批的「版本对比收起」条件里读 `refetch`；「置顶：只看置顶」的等待条件认 `.lt-refetch`，类名不出现时等待空过、读到上一次筛选的行——这一条是时序性的红）。订正之后四组红的恰是预登记的那一组。重排变体实跑之后又订正四处：M3 × pages 的 L5 只钉读遮罩的六条——memories 重取答 403 那一条的条件不读遮罩，M3 动不到它（原登记的是整组七条）；M8 × pages 的实体页三条全红——夹具头一步是筛选提交起的重读，结果不落地、筛选后的清单是空的（原只推了第三条的一半）；M1 × pages 加「转圈与光标」（重取期间是骨架，长页面不在了）；M10 × console 加镜像的那一条（重读失败出空态顶掉旧行）。
     - **套件在核心断言之前中止的 8 组**：本批让十三个列表页都走 `load`，连锁类 / 骨架类变异的波及面跟着扩大到列表页。提交态的套件里，本批三段排在 super 段之后——FM2 / M3 / M8 × pages 在 super 段的实体页点行上先超时中止（读数的第 28 / 28 / 28 条），M1 / M10 × pages 在 T2 的 `focusProbe` 夹具上抛 `TypeError`（骨架之下页头按钮与页面主体里的按钮都不在；读数的第 94 / 94 条），核心集都只红到一部分。页面套件的 5 组另取补充证据——不入库的重排变体（super 段挪到三段之后 + `focusProbe` 三处 `.focus()` 空值安全，断言代码不动；变体自己的绿读数 311 / 311——纯块搬动在绿路径上没有数据耦合；第一版变体只改了起点控件的两处，M1 / M10 之下页面主体里的第一个按钮那一处照样抛——整批在第二版上重跑，第一版的六份读数改名留档；17:24:19 → 17:47:01 共 6 次套件运行）：被判区域〔super 段第一条之前的断言〕里核心集全红——连锁类的多红逐条归因（判决表「红集」一列记着条数），精确类的没有别的红。控制台套件的 3 组只有套件中止的读数：点名的那条是上一批的断言、排在绿读数的第 160 / 190 条，中止在读数的第 99 / 99 / 11 条——它在上一批终轮对 M3 / M8 各恰好红这一条（判决书 `fm-verdict-4c7b2064.md`，取自上一批的尖端：M3 × console 184 / 185、M8 × console 184 / 185）；本批尖端上它没有被观察到。提交态的段序、`focusProbe` 的空值安全与 super 段那一处硬点击记 §七-23（Ruling R-26-19）。
     - **整批被后台时限停过一次**：整批在最后一条（M11 × pages）跑到一半时被后台的两小时时限停掉——停批时工作树里留着 M11 的变异体（`app.css`），拿 HEAD 的内容写回、核干净之后把 M11 的两套件单独补跑（循环体与跑批器相同，读数与日志照原样落）；被停的那一份未完成读数改名留档。FE1 / FE2 / FE3 与 GA20 / GA21 / GA22 是同一处改动（实体页 `reload()` 收尾的三行各改一行）：FE1 落地后不重取详情；FE2 重读失败不收起占位——施的是裸文本形态 `landed || state.loadError !== err0 && false`（`&&` 结合更紧，等价于 `landed`；括号形态是另一条变异，没有配）；FE3 那一行已不在清单里不收起。浏览器级各红实体页那三条里的一条，守卫级红列表页守卫。

   | 编号 | 变异 | 套件 | 判决 | 套件读数 | 红集 |
   |---|---|---|---|---|---|
   | FL1 | loadView 的判据去掉 `&& !state.loaded`（重取失败也出空态） | pages | **killed** | 303 / 311 | 红的恰是预登记的 8 条 |
   | FL1 | loadView 的判据去掉 `&& !state.loaded`（重取失败也出空态） | console | **killed** | 189 / 190 | 红的恰是预登记的 1 条 |
   | FL2 | emptyState 去掉 403 支路 | pages | **killed** | 292 / 311 | 红的恰是预登记的 19 条 |
   | FL2 | emptyState 去掉 403 支路 | console | **killed** | 188 / 190 | 红的恰是预登记的 2 条 |
   | FL3 | loadView 的失败支路改成回骨架 | pages | **killed** | 279 / 311 | 红的恰是预登记的 32 条 |
   | FL3 | loadView 的失败支路改成回骨架 | console | **killed** | 188 / 190 | 红的恰是预登记的 2 条 |
   | FL4 | users.js 的渲染改回三元（失败态照画内容） | pages | **killed** | 307 / 311 | 红的恰是预登记的 4 条 |
   | FL4 | users.js 的渲染改回三元（失败态照画内容） | console | **killed** | 188 / 190 | 红的恰是预登记的 2 条 |
   | FL5 | memories 的回调里补一句直接写 state、返回值照旧 | pages | **存活（预期）** | 311 / 311 | 预期存活：套件全绿 |
   | FL5 | memories 的回调里补一句直接写 state、返回值照旧 | console | **存活（预期）** | 190 / 190 | 预期存活：套件全绿 |
   | FL6 | load 的 401 支路改成落地（记错误、复位、出横幅） | pages | **killed** | 301 / 311 | 红的恰是预登记的 10 条 |
   | FL6 | load 的 401 支路改成落地（记错误、复位、出横幅） | console | **killed** | 187 / 190 | 红的恰是预登记的 3 条 |
   | FL7 | search.js 的 run() 在 load 之前清掉旧命中 | pages | **killed** | 307 / 311 | 红的恰是预登记的 4 条 |
   | FL8 | audit 的 fetchPage 改回直接写 state | pages | **存活（预期）** | 311 / 311 | 预期存活：套件全绿 |
   | FL8 | audit 的 fetchPage 改回直接写 state | console | **存活（预期）** | 190 / 190 | 预期存活：套件全绿 |
   | FL9 | 删 memory-detail.js 的 `state.openDiff = null;` | pages | **killed** | 310 / 311 | 红的恰是预登记的 1 条 |
   | FL10 | 检索页渲染分叉的第一支改回空分支（提示卡的赋值落到够不着的一支上） | pages | **killed** | 310 / 311 | 红的恰是预登记的 1 条 |
   | FM1 | load 里删 `body.inert = true;` | pages | **killed** | 304 / 311 | 红的恰是预登记的 7 条 |
   | FM2 | settle() 里删 `body.inert = false;` | pages | **killed** | 27 / 28 | 提交态套件在第 28 条中止（核心集红 0 / 10 条）；重排变体上核心集 10 / 10 条红 |
   | FM2 | settle() 里删 `body.inert = false;` | console | **killed（套件中止）** | 98 / 99 | 这个套件没有点名断言；套件因变异中止（第 99 条） |
   | FM3 | refetchOnRestore 去掉 `e.persisted` 判定 | pages | **killed** | 303 / 311 | 红的恰是预登记的 8 条 |
   | FM4 | 删 memories 的 `refetchOnRestore(reload);` | pages | **killed** | 307 / 311 | 红的恰是预登记的 4 条 |
   | FM5 | 转圈 `::before` 改回 `position: absolute` | pages | **killed** | 310 / 311 | 红的恰是预登记的 1 条 |
   | FM6 | 删忙碌光标规则 | pages | **killed** | 309 / 311 | 红的恰是预登记的 2 条 |
   | FM7 | 个人设置页的 reload 去掉首载判定（恢复 / 重取也先画骨架） | pages | **killed** | 310 / 311 | 红的恰是预登记的 1 条 |
   | FE1 | 实体页列表落地后不重取展开行的详情（占位转圈留着） | pages | **killed** | 310 / 311 | 红的恰是预登记的 1 条 |
   | FE2 | 实体页这一次重读失败时不收起展开行的占位 | pages | **killed** | 310 / 311 | 红的恰是预登记的 1 条 |
   | FE3 | 实体页那一行已不在清单里时不收起展开态（留着——那一行之后回到清单里时自己重新展开） | pages | **killed** | 310 / 311 | 红的恰是预登记的 1 条 |
   | M1 | 重取也置 loading = true（重取被当成首次加载，画骨架） | pages | **killed** | 84 / 94 | 提交态套件在第 94 条中止（核心集红 9 / 19 条）；重排变体上核心集 19 / 19 条红，区域内没有别的红 |
   | M1 | 重取也置 loading = true（重取被当成首次加载，画骨架） | console | **killed** | 189 / 190 | 红的恰是预登记的 1 条 |
   | M2 | 重取不加 lt-refetch | pages | **killed** | 289 / 311 | 红的恰是预登记的 22 条 |
   | M2 | 重取不加 lt-refetch | console | **killed** | 189 / 190 | 红的恰是预登记的 1 条 |
   | M3 | 落地时不撤 lt-refetch | pages | **killed** | 27 / 28 | 提交态套件在第 28 条中止（核心集红 0 / 28 条）；重排变体上核心集 28 / 28 条红 |
   | M3 | 落地时不撤 lt-refetch | console | **killed（套件中止）** | 98 / 99 | 套件在点名的断言之前中止（第 99 条；点名 1 条里红 0 条）——只有中止读数，点名断言没被观察到 |
   | M4 | 成功分支不判过期（先起的晚到成功照样并入） | pages | **killed** | 309 / 311 | 红的恰是预登记的 2 条 |
   | M5 | 失败分支不判过期（401 分支留着；先起的晚到失败照样落地） | pages | **killed** | 310 / 311 | 红的恰是预登记的 1 条 |
   | M6 | 去掉 401 分支（401 当普通失败落地） | pages | **killed** | 301 / 311 | 红的恰是预登记的 10 条 |
   | M6 | 去掉 401 分支（401 当普通失败落地） | console | **killed** | 187 / 190 | 红的恰是预登记的 3 条 |
   | M7 | 序号不自增（每次加载都置回 0——没有一次完成会被认成过期） | pages | **killed** | 308 / 311 | 红的恰是预登记的 3 条 |
   | M8 | 重取不并入 fn 的结果 | pages | **killed** | 27 / 28 | 提交态套件在第 28 条中止（核心集红 0 / 6 条）；重排变体上核心集 6 / 6 条红 |
   | M8 | 重取不并入 fn 的结果 | console | **killed（套件中止）** | 9 / 11 | 套件在点名的断言之前中止（第 11 条；点名 1 条里红 0 条）——只有中止读数，点名断言没被观察到 |
   | M9 | unauth() 不挂 status | pages | **killed** | 302 / 311 | 红的恰是预登记的 9 条 |
   | M9 | unauth() 不挂 status | console | **killed** | 187 / 190 | 红的恰是预登记的 3 条 |
   | M10 | 成功后不置 loaded（之后的加载仍被当成首次） | pages | **killed** | 77 / 94 | 提交态套件在第 94 条中止（核心集红 16 / 29 条）；重排变体上核心集 29 / 29 条红，区域内没有别的红 |
   | M10 | 成功后不置 loaded（之后的加载仍被当成首次） | console | **killed** | 188 / 190 | 红的恰是预登记的 2 条 |
   | M11 | 重取遮罩不挡点击（::after 加 pointer-events: none） | pages | **存活（预期）** | 311 / 311 | 预期存活：套件全绿 |
   | M11 | 重取遮罩不挡点击（::after 加 pointer-events: none） | console | **存活（预期）** | 190 / 190 | 预期存活：套件全绿 |

   - **第一轮**（`dd605991` 上，13:04:15 起跑）跑了三条就停——终审的处置会改实现，变异要在之后的尖端整批重跑，留着这一轮只是白占工作树。已跑完的 FL1 / FL2 / FL3 判 6 组全部 killed：FL1 页面 301 / 308、控制台 189 / 190；FL2 页面 289 / 308、控制台 188 / 190；FL3 页面 276 / 308、控制台 188 / 190。FL3 的预登记多登记了两条（四个详情页的渲染分叉不走 `loadView`，FL3 动不到它们），订正后判决、订正前的判决书留档。
   - **守卫变异**（直接跑已编好的 `static_ui` 二进制——它运行时读 `static/js` 源码；判决 = 失败的测试函数恰等预登记；未变异的基线 52 / 0）：**68 条全部 killed**——G1–G25（上一批的）、FM1–FM7 与 FE1–FE3（同时也是浏览器级变异）、M1–M11（上一批的十一条在本批尖端上的守卫面）、GA1–GA22（本批新守卫与随动的字面）。其中 GA12（`emptyState` 的判据去掉 403 支路）的预登记在实跑后订正：它去掉的是 `common.noperm` 在 JS 里的唯一消费面，既有的双向守卫 `i18n_js_keys_bidirectional_guard` 同时红（「字典死键」）——订正前的判决书留档 `sm-verdict-<尖端>.round1-before-fix.md`。GA18 另有「补之前存活、补之后被杀」的一对读数（处置·二 `47ddd7c8` 之前 51 / 0 存活、之后红 1 条在列表页守卫）；GA17 在处置·二之前就已被列表页守卫的字面杀掉（50 / 1），之后两条守卫同时杀（50 / 2）——这两对读数取自处置·二前后的两个尖端，不重复计入上面的 68 条。

   | 编号 | 变异 | 预登记的失败函数 | 套件读数 | 判决 |
   |---|---|---|---|---|
   | G1 | 守卫：加载序号自增的字面（+ 1 → + 2） | 重取守卫（N25） | 51 / 1 | **killed** |
   | G2 | 守卫：重取加 lt-refetch 的类名 | 重取守卫（N25） | 51 / 1 | **killed** |
   | G3 | 守卫：重取的 aria-busy | 重取守卫（N25） | 51 / 1 | **killed** |
   | G4 | 守卫：落地撤遮罩与复位 | 重取守卫（N25） | 51 / 1 | **killed** |
   | G5 | 守卫：401 与过期失败都不落地那一行 | 重取守卫（N25） | 51 / 1 | **killed** |
   | G6 | 守卫：失败分支记下错误并出横幅 | 首次加载守卫（N24） | 51 / 1 | **killed** |
   | G7 | 守卫：过期的成功不落地、结果并入 state | 重取守卫（N25） | 51 / 1 | **killed** |
   | G8 | 守卫：成功后清 loadError 并置 loaded | 重取守卫（N25） | 51 / 1 | **killed** |
   | G9 | 守卫：成功分支的收尾回 true | 重取守卫（N25） | 51 / 1 | **killed** |
   | G10 | 守卫：banner / load 提到模块级并导出 | 首次加载守卫（N24）、重取守卫（N25） | 50 / 2 | **killed** |
   | G11 | 守卫：记忆详情页把结果返回给助手 | 重取守卫（N25）、回滚守卫 | 50 / 2 | **killed** |
   | G12 | 守卫：会话详情页把结果返回给助手 | 重取守卫（N25） | 51 / 1 | **killed** |
   | G13 | 守卫：交接单详情页把结果返回给助手 | 重取守卫（N25） | 51 / 1 | **killed** |
   | G14 | 守卫：用户详情页把结果返回给助手 | 重取守卫（N25） | 51 / 1 | **killed** |
   | G15 | 守卫：会话详情页按加载有没有落地决定取不取提炼产出 | 重取守卫（N25） | 51 / 1 | **killed** |
   | G16 | 守卫：unauth() 挂 status = 401 | 重取守卫（N25） | 51 / 1 | **killed** |
   | G17 | 守卫：三处 401 分流都经 unauth()（api() 那一处换回直接 new Error） | 重取守卫（N25） | 51 / 1 | **killed** |
   | G18 | 守卫：三处分流的跳转不变（api() 那一处改路径） | 重取守卫（N25） | 51 / 1 | **killed** |
   | G19 | 守卫：重取遮罩画在伪元素上（::after 的类名） | 重取守卫（N25） | 51 / 1 | **killed** |
   | G20 | 守卫：重取转圈画在伪元素上（::before 的类名） | 重取守卫（N25） | 51 / 1 | **killed** |
   | G21 | 守卫：回滚守卫钉的行读字面（const m = await api） | 重取守卫（N25）、回滚守卫 | 50 / 2 | **killed** |
   | G22 | 守卫：回滚守卫钉的成对返回（return { m, vers }; 恰一处） | 重取守卫（N25）、回滚守卫 | 50 / 2 | **killed** |
   | G23 | 守卫：重取遮罩的定位基准（.lt-refetch 的 position: relative） | 重取守卫（N25） | 51 / 1 | **killed** |
   | G24 | 守卫：每次加载开头清横幅（删掉那一行） | 重取守卫（N25） | 51 / 1 | **killed** |
   | G25 | 守卫：交接单详情页不直接写行字段（return { d }; 旁边补一句直接赋值） | 重取守卫（N25） | 51 / 1 | **killed** |
   | FM1 | load 里删 `body.inert = true;` | 重取守卫（N25） | 51 / 1 | **killed** |
   | FM2 | settle() 里删 `body.inert = false;` | 重取守卫（N25） | 51 / 1 | **killed** |
   | FM3 | refetchOnRestore 去掉 `e.persisted` 判定 | 恢复守卫（T2） | 51 / 1 | **killed** |
   | FM4 | 删 memories 的 `refetchOnRestore(reload);` | 恢复守卫（T2） | 51 / 1 | **killed** |
   | FM5 | 转圈 `::before` 改回 `position: absolute` | 重取守卫（N25） | 51 / 1 | **killed** |
   | FM6 | 删忙碌光标规则 | 重取守卫（N25） | 51 / 1 | **killed** |
   | FM7 | 个人设置页的 reload 去掉首载判定（恢复 / 重取也先画骨架） | 列表页守卫（T1） | 51 / 1 | **killed** |
   | FE1 | 实体页列表落地后不重取展开行的详情（占位转圈留着） | 列表页守卫（T1） | 51 / 1 | **killed** |
   | FE2 | 实体页这一次重读失败时不收起展开行的占位 | 列表页守卫（T1） | 51 / 1 | **killed** |
   | FE3 | 实体页那一行已不在清单里时不收起展开态（留着——那一行之后回到清单里时自己重新展开） | 列表页守卫（T1） | 51 / 1 | **killed** |
   | M1 | 重取也置 loading = true（重取被当成首次加载，画骨架） | 首次加载守卫（N24）、重取守卫（N25） | 50 / 2 | **killed** |
   | M2 | 重取不加 lt-refetch | 重取守卫（N25） | 51 / 1 | **killed** |
   | M3 | 落地时不撤 lt-refetch | 重取守卫（N25） | 51 / 1 | **killed** |
   | M4 | 成功分支不判过期（先起的晚到成功照样并入） | 重取守卫（N25） | 51 / 1 | **killed** |
   | M5 | 失败分支不判过期（401 分支留着；先起的晚到失败照样落地） | 重取守卫（N25） | 51 / 1 | **killed** |
   | M6 | 去掉 401 分支（401 当普通失败落地） | 重取守卫（N25） | 51 / 1 | **killed** |
   | M7 | 序号不自增（每次加载都置回 0——没有一次完成会被认成过期） | 重取守卫（N25） | 51 / 1 | **killed** |
   | M8 | 重取不并入 fn 的结果 | 重取守卫（N25） | 51 / 1 | **killed** |
   | M9 | unauth() 不挂 status | 重取守卫（N25） | 51 / 1 | **killed** |
   | M10 | 成功后不置 loaded（之后的加载仍被当成首次） | 重取守卫（N25） | 51 / 1 | **killed** |
   | M11 | 重取遮罩不挡点击（::after 加 pointer-events: none） | 重取守卫（N25） | 51 / 1 | **killed** |
   | GA1 | 守卫 (a)：users 的 state 声明去掉 loadError: null | 列表页守卫（T1） | 51 / 1 | **killed** |
   | GA2 | 守卫 (b)：users 的解构里没有 load（换回 guard） | 列表页守卫（T1） | 51 / 1 | **killed** |
   | GA3 | 守卫 (b)：users 的 import 清单里摘掉 loadView | 列表页守卫（T1） | 51 / 1 | **killed** |
   | GA4 | 守卫 (c)：users 的回调里补一句直接写 state | 列表页守卫（T1） | 51 / 1 | **killed** |
   | GA5 | 守卫 (d)：users 把兜底复位行加回去 | 列表页守卫（T1） | 51 / 1 | **killed** |
   | GA6 | 守卫 (d)：users 把 load 换回 guard | 列表页守卫（T1） | 51 / 1 | **killed** |
   | GA7 | 守卫 (e)：users 的渲染里出现 `innerHTML = state.loading` | 列表页守卫（T1） | 51 / 1 | **killed** |
   | GA8 | 守卫 (f)：audit 的 fetchPage 直接写 state | 列表页守卫（T1） | 51 / 1 | **killed** |
   | GA9 | 守卫 (f)：review 的 fetchSeg 直接写 state | 列表页守卫（T1） | 51 / 1 | **killed** |
   | GA10 | 守卫 (f)：search 的空 q 早退挪到 load 之后 | 列表页守卫（T1） | 51 / 1 | **killed** |
   | GA11 | 守卫：emptyState 的签名（缺省文案换键） | 首次加载守卫（N24） | 51 / 1 | **killed** |
   | GA12 | 守卫：emptyState 的判据去掉 403 支路 | 双向守卫（死键）、列表页守卫（T1） | 50 / 2 | **killed** |
   | GA13 | 守卫：loadView 的字面（加载中那一行） | 列表页守卫（T1） | 51 / 1 | **killed** |
   | GA14 | 守卫：i18n 英文表删掉 common.noperm | 键集守卫、列表页守卫（T1） | 50 / 2 | **killed** |
   | GA15 | 守卫：记忆详情页的调用行带回第三个实参 | 首次加载守卫（N24） | 51 / 1 | **killed** |
   | GA16 | 守卫：会话详情页的 state 去掉 loadError: null | 列表页守卫（T1） | 51 / 1 | **killed** |
   | GA17 | 守卫：检索页提示卡的分支头与空分支守卫（第一支改回空分支） | 列表页守卫（T1）、空分支守卫 | 50 / 2 | **killed** |
   | GA18 | 守卫 (c)：users 的回调里用复合赋值直接写 state | 列表页守卫（T1） | 51 / 1 | **killed** |
   | GA19 | 守卫：个人设置页 reload 的首载判定（去掉判定） | 列表页守卫（T1） | 51 / 1 | **killed** |
   | GA20 | 守卫：实体页列表落地后重取展开行详情的那一行 | 列表页守卫（T1） | 51 / 1 | **killed** |
   | GA21 | 守卫：实体页重读失败收起占位的那一行 | 列表页守卫（T1） | 51 / 1 | **killed** |
   | GA22 | 守卫：实体页 reload 收尾那一行里的 landed \|\| （那一行已不在清单里时收起） | 列表页守卫（T1） | 51 / 1 | **killed** |

7. **审查链**：任务审查 T0（sonnet，只读 `5d5955f0..8ef4fe4e`）判「通过」、Critical 0 / Important 0 / Minor 3——三条都是并包时的小账（两份套件解构里多出的 `unauthGets`、`through401` 并入时取了带软 catch 的那一版、简报里 `snapScript` 并集的来源写错；处置见 §二-4）→ T1（sonnet，只读 `8ef4fe4e..81eca732`）判「需要修复」、Critical 1 / Important 0 / Minor 2（Critical：检索页渲染分叉的第一支被写成空分支，登录落地页拼出字面 `null`——全套全绿之下潜伏；处置·一 `07a196ae` + 处置·二 `47ddd7c8`）→ T2（sonnet，只读 `81eca732..f49aae8c`）判「通过」、Critical 0 / Important 1 / Minor 3（Important：个人设置页恢复 / 重取时旧档案换成骨架；处置·三 `d54f2e7c` + 处置·三·补 `dd605991`。三条 Minor：文档行挪到收口提交、规格 I4 与守卫行的文本过时〔随收口订正〕、memories 恢复不重取范围门面〔§三-14〕）→ 整分支终审（opus，只读 `5b0624d7..dd605991`）判「不能进入合并确认点」、Critical 0 / Important 2 / Minor 8（I-1 实体页展开行的详情停在占位转圈；I-2 恢复重验冲掉未提交的输入、阻塞一个往返——十条逐条对码后全部成立；处置 `2ebe37e2`）→ 定向复审（sonnet，只读 `dd605991..2ebe37e2` 的审查包）判「十条全部处置到位、没有新的 Critical / Important」、Critical 0 / Important 0 / Minor 6——六条逐条对码后全部记档、不动代码（Ruling R-26-18）。

8. **过程事故与仪器**（记档，供后面的批次）：

   - **全绿只证有断言盖住的那一面**（T1 任务审查的 Critical）：`search.js` 渲染分叉的第一支被写成空分支，不带 `q` 打开检索页时页面主体拼出字面 `null`——全套 1083 / 1083 全绿之下潜伏，首屏没有任何断言盖住。成因是 T1 的实现补丁脚本里检索页的赋值行被拼进了模板字面量、控制器手工订正时写错了分支，之后通读 2642 行差异没看出来。处置：补 L9 断言与守卫字面（处置·一），另立「`static/js` 里没有空的分支体」的结构守卫（处置·二）。
   - **`ui.sh` 传了任何参数就不补 `--build`**：改过 `static/` 的全套一律显式带上。处置·二之后的一次全套漏传，907 / 910（3 条红）——两条是它的后果（发布形态替身跑的是改造前的二进制），一条是 bfcache 第二浏览器的登录导航 30 秒超时；那一次作废，重跑 1115 / 1115。
   - **守卫字面要对码实现文本**：实现里多一行注释守卫就红（51 / 1）——取函数体时先去注释。
   - **判决器在起批之前先空跑**：`fm_judge.py` 第一次真用露出四处错（带两个捕获组的 `findall` 回元组列表却按下标取、失败数写成了总数、返回值多取一层下标、键集断言没把别名算进去）。订正之后仍不算完——终轮起批前拿现成的绿读数与变异读数合成「新断言之后的样子」，把恰好 / 存活 / 连锁多红 / 多红判不过 / 少红判不过五种判决各走一遍（抓出变异表的条数断言没随新条目更新、守卫级判决器漏登记 FM7）。
   - **预登记也会写错**：FL3 多登记了两条；按机制重推后订正。
   - **红跑要逐条对「红的是不是预期的那种红」**：终审处置的红测跑了五遍才定稿——第一遍夹具没按 `team:demo` 筛选（不带范围的实体清单对当前身份是空的）；第二遍拿 harness 的 `until` 等页内条件（它的谓词不 await、回 Promise 时恒真——读数里出现过 `filled:true` 对 `after.filled:false`）；第三遍带一次性演示变异（305 / 310，红 5 条）；第四遍加第三条（308 / 311，红 3 条）；第五遍是定稿文本（308 / 311，红 3 条）。
   - **派发材料里的读数要对着读数文件抄**：定向复审的简报把红跑第三遍写成 308 / 310（读数文件与账本都是 305 / 310）——定向复审抓出；简报原件不改、旁边落一份勘误，成文取数一律从读数文件取。
   - **harness 的 `until` 只等页面外的同步条件**：页内条件用 `page.waitForFunction(...).then(() => true, () => false)`。
   - **给连锁类变异想到底**：夹具里的 `click` 要限时并软等，否则连锁类变异（`inert` 不撤 / 遮罩不撤）之下它挂到超时再抛、把后面的流程带崩。
   - **补丁脚本的产物先过自检**：实现脚本的三处笔误（守卫字面的行首换行、`join` 出的空行、少了右括号）由脚本里的交叉核对与单文件 rustfmt 抓到；写盘后按「从 HEAD 重放 == 工作树」核。
   - **停变异批之后先核工作树**：两次。第一轮主动停批后工作树里留着 FL4 的变异体（`users.js`）；终轮被后台的两小时时限停掉时留着 M11 的变异体（`app.css`）。都是拿 HEAD 的内容写回、核工作树干净、按命令行里的批次路径查残留进程（都没有）之后才继续。长跑批的后台时限要在估时上留余量——终轮 45 次套件运行从起跑到补跑完成跨 123 分钟，估的是 95–110 分钟。
   - **探针自己也会坏**：bfcache 稳定性探针第一版崩在 `const line +=`。
   - **bfcache 第二浏览器的首次导航偶发超时**：一次全套里 30 秒没等到 `load`，独立探针 162 次〔12 + 150〕复现不出；这一段的三次硬导航已改成软路（失败落两条红并带导航记录与在途请求），根因记 §七-13。
   - **成文里的条数从仪器定义推、不手写**：账本与成文草稿里手写的「浏览器级 44 组」是错的（判决器按「变异 × 套件」计组是 47 组）——取数脚本里另一处手写的判决表行数 44 是真读数干跑之前留下的，一并改成从判决器的定义推。
   - **判决器的缺省路径与别名那一支要在起批前空跑到**：`fm_judge.py` 不带编号的全量路径第一次真用就炸了两处（入参断言没把别名 M6 算进去；取套件列表时对 M6 抛 `KeyError`）——都是只在不带编号的路径上才走到的地方；炸在 M 系列的中间，其后五条那一次没有判到。
   - **行为变化会让套件在目标断言之前中止**：判决器报的「少红」其实是没跑到——要读中止处的栈。连锁类在 super 段的点行上 30 秒超时、骨架类在 `focusProbe` 上抛 `TypeError`；处置见第 6 条与 §七-23。
   - **预登记要把同机理的相邻断言推全**：四组多红都是同机理；订正之前逐条对断言条件与读数——归档面那三条的机理要读到夹具的路由才知道（扣住的那次读被变异多出来的重读再触发一次）。守卫级同一类：GA12 多红一个既有守卫（去掉 403 支路 = 去掉一个字典键的唯一消费面）。
   - **补充证据用的仪器自己也要先试到**：重排变体第一版只给起点控件的两处 `.focus()` 做了空值安全——M1 / M10 之下夹具里第三处（页面主体里的第一个按钮）照样抛 `TypeError`，那一轮这两组的读数作废、整批在第二版上重跑（第一版的六份读数改名留档）。
   - **zsh 不拆词**：守卫变异批第一次起批时 `sm.sh baseline $ids` 把 68 个编号当成一个参数传了进去——基线跑完就退出，没有落任何变异；改用 bash 包装脚本以数组传参。
   - **新段没有排在 super 段之前**：T1 / T2 两段排在 B（super）之后、C2 / D / E 之前——套件注释里「放在存量流程之前」只对了一半；记 §七-23。

9. **成文通读订正与没有跑的**：成文预览通读两轮、订正十九处（逐处对着读数、源码或原文核过）。第一轮（变异批起跑之前，八处）：① §七-8 把验证脚本行数的出处写成了 `docs/testing`——docs 里没有行数，行数记在规格 §七（沿上一批 §七-6 的写法）；② §六 缺 §四 两处点名「读数写进 §六」的探针读数——补上（非超管逐页的状态码、bfcache 真实往返，对 `t1-probe1.out` / `t2-probe3.out` / `t2-probe1.out` 的原文核过）；③ T1 红跑的「修前事实」写成「骨架 2 + 转圈 1」——读数里 users 是 2 条、memories 是 3 条，改准；红集的十二类计数改成从读数的断言名前缀数出来，成文里手写的红条数（处置·一、处置·三、T2 第一次全套、终审处置）改成从读数取；④ 变异 GA17 / GA18 写成两条都是「补之前存活、补之后被杀」——读数是 GA18 存活之后被杀、GA17 在处置·二之前已被列表页守卫杀掉（红 1 条）之后两条守卫同时杀（红 2 条）；⑤ Ruling R-26-12 的代价「多约一小时」没有依据——改成 M 系列重跑的套件运行次数；⑥ §六 初稿里「两次起跑前都只读查过 PG 测试库没有被占用」在账本与控制目录都没有落盘依据——删，不写没有证据的事；⑦ `docs/milestones.md` 的英文批次行里混进了一句中文的复审短句——补英文版；`docs/specs/README.md` 的索引行里代码尖端写了两遍——去一处；⑧ §四 的变异表缺 FE1–FE3 三行、FE2 的文本形态没有钉死（定向复审点名）——补上。第二轮（终轮变异与守卫变异跑完、成文带上判决表之后，十一处）：⑨ 账本与成文草稿里手写的「浏览器级 44 组」是错的——判决器按「变异 × 套件」计组是 47 组，成文里的分组数、条数与套件运行次数改成从判决器的定义推；⑩ 「订正前的判决书留档」指的是判决器自检的产物（文件名与正式判决书相同）——改指留档的判决输出 `fm-judge-final.out`，并把「走到最后一条才炸」改准为「判到 36 组、其中 9 组判决不过，炸在别名 M6 那一条」；⑪ 成文草稿里的重排变体停在第一版（只给起点控件的两处 `.focus()` 做了空值安全）——第二版补了页面主体里第一个按钮那一处、整批重跑，读数、时刻与次数改到第二版；预登记订正的范围从四组扩到「提交态的读数上四组、变体的读数上四处、守卫级一条」；⑫ 守卫变异批第一次起批在 zsh 下把 68 个编号当成一个参数传了进去——补进事故条；⑬ §七-10 里还留着一句「等收口的时候再填」的待填句，漏订正——补上预期值并指向 §七-12；⑭ 成文脚本的结构断言是为还没有判决表的文本写的，真读数干跑逐条对齐了九处（组数里的别名、killed 的计数、守卫条数没有接进模板变量、花括号与判决表行的核法、标记与裁定的出现次数、testing 两语里旧预期数字的出现次数）；⑮ `docs/testing` 两语的「六页重取」一句把 `inert` 写成了那六条断言的条件——对码：那六条的条件读重取遮罩与 `aria-busy`，不读 `inert`（`inert` 由「重取期间键盘进不来」两条证），改成 `aria-busy`；⑯ §七-12 的括注「上一批 767 + 本批新增的守卫 3 条」对不上 2594——767 是分级门上 lingtai-server 一个 crate 的条数，改成「上一批的 2591 + 3」；⑰ 中文的状态头与里程碑行里「定向复审 （sonnet）」多一个空格——去掉；⑱ 成文脚本的部分模式（变异批还在跑时的中间态，带着手写的读数）退役——读数收齐之后真读数干跑取代它，留着它再跑一次就会把预览盖成带占位的文本（通读开头就盖过一回）；⑲ 取数脚本早就算好的「订正前 9 组判决不过」一直没有进成文——补进预登记订正那一条。没有跑的：全量门（按验收分级——本批没有动 store 契约 / 迁移 / types / 工具链；推送前在推送尖端上跑一次，预期 2594 / 107）；PG 真库与 LDAP 的面（本批不触）；Firefox / Safari 实机（§七-5）；定向复审六条 Minor 的代码加固（Ruling R-26-18，记档不动代码）；提交态套件段序的修改与控制台套件的重排变体（§七-23——提交段序等于换尖端，页面套件的整批变异要在新尖端重跑；控制台那条流程依赖前面段建的夹具，前移要连夹具一起搬）。

**裁定**（Ruling R-26-1 … R-26-19；全账在批次控制目录的 SDD 账本 `.superpowers/sdd/2026-12-25-list-pages-load/progress.md`，不入库——只记在账本上的裁定这里滚进终态，每条一两句）：

- **Ruling R-26-1（路由夹具的路径参数）**：harness 的 `holdNext` / `unauthGets` / `failNext` 的路径参数收字符串（拼成 glob `**${path}`，与两份套件现状同形）或 `RegExp`——playwright 的 glob 里 `?` 是单字符通配，带查询串的路径必须用正则（§二-4）。如果错了的代价：只影响验证脚本的夹具签名，不碰实现。
- **Ruling R-26-2（忙碌光标的落点）**：`cursor: progress` 挂 `.lt-content:has(> .lt-refetch)`，不挂 `.lt-refetch::after`（规格初稿的写法）——置 `inert` 之后页面主体连同它的伪元素都不再是命中落点，挂在 `::after` 上的规则用户永远看不到（§二-5.3）。代价：重取期间页头标题的空白处与内容区的留白上也是忙碌光标（页头的按钮各有自己的光标）。
- **Ruling R-26-3（命中断言随动）**：批 N 二十五级「详情页重取」那条的期望从 `hit === "page-body"` 改成 `"lt-content"`，并加一条「落点上的光标是 `progress`」——意图（遮罩挡住指针）不变。
- **Ruling R-26-4（I3 拆两条）**：`inert` 只在重取分支置。I3a 首次加载答 401（users：骨架 → 恢复 → 内容）与 I3b 重取答 401（memories：旧行 + 遮罩 + `inert` → 恢复 → 落地、遮罩与 `inert` 撤掉）；harness 加 `armUnload(page)`，`holdNext` 加第三个参数 `status`。
- **Ruling R-26-5（I1 的读法）**：`focus()` 断言之前先把焦点放到页面主体之外，Tab 的起点取页面主体之前的最后一个控件；「重读开始时原本在页面主体里的焦点被移走」恒真，撤销。
- **Ruling R-26-6（真实往返进套件）**：§三-9 的触发条件成立（二十次全部走缓存、五次 401 帧全部如预期），两条真实往返写进页面套件；harness 加按需起浏览器的入口 `bfcacheBrowser(key)`，起不来把原因记进 `errors[key]`——收尾断言响亮红，不静默跳过（§二-4、§四 T2 的 I5）。代价：机器上要有完整 Chromium。
- **Ruling R-26-7（I2 的会话详情页一条）**：量「提炼产出卡跟着重取」= 恢复之后 `/api/memories?source=` 的读恰多发一次、主卡还在、没有横幅。
- **Ruling R-26-8（T1 审查 Critical 的处置）**：处置·一 `07a196ae`（删掉空分支，补 L9 与守卫字面）与处置·二 `47ddd7c8`（空分支守卫、`state_writes` 认复合赋值与自增自减）。代价：多一条源码结构守卫，日后有意的空分支要改守卫。
- **Ruling R-26-9（`static_ui.rs` 的拆分不在本批）**：记 §七-16——拆成同一测试目标下的子模块，不拆成多个集成测试二进制。
- **Ruling R-26-10（T2 审查 Important 的处置）**：个人设置页 `reload()` 的「先画骨架」门在 `!state.loaded` 上（§二-2 G5）。不取「接受恢复时骨架闪一帧并记档」：它让十七个模块里恰有一页在恢复路径上不同形，而修法只有三行。代价：日后要让这一页恢复时也重画骨架，要同时改断言与守卫。
- **Ruling R-26-11（真实往返的导航软等）**：bfcache 第二浏览器的导航偶发等不到 `load`、根因没查到——这一条失败时不再整段抛出，两条断言落红并带导航记录与在途请求，套件照跑；别的异常照抛。代价：这一条从「抛出」变成「两条红」——失败照样响亮；根因记 §七-13。
- **Ruling R-26-12（验收面不裁）**：仓库主人对「待办是否必须」没有表态——按 `docs/testing.md` §3.7 的口径走：受影响 crate 的测试在「每次都跑」一档，整分支终审的触发条件成立（T1 提了 Critical、T2 提了 Important），M 系列的重跑写在计划里而且本批改的正是它们所在的共用助手；终审与变异批并行（审查者只读审查包），裁它们省不下时间、只省得出错面。代价：多出 M 系列在本批尖端上的重跑（整批变异里的 17 次套件运行）与一次 opus 审查的令牌。
- **Ruling R-26-13（终审 I-1 的处置）**：实体页 `reload()` 记下展开的实体 id，列表落地之后照原样重取详情；这一次重读失败、或那一行已不在清单里就把占位收起（§二-2 G4）。不取「每次重读都收起」：它会让补链 / 拆链流程的收尾状态从「收起」变成「留屏刷新」，那是一个没有断言盖住的行为改动。代价：重读期间展开行先是占位转圈，落地后到详情取回之间有一小段只有占位；补链 / 拆链多一次详情读（随后照旧收起）。
- **Ruling R-26-14（终审 I-2 的处置 = 记档）**：本批不修，记 §三-15 与 §七-15（§二-5.2 写明代价）。相对修前的 bfcache 这是一条行为回退，合并确认点上向仓库主人点名。
- **Ruling R-26-15（终审 Minor 的处置范围）**：M-1 / M-2 / M-3 / M-8 做掉；M-4 / M-5 / M-7 记档；M-6 随收口订正规格。
- **Ruling R-26-16（停变异第一轮）**：终审的处置会改实现，变异要在之后的尖端整批重跑——留着第一轮只是白占工作树。
- **Ruling R-26-17（实体页第三条断言）**：那一行已不在清单里时收起展开态——不收的话那一行之后回到清单里时会自己重新展开；改写的应答取真实应答来摘（`route.fetch()` 之后过滤 `items`），落地等的是「那条读发出去了」而不是看遮罩；夹具里的点行限时并回一句结论。
- **Ruling R-26-18（定向复审六条 Minor 的处置 = 全部记档、不动代码）**：① 令牌打码的正则 `token=[\w-]+`——夹具的令牌是 `/api/users` 签发的十六进制串，盖得住（记 §七-13）；② 实体页收尾的判据分不清「自己这次失败」与「被取代的那次加载看到别次加载换了错误」，终态落在收起这一可接受态上（记 §七-22）；③ 补链 / 拆链多一次详情读——已在 R-26-13 的代价里；④ FE2 的文本形态在 §四 的变异表里钉死；⑤ 简报把红跑第三遍的读数转写错——成文取数从读数文件取，简报旁落勘误；⑥ 实体页成功条的名字里「列表落地时把那一行重画成占位转圈」那半句是叙述，`during.placeholder` 只进读数不当条件（记 §七-22）。不为它们动代码的理由：两处「更稳」的写法（打码到查询串边界、按次记结果而不是比错误对象）都是验证脚本与判据边角的加固，改一行套件也要在之后的尖端重跑整批变异——为六条 Minor 不值。代价：这两处加固留给后面的批次。
- **Ruling R-26-19（终轮判决的处置）**：预登记按同机理补全——提交态的读数上四组、变体的读数上四处、守卫级一条（GA12；订正前的判决输出与判决书都留档）；提交态的套件在核心断言之前中止的 8 组——页面套件的 5 组取不入库的重排变体上的核心集读数作补充证据，控制台套件的 3 组只有中止读数、点名断言的判别力引上一批终轮。不取「把三段挪到 super 段之前并提交」：变体的绿读数说明纯块搬动在绿路径上安全，但提交它等于换了尖端——页面套件的整批变异要在新尖端重跑一遍，全套与一次定向复审随动；段序、`focusProbe` 的空值安全与 super 段那一处硬点击记 §七-23。代价：在段序改过来之前，连锁类 / 骨架类的实现回退会让套件在 super 段先中止，本批与上一批那几条读数更清楚的红被盖住。

**合入记档（2026-12-25）**：仓库主人回「合并然后继续 (Recommended)」＝放行合并、不推送、接着做下一批。main 自本批开工以来没有前进（`5b0624d7`），`git merge --ff-only` 把分支 10 笔快进带入 main——没有合并提交，main `5b0624d7` → `e7f75861`，合并树 `7cb8b50bfa71ff896e1c92b5a05d3ea91f4d2e47` 与分支尖端同树；合并后没有重跑任何测试（本批按验收分级不跑全量门——没有动 store 契约 / 迁移 / types / 工具链；读数取自代码尖端 `2ebe37e2`，见上面第 4、5、6 条；其后的提交只有收口的纯文档提交——推送尖端上欠的那一次全量按 §3.7 在推送时跑，预期 2594 / 107）。合并点上 main 领先 origin 367 笔（不含这笔合并点收口提交），推送等仓库主人的指令。同一个确认点上仓库主人对 §七-15（终审 I-2：恢复重验冲掉未提交的输入、阻塞一个往返）选了「下一批按主流修 (Recommended)」：下一批按主流做法修——恢复重验走后台（不盖遮罩、不置 `inert`），取回的数据没变就不重画页面主体；选项里带着顺带把页面套件的段序改过来（§七-23）。

## 七、后续账

沿上一批规格 §七（按价值 ÷ 成本排；做完的不进新表，顺延的逐条标明去处）。

1. **失败空态的出路与重试入口、只读 GET 的一次自动重试**（待仓库主人裁定；沿上一批 §七-2 → 批 N 二十四级 §七-3）：本批之后十三个列表页与四个详情页的首次加载失败都落在同一张空态上，出路只有刷新或后退再前进；`teams.js` 的失败态带重试是同仓现成的形。
2. **写请求在途时动作按钮不禁用**（沿上一批 §七-5）：动作按钮统一经 `busy()` 另议。
〔2026-12-29 清账回标：已做（清账 ④ 组第二批，提交 `5b7338ea`）——与 #228 同一笔：动作按钮在写请求在途时接上 `busy()`（清账台账 #238）。〕
3. **加载态延迟**（本批 §五-7）：先量重取耗时的分布（本地与远程部署各一），再定要不要给重取遮罩加延迟。
〔2026-12-29 清账回标：需仓库主人裁定——远程部署的重取耗时读数只有仓库主人能取；主流缺省是不加延迟，现行不变（清账台账 #239）。〕
4. **401 早退之后跳转被中止的那一帧**（§三-5）：Esc / 停止之后没有事件可挂，骨架转不停 / 旧行加遮罩带 `inert`，刷新才恢复。
5. **Firefox / Safari 实机**（§三-8）：`inert`、固定定位的伪元素、`pageshow` 的 `persisted`——本机的 playwright 只装了 Chromium。
〔2026-12-29 清账回标：没做（2026-12-30 清账）——本机只有 Chromium 构建；装 Firefox / Safari 是环境变更、归仓库主人（清账台账 #241）。〕
6. **外壳的身份信息不随 bfcache 恢复刷新**（§三-11）：换人登录之后后退回来，侧栏与顶栏还是旧身份画的。——**已由批 N 三十一级做掉**（读数见那一批规格 §六；`docs/specs/2026-12-27-shell-refresh-on-return.md` §二-2：回到本页时再探一次身份面，探到有登录身份且与建文档时不同——换了人、`is_super` 变了、建文档时是信任态或会话失效而现在有登录身份——才整页重载；侧栏摘掉的节点接不回来，所以换了人只能整页重载；探不出结论不动）。
7. **`teams.js`**（§三-2）：接助手、登记恢复后重验、通用键与按页 403 文案的分工收口；`oauth-consent.js` 不动。
〔2026-12-29 清账回标：已做（清账 ④ 组第七批，提交 `abaef54a`）——`teams.js` 已接共用加载助手并登记回到本页重验，通用键与按页 403 文案的分工收口；`oauth-consent.js` 不动（清账台账 #243）。〕
8. **文档事实漂移**（沿上一批 §七-6）：`generate.rs` 的行数与拆分史；验证脚本体量——`suite-pages.cjs` 3311 → 4064 行、`suite-console.cjs` 2736 → 2737 行、harness `run.cjs` 495 → 638 行（本批各长了这么多；页面套件仍是最大的一份，再长下去迟早要按段拆文件）；`static/js/i18n.js` 2140 行是存量超 2000 行上限（本批 +2，整分支终审的 M-7），`tests/static_ui.rs` 见 16。
〔2026-12-29 清账回标：已做——同 #220（含 i18n.js 那一条），清账 ⑥ 组 `a883862d`（清账台账 #244）。〕
9. **骨架转圈的定位在动画里被改写**（沿上一批 §七-7，未实跑确认）：`app.css` 的 `antspin` 与 `.lt-spinmask .lt-spin` 的 `transform` 落在同一个属性上（重取转圈靠 `inset: 0; margin: auto` 居中，不依赖 `transform`，不在此列）。
〔2026-12-29 清账回标：已做（清账 ④ 组第四批，提交 `a5db74eb`）——与 #230 同一笔：骨架转圈的居中与旋转动画分开写（清账台账 #245）。〕
10. **页面套件上一批的五条失败流程与 `openApp` 通用形态改用 `drain(page)`**（沿上一批 §七-4）；harness 对 `net::ERR_ABORTED` 的 `requestfailed` 要不要放行另议。
〔2026-12-29 清账回标：已做（清账 ④ 组第七批，提交 `abaef54a`）——五条失败流程与 `openApp` 改用 `drain(page)`（与 #219 / #227 同一件）（清账台账 #246）。〕
11. **批 N 二十二级规格 §七 的九条继续挂**（沿上一批 §七-8）。
12. **推送前欠的全量门**（沿上一批 §七-9）：本批按验收分级没有跑全量；预期 2594 / 107（上一批的 2591 + 本批新增的守卫 3 条），以推送前的实跑为准。
13. **bfcache 第二浏览器首次导航偶发超时的根因**（§三-9、Ruling R-26-11）：一次全套里第二个浏览器的首次导航 30 秒没等到 `load`，独立探针 162 次〔12 + 150〕复现不出；套件里这一段的三次硬导航已改成软路（失败落两条红并带导航记录与在途请求）。两条真实往返已进套件。再出一次时读数里带着定位所需的现场。导航失败的首行里 `token=` 的打码用的是 `[\w-]+`——夹具的令牌是 `/api/users` 签发的十六进制串，盖得住；令牌形态若带点，改成 `[^&\s]+`（定向复审的 Minor，Ruling R-26-18）。**防法已由批 N 二十七级做掉**（2026-12-26）：harness 起的两个浏览器都带 `--no-proxy-server`，套件读浏览器进程自己的启动参数自证（该批规格 §二-3，Ruling R-27-1 / R-27-2）。本条的根因仍是推断——那一晚的偶发没有在同样的代理条件下复现过；批 N 二十七级的提交 `e8cf90cf` 把它写成了事实，提交信息不改写，以该批规格 §二-3 的「推断」为准。
14. **review 的 `turn()` 不带序号、重取失败时的页码**（§三-6、§三-7）：两处都是现状，本批不动。
15. **恢复重验不冲掉未提交的输入、不阻塞交互**（§三-15；整分支终审的 I-2）：仓库主人 2026-12-25 在合并确认点上选了「下一批按主流修 (Recommended)」（见 §六 合入记档）——下一批按主流做法修：恢复重验走后台、取回的数据没变就不重画页面主体；当时的候选三条——数据未变不重渲染（取回的结果与 `state` 逐字段相同就不重画）、页面主体里有未提交的改动时跳过重验（要分得清用户输入与程序设值，并与「401 早退那一帧要补跑」互斥）、先取后比（先不发遮罩取一次，变了才走重取）。阻塞时长随往返延迟线性增长——量化挂在 §七-3 的耗时分布量测上（本地与远程部署各一），量的时候把恢复重验的阻塞时长一起记（整分支终审的建议）。**已由批 N 二十七级做掉**（2026-12-26）：恢复重验走后台、数据没变不重画页面主体（该批规格 §二-1）；数据变了时未提交的输入仍会丢——记在该批 §三-3 / §七-2。
16. **`tests/static_ui.rs` 的拆分**（T1 任务审查的 M-1；Ruling R-26-9）：现 2980 行，超 2000 行上限——后续批次把守卫按域拆成同一测试目标下的子模块（`tests/static_ui/` + 模块文件），不拆成多个集成测试二进制。
〔2026-12-29 清账回标：已做——清账 ⑥ 组 `a883862d`：拆成 `tests/static_ui/*.rs` 九个子模块（纯搬移）（清账台账 #252）。〕
17. **转圈与短的页面主体脱节、窄视口压到侧栏**（整分支终审的 M-4）：固定定位的转圈以视口居中——页面主体比视口中线短时（空列表的「暂无」、个人设置页的短卡）落在遮罩之外的留白上；视口宽 < 416 时与 208px 的侧栏重叠，且 `z-index: 1` 盖在侧栏之上。I4 只量长页面。修正方向：夹到视口与页面主体的交集，或换成页顶进度条（业界容器内居中的 Spin 不脱节）；另议。
〔2026-12-29 清账回标：已做（清账 ④ 组第四批，提交 `a5db74eb`）——重取转圈改成内容区里常驻的 sticky 真元素，落在内容区、不压侧栏、短页面贴在主体下沿之上（清账台账 #253）。〕
18. **重取期间的页面级键盘流**（§二-5.1；终审的 M-8）：审核页的 j / k / Enter / 1 / 2 / d 与命令面板在重取期间仍能对旧行操作（与改前同暴露面）。要不要在重取期间一并挂起待议。
19. **实体页补链 / 拆链之后的收尾状态**（终审的范围外观察；存量）：`await reload(); await toggleDetail(d.id);` 靠 toggle 命中收起那一支——本批之后 `reload()` 会多取一次详情再收起（收尾状态不变）。要不要改成留屏刷新待议。
20. **`/app/webhooks` 的 403 文案**（T1 探针发现，范围外）：服务端原话是「forbidden for scope users as admin」——范围名写成了 users。
〔2026-12-29 清账回标：已做（清账 ④ 组第六批，提交 `478d0aaa`）——webhooks / export 两个面的 403 正文面名订正为实情（判定不变；冻结契约第 28 条）（清账台账 #256）。〕
21. **源码标记守卫的两处盲区**（§三-16）：`state_writes` 与空分支守卫的近似，现尖端 0 命中。
22. **实体页收尾判据与一条断言名的两处边角**（定向复审的 Minor；Ruling R-26-18）：① `state.loadError !== err0` 分不清「自己这次失败」与「被取代的那次加载看到别次加载换了错误」——先前有过一次失败、两次重读前后脚起、旧的那次在新的一次落地之后才过期返回时，旧的那次会把新的一次刚重取好的展开行收起。终态落在收起这一可接受态上（不是修前的停转圈），要两次非工具栏触发的重读在一个往返内赛跑才够得着。更稳的写法是按次记结果（`load` 把那一次的结果回给调用方）而不是比错误对象，另议。② 实体页成功条的名字里「列表落地时把那一行重画成占位转圈」那半句是叙述——`during.placeholder` 只进读数不当条件：落占位是 `load` 与渲染的既有行为、不是要求，钉进条件等于把一个瞬态升格成断言。
23. **套件段序与夹具的空值安全**（终轮变异核验时露出；Ruling R-26-19）：页面套件里本批三段（T1 / T2 / 上一批的 detail-reload）排在 B（super）之后——本批让十三个列表页都走 `load`，连锁类 / 骨架类变异之下 super 段的实体页点行（`page.click("tr.rowlink")`，硬点击）先 30 秒超时中止，三段的核心断言跑不到；`focusProbe` 的三处 `.focus()`（起点控件两处、页面主体里的第一个按钮一处）在骨架类变异之下抛 `TypeError`。不入库的重排变体（super 段挪到三段之后 + `focusProbe` 空值安全）的绿读数 311 / 311——纯块搬动在绿路径上安全。要做的是三样：super 段后移、`focusProbe` 三处改空值安全、那一处硬点击改软等；提交之后页面套件要在新尖端重跑整批变异。与 §七-15 的修法同批做（仓库主人 2026-12-25 选「下一批按主流修」时选项里带着这一条，见 §六 合入记档）。**已由批 N 二十七级做掉**（2026-12-26，T0 `e8cf90cf` + T0·补 `6491c94d`）：super 段挪到三段之后、`focusProbe` 三处空值安全、硬点击改限时软等；提交之后页面套件与整批变异在新尖端重跑，连锁类变异之下核心集全红、套件的中止点后移（该批规格 §六-6）。控制台套件那三组不在那批的改动面（该批规格 §七-5）。
24. **登记助手改名回标**（批 N 二十九级，`docs/specs/2026-12-26-refetch-on-return.md` §二-2）：本规格正文里的登记助手旧名自批 N 二十九级起叫 `refetchOnReturn`——三个触发面（bfcache 恢复 / 切回标签页 / 网络恢复）都是「回到本页」；正文记录当时的名字，不改（那一批的 Ruling R-29-2）。
