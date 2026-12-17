# 批 N：WebUI 置顶开关 + 审核面置顶标记——webui-pinned-toggle

> 状态：2026-12-17 收口并**合入本地 main**（合并提交 `0e747e60`，未推送；合入记档见 §五末段）。基线 = main `b9c9e868`，分支 `webui-pinned-toggle`（尖端 `f40f0dc7`，收口记档在其上），工作树 `/private/tmp/lt-webui-pin-wt`，缓存 `/private/tmp/lt-webui-pin-target`（收口后被用户清理）。执行轨迹与门见 §五。
> 来源：批 L 规格「留给后续的账」首条——「WebUI 的置顶开关，以及待审队列里『这是置顶行』的标记。批 N 之前置顶只能经 CLI 或 REST 操作。」单批无姊妹。

## 一、事实（开工前核实；行号对 `b9c9e868`）

1. **置顶位已是服务端一等公民，WebUI 是唯一缺口**：`Memory.pinned: bool`（`lingtai-types/src/model.rs:120`）；`MemoryDto.pinned` 恒在键（`lingtai-mcp/src/lib.rs` MemoryDto，serde 恒在、旧 wire 读 false）；REST `PATCH /api/memories/{id}` 单键 `pinned`（`api/memories.rs:198-200`，赋值 :270）；列表等值过滤 `pinned` 参数（`api/memories.rs:716-718`，`list_memories_ranged`/`count_memories_ranged` SQL 下推，api.md 两语 §1.1 已档）。CLI `memory pin/unpin/pinned` 已在。`static/` 全域 grep `pinned` 零命中。
2. **前端三文件**：`memories.js`（308 行：筛选栏 `#filter-form` 五字段 + URL-as-state `loadUrl`/`syncUrl` + 表格 `tr.rowlink` 行点击进详情 + `th.sortable` 排序 + pager）；`memory-detail.js`（310 行：`.actions-row` 按 status 渲染 edit/approve/archive/enable，操作后 `reload()` 重取）；`review.js`（444 行：pending/conflicts/queue 三段；pending 行渲染 `proposalTag(m)`——`proposal_kind` 在场 = ⚠ 提案 tag；行点击 `td.rowlink`）。新按钮一律 `stopPropagation`（防触发行点击跳详情）。
3. **「目标已置顶」缺数据**：DTO 有 `proposal_kind`/`proposal_target`（`api/mod.rs:678-680` 自 sources 派生），无目标行置顶位。store 批取已有：Backend `memories_by_ids(&[String]) -> Vec<Memory>`（`trait_def.rs:234`；两后端桥 + `views.rs:284` 视图转发齐备——与 `count_memories_ranged` 同一转发面，handler 里 `lt.store.memories_by_ids(...)` 同形态可用）。
4. **additive 字段先例**：`proposal_kind`/`proposal_target`/`extracted_ids` 都是 `#[serde(skip_serializing_if = "Option::is_none", default)]`（mcp/lib.rs）——新字段沿同一形态；MCP direct `to_dto`（`direct.rs:337`）设 `None` = MCP wire 零漂移。`MemoryDto` 构造位共 5 处（server `to_dto` 1 + mcp `direct.rs` 1 + `lib_tests.rs` 3），加字段后编译期强制全改。〔执行订正：全仓实测 14 处 / 11 文件——初稿漏数 tests 与 cli 面字面量；「编译期强制全改」的机制不受影响〕
5. **i18n**：`static/js/i18n.js` zh/en 两表（各 ~1015 行），键每行一个；守卫 = `tests/static_ui.rs` `i18n_dict_keys`（zh/en 键集一致 / 无重复 / 双向覆盖）。锚点（zh 表）：`mem.f.expired`:266、`mem.btn.edit`:322、`rev.h.title`:369、`rev.proposal.tag`:400；en 表同序 +1000（1266/1322/1369/1400）。新键值纯文本 + `{id}` 插值——无需动 `ZH_LATIN_EXEMPT`；📌 emoji 走 JS 模板不进 i18n 值。
6. **ui-verify**：`suite-pages.cjs` 655 行；建数据 `mk()` = POST `/api/memories`（scope `team:demo`）；**每套件独立 serve + fresh data_dir**（`run.cjs:408-431`）——新增种子不泄漏别的套件；pages 套件对记忆数的断言全是关键词包含式（导出页 :250-256）与结构式（统计页 :390-396，分母=管道行数与记忆数无关），新增行安全。提案播种 = `POST /api/memories/{id}/edit-proposal`（body 至少一项内容字段；提案行本身 semantic 正文 ≥10 字符）；置顶播种 = `PATCH {"pinned":true}`。
7. **批 L 语义（UI 要表达的）**：置顶行上的提案不自动应用、恒留人审；dream 不自动归档置顶行。

