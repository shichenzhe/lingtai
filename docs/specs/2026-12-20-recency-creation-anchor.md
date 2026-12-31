# 判权先于副作用之后：recency 定稿、检索回表冗余读、保留期豁免按属主绑定（批 N 九级）

> 状态：已合入本地 main（2026-12-20，合并提交 `999abedd`，父 = main `210446e8` + 分支尖端 `15d1dbbb`；未推送；合并点收口记档见 §六「合入记档」）。2026-12-20 开工并收口，基线 main `210446e8`，分支 `recency-creation-anchor`，代码尖端 `72ed455c`，实施计划 `docs/superpowers/plans/2026-12-20-recency-creation-anchor.md`；验收口径见 §四，门读数、执行轨迹与审查链见 §六，后续账见 §七。
>
> 起因：批 N 八级规格 `2026-12-19-authz-before-side-effects.md` §七 第 1–3 条（检索回表冗余、创建时间要不要进 recency〔Ruling R-8-10〕、混合检索矩阵臂读数）与批 N 七级规格 §七 第 1 条（保留期豁免按 owner 绑定）。仓库主人 2026-12-20 对批 N 八级的收口报告答「继续」——R-8-10 按报告里的建议自裁，本批给出裁定与读数。

## 一、事实（落笔前逐一核过；行号取自基线 main `210446e8`）

1. 排序公式 `final = base × (1 + w_r·exp(−Δdays/τ) + w_c·conf)`；Δdays 的唯一输入是 `last_accessed_at`（`crates/lingtai-search/src/engine.rs` 的 `weight_parts`，混合路与纯 BM25 重排共用；从未访问 → 无加成）。缺省 `recency_weight = 0.1`、`recency_tau_days = 30`、`confidence_weight = 0`（`config.example.toml:314–321`）→ 最强加成 ×1.1。
2. 批 N 八级之后写 `last_accessed_at` 的只有真实访问（检索命中异步回写 `touch_hits_async`、有读权的单行读取、经 `row_for_write` 的写面取行）与 REST 检索回表的冗余响读；维护性读已全部静默。
3. 动态后果：命中回写让每一问的 top-k 命中行在后续各问里恒带 ×1.1。被检索过的旧行相对新落库、尚未被命中的行有 10% 的乘性优势——RRF（k=60）下新行要在相关度位次上至少领先 7 个名次才能反超（`crates/lingtai-search/src/vector.rs` 的 `accumulate` 给单路第 rank 位的是 `1/(60 + rank + 1)`，rank 自 0 起；两者单路分相等的条件是 `1.1/(61+r) = 1/(61+r′)`，r / r′ 都是 0 起的 rank——老行在 rank r 时新行要到 r′ < (r − 6.1)/1.1 才反超：老行 rank 10〔第 11 名〕时新行要到 rank 3〔第 4 名〕或以前；老行 rank ≤ 6〔前 7 名〕时新行哪怕 rank 0 也反超不了——rank 6 对 rank 0 时老行仍高 0.15%）。改前配了 embedder 的部署里新行因内联重嵌的响读偶然带出生加成，批 N 八级收掉之后这份优势没有了。
4. REST `/api/search` 两处回表（`crates/lingtai-server/src/api/search.rs:439` 无 explain 分支、`:474` explain 分支）逐命中 `lt.get`（响读：先 UPDATE 再 SELECT），与 `touch_hits_async` 对同一批行各写一次。`MemoryDto` 不带 `last_accessed_at`，改静默读 wire 不变。
5. `Memory` 模型有 `created_at`、`modified_at`、`last_accessed_at` 三个 RFC3339 串。落库时 `created_at == modified_at`；此后 `modified_at` 只被「对这一行的写」刷新——内容更新、状态迁移（含冲突 / 归档 / 还原）、apply Edit 提案、版本回滚、触发器命中、导入 upsert（SQLite：`crates/lingtai-store/src/sqlite/memories.rs:85` 内容更新、`:137` 状态迁移、`:501` 版本回滚、`:722` apply Edit、`:752` conflict、`:771` archived，`conflicts.rs:219` / `:243`、`triggers.rs:116`；PG 同形）。`created_at` 落库之后只有版本回滚会回写它（`:501`——回写成快照里的原值，值不变）。命中回写与单行响读只动 `last_accessed_at`（`sqlite/memories.rs:16` / `:50`）；向量与梦境水位在别的表。
6. 保留期豁免（两后端的候选谓词 `crates/lingtai-store/src/sqlite/compliance.rs` 的 `RETENTION_CANDIDATES`、`pg/compliance.rs` 的 `RETENTION_CANDIDATES_WHERE`）：`NOT EXISTS (memories m WHERE m.status = 'active' AND m.sources 含指向该行的 lt:t: 指针或 ':<session_id>:' 段)`——**不绑属主**：任何 scope 的 active 行都能豁免任何 owner 的转录。
7. `lt:t:` 指针的唯一生产位是 `crates/lingtai-dream/src/encode.rs` 的 `transcript_source`；产出行的 scope 是 `personal:<owner>` 或三段 `personal:<owner>:<project>`（`scope_of_owner`：owner == `"default"` → `personal:<default_user>`）。晋升 / 泛化 / 升格只产 `lt:promote:` / `lt:generalize:` / `lt:e:`；REST 与 MCP 写面拒收 `lt:` 打头的 sources（批 N 五、六级）→ 合法的 `lt:t:` 引用行只可能在转录属主自己的 personal scope 族里，跨属主引用只来自存量伪造行。
8. `scope_of_owner` / `owner_of_scope_str` 定义在 `crates/lingtai-dream/src/common.rs`（store 不依赖 dream）；`lingtai_types::pointer::owner_of_scope` 是逆映射的现有单点。服务端的 `default_user` 在 `cfg.dream.default_user`（`crates/lingtai-server/src/config.rs:364`）。
9. 保留期契约 `purge_expired_transcripts_ids(retention_days, batch, now_rfc3339)` 与 `count_expired_transcripts(retention_days, now_rfc3339)`（`trait_def.rs:400` / `:411`）与窄视图（`views.rs:431` / `:441`）。生产调用位只有 `crates/lingtai-server/src/retention_sched.rs`（`:84`、`:98`）；测试侧调用位：store dual tests（`dual_tests/compliance.rs` 六处）、sqlite / pg 单测、三处测试转发桥（memory `tests/hybrid.rs`、mcp `tests/direct.rs`、graph `tests/graph_hits.rs`）。
10. 评测仪器（testing §1）：`lingtai eval` 缺省纯 BM25，`--embedding-url` / `--embedding-model` 成对给出即混合态；LoCoMo 记忆臂 5882 条 / 1973 题。**记忆臂落库的 `created_at` / `modified_at` 是落库时的墙钟时间**（逐条写入，全库相差不到十分钟；规格初稿把管线臂转录 `at` 的「合成序列」错记到了记忆臂头上，2026-12-20 订正于看读数之前）。全库同龄时锚点改动给每行乘的几乎是同一个常数、不改变相对排序：**现成配方量不出「创建年龄先验」**，B 臂必须按语料位置重铺 `created_at` 与 `modified_at`。逐题打分结构 `ScoredCase { subset, gold, ranked }`（`eval/metrics.rs:19`）已在，但只聚合成子集指标，没有落盘口——配对分析要逐题明细。
11. 对标（2026-12-20 逐条取证；【取到】= 读过原文，【未取到】= 不作依据。初稿把这一条整体标成「推断」并写「源码页均已迁移或 404」——`raw.githubusercontent.com` 可取，初稿的说法作废）：
   - **LangChain**【取到：`langchain_classic/retrievers/time_weighted_retriever.py`】——字段名是 `last_accessed_at`（初稿写作 `last_accessed_time`，错）；`add_documents` 把缺省的 `last_accessed_at` / `created_at` 置为当下；组合分里的时间项自 `last_accessed_at` 起算（`(1.0 - decay_rate) ** hours_passed`，字段缺失回落当下）；重取时只把 top-k 文档**内存里**的 `metadata["last_accessed_at"]` 改成当下、不写回向量库（源码里留着一句 TODO）。「访问时刻、建立时即置为当时」成立；「检索命中刷新近因」只改内存元数据。
   - **Letta**——`letta-ai/letta` 的 `main` 取证时只剩 README 与政策文档（自述：现行源码在 `letta-ai/letta-code`，退役的 V1 API server 在 `archive` 分支）。`archive` 分支的 `letta/services/passage_manager.py`（1103 行）里 `last_accessed` / `access_count` 各 0 处、`created_at` 19 处、passage 构造 8 处——V1 的 passage 没有访问时刻字段【取到】，「近因自上次访问起算、建立时即置为当时」对它不成立。`letta-code` 的文件树（2538 个文件）里没有 passage / archival 命名的文件，现行检索排序**未取到**；MemGPT 论文 v1 的三种检索（timestamp / text / embedding）是整分支终审读的，本窗口只取到摘要【未取到】。初稿「MemGPT / Letta 三项加权、近因自上次访问起算」撤回。
   - **Elasticsearch**【取到：Reference「Function score query」】——decay 函数作用于用户映射里指定的 numeric / date / geopoint 字段，date 字段的 `origin` 缺省 `now`，字段缺失时函数返回 1。页面讲的是查询期打分，没有一句讲「不维护访问时刻」或「打分不写文档」——这两点是从页面没讲推出的【推断】，出处只支持前三句。
   - **OpenAI「Memory in ChatGPT」**【取到：Help 文章 8590148，2026-12-20 重取】——「ChatGPT decides which available information is relevant to a response, and Memory can change as your context changes」（模型自行判断哪些可用信息与当前回复相关）；「Deleting a chat alone does not necessarily delete a separate saved memory created from that chat」、关掉 Memory 不删过去的对话（saved memory 与对话历史各自可删）；页面分 Improved Memory 与 legacy saved memories 两套体验。页面没有「被引用即免删」的机制，检索排序细节不公开。初稿的「除非删除，否则始终进后续回复的上下文」在现行页面里没有对应原文，撤回（整分支终审的「saved memories 全量注入后续对话」同）。
   - **Vespa freshness、纯向量库缺省不带 recency**【未取到原文】——不作依据。
   结论：取到原文的几家，时间项都自文档自己带的时间字段起算（建立 / 修改时间，或 LangChain 的访问时刻——建立时即置为当时），没有「只有被访问过才算新」的形态（已核产品内成立；不存在断言不可穷举）。

