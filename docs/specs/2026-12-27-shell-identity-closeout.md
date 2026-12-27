# 批 N 三十四级（交接清单里的批 A）：外壳身份面收口——网络恢复也探身份面、建文档时探不出结论的文档之后探出结论就补、鉴权被关掉之后整页重载、换人 / 语言重载给草稿让路 + 夹具与变异表的小账

> 来源：批 N 三十三级规格 §七「剩下的怎么排」里的批 A「外壳身份面收口」；条目各自出自更早几批的 §七——批 N 三十二级 §七-9 / -10、批 N 三十一级 §七-2 / -5 / -8 / -10 / -11、批 N 三十三级 §七-3 / -4。开工前复核过：都还开着（2026-12-27，`main` `d295395e` 上逐条对码）。
> 状态：在飞（2026-12-27 开工；直接在 main 上做——按仓库主人 2026-12-26 的指示不开分支、没有合并、不停在合并确认点；基线 main `d295395e`；推送不在会话的授权内）。
> 批次命名：交接清单与上一批规格 §七 里叫「批 A」。本批沿外壳这一串的序号记作**批 N 三十四级**，裁决链前缀取 `R-34-`——`R-A-n` 已被 2026-12-12 之前的奥卡姆「批 A」占用（`docs/archive/` 里 R-A-1…R-A-10），不混用。

## 一、问题与事实

本节是开工前的现状，行号取自基线 main `d295395e`（外壳代码与代码尖端 `2d74a472` 相同——其后只有一笔纯文档）。读数、探针与取页记录在控制目录 `/tmp/lt-n34-ctrl/`（不入库）。

1. **网络恢复只补读角标、不探身份面。** `crates/lingtai-server/static/js/common.js:741`：`addEventListener("online", () => { if (document.visibilityState === "visible") setTimeout(() => refreshReviewBadge(), 0); });`——只读角标。身份面只在 `shellReturn` 里探（`:735`），而 `shellReturn` 只挂在恢复（`:739`）与切回（`:740`）上。页面主体自己的登记 `refetchOnReturn`（`:155-172`）在三个触发面上是同一口径：恢复 `attempt(false)`（`:169`）、切回与网络恢复 `soft()`（`:170-171`）。外壳这条口径出自批 N 三十一级（Ruling R-31-3 / R-31-7：网络恢复只读角标、不并入 `shellReturn` 的槽），批 N 三十二级 §七-10 记了改法：「`online` 那一支也调 `checkIdentity`（走陈旧度那道门），要补一条『网络恢复也会探身份面』的断言与对应的变异」。
2. **后果落在合盖睡醒的主线上。** 那条线上切回那次探常赶在网络恢复之前失败——页面主体的读就是为这条线才定「失败不记时刻」的（`common.js:181` 的注释原话：「失败不记：失败不让数据变新，紧接着的切回 / 网络恢复照常再试（合盖睡醒：切回那一次常在网络恢复之前失败，网络恢复那一次要补得上）」；soft 票在 `:221-222`）。身份面探失败不算探过（`faceAt` 不记——记在 `unknown` 早退之后，`:717-718`），可紧接着的网络恢复不探身份面；之后只剩 30 秒轮询（`:538`，只读角标）。开了盖不再切回的话，换了人 / 权限面变了的页面一直停在旧身份，直到手动刷新或点链接。
3. **建文档时探不出结论的文档之后永不探身份面。** `checkIdentity` 第一行 `if (face === "unknown") return;`（`:713`）。`face` 只在建文档分流的 `then` 里写一次（`:695`），之后不改。建文档时档案读答 5xx 或抛出（瞬断）→ 结论 `unknown`：侧栏全显（`trimMenuForRole` 只在 `is_super` 是布尔时才裁，`:691`）、「个人设置」入口不摘（只在 `off` 摘，`:692-693`）——之后每次回到本页都早退。批 N 三十二级 §七-9 的原话：「修要先定『建文档时探不出结论、之后探出了』该不该补裁剪 / 补档案」。
4. **鉴权被关掉之后开着的页面不重载。** `if (now !== "on") return;`（`:719`）——建文档时 `on`、之后探到 `off` 不动。这是批 N 三十一级 Ruling R-31-1 的已知代价（原话：「有登录身份变成信任态（`on` → `off`）同样不重载：鉴权开关是部署级变更，下一次整页加载自然对上。代价：鉴权被关掉之后，开着的页面还带着旧的裁剪与「个人设置」入口，直到刷新」）；那一批 §七-2 的改法「要做得给外壳的裁剪 / 摘入口写逆操作（接回节点）」。逆操作不好写：`trimMenuForRole`（`:592-606`）把管理入口从 DOM 摘掉、把 `MENU` 里的行 `splice` 掉、再摘掉管理组的标注——原行与位置都没留；`hideProfileEntry`（`:626-630`）同款。
5. **换人 / 语言重载不给草稿让路。** `location.reload()` 在 `common.js` 里恰两处（`:721`：换了人 / 权限面变了 / 信任态变成有登录身份；`:726`：语言在别处切过），都直接调。页面主体的 soft 票遇草稿让路（`:221-222` 的 `!hasDraft()`；草稿登记 `:191-203`——只认用户事件〔`isTrusted`〕、只认还连在文档里的 `#page-body` 控件）。批 N 二十八级的让路只盖页面主体的重画；外壳的重载把整份文档连同草稿一起丢。批 N 三十一级 §七-5 的原话：「按现在的裁定这是设计（侧栏按旧身份裁过、摘掉的节点接不回来）；要做得先有第 2 条的逆操作。」
6. **页面模块手里的身份结论是定死的。** `selfFace`（`:687-698`）是一次性 Promise，建文档时那一次探的结论定死：`profile.js:27` 每次 `reload()` 都 `await selfFace`（`gone` → 跳登录页；`off` → 只画说明；`on` / `unknown` → `load` 走 `api()`），`handoffs.js:121` 读 `app.selfFace`。只在外壳里补裁剪 / 补档案，页面主体仍按建文档时那个结论走——`unknown` 的个人设置页在信任态下走 `api()`，401 被分流去 `/login`（该形态下 404）。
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

