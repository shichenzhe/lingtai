//! 图谱查询面适配层（GraphBackend）。
//!
//! 用户指令「图谱显示搜索，初期 postgresql AGE，供适配层便于后续扩展
//! 专业图数据库」——本模块是那个适配层：[`GraphBackend`] 独立 trait
//! （不扩 StoreBackend——存储面已大），实现矩阵：
//!
//! - [`RelationalGraph`]：封装既有 [`lingtai_store::backend::StoreBackend::edges_for`]
//!   递归 CTE 语义（复用不重实现），SQLite 与 PG 通用（挂各自 store）；
//!   `memory_edges` 表恒为 source of truth，故 sync/rebuild 皆
//!   零动作（表即镜像）。
//! - [`AgeGraph`]：Apache AGE openCypher 查询面镜像（PG 专用；连接与
//!   扩展探测 + SQL 细节见 [`lingtai_store::pg`] 的 AGE 辅助函数）。图名固定
//!   `'lingtai'`（T1 引导既定）；顶点 label `Memory` 属性
//!   `{id,title,scope,type,status}`，边 label `RELATES` 属性
//!   `{weight,reason}`；无向边按 canonical 存储序
//!   （[`lingtai_store::backend::canonical_edge`]，字典序小者为 src）定向存储，
//!   匹配经无向变长路径 `*1..{hops}`——与 edges_for 递归 CTE 的双端
//!   展开语义等价（等价性由双库用例锁定）。
//! - [`Neo4jGraph`]：Neo4j bolt 驱动（neo4rs）的
//!   第三实现——**专业图数据库首例接入**，兑现适配层「接专业图库
//!   = 加实现」承诺。与 AGE 两处级别差异（spec §12.20 明示）：①一致性
//!   ——AGE 与业务表同库同事务（表图同生共死强一致）；Neo4j 跨进程无
//!   跨库事务，replace_edges 表写提交后经 [`EdgeMirrorHook`] 异步镜像，
//!   失败 warn + 计数不回滚（表恒为源，启动 rebuild 收敛——最终一致）；
//!   ②参数面——openCypher（AGE）无参数绑定通道（文本转义拼接），
//!   Neo4j 原生 Cypher 全程 `$param` 绑定（注入结构性闭死）。
//!   元数据自表装配：Cypher 只供拓扑，
//!   title/scope/type/status 实时自 [`StoreBackend::memories_by_ids`]
//!   装配——图后端持 store 引用而非直连 SQL（与 AgeGraph 持 PG 池同构，
//!   且天然跨 sqlite/PG 两存储——图后端与存储后端解耦首例）。
//!
//! 同步链：AGE 模式下 `memory_edges` 写路径
//! （[`lingtai_store::backend::StoreBackend::replace_edges`]）事务内追加图同步
//! （[`lingtai_store::pg::EdgeSyncHook`]——AgeGraph 实现，挂进 PgStore 的钩子槽，
//! 同一事务提交/回滚）；serve 启动全量 [`GraphBackend::rebuild_graph`]
//! 一次。relational 缺省零同步零开销（钩子槽 None，逐字节零漂移）。
//!
//! 检索融合路径零触碰：图路（edges_for 直调）不经过
//! 本模块——本面只服务新查询/展示 API（/api/graph 与 SVG 页）。
//!
//! ACL fail-closed 口径：`only_scope` 过滤在节点集上收口——scope 不符
//! 节点剔除、两端任一不可见的边不外泄（同判定口径，纯函数
//! `apply_only_scope` 两实现共用，等价性由构造保证）。注：边写
//! 校验已保证库内边恒同 scope 两端，本过滤是查询面的
//! defense-in-depth（显示层不走它就会整库泄漏的防线）。

pub mod hits;
pub mod service;

pub use hits::{EntityNode, EntitySubGraph, GraphHit, MIN_MATCH_CHARS, graph_hits_anchor};
pub use service::GraphService;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result};
use sqlx::postgres::PgPoolOptions;
use sqlx::{PgPool, Row};

use lingtai_store::backend::{Edge, NewEdge, StoreBackend, canonical_edge};

/// 表侧顶点元数据（id → (title, scope, type, status)）——pg.rs 写路径
/// （sync/rebuild/hook）与 AGE 顶点 SET 子句共用。
pub(crate) type VertexMeta = (Option<String>, String, String, String);

/// 邻域查询结果节点：展示面所需的记忆元数据子集。
/// `type`/`status` 为 [`lingtai_types::model::MemoryType`]/[`lingtai_types::model::MemoryStatus`]
/// 的字符串形态（as_str 序列化，与存储列同源）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphNode {
    pub id: String,
    pub title: Option<String>,
    pub scope: String,
    pub type_: String,
    pub status: String,
}

/// 邻域查询结果边：无向边的 canonical 形态
/// （`(src_id, dst_id)` 同 [`lingtai_store::backend::Edge`] 存储序——AGE 侧
/// 读取后经 [`canonical_edge`] 归一，两实现同形）。
#[derive(Debug, Clone, PartialEq)]
pub struct GraphEdge {
    pub src_id: String,
    pub dst_id: String,
    pub weight: f64,
    pub reason: String,
}

/// 邻域子图：`nodes` 按 id 升序、`edges` 按
/// `(src_id, dst_id)` 升序确定性返回（集合等价之外另锁定次序，API 面
/// 输出稳定可断言）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SubGraph {
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
}

/// 图谱查询面后端（适配层核心——专业图库
/// = 加实现，远期 Neo4jGraph 等）。
#[async_trait::async_trait]
pub trait GraphBackend: Send + Sync {
    /// 种子邻域查询：`hops ∈ 1..=2`（与 edges_for 同域钳制，越界明确
    /// 报错）；`only_scope = Some` 时 fail-closed 过滤（scope 不符节点
    /// 剔除、其边不外泄——`apply_only_scope`）。空种子集不触库返回
    /// 空 SubGraph（与 edges_for 零漂移口径一致）。
    async fn graph_neighborhood(
        &self,
        seed: &[String],
        hops: u32,
        only_scope: Option<&str>,
    ) -> Result<SubGraph>;

    /// 增量同步一批边到图镜像（AGE 侧 MERGE 幂等 upsert）。RelationalGraph
    /// 零动作（表即事实源）。
    async fn sync_edges(&self, batch: &[Edge]) -> Result<()>;

    /// 全量重建图镜像：清空后从 `memory_edges` 重灌，返回边数（AGE 侧
    /// 语义）。RelationalGraph 零动作返回 0（表即镜像；relational 模式
    /// 启动不调用本口——零同步零开销）。
    async fn rebuild_graph(&self) -> Result<u64>;
}

/// `graph_neighborhood` 的 hops 域校验：1..=2 之外明确报错——
/// 与 [`lingtai_store::backend::ensure_edge_hops`] 同域（递归 CTE / 变长路径
/// `*1..2` 的 2 跳钳制同源，口径延续到图谱查询面）。
pub(crate) fn ensure_graph_hops(hops: u32) -> Result<()> {
    if (1..=2).contains(&hops) {
        Ok(())
    } else {
        Err(anyhow::anyhow!(
            "graph_neighborhood hops = {hops} 越界（须 1..=2——图邻域 2 跳钳制）"
        ))
    }
}

/// only_scope fail-closed 过滤（两实现共用纯函数）：scope 不符
/// 节点剔除；边两端任一不在（过滤后的）可见节点集 → 边不外泄。节点
/// 元数据缺席（id 有边无行）同按不可见处理——由装配函数先行剔除，
/// 本函数只做 scope 面。
pub(crate) fn apply_only_scope(sub: &mut SubGraph, only_scope: Option<&str>) {
    if let Some(scope) = only_scope {
        sub.nodes.retain(|n| n.scope == scope);
        let visible: HashSet<&str> = sub.nodes.iter().map(|n| n.id.as_str()).collect();
        sub.edges
            .retain(|e| visible.contains(e.src_id.as_str()) && visible.contains(e.dst_id.as_str()));
    }
}

/// 由「边集 + id→节点元数据映射」装配 SubGraph（两实现共用）：节点集 =
/// 边端点 ∩ 元数据在场（fail-closed：元数据缺席的端点不成为节点，
/// 其边随之剔除——与行级 ACL「不可见即不存在」同口径）；边经
/// [`canonical_edge`] 归一（AGE 读回方向可能翻转）后按端点对去重。
pub(crate) fn assemble_subgraph(
    edges_in: Vec<(String, String, f64, String)>,
    meta: &HashMap<String, GraphNode>,
) -> SubGraph {
    // 归一 + 去重：同一无向边只留一行（RelationalGraph 源头已 DISTINCT，
    // AGE 变长路径可能双路径重放——集合口径由本收口兜底）
    let mut by_pair: HashMap<(String, String), (f64, String)> = HashMap::new();
    for (a, b, w, r) in edges_in {
        let (s, d) = canonical_edge(&a, &b);
        by_pair.entry((s, d)).or_insert((w, r));
    }
    // 节点集 = 去重边端点；元数据缺席的端点剔除（其边同剔）
    let mut endpoints: HashSet<String> = HashSet::new();
    for pair in by_pair.keys() {
        endpoints.insert(pair.0.clone());
        endpoints.insert(pair.1.clone());
    }
    endpoints.retain(|id| meta.contains_key(id));
    let edges: Vec<GraphEdge> = by_pair
        .into_iter()
        .filter(|((s, d), _)| endpoints.contains(s) && endpoints.contains(d))
        .map(|((src_id, dst_id), (weight, reason))| GraphEdge {
            src_id,
            dst_id,
            weight,
            reason,
        })
        .collect();
    let nodes: Vec<GraphNode> = endpoints
        .iter()
        .filter_map(|id| meta.get(id).cloned())
        .collect();
    let mut sub = SubGraph { nodes, edges };
    sub.nodes.sort_by(|a, b| a.id.cmp(&b.id));
    sub.edges
        .sort_by(|a, b| (&a.src_id, &a.dst_id).cmp(&(&b.src_id, &b.dst_id)));
    sub
}

/// RelationalGraph：既有递归 CTE 的图谱面封装。
///
/// 挂 `Arc<dyn StoreBackend>`（SQLite / PG 通用）；邻域 = [`StoreBackend::edges_for`]
/// 语义（**复用既有 SQL 不重复实现**）+ 节点元数据装配
/// （[`StoreBackend::memories_by_ids`] by ids 批查）。表即图（source of
/// truth），sync/rebuild 零动作。检索融合路径不经此类（继续直调
/// edges_for，零触碰）。
pub struct RelationalGraph {
    store: Arc<dyn StoreBackend>,
}

impl RelationalGraph {
    /// 由存储后端装配（门面 `Lingtai::assemble` 缺省挂载；PG+AGE 配置
    /// 时被 AgeGraph 替换——[`GraphService::set_graph_backend`]）。
    pub fn new(store: Arc<dyn StoreBackend>) -> Self {
        Self { store }
    }
}

#[async_trait::async_trait]
impl GraphBackend for RelationalGraph {
    async fn graph_neighborhood(
        &self,
        seed: &[String],
        hops: u32,
        only_scope: Option<&str>,
    ) -> Result<SubGraph> {
        ensure_graph_hops(hops)?;
        if seed.is_empty() {
            return Ok(SubGraph::default());
        }
        // 邻域边集：复用既有递归 CTE（种子双向、双端展开、2 跳钳制——
        // 语义由用例矩阵锁定，此处零重实现）
        let edges = self.store.edges_for(seed, hops).await?;
        // 节点元数据批查（by ids 单查询防 N+1）
        let mut ids: Vec<String> = Vec::with_capacity(edges.len() * 2);
        for e in &edges {
            ids.push(e.src_id.clone());
            ids.push(e.dst_id.clone());
        }
        let mems = self.store.memories_by_ids(&ids).await?;
        let meta: HashMap<String, GraphNode> = mems
            .into_iter()
            .map(|m| {
                (
                    m.id.clone(),
                    GraphNode {
                        id: m.id,
                        title: m.title,
                        scope: m.scope,
                        type_: m.type_.as_str().to_string(),
                        status: m.status.as_str().to_string(),
                    },
                )
            })
            .collect();
        let raw: Vec<(String, String, f64, String)> = edges
            .into_iter()
            .map(|e| (e.src_id, e.dst_id, e.weight, e.reason))
            .collect();
        let mut sub = assemble_subgraph(raw, &meta);
        apply_only_scope(&mut sub, only_scope);
        Ok(sub)
    }

    async fn sync_edges(&self, _batch: &[Edge]) -> Result<()> {
        // 零动作：memory_edges 表即图（source of truth）——
        // 写路径已落表，无需镜像同步
        Ok(())
    }

    async fn rebuild_graph(&self) -> Result<u64> {
        // 零动作返回 0：表即镜像无需重建；relational 模式启动不调用本口
        // （零同步零开销——本口存在为 trait 面完整，AGE 替换者
        // 实现真语义）
        Ok(0)
    }
}

/// 图引擎选择（`[storage.postgres] graph_backend`）：serve/cli 两
/// 入口同源经 [`GraphBackendKind::parse`] 收口（[`lingtai_store::pg::Bm25Backend::parse`]
/// 先例——未知取值启动报错，不静默回退）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraphBackendKind {
    /// 缺省：RelationalGraph（既有递归 CTE——零漂移；SQLite 部署恒此值，
    /// 无配置面）。
    Relational,
    /// AGE openCypher 镜像（PG 专用；扩展在场 + 显式开启，缺席启动
    /// 明确报错不静默回落）。
    Age,
    /// Neo4j bolt 镜像：跨服务图引擎——
    /// 与存储后端解耦（sqlite/PG 库 + Neo4j 图均合法组合）；连不上
    /// 启动明确报错不静默回落（同 Age 口径）。
    Neo4j,
}

impl GraphBackendKind {
    /// 配置字符串解析：`"relational"`（缺省）| `"age"` | `"neo4j"`；
    /// 未知取值明确报错（错误文案列出合法域）。
    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "relational" => Ok(Self::Relational),
            "age" => Ok(Self::Age),
            "neo4j" => Ok(Self::Neo4j),
            other => Err(anyhow::anyhow!(
                "graph_backend = {other:?} 未知（合法域 \"relational\" | \"age\" | \"neo4j\"，\
                 不静默回退缺省）"
            )),
        }
    }
}

/// AgeGraph：Apache AGE openCypher 图谱面（PG 专用）。
///
/// 持**专用连接池**（与 PgStore 同库同 DSN）：AGE 会话要求每连接
/// `LOAD 'age'` + `search_path = ag_catalog, ...` 首位（T1 探针实测：缺
/// LOAD → unhandled cypher(cstring)；缺 search_path → AGE 内部操作符
/// 解析失败）——专用池隔离，不污染 store 会话的名称解析。同库保证
/// AGE 图表与业务表**同事务**可达：边写路径的图同步经
/// [`lingtai_store::pg::EdgeSyncHook`] 在 PgStore 的 replace_edges 事务连接上
/// 内嵌执行（[`lingtai_store::pg::EdgeSyncHook::after_replace_edges`]）。
///
/// 邻域查询 = 无向变长路径 `*1..{hops}` 从种子展开（与 edges_for 递归
/// CTE 双端展开语义等价）；节点元数据**自 memories 表实时装配**
/// （T2 评审 Important-2：AGE 只供拓扑，title/scope/type/status 读表
/// ——update_memory/set_status 改表即刻反映，无「陈旧至重启」窗口；
/// 图内顶点属性仅为拓扑锚）。openCypher 文本无参数绑定通道（cypher
/// `$$` 字面串不吃 SQL 参数；AGE v1.5 第三参须裸 Param 节点且 agtype
/// 二进制编码 sqlx 不可产——探针实测，见 `cypher_escape`），
/// id/权重/文本经**校验或转义后拼接**。
#[derive(Clone, Debug)]
pub struct AgeGraph {
    pool: sqlx::PgPool,
}

