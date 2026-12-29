# 批 N 二十级：回滚的审计事件进回滚事务（rollback-audit-in-tx）

> 状态：已合入本地 main、未推送（2026-12-23 快进合并，合并点 `352047ea`——没有合并提交；全量门读自 `a82dcda7`〔第一次〕与 `9535ed77`〔修复波次之后〕、其后只有注释、文档与测试里一条断言的失败消息——合并后没有重跑任何测试，推送尖端上欠的那一次全量在推送前跑；分支 `rollback-audit-in-tx`，基线 main `f5098e56`）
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
  - 矩阵用例补一段（终审 M-6）：`to_status` 取回滚后的新行状态、不是写死的 active——没有单取红灯，判别力由两轮变异读数证（PG 侧写死的变异在补之前存活、补之后被杀）。
  - 服务层：批 N 十四级的 `rollback_audit.rs` 三条用例随动（第二条改名为「回滚失败不落事件、回滚全程不触访问时刻」，断言升级）；其余消费面用例不改、必须照绿。
  - 静态守卫：`APPLIED_KINDS` 与服务端两枚常量集合相等。
- **门**：动了 store 契约（`rollback_memory` 的语义）——全量门在分支尖端跑一遍；它同时是批 N 十九级欠的那一次（main 自那批合并后只有文档提交，这一门的被测树覆盖它）。整分支终审的修复波次又动了 PG 回滚的实现——第二次；其后只有注释、文档与测试里一条断言的失败消息，不为它们第三次跑（§六 第 5 条），推送尖端上补跑一次。accept-m3 不跑（事实 11；没有存储结构变化）。浏览器级不跑（不动 `static/`）。
- **变异核验**（事务 / 时序类断言，必跑）：`from_status` 取错来源（两后端）、事件挪到 commit 之后（两后端）、事件写失败被吞（两后端）、PG 事件走池的自动提交、PG `from_status` 取 `FOR UPDATE` 之前的读、payload 的 `version_no` 取错、payload 多一键、服务层补回旁路事件；两条推断没有杀点的（SQLite 锁外预读、PG 不取写序锁）实跑后记档。整分支终审与定向复审之后补配十条（八类——`to_status` / actor 按后端各拆两条）：去掉 `set_config`（回滚等锁没有上限）、上限缩到 1 毫秒、`to_status` 写错、事件 actor 取错、服务层事务前补回一次会触访问时刻的读、回滚成功后补一次同样的读、M7 的 SQLite 孪生（事件走事务之外的自动提交）、回滚出错时不释放事件写序锁。
- **审查**：任务审查 → 整分支终审（opus；动的是 store 契约与事务）→ 修复波次 → 定向复审（opus）→ 尾项。

## 五、对标（原句经 curl 取页核对，2026-12-23）

- **事件与状态变更同一个事务**——事务性发件箱（microservices.io）：「The solution is for the service that sends the message to first store the message in the database as part of the transaction that updates the business entities.」同一页把约束写成两头：「If the database transaction commits then the messages must be sent. Conversely, if the database rolls back, the messages must not be sent.」本仓的事件表就是那张发件箱表：webhook 投递面与订阅 listen 循环都按游标读它。差别：那一页讲的是「发件箱 → 消息代理」靠独立进程转投，这里事件本身就在库内、读面直接读，不需要第二步。
- **审计写不进去时让被审计的动作失败，是成熟产品给出的显式选项**——SQL Server 审计（`CREATE SERVER AUDIT`，learn.microsoft.com）：「ON_FAILURE = { CONTINUE | SHUTDOWN | FAIL_OPERATION } Indicates whether the instance writing to the target should fail, continue, or stop SQL Server if the target can't write to the audit log. The default value is CONTINUE.」`FAIL_OPERATION` 一支：「Database actions fail if they cause audited events. … Use this option when maintaining a complete audit is more important than full access to the Database Engine.」本仓回滚的审计取的就是这一支的姿态（只作用于回滚这一个动作，不像 SQL Server 是实例级开关）；批 N 十四级定的「写失败仅告警」是 `CONTINUE` 的姿态。
- Rails 的回调指南取到了页、没取到写明「保存回调在事务内、`after_commit` 在事务后」的原句，不引用。
- **锁等待要有上限，而且设成事务级**——PostgreSQL 17 文档（postgresql.org，取页核对，2026-12-23）：`lock_timeout`「Abort any statement that waits longer than the specified amount of time while attempting to acquire a lock on a table, index, row, or other database object. The time limit applies separately to each lock acquisition attempt.」`set_config`「If is_local is true, the new value will only apply during the current transaction.」`SET LOCAL`「The effects of SET LOCAL last only till the end of the current transaction, whether committed or not.」同一页提醒 `lock_timeout` 不要设进 postgresql.conf（会影响全部会话）——本仓只在回滚这一处事务里设，池级缺省不动。

## 六、门与审查链

**收口于分支尖端 `48da82b2`（全量门读自 `a82dcda7`〔第一次〕与 `9535ed77`〔修复波次之后〕——其后只有注释、文档与测试里一条断言的失败消息，见第 5 条）**——基线 main `f5098e56` 之后 11 笔、单线、没有合并提交、merge-base 即基线。按验收分级（`docs/testing.md` §3.7）：动了 store 契约（`rollback_memory` 的语义、`snapshot_old_version` 的返回值）——全量门在分支尖端跑了一遍；整分支终审的修复波次又动了 PG 回滚的实现——在修复波次之后的代码尖端重跑了一遍。读数都在批次控制目录（不入库），关键数字抄在这里。

1. **提交链**：规格 `03837cac`、实现 `fa725078`、静态守卫 `d8df55ea`、文档随动 `a82dcda7`（第一次全量门的被测尖端）、任务审查处置 `1aae0fc6`、规格补写序锁域的后续账 `0f7c98e5`；整分支终审之后的修复波次三笔——`43a30b9a`（PG 回滚事务的等锁上限、新用例、行锁交错用例的墙钟预算、三处注释）、`6aaa63e1`（文档九份 + 本规格改准）、`9535ed77`（矩阵用例补「回到待审快照」的一段）；定向复审之后的尾项一笔 `a6bbb9c1`（只动注释与文档：规格 §七-3 两个死锁环的归属、两处 rustdoc、一处服务层注释、architecture 与规格的措辞）与断言消息一笔 `48da82b2`（等锁上限用例一条断言的失败消息带上实得的错误正文——起因见第 4 条的旁支红，只改消息、判据不变）。

