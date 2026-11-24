//! MMR（Maximal Marginal Relevance）多样性选择（M44 T1，spec §12.21）。
//!
//! 动机（读数实证）：cross-topic 多主题查询下，同簇（近重复）候选按
//! 相关度霸占 top-N，第二主题的代表条目被挤出窗外——纯相关度排序的
//! 固有缺陷。MMR 在选择段逐条贪心取「相关度 − 与已选集最大相似度」
//! 的边际最大者，同簇第二条因多样性惩罚让位给异簇条目。
//!
//! 数学形态（Carbonell & Goldstein 1998，本实现的口径）：
//!
//! ```text
//! MMR(i) = λ·rel(i) − (1−λ)·max_{j∈S} cos(v_i, v_j)
//! ```
//!
//! - `rel(i)` = 候选的**管线加权融合分**（BM25 + 向量两路 RRF × recency/
//!   confidence/type 因子），按窗内最大分归一到 [0,1]——与多样性项
//!   （cosine ∈ [−1,1]）同量纲，λ 才是可读的权衡旋钮（未归一的融合分
//!   ~1/(k+rank) ≈ 0.016，与 ≈1 的 cosine 直接相减会让多样性项对任何
//!   λ<1 压倒相关度，λ 语义失效）；
//! - 首条选择纯 argmax 相关度（MMR 标准——S 空时多样性项为 0）；
//! - λ=1 纯相关 = 原序（归一保序，候选按加权分降序传入即按原序选出）；
//! - λ=0（缺省）在管线面 = 整段短路（零漂移铁门，见
//!   [`crate::Lingtai::hybrid_search`] 尾段）；直调本函数时 λ=0 退化为
//!   纯多样性（首条全平手 → id 升序兜底），属调用方口径。
//!
//! 确定性：每轮选择对 MMR 分严格取大；平手按 id 升序（与向量路排名、
//! [`crate::vector::rrf_add_road`] 的确定性惯例同源）。

/// MMR 选择（纯函数）：对 `cands`（`(id, 加权融合分, 向量)`，调用方按
/// 加权分降序传入——管线尾段的加权序）选出 `k` 条，返回选中候选的
/// **索引序**（按选出顺序）。`qvec` 为查询向量（与候选向量同空间）：
/// 本实现的相关度取加权分（λ=1 = 原序的既定语义），`qvec` 承担维度
/// 参照——向量维度与 `qvec` 不符（或缺向量）的候选不参与多样性比较
/// （[`crate::vector::cosine`] 的长度守卫同口径），由调用方按原序补尾。
///
/// 退化面：`k = 0` 或无有效候选 → 空；有效候选数 ≤ k → 全取**保输入序**
/// （无选择面，λ 无作用点——调用方「不足即真不足」语义由补尾承担）。
pub fn select(
    cands: &[(String, f32, Vec<f32>)],
    qvec: &[f32],
    k: usize,
    lambda: f32,
) -> Vec<usize> {
    // 有效候选：向量非空且维度与 qvec 一致（维度漂移行 cosine 无定义，
    // 不参与多样性比较——vector::cosine 的长度守卫同口径）
    let valid: Vec<usize> = cands
        .iter()
        .enumerate()
        .filter(|(_, (_, _, v))| !v.is_empty() && v.len() == qvec.len())
        .map(|(i, _)| i)
        .collect();
    if k == 0 || valid.is_empty() {
        return Vec::new();
    }
    // 池不超选择数：全取保输入序（无选择面，λ 无作用点；调用方的
    // 「不足即真不足」由窗口外候选按原序补尾承担）
    if valid.len() <= k {
        return valid;
    }
    // 相关度归一：score / 窗内最大分 → [0,1]（与多样性项 cosine 同量纲，
    // λ 才是可读的权衡旋钮——见模块文档）。max ≤ 0 / 非有限（退化配置，
    // 如两路权重全 0 的融合分恒 0）→ 恒 1：纯多样性驱动，确定性由
    // id tie-break 兜底
    let max_score = valid
        .iter()
        .map(|&i| cands[i].1)
        .fold(f32::NEG_INFINITY, f32::max);
    let rel = |i: usize| -> f32 {
        let s = cands[i].1;
        if max_score > 0.0 && s.is_finite() {
            s / max_score
        } else {
            1.0
        }
    };
    let mut selected: Vec<usize> = Vec::with_capacity(k);
    let mut remaining = valid;
    while selected.len() < k && !remaining.is_empty() {
        // 每轮 argmax：λ·rel(i) − (1−λ)·max_{j∈S} cos(v_i, v_j)
        //（S 空 → 多样性项 0：首条纯 argmax 相关度，MMR 标准；fold 初值
        // 0.0 同时把负相似度钳为无惩罚——多样性项只罚不奖，全异簇时
        // 退化为纯相关度比较）。平手按 id 升序（确定性惯例）；NaN 由
        // cosine 零范数守卫与 f32::max 的 NaN 忽略语义兜底，不进比较
        let mut best = 0;
        let mut best_score = f32::NEG_INFINITY;
        for (r, &i) in remaining.iter().enumerate() {
            let div = selected
                .iter()
                .map(|&j| crate::vector::cosine(&cands[i].2, &cands[j].2))
                .fold(0.0f32, f32::max);
            let s = lambda * rel(i) - (1.0 - lambda) * div;
            if s > best_score || (s == best_score && cands[i].0 < cands[remaining[best]].0) {
                best = r;
                best_score = s;
            }
        }
        selected.push(remaining.remove(best));
    }
    selected
}

