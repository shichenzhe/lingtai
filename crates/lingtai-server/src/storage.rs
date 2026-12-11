//! 存储装配面：`[storage]` 工厂开 `Lingtai` 门面（`open_lingtai`——图后端
//! 挂载/守卫探活）+ 启动能力日志 + 检索注入助手（`run()` 启动消费）。

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Context;
use lingtai_graph::GraphBackend;
use lingtai_llm::{ChatCfg, ChatClient};
use lingtai_memory::Lingtai;
use lingtai_store::pg::PgStore;
use lingtai_store::sqlite::DEFAULT_DIMS;

use crate::config::{ServeConfig, ServerRole, role_name, validate_cluster_role};

/// 存储后端种类（工厂分流结果；启动能力日志与测试共用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageKind {
    Sqlite,
    Postgres,
}

impl StorageKind {
    /// 从 `[storage] backend` 解析；未知取值明确报错（拼写错误不得静默
    /// 落回 sqlite——连错库比报错更糟）。
    fn parse(s: &str) -> anyhow::Result<Self> {
        match s {
            "sqlite" => Ok(Self::Sqlite),
            "postgres" => Ok(Self::Postgres),
            other => anyhow::bail!(
                "未知 storage.backend = \"{other}\"（可选 \"sqlite\" | \"postgres\"）"
            ),
        }
    }

    /// 向量引擎名（启动能力日志一行用）。
    fn vectors(self) -> &'static str {
        match self {
            Self::Sqlite => "sqlite-vec",
            Self::Postgres => "pgvector",
        }
    }
}

/// 向量维度：`[llm.embedding] dims` 可选，缺省 1024
/// （bge-m3 口径）。传给两后端建/校验向量表；须与嵌入模型输出一致。
pub(crate) fn embedding_dims(cfg: &ServeConfig) -> usize {
    cfg.llm
        .embedding
        .as_ref()
        .and_then(|c| c.dims)
        .unwrap_or(DEFAULT_DIMS)
}

