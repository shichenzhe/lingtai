# 批 N 二十五级：共用加载助手的重取行为——重读不画骨架、过期的完成丢弃、401 跳转前不出「加载失败」

> 状态：在飞（2026-12-24；分支 `shared-load-reload`，基线 main `7edf2ce1`——批 N 二十四级的合并点收口；规格已落、实现未动；未合并、未推送）
> 主题：四个详情页共用的加载助手 `load`（`common.js`）每次加载都从画骨架开始——动作（置顶、批准、撤单、吊销令牌……）之后的重读也让页面主体闪成一张骨架，失败再换回旧行；两次重读并发时各自写 `state`、各自渲染、各自弹横幅，先起的那次晚到会把较旧的行写回去、它的失败横幅会留在新行上方；行读答 401 时 `api()` 已在跳登录，跳转完成前页面却画着「加载失败」加横幅。本批把助手定型成三件事：首次加载画骨架、重取留旧行到新数据到；过期的完成（含失败）丢弃；401 正在跳转时画面与横幅都不动。只动前端、验证脚本与文档。
> 来源：批 N 二十四级规格 `docs/specs/2026-12-24-detail-pages-first-load.md` §七-2（并入上一批规格 §七-6「重读不画骨架」、§七-7「`reload()` 序号化」、§七-4「401 跳转前不出『加载失败』」）——那一批的 §七-2 写明「建议排在接入列表页之前或同批」：助手先定型，13 个列表页接入时一次拿到对的行为。

## 一、问题与事实

行号取自基线 `7edf2ce1` 的源码（2026-12-24 逐处读过）。

1. **加载助手**：`static/js/common.js:564-582` 的 `load(state, render, fn)`（`init()` 内的闭包，`:627` 随 `init()` 的返回对象交给页面）——`state.loading = true; render();` 开头，然后经 `guard`（`:553-561`：开头清横幅、`fn` 抛出就 `banner(e.message)`）跑 `fn`；成功 `loadError = null; loading = false; render()`，失败记下 `state.loadError = e` 再上抛，`guard` 返回后 `if (state.loading) { state.loading = false; render(); }`。
2. **重读也画骨架**：四个详情页的 `reload()` 首次加载与动作之后的重读是同一个函数、同一行 `load(...)`；页面的 `render()` 见 `state.loading` 就画骨架（`memory-detail.js:167`、`transcript-detail.js:91`、`handoff-detail.js:51`、`user-detail.js:35`）。动作成功之后（例：置顶开关 `memory-detail.js:239-249`）页面先闪成骨架，成功换成新行、失败换回旧行。
3. **过期的完成会写 `state`**：`fn` 直接写页面的 `state`（`memory-detail.js:160-161`、`transcript-detail.js:70`、`handoff-detail.js:34`、`user-detail.js:29-30`）。两次重读并发时（例：置顶按钮在 PATCH 在途时没有禁用——`bp.onclick` 里没有 `busy`，连点会发两次 PATCH、起两次 `reload()`；`memory-detail.js:239`）两次都写、都渲染、都弹横幅；先起的那次晚到成功时写回的是它那次读到的行（可能比屏幕上已有的旧），晚到失败时横幅留在后一次渲染的新行上方。上一批 §七-7 的「终态一致」只在两次读回同一份数据时成立。
4. **401**：`static/js/api.js` 三处 401 分流（`api()` `:32-35`、`apiRaw()` `:45-48`、`apiMeta()` `:75-78`）都是先置 `location.href = "/login"` 再 `throw new Error(t("api.unauth"))`——这个错不带 `status`。`load` 的失败出口把它当普通失败：没有行时空态说「加载失败」（`emptyState`，`common.js:136-137`：没有错误对象或 404 才是「未找到」）、横幅说「未登录（跳转登录页）」（`i18n.js:75` / `:1129`）；有旧行时旧行加同一条横幅。登录页响应慢时用户盯着「加载失败」看一会儿（上一批 §七-4）。
5. **给 401 的错挂 `status` 的影响面**：前端里按状态码判错的调用位只有 `memory-detail.js:403` / `:494` 与 `review.js:315`（`e.status !== 409`）、`review.js:345`（`r.status === 404`——拒绝值经 `.then` 的第二参数接成 `r`，按变量名搜会漏掉这一处）、`teams.js:236`（`state.loadError.status === 403`）、`common.js:137`（`=== 404`）——401 不落在任何一处上（2026-12-24 `grep` 全部 `static/js/*.js`；`review.js:345` 是整分支终审补记的）。
6. **既有测试**：页面套件「详情页重读失败：页面仍有旧行时把骨架换回旧行……」（`scripts/ui-verify/suite-pages.cjs:1429-1456`）与控制台套件两条同形流程（`suite-console.cjs:2507-2525` 交接单、`:2576-2594` 用户；会话详情页没有动作之后的重读——页面上只有返回与切换显示两个按钮）断言的都是失败之后的终态（`.skeleton` 0、不出空态、横幅）——行为改后终态相同，这几条应继续过、文案随动。源码标记守卫 `a_failed_first_load_renders_an_empty_state_instead_of_the_skeleton`（`crates/lingtai-server/tests/static_ui.rs:2339`）钉着 `load` 的两处字面（「记下错误再上抛」与函数末尾的 `if (state.loading) {…}`）——改写助手时同步。
7. **harness** 已有 `drain(page)`（批 N 二十四级）：本批新加的重取流程在撤「期望 4xx」白名单、拦截、关上下文之前一律先等它。行读答 401 的流程不等、也不扣文档导航——跳转之前的画面由页面在卸载前（`pagehide`）写进 `sessionStorage`、落到登录页后读出（裁定 R-25-7，正文在 §六 的「裁定」小节：导航被扣住期间 `page.evaluate` 无上限地挂住，登录的落点是 `/app/login`）。

