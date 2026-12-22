# 批 N 十七级：Webhook 通配订阅按点分界（webhook-wildcard-dot）

> 状态：进行中（2026-12-22 开工；分支 `webhook-wildcard-dot`，基线 main `4ca4c67f`）
> 主题：Webhook 订阅的 `prefix.*` 通配按字符串前缀匹配、不查点边界——订阅 `memories.*` 的端点会收到 `memories2.x` 这类 kind 的事件（采集面写得进来的自定义 kind），而 Web UI 把同一个订阅归在 `memories` 域下。本批让通配在点分界上匹配：`prefix.*` 只命中以 `prefix.` 开头的 kind。

## 一、事实（落笔前逐一核过；行号取自基线 main `4ca4c67f`）

1. **匹配实现**：`crates/lingtai-server/src/webhook_sched.rs:319–327` 的 `kind_matches(kinds, kind)`——空 = 全部；条目以 `.*` 结尾的按通配：`kind.starts_with(prefix) && kind.len() > prefix.len()`；其余精确比对。前缀之后不要求是点。
2. **调用点唯一**：投递循环 `deliver_one_sub`（`webhook_sched.rs:161`）对游标拉到的每条事件先过它；不命中的事件「游标照推」（`:162–165`）。模块头 rustdoc（`:3–6`）写的口径是「`prefix.*` 通配 + 精确，容未知 kind」。
3. **订阅面不校验形态**：`crates/lingtai-server/src/webhooks.rs:117–131` 的 `validate_kinds` 只查 trim 后非空与 ≤128 字符；调用点两处——`POST /api/webhooks`（`:176`）与 `PATCH /api/webhooks/{id}`（`:244`）。订阅原样落库（`kinds` JSON 数组）——没有迁移面。
4. **撞得上的 kind 写得进来**：`POST /api/capture` 对非 transcript 事件的 kind 只拦「首个点分段落在种类目录域表里」的（批 N 十五级；`crates/lingtai-server/src/api/memories.rs:1073`）——`memories2.custom`（首段 `memories2` 不在域表）照落。现行目录里没有互为字符串前缀的两个域（域表 16 个：`memories memory conflicts settings monitor events user dream webhook entities team project scope_meta handoff transcripts ingest`，逐一比对过）——目录内的 kind 今天不会互相串；串的是采集面写入的、首段拿某个域名当字符串前缀的自定义 kind。
5. **Web UI 已经按点分段归类**：`crates/lingtai-server/static/js/webhooks.js:21` 的 `domainOf(kind)` 取首个点分段；分类筛选按它相等判定。同一个订阅 `memories.*` 在界面上只归 `memories` 域，服务端的投递却不止收这个域。
6. **既有测试**：`webhook_sched.rs:468–482` 的 `kind_matches_empty_wildcard_and_exact`（空 / 通配含多层点后缀 / 通配不吃裸前缀 / 精确 / 精确不吃同域其它 kind）；投递面的集成夹具在 `crates/lingtai-server/tests/webhooks.rs:247–365`（带鉴权 router 与 `AppState` 共享同一个 `Lingtai`、wiremock 假端点、`webhook_sched::tick` 直调、建订阅 helper 的 kinds 就是 `memories.*`）。
7. **文档落点**：`docs/api.md:428` / `docs/api.zh-CN.md:429`（`POST /api/webhooks`：kinds 条目是事件 kind 或 `prefix.*` 通配）、`docs/architecture.md:645, 702` / `docs/architecture.zh-CN.md:574, 628`（DDL 与迁移表的列注释）、`docs/deployment.md` / `.zh-CN.md` §4.3 的升级须知列表、`docs/frozen-contracts.md` / `.zh-CN.md`（现记到第 21 条）。
8. **缺口已记档未修**：批 N 十五级规格 §七-6「Webhook 通配不查点边界」（那一批整分支终审 Minor 7）。

## 二、设计

1. **通配在点分界上匹配**：条目 `prefix.*` 命中，当且仅当 kind 以 `prefix.` 开头（`kind.strip_prefix(prefix)` 得到的余部以 `.` 起头）。前缀之后的第一个字符必须是点；点之后的后缀不限层数——既有口径不变（`handoff.*` 仍命中 `handoff.redirected.deep`）。
   - **空前缀（条目 `.*`）保持「订阅全部非空 kind」**：修前它就是这个行为；按点分界字面套会只剩以点开头的 kind（没有合法 kind）。这一条不动语义。
   - 精确条目、空清单 = 全部、容未知 kind：都不动。