## 二、设计

1. **recency 锚点 = 最近访问、创建、修改三者里最晚的一个**（§一 第 1、3、5 条）。`weight_parts` 取 `anchor = max(last_accessed_at, created_at, modified_at)`：三个里可解析者取最晚；都不可解析 → `None`（无信号不加成，与现状同）。`w_r` / `τ` 缺省不动，命中回写不动（那是真实访问）。
   - 语义：recency 反映「这条记忆最近有没有被用到、写下或改过」。新行与最近被命中过的行同权起步；落库之后没再被动过、也没被访问的行，超过约 90 天后加成只有约 0.5%（0.1·exp(−90/30)），与批 N 八级之后的行为没有可测差别——老库的排序基本不变（差别只来自近 90 天内被写过而没被访问过的行）。
   - 评测仪器补一个逐题明细落盘口（§一 第 10 条）：环境变量 `LINGTAI_EVAL_RETRIEVAL_DUMP=<路径>` 设了即把每道打完分的查询追加写成一行 JSON（`idx` / `subset` / `gold` / `ranked`；`idx` = eval 装载后的源数据集查询行下标，与 QA 面 `per_query` 同口径——跳过的题下标缺席、可不连续。初版是打分序列的位置下标，只要有一道题被跳过其后各行就比源行号小，整分支终审 Important 2 之后订正），不设 = 零漂移。它是本批 A/B 的配对数据源，也是日后检索 A/B 的常备仪器。
