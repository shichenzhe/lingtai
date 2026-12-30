# 批 N 二十八级：切回标签页 / 网络恢复时也重验——带陈旧度、有草稿就让路、在途不另起

> 来源：批 N 二十七级规格 §七-6；仓库主人 2026-12-26 在批 N 二十七级的合并确认点上回「合并然后继续 (Recommended)」（批 N 二十七级规格 §六 合入记档）。
> 状态：已合入本地 main、未推送（2026-12-26 快进合并，合并点 `e8dd8c07`——没有合并提交，合并后没有重跑任何测试；分支 `revalidate-on-visible`，基线 main `25101231`；任务审查 T0 0 / 0 / 2 → T1 0 / 1 / 5 → 整分支终审 0 / 0 / 8 → 定向复审（sonnet）0 / 0 / 1，处置都已落；没有动 store 契约 / 迁移 / types / 工具链——按验收分级不跑全量门，分级门两次〔fmt、clippy、`cargo test -p lingtai-server --all-targets` 58 个目标 773 / 0 / 0〕与守卫变异 113 / 113 在 `098975fa` 上跑〔其后只有文档〕，浏览器级前端变异 39 组（34 条）killed 38 / 预期存活 1 / 判决不过 0 取自尖端 `81d13700`〔产品代码尖端 `3f2cef5c`；其后只有文档〕，浏览器级全套 `--form both --build` 1293 / 1293 取自其后的 `77da6ca7`〔整分支终审处置，只动规格〕；推送前在推送尖端上跑一次全量（`scripts/test-all.sh`），预期 2597 / 107。合入记档见 §六 末尾。两个任务：T0 验证脚本先行 → T1 实现与守卫。）

## 一、问题与事实

1. **页面数据只在三种时候重读**：进页面（首载）、用户发起的重取（筛选 / 翻页 / 写操作之后的 `reload()`）、bfcache 恢复（批 N 二十七级——不盖遮罩，数据没变不重画）。用户切到别的标签页看了几分钟再切回来、合盖睡醒、断网恢复之后，屏上还是离开时的那一帧：别的 Agent、别的客户端这期间写进来的记忆、提案、交接单都不出现，要用户自己改一次筛选才刷。
2. **外壳只刷角标**：审核角标 30 秒轮询，带可见门（`static/js/common.js:463-481`——`document.visibilityState !== "visible"` 时跳过）。页面主体没有任何「回到本页就看看新不新」的机制。
3. **登记助手是单触发的**：`refetchOnRestore(reload)`（`common.js:147-159`）只听带 `persisted` 的 `pageshow`，发票之后调页面的加载函数、带 `{ background: true }`；`load`（`common.js:176-224`）凭票走后台——有票且成功加载过才走后台（`:179-180`）：不盖遮罩、不置 `inert`、入口不渲染（`:184-196`），返回值与上一次落地逐字相同回 `"same"`、不重画（`:215-218`）。十七个页面模块各恰一处登记（清单见控制目录账本的「现状盘点」；行尾注释都是「后退 / 前进回到本页：把自己的加载重跑一遍」）。
4. **实测一：真实恢复的事件顺序**（Chromium 156.0.8078.4，完整 Chromium、bfcache 开；探针与读数在批次控制目录）：离开时 `pagehide{persisted:true}` → `visibilitychange`（hidden）；回来时 **`visibilitychange`（visible）先到，同一毫秒 `pageshow{persisted:true}` 后到**，现实现之下主读 1 次。新文档首载只发 `pageshow{persisted:false}`、没有 `visibilitychange`。——给「切回」加了触发之后，真实恢复会让两个触发面接连到，必须算同一次。
5. **实测二：无头下造不出真实的可见性切换**：同一 context 的另一页面 `bringToFront()` 再切回，本页 `visibilitychange` 0 次、`visibilityState` 始终 `visible`（完整 Chromium 与缺省无头都一样）。合成法可行：在页面上 `Object.defineProperty(document, "visibilityState", { configurable: true, get })` 覆盖后派发 `visibilitychange`，处理器里读到覆盖值；`window` 上派发 `online` 收得到。
6. **实测三：哪些事件算「用户改的」**：Playwright 的 `fill` / `type` / 点击复选框 / 键盘拨复选框发出的事件 `isTrusted` 为真；`selectOption` 发的 `input` / `change` 是合成派发、`isTrusted` 为假（真实用户改选下拉是可信事件）。
7. **加载函数的形态决定了「后台」这个身份只能靠票传**：十三个模块登记的是 `async function reload()`、不接形参；audit.js:87、memory-detail.js:147、stats.js:45 接 `{ background }`（给要在 `load` 之前动界面态的页面读）；search.js:44 的 `run()` 没有查询词早退；profile.js:20-45 的 `reload()` 在 `load` 之前画一次骨架、等 `selfFace` 的结论。十七个模块各恰一处 `load(state, render, …)`。
8. **用 `load` 返回值的五个模块都只认 `=== true` / `=== "same"`**（audit.js:97、memory-detail.js:165、stats.js:63、entities.js:35-38、transcript-detail.js:74）——「这次没有落地」回 `false` 对它们是空操作。
9. **模态框挂在 `document.body`**（`common.js:263-266`，在 `#page-body` 之外）；外壳的页头与侧栏没有输入控件（`common.js:575-592`）。页面模块的模板里有文本类 `<input>` 的是八个（audit 的操作者 / 起止时间、entities 的别名 / 检索词 / 范围、memories 的范围〔范围名取不到时回落成输入框〕、profile 的显示名 / 邮箱、search 的查询词 / 范围、transcripts 的五个筛选框、users 与 webhooks 的检索词框），有复选框的是两个（handoffs 1 个、review 2 个）；四个详情页、stats、system、acl 没有文本框。
10. **守卫钉着 `load` 与登记助手的用例有四个**（`crates/lingtai-server/tests/static_ui.rs`，行号取自基线）：`a_failed_first_load_renders_an_empty_state_instead_of_the_skeleton`（`:2364`——失败分支）、`a_reload_keeps_the_old_row_and_drops_stale_completions`（`:2788`——序号、入口两支、`settle`、失败分支、成功分支、收尾）、`a_page_revalidates_when_restored_from_the_back_forward_cache`（`:2930`——登记助手的头、十七个模块各恰一处登记与引入）、`a_restore_revalidation_runs_in_the_background`（`:2979`——`load` 的五处、`const landed = new WeakMap();`、登记助手的两处）。四个都按 `export const load = async (state, render, fn) => {` 或 `export const refetchOnRestore = (reload) =>` 切片找字面——所以实现不拆 `load`，只同步字面（Ruling R-28-9）。

11. **登记的加载函数都不把 `load` 的返回值交回去**（T1 审查处置时逐个模块核过）：十七个模块里十二个是 `await load(...)` 之后直接结束或返回自己的对象，五个（audit.js:97、memory-detail.js:165、stats.js:63、entities.js:35-38、transcript-detail.js:74）把返回值接进局部变量自用；登记助手拿到的回调结果一律不是 `load` 的三态。——所以登记助手只能凭票认出「这一次是不是它起的」，认不出「这一次放行了没有」；Ruling R-28-11 的「不补跑」与变异 VB1 只在助手级矩阵（替身把返回值交回去）上钉得住。

## 二、设计

### 1. 触发面：三条，同走后台重验（`common.js`，T1）

`refetchOnRestore(reload)` 之内登记三个监听，都走同一条路——发票，紧随其后页面的加载函数凭票认出自己该走后台：

| 触发 | 监听 | 票 |
|---|---|---|
| bfcache 恢复 | `pageshow` 且 `persisted` | 必验（批 N 二十七级的现状，一字不改） |
| 切回本页 | `document` 的 `visibilitychange` 且 `document.visibilityState === "visible"` | `soft`——按下面三条放行 |
| 网络恢复 | `window` 的 `online`，且此刻页面可见 | 同上 |

`soft` 票在 `load` 的入口判三件事，全过才重验，否则回 `false`、什么都不做（不发读、不动画面、不动 `state`）：

- **陈旧**：距上一次**落地**（含「没变」的那一次）满 `STALE_MS = 5000` 毫秒。没落地过的算陈旧；失败不记时刻——紧接着的切回 / 网络恢复照常再试（Ruling R-28-10）。
- **没有草稿**：页面主体里没有「用户改过、且还连在文档里」的表单控件。
- **没有别的加载在途**：在途的那一次会带着新数据落定，不另起、也不顶掉它。

可见门在监听里判、不在入口：`online` 的监听自己判 `document.visibilityState === "visible"`，`visibilitychange` 的事件本身就是「到了可见」。恢复那一张票不走这三条：它是「离开前那一帧可能已经旧了、也可能停在 401 早退上」的补跑。

### 2. 去重：这份登记起的重验在途时，后到的触发算同一次

真实恢复时 `visibilitychange` 先于 `pageshow` 到（§一-4）。数据已旧的话切回那一张票先起了一次重验，紧接着恢复那一张若再起一次，一次恢复就重发两遍主读。登记助手自己记着「在途」：发票时记下这一张，加载函数落定时清掉；在途期间新的触发直接忽略。顺序反过来（先 `pageshow` 后 `visibilitychange`）同理。它落定之后再来的触发照常处理。在途的那一次失败了也不补跑被忽略的那一次，等下一次触发（Ruling R-28-11）。

### 3. 草稿：只认用户的事件，只认还在屏上的控件

`common.js` 在 `document` 上听 `input` / `change`（冒泡阶段），事件 `isTrusted`、目标是 `#page-body` 里的元素就把目标记进一个集合。每来一个事件、每次判「有没有草稿」都先把已经离开文档的控件（随某次重画换掉了）从集合里删掉——被换掉的控件经父子链钉着整棵旧的页面主体子树，不清会按重画次数累积（Ruling R-28-12）；判的时候看集合空不空。模态框挂在 `document.body` 下，里面的输入不算——落地重画的是 `#page-body`，碰不到它。

让路是静默的：没有提示条。用户要新数据，改一次筛选或点一次查询就是一次用户发起的重取（已知边界，见 §三-4）。

### 4. 没成功加载过的页面：切回就照首载分支重跑

首次加载失败（5xx / 403 / 网络）的页面留在失败空态上。没成功加载过的页面没有落地时刻——切回本页 / 网络恢复时 `soft` 票放行——此时「有票且加载过」不成立，走的正是批 N 二十七级给恢复那张票定下的首载分支（`static_ui.rs` 的 K1-H 钉着：置 `loading`、入口渲染、不盖遮罩；profile.js 的「没加载过先画一次骨架」也与它同形）。成功就出画面；再失败回到失败空态、原因在横幅里，紧接着的下一次切回 / 网络恢复照常再试（失败不算落地，Ruling R-28-10——合盖睡醒时切回那一次常在网络恢复之前失败，网络恢复那一次要补得上）。

### 5. 代码落点

`common.js`：

