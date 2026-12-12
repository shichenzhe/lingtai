# 灵台第七轮 backlog：Web UI 前端呈现面差距（2026-12-06）

**性质**：round 系列首次聚焦 **Web 前端交互范式**——round1–5 对标产品能力面，round6 盘点仓库内债，本轮对标对象是前端体验：以 **Langfuse**（自托管 LLM 可观测，产品形态最接近）/ **Linear**（审核队列键盘流与命令面板）/ **Mem0·OpenMemory**（记忆产品 UI）/ **Zep·Graphiti**（图谱可视化）/ **GitHub·Notion**（diff 与历史）为业界参照。扫描面：`crates/lingtai-server/static/` 全部 13 页逐页通读（~5.3k 行原生 JS/CSS，2026-12-06）。

---

## 〇、收口铁则与执行规约（先读这段）

1. **收口铁则（用户 2026-12-06 明确要求）**：§二 清单 **R7-A … R7-K 全部落地并通过验收**，本轮任务才可结束——**不允许「挑重点落地、其余记档」的半收口**。每项验收口径见各表，全局 DoD 见 §四。
2. **不确定点处理规约（用户明确要求）**：执行中遇到本文件未预答的不确定点，**一律先参照业界成熟方案**（各表「业界参照」列已给出逐项默认裁决），取业界默认做法落地；确无业界共识面的，才回用户裁定。对业界默认的任何偏离，须在收口回标时记档偏离理由。
3. **仓库红线不动**：前端零依赖零编译哲学保留（vendored 单文件静态 js 不算编译，业界自托管标准做法，允许）；AntD 风格手写组件层保留，**不引入前端框架重写 SPA**（业界 Langfuse 用 React 是其 build 管线选择，非能力必需）；serve 唯一写入点、双后端等价铁则、locales 键集守卫等既有约束随动。

## 一、防误报复核（不立项面）

| 候选 | 处置 |
|---|---|
| SPA 框架重写（React/Vue） | **不立项**。现有 13 页 MPA + 手写组件层已覆盖 AntD 范式，重写零用户价值、违零编译哲学 |
| 主题三态 / 中英双语 / 骨架屏 / 空态 / 批量审核 | **已有，不重复立项**（round 前已落地：common.js 主题循环、i18n.js 1406 行、M101 批量面） |
| 移动端深度适配 / PWA | **记档不立项**。管理面桌面优先（业界 Grafana/Linear 同口径）；现有 768px 断点够用 |
| 可访问性全面改造 | **不独立立项**，随各项顺带（新图标按钮一律带 aria-label，业界默认） |

## 二、待办清单（全部必做）

### R7-A：矛盾裁决去盲盒——双栏对比 + 键盘流

| 维度 | 内容 |
|---|---|
| 现状 | `review.js:153-163`：裁决冲突「留左/留右」旁只显示 `left_id.slice(0,12)`，evidence 截 46 字符——用户必须去别的页分别看完两条记忆再回来猜哪边是哪边 |
| 业界参照与默认裁决 | CRM duplicate-merge 界面（HubSpot/Salesforce）= **两侧并排卡 + 逐字段对照**；队列键盘流 = Linear（j/k 选行、单键动作、Enter 确认）+ GitHub review 流。默认：裁决行展开（仓库已有 `tr.expandable` CSS 范式）内嵌**双栏对比卡**——两侧标题/正文全文/置信度/时间并排，裁决按钮移入展开区 |
| 数据面 | 不确定点预答：业界 merge API（Zep/CRM）均**内联两侧记录快照**避免前端 N+1——默认扩 `GET /api/conflicts` 响应带 left/right 记忆体（后端一处改）；前端逐条拉 `/api/memories/{id}` 为兜底形态 |
| 键盘流 | j/k 或 ↑↓ 选行、`1`=留左 `2`=留右 `d`=驳回、Enter 确认、Esc 关闭——参照 Linear；页头常驻「本段剩余 N 条」进度 |
| 验收 | 任一 open 冲突不展开即可见两侧内容摘要；展开即见全文对照；键盘可完成一次完整裁决不碰鼠标；剩余计数随裁决递减 |
| **落地（b30/M107，2026-12-07）** | ✅ 后端：`GET /api/conflicts` 行附 additive 可空 `left_memory`/`right_memory` 内联快照（MemoryDto 投影；null = purged/缺行显式「已不在」；单侧矛盾右键 null；逐 id 点查避免前端 N+1——docs/api.md §1.5 双语随动）。前端 review.js：裁决行 expandable（caret + kind/id 摘要行内，按钮组移入展开区）+ 双栏对比卡（标题/正文全文/type/confidence/状态/时间并排）+ evidence 全文；键盘流 j/k/↑↓ 选行、1/2/d 预选（行内标记）、Enter 执行（confirmAction okBtn 默认聚焦——弹窗内 Enter 即确认）、o/Enter 展开、Esc 取消，短路三态（弹窗开着/输入元素聚焦/无 open 行）；页头「本段剩余 N 条」随裁决递减。实现坑记档：行 onclick + page-body 委托双绑定会双 toggle 抵消——改单点分发（委托内 qexp 按钮优先于行）。test-all rc=0（2036 过）+ accept-m3 ALL PASS |