## 二、设计

### 1. 助手 `load`（`common.js`）——提到模块级并导出

`init()` 的返回对象照旧带 `load`（页面 `const { guard, load } = app;` / `app.load(…)` 的写法不变）；提到模块级是为了套件能在真实浏览器里直接 `import` 到它、对着可控的 `fn` 测时序。横幅助手 `banner`（`:548-552`）一并提到模块级（`load` 不再经 `guard`，自己清横幅、自己弹）。`guard` 不动。

```js
// 页面取数：首次加载画骨架，重取（成功加载过之后）留着旧行到新数据来——页面主体盖一层轻遮罩与转圈。
// fn 返回的对象只在这一次仍是最近一次加载时才并入 state：连点起的两次重读里先起的那次，连同它的
// 错误一起丢弃——fn 要这份保护就把结果返回出来，别直接写 state。fn 抛出时记下错误、复位并重渲染
// （没有行出空态，有旧行留着旧行，原因在横幅里）；401 正在跳登录：画面与横幅都不动。回这次加载有没有落地
export const load = async (state, render, fn) => {
  const seq = (state.loadSeq = (state.loadSeq ?? 0) + 1);
  const body = $("page-body");
  if (state.loaded) {
    body.classList.add("lt-refetch");
    body.setAttribute("aria-busy", "true");
  } else {
    state.loading = true;
  }
  $("lt-alert").style.display = "none";
  render();
  const settle = () => {
    body.classList.remove("lt-refetch");
    body.removeAttribute("aria-busy");
    state.loading = false;
    render();
  };
  let result;
  try {
    result = await fn();
  } catch (e) {
    if (e.status === 401 || seq !== state.loadSeq) return false;
    state.loadError = e;
    settle();
    banner(e.message);
    return false;
  }
  if (seq !== state.loadSeq) return false;
  Object.assign(state, result ?? {});
  state.loadError = null;
  state.loaded = true;
  settle();
  return true;
};
```