- `refetchOnRestore`（替换 `:147-159`）：闭包里 `let active = null;`，`attempt(isSoft)` 发票（`restoreTicket = isSoft ? { soft: true } : {}`）并在 `.finally` 里清票与 `active`；`pageshow` → `attempt(false)`，`const soft = () => attempt(true);`，`visibilitychange`（visible）与 `online`（可见）→ `soft()`。
- `load`（函数不拆——四个守卫用例都按它的签名切片）：入口先 `const ticket = restoreTicket;`，「有票且加载过」那一行与取票即清照旧（守卫钉着的字面一字不改），紧接着放行那一行：

  ```js
  const ticket = restoreTicket;
  const background = restoreTicket !== null && state.loaded === true;
  restoreTicket = null;
  // soft 票（切回本页 / 网络恢复）：数据够旧、页面主体里没有用户的草稿、没有别的加载在途（在途的那次会带着新数据落定）才重验
  if (ticket?.soft && !((inflight.get(state) ?? 0) === 0 && !hasDraft() && Date.now() - (landedAt.get(state) ?? 0) >= STALE_MS)) return false;
  ```

  其后原样，只动取数那一段：前面加在途计数、`catch` 之后配 `finally` 减回来（在途 = 取数还没落定），落地（含「没变」）记一次落地时刻、失败不记：

  ```js
  let result;
  inflight.set(state, (inflight.get(state) ?? 0) + 1);
  try {
    result = await fn();
  } catch (e) {
    if (e.status === 401 || seq !== state.loadSeq) return false;
    state.loadError = e;
    if (!background) settle(); // 后台重验失败：画面不动，原因进横幅
    banner(e.message);
    return false;
  } finally {
    inflight.set(state, inflight.get(state) - 1);
  }
  if (seq !== state.loadSeq) return false;
  landedAt.set(state, Date.now());
  ```
- 新增模块级：`const STALE_MS = 5000;`、`const landedAt = new WeakMap();`、`const inflight = new WeakMap();`、`const drafts = new Set();` 与 `dropGone` / `noteEdit` / `hasDraft` 三个内部函数（`noteEdit` 与 `hasDraft` 开头都先 `dropGone()`）。
- 登记行注释（十七个页面模块各一行，代码不动）：「后退 / 前进回到本页：把自己的加载重跑一遍」→「回到本页（bfcache 恢复 / 切回标签页 / 网络恢复）：后台重验，见 common.js」；memories / search 两处原有的括注保留。

### 6. 行为对照

| 场景 | 改前 | 改后 |
|---|---|---|
| 切到别的标签页 ≥ 5 秒再切回 | 停在离开前的那一帧 | 后台重验：数据没变画面不动；变了落地重画；失败画面不动、原因进横幅（实体页例外：失败时会把展开的行收起并重画，§三-17） |
| 切走又立刻切回（< 5 秒） | 不动 | 不动（未到陈旧度） |
| 离开页面（变 hidden） | 不动 | 不动 |
| 网络恢复且页面可见、数据已旧 | 不动 | 后台重验；页面不可见时不验，等回到可见那一次 |
| 页面主体里有用户改过的输入 | 不动 | 让路：不重验（主读不增、输入还在） |
| 模态框里打着字 | 不动 | 照常重验；模态框与里面的字不受影响 |
| 用户发起的重取在途时切回 | 不动 | 不另起、不顶掉在途的那次 |
| 首载在途时切回 | 不动 | 不另起 |
| 首次加载失败的页面，切回 / 网络恢复 | 停在失败空态 | 紧接着就照首载分支重跑：成功出画面；失败回失败空态，下一次触发照常再试 |
| 合盖睡醒（切回那次取数失败，一两秒后网络恢复） | 不动 | 切回那次失败、原因进横幅；网络恢复那一次再试——试成了落地、横幅收起 |
| bfcache 恢复 | 必验，主读恰重发一遍（批 N 二十七级） | 不变；数据已旧时切回与恢复两个触发算同一次，仍恰重发一遍 |
| 用户发起的重取（筛选 / 翻页 / 写操作之后） | 前台：盖遮罩、置 `inert`、入口与落地各画一次 | 不变 |

## 三、边界与裁定

1. **Ruling R-28-1（触发面取哪几条）**：`visibilitychange`（到 visible）与 `online`，两条都带可见门；不接 `focus`。——理由：主流数据层的缺省就是这两条（§五）；同仓的审核角标已经只设可见门；桌面双窗并排时 `focus` 一来一回过于频繁。代价：并排两个窗口之间点来点去不重验——用户要新数据仍可自己发起重取。
2. **Ruling R-28-2（陈旧度）**：两个新触发面看陈旧度，`STALE_MS = 5000`；bfcache 恢复不看。——理由：主流也在这两个触发面上重取（TanStack 缺省 `staleTime` 为 0，等于每次聚焦都重取、靠在途复用兜底；SWR 的聚焦那条缺省带 5 秒节流、另有 2 秒去重窗——§五）；本仓是自托管单机服务、每次重验是一到几条读，5 秒的窗口吸收「切走立刻切回」与 `visibilitychange` / `online` 同时到这类抖动（与 SWR 的焦点节流同一个量级）；恢复是离开前那一帧的补跑，语义不同。代价：切回后最多晚 5 秒才看到新数据——只在「落地不到 5 秒就离开、离开超过一会儿再回来」这一种时序下发生，且下一次切回 / 网络恢复会补上。常量写死不进配置（§七）。批 N 二十七级规格 §七-6 把它与「加载态延迟」的耗时分布量测（批 N 二十六级规格 §七-3）绑在一起议——本批拆开：陈旧度是一个时间窗，加载态延迟（骨架闪不闪的阈值）是另一件事，照旧挂账。——**Ruling R-28-10 修订**：这段代价分析只算了「落地不到 5 秒就离开」，漏了一种时序（切回那次取数失败、网络恢复紧跟其后），见本节第 13 条。
3. **Ruling R-28-3（去重与在途）**：这份登记起的重验在途时后到的触发忽略；`soft` 票遇到任何在途加载都不另起；恢复那张票照旧可以顶掉在途的前台重取（批 N 二十七级的行为，K1-E / K1-F / J7′ 钉着）。——理由：软票的触发远比恢复频繁，不能让「切回标签页」去顶掉用户刚点的那次重取（顶掉之后那次重取的收尾没人做——批 N 二十七级终审 M-1 那一类问题）。代价：在途标记不分票种——登记起的那次加载（现在每次切回 / 网络恢复都可能是它）挂住不落定时（`api.js` 的 `fetch` 没有超时），其后的触发连同真实的 bfcache 恢复票都被吞，直到那个 Promise 落定；批 N 二十七级没有在途标记，挂住的那次会被下一次恢复顶掉。只有登记起的那次挂住才撞上——用户发起的重取挂住时恢复票照旧顶掉它。与「被顶掉的读不中止」一起看请求层（批 N 二十七级规格 §七-8），本批不改。
4. **已知边界：让路是静默的**：页面主体里有草稿时切回不重验、也不提示「有新数据没显示」。用户发起的重取结束时页面主体重画（401 早退除外），被换掉的控件清出集合，之后的切回照常重验；打字又删光的控件仍算草稿，直到它随重画换掉（第 5 条的代价）。与「恢复必验、数据变了草稿丢」（批 N 二十七级规格 §七-2）相比，这里是另一头的保守：宁可旧一会儿，不丢没提交的输入。提示条记后续账（§七-1）。
5. **Ruling R-28-4（草稿怎么认）**：事件法（用户的事件 + 目标是否还在文档里），不取「落地时拍一份控件值快照、触发时比对」。——理由：页面在落地之后还会异步补画（会话详情页的提炼产出卡、范围名称回填），值快照会把它们认成改动；事件法只认用户真改过的。代价：改回去（打字又删光）的控件仍算草稿，直到它随重画换掉。
6. **Ruling R-28-5（没成功加载过的页面）**：`soft` 票放行之后走既有的首载分支，不另开「后台重试」形态。——理由：`background` 的判据「有票且加载过」不动（守卫钉着的那一行一字不改），profile.js「没加载过先画一次骨架」之类的页面代码与前台路径自洽；批 N 二十六级规格 §七-1 的手动重试入口照旧是另一批。
7. **Ruling R-28-6（登记助手不改名）**：名字里的 Restore 现在只说对三分之一，但十七处调用、守卫字面、批 N 二十七级的规格与套件都建在它上面；本批只改调用点的注释。改名记后续账（§七-3）。
8. **Ruling R-28-7（审核角标不并入）**：角标读的也是 `/api/stats`，与统计页主读同一条路径，套件分不开；「切回即刷角标」与外壳的身份信息刷新（批 N 二十六级规格 §七-6）同属外壳域，另批做（§七-2）。
9. **Ruling R-28-8（时钟与套件的造法）**：落定时刻取 `Date.now()`；套件在页面里包一层 `Date.now` 往前拨（60 秒造陈旧、4.9 / 5.1 秒卡边界），不等真时间。代价：墙钟往回拨（NTP 大步校正、手动改时间）之后，距落地的差值偏小或为负，软票一直被陈旧度拒，直到墙钟重新追上「落地时刻 + 5 秒」——拨回多少就停多久（至多再加 5 秒）；恢复票与用户发起的重取不受影响。主流数据层同样取墙钟差（TanStack `timeUntilStale`：`Math.max(updatedAt + (staleTime || 0) - Date.now(), 0)`）。要防得改 `performance.now()`、套件里包 `Date.now` 的夹具跟着换包装对象——本批不改。
10. **Ruling R-28-9（实现迁就守卫的找法，守卫只同步字面）**：`load` 不拆函数——四个守卫用例按它的签名切片找字面，拆成计数外壳与内层函数就得跟着改四处找法；在途计数改为围着取数那一段的 `try / finally`。同步的字面四处：成功分支多一行记落地时刻（`a_reload_keeps_the_old_row_and_drops_stale_completions`；失败分支那一处在 T1 审查处置之后退回基线原样——处置之前同步过），登记助手的头（`a_page_revalidates_when_restored_from_the_back_forward_cache`），切片终点与发票那一行、`finally` 那一段（`a_restore_revalidation_runs_in_the_background`）；另加新用例 `a_return_triggers_respect_staleness_and_drafts`（除字面之外另有两处结构断言：取票那一行在取票即清之前、`landedAt.set(` 在 `load` 切片里恰一处——T1 审查处置时补的）。——理由：找法越少动，钉着的旧字面越不会被顺手改走样。代价：在途的口径是「取数还没落定」，取数落定之后到落地渲染之间的同步段落不在计数里（那一大段里没有可以让事件插进来的等待）。
11. **失败出口与恢复重验同形**：软票起的重验失败（5xx / 403 / 网络）画面不动、原因进横幅，`state.loadError` 记着；答 401 画面不动、直接跳登录；「没变」之后上一次失败留下的 `state.loadError` 留旧值（批 N 二十七级规格 §三-9 已记，不在改动面）。「画面不动」是加载助手的契约（它不渲染）；页面自己的收尾可以另画——实体页是已知例外，见第 17 条。
12. **不动的东西**：`refetchOnRestore` 传给加载函数的实参仍是 `{ background: true }`；`load` 的返回值契约不变（`true` / `false` / `"same"`，软票没放行回 `false`）；用户发起的重取、首载、恢复重验三条路的行为不变。
13. **Ruling R-28-10（失败不算落地——撤销「刚失败过不重验」）**：陈旧度只锚在上一次**成功落地**上（含「没变」的那一次），没有 401 的失败不记时刻。——理由：T1 任务审查的 Important 1——合盖睡醒这条主线场景里，切回那一次取数常在网络恢复之前失败，失败锚点把一两秒后到的 `online` 票挡在陈旧度外面，报错横幅不会自己消失；Ruling R-28-2 的代价分析漏了这一种时序。主流数据层的陈旧度锚在数据上：TanStack `useQuery` 参考里 `isStale`「Will be true if the data in the cache is invalidated or if the data is older than the given staleTime」——只提数据失效与 `staleTime`，失败不在其列（`dataUpdatedAt` 与 `errorUpdatedAt` 是两个量；构建产物里 `isStaleByTime` 只读 `dataUpdatedAt`，失败那一支只写 `errorUpdatedAt`——§五）。触发面由用户动作与网络状态变化驱动、不会自己循环，失败锚点要防的「打挂掉的服务」并不存在。审查者给的另一条路（`online` 票不以失败为锚、切回票保留失败锚）要多一个票种与一个时刻表。代价：服务不可达时用户每切回一次多一次失败的读，答 403 / 404 之类从未落地的页面（落地时刻从未记过，恒陈旧）每次切回 / 网络恢复重读一次——触发面只有三个监听，由用户动作与网络状态变化驱动、不会自己循环，每次一到几条读（主流也是这样）；`settledAt` 改名 `landedAt`；K2-7 / P-21 / P-22 三条断言改写，新增 K2-10；变异 VA13 改成反义（失败也算落地）。
14. **Ruling R-28-11（在途期间被忽略的触发，若在途那次失败不补跑）**：登记助手照旧「在途时后到的触发忽略」；若在途那一次失败，被忽略的那一次不补跑，等下一次触发。——理由：补跑要让 `load` 把结果写回票上、助手再判，是一套新的状态机；这一种时序比 Important 1 的窄得多（取数在没网时多半立刻失败、在途窗口只有几毫秒）。判错的代价：睡醒时偶发一次「横幅留着、要再切回一次才刷新」。**已知边界**，记后续账（§七-9）。
15. **Ruling R-28-12（草稿集合每来一个事件就清理）**——T1 任务审查的 Minor 2：清理原先只在判草稿时做，被换掉的控件经父子链钉着整棵旧的页面主体子树，逐字搜索、反复提交又不切标签页的会话里按重画次数线性增长。抽 `dropGone()`，`noteEdit` 与 `hasDraft` 开头都调。
16. **Ruling R-28-13（后台重验入口照旧收横幅）**——T1 任务审查的 Minor 5：切回 / 网络恢复起的重验在入口一律收横幅，与「数据没变画面不动」字面不符。这是批 N 二十七级给恢复定的同一条语义，改它要动上一批的断言与变异——本批不改，记后续账（§七-8）。判错的代价：带着报错横幅切走、切回时数据没变的那一次，横幅在入口就没了（画面因此动了一处）。
17. **已知边界：实体页的后台重验失败会收起展开行**（整分支终审 M-4）：`entities.js` 的 `reload()` 收尾里「失败」那一支把展开行收起并重画（`expanded = null; render()`）——注释写的是给用户发起的重读失败留的（那时展开的是占位），后台重验失败时展开的却是完整详情卡。批 N 二十七级的恢复路径上同样如此（上一批规格 §二-1 的 H4、§二-4 行为对照里的同一句「画面不动」在实体页上本就不成立）；本批把触发面扩到每次切回与网络恢复，撞上的机会多了——切回那次失败（睡醒后网络还没好的那一下）之后展开行没了，网络恢复补上、回 `"same"` 不重画，它不会自己回来。本批不修：修它要动 `static/js/entities.js`（`reload` 接 `{ background }`；范围见 §七-10），浏览器级变异批与浏览器级全套得在处置之后的尖端上重跑。记后续账（§七-10）。

