# 批 N 四十一级：ui-verify 跑批器的常设自检——`run.cjs` 可被 require、五处判读抽成纯函数、自检脚本 `run.test.cjs` 进 cargo 守卫（缺 node 跳过）

> 状态：已收口；直接在 main 上做（按仓库主人 2026-12-26 的指示不开分支、没有合并、不停在合并确认点），2026-12-29 开工、同日收口；基线 main `8fbcfec4`，`origin/main` `3c1daa7b`；来源：批 N 四十级规格 §七-4 的第 ④ 条（五条探针是一次性仪器、不入库——再动 `run.cjs` 的装载 / 索引路径时「要么带上它们、要么给 `scripts/ui-verify` 配一个常设的自检入口」）；批 N 三十八级规格 §七-3「变异仪器接筛子并收拢」改判顺延（Ruling R-41-3）；提交链 `ec96551e`〔规格〕→ `0846d048`〔T0 + T1 + 修复回合 T2，含规格随动〕→ 收口一笔〔纯文档〕；工具链改动——`scripts/ui-verify/run.cjs`、新文件 `scripts/ui-verify/run.test.cjs`、守卫与文档，`static/` 和 Rust 生产代码都不动；变异只配本批新写的断言与守卫的新测试；验证按 `docs/testing.md` §3.7 分级；任务审查 0 Critical / 0 Important / 8 Minor（两个判词都是 APPROVE）→ 修复回合 T2，没有触发行、不派复审与终审；读数与审查链在 §六、后续账在 §七；全量门没跑（触发行都不成立）、推送前欠一次；推送不在会话的授权内。

## 一、问题与事实

行号取自 `8fbcfec4`。`run.cjs` = `scripts/ui-verify/run.cjs`（1138 行），`static_ui.rs` = `crates/lingtai-server/tests/static_ui.rs`（4481 行）。

1. **跑批器的行为没有常设断言。** 守卫对 `run.cjs` 的七枚（`static_ui.rs:2273–2512`：`ui_verify_all_runs_every_suite_on_disk`、`ui_verify_checks_script_syntax_before_build`、`ui_verify_browsers_bypass_system_proxies`、`ui_verify_inflight_ledger_is_cleared_when_the_main_document_leaves`、`ui_verify_scene_declarations_are_well_formed`、`ui_verify_static_sweep_names_are_literal`、`ui_verify_plans_do_not_carry_the_index`）都是源码钉。cargo 侧起外部命令的先例只有起自家二进制与系统小工具的（`crates/lingtai-cli/tests/bin_e2e.rs` 的 `CARGO_BIN_EXE_lingtai` 与 `kill`、`crates/lingtai-server/tests/ingest_sched.rs` 与 `ingest_vision.rs` 的 `touch -t`）；全部 crate 的 `src/` 与 `tests/` 里没有一处起 `node`（`grep` 核过）。
2. **`run.cjs` 不可被 require。** 文件末 `:1131–1138` 在加载时直接 `main().catch(...)`，`grep -n "module.exports\|require.main"` 无命中。后果的实例是批 N 四十级 T1 的真回归（`--audit` 整条坏）：守卫 62 / 0、`cargo test -p lingtai-server --all-targets` 780 / 0 都看不见，只有浏览器级探针 PB-13 抓到（那一批规格 §四-2、§七-4）。
3. **一次性探针。** 批 N 三十八级规格 §七-8 的五条分支（索引不是合法 JSON / 形不对、全量趟套件抛错不写索引、`--only` 命中一条没跑到、`--form both` 叠筛选、选台 + 台内场景混选）由批 N 四十级的探针 PB-08 … PB-13 盖过、不入库；那一批规格 §七-4 的记档是「再动 `run.cjs` 的装载 / 索引路径时要么带上它们、要么给 `scripts/ui-verify` 配一个常设的自检入口」。
4. **五处判读写在流程中间、没法单独调用**：形态展开（`:981–986`）；抛错与场景外断言的判读（`:854–855`，结果在 `:856–864` 用掉）；索引写入条件（`:1070`）；选中却没跑到的检出（`:1059–1062`）；退出码（`:1101–1128`）。
5. **上一批的「不做」要推翻。** 批 N 四十级规格 §二-3 写了「`planLine` 一类纯函数不抽成可单测的模块（全量门不执行任何 JS，抽了也不进 test-all）」——见 Ruling R-41-1。
6. **文档四处写「全量门不执行任何 JS」**：`CLAUDE.md:42`、`docs/testing.md:1014`、`docs/testing.zh-CN.md:1009`、`scripts/ui-verify/syntax-check.cjs:4`（注释）。〔订正（Ruling R-41-13）：还有第五处——`static_ui.rs:2300–2302` 旧测试 `ui_verify_checks_script_syntax_before_build` 的 `///` 注释（跨行写的「全量门不执行任何 / JS，拦不住」），T1 的实现者报的；随修复回合改。〕`docs/testing.md` §3.7 的分级表（`:963–975`；中文 `:963–971`）没有 `run.cjs` 这一行，§4.3 自 `:1012` 起（中文 `:1007`）。
7. **现成的缝。** `syntax-check.cjs` 已经是「只导出、不执行」的模块（文件末 `module.exports = { checkScriptSyntax }`）。`main` 的语法门 `checkScriptSyntax([path.join(staticDir, "js"), __dirname])`（`:928`）排在 `--list` 分支（`:942–945`）之前、扫的是整个 `scripts/ui-verify/` 目录（`SCRIPT = /\.(?:js|cjs|mjs)$/`）——落在那里的新脚本自动被查语法；`walk`（`syntax-check.cjs:14–19`）对不存在的目录直接抛，所以临时根下要有 `crates/lingtai-server/static/js/` 这个目录。`node --check` 每个脚本约 0.02 秒（本机 Node v26.7.0，五个脚本各一遍实测）。
8. **守卫读文件是点名的**：`run.cjs`、`syntax-check.cjs`、`suite-<名>.cjs`；`read_dir` 只数 `suite-` 起头的（`:2274`）——新文件不被现有七枚扫到，也不进套件清单。
9. **Node 自带测试运行器的缺省发现模式**含 `**/*.test.{cjs,mjs,js}`（`nodejs.org/api/test.html`，「Running tests from the command line」）。
10. **变异仪器一族的现状**（核批 N 三十八级规格 §七-3 时读的，不入库的仪器）：`fm_apply.py` 在 `/tmp/lt-n30-ctrl/` 与 `/tmp/lt-n31-ctrl/`，批 N 三十八级有派生的 `_fm_apply_n37.py`、批 N 三十九级有 `_fm.py`（文件头：「接口与批 N 三十七级 / 三十八级用的 fm_apply.py 相同」）——浏览器级变异批仍以它为底，那一批规格 §七-3 的「仪器本身还没接（`--only-file`）」原样成立。

