//! 文本形状原语：字符边界截断两形态（重构批 14 归一单源——此前 6 处
//! crate 本地实现按语义族收敛，llm/ingest 两处因依赖红线维持本地镜像）。

/// 截断到前 `n` 个字符（`char_indices` 边界安全，不劈多字节；不足
/// `n` 整串原样）——无尾标记的裸截断形态。
pub fn truncate_chars(s: &str, n: usize) -> &str {
    match s.char_indices().nth(n) {
        Some((i, _)) => &s[..i],
        None => s,
    }
}

/// 展示面截断：超长时取前 `max` 字符并追加省略号 `…`（不超长原样、
/// 无标记）——与 [`truncate_chars`] 的差别仅在超长尾标记。
pub fn truncate_chars_ellipsis(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let cut: String = s.chars().take(max).collect();
        format!("{cut}…")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_chars_respects_char_boundaries() {
        assert_eq!(truncate_chars("字字字", 2), "字字");
        assert_eq!(truncate_chars("abc", 10), "abc");
        assert_eq!(truncate_chars("", 5), "");
    }

    #[test]
    fn truncate_chars_ellipsis_marks_only_overflow() {
        assert_eq!(truncate_chars_ellipsis("短标题", 12), "短标题");
        assert_eq!(truncate_chars_ellipsis("乙邻居超长标题", 4), "乙邻居超…");
        assert_eq!(truncate_chars_ellipsis("abcde", 5), "abcde");
        assert_eq!(truncate_chars_ellipsis("", 3), "");
    }
}