2. **TDD**（每条新用例修前红、修后绿）：
   - 存储层（`crates/lingtai-store/src/dual_tests/rollback_audit.rs`）矩阵三条 + PG 行锁交错：修前编译红（`t1-store-red0.raw`——初稿让两臂共用用例体用了 `async fn(…) -> …` 指针类型，rustc 1.95 不收；改成两臂各返回夹具、用例体是普通 `async fn`）；行为红 `t1-store-red.raw` 四条全红——「事件被拒时回滚必须失败，实得 Ok（状态 active）」、「版本链不动（实得 1 条）」、「回滚恰落一条（实得 0）」、「[sqlite] 回滚恰落一条（实得 0）」。其中一条红在写错的断言上——「版本链不动（实得 1 条）」：初稿以为归档前的 active 行也进版本链、预期 2 条；行为红把它抓出来、订正成 1 条——但订正之后的那次红灯当时没有落盘（账本写了「重取红灯」，读数文件不在；Ruling R-20-11），收口前在修复前的两份 store 实现上补取 `t1-store-red2.raw`（0 passed / 5 failed，20.48 秒：「[sqlite] 事件被拒时回滚必须失败，实得 Ok（状态 active）」；「[sqlite] 撤掉之后回滚落一条（实得 0）」；「回滚应在等锁上限（5000 毫秒）之内答错—— 它在行锁上没有上限，事件写序锁跟着一直被持有」；「回滚恰落一条（实得 0）」；「[sqlite] 回滚恰落一条（实得 0）」）。修后绿 `t1-store-green.raw` 4 passed / 0 failed（0.52 秒）。
   - 服务层（`crates/lingtai-memory/tests/rollback_audit.rs`，SQLite 一臂）：红 `t1-memory-red.raw` 3 条——「assertion `left == right` failed（left: 2、right: 1）」、「回滚恰落一条事件（实得 2）」、「三次回滚三条事件（实得 6）」；绿 `t1-memory-green.raw` 3 passed / 0 failed（0.91 秒）与同一次跑的另一个二进制 12 passed（42.04 秒）。
   - `kinds.rs` 的值锁用例 `rolled_back_kind_value_frozen`：没有行为红灯（常量的值没变，用例锁的是值）——`t1-kinds-green.raw` 2 passed。
   - 审计页前端 `APPLIED_KINDS` 的静态守卫 `audit_applied_brief_follows_the_applied_kinds`：没有行为红灯——`t2-static-green.raw` 3 passed；判别力由变异 M15 证。
   - 修复波次（整分支终审 I-1）：等锁上限用例 `a_rollback_waiting_on_a_row_lock_gives_up_and_frees_the_event_lock_on_pg` 红 `t1-lockto-red0.raw`（常量与用例已落、实现未落）「回滚应在等锁上限（5000 毫秒）之内答错」（4 passed / 1 failed，20.53 秒——包着的预算是上限的四倍）→ 绿 `t1-lockto-green.raw` 5 passed / 0 failed（5.55 秒）。矩阵用例补的 to_status 那一段没有单取红灯——判别力由两轮变异读数证（M22 在补之前存活、补之后被杀，见第 4 条）。

3. **受影响 crate 的全部测试目标**：任务审查处置 `1aae0fc6`（只动注释与两条用例的错误消息）之后 `cargo test -p lingtai-store --all-targets` 3 个测试目标 347 例、rc=0（`t1-w1-store.raw`）。修复波次之后：store 3 个目标 348 例（`t1-w2-store.raw`——读数取自提交之前：起跑头是 HEAD `0f7c98e5`、未提交 16，代码已在工作树里、也还没有 to_status 那一段）、lingtai-memory 10 个目标 190 例（`t1-w2-memory.raw`）、lingtai-server 点名 `rollback` 的 6 例（3 个跑过用例的目标，`t1-w2-server-rb.raw`），rc 都是 0；to_status 那一段之后另跑存储层回滚用例 5 例（`t1-p11-store.raw`）。复审尾项之后的 `a6bbb9c1` 上：store 3 个目标 348 例、rc=0（`t1-w3-store.raw`），clippy（workspace all-targets）rc=0（`lint-w3.raw`），fmt `--check` rc=0（`fmt-w3.raw`）；断言消息那一笔之后的最终尖端 `48da82b2` 上再跑一遍：store 3 个目标 348 例、rc=0（`t1-w4-store.raw`），clippy rc=0（`lint-w4.raw`），fmt `--check` rc=0（`fmt-w4.raw`）。修复波次那一次 fmt 是应用格式化的运行、不是 `--check` 读数（`fmt-p11.raw`）——`9535ed77` 上的 fmt 读数取第二次全量门的第四段。全量以第二次全量门为准（第 5 条）。