### R7-B：指针族可导航 + 底账↔记忆双向互链

| 维度 | 内容 |
|---|---|
| 现状 | `memory-detail.js:73`：sources 指针（`lt:t:`/`lt:e:` 等）渲染为纯 `<code>` 文本不可点击；`transcript-detail.js` 只有裸 `<pre>` 全文，「这场会话沉淀了哪些记忆」零呈现。后端消费面契约已冻结（`GET /api/transcripts/:id` 双语义，frozen-contracts）——**后端有、前端断链** |
| 业界参照与默认裁决 | Langfuse trace↔observation 互链、Obsidian 反向链接、Mem0 记忆详情可溯源 conversation。记忆产品的核心信任感 = 可溯源。默认：① 指针按 `<kind>:<id>` 解析渲染为链接——`lt:t:` → `/app/transcripts/detail?id=`，指向记忆的族（`lt:e:`/`lt:promote:`/`lt:generalize:`/`lt:edit:`）→ `/app/memories/detail?id=`；② transcript 详情页新增「提炼产出」卡片，反查列出含该 source 的记忆 |
| 数据面 | 不确定点预答：`/api/memories` 现无 `source` 过滤参数（`memories.js:2` 只 type&status&scope&limit&offset&include_expired）——默认后端加可选 `?source=` 过滤（业界标准 query filter 形态），双后端等价测试随动 |
| 验收 | 任一 dream 产出记忆的 sources 可一键跳到底账原文；任一 transcript 详情页可见其提炼产出的记忆清单并逐条可跳；指针渲染不再出现裸 code 文本 |
| **落地（b31/M108，2026-12-07）** | ✅ **三偏离记档（对预答）**：① 等值 → **前缀**语义——`lt:t:` 尾段 content-addressed hash16 不可枚举，等值不可用，前缀 `lt:t:<machine>:<session>:` 是 transcript 反查硬约束；② owner 参 → **view 参**——memories 面无 owner 列（归属按 scope 反解），行级授权走 `scope_view()` 四通道谓词 SQL 下推（与 list_memories_ranged 同视图同语义）；③ 数据面走**新窄契约** `list_memories_by_source` 而非扩既有 `memories_by_source_prefix`（后者是软失效联动内部口——无可见性/分页，侦察补确认在档），query_ir 谓词单源、双后端等价用例（session 边界/数组任一元素/view 门/分页窗）、契约无缺省实现。serve `?source=`：仅可与 status 组合，其余过滤参数同现 400 fail-closed；空串六参守卫。前端：memory-detail `sourceLink`（`lt:t:` → 会话详情页 UI 径 owner 恒取请求者身份不收 owner 参数——ui.rs 2026-11-30 既有裁决；五记忆族尾段 → 记忆详情页；其余族降级纯 code =「无落地页族除外」条款）+ transcript-detail 提炼产出卡（反查逐条可跳，失败静默空态；覆盖边界记档：反查只命中直接源自行，链式产物经 sources 二跳）+ 死键四处清除（excerpt/untrusted/content_len/created_at 均非 DTO 键面）。`a code` 色继承可辨识。api.md §1.1 双语 + static_ui M108 冒烟。test-all rc=0（2040 过，854s）+ accept-m3 ALL PASS |

### R7-C：待审积压感知——Sider badge + 可见时轮询

