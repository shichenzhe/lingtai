//! 静态前端基建冒烟（2026-12-01 试点）：/static/{*path} 泛型静态服务 +
//! /app/teams 试点入口。防穿越（`..`/空段/白名单外字符）→ 404；content-type
//! 按扩展名；磁盘直读（本测试只锁路由与安全面，不锁内容——内容免编译
//! 迭代是设计目标，逐字节断言反而钉死迭代）。

mod common;

use common::{DataDir, authed_test_app};

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use regex::Regex;
use std::sync::LazyLock;
use tower::ServiceExt;

const BOOTSTRAP: &str = "tok-static-ui-bootstrap";

/// oneshot 响应体读全（entities_graph.rs 同款形态）。
async fn body_string(resp: axum::http::Response<Body>) -> String {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8_lossy(&bytes).to_string()
}

/// 递归收集 `root` 下全部文件（测试进程 CWD = crate 根，相对路径）。
fn tree_files(root: &str) -> Vec<std::path::PathBuf> {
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
fn blank_js_comments(src: &str) -> String {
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
fn body<'a>(src: &'a str, head: &str, tail: &str) -> &'a str {
    let i = src.find(head).unwrap_or_else(|| panic!("应有 {head}"));
    let s = &src[i..];
    let j = s
        .find(tail)
        .unwrap_or_else(|| panic!("{head} 之后应有 {tail}"));
    &s[..j + tail.len()]
}

/// 几段字面在切片里在位且依次、各恰一次：先判在位与次序（缺的那一枚红在它自己的文案上），再判恰一次——
/// 重复一行而次序不变的变异（多读一次、多置一次位）也红。
fn ordered(slice: &str, markers: &[&str], why: &str) {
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
fn login_navigations(src: &str) -> Vec<usize> {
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

#[tokio::test]
async fn static_assets_routes_content_type_and_traversal_guard() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);

    // 根路径旧样式表只服务过服务端渲染的 OAuth 同意页——同意页迁入静态
    // 工作台后一并摘线：404，防复活
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/static/app.css")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND, "旧 app.css 应已摘线");

    // vendored 资产（体积最大的一件）：同样原样服务
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/static/js/vendor/cytoscape.min.js")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        body_string(resp).await,
        std::fs::read_to_string("static/js/vendor/cytoscape.min.js").unwrap(),
        "cytoscape 应原样服务"
    );

    // js / html：磁盘直读形态（源码树在场即 200 + 对应 content-type）
    for (path, ct) in [
        ("/static/js/api.js", "text/javascript; charset=utf-8"),
        ("/static/js/common.js", "text/javascript; charset=utf-8"),
        ("/static/js/teams.js", "text/javascript; charset=utf-8"),
        ("/static/js/memories.js", "text/javascript; charset=utf-8"),
        (
            "/static/js/transcripts.js",
            "text/javascript; charset=utf-8",
        ),
        ("/static/js/handoffs.js", "text/javascript; charset=utf-8"),
        ("/static/js/review.js", "text/javascript; charset=utf-8"),
        ("/static/js/users.js", "text/javascript; charset=utf-8"),
        ("/static/js/acl.js", "text/javascript; charset=utf-8"),
        ("/static/js/webhooks.js", "text/javascript; charset=utf-8"),
        ("/static/js/stats.js", "text/javascript; charset=utf-8"),
        ("/static/js/search.js", "text/javascript; charset=utf-8"),
        ("/static/js/audit.js", "text/javascript; charset=utf-8"),
        ("/static/js/system.js", "text/javascript; charset=utf-8"),
        ("/static/js/settings.js", "text/javascript; charset=utf-8"),
        (
            "/static/js/memory-detail.js",
            "text/javascript; charset=utf-8",
        ),
        (
            "/static/js/transcript-detail.js",
            "text/javascript; charset=utf-8",
        ),
        (
            "/static/js/handoff-detail.js",
            "text/javascript; charset=utf-8",
        ),
        ("/static/html/teams.html", "text/html; charset=utf-8"),
        ("/app/export", "text/html; charset=utf-8"),
        ("/app/oauth/consent", "text/html; charset=utf-8"),
        (
            "/static/js/oauth-consent.js",
            "text/javascript; charset=utf-8",
        ),
        ("/app/teams", "text/html; charset=utf-8"),
        ("/app/memories", "text/html; charset=utf-8"),
        ("/app/transcripts", "text/html; charset=utf-8"),
        ("/app/handoffs", "text/html; charset=utf-8"),
        ("/app/review", "text/html; charset=utf-8"),
        ("/app/users", "text/html; charset=utf-8"),
        ("/app/acl", "text/html; charset=utf-8"),
        ("/app/webhooks", "text/html; charset=utf-8"),
        ("/app/stats", "text/html; charset=utf-8"),
        ("/app/settings", "text/html; charset=utf-8"),
        ("/app/search", "text/html; charset=utf-8"),
        ("/app/audit", "text/html; charset=utf-8"),
        ("/app/system", "text/html; charset=utf-8"),
        ("/app/memories/detail", "text/html; charset=utf-8"),
        ("/app/transcripts/detail", "text/html; charset=utf-8"),
        ("/app/handoffs/detail", "text/html; charset=utf-8"),
    ] {
        let resp = app
            .clone()
            .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "{path}");
        assert_eq!(
            resp.headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok()),
            Some(ct),
            "{path}"
        );
    }

    // 防穿越：`..` 分量 / 白名单外字符（空格、反斜杠）→ 404（不出内容）
    for path in [
        "/static/../Cargo.toml",
        "/static/js/../../src/lib.rs",
        "/static/app%20.css",
        "/static/js/%5capi.js",
    ] {
        let req = Request::builder()
            .method("GET")
            .uri(path)
            .body(Body::empty())
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND, "{path}");
    }
}

// ---- M97 Task 4：壳页服务端 lang/title 替换（cookie lt-lang 精确优先 →
// Accept-Language q 协商 → 缺省 zh；zh 路径字节级零漂移） ----

#[tokio::test]
async fn app_page_lang_cookie_swap() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);

    // cookie lt-lang=en：lang 属性与 <title> 服务端替换
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/app/memories")
                .header("cookie", "lt-lang=en")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = body_string(resp).await;
    assert!(
        body.contains("<html lang=\"en\""),
        "lang 属性应随 cookie 切 en：{body}"
    );
    assert!(
        body.contains("Memories · LingTai"),
        "title 应服务端替换为英文：{body}"
    );
    assert!(!body.contains("记忆库 · 灵台"), "zh title 不应残留：{body}");

    // 无 cookie 缺省 zh：零漂移（lang=zh + 原 title 原样）
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/app/memories")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let body = body_string(resp).await;
    assert!(body.contains("<html lang=\"zh\""), "缺省应保持 zh：{body}");
    assert!(
        body.contains("记忆库 · 灵台"),
        "缺省 zh 的 title 应原样：{body}"
    );
}

#[tokio::test]
async fn app_page_accept_language_detect() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);

    // Accept-Language en-US,en;q=0.9 → q 协商检出 en
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/app/memories")
                .header("accept-language", "en-US,en;q=0.9")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(
        body_string(resp).await.contains("<html lang=\"en\""),
        "Accept-Language en 应检出 en"
    );

    // cookie 精确优先于 Accept-Language（lt-lang=zh 压过 en 头）
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/app/memories")
                .header("accept-language", "en-US,en;q=0.9")
                .header("cookie", "lt-lang=zh")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(
        body_string(resp).await.contains("<html lang=\"zh\""),
        "cookie 应精确优先于 Accept-Language"
    );
}

/// M97 Task 5：/app/login 静态表单文案服务端替换——cookie lt-lang=en 时
/// label/h1/按钮/brand/title 标记替换为英文；缺省 zh 路径**字节级零漂移**
/// （响应体 == 磁盘文件原样——swap 只在 lang != Zh 路径上做）。
#[tokio::test]
async fn login_page_lang_swap() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);

    // cookie lt-lang=en：表单文案服务端标记替换
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/app/login")
                .header("cookie", "lt-lang=en")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = body_string(resp).await;
    assert!(
        body.contains("Username"),
        "用户名 label 应服务端替换: {body}"
    );
    assert!(body.contains("Password"), "密码 label 应服务端替换: {body}");
    assert!(body.contains("Sign in"), "登录 h1/按钮应服务端替换: {body}");
    assert!(body.contains("LingTai"), "brand/title 应服务端替换: {body}");
    // zh 表单文案不残留（label/h1/按钮/brand/title）
    for zh in ["用户名", "密码", "登 录", "<h1>登录</h1>", "灵台"] {
        assert!(!body.contains(zh), "zh 文案 {zh:?} 不应残留: {body}");
    }

    // 缺省 zh：字节级零漂移（响应体 == 磁盘文件原样）
    let resp = app
        .oneshot(
            Request::builder()
                .uri("/app/login")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let body = body_string(resp).await;
    let disk = std::fs::read("static/html/login.html").expect("login.html readable");
    assert_eq!(
        body.as_bytes(),
        disk.as_slice(),
        "zh 路径应与磁盘文件逐字节一致（零漂移）"
    );
}

