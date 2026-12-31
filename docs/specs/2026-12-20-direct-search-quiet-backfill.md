# 检索回表冗余响读的收尾：直连 `memory_search` 回填改静默读（批 N 十级）

> 状态：已合入本地 main（2026-12-20，合并提交 `73b0db00`，父 = main `e225cb94` + 分支尖端 `9f9e4e5b`；未推送；合并点收口记档见 §五「合入记档」）。2026-12-20 开工并收口，基线 main `e225cb94`，分支 `direct-search-quiet-backfill`，代码尖端 `445bbcc3`，实施计划 `docs/superpowers/plans/2026-12-20-direct-search-quiet-backfill.md`；验收口径见 §四，门读数与审查链见 §五，后续账见 §六。
>
> 起因：批 N 八级规格 `2026-12-19-authz-before-side-effects.md` §七 第 1 条（检索回表逐命中响读的冗余——REST 两处已随批 N 九级闭合）与批 N 九级规格 §七 第 6 条（直连半边留给下一批）。仓库主人 2026-12-20 对批 N 九级的收口报告答「继续」——合并放行、接着清后续账，这一条是其中唯一直接可做的代码项。

## 一、事实（落笔前逐一核过；行号取自基线 main `e225cb94`）

1. 直连形态 `crates/lingtai-mcp/src/direct.rs` 的 `search_as`（`:502`）：取数口是 `self.lt.hybrid_search_outcome(query, &filter, view, 20)`；命中后 `for hit in hits { if let Some(dto) = self.get(&hit.id).await? { out.push(dto) } }`（`:551–555`，注释写明「顺带刷新 last_accessed_at」）。`DirectBackend::get`（`:627`）= `self.lt.get(id)`——响读，会写 `last_accessed_at`。引擎在检索内部已对同一批命中行做过一次异步回写（`touch_hits_async`），所以直连面每条命中多一次同步写。
2. 改静默不影响 wire：回填产物 `MemoryDto`（`to_dto`，`direct.rs:356`）不带 `last_accessed_at`。
3. **读权门不在回填里**：工具层 `memory_search`（`crates/lingtai-mcp/src/lib.rs:897`）先 `authorize_scope(p.scope, &guard, Role::Reader)`，再把 `guard.scope_view()` 交给后端；`search_as` 把它作为 `view` 传给 `hybrid_search_outcome`。行级可见性在引擎的检索过滤里判——非超管身份得到 `ScopeView`（`crates/lingtai-identity/src/guard.rs:315`），超管与无鉴权为 `None`（全可见）。`DirectBackend::get` 自身不判任何权。回填取到的行都是引擎按调用方的视图过滤过的命中，回填改静默读不改变谁能看到什么。
4. 回填不复判 scope（既有性质，本批不动）：检索时刻判过可见性之后、回填取行之前，行可能被迁 scope——改前的响读同样不复判，REST 面的 `hit_rows`（`crates/lingtai-server/src/api/search.rs:536`）也不复判。
5. 现成的静默读口：后端契约 `MemoryBackend::get_quiet`（批 N 八级加；直连形态 = `self.lt.store.get_memory_quiet(id)`，`direct.rs:632`）。
6. 全仓响读调用位清点（生产代码 **17 处**；落笔时的初版写「16 处」且枚举不全——扫描脚本的四个模式漏了三处真实调用位、又把一处测试断言字符串算了进去，整分支终审 Minor 1 订正，控制者独立重扫〔`.get(` / `::get(` / `get_memory(`〕核对一致；下列位置只写文件与符号，行号随提交漂移）：**消费位 10**——REST 单条 GET 缺省分支与写面取行门 `row_for_write`（`api/memories.rs`；有读 / 写权的取行算访问）、工具层判权后的 `memory_get`（`lingtai-mcp` 的 `lib.rs`）与 `source_view` 下钻 `touch_pointees`（同文件；有意触被指向行）、直连提案门 `gated_target` 与 `DirectBackend::source` 取持有行（`direct.rs`）、网关形态的 `source` 取持有行（`rest.rs`）、CLI `memory get`（`cli/commands/memories/get.rs`）、评测的 adopt 注入（`eval/mod.rs`）与语料异质化（`eval/seeding.rs`；两处都有意触访问时刻）；**读口实现与委托 7**——`DirectBackend::get`（`direct.rs`）、网关 `get_quiet` 对 `get` 的委托（`rest.rs`；批 N 八级 §七 第 7 条的已知边界）、`Lingtai::get`（`facade.rs`）、`MemoryService::get`（`service.rs`）、`MemoriesRef::get_memory`（`views.rs`）、两后端的桥接（`sqlite/backend_bridge.rs`、`pg/backend_bridge.rs`）。全仓写 `last_accessed_at` 的 SQL 只有 `get_memory` 与 `touch_accessed` 各两后端一份；dream 的相似检索走 `bm25_search`，不触。**没有别的回表冗余**。
7. REST 面的同款做法（批 N 九级，`search.rs:536` 起）：回表抽成 `hit_rows`（逐命中 `get_memory_quiet`，行不在场跳过）；单元用例手工构造 `SearchHit`、不经引擎——不与异步回写赛跑；源码标记断言守逐调用位；端到端用例只锁正向（命中后访问时刻在预算内由回写落库）。

