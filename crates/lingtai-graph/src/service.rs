//! 图谱域服务：图谱查询面后端、跨服务边镜像、实体图谱查询面参数
//! 三槽 + store 视图——Lingtai 门面图谱方法族的领域实现（门面方法
//! 一行委托，setter 由 serve open 链运行时注入）。

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use anyhow::Result;

use lingtai_store::Store;
use lingtai_store::backend::{Entity, NewEdge, StoreBackend, normalize_entity_name};

use crate::hits::{EntityNode, EntitySubGraph, GraphHit, MIN_MATCH_CHARS};
use crate::{EdgeMirrorHook, GraphBackend, RelationalGraph, SubGraph};

/// 图谱域服务（owned 形态持 [`Store`] 视图——与 Lingtai 门面 store 槽
/// 同一后端 Arc）。三槽保留 RwLock（setter 运行时注入语义不变）；读取
/// 克隆快照，不跨 await 持锁（embedder 同款纪律）。
pub struct GraphService {
    /// 图谱查询面后端（spec §12.19）：缺省 [`RelationalGraph`]（挂本
    /// store——SQLite/PG 通用，零新 SQL 零漂移）；serve 按
    /// `[storage.postgres] graph_backend = "age"` 经
    /// [`Self::set_graph_backend`] 换 [`crate::AgeGraph`]（open 链同时
    /// 注入 store 的边写同步钩子 + 启动 rebuild 一次）。
    graph: RwLock<Arc<dyn GraphBackend>>,
    /// 跨服务边镜像槽（spec §12.20）：serve open 链
    /// `graph_backend = "neo4j"` 分支注入 [`crate::Neo4jGraph`]（与
    /// graph 槽同链成对）；缺省 None = 纯表写零镜像零漂移
    /// （[`Self::replace_edges`] 直通 store）。
    edge_mirror: RwLock<Option<Arc<dyn EdgeMirrorHook>>>,
    /// 实体图谱查询面参数（`[dream.entity_graph]` 的消费侧快照，产图侧
    /// 接线同键）：`(enabled, hops)`。缺省 `(false, 1)` = graph_hits 恒空
    /// （REST/MCP wire 键不出现，零漂移）；serve 启动经
    /// [`Self::set_entity_graph_query`] 注入，REST `/api/search` 与 MCP
    /// memory_search 两面同读本槽（配置单点，不各自持配置副本）。hops
    /// 消费时钳 `1..=2`（0 → 1、>2 → 2——`ensure_edge_hops` / serve
    /// `DreamCfg::entity_graph_hops` 同口径）。
    entity_graph: RwLock<(bool, u32)>,
    /// 存储视图（from_arc 共享同一后端 Arc）。
    store: Store,
}

impl GraphService {
    /// 缺省装配：图谱查询面 RelationalGraph（挂本 store——表即图，零新
    /// SQL 零漂移；age 配置时由 open 链替换）、边镜像 None（neo4j 配置
    /// 时注入——纯表写路径零额外动作零漂移）、实体图谱查询面关
    /// （enabled=false，`[dream.entity_graph]` 缺省一致）。
    pub fn new(store: Arc<dyn StoreBackend>) -> Self {
        Self {
            graph: RwLock::new(Arc::new(RelationalGraph::new(store.clone()))),
            edge_mirror: RwLock::new(None),
            entity_graph: RwLock::new((false, 1)),
            store: Store::from_arc(store),
        }
    }

    /// 替换图谱查询面后端（spec §12.19）：serve open 链
    /// `graph_backend = "age"` 分支注入 [`crate::AgeGraph`]（同时由该
    /// 分支注入 store 边写同步钩子 + 启动 rebuild 一次）；缺省不调用
    /// （RelationalGraph 恒挂，SQLite/PG 通用）。
    pub fn set_graph_backend(&self, backend: Arc<dyn GraphBackend>) {
        *self.graph.write().unwrap() = backend;
    }

