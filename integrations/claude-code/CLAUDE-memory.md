## LingTai 记忆规范
- 会话启动的检索序（M32，spec §A3-1）：先 `mem_search type=user`（画像——长期偏好与特征，快速进入状态）+ `mem_search type=semantic`（知识块——已验证规则），需要过程细节再全类型检索（episodic 是单次场景）；需要过程细节/出处时 `mem_source` 顺指针下钻——semantic 的 lt:e: 条目到情景原件（可再下钻），episodic 的 lt:t: 条目到 transcript 原文（M34）。
- 涉及既往工作/偏好/教训的问题，先用 MCP 工具 `mem_search` 检索，再回答。
- 用户说"记住这条 / 以后都这样"时，调用 `mem_add`（type 按 episodic=单次事件、procedural=固定流程、semantic=已验证规律 选择；未经两个独立场景验证不得标 semantic）。
- 新会话注入的【LingTai 记忆索引】只是目录，细节用 `mem_get` 深读。
- 上下文压缩（/compact 或自动压缩）前会再次注入该索引并指示压缩摘要保留记忆线索——压缩后若发现线索丢失，以 `mem_search` 找回而非臆造。
- lingtai 服务端不可达时（MCP 调用失败 / `lingtai doctor` FAIL），fallback 到共享记忆本地副本：先 Read `<shared_cache_dir>/MEMORY.md` 总索引，按 scope 定位后读子目录 `MEMORY.md`，或直接 Grep 该树（frontmatter 的 scope/type/tags 均可作 grep 锚点）。副本为 `manifest.toml` 的 `generated_at` 时刻快照，引用时如实标注；离线期间写操作不可用（如实告知用户，不臆造写入成功）。