/// 按 `[storage]` 配置开 `Lingtai`——缺省 sqlite（单机
/// 零配置，既有行为不动）；`backend = "postgres"` 时连 PG 并开门面
/// （dsn 缺失或连不上 → 明确报错退出，不静默回退 sqlite）；
/// 未知 backend 取值同样报错。
///
/// （spec §12.20）图后端选择**前置统一收口**（存储后端
/// 分派之前——`[storage.graph] graph_backend` 权威键优先，未设回落
/// `[storage.postgres] graph_backend`），`"neo4j"` 与存储后端正交
/// （sqlite/PG 库 + Neo4j 图均合法——解耦首例）。
pub async fn open_lingtai(cfg: &ServeConfig) -> anyhow::Result<(Arc<Lingtai>, StorageKind)> {
    let dims = embedding_dims(cfg);
    let data_dir = PathBuf::from(&cfg.storage.data_dir);
    let kind = StorageKind::parse(&cfg.storage.backend)?;
    // 图后端归一前置（未知取值启动报错，两入口同源收口）。age
    // 需同库 PG（同事务前提）；neo4j 跨服务与存储解耦；解析先于任何
    // 连接动作（无网络触碰——错误面同口径）
    let graph_kind = lingtai_graph::GraphBackendKind::parse(
        cfg.storage
            .graph
            .graph_backend
            .as_deref()
            .unwrap_or(&cfg.storage.postgres.graph_backend),
    )?;
    // 集群角色校验第 1 刀（storage 分派前，sqlite 形态
    // bm25 传 None）——role ∈ {api, worker} 仅支持 PG；PG 分支 bm25
    // 解析后二次调用（幂等无害），补第 2 刀 api 禁 tantivy。
    validate_cluster_role(cfg, None)?;
    let lt = match kind {
        StorageKind::Sqlite => match graph_kind {
            lingtai_graph::GraphBackendKind::Relational => Lingtai::open_with_dims(&data_dir, dims)
                .with_context(|| format!("open lingtai sqlite data dir {}", data_dir.display()))?,
            lingtai_graph::GraphBackendKind::Age => anyhow::bail!(
                "graph_backend = \"age\" 仅 postgres 存储可用（AGE 图与业务表同库\
                 同事务前提，R-M23-2）；sqlite 存储可选 \"neo4j\"（跨服务镜像，\
                 M24 spec §12.20）或保持缺省 \"relational\"（递归 CTE 零漂移）"
            ),
            lingtai_graph::GraphBackendKind::Neo4j => {
                // 解耦首例：sqlite 库（事实源）+ Neo4j 图镜像（查询面）
                std::fs::create_dir_all(&data_dir)
                    .with_context(|| format!("create data dir {}", data_dir.display()))?;
                let store = Arc::new(lingtai_store::sqlite::SqliteStore::open_with_dims(
                    &data_dir.join("lingtai.db"),
                    dims,
                )?) as Arc<dyn lingtai_store::backend::StoreBackend>;
                let neo4j = attach_neo4j(cfg, Arc::clone(&store)).await?;
                let lt = Lingtai::open_with_backend(&data_dir, store)
                    .await
                    .with_context(|| {
                        format!(
                            "open lingtai on sqlite store + neo4j graph (data dir {})",
                            data_dir.display()
                        )
                    })?;
                mount_neo4j(&lt, neo4j).await?;
                lt
            }
        },
        StorageKind::Postgres => {
            let pg = &cfg.storage.postgres;
            let dsn = pg.dsn.as_deref().ok_or_else(|| {
                anyhow::anyhow!(
                    "storage.backend = \"postgres\" 但 [storage.postgres] dsn 未配置\
                     （R-M3-1：明确报错退出，不回退 sqlite）"
                )
            })?;
            // bm25_backend 归一（未知取值启动报错，
            // serve/cli 两入口同源经本工厂收口——cli 的 serve 子命令读同
            // 形 TOML 后走 [`crate::run`] → 本函数）
            let bm25 = lingtai_store::pg::Bm25Backend::parse(&pg.bm25_backend)?;
            // api 禁 tantivy（分派前已查过 sqlite 面，
            // 函数幂等——all+PG 二次调用无害）。
            validate_cluster_role(cfg, Some(bm25))?;
            // age = 同库同事务钩子（AgeGraph 挂载 +
            // store 边写同步钩子注入 + 启动 rebuild）；neo4j = 跨服务镜像
            //（attach 明确报错 + 门面镜像槽 + 启动 rebuild 收敛）；
            // relational 缺省：零额外动作零漂移
            // 守卫降位——api 角色走 unguarded（不持锁不占
            // 守卫连接，同库可与持锁 worker 并存）；all/worker 照旧持锁
            // （advisory lock 语义 = 一库一调度器持有者，fail-fast
            // 不回归）
            let store = if cfg.server.role.runs_schedulers() {
                PgStore::connect_with_pool(dsn, dims, pg.max_pool, bm25).await?
            } else {
                PgStore::connect_with_pool_unguarded(dsn, dims, pg.max_pool, bm25).await?
            };
            // （spec §12.21）守卫连接 split-brain 探活
            // ——周期经守卫连接自身跑锁持有自检；失败/失锁 → 生产闭包
            // error! + exit(1) fail-closed（宁可停服不可双写；测试注入
            // 面在 lingtai-store pg 用例）。guard_probe_secs=0 → 不 spawn
            //（逃生舱，回退为不探活）；成功静默零日志。集群角色（spec §2）：
            // api 角色不持守卫连接，不 spawn 探活（core 侧对 None 形态
            // 亦短路——双保险）。图后端三分派分支共用，故置于 match
            // 之前注入。
            let _probe = if cfg.server.role.runs_schedulers() {
                store.spawn_guard_probe(
                    pg.guard_probe_secs,
                    Arc::new(|msg: &str| {
                        tracing::error!("{msg}");
                        std::process::exit(1);
                    }),
                )
            } else {
                None
            };
            match graph_kind {
                lingtai_graph::GraphBackendKind::Relational => {}
                lingtai_graph::GraphBackendKind::Age => {
                    let age = lingtai_graph::AgeGraph::attach(dsn).await?;
                    store.set_edge_sync(Arc::new(age.clone()));
                    let lt = Lingtai::open_with_backend(&data_dir, Arc::new(store))
                        .await
                        .with_context(|| {
                            format!(
                                "open lingtai on postgres store (data dir {})",
                                data_dir.display()
                            )
                        })?;
                    let n = age
                        .rebuild_graph()
                        .await
                        .context("AGE 图谱启动全量重建（M23 rebuild_graph）")?;
                    tracing::info!(edges = n, "AGE graph rebuilt from memory_edges (M23)");
                    lt.set_graph_backend(Arc::new(age));
                    return Ok((Arc::new(lt), kind));
                }
                lingtai_graph::GraphBackendKind::Neo4j => {
                    let store = Arc::new(store) as Arc<dyn lingtai_store::backend::StoreBackend>;
                    let neo4j = attach_neo4j(cfg, Arc::clone(&store)).await?;
                    let lt = Lingtai::open_with_backend(&data_dir, store)
                        .await
                        .with_context(|| {
                            format!(
                                "open lingtai on postgres store + neo4j graph (data dir {})",
                                data_dir.display()
                            )
                        })?;
                    mount_neo4j(&lt, neo4j).await?;
                    return Ok((Arc::new(lt), kind));
                }
            }
            Lingtai::open_with_backend(&data_dir, Arc::new(store))
                .await
                .with_context(|| {
                    format!(
                        "open lingtai on postgres store (data dir {})",
                        data_dir.display()
                    )
                })?
        }
    };
    Ok((Arc::new(lt), kind))
}

