# M57 实体消歧/别名 + as-of 历史查询（GAP-6，Zep/Graphiti 招牌能力）

> 状态：设计档（2026-11-27 领取竞品差距清单 GAP-6；协调会话指派本会话。裁定沿清单落点线索 + 两路代码探查实证（实体面 M46/M47 现状 + 版本链/时间面全景）+ 业界对照（Graphiti bi-temporal），按监督会话执行原则「不逐项请示、先确认无坑再动」自裁，全部裁定记录于 §0）。
> 动机：Zep/Graphiti 招牌能力——LLM 实体消歧（模糊合并/别名）与 bi-temporal「当时为真」查询。灵台现状：实体合并精确匹配起步（normalize_entity_name=纯 lowercase），别名/模糊合并递延（entity_aliases 表 additive 远期已列）；版本链 + conflict 软失效在，但无 as-of 查询 API。

## 0. 范围与裁定

| 裁定 | 内容 | 否决项 |
|---|---|---|
| **R-M57-1 一线两 Part** | M57 = **Part B as-of 查询**（小面独立收口先行）+ **Part A 实体消歧/别名**（主价值面随后）——同 spec 两 Part（M44 多 Part 先例） | 拆两里程碑（协调会话指派单 M57；两面 spec 可承载且共享 GAP-6 语义闭环） |
| **R-M57-2 as-of=快照直取** | `GET /api/memories/{id}?at=<RFC3339 必须带时区>` REST-only：新 store 方法 `get_memory_as_of(&self, id, at) -> anyhow::Result<Option<(Memory, Option<i64>)>>` 双后端（控制器预检裁定：快照命中 Some((Memory, Some(version_no)))——REST 的 as_of_version 键需要；当前行 Some((Memory, None))；未知 id None）。**定界算法**（快照 N 恒为第 N 次变更前状态，rollback 不破坏不变量）：`at >= at(末条快照)` → 当前行（**quiet 读不触 recency**——沿 versions/status 面无副作用读惯例）；否则取**第一条 at > T 的快照**反序列化（`T < at(v1)` 时即 v1 初态）。snapshot 列是 12 键全行 JSON 跨后端逐字一致——直取不重放。响应 = MemoryDto + **additive 键** `as_of`（回显 T）与 `as_of_version`（命中快照的 version_no；当前行 → null）——`skip_serializing_if` 缺省不出现，MCP to_dto 不填恒零漂移。参数：空串 400（R-FU-2）；格式/时区缺 → 400（沿 TimeRange 文案）。**盲区显式声明**：① confidence 的 decay 软级盲区（adjust_confidence 直写不进链系 R-M7-1 有意裁定——as-of 重建的 confidence = 上次入链变更时的值，审计补偿在 dream.decay events）；② last_accessed_at 排除出 as-of 语义（不入链，快照里的值是偶然值，如实返回快照值）。门：reader 按**命中形态（快照）scope** 判（实现裁定——终审确认为安全向偏离：update_memory 可改写 scope，「历史 personal → 现 team」变更史上按当前行判会放行历史私有正文；按命中形态判关死该面。跨面不对称入已知边界） | 逐条重放（无需）；复用 `lt.get`（会刷 last_accessed_at 污染 recency）；新端点 `/api/memories/{id}/as-of`（additive 参数优于路径膨胀） |
| **R-M57-3 别名表 v18 additive** | `CREATE TABLE entity_aliases (id TEXT PRIMARY KEY, canonical_id TEXT NOT NULL REFERENCES entities(id), alias TEXT NOT NULL /*存归一形态*/, source TEXT NOT NULL /*写者标记——v1 唯一写者 dream.entity；provenance-on-every-mapping 惯例，协调会话业界核查建议折入；confidence 递延（判同保守二值无置信可记，prompt 升级产置信后 additive 补列）*/, scope TEXT NOT NULL, created_at TEXT NOT NULL, UNIQUE(scope, alias))`——v18 迁移双后端，零回填。**别名与 canonical 名不相交**（写入路径拒：别名归一后等于该 scope 任何既有 canonical 名 → Invalid——别名指到两个实体的歧义消不掉）。StoreBackend 三新方法（**编译耦合：sqlite+pg+mock 同 commit**）：`link_entity_alias(canonical_id, alias, scope, source)`（幂等：同 (scope, alias) 已链同目标 → no-op；已链异目标 → Invalid）、`resolve_entity_alias(alias, scope) -> Option<String>`、`list_entity_aliases(scope, names: Option<&[String]>) -> Vec<(alias, canonical_id)>`（names None 全量——search_graph_hits 批量扩展候选用） | 允许别名撞 canonical（歧义）；REST 别名管理面 v1（dream 自动 + 审计事件计数，手工增删递延）；alias 存原始大小写（查询两侧归一防漂移——沿 canonical 名同口径） |
| **R-M57-4 消歧=entity pass 二期内嵌** | 挂 clean_extraction 之后（三级判同的级① 精确判定需先获既有 canonical/别名集——「探测之前」指不重复 upsert 探测，非不拉名集；实现按流程图语义），沿 link pass「knn 候选 + LLM 确认」两阶段先例（仓内唯一 LLM 判同形态）：**三级判同**——① 精确：新名（归一）命中 scope 内 canonical 名**或别名** → 复用/解析 canonical id；② 未命中者**批量单次 LLM 判同**（新名 + type 信号 vs 既有名清单 →「明确 same 才判同」保守口径，JSON 输出沿 entity pass prompt 惯例）；③ 判同命中 → `link_entity_alias(新名→既有 id)`（**别名落表，canonical 名永不改**——保 UNIQUE(scope,name) 合并不变量与既有 id 稳定）；未命中 → upsert_entity 新建。**否决 memo**：dream_state `ea:<owner>:<hash16>` 键（沿 promote pv: 先例——名对集不变不重送）。**降级**：无 chat → 跳过 LLM 判同退化为现状精确匹配（零漂移）；判同失败计数跳过不回退水位（沿 entity pass 纪律）。**成本收敛**：判同只在非精确命中时发生——别名库丰富后稳态零 LLM 调用。审计：dream.entity 事件 payload 扩展（别名新建/判同命中计数，additive 键） | 独立消歧 pass（仓内先例全是 pass 内两阶段）；LLM 改 canonical 名（canonical 漂移破坏合并不变量）；逐名单调用 LLM（批量单次控成本） |
| **R-M57-5 查询侧别名解析** | search_graph_hits 互含匹配块（lib.rs:1114-1132）扩展：拉 scope 实体时顺带 `list_entity_aliases(scope, None)`（现状本就全量拉实体，别名同量级）；token 匹配候选名集 = canonical 名 + 别名（互含双向 + MIN_MATCH_CHARS=2 长度门沿既有）；命中别名 → resolve 到 canonical id 进种子集。**graph_hits wire 零变化**（GraphHit 仍报 canonical 名——别名在过程内消化）；MCP/REST 两消费面共用门面单点零改动 | wire 加别名键（R-M47-6 包络刚破例过一次，不再动）；LLM 抽查询实体（backlog 仍递延态） |
| **R-M57-6 边界与递延** | entity pass `enabled=false` 缺省不动（成本闸门沿用——别名/消歧只在实体面启用者受益）；实体 REST 管理面（别名手工增删/实体合并管理/别名纠错）、transcripts as-of（DELETE+INSERT 物理替换无历史）、business-time 查询（valid_at 进记忆体——2026-11-15 spec:474 已标方向性缺口，独立线）全递延。**M56（GAP-7）交叉 = 仅 schema 版本号**：两线并行都自 v17 起步都想用 v18——后合并线 rebase 改号（已预警协调会话纳入合并调度；代码面零交叉：M56 碰 users/export，M57 碰 entities/versions） | — |
| **R-M57-7 Graphiti 语义对齐（文档层）** | 如实对齐：灵台 as-of 答「T 时刻这条记忆长什么样」（system-time 单轴 + 变更序）；conflict/archived 的链上快照 at ≈ Graphiti invalid_at（软失效不删行的语义映射）；**不宣称** business-time「T 时刻哪些事实为真」查询能力（需 valid_at 进记忆体，递延） | valid_at 进记忆体（方向性缺口独立线）；边级双时间列（entity_relations 只有 created_at——灵台变更史建模在行级快照链非边属性，形态差异如实记） |