## 四、验证计划

只动前端、验证脚本与文档——按 `docs/testing.md` §3.7 分级：不跑全量门；分级门 = `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test -p lingtai-server --all-targets`；改了 `static/`，浏览器级全套 `scripts/ui-verify.sh --form both --build` 在分支尖端上跑。

### T0：验证脚本先行（`scripts/ui-verify/suite-pages.cjs`）

夹具（放在既有 `restore` / `countGets` 旁）：

- `reshow(pg, vis = "visible")`：页面上覆盖 `document.visibilityState`、派发 `visibilitychange`、删掉覆盖——合成「回到可见」；传 `"hidden"` 合成「离开」。
- `backOnline(pg)`：`window` 上派发 `online`。
- `age(pg, ms)`：页面里包一层 `Date.now`（同一个文档里可以重复拨），把时钟往前拨 `ms`。

新增断言（名字落定后就是变异表点名的对象；「修前红」= 在未实现的代码上红）：

| 编号 | 断言名（逐字） | 修前 |
|---|---|---|
| K2-1 | 加载助手·切回本页：落地够久之后切回——走后台（实参 { background: true }、不盖遮罩、不置 inert、入口不渲染），数据没变回 "same"、不重画、state 不动；数据变了落地回 true、重画一次、state 并入新结果 | 红 |
| K2-2 | 加载助手·陈旧度：落地后 4.9 秒切回不重验、5.1 秒重验；刚重验过的那一次也算落定——紧接着再切回不重验 | 红 |
| K2-3 | 加载助手·可见门：离开（visibilitychange 到 hidden）不重验；页面不可见时网络恢复不重验 | 绿（靠变异 VA10 / VA11） |
| K2-4 | 加载助手·网络恢复：落地未到陈旧度不重验；陈旧之后重验一遍（走后台、数据没变不重画） | 红 |
| K2-5 | 加载助手·在途去重：切回起的那次重验在途时，紧随其后的恢复与再一次切回都不另起（读恰一次）；它落定之后恢复照旧重验 | 红 |
| K2-6 | 加载助手·切回不顶掉在途的加载：用户发起的重取在途时切回——不另起、在途的那次照旧盖着遮罩并落地；首载在途时切回——不另起 | 绿（靠变异 VA9；修前切回根本不起读） |
| K2-7 | 加载助手·没成功加载过的页面：首载失败之后紧接着切回，照首载分支重跑一遍（置 loading、入口渲染、不盖遮罩），加载函数收到的实参是 { background: true }；成功落地——落地之后紧接着再切回：数据新，不重验 | 红 |
| K2-8 | 加载助手·软票的失败出口：重验失败——回 false、不重画、记下错误、横幅带原因；答 401——回 false、什么都不动；加载函数没走到 load——票收回，之后的加载照旧是前台 | 红 |
| K2-9 | 加载助手·被拒的软票之后紧跟恢复票：陈旧度不够被拒的——恢复照旧重验（读恰一次、落地）；取数在途被拒的——恢复照旧顶掉在途的那次并落地 | 绿（T1 审查处置时新增；钉的是「被拒的软票不影响紧跟其后的恢复票」这条不变量——靠变异 VB1） |
| K2-10 | 加载助手·失败不推迟下一次触发：切回起的重验失败之后，网络恢复紧接着到——再试一次；再切回也再试；试成了就落地、横幅收起 | 红（T1 审查处置时新增） |
| P-1…P-17 | 切回本页时重验：〈页面〉——落地未到 5 秒不重验；过了之后切回：主读恰重发一遍、数据没变、页面主体没有重画（没有遮罩、不置 inert、没有横幅）（十七个页面各一条，接在既有的十七页循环里） | 红 |
| P-18 | 切回本页时让路：检索页的查询框里打着字——切回与网络恢复都不重验（主读不增）、打进去的字还在；提交之后（控件随重画换掉）切回照常重验 | 红 |
| P-19 | 切回本页时重验：模态框里打着字不算草稿——Webhook 页打开新建模态框、在里面打字之后切回：清单重验一遍（主读恰多发一次），模态框还在、打进去的字还在 | 红 |
| P-20 | 切回本页时重验：服务端的数据变了——落地重画：列表带上新的一条、离开前打在首行上的标记不在了、没有遮罩 | 红 |
| P-21 | 切回本页时重验失败：旧行留屏（标记还在）、画面不动、原因进横幅、没有遮罩；网络恢复紧接着到就再试一次——没变不重画、横幅收起 | 红 |
| P-22 | 切回本页时重验：首次加载失败的页面自愈——失败空态留在屏上；紧接着切回就重试：清单读恰多发一次、行出来了、横幅收起、没有骨架 | 红 |
| N1C | bfcache 真实往返·数据已旧：恢复之前把页面的时钟拨旧——真实恢复先发 visibilitychange 再发 pageshow（persisted = true），两个触发算同一次：主读恰重发一次、没有遮罩、不置 inert、画面不动 | 绿（靠变异 VA8：没有去重时一次恢复重发两遍） |

K2（助手级时序矩阵，宿主 = 团队页，与 K1 同一套替身与读数口径）在 `page.evaluate` 里合成事件、拨时钟；草稿那几条在矩阵里造不出来（页面内派不出用户的事件），放在页面级流程里用 `fill` 量。

T0 落定之后的两次订正（记档）：**订正一**——P-22 故意造的首载 500 没挂「期望 4xx」白名单，`visible-retry` 页的收尾检查多红一条，补挂 / 撤两处（撤之前先 `drain`）。**订正二**——T1 绿跑 394 / 395 抓出：K2-2 的最后一项预登记写成 `C.last === "same"`，实读是 `false`（场景 C 的第三次切回：登记助手照样发票、照样调加载函数，`load` 入口没放行回 `false`——§二-2 与 `common.js` 头注释写的契约）；订正成 `C.last === false`，比原写法更严（加载函数被调过、不是上一次留下的 `"same"`，且入口回绝）。修前红里这一项读的是 `"没跑"`，订正后修前同样红。**订正三（T1 任务审查处置时，Ruling R-28-10）**——K2-7 / P-21 / P-22 三条里的「刚失败过不重验 / 不重试」改写成正向（紧接着的触发照常再试），新增 K2-10（睡醒场景：切回起的重验失败 → 网络恢复再试 → 再切回再试 → 试成落地、横幅收起）与 K2-9（被拒的软票之后紧跟恢复票仍必验，两半：陈旧度不够被拒、取数在途被拒）。夹具与断言订正两处：K 格第二次切回没放行时，登记助手的回调照样把 `load` 的返回值 `false` 记进读数——落地那一刻的读数先存下来再去看第二次切回（订正之前的那一遍修后读数 396 / 397，红的只有它）；K2-7 里 `reads` 的常量数的是全部取数（首载失败那一次也算），落地时是 2 而不是手写的 1（第二遍修后读数抓出来，中止之后订正重取）。最终套件在修前 / 修后实现上的读数见 §六。

### T1：实现与守卫

- `crates/lingtai-server/static/js/common.js`：§二-1 … §二-5。
- 十七个页面模块的登记行注释。
- `crates/lingtai-server/tests/static_ui.rs`：三个用例的字面同步四处（Ruling R-28-9——找法不动；T1 审查处置之后失败分支那一处退回基线原样）；新增 `a_return_triggers_respect_staleness_and_drafts`，钉改变行为的字面（每条配一条守卫变异；T1 审查处置时补了位置断言、计数断言与三处字面——Minor 4 的守卫缝）：

