# M97 灵台 Web UI 与 CLI 中英双语 i18n 实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Web UI（17 个 JS + 14 个 HTML 壳 + ui.rs/auth.rs 服务端渲染）与 CLI 输出支持中英双语，缺省语言等于现状（UI=zh、CLI=zh——M97-R4 勘误：CLI 现状 prose 中文为主）零漂移。

**Architecture:** `lingtai-core` 新 `i18n` 模块提供 `Lang` 归一解析（cookie/Accept-Language q 值，rust-i18n 不管协商）；Rust 侧字典走 rust-i18n 4（serve/cli 各自 `locales/*.yml` 双语对照、编译期嵌入，serve 显式 locale 传参、CLI 全局 set_locale）；JS 侧手写 `static/js/i18n.js` 字典 + `t()`（符号键，miss 回落 zh）；壳页/登录页在静态 handler 读文件后按语言替换。

**Tech Stack:** Rust（axum HeaderMap 手动解析、clap 全局 flag）、原生 ES module JS、既有 `static_ui.rs` 文本断言测试惯例。

**Spec:** `docs/archive/specs/2026-12-02-lingtai-m97-i18n-bilingual-design.md`

## Global Constraints

- 缺省零漂移：UI 无 cookie/头 → zh（= 现状）；CLI 无 --lang/LT_LANG → zh（M97-R4 勘误：现状 prose 中文为主，原「en」判错）。全部既有测试与验收脚本不改照绿。
- 一切线上形态小写 `"zh" | "en"`；未知值静默回落缺省不报错。
- 每张字典 zh/en 两表键集合必须相等（键集守卫测试锁定）。
- 依赖策略（2026-12-02 用户裁定）：JS 侧零新依赖；Rust 侧引入 **rust-i18n 4**（serve/cli 各 `rust-i18n = "4"`，字典 `locales/*.yml` `_version: 2` 双语对照、编译期嵌入）。仍不引入 cookie 提取 crate——cookie 从 `HeaderMap` 手动读。rust-i18n 占位符是 `%{name}`（与 JS 侧 `{name}` 不同，勿混）。
- MCP 与 REST API 错误消息**不动**（spec §2 非目标）；数据面内容不翻。
- XSS 面不放宽：字典文本是可信常量；`t()` 的 vars 插值一律过 `esc()`（JS）。
- JS/Rust 源码注释保持中文（仓库语言惯例），键化只针对字符串字面量。
- 术语表（en 译名统一）：scope→scope、记忆→memory、会话→transcript、审核队列→review queue、交接单→handoff、团队·项目→Teams & Projects、统计→Stats、搜索→Search、用户→Users、情景/语义/程序性/反馈→episodic/semantic/procedural/feedback、待审→pending、激活→active、归档→archived、冲突→conflict、过期→expired、灵台→LingTai。
- 每任务完成即 `cargo fmt` + 相关测试绿后 commit（中文提交信息）。

---

### Task 1: `lingtai-core` i18n 模块（Lang + 归一解析 + 插值）

**Files:**
- Create: `crates/lingtai-core/src/i18n.rs`
- Modify: `crates/lingtai-core/src/lib.rs:17`（模块声明区加一行）

**Interfaces:**
- Consumes: 无（纯标准库）
- Produces（后续任务依赖的精确签名）:
  - `pub enum Lang { Zh, En }`
  - `impl Lang { pub fn as_str(self) -> &'static str; pub fn from_norm(s: &str) -> Option<Lang> }`
  - `pub fn parse_pref(s: &str, fallback: Lang) -> Lang`
  - `pub fn negotiate(accept: &str, fallback: Lang) -> Lang`
  - `pub fn resolve_web_lang(cookie_val: Option<&str>, accept: Option<&str>) -> Lang`（缺省 Zh）
  - （插值不在此层——Rust 侧由 rust-i18n `t!` 的 `%{name}` 承担，JS 侧由 i18n.js `t()` 的 `{name}` 承担）

- [ ] **Step 1: 写失败测试**（i18n.rs 底部 `#[cfg(test)] mod tests`）

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pref_normalization() {
        assert_eq!(parse_pref("zh", Lang::En), Lang::Zh);
        assert_eq!(parse_pref("ZH", Lang::En), Lang::Zh);
        assert_eq!(parse_pref("zh-CN", Lang::En), Lang::Zh);
        assert_eq!(parse_pref("en-US", Lang::Zh), Lang::En);
        assert_eq!(parse_pref("fr", Lang::Zh), Lang::Zh); // 未知回落
        assert_eq!(parse_pref("", Lang::En), Lang::En);
    }

    #[test]
    fn negotiate_q_values() {
        assert_eq!(negotiate("zh-CN,zh;q=0.9,en;q=0.8", Lang::En), Lang::Zh);
        assert_eq!(negotiate("en;q=0.9,zh;q=0.8", Lang::En), Lang::En);
        assert_eq!(negotiate("zh", Lang::En), Lang::Zh);
        assert_eq!(negotiate("en;q=0.9,zh", Lang::En), Lang::Zh); // RFC 7231：裸条目 q=1.0 > 0.9（M97-R2 修正原 En 笔误）
        assert_eq!(negotiate("", Lang::En), Lang::En);
    }

    #[test]
    fn web_chain() {
        assert_eq!(resolve_web_lang(Some("en"), Some("zh")), Lang::En); // cookie 优先
        assert_eq!(resolve_web_lang(None, Some("en;q=0.9,zh")), Lang::Zh); // RFC 7231：裸 zh q=1.0 胜（M97-R2 笔误修正）
        assert_eq!(resolve_web_lang(None, None), Lang::Zh); // 缺省 zh
        assert_eq!(resolve_web_lang(Some("bogus"), None), Lang::Zh); // 未知 cookie 回落
    }
}
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test -p lingtai-core i18n --lib`
Expected: FAIL（模块不存在编译错）

- [ ] **Step 3: 实现**

lib.rs 模块区（第 17-31 行按字母序）加 `pub mod i18n;`。i18n.rs：

```rust
//! 中英双语语言原语（M97）：Lang 归一解析 + Accept-Language q 值协商 +
//! `{name}` 占位符插值。纯函数零依赖，serve（Web UI）与 cli 共用。

