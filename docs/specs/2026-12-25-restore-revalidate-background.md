# 批 N 二十七级：bfcache 恢复后的重验走后台——不阻塞、数据没变不重画；页面套件段序与夹具的空值安全

> 来源：批 N 二十六级规格 §三-15 / §七-15（整分支终审的 I-2，本批记档的行为回退）与 §七-23（终轮变异核验时露出的段序问题）；仓库主人 2026-12-25 在批 N 二十六级合并确认点上选「下一批按主流修 (Recommended)」（批 N 二十六级规格 §六 合入记档）。
> 状态：进行中（2026-12-25 开工；分支 `restore-revalidate-background`，基线 main `b72a535f`——批 N 二十六级的合并点收口；两个任务：T0 页面套件段序与夹具〔已落：`e8cf90cf` + T0·补 `6491c94d`；任务审查 Critical 0 / Important 0 / Minor 3，处置见 §六〕→ T1 恢复重验走后台〔已落：`c061f945`；任务审查 Critical 0 / Important 1 / Minor 1，处置见 §六〕）

## 一、问题与事实

1. **恢复重验与用户发起的重取走的是同一条路**：`refetchOnRestore(reload)`（`static/js/common.js:149-150`）在带 `persisted` 的 `pageshow` 上调页面的加载函数，加载函数调 `load(state, render, fn)`（`common.js:163-198`）；`state.loaded` 为真就是重取分支——加 `lt-refetch` / `aria-busy`、置 `inert`，入口 `render()` 一次，落地（或失败）时 `settle()` 再 `render()` 一次。两次渲染都整块重写 `#page-body`。
2. **代价三条**（批 N 二十六级规格 §三-15）：未提交的输入在重读开头就丢（个人设置页的表单是实测的；检索框与五个列表页的筛选栏按同一机理推）；焦点落回 `body`、页面主体里的选区没了；放行之前页面主体 `inert`，每次后退 / 前进阻塞一个往返（时长随往返延迟线性增长）。改前（批 N 二十六级之前）bfcache 恢复的是离开前的那一帧，草稿还在——这是一条行为回退。
3. **加载函数在调 `load` 之前动界面态的只有一处**：`memory-detail.js:153` 的 `state.openDiff = null`（版本链可能已变，展开的版本对比收起；批 N 二十六级规格 §三-12）。其余十六个模块在 `load` 之前只做不碰画面的事：entities 记下 `expanded` 与 `state.loadError`（`entities.js:24-25`）、memories / transcripts / search 调 `syncUrl()`、四个详情页判定位参数、profile 只在首次加载时画骨架并等 `selfFace` 的结论。
4. **`load` 之后用返回值的页面两处**：entities（`entities.js:33-35`——落地且那一行还在就重取展开行的详情，落地或这次失败就把展开行收起）、transcript-detail（`transcript-detail.js:73`——落地才取提炼产出卡）。
5. **十七个页面模块各恰一处 `load(state, render, …)`、各恰一处 `refetchOnRestore(…)`**（守卫 `a_page_revalidates_when_restored_from_the_back_forward_cache` 与 `list_pages_load_through_the_shared_helper` 钉着，`crates/lingtai-server/tests/static_ui.rs:2849-2858`）。加载回调的返回值都是取数结果及其派生字段（逐页核过：对象字面量，JSON 兼容）。
6. **守卫钉着、本批要随改的字面**：`load` 的三段（`static_ui.rs:2686` 序号、`:2690` 入口两支、`:2698` `settle()`）、`refetchOnRestore` 的导出字面（`:2823`）、entities 的收尾三行（`:2618`）、transcript-detail 的 `const landed = await load(` 与 `if (landed) await loadRels();`（`:2770-2771`）。
7. **既有断言读着恢复重验期间的遮罩与 `inert`**（`scripts/ui-verify/suite-pages.cjs`）：I2 memories（`:699-702`）、个人设置页（`:733-736`）、实体页成功条（`:796-799`）、I5 的真实往返第一条（N1，`:989` / `:1037-1040`）。个人设置页那条的读数里记着草稿的去向（`draft.before` / `draft.after`），不当断言。用户发起的重取那几条——I1 两条（`:637-642` / `:670-674`）、I4（`:976-979`）、详情页重取（上一批）——不在改动面，照旧期望遮罩与 `inert`。
8. **页面套件的段序**：login → B（super，`:141-295`）→ 批 N 二十六级的列表页加载段（`:296-583`）→ 批 N 二十六级的加载助手收尾段（`:584-1072`）→ 批 N 二十五级的 detail-reload 段（`:1074-1357`）→ C2 / D / E。批 N 二十六级让十三个列表页都走 `load` 之后，连锁类 / 骨架类变异之下排在前面的 super 段先中止：实体页点行（`page.click("tr.rowlink")`，硬点击）等满 30 秒，其后的三段都跑不到；`focusProbe`（`:598-607`）的三处 `.focus()`（`:601` / `:603` / `:606`）在骨架之下抛 `TypeError`（批 N 二十六级规格 §六-6、§七-23）。
9. **批 N 二十六级的重排变体**（不入库；那批规格 §六-6）：只把 super 段挪到三段之后并给三处 `.focus()` 加空值安全，绿读数 311 / 311——纯块搬动在绿路径上没有数据耦合。

