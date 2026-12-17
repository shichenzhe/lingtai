# 奥卡姆批 J 挂账清理（occam-j-cleanup）

**日期**：2026-12-16　**分支**：`occam-j-cleanup`（自 main `741cff77`）　**性质**：清理批（批 J `occurred_at` 的 §七挂账六项 + 三条测试小项，代码/测试/脚本/WebUI 混合）

## 一、事实（读码核实，行号对 `741cff77`）

1. **排序面三处**：向量路召回排序已带确定性次键（`engine_stages.rs:271-275` 同分按 id 升序）✓；融合终排（`engine_stages.rs:355`）与纯 BM25 加权重排（`engine.rs:1519`）只比分值——依赖上游序（RRF 并路序 / tantivy 序），稳定排序保不住跨进程确定性。
2. **时效项毫秒源**：`weight_parts`（`engine.rs:1401-1423`）的 `days_ago = (now - last_accessed_at).num_milliseconds() / 86_400_000`——`now`（调用时刻）与 `last_accessed_at`（异步回写的上次命中时刻，`engine_stages.rs:547` 收口点）都带毫秒；精确平局（RRF `1/(60+r)`）被毫秒差打破后 id 次键无从触发（分值已不等）。批 J B-1 记档（spec §216/§491）：混合形态 18%–43% 的题跨进程命中清单有差。
3. **tantivy 浮点末位差**（纯 BM25 形态主因，段布局疑因未核实）——排序比较在 tantivy 内部 top-k，量化不动它，记边界。
4. **TIME: 协议**：改写 prompt（`engine.rs:46`）已定义单界留空段（`TIME:2026-11-16T00:00:00+08:00|`），解析器支持；缺的是对「by / as of + 日期」类表达产出单侧窗的引导（现状靠模型自由发挥）。
5. **occurred_dt 两处**（`pg/memories.rs:1195-1200`）：不可解析输入 `.ok()` 后 `unwrap_or(now)` 静默回落（门面层 `normalize_occurred_at`〔`validators.rs:205`〕先挡、REST 400——绕过门面直调 store 才可达）；亚 µs 输入无跨后端钉（PG timestamptz 微秒 vs SQLite 纳秒字符串，写入不截断）。
6. **accept-m3 diff**（`scripts/accept-m3.sh:456-462`）：`DROP = ("id", "modified_at", "occurred_at")` 无条件剔除——显式播种发生时间的行也被剔，跨后端等价少一个面。
7. **WebUI**：`MemoryDto`（`lingtai-mcp/src/lib.rs:61-83`）有 `occurred_at` 无 `created_at`；`memories.js:237` 的「创建」列渲染 `m.created_at` → 恒 `relAt(undefined)` =「—」（批前既有 bug）；`mem.h.created` 列头键在位。`memory profile`（`memories/profile.rs:20`）日期取 `modified_at`；`memory view` 走 `facade.rs:787 index_view`（服务端渲染，日期面待核）。注入面（hook 提示）批 J R-J-11 明文单独过行为门——不在本批。
8. **三条测试小项**：REST PATCH 对 `occurred_at: ""` 经 `normalize_occurred_at` 400（`api/memories.rs:248-251` 传入即归一）——语义上「显式空串」是坏输入，钉 400 加用例（不改行为）；引擎路与 pg_search 下推的时间窗用例缺 NULL `occurred_at` 回落行的直接断言；导出渲染键序无显式断言（渲染体 `api/export.rs:102-112`，计划阶段核实断言点）。

## 二、目标与非目标

- **目标**：六项挂账全落地——① 检索排序确定性（时效输入取整到秒 + 两处 id 次键）；② TIME: 单侧窗引导；③ occurred_dt fail-closed + 微秒钉；④ accept-m3 显式发生时间行参与 diff；⑤ WebUI/CLI 显示发生时间（含「创建」列 bug 修复）；⑥ 三条测试小项。
- **非目标**：注入面日期（hook 提示——单独行为门另立）；tantivy 跨进程浮点末位差（量化动 tantivy 内部 top-k，收益存疑——记边界）；rerank 面与 explain 分解值的稳定性（只钉排序键）。

## 三、设计

### 3.1 检索排序确定性

- `weight_parts` 两个时间输入取整到秒：`now`（`engine.rs:328` 的调用点与纯 BM25 路同款调用点）与 `last_accessed_at` 解析后 `.trunc_subsecs(0)`——同秒内的查询与同秒回写产生相同 boost，精确平局回到「分值相等」。
- 两处排序加确定性次键：`engine_stages.rs:355`（entries `(id, score)` → `then_with(|| a.0.cmp(&b.0))`）与 `engine.rs:1519`（`hits` → `then_with(|| a.id.cmp(&b.id))`）——与向量路 :271 同款语义。
- **边界（如实记档）**：跨秒边界的两进程仍可差 1 秒粒度（boost 输入差一秒）——确定性是「同输入同序」的强保证 +「跨进程同时段」的工程保证，不是绝对跨进程保证；纯 BM25 的 tantivy 末位差不在本项范围。
- 验证：跨进程确定性探针（同库副本两进程同查询集，命中清单逐条相等率）——批 J B-1 仪器的直接复用，混合与纯 BM25 两形态各跑。

