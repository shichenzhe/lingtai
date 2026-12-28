# 批 N 三十八级：`scripts/ui-verify` 的「只跑指定断言」——场景与台、按名筛选、隔离自检

> 状态：在做（2026-12-28 开工；直接在 main 上做——按仓库主人 2026-12-26 的指示不开分支、没有合并、不停在合并确认点；基线 main `a91c6ef0`〔批 N 三十七级收口〕，`origin/main` `3c1daa7b`；工具链改动——`scripts/ui-verify/run.cjs`、三份套件与守卫，`static/` 和 Rust 生产代码都不动；验证按 `docs/testing.md` §3.7 分级；读数与审查链在 §六；推送不在会话的授权内）。

## 一、问题与事实

行号取自 `a91c6ef0`（`scripts/ui-verify/*` 与 `crates/lingtai-server/tests/static_ui.rs` 自 `199a320a` 起没动）。这一批是仓库主人 2026-12-28 上午指示的第 2 条，原文（代理会话转达件 `/tmp/lt-n37-ctrl/owner-instruction-2026-12-28.md`）：「给 scripts/ui-verify 加『只跑指定断言』的选项，让一条变异只跑它预登记会红的那几条断言。现状：run.cjs 的命令行只有 --form / --suite / --bin / --build / --keep / --root，没有筛子。它单独成一个小批，排在本批收口之后立刻做（工具链改动：run.cjs 与套件的装载处；依赖前置流程的断言怎么带上前置，以套件现状为准）。做出来之后的变异批才用它。」

1. **变异核验的每一条都整跑页面套件。** 批 N 三十七级的浏览器级变异 33 组，每组墙钟 247–327 秒，其中页面套件（源码树形态）454 条断言整跑一遍是分钟级（批 N 三十级的读数 198 秒；批 N 三十七级的变异每组含起停 247–327 秒）；一条变异预登记会红的通常只有一到六条，落在两三个流程里。慢在这里，不在判决。

2. **跑批器没有筛子，也没有断言登记表。** `scripts/ui-verify/run.cjs`（677 行）：命令行 `parseArgs`（`:49–75`）只有 `--form / --suite / --bin / --build / --keep / --root`；`check`（`:594–597`）只往 `results` 里 push，断言名是自由文本——有的是模板串（`退役路由 ${p} → 404`、收尾的 `控制台无报错/无 4xx-5xx（${k}）`）；套件经 `require(\`./suite-${suite}.cjs\`)`（`:632–642`）调用，拿到 `{...harness, browser, base, boot, work, shots, serve, staticDir, form}`；页面套件开跑前先 `sweepStatic`（定义 `:207–249`、调用 `:631`，两条断言）；收尾断言在套件返回之后（`:648–650`，按页面键逐个断言报错账为空）；汇总行 `== n/m passed ==`（`:660`）；退出码 0 / 1 / 2 / 3（`:16–19`）。上一份全量读数（批 N 三十七级 `ui-final.out`，`199a320a`）：页面 454、OAuth 59、控制台 190，两种形态各一遍；套件内没有重名断言。

3. **三份套件都是一条线性函数，流程之间靠浏览器文档与服务端状态相接。** 都是 `module.exports = async (ctx) => {…}`：
   - 页面套件（6423 行）函数体的裸块：`62–65`、`73–105`、`146–3217`、`3222–3511`、`3514–3669`、`3672–6011`、`6014–6042`、`6045–6155`、`6160–6188`、`6194–6301`、`6306–6422`；`:39–72` 是直写的语句（未登录面），`:107–139` 是建数据（四条记忆、两个账号、停服直插实体图再起服）。大块 `146–3217` 有 61 条一级语句：一个长寿命文档 `lpage`（`:147` 开、`:3216` 关，`:147–1348` 之间十几段流程都用它）与二十多个自带文档的内层块交错。跨一级语句引用的标识符（用 TypeScript 的编译器接口数的）：`lpage`、助手与常量（`lv` / `lvLoaded` / `lvQuiet` / `LISTS` / `FORMS` / `submit` / `same` / `brief` / `restore` / `countGets` / `reshow` / `backOnline` / `age` / `focusProbe` / `markEl` / `marked`）与夹具的四个名字（`lsRow` / `lsOn` / `lsTr` / `lsHo`）——**内层块之间没有任何状态变量过界**。
   - OAuth 套件（459 行）：`try`（`:83–457`）块里先是助手与建数据（`:84–128`），A. HTTP 面（`:131–182`，直写语句带断言、不开页面），之后八个自带文档的块。
   - 控制台套件（2738 行）：函数体开头两个助手（`:33–58`），之后十六个自带文档的块。
   - 三份套件在函数体层面都没有 `return` / `break` / `continue` / 标签语句 / `var` / `arguments`；跨行的模板串只有一处（页面 `:4191–4193`），不在本批要动缩进的范围里。

