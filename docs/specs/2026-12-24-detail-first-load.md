# 批 N 二十三级：详情页首次加载的空态与两条读之间的写（detail-first-load）

> 状态：已开工、审查链进行中（2026-12-24；分支 `detail-first-load`，基线 main `a911b7d0`——实现、用例与文档随动在分支上、未合并、未推送；门与审查的读数见 §六）
> 主题：详情页有三处呈现缺口。其一，首次加载时行读失败（行的 id 不存在、已被清除，或服务端答错），页面主体停在骨架上、只有顶部一条错误横幅——`render()` 的「未找到」分支在失败路径上走不到。其二，URL 没带 `id` 时页面主体是空白（只有副标题一句「缺少编号参数」）。其三，浏览器套件没有钉住「写落在版本链读之后、行读之前」这条设计降级路——回滚面的前置条件在那里表现为一次假过期的重读（安全侧：换不到「旧行 + 新令牌」的悄悄撤回）。本批只动前端与验证脚本：行读失败且页面没有行可显示时渲染空态（404 →「未找到该记忆」；其它错误 →「加载失败」，原因在横幅里），没有 id 时同样出空态；套件补那条流程。
> 来源：批 N 二十一级 §七-9（详情页首次加载时行读答 404 停在骨架 + 横幅）、§七-10（浏览器套件可选的第三条流程），`docs/specs/2026-12-23-rollback-precondition.md`。单批无姊妹。

## 一、事实（落笔前逐一核过；行号取自基线 main `a911b7d0`）

1. **加载**：`crates/lingtai-server/static/js/memory-detail.js:146-164` `reload()`——第一句 `if (!id) return;`；`state.loading = true` 后 `render()` 出骨架；`guard(async () => { 先取版本链（失败静默成空数组）、再取行；`state.vers = vers; state.loading = false; render(); })`；`guard` 返回后只有一句 `if (state.loading) state.loading = false;`。
2. **失败路径**：行读抛出时回调在 `state.loading = false` 之前中断——`guard`（`static/js/common.js:547-555`）只做 `banner(e.message)`；`reload()` 把 `loading` 复位但不重渲染，`#page-body` 停在 `render()` 开头画出的骨架上（`memory-detail.js:167-171`）。`render()` 的 `!state.m` 分支（`mem.notfound`，`:173`）没有任何调用路径能走到——`render()` 被调用时 `loading` 为 false 就必然已有行。
3. **错误对象**：`static/js/api.js:8-39`——非 2xx 抛 `ApiError`（`status`；`message = "HTTP <status> <error>"`）；401 分流跳 `/login` 并抛不带 `status` 的普通 `Error`。
4. **没有 id**：`reload()` 第一句就返回；`#page-body` 是 `init()` 生成的空 `<div>`（`common.js:498`），副标题是 `mem.missing.id`（「缺少编号参数」/「Missing id parameter」）。
5. **既有守卫**：`crates/lingtai-server/tests/static_ui.rs:2296-2321` 钉 `reload()` 的取数次序（先版本链、后行，不并行）与「`state.m = ` / `state.vers = ` 各恰一处赋值」——本批不得破坏。
6. **套件**：`scripts/ui-verify/suite-pages.cjs` 归档面段有三条回滚流程——确认之前被改过（`:1117-1176`，409）、加载时两次读之间落写（扣链读，`:1178-1222`，200）、弹框期间页面重读（扣 PATCH 应答，`:1224` 起，409）。扣请求用 `dpage.route(<glob>, handler)`；有意制造的 4xx / 5xx 应答先 `allow4xx.add(路径)`、用完即撤（「无 4xx-5xx」守卫）；`openDetail`（`:658-661`）等 `.actions-row` 出现——行读失败的流程不能用它。
7. **缺的那条流程**：写落在版本链读之后、行读之前。现有「两次读之间落写」那条里，写落在链读被放行之前——页面取到的是写之后的链与行；「令牌旧、行新」这个窗口没有任何用例走到。
8. **i18n**：`mem.notfound`（「未找到该记忆」/「Memory not found」，`static/js/i18n.js:254` / `:1306`）；没有「加载失败」类键（`api.opfail` 是「操作失败：{msg}」，说的是操作不是加载，`:75`）。

