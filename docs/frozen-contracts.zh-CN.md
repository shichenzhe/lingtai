# 冻结契约（frozen contracts）

[English](frozen-contracts.md) | 简体中文

> **定位**：本文件是 LingTai 冻结契约的唯一权威——条款全文、修订规则与既有授权扩展面。CLAUDE.md 的冻结节为速览并链接至此，冲突时以本文件为准。修订任何条款须控制器显式授权并记 SDD 账本。

## 冻结契约与兼容铁则（动任何东西前必读）

1. **验收脚本修改冻结**。现状验证面如下：
   - **活跃**：`scripts/accept-m3.sh`（PG serve 端到端验收——cargo 的 serve e2e 全部跑 sqlite、`dual_tests` 只到 store 层，这是 cargo 覆盖不上的唯一面）；公共骨架 `scripts/lib.sh`（同修改冻结）；`scripts/test-all.sh`；`scripts/devlog-bootstrap.sh`。
   - **归档**：`scripts/archive/` 下 accept-m1（**永冻结**的用户契约，身份保留）、m2、m5、m7、m8、m9、m30、m31、m32、m44、m46 与 cleanup-tmp——内容零改动，复跑直接 `bash scripts/archive/accept-m<N>.sh`。归档依据：dream 十 pass 各有专测（13 个测试文件）、MCP wire 三件（`mcp/tests/{direct,rest,smoke_stdio}`）、`tests/{handoffs,project_team}.rs` 与 cli real-serve e2e 已在 cargo 全量覆盖。
   - **修改规则**：任何验收脚本（含归档件与 `lib.sh`）的修改须控制器显式授权并记 SDD 账本，修订处在脚本内注释标记裁定号。
   - **已知损失**：全链串联视角（真 serve + 调度器 + stub LLM 的 bash 端到端，如 /review 观测 e2e、管理面 UI）不在日常验证面——需要时复跑归档脚本。
   - 历史修订明细与裁定号：`.superpowers/sdd/<plan>/progress.md`。
2. **`config.example.toml` 零生效键**：只许注释（`example_config_effective_keys_frozen` 测试锁定）；sed 目标串 `8420` / `./data` / `interval_secs = 300` 不可触碰。
3. **MCP wire 稳定**：工具签名与参数形状不变；新能力走新工具、REST-only 可选参数（explain、since/until 即此形态）或 additive 键。既有授权扩展面：第五件工具 `mem_source(id)` 与 `mem_get` 的 additive `sources_readable` 键；第九/十件工具 `skill_list(limit?, scope?)` / `skill_read(name)`（M92，R-M92-2——库内直读 skill 通道；渲染器单源于 lingtai-mcp，与 gen skill-md 落盘逐字节同源）；`mem_search` 返回为对象包络 `{hits, graph_hits?}`（已记档的破例——工具名、参数名、hits 条目形状不动；数组顶层无法 additive 挂键，旧索引式消费者按 `.hits` 适配）。**M94 additive 记档（2026-11-30）**：协议代际升级至 2026-07-28（与 2025-06-18 双代际并广告——新代际走逐请求 `_meta` 的无会话直连）；新增 `server/discover` 与 `subscriptions/listen` 为协议面 additive（工具签名/参数形状/返回包络不变）；OAuth authorize 响应补 `iss`（RFC 9207 合规，additive）。**M95 additive 记档（2026-11-30）**：MCP skills 供给面（SEP-2640）——四个协议方法 `skills/list` / `skills/get` / `resources/list` / `resources/read`（仅在 `[mcp] skills_supply` 为 true 时 capability 广告；false = M94 的纯工具形态）与两路订阅通知 `notifications/resources/list_changed` / `notifications/resources/updated`（由 supply-relevant 事件 kind 经 `subscriptions/listen` 循环点亮）均为协议面 additive——十件工具签名/参数形状/返回包络不变，SKILL.md 字节恒单源于 `render_skill_md` 渲染器。REST 面新增一条 additive 路由 `GET /api/events`（事件游标增量读——webhook 投递面与 MCP 订阅循环消费的同一 `list_events_since` 原语；**限记忆变更四 kind + payload 白名单投影（memory_id/target_id/memory_ids）**——终审 R-M95-F-1 口径，替代早前「payload 仅元数据」表述；无记忆正文）。**M96 additive 记档（2026-12-02，到期触发记忆）**：第十一件工具 `mem_ack(id)`（到期提醒消费确认——M92 加工具先例；返回 `{acked: n}`，幂等）与 `mem_add` 的 additive 键 `trigger_at`（RFC3339 到期触发时刻，归一 UTC；M85 `expires_at` 同形）。REST additive 面：`POST /api/memories/{id}/ack` + `GET /api/due` 两路由、save/PATCH/upsert 的 `trigger_at` 键、`GET /api/events` kind 白名单四→六（`memory.due`/`memory.ack`）且 payload 白名单增 `trigger_at`（正文仍永不出）、`/api/stats` additive 顶层 `prospective` 段 `{pending, fired_24h}`（dream 五键冻结不动）。配置面：`[prospective] scan_secs`（缺省 60、0 = 关）——示例文件只注释。零漂移保持：不写 `trigger_at` 的行为逐字节不变；缺省扫描循环无到期行零事件。
4. **基线行为契约**（accept-m1 锁定）：工具语义、save 返回 ULID（stdout 末行）、审核缺省 pending 等。
5. **兼容铁则**：单 token / 无鉴权 + 缺省配置 = 既有行为**零漂移**；全部既有测试与验收脚本不改照绿是每批门槛。
6. `/api/stats` dream 段恒五键（accept-m7 冻结断言）。
7. **不设第三路图检索**。真实语料 A/B（v4 devlog 冻结库：1342 记忆、8565 link 边、混合形态、219 查询）的判负读数：

   | 配置 | MRR | r@5 |
   |---|---|---|
   | 双路融合基线 | 0.8531 | 0.9725 |
   | 基线 + 图路（w=0.1） | 0.688（-19.4%） | 0.9450 |
   | 基线 + 图路（w=0.3） | 0.6888 | 0.9450 |

   两臂读数同伤、与权重无关——即第三路 RRF 本身污染排序（link 边「同主题」弱共识挤出强命中）。据此，`[search]` 的 `graph_weight` / `edge_weight_floor` 键、explain 的 `graph_rank` 键、`rrf_add_road` 均不存在于现行代码。边层保留为共享设施：`memory_edges` 表、dream link pass、`GET /api/graph`、AGE/Neo4j 图投影、实体图谱（独立实现，零依赖被废代码）。`graph_hits` 块刻意在**排序之外**消费图（独立上下文、不进融合）——正是本判负得出的设计教训。