## 二、设计

### 1. `common.js`：恢复重验走后台（T1）

- **H1 后台票**：`refetchOnRestore` 在调加载函数之前发一张票（模块级变量），紧随其后的第一次 `load` 取票即清——那一次是后台重验。加载函数没走到 `load` 的（检索页没有查询词、个人设置页自助面关闭或会话已失效）在它的 promise 落定之后收票：票不会漏到之后的某一次加载上。`refetchOnRestore` 同时给加载函数传 `{ background: true }`——不在意的页面不用改，要在 `load` 之前动界面态的页面读它（§二-2）。不改十七个模块的调用点。
- **H2 入口**：有票且 `state.loaded` 为真才是后台——401 早退留下的首载那一帧 `loaded` 还是假，照旧走首载分支（骨架换成内容）。后台入口撤掉可能残留的 `lt-refetch` / `aria-busy` / `inert`（401 早退留下的重取那一帧带着它们进 bfcache），不盖遮罩、不置 `inert`、**不渲染**；横幅照旧清。首载与用户发起的重取两支不动。
- **H3 落地判「没变」**：助手按 `state` 记下每一次落地（前台或后台）的返回值（模块级 `WeakMap`，值是 `JSON.stringify` 的规范化文本）；后台重验落地时与它逐字相同就回 `"same"`——`state` 与 DOM 一点不动（输入、焦点、选区、展开态都留着）。不同才并入、`settle()`、回 `true`。比较只在后台重验里做：用户发起的重取照旧重画。
- **H4 失败与 401**：后台重验失败（非 401）——记下错误、画面不动、原因进横幅、回 `false`；401 与过期完成照旧什么都不动、回 `false`。
- **H5 返回值三态**：`true` = 落地并重画；`"same"` = 后台重验落地、数据没变、没重画；`false` = 没落地（过期完成 / 401 / 失败）。

### 2. 页面随动（三处）

| 页面 | 改什么 | 为什么 |
|---|---|---|
| memory-detail | `async function reload({ background } = {})`；`if (!background) state.openDiff = null;`；`const landed = await load(…)`；`if (background && landed === true) { state.openDiff = null; render(); }` | 数据没变时展开的版本对比留着（DOM 与 `state` 一致）；后台且数据变了才在落地之后收起——两次渲染在同一个任务里，不出帧。用户发起的重取照旧在重读一开始就收起（D1 不变） |
| entities | 收尾两处的 `landed` 改成 `landed === true` | 没变时展开行的详情不重取、那一块 DOM 不动；变了或这次失败照旧 |
| transcript-detail | `if (landed === true) await loadRels();` | 没变时提炼产出卡不重取、不重画（提炼产出是另一份数据，可能旧到下一次重读——与批 N 二十六级之前同） |