4. **变异核验**（在批次工作树里做，每条变异之间断言工作树干净；被测尖端 `48da82b2`——即最终尖端，相对第二轮的被测尖端 `9535ed77` 只差注释行与一条断言的失败消息；预期表起跑前落盘 `mut/plan-48da82b2.md`，判决 `mut/verdict-48da82b2.md`，原始输出 `mut/48da82b2-M*.raw`）：**28 条：killed 26、预期存活 2**（起跑 17:11:16、收跑 17:17:40，用时 384 秒（起跑时宿主 load1 7.21））。下表的杀点是从原始输出重新解析的（收口取数脚本用的 `parse` / `judge` 与跑批器同源），与判决表逐条相符；只动 PG 侧的九条（M2 / M4 / M6 / M7 / M11 / M13 / M18 / M22 / M24）都红在 `[pg]` 臂。

   | 编号 | 变异 | 杀点（用例 @ 位置「断言消息」） |
   |---|---|---|
   | M1 | SQLite 事件的 from_status 写成目标快照的状态 | `rollback_lands_one_rolled_back_event_taken_from_the_transaction_across_backends` @ `lingtai-store/src/dual_tests/rollback_audit.rs:70:9`「[sqlite] payload 恰四键」 |
   | M2 | PG 事件的 from_status 写成目标快照的状态 | `from_status_is_the_row_state_read_under_the_lock_on_pg` [pg] @ `lingtai-store/src/dual_tests/rollback_audit.rs:514:5`「from_status 取行锁之下读到的状态，不是回滚开始前的 archived」；`rollback_lands_one_rolled_back_event_taken_from_the_transaction_across_backends` @ `lingtai-store/src/dual_tests/rollback_audit.rs:70:9`「[pg] payload 恰四键」 |
   | M3 | SQLite 事件挪到 commit 之后（同一连接、事务外） | `a_rejected_rolled_back_event_takes_the_whole_rollback_down_across_backends` @ `lingtai-store/src/dual_tests/rollback_audit.rs:431:10`「[sqlite] 行不动（…）」 |
   | M4 | PG 事件挪到 commit 之后（走池的自动提交） | `a_rejected_rolled_back_event_takes_the_whole_rollback_down_across_backends` @ `lingtai-store/src/dual_tests/rollback_audit.rs:438:46`「[pg] 行不动（…）」 |
   | M5 | SQLite 事件写失败被吞（事务照常提交） | `a_rejected_rolled_back_event_takes_the_whole_rollback_down_across_backends` @ `lingtai-store/src/dual_tests/rollback_audit.rs:431:10`「[sqlite] 事件被拒时回滚必须失败，实得 Ok（状态 active）」 |
   | M6 | PG 事件写失败被吞（已 aborted 的事务上 COMMIT 不报错——函数答 Ok 而事务已回滚） | `a_rejected_rolled_back_event_takes_the_whole_rollback_down_across_backends` @ `lingtai-store/src/dual_tests/rollback_audit.rs:438:46`「[pg] 事件被拒时回滚必须失败，实得 Ok（状态 active）」 |
   | M7 | PG 事件走池的自动提交（在 commit 之前、事务之外） | `a_rollback_that_fails_at_commit_leaves_no_event_across_backends` @ `lingtai-store/src/dual_tests/rollback_audit.rs:455:46`「[pg] 事务内写的事件随事务回滚（实得 1 条）」 |
   | M8 | PG 的 from_status 取 FOR UPDATE 之前的读 | `from_status_is_the_row_state_read_under_the_lock_on_pg` @ `lingtai-store/src/dual_tests/rollback_audit.rs:514:5`「from_status 取行锁之下读到的状态，不是回滚开始前的 archived」 |
   | M9 | SQLite 的 from_status 取连接锁之外的预读 | 预期存活（没有确定性的交错点，R-20-5） |
   | M10 | SQLite 事件的 version_no 写错（入参 + 1） | `rollback_lands_one_rolled_back_event_taken_from_the_transaction_across_backends` @ `lingtai-store/src/dual_tests/rollback_audit.rs:70:9`「[sqlite] payload 恰四键」 |
   | M11 | PG 事件的 version_no 写错（入参 + 1） | `from_status_is_the_row_state_read_under_the_lock_on_pg` [pg] @ `lingtai-store/src/dual_tests/rollback_audit.rs:514:5`「from_status 取行锁之下读到的状态，不是回滚开始前的 archived」；`rollback_lands_one_rolled_back_event_taken_from_the_transaction_across_backends` @ `lingtai-store/src/dual_tests/rollback_audit.rs:70:9`「[pg] payload 恰四键」 |
   | M12 | SQLite 事件的 payload 多一键（actor） | `rollback_lands_one_rolled_back_event_taken_from_the_transaction_across_backends` @ `lingtai-store/src/dual_tests/rollback_audit.rs:70:9`「[sqlite] payload 恰四键」 |
   | M13 | PG 事件的 payload 多一键（actor） | `from_status_is_the_row_state_read_under_the_lock_on_pg` [pg] @ `lingtai-store/src/dual_tests/rollback_audit.rs:514:5`「from_status 取行锁之下读到的状态，不是回滚开始前的 archived」；`rollback_lands_one_rolled_back_event_taken_from_the_transaction_across_backends` @ `lingtai-store/src/dual_tests/rollback_audit.rs:70:9`「[pg] payload 恰四键」 |
   | M14 | 服务层补回旁路审计（事件双写） | `failed_rollback_leaves_no_event_and_a_rollback_never_touches_recency` @ `lingtai-memory/tests/rollback_audit.rs:123:5`「assertion `left == right` failed（left: 2、right: 1）」；`rollback_emits_one_rolled_back_event_with_four_keys` @ `lingtai-memory/tests/rollback_audit.rs:54:5`「回滚恰落一条事件（实得 2）」；`rollback_toward_pending_and_archived_snapshots_emits_no_status_events` @ `lingtai-memory/tests/rollback_audit.rs:180:5`「三次回滚三条事件（实得 6）」 |
   | M15 | 审计页前端 APPLIED_KINDS 的一枚线值改一个字符 | `audit_applied_brief_follows_the_applied_kinds` @ `lingtai-server/tests/static_ui.rs:2216:5`「前端判「应用」摘要的 kind 线值须与服务端两个 applied 常量集合相等」 |
   | M16 | PG 回滚不取事件写序锁 | 预期存活（没有确定性的交错点，R-20-5） |
   | M17 | SQLite 的 snapshot_old_version 返回写死的状态 | `rollback_lands_one_rolled_back_event_taken_from_the_transaction_across_backends` @ `lingtai-store/src/dual_tests/rollback_audit.rs:102:9`「[sqlite] from_status 取回滚事务内的状态」 |
   | M18 | PG 的 snapshot_old_version 返回写死的状态 | `from_status_is_the_row_state_read_under_the_lock_on_pg` [pg] @ `lingtai-store/src/dual_tests/rollback_audit.rs:514:5`「from_status 取行锁之下读到的状态，不是回滚开始前的 archived」；`rollback_lands_one_rolled_back_event_taken_from_the_transaction_across_backends` @ `lingtai-store/src/dual_tests/rollback_audit.rs:102:9`「[pg] from_status 取回滚事务内的状态」 |
   | M19 | PG 回滚事务不设等锁上限（去掉 set_config） | `a_rollback_waiting_on_a_row_lock_gives_up_and_frees_the_event_lock_on_pg` @ `lingtai-store/src/dual_tests/rollback_audit.rs:560:19`「回滚应在等锁上限（5000 毫秒）之内答错—— 它在行锁上没有上限，事件写序锁跟着一直被持有」 |
   | M20 | PG 回滚事务的等锁上限缩到 1 毫秒 | `a_rollback_waiting_on_a_row_lock_gives_up_and_frees_the_event_lock_on_pg` @ `lingtai-store/src/dual_tests/rollback_audit.rs:572:5`「答错不该早于等锁上限（实得 5 毫秒）…」；`from_status_is_the_row_state_read_under_the_lock_on_pg` @ `lingtai-store/src/dual_tests/rollback_audit.rs:509:19`「lock and fetch memory for snapshot」 |
   | M21 | SQLite 事件的 to_status 写死 active | `rollback_lands_one_rolled_back_event_taken_from_the_transaction_across_backends` @ `lingtai-store/src/dual_tests/rollback_audit.rs:140:9`「[sqlite] to_status 取回滚后的状态，不是写死的 active」 |
   | M22 | PG 事件的 to_status 写死 active | `rollback_lands_one_rolled_back_event_taken_from_the_transaction_across_backends` @ `lingtai-store/src/dual_tests/rollback_audit.rs:140:9`「[pg] to_status 取回滚后的状态，不是写死的 active」 |
   | M23 | SQLite 事件的 actor 写死 | `rollback_lands_one_rolled_back_event_taken_from_the_transaction_across_backends` @ `lingtai-store/src/dual_tests/rollback_audit.rs:69:9`「[sqlite] actor 取入参原值」 |
   | M24 | PG 事件的 actor 写死 | `rollback_lands_one_rolled_back_event_taken_from_the_transaction_across_backends` @ `lingtai-store/src/dual_tests/rollback_audit.rs:69:9`「[pg] actor 取入参原值」 |
   | M25 | 服务层事务前补回一次会触访问时刻的读（失败路径上也读） | `failed_rollback_leaves_no_event_and_a_rollback_never_touches_recency` @ `lingtai-memory/tests/rollback_audit.rs:119:5`「夹具前提：还没被访问过」 |
   | M26 | SQLite 事件走事务之外的自动提交（先于回滚事务落库；M7 的孪生） | `a_rollback_that_fails_at_commit_leaves_no_event_across_backends` @ `lingtai-store/src/dual_tests/rollback_audit.rs:448:10`「[sqlite] 事务内写的事件随事务回滚（实得 1 条）」 |
   | M27 | 服务层回滚成功后补一次会触访问时刻的读 | `failed_rollback_leaves_no_event_and_a_rollback_never_touches_recency` @ `lingtai-memory/tests/rollback_audit.rs:122:5`「回滚全程不触访问时刻」 |
   | M28 | PG 回滚出错时不释放事件写序锁（守卫被 forget） | `a_rollback_waiting_on_a_row_lock_gives_up_and_frees_the_event_lock_on_pg` @ `lingtai-store/src/dual_tests/rollback_audit.rs:600:5`「回滚答错之后事件写序锁应已放开（别的事件写入 2 秒内返回）」 |

   - 这一轮之前有三轮整批，都留档不计：第一轮（任务审查处置之后、整分支终审之前）在被测尖端 `1aae0fc6` 上——18 条：killed 16、存活（预期） 2（`mut/plan-1aae0fc6.md` / `mut/verdict-1aae0fc6.md`）；第二轮在 `9535ed77` 上 27 条（`mut/verdict-9535ed77.md`）；第三轮在 `a6bbb9c1` 上 28 条（`mut/verdict-a6bbb9c1.md`）。修复波次改了实现就整批从基线起重跑；其后两笔只动注释、文档与一条断言的失败消息，但跑批器的预期表多了 M28、断言消息又变了，照旧在新尖端整批重跑。
   - 两条预期存活：M9（SQLite 的 `from_status` 取连接锁之外的预读）、M16（PG 回滚不取事件写序锁）——没有确定性的交错点，不补测试缝（Ruling R-20-5）。
   - 终审之后补的十条：M19 / M20 是 I-1 的等锁上限（去掉 `set_config` → 回滚在包着的 20 秒预算里不答错；上限缩到 1 毫秒 → 回滚早于上限答错，行锁交错用例同时红——红在哪条断言取决于轮询有没有赶在那 1 毫秒里看到等锁的会话：`9535ed77` 上预跑红在「回滚应在行锁上被挡住——交错没有成立」、整批红在「lock and fetch memory for snapshot」，所以这条变异的预期杀点只记等锁上限用例；第三轮红在「答错不该早于等锁上限（实得 6 毫秒）；lock and fetch memory for snapshot」，最终尖端这一轮红在「答错不该早于等锁上限（实得 5 毫秒）…；lock and fetch memory for snapshot」〔带错误正文的那一段在表里与这里都只留头〕）；M21 / M22（`to_status` 写死 active）、M23 / M24（actor 写死）按后端各拆一条；M25 / M27 是服务层补回一次会触访问时刻的读（事务前 / 回滚成功后）；M26 是 M7 的 SQLite 孪生（事件走事务之外的自动提交、先于回滚事务落库——提交失败用例杀，拒绝事件的用例在它之下照绿）；M28 是定向复审 N-5 补的（PG 回滚出错时不释放事件写序锁——守卫被 forget），只有它红在等锁上限用例的探针断言「回滚答错之后事件写序锁应已放开（别的事件写入 2 秒内返回）」上，先预跑核过真实杀点与预期一致（`mut/verdict-48da82b2-pre-M28.md`，不计）。
   - **to_status 那一段的两轮读数**：M22 在矩阵用例补段之前（尖端 `6aaa63e1`）实跑**存活**——PG 臂此前没有非 active 的 `to_status` 断言（门面用例只在 SQLite 上跑）；补段之后被杀。
   - 预跑抓出一处我推错的杀点（新条目在 `9535ed77` 上的预跑 killed 4、存活 1，不计）：M25 我推它红在「回滚全程不触访问时刻」，实跑红在夹具前提「夹具前提：还没被访问过」——用例里第一次回滚是失败的那次，事务前的读在失败路径上也触访问时刻；预期表按真实读数改准，并因这一处加了 M27。
   - 第一轮的预期表写错过一处：M6「PG 事件写失败被吞」我预期红在「失败应出自被拒的事件写入」——PG 在已 aborted 的事务上 `COMMIT` 不报错，变异体答 Ok 而事务已回滚，用例红在第一道断言「事件被拒时回滚必须失败，实得 Ok」；订正预期后在同一尖端整批重跑（`mut/round1-plan-error/` 留档、不计）。
   - **一次与变异无关的旁支红**（第三轮，被测尖端 `a6bbb9c1` 的 M7 那一轮）：M7 动的是 PG 回滚事务里事件 INSERT 的执行连接，而等锁上限用例的回滚在 `SELECT … FOR UPDATE` 上就失败了、走不到那一步——它却红在「答错不该早于等锁上限（实得 3084 毫秒）」上，整个测试 3.64 秒就结束。对 PG 服务端日志（`pglog-m7-side-red.raw`，收口前从容器日志补取；时间戳是 UTC）：那一轮提交失败用例的 PG 臂在 2026-12-23 08:45:01.275 报错，2026-12-23 08:45:03.233 起有四条连接（会话 2829106 / 2829110 / 2829105 / 2829109）被 `administrator command` 终止——那一轮里会执行 `DROP DATABASE … WITH (FORCE)` 的只有两条 DDL 型用例的收尾；而会话 2829093 的一条 `FOR UPDATE` 到 2026-12-23 08:45:06.135 才在服务端报 lock timeout（等满 5 秒；那一轮里会在行锁上等到上限的只有这条用例的回滚）——测试进程在那之前就结束了（宿主 16:45:04 完成）。也就是客户端在服务端那条语句超时之前（至少一秒）就拿到了错误，而那条会话不在被服务端终止的四条里；答的是什么错，读数里没有（那条断言的失败消息当时不带错误正文）。之后在 `a6bbb9c1` 上取样——原实现 12 轮、M7 变异体 12 轮——等锁上限用例全绿，没有复现；第四轮（最终尖端）M7 之下它也照绿。**推断**（没有证实）：经 colima 端口转发的那条连接，在服务端批量断开别的连接时被误切。处置：那条断言的失败消息改成带上实得的错误正文（`48da82b2`，只改消息、判据不变），再出现时读数里直接看得到答的是什么；记进 §七-7。