4. **守卫按字面标记读工具链源码。** `crates/lingtai-server/tests/static_ui.rs` 在 `:2259` / `:2278` / `:2299` / `:2321` 读 `run.cjs`、`:2348` 读 `suite-pages.cjs`——都是内容标记，不是行号。

5. **场景是闭包（T0 + T1 实做时核出；订正）。** 把一段直写语句「包」成场景之后，原来在套件函数作用域里的声明只在该场景里可见。按符号的出界普查（TypeScript 类型检查器：每个单元顶层声明的符号，在套件函数体里落在单元行范围之外的引用算出界；读数 `census-final.out`）：原文的 65 个单元里，页面套件 40 个单元、声明符号 618 个，出界引用 0 处；控制台 16 个单元、351 个，0 处；OAuth 9 个单元、37 个，**出界引用 4 处**——A. HTTP 面（`:131–182`）里声明的授权查询串 `q`（`:131`）与 `bad`（`:159`）被后面三个场景引用：`:188`、`:221`（`oauth-super`）、`:328`（`oauth-invalid`）、`:436`（`oauth-booturl`）。第 3 条「内层块之间没有任何状态变量过界」对页面套件成立；OAuth 这一处是直写语句与后面的块之间。语法检查与第 4 条的守卫都看不出它——转换器第一版没有挪这两条声明，OAuth 套件的冒烟（`--form dev --suite oauth`）14 / 15、红在「脚本执行未抛异常」（`ReferenceError: q is not defined`），它之后的场景都没跑到。

## 二、设计

### 1. 调度单位：场景与台（套件侧）

套件经 `ctx` 拿到两个调度函数，把流程声明成可单独选中的单元。**没带筛选参数时全部照序执行**——执行次序、断言次序、输出格式与现在逐行相同（全量跑是筛子的基准，先证不变再谈筛）。

```js
await scene("id", ["前置单元的 id", …], async () => { … }); // 场景：自带文档的一段流程
await stage("id", ["前置单元的 id", …], async (scene) => { // 台：共用一个作用域的区域
  …前置段（直写的语句：开共享文档、写助手、备数据、收尾关文档）…
  await scene("台内场景", ["…"], async () => { … }); // 台里的场景可单独跳过
});
```

- **场景**包的是自带文档的流程：进去开文档、出来关文档。现有的裸块 `{ … }` 把 `{` 换成 `await scene(…, async () => {`、`}` 换成 `});`——**块的体缩进不动**。
- **场景是闭包**：被包进去的语句里原来在套件函数作用域的声明，出来只在场景里可见——后面场景要用的状态声明在单元之外（OAuth 的两条授权查询串；按符号普查、按挪动表机械挪，Ruling R-38-7）。
- **台**包的是「共享文档 + 助手 + 内层块交错」的区域：台体就是一个闭包，作用域与原来的裸块逐字相同（`lpage` 与助手都留在台的作用域里，不用外提）；直写的语句是前置段，**进了台就整段照序跑**，所以前置段里只留开文档、助手、夹具数据与收尾，带断言的流程都包成台内场景。
- **前置（第二个参数）显式声明**，只能指向在同一份套件里更早声明的单元；台内场景的隐含前置是它所在的台（进台才谈得上跑）。选一个台 = 整个台（前置段 + 全部台内场景）；台内场景被选中 = 进台跑前置段，台内其余场景只在计划里才跑。
- 单元 id 全套件唯一，只用小写字母、数字与连字符；单页面的场景用页面键当 id（`probe-malformed`、`dedupe-401`、`console-modal`）。
- 单元外的语句（建数据、助手函数）恒跑；**断言只许出现在单元里**—— annotated 的套件里出现场景外的断言，记一条红断言「断言都在场景 / 台里」并列出名字。
- 场景体抛错（等元素超时之类）照旧中止整套件：异常穿过 `scene`，记「脚本执行未抛异常」红、退出码 1——与现在一致，不吞。

### 2. 筛选与索引（跑批器侧）

```text
--scene <id> — 只跑指定的场景 / 台（可重复），连同它们声明的前置
--only <正则> — 只跑断言名匹配的断言所在的单元（可重复；JS 正则；可与 --scene 叠加）
--only-file <文件> — 断言名清单：每行一条全名，# 起头与空行不计——变异批把预登记会红的名字写进来
--list — 只列索引（单元、断言名、上次的用时），不跑；可叠加 --scene / --only 只列匹配的
--audit — 隔离自检（§二-3）；可叠加 --scene 只查几个单元
```

