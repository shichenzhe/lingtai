//! 浏览器级验证跑批器的源码守卫：套件清单、语法门、场景声明形态、
//! 断言名纯字面与跑批器自检。

use super::support::blank_js_comments;
use regex::Regex;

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
/// 可选工具链：裸 `cargo test`（PATH 上没有 node）打印跳过（沿 `scripts/ui-verify.sh`
/// 缺工具链退出码 3 的口径）；经全量门跑时恒注入 `LINGTAI_TEST_NODE_REQUIRED=1`，
/// 缺 node 即响亮红，不静默跳过。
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
            // 与 PG/LDAP「env 已设而连不上 = 响亮红」的门同构：经全量门跑时
            // （恒注入 LINGTAI_TEST_NODE_REQUIRED=1）缺 node 是响亮红，不静默跳过
            let required = std::env::var("LINGTAI_TEST_NODE_REQUIRED").unwrap_or_default();
            if !required.is_empty() && required != "0" {
                panic!(
                    "PATH 上没有 node——经全量门跑时这是响亮红不是跳过。装 node，或手工跑自检：node scripts/ui-verify/run.test.cjs"
                );
            }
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
