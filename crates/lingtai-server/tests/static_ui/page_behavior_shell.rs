//! 外壳行为面：回到本页的刷新链、401 分流与去登录导航扫描器的自检
//! 样例。

use super::support::{blank_js_comments, body, login_navigations, ordered, tree_files};
use regex::Regex;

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

/// `api()` 的 401 分流：去登录收成 `api.js` 的一个入口、一次离开只导航一次（bfcache 恢复时复位）并带回跳地址 next（根路径
/// 不带）；读答 401 先探身份面，信任态的不去登录页（该形态没有登录入口，去了也只是说明页）而按普通失败落地；输入中
/// （可输入控件聚焦或模态开着）不自动跳——出让路提示条、用户点了才走；加载助手认显式的「正在跳登录」标记；角标那条读
/// 回到 `api()`。深语义见 `docs/specs/2026-12-27-api-401-routing.md` §二——这里只钉字面。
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
    // 去登录的单点：判重、置位、算 next（根路径不带）、导航依次——一次离开只导航一次，回跳地址只编码一层
    const REDIRECT: &str = "location.href = `/login${q}`;";
    const TO_LOGIN: &str = "export const toLogin = () => {";
    let to_login = body(&code, TO_LOGIN, "\n};\n");
    ordered(
        to_login,
        &[
            "if (leaving) return;\n",
            "leaving = true;\n",
            "const q = here ? `?next=${encodeURIComponent(here)}` : \"\";\n",
            REDIRECT,
        ],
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
    assert_eq!(
        api.matches("toLogin();").count(),
        2,
        "去登录的发起恰两处——401 的自动跳与让路提示条的「去登录」按钮，都走 toLogin 的单飞"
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
    // 401 的处置：先现探身份面，信任态（off）不去登录页；其余形态先看「输入中」——可输入控件聚焦或模态开着不自动跳
    // （出提示条让用户点了才走），其余去。判定都在导航之前。on401 是模块内部的函数，不导出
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
            "if (typingHere() || document.querySelector(\"dialog[open]\")) {\n    showReloginBar();\n",
            "toLogin();\n",
        ],
        "on401",
    );
    assert_eq!(
        on_401.matches("toLogin();").count(),
        1,
        "on401 里去登录只一次"
    );
    // 「输入中」的判定：可输入控件清单与 contentEditable 在场（判定在让路与自动跳的分流处）
    let typing = body(&code, "const typingHere = () => {", "\n};\n");
    assert!(
        typing.contains("el.isContentEditable")
            && typing.contains("[\"INPUT\", \"TEXTAREA\", \"SELECT\"].includes(el.tagName)"),
        "输入中认 input/textarea/select/contentEditable 与模态（字面标记：改写时同步这里）"
    );
    // 让路提示条：横幅同款式样（.lt-alert），文案与「去登录」按钮都有，按钮点了才导航
    let bar = body(&code, "function showReloginBar() {", "\n}");
    assert!(
        bar.contains("reloginBar.className = \"lt-alert\";")
            && bar.contains("t(\"api.relogin.hint\")")
            && bar.contains("t(\"api.relogin.go\")")
            && bar.contains("onclick = () => toLogin();"),
        "让路提示条：横幅同款 + 双语文案 + 按钮经 toLogin 导航（字面标记：改写时同步这里）"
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
