# events 分级保留设计（跨域借鉴池内项：Kafka log compaction + S3 lifecycle 同构）

> 2026-12-08 批次 spec。来源：跨域借鉴待办池内「events 压缩 / 按类期限表」
> 两项同构合一（C 桶正面验证级）。裁决链与实现进度见
> `.superpowers/sdd/2026-12-08-events-retention/`。

## 一、背景与业界对齐

- events 表**只插不删**（全仓无 retention 面，已核码）：自托管 SQLite
  文件无界增长；高频主力 = `memory.exposed`（**每次用户面检索 1 条**，
  payload 内嵌 hits≤20 数组——非每 hit 一条，spec 修正先前估算）。
- 业界同构：Kafka log compaction（按 key/类压实保留）与 S3 lifecycle
  按类期限表——C 桶正面验证，纯消费侧存储卫生，零 LLM。

## 二、设计裁决

- **R-1（白名单制）**：只清配置显式列入 `retire_days` 的 kind；未列入
  （含未来新增事件常量）默认永久——审计底账安全边，新增 kind 零漂移。
  缺省白名单 = `{"memory.exposed": 30}`，**缺省开**（零配置单机形态
  文件无界增长是缺省痛点；exposed 明细在分母聚合统计后价值衰减）。
- **R-2（契约形态）**：`StoreBackend::prune_events(kind, before) -> u64`
  单 kind 单调用（调度侧循环白名单），`before` 为 RFC3339 字符串，删除
  `at < before` 的该 kind 行，返回删除数。零缺省实现铁则：sqlite/pg/
  三 mock 桥编译期强制补齐；`views.rs EventsRef` 转发。`at` 字典序 =
  时间序是既定契约（list_events_by_kind 的 `at DESC` 同语义）。
- **R-3（索引）**：两后端补 `(kind, at)` 复合索引——DELETE 不全表扫。
  sqlite `migrate_v26` / PG `MIGRATE_V27`（v21 幂等房式：IF NOT EXISTS、
  索引唯一创建点在迁移步不在基线 DDL）；版本常量显式异名
  （SQLITE 25→26 / PG 26→27）。
- **R-4（调度）**：独立 `events_retention_sched`（spawn_tick_loop 第七例
  ——初版误计第六，实况 due/dream/monitor/webhook/backfill/ingest/
  retention 七调用点）：`enabled=false` → 不 spawn；间隔钳 ≥600（治理
  日批非紧急）；单轮 = 白名单逐 kind `prune_events` + 汇总自审计。与
  transcripts 的 `retention_sched` **正交**（对象/节奏/开关独立），共用
  actor `"retention"`（保留治理域身份，非调度器身份）。
- **R-4b（版本账披露）**：两后端 schema 版本 bump（SQLITE 25→26 /
  PG 26→27）经既有「未发版迁移截断」门——两态机（新库/现役库）外的
  中间版本库**拒绝打开**（2026-12-02 用户裁定语义，无外部存量库兼容
  义务）；PG 测试库（lingtai_tantivy/lingtai_test/lingtai_age）须重建
  引导（pg_search CASCADE + age LOAD/create_graph）。
- **R-5（自审计）**：新事件常量 `events.pruned`（lingtai-memory events.rs
  单点）；actor = `"retention"`；payload `{kind, deleted, before}`；
  **仅当本轮删除数 > 0 才落**（稳态安静，沿 monitor 稳态口径）。
- **R-6（配置）**：`[events_retention] enabled / interval_secs /
  [events_retention.retire_days] kind→天数 map`（HashMap，0 = 该 kind
  不清）；键集守卫两件各 +3 键（含 `retire_days."memory.exposed"` 具名
  条目——guard 递归 walk，map 条目即具名键）；缺省值全等断言随动。

## 三、事实基线（已核码）

- events DDL：`id TEXT PK, kind, actor, payload, at TEXT NOT NULL`，无
  kind/at 索引（sqlite/migrations.rs:47）。
- `NewEvent` 无 `at` 字段（落库侧生成 now + monotonic ULID id）——测试
  时序用读回 `at` 构造 cutoff + 相邻插入 sleep 2ms（round7 铁则）。
- 调度先例：monitor_sched.rs（enabled 门 + 钳 + `pub round` 供测试直驱）；
  集成测试房式 tests/monitor_sched.rs（真 sqlite AppState 直调 round）。
- 契约挂点：trait_def.rs append_event 族（:741）；三 mock 桥
  （graph_hits / memory hybrid / mcp direct 测试）转发 inner。

## 四、落点清单

| 面 | 落点 |
|---|---|
| lingtai-store | trait `prune_events` + sqlite/pg 实现 + 双迁移步 + backend_bridge ×2 + views EventsRef + 3 mock 桥 |
| lingtai-memory | `EVENT_EVENTS_PRUNED` 常量 |
| lingtai-server | `EventsRetentionCfg` + events_retention_sched.rs + run.rs spawn + mod.rs |
| dual tests | dual_tests/events.rs 等价用例（删旧留新/白名单外不动/空集零删） |
| 集成测试 | tests/events_retention.rs（真 sqlite：种子 → round → 清理 + events.pruned 落账 + 稳态零事件） |
| 配置/文档 | 两 example toml + config/tests 键集 ×2 + 双语 configuration.md |

## 五、测试与验收

dual 等价矩阵（case 单份 × 两后端）；sched 单元（间隔钳/白名单 0 天跳过）
+ 集成；三 crate 定点 + clippy + fmt + 全量 test-all（ALL PASS rc=0）。

## 六、变更记档

- 2026-12-08：初版（用户裁决三项拍板：缺省开 / 白名单 / 独立 sched）。

## 七、落地记档（2026-12-08）

- 落点：store `prune_events` 契约（sqlite TEXT 字典序 / PG RFC3339 解析
  bind TIMESTAMPTZ 双形态）+ 双迁移步（SQLITE v26 / PG V27，(kind,at)
  复合索引）+ views EventsRef + 3 mock 桥；`events.pruned` 自审计常量；
  `events_retention_sched`（钳 ≥600、round pub、稳态安静）；配置
  `[events_retention]` 三键 + 键集守卫两件（76→79 / 77→80）+ 双语
  configuration.md；dual 等价（窗界严格小于/kind 隔离/空窗零删/全清）
  + 集成 4 例 + clamp 单测。
- 环境步：PG 版本 bump 经未发版截断门——三测试库重建引导（pg_search
  CASCADE / age LOAD+create_graph）。
- 门禁：store lib 真库双后端 273 / server lib 141 / 集成 4 / clippy 0 /
  fmt 净；全量 test-all ALL PASS rc=0（2939s，skip-warn 12 处设计内）。
- 过程红：首轮 test-all 的 `wire_e2e` 临时 serve 端口竞态红（serve_infra
  `free_port` 取号-释放-再绑的已知 racy 设计，高负载放大窗口）——单跑
  6/6 绿坐实瞬态，与本批改动无关，复跑全量绿。
