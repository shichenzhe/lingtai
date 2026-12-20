# 判权先于副作用之后：recency 定稿、检索回表冗余读、保留期豁免按属主绑定（批 N 九级）

> 状态：规格（2026-12-20；基线 main `210446e8`；分支 `recency-creation-anchor`；实施计划 `docs/superpowers/plans/2026-12-20-recency-creation-anchor.md`；读数见 §四、§六）
>
> 起因：批 N 八级规格 `2026-12-19-authz-before-side-effects.md` §七 第 1–3 条（检索回表冗余、创建时间要不要进 recency〔Ruling R-8-10〕、混合检索矩阵臂读数）与批 N 七级规格 §七 第 1 条（保留期豁免按 owner 绑定）。仓库主人 2026-12-20 对批 N 八级的收口报告答「继续」——R-8-10 按报告里的建议自裁，本批给出裁定与读数。

## 一、事实（落笔前逐一核过；行号取自基线 main `210446e8`）

1. 排序公式 `final = base × (1 + w_r·exp(−Δdays/τ) + w_c·conf)`；Δdays 的唯一输入是 `last_accessed_at`（`crates/lingtai-search/src/engine.rs` 的 `weight_parts`，混合路与纯 BM25 重排共用；从未访问 → 无加成）。缺省 `recency_weight = 0.1`、`recency_tau_days = 30`、`confidence_weight = 0`（`config.example.toml:314–321`）→ 最强加成 ×1.1。
2. 批 N 八级之后写 `last_accessed_at` 的只有真实访问（检索命中异步回写 `touch_hits_async`、有读权的单行读取、经 `row_for_write` 的写面取行）与 REST 检索回表的冗余响读；维护性读已全部静默。
3. 动态后果：命中回写让每一问的 top-k 命中行在后续各问里恒带 ×1.1。被检索过的旧行相对新落库、尚未被命中的行有 10% 的乘性优势——RRF（k=60）下新行要在相关度位次上领先约 6 位才能反超（`1.1/(60+r) = 1/(60+r′)` 在 r′≈10 处给出 r≈4）。改前配了 embedder 的部署里新行因内联重嵌的响读偶然带出生加成，批 N 八级收掉之后这份优势没有了。
4. REST `/api/search` 两处回表（`crates/lingtai-server/src/api/search.rs:439` 无 explain 分支、`:474` explain 分支）逐命中 `lt.get`（响读：先 UPDATE 再 SELECT），与 `touch_hits_async` 对同一批行各写一次。`MemoryDto` 不带 `last_accessed_at`，改静默读 wire 不变。
5. `Memory` 模型有 `created_at`、`modified_at`、`last_accessed_at` 三个 RFC3339 串。落库时 `created_at == modified_at`；此后 `modified_at` 只被「对这一行的写」刷新——内容更新、状态迁移（含冲突 / 归档 / 还原）、触发器命中、导入 upsert（SQLite：`crates/lingtai-store/src/sqlite/memories.rs:85` / `:137` / `:752` / `:771`、`conflicts.rs:219` / `:243`、`triggers.rs:118`；PG 同形）。命中回写与单行响读只动 `last_accessed_at`（`sqlite/memories.rs:16` / `:50`）；向量与梦境水位在别的表。
6. 保留期豁免（两后端的候选谓词 `crates/lingtai-store/src/sqlite/compliance.rs` 的 `RETENTION_CANDIDATES`、`pg/compliance.rs` 的 `RETENTION_CANDIDATES_WHERE`）：`NOT EXISTS (memories m WHERE m.status = 'active' AND m.sources 含指向该行的 lt:t: 指针或 ':<session_id>:' 段)`——**不绑属主**：任何 scope 的 active 行都能豁免任何 owner 的转录。
7. `lt:t:` 指针的唯一生产位是 `crates/lingtai-dream/src/encode.rs` 的 `transcript_source`；产出行的 scope 是 `personal:<owner>` 或三段 `personal:<owner>:<project>`（`scope_of_owner`：owner == `"default"` → `personal:<default_user>`）。晋升 / 泛化 / 升格只产 `lt:promote:` / `lt:generalize:` / `lt:e:`；REST 与 MCP 写面拒收 `lt:` 打头的 sources（批 N 五、六级）→ 合法的 `lt:t:` 引用行只可能在转录属主自己的 personal scope 族里，跨属主引用只来自存量伪造行。
8. `scope_of_owner` / `owner_of_scope_str` 定义在 `crates/lingtai-dream/src/common.rs`（store 不依赖 dream）；`lingtai_types::pointer::owner_of_scope` 是逆映射的现有单点。服务端的 `default_user` 在 `cfg.dream.default_user`（`crates/lingtai-server/src/config.rs:364`）。
9. 保留期契约 `purge_expired_transcripts_ids(retention_days, batch, now_rfc3339)` 与 `count_expired_transcripts(retention_days, now_rfc3339)`（`trait_def.rs:400` / `:411`）与窄视图（`views.rs:431` / `:441`）。生产调用位只有 `crates/lingtai-server/src/retention_sched.rs`（`:84`、`:98`）；测试侧调用位：store dual tests（`dual_tests/compliance.rs` 六处）、sqlite / pg 单测、三处测试转发桥（memory `tests/hybrid.rs`、mcp `tests/direct.rs`、graph `tests/graph_hits.rs`）。
10. 评测仪器（testing §1）：`lingtai eval` 缺省纯 BM25，`--embedding-url` / `--embedding-model` 成对给出即混合态；LoCoMo 记忆臂 5882 条 / 1973 题。**记忆臂落库的 `created_at` / `modified_at` 是落库时的墙钟时间**（逐条写入，全库相差不到十分钟；规格初稿把管线臂转录 `at` 的「合成序列」错记到了记忆臂头上，2026-12-20 订正于看读数之前）。全库同龄时锚点改动给每行乘的几乎是同一个常数、不改变相对排序：**现成配方量不出「创建年龄先验」**，B 臂必须按语料位置重铺 `created_at` 与 `modified_at`。逐题打分结构 `ScoredCase { subset, gold, ranked }`（`eval/metrics.rs:19`）已在，但只聚合成子集指标，没有落盘口——配对分析要逐题明细。
11. 对标（产品事实没有一手出处，全部是**推断**：2026-12-20 试取 LangChain 与 Letta 的源码页，均已迁移或 404，搜索被拦）——MemGPT / Letta 的记忆检索按「近因 + 重要性 + 相关度」打分，近因自上次访问起算、记忆建立时访问时刻即置为当时（推断）；LangChain 的时间加权向量检索以 `last_accessed_time` 起算衰减，文档首次加入时该时刻即取当下（推断）；Elasticsearch 的 decay 函数与 Vespa 的 freshness 按文档时间（创建 / 修改）起算（推断）；纯向量库缺省不带 recency（推断）。两类主流做法都让新内容自带新鲜度，没有「只有被访问过才算新」的形态。

