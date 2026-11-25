# 冻结契约（frozen contracts）

[English](frozen-contracts.md) | 简体中文

> **定位**：本文件是 LingTai 冻结契约的唯一权威——条款本体自 design.md §17 迁移至此（2026-11-25 文档拆分，design.md 随拆分删除，本文件接棒条款权威）；CLAUDE.md 的冻结节为速览并链接至此，冲突时以本文件为准。修订任何条款须控制器显式授权并记 SDD 账本。

## 冻结契约与兼容铁则（动任何东西前必读）

1. **`scripts/accept-m1.sh` 永冻结**（用户契约）；accept-m2..m9 与 **accept-m30 起新增的各验收脚本** **房冻**——修改须控制器显式授权并记 SDD 账本（修订处在脚本内注释标记 R-XX-N；R-M10-5 先例唯一例外）。**R-SCRPT-1（2026-11-25 用户裁定「测试脚本合并去重精简」）**：accept-m1（永冻结身份保留）与 m2/m5/m7/m8/m9 归档至 `scripts/archive/`（内容零改动，仅 cd 基准上移一级保持可跑）；保留面库化去重——公共骨架上收 `scripts/lib.sh`（**房冻**）。**R-SCRPT-2（同日二轮精简）**：日常验收面收口至 **accept-m3**（PG serve 端到端——cargo 的 serve e2e 全是 sqlite、`dual_tests` 只到 store 层，这是唯一补不上的面），m30/m31/m32/m44/m46 与 cleanup-tmp 亦归档（cargo 覆盖充分：dream 十 pass 各有专测〔encode 75K/audit 41K/profile 43K/promote 47K 等 13 个测试文件〕+ `mcp/tests/{direct,rest,smoke_stdio}` wire 三件 + `tests/{handoffs,project_team}.rs` + cli real-serve e2e 基建）；已知损失：全链串联视角（真 serve+调度器+stub LLM 的 bash 端到端，如 /review 观测 e2e、管理面 UI）退出日常验证面，归档脚本随时可复跑。历史修订要点（详见脚本内注释与 SDD 账本）：m9 三角色账号供给随 M15 账号入库改 bootstrap+建号（三角色行为断言原样保留）；m3 段 B 的 PG 目标切 pg_search 主路径 + 追加灾备冒烟 + 跨后端断言标注集合级；m2/m5/m7 政策性断言随 M30 自动批准政策修订（m5 段 2/3 改自动批准 + 等价即并，断言强度不降反增）；m2 「不进 /review 待审段」断言随观测段收窄为待审段切片。
2. **`config.example.toml` 零生效键**：只许注释（`example_config_effective_keys_frozen` 测试锁定）；sed 目标串 `8420` / `./data` / `interval_secs = 300` 不可触碰。
3. **MCP wire 稳定**：工具签名/参数形状不变（新能力走 REST-only 可选参数——explain、since/until 先例——或 scope 值内语法）。已授权扩展面：M31 新增第五件 `mem_source(id)` 与 `mem_get` 的 additive `sources_readable` 键（明示授权，非破例；裁定溯源记 SDD 账本）；M47 `mem_search` 返回包络对象化 `{hits, graph_hits?}`（R-M47-6 记档破例——工具名/参数名/hits 条目形状不动，数组顶层无法 additive 挂键，旧索引式消费者按 `.hits` 适配，公告归 M47 文档面）。
4. **M1 行为契约**（accept-m1 锁定）：工具语义、save 返回 ULID（stdout 末行）、审核缺省等。
5. **兼容铁则**：单 token / 无鉴权 + 缺省配置 = 既有行为**零漂移**（全部既有测试 + 验收脚本不改照绿是每批门槛）。
6. `/api/stats` dream 段恒五键（accept-m7 冻结断言）。