## 二、设计

**服务端只加一个 additive 字段**（提案目标置顶位），其余全是静态前端。

1. `MemoryDto` 新字段 `proposal_target_pinned: Option<bool>`（skip None + default；rustdoc：仅 REST 列表面在提案行上携带，其余面恒缺席；direct/rest 同 schema——MCP 两形态不取数恒 `None`）。位置：`proposal_target` 之后。
2. REST 列表处理器（`api/memories.rs` 列表 fn，`source` 窄路径与主路径汇合处）：`to_dto` 后二次标注——收集行内 `proposal_target` 去重 → `memories_by_ids` 一次批取 → 逐行回填 `Some(目标行 pinned)`；目标已删（purge 兜底）按 `false`；无提案行零额外查询。`to_dto` 本体设 `None`（server 与 mcp 两处同改，`lib_tests.rs` 三处字面量同改——编译逼出）。
3. 记忆列表页（`memories.js`）：行首新列（th 宽 36px〔执行订正：原稿 32px〕）= 置顶开关按钮（`data-pin="<id>"`；`m.pinned` → 追加 `primary` 类；title 提示随态切换）；点击 `stopPropagation` → `PATCH {pinned:!m.pinned}` → `message` → `reload()`（同 offset）；失败走 `guard` 横幅。筛选栏加「置顶」select（全部〔缺省〕/ 已置顶 → `pinned=1`）进 `filters`/`loadUrl`/`syncUrl`/reload query。
4. 详情页（`memory-detail.js`）：`.actions-row` 加 `btn-pin`（label `📌 置顶` / `📌 取消置顶` 随态）+ 头部 tags 区 `m.pinned` 时加 `<span class="lt-tag gold">📌 置顶</span>`；点击 PATCH → `message` → `reload()`（沿 status 操作同路）。
5. 审核页（`review.js`）：标题格 tag 序 = `proposalTag(m)` 之后追加两 tag——行自身 `m.pinned === true` → `<span class="lt-tag gold" title="…">📌 置顶行</span>`；提案行且 `m.proposal_target_pinned === true` → `<span class="lt-tag gold" title="…">📌 目标已置顶</span>`（title 悬停含目标 id 前 8 位与「不自动应用」说明）。pending/conflicts 两段同走 `memCard` 自动生效。
6. i18n 新键 13 对（zh/en 同键集，见任务里的逐键表）。
7. ui-verify `suite-pages.cjs` 新段「置顶面」：四条种子（甲=置顶 active、乙=未置顶 active、待审行=pending+pinned、提案目标=pinned+edit-proposal）+ 七处断言（列表开关在场与两态 / 点击翻转 / 只看置顶筛选含 URL / 详情页开关文案与头 tag / 详情页取消置顶翻转 / 审核面「置顶行」tag / 审核面「目标已置顶」tag）。〔原稿按语义块误数六——执行时实际落七处 check，见 §五门〕

**不做的（YAGNI）**：置顶行浮顶排序（`order` 白名单不动——「找到置顶」由筛选覆盖）；MCP 工具面扩展（批 L 已有 `memory_pin/unpin/pinned`）；queue 段（人工裁决对照队列）不动；「只看未置顶」过滤；批量置顶。

## 三、边界

