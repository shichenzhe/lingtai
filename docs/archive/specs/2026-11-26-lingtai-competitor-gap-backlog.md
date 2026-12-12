# 灵台竞品差距待办清单（2026-11-26 调研基准）

> 状态：**规划档**（过程产出，非现行事实源；与 `docs/architecture.md` §12「远期候选」互补——§12 是一句话候选，本文每条带业界背景/核实现状/落点线索，供独立领取）。
> 来源：2026-11-26 两路官方源实查调研（七家记忆平台：Mem0/Zep-Graphiti/Letta/Cognee/LangMem/Supermemory/Honcho；八类编码 Agent 原生：Claude Code/Cursor/Codex/Augment/Continue/Windsurf-Devin/SpecStory-Conductor/OpenMemory-BasicMemory 等）+ 灵台代码与文档逐项核实。
> 用法：每条自带背景与验收线索，**可独立领取并行推进**；开工时走 brainstorming → spec（`docs/archive/specs/` 惯例）→ SDD。领取后在条目标注里程碑号。

## 0. 定位注记（本清单的筛选原则）

2026 年该品类剧烈洗牌：Letta 转型 agent harness（MemFS 强制化）、Augment 资产出售给 Harness（2026-10）、Windsurf 并入 Cognition 更名 Devin Desktop、Continue 被 Cursor 收购后停更；同时编码器原生记忆快速内卷（Claude auto memory 全链 + 官方 memory tool API、Codex memories、Cursor/Devin rules 体系）。独立记忆层的生存位 = 灵台已有的**跨 Agent 中立 + 自托管 + 治理严格**。本清单优先收录强化该生存位的项（GAP-1/2/3），企业市场门票其次（M50），其余按价值排队；纯托管云能力（多租户 SaaS、合规认证）不入清单——那是定位问题不是功能缺口。

---

## 已立项

**M50 LDAP 认证 + 多 token**（原 GAP-4「SSO/SCIM」的落地形态）——spec：`docs/archive/specs/2026-11-26-lingtai-m50-ldap-auth-design.md`（用户裁定：三面全做 / 多 token 并存 v16 / 超管在后台 `/users` 页由默认管理员分配；LDAP 组映射、SCIM、OIDC/SAML 为否决/递延项）。**已合并 main**（2026-11-26，分支 `m50-ldap-auth`：login 管道三面 + JIT 建号 + v16 user_tokens + PATCH is_admin + 令牌子页 + `[auth.ldap]` 校验六条 + openldap 容器矩阵 + 文档滚动；test-all 四段全绿）。

---

## 第一梯队：业界已收敛成标配、灵台真缺

### GAP-1 Skill 产物化（建议最大项，单独会话先行 brainstorming）

> **已合并 main**（15ef8cb，2026-11-27 协调会话串行合并，零冲突）：M55 · 分支 `m55-skill-artifacts` @d4ea667 终审 Ready（spec：`docs/archive/specs/2026-11-26-lingtai-m55-skill-artifacts-design.md`——v1 = gen 第三 target skill-md 分发面编译视图，治理全复用记忆流；dream 提炼 pass 递延）——第一梯队 GAP-1..5 全部收口

- **业界背景**：2025-2026「skill」成各家标配收敛方向——Zep v4 **Agent Skills**：从 agent 任务 trace 学习→编译为**版本化工件**（验证/审批/回滚/发布，经 MCP 或 SDK 读取）；Cognee **Skills**：过程性 playbook、dataset 作用域、可分享；Letta skills（习得与自生成）；SpecStory **Lore**（把历史会话挖成 Claude Code agent skills）；Claude Code / Codex 的 SKILL.md 生态（`/init` 已可生成、`/import` 跨牌迁移）。
- **灵台现状**：procedural 记忆类型 + `lingtai gen --target agents-md` 输出的是**文本清单**——不是可分发、可版本化、可审批、可被客户端直接装载的执行资产。自家远期清单已列「skill/resource 统一上下文包」，但业界已从候选变标配，紧迫度上调。
- **价值论证**：灵台的差异化恰是「跨 Agent 中立」——Claude/Codex/Cursor 各自的 skill 格式互不相通，中立方可做**一次沉淀、多端分发**（gen 已有 agents-md/cursor-rules 双 target 先例，扩 SKILL.md 是同一模式）。且审批/版本化可直接复用既有版本链 + 门禁 + 审计治理面——竞品里只有 Zep 有等价物。
- **落点线索**：procedural 记忆 → skill 工件的编译步（dream 新 pass 或 gen 新 target）；分发形态对齐各家（`.claude/skills/`、SKILL.md、`.cursor/rules`）；审批走既有 review 流。
- **依赖/并行性**：与 gen/dream/记忆模型交叉面大，**不宜与其它项混线**；独立会话先行设计。

### GAP-2 Agent 自编辑记忆（MCP 面补 update/deprecate）

