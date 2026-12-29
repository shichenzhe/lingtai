# 批 N 十九级：向量带内容哈希——掉队的向量可查可补、重嵌落库时比对内容（vector-content-hash）

> 状态：已合入本地 main、未推送（2026-12-23 快进合并，合并点 `347f5b90`——没有合并提交；代码尖端 `89dc404d`，全量门与 accept-m3 读自 `537d5fc6`〔其后只有复审尾项波次与文档，合并后没有重跑任何测试〕；分支 `vector-content-hash`，基线 main `51b8e08f`）
> 主题：记忆向量现在是无条件覆盖写，向量行不记得自己是给哪份内容算的——(a) 嵌入失败后那一行的向量停在旧内容上，库里没有任何标记，回填只补缺行、修不了它（批 N 十六级规格 §七-3）；(b) 两次内容写挤在同一次嵌入的时长里，先写者的结果可能后落，向量停在先写者的内容上（同规格 §七-8）。本批让向量行带上内容哈希：重嵌落库时比对内容、不符不写（关 b）；回填按哈希找出掉队的行重算（关 a）。

## 一、事实（落笔前逐一核过；行号取自基线 main `51b8e08f`）

1. **现行写法**：`crates/lingtai-search/src/engine.rs:694–718` `SearchEngine::embed_memory`——embedder 缺席空转；静默读一行（`get_memory_quiet`）→ `embed_text`（`:631–636`：标题 trim 后非空则 `"{title}\n\n{body}"`，否则只有 body）→ 调 embedder → `self.store.vectors().upsert_vector(id, vec.len(), &vec)`（`:713–716`）。读行与落库之间隔着一次嵌入调用，没有任何比对；`embed_text` 的形态不许动（`:645–646`：改它使全库存量向量失效）。
2. **存储契约**：`crates/lingtai-store/src/backend/trait_def.rs:555–556` `async fn upsert_vector(&self, memory_id: &str, dim: usize, vec: &[f32]) -> anyhow::Result<()>`；契约零缺省实现（`:660–661`），实现者是两个真体（`sqlite/backend_bridge.rs:770`、`pg/backend_bridge.rs:527`）与三个测试包装（`crates/lingtai-graph/tests/graph_hits.rs`、`crates/lingtai-mcp/tests/direct.rs`、`crates/lingtai-memory/tests/hybrid.rs`）。测试里直接调 `.upsert_vector(` 种向量的地方 117 处（`git grep` 计数）——它们写的向量与所在行的内容无关。
3. **两个后端的向量表**：SQLite 是 sqlite-vec 0.1.9 的 vec0 虚表 `mem_vec(memory_id TEXT PRIMARY KEY, embedding float[dims] distance_metric=cosine)`（`sqlite/migrations.rs:764–782`），写入是连接锁内「UPDATE 不中再 INSERT」（`sqlite/retrieval.rs:10–46`）；PG 是普通表 `memory_vectors(memory_id TEXT PRIMARY KEY REFERENCES memories(id), dim BIGINT NOT NULL, embedding vector(dims) NOT NULL)`（`pg/migrations.rs:62–70`），写入是单句 `INSERT … ON CONFLICT DO UPDATE`（`pg/retrieval.rs:9–38`）。`memories.title` 可空、`body` 非空（两后端建表同形）。
4. **vec0 加不了列**：sqlite-vec 0.1.9 支持 `+列 类型` 辅助列，但影子表只在建表时建、模块源码里没有任何 ALTER 处理——给现役 `mem_vec` 加列只能 DROP 重建（摸底子代理读 `sqlite-vec.c` 的结论；SQLite 核心是否允许对 vec0 虚表 ALTER 未从源码核实，标「推断」）。本批不走这条路。
5. **迁移规则**（仓库自己的裁定「未发版迁移截断」）：两后端独立计版本、同语义步骤 PG 高一号——SQLite `SQLITE_SCHEMA_VERSION = 30`（`sqlite/mod.rs:42`）、PG `PG_SCHEMA_VERSION = 31`（`pg/mod.rs:95`）；`0 < version < 当前` 的库 connect 即被最低版本拒绝门拦下、不自动迁移（`sqlite/migrations.rs:820–827`、`pg/migrations.rs:748–755`），只有新库（折叠全序列 / 单步基线）与现役库（结构自愈）两态可达。版本号钉在 `dual_tests/migrations.rs:1603` `schema_versions_pinned`；结构自愈另有一张表名单钉数（`sqlite/tests/schema_status.rs:116–127`，18 张）。升版本的先例是置顶列那批：自愈探针 + 升级须知里的手工配方（`docs/deployment.zh-CN.md:144`）。
6. **向量行的删除点只有 purge**：`DELETE FROM memories` 的唯一来源是 `purge_user_data`；清单内的表显式按序删，「未列管的连带表靠 FK CASCADE 自动清」（`purge_ir.rs:8–10`、`:58–60`）；SQLite 连接恒 `foreign_keys=ON`（`sqlite/mod.rs:155`）。导出不含向量，快照是整库文件 / `pg_dump`。
7. **回填**：`backfill_embeddings(batch)`（`engine/engine_backfill.rs:53–109`）= 记忆缺行（`memories_without_vector(i64::MAX)`）+ 段缺行；`reembed_step`（`:118–175`）是换模型用的强制重嵌（游标分步）。调用方三处：REST `POST /api/admin/embed-backfill`（`crates/lingtai-server/src/api/admin.rs:39–79`，四个计数原样透出）、调度器（`backfill_sched.rs:69`，每 `search.backfill_secs` ≥ 60 秒一轮，「单轮不设上限，缺行全补」）、CLI `lingtai embed`（全部经 REST）。`BackfillReport` 四个字段（`engine.rs:73–83`）被 REST、调度器、CLI 文案与一批测试逐字段读取。
8. **既有口径**：「幂等（已有向量行不动）」写在小注（`engine_backfill.rs:47–52`）与文档里（`docs/configuration.md:355`「Missing rows only — a vector that already exists is never recomputed」、`docs/api.md:53`），并有矩阵用例断言「缺行回填不重嵌已有向量」。
9. **段向量已有同款先例**：`transcript_upsert_vec_live` 只对在场的活段行写——PG 单句 `INSERT … SELECT … WHERE EXISTS … ON CONFLICT`（`pg/retrieval.rs:392–419`），SQLite 连接锁内先查后写（`sqlite/retrieval.rs:398` 起）。
10. **`sha2` 已是 `lingtai-store` 的依赖**（workspace `sha2 = "0.10"`；store 里现用于 `token_hash`，`backend/kinds.rs:49–50`）。
11. **`lingtai doctor` 只是连通性自检**（`check_rest` 与 `check_mcp` 两项，`crates/lingtai-cli/src/cli/commands/doctor.rs`），没有向量相关的检查面。
12. **文档落点**：`docs/architecture.zh-CN.md:1550` / `docs/architecture.md:1634` 已知边界两条（嵌入失败只 warn、回填修不了；内容写后的向量只是尽力收敛）；版本表末行 v30 / v31、自愈清单（`architecture.md:713`、`:719–739`；`architecture.zh-CN.md:639`、`:659`）；`docs/deployment*.md` 的「当前 schema 版本」行与升级须知段；`docs/api*.md:53`（回填端点）、`:69`（save 行）；`docs/configuration*.md:355`。

## 二、设计

1. **内容哈希**：`lingtai_store::content_hash(title: Option<&str>, body: &str) -> String` = sha256 的 hex，输入是 `title` 的 UTF-8 字节（`None` 当空串）+ `b"\n\n"` + `body` 的 UTF-8 字节。哈希的是库里那一行 title / body **原样**，不是 `embed_text` 的成品文本——嵌入文本形态的规则留在检索域不动（事实 1）。PG 侧用核心函数镜像同一个算式：`encode(sha256(convert_to(coalesce(m.title,'') || chr(10) || chr(10) || m.body, 'UTF8')), 'hex')`（不需要扩展；两边逐字节一致由矩阵用例的 PG 臂实证）。
2. **存储**：SQLite 新表 `mem_vec_hash(memory_id TEXT PRIMARY KEY REFERENCES memories(id) ON DELETE CASCADE, content_hash TEXT NOT NULL)`——与 `mem_vec` 的向量行一一对应、单独成表（事实 4）；带 FK CASCADE，purge 不必改（事实 6）。PG 给 `memory_vectors` 加可空列 `content_hash TEXT`。**没有哈希的向量行 = 来历不明**（存量行、直接种向量的测试行）——回填不动它们。
3. **迁移**：SQLite v31（建表）、PG v32（加列），各带结构自愈探针（缺表补建 / 缺列补列）。停在过去版本的库照既有规则被拒开，升级须知给手工配方（DDL + 记账），与置顶列那批同款。存量向量行不带哈希、不回填——升级后的行为对它们不变；跑一次 `lingtai embed --force` 全库就都带上哈希。
4. **契约（lingtai-store，零缺省实现）**：
   - 新增 `async fn upsert_vector_if_content(&self, memory_id: &str, dim: usize, vec: &[f32], title: Option<&str>, body: &str) -> anyhow::Result<bool>`——`title` / `body` 是「这份向量据以计算的那一行内容」。该行**此刻**的 title / body 与之逐字相同才写向量、记下 `content_hash`、返回 `true`；行已不在或内容已变 → 一个字节都不写、返回 `false`。维度守卫照旧。
   - 新增 `async fn stale_vector_ids(&self, limit: usize) -> anyhow::Result<Vec<String>>`——带哈希的向量行里，哈希与该行当前内容不符的 memory_id（id 升序，至多 `limit` 条）。
   - 既有 `upsert_vector`（无条件覆盖）保留，签名不变（117 处测试直调不动）；语义补一条：它写出的向量来历不明，所以顺手清掉该行的哈希（SQLite 删哈希行、PG 置 NULL）。