2. **REST 检索回表两处改静默读**（§一 第 4 条）。两处循环的取行抽成单点 `hit_rows`（逐命中走 `lt.store.get_memory_quiet`），两个分支各自整形；逐调用位用源码标记断言守（`search.rs` 里不出现 `lt.get(&h.id)`）；行不在场仍跳过、应答形状不变。命中行的那次访问时刻由 `touch_hits_async` 写，不再多一次同步 UPDATE。
3. **保留期「被引用豁免」按属主绑定**（§一 第 6–9 条）。引用行必须落在转录属主自己的库：`m.scope = scope_of_owner(t.owner, default_user)` 或以它加 `:` 为前缀（三段子 scope）。
   - `scope_of_owner` / `owner_of_scope_str` 的函数体单源下沉到 `lingtai_types::pointer`，dream 里的两个同名函数改为转调（签名、可见性不变）。
   - 两个契约方法加参数 `default_user: &str`；两后端的候选谓词各加一条属主条件，前缀匹配用 `substr(m.scope, 1, length(:scope) + 1) = :scope || ':'`（SQLite）/ 对应的 PG 写法——不用 LIKE：owner 里的 `_` / `%` 会被当通配。
   - 服务端调度器从 `cfg.dream.default_user` 取值传参；三处测试转发桥与全部测试调用位同步。
   - 存量伪造行不删不改：它们从此只能豁免自己属主的转录，不能再替别人挡住清理。

## 三、边界

- 不动 `recency_weight` / `recency_tau_days` / `confidence_weight` 缺省，不动 RRF 与召回窗，不给命中回写加开关。
- 锚点按写入时刻算、不按内容是否变化算：状态迁移（含 dream 升格轮的翻回）与触发器命中同样刷新 `modified_at`，也就刷新 recency。
- 不做：网关形态带非超管身份时的 `needs_row_gate` / `is_privileged` 分叉（批 N 八级 §七 第 7 条）、直连提案路径的角色门（同 §七 第 8 条）、存量伪造行巡检与批量处置、`memory_add` 的 `sources` 参数描述（prompt 面，要行为门）。
- A/B 只跑 SQLite 记忆臂：加权发生在引擎的融合之后，与存储后端无关。

## 四、验收读数

1. **单元与契约**：
   - `weight_parts`：三个时间都在 → 取最晚；只有创建 / 修改时间（访问为 None）→ 按它算（改前是 `None`——红点）；访问晚于修改 → 按访问；修改晚于访问（时钟偏移或之后的编辑）→ 按修改；都不可解析 → `None`；recency 因子关 → `None`（红绿各一遍）。
   - `hit_rows`：取行后 `last_accessed_at` 仍为空；行不在场被跳过、顺序保持、全部不在场 → 空集；`search.rs` 源码里不出现 `lt.get(&h.id)`（两个分支都经它取行）。
   - 保留期：同属主 personal / 三段子 scope 的 active 引用仍豁免；他人库、`project:` / `team:` scope 的引用、前缀包含（`personal:defaultx` 对 owner `default`）、下划线通配对照（owner `b_ob` 对 `personal:bXob`——LIKE 写法下模式 `personal:b_ob%` 会通配命中它）不再豁免；`default_user` 非 `"default"` 时 owner `"default"` 的转录只被 `personal:<default_user>` 族豁免（正向对照：`personal:dan` 里的引用豁免 owner `"default"` 的转录，换回 `"default"` 就不豁免）；非 active 引用不豁免（既有）——两后端逐断言等价。
   - 逐题落盘：设了环境变量写出 `n` 行、`idx` 是源数据集的查询行下标（全跑的夹具里第 `i` 行的 `idx == i`；中间跳过一道时后面各行跟着源行走、不回填——纯函数单测与一条端到端用例各锁一处）、`ranked` 非空；不设不写、报告不变；写不了带着路径报错中止；命令行级接线（环境变量 → 真二进制写文件）有命令行级用例。
2. **A/B（预登记，先于读数定死）**——LoCoMo 记忆臂、混合态（本机 omlx 的 bge-m3）、SQLite、每臂一份播种库的新副本：
   - 臂：A = 只带逐题落盘的二进制（锚点未改）；A′ = A 的第二份副本；B = 锚点改动后的二进制；B′ = B 的第二份副本。四臂都清空 `last_accessed_at`；A / A′ 的时间戳保持播种值（A 的二进制不读 `created_at` / `modified_at`，重铺与否对它等价），B / B′ 把 `created_at` 与 `modified_at` 按语料位置一并重铺到「现在」之前的 180 天（最老 180 天、最新 0 天）。另有第五臂 **B0** = B 的二进制 + 不重铺时间戳的库（新库场景，订正于看读数之前）：B0 对 A 另报一行 net，同规则判——`net(B0) < −max(噪声尺, 随机带)` 同样判不通过。
   - 逐题配对（只用四臂都打分的题）：k = 5 / 20 各算 `net = #(B 中 A 不中) − #(A 中 B 不中)`；噪声尺 = `|net(A′ 对 A)|` 与 `|net(B′ 对 B)|` 的较大者，随机带 = `2·sqrt(A 与 B 之间翻转的题数)`。
   - **裁定规则**：`net(B) ≥ −max(噪声尺, 随机带)`（R@5 与 R@20 都满足）→ **采用锚点改动**；R@5 或 R@20 有一项 `net(B) < −max(噪声尺, 随机带)` → **不采用**，回退代码、把读数记进 §七。分组读数（按 gold 的重铺年龄分 ≤30 / 31–90 / 91–180 天）只记档不裁决——预期方向是新证据组升、老证据组降。
   - 内置套件 `synth-zh-100` 的纯 BM25 与混合态两读数，锚点改动前后各跑一遍，记档（不设通过线：播种时全库同龄，锚点改动只把 1/3 行的访问加成摊成全库同权）。
   - 仪器校验先行：B 臂二进制先过行为探针（一条只有创建时间的行、w_r > 0，`explain` 的 recency 分解非 0；A 臂二进制同一探针为 0），再信读数。

