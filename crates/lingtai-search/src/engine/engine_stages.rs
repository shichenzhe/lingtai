//! hybrid 检索七阶段管线的外提 stage 段（阶段 1–7：改写 → 时间界 →
//! 通道分发 → 双路召回 → 融合 → 重排 → 组装回写）；体自 engine.rs
//! 机械平移，签名不变，仅可见性放宽到 pub(super)，共享引擎模块私有面。

use super::*;

impl SearchEngine {
    /// 阶段 1（改写）：limit 钳制 + conflict/archived 显式过滤早退 +
    /// 单次双路共用的 LLM 改写（产物入 plan 带外随行）。
    pub(super) async fn stage_rewrite(
        &self,
        plan: &mut SearchPlan<'_>,
        f: &MemFilter,
    ) -> Result<Option<SearchOutcome>> {
        plan.limit = plan.limit.max(1);
        // conflict/archived 显式过滤 → 同步语义即空结果，无需嵌入查询。
        // 本早退上提到 embedder 判定与查询改写之前（原顺序为
        // embedder-None 先退）——空结果不得烧 LLM 调用；pure 路径对
        // conflict/archived 过滤同样返回空，行为等价。改写未发生 → 带外
        // rewritten_query 恒 None。改写调用前移到本早退
        // 之后、prefilter 判定之前，本块相应上提到 prefilter 计算之前
        // （该计算无副作用，纯次序换位）——早退语义不破。
        if matches!(
            f.status,
            Some(MemoryStatus::Conflict) | Some(MemoryStatus::Archived)
        ) {
            return Ok(Some((Vec::new(), None, None, None)));
        }
        // 带外 rewritten_query 的 Some/None 判据与实际执行同源
        //（[`Self::rewrite_for_bm25`] 返回 None = 改写器缺席；Some = 改写
        // 已发生——失败/清洗为空回落时等于原查询），无二次读槽位。
        // 改写调用前移——conflict/archived 早退之后、
        // `let time` prefilter 判定之前，一次调用双路共用（原 embedder-None
        // 早退路 / BM25 主路两处调用点删并），时间档并入 f 后才判
        // over-fetch（享受过滤预留窗口）。改写器缺席（外层 None）摊平
        // 为 `(None, None)`——下游 `rewritten` 的 None 语义与单产物时代逐字同。
        let (rewritten_kw, rewritten_time) = match self.rewrite_for_bm25(plan.q).await {
            Some((kw, t)) => (Some(kw), t),
            None => (None, None),
        };
        plan.rewritten_kw = rewritten_kw;
        plan.rewritten_time = rewritten_time;
        Ok(None)
    }

    /// 阶段 2（时间档合并）：显式优先——改写时间档仅在 f.time
    /// 缺席时回填；`None` = 未合并（沿用入参 f 原引用）。
    pub(super) fn stage_time_bounds(
        rewritten_time: &Option<TimeRange>,
        f: &MemFilter,
    ) -> Option<MemFilter> {
        // 显式优先：改写时间档仅在 f.time 缺席时回填——REST
        // 显式 since/until 在场（handler 已填 f.time）即自动优先。merge 后再
        // 判 prefilter：时间档享受 over-fetch 窗口。
        // rewritten_time 本体保留 merge 前 LLM 产物供带外返回（呈现解析
        // 产物，与过滤生效态可区分——显式在场时带外仍呈现解析产物而
        // 过滤未生效）。
        match rewritten_time {
            Some(t) if f.time.is_none() => Some(MemFilter {
                time: Some(t.clone()),
                ..f.clone()
            }),
            _ => None,
        }
    }