// i18n.js 字典键提取（zh/en 两测试共用）：排版约定为每键独占一行，按行
// 提取首个引号对即为键名（同行多键会逃过检测——i18n.js 头注释有约定）
fn i18n_dict_keys(src: &str, table: &str) -> Vec<String> {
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

#[test]
fn i18n_js_dict_keys_parity() {
    // M97 键集守卫：zh/en 两表键集合相等（防漏译/漂移）
    let src = std::fs::read_to_string("static/js/i18n.js").expect("i18n.js readable");
    let zh = i18n_dict_keys(&src, "zh");
    let en = i18n_dict_keys(&src, "en");
    assert!(!zh.is_empty(), "zh 表非空");
    assert_eq!(zh, en, "zh/en 键集不一致");
}

/// 字典键唯一性守卫：zh / en 两表各自不得有重复键——JS 对象字面量后者
/// 覆盖前者，重复定义会让改前一处文案不生效，而排序后的键集守卫看不出
/// 重复。
#[test]
fn i18n_js_dict_keys_unique() {
    let src = std::fs::read_to_string("static/js/i18n.js").expect("i18n.js readable");
    for table in ["zh", "en"] {
        let keys = i18n_dict_keys(&src, table);
        let dups: Vec<&String> = keys
            .windows(2)
            .filter(|w| w[0] == w[1])
            .map(|w| &w[0])
            .collect();
        assert!(
            dups.is_empty(),
            "{table} 表存在重复键（后者覆盖前者）：{dups:?}"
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
    // 文件自身除外）。提取失败方向安全：非词边界/异形调用宁漏报不误报。
    const DYNAMIC_PREFIXES: [&str; 1] = ["stat.inval."];
    let dict_src = std::fs::read_to_string("static/js/i18n.js").expect("i18n.js readable");
    let dict: std::collections::BTreeSet<String> =
        i18n_dict_keys(&dict_src, "zh").into_iter().collect();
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
                || path.file_name().and_then(|n| n.to_str()) == Some("i18n.js")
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
fn m107_review_loop_ui_markers() {
    // M107/R7-A+C 冒烟：审核闭环三件在磁盘源码在场（内容面不锁细节——
    // 只锁消费点存在，防静态文件被误删键后静默失能）
    let review = std::fs::read_to_string("static/js/review.js").expect("review.js readable");
    for marker in [
        "left_memory", // 后端冲突行内联快照键消费
        "right_memory",
        "conflict-compare", // 双栏对比卡类
        "data-qexp",        // 展开按钮
        "rev.queue.kbd",    // 键盘流提示（i18n 键在场即双语齐）
        "rev.queue.remain", // 剩余计数
    ] {
        assert!(review.contains(marker), "review.js 缺 M107 标记 {marker:?}");
    }
    let common = std::fs::read_to_string("static/js/common.js").expect("common.js readable");
    for marker in [
        "nav-badge-review", // R7-C badge 元素
        "conflict_open",    // stats 键消费
        "by_status",        // stats 键消费
        "visibilityState",  // 可见门轮询
    ] {
        assert!(common.contains(marker), "common.js 缺 R7-C 标记 {marker:?}");
    }
    let css = std::fs::read_to_string("static/css/app.css").expect("app.css readable");
    for marker in [".lt-badge", ".conflict-compare", ".kbd-selected"] {
        assert!(css.contains(marker), "app.css 缺 M107 类 {marker:?}");
    }
}

#[test]
fn i18n_js_lang_toggle_button() {
    let common = std::fs::read_to_string("static/js/common.js").expect("common.js readable");
    assert!(common.contains("btn-lang"), "Header 语言切换按钮注入缺失");
    assert!(common.contains("setLang"), "切换动作接线缺失");
}

#[test]
fn m108_provenance_links_ui_markers() {
    // M108/R7-B 冒烟：溯源互链三件在磁盘源码在场（内容面不锁细节——
    // 只锁消费点存在，防静态文件被误删键后静默失能）
    let mem =
        std::fs::read_to_string("static/js/memory-detail.js").expect("memory-detail.js readable");
    for marker in [
        "sourceLink",                  // 指针 → 落地页 helper
        "/app/transcripts/detail?id=", // lt:t: 族落地页
        "/app/memories/detail?id=",    // 已知记忆族落地页
    ] {
        assert!(
            mem.contains(marker),
            "memory-detail.js 缺 M108 标记 {marker:?}"
        );
    }
    let tr = std::fs::read_to_string("static/js/transcript-detail.js")
        .expect("transcript-detail.js readable");
    for marker in [
        "source=",      // ?source= 前缀反查（提炼产出卡）
        "tr.rel.title", // 产出卡标题（i18n 键在场即双语齐）
        "tr.rel.empty", // 空态
        "lt:t:",        // 会话指针前缀拼接
    ] {
        assert!(
            tr.contains(marker),
            "transcript-detail.js 缺 M108 标记 {marker:?}"
        );
    }
}

#[test]
fn m109_search_ux_ui_markers() {
    // M109/R7-D+E 冒烟：检索体验三件在磁盘源码在场（内容面不锁细节——
    // 只锁消费点存在，防静态文件被误删键后静默失能）
    let search = std::fs::read_to_string("static/js/search.js").expect("search.js readable");
    for marker in [
        "highlight",            // 命中词前端高亮 helper
        "<mark>",               // 高亮标签
        "loadUrl",              // R7-D URL 初始化
        "syncUrl",              // R7-D URL 同步
        "history.replaceState", // R7-D 铁则形态
        "data-pg",              // 翻页按钮
        "offset",               // 翻页窗参数
    ] {
        assert!(search.contains(marker), "search.js 缺 M109 标记 {marker:?}");
    }
    for name in ["static/js/memories.js", "static/js/transcripts.js"] {
        let src = std::fs::read_to_string(name).unwrap_or_else(|e| panic!("{name} readable: {e}"));
        for marker in ["loadUrl", "syncUrl", "history.replaceState"] {
            assert!(src.contains(marker), "{name} 缺 R7-D 标记 {marker:?}");
        }
    }
    let css = std::fs::read_to_string("static/css/app.css").expect("app.css readable");
    assert!(css.contains("mark"), "app.css 缺 M109 高亮样式");
}

#[test]
fn m110_entity_graph_ui_markers() {
    // M110/R7-F 冒烟：实体邻域图三件在磁盘源码在场（内容面不锁细节）
    let ent = std::fs::read_to_string("static/js/entities.js").expect("entities.js readable");
    for marker in [
        "wireGraph",        // 邻域子图初始化
        "ent-graph",        // 图容器 id
        "cose",             // 力导向布局（内置，零扩展）
        "window.cytoscape", // UMD 全局消费 + 缺席降级门
    ] {
        assert!(ent.contains(marker), "entities.js 缺 M110 标记 {marker:?}");
    }
    let html =
        std::fs::read_to_string("static/html/entities.html").expect("entities.html readable");
    assert!(
        html.contains("vendor/cytoscape.min.js"),
        "entities.html 缺 vendored cytoscape 引入"
    );
    let vendored = std::fs::read("static/js/vendor/cytoscape.min.js")
        .expect("vendored cytoscape.min.js readable");
    assert!(
        vendored.len() > 100_000,
        "vendored cytoscape 应为完整单文件"
    );
    let i18n = std::fs::read_to_string("static/js/i18n.js").expect("i18n.js readable");
    assert!(i18n.contains("ent.graph.title"), "i18n 缺 M110 图标题键");
}

#[test]
fn m111_version_diff_ui_markers() {
    // M111/R7-G 冒烟：版本 diff 五件在磁盘源码在场（内容面不锁细节）
    let detail =
        std::fs::read_to_string("static/js/memory-detail.js").expect("memory-detail.js readable");
    for marker in [
        "diffOps",        // 手写词级 LCS 核心
        "DIFF_TOKEN_CAP", // 词元数上限防护（超限退化整段替换）
        "diff-add",       // 增高亮
        "diff-del",       // 删高亮
        "data-diff",      // 版本行对比按钮
        "snapshot",       // 版本响应快照键消费
        "diffSummary",    // 回滚弹窗 diff 摘要
    ] {
        assert!(
            detail.contains(marker),
            "memory-detail.js 缺 M111 标记 {marker:?}"
        );
    }
    let css = std::fs::read_to_string("static/css/app.css").expect("app.css readable");
    for marker in [".diff-add", ".diff-del", ".diff-row"] {
        assert!(css.contains(marker), "app.css 缺 M111 diff 样式 {marker:?}");
    }
    let i18n = std::fs::read_to_string("static/js/i18n.js").expect("i18n.js readable");
    for key in [
        "mem.versions.diff",
        "mem.rb.summary",
        "mem.diff.none",
        "mem.diff.unavailable",
    ] {
        assert!(i18n.contains(key), "i18n 缺 M111 键 {key:?}");
    }
}

#[test]
fn m112_command_palette_ui_markers() {
    // M112/R7-H 冒烟：命令面板四件在磁盘源码在场（内容面不锁细节）
    let pal = std::fs::read_to_string("static/js/command-palette.js")
        .expect("command-palette.js readable");
    for marker in [
        "installPalette",     // 挂载入口（common.js init 消费）
        "metaKey",            // Cmd/Ctrl+K 双平台门（Mac）
        "ctrlKey",            // （Win/Linux）
        "SEARCH_DEBOUNCE_MS", // 300ms 防抖常量
        "/api/search",        // 记忆直达数据源
        "ArrowDown",          // ↑↓ 键盘流
        "ArrowUp",
        "showModal", // dialog 原生焦点托管（Esc 还原）
    ] {
        assert!(
            pal.contains(marker),
            "command-palette.js 缺 M112 标记 {marker:?}"
        );
    }
    let common = std::fs::read_to_string("static/js/common.js").expect("common.js readable");
    for marker in ["installPalette", "MENU"] {
        assert!(common.contains(marker), "common.js 缺 M112 标记 {marker:?}");
    }
    let css = std::fs::read_to_string("static/css/app.css").expect("app.css readable");
    for marker in [".lt-palette", ".lt-palette-row.active", ".lt-palette-hint"] {
        assert!(
            css.contains(marker),
            "app.css 缺 M112 palette 样式 {marker:?}"
        );
    }
    let i18n = std::fs::read_to_string("static/js/i18n.js").expect("i18n.js readable");
    for key in [
        "palette.placeholder",
        "palette.group.pages",
        "palette.group.memories",
        "palette.hint",
    ] {
        assert!(i18n.contains(key), "i18n 缺 M112 键 {key:?}");
    }
}

#[test]
fn m113_presentation_polish_ui_markers() {
    // M113/R7-I…K 冒烟：呈现打磨八件在磁盘源码在场（内容面不锁细节）
    let common = std::fs::read_to_string("static/js/common.js").expect("common.js readable");
    for marker in ["relTime", "relAt"] {
        assert!(common.contains(marker), "common.js 缺 M113 标记 {marker:?}");
    }
    let api_js = std::fs::read_to_string("static/js/api.js").expect("api.js readable");
    assert!(api_js.contains("apiMeta"), "api.js 缺 M113 apiMeta");
    let memories = std::fs::read_to_string("static/js/memories.js").expect("memories.js readable");
    for marker in [
        "api/scope-facets", // R7-I① scope 下拉单源
        "x-total-count",    // R7-I② 共 N 条
        "cycleSort",        // R7-I③ 表头排序循环
        "relAt",            // R7-I④ 相对时间
        "mem.empty.cta",    // R7-I⑤ 空态 CTA
    ] {
        assert!(
            memories.contains(marker),
            "memories.js 缺 M113 标记 {marker:?}"
        );
    }
    let transcripts =
        std::fs::read_to_string("static/js/transcripts.js").expect("transcripts.js readable");
    for marker in ["x-total-count", "relAt"] {
        assert!(
            transcripts.contains(marker),
            "transcripts.js 缺 M113 标记 {marker:?}"
        );
    }
    let search = std::fs::read_to_string("static/js/search.js").expect("search.js readable");
    assert!(
        search.contains("search.rewrite.hint"),
        "search.js 缺 R7-I⑤ 改写建议"
    );
    let stats = std::fs::read_to_string("static/js/stats.js").expect("stats.js readable");
    for marker in ["dailyChart", "lt-daily-bar", "stat.daily.title"] {
        assert!(
            stats.contains(marker),
            "stats.js 缺 R7-J 柱图标记 {marker:?}"
        );
    }
    let tr_detail = std::fs::read_to_string("static/js/transcript-detail.js")
        .expect("transcript-detail.js readable");
    for marker in [
        "parseSegments", // R7-K 分段解析
        "lt-seg",        // 分段气泡类
        "tr.view.raw",   // 原文兜底 toggle
        "tr.view.chat",  // 对话视图切回
    ] {
        assert!(
            tr_detail.contains(marker),
            "transcript-detail.js 缺 R7-K 标记 {marker:?}"
        );
    }
    let css = std::fs::read_to_string("static/css/app.css").expect("app.css readable");
    for marker in [
        "th.sortable",     // 排序表头
        ".lt-empty .cta",  // 空态 CTA
        ".lt-daily-bar",   // 柱图柱体
        ".lt-seg .bubble", // 分段气泡
    ] {
        assert!(css.contains(marker), "app.css 缺 M113 样式 {marker:?}");
    }
    let i18n = std::fs::read_to_string("static/js/i18n.js").expect("i18n.js readable");
    for key in [
        "common.rel.now", // R7-I④ 相对时间四键
        "common.rel.min",
        "common.rel.hour",
        "common.rel.day",
        "mem.total", // R7-I② 两页共 N 条
        "tr.total",
        "mem.h.created",       // 排序新增列
        "search.rewrite.hint", // R7-I⑤
        "stat.daily.added",    // R7-J 三组键
        "stat.daily.approved",
        "stat.daily.opened",
        "tr.seg.user", // R7-K 角色与视图键
        "tr.seg.agent",
    ] {
        assert!(i18n.contains(key), "i18n 缺 M113 键 {key:?}");
    }
}

#[test]
fn m114_compose_ui_markers() {
    // M114/R8-A 冒烟：新建记忆面在磁盘源码在场（内容面不锁细节）
    let memories = std::fs::read_to_string("static/js/memories.js").expect("memories.js readable");
    for marker in [
        "openCompose",   // 模态装配函数
        "modalForm",     // 声明式表单复用
        "btn-empty-new", // 空态 CTA 按钮
        "btn-new",       // 页头 actions 槽按钮
        "/api/memories", // 写入端点消费
    ] {
        assert!(
            memories.contains(marker),
            "memories.js 缺 M114 标记 {marker:?}"
        );
    }
    let common = std::fs::read_to_string("static/js/common.js").expect("common.js readable");
    assert!(
        common.contains("html_type"),
        "common.js 缺 M114 html_type 透传"
    );
    let i18n = std::fs::read_to_string("static/js/i18n.js").expect("i18n.js readable");
    for key in [
        "mem.new.btn",
        "mem.new.title",
        "mem.new.f.body",
        "mem.new.scope.default",
        "mem.new.err.body",
        "mem.new.err.time",
        "mem.new.done",
        "mem.new.done.extracted",
    ] {
        assert!(i18n.contains(key), "i18n 缺 M114 键 {key:?}");
    }
}

#[test]
fn m115_audit_ui_markers() {
    // M115/R8-C 冒烟：审计浏览页在磁盘源码在场（内容面不锁细节）
    let html = std::fs::read_to_string("static/html/audit.html").expect("audit.html readable");
    assert!(
        html.contains("/static/js/audit.js"),
        "audit.html 应引 audit.js"
    );
    let js = std::fs::read_to_string("static/js/audit.js").expect("audit.js readable");
    for marker in [
        "/api/audit", // 端点消费
        "kinds",      // 响应包络 kind 白名单（下拉单源）
        "lt-pre",     // payload 行内展开段
    ] {
        assert!(js.contains(marker), "audit.js 缺 M115 标记 {marker:?}");
    }
    // total 走响应包络（{events,total,kinds}），不走 X-Total-Count 头
    assert!(
        !js.contains("X-Total-Count") && !js.contains("x-total-count"),
        "audit.js 不该消费 X-Total-Count 头（total 在包络）"
    );
    let common = std::fs::read_to_string("static/js/common.js").expect("common.js readable");
    assert!(
        common.contains("/app/audit"),
        "common.js MENU 缺 /app/audit 行"
    );
    let i18n = std::fs::read_to_string("static/js/i18n.js").expect("i18n.js readable");
    for key in [
        "nav.audit",
        "audit.title",
        "audit.kind.all",
        "audit.kind.ph",
        "audit.actor.ph",
        "audit.since",
        "audit.until",
        "audit.query",
        "audit.reset",
        "audit.total",
        "audit.empty",
        "audit.expand",
        "audit.page.prev",
        "audit.page.next",
    ] {
        // 双侧存在：zh/en 字典各至少一次（成对性另由键集守卫锁定）
        assert!(
            i18n.matches(key).count() >= 2,
            "i18n 缺 M115 双侧键 {key:?}"
        );
    }
}

#[test]
fn m116_dream_runs_ui_markers() {
    // M116/R8-D 冒烟：stats 页近期 runs 段在磁盘源码在场（内容面不锁细节）
    let stats = std::fs::read_to_string("static/js/stats.js").expect("stats.js readable");
    for marker in [
        "/api/dream/runs",    // 两端点消费（列表 + 明细同前缀）
        "data-run",           // 行点击展开标记
        "lt-pre",             // 错误事件原文段
        "Promise.allSettled", // 与 stats 主 GET 的并行形态（失败不拖垮主面）
    ] {
        assert!(stats.contains(marker), "stats.js 缺 M116 标记 {marker:?}");
    }
    let i18n = std::fs::read_to_string("static/js/i18n.js").expect("i18n.js readable");
    for key in [
        "stat.runs.title",
        "stat.runs.empty",
        "stat.runs.run",
        "stat.runs.started",
        "stat.runs.passes",
        "stat.runs.errors",
        "stat.runs.kinddist",
        "stat.runs.errhead",
        "stat.runs.noerr",
        "stat.runs.gone",
    ] {
        // 双侧存在：zh/en 字典各至少一次（成对性另由键集守卫锁定）
        assert!(
            i18n.matches(key).count() >= 2,
            "i18n 缺 M116 双侧键 {key:?}"
        );
    }
}

#[test]
fn nav_menu_entries_and_role_trim_markers() {
    // 侧栏：导出入口指向静态页（Rust 版 /graph、/graph/entities、
    // /ui/export 已退役——不得残留死链；记忆图谱页连同入口一并退役）；
    // 管理组按 is_super 裁剪
    let common = std::fs::read_to_string("static/js/common.js").expect("common.js readable");
    for marker in [
        "/app/export",     // 导出入口（管理组，超管裁剪面）
        "trimMenuForRole", // 角色裁剪函数
        "is_super",        // profile 键消费
        "export:",         // ICONS 图标键（防漏加静默降级）
    ] {
        assert!(common.contains(marker), "common.js 缺侧栏标记 {marker:?}");
    }
    for legacy in [
        "/graph/entities",
        "/ui/export",
        "[\"/graph\"",
        "/app/graph", // 记忆图谱页已退役
        "graph:",     // 其图标键随入口删除
    ] {
        assert!(
            !common.contains(legacy),
            "common.js 残留已退役入口 {legacy:?}"
        );
    }
    let i18n = std::fs::read_to_string("static/js/i18n.js").expect("i18n.js readable");
    // 双侧存在：zh/en 字典各至少一次（成对性另由键集守卫锁定）
    assert!(
        i18n.matches("nav.export").count() >= 2,
        "i18n 缺双语键 nav.export"
    );
    for retired in ["nav.graph", "mem.graph.link", "\"gph."] {
        assert!(!i18n.contains(retired), "i18n 残留已退役键 {retired:?}");
    }
}

/// 记忆图谱页退役后的全树缺席断言：`static/` 与 `locales/` 下任何文件
/// 都不得再出现页面路径、侧栏键与详情页键前缀（`graph:` 是裸子串，
/// 实体图谱的 `ent.graph.*` 等键合法含它——只许在 common.js 上单查）。
#[test]
fn retired_memory_graph_absent_from_static_tree_and_locales() {
    let mut files = tree_files("static");
    files.extend(tree_files("locales"));
    assert!(files.len() >= 40, "静态资产数异常：{}", files.len());
    for path in &files {
        let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{path:?} 不可读: {e}"));
        for needle in ["/app/graph", "nav.graph", "mem.graph.link", "\"gph."] {
            assert!(
                !text.contains(needle),
                "{path:?} 残留已退役的记忆图谱标记 {needle:?}"
            );
        }
    }
}

/// 导出页的静态移植面：壳页引自己的模块，模块消费导出数据面端点，文案键
/// 双语在场。
#[test]
fn export_page_wired() {
    let read = |p: &str| std::fs::read_to_string(p).unwrap_or_else(|e| panic!("{p} readable: {e}"));
    let export_html = read("static/html/export.html");
    assert!(
        export_html.contains("/static/js/export.js"),
        "export.html 应引 export.js"
    );
    let export_js = read("static/js/export.js");
    for marker in ["/api/export?", "with_transcripts", "max_chars"] {
        assert!(export_js.contains(marker), "export.js 缺标记 {marker:?}");
    }
    let i18n = read("static/js/i18n.js");
    for key in ["exp.title", "exp.t0"] {
        assert!(i18n.matches(key).count() >= 2, "i18n 缺双语键 {key:?}");
    }
}

/// cytoscape 前端库的唯一消费方是实体页：壳页引 vendored 文件、模块在
/// 关系非空时渲染图区；全树其余壳页与模块不得再引它（多引即多发一份
/// 最大的静态资产）。
#[test]
fn entity_page_owns_vendored_cytoscape() {
    let html =
        std::fs::read_to_string("static/html/entities.html").expect("entities.html readable");
    assert!(
        html.contains("vendor/cytoscape.min.js"),
        "entities.html 应引 vendored cytoscape"
    );
    let js = std::fs::read_to_string("static/js/entities.js").expect("entities.js readable");
    assert!(
        js.contains("ent-graph"),
        "entities.js 应有图区容器 ent-graph"
    );
    // 唯一消费方：壳页引库、模块调库各只许实体页（vendor/ 自身除外）
    let entity_page = [
        std::path::Path::new("static/html/entities.html"),
        std::path::Path::new("static/js/entities.js"),
    ];
    let mut others = Vec::new();
    for path in tree_files("static") {
        let (Some(ext), false) = (
            path.extension().and_then(|e| e.to_str()),
            path.components().any(|c| c.as_os_str() == "vendor"),
        ) else {
            continue;
        };
        let src = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path:?} 不可读: {e}"));
        let uses = match ext {
            "html" => src.contains("vendor/cytoscape.min.js"),
            "js" => src.contains("window.cytoscape") || src.contains("cytoscape("),
            _ => false,
        };
        if uses && !entity_page.contains(&path.as_path()) {
            others.push(path.display().to_string());
        }
    }
    assert!(
        others.is_empty(),
        "cytoscape 的消费方应只有实体页：{others:?}"
    );
}

/// 个人设置页的无档案形态：bootstrap 超管（配置身份，无 users 行）打开
/// `/app/profile` 须停在原页看说明、不出编辑表单，说明文案键双语在场
/// （行为面由 scripts/ui-verify 页面套件锁）。
#[test]
fn profile_page_handles_rowless_identity() {
    let profile = std::fs::read_to_string("static/js/profile.js").expect("profile.js readable");
    for marker in ["has_profile", "profile-noprofile", "prof.noprofile"] {
        assert!(profile.contains(marker), "profile.js 缺标记 {marker:?}");
    }
    let i18n = std::fs::read_to_string("static/js/i18n.js").expect("i18n.js readable");
    assert!(
        i18n.matches("prof.noprofile").count() >= 2,
        "i18n 缺双语键 prof.noprofile"
    );
}

/// 鉴权关闭形态（无登录身份，`/api/me/*` 恒 401）的个人设置面：工作台摘掉
/// 「个人设置」入口；直开 `/app/profile` 显示说明，而不是被 401 分流踢去
/// `/login`（该形态下是 404）。文案键双语在场（行为面由页面套件锁）。
#[test]
fn profile_page_handles_auth_off_state() {
    let read = |p: &str| std::fs::read_to_string(p).unwrap_or_else(|e| panic!("{p} readable: {e}"));
    let common = read("static/js/common.js");
    for marker in ["hideProfileEntry", "selfFace"] {
        assert!(common.contains(marker), "common.js 缺标记 {marker:?}");
    }
    let profile = read("static/js/profile.js");
    for marker in ["selfFace", "prof.authoff"] {
        assert!(profile.contains(marker), "profile.js 缺标记 {marker:?}");
    }
    let i18n = read("static/js/i18n.js");
    assert!(
        i18n.matches("prof.authoff").count() >= 2,
        "i18n 缺双语键 prof.authoff"
    );
}

/// 导出表单关掉浏览器原生校验（novalidate）：越界值的提示走页内横幅
/// （i18n 双语 `exp.max.invalid`），不落跟随浏览器 UI 语言的系统气泡。
#[test]
fn export_form_validation_is_page_owned() {
    let export_js = std::fs::read_to_string("static/js/export.js").expect("export.js readable");
    let form = export_js
        .split("<form ")
        .nth(1)
        .and_then(|s| s.split(">").next())
        .unwrap_or_default();
    assert!(
        form.contains("novalidate"),
        "导出表单应声明 novalidate：{form}"
    );
    assert!(
        export_js.contains("exp.max.invalid"),
        "页内校验文案键应在场"
    );
}

/// 前端模块导入/导出一致性守卫：`static/js/*.js` 每条具名导入都须被目标
/// 模块导出——ES 模块链接期对缺失的具名导出整模块报错，页面停在骨架态
/// （源码标记断言抓不到这一类；import 行须保持单行，否则本守卫解析不到）。
#[test]
fn js_named_imports_resolve() {
    use std::collections::BTreeMap;
    let mut sources = BTreeMap::new();
    for entry in std::fs::read_dir("static/js")
        .expect("static/js readable")
        .flatten()
    {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) == Some("js") {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            sources.insert(name, std::fs::read_to_string(&path).expect("js readable"));
        }
    }
    assert!(sources.len() >= 20, "前端模块数异常：{}", sources.len());
    // 行首标识符（按非标识符字符切第一段）
    fn ident(s: &str) -> &str {
        s.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '$'))
            .next()
            .unwrap_or("")
    }
    let exports_of = |src: &str| -> Vec<String> {
        let mut names = Vec::new();
        for line in src.lines().map(str::trim_start) {
            let Some(rest) = line.strip_prefix("export ") else {
                continue;
            };
            let rest = rest.strip_prefix("async ").unwrap_or(rest);
            for kw in ["function ", "const ", "let ", "class "] {
                if let Some(r) = rest.strip_prefix(kw) {
                    names.push(ident(r).to_string());
                }
            }
            if let Some(list) = rest.strip_prefix('{').and_then(|l| l.split('}').next()) {
                names.extend(list.split(',').filter_map(|i| {
                    i.trim()
                        .rsplit(" as ")
                        .next()
                        .filter(|n| !n.is_empty())
                        .map(str::to_string)
                }));
            }
        }
        names
    };
    let exports: BTreeMap<&str, Vec<String>> = sources
        .iter()
        .map(|(n, s)| (n.as_str(), exports_of(s)))
        .collect();
    let mut missing = Vec::new();
    for (file, src) in &sources {
        for line in src
            .lines()
            .map(str::trim_start)
            .filter(|l| l.starts_with("import "))
        {
            let Some((names, from)) = line
                .strip_prefix("import ")
                .and_then(|rest| rest.rsplit_once(" from "))
            else {
                panic!("{file} 的 import 须单行书写：{line}");
            };
            let target = from
                .trim()
                .trim_end_matches(';')
                .trim_matches(|c| c == '"' || c == '\'');
            let Some(list) = names.strip_prefix('{').and_then(|n| n.split('}').next()) else {
                panic!("{file} 出现非具名导入（default/星号），本守卫须扩展：{line}");
            };
            let target_file = target.rsplit('/').next().unwrap_or_default();
            let Some(exported) = exports.get(target_file) else {
                panic!("{file} 导入的模块 {target:?} 不在 static/js 下");
            };
            for name in list
                .split(',')
                .map(|i| i.trim().split(" as ").next().unwrap_or("").trim())
                .filter(|n| !n.is_empty())
            {
                if !exported.contains(&name.to_string()) {
                    missing.push(format!("{file}: {name} ← {target}"));
                }
            }
        }
    }
    assert!(
        missing.is_empty(),
        "具名导入未被目标模块导出（页面会整模块挂掉）：{missing:#?}"
    );
}

/// 登录提示模式（未配 LDAP 时 /login 303 的落点）：壳页带提示容器，
/// login.js 按 `?notice=token` 切提示态并收起表单；提示文案双语键在场。
#[tokio::test]
async fn login_notice_mode_wired() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let resp = app
        .oneshot(
            Request::builder()
                .uri("/app/login")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = body_string(resp).await;
    assert!(
        body.contains("id=\"notice\""),
        "登录壳页应带提示容器：{body}"
    );

    let js = std::fs::read_to_string("static/js/login.js").expect("login.js readable");
    for marker in ["notice", "login.notice.intro"] {
        assert!(js.contains(marker), "login.js 缺提示模式标记 {marker:?}");
    }
    let i18n = std::fs::read_to_string("static/js/i18n.js").expect("i18n.js readable");
    for key in [
        "login.notice.intro",
        "login.notice.browser.p",
        "login.notice.api.p",
    ] {
        assert!(i18n.matches(key).count() >= 2, "i18n 缺双语键 {key:?}");
    }
}

/// 侧栏恒为深色底：分组标题须取 sider 专用变量——`--ant-text-4` 在浅色
/// 主题下是「白底上的浅灰」，落到深色 sider 上不可见。
#[test]
fn sider_group_label_uses_sider_palette() {
    let css = std::fs::read_to_string("static/css/app.css").expect("app.css readable");
    let rule = css
        .split(".lt-menu .lt-menu-group {")
        .nth(1)
        .and_then(|s| s.split('}').next())
        .unwrap_or_default();
    assert!(
        rule.contains("--ant-sider-text"),
        "分组标题应取 --ant-sider-text：{rule}"
    );
    assert!(
        !rule.contains("--ant-text-4"),
        "分组标题不得取 --ant-text-4（浅色主题下不可见）：{rule}"
    );
}

#[test]
fn m118_system_ui_markers() {
    // M118/R8-F 冒烟：系统观测页 + stats 四段在磁盘源码在场（内容面不锁细节）
    let html = std::fs::read_to_string("static/html/system.html").expect("system.html readable");
    assert!(
        html.contains("/static/js/system.js"),
        "system.html 应引 system.js"
    );
    let js = std::fs::read_to_string("static/js/system.js").expect("system.js readable");
    for marker in [
        "/api/system/config", // 能力开关卡端点
        "/api/system/backup", // 备份快照卡端点
        "lt-empty",           // 快照空态
    ] {
        assert!(js.contains(marker), "system.js 缺 M118 标记 {marker:?}");
    }
    let common = std::fs::read_to_string("static/js/common.js").expect("common.js readable");
    // MENU 行 + 管理组前缀单源（ADMIN_PATH_PREFIXES：角色裁剪与组标注
    // 守卫共用一份清单，不再各写一遍）
    assert!(
        common.contains("ADMIN_PATH_PREFIXES"),
        "common.js 管理组前缀应单源声明"
    );
    assert!(
        common.matches("/app/system").count() >= 2,
        "common.js /app/system 应 ≥2 处（MENU 行 + 管理组前缀）"
    );
    let stats = std::fs::read_to_string("static/js/stats.js").expect("stats.js readable");
    for marker in [
        "auto_review", // 运行面观测四段键一
        "llm_usage",   // 运行面观测四段键四
    ] {
        assert!(stats.contains(marker), "stats.js 缺 M118 标记 {marker:?}");
    }
    let i18n = std::fs::read_to_string("static/js/i18n.js").expect("i18n.js readable");
    for key in ["nav.system", "system.title"] {
        // 双侧存在：zh/en 字典各至少一次（成对性另由键集守卫锁定）
        assert!(
            i18n.matches(key).count() >= 2,
            "i18n 缺 M118 双侧键 {key:?}"
        );
    }
}