/// 语言（线上形态统一小写字符串 "zh" | "en"）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lang {
    Zh,
    En,
}

impl Lang {
    pub fn as_str(self) -> &'static str {
        match self {
            Lang::Zh => "zh",
            Lang::En => "en",
        }
    }
    /// 小写归一后的精确匹配（"zh-CN" 等区域变体不在此列，走 [`parse_pref`]）。
    pub fn from_norm(s: &str) -> Option<Lang> {
        match s.to_ascii_lowercase().as_str() {
            "zh" => Some(Lang::Zh),
            "en" => Some(Lang::En),
            _ => None,
        }
    }
}

/// 用户偏好字符串解析：`zh`/`ZH`/`zh-CN`/`zh_CN` → Zh，`en` 同理；
/// 未知/空 → fallback（静默回落不报错）。
pub fn parse_pref(s: &str, fallback: Lang) -> Lang {
    let n = s.trim().to_ascii_lowercase();
    if n.starts_with("zh") {
        Lang::Zh
    } else if n.starts_with("en") {
        Lang::En
    } else {
        Lang::from_norm(&n).unwrap_or(fallback)
    }
}

/// Accept-Language q 值协商：取权重最高的 zh*/en* 条目；解析不出 → fallback。
pub fn negotiate(accept: &str, fallback: Lang) -> Lang {
    let mut best: Option<(f32, Lang)> = None;
    for part in accept.split(',') {
        let mut seg = part.split(';');
        let tag = seg.next().unwrap_or("").trim();
        let lang = if tag.starts_with("zh") {
            Lang::Zh
        } else if tag.starts_with("en") {
            Lang::En
        } else {
            continue; // 只认 zh*/en* 条目（* 与其他语言不参与）
        };
        let mut q = 1.0f32;
        for attr in seg {
            let attr = attr.trim();
            if let Some(v) = attr.strip_prefix("q=") {
                q = v.trim().parse().unwrap_or(1.0);
            }
        }
        if best.is_none_or(|(bq, _)| q > bq) {
            best = Some((q, lang));
        }
    }
    best.map(|(_, l)| l).unwrap_or(fallback)
}

/// Web 入口解析链：cookie `lt-lang` 值 → Accept-Language → 缺省 Zh。
pub fn resolve_web_lang(cookie_val: Option<&str>, accept: Option<&str>) -> Lang {
    if let Some(c) = cookie_val {
        if let Some(l) = Lang::from_norm(c) {
            return l;
        }
    }
    if let Some(a) = accept {
        return negotiate(a, Lang::Zh);
    }
    Lang::Zh
}
```

（注：`negotiate` 中 `parse_pref(tag, fallback)` 的 lang 变量在非 zh*/en* 条目跳过后使用，实现时按编译器警告收敛为直接 `Lang::from_prefix` 逻辑即可——保持「只认 zh*/en*、取最高 q」语义，测试为锚。）

- [ ] **Step 4: 跑测试确认通过**

Run: `cargo test -p lingtai-core i18n --lib`
Expected: PASS（3 tests）

- [ ] **Step 5: Commit**

```bash
git add crates/lingtai-core/src/i18n.rs crates/lingtai-core/src/lib.rs
git commit -m "feat(core): M97 i18n 语言原语——Lang 归一解析/Accept-Language q 协商/占位符插值"
```

---

### Task 2: JS i18n 基础设施 + `common.js` 键化 + 切换按钮

**Files:**
- Create: `crates/lingtai-serve/static/js/i18n.js`
- Modify: `crates/lingtai-serve/static/js/common.js`（MENU 数组 ~L200、`applyTheme` ~L20、`confirmAction`、`modalForm`、`init()` Header 区 ~L258、`area` 缺省）
- Test: `crates/lingtai-serve/tests/static_ui.rs`

**Interfaces:**
- Produces（Task 3/4/5 依赖）:
  - `export function t(key, vars)` — 字典查译，miss 回落 zh 表再回落 key
  - `export function lang()` — `"zh" | "en"`
  - `export function setLang(l)`
  - `export function initI18n()`
  - 字典键命名空间：`nav.*`（侧栏菜单/分组）、`common.*`（交互原语/横幅/主题）、`mem.*` `search.*` `tr.*` `rev.*` `hdo.*` `stat.*` `acl.*` `usr.*` `team.*` `wh.*` `login.*`（各页）

- [ ] **Step 1: 写失败测试**（static_ui.rs 追加；先读该文件确认既有断言风格再落笔，键集守卫沿用其读文件断言惯例）

```rust
#[test]
fn i18n_js_dict_keys_parity() {
    // M97 键集守卫：zh/en 两表键集合相等（防漏译/漂移）
    let src = std::fs::read_to_string("static/js/i18n.js").expect("i18n.js readable");
    fn keys_of(src: &str, table: &str) -> Vec<String> {
        let start = src.find(&format!("{table}: {{")).unwrap_or_else(|| panic!("{table} 缺表"));
        let body = &src[start..src[start..].find("},\n").map(|i| start + i).unwrap_or(src.len())];
        let mut ks: Vec<String> = vec![];
        for line in body.lines() {
            if let Some(q1) = line.find('"') {
                if let Some(q2) = line[q1 + 1..].find('"') {
                    ks.push(line[q1 + 1..q1 + 1 + q2].to_string());
                }
            }
        }
        ks.sort();
        ks
    }
    let zh = keys_of(&src, "zh");
    let en = keys_of(&src, "en");
    assert!(!zh.is_empty(), "zh 表非空");
    assert_eq!(zh, en, "zh/en 键集不一致");
}

