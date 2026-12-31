use std::sync::Arc;

use axum::Extension;
use axum::Json;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use lingtai_dream::encode::DEFAULT_OWNER;
use lingtai_mcp::MemoryDto;
use lingtai_memory::Lingtai;
use lingtai_search::index::MemFilter;
use lingtai_store::backend::ScopeSel;
use lingtai_types::model::MemoryType;
use serde::Deserialize;

use crate::AppState;
use crate::auth::AuthContext;

use super::{error_response, guard_of, require_scope_reader, to_dto};

#[derive(Deserialize)]
pub(super) struct SearchQuery {
    q: String,
    r#type: Option<String>,
    scope: Option<String>,
    /// `not_type`/`not_scope` NOT 排除（REST-only——MCP wire
    /// 冻结，沿 explain/since 先例）——与 type/scope 对称的多值逗号段
    ///（复用 [`split_multi_param`] 全规则：空段 400 / >64 段 400 /
    /// scope 纯星段沿正面规则）；语义 `NOT (匹配任一排除值)`，与正面
    /// 过滤跨字段 AND。
    not_type: Option<String>,
    not_scope: Option<String>,
    /// tags 多值过滤（M99，REST-only——MCP wire 冻结）：逗号分段
    ///（复用 [`split_multi_param`] 全规则：空段 400 / >64 段 400），
    /// 列表内 OR（行 `tags` 数组任一命中，精确等值），与正面过滤
    /// 跨字段 AND；检索面走门面候选过滤（不进 BM25 通道 SQL /
    /// KnnFilter——与 NOT 同款后滤口径）。
    tags: Option<String>,
    limit: Option<usize>,
    /// `offset` 翻页窗（M109/R7-E，REST-only——MCP wire 冻结）：融合
    /// 排序**完成后**裁窗（召回 `limit + offset` 条再 skip——融合序
    /// 确定性：BM25/向量两路 tie 均有 id 升序定序；跨写入抖动为业界
    /// 翻页通例）。graph_hits/transcript 通道不裁（页码只作用于
    /// hits 主列）。
    offset: Option<usize>,
    /// `?explain=1`（或 `true`）附每条命中的分路贡献分解
    /// （REST-only 可选参——MCP wire 零变化；无参数响应形状零变化）。
    explain: Option<String>,
    /// （spec §12.9-1）`since`/`until` 可选时间区间
    /// （RFC3339 **带时区**，发生时间闭区间（缺值回落 `created_at`））——REST-only（MCP
    /// wire 冻结，沿 explain 先例）；非法/无时区 → 400（[`TimeRange`]）。
    since: Option<String>,
    until: Option<String>,
    /// `as_of` 历史回看时点（RFC3339 带时区；G2 通道）——与
    /// `since`/`until` 互斥（400）。时间效果 = 行时间 ≤ 时点（折叠为
    /// `time.until`，下推/后滤全链复用）；状态效果 = 可见集放宽为
    /// active|conflict|archived（pending 不放）。默认面（无 as_of）
    /// 行为逐字节零漂移。业界对标：Graphiti SearchFilters 显式
    /// 时间区间过滤、单条 GET `?at=` 的检索面同型。
    as_of: Option<String>,
    /// TTL 过期行可见开关（记忆级 TTL）——缺省 false
    /// （检索面滤过期行），true 显式含过期（治理/巡检；REST-only 沿
    /// explain 先例，与列表端点同参数名）。
    include_expired: Option<bool>,
}

/// `?explain=` 取值归一：缺省 = false；`1`/`true`（大小写不敏感）= true；
/// 其余取值 → `None`（调用方出 400——显式拒绝而非静默忽略，调用方拼错
/// 能立即发现）。
fn explain_enabled(v: Option<&str>) -> Option<bool> {
    match v {
        None => Some(false),
        Some("1") | Some("true") => Some(true),
        Some(other) => match other.to_ascii_lowercase().as_str() {
            "1" | "true" => Some(true),
            _ => None,
        },
    }
}

