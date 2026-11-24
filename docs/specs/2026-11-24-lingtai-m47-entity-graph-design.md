# LingTai M47：实体图谱——参照 Mem0 方式的 graph 模式

**状态**：已落地（2026-11-24 合并 main db538a7）
**日期**：2026-11-24（用户拍板「参照 mem0 的方式实现 graph 模式」——图 2.0 判据 A no-go 的翻案）

## 翻案锚（诚实记档）

判据 A（2026-11-24 重议材料 §九）判 no-go 的依据：投入产出（2 个 M44 当量 vs 对标增益 1-3pp vs 无结构病灶）。翻案发生链：用户追问「混合检索无结果时图可否兜底」→ 兜底实测（弱命中种子 1-hop 救援存在但有限）→ 用户追问 Mem0 消费形态 → **Mem0 形态揭示图 2.0 评估时的形态盲区**：判据 A 评估的是「图信号进检索排序」的老形态，Mem0 方式是「图结果作为独立上下文块返回、融合在消费方」——避开了 M21 死因（图信号与向量信号同排序冗余竞争），其增量面（实体消歧聚合 + 关系结构陈述）不进 top-k 指标体系，**判据 A 的读数框架量不到它**。用户据此拍板翻案。

## 核心形态（参照 Mem0，lingtai 语境适配）

### 1. 图模型：实体-关系图（非记忆相似图）

- **节点 = 实体**（人/项目/技术/模块/决策主题），`entities` 表：`(id, name, scope, type?, created_at)`——实体名规范化（大小写折叠）起步，`type` 可空
- **边 = 类型化关系**：`entity_relations` 表：`(src_id, dst_id, predicate, source_memory_id, scope, created_at)`——**每条关系带 `source_memory_id` 溯源**（lingtai 特色：Mem0 无此，审计/消歧翻案依赖它）
- **scope 纪律（M18 同构）**：实体与关系挂 owner scope，跨 scope 不可见
- 无向/有向：三元组是有向（subject→predicate→object），canonical 存储不折叠方向（与 memory_edges 不同——关系语义方向载荷）

### 2. 产图：dream 第八 pass `entity`（异步双写的 lingtai 形态）

- **挂点**：dream pass 序列第八位（link 之后）——不阻 add 主路（Mem0 是 add 时同步抽，lingtai 的 dream 异步形态与 encode/link/audit_on_write 同哲学）
- **抽取**：对新编码记忆 LLM 抽三元组（system prompt 约束：实体名规范化形式、predicate 用短动词/介词短语、无关系输出空数组）——结构化输出强校验清洗（M17/M21 同款纪律）
- **实体合并（消歧起步）**：精确匹配（规范化名）+ 已有实体优先复用；别名/模糊合并递延（`entity_aliases` 表 additive 远期）——判据 C 的最难面从简起步，质量读数后再议
- **水位**：沿 M18 逐 owner 模式（`ent:o:<owner>`）
- **存量回填**：pass 首扫全量（水位零起）——347 段 devlog 库实测成本预估（每 active 记忆 1 次抽取调用）

### 3. 消费：search 的 `graph_hits` 独立块（融合在消费方）

- **REST**：`GET /api/search` 响应 additive 加 `graph_hits` 键（缺省关时不出现——wire additive 纪律）
- **MCP**：`mem_search` 返回 additive 同款（M11 wire 冻结不破）
- **内部流程**：查询串实体匹配（LLM 抽查询实体 or 关键词匹配起步——**起步用关键词/规范化名子串匹配**，查询侧 LLM 抽取递延）→ 匹配实体的 1-2 跳关系子图 → **线性化文本**（「张三 —负责→ 支付模块 —迁移到→ PostgreSQL」形态）→ 每条带 source_memory_id 可下钻
- **不做**：图路加权重排（M21 死因）、结果集注入、兜底触发逻辑（「弱结果时图兜底」是消费方策略——agent 拿到 graph_hits 自己决定怎么用，服务端恒返回有匹配就填）
- **过滤面**：graph_hits 内的实体/关系过 scope + 实体对应记忆状态不滤（实体是抽取面事实——与 memory_edges「边是底账事实，状态是视图维度」同口径；但 source_memory 已 archived/conflict 的关系标注状态，消费方可判）

### 4. 配置与开关

- `[entity_graph]` 段：`enabled`（缺省 **false** = 零漂移 opt-in——M12 纪律 + 抽取管线 LLM 成本未实测；eval/人审读数后议缺省）、`hops`（缺省 1，1-2 钳制防深链爆炸）
- AGE/Neo4j 镜像：递延（M23 适配层在场可复用，起步 SQLite 邻接表为 source of truth——与 memory_edges 同模式；图引擎镜像等显示搜索需求再挂）

## 验证

- 单测：三表 CRUD/迁移/双后端等价、scope 隔离、抽取清洗（坏 JSON/越权 predicate/空抽取）、合并幂等（同记忆重抽不重复建实体）、线性化文本形态、wire additive 三态（关/开无匹配/开有匹配）
- 集成：新记忆 encode → entity pass 产图 → search graph_hits 闭环（红绿）
- **读数面（M47 的判据自设）**：devlog 库全量回填后①实体/关系统计 + 抽样人审（实体准确率、三元组质量）②graph_hits 对 B 类链式查询的补充值（对照 Mem0 形态：graph_hits 是否把 top-k 没带回的关系链带回来）③抽取成本实测（调用数/时延）
- 验收门：人审实体准确率 ≥80% 起步（低于则消歧/抽取 prompt 迭代一轮），graph_hits 对链式查询有实证补充值（至少 B 类 2 条全 miss 查询能经 graph_hits 找到 gold）

## 成本与分期

三 task（存储面 / 抽取 pass / 消费面+读数）≈1.5 个 M44 当量。每阶段可停（T1 停=表在场无产者、T2 停=有图无消费、T3 完=闭环）。
