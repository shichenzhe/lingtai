//! 页面结构守卫：导入解析、退役面清账、共享弹框壳、页内结构与公共
//! 目录消费。

use super::support::{i18n_src, tree_files};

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
    let i18n = i18n_src();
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
    let i18n = i18n_src();
    assert!(
        i18n.matches("prof.noprofile").count() >= 2,
        "i18n 缺双语键 prof.noprofile"
    );
}

/// 鉴权关闭形态（无登录身份，`/api/me/*` 恒 401）的个人设置面：工作台摘掉
/// 「个人设置」入口；直开 `/app/profile` 显示说明，而不是被 401 分流踢去
/// `/login`（该形态没有登录入口，去了也无济于事）。文案键双语在场（行为面由页面套件锁）。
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
    let i18n = i18n_src();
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
    let i18n = i18n_src();
    for key in ["nav.system", "system.title"] {
        // 双侧存在：zh/en 字典各至少一次（成对性另由键集守卫锁定）
        assert!(
            i18n.matches(key).count() >= 2,
            "i18n 缺 M118 双侧键 {key:?}"
        );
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
    let i18n = i18n_src();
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
        (
            "static/js/common.js",
            &[r#"api("/api/me/peers", { signal })"#][..],
        ),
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
    let i18n_all = i18n_src();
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
    let i18n = i18n_src();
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
    let i18n = i18n_src();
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
    let i18n = i18n_src();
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
    let i18n = i18n_src();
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
        // 首次加载失败的失败块：403 是按页的管理语义文案，其余失败用共用键（原因在横幅里）——通用键与按页 403 文案的分工
        r#"forbidden ? t("team.load.forbidden") : t("common.loadfail"),"#,
        "const firstLoadFailed = () => !!state.loadError && state.loaded !== true;",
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
    let i18n = i18n_src();
    for key in [
        "team.first.title",
        "team.first.text",
        "team.unassigned.summary",
        "team.unassigned.empty",
        "team.load.forbidden",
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
        // 壳层 / 非页面模块不算页面脚本：i18n-*.js 片段与入口 i18n.js 同类
        if !name.ends_with(".js")
            || name.starts_with("i18n-")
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
