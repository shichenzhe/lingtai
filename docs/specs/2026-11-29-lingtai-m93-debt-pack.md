# 灵台 M93 跟进池债务打包清偿（2026-11-29）

**性质**：第二轮竞品差距 backlog（2026-11-28）收口后各线终审/快审遗留的 Minor 跟进池打包清偿。来源：M83 两项、M85 三项、M87 三项、M88 M2、M89 四项。原始定性部分随 worktree 清理丢失，本 spec 以 2026-11-29 主检出（main de2cf1a）现场考古重核为准。

**考古修正三条**（与记忆口径的差异）：
1. **M87-c（md 大小写）推翻不修**：`docs.rs:48-66` `doc_kind` 已用 `eq_ignore_ascii_case`，测试 `extension_match_is_case_insensitive`（docs.rs:529-547）在——快审 F6 当轮已修。
2. **M83-b 的「rest 已有」不成立**：`tests/direct.rs`（3005 行）与 `tests/rest.rs` 均零 purged 断言——**双形态都缺**行为级测试。
3. **M85-a 半推翻**：graph_hits 检索面已有 TTL 滤（lib.rs:1459-1485，M85 快审 F2）；缺滤的是 `entity_neighborhood`（lib.rs:1520-1581，M89 邻域 API）与 M23 的 `/api/graph`（graph.rs）两处**装配面**。

---

## 一、裁决链

- **R-M93-1**（M87-c）：扩展名大小写不修——已有实现与测试。
- **R-M93-2**（M85-a）：图邻域 TTL 滤补**双面**（entity_neighborhood + /api/graph 装配面），口径复用 graph_hits 的 status_cache+expired 同源实现，不另造判定。
- **R-M93-3**（M87-a）：pdf-extract 钉死 `=0.7.12`（当前 lock 版；0.x 语义下 minor 即 breaking，^0.7 有漂移面）。
- **R-M93-4**（M88-M2）：marker 注入累积的主缝已防（两对 marker 刻意不同名 + strip 全段收敛有测试锁）；仅薄加固——strip 时顺带清无 START 配对的孤立 END 残行（恰等于 END 常量的行是灵台产物非用户内容，清之安全，两对 marker 自动覆盖）。
- **R-M93-5**（M87-b）：docs 摄取孤儿清理语义 = 调度轮做**水位键集 vs 扫描集 diff** → 消失文件的 transcripts 行 **tombstone 化（复用 M83 零件）** + 抹水位键；**派生记忆不动**（源文件可放回，重摄取同键 upsert 恢复；软失效记忆语义过重且与 M83「被引用豁免」哲学相悖）。CLI 一次性 `ingest docs` 不做清理（无增量语义），仅 serve 调度面。
- **R-M93-6**（M83-b）：MCP purged 占位补测**双形态**（direct 集成 + rest wiremock）。
- **零漂移铁则**：本批全部为注释批改 / 纯测试 / additive 重构 / 内部装配优化——无 wire 变化、无缺省行为变化；既有测试 + `accept-m3` 照绿是每任务门槛。

---

## 二、任务总表（执行序）