> **已领取并完成**：M51 · 分支 `m51-agent-self-edit`（2026-11-26 领取并合并 main；spec：`docs/archive/specs/2026-11-26-lingtai-m51-agent-self-edit-design.md`）

- **业界背景**：Claude 官方 memory tool 六命令（view/create/str_replace/insert/delete/rename，客户端本地文件）；Letta self-editing memory（核心范式）；OpenMemory MCP 有 `delete_all_memories`；mem0 MCP 有 get/update/delete——**让 Agent 自己治理记忆**是共识能力。
- **灵台现状（已核实）**：MCP 五工具 add-only（mem_search/mem_get/mem_add/mem_capture/mem_source）——Agent 只能堆积不能整理；REST PATCH 与 status 裁决是 admin+ 门槛，Agent 够不着。
- **价值论证**：记忆堆积不治理会劣化检索质量（decay/merge 是服务端视角，Agent 视角的「这条过时了/这两条是一件事」补不上）。灵台治理严格恰是差异点——自编辑**过门禁**（产 pending 版本链提案，人审生效）反而是别家没有的形态。
- **落点线索**：additive 新工具名 `mem_edit`/`mem_deprecate`（不违 MCP wire 冻结——新工具名属 additive 面）；产出落 pending 版本链，走既有 review；审计事件族。
- **依赖/并行性**：独立，可立即开工；与 GAP-3 无共享面。

### GAP-3 在线反馈信号 + 使用分析

> **已领取并完成**：M52 · 分支 `m52-feedback-signals`（2026-11-26 领取并合并 main；spec：`docs/archive/specs/2026-11-26-lingtai-m52-feedback-signals-design.md`）

- **业界背景**：Mem0 有 feedback 机制参与排序与 decay；Cognee Cloud 有 **memory coverage**（按 agent 提问给记忆覆盖打分、找缺口）+ analytics/activity 页；Mem0/Letta ADE/Zep 全有 dashboard 分析。灵台调研七家中六家有分析面。
- **灵台现状（已核实）**：检索质量闭环**零用户信号**——REST 面无任何反馈端点（grep 无 feedback 命中）；`/api/stats` 五键冻结无下钻（自家远期已列「stats UI 下钻」）；eval 是离线 harness（自起临时 serve 不碰真库），线上无 telemetry。
- **价值论证**：decay/merge/upgrade 全靠离线 heuristics，没有「哪条被采纳/哪条恒不命中/mem_get 下钻率」信号，记忆质量演进是开环。这也是 GAP-9 公共基准之外的**自有数据护栏**。
- **落点线索**：hits 反馈端点（search 结果采纳/无用打分，MCP 面可 additive 键）+ dream decay 消费信号；分析走**新端点/新页**（`/api/stats` dream 段五键是冻结断言，不动）。
- **依赖/并行性**：独立；信号采集先落库（events 表 additive），消费侧（decay 权重）二期。

### GAP-4 企业 IdP → 已立项 M50（LDAP）

余项记录：LDAP **组映射**（R-M50-3 否决项，读数后议——组查询 fail-open/closed、降级时机、与库内 is_admin 双源裁决）、SCIM 自动供给、OIDC/SAML。**背景**：Zep（SSO+SCIM+审计日志留存 1 年）、Letta Enterprise（SAML/OIDC+RBAC）、Conductor/Windsurf-Devin（SAML/SCIM）全有；灵台认证止步 token 是企业部署门票缺口。

---

## 第二梯队：明显差距，有定位取舍

### GAP-5 会话原文检索（transcripts 只写不查）

> **已领取并完成，已合并 main**（44a2d58 + 31cc2e2，2026-11-26，worktree/分支已清）：M53 · 分支 `m53-transcript-search`（spec：`docs/archive/specs/2026-11-26-lingtai-m53-transcript-search-design.md`——owner 硬门/escape_like/摘要投影；原「已领取」标注漏更终态，2026-11-28 清单终验时补）

- **业界背景**：Cursor **Conversation Search**（本地索引跨数千会话）；SpecStory `search` 对 sessions.db 全文检索；Codex thread 全文搜索（含 git 分支名）；Conductor 归档可恢复含聊天记录。
- **灵台现状（已核实）**：transcripts 底账按 `(owner, machine, session_id)` upsert 沉淀，但 35 路由里只有按 id/`lt:t:` 指针直取——**无 list/search 端点**，会话底账是只写不查的暗仓（仅能经记忆指针下钻）。
- **价值论证**：交接单/L0/encode 都吃 transcripts，但「上个月那个会话里聊了什么」这类原始回查无路径；采集了 12 家 Agent 的会话数据却不可搜，是存量价值浪费。
- **落点线索**：`GET /api/transcripts`（owner 门 + 分页 + 时间/scope 过滤）+ 搜索（复用 BM25 面或轻量 FTS；owner 行级过滤是硬门——复用 §4.2 行级谓词先例）；UI 可后置。
- **依赖/并行性**：独立，可立即开工。