## 二、设计

1. `search_as` 的回填抽成 `DirectBackend::hit_dtos(&self, hits: &[SearchHit]) -> Result<Vec<MemoryDto>>`：逐 id 经 `get_quiet` 回填，行不在场跳过、顺序同命中序——与 REST 面 `hit_rows` 同口径。
2. 用例（三处各锁一件事）：
   - **单元**（`direct.rs` 的测试模块，不经引擎）：建两行 → 手工构造命中（含一个不在场的 id）→ `hit_dtos` → 断言顺序与跳过、全部不在场 → 空集、两行的 `last_accessed_at` 仍为空。这是「回填是静默读」的确定性证据。
   - **源码标记**：`search_as` 恰经 `self.hit_dtos(&hits)` 回填一次（逐调用位守卫），且 `direct.rs` 生产段里三种响读拼写（`.get(` / `::get(` / `get_memory(`——后端契约与门面的 `get`、store 的 `get_memory`；静默读口 `get_quiet(` / `get_memory_quiet(` 不落在其上）的命中数恰为已知的三处 `self.lt.get(`：提案门 `gated_target` 取目标行、契约 `get` 的实现、`source_view` 取持有行；另一个写者 `touch_accessed(` 零出现（只属于引擎的命中回写）；`#[cfg(test)]` 项恰两个（两个测试模块都在文件尾——生产段中间插 cfg(test) 项会让它之后的生产代码脱检）。REST 面 `api/search.rs` 的同款断言一并对齐：测试模块之前的源码里这四种拼写零出现。〔执行期演训三版。初版只守 `self.get(&hit.id)` 一个字面串——变异「保留 `hit_dtos` 调用、另加一轮逐命中响读」存活（Ruling R-10-3；任务审查 Minor 1 同时点到）。第二版按 `search` / `search_as` / `hit_dtos` 三个函数体截取守 `.get(`——整分支终审 Important 1 指出 `get_memory(` 拼写不在其上（修前实测存活；UFCS 的 `::get(` 同理）；补上三种拼写与两道截取自检（`896c4af0`）之后，我配的变异「响读落在多行原始字符串之后」仍存活——字符串里的 `}` 恰好抵消函数体未闭合的 `{`。第三版改成按生产段计数（Ruling R-10-4）——不依赖截取，响读挪进辅助函数、落在原始字符串之后、换拼写都抓得到；代价是直连面将来合法新增响读位时要改计数（那正是该过目的改动），生产段的注释里不能出现这些拼写，与读记忆无关的同名取值（映射的同步 get）会误红。定向复审之后清单再加一项（检索路径不得自己调 `touch_accessed`——另一个写者），并加一道生产段切分断言（`#[cfg(test)]` 项恰两个）：切分点若被挪到最后一个响读位之后，其后的生产代码脱检而三个计数照过——两条各有修前存活的变异实证（§五）。〕
   - **端到端正向**（新测试目标 `crates/lingtai-mcp/tests/search_recency.rs`）：建行 → 置 active → 检索之前访问时刻为空（前置断言——没有它，等待循环在回写失效时一步不入、照样转绿）→ `search` 命中（夹具自证）→ 10 秒预算内访问时刻落库（引擎的命中回写）。
