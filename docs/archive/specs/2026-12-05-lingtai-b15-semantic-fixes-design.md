# 批 15：语义正确性修复批（semantic-fixes）设计

> 状态：设计定稿待审。来源：2026-12-05 对抗性架构评审（五方向取证、三路深查：dream
> 错误处理 / 治理审批流 / 可用性边界）。本批回答评审终稿的解法一——**形式投入与语义
> 投入的剪刀差**是评审最终结论，本批只修语义，不做任何结构性重构。

## 0. 背景与定位

评审实证四类结构性缺陷：S1 治理门禁被检索面架空（含文档-实现直接矛盾）、S2 promote
跨信任边界的判定视图≠共享产物错位、S3 dream 自强化回路与静默数据丢失、S4 可用性
静默失败面（零超时转发链/维度漂移灾难路径/无调度回填）。全部有代码行号取证。

本批**不改变任何 crate 结构、不新增 crate、不动依赖红线**。三个子域独立过四段门禁
独立合并（风险隔离）。

## 1. 裁决记录

| 编号 | 裁决 | 日期 |
|---|---|---|
| R-B15-1 | 检索默认命中集仅 Active（显式 status 查询保留；due 扫描对齐；不加可见性配置键） | 2026-12-05 |
| R-B15-2 | 无鉴权形态（auth 链完全不挂）默认注入 AutoReviewPolicy（min_confidence=0.5，TOML 显式配置优先；conflict_floor 缺省不注入） | 2026-12-05 |
| R-B15-3 | promote L2 team 泛化默认人审（L1 不变；配置键可关） | 2026-12-05 |

## 2. 范围

**做**：子域 A 治理语义（A1-A4）、子域 B dream 健壮性（B1-B3）、子域 C 可用性（C1-C3）。

**不做（YAGNI 显式清单，评审记档）**：

| 项 | 理由 |
|---|---|
| pending TTL 自动过期 | 先观察 A2+A4 是否消化积压 |
| pending 检索可见性配置键 | R-B15-1 已裁决不加——两套语义使等价测试面翻倍 |
| CLAUDE.md 减脂 / 双语文档同步守卫 | 文档治理另批 |
| dream 产出质量评测语料 | 独立批（评审解法五） |
| L2 副本纳入 audit 抽查面 | 人审主闸（R-B15-3）落地后观察再议 |
| watch 3-way merge / 备份 I/O 税 / cross_check 0.35 余弦门调优 | 超出本批，评审记档观察 |
| 图引擎收敛（Neo4j） | 沿 R-PERF-1 既有裁定 |

## 3. 子域 A：治理语义

### A1 检索默认可见性：仅 Active

**现状**：四路默认命中 `active|pending` 且有测试锚定（`lingtai-search/src/index.rs:271-286`
tantivy 默认 BooleanQuery；`lingtai-store/src/backend/search_contract.rs:114-118`
`knn_filter()` None → `[Active, Pending]`——两后端共享单点；REST `api/search.rs` 与 MCP
`direct.rs` 的 `status: None` 透传）。M51 spec 与 architecture.md 断言"pending 不可检索
是既有不变量"——文档与代码直接矛盾。

**规则**：`MemFilter.status = None` 的默认可见集 = `{active}`；显式 `Some(Active)` /
`Some(Pending)` 查询保留（review 页、CLI 显式查询不受影响）；`Some(Conflict/Archived)`
恒空行为不变。文档-实现矛盾以实现向文档承诺靠拢的方式消解——**既有文档零改**。

**改动点**：
- `index.rs:271-286`：`Should[Active,Pending]` → 单 Active term query
- `search_contract.rs` `kn_filter()`：None → `vec![Active]`
- pg_search 路径：执行时核实 status 过滤是否同源于 MemFilter；同源则零改，否则同步
- due 扫描：`sqlite/triggers.rs` 与 pg 对应文件补 `status = 'active'` 谓词（到期提醒
  只对已批准内容触发）

**联动语义变化（期望内，spec 明记）**：
1. dream `link.rs:271` 邻居检索不再看到 pending——待审内容不参与建边
2. governance `auto_approve` conflict_floor 预检对照 active 集——矛盾预判针对已生效内容
3. M51 提案快照（全文副本）退出默认检索——同内容双份占 top-k 消解
4. `WriteHooks::bm25_search` 消费面随底层语义自动收窄

**测试口径**：反转 `index.rs:746` 锚定测试（"仅 Active 与 Pending 可见"→"仅 Active
可见，显式 pending 可查"）；dual_tests 检索族补双后端等价用例（pending 默认不可见 /
显式 `status=pending` 可查两态）；due 扫描补 status 过滤断言（双后端）。

