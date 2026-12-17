# 批 M：导出为压缩包（OKF 树形）——export-zip-okf-tree

> 状态：2026-12-17 收口并**合入本地 main**（合并提交 `74707218`，未推送；合入记档见 §五末段）。基线 = main `ea2b7b40`，分支 `export-zip-okf-tree`（尖端 `05114c3c`，收口记档在其上），工作树 `/private/tmp/lt-export-zip-wt`，缓存 `/private/tmp/lt-export-zip-target`。执行轨迹与门见 §五。
> 来源：用户 2026-12-17 第 2 条需求「导出文件支持作为一个压缩包，按 OKF 的树形结构放」。姊妹批：批 N（WebUI 置顶开关，见批 L 规格「留给后续的账」，未开工）。

## 一、事实（开工前核实；行号对 `ea2b7b40`）

1. **OKF 是仓内既有叫法**：md 导出面的目录树口径——scope→目录（`personal:<u>` → `personal/<u>/memories/<id>.md`、`team:<x>` → `team/<x>/memories/<id>.md`）+ 根 `INDEX.md`（一行一条）+ opt-in 的 `transcripts/<owner>/<id>.md`。渲染单点 `crates/lingtai-store/src/export.rs` 的 `write_memory_tree`（334 行文件；`memory_md` / `transcript_md` / `scope_dir` / `transcript_owner_dir` 都是纯函数）。integrations.md §7「OKF tree」条目即此口径；`lingtai pull`（曾拉同一棵树）已随奥卡姆批 H 退役。
2. **三个导出消费面的现状**：
   - CLI `lingtai memory export`（`crates/lingtai-cli/src/cli/commands/memories/export.rs`）：写目录树到 `--out`（sqlite 直读；`--owner` 走 per-user 投影）。
   - REST `GET /api/export`（`crates/lingtai-server/src/api/export.rs`，136 行，路由注册 `api/mod.rs:282`）：**单文件平铺 Markdown**（内存拼装：头 + `### id · title` + frontmatter），`scope` 逗号多值过滤、`with_transcripts` 真值形、`max_chars`；超管门（`user_management_denied`）。仅超管（无鉴权 = 信任态开放）。
   - REST `GET /api/users/{u}/export`（`crates/lingtai-server/src/api/users.rs`，`users_export`，`UserExportQuery.format`）：`jsonl`（缺省）/`md` 两形态，未知值 400（`export_format` 白名单）；md 面 = 头 + 逐 `memory_md` + 逐 `transcript_md`（`max_chars = 0` 不截断）；`export_user_data` 投影（`personal:<u>` 全 status + `owner=u` transcripts，他人零混入）。
3. **前端导出页**：`crates/lingtai-server/static/js/export.js`（表单 id `export-form`；提交 = `apiRaw("/api/export?…")` → blob → 合成 `<a download>`）+ `static/html/export.html`（壳页）。i18n 键在 `static/js/i18n.js` 的 zh/en 两张表（键每行一个，`exp.*` 前缀；守卫 = `crates/lingtai-server/tests/static_ui.rs` 的 `i18n_dict_keys` 三件：zh/en 键集一致、无重复、双向覆盖）。
4. **ui-verify**：`scripts/ui-verify/suite-pages.cjs` 已覆盖导出页（222–230 行：`/app/export`、`#export-form`、`with_transcripts` 勾选行为断言）；套件经 `run.cjs --suite pages` 注册。
5. **依赖**：workspace 无 `zip` / `tar`；`flate2` 仅传递依赖（Cargo.lock 1029 行，无 crate 直依赖）。zip 解析走 rsproxy 镜像（`cargo search` 被源替换挡住，`cargo add` 可用）。
6. **既有测试锚**：`crates/lingtai-server/tests/export.rs`（超管门 401/403、平铺 md、`with_transcripts`、scope 过滤、Content-Disposition；`req()` 助手 + `authed_test_app`）；users 导出测试在 `crates/lingtai-server/tests/user_export_purge.rs`。

## 二、设计

**渲染单点不动摇**：树形布局只此一份——`lingtai-store::export` 新增两个纯函数，磁盘写与 zip 装配都消费它们；`memory_md` / `transcript_md` 原样复用。

