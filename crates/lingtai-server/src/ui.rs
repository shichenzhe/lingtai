//! Web 静态工作台的入口与壳页换译：`/` 重定向、`/static/{*path}` 静态
//! 资产、`/app/{*path}` 壳页。页面内容一律由 `static/` 下的静态前端
//! （REST 数据面）承载——本模块不渲染页面，只做壳页 `<title>` 与
//! `<html lang>` 的服务端语言替换（页面正文文案走 `i18n.js` 客户端字典）。

use std::sync::Arc;

use axum::Router;
use axum::extract::Path;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;
use lingtai_types::i18n::Lang;

use crate::AppState;

pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/", get(|| async { Redirect::to("/app/search") }))
        .route("/static/{*path}", get(ui_static_asset))
        .route("/app/{*path}", get(app_page))
}

/// 静态资源根（编译期烤进的源码树绝对路径——磁盘直读的 dev 优先形态）。
const STATIC_ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/static");

/// GET /static/{*path}：静态资产服务（磁盘优先，缺文件回退内嵌表）；
/// `..`/空段/白名单外字符一律 404（防穿越）。
async fn ui_static_asset(Path(path): Path<String>) -> Response {
    if !safe_segments(&path) {
        return not_found();
    }
    let Some(body) = read_static(&path) else {
        return not_found();
    };
    let ct = match path.rsplit('.').next() {
        Some("css") => "text/css; charset=utf-8",
        Some("js") => "text/javascript; charset=utf-8",
        Some("html") => "text/html; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("json") => "application/json",
        _ => "application/octet-stream",
    };
    ([("cache-control", "no-cache"), ("content-type", ct)], body).into_response()
}

/// GET /app/{*path}：静态前端页面入口（static/html/<path>，缺文件 404；
/// 无扩展名补 `.html`）。非 zh 语言做壳页换译（[`localize_shell`]），
/// zh 路径字节级不变。
async fn app_page(Path(path): Path<String>, headers: axum::http::HeaderMap) -> Response {
    if !safe_segments(&path) {
        return not_found();
    }
    let candidates = if path.ends_with(".html") {
        vec![path]
    } else {
        vec![format!("{path}.html"), path]
    };
    for p in &candidates {
        if let Some(bytes) = read_static(&format!("html/{p}")) {
            let lang = crate::i18n::header_lang(&headers);
            let body: std::borrow::Cow<'static, [u8]> = if lang != Lang::Zh && p.ends_with(".html")
            {
                localize_shell(&bytes, lang, p.strip_suffix(".html").unwrap_or(p)).into()
            } else {
                bytes
            };
            return (
                [("cache-control", "no-cache")],
                [(axum::http::header::CONTENT_TYPE, "text/html; charset=utf-8")],
                body,
            )
                .into_response();
        }
    }
    not_found()
}

/// 路径段白名单（防穿越，同款姿势用于 `/static` 与 `/app`）：每段非空、
/// 非 `..`、仅字母数字与 `. _ -`。
fn safe_segments(path: &str) -> bool {
    path.split('/').all(|seg| {
        !seg.is_empty()
            && seg != ".."
            && seg
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    })
}

/// 静态资源读取：磁盘优先（源码树绝对路径 → CWD 相对——改文件零编译零
/// 重启，也可用 `./static/` 覆盖内嵌副本），两处都缺即回退编译期内嵌表
/// （发布二进制离开源码树后的工作台全靠它）。
fn read_static(rel: &str) -> Option<std::borrow::Cow<'static, [u8]>> {
    std::fs::read(format!("{STATIC_ROOT}/{rel}"))
        .or_else(|_| std::fs::read(format!("static/{rel}")))
        .ok()
        .map(std::borrow::Cow::Owned)
        .or_else(|| embedded_asset(rel).map(std::borrow::Cow::Borrowed))
}

/// 编译期内嵌的静态资产表（build.rs 生成）——磁盘缺文件时的兜底。
mod embedded {
    include!(concat!(env!("OUT_DIR"), "/static_assets.rs"));
}

/// 按相对 `static/` 的路径取内嵌字节（路径分隔符恒为 `/`）。
fn embedded_asset(rel: &str) -> Option<&'static [u8]> {
    embedded::ASSETS
        .iter()
        .find(|(p, _)| *p == rel)
        .map(|(_, bytes)| *bytes)
}

fn not_found() -> Response {
    (StatusCode::NOT_FOUND, "not found".to_string()).into_response()
}