3. 文档两语：architecture「谁写 `last_accessed_at`」一条（直连面由「仍多写一次」改成「已静默」）；api 的 MCP `memory_search` 条目补一句；frozen-contracts 加第 19 条（wire 零变化的一处形状不变的行为变化，闭合第 17 条 (c) 与第 18 条 (b) 点名的冗余）；批 N 八级规格 §七 第 1 条、批 N 九级规格 §七 第 6 条标「已闭合」；里程碑两语新行；testing 校准句。

## 三、边界

- 不动 wire、配置、读权门与检索排序；不碰网关形态（`RestBackend::search` 走 REST `/api/search`，已静默）。
- REST 面只动同款源码标记断言（`api/search.rs` 的测试模块，纯测试）；`hit_rows` 的实现与两个应答分支不动。
- 守卫是文本计数、不是安全边界。计数看不到的三种形态：响读经 `direct.rs` 之外的新方法间接发生（门面新增一个响读方法、检索路径去调用它）；从检索路径调 `direct.rs` 里既有的响读包装（`source` / `gated_target`——调用位不带三种拼写）；补偿式改动（加一处响读、同时拿掉一处既有的，计数不变）。行为级守卫（计数包装 + `Lingtai::open_with_backend`，断言一次直连检索不触发 `get_memory`——数的是一次检索里 store 被响读了几次，三种形态都盖得住）本批不做：store 契约 126 个方法，仓内已有三处手写的全转发包装（`lingtai-graph/tests/graph_hits.rs`、`lingtai-mcp/tests/direct.rs`、`lingtai-memory/tests/hybrid.rs`，各约 1,200 行、逐个转发 126 个方法），契约扩形时每处都要随动，再加一处只为一条断言不划算；记后续账（§六 第 1 条）。
- 不动 `source_view` 的下钻响读（下钻算被指向行一次访问，有意为之）。
- 回填不复判 scope（§一 第 4 条）。
- 不做：网关形态带非超管身份时的 `get_quiet` 分叉（批 N 八级 §七 第 7 条）、直连提案路径的角色门（同 §七 第 8 条）。

## 四、验收

- 单元 / 源码标记 / 端到端三条用例先红后绿（红点：实现之前 `hit_dtos` 不存在；源码标记在回填仍是响读时不成立）。
- 变异全部被杀（最终尖端上二十二条，清单与判决见 §五）。计划四条：回填改回响读（单元红）；`search_as` 绕过 `hit_dtos` 内联响读（源码标记红）；行不在场改成报错（单元红）；顺序反转（单元红）。执行期追加十八条——回填改回响读的换写法形态一条（单元红；初版源码标记抓不到，静默性的证据由不经引擎的单元用例独立承担）；直连面清单红七条（M2b 保留 `hit_dtos` 调用、另加一轮逐命中响读——初版守卫下存活；M2c 委托入口里加响读；M2d store 层拼写 `get_memory(` 与 M2e UFCS 拼写 `::get(`——补三种拼写之前存活；M2g 响读落在多行原始字符串之后——截取式守卫下存活；M2h 响读挪进辅助函数；M2i 检索路径直接调另一个写者 `touch_accessed`——补该项计数之前存活）；直连面切分断言红两条（M2k 切分点挪到最后一个响读位之后、其后再加一处响读——三个计数照过，补切分断言之前存活；M2j 把 cfg(test) 项插在三处响读位之前——补之前就杀在计数断言上〔计数归零〕、之后红在切分断言上，证不了切分断言独力的洞）；REST 面标记红三条（M6 `.get(`、M6b `get_memory(`、M6c `touch_accessed`——补该项计数之前存活）；端到端红一条（M5 纯 BM25 路的引擎命中回写去掉——证端到端用例不是空锁）；两后端专项用例红四条（M7a / M7b `get_memory_quiet` 改回响读的SQLite 臂与 PG 臂——杀在返回值断言；M7c / M7d 改成「原样读、再回写」的 SQLite 臂与 PG 臂——杀在落库值断言）。端到端用例对「回填静默 / 响读」没有判别力（响读与引擎回写在 store 上的痕迹相同）——回填类变异下它照样绿，只锁正向。
- 全量门四段 ALL PASS；较上一校准净增 4 例、测试目标 +1。ui-verify 与 accept-m3 不重跑（`static/`、Web 路由文件、`scripts/`、`integrations/`、配置示例、`Cargo.toml` / `Cargo.lock` 对基线零 diff）。

