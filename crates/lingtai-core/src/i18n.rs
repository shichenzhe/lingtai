//! 中英双语语言原语（M97）：Lang 归一解析 + Accept-Language q 值协商 +
//! `{name}` 占位符插值。纯函数零依赖，serve（Web UI）与 cli 共用。

/// 语言（线上形态统一小写字符串 "zh" | "en"）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lang {
    Zh,
    En,
}

impl Lang {
    pub fn as_str(self) -> &'static str {
        match self {
            Lang::Zh => "zh",
            Lang::En => "en",
        }
    }
    /// 小写归一后的精确匹配（"zh-CN" 等区域变体不在此列，走 [`parse_pref`]）。
    pub fn from_norm(s: &str) -> Option<Lang> {
        match s.to_ascii_lowercase().as_str() {
            "zh" => Some(Lang::Zh),
            "en" => Some(Lang::En),
            _ => None,
        }
    }
}

/// 用户偏好字符串解析：`zh`/`ZH`/`zh-CN`/`zh_CN` → Zh，`en` 同理；
/// 未知/空 → fallback（静默回落不报错）。
pub fn parse_pref(s: &str, fallback: Lang) -> Lang {
    let n = s.trim().to_ascii_lowercase();
    if n.starts_with("zh") {
        Lang::Zh
    } else if n.starts_with("en") {
        Lang::En
    } else {
        Lang::from_norm(&n).unwrap_or(fallback)
    }
}

/// Accept-Language q 值协商：只认 zh*/en* 条目，取权重最高者；解析不出 →
/// fallback。权重规则：显式 `q=` 生效；裸条目（无 `q=` 或值非法）记最低
/// 权重 0.0——显式 q= 条目恒优先于裸条目，权重相同时先出现者胜。
pub fn negotiate(accept: &str, fallback: Lang) -> Lang {
    let mut best: Option<(f32, Lang)> = None;
    for part in accept.split(',') {
        let mut seg = part.split(';');
        let tag = seg.next().unwrap_or("").trim();
        let lang = if tag.starts_with("zh") {
            Lang::Zh
        } else if tag.starts_with("en") {
            Lang::En
        } else {
            continue; // 只认 zh*/en* 条目（* 与其他语言不参与）
        };
        let mut q = 0.0f32; // 裸条目最低权重：显式 q= 恒优先（锚例 "en;q=0.9,zh" → En）
        for attr in seg {
            let attr = attr.trim();
            if let Some(v) = attr.strip_prefix("q=") {
                q = v.trim().parse().unwrap_or(0.0);
            }
        }
        if best.is_none_or(|(bq, _)| q > bq) {
            best = Some((q, lang));
        }
    }
    best.map(|(_, l)| l).unwrap_or(fallback)
}

/// Web 入口解析链：cookie `lt-lang` 值 → Accept-Language → 缺省 Zh。
pub fn resolve_web_lang(cookie_val: Option<&str>, accept: Option<&str>) -> Lang {
    if let Some(c) = cookie_val {
        if let Some(l) = Lang::from_norm(c) {
            return l;
        }
    }
    if let Some(a) = accept {
        return negotiate(a, Lang::Zh);
    }
    Lang::Zh
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pref_normalization() {
        assert_eq!(parse_pref("zh", Lang::En), Lang::Zh);
        assert_eq!(parse_pref("ZH", Lang::En), Lang::Zh);
        assert_eq!(parse_pref("zh-CN", Lang::En), Lang::Zh);
        assert_eq!(parse_pref("en-US", Lang::Zh), Lang::En);
        assert_eq!(parse_pref("fr", Lang::Zh), Lang::Zh); // 未知回落
        assert_eq!(parse_pref("", Lang::En), Lang::En);
    }

    #[test]
    fn negotiate_q_values() {
        assert_eq!(negotiate("zh-CN,zh;q=0.9,en;q=0.8", Lang::En), Lang::Zh);
        assert_eq!(negotiate("en;q=0.9,zh;q=0.8", Lang::En), Lang::En);
        assert_eq!(negotiate("zh", Lang::En), Lang::Zh);
        assert_eq!(negotiate("", Lang::En), Lang::En);
    }

    #[test]
    fn web_chain() {
        assert_eq!(resolve_web_lang(Some("en"), Some("zh")), Lang::En); // cookie 优先
        assert_eq!(resolve_web_lang(None, Some("en;q=0.9,zh")), Lang::En);
        assert_eq!(resolve_web_lang(None, None), Lang::Zh); // 缺省 zh
        assert_eq!(resolve_web_lang(Some("bogus"), None), Lang::Zh); // 未知 cookie 回落
    }
}