5. **全量门**（`scripts/test-all.sh` 四段；两次都是 `== test-all ALL PASS ==`、rc=0；`test result:` 行都是 103、其中 99 个至少跑了一条用例、failed 0）：
   - 第一次（本批在分支尖端上的那一次门——动了 store 契约；同时是批 N 十九级 §七-21 欠的那一次）：被测尖端 `a82dcda7`，2026-12-23 14:01:59 起跑（宿主 load1 5.90）、2026-12-23 14:12:43 完成，用时 644 秒（workspace 601 秒、examples 15 秒、clippy 27 秒、fmt 1 秒），**2562 / 0 / 103**。
   - 第二次（整分支终审的修复波次动了 PG 回滚的实现——在修复波次之后的代码尖端上重跑）：被测尖端 `9535ed77`，2026-12-23 15:58:43 起跑（宿主 load1 4.35）、2026-12-23 16:11:02 完成，用时 739 秒（workspace 665 秒、examples 33 秒、clippy 40 秒、fmt 1 秒），**2563 / 0 / 103**——比第一次多的一条是修复波次新增的等锁上限用例。
   - 第二次之后两笔，不为它们第三次跑全量门（Ruling R-20-12，沿 R-19-20 的先例；成本复盘点名过「每批全量门 3 次」）：定向复审的尾项 `a6bbb9c1`——相对 `9535ed77`，`crates/` 下的增删行 16 行全是注释行，另动 3 份文档；其后 `48da82b2`——只把等锁上限用例一条断言的失败消息换成带错误正文的版本（1 行）。合计相对 `9535ed77`：`crates/` 下增删 18 行（增 8、删 10）= 注释行 16 行 + 那条消息 1 行，生产代码零改动。改在最终尖端上重跑受影响 crate、fmt / clippy 与整批变异（第 3、4 条）。推送之前的那一次全量按 §3.7 在推送尖端跑，预期 **2563 / 103**。
   - 两次起跑时脚本都打了两条 WARN（load1 > 4；lingtai% 库上有别的会话的空闲连接——7 条 / 6 条，不在两个共享测试库上），门没有受影响。