| # | 项 | 来源 | 实质 | 面 |
|---|---|---|---|---|
| T1 | 注释「十键→十一键」 | M89-a | PurgeCounts 实为 11 字段（M89 加 entity_aliases），backend.rs:1255/1313/1661/1664、api.rs:5141、pg.rs:3100/3103/3277 共 7 处注释仍写「十键」 | core/serve 注释 |
| T2 | pdf-extract 钉版 | M87-a | `crates/lingtai-ingest/Cargo.toml:28` `pdf-extract = "0.7"` → `"=0.7.12"` | ingest 依赖 |
| T3 | marker 孤立 END 残行清理 | M88-M2 | `strip_marker_sections`（install.rs:523-552）段删除后顺带滤掉恰等于 END 常量的孤立行 | cli |
| T4 | Web UI TTL 指示 | M85-b | render_hits meta 行（ui.rs:304）、render_queue（ui.rs:428-455）、详情 fields 表（ui.rs:983-995）补 expires_at 展示（NULL → `—`，沿令牌页 ui.rs:2457-2461 先例） | serve UI |
| T5 | 图邻域双面 TTL 滤 | M85-a | entity_neighborhood（lib.rs:1520-1581）与 /api/graph（graph.rs）装配时按 source_memory_id 查 expires_at，过期边/实体隐身；口径同 graph_hits | core 图面 |
| T6 | entities_by_ids DAO | M89-F4 | StoreBackend 增 `entities_by_ids(scope, ids)`（对照 memories_by_ids 先例 backend.rs:1464+），邻域装配改「relations 全取 → 涉及 id 集 → by-ids 精取 → HashSet 判在场」，消全表实体加载与逐行 String clone | core DAO |
| T7 | v21 自愈双后端测 | M85-c | 「记账 v21 后 DROP memories.expires_at → 重连自愈补列且行不动」用例（模板：v22 先例 pg.rs:17667/17682、sqlite.rs:6761-6838）。sqlite 侧先核测试环境 sqlite ≥3.35（DROP COLUMN 支持），不支持则 sqlite 面记档不修 | core 测试 |
| T7b | sqlite v21 索引/自愈次序修复 + 真·v20 旧库升级修复 | T7 执行中发现（M85 真缺陷） | 根因：sqlite open 前置基线 DDL 的 `CREATE INDEX ... WHERE expires_at IS NOT NULL` 在列缺席时炸在自愈分支之前——①DBA 残态自愈（sqlite.rs:1129-1141）不可达;②**真·v20 旧库 open 亦死**（既有升级测试为版本回拨合成形态，从未覆盖真旧 schema）。修复：部分索引创建从基线 DDL 挪进 migrate_v21（ADD COLUMN 后），现场核新建库路径与 PG 侧等价。验收四用例：真·v20 合成库 open 升级 / DBA 残态自愈可达 / T7 报告附录被 revert 的 sqlite 用例原样落地 / PG+既有全量照绿（R-M93-7，bugfix 行为变化） | core 生产码+测试 |
| T8 | PG dual purge 别名断言 | M89-b | `purge_user_data_memories_scope_equivalent_across_backends`（pg.rs:13789）给 u1 实体（13843-13849 构建段）挂 `link_entity_alias`，断言区（13905-14074）加 `entity_aliases ≥ 1`——PG 面从未真正挂别名过 purge（FK 删除序风险未测） | core 测试 |
| T9 | MCP purged 占位双形态测 | M83-b | direct：capture → `purge_expired_transcripts`（lib.rs:8419）→ mem_source 断 `SourceEntry::purged`（文案含清理时刻）；rest：wiremock 假端点回 purged DTO → 断占位与 purged_at 缺席回退 "unknown" 分支 | mcp 测试 |
| T10 | docs 孤儿清理 | M87-b | serve `ingest_sched.rs` tick 增 diff 面：水位键集（`ingest:docs:<abs>`，ingest_sched.rs:171）vs 扫描集 → 消失者 tombstone transcripts + 抹水位键（R-M93-5 语义） | ingest/serve |
| T11 | 测试夹具上移 common | M89-F6 | `DataDir`（26 处）+ `create_user`/`create_user_token`/`create_user_via_api`（18 处）上移 `tests/common/mod.rs`（M22 R-M22-5 既有模块只收了 app 装配）。**先盘点各副本 diff，同形归一上移、异形记档不动**——纯重构零行为 | serve 测试基建 |

## 三、记档不修

- M87-c 扩展名大小写（R-M93-1，已有实现与测试）。
- graph_hits TTL 滤（M85 快审 F2 已修，不重修）。
- M83-① 豁免谓词双后端形态微差（sqlite 整列 LIKE 保守偏宽 vs PG 元素级精确）——双侧注释已补，维持记档。
- M88 Nit×3 细目已失且主缝有测试锁，不再考古重立。

## 四、验收口径

- 全量 `scripts/test-all.sh` rc=0（分支树）+ `accept-m3` 照绿。
- T1 验收：`grep -rn '十键'` 全仓零残留（排除 git 历史与 .superpowers 归档）。
- T5/T10 为本批仅有的两处行为变化（图邻域隐身 / 孤儿 tombstone），各自带正反向测试；其余任务纯注释/测试/重构，行为零漂移。