## 五、对标（取证状态逐条见 §一 第 11 条：标【取到】的有原文出处）

| 维度 | 业界主流 | 本仓改前 | 本批之后 |
|---|---|---|---|
| recency 起算 | 记忆系统：访问时刻、建立时即置为当时（LangChain【取到】；Letta V1 不成立——它的 passage 没有访问时刻字段）；检索引擎：用户映射指定的文档时间字段、原点缺省当下（Elasticsearch【取到】） | 只有访问时刻；新行无加成（批 N 八级之前配了 embedder 时有偶然的出生加成） | 访问、创建、修改取最晚者 |
| 检索命中是否刷新近因 | LangChain 刷新、但只改内存元数据不落库【取到】；Letta V1 无访问时刻可刷【取到】；Elasticsearch 无此概念【推断——文档页只讲查询期打分，没有讲访问时刻】——「记忆系统都刷新」是类别概括，不普遍 | 刷新（异步回写，尽力而为） | 不变 |
| 检索时的额外写 | 无持久化的冗余写（LangChain 的刷新不落库【取到】；Elasticsearch 的打分不写文档【推断——出处只支持 decay 是查询期打分】） | REST 回表在命中回写的异步写之外多一次同步 UPDATE | 去掉 REST 回表那刀冗余的同步 UPDATE（命中回写的异步写保留） |
| 保留期豁免的归属 | 不适用——OpenAI 删除对话不必然删掉由它生成的 saved memory、关掉 Memory 不删对话（两者各自可删），没有「被引用即免删」的对应物【取到】；其余产品未取到资料 | 任何人的引用都能豁免 | 只认属主自己库里的引用 |

## 六、执行轨迹与门

**A/B 行为门（2026-12-20；LoCoMo 记忆臂、混合态、SQLite；规则预登记在 §四 第 2 条与 SDD 账本，先于读数落定；读数文件 `/tmp/lt-n9-ctrl/ab/ab-readings.out`、`ab-readings-b0.out`、`ab-explore.out`）**

- 仪器校验先行（09:08）：一条只有写入时间的 active 行、serve 缺省权重（w_r = 0.1）、第一次检索的 explain——A 二进制无 `recency_boost`（final = rrf = 2.1216554）；B 二进制 `recency_boost = 0.09999996`、final = 2.3338208 = rrf × 1.1。
- 语料：播种库 5882 条 / 1973 题，逐题打分 1650 题（323 道被 SQLite 严格口的语法类 400 跳过——既有遗留，两后端的既有不对等，见 testing §2.7：315 道含奇数个撇号〔tantivy 把 `'` 当短语引号〕，另 8 道是 `CS:GO` 的冒号、游离的双引号、反引号等形态；在场的题里含撇号的 11 道照常打分）；五臂公共题 1650。每臂一份播种库新副本、都清空 `last_accessed_at`；B / B′ 另把 `created_at` / `modified_at` 按落库墙钟序重铺到 180 天。单臂约 2 分 04 秒，五臂 09:09:53–09:20:12 顺序跑，期间不跑 cargo。
- 读数（命中率 = gold 至少一条进 top-k 的题占比）：

| 臂 | 库 | hit@5 | hit@20 | recall@5 | recall@20 | MRR@20 |
|---|---|---|---|---|---|---|
| A（锚点未改） | 播种值 | 916 / 1650（0.5552） | 1266（0.7673） | 0.5031 | 0.7089 | 0.4092 |
| A′ | 播种值 | 916（0.5552） | 1265（0.7667） | 0.5031 | 0.7083 | 0.4093 |
| B（锚点改动） | 重铺 180 天 | 922（0.5588） | 1275（0.7727） | 0.5086 | 0.7152 | 0.4180 |
| B′ | 重铺 180 天 | 922（0.5588） | 1275（0.7727） | 0.5086 | 0.7154 | 0.4181 |
| B0（新库场景） | 播种值 | 950（0.5758） | 1283（0.7776） | 0.5245 | 0.7220 | 0.4302 |

- 配对与裁定：

| 对比 | k | 净（y 中 x 不中 − x 中 y 不中） | 翻转 | 噪声尺 | 随机带 | 门槛 | 判 |
|---|---|---|---|---|---|---|---|
| B 对 A | 5 | +10 − 4 = +6 | 14 | 0 | 7.5 | −7.5 | 通过 |
| B 对 A | 20 | +9 − 0 = +9 | 9 | 1 | 6.0 | −6.0 | 通过 |
| B0 对 A | 5 | +43 − 9 = +34 | 52 | 0 | 14.4 | −14.4 | 通过 |
| B0 对 A | 20 | +24 − 7 = +17 | 31 | 1 | 11.1 | −11.1 | 通过 |

  噪声尺 = max(|net(A′ 对 A)|, |net(B′ 对 B)|)：k = 5 时 0 / 0、k = 20 时 −1 / 0——同一二进制的两份副本命中集合与指标几乎相同（嵌入调用确定），位次层面却不逐题相同——`ranked` 整表逐题相同 A / A′ 983 / 1650、B / B′ 1195 / 1650（top-5 逐题相同 1536 / 1571），别拿「逐题相同」当通过线；B′ 对 A′ 的净与 B 对 A 相同（+6 / +10）。

**裁定：采用锚点改动（R-8-10 定稿）。** 两条读数各说一件事：

