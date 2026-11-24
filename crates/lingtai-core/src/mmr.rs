//! MMR（Maximal Marginal Relevance）多样性选择（M44 T1，spec §12.40）。
//!
//! 动机（读数实证）：cross-topic 多主题查询下，同簇（近重复）候选按
//! 相关度霸占 top-N，第二主题的代表条目被挤出窗外——纯相关度排序的
//! 固有缺陷。MMR 在选择段逐条贪心取「相关度 − 与已选集最大相似度」
//! 的边际最大者，同簇第二条因多样性惩罚让位给异簇条目。
//!
//! 数学形态（Carbonell & Goldstein 1998，spec §12.40 公式，**两项同域**）：
//!
//! ```text
//! MMR(i) = λ·cos(q, v_i) − (1−λ)·max_{j∈S} cos(v_i, v_j)
//! ```
//!
//! - 相关度与多样性**均为 cosine**（同域）——λ 与纸上标定同语义；
//! - 首条选择纯 argmax cos 相关度（MMR 标准——S 空时多样性项为 0）；
//! - λ=1 = 纯语义相关序（cos 降序，与传入序/融合序解耦）；λ=0（缺省）
//!   在管线面 = 整段短路（零漂移铁门，见 [`crate::Lingtai::hybrid_search`]
//!   尾段）；直调本函数时 λ=0 退化为纯多样性（首条全平手 → id 升序
//!   兜底），属调用方口径；
//! - 候选元组的**融合分不参与打分**——由调用方用于候选窗截取（窗选择
//!   用融合序，窗内 MMR 用 cos，见管线尾段的分工注释）。
//!
//! 返工记录（M44 T2 真读数定位）：T1 曾把 rel 取「窗内最大分归一的
//! 加权融合分」，与 cos 域多样性项异域——同 λ 下多样性实际权重远超
//! 纸上标定（eval 四臂检索层 r@5 λ=0/0.5/0.7/0.9 = 0.836/0.775/
//! 0.801/0.832，λ=0.5 塌 -6.1pp；cross 双中分布零增益微负，vs 纸上
//! +9/40），λ 语义失真、扫描域内无均衡点；按 coordinator 裁定回
//! spec 公式两项同域。brief「λ=1 纯相关 = 原序」条款系起草瑕疵
//!（原序语义只存在于「融合分当 rel」的自设形态里），随返工废弃。
//!
//! 确定性：每轮选择对 MMR 分严格取大；平手按 id 升序（与向量路排名、
//! [`crate::vector::rrf_add_road`] 的确定性惯例同源）。