| 维度 | 内容 |
|---|---|
| 现状 | `common.js` MENU 无 badge 机制、全站无轮询/SSE——dream 四管道持续自动产出 pending，用户不主动进 review 页永远不知道有新东西 |
| 业界参照与默认裁决 | GitHub PR 徽标 / Linear 未读计数 / Langfuse SSE 实时。默认：① Sider「审核」项常驻 count badge（open 冲突数 + pending 数，超 99 显示 `99+`）；② 30s 轮询 + `document.visibilityState` 不可见时暂停（业界默认形态）；③ SSE 记档不做（轮询已达标，SSE 属升级项非缺口） |
| 数据面 | 不确定点预答：现无 count 端点（列表用 limit+1 探测，批 15b A4b 决定）——badge 计数默认扩 `GET /api/stats` 响应加 pending/conflict 计数键（stats 已是聚合端点，扩键不破 accept-m7 冻结断言：加键不删旧键），badge 数据源单一 |
| 验收 | 造一条 pending 后 30s 内 Sider 出现 badge；切后台标签页无轮询请求；数字与 review 页实况一致 |
| **落地（b30/M107，2026-12-07）** | ✅ **侦察反转：零后端改动**——stats 现响应已含 `memories.by_status.pending`（M101 invalidation 段同源）与 `invalidation.conflict_open` 两键，账本预答「扩 stats 键」不必要（accept-m7 冻结面零触碰）。common.js：「审核」MENU 项常驻 `lt-badge`（两键合计，>99 显示 `99+`，title 拆分两数；active 反白配色）；30s `setInterval` + `document.visibilityState` 可见门（不可见跳 fetch）；失败静默（badge 保持旧值不刷错）。SSE 沿预答不做（轮询达标，升级项非缺口） |

### R7-D：列表查询状态 URL 持久化

| 维度 | 内容 |
|---|---|
| 现状 | `search.js`/`memories.js`/`transcripts.js` 的关键词与筛选条件全在内存 state：刷新即丢、无法分享「某 scope 的 conflict 记忆」视图、浏览器后退失效 |
| 业界参照与默认裁决 | URL-as-state 是成熟管理面铁律（Langfuse/Grafana/Supabase/Linear 全部如此）。默认：筛选/关键词/页码同步进 querystring（`history.replaceState`，载入时 `URLSearchParams` 初始化 state），纯前端零后端改动 |
| 验收 | 带筛选条件的页面 URL 复制到新标签页打开状态还原；刷新不丢；浏览器前进后退可用 |
| **落地（b32/M109，2026-12-07）** | ✅ search/memories/transcripts 三页各 `loadUrl`（`URLSearchParams` 初始化）+ `syncUrl`（`history.replaceState`——账本默认裁决铁则形态）；「前进后退可用」在该裁决下的语义 = 页内筛选动作不产生历史条目（后退回到来源页），分享/刷新不丢是主验收（记档备查）。零后端改动 |

### R7-E：搜索页增强——高亮 + 过滤组合 + 翻页

| 维度 | 内容 |
|---|---|
| 现状 | `search.js:30` 固定 `limit=20` 无翻页；snippet 纯截断无命中词高亮；无类型/scope/时间过滤组合 |
| 业界参照与默认裁决 | 搜索结果高亮是业界标配（Elastic/pg_search/tantivy 高亮、Algolia instantsearch 纯前端高亮）。默认：① 命中词**前端高亮**（按查询词子串匹配 `<mark>`，中文不做分词级还原——业界纯前端高亮默认做法）；② 过滤组合（type/scope 下拉）+ offset 翻页 |
| 数据面 | 不确定点预答：执行时核实 `/api/search` 现有参数面（docs/api.md）；若不支持过滤/翻页参数则后端加可选参数（业界标准），支持则纯前端 |
| 验收 | 命中词在结果中可见高亮；type+scope 组合过滤生效；结果可翻页且页码进 URL（与 R7-D 协同） |
| **落地（b32/M109，2026-12-07）** | ✅ **数据面核实**：过滤参数 type/scope 全支持（既有），翻页缺 → `/api/search` 加可选 `offset`（REST-only，MCP wire 冻结——沿 explain 先例；**落点裁决 = serve 面融合排序完成后裁窗**：召回 `limit+offset` 再 skip，零引擎改动零 wire 影响；融合序确定性核实过——向量路 tie id ASC / BM25 双形态 pg_search `score DESC, id ASC` 与 tantivy 同索引态确定序，同库同数据翻页稳定，跨写入抖动为业界通例；graph_hits/transcript 通道不裁窗）。前端：命中词前端高亮（esc 后按查询词 split/join 包 `<mark>`——先 esc 再包防嵌套击穿；中文按原文子串不做分词级还原，沿预答）+ type/scope 过滤组合 + prev/next 翻页 + 页码进 URL（R7-D 协同）+ URL 带 q 自动检索（分享直达结果）。api.md §2 双语 offset 行 + 集成用例四臂。test-all rc=0（2042 过，860s）+ accept-m3 ALL PASS |