## 二、设计

### 1. 脚本侧

1. **`run.cjs` 可被 require。** 文件末的 `main().catch(...)` 整段包进 `if (require.main === module) { … }`；其后加一份 `module.exports`，导出 `EXIT_OK` / `EXIT_FAIL` / `EXIT_ERROR` / `EXIT_SKIP`、`UsageError`、`STATIC_UNIT`、`hasSelection`、`parseArgs`、`indexPath`、`sourcePrints`、`loadIndex`、`writeIndex`、`makeUnits`、`makePlanner`、`near`、`onlyRegex`、`resolve`、`plannedIds`、`planLine` 与下一条的五个。被 require 时不读 `process.argv`、不打印、不退出；直接 `node run.cjs …` 的行为一个字不变。
2. **五处等价抽取**（行为不变；调用点改用它们；每个函数上方一行 rustdoc 风格的中文注释）：

   | 函数 | 取自 | 契约 |
   |---|---|---|
   | `planForms(form, platform)` | `:981–986` | 回实际要跑的形态数组：`both` 展开成 `["dev", "shipped"]`；非 `darwin` 去掉 `shipped`（单值的 `shipped` 也去掉——回空数组）；单值形态不展开。〔订正（Ruling R-41-9）：原写「单值原样」——原 `:981–986` 的剔除条件对任何含 `shipped` 的数组都生效，T0 的实现者对码时指出。〕`main` 里的提示行改按 `["both", "shipped"].includes(opt.form) && !forms.includes("shipped")` 打 |
   | `judgeRun(results)` | `:854–855` | 回 `{ thrown, outside }`：`thrown` =「脚本执行未抛异常」那条红着；`outside` = 场景外断言（`unit` 为空）的名字数组，抛错那条不算。`runSuite` 的「断言都在场景 / 台里」那条红与返回值改读它 |
   | `keepsIndex(run)` | `:1070` | 回布尔：声明过单元、没抛错、没有场景外断言三者齐备 |
   | `missingOf(p, ran)` | `:1059–1062` | 回「选中却没跑到」的条目数组：`p.exact` 里没在 `ran` 的逐条；`p.regexes` 里一条都没有断言名匹配的报 `--only ${re}（匹配的断言一条都没跑到）`。次序同现在（先精确名、后正则） |
   | `verdict({ failed, missing, dupNames })` | `:1101–1128` | 回退出码：有失败 `EXIT_FAIL`；断言名重复或选中却没跑到 `EXIT_ERROR`；否则 `EXIT_OK`。`main` 末尾的三段打印与工作目录处理不动，四处 `process.exit(...)` 改用 `verdict` 算出的那一个值 |