impl AgeGraph {
    /// 连接 + 探测 + 挂载（open 链 AGE 分支入口，细节见 `age_attach`）：
    /// 扩展预检缺席**明确报错**（文案含 CREATE EXTENSION 指引）；
    /// 专用池 after_connect 挂 AGE 会话前置；图 `'lingtai'` 缺席自动
    /// `create_graph`（幂等 check-then-create）。
    pub async fn attach(dsn: &str) -> Result<Self> {
        age_attach(dsn).await
    }

    /// 由已就绪池构造（pg.rs 辅助函数内部用）。
    pub(crate) fn from_pool(pool: sqlx::PgPool) -> Self {
        Self { pool }
    }

    /// 图查询面所在的专用池（测试夹具清图用）。
    #[cfg(test)]
    pub(crate) fn pool(&self) -> &sqlx::PgPool {
        &self.pool
    }
}

#[async_trait::async_trait]
impl GraphBackend for AgeGraph {
    async fn graph_neighborhood(
        &self,
        seed: &[String],
        hops: u32,
        only_scope: Option<&str>,
    ) -> Result<SubGraph> {
        ensure_graph_hops(hops)?;
        if seed.is_empty() {
            return Ok(SubGraph::default());
        }
        age_neighborhood(&self.pool, seed, hops)
            .await
            .map(|mut sub| {
                apply_only_scope(&mut sub, only_scope);
                sub
            })
    }

    async fn sync_edges(&self, batch: &[Edge]) -> Result<()> {
        age_sync_edges(&self.pool, batch).await
    }

    async fn rebuild_graph(&self) -> Result<u64> {
        age_rebuild(&self.pool).await
    }
}

#[async_trait::async_trait]
impl lingtai_store::pg::EdgeSyncHook for AgeGraph {
    /// replace_edges 同事务图同步：在 store 事务连接上
    /// `LOAD 'age'` + `SET LOCAL search_path` 后执行 cypher：删种子
    /// 触达边 + MERGE 端点顶点（元数据自表侧）+ CREATE 新边集。会话
    /// 残留口径（Minor-7 放词）：`SET LOCAL` 事务级、提交/回滚即还原
    /// （store 会话名称解析零残留）；`LOAD` 是**会话级残留**——AGE 库
    /// 驻留该连接至归还/断开（首次后幂等空转，对 store SQL 功能无影
    /// 响——仅库装载，不改任何名称解析）。失败 → replace_edges 整体
    /// 回滚（表与图同生共死）。
    async fn after_replace_edges(
        &self,
        conn: &mut sqlx::PgConnection,
        src_id: &str,
        edges: &[lingtai_store::backend::NewEdge],
    ) -> Result<()> {
        age_sync_replace_edges(conn, src_id, edges).await
    }
}

// ---- Apache AGE 图谱查询面：AgeGraph 的 SQL 实现（连接/探测/转义/
// cypher 语句构造；GraphBackend 语义层在前） ----

pub(crate) const AGE_GRAPH_NAME: &str = "lingtai";

/// AGE 图查询专用池上限（小：查询短平快，rebuild 串行；与 store 池独立
/// 计量——单写者守卫连接不在此池）。
const AGE_POOL_MAX: u32 = 2;