## 五、门与审查链

- TDD：实现之前 `hit_dtos` 不存在（E0599 两处）→ 只加方法、不动调用位（单元用例绿、源码标记红）→ 改调用位（lib 两条绿）；端到端用例先因计划逐字代码里的 `Duration::from_ms` 编译红（订正为 `from_millis`）后绿。
- 全量门（`scripts/test-all.sh`，最终代码尖端 `445bbcc3`；其后的提交只动文档、没有用例读取 `docs/`）：**2507 / 0 / 101**，ALL PASS，571 秒。起跑瞬间宿主 load1 读数 90.5（门头 WARN——刚跑完变异批，随后回落；全程无假红）；门头另有「PG 测试实例残留外部连接」WARN——门后只读查到的是 `lingtai_ui` / `lingtai_m73pg` / `lingtai_m82p` 库上的空闲连接（别的会话或工具的），前两次门同型。此前的两次读数（同一个门）：修复波次之前的代码尖端 `dcbc3127` 上 2506 / 0 / 101（784 秒，load1 约 6.0），修复波次之后、定向复审尾项之前的代码尖端 `768c0d32` 上 2507 / 0 / 101（720 秒，load1 约 7.0）（后一次与这一次的逐目标结果行去掉用时后逐行相同）。较上一校准（2503 / 100）净增 4 例、测试目标 +1：mcp lib 单元用例两例（回填静默读、源码标记守卫）、mcp 新测试目标 `tests/search_recency.rs` 一例（直连命中回写的正向锁）、store lib 的两后端用例一例（`get_memory_quiet` 不写访问时刻）。ui-verify 与 accept-m3 不重跑：`static/`、Web 路由文件（`ui.rs` / `auth.rs` / `oauth`）、`scripts/`、`integrations/`、配置示例、`Cargo.toml` / `Cargo.lock`、`environments/` 对基线零 diff。
- 变异核验（最终尖端 `445bbcc3`，二十二条全 killed；判决文件 `/tmp/lt-n10-ctrl/mut/verdicts-445bbcc3.out` 二十一条 + `verdicts-445bbcc3-M2k.out` 一条，基线 `baseline-445bbcc3.out` 三条全绿；判决口径：点名用例至少一条 FAILED = killed）：