3. **七枚源码钉钉着的字面一个不动**：`opt.suite === "all" ? [`（`ui_verify_all_runs_every_suite_on_disk`）、语法门在 `if (opt.build)` 之前、`chromium.launch(` 恰 2 与 `args: [NO_PROXY]` 恰 2、`--scene` `--only-file` `--audit` `--list` `createHash("sha256")` 五个标记、两条 `#static` 断言名的字面、`run.cjs` 里没有对 `.ix` 的属性读取。两个脚本里都不许出现以 `import` 或 `export` 起头的行（语法门会当成 ESM）。
4. **新文件 `scripts/ui-verify/run.test.cjs`**——跑批器的自检，零依赖（只用 `node:` 内置模块）、不起浏览器、不读仓库的索引、不写仓库目录：
   - 输出与 `run.cjs` 同款：每条断言一行 `PASS  <断言名>` 或 `FAIL  <断言名>  — <读数>`，末行 `== n/n passed ==`。退出码：全绿 0、有红 1、自检自身异常 2。没有参数（整份一两秒，不给 `--only` / `--list`）。
   - 临时目录建在 `os.tmpdir()` 下，全绿时删掉、有红时保留并把路径打进末行之前。**先 `process.chdir(临时目录)`` 再 `require("./run.cjs")`**：缺了 `require.main` 守卫时 `main` 会在 require 时跑起来，落到「不在仓库内运行」退出 2——起不了浏览器。
   - 夹具索引（进程内组装，不经套件）：`units` 依次是 `#static`（scene，`ms` / `total` 为 null）、`list-load`（stage，`ms` 3、`total` 9）、`probe-malformed`（scene，`parent` `list-load`）、`shell-return`（scene，`parent` `list-load`、`needs` `["probe-malformed"]`）；`names` 与 `owner` 依次是「静态资产全部可达且与源码树字节一致」/「壳页全部可达、zh 形态与源码树字节一致」（`#static`）、「列表首屏可达」（`list-load`）、「畸形输入被拒」（`probe-malformed`）、「/app/audit 审核页可达」/「切回标签页重验」（`shell-return`）、「OAuth 回调可达」（`list-load`）；`suite` 取 `pages`、`sources` 取 `sourcePrints("pages")`。黑盒趟的临时根下建 `crates/lingtai-server/static/js/`（空目录）与 `writeIndex` 写出的索引。
   - **断言名是契约**（唯一、不再改；下表的读数里，落笔前用不入库的干跑脚本对着 `8fbcfec4` 的 `run.cjs` 机械核过的只有当时已经存在的函数能算的那部分——A1 … A4、A19 / A20、A21 的四种用法错、A22、A23、A25 的键集、A26、A27〔`/tmp/lt-n41-ctrl/dry-spec.out`〕；A5 … A18、A24、A28 … A35 与 B1 … B6 是对着源码读出来的，落笔前没有机械核，T0 之后自检 42 / 42 是它们的第一次机械核——A30 就是读错的那一条（Ruling R-41-10））：

   | 编号 | 断言名 | 读数 |
   |---|---|---|
   | A0 | `exports：跑批器导出纯调度函数、被 require 时不跑 main` | 导出清单里第 1 条列的每个都是函数或常量；走到这一行时进程还活着 |
   | A1 | `parseArgs：--list 与 --audit 同给是用法错` | 抛 `UsageError`，message 是 `--list 与 --audit 不能一起用` |
   | A2 | `parseArgs：--audit 叠 --only / --only-file 是用法错` | 两种各抛 `UsageError`，message 是 `--audit 只能叠加 --scene（按单元查，不按断言名）` |
   | A3 | `parseArgs：--ignore-case 没有 --only 时是用法错` | 抛 `UsageError`，message 是 `--ignore-case 只作用于 --only 的正则——先给 --only` |
   | A4 | `parseArgs：未知参数、取值非法、缺参数值各是用法错` | `--nope` / `--form x` / `--suite x` / `--only`（缺值）各抛 `UsageError`，message 依次是 `未知参数 --nope` / `--form 取值非法：x` / `--suite 取值非法：x` / `--only 缺参数值` |
   | A5 | `parseArgs：不给参数时三份筛选清单是空的、不带开关` | `scene` / `only` / `onlyFile` 都是 `[]`，`list` / `audit` / `ignoreCase` / `build` / `keep` 都是 `false`，`suite` 是 `all`，`root` 是 `null`；`form` 是 `process.platform === "darwin" ? "both" : "dev"`（不断言字面，按平台算） |
   | A6 | `hasSelection：三份清单任一非空就算有筛选` | 三份各给一条都是 `true`，全空是 `false` |
   | A7 | `indexPath：索引在根下 target/ui-verify/ 里按套件名落文件` | `indexPath(root, "pages")` 等于 `path.join(root, "target", "ui-verify", "index-pages.json")` |
   | A8 | `loadIndex：没有索引文件是用法错` | 空的临时根上抛 `UsageError`，message 以「没有 pages 套件的索引」起头、含「先不带筛选参数把这个套件跑一遍」 |
   | A9 | `loadIndex：索引不是合法的 JSON 是用法错` | 索引文件写 `{ not json`：抛 `UsageError`，message 含「索引不是合法的 JSON」 |
   | A10 | `loadIndex：索引的形不对是用法错` | 文件里只有 `{"suite":"pages"}`：抛 `UsageError`（不是 `TypeError`），message 含「索引的形不对」 |
   | A11 | `loadIndex：断言名重名的索引是用法错` | `names` 里「列表首屏可达」出现两次：抛 `UsageError`，message 含「断言名重复：列表首屏可达」 |
   | A12 | `loadIndex：套件文件在索引写下之后改过是过期` | 把 `sources["run.cjs"]` 改成 64 个 `0`：抛 `UsageError`，message 含「索引过期：run.cjs 在索引写下之后改过」 |
   | A13 | `loadIndex：指纹相符的索引原样读回` | `units` / `names` / `owner` 与写进去的逐项相等，`sources` 等于 `sourcePrints("pages")` |
   | A14 | `writeIndex：#static 的条目在最前` | `results` 里有 `unit` 为 `#static` 的断言时，写出的 JSON `units[0].id` 是 `#static`；没有时不出现在 `units` 里 |
   | A15 | `writeIndex：断言名重名时不写` | 重名的 `results`：回 `{ file, dup }`、`dup.length` 是重名条数，`file` 不存在 |
   | A16 | `writeIndex：写下的索引 loadIndex 读得回、指纹与条目次序不变` | 夹具索引经 `writeIndex` 写出再 `loadIndex`：`units` 的 id 次序是 `#static list-load probe-malformed shell-return`，`names` / `owner` 逐项相等，`allPass` 与 `results` 的 `ok` 对得上 |
   | A17 | `makeUnits：id 不合法、前置不是数组、id 重复、前置指向更晚的单元各是用法错` | 四种各抛 `UsageError`，message 依次含「单元 id 只用小写字母、数字与连字符」「前置要写成数组」「单元 id 重复」「没有在它之前声明」 |
   | A18 | `makeUnits：计划外的单元跳过、台内场景随台整份带到、次序是调用序` | 声明 `list-load`（台，台内 `probe-malformed`、`shell-return`）；筛选 `run` 是 `list-load shell-return`、`whole` 空时执行次序是 `list-load shell-return`；`run` 只有 `list-load`、`whole` 带上 `list-load` 时是 `list-load probe-malformed shell-return`；`size` 是 3、`current()` 在台内是台、出台是 null |
   | A19 | `makePlanner：选台内场景带上它的台与前置、run 是插入序` | `makePlanner(ix)(["shell-return"])`：`run` 是 `shell-return list-load probe-malformed`、`whole` 空；`(["probe-malformed"])`：`run` 是 `probe-malformed list-load` |
   | A20 | `makePlanner：选台是整台——whole 里有它、台内场景都进 run` | `(["list-load"])`：`whole` 是 `list-load`，`run` 是 `probe-malformed list-load shell-return` |
   | A21 | `resolve：--scene 的 id 不在索引里、正则不合法、没有断言名匹配、断言名对不上各是用法错` | 四种各抛 `UsageError`，message 依次是 `--scene nope：pages 套件的索引里没有这个单元`、含 `--only [：正则不合法`、`--only nope-xyz：pages 套件里没有断言名匹配`、`断言名对不上：切回标签页重验X（名字最相近的几条：切回标签页重验）` |
   | A22 | `resolve：--only 以 / 起头的串是匹配这个路径片段的普通正则` | `--only /app/audit` 命中「/app/audit 审核页可达」；`--only /重验/i` 没有断言名匹配（抛 `UsageError`） |
   | A23 | `resolve：--ignore-case 让 --only 不分大小写` | `--only oauth` 没有匹配；`ignoreCase` 为真时命中「OAuth 回调可达」 |
   | A24 | `resolve：--only-file 逐行读全名，# 起头与空行不计，读不了、里面没有断言名都是用法错` | 临时文件写「# 注释」「空行」「切回标签页重验」：`exact` 含这一条；不存在的路径抛 `UsageError`、message 含「读不了」；只有注释与空行的文件抛 `UsageError`、message 含「里没有断言名」 |
   | A25 | `resolve：计划不带索引、roots 与 exact 去重保序` | 返回值的键恰是 `exact regexes roots run whole`；`--only 重验` 叠 `--only-file` 的同一条断言名时 `exact` 里只出现一次、`roots` 是 `shell-return`；`regexes` 的每项带 `re` 与 `rx` |
   | A26 | `plannedIds：按索引 units 的声明序列出——计划来自 makePlanner（审计循环的形态）` | `plannedIds(makePlanner(ix)(["shell-return"]), ix)` 是 `list-load probe-malformed shell-return` |
   | A27 | `planLine：按执行序打，整台与前置的个数对得上` | `--only 重验`：`选中 1 个单元、1 条断言 → 执行 3 个单元（含前置 2 个）：list-load probe-malformed shell-return`；`--scene '#static' --scene list-load`：`选中 2 个单元、0 条断言 → 执行 4 个单元（整台 1 个）：#static list-load probe-malformed shell-return`；`--scene '#static'`：`选中 1 个单元、0 条断言 → 执行 1 个单元：#static` |
   | A28 | `planForms：both 在 darwin 上展开成 dev + shipped` | `planForms("both", "darwin")` 是 `dev shipped` |
   | A29 | `planForms：both 在非 darwin 上只剩 dev` | `planForms("both", "linux")` 是 `dev` |
   | A30 | `planForms：单值形态不展开——dev 原样，shipped 只在 darwin 上留` | `planForms("dev", …)` 在 `darwin` / `win32` 上都是 `dev`；`planForms("shipped", "darwin")` 是 `shipped`；`planForms("shipped", "win32")` 是 `[]`。〔订正（Ruling R-41-9）：原名「planForms：单值形态原样」、原读数「`dev` / `shipped` 各回只含自身的一项，与平台无关」——与原行为不符；断言体 T0 起就按原行为写，名字随修复回合改。〕 |
   | A31 | `judgeRun：抛错那条红算 thrown、场景外断言单列且抛错那条不算` | 结果里「脚本执行未抛异常」红着：`thrown` 真、`outside` 里没有它；再加一条 `unit` 为 null 的别的断言：`outside` 恰是它的名字；全绿的结果 `thrown` 假、`outside` 空 |
   | A32 | `keepsIndex：声明过单元、没抛错、没有场景外断言三者齐备才写索引` | 三者齐备是真；各缺一个是假；`outside` 是 0 以外的数是假 |
   | A33 | `missingOf：精确名没跑到逐条列出、正则一条都没匹配时报那条正则` | `exact` 两条里跑到一条、`regexes` 一条没匹配：回 `[没跑到的那条, "--only nope-xyz（匹配的断言一条都没跑到）"]`；正则匹配到了就不出现 |
   | A34 | `missingOf：都跑到了是空` | 回 `[]` |
   | A35 | `verdict：有失败 1、重名或没跑到 2、其余 0` | `{ failed: 1, missing: 0, dupNames: 0 }` 是 1；`{ 0, 1, 0 }` 与 `{ 0, 0, 1 }` 是 2；`{ 0, 0, 0 }` 是 0；三者都非空时是 1 |
   | B1 | `cli：--list 按索引列出单元与断言名、退出码 0` | 起子进程 `node run.cjs --root <临时根> --list --suite pages`：退出码 0；标准输出含 `== 索引：`、`[stage] list-load（`、`[scene] probe-malformed（` 与夹具的每一条断言名，不含「工作目录」 |
   | B2 | `cli：--list 叠 --scene 打筛选行（执行序）` | 同上加 `--scene shell-return`：退出码 0；标准输出含 `== 筛选：选中 1 个单元、0 条断言 → 执行 3 个单元（含前置 2 个）：list-load probe-malformed shell-return ==` |
   | B3 | `cli：--list --audit 是用法错——退出码 2、带用法` | 退出码 2；标准错误含「--list 与 --audit 不能一起用」与「用法：scripts/ui-verify.sh [--form dev|shipped|both]」 |
   | B4 | `cli：--ignore-case 没有 --only 是用法错——退出码 2` | 临时根同 B1；退出码 2；标准错误含「--ignore-case 只作用于 --only 的正则」 |
   | B5 | `cli：根下没有 static 目录——退出码 2 并点名` | 临时根下不建目录：退出码 2；标准错误含「不在仓库内运行」 |
   | B6 | `cli：索引不是合法的 JSON——退出码 2、带用法` | 索引文件写 `{ not json`：退出码 2；标准错误含「索引不是合法的 JSON」；标准输出不含「工作目录」 |

   共 42 条（A 组 36 条进程内、B 组 6 条黑盒起 `node run.cjs`）。B 组的临时根与索引每组一个，不与 A 组共用；子进程的 `NODE_PATH` 等环境原样继承。

