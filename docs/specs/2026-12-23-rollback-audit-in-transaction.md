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

## 二、设计

1. **事件进回滚事务**。两个后端的 `rollback_memory` 在「取回新行」之后、commit 之前插一条 `memories.rolled_back`，INSERT 与事实 4 的三个先例同形。payload 仍是恰四键：`memory_id` / `version_no`（入参）/ `from_status` / `to_status`。
2. **`from_status` 取事务内被快照的旧行状态**。`snapshot_old_version` 的返回值从 `anyhow::Result<()>` 改成 `anyhow::Result<MemoryStatus>`——它事务内读的就是被快照的那一行（PG 那一次读带 `FOR UPDATE`）；其余 7 个调用点本就丢弃返回值，不动。事件的 `from_status` 自此恒等于同一事务写进版本链的快照里的 `status`。`to_status` 取回的新行状态。
3. **事件写不进去 → 整个回滚失败**（行、版本链、事件一样不动），错误原样上抛（REST 答 500，正文是既有的通用文案 `internal error`——`crates/lingtai-server/src/api/mod.rs` 的默认臂）。这是姿态变化：回滚的审计从「旁路、失败仅告警」改成「与状态变更同事务」——裁定见 §六；服务层其余 7 处 `audit_event` 的姿态不变。
4. **PG 事件写序锁**。`rollback_memory` 取 `event_write_lock` 罩「ULID 生成 → 事务提交」整窗，锁取在 begin 前、commit 后随 guard 释放（与 fire / ack 同序——所有「事务内插 events」的路径都是先锁后开事务，不引入锁序倒置）。SQLite 不加锁：整个事务本来就在 conn 锁里，id 生成与 `append_event` 同临界域。
5. **服务层**。`MemoryService::rollback` 去掉事务前的静读取与旁路 `audit_event`，只剩 `rollback_memory` → `sync_index` → 重嵌（失败只 warn）；门面小注随动。重嵌仍排在最后：它是回滚里唯一的外部 I/O，审计事件这时已经在事务里落定。
6. **常量挪位**。`EVENT_MEMORIES_ROLLED_BACK` 的定义挪到 `lingtai-store/src/backend/kinds.rs`，`lingtai_memory::events` `pub use` 再导出——值不变、消费点零改；`kinds.rs` 的值锁用例加一条。
7. **契约小注**。`rollback_memory` 写明「同一事务内落 `memories.rolled_back`、事件写不进去则回滚失败」。
8. **同簇收尾**：审计页前端的 `APPLIED_KINDS` 两枚线值（`static/js/audit.js:40`）补一条与服务端常量同源的静态守卫（批 N 十四级 §七末条；`ROLLBACK_KIND` 已有同款，`static_ui.rs:2158`）——只加 Rust 用例，不动 `static/`。
9. **文档**：architecture 两语（归档行一条）、api 两语（「版本与回滚」条）、`CLAUDE.md` 回滚留痕条、deployment 两语加一行升级须知、milestones 两语加行。

## 三、边界

- **可见的行为变化只有一条**：events 表写不进去时，回滚答错而不是「回滚成功、没留痕」。此前的崩溃窗口里可能丢掉的事件不回填——没有任何记录可据以找回（写失败而非崩溃的情形，日志里有 `audit event write failed` 告警可查）。
- **PG 上写序锁在回滚事务期间被持有**：同进程别的事件写入要等这一小段（几条语句；admin 频次）。回滚若被别的会话留下的行锁挡住，锁也跟着一直被持有——与 `fire_due_triggers` 持锁做的 `UPDATE` 是同一类暴露（存量，不是本批新开的一类）；给锁域内的等待一个上限，连同下一条留在 §七。
- **不动的面**：事件 kind 与 payload 四键、REST wire、MCP 订阅投影、审计白名单、种类目录、`/api/events` 路由白名单、重嵌语义（一律重嵌、失败只 warn）与排序（索引同步之后）、REST 回滚端点的判权预取。
- **事务前不再有读取**：「回滚前的读不触访问时刻」这条断言升级成「回滚全程不触访问时刻」。
- **事件写序锁域的两处欠账都是存量、不在本批动**（没有确定性的判别用例；§七-3）：`purge_user_data`（PG）事务内落事件没取锁；锁域内等行锁没有上限。

## 四、验收口径（读数在 §六；分级见 `docs/testing.md` §3.7）

- **TDD**（每条新用例修前红、修后绿）：
  - 存储层双后端矩阵（新文件 `store/src/dual_tests/rollback_audit.rs`）三条：① 回滚恰落一条、actor 原值、四键，`from_status` 等于同一事务写的版本链快照 `status`；第二次回滚（conflict → active）记 `conflict`；版本不存在不落。② 拒绝该 kind 的触发器在场 → 回滚答错、行与版本链不动、不落事件、别的事件照写；撤掉后同一次回滚成功。③ 提交时才失败（事实 10 的机制）→ 回滚答错、行与版本链不动、事务内写的事件随事务回滚；撤掉后回滚成功。
  - PG 独有一条：行锁交错——回滚被挡在 `FOR UPDATE` 上期间，持锁方把状态改成 conflict 再提交，事件 `from_status` 记 `conflict`（不是回滚开始前的 `archived`）。
  - 服务层：批 N 十四级的 `rollback_audit.rs` 三条用例随动（第二条改名为「回滚失败不落事件、回滚全程不触访问时刻」，断言升级）；其余消费面用例不改、必须照绿。
  - 静态守卫：`APPLIED_KINDS` 与服务端两枚常量集合相等。