/// （spec §12.20）`[storage.graph.neo4j]` 参数齐备性校验 +
/// [`lingtai_graph::Neo4jGraph::attach`]（连不上明确报错不静默
/// 回落——attach 面文案点名配置键 + 脱敏 uri）。uri/user/password
/// 三键必填，缺任一指名报错。
async fn attach_neo4j(
    cfg: &ServeConfig,
    store: Arc<dyn lingtai_store::backend::StoreBackend>,
) -> anyhow::Result<lingtai_graph::Neo4jGraph> {
    let n = &cfg.storage.graph.neo4j;
    let uri = n.uri.as_deref().ok_or_else(|| {
        anyhow::anyhow!(
            "graph_backend = \"neo4j\" 但 [storage.graph.neo4j] uri 未配置\
             （R-M24-2：明确报错退出，不静默回落 relational；user/password 同须齐备）"
        )
    })?;
    let user = n.user.as_deref().ok_or_else(|| {
        anyhow::anyhow!(
            "graph_backend = \"neo4j\" 但 [storage.graph.neo4j] user 未配置\
             （R-M24-2：三键 uri/user/password 须齐备）"
        )
    })?;
    let password = n.password.as_deref().ok_or_else(|| {
        anyhow::anyhow!(
            "graph_backend = \"neo4j\" 但 [storage.graph.neo4j] password 未配置\
             （R-M24-2：三键 uri/user/password 须齐备）"
        )
    })?;
    lingtai_graph::Neo4jGraph::attach(uri, user, password, store).await
}

/// Neo4j 图挂载（open 链 neo4j 分支共用——sqlite/PG 两存储同款）：
/// 启动全量 rebuild（镜像收敛点——上轮镜像落后在此抹平）→ 门面替换图
/// 后端 + 注入边镜像槽（成对，replace_edges 提交后分派）。
async fn mount_neo4j(lt: &Lingtai, neo4j: lingtai_graph::Neo4jGraph) -> anyhow::Result<()> {
    let n = neo4j
        .rebuild_graph()
        .await
        .context("Neo4j 图谱启动全量重建（M24 rebuild_graph——镜像收敛点）")?;
    tracing::info!(edges = n, "Neo4j graph rebuilt from memory_edges (M24)");
    let neo4j = Arc::new(neo4j);
    lt.set_graph_backend(Arc::clone(&neo4j) as Arc<dyn lingtai_graph::GraphBackend>);
    lt.set_edge_mirror(neo4j);
    Ok(())
}

