# 批 N 十九级：向量带内容哈希——掉队的向量可查可补、重嵌落库时比对内容（vector-content-hash）

> 状态：进行中（2026-12-23 开工；分支 `vector-content-hash`，基线 main `51b8e08f`）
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

（收口时填）

## 七、后续账

（收口时填）
