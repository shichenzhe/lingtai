# 批 N 二十级：回滚的审计事件进回滚事务（rollback-audit-in-tx）

> 状态：规格落档、未开工（分支 `rollback-audit-in-tx`，基线 main `f5098e56`；2026-12-23）
> 主题：回滚落 `memories.rolled_back` 审计事件（批 N 十四级）是在回滚事务**之外**写的——服务层事务前先静读取一次旧状态、事务提交后再旁路写事件。两个窗口随之而来：(a) 静读取与事务之间落进的并发写，会让 `from_status` 记成读到的旧状态（批 N 十四级规格 §七第 4 条）；(b) 事务提交之后、事件写入之前进程崩溃，回滚发生了却没有审计行（同 §七第 5 条）。本批把事件挪进两个后端的回滚事务：`from_status` 取事务内被快照的旧行状态，事件与回滚同成同败——两个窗口一起关掉。

## 一、事实（落笔前逐一核过；行号取自基线 main `f5098e56`）

1. **现行写法**：`crates/lingtai-memory/src/service.rs:329–362` `MemoryService::rollback`——事务之前先 `before = self.store.memories().get_memory_quiet(id)`，`rollback_memory` 成功后 `sync_index`，再经 `audit_event` 旁路落 `memories.rolled_back`（`from_status` 取 `before` 的状态），最后重嵌。`audit_event`（`:551–562`）= `store.events().append_event`，失败只 warn（小注原话「审计是安全网非门闩」）；它另有 7 个调用点（`git grep -c "self.audit_event("` = 8，含回滚这一处）。
2. **存储契约**：`crates/lingtai-store/src/backend/trait_def.rs:244–251`——小注只写「快照旧行 + 覆盖」，没有事件；签名 `async fn rollback_memory(&self, id: &str, version_no: i64, actor: &str) -> anyhow::Result<Memory>`，零缺省实现；实现者是两个真体（`sqlite/memories.rs:473–524`、`pg/memories.rs:447–512`）与三个纯转发的测试包装（`crates/lingtai-graph/tests/graph_hits.rs:994`、`crates/lingtai-mcp/tests/direct.rs:1389`、`crates/lingtai-memory/tests/hybrid.rs:5398`）；转发面 `store/src/views.rs:155` 与两座桥（`sqlite/backend_bridge.rs:260`、`pg/backend_bridge.rs:138`）、门面 `lingtai-memory/src/facade.rs:270`。
3. **两个后端的回滚事务**：SQLite 整段在连接锁里（`sqlite/memories.rs:480–481` `conn.lock()` → `conn.transaction()`）；PG `pool.begin()` 起事务。步骤同形：读目标快照（缺失 → NotFound）→ `snapshot_old_version`（把旧行整体 JSON 快照写进版本链）→ `UPDATE memories` 覆盖 → 取回新行 → commit。`snapshot_old_version` 两后端各 8 个调用点（含回滚）、都返回 `anyhow::Result<()>`（sqlite `:1044–1070`、pg `:1164–1205`）；PG 那一次读带 `FOR UPDATE`（`pg/memories.rs:1171–1176`）。
4. **store 事务内落事件的先例有三**：`memory.due`（`sqlite/triggers.rs:83–98`、`pg/triggers.rs:81–96`）、`memory.ack`（`:121–130` / `:128–138`）、`user.purged`（`sqlite/compliance.rs:483–494`、`pg/compliance.rs:488–499`）——INSERT 同形 `INSERT INTO events (id, kind, actor, payload, at)`，id = `monotonic_event_ulid()`、`at` 现取；三个 kind 的常量都定义在 `lingtai-store::backend`（`backend/kinds.rs:10`、`:13`、`:74`）。
5. **PG 事件写序锁**：`pg/mod.rs:175–179`——单调 ULID 的 Mutex 只保生成序，池上并发 INSERT 下「大 id 已提交、小 id 在飞」的窗口会让游标读面越过后漏投；`append_event`（`pg/events.rs:9`）与 fire / ack（`pg/triggers.rs:54`、`:111`——锁取在 begin 前、commit 后随 guard 释放）都在锁域里。存量缺口：`purge_user_data`（`pg/compliance.rs:197–212`，`:209` 直接 begin）事务内插 `user.purged` 却没有取这把锁（本批只记档，§七）。SQLite 的 `append_event` 在 conn 锁内生成 id（`sqlite/events.rs:10–15`）。
6. **常量与消费点**：`EVENT_MEMORIES_ROLLED_BACK` 定义在 `crates/lingtai-memory/src/events.rs:22–26`；lingtai-store 只依赖 lingtai-types（`crates/lingtai-store/Cargo.toml:16`）——事件改由 store 落库，常量得跟着挪到 `backend/kinds.rs`，memory 侧 `pub use` 再导出（due / ack 一对的既有做法，`lingtai-memory/src/events.rs:11`）。消费点（`git grep`）：`lingtai-mcp/src/lib.rs:601`、`lingtai-server/src/api/{audit.rs:31, events.rs:25, kind_catalog.rs:152}`、`lingtai-server/tests/static_ui.rs:2172`（前端线值守卫）及其余测试——都经 `lingtai_memory::events::` 路径取。
7. **既有的消费面用例**：门面级 `crates/lingtai-memory/tests/rollback_audit.rs` 三条（恰一条 / 四键 / 失败不落 / 不补状态事件；第二条还断言「回滚前的读不触访问时刻」）、`rollback_reembed.rs:373`、`:482`（嵌入端点还扣着时事件已经落库）、`pg_facade.rs:1996`；serve 的 `tests/serve.rs:7366`（四个读面可达）、`tests/webhooks.rs:772`（`memories.*` 通配订阅）。
8. **文档现行说法**：`docs/api.md:112` / `api.zh-CN.md:112`（「`from_status` 取回滚事务之前的静读取」「事件在提交之后写、写失败只记日志」）、`docs/architecture.md:1637` / `architecture.zh-CN.md:1553`（同上；另有「重嵌排在索引同步与审计事件之后」与「事务之前的静读取当不了前像」）、`CLAUDE.md:72`（回滚留痕条）、`docs/deployment*.md:141`（批 N 十六级升级须知里「索引同步与审计事件排在重嵌之前」）。
9. **测试骨架**：`harness()`（`store/src/test_support.rs:35`；sqlite 恒在、PG 仅当 `LINGTAI_TEST_PG_DSN` 已设；持 `PG_GUARD` 到测试结束）、`pg_only()`（`:73`）；两后端各取一条原始连接有先例（`seed_edge`，`:180–208`：SQLite 另开 `rusqlite::Connection::open(dir.join("lingtai.db"))`、PG 另起 `sqlx::PgPool::connect(&dsn)`）。SQLite 连接恒 WAL + `foreign_keys=ON`（`sqlite/mod.rs:154–156`）；`PgStore` 可克隆（`pg/mod.rs:157`）。
10. **「让提交在最后一步失败」的机制已探明**（2026-12-23 各探一次：Python 自带的 sqlite3 3.54.1、容器内 PG17；PG 探针落在同一个会回滚的事务里，四项残留计数都是 0）：SQLite = 一张带 `REFERENCES memories(id) DEFERRABLE INITIALLY DEFERRED` 的探针表 + `AFTER UPDATE ON memories` 触发器往里插一行悬空引用，`COMMIT` 才报 `FOREIGN KEY constraint failed`，回滚后事务内的写入全部消失；PG = `CREATE CONSTRAINT TRIGGER … AFTER UPDATE ON memories DEFERRABLE INITIALLY DEFERRED`，`COMMIT` 时 `RAISE EXCEPTION`。
11. **`scripts/accept-m3.sh` 不打回滚面**（`grep rollback` 无命中）。
12. **锁域内等行锁的形态**（整分支终审 I-1 补核，2026-12-23；行号取自修复前的代码尖端 `1aae0fc6`）：取事件写序锁的路径恰四处——`pg/events.rs:9`（`append_event`）、`pg/triggers.rs:54`（fire）/ `:111`（ack）、`pg/memories.rs:455`（回滚）；fire 与 ack 取锁之后在事务里 `UPDATE memories`（`pg/triggers.rs:63` / `:118`），等的是行锁。连接池没有设 `statement_timeout` / `lock_timeout` / `idle_in_transaction_session_timeout`（`pg/mod.rs` 的 `PgPoolOptions` 只设了 `max_connections`；`lock_timeout` 只在启动守卫锁那条专用连接上设过，缺省窗口 120000 毫秒）。
13. **事件写序锁与单调 ULID 都是进程级的**（整分支终审 M-3 补核）：`event_write_lock`（`pg/mod.rs`）与 `MONO_EVENT_LAST`（`sqlite/mod.rs`）各在进程内；api 角色经 `PgStore::connect_with_pool_unguarded` 连同一个库（`crates/lingtai-server/src/storage.rs:91`），`docs/deployment.md` 的拓扑一节写明 api 副本承接在线写入。