1. `lingtai-store::export` 新增：
   - `pub type TreeEntry = (String, String)`（相对路径，`/` 分隔；文件全文）。
   - `pub fn memory_tree_entries(mems: &[Memory]) -> Vec<TreeEntry>`：逐行 `scope_dir` 映射（不可映射 warn 跳过，与 `write_memory_tree` 同口径同文案）→ `<rel>/memories/<id>.md`；最后追加 `INDEX.md`（行序 = 入参行序 = list 面的 modified 降序；空集 = 空文件）。
   - `pub fn transcript_entries(rows: &[TranscriptRecord], max_chars: usize) -> Vec<TreeEntry>`：`transcripts/<owner>/<id>.md`；owner 防御同 `transcript_owner_dir`（跳过并 warn）。
   - `write_memory_tree` 改为消费 `memory_tree_entries`（磁盘行为与报错文案逐字节不变：每条写仍带 `create/write {path}` 的 context）。
   - `pub fn zip_tree(entries: &[TreeEntry], root: &str) -> Result<Vec<u8>>`：zip 装配（`zip` crate，`default-features = false` + `features = ["deflate"]`，依赖加在 `lingtai-store`）；顶层目录 `root/` 单层包裹（GitHub 式——解包不成一片散文件）；目录条目显式建（解包器友好）；`root` 防御：空、含 `/` `\`、`.` 开头 → `bail!`。
2. `GET /api/export` 新增 `archive` 参数：
   - 缺省（键缺席）→ 现行为**逐字节不变**（平铺 md）；
   - `archive=zip` → 响应体 = `zip_tree(memory_tree_entries(&mems) + transcript_entries(&transcripts, max_chars), root = "lingtai-export-<YYYYmmdd-HHMMSS>")`；`Content-Type: application/zip`、`attachment; filename="lingtai-export-<ts>.zip"`；
   - 显式空串 / 纯空白 / 非白名单值 → 400（users 面 `export_format` 同款惯例：「拼错立即可见」），文案 `parameter \`archive\` accepts \`zip\`; got …`；
   - `scope` / `with_transcripts` / `max_chars` 与 zip 组合照常生效（scope 只滤记忆、底账不过滤——与平铺面同语义）。
3. `GET /api/users/{u}/export` 的 `format` 白名单加 `zip`：
   - zip 面 = 同 md 面的取数与截断口径（`max_chars = 0`），布局 = `personal/<u>/memories/*.md` + `INDEX.md` + `transcripts/<u>/*.md`，顶层目录 `lingtai-export-<safe>`（与其余形态的文件名 stem 一致、无时间戳）；文件名 `lingtai-export-<safe>.zip`；
   - 未知值 400 文案更新为 `accepts \`jsonl\`, \`md\`, or \`zip\``；jsonl / md 逐字节不变。
4. 前端导出页：`#export-form` 内加格式单选（`name="archive"`：平铺 Markdown〔缺省〕/ ZIP 压缩包（OKF 树形））；勾 zip 时 query 追加 `archive=zip`；下载文件名照旧从 Content-Disposition 取。i18n 双语新键（`exp.fmt` / `exp.fmt.md` / `exp.fmt.zip` / `exp.fmt.md.hint` / `exp.fmt.zip.hint`）+ `exp.intro` 文案随两形态修订（zh / en 同步）；键每行一个（守卫的行解析约定）。
5. ui-verify `suite-pages.cjs`：导出页段加一条 zip 断言——选 zip 提交，`page.waitForResponse` 拦 `/api/export` 响应，断言 `content-type: application/zip` 且 body 前 4 字节 `PK\x03\x04`（不用 download 事件，blob 合成点击在无头下不稳）。

**不做的（YAGNI）**：CLI `--zip`（目录树已可用，压缩是一条系统命令的事）；流式 zip（库级导出内存拼装已是现口径，量级可接受）；加密 / 分卷；改平铺面的缺省形态；JSONL 面的树形化。

## 三、边界

- 空库 / 全被 scope 过滤：zip 只含顶层目录 + 空 `INDEX.md`（与空目录树一致）。
- `max_chars` 只作用 transcripts；scope 只作用 memories——两语义与平铺面逐字一致。
- 顶层 `root` 内不含 `/`：时间戳形态固定 `%Y%m%d-%H%M%S`，天然单段。
- 无迁移（零 schema 变化）、无新路由（两处都是参数扩展——api.md 条目数不变）、无 LLM 行为门（纯 UI/下载面）。

## 四、验收与门

