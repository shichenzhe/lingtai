# M85 spec：记忆级 TTL（A1——expires_at 读面动态隐身）

**立项**：竞品差距第二轮 backlog A 组 A1（2026-11-28，来源 Mem0 2026-06-27 memory TTL）。
**撞号**：原拟 M84——协调线评测读数入档已占（c23e426），让号改 **M85**（第六次撞号让号先例；开线前基点查验拦下）。
**用户裁定**（AskUserQuestion 2026-11-28）：①过期语义 = **读面动态隐身**（数据不动、可逆；不动状态机、dream 不清理——业界「提炼层长」共识 + 软失效铁则）；②写入参数 = **绝对 expires_at**（RFC3339 UTC 归一串，与库内时间列同形）。

## 一、语义条款

- **R-M85-1（schema v21）**：memories 加 `expires_at`（sqlite `TEXT` / PG `TIMESTAMPTZ`；NULL = 永续）。纯加列零回填幂等：sqlite `column_exists` 守卫 ALTER + PG `ADD COLUMN IF NOT EXISTS` + pg_attribute 自愈探针（沿 M83 v20 套路）；**双后端 SCHEMA_VERSION 各自 20→21**（M83 教训：独立常量只改一侧 = PG 第二实例拒连）。
- **R-M85-2（读面动态隐身）**：`expires_at < now` 的行从**检索与列表**隐身（数据不动、可逆）；`include_expired=true` 显式可见（列表查询参数 + MemFilter 字段，缺省 false）。`get` 单条**不过滤带字段**（TTL = 检索不可见而非不存在；消费方由响应字段自知）。
- **R-M85-3（写入面）**：REST save body 可选 `expires_at`（RFC3339，非法形态 400；落库归一 UTC Z 串）；MCP `mem_add` additive 可选键 `expires_at`（wire 冻结契约 additive 键合法，两形态同 schema）。dream 面不产 TTL（缺省不带）。
- **R-M85-4（过滤落点）**：列表面 SQL 直下推（`expires_at IS NULL OR expires_at > now`）；检索面融合后、rerank 截断前**后置过滤**（沿 M10-TA2 view 行过滤先例——over-fetch 窗口 CAP 已有补偿语义，过期行占比极小不为此扩窗；view 路径复用已加载元数据，非 view 路径按窗口批查）。
- **R-M85-5（MemFilter）**：加 `include_expired: bool`（`Default` = false）。既有构造点零漂移（存量行全 NULL 谓词恒过）。
- **R-M85-6（DTO additive）**：REST 记忆响应带 `expires_at`（`skip_serializing_if`——M83 wire 零漂移教训：活行不带 `null` 键）；MCP `mem_search` hits 与 `mem_get` 带 additive 键。
- **R-M85-7（无 dream 清理，记档）**：过期 ≠ 删除——业界「提炼层长」共识 + 软失效铁则（版本链可回滚 + events 审计）；量级治理大头已由 M83 transcripts 保留承担。
- **R-M85-8（逃生舱兼容）**：export 全行含过期行（M56 逃生舱语义同 M83）；抹除面不受影响。
- **R-M85-9（as-of 兼容，记档）**：`get_memory_as_of` 版本链快照为旧 JSON 形态（无 expires_at 键），读回 `None`——历史版本不追溯 TTL 语义，可接受。

## 二、改动面

1. **core/model.rs**：`Memory`/`NewMemory` 加 `expires_at: Option<String>`（既有构造点机械补 `None`）。
2. **core/sqlite.rs + pg.rs**：v21 迁移 + DDL 基线 + row 解码列 + INSERT/UPDATE 绑定 + list 过滤谓词；版本断言族随 21。
3. **core/backend.rs**：`MemFilter.include_expired`；写入面归一工具（RFC3339 → UTC Z 串,与 `retention_cutoff` 同族）。
4. **core/lib.rs**：`hybrid_search_inner` 后置 TTL 过滤步。
5. **serve/api.rs**：save body 可选键 + 列表 `include_expired` 参数 + DTO 字段（skip None）。
6. **lingtai-mcp 三面**：mem_add 键 + hits/get additive 字段。
7. **测试**：sqlite 语义总测（写入带 TTL→检索/列表过期滤→include_expired 可见→get 带字段→永续零漂移→非法 400）+ PG 等价测 + serve/mcp 面 + 既有全量照绿（构造点机械补）。
8. **文档**：architecture/configuration/api 三板块双语 + README 特性速览 + backlog A1 回标。

## 三、实施回标（收尾记录）