#[test]
fn i18n_js_lang_toggle_button() {
    let common = std::fs::read_to_string("static/js/common.js").expect("common.js readable");
    assert!(common.contains("btn-lang"), "Header 语言切换按钮注入缺失");
    assert!(common.contains("setLang"), "切换动作接线缺失");
}
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test -p lingtai-serve --test static_ui i18n`
Expected: FAIL（i18n.js 不存在）

- [ ] **Step 3: 实现 `static/js/i18n.js`**

```js
// 灵台静态前端 · i18n（M97 中英双语）
// 语言链：cookie lt-lang → navigator.language → zh；键集守卫见 static_ui.rs
const COOKIE = "lt-lang";

const dicts = {
  zh: {
    "nav.group.work": "工作台",
    "nav.group.admin": "管理",
    "nav.search": "搜索", "nav.memories": "记忆", "nav.transcripts": "会话",
    "nav.review": "审核队列", "nav.handoffs": "交接单", "nav.stats": "统计",
    "nav.acl": "ACL 治理", "nav.users": "用户", "nav.teams": "团队·项目",
    "nav.webhooks": "Webhooks", "nav.brand": "灵台",
    "common.ok": "确 定", "common.save": "保 存", "common.cancel": "取 消",
    "common.delete": "删 除", "common.close": "关闭",
    "common.theme.auto": "◑ 跟随系统", "common.theme.light": "☀ 浅色",
    "common.theme.dark": "🌙 深色",
    "common.lang.toggle": "EN", // zh 界面显示切换目标
    "common.area.default": "工作台",
  },
  en: {
    "nav.group.work": "Workbench",
    "nav.group.admin": "Administration",
    "nav.search": "Search", "nav.memories": "Memories", "nav.transcripts": "Transcripts",
    "nav.review": "Review Queue", "nav.handoffs": "Handoffs", "nav.stats": "Stats",
    "nav.acl": "ACL Governance", "nav.users": "Users", "nav.teams": "Teams & Projects",
    "nav.webhooks": "Webhooks", "nav.brand": "LingTai",
    "common.ok": "OK", "common.save": "Save", "common.cancel": "Cancel",
    "common.delete": "Delete", "common.close": "Close",
    "common.theme.auto": "◑ System", "common.theme.light": "☀ Light",
    "common.theme.dark": "🌙 Dark",
    "common.lang.toggle": "中", // en 界面显示切换目标
    "common.area.default": "Workbench",
  },
};

export function lang() {
  const m = document.cookie.match(/(?:^|;\s*)lt-lang=(zh|en)(?:;|$)/);
  if (m) return m[1];
  return (navigator.language || "zh").toLowerCase().startsWith("zh") ? "zh" : "en";
}

export function t(key, vars = {}) {
  const tpl = dicts[lang()][key] ?? dicts.zh[key] ?? key;
  return tpl.replace(/\{(\w+)\}/g, (_, k) => vars[k] ?? `{${k}}`);
}

export function setLang(l) {
  document.cookie = `${COOKIE}=${l}; path=/; max-age=31536000; samesite=lax`;
  location.reload();
}