6. **审查**：
   - 任务审查（sonnet）：Critical 0 / Important 0 / Minor 2——`kinds.rs` 文件头的枚举句没带上回滚审计、规格 §二-3 把 500 的正文写成了不存在的文案；处置 `1aae0fc6`。
   - 整分支终审（opus）：Critical 0 / Important 1 / Minor 8，结论「可收口」。**I-1**：PG 回滚在 `SELECT … FOR UPDATE` 上等行锁期间一直持着进程级的事件写序锁，把「一个回滚请求挂起」放大成「同进程全部事件写入挂起」，规格里「没有确定性的判别用例」的推迟理由对这一条不成立。裁定走审查者推荐的就地缓解（Ruling R-20-7，可撤）：`rollback_memory` 在 begin 之后设事务级 `lock_timeout` 5 秒，配确定性用例与两条变异；fire / ack 的同形暴露、purge 没取锁、api 副本跨进程写事件三处存量留在 §七-3，已知边界写进 `docs/architecture*.md` §10。M-1 … M-8 逐条处置（修复波次三笔）。
   - 定向复审（opus）：Critical 0 / Important 0 / Minor 6（另 5 条措辞小疵不计入条数），结论「修复波次全部处置、无新的 Critical/Important；I-1 的就地缓解落点、作用域、取值与用例都站得住，裁定 (A) 本身没有错」。审查对象是修复波次三笔（审查包 16 个文件、+180 / −33）。Minor 六条：N-1 规格 §七-3 把「连接池耗尽」的死锁环归错了变体——终审 M-4 的修复意见里有一句断言本身不成立，我照着它改了一句原本正确的描述；N-2 规格 §四「补配六条」与实跑条数对不上；N-3 新用例的 rustdoc 4 行；N-4 `sqlite/mod.rs` 的 rustdoc 由 7 行长到 8 行；N-5 探针断言「事件写序锁已放开」没有配变异；N-6 修复说明（不入库）里三处读数陈述与落盘文件对不上。
   - 复审之后的尾项：六条 Minor 全部处置（`a6bbb9c1`，只动注释与文档）——N-1 规格改回准确的归属（两个死锁环各出现在哪种形态下）；N-2 由收口改准（§四 写十条）；N-3 / N-4 两个 rustdoc 收短（新用例 3 行；`sqlite/mod.rs` 那段回到 7 行，跨进程的那句在 `docs/architecture*.md` §10、注释里留一行指针）；N-5 给跑批器加 M28「PG 回滚出错时不释放事件写序锁（守卫被 forget）」，先预跑核过真实杀点恰是那条探针断言，再在最终尖端整批重跑（第 4 条）；N-6 的三处出入只在修复说明里、不进提交物，规格成文按读数写（第 3、4 条）。五条措辞小疵处置四条（「同一个函数、作用域不同」「2 秒内返回」「核出 / established by」「title / body 没变的回退」），「等行锁的上限」不改——实际会触发的只有行锁。范围外的观察记进 §七-7，都不在本批动。