### 3. 页面套件段序与夹具（T0，只动验证脚本）

- super 段（B）整块挪到批 N 二十五级的 detail-reload 段之后；块里的代码一行不动。取绿读数时随改了一处注释：真实往返段「夹具的导航软等」那三行重写成根因句（旧句里的「独立探针复现不出」已被下面那一次探针证伪）。
- `focusProbe` 的三处 `.focus()` 改成空值安全（控件不在就不聚焦）。
- super 段实体页那一处硬点击改成限时软等（等不到落红并带读数，不抛）。
- harness 起的两个浏览器都带 `--no-proxy-server`（T0 取绿读数时加的，Ruling R-27-1）：套件只连自己起的 `127.0.0.1` 上的 serve；系统配了 PAC 而取不到时，完整 Chromium 的首次导航卡在代理解析上——批 N 二十六级规格 §七-13「第二浏览器首次导航偶发超时」的根因（页面套件两跑两中、症状逐字相同；控制目录的独立探针〔新起的 serve + 完整 Chromium 的首次导航〕不带开关 6 轮全部 20 秒超时、带开关 4 轮 41–51 毫秒落地，同一时刻 Node 向同一个 serve 的请求 1 毫秒有应答、`curl` 取 PAC 6 秒超时）。归因靠这一组探针的 A/B：套件的绿读数取在修法之后，而重取证据时（23:25、23:29 两次）系统代理设置已经变了（PAC 关、本地代理开——不带开关的 6 轮也都在 43–71 毫秒落地），所以套件的绿不能单独归因于开关；开关在不在由套件读启动参数的那两条断言证。
- T0 提交之后页面套件 313 / 313（含读启动参数的两条）；本批的变异批在新尖端上整批跑（上一批的 FL / FM / FE / M 与守卫变异一并重跑——提交段序等于换了尖端）。

### 4. 行为对照

| 场景 | 改前（批 N 二十六级） | 改后 |
|---|---|---|
| 后退 / 前进回到本页，数据没变 | 入口整块重画（草稿丢、焦点回 `body`）+ 遮罩与 `inert` 到落地，落地再重画 | 画面一个像素不动；重读在后台，不阻塞 |
| 后退 / 前进回到本页，数据变了 | 同上 | 后台重读、不阻塞；落地重画（未提交的输入仍会丢，§三-3） |
| 恢复重验失败（5xx / 403） | 重画一次 + 横幅 | 画面不动 + 横幅 |
| 恢复重验答 401 | 画面不动、跳登录 | 同左 |
| 401 早退留下的那一帧（首载：骨架；重取：旧行 + 遮罩 + `inert`） | 恢复时重跑加载 | 同左；重取那一帧的遮罩与 `inert` 在后台入口就撤掉 |
| 用户发起的重取（筛选、动作之后的重读、置顶开关） | 旧行 + 遮罩 + `inert`，落地重画 | 不变 |
| 记忆详情页：恢复时数据没变 / 变了 | 版本对比都收起 | 留着 / 落地后收起 |
| 实体页：恢复时数据没变 | 展开行重画成占位、详情重取 | 不动 |

## 三、边界与裁定

