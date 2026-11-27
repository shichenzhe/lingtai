# M56 per-user 数据导出/抹除（GAP-7：GDPR/离职清理）

> 状态：设计档（裁定经用户 2026-11-27 批准；来源 = gap-backlog GAP-7 + 数据面侦察六项核实）。
> 前置：M50 多用户（users/user_tokens/超管门）、M53 owner 硬门、M48 ScopeView——均已满足。

## 0. 裁定总表

| 裁定 | 内容 |
|---|---|
| **R-M56-1** | **分层抹除**（业界主流 = GDPR 通行形态）：个人数据本体物理删；events 审计流**恒不删**但匿名化 actor；落 tombstone `user.purged` 自证——append-only 契约（architecture.md §events）不破，M52 计数 / M51 追溯 / user.deleted 自证三断言面无损。依据：GDPR Art.30 处理记录是义务（删审计反而违约）、Recital 26 匿名化后不再是个人数据 |
| **R-M56-2** | export 双格式：`?format=jsonl`（缺省，机器可读全字段——Art.20 可携带权）\| `md`（复用 memory_md/transcript_md 渲染，人类可读） |
| **R-M56-3** | 抹除两档：`memories`（记忆+版本链+向量+边+personal 图谱）/ `full`（+transcripts +handoffs）。events 两档恒匿名化 |
| **R-M56-4** | 权限：export 超管或本人（scope_view Some → 强制 u=请求者，M53 同款）；purge **仅超管**（不可逆高危 + 离职场景本人常失联，无自毁路径） |
| **R-M56-5** | **共享资产不删**：`project:<p>`/`team:<t>` 记忆与图谱不动（即使源自该用户——晋升后是团队资产，业界同款）；个人痕迹在幸存行的元数据（memory_versions.actor、events.actor）匿名化为 `human:purged:<sha256(username)[..8]>`（同人多事件同标识、不可逆、可区分） |
| **R-M56-6** | 导出不接 redact：本人导本人/超管有权限，脱敏破坏用途；边界文档明示 |
| **R-M56-7** | **零 schema 迁移**：全部行为面无新表无新列——v18 版本号撞线解除（M57 独占 v18） |
| **R-M56-8** | purge 与删号正交：purge 不动 users/user_tokens 行（「重置」语义）；离职终态 = purge + 既有 DELETE（后者已级联 user_tokens/scope_acl） |

**非目标**：全库 export 的 project scope 跳过修复（既有边界，远期）；UI 操作面（P2）；transcripts 内容级脱敏（T-8 面）；purge 调度化/定时（手动即够）。

## 1. Export（读路径）

- `GET /api/users/{u}/export?format=jsonl|md`（缺省 jsonl；format 非法值 400——沿 serve Query 面惯例。〔勘误 2026-11-27：任务口径原 422，修复回合裁定改 400——query 面 400 与 purge body 面 422 各随其面（explain/direction/status 先例）〕）。
- **内容口径**：`personal:<u>` scope 全部记忆行（**全 status**——含 conflict/archived，数据主体有权拿到全部）+ `owner=u` transcripts（含指针消费面所需的 id/machine/session_id 元数据）。
- **jsonl 形态**：每行一个 JSON 对象；首行 meta（`{"kind":"export.meta", username, generated_at, counts}`），随后 `{"kind":"memory", ...全字段}` / `{"kind":"transcript", ...}`。
- **md 形态**：单流拼接——导出头部 + 逐记忆 `memory_md` frontmatter 块 + transcripts `transcript_md` 块。
- **权限**：超管放行；普通用户强制 `u == 请求者`（scope_view Some 分支，M53 owner 硬门同款语义）否则 404（防探测，与 M53 同文案）；无鉴权/单 token：owner 恒 default，per-user 自然退化为全库（现状语义）。〔勘误 2026-11-27（R-M56-12）：下方「用户不存在 → 404」的 users 前置读**仅多用户形态生效**（判定 = DB users 表有行或 LDAP 配置在场）；无鉴权与单 token 信任态 u 不过前置读——export 按谓词直取（default 部署 = 全库、ghost u = 空 bundle 200）；bootstrap 超管 "default" 是 users 表外配置身份，在场性由配置自证恒过前置读〕
- **响应**：`Content-Type: application/x-ndjson`（jsonl）/ `text/markdown`（md）+ `Content-Disposition: attachment; filename="lingtai-export-<u>.<ext>"`。
- 用户不存在 → 404（与 users 族同款）。