7. **没有跑的三项与理由**：accept-m3——`scripts/accept-m3.sh` 不打回滚面（`grep rollback` 无命中）、本批没有存储结构变化；浏览器级——不动 `static/`（审计页前端的静态守卫是 Rust 用例，读的是 `static/js/audit.js` 的源码文本）；真模型行为门——没有动 prompt、检索可见性与接线。

8. **共享测试库与独立新库**：本批没有迁移，两个共享 PG 测试库的版本账没有动。两条 DDL 型用例（拒绝事件、提交失败）的 PG 臂各在独立新库上跑（`lingtai_test_boot_rbdeny_<进程号>` / `lingtai_test_boot_rbcommit_<进程号>`，跑完 `DROP DATABASE … WITH (FORCE)`；进程在窗口里被杀会留残库）——第二次全量门、`9535ed77` 上的整批变异之后各核过一次残库 0 个（当场查询、没有落盘）；`a6bbb9c1` 上的整批变异之后核过一次、读数落盘（`residual-db-w3.raw`：0 个）；最终尖端上的整批变异之后再核一次（`residual-db-w4.raw`：0 个）。实例上名字带 `boot` 的另外 8 个库（`lingtai_test_boot_a_<进程号>` 7 个、`lingtai_test_ageboot_a_82398`）不是本会话所起、没有动。

9. **过程事故**（都没有进提交）：
   - 变异预期表两处写错：M6（第一轮，见第 4 条）与 M25（补配时的预跑，见第 4 条）——都是拿真实红读数才对上。
   - 两处照着错的说法改：终审 M-4 的修复意见里有一句断言本身不成立（把「连接池耗尽的死锁环」归到「四条路径全部改成先拿连接、后取锁」的变体上），我没有回到代码上核就照着改了规格 §七-3 里一句原本正确的描述——定向复审 N-1 订正；账本写「订正夹具预期后重取红灯」而读数文件不在（Ruling R-20-11，见第 2 条），账本另写「第一次门没有外部连接的警告」而读数是 7 条——当场订正。
   - 修复说明（不入库）里三处读数陈述与读数有出入（定向复审 N-6）：`set_config` 的行号、M20 整批与预跑各红在哪条断言、把应用格式化的那次运行当成了 fmt `--check` 的读数——规格成文按读数写（第 3、4 条）。
   - 成文预览通读抓出两处：上一版把「净增 7 例」全算到了第一次门上（实际第一次门 +6、修复波次的等锁上限用例 +1）——`docs/testing*.md` 的句子改成从差异与两次读数推；上一版把第二次门之后的改动写成「全是注释行」——加上断言消息那一笔之后不再成立，改成按增删行分类取数。
   - 用 `sed` 改账本工具时 `#` 定界符与内容里的 `# SDD ledger` 冲突，sed 报错、生成空文件，`python3 -I 空文件` 静默退出 0——账本没更新而我以为更新了；改用 Python 逐处替换并核对「N 行 → M 行」的输出。
   - 带引号的 heredoc 里把断言写成了 `"\\r"` / `"\\n"`（反斜杠是字面量），断言误判；存储层用例初稿的编译错（`async fn` 指针类型、二次移动、格式串混用）；给跑批器打补丁时四处锚点 / 括号落空（语法检查与 `plan` 的恰一次断言拦下）。
   - BSD `grep` 对多字节上下文的 `.{N}` 不可靠（改用 Python 的 `re.finditer`）；`cut` 遇多字节报错（改用 Python 切片）；`cp` 相对路径的 `.log` 文件会被权限规则按主工作区解析而拒（读数文件一律用绝对路径）。

**合入记档（2026-12-23）**：仓库主人回「合并然后继续 (Recommended)」＝放行合并、不推送。main 自本批开工以来没有前进（`f5098e56`），`git merge --ff-only` 把分支 12 笔快进带入 main——没有合并提交，main `f5098e56` → `352047ea`，合并树 `754c3e3c140d333c259cb301dfb9483530600fcf` 与分支尖端同树；合并后没有重跑任何测试（全量门的两次读数在 `a82dcda7` 与 `9535ed77` 上取，见上面第 5 条；其后只有注释、文档与测试里一条断言的失败消息——推送尖端上欠的那一次全量按 §3.7 在推送时跑，预期 2563 / 103）。合并点上 main 领先 origin 293 笔（不含这笔合并点收口提交），推送等仓库主人的指令。

### 裁定（账本终态滚动；全文在 `.superpowers/sdd/2026-12-23-rollback-audit-in-transaction/progress.md`，不入库）