/// MMR 选择（纯函数）：对 `cands`（`(id, 融合分, 向量)`——融合分不
/// 参与打分，仅随接口携带；调用方按融合分降序传入，用于窗截取）选出
/// `k` 条，返回选中候选的**索引序**（按选出顺序）。`qvec` 为查询向量
/// （与候选向量同空间）：相关度项 `cos(qvec, v)` 与多样性项同 cosine
/// 域（spec 公式）。向量维度与 `qvec` 不符（或缺向量）的候选不参与
/// 选择（[`crate::vector::cosine`] 的长度守卫同口径），由调用方按
/// 原序补尾。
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
    // 不参与比较——vector::cosine 的长度守卫同口径）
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
    // 相关度 = cos(qvec, v_i)（spec 公式：与多样性项同 cosine 域，λ 与
    // 纸上标定同语义——T1 的「归一融合分当 rel」形态已返工，见模块
    // 文档返工记录）
    let rel = |i: usize| -> f32 { crate::vector::cosine(qvec, &cands[i].2) };
    let mut selected: Vec<usize> = Vec::with_capacity(k);
    let mut remaining = valid;
    while selected.len() < k && !remaining.is_empty() {
        // 每轮 argmax：λ·rel(i) − (1−λ)·max_{j∈S} cos(v_i, v_j)
        //（S 空 → 多样性项 0：首条纯 argmax cos 相关度，MMR 标准；fold
        // 初值 0.0 同时把负相似度钳为无惩罚——多样性项只罚不奖，全异簇
        // 时退化为纯相关度比较）。平手按 id 升序（确定性惯例）；NaN 由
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

    /// 首条选择纯 argmax cos 相关度（MMR 标准：S 空 → 多样性项 0）——
    /// 融合分与 cos 相关度**反向**构造（m3 分最高但向量离查询远），
    /// 证明 rel 取 cos(qvec, v) 而非融合分（T2 返工的口径锁）。
    #[test]
    fn first_pick_is_pure_cos_relevance_argmax() {
        let cands = vec![
            c("m3", 0.99, &[0.50, 0.50, 0.00]), // cos(q)≈0.707（融合分最高）
            c("m1", 0.50, &[0.99, 0.10, 0.00]), // cos(q)≈0.995（cos 最高）
            c("m2", 0.70, &[0.00, 0.99, 0.00]), // cos(q)≈0.100
        ];
        let sel = select(&cands, &[1.0, 0.0, 0.0], 1, 0.7);
        assert_eq!(
            sel,
            vec![1],
            "首条 = cos 相关度 argmax（m1），非融合分最高者（m3）"
        );
    }

    /// 多样性惩罚入窗：first（cos 最高，首轮选出）的近重复 dup
    /// （rel 0.692 > far 0.680，纯相关序应居前）被多样性惩罚压后，
    /// 让位给 rel 更低但与 first 夹角大的异簇 far（cos(first,far)≈0.72）。
    #[test]
    fn diversity_penalty_admits_dissimilar_candidate() {
        let cands = vec![
            c("first", 0.9, &[0.70, 0.71, 0.00]), // rel≈0.702
            c("dup", 0.8, &[0.69, 0.72, 0.01]),   // rel≈0.692，cos(first)≈0.9999
            c("far", 0.7, &[0.68, 0.34, 0.65]),   // rel≈0.680，cos(first)≈0.719
        ];
        let sel = select(&cands, &[1.0, 0.0, 0.0], 2, 0.5);
        assert_eq!(
            sel,
            vec![0, 2],
            "第二条取异簇 far（0.5·0.692−0.5·0.9999 < 0.5·0.680−0.5·0.719）"
        );
    }

    /// λ=1 = 纯语义相关序（cos 降序），与输入序/融合分序解耦——候选按
    /// 融合分降序传入（b→a→d）但 cos 序为 a→b→d，λ=1 按 cos 重排。
    /// （T1 起草条款「λ=1 退化原序」只成立于「融合分当 rel」的自设形态，
    /// T2 真读数定位量纲失配后按 spec 公式返工，条款废弃——coordinator
    /// 裁定，见模块文档返工记录。）
    #[test]
    fn lambda_one_is_pure_cos_relevance_order() {
        // 第 4 条 e（cos 最低）让 k=3 有真选择面（池 ≤ k 会走保输入序
        // 的退化分支——那是无选择面的口径，不是 λ=1 语义）
        let cands = vec![
            c("b", 0.9, &[0.50, 0.50, 0.00]), // cos(q)≈0.707
            c("a", 0.5, &[0.99, 0.10, 0.00]), // cos(q)≈0.995
            c("d", 0.3, &[0.20, 0.90, 0.00]), // cos(q)≈0.217
            c("e", 0.1, &[0.00, 0.99, 0.00]), // cos(q)≈0.100
        ];
        let top3 = select(&cands, &[1.0, 0.0, 0.0], 3, 1.0);
        assert_eq!(
            top3,
            vec![1, 0, 2],
            "λ=1 = cos 相关度降序（a→b→d），非输入序"
        );
        let head = select(&cands, &[1.0, 0.0, 0.0], 2, 1.0);
        assert_eq!(head, vec![1, 0], "λ=1 前 k 条 = cos 相关度前 k");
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

    /// 确定性：同向量（cos 同值）平手按 id 升序；重复调用结果逐位一致。
    #[test]
    fn deterministic_ties_break_by_id() {
        let cands = vec![c("zz", 0.9, &[1.0, 0.0]), c("aa", 0.9, &[1.0, 0.0])];
        let sel = select(&cands, &[1.0, 0.0], 1, 0.7);
        assert_eq!(sel, vec![1], "同分同向量 → id 升序（aa 先于 zz）");
        assert_eq!(select(&cands, &[1.0, 0.0], 1, 0.7), sel, "重复调用同结果");
    }

    /// 维度防御：向量维度与 qvec 不符的候选（维度漂移行）不参与选择，
    /// 即便分数最高——cosine 无定义（长度守卫口径），不进比较。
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
