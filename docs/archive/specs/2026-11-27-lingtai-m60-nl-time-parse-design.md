# M60：NL 时间解析（T-1）——search 查询改写时间档 设计 spec

- **日期**：2026-11-27
- **领取**：T-1（backlog 第三梯队）；监督会话自领（M58 收口后续领）
- **基点**：main bf10ad7
- **量级**：小（core 改写函数 + serve 带外透出 + 测试；CLI/MCP/迁移零改动）
- **业界参照**：Mem0 temporal reasoning（检索管道内 LLM 解析时间表达为过滤条件）；mcp-memory-service（本地 NL 规则解析——覆盖有限，未采）

## §0 裁定表（R-M60-N）

| # | 裁定 | 依据/成本 |
|---|---|---|
| R-M60-1 | 改写器单次调用**双产物协议**：首行关键词（原语义），次行 `TIME:<RFC3339>|<RFC3339>`（闭区间）或 `TIME:-`（无时间意图） | 零额外延迟（搭既有 LLM 调用顺产）；业界 Mem0 同为管道内解析 |
| R-M60-2 | **fail-open 解析**：次行缺失/格式错/区间倒挂（since>until）→ 时间档弃用、关键词照用；改写整体失败仍回落原查询（M17 哲学不变） | 检索永不因时间解析失败而失败 |
| R-M60-3 | **零漂移门**：`query_rewrite` 关（缺省）不调 LLM，行为逐字节不变；开着的用户首行产物语义同旧（关键词改写），时间档为 additive 能力 | 改写产物本就是 LLM 输出非契约；prompt 常量演进不构成漂移 |
| R-M60-4 | **显式优先**：解析出的 TimeRange 仅在 `f.time` 为 None 时回填（`hybrid_search_inner` 内部 merge）——REST 显式 `since`/`until` 在场即自动优先 | 用户显式参数是强意图；实现点上无需分支判断 |
| R-M60-5 | **时区锚 = 服务器本地时区 now**：改写调用点构造 `now`（RFC3339 带偏移）注入 prompt；产物按 RFC3339 带时区输出，归一复用 `normalize_bound`（UTC 定宽） | 灵台无用户时区概念；归一与 TimeRange 既有通道同源 |
| R-M60-6 | 时间窗生效面 = filter 行级（`MemFilter.time`）：M13/M48 over-fetch 触发面（`time.is_some()`）自动吃；纯 BM25 降级路同 filter；`query_rewrite_roads=both` 时首行文本照喂两路、时间窗只进行级过滤 | 零新参数零新路径 |
| R-M60-7 | **带外呈现 additive（与 rewritten_query 同面）**：`ExplainOutcome` 加 `rewritten_time: Option<TimeRange>`；仅 REST explain 口顶层透 `rewritten_time`（缺席不出现，与 `rewritten_query` 同款 skip——非 explain 口现状归一丢带外，维持）；**MCP mem_search 响应不加键**（面现状：不透 rewritten_query，保持零变化）——时间档在 MCP 面静默生效于过滤行为 | MCP wire additive-only（此处完全不动）；REST additive 键自由 |
| R-M60-8 | 不设新配置键：`query_rewrite` 开 = 新协议生效（时间档随改写开） | 服务端内部件；独立键徒增配置面 |
| R-M60-9 | **改写点前移**：`rewrite_for_bm25` 从两路各自调用（embedder-None 早退路/主路）合并为一处，提前至 status 早退之后、prefilter/recall 窗口判定之前；时间档 merge 进 filter 后再判 over-fetch——时间档享受 M13 窗口（否则时间过滤后候选不足 limit） | status 早退仍先行（R-M17-7 空结果不烧 LLM 不破）；前移后两路共享一次改写，无新增 LLM 烧点（prefilter 判定纯计算无 Err 面）；带外 Some 判据同源不变 |

## §1 问题

「上周的部署记录」「三天前讨论的方案」类时间限定查询，当前改写器只产关键词——时间语义丢失，命中集被全时段稀释。`MemFilter.time`（since/until 闭区间）与过滤管道（M13 预过滤窗口）现成，缺的是 NL→区间的解析通道。

## §2 方案

```
用户查询 "上周的部署记录"
   │
   ▼ rewrite_for_bm25（prompt 升级为双产物协议 + now 注入）
"部署记录\nTIME:2026-11-16T00:00:00+08:00|2026-11-23T00:00:00+08:00"
   │
   ├─ 首行 → clean_rewrite（原语义）→ BM25/both 路
   └─ 次行 → parse_rewrite_time（严格验+归一 UTC）→ f.time None 时回填 → 行级过滤
                                    └ 失败 → 弃时间档（关键词照用）
```

