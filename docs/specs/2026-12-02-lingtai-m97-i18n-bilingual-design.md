# M97 灵台中英双语国际化（i18n）设计

- 日期：2026-12-02
- 状态：已与用户确认设计（brainstorming 三问三节确认），待实施
- 交付形态：**一次做完**（spec 按域分章，实施顺序仍建议按 Web UI → MCP → API/CLI 推进，但单批交付、一次合并）

## 1. 背景与现状

灵台各用户可见面的语言现状（2026-12-02 实测）：

| 面 | 位置 | 现状语言 |
|---|---|---|
| Web UI 静态前端 | `crates/lingtai-serve/static/js/*.js`（17 文件，每文件 4~91 处中文） | 纯中文 |
| Web UI HTML 壳 | `static/html/*.html`（11 页 + 3 detail 页，`<html lang="zh">` + 中文 `<title>`；login.html 有整段静态中文表单） | 纯中文 |
| 服务端渲染页 | `lingtai-serve/src/ui.rs`（graph/实体邻域/404/记忆邻域等拼 HTML 片段）、`login.rs`（POST 错误回显） | 纯中文 |
| REST API 错误消息 | `api.rs` 等 | 纯英文 |
| MCP 工具描述 | `lingtai-mcp`（direct.rs/lib.rs/rest.rs 合计约 1660 处中文） | 纯中文 |
| CLI 输出 | `lingtai-cli` | 纯英文 |

**没有任何 i18n 基础设施**：无 locale 字典、无语言协商、无切换机制。用户要求中英双语覆盖**全部面**。

## 2. 目标与非目标

### 目标

1. 四个面（Web UI / MCP / API / CLI）全部支持中英双语。
2. 每面有明确的语言协商机制（见 §3 协商矩阵）。
3. **四面缺省值均等于现状语言**——缺省路径零漂移，现有全部测试（test-all 1929 绿）不惊扰。
4. 键集一致性守卫：每张字典 zh/en 两表键集合相等，防漏译/漂移。
5. 零新依赖：不引入 rust-i18n/fluent/i18next，手写 `t()`。

### 非目标（边界）

- **不翻数据面内容**：dream/encode 产出的记忆内容、事件 payload、审计日志、webhook 消息体、用户数据——历史数据保持原样。
- 不做语言无关的重构（布局/交互不变，只动文案层）。
- 不支持中英之外的语言（结构上可扩展，但不预置）。

## 3. 总体设计：统一语言模型 + 四面协商矩阵

### 3.1 Lang 模型

- Rust 内部：`enum Lang { Zh, En }`（变体名按 Rust 惯例大写）。
- **一切线上/配置/用户输入形态统一小写字符串 `"zh" | "en"`**：cookie 值、`[mcp] lang` 配置值、`--lang` flag 值、`LT_LANG` env 值。
- 解析器统一小写归一化（`ZH`/`En`/`zh-CN` 等输入先归一化再匹配；`zh-*` 区域变体映射到 `zh`，其余映射到 `en`）；**未知值一律静默回落各面缺省，不报错**。

### 3.2 协商矩阵

| 面 | 协商机制 | 缺省（= 现状，零漂移） |
|---|---|---|
| Web UI | `lt-lang` cookie → Header 手动切换按钮 → 无 cookie 时 `Accept-Language` 自动检测（zh\* → zh，否则 en）→ 缺省 zh | zh |
| REST API | 请求头 `Accept-Language`（q 值解析；zh\* → zh） | en |
| MCP | `lingtai.toml` `[mcp] lang`（启动时选一；协议无语言协商字段） | "zh" |
| CLI | `--lang` 全局 flag → `LT_LANG` env | en |

四条协商链互相独立，不共享偏好存储。

## 4. Web UI 面设计

### 4.1 JS 侧：`static/js/i18n.js`（新文件）

```js
export const dicts = { zh: {...}, en: {...} };          // 两张字典
export function t(key, vars) { ... }                     // 占位符 {name} 插值；miss → zh 表回落 → key 本身
export function lang() { ... }                           // cookie lt-lang → navigator.language → "zh"（纯 JS 页启动侧；服务端渲染入口用 §3.2 的 cookie → Accept-Language 链，两端解析源不同但优先级同构）
export function setLang(l) { ... }                       // 写 cookie（Max-Age 1 年）+ location.reload()
export function initI18n() { ... }                       // 设 document.documentElement.lang、document.title
```

- 键按页面/域分前缀命名空间（`nav.*`、`mem.*`、`team.*`、`common.*`…），避免 17 个文件键冲突。
- 17 个页面 JS 的中文字面量全部替换为 `t()` 调用（实测约 600 处）；`common.js` 的交互原语默认文案（`confirmAction` 的「确 定」、`modalForm` 的「保 存」、主题按钮「跟随系统/浅色/深色」等）一并参数化。
- **XSS 面不变**：字典文本是可信常量可直接进模板；插值变量照旧过 `esc()`（沿用现有惯例，i18n 不放宽）。

### 4.2 切换按钮

- Header 注入「中 / EN」切换按钮（与主题按钮同区，由 `common.js init()` 注入）；点击 `setLang()` 写 cookie 后整页 reload。
- cookie 名 `lt-lang`（与 `lt-theme` 命名风格一致；cookie 而非 localStorage 的原因：服务端渲染页需要读到）。

