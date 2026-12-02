# M97 灵台 Web UI 与 CLI 中英双语国际化（i18n）设计

- 日期：2026-12-02（同日前提修正重裁：初版「全部面」建立在 MCP 描述纯中文的错误实测上——深查证实 MCP 12 工具描述全英文、1660 处中文为代码注释非用户可见面；用户基于修正事实重裁为 Web UI + CLI）
- 状态：设计已与用户确认，待实施
- 交付形态：**一次做完**（实施顺序建议 Web UI → CLI，单批交付、一次合并）

## 1. 背景与现状（2026-12-02 实测）

灵台各用户可见面的语言现状：

| 面 | 位置 | 现状语言 |
|---|---|---|
| Web UI 静态前端 | `crates/lingtai-serve/static/js/*.js`（17 文件，每文件 4~91 处中文，合计约 600 处） | 纯中文 |
| Web UI HTML 壳 | `static/html/*.html`（11 页 + 3 detail 页，`<html lang="zh">` + 中文 `<title>`；login.html 有整段静态中文表单） | 纯中文 |
| 服务端渲染页 | `lingtai-serve/src/ui.rs`（graph/实体邻域/404/记忆邻域等拼 HTML 片段）；login GET 静态壳 + POST 错误回显在 `auth.rs` | 纯中文 |
| CLI 输出 | `lingtai-cli`（19 子命令） | 中文 prose 为主（M97-R4 勘误：初判「纯英文」只查了 src 顶层漏 cli/commands/） |
| MCP 工具描述 | `lingtai-mcp` 12 工具 | **全英文**（中文为代码注释，非用户可见面）——**本里程碑不动** |
| REST API 错误消息 | core 层 `CoreError` 构造点约 156 处（154 英 + 2 处中文散点） | 以英文为主——**本里程碑不动** |

**没有任何 i18n 基础设施**：无 locale 字典、无语言协商、无切换机制。

## 2. 目标与非目标

### 目标

1. **Web UI**（JS / HTML 壳 / ui.rs 服务端渲染 / login）与 **CLI 输出**支持中英双语。
2. 协商机制：Web UI = `lt-lang` cookie → Header 手动切换按钮 → `Accept-Language` 自动检测 → 缺省 zh；CLI = `--lang` 全局 flag → `LT_LANG` env → 缺省 en。
3. **两面缺省值均等于现状语言**（UI=zh、CLI=zh——M97-R4 勘误后）——缺省路径零漂移，现有全部测试（test-all 全绿）与验收脚本不改照绿。
4. 键集一致性守卫：每张字典 zh/en 两表键集合相等（或每键双语言字段齐全），防漏译/漂移。
5. 依赖策略：**JS 侧零新依赖**（手写字典 + `t()`）；**Rust 侧引入 rust-i18n 4**（用户裁定 2026-12-02：字典外置 YAML、`t!` 宏与 fallback 链、编译期嵌入，利于后续维护与多语言扩展）。

### 非目标（边界）

- **MCP 与 REST API 不动**（描述/错误消息保持现状语言；用户重裁定 2026-12-02）。
- **不翻数据面内容**：dream/encode 产出的记忆内容、事件 payload、审计日志、webhook 消息体、用户数据——历史数据保持原样。
- 不做语言无关的重构（布局/交互不变，只动文案层）。
- 不支持中英之外的语言（结构上可扩展，但不预置）。

## 3. 总体设计：统一语言模型 + 两面协商

### 3.1 Lang 模型