/// 启动存储能力日志：一行 `storage=<backend> vectors=<引擎>`；
/// postgres 时调度器持有者顺带探 pg_dump 可用性（缺失单次 warn"快照不可
/// 用"——备份循环此后逐轮跳过并记 error，快照产物依赖 pg_dump；api 副本
/// 不跑备份循环，不探不打——按角色收口）。集群角色（spec §2）：守卫日志行按
/// 角色分派——持锁角色（all/worker）报 advisory lock 已取得（附 role）；
/// api 副本报无守卫读扩容形态一行。
pub fn log_storage_capabilities(kind: StorageKind, role: ServerRole) {
    tracing::info!("{}", storage_capability_line(kind));
    if let StorageKind::Postgres = kind {
        // 本函数在 open_lingtai 成功之后调用——PG 分支此时守卫
        // advisory lock 已取得（PgStore::connect 语义），info 一行如实
        // 报告（auth enabled 行同类：能力日志，分支 only，零漂移面
        // 多一行）。仅持锁角色（runs_schedulers）打
        // 守卫行；api 角色走 unguarded connect，改打无守卫行。
        if role.runs_schedulers() {
            tracing::info!("{}", guard_lock_line(role));
        } else {
            tracing::info!(
                role = "api",
                "lingtai-server api 副本(无守卫无调度器,读扩容形态)"
            );
        }
        // pg_dump 缺失 warn 只对跑备份循环的角色有意义（api 不跑，
        // 不该见此 warn）
        if role.runs_schedulers() && !pg_dump_available() {
            tracing::warn!(
                "快照不可用：pg_dump 不在 PATH（可安装 postgresql 客户端或设 PG_DUMP_BIN 指路；\
                 备份循环将逐轮跳过）"
            );
        }
    }
}

/// 能力日志行（内容单测锁定）。
pub(crate) fn storage_capability_line(kind: StorageKind) -> String {
    format!(
        "storage={} vectors={}",
        match kind {
            StorageKind::Sqlite => "sqlite",
            StorageKind::Postgres => "postgres",
        },
        kind.vectors()
    )
}

/// 单写者守卫日志行（内容单测锁定）：PG 分支在 open_lingtai 成功
/// （= 守卫 advisory lock 已取得）后打一行——key 直接消费 core 常量
/// [`lingtai_store::pg::SERVE_GUARD_ADVISORY_KEY`]，与锁实现同源不漂移。
/// 附 role——持锁角色 = 调度器持有者（worker/all 可辨）。
pub(crate) fn guard_lock_line(role: ServerRole) -> String {
    format!(
        "advisory lock acquired (key {:#x}, role={})",
        lingtai_store::pg::SERVE_GUARD_ADVISORY_KEY,
        role_name(role)
    )
}