/// 多值参数分段数上限：防畸形超长参数把 SQL
/// 参数化 IN 的占位符推爆（无钳制会撞 PG 参数上限报 500，非优雅）。
const MULTI_PARAM_MAX_SEGMENTS: usize = 64;

/// `type`/`scope` 多值参数分段——逗号切分、逐段 trim；
/// 空段（中段空/首尾逗号/整段纯空白/整参空串）→ 400 严格式（沿
/// 空参数口径：拼错立即暴露而非静默忽略）。段内语义（type 枚举/scope
/// 星语法）由调用方逐段解析；`Ok(None)` = 参数缺席（不过滤）。单值请求
/// 同路径（切分出一段）——行为零漂移。Err 装箱：[`Response`] ≥128 字节
/// 而 Ok 侧窄（clippy result_large_err；调用方 `*resp` 解箱即返）。
/// 分段数超 [`MULTI_PARAM_MAX_SEGMENTS`]（64）→ 400。
pub(super) fn split_multi_param(
    raw: Option<&str>,
    name: &str,
) -> Result<Option<Vec<String>>, Box<Response>> {
    let Some(raw) = raw else { return Ok(None) };
    let mut segs = Vec::new();
    for seg in raw.split(',') {
        let seg = seg.trim();
        if seg.is_empty() {
            return Err(Box::new(
                (
                    StatusCode::BAD_REQUEST,
                    Json(serde_json::json!({
                        "error": format!(
                            "parameter `{name}` must not contain empty segments; \
                             comma-separated values must all be non-empty"
                        )
                    })),
                )
                    .into_response(),
            ));
        }
        segs.push(seg.to_string());
    }
    // 段数钳制——超上限 400（文案言明上限），防
    // 占位符爆炸；恰在上限（64 段）放行。
    if segs.len() > MULTI_PARAM_MAX_SEGMENTS {
        return Err(Box::new(
            (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({
                    "error": format!(
                        "parameter `{name}` must not exceed {MULTI_PARAM_MAX_SEGMENTS} \
                         comma-separated segments; got {}",
                        segs.len()
                    )
                })),
            )
                .into_response(),
        ));
    }
    Ok(Some(segs))
}