## 二、设计

零后端改动、零契约改动；前端一处分支、两个 i18n 键、四条浏览器流程、一道源码标记守卫。

1. **加载失败的呈现**：`reload()` 传给 `guard` 的回调把失败记下来再上抛（`guard` 照常弹横幅）；`guard` 返回后若 `loading` 仍为 true（失败），复位并在**页面没有行可显示时** `render()`。
   - `render()` 的空态按记下的错误选文案：`status === 404` → `mem.notfound`；其它（403 / 5xx / 网络 / 跳登录前的那个错）→ 新键 `mem.loadfail`（「加载失败」/「Failed to load」）。原因在顶部横幅里（`guard` 写的服务端文案），空态不重复它。
   - 行读成功后清掉记下的错误——状态卫生（`loadError` 只描述最近一次加载的结果；页面有行之后走不到空态分支，这一句不改变画面）。之后某次重读失败而页面仍有旧行时不渲染空态（失败出口只在 `!state.m` 时 `render()`）：旧页面照常留着、横幅报错，与既有的「留在旧页面上的行点回滚」同口径。
2. **没有 id**：`reload()` 开头改成 `state.loading = false; render(); return;`——空态用 `mem.notfound`（URL 不完整，没有「这一条」可找）。副标题的「缺少编号参数」不变。
3. **套件**（`suite-pages.cjs` 归档面段，接在「弹框期间页面重读」那条之后）：
   - 首次加载行读 404（不存在的 id，真实应答）：页面主体是空态、文案「未找到该记忆」；骨架不在；顶部横幅带 `HTTP 404`。
   - 首次加载行读 500（把行读应答改写成 500）：空态文案「加载失败」；骨架不在；横幅带 `HTTP 500`。
   - 没有 id（`/app/memories/detail`）：页面主体是「未找到该记忆」的空态。
   - 两条读之间的写落在链读之后：行读请求到达时先扣住、经接口置顶这条行（落一条快照）再放行——页面取回的是置顶之后的行（置顶按钮是「取消置顶」）；点「恢复」→ 确认框列上置顶位的撤回、请求带页面看到的旧快照号 → 服务端答 409、什么都不写 → 页面提示并重读本行；行仍是归档态、置顶留在行上、版本链没有多出回滚那一条。
4. **源码标记守卫**（`static_ui.rs`）：`reload()` 里 `guard` 返回之后有失败出口（复位 `loading`、`!state.m` 时 `render()`）；没有 id 的分支复位 `loading` 并渲染；`render()` 的空态按 `status === 404` 选键，两个键都是静态 `t("…")` 引用（键集守卫只认这一种）；i18n 两表各有 `mem.loadfail`。

## 三、边界

- 不加重试按钮，不把错误原因并进空态（原因在横幅里）。
- 重读失败时页面仍留着旧行（不清空、不出空态）。
- 版本链读失败照旧静默成空数组（回滚入口因无链不出）；本批不动。
- 不动 `guard`、`api()` 与别的页面——列表页各自的首次加载失败呈现另账。
- 401 的分流（跳登录页）不变。

## 四、验收口径（读数在 §六；分级见 `docs/testing.md` §3.7）

- TDD：浏览器套件新段先红后绿；源码标记守卫先红后绿。
- 受影响 crate：`cargo test -p lingtai-server --all-targets`（`static_ui` 的键集守卫与源码标记守卫在内）；fmt、clippy。
- 浏览器级：`scripts/ui-verify.sh` 全套带 `--build`（动了 `static/`）。
- 变异核验（前端变异，页面套件）：失败出口去掉、空态文案恒「未找到」、空态文案恒「加载失败」、没有 id 的分支去掉。
- 不跑：全量门（没有动 store 契约 / 迁移 / types / 工具链）、accept-m3、真模型行为门。

