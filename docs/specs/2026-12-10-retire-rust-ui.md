# Rust 版 UI 退役：记忆图谱 / 导出两页移植与 SSR 面收口（2026-12-10）

> **后续批次索引**：§四 = 静态资源编译期内嵌 + 两处小修；§六 = OAuth 同意页迁入静态工作台（服务端自此不渲染任何 HTML）；§八 = 字典重复键清理 + 浏览器级验证脚本入库；§七 = 全量门读数；§九 = 个人设置面的两种非正常身份形态（bootstrap 无档案 + 鉴权关闭）。

**性质**：2026-12-10 会话产出——先做 Web 端二阶/三阶影响推演（结论：Rust SSR 页面与静态工作台双栈并存是最大的长期维护成本来源之一），随后按用户指令清理 Rust 版 UI。**分支** `retire-rust-ui`（本地）。**裁定链**：①「Rust 自身的 UI 版本已经废弃了，清理掉」②「先移植再删」（无静态替代的两页先移植后删）③其余取设计默认，偏离逐条记在 §二。

## 一、范围与裁决

| # | 对象 | 裁决 | 理由 |
|---|---|---|---|
| 1 | `/graph`（记忆邻域 SVG 页）、`/ui/export`（导出表单页） | **先移植再删**：静态页 `/app/graph`、`/app/export`；数据面 `GET /api/graph`（既有）+ 新增 `GET /api/export`（原 `/ui/export/download` 摘线，超管门不变） | 用户裁定；两页是 Rust 版仅存的无静态替代的功能面 |
| 2 | `/graph/entities` | 直接删 | 实体图谱邻域已由静态 `/app/entities` 承载 |
| 3 | `ui.rs` 其余（`page_named` 壳、内嵌 `app.css`、图谱/导出页面渲染） | 删——模块只剩 `/` 重定向、`/static`、`/app` 三条路由与壳页换译 | 仅服务上述页面 |
| 4 | `GET /login`（未配 LDAP 时的 token 提示页） | **Rust 渲染 → 303 `/app/login?notice=token`**（静态提示模式） | Rust 版最后一张内容页；golden 快照测试换为分流断言 + 静态页锁——**有意的契约修订** |
| 5 | OAuth 同意页（`lingtai-identity` `oauth.rs` 的 `page()`） | **首批不动**（旧 `static/app.css` 仅为它保留）→ 同日经用户裁定迁入静态工作台，见 §六 | 零 JS 同意页在 identity crate（不依赖 serve）、与登录会话耦合，迁移需单独裁定 |
| 6 | 字典 `locales/ui.yml` | 73 键 → 29 键（21 条壳页 title + 8 条登录文案），加死键守卫 | 其余键只被删掉的页面消费 |

## 二、落地中的偏离与发现

- **图谱页缺省 scope 偏离 Rust 原版**：取种子记忆自身 scope（显式 `scope` 参数优先）。原版缺省是本人 personal scope——种子在共享库时会查出一张空图。服务端的 Reader 门与行级可见过滤不变。
- **移植规格对齐原版**：固定节点框 132×40、标签按 12 码点截断（完整标题在悬停浮层）、描边按跳数强调（2.0/1.0、1.5/0.8、1.2/0.55）、角度自正上方顺时针、环内按 id 升序。环半径由固定 130/250 改为随环内节点数自适应（cytoscape `concentric` + `avoidOverlap`）。
- **cytoscape concentric 分层陷阱**：库只在「与本层首节点的值差 ≥ `levelWidth`」时开新层，而 `levelWidth` 缺省 = 最大度数/4（随图浮动）。最初写成「种子 100、其余 0」——1 跳与 2 跳落同一环（浏览器实测两者到种子距离均为 76）；高度数枢纽下 1 跳还会塌进种子层。修法：值随跳数递减（`100 − hop`）+ `levelWidth` 钉 1。守卫 `graph_layout_keeps_hop_rings`。
- **查询竞态**：连续换种子/改条件时，晚到的旧响应会落地——页面呈现「新种子标题 + 旧邻域图」（浏览器实测复现）。修法：`load()` 领取请求序号，过期的响应与错误一律弃置。守卫 `graph_stale_responses_do_not_land`。
- **导出表单 `novalidate`**：越界值的提示统一走页内双语横幅（`exp.max.invalid`），不落跟随浏览器 UI 语言的系统气泡。守卫 `export_form_validation_is_page_owned`。
- **管理组路由前缀单源**（`ADMIN_PATH_PREFIXES`）：菜单裁剪两处重复的字面前缀清单合并。
- **浏览器级回归发现的既有缺陷（非本批引入，已修）**：`memories.js` 与 `transcripts.js` 从 `./common.js` 导入 `apiMeta`，但 `common.js` 从未 re-export 它（bbdd889 引入）——ES 模块链接期整模块报错，**记忆列表页与会话底账页自 2026-12-07 起在运行时整页挂掉**，而源码标记式测试全绿。修法：补一行 re-export；新增守卫 `js_named_imports_resolve`（静态核查全部前端模块的具名导入都有对应导出）。
- **既有观察（未改，待裁定）**：
  - bootstrap 超管无 users 表行，`/api/me/profile` 恒 401（round8 已记档勘误）——副作用是 bootstrap 打开 `/app/profile` 会被 `api()` 的 401 分流踢到登录提示页。（→ 同日修复，见 §九）
  - 浅色主题下侧栏分组标题（「工作台」「管理」）不可见：`.lt-menu-group` 取 `--ant-text-4`，在深色 sider 上与底色同化（深色主题正常）。

