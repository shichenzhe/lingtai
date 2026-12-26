# 批 N 二十九级：实体页后台重验失败不收起展开行；登记助手改名 `refetchOnReturn`

> 来源：批 N 二十八级规格 §七-3 / -10 / -12；仓库主人 2026-12-26 在批 N 二十八级的合并确认点上回「合并然后继续 (Recommended)」（批 N 二十八级规格 §六 合入记档）。
> 状态：在做（2026-12-26 开工；分支 `refetch-on-return`，基线 main `d7532a02`——批 N 二十八级的合并点收口；三个任务：T0 验证脚本先行 `6674c129` → T1 实体页的收尾与守卫 `91f05581` → T2 登记助手改名 `f14b0a36`；任务审查〔在做〕。）

## 一、问题与事实

1. **实体页的后台重验失败会把展开的行收起**。`entities.js` 的 `reload()`（`:25-39`）不接形参；`load` 之后收尾三支——落地且那一行还在清单里就重取详情；`"same"` 而屏上那一行还是占位也重取；`else if (landed === true || state.loadError !== err0) { expanded = null; render(); }`。第三支不分用户发起 / 后台，也不分屏上是完整详情卡还是转圈占位：登记助手起的重验（bfcache 恢复、切回标签页、网络恢复）失败时展开的是完整详情卡，被它收起并重画，之后数据没变的那一次回 `"same"` 不重画，它不会自己回来（批 N 二十八级规格 §三-17、Ruling R-28-21）。批 N 二十七级的恢复路径上同样如此。
2. **为什么用户发起的那一支要收起**：用户发起的重读在入口 `render()`，那一行被重画成占位转圈（详情不在 state 里、按需取回写进占位）；失败时 `settle()` 再画一遍仍是占位——不收起就一直转。后台重验入口不渲染，屏上是完整详情卡，失败时助手不 `settle()`、只写横幅（`common.js:250-255`）。
3. 审计页 / 统计页 / 记忆详情页的 `reload({ background } = {})` 已接形参，后台失败不收起（`tests/static_ui.rs:3164-3207`）；只有实体页例外。
4. **钉着旧行为的两处**：守卫 `static_ui.rs:3212` 钉第三支的旧字面，列表页守卫 `:2715` 钉收尾整段、`:2656` 按文件名分两类签名（audit / stats 接 background，其余不接）；套件 `scripts/ui-verify/suite-pages.cjs:745`「恢复后重验：实体页·重读失败……展开行收起（不留一个转不停的占位）」——夹具是 `openFirst()`（展开第一行并等详情取回，屏上是完整详情卡）之后让恢复那次清单读答 500。
5. **改法的范围**（批 N 二十八级定向复审的 Minor）：只动「失败收起」那半支。收尾里另两处收起照旧、不能连带门掉——落地之后那一行已不在清单里时收起（前后台一样，否则 `expanded` 留着旧 id）；后台重验失败而屏上那一行还是占位时也收起（用户发起的重读在途时恢复把它顶成过期、不落地——J7′ 的情形，占位没有人填）。
6. **登记助手的名字只说对三分之一**：`refetchOnRestore` 现在管三个触发面（批 N 二十八级 Ruling R-28-6 把改名记了后续账）。旧名在 main `d7532a02` 上 83 处 / 23 个文件：前端 18 个文件 36 处（`common.js` 定义 1；十七个页面模块 import 17 + 调用 17；`memory-detail.js` 另有一处注释）；守卫 `static_ui.rs` 11 处；套件 `suite-pages.cjs` 5 处（K1 / K2 两份助手级矩阵的 import 与调用、一处注释）；三份历史规格 31 行（批 N 二十六 / 二十七 / 二十八级各 12 / 13 / 6 行；按出现次数是 34——本规格的计数一律取 `git grep -c` 的行数）。现行事实文档（architecture / testing / api / configuration / deployment / integrations / README）0 处。
7. **十七处登记行的注释不准**：十七处的开头同为「回到本页（bfcache 恢复 / 切回标签页 / 网络恢复）：后台重验，见 common.js」（十五处到此为止，`memories.js` 与 `search.js` 各带一句尾注）——没成功加载过的页面走的是首载分支，不是后台（批 N 二十八级 Ruling R-28-24 把它并进改名）。`memory-detail.js:146` 的注释「bfcache 恢复起的那一次（refetchOnRestore 传的）」同样只说了一个触发面。
8. **三条守卫变异没有浏览器级对应物**：HB4（`const soft` 发不带 `soft` 的票）、HB6（落定之后不清在途标记）、HB7（票读到的是 `null`）行为都会变，浏览器级此前没有为它们配变异（批 N 二十八级 Ruling R-28-26、§七-12）。
9. **仪器侧含旧名的锚点**：`/tmp/lt-n28-ctrl/fm_apply.py:63`（`MEM_REG`——变异 FM4 的锚点，批 N 二十八级按当时的登记行注释重定向）、`/tmp/lt-n27-ctrl/fm_apply.py:82`（`US_IMPORT`，守卫变异 GA3 的锚点，旧新两行都含）与 `:86`（`MEM_REG` 的更早注释，FM4 的原始锚点）——改名之后锚点文本同步，逐条落在改名后的源码上机械核对。
10. 没有在跑的套件、变异批或 cargo；常驻工作树在新分支上、干净。