    /// 注入跨服务边镜像钩子（spec §12.20）：serve open 链
    /// `graph_backend = "neo4j"` 分支注入 [`crate::Neo4jGraph`]（与
    /// [`Self::set_graph_backend`] 同链成对）。缺省不调用（None = 纯表
    /// 写零镜像）。
    pub fn set_edge_mirror(&self, mirror: Arc<dyn EdgeMirrorHook>) {
        *self.edge_mirror.write().unwrap() = Some(mirror);
    }

    /// 同 src 边集全换（dream link pass 等写边的生产路径收口于此）：
    /// 表写（[`StoreBackend::replace_edges`]，**恒为源**）成功提交后
    /// 分派跨服务图镜像（[`EdgeMirrorHook`]——Neo4jGraph 实现）。
    /// - AGE 模式不走本口的镜像段：其图同步是 store 事务内嵌钩子
    ///   （[`lingtai_store::pg::EdgeSyncHook`]，同生共死强一致），本口镜像槽为
    ///   None——两钩子互斥由 open 链的 graph_backend 分派保证；
    /// - 镜像失败 **warn 不回滚不报错**（表已提交恒为源；镜像允许暂时
    ///   落后，serve 启动 rebuild 全量收敛——最终一致，spec §12.20）；
    /// - 镜像槽 None = 纯表写直通（与直调 store.replace_edges
    ///   等价，缺省路径零漂移）。
    pub async fn replace_edges(&self, src_id: &str, edges: &[NewEdge]) -> Result<()> {
        self.store.entities().replace_edges(src_id, edges).await?;
        let mirror = self.edge_mirror.read().unwrap().clone();
        if let Some(mirror) = mirror {
            if let Err(e) = mirror.after_edges_committed(src_id, edges).await {
                // 防御面：Neo4jGraph 实现自消化（warn + 计数后返回 Ok，
                // 见其 after_edges_committed）；外来实现漏消化时兜底 warn
                //（表已提交，任何失败都不可也不需回滚）
                tracing::warn!(
                    error = %e,
                    memory_id = %src_id,
                    "边镜像钩子失败（表写已提交恒为源，不回滚）"
                );
            }
        }
        Ok(())
    }

    /// 图谱邻域查询（spec §12.19，`GET /api/graph` 的核心面）：
    /// 委托挂载的 [`GraphBackend`]（缺省 RelationalGraph；age 配置
    /// 时 AgeGraph——openCypher 变长路径）。`hops ∈ 1..=2` 越界明确报错；
    /// `only_scope` fail-closed 过滤（scope 不符节点剔除、其边不外泄）。
    /// 检索融合路径不经此口（图路 edges_for 直调不变）。
    ///
    /// TTL 过期记忆从本面隐身——
    /// [`GraphEdge`] 无 `source_memory_id` 字段，**两端即记忆**
    /// （DAO 返回面适配：边源集 = 端点集），任一端过期整条边隐身；
    /// nodes 随保留边重算（本面既有语义 nodes = 可见边端点——TTL 滤后
    /// 仍守，不留无边孤点）。**滤边不滤 seed 孤点**（查询正确性优先）
    /// 在本面映射为：过期记忆为查询种子时其全部触达边被剔、响应回到
    /// 「无边种子」空态 200 而非 404（handler 存在性判定走 get 直取，
    /// 「TTL = 检索不可见而非不存在」口径）。判定口径同 graph_hits
    /// 的快审 F2（解析失败 fail-open 不滤）。**在服务单点收口**而
    /// 非 graph.rs 各装配件内插：三个图后端（relational/AGE/Neo4j）+
    /// UI `/graph` 页行为一致（AgeGraph 不持 StoreBackend，装配件内插
    /// 会开后端间口径分叉）。
    pub async fn graph_neighborhood(
        &self,
        seed: &[String],
        hops: u32,
        only_scope: Option<&str>,
    ) -> Result<SubGraph> {
        let backend = self.graph.read().unwrap().clone();
        let mut sub = backend.graph_neighborhood(seed, hops, only_scope).await?;
        let mut endpoint_ids: Vec<String> = Vec::with_capacity(sub.edges.len() * 2);
        for e in &sub.edges {
            endpoint_ids.push(e.src_id.clone());
            endpoint_ids.push(e.dst_id.clone());
        }
        // TTL 过期集批取样板收口进 [`Self::expired_ids`]——无边
        // 早退并入空集判定（memories_by_ids 空集不触库），行为零漂移
        let expired = self.expired_ids(endpoint_ids).await?;
        if expired.is_empty() {
            return Ok(sub);
        }
        sub.edges
            .retain(|e| !expired.contains(&e.src_id) && !expired.contains(&e.dst_id));
        let visible: std::collections::HashSet<&str> = sub
            .edges
            .iter()
            .flat_map(|e| [e.src_id.as_str(), e.dst_id.as_str()])
            .collect();
        sub.nodes.retain(|n| visible.contains(n.id.as_str()));
        Ok(sub)
    }

