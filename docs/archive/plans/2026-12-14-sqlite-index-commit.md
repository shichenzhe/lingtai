# 第八批：SQLite 形态的磁盘索引提交不再逐文件 fsync 实施记录

> **给执行的 Agent：** 本文件是**实施后补记**——先做一次端到端原型量真实收益，再立项、定设计裁定（账本 §十六），按「缓存目录 → 回归锁 → 两路独立审查 → 修复回合 → 取证与文档」推进。每一处事实断言开工前都回过码（账本的「开工前核实」表）；其中两处是审查后才发现核错了的，也记在那张表里。

**目标：** SQLite 形态每写一条记忆（或一段会话）约 125 毫秒，PG 形态约 5 毫秒。原因是两个落盘 tantivy 索引每次提交都逐文件刷盘，而它们只是底账的缓存、每次启动全量重建。把刷盘省掉，写入回到几毫秒到十几毫秒，检索行为不变。

**架构：** 不改 crate 拓扑、不改 store 契约、不改提交节律。lingtai-search 新增 `cache_directory.rs` 里的 `CacheDirectory`——一个 tantivy `Directory`，读、删、锁、监听委托给 `MmapDirectory`，写保持它的语义（WORM、临时文件 + rename、属主读写权限），只是不做磁盘同步；`Indexer::create` 与 `TranscriptIndexer::create` 两处接线改走它。断电残缺的目录由既有的启动自愈兜住（打不开 → 清目录重试；打开成功 → 重建开头的 `delete_all_documents` 让旧段让位）。

**技术栈：** Rust（edition 2024），tantivy 0.24.2（`Directory` trait、`ManagedDirectory`、`MmapDirectory`）。

**账本：** `docs/specs/2026-12-12-code-audit-fixes.md` §十六

## 全局约束

- 工作目录：工作树 `/private/tmp/lt-fix8-wt`，分支 `fix-sqlite-index-commit`，基线 `d12f35ff`（第七批分支尖端；合并顺序第七批 → 第八批）。构建缓存 `/private/tmp/lt-fix8-target`（debug 与 release 各自的子目录，同一个检出）。**「改前」的对照二进制是第七批的改后 release（`/tmp/lt-fix7/bin/lingtai-after-rel`）**——本批目录下也有一个叫 `lingtai-after-rel` 的二进制，那是本批首笔代码编出来的；收口复测时拿错过一次，靠行为探针（写出的 `meta.json` 权限与每条加写耗时）发现。二进制换了先跑行为探针。
- 只动两个派生索引目录；底账的持久性（SQLite WAL 加缺省 `synchronous`）不动。
- 不加配置开关；不改提交节律；WORM、错误变体、原子替换这些与上游对齐的语义不省。
- 这是功能上不可观测的优化：`CacheDirectory` 的单元用例按 TDD 先红；断电残缺的用例定位为回归锁（新旧代码都过）；行为门是基准、端到端读数、真进程恢复检查与内置评测对平。
- 结构性 git 事实用原始命令；日志落 `/tmp`；机器与另一个会话（以及用户自己的其它工作）共用，全量门先排队。
- 提交信息中文，末行 `Refs: docs/specs/2026-12-12-code-audit-fixes.md`，不加署名尾注，不改写历史（说明里的错处在后续提交与账本更正）。**只提交到分支，合并等用户发话，不推送。**

提交序列（分支上自旧到新）：

| 提交 | 内容 |
|---|---|
| `475d44e6` | `perf(search): SQLite 形态的磁盘索引改走不做磁盘同步的缓存目录——每次提交不再逐文件 fsync`：`cache_directory.rs`（`CacheDirectory` 与 7 条单元用例）、`index.rs` 两处接线、`lib.rs` 模块声明 |
| `0f91c667` | `test(memory): 断电后索引目录残缺的回归用例（记忆索引 + 段索引）`：首稿（「段文件截断」臂走错了自愈路径，见下） |
| `231e0abc` | `fix(search): 缓存目录的审查修复——撞名换号重试、保持属主读写权限，并补接线锁用例` |
| `24a139d7` | `test(memory): 断电残缺回归用例覆盖四条自愈路径并移出门面文件——哨兵钉住实际走的路径` |
| 文档一笔 | `docs:` 两语板块联动 + testing §2.8 + 账本 §十六 + 本实施记录（分支自旧到新的最后一笔） |

---

### Task 1: 端到端原型与归因（不提交）

**Files:** 无（临时脚本与取样在 `/tmp/lt-fix8/`）