- **重铺库（B 对 A）**：hit@5 +0.36pp、hit@20 +0.55pp——相对 A 量的，混进了对反馈环的抵补。对 recency 关直接量（定向复审 Important 1 之后追加；`analyze_w0b.py`）：recency 关时排序不读库里的任何时间戳，尖端补跑的 W0 臂可以当作「重铺库上的 recency 关」与 B 配对——`net(W0 对 B)` = +35 − 18 = **+17**（k = 5；翻转 53，随机带 14.6，带外）/ +16 − 7 = **+9**（k = 20；翻转 23，随机带 9.6，带内），与 B′ 同数。即在这个年龄分化的（合成重铺的）库上，recency 开（锚点改动 + 命中回写，缺省 0.1 / 30）比关少中 17 / 9 题。早先拿 B0 当「recency 近似恒定」的代理得到的 `net(B0 对 B)` = +28 / +8 混着库的差异（B0 跑在播种值库上），只作旁证；创建年龄先验单独的效应仍没有拆出来，见下条机理。分组读数（按 gold 最新一条的重铺年龄；k = 5 / k = 20 的净）：≤30 天 +7 / +4、31–90 天 +1 / +5、91–180 天 −2 / 0——方向与预期一致、幅度都在随机带内，只记档。
- **新库（B0 对 A）**：hit@5 +2.06pp、hit@20 +1.03pp、MRR@20 +2.10pp。**机理（整分支终审 Important 1 订正，逐题明细独立重算过——`analyze_mech.py`）**：反馈环作用在时间切片上。改前一行在被首次命中之前不带加成，A 里先被命中的竞争行此后恒带 ×1.1。B0 对 A 在 k = 5 胜出的 43 道题，增益行（B0 的 top-5 ∩ gold 减 A 的）43 条全部恰在本题才第一次进 A 的 top-20——本题检索之后才被回写、检索时刻还不带加成（它们在本题的 A 里就排在第 6–20 名）；属于「A 跑完也从未进过 top-20」的增益行 0 条——k = 5 上，A 终态从未被回写的 1489 / 5882 行解释不了这份收益。k = 20 的 24 道胜题，33 条增益行 = 之后才首现 24 + A 全程从未进 top-20 9（这 9 条出自从未被回写的行——改前这类行恒不带加成，锚点改动后按写入时间带），没有一条在本题之前已进过 A 的 top-20；B 对 A 的 10 道胜题（k = 5）里 9 道同款。同龄库上锚点改动之后 recency 项在行间近似常数，近似等价于关掉访问驱动的 recency——尖端补跑的 W0 臂（recency 关）对 A 是 +23 / +18、T0 对 A 是 +34 / +17，差出的 11 / −1 是平局裁决（见下「尖端二进制补跑」）。B0 描述的是**库龄在 τ 以内的新库 / 整批重导后的库**这个窗口；持续使用的库写入时刻分散、随时间老化，稳态是 B 臂的形态（B 臂同样被持续检索，只得 +6 / +9）。旁证读数（不作因果）：A 臂跑完仍有 1489 / 5882 行从未被回写，B0 臂跑完被回写过的行 4914、比 A 臂多 521。
- 内置套件 `synth-zh-100`：纯 BM25 与混合态两读数在锚点改动前后逐项相同（纯 BM25 R@5 0.6000 / MRR 0.6000；混合态 R@5 0.8350 / R@20 0.9550 / MRR 0.8081）——全库同龄时改动只是给每行乘同一个常数。

**尖端二进制补跑（2026-12-20 11:15–11:22，13:06–13:13 另补 W1 / W02 两臂；整分支终审 Minor 10 与建议 3——五臂的二进制不含任务 3 / 任务 4，读数不是在待合并二进制上取的；看过五臂读数之后追加，记档不裁决；读数 `/tmp/lt-n9-ctrl/ab/analyze_tip.out`）**

- 臂：T0 / T02 = 待合并尖端 `9ed05974` 的 debug 构建在播种值库上各跑一遍（与预登记的 B0 同场景；同二进制两份副本 = 噪声尺的第二个样本）；W0 = 同二进制、同种库、`[search] recency_weight = 0.0`（recency 关）。各取播种库新副本、清空 `last_accessed_at`；三臂报告的 `mode` 都是 embedding、`probe_hits` 20（没有降级）；W0 的临时 serve 配置里抓到 `[search] recency_weight = 0.0`。
- 明细对齐：尖端二进制的逐题明细 `idx` 已是源数据集的查询行下标（修复波次之后；旧五臂的明细是打分序列的位置下标）——新旧明细按升序位置对齐，逐位置断言 `subset` 与 `gold` 相同；并复现 eval 的装载过滤（源 JSON 的 qa 共 1986 条，跳过无 evidence 4 条 + 悬空 evidence 9 条 → 1973 行），尖端明细 1650 行逐行的 `subset` 与该源行的 `category` 映射一致（`analyze_tip.py`）。

| 臂 | 库 / 配置 | hit@5 | hit@20 | recall@5 | recall@20 | MRR@20 |
|---|---|---|---|---|---|---|
| A（锚点未改，旧五臂） | 播种值 / 缺省 | 916（0.5552） | 1266（0.7673） | 0.5031 | 0.7089 | 0.4092 |
| B0（旧五臂） | 播种值 / 缺省 | 950（0.5758） | 1283（0.7776） | 0.5245 | 0.7220 | 0.4302 |
| T0（尖端） | 播种值 / 缺省 | 950（0.5758） | 1283（0.7776） | 0.5245 | 0.7220 | 0.4303 |
| T02（尖端，第二份副本） | 播种值 / 缺省 | 950（0.5758） | 1283（0.7776） | 0.5245 | 0.7220 | 0.4304 |
| W0（尖端） | 播种值 / `recency_weight = 0` | 939（0.5691） | 1284（0.7782） | 0.5200 | 0.7218 | 0.4258 |

