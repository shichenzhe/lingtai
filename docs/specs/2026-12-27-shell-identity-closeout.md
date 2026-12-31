# 批 N 三十四级（交接清单里的批 A）：外壳身份面收口——网络恢复也探身份面、建文档时探不出结论的文档之后探出结论就补、鉴权被关掉之后整页重载、换人 / 语言重载给草稿让路 + 夹具与变异表的小账

> 来源：批 N 三十三级规格 §七「剩下的怎么排」里的批 A「外壳身份面收口」；条目各自出自更早几批的 §七——批 N 三十二级 §七-9 / -10、批 N 三十一级 §七-2 / -5 / -8 / -10 / -11、批 N 三十三级 §七-3 / -4。开工前复核过：都还开着（2026-12-27，`main` `d295395e` 上逐条对码）。
> 状态：已收口（2026-12-27 开工、同日收口；直接在 main 上做——按仓库主人 2026-12-26 的指示不开分支、没有合并、不停在合并确认点；基线 main `d295395e`，提交链 `3c1daa7b`〔规格〕→ `3e3f9de8`〔T0 + T1〕→ `05e719e4`〔T2 修复回合〕→ 收口一笔〔纯文档〕；任务审查出了一条 Important、在修复回合里修掉——本批不属小批，派了一次合并终审，范围是自上一次终审〔批 N 三十二级〕以来的六笔提交〔批 N 三十三级三笔 + 本批〕，Ruling R-34-13、§六-5；推送不在会话的授权内——规格提交已在远端〔`origin/main` 2026-12-27 13:51:02 被推进到 `3c1daa7b`，不是本会话推的〕、其后三笔未推送）。
> 批次命名：交接清单与上一批规格 §七 里叫「批 A」。本批沿外壳这一串的序号记作**批 N 三十四级**，裁决链前缀取 `R-34-`——`R-A-n` 已被 2026-12-12 之前的奥卡姆「批 A」占用（`docs/archive/` 里 R-A-1…R-A-10），不混用。

## 一、问题与事实

本节是开工前的现状，行号取自基线 main `d295395e`（外壳代码与代码尖端 `2d74a472` 相同——其后只有一笔纯文档）。读数、探针与取页记录在控制目录 `/tmp/lt-n34-ctrl/`（不入库）。

1. **网络恢复只补读角标、不探身份面。** `crates/lingtai-server/static/js/common.js:741`：`addEventListener("online", () => { if (document.visibilityState === "visible") setTimeout(() => refreshReviewBadge(), 0); });`——只读角标。身份面只在 `shellReturn` 里探（`:735`），而 `shellReturn` 只挂在恢复（`:739`）与切回（`:740`）上。页面主体自己的登记 `refetchOnReturn`（`:155-172`）在三个触发面上是同一口径：恢复 `attempt(false)`（`:169`）、切回与网络恢复 `soft()`（`:170-171`）。外壳这条口径出自批 N 三十一级（Ruling R-31-3 / R-31-7：网络恢复只读角标、不并入 `shellReturn` 的槽），批 N 三十二级 §七-10 记了改法：「`online` 那一支也调 `checkIdentity`（走陈旧度那道门），要补一条『网络恢复也会探身份面』的断言与对应的变异」。
2. **后果落在合盖睡醒的主线上。** 那条线上切回那次探常赶在网络恢复之前失败——页面主体的读就是为这条线才定「失败不记时刻」的（`common.js:181` 的注释原话：「失败不记：失败不让数据变新，紧接着的切回 / 网络恢复照常再试（合盖睡醒：切回那一次常在网络恢复之前失败，网络恢复那一次要补得上）」；soft 票在 `:221-222`）。身份面探失败不算探过（`faceAt` 不记——记在 `unknown` 早退之后，`:717-718`），可紧接着的网络恢复不探身份面；之后只剩 30 秒轮询（`:538`，只读角标）。开了盖不再切回的话，换了人 / 权限面变了的页面一直停在旧身份，直到手动刷新或点链接。
3. **建文档时探不出结论的文档之后永不探身份面。** `checkIdentity` 第一行 `if (face === "unknown") return;`（`:713`）。`face` 只在建文档分流的 `then` 里写一次（`:695`），之后不改。建文档时档案读答 5xx 或抛出（瞬断）→ 结论 `unknown`：侧栏全显（`trimMenuForRole` 只在 `is_super` 是布尔时才裁，`:691`）、「个人设置」入口不摘（只在 `off` 摘，`:692-693`）——之后每次回到本页都早退。批 N 三十二级 §七-9 的原话：「修要先定『建文档时探不出结论、之后探出了』该不该补裁剪 / 补档案」。
4. **鉴权被关掉之后开着的页面不重载。** `if (now !== "on") return;`（`:719`）——建文档时 `on`、之后探到 `off` 不动。这是批 N 三十一级 Ruling R-31-1 的已知代价（原话：「有登录身份变成信任态（`on` → `off`）同样不重载：鉴权开关是部署级变更，下一次整页加载自然对上。代价：鉴权被关掉之后，开着的页面还带着旧的裁剪与「个人设置」入口，直到刷新」）；那一批 §七-2 的改法「要做得给外壳的裁剪 / 摘入口写逆操作（接回节点）」。逆操作不好写：`trimMenuForRole`（`:592-606`）把管理入口从 DOM 摘掉、把 `MENU` 里的行 `splice` 掉、再摘掉管理组的标注——原行与位置都没留；`hideProfileEntry`（`:626-630`）同款。
5. **换人 / 语言重载不给草稿让路。** `location.reload()` 在 `common.js` 里恰两处（`:721`：换了人 / 权限面变了 / 信任态变成有登录身份；`:726`：语言在别处切过），都直接调。页面主体的 soft 票遇草稿让路（`:221-222` 的 `!hasDraft()`；草稿登记 `:191-203`——只认用户事件〔`isTrusted`〕、只认还连在文档里的 `#page-body` 控件）。批 N 二十八级的让路只盖页面主体的重画；外壳的重载把整份文档连同草稿一起丢。批 N 三十一级 §七-5 的原话：「按现在的裁定这是设计（侧栏按旧身份裁过、摘掉的节点接不回来）；要做得先有第 2 条的逆操作。」
6. **页面模块手里的身份结论是定死的。** `selfFace`（`:687-698`）是一次性 Promise，建文档时那一次探的结论定死：`profile.js:27` 每次 `reload()` 都 `await selfFace`（`gone` → 跳登录页；`off` → 只画说明；`on` / `unknown` → `load` 走 `api()`），`handoffs.js:121` 读 `app.selfFace`。只在外壳里补裁剪 / 补档案，页面主体仍按建文档时那个结论走——`unknown` 的个人设置页在信任态下走 `api()`，401 被分流去 `/login`（该形态下 404）。——**已由批 N 三十五级做掉**（读答 401 先现探身份面：建文档时探不出结论的文档在信任态下，`/app/profile` 主读与交接单页的读按普通失败落地、不去 `/login`；断言 NB-B / NB-C；那一批规格 §六。）
7. **`off` 判定可靠。** `probeSelfFace`（`:615-624`）里 `off` = 档案 401 且 `/api/stats` 2xx。鉴权开着时 `/api/stats` 匿名读是 401——`RequireAuth` 对 `/api` 前缀无凭据一律 401（`crates/lingtai-identity/src/middleware.rs` 段⑧），identity 与 server 两个 crate 里没有把 `/api/stats` 列进公开表的代码（`grep` 核过）。所以会话失效一律探成 `gone`，不会误判成 `off`；`off` 只在鉴权被关掉时出现。
8. **夹具与变异表的小账**（批 N 三十一级 §七-10 / -11、批 N 三十三级 §七-3 / -4）：
   - 断言名「上一次读未到 5 秒」两处（`scripts/ui-verify/suite-pages.cjs:1690`、`:1705`）——批 N 三十二级之后记的是读成的时刻，读失败不记。
   - 夹具的轮询相位面（批 N 三十三级 §七-4、批 N 三十一级 §七-9 的同类）：「外壳·在途时恢复必读照旧另起；……」（`:1787`）里两条 500 读放行之后到第三次读发出之前有一段没有门护着，这一段里若恰落一拍 30 秒轮询，判据假红、不会假绿（那一批探针量过离第一拍还有 23.1 秒，宿主慢到 4.4 倍以上才碰得到）。要从根上去掉，得让夹具里的轮询读可与切回读区分。
   - 七条变异只做了守卫级：SB15–SB19 / SB23 / SB24（批 N 三十一级 §七-8）——都没在浏览器级实跑，判别力是按代码推的。
   - 变异表 SB9 / SB13 两行各漏点一个面（批 N 三十一级 §七-11：换人判定的切回面、去掉槽之后「同一轮里先切回再恢复」那条断言）；同一处的 SB5（陈旧度门的网络恢复面）批 N 三十三级已并进预登记。
   - 「期望不重载」的身份面断言之后没有收敛夹具（批 N 三十一级 §七-10）：`settle()` 只加在「期望重载」的断言之后——变异让某条「不重载」的断言重载了，新文档建文档时档案读仍答 500、`face` 落成 `unknown`，后面断言的身份面探就不发生，归因要多绕一层。
9. **守卫现状**（`crates/lingtai-server/tests/static_ui.rs` 的 `a_shell_refreshes_on_return`，`:3398-3675`）：文件级钉着 online 那一行的整行字面（`:3438`）与 `"let identityInflight = 0;"`（`:3450`）；`identity` 切片（`"const checkIdentity = () => {"` 起）钉着 `if (face === "unknown") return;\n` 与 `if (now !== "on") return;\n` 两条整行、「行尾 `return;` 恰三条依次如此」、「`return` 词元恰四个」、「同一个人的判定整行相等」、`location.reload()` 恰 1 且紧跟比较行；`shell_return` 切片钉着语言那一行的字面；`common.js` 级 `location.reload()` 恰 2。本批这几处都动，钉随动。
10. **文档现状。** `docs/api.zh-CN.md:632`（同 `docs/api.md:631`）写「外壳在恢复与切回两个触发面上还跟上三样（网络恢复只补读角标）：身份面（恢复必探——建文档时探不出结论的文档除外……）」；`docs/api.zh-CN.md:399`「外壳在回到本页时再探一次」；`docs/architecture.zh-CN.md:1557`（让路条目：「bfcache 恢复必验那一条路不受影响」）与 `:1558`（已知边界：① 鉴权被关掉之后不重载；② 会话失效后只剩轮询的页面；末句「换人 / 切了语言之后的整页重载不让……草稿」）；`docs/architecture.md:1642`；`docs/testing.zh-CN.md:1019`。收口时随动。

## 二、设计

### 1. 网络恢复那一路：角标与身份面同一道门

把「软的那一路」抽成一个函数，切回与网络恢复共用：

```js
  // 软的那一路（切回 / 网络恢复）：角标与身份面都按陈旧度读，读在途时不另起（必读必探不在这里）
  const shellSoft = () => {
    refreshReviewBadge();
    if (Date.now() - faceAt >= STALE_MS && identityInflight === 0) checkIdentity(false);
  };
```

- `shellReturn` 的定时器回调改成：`if (forced) { refreshReviewBadge(true); checkIdentity(true); } else shellSoft();`。恢复必读必探那一次不看门（行为不变）；软的那一次先过 `refreshReviewBadge` 自己的门（可见、在途、陈旧度），再过身份面的门（陈旧度、在途）。
- online 处理器：`addEventListener("online", () => { if (document.visibilityState === "visible") setTimeout(shellSoft, 0); });`——仍排到下一个任务（基线就是；Ruling R-31-3）；**不并入 `shellReturn` 的槽**（Ruling R-31-3：切回与网络恢复各自是一拍，同一轮里先切回再网络恢复时第二拍由在途门挡）。
- `refreshReviewBadge` 的函数体、`badgeAt` / `badgeInflight`、`STALE_MS` 一字不动。

### 2. 身份面的判定：去掉「建文档时探不出结论就不探」，补上 `off`

```js
  const checkIdentity = (forced) => {
    const built = face;
    identityInflight += 1;
    probeSelfFace().then(({ face: now, profile: p }) => {
      if (now === "unknown") return;
      faceAt = Date.now();
      if (now === "off" && built !== "off") { reloadShell(forced); return; }
      if (now !== "on") return;
      if (built === "on" && p?.username === profile?.username && p?.is_super === profile?.is_super) { profile = p; return; }
      reloadShell(forced);
    }).catch(() => { /* 静默：下一次回到本页再探 */ }).finally(() => { identityInflight -= 1; });
  };
```

判定矩阵（行 = 建文档时的结论 `built`，列 = 回到本页时探到的 `now`）：

| built \ now | `on` 同一个人 | `on` 换了人 / 权限面变了 | `off` | `gone` | `unknown` |
|---|---|---|---|---|---|
| `on` | 只换档案，不动 | 整页重载 | **整页重载（本批新）** | 不动 | 不动、不记时刻 |
| `off` | 整页重载（既有） | 整页重载 | 不动 | 不动 | 不动、不记时刻 |
| `unknown` | **整页重载（本批新）** | **整页重载（本批新）** | **整页重载（本批新）** | 不动 | 不动、不记时刻 |
| `gone` | 整页重载（既有） | 整页重载 | **整页重载（本批新）** | 不动 | 不动、不记时刻 |

- `faceAt` 仍记在 `unknown` 早退之后（`off` / `gone` 都算探成——批 N 三十二级 Ruling R-32-2 不变）。〔批 N 三十五级回标：`off` / `gone` 都算探成的判定不变；盖它的那条浏览器级断言（批 N 三十三级补的「探出 gone 算探成」）已随角标读回到 `api()` 撤掉——会话失效时切回那一拍现在就把页面带到登录页，没有可观察的行为面，字面仍由守卫钉着（那一批 Ruling R-35-9）。〕
- `face` 仍只在建文档时写一次：让路（§3）期间文档停在建文档时那个身份形态下，下一次回到本页再比。
- `gone` 一律不动：会话失效由页面自己的读分流到登录页（批 N 三十一级 Ruling R-31-2 不变）；只剩轮询的页面是批 B 的条目。〔批 N 三十五级回标：只剩轮询的页面那一件已由那一批做掉——角标那条读回到 `api()`，会话失效时任一经 `api()` 的读答 401 都去登录页、一次离开只去一次（那一批 Ruling R-35-1）；「由页面自己的读分流」自此不限于页面的读。〕

### 3. 让路：外壳发起的整页重载都从 `reloadShell` 走

```js
  const reloadShell = (forced) => {
    if (!forced && (hasDraft() || document.querySelector("dialog[open]"))) return false;
    location.reload();
    return true;
  };
```

- 语言那一行改成 `if (lang() !== builtLang && reloadShell(force)) return;`——让路时不 `return`，往下照做主题重套与两条读；不让路才整页重载。
- 身份面那两处 `location.reload()` 换成 `reloadShell(forced)`。
- `checkIdentity` 的调用点两处：`shellSoft` 里 `checkIdentity(false)`（软的那一路，让路生效），`shellReturn` 的定时器回调里 `checkIdentity(true)`（恢复必探，不让路）。
- 让路的判据两类：页面主体里用户改过的控件（`hasDraft()`——与页面主体的 soft 票同款）与**开着的 `<dialog>`**（`document.querySelector("dialog[open]")`——表单 / 确认 / 密钥模态与命令面板；它们挂在 body 下、不在页面主体里，`hasDraft()` 不认）。〔订正（修复回合）：原先只认页面主体里的草稿——注释里「与页面主体的 soft 票同款」的理由对整页重载只成立一半：soft 票的重画碰不到模态框，重载碰得到，而各页面的建单 / 编辑表单都经 `modalForm` 开在 `<dialog>` 里（模态都由 `modalShell` 建、挂在 body 下）。判据取「有开着的 `<dialog>`」而不取「里面有输入」：模态框里的输入没有登记机制（`drafts` 只登记 `#page-body` 里的控件），确认框与命令面板开着时重载同样把用户正在做的事丢掉——开着就是在进行中；写法与审核页 / 记忆详情页判「弹窗开着」的同一款。〕

### 4. 守卫（只动钉法，行为由页面套件验）