## 二、设计

### 1. 实体页：失败收起只认「屏上是占位」或「用户发起」（`entities.js`，T1）

```js
async function reload({ background } = {}) {
  …
  if (!open || expanded !== open) return;
  if (landed === true && state.rows.some((e) => e.id === open)) await openDetail(open);
  else if (landed === "same" && detailPending(open)) await openDetail(open);
  else if (landed === true || (state.loadError !== err0 && (!background || detailPending(open)))) { expanded = null; render(); }
}
```

`background` 是登记助手传下来的实参（`reload({ background: true })`，`common.js:162`）；`detailPending` 是现成的（`:64`，展开行的占位格子里还画着转圈）。头注释随之改准：失败收起的那一句分前后台写。`load` 的返回值契约、登记助手、其余十六个模块都不动。

| 情形 | 改前 | 改后 |
|---|---|---|
| 用户发起的重读失败（入口已把那一行画成占位） | 收起占位，旧行与横幅照留 | 不变 |
| bfcache 恢复重验失败，展开的是完整详情卡 | 收起并重画 | 留着详情卡、那一块不重画，原因进顶部横幅 |
| 切回标签页 / 网络恢复的重验失败，展开的是完整详情卡 | 同上 | 同上 |
| 后台重验失败，屏上那一行还是占位（用户发起的重读在途时恢复把它顶成过期） | 收起占位 | 不变 |
| 落地之后那一行已不在清单里 | 收起 | 不变 |
| 401 早退 / 过期完成 | 展开态不动 | 不变 |

### 2. 登记助手改名 `refetchOnRestore → refetchOnReturn`（T2）

纯重构，一次改全，不留别名（不留过渡期：仓库同一时间只有一条批次分支在开工，没有外部调用方——`static/js` 由 serve 原样下发，没有打包产物）。

| 改动面 | 处数 | 说明 |
|---|---|---|
| `crates/lingtai-server/static/js/common.js` | 1 | 定义行；头注释本来就叫「回到本页」，不动 |
| 十七个页面模块 | 35 | import 行 17、调用行 17、注释 1（`memory-detail.js:146`） |
| `crates/lingtai-server/tests/static_ui.rs` | 11 | 代码字面 6（`:2934` 导出行、`:2965` 调用、`:2969` 计数、`:2974` import 收尾、`:2987` 与 `:3143` 两处切片起点），注释与断言文案 5（`:2322`、`:2655`、`:2927`、`:2975`、`:3188`） |
| `scripts/ui-verify/suite-pages.cjs` | 5 | K1 / K2 矩阵的 import 与调用、一处注释 |
| 控制目录的仪器 | 另计 | 变异表的锚点 `MEM_REG`、`US_IMPORT` 与两份守卫级判决器；本批的变异批开工前机械核对 |