### R7-F：图谱可视化——有引擎无脸面补齐

| 维度 | 内容 |
|---|---|
| 现状 | `search.js:82-85` graph_hits 渲染为 tag 字符串平铺；entities 页无任何图可视化。后端有 AGE/Neo4j/关系 CTE 三实现 + graph_hits 管线，是灵台对 Zep/Graphiti 的差异化能力，前端零承载 |
| 业界参照与默认裁决 | Zep graph view / Neo4j Browser 力导向 / Mem0 entity graph。默认：entities 页新增**只读邻域子图**（点实体展开一跳邻居，力导向布局）；库 = **vendored cytoscape.js 单文件静态引入**（业界自托管标准做法，不算编译，符合零构建哲学） |
| 数据面 | 不确定点预答：执行时核实 `/api/entities` 是否已回关系边（entities.js 有「关系」展示——大概率已有邻接数据）；缺邻居查询则补 REST 端点（GraphService 已有管线，加只读查询）。若 vendored cytoscape 被裁定违背哲学，兜底形态 = 缩进树（零新依赖），但默认取业界标准 |
| 验收 | 实体详情可看到一跳邻居关系图；节点可点击跳转对应实体；无邻居时降级为现有列表形态（降级铁则同构） |
| **落地（b33/M110，2026-12-07）** | ✅ **数据面预答兑现：零后端改动**——`GET /api/entities/{id}` 详情已回 `relations`（predicate/src/dst/source_memory）邻接数据，GraphService 邻居查询不缺。前端：vendored cytoscape 3.30.4 UMD 单文件（365KB，vendor/ 子目录——静态路由 `{*path}` 逐段白名单已兼容，零构建哲学沿账本默认裁决）+ entities 详情展开新增只读一跳邻域图（点=本实体高亮+一跳邻居、边=predicate 指向箭头、cose 力导向内置零扩展；邻居名从列表行解析落回 id 零超查；边去重）+ 节点点击导航对应实体（scrollIntoView + 行内展开——实体无独立详情页沿现有交互范式）+ 降级三态（无 relations 不渲染图区现有表格形态保持 / cytoscape 缺席静默降级 / `typeof window.cytoscape` 函数门）。i18n 双语 + static_ui M110 冒烟（vendor 完整性断言）。test-all rc=0（2043 过，678s）+ accept-m3 ALL PASS |

### R7-G：版本链 diff

| 维度 | 内容 |
|---|---|
| 现状 | `memory-detail.js` 版本表格只有 version_no/at/actor/reason + 回滚按钮。回滚是危险操作，用户看不到 v3→v4 改了什么就要决定是否回滚 |
| 业界参照与默认裁决 | Notion page history（版本对版本 diff 高亮）/ GitHub commit diff。默认：版本表加「对比上一版」，并排或行内 diff 高亮；diff 算法 = 前端手写词级 LCS（量小可行，业界 diff-match-patch 同思路，不引库） |
| 数据面 | 不确定点预答：versions 端点现响应无 body 快照（`memory-detail.js:88-95` 只消费四字段）——回滚 API 存在意味着库里有版本快照，默认后端扩响应带各版本内容快照（业界标准：版本 API 必带内容）；执行时核实双后端版本表 schema 后扩 |
| 验收 | 任一有 ≥2 版本的记忆可见相邻版本 diff（增删高亮）；回滚确认弹窗引用目标版本 diff 摘要 |