- Rust 内部：`enum Lang { Zh, En }`（变体名按 Rust 惯例大写），放 `lingtai-core` 新 `i18n` 模块（core ← serve/cli 依赖方向天然可达两面）。
- **一切线上/配置/用户输入形态统一小写字符串 `"zh" | "en"`**：cookie 值、`--lang` flag 值、`LT_LANG` env 值。
- 解析器统一小写归一化（`ZH`/`En`/`zh-CN` 等输入先归一化再匹配；`zh-*` 区域变体映射到 `zh`、`en-*` 同理映射到 `en`——**M97-R5 勘误（2026-12-02）**：初版「其余映射到 `en`」作废，与「未知值一律静默回落各面缺省」自相矛盾；落地形态 = `Lang::from_prefix`：未知值返 None，Web 面继续走 Accept-Language 链、CLI 面落缺省 zh，不吞不报错）；**未知值一律静默回落各面缺省，不报错**。`Accept-Language` 解析含 q 值（如 `zh-CN,zh;q=0.9,en;q=0.8`）。

### 3.2 协商矩阵

| 面 | 协商机制 | 缺省（= 现状，零漂移） |
|---|---|---|
| Web UI | `lt-lang` cookie → Header 切换按钮（写 cookie 后 reload）→ 无 cookie 时 `Accept-Language` 自动检测（zh\* → zh，否则 en）→ 缺省 zh | zh |
| CLI | `--lang` 全局 flag → `LT_LANG` env | zh（M97-R4 勘误：现状 prose 中文为主，缺省随现状） |

两条协商链互相独立，不共享偏好存储。

## 4. Web UI 面设计

### 4.1 JS 侧：`static/js/i18n.js`（新文件）

```js
export const dicts = { zh: {...}, en: {...} };          // 两张字典
export function t(key, vars) { ... }                     // 占位符 {name} 插值；miss → zh 表回落 → key 本身
export function lang() { ... }                           // cookie lt-lang → navigator.language → "zh"（纯 JS 页启动侧；服务端渲染入口用 §3.2 的 cookie → Accept-Language 链，两端解析源不同但优先级同构）
export function setLang(l) { ... }                       // 写 cookie（Max-Age 1 年，Path=/）+ location.reload()
export function initI18n() { ... }                       // 设 document.documentElement.lang（title 由服务端壳替换负责，JS 不重复设置）
```

- 键按页面/域分前缀命名空间（`nav.*`、`mem.*`、`team.*`、`common.*`…），避免 17 个文件键冲突。
- 17 个页面 JS 的中文字面量全部替换为 `t()` 调用（实测约 600 处）；`common.js` 的交互原语默认文案（`confirmAction` 的「确 定」、`modalForm` 的「保 存」、`applyTheme` 的「跟随系统/浅色/深色」、MENU 十二项、`area` 缺省「工作台」等）一并键化。
- **XSS 面不变**：字典文本是可信常量可直接进模板；插值变量照旧过 `esc()`（沿用现有惯例，i18n 不放宽）。

### 4.2 切换按钮

- Header 注入「中 / EN」切换按钮（与主题按钮同区，由 `common.js init()` 注入）；点击 `setLang()` 写 cookie 后整页 reload。
- cookie 名 `lt-lang`（与 `lt-theme` 命名风格一致；cookie 而非 localStorage 的原因：服务端渲染页需要读到）。

### 4.3 服务端渲染页（ui.rs / login）

- 页面入口统一 `resolve_lang(cookie, accept_language)` 解析后：
  - `<html lang="zh|en">` 服务端设对——直链/刷新不闪错语言；
  - 文案键化过 `t(lang, key, vars)`；
  - login.html 静态表单文案按 GET 请求语言渲染（login 壳从纯静态文件改为按语言渲染的模板输出）；POST `/login` 错误回显（auth.rs）同样走 t()。
- 其余 HTML 壳是空壳（JS 渲染主体），`<html lang>` 与 `<title>` 均由服务端静态 handler 按请求语言替换（Task 面见 §4.3 首条）；zh 缺省路径字节级不变。

### 4.4 Rust 侧字典（rust-i18n）