## 二、设计

1. **事件进回滚事务**。两个后端的 `rollback_memory` 在「取回新行」之后、commit 之前插一条 `memories.rolled_back`，INSERT 与事实 4 的三个先例同形。payload 仍是恰四键：`memory_id` / `version_no`（入参）/ `from_status` / `to_status`。
2. **`from_status` 取事务内被快照的旧行状态**。`snapshot_old_version` 的返回值从 `anyhow::Result<()>` 改成 `anyhow::Result<MemoryStatus>`——它事务内读的就是被快照的那一行（PG 那一次读带 `FOR UPDATE`）；其余 7 个调用点本就丢弃返回值，不动。事件的 `from_status` 自此恒等于同一事务写进版本链的快照里的 `status`。`to_status` 取回的新行状态。
3. **事件写不进去 → 整个回滚失败**（行、版本链、事件一样不动），错误原样上抛（REST 答 500，正文是既有的通用文案 `internal error`——`crates/lingtai-server/src/api/mod.rs` 的默认臂）。这是姿态变化：回滚的审计从「旁路、失败仅告警」改成「与状态变更同事务」——裁定见 §六；服务层其余 7 处 `audit_event` 的姿态不变。PG 上另有一条可见变化，见第 10 条。
4. **PG 事件写序锁**。`rollback_memory` 取 `event_write_lock` 罩「ULID 生成 → 事务提交」整窗，锁取在 begin 前、commit 后随 guard 释放（与 fire / ack 同序——取锁的「事务内插 events」路径都是先锁后开事务；不取锁的只有存量的 `purge_user_data`，§七-3——不引入锁序倒置）。SQLite 不加锁：整个事务本来就在 conn 锁里，id 生成与 `append_event` 同临界域。
5. **服务层**。`MemoryService::rollback` 去掉事务前的静读取与旁路 `audit_event`，只剩 `rollback_memory` → `sync_index` → 重嵌（失败只 warn）；门面小注随动。重嵌仍排在最后：它是回滚里唯一的外部 I/O，审计事件这时已经在事务里落定。
6. **常量挪位**。`EVENT_MEMORIES_ROLLED_BACK` 的定义挪到 `lingtai-store/src/backend/kinds.rs`，`lingtai_memory::events` `pub use` 再导出——值不变、消费点零改；`kinds.rs` 的值锁用例加一条。
7. **契约小注**。`rollback_memory` 写明「同一事务内落 `memories.rolled_back`、事件写不进去则回滚失败」。
8. **同簇收尾**：审计页前端的 `APPLIED_KINDS` 两枚线值（`static/js/audit.js:40`）补一条与服务端常量同源的静态守卫（批 N 十四级 §七末条；`ROLLBACK_KIND` 已有同款，`static_ui.rs:2158`）——只加 Rust 用例，不动 `static/`。
9. **文档**：architecture 两语（归档行一条、§10 已知边界加「PG 事件写序锁域」一条）、api 两语（「版本与回滚」条）、`CLAUDE.md` 回滚留痕条、deployment 两语加一行升级须知、milestones 两语加行。
10. **PG 回滚事务的等锁上限**（整分支终审 I-1 的处置）：`rollback_memory` 在 begin 之后设事务级 `lock_timeout`（`SELECT set_config('lock_timeout', $1, true)`——与启动守卫锁是同一个函数、作用域不同：守卫锁那处是专用连接上的会话级，这里是事务级；取值 `ROLLBACK_LOCK_TIMEOUT_MS = 5_000`，定义在 `pg/mod.rs`）。为什么：回滚持着这把进程级的锁去 `SELECT … FOR UPDATE`，等不上限就把「一个回滚请求挂起」放大成「同进程全部事件写入挂起」——服务层 7 处旁路审计的调用点都 `.await` 这把锁；这个放大面是本批新开的（改前回滚不取这把锁）。为什么只罩回滚这一处：fire / ack 的同形暴露是存量，连同 purge 没取锁、把取锁收敛成一个「取锁 → 开事务 → 设上限」的入口，一起留给 §七-3。取值 5 秒：仓里 store 事务在同一行上的持锁都是毫秒级，5 秒的行锁已是病态；启动守卫锁的 120 秒窗口等的是「另一个实例做完引导」，另一种情形、不沿用。到点的样子：那句 `FOR UPDATE` 以 `lock timeout` 失败、事务回滚——行 / 版本链 / 事件都不动，写序锁随事务释放；REST 答 500（同第 3 条的默认臂）。

