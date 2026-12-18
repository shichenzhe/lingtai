# 批 N 二级：置顶标记补两处（详情页批准入口 + 裁决队列左右栏）

> 状态：已合入本地 main（2026-12-18，合并提交 `80f1df9a`，未推送；2026-12-17 开工，基线 main `058e3b71`；分支 `webui-pinned-followups`，代码尖端 `3c60cb02`，收口记档 `4d94c160` 在其上）。
> 来源：批 N 规格「留给后续的账」两条（终审 F-3 / F-4）——`docs/archive/specs/2026-12-17-webui-pinned-toggle.md`。单批无姊妹。

## 一、事实（开工前核实；行号对 `058e3b71`）

1. **详情页点「批准启用」确实会应用提案**：服务端单点 `MemoryService::set_status`（`lingtai-memory/src/service.rs:198`）——pending 提案行转 active 走 `apply_memory_proposal` 单事务，edit 改写目标、deprecate 下线目标。
2. **详情页对提案行只有指针链接、没有语义标注**：`memory-detail.js` 头部 tags 区只有类型 / 状态 / 行自身置顶（:175）；来源行经 `sourceLink`（:130）把 `lt:edit:<id>` 渲染成指向目标详情页的链接，但可见文本是指针串；「批准启用」的确认正文恒为 `mem.st.to.active`「状态转为启用？」（:308）。
3. **单条 GET 不带目标置顶位**：`proposal_target_pinned` 只在 REST 列表面回填（批 N T1），`GET /api/memories/{id}` 的 DTO 无此键；目标行自身的 `pinned` 是恒在键。
4. **裁决队列快照已带置顶位**：`GET /api/conflicts` 逐行内联 `left_memory` / `right_memory`（`api/conflicts.rs:58-76`，`to_dto` 投影）；`review.js` `sideCard`（:165）头行只有栏名 + id 前 12 位。`Confirm + keep=Right` 弃置左侧。
5. **tag 助手是模块私有**：`proposalTag` / `pinnedTag` / `targetPinnedTag` 三个 const 在 `review.js:78-91`，`common.js` 无同名导出；`common.js` 已 import `esc` 与 `t`。
6. **i18n 全复用、零新键**：`rev.proposal.tag` / `rev.proposal.tip` / `rev.pinned.tag` / `rev.pinned.tip` / `rev.pinned.target.tag` / `rev.pinned.target.tip`（zh 表 :409-414，en 表 :1422-1427）。
7. **ui-verify**：`suite-pages.cjs` 置顶面段已有「提案目标 = 置顶 active + edit-proposal」种子（:325-332），`edit_proposal` 答 `to_dto(&p)`——`pr.json.id` 即提案行 id；队列段至今零浏览器级断言（全套件无 `conflict` 命中）；冲突无 REST 写入口，沿实体图先例「停服 → sqlite3 直插 → 起服」（:129-139，`run` / `sq` / `E1` 助手在函数层可复用）；超管看全量 owner（`conflicts.rs:141` `None => p.owner`，不设 owner 过滤）；确认框等待写法沿 `suite-console.cjs:155-166`。
8. **门的面**：本批不动 Rust、不动 i18n 字典——`static_ui` 守卫的相关断言是 i18n 双向覆盖（扫描面 `static/js` 递归）与 M107 / M108 源码标记（本批不删任何标记）；`static/` 编译期内嵌，改后须重建二进制才能过发布形态替身的字节一致扫描。
9. **只有 pending 提案行转启用才应用提案**（终审补核）：`set_status` 的应用分支要求 `p.status == Pending`（`service.rs:207-210`）；应用后提案行置 `archived`、reason "proposal applied"（`lingtai-store/src/sqlite/memories.rs:742-745`）。`transition_allowed` 拒绝 `archived → active`（`lingtai-types/src/model.rs:78-85`）——归档行上的「启用」按钮是 422 死路（存量）。
10. **单条缺省 GET 触 recency；人工批准不校验置顶**（终审补核）：`GET /api/memories/{id}` 不带 `at` 时改写该行 `last_accessed_at`（`api/memories.rs:49-58`），没有免触参数，`?at=` 是 as-of 历史读；置顶门只在自动审里（`lingtai-memory/src/proposal_review.rs:52`），人工批准改写置顶目标在服务端畅通。
11. **确认框是单实例**（定向复审补核）：`common.js` 的 `modalShell` 复用同一个 `#lt-confirm` 元素整建内容，一次 `close` 让所有在监的 Promise 按同一返回值落定——弹框之前若有 `await`，并发进来的两份流程会共用它。