/// OAuth 同意页（静态工作台）：壳页引页面模块并带无脚本提示；页面模块
/// 向 `/api/oauth/consent` 取展示信息（服务端重跑 authorize 校验序——
/// 参数失效即出错不出表单），决定经表单 POST `/oauth/authorize` 提交。
/// 隐藏域只回传白名单键；client 名经开放注册面可被任意第三方写入、
/// resource 由发起方自填，都是不可信文案——模块不得使用 innerHTML。
#[tokio::test]
async fn oauth_consent_page_wired() {
    let html =
        std::fs::read_to_string("static/html/oauth/consent.html").expect("consent.html readable");
    assert!(
        html.contains("/static/js/oauth-consent.js"),
        "同意页壳页应引页面模块"
    );
    assert!(
        html.contains("<noscript>"),
        "同意页依赖 JS——壳页须带无脚本提示"
    );

    let js =
        std::fs::read_to_string("static/js/oauth-consent.js").expect("oauth-consent.js readable");
    for marker in ["/api/oauth/consent", "/oauth/authorize"] {
        assert!(
            js.contains(marker),
            "oauth-consent.js 缺接线标记 {marker:?}"
        );
    }
    assert!(
        !js.contains("innerHTML"),
        "oauth-consent.js 不得使用 innerHTML（client 名与 resource 是不可信文案）"
    );
    // 隐藏域键集 = authorize 回传面全量（漏一键 = POST 重跑校验必 400）
    let list = js
        .split("const PARAM_KEYS = [")
        .nth(1)
        .and_then(|s| s.split("];").next())
        .unwrap_or_else(|| panic!("oauth-consent.js 应有 PARAM_KEYS 白名单：{js}"));
    for key in [
        "client_id",
        "redirect_uri",
        "response_type",
        "code_challenge",
        "code_challenge_method",
        "state",
        "resource",
    ] {
        assert!(
            list.contains(&format!("\"{key}\"")),
            "隐藏域白名单缺 {key:?}"
        );
    }
    assert!(
        !list.contains("\"decision\""),
        "decision 只由提交按钮携带，不在隐藏域白名单"
    );

    // 壳页 en 换译：title 入 ui.yml（漏行 = en 下标题不换译）
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);
    for (lang, title) in [("zh", "授权 · 灵台"), ("en", "Authorize · LingTai")] {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/app/oauth/consent")
                    .header("cookie", format!("lt-lang={lang}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = body_string(resp).await;
        assert!(
            body.contains(&format!("<title>{title}</title>")),
            "{lang} 下同意页 title 应为 {title:?}：{body}"
        );
    }

    // 页面文案双语键在场（成对性另由键集守卫锁定）
    let i18n = std::fs::read_to_string("static/js/i18n.js").expect("i18n.js readable");
    for key in [
        "oac.title",
        "oac.request.before",
        "oac.request.middle",
        "oac.request.after",
        "oac.scope",
        "oac.super.warn",
        "oac.approve",
        "oac.deny",
        "oac.err.invalid",
    ] {
        assert!(i18n.matches(key).count() >= 2, "i18n 缺双语键 {key:?}");
    }
}

/// 标准弹框壳：表单 / 确认 / 密钥三类模态共用一套形态（标题左上 +
/// 关闭按钮右上 + 底栏右对齐），不各写各的头部图标；确认框每次打开须
/// 重置 `returnValue`——否则上一次「确定」之后重开按 Esc 关闭会被判成
/// 确认（危险操作被 Esc 误触）。行为面由页面套件锁，这里只锁消费点在场。
#[test]
fn modal_shell_is_shared_and_resets_return_value() {
    let read = |p: &str| std::fs::read_to_string(p).unwrap_or_else(|e| panic!("{p} readable: {e}"));
    let common = read("static/js/common.js");
    for marker in [
        "modalShell",     // 三类模态共用的壳
        "lt-modal-close", // 右上关闭按钮
        "lt-modal-title", // 标题位
        "setFieldError",  // 字段级行内校验
    ] {
        assert!(
            common.contains(marker),
            "common.js 缺标准弹框标记 {marker:?}"
        );
    }
    for gone in ["icon = \"✎\"", "type: \"checks\""] {
        assert!(
            !common.contains(gone),
            "common.js 残留旧弹框形态 {gone:?}（标题图标 / 旧多选组）"
        );
    }
    // 三处模态（确认 / 密钥 / 表单）都经 openModal 打开：重置与 showModal 同体
    let opener = common
        .split("function openModal(")
        .nth(1)
        .and_then(|s| s.split("\n}").next())
        .unwrap_or_default();
    assert!(
        opener.contains("returnValue = \"\"") && opener.contains("showModal()"),
        "openModal 应先重置 returnValue 再 showModal：{opener}"
    );
    // 定义本身也匹配 "openModal(dlg"——扣除后才是调用点数（少一处即红）
    let callers = common.matches("openModal(dlg").count() - 1;
    assert!(
        callers >= 3,
        "确认 / 密钥 / 表单三处模态都应经 openModal 打开：{callers} 处"
    );
    let css = read("static/css/app.css");
    for marker in [".lt-modal-close", ".lt-modal-form", ".lt-field-error"] {
        assert!(css.contains(marker), "app.css 缺标准弹框样式 {marker:?}");
    }
    assert!(
        css.contains("width: min(520px") && css.contains("width: min(416px"),
        "弹框宽度应取 AntD 缺省：表单 520px、确认框 416px"
    );
    // 按钮文案不带汉字间空格（AntD 5.17 起不再自动插空格，文案自身也不再手写）
    let i18n = read("static/js/i18n.js");
    for key in [
        "common.close",
        "common.ok",
        "common.save",
        "common.cancel",
        "common.form.required",
        "common.form.select",
        "common.form.taken",
    ] {
        assert!(i18n.matches(key).count() >= 2, "i18n 缺双语键 {key:?}");
    }
    for spaced in ["\"确 定\"", "\"保 存\"", "\"取 消\""] {
        assert!(
            !i18n.contains(spaced),
            "按钮文案不应手写汉字间空格：{spaced}"
        );
    }
}

/// 按钮文案不手写汉字间空格：AntD 5.17 起不再给两字按钮自动插空格，
/// 文案自身也不该再手写（否则与标准弹框的「关闭 / 保存」等新文案两套写法）。
#[test]
fn zh_dict_has_no_spaced_cjk_labels() {
    let src = std::fs::read_to_string("static/js/i18n.js").expect("i18n.js readable");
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
    assert!(spaced.is_empty(), "zh 文案含汉字间空格：{spaced:#?}");
}

/// 范围友好显示：凡展示范围的位置（下拉 / 表格列 / 详情 / 检索命中 / 建议
/// 清单）统一经 scope.js 出人读标签，线值只进悬停提示与详情 code 位；用户名
/// 同理（所有者 / 收发人列）；底账清单的每一行都是进详情的链接（超管可读
/// 他人底账，行权判在服务端）。
#[test]
fn scope_values_render_through_scope_module() {
    let read = |p: &str| std::fs::read_to_string(p).unwrap_or_else(|e| panic!("{p} readable: {e}"));
    for (file, markers) in [
        (
            "static/js/scope.js",
            &[
                "scopeLabel",
                "scopeHtml",
                "scopeDatalistHtml",
                "/api/scope-facets",
                "rememberUsers",
            ][..],
        ),
        ("static/js/memories.js", &["scopeHtml", "scopeOptions"][..]),
        // 同事姓名是姓名表的第四来源——非超管也取得到；标记锁定调用
        // 形态（裸路径串会被注释里的同名提及骗过——变异核验发现）
        ("static/js/common.js", &[r#"api("/api/me/peers")"#][..]),
        (
            "static/js/search.js",
            &["scopeHtml", "list=\"scope-options\""][..],
        ),
        ("static/js/memory-detail.js", &["scopeHtml"][..]),
        ("static/js/review.js", &["scopeHtml"][..]),
        ("static/js/entities.js", &["list=\"scope-options\""][..]),
        ("static/js/acl.js", &["scopeHtml"][..]),
        ("static/js/stats.js", &["scopeLabel"][..]),
        ("static/js/system.js", &["scopeHtml"][..]),
        // 所有者 / 收发人同理：经 scope.js 的 userHtml 出姓名——锁调用点而不
        // 只是引入行（只留引入、单元格改回直出一样是回退）
        (
            "static/js/transcripts.js",
            &[
                "userHtml(r.owner)",
                "people",
                "class=\"rowlink\" data-x=\"${esc(r.id)}\"",
            ][..],
        ),
        (
            "static/js/transcript-detail.js",
            // 指针径必须带 owner（缺它服务端答 400）：优先取链接带来的
            // owner（记忆详情页的溯源链接带范围所有者），否则回落本人
            &[
                "userHtml(d.owner)",
                "people",
                "get(\"owner\")",
                "?owner=${encodeURIComponent(me)}",
            ][..],
        ),
        // 记忆详情页的溯源链接把范围所有者带过去
        (
            "static/js/memory-detail.js",
            &["&owner=${encodeURIComponent(owner)}"][..],
        ),
        (
            "static/js/handoffs.js",
            &["userHtml(h.from_user)", "userHtml(h.to_user)", "people"][..],
        ),
        (
            "static/js/handoff-detail.js",
            &["userHtml(u)", "people"][..],
        ),
    ] {
        let src = read(file);
        for marker in markers {
            assert!(src.contains(marker), "{file} 缺范围标签标记 {marker:?}");
        }
        // 范围列不得再把线值包 <code> 直出
        assert!(
            !src.contains("<code>${esc(m.scope)}</code>"),
            "{file} 仍在直出范围线值（应走 scopeHtml）"
        );
    }
    // 用户名线值不得再直出到单元格（应走 userHtml）
    for (file, raw) in [
        ("static/js/transcripts.js", "${esc(r.owner)}"),
        ("static/js/transcript-detail.js", "${esc(d.owner"),
        ("static/js/handoffs.js", "${esc(h.to_user)}"),
        ("static/js/handoffs.js", "${esc(h.from_user)}"),
        ("static/js/handoff-detail.js", "${esc(u)}"),
    ] {
        assert!(
            !read(file).contains(raw),
            "{file} 仍在直出用户名（应走 userHtml）"
        );
    }
    // 「不是本人的行不做链接」那套已随超管读他人底账的口径退场：清单不得
    // 再出现锁行样式或「仅本人可读」标，词典不得留死键
    let transcripts = read("static/js/transcripts.js");
    for gone in ["row-locked", "tr.tag.locked", "tr.row.locked", "state.me"] {
        assert!(
            !transcripts.contains(gone),
            "transcripts.js 仍在按所有者锁行（{gone}）：超管可读他人底账，行一律可点"
        );
    }
    let i18n_all = read("static/js/i18n.js");
    for gone in ["tr.tag.locked", "tr.row.locked"] {
        assert!(!i18n_all.contains(gone), "i18n 留有死键 {gone}");
    }
    // 姓名表来源由公共层单点提供（本人档案 + 超管的在册用户 + 可见范围名）
    for marker in ["adminUsers", "whoami", "people"] {
        assert!(
            read("static/js/common.js").contains(marker),
            "common.js 缺人读姓名支撑 {marker:?}"
        );
    }
    let css = read("static/css/app.css");
    assert!(css.contains(".lt-scope"), "app.css 缺范围标签样式");
    let i18n = read("static/js/i18n.js");
    for key in [
        "scope.kind.personal",
        "scope.kind.team",
        "scope.kind.project",
        "scope.label",
        "scope.wild",
        "scope.default.owner",
    ] {
        assert!(i18n.matches(key).count() >= 2, "i18n 缺双语键 {key:?}");
    }
}

/// 记忆写入面不给手填置信度（新建 / 编辑表单都没有 confidence 字段，新建
/// 表单顶部注明由系统判定）；批量添加成员等项目走可搜索多选；团队 / 项目
/// 的代码输入前置定冠（只录代码）；项目与团队一对一（单选归属）。
#[test]
fn compose_has_no_manual_confidence_and_multiselect_is_wired() {
    let read = |p: &str| std::fs::read_to_string(p).unwrap_or_else(|e| panic!("{p} readable: {e}"));
    for file in ["static/js/memories.js", "static/js/memory-detail.js"] {
        let src = read(file);
        assert!(
            !src.contains("name: \"confidence\""),
            "{file} 的表单不该再提供置信度输入"
        );
    }
    assert!(
        read("static/js/memories.js").contains("mem.new.judge.hint"),
        "新建记忆表单应注明置信度由系统判定"
    );
    let pick = read("static/js/pick.js");
    for marker in ["multiFieldHtml", "wireMulti", "multiValue"] {
        assert!(pick.contains(marker), "pick.js 缺多选接口 {marker:?}");
    }
    let common = read("static/js/common.js");
    for marker in [
        r#"type === "multiselect""#,
        "addon_before",
        "multiFieldHtml",
        "data-note",
    ] {
        assert!(
            common.contains(marker),
            "common.js 缺表单模态标记 {marker:?}"
        );
    }
    let teams = read("static/js/teams.js");
    for marker in [
        r#"addon_before: "team:""#,
        r#"addon_before: "project:""#,
        r#"type: "multiselect""#, // 批量添加成员
        r#"name: "team", label: t("team.project.f.teams"), type: "select""#, // 归属单选
    ] {
        assert!(teams.contains(marker), "teams.js 缺标记 {marker:?}");
    }
    let css = read("static/css/app.css");
    for marker in [
        ".lt-multi",
        ".lt-input-addon",
        ".lt-form-note",
        ".lt-input-group",
    ] {
        assert!(css.contains(marker), "app.css 缺样式 {marker:?}");
    }
    let i18n = read("static/js/i18n.js");
    for key in [
        "mem.new.judge.hint",
        "common.pick.search",
        "common.pick.all",
        "common.pick.none",
        "common.pick.nomatch",
        "team.unassigned",
        "team.btn.delete.team",
    ] {
        assert!(i18n.matches(key).count() >= 2, "i18n 缺双语键 {key:?}");
    }
}

/// 订阅 / 审计 / 导出三页的人读面：事件类型与操作者名称走 kinds.js 单源
/// （界面显示本地化名称，线值只进悬停提示与请求），订阅的事件类型与
/// 导出的范围走可搜索多选，两组助手经 common.js 再导出给页面模块。
#[test]
fn console_pages_use_shared_catalog_and_pickers() {
    let read = |p: &str| std::fs::read_to_string(p).unwrap_or_else(|e| panic!("{p} readable: {e}"));
    let common = read("static/js/common.js");
    for marker in [r#"from "./kinds.js";"#, r#"from "./pick.js";"#] {
        assert!(
            common.contains(marker),
            "common.js 应再导出 {marker:?} 的助手"
        );
    }
    let webhooks = read("static/js/webhooks.js");
    for marker in [
        "loadKindCatalog",
        "kindPicker()",
        "kindHtml(",
        r#"name: "kinds", label: t("wh.f.kinds"), type: "multiselect""#,
    ] {
        assert!(webhooks.contains(marker), "webhooks.js 缺标记 {marker:?}");
    }
    let audit = read("static/js/audit.js");
    for marker in [
        "loadKindCatalog",
        "kindTitle(e.kind)",
        "actorTitle(e.actor)",
        "data-kind=",
        "data-domain=",
        r#"name="domain" id="audit-domain""#,
        "kinds.join(\",\")",
    ] {
        assert!(audit.contains(marker), "audit.js 缺标记 {marker:?}");
    }
    let export = read("static/js/export.js");
    for marker in [
        "multiFieldHtml(\"scope\"",
        "wireMulti(",
        "multiValue(",
        "scopes.join(\",\")",
    ] {
        assert!(export.contains(marker), "export.js 缺标记 {marker:?}");
    }
    let i18n = read("static/js/i18n.js");
    for key in [
        "kind.wild",
        "wh.hint.kinds",
        "audit.f.domain",
        "exp.f.scopes",
    ] {
        assert!(i18n.matches(key).count() >= 2, "i18n 缺双语键 {key:?}");
    }
}

/// 系统设置页（模型接入在界面配置）：管理菜单有入口且随角色裁剪（管理组
/// 前缀单源含该路径），壳页引页面脚本；读写只经设置端点，密钥输入恒空
/// （已存密钥不回填，读接口只回尾号）；槽位按页签切换且当前页签记进网址
/// （可直达、刷新不丢）；重排槽有接口形态下拉；行内校验在场。
#[test]
fn settings_page_is_wired_as_admin_page() {
    let read = |p: &str| std::fs::read_to_string(p).unwrap_or_else(|e| panic!("{p} readable: {e}"));
    let common = read("static/js/common.js");
    assert!(
        common.matches("\"/app/settings\"").count() >= 2,
        "common.js /app/settings 应 ≥2 处（MENU 行 + 管理组前缀）"
    );
    let shell = read("static/html/settings.html");
    assert!(
        shell.contains("/static/js/settings.js")
            && shell.contains("<title>系统设置 · 灵台</title>"),
        "settings.html 应引 settings.js 且标题在壳标题表"
    );
    let js = read("static/js/settings.js");
    for marker in [
        "/api/system/settings/llm",
        "/api/system/settings/llm/test",
        "data-keyhint",
        "data-source",
        "set.err.url",
        r#"type="password" name="api_key" value="""#,
        // 页签：五个槽位各一页，当前页签记进网址
        "data-tab",
        "set-tabs",
        "history.replaceState",
        "hashchange",
        // 重排槽的接口形态下拉
        r#"name="format""#,
        "set.opt.format.tei",
        "set.opt.format.cohere",
        // 配置文件里的密钥同样「留空则保持不变」
        "set.key.baseline",
    ] {
        assert!(js.contains(marker), "settings.js 缺标记 {marker:?}");
    }
    // 热加载 + 跨进程传播后无「待重启生效」语义：重启提示条 / 待生效
    // 标签及其数据位不得回潮；五卡并铺的栅格已被页签取代
    for retired in [
        "data-restart",
        "restart_required",
        "data-pending",
        "set.pending",
        "set-grid",
    ] {
        assert!(
            !js.contains(retired),
            "settings.js 不应再含已退役标记 {retired:?}"
        );
    }
    let i18n = read("static/js/i18n.js");
    for key in [
        "nav.settings",
        "set.key.file",
        "set.key.clearing",
        "set.key.baseline",
        "set.f.format",
        "set.opt.format.tei",
        "set.opt.format.cohere",
        "set.hint.format",
    ] {
        assert!(i18n.matches(key).count() >= 2, "i18n 缺双语键 {key:?}");
    }
    for retired in ["\"set.restart\"", "\"set.pending\""] {
        assert!(!i18n.contains(retired), "i18n 不应再含已退役键 {retired:?}");
    }
    let css = read("static/css/app.css");
    for marker in [".set-tabs", ".set-panel", ".lt-note.warn", ".lt-note.error"] {
        assert!(css.contains(marker), "app.css 缺样式 {marker:?}");
    }
    assert!(
        !css.contains(".set-grid"),
        "app.css 不应再留已被页签取代的 .set-grid"
    );
}

/// 团队·项目页的结构性收口：面板容器只有一个（多出的那个会变成一张永远
/// 在转的骨架卡）、时间列走相对时间、成员清单按请求序号丢弃过期响应、
/// 窄屏单列用 minmax(0, 1fr)、项目表定宽并钉住操作列。结构一旦回退，对应
/// 缺陷就会回来；行为断言在浏览器级套件控制台套件的团队页回归段。
#[test]
fn teams_page_structural_markers() {
    let read = |p: &str| std::fs::read_to_string(p).unwrap_or_else(|e| panic!("{p} readable: {e}"));
    let teams = read("static/js/teams.js");
    assert_eq!(
        teams.matches(r#"id="panel""#).count(),
        1,
        "teams.js 只应有一个面板容器"
    );
    assert!(
        teams.contains("const seq = ++membersSeq;")
            && teams.contains("if (seq !== membersSeq) return false;"),
        "teams.js 成员清单应按请求序号丢弃过期响应"
    );
    for marker in [
        "relAt(m.created_at)",
        "relAt(p.modified_at)",
        r#"RETRY("retry")"#,
        r#"RETRY("retry-members")"#,
        r#"data-act="toggle-note""#,
        "writeHash",
        "readHash",
        r#"hidden>${t("team.filter.clear")}"#,
    ] {
        assert!(teams.contains(marker), "teams.js 缺标记 {marker:?}");
    }
    assert!(
        !teams.contains("slice(0, 19)") && !teams.contains(r#"placeholder: "alice, bob""#),
        "teams.js 不再直接截 ISO 串当本地时间、不留硬编码占位符"
    );
    let css = read("static/css/app.css");
    for marker in [
        "@media (max-width: 900px) { .team-grid { grid-template-columns: minmax(0, 1fr); } }",
        ".lt-table.team-projects { table-layout: fixed; min-width: 680px; }",
        ".team-projects th:last-child, .team-projects td:last-child",
        ".team-info .team-note.clamped",
        ".team-grid [hidden] { display: none; }",
    ] {
        assert!(css.contains(marker), "app.css 缺样式 {marker:?}");
    }
    let pick = read("static/js/pick.js");
    assert!(
        pick.contains(r#"label.get(v) === v ? "" : `<span class="code">"#),
        "pick.js 标签与值相同时不重复显示"
    );
    let i18n = read("static/js/i18n.js");
    for key in [
        "team.first.title",
        "team.first.text",
        "team.unassigned.summary",
        "team.unassigned.empty",
        "team.load.forbidden",
        "team.load.failed",
        "team.members.loadfail",
        "team.members.type.ph",
        "team.filter.clear",
        "team.note.expand",
        "team.note.collapse",
        "team.edit.ceiling",
        "team.project.ceiling",
        "common.retry",
    ] {
        assert!(i18n.matches(key).count() >= 2, "i18n 缺双语键 {key:?}");
    }
}

/// 工作台的绝对时间按浏览器时区显示：服务端时间戳恒 UTC（RFC3339），界面上一律
/// 经 common.js 的 fmtAt 换算。「截 ISO 串」显示的是 UTC 墙钟（比本地慢一个时差），
/// 任何模块都不得自带这种格式化——relAt 的悬停标题与 relTime 的远期日期同理。
#[test]
fn workbench_times_render_in_browser_timezone() {
    let common = std::fs::read_to_string("static/js/common.js").expect("common.js readable");
    assert!(
        common.contains("export function fmtAt("),
        "common.js 须导出按浏览器时区换算的 fmtAt"
    );
    assert!(
        common.contains(r#"title="${esc(fmtAt(s))}""#),
        "relAt 的悬停绝对时间须经 fmtAt 换算"
    );
    assert!(
        !common.contains("raw.slice(0, 10)"),
        "relTime 的远期日期须按浏览器时区取，不得截原始串"
    );
    // 渲染绝对时间的页面模块（消费面普查——新增消费点须登记在此）
    let expected = [
        "entities.js",
        "handoff-detail.js",
        "handoffs.js",
        "memory-detail.js",
        "profile.js",
        "review.js",
        "search.js",
        "stats.js",
        "transcript-detail.js",
        "user-detail.js",
        "users.js",
        "webhooks.js",
    ];
    let mut offenders = Vec::new();
    let mut consumers = Vec::new();
    for entry in std::fs::read_dir("static/js")
        .expect("static/js readable")
        .flatten()
    {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("js") {
            continue;
        }
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let src = std::fs::read_to_string(&path).expect("js readable");
        if src.contains("slice(0, 19)") || src.contains("replace(\"T\", \" \")") {
            offenders.push(name.clone());
        }
        if name == "common.js" || !src.contains("fmtAt(") {
            continue;
        }
        consumers.push(name.clone());
        let imported = src.lines().any(|l| {
            let l = l.trim();
            l.starts_with("import {") && l.ends_with("from \"./common.js\";") && l.contains("fmtAt")
        });
        assert!(
            imported && !src.contains("const fmtAt"),
            "{name} 的 fmtAt 须取自 common.js，不得自带"
        );
    }
    consumers.sort();
    assert_eq!(
        consumers, expected,
        "渲染绝对时间的模块清单变了——更新普查，并确认新模块同样走共享 fmtAt"
    );
    assert!(
        offenders.is_empty(),
        "这些模块仍在截 ISO 串当时间显示：{offenders:?}"
    );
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
    let src = std::fs::read_to_string("static/js/i18n.js").expect("i18n.js readable");

    // 表内条目：(键, 值)——每键独占一行（键集守卫同口径）
    let entries = |table: &str| -> Vec<(String, String)> {
        let start = src.find(&format!("\n  {table}: {{")).expect("字典表在场");
        let end = start + src[start..].find("\n  },").expect("表尾");
        src[start..end]
            .lines()
            .filter_map(|l| {
                let l = l.trim();
                let rest = l.strip_prefix('"')?;
                let (k, v) = rest.split_once("\": \"")?;
                Some((
                    k.to_string(),
                    v.strip_suffix("\",").unwrap_or(v).to_string(),
                ))
            })
            .collect()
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

/// 去掉 `{占位符}` 段（占位符名不是文案）。
fn strip_placeholders(v: &str) -> String {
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

/// 表单弹框规范全站统一：页面模块只经 common.js 的标准壳开弹框（不手搓
/// <dialog>——命令面板是检索浮层，另算），不再传标准壳已不认的旧参数
/// （标题图标 / 栅格跨度）；底栏文案由标准壳统一给：取消键「关闭」、
/// 表单确认键缺省「保存」，页面只在输入型动作上覆盖成具体动词。
#[test]
fn form_modals_use_the_shared_shell() {
    // 只看代码行（整行注释不算）
    let code = |src: &str| {
        src.lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    for entry in std::fs::read_dir("static/js")
        .expect("static/js readable")
        .flatten()
    {
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.ends_with(".js")
            || matches!(
                name.as_str(),
                "common.js" | "i18n.js" | "command-palette.js"
            )
        {
            continue;
        }
        let src = code(&std::fs::read_to_string(entry.path()).unwrap());
        assert!(
            !src.contains("<dialog"),
            "{name} 不该手搓弹框——走 common.js 的标准壳"
        );
        assert!(
            !src.contains("icon:"),
            "{name} 的弹框不该再传标题图标（标准壳无图标）"
        );
        assert!(
            !src.contains("span: "),
            "{name} 的弹框字段不该再传栅格跨度（标准壳单列）"
        );
    }
    let common = std::fs::read_to_string("static/js/common.js").expect("common.js readable");
    for marker in [
        r#"okText = t("common.save")"#,
        r#"id="modal-cancel" data-close>${t("common.close")}"#,
    ] {
        assert!(
            common.contains(marker),
            "common.js 标准壳缺底栏标记 {marker:?}"
        );
    }
}

/// 浏览器级验证入口的套件清单：`--suite all` 必须展开成磁盘上的**全部**套件
/// ——新增套件漏登记时 `all` 会静默少跑（管理控制台套件接入时漏过一次）。
#[test]
fn ui_verify_all_runs_every_suite_on_disk() {
    let dir = std::fs::read_dir("../../scripts/ui-verify").expect("scripts/ui-verify readable");
    let mut suites: Vec<String> = dir
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter_map(|n| {
            n.strip_prefix("suite-")?
                .strip_suffix(".cjs")
                .map(str::to_owned)
        })
        .collect();
    suites.sort();
    assert!(suites.len() >= 3, "套件清单异常：{suites:?}");
    let run = std::fs::read_to_string("../../scripts/ui-verify/run.cjs").expect("run.cjs readable");
    let all = run
        .split("opt.suite === \"all\" ? [")
        .nth(1)
        .and_then(|s| s.split(']').next())
        .unwrap_or_default();
    for s in &suites {
        assert!(
            all.contains(&format!("\"{s}\"")),
            "`--suite all` 漏了套件 {s:?}（新增套件须登记进 all 与 SUITE_LABEL）"
        );
    }
}

/// 浏览器级验证开跑前先过脚本语法门，且排在 `--build` 之前：坏脚本到了
/// 浏览器里是整页空白，等构建完、套件跑到一半才暴露（cargo 侧只跑跑批器
/// 的自检、不查前端脚本的语法，拦不住）。
#[test]
fn ui_verify_checks_script_syntax_before_build() {
    let run = std::fs::read_to_string("../../scripts/ui-verify/run.cjs").expect("run.cjs readable");
    let gate = run
        .find("checkScriptSyntax([path.join(staticDir, \"js\"), __dirname])")
        .expect("run.cjs 须对 static/js 与套件脚本调用语法门");
    let build = run
        .find("if (opt.build)")
        .expect("run.cjs 须有 --build 分支");
    assert!(gate < build, "语法门须排在 --build 之前");
    let syntax = std::fs::read_to_string("../../scripts/ui-verify/syntax-check.cjs")
        .expect("syntax-check.cjs readable");
    assert!(
        syntax.contains("+ \".mjs\""),
        "带 import 的 .js 须复制成 .mjs 再查——裸 node --check 对它恒回 0"
    );
}

/// 浏览器级验证的浏览器不经代理：套件只连自己起的 `127.0.0.1` 上的 serve。系统配了 PAC 而取不到时（不在内网、
/// VPN 断开），完整 Chromium 的首次导航会卡在代理解析上——「另一个浏览器的导航偶发超时」的疑似根因（推断：那次偶发
/// 没有在同样的代理条件下复现过，开关是照同一症状的机理加的）。
#[test]
fn ui_verify_browsers_bypass_system_proxies() {
    let run = std::fs::read_to_string("../../scripts/ui-verify/run.cjs").expect("run.cjs readable");
    assert!(
        run.contains("const NO_PROXY = \"--no-proxy-server\";"),
        "run.cjs 须有不经代理的启动开关（字面标记：改写时同步这里）"
    );
    assert_eq!(
        run.matches("chromium.launch(").count(),
        2,
        "浏览器级验证只起两个浏览器（缺省的那个与 bfcache 开着的那个）——再起一个，它也要带 NO_PROXY"
    );
    assert_eq!(
        run.matches("args: [NO_PROXY]").count(),
        2,
        "两个浏览器起时都要带 --no-proxy-server——少一个，系统 PAC 取不到时那个浏览器的导航卡住"
    );
}

/// 浏览器级验证的在途账：主文档一走，它名下还没结束的请求就再等不到结束事件（读答 401 的页面不读响应体就跳登录页）——
/// 主文档发出跨文档导航的请求时整账划掉，`drain` 才不为它们等满上限；页面套件有一条自检断言看 `drain` 的返回值
/// （字面标记：改写时同步这里）。
#[test]
fn ui_verify_inflight_ledger_is_cleared_when_the_main_document_leaves() {
    let run = std::fs::read_to_string("../../scripts/ui-verify/run.cjs").expect("run.cjs readable");
    let mark = |needle: &str, what: &str| {
        run.find(needle)
            .unwrap_or_else(|| panic!("run.cjs 须{what}（字面标记：改写时同步这里）"))
    };
    let helper = mark(
        "function isMainDocNavigation(page, r) {",
        "有「主文档的跨文档导航请求」的判定助手",
    );
    let judge = mark(
        "return r.isNavigationRequest() && r.frame() === page.mainFrame();",
        "只认主框架的导航请求",
    );
    let trigger = mark(
        "if (isMainDocNavigation(page, r)) st.live.clear();",
        "在导航请求发出时整账划掉",
    );
    assert!(
        helper < judge && judge < trigger,
        "判定助手须在先、划账在后"
    );
    let add = mark("st.live.add(r);", "把请求记入在途账");
    assert!(trigger < add, "划账须排在记入之前——导航请求自己留在账上");
    mark(
        "if (!st.live.size && Date.now() - st.idleSince >= 500) return true;\n    }\n    return false;",
        "drain 落定时回 true、等到上限回 false",
    );
    let pages = std::fs::read_to_string("../../scripts/ui-verify/suite-pages.cjs")
        .expect("suite-pages.cjs readable");
    let at = pages.find("const settled = await drain(lpage);").expect(
        "页面套件须在 L6 / L7 的 401 流程之后自检 drain 是否落定（字面标记：改写时同步这里）",
    );
    assert!(
        pages[at..].contains("settled === true,"),
        "自检断言须看 drain 的返回值"
    );
}

/// 浏览器级验证的「只跑指定断言」：三份套件里的场景 / 台声明要自洽——id 唯一且形态合法、前置只
/// 指向在同一份套件里更早声明的单元、每一条调度调用都是单行声明（台带 `scene` 参、场景不带；注释先打空
/// 再数；改写法时同步这里）；跑批器留着筛子与索引指纹的字面标记。
#[test]
fn ui_verify_scene_declarations_are_well_formed() {
    let run = std::fs::read_to_string("../../scripts/ui-verify/run.cjs").expect("run.cjs readable");
    for marker in [
        "--scene",
        "--only-file",
        "--audit",
        "--list",
        "createHash(\"sha256\")",
    ] {
        assert!(
            run.contains(marker),
            "run.cjs 须留着筛子或索引指纹（字面标记 {marker:?}：改写时同步这里）"
        );
    }
    let decl =
        Regex::new(r#"^await (scene|stage)\("([^"]*)", \[([^\]]*)\], async \((scene)?\) => \{$"#)
            .expect("decl regex");
    let call = Regex::new(r"\b(scene|stage)\(").expect("call regex");
    for suite in ["pages", "oauth", "console"] {
        let src = std::fs::read_to_string(format!("../../scripts/ui-verify/suite-{suite}.cjs"))
            .unwrap_or_else(|e| panic!("suite-{suite}.cjs readable: {e}"));
        // 注释先打空（换行保留）：块注释与行尾注释里的 scene( 字面不参与计数——与跑批器的判据同一套字面
        let code = blank_js_comments(&src);
        let mut ids: Vec<&str> = Vec::new();
        let mut calls = 0usize;
        for (no, raw) in code.lines().enumerate() {
            let line = raw.trim();
            if call.is_match(line) {
                calls += 1;
            }
            let Some(caps) = decl.captures(line) else {
                continue;
            };
            let id = caps.get(2).expect("id 组").as_str();
            assert!(
                (caps.get(1).expect("类别组").as_str() == "stage") == caps.get(4).is_some(),
                "suite-{suite}.cjs:{} 只有台的声明带 scene 参（台体靠它登记台内场景）、场景的声明不带：{id}",
                no + 1
            );
            let shape = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-';
            assert!(
                id.as_bytes()
                    .first()
                    .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
                    && id.bytes().all(shape),
                "suite-{suite}.cjs:{} 单元 id 只用小写字母、数字与连字符、不以连字符起头：{id}",
                no + 1
            );
            assert!(
                ids.iter().all(|x| *x != id),
                "suite-{suite}.cjs:{} 单元 id 重复：{id}",
                no + 1
            );
            for need in caps
                .get(3)
                .expect("前置组")
                .as_str()
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let need = need.trim_matches('"');
                assert!(
                    ids.contains(&need),
                    "suite-{suite}.cjs:{} 单元 {id} 的前置 {need} 没有在它之前声明——前置只能指向更早的单元",
                    no + 1
                );
            }
            ids.push(id);
        }
        assert!(!ids.is_empty(), "suite-{suite}.cjs 须把流程声明成场景 / 台");
        assert_eq!(
            ids.len(),
            calls,
            "suite-{suite}.cjs 里有不是单行声明写法的 scene( / stage( 调用"
        );
    }
}

/// `#static` 两条断言名是纯字面、且是 `check` 的整个第一实参：字面前后紧跟反引号，字面之后只能是逗号或右括号。
/// 断言名是 `--only-file` 清单与索引的键，不随 `static/` 的文件数变——计数进 detail，不进名字；拼接（同行或换行）与插值都算带上别的东西。
#[test]
fn ui_verify_static_sweep_names_are_literal() {
    let run = std::fs::read_to_string("../../scripts/ui-verify/run.cjs").expect("run.cjs readable");
    for name in [
        "静态资产全部可达且与源码树字节一致",
        "壳页全部可达、zh 形态与源码树字节一致",
    ] {
        let lit = format!("`{name}`");
        let hits: Vec<usize> = run.match_indices(lit.as_str()).map(|(at, _)| at).collect();
        assert_eq!(
            hits.len(),
            1,
            "run.cjs 里这条断言名应是纯字面（字面前后紧跟反引号、名字里没有插值）、恰一次（计数进 detail，不进名字——名字嵌了计数就随 static/ 的文件数换名，按名选对不上；字面标记：改写时同步这里）"
        );
        let rest = run[hits[0] + lit.len()..].trim_start();
        assert!(
            rest.starts_with(',') || rest.starts_with(')'),
            "run.cjs 里这条断言名的字面必须是整个实参：字面之后只能是逗号或右括号——拼接（同行或换行）会让断言名带上计数或别的东西，同样按名选对不上（字面标记：改写时同步这里）"
        );
    }
}

/// `run.cjs` 里不许从计划上读索引（`ix` 只由调用点显式传给 `plannedIds` / `planLine`）。
/// 审计循环里 makePlanner 给的计划不带索引，从计划上取会让 `--audit` 整条坏；守卫是源码钉、不执行脚本，钉的是写法。
#[test]
fn ui_verify_plans_do_not_carry_the_index() {
    let run = std::fs::read_to_string("../../scripts/ui-verify/run.cjs").expect("run.cjs readable");
    let reads: Vec<usize> = run
        .match_indices(".ix")
        .filter(|(at, _)| {
            !run[..*at].ends_with('.')
                && !run[*at + 3..].starts_with(|c: char| c.is_alphanumeric() || c == '_')
        })
        .map(|(at, _)| run[..at].matches('\n').count() + 1)
        .collect();
    assert!(
        reads.is_empty(),
        "run.cjs 里计划对象不带索引——不许从计划上读 ix（索引显式传给 plannedIds / planLine）；读的行：{reads:?}（字面标记：改写时同步这里）"
    );
}

/// 跑批器自检在 cargo 侧常设：起 `node` 跑 `scripts/ui-verify/run.test.cjs`，按退出码与
/// 「== n/n passed ==」末行判——纯调度函数的等价回归不必再靠起浏览器的探针抓。node 是
/// 可选工具链，PATH 上没有时打印跳过（沿 `scripts/ui-verify.sh` 缺工具链退出码 3 的口径）。
#[test]
fn ui_verify_runner_selftest_passes() {
    let script = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/ui-verify/run.test.cjs"
    );
    let out = match std::process::Command::new("node")
        .arg(script)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
    {
        Ok(out) => out,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            println!(
                "跳过：PATH 上没有 node——跑批器自检没跑（`node scripts/ui-verify/run.test.cjs` 可手工跑）"
            );
            return;
        }
        Err(e) => panic!("起 node 跑跑批器自检失败：{e}"),
    };
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let Some(code) = out.status.code() else {
        panic!("跑批器自检被信号终止（{}）——stderr：\n{stderr}", out.status);
    };
    assert_eq!(
        code, 0,
        "跑批器自检退出码非 0——stdout：\n{stdout}\nstderr：\n{stderr}"
    );
    // regex 无反引用，两个数分两步比：先钉「== n/n passed ==」的形，再比相等与下界
    let tail = Regex::new(r"^== (\d+)/(\d+) passed ==$").expect("末行正则");
    let finals: Vec<&str> = stdout.lines().filter(|l| tail.is_match(l)).collect();
    assert_eq!(
        finals.len(),
        1,
        "标准输出应恰有一行「== n/n passed ==」末行——实得 {finals:?}"
    );
    let last = stdout
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("");
    assert_eq!(
        last, finals[0],
        "「== n/n passed ==」须是标准输出的最后一个非空行——实得末行 {last:?}（对上的那行：{:?}）",
        finals[0]
    );
    let caps = tail.captures(finals[0]).expect("已验匹配的末行");
    let (n, total) = (
        caps[1].parse::<usize>().unwrap_or(0),
        caps[2].parse::<usize>().unwrap_or(0),
    );
    assert!(
        n == total && n >= 1,
        "末行两个数须相等且至少是 1——实得「== {n}/{total} passed ==」"
    );
    assert_eq!(
        stdout.lines().filter(|l| l.starts_with("FAIL  ")).count(),
        0,
        "自检不应有「FAIL  」行——stdout：\n{stdout}"
    );
    let pass: Vec<&str> = stdout.lines().filter(|l| l.starts_with("PASS  ")).collect();
    assert_eq!(
        pass.len(),
        n,
        "「PASS  」行数须与末行的数（{n}）相等——实得 {}",
        pass.len()
    );
    let mut names: Vec<&str> = pass
        .iter()
        .map(|l| {
            let rest = &l["PASS  ".len()..];
            rest.split_once("  — ").map_or(rest, |(name, _)| name)
        })
        .collect();
    names.sort_unstable();
    let dups: Vec<&str> = names
        .windows(2)
        .filter(|w| w[0] == w[1])
        .map(|w| w[0])
        .collect();
    assert!(dups.is_empty(), "「PASS  」行里的断言名有重复：{dups:?}");
}

/// 跑批器的调用点走那五个纯函数，不另留内联的一份：自检只盖函数本身，接线错了要起浏览器之后
/// 才走到、自检看不见——守卫是源码钉，钉的是调用点的写法。
#[test]
fn ui_verify_runner_wires_the_pure_functions() {
    let run = std::fs::read_to_string("../../scripts/ui-verify/run.cjs").expect("run.cjs readable");
    let mut problems = Vec::new();
    for (literal, want) in [
        ("const forms = planForms(opt.form, process.platform);", 1),
        ("const { thrown, outside } = judgeRun(results);", 1),
        ("} else if (keepsIndex(run)) {", 1),
        ("missing.push(...missingOf(p, ran));", 1),
        ("const code = verdict({ failed, missing, dupNames });", 1),
        ("process.exit(code);", 4),
    ] {
        let got = run.matches(literal).count();
        if got != want {
            problems.push(format!("{literal}——应有 {want} 处，实得 {got} 处"));
        }
    }
    assert!(
        problems.is_empty(),
        "run.cjs 的调用点须走纯调度函数（planForms / judgeRun / keepsIndex / missingOf / verdict），不另留内联的一份；对不上的字面：{problems:?}"
    );
}

/// 归档面的前后端常量同源、死路退役：「已应用」的前端常量须与
/// `lingtai_types::reasons::PROPOSAL_ROW_ARCHIVED` 逐字一致；归档行的「启用」
///（必答 422）不再出现在详情页与文案表里，入口是「恢复」（发既有的回滚端点）。
#[test]
fn archived_rows_restore_via_rollback_and_share_the_applied_reason() {
    let common = std::fs::read_to_string("static/js/common.js").expect("common.js readable");
    let reasons =
        std::fs::read_to_string("../lingtai-types/src/reasons.rs").expect("reasons.rs readable");
    // marker 之后第一个双引号串
    let quoted_after = |src: &str, marker: &str| -> String {
        let at = src
            .find(marker)
            .unwrap_or_else(|| panic!("缺标记 {marker:?}"));
        let rest = &src[at..];
        let start = rest.find('"').expect("标记后应有双引号串") + 1;
        rest[start..start + rest[start..].find('"').expect("串未闭合")].to_string()
    };
    let front = quoted_after(&common, "export const PROPOSAL_APPLIED_REASON = ");
    let back = quoted_after(&reasons, "pub const PROPOSAL_ROW_ARCHIVED: &str = ");
    assert_eq!(
        front, back,
        "前端判「已应用」的 reason 须与 types 常量逐字一致"
    );
    assert_eq!(
        back, "proposal applied",
        "存量版本链里的字面量——改值即读不出已应用的提案行"
    );

    let detail =
        std::fs::read_to_string("static/js/memory-detail.js").expect("memory-detail.js readable");
    assert_eq!(
        detail.matches("id=\"btn-restore\"").count(),
        1,
        "详情页应有恰一个「恢复」按钮"
    );
    assert!(detail.contains("/rollback/"), "「恢复」发既有的回滚端点");
    assert!(
        !detail.contains("btn-enable"),
        "归档行的「启用」是必答 422 的死路——不得复活"
    );
    // 「已应用」看的是链上有没有应用快照，不是最新一条：已应用的提案行是归档行，
    // 详情页的置顶与编辑按钮对归档行也在、每次都落一条新快照——按最新一条判会
    // 把它翻回「未应用」并重新给出恢复入口
    let applied_fn = &detail[detail
        .find("function proposalApplied")
        .expect("详情页应有 proposalApplied")..];
    let applied_fn = &applied_fn[..applied_fn.find("\n}").expect("函数应有结尾") + 2];
    assert!(
        applied_fn.contains(".some((x) => x.reason === PROPOSAL_APPLIED_REASON)")
            && !applied_fn.contains("vers[0]"),
        "「已应用」应按链上是否存在应用快照判：{applied_fn}"
    );

    let i18n = std::fs::read_to_string("static/js/i18n.js").expect("i18n.js readable");
    assert!(
        !i18n.contains("\"mem.btn.enable\""),
        "「启用」键随死路退役（两表同删）"
    );
    assert!(
        i18n.matches("\"mem.btn.restore\"").count() >= 2,
        "i18n 缺双语键 mem.btn.restore"
    );
    for retired in ["可在详情页再启用", "can be re-enabled on the detail page"] {
        assert!(
            !i18n.contains(retired),
            "禁用确认文案残留「可再启用」：{retired:?}"
        );
    }
}

/// 详情页对「状态列回到待审的已应用提案行」不出批准入口（规格 2026-12-23-apply-applied-guard §二-5）：
/// 「已应用」按账本判（带指针 × 链上有应用快照），不看状态列；归档的已应用行照旧、回到待审的
/// 存量行不给批准、头部标终态、卡片换说明。服务端同一规则在 apply 事务里（422）；行为由浏览器套件验。
#[test]
fn a_revived_applied_proposal_offers_no_approval_on_the_detail_page() {
    let detail =
        std::fs::read_to_string("static/js/memory-detail.js").expect("memory-detail.js readable");
    // 「已应用」只看指针与版本链：定义里不得带状态列条件
    assert!(
        detail.contains("const applied = m.proposal_kind ? proposalApplied(vers) : false;"),
        "「已应用」应按指针与版本链判、不看状态列（字面标记：定义改写时同步这里）"
    );
    assert_eq!(
        detail.matches(
            "m.status === \"pending\" && !applied ? `<button class=\"lt-btn primary sm\" id=\"btn-approve\">"
        )
        .count(),
        1,
        "「批准启用」只对待审且未应用的行出，且只有这一处入口（字面标记：入口改写时同步这里）"
    );
    // 头部标注：链上有应用快照的行先落终态标注，不落在途那支
    let at = detail
        .find("function proposalHeadTags")
        .expect("详情页应有 proposalHeadTags");
    let f = &detail[at..];
    let f = &f[..f.find("\n}\n").expect("函数应有结尾")];
    let final_at = f
        .find("if (proposalApplied(vers) === true) return proposalEndTag(m, true).trimEnd();")
        .expect("链上有应用快照的行应落终态标注");
    let live_at = f
        .find("if (isLiveProposal(m))")
        .expect("在途提案行应出提案与置顶标注");
    assert!(
        final_at < live_at,
        "终态判定须排在在途判定之前——否则状态列回到待审的已应用行会出在途标注：{f}"
    );
    assert!(
        detail.contains(
            "m.status === \"pending\" ? t(\"mem.versions.revived.note\") : t(\"mem.versions.final.note\")"
        ),
        "版本链卡片的说明应按行是否待审选文案——两个键都须是静态 t(\"…\") 引用（键集守卫只认这一种；字面标记：入口改写时同步这里）"
    );
    let i18n = std::fs::read_to_string("static/js/i18n.js").expect("i18n.js readable");
    assert_eq!(
        i18n.matches("\"mem.versions.revived.note\":").count(),
        2,
        "i18n 缺双语键 mem.versions.revived.note"
    );
    for (needle, what) in [
        ("不能再批准", "zh：点明不能再批准"),
        ("cannot be approved again", "en：点明不能再批准"),
        (
            "审核队列里禁用",
            "zh：出路与界面用词一致（导航「审核队列」、行内按钮「禁用」）",
        ),
        ("disable it from the review queue", "en：出路与界面用词一致"),
    ] {
        assert!(
            i18n.contains(needle),
            "mem.versions.revived.note 缺「{what}」：{needle:?}"
        );
    }
    // 文案指的出路确实有入口：审核队列的行内「禁用」发的是通用状态翻转（待审 → 归档）
    let review = std::fs::read_to_string("static/js/review.js").expect("review.js readable");
    assert!(
        review.contains("data-status=\"archived\""),
        "审核队列应有行内「禁用」入口"
    );
}

/// 详情页两个回滚入口的前置条件（规格 2026-12-23-rollback-precondition §二-6）：两个入口都经同一个
/// `rollbackTo` 发请求，请求体带确认时看到的链上最新快照号（令牌与确认正文取自同一刻的页面数据），
/// 409 有处理并回 false；加载先取版本链再取行——令牌不得晚于它所对照的那次行读。行为由浏览器套件 8e 段验。
#[test]
fn rollback_requests_carry_the_latest_version_and_handle_409() {
    let detail =
        std::fs::read_to_string("static/js/memory-detail.js").expect("memory-detail.js readable");
    assert_eq!(
        detail.matches("/rollback/${").count(),
        1,
        "回滚请求只应在一处发出（rollbackTo）——另起一处就漏带前置条件"
    );
    let at = detail
        .find("async function rollbackTo(versionNo, expected)")
        .expect("rollbackTo 应接两个参数：目标版本号与确认时看到的链上最新快照号");
    let body = &detail[at..];
    let body = &body[..body.find("\n}\n").expect("函数应有结尾")];
    assert!(
        body.contains("JSON.stringify({ expected_latest_version: expected })"),
        "rollbackTo 的请求体须带调用方传入的期望值：{body}"
    );
    // 钉到 409 分支的连续字面：函数体开头的令牌设防块里也有一句 return false;，按子串逐个查会漏掉
    // 「409 之后回 true」
    assert!(
        body.contains(
            "if (e.status !== 409) throw e;\n    message(t(\"mem.rb.stale\"), false);\n    await reload();\n    return false;"
        ),
        "rollbackTo 对 409 须提示并重读本行并回 false（入口据此不出成功提示）、其它错误照常上抛：{body}"
    );
    // 两个入口都在弹确认框之前取期望值，取值到弹框之间没有 await——确认正文与令牌对照的是
    // 同一份页面数据（弹框期间页面重读时，点确认发出的仍是弹框前看到的令牌 → 409）
    let mut from = 0;
    let mut takers = 0;
    while let Some(off) = detail[from..].find("const expected = latestVersion(sortedVersions());") {
        let rest = &detail[from + off..];
        let conf = rest
            .find("await confirmAction(")
            .expect("取期望值之后应弹确认框");
        assert!(
            !rest[..conf].contains("await"),
            "期望值须在弹确认框之前、与确认正文在同一段同步代码里取（取值到弹框之间不得有 await）：{}",
            &rest[..conf]
        );
        takers += 1;
        from += off + 1;
    }
    assert_eq!(
        takers, 2,
        "两个回滚入口（「恢复」与版本链的「回滚到此版」）都应在弹确认框之前取期望值"
    );
    // 两处调用都把令牌交给 rollbackTo、没有第三处调用（字面标记）：漏传时请求体里是缺键或
    // null，服务端按不带前置条件放行
    assert_eq!(
        (
            detail.matches("rollbackTo(").count(),
            detail
                .matches("await rollbackTo(b.dataset.rb, expected)")
                .count(),
            detail
                .matches("await rollbackTo(v.version_no, expected)")
                .count(),
        ),
        (3, 1, 1),
        "rollbackTo 只有定义与两处调用，两处调用都把期望值传进去（字面标记：入口改写时同步这里）"
    );
    assert!(
        body.contains("if (!Number.isInteger(expected) || expected < 0) {"),
        "rollbackTo 须拒发令牌不是非负整数的请求（缺省是缺键、非数是 null——服务端都按不带前置条件放行）：{body}"
    );
    // 加载次序：令牌取自版本链，不得晚于它所对照的那次行读——先取版本链、再取行，两样不
    // 并行取；查的是去掉注释行之后的代码
    let at = detail
        .find("async function reload({ background } = {})")
        .expect("memory-detail 的 reload 须接 refetchOnReturn 传来的 background（字面标记：改写时同步这里）");
    let load = &detail[at..];
    let load = &load[..load.find("\n}\n").expect("函数应有结尾")];
    let code = load
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    let row = code.find("const m = await api(`/api/memories/${encodeURIComponent(id)}`)");
    let vers = code.find("await api(`/api/memories/${encodeURIComponent(id)}/versions`)");
    assert!(
        matches!((row, vers), (Some(r), Some(v)) if v < r) && !code.contains("Promise.all("),
        "reload 须先取版本链、再取行（不并行）——令牌晚于行读时「旧行 + 新令牌」的确认照常通过（字面标记：取数的两行改写时同步这里）：{load}"
    );
    // 行与版本链不再由页面直接赋值：reload 的取数把两样一起返回给加载助手、由它成对并入（页面直接写 state 的
    // 取数得不到过期保护，单独改写其一会重新凑出「旧行 + 新令牌」）
    assert_eq!(
        (
            detail.matches("state.m = ").count(),
            detail.matches("state.vers = ").count(),
            detail.matches("return { m, vers };").count(),
        ),
        (0, 0, 1),
        "页面的行与版本链只在 reload 的取数里成对返回给加载助手，页面不给它们直接赋值——别处单独改写其一会重新凑出「旧行 + 新令牌」（字面标记：改写时同步这里）"
    );
    let i18n = std::fs::read_to_string("static/js/i18n.js").expect("i18n.js readable");
    assert_eq!(
        i18n.matches("\"mem.rb.stale\":").count(),
        2,
        "i18n 缺双语键 mem.rb.stale"
    );
    let api = std::fs::read_to_string("src/api/memories.rs").expect("api/memories.rs readable");
    assert!(
        api.contains("expected_latest_version: Option<i64>"),
        "服务端回滚请求体的键名须与前端一致"
    );
}

/// 详情页加载失败的呈现：四个详情页的取数一律经 `common.js` 的共用加载助手——失败后记下错误、复位并重渲染
/// （没有行出空态、有旧行留旧行），空态按状态码选文案（「未找到」只对 404；403 与缺省文案钉在列表页加载的守卫里），没带定位参数同样出空态。
/// 这里钉的是改变画面的字面（规格 2026-12-24-detail-pages-first-load §二）；行为由浏览器套件验（两个套件的详情页段）。
#[test]
fn a_failed_first_load_renders_an_empty_state_instead_of_the_skeleton() {
    let common = std::fs::read_to_string("static/js/common.js").expect("common.js readable");
    // ---- 助手本体：失败出口——记下错误、复位重渲染，原因写进横幅 ----
    let at = common
        .find("export const load = async (state, render, fn) => {")
        .expect("common.js 应有导出的页面加载助手 load");
    let load = &common[at..];
    let load = &load[..load.find("\n};\n").expect("函数应有结尾")];
    assert!(
        load.contains(
            "state.loadError = e;\n    if (!background) settle(); // 后台重验失败：画面不动，原因进横幅\n    banner(e.message);\n    return false;"
        ),
        "加载失败须记下错误对象、复位并重渲染，原因写进横幅（空态选文案的依据）；后台重验（bfcache 恢复）失败时画面不动、只出横幅（字面标记：改写时同步这里）：{load}"
    );
    assert!(
        load.contains("} else {\n    state.loading = true;\n  }\n"),
        "首次加载须置 loading——页面据此画骨架；少了这一步首次加载是空白（字面标记：改写时同步这里）：{load}"
    );
    assert!(
        common.contains("export const emptyState = (err, notFound = t(\"common.loadfail\")) =>")
            && common.contains("(!err || err.status === 404) ? notFound"),
        "空态文案助手：「未找到」只对没有错误对象与 404 成立——其余失败说「未找到」会误导；缺省的失败文案是 common.loadfail（字面标记：改写时同步这里）"
    );
    // ---- 四个详情页：加载经助手；没有定位参数的分支复位并渲染；空态文案经助手（两个键都是静态引用） ----
    for (file, absent, notfound) in [
        ("memory-detail.js", "if (!id) {", "mem.notfound"),
        ("transcript-detail.js", "if (!id) {", "tr.notfound"),
        ("handoff-detail.js", "if (!id) {", "hdo.notfound"),
        ("user-detail.js", "if (!username) {", "usr.notfound"),
    ] {
        let src = std::fs::read_to_string(format!("static/js/{file}")).expect("页面模块可读");
        let at = src
            .find("async function reload(")
            .expect("详情页应有 reload");
        let reload = &src[at..];
        let reload = &reload[..reload.find("\n}\n").expect("函数应有结尾")];
        let code = reload
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            reload.contains("await load(state, render, async () => {"),
            "{file} 的加载须经共用加载助手（字面标记：改写时同步这里）：{reload}"
        );
        assert!(
            code.contains(&format!(
                "{absent}\n    state.loading = false;\n    render();\n    return;\n  }}"
            )),
            "{file}：URL 没带定位参数时 reload 须渲染空态，不留空白（字面标记：分支改写时同步这里）：{code}"
        );
        assert!(
            src.contains(&format!("emptyState(state.loadError, t(\"{notfound}\"))")),
            "{file}：空态文案须经 emptyState 在「未找到」与「加载失败」之间选（字面标记：改写时同步这里）"
        );
    }
    // 会话详情页：指针所指的会话行已不在库中（端点答 200 + status=missing）出一句说明的空态，不渲染空卡片
    let tr = std::fs::read_to_string("static/js/transcript-detail.js")
        .expect("transcript-detail.js readable");
    assert!(
        tr.contains("if (d?.status === \"missing\") { $(\"page-body\").innerHTML = `<div class=\"lt-empty\">${t(\"tr.norow\")}</div>`; return; }"),
        "会话详情页对 status=missing 须出说明的空态（字面标记：改写时同步这里）"
    );
    // ---- i18n：两个键两表都在；mem.loadfail 已由 common.loadfail 接手，两表都不该再出现 ----
    let i18n = std::fs::read_to_string("static/js/i18n.js").expect("i18n.js readable");
    for (key, zh, en) in [
        ("common.loadfail", "加载失败", "Failed to load"),
        (
            "tr.norow",
            "指针所指的会话行已不在库中，无法回溯原文",
            "The session row this pointer refers to is no longer in the store, so the raw transcript cannot be shown",
        ),
    ] {
        assert_eq!(
            i18n.matches(&format!("\"{key}\":")).count(),
            2,
            "i18n 缺双语键 {key}"
        );
        for text in [zh, en] {
            assert!(
                i18n.contains(&format!("\"{key}\": \"{text}\"")),
                "{key} 缺「{text}」"
            );
        }
    }
    assert_eq!(
        i18n.matches("\"mem.loadfail\":").count(),
        0,
        "mem.loadfail 已由 common.loadfail 接手，两表都应退役"
    );
}

/// 列表页接共用加载助手：十三个列表页模块的加载函数一律经 `load`、取数回调只返回结果（不写 `state`、不写模块级的
/// 可变状态）、渲染经 `loadView` 分三态、没有兜底复位行；助手侧 403 另有一个键。这里钉的是改变画面的字面（规格
/// 2026-12-25-list-pages-load §二、2026-12-25-restore-revalidate-background §四）；行为由浏览器套件验（页面套件的列表页加载段）。
#[test]
fn list_pages_load_through_the_shared_helper() {
    // 取函数体：从 head 起到函数结尾（"\n}\n" 或 "\n};\n"）之前——与模块级 body 不同口径（取到函数结尾），另名不并
    fn body_to_end<'a>(src: &'a str, head: &str) -> &'a str {
        let at = src.find(head).unwrap_or_else(|| panic!("应有 {head}"));
        let f = &src[at..];
        let end = [f.find("\n}\n"), f.find("\n};\n")]
            .into_iter()
            .flatten()
            .min()
            .expect("函数应有结尾");
        &f[..end]
    }
    // 去掉注释行
    fn code(fn_body: &str) -> String {
        fn_body
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n")
    }
    // 给 state 的字段赋值的地方（`state.x = …`、复合赋值与自增自减、`state[key].y = …`）——回所在的行；
    // `Object.assign(state` 由调用处另判
    fn state_writes(src: &str) -> Vec<&str> {
        let word = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '$';
        const COMPOUND: [&str; 9] = ["+=", "-=", "*=", "/=", "%=", "||=", "??=", "++", "--"];
        let mut out = vec![];
        let mut i = 0;
        while let Some(rel) = src[i..].find("state") {
            let at = i + rel;
            i = at + 5;
            let before = src[..at].chars().next_back();
            let after = src[i..].chars().next();
            if before.is_some_and(word) || after.is_some_and(word) {
                continue;
            }
            let mut j = i;
            loop {
                let rest = &src[j..];
                if let Some(tail) = rest.strip_prefix('.') {
                    let end = tail.find(|c: char| !word(c)).unwrap_or(tail.len());
                    if end == 0 {
                        break;
                    }
                    j += 1 + end;
                } else if let Some(end) = rest.strip_prefix('[').and_then(|t| t.find(']')) {
                    j += end + 2;
                } else {
                    break;
                }
            }
            let rest = src[j..].trim_start();
            let assigns = |r: &str| {
                (r.starts_with('=') && !r.starts_with("=="))
                    || COMPOUND.iter().any(|op| r.starts_with(op))
            };
            if assigns(rest) {
                let end = src[at..].find('\n').map(|e| at + e).unwrap_or(src.len());
                out.push(src[at..end].trim());
            }
        }
        out
    }
    // 模块级的绑定名：顶格的 `let x` / `const x`（解构的不收——不绑定单个名字）
    fn module_bindings(src: &str) -> Vec<String> {
        let word = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '$';
        src.lines()
            .filter_map(|l| l.strip_prefix("let ").or_else(|| l.strip_prefix("const ")))
            .map(|rest| rest.chars().take_while(|c| word(*c)).collect::<String>())
            .filter(|n| !n.is_empty())
            .collect()
    }
    // 写这些名字的地方：赋值 / 复合赋值 / 自增自减（名字后面可以带 `.字段` / `[下标]`），与名字直接跟着的改动容器的
    // 方法（clear / set / add / delete / push / pop / shift / unshift / splice / sort / reverse）；回所在的行
    fn module_writes(src: &str, names: &[String]) -> Vec<String> {
        let word = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '$';
        const COMPOUND: [&str; 9] = ["+=", "-=", "*=", "/=", "%=", "||=", "??=", "++", "--"];
        const MUTATING: [&str; 11] = [
            "clear(", "set(", "add(", "delete(", "push(", "pop(", "shift(", "unshift(", "splice(",
            "sort(", "reverse(",
        ];
        let mut out = vec![];
        for name in names {
            let mut i = 0;
            while let Some(rel) = src[i..].find(name) {
                let at = i + rel;
                i = at + name.len();
                let before = src[..at].chars().next_back();
                let after = src[i..].chars().next();
                if before.is_some_and(word) || after.is_some_and(word) {
                    continue;
                }
                let prefix = src[..at].trim_end();
                let incremented = prefix.ends_with("++") || prefix.ends_with("--");
                let mut j = i;
                loop {
                    let rest = &src[j..];
                    if let Some(tail) = rest.strip_prefix('.') {
                        let end = tail.find(|c: char| !word(c)).unwrap_or(tail.len());
                        if end == 0 {
                            break;
                        }
                        j += 1 + end;
                    } else if let Some(end) = rest.strip_prefix('[').and_then(|t| t.find(']')) {
                        j += end + 2;
                    } else {
                        break;
                    }
                }
                let rest = src[j..].trim_start();
                let assigns = |r: &str| {
                    (r.starts_with('=') && !r.starts_with("=="))
                        || COMPOUND.iter().any(|op| r.starts_with(op))
                };
                let mutates = |r: &str| MUTATING.iter().any(|m| r.starts_with(&format!(".{m}")));
                if incremented || assigns(rest) || mutates(&src[i..]) {
                    let end = src[at..].find('\n').map(|e| at + e).unwrap_or(src.len());
                    out.push(src[at..end].trim().to_string());
                }
            }
        }
        out
    }
    // 一行里花括号清单的名字：`const { a, b } = app;` / `import { a, b } from "./common.js";`
    fn names<'a>(line: &'a str, open: &str, close: &str) -> Vec<&'a str> {
        let a = line.find(open).expect("应有起界定") + open.len();
        let b = line.rfind(close).expect("应有止界定");
        line[a..b].split(',').map(str::trim).collect()
    }

    let common = std::fs::read_to_string("static/js/common.js").expect("common.js readable");
    assert!(
        common.contains(": err.status === 403 ? t(\"common.noperm\") : t(\"common.loadfail\")"),
        "空态文案助手：403 →「无权查看」，其它失败 →「加载失败」（「未找到」那一句的判据钉在详情页的守卫里）（字面标记：改写时同步这里）"
    );
    assert!(
        body_to_end(&common, "export const loadView = (state, skeleton) => {").contains(
            "if (state.loading) return skeleton;\n  if (state.loadError && !state.loaded) return emptyState(state.loadError);\n  return null;"
        ),
        "加载三态：加载中 → 骨架；首次加载失败（还没有成功加载过）→ 失败空态；其余回 null——重取失败时 loadError 照样记着、旧内容留屏（字面标记：改写时同步这里）"
    );
    let i18n = std::fs::read_to_string("static/js/i18n.js").expect("i18n.js readable");
    for (key, zh, en) in [("common.noperm", "无权查看", "No permission to view")] {
        assert_eq!(
            i18n.matches(&format!("\"{key}\":")).count(),
            2,
            "i18n 缺双语键 {key}"
        );
        for text in [zh, en] {
            assert!(
                i18n.contains(&format!("\"{key}\": \"{text}\"")),
                "{key} 缺「{text}」"
            );
        }
    }
    for (file, loader) in [
        ("acl.js", "reload"),
        ("audit.js", "reload"),
        ("entities.js", "reload"),
        ("handoffs.js", "reload"),
        ("memories.js", "reload"),
        ("profile.js", "reload"),
        ("review.js", "reload"),
        ("search.js", "run"),
        ("stats.js", "reload"),
        ("system.js", "reload"),
        ("transcripts.js", "reload"),
        ("users.js", "reload"),
        ("webhooks.js", "reload"),
    ] {
        let src = std::fs::read_to_string(format!("static/js/{file}")).expect("页面模块可读");
        // state 声明里有 loadError（键由助手独管，声明只为可读）
        assert!(
            src.contains("loadError: null"),
            "{file} 的 state 须声明 loadError: null（字面标记：改写时同步这里）"
        );
        // load 取自 init 的返回对象，loadView 取自模块级导出
        let app = src
            .lines()
            .find(|l| l.contains("} = app;"))
            .unwrap_or_else(|| panic!("{file} 应从 init 的返回对象解构"));
        assert!(
            names(app, "const {", "} = app;").contains(&"load"),
            "{file} 须从 init 的返回对象解构 load（字面标记：改写时同步这里）：{app}"
        );
        let imports = src
            .lines()
            .filter(|l| l.contains("} from \"./common.js\";"))
            .flat_map(|l| names(l, "import {", "} from \"./common.js\";"))
            .collect::<Vec<_>>();
        assert!(
            imports.contains(&"loadView"),
            "{file} 须 import loadView（字面标记：改写时同步这里）：{}",
            imports.join(", ")
        );
        // 加载函数：经 load；取数回调只返回结果、不写 state、不写模块级的可变状态（audit / stats 的加载函数接
        // refetchOnReturn 传来的 background——展开态在入口与落地之后动，不在回调里）
        let sig = if matches!(file, "audit.js" | "stats.js") {
            format!("async function {loader}({{ background }} = {{}}) {{")
        } else {
            format!("async function {loader}() {{")
        };
        let f = body_to_end(&src, &sig);
        let c = code(f);
        let head = "await load(state, render, async () => {";
        let at = c.find(head).unwrap_or_else(|| {
            panic!("{file} 的加载须经共用加载助手（字面标记：改写时同步这里）：{f}")
        });
        let cb = &c[at..];
        let cb = &cb[..cb.find("\n  });").expect("取数回调应有结尾")];
        assert!(
            state_writes(cb).is_empty() && !cb.contains("Object.assign(state"),
            "{file} 的取数回调不得直接写 state——取数结果只能返回给加载助手，否则过期保护被绕开（字面标记：改写时同步这里）：{} | Object.assign(state 出现 {} 次",
            state_writes(cb).join(" | "),
            cb.matches("Object.assign(state").count()
        );
        assert!(
            cb.contains("return {"),
            "{file} 的取数回调须把结果返回给加载助手：{cb}"
        );
        // 回调也不写模块级的可变状态：后台重验（bfcache 恢复）数据没变时助手不重画——回调写了、画面没跟，两边就对不上
        // （审计页 / 统计页的展开态曾在回调里清掉：屏上还展开着，点同一行要点两次才收起）
        let module_state_writes = module_writes(cb, &module_bindings(&src));
        assert!(
            module_state_writes.is_empty(),
            "{file} 的取数回调不得写模块级的可变状态——取数回调只返回结果，模块级的状态在加载函数的入口与落地之后动（字面标记：改写时同步这里）：{}",
            module_state_writes.join(" | ")
        );
        if file == "search.js" {
            assert!(
                c.find("if (!q) return;").expect("空 q 早退应在") < at,
                "search.js 的空 q 早退须在加载之前：{f}"
            );
            // 未检索时的提示卡在渲染分叉的第一支里：分支头之后紧跟它的赋值（空分支会让首屏拼出字面 null——
            // 页面套件的「检索页首屏」量的是行为，这里钉字面）
            assert!(
                src.contains(
                    "if (results === null && !state.searched) {\n    results = `<div class=\"lt-empty\"><svg viewBox=\"0 0 64 48\">",
                ),
                "search.js 未检索时的提示卡须在渲染分叉的第一支里（字面标记：改写时同步这里）"
            );
        }
        if file == "profile.js" {
            assert!(
                code(body_to_end(&src, "async function reload() {")).starts_with(
                    "async function reload() {\n  if (!state.loaded) {\n    state.loading = true;\n    render();\n  }\n",
                ),
                "profile.js 的「先画骨架过身份门」只属于首次加载——恢复 / 重取时旧档案留在屏上（字面标记：改写时同步这里）"
            );
        }
        if file == "entities.js" {
            // 展开的行详情不在 state 里（按需取回、写进当时的占位）：列表重读落地之后照原样重取；失败收起只认屏上那一行还是
            // 占位（用户发起的重读失败、后台重验失败而屏上是占位），或那一行已不在清单里——不然后者恢复 / 重取之后那一行停在转圈
            // 上；恢复重验没变（回 "same"）时那一块不动，除非屏上那一行还是占位（用户发起的重读在途时恢复，那一次被顶成过期）——
            // 补取；后台重验失败而展开的是完整详情卡时留着它（页面套件的「恢复…：实体页」「切回…：实体页」几条量的是行为，这里
            // 钉字面）
            assert!(
                src.contains("\n  if (!open || expanded !== open) return;\n  if (landed === true && state.rows.some((e) => e.id === open)) await openDetail(open);\n  else if (landed === \"same\" && detailPending(open)) await openDetail(open);\n  else if (landed === true || (state.loadError !== err0 && detailPending(open))) { expanded = null; render(); }\n")
                    && src.contains("const detailPending = (id) => !!document.querySelector(`tr[data-detail=\"${CSS.escape(id)}\"] > td > .lt-spinmask`);"),
                "entities.js 的列表重读之后须重取展开行的详情、恢复重验没变而屏上还是占位时也重取、失败而屏上还是占位或那一行已不在清单里须收起占位（字面标记：改写时同步这里）"
            );
        }
        assert_eq!(
            src.matches("if (state.loading) state.loading = false;")
                .count(),
            0,
            "{file} 不得留兜底复位行——复位由加载助手做，401 早退时画面不动（字面标记：改写时同步这里）"
        );
        assert!(
            !c.contains("guard("),
            "{file} 的加载函数不得再经 guard：guard 对 401 的错也出横幅（字面标记：改写时同步这里）：{f}"
        );
        assert!(
            src.contains("loadView(state, ")
                && !src.contains("$(\"page-body\").innerHTML = state.loading"),
            "{file} 的渲染须经 loadView 分三态（字面标记：改写时同步这里）"
        );
    }
    // 两个带局部取数函数的页面：取数函数只返回结果；骨架态的早退随 loadView 的早退走了
    let audit = std::fs::read_to_string("static/js/audit.js").expect("audit.js readable");
    let fp = code(body_to_end(&audit, "async function fetchPage("));
    assert!(
        state_writes(&fp).is_empty() && fp.contains("return { audited:"),
        "audit.js 的 fetchPage 只返回结果、不写 state（字面标记：改写时同步这里）：{fp}"
    );
    assert!(
        audit.contains("function groupsFor(audited)")
            && !audit.contains("if (state.loading) return;"),
        "audit.js 的分类下拉从取回的审计白名单算出来；骨架态没有工具栏可绑的那一行随 loadView 的早退走了（字面标记：改写时同步这里）"
    );
    let review = std::fs::read_to_string("static/js/review.js").expect("review.js readable");
    let seg = code(body_to_end(&review, "async function fetchSeg("));
    assert!(
        state_writes(&seg).is_empty()
            && seg.contains("return { hasMore:")
            && !review.contains("loadSeg("),
        "review.js 的单段取数只返回结果、不写 state（字面标记：改写时同步这里）：{seg}"
    );
    // 四个详情页的 state 同样显式声明（调用行的新签名钉在详情页的守卫里）
    for file in [
        "memory-detail.js",
        "transcript-detail.js",
        "handoff-detail.js",
        "user-detail.js",
    ] {
        let src = std::fs::read_to_string(format!("static/js/{file}")).expect("详情页模块可读");
        assert!(
            src.contains("loadError: null"),
            "{file} 的 state 须声明 loadError: null（字面标记：改写时同步这里）"
        );
        // 取数回调同样不写模块级的可变状态（与上面十三个列表页同一条规则）
        let c = code(body_to_end(&src, "async function reload("));
        let at = c
            .find("await load(state, render, async () => {")
            .expect("详情页的加载须经共用加载助手");
        let cb = &c[at..];
        let cb = &cb[..cb.find("\n  });").expect("取数回调应有结尾")];
        let writes = module_writes(cb, &module_bindings(&src));
        assert!(
            writes.is_empty(),
            "{file} 的取数回调不得写模块级的可变状态（字面标记：改写时同步这里）：{}",
            writes.join(" | ")
        );
    }
}

/// 共用加载助手的重取行为：重取留旧行（`#page-body` 加 `lt-refetch`、`aria-busy` 与 `inert`）、过期的完成连同
/// 错误一起丢弃、401 不落地；页面把取数结果返回给助手并入而不是直接写 `state`。深语义见
/// `docs/specs/2026-12-24-shared-load-reload.md` §二与 `docs/specs/2026-12-25-list-pages-load.md` §二-5——这里只钉改变画面的字面。
#[test]
fn a_reload_keeps_the_old_row_and_drops_stale_completions() {
    let common = std::fs::read_to_string("static/js/common.js").expect("common.js readable");
    let at = common
        .find("export const load = async (state, render, fn) => {")
        .expect("common.js 应有导出的页面加载助手 load");
    let load = &common[at..];
    let load = &load[..load.find("\n};\n").expect("函数应有结尾")];
    for (marker, why) in [
        (
            "const seq = (state.loadSeq = (state.loadSeq ?? 0) + 1);\n",
            "每次加载取一个新序号——过期的完成靠它认出来",
        ),
        (
            "if (state.loaded) {\n    body.classList.add(\"lt-refetch\");\n    body.setAttribute(\"aria-busy\", \"true\");\n    body.inert = true;\n  } else {\n    state.loading = true;\n  }\n",
            "重取留旧行：只给页面主体加 lt-refetch、aria-busy 与 inert，不置 loading（置了页面就画骨架）",
        ),
        (
            "$(\"lt-alert\").style.display = \"none\";\n  if (!background) render();\n",
            "每次加载开头清掉上一次的横幅——不经 guard 的重读（弹框提交之后）读成了，上一次失败的横幅不能还挂着；入口的重渲染只在不是后台重验时做（后台重验数据没变就不重画，页面主体里的输入、焦点与展开态留着）",
        ),
        (
            "body.classList.remove(\"lt-refetch\");\n    body.removeAttribute(\"aria-busy\");\n    body.inert = false;\n    state.loading = false;\n    render();\n",
            "落地时撤掉重取遮罩、解掉 inert、复位并重渲染",
        ),
        (
            "if (e.redirecting || seq !== state.loadSeq) return false;\n    state.loadError = e;\n",
            "正在跳登录（错上带 redirecting——api() 的 401 分流已置跳转）与过期的失败都不落地：不记错误、不渲染、不出横幅；信任态的 401 没有这个标记，照常落地",
        ),
        (
            "if (seq !== state.loadSeq) return false;\n  landedAt.set(state, Date.now());\n  const raw = JSON.stringify(result ?? {});\n  const same = background && raw === landed.get(state);\n  landed.set(state, raw);\n  if (same) return \"same\";",
            "过期的成功不落地；fn 返回的结果由助手并入 state——后台重验的返回值与上一次落地逐字相同时不并入、回 \"same\"",
        ),
        (
            "\n  Object.assign(state, result ?? {});\n  state.loadError = null;\n  state.loaded = true;\n",
            "fn 返回的结果由助手并入 state，随后清掉上一次的 loadError 并置 loaded——之后的加载才是重取（没变回 \"same\" 的分支不走这里）",
        ),
    ] {
        assert!(
            load.contains(marker),
            "{why}（字面标记：改写时同步这里）：{load}"
        );
    }
    // 取块到函数结尾 "\n};\n" 之前、不以换行收尾——成功分支的收尾用 ends_with 钉（回 true 是页面决定取不取后取的依据）
    assert!(
        load.ends_with("settle();\n  return true;"),
        "加载助手须以「复位重渲染、回 true」收尾——页面按它决定取不取后取（字面标记：改写时同步这里）：{load}"
    );
    assert!(
        common.contains("export const banner = (msg) => {")
            && common.contains("return { banner, guard, load, "),
        "横幅助手与加载助手提到模块级并导出，init 的返回对象照旧带它们（字面标记：改写时同步这里）"
    );
    // 四个详情页：取数结果返回给助手，不直接写行字段（直接写 state 的 fn 得不到过期保护）
    for (file, ret) in [
        ("memory-detail.js", "return { m, vers };"),
        ("transcript-detail.js", "return { d };"),
        ("handoff-detail.js", "return { d };"),
        (
            "user-detail.js",
            "return { u: rows.find((r) => r.username === username) ?? null, tokens };",
        ),
    ] {
        let src = std::fs::read_to_string(format!("static/js/{file}")).expect("页面模块可读");
        let at = src
            .find("async function reload(")
            .expect("详情页应有 reload");
        let reload = &src[at..];
        let reload = &reload[..reload.find("\n}\n").expect("函数应有结尾")];
        assert!(
            reload.contains(ret),
            "{file} 的取数须把结果返回给加载助手（字面标记：改写时同步这里）：{reload}"
        );
    }
    // 三个姊妹页：模块里没有直接给行字段赋值的地方（记忆详情页的两处由回滚守卫钉）。fn 里补一句直接赋值，
    // 过期保护就被绕开——页面级的流程没有并发的重读，套件不会红
    for (file, direct) in [
        ("transcript-detail.js", &["state.d = "][..]),
        ("handoff-detail.js", &["state.d = "][..]),
        ("user-detail.js", &["state.u = ", "state.tokens = "][..]),
    ] {
        let src = std::fs::read_to_string(format!("static/js/{file}")).expect("页面模块可读");
        for d in direct {
            assert_eq!(
                src.matches(d).count(),
                0,
                "{file} 不得直接给行字段赋值（{d}）——取数结果只能返回给加载助手，否则过期保护被绕开（字面标记：改写时同步这里）"
            );
        }
    }
    // 会话详情页：加载落地了才取提炼产出
    let tr = std::fs::read_to_string("static/js/transcript-detail.js")
        .expect("transcript-detail.js readable");
    assert!(
        tr.contains("const landed = await load(state, render, async () => {")
            && tr.contains("if (landed === true) await loadRels();"),
        "会话详情页须按加载有没有「落地并重画」决定取不取提炼产出——恢复重验没变（回 \"same\"）时不取（字面标记：改写时同步这里）"
    );
    // 401 的错带 status 与 redirecting：三个入口共用 unauth()（在 reject 里抛），跳转只在 toLogin 一处
    let api = std::fs::read_to_string("static/js/api.js").expect("api.js readable");
    assert!(
        api.contains(
            "const unauth = () => Object.assign(new Error(t(\"api.unauth\")), { status: 401, redirecting: true });"
        ),
        "401 分流抛出的错须挂 status = 401 与 redirecting = true（字面标记：改写时同步这里）"
    );
    assert_eq!(
        api.matches("throw unauth();").count(),
        1,
        "三个入口的 401 分流都经 reject()——unauth() 只在那里抛"
    );
    // 字面标记先剔注释再数：注释里留着旧写法不算导航（全前端只此一处，另由扫描器那条断言管）
    assert_eq!(
        blank_js_comments(&api)
            .matches("location.href = \"/login\";")
            .count(),
        1,
        "去登录页的导航只在 toLogin 一处"
    );
    // 重取遮罩的样式：定位基准在 .lt-refetch 上，遮罩与转圈都画在伪元素上（页面重渲染重写 innerHTML 不会冲掉）
    let css = std::fs::read_to_string("static/css/app.css").expect("app.css readable");
    for (marker, why) in [
        (
            ".lt-refetch {\n  position: relative; min-height: 88px;\n}\n",
            "重取遮罩的定位基准——去掉它，遮罩与转圈改按整页定位，侧栏与顶栏也被盖住点不到",
        ),
        (
            ".lt-refetch::after {\n  content: \"\"; position: absolute; inset: 0;\n",
            "重取遮罩",
        ),
        (
            ".lt-refetch::before {\n  content: \"\"; position: fixed; inset: 0; margin: auto; z-index: 1;\n",
            "重取转圈——固定定位、以视口居中（改回 absolute 就落在首屏之外）",
        ),
        (
            ".lt-content:has(> .lt-refetch) {\n  cursor: progress;\n}\n",
            "重取期间的忙碌光标——页面主体置了 inert 之后遮罩不再是命中落点，光标挂在内容区上",
        ),
    ] {
        assert!(css.contains(marker), "{why}（字面标记：改写时同步这里）");
    }
}

/// 回到本页（bfcache 恢复、切回标签页、网络恢复）：`refetchOnReturn` 在带 `persisted` 的 `pageshow` 上必验，在回到可见与网络
/// 恢复上带 soft 票（放行条件在 `a_return_triggers_respect_staleness_and_drafts`）；接了加载助手的十七个页面模块各登记恰一处。
/// 深语义见 `docs/specs/2026-12-25-list-pages-load.md` §二-5 与 `docs/specs/2026-12-26-revalidate-on-visible.md` §二——这里只钉判据与登记。
#[test]
fn a_page_revalidates_when_restored_from_the_back_forward_cache() {
    let common = std::fs::read_to_string("static/js/common.js").expect("common.js readable");
    assert!(
        common.contains("export const refetchOnReturn = (reload) => {\n"),
        "登记助手的导出字面（字面标记：改写时同步这里）"
    );
    assert!(
        common.contains(
            "addEventListener(\"pageshow\", (e) => { if (e.persisted) attempt(false); });\n"
        ),
        "恢复那一张票只认带 persisted 的 pageshow、不带 soft——首次加载那一次也发 pageshow、不带 persisted；恢复必验（字面标记：改写时同步这里）"
    );
    // 检索页的加载函数叫 run，其余十六个模块是 reload
    for (file, call) in [
        ("acl.js", "reload"),
        ("audit.js", "reload"),
        ("entities.js", "reload"),
        ("handoffs.js", "reload"),
        ("memories.js", "reload"),
        ("profile.js", "reload"),
        ("review.js", "reload"),
        ("search.js", "run"),
        ("stats.js", "reload"),
        ("system.js", "reload"),
        ("transcripts.js", "reload"),
        ("users.js", "reload"),
        ("webhooks.js", "reload"),
        ("memory-detail.js", "reload"),
        ("transcript-detail.js", "reload"),
        ("handoff-detail.js", "reload"),
        ("user-detail.js", "reload"),
    ] {
        let src = std::fs::read_to_string(format!("static/js/{file}")).expect("页面模块可读");
        assert!(
            src.contains(&format!("refetchOnReturn({call});")),
            "{file} 须登记回到本页重验——漏了，后退回来停在离开前的那一帧（401 早退的那一帧带遮罩与 inert）（字面标记：改写时同步这里）"
        );
        assert_eq!(
            src.matches("refetchOnReturn(").count(),
            1,
            "{file} 的回到本页重验只登记一次——多登记一次，恢复时的重读就重发几次"
        );
        assert!(
            src.contains("refetchOnReturn } from \"./common.js\";"),
            "{file} 须从 common.js 引入 refetchOnReturn"
        );
    }
}

/// 回到本页的另两个触发面（切回标签页、网络恢复）：登记助手发的是 soft 票，`load` 入口按陈旧度（距上一次落地满 `STALE_MS`；失败不算
/// 落地）、草稿（页面主体里用户改过、还连在文档里的控件）与在途情况放行，没放行回 `false`；这份登记起的重验在途时后到的触发算同一次。
/// 深语义见 `docs/specs/2026-12-26-revalidate-on-visible.md` §二——这里只钉改变行为的字面，行为由页面套件验（K2 矩阵、K3 页面级流程）。
#[test]
fn a_return_triggers_respect_staleness_and_drafts() {
    let common = std::fs::read_to_string("static/js/common.js").expect("common.js readable");
    let at = common
        .find("export const refetchOnReturn = (reload) =>")
        .expect("common.js 应有导出的回到本页重验登记助手");
    let restore = &common[at..];
    let restore = &restore[..restore.find("\n};\n").expect("登记助手应有结尾")];
    for (marker, why) in [
        (
            "addEventListener(\"pageshow\", (e) => { if (e.persisted) attempt(false); });",
            "bfcache 恢复必验——发的是不带 soft 的票",
        ),
        (
            "document.addEventListener(\"visibilitychange\", () => { if (document.visibilityState === \"visible\") soft(); });",
            "切回本页（回到可见）起一次重验，带 soft 票；离开（到 hidden）不验",
        ),
        (
            "addEventListener(\"online\", () => { if (document.visibilityState === \"visible\") soft(); });",
            "网络恢复起一次重验，带 soft 票；页面不可见时不验，等回到可见那一次",
        ),
        (
            "const soft = () => attempt(true);\n",
            "切回本页与网络恢复这两个触发面发的是 soft 票",
        ),
        (
            "if (active) return;\n    const ticket = (restoreTicket = isSoft ? { soft: true } : {});\n    active = ticket;\n",
            "这份登记起的重验在途时后到的触发算同一次（真实恢复时 visibilitychange 先于 pageshow 到，不这么办一次恢复重发两遍读）；soft 票带标记",
        ),
        (
            "if (restoreTicket === ticket) restoreTicket = null;\n        if (active === ticket) active = null;\n",
            "加载函数落定之后收票、清掉在途标记",
        ),
    ] {
        assert!(
            restore.contains(marker),
            "{why}（字面标记：改写时同步这里）：{restore}"
        );
    }
    let at = common
        .find("export const load = async (state, render, fn) => {")
        .expect("common.js 应有导出的页面加载助手 load");
    let load = &common[at..];
    let load = &load[..load.find("\n};\n").expect("函数应有结尾")];
    // 取票那一行须在取票即清之前——读晚一步拿到的永远是空票，放行条件就再也认不出 soft 票
    let take = load
        .find("const ticket = restoreTicket;\n")
        .expect("load 入口须先把票读出来");
    assert!(
        take < load
            .find("restoreTicket = null;\n")
            .expect("load 入口取票即清"),
        "票须在取票即清之前读出来（字面标记：改写时同步这里）：{load}"
    );
    for (marker, why) in [
        (
            "if (ticket?.soft && !((inflight.get(state) ?? 0) === 0 && !hasDraft() && Date.now() - (landedAt.get(state) ?? 0) >= STALE_MS)) return false;\n",
            "soft 票的放行条件缺一不可：没有别的加载在途、页面主体里没有用户的草稿、距上一次落地满 STALE_MS（没落地过算陈旧）；没放行回 false——不发读、不动画面与 state",
        ),
        (
            "inflight.set(state, (inflight.get(state) ?? 0) + 1);\n  try {\n    result = await fn();\n",
            "取数在途计入——soft 票据此不顶掉在途的那一次",
        ),
        (
            "    return false;\n  } finally {\n    inflight.set(state, inflight.get(state) - 1);\n  }\n",
            "取数落定（成功、失败都算）之后减回来",
        ),
        (
            "if (seq !== state.loadSeq) return false;\n  landedAt.set(state, Date.now());\n",
            "落地（含没变的那一次）记下落地时刻——soft 票的陈旧度看它",
        ),
    ] {
        assert!(
            load.contains(marker),
            "{why}（字面标记：改写时同步这里）：{load}"
        );
    }
    assert_eq!(
        load.matches("landedAt.set(").count(),
        1,
        "落地时刻只在成功落地那一处记、失败不记——记了，合盖睡醒时切回那次失败会把一两秒后的网络恢复挡在陈旧度外面（字面标记：改写时同步这里）：{load}"
    );
    for (marker, why) in [
        ("const STALE_MS = 5000;", "落地多久算陈旧：5 秒"),
        (
            "const landedAt = new WeakMap();",
            "落地时刻按 state 记（弱引用——页面的 state 换了，旧条目跟着回收）",
        ),
        (
            "const inflight = new WeakMap();",
            "在途计数按 state 记（弱引用）",
        ),
        (
            "const dropGone = () => {\n  for (const el of drafts) if (!el.isConnected) drafts.delete(el);\n};\n",
            "控件随重画离开文档就不再算草稿",
        ),
        (
            "const noteEdit = (e) => {\n  dropGone();\n",
            "每来一个输入 / 改选事件先清掉离开文档的控件——它们钉着旧的页面主体子树",
        ),
        (
            "if (e.isTrusted && e.target instanceof Element && e.target.closest(\"#page-body\")) drafts.add(e.target);",
            "草稿只认用户的事件、只认页面主体里的控件（模态框挂在 body 下，不算）",
        ),
        (
            "document.addEventListener(\"input\", noteEdit);\ndocument.addEventListener(\"change\", noteEdit);\n",
            "输入与改选都记",
        ),
        (
            "const hasDraft = () => {\n  dropGone();\n  return drafts.size > 0;\n};\n",
            "判草稿之前也清一遍，之后看集合空不空",
        ),
    ] {
        assert!(common.contains(marker), "{why}（字面标记：改写时同步这里）");
    }
}

/// 回到本页起的重验走后台：有票且加载过才不盖遮罩、不置 `inert`、入口不渲染；返回值与上一次落地逐字相同就回 `"same"`、
/// 不重画；失败只出横幅。登记在上一条用例、soft 票的放行条件在下一条用例，深语义见
/// `docs/specs/2026-12-25-restore-revalidate-background.md` §二——这里只钉改变画面的字面，行为由浏览器套件验（页面套件的恢复重验段与助手级时序矩阵）。
#[test]
fn a_restore_revalidation_runs_in_the_background() {
    let common = std::fs::read_to_string("static/js/common.js").expect("common.js readable");
    let at = common
        .find("export const load = async (state, render, fn) => {")
        .expect("common.js 应有导出的页面加载助手 load");
    let load = &common[at..];
    let load = &load[..load.find("\n};\n").expect("函数应有结尾")];
    for (marker, why) in [
        (
            "const background = restoreTicket !== null && state.loaded === true;\n  restoreTicket = null;\n",
            "恢复重验认的是加载之前发的那张票，取票即清——有票且成功加载过才是后台（401 早退留下的首载那一帧照旧走首载分支）",
        ),
        (
            "if (background) {\n    body.classList.remove(\"lt-refetch\");\n    body.removeAttribute(\"aria-busy\");\n    body.inert = false;\n  } else if (state.loaded) {\n",
            "后台入口撤掉可能残留的重取遮罩与 inert（401 早退留下的那一帧带着它们进缓存），不盖新的",
        ),
        (
            "if (!background) render();\n",
            "后台入口不渲染——页面主体里的输入、焦点与展开态留着",
        ),
        (
            "const raw = JSON.stringify(result ?? {});\n  const same = background && raw === landed.get(state);\n  landed.set(state, raw);\n  if (same) return \"same\";",
            "返回值与上一次落地的逐字相同就回 \"same\"——不并入、不重渲染",
        ),
        (
            "if (!background) settle(); // 后台重验失败：画面不动，原因进横幅\n    banner(e.message);\n    return false;",
            "后台重验失败只记下错误、出横幅，画面不动",
        ),
    ] {
        assert!(
            load.contains(marker),
            "{why}（字面标记：改写时同步这里）：{load}"
        );
    }
    assert!(
        common.contains("const landed = new WeakMap();"),
        "助手须按 state 记上一次落地的返回值（弱引用——页面的 state 换了，旧条目跟着回收）（字面标记：改写时同步这里）"
    );
    let at = common
        .find("export const refetchOnReturn = (reload) =>")
        .expect("common.js 应有导出的回到本页重验登记助手");
    let restore = &common[at..];
    let restore = &restore[..restore.find("\n};\n").expect("登记助手应有结尾")];
    for (marker, why) in [
        (
            "const ticket = (restoreTicket = isSoft ? { soft: true } : {});\n",
            "回到本页之后先发票（恢复那一张不带 soft）——紧随其后的第一次加载凭它认出自己是后台重验、凭 soft 认出要不要按陈旧度放行",
        ),
        (
            ".then(() => reload({ background: true }))\n      .finally(() => {\n        if (restoreTicket === ticket) restoreTicket = null;\n",
            "加载函数带 { background: true } 调；它落定之后票没被取走就收回——不漏到之后的某一次加载上",
        ),
    ] {
        assert!(
            restore.contains(marker),
            "{why}（字面标记：改写时同步这里）：{restore}"
        );
    }
    // 接 background 的三个页面：加载函数接形参；用户发起的重取照旧在重读一开始就收起（memory-detail 的版本对比、审计页的
    // 展开态、统计页 runs 段的展开态与明细缓存——都不在 state 里），后台重验等落地之后按变没变再定（实体页的收尾是另一套，
    // 见下一条用例）
    for (file, keep, close, what) in [
        (
            "memory-detail.js",
            "if (!background) state.openDiff = null;",
            "if (background && landed === true) { state.openDiff = null; render(); }",
            "版本对比",
        ),
        (
            "audit.js",
            "if (!background) expanded = null;",
            "if (background && landed === true) { expanded = null; render(); }",
            "展开态",
        ),
        (
            "stats.js",
            "if (!background) { expandedRun = null; runDetail.clear(); }",
            "if (background && landed === true) { expandedRun = null; runDetail.clear(); render(); }",
            "展开态与明细缓存",
        ),
    ] {
        let src = std::fs::read_to_string(format!("static/js/{file}")).expect("页面模块可读");
        let at = src
            .find("async function reload({ background } = {}) {")
            .unwrap_or_else(|| {
                panic!("{file} 的 reload 须接 refetchOnReturn 传来的 background（字面标记：改写时同步这里）")
            });
        let reload = &src[at..];
        let reload = &reload[..reload.find("\n}\n").expect("函数应有结尾")];
        for (marker, why) in [
            (keep, format!("用户发起的重取照旧在重读一开始就收起{what}")),
            (
                "const landed = await load(state, render, async () => {",
                "取加载的返回值——落地并重画、没变、没落地三种去向不同".to_string(),
            ),
            (
                close,
                format!("后台重验且数据变了才在落地之后收起{what}（没变时展开着不动）"),
            ),
        ] {
            assert!(
                reload.contains(marker),
                "{why}（字面标记：改写时同步这里）：{reload}"
            );
        }
    }
    // transcript-detail 一处：收尾只认「落地并重画」（entities 的整段字面钉在列表页的守卫与下一条用例里）
    let tr = std::fs::read_to_string("static/js/transcript-detail.js")
        .expect("transcript-detail.js readable");
    assert!(
        tr.contains("if (landed === true) await loadRels();"),
        "会话详情页须在加载落地并重画之后才取提炼产出——恢复重验没变时不取（字面标记：改写时同步这里）"
    );
}

/// 实体页的后台重验失败不收起展开的详情卡：收尾的失败收起只认「屏上那一行还是占位」（用户发起的重读失败、后台重验失败
/// 而屏上是占位）；展开的是完整详情卡时留着它。行为由页面套件的三条实体页断言验（重读失败 / 切回重验失败时详情卡留着、
/// 屏上是占位的收起）——这里钉字面。
#[test]
fn a_failed_background_revalidation_keeps_the_expanded_entity_detail() {
    let src = std::fs::read_to_string("static/js/entities.js").expect("entities.js readable");
    let at = src
        .find("async function reload() {")
        .expect("entities.js 应有页面自己的重读函数 reload");
    let reload = &src[at..];
    let reload = &reload[..reload.find("\n}\n").expect("函数应有结尾")];
    let marker = "else if (landed === true || (state.loadError !== err0 && detailPending(open))) { expanded = null; render(); }";
    assert!(
        reload.contains(marker),
        "实体页的失败收起只认屏上那一行还是占位——后台重验失败而展开的是完整详情卡时留着它、那一块不重画（字面标记：改写时同步这里）：{reload}"
    );
}

/// 审计页回滚摘要的前后端线值同源：前端判回滚事件的 kind 线值须与
/// `lingtai_memory::events::EVENT_MEMORIES_ROLLED_BACK` 逐字一致；摘要走共享的
/// 状态名映射、文案键两表都在；详情页与审核页不再各留一份状态名映射。
#[test]
fn audit_rollback_brief_follows_the_rolled_back_kind() {
    let audit = std::fs::read_to_string("static/js/audit.js").expect("audit.js readable");
    let marker = "const ROLLBACK_KIND = ";
    let at = audit
        .find(marker)
        .unwrap_or_else(|| panic!("audit.js 缺 {marker:?}"));
    let rest = &audit[at..];
    let start = rest.find('"').expect("标记后应有双引号串") + 1;
    let front = &rest[start..start + rest[start..].find('"').expect("串未闭合")];
    assert_eq!(
        front,
        lingtai_memory::events::EVENT_MEMORIES_ROLLED_BACK,
        "前端判回滚事件的 kind 线值须与事件常量逐字一致"
    );
    assert_eq!(
        front, "memories.rolled_back",
        "落库的事件线值——改值即审计页摘要落回通用截断、订阅方按旧值收不到"
    );
    assert!(
        audit.contains("t(\"audit.brief.rollback\", {")
            && audit.contains("statusName(p.from_status)")
            && audit.contains("statusName(p.to_status)"),
        "回滚摘要应取文案键 audit.brief.rollback，状态名走共享映射：{audit}"
    );
    let i18n = std::fs::read_to_string("static/js/i18n.js").expect("i18n.js readable");
    assert_eq!(
        i18n.matches("\"audit.brief.rollback\":").count(),
        2,
        "文案键 audit.brief.rollback 两表各一条"
    );
    for f in ["static/js/memory-detail.js", "static/js/review.js"] {
        let s = std::fs::read_to_string(f).unwrap_or_else(|e| panic!("{f} readable: {e}"));
        assert!(
            !s.contains("const STATUS_NAME"),
            "{f} 不再各留一份状态名映射（用 common.js 的 statusName）"
        );
    }
}

/// 审计页「应用」摘要的前后端线值同源：`APPLIED_KINDS` 里的 kind 线值须与
/// `lingtai_memory::events` 的两个 applied 常量**集合相等**（多一枚、少一枚、改一个
/// 字符都红）——落库的事件 kind 改了而前端没跟，摘要就落回通用截断。
#[test]
fn audit_applied_brief_follows_the_applied_kinds() {
    let audit = std::fs::read_to_string("static/js/audit.js").expect("audit.js readable");
    let marker = "const APPLIED_KINDS = new Set([";
    let at = audit
        .find(marker)
        .unwrap_or_else(|| panic!("audit.js 缺 {marker:?}"));
    let rest = &audit[at + marker.len()..];
    let end = rest.find("]);").expect("集合字面量应以 ]); 收尾");
    let front: std::collections::BTreeSet<&str> = rest[..end]
        .split(',')
        .map(|s| s.trim().trim_matches('"'))
        .collect();
    assert_eq!(
        front,
        std::collections::BTreeSet::from([
            lingtai_memory::events::EVENT_MEMORY_EDIT_APPLIED,
            lingtai_memory::events::EVENT_MEMORY_DEPRECATE_APPLIED,
        ]),
        "前端判「应用」摘要的 kind 线值须与服务端两个 applied 常量集合相等"
    );
}

/// 页面脚本里没有空的分支体：`if (…) {` / `else {` 之后紧跟 `}`。把三元改写成早退时容易留下这种空分支——分支体挪到了
/// 够不着的一支上，画面拼出字面 null；没有断言盖住的那一面在浏览器级全套里看不出来。只看结构，不认语义。
#[test]
fn page_scripts_have_no_empty_branch_bodies() {
    let mut paths = std::fs::read_dir("static/js")
        .expect("static/js readable")
        .map(|e| e.expect("目录项").path())
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("js"))
        .collect::<Vec<_>>();
    paths.sort();
    let mut offenders = vec![];
    for path in paths {
        let src = std::fs::read_to_string(&path).expect("页面脚本可读");
        let s: Vec<char> = src.chars().collect();
        for (i, &c) in s.iter().enumerate() {
            if c != '{' {
                continue;
            }
            // 花括号里只有空白 = 空块
            let mut j = i + 1;
            while j < s.len() && s[j].is_whitespace() {
                j += 1;
            }
            if j == s.len() || s[j] != '}' {
                continue;
            }
            // 空块之前（跳过空白）是 `)` 或 `else`：if / else / 循环 / catch 的分支体（`=> {` 的空函数体不算）
            let mut k = i;
            while k > 0 && s[k - 1].is_whitespace() {
                k -= 1;
            }
            let mut m = k;
            while m > 0 && (s[m - 1].is_alphanumeric() || s[m - 1] == '_') {
                m -= 1;
            }
            let word: String = s[m..k].iter().collect();
            if (k > 0 && s[k - 1] == ')') || word == "else" {
                let line = s[..i].iter().filter(|&&x| x == '\n').count() + 1;
                offenders.push(format!("{}:{line}", path.display()));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "页面脚本里有空的分支体（机械改写的残留——分支体丢了）：{}",
        offenders.join("、")
    );
}
/// 外壳在回到本页时跟上（`common.js` 的 `init`）：恢复必读角标、必探一次身份面；切回与网络恢复走同一道门（陈旧度、读在途时不另起——
/// 必读必探那一次不认在途）；身份面探到的形态与建文档时不同才整页重载，外壳发起的重载遇到页面主体里的草稿或开着的模态框就让路
/// （恢复必探那一次不让路）；语言与主题在别处切过分别重载 / 重套。只钉改变行为的字面，行为由页面套件验（三十四条）。
#[test]
fn a_shell_refreshes_on_return() {
    // 深语义见 `docs/specs/2026-12-27-shell-refresh-on-return.md` §二、`docs/specs/2026-12-27-shell-staleness-on-success.md` §二、
    // `docs/specs/2026-12-27-shell-inflight-dedupe.md` §二 与 `docs/specs/2026-12-27-shell-identity-closeout.md` §二
    let common = std::fs::read_to_string("static/js/common.js").expect("common.js readable");
    // 全文先剔注释再切片（模块级 body / ordered）：切片上的钉同一个口径——头被注释劫持不误红、
    // 块注释包住整段也漏不掉；等长空白，字节偏移与原文一致
    let common_code = blank_js_comments(&common);
    // 三个监听各登记一次、各带各的门；角标只有必读那一次不看陈旧度；建文档时记下的结论、档案、语言与两个时刻各有来源
    for (what, marker) in [
        (
            "恢复只认带 persisted 的 pageshow，必读必探",
            "addEventListener(\"pageshow\", (e) => { if (e.persisted) shellReturn(true); });\n",
        ),
        (
            "切回只认变可见，按陈旧度",
            "document.addEventListener(\"visibilitychange\", () => { if (document.visibilityState === \"visible\") shellReturn(false); });\n",
        ),
        (
            "网络恢复走软的那一路（角标与身份面同一道门），可见才读",
            "addEventListener(\"online\", () => { if (document.visibilityState === \"visible\") setTimeout(shellSoft, 0); });\n",
        ),
        (
            "角标的陈旧度与在途门：只有必读那一次不看（在途时来的切回 / 网络恢复 / 轮询不另起）",
            "if (!force && (badgeInflight > 0 || Date.now() - badgeAt < STALE_MS)) return;\n",
        ),
        (
            "角标的在途计数（初值 0，只声明一次）",
            "let badgeInflight = 0;",
        ),
        (
            "身份面的在途计数（初值 0，只声明一次）",
            "let identityInflight = 0;",
        ),
        (
            "建文档那次探到的结论记下来（回到本页时拿它比）",
            "face = got;\n",
        ),
        (
            "建文档那次的档案记下来（回到本页时拿它比）",
            "profile = p;\n",
        ),
        (
            "角标读成才记下时刻（记在哪一步之后另钉）",
            "badgeAt = Date.now();\n",
        ),
        ("建文档时的语言取自 cookie", "const builtLang = lang();\n"),
        (
            "建文档时身份面的结论与起读时刻（不钉行尾——那一行后面带一句注释）",
            "let face = \"unknown\"; let faceAt = Date.now();",
        ),
        (
            "角标的必读旗缺省为假：软的那一路不传参，靠陈旧度那道门",
            "async function refreshReviewBadge(force = false) {\n",
        ),
    ] {
        assert_eq!(
            common.matches(marker).count(),
            1,
            "{what}（字面标记：改写时同步这里）"
        );
    }
    // 建文档那一次必读（钉在 startReviewBadge 里——恢复必读那一次在 shellReturn 的回调里，同一字面）
    assert!(
        body(&common_code, "function startReviewBadge() {", "\n}\n")
            .contains("refreshReviewBadge(true);"),
        "建文档那一次必读角标（字面标记：改写时同步这里）"
    );
    // 角标那条读：走 api()（401 交封装的统一处置——去登录只发起一次、先探身份面；函数自己不写 401 的分支）、
    // 其余失败静默返回、自己带可见门
    let badge_read = body(
        &common_code,
        "async function refreshReviewBadge(force = false) {",
        "\n}\n",
    );
    for marker in [
        "const s = await api(\"/api/stats\");\n",
        "if (document.visibilityState !== \"visible\") return;\n",
    ] {
        assert!(
            badge_read.contains(marker),
            "refreshReviewBadge 缺 {marker:?}（字面标记：改写时同步这里）"
        );
    }
    assert!(
        !badge_read.contains("fetch(") && !badge_read.contains("if (!r.ok) return;"),
        "refreshReviewBadge 走 api()——原生 fetch 与静默的非 2xx 早退是批 N 三十一级的取舍，401 的处置已收进封装"
    );
    // 时刻记在读成之后：读失败（抛出）不算读过，紧接着的切回 / 网络恢复照常再试
    ordered(
        badge_read,
        &[
            "const s = await api(\"/api/stats\");\n",
            "badgeAt = Date.now();\n",
        ],
        "角标的时刻",
    );
    // 在途计数：置位在发读之前、清位挂在 finally 上（读成、抛出都清位）——读在途时来的切回 / 网络恢复 / 轮询不另起
    ordered(
        badge_read,
        &[
            "badgeInflight += 1;\n",
            "const s = await api(\"/api/stats\");\n",
            "} finally { badgeInflight -= 1; }\n",
        ],
        "角标的在途计数",
    );
    // 语言变了才重载（重载给草稿让路——让路时往下照做，不 return）；主题重套；两条读排到下一个任务，同一轮里接连到的触发并进同一个
    // 待执行的槽；必读必探那一次各带必读 / 必探旗，软的那一路走 shellSoft
    let shell_return = body(&common_code, "const shellReturn = (force) => {", "\n  };\n");
    for marker in [
        "if (lang() !== builtLang && reloadShell(force)) return;\n",
        "applyTheme(localStorage.getItem(THEME_KEY) ?? \"auto\");\n",
        "returnForce = returnForce || force;\n",
        "if (returnTimer === null) {\n",
        "returnTimer = setTimeout(() => {\n",
        "returnTimer = null;\n",
        "const forced = returnForce;\n",
        "returnForce = false;\n",
        "if (forced) { refreshReviewBadge(true); checkIdentity(true); } else shellSoft();\n",
    ] {
        assert!(
            shell_return.contains(marker),
            "shellReturn 缺 {marker:?}（字面标记：改写时同步这里）"
        );
    }
    assert_eq!(
        shell_return.matches("location.reload()").count(),
        0,
        "shellReturn 里不直接调整页重载——语言那一次也经 reloadShell（草稿让路只此一处）"
    );
    // 软的那一路（切回 / 网络恢复共用）：角标按陈旧度读（不传必读旗）；身份面的门在调用处那一行——陈旧度 + 在途，不传必探旗
    let shell_soft = body(&common_code, "const shellSoft = () => {", "\n  };\n");
    assert_eq!(
        shell_soft
            .lines()
            .map(str::trim)
            .filter(|l| *l == "refreshReviewBadge();")
            .count(),
        1,
        "软的那一路：角标这条读不带必读旗（字面标记：改写时同步这里）"
    );
    assert_eq!(
        shell_soft
            .lines()
            .map(str::trim)
            .filter(|l| *l == "if (Date.now() - faceAt >= STALE_MS && identityInflight === 0) checkIdentity(false);")
            .count(),
        1,
        "软的那一路：身份面过陈旧度与在途两道门才探、不带必探旗（字面标记：改写时同步这里）"
    );
    // 外壳发起的整页重载都从 reloadShell 走：软的那一次（不带必核旗）遇到页面主体里的草稿或开着的模态框就让路，不让路才真的重载
    let reload_shell = body(
        &common_code,
        "const reloadShell = (forced) => {",
        "\n  };\n",
    );
    for marker in [
        "if (!forced && (hasDraft() || document.querySelector(\"dialog[open]\"))) return false;\n",
        "location.reload();\n",
        "return true;\n",
    ] {
        assert!(
            reload_shell.contains(marker),
            "reloadShell 缺 {marker:?}（字面标记：改写时同步这里）"
        );
    }
    assert_eq!(
        reload_shell.matches("return").count(),
        2,
        "reloadShell 里的 return 恰两个：让路那一处与已发起重载那一处"
    );
    // 身份面：探到的形态与建文档时不同才整页重载——换了人 / 权限面变了 / 探到信任态而建文档时不是信任态 / 建文档时探不出结论或会话
    // 已失效而现在探到 on；探不出结论与会话已失效不动。回到本页时拿它比的两个来源（建文档的结论、再探的那一次）与早退都钉死
    let identity = body(
        &common_code,
        "const checkIdentity = (forced) => {",
        "\n  };\n",
    );
    for marker in [
        "const built = face;\n",
        "selfFace.then(() => probeSelfFace()).then(({ face: now, profile: p }) => {\n",
        "if (now !== \"on\") return;\n",
        "{ profile = p; return; }\n",
    ] {
        assert!(
            identity.contains(marker),
            "checkIdentity 缺 {marker:?}（字面标记：改写时同步这里）"
        );
    }
    // 探到信任态而建文档时不是信任态才重载：去空白的整行相等（条件收窄 / 放宽都钉得住）
    assert_eq!(
        identity
            .lines()
            .map(str::trim)
            .filter(|l| *l
                == "if (now === \"off\" && built !== \"off\") { reloadShell(forced); return; }")
            .count(),
        1,
        "信任态那一支整行相等（字面标记：改写时同步这里）"
    );
    // 在途计数：置位在再探之前、清位挂在链尾的 finally 上（探出结论 / unknown / 抛出都清位）——探在途时来的切回 / 网络恢复不另起
    // （门在调用处那一行，必探那一次不认它）。再探排在建文档那一探（selfFace）之后：那一探还在途时 face 是初值 unknown，抢在它
    // 前面再探、或在它落定之前取结论，都会把同一个人判成「建文档时探不出结论而现在有了」白重载一次——所以结论在再探的回调里取
    ordered(
        identity,
        &[
            "identityInflight += 1;\n",
            "selfFace.then(() => probeSelfFace())",
            ".then(({ face: now, profile: p }) => {\n",
            "const built = face;\n",
        ],
        "身份面的在途计数与再探的次序",
    );
    // 结论只在回调里读：再探那一环之前不出现 face 这个标识符（换名字在链外先读一次也红；selfFace / probeSelfFace 是别的标识符），
    // 回调体的第一条语句就是取结论。切片取自剔注释的全文（与 NA-2 同一个口径）：注释里提到 face、回调体内独占一行的注释都不算；
    // `.then(` 那一行行尾不挂注释——挂了下面的 THEN_LINE 找不到（它是 THEN_LINE 的尾字面，钉法不动），守卫红
    const THEN_LINE: &str = ".then(({ face: now, profile: p }) => {\n";
    let then_at = identity
        .find(THEN_LINE)
        .expect("checkIdentity 应有再探的那一环");
    let built_at = identity
        .find("const built = face;")
        .expect("checkIdentity 应有「建文档时的结论」那一行");
    assert!(
        !Regex::new(r"\bface\b")
            .unwrap()
            .is_match(&identity[..then_at])
            && built_at > then_at + THEN_LINE.len()
            && identity[then_at + THEN_LINE.len()..built_at]
                .trim()
                .is_empty(),
        "checkIdentity 的结论在再探的回调之外读了、或不是回调的第一条语句（字面标记：改写时同步这里）"
    );
    // 标记里嵌着产品代码的块注释：标记也先过一遍 blank_js_comments 再比（两边都剔注释）——比较不再依赖注释的文案
    // （改文案不红），改长度仍红（与修前一样由「字面标记：改写时同步这里」管）
    const IDENTITY_TAIL: &str = "}).catch(() => { /* 静默：下一次回到本页再探 */ }).finally(() => { identityInflight -= 1; });\n";
    assert!(
        identity.contains(&blank_js_comments(IDENTITY_TAIL)),
        "checkIdentity 的在途计数挂在链尾的 finally 上（字面标记：改写时同步这里）"
    );
    // 时刻记在探出结论之后：探不出结论（unknown）早退、不记——紧接着的切回照常再探。从记时刻那一行到比较行开头钉成一整段
    // （邻接钉）：中间插任何语句都红——另起一行 throw 这种不用 return 的退出也钉得住；早退的行数与 return 词元数两条留作第二道
    // 邻接钉两侧逐行去掉首尾空白再比（空行不去）：缩进一改、内容不变不该红
    let strip_indent = |s: &str| s.lines().map(str::trim).collect::<Vec<_>>().join("\n");
    ordered(
        &strip_indent(identity),
        &[
            "if (now === \"unknown\") return;\n",
            "faceAt = Date.now();\nif (now === \"off\" && built !== \"off\") { reloadShell(forced); return; }\nif (now !== \"on\") return;\nif (built === \"on\" && ",
        ],
        "身份面的时刻",
    );
    assert_eq!(
        identity.matches("faceAt = Date.now();\n").count(),
        1,
        "身份面的时刻只记一处（字面标记：改写时同步这里）"
    );
    // 早退恰这两处、依次如此：建文档时探不出结论的文档回到本页也探（早退里没有「建文档时探不出结论就走」那一条）
    assert_eq!(
        identity
            .lines()
            .map(str::trim)
            .filter(|l| l.ends_with("return;"))
            .collect::<Vec<_>>(),
        [
            "if (now === \"unknown\") return;",
            "if (now !== \"on\") return;",
        ],
        "checkIdentity 的早退恰两处、依次如此"
    );
    // 总数另按 return 词元数钉：上面按「行尾 return;」数，钉不住不带分号、行尾带注释、写成单行块的三种等价写法（各多一个词元）
    assert_eq!(
        identity.matches("return").count(),
        4,
        "checkIdentity 里的 return 恰四个：两处早退 + 信任态那一支 + 「同一个人只换档案」那一处"
    );
    // 「同一个人只换档案」的判定：去空白的整行相等——后面追加子句（判定收窄）也钉得住
    assert_eq!(
        identity
            .lines()
            .map(str::trim)
            .filter(|l| *l == "if (built === \"on\" && p?.username === profile?.username && p?.is_super === profile?.is_super) { profile = p; return; }")
            .count(),
        1,
        "同一个人的判定整行相等（字面标记：改写时同步这里）"
    );
    assert_eq!(
        identity.matches("location.reload()").count(),
        0,
        "checkIdentity 里不直接调整页重载——两处都经 reloadShell（草稿让路只此一处）"
    );
    assert_eq!(
        identity.matches("reloadShell(forced);").count(),
        2,
        "checkIdentity 里的整页重载两处：信任态那一支与换了人那一处，都经 reloadShell"
    );
    assert_eq!(
        identity
            .lines()
            .filter(|l| l.trim() == "reloadShell(forced);")
            .count(),
        1,
        "换了人那一处的重载独占一行、前面不带条件"
    );
    let mut after = identity
        .lines()
        .map(str::trim)
        .skip_while(|l| !l.ends_with("{ profile = p; return; }"));
    assert!(
        after.next().is_some(),
        "checkIdentity 应有「同一个人只换档案」那一行"
    );
    assert_eq!(
        after.next(),
        Some("reloadShell(forced);"),
        "重载紧跟在那一行之后、前面不带条件（条件换行包花括号也钉得住）"
    );
    assert!(
        after.next().is_some_and(|l| l.starts_with("}).catch(")),
        "重载之后就是 .catch"
    );
    assert_eq!(
        common.matches("location.reload()").count(),
        1,
        "外壳自己发起的整页重载只在 reloadShell 里"
    );
    assert_eq!(
        common.matches("reloadShell(").count(),
        3,
        "reloadShell 的调用恰三处：语言 / 信任态 / 换了人（定义另由切片头钉；字面标记：改写时同步这里）"
    );
    // 建文档那次探测的分流没变：探测抽在 probeSelfFace 里，两条读都是原生 fetch、不走 api()
    let probe = body(
        &common_code,
        "const probeSelfFace = async () => {",
        "\n};\n",
    );
    for marker in [
        "fetch(\"/api/me/profile\", { credentials: \"same-origin\" })",
        "if (r.status !== 401) return { face: \"unknown\" };\n",
        "fetch(\"/api/stats\", { credentials: \"same-origin\" })",
        "return s.ok ? { face: \"off\" } : { face: s.status === 401 ? \"gone\" : \"unknown\" };\n",
    ] {
        assert!(
            probe.contains(marker),
            "probeSelfFace 缺 {marker:?}（字面标记：改写时同步这里）"
        );
    }
    assert!(
        common.contains("const selfFace = probeSelfFace()\n"),
        "建文档那次探测走 probeSelfFace"
    );
}

/// `api()` 的 401 分流：去登录收成 `api.js` 的一个入口、一次离开只导航一次（bfcache 恢复时复位）；读答 401 先探
/// 身份面，信任态的不去登录页（该形态下 `/login` 是 404）而按普通失败落地；加载助手认显式的「正在跳登录」标记；
/// 角标那条读回到 `api()`。深语义见 `docs/specs/2026-12-27-api-401-routing.md` §二——这里只钉字面。
#[test]
fn api_401_redirect_is_deduped_and_face_aware() {
    let read = |f: &str| {
        std::fs::read_to_string(format!("static/js/{f}"))
            .unwrap_or_else(|e| panic!("{f} readable: {e}"))
    };
    let api = read("api.js");
    let common = read("common.js");
    // 全文先剔注释再切片（模块级 body / ordered）：切片上的钉同一个口径——头被注释劫持不误红、块注释包住整段
    // 也漏不掉；等长空白，字节偏移与原文一致（下面的导航偏移照旧对得上扫描器）
    let code = blank_js_comments(&api);
    // 角标那条读的切片取自剔注释的 common.js（同一个口径）
    let common_code = blank_js_comments(&common);
    let profile = read("profile.js");
    let consent = read("oauth-consent.js");
    const REDIRECT: &str = "location.href = \"/login\";";
    // 去登录的单点：判重、置位、导航三步依次——一次离开只导航一次
    const TO_LOGIN: &str = "export const toLogin = () => {";
    let to_login = body(&code, TO_LOGIN, "\n};\n");
    ordered(
        to_login,
        &["if (leaving) return;\n", "leaving = true;\n", REDIRECT],
        "toLogin",
    );
    // 去重的状态是模块级的；文档从 bfcache 恢复出来时复位——那份文档又活了，会话仍失效时重验读答 401 要能再去登录页
    assert!(
        api.contains("let leaving = false;\n"),
        "去重的状态是模块级的"
    );
    assert!(
        api.contains(
            "addEventListener(\"pageshow\", (e) => { if (e.persisted) leaving = false; });\n"
        ),
        "去重的状态须在文档从 bfcache 恢复出来时复位（字面标记：改写时同步这里）"
    );
    assert_eq!(
        api.matches("leaving = false;").count(),
        2,
        "状态只在声明时与恢复时是 false——别处再清，同一轮里后到的 401 又会各起一次导航"
    );
    // 全前端脚本里去登录页的导航只此一处（vendor 除外），且正是 toLogin 里导航那一行：先剔注释再找——赋值与 assign / replace、
    // 三种引号、/login 与 /app/login、带查询串或锚点都算（扫描器的自检样例见 login_navigation_scanner_examples）
    // 偏移取自 toLogin 切片本身：对全文取首个字面的话，toLogin 之前出现的同款字面（如串里的样例文本——剔注释
    // 不剔串内容）会让偏移指到别处；这一枚钉的是「恰在 toLogin 里」
    let to_login_at = code.find(TO_LOGIN).expect("api.js 里应有 toLogin");
    let in_to_login = to_login
        .find(REDIRECT)
        .expect("api.js 的 toLogin 里应有导航");
    let redirect_at = to_login_at + in_to_login;
    let mut redirecting = Vec::new();
    for path in tree_files("static/js") {
        let name = path.to_string_lossy().replace('\\', "/");
        if name.contains("/vendor/") {
            continue;
        }
        let src = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("{} readable: {e}", path.display()));
        redirecting.extend(
            login_navigations(&src)
                .into_iter()
                .map(|at| format!("{name}@{at}")),
        );
    }
    assert_eq!(
        redirecting,
        vec![format!("static/js/api.js@{redirect_at}")],
        "去登录页的导航只许在 api.js 的 toLogin 里——页面模块经 toLogin()"
    );
    // 401 的处置：先现探身份面，信任态（off）不去登录页；其余去。判定在导航之前。on401 是模块内部的函数，不导出
    let on_401 = body(&code, "async function on401() {", "\n}\n");
    // 不导出：定义不带 export——同一行或另起一行都算，export default 也算（先剔注释，注释里写着不算）。
    // 计数钉数的是名字出现的次数——export 不带名字，钉不住它；导出块（export { on401 }）与注释里再提都多一次名字，计数钉管
    assert!(
        !Regex::new(r"\bexport\s+(?:default\s+)?async\s+function\s+on401\s*\(")
            .unwrap()
            .is_match(&code),
        "on401 不导出——定义带 export 就红（export default 也算）"
    );
    assert_eq!(
        api.matches("on401").count(),
        2,
        "on401 在 api.js 里只有定义与 reject 里的调用——注释里再提这个名字会多出来"
    );
    ordered(
        on_401,
        &[
            "if (faceProbe && (await probeFace()).face === \"off\") return false;\n",
            "toLogin();\n",
            "return true;\n",
        ],
        "on401",
    );
    assert_eq!(
        on_401.matches("toLogin();").count(),
        1,
        "on401 里去登录只一次"
    );
    // 探针由外壳注册：api.js 不 import common.js（依赖方向是 common.js → api.js）；注册在 probeSelfFace 定义之后
    assert!(
        api.contains("export const setFaceProbe = "),
        "api.js 须导出探针的注册口"
    );
    assert!(
        !api.contains("from \"./common.js\""),
        "api.js 不得 import common.js"
    );
    assert_eq!(
        common.matches("setFaceProbe(probeSelfFace);").count(),
        1,
        "外壳恰注册一次"
    );
    let probe_at = common
        .find("const probeSelfFace = ")
        .expect("common.js 应有 probeSelfFace");
    let register_at = common
        .find("setFaceProbe(probeSelfFace);")
        .expect("common.js 应注册探针");
    assert!(register_at > probe_at, "注册在 probeSelfFace 定义之后");
    // 注册是模块体顶层的语句（行首顶格）——不挂进 init() 之类的函数体，页面模块调 init 之前探针就已就位
    assert_eq!(
        common
            .lines()
            .filter(|l| l.starts_with("setFaceProbe(probeSelfFace);"))
            .count(),
        1,
        "探针注册在模块体顶层（行首顶格；字面标记：改写时同步这里）"
    );
    // 在途的探共用：同一轮里多个 401 只发一次档案读。切片收到链尾的 `}));` 为止——归一化那一段是多行、行内带分号，收到第一个 `;` 会截短
    let probe_face = body(&code, "const probeFace = ", "}));\n");
    assert!(
        probe_face.contains("probing ??=")
            && probe_face.contains(".finally(() => { probing = null; })"),
        "在途的探共用一个 Promise、落定清位（字面标记：改写时同步这里）"
    );
    // 探针违约时兜底：控制台报出来、按「探不出结论」落地，不把探针的错抛给调用方——落定值不合形与 reject 各有报出口，
    // 两个兜底都在清在途位之前。归一化那一段钉三层、专钉在前：这里只钉两端（那一环的起点、收尾紧接 reject 的兜底），判据另钉一枚，
    // 整段钉一枚兜底压在后头——改动判据或两端的变异先红在各自的专钉上
    ordered(
        probe_face,
        &[
            "probing ??= Promise.resolve()",
            ".then(() => faceProbe())",
            ".then((r) => {\n",
            "  })\n  .catch((e) => { console.error(\"face probe rejected\", e); return { face: \"unknown\" }; })\n",
            ".finally(() => { probing = null; })",
        ],
        "probeFace",
    );
    // 归一化的判据只认「带 face 字符串的对象」：切片取自剔注释的全文（与 NA-2 同一个口径：行尾的注释不算）、
    // 去空白的整行相等——放宽 / 收窄 / 判反 / 去掉空值短路都红
    assert_eq!(
        probe_face
            .lines()
            .map(str::trim)
            .filter(|l| *l == "if (r && typeof r.face === \"string\") return r;")
            .count(),
        1,
        "归一化的判据整行相等（字面标记：改写时同步这里）"
    );
    // probeFace 的函数体逐行去空白之后恰是下面九行（切片取自剔注释的全文，与 NA-2 同一个口径：段间与行尾的注释不算；
    // 第九行是切片的尾——它行尾挂注释时 `}));` 后面跟的不是换行，body() 取不到尾，红在「之后应有 }));」）——
    // 整段里任何一处夹语句、少一行、换次序都红。放在次序钉与判据钉之后：
    // 去掉归一化那一环、改动判据一类的变异先红在各自的专钉上，这一枚接住它们盖不到的（判据之前夹语句、环与环之间再挂一环、报出来之后夹语句……）
    let mut body_lines = probe_face
        .split('\n')
        .map(str::trim)
        .filter(|l| !l.is_empty());
    for want in [
        "const probeFace = () => (probing ??= Promise.resolve()",
        ".then(() => faceProbe())",
        ".then((r) => {",
        "if (r && typeof r.face === \"string\") return r;",
        "console.error(\"face probe malformed\", r);",
        "return { face: \"unknown\" };",
        "})",
        ".catch((e) => { console.error(\"face probe rejected\", e); return { face: \"unknown\" }; })",
        ".finally(() => { probing = null; }));",
    ] {
        let got = body_lines.next().unwrap_or("");
        assert!(
            got == want,
            "probeFace 的函数体应恰是这九行——先剔注释、逐行去空白（字面标记：改写时同步这里）：应见 {want:?}，实见 {got:?}"
        );
    }
    // 三个入口共用 reject()：401 之后不再各自导航
    const ENTRY: &str = "if (resp.status === 401) await reject(resp);";
    for (name, head) in [
        ("api", "export async function api(path, opts = {}) {"),
        ("apiRaw", "export async function apiRaw(path) {"),
        (
            "apiMeta",
            "export async function apiMeta(path, opts = {}) {",
        ),
    ] {
        let f = body(&code, head, "\n}\n");
        assert_eq!(
            f.matches(ENTRY).count(),
            1,
            "{name} 的 401 分流须经 reject()"
        );
        assert!(!f.contains("location.href"), "{name} 不得自己导航");
    }
    assert_eq!(
        api.matches(ENTRY).count(),
        3,
        "三个入口的 401 分流都经 reject()"
    );
    // reject()：去了登录页才抛 unauth()（带 redirecting——加载助手据此早退）；信任态的 401 走 fail()，按普通失败抛
    let reject = body(&code, "const reject = async (resp) => {", "\n};\n");
    ordered(
        reject,
        &[
            "if (await on401()) throw unauth();\n",
            "await fail(resp);\n",
        ],
        "reject",
    );
    assert!(
        api.contains(
            "const unauth = () => Object.assign(new Error(t(\"api.unauth\")), { status: 401, redirecting: true });"
        ),
        "unauth() 须挂 redirecting = true（字面标记：改写时同步这里）"
    );
    assert_eq!(
        api.matches("throw unauth();").count(),
        1,
        "unauth() 只在 reject() 里抛"
    );
    // 加载助手认显式的「正在跳登录」标记，不再按状态码认——信任态的 401 照常落地
    assert!(
        common.contains(
            "if (e.redirecting || seq !== state.loadSeq) return false;\n    state.loadError = e;\n"
        ),
        "加载助手的早退须认 redirecting（字面标记：改写时同步这里）"
    );
    assert!(
        !common.contains("e.status === 401"),
        "加载助手不再按状态码认「正在跳登录」"
    );
    // 角标那条读回到 api()：401 交封装的统一处置；在途计数置位在发读之前、时刻记在读成之后
    let badge = body(
        &common_code,
        "async function refreshReviewBadge(force = false) {",
        "\n}\n",
    );
    assert!(
        !badge.contains("fetch("),
        "角标那条读不走原生 fetch——401 的处置只在封装一处"
    );
    ordered(
        badge,
        &[
            "badgeInflight += 1;\n",
            "const s = await api(\"/api/stats\");\n",
            "badgeAt = Date.now();\n",
        ],
        "角标读",
    );
    // 个人设置页「会话已失效」的跳转经同一个入口；页面模块统一从 common.js 取
    const FROM_COMMON: &str = "} from \"./common.js\";";
    let profile_import = profile
        .lines()
        .find(|l| l.starts_with("import {") && l.ends_with(FROM_COMMON))
        .expect("profile.js 须从 common.js 取助手");
    let imported: Vec<&str> = profile_import
        ["import {".len()..profile_import.len() - FROM_COMMON.len()]
        .split(',')
        .map(str::trim)
        .collect();
    assert!(
        imported.contains(&"toLogin"),
        "profile.js 须 import toLogin：{profile_import}"
    );
    assert!(
        profile.contains("toLogin();"),
        "个人设置页的跳转须经 toLogin()"
    );
    assert!(
        !profile.contains(REDIRECT),
        "profile.js 不得自己导航去登录页"
    );
    assert!(
        common.contains("export { $, api, esc, toLogin };\n"),
        "common.js 须再导出 toLogin"
    );
    // 授权同意页认同一个标记（此前按文案字面认）
    assert!(
        consent.contains("if (e && e.redirecting) return;\n"),
        "授权同意页须认 redirecting（字面标记：改写时同步这里）"
    );
    assert!(
        !consent.contains("e.message === t(\"api.unauth\")"),
        "授权同意页不再按文案字面认「正在跳登录」"
    );
}

/// 源码守卫的登录导航扫描器（`blank_js_comments` + `login_navigations`）的自检样例：写法都认、注释里的字面不算、
/// 像注释定界的东西在串 / 正则 / 模板串里不截断扫描、地址之后的边界。改扫描器先红在这里。
#[test]
fn login_navigation_scanner_examples() {
    const CASES: &[(&str, usize)] = &[
        // 导航的写法都认
        ("location.href = \"/login\";\n", 1),
        ("location.href='/login';\n", 1),
        ("location.href = `/login`;\n", 1),
        ("window.location.assign(\"/app/login\")\n", 1),
        ("document.location.replace('/login?next=%2Fapp')\n", 1),
        ("location = \"/login\"\n", 1),
        ("location.href = \"/login#top\";\n", 1),
        // 注释里的字面不算：行注释、块注释、行尾注释
        ("// location.href = \"/login\";\n", 0),
        ("/* location.assign(\"/login\") */\n", 0),
        (
            "// 去登录页：location.href = \"/login\";\nexport const go = () => toLogin();\n",
            0,
        ),
        ("const u = \"/login\"; // location.href = \"/login\";\n", 0),
        // 串里的字面照算（保守方向：只认得出注释，不剔串内容）
        ("const tip = 'location.href = \"/login\"';\n", 1),
        ("const tip = \"location.assign('/login')\";\n", 1),
        // 像注释定界的东西在串 / 正则 / 模板串里不截断扫描
        (
            "const s = \"// not a comment\"; location.href = \"/login\";\n",
            1,
        ),
        (
            "const s = '/* not a comment */'; location.href = \"/login\";\n",
            1,
        ),
        (
            "esc = (s) => s.replace(/[&<>\"']/g, \"\"); location.href = \"/login\";\n",
            1,
        ),
        (
            "x.replace(/\\/*_/g, \"\"); location.href = \"/login\";\n",
            1,
        ),
        ("const t = `https:////x`; location.href = \"/login\";\n", 1),
        // 模板串插值里的注释与花括号
        (
            "const s = `${ /* location.href = \"/login\"; */ 1 }`; location.href = \"/app/\";\n",
            0,
        ),
        ("const s = `${x /* } */}`; location.href = \"/login\";\n", 1),
        (
            "const k = `a ${ { b: 1 } } // b`; location.href = \"/app/\";\n",
            0,
        ),
        // 地址之后的边界：不是登录页地址的不算
        ("location.href = \"/login/callback\";\n", 0),
        ("location.href = \"/app/loginx\";\n", 0),
        ("location.href = \"/x/login\";\n", 0),
        ("location.href = \"/api/login\";\n", 0),
    ];
    for (src, want) in CASES {
        let blanked = blank_js_comments(src);
        assert_eq!(blanked.len(), src.len(), "剔注释换等长空白：{src:?}");
        assert_eq!(login_navigations(src).len(), *want, "{src:?}");
    }
}
