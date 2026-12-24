# 批 N 二十四级：四个详情页的加载收进共用助手——三个姊妹详情页的首次加载空态（detail-pages-first-load）

> 状态：在飞（2026-12-24；分支 `detail-pages-first-load`，基线 main `ecd2099e`——批 N 二十三级的合并点收口；未合并、未推送）
> 主题：会话、交接单、用户三个详情页与批 N 二十三级改造前的记忆详情页同形——首次加载失败（行的 id 不存在、没有读权、服务端答错）时页面主体停在骨架上、只有顶部一条错误横幅；URL 没带定位参数时页面主体空白；动作之后的重读失败同样停在骨架上。会话详情页另有一处：溯源指针所指的会话行已不在库中时端点答 200 + `status=missing`，页面照常渲染一张空卡片、没有一句说明。本批把上一批落在记忆详情页里的失败出口与空态选文案抽成 `common.js` 的两个共用助手，三个姊妹详情页接上，记忆详情页改走助手（行为不变）；指针缺行出一句说明的空态。只动前端与验证脚本。13 个列表页模块的同形出口另批接。
> 来源：批 N 二十三级规格 `docs/specs/2026-12-24-detail-first-load.md` §七-1（三个姊妹详情页）、§七-2 的前半（共用助手）。

## 一、事实（落笔前逐一核过——批次控制目录的 `spec_facts.py` 对着源码断言行号与字面；行号取自基线 main `ecd2099e`）

1. **三个姊妹详情页的加载**：`static/js/transcript-detail.js:53-73`、`handoff-detail.js:23-36`、`user-detail.js:17-32`——第一句 `if (!id) return;`（用户详情页是 `if (!username) return;`）；`state.loading = true; render();` 画骨架；`await guard(async () => { 取数；写 state；state.loading = false; render(); })`；`guard` 返回后只有一句 `if (state.loading) state.loading = false;`。
2. **失败路径**：主读抛出时回调在 `state.loading = false` 之前中断——`guard`（`static/js/common.js:547-555`）只做 `banner(e.message)`；出口只复位不渲染，`#page-body` 停在骨架上。`render()` 的「未找到」分支（`transcript-detail.js:98`、`handoff-detail.js:58`、`user-detail.js:41`）在前两个页面上走不到；用户详情页只在「令牌清单读成功、用户清单里却没有这个用户名」的竞态下走得到（`user-detail.js:26`）。
3. **没带定位参数**：`reload()` 第一句就返回；`#page-body` 是 `init()` 生成的空 `<div>`（`common.js:498`）；副标题是 `tr.missing.id` / `hdo.missing.id`（「缺少编号参数」）、`usr.missing.username`（「缺少用户名参数」）。
4. **错误对象**：`static/js/api.js:26-39`——非 2xx 抛 `ApiError`（带 `status`，`message = "HTTP <status> <error>"`）；401 分流跳 `/login` 并抛不带 `status` 的普通 `Error`。
5. **三个端点的应答码**（读码）：
   - `GET /api/transcripts/{id}`（`src/api/transcripts.rs:429-540`）：行 id 径——无行与他人行同答 404（文案 `transcript <id> not found`，`:328-334`）；指针径缺 `owner` → 400；本人 owner 的指针解析无行 → **200 + `status=missing`**、内容键全 null（`:511-513`、`:307-323`）；他人 owner 的解析无行 → 404。页面对 `status=missing` 没有分支——照常渲染一张卡片：卡片头回落 `tr.emptycell`「（空）」、正文是空的 `<pre>`（`transcript-detail.js:97-154`）。MCP 对同一形态给消费方的说明是「指针所指会话行已不在库中，无法回溯原文」（`crates/lingtai-mcp/src/source_view.rs:19`）。
   - `GET /api/handoffs/{id}`（`src/api/handoffs.rs:429-460`）：无行与不可见同答 404（`:457`）。
   - `GET /api/users`、`GET /api/users/{u}/tokens`（`src/api/users.rs:173-187`、`:496-514`）：非超管 403（`crates/lingtai-identity/src/guard.rs:100-102`）；用户不存在时令牌清单答 404（`get_target_user`，`users.rs:160-170`）。