1. **只对 bfcache 恢复起的那一次生效**：窗口重新获得焦点、网络恢复不起重验（没有陈旧度概念，批 N 二十六级规格 §五-2）；用户发起的重取照旧盖遮罩、置 `inert`、重画。
2. **「没变」的口径是返回值的规范化 JSON 逐字相同**：子集变了就整块重画，不做结构共享式的局部更新（没有组件树可比）。返回值里若带上每次都变的字段，那一页退回「后台不阻塞、落地重画」——现在的十七页都没有这样的字段。
3. **数据变了，未提交的输入仍会丢**：主流组件框架里表单与列表是两棵子树，这边页面主体是一整块 `innerHTML`。不在本批修（要把表单拆出渲染或做 DOM 复用），记 §七。
4. **后台重验失败时横幅会出**：`pageshow` 也在后台标签页与预渲染里发（批 N 二十六级规格 §五-3 的提醒）——与那批同暴露面。
5. **并发**：后台重验在途时用户发起重取——后台那次成了过期的完成、连同错误一起丢弃（既有机制）；用户发起的在途时恢复——后台那次是最近一次，照常落地。
6. **`teams.js` / `oauth-consent.js` 不动**（自有加载器 / 一次性的取数，批 N 二十六级规格 §三-1、§三-2）。
7. **段序提交之后**：上一批的变异预登记里凡因段序中止而取重排变体读数的五组，在本批尖端上应当直接读到核心集；控制台套件那三组不在本批改动面（那条流程依赖前面段建的夹具，§七）。
8. **验收分级**：只动前端、验证脚本与文档——不跑全量门；分级门 = fmt、clippy、`cargo test -p lingtai-server --all-targets`、浏览器级全套 `--build`。推送前欠的那一次全量沿账（预期随本批新增的守卫用例变，见 §七-7）。
9. **上一次重取失败之后的恢复重验**：后台重验落地时与上一次落地的返回值相同就回 `"same"`、画面不动——上一次失败留下的 `state.loadError` 不清。读它的只有空态选文案（`loadView` 在没加载过时、四个详情页在取不到行时）与 entities 收尾的同一性比较——加载过且取到行的页面上都走不到，没有可见影响；横幅在加载入口照旧清。不另加分支。
10. **真实往返里的焦点只记读数**：完整 Chromium 的 bfcache 恢复之后焦点回不回得来由浏览器决定，不是本批的改动面——合成恢复那一条（J1）把焦点当断言（入口不渲染，焦点就还在），真实往返那一条只断草稿（本机实测 `focusAfter: true`，进读数）。

## 四、验证计划

TDD：每一条新断言先红（实现未改）、后绿；每一条新断言配「修前存活」的变异并实跑（§四 的变异预登记）。

### T0：页面套件段序与夹具

- 段序按批 N 二十六级的重排变体搬（那批规格 §六-6 的结构与绿读数）；`focusProbe` 三处空值安全；硬点击改软等。
- 验证：`node --check`；页面套件 313 / 313（dev 形态）；提交后跑一次变异 FM2 / M3 / M8（连锁类）确认核心断言不再被 super 段的中止挡住（读数写进 §六）。
- 不经代理的启动开关：守卫新增用例 `ui_verify_browsers_bypass_system_proxies`（钉 `NO_PROXY` 常量、`chromium.launch(` 恰两处、两处启动各带一次 `args: [NO_PROXY]`），守卫 52 → 53。首次导航卡不卡的证据是上面那一次独立探针——不进套件（PAC 取得到的机器上带不带开关导航都通）；套件里读的是浏览器进程自己的启动参数（harness `launchArgsOf`：CDP 取浏览器进程号、`ps` 读命令行）——两条断言「浏览器不经代理：缺省的浏览器 / bfcache 开着的那个浏览器带 `--no-proxy-server` 起来」，与系统代理状态无关，Windows 上不出。

### T1：恢复重验走后台

**守卫**（`crates/lingtai-server/tests/static_ui.rs`）：新增用例 `a_restore_revalidation_runs_in_the_background`（下表；rustdoc ≤ 3 行）；`load` 与 `refetchOnRestore` 的既有字面在 `a_reload_keeps_the_old_row_and_drops_stale_completions` 里随改，entities / transcript-detail 的收尾字面在各自的守卫里随改（§一-6）。