5. **两个后端的落库实现**：PG 单句——`INSERT … SELECT … WHERE EXISTS (SELECT 1 FROM memories m WHERE m.id = $1 AND m.title IS NOT DISTINCT FROM $5::text AND m.body = $6) ON CONFLICT (memory_id) DO UPDATE SET …`，`rows_affected > 0` 即写入（事实 9 的房式）；SQLite 在连接锁内一个事务里「读该行 title / body → 逐字比对 → 写 `mem_vec` → 写 `mem_vec_hash`」。掉队扫描：PG 一句 SQL（哈希在库内算，正文不出库；`limit` 钳到 `i64::MAX`——Ruling R-19-10）；SQLite 按 id 游标分块取行（每块 512 行，只在取一块时持连接锁），在 Rust 里逐行重算哈希比对，取满 `limit` 即停（Ruling R-19-9——整轮持锁会让别的库操作等完整轮扫描，读数在 §六）。
6. **检索域接线**：`embed_memory` 改调 `upsert_vector_if_content(…, m.title.as_deref(), &m.body)`；返回 `false` 时打一条 `debug`（行已不在，或读后内容变了——后写者自己的重嵌会覆盖它；后写者的重嵌也失败的话，下次回填按哈希找回来），对调用方仍是 `Ok(())`——`WriteHooks::embed_memory` 的签名与「失败只告警」的语义都不变。检索域内部另有带布尔的 `embed_memory_written`，回填按它计数——条件写被跳过的那一次不记进 `embedded`（整分支终审 Minor 2）。
7. **回填**：`backfill_embeddings` 在记忆缺行之后多一段——取 `stale_vector_ids(i64::MAX as usize)`，逐条重嵌；向量行确实写进去了才计入 `embedded`、失败计入 `errors`（REST wire、CLI 文案、调度器日志的字段都不变，不新增计数键），失败打 warn「stays stale until next backfill」。没有掉队行时零嵌入调用；每轮多付一次带哈希向量行的哈希扫描（不调模型）。调度器照旧每轮调它——掉队的向量在端点恢复后的下一轮自动收敛，`lingtai embed`（不带 `--force`）跑一次也收敛。`--force`（`reembed_step`）同口径：经 `embed_memory_written` 落库比对内容（自此全库带上哈希），写了才计入 `embedded`——重嵌期间行被改写的那一次不计，留给后写者自己的重嵌或下一轮回填（行不带哈希时回填管不到，要再跑一次 `--force`）。
8. **文档**：architecture 两语（已知边界两条、向量存储段、版本表 v31 / v32 行、自愈清单）、deployment 两语（当前版本行、升级须知）、api 两语（回填端点与 save 行里「回填只补缺行」的说法、「版本与回滚」条、设置页换模型段）、configuration 两语（`search.backfill_secs` 的「只补缺行」）、milestones 两语；回滚的告警句里「`lingtai embed --force`」改成「`lingtai embed`」（批 N 十六级自己写的那一句——不带 `--force` 现在就能修）。三处存量告警句「vector stale until next backfill」自此对带哈希的行成立，不动（措辞是否再改仍由仓库主人裁，批 N 十六级规格 §七-7）。

## 三、边界

- **存量向量不带哈希**：升级前写入的向量行一律按「来历不明」处理，回填不动——否则升级后第一次回填会把全库自动重算一遍。升级前就掉队的行要清，仍用 `lingtai embed --force`。
- **哈希防的是「内容变了向量没跟上」，不防碰撞**：sha256；万一碰撞，后果只是回到今天的行为。
- **哈希的输入是「标题 + 空行 + 正文」的拼接，分隔符不转义**（Ruling R-19-7）：不同的 (title, body) 对可能拼出同一串字节（`("a\n\nb", "c")` 与 `("a", "b\n\nc")`）。拼接相同的两对内容，嵌入文本要么相同、要么只差标题里的前导空白（嵌入文本只在标题 trim 后非空时才带上标题）——掉队扫描漏掉的那种改动对向量没有实义；落库比对逐字比 title / body、不比哈希，不受影响。发版之后算式冻结（改它要全库重记哈希）——发版前想换成带长度前缀的无歧义写法还来得及（Ruling R-19-14：本批不改，留给仓库主人裁）。
- **PG 的「逐字相同」= 字节相同，前提是库的缺省 collation 是确定性的**（缺省如此）：库若建成 nondeterministic collation（如 `und-u-ks-level1`），大小写或重音不同的内容也判「没变」——条件写放行、哈希却按字节算。不在支持范围，记为前提（Ruling R-19-10）。
- **PG 的条件写按单条语句的快照判定**：快照之后、写入之前落下的内容写仍可能被先写者的向量盖回（窗口 = 这一条语句自己的执行时长，还要后写者的一整次嵌入往返落在里面）；那份向量带的是旧内容的哈希，下一轮掉队扫描就重算，不会留下「带新哈希的旧向量」。SQLite 没有这段窗口（连接锁内一个事务）。SQLite 的掉队扫描每块一个快照：块之间被改写的行，漏判或重判都无害（落库另有条件写守着）。
- **只管记忆向量**：段向量已有「只写在场行」的守卫，段内容按段 id 不可变，不并入。
- **不动的面**：`embed_text`、`get_all_vectors` / `knn`（检索读面）、REST wire 与 CLI 文案键、`lingtai doctor`、`reembed_step` 的游标协议。
- 没有配置键，没有新事件种类。

## 四、验收口径（读数在 §六；分级见 `docs/testing.md` §3.7）

- **TDD**：每条新用例修前红、修后绿。行为面的用例——
  - 落库比对（双后端矩阵）：内容没变 → 写入且带哈希；读后 title 变了 / body 变了 / 行没了 → 不写、返回 `false`、原向量不动。
  - 内容写交错（双后端矩阵，扣住嵌入端点）：回填发起的先写者重嵌被扣住期间完成第二次内容写，放行后向量仍是后写者内容的，回填与 `--force`（`reembed_step`）也不把输掉的这一次记成已嵌入（Ruling R-19-12 / R-19-17：两件断言并进同一轮扣住，不另加一条慢用例）。
  - 掉队回填（双后端矩阵）：带哈希的行在嵌入失败后内容变了 → 回填重算、第二轮零嵌入调用；没哈希的行同样情形 → 回填不碰。
  - 两侧哈希算式一致（PG 臂）：标题带制表符 / 换行 / 中文 / 引号 / 反斜杠、标题为空或 NULL、正文带 emoji 的行，带哈希写入后不被判为掉队。
  - 无条件写清哈希、purge 连带清哈希行、缺表 / 缺列自愈、版本号 31 / 32、结构表 19 张。
- **门**：store 契约 + 迁移改动——全量门在分支尖端跑一遍；存储后端变了——accept-m3 跑一遍；浏览器级、真模型行为门不跑（不动 `static/`、prompt 与检索可见性）。
- **变异核验**（条件更新 / 时序类断言，必跑）：两个后端各去掉落库比对（矩阵的 PG 臂用只动 PG 侧的变异证）、掉队扫描不比对、把没哈希的行当成掉队、无条件写不清哈希、PG 哈希算式走样、行不在时照写。修复波次后另加：分块扫描三条（游标差一、只扫第一块、limit 截断）、PG NULL 标题比对、PG 记哈希取错输入、`limit` 钳、回填计数两条，定向复审后加 `--force` 计数与自愈清哈希两条——清单与读数在 §六。
- **审查**：整分支终审（opus）——动的是 store 契约、迁移与并发下的落库判定。

## 五、对标（原句经 curl 取页核对，2026-12-23）