## 三、验证证据

- `cargo test -p lingtai-server --all-targets`（SQLite 臂，PG 用例未注入 DSN 即 skip-warn）：移植收口时 576 通过 / 0 失败；其后新增的 7 个守卫测试逐个先红后绿。
- **浏览器级行为验证**（Playwright 驱动无头 Chromium，对真实 serve 进程；一次性脚本不入库）：69/69 通过——登录提示态（zh/en，表单收起）、退役路由 404、`?token=` 换 cookie、侧栏入口与按角色裁剪、侧栏分组标题双主题取色、图谱页（跳数成环 `0 < 162 < 324`、标签截断、描边分层、边悬停浮层、点击换种子、旧实例销毁、空态、404 横幅、竞态）、导出页（附件名与内容、403 横幅、页内校验）、记忆详情页入口、14 个既有页面回归（无控制台报错）。
- **发布形态验证**（二进制 + `sandbox-exec` 屏蔽源码树 `static/` 目录，模拟离开源码树）：curl 冒烟全部页面与资产 200 且 sha256 与源码树一致、未知路径 404；同一套浏览器级验证在该形态下同样 69/69。
- 标准全量门 `scripts/test-all.sh`（四段：workspace 测试 / examples / clippy / fmt，单容器三库矩阵）：移植批次收口时在最终代码上执行——`ALL PASS`，`EXIT rc=0`，90 个测试目标 2106 通过 / 0 失败（含 examples 单测），clippy 与 fmt 段干净，用时约 75 分钟。降级信号仅为环境性缺省：Neo4j 真库用例按缺省不注入、本机无 pg_dump/pg_restore（快照用例跳过）、未配真 rerank 端点——PG 三库矩阵与 LDAP 真库均实跑。静态资源内嵌后的全量门结果见 §四末。

## 四、后续批次（同日）：静态资源编译期内嵌 + 两处小修

- **移植批次引入的回归（已修）**：发布二进制与镜像不带 `static/`。此前发布形态下至少有两样东西能用——token 提示页（Rust 渲染）和带样式的 OAuth 同意页（旧 `ui_static_asset` 对根路径 `app.css` 有 `include_str!` 内嵌兜底）。移植批次把提示页改成 303 到静态页、又删掉了那份内嵌兜底，于是发布形态下提示页变 404、同意页失去样式表。上一轮报告只写了「影响变大」，没有点明这是回归——表述不到位。
- **修法：`static/` 全量编译期内嵌**。`crates/lingtai-server/build.rs`（本仓首个构建脚本）构建期遍历 `static/`，在 OUT_DIR 生成 `include_bytes!` 资产表；运行时**磁盘优先**（源码树路径 → `./static`），缺文件回退内嵌表。零新依赖；源码树形态行为零变化（改静态文件仍免编译免重启，磁盘文件可覆盖内嵌副本）。目录条目增删由 `rerun-if-changed` 触发重跑，既有文件的内容变更由 rustc 对 `include_bytes!` 的依赖追踪触发重编。
- 守卫：`ui.rs::tests::embedded_assets_cover_static_tree`（内嵌表须覆盖 `static/` 下每个文件且字节一致）；`static_assets_routes_content_type_and_traversal_guard` 增补 `app.css` 与 vendored cytoscape 的原样服务断言。代价：二进制增大约 840K。
- **小修**：浅色主题下侧栏分组标题不可见（`.lt-menu-group` 取随主题翻色的 `--ant-text-4`，改取 sider 专用变量；守卫 `sider_group_label_uses_sider_palette`）；`CLAUDE.md` 文档权威序里的「api.md 61 路由」更正为 74 路由条目。
- 全量门：见 §七。