- **断言名 → 单元要过索引**：断言名是运行时才拼得全的自由文本，静态扫源码认不出模板串。索引是每一次**不带筛选的全量跑**在套件没抛错时写的 `target/ui-verify/index-<套件>.json`（`target/` 在 `.gitignore` 里——本机产物、不入库）：每个单元的 `id` / `kind` / `parent` / `needs` / 上次用时 `ms` / 它名下的断言名（按出现次序；收尾断言归开那个页面键的单元，`sweepStatic` 的两条归伪单元 `#static`），外加两份源文件（套件与 `run.cjs`）的 sha256 与 `allPass`。同一套件内断言名重复是索引错误（退出码 2）。
- **新鲜度**：筛选、`--list`、`--audit` 读索引之前先比两份源文件的 sha256——对不上或没有索引，退出码 2 并写明「先不带筛选参数把这个套件跑一遍」。产品代码（`static/`）不在指纹里：变异批改的是产品代码，索引照用。
- **解析先于起浏览器**：`--scene` 的 id、`--only-file` 的全名、每一条 `--only` 正则都必须命中至少一个单元，否则退出码 2 并给出相近的名字（`--only-file` 的全名对不上时列前缀最长的几条）；正则不合法也是退出码 2。命中的单元与它们的传递前置并成计划。
- **只执行计划里的单元**：不在计划里的场景整段不跑（不进 `scene` 的函数体）；不在计划里的台整台不跑。收尾断言只为这一趟真的开过的页面键出。
- **选中却没跑到也算错**：跑完对每个选中的名字核一遍，缺了就退出码 2（有红断言时先按红报，退出码 1，并把缺的名字一并打出来）。
- 输出：`PASS  / FAIL  <名>` 行与 `== n/m passed ==` 行不变（判决器按这两种行读）；筛选趟在套件段头之前打一行 `== 筛选：选中 a 条断言 → 执行 k 个单元（含前置 p 个）：id… ==`，在汇总行之前打一行 `== 筛选读数：实跑断言 m 条；单元用时 id 秒、… ==`。全量趟在每个套件之后打一行 `== 索引已更新：<路径> ==`。这些行不含「FAIL」「失败」字样，不干扰按字面找红的仪器。〔订正（T0 + T1）：成文的格式是 `== 筛选：选中 R 个单元、E 条断言 → 执行 K 个单元（含前置 c 个，其中整台 w 个）：id… ==`——`R` 是命令行选中的单元数（按名选时数断言所在的单元），`E` 是 `--only` / `--only-file` 选中的断言条数，`c` 是带上的前置（不含整台的台内场景；没有前置而有整台时打「（整台 w 个）」）；`== 筛选读数：实跑断言 n 条，墙钟 s 秒；单元用时 id 秒、… ==`。索引的单元另带含台内场景的总用时 `total`（`ms` 只算单元自己的语句——台的那份是前置段的）；`--list` 的台那一行两个都打：`[stage] list-load（断言 3 条，前置段 0.2 秒，含台内场景 168.7 秒；前置 无）`。〕
- 退出码不变：0 全过 / 1 有失败项 / 2 脚本自身异常（含参数错、索引缺失或过期、选中却没跑到）/ 3 前置缺失。

### 3. 隔离自检（`--audit`）

前置声明得对不对，静态看不出来（服务端状态的依赖不经过作用域）——用实跑核：对索引里的每个单元，按「只选它」算计划，**另起一个 serve、从建数据开始**跑一遍，把这一趟的断言名序列与索引里计划内各单元的断言名序列逐位比；有缺、有多、有红都算不一致。全部一致才说明「前置声明够了」。可叠加 `--scene` 只查几个单元（补声明之后不必整份重来）。代价：每个单元一趟起停 serve 与建数据的开销，三份套件合计估十几分钟——按需跑，不进任何门；**套件切分或前置声明改了之后跑一次**。〔读数（T0 + T1，源码树形态）：页面 505.5 秒、控制台 67.9 秒、OAuth 11.9 秒，合计 585.3 秒。〕

### 4. 守卫（`tests/static_ui.rs`，新增一条）

- 三份套件里 `await scene("…", […], async` / `await stage("…", […], async (scene) => {` 的声明逐个对：id 唯一；`needs` 里的每个 id 都在它之前声明过；三份套件各有声明。
- `run.cjs` 留着筛子与索引新鲜度的校验（字面标记：`--only-file`、`--audit`、`--list`、`sha256`、`createHash`——改写时同步守卫）。〔订正（T0 + T1）：字面标记是五个——`--scene`、`--only-file`、`--audit`、`--list`、`createHash("sha256")`；套件那一条另钉「每一条调度调用都是单行声明写法」（正则认不出的写法让守卫红，免得声明漏计）。测试在 `static_ui.rs:2364`，五处断言在 `:2373`（标记）/ `:2397`（id 重复）/ `:2411`（前置更早）/ `:2419`（三份各有声明）/ `:2420`（单行声明写法）——行号取自 `cc13eabe`。〕
- 既有的四条 `run.cjs` 标记守卫与页面套件的内容标记不动。