- **带前置条件的写入**——DynamoDB 的条件表达式：「If the condition expression evaluates to true, the operation succeeds; otherwise, it fails.」（docs.aws.amazon.com，DynamoDB condition expression CLI example 页）。本仓的落库口同构：前置条件是「该行此刻的内容仍是这份向量据以计算的那份」，不成立就不写。差别：DynamoDB 把失败报给调用方，这里静默跳过——后写者自己的重嵌才是正解，先写者迟到的结果本来就该丢。
- **靠「记下来的值对当前的值」判断行有没有变**——dbt snapshots：「Snapshot "strategies" define how dbt knows if a row has changed… Check — Compares a list of columns between their current and historical values to determine if a row has changed.」（docs.getdbt.com/docs/build/snapshots）。本仓记的是内容哈希而不是整份值：向量行只需要回答「我这份是不是给当前内容算的」，一个哈希够用，也不必把正文再存一遍。
- HTTP 的 validator / precondition（RFC 9110 §8.8：「Resource metadata is referred to as a "validator" if it can be used within a precondition … to make a conditional request」）是同一思路在协议层的形态，只作类比。
- 向量库与编排框架（LangChain 的 indexing API、LlamaIndex 的 docstore）没有取到可核对的一手原句——取到的页面里没有预期的那几句，不引用。

## 六、门与审查链

**收口于分支尖端 `f9476be4`（代码尖端 `89dc404d`——生产代码与测试自它起不变；2026-12-23）。动了 store 契约与迁移——全量门与 accept-m3 各跑一遍，被测尖端是 `537d5fc6`（修复波次最后一笔，当时的分支尖端；不是为合并跑的）；其后只有复审尾项波次（第 2 / 3 条）。浏览器级、真模型行为门没有跑。**

1. **提交链**（基线 `51b8e08f` 之后 16 笔，单线、没有合并提交）：规格 `e5cd3360`、实施计划 `82e35dc7`、Task 1 `b25691ee`、Task 2 `7845e470`、Task 3 `5620b15e`、两笔格式（`8a02be3f` / `310b1456`）、审查前补强 `4475b2d9`、文档随动 `41be6e37`；整分支终审之后的修复波次五笔——`af70b2ee`（store：掉队扫描按 id 游标分块取行、`mem_vec` 缺表自愈连带清哈希行、无条件写的两步进一个事务、PG `limit` 钳、PG 配方锁挪到独立新库、契约小注）、`45f714bc`（检索域：`embed_memory_written` 与回填计数、交错用例、代码里的旧说法）、`f2cade27`（文档十一份）、`e94ba6f4`（矩阵用例预期按 id 排序）、`537d5fc6`（交错用例改成两个请求一起被扣住）；定向复审之后的尾项两笔——`89dc404d`（`--force` 重嵌按「是否写入」计数、回填与 `--force` 被跳过时各留一条 debug、契约小注补 collation 前提、两处测试 rustdoc 收到 3 行、交错用例加第三条被扣住的请求）、`f9476be4`（architecture 两语与规格随动）。
2. **TDD**（读数 `/tmp/lt-n19-ctrl/t1-*.raw`；红与绿都取自提交前的工作树）：
   - Task 1–2（三份红绿的起跑头都是 HEAD `82e35dc7`〔只有规格与计划〕，红时未提交 16 个文件、绿时 20 个）：`schema_versions_pinned` 红「sqlite v31 = mem_vec_hash 建表（向量内容哈希；v30 = memories.pinned 加列）」→ 绿「1 passed / 0 failed（0.00 秒）」；五条新用例红（`pg_self_heals_dropped_content_hash` / `stale_scan_lists_only_hashed_rows_whose_content_moved_across_backends` / `vector_if_content_write_guards_on_the_current_row_across_backends` / `open_self_heals_dropped_mem_vec_hash` / `purge_cascades_vector_hash_rows`，「2 passed / 5 failed（0.45 秒）」）→ 绿「7 passed / 0 failed（0.60 秒）」；结构表钉数 `open_v25_stamped_empty_db_heals_to_working_shape` 红「自愈应补齐全部结构表」→ 绿「10 passed / 0 failed（0.08 秒）」。
   - Task 3（HEAD `7845e470`，红时未提交 1 个文件、绿时 9 个）：`a_late_reembed_does_not_overwrite_the_newer_contents_vector` 红「[sqlite] 迟到的重嵌不覆盖后写者内容的向量」、`backfill_refreshes_stale_vectors_and_leaves_unhashed_ones` 红「[sqlite] 缺行一条 + 掉队一条（实得 embedded 1 / errors 0）」→ 绿「2 passed / 0 failed（7.46 秒）」。
   - 审查前补强（`4475b2d9`，HEAD `5620b15e`、未提交 4 个文件）：两份升级配方各配一条配方锁用例，掉队扫描矩阵用例补三个面（标题为 NULL 的带哈希行、`limit` 截断、无条件写之后内容再变也不算掉队）——补的是已有行为的断言，没有修前红；定向「6 passed / 0 failed（0.87 秒）」。
   - 复审尾项（`89dc404d`，HEAD `537d5fc6`，红时未提交 1 个文件、绿时 5 个）：交错用例加第三条被扣住的请求（`--force` 重嵌那一次）——红「[sqlite] --force 一步里输掉的那一次不计入 embedded / errors（实得 embedded 1 / errors 0）」→ 绿「2 passed / 0 failed（7.87 秒）」。同一笔里的三条 debug 日志与注释改动不打用例面，由 fmt / clippy 与整 crate 读数覆盖。
   - 每一波之后 `cargo fmt --all -- --check` 与 `cargo clippy --workspace --all-targets -- -D warnings` 都 rc=0（`lint-t12/`、`lint-t3/`、`lint-t5/`、`lint-wave/`、`lint-tail/`）。
3. **受影响 crate 的全部测试目标**（带上两路 PG 测试库与 LDAP 地址；读数 `crates-*.raw`，都 rc=0）：
   - `cargo test -p lingtai-store --all-targets`：Task 1–2 落盘后在 `82e35dc7`（未提交 20 个文件）3 个测试目标、339 passed；补强后在 `5620b15e`（未提交 4 个）3 / 341。
   - `cargo test -p lingtai-search -p lingtai-memory --all-targets`：在 `7845e470`（未提交 9 个）11 / 245。
   - `cargo test -p lingtai-server -p lingtai-cli -p lingtai-graph -p lingtai-mcp -p lingtai-dream --all-targets`：在 `41be6e37`（status=[0]）83 / 1764。
   - 修复波次落盘之后（已提交到 `41be6e37`，未提交 27 个文件）`cargo test -p lingtai-store -p lingtai-search -p lingtai-memory -p lingtai-cli --all-targets`：22 / 1113。之后 lingtai-server 与 graph / mcp / dream 没有按 crate 重跑（修复波次在 server 里只动了小注、后三个没有动）——由全量门在 `537d5fc6` 上补齐（第 6 条）。
   - 复审尾项落盘之后（已提交到 `537d5fc6`，未提交 8 个文件）`cargo test -p lingtai-store -p lingtai-search -p lingtai-memory -p lingtai-server -p lingtai-cli --all-targets`：78 / 1866（`crates-tail.raw`）——尾项波次动到的五个 crate 全在里面；graph / mcp / dream 没有动。
4. **修复波次与尾项的红绿**（每项先红后绿；读数 `t1-w-*.raw` 的起跑头都是 HEAD `41be6e37`，`t1-tail-*.raw` 是 `537d5fc6`）：
   - `mem_vec` 缺表自愈连带清哈希行：`open_self_heals_dropped_mem_vec` 红「向量表整体重建 = 全库向量都没了：哈希行一并清掉」（left 1 / right 0）→ 绿「2 passed / 0 failed（0.04 秒）」。
   - 分块扫描：新用例 `stale_scan_pages_across_chunk_boundaries` 在旧实现上也过，红只能是编译红（E0425——常量 `STALE_SCAN_CHUNK` 还不存在；修法第一版把常量落进了 `impl` 块，又红了一次编译，随后挪到模块级）→ 绿「4 passed / 0 failed（0.46 秒）」。判别力由变异 M20–M22 证。
   - PG `limit` 钳：PG 臂红「LIMIT must not be negative」→ 绿「12 passed / 0 failed（0.64 秒）」；同一笔落下的无条件写进事务、`migrate_v31` rustdoc 与契约小注由 fmt / clippy 与整目标读数覆盖。
   - 回填按「向量行确实写入」计数：交错用例红「[sqlite] 输掉的那一次重算不计入 embedded / errors（实得 embedded 1 / errors 0）」→ 绿「2 passed / 0 failed（7.57 秒）」。
   - `--force` 重嵌同口径（复审 Minor 2）：见第 2 条的尾项一项；判别力由变异 M30 证。