> **落地行（M111，2026-12-07）**：数据面预答兑现——`memory_versions.snapshot TEXT NOT NULL` 两后端 schema 均在（GET as-of 面既有消费），list_versions 扩列纯 additive 零迁移；`VersionRow` 四元组→五元组类型别名扩位，编译期强制 14 处消费点随动。serve versions 响应 additive 结构化 `snapshot` 键（解析失败 null 显式降级）。前端手写词级 LCS（`\w+` 折叠词 + 其余逐字符，中英通用零分词库；`DIFF_TOKEN_CAP=1500` 超限退化整段替换；dp 表 Uint32Array）——版本行「对比」按钮行内展开三字段 diff（快照语义 = 第 n 次变更前全文，故「v_n 对比更近一态」非链尾取 +1 快照、链尾取当前行，对比按钮恒有目标）；回滚弹窗摘要 = 变化字段 + `+n/−n` 纯文本（confirmAction body 走 textContent 不吃 HTML）。i18n 四键双语 + css diff 样式（暗色变量自适应）+ static_ui m111 冒烟。test-all rc=0（2044 过）+ accept-m3 ALL PASS。

### R7-H：全局命令面板（Cmd+K）

| 维度 | 内容 |
|---|---|
| 现状 | 13 个页面切换全靠 Sider 点击，无键盘全局入口 |
| 业界参照与默认裁决 | Linear/GitHub/Grafana command palette 是成熟管理面标配。默认：全局 Cmd+K（Windows Ctrl+K）浮层，来源 = 13 页静态路由模糊匹配 + `/api/search` 前 5 条记忆直达（300ms 防抖）；键盘 ↑↓ Enter Esc；纯前端 |
| 验收 | 任意页面 Cmd+K 唤起；键入页面名可跳转；键入记忆关键词可选搜索结果直达详情；Esc 关闭不残留焦点问题 |

> **落地行（M112，2026-12-07）**：纯前端零后端兑现。`command-palette.js` 零依赖——`<dialog>`+showModal 原生焦点托管承担「Esc 关闭不残留焦点」（关闭后浏览器还原调用处焦点，零自研陷阱代码）；common.js `init()` 尾部挂载 13 页自动覆盖，`MENU` 单源 export（与 Sider 共一份数据，过滤 group 行）；两级结果源 = 页面子串模糊匹配（标题/路径，即时）+ `/api/search?limit=5` 记忆直达（300ms 防抖、body 首行副行、seq 竞态门、失败静默降级）；↑↓ Enter Esc 键盘流；i18n 六键双语 + css AntD 语义变量暗色自适应 + static_ui m112 冒烟。test-all rc=0（2045 过）+ accept-m3 ALL PASS。

### R7-I：表格与呈现打磨包（五子条）

| 子条 | 现状 | 业界默认裁决 | 验收 |
|---|---|---|---|
| ① scope 筛选下拉化 | `memories.js:59` 手输文本框要求背 `personal:default` 规范 | 下拉/联想（`/api/scope-meta` 已有，teams.js 已消费——Supabase filter dropdown 范式） | scope 筛选零手输 |
| ② 真实总数 | `memories.js:44` total = `offset+rows.length`（窗口值非总数）；分页仅 prev/next | 列表 API 回 total（Langfuse 分页 meta 标准）+ 页码/总数展示。**注意**：本条推翻批 15b A4b「无 total 计数查询」省查决定——理由：业界分页一律带 total，COUNT 在记忆量级（1e4–1e6）成本可接受；偏离记档沿 §〇 规约 2 | 列表显示「共 N 条」；memories/transcripts 两页一致 |
| ③ 列排序 | 全站表格无排序 | 服务端 `order=` 参数 + 表头点击（前端当前页排序是业界反模式）；默认 modified_at/created_at/confidence 三列 | 排序进 URL（R7-D 协同）；双后端行为等价 |
| ④ 相对时间 | 全站 `slice(0,19)` 绝对时间戳（`memories.js:30` 等） | 相对时间（「3 分钟前」）+ hover title 绝对值（GitHub/Linear 默认） | 列表与详情一致；`<60s`「刚刚」、`<1h` 分钟、`<24h` 小时、其余日期 |
| ⑤ 空态 CTA | `memories.js:103` 等空态只有文案 | 空态带动作按钮/引导链接（AntD Empty 有 CTA 位；Mem0 空库引导接入） | memories 空态给出「如何写入第一条记忆」指引（integrations 入口）；search 无结果给出改写建议文案 |