| 编号 | 断言 | 配的变异 |
|---|---|---|
| (a) | `load` 里有取票即清的那一行（`restoreTicket !== null && state.loaded`） | 取票行删掉（H1） |
| (b) | 后台入口撤残留的三行；`if (!background) render();` | 入口改回无条件渲染（H2） |
| (c) | 落地判没变：`JSON.stringify(result ?? {})`、`background && raw === landed.get(state)`、回 `"same"` | 比较恒假 / 恒真（H3） |
| (d) | 失败分支：`if (!background) settle();` | 改回无条件 `settle()`（H4） |
| (e) | `refetchOnRestore`：发票、传 `{ background: true }`、`finally` 收票 | 各删一处（H1） |
| (f) | memory-detail：`reload({ background } = {})`、`if (!background) state.openDiff = null;`、`if (background && landed === true)` | 各改一处（§二-2） |
| (g) | entities 两处、transcript-detail 一处的 `=== true` | 改回真值判断（§二-2） |

**浏览器流程**（页面套件，改期望 + 新增；落定的断言名与条数见表下，红绿读数记 §六）：

| 编号 | 流程 | 覆盖 | 断言要点 |
|---|---|---|---|
| I2′ | 恢复后重验（既有四页 + 实体页三条，改期望） | memories / 个人设置页 / 会话详情页 / 实体页 | 扣住期间：旧行在、没有遮罩、`inert` 不在、`aria-busy` 没有；落地之后画面不变 |
| J1 | 草稿与焦点保住 | 个人设置页 | 输入框里打字、焦点在它里面 → 恢复（主读扣住）：字还在、焦点还在、页面主体里的按钮能聚焦；放行（数据相同）：字与焦点照旧 |
| J2 | 数据变了才重画 | 个人设置页 | 同上，扣住期间经 REST 改服务端的档案 → 放行：表单换成服务端的值 |
| J3 | 后台重验失败不动画面 | 个人设置页 / memories | 主读答 500：旧行 / 草稿都在、没有骨架与空态、横幅带原因 |
| J4 | 后台重验答 401 | memories | 跳转前的快照：旧行在、没有遮罩、没有横幅；随后落到登录页 |
| J5 | 记忆详情页的版本对比 | memory-detail | 展开一行对比 → 恢复：没变时还展开着；数据变了（REST 改那一行）落地后收起 |
| J6 | 票不漏 | search | 没有查询词时恢复不起读；之后用户发起的检索照旧带遮罩与 `inert` |
| J7 | 没变时不重取附带数据 | entities / transcript-detail | 恢复前后详情读 / 提炼产出读各恰 0 次新增；数据变了才多一次 |
| J8 | 401 早退的重取那一帧（I3b 改期望） | memories | 恢复后重读落地、遮罩与 `inert` 撤掉（入口就撤） |
| K1 | 助手级时序矩阵（六条） | 真浏览器里 `import("/static/js/common.js")`，合成 `pageshow` | A 有票且加载过（加载函数收到的实参是 `{ background: true }`、入口不渲染、没变回 `"same"`、`state` 不动）；B 数据变了（入口不渲染，落地回 `true`、重画一次、并入新结果）；C·D 失败（回 `false`、不重画、记下错误、横幅带原因）与 401（回 `false`、什么都不动）；E·F 后台在途时用户发起重取（前台照旧盖遮罩、置 `inert`，后台那次成了过期的完成就丢弃）与反向（后台那次照常落地）；G 用户发起的重取照旧盖遮罩、置 `inert`、入口与落地各渲染一次（数据没变也重画）；H 票遇首载那一帧不生效，加载函数没走到 `load`、或在 `load` 之前抛出时都收票 |
| N1′ | 真实往返（改期望 + 加草稿） | 完整 Chromium | 恢复是同一份文档、主读恰重发一次、画面不动；离开前打进去的草稿回来还在 |

**落定的断言名**（页面套件 313 → 351：六条既有断言改期望并换了名字——I2′ 四条、J8、N1；净新增 38 条 = 33 条行为断言 + 5 条新页面键的收尾检查 `控制台无报错/无 4xx-5xx（restore-401 / detail-diff-restore / search-ticket / restore-all-pages / restore-matrix）`）：

