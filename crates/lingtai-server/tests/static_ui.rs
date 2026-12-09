//! 静态前端基建冒烟（2026-12-01 试点）：/static/{*path} 泛型静态服务 +
//! /app/teams 试点入口。防穿越（`..`/空段/白名单外字符）→ 404；content-type
//! 按扩展名；磁盘直读（本测试只锁路由与安全面，不锁内容——内容免编译
//! 迭代是设计目标，逐字节断言反而钉死迭代）。

mod common;

use common::{DataDir, authed_test_app};

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use tower::ServiceExt;

const BOOTSTRAP: &str = "tok-static-ui-bootstrap";

/// oneshot 响应体读全（entities_graph.rs 同款形态）。
async fn body_string(resp: axum::http::Response<Body>) -> String {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8_lossy(&bytes).to_string()
}

#[tokio::test]
async fn static_assets_routes_content_type_and_traversal_guard() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);

    // app.css：200 + text/css（内嵌兜底恒在场——include_str!）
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
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok()),
        Some("text/css; charset=utf-8")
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
        ("/app/teams", "text/html; charset=utf-8"),
        ("/app/memories", "text/html; charset=utf-8"),
        ("/app/transcripts", "text/html; charset=utf-8"),
        ("/app/handoffs", "text/html; charset=utf-8"),
        ("/app/review", "text/html; charset=utf-8"),
        ("/app/users", "text/html; charset=utf-8"),
        ("/app/acl", "text/html; charset=utf-8"),
        ("/app/webhooks", "text/html; charset=utf-8"),
        ("/app/stats", "text/html; charset=utf-8"),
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
        if let Some(q1) = line.find('"') {
            if let Some(q2) = line[q1 + 1..].find('"') {
                ks.push(line[q1 + 1..q1 + 1 + q2].to_string());
            }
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
fn m114_feedback_ui_markers() {
    // M114/R8-B 冒烟：检索反馈面在磁盘源码在场（内容面不锁细节）
    let search = std::fs::read_to_string("static/js/search.js").expect("search.js readable");
    for marker in [
        "postFeedback",    // 打分函数
        "/api/feedback",   // 端点消费
        "adopted",         // signal 字面量一
        "rejected",        // signal 字面量二
        "data-fb",         // 行内按钮标记
        "stopPropagation", // 行导航短路
    ] {
        assert!(search.contains(marker), "search.js 缺 M114 标记 {marker:?}");
    }
    let i18n = std::fs::read_to_string("static/js/i18n.js").expect("i18n.js readable");
    for key in [
        "search.fb.useful",
        "search.fb.useless",
        "search.fb.done",
        "search.fb.err",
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
fn m117_nav_role_menu_markers() {
    // M117/R8-E 冒烟：三保留页入导航 + 按角色裁管理组（内容面不锁细节）
    let common = std::fs::read_to_string("static/js/common.js").expect("common.js readable");
    for marker in [
        "/graph",          // 记忆图谱入口（工作台组）
        "/graph/entities", // 实体图谱入口（工作台组）
        "/ui/export",      // 导出入口（管理组，超管裁剪面）
        "trimMenuForRole", // 角色裁剪函数
        "is_super",        // profile 键消费
        "graph:",          // ICONS 图标键（防漏加静默降级）
        "export:",         // ICONS 图标键（防漏加静默降级）
    ] {
        assert!(common.contains(marker), "common.js 缺 M117 标记 {marker:?}");
    }
    let i18n = std::fs::read_to_string("static/js/i18n.js").expect("i18n.js readable");
    for key in ["nav.graph", "nav.entityGraph", "nav.export"] {
        // 双侧存在：zh/en 字典各至少一次（成对性另由键集守卫锁定）
        assert!(
            i18n.matches(key).count() >= 2,
            "i18n 缺 M117 双侧键 {key:?}"
        );
    }
}

#[test]
fn m118_system_ui_markers() {
    // M118/R8-F 冒烟：系统观测页 + stats 五段在磁盘源码在场（内容面不锁细节）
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
    // MENU 行 + trimMenuForRole 两处裁剪清单（superPaths 过滤 + 组标注守卫）
    assert!(
        common.matches("/app/system").count() >= 3,
        "common.js /app/system 应 ≥3 处（MENU 行 + 裁剪两处清单）"
    );
    let stats = std::fs::read_to_string("static/js/stats.js").expect("stats.js readable");
    for marker in [
        "auto_review", // 运行面观测五段键一
        "llm_usage",   // 运行面观测五段键五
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