- `faceAt` 仍记在 `unknown` 早退之后（`off` / `gone` 都算探成——批 N 三十二级 Ruling R-32-2 不变）。
- `face` 仍只在建文档时写一次：让路（§3）期间文档停在建文档时那个身份形态下，下一次回到本页再比。
- `gone` 一律不动：会话失效由页面自己的读分流到登录页（批 N 三十一级 Ruling R-31-2 不变）；只剩轮询的页面是批 B 的条目。

### 3. 让路：外壳发起的整页重载都从 `reloadShell` 走

```js
  const reloadShell = (forced) => {
    if (!forced && hasDraft()) return false;
    location.reload();
    return true;
  };
```

- 语言那一行改成 `if (lang() !== builtLang && reloadShell(force)) return;`——让路时不 `return`，往下照做主题重套与两条读；不让路才整页重载。
- 身份面那两处 `location.reload()` 换成 `reloadShell(forced)`。
- `checkIdentity` 的调用点两处：`shellSoft` 里 `checkIdentity(false)`（软的那一路，让路生效），`shellReturn` 的定时器回调里 `checkIdentity(true)`（恢复必探，不让路）。

### 4. 守卫（只动钉法，行为由页面套件验）

- 文件级：online 那一行换成新字面；`"const checkIdentity = (forced) => {"`。
- `identity` 切片（头换成 `"const checkIdentity = (forced) => {"`）：去掉 `if (face === "unknown") return;\n` 这一条钉；加 `if (now === "off" && built !== "off") { reloadShell(forced); return; }` 整行去空白相等；`location.reload()` 恰 0、`reloadShell(forced);` 恰 2 且独占一行恰一处；「行尾 `return;`」由三条变两条（`if (now === "unknown") return;`、`if (now !== "on") return;`）；「`return` 词元恰四个」的组成变（多出 `off` 支那一行末尾的一个）；邻接钉由「记时刻那一行 + 比较行」扩成四行连钉（`unknown` 早退 → `faceAt = Date.now();` → `off` 支 → `if (now !== "on") return;` → 比较行开头），另钉 `faceAt = Date.now();` 在切片里只记一处；「同一个人的判定整行相等」不变；重载结构钉改成「比较行之后是独占一行的 `reloadShell(forced);`、再下一行 `}).catch(`」。
- 新切片 `reloadShell`（`"const reloadShell = (forced) => {"` 到 `"\n  };\n"`）：`if (!forced && hasDraft()) return false;` 整行去空白相等恰一次、`location.reload();` 恰一次、`return true;` 恰一次、`return` 词元恰 2。
- 新切片 `shellSoft`（`"const shellSoft = () => {"` 到 `"\n  };\n"`）：`refreshReviewBadge();` 恰一次、带陈旧度与在途两个子句的判定行整行去空白相等、`checkIdentity(false);` 恰一次。
- `shell_return` 切片：语言那一行换新字面；`location.reload()` 恰 0；`if (forced) { refreshReviewBadge(true); checkIdentity(true); } else shellSoft();` 整行去空白相等恰一次（定时器回调里必探那一次带 `true`、软的那一路走 `shellSoft`）。online 处理器里的 `setTimeout(shellSoft, 0)` 钉在文件级的 online 整行里。建文档那一次的 `refreshReviewBadge(true);` 与恢复必读那一次是同一字面，改钉在 `startReviewBadge` 切片里。
- `common.js` 级 `location.reload()` 恰 1（只在 `reloadShell` 里）、`reloadShell(` 恰 3（语言 / 信任态 / 换了人；定义处写的是 `reloadShell = (`）。
- rustdoc：断言条数与规格指针随动，仍 ≤ 3 行。