## 五、已知边界与挂账

- **前端运行时测试：浏览器级脚本已入库但不进全量门**（§八）：`scripts/ui-verify.sh` 覆盖本批的布局、竞态、注入与授权流等行为断言；`test-all.sh` 仍不执行任何 JS，何时跑见 `CLAUDE.md` 测试陷阱与 `docs/testing.md` §4.3。入仓的 cargo 守卫仍以源码级为主。
- ~~OAuth 同意页是最后一张 Rust 渲染页面……待迁移时一并收口。~~ → 已迁移（§六）。迁移带来的新边界：**同意页依赖 JS**（无 JS 时壳页只给双语提示、不出表单），浏览器授权流自此要求浏览器启用 JavaScript。
- bootstrap 超管无 users 表行，`/api/me/profile` 恒 401——打开 `/app/profile` 会被 `api()` 的 401 分流踢到登录提示页（未修）。→ 已修，见 §九。

## 六、后续批次（同日）：OAuth 同意页迁入静态工作台

**裁定**：用户在「迁 / 不迁」之间选择迁移，接受「同意页从零 JS 变为依赖 JS」这项代价。

- **入口**：`GET /oauth/authorize` 的已登录分支由「200 + 服务端渲染的同意页」改为 **303 `/app/oauth/consent?<原查询串>`**（查询串原样透传）。匿名 302 `/login?next=`、校验序、POST 发码语义零变化。
- **数据面**：新增 `GET /api/oauth/consent?<authorize 参数>`（须登录；随 oauth 端点组挂载，缺席 404）——重跑 authorize 校验序，回 `client_name`（未命名回退 client_id 前 8 字符）/ `resource`（未带为 null，缺省文案归页面本地化）/ `is_super`。登录判定与 authorize 两端点同一处（`resolve_login`，cookie 会话）——页面警示的级别即发码时落 `super` claim 的级别；Bearer 等非 cookie 凭据过了中间件仍 401。挂在 `/api` 前缀下，取的是中间件对 `/api/*` 匿名回 401 JSON 的语义（其余 UI 路径匿名是 302）。
- **页面**：`static/html/oauth/consent.html` + `static/js/oauth-consent.js`，工作台壳（侧栏 / 主题 / 中英双语），壳页 title 入 `ui.yml`。页面把白名单键（`client_id` / `redirect_uri` / `response_type` / `code_challenge` / `code_challenge_method` / `state` / `resource`）交给数据面取展示信息，**校验通过才建表单**（参数失效、无参数 → 出错横幅，DOM 里不留可提交的表单）；同意/拒绝仍是表单 POST `/oauth/authorize`，服务端照旧全量重校。
- **安全面**：client 名经 `/oauth/register` 开放注册写入、无字符与长度约束，resource 由发起方自填——页面模块只用 DOM API 落文案（守卫禁 `innerHTML`），超长名字靠 `overflow-wrap` 防撑破布局。
- **删除**：identity `oauth.rs` 的 `html_escape` / `page` / `consent_body`（82 行）与根路径旧样式表 `static/app.css`（91 行，仅服务端渲染的同意页在用）。identity 新增守卫 `crate_renders_no_html`——本 crate 源码不得再出现 HTML 拼接。**服务端自此不渲染任何 HTML**（只出静态壳页、JSON、重定向）。
- **契约变化（有意，未入 `frozen-contracts.md`）**：① 已登录 `GET /oauth/authorize` 200 → 303；② 同意页依赖 JS；③ 同意页从仅中文变为中英双语。
- **文档随动**（双语）：api.md（§0 计数 75 路由 / 89 handler 与计数口径、§1.10 端点表与授权说明、§4 页数 21 与流程页条目）、architecture.md（§4.5、安全条、字典 898 / 31 键）、deployment.md（同意页须 JS）、README 与 `CLAUDE.md` 的路由/页数计数。顺带更正一处既有计数错误：`ui.yml` 实为 30 键（21 条壳页 title + 9 条登录文案 = 5 条表单标记 + 4 条拒绝文案），此前文档与断言文案写作 29。
- **测试**（均先红后绿）：`tests/oauth_as.rs` 同意页段由 HTML 断言换成 4 个用例（303 透传 / 壳页公开可达 / 数据面 / 拒绝面）；`tests/static_ui.rs` 新增 `oauth_consent_page_wired`，`app.css` 断言由 200 改判 404；`ui_yml_keys_both_langs` 下限 29 → 31；identity `crate_renders_no_html`。
- **浏览器级行为证据**（一次性 Playwright 脚本，不入库；对真实 serve 进程）：**59/59**——HTTP 面（303 目标逐字、匿名 401 JSON、400 文案、旧样式表 404、壳页与页面模块字节同源码树）；超管同意全链（client 名含 `<img onerror>`、引号与尖括号 → 只以纯文本落页、无注入元素、`onerror` 未执行 → 点同意 → 回调带 26 字符 code 与原样 state → 用页面回传的 code 换令牌成功、claims `super=true`）；拒绝 → `error=access_denied`；普通用户无警示；resource indicator 回显；未注册 client / 无参数 → 出错不出表单且不发请求；400 字符长名不溢出；en 文案；无 JS 提示；bootstrap 经 `?token=` 与「授权 URL 直接附 token」两条配方均落到同意页。同一套脚本在**发布形态替身**（`sandbox-exec` 屏蔽源码树 `static/`，屏蔽生效已单独核实）下同样 59/59；既有 69 项回归在两种形态下均 69/69；curl 冒烟内嵌字节与源码树 sha 一致。
- **浏览器验证抓到、源码标记测试没抓到的缺陷**（均在收口前修复）：`append()` 链式调用返回 undefined 致整页挂掉；把卡片节点当文案赋给了 `textContent`；失效参数时表单仍在 DOM（仅隐藏）；400 字符长 client 名撑破布局。前两个是初稿笔误，后两个是设计上的收紧——都是同一类教训：源码标记守卫证明「接线在」，不证明「页面能用」。
- 全量门：见 §七。