/// openCypher 字符串字面量转义（拼接通道的注入防线）：AGE 词法器
/// （ag_scanner.l 实测源）支持 `\" \' \/ \\ \b \f \n \r \t \uXXXX`——本
/// 转义器输出恰为其子集；NUL（\u0000 词法器拒绝）明确报错。openCypher
/// 文本无参数绑定通道（cypher `$$` 字面串不吃 SQL 参数；AGE v1.5 第三参
/// 须裸 Param 节点且 agtype 二进制编码 sqlx 不可产——T2 探针实测），故
/// 全部字符串值经本转义后拼接。
pub(crate) fn cypher_escape(s: &str) -> anyhow::Result<String> {
    let mut out = String::with_capacity(s.len() + 2);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\'' => out.push_str("\\'"),
            '"' => out.push_str("\\\""),
            // Critical-1（T2 评审）：`$` 必须转义——外层 SQL 以无标签
            // `$$...$$` 美元引用包 cypher 体，值里的裸 `$`（尤其 `$$`）
            // 会提前闭合引用、余文成为外层 SQL 记号（数据驱动的语句
            // 注入面：reason/title/scope 均为自由文本可达）。
            // `\uXXXX` 词法器还原（探针实证），SQL 文本不再出现裸 `$`。
            '$' => out.push_str("\\u0024"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            // Minor-5：NUL 真报错——AGE 词法器拒绝 `\u0000`（「Unicode
            // code point value 0000 is not allowed」，词法器源实证；
            // 此前文档称报错而实际输出 `\u0000`，自相矛盾，修正为真报错）
            '\0' => anyhow::bail!(
                "字符串含 NUL（U+0000）——openCypher 字面量不可表示（AGE 词法器拒绝 \\u0000），拒绝拼入 cypher"
            ),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    Ok(out)
}

/// 种子 id 集 → cypher `IN [...]` 字面列表：**校验后拼接**——id
/// 域为 ULID/字母数字（`[A-Za-z0-9_-]`，长 ≤128），任一不符明确报错
/// （fail-closed：外部输入进 cypher 文本的唯一通道，白名单校验使引号/
/// 反斜杠/美元引用在构造上不可达——比转义更强的注入防线）。
/// 种子 id 白名单判定：id 域 ULID/字母数字口径
/// （`[A-Za-z0-9_-]`，长 ≤128）。白名单外的 seed 串**视同无匹配**（返回
/// 空集不报错——与 relational 等价：ULID 域外 id 在表内恒无行，edges_for
/// 绑定后自然空集；「无匹配即空集」是两实现统一的种子语义，seed 记忆
/// 存在性 404 由 T3 handler 判定，与图后端解耦）。白名单本身仍是注入
/// 防线：引号/反斜杠/`$` 在构造上不可达，拼接无需转义。
fn is_cypher_seed_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// 白名单内 seed 集 → cypher `IN [...]` 字面列表（调用方先行过滤白名单
/// 外项——见 [`age_neighborhood`] 的空集语义）。
fn cypher_seed_id_list(ids: &[&str]) -> String {
    ids.iter()
        .map(|id| format!("'{id}'"))
        .collect::<Vec<_>>()
        .join(",")
}

/// 顶点元数据（表侧行 → cypher 顶点 `SET` 子句体）：title 缺席置 null
///（清掉可能残留的旧值——SET 无条件覆写，重复写刷新元数据）；行缺席
///（悬空端点——写路径校验不可达的防御面）返回 None（不刷元数据，裸
/// 顶点拓扑在场，查询面经 `n.scope IS NOT NULL` 过滤不外泄）。
fn cypher_vertex_set_body(var: &str, meta: &VertexMeta) -> anyhow::Result<String> {
    let (title, scope, type_, status) = meta;
    let title = match title {
        Some(t) => format!("'{}'", cypher_escape(t)?),
        None => "null".to_string(),
    };
    Ok(format!(
        "{var}.title = {title}, {var}.scope = '{}', {var}.type = '{}', {var}.status = '{}'",
        cypher_escape(scope)?,
        cypher_escape(type_)?,
        cypher_escape(status)?,
    ))
}

/// **AGE rc0 语义防御（探针实测，两阶段顶点写）**：`MERGE ... SET` 的
/// SET 在「同语句内部分顶点为新建」形态下被**静默丢弃**（fresh+fresh
/// 恒落、exists+fresh 丢 fresh 侧——rc0 解析器缺陷），`ON CREATE SET` /
/// `ON MATCH SET` 则整体语法错误。可靠形态 = ① 裸 MERGE 确保在场 →
/// ② `MATCH (n:Memory {id}) SET ...`（MATCH 到的顶点 SET 恒落）。
/// 本函数发①：两端点（+可选边）裸 MERGE。
fn cypher_bare_merge(a: &str, b: &str, with_edge: bool) -> anyhow::Result<String> {
    let edge = if with_edge {
        " MERGE (a)-[r:RELATES]->(b)"
    } else {
        ""
    };
    Ok(format!(
        "SELECT * FROM cypher('{AGE_GRAPH_NAME}', $$ \
         MERGE (a:Memory {{id: '{}'}}) MERGE (b:Memory {{id: '{}'}}){edge} \
         $$) AS (v agtype)",
        cypher_escape(a)?,
        cypher_escape(b)?,
    ))
}

/// 两阶段顶点写的②：单顶点元数据刷新（meta None = 悬空端点防御跳过）。
fn cypher_set_vertex(id: &str, meta: Option<&VertexMeta>) -> anyhow::Result<Option<String>> {
    match meta {
        Some(m) => Ok(Some(format!(
            "SELECT * FROM cypher('{AGE_GRAPH_NAME}', $$ \
             MATCH (n:Memory {{id: '{}'}}) SET {} \
             $$) AS (v agtype)",
            cypher_escape(id)?,
            cypher_vertex_set_body("n", m)?,
        ))),
        None => Ok(None),
    }
}

/// AgeGraph 开链（open 链 `graph_backend = "age"` 分支入口）：
/// ① 扩展预检（裸连接探 `pg_extension`）——缺席**明确报错**（
/// 不静默回落 relational），文案含 CREATE EXTENSION 指引；
/// ② 专用池（after_connect 挂 `LOAD 'age'` + `search_path` 首位
/// ag_catalog——T1 探针：缺 LOAD → unhandled cypher(cstring)；缺
/// search_path → AGE 内部操作符解析失败；专用池隔离，store 会话名称
/// 解析零污染）；
/// ③ 图 `'lingtai'` 在场性（幂等 check-then-create）：缺席才取首启
/// 引导锁，锁内复查后再建——api 角色不持守卫锁，并发首启的竞态由
/// 这把库级锁串行化。
pub(crate) async fn age_attach(dsn: &str) -> anyhow::Result<AgeGraph> {
    // ① 扩展预检：裸连接（不带 AGE 会话前置——扩展缺席时 LOAD 先炸，
    // 探针须在池建立前给出面向部署的明确文案）
    let mut probe = <sqlx::PgConnection as sqlx::Connection>::connect(dsn)
        .await
        .with_context(|| {
            format!(
                "connect AGE probe at {}",
                lingtai_store::pg::redact_dsn(dsn)
            )
        })?;
    let present = sqlx::query("SELECT 1 FROM pg_extension WHERE extname = 'age'")
        .fetch_optional(&mut probe)
        .await
        .context("probe pg_extension for age")?;
    drop(probe);
    anyhow::ensure!(
        present.is_some(),
        "graph_backend = \"age\" 但库 {} 无 AGE 扩展（不静默回落 relational）。\
         请由 DBA 预建：CREATE EXTENSION age;（Apache AGE，PG16 线——镜像 lingtai-age:pg16 \
         编译版或 apache/age 官方镜像；非超级用户会话另需 session_preload_libraries='age' \
         免逐会话 LOAD）；图 'lingtai' 将在就位后自动创建。\
         或改 [storage.postgres] graph_backend = \"relational\"（既有递归 CTE 行为，零功能损失）",
        lingtai_store::pg::redact_dsn(dsn)
    );
    // ② 专用池：每连接 AGE 会话前置
    let pool = PgPoolOptions::new()
        .max_connections(AGE_POOL_MAX)
        .after_connect(|conn, _meta| {
            Box::pin(async move {
                sqlx::query("LOAD 'age'")
                    .execute(&mut *conn)
                    .await
                    .map_err(|e| {
                        sqlx::Error::InvalidArgument(format!(
                            "AGE 会话前置 LOAD 'age' 失败：{e}（非超级用户会话可能无 LOAD 权限——\
                             DBA 可设 session_preload_libraries = 'age' 免逐会话 LOAD）"
                        ))
                    })?;
                sqlx::query("SET search_path = ag_catalog, \"$user\", public")
                    .execute(&mut *conn)
                    .await?;
                Ok(())
            })
        })
        .connect(dsn)
        .await
        .with_context(|| {
            format!(
                "connect AGE graph pool at {}",
                lingtai_store::pg::redact_dsn(dsn)
            )
        })?;
    // ③ 图在场性：在场则零开销；缺席才取引导锁并复查后建图
    if !graph_present(&pool).await? {
        let _boot = lingtai_store::pg::BootLock::acquire(dsn).await?;
        if !graph_present(&pool).await? {
            sqlx::query(&format!(
                "SELECT ag_catalog.create_graph('{AGE_GRAPH_NAME}')"
            ))
            .execute(&pool)
            .await
            .with_context(|| format!("create AGE graph '{AGE_GRAPH_NAME}'"))?;
        }
    }
    Ok(AgeGraph::from_pool(pool))
}

/// 图 `'lingtai'` 在场性探针（幂等 check-then-create 的 check 半边）。
async fn graph_present(pool: &sqlx::PgPool) -> anyhow::Result<bool> {
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM ag_catalog.ag_graph WHERE name = $1")
        .bind(AGE_GRAPH_NAME)
        .fetch_one(pool)
        .await
        .context("list AGE graphs")?;
    Ok(n > 0)
}

/// 表侧顶点元数据批查（id → (title, scope, type, status)；不在场缺席）。
/// AGE 池/事务连接的 search_path 均含 public——业务表非限定名可解析。
async fn fetch_vertex_meta(
    exec: &mut sqlx::PgConnection,
    ids: &[String],
) -> anyhow::Result<std::collections::HashMap<String, VertexMeta>> {
    let mut map = std::collections::HashMap::with_capacity(ids.len());
    if ids.is_empty() {
        return Ok(map);
    }
    let rows =
        sqlx::query("SELECT id, title, scope, type, status FROM memories WHERE id = ANY($1)")
            .bind(ids.to_vec())
            .fetch_all(exec)
            .await
            .context("fetch vertex meta (memories by ids)")?;
    for r in &rows {
        map.insert(
            r.try_get::<String, _>(0).context("decode meta id")?,
            (
                r.try_get::<Option<String>, _>(1)
                    .context("decode meta title")?,
                r.try_get::<String, _>(2).context("decode meta scope")?,
                r.try_get::<String, _>(3).context("decode meta type")?,
                r.try_get::<String, _>(4).context("decode meta status")?,
            ),
        );
    }
    Ok(map)
}

/// AGE 邻域查询（AgeGraph::graph_neighborhood 的 SQL 面；AGE 池上
/// 执行——会话前置已由 after_connect 挂载）。边集 = 无向变长路径
/// `*1..{hops}` UNWIND 展开去重（与 edges_for 递归 CTE 双端展开语义
/// 等价——等价性由双库用例锁定）；节点集 = 边端点的图内顶点（scope
/// 属性在场过滤——悬空裸顶点不外泄，与 relational 侧元数据缺席剔除
/// 同口径）；装配经 [`assemble_subgraph`]（canonical 归一
/// + 确定性排序，两实现同构）。
pub(crate) async fn age_neighborhood(
    pool: &PgPool,
    seed: &[String],
    hops: u32,
) -> anyhow::Result<SubGraph> {
    // 种子语义：白名单外 seed 串视同无匹配（不报错——与 relational
    // 等价：ULID 域外 id 表内恒无行；seed 存在性 404 由 T3 handler 判定）。
    // 全部 seed 落白名单外 → 空集不触库（与空种子口径一致）。
    let valid_seeds: Vec<&str> = seed
        .iter()
        .map(|s| s.as_str())
        .filter(|s| is_cypher_seed_id(s))
        .collect();
    if valid_seeds.is_empty() {
        return Ok(SubGraph::default());
    }
    let seed_list = cypher_seed_id_list(&valid_seeds);
    // 边集（拓扑）：变长路径 + UNWIND 展开（DISTINCT 在 Rust 侧收口——
    // agtype 的 DISTINCT 文本渲染形态不稳定（多列 DISTINCT 下 JSON 带引
    // 号），探针实测，不用）
    let sql_edges = format!(
        "SELECT s::text, d::text, agtype_to_float8(w), r::text \
         FROM cypher('{AGE_GRAPH_NAME}', $$ \
           MATCH (a:Memory)-[rels:RELATES*1..{hops}]-(b:Memory) WHERE a.id IN [{seed_list}] \
           UNWIND rels AS e \
           RETURN startNode(e).id AS s, endNode(e).id AS d, e.weight AS w, e.reason AS r \
         $$) AS (s agtype, d agtype, w agtype, r agtype)"
    );
    let rows = sqlx::query(&sql_edges)
        .fetch_all(pool)
        .await
        .context("AGE neighborhood edges (cypher)")?;
    let mut raw: Vec<(String, String, f64, String)> = Vec::with_capacity(rows.len());
    let mut endpoint_ids: Vec<String> = Vec::with_capacity(rows.len() * 2);
    for r in &rows {
        let s: String = r.try_get(0).context("decode AGE edge src")?;
        let d: String = r.try_get(1).context("decode AGE edge dst")?;
        let w: f64 = r.try_get(2).context("decode AGE edge weight")?;
        let reason: Option<String> = r.try_get(3).context("decode AGE edge reason")?;
        raw.push((s.clone(), d.clone(), w, reason.unwrap_or_default()));
        endpoint_ids.push(s);
        endpoint_ids.push(d);
    }
    if raw.is_empty() {
        return Ok(SubGraph::default());
    }
    // Important-2（T2 评审裁定）：节点元数据**自表装配**——AGE 只供拓扑
    // （边端点 id 集），title/scope/type/status 实时读 memories 表
    // （update_memory/set_status 改表即刻反映，无「陈旧至重启」窗口；
    // only_scope 按现行 scope 判定）。图内顶点属性降为拓扑锚（sync/
    // rebuild 仍写无妨，读不依赖）。表缺席的端点（悬空防御面）自然缺席
    // ——assemble_subgraph 的 fail-closed 剔除与 relational 同口径。
    endpoint_ids.sort();
    endpoint_ids.dedup();
    let mut conn = pool
        .acquire()
        .await
        .context("acquire conn for AGE neighborhood meta")?;
    let meta_rows = fetch_vertex_meta(&mut conn, &endpoint_ids).await?;
    let meta: std::collections::HashMap<String, GraphNode> = meta_rows
        .into_iter()
        .map(|(id, (title, scope, type_, status))| {
            (
                id.clone(),
                GraphNode {
                    id,
                    title,
                    scope,
                    type_,
                    status,
                },
            )
        })
        .collect();
    Ok(assemble_subgraph(raw, &meta))
}

/// AGE 增量边同步（AgeGraph::sync_edges 的 SQL 面；独立事务，幂等
/// MERGE upsert——canonical 方向定向，与全量 rebuild/写路径同步同构）。
pub(crate) async fn age_sync_edges(pool: &PgPool, batch: &[Edge]) -> anyhow::Result<()> {
    if batch.is_empty() {
        return Ok(());
    }
    let mut endpoints: Vec<String> = Vec::with_capacity(batch.len() * 2);
    for e in batch {
        endpoints.push(e.src_id.clone());
        endpoints.push(e.dst_id.clone());
    }
    endpoints.sort();
    endpoints.dedup();
    let mut tx = pool.begin().await.context("begin tx for AGE sync_edges")?;
    let meta = fetch_vertex_meta(&mut tx, &endpoints).await?;
    for e in batch {
        let (a, b) = canonical_edge(&e.src_id, &e.dst_id);
        // 两阶段写（rc0 语义防御，见 [`cypher_bare_merge`]）：裸 MERGE
        // 端点+边 → 逐顶点 MATCH SET 元数据 → MATCH 边 SET 属性
        let mut stmts = vec![cypher_bare_merge(&a, &b, true)?];
        if let Some(sql) = cypher_set_vertex(&a, meta.get(&a))? {
            stmts.push(sql);
        }
        if let Some(sql) = cypher_set_vertex(&b, meta.get(&b))? {
            stmts.push(sql);
        }
        for sql in stmts {
            sqlx::query(&sql)
                .execute(&mut *tx)
                .await
                .with_context(|| format!("AGE sync_edges vertex phase ({a} → {b})"))?;
        }
        let set = format!(
            "SELECT * FROM cypher('{AGE_GRAPH_NAME}', $$ \
             MATCH (a:Memory {{id: '{}'}})-[r:RELATES]->(b:Memory {{id: '{}'}}) \
             SET r.weight = {:?}, r.reason = '{}' \
             $$) AS (v agtype)",
            cypher_escape(&a)?,
            cypher_escape(&b)?,
            e.weight,
            cypher_escape(&e.reason)?,
        );
        sqlx::query(&set)
            .execute(&mut *tx)
            .await
            .with_context(|| format!("AGE SET edge props ({} → {})", a, b))?;
    }
    tx.commit().await.context("commit AGE sync_edges")?;
    Ok(())
}

/// AGE 全量重建（AgeGraph::rebuild_graph 的 SQL 面；单事务：清图 →
/// 表全量重灌 → 返回表内边数）。端点元数据缺席的边跳过（INNER JOIN，
/// fail-closed——与邻域装配的缺席剔除同口径）。
pub(crate) async fn age_rebuild(pool: &PgPool) -> anyhow::Result<u64> {
    let mut tx = pool.begin().await.context("begin tx for AGE rebuild")?;
    sqlx::query(&format!(
        "SELECT * FROM cypher('{AGE_GRAPH_NAME}', $$ MATCH (n) DETACH DELETE n $$) AS (v agtype)"
    ))
    .execute(&mut *tx)
    .await
    .context("AGE rebuild: DETACH DELETE all")?;
    let rows = sqlx::query(
        "SELECT e.src_id, e.dst_id, e.weight, e.reason, \
                ma.title, ma.scope, ma.type, ma.status, \
                mb.title, mb.scope, mb.type, mb.status \
         FROM memory_edges e \
         JOIN memories ma ON ma.id = e.src_id \
         JOIN memories mb ON mb.id = e.dst_id \
         ORDER BY e.src_id, e.dst_id",
    )
    .fetch_all(&mut *tx)
    .await
    .context("AGE rebuild: read memory_edges + endpoint meta")?;
    let n = rows.len();
    for r in &rows {
        let src: String = r.try_get(0).context("decode rebuild src")?;
        let dst: String = r.try_get(1).context("decode rebuild dst")?;
        let weight: f64 = r.try_get(2).context("decode rebuild weight")?;
        let reason: String = r.try_get(3).context("decode rebuild reason")?;
        let meta_a = (
            r.try_get::<Option<String>, _>(4)
                .context("decode rebuild title a")?,
            r.try_get::<String, _>(5)
                .context("decode rebuild scope a")?,
            r.try_get::<String, _>(6).context("decode rebuild type a")?,
            r.try_get::<String, _>(7)
                .context("decode rebuild status a")?,
        );
        let meta_b = (
            r.try_get::<Option<String>, _>(8)
                .context("decode rebuild title b")?,
            r.try_get::<String, _>(9)
                .context("decode rebuild scope b")?,
            r.try_get::<String, _>(10)
                .context("decode rebuild type b")?,
            r.try_get::<String, _>(11)
                .context("decode rebuild status b")?,
        );
        // 两阶段写（rc0 语义防御，见 [`cypher_bare_merge`]）：裸 MERGE
        // 端点 → 逐顶点 MATCH SET → MATCH 端点 CREATE 内联属性边（先清图
        // 边恒新建，内联属性是探针实证的可靠落属性形态）
        let mut stmts = vec![cypher_bare_merge(&src, &dst, false)?];
        if let Some(sql) = cypher_set_vertex(&src, Some(&meta_a))? {
            stmts.push(sql);
        }
        if let Some(sql) = cypher_set_vertex(&dst, Some(&meta_b))? {
            stmts.push(sql);
        }
        for sql in stmts {
            sqlx::query(&sql)
                .execute(&mut *tx)
                .await
                .with_context(|| format!("AGE rebuild vertex phase ({src} → {dst})"))?;
        }
        let sql = format!(
            "SELECT * FROM cypher('{AGE_GRAPH_NAME}', $$ \
             MATCH (a:Memory {{id: '{}'}}) MATCH (b:Memory {{id: '{}'}}) \
             CREATE (a)-[:RELATES {{weight: {weight:?}, reason: '{}'}}]->(b) \
             $$) AS (v agtype)",
            cypher_escape(&src)?,
            cypher_escape(&dst)?,
            cypher_escape(&reason)?,
        );
        sqlx::query(&sql)
            .execute(&mut *tx)
            .await
            .with_context(|| format!("AGE rebuild edge ({src} → {dst})"))?;
    }
    tx.commit().await.context("commit AGE rebuild")?;
    Ok(n as u64)
}

/// replace_edges 同事务图同步（AgeGraph 的 EdgeSyncHook
/// 实现在 store 事务连接上的 SQL 面）：AGE 会话前置 → 删种子触达边
/// （无向匹配，canonical 序下 src 可落在任一侧——与表侧 DELETE 同域）
/// → MERGE 端点顶点（元数据自表侧，同事务已写可见）+ CREATE 新边集
/// （canonical 方向）。失败 → replace_edges 整体回滚。会话残留口径
/// （Minor-7）：`SET LOCAL` 事务级、提交/回滚即还原（store 会话名称
/// 解析零残留）；`LOAD 'age'` 是**会话级残留**——AGE 库驻留该连接至
/// 归还/断开（首次后幂等空转；仅库装载，不改 store SQL 的名称解析）。
pub(crate) async fn age_sync_replace_edges(
    conn: &mut sqlx::PgConnection,
    src_id: &str,
    edges: &[NewEdge],
) -> anyhow::Result<()> {
    sqlx::query("LOAD 'age'")
        .execute(&mut *conn)
        .await
        .context("LOAD 'age'（AGE 图同步前置）")?;
    sqlx::query("SET LOCAL search_path = ag_catalog, \"$user\", public")
        .execute(&mut *conn)
        .await
        .context("SET LOCAL search_path（AGE 图同步前置）")?;
    let mut endpoints: Vec<String> = Vec::with_capacity(edges.len() + 1);
    endpoints.push(src_id.to_string());
    endpoints.extend(edges.iter().map(|e| e.dst_id.clone()));
    endpoints.sort();
    endpoints.dedup();
    let meta = fetch_vertex_meta(conn, &endpoints).await?;
    // 删种子触达边（空批 = 纯删形态——与 replace_edges 语义对齐）
    let del = format!(
        "SELECT * FROM cypher('{AGE_GRAPH_NAME}', $$ \
         MATCH (a:Memory {{id: '{}'}})-[r:RELATES]-(b) DELETE r \
         $$) AS (v agtype)",
        cypher_escape(src_id)?
    );
    sqlx::query(&del)
        .execute(&mut *conn)
        .await
        .with_context(|| format!("AGE delete touching edges of {src_id}"))?;
    for e in edges {
        let (a, b) = canonical_edge(src_id, &e.dst_id);
        // 两阶段写（rc0 语义防御，见 [`cypher_bare_merge`]）：裸 MERGE
        // 端点 → 逐顶点 MATCH SET → CREATE 内联属性边（删触达在前 → 新
        // 边恒新建，内联属性是探针实证的可靠落属性形态）
        let mut stmts = vec![cypher_bare_merge(&a, &b, false)?];
        if let Some(sql) = cypher_set_vertex(&a, meta.get(&a))? {
            stmts.push(sql);
        }
        if let Some(sql) = cypher_set_vertex(&b, meta.get(&b))? {
            stmts.push(sql);
        }
        for sql in stmts {
            sqlx::query(&sql)
                .execute(&mut *conn)
                .await
                .with_context(|| format!("AGE sync vertex phase ({a} → {b})"))?;
        }
        let sql = format!(
            "SELECT * FROM cypher('{AGE_GRAPH_NAME}', $$ \
             MATCH (a:Memory {{id: '{}'}}) MATCH (b:Memory {{id: '{}'}}) \
             CREATE (a)-[:RELATES {{weight: {:?}, reason: '{}'}}]->(b) \
             $$) AS (v agtype)",
            cypher_escape(&a)?,
            cypher_escape(&b)?,
            e.weight,
            cypher_escape(&e.reason)?,
        );
        sqlx::query(&sql)
            .execute(&mut *conn)
            .await
            .with_context(|| format!("AGE sync edge ({a} → {b}) in replace_edges tx"))?;
    }
    Ok(())
}

/// 清空 AGE 图（测试夹具用；rebuild 自带清空——本口独立暴露供夹具）。
#[cfg(test)]
pub(crate) async fn age_wipe_graph(pool: &PgPool) -> anyhow::Result<()> {
    sqlx::query(&format!(
        "SELECT * FROM cypher('{AGE_GRAPH_NAME}', $$ MATCH (n) DETACH DELETE n $$) AS (v agtype)"
    ))
    .execute(pool)
    .await
    .context("AGE wipe graph (test fixture)")?;
    Ok(())
}

/// 拼接通道纯函数单测（T2 评审 Critical-1 补测）：转义器对美元引用
/// /引号/反斜杠/控制字符/多字节码点的形态，与种子白名单域。
#[cfg(test)]
mod age_escape_tests {
    use super::*;

    #[test]
    fn cypher_escape_neutralizes_dollar_quote_breakout() {
        // $$：美元引用逃逸防线——转义后 SQL 文本不再出现裸 $
        let e = cypher_escape("a$$b$c").unwrap();
        assert!(!e.contains('$'), "裸 $ 不得透出：{e:?}");
        assert_eq!(e, "a\\u0024\\u0024b\\u0024c");
        // 混合攻击面：$$ + 引号 + 反斜杠同串
        let e = cypher_escape("x$$'; --\\").unwrap();
        assert!(!e.contains('$'), "{e:?}");
        assert_eq!(e, "x\\u0024\\u0024\\'; --\\\\");
    }

    #[test]
    fn cypher_escape_quotes_backslash_and_breakout_punct() {
        // 引号/双引号/反斜杠转义；外层 SQL 记号字符（-;}){} 与空白原样
        // （cypher 单引号串内无特殊义，转义器无须处理）
        assert_eq!(cypher_escape("'-;}\"\\").unwrap(), "\\'-;}\\\"\\\\");
        // 命名控制字符
        assert_eq!(
            cypher_escape("\n\r\t\u{8}\u{c}").unwrap(),
            "\\n\\r\\t\\b\\f"
        );
        // 未命名控制字符与 DEL：\uXXXX 四位十六进制
        assert_eq!(cypher_escape("\u{1}\u{7f}").unwrap(), "\\u0001\\u007f");
    }

    #[test]
    fn cypher_escape_multibyte_passthrough_and_nul_rejects() {
        // >128 码点原样透传（UTF-8 直达——PG 文本与 cypher 串皆原生）
        assert_eq!(cypher_escape("中文 Café").unwrap(), "中文 Café");
        // NUL：真报错（Minor-5——AGE 词法器拒绝 \u0000，不可表示）
        let err = cypher_escape("a\0b").unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("NUL"), "文案点名 NUL：{msg}");
    }

    #[test]
    fn cypher_seed_whitelist_domain() {
        // 白名单内：ULID 形 + 字母数字/_/-
        assert!(is_cypher_seed_id("01JD8WQ7YTR4SE6AVR72B79TR"));
        assert!(is_cypher_seed_id("abc_XYZ-001"));
        // 白名单外：$$（美元引用）、引号、反斜杠、空白、空串、超长
        assert!(!is_cypher_seed_id("a$$b"));
        assert!(!is_cypher_seed_id("a'b"));
        assert!(!is_cypher_seed_id("a\\b"));
        assert!(!is_cypher_seed_id("a b"));
        assert!(!is_cypher_seed_id(""));
        assert!(!is_cypher_seed_id(&"x".repeat(129)));
        // 列表拼接：白名单内项直拼（构造上无引号/反斜杠/$ 可达）
        assert_eq!(cypher_seed_id_list(&["a1", "b2"]), "'a1','b2'");
    }
}