| 断言名 | 条数 | 对应 |
|---|---|---|
| `恢复后重验走后台：<页>——…` | 4 | I2′（memories / 个人设置页 / 实体页 / 会话详情页；改期望） |
| `恢复重验走后台：<页>——主读恰重发一遍、数据没变、页面主体没有重画（没有遮罩、不置 inert、没有横幅）` | 17 | 十七页各一条（review 一次加载读两段，恢复后重发 2 条，其余页 1 条） |
| `恢复重验走后台：记忆详情页的版本对比——…`、`…：个人设置页——服务端的档案变了才重画…`、`…：实体页——那一行的数据变了才重取详情…`、`…：会话详情页——主读的数据变了才重取提炼产出…` | 4 | J5、J2、J7（两条） |
| `恢复重验走后台不冲掉未提交的输入：个人设置页——…` | 1 | J1 |
| `后台重验失败不动画面：<页>——主读答 500：…` | 2 | J3 |
| `后台重验答 401：memories——…` | 1 | J4 |
| `恢复重验的票不漏：检索页——…` | 1 | J6 |
| `401 早退的那一帧在恢复时补跑：重取（memories）——…` | 1 | J8（改期望） |
| `bfcache 真实往返：列表页 → 离开 → 后退——…`、`bfcache 真实往返·草稿：个人设置页 → 打字 → 后退 → 前进——…` | 2 | N1（改期望）、N1′ |
| `加载助手·恢复重验：…` | 6 | K1 的 A / B / C·D / E·F / G / H |

**变异预登记**（浏览器级前端变异，在代码尖端上跑；判决 = 套件 rc≠0 且红的恰是预登记的那一组——期望集在判决器里按绿读数的断言名取，落笔在实跑之前）：

| 编号 | 改什么 | 预期红 |
|---|---|---|
| FA1 | `load` 不认票（`background` 恒假）= 修前的行为 | I2′ 四条、J1 / J2 / J3（两条）/ J4 / J5、J8、N1、N1′、十七页、K1 的 A / B / C·D / E·F / H——与实现前红跑的 35 条同集（J6 不在其中：票照发照收，那一条在实现前就是绿的；它归 FA2） |
| FA2 | 票不收回（`finally` 里那一行删掉） | J6、K1-H |
| FA3 | 判「没变」恒假 | I2′（memories / 实体页 / 会话详情页）、J1、J5、J8、N1、N1′、十七页、K1-A |
| FA4 | 判「没变」恒真 | J2、J5、J7 两条、K1-B、K1-E·F |
| FA5 | 后台失败也 `settle()` | J3 两条、K1-C·D |
| FA6 | `refetchOnRestore` 不传 `{ background: true }` | J5、K1-A、K1-H |
| FA7 | memory-detail 落地后不收起 | J5 |
| FA8 | entities 改回真值判断 | I2′（实体页） |
| FA9 | transcript-detail 改回真值判断 | I2′（会话详情页） |
| FA10 | 后台入口不撤残留的遮罩与 `inert` | J4、J8、K1-E·F |
| FA11 | 判「没变」不看是不是后台（用户发起的重取数据没变也回 `"same"`、不撤遮罩）——连锁类，核心集全红、多红逐条归因 | 列表页重取那一段、检索换词、重取期间键盘进不来两条、详情页重取的遮罩撤掉、版本对比收起、K1-G、K1-H |

上一批的 FL1–FL10、FM1–FM7、FE1–FE3、M1–M11 与守卫变异（G / FM / FE / M / GA 系列）在代码尖端上整批重跑；预登记按 §三-7 重新对。

**文档**：`docs/testing` 两语——页面套件的描述句与预期数字；`docs/milestones` 两语——批次行与标题的日期区间；批 N 二十六级规格 §七-15 / §七-23 由本批做掉。