## 五、对标（原句经 curl 取页核对，2026-12-24；页存批次控制目录 `refs/`，不入库）

- **GitHub**（`github.com/<不存在的仓库>`，HTTP 404）：`<title>Page not found · GitHub · GitHub</title>`，页面插图 alt「404 "This is not the web page you are looking for"」。
- **GitHub Docs**（`docs.github.com/en/<不存在的页>`，HTTP 404）：`<title>404 - GitHub Docs</title>`，正文「Page not found.」。
- **GitLab Docs**（`docs.gitlab.com/<不存在的页>/`，HTTP 404）：`<title>404 Page not found | GitLab Docs</title>`，正文「Page not found」。（gitlab.com 主站的 404 页取页时被拦在反爬校验上〔HTTP 403〕，没有取到，不引用。）
- **对照**：三家对「这一页不存在」都是一张明确的空态页加 404，没有停在加载态或只给一条错误条的。本批取的正是这一点：首次加载失败给一个说得出状态的空态、原因另报。5xx 的呈现三家没有取到样本——空态文案区分 404 与其它失败是本批自己的选择（「未找到」对 403 / 5xx 会误导）。

## 六、门与审查链

**过程记录（2026-12-24 滚动；收口时整段换成终态成文）**——按验收分级（`docs/testing.md` §3.7）：本批只动前端、验证脚本与文档，没有动 store 契约签名 / 迁移 / types / 工具链，**不跑全量门**；受影响 crate 的全部测试目标、fmt、clippy、浏览器级全套与前端变异核验照做。读数都在批次控制目录（不入库），关键数字由脚本从读数文件取并当场断言后抄在这里。