> **落地行（M113，2026-12-07）**：五子条全落地，偏离三处记档（详见 `.superpowers/sdd/2026-12-07-lingtai-m113-presentation-polish/plan.md`）——① scope 下拉数据源改道：账本参照的 `/api/scope-meta` 是超管门（普通用户 403 不可达），改新增 `GET /api/scope-facets`（store 契约新原语 `distinct_scopes`，从调用者可见行取 facet，行级可见叠加；失败静默退化手输 input）；② total 走 `X-Total-Count` **响应头**非包络键（两列表面是裸数组，包络化是破坏性改形；GitHub 分页惯例，头缺席降级 null 不渲染 total 段；memories 双路径 count 同栈 + transcripts `try_join!(list, count)`）；③ 列排序 = store 契约 `MemoryOrder` 五值白名单 enum（`sql_fragment()` 恒附 `id ASC` tie-break 防 ULID 同毫秒随机段乱序）+ serve `?order=` 五 wire 值（裸列名降序直觉缺省 / `_asc` 后缀升序，非法 400）+ 表头 `cycleSort` 点击循环进 URL（R7-D 协同），dual_tests 等价用例随动（语料行间 sleep 2ms）；④ 相对时间 `relTime`/`relAt` 双键（四档 + hover title 绝对值），memories/transcripts/transcript-detail/memory-detail 四页一致；⑤ memories 空态 CTA（curl 写入示例 pre）+ search 无结果改写建议。

### R7-J：stats 时序图

| 维度 | 内容 |
|---|---|
| 现状 | `stats.js` 纯指标卡快照 + 审计事件流，无任何趋势呈现 |
| 业界参照与默认裁决 | Grafana/Langfuse dashboards 时序是标配。默认：近 30 天「记忆新增/审核裁决/矛盾发现」按日柱图，**纯 SVG 手写**（30 根柱，零新依赖——轻量场景业界也不上图库） |
| 数据面 | 不确定点预答：`/api/stats` 现无 by-day 聚合——默认后端扩响应加 30 天按日序列键（扩键不破冻结断言）；SQLite/PG 日期聚合走 SqlDialect 双方言 IR，等价测试随动 |
| 验收 | stats 页出现三组时序柱图；与列表页实况抽查一致；dark/light 两主题下可读 |

> **落地行（M113，2026-12-07）**：数据面预答兑现——store 契约新原语 `event_daily_counts(kinds, days)`（kind×day 分组，一次下推两后端等价，dual_tests 用例随动）；stats 响应 additive `"daily"` 键 `{days, added, approved, opened}`（30 天，day 轴 = 今日往前含今日，YYYY-MM-DD；零日 Rust 侧补齐连续轴）；**偏离记档**：`approved` = `memories.approved` + `conflicts.resolved` 两 kind 合并（人工审核裁决审计面一列承载，不拆第四张图，归并单点在 `api/mod.rs` 分桶）；前端 `dailyChart` 纯 SVG 柱图（W=520/H=120、零新依赖、`<title>` hover 精确值、fill 走 CSS 变量 dark/light 自适应）；daily 键缺席 = 旧形态服务端整卡隐去（降级铁则）。

### R7-K：transcript 结构化渲染

| 维度 | 内容 |
|---|---|
| 现状 | `transcript-detail.js:54` 全文裸 `<pre>`，无角色分段 |
| 业界参照与默认裁决 | Langfuse trace 输入输出分块 / ChatGPT 导出视图。默认：按角色分段渲染（user/assistant 视觉区分） |
| 数据面 | **本轮最大不确定点，预答规约**：先核实存储形态（ingest 13 家适配器切段后的 content 是拼接文本还是带角色结构）——① 库里有结构 → 后端响应扩结构化字段，前端分段渲染；② 纯文本 → 前端轻解析（Claude Code JSONL 行 role 字段），**解析失败兜底保持现有 pre 全文**（降级铁则同构：解析不出不报错不丢内容） |
| 验收 | 能解析出角色的 transcript 显示分段对话视图；解析不出的保持全文展示且无报错；内容零丢失 |

> **落地行（M113，2026-12-07）**：数据面预答 ② 兑现——核实结论：ingest 公共层切段后的 content 是**行首带角色前缀的拼接文本**（`[U] ` 用户行 / `[A] ` Agent 行，逐行首），非结构化字段，零后端改动。前端 `parseSegments` 逐行归段三分支（角色段延续行 / 前置段 / 头部零前缀首段，role null 保留原文），≥1 角色段才切对话视图否则 null——pre 全文兜底无报错不丢内容（降级铁则同构）；分段气泡 `lt-seg user/agent/plain`（user 右靠 primary / agent 左靠 / plain 虚线弱化）+ toggle 两形态往返（tr.view.raw ⇄ tr.view.chat），前缀标记由气泡角色标签承载正文零丢失。