### 4.3 服务端渲染页（ui.rs / login.rs）

- 页面入口统一 `resolve_lang(cookie)` 解析后：
  - `<html lang="zh|en">` 服务端设对——直链/刷新不闪错语言；
  - 文案键化过 `t(lang, key, vars)`；
  - `login.html` 静态表单文案 GET 时按 lang 渲染；POST 错误回显（login.rs）同样走 t()。
- 其余 HTML 壳是空壳（JS 渲染主体），壳内静态 `<title>` 保留中文作为 noscript fallback，JS `initI18n()` 启动即覆盖。

## 5. Rust 服务面设计

### 5.1 字典组织（分域，不共享表）

- `Lang` enum + 统一解析函数（cookie/Accept-Language/配置归一解析，含 q 值）放 `lingtai-core` 新 `i18n` 模块（依赖方向：core ← mcp ← serve/cli，天然可达三面）。
- 字典本体各 crate 自持——四域文案零重叠，单源无收益：
  - `lingtai-serve`：`i18n` 模块，UI 渲染字典 + API 错误字典。**API 错误现状英文消息整体迁入 `en` 表**（缺省即现状文案，语义零漂移），`zh` 表新译。
  - `lingtai-mcp`：工具描述字典。**`zh` 表 = 现有中文文案**（缺省零漂移），`en` 表新译，启动时按 `[mcp] lang`（缺省 `"zh"`）选表注册。
  - `lingtai-cli`：输出字典。`en` 表 = 现状文案（缺省），`zh` 新译。

### 5.2 API 错误改造

- 错误消息从构造点收敛到汇聚层（`error_response` / ApiError 构造层）统一查表：消息键化，`t(lang, key, vars)` 支持插值，避免几百处散改。
- `Accept-Language` 缺省/无法解析 → en → 返回体与现状字节级等价。

### 5.3 MCP 与 CLI

- MCP：`[mcp] lang = "zh" | "en"`（缺省 `"zh"`），启动选表注册工具描述；运行期不切换。
  - **冻结契约约束**：`config.example.toml` 零生效键（`example_config_effective_keys_frozen` 测试锁定）——`[mcp] lang` 在 example 中只能以注释形态出现，键的权威记载在 `docs/configuration.md`。
- CLI：全局 `--lang` flag 优先于 `LT_LANG` env；缺省 en 输出与现状一致。

## 6. 测试策略

1. **现有测试零漂移**：四面缺省 = 现状语言，test-all 全绿不动；**验收脚本不改照绿**（零漂移铁则门槛，缺省路径输出与现状等价）。
2. `config.example.toml` 冻结测试（`example_config_effective_keys_frozen`）不动——`[mcp] lang` 不进 example 生效键。
2. **各面切换测试新增**：
   - UI：请求带 `lt-lang=en` cookie → 断言英文渲染片段；`Accept-Language: en` 无 cookie 同理；`zh` 缺省回归已有断言。
   - API：`Accept-Language: zh` → 断言中文错误消息；缺省英文断言与现状一致。
   - MCP：`[mcp] lang = "en"` 启动 → 断言英文工具描述；缺省中文描述回归。
   - CLI：`--lang zh` / `LT_LANG=zh` → 断言中文输出；缺省英文回归。
3. **键集一致性守卫**：Rust 侧测试断言每张字典 zh/en 两表键集合相等；JS 字典沿用「Rust 测试读 `i18n.js` 文本解析键集」的静态前端既有断言惯例。
4. golden/contains 断言按缺省 zh 跑不动；英文侧新增样本断言（注意 ui.rs STYLE contains 撞子串教训，断言串一律避开属性选择器形态污染）。

## 7. 风险与工作量

| 风险 | 缓解 |
|---|---|
| 文案迁移量大（JS ~600 处、MCP ~1660 处、API 错误数百处、CLI 全量），单批交付 review 面大 | 实施顺序按域推进（Web UI → MCP → API/CLI），每域完成即全量验证，最终一次合并 |
| 英文译文质量（术语一致性：scope/记忆/实体图谱等） | spec 附术语对照基线：scope→scope、记忆→memory、实体→entity、审计→audit 等专有名词表随实施滚动 |
| golden/contains 断言被英文形态污染 | 断言串单引号/避开子串撞车（既有教训） |
| Accept-Language q 值解析边界 | 共享解析函数 + 单测覆盖 `zh-CN,zh;q=0.9,en;q=0.8` 等形态 |

## 8. 交付

- 单 feature 分支（M97 SDD worktree 规约），一次做完四面后合并。
- 文档滚动（docs/ 板块为事实权威，里程碑完成时滚动）：
  - `docs/configuration.md` + `configuration.zh-CN.md`：`[mcp] lang`、`--lang`/`LT_LANG`、`lt-lang` cookie；
  - `docs/api.md` + `api.zh-CN.md`：REST 错误消息 `Accept-Language` 协商行为；
  - `docs/architecture.md` + `architecture.zh-CN.md`：四面语言协商矩阵（§3.2 表）；
  - `CLAUDE.md`：serve 行「Web UI（零 JS）」描述已过时（静态前端转型后），本里程碑顺带滚动修正。