- 文件级：online 那一行换成新字面；`"const checkIdentity = (forced) => {"`。
- `identity` 切片（头换成 `"const checkIdentity = (forced) => {"`）：去掉 `if (face === "unknown") return;\n` 这一条钉；加 `if (now === "off" && built !== "off") { reloadShell(forced); return; }` 整行去空白相等；`location.reload()` 恰 0、`reloadShell(forced);` 恰 2 且独占一行恰一处；「行尾 `return;`」由三条变两条（`if (now === "unknown") return;`、`if (now !== "on") return;`）；「`return` 词元恰四个」的组成变（多出 `off` 支那一行末尾的一个）；邻接钉由「记时刻那一行 + 比较行」扩成四行连钉（`unknown` 早退 → `faceAt = Date.now();` → `off` 支 → `if (now !== "on") return;` → 比较行开头），另钉 `faceAt = Date.now();` 在切片里只记一处；「同一个人的判定整行相等」不变；重载结构钉改成「比较行之后是独占一行的 `reloadShell(forced);`、再下一行 `}).catch(`」。
- 新切片 `reloadShell`（`"const reloadShell = (forced) => {"` 到 `"\n  };\n"`）：`if (!forced && (hasDraft() || document.querySelector("dialog[open]"))) return false;`、`location.reload();`、`return true;` 三处各一条钉——切片含这一整行字面〔订正（修复回合）：让路那一行随判据变了，钉随动；订正（收口；合并终审 Minor-7）：原写「整行去空白相等恰一次」，守卫落的是 `contains`——严在缩进也算进去、松在只要求出现〕；另加 `return` 词元恰 2（同一行重复会红）。
- 新切片 `shellSoft`（`"const shellSoft = () => {"` 到 `"\n  };\n"`）：`refreshReviewBadge();` 恰一次、带陈旧度与在途两个子句的判定行整行去空白相等、`checkIdentity(false);` 恰一次。
- `shell_return` 切片：语言那一行换新字面；`location.reload()` 恰 0；`if (forced) { refreshReviewBadge(true); checkIdentity(true); } else shellSoft();` 在切片里出现——连同语言那一行、主题重套那一行、`returnForce` 的置位与清位、定时器的起头两行与里面的三行，共 9 段字面各一条 `contains` 钉〔订正（收口；合并终审 Minor-7）：原写这一行「整行去空白相等恰一次」〕（定时器回调里必探那一次带 `true`、软的那一路走 `shellSoft`）。online 处理器里的 `setTimeout(shellSoft, 0)` 钉在文件级的 online 整行里。建文档那一次的 `refreshReviewBadge(true);` 与恢复必读那一次是同一字面，改钉在 `startReviewBadge` 切片里。
- `common.js` 级 `location.reload()` 恰 1（只在 `reloadShell` 里）、`reloadShell(` 恰 3（语言 / 信任态 / 换了人；定义处写的是 `reloadShell = (`）。
- rustdoc：断言条数与规格指针随动，仍 ≤ 3 行。

### 5. 套件（「外壳·」一段，二十五条 → 三十四条）

夹具：
- **轮询读可与切回读区分**：外壳段的主文档上 `addInitScript` 包一层 `window.setInterval`——30 秒那一拍的回调执行期间置一个闭包里的标志；再包 `fetch`，标志置位期间发起的 `/api/stats` 读带一个标记头 `x-ui-poll: 1`。替身 `reply` 把带标记头的读单独计进 `bag.polls`、不计进 `bag.reads`——数角标读的断言（含两条相位面断言）取数不用改，轮询落进窗口时读数不再被它顶高；轮询那一拍的读照常应答（不关轮询、不改它的应答）。「会话失效时角标读不另起导航」的详情里带上 `polls`，读数里见得到那一拍。
- **D 组的容错夹具**：`afterProbe(n0)`（等这一探落定、再留 400 毫秒给可能的重载、再等已发起的重载落定〔修复回合加的：400 毫秒的余量不解决根因——宿主慢时重载起得晚，紧随的读页面仍会撞上导航〕）与页面读数容错（`evaluate` 失败回 `null`）——修前与变异体下重载照发，紧跟着的 `evaluate` 会撞上导航把套件整个中止（修前红第一遍就中止在读数 185 / 191；与批 N 三十一级 SB26 同款）。判据红在读数上，不红在中止上。
- `settle()`（`:1658`）补在身份面组每条「期望不重载」的断言之后。
- 断言名两处改准：「上一次读未到 5 秒」→「上一次读成未到 5 秒」。
- D1 的提交那一次读从按下回车之前的读数往后数（修复回合改的：变异体下上一步已经重载过时，新文档建文档那一次读也在计数里，从 1 起数会恒真）。

新断言九条（断言名以套件里的为准；**粗体 = 修前红**；D4 是修复回合加的）：

- **A1**「外壳·网络恢复也探身份面：上一次探成已过 5 秒，网络恢复时再探一次（同一个人、不重载）；紧接着未到 5 秒再来一次网络恢复不另探」——主文档。
- **A2**「外壳·切回那次探不出结论，紧接着的网络恢复会再探一次、换了人就整页重载（合盖睡醒）」——切回答 500（不算探过）→ 网络恢复再探 → 换了人 → 重载。
- **C1**「外壳·鉴权被关掉之后：回到本页探到信任态就整页重载，新文档摘掉『个人设置』入口；信任态再变成有登录身份，同样重载、入口回来」。
- **B1**「外壳·建文档时探不出结论的文档：回到本页时也探；仍探不出结论就照旧不动；之后探到有登录身份就整页重载，新文档按新身份裁掉管理入口」——另一份文档（建文档时档案答 500）。
- **B2**「外壳·建文档时探不出结论的文档：之后探到信任态就整页重载，新文档摘掉『个人设置』入口」——又一份文档。
- **D1**「外壳·换人重载给草稿让路：检索页的查询框里打着字时切回——身份面照探、不重载，打进去的字还在、侧栏还是旧身份的；提交之后再切回，换了人照样整页重载」。
- D2「外壳·恢复必核、不让路：查询框里打着字时恢复，换了人照样整页重载」——修前也绿，牙靠变异。
- **D3**「外壳·语言重载给草稿让路：查询框里打着字时在别处切过语言，切回不重载、文档还是旧语言；主题与角标照旧跟上；提交之后再切回，照旧整页重载、新文档按新语言建」。
- **D4**「外壳·开着模态框时重载让路：表单模态里打着字时切回——身份面照探、不重载，模态框还开着、打进去的字还在、侧栏还是旧身份的；关掉模态框之后再切回，换了人照样整页重载」——与 D1–D3 同一份文档；模态框经产品的 `modalForm` 开（页面主体里没有草稿）。修复回合加的，修前红（让路的判据原先只认页面主体里的控件）。
- 「外壳·在途不另探」加一步网络恢复、改名「外壳·在途不另探：身份面那次探未落定时，紧随其后的切回与网络恢复都不另起；它落定之后同一个人、不重载」——修前也绿，牙靠变异。

## 三、边界与裁定

- **Ruling R-34-1（网络恢复那一路也探身份面，同一道门）**——理由：同一个「回到本页」的三个触发面在页面主体上本来就是同一口径（`refetchOnReturn`），外壳只有身份面在网络恢复上缺一拍；合盖睡醒的主线上那一拍正是补得上的一拍（§一-2）。批 N 三十一级 Ruling R-31-7 不探的理由是「网络恢复说明刚断过网，身份与文档设置没理由在这期间变；切回与恢复已经盖住」——盖不住的是切回那一探失败之后没有下一拍（§一-2），而页面数据在那一拍已经重验了，身份面不跟上则侧栏与页面主体对的是两个时刻。不并入 `shellReturn` 的槽（沿 Ruling R-31-3）：切回与网络恢复各是一拍，第二拍由在途门挡。代价若错：网络恢复时多一次身份面探（两条请求）；在线状态抖动时会多探几次——有陈旧度与在途两道门，量与角标读同款。
- **Ruling R-34-2（建文档时探不出结论、之后探出确定形态 = 整页重载补，不就地补）**——理由：页面模块手里的 `selfFace` 是一次性 Promise（§一-6），就地只补外壳，页面主体仍按 `unknown` 走；重载之后新文档建文档时那一套分流自己把裁剪与档案补齐，与「换了人只能整页重载」同一个理由，不动页面模块的接口。代价：建文档时探不出结论的文档，回到本页探出结论时重载一次。重载之后新文档建文档时探成功，就不再有这一步；只有新文档建文档时又探不出、回到本页又探成才会再来一次——要每一轮都是「建文档那一探失败、回到本页那一探成功」才会连着发生，没有见过这种形态（推断）。
- **Ruling R-34-3（探到 `off` 而建文档时不是 `off` → 整页重载；不写逆操作）**——理由：与 R-34-2 同理，而且 `trimMenuForRole` / `hideProfileEntry` 把 `MENU` 的行删掉了（§一-4），逆操作要另留原行与位置；重载是唯一不动外壳数据结构的修法。`off` 判定可靠（§一-7），不会因为会话失效误重载。批 N 三十一级不重载的理由是「鉴权开关是部署级变更，下一次整页加载自然对上」——那一次整页加载要等用户自己刷新或点链接，开着的页面在回到本页时不主动对上；与网络恢复那一拍是同一个缺口（Ruling R-34-1）。代价：鉴权被关掉之后，开着的每个页面在下一次回到本页时各重载一次（页面里有草稿的让路，Ruling R-34-4）。代价若错：反向（普通用户 → 信任态）本就要重载，这里只是把两个方向补齐。
- **Ruling R-34-4（让路的语义）**——四条：
  1. **只让「重载」让路**：软的那一路（切回 / 网络恢复）探到身份形态变了或语言变了，而页面主体里有草稿或开着 `<dialog>`（Ruling R-34-12），就不重载——整份文档停在离开前那一帧：外壳不换档案、不重裁剪、不换语言（不重载就补不回来，见 Ruling R-34-2 / -3）。角标与主题照旧跟上（它们不重载就能改）。下一次回到本页再核；草稿随页面主体重画换掉、模态框关掉之后的那一次才重载。`faceAt` 照记（这一探是探成了），所以 5 秒内的下一次切回不再探——被挡的那一次不补（沿 Ruling R-33-2）。
  2. **恢复必探那一次不让路**：与页面主体「恢复必验那一条路不受影响」同款（批 N 二十八级）——恢复出来的那一帧可能已旧。
  3. **语言那一支让路时往下照做**：主题重套与两条读不依赖语言。
  4. **静默**：不提示（沿批 N 二十八级规格 §三 第 4 条「已知边界：让路是静默的」）。
  - 代价：让路期间文档按建文档时的身份形态运行。写动作照发——浏览器带的是当前 cookie，请求以新身份发出，界面显示的还是旧身份下的数据与入口；这个窗口在基线里也有（换了人之后、切回之前整段时间都是），本批只是把「切回之后」的那一段也留到草稿没了为止。另两条代价〔收口时补（合并终审 Minor-5 / Minor-6）〕：恢复必探那一路不让路——bfcache 恢复出来时开着模态框、恰好换了人，那一次强制重载把模态框连同里面的输入一起丢掉，是唯一还会丢模态框里输入的「回到本页」路径（§七-3）；让路的判据不认在途的写动作——写发出时确认框已关、按钮点击不是草稿，整页重载会打断在途的写（多数已到服务端生效、响应丢了；基线同样，§七-5）。代价若错：丢了草稿比晚一点重载更糟——重载可以推迟到下一次回到本页，丢掉的输入找不回来。
- **Ruling R-34-5（`gone` 一律不动）**——沿批 N 三十一级 Ruling R-31-1：会话失效由页面自己的读分流到登录页，外壳再起一次导航只会抢在它前面。建文档时探到 `gone` 的文档之后探到 `on` / `off` 重载——`on` 是既有行为，`off` 是 Ruling R-34-3 的自然结果（`built !== "off"`）。只剩轮询的页面是批 B 的条目。〔订正（批 N 三十五级收口；那一批 Ruling R-35-1）：本条的理由——会话失效由页面自己的读分流到登录页、外壳再起一次导航只会抢在它前面——在去登录收成 `api.js` 的单点（判重、一次离开只导航一次）之后不成立：角标那条读回到 `api()`，会话失效时任一经 `api()` 的读答 401 都去登录页、只去一次；只剩轮询的页面那一件同批做掉。本条的取舍自此是历史，读数是当时尖端上的事实、不回改。〕
- **Ruling R-34-6（`face` 仍只在建文档时写）**——让路期间文档停在建文档时的身份形态下（`profile` 也不换：换人那一支不落档案），下一次回到本页拿建文档时的结论再比。同一个人只换档案那一支不变。
- **Ruling R-34-7（轮询区分夹具的做法）**——包 `setInterval` 与 `fetch`：轮询那一拍发起的 `/api/stats` 读带标记头，替身单独计数（`bag.polls`）、不进 `bag.reads`，断言的取数不用改；不改产品的轮询、不给夹具加关闭轮询的开关（那会使相位面永远测不到）。只装在外壳段的主文档上。
- **Ruling R-34-8（断言改名与预登记）**——断言名改了的，预登记里按「新名 ↔ 旧名」映射钉命中数（沿 Ruling R-33-8）。
- **Ruling R-34-9（旧变异的重跑范围）**——守卫级：旧 47 条整份 + 本批新配，都重跑。浏览器级：落点在本批动过的几处（`checkIdentity` 及其调用处、`shellReturn`、online 处理器）里的旧变异全部重跑——批 N 三十一级浏览器级跑过的 SB3 / SB6 / SB7 / SB8 / SB9 / SB10 / SB11 / SB12 / SB13 / SB14 / SB21 / SB25 / SB28，批 N 三十二级跑过的 SC2 / SC3 / SC4 / SC7，批 N 三十三级跑过的 SD2 / SD4 / SD6（共二十条）；六条升级（SB15–SB19 / SB23——批 N 三十一级只做了守卫级；SB24 不升级，理由见 §四-2）。等价变异不重复（SB27 与 SB25 是同一个变异体；SD8 与 SD2 同款、SD9 的 `throw` 形态与 SC6 同款——后三条只做守卫级）。落点与行为都不变的只跑守卫级：`refreshReviewBadge` 的函数体、门与缺省旗（SB5 / SB20 / SB22、SC1、SD1 / SD3 / SD5 / SD7），两个事件监听的登记行（SB1 / SB2 / SB4），以及本来就只做守卫级的 SC5 / SC6 / SC8–SC10。更早几批落在页面主体（`load` / `refetchOnReturn`）里的那六条（FA1 / FA6 / M1 / VC4 / VC6 / VA12）本批没动它们的落点，不重跑。预期红集在预登记里沿夹具时间线逐条推、先于实跑落盘；推的时候按「变异改的路径」把套件里数同一条路径（`/api/me/profile`、`/api/stats`）的断言全找出来过一遍，不限于「外壳·」一段（批 N 三十二级 §七-1）。
- **Ruling R-34-10（本批属小批，不派整分支终审）**——按 Ruling R-33-10 的四处判据：① 改动落在 `lingtai-server` 的一个面（Web UI 外壳），不动 store 契约 / 迁移 / types / 工具链 / 鉴权 / 写面 / REST 路由 / MCP schema；② 相对上一批是增量，没有新的跨模块接口（`reloadShell` / `shellSoft` 是 `init` 里的局部函数；`selfFace` 与页面模块的接口不变）；③ 看任务审查；④ 看两套变异与门。攒批计数由 1 变 2；其间任务审查出了 Important 及以上、或某道门判决不过，这一批照常派。〔订正（收口；合并终审 Minor-9）：这是开工时的判定。任务审查出了 Important——按末句由 Ruling R-34-13 改判：本批派了合并终审，攒批计数清零。〕
- **Ruling R-34-12（让路的判据另认开着的 `<dialog>`；修复回合）**——任务审查指出 `hasDraft()` 只认 `#page-body` 里的控件，模态框挂在 body 下：换人 / 语言重载会把模态框连同里面的输入一起丢掉（建单表单九个字段、四个必填长文本都在模态框里）。让路条件改成 `!forced && (hasDraft() || document.querySelector("dialog[open]"))`；理由与取舍见 §二-3。恢复必探那一次仍不让路（Ruling R-34-4 第 2 条不变）；「恢复那一路也让路要不要做」记 §七。补断言 D4 与变异 SE12 / SE13。代价：确认框 / 命令面板开着时换了人不重载，到关掉之后的那一次回到本页才重载（同让路的既有代价）。
- **Ruling R-34-13（任务审查的处置与本批的终审；修复回合）**——任务审查的判词是规格符合性 APPROVE、代码质量 APPROVE，附一条 Important 待处置（Critical 0、Important 1、Minor 10）。Important 在本批修掉（T2 修复回合一笔：产品 + 守卫 + 套件 + 本节的订正）。Minor 十条的去处：两条落在预登记上——走订正件（预登记里写了不会红的断言的两处；SB19 的红集写偏——实读证实）；六处顺手做掉——`afterProbe` 等已发起的重载落定、注释三句改准、D1 的提交读数取基线、两条结构钉各配一条只做守卫级的变异、SE11 的描述改准（都在 T2 里），判决器的中止条款不再参与判决；另两条（建文档那一探还在途的窗口、轮询相位面的另一半）与守卫里四行连钉带缩进那一句记 §七。本批因此不属小批（Ruling R-33-10 判据 ③ 不成立），按它的节奏派一次合并终审，范围是自上一次终审（批 N 三十二级）以来的全部提交——批 N 三十三级三笔 + 本批；攒批计数清零。
- **Ruling R-34-11 / R-34-14 / R-34-15 / R-34-16（验证与审查链进行中另立的四条过程裁定）**——带入的变异表物化、修复之后浏览器级整批重跑与预登记三层、订正件二、合并终审十二条 Minor 的处置；全账在 §六-6。
- **流程**沿 Ruling R-30-3 / R-31-9 / R-32-5 / R-33-5：规格一笔 → T0 + T1 一笔（修前红读数在未提交的中间状态上取，文件副本留控制目录；main 上每笔提交保持绿）→ 分级门 ∥ 任务审查（一环，自含审查包）→ 守卫级变异 → 浏览器级变异 → 浏览器级全套 → 收口〔订正（收口）：实际多两环——任务审查出了 Important，多一个修复回合（T2）与修复之后的整批重跑（Ruling R-34-14）；终审照常派了一次合并终审（Ruling R-34-13）〕。直接在 main 上做是按仓库主人 2026-12-26 / 12-27 的话做的（交接清单第三节）；「不派整分支终审」只对小批成立，本批不属小批。「文书减量」没有做。

