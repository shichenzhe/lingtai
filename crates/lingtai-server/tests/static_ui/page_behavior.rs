//! 页面行为的源码侧守卫：加载助手、重取与陈旧度、回滚 / 归档行恢复与审计简报的
//! 字面钉。

use super::support::{blank_js_comments, i18n_src};

/// 归档面的「已应用」按结构化键判、死路退役：详情页读 versions DTO 的 `proposal_applied` 键
///（服务端按 types 的保留 reason 常量算），前端不再导出、也不再比对那个字面；归档行的
///「启用」（必答 422）不再出现在详情页与文案表里，入口是「恢复」——发恢复转移端点（只翻状态位、
/// 不撤回归档后的编辑），请求体恰带确认时看到的链上最新快照号、不经回滚。
#[test]
fn archived_rows_restore_via_the_restore_endpoint_and_share_the_applied_reason() {
    let common = std::fs::read_to_string("static/js/common.js").expect("common.js readable");
    assert!(
        !common.contains("PROPOSAL_APPLIED_REASON"),
        "common.js 不再导出保留 reason 的字面常量——判「已应用」读 DTO 的结构化键"
    );

    let detail =
        std::fs::read_to_string("static/js/memory-detail.js").expect("memory-detail.js readable");
    assert_eq!(
        detail.matches("id=\"btn-restore\"").count(),
        1,
        "详情页应有恰一个「恢复」按钮"
    );
    assert!(
        !detail.contains("btn-enable"),
        "归档行的「启用」是必答 422 的死路——不得复活"
    );
    // 「已应用」看的是链上有没有应用快照，不是最新一条：已应用的提案行是归档行，
    // 详情页的置顶与编辑按钮对归档行也在、每次都落一条新快照——按最新一条判会
    // 把它翻回「未应用」并重新给出恢复入口。读的是 DTO 的结构化键：前端不认
    // 保留 reason 的字面（reason 留在 DTO 里只作展示）
    let applied_fn = &detail[detail
        .find("function proposalApplied")
        .expect("详情页应有 proposalApplied")..];
    let applied_fn = &applied_fn[..applied_fn.find("\n}").expect("函数应有结尾") + 2];
    assert!(
        applied_fn.contains(".some((x) => x.proposal_applied === true)")
            && !applied_fn.contains("vers[0]"),
        "「已应用」应按链上是否存在应用快照判、读 DTO 的结构化键：{applied_fn}"
    );
    for (needle, what) in [
        (
            "PROPOSAL_APPLIED_REASON",
            "详情页不再导入保留 reason 的字面常量",
        ),
        ("\"proposal applied\"", "详情页不再出现保留 reason 的字面"),
        ("x.reason ===", "详情页不再按 reason 字面比对判「已应用」"),
    ] {
        assert!(!detail.contains(needle), "{what}：残留 {needle:?}");
    }

    // 「恢复」发恢复端点、不经回滚：确认入口调 restoreArchived（令牌与确认正文取自同一刻的页面
    // 数据——取值到弹框之间没有 await，由 rollback_requests_carry_the_latest_version_and_handle_409 一并钉）
    let at = detail
        .find("async function restore(btn)")
        .expect("详情页应有归档行「恢复」的确认入口 restore(btn)");
    let entry = &detail[at..];
    let entry = &entry[..entry.find("\n}\n").expect("函数应有结尾")];
    assert!(
        entry.contains("await restoreArchived(expected)") && !entry.contains("rollbackTo("),
        "归档行的「恢复」须经 restoreArchived 发恢复端点、不再经 rollbackTo（字面标记：入口改写时同步这里）：{entry}"
    );
    assert!(
        !entry.contains("diffSummary(")
            && !entry.contains("FIELD_LABEL()")
            && !entry.contains("mem.restore.undo"),
        "恢复只翻状态位——确认框不再列将撤回的归档后修改：{entry}"
    );
    let at = detail
        .find("async function restoreArchived(expected)")
        .expect("详情页应有发恢复请求的 restoreArchived(expected)");
    let send = &detail[at..];
    let send = &send[..send.find("\n}\n").expect("函数应有结尾")];
    for (needle, what) in [
        ("/restore`", "恢复请求发恢复端点"),
        (
            "JSON.stringify({ expected_latest_version: expected })",
            "恢复请求体恰带确认时看到的链上最新快照号、不带任何内容字段",
        ),
        (
            "if (!Number.isInteger(expected) || expected < 0) {",
            "令牌不是非负整数就不发（缺省是缺键、非数是 null——服务端都按不带前置条件放行）",
        ),
        (
            "if (e.status !== 409) throw e;\n    message(t(\"mem.restore.stale\"), false);\n    await reload();\n    return false;",
            "409 须提示并重读本行并回 false（入口据此不出「已恢复」）、其它错误照常上抛",
        ),
    ] {
        assert!(send.contains(needle), "{what}：{send}");
    }
    assert!(
        !send.contains("/rollback/"),
        "恢复请求不得发回滚端点：{send}"
    );
    assert_eq!(
        detail.matches("restoreArchived(").count(),
        2,
        "restoreArchived 只有定义与「恢复」入口那一处调用（字面标记：入口改写时同步这里）"
    );

    let i18n = i18n_src();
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
    assert!(
        !i18n.contains("\"mem.restore.undo"),
        "「将撤回归档后的修改」整段随恢复切到恢复端点退役（undo / undo.pin / undo.type / undo.scope / undo.confidence 两表同删）"
    );
    for key in [
        "mem.restore.body",
        "mem.restore.dream.note",
        "mem.restore.stale",
        "mem.restore.token.missing",
    ] {
        assert_eq!(
            i18n.matches(&format!("\"{key}\":")).count(),
            2,
            "i18n 缺双语键 {key}"
        );
    }
    for (needle, what) in [
        (
            "（第 {v} 版）",
            "zh：恢复确认不再点名版本号（恢复不回到某一版）",
        ),
        ("(v{v})", "en：恢复确认不再点名版本号"),
        (
            "恢复之后再置顶",
            "zh：dream 警示不再说「恢复之后再置顶」（恢复不撤置顶）",
        ),
        ("pin it after restoring", "en：dream 警示同上"),
    ] {
        assert!(!i18n.contains(needle), "{what}：残留 {needle:?}");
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
            "m.status === \"pending\" && !applied && canDecide(m) ? `<button class=\"lt-btn primary sm\" id=\"btn-approve\">"
        )
        .count(),
        1,
        "「批准启用」只对待审、未应用且请求者可裁决的行出，且只有这一处入口（字面标记：入口改写时同步这里）"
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
    let i18n = i18n_src();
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

/// 动作按钮按请求者的角色出：角色位由服务端随行下发（行 DTO 的 `viewer_role`），前端只认
/// `common.js` 的 `canDecide` / `canWrite`（键缺席放行显示）、不复制角色判定；按钮不出的位置出一句权限说明，
/// 列表页标题格读 `proposal_applied` 出终态标注，三处「看一眼」的重取走静默读 `?quiet=true`（行为由浏览器套件验）。
#[test]
fn action_buttons_follow_the_server_side_role_bit() {
    let read = |name: &str| {
        blank_js_comments(
            &std::fs::read_to_string(name).unwrap_or_else(|e| panic!("{name} readable: {e}")),
        )
    };
    for (needle, what) in [
        (
            "export const canDecide = (m) => m?.viewer_role == null || m.viewer_role === \"admin\";",
            "裁决要 admin、键缺席放行显示",
        ),
        (
            "export const canWrite = (m) => m?.viewer_role == null || [\"writer\", \"admin\"].includes(m.viewer_role);",
            "编辑 / 置顶要 writer、键缺席放行显示",
        ),
        (
            "api(`/api/memories/${encodeURIComponent(id)}?quiet=true`)",
            "弹框前重取本行是静默读（字面标记：改读写法时同步这里）",
        ),
    ] {
        assert!(
            read("static/js/common.js").contains(needle),
            "common.js {what}：缺 {needle:?}"
        );
    }
    for (needle, what) in [
        ("const write = canWrite(m);", "编辑 / 置顶按 canWrite"),
        (
            "${write ? `<button class=\"lt-btn primary sm\" id=\"btn-edit\">",
            "编辑按钮随 write 出",
        ),
        (
            "${m.status === \"active\" && canDecide(m) ? `<button class=\"lt-btn danger sm\" id=\"btn-archive\">",
            "禁用按 canDecide",
        ),
        (
            "${restorable && canDecide(m) ? `<button class=\"lt-btn primary sm\" id=\"btn-restore\">",
            "恢复按 canDecide",
        ),
        (
            "${rollbackOffered(v, applied) && canDecide(m) ? `<button class=\"lt-btn sm danger-ghost\" data-rb=",
            "回滚按 canDecide",
        ),
        (
            "data-role-note=\"decide\">${t(\"mem.role.decide.note\")}",
            "裁决按钮不出的位置出权限说明",
        ),
        (
            "|| vers.some((v) => rollbackOffered(v, applied));",
            "版本链里会被收起的回滚入口也算裁决说明的出场条件",
        ),
        (
            "data-role-note=\"write\">${t(\"mem.role.write.note\")}",
            "编辑 / 置顶不出的位置出权限说明",
        ),
        (
            "if (be) be.onclick = openEdit;",
            "编辑按钮可能不在场——接线带判空",
        ),
    ] {
        assert!(
            read("static/js/memory-detail.js").contains(needle),
            "memory-detail.js {what}：缺 {needle:?}"
        );
    }
    for (needle, what) in [
        (
            "${canDecide(m) ? \"\" : ` disabled title=\"${t(\"rev.role.decide.note\")}\"`}",
            "不可裁决的行的勾选框 disabled",
        ),
        (
            "${canDecide(m)\n            ? `<button class=\"lt-btn sm primary\" data-status=\"active\"",
            "行内裁决按钮按 canDecide（字面标记：改写时同步这里）",
        ),
        (
            "if (canDecide(m)) state.selected.add(m.id);",
            "全选只选可裁决的行",
        ),
        (
            "${state.selected.size && decidableSelected && !state.batchBusy && !state.batchSending ?",
            "批量按钮叠加可裁决条数（既有条件不回退）",
        ),
        (
            "data-role-note=\"decide\">${t(\"rev.role.decide.note\")}",
            "行内裁决不出的位置出权限说明",
        ),
        (
            "api(`/api/memories/${encodeURIComponent(id)}?quiet=true`).then((m) => [id, m], (e) => [id, e])",
            "批量前重取别页行是静默读",
        ),
        (
            "now: await api(`/api/memories/${encodeURIComponent(m.id)}?quiet=true`)",
            "批量面读完链重取本行是静默读",
        ),
    ] {
        assert!(
            read("static/js/review.js").contains(needle),
            "review.js {what}：缺 {needle:?}"
        );
    }
    for (needle, what) in [
        (
            "white-space:nowrap\">${canWrite(m)", // 条件起头（按钮与锁定说明二选一，字面标记：改写时同步这里）
            "置顶键按 canWrite 出",
        ),
        (
            "? `<button class=\"lt-btn sm${m.pinned ? \" primary\" : \"\"}\" data-pin=\"${esc(m.id)}\"",
            "置顶键的模板跟在 canWrite 之后",
        ),
        (
            "${isLiveProposal(m) ? proposalTag(m) : \"\"}${proposalEndTag(m, m.proposal_applied ?? null)}",
            "标题格按 DTO 的 proposal_applied 出终态标注",
        ),
    ] {
        assert!(
            read("static/js/memories.js").contains(needle),
            "memories.js {what}：缺 {needle:?}"
        );
    }
    let i18n = i18n_src();
    for key in [
        "mem.role.decide.note",
        "mem.role.write.note",
        "mem.role.pin.note",
        "rev.role.decide.note",
    ] {
        assert_eq!(
            i18n.matches(&format!("\"{key}\":")).count(),
            2,
            "i18n 缺双语键 {key}"
        );
    }
    // 说明点明「需要管理员」——读者看得出是权限不够，不是功能没了
    assert!(i18n.contains("\"rev.role.decide.note\": \"需要管理员权限\""));
    assert!(i18n.contains("\"rev.role.decide.note\": \"Admin role required\""));
    assert!(i18n.contains("需要管理员权限：批准 / 禁用 / 恢复 / 回滚"));
}

/// 详情页两个带前置条件入口的令牌（规格 2026-12-23-rollback-precondition §二-6）：版本链的「回滚到此版」经
/// `rollbackTo` 发回滚、归档行的「恢复」经 `restoreArchived` 发恢复端点（后者由
/// `archived_rows_restore_via_the_restore_endpoint_and_share_the_applied_reason` 钉），两个入口都在弹确认框之前取
/// 确认时看到的链上最新快照号（令牌与确认正文取自同一刻的页面数据），409 有处理并回 false；加载先取版本链再取行
/// ——令牌不得晚于它所对照的那次行读。行为由浏览器套件 8e 段验。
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
        "两个带前置条件的入口（归档行的「恢复」与版本链的「回滚到此版」）都应在弹确认框之前取期望值"
    );
    // 版本链那一处调用把令牌交给 rollbackTo、没有第二处调用（字面标记）：漏传时请求体里是缺键或
    // null，服务端按不带前置条件放行；归档行的「恢复」走 restoreArchived（不在这里数）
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
        (2, 1, 0),
        "rollbackTo 只有定义与版本链「回滚到此版」那一处调用、调用把期望值传进去（字面标记：入口改写时同步这里）"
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
    let row =
        code.find("const m = await api(`/api/memories/${encodeURIComponent(id)}`, { signal })");
    let vers =
        code.find("await api(`/api/memories/${encodeURIComponent(id)}/versions`, { signal })");
    assert!(
        matches!((row, vers), (Some(r), Some(v)) if v < r) && !code.contains("Promise.all("),
        "reload 须先取版本链、再取行（不并行）——令牌晚于行读时「旧行 + 新令牌」的确认照常通过（字面标记：取数的两行改写时同步这里）：{load}"
    );
    // 行与版本链不再由页面直接赋值：reload 的取数把两样（连同「版本链读失败」位）一起返回给加载助手、
    // 由它成对并入（页面直接写 state 的取数得不到过期保护，单独改写其一会重新凑出「旧行 + 新令牌」）
    assert_eq!(
        (
            detail.matches("state.m = ").count(),
            detail.matches("state.vers = ").count(),
            detail.matches("return { m, vers, versFailed };").count(),
        ),
        (0, 0, 1),
        "页面的行与版本链只在 reload 的取数里成对返回给加载助手，页面不给它们直接赋值——别处单独改写其一会重新凑出「旧行 + 新令牌」（字面标记：改写时同步这里）"
    );
    let i18n = i18n_src();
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
            "const failOut = (e) => {\n    if (e.redirecting || seq !== state.loadSeq) return false;\n    state.loadError = e;\n    if (!background) {\n      settle(); // 后台重验失败：画面不动，原因进横幅\n      // 失败空态的「重试」：重入这一次的加载（同一 render 与取数回调）——首载失败的页面由此自愈\n      $(\"page-body\").querySelector(\"[data-lt-retry]\")?.addEventListener(\"click\", () => { load(state, render, fn); }, { once: true });\n    }\n    banner(e.message);\n    return false;\n  };"
        ),
        "加载失败须记下错误对象、复位并重渲染，原因写进横幅（空态选文案的依据）；首载失败的空态带「重试」入口（一次性的重入——点击后要么成功重画、要么失败出口再接一次）；后台重验（bfcache 恢复）失败时画面不动、只出横幅、不接线（字面标记：改写时同步这里）：{load}"
    );
    // 取数抛错与序列化抛错走同一个失败出口（序列化失败也带「重试」——两个 catch 各回 failOut）
    assert_eq!(
        load.matches("return failOut(e);").count(),
        2,
        "失败出口恰两处调用——取数 catch 与序列化 catch（字面标记：改写时同步这里）"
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
    // 失败分支的「重试」入口（点击的重入接线钉在 load 的失败出口——上一条用例）：403 与「未找到」不带（重试也不变）
    assert!(
        common.contains("<div class=\"cta\"><button class=\"lt-btn\" type=\"button\" data-lt-retry>${t(\"common.retry\")}</button></div>"),
        "空态失败分支须带「重试」按钮（字面标记：改写时同步这里）"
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
            reload.contains("await load(state, render, async (signal) => {"),
            "{file} 的加载须经共用加载助手、取数回调接它给的 signal（字面标记：改写时同步这里）：{reload}"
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
    let i18n = i18n_src();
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
/// 可变状态）、渲染经 `loadView` 分三态、没有兜底复位行；助手侧 403 另有一个键；团队页的取数回调同一条契约（它的渲染不经
/// `loadView`，另段钉）。这里钉的是改变画面的字面（规格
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
        common.contains(": err.status === 403 ? t(\"common.noperm\") : `${t(\"common.loadfail\")}<div class=\"cta\">"),
        "空态文案助手：403 →「无权查看」，其它失败 →「加载失败」带「重试」入口（按钮字面钉在同文件另一条守卫里；「未找到」那一句的判据也钉在那里）（字面标记：改写时同步这里）"
    );
    assert!(
        body_to_end(&common, "export const loadView = (state, skeleton) => {").contains(
            "if (state.loading) return skeleton;\n  if (state.loadError && !state.loaded) return emptyState(state.loadError);\n  return null;"
        ),
        "加载三态：加载中 → 骨架；首次加载失败（还没有成功加载过）→ 失败空态；其余回 null——重取失败时 loadError 照样记着、旧内容留屏（字面标记：改写时同步这里）"
    );
    let i18n = i18n_src();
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
        let head = "await load(state, render, async (signal) => {";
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
            .find("await load(state, render, async (signal) => {")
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
    // 团队页（渲染自己分骨架 / 失败块 / 两栏、不经 loadView，上面那张表收不了它）：取数回调同一条契约——只返回清单，不写 state、
    // 不写模块级的可变状态。当前团队与页签是用户的选择、不是数据：回调把这次定下的选择留在加载函数的局部量里，落地重画之前由
    // 传给助手的渲染函数写回（让路的那一次画面不动——回调写了 state，屏上还是旧选择、state 里已是新的，按屏上操作会打到别的团队上）
    let teams = std::fs::read_to_string("static/js/teams.js").expect("teams.js readable");
    let c = code(body_to_end(
        &teams,
        "async function reload({ fromUrl = false, background = false } = {}) {",
    ));
    let at = c
        .find("await load(state, render, async (signal) => {")
        .expect("团队页的加载须经共用加载助手");
    let cb = &c[at..];
    let cb = &cb[..cb.find("\n  });").expect("取数回调应有结尾")];
    assert!(
        state_writes(cb).is_empty() && !cb.contains("Object.assign(state"),
        "teams.js 的取数回调不得直接写 state——取数结果只能返回给加载助手，当前团队与页签留在加载函数的局部量里由渲染函数写回（字面标记：改写时同步这里）：{} | Object.assign(state 出现 {} 次",
        state_writes(cb).join(" | "),
        cb.matches("Object.assign(state").count()
    );
    let module_state_writes = module_writes(cb, &module_bindings(&teams));
    assert!(
        module_state_writes.is_empty(),
        "teams.js 的取数回调不得写模块级的可变状态——取数回调只返回结果，模块级的状态在加载函数的入口与落地之后动（字面标记：改写时同步这里）：{}",
        module_state_writes.join(" | ")
    );
    assert!(
        cb.contains("return lists"),
        "teams.js 的取数回调须把清单返回给加载助手（字面标记：改写时同步这里）：{cb}"
    );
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
            "if (seq !== state.loadSeq) return false;\n  let raw;\n  try {\n    raw = JSON.stringify(result ?? {});\n  } catch (e) {\n    // 序列化失败（循环引用 / BigInt）走同一失败出口：不并入 state、原因进横幅\n    return failOut(e);\n  }\n  const same = background && raw === landed.get(state);\n",
            "过期的成功不落地；没过期的先判「返回值与上一次落地逐字相同」——后台重验据它回 \"same\"；序列化抛出（循环引用 / BigInt）走同一个失败出口（带「重试」接线），不再无人接",
        ),
        (
            "  landedAt.set(state, Date.now());\n  landed.set(state, raw);\n  if (same) return \"same\";",
            "fn 返回的结果由助手记下并并入 state——后台重验的返回值与上一次落地逐字相同时不并入、回 \"same\"（因未提交的输入让路的那次在上一枚标记之后、这一处之前就回了 \"held\"，见另一条用例）",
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
        ("memory-detail.js", "return { m, vers, versFailed };"),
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
        tr.contains("const landed = await load(state, render, async (signal) => {")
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
            .matches("location.href = `/login${q}`;")
            .count(),
        1,
        "去登录页的导航只在 toLogin 一处（带 next 回跳地址的模板串）"
    );
    // 重取遮罩与转圈的样式：遮罩的定位基准在 .lt-refetch 上、画在伪元素上（页面重渲染重写 innerHTML 不会冲掉）；转圈是内容区里常驻的
    // sticky 真元素（#page-body 的前一个兄弟，init() 建外壳时放进 .lt-content），显示由 #page-body 的重取类带出来——横向落在内容区里、
    // 纵向钉在视口中线、被 .lt-content 的内容盒夹住
    let css = std::fs::read_to_string("static/css/app.css").expect("app.css readable");
    for (marker, why) in [
        (
            ".lt-refetch {\n  position: relative; min-height: 88px;\n",
            "重取遮罩的定位基准——去掉它，遮罩改按整页定位，侧栏与顶栏也被盖住点不到",
        ),
        (
            ".lt-refetch::after {\n  content: \"\"; position: absolute; inset: 0;\n",
            "重取遮罩",
        ),
        (
            ".lt-refetch-spin {\n  display: none; position: sticky; top: calc(50vh + 13px);\n",
            "重取转圈——内容区里 sticky 的真元素，钉在视口中线（改回 fixed 以视口居中：短页面落在主体之外、窄视口偏离内容区）",
        ),
        (
            ".lt-content:has(> .lt-refetch) > .lt-refetch-spin { display: block; }\n",
            "重取转圈的显示门——由 #page-body 的重取类带出来，加载助手不碰 DOM 次序",
        ),
        (
            ".lt-content:has(> .lt-refetch) {\n  cursor: progress;\n}\n",
            "重取期间的忙碌光标——页面主体置了 inert 之后遮罩不再是命中落点，光标挂在内容区上",
        ),
    ] {
        assert!(css.contains(marker), "{why}（字面标记：改写时同步这里）");
    }
    // 转圈元素由外壳放进内容区、在 #page-body 之前：页面重渲染重写 #page-body 的 innerHTML，放在它里面会被冲掉
    assert!(
        common.contains(
            "<div class=\"lt-refetch-spin\" aria-hidden=\"true\"><span class=\"lt-spin\"></span></div>\n      <div id=\"page-body\"></div>"
        ),
        "init() 应把重取转圈的 sticky 元素放在 #page-body 之前（字面标记：改写时同步这里）"
    );
}