export function initI18n() {
  document.documentElement.lang = lang();
  // document.title 不在此设——壳页 title 由服务端替换负责（Task 4），JS 不重复
}
```

- [ ] **Step 4: 改造 `common.js`**

1. 顶部 `import { t, lang, setLang, initI18n } from "./i18n.js";`
2. `applyTheme` 按钮文案三处换 `t("common.theme.auto")` / `t("common.theme.light")` / `t("common.theme.dark")`
3. `MENU` 数组文案项换键：`["group", t("nav.group.work")]`、`["/app/search", "search", t("nav.search")]` 等 12 项
4. `confirmAction({ ..., okText = t("common.ok") })`、`modalForm({ ..., okText = t("common.save") })`（缺省值改为求值处调用）
5. `init()` 内 Header 模板 `btn-theme` 按钮后追加语言按钮：
   ```js
   <button class="lt-btn sm" id="btn-lang" title="${t("common.lang.title")}">${t("common.lang.toggle")}</button>
   ```
   并接线 `$("btn-lang").onclick = () => setLang(lang() === "zh" ? "en" : "zh");`
6. `init()` 末尾调 `initI18n()`；`area` 缺省 `opts.area ?? t("common.area.default")`；品牌 `<div class="lt-brand">` 换 `t("nav.brand")`
7. 字典补 `common.lang.title`（zh：「切换语言」/ en：「Switch language」）

- [ ] **Step 5: 跑测试确认通过 + 目验**

Run: `cargo test -p lingtai-serve --test static_ui`
Expected: PASS（含既有断言不回归——MENU 文案改键后若有 contains 断言中文需同步改为断键名，逐条核对 static_ui.rs）

目验：`./target/release/lingtai serve` 起服务，浏览器开 `/app/memories`，Header 应见语言按钮，点击后界面切英文、刷新保持。

- [ ] **Step 6: Commit**

```bash
git add crates/lingtai-serve/static/js/i18n.js crates/lingtai-serve/static/js/common.js crates/lingtai-serve/tests/static_ui.rs
git commit -m "feat(ui): M97 JS i18n 基础设施——字典/t()/切换按钮 + common.js 键化 + 键集守卫"
```

---

### Task 3: 16 个页面 JS 批量键化（~600 处文案）

**Files:**
- Modify: `static/js/` 下 `acl.js api.js handoff-detail.js handoffs.js login.js memories.js memory-detail.js review.js search.js stats.js teams.js transcript-detail.js transcripts.js user-detail.js users.js webhooks.js`（common.js 已在 Task 2 完成）

**Interfaces:**
- Consumes: Task 2 的 `t(key, vars)`
- Produces: i18n.js 两表新增各页命名空间条目

**迁移协议（每处中文文案）：**
1. 中文字符串字面量 → `t("<ns>.<key>")`；命名空间按文件（`acl.*` `mem.*` `team.*`…），键名用语义短名（`mem.type.episodic`、`mem.status.pending`）
2. zh 表 = 中文原句**逐字保留**（零漂移）；en 表按术语表翻译
3. 带插值的：`共 ${n} 条` → `t("mem.total", { n })`，字典 `zh: "共 {n} 条"` / `en: "{n} total"`
4. **纯文本键**：vars 值调用点先 `esc()` 再传；**富文本键**（值含 `<span>` 等标签，如 `TYPE_TAG`）键名后缀 `.html`，vars 必须过 `esc()`
5. JS 注释里的中文**保留不动**（仓库语言惯例）

**示范（memories.js 开头段完整形态）：**

```js
import { $, api, esc, init } from "./common.js";
import { t } from "./i18n.js";

const app = init({
  active: "/app/memories", area: t("common.area.default"), crumb: t("nav.memories"),
  title: t("mem.title"),
});

const TYPE_TAG = {
  episodic: `<span class="lt-tag blue">${t("mem.type.episodic")}</span>`,
  semantic: `<span class="lt-tag green">${t("mem.type.semantic")}</span>`,
  procedural: `<span class="lt-tag purple">${t("mem.type.procedural")}</span>`,
  feedback: `<span class="lt-tag gold">${t("mem.type.feedback")}</span>`,
};
```

字典条目（i18n.js 两表同步加）：
```js
zh: { "mem.title": "记忆库", "mem.type.episodic": "情景", "mem.type.semantic": "语义",
      "mem.type.procedural": "程序性", "mem.type.feedback": "反馈", ... }
en: { "mem.title": "Memories", "mem.type.episodic": "Episodic", "mem.type.semantic": "Semantic",
      "mem.type.procedural": "Procedural", "mem.type.feedback": "Feedback", ... }