/// 跨服务边镜像钩子——replace_edges 表写
/// **提交成功后**的图同步分派接口。与 AGE 的 [`lingtai_store::pg::EdgeSyncHook`]
/// （事务内嵌、表图同生共死强一致）相对：Neo4j 跨进程无跨库事务，本
/// 钩子由 [`GraphService::replace_edges`] 在表提交后调用；失败
/// 语义 = **warn + 计数不回滚**（表恒为源纪律；镜像允许暂时
/// 落后，serve 启动 [`GraphBackend::rebuild_graph`] 全量收敛）——即
/// 「同事务强一致（AGE）vs 最终一致 + 重启收敛（Neo4j）」的级别分野
/// 由本接口定型（spec §12.20）。
#[async_trait::async_trait]
pub trait EdgeMirrorHook: Send + Sync {
    /// `edges` 为本批全换后的新边集（与 EdgeSyncHook 同口径：canonical
    /// 归一前的入参原样，钩子内自行归一）；空批 = 纯删形态。返回 Err =
    /// 调用方（[`GraphService::replace_edges`]）兜底 warn（仍不回滚表——
    /// 表已提交）。
    async fn after_edges_committed(&self, src_id: &str, edges: &[NewEdge]) -> Result<()>;
}

/// Neo4j 连接 URI 脱敏：userinfo（neo4j://user:pass@host
/// 形态）替换为 `***`——密码不随 anyhow 错误链进日志/告警（PgStore
/// `redact_dsn` 的同款纪律）。无 userinfo 原样返回。
pub(crate) fn redact_neo4j_uri(uri: &str) -> String {
    match uri.split_once("://") {
        Some((scheme, rest)) => match rest.rsplit_once('@') {
            Some((_userinfo, host)) => format!("{scheme}://***@{host}"),
            None => uri.to_string(),
        },
        None => uri.to_string(),
    }
}

/// Neo4j 边集 MERGE 语句（sync_edges / rebuild / 镜像共用）：
/// canonical 归一后定向 MERGE 端点与边 + SET 属性——值全经 `$rows`
/// 绑定（src/dst/w/rs 无一拼接），幂等 upsert。
const CYPHER_MERGE_EDGE_SET: &str = "UNWIND $rows AS row \
     MERGE (a:Memory {id: row.src}) \
     MERGE (b:Memory {id: row.dst}) \
     MERGE (a)-[r:RELATES]->(b) \
     SET r.weight = row.w, r.reason = row.rs";

/// 边批 → Cypher 参数行（原生绑定的构造面）：canonical 归一定向 +
/// HashMap<String, BoltType>（Bolt 值域原生承载 String/f64——引号/
/// 反斜杠/`$`/非 ASCII 皆为参数值，无词法转义参与）。
fn edge_param_rows(batch: &[Edge]) -> Vec<HashMap<String, neo4rs::BoltType>> {
    batch
        .iter()
        .map(|e| {
            let (s, d) = canonical_edge(&e.src_id, &e.dst_id);
            let mut row = HashMap::with_capacity(4);
            row.insert("src".to_string(), neo4rs::BoltType::from(s));
            row.insert("dst".to_string(), neo4rs::BoltType::from(d));
            row.insert("w".to_string(), neo4rs::BoltType::from(e.weight));
            row.insert("rs".to_string(), neo4rs::BoltType::from(e.reason.clone()));
            row
        })
        .collect()
}

/// Neo4jGraph：Neo4j 图谱面（GraphBackend 第三实现，
/// 专业图数据库首例）。
///
/// 持 [`neo4rs::Graph`]（bolt 连接池，惰性建连——attach 探测见下）+
/// `Arc<dyn StoreBackend>`（元数据自表装配与 rebuild 全量读源，
/// 与 AgeGraph 持同库 PG 池同构；跨 sqlite/PG 通用——图后端
/// 与存储后端解耦首例）+ 镜像失败计数（[`Self::mirror_failure_count`]，
/// 可观测面——/api/stats 冻结不动，计数经结构体方法暴露）。
///
/// 语句面纪律：**全程原生参数绑定 `$param`**（id/weight/reason/种子列
/// 表无一拼接——注入结构性闭死；与 AGE 的转义拼接通道相对）。
/// 唯一例外：变长路径深度 `*1..{hops}` 的 hops 位不可绑参数（Neo4j
/// 语法限制）——hops 已由 `ensure_graph_hops` 钳 1..=2，按白名单值
/// 分派两条字面语句（1/2），无用户数据进文本。写路径经 `start_txn`
/// 显式事务（neo4rs `Graph::run` 对连接失败按 transient 无限退避至
/// 60s——事务路径单发不重试，死端口快败；镜像「删触达 + 建新集」同
/// 事务原子）。读路径经 `Graph::execute`（瞬态自动重试，只读无副作用）。
///
/// 顶点 label `Memory` 属性 `{id}`（拓扑锚——元数据不进图，读侧实时
/// 装配自表）；边 label `RELATES` 属性 `{weight,reason}`；无向边按
/// canonical 存储序定向存储（与 AGE 同构）。
#[derive(Clone)]
pub struct Neo4jGraph {
    graph: neo4rs::Graph,
    store: Arc<dyn StoreBackend>,
    /// 镜像失败计数（Arc 共享：克隆体——驱动与计数同为共享语义——观察
    /// 同一计数器，open 链注入的实例与运维侧克隆读数一致）。
    mirror_failures: Arc<AtomicU64>,
}

/// Debug：驱动/store 句柄无意义面不打，只报失败计数（测试断言与
/// 日志排查的实际观测面）。
impl std::fmt::Debug for Neo4jGraph {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Neo4jGraph")
            .field("mirror_failures", &self.mirror_failure_count())
            .finish_non_exhaustive()
    }
}

impl Neo4jGraph {
    /// 连接 + 探测（open 链 `graph_backend = "neo4j"` 分支入口）：
    /// neo4rs 池**惰性建连**（构造成功 ≠ 服务可达），故以 `start_txn`
    ///（BEGIN 一次往返，不重试）逼出真实握手——连不上**明确报错**
    /// （文案点名配置键 + 脱敏 uri，不静默回落 relational）。
    pub async fn attach(
        uri: &str,
        user: &str,
        password: &str,
        store: Arc<dyn StoreBackend>,
    ) -> Result<Self> {
        let graph = neo4rs::Graph::new(uri, user, password)
            .await
            .with_context(|| format!("create neo4j pool at {}", redact_neo4j_uri(uri)))?;
        graph
            .start_txn()
            .await
            .with_context(|| {
                format!(
                    "graph_backend = \"neo4j\" 但连接失败（明确报错退出，\
                     不静默回落 relational）。检查 [storage.graph.neo4j] \
                     uri/user/password（{}）与 Neo4j 服务可达性（bolt 端口，\
                     缺省 7687）",
                    redact_neo4j_uri(uri)
                )
            })
            .map(drop)?;
        Ok(Self::from_graph(graph, store))
    }

    /// 由已就绪驱动构造（attach 内部用；测试夹具的死端口注入面——池
    /// 惰性建连使「构造成功 + 后续语句必败」可组合，失败容错用例借此
    /// 免容器停启）。
    fn from_graph(graph: neo4rs::Graph, store: Arc<dyn StoreBackend>) -> Self {
        Self {
            graph,
            store,
            mirror_failures: Arc::new(AtomicU64::new(0)),
        }
    }

    /// 镜像同步失败计数（warn 之外的定量可观测面——
    /// /api/stats 五键冻结不动，计数经本口暴露；serve 日志与运维排查用）。
    pub fn mirror_failure_count(&self) -> u64 {
        self.mirror_failures.load(Ordering::Relaxed)
    }

    /// sync_edges 的语句面（公共逻辑抽出供 rebuild 复用）：单语句
    /// UNWIND 批 MERGE（Neo4j 原生 MERGE+SET 无 AGE rc0 的静默丢 SET
    /// 坑）。
    async fn merge_edges_stmt(&self, batch: &[Edge]) -> Result<()> {
        debug_assert!(!batch.is_empty());
        let q = neo4rs::query(CYPHER_MERGE_EDGE_SET).param("rows", edge_param_rows(batch));
        let mut txn = self
            .graph
            .start_txn()
            .await
            .context("begin tx for Neo4j sync_edges")?;
        txn.run(q)
            .await
            .context("Neo4j sync_edges (UNWIND MERGE upsert)")?;
        txn.commit().await.context("commit Neo4j sync_edges")?;
        Ok(())
    }

    /// replace_edges 的镜像同步（[`EdgeMirrorHook`] 的执行面）：与表侧
    /// 「全换」语义对齐——删种子触达边（无向匹配，canonical 序下 src
    /// 可落在任一侧）+ 建新边集，**同一事务原子**（无删后建前的中间
    /// 可见态）。
    async fn mirror_replace(&self, src_id: &str, edges: &[NewEdge]) -> Result<()> {
        let mut txn = self
            .graph
            .start_txn()
            .await
            .context("begin tx for Neo4j edge mirror")?;
        txn.run(
            neo4rs::query("MATCH (a:Memory {id: $src})-[r:RELATES]-(b) DELETE r")
                .param("src", src_id),
        )
        .await
        .with_context(|| format!("Neo4j mirror: delete touching edges of {src_id}"))?;
        if !edges.is_empty() {
            let batch: Vec<Edge> = edges
                .iter()
                .map(|e| Edge {
                    src_id: src_id.to_string(),
                    dst_id: e.dst_id.clone(),
                    weight: e.weight,
                    reason: e.reason.clone(),
                    created_at: chrono::Utc::now(),
                })
                .collect();
            txn.run(neo4rs::query(CYPHER_MERGE_EDGE_SET).param("rows", edge_param_rows(&batch)))
                .await
                .context("Neo4j mirror: merge new edge set")?;
        }
        txn.commit().await.context("commit Neo4j edge mirror")?;
        Ok(())
    }

    /// 清空图内 Memory 顶点（测试夹具用；rebuild 自带清空——本口独立
    /// 暴露供夹具）。
    #[cfg(test)]
    async fn wipe_for_test(&self) -> Result<()> {
        let mut txn = self.graph.start_txn().await.context("begin tx for wipe")?;
        txn.run(neo4rs::query("MATCH (n:Memory) DETACH DELETE n"))
            .await
            .context("Neo4j wipe graph (test fixture)")?;
        txn.commit().await.context("commit Neo4j wipe")?;
        Ok(())
    }
}

#[async_trait::async_trait]
impl GraphBackend for Neo4jGraph {
    async fn graph_neighborhood(
        &self,
        seed: &[String],
        hops: u32,
        only_scope: Option<&str>,
    ) -> Result<SubGraph> {
        ensure_graph_hops(hops)?;
        if seed.is_empty() {
            return Ok(SubGraph::default());
        }
        // hops 白名单字面量分派（1/2 两语句）：Neo4j 参数绑定不支持路径
        // 深度位（`*1..$n` 语法错误）——hops 已钳 1..=2，字面插值无数据面
        let path = match hops {
            1 => "*1..1",
            _ => "*1..2",
        };
        let cypher = format!(
            "MATCH (a:Memory) WHERE a.id IN $ids \
             MATCH (a)-[rels:RELATES{path}]-(b:Memory) \
             UNWIND rels AS e \
             RETURN startNode(e).id AS s, endNode(e).id AS d, e.weight AS w, e.reason AS r"
        );
        // 种子列表原生绑定：任意串（引号/反斜杠/$/非 ASCII）皆值参数，
        // 白名单外 seed 自然无匹配空集不报错——与 AGE 的白名单
        // 空集语义等价，且无拼接面（注入结构性闭死）
        let q = neo4rs::query(&cypher).param("ids", seed.to_vec());
        let mut stream = self
            .graph
            .execute(q)
            .await
            .context("Neo4j neighborhood edges (cypher)")?;
        let mut raw: Vec<(String, String, f64, String)> = Vec::new();
        let mut endpoint_ids: Vec<String> = Vec::new();
        while let Some(row) = stream
            .next()
            .await
            .context("Neo4j neighborhood row stream")?
        {
            let s: String = row.get("s").context("decode Neo4j edge src")?;
            let d: String = row.get("d").context("decode Neo4j edge dst")?;
            let w: Option<f64> = row.get("w").context("decode Neo4j edge weight")?;
            let r: Option<String> = row.get("r").context("decode Neo4j edge reason")?;
            raw.push((
                s.clone(),
                d.clone(),
                w.unwrap_or(0.0),
                r.unwrap_or_default(),
            ));
            endpoint_ids.push(s);
            endpoint_ids.push(d);
        }
        if raw.is_empty() {
            return Ok(SubGraph::default());
        }
        // 元数据自表装配（同构 fetch_vertex_meta）：Cypher 只供
        // 拓扑，title/scope/type/status 实时读 memories 表（改表即刻反映，
        // 无「陈旧至重启」窗口；only_scope 按现行 scope 判定）——经
        // StoreBackend 面跨 sqlite/PG 通用（图/存储解耦）。表缺席的端点
        // 由 assemble_subgraph fail-closed 剔除（与 relational/AGE 同口径）。
        endpoint_ids.sort();
        endpoint_ids.dedup();
        let mems = self
            .store
            .memories_by_ids(&endpoint_ids)
            .await
            .context("Neo4j neighborhood vertex meta (memories by ids)")?;
        let meta: HashMap<String, GraphNode> = mems
            .into_iter()
            .map(|m| {
                (
                    m.id.clone(),
                    GraphNode {
                        id: m.id,
                        title: m.title,
                        scope: m.scope,
                        type_: m.type_.as_str().to_string(),
                        status: m.status.as_str().to_string(),
                    },
                )
            })
            .collect();
        let mut sub = assemble_subgraph(raw, &meta);
        apply_only_scope(&mut sub, only_scope);
        Ok(sub)
    }

    async fn sync_edges(&self, batch: &[Edge]) -> Result<()> {
        if batch.is_empty() {
            return Ok(());
        }
        self.merge_edges_stmt(batch).await
    }

    async fn rebuild_graph(&self) -> Result<u64> {
        // ① 清空（幂等）
        let mut txn = self
            .graph
            .start_txn()
            .await
            .context("begin tx for Neo4j rebuild")?;
        txn.run(neo4rs::query("MATCH (n:Memory) DETACH DELETE n"))
            .await
            .context("Neo4j rebuild: DETACH DELETE all")?;
        txn.commit().await.context("commit Neo4j wipe (rebuild)")?;
        // ② 全量重灌：memory_edges 恒为源——StoreBackend 面
        // 读全量边（全记忆 id 作种子 edges_for(…, 1) = 每条边至少一端
        // 在种子集 → 全集；端点缺席的悬空边自然不入——与 AGE rebuild
        // 的 INNER JOIN 同 fail-closed 口径）
        let mems = self
            .store
            .list_memories(None, None, None, None, None, u32::MAX, 0)
            .await
            .context("Neo4j rebuild: list memories")?;
        if mems.is_empty() {
            return Ok(0);
        }
        let ids: Vec<String> = mems.iter().map(|m| m.id.clone()).collect();
        let edges = self
            .store
            .edges_for(&ids, 1)
            .await
            .context("Neo4j rebuild: read memory_edges (edges_for all ids)")?;
        let n = edges.len() as u64;
        self.sync_edges(&edges).await?;
        Ok(n)
    }
}