| 编号 | 字面（新用例 `a_return_triggers_respect_staleness_and_drafts` 钉；每条配一条守卫变异——把字面改走样，新用例须红） | 钉的是什么 |
|---|---|---|
| HB1 | `addEventListener("pageshow", (e) => { if (e.persisted) attempt(false); });` | 恢复那张票不带 soft——必验 |
| HB2 | `document.addEventListener("visibilitychange", () => { if (document.visibilityState === "visible") soft(); });` | 切回本页的触发与它的可见门 |
| HB3 | `addEventListener("online", () => { if (document.visibilityState === "visible") soft(); });` | 网络恢复的触发与它的可见门 |
| HB4 | `const soft = () => attempt(true);` | 切回本页与网络恢复这两个触发面发的是 soft 票 |
| HB5 | `if (active) return;` 之后紧跟 `const ticket = (restoreTicket = isSoft ? { soft: true } : {});` 与 `active = ticket;` | 在途去重；soft 票带标记 |
| HB6 | `if (restoreTicket === ticket) restoreTicket = null;` 之后紧跟 `if (active === ticket) active = null;` | 落定之后收票、清在途 |
| HB7 | `const ticket = restoreTicket;` 在 `restoreTicket = null;` 之前（位置断言，不只是存在） | 票在取票即清之前读出来——读晚一步拿到的永远是空票 |
| HB8 | 放行那一行里的 `!hasDraft() && ` | 没有草稿才重验 |
| HB9 | 放行那一行里的 `(inflight.get(state) ?? 0) === 0 && ` | 没有别的加载在途才重验 |
| HB10 | 放行那一行里的 `Date.now() - (landedAt.get(state) ?? 0) >= STALE_MS`（变异一：去掉比较） | 数据够旧才重验 |
| HB11 | 同上（变异二：`>=` 改 `<`） | 陈旧度的方向 |
| HB12 | `inflight.set(state, (inflight.get(state) ?? 0) + 1);` 之后紧跟 `try {` 与 `result = await fn();` | 取数在途计入 |
| HB13 | `return false;` 之后紧跟 `} finally {` 与 `inflight.set(state, inflight.get(state) - 1);` | 取数落定之后减回来 |
| HB14 | `if (seq !== state.loadSeq) return false;` 之后紧跟 `landedAt.set(state, Date.now());` | 落地记时刻 |
| HB15 | `landedAt.set(` 在 `load` 切片里恰一处 | 失败不记时刻（Ruling R-28-10） |
| HB16 | `const STALE_MS = 5000;` | 陈旧度 5 秒 |
| HB17 | `const landedAt = new WeakMap();` | 落地时刻按 state 记 |
| HB18 | `const inflight = new WeakMap();` | 在途计数按 state 记 |
| HB19 | `const dropGone = () => {` … `for (const el of drafts) if (!el.isConnected) drafts.delete(el);` | 离开文档的控件不再算 |
| HB20 | `const noteEdit = (e) => {` 之后紧跟 `dropGone();` | 每来一个事件先清（Ruling R-28-12） |
| HB21 | `if (e.isTrusted && e.target instanceof Element && e.target.closest("#page-body")) drafts.add(e.target);` | 草稿只认用户的事件、只认页面主体里的控件 |
| HB22 | `document.addEventListener("input", noteEdit);` 与 `document.addEventListener("change", noteEdit);` | 输入与改选都记 |
| HB23 | `const hasDraft = () => {` 之后紧跟 `dropGone();` 与 `return drafts.size > 0;` | 判草稿之前也清一遍，之后看集合空不空 |
登记行的注释不钉（守卫只钉改变行为的字面）。HB1 在 `a_page_revalidates_when_restored_from_the_back_forward_cache` 里另钉一次；HB5 的发票那一行与 HB6 的 `finally` 那一段在 `a_restore_revalidation_runs_in_the_background` 里另钉；HB14 在 `a_reload_keeps_the_old_row_and_drops_stale_completions` 里另钉；HB15 反过来——失败分支那一行在 `a_failed_first_load_renders_an_empty_state_instead_of_the_skeleton` 里钉着原样（`state.loadError = e;` 之后紧跟 `settle`，中间不记时刻）。HB20 改的是行为不变的字面（`noteEdit` 里那一处调用删掉之后，`hasDraft` 开头还会清一遍）——钉它是防改写时把清理顺手挪走（T1 任务审查 Minor 4）；HB19（清空 `dropGone` 的函数体）行为会变——被换掉的控件从此留在集合里，用户在页面主体里改过一次之后切回 / 网络恢复再也不重验（Ruling R-28-12 要防的累积的极端形态），所以除守卫之外另配浏览器级变异 VA16（整分支终审 M-2）。HB17 / HB18（`WeakMap` 换 `Map`）同样行为不变——十七个模块的 `state` 都是模块级对象，一份文档里一个页面一份，换成 `Map` 只是这些条目跟着文档活到完、页面套件上分不出差别；钉的是字面，防改写时把弱引用换成强引用（同一条 Minor 点名记一笔）。

守卫变异与字面同号（控制目录变异表的 HB1–HB23，每条把对应的那一处字面改走样，新用例须红）；其中 HB1 / HB2 / HB3 / HB10 / HB11 / HB14 / HB15 / HB21 与浏览器级的 VA12 / VA1 / VA2 / VA4 / VA3 / VA14（第一处）/ VA13 / VA7 是同一处改动，HB8 / HB9 与 VA5 / VA9 是同一处改动，HB5 另与上一批的守卫变异 HA8 同一处改动；HB4 / HB6 / HB7 与 HB12 / HB13（取数计数）、HB16 … HB18 / HB20 / HB22 / HB23 只给守卫；HB19 另与浏览器级的 VA16 是同一处改动。HB4 / HB6 / HB7 的行为会变——前两条让软票不带标记（`const soft` 发不带 `soft` 的票、票读到的是 `null`），整条放行闸被绕过；HB6 让在途标记落定之后不清，其后的触发全被吞——浏览器级没有为它们单独配变异（§七-12）。

### 变异表（浏览器级前端变异，改 `common.js` 一处；预登记「预期点名」）

| 编号 | 变异 | 预期点名（T1 审查处置之后对着新套件的每一格、每一条页面级流程逐个变异重推） | 预期 |
|---|---|---|---|
| VA1 | 删 `visibilitychange` 的登记 | K2-1、K2-2、K2-5、K2-7、K2-8、K2-10、P-1…P-17、P-18 … P-22（只靠网络恢复 / 恢复的 K2-4、K2-9 不红） | killed |
| VA2 | 删 `online` 的登记 | K2-4、K2-10（第二次）、P-21（补验那一次） | killed |
| VA3 | 陈旧度判反（`>=` → `<`） | K2-1、K2-2、K2-4、K2-5、K2-7、K2-8、K2-9（前半反过来被放行）、K2-10、P-1…P-17、P-18 … P-22 | killed |
| VA4 | 陈旧度恒真（去掉时间比较） | K2-2、K2-4、K2-7（后半）、K2-9（前半）、P-1…P-17（前半）——都是「新鲜时被拒」的那一半；P-18（草稿判定还在）、P-21 / P-22（失败之后本来就要再试）、K2-10 不红 | killed |
| VA5 | 去掉草稿判定 | P-18 | killed |
| VA6 | 草稿不限页面主体（去掉 `closest`） | P-19 | killed |
| VA7 | 去掉 `isTrusted` | —（套件里没有页面代码自己派发 `input` / `change` 的流程能分出它；K2 的合成事件都不可信、页面级的草稿都走 `fill`） | 存活（HB21 盖） |
| VA8 | 删在途去重 | K2-5、N1C | killed |
| VA9 | 去掉「没有别的加载在途」 | K2-6（两半）、K2-9（后半：取数在途时另起一次） | killed |
| VA10 | 删 `online` 的可见门 | K2-3（后半） | killed |
| VA11 | 删 `visibilitychange` 的可见门 | K2-3（前半） | killed |
| VA12 | 恢复那张票也套软票的放行 | 批 N 二十七级的恢复断言——十七页的恢复循环、「恢复后重验走后台」的会话详情页 / 个人设置页两条、K1 的四条（有票且加载过 / 数据变了 / 失败 / 后台重验在途时用户发起重取；「票遇首载那一帧」设计上不分）、N1，连 K2-9（两格：恢复票都因新鲜 / 在途被拒）共 25 条（初稿写「K1 的五条」等 27 条，实跑之后订正——§六）——连锁类，核心集全红即可 | killed |
| VA13 | 失败也算落地（`catch` 里补一行记落地时刻——T1 审查处置之前的写法） | K2-7（首载失败之后紧接着的切回被拒）、K2-10、P-21、P-22 | killed |
| VA14 | 「没变」那一次不记落地时刻 | K2-2 | killed |
| VA15 | 软票遇没成功加载过的页面也走后台 | K2-7（没走首载分支） | killed |
| VA16 | 清空 `dropGone` 的函数体（与守卫 HB19 同一处改动；整分支终审 M-2 配的） | P-18（提交之后换掉的查询框留在草稿集合里，后半不再重验）；其余流程都不经「草稿 + 软票」 | killed |
| VB1 | 被拒的软票把在途标记留下（它之后的触发都算在途去重吞掉） | K2-2、K2-4、K2-5、K2-7、K2-8、K2-9、K2-10（K2 那份文档从场景 C 第一次被拒起全被吞）。页面级流程不红：十七个模块登记的加载函数都不把 `load` 的返回值交回去（§一-11），这条变异靠「回调交回 `false`」才卡住 | killed |

预登记在 T0 落定、实跑之前对着断言行序逐条订正（批 N 二十七级规格 §四 的规矩：订正对实读、不按同组同形类推）。

上一批（批 N 二十七级）的变异在本批尖端上重跑的范围按机械规则取：**锚点落在本批结构性改写的区间（登记助手全函数、`load` 入口到取数落定那一段）或落在本批改写过的行上的**。浏览器级 17 条、16 处改动（FA1、FA2、FA5、FA6、FA10、FL6、FM1、FM2、FM3、FM4、M1、M2、M3、M4、M5、M7，另有 M6——它与 FL6 是同一处改动，只跑 FL6、M6 读它的读数；其中 M1 / M2 / M3 / FL6 另跑控制台套件——上一批的预登记在那边点了名；FM2 在上一批的控制台套件上只有中止读数、没有点名断言，这次不跑）；守卫级 73 条（HA1–HA26、GA1–GA22、G1–G25）全跑，加上 HB1–HB23。判决口径 = 上一批预登记的红集不少红（本批的新断言在那些变异下多半也红，多出来的逐条列出来归因，不算判决不过）。

### 流程

1. T0 落盘 → `node --check` → 页面套件（源码树形态）在未实现的代码上跑一遍，修前红读数落盘（预期 K2 / P / N1C 里标「红」的都红、标「绿」的绿、其余存量断言不变）。
2. T1 落盘 → 守卫（`cargo test -p lingtai-server --test static_ui`）→ 页面套件转绿 → 分级门。
3. 任务审查（T0、T1）→ 处置 → 变异批 → 浏览器级全套 → 整分支终审 → 处置 → 定向复审 → 收口五道 → 合并确认点。

## 五、对标（产品事实取一手出处；2026-12-26 取页核过原句，存档在批次控制目录；其中 TanStack 的事件面与在途口径、SWR 的缺省值、RFC 5861 是整分支终审 M-7 之后补取的或从早先的存档里补引的）

