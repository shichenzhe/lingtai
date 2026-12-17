# 批 N 二级：置顶标记补两处（详情页批准入口 + 裁决队列左右栏）

> 状态：已实现，停在合并确认点（2026-12-17 开工；基线 main `058e3b71`；分支 `webui-pinned-followups`，代码尖端 `06793575`）。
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

## 二、设计

零服务端、零 schema、零 i18n 新键、零新依赖；改动面 = `static/js` 三文件 + `scripts/ui-verify/suite-pages.cjs`。

1. **tag 助手上提公共层**：`proposalTag` / `pinnedTag` / `targetPinnedTag` 从 `review.js` 挪到 `common.js` 并 `export`（函数体逐字不变）；`review.js` 改 import——审核面标题格、裁决单侧卡、详情页头部三处消费共用一份标记。
2. **详情页提案标注**（`memory-detail.js`）：
   - 取数：`reload()` 里提案行（`proposal_kind && proposal_target`）补一次 `GET /api/memories/{target}`，把目标行 `pinned` 落到与列表面同名的 `proposal_target_pinned` 键上（`target?.pinned === true`）；取不到（已抹除 / 无权）按 `false`，批准交服务端裁决。
   - 渲染：头部 tags 区在行自身置顶 tag 之后追加 `proposalTag(m)` + `targetPinnedTag(m)`。
   - 批准确认：`setStatus("active")` 且当前行是提案时，正文换成 `rev.proposal.tip`（带完整目标 id）；目标置顶时追加 `rev.pinned.target.tip` 并置 `danger`（确认键转红——这一下是人工裁决）。
3. **裁决队列单侧卡置顶 tag**（`review.js` `sideCard`）：有快照时头行追加 `pinnedTag(m)`——置顶旧条一侧带「置顶行」gold tag，悬停「人工置顶的常驻行」。
4. **ui-verify** `suite-pages.cjs` 置顶面段加五处断言：详情页提案行两 tag / 批准确认文案与 danger / 目标未置顶的提案行无 tag 且文案不带置顶 / 裁决队列展开两栏 / 置顶旧条栏带 tag 而新条栏无；冲突种子沿实体图先例直插 sqlite。

**不做的（YAGNI）**：裁决确认框（`resolve`）正文加「弃置的一侧是置顶行」——要新 i18n 键，且单侧卡 tag 就在裁决按钮正上方、展开即见；折叠行的左右 id 列加 📌；目标行直达按钮（来源行的 `lt:edit:` 指针链接已在）；「目标已不在」的显式提示（批准由服务端报错）。

## 三、边界

- 提案两类同形：edit / deprecate 提案行走同一标注与文案（审核面 `proposalTag` 既有口径——「批准将改写目标」对 deprecate 略宽，存量不动）。
- 详情页的 `proposal_target_pinned` 是前端自取的现值快照，口径同列表面（不看目标状态）；只在提案行上出现，普通行无此键 → 助手按未置顶。
- 置顶位在页面加载时取一次；确认框弹出前不重取——期间他人改了置顶位，确认文案可能滞后（接受：确认后服务端仍是单事务应用）。
- `GET /api/memories/{target}` 任何非 2xx 都按未置顶渲染（只读者同）；详情页的批准按钮本就是 writer+。
- 列表面 wire、MCP 面、REST 契约零变化。

## 四、验收与门

- 全量门不适用：Rust 面与 i18n 字典相对 main 尖端逐字节不动（`rtk proxy git diff --name-only 058e3b71..HEAD` 只含 `static/js/` 三文件、`scripts/ui-verify/` 与 docs）；`static_ui` 守卫单跑一遍（`cargo test -p lingtai-server --test static_ui`，`CARGO_TARGET_DIR=/private/tmp/lt-n2-target`）。
- 浏览器级 `scripts/ui-verify.sh --bin <缓存>/debug/lingtai`（`static/` 变了必跑，两形态 × 三套件；pages 套件每形态 99 → 105：五条新断言 + 新开 `queue` 页上下文自带的一条控制台检查。〔执行订正：原稿按断言数写「+5 → 104」，漏计套件对每个页上下文自带的「控制台无报错/无 4xx-5xx」〕）。
- 验收 accept-m3 不跑：零存储契约、零服务端。
- 变异核验不适用：前端纯渲染与取数接线（ui-verify 五断言锁正反两态）。
- docs 两语随动（收口）：testing §4.3 页面套件 bullet、architecture §3.6 WebUI 置顶面 bullet、api 页面清单（详情页 / 审核面）、milestones 本批行、specs 索引。
- 停在合并确认点；不推送。

## 五、执行轨迹与门（收口记档）

**执行轨迹**（2026-12-17）

- 规格+计划 `03237967`。两任务的实现由控制器用干跑产物直接落提交（裁定：等价最便宜档的「转写」实现者，独立审查照常派）——计划里的 9 + 3 个 ```js 代码块先经干跑脚本机械套到源码副本（逐锚点「整行恰一次命中」、套用后断言、产物过语法门），再原样拷进工作树：T1 `53f8b096`（三文件）、T2 `06793575`（套件 +76）。干跑首轮抓到三处不命中，全是干跑脚本自己的邻行约束写错（行本身逐字命中）——计划引文无误。
- 任务审查（sonnet，各一）：T1 Approved——九个代码块逐字落地、迁移零漂移（删除侧与插入侧逐字符只差 `export `）、零必修；两条留档（确认框 `\n` 在浏览器折行为空格——`.lt-confirm-text` 无 `pre-line`，沿回滚摘要既有写法；冲突快照 `pinned` 依赖链闭合）。T2 的结论随收口记档补在下方。

**门**（代码尖端 `06793575`）

- 全量门不跑：Rust 面与 i18n 字典相对 main 尖端 `058e3b71` 逐字节未动（`git diff --name-only 058e3b71..06793575` 只含 `static/js/` 三文件、`scripts/ui-verify/` 与 docs）；全量门读数沿合并点校准 **2440 / 99**。`static_ui` 守卫单跑 **42 通过 / 0 失败**。
- 浏览器级 `scripts/ui-verify.sh --form both --suite all --bin <缓存>/debug/lingtai`：**633/633**（两形态 × 三套件：pages 105 / oauth 59 / console 152 × 2 + 沙箱自检 1；批 N 的 621 + 本批 12——五条新断言与新开的 `queue` 页上下文自带的「控制台无报错/无 4xx-5xx」各 × 两形态）。分段读数：T1 树 pages 199/199（既有断言零回归），T2 树 pages 211/211。
- 验收 accept-m3 不跑：零存储契约、零服务端。
- 变异核验不适用：前端纯渲染与取数接线；五条新断言成对取正反两态（目标置顶 / 未置顶两个提案行；同一展开行左栏恰一个 tag / 右栏零 tag），恒真渲染必落一侧失败。

**尖端与合并确认点**

分支 `webui-pinned-followups`，代码尖端 `06793575`，文档随动与收口记档在其上。合并 = `--no-ff` 进本地 main；不推送。
