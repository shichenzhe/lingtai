# M113 设计 spec：呈现打磨包——表格五子条 + stats 时序 + transcript 分段（round7 R7-I + R7-J + R7-K，b36）

**日期**：2026-12-07　**分支**：m113-presentation-polish（base = M112 合并后 main）　**裁定链**：round7 §二 R7-I/R7-J/R7-K

## R7-I 五子条

### ① scope 筛选下拉化（memories.js:59）

- 数据源**业界默认（Supabase data-driven values）**：先试 `GET /api/scope-meta`（超管得全量清单）；403（普通用户门面，guard.rs:112-117）→ **降级**为当前列表已加载行的 scope 值聚合 + 保留手输兜底（datalist 联想形态，零 404 面）。零后端改动。

### ② 真实总数（推翻批 15b A4b——偏离已由 round7 表记档）

- **业界默认（GitHub/HTTP 标准）**：`/api/memories` 与 `/api/transcripts` 列表响应加 **`X-Total-Count` 头**（裸数组 body 形状零破坏——响应形状是 REST 消费面契约，换 envelope 是 breaking change，头是纯 additive）。
- 后端：两 handler 各配一条 COUNT 同 WHERE 查询（store 契约新增 count 方法**无缺省实现**，sqlite/pg 双实现 + 等价测试随动）；COUNT 成本在记忆量级（1e4–1e6）可接受（round7 表已裁定推翻 A4b，理由在案）。
- 前端：两页显示「共 N 条」+ 页码/总数（`.lt-pager` 升级页码形态）。

### ③ 列排序（服务端 order）

- ListQuery 加 `order`（白名单：`modified_at|created_at|confidence`，`asc|desc` 缺省 desc；非法值 400）——store 面 `list_memories_ranged` 扩 (order_col, order_dir) 参数（契约既有方法加参，双后端实现随动；白名单映射 SQL 片段防注入）。transcripts 列表同构（列族少：at/created_at）。
- 前端：表头点击切换排序（当前列表数据排序是业界反模式——round7 表点名）；order 进 URL（R7-D 协同）。

### ④ 相对时间（全站）

- common.js 新 `relTime(s)` helper：`<60s`「刚刚」/`<1h`「N 分钟前」/`<24h`「N 小时前」/其余日期；`title` 属性保留绝对值（GitHub/Linear 默认）。zh/en 双语键（i18n 插值 {n}）。
- 各页本地 fmtAt 收编到 helper（列表页与详情页两个变体统一）。

### ⑤ 空态 CTA

- memories 空态：「如何写入第一条记忆」指引卡（内联短指引——CLI/MCP/REST 三行示例文本；自包含零外链）。
- search 无结果：改写建议文案 + 「清除筛选」按钮（一键重置 state）。

## R7-J stats 时序图

- **后端**：stats 响应加顶层 `timeline` 键（additive，accept-m7 dream 五键冻结面零触碰）——`timeline:[{date:"YYYY-MM-DD", memories:N, resolutions:N, conflicts:N}] × 近 30 天`。数据源：memories.created_at 按日计数 + events 表 `memories.approved`（裁决）与 `conflicts.opened`（矛盾发现）按日计数。store 契约新增 `timeline_counts(days, now)` **无缺省实现**，日期分桶 SQL 走各自方言（sqlite `date()` / PG `::date`），等价测试随动。
- **前端**（stats.js）：三组按日柱图——**纯 SVG 手写**（30 根柱/组，柱高线性映射，tooltip title 数值；色用 CSS 变量——dark/light 双主题可读；零依赖，轻量场景业界也不上图库）。

## R7-K transcript 结构化渲染

- **预答规约执行**：实现时先核实生产 segment content 形态（ingest segment_session 产出的行格式；以真实落库行为准）。形态①（行内有角色结构）→ 前端轻解析（逐行 JSON 或 `role:` 前缀），user/assistant 视觉分段（气泡/左右缩进——手写样式）；形态②（纯文本）→ 保持现有 pre 全文。
- **兜底铁则**：解析不出（空/坏 JSONL/无角色行）→ 现有 pre 全文展示，无报错无丢失。
- 顺带修 R7-B 遗留的三键错位（excerpt/untrusted/content_len 消费面——若 b31 已修则本条只剩解析面）。

## 验收门

test-all rc=0 + clippy + fmt + accept-m3；count/order/timeline 三面双后端等价测试；i18n 双语键全量随动；docs：api.md（X-Total-Count/order/timeline 键）+ architecture.md（timeline 数据面若深）+ round7 账本回标（含 ②推翻 A4b 的偏离记档援引 round7 表原文）。
