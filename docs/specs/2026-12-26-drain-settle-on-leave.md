# 批 N 三十级：浏览器级验证的在途账随主文档的离开清账——`drain` 不再等满上限

> 来源：批 N 二十八级规格 §七-11 → 批 N 二十九级规格 §七-5（页面套件的 `drain` 夹具会等满上限）；批 N 二十九级的会话耗时归因——浏览器级变异每组整跑一遍页面套件，`drain` 夹具占套件约四成，是最大的时间杠杆。
> 状态：开工（2026-12-26；按仓库主人 2026-12-26 的指示直接在 main 上做，基线 main `5d200eaf`，不开分支；未推送）。

## 一、问题与事实

本节是开工前的现状，行号取自基线 main `5d200eaf`。读数与探针脚本在控制目录 `/tmp/lt-n30-ctrl/`（不入库）。

1. **页面套件近一半的墙钟花在 `drain` 等满上限上**。harness 的 `drain(page, timeout = 5000)`（`scripts/ui-verify/run.cjs:289-297`）等页面的在途请求归零后再静满 500 毫秒才返回，限 5 秒、等不到不抛。探针一（`probe_drain.py`：页面套件源码树形态，399 / 399，22:32:03–22:37:31，墙钟 328 秒，`ui-probe-drain.out`）：`drain` 等满上限 29 次 × 5 秒 = 145 秒，占墙钟 44%。29 次的落点——列表页那一个页面对象（`lpage`）27 次（页面年龄从 37 秒单调涨到 184 秒，是同一个页面对象）：第一次账上 1 条（L6 第一条流程留下的），其余 26 次账上 5 条；详情页那一个页面对象（`dpage`，两条 401 流程之后）1 次，账上 2 条；bfcache 浏览器上的页面 1 次，账上 1 条。
2. **等不到的是什么**。探针一把超时的 `drain` 账上的请求各打印一次：8 条，全是 `GET`、资源类型 fetch、应答 401；7 条经 harness 的 401 改写（`route.fulfill`），1 条是服务端真答。事件序列到 `response 401` 为止——没有 `requestfinished`，也没有 `requestfailed`。清单：`GET /api/memories?limit=51&offset=0` ×2、`GET /api/search?q=检索用…`、`GET /api/users`、`GET /api/me/tokens`、`GET /api/search?q=列表页…`、`GET /api/memories/<id>` ×2——正是 L6 / L7（`suite-pages.cjs:355-383`）、详情页那两条 401 流程（`:2341` / `:2354`）与 bfcache 往返那一条里答 401 的主读。
3. **机理**。`api()` 读到 401 就跳登录页、不读响应体（`crates/lingtai-server/static/js/api.js:35-37`；另两处同形 `:48-49`、`:78-79`，`profile.js:29`）。Playwright 1.64.1（本机 `playwright-core/types/types.d.ts`）：
   - `response`（`:1181-1185`）：Emitted when response status and headers are received for a request.
   - `requestfinished`（`:1175-1179`）：Emitted when a request finishes successfully **after downloading the response body**.
   - `requestfailed`（`:1165-1170`）：HTTP Error responses, such as 404 or 503, are still successful responses from HTTP standpoint, so request will complete with … `requestfinished` event and not with … `requestfailed`.

   响应头到了、响应体没人读、文档随即离开——那条读的结束事件永远不会来。在途账（`run.cjs:275-285`：`request` 记入、`requestfinished` / `requestfailed` 划掉）里就一直留着它，之后这个页面上每次 `drain` 都等满 5 秒。
4. **不读响应体不是唯一的情形**（探针二 `probe_nav.cjs`：本地静态服务 + 同一个 playwright-core 1.64.1，`ui-probe-nav.out`）：
   - ① 同文档导航（`history.replaceState` / `pushState`、改 hash）之后的请求事件 0 条；
   - ② 读答 401、不读响应体就 `location.href`：那条读是 `[request → response 401]`；导航请求 `GET /login` 的 `isNavigationRequest()` 为真、`frame()` 等于 `page.mainFrame()`；
   - ③ 对照，同一条读把响应体读完再跳：`[request → response 401 → requestfinished]`；
   - ④ 导航发出时另有一条被 `page.route` 扣着没应答的请求：`[request]`，之后没有结束事件；
   - ⑤ 导航发出时另有一条没扣着、服务端 2 秒后才答的请求：`[request]`，之后没有结束事件；
   - ⑥ 主框架上的 `<a download>`（服务端文件、`Content-Disposition: attachment`）：没有请求事件，文档不走（页面仍在原路径），那之前发出的慢读照常 `requestfinished`。

   结论：**主文档一走，它名下还没结束的请求都等不到结束事件**——与应答没应答、扣没扣着无关；下载不发导航请求。本仓的前端有同文档导航（`history.replaceState`：`memories.js`、`search.js`、`settings.js`、`teams.js`、`transcripts.js`；前端没有 `pushState`——探针一把它与改 hash 一并量了）；`crates/lingtai-server/static/` 里没有 iframe、没有 Service Worker、没有 `window.open`（各 0 处），带 `target="_blank"` 的外链两处（`user-detail.js:64-65`，套件不点）；三份套件不建 iframe、不开弹窗页（字样检索：页面与控制台两份 0 处；OAuth 套件 2 处是同意页注入探针的选择器 `img,script,iframe,i,u` 与它的断言文案——`suite-oauth.cjs:19` / `:208`；整分支终审 M-3 订正了这两处字面）。
