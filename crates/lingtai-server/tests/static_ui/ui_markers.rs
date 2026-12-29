//! 页面源码标记冒烟：各页面模块的关键字面在场（内容面不锁细节，
//! 只锁消费点存在，防静态文件被误删键后静默失能）。

use super::support::i18n_src;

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
    let i18n = i18n_src();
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
    let i18n = i18n_src();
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
    let i18n = i18n_src();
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
    let i18n = i18n_src();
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
    let i18n = i18n_src();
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
    let i18n = i18n_src();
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
    let i18n = i18n_src();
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
    let i18n = i18n_src();
    // 双侧存在：zh/en 字典各至少一次（成对性另由键集守卫锁定）
    assert!(
        i18n.matches("nav.export").count() >= 2,
        "i18n 缺双语键 nav.export"
    );
    for retired in ["nav.graph", "mem.graph.link", "\"gph."] {
        assert!(!i18n.contains(retired), "i18n 残留已退役键 {retired:?}");
    }
}