5. **变异核验**（在批次工作树里做；被测树 `f9476be4`——代码同代码尖端 `89dc404d`，清单 31 条；预期表起跑前落盘 `mut/plan-f9476be4.md`，判决 `mut/verdict-f9476be4.md`，原始输出 `mut/f9476be4-M*.raw`）：31 条全部 killed，杀点逐条从原始输出重新解析、与预期表相符——

   | 编号 | 变异 | 杀点（用例 @ 位置「断言消息」） |
   |---|---|---|
   | M1 | SQLite 条件写去掉内容比对 | `vector_if_content_write_guards_on_the_current_row` [sqlite] @ `lingtai-store/src/dual_tests/vector_hash.rs:70:9`「[sqlite] 读后标题变了：不写」 |
   | M2 | PG 条件写去掉内容比对 | `vector_if_content_write_guards_on_the_current_row` [pg] @ `lingtai-store/src/dual_tests/vector_hash.rs:70:9`「[pg] 读后标题变了：不写」 |
   | M3 | SQLite 掉队扫描不比对哈希 | `stale_scan_lists_only_hashed_rows_whose_content_moved` [sqlite] @ `lingtai-store/src/dual_tests/vector_hash.rs:197:9`「[sqlite] 只有带哈希且内容变了的行（id 升序）」 |
   | M4 | PG 掉队扫描不比对哈希 | `stale_scan_lists_only_hashed_rows_whose_content_moved` [pg] @ `lingtai-store/src/dual_tests/vector_hash.rs:197:9`「[pg] 只有带哈希且内容变了的行（id 升序）」 |
   | M5 | SQLite 掉队扫描把没有哈希的行当成掉队 | `stale_scan_lists_only_hashed_rows_whose_content_moved` [sqlite] @ `lingtai-store/src/dual_tests/vector_hash.rs:197:9`「[sqlite] 只有带哈希且内容变了的行（id 升序）」 |
   | M6 | PG 掉队扫描把没有哈希的行当成掉队 | `stale_scan_lists_only_hashed_rows_whose_content_moved` [pg] @ `lingtai-store/src/dual_tests/vector_hash.rs:197:9`「[pg] 只有带哈希且内容变了的行（id 升序）」 |
   | M7 | SQLite 无条件写不清哈希 | `stale_scan_lists_only_hashed_rows_whose_content_moved` [sqlite] @ `lingtai-store/src/dual_tests/vector_hash.rs:232:9`「[sqlite] 无条件写过的那一行来历不明、内容再变也不算掉队；没重算的那一行掉队的还在」 |
   | M8 | PG 无条件写不清哈希 | `stale_scan_lists_only_hashed_rows_whose_content_moved` [pg] @ `lingtai-store/src/dual_tests/vector_hash.rs:232:9`「[pg] 无条件写过的那一行来历不明、内容再变也不算掉队；没重算的那一行掉队的还在」 |
   | M9 | PG 哈希算式走样：分隔符只剩一个换行 | `content_hash_agrees_between_rust_and_the_pg_sql_mirror` [pg] @ `lingtai-store/src/dual_tests/vector_hash.rs:272:13`「[pg] Some("带\t制表符") / "正文\t带\t制表符"：带哈希的写入不该被判掉队」 |
   | M10 | PG 哈希算式走样：NULL 标题不当空串（去掉 coalesce） | `stale_scan_lists_only_hashed_rows_whose_content_moved` [pg] @ `lingtai-store/src/dual_tests/vector_hash.rs:197:9`「[pg] 只有带哈希且内容变了的行（id 升序）」 |
   | M11 | PG 哈希算式走样：没有分隔符 | `content_hash_agrees_between_rust_and_the_pg_sql_mirror` [pg] @ `lingtai-store/src/dual_tests/vector_hash.rs:272:13`「[pg] Some("带\t制表符") / "正文\t带\t制表符"：带哈希的写入不该被判掉队」 |
   | M12 | SQLite 行已不在时照写 | `vector_if_content_write_guards_on_the_current_row` @ `lingtai-store/src/dual_tests/vector_hash.rs:106:18`「record vector content hash … 0: FOREIGN KEY constraint failed」 |
   | M13 | 重嵌落库退回无条件写 | `a_late_reembed_does_not_overwrite_the_newer_contents_vector` [sqlite] @ `lingtai-memory/tests/rollback_reembed.rs:738:9`「[sqlite] 夹具前提：内容已是第二版、向量还是第一版的——掉队」；`backfill_refreshes_stale_vectors_and_leaves_unhashed_ones` [sqlite] @ `lingtai-memory/tests/rollback_reembed.rs:883:9`「[sqlite] 缺行一条 + 掉队一条（实得 embedded 1 / errors 0）」 |
   | M14 | 重嵌落库拿错内容去比对（空标题、空正文） | `a_late_reembed_does_not_overwrite_the_newer_contents_vector` [sqlite] @ `lingtai-memory/tests/rollback_reembed.rs:729:9`「[sqlite] 夹具前提：向量是第一版内容的」；`backfill_refreshes_stale_vectors_and_leaves_unhashed_ones` [sqlite] @ `lingtai-memory/tests/rollback_reembed.rs:862:9`「[sqlite] 夹具前提：掉队行的向量停在改动前的内容上」 |
   | M15 | 重嵌落库拿嵌入文本去比对（不是库里那一行的内容） | `a_late_reembed_does_not_overwrite_the_newer_contents_vector` [sqlite] @ `lingtai-memory/tests/rollback_reembed.rs:729:9`「[sqlite] 夹具前提：向量是第一版内容的」；`backfill_refreshes_stale_vectors_and_leaves_unhashed_ones` [sqlite] @ `lingtai-memory/tests/rollback_reembed.rs:862:9`「[sqlite] 夹具前提：掉队行的向量停在改动前的内容上」 |
   | M16 | 回填去掉掉队重算那一段 | `a_late_reembed_does_not_overwrite_the_newer_contents_vector` [sqlite] @ `lingtai-memory/tests/rollback_reembed.rs:759:35`「[sqlite] 回填的重算在端点被扣住期间就返回了：Ok(BackfillReport { embedded: 0, errors: 1, segments_embedded: 0, segment_errors: 0 })」；`backfill_refreshes_stale_vectors_and_leaves_unhashed_ones` [sqlite] @ `lingtai-memory/tests/rollback_reembed.rs:883:9`「[sqlite] 缺行一条 + 掉队一条（实得 embedded 1 / errors 1）」 |
   | M17 | 回填把重算成功的掉队行记进 errors | `backfill_refreshes_stale_vectors_and_leaves_unhashed_ones` [sqlite] @ `lingtai-memory/tests/rollback_reembed.rs:883:9`「[sqlite] 缺行一条 + 掉队一条（实得 embedded 1 / errors 1）」 |
   | M18 | 重嵌落库被跳过时向上报错（不再静默） | `a_late_reembed_does_not_overwrite_the_newer_contents_vector` @ `lingtai-memory/tests/rollback_reembed.rs:787:14`「called `Result::unwrap()` on an `Err` value: embed memory: row gone or changed while embedding」 |
   | M19 | 回填的掉队扫描 limit 传 0 | `a_late_reembed_does_not_overwrite_the_newer_contents_vector` [sqlite] @ `lingtai-memory/tests/rollback_reembed.rs:759:35`「[sqlite] 回填的重算在端点被扣住期间就返回了：Ok(BackfillReport { embedded: 0, errors: 0, segments_embedded: 0, segment_errors: 0 })」；`backfill_refreshes_stale_vectors_and_leaves_unhashed_ones` [sqlite] @ `lingtai-memory/tests/rollback_reembed.rs:883:9`「[sqlite] 缺行一条 + 掉队一条（实得 embedded 1 / errors 0）」 |
   | M20 | SQLite 掉队扫描的游标差一（`>` 改 `>=`） | `stale_scan_pages_across_chunk_boundaries` @ `lingtai-store/src/sqlite/tests/vectors_scope.rs:1241:5`「块边界上的掉队行不丢不重，按 id 升序」 |
   | M21 | SQLite 掉队扫描只扫第一块 | `stale_scan_pages_across_chunk_boundaries` @ `lingtai-store/src/sqlite/tests/vectors_scope.rs:1241:5`「块边界上的掉队行不丢不重，按 id 升序」 |
   | M22 | SQLite 掉队扫描去掉 limit 截断 | `stale_scan_lists_only_hashed_rows_whose_content_moved` [sqlite] @ `lingtai-store/src/dual_tests/vector_hash.rs:202:9`「[sqlite] limit 截断」；`stale_scan_pages_across_chunk_boundaries` @ `lingtai-store/src/sqlite/tests/vectors_scope.rs:1246:5`「limit 截断照旧」 |
   | M23 | PG 条件写的标题比对 `IS NOT DISTINCT FROM` 改 `=`（NULL 标题永远写不进） | `content_hash_agrees_between_rust_and_the_pg_sql_mirror` [pg] @ `lingtai-store/src/dual_tests/vector_hash.rs:266:13`「[pg] None / "NULL 标题"」 |
   | M24 | SQLite 掉队扫描的 limit 差一（`>=` 改 `>`） | `stale_scan_lists_only_hashed_rows_whose_content_moved` [sqlite] @ `lingtai-store/src/dual_tests/vector_hash.rs:202:9`「[sqlite] limit 截断」；`stale_scan_pages_across_chunk_boundaries` @ `lingtai-store/src/sqlite/tests/vectors_scope.rs:1246:5`「limit 截断照旧」 |
   | M25 | PG 条件写记哈希取错输入（只按正文算） | `vector_if_content_write_guards_on_the_current_row` [pg] @ `lingtai-store/src/dual_tests/vector_hash.rs:55:9`「[pg] 带哈希的写入不掉队」 |
   | M26 | PG 掉队扫描不钳 limit（usize::MAX 绑成负数） | `stale_scan_lists_only_hashed_rows_whose_content_moved` @ `lingtai-store/src/dual_tests/vector_hash.rs:212:50`「scan stale vectors … 0: error returned from database: LIMIT must not be negative」 |
   | M27 | 回填把条件写被跳过的那一次记进 embedded | `a_late_reembed_does_not_overwrite_the_newer_contents_vector` [sqlite] @ `lingtai-memory/tests/rollback_reembed.rs:797:9`「[sqlite] 输掉的那一次重算不计入 embedded / errors（实得 embedded 1 / errors 0）」 |
   | M28 | 重嵌落库的「写没写」布尔取反 | `a_late_reembed_does_not_overwrite_the_newer_contents_vector` [sqlite] @ `lingtai-memory/tests/rollback_reembed.rs:797:9`「[sqlite] 输掉的那一次重算不计入 embedded / errors（实得 embedded 1 / errors 0）」；`backfill_refreshes_stale_vectors_and_leaves_unhashed_ones` [sqlite] @ `lingtai-memory/tests/rollback_reembed.rs:883:9`「[sqlite] 缺行一条 + 掉队一条（实得 embedded 0 / errors 0）」 |
   | M29 | 条件写被跳过时改成无条件补写（迟到的向量照样落库） | `a_late_reembed_does_not_overwrite_the_newer_contents_vector` [sqlite] @ `lingtai-memory/tests/rollback_reembed.rs:792:9`「[sqlite] 迟到的重嵌不覆盖后写者内容的向量」 |
   | M30 | --force 重嵌退回布尔丢弃形态（条件写被跳过也计 embedded） | `a_late_reembed_does_not_overwrite_the_newer_contents_vector` [sqlite] @ `lingtai-memory/tests/rollback_reembed.rs:804:9`「[sqlite] --force 一步里输掉的那一次不计入 embedded / errors（实得 embedded 1 / errors 0）」 |
   | M31 | mem_vec 缺表自愈不清哈希行 | `open_self_heals_dropped_mem_vec` @ `lingtai-store/src/sqlite/tests/vectors_scope.rs:115:9`「向量表整体重建 = 全库向量都没了：哈希行一并清掉」 |

   杀点带 `[pg]` 标签的 9 条（M2 / M4 / M6 / M8 / M9 / M10 / M11 / M23 / M25）落在矩阵用例的 PG 臂——PG 侧的守卫由只动 PG 侧的变异证；其余落在 `[sqlite]` 臂、SQLite 单测或不分臂的集成用例上（双后端矩阵用例首臂失败即止）。交错用例与掉队回填用例的 PG 臂没有单独的变异证据：PG 条件写本身由存储层的 M2 / M23 / M25 证到，`embed_memory_written → upsert_vector_if_content` 的接线不分后端（§七-19）。过程：首轮整批（被测尖端 `e94ba6f4`；28 条）24 / 28——M13 / M14 / M15 的预期是修复波次之后重推错的（实际红在夹具前提上），M18 是真缺口（回填改调带布尔的入口之后没有用例经过 `embed_memory` 被跳过的路径：交错用例改成两个请求一起被扣住、新增 M29）；另修了两处仪器——跑批器在同一文件有多处改动时只落最后一处、矩阵用例的预期按创建序写（同一毫秒里的两枚 ULID 没有先后保证）。首轮读数留档 `mut/round1-at-e94ba6f4/`，不计入收口读数。修复波次之后在 `537d5fc6` 上读过一轮 29 / 29（`mut/verdict-537d5fc6.md`）；复审尾项之后加上 M30（`--force` 计数）与 M31（自愈清哈希）在 `f9476be4` 上整批重跑——表里是这一轮的读数。