5. **调用面**：`await drain(` 在 `suite-pages.cjs` 87 处、`suite-console.cjs` 24 处，都不看返回值（现在也没有返回值）。控制台套件里也有三条带令牌回应用的 401 流程（`suite-console.cjs:2548` / `:2580` / `:2674`）。
6. **订正上一批的归因**：批 N 二十八级规格 §七-11 把残留请求推断为「harness 用路由改写过应答的读」（批 N 二十九级 §七-5 顺延了这一条），并给了两个改法方向（`drain` 不数路由改写过的请求；把失败流程的探针挪到用完即关的页面对象上）。探针一里 8 条中有 1 条是服务端真答的 401——成因不在改写，在「不读响应体就跳转」与「旧文档的请求等不到结束事件」（第 3、4 条）；两个改法方向都不取（§三 Ruling R-30-1）。
7. 没有守卫或文档钉着在途账与 `drain`：`tests/static_ui.rs` 里 `idleSince` / `requestfinished` / `networkidle` / `drain(` 0 处；`docs/testing`、`docs/architecture`、README 里 `drain(` 0 处。没有在跑的套件、变异批或 cargo。

## 二、设计

### 1. 在途账：主文档发出跨文档导航的请求时整账划掉（`run.cjs`，T1）

```js
/** 这条请求是不是 page 主文档的跨文档导航请求（同文档导航不发请求事件——history.replaceState / pushState、改 hash 都量过）。
 *  request.frame() 对「发出时框架还没建」的导航请求会抛（Playwright 文档），抛了就不算。 */
function isMainDocNavigation(page, r) {
  try {
    return r.isNavigationRequest() && r.frame() === page.mainFrame();
  } catch {
    return false;
  }
}
```

`watch()` 的在途账（`:275-279`）：

```js
    page.on("request", (r) => {
      if (isMainDocNavigation(page, r)) st.live.clear();
      st.live.add(r);
      st.idleSince = 0;
    });
```

- **触发点** = 主文档的跨文档导航**请求发出**那一刻：这是 harness 从页面外最早拿得到的「旧文档要走了」的信号。同文档导航不发请求事件（探针二 ①），自然不在其列；下载也不发（⑥）。
- **划掉的是整账**：此刻账上的都是旧文档的请求（导航请求自己随后才记入），它们再也等不到结束事件（探针二 ②④⑤）。
- **`drain` 不动**：上限 5 秒、静满 500 毫秒、等不到不抛。撤「期望 4xx」白名单、导航、关上下文之前照旧先 `drain`——那都发生在导航请求发出之前，账是完整的。
- `request.frame()` 会抛的两种情形见 `types.d.ts:22636-22640`（Service Worker 发出的请求；发出时框架还没建的导航请求）——本仓没有 Service Worker，第二种按文档的说法包进 try。

### 2. `drain` 回「是否落定」（T0）

落定回 `true`；等到上限回 `false`；没经 `newPage` 建的页面没有在途记录，回 `true`。111 处调用都不看返回值，行为不变。

### 3. 自检断言（`suite-pages.cjs`，T0）

L7 循环之后（`:383` 之后、L9 之前）加一段。修前走到这里，`lpage` 的账上积着 5 条答 401 的主读（L6 两条、L7 三条——探针一里 L8 起每次超时都是 `live=5`）；修后每条流程跳登录页的那次跨文档导航当场把那条读划掉，回应用的那次导航再划一遍——划掉的是登录页文档名下的请求（有没有、有几条没有量；整分支终审 M-4）——到自检点账上是空的、`drain` 落定回 `true`（任务审查 M-1 订正了这一句原先的归因——原先写成回应用那次导航划掉这五条）：