- **R-20-1**：这一批按单任务走、不另出实施计划——规格 §二-1…7 是一件事（store 落事件 + 服务层去旁路，拆开两笔提交会让批 N 十四级的门面用例在中间一笔上红：事件双写），§二-8 的静态守卫是同一任务里的一笔独立小提交、同一轮审查核 — 两段之间没有接口要交接、都是控制者内联做 — 若裁错：少一份计划文件，补写即可。
- **R-20-2**：回滚的审计事件与回滚同一事务、写不进去则回滚失败（规格 §六「裁定」里写于落档时的那一条，编号自此算起）。
- **R-20-3**：两条矩阵用例的 PG 臂走独立新库（`fresh_db`）而不是共享测试库——拒绝触发器与延迟约束是 DDL、落在共享库上会在「用例体 panic / 进程被杀」时毒到别的用例（`DROP` 不到就一直在）— 独立新库把残留形态降成「一个没人用的空库」（批 N 十九级 §七-17 已记档的形态）— 若裁错：每轮多建两个库（各约半秒），残库要人手清。
- **R-20-4**：PG 写序锁那一行与 SQLite「不取锁」的结构都没有确定性的判别用例（要在「生成 id」与「提交」之间卡住 / 在连接锁外读与取锁之间插进一次写），不另造测试缝——靠镜像 fire / ack 的结构、注释与 M16 / M9 的实跑记档（预期存活）— 若裁错：漏投窗口的回归只能靠审查发现。
- **R-20-5**：两条预期存活的变异（M9 / M16）不补测试缝——要在「连接锁外读」与「取锁」之间、或在「生成 id」与「提交」之间卡住，现有的夹具（扣住嵌入端点、行锁交错）都够不着，为它们往生产代码里加测试钩子不值— SQLite 侧靠结构（from_status 是那个吃 `&tx` 的 helper 的返回值）、PG 侧靠镜像 fire / ack 的写法与注释 — 若裁错：这两处的回归只有审查能发现。
- **R-20-6**：写序锁域的两处欠账（purge 没取锁；锁域内等行锁没有上限——回滚多一处同形暴露）不在本批动，记进规格 §三 与 §七-3 — 都没有确定性的判别用例，第二种修法要动四条路径的取锁次序 — 若裁错：这两处的窗口继续存在（存量），下一批补。〔订正（整分支终审 I-1，见 R-20-7）：「都没有确定性的判别用例」只对 purge 那条成立——等行锁上限有用现成持锁夹具的确定性判别用例，回滚那一处已在本批就地加上上限；fire / ack 的两处与 purge 仍是后续账。〕
- **R-20-7**：I-1 走审查者推荐的 (A) 就地缓解——PG 的 `rollback_memory` 在 begin 之后加事务级 `SET LOCAL lock_timeout`（取值 5 秒），配确定性用例与变异；fire / ack 的同形暴露与 purge 没取锁仍留 §七-3 — 锁等待要有上限是成熟做法（PostgreSQL 文档给 `lock_timeout` 的定义是「Abort any statement that waits longer than the specified amount of time while attempting to acquire a lock on a table, index, row, or other database object.」，取页核对见规格 §五）；本批新开的那一处不该带着已知的放大面合入，而缓解只有一条语句 — 若裁错（仓库主人不要这条）：回滚在 PG 上等行锁超过 5 秒答 500 `internal error` 而不是一直挂着，撤掉是一条语句加一条用例。取值 5 秒的理由：仓里 store 事务在同一行上的持锁都是毫秒级，5 秒的行锁已是病态；启动守卫锁的 120 秒窗口是另一种情形（等另一个实例做完引导），不沿用。审查者写「需要仓库主人在 (A)/(B) 间选一次」——按常设指令「有疑问参照业界主流方案」先裁 (A)，合并确认点的汇报里点明、可撤。
- **R-20-8**：终审 M-6 点的四条缺口补配变异并在新代码尖端整批重跑（to_status 写错、事件 actor 取错、服务层事务前补回一次会触访问时刻的读、M7 的 SQLite 孪生），另加 I-1 的两条（去掉 `SET LOCAL`、上限缩到 1 毫秒）— 修复波次改了实现，旧读数不计 — 若裁错：多花几分钟。
- **R-20-9**：交错用例的轮询预算改成墙钟预算 = 等锁上限减 0.5 秒（M-7 的加固同时是 (A) 的前提——持锁方必须在回滚撞上 lock_timeout 之前放行）— 原预算是 500 次循环的硬计数，与上限没有挂钩 — 若裁错：一条用例假红，看读数即知。
- **R-20-10**：因 M25 那处加一条 M27「服务层回滚成功后补一次会触访问时刻的读」——只有它红在「回滚全程不触访问时刻」上，直接证本批升级的那条断言自己有判别力 — M25 红在夹具前提上只证「事务前的读会被这条用例拦下」，证不到升级后的那条断言 — 若裁错：多跑 7 秒。
- **R-20-11**：发现账实不符的一处——账本「Task 1 实现」段写「订正夹具预期后重取红灯」，控制目录里却没有订正之后的那份红灯读数（`t1-store-red.raw` 是订正之前的：提交失败那条红在写错的断言「版本链不动（实得 1 条）」上）— 手写的结论句没有对读数 — 处置：定向复审读完工作树之后，在修复前的两份 store 实现上（`sqlite/memories.rs` 与 `pg/memories.rs` 取基线 `f5098e56` 的版本）补取一份（`t1-store-red2.raw`），规格 §六 如实写「那一次红灯当时没有落盘、收口前补取」— 若裁错：这条用例的修前红只有推断。
- **R-20-12**：第二次全量门之后的口径沿 R-19-20——其后只动注释、文档与测试里一条断言的失败消息（生产代码零改动），不为它第三次跑全量门（成本复盘点名过「每批全量门 3 次」）；改在最终尖端重跑受影响 crate、fmt / clippy 与整批变异；推送之前的那一次全量按 §3.7 在推送尖端跑（预期 2563 / 103）— 这些改动碰不到任何用例的通过 / 失败判定，也碰不到生产代码 — 若裁错：推送尖端上的那一次全量会抓出来。
- **R-20-13**：第三轮里 M7 那一轮，等锁上限用例有一次与那条变异无关的旁支红（它红在「答错不该早于等锁上限（实得 3084 毫秒）」，整个测试 3.64 秒结束；M7 动的是事件 INSERT 的执行连接，回滚在 FOR UPDATE 上就失败了、走不到那一步）— 不算 M7 的杀点、不为它重跑那一轮，也不把它当成被测代码的缺陷；依据是 PG 服务端日志（`pglog-m7-side-red.raw`，收口前从容器日志补取，时间戳 UTC）：那一轮提交失败用例的 PG 臂 08:45:01.275 报错，08:45:03.233 起有四条连接（会话 2829105 / 06 / 09 / 10）被 administrator command 终止（那一轮里会执行 `DROP DATABASE … WITH (FORCE)` 的只有两条 DDL 型用例的收尾），而会话 2829093 的一条 `FOR UPDATE` 到 08:45:06.135 才在服务端报 lock timeout（等满 5 秒；那一轮里会在行锁上等到上限的只有这条用例的回滚）——测试进程宿主 16:45:04 已结束，客户端在服务端那条语句超时前（至少一秒）拿到了错，那条会话不在被服务端终止的四条里；之后在 `a6bbb9c1` 上取样（原实现 12 轮 `flaky-base.out`、M7 变异体 12 轮 `flaky-m7.out`）等锁上限用例全绿、没有复现；推断是经 colima 端口转发的连接在服务端批量断连时被误切（没有证实）— 若裁错：等锁上限用例留着一个偶发的假红面在全量门里（观察到一次），已记进 testing 两语的环境陷阱与规格 §七-7④。处置：加一笔 `48da82b2`——那条断言的失败消息带上实得的错误正文（只改消息、判据不变），之后在新尖端整批重跑（第四轮）。

## 七、后续账（沿批 N 十四级 §七与批 N 十九级 §七，未开工）