pub(super) async fn search(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Query(p): Query<SearchQuery>,
) -> Response {
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    // scope 语法归一（尾星语法 + 多段化）：逗号分段（空段
    // 400——[`split_multi_param`]），每段独立星语法——尾星 = 前缀递归；纯星
    // 段 400（语义段级沿用）。段透传 trim 后原形（Exact 即基串、Prefix
    // 回填尾星）——索引/SQL/knn 三面同语义逐段解析。
    let scope_segs: Option<Vec<ScopeSel>> = match split_multi_param(p.scope.as_deref(), "scope") {
        Ok(None) => None,
        Ok(Some(segs)) => {
            let mut out = Vec::with_capacity(segs.len());
            for seg in &segs {
                match ScopeSel::parse(seg) {
                    Ok(sel) => out.push(sel),
                    Err(e) => return error_response(anyhow::Error::new(e)),
                }
            }
            Some(out)
        }
        Err(resp) => return *resp,
    };
    // 带 scope= → 逐段基 scope（星剥离后）判 reader（多段
    // 任一段 denied 即 403）；无 scope → 跨库检索叠加行级可见谓词
    // （见下方 hybrid_search_visible 分流）
    let scope_bases: Vec<String> = scope_segs
        .iter()
        .flatten()
        .map(|sel| match sel {
            ScopeSel::Exact(s) => s.clone(),
            ScopeSel::Prefix(pfx) => pfx.clone(),
        })
        .collect();
    if let Some(d) = require_scope_reader(&guard, &scope_bases) {
        return d.rest();
    }
    let explain = match explain_enabled(p.explain.as_deref()) {
        Some(v) => v,
        None => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({
                    "error": format!(
                        "parameter `explain` accepts `1` or `true`; got {:?}",
                        p.explain.as_deref().unwrap_or_default()
                    )
                })),
            )
                .into_response();
        }
    };
    // type 多值——逗号分段（空段 400），逐段
    // `MemoryType::from_str`（任一段非法 → 400 沿现错误语义）；单段亦走
    // 同路径（vec![one]，单值请求零漂移）。
    let type_list: Option<Vec<MemoryType>> = match split_multi_param(p.r#type.as_deref(), "type") {
        Ok(None) => None,
        Ok(Some(segs)) => {
            let mut out = Vec::with_capacity(segs.len());
            for seg in &segs {
                match MemoryType::from_str(seg) {
                    Ok(t) => out.push(t),
                    Err(e) => return error_response(anyhow::Error::new(e)),
                }
            }
            Some(out)
        }
        Err(resp) => return *resp,
    };
    // not_type 多值——与 type 对称（空段/超段 400、逐段枚举
    // 解析任一段非法 400）；None = 不排除。
    let not_type_list: Option<Vec<MemoryType>> =
        match split_multi_param(p.not_type.as_deref(), "not_type") {
            Ok(None) => None,
            Ok(Some(segs)) => {
                let mut out = Vec::with_capacity(segs.len());
                for seg in &segs {
                    match MemoryType::from_str(seg) {
                        Ok(t) => out.push(t),
                        Err(e) => return error_response(anyhow::Error::new(e)),
                    }
                }
                Some(out)
            }
            Err(resp) => return *resp,
        };
    // not_scope 多段——段语法与正面 scope 完全一致（逐段
    // [`ScopeSel::parse`]，尾星前缀 / 纯星段 400 沿正面规则）。**不进
    // ACL 判定**（scope_bases 只吃正面 scope 段）：排除只收窄结果集，
    // 不引入新的检索锚——无 scope= 参数时普通用户的行级可见谓词
    // （scope_view）照常叠加，排除面无越权通道。
    let not_scope_segs: Option<Vec<ScopeSel>> =
        match split_multi_param(p.not_scope.as_deref(), "not_scope") {
            Ok(None) => None,
            Ok(Some(segs)) => {
                let mut out = Vec::with_capacity(segs.len());
                for seg in &segs {
                    match ScopeSel::parse(seg) {
                        Ok(sel) => out.push(sel),
                        Err(e) => return error_response(anyhow::Error::new(e)),
                    }
                }
                Some(out)
            }
            Err(resp) => return *resp,
        };
    // since/until/as_of 时间参数解析（REST-only）——非法/无时区/空串 →
    // CoreError::Invalid → 400（空串守卫与 type/status/scope 同口径）；
    // as_of 与 since/until 互斥（wire 层 with_as_of 单点折叠——时间效果
    // 折叠为 time.until、状态效果 = historical 放宽，G2 历史回看通道）
    for (name, v) in [
        ("since", &p.since),
        ("until", &p.until),
        ("as_of", &p.as_of),
    ] {
        if v.as_deref().is_some_and(|s| s.trim().is_empty()) {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({
                    "error": format!(
                        "parameter `{name}` must not be empty; omit it to disable the filter"
                    )
                })),
            )
                .into_response();
        }
    }
    let flt =
        match MemFilter::with_as_of(p.since.as_deref(), p.until.as_deref(), p.as_of.as_deref()) {
            Ok(f) => f,
            Err(e) => return error_response(anyhow::Error::new(e)),
        };
    let time = flt.time;
    let historical = flt.historical;
    // tags 多值切分（M99）——纯字符串列表（无枚举校验，逐段 trim
    // 沿 split_multi_param 全规则）；None = 不过滤
    let tags_list = match split_multi_param(p.tags.as_deref(), "tags") {
        Ok(v) => v,
        Err(resp) => return *resp,
    };
    // MemFilter type_/scope 多值列表（字段内 OR——core
    // 三路 OR-of-list 消费，Task 1 产物）；scope 段透传 trim 后原形
    // （Exact 即基串、Prefix 回填尾星——三面同语义逐段解析）。graph_hits
    // 锚定仍吃原始 scope 参数（精确 personal 判定——多值形态无锚，
    // 单值形态行为不变）。not_type/not_scope 同构透传（NOT 排除
    // 在 core 双后端 SQL + 融合管线候选面消费）。
    let filter = MemFilter {
        type_: type_list,
        status: None,
        scope: scope_segs.map(|segs| {
            segs.into_iter()
                .map(|sel| match sel {
                    ScopeSel::Exact(s) => s,
                    ScopeSel::Prefix(pfx) => format!("{pfx}*"),
                })
                .collect()
        }),
        not_type: not_type_list,
        not_scope: not_scope_segs.map(|segs| {
            segs.into_iter()
                .map(|sel| match sel {
                    ScopeSel::Exact(s) => s,
                    ScopeSel::Prefix(pfx) => format!("{pfx}*"),
                })
                .collect()
        }),
        tags: tags_list,
        time,
        // G2 历史回看通道：as_of 折叠产物（as_of 在场 = active|conflict|
        // archived 放宽；无 as_of = false 零漂移）
        historical,
        // TTL 过期行检索面缺省隐身；include_expired=true
        // 显式含过期（治理/巡检——与列表端点同参数名同语义）
        include_expired: p.include_expired.unwrap_or(false),
    };
    let limit = p.limit.unwrap_or(20).max(1); // 缺省 20，钳 ≥1
    let offset = p.offset.unwrap_or(0); // 翻页窗缺省 0（M109/R7-E）
    let lt = Arc::clone(&st.lt);
    let q = p.q.clone();
    // 混合检索：向量召回 + RRF 融合 + 条件 rerank；未配置 embedder
    // 时门面内部等价纯 BM25——wire 不变，仅排序变优。查询语法错误仍映射 400。
    // 普通用户的无 scope 跨库检索走行级可见版（两路
    // over-fetch 3× → 融合 → 内存谓词（与列表 SQL 版同语义）→ 截断）；
    // 超管/无鉴权走原路径（零漂移）。explain=1 走可解释
    // 口（同管线附分解；MCP wire 不动）。
    // explain 口返回 ExplainOutcome（命中 + 带外 rewritten_query
    // ——查询改写发生时才有）；非 explain 路归一为 (hits, None, None)。
    // 带外扩 rewritten_time（改写器时间档解析产物，同面
    // 透出）。两分支的 Err 统一单点走 error_response（查询语法错误 →
    // 400 语义同源）
    let searched = if explain {
        lt.hybrid_search_explain(
            &q,
            &filter,
            guard.scope_view().as_ref(),
            limit.saturating_add(offset),
        )
        .await
        .map(|outcome| {
            (
                outcome.hits,
                outcome.rewritten_query,
                outcome.rewritten_time,
                outcome.hint,
            )
        })
    } else {
        // 双改写调用收口：非 explain 路改走
        // [`Lingtai::hybrid_search_outcome`]——与 hybrid_search /
        // hybrid_search_visible 同管线同行为（view None/Some 两形态），
        // 仅多带出改写产物供 transcript 通道双消费（同请求单次 LLM
        // 改写，见下方 transcript_hits 块）。
        let h = match guard.scope_view() {
            Some(v) => {
                lt.hybrid_search_outcome(&q, &filter, Some(&v), limit.saturating_add(offset))
                    .await
            }
            None => {
                lt.hybrid_search_outcome(&q, &filter, None, limit.saturating_add(offset))
                    .await
            }
        };
        h.map(|o| (o.hits, o.rewritten_query, o.rewritten_time, o.hint))
    };
    let (mut hits, rewritten_query, rewritten_time, hint) = match searched {
        Ok(v) => v,
        Err(e) => return error_response(e),
    };
    // offset 翻页窗（M109/R7-E）：融合排序完成后裁窗（召回
    // limit+offset 再 skip——两路 tie 均有 id 升序定序，同库同数据
    // 确定序；跨写入抖动为业界翻页通例）；truncate 对零 offset 幂等
    hits = hits.into_iter().skip(offset).collect();
    hits.truncate(limit);
    // （spec 2026-11-24）graph_hits additive 块——`[dream.entity_graph]
    // enabled` 且 scope 可锚定（**精确 personal**——[`graph_hits_anchor`]
    // 单点：前缀星/无 scope 无锚；team/project 由门面 personal 门收口
    // ）时尝试实体匹配 → 子图线性化。独立上下文块：不融合不
    // 重排不注入命中序；空集（关/无锚/team/无匹配/
    // 存储错丢块）键不出现——`skip_serializing_if` 空语义，既有响应形状
    // 零漂移。hops 取门面槽（serve 启动按 `[dream.entity_graph] hops` 钳后
    // 注入）。
    let graph_dtos: Vec<lingtai_mcp::GraphHitDto> = match lingtai_graph::graph_hits_anchor(
        p.scope.as_deref(),
    ) {
        Some(scope) => match lt
            .search_graph_hits(&q, &scope, lt.entity_graph_hops())
            .await
        {
            Ok(gh) => gh.iter().map(lingtai_mcp::GraphHitDto::from).collect(),
            // graph_hits 是独立上下文块——存储
            // 抖动只丢块（键缺席，与空集同形），不拖垮主检索（未消费
            // 该块的调用方零损失）；warn 可 grep 计数（`{e:#}` 因果链，
            // 与 MCP direct 面同文——单点 grep 双面）
            Err(e) => {
                tracing::warn!(
                    error = %format!("{e:#}"),
                    "graph_hits block dropped on storage error (M47 A-1 fail-open); search continues"
                );
                Vec::new()
            }
        },
        None => Vec::new(),
    };
    let graph_value = if graph_dtos.is_empty() {
        None
    } else {
        // 纯 String 字段 DTO 序列化无现实失败面；失败按 500 呈错不静默丢块
        match serde_json::to_value(&graph_dtos) {
            Ok(v) => Some(v),
            Err(e) => return error_response(e.into()),
        }
    };
    // （spec 2026-11-29 §1.2）transcript_hits additive 块——
    // transcripts 段检索独立上下文块（原文证据层，不融合不重排，
    // 分层排序在 `hits` 之后——包络键序）。`[search]
    // transcript_enabled` 门在 [`Lingtai::transcript_search`] 门面内收口
    // （disabled 恒空 → 键缺席，graph_hits 同款空语义）；owner 取身份链
    // 用户名（无鉴权 `"default"`——与 transcripts 读面 [`transcript_view`]
    // 口径一致）；top_k 独立槽（`transcript_top_k`，不与 memory 通道
    // limit 共享——spec §1.2）；渲染走 timeannot 单点
    // （[`lingtai_mcp::transcript_hit_dtos`]——MCP/eval 消费面同源；
    // 按 `transcript_render` 配置槽分派 full/plain）。
    // 改写产物双消费（控制器裁定「双改写调用收口」）：memories 通道
    // 带外产物喂 `pre_rewrite`（None = 改写器缺席或 conflict/archived
    // 早退未调——transcript 通道内自行判定，无重复调用面）。存储错
    // fail-open 丢块（与 graph_hits 同款：独立块的抖动不拖垮主检索，warn
    // 与 MCP direct 面同文——单点 grep 双面）。
    let pre_rewrite: Option<lingtai_search::engine::RewriteProduct> = rewritten_query
        .clone()
        .map(|kw| (kw, rewritten_time.clone()));
    let t_owner = guard.user().unwrap_or(DEFAULT_OWNER).to_string();
    let transcript_dtos: Vec<lingtai_mcp::TranscriptHitDto> = match lt
        .transcript_search(&q, &t_owner, lt.transcript_top_k(), pre_rewrite.as_ref())
        .await
    {
        Ok(th) => lingtai_mcp::transcript_hit_dtos(&th, chrono::Utc::now(), lt.transcript_render()),
        Err(e) => {
            tracing::warn!(
                error = %format!("{e:#}"),
                "transcript_hits block dropped on storage error (M91 fail-open); search continues"
            );
            Vec::new()
        }
    };
    let transcript_value = if transcript_dtos.is_empty() {
        None
    } else {
        match serde_json::to_value(&transcript_dtos) {
            Ok(v) => Some(v),
            Err(e) => return error_response(e.into()),
        }
    };
    if !explain {
        // 无 explain 参数：响应形状零变化——与既有路径逐字节
        // 同构（Dto 直接序列化，不经 Value 转手）；transcript_hits/
        // graph_hits 两 additive 键仅非空时在场
        let res: anyhow::Result<Vec<MemoryDto>> = async {
            Ok(hit_rows(&lt, &hits)
                .await?
                .into_iter()
                .map(|(_, m)| to_dto(&m))
                .collect())
        }
        .await;
        return match res {
            Ok(hits) => {
                let mut body = serde_json::json!({ "hits": hits });
                if let Some(v) = graph_value {
                    body.as_object_mut().unwrap().insert("graph_hits".into(), v);
                }
                if let Some(v) = transcript_value {
                    body.as_object_mut()
                        .unwrap()
                        .insert("transcript_hits".into(), v);
                }
                // 低置信元信号（spec 2026-12-08-confidence-hint）：
                // confident → 键缺席（additive 零漂移）
                if let Some(h) = &hint
                    && let Ok(v) = serde_json::to_value(h)
                {
                    body.as_object_mut().unwrap().insert("retrieval".into(), v);
                }
                (StatusCode::OK, Json(body)).into_response()
            }
            Err(e) => error_response(e),
        };
    }
    // explain=1：命中后逐 id 回填 Dto 并并入 explain 对象
    // （MCP wire 不动——REST-only 扩展）
    let res: anyhow::Result<Vec<serde_json::Value>> = async {
        let mut dtos = Vec::with_capacity(hits.len());
        for (h, m) in hit_rows(&lt, &hits).await? {
            let mut v = serde_json::to_value(to_dto(&m))?;
            if let Some(e) = &h.explain {
                v.as_object_mut()
                    .unwrap()
                    .insert("explain".into(), serde_json::to_value(e)?);
            }
            dtos.push(v);
        }
        Ok(dtos)
    }
    .await;
    match res {
        Ok(dtos) => {
            // rewritten_query 仅改写发生时出现在顶层（缺省不出现
            // ——explain=0 / 无改写两路响应形状零漂移）
            let mut body = serde_json::json!({ "hits": dtos });
            // 低置信元信号（spec 2026-12-08-confidence-hint）：confident →
            // 键缺席（additive 零漂移）；explain 口同面
            if let Some(h) = &hint
                && let Ok(v) = serde_json::to_value(h)
            {
                body.as_object_mut().unwrap().insert("retrieval".into(), v);
            }
            if let Some(rq) = &rewritten_query {
                body.as_object_mut().unwrap().insert(
                    "rewritten_query".into(),
                    serde_json::Value::String(rq.clone()),
                );
            }
            // 改写时间档带外——与 rewritten_query 同面
            // （仅 explain 口），skip-None 缺席不出现。TimeRange 无
            // serde derive，此处手动组装 {"since","until"}（值 = 归一
            // UTC 定宽串或 null——恒真区间已被 from_rewrite_pair 折叠，
            // 在场的档至少含一界）
            if let Some(rt) = &rewritten_time {
                body.as_object_mut().unwrap().insert(
                    "rewritten_time".into(),
                    serde_json::json!({
                        "since": rt.since,
                        "until": rt.until,
                    }),
                );
            }
            // graph_hits 在 explain 分支同附（additive 键在两响应
            // 分支一致——explain 只是命中条目附分解，不改变块语义）；
            // transcript_hits 同附（同款两分支一致）
            if let Some(v) = graph_value {
                body.as_object_mut().unwrap().insert("graph_hits".into(), v);
            }
            if let Some(v) = transcript_value {
                body.as_object_mut()
                    .unwrap()
                    .insert("transcript_hits".into(), v);
            }
            (StatusCode::OK, Json(body)).into_response()
        }
        Err(e) => error_response(e),
    }
}