助手放在页面 `state` 上的键：`loading`（只在首次加载期间为真）、`loaded`（成功加载过）、`loadError`（最近一次落地的失败的错误对象）、`loadSeq`（最近一次加载的序号）。四个键都由助手动态加——`loadError: null` 的显式声明统一留给列表页那一批（Ruling R-24-5）。

逐条行为：

- **首次加载**：`loading = true`，页面 `render()` 照旧画骨架（页面一行不改）。成功：并入结果、`loaded = true`、`loading = false`、重渲染。失败：记下 `loadError`、复位、重渲染（没有行出空态）、横幅——与批 N 二十四级相同。
- **重取**（`loaded` 已真）：`loading` 不动，页面 `render()` 重渲染的是旧行；`#page-body` 加类 `lt-refetch` 与 `aria-busy="true"`——旧行留在屏上，盖一层轻遮罩与转圈。成功：并入新结果、清 `loadError`、去类、重渲染。失败：旧行留着、`loadError` 记下、去类、重渲染、横幅。
- **过期的完成**：`seq !== state.loadSeq` 时成功与失败都不落地——不并入、不写 `loadError`、不去类、不渲染、不弹横幅（类与横幅由最近那一次收尾）。
- **401**：不记错误、不复位、不渲染、不出横幅，去类也不做——画面停在跳转前的样子（首次加载是骨架、重取是旧行加遮罩），返回 `false`。
- **返回值**：这次加载有没有落地（`true` / `false`）。会话详情页据此决定取不取提炼产出：`if (await load(...)) await loadRels();`——过期的重读与 401 不再多发一组请求。

### 2. 重取期间的样式（`static/css/app.css`）

```css
/* 重取期间：旧行留在屏上，盖一层与骨架同色的轻遮罩与转圈——遮罩盖住内容，取数期间页面主体点不到
   （与骨架期间同义）；转圈画在伪元素上，页面重渲染（重写 #page-body 的 innerHTML）不会把它冲掉 */
.lt-refetch {
  position: relative; min-height: 88px;
}
.lt-refetch::after {
  content: ""; position: absolute; inset: 0;
  background: color-mix(in srgb, var(--ant-bg-container) 65%, transparent);
  border-radius: inherit;
}
.lt-refetch::before {
  content: ""; position: absolute; inset: 0; margin: auto; z-index: 1;
  width: 26px; height: 26px; border-radius: 50%;
  border: 2.5px solid var(--ant-primary-bg-hover); border-top-color: var(--ant-primary);
  animation: antspin .8s linear infinite;
}
```

遮罩的配色照 `.lt-spinmask::after`（`app.css:566-570`）。不新增文案键。

### 3. 四个详情页的 `fn` 把结果返回出来

| 页面 | 现状（直接写 `state`） | 改后 |
|---|---|---|
| 记忆 `memory-detail.js:154-163` | `state.m = await api(行); state.vers = vers;` | `const m = await api(行); … return { m, vers };` |
| 会话 `transcript-detail.js:60-71` | `state.d = d;` | `return { d };`；`reload()` 末尾 `if (state.d) await loadRels();` → `if (await load(...)) await loadRels();` |
| 交接单 `handoff-detail.js:30-36` | `state.d = d;` | `return { d };` |
| 用户 `user-detail.js:24-31` | `state.u = …; state.tokens = tokens;` | `return { u: rows.find(…) ?? null, tokens };` |

页面 `render()` 不改（骨架分支只在首次命中；空态分支看 `state.loadError`，401 走不到）。

### 4. 401 的错挂上 `status`（`api.js`）

三处分流共用的那一行抽成 `const unauth = () => Object.assign(new Error(t("api.unauth")), { status: 401 });`，三处改 `throw unauth();`。文案与跳转不变，只多一个 `status`——与 `ApiError` 同形，`load` 据它认出「正在跳转」。

### 5. 行为对照