### A2 无鉴权形态默认自动批

**现状**：`lingtai-server/src/governance.rs:44` `auto_review_policy` 缺省恒 None（关）；
无鉴权单机用户（写=批=用）恒 pending 纯审批税，A1 落地后且默认搜不到。

**规则**：serve 检测"auth 链完全不挂"形态（判据 = 五形态配置全空：无 bootstrap token、
无 users 表启用、无 LDAP、无 OAuth）→ `auto_approve_min_confidence` 缺省 0.5；TOML
显式设置**优先于缺省**；`conflict_floor` 缺省不注入。bootstrap token 及以上形态缺省
一律不变（None）。

- 与 A1 组合自洽：自报 confidence ≥0.5（客户端缺省 0.5，`direct.rs:426`）→ 自动批
  active → 立即可检索；agent 明确自报低置信（<0.5）的留审——审批从"无差别税"收窄为
  "低置信闸"
- `procedural` 恒豁免自动批为既有语义，本批不动（影响 skill 供给面，谨慎合理），
  configuration.md 明示
- 启动日志打印生效策略（可观测）

**改动点**：装配单点（执行时定位于 run.rs 装配链或 config.rs 判定函数）+
`config.example.toml` / `config.server.example.toml` 文档。

**测试口径**：装配测试三态——无鉴权 → `Some(0.5)`；无鉴权+显式配置 → 显式值；
任意有鉴权形态 → `None`。

### A3 promote 送判/共享同源化 + L2 人审

**现状**：`promote.rs:340-353` `sanitize_for_judge` 对送判 payload 脱敏+截断
（title 120 / body 480 chars）；`promote.rs:650-662`（L1）与 `844-856`（L2）落库
`m.title.clone()/m.body.clone()` 全文原样——LLM 基于前 480 字符批准"值得共享"，
共享的是全文；redact 保护的是 LLM 服务日志而非共享产物。判据 prompt（`promote.rs:107-108`）
只有"值不值得共享"，无"该不该保密"维度。

**规则**：
1. **同源化**：judge 送判去掉 `MAX_TITLE_CHARS`/`MAX_BODY_CHARS` 截断（全文送判）；
   落库副本在 `redact=true` 时对 title/body 过 `redact_text`——**共享的就是判定器
   看过的脱敏全文**。`redact=false` 时全文送判全文落库，配置者自担，configuration.md
   明示
2. **L2 默认人审**（R-B15-3）：新配置键 `[dream.promote] l2_require_approval` 缺省
   `true`——L2 泛化产物落 pending（与 A1 联动闭环：批准前团队检索不到）；L1（project）
   不变直 active；L2 落 pending 时跳过 on-write cross_check（未生效内容不参与矛盾
   裁决），事件记 `l2_proposed`；批准后的嵌入由既有 spawn embed 覆盖
   （knn_filter 已保证 pending 向量行不参与检索）
3. **prompt 补否决判据**：增补"该不该保密"维度——薪资/健康/人事评价/私人秘密不共享

**测试口径**：wiremock fixture 断言送判 payload 无截断含全文；脱敏落库断言
（redact=true 时落库 body 含 `[REDACTED:*]`）；L2 pending 缺省 + 配置可关 + L1 不变
三用例；`l2_require_approval=false` 时 L2 直 active 回旧径。

### A4 审批人机工程学（A2/A3 人审落地后的必要配套）

1. **批量审批 API**：`POST /api/memories/status-batch`，body
   `{ids: [..], status: "active"|"archived"}`，单请求上限 100，逐条复用 `set_status`
   （M51 提案检测保留），返回逐条结果 `{results: [{id, ok, error?}]}`；行级权限照旧；
   超 100 → 400
2. **review 页分页**：三段（pending / conflict 记忆 / conflicts 裁决）由 100/100/50
   截断改 offset 分页（后端 list API 加 offset/total 返回，前端上一页/下一页）
3. **提案显式标注**：memories list API 加派生字段 `proposal_kind`
   （"edit"|"deprecate"|null）+ `proposal_target`（目标 memory id，从 sources 指针
   解析）；`review.js` 对提案行渲染"⚠ 提案：批准将改写目标 #<id>"
4. **M51 僵尸提案 409 增强**：单开提案互斥的 409 body 加 `existing_proposal_id`，
   前端可跳转该提案

**测试口径**：REST 集成测试（批量成功/部分失败/超限 400/越权 403/提案经批量批准走
apply）；分页 offset/total；proposal_kind 派生正确性；UI 文案随动则 locales 键集
守卫测试随动。

## 4. 子域 B：dream 健壮性