6. **主读之外的并行请求不拖垮加载**：会话与交接单详情页的 `Promise.all` 里另有 `app.people()`（`common.js:588-597`）——它内部的四个来源全部吞错（`selfFace` `:523-539`、`adminUsers` `:564-565`、`peersNames` `:580-585`、`loadScopeNames` `scope.js:49-57`），`Promise.all` 只因主读抛出而拒绝。用户详情页的两个读都是主读（`user-detail.js:23-24`）。
7. **重读入口**：交接单详情页两处（`handoff-detail.js:144` 改派 / 婉拒的表单提交之后、`:154` 其余动作之后），用户详情页四处（`user-detail.js:114` 编辑、`:128` 重置令牌、`:140` 停用 / 启用、`:152` 吊销令牌），会话详情页只有首次加载（`:162`；提炼产出卡 `loadRels()` 失败静默，`:78-88`）。重读失败时基线同样停在骨架上——旧行已被重读开头的骨架换掉。
8. **记忆详情页的现行写法**（批 N 二十三级；`memory-detail.js:146-180`、`:191`）：回调里 `try/catch` 记下 `state.loadError` 再上抛，成功路径清掉它，`guard` 返回后 `if (state.loading) { state.loading = false; render(); }`；`render()` 按 `!state.loadError || state.loadError.status === 404` 在 `mem.notfound` / `mem.loadfail` 之间选。源码标记守卫 `tests/static_ui.rs:2335-2394` 钉着这段字面；取数次序另有守卫钉着（先版本链、后行）。
9. **同形模块**：`if (state.loading) state.loading = false;` 在 16 个页面模块里各恰一处——四个详情页与 13 个列表页（acl / audit / entities / handoffs / memories / profile / review / search / stats / system / transcripts / users / webhooks）；列表页的加载函数与详情页同形（如 `users.js:17-26`、`system.js:156-172`）。
10. **i18n**：`tr.notfound`（「未找到该会话记录」/ "Transcript not found"）、`hdo.notfound`、`usr.notfound`、`mem.notfound`、`mem.loadfail`（「加载失败」/ "Failed to load"）两表都在；`common.*` 主段在 `i18n.js:51-73` / `:1104-1126`。键集守卫（`tests/static_ui.rs:370-446`）只认静态 `t("…")` 引用，字典键零消费面即死键。
11. **套件**：控制台套件（`scripts/ui-verify/suite-console.cjs`）建过用户、会话、交接单并打开过三个详情页（`:170`、`:192`、`:2003`、`:2035`、`:2065`、`:2133`、`:2166`）；页面套件只在鉴权关闭段用不存在的 id 打开过会话 / 交接单详情（`suite-pages.cjs:2973-2992`）——等待条件「`#page-body` 有子元素且没有 `.lt-spinmask`」在现形态下要等满 15 秒才放弃（按代码形态的推断，没有运行），那个浏览器上下文带英文 cookie（`:2957`）。

## 二、设计

零后端改动、零契约改动：`common.js` 两个共用助手、四个详情页接线、三个 i18n 键（新两个、退役一个）、浏览器流程、一道源码标记守卫改写。

1. **共用加载助手** `app.load(state, render, fn)`（`common.js` 的 `init()` 内，`guard` 之后）：
   ```js
     // 页面取数的骨架：画骨架 → guard 包住 fn → 成功后清掉记下的错误、复位并渲染；fn 抛出时记下错误
     // 再上抛，guard 返回后仍 loading 就复位并重渲染——页面没有行时出空态，仍有旧行时把骨架换回旧行
     const load = async (state, render, fn) => {
       state.loading = true;
       render();
       await guard(async () => {
         try {
           await fn();
         } catch (e) {
           state.loadError = e;
           throw e;
         }
         state.loadError = null;
         state.loading = false;
         render();
       });
       if (state.loading) {
         state.loading = false;
         render();
       }
     };
   ```
   - `fn` 只取数、把结果写进 `state`；复位 `loading` 与成功后的渲染由助手做。`state.loadError` 由助手独管（失败置、成功清），页面只在 `render()` 里读它。
   - 这是上一批记忆详情页内联写法的逐句抽出：清错、复位、渲染的次序不变。13 个列表页的同形出口下一批接（§七）。
2. **空态文案助手** `emptyState(err, notFound, loadFail)`（`common.js` 模块级导出）：没有错误对象或 `status === 404` → `notFound`，其它 → `loadFail`；返回 `<div class="lt-empty">…</div>`。两句文案由页面用静态 `t("…")` 传入（键集守卫只认静态引用）。
3. **四个详情页接上**：
   - 记忆详情页：`reload()` 改走 `load`（没有 id 的分支、`state.openDiff = null` 在画骨架之前、先版本链后行、两处赋值都不变）；`render()` 的空态改用 `emptyState`。
   - 会话详情页：没有 id → 复位并渲染；`state.d` 写入 `fn`；`loadRels()` 挪到 `load` 返回之后、只在取到行时调；`render()` 对 `status === "missing"` 出一句说明的空态（新键 `tr.norow`），其余没有行的情形走 `emptyState`。
   - 交接单 / 用户详情页：没有定位参数 → 复位并渲染；取数进 `fn`；`render()` 的空态走 `emptyState`。用户详情页「令牌清单读成功、清单里却没有这个用户名」照旧是「未找到该用户」（没有错误对象）。