1. **提交链**（基线之后 5 笔，单线）：规格 `cf889be4`、前端与套件 `245666f7`、文档随动 `040a961a`、守卫注释改准 `75cd3719`（自查：一句注释给「行读成功后清掉 loadError」写的理由不成立，只动注释）、过程滚动（本提交，哈希见收口成文）。
2. **TDD**（源码树形态的页面套件，`scripts/ui-verify.sh --form dev --suite pages`）：套件先落、实现未动 → 218 / 222（`ui-t1-red.out`，HEAD `cf889be4` + 未提交 1——只有套件）——四红都是首次加载的空态断言：行读答 404 与被改写成 500 时页面停在骨架上（`skeleton:2`、只有顶部横幅），URL 没带 id 时页面主体空白（`skeleton:0`、没有横幅、副标题照旧），英文下取不到空态文本；回滚的三条新流程修前即绿——设计降级路本来就通，判别力由第 6 条的变异 FM6 证。实现、i18n 与源码标记守卫落地后 222 / 222（`ui-t1-green.out`，同一 HEAD + 未提交 4）：回滚新流程的读数是版本链读到 2 条、页面取回的行已置顶（置顶 200），确认框列上「置顶位回到归档前」，请求带 `expected_latest_version: 2`、答 409，提示「这条记忆在你确认期间被改过，没有回滚。已重新读取，请核对后再试。」并重读，之后行仍是 archived、置顶留在行上、链 3 条。
3. **源码标记守卫** `a_failed_first_load_renders_an_empty_state_instead_of_the_skeleton`（`tests/static_ui.rs`，与实现同笔、没有单取红灯）：`static_ui` 48 / 0（`t1-t1-static.raw`，HEAD `cf889be4` + 未提交 4）。判别力对着变异体实跑（直接跑已编好的 `static_ui` 二进制 `static_ui-5823bd746d87c46d`——它运行时读 `static/js` 源码、改 `.js` 不经 cargo，由 `t1-cmt-static.raw` 那一次 `cargo test --test static_ui` 编成〔07:59:32〕；`sm-baseline.out` 基线 48 / 0，`sm-FM1..4.out`，HEAD `75cd3719` + 未提交 1）：FM1 → 47 / 1（红在新守卫（`static_ui.rs:2354`））、FM2 → 46 / 2（红在新守卫（`static_ui.rs:2386`）与 `i18n_js_keys_bidirectional_guard`（`static_ui.rs:445`））、FM3 → 46 / 2（红在新守卫（`static_ui.rs:2386`）与 `i18n_js_keys_bidirectional_guard`（`static_ui.rs:445`））、FM4 → 47 / 1（红在新守卫（`static_ui.rs:2377`））——FM2 / FM3 的变异体只引用两个键里的一个，另一个成了死键。
4. **受影响 crate 的全部测试目标**（`cargo test -p lingtai-server --all-targets`；`t1-tip1-server.raw`，读自 `040a961a`、工作树干净，2026-12-24 07:27:24 → 2026-12-24 07:33:31）：58 个目标 **766 / 0 / 0**、rc=0——上一批尖端的 765 加本批的源码标记守卫 1 条；没有 FAILED / ignored 行、没有 skip-warn。clippy（workspace、`-D warnings`）与 fmt（`cargo fmt --all -- --check`）在 T1 时点与尖端上各一次，都 rc=0（`lint-t1-clippy.raw` / `fmt-t1.raw` / `lint-tip1-clippy.raw` / `fmt-tip1-fmt.raw`）。其后的 `75cd3719` 只改 `tests/static_ui.rs` 的一句注释——动了的面重跑：`static_ui` 48 / 0（`t1-cmt-static.raw`）、fmt rc=0（`fmt-cmt-fmt.raw`）；它不进二进制、不进静态资产，本条与第 5、6 条的读数仍取自 `040a961a`。
5. **浏览器级全套**（`scripts/ui-verify.sh --build`，两种交付形态 × 三套件 + 沙箱自检；`ui-full1.out`，被测 = HEAD `040a961a`、工作树干净，2026-12-24 07:33:56 → 2026-12-24 07:38:31）：**891 / 891**、rc=0——上一批的 877 加页面套件新断言 7 条 × 两种形态（首次加载 4 条〔404 / 500 / 没带 id / 英文 404〕+ 回滚新流程 3 条）。
6. **浏览器级前端变异**（`fm.sh`：核工作树干净 → 落变异〔每处锚点恰一次〕→ 源码树形态的 pages 套件 → 复原 → 核干净；`ui-fm-FM1..6.out`，被测 = HEAD `040a961a` + 未提交 1；判决 `fm-verdict-040a961a.md`——被杀 = 套件 rc≠0 且红在预期的那条断言上，另红须与登记的同源断言逐条一致）：6 条全部 killed——FM1 加载失败出口去掉（回到只复位不渲染） → 219 / 222（红在 404 那条，另红 500 那条、英文 404 那条）；FM2 空态文案恒「未找到」 → 221 / 222（红在 500 那条）；FM3 空态文案恒「加载失败」 → 219 / 222（红在 404 那条，另红 没带 id 那条、英文 404 那条）；FM4 没有 id 的分支回到直接返回（页面主体留空白） → 221 / 222（红在 没带 id 那条）；FM5 回滚 409 之后不出提示、不重读（照常上抛） → 219 / 222（红在 本批回滚流程那条，另红 既有的 409 流程那条、弹框期间重读那条）；FM6 reload() 里先取行、再取版本链（令牌晚于它所对照的那次行读） → 218 / 222（红在 本批回滚流程那条，另红 既有流程的前置断言、既有流程的确认断言、本批流程的后果断言）。FM6 之下既有流程的读数是确认框正文没有「置顶位回到归档前」、请求带着置顶之后的令牌 `3`、回滚答 200：用户没看到的那次置顶被撤掉，正是「令牌不得晚于它所对照的那次行读」要防的那条路；本批流程在同一条变异之下回滚答 200、出「已恢复」、没有重读。
7. **审查链**：任务审查进行中（审查包 `a911b7d0..` 本提交）；整分支终审、定向复审与收口随后——读数出来后补在这里，收口时整段换成终态成文。

## 七、后续账

（收口时填。）