6. **全量门**：`scripts/test-all.sh`（四段）的被测尖端是 `537d5fc6`：ALL PASS、rc=0——**2556 passed / 0 failed / 0 ignored，103 个测试目标**（`test result:` 行全数，其中 99 个至少跑了一条用例）；脚本自报总计 656 秒（段 1 workspace 593 秒、段 2 examples 33 秒、clippy 27 秒、fmt 2 秒；起跑瞬间宿主 load1 9.09）。较上一校准 2539 / 103：中间两批（批 N 十七级 +2、批 N 十八级 +3）按验收分级没有跑全量，本批新增 12 例（lingtai-store 10 例、lingtai-memory 集成 2 例，其中 3 例是双后端矩阵、按 1 例计；没有新测试目标）——2539 + 2 + 3 + 12 = 2556，与开跑前的预期一致。读数 `gate.raw`、`test-all.masked.log`。这是本批在分支尖端上的那一次门（动了 store 契约与迁移，`docs/testing.md` §3.7 的触发行），不是为合并跑的。其后只有复审尾项波次：代码面是 `reembed_step` 的计数、三条 debug 日志与注释，测试面是交错用例的扩展——没有新增或删除用例，不碰 store 契约 / 迁移 / types / 工具链；五个受影响 crate、fmt / clippy 与变异批在尾项之后的树上重跑（第 2 / 3 / 5 条）。全量门没有为尾项波次重跑——推送前在当时的尖端补跑一次（§七-21）。
7. **accept-m3**：`scripts/accept-m3.sh` 的被测尖端同上（`537d5fc6`）：ALL PASS、rc=0（34 秒；段 A / B / C 都跑了）。SKIP(B PG 快照)——宿主无 pg_dump，与此前各批相同。尾项波次不在它验的面里（serve 启动、REST 核心链、两后端等价抽检）。读数 `accept.raw`。
8. **审查**：整分支终审（opus，只读，区间 `51b8e08f..41be6e37`）0 Critical / 2 Important / 11 Minor，13 条逐条对码核实、全部成立。两条 Important 都不在被审代码里，都修了；Minor 11 条逐条处置如下（读数在下面各条）。

   | 条目 | 处置 |
   |---|---|
   | Important 1 变异判决器只读 panic 首行，M12 的多行 anyhow 错误会被判成「存活」 | 采纳。`parse` 改收 panic 正文整块（到 `note:` / 下一条结构性输出为止），判决在整块里找片段与臂标签；自检补了多行样本；预跑与两轮整批里 M12 都判 killed |
   | Important 2 `docs/api.md:112` / `api.zh-CN.md:112`「版本与回滚」条还写着「回填只补缺行、修不了它」 | 采纳。两语改成与 architecture 同口径（停在回退前内容，直到下一次回填；升级前写入的向量不带哈希、不重算） |
   | Minor 1 SQLite 掉队扫描整轮持连接锁 | 采纳——控制者自查先于报告量出并裁定（Ruling R-19-9）。分块取行落地，四项落地核点逐条核过；随动文案三处；变异 M20–M22 |
   | Minor 2 回填把「条件写被跳过」计进 `embedded` | 采纳。检索域内部加 `embed_memory_written`，回填按它计数；断言并进交错用例（Ruling R-19-12 / R-19-15）；变异 M27 / M28 |
   | Minor 3 PG 语句级快照窗口，文档写成绝对的「不写」 | 采纳。architecture 两语补半句、规格 §三补一条；frozen-contracts 第 23 条 (a) 不动 |
   | Minor 4 「逐字相同」依赖确定性 collation，没写明 | 采纳「记为前提」一支（Ruling R-19-10）：契约小注、PG 实现小注、architecture、规格 §三都写明；不改 SQL |
   | Minor 5 SQLite 无条件写的两步不在一个事务里 | 采纳。包进一个事务 |
   | Minor 6 变异预期表漏三条守卫 | 采纳。M23（NULL 标题比对）、M24（limit 边界）、M25（PG 记哈希取错输入） |
   | Minor 7 交错夹具 `hit` 先置位、`hold_ms` 后读；时间型扣住 | 部分采纳（Ruling R-19-13）。次序订正落地（先读扣住时长、再记请求、最后置 hit）；显式放行闸在 wiremock 0.6.5 上做不到——裸服务端跑在 current-thread 运行时上，`respond` 里阻塞会把第二个请求一起挡住 |
   | Minor 8 PG 配方锁用例改共享测试库的版本账 | 采纳。挪到独立新库（`fresh_db`）；testing 两语加一条 |
   | Minor 9 rustdoc 超过 ≤ 3 行 | 采纳。六处收到 ≤ 3 行 |
   | Minor 10 其余旧说法与小笔 | 全部采纳。deployment 2026-12-22 条、api 设置页换模型段、CLI 帮助、embed 头注、config / run 小注、版本账两行说明；`usize::MAX` 不只改文档——PG 侧真的钳到 `i64::MAX`（变异 M26） |
   | Minor 11 读数面 | 采纳。其余五个 crate 的读数与带 `[pg]` 的变异读数进本节；lint 在修复后的尖端重取 |

   修复波次里控制者自己另查出两处：矩阵用例 `stale_scan…` 的预期按创建先后写、两枚 ULID 落在同一毫秒时偶发红（变异预跑 M24 撞出，改成按 id 排好再比）；变异跑批器同一文件多处改动只落最后一处（仪器 bug，订正后整批重跑）。

   定向复审（opus，只读，区间 `41be6e37..537d5fc6`）0 / 0 / 6，6 条逐条对码核实、全部成立。6 条 Minor 都不在修复波次的三个重点面上，逐条对码核实、全部成立；处置如下（读数在规格 §六）。

   | 条目 | 处置 |
   |---|---|
   | Minor 1 契约小注没写 collation 前提（处置表与提交说明却称写了） | 采纳。`trait_def.rs` 的 `upsert_vector_if_content` 小注补「逐字相同 = 字节相同；PG 依赖库缺省的确定性 collation」，仍是 3 行；终审 Minor 4 的处置表里「契约小注写明」那句自此成立 |
   | Minor 2 `reembed_step`（`--force`）的 `embedded` 仍把「条件写被跳过」计进去 | 采纳（第一种）。`reembed_step` 改调 `embed_memory_written`、只记 `Some(true)`；交错用例加第三条被扣住的请求（`--force` 重嵌那一次），断言那一步 `embedded / errors == (0, 0)`、游标照旧越过这一行——修前红「实得 embedded 1 / errors 0」、修后绿；变异 M30；rustdoc、architecture 两语与规格 §二-7 写明 |
   | Minor 3 回填里被跳过的那一次不留任何日志 | 采纳。回填的两个 arm 与 `reembed_step` 的「被跳过」各加一条 `tracing::debug!`（与内联形态同量级）；info 级的可观测性记账留在规格 §七-2 |
   | Minor 4 自愈的「补建向量表」与「清哈希行」不在一个事务 | 不改（Ruling R-19-18）。两种残态都收敛：内容没变的归缺行段，内容变了的被掉队扫描列出、经条件写补回；把 DELETE 挪进 `migrate_v5` 的事务壳要动自愈骨架的边界，换来的只是「被杀后到下一轮回填之前」这段窗口里少一批「有哈希行、没向量行」 |
   | Minor 5 变异表两处可选补项 | 一半采纳。加 M31「`mem_vec` 缺表自愈不清哈希行」（杀在 `open_self_heals_dropped_mem_vec`「哈希行一并清掉」）；`if !full` 终止条件不配——去掉它是死循环、只能靠超时判，「只扫第一块」已由 M21 覆盖（理由写进预期表） |
   | Minor 6 文档与注释小笔 | 采纳。architecture 两语 `backfill_secs` 行补「重算掉队的行」；三处测试 rustdoc 收到 3 行；规格 §六 / §七 由收口填 |

   范围外观察五条：段向量「没有回填通道」是存量旧说法（1）、`fresh_db` 的残库不会跨进程清（2）、交错用例与掉队回填用例的 PG 臂没有单独的变异证据（3）、`new_ulid()` 同毫秒随机序的存量偶发面（5）记进规格 §七；掉队行在列出之后、读行之前被删除记一次 `errors` + warn（4）并进 §七-6（毒行）。