2. **订阅面不动**：校验（`validate_kinds`）、存储、REST wire、Web UI 都不变——kinds 原样落库，改的只是投递时的判定；没有迁移、没有配置键。
3. **行为变化范围（如实记）**：升级后，此前靠字符串前缀被带进来的 kind（前缀后不是点）不再投给该订阅——例：订阅 `memories.*` 修前收 `memories2.custom`，修后不收。要继续收它：加精确条目 `memories2.custom`、加通配 `memories2.*`、或把 kinds 清空（订阅全部）。

## 三、边界

- 前缀后紧跟点、点后为空（kind 恰为 `memories.`）：仍命中——修前也命中；kind 卫生（空白 / 长度 / 字符集）是批 N 十五级规格 §七-1 的账。
- 大小写：逐字节、大小写敏感（既有口径不变）。
- 多层前缀：`a.b.*` 只命中 `a.b.` 开头的 kind，不命中 `a.bc.d`。
- 不合形态的条目（`memories*`、`*.created`、`a.**`）：仍按精确字面量处理、永不命中——校验不在本批（§七）。
- 空前缀 `.*`：订阅全部非空 kind（不变）。

## 四、验收口径（读数在 §六）

**单元**（`webhook_sched.rs` 的 `kind_matches` 测试）：通配命中同域 kind 与多层后缀；不命中前缀后不是点的 `memories2.custom`；不命中裸前缀；多层前缀不命中 `a.bc.d`；`.*` 命中任意非空 kind、不命中空串；精确与空清单不变（既有用例保留）。

**集成**（`tests/webhooks.rs`，经真实调度器与 wiremock 假端点）：建订阅（kinds `memories.*`）→ 落一条 `memories.approved` → 经 `POST /api/capture` 落一条 `memories2.custom`（采集面照收——204）→ `tick` → 假端点只收到 `memories.approved` 那一条；游标越过被过滤的那条（照推）。

**变异**：清单见 §六，每条注明被哪条断言杀。**门**：全量门 + accept-m3；浏览器级不跑（不动 `static/` 与 UI 路由）。

## 五、对标（产品事实取自一手文档，2026-12-22 取页核实原句；RabbitMQ 官网从本机取页超时——没有核到原句，不引）

| 维度 | 业界成熟做法 | 本仓现状（基线） | 本批 |
|---|---|---|---|
| 点分层级名上的通配怎么对边界 | 都按整段（token / level）匹配、不切在段中间。NATS 文档 Subjects 页：「The \* wildcard matches exactly one token. … orders.retail.\* matches: orders.retail.placed …」；MQTT 5.0 规范 §4.7.1：单层通配「Where it is used, it MUST occupy an entire level of the filter」[MQTT-4.7.1-2]、多层通配「MUST be specified either on its own or following a topic level separator. In either case it MUST be the last character specified in the Topic Filter」[MQTT-4.7.1-1] | `prefix.*` 按字符串前缀匹配，前缀后不查点 | 前缀后必须是点 |
| 后缀层数 | NATS：`*`「matches exactly one token」；MQTT 5.0：多层通配「represents the parent and any number of child levels」 | `prefix.*` 吃任意后缀含多层点 | 不变（语法是 `prefix.*`，语义是多层） |
| 通配符的位置 | MQTT 5.0 用规范性语句钉住位置——多层通配「MUST be the last character specified in the Topic Filter」[MQTT-4.7.1-1]、单层通配「MUST occupy an entire level」[MQTT-4.7.1-2]、通配只能出现在订阅式里「MUST NOT be used within a Topic Name」[MQTT-4.7.0-1]；NATS 的 `*` 按整段生效 | `validate_kinds` 只查非空与长度；不合形态的条目（`memories*`、`*.created`）当精确字面量、永不命中 | 不动（§七：与 kind 卫生一并做） |

出处：NATS `https://docs.nats.io/nats-concepts/subjects`；MQTT 5.0（OASIS 标准）`https://docs.oasis-open.org/mqtt/mqtt/v5.0/os/mqtt-v5.0-os.html` §4.7.1。

## 六、门与审查链

（收口时填）

## 七、后续账

- **订阅式形态校验**：`validate_kinds` 对不合形态的条目（`memories*`、`*.created`、`a.**`）是拒还是归一——与批 N 十五级规格 §七-1「kind 卫生」一并做（两者共用一个校验器）。
- **整域订阅没有显式入口**：Web UI 的分类筛选只是筛选，订阅条目仍是逐个 kind 或手填通配（`webhooks.js` 的提示句「清单里没有的类型填在下方」）；要不要在界面上给出「按域订阅」（填 `<域>.*`）的显式入口，由仓库主人裁。
- **沿批 N 十五级规格 §七 其余各条**与**批 N 十六级规格 §七 各条**（逐条见那两份规格，本批不重复展开）。