#[async_trait::async_trait]
impl EdgeMirrorHook for Neo4jGraph {
    /// replace_edges 提交后的镜像分派：失败在此**自消化**——
    /// warn + 计数后返回 Ok（永不向表写路径回传失败；与 AGE 钩子失败
    /// = 整批回滚的强一致语义相对，spec §12.20 明示）。
    async fn after_edges_committed(&self, src_id: &str, edges: &[NewEdge]) -> Result<()> {
        if let Err(e) = self.mirror_replace(src_id, edges).await {
            self.mirror_failures.fetch_add(1, Ordering::Relaxed);
            tracing::warn!(
                error = %e,
                memory_id = %src_id,
                edges = edges.len(),
                "Neo4j 图镜像同步失败（表已提交恒为源，不回滚；\
                 serve 启动 rebuild 全量收敛；计数 mirror_failure_count +1）"
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod graph_tests {
    use super::*;
    use lingtai_store::backend::NewEdge;
    use lingtai_store::pg::PgStore;
    use lingtai_store::sqlite::SqliteStore;
    use lingtai_types::model::{MemoryStatus, MemoryType, NewMemory};

    // AGE 用例不再持有独立锁：2026-11-25 单容器三库矩阵下 AgeHarness 的
    // `PgStore::connect`（LINGTAI_TEST_AGE_DSN → lingtai_age）与 tantivy /
    // pgsearch 套同实例取同一把单写者守卫 key，`pg_locks` 计数跨库可见——
    // 统一改取 lingtai_store::pg::tests_pg_guard（PG_GUARD），三套互相串行。

    fn nm(body: &str, scope: &str) -> NewMemory {
        NewMemory {
            type_: MemoryType::Episodic,
            scope: scope.into(),
            title: Some(format!("t-{body}")),
            body: body.into(),
            confidence: 0.6,
            status: MemoryStatus::Pending,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
        }
    }

    fn new_edge(dst: &str, weight: f64) -> NewEdge {
        NewEdge {
            dst_id: dst.to_string(),
            weight,
            reason: "rule:knn".to_string(),
        }
    }

    fn edge_row(a: &str, b: &str, w: f64, r: &str) -> Edge {
        Edge {
            src_id: a.to_string(),
            dst_id: b.to_string(),
            weight: w,
            reason: r.to_string(),
            created_at: chrono::Utc::now(),
        }
    }

    /// sqlite + pg(15436) 双后端夹具（RelationalGraph 通用性）；TempDir
    /// 与 PG 锁守卫活到测试结束（dual_tests Harness 同构）。
    struct RelHarness {
        cases: Vec<(&'static str, Arc<dyn StoreBackend>)>,
        _pg_guard: Option<tokio::sync::MutexGuard<'static, ()>>,
        _dir: tempfile::TempDir,
    }

    async fn relational_harness(take_pg_guard: bool) -> RelHarness {
        let dir = tempfile::tempdir().unwrap();
        let sqlite = SqliteStore::open_with_dims(&dir.path().join("lingtai.db"), 2).unwrap();
        let mut cases = vec![("sqlite", Arc::new(sqlite) as Arc<dyn StoreBackend>)];
        let mut guard = None;
        if let Ok(dsn) = std::env::var("LINGTAI_TEST_PG_DSN") {
            // take_pg_guard = false：调用方已持 PG_GUARD 护住（组合用例先取
            // 锁再串两 harness——tokio Mutex 不可重入，重入即永久死锁）
            let g = if take_pg_guard {
                Some(lingtai_store::pg::tests_pg_guard().lock().await)
            } else {
                None
            };
            let pg = PgStore::connect(&dsn, 2, lingtai_store::pg::Bm25Backend::Tantivy)
                .await
                .expect("LINGTAI_TEST_PG_DSN 已设但连接失败");
            pg.truncate_for_test().await.expect("truncate PG 测试表");
            cases.push(("pg", Arc::new(pg) as Arc<dyn StoreBackend>));
            guard = g;
        } else {
            eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，RelationalGraph 用例仅跑 sqlite");
        }
        RelHarness {
            cases,
            _pg_guard: guard,
            _dir: dir,
        }
    }

    /// AGE 容器夹具（15436 AGE 库）：PgStore（业务表）+ AgeGraph（图）同库；
    /// truncate 表 + 清空图。锁守卫活到测试体结束。
    struct AgeHarness {
        pg: PgStore,
        age: AgeGraph,
        _guard: Option<tokio::sync::MutexGuard<'static, ()>>,
    }

    async fn age_harness(take_pg_guard: bool) -> Option<AgeHarness> {
        let Ok(dsn) = std::env::var("LINGTAI_TEST_AGE_DSN") else {
            eprintln!("skip-warn: LINGTAI_TEST_AGE_DSN 未设置，AGE 用例跳过");
            return None;
        };
        // take_pg_guard = false：调用方已持 PG_GUARD（组合用例防重入死锁）
        let g = if take_pg_guard {
            Some(lingtai_store::pg::tests_pg_guard().lock().await)
        } else {
            None
        };
        let pg = PgStore::connect(&dsn, 2, lingtai_store::pg::Bm25Backend::Tantivy)
            .await
            .expect("LINGTAI_TEST_AGE_DSN 已设但连接失败");
        pg.truncate_for_test()
            .await
            .expect("truncate AGE 容器测试表");
        let age = AgeGraph::attach(&dsn).await.expect("AGE 扩展/图就位");
        age_wipe_graph(age.pool()).await.expect("清空 AGE 图");
        Some(AgeHarness { pg, age, _guard: g })
    }

    /// 等价断言用归一（**集合级**口径的确定性形态）：两库 ULID
    /// 不同——节点/边 id 映射到各自库的 **fixture 位序**（调用方传入的
    /// `order` = 插入序；不可用 ULID 排序序——同毫秒随机部两库可
    /// diverge，位映射错位即假红，T1 评审 Important）。归一输出本身也
    /// 按**位序**排序（SubGraph 的确定性排序是 ULID 字典序——两库同毫秒
    /// ULID 相对序可 diverge，直接逐元素比较会序列错位假红；节点按位序
    /// 排、无向边端点对取 (min,max) 位序对后再排——集合级比较的正确形）。
    /// 归一形态：节点 (位序, title?, scope, type, status) / 边
    /// ((两端位序), weight, reason)——title 自 T2 评审 Minor-4 起纳入
    /// 比对维度（两实现同读表侧，理应逐字段一致）。
    type NormNodes<'a> = Vec<(usize, Option<&'a str>, &'a str, &'a str, &'a str)>;
    type NormEdges<'a> = Vec<((usize, usize), f64, &'a str)>;

    fn normalize<'a>(sub: &'a SubGraph, order: &[String]) -> (NormNodes<'a>, NormEdges<'a>) {
        let pos = |id: &str| {
            order
                .iter()
                .position(|x| x == id)
                .expect("id 在 fixture 序内")
        };
        let mut nodes: NormNodes<'a> = sub
            .nodes
            .iter()
            .map(|n| {
                (
                    pos(&n.id),
                    n.title.as_deref(),
                    n.scope.as_str(),
                    n.type_.as_str(),
                    n.status.as_str(),
                )
            })
            .collect();
        nodes.sort_by_key(|(p, ..)| *p);
        let mut edges: NormEdges<'a> = sub
            .edges
            .iter()
            .map(|e| {
                // 无向边：canonical 存储序是 ULID 字典序（两库可 diverge）
                //——位序空间取 (min,max) 对，端点序在两库归一
                let (a, b) = (pos(&e.src_id), pos(&e.dst_id));
                ((a.min(b), a.max(b)), e.weight, e.reason.as_str())
            })
            .collect();
        // 位序对在集内唯一（无向边去重后每对恰一条）——按位序对排序即
        // 确定性（f64 无 Ord，weight/reason 不参与排序键）
        edges.sort_by_key(|a| a.0);
        (nodes, edges)
    }

    /// GraphBackendKind::parse 域：三合法值 + 未知值明确报错（含
    /// "neo4j"；错误文案列出全部合法域）。
    #[test]
    fn graph_backend_kind_parse_domain() {
        assert_eq!(
            GraphBackendKind::parse("relational").unwrap(),
            GraphBackendKind::Relational
        );
        assert_eq!(
            GraphBackendKind::parse("age").unwrap(),
            GraphBackendKind::Age
        );
        assert_eq!(
            GraphBackendKind::parse("neo4j").unwrap(),
            GraphBackendKind::Neo4j
        );
        let err = GraphBackendKind::parse("falkordb").expect_err("未知取值必须报错");
        let msg = format!("{err:#}");
        assert!(
            msg.contains("falkordb") && msg.contains("relational"),
            "文案含取值与合法域：{msg}"
        );
        assert!(
            msg.contains("age") && msg.contains("neo4j"),
            "文案列出全部合法域：{msg}"
        );
    }

    /// ① RelationalGraph 邻域 = edges_for 语义（种子双向、hop 1/2 边界、
    /// only_scope 过滤、hops 域、空种子、sync/rebuild 零动作）。
    #[tokio::test]
    async fn relational_neighborhood_matches_edges_for_semantics() {
        let h = relational_harness(true).await;
        for (name, b) in &h.cases {
            let g = RelationalGraph::new(b.clone());
            // personal 链 m0-m1-m2-m3（累积邻域构造：后写带回边）+
            // team 域独立边 y0-y1（边写校验保证库内边恒同 scope——
            // only_scope 过滤是查询面 defense-in-depth，混合形态由两
            // 个同域组构成）
            let mut ms = Vec::new();
            for i in 0..4 {
                ms.push(
                    b.add_memory(&nm(&format!("链锚{i}"), "personal:hjx"))
                        .await
                        .unwrap(),
                );
            }
            let mut y = Vec::new();
            for i in 0..2 {
                y.push(
                    b.add_memory(&nm(&format!("域锚{i}"), "team:eng"))
                        .await
                        .unwrap(),
                );
            }
            let mut ids: Vec<&str> = ms.iter().map(|m| m.id.as_str()).collect();
            ids.sort_unstable();
            let mut yids: Vec<&str> = y.iter().map(|m| m.id.as_str()).collect();
            yids.sort_unstable();
            b.replace_edges(ids[1], &[new_edge(ids[0], 0.5), new_edge(ids[2], 0.6)])
                .await
                .unwrap();
            b.replace_edges(ids[2], &[new_edge(ids[1], 0.6), new_edge(ids[3], 0.4)])
                .await
                .unwrap();
            b.replace_edges(yids[0], &[new_edge(yids[1], 0.55)])
                .await
                .unwrap();
            // hop=1 种子 m0（小端）：节点 {m0,m1}，边恰 (m0,m1)
            let s1 = g
                .graph_neighborhood(&[ids[0].to_string()], 1, None)
                .await
                .unwrap();
            assert_eq!(
                s1.nodes.iter().map(|n| n.id.as_str()).collect::<Vec<_>>(),
                vec![ids[0], ids[1]],
                "[{name}] hop1 节点集"
            );
            assert_eq!(s1.edges.len(), 1, "[{name}] hop1 边数");
            assert_eq!(
                (s1.edges[0].src_id.as_str(), s1.edges[0].dst_id.as_str()),
                (ids[0], ids[1]),
                "[{name}] canonical 序"
            );
            // 节点元数据装配（title/scope/type/status 来自 memories 行）
            let n1 = s1.nodes.iter().find(|n| n.id == ids[1]).unwrap();
            assert_eq!(n1.scope, "personal:hjx", "[{name}] scope 装配");
            assert_eq!(n1.type_, "episodic", "[{name}] type 装配");
            assert_eq!(n1.status, "pending", "[{name}] status 装配");
            assert!(
                n1.title.as_deref().unwrap().starts_with("t-"),
                "[{name}] title 装配"
            );
            // hop=2：+ (m1,m2)（跨两跳取到）；(m2,m3) 三跳外排除
            let s2 = g
                .graph_neighborhood(&[ids[0].to_string()], 2, None)
                .await
                .unwrap();
            assert_eq!(s2.edges.len(), 2, "[{name}] hop2 边数");
            assert!(
                s2.edges
                    .iter()
                    .any(|e| (e.src_id.as_str(), e.dst_id.as_str()) == (ids[1], ids[2])),
                "[{name}] hop2 跨两跳边取到"
            );
            assert!(
                !s2.nodes.iter().any(|n| n.id == ids[3]),
                "[{name}] 三跳外节点排除"
            );
            // 种子双向（大端种子）：m3 是链末——2 跳经 m2 回取 (m1,m2)
            let sb = g
                .graph_neighborhood(&[ids[3].to_string()], 2, None)
                .await
                .unwrap();
            assert_eq!(sb.edges.len(), 2, "[{name}] 大端种子 2 跳完整");
            assert!(
                sb.edges
                    .iter()
                    .any(|e| (e.src_id.as_str(), e.dst_id.as_str()) == (ids[1], ids[2])),
                "[{name}] 对侧端展开（种子不在 canonical 小端也命中）"
            );
            // only_scope：personal 过滤 = 不过滤（team 组从 personal 种子
            // 不可达——同 scope 不变量）；team 过滤 → 空集（fail-closed）
            let sp = g
                .graph_neighborhood(&[ids[1].to_string()], 2, Some("personal:hjx"))
                .await
                .unwrap();
            let sn = g
                .graph_neighborhood(&[ids[1].to_string()], 2, None)
                .await
                .unwrap();
            assert_eq!(sp, sn, "[{name}] 同域过滤不缩集");
            let st = g
                .graph_neighborhood(&[ids[1].to_string()], 2, Some("team:eng"))
                .await
                .unwrap();
            assert!(
                st.nodes.is_empty() && st.edges.is_empty(),
                "[{name}] 异域过滤空集"
            );
            // team 种子照常工作（scope 无关查询面）
            let sy = g
                .graph_neighborhood(&[yids[0].to_string()], 1, None)
                .await
                .unwrap();
            assert_eq!(sy.edges.len(), 1, "[{name}] team 组邻域");
            // hops 域：0/3 报错
            for bad in [0u32, 3] {
                assert!(
                    g.graph_neighborhood(&[ids[0].to_string()], bad, None)
                        .await
                        .is_err(),
                    "[{name}] hops={bad} 须报错"
                );
            }
            // 空种子：空 SubGraph
            let empty = g.graph_neighborhood(&[], 1, None).await.unwrap();
            assert!(
                empty.nodes.is_empty() && empty.edges.is_empty(),
                "[{name}] 空种子空集"
            );
            // relational 零同步零重建
            g.sync_edges(&[]).await.unwrap();
            assert_eq!(
                g.rebuild_graph().await.unwrap(),
                0,
                "[{name}] relational rebuild 零动作"
            );
        }
    }

    /// ② AGE round-trip（15436 AGE 库真容器）：sync_edges 写入 → neighborhood
    /// 读回（hop=2 跨两跳 + weight/reason/顶点元数据 round-trip +
    /// MERGE 幂等）。
    #[tokio::test]
    async fn age_roundtrip_sync_and_neighborhood() {
        let Some(h) = age_harness(true).await else {
            return;
        };
        let (pg, age) = (&h.pg, &h.age);
        let mut ms = Vec::new();
        for i in 0..3 {
            ms.push(
                pg.add_memory(&nm(&format!("图锚{i}"), "personal:hjx"))
                    .await
                    .unwrap(),
            );
        }
        let mut ids: Vec<&str> = ms.iter().map(|m| m.id.as_str()).collect();
        ids.sort_unstable();
        age.sync_edges(&[
            edge_row(ids[0], ids[1], 0.5, "rule:knn"),
            edge_row(ids[1], ids[2], 0.8, "llm:confirmed 'quoted' \\ slash"),
        ])
        .await
        .unwrap();
        // hop=2 从 ids[0]：两条边 + 三节点（跨两跳）
        let s = age
            .graph_neighborhood(&[ids[0].to_string()], 2, None)
            .await
            .unwrap();
        assert_eq!(s.edges.len(), 2, "AGE hop2 边数");
        assert_eq!(
            s.nodes.iter().map(|n| n.id.as_str()).collect::<Vec<_>>(),
            vec![ids[0], ids[1], ids[2]],
            "AGE 节点集（id 升序）"
        );
        let cross = s
            .edges
            .iter()
            .find(|e| (e.src_id.as_str(), e.dst_id.as_str()) == (ids[1], ids[2]))
            .expect("跨两跳边在场");
        assert!((cross.weight - 0.8).abs() < 1e-9, "weight round-trip");
        assert_eq!(
            cross.reason, "llm:confirmed 'quoted' \\ slash",
            "reason round-trip（引号/反斜杠字面）"
        );
        // hop=1 只直接边
        let s1 = age
            .graph_neighborhood(&[ids[0].to_string()], 1, None)
            .await
            .unwrap();
        assert_eq!(s1.edges.len(), 1, "AGE hop1 边数");
        // 节点元数据（Important-2：自 memories 表实时装配——AGE 只供拓扑）
        let n = s.nodes.iter().find(|n| n.id == ids[2]).unwrap();
        assert_eq!(n.scope, "personal:hjx", "节点 scope（表实时）");
        assert_eq!(n.type_, "episodic", "节点 type（表实时）");
        assert_eq!(n.status, "pending", "节点 status（表实时）");
        assert!(
            n.title.as_deref().unwrap().starts_with("t-"),
            "节点 title（表实时）"
        );
        // only_scope 过滤（AGE 面）：不匹配 scope → 空
        let sf = age
            .graph_neighborhood(&[ids[0].to_string()], 2, Some("team:eng"))
            .await
            .unwrap();
        assert!(
            sf.nodes.is_empty() && sf.edges.is_empty(),
            "only_scope 不符全滤"
        );
        // 表改即刻反映（无「陈旧至重启」窗口）：改 title + scope 后邻域
        // 元数据即时跟随（AGE 顶点属性即便陈旧也不外泄——读不依赖图内属性）
        pg.update_memory(
            ids[2],
            &lingtai_types::model::NewMemory {
                title: Some("renamed".into()),
                scope: "team:eng".into(),
                ..nm("图锚2改", "personal:hjx")
            },
            "test",
            "等价面元数据实时性",
        )
        .await
        .unwrap();
        let s_re = age
            .graph_neighborhood(&[ids[0].to_string()], 2, None)
            .await
            .unwrap();
        let n_re = s_re.nodes.iter().find(|n| n.id == ids[2]).unwrap();
        assert_eq!(
            n_re.title.as_deref(),
            Some("renamed"),
            "改表后 title 即刻反映"
        );
        assert_eq!(n_re.scope, "team:eng", "改表后 scope 即刻反映");
        // only_scope 按现行 scope 判定：team:eng 过滤此时命中 ids[2]
        let s_team = age
            .graph_neighborhood(&[ids[0].to_string()], 2, Some("team:eng"))
            .await
            .unwrap();
        assert!(
            s_team.nodes.iter().any(|n| n.id == ids[2]),
            "only_scope 按现行 scope 命中（陈旧属性不外泄）"
        );
        // 种子语义：白名单外 seed 串视同无匹配（不报错）
        let evil = age
            .graph_neighborhood(&["a$$b'; --".to_string()], 2, None)
            .await
            .unwrap();
        assert!(
            evil.nodes.is_empty() && evil.edges.is_empty(),
            "白名单外 seed 空集不报错"
        );
        // 混合批：白名单外项视同无匹配，合法 seed 照常查询
        let mixed = age
            .graph_neighborhood(&["a$$b".to_string(), ids[0].to_string()], 1, None)
            .await
            .unwrap();
        assert_eq!(
            mixed.edges.len(),
            1,
            "混合批合法 seed 照常（非法项视同无匹配）"
        );
        // 重复 sync 幂等（MERGE）
        age.sync_edges(&[edge_row(ids[0], ids[1], 0.5, "rule:knn")])
            .await
            .unwrap();
        let s2 = age
            .graph_neighborhood(&[ids[0].to_string()], 2, None)
            .await
            .unwrap();
        assert_eq!(s2.edges.len(), 2, "MERGE 幂等无重复边");
    }

    /// ③ rebuild 全量等表（15436 AGE 库）：图先污染（表外 stale 边）→ rebuild
    /// 清空重灌返回表内边数 → 图内容 = memory_edges 表（同库 RelationalGraph
    /// 读表对照逐字节相等）。
    #[tokio::test]
    async fn age_rebuild_equals_table() {
        let Some(h) = age_harness(true).await else {
            return;
        };
        let (pg, age) = (&h.pg, &h.age);
        let mut ms = Vec::new();
        for i in 0..3 {
            ms.push(
                pg.add_memory(&nm(&format!("重建锚{i}"), "personal:hjx"))
                    .await
                    .unwrap(),
            );
        }
        let mut ids: Vec<&str> = ms.iter().map(|m| m.id.as_str()).collect();
        ids.sort_unstable();
        pg.replace_edges(ids[1], &[new_edge(ids[0], 0.5), new_edge(ids[2], 0.6)])
            .await
            .unwrap();
        // 污染：表内不存在的 stale 边（本测试不挂钩子——图与表脱节，图内
        // 仅 stale 边；rebuild 应清 stale 并从表全量重灌）
        age.sync_edges(&[edge_row(ids[0], ids[2], 0.9, "stale")])
            .await
            .unwrap();
        let before = age
            .graph_neighborhood(&[ids[0].to_string()], 2, None)
            .await
            .unwrap();
        assert_eq!(before.edges.len(), 1, "污染态：图内仅 stale 边（表未同步）");
        let n = age.rebuild_graph().await.unwrap();
        assert_eq!(n, 2, "rebuild 返回表内边数");
        // 图内容 = 表内容（对照 RelationalGraph 读同库表）
        let rel = RelationalGraph::new(Arc::new(pg.clone()) as Arc<dyn StoreBackend>);
        for seed in [&ids[0].to_string(), &ids[2].to_string()] {
            let from_age = age
                .graph_neighborhood(std::slice::from_ref(seed), 2, None)
                .await
                .unwrap();
            let from_rel = rel
                .graph_neighborhood(std::slice::from_ref(seed), 2, None)
                .await
                .unwrap();
            assert_eq!(from_age, from_rel, "rebuild 后图 = 表（seed {seed}）");
        }
    }

    /// ④ 配置 "age" 扩展缺席 → attach 明确报错（15436 pgvector 容器无
    /// age 扩展），文案含 CREATE EXTENSION 指引（不静默回落）。
    #[tokio::test]
    async fn age_attach_missing_extension_fails_loud() {
        let Ok(dsn) = std::env::var("LINGTAI_TEST_PG_DSN") else {
            eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置（无 age 缺席容器），用例跳过");
            return;
        };
        let err = AgeGraph::attach(&dsn)
            .await
            .expect_err("age 缺席容器 attach 必须报错");
        let msg = format!("{err:#}");
        assert!(
            msg.contains("CREATE EXTENSION age"),
            "文案含建扩展指引：{msg}"
        );
        assert!(msg.contains("graph_backend"), "文案点名配置键：{msg}");
    }

    /// 集群首启形态下的 AGE 建图：多个实例同时对一个「有 AGE 扩展、尚无
    /// 图」的库 attach，必须全部成功且图恰建一次——check-then-create 的
    /// 并发竞态会让输家撞图名唯一约束。独立临时库（不动共享 AGE 库的图）。
    #[tokio::test(flavor = "multi_thread", worker_threads = 6)]
    async fn age_attach_concurrent_on_fresh_database_creates_graph_once() {
        let Ok(dsn) = std::env::var("LINGTAI_TEST_AGE_DSN") else {
            eprintln!("skip-warn: LINGTAI_TEST_AGE_DSN 未设置，AGE 并发建图用例跳过");
            return;
        };
        let admin = sqlx::PgPool::connect(&dsn).await.unwrap();
        for round in ["a", "b"] {
            let db = format!("lingtai_test_ageboot_{round}_{}", std::process::id());
            sqlx::query(&format!("DROP DATABASE IF EXISTS {db} WITH (FORCE)"))
                .execute(&admin)
                .await
                .unwrap();
            sqlx::query(&format!("CREATE DATABASE {db} TEMPLATE template0"))
                .execute(&admin)
                .await
                .unwrap();
            let fresh = dsn
                .rsplit_once('/')
                .map(|(prefix, _)| format!("{prefix}/{db}"))
                .expect("DSN 非 URL 形");
            let boot = sqlx::PgPool::connect(&fresh).await.unwrap();
            sqlx::query("CREATE EXTENSION age")
                .execute(&boot)
                .await
                .unwrap();
            boot.close().await;

            let mut handles = Vec::new();
            for _ in 0..6 {
                let fresh = fresh.clone();
                handles.push(tokio::spawn(async move {
                    age_attach(&fresh)
                        .await
                        .map(|_| ())
                        .map_err(|e| format!("{e:#}"))
                }));
            }
            let mut failures = Vec::new();
            for h in handles {
                if let Err(e) = h.await.unwrap() {
                    failures.push(e);
                }
            }
            assert!(
                failures.is_empty(),
                "第 {round} 轮：并发 attach 有 {n} 方失败：{failures:?}",
                n = failures.len()
            );
            let check = sqlx::PgPool::connect(&fresh).await.unwrap();
            let graphs: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM ag_catalog.ag_graph WHERE name = 'lingtai'",
            )
            .fetch_one(&check)
            .await
            .unwrap();
            assert_eq!(graphs, 1, "图恰建一次");
            check.close().await;
            sqlx::query(&format!("DROP DATABASE {db} WITH (FORCE)"))
                .execute(&admin)
                .await
                .unwrap();
        }
    }

    /// ⑥ 等价（集合级口径）：同数据两实现 SubGraph 等价
    /// （15436 relational + 15436 age 双库；多 seed × hop 1/2 × scope
    /// 三态，id 归一到 fixture 位序后逐字段比较）。
    #[tokio::test]
    async fn two_impls_subgraph_equivalent() {
        // 组合用例：同线程串 relational + age 两 harness——先整体持 PG_GUARD
        // 再传 false（tokio Mutex 不可重入，双 harness 各自拿锁即永久死锁）
        let _g = lingtai_store::pg::tests_pg_guard().lock().await;
        let h = relational_harness(false).await;
        let Some(rel_pg) = h.cases.iter().find(|c| c.0 == "pg").map(|c| c.1.clone()) else {
            eprintln!("skip-warn: 15436 缺席，等价用例跳过");
            return;
        };
        let Some(ah) = age_harness(false).await else {
            return;
        };
        let rel = RelationalGraph::new(rel_pg.clone());
        let age_store = Arc::new(ah.pg.clone()) as Arc<dyn StoreBackend>;
        // 同一 fixture 写进两库（15436 relational 表 + 15436 表）
        let mut order_by_store: Vec<Vec<String>> = Vec::new();
        for b in [&rel_pg, &age_store] {
            let mut ms = Vec::new();
            for i in 0..4 {
                ms.push(
                    b.add_memory(&nm(&format!("等价锚{i}"), "personal:hjx"))
                        .await
                        .unwrap(),
                );
            }
            let mut ys = Vec::new();
            for i in 0..2 {
                ys.push(
                    b.add_memory(&nm(&format!("等价域锚{i}"), "team:eng"))
                        .await
                        .unwrap(),
                );
            }
            // 位置基准 = fixture 位序（插入序）而非 ULID 排序：同毫秒创建
            // 的 ULID 随机部决定相对序，两库可 diverge——按 ULID 排序建位
            // 置映射会把不同 fixture（title 不同）绑到同位 → 归一假红
            //（T1 评审 Important，实测 4 跑 1 红；插入序在两库确定性一致）
            let ids: Vec<&str> = ms.iter().map(|m| m.id.as_str()).collect();
            let yids: Vec<&str> = ys.iter().map(|m| m.id.as_str()).collect();
            b.replace_edges(ids[1], &[new_edge(ids[0], 0.5), new_edge(ids[2], 0.6)])
                .await
                .unwrap();
            b.replace_edges(ids[2], &[new_edge(ids[1], 0.6), new_edge(ids[3], 0.4)])
                .await
                .unwrap();
            b.replace_edges(yids[0], &[new_edge(yids[1], 0.55)])
                .await
                .unwrap();
            let mut order: Vec<String> = ids.iter().map(|s| s.to_string()).collect();
            order.extend(yids.iter().map(|s| s.to_string()));
            order_by_store.push(order);
        }
        // AGE 侧 rebuild 对齐图（等价前提：图 = 表）
        ah.age.rebuild_graph().await.unwrap();
        // 多 seed × hops × scope：归一后逐字段相等（确定性排序已收口）
        let queries: Vec<(usize, u32, Option<&str>)> = (0..6)
            .flat_map(|i| [(i, 1u32, None), (i, 2, None), (i, 2, Some("personal:hjx"))])
            .collect();
        for (i, hops, scope) in queries {
            let seed_rel = vec![order_by_store[0][i].clone()];
            let seed_age = vec![order_by_store[1][i].clone()];
            let a = rel
                .graph_neighborhood(&seed_rel, hops, scope)
                .await
                .unwrap();
            let b = ah
                .age
                .graph_neighborhood(&seed_age, hops, scope)
                .await
                .unwrap();
            let na = normalize(&a, &order_by_store[0]);
            let nb = normalize(&b, &order_by_store[1]);
            assert_eq!(
                na, nb,
                "seed#{i} hops={hops} scope={scope:?}：两实现归一 SubGraph 相等"
            );
        }
    }

    /// ⑦ 同步链事务边界：钩子注册后 replace_edges 表写 + 图写
    /// 同事务——成功路径图即时反映；失败路径（跨 scope 批被拒）表图同滚
    /// （图不残留被拒端点）。
    #[tokio::test]
    async fn replace_edges_syncs_age_graph_in_same_transaction() {
        let Some(h) = age_harness(true).await else {
            return;
        };
        let (pg, age) = (&h.pg, &h.age);
        pg.set_edge_sync(Arc::new(age.clone()));
        let mut ms = Vec::new();
        for i in 0..2 {
            ms.push(
                pg.add_memory(&nm(&format!("同步锚{i}"), "personal:hjx"))
                    .await
                    .unwrap(),
            );
        }
        let mut ids: Vec<&str> = ms.iter().map(|m| m.id.as_str()).collect();
        ids.sort_unstable();
        pg.replace_edges(ids[0], &[new_edge(ids[1], 0.55)])
            .await
            .unwrap();
        let s = age
            .graph_neighborhood(&[ids[0].to_string()], 1, None)
            .await
            .unwrap();
        assert_eq!(s.edges.len(), 1, "replace_edges 后图即时同步");
        assert!((s.edges[0].weight - 0.55).abs() < 1e-9, "同步边 weight");
        // 失败路径：跨 scope 批被 replace_edges 拒绝 → 图无残留（同事务回滚）
        let y = pg.add_memory(&nm("同步跨域", "team:eng")).await.unwrap();
        assert!(
            pg.replace_edges(ids[0], &[new_edge(&y.id, 0.5)])
                .await
                .is_err()
        );
        let s2 = age
            .graph_neighborhood(&[ids[0].to_string()], 1, None)
            .await
            .unwrap();
        assert_eq!(s2.edges.len(), 1, "失败批表图同滚（原边保留）");
        assert!(s2.nodes.iter().all(|n| n.id != y.id), "被拒跨域节点不进图");
        // Minor-3（T2 评审）：注入失败钩子方向——AGE 写失败 → 表侧同滚
        //（钩子与表写同一事务，图写挂 = 整体回滚，表不留半写）。换新端点
        // 对证明「表滚」（旧边 ids0-ids1 原样保留，新边不入表）。
        let z = pg
            .add_memory(&nm("同步注入锚", "personal:hjx"))
            .await
            .unwrap();
        struct FailSync;
        #[async_trait::async_trait]
        impl lingtai_store::pg::EdgeSyncHook for FailSync {
            async fn after_replace_edges(
                &self,
                _conn: &mut sqlx::PgConnection,
                _src_id: &str,
                _edges: &[lingtai_store::backend::NewEdge],
            ) -> anyhow::Result<()> {
                anyhow::bail!("注入的 AGE 图写失败（测试钩子）")
            }
        }
        pg.set_edge_sync(std::sync::Arc::new(FailSync));
        let err = pg
            .replace_edges(ids[1], &[new_edge(&z.id, 0.5)])
            .await
            .expect_err("钩子失败必须使 replace_edges 整体失败");
        let msg = format!("{err:#}");
        assert!(
            msg.contains("注入的 AGE 图写失败"),
            "错误链携带钩子失败根因：{msg}"
        );
        // 表侧同滚：新边未入表（种子 ids1 的邻域仍是原边）
        let table_edges = pg.edges_for(&[ids[1].to_string()], 1).await.unwrap();
        assert_eq!(table_edges.len(), 1, "AGE 写失败表侧同滚（新边不留表）");
        assert!(
            table_edges
                .iter()
                .all(|e| e.src_id != z.id && e.dst_id != z.id),
            "注入失败批零残留"
        );
        // 图侧同样无新边（钩子在删除/建边前即失败——本批原边保留）
        let s3 = age
            .graph_neighborhood(&[ids[1].to_string()], 1, None)
            .await
            .unwrap();
        assert_eq!(s3.edges.len(), 1, "AGE 写失败图侧无半写");
    }

    /// ⑧ `$` 字面 reason round-trip（T2 评审 nit 的 T4 携带补测，15436
    /// 真容器）：cypher_escape 的 `$` 美元转义（Critical-1 修复——裸 `$`
    /// 不透出 SQL 文本）此前只有纯函数单测
    /// 与探针实证——本用例经两条真实写路径（sync_edges 的 MERGE→SET 路与
    /// replace_edges 钩子的 CREATE 内联路）写入含 `$$`/单 `$`/混合攻击面
    /// 形态的 reason，`graph_neighborhood` 读回须逐字节还原（锁 AGE 词法器
    /// 对 `$` 的还原 + `$$` 美元引用逃逸在真引擎上不复发——Critical-1
    /// 修复的端到端背书）。
    #[tokio::test]
    async fn age_dollar_literal_reason_roundtrip() {
        let Some(h) = age_harness(true).await else {
            return;
        };
        let (pg, age) = (&h.pg, &h.age);
        let mut ms = Vec::new();
        for i in 0..3 {
            ms.push(
                pg.add_memory(&nm(&format!("美元锚{i}"), "personal:hjx"))
                    .await
                    .unwrap(),
            );
        }
        let mut ids: Vec<&str> = ms.iter().map(|m| m.id.as_str()).collect();
        ids.sort_unstable();
        // 路径一（sync_edges：裸 MERGE → MATCH SET）：$$ / 单 $ / 混合攻击面
        let r01 = "llm:$$dollar 'quoted' \\ slash";
        let r12 = "sync:a$b$$c'; -- 注入面";
        let r02 = "$tag$";
        age.sync_edges(&[
            edge_row(ids[0], ids[1], 0.5, r01),
            edge_row(ids[1], ids[2], 0.6, r12),
            edge_row(ids[0], ids[2], 0.7, r02),
        ])
        .await
        .unwrap();
        let s = age
            .graph_neighborhood(&[ids[0].to_string()], 2, None)
            .await
            .unwrap();
        assert_eq!(s.edges.len(), 3, "三条边齐（$ reason 不炸写入）");
        let reason_of = |a: &str, b: &str| {
            s.edges
                .iter()
                .find(|e| (e.src_id.as_str(), e.dst_id.as_str()) == (a, b))
                .map(|e| e.reason.as_str())
                .unwrap_or_else(|| panic!("边 {a}–{b} 在场"))
        };
        assert_eq!(reason_of(ids[0], ids[1]), r01, "sync 路径 $$ 字面还原");
        assert_eq!(reason_of(ids[1], ids[2]), r12, "sync 路径混合攻击面还原");
        assert_eq!(reason_of(ids[0], ids[2]), r02, "sync 路径 $tag$ 还原");
        // 路径二（replace_edges 钩子：CREATE 内联属性）：触达 ids[1] 的边
        // 全换为含 $ 新 reason（(ids[0], ids[2]) 不受触达、reason 保持）
        pg.set_edge_sync(Arc::new(age.clone()));
        let ne = |dst: &str, r: &str| NewEdge {
            dst_id: dst.to_string(),
            weight: 0.55,
            reason: r.to_string(),
        };
        pg.replace_edges(
            ids[1],
            &[ne(ids[0], "hook:$x$$y 'q'"), ne(ids[2], "hook:纯$单发")],
        )
        .await
        .unwrap();
        let s2 = age
            .graph_neighborhood(&[ids[0].to_string()], 2, None)
            .await
            .unwrap();
        assert_eq!(s2.edges.len(), 3, "钩子全换后仍三条边");
        let reason_of2 = |a: &str, b: &str| {
            s2.edges
                .iter()
                .find(|e| (e.src_id.as_str(), e.dst_id.as_str()) == (a, b))
                .map(|e| e.reason.as_str())
                .unwrap_or_else(|| panic!("边 {a}–{b} 在场"))
        };
        assert_eq!(
            reason_of2(ids[0], ids[1]),
            "hook:$x$$y 'q'",
            "钩子路径 $$ 字面还原"
        );
        assert_eq!(
            reason_of2(ids[1], ids[2]),
            "hook:纯$单发",
            "钩子路径单 $ 还原"
        );
        assert_eq!(reason_of2(ids[0], ids[2]), r02, "未触达边 reason 保持");
    }

    // ---- Neo4jGraph 第三实现 ----

    /// Neo4j 容器（lingtai-neo4j-test @17687）用例串行锁：Neo4j 独立
    /// server（无 PG advisory key 面）、夹具存储面用 sqlite——与 PG 三库
    /// 测试套无共享实例，独立锁即可。
    static NEO4J_GUARD: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    /// `LINGTAI_TEST_NEO4J_URI`（`neo4j://user:pass@host:port`）→ attach
    /// 参数形态 `(uri, user, password)`：userinfo 拆出显式传参（与配置面
    /// `[storage.graph.neo4j]` 三键同形）。
    fn neo4j_env() -> Option<(String, String, String)> {
        let uri = std::env::var("LINGTAI_TEST_NEO4J_URI").ok()?;
        let (scheme, rest) = uri.split_once("://")?;
        let (userinfo, host) = rest.split_once('@')?;
        let (user, pass) = userinfo.split_once(':')?;
        Some((
            format!("{scheme}://{host}"),
            user.to_string(),
            pass.to_string(),
        ))
    }

    /// sqlite 库夹具（Neo4jGraph 的元数据/rebuild 源——解耦首例的存储
    /// 侧；PG 侧由 AGE 夹具的 15436 承担）。
    fn sqlite_arc(dir: &tempfile::TempDir) -> Arc<dyn StoreBackend> {
        let s = SqliteStore::open_with_dims(&dir.path().join("lingtai.db"), 2).unwrap();
        Arc::new(s) as Arc<dyn StoreBackend>
    }

    /// ⑨ Neo4j round-trip（17687 真容器 + sqlite 元数据源）：sync_edges
    /// 写 → neighborhood 读回（hop=2 跨两跳 + weight/reason/元数据自表
    /// 装配实时性 + only_scope 现行 scope 判定 + hops 域 + MERGE 幂等）。
    #[tokio::test]
    async fn neo4j_roundtrip_sync_and_neighborhood() {
        let Some((uri, user, pass)) = neo4j_env() else {
            eprintln!("skip-warn: LINGTAI_TEST_NEO4J_URI 未设置，Neo4j 用例跳过");
            return;
        };
        let _g = NEO4J_GUARD.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let store = sqlite_arc(&dir);
        // 解耦首例：sqlite 库（元数据/rebuild 源）+ Neo4j 图
        let n4 = Neo4jGraph::attach(&uri, &user, &pass, Arc::clone(&store))
            .await
            .expect("attach Neo4j 容器");
        n4.wipe_for_test().await.unwrap();
        let mut ms = Vec::new();
        for i in 0..3 {
            ms.push(
                store
                    .add_memory(&nm(&format!("n4锚{i}"), "personal:hjx"))
                    .await
                    .unwrap(),
            );
        }
        let mut ids: Vec<&str> = ms.iter().map(|m| m.id.as_str()).collect();
        ids.sort_unstable();
        n4.sync_edges(&[
            edge_row(ids[0], ids[1], 0.5, "rule:knn"),
            edge_row(ids[1], ids[2], 0.8, "llm:confirmed 'quoted' \\ slash"),
        ])
        .await
        .unwrap();
        // hop=2 从 ids[0]：两条边 + 三节点（跨两跳）
        let s = n4
            .graph_neighborhood(&[ids[0].to_string()], 2, None)
            .await
            .unwrap();
        assert_eq!(s.edges.len(), 2, "Neo4j hop2 边数");
        assert_eq!(
            s.nodes.iter().map(|n| n.id.as_str()).collect::<Vec<_>>(),
            vec![ids[0], ids[1], ids[2]],
            "Neo4j 节点集（id 升序）"
        );
        let cross = s
            .edges
            .iter()
            .find(|e| (e.src_id.as_str(), e.dst_id.as_str()) == (ids[1], ids[2]))
            .expect("跨两跳边在场");
        assert!((cross.weight - 0.8).abs() < 1e-9, "weight round-trip");
        assert_eq!(
            cross.reason, "llm:confirmed 'quoted' \\ slash",
            "reason round-trip（引号/反斜杠字面——原生绑定）"
        );
        // hop=1 只直接边
        let s1 = n4
            .graph_neighborhood(&[ids[0].to_string()], 1, None)
            .await
            .unwrap();
        assert_eq!(s1.edges.len(), 1, "Neo4j hop1 边数");
        // 元数据自表装配（与 AGE 同构）：scope/type/status/title 来自
        // sqlite memories 表（Cypher 只供拓扑）
        let n = s.nodes.iter().find(|n| n.id == ids[2]).unwrap();
        assert_eq!(n.scope, "personal:hjx", "节点 scope（表实时）");
        assert_eq!(n.type_, "episodic", "节点 type（表实时）");
        assert_eq!(n.status, "pending", "节点 status（表实时）");
        assert!(
            n.title.as_deref().unwrap().starts_with("t-"),
            "节点 title（表实时）"
        );
        // only_scope（AGE 面同款判定）：不匹配 → 空
        let sf = n4
            .graph_neighborhood(&[ids[0].to_string()], 2, Some("team:eng"))
            .await
            .unwrap();
        assert!(
            sf.nodes.is_empty() && sf.edges.is_empty(),
            "only_scope 不符全滤"
        );
        // 改表即刻反映（无「陈旧至重启」窗口——元数据不在图内）
        store
            .update_memory(
                ids[2],
                &lingtai_types::model::NewMemory {
                    title: Some("renamed".into()),
                    scope: "team:eng".into(),
                    ..nm("n4锚2改", "personal:hjx")
                },
                "test",
                "等价面元数据实时性",
            )
            .await
            .unwrap();
        let s_re = n4
            .graph_neighborhood(&[ids[0].to_string()], 2, None)
            .await
            .unwrap();
        let n_re = s_re.nodes.iter().find(|n| n.id == ids[2]).unwrap();
        assert_eq!(
            n_re.title.as_deref(),
            Some("renamed"),
            "改表后 title 即刻反映"
        );
        assert_eq!(n_re.scope, "team:eng", "改表后 scope 即刻反映");
        // only_scope 按现行 scope 判定：team:eng 过滤此时命中 ids[2]
        //（边两端任一不可见即滤——personal 端使边不外泄，节点面 fail-closed）
        let s_team = n4
            .graph_neighborhood(&[ids[0].to_string()], 2, Some("team:eng"))
            .await
            .unwrap();
        assert_eq!(
            s_team
                .nodes
                .iter()
                .map(|n| n.id.as_str())
                .collect::<Vec<_>>(),
            vec![ids[2]],
            "only_scope 按现行 scope 命中（陈旧属性不存在——元数据在表）"
        );
        assert!(
            s_team.edges.is_empty(),
            "边两端任一不可见即滤（fail-closed）"
        );
        // hops 域：0/3 报错（trait 层钳制）
        for bad in [0u32, 3] {
            assert!(
                n4.graph_neighborhood(&[ids[0].to_string()], bad, None)
                    .await
                    .is_err(),
                "hops={bad} 须报错"
            );
        }
        // 空种子：空 SubGraph 不触库
        let empty = n4.graph_neighborhood(&[], 1, None).await.unwrap();
        assert!(
            empty.nodes.is_empty() && empty.edges.is_empty(),
            "空种子空集"
        );
        // 重复 sync 幂等（MERGE）
        n4.sync_edges(&[edge_row(ids[0], ids[1], 0.5, "rule:knn")])
            .await
            .unwrap();
        let s2 = n4
            .graph_neighborhood(&[ids[0].to_string()], 2, None)
            .await
            .unwrap();
        assert_eq!(s2.edges.len(), 2, "MERGE 幂等无重复边");
    }

    /// ⑩ 原生参数绑定正确性（非注入测试而是绑定正确性）：
    /// 全部字符串通道（reason 自由文本、seed 列表）含引号/反斜杠/`$$`/
    /// 非 ASCII 的值经 `$param` 绑定后逐字节还原；白名单外 seed 串视同
    /// 无匹配（与 AGE 的空集语义等价，且无转义参与）。
    #[tokio::test]
    async fn neo4j_param_binding_special_strings_roundtrip() {
        let Some((uri, user, pass)) = neo4j_env() else {
            eprintln!("skip-warn: LINGTAI_TEST_NEO4J_URI 未设置，Neo4j 用例跳过");
            return;
        };
        let _g = NEO4J_GUARD.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let store = sqlite_arc(&dir);
        let n4 = Neo4jGraph::attach(&uri, &user, &pass, Arc::clone(&store))
            .await
            .expect("attach Neo4j 容器");
        n4.wipe_for_test().await.unwrap();
        let mut ms = Vec::new();
        for i in 0..3 {
            ms.push(
                store
                    .add_memory(&nm(&format!("绑定锚{i}"), "personal:hjx"))
                    .await
                    .unwrap(),
            );
        }
        let mut ids: Vec<&str> = ms.iter().map(|m| m.id.as_str()).collect();
        ids.sort_unstable();
        // 攻击面 reason 集（$$ 美元引用逃逸/单双引号/反斜杠/分号注释/
        // 非 ASCII——在 AGE 是转义器的测试面，在 Neo4j 是绑定的平凡路径）
        let r01 = "llm:$$dollar 'quoted' \\ slash";
        let r12 = "sync:a$b$$c'; -- 注入面";
        let r02 = "$tag$ 中文 Café";
        n4.sync_edges(&[
            edge_row(ids[0], ids[1], 0.5, r01),
            edge_row(ids[1], ids[2], 0.6, r12),
            edge_row(ids[0], ids[2], 0.7, r02),
        ])
        .await
        .unwrap();
        let s = n4
            .graph_neighborhood(&[ids[0].to_string()], 2, None)
            .await
            .unwrap();
        assert_eq!(s.edges.len(), 3, "三条边齐（特殊串 reason 不炸写入）");
        let reason_of = |a: &str, b: &str| {
            s.edges
                .iter()
                .find(|e| (e.src_id.as_str(), e.dst_id.as_str()) == (a, b))
                .map(|e| (e.reason.as_str(), e.weight))
                .unwrap_or_else(|| panic!("边 {a}–{b} 在场"))
        };
        assert_eq!(reason_of(ids[0], ids[1]).0, r01, "$$ 字面还原（绑定）");
        assert_eq!(reason_of(ids[1], ids[2]).0, r12, "混合攻击面还原（绑定）");
        let (r, w) = reason_of(ids[0], ids[2]);
        assert_eq!(r, r02, "$tag$ + 非 ASCII 还原（绑定）");
        assert!((w - 0.7).abs() < 1e-9, "weight float 绑定精确");
        // seed 通道：白名单外串（引号/反斜杠/$）原生绑定 → 无匹配空集
        // 不报错；混合批合法 seed 照常
        let evil = n4
            .graph_neighborhood(&["a$$b'; --".to_string()], 2, None)
            .await
            .unwrap();
        assert!(
            evil.nodes.is_empty() && evil.edges.is_empty(),
            "白名单外 seed 空集不报错（绑定为值，无词法参与）"
        );
        let mixed = n4
            .graph_neighborhood(&["a$$b".to_string(), ids[0].to_string()], 1, None)
            .await
            .unwrap();
        assert_eq!(
            mixed.edges.len(),
            2,
            "混合批合法 seed 照常（ids[0] 两条直接边，非法项视同无匹配）"
        );
    }

    /// ⑪ rebuild 全量等表（17687 + sqlite 源）：图先污染（表外 stale 边）
    /// → rebuild 清空重灌返回表内边数 → 图内容 = memory_edges 表（同源
    /// RelationalGraph 读表对照逐字节相等——sqlite 库 + Neo4j 图的等价
    /// 直证，解耦组合）。
    #[tokio::test]
    async fn neo4j_rebuild_equals_table() {
        let Some((uri, user, pass)) = neo4j_env() else {
            eprintln!("skip-warn: LINGTAI_TEST_NEO4J_URI 未设置，Neo4j 用例跳过");
            return;
        };
        let _g = NEO4J_GUARD.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let store = sqlite_arc(&dir);
        let n4 = Neo4jGraph::attach(&uri, &user, &pass, Arc::clone(&store))
            .await
            .expect("attach Neo4j 容器");
        n4.wipe_for_test().await.unwrap();
        let mut ms = Vec::new();
        for i in 0..3 {
            ms.push(
                store
                    .add_memory(&nm(&format!("重建锚{i}"), "personal:hjx"))
                    .await
                    .unwrap(),
            );
        }
        let mut ids: Vec<&str> = ms.iter().map(|m| m.id.as_str()).collect();
        ids.sort_unstable();
        store
            .replace_edges(ids[1], &[new_edge(ids[0], 0.5), new_edge(ids[2], 0.6)])
            .await
            .unwrap();
        // 污染：表内不存在的 stale 边（本测试不挂镜像——图与表脱节，图内
        // 仅 stale 边；rebuild 应清 stale 并从表全量重灌）
        n4.sync_edges(&[edge_row(ids[0], ids[2], 0.9, "stale")])
            .await
            .unwrap();
        let before = n4
            .graph_neighborhood(&[ids[0].to_string()], 2, None)
            .await
            .unwrap();
        assert_eq!(before.edges.len(), 1, "污染态：图内仅 stale 边（表未同步）");
        let n = n4.rebuild_graph().await.unwrap();
        assert_eq!(n, 2, "rebuild 返回表内边数");
        let rel = RelationalGraph::new(Arc::clone(&store));
        for seed in [&ids[0].to_string(), &ids[2].to_string()] {
            let from_n4 = n4
                .graph_neighborhood(std::slice::from_ref(seed), 2, None)
                .await
                .unwrap();
            let from_rel = rel
                .graph_neighborhood(std::slice::from_ref(seed), 2, None)
                .await
                .unwrap();
            assert_eq!(from_n4, from_rel, "rebuild 后图 = 表（seed {seed}）");
        }
    }

    /// ⑫ 配置 neo4j 连不上 → attach 明确报错（死端口，无需容器；文案
    /// 点名配置键、密码不随错误链泄漏、脱敏 uri 保留定位信息——
    /// 与 PgStore redact_dsn 同纪律）。
    #[tokio::test]
    async fn neo4j_attach_unreachable_fails_loud() {
        let dir = tempfile::tempdir().unwrap();
        let store = sqlite_arc(&dir);
        let err = Neo4jGraph::attach("neo4j://neo4j:S3cret-pass@127.0.0.1:1", "neo4j", "x", store)
            .await
            .expect_err("死端口 attach 必须报错");
        let msg = format!("{err:#}");
        assert!(
            msg.contains("graph_backend") && msg.contains("neo4j"),
            "文案点名配置键与后端：{msg}"
        );
        assert!(
            !msg.contains("S3cret-pass"),
            "密码不随错误链泄漏（userinfo 脱敏）：{msg}"
        );
        assert!(
            msg.contains("***@127.0.0.1:1"),
            "脱敏 uri 保留 host:port 定位：{msg}"
        );
    }

    /// ⑬ 三实现等价（矩阵，集合级口径）：15436
    /// relational + 15436 AGE + 17687 Neo4j 同 fixture 同查询集合一致
    ///（Neo4j 元数据源 = 15436 业务表——AGE 同库；多 seed × hop 1/2 ×
    /// scope 态，id 归一到 fixture 位序后逐字段比较）。
    #[tokio::test]
    async fn three_impls_subgraph_equivalent() {
        // 组合用例：同线程串 relational + age 两 harness——先整体持 PG_GUARD
        // 再传 false（tokio Mutex 不可重入，双 harness 各自拿锁即永久死锁）
        let _g = lingtai_store::pg::tests_pg_guard().lock().await;
        let h = relational_harness(false).await;
        let Some(rel_pg) = h.cases.iter().find(|c| c.0 == "pg").map(|c| c.1.clone()) else {
            eprintln!("skip-warn: 15436 缺席，三实现等价用例跳过");
            return;
        };
        let Some((uri, user, pass)) = neo4j_env() else {
            eprintln!("skip-warn: LINGTAI_TEST_NEO4J_URI 未设置，三实现等价用例跳过");
            return;
        };
        let Some(ah) = age_harness(false).await else {
            eprintln!("skip-warn: 15436 缺席，三实现等价用例跳过");
            return;
        };
        let _n4g = NEO4J_GUARD.lock().await;
        let age_store = Arc::new(ah.pg.clone()) as Arc<dyn StoreBackend>;
        let n4 = Neo4jGraph::attach(&uri, &user, &pass, Arc::clone(&age_store))
            .await
            .expect("attach Neo4j 容器");
        n4.wipe_for_test().await.unwrap();
        let rel = RelationalGraph::new(rel_pg.clone());
        // 同一 fixture 写进两库（15436 relational 表 + 15436 业务表）
        let mut order_by_store: Vec<Vec<String>> = Vec::new();
        for b in [&rel_pg, &age_store] {
            let mut ms = Vec::new();
            for i in 0..4 {
                ms.push(
                    b.add_memory(&nm(&format!("三等价锚{i}"), "personal:hjx"))
                        .await
                        .unwrap(),
                );
            }
            let mut ys = Vec::new();
            for i in 0..2 {
                ys.push(
                    b.add_memory(&nm(&format!("三等价域锚{i}"), "team:eng"))
                        .await
                        .unwrap(),
                );
            }
            // 位置基准 = fixture 位序（插入序）而非 ULID 排序——同毫秒
            // ULID 随机部两库可 diverge，排序位映射会错位假红（T1 评审
            // Important，与 two_impls 同修）
            let ids: Vec<&str> = ms.iter().map(|m| m.id.as_str()).collect();
            let yids: Vec<&str> = ys.iter().map(|m| m.id.as_str()).collect();
            b.replace_edges(ids[1], &[new_edge(ids[0], 0.5), new_edge(ids[2], 0.6)])
                .await
                .unwrap();
            b.replace_edges(ids[2], &[new_edge(ids[1], 0.6), new_edge(ids[3], 0.4)])
                .await
                .unwrap();
            b.replace_edges(yids[0], &[new_edge(yids[1], 0.55)])
                .await
                .unwrap();
            let mut order: Vec<String> = ids.iter().map(|s| s.to_string()).collect();
            order.extend(yids.iter().map(|s| s.to_string()));
            order_by_store.push(order);
        }
        // 图对齐前提：AGE / Neo4j 各自 rebuild（图 = 表）
        ah.age.rebuild_graph().await.unwrap();
        n4.rebuild_graph().await.unwrap();
        let queries: Vec<(usize, u32, Option<&str>)> = (0..6)
            .flat_map(|i| [(i, 1u32, None), (i, 2, None), (i, 2, Some("personal:hjx"))])
            .collect();
        for (i, hops, scope) in queries {
            let a = rel
                .graph_neighborhood(std::slice::from_ref(&order_by_store[0][i]), hops, scope)
                .await
                .unwrap();
            let b = ah
                .age
                .graph_neighborhood(std::slice::from_ref(&order_by_store[1][i]), hops, scope)
                .await
                .unwrap();
            let c = n4
                .graph_neighborhood(std::slice::from_ref(&order_by_store[1][i]), hops, scope)
                .await
                .unwrap();
            let na = normalize(&a, &order_by_store[0]);
            let nb = normalize(&b, &order_by_store[1]);
            let nc = normalize(&c, &order_by_store[1]);
            assert_eq!(
                na, nb,
                "seed#{i} hops={hops} scope={scope:?}：relational = AGE"
            );
            assert_eq!(
                nb, nc,
                "seed#{i} hops={hops} scope={scope:?}：AGE = Neo4j（三实现集合一致）"
            );
        }
    }

    /// ⑭ Neo4j 失败容错：表写成功 + 镜像失败 → GraphService
    /// replace_edges 照常 Ok、**表不回滚**、失败计数可见（+warn，日志
    /// 面）。失败注入 = 死端口驱动（neo4rs 池惰性建连：构造成功、语句
    /// 必败——免容器停启）。表恒为源的最终一致纪律直证。
    #[tokio::test]
    async fn neo4j_mirror_failure_warns_counts_and_never_rolls_back() {
        let dir = tempfile::tempdir().unwrap();
        let store = sqlite_arc(&dir);
        let svc = GraphService::new(Arc::clone(&store));
        let dead = neo4rs::Graph::new("neo4j://127.0.0.1:1", "neo4j", "x")
            .await
            .expect("死端口池构造（惰性建连成功）");
        let n4 = Arc::new(Neo4jGraph::from_graph(dead, Arc::clone(&store)));
        svc.set_edge_mirror(n4.clone());
        let a = store
            .add_memory(&nm("容错锚甲", "personal:hjx"))
            .await
            .unwrap();
        let b = store
            .add_memory(&nm("容错锚乙", "personal:hjx"))
            .await
            .unwrap();
        // 表写成功 + 镜像失败：Ok 返回（不回滚不报错）、表有边、计数 +1
        svc.replace_edges(&a.id, &[new_edge(&b.id, 0.55)])
            .await
            .expect("镜像失败不得使表写失败（表恒为源）");
        let table = store
            .edges_for(std::slice::from_ref(&a.id), 1)
            .await
            .unwrap();
        assert_eq!(table.len(), 1, "表已提交不回滚（表恒为源）");
        assert!((table[0].weight - 0.55).abs() < 1e-9, "表侧 weight 原值");
        assert_eq!(n4.mirror_failure_count(), 1, "镜像失败计数可见（+1）");
        // 第二轮：计数累加；表侧全换语义照常（0.55 → 0.6）
        svc.replace_edges(&a.id, &[new_edge(&b.id, 0.6)])
            .await
            .expect("连续失败仍不阻断表写");
        let table2 = store
            .edges_for(std::slice::from_ref(&a.id), 1)
            .await
            .unwrap();
        assert_eq!(table2.len(), 1, "表侧全换语义不受镜像失败影响");
        assert!((table2[0].weight - 0.6).abs() < 1e-9, "表侧 weight 更新");
        assert_eq!(n4.mirror_failure_count(), 2, "计数累加（每次失败都计）");
    }

    /// ⑮ 镜像正向链（17687 真容器）：GraphService replace_edges 提交
    /// 后镜像即时反映，且**全换语义同镜像**（缩批删旧边——mirror_replace
    /// 删触达 + 建新集同事务）；服务层邻域查询委托 Neo4j 后端（sqlite 表
    /// + Neo4j 图的解耦组合在服务层打通）。
    #[tokio::test]
    async fn neo4j_mirror_replace_semantics_on_service() {
        let Some((uri, user, pass)) = neo4j_env() else {
            eprintln!("skip-warn: LINGTAI_TEST_NEO4J_URI 未设置，Neo4j 用例跳过");
            return;
        };
        let _g = NEO4J_GUARD.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let store = sqlite_arc(&dir);
        let n4 = Arc::new(
            Neo4jGraph::attach(&uri, &user, &pass, Arc::clone(&store))
                .await
                .expect("attach Neo4j 容器"),
        );
        n4.wipe_for_test().await.unwrap();
        let svc = GraphService::new(Arc::clone(&store));
        svc.set_graph_backend(n4.clone());
        svc.set_edge_mirror(n4.clone());
        let mut ms = Vec::new();
        for i in 0..3 {
            ms.push(
                store
                    .add_memory(&nm(&format!("镜像锚{i}"), "personal:hjx"))
                    .await
                    .unwrap(),
            );
        }
        let mut ids: Vec<&str> = ms.iter().map(|m| m.id.as_str()).collect();
        ids.sort_unstable();
        // 全换镜像：一批两边 → 图 2 边（提交后即时同步）
        svc.replace_edges(ids[1], &[new_edge(ids[0], 0.5), new_edge(ids[2], 0.6)])
            .await
            .unwrap();
        let s1 = svc
            .graph_neighborhood(&[ids[0].to_string()], 2, None)
            .await
            .unwrap();
        assert_eq!(s1.edges.len(), 2, "镜像即时反映（表提交后同步）");
        // 缩批：一批一边 → 图 1 边（删触达同镜像——全换不留旧）
        svc.replace_edges(ids[1], &[new_edge(ids[0], 0.5)])
            .await
            .unwrap();
        let s2 = svc
            .graph_neighborhood(&[ids[0].to_string()], 2, None)
            .await
            .unwrap();
        assert_eq!(s2.edges.len(), 1, "全换语义镜像（缩批删旧边）");
        assert_eq!(n4.mirror_failure_count(), 0, "真容器正向链零失败计数");
    }
}
