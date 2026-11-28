# M89 spec：实体图谱邻域 REST（D3 图导航 API）

**立项**：竞品差距第二轮 backlog D3（2026-11-28 用户裁定：实体邻域+degree；子图导出/hyperedges 递延记档）。
**基点**：e29392f（M88 终态——回标小合并）。

## 一、裁定链

- **R-M89-1（范围裁定，用户 2026-11-28）**：实体邻域 + degree。侦察修正：M46 已有 `relations_from_entities`（seed ids + hops 1-2 邻接遍历，发现按无向、返回保持有向三元组）与 `entities_for`（归一名匹配）——core 遍历零件现成，**缺口本体是对外 REST 面 + degree 字段**（M47 三元组对外零 REST，消费面仅 mem_search graph_hits 装配块）。memory_edges 图的 /api/graph（M23）不动。
- **R-M89-2（路由）**：`GET /api/graph/entities?seed=<name>&hops=1|2&scope=`，REST-only（MCP wire 冻结不变）。hops 解析复用 `resolve_graph_hops`（缺省 1，越界 400）。
- **R-M89-3（seed 语义）**：seed 为**实体名**（经 `normalize_entity_name` 归一后匹配 canonical；canonical miss 再过 `resolve_entity_alias` 别名解析——graph_hits 同口径）；双 miss → 404（M23 seed 悬空同款）。
- **R-M89-4（degree 语义）**：**子图内无向度数**（该实体在返回子图中的入边+出边计数——有向语义留给边本身的方向载荷）。装配层计算，无 SQL 新面。
- **R-M89-5（ACL）**：同 graph_view guard 模式——scope 缺省 `guard.personal_default()`（无鉴权回退 `personal:default`），denied → 403；实体图行级过滤由 `entities_for`/`relations_from_entities` 的 scope 参数天然收口（M18 口径）。
- **R-M89-6（wire 形态）**：`{"nodes":[{id,name,type,degree}],"edges":[{src,dst,predicate,source_memory_id}]}`——键序即裁定文案原序；`type` 可空 null（Entity.type_ Option）；edges 有向不折叠（底账事实，方向语义载荷）。

## 二、改动面

1. `crates/lingtai-core/src/lib.rs`：`Lingtai::entity_neighborhood(name, scope, hops)` 门面（entities_for seed 匹配 + 别名解析 → relations_from_entities → 实体名建表 + degree 装配）+ `EntityNode`/`EntitySubGraph` pub struct。
2. `crates/lingtai-serve/src/api.rs`：路由 + `EntityNodeDto`/`EntityEdgeDto` + handler（guard/hops/404 口径同 graph_view）。
3. 测试：core 门面双后端（sqlite+pg 等价：邻域展开/degree 计数/别名 seed/无命中空）；serve REST e2e（200 形态/404/400 hops/403 ACL）。
4. 文档：api.md（路由表+头部计数 53→54）/.zh-CN.md、architecture.md 图面段（.zh-CN.md 同步）。
5. backlog D3 回标。

## 三、实施回标

- core：`EntityNode`/`EntitySubGraph`（lib.rs 模块层，GraphHit 旁）+ `Lingtai::entity_neighborhood(name, scope, hops) -> Result<Option<EntitySubGraph>>`（`Ok(None)`=seed 双 miss 404 判定源；canonical 精确匹配 miss → 别名解析 **fail-closed**——REST seed 是用户显式输入，别名拉取失败上抛而非静默 404，与 graph_hits 搜索降级语义有意相左）；degree 子图内无向计数（装配层，无 SQL）；nodes `(name,id)` 升序确定性。core 测试 `entity_neighborhood_core_facade`（None/别名/hops 越界/序）。
- serve：路由 `/api/graph/entities` + `EntityNodeDto`/`EntityEdgeDto`/handler（guard/hops/scope 缺省同 graph_view；404 文案含 seed 名与 scope）。e2e 五测 `tests/entities_graph.rs`（邻域+degree 两跳对照/双 miss 404/别名解析 wire 报 canonical/hops 400/ACL 403；含 200 空态单节点）。
- **双后端等价论证**（M23 先例同款口径）：门面装配层纯 Rust（集合/计数/排序，后端无关）；数据访问全经 `entities_for`/`relations_from_entities`/`resolve_entity_alias`——三 DAO 的 sqlite/PG 逐测等价 M46/M57 已锁。不新增 PG 专属用例。
- 测试期修正：degree 断言初版误用全图度数语义（pg=2）——R-M89-4 裁定即**子图内**度数（1 跳域 pg=1、2 跳域 pg=2 双断言锁语义）；clippy 两处 from_str 临时 String 改 from_slice。
- 文档：api.md（路由表+54/66 计数）/api.zh-CN.md（路由行+计数）/architecture.md（§7 实体段补 REST 面一句）。architecture.zh-CN.md 无对应价值段（结构精简），中文面以 api.zh-CN.md 为准。
- 零漂移面：既有 53 路由与 MCP wire 零触碰；graph_hits 面不动；`/api/graph`（M23 记忆图）不动。

## 四、递延记档

- 子图导出（graphviz/JSON 下载面）、hyperedges（多实体关系）、k>2 跳——backlog D3 原文记档项，本轮不做。
- graph_hits 的 UI /graph SVG 页接实体图——递延。
