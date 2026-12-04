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
    /// 小写归一后的精确匹配（"zh" / "en" / "ZH"；"zh-CN" 等区域变体走
    /// [`Lang::from_prefix`]）。
    pub fn from_norm(s: &str) -> Option<Lang> {
        match s.to_ascii_lowercase().as_str() {
            "zh" => Some(Lang::Zh),
            "en" => Some(Lang::En),
            _ => None,
        }
    }

    /// trim + 小写后的前缀归一（M97-R5 接线 spec §3.1「zh-* 区域变体映射
    /// 到 zh」）：`zh`/`ZH`/`zh-CN` → Zh，`en`/`en-US` → En，其余（含
    /// 空串）→ None——None 由调用方决定静默回落（缺省或继续走协商链），
    /// 不吞、不报错。
    pub fn from_prefix(s: &str) -> Option<Lang> {
        let n = s.trim().to_ascii_lowercase();
        if n.starts_with("zh") {
            Some(Lang::Zh)
        } else if n.starts_with("en") {
            Some(Lang::En)
        } else {
            None
        }
    }
}

/// Accept-Language q 值协商（RFC 7231）：只认 zh*/en* 条目，取权重最高者；
/// 解析不出 → fallback。无 `q=` 属性的裸条目记最高权重 1.0，`q=` 值非法
/// 亦回落 1.0；权重相同时先出现者胜（M97-R2 裁定）。
pub fn negotiate(accept: &str, fallback: Lang) -> Lang {
    let mut best: Option<(f32, Lang)> = None;
    for part in accept.split(',') {
        let mut seg = part.split(';');
        let tag = seg.next().unwrap_or("").trim();
        let lang = match Lang::from_prefix(tag) {
            Some(l) => l,
            None => continue, // 只认 zh*/en* 条目（* 与其他语言不参与）
        };
        let mut q = 1.0f32; // RFC 7231：无 q 属性的裸条目即 1.0（M97-R2）
        for attr in seg {
            let attr = attr.trim();
            if let Some(v) = attr.strip_prefix("q=") {
                q = v.trim().parse().unwrap_or(1.0);
            }
        }
        if best.is_none_or(|(bq, _)| q > bq) {
            best = Some((q, lang));
        }
    }
    best.map(|(_, l)| l).unwrap_or(fallback)
}

/// Web 入口解析链：cookie `lt-lang` 值（from_prefix 归一——`zh-CN` 等
/// 区域/大小写变体直接命中；未识别 cookie 不吞，继续走协商链）→
/// Accept-Language → 缺省 Zh。
pub fn resolve_web_lang(cookie_val: Option<&str>, accept: Option<&str>) -> Lang {
    if let Some(c) = cookie_val {
        if let Some(l) = Lang::from_prefix(c) {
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
    fn prefix_normalization() {
        assert_eq!(Lang::from_prefix("zh"), Some(Lang::Zh));
        assert_eq!(Lang::from_prefix("ZH"), Some(Lang::Zh));
        assert_eq!(Lang::from_prefix("zh-CN"), Some(Lang::Zh)); // M97-R5：区域变体归一命中
        assert_eq!(Lang::from_prefix(" en-US "), Some(Lang::En)); // trim + 大小写归一
        assert_eq!(Lang::from_prefix("fr"), None); // 未知 → None（回落由调用方定）
        assert_eq!(Lang::from_prefix(""), None);
    }

    #[test]
    fn negotiate_q_values() {
        assert_eq!(negotiate("zh-CN,zh;q=0.9,en;q=0.8", Lang::En), Lang::Zh);
        assert_eq!(negotiate("en;q=0.9,zh;q=0.8", Lang::En), Lang::En);
        assert_eq!(negotiate("zh", Lang::En), Lang::Zh);
        assert_eq!(negotiate("", Lang::En), Lang::En);
        assert_eq!(negotiate("en;q=0.9,zh", Lang::En), Lang::Zh); // 裸条目 1.0 胜显式 0.9（M97-R2）
        assert_eq!(negotiate("zh, en;q=0.5", Lang::En), Lang::Zh); // 裸条目高于显式 0.5
        assert_eq!(negotiate("zh-TW,en;q=0.8", Lang::En), Lang::Zh); // zh-TW 前缀命中 + 裸条目 1.0 胜 0.8（M97-R5）
        assert_eq!(negotiate("en-GB", Lang::Zh), Lang::En); // en-* 前缀命中（M97-R5）
        assert_eq!(negotiate("fr-FR,fr;q=0.9", Lang::En), Lang::En); // 无 zh*/en* 条目 → fallback（跳过不吞）
    }

    #[test]
    fn web_chain() {
        assert_eq!(resolve_web_lang(Some("en"), Some("zh")), Lang::En); // cookie 优先
        assert_eq!(resolve_web_lang(None, Some("en;q=0.9,zh")), Lang::Zh); // 裸条目 1.0 胜显式 q（M97-R2 笔误修正）
        assert_eq!(resolve_web_lang(None, None), Lang::Zh); // 缺省 zh
        assert_eq!(resolve_web_lang(Some("bogus"), None), Lang::Zh); // 未知 cookie 回落
        assert_eq!(resolve_web_lang(Some("zh-CN"), Some("en")), Lang::Zh); // cookie 区域变体归一命中（M97-R5）
        assert_eq!(resolve_web_lang(Some("fr"), Some("en")), Lang::En); // 未识别 cookie 不吞，走 Accept-Language（M97-R5）
    }
}