### GAP-6 实体消歧/别名 + bi-temporal as-of 查询

> **已合并 main**（e9a023c，2026-11-27 FF 本地合并，用户裁定）：M57 · spec：`docs/archive/specs/2026-11-27-lingtai-m57-entity-alias-asof-design.md`——Part B as-of 快照直取（门按命中形态 scope）+ Part A 别名表 v18（source 列）/pass 二期三级判同/查询侧别名解析；business-time 递延——第二梯队首项收口

- **业界背景**：Zep/Graphiti 招牌能力——LLM 实体消歧（模糊合并/别名）、bi-temporal 边（valid_at/invalid_at，失效不删除，可答 point-in-time「当时为真」查询）。
- **灵台现状**：实体合并精确匹配起步（规范化名），`entity_aliases` 表 additive 远期已列；查询侧实体识别关键词/子串（LLM 抽查询实体递延）；版本链 + conflict 软失效在，但无 as-of 查询 API。自家递延清单共识项，列为「业界已验证方向」。
- **落点线索**：别名表 additive + dream entity pass 二期（LLM 判同）；as-of 查询走版本链（`GET /api/memories/{id}` 加 `?at=` REST-only 参数）。
- **依赖/并行性**：图谱面（M47 后续），与 GAP-5/2 独立。

### GAP-7 per-user 数据导出/抹除（GDPR/离职清理）

> **已领取并完成，已合并 main（da26a8e，2026-11-27 用户授权直接合并）**：M56 · 分支 `m56-user-purge`（2026-11-27 领取并实现；spec：`docs/archive/specs/2026-11-27-lingtai-m56-user-export-purge-design.md`——裁定 R-M56-1..12：分层抹除〔物理删本体 + events 匿名化 + tombstone〕/ export 双格式 jsonl|md / 两档 memories|full / export 超管|本人 + purge 仅超管 / 共享 scope 不删 + 幸存版本链 actor 匿名化 / 零 schema 迁移；终审小修波 `3202266` 补 gen_cache L0 摘要与 dream_state per-owner 键族清理 + R-M56-10 三方记档 + runbook AGE/Neo4j 镜像补偿）。落点：T1 `2263134`（export_user_data DAO）/ T2 `d0794f9`+`15c6ad6`（purge DAO + handoff 父引用修复）/ T3 `c2c6634`（tantivy 删文档原语）/ T4 `dd868d5`→`1734086`→`1de0c87`（serve 端点 + 两轮修复回合）/ T5 `316ec75`（CLI `--owner` + 非对象 body 加固 + 文档滚动）。终验：整分支终审 Ready to merge: Yes + test-all 四段 rc=0（1517 passed）；M57 main 合入 `f282c62` 零冲突遗留（计数合成：表 17/v18 来自 M57、45 路由/54 handler 来自 M56）；SDD 账本 `.superpowers/sdd/2026-11-27-lingtai-m56-user-purge/`。

- **业界背景**：Cognee 有 GDPR 姿态（柏林主体、DPO、数据主体工具）；托管平台均有审计/合规面。
- **灵台现状（已核实）**：`DELETE /api/users` 只级联 scope_acl（M50 后加 user_tokens），**记忆/transcripts/events 全部留库**；export 是 sqlite 全库 markdown / PG 走 pg_dump，无 per-user 口径——成员离职或数据主体请求时无工具面。
- **落点线索**：`GET /api/users/{u}/export`（记忆+transcripts 打包，脱敏口径对齐）+ 抹除端点（分档：仅记忆 / 含 transcripts / 含 events；与版本链/审计的保留义务要先裁定）。
- **依赖/并行性**：独立；**建议在 M50 之后做**（user_tokens 级联刚定型，避免两轮迁移打架——非硬依赖）。

### GAP-8 文档/多模态摄取（会话外知识源）

> **文档子面已领取（2026-11-28）**：M74 · 分支 `m74-docs-ingest` · 领用会话 = 主推进会话——**薄做**（用户裁定）：本地目录 markdown 摄取走 ingest adapter 新形态（`docs`），云连接器不做；spec `docs/archive/specs/2026-11-28-lingtai-m74-docs-ingest-design.md`。
> **递延项（M74 快审 R-M74-9）已领取**：M75 · 分支 `m75-ingest-roots` · 2026-11-28——serve `[ingest]` per-agent roots 通道（`[ingest.roots]` 段，R-M75-1..4）；spec `docs/archive/specs/2026-11-28-lingtai-m75-ingest-roots-design.md`。