不改的：守卫用例名 `a_page_revalidates_when_restored_from_the_back_forward_cache`（批 N 二十七级的用例名，「从 bfcache 恢复时重验」仍然成立——改名牵动 `docs/testing` 的记录与预登记）；三份历史规格的正文（记录当时的名字），各在后续账回标一行。

### 3. 登记行注释改准（T2，与改名同一笔）

十七处的「：后台重验，见 common.js」改成「时重验：走后台——没成功加载过的页面照首载分支重跑，见 common.js」（两句尾注保留）；`memory-detail.js:146` 的注释随改。守卫钉的是调用本身（`refetchOnReturn(reload);`），不含注释。

### 4. 守卫（`tests/static_ui.rs`，T1 / T2）

- **新用例** `a_failed_background_revalidation_keeps_the_expanded_entity_detail`：读 `entities.js`，从签名切到函数结尾，钉两处字面（下表 HC1 / HC2）。
- `a_restore_revalidation_runs_in_the_background` 里 `:3209-3214` 那一段旧字面断言删掉（它钉的正是本批要改掉的那一行），由新用例接管。
- 列表页守卫：`:2656` 的 `matches!` 加上 `"entities.js"`（签名分三类的那一句）、`:2715` 的收尾整段字面同步成新条件、两处注释改准。
- 改名：上表的 6 处代码字面与 5 处注释 / 文案同步（`:2966` / `:2971` 的断言文案与 `:3144` 的 expect 文案「恢复后重验」一并改成「回到本页重验」——登记行的语义已是三个触发面；Ruling R-29-7）。

| 编号 | 字面（新用例钉；每条配一条守卫变异） | 钉的是什么 |
|---|---|---|
| HC1 | `async function reload({ background } = {}) {` | 重读函数接 background——分得出用户发起与后台 |
| HC2 | `else if (landed === true || (state.loadError !== err0 && (!background || detailPending(open)))) { expanded = null; render(); }` | 失败收起只认「用户发起」或「屏上是占位」；落地之后那一行已不在清单里的收起照旧 |

### 5. 代码落点

`static/js/entities.js`（签名、第三支、头注释）；`static/js/common.js` 与十七个页面模块（改名、注释）；`tests/static_ui.rs`（新用例、三处同步、改名）；`scripts/ui-verify/suite-pages.cjs`（三条实体页断言、改名）；`docs/specs/README.md`（本批的索引行）；上一批规格 §七 的回标。

## 三、边界与裁定