## 三、边界

- **可见的行为变化有两条**：① events 表写不进去时，回滚答错而不是「回滚成功、没留痕」。此前的崩溃窗口里可能丢掉的事件不回填——没有任何记录可据以找回（写失败而非崩溃的情形，日志里有 `audit event write failed` 告警可查）。② PG 上回滚等行锁超过 5 秒以 500 失败、什么都不写（§二-10）——改前会一直挂着，那时回滚不持事件写序锁，挂起的只有这一个请求。
- **PG 上写序锁在回滚事务期间被持有**：同进程别的事件写入要等这一小段（几条语句；admin 频次）。回滚若被别的会话留下的行锁挡住，等锁有上限（§二-10）——到点答错、锁随事务释放，这一处不把「一个回滚请求挂起」放大成「同进程全部事件写入挂起」。放大面还在的是存量的 fire / ack：已写进 `docs/architecture*.md` §10 的已知边界，修法连同 purge 没取锁留在 §七-3。
- **不动的面**：事件 kind 与 payload 四键、REST wire、MCP 订阅投影、审计白名单、种类目录、`/api/events` 路由白名单、重嵌语义（一律重嵌、失败只 warn）与排序（索引同步之后）、REST 回滚端点的判权预取。
- **事务前不再有读取**：「回滚前的读不触访问时刻」这条断言升级成「回滚全程不触访问时刻」。
- **事件写序锁域的三处欠账都是存量、不在本批动**（§七-3）：`purge_user_data`（PG）事务内落事件没取锁——这一条没有确定性的判别用例，要在「生成 id」与「提交」之间卡住；fire / ack 锁域内等行锁没有上限——判别用例是确定性的，做法同 §二-10，只给回滚加是因为那个放大面是本批新开的；api 副本跨进程写事件——写序锁与单调 ULID 都只到进程级。