### 2. 守卫

`static_ui.rs` 在 `ui_verify_plans_do_not_carry_the_index` 之后加一枚 `ui_verify_runner_selftest_passes`：起 `node <CARGO_MANIFEST_DIR>/../../scripts/ui-verify/run.test.cjs`（工作目录是 crate 目录，清空环境变量的事不做）。

- PATH 上找不到 `node`（`io::ErrorKind::NotFound`）：打印一行「跳过：PATH 上没有 node——跑批器自检没跑（`node scripts/ui-verify/run.test.cjs` 可手工跑）」后返回——可选工具链的既有口径（`scripts/ui-verify.sh` 缺工具链退出码 3，Ruling R-41-2）。
- 起了但失败（别的 `io::Error`、被信号终止）：panic，带 stderr。
- 退出码非 0：panic，带 stdout 与 stderr。
- 〔修复回合 T2（Ruling R-41-13）补两处〕① 那一行「== n/n passed ==」须是标准输出的**最后一个非空行**（原来只核「恰有一行匹配」，末行之后再有别的输出它看不见）；② 紧跟在这枚之后另加一枚源码钉 `ui_verify_runner_wires_the_pure_functions`：`run.cjs` 里五个纯函数的调用点字面 `const forms = planForms(opt.form, process.platform);`、`const { thrown, outside } = judgeRun(results);`、`} else if (keepsIndex(run)) {`、`missing.push(...missingOf(p, ran));`、`const code = verdict({ failed, missing, dupNames });` 各恰 1 处，`process.exit(code);` 恰 4 处——调用点在起浏览器之后才走到，自检只盖函数本身、接线错了它看不见（任务审查的 ⚠️-4）。
- 退出码 0 时再核三件事：标准输出恰有一行匹配 `^== (\d+)/(\1) passed ==$` 且两个数相等、至少是 1（正则里的反引用 Rust 不支持就分两步比）；`PASS  ` 起头的行数等于那个数；`FAIL  ` 起头的行数是 0；`PASS  ` 行里的断言名没有重复。

### 3. 文档

- `docs/testing.md` 与 `docs/testing.zh-CN.md`：§3.7 分级表各加一行「`scripts/ui-verify/run.cjs` 与 `run.test.cjs`｜每次都跑：`cargo test -p lingtai-server --all-targets`（跑批器自检在那里面；缺 node 时打印跳过）｜只在必要时：`scripts/ui-verify.sh` 一次——索引的指纹盖 `run.cjs`，改了它索引必刷」；§4.3 首段各改一句（「`test-all` 不执行任何 JS」改成「`test-all` 不执行浏览器——唯一的例外是跑批器的自检」并给出手工跑的命令与缺 node 的行为）。
- `CLAUDE.md:42`：「全量门不执行任何 JS」改成「全量门不执行浏览器；唯一的 JS 是跑批器自检 `scripts/ui-verify/run.test.cjs`（毫秒到秒级、不起浏览器、缺 node 跳过）」，后半句（改哪些东西后须另跑 `scripts/ui-verify.sh`）不动。
- `scripts/ui-verify/syntax-check.cjs:4` 的注释里那半句改成「cargo 侧只执行跑批器的自检、不查前端脚本的语法」。
- 〔修复回合 T2 补〕`crates/lingtai-server/tests/static_ui.rs` 里 `ui_verify_checks_script_syntax_before_build` 上方那三行 `///`：括号里改成「cargo 侧只跑跑批器的自检、不查前端脚本的语法，拦不住」（§一-6 的第五处）。
- `docs/specs/README.md` 加「在做」一行，收口时改状态格。