## 二、设计

1. **recency 锚点 = 最近访问、创建、修改三者里最晚的一个**（§一 第 1、3、5 条）。`weight_parts` 取 `anchor = max(last_accessed_at, created_at, modified_at)`：三个里可解析者取最晚；都不可解析 → `None`（无信号不加成，与现状同）。`w_r` / `τ` 缺省不动，命中回写不动（那是真实访问）。
   - 语义：recency 反映「这条记忆最近有没有被用到、写下或改过」。新行与最近被命中过的行同权起步；落库之后没再被动过、也没被访问的行，超过约 90 天后加成只有约 0.5%（0.1·exp(−90/30)），与批 N 八级之后的行为没有可测差别——老库的排序基本不变（差别只来自近 90 天内被写过而没被访问过的行）。
   - 评测仪器补一个逐题明细落盘口（§一 第 10 条）：环境变量 `LINGTAI_EVAL_RETRIEVAL_DUMP=<路径>` 设了即把每道打完分的查询追加写成一行 JSON（`idx` / `subset` / `gold` / `ranked`），不设 = 零漂移。它是本批 A/B 的配对数据源，也是日后检索 A/B 的常备仪器。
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
   - 逐题落盘：设了环境变量写出 `n` 行、第 `i` 行的 `idx == i`、`ranked` 非空；不设不写、报告不变；写不了带着路径报错中止；命令行级接线（环境变量 → 真二进制写文件）有命令行级用例。