- 无新路由、零 schema / 迁移、零新依赖；普通行与 MCP 面 wire 零漂移（skip None）。
- 权限沿既有：PATCH writer+；无鉴权态全开放；只读者点开关 403 → 横幅（与既有操作同径）。
- 列表页 toggle 后 `reload()` 保留 offset；行序按 `modified_at` 变化可能挪行——接受（工业惯例同）。取到空页且 offset>0 时回退一页重取一次（终审 F-6：置顶开关写操作可让当前页行消失，>50 条置顶行的极端场景）。
- 「目标已置顶」的 `false` 分支同样以显式 bool 下发（提案行上恒带键），review 面据此三态渲染（无键=非提案行 / true / false）。
- 开关对非 active 行（pending / archived / conflict、提案行）开放 = 与 REST PATCH 同一条边界（位随行）；提案行自身置顶无产品语义，UI 不特别拦。置顶经 PATCH 刷新 `modified_at`（批 L 既有语义）：列表缺省序下置顶行跳首位已接受。检索时间加权随之「提鲜」为既有副作用。
- `proposal_target_pinned` 为目标行现值快照：批取不经列表可见谓词、不看目标状态（archived / TTL 过期仍回填，位随行）；「目标已删按 false」为防御性分支。不由用例锁（可达性仅抹除路径、且抹除同删提案行）。

## 四、验收与门

- 全量门 `scripts/test-all.sh`（`--all-targets`；共享测试库 v31 已就绪；`CARGO_TARGET_DIR=/private/tmp/lt-webui-pin-target` 冷缓存）。
- 浏览器级 `scripts/ui-verify.sh --build --bin <缓存>/debug/lingtai`（`static/` 变了必跑；pages 套件新增断言计入套件数，testing §4.3 两语随收口更新）。
- 验收 accept-m3：分支尖端不跑（零存储契约变化）；合并点补跑（沿批 M 先例）。
- 变异核验不适用：服务端仅一个字段的取数回填（T1 用例锁三态），前端纯渲染与 PATCH 接线（ui-verify 断言锁）。
- docs 两语随动：api.md/zh §1.1 提案 bullet 补字段一句（随 T1）；testing §4.3 读数随收口；architecture 两语 §3.6 边界条与首段入口、README 两语特性速览、api.md 两语页面清单（终审 F-1/F-2 抓补——随收口修复轮）。
- 停在合并确认点；不推送。

## 留给后续的账（终审 F-3 / F-4——2026-12-17 由批 N 二级落地，见 `docs/archive/specs/2026-12-17-webui-pinned-followups.md`）

- 详情页批准入口的提案标注：详情页对提案行零标注（存量形态，批 15b 只做了 review 面），从详情页点「批准启用」同样会改写置顶目标却看不到提示。零服务端改法：`m.proposal_kind && m.proposal_target` 时 `GET /api/memories/{target}` 取 `pinned`，渲染「⚠ 提案 → 目标 #id」与置顶 tag（可复用 `rev.pinned.target.*` 两键）；或至少把 `btn-approve` 的确认文案带上目标 id 与置顶态。
- 人工裁决队列左右栏的置顶标记：dream 降级的矛盾对（新条压过置顶旧条）的 `left_memory` / `right_memory` 快照经 `to_dto` 已带 `pinned`，`sideCard` 加一个 gold tag 即可（零服务端改动、复用 `rev.pinned.tag` / `rev.pinned.tip`）——`Confirm + keep=Right` 会 abandon 置顶旧条，这是最需要标记的场景。

## 五、执行轨迹与门（收口记档；账本 `/Users/hjx/workspace/lingtai/.superpowers/sdd/2026-12-17-webui-pinned-toggle/progress.md` 不入库）

**执行轨迹**（2026-12-17）