```

- [ ] **Step 1: 逐文件迁移**（建议顺序：api.js(6 处) → login.js(4) → search.js(19) → transcripts.js(24) → transcript-detail.js(18) → stats.js(23) → memories.js(41) → memory-detail.js(49) → users.js(36) → user-detail.js(44) → handoffs.js(34) → handoff-detail.js(42) → review.js(44) → webhooks.js(52) → acl.js(37) → teams.js(91)——由小到大建立节奏）
- [ ] **Step 2: 完成判定（每文件迁完即跑）**

Run: `grep -n '"[^"]*[一-龥][^"]*"' static/js/<file>.js | grep -v '^\s*[0-9]*:\s*//'`
Expected: 无输出（字符串字面量零中文；注释行排除）

- [ ] **Step 3: 键集守卫 + 既有测试**

Run: `cargo test -p lingtai-serve --test static_ui && cargo test -p lingtai-serve --test static_ui i18n_js_dict_keys_parity`
Expected: PASS（若有 contains 中文断言与键化冲突，把断言改为断字典 zh 值或键名——断言语义从「页面含某中文」转为「zh 字典含该条目 + 页面引用键」）

- [ ] **Step 4: 目验英文界面**

起 serve → 切 `lt-lang=en` → 逐页走查（16 页 × 列表/详情/弹窗/空态/错误横幅），中文残留即补键。

- [ ] **Step 5: Commit**（可按文件组分 3-4 个 commit：列表页/详情页/管理页/登录）

```bash
git add crates/lingtai-serve/static/js/ && git commit -m "feat(ui): M97 页面 JS 文案键化——<本轮文件清单>"
```

---

### Task 4: 壳页服务端 lang/title 替换 + ui.rs 渲染键化

**Files:**
- Create: `crates/lingtai-serve/locales/ui.yml`（rust-i18n 字典，`_version: 2` 双语对照）
- Modify: `crates/lingtai-serve/Cargo.toml`（`rust-i18n = "4"` + `[dev-dependencies] serde_yaml`）、`crates/lingtai-serve/src/i18n.rs`（薄封装：i18n! 初始化 + `ui_t` + `header_lang`）、`crates/lingtai-serve/src/ui.rs:418`（`app_page` 加 HeaderMap 与语言替换）、`ui.rs` 内嵌中文渲染段（L184/187/251/277/331/718/733/752 等）、`crates/lingtai-serve/src/lib.rs`（`pub mod i18n;` 声明区）

**Interfaces:**
- Consumes: Task 1 `resolve_web_lang`/`Lang`
- Produces: `pub(crate) fn ui_t(lang: Lang, key: &str) -> String`（内部 `t!` + fallback，miss 回落 zh 再回落键本身——不 panic）；带插值用 `ui_tf(lang, key, vars: &[(&str, &str)]) -> String`（`%{name}` 占位，vars 手动 replace——rust-i18n `t!` 的具名参数需编译期字面量，动态 vars 场景用此封装）；`pub(crate) fn header_lang(headers: &HeaderMap) -> Lang`（Task 5 复用）

- [ ] **Step 1: 写失败测试**（serve `--lib` 或 ui 相关集成测试文件；app_page 是私有路由，经 `serve()` 测试句柄走 HTTP 断言——沿用 static_ui.rs / entities_graph.rs 既有测试基建）

```rust
#[test]
fn app_page_lang_cookie_swap() {
    // 既有测试基建起 serve（沿用 static_ui.rs 的 harness 形态）……
    let r = client.get("/app/memories").header("cookie", "lt-lang=en").send();
    let body = r.text();
    assert!(body.contains("<html lang=\"en\""), "lang 属性应随 cookie 切 en: {body}");
    assert!(body.contains("Memories · LingTai"), "title 应服务端替换为英文");

    let r2 = client.get("/app/memories").send(); // 无 cookie 缺省 zh
    assert!(r2.text().contains("<html lang=\"zh\""));
}

#[test]
fn app_page_accept_language_detect() {
    let r = client.get("/app/memories").header("accept-language", "en-US,en;q=0.9").send();
    assert!(r.text().contains("<html lang=\"en\""));
}
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test -p lingtai-serve --test static_ui app_page_lang`
Expected: FAIL（lang 恒 zh）

- [ ] **Step 3: 实现——Cargo.toml、locales/ui.yml、serve/src/i18n.rs**

Cargo.toml 依赖：`rust-i18n = "4"`；dev-dependencies 加 `serde_yaml = "0.9"`（仅键集守卫测试用）。

`crates/lingtai-serve/locales/ui.yml`（`_version: 2`，每键 en/zh 并列；zh = 现状原文逐字）：

```yaml
_version: 2
shell.title.memories:
  zh: 记忆库 · 灵台
  en: Memories · LingTai
shell.title.login:
  zh: 登录 · 灵台
  en: Sign in · LingTai
# …壳页 title 14 条 + ui.rs 渲染段全部条目（执行时逐条枚举）
# 带插值的条目用 %{name} 占位，如：
# graph.entity.empty:
#   zh: 该 scope 暂无实体（dream entity pass 抽取产出）。
#   en: No entities in this scope yet (produced by the dream entity pass).
```

`crates/lingtai-serve/src/i18n.rs`（薄封装——调用面只认 `ui_t`/`ui_tf`/`header_lang` 三个名字）：

```rust
//! serve 侧 UI 文案（M97）：rust-i18n 承字典（locales/ui.yml 编译期嵌入），
//! 本模块只做语言协商 + 薄封装。per-request 语言 → 恒显式 locale 传参，
//! 不用全局 set_locale（并发请求互踩）。
use lingtai_core::i18n::Lang;

rust_i18n::i18n!("locales", fallback = "zh");

/// UI 文案查译：miss → zh 回落 → 键本身（不 panic）。
pub(crate) fn ui_t(lang: Lang, key: &str) -> String {
    rust_i18n::t!(key, locale = lang.as_str()).to_string()
}

/// 带动态插值的查译：%{name} 占位、vars 手动替换。
/// （rust-i18n t! 具名参数需编译期字面量，动态 vars 在此收口。）
pub(crate) fn ui_tf(lang: Lang, key: &str, vars: &[(&str, &str)]) -> String {
    let mut s = ui_t(lang, key);
    for (k, v) in vars {
        s = s.replace(&format!("%{{{k}}}"), v);
    }
    s
}