## 四、验证计划

### 1. T0 + T1（一笔提交）

- **T0**：`suite-pages.cjs`「外壳·」一段——轮询区分夹具、`settle()` 补齐、断言名两处改准、「在途不另探」加一步网络恢复并改名、新断言八条；`static_ui.rs` 守卫重钉。
- **T1**：`common.js`——`reloadShell`、`checkIdentity(forced)`、`shellSoft`、`shellReturn` 的回调与语言那一行、online 处理器、两段注释。
- **修前红**：守卫先改、产品未改时单跑，预期红在新钉上；套件修前红预期恰 A1、A2、B1、B2、C1、D1、D3 七条红。修后守卫 58 passed，页面套件 dev 形态全绿。〔订正（T0 落地后、T1 提交前）：总条数原按「『外壳·』二十五条 → 三十三条」写成 433，漏了新开的三个页面对象（B1 / B2 / D1 各一份文档）各带一条收尾检查——是 438。实读记在 §六。〕
- **T2（修复回合；一笔提交，随带规格订正）**：`common.js`——让路条件加「开着 `<dialog>`」、注释改准；`static_ui.rs`——让路那一行的整行钉随动、rustdoc 的条数与说法随动；`suite-pages.cjs`——新断言 D4、`afterProbe` 等已发起的重载落定、D1 的提交读数取基线。修前红：守卫红在让路行的新钉上；套件修前红预期恰 D4 一条。修后守卫 58 passed，页面套件 dev 形态 439 / 439。

### 2. 变异（浏览器级；dev 形态页面套件；预登记先于实跑落盘）

本批新配七条，对着 T1 之后的源码（「不认陈旧度」「不认在途」这两个走样不另配——旧变异 SB8 / SD2 的锚点重配之后落在 `shellSoft` 里，重跑它们就盖住了网络恢复那一路）：

| 编号 | 落点 | 变异 | 预期红（来源断言） |
|---|---|---|---|
| SE1 | online 处理器 | 不探身份面（换回基线那一行 `setTimeout(() => refreshReviewBadge(), 0)`） | A1、A2 |
| SE2 | `checkIdentity` | 插回 `if (face === "unknown") return;` | B1、B2 |
| SE3 | `checkIdentity` | `off` 支不重载（删掉那一行） | B2、C1 |
| SE4 | `checkIdentity` | `off` 支只在建文档时是 `on` 才重载（`built !== "off"` → `built === "on"`） | B2 |
| SE5 | `reloadShell` | 去掉让路（删 `if (!forced && hasDraft()) return false;`） | D1、D3 |
| SE6 | `reloadShell` | 让路认必探（`!forced && hasDraft()` → `hasDraft()`） | D2 |
| SE7 | `shellReturn` | 语言让路之后不往下做（`if (lang() !== builtLang) { reloadShell(force); return; }`） | D3 |
| SE12 | `reloadShell` | 让路不认开着的模态框（`hasDraft() || document.querySelector("dialog[open]")` → `hasDraft()`；= 修复之前的判据） | D4 |
| SE13 | `reloadShell` | 让路只认开着的模态框（→ 只有 `document.querySelector("dialog[open]")`） | D1、D3 |

只做守卫级的八条：SE8–SE11（与 SB22 / SE6 / SE7 / SE5 的行为面等价——分别为：软的那一路的角标读带必读旗、必探不带旗、reloadShell 不回报、软的那一路的身份面探带必探旗）；SE14 / SE15（修复回合加的——换了人那一处的重载之前另起一行 / 之后多一行，行为等价〔订正（收口；合并终审 Minor-1 / Minor-11）：SE14 另起的那一行原写作多一行 `profile = p;`——先红在文件级「`profile = p;` 恰一次」的钉上、走不到要证明的那条，那个写法还让让路路径上先落了新档案；改换成 `void 0;` 之后守卫级整份重取，§六-3〕；「重载紧跟在那一行之后」「重载之后就是 `.catch`」两条结构钉此前 58 条里没有一条能走到，各配一条证明有牙）。
〔订正（修复回合）：修复改了让路那一行、加了断言 D4——按「修复波次改了实现就在新尖端整批重跑」，浏览器级 35 组（上表 9 + 升级 6 + 重跑 20）在修复之后的尖端上整批重跑；SE5 / SE6 的锚点随让路行再重配；预登记 = 原预登记 + 订正件（SB19 / SC4 / SD6 三组各去掉一条不会红的，SB19 另补上漏推的一条）+ 增量（D4 落在 SE5 / SB21 / SB23 / SC4 的红集里；SE12 / SE13 新配）。修复之前那一轮（`3e3f9de8`）跑了 23 组就停下来落修复，读数留档不计入最终判决。〕
重跑的旧变异二十条（定义与各自的表相同、锚点按 T1 之后的源码重配）：SB3（online 处理器）；SB6 / SB7 / SB13 / SB14 / SB21 / SB25（`shellReturn`；SB27 与 SB25 是同一个变异体，不重复）；SB8 / SB9 / SB10 / SB11 / SB12 / SB28（`checkIdentity` 及其调用处）；SC2 / SC3 / SC4 / SC7、SD2 / SD4 / SD6（`checkIdentity` 里的时刻、探与在途计数）。

六条升级到浏览器级实跑（批 N 三十一级只做了守卫级的那七条里，SB24 不升级——理由见表末），落点与预期要点如下，定义与批 N 三十一级的表相同、锚点按 T1 之后的源码重配：

| 编号 | 变异（批 N 三十一级的定义） | 新行为下的预期（要点；精确红集在预登记） |
|---|---|---|
| SB15 | 建文档的结论不记（建文档分流里的 `face = got;` 删掉，`face` 恒 `unknown`） | 基线里它让回到本页永不探身份面（早退）；本批删了早退，它变成「每次探成都重载」——凡期望不重载的恢复、过了 5 秒的切回与网络恢复都红 |
| SB16 | 建文档的档案不记（建文档分流里的 `profile = p;` 删掉） | 有登录身份的文档每次探到 `on` 都重载（同一个人的判定恒假）——「同一个人、不重载」类断言红 |
| SB17 | 角标不记读成的时刻（`badgeAt = Date.now();` 删掉） | 陈旧度门永远放行——「上一次读成未到 5 秒不读 / 不另读」两条红 |
| SB18 | 建文档时的语言写死（`const builtLang = "zh";`） | 语言核对失效——红的是「切回时语言在别处切过」那一条〔订正（收口；任务审查 Minor-2、合并终审 Minor-8）：原写「恢复时 / 切回时两条与 D3 的后半」——恢复时那条照旧重载（cookie 已设成 `en`），不红；其后夹具 `settle()` 与下一条的恢复在变异体之下起一次意外的重载、套件中止，D3 排在后面、跑不到〕 |
| SB19 | 身份面的起读时刻不取建文档时刻（`let faceAt = 0;`） | 文档建起 5 秒内的软触发也探——靠真时间不拨时钟的「切回未到 5 秒不探」那一半红 |
| SB23 | 身份面的重载改成条件换行包花括号（`if (built !== "on") { location.reload(); }`） | 有登录身份的文档换了人 / 权限面变了就不重载——「换了人」四条与 A2、D1、D2 红 |

SB24（角标读自己的可见门删掉）**不升级、不实跑**：合成夹具 `reshow` 对 `document.visibilityState` 的覆盖只包住派发那一下（`suite-pages.cjs:454-458`，派完即删），而外壳的两条读排到下一个任务——回调执行时页面又是可见的。这条变异在浏览器级没有能杀它的断言（批 N 三十一级的推断，本批读码核实）；要测得给夹具加「持续的 hidden」手法，记进 §七。

重跑的旧变异与六条升级的精确红集在预登记里推（Ruling R-34-9），实跑之后逐条对照、判决器出判决书；规格 §六 记结果表。

### 3. 守卫变异（只跑 `a_shell_refreshes_on_return`）

旧 47 条整份重跑（钉法变了的条目按新源码重配锚点），加本批新配十五条 SE1–SE15（变异表见控制目录 `fm_apply.t2.py`，共 62 条〔订正（收口）：原写「预期见 `sm_judge.t2.py` 的表」——判决器里没有表〕）。预期只有「须红」一条。

### 4. 分级门与浏览器级全套

- 分级门：`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test -p lingtai-server --all-targets`——预期 58 个测试目标、776 passed / 0 failed / 0 ignored（条数不变：守卫是既有函数，套件断言不在这里计数）。
- 浏览器级全套：`scripts/ui-verify.sh --form both --build`——预期 1377 / 1377（页面套件两种形态各 439 = 上一批 427 + 新断言九条 + 收尾检查三条，OAuth 各 59，控制台各 190，沙箱自检 1；上一批实读 1353 / 1353）。
- 全量 `scripts/test-all.sh`：批内不跑——本批只动 `static/` 与守卫 / 套件，`docs/testing.md` §3.7 触发行里「每次」那一列不触发（验收分级，仓库主人 2026-12-22 指示）；「按需」那一列的「要推送的尖端」那一行推送前要补一次——上一次全量取自 `2d74a472`，其后本批两笔改了产品代码〔订正（收口；合并终审 Minor-2）：原写「按 §3.7 不触发」，只对批内成立〕。

## 五、对比业界成熟做法

产品事实取自一手出处（取页记录 `/tmp/lt-n34-ctrl/benchmarks.md`，2026-12-27 取页；引文经取页工具转录，逐字以页面原件为准）。

| # | 产品做法 | 本仓现状（基线） | 差距 | 修正 |
|---|---|---|---|---|
| 1 | TanStack Query v5 `useQuery` 的 `refetchOnReconnect`：「Defaults to true … If set to true, the query will refetch on reconnect if the data is stale.」——网络恢复是缺省的重验触发面 | 外壳的身份面只在恢复与切回两个触发面上探，网络恢复只读角标（§一-1） | 同一份外壳在三个触发面上口径不一，页面主体的 `refetchOnReturn` 早已三个触发面同一口径 | 网络恢复那一路走 `shellSoft`：角标与身份面同一道门（§二-1） |
| 2 | 同一份文档的 `refetchOnWindowFocus`：「Defaults to true … the query will refetch on window focus if the data is stale.」——切回与网络恢复两个触发面同一道陈旧度门；`refetch` 的 `cancelRefetch`：「When set to false, no refetch will be made if there is already a request running.」——在途时有不去重的选项 | 本仓外壳两条读的在途门是批 N 三十三级加的 | 没有差距；本批只把网络恢复那一路也接进这道门 | 不动 |
| 3 | MDN `Window: beforeunload event`：草稿保护的主流是浏览器原生的离开确认框——「The main use case for this event is to trigger a browser-generated confirmation dialog that asks users to confirm if they _really_ want to leave the page … This is intended to help prevent loss of unsaved data.」同页：「Require sticky activation for the dialog to be displayed.」「The `beforeunload` event is not reliably fired, especially on mobile platforms.」 | 页面主体的 soft 票遇草稿让路（批 N 二十八级）；外壳的重载不让路（§一-5） | 外壳自己发起的重载会丢草稿，而页面主体同样情形下是让路的 | 让路（`reloadShell`）；判据另认开着的 `<dialog>`——模态框挂在 body 下，页面主体的 soft 票碰不到它、整页重载碰得到（任务审查之后补的，Ruling R-34-12）。不取对话框：① 页面模块没有登记 `beforeunload` 的先例，加它要逐页面登记与撤销——跨二十一个页面模块的面，不属小批；② 移动端不可靠（上引）；③ 本仓让路的口径是静默（批 N 二十八级 §三-4）。记进 §七（要不要在让路时提示） |
| 4 | 账号切换之后界面怎么跟上：没取到一手出处（Firebase 那页取页失败，见取页记录第 3 条）——不引 | 换了人整页重载 | — | — |

## 六、门与审查链

（收口 2026-12-27；直接在 main 上做：基线 `d295395e` → 提交链 `3c1daa7b`〔规格〕→ `3e3f9de8`〔T0 + T1〕→ `05e719e4`〔T2 修复回合〕→ 收口一笔〔纯文档〕。读数在控制目录 `/tmp/lt-n34-ctrl/`，不入库；各道的仪器脚本随审查包留档。**最终判决口径的读数——分级门、守卫级变异、浏览器级变异与全套——都取自 `05e719e4`**（Ruling R-34-14）；`3e3f9de8` 上的读数留档、不计入最终判决，本节照记。合并终审一次，范围是自上一次终审以来的两批六笔（Ruling R-34-13），本节第 5 小节。）

### 1. 修前红与修后绿

- **T0 + T1 的守卫**（钉改了、`common.js` 未改）：57 passed / 1 failed（`14:14:30–14:14:33`），红在「网络恢复走软的那一路（角标与身份面同一道门），可见才读」（`crates/lingtai-server/tests/static_ui.rs:3474:9`）——online 处理器那一行的文件级钉，正是 §四-1 预期的位置。产品改动之后 58 passed / 0 failed（`14:14:43–14:14:47`）。守卫落盘之后单文件的格式检查报过 2 处 diff（`rustfmt-guard-pre.out`），提交前修掉——分级门的 fmt 段 rc=0（本节第 2 小节）。
- **T0 + T1 的页面套件**（源码树形态，dev）修前红两遍——套件改了、`common.js` 与守卫没改：
  - **第一遍中止**：185 / 191（`14:02:49–14:06:04`）。中止之前已出五条新断言的红（详情与第二遍逐字相同）；中止在 D 组第一条——基线下切回即重载，紧跟着读页面的 `evaluate` 撞上导航，harness 记一条「脚本执行未抛异常」红、其后的断言不再执行（详情 `Execution context was destroyed, most likely because of a navigation`）。这遍暴露的是夹具缺口（与批 N 三十一级 SB26 同款）；处置是 §二-5 的 D 组容错夹具（`afterProbe` 与页面读数容错）——判据红在读数上、不红在中止上。读数 `ui-prefix-red.out.r1-aborted-at-draft`。
  - **第二遍** 431 / 438（`14:09:09–14:14:03`，294 秒）——恰七条红，与 §四-1 的预期逐条相同；逐条的详情与含义：
    - 「外壳·网络恢复也探身份面：上一次探成已过 5 秒，网络恢复时再探一次（同一个人、不重载）；紧接着未到 5 秒再来一次网络恢复不另探」：`{"probed":false,"kept":true,"fresh":-1,"reads":0}`——网络恢复时没有探身份面（`probed:false`、身份面读数 0）；
    - 「外壳·切回那次探不出结论，紧接着的网络恢复会再探一次、换了人就整页重载（合盖睡醒）」：`{"failedProbe":true,"reloaded":false,"reads":1}`——切回那次探失败，紧接着的网络恢复没有再探，换了人也没重载；
    - 「外壳·鉴权被关掉之后：回到本页探到信任态就整页重载，新文档摘掉「个人设置」入口；信任态再变成有登录身份，同样重载、入口回来」：`{"reOff":false,"entryOff":true,"reOn":false,"entryOn":true,"reads":2}`——探到信任态不重载、「个人设置」入口还在；再变成有登录身份也不重载（文档停在建文档时那个有登录身份的结论上）；
    - 「外壳·建文档时探不出结论的文档：回到本页时也探；仍探不出结论就照旧不动；之后探到有登录身份就整页重载，新文档按新身份裁掉管理入口」：`{"ready":true,"adminBuilt":true,"entryBuilt":true,"probed":false,"kept":true,"admin":true,"reloaded":false,"adminAfter":true,"reads":1}`——建文档时探不出结论的文档，回到本页不探（只有建文档那一次读）；
    - 「外壳·建文档时探不出结论的文档：之后探到信任态就整页重载，新文档摘掉「个人设置」入口」：`{"ready":true,"entryBuilt":true,"reloaded":false,"entry":true,"reads":1}`——同上，之后探到信任态也不重载；
    - 「外壳·换人重载给草稿让路：检索页的查询框里打着字时切回——身份面照探、不重载，打进去的字还在、侧栏还是旧身份的；提交之后再切回，换了人照样整页重载」：`{"ready":true,"probed":true,"settled":true,"kept":false,"draft":"列表页","admin":false,"submitted":true,"reloaded":true,"adminAfter":false,"reads":4}`——切回时换了人就重载，草稿丢了。详情逐格读（读数位置：T2 尖端的套件 `suite-pages.cjs:2228`–`2242`；T0 套件这一段与它逐字相同）：`kept:false`——「没重载」的标记随文档走；查询框里是 URL 上带的那句 `q`；两处 `admin` 为假是对的读数——重载出来的文档建在换成的那个非超管身份上，管理入口裁掉。读数 4 与推演一致（检索页建文档 1 + 切回那一探 1 + 重载出来的新文档建文档 1 + 提交之后切回那一探 1）。**`reloaded:true` 这一格与推演不符、来源没有解释清**：按代码推，重载出来的文档建在换过的人身上，提交之后再切回是同一个人、不该重载。控制器收口前给过一条推断——提交那一下走了原生表单提交、多出的一次整页导航被读成了重载；合并终审论证它不成立（Minor-3）：那样会多出一份新文档，读数是 5 而不是 4，`reloaded` 也是 false。旁证两条：同一遍读数里 D3 的后半（语言重载出来的新文档上提交、再切回）读的是 `reloaded:false`；修复之后走同一条重载路径的读数——T2 修前红、修复之后那一轮里 D1 详情 `kept:false` 的 2 组（本节第 3 小节）——也都是 `reloaded:false`。修前那一次的 `true` 是孤立读数，记 §七；
    - 「外壳·语言重载给草稿让路：查询框里打着字时在别处切过语言，切回不重载、文档还是旧语言；主题与角标照旧跟上；提交之后再切回，照旧整页重载、新文档按新语言建」：`{"settled":true,"kept":false,"lang":"en","theme":"dark","badge":{"text":"7","hidden":false},"draft":"列表页","submitted":true,"reloaded":false,"langAfter":"en"}`——切回时语言在别处切过就重载，草稿丢了。

  另两条修前也绿——牙靠变异（§四-2）：「外壳·恢复必核、不让路：查询框里打着字时恢复，换了人照样整页重载」`{"reloaded":true,"draft":"列表页","reads":2}`、「外壳·在途不另探：身份面那次探未落定时，紧随其后的切回与网络恢复都不另起；它落定之后同一个人、不重载」`{"held":true,"extra":0,"reads":1,"kept":true}`。