| 产品 | 做法（原句） | 本仓改前 | 差距 | 本批 |
|---|---|---|---|---|
| TanStack Query（`useQuery` 参考与 Important Defaults 页；事件面与在途口径取 npm 构建产物 `@tanstack/query-core` 的源码） | Important Defaults 页：「Query instances via `useQuery` or `useInfiniteQuery` by default consider cached data as stale.」；`focusManager` 缺省监听文档的 `visibilitychange`、不监听 window 的 `focus`：`window.addEventListener("visibilitychange", listener, false)`，`isFocused()` 回 `globalThis.document?.visibilityState !== "hidden"`；聚焦 / 重连两条都是陈旧才重取（`shouldFetchOn`：`value === "always" || value !== false && isStale(query, options)`）；`refetchOnWindowFocus` 缺省 `true`：「If set to `true`, the query will refetch on window focus if the data is stale.」；`refetchOnReconnect`：「If set to `true`, the query will refetch on reconnect if the data is stale.」「Defaults to `true` unless `networkMode` is `'always'`.」；`staleTime` 缺省 `0`：「The time in milliseconds after data is considered stale.」；`isStale`：「Will be true if the data in the cache is invalidated or if the data is older than the given staleTime」 | 只有 bfcache 恢复一条触发面 | 聚焦与重连两条缺省触发面都没有（事件面与本批同源） | 补上；陈旧度取 5 秒而不是 0（Ruling R-28-2）；陈旧度只锚在数据落地上、失败不更新它（Ruling R-28-10） |
| SWR（Revalidation 页；缺省值取 API 页） | 「When you re-focus a page or switch between tabs, SWR automatically revalidates data.」「This is helpful for refreshing data in scenarios like stale mobile tabs, or laptops that went to sleep. This feature is enabled by default.」；「To make sure the data is always up-to-date, SWR automatically revalidates when network recovers. This feature is enabled by default.」；缺省值（API 页原句）：`focusThrottleInterval = 5000`: only revalidate once during a time span in milliseconds、`dedupingInterval = 2000`: dedupe requests with the same key in this time span in milliseconds、`revalidateOnReconnect = true`: automatically revalidate when the browser regains a network connection (via `navigator.onLine`) | 同上 | 同上；SWR 点名的场景（手机上的旧标签页、睡醒的笔记本）正是本仓缺的 | 同上 |
| TanStack Query / SWR（在途） | TanStack 的 `fetch`：「If a fetch is already in flight, returns its promise instead of starting a new one, unless `fetchOptions.cancelRefetch` is set and the query already has data, in which case the current fetch is silently cancelled first.」——聚焦 / 重连起的 `refetch` 带 `{ cancelRefetch: false }`；SWR：聚焦 / 重连那两条走 `softRevalidate = revalidate.bind(UNDEFINED, WITH_DEDUPE)`，`shouldStartNewRequest = !FETCH[key] || !opts.dedupe` | 恢复票会顶掉在途的前台重取（批 N 二十七级） | 新触发面没有在途口径 | 软票遇到任何在途加载都不另起（Ruling R-28-3） |
| RFC 5861（stale-while-revalidate） | 「The stale-while-revalidate HTTP Cache-Control extension allows a cache to immediately return a stale response while it revalidates it in the background, thereby hiding latency (both in the network and on the server) from clients.」；「If a cached response is served stale due to the presence of this extension, the cache SHOULD attempt to revalidate it while still serving stale responses (i.e., without blocking).」 | 改前只有 bfcache 恢复这一种后台重验 | 触发面少两条 | 后台重验、没变不重画 / 变了落地重画，就是它的形态；差别在陈旧度——HTTP 缓存层由响应头的 `max-age` 与 `stale-while-revalidate` 给，这里是常量 5 秒 |
| MDN（事件定义） | `visibilitychange`：「fired at the document when its visibility status changes — for example, when the user switches browser tabs, navigates to a new page, minimizes or closes the browser, or on mobile, switches to a different app.」；`online`：「fired when the browser has gained access to the network and the value of Navigator.onLine switches to true.」 | — | — | 两个事件都按定义用；`online` 不保证某个站点可达，所以它起的也只是一次可能失败的重验（失败出口同恢复重验） |
| 本仓审核角标 | 30 秒轮询 + 可见门（`common.js:459-481` 的注释：「不可见跳 fetch——业界默认」） | 页面主体没有对应物 | 外壳与页面主体两套口径 | 页面主体的新触发面也只带可见门（Ruling R-28-7：角标的「切回即刷」另批） |
| 虚拟 DOM 类数据层（React Query + 表单） | 重取之后重渲染不丢输入——组件树按 key 复用（**推断**：各家表单库行为不同，这里没有取一手出处） | 本仓整块重写 `#page-body`，落地重画会丢输入 | 结构性差异 | 用「有草稿就让路」做保守近似（Ruling R-28-4、§三-4） |

没取到的（不引）：TanStack Query 的「Window Focus Management」专页（试过的路径都 404；文档站在整分支终审之后取页服务 500——`useQuery` 参考与 Important Defaults 两页的原句取自本批早先的存档）、SWR 的 options 页（404；同站的 API 页取到，上面三个缺省值出自那里）。SWR 把全局监听挂在哪个 DOM 事件上没有核到（API 页的原话是「window gets focused」），不写。

## 六、门与审查链

### 门（按 `docs/testing.md` §3.7 分级：只动前端、验证脚本与文档，不跑全量门——没有动 store 契约 / 迁移 / types / 工具链）

- **T0 修前红**（未实现的代码上；HEAD `688586b6` + 未提交的套件；源码树形态；11:00:36–11:07:08）：**366 通过 / 29 红**（套件 395 条）。红的 28 条 = 预登记要红的那些——K2-1 / K2-2 / K2-4 / K2-5 / K2-7 / K2-8、十七页的「切回本页时重验」各一条、K3 五条；读数都落在预期的那一项上（切回后主读 0 次、登记助手的替身没被调）。多出的一条不在预登记里：`visible-retry` 页的收尾检查记了故意造的 `http 500 /api/memories`（K3 最后一条的首载失败没挂「期望 4xx」白名单）——补挂之后**没有重跑修前红**（它只影响那一条收尾检查，随 T1 的绿跑一并验）。N1C（真实往返·数据已旧）修前是绿的——没有切回那条触发时恢复那张票独自重验一遍、主读恰一次；预登记写的「红」订正为「绿」，它的判别力在变异 VA8。K2-2 最后一项的预登记写成 `C.last === "same"`、实读是 `false`（入口没放行）——订正二 `714cc6a5`（合取改成 `=== false`，比原写法更严；修前同样红，没有重跑）。
- **T1 转绿**：守卫三跑到 **55 passed / 0 failed**（`guard-t1.out`）；页面套件第一遍 394 / 1（红的正是 K2-2 那一处预登记）→ 订正之后 **395 / 0**。
- **分级门**（`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test -p lingtai-server --all-targets`〔两路 PG 测试库的 DSN 从上一批控制目录取、只 source〕）两次，fmt 与 clippy 都 rc 0：T1 尖端 `a49ea2d2`（test 段 11:45:13–11:52:44）58 个目标 773 passed / 0 failed / 0 ignored；T1 审查处置之后在 **`098975fa`**（13:10:13–13:19:05）**58 个目标 773 passed / 0 failed / 0 ignored**——上一批同口径 772，多的一条是本批新守卫用例。分级门与守卫级变异的读数取自 `098975fa`，其后只有纯文档提交 `81d13700`（按树等价采纳）。
- **浏览器级全套**（`scripts/ui-verify.sh --form both --build`；全量门不执行任何 JS，cargo 对 `static/` 的守卫只是源码标记断言——改了 `static/` 之后必须另跑）：在 `77da6ca7` 上 **1293 / 1293**（2026-12-26 17:09:56–17:24:00；源码树形态：页面套件 397、OAuth 授权流套件 59、管理控制台套件 191；发布形态替身：397、59、190）。
- **推送前欠的那一次全量门**（`scripts/test-all.sh`）：本批新增 1 例（`static_ui` 守卫），尖端上的预期 2597 / 107；那一次在推送尖端上跑。

### 变异核验

- **守卫级**（`sm_all.sh`：变异落进 `common.js`、直接跑编好的 `static_ui` 二进制；判决 = 预登记的失败函数不少红）跑了两轮：
  - `a727d8b0`（T0 审查处置之后；HB1–HB18 新配，上一批的守卫级变异全跑）：第一遍判决 107 / 1——FM3 多红一条新用例。它改的正是新用例钉着的 `pageshow` 那一行，预登记时漏推（列「因本批改了字面而多红新用例」时只看了 `common.js` 里被插入 / 改写的行，没把同样钉着那一行的既有变异数进来）。机械核对（`prereg_mech.py`：对每条变异把改动落在内存里的 `common.js` 上、按守卫同款切片规则看字面在不在）：碰断新用例字面的恰是 HB 十八条加 FA2 / FM3 / G6 / G7 / HA8 / HA9 / M4 七条，G10 让新用例切片找不到起点（`expect` 处 panic）——让新用例红的共 26 条。订正 FM3 的预登记（留档订正前的判决器、判决输出与判决书）之后 **108 / 108 killed**。
  - `098975fa`（T1 审查处置之后；新用例钉的字面 17 → 18 处、加位置断言与计数断言；预登记重写后机械核对与预登记一致）：**113 / 113 killed**；失败函数数的分布：1 个 75 条、2 个 36 条、3 个 1 条、4 个 1 条。
