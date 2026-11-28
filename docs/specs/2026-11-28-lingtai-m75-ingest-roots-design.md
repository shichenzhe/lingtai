# M75 serve ingest roots 通道（R-M74-9 清偿）

2026-11-28 立线。M74 快审 Important-1 的递延项：serve `[ingest] agents` 加 "docs" 静默 no-op（生产挂点 roots 注入空 + docs 无默认根）——本线补 per-agent root 配置通道，docs 增量调度转正。M73 已合并（挂点无竞争），lib.rs 干净基线 20d6e17。

## 裁决链

- **R-M75-1 配置形态**：`[ingest.roots]` 段，键 = agent 名（wire 值），值 = 路径数组（`IngestCfg.roots: BTreeMap<String, Vec<PathBuf>>`，serde default 空）。
- **R-M75-2 覆盖语义**：roots 键存在（含空数组）→ **完全取代** `default_roots()`（空数组 = 显式不扫，控制意图明确——与 `agents` 空同语义）；缺键 → default_roots 原行为（既有 13 家零漂移）。消费逻辑已在 `spawn_with_roots`（M74 前就绪）。
- **R-M75-3 缺路径口径**：serve 不因目录缺拒启——`spawn` 启动面对 roots 中不存在路径打一次 warn（不每 tick 刷）；tick 面天然宽容（list_sessions 缺目录 = 空扫描）。
- **R-M75-4 改动面**：`IngestCfg` +roots 字段；`ingest_cfg_roots()` 提取函数（BTreeMap→HashMap + 启动 warn）；`spawn_ingest_scheduler` 挂点一行改注入；config.server.example.toml 注释示例；文档滚动（configuration 双语表行 + integrations 双语 CLI-only 改口）。~~architecture 远期行~~（快审 Minor-2：经证伪划掉——architecture.md 现无 GAP-8/CLI-only 待滚行，该承诺落空非漏改）。

## 零漂移声明

不配 roots 的既有部署 `IngestCfg` 解析不变（serde default 空 map → 提取函数空 → spawn_with_roots 空注入 = 原行为逐字节等价）；全部既有测试照绿是门槛。

## 测试

1. serde 解析（`[ingest.roots]` 段形态 → BTreeMap）+ 缺省零漂移（无段 → 空 map）。
2. `ingest_cfg_roots` 提取 + 缺路径 warn。
3. 集成：docs agent + roots 注入 → spawn_with_roots 扫描入库（docs 调度形态首证）。