| 情形 | 修前 | 修后 |
|---|---|---|
| 动作成功后的重读（取数期间） | 页面主体闪成骨架 | 旧行留着，盖轻遮罩与转圈；点不到 |
| 重读成功 | 骨架换成新行 | 去遮罩，换成新行 |
| 重读失败 | 骨架换回旧行 + 横幅 | 旧行一直都在 + 横幅 |
| 两次重读并发、先起的晚到成功 | 把它读到的行写进 `state` 并渲染 | 丢弃，`state` 与屏幕都是最近那次的 |
| 两次重读并发、先起的晚到失败 | 横幅留在新行上方 | 丢弃，不出横幅 |
| 行读答 401（首次加载） | 空态「加载失败」+ 横幅，然后跳登录 | 骨架留着、没有横幅，然后跳登录 |
| 行读答 401（重取） | 旧行 + 横幅，然后跳登录 | 旧行 + 遮罩、没有横幅，然后跳登录 |

## 三、边界与裁定

- **不在本批**：空态的出路 / 重试入口与只读 GET 的一次自动重试（待仓库主人裁定，沿上一批 §七-3）；请求取消（给 `api()` 接 `AbortController`——序号化丢弃是低成本等价，请求照发）；写请求自身的 401（动作经 `guard`，横幅「未登录（跳转登录页）」照出——那是动作失败的提示，不是空态）；13 个列表页模块接入（下一批，上一批 §七-1）；`reload()` 开头 `state.openDiff = null` 的时机；页面套件存量的五条失败流程改用 `drain`（上一批 §七-5）。
- **Ruling R-25-1（过期的完成一律丢弃，含失败）**：`seq !== state.loadSeq` 时成功与失败都不落地。理由：最近一次加载才是用户要看的；先起那次的失败横幅留在新行上方是误导。代价：多发的请求不作数，白跑一次——与取消相比只多耗一点带宽。
- **Ruling R-25-2（重取期间盖遮罩、页面主体点不到）**：对标产品重取期间旧数据可操作；本仓选与骨架期间一致——动作连点起两次重读的窗口不扩大，行为面最小。代价：重取期间用户想立刻做下一个动作要多等一次取数（本地服务通常几十毫秒）。
- **Ruling R-25-3（401 的错挂 `status = 401`，不加专用标记）**：与 `ApiError` 同形，`load` 与将来的列表页都按 `status` 认；影响面核过（§一-5）。
- **Ruling R-25-4（`load` / `banner` 提到模块级并导出）**：套件能在真实浏览器里对着可控的 `fn` 测时序（不靠真实网络与点击的次序）；`init()` 的返回对象照旧带它们，页面一行不改。代价：`common.js` 多两个导出。
- **Ruling R-25-5（「首次 / 重取」的判据是 `state.loaded`，不是「有没有行」）**：行字段各页不同（`m` / `d` / `u`），列表页又是数组；「成功加载过」对哪一种页面都成立。代价：行被删后仍算 `loaded`，那时重取失败留的是最后一屏——与「有旧行留旧行」同义。
- **Ruling R-25-6（`load` 返回布尔）**：会话详情页据此决定取不取提炼产出——过期的重读与 401 不再多发一组请求。

## 四、验证计划

分级口径沿 `docs/testing.md` §3.7：本批只动前端、验证脚本与文档——**不跑全量门**；fmt、clippy、`cargo test -p lingtai-server --all-targets`（源码标记守卫在 `static_ui` 目标里）、浏览器级全套与变异核验照做。