    /// 阶段 3（通道分派）：prefilter 判定 + recall 窗 + 部件快照
    /// （tuning/reranker/embedder）+ embedder 缺席早退（纯 BM25 加权降级）。
    pub(super) async fn stage_channel_dispatch<'a>(
        &self,
        plan: &mut SearchPlan<'a>,
        f: &'a MemFilter,
    ) -> Result<Option<SearchOutcome>> {
        // 融合前过滤在场标记：行级 ACL 或时间区间
        // （spec §12.9-1）任一在场即 over-fetch——两路召回条数取
        // `min(BM25_WEIGHT_WINDOW_CAP, max(召回槽位, 3×limit))`——为
        // 过滤预留候选（倍率与纯 BM25 降级路的候选窗对称），CAP 钳制沿
        // CAP 教义（超大 limit 不触发无界召回/全量元数据加载，两路
        // recall 与纯 BM25 路同口径）；无过滤维持召回槽位原值。召回
        // 槽位（`[search] hybrid_recall`）缺省 30
        // = 现状逐字节零漂移。
        // 扩窗缓解（tantivy 组合下推 deferred 的过渡
        // 方案）：private 根在飞 = 档位收紧对候选池的过滤在飞，视同本
        // 触发面（与 scope/时间过滤同款倍数/上限，不发明新参数）。锚点
        // 读证：view 在场（行级 ACL）本就覆盖本条件——子句为
        // 触发面自明的恒等并入（行为零变化），并使触发面对扩窗缓解语义
        // grep 可见。
        // NOT 排除在场同触发面（候选超采记档倍率 = 同款 3×/CAP
        // ——排除项占召回槽位不补拉，倍率为 limit 窗预留存活候选）。
        let time = f.time.as_ref().filter(|t| !t.is_empty());
        let private_in_flight = plan.view.is_some_and(|v| v.private_roots_in_flight());
        let not_filter = f.not_type.as_ref().is_some_and(|v| !v.is_empty())
            || f.not_scope.as_ref().is_some_and(|v| !v.is_empty());
        // tags 过滤在场同触发面（M99——候选超采同款 3×/CAP：
        // 过滤项占召回槽位不补拉，倍率为 limit 窗预留存活候选）
        let tags_filter = f.tags.as_ref().is_some_and(|v| !v.is_empty());
        let prefilter =
            plan.view.is_some() || private_in_flight || time.is_some() || not_filter || tags_filter;
        let tuning = self.tuning();
        let hybrid_recall = tuning.hybrid_recall;
        let recall = if prefilter {
            BM25_WEIGHT_WINDOW_CAP.min(hybrid_recall.max(plan.limit.saturating_mul(3)))
        } else {
            hybrid_recall
        };
        let reranker = self.reranker.read().unwrap().clone();
        let Some(embedder) = self.embedder.read().unwrap().clone() else {
            // 向量召回关闭：等价纯 BM25 + 同样加权（一致性；候选窗
            // 对称 + CAP 钳制，两降级态共用同一实现）——BM25 路
            // 先经改写器（None = 改写器缺席，原查询直通零 LLM 调用；
            // 复用前移的单次改写调用）；
            // 真改写产物对 BM25 通道开 lenient（判据
            // [`llm_rewrite_salvage`]），用户原始查询字面仍严格
            let rewritten = plan.rewritten_kw.clone();
            let qb = rewritten.clone().unwrap_or_else(|| plan.q.to_string());
            let hits = self
                .pure_bm25_weighted(
                    &qb,
                    f,
                    plan.view,
                    plan.limit,
                    plan.explain,
                    llm_rewrite_salvage(&rewritten, plan.q),
                )
                .await?;
            let hint = low_confidence_hint(plan.q, hits.len(), false, None, &plan.tuning);
            return Ok(Some((hits, rewritten, plan.rewritten_time.clone(), hint)));
        };
        plan.time = time;
        // NOT 排除与 tags 过滤（M99）同归候选面滤除触发——BM25 命中
        // 按成员资格滤（load_candidates 已收口两族）
        plan.not_filter = not_filter || tags_filter;
        plan.recall = recall;
        plan.tuning = tuning;
        plan.reranker = reranker;
        plan.embedder = Some(embedder);
        Ok(None)
    }

    /// 阶段 4（双路召回）：BM25 路（含改写产物消费与 rank 快照）→ 查询
    /// 嵌入（失败降级早退）→ 候选加载 → 融合前时间/NOT 后滤 → 向量路 +
    /// rank 快照；候选元数据（by_id 源）随返回值交编排层。
    pub(super) async fn stage_dual_recall(
        &self,
        plan: &mut SearchPlan<'_>,
        f: &MemFilter,
    ) -> Result<(Option<SearchOutcome>, Vec<Memory>)> {
        // BM25 路（先问 backend 引擎内置通道（pg_search），None 回落
        // 本地 tantivy——[`Self::bm25_channel`]：sqlite 全链路 / PG tantivy
        // 逃生舱零漂移；本路吃 LLM 改写产物
        // （[`Self::rewrite_for_bm25`]；复用前移的单次改写调用））：
        // 产物是机器输出（无 UX 契约），DSL 炸字符走 lenient
        // 挽救不 Err；用户原始查询字面（改写器缺席/改写失败回落）仍严格
        // → API 层 400 语义不变（判据 [`llm_rewrite_salvage`]）
        plan.rewritten = plan.rewritten_kw.clone();
        let q_bm25 = plan.rewritten.clone().unwrap_or_else(|| plan.q.to_string());
        let bm25_salvage = llm_rewrite_salvage(&plan.rewritten, plan.q);
        let mut bm25 = self
            .bm25_channel(&q_bm25, f, plan.recall, bm25_salvage)
            .await?;
        // 分路排名快照（1 起；explain 分解用，无请求时零成本）。键持
        // String（随后的融合前时间过滤需 &mut bm25，借用不得跨越）
        let bm25_rank: HashMap<String, u32> = if plan.explain {
            bm25.iter()
                .enumerate()
                .map(|(i, h)| (h.id.clone(), (i + 1) as u32))
                .collect()
        } else {
            HashMap::new()
        };
        // 查询嵌入输入分派（`[search] query_rewrite_roads`）：缺省
        // both=false 保持原查询（「向量路不吃改写产物」现状逐字节
        // 零漂移）；both=true 时改吃 `q_bm25`（改写产物对嵌入也贴近陈述
        // 句形态）。失败 warn 降级为纯 BM25——两降级态共用同一加权实现
        // （embedder-None 与嵌入失败行为一致；全量 limit 由候选窗
        // 钳 BM25_WEIGHT_WINDOW_CAP 承载）。降级路的 BM25 复用已
        // 改写的 `q_bm25`（一次改写，两处 BM25 执行同查询——与
        // embedder-None 路口径一致）
        let rewrite_both = plan.tuning.rewrite_both;
        // 查询面走 embed_queries（query_prefix 只在查询侧拼接——
        // 改写态查询与裸查询同走前缀面）；embedder 在场由阶段 3 判定
        //（缺席早退在彼处），此处取快照用
        let Some(embedder) = plan.embedder.as_ref() else {
            unreachable!("通道分派已判定 embedder 在场");
        };
        let qvec = match embedder
            .0
            .embed_queries(&[if rewrite_both {
                q_bm25.as_str()
            } else {
                plan.q
            }])
            .await
        {
            Ok(v) => v.into_iter().next().unwrap_or_default(),
            Err(e) => {
                tracing::warn!(error = %e, "query embedding failed; hybrid search degrades to BM25");
                let hits = self
                    .pure_bm25_weighted(
                        &q_bm25,
                        f,
                        plan.view,
                        plan.limit,
                        plan.explain,
                        bm25_salvage,
                    )
                    .await?;
                let hint = low_confidence_hint(plan.q, hits.len(), false, None, &plan.tuning);
                return Ok((
                    Some((
                        hits,
                        plan.rewritten.clone(),
                        plan.rewritten_time.clone(),
                        hint,
                    )),
                    Vec::new(),
                ));
            }
        };

        // 向量路（pre-filter 下推形态）：MemFilter 归一为
        // KnnFilter（type/scope + 可见状态集：显式 active/pending 取单状态、
        // 缺省仅 active——pending 默认不可见）随 knn 下推到后端
        // 引擎——PG 侧 SQL JOIN memories 过滤（pgvector 0.8 迭代扫描），
        // sqlite-vec 侧 over-fetch 扩窗后窗内过滤；knn 返回的已是**过滤后**
        // 的 top-k，被过滤项不再占用槽位（修复"过滤项占满 top-30 窗口时
        // 窗口外合格项丢失"）。发生时间闭区间（缺值回落 created_at）随
        // [`StoreBackend::knn_ranged`] 同下推（PG BETWEEN 下推 / sqlite
        // 逐候选判定）。by_id 交集保留作防御网（向量行悬空/索引与底账瞬时
        // 不一致时不浮现）；查询向量维度与库内不符 → 明确报错（
        // 不静默降级）
        let candidates = self.load_candidates(f).await?;
        let by_id: HashMap<&str, &Memory> = candidates.iter().map(|m| (m.id.as_str(), m)).collect();
        // BM25 路时间过滤（**融合前**）——tantivy schema 无时间字段，
        // 按候选元数据逐条判（候选过滤模式：over-fetch 窗口内
        // 过滤，窗口外合格项由 3× 扩窗承载）；候选缺项按不合格处理
        // （fail-closed，与行级 ACL 同口径——发生时间无法判定的行不得
        // 外泄）。bm25_rank 快照在过滤前取（explain 的 BM25 路真排名语义
        // 不变，被滤条目不出现）。
        if let Some(range) = plan.time {
            bm25.retain(|h| {
                by_id
                    .get(h.id.as_str())
                    .copied()
                    .is_some_and(|m| range.contains(&m.occurred_at))
            });
        }
        // NOT 排除（BM25 路，融合前——时间过滤同点位同
        // 口径）：候选元数据集（load_candidates 经 SQL NOT 下推）已不含
        // 排除行，BM25 命中按成员资格滤除（tantivy/pg_search 两轨的 BM25
        // 面不感知 NOT——排除在此收口；候选缺项按 fail-closed 同判）。
        // 向量路候选在下方 knn 结果的 by_id 成员滤除点同源后滤（KnnFilter
        // 不扩展——排除项占召回槽位不补拉，极端全排场景结果为空属
        // 预期语义，spec 记档）。
        if plan.not_filter {
            bm25.retain(|h| by_id.contains_key(h.id.as_str()));
        }
        // by_id 交集保留作防御网（向量行悬空/索引与底账瞬时不一致时不
        // 浮现）；本点兼为向量路的 NOT 后滤点——by_id 经
        // load_candidates 的 SQL NOT 下推已不含排除行，knn 返回的排除项
        // 在此滤除（KnnFilter 不扩展，融合后后滤口径——见上方 A7 注记）
        let mut scored: Vec<(f32, String)> = self
            .store
            .vectors()
            .knn_ranged(&qvec, plan.recall, &f.knn_filter(), plan.time)
            .await?
            .into_iter()
            .filter_map(|(id, score)| by_id.get(id.as_str()).map(|_| (score, id)))
            .collect();
        // 分数降序；同分按 id 升序（确定性）
        scored.sort_by(|a, b| {
            b.0.partial_cmp(&a.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.1.cmp(&b.1))
        });
        scored.truncate(plan.recall);
        // 向量路排名快照（1 起；explain 分解用）
        let vec_rank: HashMap<String, u32> = if plan.explain {
            scored
                .iter()
                .enumerate()
                .map(|(i, (_, id))| (id.clone(), (i + 1) as u32))
                .collect()
        } else {
            HashMap::new()
        };
        plan.bm25 = bm25;
        plan.bm25_rank = bm25_rank;
        plan.scored = scored;
        plan.vec_rank = vec_rank;
        Ok((None, candidates))
    }

    /// 阶段 5（RRF 融合 + 加权）：两路融合 → recency/confidence/type_w
    /// 加权（explain 快照随行）→ 稳定重排；产物入 plan。
    pub(super) fn stage_fuse(plan: &mut SearchPlan<'_>, by_id: &HashMap<&str, &Memory>) {
        // RRF 融合 → recency/confidence 加权重排（rerank 之前——
        // 精排窗取**加权后**的前 RERANK_TOP 条）。乘性因子
        // `rrf * (1 + w_r·exp(-days/τ) + w_c·conf)`：days 自 recency 锚点
        // （最近访问 / 创建 / 修改）起算，锚点缺失 → 无信号不加成；
        // 全 0 → 原序原分。
        let bm25_ids: Vec<String> = plan.bm25.iter().map(|h| h.id.clone()).collect();
        let vec_ids: Vec<String> = plan.scored.iter().map(|(_, id)| id.clone()).collect();
        let rrf_k = plan.tuning.rrf_k;
        let road_w = plan.tuning.road_weights;
        let mut entries = rrf_fuse(&bm25_ids, &vec_ids, rrf_k, road_w.0, road_w.1);

        // 检索图路已废弃（2026-11-25 A/B 判负）：
        // graph_weight 0.1/0.3 同伤 MRR -19.4%（弱共识邻居挤强命中，
        // 与召回窗扩大判负同模式），spec §12.17/12.18 条款废止。RRF
        // 回归两路（BM25+向量）融合。

        // RRF 快照（加权前；explain 分解用——即两路 BM25+向量融合分，
        // 恒等式 final = rrf × (1 + recency_boost? + confidence_w) ×
        // type_w（type 项入分解——此前缺项是两轮改造的已知
        // 限制，本批收口）；与两路快照逐位一致）
        let rrf_by_id: HashMap<String, f32> = if plan.explain {
            entries.iter().map(|(id, s)| (id.clone(), *s)).collect()
        } else {
            HashMap::new()
        };
        let weights = plan.tuning.search_weights;
        let type_weights = plan.tuning.type_weights;
        // 加权因子分解快照（id → (recency_boost?, confidence_w, type_w?)）
        // ——type_w 入快照：identity 时记 None（键不出现零漂移），
        // 非 identity 时与分数乘的 `tw.of(&m.type_)` 同值（行缺项按 1）
        let mut explain_parts: HashMap<String, (Option<f32>, f32, Option<f32>)> = HashMap::new();
        if !weights.all_disabled() || !type_weights.is_identity() {
            let now = chrono::Utc::now();
            for (id, score) in &mut entries {
                let (b, cw) = Self::weight_parts(by_id.get(id.as_str()).copied(), &weights, now);
                // type 路由第三因子（spec §A3）：`1.0 + b + cw` 乘完后
                // 再乘 w_type——final = fused × (1+b+cw) × w_type；候选缺项
                //（索引与底账瞬时漂移）按 1 兜底（identity，不惩罚不放大）；
                // identity 全 1 时 ×1.0 IEEE 精确（逐字节零漂移）。作用面 =
                // 混合排序段（rerank 前——精排窗按加权序取，精排语义相关性
                // 不被 type 扭曲）。该值同步进 explain_parts（attach
                // 填充与分数乘同源——恒等式扩式闭环）；identity 时记 None、
                // 键不出现，缺省/全 1 时 explain 逐位不变仍是硬门
                //（hybrid_type_weights_identity_is_byte_identical 锁）。
                let tw = by_id
                    .get(id.as_str())
                    .map_or(1.0, |m| type_weights.of(&m.type_) as f32);
                if plan.explain {
                    let tw_field = if type_weights.is_identity() {
                        None
                    } else {
                        Some(tw)
                    };
                    explain_parts.insert(id.clone(), (b, cw, tw_field));
                }
                *score *= 1.0 + b.unwrap_or(0.0) + cw;
                *score *= tw;
            }
            // 降序重排：平手按 id 升序（确定性次键——平局不随
            // 毫秒时效差或路序抖动，跨进程可复现）
            entries.sort_by(|a, b| {
                b.1.partial_cmp(&a.1)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| a.0.cmp(&b.0))
            });
        }
        plan.score_by_id = entries.iter().map(|(id, s)| (id.clone(), *s)).collect();
        plan.order = entries.into_iter().map(|(id, _)| id).collect();
        plan.rrf_by_id = rrf_by_id;
        plan.explain_parts = explain_parts;
    }

    /// 阶段 6（过滤 + 精排）：行过滤（ScopeView fail-closed）→ TTL 隐身
    /// （fail-open）→ 条件精排 → limit 截断。行过滤/TTL 在精排窗之前
    /// 为原序铁则（精排窗只作用可见条目）。
    pub(super) async fn stage_rerank(
        &self,
        plan: &mut SearchPlan<'_>,
        f: &MemFilter,
        by_id: &HashMap<&str, &Memory>,
    ) {
        // 行过滤（融合 → 行过滤 → 截断）：内存可见谓词
        // （与列表端点 SQL 版同语义）在 rerank 窗口之前生效——精排与截断
        // 都只作用于可见条目。候选缺项（索引与底账瞬时漂移的防御路径）
        // 按不可见处理（fail-closed——scope 无法判定的行不得外泄）。
        if let Some(view) = plan.view {
            plan.order.retain(|id| {
                by_id
                    .get(id.as_str())
                    .is_some_and(|m| view.is_visible(&m.scope))
            });
        }

        // 记忆级 TTL：过期行后置隐身——与 view 行过滤
        // 同点位（融合 → TTL/行过滤 → rerank → 截断），候选元数据已全量
        // 在场（load_candidates）零额外查询。include_expired=true 显式
        // 放行（治理/巡检面）。比较串同归一 Z 纳秒定长形态（字典序 =
        // 时间序）。**缺项（元数据未知的瞬时漂移防御路径）保活不滤**
        // ——TTL 是可用性面非权限面（fail-open 无外泄后果），且保「无
        // TTL 数据时行为逐字节零漂移」铁则。
        if !f.include_expired {
            let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
            plan.order.retain(|id| match by_id.get(id.as_str()) {
                None => true,
                Some(m) => m.expires_at.as_deref().is_none_or(|e| e > now.as_str()),
            });
        }

        // 条件精排：仅注入 reranker 时对前 RERANK_TOP 条改写顺序。精排
        // 文本分派（`[search] rerank_context`）：缺省 false =
        // [`Self::embed_text`] 形态（现状逐字节零漂移）；true 追加
        // `\n[YYYY-MM-DD] tags: …`——日期取事件时间口径（
        // [`Self::event_date_of`] 回溯，嵌入写入格式不动，存量向量不受影响）
        if let Some(rr) = &plan.reranker {
            let top: Vec<String> = plan
                .order
                .iter()
                .take(plan.tuning.rerank_top)
                .cloned()
                .collect();
            if !top.is_empty() {
                let rerank_meta = plan.tuning.rerank_meta;
                // meta 开时对精排窗（rerank_top ~20）逐记忆回溯
                // 首个 lt:t: 指针的 transcript at——进程内直调 store 单查
                // （resolve_pointer：旧格式 PK 回表 / 新格式 owner 唯一索引
                // 定位，µs-ms 级），相对精排 LLM 调用（百 ms 级）可忽略，
                // 不建批量口（避免 backend 面膨胀）。回溯失败（底账读错）
                // warn + 无日期段降级——不回落行时间、不阻断检索（精排是
                // 序增益件非正确性路径，与 rerank 失败保持加权序同款铁则）
                let dates: HashMap<String, Option<String>> = if rerank_meta {
                    let mut d = HashMap::with_capacity(top.len());
                    for id in &top {
                        let date = match by_id.get(id.as_str()) {
                            Some(m) => match self.event_date_of(m).await {
                                Ok(date) => date,
                                Err(e) => {
                                    tracing::warn!(
                                        error = %e,
                                        memory_id = %id,
                                        "rerank date backtrace failed; no date segment"
                                    );
                                    None
                                }
                            },
                            None => None,
                        };
                        d.insert(id.clone(), date);
                    }
                    d
                } else {
                    HashMap::new()
                };
                let texts: Vec<String> = top
                    .iter()
                    .map(|id| {
                        by_id
                            .get(id.as_str())
                            .map(|m| {
                                Self::rerank_text(
                                    m,
                                    rerank_meta,
                                    dates.get(id).and_then(Option::as_deref),
                                )
                            })
                            .unwrap_or_default()
                    })
                    .collect();
                match rr.rerank(plan.q, &texts).await {
                    Ok(pairs) => {
                        // 分数随行捕获（spec 2026-12-08-confidence-hint）：
                        // rerank 返回对当前仅用于排序，top 分在此捕获供
                        // 低置信分数门（零额外调用）。
                        plan.rerank_applied = true;
                        plan.rerank_top_score = Some(
                            pairs
                                .iter()
                                .map(|(_, s)| *s)
                                .fold(f32::NEG_INFINITY, f32::max),
                        );
                        // 重复 index 去重：服务端畸形返回同一 index
                        // 多次时只收首个，防 reordered 出现重复 id 挤掉尾部候选
                        let mut seen = std::collections::HashSet::new();
                        let mut reordered: Vec<String> = pairs
                            .iter()
                            .filter(|(i, _)| seen.insert(*i))
                            .filter_map(|(i, _)| top.get(*i).cloned())
                            .collect();
                        // 服务端漏项/越界 index 防御：漏掉的 top 项按融合序补尾
                        for id in &top {
                            if !reordered.contains(id) {
                                reordered.push(id.clone());
                            }
                        }
                        reordered.extend(plan.order.iter().skip(top.len()).cloned());
                        plan.order = reordered;
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "rerank failed; keeping fused order")
                    }
                }
            }
        }
        plan.order.truncate(plan.limit);
    }

    /// 阶段 7（组装 + 回写）：SearchHit 组装（score 取加权融合分、
    /// snippet 优先 BM25 高亮、explain 分解、sources 回带）→
    /// touch_hits_async 异步回写。
    pub(super) fn stage_assemble_and_touch(
        &self,
        plan: &SearchPlan<'_>,
        by_id: &HashMap<&str, &Memory>,
    ) -> Vec<SearchHit> {
        // 组装 SearchHit：score 取（加权后的）融合分；snippet 优先 BM25 高亮，
        // 纯向量命中的条目取正文前 100 字作纯文本摘要；explain 请求时附
        // 分路贡献分解（恒等式 final = rrf×(1+boost?+cw)×
        // type_w?，权重关/候选缺项时因子按缺失/0/1 形态如实呈现——
        // 起 type 项入分解，未开/identity 时键不出现零漂移）；
        // sources 自候选元数据回带（by_id 已在场零额外查询，
        // 候选缺项的瞬时漂移防御路径回空）
        let bm25_by_id: HashMap<&str, &SearchHit> =
            plan.bm25.iter().map(|h| (h.id.as_str(), h)).collect();
        let mut hits = Vec::with_capacity(plan.order.len());
        for id in &plan.order {
            let score = plan.score_by_id.get(id.as_str()).copied().unwrap_or(0.0);
            let snippet = match bm25_by_id.get(id.as_str()) {
                Some(h) => h.snippet.clone(),
                None => by_id
                    .get(id.as_str())
                    .map(|m| excerpt_plain(&m.body))
                    .unwrap_or_default(),
            };
            let explanation = plan.explain.then(|| HitExplain {
                bm25_rank: plan.bm25_rank.get(id.as_str()).copied(),
                vec_rank: plan.vec_rank.get(id).copied(),
                rrf: plan.rrf_by_id.get(id).copied().unwrap_or(0.0),
                recency_boost: plan.explain_parts.get(id).and_then(|(b, _, _)| *b),
                confidence_w: plan
                    .explain_parts
                    .get(id)
                    .map(|(_, cw, _)| *cw)
                    .unwrap_or(0.0),
                type_w: plan.explain_parts.get(id).and_then(|(_, _, tw)| *tw),
                final_score: score,
            });
            hits.push(SearchHit {
                id: id.clone(),
                score,
                snippet,
                explain: explanation,
                sources: by_id
                    .get(id.as_str())
                    .map(|m| m.sources.clone())
                    .unwrap_or_default(),
            });
        }
        // 命中 id 异步回写 last_accessed_at（收口点——REST search /
        // MCP memory_search / UI 均经 hybrid_search，回写只此一处；失败仅
        // warn，见 [`Self::touch_hits_async`]）
        self.touch_hits_async(&hits);
        hits
    }
}