/// 从请求头解析 Web 语言（cookie lt-lang → accept-language → zh）。
pub(crate) fn header_lang(headers: &axum::http::HeaderMap) -> Lang {
    let cookie = headers.get(axum::http::header::COOKIE)
        .and_then(|v| v.to_str().ok())
        .and_then(|c| c.split(';').find_map(|p| {
            let p = p.trim();
            p.strip_prefix("lt-lang=").map(|v| v.to_string())
        }));
    let accept = headers.get(axum::http::header::ACCEPT_LANGUAGE)
        .and_then(|v| v.to_str().ok());
    lingtai_core::i18n::resolve_web_lang(cookie.as_deref(), accept)
}

#[cfg(test)]
mod tests {
    use super::*;
    /// 键集守卫：ui.yml 每键必有 zh/en 双字段（_version: 2 结构性防漏译）。
    #[test]
    fn ui_yml_keys_both_langs() {
        let src = std::fs::read_to_string("locales/ui.yml").expect("locales/ui.yml readable");
        let v: serde_yaml::Value = serde_yaml::from_str(&src).unwrap();
        let map = v.as_mapping().expect("顶层 mapping");
        let mut count = 0;
        for (k, val) in map {
            let key = k.as_str().unwrap_or_default();
            if key == "_version" {
                continue;
            }
            let m = val.as_mapping().unwrap_or_else(|| panic!("{key} 值非 mapping"));
            assert!(m.contains_key("zh"), "{key} 缺 zh");
            assert!(m.contains_key("en"), "{key} 缺 en");
            count += 1;
        }
        assert!(count >= 14, "壳 title 14 条至少在列，实际 {count}");
    }
    #[test]
    fn ui_t_fallback() {
        assert_eq!(ui_t(Lang::En, "no.such.key"), "no.such.key"); // 不 panic
    }
}
```

（注意：`i18n!("locales", …)` 的路径相对 crate 根；`t!` 未命中键返回键本身——正是我们要的回落语义。title 替换映射：壳页 `<title>` 原文 → 键，实现 `fn shell_title_key(zh_title: &str) -> Option<&'static str>` 小表，14 条。）

- [ ] **Step 4: 改 `app_page`**（ui.rs:418）

签名加 `headers: axum::http::HeaderMap`（axum 提取器，最后一位参数）。读文件成功分支里，html 后缀时：

```rust
let lang = crate::i18n::header_lang(&headers);
let mut body = String::from_utf8_lossy(&b).to_string();
if lang != Lang::Zh {
    body = body.replace("<html lang=\"zh\">", &format!("<html lang=\"{}\">", lang.as_str()));
    if let Some(k) = shell_title_key(&body) {
        body = replace_title(&body, &crate::i18n::ui_t(lang, k));
    }
}
// 返回 body.into_bytes()，响应头不变（content-type/no-cache 保持）
```

（`replace_title`：定位 `<title>…</title>` 整段替换；zh 缺省路径字节级不变——零漂移。）

- [ ] **Step 5: ui.rs 内嵌渲染段键化**

逐段把中文字符串换 `crate::i18n::ui_t(lang, "…")` / `ui_tf(lang, "…", &[("scope", &scope)])`（handler 先 `let lang = crate::i18n::header_lang(&headers)`——涉及 L184「未找到 · 灵台」、L187、L251、L277、L331、L718、L733、L752 等拼 HTML 处；插值占位符用 `%{name}` 写进 ui.yml）。zh 表条目 = 原文逐字。

- [ ] **Step 6: 跑全部相关测试**

Run: `cargo test -p lingtai-serve --test static_ui && cargo test -p lingtai-serve --test entities_graph && cargo test -p lingtai-serve --lib i18n`
Expected: PASS（zh 缺省路径既有断言零回归；en 新断言绿）

- [ ] **Step 7: Commit**

```bash
git add crates/lingtai-serve/
git commit -m "feat(ui): M97 壳页服务端 lang/title 替换 + ui.rs 渲染段键化（rust-i18n 字典+每键双字段守卫）"
```

---

### Task 5: login 三面键化

**Files:**
- Modify: `crates/lingtai-serve/src/auth.rs:288`（Rust 登录提示页 title）、`auth.rs:417`（「表单解析失败」）、`auth.rs:437`（「用户名或密码错误」）、`auth.rs:444`（「账号已被禁用，请联系管理员」）、`static/html/login.html`（静态表单文案服务端替换）、`crates/lingtai-serve/src/i18n.rs`（补 `login.*` 键）

**Interfaces:**
- Consumes: Task 4 `header_lang`/`ui_t`

- [ ] **Step 1: 写失败测试**

```rust
#[test]
fn login_page_lang_swap() {
    let r = client.get("/app/login").header("cookie", "lt-lang=en").send();
    let body = r.text();
    assert!(body.contains("Username"), "用户名 label 应服务端替换: {body}");
    assert!(body.contains("Password"));
    assert!(body.contains("Sign in"));
}
```