/// `/api/search` 命中行的回表单点（无 explain / explain 两个应答分支共用）：
/// 逐命中走存储层静默读——命中行的访问时刻只由引擎的命中回写写，回表不再
/// 多一次同步 UPDATE。行不在场跳过（索引与底账瞬时不一致），顺序同命中序。
async fn hit_rows<'a>(
    lt: &Lingtai,
    hits: &'a [lingtai_store::backend::SearchHit],
) -> anyhow::Result<
    Vec<(
        &'a lingtai_store::backend::SearchHit,
        lingtai_types::model::Memory,
    )>,
> {
    let mut rows = Vec::with_capacity(hits.len());
    for h in hits {
        if let Some(m) = lt.store.get_memory_quiet(&h.id).await? {
            rows.push((h, m));
        }
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::hit_rows;
    use lingtai_memory::Lingtai;
    use lingtai_store::backend::SearchHit;
    use lingtai_types::model::{MemoryStatus, MemoryType, NewMemory};

    /// 回表是静默读：取行后命中行的 `last_accessed_at` 仍为空（访问时刻只由
    /// 引擎的命中回写写）；行不在场跳过、顺序同命中序。
    #[tokio::test]
    async fn hit_rows_backfill_is_a_quiet_read() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        let nm = |body: &str| NewMemory {
            type_: MemoryType::Semantic,
            scope: "personal:hjx".into(),
            title: None,
            body: body.into(),
            confidence: 0.6,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        };
        let a = lt.add(nm("连接经常耗尽的问题排查汇总")).await.unwrap();
        let b = lt.add(nm("另一条只用来验顺序的记忆正文")).await.unwrap();
        let hit = |id: &str| SearchHit {
            id: id.to_string(),
            score: 0.0,
            snippet: String::new(),
            explain: None,
            sources: vec![],
        };
        let hits = vec![hit("01missing0000000000000000000"), hit(&a.id), hit(&b.id)];

        let rows = hit_rows(&lt, &hits).await.unwrap();
        assert_eq!(
            rows.iter().map(|(h, _)| h.id.as_str()).collect::<Vec<_>>(),
            vec![a.id.as_str(), b.id.as_str()],
            "不在场的行跳过，顺序同命中序"
        );
        // 全部不在场 → 空集（索引里还挂着、底账已抹掉的命中不炸请求）
        assert!(
            hit_rows(&lt, &[hit("01missing0000000000000000000")])
                .await
                .unwrap()
                .is_empty(),
            "全部不在场 → 空集"
        );
        for (_, m) in &rows {
            let fresh = lt.store.get_memory_quiet(&m.id).await.unwrap().unwrap();
            assert_eq!(fresh.last_accessed_at, None, "回表不写访问时刻：{}", m.id);
        }
    }

    /// 两个应答分支的回表都经 `hit_rows`，且测试模块之前的源码里没有三种响读拼写（`.get(` / `::get(` /
    /// `get_memory(`——门面的 `get`、store 的 `get_memory` 等任何入口都落在这三种上；只守一个字面串时
    /// 换个写法就漏），另一个写者 `touch_accessed(` 也零出现（只属于引擎的命中回写）。逐调用位守卫，与 `static/` 的同款。
    #[test]
    fn search_handler_backfill_goes_through_hit_rows() {
        let src = include_str!("search.rs");
        assert!(
            src.contains("\n#[cfg(test)]\nmod tests"),
            "测试模块在文件末尾——下面的切分才有意义"
        );
        let handler_src = src.split("\n#[cfg(test)]\n").next().unwrap();
        for pat in [".get(", "::get(", "get_memory(", "touch_accessed("] {
            assert!(
                !handler_src.contains(pat),
                "测试模块之前的源码里出现了 {pat}——检索回表不得响读，也不得自己写访问时刻；回填只经 hit_rows（静默读）"
            );
        }
        assert_eq!(
            handler_src.matches("hit_rows(&lt, &hits)").count(),
            2,
            "无 explain 与 explain 两个分支各经 hit_rows 取行一次"
        );
    }
}