## 三、批次草案与编号

| 批 | 主题 | 条目 | 说明 |
|---|---|---|---|
| b30（M107） | 审核闭环包 | R7-A + R7-C | ✅ **已落地（2026-12-07）**——conflicts 行内联双侧快照（stats 键侦察反转：现响应已含，零后端 badge 改动）；双栏对比 + 键盘流 + badge 落码，test-all rc=0 + accept-m3 ALL PASS |
| b31（M108） | 溯源互链包 | R7-B | ✅ **已落地（2026-12-07）**——指针可点 + 会话产出反查（?source= 前缀过滤窄路径，三偏离记档见 R7-B 落地行），test-all rc=0 + accept-m3 ALL PASS |
| b32（M109） | 检索体验包 | R7-D + R7-E | ✅ **已落地（2026-12-07）**——三页 URL-as-state（replaceState 铁则形态，零后端）+ 搜索高亮/过滤组合/offset 翻页（后端 offset 融合后裁窗，REST-only wire 冻结），test-all rc=0 + accept-m3 ALL PASS |
| b33（M110） | 图谱可视化 | R7-F | ✅ **已落地（2026-12-07）**——vendored cytoscape + 实体只读一跳邻域图（数据面预答兑现：relations 既有零后端改动，降级三态），test-all rc=0 + accept-m3 ALL PASS |
| b34（M111） | 版本 diff | R7-G | ✅ **已落地（2026-12-07）**——versions 响应 additive snapshot 快照键（VersionRow 五元组扩位）+ 手写词级 LCS 行内展开 diff + 回滚弹窗 diff 摘要，test-all rc=0 + accept-m3 ALL PASS |
| b35（M112） | 命令面板 | R7-H | ✅ **已落地（2026-12-07）**——command-palette.js 零依赖（dialog 原生焦点托管 + MENU 单源 + 页面匹配/搜索直达 300ms 防抖 + 竞态门），纯前端零后端，test-all rc=0 + accept-m3 ALL PASS |
| b36（M113） | 呈现打磨包 | R7-I + R7-J + R7-K | ✅ **已落地（2026-12-07）**——store 契约五原语扩形（MemoryOrder 白名单/count 扩 source/distinct_scopes/count_transcripts/event_daily_counts）+ serve 面（scope-facets 新路由/X-Total-Count 双列表/order 白名单/stats daily 三组）+ 前端九文件零依赖（三偏离记档见各落地行），test-all rc=0（2052 过）+ accept-m3 ALL PASS——**round7 R7-A…K 全部落地，全局收官** |

**编号占用**：批从 b30 起（b29 已收口）；M 从 M107 起（M105=b26 / M106=b27 已被 round6 占用）。

## 四、完成判定（DoD）——任务结束的必要条件

1. §二 **R7-A … R7-K 全部子条落地**，逐项验收口径通过（缺一不可收口）；
2. `scripts/test-all.sh` 四段全绿（`--all-targets` 口径，含 example 单测）+ clippy + fmt 零告警；
3. 动后端的面：双后端等价测试随动；store 契约新增方法无缺省实现；locales 键集守卫测试随动（新增文案全双语）；
4. docs 滚动更新：api.md（路由数与新增参数）/ architecture.md（呈现面语义若有变）/ testing.md（若新增验证面）；
5. 收口回标：逐项在本文件表格内补「落地（bXX，日期）」行（沿 round6 R6-D 先例）；对业界默认的偏离逐条记档理由；
6. 完成判定自证：收口前跑 `docker --context colima-dev ps` 确认容器存活，全绿 ≠ 双后端真跑过（testing.md §5.3 陷阱）。

## 五、来源

- 2026-12-06 会话「灵台 Web UI 对比业界成熟产品优化点」分析：`static/` 13 页逐页通读（common.js 装配 / memories / search / review / memory-detail / transcript-detail / stats / entities / handoffs / teams / users / webhooks / acl + app.css + api.js）
- 业界参照面：Langfuse（自托管可观测 UI 范式）/ Linear（键盘流与命令面板）/ Mem0·OpenMemory / Zep·Graphiti（图谱）/ GitHub·Notion（diff 与历史）/ CRM merge UI（冲突裁决）
- round6 账本（编号占用与回标格式先例）：docs/archive/specs/2026-12-06-lingtai-internal-backlog-round6.md