## 四、验收口径（读数在 §六；分级见 `docs/testing.md` §3.7）

- **TDD**（每条新用例修前红、修后绿）：
  - 存储层双后端矩阵（新文件 `store/src/dual_tests/rollback_audit.rs`）三条：① 回滚恰落一条、actor 原值、四键，`from_status` 等于同一事务写的版本链快照 `status`；第二次回滚（conflict → active）记 `conflict`；版本不存在不落。② 拒绝该 kind 的触发器在场 → 回滚答错、行与版本链不动、不落事件、别的事件照写；撤掉后同一次回滚成功。③ 提交时才失败（事实 10 的机制）→ 回滚答错、行与版本链不动、事务内写的事件随事务回滚；撤掉后回滚成功。
  - PG 独有一条：行锁交错——回滚被挡在 `FOR UPDATE` 上期间，持锁方把状态改成 conflict 再提交，事件 `from_status` 记 `conflict`（不是回滚开始前的 `archived`）。
  - PG 独有第二条（整分支终审 I-1 的处置）：回滚等行锁有上限——行锁被别的会话扣住不放时，回滚在上限（5 秒）之后答错（失败出自 `lock timeout`、不早于上限）、行 / 版本链 / 事件不动、随后同一 store 上的 `append_event` 2 秒内返回（写序锁已放开）；行锁放开后同一次回滚成功。行锁交错用例的观察窗相应改成墙钟预算（上限减 0.5 秒——持锁方必须在回滚撞上上限之前放行）。
  - 服务层：批 N 十四级的 `rollback_audit.rs` 三条用例随动（第二条改名为「回滚失败不落事件、回滚全程不触访问时刻」，断言升级）；其余消费面用例不改、必须照绿。
  - 静态守卫：`APPLIED_KINDS` 与服务端两枚常量集合相等。