### 5. 三份套件的切分

「包」= 把一段直写语句包成场景（体的缩进 +2）；「块」= 现有的裸块换成调度调用（缩进不动）。**前置的初值全部为空**，以隔离自检的读数为准逐条补——最终的 `needs` 表在 §六-3。

| 单元 | id | 行（`a91c6ef0`） | 现状 | 内容 |
|---|---|---|---|---|
| scene | `a-unauth` | `39–72` | 包 | 未登录面：/login 分流、退役路由 404、静态页 |
| scene | `login-notice` | `73–105` | 块 | 登录提示态（zh / en）；页面键 login |
| stage | `list-load` | `146–3217` | 块 | 列表页 / 外壳 / 恢复重验一大片：前置段开 `lpage`（`list-load`）、写助手与夹具数据、收尾关它；页面键 list-load、list-load-403、dedupe-401、probe-rejects、probe-malformed、detail-inert、profile-restore、restore-audit、restore-stats-runs、detail-restore、restore-401、list-refetch-view、list-bfcache、detail-diff-restore、search-ticket、restore-all-pages、shell-return、shell-trust-return、shell-unknown-built、shell-unknown-trust、shell-draft-yield、restore-matrix、visible-matrix、visible-draft、visible-modal、visible-changed、visible-retry |
| 台内 scene | `list-first-load` | `195–221` | 包 | L1 首次加载答 500、L2 首次加载答 403（改写） |
| 台内 scene | `list-load-403` | `224–248` | 块 | L2 真实的 403（普通用户）；页面键 list-load-403 |
| 台内 scene | `list-load-404` | `250–262` | 块 | L3 首次加载答 404 |
| 台内 scene | `list-refetch` | `294–351` | 包 | L4 重取留旧内容、L5 重取失败留旧内容、L5 的另一半（重取答 403） |
| 台内 scene | `list-read-401` | `355–393` | 包 | L6 重取答 401、L7 首次加载答 401、夹具自检（drain 落定） |
| 台内 scene | `dedupe-401` | `400–452` | 块 | 同一轮三条读都答 401：去登录只发起一次；页面键 dedupe-401 |
| 台内 scene | `probe-rejects` | `457–480` | 块 | 探针违约（reject）；页面键 probe-rejects |
| 台内 scene | `probe-malformed` | `485–508` | 块 | 探针违约（落定值不合形）；页面键 probe-malformed |
| 台内 scene | `search-first-screen` | `513–529` | 块 | L9 检索页首屏 |
| 台内 scene | `search-requery` | `532–553` | 块 | L8 检索换词 |
| 台内 scene | `refetch-inert` | `613–638` | 块 | I1 重取期间键盘进不来 |
| 台内 scene | `detail-inert` | `640–672` | 块 | I1 记忆详情页一条；页面键 detail-inert |
| 台内 scene | `restore-background` | `676–703` | 块 | I2′ 恢复后重验走后台 |
| 台内 scene | `profile-restore` | `706–795` | 块 | I2′ 个人设置页 + J1；页面键 profile-restore |
| 台内 scene | `entity-restore` | `800–1038` | 块 | 实体页几条（展开态与后台重验） |
| 台内 scene | `audit-stats-restore` | `1043–1196` | 块 | 审计页 / 统计页展开态（整分支终审 I-1 的两条）；页面键 restore-audit、restore-stats-runs |
| 台内 scene | `detail-restore` | `1200–1250` | 块 | 详情页恢复重验；页面键 detail-restore |
| 台内 scene | `list-revalidate-fail` | `1253–1272` | 块 | J3 后台重验失败不动画面 |
| 台内 scene | `restore-401` | `1275–1294` | 块 | J4 后台重验答 401 的那一帧；页面键 restore-401 |
| 台内 scene | `unload-401-frames` | `1298–1324` | 块 | I3 401 早退那一帧在恢复时补跑（跳转被用户中止） |
| 台内 scene | `revalidate-401-frames` | `1325–1359` | 块 | 上一块的续（落定之后的两帧） |
| 台内 scene | `list-refetch-view` | `1364–1407` | 块 | 重取视图（遮罩定位）；页面键 list-refetch-view |
| 台内 scene | `list-bfcache` | `1420–1574` | 块 | 真实往返（另起 bfcache 浏览器）；页面键 list-bfcache |
| 台内 scene | `detail-diff-restore` | `1578–1614` | 块 | 详情页版本对比恢复后收起；页面键 detail-diff-restore |
| 台内 scene | `search-ticket` | `1618–1650` | 块 | 检索票；页面键 search-ticket |
| 台内 scene | `shell-return` | `1655–2569` | 块 | 十七页恢复重验 + 外壳身份面（`shell-return` 等 6 个页面键，含在途去重与草稿让路）；页面键 restore-all-pages、shell-return、shell-trust-return、shell-unknown-built、shell-unknown-trust、shell-draft-yield |
| 台内 scene | `restore-matrix` | `2574–2768` | 块 | 恢复重验的时序矩阵；页面键 restore-matrix |
| 台内 scene | `visible-matrix` | `2773–3071` | 块 | 切回 / 网络恢复的时序矩阵；页面键 visible-matrix |
| 台内 scene | `visible-others` | `3075–3214` | 块 | K3 页面级：草稿让路、模态框、数据变了、重验失败、自愈（4 个页面键）；页面键 visible-draft、visible-modal、visible-changed、visible-retry |
| scene | `detail-reload` | `3222–3511` | 块 | 共用加载助手的重取行为（详情页）；页面键 detail-reload |
| scene | `super` | `3514–3669` | 块 | B 超管：侧栏 / 实体页图区 / 导出页；页面键 super |
| scene | `pins-archive-review` | `3672–6011` | 块 | C2 置顶面 / 归档面 / 审核页批准 / 裁决队列；页面键 pins、archive-restore、review-approve、queue |
| scene | `bob` | `6014–6042` | 块 | D 普通用户 bob；页面键 bob |
| scene | `regress` | `6045–6155` | 块 | E 既有页面无 JS 报错；页面键 regress |
| scene | `boot-profile` | `6160–6188` | 块 | F bootstrap 超管的个人设置页；页面键 boot-profile |
| scene | `time-local` | `6194–6301` | 块 | F2 时间显示按浏览器时区换算；页面键 time-local |
| scene | `authoff` | `6306–6422` | 块 | G 鉴权关闭形态；页面键 authoff |
| （台的前置段里带断言的直写语句） | — | `276–278`、`1411–1416` | 留在前置段 | 进台就跑：数据夹具的自检、浏览器启动参数自检 |
| 单元 | id | 行（`a91c6ef0`） | 现状 | 页面键 |
|---|---|---|---|---|
| 场景 | `oauth-http` | `131–182` | 包（缩进 +2） | A. HTTP 面（Node 侧请求，不开页面） |
| 场景 | `oauth-super` | `185–280` | 块 | super |
| 场景 | `oauth-deny` | `283–303` | 块 | deny |
| 场景 | `oauth-normal` | `306–321` | 块 | normal |
| 场景 | `oauth-invalid` | `324–365` | 块 | invalid |
| 场景 | `oauth-en` | `368–393` | 块 | en |
| 场景 | `oauth-nojs` | `397–412` | 块 | nojs |
| 场景 | `oauth-bootstrap` | `416–431` | 块 | bootstrap |
| 场景 | `oauth-booturl` | `434–454` | 块 | booturl |
| （场景外的直写语句） | — | `84–128` | 留在 try 块里 | 助手与建数据：两个 client、两个账号 |
| （原在 A. HTTP 面里的两条声明，T0 + T1 挪出） | — | `131`、`159` | 挪到包之前 | 授权查询串 `q` / `bad`：后面三个场景要用（场景是闭包；Ruling R-38-7） |
| 单元 | id | 行（`a91c6ef0`） | 现状 | 页面键 |
|---|---|---|---|---|
| 场景 | `console-modal` | `61–204` | 块 | console-modal |
| 场景 | `console-scope` | `207–355` | 块 | console-scope |
| 场景 | `console-compose` | `357–403` | 块 | console-compose |
| 场景 | `console-teams` | `406–731` | 块 | console-teams |
| 场景 | `console-teams-2` | `736–1313` | 块 | console-teams-2、console-teams-plain |
| 场景 | `console-webhooks` | `1315–1406` | 块 | console-webhooks |
| 场景 | `console-audit` | `1409–1475` | 块 | console-audit |
| 场景 | `console-export` | `1478–1509` | 块 | console-export |
| 场景 | `console-settings` | `1512–1896` | 块 | console-settings |
| 场景 | `console-handoff` | `1899–1934` | 块 | console-handoff |
| 场景 | `console-people` | `1936–2097` | 块 | console-people、console-people-owner、console-peers |
| 场景 | `console-pointer` | `2099–2180` | 块 | console-pointer、console-pointer-other |
| 场景 | `console-audit-brief` | `2184–2275` | 块 | console-audit-brief |
| 场景 | `console-audit-rollback` | `2279–2354` | 块 | console-audit-rollback |
| 场景 | `console-list-load` | `2359–2429` | 块 | console-list-load、console-list-load-403 |
| 场景 | `console-detail-load` | `2435–2736` | 块 | console-detail-load、console-detail-load-403 |