/// 壳页服务端语言替换（仅非 zh 调用；`page` = 去扩展名页名）：
/// `<html lang>` 换语 + `<title>` 按 zh 原文查 [`SHELL_TITLE_KEYS`] 换译；
/// login 页另做表单标记替换 [`LOGIN_SWAP`]（表单文案不经客户端字典）。
fn localize_shell(b: &[u8], lang: Lang, page: &str) -> Vec<u8> {
    let mut body = String::from_utf8_lossy(b).to_string();
    body = body.replace(
        "<html lang=\"zh\"",
        &format!("<html lang=\"{}\"", lang.as_str()),
    );
    if let Some(k) = title_text(&body).and_then(shell_title_key) {
        body = replace_title(&body, &crate::i18n::ui_t(lang, k));
    }
    if page == "login" {
        for (marker, key) in LOGIN_SWAP {
            body = body.replace(marker, &crate::i18n::ui_t(lang, key));
        }
    }
    body.into_bytes()
}

/// login 静态页表单文案标记替换表 (原文标记, 字典键)：标记是 login.html
/// 源里含锚定标签的整段原文（防裸文本子串误伤），值单源取 `ui.yml`；
/// zh 字段与标记逐字相等由 `login_swap_table_dict_consistency` 锁。
const LOGIN_SWAP: &[(&str, &str)] = &[
    ("</svg>灵台</div>", "login.brand"),
    ("<h1>登录</h1>", "login.h1"),
    ("<label>用户名</label>", "login.username"),
    ("<label>密码</label>", "login.password"),
    (">登 录</button>", "login.submit"),
];

/// 壳页 `<title>` zh 原文 → 字典键（每个静态壳页一行）。新增壳页须同步
/// 补行；`shell_title_key_covers_every_static_shell` 守卫双向锁（漏行 =
/// en 下标题不换译，死行随壳页删除清理）。
const SHELL_TITLE_KEYS: &[(&str, &str)] = &[
    ("搜索 · 灵台", "shell.title.search"),
    ("记忆库 · 灵台", "shell.title.memories"),
    ("会话底账 · 灵台", "shell.title.transcripts"),
    ("交接单 · 灵台", "shell.title.handoffs"),
    ("审核队列 · 灵台", "shell.title.review"),
    ("统计 · 灵台", "shell.title.stats"),
    ("个人设置 · 灵台", "shell.title.profile"),
    ("用户 · 灵台", "shell.title.users"),
    ("访问控制 · 灵台", "shell.title.acl"),
    ("团队·项目 · 灵台", "shell.title.teams"),
    ("事件订阅 · 灵台", "shell.title.webhooks"),
    ("审计事件 · 灵台", "shell.title.audit"),
    ("系统观测 · 灵台", "shell.title.system"),
    ("系统设置 · 灵台", "shell.title.settings"),
    ("导出 · 灵台", "shell.title.export"),
    ("授权 · 灵台", "shell.title.oauth_consent"),
    ("登录 · 灵台", "shell.title.login"),
    ("实体 · 灵台", "shell.title.entities"),
    ("记忆详情 · 灵台", "shell.title.memories_detail"),
    ("会话详情 · 灵台", "shell.title.transcripts_detail"),
    ("交接单详情 · 灵台", "shell.title.handoffs_detail"),
    ("用户详情 · 灵台", "shell.title.users_detail"),
];

fn shell_title_key(zh_title: &str) -> Option<&'static str> {
    SHELL_TITLE_KEYS
        .iter()
        .find(|(zh, _)| *zh == zh_title)
        .map(|(_, key)| *key)
}

/// 提取首个 `<title>…</title>` 内文（缺失返回 None）。
fn title_text(body: &str) -> Option<&str> {
    let start = body.find("<title>")? + "<title>".len();
    let end = body[start..].find("</title>").map(|i| start + i)?;
    Some(&body[start..end])
}