## 二、设计

零服务端、零 schema、零 i18n 新键、零新依赖；改动面 = `static/js` 三文件 + `static/css/app.css` 一行 + `scripts/ui-verify/suite-pages.cjs`。

1. **tag 助手上提公共层**：`proposalTag` / `pinnedTag` / `targetPinnedTag` 从 `review.js` 挪到 `common.js` 并 `export`（函数体逐字不变）；`review.js` 改 import——审核面标题格、裁决单侧卡、详情页头部三处消费共用一份标记。
2. **详情页提案标注**（`memory-detail.js`）——只对**在途提案行**成立：模块内谓词 `isLiveProposal`（`status === "pending"` 且带 `proposal_kind` / `proposal_target`）是三处的同一前提；归档的提案行（已应用或被驳回）是历史行，三处都不走。
   - 取数：`reload()` 补一次 `GET /api/memories/{target}`，把目标行 `pinned` 落到与列表面同名的 `proposal_target_pinned` 键上（`target?.pinned === true`）；取不到按 `false`。
   - 渲染：头部 tags 区在行自身置顶 tag 之后追加 `proposalTag(m)` + `targetPinnedTag(m)`。
   - 批准确认：`setStatus("active")` 且当前行是在途提案行时——弹框前重取一次目标置顶位（重取失败沿用加载时的值）；重取期间让位——期间已有弹框开着（重复点击后先到的那份，或另点了回滚 / 编辑等入口：弹框各自是单实例，叠着开会让一次确认推动多份动作），或本次点击已被更新的一次点击取代（响应错峰时取消后会复开）；正文换成 `rev.proposal.tip`（完整目标 id），确认键用 `rev.st.approve.ok`；目标置顶时追加 `rev.pinned.target.tip` 并置 `danger`。
   - 确认框正文按换行渲染：`app.css` 加 `.lt-modal .lt-confirm-text { white-space: pre-line; }`（涟漪恰两个弹框——回滚摘要与本批）。
3. **裁决队列单侧卡置顶 tag**（`review.js` `sideCard`）：有快照时头行追加 `pinnedTag(m)`——置顶旧条一侧带「置顶行」gold tag，悬停「人工置顶的常驻行」。
4. **ui-verify** `suite-pages.cjs` 置顶面段加九处断言（首稿五处 + 终审修复轮三处 + 定向复审修入一处）：详情页提案行两 tag / 批准确认点明完整目标 id 与置顶态、确认键「批准」且转 danger / 目标未置顶的提案行无 tag 且文案不带置顶 / 页面加载后目标才置顶则弹框前重取跟上 / 重取期间连点只出一份弹框且只发一次状态请求 / 批准后的提案行不再带标注 / 归档提案行点「启用」走通用文案 / 裁决队列展开两栏 / 置顶旧条栏带 tag 而新条栏无；冲突种子沿实体图先例直插 sqlite。

**不做的（YAGNI）**