### 改动面

| 文件 | 改动 |
|---|---|
| `crates/lingtai-core/src/lib.rs` | `REWRITE_SYS_PROMPT` 升级为 `rewriter_sys_prompt(now)` 函数（首行语义逐字保留，尾部追加时间协议段+now 锚）；`rewrite_for_bm25` 前移合并（R-M60-9）返回 `(Option<String>, Option<TimeRange>)`；新增 `parse_rewrite_time`（严格解析+倒挂拒绝）；`hybrid_search_inner` 返回三元组（+`Option<TimeRange>`）、时间档 merge（仅 f.time None 时）先于 prefilter 判定；`ExplainOutcome` 加 `rewritten_time`；改写 max_tokens 64→96（时间行占额） |
| `crates/lingtai-core/src/backend.rs` | `TimeRange::from_rewrite_pair(Option<&str>, Option<&str>) -> Option<Self>` pub 构造器（normalize_bound 不裸提；归一+倒挂拒绝） |
| `crates/lingtai-serve/src/api.rs` | explain 口透出顶层 `rewritten_time`（skip-None，rewritten_query 同款） |

### 协议细节（实现与测试的权威口径）

- 次行格式：`TIME:` 前缀（大小写敏感）+ `<since>|<until>` 两段竖线分隔，各段 RFC3339 **必须带时区偏移**（沿用 normalize_bound 的强制）；单界表达（只有上界/只有下界）→ 允许空段：`TIME:|<until>` / `TIME:<since>|`；`TIME:-` = 显式无时间意图。
- 非法形态（前缀不符/缺竖线/任一段非法 RFC3339/缺时区）→ 弃时间档；`since > until` → 弃时间档（倒挂不可信）。
- 首行缺失（LLM 只回了时间行）→ 关键词回落原查询（clean_rewrite None 路径已有）。
- 多于两行 → 只取前两行（LLM 啰嗦容错）；次行之后内容忽略。
- 时间语义本身（「上周」= 自然周还是滚动 7 天）由 LLM 按 prompt 指示「按自然语言惯用语义换算」自判——服务端不做语义裁定，只验形态。

## §3 测试设计

1. **协议解析单测矩阵**（core）：双段合法/`TIME:-`/缺次行/前缀错/缺竖线/非法 RFC3339/缺时区/区间倒挂/单界空段×2/只有时间行无关键词/多行容错。
2. **merge 优先级单测**（core）：f.time 已有（显式）→ 改写时间不覆盖；f.time None → 回填。
3. **mock 改写器 e2e**（core 集成测试，沿既有 mock rewriter 形态）：产时间行 → 旧时间外记忆被过滤 + 带外 `rewritten_time` 呈现；产 `TIME:-` → 无过滤 + 带外 None。
4. **零漂移**：query_rewrite 关 → 既有全部测试不改照绿（缺省路径不触新协议）。
5. **REST 带外**（serve 测试）：explain 口改写发生且时间档在场 → 顶层 `rewritten_time`；时间档缺席 → 键不出现（skip-None）。

## §4 边界与不做

- **不做**本地中文时间规则库（上周/昨天/上个月 正则族）——覆盖有限维护重，LLM 管道已在。
- **不做**用户时区（请求头 per-user 时区）——灵台无此概念，服务器时区锚（R-M60-5）。
- **不做** MCP 响应键/参数（R-M60-7：MCP 面零变化）。
- **不做** CLI 新旗标/子命令；迁移零新增；计数零变化（路由 45/handler 54/CLI 19/MCP 8）。
- transcripts 面 as-of（M57）与检索时间过滤正交，不联动。
- 相对时间漂移：改写发生时刻与检索执行同请求内（now 注入到出结果毫秒级），无跨请求漂移面。

## §5 风险

| 风险 | 处置 |
|---|---|
| LLM 不守协议（次行乱写） | fail-open（R-M60-2）+ 解析矩阵测试锁 |
| 时间窗过窄致空结果 | 带外 rewritten_time 呈现使过滤可解释（用户可见为何空）；prompt 指示「时间表达模糊时宁可放宽区间」 |
| prompt 变化影响既有改写质量 | 首行语义与旧指令逐字保留（只在尾部追加时间协议段）；A 组改写收益面（+7.6%）不回归——既有 rewriter 单测锁首行行为 |
| normalize_bound 复用面 | 经 TimeRange 新构造器包一层（不裸提 pub），pub 面最小 |