/// pg_dump 可用性探测：`--version` 可跑即视为可用（与 pg.rs `snapshot_to`
/// 的 `PG_DUMP_BIN` 口径一致）。
fn pg_dump_available() -> bool {
    let bin = std::env::var("PG_DUMP_BIN").unwrap_or_else(|_| "pg_dump".to_string());
    std::process::Command::new(bin)
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

/// 写入面置信度判定装配（extractor 同款双重闸）：`judge_confidence`
/// 开且 `[llm.chat]` 在场才注入 [`lingtai_mcp::ConfidenceJudge`]；chat
/// 缺失 / 构造失败单次 warn（降级铁则——无判定取缺省分）。超时收紧
/// 15s（写入面交互容忍度；判定失败 fail-closed 留待审）。
pub(crate) fn judge_on_add(cfg: &ServeConfig) -> Option<Arc<dyn lingtai_mcp::ConfidenceJudge>> {
    build_judge(&cfg.governance, &cfg.llm)
}

/// 写入面置信度判定构造（启动装配与模型接入热刷新共用单源）：
/// `judge_confidence` 开且 `[llm.chat]` 在场才建；chat 缺失 / 构造失败
/// 单次 warn（降级铁则——无判定取缺省分）。超时收紧 15s（写入面交互
/// 容忍度；判定失败 fail-closed 留待审）。
pub(crate) fn build_judge(
    gov: &crate::governance::GovernanceCfg,
    llm: &crate::LlmCfg,
) -> Option<Arc<dyn lingtai_mcp::ConfidenceJudge>> {
    const JUDGE_TIMEOUT_SECS: u64 = 15;
    if !gov.judge_confidence_enabled() {
        return None;
    }
    let chat_cfg: &ChatCfg = llm.chat.as_ref()?;
    match ChatClient::new(chat_cfg).and_then(|c| c.with_timeout_secs(JUDGE_TIMEOUT_SECS)) {
        Ok(c) => {
            tracing::info!("write-path confidence judge enabled ([governance] judge_confidence)");
            Some(Arc::new(lingtai_mcp::LlmConfidenceJudge::new(c)))
        }
        Err(e) => {
            tracing::warn!(error = %e, "写入面置信度判定关闭：llm.chat 配置无效");
            None
        }
    }
}

/// 查询改写 chat 调用超时：改写在交互检索关键路径上，缺省 60s
/// （LLM 长响应的 dream 口径）不可接受——超时即 warn 回落原查询，检索
/// 不因改写慢而拖住。
const QUERY_REWRITE_TIMEOUT_SECS: u64 = 10;

/// 写入面原子化抽取装配（M102 R4-D1；`run()` 消费——query_rewriter
/// 双重闸先例同构）：`extract_on_add` 开且 `[llm.chat]` 在场才注入
/// [`lingtai_mcp::AddExtractor`]；chat 缺失/构造失败单次 warn（降级铁则
/// 不报错不阻断）。缺省 false = None 零漂移。超时收紧 30s（写入面
/// 交互容忍度低于 dream 离线面、高于检索改写面）。
pub(crate) fn extractor_on_add(
    cfg: &ServeConfig,
) -> Option<std::sync::Arc<lingtai_mcp::AddExtractor>> {
    build_extractor(&cfg.governance, &cfg.llm)
}

/// 写入面原子化抽取构造（启动装配与热刷新共用单源；双重闸 =
/// `extract_on_add` 开且 `[llm.chat]` 在场）：chat 缺失/构造失败单次
/// warn（降级铁则不报错不阻断）；超时收紧 30s（写入面交互容忍度）。
pub(crate) fn build_extractor(
    gov: &crate::governance::GovernanceCfg,
    llm: &crate::LlmCfg,
) -> Option<std::sync::Arc<lingtai_mcp::AddExtractor>> {
    const EXTRACT_TIMEOUT_SECS: u64 = 30;
    if !gov.extract_on_add {
        return None;
    }
    match &llm.chat {
        Some(chat_cfg) => {
            match ChatClient::new(chat_cfg).and_then(|c| c.with_timeout_secs(EXTRACT_TIMEOUT_SECS))
            {
                Ok(c) => {
                    let ec = gov.extract_cfg();
                    tracing::info!(
                        min_chars = ec.min_chars,
                        max_items = ec.max_items,
                        "write-path atomic extraction enabled ([governance] extract_on_add)"
                    );
                    Some(Arc::new(lingtai_mcp::AddExtractor::new(c, ec)))
                }
                Err(e) => {
                    tracing::warn!(error = %e, "写入面抽取关闭：llm.chat 配置无效");
                    None
                }
            }
        }
        None => {
            tracing::warn!(
                "[governance] extract_on_add = true 但未配置 [llm.chat]；写入面抽取关闭（降级铁则）"
            );
            None
        }
    }
}

/// serve 侧 MCP/REST 缺省 scope（Task 2）：`personal:<[dream]
/// default_user>`——`run()` 组装 `AppState` 时消费（直连 `/mcp` 的
/// `MemServer.default_scope`；REST `/api/memories` 及 upsert-by-source 的
/// scope 回填同源取 `st.mcp.default_scope`），与 encode 落点
/// `scope_of_owner(owner, default_user)` 对齐（owner 链——改前
/// 硬编码 "personal:default" 即台账递延的同类错位）。缺省
/// "default" → personal:default（现状零漂移）。
pub(crate) fn dream_default_scope(cfg: &ServeConfig) -> String {
    format!("personal:{}", cfg.dream.default_user)
}

/// serve 侧 direct 面操作者身份（Task 3）：`[dream] default_user`——
/// `run()` 组装 `AppState` 时注入 `DirectBackend.owner`（直连 `/mcp` 的
/// session_capture transcript owner 位；actor 位不动恒 "agent"）。与
/// [`dream_default_scope`] **同键同源**（单真相：缺省写点
/// `personal:<default_user>` 与 transcript 采集 owner `<default_user>` 必属
/// 同一操作者——配置声明式 trusted-operator，单用户便利不破）；缺省
/// "default" 现状零漂移（该面无身份传播恒 "default"，跨租户对称性
/// 递延到本任务收口）。
pub(crate) fn dream_owner(cfg: &ServeConfig) -> String {
    cfg.dream.default_user.clone()
}

/// 查询改写接线（`[search] query_rewrite` + `[llm.chat]` 双重闸，
/// 由 [`run`] 在 `set_rrf_k` 之后调用；独立成函数以便矩阵测试）：开关
/// 开且 chat 在场才注入 [`Lingtai::set_query_rewriter`]；chat 缺失单次
/// warn（配置意图未满足——降级铁则不报错不阻断），chat 在场但
/// 构造失败同款单次 warn。缺省 false = 零注入零漂移。client 超时收紧
/// 到 [`QUERY_REWRITE_TIMEOUT_SECS`]（构造失败含超时 client 建立失败，
/// 同款单次 warn）。
pub(crate) fn wire_query_rewriter(lt: &Lingtai, cfg: &ServeConfig) {
    lt.set_query_rewriter(build_query_rewriter(cfg.search.query_rewrite, &cfg.llm));
}

/// 查询改写客户端构造（启动装配与热刷新共用单源；`query_rewrite` +
/// `[llm.chat]` 双重闸）：chat 缺失单次 warn（配置意图未满足——降级
/// 铁则不报错不阻断），构造失败同款；超时收紧
/// [`QUERY_REWRITE_TIMEOUT_SECS`]（改写在交互检索关键路径上）。
pub(crate) fn build_query_rewriter(query_rewrite: bool, llm: &crate::LlmCfg) -> Option<ChatClient> {
    if !query_rewrite {
        return None;
    }
    match &llm.chat {
        Some(chat_cfg) => {
            match ChatClient::new(chat_cfg)
                .and_then(|c| c.with_timeout_secs(QUERY_REWRITE_TIMEOUT_SECS))
            {
                Ok(c) => Some(c),
                Err(e) => {
                    tracing::warn!(error = %e, "查询改写关闭：llm.chat 配置无效");
                    None
                }
            }
        }
        None => {
            tracing::warn!(
                "[search] query_rewrite = true 但未配置 [llm.chat]；查询改写关闭（降级铁则）"
            );
            None
        }
    }
}

/// 检索面向量/精排槽应用（启动装配 run() 与热刷新共用单源）：段在
/// 且构造成功注入门面；段缺失 / 构造失败 = 能力关闭（单次 warn 降级
/// 铁则）——热刷新路径显式 set None（清空覆盖回基线即关）。
pub(crate) fn apply_embedder_reranker(lt: &Lingtai, llm: &crate::LlmCfg) {
    match llm
        .embedding
        .as_ref()
        .map(lingtai_search::vector::Embedder::new)
    {
        Some(Ok(e)) => lt.set_embedder(Some(e)),
        Some(Err(e)) => {
            tracing::warn!(error = %e, "向量召回关闭：llm.embedding 配置无效");
            lt.set_embedder(None);
        }
        None => lt.set_embedder(None),
    }
    match llm
        .reranker
        .as_ref()
        .map(lingtai_search::vector::Reranker::new)
    {
        Some(Ok(r)) => lt.set_reranker(Some(r)),
        Some(Err(e)) => {
            tracing::warn!(error = %e, "精排关闭：llm.reranker 配置无效");
            lt.set_reranker(None);
        }
        None => lt.set_reranker(None),
    }
}

#[cfg(test)]
mod judge_wiring_tests {
    use super::*;

    fn cfg(chat: bool, judge_confidence: Option<bool>) -> ServeConfig {
        let mut c = ServeConfig::default();
        if chat {
            c.llm.chat = Some(ChatCfg {
                base_url: "http://127.0.0.1:9/v1".into(),
                model: "test-chat-model".into(),
                api_key: None,
                enable_thinking: None,
            });
        }
        c.governance.judge_confidence = judge_confidence;
        c
    }

    /// 双重闸：开关开且 `[llm.chat]` 在场才注入判定器；缺省开关为开。
    #[test]
    fn judge_on_add_requires_switch_and_chat() {
        assert!(
            judge_on_add(&cfg(true, None)).is_some(),
            "缺省开 + 有模型 → 注入"
        );
        assert!(
            judge_on_add(&cfg(false, None)).is_none(),
            "无模型 → 不注入（降级铁则）"
        );
        assert!(
            judge_on_add(&cfg(true, Some(false))).is_none(),
            "显式关 → 不注入"
        );
    }
}