- 页面套件：`:39–72` 包成 `a-unauth`；`:107–139` 的建数据留在单元之外（恒跑）。大块 `146–3217` 是台 `list-load`：前置段 = 开 `lpage`（`:147–150`）、助手与常量（`:151–191`、`:281–291`、`:556–609`）、夹具数据（`:266–278`）、浏览器启动参数自检（`:1411–1416`）、收尾关 `lpage`（`:3216`）；带断言的直写语句包成台内场景（`195–221`、`294–351`、`355–393`——后两段里的内层块 `334–351`、`387–393` 站到各自的外层场景里、缩进不动）。`shell-return`（`:1655–2569`）、`pins-archive-review`（`:3672–6011`）、`detail-reload`（`:3222–3511`）、`visible-others`（`:3075–3214`）这一批各是一个整场景（Ruling R-38-2）。
- OAuth 套件：A. HTTP 面（`:131–182`）包成 `oauth-http`；八个块成场景，声明在 `try` 块里（助手、建数据与 `finally { cbServer.close() }` 都不动）。〔订正（T0 + T1）：`:131` 的 `q` 与 `:159` 的 `bad` 两条声明挪到包之前（建数据段末尾，上面两行注释）——转换后在 `:132–133`，`oauth-http` 的声明在 `:136`；行级核对里它们记在「挪」类（原位不再输出 2、声明 2、空行 1、说明 2）。〕
- 控制台套件：十六个块成场景；开头的两个助手留在单元之外。