1. **TDD（dev 形态）**：套件先落、实现未动——新断言红、存量断言绿；实现落地后全绿。红读数落控制目录，记进 §六。
2. **页面套件**（`scripts/ui-verify/suite-pages.cjs`，R1–R5 整段放在存量流程之前——独立的外层块、页面键 `detail-reload`，矩阵与三条流程共用这个页面；重取流程放行之后先 `drain(dpage)` 再读终态）：
   - **R1 重取不画骨架**：置顶开关触发重读，行读被扣住——取数期间 `#page-body` 有 `lt-refetch`、`aria-busy="true"`、`::before` 伪元素的 `animationName` 是 `antspin`，行卡片的操作行仍在、`.skeleton` 0、没有空态、没有横幅、置顶按钮中心的命中是 `#page-body`（遮罩挡住指针；没有遮罩时命中的是按钮自己——整分支终审处置时补的正向断言）；放行之后类与属性撤掉，置顶标注跟到页面上。
   - **R2 存量「重读失败」流程**：终态断言不变（`.skeleton` 0、不出空态、横幅），文案随动。
   - **R3 行读答 401（首次加载）**：行读改写成 401——跳转之前（卸载时的画面，取自 `pagehide` 快照）骨架还在、没有空态、没有横幅；随后落到 `/app/login`。
   - **R4 行读答 401（重取）**：有旧行，置顶开关触发重读、行读改写成 401——跳转之前行还在、没有空态、没有横幅、`lt-refetch` 在（画面同样取自卸载前的快照）；随后落到 `/app/login`。
   - **R5 助手的时序矩阵**（真实浏览器里 `import("/static/js/common.js")` 取 `load`，`state` 与 `render` 是替身、`fn` 的完成时刻可控）：E 首次加载置 `loading`、重取只加类与 `aria-busy`；B 先起的晚到成功被丢弃；C 先起的晚到失败被丢弃（不出横幅、不写 `loadError`）；D 后起的先失败落地、先起的晚到成功被丢弃；F 401 不落地（首次 `loading` 留真、重取类留着，都不写 `loadError`、不出横幅）；G 重取失败留旧行（`loadError` 记下、类撤掉、横幅）。
3. **控制台套件 · 详情页加载段 L**（`scripts/ui-verify/suite-console.cjs`）：
   - 三个姊妹页各一条「首次加载行读答 401」流程（会话 / 交接单 / 用户）——断言同 R3；
   - 交接单「撤单之后的重读」扣住一次：取数期间撤单入口还在（行在的直接判据——控制台套件的 `view()` 没有通用的行键）、`lt-refetch` 在、`.skeleton` 0（证姊妹页接线同一）；
   - 存量两条重读失败流程（交接单 `:2507-2525`、用户 `:2576-2594`）文案随动。