### 5. 套件（「外壳·」一段，二十五条 → 三十三条）

夹具：
- **轮询读可与切回读区分**：外壳段的主文档上 `addInitScript` 包一层 `window.setInterval`——30 秒那一拍的回调执行期间置一个闭包里的标志；再包 `fetch`，标志置位期间发起的 `/api/stats` 读带一个标记头 `x-ui-poll: 1`。替身 `reply` 把带标记头的读单独计进 `bag.polls`、不计进 `bag.reads`——数角标读的断言（含两条相位面断言）取数不用改，轮询落进窗口时读数不再被它顶高；轮询那一拍的读照常应答（不关轮询、不改它的应答）。「会话失效时角标读不另起导航」的详情里带上 `polls`，读数里见得到那一拍。
- **D 组的容错夹具**：`afterProbe(n0)`（等这一探落定、再留 400 毫秒给可能的重载）与页面读数容错（`evaluate` 失败回 `null`）——修前与变异体下重载照发，紧跟着的 `evaluate` 会撞上导航把套件整个中止（修前红第一遍就中止在读数 185 / 191；与批 N 三十一级 SB26 同款）。判据红在读数上，不红在中止上。
- `settle()`（`:1658`）补在身份面组每条「期望不重载」的断言之后。
- 断言名两处改准：「上一次读未到 5 秒」→「上一次读成未到 5 秒」。

新断言八条（断言名以套件里的为准；**粗体 = 修前红**）：

- **A1**「外壳·网络恢复也探身份面：上一次探成已过 5 秒，网络恢复时再探一次（同一个人、不重载）；紧接着未到 5 秒再来一次网络恢复不另探」——主文档。
- **A2**「外壳·切回那次探不出结论，紧接着的网络恢复会再探一次、换了人就整页重载（合盖睡醒）」——切回答 500（不算探过）→ 网络恢复再探 → 换了人 → 重载。
- **C1**「外壳·鉴权被关掉之后：回到本页探到信任态就整页重载，新文档摘掉『个人设置』入口；信任态再变成有登录身份，同样重载、入口回来」。
- **B1**「外壳·建文档时探不出结论的文档：回到本页时也探；仍探不出结论就照旧不动；之后探到有登录身份就整页重载，新文档按新身份裁掉管理入口」——另一份文档（建文档时档案答 500）。
- **B2**「外壳·建文档时探不出结论的文档：之后探到信任态就整页重载，新文档摘掉『个人设置』入口」——又一份文档。
- **D1**「外壳·换人重载给草稿让路：检索页的查询框里打着字时切回——身份面照探、不重载，打进去的字还在、侧栏还是旧身份的；提交之后再切回，换了人照样整页重载」。
- D2「外壳·恢复必核、不让路：查询框里打着字时恢复，换了人照样整页重载」——修前也绿，牙靠变异。
- **D3**「外壳·语言重载给草稿让路：查询框里打着字时在别处切过语言，切回不重载、文档还是旧语言；主题与角标照旧跟上；提交之后再切回，照旧整页重载、新文档按新语言建」。
- 「外壳·在途不另探」加一步网络恢复、改名「外壳·在途不另探：身份面那次探未落定时，紧随其后的切回与网络恢复都不另起；它落定之后同一个人、不重载」——修前也绿，牙靠变异。