（POST 错误回显的语言断言并入本测试或独立用例——沿 auth.rs 既有 login 测试形态追加 en cookie 断言英文错误文案。）

- [ ] **Step 2: 确认失败** → Run: `cargo test -p lingtai-serve --test static_ui login_page_lang`，Expected: FAIL

- [ ] **Step 3: 实现**

1. login.html 的静态中文（「灵台」「登录」「用户名」「密码」「登 录」）改服务端替换：app_page 的 html 替换逻辑对 `login` 页扩展一个「标记替换」表——html 源里这些文案写作 `<title>登录 · 灵台</title>`、`<h1>登录</h1>`、`<label>用户名</label>` 等原文，服务端读出后按 `LOGIN_SWAP_EN: &[(&str, &str)]`（原文→英文）逐对 replace（zh 路径零替换零漂移；键同时入 `locales/ui.yml` 供每键双字段守卫，swap 表 en 值与 yml en 字段一致）。
2. auth.rs 三处错误文案 + 提示页 title：所在 handler 提取 `HeaderMap`（或已有则复用），换 `ui_t(header_lang(&headers), "login.err.credentials")` 形态；zh 表 = 原文。

- [ ] **Step 4: 测试 + 目验**（en cookie 全流程：登出 → en 登录页 → 错密码 → en 错误文案）

Run: `cargo test -p lingtai-serve --test static_ui && cargo test -p lingtai-serve --test ldap_login`
Expected: PASS

- [ ] **Step 5: Commit**

```bash
git add crates/lingtai-serve/src/auth.rs crates/lingtai-serve/src/i18n.rs crates/lingtai-serve/static/html/login.html crates/lingtai-serve/tests/
git commit -m "feat(ui): M97 登录三面双语——静态表单服务端替换 + POST 错误回显 + 提示页键化"
```

---

### Task 6: CLI `--lang`/`LT_LANG` + rust-i18n 字典 + 输出键化

**Files:**
- Create: `crates/lingtai-cli/locales/cli.yml`、`crates/lingtai-cli/src/cli/i18n.rs`
- Modify: `crates/lingtai-cli/Cargo.toml`（`rust-i18n = "4"` + dev `serde_yaml`）、`crates/lingtai-cli/src/cli/args.rs`（全局 flag）、`crates/lingtai-cli/src/main.rs`（resolve 接线）、`crates/lingtai-cli/src/cli/commands/*.rs`（63 处 println/eprintln + formatter.rs）、`crates/lingtai-cli/src/cli/mod.rs`（`pub mod i18n;`）

**Interfaces:**
- Consumes: Task 1 `Lang`/`parse_pref`
- Produces: `pub fn init_lang(flag: Option<String>) -> Lang`（--lang → LT_LANG → En；内部 `rust_i18n::set_locale`）、`pub fn cli_lang() -> Lang`、`pub fn ct(key: &str) -> String`、`pub fn ctf(key: &str, vars: &[(&str, &str)]) -> String`（`%{name}` 动态插值）

- [ ] **Step 1: 写失败测试**（cli 侧单测放 i18n.rs 底部；命令级断言沿 `cli/commands/auth_tests.rs` 既有形态）

```rust
#[test]
fn cli_lang_env_and_default() {
    // 缺省 zh（M97-R4 勘误：现状中文）
    std::env::remove_var("LT_LANG");
    assert_eq!(init_lang(None), Lang::Zh);
    std::env::set_var("LT_LANG", "zh");
    assert_eq!(cli_lang(), Lang::Zh);
    std::env::remove_var("LT_LANG");
}
```

- [ ] **Step 2: 确认失败** → Run: `cargo test -p lingtai-cli i18n`，Expected: FAIL（模块不存在）

- [ ] **Step 3: 实现**

Cargo.toml：`rust-i18n = "4"`；dev-dependencies `serde_yaml = "0.9"`。

`crates/lingtai-cli/locales/cli.yml`（`_version: 2`；**zh = 现状文案逐字（M97-R4 勘误，缺省随现状）**，en 新译）：

```yaml
_version: 2
mem.saved:
  en: saved
  zh: 已保存
# …执行时按 63 处输出逐条枚举（含 formatter）
```

`crates/lingtai-cli/src/cli/i18n.rs`：

