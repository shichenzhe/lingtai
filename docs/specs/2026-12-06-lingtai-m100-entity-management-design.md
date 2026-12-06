# M100 实体管理面（R4-A3）设计 spec

- 分支：`m100-entity-management`
- 来源：round4 backlog R4-A3（b19）——architecture §10「消歧误合并无人工纠错面（v1）」deferred 转正
- 状态：已实现（2026-12-06；实现期裁定 R-M100-9/R-M100-10 已回写本文）

## 1. 目标

dream entity pass 的三级判同（canonical exact → alias exact → conservative batched LLM）一旦误合并，现状**零人工纠错面**：别名只能 `link_entity_alias` 自动链入，无 unlink、无人工补链、无清单/详情浏览 REST（仅 Rust 保留页 `/graph/entities` 只读邻域视图）。本批补齐：

1. **store 契约**：`unlink_entity_alias`（拆误合并核心；现契约只有 link 没有 unlink）；
2. **REST 管理面**：实体清单/详情/人工补别名/删别名四端点（scope 级 Role 门）；
3. **Web UI**：`/app/entities` 静态前端管理页（清单 + q 过滤 + 别名增删操作）；
4. **事件审计**：`entities.alias_linked` / `entities.alias_unlinked` 两 kind（webhook `entities.*` 可订阅）。

## 2. 非目标（记档不立项）

- **实体本体删除/跨实体合并**不做（级联 relations/aliases 复杂，§10 deferred 无此要求；别名 unlink + 补链组合已覆盖误合并纠错：拆出→（可选）链到正确实体，两原子操作）；
- **跨 scope 聚合清单**不做（v1 单 scope，与 `/api/graph/entities` 同口径；量级触发条件时 additive 扩展）;
- **清单 SQL 分页下推**不做（实体量级 = dream 会话级产物，单 scope 数十~数百行，`entities_for` 全量 + Rust 切窗足够；deferred：单 scope 实体 > 10k 时加 ranged 契约）；
- **MCP 工具面**不动（R4-A3 原文 REST+UI；实体管理是人工治理操作，MCP wire 冻结政策沿 M99 R-M99-2 先例）;
- **query 侧 LLM 实体识别**（§10 另一条 deferred）不在此批;
- 现存 Rust 页 `/graph/entities` **保留只读邻域定位**不迁移（ui.rs 退役注释先例：改动需专门裁定）。

## 3. 业界核对（均无冲突）

| 点 | 业界参照 | 本批口径 | 冲突 |
|---|---|---|---|
| 别名编辑 UI | Graphiti/Zep 实体详情可编辑别名、手工合并 | 清单页 + 别名增删操作 | 无 |
| unlink 语义 | 图数据库惯例：别名是旁表行/边，删除不动节点本体 | 删 alias 行，entities 行与 relations 不动 | 无 |
| 分级门 | 平台惯例（读/写/破坏性操作权限递增） | Reader 读 / Writer 补链 / Admin 删别名 | 无 |
| 事件订阅 | 仓库 webhook `prefix.*` 通配既有机制 | `entities.*` 可订阅，不进 `/api/events` 路由白名单（该白名单只放记忆变更流） | 无 |

## 4. 方案

### T1 store 契约：unlink_entity_alias

- `trait_def.rs` entities DAO 段新增：
  `async fn unlink_entity_alias(&self, alias: &str, scope: &str) -> anyhow::Result<bool>`
  ——**bool = 是否删除了行**（false = 别名不存在，REST 层映射 404；避免双后端错误形态分歧）；
- **零缺省实现**（store 契约铁则，编译期强制两形态覆盖）；
- sqlite/pg `entity_graph.rs` 双实现：单条 `DELETE FROM entity_aliases WHERE scope=? AND alias=?`，返回 rows_affected > 0；别名归一（`normalize_entity_name`）后匹配——与 link 侧写入归一对齐；
- **不级联**：entities 行与 entity_relations 不动（FK 本就无 CASCADE，tests 已证阻删；语义上误合并拆分 = 拆旁表行）；
- 拆出后自然行为（记档）：该 alias 文本若再现于后续会话，dream 下一轮三级判同会重新评估（可能重链）——这是判同管线的正常输入，不是 bug；
- dual_tests 补双后端对等：unlink 命中 / 重复删 false / resolve 失效 / list 少一行 / 与 link 往返。

### T2 REST 管理面（api/entities.rs 新文件）

| 端点 | 门 | 语义 |
|---|---|---|
| `GET /api/entities?scope=&q=&limit=&offset=` | Reader | 清单：`entities_for` 全量 + Rust 侧 q 过滤（canonical name ∪ alias 的 lowercase 子串包含，与检索面识别语义一致）+ limit/offset 切窗（limit 钳 ≥1 缺省 100、offset 缺省 0，照 list 端点口径）；行含 `{id, name, type, created_at, aliases: [...], degree}`（degree = 该实体 relations 两侧计数，无向） |
| `GET /api/entities/{id}?scope=` | Reader + 行级 ScopeView 第二道 | 详情：实体行 + 别名清单（含各自 source/created_at）+ 关系两侧（`relations_from_entities` hops=1）+ 溯源记忆摘要（source_memory_id → `{id, title, status}`，TTL 隐身语义照 entity_neighborhood） |
| `POST /api/entities/{id}/aliases` body `{alias}` | Writer | 人工补链：复用 `link_entity_alias`，source 传 `human:<user>`（actor 形态照 status 变更）；落 `entities.alias_linked` 事件 |
| `DELETE /api/entities/{id}/aliases/{alias}?scope=` | Admin | 拆链：`unlink_entity_alias`；落 `entities.alias_unlinked` 事件 |