/// 整段替换 `<title>…</title>` 内文（定位失败原样返回——防御面）。
fn replace_title(body: &str, new_title: &str) -> String {
    if let (Some(start), Some(end)) = (body.find("<title>"), body.find("</title>")) {
        let inner_start = start + "<title>".len();
        if inner_start <= end {
            return format!("{}{}{}", &body[..inner_start], new_title, &body[end..]);
        }
    }
    body.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// LOGIN_SWAP 每对：① 字典 zh 字段值与原文标记逐字相等（zh 路径不进
    /// 替换，但守卫标记本身别漂）；② login.html 源文件确实含该标记（静态
    /// 页改版动到标记时此处先红，替换不会静默扑空）；③ en 值非空且不等于
    /// 标记（en 取值单源 yml）。
    #[test]
    fn login_swap_table_dict_consistency() {
        let src = std::fs::read_to_string("static/html/login.html").expect("login.html readable");
        for (marker, key) in LOGIN_SWAP {
            assert_eq!(
                crate::i18n::ui_t(Lang::Zh, key),
                *marker,
                "{key} 的 zh 字段应与原文标记逐字一致"
            );
            assert!(
                src.contains(marker),
                "login.html 应含原文标记 {marker:?}（静态页改版须同步 LOGIN_SWAP 与 ui.yml）"
            );
            let en = crate::i18n::ui_t(Lang::En, key);
            assert!(
                !en.is_empty() && en != *marker,
                "{key} 的 en 值应在场：{en:?}"
            );
        }
    }

    /// 壳页标题表 ↔ static/html 双向守卫：每个壳页的 `<title>` 都在表里
    /// 且 en 译文在场（漏行 = en 下标题不换译），表里每行都对应一个现存
    /// 壳页（防死行）。
    #[test]
    fn shell_title_key_covers_every_static_shell() {
        let mut titles = Vec::new();
        let mut stack = vec![std::path::PathBuf::from("static/html")];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir)
                .expect("static/html readable")
                .flatten()
            {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                if path.extension().and_then(|e| e.to_str()) != Some("html") {
                    continue;
                }
                let src = std::fs::read_to_string(&path).expect("shell readable");
                let title = title_text(&src).unwrap_or_else(|| panic!("{path:?} 缺 <title>"));
                titles.push(title.to_string());
            }
        }
        assert!(titles.len() >= 19, "壳页数异常：{}", titles.len());
        for title in &titles {
            let key = shell_title_key(title)
                .unwrap_or_else(|| panic!("壳页 {title:?} 不在 SHELL_TITLE_KEYS 表——补行"));
            let en = crate::i18n::ui_t(Lang::En, key);
            assert!(
                !en.is_empty() && en != *title && en != key,
                "{key} 缺 en 译文：{en:?}"
            );
        }
        for (zh, key) in SHELL_TITLE_KEYS {
            assert!(
                titles.iter().any(|t| t == zh),
                "{key}（{zh:?}）无对应壳页——清理死行"
            );
        }
    }

    /// 字典死键守卫：ui.yml 每键都须有消费面——`shell.title.*` 在
    /// [`SHELL_TITLE_KEYS`]，`login.*` 为 [`LOGIN_SWAP`] 五键或 POST /login
    /// 拒绝文案（`login.err.*`，auth.rs `login_submit` 消费）。
    #[test]
    fn ui_yml_has_no_dead_keys() {
        let src = std::fs::read_to_string("locales/ui.yml").expect("locales/ui.yml readable");
        let v: serde_yaml::Value = serde_yaml::from_str(&src).unwrap();
        for (k, _) in v.as_mapping().expect("顶层 mapping") {
            let key = k.as_str().unwrap_or_default();
            if key == "_version" {
                continue;
            }
            let consumed = SHELL_TITLE_KEYS.iter().any(|(_, k2)| *k2 == key)
                || LOGIN_SWAP.iter().any(|(_, k2)| *k2 == key)
                || key.starts_with("login.err.");
            assert!(consumed, "ui.yml 死键（无消费面）应清理：{key}");
        }
    }

    /// 内嵌资产表须覆盖 static/ 下每个文件且字节一致——发布二进制离开
    /// 源码树后，工作台页面与资产全靠这张表兜底（磁盘缺文件时）；反向
    /// 亦查：表内路径须都还在磁盘上（防已删文件留在陈旧的构建产物里）。
    #[test]
    fn embedded_assets_cover_static_tree() {
        let mut files = Vec::new();
        let mut stack = vec![std::path::PathBuf::from("static")];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).expect("static readable").flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else {
                    files.push(path);
                }
            }
        }
        assert!(files.len() >= 40, "静态资产数异常：{}", files.len());
        for path in &files {
            let full = path.to_string_lossy();
            let rel = full.strip_prefix("static/").expect("static/ 前缀");
            let disk = std::fs::read(path).expect("磁盘文件可读");
            assert_eq!(
                embedded_asset(rel),
                Some(disk.as_slice()),
                "{rel} 未内嵌或与磁盘文件不一致"
            );
        }
        assert!(embedded_asset("no/such.file").is_none());
        // 反向：上面只查「磁盘 ⊆ 内嵌」——磁盘已删的文件若留在陈旧的
        // 构建产物里，表内多出的条目只有这一查能拦
        for (rel, _) in embedded::ASSETS {
            assert!(
                std::path::Path::new("static").join(rel).exists(),
                "{rel} 在内嵌表里但 static/ 下已不存在（构建产物陈旧）"
            );
        }
    }
}
