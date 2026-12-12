# M70 多模态起步——会话图片引用占位（GAP-8 第一步）

2026-11-28 立线。GAP-8 多模态子面（裁定：协调会话代答 + 界面确认）；文档摄取子面维持递延（定位张力成立）。

## 背景与读数

- Claude Code 会话 JSONL 中图片以 base64 内嵌（`{"type":"image","source":{"type":"base64","media_type":...,"data":...}}`），**无路径可引**；ingest `extract_text` 只取 `type=="text"` part——image 无声丢弃（`crates/lingtai-ingest/src/adapters/claude_code.rs`）。
- 本机 60 文件实测分布：**tool_result content 数组内 image 121 张**（Read 工具读图回传，主损失源）｜user 顶层 image 4 张。
- 业界参照：Zep 会话图片引用形式入库、mem0 实验性图像记忆存引用——「无损保留引用、caption 后补」是公认起步形态（协调会话调研）。

## 裁决链

- **R-M70-1 引用形态**：源无路径 → 底账落**占位引用行** `[图片 sha256=<64hex> mime=<m> bytes=<n>]`（sha256 对**解码后字节**算，内容指纹语义，跨源可比可去重）；本体留源 JSONL——session_key + 指纹重扫可定位，「引用」= 溯源锚。
- **R-M70-2 覆盖面**：顶层 parts 的 image part + tool_result content 数组内的 image part（读数 121:4，tool_result 是主源）。**tool_result 的 text 仍剥离**（M35 契约不变）——只 image 产占位行；纯 tool_result 行（无 text part）从「空文本跳过」变为「产出占位行入语料」（底账记录读图事实）。
- **R-M70-3 检索面不解码**：占位行作为普通文本流入切段/索引（无 vision/无嵌入特殊处理）；已核 Redactor 十条正则与占位行零碰撞。
- **R-M70-4 退化分支**：base64 解码失败或 `data` 字段缺失 → `[图片 sha256=? mime=<m>]`（记存在不记指纹）；source 非 base64 形态同退化（url 形态本机零实证，不写——同 trae 惯例）。
- **R-M70-5 范围**：claude-code adapter 先行；helper 就位待其他 adapter 复用（各自递延）。transcripts schema/检索/dream/MCP **零改动**（占位行即文本）。

## 改动面

1. `crates/lingtai-ingest/Cargo.toml`：+ `base64 = "0.22"`（sha2 已在 workspace）。
2. `crates/lingtai-ingest/src/adapters/claude_code.rs`：`extract_text` 扩三 part 形态（text / image / tool_result 内 image）；content 取值引用化（免整行 Value 克隆，快审 Minor-3）。
3. 测试：占位行格式（已知 1×1 PNG 向量）/ 退化分支（坏 base64、data 缺失、非 base64 source）/ 既有 MINI 契约零漂移。
4. 文档：docs/integrations.md 双语采集节 + architecture 远期候选「多模态记忆」行滚动；backlog GAP-8 回标。

## 零漂移声明

无 image 的会话文件解析逐字节不变（新 part 形态此前产 None，仍产 None 或 text）；全部既有测试照绿是门槛。

## 快审（READY_WITH_MINOR）收口

- Important-1 spec 文件 Write 假成功未落盘——本文件即补（快审实证后重写）。
- Minor-2 `data` 缺失时 `decode("")` 成功产空摘要占位（形似有效指纹）——TDD 修复：data 取不到直接走退化分支。
- Minor-3 `message.content` 的 `.cloned()` 按行克隆 MB 级 base64——引用化收口。
