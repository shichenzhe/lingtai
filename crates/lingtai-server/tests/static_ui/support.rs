//! static_ui 的共享助手：引导令牌常量、响应体读取、静态树遍历、源码
//! 切片与注释抹除、登录导航扫描、i18n 字典键提取与全量源拼接。

use axum::body::Body;
use regex::Regex;
use std::sync::LazyLock;

pub(super) const BOOTSTRAP: &str = "tok-static-ui-bootstrap";
/// oneshot 响应体读全（entities_graph.rs 同款形态）。
pub(super) async fn body_string(resp: axum::http::Response<Body>) -> String {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8_lossy(&bytes).to_string()
}
/// 递归收集 `root` 下全部文件（测试进程 CWD = crate 根，相对路径）。
pub(super) fn tree_files(root: &str) -> Vec<std::path::PathBuf> {
    let mut files = Vec::new();
    let mut stack = vec![std::path::PathBuf::from(root)];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir)
            .unwrap_or_else(|e| panic!("{dir:?} 不可读: {e}"))
            .flatten()
        {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else {
                files.push(path);
            }
        }
    }
    files
}
/// 把 JS 源码里的注释换成等长的空白（换行保留）——源码守卫找字面之前先过这一道，注释里的字面不参与。按字节走的状态机，
/// 只认得出定界在哪（行注释、块注释、串、模板串〔含 `${}` 插值〕、正则字面量），不做解析；认不出正则起点就当除号、只剔注释不剔串内容——宁可多命中。
/// 会漏的口子来自正则的起点认错：紧跟在 ) 之后起头的正则（`if (x) /\//.test(s)` 这一类）里带着注释、串或模板串的起点时，其后的真代码可能被抹掉——抹掉只经行注释 / 块注释发生（到行尾，或到文件里下一个 */ 或末尾）；串与模板串的误入只跳过、本身不抹，前者至多到行尾，后者到下一个反引号或 `${` 或末尾。
pub(super) fn blank_js_comments(src: &str) -> String {
    const KEYWORDS: [&str; 14] = [
        "return",
        "typeof",
        "case",
        "in",
        "of",
        "instanceof",
        "new",
        "delete",
        "void",
        "do",
        "else",
        "yield",
        "await",
        "throw",
    ];
    #[derive(Clone, Copy, PartialEq)]
    enum St {
        Code,
        Line,
        Block,
        Str(u8),
        Tmpl,
        Regex,
    }
    let is_ident = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || c == b'$';
    let is_ws = |c: u8| matches!(c, b' ' | b'\t' | b'\r' | b'\n' | 0x0b | 0x0c);
    let b = src.as_bytes();
    let mut out = b.to_vec();
    let (mut i, mut prev, mut prev_at) = (0usize, 0u8, usize::MAX);
    let (mut st, mut depth, mut stack, mut in_class) =
        (St::Code, 0usize, Vec::<usize>::new(), false);
    while i < b.len() {
        let (c, nxt) = (b[i], if i + 1 < b.len() { b[i + 1] } else { 0 });
        // 进串 / 模板串 / 正则时不更新 prev（prev = 上一个非空白字节）；闭合后把定界符当作上一个词元
        match st {
            St::Code if c == b'/' && nxt == b'/' => {
                out[i] = b' ';
                out[i + 1] = b' ';
                st = St::Line;
                i += 2;
            }
            St::Code if c == b'/' && nxt == b'*' => {
                out[i] = b' ';
                out[i + 1] = b' ';
                st = St::Block;
                i += 2;
            }
            St::Code if c == b'/' => {
                // 正则字面量的起点：上一个非空白字节是开括号 / 运算符，或一个关键字（`return /re/`）
                let start = prev_at == usize::MAX
                    || b"(,=:[!&|?{};+-*%^~<>".contains(&prev)
                    || (is_ident(prev) && {
                        let mut k = prev_at;
                        while k > 0 && is_ident(b[k - 1]) {
                            k -= 1;
                        }
                        let word = &src[k..=prev_at];
                        KEYWORDS.contains(&word)
                    });
                if start {
                    st = St::Regex;
                    in_class = false;
                } else {
                    prev = c;
                    prev_at = i;
                }
                i += 1;
            }
            St::Code if c == b'"' || c == b'\'' || c == b'`' => {
                st = if c == b'`' { St::Tmpl } else { St::Str(c) };
                i += 1;
            }
            St::Code if c == b'{' => {
                depth += 1;
                prev = c;
                prev_at = i;
                i += 1;
            }
            St::Code if c == b'}' => {
                // 这个 } 关的是模板串插值的 {：减回深度、回到模板串（栈里记的是进插值时的深度）
                if stack.last() == Some(&depth) {
                    depth -= 1;
                    stack.pop();
                    st = St::Tmpl;
                } else {
                    depth = depth.saturating_sub(1);
                    prev = c;
                    prev_at = i;
                }
                i += 1;
            }
            St::Code => {
                if !is_ws(c) {
                    prev = c;
                    prev_at = i;
                }
                i += 1;
            }
            St::Line => {
                if c == b'\n' {
                    st = St::Code;
                } else {
                    out[i] = b' ';
                }
                i += 1;
            }
            St::Block => {
                if c == b'*' && nxt == b'/' {
                    out[i] = b' ';
                    out[i + 1] = b' ';
                    st = St::Code;
                    i += 2;
                } else {
                    if c != b'\n' {
                        out[i] = b' ';
                    }
                    i += 1;
                }
            }
            St::Str(q) => {
                if c == b'\\' {
                    i += 2;
                } else {
                    if c == q {
                        st = St::Code;
                        prev = c;
                        prev_at = i;
                    } else if c == b'\n' {
                        st = St::Code; // 没闭合的串（容错）：到行尾当它结束
                    }
                    i += 1;
                }
            }
            St::Tmpl => {
                if c == b'\\' {
                    i += 2;
                } else if c == b'$' && nxt == b'{' {
                    stack.push(depth + 1);
                    depth += 1;
                    st = St::Code;
                    prev = b'{';
                    prev_at = i;
                    i += 2;
                } else {
                    if c == b'`' {
                        st = St::Code;
                        prev = c;
                        prev_at = i;
                    }
                    i += 1;
                }
            }
            St::Regex => {
                if c == b'\\' {
                    i += 2;
                } else {
                    if c == b'[' {
                        in_class = true;
                    } else if c == b']' {
                        in_class = false;
                    } else if c == b'/' && !in_class {
                        st = St::Code;
                        prev = c;
                        prev_at = i;
                    } else if c == b'\n' {
                        st = St::Code; // 正则里不能有换行（容错）：当它结束
                    }
                    i += 1;
                }
            }
        }
    }
    String::from_utf8(out).expect("注释换成等长空白：字节值变了，编码不变")
}
/// 头尾两个字面取切片（含首尾）。切片取自剔注释的全文——等长空白、字节偏移与原文一致。
pub(super) fn body<'a>(src: &'a str, head: &str, tail: &str) -> &'a str {
    let i = src.find(head).unwrap_or_else(|| panic!("应有 {head}"));
    let s = &src[i..];
    let j = s
        .find(tail)
        .unwrap_or_else(|| panic!("{head} 之后应有 {tail}"));
    &s[..j + tail.len()]
}
/// 几段字面在切片里在位且依次、各恰一次：先判在位与次序（缺的那一枚红在它自己的文案上），再判恰一次——
/// 重复一行而次序不变的变异（多读一次、多置一次位）也红。
pub(super) fn ordered(slice: &str, markers: &[&str], why: &str) {
    let mut at = 0;
    for m in markers {
        let hit = slice[at..]
            .find(m)
            .unwrap_or_else(|| panic!("{why}：{m:?} 不在位或次序不对（字面标记：改写时同步这里）"));
        assert_eq!(
            slice.matches(m).count(),
            1,
            "{why}：{m:?} 应恰一次（字面标记：改写时同步这里）"
        );
        at += hit + m.len();
    }
}
/// 去登录页的导航在 `src` 里的字节偏移（先剔注释）：给 location（或它的 href / pathname）赋登录页地址、对 location 调 assign / replace。
/// 地址取 /login 或 /app/login（登录页壳的地址；/login 由服务端落到它），后面跟 ?、#、引号、$（模板串续接）或行尾。
pub(super) fn login_navigations(src: &str) -> Vec<usize> {
    static NAVIGATE: LazyLock<[Regex; 2]> = LazyLock::new(|| {
        let tail = r#"(?:/app)?/login(?:[?#"'\x60$]|$)"#;
        [
            Regex::new(&format!(
                r#"(?m)\blocation(?:\.(?:href|pathname))?\s*=\s*["'\x60]{tail}"#
            ))
            .unwrap(),
            Regex::new(&format!(
                r#"(?m)\blocation\s*\.\s*(?:assign|replace)\s*\(\s*["'\x60]{tail}"#
            ))
            .unwrap(),
        ]
    });
    let blanked = blank_js_comments(src);
    let mut at: Vec<usize> = NAVIGATE
        .iter()
        .flat_map(|re| re.find_iter(&blanked).map(|m| m.start()))
        .collect();
    at.sort_unstable();
    at
}
// i18n.js 字典键提取（zh/en 两测试共用）：排版约定为每键独占一行，按行
// 提取首个引号对即为键名（同行多键会逃过检测——i18n.js 头注释有约定）
pub(super) fn i18n_dict_keys(src: &str, table: &str) -> Vec<String> {
    let start = src
        .find(&format!("{table}: {{"))
        .unwrap_or_else(|| panic!("{table} 缺表"));
    let body = &src[start
        ..src[start..]
            .find("},\n")
            .map(|i| start + i)
            .unwrap_or(src.len())];
    let mut ks: Vec<String> = vec![];
    for line in body.lines() {
        if let Some(q1) = line.find('"')
            && let Some(q2) = line[q1 + 1..].find('"')
        {
            ks.push(line[q1 + 1..q1 + 1 + q2].to_string());
        }
    }
    ks.sort();
    ks
}
/// 去掉 `{占位符}` 段（占位符名不是文案）。
pub(super) fn strip_placeholders(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    let mut depth = 0usize;
    for c in v.chars() {
        match c {
            '{' => depth += 1,
            '}' if depth > 0 => depth -= 1,
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    out
}

/// static/js 下的 i18n 片段（i18n-*.js），按文件名序——入口 i18n.js 只做
/// 合并不放键，键集守卫逐片段提取。
pub(super) fn i18n_fragments() -> Vec<std::path::PathBuf> {
    let mut files: Vec<std::path::PathBuf> = std::fs::read_dir("static/js")
        .expect("static/js readable")
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with(".js") && n.starts_with("i18n-"))
        })
        .collect();
    files.sort();
    files
}

/// i18n 全量源（入口 i18n.js 在先、全部片段按文件名序在后）——只做
/// `contains` 类断言的守卫统一读这一份；按表提取键的守卫走 [`i18n_fragments`]
/// 逐片段（拼接后首个表的边界会指错片）。
pub(super) fn i18n_src() -> String {
    let mut src = std::fs::read_to_string("static/js/i18n.js").expect("i18n.js readable");
    for path in i18n_fragments() {
        src.push('\n');
        src.push_str(
            &std::fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("{} readable: {e}", path.display())),
        );
    }
    src
}