2. **A/B（预登记，先于读数定死）**——LoCoMo 记忆臂、混合态（本机 omlx 的 bge-m3）、SQLite、每臂一份播种库的新副本：
   - 臂：A = 只带逐题落盘的二进制（锚点未改）；A′ = A 的第二份副本；B = 锚点改动后的二进制；B′ = B 的第二份副本。四臂都清空 `last_accessed_at`；A / A′ 的时间戳保持播种值（A 的二进制不读 `created_at` / `modified_at`，重铺与否对它等价），B / B′ 把 `created_at` 与 `modified_at` 按语料位置一并重铺到「现在」之前的 180 天（最老 180 天、最新 0 天）。另有第五臂 **B0** = B 的二进制 + 不重铺时间戳的库（新库场景，订正于看读数之前）：B0 对 A 另报一行 net，同规则判——`net(B0) < −max(噪声尺, 随机带)` 同样判不通过。
   - 逐题配对（只用四臂都打分的题）：k = 5 / 20 各算 `net = #(B 中 A 不中) − #(A 中 B 不中)`；噪声尺 = `|net(A′ 对 A)|` 与 `|net(B′ 对 B)|` 的较大者，随机带 = `2·sqrt(A 与 B 之间翻转的题数)`。
   - **裁定规则**：`net(B) ≥ −max(噪声尺, 随机带)`（R@5 与 R@20 都满足）→ **采用锚点改动**；R@5 或 R@20 有一项 `net(B) < −max(噪声尺, 随机带)` → **不采用**，回退代码、把读数记进 §七。分组读数（按 gold 的重铺年龄分 ≤30 / 31–90 / 91–180 天）只记档不裁决——预期方向是新证据组升、老证据组降。
   - 内置套件 `synth-zh-100` 的纯 BM25 与混合态两读数，锚点改动前后各跑一遍，记档（不设通过线：播种时全库同龄，锚点改动只把 1/3 行的访问加成摊成全库同权）。
   - 仪器校验先行：B 臂二进制先过行为探针（一条只有创建时间的行、w_r > 0，`explain` 的 recency 分解非 0；A 臂二进制同一探针为 0），再信读数。

## 五、对标（产品事实为推断，见 §一 第 11 条）

| 维度 | 业界主流（推断） | 本仓改前 | 本批之后 |
|---|---|---|---|
| recency 起算 | 记忆系统：访问时刻、建立时即置为当时；检索引擎：文档创建 / 修改时间 | 只有访问时刻；新行无加成（批 N 八级之前配了 embedder 时有偶然的出生加成） | 访问、创建、修改取最晚者 |
| 检索命中是否刷新近因 | 记忆系统刷新；检索引擎无此概念 | 刷新（异步回写） | 不变 |
| 检索时的额外写 | 无 | REST 回表多一次同步 UPDATE | 去掉 |
| 保留期豁免的归属 | 不适用 | 任何人的引用都能豁免 | 只认属主自己库里的引用 |

## 六、执行轨迹与门

**A/B 行为门（2026-12-20；LoCoMo 记忆臂、混合态、SQLite；规则预登记在 §四 第 2 条与 SDD 账本，先于读数落定；读数文件 `/tmp/lt-n9-ctrl/ab/ab-readings.out`、`ab-readings-b0.out`、`ab-explore.out`）**

- 仪器校验先行（09:08）：一条只有写入时间的 active 行、serve 缺省权重（w_r = 0.1）、第一次检索的 explain——A 二进制无 `recency_boost`（final = rrf = 2.1216554）；B 二进制 `recency_boost = 0.09999996`、final = 2.3338208 = rrf × 1.1。
- 语料：播种库 5882 条 / 1973 题，逐题打分 1650 题（323 道被 SQLite 严格口的撇号 400 跳过——既有遗留）；五臂公共题 1650。每臂一份播种库新副本、都清空 `last_accessed_at`；B / B′ 另把 `created_at` / `modified_at` 按落库墙钟序重铺到 180 天。单臂约 2 分 04 秒，五臂 09:09:53–09:20:12 顺序跑，期间不跑 cargo。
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

  噪声尺 = max(|net(A′ 对 A)|, |net(B′ 对 B)|)：k = 5 时 0 / 0、k = 20 时 −1 / 0——同一二进制的两份副本逐题几乎相同（嵌入调用确定、检索稳定）；B′ 对 A′ 的净与 B 对 A 相同（+6 / +10）。