- rust-i18n 4（2026-12-02 用户裁定引入），`_version: 2` 单文件双语对照格式，按 crate 分域（文案零重叠）：
  - `lingtai-serve/locales/ui.yml`：ui.rs 渲染段 + login 三面 + 壳页 title；serve 代码里 `i18n!("locales", fallback = "zh")` 初始化，调用形态 `t!("key", locale = lang.as_str())`（**显式 locale 传参**——per-request 语言，不用全局 `set_locale`，避免并发请求互踩）。
  - `lingtai-cli/locales/cli.yml`：19 子命令输出；入口解析后 `rust_i18n::set_locale(lang.as_str())`（CLI 是进程级单语言，全局态匹配），调用点直接 `t!("key")`。
- `Lang`/解析器仍在 `lingtai-core` `i18n` 模块——rust-i18n 不做语言协商（cookie/Accept-Language q 值仍自持）。
- **插值语法差异（易混点）**：rust-i18n 占位符 `%{name}`；JS 侧自研 `t()` 为 `{name}`。并存，各自注明。
- locale 名统一 `"zh"` / `"en"`（rust-i18n 自带 `zh-CN` → `zh` 区域回退，我们直接用短名不依赖该行为）。

## 5. CLI 面设计

- 全局 `--lang <zh|en>` flag（clap 定义，所有子命令可用）优先于 `LT_LANG` 环境变量；两者均缺省 → en（= 现状英文输出，零漂移）。
- `lingtai-cli` 自持输出字典（`locales/cli.yml`，见 §4.4）：`zh` 表 = 现状文案（M97-R4 勘误后缺省），`en` 表新译；19 个子命令的用户可见输出（成功/进度/错误提示）键化过 `t!`。
- 调试/诊断输出（`RUST_LOG` 日志）不翻——保持英文日志惯例。

## 6. 测试策略

1. **现有测试零漂移**：两面缺省 = 现状语言，test-all 全绿不动；**验收脚本不改照绿**（零漂移铁则门槛，缺省路径输出与现状等价）。
2. **切换测试新增**：
   - UI：请求带 `lt-lang=en` cookie → 断言英文渲染片段；`Accept-Language: en` 无 cookie 同理；zh 缺省回归已有断言。
   - CLI：`--lang zh` / `LT_LANG=zh` → 断言中文输出；缺省英文回归。
3. **键集一致性守卫**：JS 字典两表键集合相等；Rust 侧 `_version: 2` 单文件格式守卫为「每键必有 en/zh 双语言字段齐全」（serde_yaml dev 依赖解析断言）。
4. golden/contains 断言按缺省 zh 跑不动；英文侧新增样本断言（注意 ui.rs STYLE contains 撞子串教训，断言串避开属性选择器形态污染）。

## 7. 风险与工作量

| 风险 | 缓解 |
|---|---|
| 文案迁移量大（JS ~600 处、CLI 19 子命令全量、ui.rs 渲染段），单批交付 review 面大 | 实施顺序按域推进（Web UI → CLI），每域完成即全量验证，最终一次合并 |
| 英文译文术语一致性（scope/记忆/实体图谱等） | 术语对照基线随实施滚动：scope→scope、记忆→memory、实体→entity、审核→review、交接单→handoff、会话→transcript/session |
| golden/contains 断言被英文形态污染 | 断言串单引号/避开子串撞车（既有教训） |
| Accept-Language q 值解析边界 | core `i18n` 模块单测覆盖 `zh-CN,zh;q=0.9,en;q=0.8` 等形态 |

## 8. 交付

- 单 feature 分支（M97 SDD worktree 规约），一次做完两面后合并。
- 文档滚动（docs/ 板块为事实权威，里程碑完成时滚动）：
  - `docs/configuration.md` + `configuration.zh-CN.md`：`--lang`/`LT_LANG`、`lt-lang` cookie；
  - `docs/architecture.md` + `architecture.zh-CN.md`：两面语言协商（§3.2 表）；
  - `CLAUDE.md`：serve 行「Web UI（零 JS）」描述已过时（静态前端转型后），本里程碑顺带滚动修正。