- **T0 + T1 的修后**：第一遍 434 / 438（`14:14:56–14:19:02`）——4 条红都是新写断言的手写期望错（控制器的，不是产品的）：B1 后半忘把档案替身改回 200，第三次探仍探不出结论、不重载（`{"ready":true,"adminBuilt":true,"entryBuilt":true,"probed":true,"kept":true,"admin":true,"reloaded":false,"adminAfter":true,"reads":3}`），连带新文档建文档时那一次 500 被收尾检查记下（`http 500 /api/me/profile`）；B2、D1 的读数期望各少算一次（漏了建文档那一次探——实得 3 与 4，写成 2 与 3；详情是实读值，两遍相同：`{"ready":true,"entryBuilt":true,"reloaded":true,"entry":false,"reads":3}`、`{"ready":true,"probed":true,"settled":true,"kept":true,"draft":"没提交的草稿词","admin":true,"submitted":true,"reloaded":true,"adminAfter":false,"reads":4}`）。订正之后第二遍 438 / 438（`14:19:39–14:23:33`，234 秒；提交之前的 T1 状态）——「外壳·」一段 33 条全绿，逐条详情：
  - 「外壳·网络恢复也探身份面：上一次探成已过 5 秒，网络恢复时再探一次（同一个人、不重载）；紧接着未到 5 秒再来一次网络恢复不另探」`{"probed":true,"kept":true,"fresh":0,"reads":1}`；「外壳·切回那次探不出结论，紧接着的网络恢复会再探一次、换了人就整页重载（合盖睡醒）」`{"failedProbe":true,"reloaded":true,"reads":3}`；
  - 「外壳·鉴权被关掉之后：回到本页探到信任态就整页重载，新文档摘掉「个人设置」入口；信任态再变成有登录身份，同样重载、入口回来」`{"reOff":true,"entryOff":false,"reOn":true,"entryOn":true,"reads":4}`；
  - 「外壳·建文档时探不出结论的文档：回到本页时也探；仍探不出结论就照旧不动；之后探到有登录身份就整页重载，新文档按新身份裁掉管理入口」`{"ready":true,"adminBuilt":true,"entryBuilt":true,"probed":true,"kept":true,"admin":true,"reloaded":true,"adminAfter":false,"reads":4}`；「外壳·建文档时探不出结论的文档：之后探到信任态就整页重载，新文档摘掉「个人设置」入口」`{"ready":true,"entryBuilt":true,"reloaded":true,"entry":false,"reads":3}`；
  - 「外壳·换人重载给草稿让路：检索页的查询框里打着字时切回——身份面照探、不重载，打进去的字还在、侧栏还是旧身份的；提交之后再切回，换了人照样整页重载」`{"ready":true,"probed":true,"settled":true,"kept":true,"draft":"没提交的草稿词","admin":true,"submitted":true,"reloaded":true,"adminAfter":false,"reads":4}`；「外壳·恢复必核、不让路：查询框里打着字时恢复，换了人照样整页重载」`{"reloaded":true,"draft":"没提交的草稿词","reads":2}`；「外壳·语言重载给草稿让路：查询框里打着字时在别处切过语言，切回不重载、文档还是旧语言；主题与角标照旧跟上；提交之后再切回，照旧整页重载、新文档按新语言建」`{"settled":true,"kept":true,"lang":"zh","theme":"dark","badge":{"text":"7","hidden":false},"draft":"第三份没提交的草稿","submitted":true,"reloaded":true,"langAfter":"en"}`；
  - 「外壳·在途不另探：身份面那次探未落定时，紧随其后的切回与网络恢复都不另起；它落定之后同一个人、不重载」`{"held":true,"extra":0,"reads":1,"kept":true}`。

  新开的三个页面对象各带一条收尾检查（`shell-unknown-built` / `shell-unknown-trust` / `shell-draft-yield`），5 条「控制台无报错 / 无 4xx-5xx」都过。「外壳·会话失效时角标读不另起导航：读答 401，文档还是原来那一份（页面的读自己会分流到登录页）」的详情 `{"got401":true,"reads":1,"kept":true,"path":"/app/memories","polls":0}`——`polls` 为 0（这份文档存在期间没碰上 30 秒那一拍）；修前红那两遍里是 1（那一拍落进了窗口：带标记头的读单独计进 `polls`、没顶高 `reads`，断言照绿——`{"got401":true,"reads":1,"kept":true,"path":"/app/memories","polls":1}`）。轮询区分夹具（Ruling R-34-7）的读数证据就是这几遍。
- **T2 修复回合的修前红与修后绿**（任务审查 Important-1 的修复；套件与守卫先落、`common.js` 未改）：
  - 守卫只跑 `a_shell_refreshes_on_return`：0 passed / 1 failed（`16:20:35–16:20:45`），红在让路那一行的钉上（钉法是切片含这一整行字面；`static_ui.rs:3578:9`；消息「reloadShell 缺 "if (!forced && (hasDraft() || document.querySelector(\"dialog[open]\"))) return false;\n"」）。产品落了之后守卫整份 58 passed / 0 failed（`16:25:19–16:25:23`）。
  - 页面套件修前红 438 / 439（`16:20:52–16:24:59`）——恰一条，不中止：「外壳·开着模态框时重载让路：表单模态里打着字时切回——身份面照探、不重载，模态框还开着、打进去的字还在、侧栏还是旧身份的；关掉模态框之后再切回，换了人照样整页重载」`{"opened":true,"probed":true,"settled":true,"kept":false,"value":null,"admin":false,"closed":true,"reloaded":false,"adminAfter":false,"reads":3}`——模态框里打着字时切回，只认 `#page-body` 里的草稿的判据没让路，整页重载把模态框连同里面的输入一起丢掉（`kept:false`、`value:null`；`admin:false` 同上——重载出来的文档建在换成的非超管身份上；之后关掉模态框再切回是同一个人、不重载，`reloaded:false`，读数 3 与推演一致：切回那一探 1 + 重载出来的新文档建文档 1 + 关掉之后再切回那一探 1）。
  - 修后 439 / 439（`16:25:23–16:29:22`，239 秒）——D4 的详情 `{"opened":true,"probed":true,"settled":true,"kept":true,"value":"模态框里的草稿","admin":true,"closed":true,"reloaded":true,"adminAfter":false,"reads":3}`，每一格与推演一致；「外壳·」34 条、收尾检查「控制台无报错 / 无 4xx-5xx（shell-…）」5 条（D4 没有新开页面对象）。
- **提交尖端上的基线绿读数**（两轮浏览器级变异各自的对照）：`3e3f9de8` 上 438 / 438（`14:33:21–14:37:19`，238 秒）；`05e719e4` 上 439 / 439（`16:33:46–16:37:45`，239 秒）。

### 2. 分级门与全量门

两个尖端各取一遍（提交之后，`chain-a` 的 gate 段——守卫级那一段之后；每遍 fmt → clippy → `cargo test -p lingtai-server --all-targets`）：

| 尖端 | fmt | clippy | `cargo test -p lingtai-server --all-targets` |
|---|---|---|---|
| `3e3f9de8`（T0 + T1 之后） | rc=0（`14:30:03–14:30:04`） | rc=0（`14:30:04–14:30:12`） | rc=0：58 个测试目标 776 passed / 0 failed / 0 ignored（`14:30:12–14:33:21`） |
| `05e719e4`（T2 之后；最终口径） | rc=0（`16:30:28–16:30:29`） | rc=0（`16:30:29–16:30:38`） | rc=0：58 个测试目标 776 passed / 0 failed / 0 ignored（`16:30:38–16:33:46`） |

与 §四-4 的预期一致（58 个目标、776 passed——条数不变：守卫是既有函数，套件断言不在这里计数）。**全量门**（`scripts/test-all.sh` 四段）批内没有跑：本批两笔产品提交只动 `static/` 与守卫 / 套件，`docs/testing.md` §3.7 触发行里「每次」那一列不触发（全量是跨 crate 改动的门）；「按需」那一列的「要推送的尖端」那一行批内不到期、**推送前欠一次**——上一次全量取自 `2d74a472`，其后本批两笔改了产品代码（合并终审 Minor-2，记 §七）。验收分级，仓库主人 2026-12-22 指示。下一次全量的预期仍是 2600 / 107（批 N 三十三级在代码尖端上补跑的那一次——107 个测试目标 2600 passed / 0 failed——之后，分级门的条数没有变），在推送尖端上跑。

### 3. 变异核验

**守卫级**（`a_shell_refreshes_on_return`；每个尖端各取整份，成文用修复之后的那一遍——那个尖端取了两遍，见下）——变异落在 `common.js` 上、守卫是运行时读源码，不用重编译；每遍先跑一遍基线（不变异）作对照。

- **修复之前那一遍**在 `3e3f9de8` 上（`14:29:54–14:30:03`；二进制 `static_ui-5823bd746d87c46d`，修改时刻 `2026-12-27 14:14:45`）：基线 58 passed；58 条（带入 47 条〔SB1–SB28、SC1–SC10、SD1–SD9〕+ 新配 SE1–SE11 共 11 条）**整份 killed 58 / 0**（判决书 `sm-verdict-3e3f9de8.md`；读数留档在 `sm@3e3f9de8/`，不计入最终判决）。
- **修复之后取了两遍**，都在 `05e719e4` 上（测试二进制同名 `static_ui-5823bd746d87c46d`，不是同一份文件——第一遍用的那份修改时刻是 `2026-12-27 16:25:21`（T2 修后绿那一遍编的）；第一遍之后、浏览器级各段起跑之前，分级门的 `cargo test --all-targets` 把它重编了一次（文件名不变、修改时刻成了 `2026-12-27 16:30:43`），重取用的是重编之后的。两遍之间守卫的源码没动，两遍的基线都是 58 passed、62 条的红位与消息除 SE14 外逐条相同——两份二进制在守卫上等价的旁证；批 N 三十二级教训 ④ 的情形）。第一遍 `16:30:19–16:30:28` 整份 killed 62 / 0，合并终审指出两处表项的问题（Minor-1 / Minor-11）：SE14 另起的那一行恰好是 `profile = p;`，先红在文件级「`profile = p;` 恰一次」的钉上（`static_ui.rs:3474:9`），没走到它要证明的「重载紧跟比较行」那条结构钉；SB15 的描述还是上一批的说法。订正表项（`se14_fix.py`；订正之前的表留档为 `fm_apply.t2.py.before-final-review`，第一遍的读数与判决书留档在 `sm@05e719e4-r1/`）之后 **62 条整份重取**——基线 58 passed；62 条（带入 47 条 + 新配 SE1–SE15 共 15 条）**整份 killed 62 / 0**（`19:08:25–19:08:36`；判决书 `sm-verdict-05e719e4.md`，成文用）。每条红在针对它的那处钉上，红位共 17 处：