1. **Ruling R-29-1（名字取 `refetchOnReturn`）**：三个触发面都是「回到本页」——登记行的注释本来就这么叫，只换最后一个词、`refetchOn…` 的形不变。——理由：主流按触发面各给一个选项（TanStack `refetchOnWindowFocus` / `refetchOnReconnect`，SWR `revalidateOnFocus` / `revalidateOnReconnect`——§五），本仓是一个登记函数管三个面，名字只能取统称；候选里的 `refetchOnResume`（`resume` 在 Web 生命周期里另有含义）与 `refetchWhenVisible`（网络恢复那一条不是可见性事件）不如它贴切。代价：读旧规格的人要对着回标才知道名字换了；日后若再改，成本同这一次。
2. **Ruling R-29-2（三份历史规格的正文不改）**：规格是过程记录，记录当时的名字；现行事实文档里没有这个名字。各在后续账回标一行。代价：旧规格与新代码之间的名字对不上，靠回标指路。
3. **Ruling R-29-3（「后台失败收起占位」那条断言修前就绿）**：它是回归保护——改法最容易犯的错是把收起整个门在 `!background` 后面（批 N 二十八级定向复审的 Minor）；判别力在变异 VC2，不在修前红。
4. **Ruling R-29-4（HB4 / HB6 / HB7 的浏览器级对应物按连锁类判）**：三条都会多红（软票绕过整条放行闸、在途标记永不清）。判决 = 核心集全红即可，多红逐条归因；核心集从同效果变异的红集推——VC4 / VC6 的核心集取 VA4 / VA5 / VA9 三条预登记红集的并集，VC5 的取 VB1 的红集——T0 落定之后对着套件逐格订正，订正前的版本留档。代价：归因要多花时间；漏推的进「判决不过（多红）」再查。
5. **Ruling R-29-5（改名不配变异）**：改名的判别 = 分级门与浏览器级全套照旧全绿 + `git grep refetchOnRestore` 在历史规格之外零命中（口径见 Ruling R-29-8）+ 守卫字面同步——纯重构没有行为可变，变异杀不了也证不了它。
6. **不动的东西**：`load` 的返回值契约与三态；登记助手的三个触发面与放行条件；审计页 / 统计页 / 记忆详情页的收尾；用户发起的重取、首载两条路的行为。
7. **已知边界仍在**（批 N 二十八级规格 §三-3 / -9 / -13 / -16 与 §七-1 / -8 / -9 / -11）：在途那次失败之后不补跑、时钟回拨、入口一律收横幅、`drain` 夹具等，本批不碰。
8. **Ruling R-29-6（规格 §四 T0 第 2 条的断言名随套件）**：T0 落盘时恢复、切回两条写成同形，都带「（里面不是转圈）」；规格里第 2 条原先没有这几个字——规格随动，不让套件迁就规格。理由：两条量的是同一组读数，名字同形好对照。代价：无。
9. **Ruling R-29-7（守卫里「恢复后重验」的说法改全）**：T2 除了 §二-4 点名的 `:2966` / `:2971`，`:3144` 的 expect 文案「common.js 应有导出的恢复后重验登记助手」是同一说法，一并改成「回到本页重验」；套件里六处「恢复后重验」是 bfcache 恢复重验那几条的断言名与段注释——说的就是恢复，不动。理由：改一处说法时把它原来钉住的每一行都过一遍。代价：无。
10. **Ruling R-29-8（改名核验的口径写准）**：Ruling R-29-5 里「历史规格之外零命中」照字面执行会多出六行——本批规格描述改名的五行与索引行一行，都是记录旧名的文字，不是残留。口径 = `static/`、`tests/`、`scripts/` 与现行事实文档零命中；`docs/specs` 里只剩记录旧名的规格文字（三份历史规格 12 / 13 / 6 行、本批规格五行、索引行一行）。代价：无。

## 四、验证计划

验收按 `docs/testing.md` §3.7 分级：只动前端、守卫的字面、验证脚本与文档，不跑全量门；分级门 = `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test -p lingtai-server --all-targets`（两路 PG 测试库的 DSN 从控制目录取、只 source）；改了 `static/` 与 `scripts/ui-verify`，另跑浏览器级全套 `scripts/ui-verify.sh --form both --build`。

### T0：验证脚本先行（`scripts/ui-verify/suite-pages.cjs`）

实体页块（I2′）里：

1. **改写 `:745`** →「恢复重验走后台：实体页·重读失败——旧行留着、展开的详情卡留着且那一块没有重画（里面不是转圈）、原因在顶部横幅里」。夹具同前，加 `markEl` / `marked`（展开行那一块没换）。**修前红**（现行把它收起）。
2. **新增（切回路径）**「切回重验走后台：实体页——重验失败：旧行留着、展开的详情卡留着且那一块没有重画（里面不是转圈）、原因在顶部横幅里」：`openFirst()` → 打标记 → `age(lpage, 60000)` → 清单读答 500 → `reshow(lpage)`。**修前红**。
3. **新增（占位 + 后台失败）**「恢复重验走后台：实体页——用户发起的重读在途时恢复，恢复那一次失败：屏上的占位收起（不留一个转不停的占位）、旧行留着、原因在顶部横幅里；在途的那一条放行之后没有遮罩与转圈」：J7′（`:808-846`）的夹具，恢复那次清单读答 500（`failNext` 在 `holdNext` 之后登记——后登记的先应答，答给恢复那一次；在途的那一条扣着时不 `drain`——等满 5 秒也等不到；放行之后加别名那一步的收尾 `toggleDetail` 会把已收起的那一行重新展开，这一条不量它）。**修前绿**（Ruling R-29-3）。