## 2. Purge（删路径）

- `POST /api/users/{u}/purge`，body `{"scope": "memories"|"full"}`（缺省 memories；非法值 422）。**仅超管**（user_management_denied 族）。用户不存在 → 404。**幂等**：重跑对空集操作 = 各计数 0、tombstone 再落一条。〔勘误 2026-11-27（R-M56-12）：「用户不存在 → 404」判定同 §1 勘误——users 前置读仅多用户形态（users 表有行或 LDAP 在场）；信任态（无鉴权/单 token）purge 对任意 u 对称可达（谓词直取，空集幂等全 0）〕
- **memories 档清理序**（FK 硬约束——memory_versions/memory_vectors 先于 memories）：
  1. 定位：`personal:<u>` scope 全部 memories id 集（全 status）
  2. `DELETE memory_versions WHERE memory_id IN 集`
  3. `DELETE memory_vectors WHERE memory_id IN 集`
  4. `memory_edges`：`delete_edges_touching(集)`（既有口）
  5. `DELETE memories WHERE id IN 集`
  6. 图谱：`DELETE entity_relations WHERE scope = 'personal:<u>'` + `DELETE entities WHERE scope = 'personal:<u>'`
  7. 索引文档清理（§4）
- **full 档增量**：+ `DELETE transcripts WHERE owner = u`（该表无 FK 被引，独立）+ handoffs：`DELETE handoffs WHERE from_user = u OR to_user = u`（from 是个人署名、to 是个人收件，双向归属全清）。〔勘误 2026-11-27（R-M56-10）：handoffs 清理**前**先 `UPDATE handoffs SET parent_handoff_id = NULL WHERE parent_handoff_id IN (被抹除单集)`——parent 是审计元数据，置空属悬空容忍家族，幸存交接单（他人单）不受 purge 牵连被 FK 卡死〕
- 〔勘误 2026-11-27（终审小修 I-1/M-1）：两档均另清随 owner 走的缓存/游标族（行数不计入 counts——tombstone 十键保持冻结形态）：gen_cache 的 `l0:o=<u>:` 前缀族（L0 摘要 = LLM 派生个人内容，缓存未命中重算）+ dream_state per-owner 水位键（`enc:o:<u>` 精确 ∪ `:t:<m>:<s>` 会话子键 / `pf:o:<u>` / `lk:o:<u>` / `ent:o:<u>` 精确）；非 per-owner 族（decay_cursor 全局游标、`ug:`/`nm:`/`mj:`/`pv:`/`gv:` 记忆 id 键）与 pre-M18 遗留键（R-M18-4「留痕不动」）不清〕
- **匿名化（两档恒做，R-M56-1/5）**：
  - events：`actor = 'human:<u>'` 的行 → `actor = 'human:purged:<sha256(u)[..8]>'`；**payload 白名单改写**：`user.*` 族（created/token_reset/disabled/enabled/deleted/role_changed/token_revoked/token_issued/ldap_login）payload 的 `username` 键值同改（值 = 同款 hash 形态）；`machine label` 等其余键与其余 kind（`memory.*`/`memories.*`）payload **不动**（memory_id/signal 等已是不可关联 ID）
  - 幸存记忆版本链：`memory_versions.actor = 'human:<u>'` 且所属记忆**未被删**（共享 scope）→ 同款匿名化
  - 匿名化映射在同一事务内生效，hash 形态幂等（已是 purged 形态不重算）
- **tombstone**：`user.purged` 事件（actor = 操作超管 `human:<admin>`，payload `{scope, counts: {memories, versions, vectors, edges, entities, entity_relations, transcripts, handoffs, events_anonymized, surviving_versions_anonymized}, username_purged}`）——「抹除发生过」的自证（GDPR 处理记录）。〔勘误 2026-11-27：原 payload 含 `at` 键——时间以事件行 `at` 列为准（与全部 events 行同位），payload 不重复冗余键；username_purged 值为完整 `human:purged:<sha8>` 形态。〕
- **响应**：200 + 同款 counts JSON（操作者即时可见）。

