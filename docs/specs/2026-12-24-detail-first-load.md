# 批 N 二十三级：详情页首次加载的空态与两条读之间的写（detail-first-load）

> 状态：已开工（2026-12-24；分支 `detail-first-load`，基线 main `a911b7d0`——规格在分支上，实现、用例与文档随动随后提交；未合并、未推送；门与审查的读数见 §六）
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
   - 行读成功后清掉记下的错误：之后某次重读失败而页面仍有旧行时不渲染空态——旧页面照常留着、横幅报错，与既有的「留在旧页面上的行点回滚」同口径。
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

**过程记录（2026-12-24 开工）**——规格落笔；实现、用例与门读数随后滚动进来，收口时整段换成终态成文。

## 七、后续账

（收口时填。）