#[cfg(test)]
mod tests {
    use super::select;

    fn c(id: &str, score: f32, vec: &[f32]) -> (String, f32, Vec<f32>) {
        (id.to_string(), score, vec.to_vec())
    }

    /// 首条选择纯 argmax 相关度（MMR 标准：S 空 → 多样性项 0）——候选
    /// 乱序传入，k=1 选出最高分者的索引，与向量形态无关。
    #[test]
    fn first_pick_is_pure_relevance_argmax() {
        let cands = vec![
            c("m3", 0.5, &[0.0, 1.0, 0.0]),
            c("m1", 0.9, &[1.0, 0.0, 0.0]),
            c("m2", 0.7, &[0.0, 0.0, 1.0]),
        ];
        let sel = select(&cands, &[1.0, 0.0, 0.0], 1, 0.7);
        assert_eq!(sel, vec![1], "首条 = argmax 相关度（m1 分 0.9）");
    }

    /// 多样性惩罚入窗：次相关的近重复（与已选 top 条 cosine≈0.99）被
    /// 惩罚，让位给相关度更低但正交的异簇条目。
    #[test]
    fn diversity_penalty_admits_dissimilar_candidate() {
        let cands = vec![
            c("top", 0.9, &[1.0, 0.0, 0.0]),
            c("dup", 0.85, &[0.99, 0.1, 0.1]), // 近重复：cos(top)≈0.99
            c("far", 0.6, &[0.0, 1.0, 0.0]),   // 正交：cos(top)=0
        ];
        let sel = select(&cands, &[1.0, 0.0, 0.0], 2, 0.5);
        assert_eq!(
            sel,
            vec![0, 2],
            "第二条取异簇 far（0.5·0.667 > 0.5·0.944 − 0.5·0.99）"
        );
    }

    /// λ=1 退化原序：纯相关度 = 加权分序 = 输入序（候选按分降序传入，
    /// 分互异），k 取全长与取前缀都保输入序。
    #[test]
    fn lambda_one_degenerates_to_input_order() {
        let cands = vec![
            c("a", 0.9, &[1.0, 0.0, 0.0]),
            c("b", 0.7, &[0.0, 1.0, 0.0]),
            c("d", 0.5, &[0.0, 0.0, 1.0]),
            c("e", 0.3, &[0.6, 0.6, 0.0]),
        ];
        let full = select(&cands, &[1.0, 0.0, 0.0], 4, 1.0);
        assert_eq!(full, vec![0, 1, 2, 3], "λ=1 全取保输入序（归一保序）");
        let head = select(&cands, &[1.0, 0.0, 0.0], 2, 1.0);
        assert_eq!(head, vec![0, 1], "λ=1 前 k 条 = 相关度前 k = 输入前缀");
    }

    /// k 截断：返回条数 = min(k, 有效候选数)；k=0 → 空。
    #[test]
    fn k_truncates_selection() {
        let cands = vec![
            c("a", 0.9, &[1.0, 0.0]),
            c("b", 0.8, &[0.0, 1.0]),
            c("d", 0.7, &[0.7, 0.7]),
            c("e", 0.6, &[0.9, 0.1]),
            c("f", 0.5, &[0.1, 0.9]),
        ];
        assert_eq!(select(&cands, &[1.0, 0.0], 0, 0.7).len(), 0);
        assert_eq!(select(&cands, &[1.0, 0.0], 3, 0.7).len(), 3);
        assert_eq!(select(&cands, &[1.0, 0.0], 9, 0.7).len(), 5);
        // 池 ≤ k：全取保输入序（无选择面）
        assert_eq!(select(&cands, &[1.0, 0.0], 5, 0.7), vec![0, 1, 2, 3, 4]);
    }

    /// 确定性：同分同向量平手按 id 升序；重复调用结果逐位一致。
    #[test]
    fn deterministic_ties_break_by_id() {
        let cands = vec![c("zz", 0.9, &[1.0, 0.0]), c("aa", 0.9, &[1.0, 0.0])];
        let sel = select(&cands, &[1.0, 0.0], 1, 0.7);
        assert_eq!(sel, vec![1], "同分同向量 → id 升序（aa 先于 zz）");
        assert_eq!(select(&cands, &[1.0, 0.0], 1, 0.7), sel, "重复调用同结果");
    }

    /// 维度防御：向量维度与 qvec 不符的候选（维度漂移行）不参与选择，
    /// 即便分数最高——cosine 无定义（长度守卫口径），不进多样性比较。
    #[test]
    fn dimension_mismatched_candidates_are_skipped() {
        let cands = vec![
            c("bad", 0.99, &[1.0, 0.0, 0.0, 0.0]), // 4 维 ≠ qvec 3 维
            c("ok1", 0.8, &[1.0, 0.0, 0.0]),
            c("ok2", 0.7, &[0.0, 1.0, 0.0]),
        ];
        let sel = select(&cands, &[1.0, 0.0, 0.0], 2, 0.7);
        assert_eq!(sel, vec![1, 2], "bad 被跳过，选择面只在维度一致候选上");
        assert_eq!(select(&cands, &[1.0, 0.0, 0.0], 1, 0.7), vec![1]);
    }
}