页面套件 397 → 399 条。

### T1：实体页的收尾与守卫

- `static/js/entities.js` 按 §二-1 改；`tests/static_ui.rs` 加新用例（`find` 签名钉 HC1、函数体 `contains` 第三支整行钉 HC2）、删 `:3209-3214` 的旧字面断言、同步 `:2656` / `:2715` 与注释；套件里 T0 新增那条的夹具注释补一句。本节的行号取自基线 main `d7532a02`。
- 转绿：页面套件 399 / 399；守卫全绿（新用例 +1）。

### T2：登记助手改名与注释

- §二-2 的 52 处机械改名（Python 逐文件替换、每处计数断言）+ §二-3 的注释；守卫的改名同步（含 `:2966` / `:2971` 的文案）；套件 5 处。
- 核（口径见 Ruling R-29-8）：`git grep refetchOnRestore` 在 `crates/`、`scripts/` 与现行事实文档里零命中，`docs/specs` 里只剩记录旧名的规格文字（三份历史规格 12 / 13 / 6 行、本批规格五行、索引行一行）；`git grep -c refetchOnReturn` 的逐文件计数 = 上表；每个 JS 文件 `node --check`；守卫与页面套件照旧全绿。

### 守卫变异与字面同号（控制目录变异表的 HC1 / HC2，每条把对应的那一处字面改走样，新用例须红）

HC1（签名去掉形参 → `async function reload() {`）与浏览器级的 VC3 是同一处改动；HC2 改走样之后新用例与列表页守卫（`:2715` 钉着同一行）都红，预登记两个失败函数；HC2 的两个方向各配一条浏览器级变异（VC1 / VC2）。列表页守卫 `:2656` 的签名分派与改名同步的那几处字面不另配变异——它们钉的是找法与名字，没有行为可变。

### 变异表（浏览器级前端变异；T0 落定之后对着套件逐格订正预登记）

| 编号 | 变异 | 预期点名（初稿） | 预期 |
|---|---|---|---|
| VC1 | 实体页失败收起的条件退回旧式（`landed === true \|\| state.loadError !== err0`）——后台失败也收起 | 实体页「重读失败……详情卡留着」两条（恢复、切回） | killed |
| VC2 | 条件改成 `landed === true \|\| (!background && state.loadError !== err0)`——后台失败不收起占位 | 实体页「用户发起的重读在途时恢复，恢复那一次失败：屏上的占位收起」 | killed |
| VC3 | 实体页 `reload` 的签名去掉形参（`background` 恒 `undefined`）——与 HC1 同一处改动 | 同 VC1 | killed |
| VC4 | `const soft = () => attempt(false);`——与守卫 HB4 同一处改动 | 连锁类，核心集 = VA4 / VA5 / VA9 预登记红集的并集 | killed |
| VC5 | 删 `if (active === ticket) active = null;`——与守卫 HB6 同一处改动 | 连锁类，核心集 = VB1 的红集 | killed |
| VC6 | 票读到的是 `null`（读票那一行挪到取票即清之后）——与守卫 HB7 同一处改动 | 连锁类，核心集同 VC4 | killed |

上一批（批 N 二十八级）与批 N 二十七级的变异在本批尖端上重跑的范围照批 N 二十八级 Ruling R-28-14 的机械规则：锚点落在本批改写的行上（实体页 `reload` 全函数、十七个模块的 import 行与登记行、`common.js` 的定义行）或落在被改名改了字的锚点上的才重跑；守卫级全跑。锚点里含旧名的变异先同步锚点文本，再逐条落在改名后的源码上核对。