- **门**：动了 store 契约（`rollback_memory` 的语义）——全量门在分支尖端跑一遍；它同时是批 N 十九级欠的那一次（main 自那批合并后只有文档提交，这一门的被测树覆盖它）。accept-m3 不跑（事实 11；没有存储结构变化）。浏览器级不跑（不动 `static/`）。
- **变异核验**（事务 / 时序类断言，必跑）：`from_status` 取错来源（两后端）、事件挪到 commit 之后（两后端）、事件写失败被吞（两后端）、PG 事件走池的自动提交、PG `from_status` 取 `FOR UPDATE` 之前的读、payload 的 `version_no` 取错、payload 多一键、服务层补回旁路事件；两条推断没有杀点的（SQLite 锁外预读、PG 不取写序锁）实跑后记档。
- **审查**：任务审查 → 整分支终审（opus；动的是 store 契约与事务）。

## 五、对标（原句经 curl 取页核对，2026-12-23）

- **事件与状态变更同一个事务**——事务性发件箱（microservices.io）：「The solution is for the service that sends the message to first store the message in the database as part of the transaction that updates the business entities.」同一页把约束写成两头：「If the database transaction commits then the messages must be sent. Conversely, if the database rolls back, the messages must not be sent.」本仓的事件表就是那张发件箱表：webhook 投递面与订阅 listen 循环都按游标读它。差别：那一页讲的是「发件箱 → 消息代理」靠独立进程转投，这里事件本身就在库内、读面直接读，不需要第二步。
- **审计写不进去时让被审计的动作失败，是成熟产品给出的显式选项**——SQL Server 审计（`CREATE SERVER AUDIT`，learn.microsoft.com）：「ON_FAILURE = { CONTINUE | SHUTDOWN | FAIL_OPERATION } Indicates whether the instance writing to the target should fail, continue, or stop SQL Server if the target can't write to the audit log. The default value is CONTINUE.」`FAIL_OPERATION` 一支：「Database actions fail if they cause audited events. … Use this option when maintaining a complete audit is more important than full access to the Database Engine.」本仓回滚的审计取的就是这一支的姿态（只作用于回滚这一个动作，不像 SQL Server 是实例级开关）；批 N 十四级定的「写失败仅告警」是 `CONTINUE` 的姿态。
- Rails 的回调指南取到了页、没取到写明「保存回调在事务内、`after_commit` 在事务后」的原句，不引用。

## 六、门与审查链

（收口时填。）

### 裁定

- **Ruling（写于规格落档时）**：回滚的审计事件从「旁路、失败仅告警」改成「与回滚同一事务、写不进去则回滚失败」。为什么：回滚是管理员改写记忆内容的动作，事件与状态变更是同一个事实；仓里三个由 store 落库的事件（事实 4）都是这么做的，批 N 十四级规格 §七也把「要一并裁」挂在这一条上。代价（若裁错）：events 表写不进去时（磁盘满、约束被破坏）管理员回滚得到 500 而不是「回滚成功但没留痕」——前者可见、可重试，后者是无声的审计缺口。服务层其余 7 处旁路审计不动。

## 七、后续账（沿批 N 十四级 §七与批 N 十九级 §七，未开工）

1. **回滚的前置条件与服务端守卫**（批 N 十三级 §七-5、批 N 十四级 §七第 2 条，原样未动）：REST 回滚端点不拦「已应用的提案行回到在途」；恢复请求没有「期望仍为归档态」的前置条件（对比批准面的 `expected_target_pinned` → 409）。两者都要在回滚事务里判（「已应用」的事实源是版本链里的保留 reason），并且是契约修订（新的 422 / 409）——独立成批，建议下一批。
2. **批 N 十四级 §七 关掉三条**：`from_status` 的并发窗口、回滚与事件同一事务、审计页前端 `APPLIED_KINDS` 的静态守卫，由本批关掉；「事件流对账」随第二个窗口一起失去动机（事务提交了事件就在），不做。
3. **事件写序锁域的两处欠账**（存量；独立成批，建议与第 1 条隔开做）：(a) `purge_user_data`（PG，`pg/compliance.rs:197–212`，`:209` 直接 begin）事务内落 `user.purged` 没取 `event_write_lock`——与 `memory.due` / `memory.ack` 同形的漏投窗口：purge 事务里生成了 ULID 还没提交时，别的事件以更大的 id 先提交，游标读面越过后这一条再也读不到；修法一行（锁取在 begin 前），连带要裁的是锁的持有时长（purge 事务比 fire / ack 长得多）。(b) 锁域内等行锁没有上限：持锁期间被一条卡住的行锁挡住时（别的会话留下了没提交的事务、半开连接——PG 默认不探活死掉的客户端），同进程所有事件写入跟着停，直到那一把行锁放开；存量的一处是 `fire_due_triggers`（`pg/triggers.rs:47–96`：持锁做的 `UPDATE memories` 要取行锁），本批多一处同形（回滚的 `SELECT … FOR UPDATE`）。连接池没有设 `statement_timeout` / `lock_timeout`（`pg/mod.rs` 里只有启动守卫锁那一处会话级的 `lock_timeout`，`:225`）。修法候选：锁域内 `SET LOCAL lock_timeout` 给等待一个上限、超时上抛（回滚答错、事件不落，原子性不变）；或把取锁挪到拿到行锁之后——那要把 fire / ack / 回滚与 `append_event` 的次序一起改成「先拿连接、后取锁」，否则与现行「先锁后开事务」的路径构成连接池耗尽时的死锁环（回滚拿着事务连接等锁、持锁的 fire 等连接）。两条都没有确定性的判别用例（要在「生成 id」与「提交」之间卡住），做的时候要另想取证办法。
4. **批 N 十九级 §七 第 1–20 条原样沿用**（没有重抄；第 21 条「推送前的全量门」由本批的全量门了掉）。
