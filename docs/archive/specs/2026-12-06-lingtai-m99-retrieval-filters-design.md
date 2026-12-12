# M99 检索过滤扩展（R4-B1/B2）设计 spec

- 日期：2026-12-06
- 批次：round4 backlog b18（M99）
- 内容：R4-B1 —— MCP `memory_search` additive 时间键（`since`/`until`，解冻 REST-only 先例）；R4-B2 —— REST `list`/`search` 的 `tags=` 逗号分段多值过滤
- 状态：实现中

## 1. 目标与非目标

### 目标

1. **B1**：MCP `memory_search` 工具新增可选 `since`/`until` 两键（RFC3339 语义与 REST `/api/search` 同名参数完全一致），direct/rest 双形态等价；MCP wire 的「时间参数 REST-only」冻结就此解冻。
2. **B2**：REST `GET /api/search` 与 `GET /api/memories` 新增 `tags=` 逗号分段多值参数（列表内 OR 语义），检索面与列表面全链路生效（含向量召回路、BM25 路、tantivy 逃生舱、pg_search 原生路）。

### 非目标

- MCP `memory_search` 不加 `tags`（R4-B2 backlog 原文是 REST 面；与 `not_*` 冻结先例同口径——MCP 参数面不扩权）。
- `list_skills` 不加 `tags`（语义固化面，trait 文档已言明防参数扩散）。
- tags 列不加 GIN/索引优化（两后端 tags 均无索引现状；等实测数据说话，不属于本批）。
- `search_with_limit`（RestBackend pub 方法，CLI 消费）签名不动——B1 只动 `search_as`。
- tags 的 AND（all-of）语义不做——业界无先例默认形态，留待真实需求。

## 2. 业界方案核对（约束：每点对标业界成熟方案）

| 决策点 | 本方案 | 业界先例 | 冲突 |
|---|---|---|---|
| tags 多值语义 | 列表内 OR（任一命中即过） | Elasticsearch `terms`、Qdrant `MatchAny`、Weaviate `containsAny`、PG `?|` 均为 any-of；AND 需显式参数（如 `match_all`） | 无 |
| REST 参数形态 | `tags=a,b` 逗号分段 | 仓库既有 `split_multi_param` 惯例（`type`/`scope`/`not_type`/`not_scope` 同款）；业界 CSV 查询参数亦常见 | 无 |
| MCP additive 键 | `since`/`until` 可选键（serde default + schemars） | JSON Schema 演进标准（新增 optional 属性向后兼容）；参数命名与 REST `/api/search` 同名对齐（两面对齐原则） | 无 |
| 检索面 tags 过滤位置 | 门面候选过滤（后滤）而非索引查询树下推 | 仓库 NOT/时间过滤已确立「候选过滤 + 3× over-fetch + CAP 钳制」模式（A7 注记/rebase 裁定在案）；tantivy 组合下推 deferred 是已记档过渡态 | 无 |

四点均无冲突，径直推进。

## 3. R4-B1：MCP memory_search 时间键

### 3.1 wire 面

`MemorySearchParams`（lingtai-mcp/src/lib.rs）加两键：

```rust
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct MemorySearchParams {
    query: String,
    #[serde(default, rename = "type")]
    type_: Option<String>,
    #[serde(default)]
    scope: Option<String>,
    /// created_at 下界（RFC3339，含时区）——additive 可选。
    #[serde(default)]
    since: Option<String>,
    /// created_at 上界（RFC3339，含时区）——additive 可选。
    #[serde(default)]
    until: Option<String>,
}
```

schema 单源（`#[tool]` + schemars）自动扩两 optional 属性——旧客户端不传零漂移，工具描述补一句时间过滤说明。

### 3.2 契约与两形态