| 变异 | 落点 | 杀点 |
|---|---|---|
| M1 回填改回响读 | `hit_dtos` | 单元 + 清单 |
| M1b 换写法的响读（直连形态响读的实现写法） | `hit_dtos` | 单元 + 清单 |
| M2 绕过 `hit_dtos`、内联响读（改前的形态） | `search_as` | 清单 |
| M2b 保留 `hit_dtos` 调用、另加一轮逐命中响读 | `search_as` | 清单（初版守卫下存活） |
| M2c 委托入口里加响读 | `search` | 清单 |
| M2d store 层拼写 `get_memory(` | `search_as` | 清单（第二版守卫下存活） |
| M2e UFCS 拼写 `::get(` | `search_as` | 清单（第二版守卫下存活） |
| M2g 响读落在含 4 空格 `}` 的多行原始字符串之后 | `search_as` | 清单（第三版守卫下存活） |
| M2h 响读挪进辅助函数 | 固有块 + `search_as` | 清单 |
| M2i 保留 `hit_dtos` 调用、另调另一个写者 `touch_accessed` | `search_as` | 清单（修前存活） |
| M2j cfg(test) 项插在三处响读位之前 | `direct.rs` 模块级 | 切分断言（修前已杀在计数断言上——计数归零） |
| M2k 切分点挪到最后一个响读位之后、其后再加一处响读 | `source` | 切分断言（修前存活） |
| M3 行不在场改成报错 | `hit_dtos` | 单元 |
| M4 顺序反转 | `hit_dtos` | 单元 |
| M5 纯 BM25 路的引擎命中回写去掉 | `engine.rs` | 端到端（证它不是空锁） |
| M6 REST 面：保留 `hit_rows` 调用、另加一轮响读 | `api/search.rs` | REST 面标记 |
| M6b REST 面：同款换 `get_memory(` 拼写 | `api/search.rs` | REST 面标记（第二版守卫下存活） |
| M6c REST 面：保留 `hit_rows` 调用、另调另一个写者 `touch_accessed` | `api/search.rs` | REST 面标记（修前存活） |
| M7a `get_memory_quiet` 改回响读（SQLite 侧） | `sqlite/memories.rs` | 两后端用例的 SQLite 臂——返回值断言 |
| M7b 同款（PG 侧） | `pg/memories.rs` | 两后端用例的 PG 臂——返回值断言 |
| M7c `get_memory_quiet` 改成「原样读、再回写」（SQLite 侧） | `sqlite/memories.rs` | 两后端用例的 SQLite 臂——落库值断言 |
| M7d 同款（PG 侧） | `pg/memories.rs` | 两后端用例的 PG 臂——落库值断言 |

  「清单」= 直连面的源码标记用例（生产段三种响读拼写与 `touch_accessed(` 的命中数）；「切分断言」= 同一用例里先执行的「`#[cfg(test)]` 项恰两个」；「单元」= 不经引擎、手工构造命中的 `hit_dtos` 用例；「端到端」= `tests/search_recency.rs`（只锁正向——回填类变异 M1 / M1b / M2 / M2b / M2c / M2d / M2e / M2g / M2h / M2i 下它照样绿，这是预期：两条写路径在 store 上的痕迹相同）。端到端用例的夹具环境没有 embedder，走纯 BM25 路，回写点在 `pure_bm25_weighted`。
