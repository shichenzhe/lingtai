# 冻结契约

[English](frozen-contracts.md) | 简体中文

> **定位**：本文件是 LingTai 冻结契约的唯一权威——CLAUDE.md 的冻结节为速览并链接至此，冲突时以本文件为准。修订任何条款须控制器显式授权并记 SDD 账本。

## 冻结契约与兼容铁则（动任何东西前必读）

1. **验收脚本**：`scripts/accept-m1.sh` **永冻结**（用户契约）；accept-m2..m9 与 accept-m30 起的各验收脚本 **房冻**——修改须控制器显式授权并记 SDD 账本（修订处在脚本内注释标记裁定号）。
   - **当前活跃面**（2026-11-25 用户两轮裁定精简后）：`scripts/accept-m3.sh`（PG serve 端到端——cargo 的 serve e2e 全是 sqlite、`dual_tests` 只到 store 层，这是唯一补不上的面）+ 公共骨架 `scripts/lib.sh`（**房冻**）+ `scripts/test-all.sh` + `scripts/devlog-bootstrap.sh`。
   - **归档于 `scripts/archive/`**（内容零改动，bash 直接可跑）：accept-m1（永冻结身份保留）/ m2 / m5 / m7 / m8 / m9 / m30 / m31 / m32 / m44 / m46 / cleanup-tmp。cargo 覆盖背书：dream 十 pass 各有专测（13 个测试文件）+ `mcp/tests/{direct,rest,smoke_stdio}` wire 三件 + `tests/{handoffs,project_team}.rs` + cli real-serve e2e 基建。
   - **已知损失**：全链串联视角（真 serve + 调度器 + stub LLM 的 bash 端到端，如 /review 观测 e2e、管理面 UI）退出日常验证面。
   - 历史修订要点（详见脚本内注释与 SDD 账本）：m9 三角色账号供给随账号入库 users 表改 bootstrap+建号（行为断言原样保留）；m3 段 B 的 PG 目标切 pg_search 主路径 + 追加灾备冒烟；m2/m5/m7 政策性断言随自动批准政策修订（断言强度不降反增）；m2 「不进 /review 待审段」断言收窄为待审段切片。
   - 裁定号与逐里程碑账本：`.superpowers/sdd/<plan>/progress.md`。
2. **`config.example.toml` 零生效键**：只许注释（`example_config_effective_keys_frozen` 测试锁定）；sed 目标串 `8420` / `./data` / `interval_secs = 300` 不可触碰。
3. **MCP wire 稳定**：工具签名/参数形状不变（新能力走 REST-only 可选参数——explain、since/until 先例——或 additive 键）。已授权扩展面：第五件工具 `mem_source(id)` 与 `mem_get` 的 additive `sources_readable` 键；`mem_search` 返回包络对象化 `{hits, graph_hits?}`（记档破例——工具名/参数名/hits 条目形状不动，数组顶层无法 additive 挂键，旧索引式消费者按 `.hits` 适配）。
4. **基线行为契约**（accept-m1 锁定）：工具语义、save 返回 ULID（stdout 末行）、审核缺省等。
5. **兼容铁则**：单 token / 无鉴权 + 缺省配置 = 既有行为**零漂移**（全部既有测试 + 验收脚本不改照绿是每批门槛）。
6. `/api/stats` dream 段恒五键（accept-m7 冻结断言）。
7. **检索图路废弃**（2026-11-25）：真实语料 A/B（v4 devlog 冻结库——1342 记忆 + 8565 link 边、混合形态、219 查询）测得 `graph_weight=0.1` 与 `0.3` **同伤**——MRR 0.8531→0.688（-19.4%）、r@5 0.9725→0.9450，与权重无关 = 第三路 RRF 本身污染排序（link 边「同主题」弱共识挤强命中）。`[search]` `graph_weight`/`edge_weight_floor` 两键、explain `graph_rank` 键、`rrf_add_road` 已移除。边层不动、保留为共享设施：`memory_edges`、dream link pass、`GET /api/graph`、AGE/Neo4j 图投影、实体图谱。graph_hits 块刻意在**排序之外**消费图（独立上下文不进融合）——正是本判负的设计教训。