| 对比（k = 5 / k = 20） | 净（y 中 x 不中 − x 中 y 不中） | 翻转 | 随机带 |
|---|---|---|---|
| T0 对 A | +43 − 9 = +34 / +24 − 7 = +17 | 52 / 31 | 14.4 / 11.1 |
| T02 对 A | +34 / +17 | 52 / 31 | 14.4 / 11.1 |
| T0 对 B0、T02 对 B0、T02 对 T0 | 0 / 0 | 0 / 0 | — |
| W0 对 T0 | 0 − 11 = −11 / +2 − 1 = +1 | 11 / 3 | 6.6 / 3.5 |
| W0 对 A | +42 − 19 = +23 / +25 − 7 = +18 | 61 / 32 | 15.6 / 11.3 |
| W0 对 B、W0 对 B′（重铺库） | +35 − 18 = +17 / +16 − 7 = +9 | 53 / 23 | 14.6 / 9.6 |
| W1 对 B、W1 对 B′（重铺库上的 recency 关，直接实测） | +35 − 18 = +17 / +16 − 7 = +9 | 53 / 23 | 14.6 / 9.6 |
| W0 对 W1、W0 对 W02（recency 关，跨库 / 同库） | 0 / 0 | 0 / 0–1 | — |

- 读法：
  1. T0 对 A 与预登记的 B0 对 A 同数（+34 / +17）——读数在待合并二进制上复现；T0 对 B0 净 0、翻转 0——任务 3（回表静默读）/ 任务 4（保留期属主绑定）不进检索路径；同二进制两份副本净 0、翻转 0——噪声尺的第二个样本仍是 0。
  2. W0 对 T0：k = 5 净 −11（超出随机带 6.6）、k = 20 净 +1（带内）。k = 5 上 T0 中而 W0 不中的 11 题，第一条 gold 的位次全部从第 5 名掉到第 6 名（0 起的 4 → 5）、其中 10 题两臂的 top-20 集合相同；k = 20 上不同命中的 3 题全在第 20 名边界。即同龄库上 recency 项在行间近似常数：播种库全库 `created_at` 跨度 359 秒，连同运行时长（三臂各 134 / 128 / 126 秒）算进去，乘性因子 `(1 + w_r·exp(−Δdays/τ))` 的行间相对差上界约 1.7·10⁻⁵，远小于相邻位次 RRF 分的相对间隔（第 20 名处 ≥ 1.23%）——改变不了分值不同的两行的先后，只能打破融合分的精确平局、偏向锚点更晚的行（运行中被命中过的行排在所有未命中行之前）。**推断**（由分值结构推出、11 题的形态相符，没有逐命中的分值证明）。
  3. 拆解：A → W0（去掉「只有被访问过的行带加成」的不对称）+23 / +18，W0 → T0（平局裁决）+11 / −1。终审「同龄库上锚点改动近似等价于关掉访问驱动的 recency」在 k = 20 上几乎精确（18 对 17），k = 5 上多出的 11 题是平局裁决。按题目先后四等分（公共题 412 / 413 / 412 / 413；k = 5 净 / k = 20 净）：T0 对 A +11 / +2、+10 / +2、+2 / +11、+11 / +2；W0 对 A +8 / +1、+9 / +2、−2 / +11、+8 / +4；W0 对 T0 −3 / −1、−1 / 0、−4 / 0、−3 / +2。
  4. 位次层面（`ranked` 整表逐题相同 / top-5 逐题相同，分母 1650）：A 与 T0 87 / 918，T0 与 T02 1155 / 1582，T0 与 W0 70 / 1129，B0 与 T0 1066 / 1552。
  5. W0 对 B / B′（年龄分化的库；定向复审 Important 1 之后追加——`analyze_w0b.py`）：k = 5 净 +17（带外）/ k = 20 净 +9（带内）。recency 关时 `weight_parts` 不算加成（`engine.rs` 的 `recency_enabled()` 为假）、`rrf_fuse` 只比分值——排序不读库里的任何时间戳，所以跑在播种值库上的 W0 可以当作「重铺库上的 recency 关」；B / B′ 是重铺库上 recency 开的臂（二进制差异由 T0 对 B0 净 0、翻转 0 排除）。**另补两臂直接实测**（W1 / W02，13:06–13:13；`analyze_w1c.py`）：W1 = 同一二进制 + 重铺库（从 B 臂跑完的库复制、清空访问时刻——`created_at` / `modified_at` 与 B 逐值相同）+ recency 关，对 B / B′ 同是 +17 / +9、对 W0 配对净 0、翻转 0；W02 = recency 关的播种值库第二份副本。位次层面 W0 对 W02 `ranked` 整表不同 118 / 1650（7.2%）、W0 对 W1 122 / 1650（7.4%），top-5 不同 22 / 29——同库两份副本之间的跨进程位次抖动与跨库一样大，recency 关时的位次抖动与库里的时间戳无关；三臂 hit@5 都是 939、hit@20 1284 / 1284 / 1283。读法：在这个合成重铺的库上，缺省权重（0.1 / 30）的 recency 是净负贡献——开比关少中 17 / 9 题；重铺是按语料位置把时间戳线性铺到 180 天，能不能代表真实库的时间结构是另一个问题（§七 第 4 条）。

**门与审查链（2026-12-20）**