```js
    // 夹具自检：上面五条流程（L6 两条、L7 三条）各在这个页面上留下一条读答 401 的请求——页面不读响应体就跳登录页，它等不到
    // 结束事件；页面跳登录页的那次跨文档导航要把在途账整个划掉（修前这五条一直积到这儿），否则这个页面之后每次 drain 都等满上限（每次白等 5 秒）
    {
      const t0 = Date.now();
      const settled = await drain(lpage);
      check("夹具：读答 401 跳转登录页的流程之后 drain 落定——不为旧文档留下的请求等满上限",
        settled === true,
        JSON.stringify({ settled, ms: Date.now() - t0 }));
    }
```

断言看返回值、不看耗时：返回值是确定性的（修前恒 `false`、修后恒 `true`），耗时阈值要受负载影响。`ms` 只进详情，供读数。

### 4. 守卫（`tests/static_ui.rs`，T1）

新用例 `ui_verify_inflight_ledger_is_cleared_when_the_main_document_leaves`，放在 `ui_verify_browsers_bypass_system_proxies`（`:2091-2107`）之后，体例照它（读 `run.cjs` 的字面标记）：

- `function isMainDocNavigation(page, r) {`——判定助手在；
- `return r.isNavigationRequest() && r.frame() === page.mainFrame();`——只认主框架的导航请求；
- `if (isMainDocNavigation(page, r)) st.live.clear();`——导航请求发出时整账划掉，且排在记入之前（钉整行）；
- `if (!st.live.size && Date.now() - st.idleSince >= 500) return true;` 连同其后的 `return false;`——`drain` 回「是否落定」；
- `suite-pages.cjs` 里 `const settled = await drain(lpage);` 之后是 `settled === true,`——自检断言看的是返回值。

### 5. 代码落点

`scripts/ui-verify/run.cjs`（助手放在 `makeHarness` 之前；`watch` 的在途账 `:275-279`；`drain` `:289-297`）；`scripts/ui-verify/suite-pages.cjs:383` 之后；`crates/lingtai-server/tests/static_ui.rs:2107` 之后。产品代码（`static/`）不动。

## 三、边界与裁定

- **覆盖面的变化要说清**：`lpage` 上 L7 之后的 `drain` 修前每次等 5 秒，其后的负向断言（「放行之后没有遮罩 / 转圈」「画面不动」一类）等于多等了约 4.5 秒才读屏；修后与其余页面一样是静满 500 毫秒。重跑的变异（§四）检验这些负向断言的判别力没有跟着丢；哪条少红了就回到这里重议（给负向断言配显式的静默等待）。控制台套件同理：`page` 上三条 401 流程（§一-5）之后的 10 处 `drain`（`suite-console.cjs:2562` … `:2730`）修前同样各等 5 秒（控制台套件墙钟 92 → 52 秒主要就是这里省的），其后的断言要么读屏在 `drain` 之前、要么断言的是落定后的持久状态；有预登记红集的四条（批 N 二十七级的 M1 / M2 / FL6 / M6）在收口尖端上各补跑了一遍控制台套件，都不少红（整分支终审 M-1 的处置；读数见 §六）。
- **已知不覆盖**：页面既不跨文档导航、又有等不到结束事件的请求时，`drain` 照旧等满上限。现有套件里没有这种流程（跳转被卸载前对话框拦下的那一帧——I3 段——探针一里那三次超时来自更早积下的 5 条，不是它自己留的）；真出现了，自检断言的写法可以照搬。
- **Ruling R-30-1（修法取哪一种）**：取「主文档发出跨文档导航请求时整账划掉」。不取的——
  - 缩短上限或不等：账还是不准，上限缩到多少都是猜；`drain` 的职责（撤白名单 / 导航前让并行发出的请求落定）要求它照旧等到真的落定。
  - `networkidle`：Playwright 标了 DISCOURAGED（`types.d.ts:3457-3458`：Don't use this method for testing, rely on web assertions to assess readiness instead.），而且是文档级的一次性状态（`drain` 的头注释早有这条）。
  - 页面侧读完响应体再跳转：产品代码为验证夹具让路；而且 ④⑤ 说明读完响应体也救不了「别的请求还在途」的情形。
  - 只在 harness 的 401 改写助手 `fulfill` 之后扣账：覆盖不了服务端真答的 401（探针一 8 条里有 1 条），也覆盖不了 ④⑤。
  - 「应答后 N 毫秒视同结束」的兜底：时间阈值，负载一高就误放行。
  - 只划掉已收到应答的（实验一验过的候选，`exp_fix.py`：399 / 399，墙钟 328 → 199 秒；计时探针只打印耗时 ≥ 1000 毫秒的 `drain`，读数 `ui-exp-fix.out` 里这样的 `PROBE-DRAIN` 行 0 条——任务审查 M-2 指出这个数在审查包里核不出来，这里写明怎么核）：探针二 ④⑤ 之后不取——没应答的同样等不到结束事件，留着它账还是不准。整账划掉的读数在 T1 取（§六）。