### 4. 不做

- 不给自检加 `--only` / `--list` / 审计模式；不把它接进 `scripts/ui-verify.sh`（cargo 守卫已是入口，手工跑就是 `node scripts/ui-verify/run.test.cjs`）。
- 不用 `node --test` 包它：自检自己打稳定格式的末行，守卫解析末行——Node 自带 reporter 的输出文档明说「不应程序化依赖」（§五）。
- 不抽 `runSuite` / `main` 里起浏览器、起 `serve` 的流程（那是浏览器级全套的事）；不给套件（`suite-*.cjs`）与 `static/` 写任何自检。
- 不动 `list_pages_load_through_the_shared_helper` 的 `body_to_end` + `code()` 口径（沿批 N 四十级规格 §七-4 ③：动那个测试时一并定）。
- 批 N 三十八级规格 §七-3（变异仪器接筛子并收拢）顺延（Ruling R-41-3）；§七-4 / -9 / -10 与批 N 三十七级规格的记档项照旧顺延。

## 三、边界与裁定

- **Ruling R-41-1（推翻批 N 四十级规格 §二-3 的「不做」）**：`run.cjs` 的纯调度函数抽出来、给自检调用。理由是 §一-2 的实例——不 require 得了，行为回归只能靠起浏览器的探针抓；那一批写「不做」时的前提「抽了也不进 test-all」由本批的守卫破掉。代价：`run.cjs` 多一个导出面，七枚源码钉要在 T0 之后逐枚重跑。
- **Ruling R-41-2（缺 node 跳过、不红）**：守卫在 PATH 上没有 `node` 时打印跳过。沿 `scripts/ui-verify.sh` 的既有口径（可选工具链，缺了退出码 3）；要不要让 `scripts/test-all.sh` 把 node 当前置（缺了响亮红）是仓库主人的裁定（§七-1）。代价：没装 node 的机器上这一枚恒绿、自检等于没有。
- **Ruling R-41-3（「变异仪器接筛子并收拢」顺延）**：批 N 三十八级规格 §七-3 原样成立（§一-10），但本批不跑浏览器级变异批，没有真实的用法能给「收拢」当验据——仪器不靠用法改等于空改。下一次配浏览器级变异批的批次开工时做，用那一批的变异表验。常设化的那一半（跑批器自己的行为断言）由本批做掉。
- **Ruling R-41-4（文件名与发现模式）**：叫 `run.test.cjs`——落在 Node 自带测试运行器的缺省发现模式里（§一-9），不叫 `suite-` 起头所以不进套件清单（§一-8）。自检不是套件：它不进索引、`--suite all` 不跑它。
- **Ruling R-41-5（抽取范围的界）**：只抽「给了输入、读结果就能判」的五处（§二-2）；每处的等价性由自检的函数级断言加变异批证，流程级的等价性由浏览器级全套一次证。
- **Ruling R-41-6（自检的牙只认变异批）**：A 组在基线上整份红是构造出来的（`require` 即跑 `main`），不是有意义的修前红——自检的每条断言都要有自己的一条变异压过；B 组在基线的 `run.cjs` 上应全绿，是 T0 行为不变的一份读数（B 组断言写进自检之前，`run.cjs` 不可 require，所以这份读数取在 T0 之后：把工作树里的 `run.cjs` 换回基线那一份、只留自检文件跑一遍〔订正（Ruling R-41-12）：括号里的取法行不通——基线的 `run.cjs` 一被 require 就跑 `main`，自检在第一条断言之前就退出 2。改成进程外比，见 §四-7。〕）。
- **Ruling R-41-7（验证范围）**：分级门三段；自检的变异批与守卫新测试的牙（§四-1、§四-2）；浏览器级全套一次（`run.cjs` 的指纹进索引——先整跑刷索引）；不跑浏览器级变异批（本批不改任何断言所依赖的 `static/` 产品代码段与夹具）；全量门不跑。
- **Ruling R-41-8（任务切分）**：T0 = §二-1 的四条（`run.cjs` 的导出、五处抽取、`run.test.cjs`——自检要调新函数，放同一任务）；T1 = 守卫与文档。两次任务的改动攒在同一个工作树里，提交由批会话做；分级门与浏览器级全套在最终工作树上各跑一次。
- **Ruling R-41-9（A30 的读数写错）**：规格原写 `planForms` 的「单值形态原样、与平台无关」，原代码在非 darwin 上对单值的 `shipped` 同样剔掉（回空数组）。以原行为为准（「运行行为一个字不变」），规格订正、断言改名「planForms：单值形态不展开——dev 原样，shipped 只在 darwin 上留」。T0 的实现者没有改实现去迁就规格，处置对。
- **Ruling R-41-10（干跑只盖了已存在的函数）**：规格与规格提交 `ec96551e` 的说明里「断言表的读数在落笔前……核过」说宽了——五处抽取与 `loadIndex` / `writeIndex` / `makeUnits` 那些行是读码推的，没有机械核。以后等价抽取的预期要把原文那几行原样求值来核（不必等新函数存在）；提交说明不回改，订正挂在 §二-1。
- **Ruling R-41-12（Ruling R-41-6 的取法订正）**：自检的 B 组拿基线的 `run.cjs` 跑不起来（它在加载时就跑 `main`），所以「T0 行为不变」的黑盒读数改在进程外取：基线的 `run.cjs`（`git show 8fbcfec4:scripts/ui-verify/run.cjs`）与工作树的各放一棵影子树，同一批命令行、同一个临时根路径，比退出码与两路输出（§四-7）。
- **Ruling R-41-11（变异预期实跑前的三条订正）**：SA2 / SA23 / SA30 的预期红集按 §四-1 表后那段订正；订正件写于任何实跑之前，成文时与原件分列。
- **Ruling R-41-13（任务审查之后）**：T0 的任务审查 0 Critical / 0 Important / 8 Minor，两个判词都是 APPROVE。M1–M6 进修复回合 T2a：自检自身异常（退出码 2）那条路把保留的临时目录路径打到标准错误；`cli()` 按「起不来 / 超时 / 被信号终止」分报；两个助手补 `/** */`；A30 断言体里的注释改成陈述现行事实（不叙述抽取前的文本）；B3 不白建临时根；三条退出路径改成只设 `process.exitCode`、自然结束——Node 文档明说 `process.exit()` 不等标准输出的写完成，而末行是守卫要解析的契约。M7（提示行条件与 `skipped` 是同一个谓词算两遍）、M8（手写的断言原语）记档不改。批会话另加三处进修复回合 T2b：末行钉、源码钉 `ui_verify_runner_wires_the_pure_functions`（审查的 ⚠️-4：`main` 里四处调用点只能读码证）、第五处旧说法。`run.cjs` 自己「打完末行紧接 `process.exit`」同款（M6 的同类）本批不动——记进 §七。