## 三、边界与裁定

- **Ruling R-38-1（调度的单位与索引的去处）**：单元 = 场景 / 台；按断言名选要过索引，索引是全量跑写下的本机产物、不入库；没有索引或索引过期时筛选不退化成全量（那是静默的慢），退出码 2。
- **Ruling R-38-2（这一批的切分粒度）**：现有的块成单元、缩进不动；直写语句里带断言的五处（页面 `:39–72`、`:195–221`、`:294–351`、`:355–393`，OAuth `:131–182`）包成场景。长链不拆：`shell-return`（约 900 行、一个台内场景；里面的 `shell-return` 等 6 个页面键共用闭包变量）、`pins-archive-review`（约 2300 行、4 个页面键；拆成台 + 4 个场景要给 2300 行加缩进）、`detail-reload`、`visible-others`。选到它们里的断言时整个场景都跑——比整跑套件快，比按流程切慢；哪一条成了变异批的常客再拆（§七）。
- **Ruling R-38-3（前置怎么定）**：显式声明、只能指向更早的单元；够不够以 `--audit` 的实跑为准。变异批用 `--only` 的时候，同一份筛选先在未变异的代码上跑一遍基线、全绿才起变异——隔离自检核的是「单独跑对不对」，这一步核的是「这份筛选在这台机器的此刻对不对」。
- **Ruling R-38-4（断言的归属）**：断言只在单元里；场景外的断言让套件转红。收尾断言归开页面键的单元；`sweepStatic` 的两条归 `#static`、只在被选中或全量时跑；发布形态替身的沙箱自检是门、恒跑。
- **Ruling R-38-5（全量趟不变）**：不带筛选参数时执行次序、断言次序、`PASS` / `FAIL` 行与汇总行都与现在逐行相同——本批的行为证据第一条就是两种形态 × 三个套件的全量读数与批 N 三十七级的 `ui-final.out` 逐行相同（§四-3）。
- **Ruling R-38-6（验证分级）**：动的是工具链与测试——`static/`、Rust 生产代码、store 契约都没动。每批都跑：新增 / 改动的用例红 → 绿、fmt、clippy、`cargo test -p lingtai-server --all-targets`（守卫在这一个 crate）；浏览器级全套两种形态 × 三个套件一遍（仓库主人 2026-12-28 上午指示里「没有变的」那一句：规格、T0 + T1、任务审查、分级门、浏览器级全套一遍照旧——而且这一批改的就是跑它的工具链）；隔离自检三份套件一遍；变异核验只配本批新写的断言（守卫与跑批器的硬约束）加带入的 SB18（§四-2）；全量门不跑（§3.7 的触发行都不成立，推送前欠一次）；终审只在 §3.7 的触发行满足时派——本批生产代码差异 0 行、不动事务 / 并发 / 鉴权 / 检索可见性 / 提示词，任务审查没出 Important 就不派。
- **Ruling R-38-7（场景是闭包——后面场景要用的状态声明在单元之外）**：「包」把一段语句连同它们在套件函数作用域里的声明一起关进场景。语法检查（`node --check`）、源码守卫、语法树级与行级的等价核对都看不出这一类——它们核的是语句与注释有没有被改动，不核作用域；跑起来才炸（§一-5）。处置：转换器带挪动表（哪几行声明、挪到哪一行之后、说明两行——机械落），转完核 0 出界、0 悬空（`census-final.out`）。代价：行级核对多一类「挪」。往后的规矩：后面场景要用的状态声明在单元之外；隔离自检（§二-3）是兜底——声明关在别的场景里时，单独跑那一个要它的场景第一个炸。
- **不做**：不给 OAuth / 控制台套件做更细的切分（现有的块已经是按页面键的）；不做「按覆盖自动选单元」（断言与产品代码行之间没有覆盖数据）；索引不进提交物。