- 四任务逐个「实现者 + 审查」：T1 服务端字段 `8ae90ef0`（双裁决 Approved——构造位独立核实 **14 处 / 11 文件**〔计划/规格写 5 处，漏数 tests 与 cli 面，编译逼出全补 `None`〕、MCP wire 零漂移独立成立）→ T2 列表页 `57371440`（审查 Approved）→ T3 详情页 + 审核面 `ffba4f9c`（审查 With fixes 一条 = zh 值标点差 P-1）→ T4 ui-verify `5809aa2c`（消息经 amend：「六断言」→「七断言」）。
- P-1 控制器一行修入 `382680ff`（字节核验：简报与文件对整行串 grep -F 各 1）。
- 整分支终审（opus）：**With fixes 15 条**（P-1 ×1 阻断收口〔architecture 两语 §3.6 过时陈述〕、P-2 ×3、P-3 ×5、P-4 ×6；代码面零必修）→ 修复轮 `f31dce0a`（sonnet，17 条全清：文档随动 F-1/F-2/F-5/F-8/F-9/F-10/F-11/F-16、代码 F-6 空页回退 / F-7 去重 BTreeSet / F-12 文件头注释 / F-13 rustdoc、断言 F-15 文本制；F-3/F-4 记「留给后续的账」）→ 定向复审（sonnet）With fixes 3 小条 → 复审修入 `40e7d44d`（R-1 断言锁种子行身份、R-2 spec §三 边界句；R-3 并入本节 ④）。
- 执行中裁定（全账在账本 progress.md）：① 构造位按编译逼出补齐 14 处；② i18n 键按消费面切分——static_ui 有「字典死键（零消费面）」硬断言，T2 六键 / T3 七键、批终态 13 键；③ ui-verify 断言实为七处（计划写六）且种子补 approve 批 active——有鉴权形态 REST save 恒落 pending，不批则详情页 tag 归零断言与审核面定位必红；④ F-11(c) 记档：MCP rest 形态为 JSON 中继（反序列化带 `default`），三个列表 fetch 恒 `status=active` 结构性排除提案行；「被驳回提案行被重新启用」的残留态下新键与 `proposal_kind` / `proposal_target` 同进退（非本批新增暴露面）——§二.1「MCP 两形态恒 None」对 direct 形态成立，rest 形态以本句为准。

**门**

- 全量门：分支尖端 `382680ff` ALL PASS——**99 个测试目标 / 2440 通过 / 0 失败**（批 M 校准 2439 + 本批 T1 新用例 1，恰对账）/ 30 忽略（原始 log 口径），440 秒（共享测试库 v31，LDAP 真跑）；修复轮 `f31dce0a`（Rust 两处行为中性：去重 + 注释）复跑同读数；其后提交只动 scripts/ 与 docs/，读数仍有效。
- 浏览器级 `scripts/ui-verify.sh --build --bin <缓存>/debug/lingtai`：首跑 619/621——「只看置顶」两形态同败，定位 = 仪器竞态（前端 syncUrl 在 fetch 前同步 URL，骨架期计数 0 行、`[].every` 恒真），仪器修正 `d43b618d` 改单点等「URL=1 且无骨架且行已渲染」；`382680ff` 与 `f31dce0a` 各复跑 **621/621**；复审修入 `40e7d44d` 后终跑 **621/621**（两形态 × 三套件：pages 99 / oauth 59 / console 152 × 2 + 沙箱自检 1；pages 套件含置顶七断言）。
- 验收 accept-m3 不跑：零存储契约变化（合并点补跑，沿批 M 先例）。
- 变异核验不适用：服务端单字段回填（T1 测试锁三态；「目标已删 false」为防御性分支，不由用例锁），前端纯渲染与 PATCH 接线（ui-verify 七断言锁）。

**尖端与合并确认点**

分支 `webui-pinned-toggle`，尖端 `40e7d44d`，收口记档 `f40f0dc7` 在其上。

**合入记档**（2026-12-17）：用户令「合并」。合并提交 `0e747e60`（父 = main `b9c9e868` 与分支尖端 `f40f0dc7`；merge-tree 预演树 = 分支尖端树 `7d89f7e4…`，逐字节相同）。合并点门禁按**面等价口径**采纳（构建缓存已被用户清理，不重建）：cargo 面〔.rs / Cargo〕自全量门绿的 `f31dce0a`（2440 通过 / 0 失败 / 30 忽略、99 目标、440 秒）起逐字节未动，scripts 面自 ui-verify 绿的 `40e7d44d`（621/621）起逐字节未动——`git diff --name-only` 逐文件证明；accept-m3 免补跑（零存储契约变化 + 全量门已含两后端等价矩阵 + 缓存重建不值）。合并点收口提交（本段所在的提交）：milestones 两语本批行落点补合并号、testing §3.1 两语校准到合并点、specs 索引与规格状态行。未推送。