- 裁决确认框（`resolve`）正文加「弃置的一侧是置顶行」、折叠行的左右 id 列加 📌：要新 i18n 键或改表结构，本批按零新键收口；单侧卡 tag 就在裁决按钮正上方，但**键盘流（1 / 2 再 Enter）不展开行**，看不到它——与审核面其余批准入口一并记后续账（§六）。
- 目标行直达按钮（来源行的 `lt:edit:` 指针链接已在）；「目标已不在」的显式提示（批准由服务端报错）。
- 服务端在单条 GET 上 quiet 回填目标置顶位：能根治 §三 的 recency 副作用并撤掉前端两次取数，但要动 Rust、须跑全量门——记后续账。

## 三、边界

- 提案两类同形：edit / deprecate 提案行同一标注与文案——「批准将改写目标」对 deprecate 略宽（审核面 `proposalTag` 既有口径，记后续账）。
- 归档的提案行不做提案标注：`proposalTag` 的 tooltip 是将来时「批准将改写目标」，对历史行不成立，零新键下没有合适文案；来源行的 `lt:edit:` 指针链接仍在。其「启用」按钮走通用确认，服务端必拒（存量死路，记后续账）。
- 置顶位是现值快照：页面加载时取一次，弹框前再取一次，重取失败沿用加载时的值。人工批准在服务端不校验置顶（事实 10）——这两次取数是批准者看到「目标已置顶」的唯一提示点。
- **未消除的副作用**：详情页对目标行的两次 `GET` 走缺省路径，各触一次目标行的 `last_accessed_at`（检索时间加权会把它当作刚被访问）。看一条关于目标的提案本就是在访问它的上下文，影响良性；根治见 §六。
- 取数失败分两种：4xx（目标已不在 / 无权）按未置顶——服务端应用同样会拒；瞬时错误（5xx / 超时）在加载时也按未置顶渲染，确认正文「批准将改写目标 #id」无条件在场兜底，弹框前的重取再给一次机会。安全网是版本链与审计。
- 让位守卫：重取期间若有弹框开着（任何 `<dialog>`——确认框、编辑表单、命令面板）或本次点击已被更新的一次点击取代，则丢弃本次流程——用户重新点一次即可；预弹框的那次 `GET` 不设超时与 busy 态，与页面既有取数风格一致。
- 权限沿既有：`GET /api/memories/{target}` 任何非 2xx 都按未置顶渲染（只读者同）；详情页的批准按钮本就是 writer+。
- 列表面 wire、MCP 面、REST 契约零变化。

## 四、验收与门

- 全量门不适用：Rust 面与 i18n 字典相对 main 尖端逐字节不动（`rtk proxy git diff --name-only 058e3b71..3c60cb02` 只含 `static/js/` 三文件、`static/css/app.css`、`scripts/ui-verify/` 与 docs）；`static_ui` 守卫单跑（`cargo test -p lingtai-server --test static_ui`，`CARGO_TARGET_DIR=/private/tmp/lt-n2-target`）。
- 浏览器级 `scripts/ui-verify.sh --bin <缓存>/debug/lingtai`（`static/` 变了必跑，两形态 × 三套件；pages 套件每形态 99 → 109：九条新断言 + 新开 `queue` 页上下文自带的一条控制台检查。〔执行订正：首稿按五条断言写「+5 → 104」——漏计套件对每个页上下文自带的「控制台无报错/无 4xx-5xx」；终审修复轮加三条、定向复审修入加一条〕）。
- 验收 accept-m3 不跑：零存储契约、零服务端。
- 变异核验：渲染断言成对取正反两态，恒真渲染必落一侧失败，未另跑变异；**让位守卫做了一次变异**——摘掉守卫在源码树形态跑页面套件，连点断言红为「status POST × 2」、套件自带的控制台检查同时红（422），还原后文件哈希与变异前一致。
- docs 两语随动：testing §4.3 页面套件 bullet 与前置 sqlite3 用途、architecture §3.6 WebUI 置顶面 bullet、api 页面清单与提案标注句、milestones 本批行、specs 索引；归档的批 N 规格后续账标题标「已落地」。
- 停在合并确认点；不推送。