## 四、验证计划

### 1. T0 + T1（一笔提交；修前红取自未提交的中间状态）

- 修前：新守卫在 `a91c6ef0` 上红（三份套件里没有单元声明）；`scripts/ui-verify.sh --suite pages --form dev --scene probe-malformed` 报「未知参数 --scene」、退出码 2。两处读数落控制目录 `/tmp/lt-n38-ctrl/`。〔读数：守卫那份（`t0-before.out`）取自新守卫写进工作树、`run.cjs` 与三份套件仍是 `7b3922ef` 的原文时——先红在 run.cjs 的字面标记那一句（`run.cjs 须留着筛子或索引指纹（字面标记 "--scene"：改写时同步这里）`），三份套件里没有单元声明排在它后面；跑批器那份（`before-only.out`）取自 `7b3922ef` 上未提交 0 个文件时——答 `未知参数 --scene`、退出码 2。〕
- 修后：守卫绿；`node --check` 过三份套件与 `run.cjs`；转换是脚本做的（编译器接口取语句的行范围，包与换头按行号落；改前改后把两侧的 token 流逐个比对——除了插进去的调度行、五处包的缩进与被换掉的块头尾，别的一概不动）。〔订正（T0 + T1）：「token 流逐个比对」没有做，做的是三道、在 `cc13eabe` 上各重跑一遍留档——① 语法树级（`_equiv.cjs`：把调度调用还原成裸块、包拼回上级语句表之后不带注释打印，逐行相同：页面 5298 行、OAuth 305 行、控制台 2014 行；还原掉的调度调用 40 / 9 / 16）② 行级（`_linecheck.py`：含注释顺着配对，分头 / 尾 / 缩进 / 解构 / 挪 / 同，首处不符即停：原文 6423 → 6431 行、458 → 463 行、2737 → 2737 行）③ 按符号的出界普查（Ruling R-38-7）。三道仪器的有牙自检（`instr-teeth-final.out`）：六份扰动样本（改一个字面量、改一行注释、删一条语句、挪走的声明改了字面量、挪动段的说明改了、场景里多一条语句）各被至少一道抓到——语法树级不带注释，两份只动注释的样本它放过、由行级抓到；普查在原文那一侧抓到注入的声明（出界引用 4 → 5 处），在转换后那一侧抓到「声明被挪回场景里」（悬空引用，退出码 1）；基准三道全过。〕

### 2. 变异与探针（预登记先于实跑落盘）

- **全量不变**（Ruling R-38-5）：`scripts/ui-verify.sh --bin <常驻缓存的二进制>` 两种形态 × 三个套件，每个套件段的 `(PASS|FAIL)  名` 行序列与批 N 三十七级 `ui-final.out` 的对应段逐行相同、全绿。
- **筛子的行为**（预登记写明每一步的期望与判据，落 `prereg-tool.json`）：① `--list` 列出索引、与全量读数的断言数对得上；② `--scene probe-malformed`：只执行建数据、`list-load` 台的前置段与 `probe-malformed` 这一个台内场景（不进别的台内场景、不进别的单元）；实跑断言 = 索引里 `list-load` 自身名下的（前置段的两条）加 `probe-malformed` 名下的那几条（含它的收尾断言），全绿；记墙钟，与整跑对比；③ `--only-file` 给批 N 三十七级某几条变异的预登记红集：实跑的红 ⊇ 预登记、⊆ 那一批整跑读数里的红（`/tmp/lt-n37-ctrl/ui-fm-<id>-pages.out`——产品代码自 `199a320a` 没动，整跑读数可按原样比）；同一份筛选在未变异的代码上全绿（Ruling R-38-3）；④ 否定面各退出码 2：没有索引、索引过期（给套件文件临时加一行注释，跑完还原）、未知的 id、对不上的全名、不合法的正则；选中却没跑到（把一条断言临时挪出单元）；场景外的断言让全量趟转红；`needs` 指向更晚的单元、id 重复——跑批器退出码 2，守卫红。改套件的探针都在脚本里 `try / finally` 还原并核 `git status`。
- **隔离自检**：三份套件 `--audit` 全部一致——不一致的逐条归因后补 `needs`，补完重查那几个单元；最终的 `needs` 表与自检读数进 §六-3。
- **带入 SB18**（Ruling R-37-9：批 N 三十七级改了它依赖的夹具③；上一遍在批 N 三十四级中止、184 / 187）：这一遍用 `--only-file` 跑，预登记沿批 N 三十四级的最终预登记（订正件在内）加批 N 三十七级两条「还在途」新流程在它之下红不红；另整跑一遍对照——`--only` 的红集与整跑的红集在两边都实跑到的断言上逐条相同。〔订正（T0 + T1）：③ 判成「变异后实跑断言的状态与那一批整跑读数里同名断言的状态逐条相同、红集不少于预登记」——比「⊇ 预登记、⊆ 整跑的红」严；SB18 的整跑对照判三件事：两边都实跑到的断言上状态逐条相同、整跑的红集不少于预登记、整跑退出码 1；多红逐条归因（归因进补充件）。〕