## 三、边界与裁定

- **Ruling R-34-1（网络恢复那一路也探身份面，同一道门）**——理由：同一个「回到本页」的三个触发面在页面主体上本来就是同一口径（`refetchOnReturn`），外壳只有身份面在网络恢复上缺一拍；合盖睡醒的主线上那一拍正是补得上的一拍（§一-2）。批 N 三十一级 Ruling R-31-7 不探的理由是「网络恢复说明刚断过网，身份与文档设置没理由在这期间变；切回与恢复已经盖住」——盖不住的是切回那一探失败之后没有下一拍（§一-2），而页面数据在那一拍已经重验了，身份面不跟上则侧栏与页面主体对的是两个时刻。不并入 `shellReturn` 的槽（沿 Ruling R-31-3）：切回与网络恢复各是一拍，第二拍由在途门挡。代价若错：网络恢复时多一次身份面探（两条请求）；在线状态抖动时会多探几次——有陈旧度与在途两道门，量与角标读同款。
- **Ruling R-34-2（建文档时探不出结论、之后探出确定形态 = 整页重载补，不就地补）**——理由：页面模块手里的 `selfFace` 是一次性 Promise（§一-6），就地只补外壳，页面主体仍按 `unknown` 走；重载之后新文档建文档时那一套分流自己把裁剪与档案补齐，与「换了人只能整页重载」同一个理由，不动页面模块的接口。代价：建文档时探不出结论的文档，回到本页探出结论时重载一次。重载之后新文档建文档时探成功，就不再有这一步；只有新文档建文档时又探不出、回到本页又探成才会再来一次——要每一轮都是「建文档那一探失败、回到本页那一探成功」才会连着发生，没有见过这种形态（推断）。
- **Ruling R-34-3（探到 `off` 而建文档时不是 `off` → 整页重载；不写逆操作）**——理由：与 R-34-2 同理，而且 `trimMenuForRole` / `hideProfileEntry` 把 `MENU` 的行删掉了（§一-4），逆操作要另留原行与位置；重载是唯一不动外壳数据结构的修法。`off` 判定可靠（§一-7），不会因为会话失效误重载。批 N 三十一级不重载的理由是「鉴权开关是部署级变更，下一次整页加载自然对上」——那一次整页加载要等用户自己刷新或点链接，开着的页面在回到本页时不主动对上；与网络恢复那一拍是同一个缺口（Ruling R-34-1）。代价：鉴权被关掉之后，开着的每个页面在下一次回到本页时各重载一次（页面里有草稿的让路，Ruling R-34-4）。代价若错：反向（普通用户 → 信任态）本就要重载，这里只是把两个方向补齐。
- **Ruling R-34-4（让路的语义）**——四条：
  1. **只让「重载」让路**：软的那一路（切回 / 网络恢复）探到身份形态变了或语言变了，而页面主体里有草稿，就不重载——整份文档停在离开前那一帧：外壳不换档案、不重裁剪、不换语言（不重载就补不回来，见 Ruling R-34-2 / -3）。角标与主题照旧跟上（它们不重载就能改）。下一次回到本页再核；草稿随页面主体重画换掉之后的那一次才重载。`faceAt` 照记（这一探是探成了），所以 5 秒内的下一次切回不再探——被挡的那一次不补（沿 Ruling R-33-2）。
  2. **恢复必探那一次不让路**：与页面主体「恢复必验那一条路不受影响」同款（批 N 二十八级）——恢复出来的那一帧可能已旧。
  3. **语言那一支让路时往下照做**：主题重套与两条读不依赖语言。
  4. **静默**：不提示（沿批 N 二十八级规格 §三 第 4 条「已知边界：让路是静默的」）。
  - 代价：让路期间文档按建文档时的身份形态运行。写动作照发——浏览器带的是当前 cookie，请求以新身份发出，界面显示的还是旧身份下的数据与入口；这个窗口在基线里也有（换了人之后、切回之前整段时间都是），本批只是把「切回之后」的那一段也留到草稿没了为止。代价若错：丢了草稿比晚一点重载更糟——重载可以推迟到下一次回到本页，丢掉的输入找不回来。