- **Ruling R-30-2（自检看返回值）**：`drain` 加返回值、自检断言看它，不写耗时阈值。代价：返回值目前只有这一处用。
- **Ruling R-30-3（批内流程按「最省时间」并环——按仓库主人 2026-12-26 的指示）**：直接在 main 上提交、不开分支；T0 与 T1 并成一笔提交（main 上每笔提交保持绿——修前红的读数在未提交的中间状态上取，文件副本留控制目录）；任务审查一环（不照旧分 T0、T1 两环）；变异批与审查链并行（审查者只读自含的审查包，不读工作树）；终审处置沿用 Ruling R-29-14。没有减的：任务审查、整分支终审、分级门、守卫级与浏览器级变异、浏览器级全套。
- **Ruling R-30-4（重跑范围）**：harness 的改动影响全部 111 处 `drain`，实证取抽样——上一批浏览器级变异里预登记的红集落在 `lpage` 上 L7 之后的，按断言族抽 8 条（批 N 二十九级 VC1 / VC2 / VC4 / VC5 / VC6，批 N 二十八级 VB1，批 N 二十七级 FE3 / FM2）。各按那一批的预登记判：红集不少于预登记即 killed；少红的逐条归因。**补记**（读上一批规格 §六 时查出，在本批预登记落盘之前）：再加批 N 二十八级的 VA12——那一批判它时核心集 27 → 25，少红的两条里「恢复后重验走后台：memories」正是这条夹具造成的（那一批 Ruling R-28-18：那一格落地之后 `drain` 等满了 5 秒，恢复到的时候距落地已满 5 秒，变异体套上的陈旧度闸门于是放行）。本批修掉之后这一条预期转红；设计上不分的那一条（K1「票遇首载那一帧」）照旧不红。共重跑九条。
- **Ruling R-30-5（控制台套件不加自检断言）**：两份套件共用同一个 harness，一条自检够；控制台套件量修前 / 修后的墙钟（修前 190 / 190 用 92 秒，批 N 二十九级 `ui-final-dev-console.out`）。整分支终审 M-1 指出这一条只回答了「为什么不加自检」、没回答那 10 处 `drain` 之后断言的判别力——处置见上面「覆盖面的变化要说清」。
- **Ruling R-30-6（DA2 预期存活）**：判定去掉主框架条件在套件里没有可观察的差异（没有 iframe、不开弹窗页）——预期存活，守卫钉着那一行字面。

## 四、验证计划

**一笔提交（T0 + T1）**：`run.cjs`（助手、划账、`drain` 的返回值与注释）+ `suite-pages.cjs`（自检断言）+ `static_ui.rs`（守卫）。

1. **修前红**（未提交的中间状态：`drain` 回返回值 + 自检断言，没有划账）：页面套件源码树形态——预期 399 通过 / 1 红，红的恰是自检断言（`settled: false`、`ms` 约 5000）。
2. **修后绿**（划账 + 守卫落定）：`node --check`；守卫单跑；页面套件源码树形态——预期 400 / 400（自检 `settled: true`）；控制台套件源码树形态——预期 190 / 190，量墙钟。
3. 提交到 main；核分支、父提交与 status。

### 变异表（浏览器级；本批两条落在 harness 上，重跑九条落在 `static/js` 上；预登记先于实跑落盘）

| 编号 | 变异 | 预期 |
|---|---|---|
| DA1 | `run.cjs` 去掉 `if (isMainDocNavigation(page, r)) st.live.clear();`（在途账退回修前） | 自检断言红，恰 1 条 |
| DA2 | `run.cjs` 判定去掉主框架条件（`return r.isNavigationRequest();`） | 存活（Ruling R-30-6） |
| 重跑 | VC1 VC2 VC4 VC5 VC6（批 N 二十九级）、VB1 VA12（批 N 二十八级）、FE3 FM2（批 N 二十七级）× 页面套件 | 各按那一批的预登记（Ruling R-30-4）：VC1 / VC2 精确红集，其余核心集全红；VA12 的核心集 = 那一批订正前的 27 条去掉设计上不分的 1 条，那一批因夹具少红的 1 条预期转红 |

### 守卫变异（每条把新用例钉的一处字面改走样，新用例须红）