> **多模态子面已完成，M70 已合并 main（no-ff 87e6e6a，2026-11-28 协调会话串行合并）**：M70 · 分支 `m70-media-refs` · 领用会话 = 主推进会话（M67 线延续）——会话图片引用占位行（`[图片 sha256=<指纹> mime=…]`，本体留源 JSONL；覆盖顶层 + tool_result 内 image）；五提交（回标 `9fde1c2` → 实现 `8f9bad9` → 文档双语 `a97c0a4` → spec 补落 `490711a`〔首写假成功快审实证后补〕→ 快审修复 `a600d88`）；spec `docs/archive/specs/2026-11-28-lingtai-m70-media-refs-design.md` R-M70-1..5；快审 READY_WITH_MINOR 三项全收口；test-all rc=0 1629 passed（含 M69/M71 并流增量）；树指纹 `71a3002` 终验 + 文件交集零代码交汇（代码树恒等免复跑）。**文档摄取子面维持递延**（定位张力成立，未领）。

- **业界背景**：Supermemory `/v3/add` 多模态（PDF/网页/图片/音频）+ 连接器（Notion/GDrive/S3/Gmail/GitHub/Crawler）；Mem0 图片/PDF；Zep v4 企业连接器矩阵（Drive/Slack/Notion/Gmail/Teams/SharePoint/Snowflake/Databricks）；Basic Memory 是 markdown 知识库形态。
- **灵台现状**：只吃 agent 会话日志（ingest 10+2 家）+ 手工 save。**多模态是真实损失**：Claude Code 会话含大量截图，采集时全部丢弃（自家远期已列「多模态记忆」）。文档摄取则与「记忆底账 ≠ RAG 知识库」的定位有张力——**需先裁定边界再动工**。
- **落点线索**：多模态起步 = transcripts 原文引用图片路径 + 检索面不解码；文档摄取若做，走 ingest adapter 家族新形态（非 dream 面）。
- **依赖/并行性**：多模态与文档摄取可分两线；均需先过定位裁定。

### GAP-9 公共评测基准口径

> **已完成（第一步）**：M58 · 分支 `m58-public-bench` · **已合并 main**（merge --no-ff，2026-11-27）——LoCoMo/LongMemEval runner 落地（`--dataset-format auto|lingtai|locomo|longmemeval` 官方 JSON 直读/auto 探测/convert_bench 提库 `eval_datasets` 模块）+ `complete_with_usage` token 计量 + 报告 additive 三键（dataset.format/qa_judge.judge_form/qa_judge.token_usage）+ judge 沿严格 0/1 口径声明 + 双语文档（获取指引/天花板披露 bge-m3 r@20≈0.716/许可证自查）；spec `docs/archive/specs/2026-11-27-lingtai-m58-public-bench-design.md`（R-M58-1..7）；终审 READY_WITH_MINOR + 修复波 APPROVED + 全量 ALL PASS。**第二步（嵌入模型选型）首读数已出（2026-11-27，主会话读数段——无代码改动）**：devqa-m43 A/B 臂 bge-m3 0.8359/0.9416/0.7918/0.7471 对 Qwen3-Embedding-0.6B 0.7720/0.8729/0.7477/0.7276——候选负 6-7pp，**bge-m3 留任（读数背书）**；caveat：Qwen3 系 instruction-aware 而灵台调用面裸 query（欠优用法非上限）——**新候选小项：嵌入调用面 per-model instruction 前缀已领取并完成（M67 · 分支 `m67-embed-instruction`，2026-11-27——`EmbedCfg.query_prefix` + `embed_queries` 查询面双调用点，缺省 None 零漂移）；带前缀复测臂 C = 0.7964/0.9030/0.7541/0.7432（较裸 query +2.4/+3.0pp 召回但仍全面落后 bge-m3 ~4pp）——**终局：本负载 bge-m3 留任，0.6B 档满血判负；8B 档/领域微调为天花板剩余路径（递延）**；读数落 docs/testing.md §1.1。递延项另含 auto 路径双读内存优化（显式旗标可绕过）。
> **第二轮（8B 档）已收口（2026-11-28，用户裁定）**：devqa-v4 双臂重跑（m43 数据集 /tmp 已失，预备案替代集——两臂内部可比、不与一轮跨集直比）——Qwen3-Embedding-8B 满血 0.9220/0.9817/0.8375/0.8349 对 bge-m3 基线 0.9312/0.9702/0.8388/0.8394：全面持平（R@20 +1.1pp 唯一领先，R@5/QA 微落后，temporal −5pp），**4096 维迁移 + 数倍推理成本不构成换模理由——Qwen3 嵌入族全线终局，bge-m3 留任封盘；天花板剩余路径仅领域微调（维持递延）**。随线工装修复：serve_toml EXTRA embedding 段与参数段重复键让位（1d6b0b6）。读数 docs/testing.md §1.1 二轮段
> **终章立项（2026-11-28，用户三裁定）**：M77 · 分支 `m77-finetune-data`——微调数据集生成器（`lingtai gen --target finetune-data`，合成放大 + hard negatives 挖掘，训练外部 recipe）；spec `docs/archive/specs/2026-11-28-lingtai-m77-finetune-data-design.md`。