## 四、验证计划

1. **自检的变异批**（影子目录 `/tmp/lt-n41-ctrl/shadow/`：把 `scripts/ui-verify/` 整目录拷进去，每条变异在副本上落、`node shadow/run.test.cjs` 判决；不起浏览器，每趟两秒上下）。预登记先于实跑；判决器入口先跑自检；预期「红在哪几条」沿夹具推，下表是预登记的底稿，实跑前原样抄进预登记件：

   | 组 | 变异（落在 `run.cjs` 的） | 预期红 |
   |---|---|---|
   | SA1 | `planForms`：`["dev", "shipped"]` → `["dev"]` | A28 |
   | SA2 | `planForms`：`platform !== "darwin"` → `platform === "darwin"` | A28 A29 |
   | SA3 | `judgeRun`：`&& !r.ok` → `&& r.ok` | A31 |
   | SA4 | `judgeRun`：去掉 `&& r.name !== "脚本执行未抛异常"` | A31 |
   | SA5 | `keepsIndex`：去掉 `!run.thrown` | A32 |
   | SA6 | `keepsIndex`：`!run.outside` → `true` | A32 |
   | SA7 | `missingOf`：删掉 `exact` 那个循环 | A33 |
   | SA8 | `missingOf`：正则那条的条件恒假 | A33 |
   | SA9 | `verdict`：`failed` 分支回 `EXIT_OK` | A35 |
   | SA10 | `verdict`：删掉 `missing` 分支 | A35 |
   | SA11 | `loadIndex`：删掉「形不对」那一检 | A10 |
   | SA12 | `loadIndex`：删掉「过期」那个循环 | A12 |
   | SA13 | `loadIndex`：删掉重名那一检 | A11 |
   | SA14 | `writeIndex`：`units.unshift(...)` → `units.push(...)` | A14 A16 |
   | SA15 | `writeIndex`：删掉 `if (dup.length) return { file, dup };` | A15 |
   | SA16 | `plannedIds`：`.map((u) => u.id)` 之后 `.reverse()` | A26 A27 B2 |
   | SA17 | `onlyRegex`：`ignoreCase ? "i" : ""` → `""` | A23 |
   | SA18 | `onlyRegex`：以 `/` 起头以 `/` 加字母收尾的串改按 `/源文本/标志` 读 | A22 |
   | SA19 | `parseArgs`：删掉 `--list` 与 `--audit` 互斥那一检 | A1 B3 |
   | SA20 | `parseArgs`：删掉 `--ignore-case` 那一检 | A3 B4 |
   | SA21 | `resolve`：返回值多带 `ix` | A25 |
   | SA22 | `resolve`：`picked` 的去重删掉（`exact` 里允许重复） | A25 |
   | SA23 | `makePlanner`：`add` 里带动台内场景的那个循环删掉 | A20 |
   | SA24 | `makeUnits`：`execute` 的筛选去掉 `whole` 那半边 | A18 |
   | SA25 | `makeUnits`：`register` 删掉「前置只能指向更早的单元」那一检 | A17 |
   | SA26 | `main().catch(...)` 外面的 `require.main === module` 去掉 | 自检在 require 时退出 2——整份没跑（判决按退出码 2 记，不按红集） |
   | SA27 | `main().catch`：`UsageError` 分支的 `process.exit(EXIT_ERROR)` → `EXIT_OK` | B3 B4 B5 B6 |
   | SA28 | `main`：删掉 `staticDir` 存在性那一检 | B5 |
   | SA29 | `main`：`--list` 分支的 `process.exit(EXIT_OK)` → `EXIT_ERROR` | B1 B2 |
   | SA30 | `indexPath`：文件名里多拼一段 | A7 B1 B2 B6 |
   | SA31 | `hasSelection`：删掉 `onlyFile` 那一项 | A6 |
   | SA32 | `near`：恒回空串 | A21 |

   预登记（`/tmp/lt-n41-ctrl/prereg-sm.json`，写于 T0 派单之前）的预期就是上表「预期红」一列。实跑之前对着 T0 的代码把 32 条逐条重推，三条要订正（Ruling R-41-11；订正另落 `prereg-sm-sup1.json`，写于任何实跑之前；预登记原件不回改）：**SA2** 多 A30（A30 订正后对平台敏感：`shipped` 在 darwin 上被剔、在别的平台上留下）；**SA23** 多 A27（第二个计划行 `--scene '#static' --scene list-load` 选的是台，台内场景不再进 `run`）；**SA30** 少 B6（自检写索引也走 `indexPath`，坏 JSON 跟着落到改过的路径上，读数不变）。

2. **守卫新测试的牙**（影子工作树里替换 `run.test.cjs`，重编测试二进制后只跑 `ui_verify_runner_selftest_passes`）：

   | 编号 | 替身 | 预期 |
   |---|---|---|
   | SB1 | 打一行 `FAIL  x`、退出 1 | 守卫红（退出码非 0） |
   | SB2 | 不打印、退出 0 | 守卫红（没有末行） |
   | SB3 | 打 `PASS  a`、`FAIL  b` 与 `== 1/2 passed ==`、退出 0 | 守卫红（`FAIL  ` 行数、两个数不等） |
   | SB4 | 打两行 `PASS  same` 与 `== 2/2 passed ==`、退出 0 | 守卫红（断言名重复） |
   | SB5 | 本体不变，PATH 里去掉 `node` | 守卫绿、打印跳过那一行（预期跳过） |
   | SB6 | 打 `PASS  a`、`== 1/1 passed ==`、再打一行「尾巴一行」、退出 0 | 守卫红（末行之后还有输出——修复回合加的那枚钉） |

   新源码钉的牙（修复回合 T2b 加的断言；预登记在 `prereg-g.json`，写于任何实跑之前）：**SC0** 不变异——两枚守卫都绿；**SC1–SC6** 把工作树里 `run.cjs` 的调用点逐处改回内联（第一个 `process.exit(code);` → `process.exit(EXIT_OK);`；`keepsIndex` / `missingOf` / `planForms` / `judgeRun` / `verdict` 五处调用点各改成内联的等价写法）——每条新钉红、自检守卫仍绿（自检看不见接线，正是这枚钉的立身之本）。替身与变异都落在工作树里、跑完逐字节还原（sha256 核）；守卫二进制已编好时 Rust 源没动就不重编。