- 定向复审之后新加断言的修前实测（修前尖端 `fbcc54ab`——测试代码同 `768c0d32`；`verdicts-before-445bbcc3.out`，基线 `baseline-before-445bbcc3.out` 三条全绿）：M2i / M2k / M6c 修前存活、修后被杀——两条新计数与切分断言各自堵住一个修前存在的洞。M2j 修前已 killed（杀在计数断言上：cfg(test) 项落在三处响读位之前、生产段计数归零），修后红在切分断言上只因为那条断言先执行——证不了切分断言独力的洞，所以另配 M2k（切分点挪到最后一处响读位 `source` 之后、其后再加一处响读；离线复算两个尖端上三个计数都是 3 / 0 / 0、`hit_dtos` 调用 1，只多一个 cfg(test) 项；读数 `/tmp/lt-n10-ctrl/mut/offline-counts-M2k.out`）。M7c 首轮是变异体自身没编过（`verdicts-445bbcc3.full.out` 里的 COMPILE_ERROR 行——变异体里块内 `.map_err(Into::into)` 的目标类型推不出来），修正变异定义后重跑。
- 守卫的演训（四版，前三版都是被自己配的变异量出洞才改的）：初版只守 `self.get(&hit.id)` 一个字面串——尖端 `344f2293` 上 M2b 存活（R-10-3；任务审查 Minor 1 同时点到）；第二版按三个函数体截取守 `.get(`——尖端 `da42596d`（代码同 `dcbc3127`）上 M2d / M2e / M6b 存活（整分支终审 Important 1 及其同类）；第三版补三种拼写与两道截取自检（`896c4af0`）——M2g 存活（原始字符串里的 `}` 恰好抵消函数体未闭合的 `{`，「花括号平衡」自检不红）；第四版改成按生产段计数（R-10-4，`768c0d32`）——十六条全杀。定向复审之后清单再加一项并补切分断言（`445bbcc3`）——二十二条全杀。
- 审查链：任务审查（sonnet）Approved（0 Critical / 0 Important / 1 Minor）→ 守卫加强（R-10-3）→ 整分支终审（opus）With fixes（0 Critical / 1 Important / 7 Minor）→ 修复波次：代码 `896c4af0` + `768c0d32`、文档 `fbcc54ab` → 定向复审（opus）：全部发现已处置、无新的 Critical / Important——Important 1 与 Minor 1–7 全部闭合（Important 1、Minor 5、Minor 7 有变异读数实证，Minor 1–4、6 对码核实）。修复 diff 里的新问题五条都是 Minor：规格 §三 的规模数字（「约 220 行」，实测各约 1,200 行）、§四 的分项计数差一与两版截取式守卫并版、§三 对剩余漏报面的叙述不全（漏了直接调另一个写者 `touch_accessed` 与调用同文件的响读包装）、§四 的净增数（修复波次多了两后端用例一例）、守卫注释丢了最可能触发的误报提示；范围外观察一条——直连面的生产段切分没有 REST 面那条「测试模块在文件尾」的断言。处置：测试代码 `445bbcc3`（两面计数加 `touch_accessed(`、直连面加切分断言、守卫注释补误报提示；R-10-6），文档 `a89d6c2d`（规格 §二 第 2 条 / §三 / §四）与 `e7e4188d`（切分断言的变异实证补齐）。
- 审查依据对码的纠偏：任务审查报告两处——「`count==1` 抓任何形态的绕过」（对「保留调用、另加一轮响读」不成立）与「M2b 的判别担子已由单元测试承担」（单元用例不经 `search_as`，M2b 下三条用例全绿），它建议的 `self.get(` 模式对 `self.lt.get(` 与 `get_memory(` 同样不敏感；它的业界对标把 PostgreSQL 的 `pg_stat_*` 说成「采样计数器」（终审订正：表 / 索引级的累计计数器、异步刷写）。终审七条 Minor 全部成立；它引的行区间 `tests/direct.rs:1078–1300` 的终点写错（该 impl 到 2303 行），我照抄进规格写成「各约 220 行」、没有量——实测各约 1,200 行（定向复审指出，订正）。修复报告里「`t4-dual.out` 无 skip-warn」的说法读不出来（通过的用例 stderr 被捕获），PG 臂执行的证据是 `M7b.out`（定向复审指出，成立）。
- 裁定（账本 Ruling 的终态，滚动自 SDD 账本）：R-10-1 实现由控制者内联完成、独立性由审查链补；R-10-2 计划逐字代码的编译错订正（`Duration::from_ms` → `from_millis`）；R-10-3 源码标记守卫加强（字面串 → 函数体）、REST 面同款断言对齐；R-10-4 直连面守卫改成生产段清单计数；R-10-5 行为级守卫不做、记后续账（§六 第 1 条；依据里的规模数字订正为各约 1,200 行，裁定不动）；R-10-6 两面守卫清单加另一个写者 `touch_accessed(`、直连面补生产段切分断言（定向复审的新问题 3 (i) 与范围外观察；纯测试，两个生产段今天都是 0 命中；修前实测存活）。
- 可观察的语义差（随终审 Minor 3 写进冻结契约第 19 条与 architecture）：直连面上的访问时刻自此尽力而为——引擎的异步回写落库时才落库，回写失败或进程退出时还在队列里的那次访问会丢（改前请求成功即同步写上）。

### 合入记档（2026-12-20）

仓库主人 2026-12-20 裁定「继续」——对上一报告「停在合并确认点」的放行。合并提交 `73b0db00`（非快进，父 = main `e225cb94` + 分支尖端 `9f9e4e5b`；合并树与分支尖端同树 `3cf0c20e`——原始 git 核过两个 tree 哈希相同，合并前的只读演练 `git merge-tree --write-tree` 给出同一个树）。合并点全量门**不在主工作区重跑，按树等价采纳**：合并树就是分支尖端的树，分支尖端相对实跑门的代码尖端 `445bbcc3` 只多三笔文档提交（定向复审的文档侧尾项 `a89d6c2d`、二次订正 `e7e4188d`、收口记档 `9f9e4e5b`，六个文档文件；`crates` / `scripts` / `Cargo.*` 的树哈希与代码尖端相同，没有任何用例读取 `docs/`），门的代码树 = 代码尖端，所以上面「全量门」一条的读数就是合并点的读数——**2507 / 0 / 101**（571 秒，`scripts/test-all.sh` 四段）与变异二十二条全 killed。ui-verify 与 accept-m3 同理不重跑（`static/`、Web 路由文件、`scripts/`、`integrations/`、`environments/`、配置示例、`Cargo.toml` / `Cargo.lock` 对基线零改动——按完整改动清单核的：仓库根没有 `static/`，按路径名 diff 得 0 不作数）。合并时 main 仍在基线 `e225cb94`（未前进）、两边盘面干净、没有在跑的 cargo；合并后 main 领先 origin 161 笔。未推送（推送单独等令）。