**非目标（v1 明确不做）**：实体 REST CRUD/管理页；别名手工管理与纠错 UI；transcripts as-of；LLM 抽查询实体；business-time（valid_at/invalid_at 进记忆体或边）；实体图进检索排序（形态纪律不动）；AGE/Neo4j 镜像。

## 1. Part B：as-of 查询

### store 层

```rust
/// （M57 Part B）as-of 历史读：T 时刻的行形态（快照直取不重放）。
/// 定界：at >= 末条快照 at → 当前行（quiet——不触 last_accessed_at）；
/// 否则第一条 at > T 的快照（T < at(v1) 即 v1 初态）。快照列 12 键全行
/// JSON 跨后端逐字一致，反序列化即得。盲区：confidence 的 decay 软级
/// 直写不进链（R-M7-1）；last_accessed_at 排除出语义（返回快照偶然值）。
async fn get_memory_as_of(&self, id: &str, at: &str) -> anyhow::Result<Option<Memory>>;
```

- SQLite：at 为 RFC3339 纳秒定宽串——**字典序比较**（now_rfc3339 同口径，无需解析）；`SELECT version_no, snapshot, at FROM memory_versions WHERE memory_id = ? ORDER BY version_no` 取首条 `at > ?`；全非 → get_memory_quiet。
- PG：at 为 TIMESTAMPTZ（µs）——入参绑 `DateTime<Utc>`（`normalize_bound` 归一 + 下界 ceil 先例；**as-of 是点查非区间**——T 的 µs 精度差用 `at > T` 严格大于，跨后端同判：T 恰等于某快照 at 时返回该快照之后形态？否——`at > T` 严格大于 → T == at(vK) 时命中 vK+1 即 vK 之后……语义核对：快照 vK 的 at 是「vK 状态结束时刻」→ T == at(vK) 时 vK 已失效，应取 v_{K+1} ✓ 双后端一致）。
- 空 id/空 at：CoreError::Invalid（ensure 口径）。