- 全量门（`scripts/test-all.sh`，最终代码尖端 `72ed455c`；其后的提交只动文档、没有用例读取 `docs/`）：**2503 / 0 / 100**，ALL PASS，620 秒（宿主 load1 约 4.6）。此前的代码尖端 `a287b612` 上同一读数 2503 / 0 / 100、725 秒（load1 约 5.8——门头 WARN 负载大于 4 与 PG 实例 6 条外部连接，都是别的会话 / 工具的 idle 连接）；`f696b285` 上 2501 / 0 / 99、542 秒。净增 14 例、测试目标 +1（清单见 testing §3.1 校准句）。第一轮在 `54cb9ca8` 上红两条：`crates/lingtai-memory/tests/hybrid.rs` 的两条「开权重跨实例逐位比分」用例差 1 ulp——锚点改读写入时刻之后，两个各自播种的实例「落库到检索隔了几秒」不同，加成末位时而差 1（修前连跑 30 遍红 4 遍）；修法是把两库的写入时间回拨十年（`0.1·exp(−3650/30)` 在 f32 下溢为 0.0），不动被测语义、不放松断言（`f696b285`；修后 100 遍红 0）。ui-verify 与 accept-m3 不重跑：`static/`、Web 路由文件、`scripts/`、`integrations/`、配置示例对基线零 diff。
- 变异核验（最终尖端 `72ed455c`、二十四条）：全部 killed——计划十八条 + 打分循环的 `idx` 改回位置下标 + 引擎命中回写清空集合 + 只在 PG 侧 LIKE 化的两条 + 定向复审后补的两条（REST `set_status` 预取回归成响读、gold 记忆 id 错位一位）；`a287b612` 上的二十二条同样全杀（testing §2.15 的变异核验条）。
- 行为门：A/B 五臂与尖端补跑三臂见本节上文；重铺库上对 recency 关的直接配对（W0 对 B = +17 / +9）随定向复审补入。
- 审查链：任务审查四组 Approved（任务 1–4；修复回合后的定向复审全部处置）→ 整分支终审（opus）「With fixes」（0 开口 Critical / 3 Important / 16 Minor；业界对标核对成立 5 / 推断 2 / 认为错 2）→ 修复波次：代码 `9ed05974`（落盘口 `idx` 改源下标、保留期调度器两条日志点明「同属主」、`hit_rows` 收成私有、REST 命中回写正向用例、三处 rustdoc）+ `a287b612`（「中间跳过一道」的端到端用例——Important 2 的修复原本只用纯函数单测锁住 `dump_lines`，端到端夹具没有跳过题）+ 文档订正 `0e312adc`（十三个文件：Important 1 的机理段、Important 3 的 `dream.default_user` 与上线提示、Minor 1–7 与 12、对标出处逐条回填、architecture 存量指针条里漏改的保留期句）→ 定向复审（opus）：「With fixes」。对终审 19 条判决的复核：ADDRESSED 16（Important 1–3 与 Minor 1–7、9–14）、部分处置 1（Minor 8——五处超限 rustdoc 只有一处收到 3 行）、合理未改 1（Minor 16）、按约定不计 1（Minor 15）、处置有误 0；修复 diff 新发现 0 Critical / 1 Important / 9 Minor；抽核 40 处：成立 29、小出入 2、不成立 4、终审自身依据不准 5。新 Important 1 = §七 第 4 条「重铺库上 recency 关那一臂没有跑…仍是空的」与落盘读数不符——recency 关时排序不读库里的任何时间戳，尖端补跑的 W0 臂可以当作重铺库上的 recency 关，`net(W0 对 B)` = +17（k = 5，带外）/ +9（k = 20，带内）：合成年龄分化的库上，缺省 recency 是净负贡献。 → 尾项：代码 `72ed455c`（REST 命中回写用例补「检索之前访问时刻为空」的前置断言——没有它，等待循环在任一路径回归成响读时一步不入、照样转绿；落盘用例的 gold 断言由恒真的条数改成比 id；四处 rustdoc 收到 3 行）+ 文档二次订正 `70ec5300`（规格 §一 第 3 / 11 条、§五、§六、§七 第 4 / 8 条与 testing / configuration 两语）→ 在 `72ed455c` 上变异整批与全量门重跑。
- 审查依据对码的纠偏（审查报告的依据也要对码）：终审两处——导出命令是 `lingtai memory export --with-transcripts`（终审写作 `lingtai memories export`，且缺省导出不含转录原文）；Letta 的取证位置是 `letta-ai/letta` 的 `archive` 分支（主干已无源码）。修复照抄终审、被定向复审抓出的两处——`dream.default_user`「现为三处消费」少数（服务端还有两个派生消费位：写入未带 scope 时的缺省 scope、直连面无会话身份时的回落属主）；OpenAI「saved memories 全量注入后续对话」无现行原文（重取 Help 文章 8590148 后撤回）。
- 裁定（账本 Ruling 的终态，滚动自 SDD 账本）：R-9-1 检索回表抽成单点 `hit_rows`、逐调用位用源码标记断言守；R-9-2 四个任务都由控制者内联实现、独立性由任务审查 / 定向复审 / 整分支终审补；R-9-3 A 臂二进制 = 只带逐题落盘口的构建；R-9-4 三份任务审查的修复内联一笔并补命令行级接线用例；R-9-5 `recency_boost` 首参改名 `days_ago`；R-9-6 同龄库上锚点改动 ≈ 关掉访问驱动的 recency（拆成「去掉不对称」与「平局裁决」），记档不裁决；R-9-7 修契约缺陷后按变异视角自查——落盘写的是 `scored` 原件，只有打分循环的构造位要守；R-9-8 变异核验点的 PG 臂不挂账，拆成只动 PG 侧的两条当场闭合；R-9-9 W0 臂读作「重铺库上的 recency 关」，W0 对 B 的读数记档、不改裁定——缺省 recency 权重要不要调等真实时间结构上的 A/B（§七 第 4 条）。

### 合入记档（2026-12-20）

仓库主人 2026-12-20 裁定「继续」——对上一报告「停在合并确认点」的放行。合并提交 `999abedd`（非快进，父 = main `210446e8` + 分支尖端 `15d1dbbb`；合并树与分支尖端同树 `1ae904f4`——`cat-file` 核过两个 tree 哈希相同，合并前的只读演练 `git merge-tree --write-tree` 给出同一个树）。合并点全量门**不在主工作区重跑，按树等价采纳**：合并树就是分支尖端的树，分支尖端相对实跑门的代码尖端 `72ed455c` 只多两笔文档提交（文档二次订正 `70ec5300`、收口记档 `15d1dbbb`，八个文档文件；没有任何用例读取 `docs/`），门的代码树 = 代码尖端，所以上面「门」一条的读数就是合并点的读数——**2503 / 0 / 100**（620 秒，`scripts/test-all.sh` 四段）与变异二十四条全 killed。ui-verify 与 accept-m3 同理不重跑（`static/`、Web 路由文件、`scripts/`、`integrations/`、配置示例、`Cargo.toml` / `Cargo.lock` 对基线零 diff）。合并时 main 仍在基线 `210446e8`（未前进）、两边盘面干净；合并后 main 领先 origin 146 笔。未推送（推送单独等令）。