/// 回到本页（bfcache 恢复、切回标签页、网络恢复）：`refetchOnReturn` 在带 `persisted` 的 `pageshow` 上必验，在回到可见与网络
/// 恢复上带 soft 票（放行条件在 `a_return_triggers_respect_staleness_and_drafts`）；接了加载助手的十八个页面模块各登记恰一处。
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
    // 检索页的加载函数叫 run，其余十七个模块是 reload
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
        ("teams.js", "reload"),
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

/// 被顶掉的加载中止旧读：十八个登记了加载函数的页面模块，取数回调接加载助手给的 `signal`，回调里每一处读——直接发出的
/// `api()` / `apiMeta()`、经取数助手（`fetchPage` / `fetchSeg` / `fetchLists` / `app.people`）发出的——都把它透传下去；页面生存期只取一次的
/// 名称表（`loadScopeNames` / `loadKindCatalog`）与加载函数之外的读不传：中止名称表的读会让它永久落空。深语义见
/// `docs/architecture.md`——这里只钉接线（每个读的调用行都带 signal），行为由浏览器套件验（页面套件的 visible-matrix）。
#[test]
fn a_load_callback_passes_the_abort_signal_to_its_reads() {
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
    fn code(fn_body: &str) -> String {
        fn_body
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n")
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
        ("teams.js", "reload"),
        ("transcripts.js", "reload"),
        ("users.js", "reload"),
        ("webhooks.js", "reload"),
        ("memory-detail.js", "reload"),
        ("transcript-detail.js", "reload"),
        ("handoff-detail.js", "reload"),
        ("user-detail.js", "reload"),
    ] {
        let src = std::fs::read_to_string(format!("static/js/{file}")).expect("页面模块可读");
        // 三个接 background 的页面与团队页的加载函数带头参（另一枚守卫钉着 audit / stats 那一行）
        let sig = if matches!(file, "audit.js" | "stats.js" | "memory-detail.js") {
            format!("async function {loader}({{ background }} = {{}}) {{")
        } else if file == "teams.js" {
            "async function reload({ fromUrl = false, background = false } = {}) {".to_string()
        } else {
            format!("async function {loader}() {{")
        };
        let c = code(body_to_end(&src, &sig));
        let head = "load(state, render, async (signal) => {";
        let at = c.find(head).unwrap_or_else(|| {
            panic!("{file} 的取数回调须接加载助手给的 signal（字面标记：改写时同步这里）：{c}")
        });
        let cb = &c[at..];
        let cb = &cb[..cb.find("\n  });").expect("取数回调应有结尾")];
        let bare: Vec<&str> = cb
            .lines()
            .filter(|l| {
                let is_read = [
                    "api(",
                    "apiMeta(",
                    "fetchPage(",
                    "fetchSeg(",
                    "fetchLists(",
                    "app.people(",
                ]
                .iter()
                .any(|k| l.contains(k));
                is_read && !l.contains("signal")
            })
            .collect();
        assert!(
            bare.is_empty(),
            "{file} 的取数回调里这些读没接 signal——被顶掉的加载中止不了它们（字面标记：改写时同步这里）：{bare:?}"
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
            "state.loadAbort?.abort();\n  const ctrl = new AbortController();\n  state.loadAbort = ctrl;\n",
            "起新加载就中止被顶掉的旧读（键变了就中止旧查询）——放在 soft 票的早退之后、取数之前；signal 记在 state 上，下一次加载中止它",
        ),
        (
            "inflight.set(state, (inflight.get(state) ?? 0) + 1);\n  try {\n    result = await fn(ctrl.signal);\n",
            "取数在途计入——soft 票据此不顶掉在途的那一次；signal 交给 fn 透传给它这次发出的读",
        ),
        (
            "    return failOut(e);\n  } finally {\n    inflight.set(state, inflight.get(state) - 1);\n  }\n",
            "取数落定（成功、失败都算）之后减回来——失败走共用的失败出口 failOut（见 a_failed_first_load），finally 照样执行",
        ),
        (
            "  landedAt.set(state, Date.now());\n  landed.set(state, raw);\n  if (same) return \"same\";",
            "落地（含没变的那一次）记下落地时刻——soft 票的陈旧度看它；因未提交的输入让路的那次不记（回 \"held\"，见另一条用例）",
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
/// 不重画；数据变了而页面主体里有未提交的输入则回 `"held"`、不重画（下一条用例）；失败只出横幅。登记在上一条用例、soft 票的
/// 放行条件在下一条用例，深语义见 `docs/specs/2026-12-25-restore-revalidate-background.md` §二——这里只钉改变画面的字面，行为由
/// 浏览器套件验（页面套件的恢复重验段与助手级时序矩阵）。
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
            "  try {\n    raw = JSON.stringify(result ?? {});\n  } catch (e) {\n",
            "返回值的序列化包在 try 里——循环引用 / BigInt 不再把加载函数的 promise 打成无人接的拒绝",
        ),
        (
            "const same = background && raw === landed.get(state);\n",
            "返回值与上一次落地的逐字比——后台重验据它回 \"same\"",
        ),
        (
            "  landedAt.set(state, Date.now());\n  landed.set(state, raw);\n  if (same) return \"same\";",
            "返回值与上一次落地的逐字相同就回 \"same\"——不并入、不重渲染",
        ),
        (
            "if (!background) {\n      settle(); // 后台重验失败：画面不动，原因进横幅\n",
            "后台重验失败只记下错误、出横幅，画面不动（首载失败的「重试」接线在同一分支，另一条用例钉）",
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
                "const landed = await load(state, render, async (signal) => {",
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

/// 后台重验取回的数据变了、而页面主体里有未提交的输入：不并入、不重画、不记这次落地（下一次恢复 / 切回仍判「变了」再试），只出
/// 一句提示（同一页按 `HELD_NOTICE_MS` 节流）、回 `"held"`；前台加载不走这一支——检索页的查询框本身就是草稿控件，用户自己发起的
/// 重取照旧重画。读返回值的五个模块只认 `true` / `"same"`，`"held"` 落到它们既有的「没落地」分支（收尾的字面钉在上面两条用例里）。
/// 行为由页面套件验（profile-restore 场景：数据变了 + 草稿——不重画、出提示；数据没变 + 草稿——不出提示）。
#[test]
fn a_background_revalidation_holds_the_repaint_behind_unsaved_input() {
    let common = std::fs::read_to_string("static/js/common.js").expect("common.js readable");
    let at = common
        .find("export const load = async (state, render, fn) => {")
        .expect("common.js 应有导出的页面加载助手 load");
    let load = &common[at..];
    let load = &load[..load.find("\n};\n").expect("函数应有结尾")];
    let branch = "  if (background && !same && hasDraft()) {\n    if (Date.now() - (heldAt.get(state) ?? 0) >= HELD_NOTICE_MS) {\n      heldAt.set(state, Date.now());\n      message(t(\"common.load.held\"));\n    }\n    return \"held\";\n  }\n";
    assert!(
        load.contains(branch),
        "后台重验 × 数据变了 × 有草稿：只出一句提示（同一页两条之间隔满 HELD_NOTICE_MS 才再出）、回 \"held\"——不并入、不渲染（字面标记：改写时同步这里）：{load}"
    );
    let same_at = load
        .find("const same = background && raw === landed.get(state);\n")
        .expect("load 须先算出「返回值与上一次落地逐字相同」");
    let held_at = load.find(branch).expect("load 应有让路的那一支");
    let landed_at = load
        .find("  landedAt.set(state, Date.now());\n  landed.set(state, raw);\n")
        .expect("load 应有记落地的那一处");
    assert!(
        same_at < held_at && held_at + branch.len() == landed_at,
        "让路的那一支须在算出 same 之后、紧接在记落地（landedAt / landed）之前——中间不得再夹别的语句：记了落地，下一次恢复 / 切回就判「没变」、服务端的改动再也进不来；并入了 state 或渲染了，草稿就白丢（字面标记：改写时同步这里）：{load}"
    );
    // 条件缺一不可：只认后台（前台照旧重画）、只认数据变了（没变照旧回 "same"、不出提示）、只认有草稿
    for (marker, why) in [
        (
            "if (background && !same && hasDraft()) {\n",
            "让路的三个条件：后台重验、数据变了、页面主体里有草稿",
        ),
        (
            "const heldAt = new WeakMap();",
            "上一次出提示的时刻按 state 记（弱引用——页面的 state 换了，旧条目跟着回收）",
        ),
        (
            "const HELD_NOTICE_MS = 10000;",
            "同一页两条提示之间至少隔 10 秒",
        ),
    ] {
        assert!(common.contains(marker), "{why}（字面标记：改写时同步这里）");
    }
    let i18n = i18n_src();
    assert_eq!(
        i18n.matches("\"common.load.held\":").count(),
        2,
        "i18n 缺双语键 common.load.held"
    );
    for (needle, what) in [
        ("已暂停自动刷新", "zh：点明自动刷新已暂停"),
        ("auto-refresh paused", "en：点明自动刷新已暂停"),
    ] {
        assert!(
            i18n.contains(needle),
            "{what}（页面套件按 zh 原文断言提示）"
        );
    }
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
    let i18n = i18n_src();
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

/// 审计页恢复摘要的前后端线值同源（回滚那一支的同款）：前端判恢复事件的 kind 线值须与
/// `lingtai_memory::events::EVENT_MEMORIES_RESTORED` 逐字一致；摘要走共享的状态名映射、
/// 文案键两表都在——落库的事件 kind 改了而前端没跟，摘要就落回通用截断。
#[test]
fn audit_restore_brief_follows_the_restored_kind() {
    let audit = std::fs::read_to_string("static/js/audit.js").expect("audit.js readable");
    let marker = "const RESTORE_KIND = ";
    let at = audit
        .find(marker)
        .unwrap_or_else(|| panic!("audit.js 缺 {marker:?}"));
    let rest = &audit[at..];
    let start = rest.find('"').expect("标记后应有双引号串") + 1;
    let front = &rest[start..start + rest[start..].find('"').expect("串未闭合")];
    assert_eq!(
        front,
        lingtai_memory::events::EVENT_MEMORIES_RESTORED,
        "前端判恢复事件的 kind 线值须与事件常量逐字一致"
    );
    assert_eq!(
        front, "memories.restored",
        "落库的事件线值——改值即审计页摘要落回通用截断、订阅方按旧值收不到"
    );
    // 只看恢复那一支的函数体（回滚那支也调 statusName——整文件查会恒真）
    let at = audit
        .find("if (e.kind === RESTORE_KIND) {")
        .expect("audit.js 应有按 RESTORE_KIND 分流的摘要分支");
    let branch = &audit[at..];
    let branch = &branch[..branch.find("\n  }\n").expect("分支应有结尾")];
    assert!(
        branch.contains("t(\"audit.brief.restore\", {")
            && branch.contains("statusName(p.from_status)")
            && branch.contains("statusName(p.to_status)"),
        "恢复摘要应取文案键 audit.brief.restore，状态名走共享映射：{branch}"
    );
    let i18n = i18n_src();
    assert_eq!(
        i18n.matches("\"audit.brief.restore\":").count(),
        2,
        "文案键 audit.brief.restore 两表各一条"
    );
    for (needle, what) in [
        ("从归档恢复", "zh：点名「从归档恢复」"),
        (
            "Restored from archive",
            "en：点名 \"Restored from archive\"",
        ),
    ] {
        assert!(
            i18n.contains(needle),
            "audit.brief.restore 缺「{what}」：{needle:?}"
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