### REST 面

`GET /api/memories/{id}?at=2026-11-01T00:00:00Z`：

- 门：reader 按条目 scope（预取 `get_memory_quiet` 授权——沿 versions handler：历史读不触 recency）。
- 参数：`at` 缺省 → 现状零漂移（不出现 additive 键）；空串/纯空白 → 400（R-FU-2）；非 RFC3339 或缺时区 → 400（沿 since/until 文案）。
- 响应：200 `MemoryDto + {"as_of": "<T 归一串>", "as_of_version": <i64 | null>}`（null = 当前行形态；`skip_serializing_if` 缺省不出现——MCP 面 to_dto 不填恒零漂移）；未知 id → 404（沿 GET /{id}）。
- 既有 `GET /api/memories/{id}` 无 at 时行为零改动。

## 2. Part A：实体消歧/别名

### v18 迁移（双后端 additive 零回填）

见 R-M57-3 DDL。迁移登记沿 v14-v17 惯例（sqlite `if version < 18` 单事务 + 自愈重放；PG 迁移表登记 + 自愈）。**若 M56 先合并已占 v18 → 本线 rebase 改 v19**（协调会话合并调度裁定）。

### entity pass 二期（消歧步）

挂载点：`entity_owner` 内 clean_extraction 之后、entities_for 探测之前：

```
新抽取实体（归一+清洗后）
  ├─ 精确命中 canonical 名 → 复用 id（现状）
  ├─ 精确命中别名（resolve_entity_alias）→ 复用 canonical id（新增）
  ├─ 未命中 → 批量单次 LLM 判同（新名+type vs 既有 canonical 名清单；
  │           否决 memo 先查——名对集不变不重送）
  │    ├─ 判同（保守：明确 same）→ link_entity_alias(新名→既有 id)
  │    └─ 否决/无 chat/失败 → upsert_entity 新建（现状退化，计数跳过不回退水位）
```

- 判同 prompt：沿 ENTITY_SYSTEM_PROMPT 中文 JSON 惯例新常量（输入：候选名对清单 + type 信号；输出：`{"same": [{"alias", "canonical"}], "distinct": [names]}`）；max_tokens 与脱敏口径沿既有 extraction_payload（恒脱敏 + 截断）。
- 别名计数进 `dream.entity` 事件 payload（additive 键：`aliases_linked`/`disambiguated`）。

### 查询侧别名解析

search_graph_hits：`list_entity_aliases(scope, None)` 顺带拉全量 → 互含匹配候选名集 = canonical ∪ alias → 命中别名 resolve 到 canonical id 进种子。种子去重（canonical 可能经多名命中）。graph_hits 响应形态零变化。

## 3. 零漂移与已知边界