4. **i18n**：新键 `common.loadfail`（「加载失败」/ "Failed to load"）、`tr.norow`（「指针所指的会话行已不在库中，无法回溯原文」/ "The session row this pointer refers to is no longer in the store, so the raw transcript cannot be shown"）；`mem.loadfail` 两表退役，记忆详情页改引 `common.loadfail`。
5. **浏览器流程**（控制台套件末尾新增一段；页面套件鉴权关闭段补断言）：
   - 会话详情页：首次加载 404（不存在的 id，真实应答）→「未找到该会话记录」、骨架不在、横幅带 `HTTP 404`；500（把行读应答改写一次）→「加载失败」、横幅带 `HTTP 500`；指针缺行（真实 200 + `missing`）→ `tr.norow` 那句、没有横幅；没带 id →「未找到该会话记录」、没有横幅、副标题「缺少编号参数」。
   - 交接单详情页：404 / 500 / 没带 id 三条同上（文案「未找到该交接单」）；撤单之后的重读被改写成 500 一次 → 骨架换回旧行（操作行仍在、不出空态）、横幅带 `HTTP 500`，服务端那一张已是撤单态。
   - 用户详情页：不存在的用户名（真实 404）→「未找到该用户」；令牌清单 500（改写一次）→「加载失败」；非超管打开（真实 403）→「加载失败」、横幅带 `HTTP 403`；没带用户名 →「未找到该用户」、副标题「缺少用户名参数」；吊销令牌之后的重读被改写成 500 一次 → 骨架换回旧行，服务端那枚令牌已吊销。
   - 英文：交接单详情页 500 的空态是 "Failed to load"；页面套件鉴权关闭段的两处断言英文 404 空态（"Transcript not found" / "Handoff not found"）。
6. **源码标记守卫**（`tests/static_ui.rs`）：上一批那道守卫改写——钉助手本体的失败出口与「记下错误再上抛」、`emptyState` 的判据；四个详情页各钉三样：加载经 `load`、没有定位参数的分支复位并渲染、空态文案经 `emptyState`（会话详情页另钉 `missing` 分支）；三个键的两表字面。

## 三、边界

- 不动 `guard`、`api()`；401 的分流（跳登录页）不变——跳转前出「加载失败」加横幅「未登录（跳转登录页）」是既有形态（上一批 §七-4）。
- 不加重试 / 返回列表入口，不把错误原因并进空态（原因在横幅里）——待仓库主人裁定（上一批 §七-3）。
- 13 个列表页模块本批不接（§七）；`reload()` 不序号化、重读仍先画骨架（上一批 §七-7、§七-6）。
- 指针缺行只改呈现：端点的分层语义（200 + `missing` 区别于 404）不动。
- 记忆详情页只做等价改写——行为、取数次序与上一批的浏览器流程都不变。

## 四、验收口径（读数在 §六；分级见 `docs/testing.md` §3.7）

- TDD：浏览器套件新断言先红后绿。修前读数同时是 §一 事实的运行证据（停在骨架上、空卡片、空白）。源码标记守卫与实现同笔、没有单取红灯，判别力由对着变异体实跑证。
- 受影响 crate：`cargo test -p lingtai-server --all-targets`（`static_ui` 的键集守卫与源码标记守卫在内）；fmt、clippy。
- 浏览器级：`scripts/ui-verify.sh` 全套带 `--build`（动了 `static/`）。
- 变异核验（前端变异，原定九条）：助手四条——失败出口去掉、失败不记错误、空态恒「未找到」、空态恒「加载失败」，每条在页面套件与控制台套件里都要被杀（两个套件各自拦得住助手的回归）；三个姊妹页各一条（没有定位参数的分支回到直接返回）；会话详情页一条（`missing` 分支去掉）；记忆详情页一条（加载不经助手、回到只复位不渲染）。守卫变异对着变异体实跑。实际跑的条数与读数见 §六。
- 不跑：全量门（没有动 store 契约 / 迁移 / types / 工具链）、accept-m3、真模型行为门。

## 五、对标（原句经 curl 取页核对，2026-12-24；页存批次控制目录 `refs/`，不入库）

- **Next.js App Router**（`nextjs.org/docs/app/api-reference/file-conventions/error`、`…/loading`、`…/not-found`，三页均 HTTP 200）：加载、错误、未找到是三种路由级的约定文件，由框架按路由段套用。error.js："An error file allows you to handle unexpected runtime errors and display fallback UI."、"In the component hierarchy, error.js wraps loading.js, not-found.js, page.js, and nested layout.js files in a React error boundary."；loading.js："The special file loading.js helps you create meaningful Loading UI with React Suspense. With this convention, you can show an instant loading state from the server while the content of a route segment streams in. The new content is automatically swapped in once complete."；not-found.js："The not-found file renders UI when the notFound function is thrown within a route segment."，其参考实现带一个返回首页的链接（`<Link href="/">Return Home</Link>`）。
- **TanStack Query**（`tanstack.com/query/latest/docs/framework/react/guides/important-defaults`，HTTP 200）："Queries that fail are silently retried 3 times, with exponential backoff delay before capturing and displaying an error to the UI."
- **对照**：主流框架把「加载中 / 出错 / 没找到」做成一处实现、按路由复用，页面只声明取数——对应本批的 `load` 与 `emptyState`：失败出口与选文案各只写一遍，页面模块只留取数与「没有行」的分支。Next.js 的参考空态自带出路、TanStack 缺省带退避重试——这两样本仓都还没有，挂在待裁（上一批 §七-3）；本批不擅自加。

## 六、门与审查链

（过程记录随批次滚动；收口时整段换成终态成文。）

## 七、后续账

（收口时填。）