### 流程

1. T0 落盘 → `node --check` → 页面套件（源码树形态）在未实现的代码上跑一遍，修前红读数落盘（预期：改写的恢复条与新增的切回条红、新增的占位条绿、其余存量断言不变）。
2. T1 落盘 → 守卫 → 页面套件转绿。
3. T2 落盘 → 守卫 → 页面套件 → 改名核验（零残留、逐文件计数）。
4. 任务审查（T0 + T1、T2）→ 处置 → 变异批 → 分级门 → 浏览器级全套 → 整分支终审 → 处置 → 定向复审 → 收口五道 → 合并确认点。

## 五、对标（产品事实取一手出处；原件是批 N 二十八级取的构建产物，留在本机 `/tmp/lt-n28-docs/`、不入库，只读）

| 做法 | 出处 | 本仓改前 | 差距 | 修正 |
|---|---|---|---|---|
| 后台重取失败时保留上一次的数据 | TanStack `@tanstack/query-core` v5（`q-query.js:526-539`）：reducer 的 `case "error"` 返回 `{ ...state, error, errorUpdateCount: state.errorUpdateCount + 1, errorUpdatedAt: Date.now(), fetchFailureCount: state.fetchFailureCount + 1, fetchFailureReason: error, fetchStatus: "idle", status: "error", isInvalidated: true }`——展开 `...state`，`data` 原样带上 | 加载助手本来就不动画面；实体页的收尾自己把详情卡收起 | 一处收尾与助手「失败画面不动」的契约不一致 | §二-1：失败收起只认占位或用户发起 |
| 同上 | SWR 2（`swr-use-swr.mjs:435-442`）：重验证失败的 catch 里写状态的只有 `finalState.error = err;`（`finalState` 起于 `{ isValidating: false, isLoading: false }`，`:324-327`；`setCache` 的合并语义没有逐行核，不引） | 同上 | 同上 | 同上 |
| 按「回到页面」的触发面命名重验选项 | TanStack `q-queryObserver.js:76 / :85`（`refetchOnReconnect` / `refetchOnWindowFocus`）；SWR `swr-use-swr.mjs:540 / :554`（`revalidateOnFocus` / `revalidateOnReconnect`）——两家各给一个布尔选项，名字点明触发面 | 一个登记函数管三个面，名字只点明 bfcache 恢复 | 名字与触发面对不上 | §二-2：`refetchOnReturn`——取统称（Ruling R-29-1） |

没取到的：两家有没有「后台重取失败时保留展开的局部 UI」的专门说法——那是组件层的事、不在数据层库里，本仓的展开行不在 state 里，只能自己守。

## 六、门与审查链

（收口时填：分级门读数、守卫变异、浏览器级全套、浏览器级变异的判决、审查链与处置、Ruling R-29-1 起。）

## 七、后续账

沿批 N 二十八级规格 §七（做完的不进新表，顺延的逐条标明去处）；那一批的 §七-3 / -10 / -12 由本批做掉。

1. **让路时给一句提示**（批 N 二十八级 §七-1）。
2. **外壳的「切回即刷」**（批 N 二十八级 §七-2）。
3. **后台重验入口收横幅**（批 N 二十八级 §七-8）。
4. **在途那次失败之后不补跑被忽略的触发**（批 N 二十八级 §七-9）。
5. **页面套件的 `drain` 夹具会等满上限**（批 N 二十八级 §七-11）。
6. 批 N 二十六级、二十七级规格 §七 的其余各条照旧挂账（批 N 二十七级 §七-10「实体页补链 / 拆链之后的收尾状态」在同一页上，讲的是写操作成功落地之后的收尾——`await reload(); await toggleDetail(d.id);` 靠 toggle 命中收起那一支——不在本批范围，照旧挂；T0 的读数里放行之后展开行又被 `toggleDetail` 重新展开〔恢复失败那一次先把 `expanded` 置空，toggle 命中展开那一支〕，是同一处）。