- **错误映射**：canonical id 不存在 → 404；alias 撞（归一后等于）某 canonical 名 → 400（DAO Invalid）；alias 已指向**别的**实体 → **400**（实现期裁定 R-M100-9：spec 原案 409 会造成双后端错误形态分歧面——sqlite/pg 需各自维护冲突语义，违反等价铁则；与撞名同走 400 Invalid 单通道）；alias 已指向本实体（幂等）→ 200 no-op **不落事件**（实现期裁定 R-M100-10：`link_entity_alias` 契约返回 `()` → `bool`，no-op=false/真插=true，REST 侧据返回值决定是否落 `entities.alias_linked`——顺带修正 dream 重放轮重复计数）；DELETE 别名不存在 → 404（bool false）；
- **scope 语义**：单值；缺省 = 请求者 personal（多用户）/ 服务端缺省（无鉴权）——照 list 端点；id 与 scope 不属同 scope → 404（行级不可见即不存在，防探测）；
- 路由注册 api/mod.rs 实体段；`q` 空串 = 无过滤（omit = no filter 照 list 空串守卫——**显式空 → 400** 同款）。

### T3 事件审计

- 常量驻消费模块 `api/entities.rs`（实现期裁定：沿 `user.*` 事件常量先例，实体事件只有 REST 消费方，不进 lingtai-memory 域层）：`ENTITIES_EVENT_ALIAS_LINKED = "entities.alias_linked"` / `ENTITIES_EVENT_ALIAS_UNLINKED = "entities.alias_unlinked"`（`<域>.<动作>` 对齐 user.* 形态）；
- payload `{entity_id, canonical_id, alias, scope, source}`——alias 是归一后文本（lowercase），非敏感载荷；source = `human:<user>` / `dream.entity`（人工补链 vs 自动链同 kind 区分写者）；
- 落库走现有 events DAO；**不进 `/api/events` 路由白名单**（白名单只放记忆变更流）；webhook 按 `entities.*` 通配订阅（`kind_matches` 既有机制零改动）；
- 手工 unlink **不落** `dream.entity` 计数（那是 dream pass 自报计数，两轨不混）。

### T4 Web UI（静态前端模式）

- 新页 `static/html/entities.html`（壳）+ `static/js/entities.js`（照 users/review 页模式：fetch + 表格 + 错误横幅 + `esc()` XSS 纪律）；
- 功能：scope 输入（缺省本人 personal 提示）+ q 过滤框 + 清单表（name/type/aliases 数/degree）+ 行展开（别名表 + 关系列表）+ 行内操作（补别名输入框、删别名按钮 + `confirmDialog`）；
- `common.js` MENU 工作台组加入口（Memories 之后，实体是记忆域数据非账号管理）；i18n 双字典同步（`static/js/i18n.js` zh/en + `locales/ui.yml`——两侧键集守卫测试都会驱动补齐）；
- 写操作直接 fetch 新 REST 面（`api.js` 封装，401 → `/login` 跳转既有）；
- `/graph/entities` Rust 页清单行追加跳转链接到 `/app/entities`（只读页保留）。

### T5 文档滚动 + backlog 回标 + SDD 账本

- `docs/api.md`：§1 实体段四端点（路由表 + 参数/门/错误语义）；
- `docs/architecture.md`：§10 Entity graph 边界段改写（「no manual correction surface at v1」→ 转正记档：unlink/link/事件/门级别；v1 非目标四条记档）；
- `docs/milestones.md`：M100 行；
- round4 backlog：R4-A3 + b19 行回标 ✅；
- SDD 账本收口。

## 5. 测试设计

- **dual_tests**（双后端对等）：unlink 命中/幂等 false/resolve 失效/link-unlink-link 往返；
- **store sqlite/pg 单测**：归一匹配（大小写）、scope 隔离（他 scope 别名不可删）；
- **serve e2e**：四端点全链——清单 q 过滤/分页窗、详情 404/行级不可见 404、补别名三态（200 幂等/400 撞名/409 异目标）、删别名三门级别（Reader 403/Writer 403/Admin 过）+ 404、事件落库断言（events 表查 kind）、无鉴权模式放行；
- **UI 静态面**：entities.html 壳可达 + JS 字典键集守卫随动（两处既有守卫测试驱动）；
- **webhook**：`entities.*` 订阅投递冒烟（既有 webhook 测试模式搭车）。

## 6. 实施序

- T1 store 契约 + 双实现 + dual_tests
- T2 REST 四端点 + serve e2e
- T3 事件（随 T2 落）
- T4 UI 页 + MENU + i18n
- T5 文档滚动 + 回标 + 账本
- 门槛：test-all rc=0（PG 三库真跑）+ clippy -D warnings + fmt --check + accept-m3 全臂绿 → 合并 main