- [x] `sample` 1 毫秒取样：改前加写期间 `__fcntl`（`F_FULLFSYNC`）约 1.7 万个样本，来自 tantivy 的 `atomic_write` 与段文件收尾；SQLite 自己的 `fsync` 十几个
- [x] 进程内三臂微基准（debug）：每次提交 mmap 71–72 毫秒对 no-sync 9–10 毫秒
- [x] 真进程端到端原型（release、顺序 `POST /api/memories`）：每条 p50 改前 124–324 毫秒（随机器负载起伏）对原型 8–15 毫秒

### Task 2: `CacheDirectory` 与接线（`475d44e6`）

**Files:** `crates/lingtai-search/src/cache_directory.rs`（新建）、`src/index.rs`、`src/lib.rs`

- [x] 先红：7 条单元用例里 6 条以 `not yet implemented` 红（锁委托那条在骨架上就绿）
- [x] `CacheDirectory`：`get_file_handle` / `delete` / `exists` / `atomic_read` / `acquire_lock` / `watch` 委托 `MmapDirectory`；`open_write` 自建 WORM 写入端、收尾只 flush；`atomic_write` = 临时文件 + rename；`sync_directory` 空操作
- [x] `open_or_create`：`Index::exists` → `Index::open`，否则 `Index::create`（与原 `create_in_dir` / `open_in_dir` 的取舍等价）
- [x] `Indexer::create` 与 `TranscriptIndexer::create` 改走它

### Task 3: 断电残缺回归锁（`0f91c667` → 审查后重做为 `24a139d7`）

**Files:** `crates/lingtai-memory/tests/hybrid.rs`（最终位置）

- [x] 首稿：记忆索引（`facade.rs`）与段索引（`hybrid.rs`）各一条，两种形态
- [x] 审查修复：十种残缺形态探针（`/tmp/lt-fix8/zz_crash_probe.rs`）定出各形态实际走的路径；用例改成一条、四形态 × 两索引，哨兵文件钉路径；记忆索引那条从 `facade.rs` 移出（该文件离 2000 行上限只剩 12 行）

### Task 4: 两路独立审查与修复回合（`231e0abc`、`24a139d7`）

- [x] 甲（正确性与崩溃一致性）：无阻断；1 重要（回归用例走错路径）+ 4 建议 + 2 信息
- [x] 乙（用例、规约与文档涟漪）：3 重要（同一条走错路径 + 真进程脚本同病；三处断言不属实；`facade.rs` 越过 2000 行）+ 若干建议
- [x] 修复：撞名换号重试、0600、接线锁、注释措辞与引用写法、「只有残留临时文件」形态、撞名用例的前提断言、其它 IO 错误分支
- [x] 修正版真进程检查 `restart_check2.py`（元数据完好、放哨兵、报每步实际路径）在改前与终版两个二进制上重跑

### Task 5: 取证与文档（文档一笔）

**Files:** `docs/architecture{,.zh-CN}.md`、`docs/deployment{,.zh-CN}.md`、`docs/testing{,.zh-CN}.md`、`scripts/test-all.sh`（注释）、账本 §十六、`docs/specs/README.md`、本文件

- [x] architecture：§2.2 文件树、§2.4 一条（缓存语义、十三次同步的构成、自愈、收益）、§9.2 备份集外、§10 已知边界一组
- [x] deployment：§4.2 恢复不必带索引目录、§6 第 5 条补注
- [x] testing：§2.8 读数小节（端到端、微基准、取样、标准仪器、十形态表、回归锁、变异）、§3.3 测试族、§3.1 全量标准校准、§5.3 陷阱条目补注
- [x] 账本 §十六；§九与§十里两条已过期的待办条目改状态；头部指针与在飞账本索引行

### Task 6: 收口

- [x] 全量门（分支尖端 `24a139d7`）：ALL PASS，2440 / 0 / 103，3557 秒——第一段里约五十分钟是机器被别的进程占满造成的停顿，用例自身的运行时间合计 233 秒；修复回合之前同一分支的第一遍是 601 秒、2437 / 103
- [x] 变异核验 22 个：17 杀、1 靠失败加超时暴露、4 存活（预期等价 1、空操作对照 1、证明哨兵断言起作用的双重变异 1、噪声级 1）
- [x] 文档核对（两语数字、锚点、相对链接，与第七批收口时的读数比：97 → 97、锚点 62 → 64、链接 339 → 345，失配数都不变）
- [x] 停在合并确认点：合并与推送等用户发话
- [x] 合入本地 main（2026-12-14，用户发话「合并」；未推送）：合并提交 `088153ef`（`--no-ff`；父 `bc87d52d` 与 `f8ee0ec9`），合并点全量门 ALL PASS 2440 / 0 / 103，541 秒