- 全量门 `scripts/test-all.sh`（`--all-targets` 口径全绿；测试环境惯例：私有库、`CARGO_TARGET_DIR=/private/tmp/lt-export-zip-target`）。
- 浏览器级 `scripts/ui-verify.sh --build`（`static/` 变了必跑；套件数随新增断言变化，读数落 docs/testing.md §4.3）。
- docs 两语随动：api.md / api.zh-CN.md 的两处导出条目、integrations.md §7 OKF 条目（+zh）、testing.md §4.3 读数（+zh）。
- 停在合并确认点；不推送。

## 五、执行轨迹与门（收口记档；账本 `/Users/hjx/workspace/lingtai/.superpowers/sdd/2026-12-17-export-zip-okf-tree/progress.md` 不入库）

**执行轨迹**（2026-12-17）

- 四个任务逐个「实现者 + 审查（规格合规 / 质量双裁决）」：T1 store 树渲染单点 + zip 装配 `fa1c8d94`（审查 Approved）→ T2 `GET /api/export?archive=zip` `a5cb3282`（审查 Approved；平铺段与基线 cmp 逐字节相同）→ T3 per-user `format=zip` `171226fe`（审查 Approved；jsonl / md 分支锚切段字节级 cmp 零漂移）→ T4 前端形态单选 + i18n + ui-verify 断言 + docs 两语 `4003a740`（审查 With fixes）→ 修复轮 1 `62969467`（小范围复审通过）。
- 修复轮 1 的内容：en `exp.fmt.zip.hint` 值里的裸 `<user>`/`<team>` 会被 innerHTML 吞成未知元素（`t()` 不转义——简报文本自带的缺陷，审查者抓到），改 HTML 实体单层转义；随轮润色 en `exp.intro` 的双括号相邻。主控字节级核验 8 项全过。
- 裁定：接受 zip 9.9.0（`deflate` 聚合 feature 连带 zopfli / nix 等 +7 包——验证工作、MSRV 1.89 ≤ 1.91，不回退 zip@2）；T3 实现者顺手把测试 doc 两处过时「422」真值修复为 400（审查准许：行为确为 400、边界精准——保留的 8 处 422 全是 purge body 面）。

**门**

- 全量门（分支尖端）：ALL PASS，**2439 通过 / 0 失败 / 0 忽略，99 个测试目标**，369 秒；共享测试库（test-all 内建 DSN 缺省 @15436 双库矩阵，守卫锁按库互斥），LDAP 真跑。本批零 schema / SQL 变化，未备私有库——等价口径：库级守卫互斥 + 排队检查无并行全量。
- 验收 `scripts/accept-m3.sh` 不跑：本批零存储契约 / 后端面变化（计划门清单未含；合并点如需再补跑）。
- 浏览器级 `scripts/ui-verify.sh --build --bin <缓存>/debug/lingtai`：首跑 601/603——新 zip 断言里「网络层 body 捕获」在 blob 下载路径不可靠（content-type 过而魔数读出空）；仪器修正 `51a68cca` 改读 Playwright download 事件落盘文件（并补附件名断言），dev-pages 复跑 91/91；最终复跑 **605/605**（两种交付形态 × 三套件；pages 套件含三条 zip 下载断言：content-type、附件名、落盘文件 PK 魔数）。
- 变异核验不适用：纯参数扩展 + 纯函数，store 四个新测试已锁行为（root 防御 / 布局 / 逐字节全文 / zip 回读）。

**尖端与合并确认点**

分支 `export-zip-okf-tree`，尖端 `51a68cca`，收口记档 `05114c3c` 在其上。

**合入记档**（2026-12-17）：用户令「合并」。合并提交 `74707218`（父 = main `ea2b7b40` 与分支尖端 `05114c3c`；合并树与分支尖端逐字节相同，读数取自在合并树上重跑的全量门——共享测试库 v31，守卫锁按库互斥）：全量门 **2439 通过 / 0 失败 / 0 忽略，99 个测试目标**，491 秒；验收 accept-m3 ALL PASS（PG 段用共享主库，独立 accept 库自建自清）；浏览器级不重跑（合并树与分支尖端逐字节相同——三套件 605/605 已在此树取过）。合并点收口提交（本段所在的提交）：milestones 两语本批行落点补合并号、testing §3.1 两语校准到合并点、specs 索引与规格状态行。未推送。
