## LingTai 记忆规范
- 会话启动的检索：直接 `memory_search` 全类型混合检索（M36 终局裁定 A3-1 type 路由判负，不按 type 分轮；配置了 reranker 时命中自动重排，episodic 与 semantic 同池参与）；需要过程细节/出处时 `source_view` 顺指针下钻——semantic 的 lt:e: 条目到情景原件（可再下钻），episodic 的 lt:t: 条目到 transcript 原文（M34）。
- 涉及既往工作/偏好/教训的问题，先用 MCP 工具 `memory_search` 检索，再回答。
- 用户说"记住这条 / 以后都这样"时，调用 `memory_add`（type 按 episodic=单次事件、procedural=固定流程、semantic=已验证规律 选择；未经两个独立场景验证不得标 semantic）。
- 发现自己记的记忆有误或过时：调用 `memory_edit` 提修正（至少传 body / title / tags / confidence 之一，未传的保持原值）。目标是本人库、服务端开了自动审、且编辑后内容的判定分达到阈值时，同一次调用就会生效并返回改后的记忆（procedural 记忆除外，仍走人审）；其余情况返回待审的提案，由人工在工作台批准——不要替审批去调别的工具。
- 发现某条记忆已被新事实取代：调用 `memory_deprecate`，`reason` 写清为什么过时（评审人读的就是它）。个人库 + 自动审开启时目标立即置为 conflict（退出检索、仍可溯源）；团队 / 项目库与 procedural 记忆返回待审提案。
- 用户交代的将来事项（约定/计划/待办，如"周五记得和小王复盘"）用 `memory_add` 挂 `trigger_at` 可选键（RFC3339 绝对时间，服务端归一 UTC）；到期提醒出现在会话启动注入的【LingTai 到期提醒】段（已触发、待确认的事项，未 ack 会一直出现；按触发时间先后最多列 30 条；超出时段尾有一行「另有 N 条…未列出」的提示，那不是提醒）；详情用 `memory_get` 取全文，处理完成后调用 `reminder_ack` 摘除提醒（行本体保留为普通记忆，幂等可重放）。
- 新会话注入的【LingTai 记忆索引】只是目录，细节用 `memory_get` 深读。
- 上下文压缩（/compact 或自动压缩）前会再次注入该索引并指示压缩摘要保留记忆线索——压缩后若发现线索丢失，以 `memory_search` 找回而非臆造。
- lingtai 服务端不可达时（MCP 调用失败 / `lingtai doctor` FAIL），fallback 到共享记忆本地副本：先 Read `<shared_cache_dir>/MEMORY.md` 总索引，按 scope 定位后读子目录 `MEMORY.md`，或直接 Grep 该树（frontmatter 的 scope/type/tags 均可作 grep 锚点）。副本为 `manifest.toml` 的 `generated_at` 时刻快照，引用时如实标注；离线期间写操作不可用（如实告知用户，不臆造写入成功）。