### B1 cross_check 来源不对称加权

**现状**：`cross_check.rs:309-341` supersede 裁决不看来源不看 confidence——0.5 的
dream 新条可即时归档 0.9 的人审正确条（"新赢旧"偏置 + 自强化回路的放大器）。

**规则**：supersede 生效前判来源对称性，判据 = sources 指针前缀
（`lt:e:` / `lt:promote:` / `lt:generalize:` / `lt:profile:` = dream 产物；执行时
核实 dream 各 pass 落库 sources 的完整前缀族并单点常量化）：

- 新条 = dream 产物 **且** 旧条 = 非 dream → 不直接归档旧条，改为把新条置 conflict
  进人审队列（复用既有 NewSuspect 形态）
- 对称情形（都 dream / 都人写）与人写新条 vs dream 旧条 → 维持现行为直接生效

判据可靠性：agent 可伪造 `lt:` 指针冒充 dream 产物，但伪造只会自降权（进人审），
不会提权——方向安全。不用 confidence 数值判（dream 恒 0.5/0.6 常量，无可比性）。

**测试口径**：离线 LLM mock 两形态——asymmetric → 新条 conflict 入队且旧条 active
不变；symmetric → 旧条归档生效。

### B2 encode 行级 fail 计数（一个机制覆盖三个洞）

**现状**：`encode.rs:554-612` parse 失败重试一次仍败 → `skipped_parse_fail` + 水位
照样推进（该 transcript 永远不再编码）；`encode.rs:806-810` `Vec<RawItem>` 整体
反序列化 all-or-nothing（1 条坏 9 条好记忆陪葬）；`encode.rs:631` 逐条 add 失败
`?` bail → 半成品后重扫时 `encode.rs:499-512` 判重命中任意一条已写入产物就整条
skip 并补写哈希水位（剩余条目静默永久丢失）；`encode.rs:731-736` 事件 append 失败
`?` bail 致 dream_sched 日志 "watermark unchanged" 与实际状态相反。

**规则**：引入行级 fail 计数（dream_state 键 `enc:fail:<owner>:<rowid>`，键形与
`enc:o:<owner>` 行水位对齐，执行时核实）：

1. **逐条解析**：整体反序列化改为 `as_array()` 后逐条 `from_value`，坏条跳过计数
   `skipped_bad_item`（沿 `entity.rs:796-827` 既有模式）
2. **水位推进条件收严**：本轮全部条目 parse+add 成功 → 推行水位 + 写哈希水位 +
   清零计数；存在任何损失（整体 parse 失败或部分 add 失败）→ 计数 +1、不推水位
   （下轮重扫：好条目靠 source-prefix 判重 skip，损失条目重试）；单条 add 失败不再
   `?` bail，计数继续
3. **封顶放弃**：计数 ≥3 → 推水位放弃 + error 日志（防坏 transcript 永久阻塞队列
   烧 LLM 钱）
4. **事件非阻断**：轮末事件 append 由 `?` 改 warn 继续（与 promote.rs 同形态），
   消除误导日志

**测试口径**：mock 三用例——部分坏条不丢好条（好条入库坏条计数）；部分失败不推
水位下轮重试；3 次封顶推水位放弃。既有 encode 测试族全绿（水位语义变化处反转锚定）。

### B3 link 裁决按 id 锚定

**现状**：`link.rs:507-528` `parse_verdicts` 按数组位置对齐裁决，`take(expect)` 只
截多余；`link.rs:318-320` `verdicts[start+i] = v` 把权重/拒绝错位套到别的候选对——
LLM 漏中间一条或乱序即静默错位写入。payload 已带 id（`link.rs:458`）却不用。

**规则**：prompt 要求 LLM 每条 verdict 附 `id`；解析按 id 映射候选对，缺 id / 未知 id
的条目丢弃计数 `skipped_unanchored`；废除位置对齐。LLM 不返回 id = 全部丢弃（宁不
建边，不错建边）；prompt 同步改 + wiremock/golden fixture 更新。

**改动点**：`link.rs` prompt（564 附近）、`parse_verdicts`（507-528）、应用点（318-320）。

**测试口径**：mock 乱序/漏条/多 id 三态 → 仅 id 匹配的应用，其余计数；golden fixture
同步。

## 5. 子域 C：可用性

### C1 local 网关转发超时

**现状**：`lingtai-mcp/src/rest.rs:185-190` `client_for` 经 `lingtai_llm::http::
lingtai_client()`（`http.rs:13-15` 只设 no_proxy，无任何超时）——serve 挂死时 MCP
调用无限期吊死；对比 watch 10s、doctor 5s。