3. **分级门三段**（最终工作树）：`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test -p lingtai-server --all-targets`——最后一项里含新守卫与七枚旧钉；读数与上一批（58 个目标 781 / 0 / 0）逐目标比。
4. **浏览器级全套一次**：`scripts/ui-verify.sh`（源码树形态与发布形态替身），先整跑刷索引；读数与上一遍（1407 / 1407）逐条比。
5. **任务审查一环**（对照规格 + 代码质量；任务书带「对比业界成熟做法」）。
7. **T0 行为不变的黑盒读数**（`/tmp/lt-n41-ctrl/_b_equiv.py`）：15 个命令行——自检 B 组的 6 个加 9 个不进自检的（缺省套件 `--list`、`--scene '#static'` 叠选台、`--only` 叠 `--only-file`、`--only` 正则不合法、`--scene` 的 id 不在索引里、`--suite` 取值非法、未知参数、坏索引叠筛选、既没有 static 目录也不带筛选）——在基线的 `run.cjs` 与工作树的 `run.cjs` 上逐字比退出码与两路输出；比对器带自检（对照树落一处变异时恰 B3 不同）。
6. **全量门不跑**（`docs/testing.md` §3.7 的触发行都不成立）。

## 五、对比业界成熟做法

一手出处是 Node 自带的测试运行器（`https://nodejs.org/api/test.html`，2026-12-29 取，页上版本 v26.15.1；本机 v26.7.0）。别的没有取到出处的地方标「推断」。

| 产品做法 | 本仓现状（批前） | 差距 | 修正 |
|---|---|---|---|
| 测试文件就是一个脚本，按退出码判：「If the child process finishes with an exit code of 0, the test is considered passing. Otherwise, the test is considered to be a failure. Test files must be executable by Node.js, but are not required to use the `node:test` module internally.」（「Test runner execution model」） | 跑批器没有自己的测试文件；`run.cjs` 一加载就跑 | 没有「按退出码判」的入口 | `run.test.cjs` 自己定退出码 0 / 1 / 2，守卫按退出码与末行判（§二-2） |
| 零配置发现：`node --test` 缺省跑 `**/*.test.{cjs,mjs,js}` 等模式（「Running tests from the command line」） | 目录下只有 `run.cjs`、`syntax-check.cjs` 与三份套件 | — | 文件名取 `run.test.cjs`，不改配置就能被 `node --test scripts/ui-verify/` 发现（推断：仓库里不用 `node --test` 当入口，守卫直接起它） |
| 输出格式不做成契约：「The exact output of these reporters is subject to change between versions of Node.js, and should not be relied on programmatically.」（「Test reporters」） | `run.cjs` 的 `== n/n passed ==` 是脚本与仪器在读的格式 | — | 自检沿同一格式、守卫只解析末行与行首标记（§二-2） |
| 「If any tests fail, the process exit code is set to `1`.」 | 同 | — | 不动 |

## 六、门与审查链

读数从控制目录 `/tmp/lt-n41-ctrl/` 的读数件机械取。提交链 `ec96551e`（规格）→ `0846d048`（T0 + T1 + 修复回合 T2，含规格随动）→ 收口一笔（纯文档）。产品代码差异 0 行。全量门没跑（`docs/testing.md` §3.7 的触发行都不成立，推送前欠一次）。

### 6.1 自检与 T0 行为不变

- 自检（最终工作树）：三遍各 42 / 42（进程内 36 条 + 黑盒 6 条）、0.67–0.68 秒、输出逐字相同；经管道 43 行、末行完整。
- T0 行为不变的黑盒读数（`bequiv/t2.*`）：基线 `run.cjs`（`8fbcfec4`）与改后的各放一棵影子树，15 个命令行（B1–B6 + E1–E9）同一个临时根路径，退出码与两路输出逐字相同 15、不同 0；比对器自检有牙（对照树落一处变异时恰 B3 不同：相同 14、不同 1）。第一遍读数（`bequiv/t0.*`：相同 6）是仪器错——两棵树用了不同的根路径、而读数里嵌着路径，留档不计；订正后的中间读数 `bequiv/t0b.*` 相同 15。
- `main` 里五个纯函数的调用点在起浏览器之后才走到，自检看不见接线——由源码钉 `ui_verify_runner_wires_the_pure_functions` 钉着（§6.3）。

### 6.2 分级门与全量门

分级门三段在最终工作树上 rc=0（05:30:21–05:32:16）：`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test -p lingtai-server --all-targets`——58 个目标 783 passed / 0 failed / 0 ignored（上一批 781，多出的 2 条是两枚新守卫），7 枚旧钉与 2 枚新守卫逐枚 `ok`。

### 6.3 变异核验

**自检的变异批**（影子目录、不起浏览器；每趟至多 0.84 秒）：32 条逐条符合预登记（基线符合）。预登记 `prereg-sm.json`（04:47:49，T0 派单之前）+ 补充件 1（05:10:37，写于任何实跑之前：A30 改名；SA2 / SA23 / SA30 的预期订正——Ruling R-41-11）+ 补充件 2（05:12:11，**posthoc**，写于第一遍实跑之后：SA30 的预期订正）。

| 遍 | 树 | 符合 / 不符 | 说明 |
|---|---|---|---|
| `sm/t0/` | T0 + A30 订正 | 30 / 2 | SA27 的锚点缩进写错（4 个空格、实际 6 个——命中 0 处，仪器错；重写锚点后命中 1 处）；SA30 的红集只有 A7——补充件 1 只去掉了 B6、没去掉 B1 / B2（黑盒趟的子进程跑的是同一份变异过的 `run.cjs`，索引文件的位置写读双方共用、一起挪就都对得上）。留档不计 |
| `sm/t0b/` | 同上 | 32 / 0 | 中间读数 |
| `sm/t2/` | 最终工作树 | 32 / 0 | 正式读数 |

判决器自检：13 条合成读数 + 解析 2 条，没牙 0（接上补充件后的第一次自检报没牙 1——自检里 SA2 的合成读数还是订正前的两条，被自检自己抓出；对齐之后合成读数 12 → 13 条）。