| 编号 | 变异 | 红在 | 断言消息首行 |
|---|---|---|---|
| SB1 | 恢复那张票不认 persisted（首次加载的 pageshow 也算回到本页） | `static_ui.rs:3474:9` | assertion `left == right` failed: 恢复只认带 persisted 的 pageshow，必读必探（字面标记：改写时同步这里） |
| SB2 | 不登记 visibilitychange | `static_ui.rs:3474:9` | assertion `left == right` failed: 切回只认变可见，按陈旧度（字面标记：改写时同步这里） |
| SB3 | 不登记 online（网络恢复那一路整个不跑） | `static_ui.rs:3474:9` | assertion `left == right` failed: 网络恢复走软的那一路（角标与身份面同一道门），可见才读（字面标记：改写时同步这里） |
| SB4 | visibilitychange 去掉「变可见」的门 | `static_ui.rs:3474:9` | assertion `left == right` failed: 切回只认变可见，按陈旧度（字面标记：改写时同步这里） |
| SB5 | 角标去掉陈旧度 | `static_ui.rs:3474:9` | assertion `left == right` failed: 角标的陈旧度与在途门：只有必读那一次不看（在途时来的切回 / 网络恢复 / 轮询不另起）（字面标记：改写时同步这里） |
| SB6 | 去掉语言核对 | `static_ui.rs:3541:9` | shellReturn 缺 "if (lang() !== builtLang && reloadShell(force)) return;\n"（字面标记：改写时同步这里） |
| SB7 | 去掉主题重套 | `static_ui.rs:3541:9` | shellReturn 缺 "applyTheme(localStorage.getItem(THEME_KEY) ?? \"auto\");\n"（字面标记：改写时同步这里） |
| SB8 | 身份面去掉陈旧度（软的那一路不认距上一次探成多久） | `static_ui.rs:3562:5` | assertion `left == right` failed: 软的那一路：身份面过陈旧度与在途两道门才探、不带必探旗（字面标记：改写时同步这里） |
| SB9 | 不比 username | `static_ui.rs:3665:5` | assertion `left == right` failed: 同一个人的判定整行相等（字面标记：改写时同步这里） |
| SB10 | 不比 is_super | `static_ui.rs:3665:5` | assertion `left == right` failed: 同一个人的判定整行相等（字面标记：改写时同步这里） |
| SB11 | 只有建文档时是 on 才重载 | `static_ui.rs:3684:5` | assertion `left == right` failed: 换了人那一处的重载独占一行、前面不带条件 |
| SB12 | 不是 on 就走 → 只有信任态才走：探出 gone 也重载 | `static_ui.rs:3597:9` | checkIdentity 缺 "if (now !== \"on\") return;\n"（字面标记：改写时同步这里） |
| SB13 | 两条读不排到下一个任务 | `static_ui.rs:3541:9` | shellReturn 缺 "if (returnTimer === null) {\n"（字面标记：改写时同步这里） |
| SB14 | 同一轮里接连到的两个触发不并成一次 | `static_ui.rs:3541:9` | shellReturn 缺 "if (returnTimer === null) {\n"（字面标记：改写时同步这里） |
| SB15 | 建文档的结论不记下来（face 恒为 unknown；本批删了早退之后——每次探成都重载） | `static_ui.rs:3474:9` | assertion `left == right` failed: 建文档那次探到的结论记下来（回到本页时拿它比）（字面标记：改写时同步这里） |
| SB16 | 建文档的档案不记下来（之后每次探到 on 都重载） | `static_ui.rs:3474:9` | assertion `left == right` failed: 建文档那次的档案记下来（回到本页时拿它比）（字面标记：改写时同步这里） |
| SB17 | 角标不记起读时刻（陈旧度失效，每次切回都读） | `static_ui.rs:3474:9` | assertion `left == right` failed: 角标读成才记下时刻（记在哪一步之后另钉）（字面标记：改写时同步这里） |
| SB18 | 建文档时的语言写死（语言核对失效） | `static_ui.rs:3474:9` | assertion `left == right` failed: 建文档时的语言取自 cookie（字面标记：改写时同步这里） |
| SB19 | 身份面的起读时刻不取建文档时刻 | `static_ui.rs:3474:9` | assertion `left == right` failed: 建文档时身份面的结论与起读时刻（不钉行尾——那一行后面带一句注释）（字面标记：改写时同步这里） |
| SB20 | 角标那条读改回 api()（401 时外壳也起一次导航） | `static_ui.rs:3498:9` | refreshReviewBadge 缺 "fetch(\"/api/stats\", { credentials: \"same-origin\" });\n"（字面标记：改写时同步这里） |
| SB21 | forced 旗的复位删掉（恢复轮之后每一次切回都按必读必探走） | `static_ui.rs:3541:9` | shellReturn 缺 "returnForce = false;\n"（字面标记：改写时同步这里） |
| SB22 | 必读旗的缺省改成 true（网络恢复那一次不再走陈旧度） | `static_ui.rs:3474:9` | assertion `left == right` failed: 角标的必读旗缺省为假：软的那一路不传参，靠陈旧度那道门（字面标记：改写时同步这里） |
| SB23 | 换了人那一处的重载改成条件换行包花括号（只有建文档时不是 on 才重载） | `static_ui.rs:3674:5` | assertion `left == right` failed: checkIdentity 里不直接调整页重载——两处都经 reloadShell（草稿让路只此一处） |
| SB24 | 角标读自己的可见门删掉（只做守卫级；合成的 hidden 维持不到定时器回调） | `static_ui.rs:3498:9` | refreshReviewBadge 缺 "if (document.visibilityState !== \"visible\") return;\n"（字面标记：改写时同步这里） |
| SB25 | 恢复那一支不必读不必探（pageshow 也走软的那一路） | `static_ui.rs:3474:9` | assertion `left == right` failed: 恢复只认带 persisted 的 pageshow，必读必探（字面标记：改写时同步这里） |
| SB26 | 同一个人也重载（「同一个人只换档案」的判定恒假） | `static_ui.rs:3419:52` | 身份面的时刻：应有 "      faceAt = Date.now();\n      if (now === \"off\" && built !== \"off\") { reloadShell(forced); return; }\n      if (now !== \"on\") ret |
| SB27 | 恢复那一支不必读不必探（SB25 的重议；变异体相同） | `static_ui.rs:3474:9` | assertion `left == right` failed: 恢复只认带 persisted 的 pageshow，必读必探（字面标记：改写时同步这里） |
| SB28 | 同一个人的判定多比一项显示名（显示名变了也整页重载；SB26 的重议——窄变异） | `static_ui.rs:3665:5` | assertion `left == right` failed: 同一个人的判定整行相等（字面标记：改写时同步这里） |
| SC1 | 角标的起读时刻挪回 fetch 之前（= 基线的行为） | `static_ui.rs:3421:13` | 角标的时刻："badgeAt = Date.now();\n" 应排在前面几段之后 |
| SC2 | 身份面的起读时刻挪回 probeSelfFace() 之前（= 批 N 三十二级之前的行为） | `static_ui.rs:3419:52` | 身份面的时刻：应有 "      faceAt = Date.now();\n      if (now === \"off\" && built !== \"off\") { reloadShell(forced); return; }\n      if (now !== \"on\") ret |
| SC3 | 探不出结论也记起读时刻（去掉 unknown 那一行早退） | `static_ui.rs:3419:52` | 身份面的时刻：应有 "if (now === \"unknown\") return;\n" |
| SC4 | 再探换成不探的替身（回到本页永不探、永远「同一个人」） | `static_ui.rs:3597:9` | checkIdentity 缺 "probeSelfFace().then(({ face: now, profile: p }) => {\n"（字面标记：改写时同步这里） |
| SC5 | 建文档的结论写死（登录用户每次回到本页都重载；宽变异——只做守卫级） | `static_ui.rs:3597:9` | checkIdentity 缺 "const built = face;\n"（字面标记：改写时同步这里） |
| SC6 | 另起一行早退（建文档时不是 on 就走；行为与 SB11 等价——只做守卫级） | `static_ui.rs:3419:52` | 身份面的时刻：应有 "      faceAt = Date.now();\n      if (now === \"off\" && built !== \"off\") { reloadShell(forced); return; }\n      if (now !== \"on\") ret |
| SC7 | 起读时刻只在 on 时记（探出 off / gone 不记） | `static_ui.rs:3419:52` | 身份面的时刻：应有 "      faceAt = Date.now();\n      if (now === \"off\" && built !== \"off\") { reloadShell(forced); return; }\n      if (now !== \"on\") ret |
| SC8 | 另起一行早退、不带分号（ASI）——只做守卫级 | `static_ui.rs:3419:52` | 身份面的时刻：应有 "      faceAt = Date.now();\n      if (now === \"off\" && built !== \"off\") { reloadShell(forced); return; }\n      if (now !== \"on\") ret |
| SC9 | 另起一行早退、行尾带注释——只做守卫级 | `static_ui.rs:3419:52` | 身份面的时刻：应有 "      faceAt = Date.now();\n      if (now === \"off\" && built !== \"off\") { reloadShell(forced); return; }\n      if (now !== \"on\") ret |
| SC10 | 另起一行早退、写成单行块——只做守卫级 | `static_ui.rs:3419:52` | 身份面的时刻：应有 "      faceAt = Date.now();\n      if (now === \"off\" && built !== \"off\") { reloadShell(forced); return; }\n      if (now !== \"on\") ret |
| SD1 | 角标去掉在途门（门行回到基线） | `static_ui.rs:3474:9` | assertion `left == right` failed: 角标的陈旧度与在途门：只有必读那一次不看（在途时来的切回 / 网络恢复 / 轮询不另起）（字面标记：改写时同步这里） |
| SD2 | 身份面去掉在途门（软的那一路探在途时也另起） | `static_ui.rs:3562:5` | assertion `left == right` failed: 软的那一路：身份面过陈旧度与在途两道门才探、不带必探旗（字面标记：改写时同步这里） |
| SD3 | 角标的在途门不认必读（必读那一次也被在途挡掉） | `static_ui.rs:3474:9` | assertion `left == right` failed: 角标的陈旧度与在途门：只有必读那一次不看（在途时来的切回 / 网络恢复 / 轮询不另起）（字面标记：改写时同步这里） |
| SD4 | 身份面的在途门不认必探（必探那一次也被在途挡掉） | `static_ui.rs:3541:9` | shellReturn 缺 "if (forced) { refreshReviewBadge(true); checkIdentity(true); } else shellSoft();\n"（字面标记：改写时同步这里） |
| SD5 | 角标失败不清位（去掉 finally，清位挪到读成那一行旁） | `static_ui.rs:3474:9` | assertion `left == right` failed: 角标读成才记下时刻（记在哪一步之后另钉）（字面标记：改写时同步这里） |
| SD6 | 身份面失败不清位（去掉 .finally，清位挪到「探不出结论」早退之后——答 500 / 网络错那条路不清） | `static_ui.rs:3624:5` | checkIdentity 的在途计数挂在链尾的 finally 上（字面标记：改写时同步这里） |
| SD7 | 角标的置位删掉（在途计数恒为 0；行为与 SD1 等价——只做守卫级） | `static_ui.rs:3419:52` | 角标的在途计数：应有 "badgeInflight += 1;\n" |
| SD8 | 身份面的置位删掉（在途计数恒为 0；行为与 SD2 等价——只做守卫级） | `static_ui.rs:3419:52` | 身份面的在途计数：应有 "identityInflight += 1;\n" |
| SD9 | 比较行之前另起一行 throw（建文档时不是 on 就走；不用 return——只做守卫级；上一批 §七-8） | `static_ui.rs:3419:52` | 身份面的时刻：应有 "      faceAt = Date.now();\n      if (now === \"off\" && built !== \"off\") { reloadShell(forced); return; }\n      if (now !== \"on\") ret |
| SE1 | 网络恢复不探身份面（换回基线那一行：只补读角标） | `static_ui.rs:3474:9` | assertion `left == right` failed: 网络恢复走软的那一路（角标与身份面同一道门），可见才读（字面标记：改写时同步这里） |
| SE2 | 插回「建文档时探不出结论就不探」的早退 | `static_ui.rs:3646:5` | assertion `left == right` failed: checkIdentity 的早退恰两处、依次如此 |
| SE3 | 信任态那一支不重载（探到信任态而建文档时不是信任态也不动） | `static_ui.rs:3603:5` | assertion `left == right` failed: 信任态那一支整行相等（字面标记：改写时同步这里） |
| SE4 | 信任态那一支只在建文档时有登录身份时才重载 | `static_ui.rs:3603:5` | assertion `left == right` failed: 信任态那一支整行相等（字面标记：改写时同步这里） |
| SE5 | 去掉草稿让路（页面主体的草稿与开着的模态框都不认） | `static_ui.rs:3578:9` | reloadShell 缺 "if (!forced && (hasDraft() \|\| document.querySelector(\"dialog[open]\"))) return false;\n"（字面标记：改写时同步这里） |
| SE6 | 让路认必核（恢复必探那一次遇到草稿也让路） | `static_ui.rs:3578:9` | reloadShell 缺 "if (!forced && (hasDraft() \|\| document.querySelector(\"dialog[open]\"))) return false;\n"（字面标记：改写时同步这里） |
| SE7 | 语言让路之后不往下做 | `static_ui.rs:3541:9` | shellReturn 缺 "if (lang() !== builtLang && reloadShell(force)) return;\n"（字面标记：改写时同步这里） |
| SE8 | 软的那一路的角标读带必读旗（行为与 SB22 等价——只做守卫级） | `static_ui.rs:3553:5` | assertion `left == right` failed: 软的那一路：角标这条读不带必读旗（字面标记：改写时同步这里） |
| SE9 | 恢复必探那一次不带必探旗（行为与 SE6 等价——只做守卫级） | `static_ui.rs:3541:9` | shellReturn 缺 "if (forced) { refreshReviewBadge(true); checkIdentity(true); } else shellSoft();\n"（字面标记：改写时同步这里） |
| SE10 | reloadShell 不回报「已发起重载」（语言那一支发起重载之后还往下做——紧接着就是重载，套件测不到；只做守卫级） | `static_ui.rs:3578:9` | reloadShell 缺 "return true;\n"（字面标记：改写时同步这里） |
| SE11 | 软的那一路的身份面探带必探旗（行为面是 SE5 的身份面那一半——只做守卫级） | `static_ui.rs:3562:5` | assertion `left == right` failed: 软的那一路：身份面过陈旧度与在途两道门才探、不带必探旗（字面标记：改写时同步这里） |
| SE12 | 让路不认开着的模态框（只有页面主体里的草稿才让路——修复之前的判据） | `static_ui.rs:3578:9` | reloadShell 缺 "if (!forced && (hasDraft() \|\| document.querySelector(\"dialog[open]\"))) return false;\n"（字面标记：改写时同步这里） |
| SE13 | 让路只认开着的模态框（页面主体里的草稿不认） | `static_ui.rs:3578:9` | reloadShell 缺 "if (!forced && (hasDraft() \|\| document.querySelector(\"dialog[open]\"))) return false;\n"（字面标记：改写时同步这里） |
| SE14 | 换了人那一处的重载之前另起一行（重载不再紧跟「同一个人只换档案」那一行；行为等价——只做守卫级） | `static_ui.rs:3700:5` | assertion `left == right` failed: 重载紧跟在那一行之后、前面不带条件（条件换行包花括号也钉得住） |
| SE15 | 换了人那一处的重载之后多一行（重载之后不再是 .catch；行为等价——只做守卫级） | `static_ui.rs:3705:5` | 重载之后就是 .catch |

- 重取的两遍相比：SE14 的红位换了（第一遍 `static_ui.rs:3474:9`「建文档那次的档案记下来（回到本页时拿它比）」→ 重取之后 `static_ui.rs:3700:5`「重载紧跟在那一行之后、前面不带条件（条件换行包花括号也钉得住）」），SB15 只换了描述，其余 60 条的红位与消息逐条相同。带入的 47 条里随本批改动重配的有 13 条——锚点重配 11 条（SB3 / SB6 / SB8 / SB11 / SB13 / SB14 / SB23 / SC2 / SC7 / SD2 / SD4），只改描述 2 条（SB12、SB15）；修复之前与之后两遍同编号的 58 条红位逐条相同（修复只动了让路那一行，落点在别处的变异红在同一处钉上）。新配十五条里，SE12 / SE13 红在让路那一行的钉上（钉法是切片含这一整行字面；`static_ui.rs:3578:9`、`static_ui.rs:3578:9`）；SE14 / SE15 对着两条结构钉（任务审查 Minor-8 后半：钉了却没牙，各配一条只做守卫级的变异证明有牙）：SE15 在第一遍里就红在「重载之后就是 `.catch`」上（`static_ui.rs:3705:5`）；「重载紧跟比较行」那条在修复之前那一遍与修复之后的第一遍里都没有一条变异走到，SE14 重取之后才红在它上面（`static_ui.rs:3700:5`）。

**浏览器级**（页面套件 dev 形态；每组 = 落变异 → 跑整份页面套件 → 复原；判决规则同批 N 三十三级——红集不少于预登记即 killed，多红逐条归因，中止读数照同一条主规则判、判决书里记中止详情）。修复波次之后在新尖端整批重跑（Ruling R-34-14）——两轮都记，**最终判决取修复之后那一轮**。

*修复之前的那一轮*（`3e3f9de8` 上 23 组 = 新配 7 条〔SE1–SE7〕+ 升级 6 条〔SB15 SB16 SB17 SB18 SB19 SB23〕+ 重跑的前 10 条〔SB3 SB6 SB7 SB8 SB9 SB10 SB11 SB12 SB13 SB14〕（原计划重跑 20 条：后 10 条〔SB21 SB25 SB28 SC2 SC3 SC4 SC7 SD2 SD4 SD6〕没起，停下来落修复，留到修复之后那一轮）。预登记 `fm-prereg-3e3f9de8.json` 落盘 `2026-12-27 14:42:49`，各条都在其后起跑；绿读数 `ui-postfix-pages.out` 438 / 438〔`14:33:21–14:37:19`，238 秒〕；变异的读数 `14:43:26–16:19:47`，每组墙钟 147–285 秒）：

- 段 4 个：new（1 组，14:43:26–14:47:34） / new2（6 组，14:52:12–15:17:13） / up（6 组，15:17:34–15:37:59） / rerun1（10 组，15:38:27–16:19:47）。第一段的段回码是 1——SE1 有效，SE2–SE7 在落变异之前就退了（带入的变异表层层链回到批 N 三十级的控制目录，那个目录当时不在；处置 = 表物化到本批，Ruling R-34-11；SE2–SE7 在 new2 段重跑，工作树始终干净）。
- **原预登记下的判决：killed 20、判决不过 3**（SB19、SB9、SB10）。三组各少红一条——对码归因：两组是预登记多推、一组是实读订正：

  - **SB19**（身份面的起读时刻不取建文档时刻）少红「切回本页时重验：profile——落地未到 5 秒不重验；过了之后切回：主读恰重发一遍、数据没变、页面主体没有重画（没有遮罩、不置 inert、没有横幅）」、多红「外壳·切回时也探身份面：上一次探成未到 5 秒不探；过了之后切回，换了人同样整页重载」：前者所在的个人设置页在自己流程的开头先做过恢复必探，必探把起读时刻刷新成真实时刻，紧随的「落地未到 5 秒不重验」那一步过不了门——变异碰不到它，是预登记多推；后者是建文档后第一次软触发必探（变异之下起读时刻恒是初值）——预登记漏推。实读订正：预期从前者换成后者。
  - **SB9**（同一个人的判定不比用户名）与 **SB10**（不比权限面）各少红「外壳·换人重载给草稿让路：检索页的查询框里打着字时切回——身份面照探、不重载，打进去的字还在、侧栏还是旧身份的；提交之后再切回，换了人照样整页重载」：让路那条的替身同时换了用户名与权限面（换成非超管），不比其中一个时仍判出另一个变了——让路与重载照旧，那条断言在变异体下是绿的（预登记多推）。SB10 另多红「外壳·切回时也探身份面：上一次探成未到 5 秒不探；过了之后切回，换了人同样整页重载」：时序连带——它前面两条期望重载而没重载，各等满 8 秒，时间线被拖过 5 秒，开头那一次切回就探了；不是这条变异直接守的行为，不登进预期。

  另有两组没跑、订正在先（任务审查 Minor-1，推演订正）：SC4（回到本页永不探、恒答有登录身份的替身）的预期里有「外壳·网络恢复也探身份面」——建文档时是信任态的文档探到有登录身份照样重载，那条断言期望的就是重载、不会红；SD6 的预期里有「换人重载给草稿让路」——那份文档在它之前没有探失败过，在途计数没被卡住，切回照探、让路照旧。五组订正都落在订正件 `fm-prereg-fix.json`（先于这两组的实跑落盘）；SC4 / SD6 两组的实读在修复之后那一轮印证（本节下文）。