**规则**：`client_for` 加 `.timeout(60s)`（常量 `LOCAL_FORWARD_TIMEOUT`，对齐
lingtai-llm 缺省总超时口径）。**不动共享 `lingtai_client()`**（24 调用点影响面
不可控）。

**测试口径**：连接拒绝路径既有测试保持；60s 真等不可测——`LOCAL_FORWARD_TIMEOUT`
以常量暴露并由单测断言值（60s）与 `client_for` 引用（reqwest timeout 语义由库
保证，测试局限记档）。

### C2 dims 漂移启动 warn + backfill 挂调度

**现状**：配置 dims 与库内维度不一致时静默按库内用（`sqlite/mod.rs:41-44,89-107`
`resolve_vec_dims`——"既有表的维度是事实源"），此后新写入 embed 维度不符 → 拒绝 →
记忆照存但全缺向量；查询向量维度不符 → knn 报错上抛 → **整次检索 Err 不降级 BM25**
（`engine.rs:1105-1109`）；无恢复工具。backfill_embeddings（`engine.rs:1921-1948`）
只有手动触发点（REST admin + CLI），`run.rs:528-547` spawn 列表没有调度。

**规则**：
1. 装配链单点比对配置 dims vs 库内维度（sqlite `resolve_vec_dims` 结果 / pg 对称
   检查），不一致 → 启动 warn 一次（"configured dims=X but store dims=Y; 新写入将
   缺向量、检索将报维度错——需人工对齐"），不阻断
2. backfill tick 接入 spawn 列表：复用 `sched.rs` `spawn_tick_loop` 骨架；新配置键
   `[search] backfill_secs` 缺省 300、0=关（与 `[prospective] scan_secs` 键形一致，
   钳 ≥1）；embedder 未配置时空转 no-op；无缺行时零调用

**测试口径**：dims 比对单测（一致 silent / 不一致 warn 一次）；调度 spawn 照
prospective/due 既有模式测试；配置缺省与钳制测试。

### C3 session-end 失败本地待发队列

**现状**：`integrations/claude-code/hooks/session-end.sh` 归档 `curl -m 5 ... || true`
——serve 宕机窗口结束的会话 transcript 永久静默丢失，无重试。

**规则**（纯 bash，hooks 零依赖惯例）：curl 失败 → payload 原子落
`~/.lingtai/outbox/session-end-<ts>.json`（临时名 + mv 原子写）；`session-start.sh`
与 `session-end.sh` 启动时先重放 outbox（逐条 curl，成功删文件，失败留下轮）；
outbox 上限 50 条，超限丢最旧并 warn echo（防无限积压）。

**测试口径**：hooks 无自动化测试惯例——scripts/ 文档化手工验收步骤（起本地
mock 端点 → 模拟宕机 → 验证落盘 → 恢复 → 验证重放删除），不引入 bats。

## 6. 测试与门禁口径

- 每子域（A / B / C）独立过四段门禁独立合并：`scripts/test-all.sh` rc=0 + clippy
  `-D warnings` + fmt --check + `scripts/accept-m3.sh` 绿
- 行为变更的锚定测试**反转在对应任务内**完成（不是先删后补）
- 双后端真库跑前 `docker --context colima-dev ps` 确认容器活着（防静默降级假绿）
- 批完成时按仓库惯例滚动 docs（architecture.md §6 检索可见性 / §7.3 治理政策 /
  configuration.md 新键 / testing.md 记档）与 CLAUDE.md、milestones.md（本批 =
  批 15）

## 7. 验收标准

| 子域 | 验收 |
|---|---|
| A | 双后端等价用例：pending 默认不可见、显式可查；无鉴权装配 policy=Some(0.5) 三态测试绿；L2 落 pending（缺省）/可关/L1 不变；批量 API+分页+提案标注集成测试绿 |
| B | B1 两形态 mock、B2 三用例、B3 三态 mock 全绿；既有 dream 测试族全绿 |
| C | `LOCAL_FORWARD_TIMEOUT` 常量断言；dims warn 单测；backfill tick spawn+配置测试；C3 手工验收步骤文档化 |
| 全批 | 四段门禁 ×3 子域独立绿 |

## 8. 风险与回滚

- 行为变更面向未发布状态（D2 裁定无外部兼容负担）——锚定测试反转即契约更新，
  wire 面（REST 路由/MCP 工具签名）零改（status-batch 为纯新增）
- A1 影响的消费面（link 邻居 / conflict_floor 预检 / due 扫描）已在 §3.A1 联动节
  列明并有对应测试
- 回滚粒度 = 子域（每子域独立 merge commit，git revert 单子域不影响其余）