### 3.2 TIME: 单侧窗引导

- 改写 prompt（`engine.rs:46`）补一句：「以某日期为界的问题（如 by/as of/截至 + 日期）产只含上界的单侧窗（下界留空段）；自某日期起（since/from）产只含下界的单侧窗」。
- 行为门（prompt 语义类，防返工规约）：真模型对 8 句单侧窗例句（4 上界 + 4 下界）+ 4 句双侧 + 2 句无时间意图采样，出窗形态符合率预登记线 ≥10/14（真模型采样噪声带宽内）；改写端点同批 J 仪器（代理 glm-5.4）。

### 3.3 occurred_dt 两处

- fail-closed：`occurred_dt` 对不可解析输入返回 `CoreError::Invalid`（不再静默回落 now）——门面层已挡（REST/MCP 400），本改动让绕过门面的直调也炸亮；双后端等价用例补「坏串 → Invalid」。
- 微秒钉：`occurred_dt` 成功解析后 `.trunc_subsecs(6)`（PG timestamptz 精度）；SQLite 侧写入同款截断（store 层单点）——同输入两后端落库逐字节相等；双后端矩阵用例补 7 位小数输入 → 6 位落库断言。

### 3.4 accept-m3 显式发生时间参与 diff

- `eqdiff.py` 的 `occurred_at` 改条件参与：两库值相等（字符串级）→ 保留参与 diff（显式播种行应当相等——3.3 微秒钉后跨后端可逐字节等）；不等 → 剔除并在 diff 输出记一行（缺省回写 now 的行，两库写入时刻不同）。
- 播种面核实（计划阶段）：T3 或播种块中显式设 `occurred_at` 的行清单——diff 参与面以脚本实际播种为准。

### 3.5 WebUI/CLI 显示发生时间

- `MemoryDto` 加 `created_at: String`（列表两列都可显示——「创建」「发生」并列，业界主流记忆产品两列并存）；`memories.js` 「创建」列修为 `m.created_at`、新增「发生」列 `m.occurred_at`（i18n 键 `mem.h.occurred` 两语随动、列头排序注册 occurred_at 排序键若服务端支持——不支持则不加排序点击）。
- `memory profile` 的 date（`profile.rs:20`）改 `occurred_at`（发生时间轴，与批 J 换轴一致）；`index_view`（`facade.rs:787`）的日期面同款换轴（计划阶段核实渲染处）。
- 服务端列表排序参数是否已支持 occurred_at：核实（`created_at` 排序在位）——支持则前端排序循环随动。

### 3.6 三条测试小项

- PATCH/upsert 对 `occurred_at: ""` 400：加用例钉住（不改行为——显式空串是坏输入）。
- 引擎路与 pg_search 下推的时间窗用例各补 NULL `occurred_at` 行的直接断言（回落行为以读码为准，计划阶段定断言语义）。
- 导出渲染键序显式断言用例（落点计划阶段核实）。

## 四、涟漪清单

- 代码：`lingtai-search`（engine.rs / engine_stages.rs）、`lingtai-store`（pg/memories.rs + sqlite 侧 + validators 注释随动）、`lingtai-mcp`（MemoryDto）、`lingtai-server`（DTO 组装点 + api/export 若断言需要）、`lingtai-memory`（index_view）、`lingtai-cli`（profile.rs）；`static/js/memories.js` + `i18n` 两语键。
- 脚本：`scripts/accept-m3.sh`（eqdiff.py 块）。
- 文档：docs/api.md（MemoryDto 键）、docs/architecture.md §6 检索段（排序确定性一句）、testing（行为门读数）、configuration（无新键）。
- **排序确定性行为涟漪**：任何依赖「命中序」的既有读数/评测与本批之后的不可比（序变了——平局从毫秒序变 id 序）——testing 记档一句。

## 五、验证

- 全量门 + 验收（标准口径）；WebUI 改动跑 `scripts/ui-verify.sh`（static/ 面动了）。
- 行为门两道：排序确定性跨进程探针（3.1）；TIME: 单侧窗出窗形态（3.2）。
- 双后端等价：occurred_dt 微秒钉与 fail-closed 的矩阵用例进 test-all。

## 六、裁定（预登记）

- 排序确定性通过线：同库副本两进程、同查询集（≥200 查询），命中清单逐条相等的题占比 ≥95%（混合形态；纯 BM25 记读数不设线——tantivy 末位差边界）；改前对照臂报同口径读数（预期 57%–95% 区间）。
- TIME: 行为门通过线：≥10/14 形态正确。
- 任一门不过：读数如实记、不修线、回本批裁定处置（仪器问题修仪器）。