- **订正版重判：23 killed、判决不过 0**（订正件 `fm-prereg-fix.json`——5 组：SB9、SB10、SB19、SC4、SD6；判决书 `fm-verdict-3e3f9de8.fixed.md`）。红集恰为预登记 18 组；多红 50 条（5 组），逐条归因如下，都与变异的机制相符。

- **SB15**（建文档的结论不记）与 **SB16**（建文档的档案不记）之下多红合计 47 条（两组各 24、23 条，都含一条中止行与一条连带的收尾检查；去掉两条中止行是 45 条）：变异体下有登录身份的文档每次回到本页探成都整页重载，套件里凡「有登录身份的文档恢复 / 切回之后画面不动」的断言都红——带回本页触发而红的两组分别是 22 条与 21 条（SB15 的分类：bfcache 真实往返 3、切回重验走后台 1、后台重验 3、恢复后重验走后台 3、恢复后重验 1、恢复重验走后台 11；SB16 逐条相同、只少一条「恢复重验走后台：会话详情页——主读的数据变了才重取提炼产出（那条读恰多发一次），主卡还在、没有遮罩、没有横幅」，少的那一条为什么没红没有查）；另各有一条收尾检查「控制台无报错/无 4xx-5xx（restore-401）」是连带的（重载之后请求被中断）。两组都是中止读数（91 / 116、92 / 116）：第 104 条「bfcache 真实往返·草稿：个人设置页 → 打字 → 后退 → 前进」的流程里 `fwd1` 等不到、提前结束，第 105 条「bfcache 真实往返·401 帧：清 cookie → 重读答 401 → 登录页 → 后退」的第一步对页面上不存在的筛选表单（`#filter-form`）调 `requestSubmit` 抛 TypeError（套件第 1436 行；详情「TypeError: Cannot read properties of null (reading 'requestSubmit')」），其后 333 条没有执行，收尾段只剩到中止时已开的 11 个页面对象。预登记里另立的「中止条款」这次没用上——判决靠主规则（红集不少于预登记）；条款本身的口子是任务审查 Minor-3（T2 版判决器里已去掉）。
- **SB12**（不是有登录身份就走，改成只有信任态才走——探出会话已失效也重载）之下多红收尾检查「控制台无报错/无 4xx-5xx（list-bfcache）」（详情 `reqfail /app/login net::ERR_ABORTED | http 401 /api/scope-facets | http 401 /api/teams | http 401 /api/projects`）：变异让探出会话已失效也起一次整页重载——重载出来的列表页建文档后页面的三条读答 401（`/api/scope-facets`、`/api/teams`、`/api/projects`），与页面自己分流去登录页的导航撞在一起（前一个被中止）；正是 Ruling R-34-5「会话已失效一律不动」要守的行为，收尾检查是连带的。
- **SB18**（建文档时的语言写死）之下多红一条，就是中止那一行——红集恰为预登记（精确一条）。中止读数 185 / 187：写死之后夹具 `settle()` 的收敛假设（文档建文档时的语言等于 `<html lang>`）在变异体下不成立——第 168 条没重载、`settle()` 把 cookie 设成了 `en`，第 169 条的恢复起了一次意外的整页重载，紧跟的 `theme(sh)` 撞上导航（详情「Execution context was destroyed, most likely because of a navigation」；套件第 2162 行），其后 269 条没有执行、收尾段剩 18 个页面对象。
- **SB10** 之下多红「外壳·切回时也探身份面」：时序连带，见上。

这一轮的读数留档在 `fm@3e3f9de8/`，不计入最终判决——它的作用是修复之前的一遍实读与订正件的来源。

*修复之后的那一轮*（`05e719e4` 上 35 组 = 新配 9 条〔SE1–SE7、SE12 SE13〕+ 升级 6 条〔SB15 SB16 SB17 SB18 SB19 SB23〕+ 重跑 20 条〔SB3 SB6 SB7 SB8 SB9 SB10 SB11 SB12 SB13 SB14 SB21 SB25 SB28 SC2 SC3 SC4 SC7 SD2 SD4 SD6〕；绿读数 `ui-postfix2-pages.out` 439 / 439〔`16:33:46–16:37:45`，239 秒〕；变异的读数 `16:41:22–19:06:31`，每组墙钟 57–378 秒）：

- **预登记三层、先于实跑落盘**：底 = 原预登记（`fm-prereg-3e3f9de8.json`——求出来与落盘件逐字相同）+ 订正件（`fm-prereg-fix.json`，就是上一轮订正的 5 组）+ 增量（修复回合加了断言 D4「外壳·开着模态框时重载让路」、改了让路那一行：D4 落在 SE5 / SB21 / SB23 / SC4 的红集里，新配的 SE12 = D4、SE13 = D1 + D3）——落盘 `fm-prereg-05e719e4.json`，`2026-12-27 16:38:29`，各条变异都在其后起跑；落盘件 35 组合计 116 条，订正件二去掉 2 条之后、判决口径 114 条（落盘件里增量加进来的 7 条 = D4 在 SE5 / SB21 / SB23 / SC4 的红集里各一条、SE12 一条、SE13 两条；落盘件的数据与判决用的预期逐组条数相同，订正去掉的不在、订正与增量加进的都在——逐组对原预登记核过：5 组的订正里 SB9、SB10、SD6 各净减一条，SB19 与 SC4 去掉的那条各由一条新条目补回、净不变；它的 `source` 说明文字是订正件只有 SB19 / SC4 / SD6 三组时写的，之后加进订正件的 SB9、SB10 两组进了数据、那行文字没跟着改——如实记，落盘的预登记件不回改）。
- 段 4 个：t2a（9 组，16:41:22–17:22:27） / t2b（9 组，17:22:45–17:53:49） / t2c（9 组，17:54:12–18:31:57） / t2d（8 组，18:32:57–19:06:31）。
- **订正件二**（`fm-prereg-fix2.json`——1 组：SB21，去掉 2 条；落盘 `2026-12-27 17:22:08`，先于其后的任何重判）。第一段的实读抓出的——归因见下。

SB21（恢复轮之后切回都按必核走、不让路）的实读比预登记少红两条——「外壳·在途不另探」与「外壳·开着模态框时重载让路」。对码归因（订正件二 `fm-prereg-fix2.json`，2026-12-27 17:22:08，先于其后的任何重判；落盘的预登记件不回改）：这条变异删的是 `returnForce` 的复位，只对「恢复过、且之后没重载」的文档上的切回起作用。前一条所在的文档是「外壳·切回时也探身份面」那条重载出来的新文档（T2 尖端的套件 `suite-pages.cjs:1903` 那次重载；上一处 `restore(sh)` 在它之前的第 1884 行）——批 N 三十三级 Ruling R-33-14 是同一个归因，那一批的订正件只管那一批的表，本批的底预登记重推时又把它算了进去（同类的错第二次犯）；后一条所在的文档是「外壳·语言重载给草稿让路」那条的后半步重载出来的新文档（`suite-pages.cjs:2276`），从它到 D4 让路那一步的切回（第 2307 行）之间只有切回、没有恢复——变异碰不到。两条都是预登记多推，不是断言没牙（前一条的牙在别的变异之下，后一条的牙是 SE12）。订正之后预期 6 条，实读恰为预登记。SB21 的读数没有重取：订正只做「去」、读数不改，重取结果必然相同——批 N 三十三级订正之后重取了那一组，两批做法不一致，如实记（Ruling R-34-15）；重判用的是订正之前落盘的那份读数（17:11:08 完成，早于订正件二落盘的 17:22:08；T2 版判决器里有一条时序断言钉这一点）。

- **判决：35 组 killed 35、判决不过 0**（订正二之后的判决器；判决书 `fm-verdict-05e719e4.md`）。红集恰为预登记 29 组；多红 46 条（6 组），逐条归因如下，都与变异的机制相符。

- **SB15**（建文档的结论不记）与 **SB16**（建文档的档案不记）之下多红合计 30 条（两组各 6、24 条，都含一条中止行与一条连带的收尾检查；去掉两条中止行是 28 条）：机制同修复之前那一轮——变异体下有登录身份的文档每次回到本页探成都整页重载，套件里凡「有登录身份的文档恢复 / 切回之后画面不动」的断言都红。带回本页触发而红的两组分别是 4 条与 22 条（SB15 的分类：后台重验 1、恢复后重验走后台 1、恢复重验走后台 2；SB16：bfcache 真实往返 3、切回重验走后台 1、后台重验 3、恢复后重验走后台 3、恢复后重验 1、恢复重验走后台 11）。SB15 这一轮中止得早（见下文「中止读数」），红到的只有个人设置页那一段开头的四条；SB16 与修复之前那一轮的 SB16 相比只多红一条——「恢复重验走后台：会话详情页——主读的数据变了才重取提炼产出（那条读恰多发一次），主卡还在、没有遮罩、没有横幅」；其余逐条相同（对两轮的多红清单逐条比过）。两条收尾检查是中止的连带，归因见「中止读数」一段。
- **SB18**（建文档时的语言写死）之下多红两条，都是中止的连带——「脚本执行未抛异常」那一行与收尾检查「控制台无报错/无 4xx-5xx（shell-return）」；红集恰为预登记（精确一条），中止的来龙去脉见「中止读数」一段。
- **SB12**（不是有登录身份就走，改成只有信任态才走——探出会话已失效也重载）之下多红收尾检查「控制台无报错/无 4xx-5xx（list-bfcache）」：与修复之前那一轮同一条、详情逐字相同（`reqfail /app/login net::ERR_ABORTED | http 401 /api/scope-facets | http 401 /api/teams | http 401 /api/projects`）——变异让探出会话已失效也起一次整页重载，重载出来的列表页建文档后页面的三条读答 401，与页面自己分流去登录页的导航撞在一起（前一个被中止）；正是 Ruling R-34-5「会话已失效一律不动」要守的行为，收尾检查是连带的。
- **SB10**（同一个人的判定不比权限面）之下多红「外壳·切回时也探身份面」：时序连带，同修复之前那一轮——它前面两条期望重载而没重载，各等满 8 秒，时间线被拖过 5 秒，开头那一次切回就探了；不是这条变异直接守的行为。
- **SB25**（恢复那一支不必读不必探——pageshow 也走软的那一路；修复之前那一轮没有起跑，这是它的第一份读数）之下多红 12 条，三种连带——都不是这条变异直接守的行为（恢复必读必探）之外的信号：
  - **直接连带 6 条**——外壳恢复必读 / 必探那一读没了，而这几条的检查项里数着它：「外壳·恢复时再探一次身份面」「外壳·恢复时权限面变了（超管变成普通用户）」「外壳·会话失效时角标读不另起导航」（恢复没读、也就没有 401）「外壳·鉴权被关掉之后」（后半：信任态再变成有登录身份之后的那次恢复不探、不重载、「个人设置」入口不回来），以及两条不带「外壳·」前缀的——统计页的主读与侧栏角标是同一条路径（`/api/stats`）、个人设置页的主读与身份面探是同一条路径（`/api/me/profile`），「恢复重验走后台：统计页——run 列表变了」与「bfcache 真实往返·草稿：个人设置页」都数「主读一条 + 外壳一条」，变异体之下只剩主读那一条（读数里的读数各是 1）。
  - **链式连带 2 条**——前一条在变异体之下该重载而没重载，后一条的起点就不是那份新文档（对码推出来的，读数与之相符）：「外壳·恢复时权限面变回来」的起点仍是超管文档，探到超管是同一个人、不重载（`adminBack:true`、`reloaded:false`）；「外壳·同一轮里先切回再恢复」的起点仍停在「鉴权被关掉之后」那一行该重载而没重载的信任态文档上，这一轮探到有登录身份才重载——角标与身份面各读 2（回到本页 1 + 新文档建文档 1）、文档走掉。
  - **时序连带 4 条**——同 SB10：前面变异体之下该读而没读的几步各等满超时（`moreReads` 4 秒、`until` 8 秒），时间线被拖过 5 秒，紧随的「落地未到 5 秒不读 / 不重验」那一步就读了：「外壳·切回即刷角标」（`fresh:1`）、「外壳·切回时也探身份面」（`freshId:1`）、「切回本页时重验：profile」与「切回本页时重验：stats」（`freshReads:1`；这两条数的路径同样与外壳那两条读重合）。

- **中止读数 3 组**（没跑到末尾；照主规则判，红集不少于预登记即 killed）：

- **SB15** 79 / 86（中止在第 81 条，套件第 723 行）：实体页那一段的开头——那一段的第一步（`openFirst()`：打开实体页、筛选、展开第一行、等详情取回）返回之后，紧接着第一次读页面状态（`entView`）时页面里还没有 `#page-body`（详情「TypeError: Cannot read properties of null (reading 'classList')」）。变异体之下这份文档恰在此刻重载、读数落在还没渲染出来的新文档上——这是推断，读数里只有这一条空引用，`openFirst()` 返回的是哪一种结果读数里也没有。其后 358 条没有执行，收尾段只剩到中止时已开的 5 个页面对象那几条；其中「控制台无报错/无 4xx-5xx（list-load）」红在这份文档挂着的那一次重载上——收尾时服务端已停，重载出来的新文档建文档时的四条读连接被拒（`/api/stats`、`/api/me/profile`、`/api/scope-facets`、`/api/entities`；推断同上）。
- **SB16** 91 / 116（中止在第 105 条，套件第 1436 行）：形态与修复之前那一轮逐项相同——第 104 条「bfcache 真实往返·草稿：个人设置页 → 打字 → 后退 → 前进」的流程里 `fwd1` 等不到、提前结束，第 105 条「bfcache 真实往返·401 帧：清 cookie → 重读答 401 → 登录页 → 后退」的第一步对页面上不存在的筛选表单（`#filter-form`）调 `requestSubmit` 抛 TypeError（详情「TypeError: Cannot read properties of null (reading 'requestSubmit')」）；其后 334 条没有执行，收尾段剩 11 个页面对象（其中「控制台无报错/无 4xx-5xx（restore-401）」红在 `/app/login` 被中止上——重载之后请求被中断，与上一轮同一条）。
- **SB18** 184 / 187（中止在第 169 条，套件第 2162 行）：形态也与修复之前那一轮相同——红集里那一条「外壳·切回时语言在别处切过：同样整页重载，新文档按新语言建」在变异体下没重载（前一条「外壳·恢复时语言在别处切过」照旧重载）；夹具 `settle()` 按没重载的分支把 cookie 设成这份文档的语言 `en`，而下一条「外壳·恢复时主题在别处切过」的恢复在变异体之下（写死的 `builtLang` 是 `zh`）起了一次意外的整页重载，紧跟的 `theme(sh)` 撞上导航（详情「Execution context was destroyed, most likely because of a navigation」）。其后 270 条没有执行，收尾段剩 18 个页面对象（其中「控制台无报错/无 4xx-5xx（shell-return）」红在重载出来的新文档取 `/static/css/app.css`、`/static/js/memories.js` 时连接被拒上——那一次重载挂着没落定，收尾时服务端已停）。