9. **掉队扫描的成本读数**（控制者自查；独立探针 `scanprobe/`——rusqlite 0.32.1 + sha2 0.10.9 与工作区同版，按生产 SQL 与循环原样搭，release、页缓存热；读数 `scancost/sqlite.txt`、`sqlite-lock.txt`、`pg.txt`）。Ruling R-19-9 的依据——`41be6e37` 的 `stale_vector_ids` 在 SQLite 上整轮持有唯一的连接锁，别的库操作要等完整轮扫描；改成按 id 游标分块取行（每块 512 行，只在取一块时持锁）之后：

   | 规模（带哈希的向量行） | 整轮持锁：一轮扫描 | 整轮持锁：别的操作最长被挡（各两遍） | 分块后：单次持锁上限（各两遍） | 分块后：整轮时长多出 | PG 库内单条语句 |
   |---|---|---|---|---|---|
   | 1 万行 × 0.9 KB | 33 毫秒 | 95–97 毫秒 | 0.5 毫秒 | +6% 到 +9% | — |
   | 5 万行 × 0.9 KB | 170 毫秒 | 506–512 毫秒 | 0.6–0.7 毫秒 | +2% 到 +4% | 56 毫秒 |
   | 20 万行 × 0.9 KB | 665 毫秒 | 2005–2032 毫秒 | 0.8–1.2 毫秒 | +15% 到 +18% | 318–462 毫秒 |
   | 5 万行 × 3.6 KB | 464 毫秒 | 1382–1437 毫秒 | 1.6–1.8 毫秒 | 0% 到 +4% | 139–140 毫秒 |

   「别的操作最长被挡」= 另一个线程抢同一把连接锁跑 `SELECT 1` 的最长等待；整轮持锁时比扫描本身还长（抢锁线程让扫描线程多次被唤醒才拿到锁）。PG 是库内单条语句、MVCC 下不挡别的事务、应用侧不持锁，不需要改。「锁不被整轮持有」没有确定性的用例，证据就是这张表的前后读数；分页写错的风险（游标差一、只扫第一块、limit 截断）由用例 + M20–M22 守。
10. **没有跑的两项与理由**：浏览器级全套——不动 `static/`、UI 路由与 OAuth 流；真模型行为门——不动 prompt、解析规则与检索可见性（嵌入文本的形态 `embed_text` 没有动，新的是落库前的内容比对，用假嵌入端点就能证）。
11. **共享测试库的手工升级**：本批把 PG schema 版本从 31 升到 32——全量门之前先把升级须知里的 PG 手工配方用到两个共享测试库（`lingtai_tantivy` / `lingtai_test`）上。合并之前 main 的代码还是 PG 31：用 main 代码跑 PG 测试的会话会被这两个库拒连，合并即一致（§七-13）。改版本账的用例（配方锁）自 Ruling R-19-11 起在独立新库上跑，共享库不再被任何用例改账。
12. **过程事故**（都在落盘前或读数上拦下）：三个补丁脚本的 `--green` 模式重复落 `--red` 已经落过的用例侧改动（p6 / p7 / w2 各修一次）；补丁 p7 把块大小常量落进了 `impl` 块（成了关联常量，E0425），p7b 挪到模块级；w1 / w4 的文件数断言、w1 的函数名清单与区间起点锚点手数 / 手记错三次；w1 的同一份 `usize::MAX` 断言被落了两次（随 `e94ba6f4` 去掉）；变异自检取的两份红读数是 `-q` 静默模式（没有逐条用例行，判决器只能判存活）——自检补上用例行，跑批不带 `-q`；导入期的「预期片段要在用例源码里」核对拦下一次（M14 / M15 的片段少一个「的」）；rustdoc 超 3 行两处收到 3 行；尾项补丁把掉队段的缩进记成了缺行段那一层（干跑拦下）；收口生成器先拿假读数干跑、再用真读数跑，抓出一串写错的断言与成文（绿读数有多行 result 行、段标记的正则、`--merges` 写进了格式串、规模集合按元组排序、提交链的新旧顺序、复审区间的尖端、重复的关键字参数等）；成文预览通读又抓出一处单位错——等待时长与 PG 计时本来就是毫秒，被又乘了一千。

**合入记档（2026-12-23）**：仓库主人回「合并然后继续 (Recommended)」＝放行合并、不推送。main 自本批开工以来没有前进（`51b8e08f`），`git merge --ff-only` 把分支 18 笔快进带入 main——没有合并提交，main `51b8e08f` → `347f5b90`，合并树 `6e89bbedbfdacaeb326fef4015dfb9aa30463fd5` 与分支尖端同树；合并后没有重跑任何测试（全量门与 accept-m3 的读数在 `537d5fc6` 上取，其后只有复审尾项波次与文档——见上面第 6 条；推送前在当时的尖端补跑一次全量门，§七-21）。合并点上 main 领先 origin 280 笔（不含这笔合并点收口提交），推送等仓库主人的指令。

### 裁定（账本终态滚动；全文在 `.superpowers/sdd/2026-12-23-vector-content-hash/progress.md`，不入库）