## 七、全量门读数（§四 + §六 两批改动后的最终代码）

`scripts/test-all.sh`（四段：workspace 测试 / examples / clippy / fmt，单容器三库矩阵）：**`ALL PASS`，`EXIT rc=0`**，90 个测试目标 **2113 通过 / 0 失败 / 0 忽略**（含 examples 单测 25），clippy（`--workspace --all-targets`，`-D warnings`）与 fmt 段干净；用时 3222 秒（workspace 测试 2634s / examples 373s / clippy 215s）。跑前已核：PG 测试容器在位、无并行测试进程。

- 较移植批次收口时的 2106 多出 7 个用例，即此后新增的守卫：`embedded_assets_cover_static_tree`、`sider_group_label_uses_sider_palette`、identity `crate_renders_no_html`、`oauth_as.rs` 同意页段净增 3（删 1 增 4）、`oauth_consent_page_wired`。与本次改动直接相关的目标读数：identity 单测 27、server 单测 137、`oauth_as` 16、`static_ui` 29、`retired_ui` 1、`export` 3，均 0 失败。
- 降级信号仅为环境性缺省：Neo4j 真库未注入（`LINGTAI_TEST_NEO4J_URI` 未设置）、未配真 rerank 端点、本机无 pg_dump/pg_restore。PG 三库矩阵与 LDAP 真库均实跑（无 DSN 未设置类 skip-warn）。
- 启动时两条告警均为环境性：宿主 load1=7.71 > 4；「lingtai% 库残留 2 条外部连接」——是 pg_search 在旧评测库 `lingtai_m73pg` / `lingtai_m82p` 的后台 worker，跑前跑后各核一次，均只有这两条。
- 门内不含任何 JS 执行：前端行为的证据是 §三与 §六 的浏览器级脚本读数。