- `MemoryBackend::search_as` 签名扩参：`query, type_, scope, owner` 后加 `since: Option<&str>, until: Option<&str>`（raw 串透传形态，与 `query`/`type_`/`scope` 同构）。trait 零缺省实现——direct/rest 两形态编译期强制覆盖。
- `MemoryBackend::search`（三参形态）**不动**：它的既有调用方（`search_with_limit` 的 None-owner 面）语义是「无时间过滤」，保持现状零漂移；direct 的 `search` 委托 `search_as` 传 `None, None`。
- **direct 形态**（direct.rs）：`search_as` 收 raw 串 → `TimeRange::parse_opt(since, until)`（lingtai-types 单源归一）→ 产物进 `MemFilter.time`（替换现 `time: None` 硬编码点）；解析失败 → `ErrorData::invalid_params`（与 `resolve_scope` 错误同通道同形态）。冻结注释（「MCP wire 冻结——memory_search 不加时间参数，恒 None」）更新为 M99 解冻记档。
- **rest 形态**（rest.rs）：`search_as` → `search_fetch_graded` 加两参，非 None 时 `append_pair("since"/"until", v)`——serve 端 `/api/search` 既有校验（空串 400 / 非法 RFC3339 400）承担归一与错误（`SearchError::Http` → `err_data`）。两形态错误语义同源。

### 3.3 语义

- `since`/`until` 均省略 = 不过滤（现状零漂移）；任一在场 = `created_at` 闭区间（`TimeRange` 定宽字典序比较，REST 同款）。
- 非法值（缺时区/坏 RFC3339/空串）= invalid_params 400（direct）/ HTTP 400（rest 中继）——拼错立即暴露。

## 4. R4-B2：tags 多值过滤

### 4.1 语义定案

- **列表内 OR**：`tags=a,b` = `tags` 数组含 `a` 或 `b` 任一即命中（精确字符串等值，区分大小写；tags 无分词无归一——存储原样）。
- **跨字段 AND**：tags 谓词与 type/scope/status/time/not_* 等其余过滤跨字段 AND（WHERE 拼接惯例）。
- **空列表恒假**：`tags=` 空段 400（split_multi_param 严格式），`Some([])` 空集不会到达（REST 面不可能产出；query_ir 正面空集镜像 `bool_lit(false)` 承接）。
- 段数上限 64（`MULTI_PARAM_MAX_SEGMENTS`，防占位符爆炸），超限 400。

### 4.2 存储面（query_ir 双方言 IR——唯一 SQL 落点）

- `MemQuery` 加 `tags: Option<&'a [String]>` 字段。
- `build_memories_where` 拼接（子句序：**scope 段之后、TTL 之前**；快照锁测试同步更新）：
  - SQLite（tags TEXT 存 JSON 数组）：
    ```sql
    EXISTS (SELECT 1 FROM json_each(CASE WHEN json_valid(tags) THEN tags ELSE '[]' END)
            WHERE json_each.value IN (?n, ...))
    ```
    `json_valid` CASE 防御非 JSON 文本行（写入面恒 serde_json 序列化，防御无害）。
  - PG（tags JSONB）：
    ```sql
    EXISTS (SELECT 1 FROM jsonb_array_elements_text(tags) AS t(tag)
            WHERE t.tag IN ($n::text, ...))
    ```
  - 两后端**形态对称**（json 遍历 + IN），零 `BoundArg` 新变体（复用 `BoundArg::Text` 逐占位绑定），`Dialect` trait 不动。
- `list_memories_ranged` 契约签名加参 `tags: Option<&[String]>`（位置：`not_scope` 之后、`view` 之前——语义分组）。两后端实现、`views.rs` 转发、全部调用点编译期强制覆盖（facade.rs / direct.rs list_skills / 测试×8）。

### 4.3 检索面（候选过滤模式——与 NOT/时间同构）

- `MemFilter` 加 `tags: Option<Vec<String>>` 字段（文档注明消费责任与后滤口径）。70 处显式构造点编译期强制补 `tags: None`。
- **收口单点 = `load_candidates`**（engine.rs）：retain 链加 tags OR 判定——候选集即过滤集，BM25 路成员资格滤与向量路 `by_id` 成员滤**双双自动生效，零新机制**：
  - 融合路（`stage_dual_recall`）：BM25 retain 触发面（现 `plan.not_filter`）扩为「NOT 或 tags 在场」；
  - 纯 BM25 降级路（`pure_bm25_weighted`）：mult 倍率触发面、候选加载 fail-closed 分流臂、retain 触发面同步扩 tags；
  - 融合路 prefilter 触发面（`stage_channel_dispatch`）：加 tags 在场（3× over-fetch + CAP 钳制，与 NOT 同款扩窗语义）；
  - `KnnFilter` **不扩展**（knn 逐候选判定不加 tags）——向量命中经 `by_id` 成员滤出局，与 NOT「排除项占召回槽位不补拉」同款记档；
  - pg_search `bm25_search` SQL、tantivy `search_impl` 查询树**均不加 tags**（后滤承担；MemFilter/tantivy 文档记档「tags 消费责任在门面候选过滤」）。