**守卫的牙**（`sb/t2c/`；预登记 `prereg-g.json`，05:24:52，写于任何 SB / SC 实跑之前）：13 条逐条符合——替身 5 条（SB1–SB4 / SB6：打 `FAIL` 行退出 1、不打印退出 0、末行两个数不等且有 `FAIL` 行、断言名重复、末行之后还有输出）守卫红；PATH 里没有 node 时直接起测试二进制，守卫绿并打印跳过行（1 条，SB5）；不变异的对照 1 条（SC0）两枚守卫都绿；调用点逐处改回内联 6 条（SC1–SC6）新钉红、自检守卫仍绿。基线绿；替身与变异跑完两份原件逐字节还原。留档两遍：`sb/t2.aborted-write-missing/`（跑批器缺一个函数、在第一条替身落盘之前中止，工作树没被碰）与 `sb/t2b/`（13 条全符合、基线被判「不符」——判法多写了一个不可能成立的合取项：守卫经 `Command::output()` 把自检的输出收进管子，`42/42` 不外显到 cargo 的输出里；那一遍判决行里写的「输出里有 `42/42` passed」是判法写死的描述，读数件里没有这一行。留档不回改）。

### 6.4 浏览器级全套

真仓库根、先整跑刷索引（`run.cjs` 的指纹进了索引）：1407 / 1407（7 段，592.0 秒，05:32:35–05:42:27），与上一遍（批 N 四十级修复回合 T2 的树）逐条比相同 1407、不同 0；detail 不同 182 行，掩掉每次跑都会变的值（数字、ULID、JWT / code_challenge）之后全部相同 182（`cmp-ui-t2.out`、`ui-cmp-details-t2.out`）；比对器的注入自检（自己比自己 + 7 种扰动）全部符合预期。

### 6.5 审查链

任务审查（一环，opus）：0 Critical / 0 Important / 8 Minor，两个判词都是 APPROVE → 修复回合 T2a（M1–M6）+ T2b（批会话加的三处：末行钉、源码钉、第五处旧说法）；M7 / M8 记档。没有触发行、不派复审与整分支终审。审查的「对比业界成熟做法」一节取 Node 官方文档（`modules` / `test` / `fs` / `process` 四页）的一手出处。

### 6.6 裁定与订正

- Ruling R-41-1 … -13 在 §三。规格错两处（都是批会话的）：A30 的读数——单值的 `shipped` 在非 darwin 上同样被剔掉（Ruling R-41-9，实现者对码时抓到、没有改实现迁就规格）；「断言表的读数落笔前都核过」说宽了——干跑只盖了当时已存在的函数能算的那部分（Ruling R-41-10；规格提交 `ec96551e` 的说明里同句，提交说明不回改）。Ruling R-41-6 括号里的取法行不通（Ruling R-41-12）。规格 §一-6 的「四处」少数了一处（跨行写的旧注释，T1 的实现者报的；Ruling R-41-13）。
- 变异预期的订正两份补充件：一份写于实跑之前、一份 posthoc（§6.3）。第一遍变异批的两条不符都是批会话这边的仪器问题（锚点缩进、预期推得不彻底），不是实现的隐藏依赖。
- 流程上的偏离（如实记）：① 修复回合的两个实现者是并行派的（T2a 改 `run.test.cjs`、T2b 改守卫与文档，文件不相交）——偏离「不并行派实现者」的规矩，两份改动由同一枚守卫（起自检）合起来验；② 修复回合里批会话代改过两行（A30 的断言名与 `planForms` 的注释末句）。
- 读数都取在提交 `0846d048` 的那棵树上：浏览器级全套起跑时记的九个文件的指纹 == 提交里的字节；自检变异批、守卫的牙、黑盒等价读数器记的 `run.cjs` / `run.test.cjs` 的原件摘要与提交里的字节相同。

## 七、后续账

沿前几批规格 §七：做掉的条目在各批规格里已回标；仍开着的、与本批相关的记在这里。

1. **等仓库主人裁定的**：沿前几批规格 §七-1 的全部条目（未变），新增一条——要不要让 `scripts/test-all.sh` 把 `node` 当前置（缺了响亮红，而不是让跑批器自检静默跳过；Ruling R-41-2）。推送前欠一次全量（批 N 三十四级起欠的）。
2. **顺延**：批 N 三十八级规格 §七-3（变异仪器接筛子并收拢——下一次配浏览器级变异批的批次开工时做，用那一批的变异表验；Ruling R-41-3）、§七-4（长链场景按需再拆）、§七-9（`--last-failed`）、§七-10（隔离自检的边界与墙钟——不进任何门，没有反馈之前不排）；批 N 三十七级规格 §七-3 与 -4 / -5 / -6 / -7（记档不排）。
3. **记档不排的本批小项**：① `run.cjs` 里「打完末行紧接 `process.exit`」的写法没动（`process.exit(code);` 四处；三个套件文件自己不调 `process.exit`）——经管道捕获时理论上可能截断（Node 文档明说 `process.exit()` 不等标准输出写完；任务审查的 M6 同类，自检已改成只设 `process.exitCode`）；② `main` 里提示行条件与末尾的 `skipped` 是同一个谓词算两遍（M7）；③ 自检里手写的断言原语没有换成 `node:assert/strict`（M8）；④ 自检的墙钟约 0.7 秒，超过十秒再议；⑤ 留下的临时目录：变异批有红的趟各留一份在 `/tmp/lt-n41-ctrl/tmp/`（33 份，不删），实现者留下 4 个临时目录（系统临时目录 /var/folders/xs/npq7fkz914b36s_j9pv6kn5m0000gn/T/ 下的 `lingtai-ui-selftest-cpCMg2`、`lingtai-ui-selftest-46Fbpa`、`lingtai-ui-selftest-kIq8Pm`，与 `/tmp/` 下的 `lt-n41-eyeball.liaZ`——`rm -rf` 被权限拒、没有换写法，交仓库主人或系统清理）；⑥ 批 N 四十级规格 §七-4 的 ①②③ 照旧（USAGE 对齐不改、`--only` 零命中与用法错同为退出码 2、`list_pages_load_through_the_shared_helper` 的口径）。
4. **本批用法的三个坑**：① 再动 `run.cjs` 的调度 / 装载 / 索引路径，先跑 `node scripts/ui-verify/run.test.cjs`（毫秒到秒级）——断言名是契约，改了行为先改自检并配变异；② 新加的纯函数把调用点也钉进 `ui_verify_runner_wires_the_pure_functions` 那张表（自检只盖函数本身）；③ 给自检写变异的预期时，黑盒趟的子进程跑的是同一份变异过的 `run.cjs`——写读双方共用的约定（如索引文件的位置）在黑盒趟里一起挪、测不出来，要靠进程内的断言钉。

  〔2026-12-31 二轮清账回标：见台账 #408〕