    /// 实体图谱查询面参数注入（`[dream.entity_graph]`）：serve
    /// 启动单点注入（enabled + hops 两键；hops 钳 `1..=2` 收边——与
    /// [`StoreBackend::relations_from_entities`] 的
    /// `ensure_edge_hops` 同口径，防直连调用方越界）。缺省 `(false, 1)`
    /// = 查询面关（graph_hits 恒空，wire 零漂移）。
    pub fn set_entity_graph_query(&self, enabled: bool, hops: u32) {
        *self.entity_graph.write().unwrap() = (enabled, hops.clamp(1, 2));
    }

    /// 实体图谱查询面开关读数：serve/MCP 两消费面的「恒尝试
    /// 匹配」门（false = 不出 [`Self::search_graph_hits`] 调用，键不出现）。
    pub fn entity_graph_enabled(&self) -> bool {
        self.entity_graph.read().unwrap().0
    }

    /// 实体图谱 hops 读数（钳后形态）：消费面缺省跳数值——
    /// REST `/api/search` 与 MCP memory_search 传本值进
    /// [`Self::search_graph_hits`]（显式 hops 入参留给 eval/测试臂扫参）。
    pub fn entity_graph_hops(&self) -> u32 {
        self.entity_graph.read().unwrap().1.clamp(1, 2)
    }

