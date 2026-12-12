# M109 设计 spec：检索体验包——URL 状态 + 搜索高亮/过滤/翻页（round7 R7-D + R7-E，b32）

**日期**：2026-12-07　**分支**：m109-search-ux（base = M108 合并后 main）　**裁定链**：round7 §二 R7-D/R7-E

## R7-D：列表查询状态 URL 持久化（纯前端）

- 面search.js / memories.js / transcripts.js（三页各自的筛选/关键词/页码）。
- 载入时 `URLSearchParams(location.search)` 初始化 state；state 变更时 `history.replaceState` 同步 querystring（不刷页面）；浏览器前进后退经 `popstate` 还原（监听重载 state）。
- 页码进 URL（offset 或 page 键）；空 state = 清掉对应键（URL 保持最小）。
- 分享/刷新/后退三面还原（round7 验收原样）。

## R7-E：搜索页增强

### 现状（侦察底稿）

- search.js:30 固定 `limit=20` 无翻页；snippet 纯截断（102-105，180 字符）无高亮；无过滤组合 UI。
- 后端 `/api/search`（search.rs:20-51）：q/type/scope/not_type/not_scope/tags/since/until/include_expired/explain **已在**；**缺 offset**（289 行 limit 裸取）。

### 形态

- **后端（一处改）**：SearchQuery 加可选 `offset`（默认 0）；handler 以 `limit + offset` 向引擎取候选后切片 `[offset..]`（浅分页，业界标准；引擎接口零改动）。
- **前端**：
  - ① 命中词前端高亮：按查询词（q 原串分词——空白切分；中文整串子串匹配，不分词级还原——业界纯前端高亮默认做法）在 title/body/snippet 中 `<mark>` 包裹（esc 后替换，注意先 esc 再标记防注入）。
  - ② 过滤组合：type/scope 两个下拉（type 用固定枚举；scope 用当前页结果出现的 scope 值聚合 + 手输兜底——R7-I① 的全站 scope 下拉在 b36 统一做，本页先按本方案实现）＋可选时间 since/until 输入（浏览器 date 输入）。
  - ③ 翻页：prev/next offset 控件（沿 .lt-pager 范式），页码进 URL（R7-D 协同）。

## 验收（对照 round7 表）

命中词高亮可见；type+scope 组合过滤生效；结果可翻页且页码进 URL；带状态 URL 新标签打开还原。

## 验收门

test-all rc=0 + clippy + fmt + accept-m3；search offset 的 handler 测试随动（含越界 offset=0 语义）；i18n 双语键；docs：api.md §1.2 参数表 + round7 账本回标。
