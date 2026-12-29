//! i18n 字典守卫：zh / en 键集相等、无重复、无死键、无中英混排、
//! 无汉字间空格。

use super::support::{i18n_dict_keys, i18n_fragments, strip_placeholders};

#[test]
fn i18n_js_dict_keys_parity() {
    // M97 键集守卫：zh/en 两表键集合相等（防漏译/漂移）——逐片段提取比对
    // （入口 i18n.js 只合并不放键；拼接后提取只会命中首个片段的表）
    for path in i18n_fragments() {
        let src = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("{} readable: {e}", path.display()));
        let zh = i18n_dict_keys(&src, "zh");
        let en = i18n_dict_keys(&src, "en");
        assert!(!zh.is_empty(), "{}: zh 表非空", path.display());
        assert_eq!(zh, en, "{}: zh/en 键集不一致", path.display());
    }
}

/// 字典键唯一性守卫：zh / en 两表各自不得有重复键——JS 对象字面量后者
/// 覆盖前者，重复定义会让改前一处文案不生效，而排序后的键集守卫看不出
/// 重复；拆片后入口用 Object.assign 合并、跨片段重复同样静默覆盖，一并钉。
#[test]
fn i18n_js_dict_keys_unique() {
    for table in ["zh", "en"] {
        // 值 = 该键首次出现的片段；重复收集为 (键, 首次片段, 重复片段)
        let mut seen: std::collections::BTreeMap<String, String> = Default::default();
        let mut dups: Vec<(String, String, String)> = Vec::new();
        for path in i18n_fragments() {
            let src = std::fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("{} readable: {e}", path.display()));
            for key in i18n_dict_keys(&src, table) {
                if let Some(first) = seen.insert(key.clone(), path.display().to_string()) {
                    dups.push((key, first, path.display().to_string()));
                }
            }
        }
        assert!(
            dups.is_empty(),
            "{table} 表存在重复键（后者覆盖前者，片段内与跨片段都算）：{dups:?}"
        );
    }
}

#[test]
fn i18n_js_keys_bidirectional_guard() {
    // 双向键集守卫（复盘沉淀——M97 改造清单遗漏 / M108 四死键两次踩同向缺口）：
    // ① 缺键方向：JS t() 静态引用 ⊆ 字典键（引用不存在键 = 运行时裸串上屏）
    // ② 死键方向：字典键 − 消费面 = 空（删 UI 不遗留死键）
    // 消费面 = 静态 t("…") 引用 ∪ 动态模板前缀（t(`前缀${k}`) 形态须在
    // DYNAMIC_PREFIXES 显式登记）。扫描面 = static/js 递归（vendor/ 与字典
    // 文件——入口 i18n.js 与 i18n-*.js 片段——自身除外）。提取失败方向
    // 安全：非词边界/异形调用宁漏报不误报。
    const DYNAMIC_PREFIXES: [&str; 1] = ["stat.inval."];
    let dict: std::collections::BTreeSet<String> = i18n_fragments()
        .iter()
        .flat_map(|path| {
            let src =
                std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{path:?} readable: {e}"));
            i18n_dict_keys(&src, "zh")
        })
        .collect();
    assert!(!dict.is_empty(), "zh 表非空");

    let is_word = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'$';
    let mut refs: std::collections::BTreeSet<String> = Default::default();
    let mut stack = vec![std::path::PathBuf::from("static/js")];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir)
            .unwrap_or_else(|e| panic!("{dir:?} 不可读: {e}"))
            .flatten()
        {
            let path = entry.path();
            if path.is_dir() {
                if path.file_name().and_then(|n| n.to_str()) != Some("vendor") {
                    stack.push(path);
                }
                continue;
            }
            if path.extension().and_then(|e| e.to_str()) != Some("js")
                || path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n == "i18n.js" || n.starts_with("i18n-"))
            {
                continue;
            }
            let txt =
                std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path:?} 不可读: {e}"));
            let bytes = txt.as_bytes();
            let mut i = 0;
            while let Some(rel) = txt[i..].find("t(") {
                let at = i + rel;
                i = at + 2;
                // 词边界：sort(/insert( 等含 t( 子串的调用不算引用
                if at > 0 && is_word(bytes[at - 1]) {
                    continue;
                }
                match bytes.get(i) {
                    Some(b'"') => {
                        if let Some(end) = txt[i + 1..].find('"') {
                            refs.insert(txt[i + 1..i + 1 + end].to_string());
                        }
                    }
                    Some(b'`') => {
                        // 动态模板键：静态前缀必须已登记（防新增动态键绕过死键检测）
                        if let Some(end) = txt[i + 1..].find("${") {
                            let prefix = &txt[i + 1..i + 1 + end];
                            assert!(
                                DYNAMIC_PREFIXES.contains(&prefix),
                                "{path:?} 出现未登记的动态 i18n 键前缀 {prefix:?}——补进 DYNAMIC_PREFIXES"
                            );
                        }
                    }
                    _ => {} // 变量传参等异形调用：漏报安全（守卫口径宁漏不误）
                }
            }
        }
    }

    let missing: Vec<&String> = refs.difference(&dict).collect();
    assert!(
        missing.is_empty(),
        "JS 引用了字典不存在的 i18n 键（运行时裸串上屏）：{missing:?}"
    );
    let dead: Vec<&String> = dict
        .iter()
        .filter(|k| !refs.contains(*k) && !DYNAMIC_PREFIXES.iter().any(|p| k.starts_with(p)))
        .collect();
    assert!(dead.is_empty(), "字典死键（零消费面）应清理：{dead:?}");
}