- **浏览器级前端变异**（改 `common.js` 一处一条；dev 形态的套件 × 变异体，与同一尖端上的绿读数〔页面套件 397 / 397、控制台套件 190 / 190〕逐条断言名比对）。本批的十七条（VA1–VA16、VB1）判「红的恰是预登记的那一组」，VA12 是连锁类（核心集全红即可、多红逐条归因），VA7 预期存活；VA16 是整分支终审之后配的（M-2，Ruling R-28-20——链收尾之后在同一尖端上单跑，预登记落在它实跑之前）；上一批锚点落在本批改写区间的十七条（Ruling R-28-14）判「上一批预登记的红集不少红」，多红逐条归因（下一条）。处置之前的尖端 `49ec2abf` 上跑过第一段（VA1 killed、VA2 跑到一半时因 T1 审查回信停批），处置之后实现动了——整批在 **`81d13700`** 上重跑，旧读数不计：**39 组（34 条变异）：killed 38、预期存活 1〔VA7〕、判决不过 0**。
  - 本批的十七条逐条：`VA1` 369 / 397〔预登记 28 条〕、`VA2` 394 / 397〔预登记 3 条〕、`VA3` 367 / 397〔预登记 30 条〕、`VA4` 376 / 397〔预登记 21 条〕、`VA5` 396 / 397〔预登记 1 条〕、`VA6` 396 / 397〔预登记 1 条〕、`VA7` 397 / 397〔存活，预期〕、`VA8` 395 / 397〔预登记 2 条〕、`VA9` 395 / 397〔预登记 2 条〕、`VA10` 396 / 397〔预登记 1 条〕、`VA11` 396 / 397〔预登记 1 条〕、`VA12` 344 / 397〔核心集 25 条全红，多红 28 条〕、`VA13` 393 / 397〔预登记 4 条〕、`VA14` 396 / 397〔预登记 1 条〕、`VA15` 396 / 397〔预登记 1 条〕、`VA16` 396 / 397〔预登记 1 条〕、`VB1` 390 / 397〔预登记 7 条〕。VA7（去掉 `isTrusted`）预期存活——套件里没有页面代码自己派发 `input` / `change` 的流程（`selectOption` 发的是合成事件，§一-6），证它的是守卫 HB21。VA8 下 N1C 红的机理对着读数核过：把时钟拨旧之后做真实恢复，`visibilitychange` 起的那次陈旧、被放行，紧随其后的 `pageshow` 在没有在途去重时另起一次后台重验——主读发了 2 次；没拨时钟的 N1 不红（`visibilitychange` 那次数据新、被拒，活着的只有 `pageshow` 那一次）。
  - 上一批的十七条逐条：`FA1` 335 / 397〔上一批预登记 36 条全红，多红 26 条〕、`FA2` 353 / 397〔上一批预登记 2 条全红，多红 42 条〕、`FA5` 391 / 397〔上一批预登记 3 条全红，多红 3 条〕、`FA6` 390 / 397〔上一批预登记 5 条全红，多红 2 条〕、`FA10` 393 / 397〔上一批预登记 3 条全红，多红 1 条〕、`FL6` 384 / 397〔上一批预登记 12 条全红，多红 1 条〕、`M6` 384 / 397〔上一批预登记 12 条全红，多红 1 条〕、`FM1` 386 / 397〔上一批预登记 9 条全红，多红 2 条〕、`FM2` 203 / 213〔上一批预登记 7 条全红，多红 2 条，套件中止〕、`FM3` 389 / 397〔上一批预登记 8 条全红〕、`FM4` 385 / 397〔上一批预登记 7 条全红，多红 5 条〕、`M1` 368 / 397〔上一批预登记 26 条全红，多红 3 条〕、`M2` 371 / 397〔上一批预登记 23 条全红，多红 3 条〕、`M3` 181 / 213〔上一批预登记 27 条全红，多红 4 条，套件中止〕、`M4` 392 / 397〔上一批预登记 4 条全红，多红 1 条〕、`M5` 396 / 397〔上一批预登记 1 条全红〕、`M7` 391 / 397〔上一批预登记 5 条全红，多红 1 条〕；其中上一批预登记在控制台套件上点了名的（Ruling R-28-15）另跑控制台套件：`FL6` 187 / 190〔上一批预登记 3 条全红〕、`M6` 187 / 190〔上一批预登记 3 条全红〕、`M1` 189 / 190〔上一批预登记 1 条全红〕、`M2` 189 / 190〔上一批预登记 1 条全红〕、`M3` 98 / 99〔套件中止（记录 99 条；预登记的 1 条没有读数——排在中止点之后），只有中止读数、证不到哪一条〕（`M6` 与 `FL6` 是同一处改动，两处读的都是 FL6 那一份读数）。
  - 上一批十七条的多红（判决口径是「上一批预登记的红集不少红」，多出来的红逐条对过机理——都是本批与上一批的断言面里核「走后台 / 在途 / 失败出口 / 过期完成」的那几项）：
    - **FA1**（`load` 不认票——凡带票的加载都走前台：盖遮罩、置 `inert`、入口与落地各渲染）多红 26：十七页循环 17、K2 七格（切回本页 / 陈旧度 / 网络恢复 / 在途去重 / 被拒的软票之后紧跟恢复票 / 失败不推迟 / 软票的失败出口——都核「走后台」的那几项读数）、N1C、P-21。
    - **FA2**（这一条在本批的锚点是登记助手里整个 `.finally(() => {…})`——收票与清在途标记两行一起换成空函数：第一次登记起的加载落定之后在途标记永不清，这份文档里第二次及以后的触发全被吞）多红 42：十七页循环 17、上一批的页面级流程与真实往返 12（恢复重验走后台的五个页面、个人设置页后台失败、实体页恢复后重验、审计页提交筛选、真实往返四条）、K1 三格、K2 八格、P-18 / P-21。
    - 套件中止的两条：**FM2**（`settle()` 里不撤 `inert`）与 **M3**（落地不撤 `lt-refetch`）——页面套件都中止（这次只记录 213 条）；中止点之前的 J7′ 与「实体页图区」各红一条，M3 另有 K2 的两格红。
    - 页面级的三条：**FM4**（删 memories 的登记）多红 5 = 列表页上的 N1C、十七页循环的 memories 格、P-20 / P-21 / P-22；**M1**（重取被当成首次加载、画骨架）多红 3 = K2 的切回本页 / 网络恢复 / 软票的失败出口三格里「走后台：不重画、`state` 不动」的那几项；**M2**（重取不加 `lt-refetch`）多红 3 = K2 的切回不顶掉在途的加载 / 被拒的软票之后紧跟恢复票 / 软票的失败出口三格里核「在途的前台重取盖着遮罩」的那几项。
    - 助手级矩阵的七条：**FA5**（后台失败也 `settle()`——画面动了）多红 3 = K2-10、K2 的软票的失败出口、P-21；**FA6**（不传 `{ background: true }`）多红 2 = K2 两格里核实参的那一项；**FA10**（后台入口不撤遮罩与 `inert`）、**M4**（成功分支不判过期——被顶掉的那次晚到成功照样并入）、**M7**（序号不自增——同理）各多红 1 = K2-9 的 N 格；**FL6**（401 支路改成落地）多红 1 = K2 的软票的失败出口里答 401 的那一半；**FM1**（不置 `inert`）多红 2 = K2 的切回不顶掉在途的加载与软票的失败出口里前台路径的那几项。
    - 没有多红的：**FM3**（8 条全红）、**M5**（1 条全红）。**M6** 与 FL6 是同一处改动、读同一份读数（页面套件与控制台套件的读数同 FL6）。
- **预登记在实跑之后订正三处**（Ruling R-28-17；三处都留档订正前的版本）：① VA4（陈旧度恒真）的预期集补 K2-4——E 格「落地未到陈旧度不重验」在恒真下那一半会红；处置之前那份预登记没有实跑验证过（批在 VA2 中止），T1 审查处置之后整份重推时抓出。② VB1（被拒的软票把在途标记留下）的预期集从页面级收窄到助手级七条——十七个模块登记的加载函数都不把 `load` 的返回值交回去（§一-11），这条变异在页面级与基线逐字相同；初稿按 K2 替身「交回返回值」类推写了 P17 / P18 / P21。③ VA12 的核心集 27 → 25——去掉「恢复后重验走后台：memories」与 K1 的「票遇首载那一帧」，机理见下一条。订正前的预登记、判决器、判决书留档（`fm-prereg-81d13700.before-va12.json`、`fm_judge.py.before-va12`、`fm-verdict-81d13700.va12-before.md`），订正只动这几处、其余逐键相同（机械核）；重判的结果就是上面的合计。④ 不是预登记、是判决规则（见 Ruling R-28-15）：判决器漏用上一批的 `ABORT_ONLY`，`M3 × console` 首判「判决不过（少红）」——留档 `fm_judge.py.before-abortfix-va16`、`fm-judge-m3console-before.out`。
- **VA12 为什么少红两条——夹具的 `drain` 会等满上限**（Ruling R-28-18）：第一遍判决 VA12「核心集少红」（344 / 397，27 条里两条是绿的）。逐条查：K1 的「票遇首载那一帧」设计上就不分——H 格的 state 没成功落地过、没记落地时刻，恒陈旧，软票照旧放行（K2-7 钉的正是它）；「恢复后重验走后台：memories」是夹具的时序——探针（VA12 变异体 + 只在套件 I2′ 块里加计时打印）量出 `drain=5023`、`sinceLoaded=5630`：那一格落地之后夹具的 `drain` 等满了 5 秒上限，恢复到的时候距落地已满 5 秒，变异体套上的陈旧度闸门于是放行；基线的恢复票不受陈旧度约束，这条在基线下与时序无关。第二遍探针（基线产品、只在套件里给 `drain` 包一层记耗时）量出：一遍页面套件里 **25 次 `drain` 等满 5 秒上限，合计 125.2 秒**（套件墙钟 312 秒的约 40%），其中 23 次在列表页那个页面对象上——它到 I2′ 块时挂着 5 条在 Playwright 的在途账上始终不落定的请求；其余在 `list-bfcache` 与 `detail-reload` 两个页面对象上各一次。本批新加的页面级流程都在各自的页面对象上、没有一次等到上限，所以不影响本批的读数；这是之前批次就有的夹具特性，本批不改，记后续账（§七-11）。

### 审查链

- **T0 任务审查**（sonnet，只读自含的审查包 `t0/`）：规格符合 ✅、质量通过；Critical 0 / Important 0 / Minor 2。Minor 1（P-20 合取里的 `!!made` 恒真——造数助手 `mk` 答非 2xx 即抛）成立，处置 **`a727d8b0`**（去掉它，读数详情里的 `made` 保留；读 `scripts/ui-verify` 源码的守卫复跑 55 / 0）。Minor 2（T0 的两笔提交没动规格——修前红口径的订正落在之后的规格里）：收口记档，见上面「T0 修前红」。审查者另标一条要控制器核的（VA8 下 N1C 变红的机理）——在变异批的读数里核了（见上）。Ruling R-28-16：两条 Minor 不派定向复审。
- **T1 任务审查**（opus，只读自含的审查包 `t1/`）：规格符合 ✅（逐条对着 `common.js`、守卫字面表、十七个模块的差异、rustdoc 行数核过）；质量「需要修」——**Critical 0 / Important 1 / Minor 5**，另标三处「仅凭差异核实不了」。审查回信时浏览器级变异批正跑到第二段——即停批（核无遗留进程、拿跑批器存的原件复原工作树），整批留到处置之后的尖端上重跑。处置 **`3f2cef5c`**（代码）+ **`098975fa`**（规格）：
  - Important 1（失败也算落定 → 合盖睡醒时一两秒后到的 `online` 票被挡住、报错横幅不会自己消失）→ **Ruling R-28-10**（§三-13）：陈旧度只锚在上一次成功落地上；`settledAt` 改名 `landedAt`；K2-7 / P-21 / P-22 改写；新增 K2-10「失败不推迟下一次触发」；变异 VA13 改成反义。
  - Minor 2（草稿集合只在判草稿时清理，被换掉的控件经父子链钉着整棵旧的页面主体子树）→ **Ruling R-28-12**：每来一个事件先清。Minor 3（没有确定性用例钉「被拒的软票之后紧跟恢复票仍必验」）→ K2-9 两格 + 变异 VB1。Minor 4（守卫的缝：一处字面只钉存在不钉位置、`const soft` 那一行与 `hasDraft` 的判据没钉）→ 位置断言与计数断言各一条、字面两处。Minor 5（后台重验入口一律收横幅）→ **Ruling R-28-13**（不改，§七-8）。Minor 6（记录与注释：`attempt` 的形参与 `const soft` 同名异义 → 形参改名 `isSoft`；头注释「那一次走后台」对没成功加载过的页面不准 → 改）。三处「仅凭差异核实不了」都对码核过（`pick.js` 的多值选择器不在 `#page-body` 里；`profile.js` 的 `reload` 在 `load` 之前 `await selfFace` 是一次性 Promise、不走网络）。
  - 修复波次走 TDD：先改套件（K2 的 K 格改写、新增 M / N / O 三格与 K2-9 / K2-10，P-21 / P-22 改写；395 → 397 条）→ **修前红 393 / 4**（红的恰是 K2-7 / K2-10 / P-21 / P-22 四条；K2-9 修前就绿——它钉的两格在修前实现下也成立，判别力在变异 VB1 与 VA12）→ 改实现与守卫 → **修后 397 / 0**、守卫 **55 passed / 0 failed**。