- **R-19-1**：版本号照既有规则升（SQLite 31 / PG 32），不走「纯增量结构不占版本号」的例外 — 那个例外只用在视图上（v_scope_visible），带数据的表 / 列一律记版本 — 代价：停在过去版本的库要按升级须知手工记账或重建。
- **R-19-2**：契约用「新增两个方法 + 既有 `upsert_vector` 保留签名」，不改它的签名 — 测试里 117 处直调；直种的向量与行内容无关，改签名后会被条件比对拒写 — 代价：契约多两个方法；`upsert_vector` 在生产里没有调用方、只留给夹具。
- **R-19-3**：掉队重算的条数并入 `embedded` / `errors`，不新增计数键 — REST wire、CLI 文案键（87 键守卫）、调度器日志字段都不动 — 代价：读报告分不清「补缺」与「重算」。
- **R-19-4**：调度器每轮都做掉队扫描 — 掉队的向量在端点恢复后的下一轮自动收敛 — 代价：每轮一次带哈希向量行的哈希扫描（PG 在库内算、SQLite 进程内逐行，不调模型）。
- **R-19-5**：`lingtai doctor` 不并入本批 — 它只是连通性自检、没有向量检查面，要报掉队行数得新开统计面 — 代价：掉队行数只在回填日志里看得见；记进规格 §七。
- **R-19-6**：计划里的函数体只对契约面（签名 / SQL / 迁移语句）逐字给出 — 实现者是控制者本人、上下文完整 — 代价：没有上下文的读者不能照计划转写函数体。
- **R-19-7**：内容哈希的输入是「title + `\n\n` + body」的拼接，分隔符不转义——不同的 (title, body) 对可能拼出同一串字节（`("a\n\nb", "c")` 与 `("a", "b\n\nc")`）— 要消掉歧义得改成带长度前缀的算式，PG 侧的 SQL 镜像随之变复杂；而拼接相同的两对内容，嵌入文本要么相同、要么只差标题里的前导空白（嵌入文本只在标题 trim 后非空时才带上标题），掉队扫描漏掉的那种内容改动对向量没有实义；落库比对逐字比 title / body、不比哈希，不受影响 — 代价：规格 §三 补一行边界说明（Task 4 的文档笔带上）。
- **R-19-8**：交错用例的扣住时长取 2 秒（既有两条顺序用例是 5 秒）— 窗口只需罩住「第二次内容写 + 一次不被扣的嵌入往返 + 落向量」，相对毫秒级的窗口是成量级的余量，而这条是等待型用例、每个后端臂都要付一次；后写者的重嵌外面套了 `timeout(2 × HOLD)`，窗口内做不完是响亮红而不是误判 — 代价：机器慢到极点时这条用例会偶发红（报「后写者的重嵌没能在扣住窗口内做完」）。
- **R-19-9**：SQLite 掉队扫描改成按 id 游标分块取行（每块 512 行，只在取一块时持连接锁，重算哈希在锁外）— 探针里同一份循环改成分块后，抢锁线程被挡住的最长时间降到 0.5–1.8 毫秒（四种规模、各跑两遍），整轮扫描总时长多 0%–18%（每遍取三次的中位时长；读数表在规格 §六-9）；修在本批（扫描是本批新加的路径，回填调度器每 5 分钟走一次）— 代价是扫描从「一个快照」变成「每块一个快照」（逐行比对本来就只对读到那一刻负责，落库另有条件写守着）；分页写错的风险（游标差一、只扫第一块、limit 截断）用用例 + 变异证。
- **R-19-10**：PG `stale_vector_ids` 把 `limit` 钳到 `i64::MAX`，契约小注写明；「逐字相同 = 字节相同」依赖库缺省的确定性 collation，只记为前提、不改 SQL — `usize::MAX` 是「不设上限」的惯用写法，PG 臂实跑报 `LIMIT must not be negative`（`t1-w-w1-red.raw`）；加 `COLLATE "C"` 或改成哈希相等两种写法在测试矩阵里都取不到行为证据（没有 nondeterministic collation 的库），改了等于无证据地动语义 — 错了的代价：建成 nondeterministic collation 的库里，大小写 / 重音不同的内容会被判「没变」而放行一次写入（那份向量仍会被判掉队重算）。
- **R-19-11**：PG 配方锁用例挪到独立新库上跑（`fresh_db` 改 `pub(super)`），共享测试库不再被任何用例改版本账 — 终审 Minor 8：进程在「退回 31」的窗口里被杀会让共享库停在 31、之后的 PG 用例全部拒连 — 代价：每次多建一个库（实测 12 条相关用例合计 0.64 秒，不慢）。
- **R-19-12**：回填计数的断言并进交错用例——被扣住的那次重嵌改由回填发起，同一轮扣住里同时断言「向量不被覆盖」与「输掉的那一次不计入 embedded」 — 终审 Minor 2；不另加慢用例（HOLD 2 秒 × 两个后端臂照旧）— 代价：M13–M19 的预期杀点全部重推（M13 只剩交错用例杀、M14 / M15 改杀在「扣住期间：后写者的向量已落」与「缺行补上」、M18 改杀在计数断言上）。〔订正 2026-12-23：这一句里重推的预期后来查明是错的——M13 / M14 / M15 实际红在夹具前提上，预期改回首轮的写法；M18 的杀点是交错用例里内联形态那一次的 unwrap（R-19-15）；读数在规格 §六-5。〕
- **R-19-13**：扣住夹具只做次序订正（先读扣住时长、后置 `hit`），仍用时间型扣住 — 显式放行闸做不到：wiremock 0.6.5 的 `Respond::respond` 是同步的，裸服务端跑在 `new_current_thread` 运行时上（`wiremock-0.6.5/src/mock_server/bare_server.rs:78`），在 `respond` 里阻塞会连第二个写者的请求一起挡住 — 错了的代价：机器慢到 2 秒扣住先到期时，那一轮静默退化成非交错（不假红，读数上看不出来）。
- **R-19-14**：哈希输入维持「标题 + 空行 + 正文」的拼接（R-19-7），不趁没有存量换成带长度前缀的写法 — 效果分析成立（拼接相同的两对内容对向量没有实义），发版后算式冻结这一点写进规格 §三，留给仓库主人裁。
- **R-19-15**：交错用例改成「两个请求一起被扣住」——回填发起的重算与写入面内联形态的 `embed_memory` 各一次，都读到第二版内容；按「端点已记录的请求数」等到两条都到了才放行后续请求（夹具改成先读扣住时长、再记请求、最后置 hit）。同一轮扣住里多断言「内联形态对调用方仍是 Ok(())」，测试时长不变（7.6 秒 / 两个后端臂）— 另开一条慢用例要再加 4 秒 — 代价：先发出的两次谁先到端点没有保证，只断言它们都是第二版内容、后写者的那一次在最后。提交 `537d5fc6`。
- **R-19-16**：新增 M29「条件写被跳过时改成无条件补写」— M13 / M14 / M15 都红在夹具前提上之后，「迟到的重嵌不覆盖后写者内容的向量」那条断言没有专属变异（N18 的教训：时序类断言要配变异）— 代价：多一条变异（约 10 秒）。
- **R-19-17**：`reembed_step`（`--force`）改调 `embed_memory_written`、只记 `Some(true)` — 条件写是本批引入的：`--force` 一步里行被改写时那一次不再落库，计进 `embedded` 会让报告多报一行（行不带哈希时那一行停在旧模型上、回填管不到）；回填面已经按「是否写入」计数，三个调用口同口径 — 代价：交错用例多一条被扣住的请求（同一轮 2 秒扣住里并发，用例时长不变 7.9 秒 / 两个后端臂）+ 一条变异（M30）。
- **R-19-18**：`mem_vec` 缺表自愈的两步不并进一个事务 — 复审 Minor 4：两步之间被杀留下「有哈希行、没向量行」，两种残态都收敛（内容没变的归缺行段，内容变了的被掉队扫描列出、条件写补回）；并进去要把 DELETE 挪进 `migrate_v5` 的事务壳，动的是自愈骨架的边界 — 记规格 §七-16。
- **R-19-19**：`stale_vector_ids` 的 `if !full` 终止条件不配变异 — 复审 Minor 5 的可选补项：去掉它是死循环、只能靠超时判；它守的「只扫第一块」已由 M21 覆盖（理由写进预期表）— 代价：终止条件本身没有变异证据。
- **R-19-20**：全量门不为复审尾项波次重跑 — 尾项动的是 `reembed_step` 的计数、三条 debug 日志、注释与一个集成测试文件的扩展：不碰 store 契约 / 迁移 / types / 工具链，`docs/testing.md` §3.7 的全量门触发行都不沾；按验收分级只为它重跑五个受影响 crate、fmt / clippy 与变异批（仓库主人 2026-12-22「不要为了所谓的质量，每次都跑全量，只在必要时做」）— 代价：全量门与 accept-m3 的读数停在 `537d5fc6`（其后的改动面写进规格 §六-6 与 testing 两语的校准句），推送前在当时的尖端补跑一次（规格 §七-21）。

## 七、后续账

沿批 N 十六级 §七，未开工；读数见 §六。