- **业界背景**：Mem0 开源 **memory-benchmarks**（LoCoMo/LongMemEval/BEAM 三 runner、LLM judge、token 效率、web UI 逐题比对）并发布 v3 数字（LoCoMo 91.6 / LongMemEval 93.4）；Supermemory 自建 **MemoryBench**（开源）+ 发布 SWE-ContextBench（2026-02，编码场景 FAIL_TO_PASS 55.95% 综合第一）；Honcho 自报 LoCoMo 89.9。评测数字已成该品类的营销/可信度通货。
- **灵台现状**：`lingtai eval` 自有口径（recall@k / MRR，自起临时 serve）——工程等价物在，无公共基准对齐、无对外可比数字；且自家已知嵌入模型召回天花板（A 组实证 gold 双路 top-100 不进——r@20 天花板本质路径，远期已列「更强嵌入模型选型」）。
- **价值论证**：对外可比 = 传播面与选型可信度；对内 = 换嵌入模型/dream 改动时的回归护栏（比自有口径更硬）。
- **落点线索**：eval 扩公共数据集 runner（LoCoMo/LongMemEval 起步）；与嵌入模型选型联动推进（同一条线的两步）。
- **依赖/并行性**：独立；建议与「更强嵌入模型」合并为一条线。

---

## 第三梯队：短项速览（小项/纯取舍）