**合并后复跑**（本地 `main` @ 合并提交 `d6311ee`，树与分支末端一致，含 §八 的两笔提交）：同样 `ALL PASS`、`EXIT rc=0`，90 个测试目标 **2114 通过 / 0 失败 / 0 忽略**；用时 3400 秒（workspace 测试 2659s / examples 426s / clippy 314s / fmt 1s）。较上一次多出的 1 个用例即 §八 的键唯一性守卫（`static_ui` 30）。降级信号与环境告警同上（仍只有 pg_search 在两个旧评测库的后台 worker）。

## 八、后续批次（同日）：字典重复键清理 + 浏览器级验证脚本入库

用户裁定：清掉重复键；验证脚本入库。全量门对这两笔提交的读数见 §七 末。

- **字典键唯一性守卫**：`tests/static_ui.rs::i18n_js_dict_keys_unique`——zh / en 两表各自不得有重复键（JS 对象字面量后者覆盖前者，排序后的键集守卫看不出来）。守卫先红，抓出既有重复键 `ent.h.created`（两表各定义两次、值相同，删后一处）。清理后字典每语言 897 键。
- **浏览器级验证脚本入库**：`scripts/ui-verify.sh`（入口）+ `scripts/ui-verify/`（`run.cjs` 编排与共享夹具、`suite-pages.cjs` 页面套件、`suite-oauth.cjs` OAuth 授权流套件）。§三与 §六 的一次性脚本由此转为仓内可复跑手段：
  - 断言原样移植——页面 69 项、OAuth 59 项，检查项与一次性脚本逐条同名；另加两项全量比对：`static/` 下每个文件、每个壳页都可达且与源码树字节一致（原 curl 冒烟的泛化）。
  - 缺省两种交付形态都跑：源码树形态 + 发布形态替身。替身先自检沙箱屏蔽生效，否则中止——没生效的替身会静默退化成源码树形态。替身依赖 macOS `sandbox-exec`，其他平台只跑源码树形态。
  - 不进 `test-all.sh`（全量门保持纯 cargo 口径）。工具链是机器级可选依赖（Node ≥ 18、sqlite3、playwright-core + Chromium），缺失时退出码 3 = 跳过并打印安装指引；不引入 `package.json`。端口动态分配；临时数据目录成功即删、失败保留。
  - 何时跑：动过 `static/`、`ui.rs` / `auth.rs` 的 `/app`、`/static`、`/login` 路由或 OAuth 授权流之后（`CLAUDE.md` 测试陷阱、`docs/testing.md` §4.3）。
  - **读数**：源码树形态 页面 71/71 + OAuth 59/59；发布形态替身 沙箱自检 1/1 + 页面 71/71 + OAuth 59/59；合计 261/261，退出码 0。
  - 移植过程中脚本自身的三处问题（共享夹具漏传 `check`、成功路径退出码常量漏定义、通过时误带「内嵌副本过期」提示）都是靠跑脚本本身抓到并修掉的。
- **bootstrap 超管与 `/app/profile`（实测补记，当时未改 → 同日修复见 §九）**：bootstrap 身份（`auth_token`，无 users 行）下 `GET /api/me/profile` 回 401（handler 要求 users 行在；`/api/me/tokens` 则是 200 `[]`）。后果两处：① `/app/profile` 被 `api()` 的 401 分流踢到 `/app/login?notice=token`，页面文案是「请向管理员获取 token」——对管理员本人有误导；② `init()` 每次导航都请求 `/api/me/profile`，bootstrap 开任何一页都产生一次带凭据的 401，被 `auth_fail_audit_mw` 记成 `user.login_failed`（`reason=invalid_token`，同指纹 5 分钟窗落 1 条）并计入 `stats.auth.invalid_token_5m`——审计与统计面出现「有效 token 的无效 token 失败」噪声。无封禁后果（节流器只限事件落库频率）。根因同一处：`/api/me/profile` 把「无身份」与「有身份但无 users 行」都答成 401。