## 七、后续账

1. 锚点要不要收窄到「内容变化」：现状是任何对行的写（状态迁移、触发器命中、置顶切换）都刷新 recency——按写入时刻算简单且可预期，收到读数说明它有害之前不动。
2. 批 N 八级规格 §七 第 4–8 条不变：`memory_add` 的 `sources` 参数描述、`/status` 对目标行再判 Admin + 留痕、批 N 七级其余条目、网关带身份的分叉、直连提案路径的角色门。
3. 批 N 七级规格 §七 第 2–7 条不变：存量伪造行巡检与批量处置、pending / conflict 画像行口径、画像探测前缀共享、画像轮探测与更新之间的窄窗、畸形 4+ 段 scope。
4. **缺省 recency 权重在合成年龄分化的库上是净负贡献；在真实时间结构上还没有量过；命中回写算不算访问仍没有读数**（整分支终审 Important 1 订正读法、定向复审 Important 1 补上直接配对）。同龄库上锚点改动近似等价于关掉访问驱动的 recency——B0 对 A 的 +34 / +17 是相对「只有被访问过的行带加成」这个不对称量出来的，拆开是「去掉不对称」+23 / +18 与「平局裁决」+11 / −1（§六 尖端补跑）。年龄分化（合成重铺）的库上，recency 关的 W0 对 recency 开的 B 是 `net(W0 对 B)` = +17（k = 5，带外）/ +9（k = 20，带内）：缺省 0.1 / 30 的 recency 在这个库上少中 17 / 9 题。重铺库上 recency 关的直接实测臂 W1 同数；recency 关时同库两份副本之间的位次抖动与跨库一样大（7.2% 对 7.4%），排序确实不读库里的时间戳（§六 尖端补跑读法 5）。它量的是「锚点 + 命中回写 + 缺省权重」合起来的效果，三者的份额没有拆开；重铺是按语料位置线性铺到 180 天的合成时间结构，真实库里「越近的记忆越可能被问到」的相关性它没有——所以这不是「缺省值定错了」的结论，是「缺省值还没有在真实时间结构上量过」。预登记门「B 对 A 不退化」通过、裁定不变（当初的对照臂是「锚点未改」，不是「recency 关」）。可选的下一步都要带 A/B：在带真实时间戳的库（或按真实分布合成的重铺）上量 `recency_weight` / `recency_tau_days` 的几档；命中回写是否该算「访问」、回写加成要不要打折。别在错误归因上调这几个旋钮。逐题落盘口（`LINGTAI_EVAL_RETRIEVAL_DUMP`）与配对脚本是现成仪器。
〔2026-12-29 清账回标：已做（清账 ⑧b 组，提交 `964abb9d`）——缺省 recency 权重在语料原生时间结构上的 A/B 已量并回填（testing §2.18 / §2.17）：缺省 0.1 / 30 有害、τ=365 中性；取值未动，改不改归仓库主人（清账台账 #69）。〕
〔2026-12-31 三轮清账回标：仓库主人裁定改缺省——锚点改 occurred_at 单键（#59/#73）、τ 缺省 30 → 365（#69），四臂门守卫/采纳线/落点全过（testing §2.19 / §2.18），提交随三轮 G1。〕
5. （已落）评测仪器两处事实订正已随 Task 5 进 testing 板块 §2.15 / §2.14 的「仪器小记」：记忆臂落库的 `created_at` / `modified_at` 是落库墙钟；异质化段的「每第 3 条触发一次读取」自批 N 八级起已不成立（PATCH 走 `row_for_write` 响读，每行都带访问时刻）——评测源码里那句注释本身没改（不在本批范围）。
6. 直连形态 `memory_search` 的逐命中响读仍在（`crates/lingtai-mcp/src/direct.rs` 里 `self.get(&hit.id)` 回填 DTO，顺带刷新访问时刻——网关形态走 REST `/api/search`，已随本批静默）。改静默前先核直连形态的读权门挂在哪：`get` 是工具层按 id 取行的入口，静默化不得绕过它。批 N 八级规格 §七 第 1 条的 REST 半边自此闭合，直连半边留在这一条。〔已闭合：批 N 十级（`2026-12-20-direct-search-quiet-backfill.md`）。读权门的答案——`get` 自身不判任何权：工具层 `memory_search` 先 `authorize_scope`、再把 `guard.scope_view()` 作为行级视图交给检索，行级可见性在引擎的检索过滤里判；回填改静默读不改变可见性。〕
7. 变异核验点的 PG 臂：store 的双后端用例首臂（SQLite）失败即中止、另一臂不跑——「两侧同动」的变异（前缀判定改 LIKE、等值支改 LIKE）在首轮只证明了 SQLite 臂杀得掉（整分支终审 Minor 13）。〔本批已闭合：两条各拆出只动 PG 侧的一条，由同一条双后端用例的 PG 臂杀——testing §2.15 的变异核验条。此后新增「两后端同时动」的变异，照此拆成单侧各一条；另：`cargo test` 缺省首个测试二进制失败即停，点名用例分布在两个二进制里时要加 `--no-fail-fast`。〕
8. 会让一批行的 recency 锚点落在同一时刻的运维动作：整批导入（`crates/lingtai-cli/src/cli/commands/memories/import_mem/parsers.rs` 的 `ParsedEntry` 只有 `occurred_at`〔业务发生时间〕、不消费源里的写入时间；首次导入新建的行 `created_at` / `modified_at` 都取导入时刻——同一 source 再导时改动行走更新，`modified_at` 取重导时刻、`created_at` 留原值）；批量状态迁移、触发器命中、批量回滚（`modified_at` 取写入时刻；回滚另把 `created_at` 回写成快照原值）。拉平之后这批行之间 recency 项没有区分度——同龄库上它只是平局裁决（§六 尖端补跑的读法）。`occurred_at` 不进锚点。要不要让导入消费源时间、或给锚点加 `occurred_at` 的回退，等读数。