| # | 项 | 业界参照 | 灵台落点 | 量级 |
|---|---|---|---|---|
| T-1 | NL 时间解析（「上周的…」） | Mem0 temporal reasoning；mcp-memory-service | **已完成，已合并 main（FF 6acbd81，2026-11-27）**：M60 · 分支 `m60-nl-time-parse`——改写器双产物协议（关键词+`TIME:` 时间行 fail-open 解析/`TimeRange::from_rewrite_pair`/改写点前移合并使时间档吃 over-fetch 窗口/显式 since-until 优先/服务器时区锚）；explain 口带外 `rewritten_time`（MCP 零变化）；spec `docs/archive/specs/2026-11-27-lingtai-m60-nl-time-parse-design.md`（R-M60-1..9）；终审 READY_WITH_MINOR + 全量/accept-m3 双绿 | 小 |
| T-2 | 复合过滤 AND/OR | Mem0 V2 filters | **已完成，已合并 main（no-ff，2026-11-27，改号让先 M61 守卫线保号）**：M62 · 分支 `m62-composite-filter`——`/api/search` type/scope 多值（逗号分段/字段内 OR/跨字段 AND 不变/≤64 段钳制/空段 400 严格式）+ MemFilter/KnnFilter Vec 化三路 OR-of-list（tantivy 单值零漂移/SQL 参数化 IN/knn）+ 多段 ACL 任一 denied 403 + MCP wire 零变化；spec `docs/archive/specs/2026-11-27-lingtai-m62-composite-filter-design.md`（R-M62-1..6）；终审 READY_WITH_MINOR + 修复波 APPROVED + 全量/accept-m3 双绿；递延：跨字段 OR/嵌套树、pgsearch tuple drop 序竞态（IMP-1 既有面）、M20 锁实例级背离观察 | 小 |
| T-3 | Webhook/事件外发 | Zep webhooks | **已完成，已合并 main（no-ff，2026-11-27 用户授权直接合并）**：M64 · 分支 `m64-webhooks`（八提交：spec + T1-T4 + 快审修复波 + 终验补丁 ×2；spec `docs/archive/specs/2026-11-27-lingtai-m64-webhooks-design.md`——R-M64-1..8；SDD 账本 `.superpowers/sdd/2026-11-27-lingtai-m64-webhooks/`）——拉取游标调度器 + REST 动态管理面（webhooks 表 v19 + 四路由，47 路由终值）+ 周期重投 N 轮跳过 + HMAC-SHA256 手写 + **R-M64-8 单调 ULID**（同毫秒漏投根治）；终验 test-all rc=0（1615 passed；两补丁 = 既有 PG 迁移测试期望账 v18 滞后 + CRUD 断言 [1] 索引运气依赖）；与自家远期「交接单主动推送（webhook/IM）」同线。**递延项已收口，M69 已合并 main（no-ff 7084530，2026-11-28 协调会话串行合并）**：M69 · 分支 `m69-webhook-backoff`（四提交：spec `6e3fb80` → T1 实现 `1008d25`〔7 files +640/-52〕→ 领取回标 `0ad92c1` → 终审 M-1 锁测 `5f7ff7b`；spec `docs/archive/specs/2026-11-27-lingtai-m69-webhook-backoff-design.md` R-M69-1..5）——next: kv 退避节奏（缺省即启用）/dead: 连续 skip 自动禁用流（webhook.disabled 审计）/保序游标跳过流不动/三配置键；终审 READY_WITH_MINOR（0C/0I，Minor-2 阈值切换历史累积保守向递延记档）；树指纹恒等 `4f451ff` 终验（分支基点 9da929f=合并时 main HEAD，树恒等故分支 test-all rc=0 即合并树验证 + accept-m3 ALL PASS + 409 passed）；**M72 事件回放已合并 main（no-ff 3ddd2b3，2026-11-28 协调会话串行合并；树指纹 122772a 恒等终验）**：`POST /api/webhooks/{id}/replay {after?}` 游标回拨补历史（缺省全量/禁用 409/审计 webhook.replayed/计数滚动 48——顺带清偿 M64 中文文档与 CLAUDE.md 计数漏更两处历史欠账）；spec `docs/archive/specs/2026-11-28-lingtai-m72-webhook-replay-design.md`（R-M72-1..4）；轻量终审 READY_WITH_MINOR 两 Minor 当场收口。**余递延四项裁定为不做终态（2026-11-28 协调会话裁定，监督线论证采纳）**：① 乱序并行投递——串行吞吐在自托管订阅规模下充裕，慢端点面已由 M69 退避解掉，并行化破 R-M64-5 游标单线崩溃安全，量价倒挂；② Web UI 管理页——R-M64-2 用户裁定「curl 够用」，REST 五路由齐全，UI 纯维护负担；③ 单事件 redeliver——需 v20 投递记录表写入放大为低频运维买单，M72 replay 已覆盖补历史主用例，at-least-once + 接收方按 X-Lingtai-Delivery 幂等是业界责任分界；④ since=RFC3339——after 取 X-Lingtai-Event 头即同补投语义，时间形态冗余。四项均增强型便利非缺口，主用例已被 M64-M72 落地面覆盖。**「禁用通知外发」已天然收口免做（2026-11-28 裁定——搭车 webhook.disabled/webhook.updated 审计投递）**——M69 落 `webhook.disabled` 审计事件（webhook_sched.rs）+ 手动 PATCH 走 `webhook.updated` 审计，M64 投递面 `kind_matches`（空=全订/`webhook.*` 通配）使其他启用订阅自动收到两类事件的 HMAC 签名投递——通知外发免费搭车，零代码缺口（行号级证据抽查通过） | 中 |
| T-4 | 他牌记忆/rules 导入 | Claude `/import`、Codex `/import`、`/init` 吸收 `.cursor/rules`/`.windsurf`/`.clinerules` | **已领取并完成，已合并 main（424f909，2026-11-27 用户授权直接合并）**：M59 · 分支 `m59-import-memories`（spec：`docs/archive/specs/2026-11-27-lingtai-m59-import-memories-design.md`——裁定 R-M59-1..7；SDD 账本 `.superpowers/sdd/2026-11-27-lingtai-m59-import-memories/`）。落点：T1 `3e1f1be`+`d7b1bf0`（ingest 改名 + devlog-bootstrap 跟改）/ T2 `28c9c0c`（五格式解析器族）/ T3 `4be1f5c`（入库编排 + e2e + dry-run）/ T4 `cbdc820`+`b082908`（文档滚动 + 冒烟）/ 改号 `2956b90`（撞号让先 M58→M59）/ 终审小修 `9c186b6`。终验：整分支终审 Ready to merge: Yes + test-all 四段 rc=0（1554 passed；首跑 rc=1 = M20 守卫锁滞留假红〔占锁 pid 自灭后单跑绿〕）；与 M58 评测线零冲突合并（CLI 计数滚动方唯一 = 19） | 小中 |
| T-5 | Python/TS SDK | 六家全有 + LangChain/LlamaIndex/CrewAI 等框架生态 | REST 面 SDK；MCP 已覆盖编码客户端，SDK 面向自研 app 嵌入场景 | **不做（2026-11-28 用户裁定：自有 CLI 客户端够用）** |
| T-6 | install 目标扩展 | mem0 编辑器插件家族（Claude Code/Cursor/Codex/Kimi/OpenCode/Antigravity） | **已完成，已合并 main（no-ff 5a3b367，2026-11-27 用户授权直接合并）**：M63 · 分支 `m63-install-targets`（提交 6dbfde9 实现 + 266a59c 快审修复；SDD 账本 `.superpowers/sdd/2026-11-27-lingtai-m63-install-targets/`）——v1 收两家：gemini-cli（`~/.gemini/settings.json` mcpServers merge）+ opencode（`~/.config/opencode/opencode.json` 的 `mcp.servers.lingtai` 异构 argv 形态，V2 两级键路径——V1 扁平形官方已标 deprecated 不写，快审 Important 裁定）；顺手 DRY：JSON merge 守卫四助手收口 install 侧三处重复块与 uninstall 四家键删除；终验 test-all rc=0（1588 passed；两跑假红 = openldap 未起 + M20 守卫半开残留，环境非代码）。**trae 递延**（落点零证据——trae 无公开 MCP 配置文件路径实证，样本到手再收） | 小 |
| T-7 | 限流/配额 | 托管平台标配 | **已完成，已合并 main（FF b018aa0，2026-11-27）**：M68 · 分支 `m68-rate-limit`（M67 让号 embed-instruction 线）——固定窗 60s per-user（token 指纹 sha256 前 16 hex，提取复用 auth.rs 三通道同源）；`[server] rate_limit_per_min` 缺省 0=关零漂移；启用时超限 429+Retry-After+X-RateLimit-* 头；/api/* + /mcp 一层覆盖（auth_mw 外层=先 401 后限流无效凭证不占配额），UI/login 不入；spec `docs/archive/specs/2026-11-27-lingtai-m68-rate-limit-design.md`（R-M68-1..6）；opus 终审 READY_WITH_MINOR + 全量/accept-m3 双绿；递延：混合凭证根治（auth extensions）/客户端 Retry-After 退避/全局总闸/分布式限流 | 低优先 |
| T-8 | 静态加密 | Cognee 传输/静态加密 | **已裁定递延实现+文档兜底收口（M71，2026-11-28 协调会话裁定）**：应用层列加密不做——结构性理由：检索语料即秘密（transcripts/memory 正文是 BM25/向量索引必须直视的内容，加密列无法参与索引）；SQLCipher 仅 SQLite 无 PG 等价物破双后端铁则；业界自托管同类（开源 mem0/Zep）同侧不内置。落点：deployment.md §5 双语补「静态加密」小节（磁盘/卷加密兜底配方+边界说明，SEC-4 同风格）——分支 `m71-static-encrypt-doc` | 低优先 |
| T-9 | MCP OAuth（远程托管 MCP） | mcp.mem0.ai（OAuth+API key）、supermemory MCP（OAuth 按空间授权） | **已终态（M73，2026-11-28）**：内置轻量 AS（授权码+PKCE S256+public client kv 注册+零 JS 同意页）+ JWT HS256 第五通道（super claim 跟随授权者，/mcp 门 M9-T4 零改动——超管 JWT 直连/普通用户走 local 网关）；53 路由；递延见 spec R-M73-8（工具层身份贯穿独立候选/refresh/匿名限流） | ~~低优先（内网场景）~~ 用户裁定开工 |

---

## 安全加固（SEC，独立于功能差距；2026-11-26 管理员判定路径安全审查产出）→ 已全部落地 M54

> 审查结论背景：管理员判定**机制本体经逐路径核查无问题**——32 字节 CSPRNG token（`auth.rs:597`）、明文不落库（sha256 等值查，R-M15-1）、bootstrap 恒时全表比较不短路（`auth.rs:166-176`）、三通道时序不泄露、DB 读失败 fail-closed 401、身份每请求现查（`is_admin` 变更即时生效无缓存窗口）、管理门统一收口 `management_denied`（`auth.rs:421-427`）、/mcp 直连非超管 403、最后超管锁死单语句原子（`sqlite.rs:1866-1890`）、审计 payload 只含 username。**以下四项是凭证生命周期与传输面的周边隐患**，与功能差距线正交，可独立领取。
>
> **已领取并完成，已合并 main（bf7f4ce，2026-11-27）**：M54 · 分支 `m54-security-hardening`（2026-11-26 领取并完成；spec：`docs/archive/specs/2026-11-26-lingtai-m54-security-hardening-design.md`；SDD 账本 `.superpowers/sdd/2026-11-26-lingtai-m54-security-hardening/`）。四项落点：**SEC-1** token TTL = v17 `user_tokens.expires_at` + login `expires_in_secs` body 键 + CLI `--ttl-secs` + 令牌子页到期列（T1 `b8c49ff` + T2 `3609831`/`6c126c5`）；**SEC-2** 无鉴权非回环启动警告 + **SEC-3** `[server] cookie_secure`（T3 `0831be7`）；**SEC-4** `environments/cluster/nginx.conf` log_format `$uri` 配方（serve 静态测试锁定）+ deployment「凭证与日志面」小节（T4 `9b9b3aa`）。全部 additive 零漂移；终验 test-all 四段 rc=0（1453 passed）+ 整分支终审 Ready to merge: Yes；终审小修波 `cf1d55e`（审计枚举补笔 + PG 自愈臂补测）。

### SEC-1 token TTL / 过期策略

- **隐患**：token 无 TTL、无过期语义——泄漏即长期有效；用户 token 只能靠管理员全量 reset 或禁用整号兜底，bootstrap 超管 token 更换需改配置重启。M50 v16 `user_tokens` 补了**单枚吊销**，但**过期仍是空白**。
- **落点线索**：`user_tokens` 加 `expires_at` 列（additive 迁移 v17）；认证等值查过滤 `expires_at IS NULL OR expires_at > now`；`issue_token` 支持 TTL 参数（配置缺省 = 永久，零漂移）；`lingtai login --ttl`；UI 令牌子页显示到期。**排在 M50 之后**（同表两轮迁移）。
- **量级**：中。

### SEC-2 启动警告：无鉴权 + 非 loopback bind

- **隐患**：缺省 `lingtai serve` = bind `0.0.0.0:8420` + 无鉴权——服务一次亮到所有网卡，管理面（`/users`/`/acl`，`management_denied` 的 `None => None` 信任态放行）对内网任何人全开。「内网信任期」是有意定位，但 safe-by-default 缺失，缺省路径无任何提示。
- **落点线索**：启动时判定「未配置 auth **且** bind 非 loopback」→ stderr/stdout warn 一行（指路 `[server] auth_token`）；`doctor` 同步提示。纯 additive（缺省行为不变，零漂移铁则不破）。
- **量级**：小。

### SEC-3 cookie `Secure` 标志配置项

- **隐患**：Set-Cookie 只有 `HttpOnly; SameSite=Lax; Path=/`（`auth.rs:730`）——TLS 终止在 nginx 的形态 C 下，cookie 可被同网络明文 HTTP 侧读取；纯 HTTP 部署下 token/cookie 明文过网。
- **落点线索**：`[server] cookie_secure = true` 配置键（缺省 false 零漂移）；开启后 Set-Cookie 追加 `Secure`；部署文档 TLS 段联动。
- **量级**：小。

### SEC-4 `?token=` 的日志面收口

- **隐患**：`?token=` 是浏览器登录官方姿势，query string 落**服务端 access log + 形态 C nginx 日志**（nginx 缺省完整记 query——灵台自带部署样例就会把超管 token 记进日志文件）；浏览器历史/书签同面。redirect 剥参只救地址栏救不了日志。**M50 表单登录已落地**（2026-11-26：`/login` 表单 + CLI `lingtai login`）——人类用户迁移到 `/login` 的红利已可兑现，但程序化/bookmarked 用法仍在。
- **落点线索**：`environments/cluster/` nginx 样例加日志脱敏（`map $args` 或 log_format 规避 `token=` 值）；deployment 文档明示该面与缓解；README/登录页引导人类走 `/login`（M50 后可启动）。
- **量级**：小（文档+样例为主）。

### 记录在案、暂不动工（低危观察项）

- **恒时小缝**：`resolve` 先静态表后 DB——bootstrap token 命中不做 DB 查询，时序可区分呈递 token 属哪个源；哪个源不是高价值秘密，不为垫齐加查表。
- **login CSRF（M50 引入后）**：`?token=` 对任意页面 GET 生效，攻击者可以自己 token 构造链接令受害者以攻击者身份登录（受害者写入落攻击者可见 scope）；需受害者点攻击者构造的灵台 URL，面窄；表单登录普及后此面萎缩。
- **login 信息分层（M50 spec 补一行边界）**：403 disabled 需先过 LDAP bind——账号存在性只对持有效 LDAP 凭证者泄露，低风险。

---

## 并行推进建议（2026-11-26 基准）

> ⚠️ **撞号警示（2026-11-27）**：**M61 已被守卫锁重试线占用并合并 main（f7178eb）**——`m61-composite-filter`（T-2 复合过滤）开线在先但合并在后，按「先合并者保号」须**改号 M62**（先例 M58→M59：spec/裁决号/backlog 全链替换，见 `.superpowers/sdd/2026-11-27-lingtai-m59-import-memories/` 改号提交 2956b90）。开线前先查本文件回标防撞号。

- **四线并行基准（2026-11-26，三线已完成）**：M50（LDAP/多 token，**已合并 main** 2026-11-26）‖ GAP-2（M51 自编辑，**已合并 main**）‖ GAP-3（M52 反馈信号，**已合并 main**）——剩 GAP-5（transcripts 检索）无共享面可立即开工。M50 已落 `users` 表迁移 v16，GAP-7 等 per-user 面项的前置已满足。
- **SEC 节全部小项、与功能线正交可随时插入**：SEC-2/3/4 不动 schema 可即做；SEC-1 排 M50 后（`user_tokens` 同表两轮迁移）——**已全部落地 M54**（2026-11-26 领取并完成，分支 `m54-security-hardening`，四项落点见 SEC 节回标）。
- **GAP-1（skill 产物化）单独一会话**：交叉面最大（gen/dream/记忆模型），先 brainstorming 裁定工件形态再排实现。
- **需先过定位裁定**：GAP-8（文档摄取边界）、T-5（SDK 是否做）。
- 每条开工时在本文件条目处标注里程碑号与分支名，避免双会话撞条目。