## 九、后续批次（同日）：个人设置面的两种「非正常身份」形态

**分支** `fix-me-profile`（本地）。两个成因不同的死胡同落在同一张页面（`/app/profile`），分别裁定、一并交付。

**① bootstrap 超管——有身份、无档案**（§八记档的问题）。裁定走最小修：自助档案接口对任何已登录身份恒 200，无 users 行的带「无档案」标记；页面显示说明而不是跳转；这类请求不再记成认证失败。未走的路线是「管理员账号化」（首次启动把 bootstrap 落成 `users` 表真实账号）——要改账号模型，留到多用户 / 团队部署需要时再议。

业界参照（官方文档逐条核对）：GitLab 的出厂管理员 `root` 与 Grafana 的 `admin` 都是用户表里的真实账号行；GitHub `GET /user` 对任何有效 token 成功（细粒度 token 连权限都不需要），AWS `sts:GetCallerIdentity` 不需要任何权限；Kubernetes 的 bootstrap token 则是限用途、会过期的引导凭据。两种模型下都不存在「有效凭据问『我是谁』却被告知未登录」——灵台此前恰在这点上破例。

**② 鉴权关闭形态——缺省的零配置本地形态，根本没有登录身份**。核实 ① 的相邻情形时实测发现：`/api/me/*` 按既有契约答 401，而页面的 401 分流统一跳 `/login`，该形态下没有这条路由——打开 `/app/profile` 落到**空白 404 页**。用户裁定「一并修」，范围限页面层：鉴权关闭时工作台摘掉侧栏「个人设置」入口，直开 `/app/profile` 显示说明；`/api/me/*` 仍答 401（文档契约不动）。

**改动**：

- `GET /api/me/profile`：无 users 行的身份答 **200 + `has_profile: false`**（档案列全 `null`，`is_super` 取认证态）；有行形态 additive `has_profile: true`（键集两种形态一致，消费方按这一个键分流）。401 只表示「无身份」——鉴权关闭形态的恒 401 不变。
- `PATCH /api/me/profile`：无档案行 → **404**。**顺带修掉一个既有缺陷**：此前对这类身份 PATCH，`update_user_profile` 回的 `Ok(false)` 被忽略，先落一条 `user.profile_updated` 审计（写入其实没发生），再因回读无行答 401——一次请求落两条假账。现在写入成功才落审计。
- `/app/profile`（`profile.js`）：无档案形态只出说明（文案键 `prof.noprofile`）不出编辑表单，令牌表照常渲染；鉴权关闭形态只出说明（文案键 `prof.authoff`）。两条文案均双语，字典每语言 897 → 899 键。
- 工作台公共层（`common.js` 的 `init()`）：原有的「取一次 profile 裁管理组」探询升级为自助面可用性判定 `selfFace`——`/api/me/profile` 200 → `on`；401 时再探 `/api/stats`（身份无关的已认证全局门），匿名可读 → `off`（鉴权关闭，摘掉侧栏「个人设置」入口，命令面板同步消失），401 → `gone`（会话已失效）；其余 → `unknown`。`init()` 把它交给页面模块；个人设置页据此决定取数 / 出说明 / 走登录。会话有效时的行为与此前一致。
- 浏览器级套件：页面套件新增 F 段（bootstrap 开个人设置页——停在原页 / 说明替代表单 / 令牌空态 / 英文）与 G 段（鉴权关闭形态——服务重启为不写 `auth_token`；`/api/me/profile` 仍 401 / 侧栏摘入口 / 停在原页 / 说明 / 英文）；OAuth 套件两处 bootstrap 臂撤掉 `/api/me/profile` 的 4xx 白名单——此后该端点对有效凭据回 401 即套件转红。夹具 `Serve` 加 `authOff` 开关。
- 验证脚本夹具修正：`run.cjs` 生成的配置把 `data_dir` 写在了 TOML 顶层——它其实属于 `[storage]` 段，顶层键被静默忽略，服务一直回落到相对 cwd 的 `./data`，只是因为 `cwd` 恰好是工作目录才没出事（探针把 `cwd` 放在仓库根时直接撞上了仓库里的旧库，被程序以 schema 过旧拒绝打开，库文件未改动）。已改到正确的段。
- 消费面普查：全仓按「当前身份」查档案行的只有 `me.rs` 一处（`users.rs` 的 `get_user` 是管理面对目标用户名的 404 前置查询，语义不同）；`has_profile` 是 additive 键，旧页面模块对新服务端不读该键、行为同旧。
- **契约变化**（有意，additive 为主）：① `GET /api/me/profile` 对无档案行身份 401 → 200；② 响应多 `has_profile` 键；③ `PATCH` 对无档案行身份 401 → 404。鉴权关闭形态的接口契约不变，变化只在页面：侧栏不再出现「个人设置」入口，直开该页不再跳走。
- **文档随动**（双语）：api.md §1 自助面三条、architecture.md 鉴权语义两条与字典键数、testing.md §4.3 两个套件的覆盖面。