**裁定：采用锚点改动（R-8-10 定稿）。** 两条读数各说一件事：

- **重铺库（B 对 A）**：创建年龄先验本身近似中性偏正——hit@5 +0.36pp、hit@20 +0.55pp。分组读数（按 gold 最新一条的重铺年龄；k = 5 / k = 20 的净）：≤30 天 +7 / +4、31–90 天 +1 / +5、91–180 天 −2 / 0——方向与预期一致、幅度都在随机带内，只记档。
- **新库（B0 对 A）**：hit@5 +2.06pp、hit@20 +1.03pp、MRR@20 +2.10pp——这才是锚点改动的主体收益。改前只有被访问过的行带加成：一次评测里命中回写让先被命中的行此后恒带 ×1.1，从没被命中的行相对吃亏（A 臂跑完仍有 1489 / 5882 行从未被回写）。按题目在本次运行里的先后四等分，B0 对 A 的 k = 5 净增益是 +11 / +10 / +2 / +11——不只在前段。锚点改成三者最晚之后，没被访问过的行按写入时刻也带加成，「先被命中的行恒占优」的反馈环消失（B0 臂跑完被回写过的行 4914，比 A 臂多 521）。持续被检索的记忆库就是这个场景。
- 内置套件 `synth-zh-100`：纯 BM25 与混合态两读数在锚点改动前后逐项相同（纯 BM25 R@5 0.6000 / MRR 0.6000；混合态 R@5 0.8350 / R@20 0.9550 / MRR 0.8081）——全库同龄时改动只是给每行乘同一个常数。

**门与审查链**

（收口时填。）

## 七、后续账

1. 锚点要不要收窄到「内容变化」：现状是任何对行的写（状态迁移、触发器命中、置顶切换）都刷新 recency——按写入时刻算简单且可预期，收到读数说明它有害之前不动。
2. 批 N 八级规格 §七 第 4–8 条不变：`memory_add` 的 `sources` 参数描述、`/status` 对目标行再判 Admin + 留痕、批 N 七级其余条目、网关带身份的分叉、直连提案路径的角色门。
3. 批 N 七级规格 §七 第 2–7 条不变：存量伪造行巡检与批量处置、pending / conflict 画像行口径、画像探测前缀共享、画像轮探测与更新之间的窄窗、畸形 4+ 段 scope。
4. **命中回写的反馈环只消了一半**（§六 B0 对 B 的差）：老行从没被命中过时仍相对吃亏——写入 60 天后加成只剩 0.1·exp(−2) ≈ 0.014，被命中过的行恒 0.1；重铺库里的收益（+0.36pp）因此远小于新库（+2.06pp）。可选的下一步都有旋钮面、要带 A/B：命中回写是否该算「访问」、回写加成要不要打折、`recency_tau_days` 要不要放宽。逐题落盘口（`LINGTAI_EVAL_RETRIEVAL_DUMP`）与五臂配对脚本是现成仪器。
5. （已落）评测仪器两处事实订正已随 Task 5 进 testing 板块 §2.15 / §2.14 的「仪器小记」：记忆臂落库的 `created_at` / `modified_at` 是落库墙钟；异质化段的「每第 3 条触发一次读取」自批 N 八级起已不成立（PATCH 走 `row_for_write` 响读，每行都带访问时刻）——评测源码里那句注释本身没改（不在本批范围）。
6. 直连形态 `memory_search` 的逐命中响读仍在（`crates/lingtai-mcp/src/direct.rs` 里 `self.get(&hit.id)` 回填 DTO，顺带刷新访问时刻——网关形态走 REST `/api/search`，已随本批静默）。改静默前先核直连形态的读权门挂在哪：`get` 是工具层按 id 取行的入口，静默化不得绕过它。批 N 八级规格 §七 第 1 条的 REST 半边自此闭合，直连半边留在这一条。