- 既有行为零改动：GET /{id} 无 at、entity pass disabled 态（精确匹配路径原样）、search_graph_hits 无别名数据态（空别名表 = 候选集不变）、全部既有测试 + accept-m3 照绿。**路由计数不变 43**（as-of 是既有端点 `GET /api/memories/{id}` 的 additive 参数，非新路由）；MCP 八件套不变。
- 已知边界（如实记）：① as-of confidence 的 decay 盲区（R-M7-1）；② last_accessed_at 排除；③ 时钟回拨可致 at 与 version_no 不同序（库内无守卫，as-of 以 at 为权威序——文档如实）；④ 消歧误合的纠错 v1 无手工面（审计计数可观测；REST 管理面递延）；⑤ 判同质量依赖 LLM（保守口径 + memo 防抖动）。
- M56 并行交叉：schema 版本号（R-M57-6）；代码面零交叉。

## 4. 测试计划

| 层 | 用例 |
|---|---|
| store as-of（sqlite+pg 等价） | 定界矩阵：T<at(v1)→v1 初态；区间内→对应快照；T≥末条→当前行；恰好相等边界（T==at(vK)→v_{K+1} 形态）；rollback 过的行（回滚也是变更，前置态入链——as-of 跨回滚正确）；多次 update/set_status 链；未知 id→None；空 at→Invalid |
| REST as-of | 200+as_of/as_of_version 键在场与 null 形态；无 at 零漂移（键不出现）；空串/坏格式/缺时区→400；未知 id→404；reader 门（跨 scope 拒）；quiet 读断言（last_accessed_at 不变） |
| 别名表 | v18 迁移双后端；UNIQUE(scope,alias) 幂等；别名撞 canonical→Invalid；link 异目标→Invalid；resolve/list 双后端等价 |
| entity pass 二期 | 精确命中别名复用；LLM 判同命中→别名落表+canonical 不变；判同否决→新建+memo（二次同输入零 LLM 调用）；无 chat 退化精确匹配（零漂移）；失败跳过不回退水位；事件计数 additive |
| 查询侧别名 | 别名命中进种子（canonical 图谱返回）；纯 canonical 路径零变化；空别名表零漂移；wire 形态不变 |
| 回归 | test-all rc=0（三专用库）+ accept-m3 照绿 |

## 5. 文档滚动

docs/api.md + .zh-CN.md（GET /{id} 加 ?at= 参数与 as_of/as_of_version 键 + 盲区两条）；docs/architecture.md + .zh-CN.md（§12 实体条更新：别名/消歧已落地〔entity_aliases v18 + pass 二期三级判同〕+ 远期候选移除对应项 + as-of 能力句 + Graphiti 语义对齐段）；docs/testing.md + .zh-CN.md（等价矩阵补 as-of/别名族）；CLAUDE.md（lingtai-core 行实体面一句 + 已知边界若列）；README 双语（若提及）。frozen-contracts/integrations/configuration 不涉（零新配置键——entity_graph 既有键复用）。

## 6. 实现面预估

Part B（先行）：T1 store get_memory_as_of 双后端+等价测试；T2 REST ?at= + DTO additive 键 + 测试；Part A：T3 v18 迁移+store 三方法；T4 entity pass 二期消歧；T5 查询侧别名解析；T6 文档滚动（Part A+B 合并一轮）；T7 全量回归+终审。编译耦合两处（store 新方法族）。

## 7. 递延清单

实体 REST CRUD/管理页与别名纠错；transcripts as-of；LLM 抽查询实体；business-time（valid_at/invalid_at 进记忆体——2026-11-15 spec:474 方向性缺口独立线）；实体图进检索排序；AGE/Neo4j 镜像；时钟回拨守卫；判同置信阈值配置化。

## 8. 终审修订回写（2026-11-27，实现优于 spec 字面的安全向偏离 + 契约显式化）

1. as-of 门机制：按**命中形态 scope** 判（非当前行）——见 R-M57-2 修订；跨面不对称（versions 面仍按当前行）入已知边界。
2. 判同挂载点措辞：按流程图语义（级① 需先拉名集）——见 §2 修订。
3. store 签名回写 `(Memory, Option<i64>)`——见 §1 修订。
4. at 契约显式化：store 层收**已归一**串（REST 层做 RFC3339 带时区校验）；SQLite 字典序/PG DateTime<Utc> µs floor + 严格大于（开下界下 ceil 会误排除 at == ceil(T) 快照——T1 实现裁定，双后端 ±1ns 边界测试实证同判）。
5. 别名管理面开放时的 upsert 侧检查预报：v1 别名↔canonical 不相交由 dream 级（判同级② 前置过滤）+ link 写入校验维持；若未来开放 REST 别名管理面，upsert_entity 侧需补「新 canonical 名不撞既有别名」的反向校验（当前单向）。