**验证**（均先红后绿）：

- 红（①）：服务端 `me_profile_answers_rowless_identity_without_auth_failure` 断言 401 ≠ 200、既有用例 `has_profile` 为 Null；源码守卫 `profile_page_handles_rowless_identity` 缺标记；浏览器级对未修的二进制——bootstrap 开 `/app/profile` 落到 `/app/login?notice=token`，`boot-profile` / `bootstrap` / `booturl` 三处记到 `http 401 /api/me/profile`（128/134）。
- 红（②）：源码守卫 `profile_page_handles_auth_off_state` 缺标记；浏览器级（三个前端文件回退到旧版复跑）——鉴权关闭时侧栏入口仍在、`/app/profile` 落到 `/login`、两处 `http 404 /login`（75/82）。

- **浏览器级读数**（`scripts/ui-verify.sh --build`，源码树形态 + 发布形态替身 × 页面套件 + OAuth 套件）：**283/283，退出码 0**——每形态页面套件 82 + OAuth 套件 59，另加替身的沙箱自检 1 项（此前 261；每形态新增 11 项 = F 段 4 条 + G 段 5 条 + 两段各一条「控制台无报错」）。bootstrap 三处不再出现 401。截图目检：无档案形态与鉴权关闭形态都停在原页，「我的档案」卡片只出说明。
- **全量门读数**（`scripts/test-all.sh`，四段，单容器三库矩阵）：**`ALL PASS`，`EXIT rc=0`**，90 个测试目标 **2117 通过 / 0 失败 / 0 忽略**，用时 2603 秒（workspace 测试 2512s / examples 20s / clippy 70s / fmt 1s）。较 §七 末的 2114 多出的 3 个用例即本批新增：`serve.rs` 91 → 92、`static_ui` 30 → 32；identity 单测 27、server 单测 137、`oauth_as` 16、`retired_ui` 1、`export` 3 不变，均 0 失败。降级信号仅为环境性缺省（Neo4j 未注入、本机无 pg_dump/pg_restore、未配真 rerank 端点、pg_search 缺失分支不可复现）；PG 三库矩阵与 LDAP 真库均实跑。启动时两条告警同 §七（load1=7.28 > 4；`lingtai%` 库 2 条 pg_search 后台连接，跑后复核仍为 2 条）。跑门前的预检另抓到 `me.rs` 一处 rustfmt 换行，已先行修正。门内不含任何 JS 执行——前端行为的证据是上面的浏览器级读数。

**合并**（用户裁定「合并，不推送」）：分支上三笔提交（修复 / 验证脚本 / 文档）以 `--no-ff` 合入本地 `main`，分支随后删除。合并提交的树与跑过全量门的分支末端一致（tree 哈希相同），读数沿用、未重跑。
- **未复现的一次异常**：② 的红跑在前台执行时，脚本打印完全部结果后进程没有按期退出（被后台时限杀掉才返回，退出码 1）。随后用旧版文件做了三次忠实复现（后台两次、前台一次），失败路径都在打印汇总后立即退出、无残留进程；`serve` 进程在两种鉴权形态下收到 SIGTERM 均十几毫秒退出（单独实验）。原因未查明，脚本未为此改动；经验是这套脚本放后台跑。