- **门**：动了 store 契约（`rollback_memory` 的语义）——全量门在分支尖端跑一遍；它同时是批 N 十九级欠的那一次（main 自那批合并后只有文档提交，这一门的被测树覆盖它）。accept-m3 不跑（事实 11；没有存储结构变化）。浏览器级不跑（不动 `static/`）。
- **变异核验**（事务 / 时序类断言，必跑）：`from_status` 取错来源（两后端）、事件挪到 commit 之后（两后端）、事件写失败被吞（两后端）、PG 事件走池的自动提交、PG `from_status` 取 `FOR UPDATE` 之前的读、payload 的 `version_no` 取错、payload 多一键、服务层补回旁路事件；两条推断没有杀点的（SQLite 锁外预读、PG 不取写序锁）实跑后记档。整分支终审之后补配六条：去掉 `set_config`（回滚等锁没有上限）、上限缩到 1 毫秒、`to_status` 写错、事件 actor 取错、服务层事务前补回一次会触访问时刻的读、M7 的 SQLite 孪生（事件走事务外的自动提交）。
- **审查**：任务审查 → 整分支终审（opus；动的是 store 契约与事务）。

## 五、对标（原句经 curl 取页核对，2026-12-23）

- **事件与状态变更同一个事务**——事务性发件箱（microservices.io）：「The solution is for the service that sends the message to first store the message in the database as part of the transaction that updates the business entities.」同一页把约束写成两头：「If the database transaction commits then the messages must be sent. Conversely, if the database rolls back, the messages must not be sent.」本仓的事件表就是那张发件箱表：webhook 投递面与订阅 listen 循环都按游标读它。差别：那一页讲的是「发件箱 → 消息代理」靠独立进程转投，这里事件本身就在库内、读面直接读，不需要第二步。
- **审计写不进去时让被审计的动作失败，是成熟产品给出的显式选项**——SQL Server 审计（`CREATE SERVER AUDIT`，learn.microsoft.com）：「ON_FAILURE = { CONTINUE | SHUTDOWN | FAIL_OPERATION } Indicates whether the instance writing to the target should fail, continue, or stop SQL Server if the target can't write to the audit log. The default value is CONTINUE.」`FAIL_OPERATION` 一支：「Database actions fail if they cause audited events. … Use this option when maintaining a complete audit is more important than full access to the Database Engine.」本仓回滚的审计取的就是这一支的姿态（只作用于回滚这一个动作，不像 SQL Server 是实例级开关）；批 N 十四级定的「写失败仅告警」是 `CONTINUE` 的姿态。
- Rails 的回调指南取到了页、没取到写明「保存回调在事务内、`after_commit` 在事务后」的原句，不引用。
- **锁等待要有上限，而且设成事务级**——PostgreSQL 17 文档（postgresql.org，取页核对，2026-12-23）：`lock_timeout`「Abort any statement that waits longer than the specified amount of time while attempting to acquire a lock on a table, index, row, or other database object. The time limit applies separately to each lock acquisition attempt.」`set_config`「If is_local is true, the new value will only apply during the current transaction.」`SET LOCAL`「The effects of SET LOCAL last only till the end of the current transaction, whether committed or not.」同一页提醒 `lock_timeout` 不要设进 postgresql.conf（会影响全部会话）——本仓只在回滚这一处事务里设，池级缺省不动。

## 六、门与审查链

（收口时填。）

### 裁定

- **Ruling（写于规格落档时）**：回滚的审计事件从「旁路、失败仅告警」改成「与回滚同一事务、写不进去则回滚失败」。为什么：回滚是管理员改写记忆内容的动作，事件与状态变更是同一个事实；仓里三个由 store 落库的事件（事实 4）都是这么做的，批 N 十四级规格 §七也把「要一并裁」挂在这一条上。代价（若裁错）：events 表写不进去时（磁盘满、约束被破坏）管理员回滚得到 500 而不是「回滚成功但没留痕」——前者可见、可重试，后者是无声的审计缺口。服务层其余 7 处旁路审计不动。

## 七、后续账（沿批 N 十四级 §七与批 N 十九级 §七，未开工）