- **T1 审查处置的定向复审**（sonnet，只读自含的审查包 `t1-fix/`：处置 `49ec2abf..098975fa`）：**九条处置全部 ADDRESSED**；处置差异里没有新的 Critical / Important；Minor 2 都是文档缺口——Ruling R-28-10 的代价句漏了「答 403 / 404 之类从未落地的页面每次切回重读」、守卫表后没写明 HB17 / HB18（WeakMap 换 Map）行为不变——处置 **`81d13700`**（纯文档）。
- **整分支终审**（opus，只读自含的审查包 `final/`：基线 `25101231`..`81d13700` 的全部差异与文档全文、两份规格、账本、三份任务审查的简报 / 报告 / 复审、46 份读数、仪器与订正留档；与浏览器级变异批并行派出——Ruling R-28-19，简报里写明后半段变异批与浏览器级全套的读数还没有）：**能进入合并确认点**，Critical 0 / Important 0 / Minor 8。八条 Minor 逐条对码都成立，另列范围外观察四条。终审没有判出要改产品代码的发现——处置是**纯文档 + 控制目录的仪器 + 一条新配的浏览器级变异**，提交 `77da6ca7`（只动规格）：
  - M-1（规格索引行的描述还是 Ruling R-28-10 之前的说法）→ 收口那一笔改准。
  - M-2（规格 §四 与两份判决器说 HB19「行为不变」不对）→ 三处说法改准，另配浏览器级变异 VA16（**Ruling R-28-20**）。实读：`VA16` 396 / 397〔预登记 1 条〕。
  - M-3（变异表 VA12 行没跟上核心集 27 → 25）→ 行改准，机理见上面「VA12 为什么少红两条」。
  - M-4（实体页后台重验失败会把展开行收起并重画）→ **Ruling R-28-21**（本批不修）：§二-6 写明例外、§三-11 写明「画面不动」是助手的契约、§三-17 记已知边界、§七-10 记改法。
  - M-5（时钟回拨）、M-6（在途标记连恢复票也挡）→ §三-9 / §三-3 补代价句（**Ruling R-28-22**）。
  - M-7（§五 对标不精确）→ **Ruling R-28-23**：取一手出处后补正——TanStack `@tanstack/query-core` v5 的 `focusManager` 缺省监听 `visibilitychange`（挂在 `window` 上）、`isFocused()` 即 `document.visibilityState !== "hidden"`，聚焦 / 重连都是陈旧才重取、在途复用同一个 Promise、陈旧度只读成功时刻；SWR 缺省 `focusThrottleInterval = 5000`、`dedupingInterval = 2000`，聚焦带节流、重连不节流；RFC 5861 补一行；Ruling R-28-2 的理由句随之改准。审查者凭记忆标「推断」的两条都核成立。没核到的两条（TanStack 的「Window Focus Management」专页、SWR 把全局监听挂在哪个 DOM 事件上）在 §五 标明、不引。
  - M-8（「判四件事」；十七处登记行注释）→ 前者改准；后者不动 `static/`（**Ruling R-28-24**），并进 §七-3。
  - 范围外观察四条：两条补交叉引用（§七-7），两条此前已记（Ruling R-28-18、R-28-10 的代价句）。
- **处置之后的读数**（**Ruling R-28-25**）：浏览器级全套在处置提交 `77da6ca7` 上取——1293 / 1293（见上面「门」）。分级门、守卫级变异与浏览器级变异的读数没有重取：处置没有动 `static/`、验证脚本与 Rust，产品代码尖端 `3f2cef5c` → 变异批尖端 `81d13700` → `77da6ca7` 三者之间这些路径逐字相同（`git diff --stat` 为空，机械核过）。取页经过：取页服务当天对 TanStack 文档站与 `raw.githubusercontent.com` 报 500 / 超时，改用 `curl` 取 npm 构建产物（原件留在本机，不入库）。
- **整分支终审处置的定向复审**（sonnet，只读自含的审查包 `final-fix/`：处置 `81d13700..77da6ca7` 的差异、规格前后全文、终审的简报与报告、对码用的源码、仪器与 VA16 补丁前后的留档、对标用的一手出处；与浏览器级全套并行派出）：八条处置全部到位，处置差异里没有新的 Critical / Important；**Critical 0 / Important 0 / Minor 1**。Minor 1——§七-10 记的改法漏了一支：按字面把「收起展开行」整个门在 `!background` 之后，后台重验失败时屏上的转圈占位没有人收（现行代码靠那一支收起它），那一行已不在清单里时 `expanded` 也会留着旧 id；对码成立（`entities.js` 的 `reload` 收尾三支逐支推过），处置 = §七-10 的行文改准（随收口，不动 `static/`）。范围外观察三条：① §四 的同号段漏分 HB4 / HB6 / HB7——三条行为会变、只给了守卫；处置 = 同号段补上分类与「行为会变」的说明、§七-12 记浏览器级对应物（**Ruling R-28-26**）。② 控制目录的出处记档里 RFC 5861 的行号对不上下载件（规格只引句与节号、不引行号，不受影响）——记档已订正；复审报的行号本身偏了一两行——与按 `splitlines()` 数出来的相同（推断：把换页符也当成了行），对码时按换行符重数：§1 句在 89–92 行，§3 两句在 121–123 与 128–129 行。③ 订正四是判决器的修正，简报没点名——已记在 Ruling R-28-15。另两处随记：索引行「紧接着切回就照首载分支重跑」补上「网络恢复」（§二-6 行为对照里两个触发都算）；简报写 VA16 的仪器补丁「差异只有两处」，实为三处——多的一处是计数断言随条目自增（`121 + 16 + 23` → `121 + 17 + 23`），账本里记着。
- **收口成文通读订正三处**（纯文档，都对码）：① §三-4 说「用户清掉草稿（提交 / 重置）之后的下一次切回照常重验」不准——草稿集合只在控件离开文档时清（`dropGone` 只看 `isConnected`，不看值），打字又删光、控件没换的仍算草稿（Ruling R-28-4 的代价句本来就写着）；`static/js` 里也没有表单重置的入口（`type="reset"` 与 `.reset()` 零处）。改成「用户发起的重取结束时页面主体重画（401 早退除外），被换掉的控件清出集合」；架构文档里沿用的那一句一起改准。② §三-17 与 Ruling R-28-21 括注里的改法还是订正前的说法，随 §七-10 改准。③ 批 N 二十七级规格 §七-6 回标里的「那一批规格 §三-2」指代不清（紧跟在「批 N 二十六级 §七-3」后面，读成那一批的 §三-2——那一节讲的是 `teams.js`），改成「批 N 二十八级规格 §三-2」。另把状态头、索引状态格与里程碑两行里读数的出处写准：分级门与守卫变异在 `098975fa` 上跑、浏览器级变异在 `81d13700` 上、浏览器级全套在 `77da6ca7` 上。
### 裁定（R-28-10 起的终态；R-28-1 … 9 在 §一-10 / §二-5 / §三）

- **Ruling R-28-10 … R-28-13**：见 §三-13 … 16（T1 任务审查的处置）。账本「任务审查 T0 与 T1 之间」一节里有两条裁定当初也记作 R-28-10 / R-28-11（重号），在这里改记为下面两条。
- **Ruling R-28-14（上一批变异的重跑范围按机械规则取）**：锚点落在本批结构性改写的区间（登记助手全函数、`load` 入口到 `finally`）或落在本批改写过的行上的才重跑——浏览器级 17 条（16 处改动 + M6 别名），守卫级全跑。区间之外的锚点与周围代码一字未动，上一批的判决照旧成立。代价：漏掉一条在本批改写后不再被杀的上一批变异（规则按锚点落点划界，改写波及邻行语义的情形不在规则里）。
- **Ruling R-28-15（控制台套件只跑上一批预登记在那边点了名的）**：FL6 / M6、M1、M2、M3；FM2 在上一批的控制台套件上只有中止读数、没有点名断言，这次不跑——它证不到哪一条。实跑之后订正一处：M3 在那边点名的那一条排在控制台套件的中止点之后（基线里是第 160 条，套件在第 92 条中止），实读与上一批同形——上一批判决器本来就把这一组归在 `ABORT_ONLY`（「点名的断言排在中止点之后」：FM2 / M3 / M8 × console），判「killed（套件中止）……只有中止读数，证不到哪一条」；本批判决器把那个集合带了进来却没有用它，首判成「判决不过（少红）」——照上一批的规则补上（订正四；留档订正前的判决器与判决输出），重判。所以控制台套件上真正证到断言的只有 FL6 / M1 / M2 三组。代价：M3 × console 那一组白跑 51 秒；FM2 少一份「套件中止」的旁证。
- **Ruling R-28-16（T0 任务审查的两条 Minor 不派定向复审）**：一条由差异逐词核过（恒真的合取项），一条是收口记档。代价：处置若没处置干净，要等整分支终审再提一次。
- **Ruling R-28-17（预登记在实跑之后订正——留档、写明机理、重判）**：三处（VA4 补 K2-4、VB1 收窄、VA12 核心集 27 → 25），见上面「变异核验」。判不过时先分「多红 / 少红 / 零红」——零红的才是回退；少红的逐条查是夹具时序还是设计上不分，查清了才订正。代价：订正的记录若只有结论没有机理，事后分不清是笔误还是放水——所以订正前的三样（预登记、判决器、判决书）都留档。
- **Ruling R-28-18（页面套件的 `drain` 会等满上限——本批不改）**：机理与读数见上面「VA12 为什么少红两条」。本批新加的流程不受影响，改它要动 harness 与失败流程的夹具，超出本批。代价：页面套件每一遍多花约两分钟（墙钟的约 40%）；「落地后 N 秒内触发」类断言在挂着这类请求的页面对象上造不出来（§七-11）。
- **Ruling R-28-19（整分支终审与浏览器级变异批并行）**：终审只读自含的审查包（内容全部取自 git 对象与控制目录），不读工作树，所以能在变异批跑的期间派；终审若判出要改产品代码的发现，变异链立刻停、留到处置之后的尖端上重跑。理由：浏览器级变异批三个多小时，终审的处置若动产品代码，跑完的那一批整体作废（T1 审查回信时已经停过一次）。代价：终审包里缺后半段变异批与浏览器级全套的读数——终审者把它们列进「没有核到的」，这两样由控制器对读数核。
- **Ruling R-28-20（HB19 另配浏览器级变异 VA16——整分支终审 M-2）**：规格 §四 与两份判决器原先把 HB19（清空 `dropGone` 的函数体）说成「行为不变」，不对——清空之后被换掉的控件永远留在草稿集合里，用户在页面主体里改过一次之后切回 / 网络恢复再也不重验（Ruling R-28-12 要防的累积的极端形态）；行为不变的只有 HB20（`noteEdit` 里那一处调用删掉之后 `hasDraft` 开头还会清）与 HB17 / HB18。处置：三处说法改准，另配浏览器级变异 VA16（同一处改动；预登记红集恰为 P-18 一条，落在实跑之前；链收尾之后在同一尖端上单跑）。理由：守卫级已经杀它，浏览器级此前没有对应物，而它改的是行为。代价：几乎没有——多一组变异运行。
- **Ruling R-28-21（实体页后台重验失败收起展开行——本批不修，记已知边界与后续账）**：`entities.js` 的 `reload()` 收尾里「失败」那一支把展开行收起并重画——注释写的是给用户发起的重读失败留的（那时展开的是占位），后台重验失败时展开的却是完整详情卡，之后数据没变的那一次不会把它展开回来（§三-17）。整分支终审判 Minor；批 N 二十七级的恢复路径上同样如此（上一批规格 §二-1 的 H4、§二-4 行为对照里的同一句「画面不动」在实体页上本就不成立），本批只是把触发面扩到每次切回、让撞上的机会变多。修它要动 `static/js/entities.js`（`reload` 接 `{ background }`；改法的范围见 §七-10——定向复审之后改准为只动「失败收起」那半支），在跑的浏览器级变异批（三个多小时）与之后的浏览器级全套都得在处置之后的尖端上重跑——本批记档，改法记后续账（§七-10）。判错的代价：睡醒场景下实体页的展开行会没了、要再点开一次——留到下一批。
- **Ruling R-28-22（时钟回拨与挂住的在途标记——记代价、不改）**：前者——墙钟往回拨之后距落地的差值偏小或为负，软票被陈旧度拒到墙钟追上「落地时刻 + 5 秒」；主流数据层同样取墙钟差（TanStack `timeUntilStale`），要防得改 `performance.now()`、套件里包 `Date.now` 的夹具跟着换（§三-9）。后者——在途标记不分票种，登记起的那次加载挂住不落定时（`api.js` 的 `fetch` 没有超时）其后的触发连同真实的恢复票都被吞；批 N 二十七级没有在途标记，挂住的那次会被下一次恢复顶掉；只有登记起的那次挂住才撞上，根治在读不中止（批 N 二十七级规格 §七-8；§三-3）。判错的代价：NTP 大步校时之后最多停「拨回的量 + 5 秒」；半开连接挂住期间切回不重验。
- **Ruling R-28-23（对标一节的事实补到一手出处，取不到的标「没核到」）**：整分支终审指出 §五 的三处不精确（TanStack 听的是哪个事件、SWR 的节流与去重、「在途不另起」在两边都有对应物）凭记忆只能标「推断」。取页核过：TanStack `@tanstack/query-core` v5 的 `focusManager` 缺省监听 `visibilitychange`（挂在 `window` 上）、`isFocused()` 即 `document.visibilityState !== "hidden"`，聚焦 / 重连都是陈旧才重取、在途复用同一个 Promise；SWR 缺省 `focusThrottleInterval = 5000`、`dedupingInterval = 2000`，聚焦带节流、重连不节流——两条「推断」都成立。Ruling R-28-2 的理由句「主流缺省是每次聚焦都重取、靠在途去重兜底」随之改准（TanStack 如此，SWR 是 5 秒节流）。取页服务当天对文档站报 500，改用 `curl` 取 npm 构建产物；没核到的两条（TanStack 的「Window Focus Management」专页、SWR 把全局监听挂在哪个 DOM 事件上）在 §五 标明、不引。代价：没有。
- **Ruling R-28-24（十七处登记行的注释不动）**：注释在 `static/js/*.js` 里（「回到本页（……）：后台重验」对没成功加载过的页面不准——那一支照首载分支），改它就是动 `static/`：守卫读源码、浏览器级全套要在新尖端上重取。并进 §七-3（登记助手改名时一起改）。判错的代价：一处注释不准——助手头注释已经是准的。
- **Ruling R-28-25（读数取自哪个尖端）**：浏览器级变异的读数全在 `81d13700` 上取（VA16 在链收尾之后、处置提交之前跑）；浏览器级全套在处置提交 `77da6ca7` 上跑（其后只有文档）；变异批取的是产品代码尖端 `3f2cef5c` 之后的纯文档提交，`static/` 与 `scripts/ui-verify` 逐字相同（按树等价采纳）。整分支终审的处置不派修复波次、不重跑分级门——没有动 `static/`、验证脚本与 Rust；处置之后派定向复审，只读处置的差异。
- **Ruling R-28-26（HB4 / HB6 / HB7 只补分类、不补浏览器级变异）**：定向复审指出 §四 的同号段漏分这三条（先于终审处置存在）。它们的行为都会变，守卫级都在 113 / 113 之内；浏览器级没有单独的读数——同效果的是 VA4 / VA5 / VA9 与 VB1，那四条各有读数。本批在 §四 补上分类与「行为会变」的说明、§七-12 记后续账，不另起变异链：补三条要重推三份连锁类的预登记、逐条归因多红，而处置之后的尖端上要改的只有文档；变异体只要被任一层测试杀掉就算数，不要求每一层都杀一遍。代价：读到同号段的人若只看分类、不看说明，会把这三条当成「行为不变」——所以同号段里写明。