4. **源码标记守卫**（`crates/lingtai-server/tests/static_ui.rs`）：现有守卫 `a_failed_first_load_renders_an_empty_state_instead_of_the_skeleton` 里 `load` 的两处字面标记随改写同步，既有回滚守卫 `rollback_requests_carry_the_latest_version_and_handle_409` 的两条断言随 `fn` 返回结果同步、意图不变（行与版本链同一请求体成对更新、令牌读不晚于行读——Ruling R-25-8，正文在 §六）；并钉「首次 `loading = true`、重取加 `lt-refetch`」「每次加载开头清横幅」「过期的完成丢弃」「401 不落地」「fn 的结果并入 `state`」；新增断言钉 `api.js` 的 `unauth()` 挂 `status: 401` 且三处分流都经它、四个详情页的 `fn` 返回结果、三个姊妹页不给行字段直接赋值（计数 0）、`app.css` 有 `.lt-refetch` 的定位基准与画在伪元素上的遮罩和转圈。整分支终审处置补的绊线是三条——「并钉」里的「每次加载开头清横幅」、三个姊妹页的直接赋值计数、`.lt-refetch` 的定位基准；画在伪元素上的遮罩与转圈（`.lt-refetch::after` / `::before` 的首行）是 T1 就钉下的。
5. **变异核验**（前端，浏览器级，对着变异体实跑；判决 = 套件 rc≠0 且红的恰是预登记的那一组）：

   | 编号 | 变异 | 预登记的红 |
   |---|---|---|
   | M1 | 重取也置 `loading = true` | 页面 R1（取数期间）、R4、R5-E；控制台重取流程 |
   | M2 | 重取不加 `lt-refetch` | 页面 R1（取数期间）、R4、R5-E、R5-F；控制台重取流程 |
   | M3 | 落地时不撤 `lt-refetch` | 页面 R1（落定之后）、R5-E、R5-D、R5-G，另加存量置顶段被留下的遮罩挡住点击而超时中止（「脚本执行未抛异常」红）；控制台重取流程 |
   | M4 | 成功分支不判过期 | 页面 R5-B、R5-D |
   | M5 | 失败分支不判过期 | 页面 R5-C |
   | M6 | 去掉 401 分支 | 页面 R3、R4、R5-F；控制台三条 401 |
   | M7 | 序号不自增（每次加载都把序号置回 0） | 页面 R5-B、R5-C、R5-D |
   | M8 | 重取不并入 `fn` 的结果（首次加载照常并入） | 页面 R1（落定之后）、R5-E，另加存量置顶段等重读之后的新状态而超时中止（「脚本执行未抛异常」红）；控制台重取流程 |
   | M9 | `unauth()` 不挂 `status` | 页面 R3、R4；控制台三条 401 |
   | M10 | 成功后不置 `loaded` | 页面 R1（取数期间）、R4、R5-E、R5-F；控制台重取流程 |
   | M11 | 重取遮罩不挡点击（`::after` 加 `pointer-events: none`） | 页面 R1（取数期间）——遮罩挡住指针的正向断言；控制台套件的重取流程不读命中，只跑页面套件 |

   预登记红集分两版，都记档。**第一版**在变异实跑之前落笔（2026-12-24，按实现对每个场景逐条推演）。两处取形在实跑之前定下：M7 的变异体是「每次加载都把序号置回 0」——不写 `loadSeq` 会让序号恒为 0 而 `state.loadSeq` 恒为 `undefined`，所有完成都被当成过期，证的不是「没有过期保护」；M8 取窄形（首次加载照常并入、重取不并入）——宽形（一律不并入）会让所有依赖详情页出行的存量断言都红，没有判别力。第一版还给 M8 写了一条例外条款（重取不并入的直接后果是页面上每一个「详情页动作之后重读出新状态」的存量断言，这份名单不逐条预登记，多出来的红逐条归因）。矩阵的六个场景共用真实的页面主体，每个场景开头清一次上一个场景留下的类与横幅（不然 M3 的红会顺着场景往下带）。
   **第一次实跑**（新段还在记忆详情页段里）：17 组里 13 组 killed、4 组判决不过，都是页面套件——M2 / M10 各多红矩阵的 R5-F（重取不加类、不置 `loaded` 都让「重取留着遮罩」红，推演时漏了）；M3 / M8 下套件在很靠前的存量置顶段就超时中止（留下的遮罩挡住按钮、点击 30 秒超时；重读之后的新状态出不来、等待 15 秒超时），排在后面的新断言根本没跑到——R1（落定之后）对这两条变异的判别力没有被证到。**处置**：页面套件的新段（三条流程 + 时序矩阵）挪到存量流程之前（独立的外层块、页面键 `detail-reload`，矩阵与流程共用这个页面）。上表是**订正之后**的预登记——M2 / M10 补 R5-F，M3 / M8 的页面套件红集写明那条超时中止，十条一律要求红的恰是预登记的那一组（例外条款不再需要）。订正发生在第一次实跑之后，如实记档；重跑的读数在 §六。
   **整分支终审处置时补的**（实跑之前落笔）：M11 给「重取期间页面主体点不到」（Ruling R-25-2）补的正向断言配变异——遮罩还在、只是不挡指针，预登记只红页面 R1（取数期间）；源码标记守卫的变异另补 G23（去掉 `.lt-refetch` 的 `position: relative`）/ G24（删掉每次加载开头清横幅那一行）/ G25（交接单详情页在 `return { d };` 旁边补一句直接赋值），预登记都只红新守卫。读数在 §六。

6. **浏览器级全套** `scripts/ui-verify.sh --build`（两种交付形态 × 三套件 + 沙箱自检）在分支尖端跑一遍。
7. **行为证据**：本批不动 prompt / 解析 / 检索可见性——不需要真模型行为门；用户可见的行为变化全在浏览器级套件里（上表）。