    /// **graph_hits 消费面**（spec §2.3——Mem0 方式的 lingtai
    /// 适配）：查询串 → 实体锚定 → 子图线性化，产出独立上下文块
    /// （**不做**服务端融合/重排/注入/兜底触发——核心裁定：
    /// graph_hits 是给消费方的独立证据块，「弱结果兜底」是消费方策略）。
    ///
    /// 管线：
    /// 1. **门**：`[dream.entity_graph] enabled`（[`Self::entity_graph`]
    ///    槽，缺省关 → 恒空）+ scope 须为 **personal 前缀**（team/project
    ///    恒空图——递延裁定：抽取面 T2 仅 personal 持有者，消费
    ///    面同口径不扩面）；
    /// 2. **查询实体匹配**（起步形态：查询侧 LLM 抽取递延）：
    ///    查询按空白切 token、逐 token
    ///    [`normalize_entity_name`] 归一（与存储侧同
    ///    归一源防漂移），与 scope 内**候选名集**（canonical 名 ∪ 别名
    ///    ——wire 零变化，别名只在匹配过程内消化）**互相包含**
    ///    判定——token 含名条目（无空格中文整 token 如「怎么部署lingtai」
    ///    内含实体名）或名条目含 token（「pg」命中「pgbouncer」）。互含
    ///    双向召回优先，但有**长度门**：token 与名条目
    ///    （canonical 名与别名同口径）均须 ≥ [`MIN_MATCH_CHARS`] 字符
    ///    ——单字 token（「与」「的」）与单字名的互含是宽匹配噪声主源
    ///    （终审 60 条宽块归因），门后由消费方按 `src_status`/溯源自行
    ///    裁量，精度读数后再收口径。**别名命中解析到 canonical_id 进
    ///    种子**（别名无实体行）；种子去重（同一 canonical 可经名 + 多
    ///    别名重复命中）。别名拉取 fail-open（失败只丢扩展候选不丢
    ///    搜索）；空别名表 = 纯 canonical 现状零漂移；
    /// 3. **子图**：命中实体 id 集为种子，
    ///    [`StoreBackend::relations_from_entities`]（邻接发现无向、返回
    ///    保持有向三元组；hops 钳 `1..=2`）；
    /// 4. **线性化**：实体 id → 规范化名（scope 全实体单查建表），
    ///    逐关系产 [`GraphHit`]；`src_status` 经溯源记忆 id 回查当前
    ///    状态（**不滤** archived/conflict——关系是底账事实，状态标注
    ///    给消费方判；行已物理清理 → 防御形态 `"missing"`）。输出序
    ///    = store 主键确定性序。
    ///
    /// 空 token / 无命中实体 / 无关系 → 空集（合法空态，不出键）。
    /// 存储/查询失败原样上抛（fail-closed，不静默吞错降级）；唯一例外是
    /// 第 2 步的别名拉取——fail-open 裁定（失败只丢扩展候选、
    /// 不丢搜索主路，纯 canonical 形态照常返回）。
    pub async fn search_graph_hits(
        &self,
        q: &str,
        scope: &str,
        hops: u32,
    ) -> Result<Vec<GraphHit>> {
        // 门一：配置开关（缺省关——不触库零成本）
        if !self.entity_graph_enabled() {
            return Ok(Vec::new());
        }
        // 门二：personal 前缀（team/project 恒空图；前缀星/
        // 无 scope 由消费面 [`crate::hits::graph_hits_anchor`] 先行收口，此处对直连
        // 调用方防御性同判）
        if !scope.starts_with("personal:") {
            return Ok(Vec::new());
        }
        // 查询 token 化 + 归一（与存储侧同归一源）
        let tokens: Vec<String> = q
            .split_whitespace()
            .map(normalize_entity_name)
            .filter(|t| !t.is_empty())
            .collect();
        if tokens.is_empty() {
            return Ok(Vec::new());
        }
        // scope 全实体单查（id→名建表与匹配共用——实体表是 scope 内
        // 有界集，起步形态不做名侧预筛）
        let entities = self.store.entities().entities_for(scope, None).await?;
        if entities.is_empty() {
            return Ok(Vec::new());
        }
        // 候选名集扩展 = canonical 名 ∪ 别名（wire 零变化——
        // 别名只在匹配过程内消化，输出三元组仍报 canonical 名）。别名
        // 拉取 fail-open（沿降级铁则：存储抖动只丢扩展候选不丢
        // 搜索——warn 后按空别名集继续，canonical 路径原样可用）
        let aliases = match self.store.entities().list_entity_aliases(scope, None).await {
            Ok(a) => a,
            Err(e) => {
                tracing::warn!(
                    error = %e,
                    scope,
                    "alias pull failed; continuing with canonical names only (fail-open)"
                );
                Vec::new()
            }
        };
        // 互含匹配 + 双长度门：token 与名条目（存储即归一
        // 形态）均须 ≥ [`MIN_MATCH_CHARS`] 字符——单字 token 与单字
        // 实体名的互含是宽匹配噪声主源（终审 60 条宽块归因），两侧
        // 同门（只拦一侧拦不住「与」==实体「与」的精确相等形态）；
        // 长度门同口径覆盖别名条目（单字符别名不参与互含）。
        // 命中对象从「实体」扩为「名条目」：canonical 条目命中入自身
        // id，别名条目命中解析到 canonical_id 进种子（别名无实体行，
        // 种子永远是 canonical 实体 id）；种子 HashSet 去重——同一
        // canonical 可经名 + 多别名重复命中（种子序无关紧要：
        // relations_from_entities 输出按主键确定性序）
        let mut seeds: std::collections::HashSet<String> = std::collections::HashSet::new();
        let name_entries = entities
            .iter()
            .map(|e| (e.name.as_str(), e.id.as_str()))
            .chain(
                aliases
                    .iter()
                    .map(|(alias, canonical_id)| (alias.as_str(), canonical_id.as_str())),
            );
        for (name, id) in name_entries {
            if name.chars().count() >= MIN_MATCH_CHARS
                && tokens.iter().any(|t| {
                    t.chars().count() >= MIN_MATCH_CHARS
                        && (name.contains(t.as_str()) || t.contains(name))
                })
            {
                seeds.insert(id.to_string());
            }
        }
        if seeds.is_empty() {
            return Ok(Vec::new());
        }
        let matched: Vec<String> = seeds.into_iter().collect();
        let relations = self
            .store
            .entities()
            .relations_from_entities(scope, &matched, hops.clamp(1, 2))
            .await?;
        if relations.is_empty() {
            return Ok(Vec::new());
        }
        let names: HashMap<&str, &str> = entities
            .iter()
            .map(|e| (e.id.as_str(), e.name.as_str()))
            .collect();
        // 溯源状态缓存（同源多关系去重回查；快审 F2：附 expired 位）
        let mut status_cache: HashMap<String, (String, bool)> = HashMap::new();
        let mut hits = Vec::with_capacity(relations.len());
        for rel in relations {
            // 两端必在 scope 实体集内（邻接逐步下推，T1 口径）——查不
            // 到名是防御面，跳过该行不炸整块
            let (Some(src_name), Some(dst_name)) = (
                names.get(rel.src_id.as_str()),
                names.get(rel.dst_id.as_str()),
            ) else {
                continue;
            };
            let (src_status, expired) =
                if let Some(cached) = status_cache.get(&rel.source_memory_id) {
                    cached.clone()
                } else {
                    let (s, exp) = self
                        .store
                        .memories()
                        .get_memory(&rel.source_memory_id)
                        .await?
                        .map(|m| {
                            // 快审 F2（口径延伸）：TTL 过期记忆的
                            // 三元组从 graph_hits 隐身——TTL = 信息整体隐身
                            //（hits 主面滤、独立上下文块同滤，不半遮半露）；
                            // 底账关系保留（dream 面治理全量，expiry 可逆）。
                            let exp = m.expires_at.as_deref().is_some_and(|e| {
                                e <= chrono::Utc::now()
                                    .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)
                                    .as_str()
                            });
                            (m.status.as_str().to_string(), exp)
                        })
                        .unwrap_or_else(|| ("missing".to_string(), false));
                    status_cache.insert(rel.source_memory_id.clone(), (s.clone(), exp));
                    (s, exp)
                };
            if expired {
                continue;
            }
            hits.push(GraphHit {
                src_name: src_name.to_string(),
                predicate: rel.predicate.clone(),
                dst_name: dst_name.to_string(),
                source_memory_id: rel.source_memory_id.clone(),
                src_status,
            });
        }
        Ok(hits)
    }

    /// TTL 过期判定（判定口径复用 graph_hits 的快审 F2）：
    /// `expires_at` 非空且时刻 ≤ now 即过期；解析失败
    /// **fail-open 判活不滤**（库内值经记忆写入单点恒为
    /// `normalize_expires_at` 归一的 UTC 定长串，解析失败只可能是绕过
    /// 写入面的脏数据——查询正确性优先，不因脏值误隐身/炸图查询面）。
    /// 边界取 ≤（与 graph_hits 及检索面 TTL 门同口径）。
    fn ttl_expired(expires_at: Option<&str>) -> bool {
        expires_at.is_some_and(|raw| {
            chrono::DateTime::parse_from_rfc3339(raw)
                .is_ok_and(|t| t.with_timezone(&chrono::Utc) <= chrono::Utc::now())
        })
    }

    /// TTL 过期记忆 id 集（双处样板收口：
    /// [`Self::graph_neighborhood`] 与 [`Self::entity_neighborhood`] 共用
    /// 同口径）：id 集 sort/dedup 去重 → [`StoreBackend::memories_by_ids`]
    /// 单查（防 N+1；缺席 id 静默跳过 = 不滤，fail-open）→
    /// [`Self::ttl_expired`] 滤 → 过期 id 集。空集不触库
    /// （memories_by_ids 空集口径）→ 空集（调用方的空集早退语义由此
    /// 天然保形）。
    async fn expired_ids(&self, mut ids: Vec<String>) -> Result<std::collections::HashSet<String>> {
        ids.sort_unstable();
        ids.dedup();
        Ok(self
            .store
            .memories()
            .memories_by_ids(&ids)
            .await?
            .into_iter()
            .filter(|m| Self::ttl_expired(m.expires_at.as_deref()))
            .map(|m| m.id)
            .collect())
    }

    /// 实体图谱邻域查询（`GET /api/graph/entities` 的核心面，spec
    /// 2026-11-28-lingtai-m89-entity-graph）：
    ///
    /// 1. **seed 匹配**：`name` 经 [`normalize_entity_name`]
    ///    归一后在 scope 内**精确**匹配 canonical 名（REST seed 是精确
    ///    名——与 graph_hits 的互含宽匹配有意相左）；canonical miss 再过
    ///    别名表（`resolve_entity_alias`——graph_hits 同口径；别名命中
    ///    解析到 canonical_id）。**双 miss → `Ok(None)`**（消费面出 404，
    ///    seed 悬空同款与图后端解耦的判定源）；
    /// 2. **邻接子图**：canonical id 为种子，
    ///    [`StoreBackend::relations_from_entities`]（邻接发现无向、返回
    ///    保持有向三元组；`hops ∈ 1..=2` 越界明确报错——直连调用方与
    ///    REST handler 双侧同 `ensure_edge_hops` 域）；
    /// 3. **装配**：子图内出现的全部实体（seed + 边两端——seed 无边时
    ///    nodes 含 seed 自身，degree=0）经 [`StoreBackend::entities_by_ids`]
    ///    按 id 精取建表取名/type（消全表实体加载），degree 按无向计数
    ///    （每条边两端各 +1）；nodes 按 `(name, id)`
    ///    升序确定性返回（对齐 `entities_for` 先例），edges 按存储主键
    ///    确定性序。
    ///
    /// 命中但无关系 → `Some(空 edges + seed 单节点)`（合法空态）。scope
    /// 入参与 graph_hits 不同**不做 personal 前缀门**（REST 面由 handler
    /// 的 guard 先行收口；门面信任调用方 scope——`entities_for`/
    /// `entities_by_ids`/`relations_from_entities` 的 scope 过滤天然收口
    /// 租户口径）。
    pub async fn entity_neighborhood(
        &self,
        name: &str,
        scope: &str,
        hops: u32,
    ) -> Result<Option<EntitySubGraph>> {
        let norm = normalize_entity_name(name);
        // seed 解析（按名精查——消 `entities_for(scope, None)` 全表
        // 实体加载）：canonical 精确命中走 `entities_for` 按名形态
        //（(scope, name) 唯一 → 至多一行；**行整体保留**——见下 seed 兜底
        // 合并）；canonical miss 再过别名表（`resolve_entity_alias`——
        // graph_hits 同口径；别名拉取 fail-closed——REST seed 是用户显式
        // 输入，失败上抛而非静默 404，与 graph_hits 的搜索降级语义有意
        // 相左）。**孤儿别名防御**（快审 F1）：抹除清 entities/
        // entity_relations 但不清 entity_aliases——解析出的 canonical_id
        // 须经 `entities_by_ids` 单点探针确认仍在实体表内（旧全量快照
        // `any` 判定的等价精取形态），不在 → 视同双 miss `None`（404，
        // 守住「nodes 恒含 seed」不变量）
        let (seed_id, seed_row) = match self
            .store
            .entities()
            .entities_for(scope, Some(std::slice::from_ref(&norm)))
            .await?
            .into_iter()
            .next()
        {
            Some(e) => (e.id.clone(), e),
            None => {
                let canonical_id = match self
                    .store
                    .entities()
                    .resolve_entity_alias(&norm, scope)
                    .await?
                {
                    Some(cid) => cid,
                    None => return Ok(None),
                };
                let probe = [canonical_id.as_str()];
                let mut hit = self.store.entities().entities_by_ids(scope, &probe).await?;
                if hit.is_empty() {
                    return Ok(None);
                }
                (canonical_id, hit.remove(0))
            }
        };
        let relations = self
            .store
            .entities()
            .relations_from_entities(scope, std::slice::from_ref(&seed_id), hops)
            .await?;
        // 边两端 id 集收集（借引用零 clone；seed 一并入集——seed 无边时
        // nodes 含 seed 自身，degree=0）→ `entities_by_ids` 精取（消全表
        // 实体加载；k 跳扩展所需的 relations 仍全取——
        // 邻接发现面无可下推，见 `relations_from_entities`）
        let mut ids: Vec<&str> = Vec::with_capacity(relations.len() * 2 + 1);
        ids.push(seed_id.as_str());
        for r in &relations {
            ids.push(r.src_id.as_str());
            ids.push(r.dst_id.as_str());
        }
        let mut entities = self.store.entities().entities_by_ids(scope, &ids).await?;
        // seed 行兜底合并（按 id 去重）：关系查询与实体精取非同事务——
        // 窗口内 seed 实体被并发抹除时精取缺席，用 seed 解析时保留的行
        // 回填（旧「全量快照先取后用」的等价面——「nodes 恒含 seed」
        // 不变量不被竞态窗破坏）
        if !entities.iter().any(|e| e.id == seed_id) {
            entities.push(seed_row);
        }
        // **边端点在场过滤**（快审 F2，口径保持）：关系查询与实体精取非
        // 同事务——端点实体行可能已不在（抹除竞态窗 / 悬空关系），
        // wire 契约「每条边两端都出现在 nodes」会被破坏。两端不全在
        // 精取集的边整条丢弃（graph_hits 的 names.get miss → continue
        // 同款防御）。HashSet 判在场（消 `iter().any` 逐边对
        // 全量实体的线性扫）
        let in_snapshot: std::collections::HashSet<&str> =
            entities.iter().map(|e| e.id.as_str()).collect();
        let relations: Vec<_> = relations
            .into_iter()
            .filter(|r| {
                in_snapshot.contains(r.src_id.as_str()) && in_snapshot.contains(r.dst_id.as_str())
            })
            .collect();
        // **TTL 源隐身**（批取样板收口进
        // [`Self::expired_ids`]——本面与 graph_neighborhood 共用同口径）：
        // 溯源记忆 TTL 过期（graph_hits 的快审 F2 同口径，解析失败
        // fail-open 不滤）的三元组从实体邻域隐身；底账关系保留（dream
        // 面治理全量，expiry 可逆）。**滤边不滤 seed 孤点**（查询正确性
        // 优先）：实体无 TTL，seed 节点恒在场——全部邻边被剔时 degree
        // 归 0，而非 404/整块消失。缺席 id 静默跳过 = 不滤（graph_hits
        // 的 missing 防御形态一致）。
        let expired = self
            .expired_ids(
                relations
                    .iter()
                    .map(|r| r.source_memory_id.clone())
                    .collect(),
            )
            .await?;
        let relations: Vec<_> = relations
            .into_iter()
            .filter(|r| !expired.contains(&r.source_memory_id))
            .collect();
        // degree 无向计数（每条边两端各 +1）
        let mut degree: HashMap<&str, u32> = HashMap::new();
        let mut node_ids: std::collections::HashSet<&str> =
            std::collections::HashSet::from([seed_id.as_str()]);
        for rel in &relations {
            node_ids.insert(rel.src_id.as_str());
            node_ids.insert(rel.dst_id.as_str());
            *degree.entry(rel.src_id.as_str()).or_insert(0) += 1;
            *degree.entry(rel.dst_id.as_str()).or_insert(0) += 1;
        }
        // nodes：(name, id) 升序确定性（entities_for 先例）——从精取集
        // 按引用筛/序后统一 to_owned 进 DTO（消全量实体集的
        // 逐行 String clone）
        let mut picked: Vec<&Entity> = entities
            .iter()
            .filter(|e| node_ids.contains(e.id.as_str()))
            .collect();
        picked.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
        let nodes: Vec<EntityNode> = picked
            .into_iter()
            .map(|e| EntityNode {
                id: e.id.clone(),
                name: e.name.clone(),
                type_: e.type_.clone(),
                degree: degree.get(e.id.as_str()).copied().unwrap_or(0),
            })
            .collect();
        Ok(Some(EntitySubGraph {
            nodes,
            edges: relations,
        }))
    }
}