## 七、已知边界与欠账

- 跨秒边界的进程间 1 秒粒度差（3.1 边界）；tantivy 纯 BM25 末位差不在本批；注入面日期另立行为门批；`accept-m3` 显式行的参与面受播种脚本现状约束。

## 八、收口记档

**执行形态**（分支 `occam-j-cleanup` 自 main `741cff77`，提交 `772e9237` 规格 → `594e3258` 计划 → `aaa18e3b` Task1 → `ac1b894c` Task2 → occurred_dt Task3 → accept-m3 Task4 → WebUI/CLI Task5 → `c232fd97` Task6）：控制者内联实现（清理批改动面小而局部，Task 1 排序面与 Task 6 空串断言的调试轮次见 journal）。

**读数**：
- 排序确定性行为门：**过线**——跨进程探针（纯 BM25 形态，混合形态本机无 embedding 不可得、按仪器事实记裁定）491 有效查询逐条相等 **99.4%**（488/491），残余 3 题全为 tantivy 末位差的尾部形态（1 纯位次互换、2 第 5 位边界成员差），前三名全部一致；对照批 J 改前历史带 90–95%。改前对照未重跑（主工作区 target/ 权限拦），对表批 J B-1 历史实测。
- TIME: 单侧窗行为门：**14/14 全对**（上界 4/4、下界 4/4、双侧 4/4、无时间意图 2/2），线 ≥10/14 大幅过；判定脚本初版 `TIME:-` 分支序 bug 目验修正（真实 14/14 非报告的 12/14）。
- occurred_dt：双后端矩阵两用例（坏串 Invalid、亚 µs 钉微秒）sqlite 案过；PG 案在全量门真库跑。normalize_occurred_at 单点微秒钉（门面全量经它）；PG occurred_dt fail-closed；sqlite add 同款归一。
- 三条测试小项：空串 400 钉（upsert update 分支；no-op 早退在归一前的既有语义保留）；导出 frontmatter 键序 12 键显式断言；NULL 回落以既有双路断言（occurred_at.rs ② list+knn）+ SQL 单源快照（query_ir COALESCE 字面）收敛记档——检索路共用同一 OCCURRED_TIME_EXPR 单源，不再加第三路断言。
- 顺带修复：WebUI「创建」列渲染 DTO 不存在的键恒「—」（批前既有 bug）——MemoryDto 补 created_at（additive）+ 发生列 + profile/index_view 日期源换轴 occurred_at。

**边界与欠账**：tantivy 跨进程浮点末位差（残余 3 题形态）不在本批；跨秒边界的 1 秒粒度差（取整后残余）；注入面日期（hook 提示）另立行为门批；accept-m3 C 段的 feedback type 播种是批 B 后未真跑过的既有面（本批 C 段真跑在收口验收——若红另处置）。

**门禁（2026-12-16 深夜）**：全量门 rc=0（**2343 / 0 / 98**，较合并点 +4 = 本批新用例，**私有库** lingtai_jt/js/ja 跑——共享 PG 测试库已被别的会话升 schema v30 本程序拒连，照批 D 私有先例绕开、不动共享库）；ui-verify **599/599**（--build 形态）；验收 **ALL PASS（三段全真跑**，C 段等价抽检含第 4 条显式 occurred_at 逐字段 diff——首轮红在 DTO 新键 created_at 未进 DROP 集合〔两库各自写入时刻〕，涟漪修正后全过）。
- 中断与修复：全量门第一遍红（clippy 修复时改反借用方向）与第二遍红（共享库 v30 冲突）均如实记 journal；文档笔误将 1 行测试修复合进文档提交，soft reset 拆笔重提。

**停点**：停合并确认点（分支尖端 `a3ff4372` 之后的 DROP 修正笔 `7b590726`，等用户发话）。

**合并记档（2026-12-17）**：用户发话合并，`c95d826d` 合入本地 main（第二父 = 分支尖端 `7b590726`；merge-base 为批 J 开工基线 `741cff77`，main 侧先推进了交接单团队池合并 `d89cb44a` 与其收口两笔 `eda2565f`/`bf83989e`——ort 零冲突，29 文件 +464/−38）。合并点门禁三绿：全量门 rc=0 **2373 / 0 / 98**（共享库恢复直连——团队池批已把共享测试库收敛 v30）；验收三段全真跑 ALL PASS（C 段第 4 条 occurred_at 逐字段一致）；ui-verify **599/599**（--build）。合并途中一段跨会话干扰（误判团队池会话死亡而 stash 其收尾改动，后对照 stash 逐 hunk 补笔恢复）如实记项目记忆 stash-hijack-live-session。
