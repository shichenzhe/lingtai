# 检索回表冗余响读的收尾：直连 `memory_search` 回填改静默读（批 N 十级）

> 状态：规格（2026-12-20；基线 main `e225cb94`；分支 `direct-search-quiet-backfill`；实施计划 `docs/superpowers/plans/2026-12-20-direct-search-quiet-backfill.md`；门读数与审查链见 §五）。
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
   - **源码标记**：`search_as` 恰经 `self.hit_dtos(&hits)` 回填一次（逐调用位守卫），且 `direct.rs` 生产段里三种响读拼写（`.get(` / `::get(` / `get_memory(`——后端契约与门面的 `get`、store 的 `get_memory`；静默读口 `get_quiet(` / `get_memory_quiet(` 不落在其上）的命中数恰为已知的三处 `self.lt.get(`：提案门 `gated_target` 取目标行、契约 `get` 的实现、`source_view` 取持有行。REST 面 `api/search.rs` 的同款断言一并对齐：测试模块之前的源码里三种拼写零出现。〔执行期演训三次。初版只守 `self.get(&hit.id)` 一个字面串——变异「保留 `hit_dtos` 调用、另加一轮逐命中响读」存活（Ruling R-10-3；任务审查 Minor 1 同时点到）。第二版按 `search` / `search_as` / `hit_dtos` 三个函数体截取守 `.get(`——整分支终审 Important 1 指出 `get_memory(` 拼写不在其上（修前实测存活；UFCS 的 `::get(` 同理），我加的「花括号平衡」截取自检又被自己配的变异量出洞（原始字符串里的 `}` 恰好抵消函数体未闭合的 `{`）。第三版改成按生产段计数（Ruling R-10-4）——不依赖截取，响读挪进辅助函数、落在原始字符串之后都抓得到；代价是直连面将来合法新增响读位时要改计数（那正是该过目的改动），生产段的注释里也不能出现这三种拼写。〕
   - **端到端正向**（新测试目标 `crates/lingtai-mcp/tests/search_recency.rs`）：建行 → 置 active → 检索之前访问时刻为空（前置断言——没有它，等待循环在回写失效时一步不入、照样转绿）→ `search` 命中（夹具自证）→ 10 秒预算内访问时刻落库（引擎的命中回写）。
3. 文档两语：architecture「谁写 `last_accessed_at`」一条（直连面由「仍多写一次」改成「已静默」）；api 的 MCP `memory_search` 条目补一句；frozen-contracts 加第 19 条（wire 零变化的一处形状不变的行为变化，闭合第 17 条 (c) 与第 18 条 (b) 点名的冗余）；批 N 八级规格 §七 第 1 条、批 N 九级规格 §七 第 6 条标「已闭合」；里程碑两语新行；testing 校准句。

## 三、边界

- 不动 wire、配置、读权门与检索排序；不碰网关形态（`RestBackend::search` 走 REST `/api/search`，已静默）。
- REST 面只动同款源码标记断言（`api/search.rs` 的测试模块，纯测试）；`hit_rows` 的实现与两个应答分支不动。
- 守卫是文本计数、不是安全边界：响读若经 `direct.rs` 之外的新方法间接发生（门面新增一个响读方法、检索路径去调用它），不在这道守卫内。行为级守卫（计数包装 + `Lingtai::open_with_backend`，断言一次直连检索不触发 `get_memory`）本批不做——store 契约 126 个方法，仓内已有三处各约 220 行的手写转发包装，再加一处只为一条断言不划算；记后续账（§六）。
- 不动 `source_view` 的下钻响读（下钻算被指向行一次访问，有意为之）。
- 回填不复判 scope（§一 第 4 条）。
- 不做：网关形态带非超管身份时的 `get_quiet` 分叉（批 N 八级 §七 第 7 条）、直连提案路径的角色门（同 §七 第 8 条）。

## 四、验收

- 单元 / 源码标记 / 端到端三条用例先红后绿（红点：实现之前 `hit_dtos` 不存在；源码标记在回填仍是响读时不成立）。
- 变异全部被杀（最终尖端上十六条，清单与判决见 §五）。计划四条：回填改回响读（单元红）；`search_as` 绕过 `hit_dtos` 内联响读（源码标记红）；行不在场改成报错（单元红）；顺序反转（单元红）。执行期追加十二条：回填改回响读的换写法形态（单元红——初版源码标记抓不到；静默性的证据由不经引擎的单元用例独立承担）；源码标记红七条——保留 `hit_dtos` 调用、另加一轮逐命中响读（初版守卫下存活），委托入口 `search` 里加响读，store 层拼写 `get_memory(` 与 UFCS 拼写 `::get(`（第二版守卫下存活），响读落在多行原始字符串之后（第二版下存活——截取式守卫的洞），响读挪进辅助函数；REST 面两条（`.get(` 与 `get_memory(` 拼写，REST 面源码标记红）；纯 BM25 路的引擎命中回写去掉（端到端红——证端到端用例不是空锁）；`get_memory_quiet` 改回响读的 SQLite 臂与 PG 臂各一条（两后端专项用例红）。端到端用例对「回填静默 / 响读」没有判别力（响读与引擎回写在 store 上的痕迹相同）——回填类变异下它照样绿，只锁正向。
- 全量门四段 ALL PASS；较上一校准净增 3 例、测试目标 +1。ui-verify 与 accept-m3 不重跑（`static/`、Web 路由文件、`scripts/`、`integrations/`、配置示例、`Cargo.toml` / `Cargo.lock` 对基线零 diff）。

## 五、门与审查链

（收口时填。）

## 六、后续账

（收口时填；批 N 八级 §七 与批 N 九级 §七 的其余条目不变。）
