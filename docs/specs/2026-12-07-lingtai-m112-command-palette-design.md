# M112 设计 spec：全局命令面板 Cmd+K（round7 R7-H，b35）

**日期**：2026-12-07　**分支**：m112-command-palette（base = M111 合并后 main）　**裁定链**：round7 §二 R7-H

## 现状

13 页切换全靠 Sider 点击；全站无键盘全局入口。纯前端批（后端零改动——搜索走既有 `/api/search?q=&limit=5`）。

## 形态（common.js 全局装配）

- **唤起**：`Cmd+K`（macOS）/`Ctrl+K`（Windows/Linux）全局 keydown；任意页面生效。
- **浮层**：居中 overlay（自定义 div + 遮罩，沿 .lt-modal 视觉族新增 .lt-palette 类；不用 `<dialog>` 以便输入框自动聚焦控制）。
- **来源两组**：
  1. 13 页静态路由模糊匹配（pinyin 不做——中文标签子串匹配 + 路径前缀匹配；如键入「记忆」命中 memories 页）；
  2. `/api/search?q=<输入>&limit=5` 记忆直达（**300ms 防抖**；命中行 = title 摘要 + scope tag；Enter 跳记忆详情）。
- **键盘**：`↑`/`↓` 或 `Tab/Shift+Tab` 移动、`Enter` 执行（跳页/跳记忆）、`Esc` 关闭（焦点还原到唤起前元素——无焦点残留）。
- 鼠标点击同 Enter；空查询显示 13 页路由组（记忆组空）；请求失败静默（只显示路由组）。
- i18n：占位文案/分组标题双语键。

## 验收（对照 round7 表）

任意页面 Cmd+K 唤起；键入页面名跳转；键入记忆关键词选搜索结果直达详情；Esc 关闭不残留焦点。

## 验收门

test-all rc=0 + clippy + fmt + accept-m3（rust 源零改——纯 static/ 面）；i18n 双语键；round7 账本回标。