- **Ruling R-34-5（`gone` 一律不动）**——沿批 N 三十一级 Ruling R-31-1：会话失效由页面自己的读分流到登录页，外壳再起一次导航只会抢在它前面。建文档时探到 `gone` 的文档之后探到 `on` / `off` 重载——`on` 是既有行为，`off` 是 Ruling R-34-3 的自然结果（`built !== "off"`）。只剩轮询的页面是批 B 的条目。
- **Ruling R-34-6（`face` 仍只在建文档时写）**——让路期间文档停在建文档时的身份形态下（`profile` 也不换：换人那一支不落档案），下一次回到本页拿建文档时的结论再比。同一个人只换档案那一支不变。
- **Ruling R-34-7（轮询区分夹具的做法）**——包 `setInterval` 与 `fetch`：轮询那一拍发起的 `/api/stats` 读带标记头，替身单独计数（`bag.polls`）、不进 `bag.reads`，断言的取数不用改；不改产品的轮询、不给夹具加关闭轮询的开关（那会使相位面永远测不到）。只装在外壳段的主文档上。
- **Ruling R-34-8（断言改名与预登记）**——断言名改了的，预登记里按「新名 ↔ 旧名」映射钉命中数（沿 Ruling R-33-8）。
- **Ruling R-34-9（旧变异的重跑范围）**——守卫级：旧 47 条整份 + 本批新配，都重跑。浏览器级：落点在本批动过的几处（`checkIdentity` 及其调用处、`shellReturn`、online 处理器）里的旧变异全部重跑——批 N 三十一级浏览器级跑过的 SB3 / SB6 / SB7 / SB8 / SB9 / SB10 / SB11 / SB12 / SB13 / SB14 / SB21 / SB25 / SB28，批 N 三十二级跑过的 SC2 / SC3 / SC4 / SC7，批 N 三十三级跑过的 SD2 / SD4 / SD6（共二十条）；六条升级（SB15–SB19 / SB23——批 N 三十一级只做了守卫级；SB24 不升级，理由见 §四-2）。等价变异不重复（SB27 与 SB25 是同一个变异体；SD8 与 SD2 同款、SD9 的 `throw` 形态与 SC6 同款——后三条只做守卫级）。落点与行为都不变的只跑守卫级：`refreshReviewBadge` 的函数体、门与缺省旗（SB5 / SB20 / SB22、SC1、SD1 / SD3 / SD5 / SD7），两个事件监听的登记行（SB1 / SB2 / SB4），以及本来就只做守卫级的 SC5 / SC6 / SC8–SC10。更早几批落在页面主体（`load` / `refetchOnReturn`）里的那六条（FA1 / FA6 / M1 / VC4 / VC6 / VA12）本批没动它们的落点，不重跑。预期红集在预登记里沿夹具时间线逐条推、先于实跑落盘；推的时候按「变异改的路径」把套件里数同一条路径（`/api/me/profile`、`/api/stats`）的断言全找出来过一遍，不限于「外壳·」一段（批 N 三十二级 §七-1）。
- **Ruling R-34-10（本批属小批，不派整分支终审）**——按 Ruling R-33-10 的四处判据：① 改动落在 `lingtai-server` 的一个面（Web UI 外壳），不动 store 契约 / 迁移 / types / 工具链 / 鉴权 / 写面 / REST 路由 / MCP schema；② 相对上一批是增量，没有新的跨模块接口（`reloadShell` / `shellSoft` 是 `init` 里的局部函数；`selfFace` 与页面模块的接口不变）；③ 看任务审查；④ 看两套变异与门。攒批计数由 1 变 2；其间任务审查出了 Important 及以上、或某道门判决不过，这一批照常派。
- **流程**沿 Ruling R-30-3 / R-31-9 / R-32-5 / R-33-5：规格一笔 → T0 + T1 一笔（修前红读数在未提交的中间状态上取，文件副本留控制目录；main 上每笔提交保持绿）→ 分级门 ∥ 任务审查（一环，自含审查包）→ 守卫级变异 → 浏览器级变异 → 浏览器级全套 → 收口。直接在 main 上做、不派整分支终审，都是按仓库主人 2026-12-26 / 12-27 的话做的（交接清单第三节）。「文书减量」没有做。