1. **回滚的前置条件与服务端守卫**（批 N 十三级 §七-5、批 N 十四级 §七第 2 条，原样未动）：REST 回滚端点不拦「已应用的提案行回到在途」；恢复请求没有「期望仍为归档态」的前置条件（对比批准面的 `expected_target_pinned` → 409）。两者都要在回滚事务里判（「已应用」的事实源是版本链里的保留 reason），并且是契约修订（新的 422 / 409）——独立成批，建议下一批。
2. **批 N 十四级 §七 关掉三条**：`from_status` 的并发窗口、回滚与事件同一事务、审计页前端 `APPLIED_KINDS` 的静态守卫，由本批关掉；「事件流对账」随第二个窗口一起失去动机（事务提交了事件就在），不做。
3. **事件写序锁域的三处欠账**（存量；独立成批，建议与第 1 条隔开做。整分支终审 I-1 / M-3 / M-4 补核、改准；行号见 §一-12）：
   - (a) `purge_user_data`（PG，`pg/compliance.rs:197–212`，`:209` 直接 begin）事务内落 `user.purged` 没取 `event_write_lock`——与 `memory.due` / `memory.ack` 同形的漏投窗口：purge 事务里生成了 ULID 还没提交时，别的事件以更大的 id 先提交，游标读面越过后这一条再也读不到；修法一行（锁取在 begin 前），连带要裁的是锁的持有时长（purge 事务比 fire / ack 长得多）。这一条没有确定性的判别用例——要在「生成 id」与「提交」之间卡住，做的时候要另想取证办法。
   - (b) 锁域内等行锁没有上限：持锁期间被一条卡住的行锁挡住时（别的会话留下了没提交的事务、半开连接——PG 默认不探活死掉的客户端），同进程所有事件写入跟着停，直到那一把行锁放开。存量的两处是 `fire_due_triggers` 与 `ack_trigger`（`pg/triggers.rs:54` / `:111` 取锁，其后事务里的 `UPDATE memories` 要取行锁）；回滚那一处已由本批罩上事务级 `lock_timeout`（§二-10），做法照搬即可，判别用例也是确定性的（本批给回滚写的那一条换个被测函数）。一并裁的两件事：把三处取锁收敛成一个「取锁 → 开事务 → 设上限」的入口；连接池要不要设池级的 `statement_timeout` / `lock_timeout` / `idle_in_transaction_session_timeout`、设多少（现在都没有）。
   - (c) api 副本跨进程写事件：写序锁与单调 ULID 都是进程级的，api 角色经 `PgStore::connect_with_pool_unguarded` 连同一个库并承接在线写入（§一-13）——各副本各生成各提交，「小 id 后提交」的漏投窗口跨进程仍在。漏投概率是推断（要跨进程同毫秒或有时钟偏差 + 后提交），没有实测；复现要搭两个进程。进程级的锁管不了它：要么事件 id 带上进程标识、游标读面改按「时间 + 进程」排序，要么读面带回看窗口。
   - **不要走的修法**（把取锁挪到拿到行锁之后）——两个环：① 直接的环，不依赖连接池耗尽：回滚先拿行锁再等写序锁，fire / ack 持着写序锁去 `UPDATE` 等同一行的行锁；一把是进程内 Mutex、一把是 PG 行锁，PG 的死锁探测看不到前者，只能靠进程重启解开（只挪回滚、或把四条路径全部改成「先拿连接、后取锁」，都有这个环）。② 连接池耗尽的环，只出现在「只挪回滚、其余仍是先锁后开事务」的混合形态下：fire / ack 先取写序锁再去池里拿连接，池满时持锁的 fire 等连接，而连接都在「拿着事务连接等写序锁」的回滚手里。
4. **`rollback_memory` 带回旧行 → title / body 没变的回退省一次嵌入调用**（沿批 N 十六级 §七 的原话；整分支终审 M-1）：本批之后事务内的前像就在 store 手里——`snapshot_old_version` 读到并写进版本链的那一行——只是 `rollback_memory` 不把它带回，服务层因此一律重嵌。契约扩形后按 title / body 变没变决定调不调。
5. **审计姿态的两个记档点**（整分支终审的业界对照；不在本批做）：① 服务层其余 7 处旁路审计仍是「写失败仅告警」，与回滚的「同事务、写不进去则失败」并存——发件箱式做法倾向统一（各写面的事务内落事件，逐个评估代价）；② 审计写失败对管理员是通用的 500 `internal error`，与别的失败分不开（SQL Server 的审计区分），受「协议层英文是稳定契约」的既有裁定约束，日后可加 additive code。
6. **批 N 十九级 §七 第 1–20 条原样沿用**（没有重抄；第 21 条「推送前的全量门」由本批的全量门了掉）。