```rust
//! CLI 输出双语（M97）：--lang flag → LT_LANG env → 缺省 zh（M97-R4 勘误：现状 prose 中文为主）。
//! CLI 是进程级单语言 → rust_i18n::set_locale 全局态匹配此面。
//! RUST_LOG 日志不翻（保持英文日志惯例）；每键双字段守卫在底部。
use lingtai_core::i18n::Lang;

rust_i18n::i18n!("locales", fallback = "zh");

static LANG: std::sync::OnceLock<Lang> = std::sync::OnceLock::new();

/// main 入口解析一次（--lang 优先于 LT_LANG；clap 解析后、分发子命令前调用）。
pub fn init_lang(flag: Option<String>) -> Lang {
    let l = flag
        .and_then(|f| Lang::from_norm(&f))
        .or_else(|| std::env::var("LT_LANG").ok().and_then(|v| Lang::from_norm(&v)))
        .unwrap_or(Lang::Zh);
    rust_i18n::set_locale(l.as_str());
    let _ = LANG.set(l);
    l
}

pub fn cli_lang() -> Lang {
    *LANG.get().or_insert(Lang::Zh)
}

pub fn ct(key: &str) -> String {
    rust_i18n::t!(key).to_string()
}

/// 动态插值：%{name} 占位、vars 手动替换（t! 具名参数需编译期字面量）。
pub fn ctf(key: &str, vars: &[(&str, &str)]) -> String {
    let mut s = ct(key);
    for (k, v) in vars {
        s = s.replace(&format!("%{{{k}}}"), v);
    }
    s
}

#[cfg(test)]
mod tests {
    /// 键集守卫：cli.yml 每键必有 zh/en 双字段。
    #[test]
    fn cli_yml_keys_both_langs() {
        let src = std::fs::read_to_string("locales/cli.yml").expect("locales/cli.yml readable");
        let v: serde_yaml::Value = serde_yaml::from_str(&src).unwrap();
        let map = v.as_mapping().expect("顶层 mapping");
        let mut count = 0;
        for (k, val) in map {
            let key = k.as_str().unwrap_or_default();
            if key == "_version" {
                continue;
            }
            let m = val.as_mapping().unwrap_or_else(|| panic!("{key} 值非 mapping"));
            assert!(m.contains_key("zh"), "{key} 缺 zh");
            assert!(m.contains_key("en"), "{key} 缺 en");
            count += 1;
        }
        assert!(count > 0, "cli 字典非空");
    }
}
```

args.rs：`Cli` struct 加

```rust
/// 输出语言（zh|en；缺省读 LT_LANG，再缺省 en）
#[arg(long, global = true)]
pub lang: Option<String>,
```

main.rs：clap 解析后 `lingtai_cli::cli::i18n::init_lang(cli.lang);`（在分发子命令前）。命令输出：`println!("saved")` → `println!("{}", ct("mem.saved"))` 等 63 处逐一映射（zh=原文，en 新译——M97-R4；`format!` 插值换 `ctf("…", &[("name", &name)])`，yml 占位符 `%{name}`）。

- [ ] **Step 4: 命令级断言**

沿 auth_tests.rs 形态加 `LT_LANG=zh` 跑一条命令断中文输出、缺省断英文（各抽 1-2 条代表命令，如 `doctor` 的连接提示、`memories save` 的确认行）。

Run: `cargo test -p lingtai-cli`
Expected: PASS

- [ ] **Step 5: 目验**

```bash
./target/release/lingtai --lang zh doctor && ./target/release/lingtai doctor && LT_LANG=zh ./target/release/lingtai config show
```
Expected: zh 输出中文、缺省输出与改造前逐字节一致（对照改造前先存一份输出样本）。

- [ ] **Step 6: Commit**

```bash
git add crates/lingtai-cli/
git commit -m "feat(cli): M97 --lang/LT_LANG 双语输出——rust-i18n 字典+63 处输出键化+每键双字段守卫"
```

---

### Task 7: 文档滚动

**Files:**
- Modify: `docs/configuration.md` + `docs/configuration.zh-CN.md`（`--lang`/`LT_LANG`/`lt-lang` cookie 三条）
- Modify: `docs/architecture.md` + `docs/architecture.zh-CN.md`（Web UI 与 CLI 两面语言协商小节，表=spec §3.2；注明 Rust 侧 rust-i18n 选型与 serve 显式 locale/CLI set_locale 的形态差异）
- Modify: `CLAUDE.md`（serve 行「Web UI（零 JS）」→「Web UI（静态前端，M97 起中英双语）」）

- [ ] **Step 1: 逐文件滚动**（中文文档全量、英文板块对应段落；数字/键名与代码一致性核对——`--lang`、`LT_LANG`、`lt-lang` 三处拼写逐字校）
- [ ] **Step 2: Commit**

```bash
git add docs/ CLAUDE.md && git commit -m "docs: M97 双语能力滚动——configuration/architecture 双语 + CLAUDE.md Web UI 描述修正"
```

---

### Task 8: 全量验证与收口

- [ ] **Step 1: fmt + clippy**

Run: `cargo fmt --all && cargo clippy --workspace --all-targets -- -D warnings`
Expected: 零警告

- [ ] **Step 2: 全量**

Run: `scripts/test-all.sh`（后台 2h 时限；跑前确认 colima 容器活、无并行全量；遇 colima 半开假红先 terminate 残留后端——既有配方）
Expected: `== test-all EXIT rc=0 ==`

- [ ] **Step 3: 验收脚本**

Run: `bash scripts/accept-m3.sh`
Expected: PASS（缺省语言路径与现状等价——零漂移铁则）

- [ ] **Step 4: 双语端到端目验清单**

serve 起服务：① 无 cookie 首访 zh（= 现状）；② 点 EN 切换全页英文；③ 刷新/直链保持 en；④ en 下登录页/错误回显英文；⑤ `Accept-Language: en` 无 cookie 自动 en；CLI `--lang zh`/`LT_LANG=zh`/缺省三态。

- [ ] **Step 5: 终审 + 合并**（SDD 账本 progress.md 记录；整分支审查后按既有合并协议处理）