## 四、验证计划

### 1. T0 + T1（一笔提交）

- **T0**：`suite-pages.cjs`「外壳·」一段——轮询区分夹具、`settle()` 补齐、断言名两处改准、「在途不另探」加一步网络恢复并改名、新断言八条；`static_ui.rs` 守卫重钉。
- **T1**：`common.js`——`reloadShell`、`checkIdentity(forced)`、`shellSoft`、`shellReturn` 的回调与语言那一行、online 处理器、两段注释。
- **修前红**：守卫先改、产品未改时单跑，预期红在新钉上；套件修前红预期恰 A1、A2、B1、B2、C1、D1、D3 七条红。修后守卫 58 passed，页面套件 dev 形态全绿。〔订正（T0 落地后、T1 提交前）：总条数原按「『外壳·』二十五条 → 三十三条」写成 433，漏了新开的三个页面对象（B1 / B2 / D1 各一份文档）各带一条收尾检查——是 438。实读记在 §六。〕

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

重跑的旧变异二十条（定义与各自的表相同、锚点按 T1 之后的源码重配）：SB3（online 处理器）；SB6 / SB7 / SB13 / SB14 / SB21 / SB25（`shellReturn`；SB27 与 SB25 是同一个变异体，不重复）；SB8 / SB9 / SB10 / SB11 / SB12 / SB28（`checkIdentity` 及其调用处）；SC2 / SC3 / SC4 / SC7、SD2 / SD4 / SD6（`checkIdentity` 里的时刻、探与在途计数）。

六条升级到浏览器级实跑（批 N 三十一级只做了守卫级的那七条里，SB24 不升级——理由见表末），落点与预期要点如下，定义与批 N 三十一级的表相同、锚点按 T1 之后的源码重配：

| 编号 | 变异（批 N 三十一级的定义） | 新行为下的预期（要点；精确红集在预登记） |
|---|---|---|
| SB15 | 建文档的结论不记（建文档分流里的 `face = got;` 删掉，`face` 恒 `unknown`） | 基线里它让回到本页永不探身份面（早退）；本批删了早退，它变成「每次探成都重载」——凡期望不重载的恢复、过了 5 秒的切回与网络恢复都红 |
| SB16 | 建文档的档案不记（建文档分流里的 `profile = p;` 删掉） | 有登录身份的文档每次探到 `on` 都重载（同一个人的判定恒假）——「同一个人、不重载」类断言红 |
| SB17 | 角标不记读成的时刻（`badgeAt = Date.now();` 删掉） | 陈旧度门永远放行——「上一次读成未到 5 秒不读 / 不另读」两条红 |
| SB18 | 建文档时的语言写死（`const builtLang = "zh";`） | 语言核对失效——「恢复时 / 切回时语言在别处切过」两条与 D3 的后半红 |
| SB19 | 身份面的起读时刻不取建文档时刻（`let faceAt = 0;`） | 文档建起 5 秒内的软触发也探——靠真时间不拨时钟的「切回未到 5 秒不探」那一半红 |
| SB23 | 身份面的重载改成条件换行包花括号（`if (built !== "on") { location.reload(); }`） | 有登录身份的文档换了人 / 权限面变了就不重载——「换了人」四条与 A2、D1、D2 红 |

SB24（角标读自己的可见门删掉）**不升级、不实跑**：合成夹具 `reshow` 对 `document.visibilityState` 的覆盖只包住派发那一下（`suite-pages.cjs:454-458`，派完即删），而外壳的两条读排到下一个任务——回调执行时页面又是可见的。这条变异在浏览器级没有能杀它的断言（批 N 三十一级的推断，本批读码核实）；要测得给夹具加「持续的 hidden」手法，记进 §七。