## 五、执行轨迹与门（收口记档；账本 `/Users/hjx/workspace/lingtai/.superpowers/sdd/2026-12-17-webui-pinned-followups/progress.md` 不入库）

**执行轨迹**（2026-12-17）

- 规格+计划 `03237967`。两任务的实现由控制器用干跑产物直接落提交（裁定：等价最便宜档的「转写」实现者，独立审查照常派）——计划里的 9 + 3 个 ```js 代码块先经干跑脚本机械套到源码副本（逐锚点「整行恰一次命中」、套用后断言、产物过语法门），再原样拷进工作树：T1 `53f8b096`（三文件）、T2 `06793575`（套件 +76）。干跑首轮抓到三处不命中，全是干跑脚本自己的邻行约束写错（行本身逐字命中）——计划引文无误。
- 任务审查（sonnet，各一）：**T1 Approved**——九个代码块逐字落地、迁移零漂移（删除侧与插入侧逐字符只差 `export `）、零必修；两条留档（确认框 `\n` 在浏览器折行为空格——后由 F-7 修掉；冲突快照 `pinned` 依赖链闭合）。**T2 Approved**——五条断言正反两态成对、等待单点锁身份、直插 sqlite 与真实 DDL 及 owner 门对码；两条 Minor：`pins-review.png` 截到的是提案详情页、每形态计数少算 1。
- 两语文档随动 `fd3e779a`；Minor 修入：截图行上移 `76d2c558`、计数订正 `68201bba`。
- 整分支终审（opus）：**With fixes**——零 Critical；Important ×2（F-1 归档提案行上的确认文案不实且转 danger、服务端必答 422〔控制器在终审期间自查到同一处〕；F-2 规格记档缺口与尖端陈述不实）；Minor ×10（F-3 … F-12）。
- 终审修复轮 `58ba167f`（F-1 在途提案行前提 `isLiveProposal` 三处同条件、F-3 弹框前重取、F-6 确认键「批准」、F-7 确认框正文 `pre-line`、F-9 断言核完整目标 id；套件 +3 条）→ 定向复审（sonnet）：**五条全部 ADDRESSED、修复 diff 无新的 Critical / Important**；两条 Minor 新观察都指向弹框前那次 `await` 开出的并发窗口（单实例弹框被两份流程共用，一次确认两份动作一起落地；预弹框 GET 无超时与 busy 态）。
- 定向复审修入 `4969a104`：让位守卫（重取期间已有确认框开着则本次流程让位）+ 连点断言（扣住重取的 GET 再连点两次 → 只出一份弹框、只发一次状态请求）+ 变异核验；段号注释归位。写断言时踩了一处仪器坑：放行请求后立刻 `unroute`，在途的路由被自动处理，处理函数再 `continue()` 撞「Route is already handled」使套件进程崩——路由改为随页面上下文一起走。
- 续审（同一子代理）：**可以停在合并确认点**——并发机理、连点断言的竞态-free 与非空锁、文档面 F-2 / 读数两语一致 / 记档准确性全部核实；残余两条边角（守卫只查确认框、不查编辑表单等弹窗；两次重取响应错峰时取消后会复开）→ 续审修入 `3c60cb02`：让位守卫放宽到任何开着的 `<dialog>`，并只认最后一次点击（点击序号 `approveSeq`）。
- 执行中裁定（全账在账本）：① 实现者 = 控制器（干跑产物直接落提交，审查照常独立派）；② 归档提案行连「⚠ 提案」tag 也不渲染；③ F-4 的 recency 副作用记档不根治（终审定 Minor、影响良性；根治须跑全量门，搭下一个要跑全量门的批次）；④ F-8 / F-10 / F-11 / F-12 与存量「启用」死路记后续账。

**门**（代码尖端 `3c60cb02`）

- 全量门不跑：Rust 面与 i18n 字典相对 main 尖端 `058e3b71` 逐字节未动，全量门读数沿合并点校准 **2440 / 99**。`static_ui` 守卫单跑 **42 通过 / 0 失败**。
- 浏览器级 `scripts/ui-verify.sh --form both --suite all --bin <缓存>/debug/lingtai`：**641/641**（两形态 × 三套件：pages 109 / oauth 59 / console 152 × 2 + 沙箱自检 1；批 N 的 621 + 本批 20——九条新断言与新开的 `queue` 页上下文自带检查，各 × 两形态）。沿途读数：T1 树 pages 199/199（既有断言零回归）；T2 树 pages 211/211；`68201bba` 全套 633/633；`58ba167f` 全套 639/639。
- 验收 accept-m3 不跑：零存储契约、零服务端。
- 变异核验见 §四。

**合入记档**（2026-12-18）

分支 `webui-pinned-followups` 尖端 `4d94c160`（代码尖端 `3c60cb02`），以 `--no-ff` 合入本地 main：合并提交 `80f1df9a`（父 = main `058e3b71` + 分支尖端 `4d94c160`），合并树与分支尖端树逐字节相同（`0bdc4185e39f`；合并前 `merge-tree --write-tree` 预演树即分支尖端树——main 自分叉点未动）。合并点门禁按面等价口径采纳：代码面自 ui-verify 641/641 与 static_ui 42/42 的尖端 `3c60cb02` 起逐字节未动（其后两笔纯 docs）；Rust 面与 i18n 字典相对合并前的 main 逐字节未动，全量门读数沿合并点校准 2440 / 99；accept-m3 免补跑（零存储契约、零服务端）。未推送（合并后 main 领先 origin/main 25 笔）。

## 六、后续账（终审 Minor 与执行中挂账；首条「单条 GET quiet 回填」与「审计事件带置顶位」已由批 N 三级落地——[2026-12-18-pinned-quiet-backfill.md](2026-12-18-pinned-quiet-backfill.md)，其余未开工）

- **单条 GET quiet 回填目标置顶位**（F-4 根治）：服务端在 `GET /api/memories/{id}` 缺省路径对在途提案行 additive 回填 `proposal_target_pinned`（`get_memory_quiet` 读目标，目标已删按 `false`，`?at=` 路径不带），详情页撤掉两次自取——不再触目标行 recency，也没有前端取数失败这条路径。要动 Rust 并跑全量门，建议搭下一个要跑全量门的批次；落地时 api 两语「单条 GET 不带该键」一句随动。
- **审核面其余批准入口的同等可见性**（F-8）：快捷批准的确认正文不点目标、批量批准不报「其中 K 条目标已置顶」、裁决键盘流不展开行看不到侧卡 tag——都要新 i18n 键。
- deprecate 提案的动词（F-10，现与 edit 同用「改写」）；应用提案的审计事件带「目标当时已置顶」位（F-11，服务端 additive——人工越过置顶保护是治理上值得留痕的事）；`.side-h` 可选 `flex-wrap`（F-12，实测无风险）。
- 存量：归档行的「启用」按钮是 422 死路（应隐藏或改走 rollback）；归档提案行缺「已应用」来源标注（要新键）；预弹框 GET 无超时 / busy 态（与页面既有取数风格一致）。
- **业界对标**（终审附；仓库主人用「对比业界成熟做法」检验设计）：GitHub 受保护分支——合进须过所需评审、可选禁止管理员绕过、可选「被审对象变了批准作废」；删库确认要求输入仓库名、按钮是具体动词（一手文档核实）。本批做到了动作点可见保护态、点名对象、danger、弹框前复核、具体动词；差距即上面前三条（动作时刻之外的入口、审计位、其余入口）。Gmail 批量操作的确认写明影响数量、Google Drive 的审批锁、Reddit / MediaWiki 的置顶与锁定分立等对标是一手文档未取得的**推断**，原文在账本。
