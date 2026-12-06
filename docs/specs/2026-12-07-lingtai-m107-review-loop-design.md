# M107 设计 spec：审核闭环包——裁决去盲盒 + 积压感知（round7 R7-A + R7-C，b30）

**日期**：2026-12-07　**分支**：m107-review-loop（base = M106 合并后 main）　**裁定链**：round7 §二 R7-A/R7-C（收口铁则：全项必做）

## R7-A：矛盾裁决双栏对比 + 键盘流

### 现状（侦察底稿）

- review.js:153-163：左右 id 只显示 `slice(0,12)` 裸 code，evidence 截 46 字符——裁决靠盲猜。
- 后端 `GET /api/conflicts`（conflicts.rs:61-135）行 DTO 只有两侧 id，无记忆快照。
- 仓库已有 expandable 行范式（app.css:419-424 tr.expandable/.caret/.detail-cell；entities.js 先例）。

### 形态

- **后端**（一处改，业界 merge UI 预答：内联快照避免前端 N+1）：`conflict_dto` 加 `left_memory`/`right_memory` 两个 additive 可空键 = 两侧记忆体（MemoryDto 同形：title/body/type/confidence/status/created_at——复用既有 DTO 装配）；行批量取回（逐 id get_memory，缺行/purged → null，前端显式「已不在」）。**契约面**：加键不删旧键，docs/api.md §1.5 随动。
- **前端 review.js**：
  - 裁决行改造为 expandable（沿 entities.js:144-146 + app.css 范式）：行内保留 kind/id 摘要与 caret；展开区 = **双栏对比卡**（两侧标题/正文全文/type/confidence/状态/时间并排，null 侧显示 id+已不在）+ evidence 全文 + 裁决按钮组（留左/留右/驳回——按钮移入展开区，行内只留摘要）。
  - 键盘流（Linear 范式）：`j`/`↓` 与 `k`/`↑` 选行（高亮 `.selected`）、`1`=留左 `2`=留右 `d`=驳回（预选动作，行内标记）、`Enter`=执行（沿既有 confirmAction 确认弹窗）、`Esc`=取消/关闭弹窗；`Enter`/`o` 展开当前行。输入框聚焦时键盘流短路（不劫持打字）。
  - 页头常驻「本段剩余 N 条」（当前页 open 行计数，裁决后递减）。
  - 新图标按钮一律 aria-label（round7 §一 约定）。

### 验收（对照 round7 表）

不展开可见两侧摘要；展开见全文对照；键盘完成一次完整裁决不碰鼠标；剩余计数随裁决递减。

## R7-C：Sider badge + 可见时轮询

### 数据面（侦察反转：后端零改动）

`GET /api/stats` 现响应已含 `memories.by_status.pending`（stats.js:58-61 已消费）与 `invalidation.conflict_open`（81-87）——badge 数据源即此二键，**不加端点不扩键**（accept-m7 冻结面零触碰）。

### 形态（common.js）

- 「审核」MENU 项常驻 count badge（pending + conflict_open 合计，>99 显示 `99+`，title 提示拆分两数）。
- 30s `setInterval` 轮询 + `document.visibilityState === "visible"` 门（不可见跳过 fetch——业界默认形态）；轮询失败静默（badge 保持旧值，不刷 message）。
- SSE 不做（round7 预答：轮询达标，SSE 属升级项）。

### 验收

造 pending 后 30s 内 badge 出现；切后台标签无轮询请求；数字与 review 页实况一致。

## 共同约束

- i18n：新增文案 zh/en 两表各一行同键（static_ui.rs:271 平价守卫随动）。
- 零新依赖、零编译；纯手写组件层扩展（app.css 增 badge/对比卡/选中行类）。
- tests/static_ui.rs 冒烟随动（若可断言面新增）。

## 验收门

test-all rc=0 + clippy + fmt + accept-m3；docs：api.md §1.5（conflicts 响应加键）+ round7 账本回标。