### 3. 分级门与浏览器级全套

`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test -p lingtai-server --all-targets`（`CARGO_TARGET_DIR=/private/tmp/lt-main-target`）；浏览器级全套见 §四-2 第一条（本批没动 `static/` 与 Rust 生产代码，二进制沿用常驻缓存里的那一份，不 `--build`）。

## 五、对比业界成熟做法

产品事实取一手文档（`/tmp/lt-n38-ctrl/sources/`，2026-12-28 抓取；没把握的标「推断」）。

| 产品做法 | 出处 | 本仓现状 | 结论 |
|---|---|---|---|
| Playwright 的命令行按正则筛测试：`-g <grep> or --grep <grep>`「Only run tests matching this regular expression (default: ".*").」；另有 `--test-list <file>`「Path to a file containing a list of tests to run.」、`--last-failed`「Only re-run the failures.」 | `pw-cli.txt`（playwright.dev/docs/test-cli） | 本批的 `--only <正则>` 与 `--only-file <文件>` 同形：正则给人用、清单给机器用 | 一致。清单文件的写法（每行一条、可带注释）照它 |
| Playwright 的 `test.only(title, body)`「Declares a focused test. If there are some focused tests or suites, all of them will be run but nothing else.」 | `pw-test-api.txt`（playwright.dev/docs/api/class-test） | `--scene <id>` 是命令行侧的「只跑这几个」，不改源码 | 一致；不提供改源码的 `.only`（提交进去会静默少跑） |
| Playwright 对有先后依赖的测试的态度：「Running serially is not recommended. It is usually better to make your tests isolated, so they can be run independently.」；非串不可时 `test.describe.configure({ mode: 'serial' })`——「If one of the serial tests fails, all subsequent tests are skipped.」 | `pw-test-api.txt` | 本仓的套件是线性函数，流程靠文档与服务端状态相接；本批不改成彼此隔离（那是整份套件的重写），而是把依赖**显式声明**出来并用实跑核 | 方向一致（声明、可核），没走到「完全隔离」。前置声明是过渡手段——新写的流程优先自带文档、不依赖别的单元 |
| pytest 的 `-k`：「This will run tests whose keywords match the given expression (case-insensitive). A test's keywords are its own name, the names of the file and class it is in, the names of its markers, and a few more.」；`--lf, --last-failed - to only re-run the failures.` 读的是跨会话的缓存目录（示例里的 `cachedir: /home/sweet/project/.pytest_cache`、`cache/nodeids`） | `pytest-usage.txt`、`pytest-cache.txt`（docs.pytest.org） | 本批的索引同是「不入库的跨会话缓存」，但它存的是断言名到单元的映射（本仓的断言名是运行时拼的，静态认不出） | 一致的做法（缓存放在工作目录下的忽略路径）。差别在新鲜度：pytest 的缓存没有指纹、本批的索引带源文件指纹、过期即拒 |
| Jest：`--testNamePattern=<regex>`、`--listTests`、`--collectTests`（「…it can be used to count tests without executing them…」） | `jest-cli.txt`（jestjs.io/docs/cli） | `--list` 对应 `--listTests`；但本仓列断言名要索引，不是不执行就能收集 | 形似。推断：Jest 的标题是静态字面量，所以能不执行就收集 |

## 六、门与审查链

（收口时成文。）

## 七、后续账

（收口时成文；已知要记的：长链四个场景按需再拆——`shell-return` 最先；变异仪器（`fm_apply.py` 一族）下一批起改用 `--only-file` 并带同筛选的未变异基线；隔离自检的墙钟读数与要不要并进某个门。）