#[test]
fn i18n_js_lang_toggle_button() {
    let common = std::fs::read_to_string("static/js/common.js").expect("common.js readable");
    assert!(common.contains("btn-lang"), "Header 语言切换按钮注入缺失");
    assert!(common.contains("setLang"), "切换动作接线缺失");
}

/// 按钮文案不手写汉字间空格：AntD 5.17 起不再给两字按钮自动插空格，
/// 文案自身也不该再手写（否则与标准弹框的「关闭 / 保存」等新文案两套写法）。
#[test]
fn zh_dict_has_no_spaced_cjk_labels() {
    for path in i18n_fragments() {
        let src = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("{} readable: {e}", path.display()));
        let start = src.find("zh: {").expect("zh 表");
        let zh = &src[start
            ..src[start..]
                .find("},\n")
                .map(|i| start + i)
                .expect("zh 表尾")];
        let cjk = |c: char| ('\u{4e00}'..='\u{9fff}').contains(&c);
        let spaced: Vec<&str> = zh
            .lines()
            .filter(|l| {
                let (_, v) = l.split_once(": \"").unwrap_or(("", ""));
                let cs: Vec<char> = v.chars().collect();
                cs.windows(3).any(|w| cjk(w[0]) && w[1] == ' ' && cjk(w[2]))
            })
            .collect();
        assert!(
            spaced.is_empty(),
            "{} 的 zh 文案含汉字间空格：{spaced:#?}",
            path.display()
        );
    }
}

/// 中英混排清账：zh 字典值去掉 `{占位符}` 后不得含拉丁字母——界面按语言
/// 只显示一种；没有通用译名的专有名词、配置键、命令与请求头字面量按键
/// 登记例外（每条附理由，死例外即红）。en 字典值不得含汉字。
#[test]
fn dict_does_not_mix_languages() {
    /// 允许中文值含拉丁字母的键与理由（新增须同样写明理由）。
    const ZH_LATIN_EXEMPT: &[(&str, &str)] = &[
        ("palette.hint", "键盘键名"),
        ("login.notice.intro", "配置键"),
        ("login.notice.api.h", "REST / MCP 专有名词"),
        ("login.notice.bearer", "请求头字面量"),
        ("login.notice.header", "请求头字面量"),
        ("prof.authoff", "配置键"),
        ("prof.noprofile", "配置键"),
        ("mem.empty.cta", "CLI / MCP 专有名词"),
        ("mem.empty.cmd", "命令示例"),
        ("mem.f.ttl", "RFC3339 格式名"),
        ("usr.ph.email", "邮箱示例"),
        ("team.ph.pcode", "示例代码"),
        ("wh.hint.extra", "示例通配值"),
        ("wh.err.url", "协议名"),
        ("set.err.url", "协议名"),
        ("set.nokey", "配置键"),
        ("set.key.config", "配置键"),
        ("set.opt.format.tei", "重排接口形态专有名词"),
        ("set.opt.format.cohere", "重排接口形态专有名词"),
        ("set.reembed.cmd", "命令示例"),
        ("rev.queue.kbd", "键盘键名"),
        ("exp.intro", "Markdown 专有名词"),
        ("exp.fmt.md", "Markdown 专有名词"),
        ("exp.fmt.zip", "ZIP / OKF 专有名词"),
        ("exp.fmt.zip.hint", "导出树路径字面量"),
    ];
    // 语言切换按钮显示目标语言的本名（zh 界面显示 EN、en 界面显示
    // 「中」）——两个方向都不算混排
    const LANG_TOGGLE: &str = "common.lang.toggle";

    // 表内条目：(键, 值)——每键独占一行（键集守卫同口径）；逐片段提取
    // （拼接后 "\n  zh: {" 只会命中首个片段的表）
    let entries = |table: &str| -> Vec<(String, String)> {
        let mut out = Vec::new();
        for path in i18n_fragments() {
            let src = std::fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("{} readable: {e}", path.display()));
            let start = src.find(&format!("\n  {table}: {{")).expect("字典表在场");
            let end = start + src[start..].find("\n  },").expect("表尾");
            out.extend(src[start..end].lines().filter_map(|l| {
                let l = l.trim();
                let rest = l.strip_prefix('"')?;
                let (k, v) = rest.split_once("\": \"")?;
                Some((
                    k.to_string(),
                    v.strip_suffix("\",").unwrap_or(v).to_string(),
                ))
            }));
        }
        out
    };

    let zh = entries("zh");
    let keys: Vec<&str> = zh.iter().map(|(k, _)| k.as_str()).collect();
    let stale: Vec<&str> = ZH_LATIN_EXEMPT
        .iter()
        .map(|(k, _)| *k)
        .filter(|k| !keys.contains(k))
        .collect();
    assert!(
        stale.is_empty(),
        "例外表里的键已不存在（清理死例外）：{stale:?}"
    );

    let mixed: Vec<(&str, &str)> = zh
        .iter()
        .filter(|(k, v)| {
            k != LANG_TOGGLE
                && !ZH_LATIN_EXEMPT.iter().any(|(x, _)| x == k)
                && strip_placeholders(v)
                    .chars()
                    .any(|c| c.is_ascii_alphabetic())
        })
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    assert!(
        mixed.is_empty(),
        "中文文案中英混排（改成纯中文；确无译名的专有名词登记例外）：{mixed:?}"
    );

    let cjk = entries("en")
        .into_iter()
        .filter(|(k, v)| {
            k != LANG_TOGGLE && v.chars().any(|c| ('\u{4E00}'..='\u{9fff}').contains(&c))
        })
        .map(|(k, _)| k)
        .collect::<Vec<_>>();
    assert!(cjk.is_empty(), "英文文案含汉字：{cjk:?}");
}
