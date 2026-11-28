# M74 本地目录文档摄取（GAP-8 薄做）

2026-11-28 立线。用户裁定：GAP-8 文档子面**薄做**——只吃本地目录 markdown，不做 Notion/GDrive 等云连接器（底账定位内最小延伸）；T-5 SDK 同场裁定不做（自有 CLI 客户端够用）；T-9 MCP OAuth 由另一会话 M73 承做。

## 接入形态

ingest adapter 家族新成员 `"docs"`（`DocsAdapter`）——`lingtai ingest docs --path <目录>` 直接通；serve `[ingest] agents` 加 `"docs"` 即增量调度（水位键 `ingest:docs:<path>` 复用）。CLI 入口/切段/脱敏/幂等 upsert 链零改动，全部搭既有管道。

## 裁决链

- **R-M74-1** agent wire 值 `"docs"`（小写连字符同族）；`supported_agents` 12→13 additive（测试断言随滚）；transcripts.agent 落 "docs"，encode/检索面（M53）天然受益。
- **R-M74-2** 扫描：递归只吃 `.md`（.txt 等其他扩展递延）；`project` = root 目录名；`ts` = 文件 mtime 转 RFC3339（时间保真链不断）；路径字典序（确定性会话序，同 list_jsonl_dir 口径）。
- **R-M74-3** 每文件一条 message（整文件、Role::User），一文件一 RawSegment → 切段后每文件独立 `-w001` 段（不同主题不混段）；24k 截断兜底；按 `##` 标题切块递延。
- **R-M74-4** 无默认根：`default_roots()` 空 → 必填 `--path`（文档目录无天然默认位置；既有报错文案自然指路）。
- **R-M74-5** markdown 内 `![](path)` 图片引用/链接是纯文本天然保留（M70 精神零改动）。
- **R-M74-6** **`SessionFile` 加 `rel_path: Option<String>` 字段**（additive）：list→parse 的相对路径传递通道（strip_prefix(root) 去扩展名，`/` 原样保唯一性——跨目录同名 .md 不互覆 session_id）；既有家恒 `None` 零漂移；`session_key` = rel_path。

## 改动面

1. `crates/lingtai-ingest/src/adapter.rs`：SessionFile +rel_path；supported_agents +docs；registry 注册。
2. `crates/lingtai-ingest/src/adapters/docs.rs`：新 adapter（walk 递归 .md + mtime→RFC3339 + 整文件一消息）。
3. 既有 ~7 处 SessionFile 构造点补 `rel_path: None`（--all-targets 全编译面收口）。
4. 测试：目录树 fixture（嵌套/同名不同目录/非 .md 排除/mtime 透传）+ registry + 无默认根 + 既有 12 家零漂移。
5. 文档：integrations 双语采集节 + configuration agents 注释 + backlog 回标（含 T-5 终态行）。

## 零漂移声明

既有 12 家 adapter 行为逐字节不变（rel_path 恒 None；docs 不在既有 agent 名单内无路由交叉）；全部既有测试照绿是门槛。
