//! 壳页语言链：cookie / Accept-Language 检测与语言切换、登录提示态与
//! 授权同意页的接线。

use super::support::{BOOTSTRAP, body_string, i18n_src};
use crate::common::{DataDir, authed_test_app};
use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use tower::ServiceExt;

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
    let i18n = i18n_src();
    for key in [
        "login.notice.intro",
        "login.notice.browser.p",
        "login.notice.api.p",
    ] {
        assert!(i18n.matches(key).count() >= 2, "i18n 缺双语键 {key:?}");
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
    let i18n = i18n_src();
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