## 3. 指针悬空与既有容忍（边界记录）

- 幸存行 sources 里的 `lt:edit:`/`lt:deprecate:`/`lt:promote:`/`lt:e:`/`lt:t:` 指向已抹除行 → 悬空。**既有容忍**：M51 开提案检查只查幸存行 sources 前缀不回查目标存在性；entity_relations.source_memory_id 无 FK 悬空静默（src_status 回查缺席）；encode 指针消费（mem_source/REST transcript 双语义）对已删行 = 404 与无行同文案。本里程碑不新增联动清理，spec 级记边界。
- transcripts 被删（full 档）而 encode 记忆已删（memories 档先行）→ 无新增悬空面；晋升到共享 scope 的记忆其 `lt:t:` 指针悬空走上述容忍。

## 4. 索引一致性（新基建）

- **tantivy**：IndexWriter 补按 memory id 删文档路径（`delete_term` on id 字段）——现状只有 add/replace/全量重建。purge 后提交（commit）生效。
- **PG pg_search**：索引随表行 DELETE 自动失效（BM25 索引行内联）——实现时验证 + 测试锁定。
- **vec0（PG）/memory_vectors（sqlite）**：行删即净。
- **一致性校验**：purge 后对已删 id 做 search 探针断言不命中（测试面）；sqlite tantivy 逃生舱与 PG pg_search 双形态同测。

## 5. 零漂移论证

无新配置键、无 schema 迁移、无既有端点行为变化：export/purge 全新路由 additive；未调用时行为逐字节不变。既有断言面零触碰（events 匿名化只在 purge 被调用时发生——测试库断言不涉）。`/api/stats` 五键不动。MCP wire 不动（本里程碑 REST-only）。

## 6. 测试矩阵

- **export**：双格式内容断言（jsonl 逐 kind 计数与字段、md 含 frontmatter）；全 status 含 conflict 行；owner/scope 过滤正确性（他人/共享 scope 不混入）；权限矩阵（本人✓/超管✓/普通他人 404 同文案防探测/未登录 401）；404 用户不存在；无鉴权形态退化全库。
- **purge memories 档**：personal:<u> 全清 + 共享 scope 行数不变断言（R-M56-5 正面锁）；版本链/向量/边零残留（FK 序验证）；图谱 personal 清、共享图谱不动；幂等重跑全 0；索引探针不命中（双后端）。
- **purge full 档**：+transcripts owner 过滤正确（他人 transcripts 不动）+handoffs 双向清。
- **匿名化**：events actor/payload 白名单改写断言（M52 feedback 行 actor 改、memory_id payload 保留）；幸存共享记忆版本链 actor 匿名化；hash 形态与幂等；**匿名化后 M52 summary 计数不变**（计数按 memory_id 回查——匿名化不影响）。
- **tombstone**：payload 计数与实际删除数一致；actor 是操作超管。
- **双后端等价**：上述 sqlite/PG 逐测试成对（PG DSN-gated 静默降级惯例）。
- **e2e**：真 serve 起——建号/落数据/超管 purge/导出验证全链（bin_e2e 或 serve e2e 惯例）。

## 7. 文档滚动

- api.md（+zh）：+2 路由（44→**45** 路由实数对账）/export 双格式/purge 分档与权限。
- architecture.md（+zh）：§5 认证与数据面补 per-user 生命周期一句；数据模型节补「分层抹除语义 + events 匿名化 + tombstone」；已知边界节补指针悬空容忍。
- deployment.md（+zh）：GDPR/离职 runbook（先 export 后 purge、purge+DELETE 组合、tombstone 查证）。
- configuration.md：无新键，不动。
- CLAUDE.md：api.md 路由数同步；backlog 回标 GAP-7=M56。

## 8. 验收口径

不新增 accept 脚本（R-SCRPT-2）；cargo 测试（§6）+ serve e2e 覆盖；test-all 四段 rc=0；未配置态冒烟照旧。