## 五、对标（产品事实取一手出处；2026-12-24 取页核过原句）

1. **重取期间保留旧数据、另给进行中指示**。TanStack Query `useQuery` 参考（`tanstack.com/query/latest/docs/framework/react/reference/useQuery`）的例子（2026-12-24 取页留档；同日另一次取回的页面里没有这一段——官网按客户端渲染，取回的源码里不一定带）：`status === 'pending'` 才回 `'Loading...'` 与 `'Error: …'`，有数据之后重取期间照常渲染 `data`，另渲染 `{isFetching ? 'Background Updating...' : ' '}`；`fetchStatus` 的 `fetching`：「Is true whenever the queryFn is executing, which includes initial pending as well as background refetch.」（留档取页的原文是单数 `refetch.`——任务审查报告转写成了 `refetches.`，整分支终审指出两处有出入，对留档核过是报告转写错）`isRefetching`：「Is true whenever a background refetch is in-flight, which does not include initial pending.」SWR README（`raw.githubusercontent.com/vercel/swr/main/README.md`——官网首页当日取页超时）：「**SWR** first returns the data from cache (stale), then sends the request (revalidate), and finally comes with the up-to-date data again.」→ 本仓的两个状态 `loading`（首次）与 `lt-refetch`（重取）与 `isPending` / `isRefetching` 同形。
2. **过期的完成丢弃**。React `useEffect` 参考「Fetching data with effects」（`react.dev/reference/react/useEffect`）：「Note the `ignore` variable which is initialized to `false`, and is set to `true` during cleanup. This ensures your code doesn't suffer from "race conditions": network responses may arrive in a different order than you sent them.」→ 本仓的 `loadSeq` 是页面不卸载时的同一个标志（React 的按 effect 清理置位，本仓的按加载序号比对）。
3. **取数结果由确认没过期的一方写进状态**。同一段例子里结果写进状态在 `if (!ignore)` 之内（`fetchBio(person).then((result) => { if (!ignore) { setBio(result); } })`）→ 本仓的 `fn` 返回对象、助手确认没过期再 `Object.assign`（§二-3）。
4. **差距（有意保留）**：对标产品重取期间旧数据可操作（TanStack 的分页例子只把翻页键 `disabled={isPlaceholderData}`），本仓重取期间盖遮罩、页面主体点不到（Ruling R-25-2）——遮罩挡得住指针、挡不住键盘（按钮没有 `disabled` / `inert`，对标产品重取期间按 `isFetching` 显式 `disabled` 或保持可操作；§七-10）；对标产品带请求取消与去重，本仓只丢弃结果、请求照发（§三）。
5. **401 跳转前不渲染错误态**：没有取到可作依据的一手原句——TanStack `QueryCache` 参考页当日取回的文本里 `onError` / `401` / `redirect` 都搜不到。按「认证失效由统一分流跳登录、页面不把它当一次加载失败来呈现」的通行做法处理，**推断**。

## 六、门与审查链

（过程记录随批次滚动；收口时定稿。）

## 七、后续账

沿上一批规格 §七（Ruling R-23-1 的做法：按价值 ÷ 成本排；做完的不进新表，顺延的逐条标明去处）。