**合入记档（2026-12-26）**：仓库主人回「合并然后继续 (Recommended)」＝放行合并、不推送、接着做下一批。main 自本批开工以来没有前进（`25101231`），`git merge --ff-only` 把分支 12 笔快进带入 main——没有合并提交，main `25101231` → `e8dd8c07`，合并树 `928fa753852b29930056c512294df9d96f98d849` 与分支尖端同树；合并后没有重跑任何测试（本批按验收分级不跑全量门——没有动 store 契约 / 迁移 / types / 工具链；读数取自 `098975fa`、`81d13700` 与 `77da6ca7`，见上面「门」与「变异核验」；`e8dd8c07` 及其之前是分支的提交，其后只有这一笔记档是纯文档）。按树等价采纳。推送尖端上欠的那一次全量在推送前跑（预期 2597 / 107）。

## 七、后续账

1. **让路时给一句提示**：页面主体里有草稿、切回时让了路，用户不知道屏上的数据可能已旧——一句轻提示（「有未提交的输入，已暂停自动刷新」之类；文案与两语键要先定）。见 §三-4。
2. **外壳的「切回即刷」**：审核角标在回到可见时立刻刷一次（不等 30 秒那一次）、身份信息随恢复刷新（批 N 二十六级规格 §七-6）——同属外壳域，一起做（Ruling R-28-7）。——**已由批 N 三十一级做掉**（读数见那一批规格 §六；`docs/specs/2026-12-27-shell-refresh-on-return.md` §二：三个触发面同一个框架——角标恢复必读、切回 / 网络恢复按 5 秒陈旧度读；身份面探到有登录身份且与建文档时不同才整页重载、探不出结论不动〔那一批的 Ruling R-31-1〕——比这里记的「身份信息随恢复刷新」窄：同一个人只换档案、不重载；切回标签页时也探，不止恢复〔Ruling R-31-2〕）。
3. **登记助手改名**：`refetchOnRestore` 现在管三个触发面；连同十七处调用、守卫字面、套件注释一起换成贴切的名字（Ruling R-28-6）。改名时把十七处登记行注释里的「后台重验」一并改准——没成功加载过的页面走的是首载分支（助手头注释在 T1 审查处置时改准了，登记行没跟；整分支终审 M-8）。——**已由批 N 二十九级做掉**（读数见那一批规格 §六；`docs/specs/2026-12-26-refetch-on-return.md` §二-2 / §二-3：改名为 `refetchOnReturn`，不留别名；十七处登记行注释改准）。
4. **`STALE_MS` 进配置**：有「某个部署想关掉 / 调长」的需求再说（Ruling R-28-2）。
5. **恢复那一张票上的草稿保护**：批 N 二十七级规格 §七-2（数据变了未提交输入丢）仍在——本批只给两个新触发面加了让路，恢复必验那一条路没动。
〔2026-12-29 清账回标：已做（清账 ④ 组第五批，提交 `e3220867`）——与 #262 同一笔：恢复那一张票上的草稿保护（清账台账 #280）。〕
6. **下拉框的草稿在套件里造不出来**：`selectOption` 发的是合成事件（§一-6），真实用户改选下拉会让路这件事目前只有守卫字面与 `isTrusted` 的语义保证；要钉行为得给 harness 加一个走真实键盘的助手（方向键 / 首字母跳选在本机无头 Chromium 上的行为要先实测）。
〔2026-12-29 清账回标：已做（清账 ④ 组第五批，提交 `e3220867`）——下拉框经真实键盘改选（按选项首字母）让路，有了浏览器级断言（方向键在无头环境里不改值）（清账台账 #281）。〕
7. 批 N 二十六级规格 §七的其余各条（失败空态的手动重试入口 §七-1、写请求在途时动作按钮禁用 §七-2、`tests/static_ui.rs` 拆分）与批 N 二十七级规格 §七 的其余各条照旧挂账。其中两条对切回 / 网络恢复起的重验同样成立（整分支终审的范围外观察）：批 N 二十七级规格 §七-4（重验回 `"same"` 时提炼产出卡不刷新）、§七-9（登记助手的 Promise 链没有 `.catch`——加载函数在 `load` 之前抛出时的拒绝没有人接）。
8. **后台重验入口收横幅**：切回 / 网络恢复起的重验在 `load` 入口一律收横幅（与恢复重验同一条语义）——带着报错横幅切走、切回时数据没变的那一次，横幅在入口就没了，画面因此动了一处。改成「数据没变时横幅留着」要动批 N 二十七级的断言与变异（Ruling R-28-13）。
9. **在途那次失败之后不补跑被忽略的触发**：网络恢复那一次恰好落在一次慢失败的取数在途期间时，睡醒后要再切回一次才刷新（Ruling R-28-11）。补跑要让 `load` 把结果写回票上、助手再判——等这一种时序在真实使用里出现过再做。
10. **实体页后台重验失败不收起展开行**（整分支终审 M-4；§三-17）：`reload()` 接 `{ background }`，改的只是收尾里「失败收起」那半支——后台重验失败而展开的是完整详情卡时留着卡片、原因进横幅。收尾里另两处收起照旧，不能连带门掉（定向复审的 Minor）：① 落地之后那一行已不在清单里时收起——前后台一样，否则 `expanded` 一直留着那个旧 id；② 后台重验失败而屏上那一行还是占位（用户发起的重读在途时恢复，`entities.js` 头注释写的情形）时也收起——否则转圈的占位没有人管，要等下一次重验成功或用户再点才补上，比现在还差；判「屏上是占位」用现成的 `detailPending`。配两条页面级断言（后台失败留着完整详情卡；后台失败收起占位）与一条变异。批 N 二十七级规格 §七-10（实体页补链 / 拆链之后的收尾状态）是同一页上的另一条，一起看。——**已由批 N 二十九级做掉**（读数见那一批规格 §六；`docs/specs/2026-12-26-refetch-on-return.md` §二-1：失败收起的条件只认「屏上那一行还是占位」——比这里记的改法少一半，`reload` 不接形参（那一批的 Ruling R-29-9）；页面套件三条——恢复、切回两条「详情卡留着」与一条「屏上还是占位的收起」的回归保护，变异 VC1 / VC2）；批 N 二十七级规格 §七-10 仍挂。
11. **页面套件的 `drain` 夹具会等满上限**（Ruling R-28-18）：harness 的 `drain`（等页面上在途请求归零后再静满 500 毫秒，限 5 秒）在同一个页面对象上会被几条「在 Playwright 的在途账上始终不落定」的请求拖到每次都等满 5 秒——本批的探针（§六「变异核验」）量到列表页那个页面对象到 I2′ 块时挂着 5 条（推断是 harness 用路由改写过应答的读——失败流程与 401 流程都在它上面做），一遍页面套件里 25 次 `drain` 各等 5 秒、合计 125.2 秒，约占套件墙钟的 40%。它还让「落地后多久触发」类断言的前提取决于那个页面对象的新旧（本批 VA12 下的少红就是这么来的）。根因没有定位（推断：改写应答之后页面随即跳转 / 重读的那些请求，Playwright 既不发 `requestfinished` 也不发 `requestfailed`）。改法方向：`drain` 不数路由改写过的请求，或者把失败流程的探针挪到用完即关的页面对象上。（已由批 N 三十级做掉——根因定位与读数见那一批规格 §一-3 / -4 与 §六；这里的推断对了一半：留在账上的不只是路由改写过应答的读，而且「drain 不数路由改写过的请求」这个改法方向没取——见那一批规格 §一-6 与 §三 Ruling R-30-1。）
12. **HB4 / HB6 / HB7 的浏览器级对应物**（整分支终审处置的定向复审的范围外观察 1；Ruling R-28-26）：守卫表里 `const soft` 那一行、落定之后清在途标记那一段、读票那一行的位置在浏览器级变异表里没有同号的变异，而这三条守卫变异的行为都会变（§四 同号段）。浏览器级现有读数里与它们同效果的是 VA4 / VA5 / VA9（放行闸的三项各去掉一项）与 VB1（在途标记留下）；单独的读数等下一次重推变异表时一起配——它们多半是连锁类（推断：绕过整条闸比去掉其中一项红得更多），预登记按核心集加多红归因立式，不按「恰是预登记的那一组」。——**已由批 N 二十九级做掉**（读数见那一批规格 §六；`docs/specs/2026-12-26-refetch-on-return.md` §四 的 VC4 / VC5 / VC6，按连锁类立式：那一批的 Ruling R-29-4）。