1. **回滚的前置条件与服务端守卫**（批 N 十三级 §七-5、批 N 十四级 §七第 2 条，原样未动）：REST 回滚端点不拦「已应用的提案行回到在途」；恢复请求没有「期望仍为归档态」的前置条件（对比批准面的 `expected_target_pinned` → 409）。两者都要在回滚事务里判（「已应用」的事实源是版本链里的保留 reason），并且是契约修订（新的 422 / 409）——独立成批，建议下一批。
2. **批 N 十四级 §七 关掉三条**：`from_status` 的并发窗口、回滚与事件同一事务、审计页前端 `APPLIED_KINDS` 的静态守卫，由本批关掉；「事件流对账」随第二个窗口一起失去动机（事务提交了事件就在），不做。
3. **事件写序锁域的三处欠账**（存量；独立成批，建议与第 1 条隔开做。整分支终审 I-1 / M-3 / M-4 补核、改准；行号见 §一-12）：
   - (a) `purge_user_data`（PG，`pg/compliance.rs:197–212`，`:209` 直接 begin）事务内落 `user.purged` 没取 `event_write_lock`——与 `memory.due` / `memory.ack` 同形的漏投窗口：purge 事务里生成了 ULID 还没提交时，别的事件以更大的 id 先提交，游标读面越过后这一条再也读不到；修法一行（锁取在 begin 前），连带要裁的是锁的持有时长（purge 事务比 fire / ack 长得多）。这一条没有确定性的判别用例——要在「生成 id」与「提交」之间卡住，做的时候要另想取证办法。
   - (b) 锁域内等行锁没有上限：持锁期间被一条卡住的行锁挡住时（别的会话留下了没提交的事务、半开连接——PG 默认不探活死掉的客户端），同进程所有事件写入跟着停，直到那一把行锁放开。存量的两处是 `fire_due_triggers` 与 `ack_trigger`（`pg/triggers.rs:54` / `:111` 取锁，其后事务里的 `UPDATE memories` 要取行锁）；回滚那一处已由本批罩上事务级 `lock_timeout`（§二-10），做法照搬即可，判别用例也是确定性的（本批给回滚写的那一条换个被测函数）。一并裁的两件事：把三处取锁收敛成一个「取锁 → 开事务 → 设上限」的入口；连接池要不要设池级的 `statement_timeout` / `lock_timeout` / `idle_in_transaction_session_timeout`、设多少（现在都没有）。
   - (c) api 副本跨进程写事件：写序锁与单调 ULID 都是进程级的，api 角色经 `PgStore::connect_with_pool_unguarded` 连同一个库并承接在线写入（§一-13）——各副本各生成各提交，「小 id 后提交」的漏投窗口跨进程仍在。漏投概率是推断（要跨进程同毫秒或有时钟偏差 + 后提交），没有实测；复现要搭两个进程。进程级的锁管不了它：要么事件 id 带上进程标识、游标读面改按「时间 + 进程」排序，要么读面带回看窗口。
   - **不要走的修法**（把取锁挪到拿到行锁之后）——两个环：① 直接的环，不依赖连接池耗尽：回滚先拿行锁再等写序锁，fire / ack 持着写序锁去 `UPDATE` 等同一行的行锁；一把是进程内 Mutex、一把是 PG 行锁，PG 的死锁探测看不到前者，只能靠进程重启解开（只挪回滚、或把四条路径全部改成「先拿连接、后取锁」，都有这个环）。② 连接池耗尽的环，只出现在「只挪回滚、其余仍是先锁后开事务」的混合形态下：fire / ack 先取写序锁再去池里拿连接，池满时持锁的 fire 等连接，而连接都在「拿着事务连接等写序锁」的回滚手里。
〔2026-12-29 清账回标：已做（清账 ③ 组，提交 `4c4b3738`）——(a) purge 与 (b) fire / ack 收口：四条事务路径走同一入口 `event_write_tx`、等锁上限 5 秒、purge 罩进写序锁；(c) 跨进程不在锁域内、没做（文档写准）（清账台账 #179）。〕
4. **`rollback_memory` 带回旧行 → title / body 没变的回退省一次嵌入调用**（沿批 N 十六级 §七 的原话；整分支终审 M-1）：本批之后事务内的前像就在 store 手里——`snapshot_old_version` 读到并写进版本链的那一行——只是 `rollback_memory` 不把它带回，服务层因此一律重嵌。契约扩形后按 title / body 变没变决定调不调。
〔2026-12-29 清账回标：已做（清账 ② 组，提交 `d1d4cf7f`）——`rollback_memory` 带回事务内读到的前像与有无向量行（`RolledBack`），有向量行且 title / body 没变的回退不再调嵌入端点；没有向量行的回退照旧重嵌（索引同步、REST / MCP 响应不变）（清账台账 #180）。〕
5. **审计姿态的两个记档点**（整分支终审的业界对照；不在本批做）：① 服务层其余 7 处旁路审计仍是「写失败仅告警」，与回滚的「同事务、写不进去则失败」并存——发件箱式做法倾向统一（各写面的事务内落事件，逐个评估代价）；② 审计写失败对管理员是通用的 500 `internal error`，与别的失败分不开（SQL Server 的审计区分），受「协议层英文是稳定契约」的既有裁定约束，日后可加 additive code。
〔2026-12-29 清账回标：没做（记档点、未立项）——① 是跨七个写面的事务改动；② 撞「协议层英文是稳定契约」的裁定，加 additive code 的那一步待立项（清账台账 #181）。〕
6. **批 N 十九级 §七 第 1–20 条原样沿用**（没有重抄；第 21 条「推送前的全量门」由本批的第一次全量门了掉——本批自己欠的那一次在推送尖端上跑，§六 第 5 条）。
7. **定向复审的范围外观察**（都不在本批动；记档）：① 行锁交错用例的观察窗是「上限减 0.5 秒」——离 5 秒上限只有 0.5 秒余量，而检出只要几十毫秒；想再压假红面可以把窗取成上限的一半。② 等锁上限用例等的是真实的上限，lingtai-store 的 PG 臂因此多花约 5 秒；给测试留缩短口径要往生产代码加钩子，现在不动。③ 变异 M20 改的是传给 `set_config` 的字面值而不是常量——上限的绝对值只有文档钉着，用例钉的是「行为与常量一致」（断言自指的固有边界）。④ 等锁上限用例有一次与被测改动无关的旁支红（§六 第 4 条）：它在 3.08 秒答错，而 PG 服务端日志里那条 `FOR UPDATE` 等满 5 秒才报 lock timeout——是客户端提前拿到了错；之后取样 24 轮没有复现，推断是经 colima 端口转发的连接在服务端批量断开别的连接时被误切（没有证实）。全量门若单在这一条用例上红、失败消息里的错误不是 `lock timeout`，先按环境抖动重跑这一条、读数留档；要证实或排除，得做一个绕开 cargo 的最小复现（宿主直连 15436 制造「一条连接等行锁 + 另一个库被 `DROP DATABASE … WITH (FORCE)`」）。