| 编号 | 变异 | 预期 | 实读 | 红条数 | 通过 / 总数 | 墙钟秒 |
|---|---|---|---|---|---|---|
| SE1 | 网络恢复不探身份面（换回基线那一行：只补读角标） | 精确 2 条 | killed——红集恰为预登记 | 2 | 437 / 439 | 250 |
| SE2 | 插回「建文档时探不出结论就不探」的早退 | 精确 2 条 | killed——红集恰为预登记 | 2 | 437 / 439 | 259 |
| SE3 | 信任态那一支不重载（探到信任态而建文档时不是信任态也不动） | 精确 2 条 | killed——红集恰为预登记 | 2 | 437 / 439 | 272 |
| SE4 | 信任态那一支只在建文档时有登录身份时才重载 | 精确 1 条 | killed——红集恰为预登记 | 1 | 438 / 439 | 248 |
| SE5 | 去掉草稿让路（页面主体的草稿与开着的模态框都不认） | 精确 3 条（增量） | killed——红集恰为预登记 | 3 | 436 / 439 | 263 |
| SE6 | 让路认必核（恢复必探那一次遇到草稿也让路） | 精确 1 条 | killed——红集恰为预登记 | 1 | 438 / 439 | 245 |
| SE7 | 语言让路之后不往下做 | 精确 1 条 | killed——红集恰为预登记 | 1 | 438 / 439 | 239 |
| SB15 | 建文档的结论不记下来（face 恒为 unknown；本批删了早退之后——每次探成都重载） | 精确 1 条 | killed——多红 6 条 | 7 | 79 / 86（中止读数） | 57 |
| SB16 | 建文档的档案不记下来（之后每次探到 on 都重载） | 精确 1 条 | killed——多红 24 条 | 25 | 91 / 116（中止读数） | 154 |
| SB17 | 角标不记起读时刻（陈旧度失效，每次切回都读） | 精确 3 条 | killed——红集恰为预登记 | 3 | 436 / 439 | 231 |
| SB18 | 建文档时的语言写死（语言核对失效） | 精确 1 条 | killed——多红 2 条 | 3 | 184 / 187（中止读数） | 156 |
| SB19 | 身份面的起读时刻不取建文档时刻 | 精确 1 条（订正） | killed——红集恰为预登记 | 1 | 438 / 439 | 237 |
| SB23 | 换了人那一处的重载改成条件换行包花括号（只有建文档时不是 on 才重载） | 精确 8 条（增量） | killed——红集恰为预登记 | 8 | 431 / 439 | 299 |
| SB3 | 不登记 online（网络恢复那一路整个不跑） | 精确 4 条 | killed——红集恰为预登记 | 4 | 435 / 439 | 255 |
| SB6 | 去掉语言核对 | 精确 3 条 | killed——红集恰为预登记 | 3 | 436 / 439 | 263 |
| SB7 | 去掉主题重套 | 精确 3 条 | killed——红集恰为预登记 | 3 | 436 / 439 | 239 |
| SB8 | 身份面去掉陈旧度（软的那一路不认距上一次探成多久） | 精确 4 条 | killed——红集恰为预登记 | 4 | 435 / 439 | 242 |
| SB9 | 不比 username | 精确 3 条（订正） | killed——红集恰为预登记 | 3 | 436 / 439 | 263 |
| SB10 | 不比 is_super | 精确 2 条（订正） | killed——多红 1 条 | 3 | 436 / 439 | 256 |
| SB11 | 只有建文档时是 on 才重载 | 精确 3 条 | killed——红集恰为预登记 | 3 | 436 / 439 | 260 |
| SB12 | 不是 on 就走 → 只有信任态才走：探出 gone 也重载 | 精确 1 条 | killed——多红 1 条 | 2 | 437 / 439 | 238 |
| SB13 | 两条读不排到下一个任务 | 精确 3 条 | killed——红集恰为预登记 | 3 | 436 / 439 | 247 |
| SB14 | 同一轮里接连到的两个触发不并成一次 | 精确 1 条 | killed——红集恰为预登记 | 1 | 438 / 439 | 235 |
| SB21 | forced 旗的复位删掉（恢复轮之后每一次切回都按必读必探走） | 精确 6 条（订正二） | killed——红集恰为预登记 | 6 | 433 / 439 | 239 |
| SB25 | 恢复那一支不必读不必探（pageshow 也走软的那一路） | 精确 11 条 | killed——多红 12 条 | 23 | 416 / 439 | 320 |
| SB28 | 同一个人的判定多比一项显示名（显示名变了也整页重载；SB26 的重议——窄变异） | 精确 1 条 | killed——红集恰为预登记 | 1 | 438 / 439 | 244 |
| SC2 | 身份面的起读时刻挪回 probeSelfFace() 之前（= 批 N 三十二级之前的行为） | 精确 2 条 | killed——红集恰为预登记 | 2 | 437 / 439 | 248 |
| SC3 | 探不出结论也记起读时刻（去掉 unknown 那一行早退） | 精确 2 条 | killed——红集恰为预登记 | 2 | 437 / 439 | 247 |
| SC4 | 再探换成不探的替身（回到本页永不探、永远「同一个人」） | 精确 24 条（订正） | killed——红集恰为预登记 | 24 | 415 / 439 | 378 |
| SC7 | 起读时刻只在 on 时记（探出 off / gone 不记） | 精确 1 条 | killed——红集恰为预登记 | 1 | 438 / 439 | 239 |
| SD2 | 身份面去掉在途门（软的那一路探在途时也另起） | 精确 1 条 | killed——红集恰为预登记 | 1 | 438 / 439 | 231 |
| SD4 | 身份面的在途门不认必探（必探那一次也被在途挡掉） | 精确 1 条 | killed——红集恰为预登记 | 1 | 438 / 439 | 247 |
| SD6 | 身份面失败不清位（去掉 .finally，清位挪到「探不出结论」早退之后——答 500 / 网络错那条路不清） | 精确 8 条（订正） | killed——红集恰为预登记 | 8 | 431 / 439 | 301 |
| SE12 | 让路不认开着的模态框（只有页面主体里的草稿才让路——修复之前的判据） | 精确 1 条（增量） | killed——红集恰为预登记 | 1 | 438 / 439 | 245 |
| SE13 | 让路只认开着的模态框（页面主体里的草稿不认） | 精确 2 条（增量） | killed——红集恰为预登记 | 2 | 437 / 439 | 255 |

### 4. 浏览器级全套

`scripts/ui-verify.sh --form both --build`（两种交付形态 × 三套件 + 沙箱自检；取自 `05e719e4`，在 final 段里、判决之后跑）：**1377 / 1377**（`19:08:56–19:19:04`，608 秒）——页面套件两种形态各 439、OAuth 授权流套件各 59、管理控制台套件各 190、沙箱自检 1。比上一批的全套读数（1353，`10:26:42–10:36:12`，570 秒）多 24 = 页面套件每种形态多 12 条 × 两种形态——「外壳·」一段 25 → 34 条（+9：本批九条新断言）、收尾检查「控制台无报错 / 无 4xx-5xx（shell-…）」2 → 5 条（+3：新开的三个页面对象各带一条）。与 §四-4 的预期对上。

### 5. 审查链

任务审查（一环，opus；自含包：基线 `d295395e`..尖端 `3e3f9de8`，2 笔提交、被改的文件 5 个〔代码 3 + 规格新文件 + 规格索引〕、材料 111 份、仪器 18 份〔打包时〕；派单稿落盘 14:57:28、回信 15:30:14，约 33 分钟）：判词「规格符合性 APPROVE、代码质量 APPROVE」，Critical / Important / Minor = 0 / 1 / 10；范围外观察 4 条、核过而成立的点 16 条。Important 在本批修掉（T2）；Minor 十条的处置如下——都不另派定向复审（按批 N 二十九级 Ruling R-29-14：处置落在修复回合、订正件与判决器、收口订正）：

- **Important-1（让路的判据漏掉模态框里的输入）**：属实，是实质问题。处置：Ruling R-34-12——让路条件改成 `!forced && (hasDraft() || document.querySelector("dialog[open]"))`，判据取「有开着的 `<dialog>`」而不取「里面有输入」；补断言「外壳·开着模态框时重载让路」与变异 SE12 / SE13。修前红 / 修后绿见本节第 1 小节，判决见第 3 小节。
- **Minor-1（预登记两条重跑变异各含一条不会红的断言）**：属实。处置：订正件 `fm-prereg-fix.json` 里 SC4 去掉「外壳·网络恢复也探身份面」、SD6 去掉「外壳·换人重载给草稿让路」（推演订正；先于这两组的实跑落盘，原预登记不回改）。SD6 那一条在修复之后那一轮的实读里得到印证（第 3 小节：SD6 恰红 8 条，没有它）。
- **Minor-2（SB18 / SB19 的红集写偏）**：部分属实。SB19：实读证实（少红「切回本页时重验：profile」、多红「外壳·切回时也探身份面」）——订正成后者一条。SB18：实读红集恰为预登记（中止读数，另有一条中止行）——不订正。
- **Minor-3（宽变异的中止条款有口子）**：属实。处置：T2 版判决器里中止条款不再参与判决——中止读数照主规则判、判决书里记中止详情。理由：实读里宽变异的中止详情并不都指向导航（第 3 小节），主规则本来就把它们判掉；条款留着是一个放过的口子。
- **Minor-4（`afterProbe` 的 400 毫秒余量不解决根因）**：采纳第一条建议——余量之后再等已发起的重载落到 `load`（T2，`suite-pages.cjs`；余量是 400 毫秒）。
- **Minor-5（建文档那一探还在途的窗口会多探一次、可能白重载一回）**：不在本批做，记 §七。
- **Minor-6（注释三句不够准）**：采纳，三句改准（T2，`common.js`）。
- **Minor-7（D1 的 `submittedD` 恒真）**：采纳——提交那一次读从按下回车之前的读数往后数（T2，`suite-pages.cjs`）。
- **Minor-8（守卫两处）**：后半采纳——新配 SE14 / SE15（换了人那一处的重载之前另起一行 / 之后多一行），只做守卫级，两条结构钉证明有牙（第 3 小节）；前半（四行连钉带缩进）记 §七。
- **Minor-9（轮询相位面只去掉了一半）**：不在本批做，记 §七。
- **Minor-10（SE11「行为与 SE5 等价」说宽了）**：采纳——描述改成「行为面是 SE5 的身份面那一半」（`fm_apply.t2.py`）。

范围外观察 4 条的处置：① 修前红读数里 D1 的详情与按代码的推演不符——收口时对码（第 1 小节）：两处 `admin` 为假是对的读数；`reloaded:true` 那一格与推演不符、来源没有解释清（控制器给过的那条推断已被合并终审论证不成立，Minor-3），记 §七；② `handoffs.js` 建单时探不出结论的文档点「新建」在信任态下 401 分流去登录页（404）——批 B 的条目，记 §七；③ 「精确红集」的用词与实情不符——属实：修复之后那一轮的预登记件在 `source` / `rule` 两栏写明「底 + 订正 + 增量」与「红集不少于预登记即 killed；多红逐条归因」；④ T0 副本与提交版差一处计数钉的订正——核对属实，无需处置。审查包打好并派单之后，控制器往包目录里误拷进一个小文件（`pkg-check-selftest.md`，点名核对器的自检副本）——无害、审查者没读，如实记一笔。

合并终审（opus；自含包：`d5583655`..`05e719e4`——批 N 三十三级三笔〔`480cb6a1` 规格 → `2d74a472` T0 + T1 → `d295395e` 收口〕+ 本批三笔，共 6 笔；被改的文件 15 个〔代码 3 + 文档 12〕、材料 574 份〔仪器 53 份〕，另带两个中间尖端上的被改代码文件与尖端 `static/js` 的全部 30 个模块，包里共 641 个文件；派单稿落盘 17:26:31、回信 17:55:01，约 28 分钟）：判词「能留在 main 上」，Critical / Important / Minor = 0 / 0 / 12；范围外观察 6 条、核过而成立的点 20 条、仅凭包内材料核实不了 9 条、对比业界一节 5 条。没有发现产品行为的缺陷——审查者沿「多读 / 该读不读 / 误重载 / 该重载不重载」四个方向把两批叠加之后的八个面独立推了一遍。打包时修复之后那一轮只跑完第一段的 9 组，派单稿如实写明——这一轮其余 26 组、它的最终判决书与浏览器级全套，终审列进了「仅凭包内材料核实不了」，成文取自本节第 3、4 小节。十二条 Minor 的处置如下——都不涉及产品行为，按 Ruling R-29-14 不派定向复审：

- **Minor-1（SE14 红错位——「重载紧跟比较行」那条结构钉在尖端的 62 条里没有一条走到）**：属实，是仪器的缺陷（控制器的）。SE14 本意是证明「重载紧跟在『同一个人只换档案』那一行之后」那条结构钉有牙；它另起的那一行恰好是 `profile = p;`，文件级「`profile = p;` 恰一次」的钉先红（`static_ui.rs:3474:9`「assertion `left == right` failed: 建文档那次的档案记下来（回到本页时拿它比）」），没走到要证明的那条。另一条结构钉（「重载之后就是 `.catch`」）由 SE15 走到了（`static_ui.rs:3705:5`）。本批重配 SB23 之后，原先能走到「重载紧跟」那条钉的 SB23 也改在别处先红——这条钉的牙证明丢了。处置：SE14 另起的那一行换成 `void 0;`（不再多出一行 `profile = p;`——原写法还让让路路径上先落了新档案，描述里的「行为无害」也不对，一并改准）；浏览器级各段跑完之后守卫级 62 条整份重取一遍（`19:08:25–19:08:36`，成文用；第一遍的读数与判决书留档在 `sm@05e719e4-r1/`）。重取之后 SE14 红在「重载紧跟在那一行之后」那条钉上（`static_ui.rs:3700:5`「重载紧跟在那一行之后、前面不带条件（条件换行包花括号也钉得住）」）；两遍其余各条的红位与消息逐条相同（两遍的测试二进制同名、不是同一份文件——第一遍之后分级门重编过一次，见第 3 小节）。
- **Minor-2（全量门：批内不跑成立，推送之前欠一次）**：属实。`docs/testing.md` §3.7 的触发行有两处与本批相干——「每次」那一列本批不触发；「按需」那一列有「要推送的尖端 → 在那个尖端上跑一次 `scripts/test-all.sh`」。上一次全量取自 `2d74a472`，其后本批两笔改了产品代码。处置：§四-4 那句订正为「批内不触发；推送前按触发行补一次」；§七 挂账。
- **Minor-3（修前红读数里 D1 详情的控制器推断不成立）**：属实。审查者按基线代码与 T0 套件独立推：第一次切回重载出来的新文档建在换成的非超管身份上，提交之后再切回是同一个人、不重载——`reloaded` 应为 false，读数 4；走同一条重载路径的另几份读数（两个尖端上的 SE5、SE13）正是它。控制器原先的推断（提交那一下走了原生表单提交、多出一份文档）不成立：那样读数会是 5、`reloaded` 为 false，两头都对不上。处置：撤回那条推断；§六-1 与 §七 改记「修前那一次的 `reloaded:true` 是孤立读数，来源没有解释清」。
- **Minor-4（建文档那一探还在途的窗口——处置合理，注释与 §七 条目要写准）**：审查者独立判：窗口 = 建文档那一探挂过 `STALE_MS`、且期间来了切回 / 网络恢复；后果 = 至多白重载一次（没有草稿、没有模态框时丢一点瞬态的界面状态），有草稿 / 模态框时让路；「不在本批做」合理。处置：§七 条目按这个写准；`identityInflight` 声明行上那句注释（对建文档那一探不成立）记进同一条——收口这一笔保持纯文档，下次动 `common.js` 时随修法一起改。
- **Minor-5（恢复必探不让路的代价句没写全）**：属实。处置：Ruling R-34-4 的代价句补上「bfcache 恢复出来时开着模态框、恰好换了人——恢复必探那一次强制重载，模态框里的输入丢」；§七 把「恢复那一路也让路」点明为唯一还会丢模态框输入的回到本页路径。
- **Minor-6（让路的判据不认在途的写动作）**：属实，窄——写发出时确认框已关、按钮点击不是草稿，让路不让；整页重载打断在途的写（多数已到服务端生效）。基线同样。处置：Ruling R-34-4 的代价句补一句；记 §七。
- **Minor-7（守卫的让路行是 `contains`，规格 §二-4 写的是整行去空白相等恰一次）**：属实（与批 N 三十三级任务审查 Minor-1 同类的规格—守卫出入）。处置：订正规格那一句，守卫不动——沿 Ruling R-33-11：`reloadShell` 切片里另有「`return` 词元恰 2」的总数钉，「同一行重复」会红；「行前加条件」不红，但触发时页面都可见，没有行为面。
- **Minor-8（规格 §四-2 升级表 SB18 行没随任务审查 Minor-2 订正）**：属实。处置：那一格改写成实情——切回时那条红；其后的恢复 / 切回在变异体下每次都重载，中止读数只跑到第 169 条。
- **Minor-9（Ruling R-34-10 没回标）**：属实。处置：§三 Ruling R-34-10 加订正括注——开工时的判定；任务审查出 Important 之后由 Ruling R-34-13 改判、攒批计数清零。
- **Minor-10（T2 版判决器里「订正二所订正的组，读数应落盘在订正件二之前」那条断言恒真）**：属实，是仪器的缺陷（控制器的）。读数的完成时刻带日期，原写法截成日期再按字符串比。实际时序是对的（SB21 的读数 17:11:08 落盘在先、订正件二 17:22:08 落盘在后）。处置：改成数值比（底本 `fm_judge.t2.py.before-minor10`；订正在 final 段的判决之前落盘，预登记的求法没动）；自检两份读数——真读数照判（SB21 killed），把完成行改到 18:30:00 的假读数订正版红在时序断言、底本放过（`t2-check/minor10/`）。
- **Minor-11（SB15 的描述过时）**：属实——批 N 三十四级删了早退之后，建文档的结论不记的行为从「回到本页永不探身份面」变成「每次探成都重载」（规格的升级表写对了，带入的表项描述没随改）。处置：T2 表给 SB15 配一条只改描述的表项，随 Minor-1 的重取换进判决书。
- **Minor-12（Ruling R-33-10 的措辞不严）**：属实。处置：批 N 三十三级规格 §六-6 的 Ruling R-33-10 加订正括注——「某道门判决不过」指订正 / 重取后的最终判决；判据 ③ 的「任务审查」含补核。