## 五、对标（产品事实取一手出处；2026-12-25 取页核过原句，取页留档在批次控制目录的 `bench/`）

1. **重验不阻塞**——RFC 5861 §3（`/tmp/lt-n27-ctrl/bench/rfc5861.txt`）：`If a cached response is served stale due to the presence of this extension, the cache SHOULD attempt to revalidate it while still serving stale responses (i.e., without blocking).` TanStack Query「Window Focus Refetching」（`/tmp/lt-n26-ctrl/bench/tanstack-focus.html`）：`If a user leaves your application and returns and the query data is stale, TanStack Query automatically requests fresh data for you in the background.` 本仓改前：恢复重验盖遮罩、置 `inert`。修正：后台重验不盖遮罩、不置 `inert`、入口不渲染（§二-1 H2）。
2. **没变就不重画**——TanStack Query「Render Optimizations」（`bench/tsq-render-optimizations.html`）：`React Query applies a couple of optimizations automatically to ensure that your components only re-render when they actually need to.` 与 `React Query will keep the original reference if nothing changed in the data. If a subset changed, React Query will keep the unchanged parts and only replace the changed parts.` 本仓改前：每次重取落地都整块重写页面主体。修正：后台重验的返回值与上一次落地逐字相同就不渲染（H3）。差别：那边是引用稳定的结构共享（子集变了只替换变的），这边只有「整份没变才不动」一档（§三-2）。
3. **离开再回来，状态留着**——Vue「KeepAlive」（`bench/vue-keepalive.html`）：`<KeepAlive> is a built-in component that allows us to conditionally cache component instances when dynamically switching between multiple components.` 与 `we'd really like the two component instances to be preserved even when they are inactive`。bfcache 本身就是这个语义（批 N 二十六级规格 §五-3 的 MDN 原句：快照含整个页面与 JavaScript 堆）——本仓改前的重验把快照里的输入冲掉了。修正：数据没变时恢复出来的那一帧原样留着。
4. **没取到的**：SWR 文档（站点与 `raw.githubusercontent.com` 都连接超时）、Next.js `<Activity>`（404）——不引。

## 六、门与审查链

（收口时写：门读数、变异核验、审查链、裁定与成文通读订正——沿批 N 二十四 / 二十五 / 二十六级规格 §六 的成文；T0 之后那一次连锁类变异的读数也落在这里。）

## 七、后续账

1. **批 N 二十六级规格 §七 的其余各条继续挂**：1–11（失败空态的出路与重试入口、写请求在途的动作按钮、加载态延迟、401 早退被中止的那一帧、Firefox / Safari 实机、外壳的身份信息、`teams.js`、文档事实漂移、骨架转圈的定位、`drain` 改造、批 N 二十二级的九条）、16–22。本批做掉 15、23 与 13（13 的根因与处置见 §二-3）。
2. **数据变了时未提交的输入仍会丢**（§三-3）：表单与列表拆成两块渲染，或渲染时复用 DOM——另批。
3. **返回值子集变了只替换变的部分**（§三-2）：没有组件树，要先有按行的渲染单位——另议。
4. **提炼产出卡在恢复重验没变时不刷新**（§二-2）：与批 N 二十六级之前同；要刷新就得接受那一页重画。
5. **控制台套件的段序**：批 N 二十六级终轮里只有中止读数的三组（FM2 / M3 / M8 × console）——那条流程依赖前面段建的夹具，前移要连夹具一起搬。
6. **窗口焦点 / 网络恢复时也重验**：主流做法的另一条触发面；要先有陈旧度（`staleTime` 一类）的概念——与「加载态延迟」的耗时分布量测（批 N 二十六级 §七-3）一起议。
7. **推送前欠的全量门**（沿批 N 二十六级 §七-12）：本批按验收分级没有跑全量；预期在 2594 / 107 上加本批新增的守卫用例（收口时按实际条数写），推送前在推送尖端上跑一次。