- **fail-closed**：tags 过滤要求候选集完整才能判「不含目标 tag」——候选加载失败上抛（与 NOT 同臂同文案），不得放行未过滤结果。
- **槽位语义记档**：tags 过滤项占召回槽位不补拉，极端场景（窗口内全部命中不匹配 tags）结果为空属预期语义——与 NOT 现状一致。
- explain 面无新键（被滤条目不出现，与时间/NOT 同语义；`bm25_rank` 快照在过滤前取，现状不变）。

### 4.4 REST 面

- `GET /api/search`：`SearchQuery` 加 `tags: Option<String>` → `split_multi_param(p.tags.as_deref(), "tags")` → `tags_list: Option<Vec<String>>`（纯字符串，无枚举校验，逐段 trim 沿用）→ `MemFilter.tags`。
- `GET /api/memories`：`ListQuery` 加 `tags: Option<String>` → 同款切分 → `list_memories_ranged` 新参。
- MCP wire 两键（`not_*`/`tags`）不扩（§1 非目标）。

## 5. 测试设计

1. **query_ir 快照锁**（单测）：全栈快照更新（tags 子句序 + 编号顺延）；tags None / 多段 / （防御性）空列表三形态 × 两方言期望串锁定。
2. **双后端等价**（dual_tests 参数化矩阵）：`list_memories_ranged` tags 过滤——单值命中/多值 OR 任一/多值无命中跨字段 AND（tags+type 组合）；SQLite 与 PG 真库同 case。
3. **检索面**（hybrid 测试）：tags 候选滤——BM25 命中被滤、向量路成员滤、tags+time 组合、tags fail-closed（构造候选加载失败形态不可行则降为纯逻辑验证）、tag 多值 OR。
4. **REST**：`/api/search?tags=` 单值/多值 OR/空段 400/超 64 段 400/与 type 组合；`/api/memories?tags=` 同款 + 分页正确性（过滤后 offset 不错位）。
5. **MCP**：`memory_search` since/until 直形态（合法窗口过滤/非法值 invalid_params/两键同传/省略零漂移）；rest 形态透传断言（mock serve 收到 since/until query 参数）。
6. **向后兼容**：不传新键的既有 wire 测试零改动全绿（schema additive 向后兼容实证）。

## 6. 文档滚动

- docs/api.md：`/api/search`、`/api/memories` 参数表加 `tags`；MCP `memory_search` 参数加 `since`/`until`（工具清单行更新）。
- docs/architecture.md：检索管线段补 tags 候选过滤一行（复用 NOT 收口模式）；query_ir 段补 tags 谓词。
- docs/testing.md：无需专节（等价矩阵既有格式覆盖）；如有矩阵表则加行。
- README：无（参数级变更不进 README）。
- backlog 回标：docs/archive/specs/2026-12-06-lingtai-competitor-gap-round4.md R4-B1/B2 勾「已落地」。

## 7. 实施序

| 任务 | 内容 |
|---|---|
| T1 | query_ir tags 谓词 + list_memories_ranged 契约扩参 + 两后端 + views + 调用点 + REST list 面 + 快照/等价测试 |
| T2 | MemFilter.tags + engine 候选滤收口（融合路/纯 BM25 路/prefilter 触发面）+ REST search 面 + 检索测试 |
| T3 | B1 MCP 时间键（search_as 契约 + direct/rest + 工具层 + schema + 测试） |
| T4 | 文档滚动 + backlog 回标 + SDD 账本收口 |

门槛：`scripts/test-all.sh` rc=0（PG 容器活着，全量排队执行）+ `cargo clippy --workspace --all-targets -- -D warnings` + `cargo fmt --all -- --check` + `scripts/accept-m3.sh` 全臂绿。