- schema v21 双后端（sqlite `migrate_v21` column_exists 守卫 + DDL 基线 / PG `MIGRATE_V21_COLUMN` IF NOT EXISTS + 迁移注册 + pg_attribute to_regclass 自愈探针〔v20 同式〕）；`Memory`/`NewMemory` 加 `expires_at`（构造点 200+ 处批量机械补 `None`——编译器驱动脚本）；`MEMORY_COLS` 双后端单点加列尾。
- 写入面：REST save（AddMemoryRequest additive 键）+ MCP `mem_add`（MemAddParams additive 键 + rest 面透传）；归一工具 `normalize_expires_at`（backend.rs 单点，非法 Invalid → REST 400）。
- 读面：trait `list_memories_ranged` 加 `exclude_expired` 参（**缺省 false = 既有 dream/watch/gen 全量面零漂移**；85 处 `.list_memories(` 调用零改动——仅 REST 端点显式传）；sqlite/PG 谓词 SQL 下推（`(expires_at IS NULL OR expires_at > now)`）；检索面 `MemFilter.include_expired`（缺省 false）+ 融合后 retain（inner 主路 + pure BM25 降级路两挂点——**元数据缺项保活 fail-open**，保「无 TTL 数据世界逐字节零漂移」）。
- DTO additive：`MemoryDto.expires_at` skip None（wire 零漂移——永续行不长 null 键）；REST 列表/检索 `include_expired` 查询参数（同名同语义）。
- dream 面：merge/upgrade 检索构造点显式 `include_expired: true`（治理面全量——提炼层长共识）；无清理 pass（R-M85-7）。
- 测试：sqlite `memory_ttl_semantics`（语义总测）+ `memory_ttl_v20_upgrade`（低版本库升 v21 零回填零漂移）；PG `memory_ttl_semantics_pg`（pg_only 真库等价）；serve `tests/memory_ttl.rs`（REST 端到端：201 带归一键/400 非法/列表滤含/检索滤含/get 带字段/永续零漂移）。
- 文档：api/architecture 双语滚动；README 双语特性行；backlog A1 回标 M85。configuration 板块无滚动（零新配置键——TTL 是行级数据非配置项，原 spec「三板块」实为两板块，如实记）。
- 性能边界（记档）：检索面 TTL 过滤使 pure BM25 降级路从「零元数据加载」变「全量候选加载」（include_expired 缺省 false 恒开过滤条件）——单机千行量级毫秒级，行为零漂移，与 M10 view 面同款取舍。
- 撞号（开线拦下第六次）：原拟 M84——协调线评测读数入档已占（c23e426），让号改 **M85**；分支基点 c23e426。

## 四、快审修复回合（六发现，全修）

- **F1（TTL 写后可改）**：PATCH `/api/memories/{id}` 加可选 `expires_at`（传合法 = 设值归一、不传 = 保旧、非法 400）；store `update_memory` SET 面双后端补 `expires_at` 列；提案 apply（M51）与 rollback 面核验天然保留 TTL（R-M85-9 同语义）。**显式清空双态先不做**（serde None 语义混叠）——记档跟进池。
- **F2（图谱泄漏）**：`search_graph_hits` 装配层过期记忆三元组跳过（溯源回查顺带判 expires_at，缓存扩 (status, expired)）——TTL = 信息整体隐身（hits 主面与 graph_hits 独立块同滤不半遮半露）；底账关系保留（dream 面治理全量、expiry 可逆）。
- **F3（export 逃生舱闭环）**：`memory_md` frontmatter 带 TTL 行附 `expires:` 键（无 TTL 不出键——既有导出零漂移）；`lingtai import` 本家 mirror 格式读回（ParsedEntry.expires_at，仅 mirror 格式——他牌无此概念恒永续）；upsert-by-source 端点接 additive 键（传入即设/不传保旧——watch 客户端零漂移）。
- **F4（归一单点）**：expires_at 归一下沉 `Lingtai::add` 单点（任何调用方进 store 前恒经 normalize——非法 Invalid fail-fast 不静默落永续；双后端落库串同形铁则）；direct 面归一去重（透传）；PG 两处 insert bind 加自产物注释。
- **F5（性能门）**：v21 迁移双后端补部分索引 `idx_memories_ttl`（`WHERE expires_at IS NOT NULL`）；trait `has_ttl_memories()`（EXISTS 走索引 O(1)）；pure BM25 降级路 TTL 过滤门先行——无 TTL 世界回到零额外候选加载。
- **F6（no-op 字段改口）**：dream merge/upgrade 的 `include_expired: true` 改回 false + 注释改口（bm25_search 路径不消费该 flag——索引检索天然含过期行 = 治理全量本义，不设字段免误导）。
- 修复回合回归：serve 端到端测扩 PATCH 三断言（续期复见/不传保旧/非法 400）。

## 五、合并与终审（2026-11-28 收尾记录）

- **合并**：no-ff merge commit **f0b9101**（双父 3e7fd3b + 2f9a0be，协调会话代执行；merge-tree 幂等重算树逐位一致硬终验）。全链：四件核验 → 轻量终审 → 两 Important 清偿（2f9a0be）→ accept-m3 分支树全段 PASS 免复跑（零交汇树恒等）。
- **终审 READY_WITH_MINOR + 两 Important 清偿**（协调派修 2f9a0be，TDD 绿）：I-1 Web UI 编辑面 ui_edit 构造 `expires_at: None` 静默清 TTL → 改 `old.expires_at.clone()` 保旧（与 PATCH 语义对齐——快审 F1 的姊妹漏网）；I-2 `/api/index`（index_view）裸 list_memories 漏滤过期行 → 显式传 exclude（F2 延伸面）。
- **三 Minor 留跟进池**：①`/api/graph` 邻域查询无 TTL 滤（过期记忆的图谱邻接仍可达）②Web UI 列表无 TTL 指示（治理面可视性）③PG `DROP COLUMN` 残态自愈测缺（v21 列探针无专测）。下次触碰对应面顺手补。
- **性能边界终态**：v21 部分索引 + has_ttl 门落地后，无 TTL 世界零额外候选加载（快审 F5 收口，原 spec 性能边界的「恒全量加载」顾虑已消）。