1. **13 个列表页模块接共用加载助手**（价值高、成本中；上一批 §七-1 原文照旧）：同批定型 `emptyState` 的签名、第三个键「无权查看」（Ruling R-24-6）、`loadError: null` 的显式声明（Ruling R-24-5）；接入时 `fn` 一律返回结果（本批 §二-3 的约定——直接写 `state` 的 `fn` 得不到过期保护），`reload()` 若在加载之后另有后取就照会话详情页用返回值门住；后取自身不带序号（会话详情页的 `loadRels()` 今天没有动作之后的重读，够用）——页面一旦有了动作之后的重读，后取也要门。
2. **空态的出路与重试入口、只读 GET 的一次自动重试**（待仓库主人裁定；上一批 §七-3）。
3. **记忆详情页 `state.openDiff = null` 的变异预期存活**（上一批 §七-4）：接列表页那一批顺手补断言与配它的变异；本批之后 `reload()` 开头收起展开态、重取期间旧行留在屏上——这两处先后挨着，届时一并看。
4. **页面套件上一批的五条失败流程与 `openApp` 通用形态改用 `drain(page)`**（上一批 §七-5）；harness 对 `net::ERR_ABORTED` 的 `requestfailed` 要不要放行另议。
5. **写请求在途时动作按钮不禁用**（本批范围外观察：置顶开关 `btn-pin` 的 `onclick` 里没有 `busy`，连点会发两次 PATCH；本批之后两次重读的终态由序号保证，但多一次写照样落到服务端）：动作按钮统一经 `busy()` 另议。
6. **文档事实漂移**（上一批 §七-6）：`generate.rs` 的行数与拆分史；验证脚本体量（`suite-pages.cjs` 3001 行、`suite-console.cjs` 2609 行，本批都会再长）。
7. **骨架转圈的定位在动画里被改写**（范围外观察，未实跑确认）：`app.css:245` 的 `@keyframes antspin { to { transform: rotate(360deg); } }` 与 `.lt-spinmask .lt-spin` 的 `transform: translate(-50%, -50%)`（`:571-576`）落在同一个属性上——转圈的居中偏移在动画里被换掉。本批的 `.lt-refetch::before` 用 `inset: 0; margin: auto` 居中，不依赖 `transform`。
8. **批 N 二十二级规格 §七 的九条继续挂**（上一批 §七-8）。
9. **推送前欠的全量门**：尖端预期 2591 / 107（本批新增一条源码标记守卫），在推送尖端上跑。
10. **重取期间的键盘可达**（整分支终审的发现，范围外）：遮罩只是伪元素——指针点不到子元素，键盘照样进得来；重取开头的 `render()` 重写 `innerHTML` 之后，下一次 Tab 落在操作行的下一个按钮上，在重取窗口里可能发出第二次写（与第 5 条同根：那条是写在途，这条是读在途）。处置方向：重取分支给 `#page-body` 置 `inert`、`settle()` 撤掉，把指针面与键盘面收成一处——列表页接入时在助手里统一给，届时一并量 Safari / Firefox 下的表现（套件只跑了 Playwright 自带的 Chromium）。
11. **401 早退不复位的代价**（整分支终审的发现，范围外）：`load` 对 401 直接回 false、不复位不撤类，前提是跳转一定走完。走不完的两种形态——用户在跳转途中按 Esc / 停止；从 bfcache 恢复（`/app/*` 发的是 `cache-control: no-cache`、详情页没有 `pagehide` / `pageshow` 监听，可以进 bfcache：行读答 401 → 落到登录页 → 登录 → 后退，恢复出来的是跳转前那一帧——首次加载是一副转不停的骨架，重取是旧行加遮罩、页面主体点不到，没有一句文案）。补法：助手里加一条 `addEventListener("pageshow", (e) => { if (e.persisted) reload(); })`，顺带解决 bfcache 恢复后的陈旧数据；并入列表页那一批。
12. **转圈的位置与光标**（整分支终审的发现，范围外）：`.lt-refetch::before` 以整个页面主体的 padding box 居中，长页面滚过之后转圈落在首屏之外、用户只看到内容被压暗；遮罩上没有 `cursor: progress`。本地服务重取通常几十毫秒，慢网 / 远程部署才看得到。
13. **两份套件的同形夹具收进 harness**（整分支终审的范围外观察）：`holdNext` / `unauthGets` / `SNAP` / `through401` / `until` 在页面套件与控制台套件里各一份，只有计时原语不同——列表页那一批要反复用，收进 `run.cjs` 的 `makeHarness`（与 `drain(page)` 同处），否则每条新断言的夹具都是第二份拷贝。