## 六、后续账

1. **文本守卫的剩余漏报面与行为级守卫**：清单式守卫只看 `direct.rs` 生产段的三种响读拼写（`.get(` / `::get(` / `get_memory(`）与另一个写者 `touch_accessed(`，REST 面同款——计数看不到的形态：响读经 `direct.rs` 之外的新方法间接发生（门面新增一个响读方法、检索路径去调用它）；从检索路径调 `direct.rs` 里既有的响读包装（`source` / `gated_target`——调用位不带这些拼写）；补偿式改动（加一处响读、同时拿掉一处既有的，计数不变）。行为级守卫的做法 = 计数包装 + `Lingtai::open_with_backend`，断言一次直连检索不触发 `get_memory`（引擎回写走 `touch_accessed`，断言确定、不与异步赛跑，同时盖住全部拼写与间接形态）。本批不做（R-10-5：store 契约 126 个方法，仓内已有三处手写的全转发包装——`lingtai-graph/tests/graph_hits.rs`、`lingtai-mcp/tests/direct.rs`、`lingtai-memory/tests/hybrid.rs`，各约 1,200 行、逐个转发 126 个方法，契约扩形时每处都要随动）——下一次 store 契约扩形、或把这些包装收成一个共享测试模块时一并做。
2. **`hit_dtos` 必须留在 `DirectBackend` 的固有块**：网关形态的 `get_quiet` 委托 `get`（批 N 八级 §七 第 7 条），并不静默——`hit_dtos` 若上提为 `MemoryBackend` 的缺省方法，网关形态的回填就会变成响读。`get_quiet` 的契约文档已点明「只有直连形态真静默」。
3. **端到端用例对「回填静默 / 响读」没有判别力**（响读与引擎回写在 store 上都只 `UPDATE … SET last_accessed_at`），判别由单元用例与源码标记承担——用例文档已写明。要端到端判别需要 store 层留下可区分的痕迹，或可关掉命中回写的测试开关（批 N 八级 §七 第 1 条提到过）；除非回写语义再动，不做。
4. **信号耐久性**：两个检索面上访问时刻的唯一写者是引擎的 fire-and-forget 回写，进程退出或写失败即丢（每次在途不超过 20 行）。可选后续：serve 的优雅退出路径等一拍在途回写任务（整分支终审的对标差距 1）。
〔2026-12-29 清账回标：已做（清账 ⑤ 组，提交 `cc7f1cdc`）——serve 排空 HTTP 成功后等在途的检索回写归零至多 2 秒（`SearchEngine::wait_touches`），排空超时不再等、最坏停机仍是 10 秒（冻结契约第 29 条；deployment 记停机时长与容器停止宽限期）（清账台账 #77）。〕
5. **读路径上的写放大**（终审对标差距 2、4）：每次检索仍有一次批量 `UPDATE` 落在读请求名下；回表仍是 N 次点查（不超过 20）——引擎手里就有命中行（`by_id`），行随命中带出可让两个面都省掉这 N 次读，但要动 store 契约类型 `SearchHit`。自托管记忆中枢的量级上可接受；要动先量（批 N 九级 §七 第 4 条的 A/B 同前）。
6. 命中即记访问是曝光信号，仓里已有更强的取用信号（`memory_get` / `source_view` 下钻）——批 N 九级 §七 第 4 条已挂账，不重复。

批 N 八级 §七 与批 N 九级 §七 的其余条目不变。

  〔2026-12-31 二轮清账回标：见台账 #74〕