重跑的旧变异与六条升级的精确红集在预登记里推（Ruling R-34-9），实跑之后逐条对照、判决器出判决书；规格 §六 记结果表。

### 3. 守卫变异（只跑 `a_shell_refreshes_on_return`）

旧 47 条整份重跑（钉法变了的条目按新源码重配锚点），加本批新配（预期见控制目录 `sm_judge.py` 的表）。预期全红。

### 4. 分级门与浏览器级全套

- 分级门：`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test -p lingtai-server --all-targets`——预期 58 个测试目标、776 passed / 0 failed / 0 ignored（条数不变：守卫是既有函数，套件断言不在这里计数）。
- 浏览器级全套：`scripts/ui-verify.sh --form both --build`——预期 1375 / 1375（页面套件两种形态各 438 = 上一批 427 + 新断言八条 + 收尾检查三条，OAuth 各 59，控制台各 190，沙箱自检 1；上一批实读 1353 / 1353）。
- 全量 `scripts/test-all.sh` 不跑：本批只动 `static/` 与守卫 / 套件，按 `docs/testing.md` §3.7 不触发（验收分级，仓库主人 2026-12-22 指示）。

## 五、对比业界成熟做法

产品事实取自一手出处（取页记录 `/tmp/lt-n34-ctrl/benchmarks.md`，2026-12-27 取页；引文经取页工具转录，逐字以页面原件为准）。

| # | 产品做法 | 本仓现状（基线） | 差距 | 修正 |
|---|---|---|---|---|
| 1 | TanStack Query v5 `useQuery` 的 `refetchOnReconnect`：「Defaults to true … If set to true, the query will refetch on reconnect if the data is stale.」——网络恢复是缺省的重验触发面 | 外壳的身份面只在恢复与切回两个触发面上探，网络恢复只读角标（§一-1） | 同一份外壳在三个触发面上口径不一，页面主体的 `refetchOnReturn` 早已三个触发面同一口径 | 网络恢复那一路走 `shellSoft`：角标与身份面同一道门（§二-1） |
| 2 | 同一份文档的 `refetchOnWindowFocus`：「Defaults to true … the query will refetch on window focus if the data is stale.」——切回与网络恢复两个触发面同一道陈旧度门；`refetch` 的 `cancelRefetch`：「When set to false, no refetch will be made if there is already a request running.」——在途时有不去重的选项 | 本仓外壳两条读的在途门是批 N 三十三级加的 | 没有差距；本批只把网络恢复那一路也接进这道门 | 不动 |
| 3 | MDN `Window: beforeunload event`：草稿保护的主流是浏览器原生的离开确认框——「The main use case for this event is to trigger a browser-generated confirmation dialog that asks users to confirm if they _really_ want to leave the page … This is intended to help prevent loss of unsaved data.」同页：「Require sticky activation for the dialog to be displayed.」「The `beforeunload` event is not reliably fired, especially on mobile platforms.」 | 页面主体的 soft 票遇草稿让路（批 N 二十八级）；外壳的重载不让路（§一-5） | 外壳自己发起的重载会丢草稿，而页面主体同样情形下是让路的 | 让路（`reloadShell`）。不取对话框：① 页面模块没有登记 `beforeunload` 的先例，加它要逐页面登记与撤销——跨二十一个页面模块的面，不属小批；② 移动端不可靠（上引）；③ 本仓让路的口径是静默（批 N 二十八级 §三-4）。记进 §七（要不要在让路时提示） |
| 4 | 账号切换之后界面怎么跟上：没取到一手出处（Firebase 那页取页失败，见取页记录第 3 条）——不引 | 换了人整页重载 | — | — |

## 六、门与审查链

（收口时填：修前红、分级门、守卫级与浏览器级变异、浏览器级全套、任务审查与补核、裁定处置。）

## 七、后续账

（收口时随读数与审查链成文。已知的候选，收口时逐条对码后定：重载让路时要不要提示；用户手动离开 / 刷新时的草稿保护〔`beforeunload`，页面模块的面〕；批 B「`api()` 的 401 分流」；跨标签页实时同步〔不排〕；外壳的读比页面晚一个任务的间隔〔不排〕。）