范围外观察 6 条的处置：① 切语言那一处重载（`i18n.js` 的 `setLang`）是用户动作、不经 `reloadShell`——记 §七（任务审查已点到）；② 调 `init` 的模块里有四个没登记回到本页重验，与本批无关——不动；③ 订正之后批 N 三十三级重取了那一组、本批订正件二之后 SB21 用的是订正前的那份读数——少红的两条是多推，订正只做「去」、读数不改，重取结果必然相同；两批做法不一致，如实记（Ruling R-34-15）；④ 主文档在「恢复时语言在别处切过」那一条一带没有 D 组那样的读数容错，变异体之下会中止——中止照主规则判，没有影响判决；记 §七（下次动这一段夹具时补）；⑤ 轮询相位面的另一半成立——任务审查 Minor-9 已记 §七；⑥ T2 版 62 条的 `preview` 输出不在包里——表订正之后出一份落控制目录（`fm-preview-t2.out`）。

「核过而成立的点」20 条里要紧的几条：两批规格 §二 的代码与设计对着三个尖端上的源码逐字核过，判定矩阵 20 格逐格对到 `checkIdentity` 里各自的出口行；`off` 判定可靠的依据（身份 crate 的公开路径表里没有 `/api/stats`）成立——server crate 那一侧审查者核不了，控制器补核：尖端的 `crates/lingtai-server/src` 与 `crates/lingtai-identity/src` 里 `/api/stats` 只出现在路由挂载与注释里，没有把它另列进公开表的代码（`git grep`）；`ui.rs` 渲染的静态壳页里没有 `<dialog`（同一办法）。两批三套变异判决各自重算：批 N 三十三级 47 条 × 三遍与 15 组、本批修复之前 23 组、打包时已有的修复之后 9 组，红集与预登记（含订正件）机械比对一致；SB21 订正件二的两处归因审查者沿套件独立推了，结论同本节第 3 小节。新增十四条断言各有变异能让它红；让路四条的判据都是严格相等，文档走掉读成 `null` 不会绿。让路之后的状态、同一轮里几个触发的并置、开着的 `<dialog>` 的可关性（没有关不掉或常开的）、信任态那一支不成重载循环——各自独立推过。

「仅凭包内材料核实不了」9 条的处置：表重核脚本的那一行输出已落盘（`recheck-table-via-chain.out`）；T2 版 62 条的 `preview` 随表订正出一份（范围外观察 ⑥）；server crate 一侧与静态壳页两件控制器补核了（上一段）；其余如实留——批 N 三十二级终审报告的原话（不入库、不在包里）、「带在途请求的页面通常不进 bfcache」是审查者的推断、修前红那一次 `reloaded:true` 的来源（Minor-3）、尖端上的全量读数（Minor-2——推送前补）。

### 6. 裁定

设计上的十二条在 §三（Ruling R-34-1 … R-34-10、R-34-12、R-34-13）；做的过程中另立四条：
- **Ruling R-34-11（带入的变异表物化到本批控制目录，不再层层链回）**——浏览器级第一段跑到第二条就断：带入的 47 条是层层链回去取的（本批 → 批 N 三十三级 → 三十二级 → 三十一级；三十一级的模块体还加载批 N 三十级的脚本），批 N 三十级的控制目录当时刚被清掉（另一个会话受仓库主人之命清理无用临时文件；稍后从归档原样恢复）— 处置：`materialize_table.py` 在进程内把对那个路径的加载换成一个桩模块，照原样求值出批 N 三十三级的表，落 `table-n33-47.json`；交叉核对两重——物化表对源码副本重生成的 `preview` 输出与断链前落的那一份逐字相同（`fm-preview-recheck.out`），拿留档的链回版脚本在原件上照原样求值出的表与物化表逐条相同（`recheck-table-via-chain.out`；后一重是合并终审「仅凭包内材料核实不了」的那一条补的）。SE1 的读数有效、保留，SE2–SE7 重跑；每条都在落变异之前就退了，工作树始终干净 — 代价若错：物化表与断链前的表不同——两重逐字对照就是防它的 — 之后的批次同样物化（记进做法记忆）。
- **Ruling R-34-14（修复之后浏览器级整批重跑、预登记三层）**— 修复改了被测的让路行、又加了断言 D4：按「修复波次改了实现就在新尖端整批重跑」，浏览器级修复之前那一轮的第四段不起（剩十条没跑），T2 上 35 组（原 33 + 新配 2 条〔SE12 / SE13〕）整批重跑；守卫级 62 条（加 SE14 / SE15 两条只做守卫级的）；最终判决口径取 T2 上的 — 预登记 = 底（原预登记，求出来与落盘件逐字相同）+ 订正件 + 增量，都先于实跑落盘 — 代价：修复之后那一轮墙钟合计 8602 秒（约 2.4 小时）。修复之前那一轮跑了 23 组就停下来落修复，读数留档不计入最终判决。
- **Ruling R-34-15（订正件二：SB21 的预期去掉两条；读数不重取）**— 修复之后那一轮第一段之后预看，SB21 少红两条（「外壳·在途不另探」「外壳·开着模态框时重载让路」）— 归因见 §六-3：旗随文档走，两处都是预登记多推 — 处置：订正件二另落（`fm-prereg-fix2.json`，17:22:08），先于其后的任何重判；SB21 的读数不重取——订正只做「去」、读数不改，重取结果必然相同（批 N 三十三级 Ruling R-33-14 订正之后重取了那一组：两批做法不一致，如实记；合并终审的范围外观察 ③）— 代价若错：若那两条其实该红而没红（断言没牙），不重取不会暴露——所以归因要对码而不是看结果：同一个变异之下，所在文档恢复过的那几条红（红集里剩下的 6 条），这两条所在的文档从重载出来到那一步之间没有恢复过，与 `returnForce` 的置位路径一致 — 教训：同类的错第二次犯——批 N 三十三级 Ruling R-33-14 的归因只落在那一批的订正件里，本批重推底预登记时又把它算了进去；预登记要沿每一条断言所在文档的恢复 / 重载历史逐条推，带入上一批的表时连同它的订正件一起带（记进做法记忆）。
- **Ruling R-34-16（合并终审十二条 Minor 的处置；SE14 / SB15 的表项订正与守卫级重取；不派定向复审）**— 十二条都是 Minor、都不涉及产品行为（§六-5）— 处置落在仪器与文档上：SE14 的替换文本改准、SB15 配一条只改描述的表项（`se14_fix.py`），浏览器级各段跑完之后守卫级 62 条整份重取（§六-3）；T2 版判决器的时序断言改成数值比（Minor-10，订正在 final 段的判决之前落盘）；规格与 docs 板块的订正随收口这一笔 — 按 Ruling R-29-14 不派定向复审：处置不动产品代码、套件与守卫，控制器能机械核对的都机械核了（重取前后两遍逐条对比、判决器拿真读数与假读数各自检一遍）— 代价若错：订正之后的仪器没有人独立看过一遍——重取之后的读数与两遍对比的断言是防它的。

这一批仪器上的教训（都记进了做法记忆）：① 带入的变异表要物化，不层层链回旧控制目录（Ruling R-34-11）；② 预登记沿夹具时间线推到每一条断言所在的文档，旗随文档走（Ruling R-34-15，同类的错第二次犯）；③ 修复波次改了实现就在新尖端整批重跑，旧读数留档不计（Ruling R-34-14）；④ 「中止条款」是一个放过的口子——中止读数照主规则判（任务审查 Minor-3）；⑤ 派单材料里的逐字文本与新写断言，落盘前对码——`modalForm` 不返回句柄这一处前提错是落盘前核出来的；⑥ 变异体自己得是合法的 JavaScript（`mut_syntax_check.py`，每条变异落一份跑 `node --check`）；⑦ 只做守卫级的变异也要核「红在要证明的那条钉上」——SE14 红错位到合并终审才被看出；⑧ 后台长任务一律用工具的后台模式——有一段是用 shell 的 `&` 起的，没有完成通知，只能回头看日志；⑨ 多红的名字按前缀机械分类、判决器的标签按尖端区分——命令输出的显示层会丢字，字面以落盘件为准；⑩ 预登记落盘前按「变异改的那条路径上还有哪些读 / 探」把套件里依赖它们的断言全找一遍——不只是数请求数的那几条：SB25（修复之前那一轮没起跑的组）之下多红 12 条，其中直接连带 6 条是外壳恢复必读必探的其它断言与统计页 / 个人设置页按请求数把外壳那两条读（同路径）数进去的既有断言，链式连带 2 条、时序连带 4 条是前一条没重载带来的；底预登记只登了 11 条（批 N 三十二级教训 ① 的同类，再犯一次）。

## 七、后续账

沿前几批规格 §七（做完的不进新表，顺延的逐条标明去处）：批 N 三十一级 §七 的第 2 / 5 / 8 / 10 / 11 条、批 N 三十二级 §七 的第 9 / 10 条、批 N 三十三级 §七 的「外壳身份面收口（一批）」与第 3 条由本批做掉（收口时已回标）。夹具的轮询相位面（批 N 三十一级 §七-9 与批 N 三十三级 §七-4 是同一个面）只去掉了计数的那一半——回标照实写；相位的那一半见下面第 2 条。批 N 三十一级 §七 的第 3 / 4 条（不排的两条）与第 6 / 7 条原样顺延——后两条就是批 B「`api()` 的 401 分流」，本批收口之后接着开。批 N 三十三级 §七「剩下的怎么排」里的两批至此做完一批。

本批新记：

1. **建文档那一探还在途的窗口**（任务审查 Minor-5；合并终审 Minor-4）：建文档时身份面那一探不计 `identityInflight`（`selfFace` 链在计数之前）。它挂过 `STALE_MS`、期间来了切回 / 网络恢复时，陈旧度与在途两道门都过——再探一次，`built` 已取成 `"unknown"`，探到有登录身份就整页重载。后果：没有草稿、没有模态框时白重载一次（丢一点瞬态的界面状态——展开行、筛选之外的选择）；有草稿 / 模态框时让路，此后 `face` 已落定，没有后果；只有持续慢探加反复切回才可能反复。基线靠 `unknown` 早退挡着，是本批删早退带出来的。不在本批做：窗口要档案读慢过 5 秒才开。修法两选——建文档那一探也计入 `identityInflight`（`selfFace` 发起前置位、`.finally` 清位），或把 `const built = face;` 挪进 `.then` 里取；下次动 `common.js` 时做，同批改 `identityInflight` 声明行上的注释（它说的「探在途时来的切回 / 网络恢复不另起」对建文档那一探不成立）。〔已由批 N 三十七级做掉（docs/specs/2026-12-28-shell-identity-small-items.md）：再探排在建文档那一探之后、结论在回调里取（那一批 Ruling R-37-3）；`identityInflight` 声明行上的注释随动。〕
2. **夹具的轮询相位面的另一半**（任务审查 Minor-9；批 N 三十一级 §七-9 的同类）：本批的标记头夹具去掉了计数的那一半——轮询那一拍的 `/api/stats` 读不再进 `bag.reads`；相位的那一半还在：30 秒那一拍若恰落在「拨钟」与「切回」之间并读成，`badgeAt` 被刷新，紧随的「期望读到」那一步被陈旧度门挡掉——假红、不会假绿（基线即有）。`/api/me/profile` 没有轮询，身份面的断言窗口是干净的。要从根上去掉，得让夹具在「拨钟 → 切回」这一步里挡掉轮询那一拍（做法是推断：给 `setInterval` 的替身加一个只在步骤之间放行的门）；下次动这一段夹具时做。〔已由批 N 三十七级做掉：轮询的门缺省关着、跑不跑由断言说了算（那一批 Ruling R-37-4——订正本批 Ruling R-34-7）。〕
3. **恢复必探那一路也让路要不要做**（Ruling R-34-12 留的；合并终审 Minor-5）：这是唯一还会丢模态框里输入的「回到本页」路径——bfcache 恢复出来时开着模态框、恰好换了人，恢复必探那一次（`checkIdentity(true)`）不让路、整页重载是强制的。理由（恢复出来的那一帧可能已旧，与页面主体的「恢复必验那一条路不受影响」同款）成立；代价已补进 Ruling R-34-4。要做的话得先定「恢复出来的那一帧有多旧算旧」。没有用户反馈之前不做。
4. **让路时要不要提示；用户手动离开 / 刷新时的草稿保护**（§五 第 3 行）：本仓让路的口径是静默（沿批 N 二十八级）。浏览器原生的 `beforeunload` 确认框是草稿保护的主流做法，但要逐页面登记与撤销（跨二十一个页面模块的面），移动端不可靠——不属小批，没有反馈之前不排。
5. **在途的写动作**（合并终审 Minor-6）：让路的判据只认草稿与开着的 `<dialog>`——写发出时确认框已关、按钮点击不算草稿，整页重载会打断在途的写（多数已到服务端生效，响应丢了；重载之后界面状态一般一致）。基线同样（换了人任何时候都重载），本批的让路没有盖住它，已补进 Ruling R-34-4 的代价句。窄；没有反馈之前不排。
6. **切语言那一处重载**（`i18n.js` 的 `setLang`）：是用户动作、不经 `reloadShell`——模态框开着时页头按钮在 inert 区点不到（推断），风险低。要不要也给它让路：不排。
7. **守卫四行连钉带缩进**（任务审查 Minor-8 前半）：`identity` 切片里的邻接钉带六格缩进，换缩进即红；本仓的门里没有 JS 格式化器，可接受——下次动这一段守卫时改成去空白再比。——**已由批 N 三十六级做掉**（identity 邻接钉改成两侧逐行去掉首尾空白再比；那一批规格 §六。）
8. **修前红那一次 `reloaded:true` 的来源没有解释清**（任务审查范围外观察 ①；合并终审 Minor-3）：T0 + T1 的修前红里 D1 详情读的是 `reloaded:true`，按代码应为 `false`（§六-1）。同一份套件里走同一条重载路径的另几份读数都是 `false`（同一遍里的 D3 后半、T2 修前红、修复之后那一轮走重载路径的几组）。它红在 `kept` 上、不影响修前红的判决；D 组在重载路径上可能还有一个没看透的时序面——下次动这一段夹具时，让 `reloaded()` 顺手记下标记是什么时候没的。〔批 N 三十七级照这一条做了：`reloaded()` 记下标记是什么时候没的（那一批 Ruling R-37-6）；那次 `reloaded:true` 的来源那一批没有追。〕
9. **主文档上语言那两条一带没有读数容错**（合并终审范围外观察 ④）：变异体之下「外壳·切回时语言在别处切过」之后的那次恢复会起意外的重载，紧跟的 `theme(sh)` 撞上导航——套件中止（§六-3 的 SB18）。D 组有容错（`afterProbe` 与读数容错），主文档的这一带没有。中止照主规则判、没有影响判决；下次动这一段夹具时补。〔已由批 N 三十七级做掉：主题那两条与 `settle()` 补了读数容错（那一批 Ruling R-37-5——只补点名的哪一带，主文档其余步骤没有铺）。〕
10. **浏览器级变异的工作目录**（代理会话 2026-12-27 通报）：`scripts/ui-verify/run.cjs` 在有失败项时保留工作目录（每个约 4.3 MB），无人值守的跑批攒得很快——变异每跑一条留一个。可以给跑批加「失败也清」的开关，或让跑批器收尾时清掉自己那一次的。
11. **`handoffs.js` 建单时的 401 分流**（任务审查范围外观察 ②）：建文档时探不出结论的文档点「新建」走 `api("/api/me/teams")`，信任态下 401 分流去 `/login`（404）。本批的整页重载只在回到本页时补这一类文档——并进批 B「`api()` 的 401 分流」。——**已由批 N 三十五级做掉**（读答 401 先现探身份面，信任态的 401 按普通失败落地。）
12. **推送前欠一次全量**（合并终审 Minor-2）：上一次全量取自 `2d74a472`，其后本批两笔改了产品代码；预期仍是 2600 / 107（§六-2），在推送尖端上跑。
13. **四个页面模块没有登记回到本页重验**（合并终审的范围外观察 ②，见 §六-5；控制器没有对码）：调 `init` 的模块里 `export.js` / `oauth-consent.js` / `settings.js` / `teams.js` 没登记 `refetchOnReturn`——页面主体回到本页不重验；与本批无关（`hasDraft()` 对它们照样生效）。下次动这几个模块时核一下是不是有意的。

不排的：不做跨标签页实时同步（批 N 三十一级 §七-3，设计裁定）；排到下一个任务的间隔没有量（批 N 三十一级 §七-4，没有体感反馈之前不量）。

  〔2026-12-31 二轮清账回标：见台账 #350〕