1. **掉队扫描每轮全量哈希**：每轮回填（缺省 `search.backfill_secs` = 300 秒）把带哈希的向量行逐行重算一遍 sha256，成本 O(带哈希行数 × 正文大小)——SQLite 1 万行 33 毫秒、5 万行 170 毫秒、20 万行 665 毫秒（分块取行，单次持锁 0.5–1.8 毫秒）；PG 5 万行 56 毫秒、20 万行 318–462 毫秒。行数再上一个量级之前要改。折中方向：哈希表多记一列「记哈希时该行的 `modified_at` / 版本号」，扫描只看之后改过的行——写路径不动、仍是轮询，每轮成本从 O(N) 降到 O(近期变更)；整分支终审对标的 pgai Vectorizer 是触发器 + 队列（O(变更)，要碰内容写路径）。
2. **可观测性**：条件写被跳过只留一条 debug 日志（写入面、回填、`--force` 三处同量级——回填与 `--force` 那两条是定向复审后补的），生产级别看不见；回填报告（REST / CLI / 调度器日志）里 `embedded` 是「缺行补上 + 掉队重算」的合计，掉队行数与被跳过的次数都没有读数——排查「向量怎么没跟上」时没有抓手。候选：`/metrics` 加计数（掉队行数、条件写跳过次数），回填报告加 additive 的 `stale` 计数键。
〔2026-12-29 清账回标：已做——批 N 四十二级：回填报告 `BackfillReport` 加 `stale` / `skipped` 两键，贯通 REST 端点、调度器日志与 CLI 解码；`/metrics` 计数与 CLI 摘要行那一半留在那一批规格 §七-1（清账台账 #157）。〕
3. **升级前的存量向量不带哈希**：升级后按「来历不明」处理，回填不动——升级前就掉队的行仍要用 `lingtai embed --force` 清一次（全库重算）。另一条路是升级时给存量行按当前内容补记哈希（不重算向量）：代价是把「不知道」记成「知道」，其中真掉队的行从此查不出。走哪条由仓库主人裁。
4. **哈希算式发版后冻结**（Ruling R-19-14）：输入是「标题 + 空行 + 正文」的拼接，发版之后改它要全库重记哈希。现在没有存量，换成带长度前缀的无歧义写法是零成本——发版前想换还来得及，由仓库主人裁。
5. **哈希不记嵌入模型**：换模型后仍要手动 `lingtai embed --force`，新旧模型混排的状态在库里查不出来。候选：哈希表多记一列模型指纹，掉队扫描并入「模型变了」，换模型即自愈。
〔2026-12-29 清账回标：已做（清账 ② 组，提交 `d1d4cf7f`）——哈希带嵌入模型指纹（地址 + 模型；不加列：指纹并进哈希算式），带指纹的行换了模型即掉队、调度器自动重算，配两个刹车（系统性失败只试一行、连续 5 次失败即停；报告带 `aborted`）；存量行不因指纹掉队（升级后跑一次 `lingtai embed --force`）；「库里查不出来的混排状态」没有另做可观测面（候选甲，需抬 schema，裁定不做）（清账台账 #160）。〕
6. **毒行没有退避，也没有「删了就别再试」**：一行嵌入恒失败（内容被端点拒等）时每轮重试一次、每轮一条 warn——缺行段是存量口径，掉队段沿用；行多了是调用费与日志噪音。掉队行在「列出之后、读行之前」被删除则记一次 `errors` + warn（下一轮自然消失，良性）。候选：按 memory_id 记连续失败次数，退避或封顶。
〔2026-12-29 清账回标：已做（清账 ② 组，提交 `9998b656`）——毒行按轮退避（只有内容被端点拒的 400 / 413 / 422 才记账，`2^fails − 1` 跳轮、封顶 63、进程内账；端点类失败不记账；换模型与手动回填清账）；REST 响应多一个 `backoff` 键（清账台账 #161）。〕
7. **回填并发不认领行**：调度器、手动 `lingtai embed`、REST 三处同时跑，会对同一掉队行各嵌一次（条件写幂等，只费调用）。
〔2026-12-29 清账回标：已做（清账 ② 组，提交 `9998b656`）——回填进程内单飞；REST 非 force 撞车答 409、force 答 `busy` + 游标原样；CLI `embed` 撞上时等待重试（清账台账 #162）。〕
8. **三处存量告警句的措辞**（批 N 十六级 §七-7 仍挂）：PATCH / 提案应用 / upsert-by-source 的「vector stale until next backfill」对升级前写入的无哈希向量行仍不准（回填修不了它们）——用户可见文案，属契约修订，由仓库主人裁。
9. **`memory_ids_after` 每页从头扫索引**：两个后端的 `(?1 IS NULL OR id > ?1)` 形态是 `SCAN … USING INDEX`（本批掉队扫描用的 `> ?1` + 空串起点是 `SEARCH … USING INDEX`）——`--force` 重嵌的游标分步因此每页都从头扫。不在本批范围。
〔2026-12-29 清账回标：已做（清账 ② 组，提交 `9998b656`）——游标谓词恒 `id > ?`（无游标绑空串）+ SQLite 查询计划守卫；PG 侧计划没有另加守卫（清账台账 #164）。〕
10. **缺行段的条件写跳过没有专属用例**：缺行补向量现在也走条件写——行在读后被改写或删除时既不计 `embedded` 也不计 `errors`，没有用例 / 变异经过这条路径（掉队段与 `--force` 段有：交错用例 + M27 / M28 / M29 / M30）。
〔2026-12-29 清账回标：已做——批 N 四十二级补了矩阵用例（缺行在回填嵌入期间被改写、段已不在：不计 `embedded` / `errors`，计 `skipped`）（清账台账 #165）。〕
11. **扣住夹具仍是时间型**（Ruling R-19-13）：机器慢到 2 秒扣住先到期时，那一轮静默退化成非交错（不假红，读数上看不出来）。显式放行闸在 wiremock 0.6.5 上做不到（同步 `respond` 跑在单线程运行时上）。
12. **段向量没有内容哈希**：按段 id 不可变，设计如此；将来若段可改写，需要同款的落库比对。
13. **共享测试库的合并前窗口**：本批把两个共享 PG 测试库（`lingtai_tantivy` / `lingtai_test`）手工升到了 32，main 的代码还是 PG 31——合并之前，用 main 代码跑 PG 测试的会话会被这两个库拒连（合并即一致；临时把版本账退回 31 的话，本批的代码就连不上）。
14. **PG 实例上的残留库**：7 个 `lingtai_test_boot_a_<pid>` 库（并发首连用例被中断时留下的），不是本批所起、没有动；每个一条 `DROP DATABASE` 即可，由仓库主人定。
15. **批 N 十六级规格 §七 关掉两条**：§七-3（陈旧向量没有清单）与 §七-8（内容写之间的向量竞争）由本批关掉；§七-7（告警句措辞）见上面第 8 条。
16. **自愈的两步不在一个事务**（定向复审 Minor 4，Ruling R-19-18 不改）：`mem_vec` 缺表自愈是「`migrate_v5` 的事务里补建空表」+「事务外一句 `DELETE FROM mem_vec_hash`」。两步之间进程被杀，库里有哈希行、没有向量行，直到下一轮回填——两种残态都收敛（内容没变的归缺行段，内容变了的被掉队扫描列出、经条件写补回），只是与「全库回到来历不明」的注释口径不同。要关掉就把 DELETE 挪进 `migrate_v5` 的事务壳，动的是自愈骨架的边界。
17. **`fresh_db` 的残库不会跨进程清**：库名带进程号；用例体 panic 或进程在 `DROP DATABASE` 之前被杀，残库会留在实例上（存量形态，本批多了一个使用点——PG 配方锁）。候选：库名带固定前缀、`fresh_db` 开头顺手清同名前缀的旧库。
〔2026-12-29 清账回标：已做（清账 ③ 组，提交 `4c4b3738`）——库名带创建时刻，`fresh_db` 开头顺手清早于 1 小时的残库与旧式名字的残库（不带强制：有活动连接的库不碰）（清账台账 #172）。〕
18. **架构文档「段向量没有回填通道」是存量旧说法**：`docs/architecture.md` / `architecture.zh-CN.md` 已知边界里还写着「`backfill_embeddings` 只覆盖记忆、这些会话的向量召回仍是空的」——会话段的缺行回填早已并入 `backfill_embeddings`（定向复审范围外观察 1，与本批无关，没有顺手改：整条的结论要重核）。
〔2026-12-29 清账回标：已做——批 N 四十二级订正：`backfill_embeddings` 现在也补缺向量的会话段，架构文档两语已改（清账台账 #173）。〕
19. **交错用例与掉队回填用例的 PG 臂没有单独的变异证据**：M13–M19、M27–M30 都红在首臂 `[sqlite]`；PG 条件写本身由存储层的 M2 / M23 / M25 证到，接线不分后端。要补就写只动 PG 侧调用路径的变异。
〔2026-12-29 清账回标：不做——仓库主人 2026-12-29 起不配变异批（清账口径）（清账台账 #174）。〕
20. **`new_ulid()` 同毫秒内是随机序**：本批矩阵用例的偶发红是其中一例（修了）；存量测试里凡按创建先后写 id 向量预期的都有同样的偶发面（定向复审范围外观察 5，没有普查）。
〔2026-12-29 清账回标：记档结案——有界普查零发现（按 id 排序的读入口，断言都已先排序再比），没有可修的点；「同一事务批量改 `modified_at` 造成并列」那一类没扫到（清账台账 #175）。〕
21. **推送前的全量门**：全量门与 accept-m3 的读数在 `537d5fc6` 上，其后是复审尾项波次（动到 `reembed_step` 的计数与一个集成测试文件）——按验收分级只为它重跑了五个受影响 crate、fmt / clippy 与变异批。推送前在当时的尖端补跑一次全量门。
