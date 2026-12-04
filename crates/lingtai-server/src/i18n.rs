//! serve 侧 UI 文案（M97）：rust-i18n 承字典（locales/ui.yml 编译期嵌入，
//! 路径相对 crate 根即 CARGO_MANIFEST_DIR），本模块只做语言协商 + 薄封装。
//! per-request 语言 → 恒显式 locale 传参，不用全局 set_locale（并发请求
//! 互踩）。调用面只认 [`ui_t`]/[`ui_tf`]/[`header_lang`] 三个名字。

use lingtai_types::i18n::Lang;

rust_i18n::i18n!("locales", fallback = "zh");

/// UI 文案查译：miss → zh 回落（i18n! 的 fallback）→ 键本身（不 panic）。
pub(crate) fn ui_t(lang: Lang, key: &str) -> String {
    rust_i18n::t!(key, locale = lang.as_str()).to_string()
}

/// 带动态插值的查译：`%{name}` 占位、vars 手动替换。
/// （rust-i18n t! 具名参数需编译期字面量，动态 vars 在此收口；
/// 未提供的占位符保持字面原样。）
pub(crate) fn ui_tf(lang: Lang, key: &str, vars: &[(&str, &str)]) -> String {
    let mut s = ui_t(lang, key);
    for (k, v) in vars {
        s = s.replace(&format!("%{{{k}}}"), v);
    }
    s
}

/// 从请求头解析 Web 语言（cookie `lt-lang` 精确 → Accept-Language q
/// 协商 → 缺省 Zh；Task 5 REST 面复用）。
pub(crate) fn header_lang(headers: &axum::http::HeaderMap) -> Lang {
    let cookie = headers
        .get(axum::http::header::COOKIE)
        .and_then(|v| v.to_str().ok())
        .and_then(|c| {
            c.split(';').find_map(|p| {
                let p = p.trim();
                p.strip_prefix("lt-lang=").map(|v| v.to_string())
            })
        });
    let accept = headers
        .get(axum::http::header::ACCEPT_LANGUAGE)
        .and_then(|v| v.to_str().ok());
    lingtai_types::i18n::resolve_web_lang(cookie.as_deref(), accept)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 键集守卫：ui.yml 每键必有 zh/en 双字段（_version: 2 结构性防漏译）。
    #[test]
    fn ui_yml_keys_both_langs() {
        let src = std::fs::read_to_string("locales/ui.yml").expect("locales/ui.yml readable");
        let v: serde_yaml::Value = serde_yaml::from_str(&src).unwrap();
        let map = v.as_mapping().expect("顶层 mapping");
        let mut count = 0;
        for (k, val) in map {
            let key = k.as_str().unwrap_or_default();
            if key == "_version" {
                continue;
            }
            let m = val
                .as_mapping()
                .unwrap_or_else(|| panic!("{key} 值非 mapping"));
            assert!(m.contains_key("zh"), "{key} 缺 zh");
            assert!(m.contains_key("en"), "{key} 缺 en");
            count += 1;
        }
        assert!(count >= 14, "壳 title 14 条至少在列，实际 {count}");
    }

    /// miss 回落链：未知键不 panic、返回键本身（t! 无匹配的回落语义）。
    #[test]
    fn ui_t_fallback() {
        assert_eq!(ui_t(Lang::En, "no.such.key"), "no.such.key");
        assert_eq!(ui_t(Lang::Zh, "no.such.key"), "no.such.key");
    }

    /// zh/en 双语取值 + 插值替换（含未提供占位符保持字面）。
    #[test]
    fn ui_t_lookup_and_interpolate() {
        assert_eq!(ui_t(Lang::Zh, "shell.title.memories"), "记忆库 · 灵台");
        assert_eq!(ui_t(Lang::En, "shell.title.memories"), "Memories · LingTai");
        // en miss 的键存在 zh——fallback = "zh" 回落（本字典全键双语，
        // 防御面断言用 zh-only 场景不可构造，改验在册键两语都在场）
        assert_eq!(
            ui_tf(
                Lang::En,
                "graph.entity.list.meta",
                &[("scope", "personal:u1"), ("count", "3")]
            ),
            "Scope <code>personal:u1</code> · 3 entities (from the dream entity pass; click an entity to view its neighborhood and directed relations)."
        );
        // 未提供的占位符保持字面（不 panic 不吞）
        assert_eq!(
            ui_tf(Lang::Zh, "graph.entity.nbr.nodes_h2", &[]),
            "节点（%{hops} 跳）"
        );
    }

    /// 请求头解析链：cookie 精确优先 → Accept-Language → 缺省 zh。
    #[test]
    fn header_lang_chain() {
        let mk = |cookie: Option<&str>, al: Option<&str>| {
            let mut h = axum::http::HeaderMap::new();
            if let Some(c) = cookie {
                h.insert(axum::http::header::COOKIE, c.parse().unwrap());
            }
            if let Some(a) = al {
                h.insert(axum::http::header::ACCEPT_LANGUAGE, a.parse().unwrap());
            }
            header_lang(&h)
        };
        assert_eq!(mk(Some("other=1; lt-lang=en"), None), Lang::En);
        assert_eq!(mk(Some("lt-lang=zh"), Some("en-US,en;q=0.9")), Lang::Zh);
        assert_eq!(mk(None, Some("en-US,en;q=0.9")), Lang::En);
        assert_eq!(mk(None, None), Lang::Zh);
    }
}