GD1 去掉划账那一句；GD2 判定去掉主框架条件；GD3 `drain` 落定那一支回 `undefined`（`return true;` → `return;`）；GD4 自检断言的判据掏空（`settled === true,` → `true,`）；GD5 判定助手改名。

### 分级门与浏览器级全套（`docs/testing.md` §3.7）

只动验证脚本、守卫与文档——不跑全量门。分级门 = fmt、clippy、`cargo test -p lingtai-server --all-targets`（新用例 +1）。浏览器级全套 = `--form both --build`（改了 `scripts/ui-verify/*`；页面套件两种形态各多自检断言 1 条）。

### 流程

规格提交 → T0 + T1 一笔提交 → 任务审查（一环，自含审查包）∥ 守卫变异 + 分级门 → 变异批（本批两条 + 重跑九条；期间工作树里是变异体，不派审查者读工作树）→ 浏览器级全套 → 整分支终审（自含审查包）→ 处置 → 收口。没有合并这一步。

## 五、对标（产品事实取一手出处）

| 产品做法 | 一手出处 | 本仓现状 | 差距与修正 |
|---|---|---|---|
| Playwright 把 `networkidle` 标成 DISCOURAGED：「Don't use this method for testing, rely on web assertions to assess readiness instead.」 | `types.d.ts:3457-3458` | 页面就绪一直靠 `waitForSelector` / `waitForFunction`；`drain` 不判就绪，守的是横切的报错兜底（撤白名单 / 导航前让并行发出的请求落定，免得记成 4xx / reqfail）——111 处调用等的不是某一条响应，是「没有别的在途」 | 做法一致，不改 |
| Cypress 按别名等具体的请求：`cy.wait(['@getActivities', '@getMessages'])`，示例注释的原文是「pass an array of Route Aliases that forces Cypress to wait until it sees a response for each request that matches each of these aliases」；取回的 Waiting 一节通篇讲的是按别名等待（这是对取回正文的观察，不是对 Cypress 全部文档的断言） | https://docs.cypress.io/app/guides/network-requests（2026-12-26 取；引文是转录件，在控制目录 `cypress-network-requests-quotes.txt`） | 没有别名等待；「没有别的在途」没有「具体那一条」可等 | 不照搬——用途不同 |
| Cypress 的等待到「看到响应」为止；Playwright 的 `response` 事件在状态行与响应头到达时发，`requestfinished` 另要等响应体下载完 | 同上；`types.d.ts:1181-1185`、`:1175-1179` | 账以 `requestfinished` / `requestfailed` 为准——页面一走，旧文档的请求两个都不发，账永远不归零；而且「等不到不抛」是静默的，只有墙钟看得出来 | 本批的修正：账的边界画到文档（主文档一走整账划掉），`drain` 回「是否落定」，夹具配一条自检断言——账再不准会直接红 |
| Playwright 写明 `request.frame()` 会抛的两种情形，示例按 Service Worker → 导航请求 → 其余分情形处理 | `types.d.ts:22636-22651` | — | 取它的精神——两种抛例都处理住；本仓的判定必须对导航请求调 `frame()` 比主框架，写不成它示例的三分支，所以包在 try 里 |

## 六、门与审查链

（收口时填。）

## 七、后续账

1. 批 N 二十九级规格 §七-5 由本批做掉（收口时回标）；§七-7「页面套件里相邻断言共用夹具状态」照旧挂账。
2. 过度清账类的变异（任何请求事件都清账；划账挪到记入之后）没有配——红集取决于套件对并行等待的依赖，要实跑才知道；守卫钉着触发那一句的整行。
3. 页面套件修后的墙钟（实验一 199 秒）里还有什么杠杆——没量。
4. 实验一的候选（只划已应答的）读数留档不取（Ruling R-30-1）。
5. 守卫里自检断言那一针是从自检点搜到文件尾（`pages[at..].contains("settled === true,")`）——以后文件尾再出现一处同名比较就钉不牢；可收成 `at..at + 200`，收的时候配一条「文件尾再放一处同名比较」的守卫变异（整分支终审的范围外观察）。
6. I3 段里被改写成 401 又不读响应体的那条读，文档不走时靠什么结束没有量（整分支终审的范围外观察）——若是响应体流被回收才结束，修后 I3 之后的 `drain` 偶发仍会等满上限（只费时、不错判；自检点在它之前）。实验一的读数带着计时探针、那一份里没有一次 `drain` 耗时 ≥ 1000 毫秒，整账划掉的 T1 没有逐次计时。
7. 浏览器级全套读数只有整套的起跑 / 完成行，没有逐套件的起止时刻——「控制台套件 52 秒」出自单套件读数；要逐套件的墙钟得让 harness 在每段前后打行。
