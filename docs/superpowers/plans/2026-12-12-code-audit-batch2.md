# 代码审计速修第二批 实施计划

> **给执行的 Agent：** 必用子技能：superpowers:subagent-driven-development（推荐）或 superpowers:executing-plans，逐任务实施。步骤用复选框（`- [ ]`）语法跟踪。

**目标：** 落实账本 `docs/specs/2026-12-12-code-audit-fixes.md` §一标「第二批」的十三条——四条行为缺陷（LDAP 单配、`skills_supply` 拦截、别名归属、`-p` 守卫）加九条小修（限流日志、导出字段与提示、档案清空、事件解码、scope 逗号、token 回显、engine.rs 拆分、注释与 help）。

**架构：** 全部是既有域内的定点修改，不新增 crate、不动 wire 契约（MCP 工具 schema、路由、错误码语义不变）。每条先写失败测试再改实现；双后端相关的改动（档案清空、`-p` 守卫、事件解码）两后端同口径；`engine.rs` 拆分是纯机械平移。

**技术栈：** Rust 1.91 / edition 2024，axum 0.8，rmcp 3.12，rusqlite + sqlx（PG17），vanilla JS 前端（零构建）。

**账本：** `docs/specs/2026-12-12-code-audit-fixes.md`（§一 裁定表；§七 第二批范围与开工前裁定由 Task 0 写入）

## 全局约束

- 工作目录：工作树 `/private/tmp/lt-fix1-wt`（分支 `fix-audit-batch2`，基线 `14f196c`）。**不要动主检出 `/Users/hjx/workspace/lingtai`**，也不要动别的会话的未跟踪文件（`docs/specs/2026-12-12-handoff-agent-consumption.md`、`docs/superpowers/plans/2026-12-12-handoff-agent-consumption.md`）。
- 每条命令前缀（本机 shell 的 PATH 很短，且缓存目录只能配本工作树路径——换目录会复用到嵌错 `CARGO_MANIFEST_DIR` 的旧二进制）：

  ```bash
  cd /private/tmp/lt-fix1-wt
  export PATH="$HOME/.cargo/bin:/opt/homebrew/bin:$PATH"
  export CARGO_TARGET_DIR=/private/tmp/lt-fix1-target
  ```

- 结构性 git 事实（父指针、拓扑）一律用原始 `/usr/bin/git`（本机没装 rtk）。`git` 读取仓库内 `target/` 的操作会被权限拒绝——不要绕，日志一律落 `/tmp`。
- 行号均指基线 `14f196c`；每完成一个任务后续行号会漂移，按「原文片段」定位而不是行号。
- 提交信息中文，前缀 `fix:` / `refactor:` / `docs:`，正文用 `-` 列条目，末行 `Refs: docs/specs/2026-12-12-code-audit-fixes.md`，不加署名尾注。**只提交到分支，不合并 main、不推送**（合并与推送由用户发话）。
- 代码规范：rustdoc 写「是什么 + 非显然为什么」，不做里程碑编号考古；协议层错误文案保持英文、只加不改；用户可见文案双语（i18n 键集守卫测试会拦单边键）。
- 双后端等价铁则：同一行为在 SQLite 与 PG 上逐测试等价。
- 文档随动：改了行为的任务同步改 `docs/` 对应板块的英文版与 `.zh-CN.md` 版（每个任务里给了原文与新文）。
- 测试环境：PG 三库在 `127.0.0.1:15436`（容器 `lingtai-pg17-all`，`docker --context colima-dev ps` 可查）；缺环境变量时真库测试静默跳过，所以定向跑 PG 用例必须显式带 DSN（Task 7、Task 9 给了命令）。

---

### Task 0: 账本写入第二批范围与开工前裁定

**Files:**
- Modify: `docs/specs/2026-12-12-code-audit-fixes.md`（文末追加 §七）
- Create: `docs/superpowers/plans/2026-12-12-code-audit-batch2.md`（本计划）

**Interfaces:**
- Produces: 账本 §七（后续每个任务提交的 `Refs:` 指向它；收口时追加 §八）。

- [ ] **Step 1: 在账本文末追加 §七**

```markdown

## 七、第二批范围与开工前裁定（2026-12-12）

范围 = §一「坐实、值得改」里标「第二批」的全部条目，**不含**「会话结束 hook 整文件上送」的根治（§五——须先出设计，另批）。实施计划：`docs/superpowers/plans/2026-12-12-code-audit-batch2.md`。

开工前把计划里的事实断言逐条回码核了一遍（防返工规约第一条）。核实修正了三处认知：`skills/*` 其实已被 rmcp 的 capability 门拦下，要补的只有 `resources/*`；限流只该改日志、不该改挂载；`index.rs` 段索引守卫的说明注释是准确的，不动。其余照原判落，逐条落法：

| # | 条目 | 复核结论 | 落法 |
|---|---|---|---|
| 1 | LDAP 单配 | 现状确为静默：`effective_auth_identities` 的 `bootstrap.is_none()` 分支只对 OAuth 报错，LDAP 段放行后跑无鉴权形态 | 与 OAuth 同一条规则——启动报错，指名 `[auth.ldap]` 与 `[server] auth_token` |
| 2 | 限流启动日志 | anon 窗（`anon_limit_mw`）只在鉴权开启分支挂载；per-token 窗（`rate_limit_mw`）对无凭证请求直通。鉴权关闭时「anon enabled」恒假，「per-token enabled」名不副实 | 只改日志（纯函数分流），不动挂载行为 |
| 3 | `skills_supply` 拦截 | **探针实证**：false 时 `resources/list`、`resources/read` 在无状态（2026-07-28）与会话（旧代际）两条路径上都 200 出数据。`skills/*` 是被 rmcp 的 capability 门拦下的（-32601），`resources/*` 不在那道门的范围 | 四个 handler 自读开关，统一答 `method_not_found` |
| 4 | 别名拆链归属 | `entity_alias_delete` 只校验实体在 scope 内在场，就按 `(scope, alias)` 删 | 先解析别名归属，不等于路径 id 答 404，零删除零事件 |
| 5 | 个人导出 jsonl | `memory_jsonl` 缺 `expires_at` / `trigger_at` / `fired_at` 三键，rustdoc 却写「全字段」 | 补三键 |
| 6 | 导出面提示 | 导出页勾选框与文件头都没有「底账不受 scope 过滤」的提示 | 页内提示 + 文件头标注 + i18n 键 |
| 7 | 档案清空 | 两后端 `COALESCE` 把 `""` 原样落库；没有任何测试钉住这个行为 | `CASE WHEN` 空串落 NULL；存量 `""` 行读回仍是空串，下次保存即归位，不做迁移 |
| 8 | 事件 payload 解码失败 | SQLite fail-open 折成 `Null`；PG 列是 JSONB，不可能存坏值 | SQLite 同 PG 口径上抛。记档风险：脏行只在库被外部改写时出现，出现后投递游标停在该行并每轮报错——有意的响亮失败 |
| 9 | `-p` 守卫 | `contains("-p")` / `NOT LIKE '%-p%'` 会误伤键名里「横线 + p」的普通会话（如 `my-plugin-w001`） | 只排除 `-p` + 恰三位数字 + 结尾或 `-`；PG 改正则。段索引启动时全量重建，重启后此前被误排除的段自动入索引 |
| 10 | scope 含逗号 | 校验只查前缀与 unit 非空；仓内没有任何测试或写入方产出带逗号的 scope | `NewMemory::validate` 拒逗号并给专名文案；不动 MCP 工具描述（wire 冻结） |
| 11 | `config set auth_token` | 回显原值，等于把凭据明文打回终端 | `auth_token` 走 `mask_secret`（与 `config show`、login 确认行同源） |
| 12 | `engine.rs` 体量 | 生产代码 2121 行，逼近 2000 行上限 | 沿既有 `engine/engine_stages.rs` 先例，机械平移六个 `stage_*` 方法 |
| 13 | 注释与 CLI help | `local`、`memory` 组、`config set` 的 help 滞后；三处 scope help 写「缺省 personal:default」而实际不传 = 不过滤；七处「advisory lock 实例级」与 PG17 实测（按 database 隔离）不符；`engine.rs` 两处状态可见集注释停在 R-B15-1 之前 | 逐处改文案，不动代码 |

```

- [ ] **Step 2: 提交**

```bash
cd /private/tmp/lt-fix1-wt
/usr/bin/git add docs/specs/2026-12-12-code-audit-fixes.md docs/superpowers/plans/2026-12-12-code-audit-batch2.md
/usr/bin/git commit -m "docs: 速修第二批实施计划与账本范围裁定

- 账本追加 §七：十三条的开工前复核结论与落法（含 skills_supply 探针证据、三处认知修正）
- 实施计划 docs/superpowers/plans/2026-12-12-code-audit-batch2.md

Refs: docs/specs/2026-12-12-code-audit-fixes.md"
```

---

### Task 1: LDAP 单配时启动报错

**Files:**
- Modify: `crates/lingtai-server/src/run.rs`（`effective_auth_identities` 174-227 及其 rustdoc 155-173；`auth_mode` 注释 569-574）
- Test: `crates/lingtai-server/src/config/tests.rs:2285-2311`
- Docs: `docs/configuration.md:108`、`docs/configuration.zh-CN.md:108`、`docs/deployment.md:116`、`docs/deployment.md:166`、`docs/deployment.zh-CN.md:116`、`docs/deployment.zh-CN.md:166`
- Modify: `config.example.toml`（LDAP 段注释）

**Interfaces:**
- Consumes: 既有 `effective_auth_identities(&ServeConfig, &Arc<Lingtai>) -> anyhow::Result<Option<AuthIdentities>>`。
- Produces: 签名不变；新增一条启动失败形态——`[auth.ldap]` 在场且 `server.auth_token` 缺席 → `Err`，文案含 `[auth.ldap] 需要鉴权开启` 与 `[server] auth_token`。

- [ ] **Step 1: 改测试，先让它红**

把 `effective_auth_identities_validates_ldap_section_at_startup` 的 rustdoc 与后半段换成下面这样（从 `    // 合法 → 放行（无 auth_token → 鉴权关，现状兼容）` 到函数末尾整段替换）：

```rust
/// 启动装配面接线（[`effective_auth_identities`]，挂
/// `effective_auth_token` 先例旁）：`[auth.ldap]` 非法 → 启动明确报错
/// （六条文案透传）；合法但鉴权关闭 → 同样报错（登录态以身份表为
/// 前提，无 bootstrap token 即无身份表）；合法 + `auth_token` → 装配放行。
#[tokio::test]
async fn effective_auth_identities_validates_ldap_section_at_startup() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    // 非法（① url 空）→ 启动明确报错
    let cfg = parse_cfg("[auth.ldap]\ndn_template = \"uid={login},dc=x\"\n");
    let err = effective_auth_identities(&cfg, &lt).await.unwrap_err();
    let msg = format!("{err:#}");
    assert!(msg.contains("url"), "校验文案须透传到启动报错：{msg}");
    // 合法但鉴权关闭（无 auth_token）→ 启动明确报错，不静默
    let cfg = parse_cfg(
        "[auth.ldap]\nurl = \"ldap://ldap.example.com\"\n\
         dn_template = \"uid={login},dc=example,dc=com\"\n",
    );
    let err = effective_auth_identities(&cfg, &lt).await.unwrap_err();
    let msg = format!("{err:#}");
    assert!(
        msg.contains("[auth.ldap] 需要鉴权开启"),
        "单配 [auth.ldap] 启动须报错并指名本段：{msg}"
    );
    assert!(
        msg.contains("[server] auth_token"),
        "报错须指路 auth_token：{msg}"
    );
    // 配上 bootstrap token → 装配放行（身份表在场，LDAP 登录可工作）
    let mut cfg = parse_cfg(
        "[auth.ldap]\nurl = \"ldap://ldap.example.com\"\n\
         dn_template = \"uid={login},dc=example,dc=com\"\n",
    );
    cfg.server.auth_token = Some("tok-boot".into());
    assert!(
        effective_auth_identities(&cfg, &lt)
            .await
            .unwrap()
            .is_some(),
        "合法 [auth.ldap] + auth_token 装配出身份表"
    );
}
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test -p lingtai-server --lib effective_auth_identities_validates_ldap_section_at_startup`
Expected: FAIL——`called Result::unwrap_err() on an Ok value`（现状单配 LDAP 返回 `Ok(None)`）。

- [ ] **Step 3: 实现**

在 `run.rs` 的 `effective_auth_identities` 里，OAuth 报错块的 `}` 之后、`return Ok(None);` 之前插入：

```rust
        // ldap 在场却鉴权关闭——同 OAuth：表单登录要落 users 表账号
        // 并发 token，没有 bootstrap token 就没有身份表
        if cfg.auth.as_ref().is_some_and(|a| a.ldap.is_some()) {
            anyhow::bail!(
                "[auth.ldap] 需要鉴权开启：LDAP 表单登录以身份表为前提（登录态 \
                 = users 表账号 + token，无 bootstrap token 即无身份表）。请配置 \
                 [server] auth_token（bootstrap 超管，openssl rand -hex 32）后重启；\
                 不需要 LDAP 请删除 [auth.ldap] 段"
            );
        }
```

把该函数 rustdoc 里这一条：

```rust
/// - `[auth.ldap]` 在场 → [`validate_ldap`] 六条启动校验（挂
///   `effective_auth_token` 先例旁——配置错误不得静默；认证逻辑后续
///   task 接线，本面只收配置）；
```

改成：

```rust
/// - `[auth.ldap]` 在场 → [`validate_ldap`] 六条启动校验 + **鉴权须
///   开启**（登录态以身份表为前提，鉴权关闭即报错——与 oauth 同一条
///   配置错误不得静默的规则）；
```

把 `auth_mode` 判定处的注释（`// ldap 包进 token 在场判定（ldap-only + auth_token 缺席时` 起三行）改成：

```rust
    // ldap 包进 token 在场判定（ldap-only + auth_token 缺席已在
    // effective_auth_identities 报错，到不了这里——token 位在场
    // 即鉴权开）；token 位直接读 cfg——空串已在 prepare 段被
    // effective_auth_token 拒，到达此处 Some 即有效。
```

- [ ] **Step 4: 跑测试确认通过**

Run: `cargo test -p lingtai-server --lib effective_auth_identities_validates_ldap_section_at_startup`
Expected: PASS（1 passed）。

再跑一遍同 crate 全部单测确认没有别的用例依赖旧行为：
Run: `cargo test -p lingtai-server --lib`
Expected: 全绿。

- [ ] **Step 5: 文档与配置样例随动**

`docs/configuration.md`，把：

```text
The section presupposes `server.auth_token` being present: without it the six rules below are still validated, but the server keeps running in no-auth mode — the auth chain is not mounted and the system config view reports auth mode `off`, with no warning about the section.
```

改成：

```text
The section presupposes `server.auth_token` being present: without it the six rules below are still validated first, and startup then **fails** with a named error pointing at `[server] auth_token` — the same rule as `[auth.oauth]` (LDAP form login needs a login state, and the login state rests on the identity table the bootstrap token creates; a configuration error must not pass silently).
```

`docs/configuration.zh-CN.md`，把：

```text
本段以 `server.auth_token` 在场为前提：缺席时下面六条校验照常执行，但服务端仍按无鉴权形态运行——鉴权链不挂载、系统配置视图的鉴权形态读数为 `off`，且没有任何针对本段的告警。
```

改成：

```text
本段以 `server.auth_token` 在场为前提：缺席时下面六条校验照常先执行，随后**启动报错**并指名 `[server] auth_token`——与 `[auth.oauth]` 同一条规则（LDAP 表单登录以登录态为前提，登录态依赖 bootstrap token 建立的身份表；配置错误不得静默放过）。
```

`docs/deployment.md` 第 116 行（§3.6 LDAP 条目）里把：

```text
`[server] auth_token` must be present as well — the block only takes effect on top of it, and left alone it passes its startup checks but auth stays off with no log line, the §5.2 warning still firing)
```

改成：

```text
`[server] auth_token` must be present as well — LDAP login presupposes a login state, so auth off + this block present **fails startup** with guidance in the error, the same as `[auth.oauth]`)
```

`docs/deployment.zh-CN.md` 第 116 行里把：

```text
须同时配 `[server] auth_token`——LDAP 段只在它之上生效，单独配置时启动校验照过、但鉴权仍是关闭态且不打任何日志，§5.2 的警告照警）。
```

改成：

```text
须同时配 `[server] auth_token`——LDAP 登录以登录态为前提，鉴权关闭 + 本段在场**启动报错**并在报错里给指引，与 `[auth.oauth]` 同一条规则）。
```

`docs/deployment.md` 第 166 行（§5.2 无鉴权启动警告）里把：

```text
so an `[auth.ldap]` block alone does not count (§3.6);
```

改成：

```text
(an `[auth.ldap]` block alone never gets this far — it fails startup first, §3.6);
```

`docs/deployment.zh-CN.md` 第 166 行里把：

```text
单配 `[auth.ldap]` 块不算（§3.6）；
```

改成：

```text
单配 `[auth.ldap]` 块走不到这里——启动已先行报错（§3.6）；
```

`config.example.toml` 的 LDAP 段注释，在 `# service_password 拒。` 之后补一行：

```toml
# 本段以 [server] auth_token 在场为前提：鉴权关闭 + 本段在场 → 启动报错。
```

最后全仓扫一遍还有没有「单配 LDAP 静默」的说法：
Run: `/usr/bin/grep -rn "auth.ldap" docs/*.md README.md config.example.toml config.server.example.toml | /usr/bin/grep -i "off\|关闭\|silently\|静默\|alone\|单配"`
Expected: 剩余命中都是「段缺席 = 关闭」一类，没有「段在场而静默跑无鉴权」的说法。

- [ ] **Step 6: 提交**

```bash
/usr/bin/git add crates/lingtai-server/src/run.rs crates/lingtai-server/src/config/tests.rs docs/configuration.md docs/configuration.zh-CN.md docs/deployment.md docs/deployment.zh-CN.md config.example.toml
/usr/bin/git commit -m "fix: 单配 [auth.ldap] 而鉴权关闭时启动报错

- effective_auth_identities：ldap 段在场 + 无 auth_token 不再静默跑无鉴权形态，与 [auth.oauth] 同一条规则（配置错误不得静默）
- 单测改判：合法 ldap + 无 token → 报错并指路 auth_token；配 token 后装配放行
- 文档随动：configuration §2.1、deployment §3.6 与 §5.2 中英四句，config.example.toml 注释

Refs: docs/specs/2026-12-12-code-audit-fixes.md"
```

---

### Task 2: 限流启动日志如实

**Files:**
- Modify: `crates/lingtai-server/src/run.rs`（`wire()` 内限流器装配 517-540）
- Test: `crates/lingtai-server/src/config/tests.rs`（导入块 12-14 + 文件末尾）

**Interfaces:**
- Produces: `pub(crate) fn rate_limit_log_plan(per_min: u64, anon_per_min: u64, auth_on: bool) -> (bool, bool, bool)`——三个布尔依次是「打 per-token enabled」「打 anon enabled」「打鉴权关闭 warn」。

- [ ] **Step 1: 写失败测试**

`config/tests.rs` 顶部导入块改成：

```rust
use crate::run::{
    effective_auth_identities, effective_auth_token, rate_limit_log_plan,
    reject_removed_auth_section, warn_open_bind,
};
```

在 Task 1 改过的那个测试之后追加：

```rust
/// 限流启动日志的分流表（纯函数）：返回 (打 per-token enabled /
/// 打 anon enabled / 打「鉴权关闭」warn)。鉴权关闭时 anon 窗根本不
/// 挂载、per-token 窗只对带凭证的请求计数——不得再按配置键打
/// 「enabled」。
#[test]
fn rate_limit_log_plan_truth_table() {
    use rate_limit_log_plan as plan;
    assert_eq!(plan(300, 0, true), (true, false, false));
    assert_eq!(plan(0, 60, true), (false, true, false));
    assert_eq!(plan(300, 60, true), (true, true, false));
    assert_eq!(plan(300, 60, false), (false, false, true));
    assert_eq!(plan(0, 60, false), (false, false, true));
    assert_eq!(plan(300, 0, false), (false, false, true));
    assert_eq!(plan(0, 0, false), (false, false, false));
}
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test -p lingtai-server --lib rate_limit_log_plan_truth_table`
Expected: 编译失败——`unresolved import rate_limit_log_plan`。

- [ ] **Step 3: 实现**

`run.rs` 在 `effective_auth_identities` 函数之后新增纯函数：

```rust
/// 限流启动日志的分流表：返回 (打 per-token enabled, 打 anon enabled,
/// 打「鉴权关闭」warn)。anon 窗包在鉴权中间件外层、只在鉴权开启时
/// 挂载；per-token 窗对无凭证请求直通——鉴权关闭时按配置键打
/// 「enabled」与实际挂载面不符。
pub(crate) fn rate_limit_log_plan(
    per_min: u64,
    anon_per_min: u64,
    auth_on: bool,
) -> (bool, bool, bool) {
    let any = per_min > 0 || anon_per_min > 0;
    (
        any && auth_on && per_min > 0,
        any && auth_on && anon_per_min > 0,
        any && !auth_on,
    )
}
```

`wire()` 里，在 `let identities = match (identities, ldap_cfg.is_some()) {` 这一行之前插入：

```rust
    // 限流启动日志按实际挂载面分流（identities 在下面被 move，先取）
    let (log_per_token, log_anon, warn_auth_off) = rate_limit_log_plan(
        cfg.server.rate_limit_per_min,
        cfg.server.rate_limit_anon_per_min,
        identities.is_some(),
    );
```

把限流器装配段（`let rate_limiter =` 到 `});`）改成：

```rust
    let rate_limiter =
        (cfg.server.rate_limit_per_min > 0 || cfg.server.rate_limit_anon_per_min > 0).then(|| {
            let per_token = (cfg.server.rate_limit_per_min > 0).then(|| {
                if log_per_token {
                    tracing::info!(
                        per_min = cfg.server.rate_limit_per_min,
                        "rate limit enabled (per-token fixed window)"
                    );
                }
                Arc::new(rate_limit::RateLimiter::new(cfg.server.rate_limit_per_min))
            });
            let anon = (cfg.server.rate_limit_anon_per_min > 0).then(|| {
                if log_anon {
                    tracing::info!(
                        per_min = cfg.server.rate_limit_anon_per_min,
                        "rate limit enabled (anon per-IP fixed window)"
                    );
                }
                Arc::new(rate_limit::RateLimiter::new(
                    cfg.server.rate_limit_anon_per_min,
                ))
            });
            Arc::new(rate_limit::RateLimitStack::new(per_token, anon))
        });
    if warn_auth_off {
        tracing::warn!(
            "rate limit keys set but auth is off: the anon per-IP window is not mounted \
             (it wraps the auth middleware) and the per-token window only counts requests \
             that present a credential; set [server] auth_token to enforce, or remove \
             rate_limit_per_min / rate_limit_anon_per_min"
        );
    }
```

- [ ] **Step 4: 跑测试确认通过**

Run: `cargo test -p lingtai-server --lib rate_limit_log_plan_truth_table`
Expected: PASS。

- [ ] **Step 5: 行为证据——真进程看日志**

这是接线类改动，单测只证分流表；挂载面要拿真 serve 的启动日志核一次：

```bash
D=$(mktemp -d /tmp/lt-rl-XXXXXX)
cargo build --release -p lingtai-cli 2>&1 | tail -1
printf '[server]\nbind = "127.0.0.1:18420"\nrate_limit_per_min = 30\nrate_limit_anon_per_min = 60\n[storage]\ndata_dir = "%s/data"\n' "$D" > "$D/noauth.toml"
printf '[server]\nbind = "127.0.0.1:18420"\nrate_limit_per_min = 30\nrate_limit_anon_per_min = 60\nauth_token = "tok-rl-smoke"\n[storage]\ndata_dir = "%s/data2"\n' "$D" > "$D/auth.toml"
( "$CARGO_TARGET_DIR/release/lingtai" serve --config "$D/noauth.toml" > "$D/noauth.log" 2>&1 & echo $! > "$D/pid" ); sleep 6; kill "$(cat "$D/pid")" 2>/dev/null
( "$CARGO_TARGET_DIR/release/lingtai" serve --config "$D/auth.toml" > "$D/auth.log" 2>&1 & echo $! > "$D/pid" ); sleep 6; kill "$(cat "$D/pid")" 2>/dev/null
/usr/bin/grep -n "rate limit" "$D/noauth.log" "$D/auth.log"
```

Expected:
- `noauth.log`：只有一行 `rate limit keys set but auth is off`（WARN），**没有** `rate limit enabled`。
- `auth.log`：两行 `rate limit enabled (per-token fixed window)` 与 `rate limit enabled (anon per-IP fixed window)`（INFO），**没有** warn。

把两段输出摘录进账本 §八（Task 14）。

- [ ] **Step 6: 提交**

```bash
/usr/bin/git add crates/lingtai-server/src/run.rs crates/lingtai-server/src/config/tests.rs
/usr/bin/git commit -m "fix: 限流启动日志按实际挂载面如实输出

- 新增纯函数 rate_limit_log_plan：鉴权关闭时不再打「rate limit enabled」，改打一行 warn 说明 anon 窗不挂载、per-token 窗只计带凭证请求
- 挂载行为不变，只改日志
- 真进程启动日志核过两臂（无鉴权 / 有鉴权）

Refs: docs/specs/2026-12-12-code-audit-fixes.md"
```

---
### Task 3: `skills_supply=false` 时直接请求也拦

**Files:**
- Modify: `crates/lingtai-mcp/src/lib.rs`（导入块 30-36；`err_data` 591 旁加助手；`list_skills` 1584 / `get_skill` 1615 / `list_resources` 1651 / `read_resource` 1678 四个方法开头）
- Test: `crates/lingtai-server/tests/mcp_stateless.rs`（`skills_supply_false_hides_capabilities` 之后）
- Docs: `docs/api.md:554`、`docs/api.zh-CN.md:555`

**Interfaces:**
- Produces: `MemServer` 私有关联函数 `fn require_supply(on: bool, method: &'static str) -> Result<(), ErrorData>`——`on` 为 false 时返回 `ErrorData::new(ErrorCode::METHOD_NOT_FOUND, method, None)`。

- [ ] **Step 1: 写失败测试**

在 `skills_supply_false_hides_capabilities` 测试之后追加：

```rust
/// skills_supply=false：供给面四方法一律不回答。capability 已不广告，
/// 直接请求也答 method_not_found（-32601；2026-07-28 代际映射 HTTP
/// 404）——rmcp 的 capability 门只拦 skills/*，resources/* 须由
/// handler 自读开关。老代际会话路径同口径（带内 error）。
#[tokio::test]
async fn skills_supply_false_answers_method_not_found_on_all_four_methods() {
    let fx = authed_fixture_supply("default", false);
    let id = seed_row(
        &fx.lt,
        MemoryType::Procedural,
        "personal:default",
        "供给开关关闭臂样本：直接请求也不得回答（m95offkw）",
        None,
    )
    .await;
    let uri = format!("skill://lingtai-{id}/SKILL.md");
    let auth = format!("Bearer {ADMIN_TOKEN}");
    let calls = [
        ("skills/list", serde_json::json!({})),
        ("skills/get", serde_json::json!({ "uri": uri })),
        ("resources/list", serde_json::json!({})),
        ("resources/read", serde_json::json!({ "uri": uri })),
    ];
    // 无状态路径（2026-07-28 代际）
    for (method, params) in &calls {
        let resp = stateless_rpc(&fx.app, Some(&auth), method, params.clone()).await;
        assert_eq!(
            resp.status(),
            StatusCode::NOT_FOUND,
            "{method}：method_not_found 映射 404"
        );
        let msg = rpc_message(resp).await;
        assert_eq!(
            msg["error"]["code"],
            serde_json::json!(-32601),
            "{method} 应答 method_not_found：{msg}"
        );
        assert!(msg.get("result").is_none(), "{method} 不得带 result：{msg}");
    }
    // 老代际会话路径：initialize → initialized → 逐方法
    let init = mcp_initialize(&fx.app, Some(&auth)).await;
    let sid = init
        .headers()
        .get("mcp-session-id")
        .expect("initialize 应下发会话 id")
        .to_str()
        .expect("会话 id 应为 ASCII")
        .to_string();
    let _ = text_body(init).await;
    let headers: Vec<(String, String)> = vec![
        ("content-type".to_string(), "application/json".to_string()),
        (
            "accept".to_string(),
            "application/json, text/event-stream".to_string(),
        ),
        ("mcp-session-id".to_string(), sid),
        ("authorization".to_string(), auth.clone()),
    ];
    let resp = req(
        &fx.app,
        "POST",
        "/mcp",
        &headers,
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
    )
    .await;
    let _ = text_body(resp).await;
    for (method, params) in &calls {
        let body = serde_json::json!({
            "jsonrpc": "2.0", "id": 2, "method": method, "params": params
        })
        .to_string();
        let resp = req(&fx.app, "POST", "/mcp", &headers, &body).await;
        let msg = rpc_message(resp).await;
        assert_eq!(
            msg["error"]["code"],
            serde_json::json!(-32601),
            "会话路径 {method} 应答 method_not_found：{msg}"
        );
        assert!(
            msg.get("result").is_none(),
            "会话路径 {method} 不得带 result：{msg}"
        );
    }
    // 对照：开关打开时 resources/read 正常供给——拦截来自开关而非夹具
    let fx_on = authed_fixture_supply("default", true);
    let id_on = seed_row(
        &fx_on.lt,
        MemoryType::Procedural,
        "personal:default",
        "供给开关打开对照样本（m95onkw）",
        None,
    )
    .await;
    let resp = stateless_rpc(
        &fx_on.app,
        Some(&auth),
        "resources/read",
        serde_json::json!({ "uri": format!("skill://lingtai-{id_on}/SKILL.md") }),
    )
    .await;
    let msg = rpc_message(resp).await;
    assert!(
        msg.get("error").is_none(),
        "对照臂 resources/read 应成功：{msg}"
    );
    assert_eq!(
        msg["result"]["contents"][0]["uri"],
        format!("skill://lingtai-{id_on}/SKILL.md")
    );
}
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test -p lingtai-server --test mcp_stateless skills_supply_false_answers_method_not_found_on_all_four_methods`
Expected: FAIL——前两个（`skills/*`）已 404，卡在 `resources/list`：`left: 200, right: 404`。

- [ ] **Step 3: 实现**

`lingtai-mcp/src/lib.rs` 的 `rmcp::model::{…}` 导入块里加上 `ErrorCode`：

```rust
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, ErrorCode, ErrorData, GetSkillRequestParams,
    GetSkillResult, Implementation, ListResourcesResult, ListSkillsResult, PaginatedRequestParams,
    ProtocolVersion, ReadResourceRequestParams, ReadResourceResponse, ReadResourceResult,
    Resource, ResourceContents, ServerCapabilities, ServerConfig, Skill, SkillFrontmatter,
    SkillResource, SkillResources,
};
```

在 `impl MemServer { … }` 块里（`pub skills_supply: bool` 字段所在的那个，`with_defaults` 旁边）加关联函数：

```rust
    /// 供给开关门（[`Self::list_skills`] 等四方法入口）：`skills_supply=false`
    /// 时统一答 method_not_found——capability 已不广告，没广告就不得
    /// 回答。rmcp 的 capability 门只认 skills/*，resources/* 靠这里。
    fn require_supply(on: bool, method: &'static str) -> Result<(), ErrorData> {
        if on {
            Ok(())
        } else {
            Err(ErrorData::new(ErrorCode::METHOD_NOT_FOUND, method, None))
        }
    }
```

四个方法（`list_skills`、`get_skill`、`list_resources`、`read_resource`）的第一行各插一句，方法名分别是 `"skills/list"`、`"skills/get"`、`"resources/list"`、`"resources/read"`：

```rust
        Self::require_supply(self.skills_supply, "resources/list")?;
```

并给 `get_info` 上方那段 capability 注释（`// skills_supply=true 时条件广告 skills` 起两行）末尾补一句：

```rust
    // 关闭时四方法另在 handler 入口答 method_not_found（require_supply）
    // ——rmcp 的 capability 门只拦 skills/*。
```

- [ ] **Step 4: 跑测试确认通过**

Run: `cargo test -p lingtai-server --test mcp_stateless skills_supply`
Expected: PASS（`skills_supply_false_answers_method_not_found_on_all_four_methods`、`skills_supply_false_hides_capabilities`、`skills_supply_clamps_to_100_newest`、`skills_supply_skips_oversized_skill_md`、`skills_supply_empty_face` 全过）。

如果 handler 返回的 -32601 在这个 rmcp 版本上映射出的 HTTP 状态不是 404（比如 200 + 带内 error），把断言改成实际状态、在账本 §八记下实际映射——契约是「不出 result、答 -32601」，状态码是它的外显。

再跑 `crates/lingtai-mcp` 与 `lingtai-server` 的全部 MCP 面测试确认 `skills_supply=true` 的路径没被波及：
Run: `cargo test -p lingtai-mcp && cargo test -p lingtai-server --test mcp_stateless --test mcp_identity`
Expected: 全绿。

- [ ] **Step 5: 文档随动**

`docs/api.md` 第 554 行里把：

```text
`false` withdraws the capability advertisement — skills / resources / list_changed / subscribe — and `skills/list` / `skills/get` then answer method-not-found; `resources/list` and `resources/read` are **not** withdrawn: their handlers do not read the switch and keep serving the skill resources to a caller that asks for them directly.
```

改成：

```text
`false` withdraws the capability advertisement — skills / resources / list_changed / subscribe — and all four methods (`skills/list` / `skills/get` / `resources/list` / `resources/read`) then answer `method_not_found` (-32601; HTTP 404 on the 2026-07-28 generation), whether the caller saw them advertised or asks directly.
```

`docs/api.zh-CN.md` 第 555 行里把：

```text
`false` 撤下 capability 广告——skills / resources / list_changed / subscribe——此后 `skills/list` / `skills/get` 答 method-not-found；`resources/list` 与 `resources/read` **不撤**：它们的 handler 不读该开关，调用方直接请求时照常供给 skill 资源。
```

改成：

```text
`false` 撤下 capability 广告——skills / resources / list_changed / subscribe——此后四方法（`skills/list` / `skills/get` / `resources/list` / `resources/read`）一律答 `method_not_found`（-32601；2026-07-28 代际映射 HTTP 404），不论调用方是否见过广告、是否直接请求。
```

- [ ] **Step 6: 提交**

```bash
/usr/bin/git add crates/lingtai-mcp/src/lib.rs crates/lingtai-server/tests/mcp_stateless.rs docs/api.md docs/api.zh-CN.md
/usr/bin/git commit -m "fix: skills_supply=false 时 resources/list 与 resources/read 也答 method_not_found

- 四个供给方法入口统一过 require_supply：capability 不广告即不回答（rmcp 的 capability 门只拦 skills/*，resources/* 此前直接请求照常出数据）
- 测试锁两条协议路径（无状态 2026-07-28 → 404 + -32601；旧代际会话 → 带内 -32601）与开关打开的对照臂
- docs/api.md 中英同步

Refs: docs/specs/2026-12-12-code-audit-fixes.md"
```

---

### Task 4: 别名拆链校验归属

**Files:**
- Modify: `crates/lingtai-server/src/api/entities.rs:434-491`（`entity_alias_delete`）
- Test: `crates/lingtai-server/tests/entities_admin.rs`（`entities_admin_alias_add_delete_and_events`）
- Docs: `docs/api.md:313`、`docs/api.zh-CN.md:314`

**Interfaces:**
- Consumes: 既有 `StoreBackend::resolve_entity_alias(&alias, &scope) -> anyhow::Result<Option<String>>`（入参自动归一，与 `unlink_entity_alias` 同口径）。

- [ ] **Step 1: 写失败测试**

在 `entities_admin_alias_add_delete_and_events` 里，「拆链 404 双向」那段之后、「往返重链」注释之前插入：

```rust
    // 拆链校验归属：别名挂在同 scope 的别的 canonical id 上（zed-editor
    // → zed）→ 以 postgresql 的名义拆答 404，别名原样保留、不落事件
    let resp = send(
        &app,
        "DELETE",
        &format!("/api/entities/{e_pg}/aliases/zed-editor?scope=personal:default"),
        None,
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        lt.store
            .resolve_entity_alias("zed-editor", "personal:default")
            .await
            .unwrap()
            .as_deref(),
        Some(e_zed.as_str()),
        "越归属拆链不得动别名"
    );
    let evs = lt
        .store
        .list_events_by_kind("entities.alias_unlinked", 10)
        .await
        .unwrap();
    assert_eq!(evs.len(), 1, "越归属拆链不落事件：{evs:?}");

```

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test -p lingtai-server --test entities_admin entities_admin_alias_add_delete_and_events`
Expected: FAIL——`越归属拆链不得动别名`（现状 204 且别名被删，`left: None`）。

- [ ] **Step 3: 实现**

`entity_alias_delete` 里，在「实体不在 scope → 404」那个 `if !found { … }` 块之后、`let removed = …` 之前插入：

```rust
    // 归属校验：别名须链到路径 id——同 scope 内挂在别的 canonical id
    // 上的别名不得被顺手拆掉
    let owner = match st.lt.store.resolve_entity_alias(&alias, &scope).await {
        Ok(v) => v,
        Err(e) => return error_response(e),
    };
    if owner.as_deref() != Some(id.as_str()) {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({
                "error": format!(
                    "alias {alias:?} not linked to entity {id:?} in scope {scope}"
                )
            })),
        )
            .into_response();
    }
```

把该处理器的 rustdoc 换成：

```rust
/// `DELETE /api/entities/{id}/aliases/{alias}?scope=`：拆链（Admin
/// 门——拆误合并是破坏性纠错）。先校验归属：别名须在 scope 内链到
/// 路径 `{id}`——实体不在 scope / 别名不在 scope / 别名归属别的实体
/// 三种情形同答 404，零删除零事件。拆链只动旁表行，entities 本体与
/// relations 不动；事件 `entities.alias_unlinked`。响应 204（users
/// DELETE 同款先例）。
```

- [ ] **Step 4: 跑测试确认通过**

Run: `cargo test -p lingtai-server --test entities_admin`
Expected: PASS（全文件）。

- [ ] **Step 5: 文档随动**

`docs/api.md` 第 313 行里把：

```text
unlink, `204`; the row is deleted by `(scope, alias)` — the path `{id}` is only existence-checked in the scope, not verified as the alias's owner, so an alias linked to another canonical id in the same scope is removed too; unknown entity / alias not found in the scope → 404;
```

改成：

```text
unlink, `204`; ownership is checked first — the alias must be linked to the path `{id}` in the scope, so an alias linked to another canonical id is left untouched; entity not in the scope / alias not in the scope / alias owned by another entity all answer 404 with nothing removed and no event;
```

`docs/api.zh-CN.md` 第 314 行里把：

```text
拆链，`204`；删除按 `(scope, alias)` 进行——路径 `{id}` 只做 scope 内存在性预检、不校验它是否为该别名的归属方，所以同 scope 内挂在别的 canonical id 上的别名同样会被删；实体未知 / 别名不在该 scope → 404；
```

改成：

```text
拆链，`204`；先校验归属——别名须在 scope 内链到路径 `{id}`，挂在别的 canonical id 上的别名原样保留；实体不在 scope / 别名不在 scope / 别名归属别的实体三种情形同答 404，零删除、零事件；
```

- [ ] **Step 6: 提交**

```bash
/usr/bin/git add crates/lingtai-server/src/api/entities.rs crates/lingtai-server/tests/entities_admin.rs docs/api.md docs/api.zh-CN.md
/usr/bin/git commit -m "fix: 实体别名拆链校验归属

- DELETE /api/entities/{id}/aliases/{alias} 先解析别名归属，不等于路径 id 答 404（此前只做实体存在性预检，同 scope 内挂在别的 canonical id 上的别名会被顺手删掉）
- 测试锁越归属拆链：404、别名保留、不落事件
- docs/api.md 中英同步

Refs: docs/specs/2026-12-12-code-audit-fixes.md"
```

---

### Task 5: 个人导出 jsonl 补三个时间字段

**Files:**
- Modify: `crates/lingtai-server/src/api/users.rs:607-625`（`memory_jsonl`）
- Test: `crates/lingtai-server/tests/user_export_purge.rs`（`export_jsonl_kinds_fields_and_headers` 的 memory 分支 + 文件 export 段末尾新增一个测试）
- Docs: `docs/api.md:411`、`docs/api.zh-CN.md:412`

**Interfaces:**
- Consumes: `Memory` 既有字段 `expires_at` / `trigger_at` / `fired_at`（`lingtai_types::model::Memory`）。
- Consumes: `Lingtai::get(&id) -> Result<Option<Memory>>`（门面按 id 直取，测试基准用）。
- Produces: 个人导出 jsonl 的 `kind=memory` 行新增三键（additive）。

- [ ] **Step 1: 写失败测试**

`export_jsonl_kinds_fields_and_headers` 里 `Some("memory") => {` 分支，在 `assert!(v["last_accessed_at"].is_null());` 之后加：

```rust
                // 时间三字段随行（普通行为 null）
                for k in ["expires_at", "trigger_at", "fired_at"] {
                    assert!(
                        v.get(k).is_some_and(serde_json::Value::is_null),
                        "memory 行应含 {k} 键（普通行为 null）：{v}"
                    );
                }
```

在 `// ---- export ----` 段的末尾（`export_jsonl_kinds_fields_and_headers` 之后）新增：

```rust
/// 个人导出 jsonl 的 memory 行带全时间三字段（`expires_at` / `trigger_at`
/// / `fired_at`）：设值的行原值随行（与库内读回一致），普通行键在场且
/// 为 null。
#[tokio::test]
async fn export_jsonl_memory_rows_carry_time_fields() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let _u1 = create_user_token(&app, BOOTSTRAP, "u1").await;
    let _plain = seed_mem(&lt, "personal:u1", "普通行", MemoryStatus::Active).await;
    let ttl = lt
        .add(NewMemory {
            type_: MemoryType::Episodic,
            scope: "personal:u1".into(),
            title: None,
            body: "带到期与触发行的正文".into(),
            confidence: 0.5,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            expires_at: Some("2027-01-01T00:00:00Z".into()),
            trigger_at: Some("2026-12-20T09:00:00Z".into()),
            fired_at: Some("2026-12-20T09:00:01Z".into()),
        })
        .await
        .unwrap()
        .id;
    // 库内读回做基准（时间字段可能被归一化，不拿字面量比）
    let stored = lt.get(&ttl).await.unwrap().expect("播种行应在库");

    let (status, _headers, bytes) =
        raw_req(&app, "GET", "/api/users/u1/export", Some(BOOTSTRAP), "").await;
    assert_eq!(status, StatusCode::OK);
    let text = String::from_utf8(bytes).unwrap();
    let rows: Vec<serde_json::Value> = text
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .filter(|v: &serde_json::Value| v["kind"] == "memory")
        .collect();
    assert_eq!(rows.len(), 2, "{text}");
    for v in &rows {
        for k in ["expires_at", "trigger_at", "fired_at"] {
            assert!(v.get(k).is_some(), "memory 行应含 {k} 键：{v}");
        }
        if v["id"] == ttl.as_str() {
            assert_eq!(v["expires_at"], serde_json::json!(stored.expires_at), "{v}");
            assert_eq!(v["trigger_at"], serde_json::json!(stored.trigger_at), "{v}");
            assert_eq!(v["fired_at"], serde_json::json!(stored.fired_at), "{v}");
            assert!(!v["expires_at"].is_null(), "设值行不得被导成 null");
        } else {
            assert!(
                ["expires_at", "trigger_at", "fired_at"]
                    .iter()
                    .all(|k| v[*k].is_null()),
                "普通行时间三字段为 null：{v}"
            );
        }
    }
}
```


- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test -p lingtai-server --test user_export_purge export_jsonl`
Expected: FAIL——`memory 行应含 expires_at 键（普通行为 null）`。

- [ ] **Step 3: 实现**

`memory_jsonl` 在 `"sources": m.sources,` 之后加三行，并改 rustdoc：

```rust
/// memory 行 → jsonl JSON 对象（`kind` + [`Memory`] 全字段；`type_`/`title`
/// 等 wire 名沿模型 snake_case，`last_accessed_at` null 直出）。
fn memory_jsonl(m: &Memory) -> serde_json::Value {
    serde_json::json!({
        "kind": "memory",
        "id": m.id,
        "type": m.type_.as_str(),
        "scope": m.scope,
        "title": m.title,
        "body": m.body,
        "confidence": m.confidence,
        "status": m.status.as_str(),
        "tags": m.tags,
        "sources": m.sources,
        "expires_at": m.expires_at,
        "trigger_at": m.trigger_at,
        "fired_at": m.fired_at,
        "created_at": m.created_at,
        "modified_at": m.modified_at,
        "last_accessed_at": m.last_accessed_at,
    })
}
```

- [ ] **Step 4: 跑测试确认通过**

Run: `cargo test -p lingtai-server --test user_export_purge`
Expected: PASS（全文件）。

- [ ] **Step 5: 文档随动**

`docs/api.md` 第 411 行里把：

```text
`{"kind":"memory", …}` (12 keys — without `expires_at` / `trigger_at` / `fired_at`)
```

改成：

```text
`{"kind":"memory", …}` (16 keys — `kind` + every `Memory` field, `expires_at` / `trigger_at` / `fired_at` included)
```

`docs/api.zh-CN.md` 第 412 行里把：

```text
`{"kind":"memory", …}`（12 键——不含 `expires_at` / `trigger_at` / `fired_at`）
```

改成：

```text
`{"kind":"memory", …}`（16 键——`kind` + `Memory` 全字段，含 `expires_at` / `trigger_at` / `fired_at`）
```

- [ ] **Step 6: 提交**

```bash
/usr/bin/git add crates/lingtai-server/src/api/users.rs crates/lingtai-server/tests/user_export_purge.rs docs/api.md docs/api.zh-CN.md
/usr/bin/git commit -m "fix: 个人导出 jsonl 的记忆行补 expires_at / trigger_at / fired_at

- memory_jsonl 此前漏三个时间字段（rustdoc 却写全字段），数据主体的到期与提醒信息导不出
- additive：只增键不改既有键
- docs/api.md 中英同步

Refs: docs/specs/2026-12-12-code-audit-fixes.md"
```

---

### Task 6: 导出面提示「底账不受范围过滤」

**Files:**
- Modify: `crates/lingtai-server/src/api/export.rs:80-92`（文件头）
- Modify: `crates/lingtai-server/static/js/export.js:26-29`（勾选框）、`crates/lingtai-server/static/js/i18n.js`（中英两张表各加一键）
- Test: `crates/lingtai-server/tests/export.rs`（`export_with_transcripts_truncation`）
- Docs: `docs/api.md:346`、`docs/api.zh-CN.md:347`

**Interfaces:**
- Produces: i18n 键 `exp.t0.hint`（export.js 唯一消费点）；文件头 transcripts 行在附带底账时后缀 `（全部 owner，不受 scope 过滤）`。

- [ ] **Step 1: 写失败测试**

`export_with_transcripts_truncation` 末尾追加：

```rust
    // 带范围过滤 + 附带底账：文件头明示底账跨全部 owner、不受范围过滤
    let resp = req(
        &app,
        "GET",
        "/api/export?scope=personal%3Aalice&with_transcripts=1",
        &ui_root(),
        "",
    )
    .await;
    let md = body_string(resp).await;
    assert!(
        md.contains("scope filter: personal:alice"),
        "文档头列出范围：{md}"
    );
    assert!(
        md.contains("transcripts: 1 rows（全部 owner，不受 scope 过滤）"),
        "附带底账时文档头明示跨 owner：{md}"
    );
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test -p lingtai-server --test export export_with_transcripts_truncation`
Expected: FAIL——`附带底账时文档头明示跨 owner`。

- [ ] **Step 3: 实现文件头标注**

`api/export.rs` 里把：

```rust
        transcripts.len(),
        if with_t0 { "" } else { "（未含）" }
```

改成：

```rust
        transcripts.len(),
        if with_t0 {
            "（全部 owner，不受 scope 过滤）"
        } else {
            "（未含）"
        }
```

Run: `cargo test -p lingtai-server --test export`
Expected: PASS（全文件）。

- [ ] **Step 4: 实现页面提示与 i18n 键**

`static/js/export.js` 里把：

```javascript
    <div class="lt-field grow-2"><label>&nbsp;</label>
      <label style="display:flex;gap:8px;align-items:center;height:32px">
        <input type="checkbox" name="with_transcripts" value="1"> ${t("exp.t0")}</label></div>
```

改成：

```javascript
    <div class="lt-field grow-2"><label>&nbsp;</label>
      <label style="display:flex;gap:8px;align-items:center;height:32px">
        <input type="checkbox" name="with_transcripts" value="1"> ${t("exp.t0")}</label>
      <div class="lt-field-hint">${t("exp.t0.hint")}</div></div>
```

`static/js/i18n.js` 中文表 `"exp.t0": "附带会话底账原文",` 之后加一行：

```javascript
    "exp.t0.hint": "底账原文不受上方范围过滤：勾选即附带全部 owner 的会话底账（含其他人的），导出文件可能被转手，请谨慎分享。",
```

英文表 `"exp.t0": "Append raw transcripts",` 之后加一行：

```javascript
    "exp.t0.hint": "Raw transcripts ignore the scope filter above — ticking this appends every owner's transcripts (other people's included). Export files can be passed around; share with care.",
```

- [ ] **Step 5: 跑前端源码守卫**

Run: `cargo test -p lingtai-server --test static_ui`
Expected: PASS（键集对等、唯一、双向引用三道守卫都过）。

- [ ] **Step 6: 浏览器级验证（改了 `static/` 必跑）**

```bash
cd /private/tmp/lt-fix1-wt
export PATH="$HOME/.cargo/bin:/opt/homebrew/bin:$PATH" CARGO_TARGET_DIR=/private/tmp/lt-fix1-target
scripts/ui-verify.sh --build > /tmp/docaudit4/ui-verify-batch2.log 2>&1; echo "ui-verify EXIT=$?" >> /tmp/docaudit4/ui-verify-batch2.log
```

放后台跑（构建可能被系统的二进制校验卡几分钟）。Expected: 日志尾行 `ui-verify EXIT=0`，导出页用例全过。退出码 3 = 工具链缺失（跳过），要如实记进账本。

- [ ] **Step 7: 文档随动**

`docs/api.md` 第 346 行（`/api/export` 行）里把：

```text
so a scope-scoped export still carries every owner's raw transcripts;
```

改成：

```text
so a scope-scoped export still carries every owner's raw transcripts (the export page states this next to the checkbox, and the file header marks the line whenever transcripts are included);
```

`docs/api.zh-CN.md` 第 347 行里把：

```text
故带 scope 的导出仍带每个 owner 的原始会话原文）、
```

改成：

```text
故带 scope 的导出仍带每个 owner 的原始会话原文；导出页在勾选框旁明示这一点，附带底账时文件头同步标注）、
```

- [ ] **Step 8: 提交**

```bash
/usr/bin/git add crates/lingtai-server/src/api/export.rs crates/lingtai-server/static/js/export.js crates/lingtai-server/static/js/i18n.js crates/lingtai-server/tests/export.rs docs/api.md docs/api.zh-CN.md
/usr/bin/git commit -m "fix: 导出面明示会话底账不受范围过滤

- 导出页勾选框下加提示（i18n 键 exp.t0.hint，中英）
- 导出文件头在附带底账时标注「全部 owner，不受 scope 过滤」
- 测试锁文件头标注；浏览器级验证过页面套件

Refs: docs/specs/2026-12-12-code-audit-fixes.md"
```

---
### Task 7: 清空显示名/邮箱落 NULL（双后端）

**Files:**
- Modify: `crates/lingtai-store/src/sqlite/users_auth.rs:78-96`（`update_user_profile`）
- Modify: `crates/lingtai-store/src/pg/users_auth.rs:243-265`（同名方法）
- Modify: `crates/lingtai-store/src/backend/trait_def.rs:1078-1085`（契约 rustdoc）
- Test: `crates/lingtai-store/src/dual_tests/users_auth.rs`（文件末尾）
- Docs: `docs/api.md:405`、`docs/api.zh-CN.md:406`

**Interfaces:**
- Consumes: `StoreBackend::create_user(username, token_hash, is_admin, display_name: Option<&str>) -> Result<String>`、`update_user_profile(&str, Option<&str>, Option<&str>) -> Result<bool>`、`get_user(&str) -> Result<Option<UserRecord>>`（`UserRecord` 有 `display_name` / `email` 两个 `Option<String>` 字段）。
- Produces: `update_user_profile` 语义变化——`Some("")` 落 NULL（两后端同口径）；签名不变。

- [ ] **Step 1: 写失败测试（双后端）**

`dual_tests/users_auth.rs` 末尾追加：

```rust
/// 档案清空语义双后端等价：`Some("")` = 清空落 NULL（读回 `None`，
/// 不存空串）；`None` = 不改；`Some(v)` = 设值。
#[tokio::test]
async fn update_user_profile_clear_stores_null_equivalently() {
    let h = harness().await;
    for (name, b) in &h.cases {
        b.create_user("prof", "hash-prof", false, None)
            .await
            .unwrap();
        b.update_user_profile("prof", Some("显示名"), Some("a@b.c"))
            .await
            .unwrap();
        let row = b.get_user("prof").await.unwrap().expect("[{name}] 档案行在场");
        assert_eq!(row.display_name.as_deref(), Some("显示名"), "[{name}]");
        assert_eq!(row.email.as_deref(), Some("a@b.c"), "[{name}]");

        // 清空：落 NULL，未传字段不动
        assert!(
            b.update_user_profile("prof", Some(""), None).await.unwrap(),
            "[{name}]"
        );
        let row = b.get_user("prof").await.unwrap().unwrap();
        assert_eq!(row.display_name, None, "[{name}] 清空落 NULL，不存空串");
        assert_eq!(row.email.as_deref(), Some("a@b.c"), "[{name}] 未传字段不动");

        // 已清空后再省略该字段：保持 NULL；另一字段清空
        assert!(
            b.update_user_profile("prof", None, Some("")).await.unwrap(),
            "[{name}]"
        );
        let row = b.get_user("prof").await.unwrap().unwrap();
        assert_eq!(row.display_name, None, "[{name}] 省略 = 不改（保持 NULL）");
        assert_eq!(row.email, None, "[{name}] 清空落 NULL");

        // 设值往返
        b.update_user_profile("prof", Some("新名字"), None).await.unwrap();
        let row = b.get_user("prof").await.unwrap().unwrap();
        assert_eq!(row.display_name.as_deref(), Some("新名字"), "[{name}]");
    }
}
```

- [ ] **Step 2: 跑测试确认失败**

```bash
export LINGTAI_TEST_PG_DSN='postgres://lingtai:lingtai@127.0.0.1:15436/lingtai_tantivy'
export LINGTAI_TEST_PGSEARCH_DSN='postgres://lingtai:lingtai@127.0.0.1:15436/lingtai_test'
export LINGTAI_TEST_AGE_DSN='postgres://lingtai:lingtai@127.0.0.1:15436/lingtai_age'
cargo test -p lingtai-store --lib dual_tests::users_auth::update_user_profile_clear_stores_null_equivalently -- --nocapture
```

Expected: FAIL——两后端都在 `[name] 清空落 NULL，不存空串`（`left: Some("")`）。PG 臂若因 DSN 没设而跳过，日志里是 `skip-warn`，要补上环境再跑。

- [ ] **Step 3: 实现**

`sqlite/users_auth.rs` 的 `update_user_profile` 改成：

```rust
    /// 用户档案更新（v24）：逐字段独立（None = 不改；Some("") = 清空
    /// 落 NULL；Some(v) = 设值）；返回是否有行（行不存在 Ok(false)，
    /// set_user_admin 同款）。空串落 NULL 与 PG 同口径——不存空串，
    /// 读回即「未设置」。
    pub(crate) fn update_user_profile(
        &self,
        username: &str,
        display_name: Option<&str>,
        email: Option<&str>,
    ) -> anyhow::Result<bool> {
        let conn = self.inner.conn.lock().unwrap();
        let n = conn.execute(
            "UPDATE users SET
               display_name = CASE WHEN ?2 = '' THEN NULL ELSE COALESCE(?2, display_name) END,
               email = CASE WHEN ?3 = '' THEN NULL ELSE COALESCE(?3, email) END
             WHERE username = ?1",
            params![username, display_name, email],
        )?;
        Ok(n > 0)
    }
```

`pg/users_auth.rs` 的同名方法改成：

```rust
    /// 用户档案更新（v24）：逐字段独立（None = 不改；Some("") = 清空
    /// 落 NULL；Some(v) = 设值）；行不存在 → Ok(false)（set_user_admin
    /// 同款）。空串落 NULL 与 sqlite 同口径——不存空串。
    pub(crate) async fn update_user_profile(
        &self,
        username: &str,
        display_name: Option<&str>,
        email: Option<&str>,
    ) -> anyhow::Result<bool> {
        let res = sqlx::query(
            "UPDATE users SET
               display_name = CASE WHEN $2::text = '' THEN NULL ELSE COALESCE($2::text, display_name) END,
               email = CASE WHEN $3::text = '' THEN NULL ELSE COALESCE($3::text, email) END
             WHERE username = $1",
        )
        .bind(username)
        .bind(display_name)
        .bind(email)
        .execute(&self.pool)
        .await
        .context("update user profile")?;
        Ok(res.rows_affected() > 0)
    }
```

`backend/trait_def.rs` 的契约 rustdoc 改成：

```rust
    /// 用户档案更新（v24）：`display_name` / `email` 逐字段独立——
    /// `None` = 不改；`Some("")` = 清空（落 NULL，读回 `None`，不存
    /// 空串——两后端同口径）；`Some(v)` = 设值。行不存在 → `Ok(false)`
    /// （[`Self::set_user_admin`] 同款 bool；REST 404 由调用方前置
    /// get_user 收口）。档案是人读元数据：认证/授权/审计语义均不参与。
```

- [ ] **Step 4: 跑测试确认通过**

Run: 同 Step 2 的命令。
Expected: PASS（sqlite 与 PG 两臂都走完——`--nocapture` 输出里没有 `skip-warn`）。

再跑两个后端的 users 域全量：
Run: `cargo test -p lingtai-store --lib users`
Expected: 全绿。

- [ ] **Step 5: 文档随动**

`docs/api.md` 第 405 行里把：

```text
(an empty string clears the column — stored as `""`, read back as an empty string rather than `null`)
```

改成：

```text
(an empty string clears the column — stored as NULL, read back as `null`)
```

`docs/api.zh-CN.md` 第 406 行里把：

```text
（空串清列——存的是 `""`，读回是空串而非 `null`）
```

改成：

```text
（空串清列——落 NULL，读回 `null`）
```

- [ ] **Step 6: 提交**

```bash
/usr/bin/git add crates/lingtai-store/src/sqlite/users_auth.rs crates/lingtai-store/src/pg/users_auth.rs crates/lingtai-store/src/backend/trait_def.rs crates/lingtai-store/src/dual_tests/users_auth.rs docs/api.md docs/api.zh-CN.md
/usr/bin/git commit -m "fix: 档案清空落 NULL（双后端同口径）

- update_user_profile 的 Some(\"\") 此前经 COALESCE 原样落库成空串，读回是 \"\" 而不是 null（同事姓名表等消费面不回落用户名）
- sqlite / pg 改 CASE WHEN：空串落 NULL
- 双后端等价测试锁清空、省略、设值三态；存量空串行不做迁移，下次保存即归位
- docs/api.md 中英同步

Refs: docs/specs/2026-12-12-code-audit-fixes.md"
```

---

### Task 8: 事件 payload 解码失败时两后端一致（上抛）

**Files:**
- Modify: `crates/lingtai-store/src/sqlite/events.rs:20-59`（`list_events_since`）
- Modify: `crates/lingtai-store/src/backend/trait_def.rs:1060-1063`（契约 rustdoc）
- Test: `crates/lingtai-store/src/sqlite/tests/webhooks_scans.rs`（`webhooks_crud_and_cursor_semantics` 之后）

**Interfaces:**
- Consumes: `SqliteStore::append_event(&NewEvent) -> Result<String>`、`list_events_since(&str, u32) -> Result<Vec<Event>>`；`tmp_store()` 夹具；裸 SQL 经 `s.inner.conn.lock()`。
- Produces: `list_events_since` 在 SQLite 上遇坏 payload 由「折成 Null」改为 `Err`（PG 侧现状已是 `Err`，签名不变）。

- [ ] **Step 1: 写失败测试**

```rust
/// 游标读事件的 payload 解码失败上抛（fail-closed，与 PG 侧同口径）：
/// 脏行不得静默折成 Null 混进投递面。游标越过脏行后干净行照常可读。
#[test]
fn list_events_since_propagates_malformed_payload() {
    let t = tmp_store();
    let s = &t.store;
    let clean = s
        .append_event(&NewEvent {
            kind: "k.ok".into(),
            actor: "u".into(),
            payload: serde_json::json!({ "x": 1 }),
        })
        .unwrap();
    // 直插一条坏 payload（ULID 字典序在 clean 之后；append_event 自己
    // 写不出坏值，脏行只可能来自外部改库）
    let dirty = "01ZZZZZZZZZZZZZZZZZZZZZZZ9";
    {
        let c = s.inner.conn.lock().unwrap();
        c.execute(
            "INSERT INTO events (id, kind, actor, payload, at) VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![dirty, "k.dirty", "u", "{not json", "2026-12-12T00:00:00.000000000Z"],
        )
        .unwrap();
    }
    let err = s.list_events_since("", 10).unwrap_err();
    let msg = format!("{err:#}");
    assert!(msg.contains("decode event payload"), "{msg}");
    assert!(msg.contains(dirty), "报错须指名脏行 id：{msg}");
    // 干净行本身没问题：游标停在脏行之前时照常可读
    let before = s.list_events_since("", 1).unwrap();
    assert_eq!(before.len(), 1);
    assert_eq!(before[0].id, clean);
    // 越过脏行之后照常
    assert!(s.list_events_since(dirty, 10).unwrap().is_empty());
}
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test -p lingtai-store --lib webhooks_scans::list_events_since_propagates_malformed_payload`
Expected: FAIL——`called Result::unwrap_err() on an Ok value`（现状坏行折成 `payload: null` 返回）。

- [ ] **Step 3: 实现**

`sqlite/events.rs` 的 `list_events_since` 里把：

```rust
            let payload = payload
                .and_then(|p| serde_json::from_str(&p).ok())
                .unwrap_or(serde_json::Value::Null);
```

改成：

```rust
            let payload = match payload {
                Some(p) => serde_json::from_str(&p)
                    .with_context(|| format!("decode event payload for id {id}"))?,
                None => serde_json::Value::Null,
            };
```

把它的 rustdoc 换成：

```rust
    /// 游标增量读事件（投递面）：`id > after_id ORDER BY id ASC LIMIT n`
    /// ——ULID 时间有序走 PK 索引；空串 after_id = 从头。payload TEXT 解码
    /// 回 JSON 值（同 [`Self::list_events_by_kind`]；NULL → Null；解码
    /// 失败上抛——fail-closed，与 PG 侧同口径，脏行不静默混进投递面）。
```

`backend/trait_def.rs` 里 `list_events_since` 的 rustdoc 末尾补一句，改成：

```rust
    /// 游标增量读事件（投递面）：`id > after_id ORDER BY id ASC LIMIT n`
    /// ——ULID 时间有序走 PK 索引免新索引；`after_id` 空串 = 从头（游标
    /// 初值非空的常态订阅不会走到；空库新建即空串起步）。payload 解码
    /// 失败按错误上抛（fail-closed，同 [`Self::list_events_by_kind`]）。
```

如果编译报 `with_context` 找不到，在函数体开头加一行 `use anyhow::Context as _;`。

- [ ] **Step 4: 跑测试确认通过**

Run: `cargo test -p lingtai-store --lib events`
Expected: PASS（新测试 + 既有 events / webhooks 用例）。

- [ ] **Step 5: 提交**

```bash
/usr/bin/git add crates/lingtai-store/src/sqlite/events.rs crates/lingtai-store/src/backend/trait_def.rs crates/lingtai-store/src/sqlite/tests/webhooks_scans.rs
/usr/bin/git commit -m "fix: SQLite 事件 payload 解码失败上抛，与 PG 同口径

- list_events_since 此前把坏 payload 静默折成 Null（PG 列为 JSONB 不可能存坏值，遇错即上抛），两后端不一致
- 改为上抛并指名脏行 id；脏行只可能来自外部改库，出现后投递游标停在该行并每轮报错（有意的响亮失败）
- 契约 rustdoc 写明 fail-closed

Refs: docs/specs/2026-12-12-code-audit-fixes.md"
```

---

### Task 9: `-p` 守卫精确化（双后端）

**Files:**
- Modify: `crates/lingtai-search/src/index.rs:513-523`（`indexable` 与其 rustdoc；438-448 的类型级说明）
- Modify: `crates/lingtai-store/src/pg/retrieval.rs:460-463`、`:483`（SQL 谓词与 rustdoc）
- Modify: `crates/lingtai-store/src/backend/trait_def.rs:703`、`crates/lingtai-memory/src/hooks.rs:27`（说明注释）
- Test: `crates/lingtai-search/src/index.rs`（守卫测试旁）、`crates/lingtai-store/src/dual_tests/retrieval.rs`（`transcript_bm25_native_equivalent_across_backends` 的 pg_search 段）

**Interfaces:**
- Produces: `TranscriptIndexer::indexable` 的键域判定收窄为「`-p` + 恰三位 ASCII 数字 + 结尾或 `-`」；PG 谓词同步为 `session_id !~ '-p[0-9]{3}(-|$)'`。签名不变。

- [ ] **Step 1: 写失败测试（Rust 侧）**

`index.rs` 的 `transcript_indexer_rebuild_guards_and_delete_removes_target` 之后追加：

```rust
    /// `-p` 守卫只认 PDF 分块键域：`-p` + 恰三位 ASCII 数字 + 结尾或
    /// `-`。键名里「横线后接 p」的普通会话（插件名、版本号等）不得被
    /// 误排除。
    #[test]
    fn transcript_index_guard_matches_pdf_block_key_only() {
        let base = |sid: &str| TranscriptRecord {
            id: format!("id-{sid}"),
            at: "2026-01-01T00:00:00Z".into(),
            owner: "o".into(),
            machine: "m".into(),
            project: "p".into(),
            session_id: sid.into(),
            agent: "a".into(),
            content: "段正文包含蓝绿发布关键词".into(),
            purged_at: None,
            untrusted: false,
        };
        for sid in ["docs-p001", "docs-readme-p001-w001", "a-b-p123-w002"] {
            assert!(
                !TranscriptIndexer::indexable(&base(sid)),
                "{sid} 属 docs 键域，不进索引"
            );
        }
        for sid in [
            "s-w001",
            "my-plugin-w001",
            "guide-p1-w001",
            "guide-p12-w001",
            "setup-p1234-w001",
            "release-v2-p100notes-w001",
        ] {
            assert!(
                TranscriptIndexer::indexable(&base(sid)),
                "{sid} 是普通会话键，照常进索引"
            );
        }
    }
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test -p lingtai-search --lib transcript_index_guard_matches_pdf_block_key_only`
Expected: FAIL——`my-plugin-w001 是普通会话键，照常进索引`。

- [ ] **Step 3: 实现守卫**

`index.rs` 的 `indexable` 及其 rustdoc 换成：

```rust
    /// 索引守卫纯函数（双形态与 PG WHERE 共用同一语义）：
    /// `untrusted` 段不进索引（不可信会话不进**检索召回**，
    /// 隔离面与 encode 门同位但语义独立）；docs 键域段（PDF 分块键
    /// `is_pdf_block_key`）不进索引（docs 检索走文档摄取自身的
    /// 记忆化通道，不占会话段召回）。与 PG 谓词
    /// `session_id !~ '-p[0-9]{3}(-|$)'` 同义。
    pub fn indexable(t: &TranscriptRecord) -> bool {
        !t.untrusted && !is_pdf_block_key(&t.session_id)
    }
```

在 `impl TranscriptIndexer { … }` 块之后（模块级）加：

```rust
/// PDF 分块键域判定：`-p` + 恰三位 ASCII 数字 + 结尾或 `-`（块序入键
/// 的形态是 `{键}-pNNN`，窗段是 `{键}-pNNN-wNNN`）。只认这一形态——
/// 键名里别处出现「横线后接 p」（如 `my-plugin-w001`）是普通会话键。
fn is_pdf_block_key(session_id: &str) -> bool {
    let mut rest = session_id;
    while let Some((_, tail)) = rest.split_once("-p") {
        let digits: String = tail.chars().take(3).collect();
        let after = &tail[digits.len()..];
        if digits.len() == 3
            && digits.bytes().all(|b| b.is_ascii_digit())
            && (after.is_empty() || after.starts_with('-'))
        {
            return true;
        }
        rest = tail;
    }
    false
}
```

`index.rs` 类型级说明（「**索引守卫**」一段）里把：

```rust
/// **索引守卫**（语义单点 = [`Self::indexable`]）：`untrusted`
/// 段与 docs 键域段（`session_id` 含 `-p` 分量，如 PDF 分块 `-pNNN`）
/// 默认不进索引——隔离的是检索召回不是删除（读面/溯源照常）。写入双口
/// （[`Self::add`]/[`Self::rebuild`]）同一守卫；PG 侧 WHERE 守卫
/// （`untrusted = FALSE AND session_id NOT LIKE '%-p%'`）与本纯函数
```

改成：

```rust
/// **索引守卫**（语义单点 = [`Self::indexable`]）：`untrusted`
/// 段与 docs 键域段（PDF 分块键 `…-pNNN` / `…-pNNN-wNNN`）默认不进
/// 索引——隔离的是检索召回不是删除（读面/溯源照常）。写入双口
/// （[`Self::add`]/[`Self::rebuild`]）同一守卫；PG 侧 WHERE 守卫
/// （`untrusted = FALSE AND session_id !~ '-p[0-9]{3}(-|$)'`）与本纯函数
```

Run: `cargo test -p lingtai-search --lib transcript_index`
Expected: PASS（新测试 + 既有守卫测试）。

- [ ] **Step 4: 写失败测试（PG 侧）**

`dual_tests/retrieval.rs` 的 `transcript_bm25_native_equivalent_across_backends` 里，`assert!(!ids.contains(&other.id.as_str()), "owner 过滤排除他人段");` 之后插入：

```rust
        // 守卫精确化：键名里「横线后接 p」但不是三位数字块序的普通
        // 会话键，不得被 `%-p%` 粗匹配误排除
        let dashed = pgs
            .upsert_transcript_tristate_timed(
                &nt_owner("o1", "guide-my-plugin-w001", "dashkw 会话键名含横线 p 的普通段"),
                None,
            )
            .await
            .unwrap()
            .record;
        let r = pgs.transcript_bm25_native("dashkw", "o1", 5).await;
        let hits = r.unwrap().unwrap();
        assert_eq!(
            hits.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(),
            vec![dashed.id.as_str()],
            "-p + 非三位数字的键名不在 docs 键域，照常可检"
        );
```

- [ ] **Step 5: 跑测试确认失败**

```bash
export LINGTAI_TEST_PG_DSN='postgres://lingtai:lingtai@127.0.0.1:15436/lingtai_tantivy'
export LINGTAI_TEST_PGSEARCH_DSN='postgres://lingtai:lingtai@127.0.0.1:15436/lingtai_test'
export LINGTAI_TEST_AGE_DSN='postgres://lingtai:lingtai@127.0.0.1:15436/lingtai_age'
cargo test -p lingtai-store --lib transcript_bm25_native_equivalent_across_backends -- --nocapture
```

Expected: FAIL——`left: []`（现状 `NOT LIKE '%-p%'` 把这条也排除了）。输出里不能有 `skip-warn: LINGTAI_TEST_PGSEARCH_DSN 未设置`。

- [ ] **Step 6: 实现 PG 谓词**

`pg/retrieval.rs` 的 SQL 里把：

```sql
               AND session_id NOT LIKE '%-p%'
```

改成：

```sql
               AND session_id !~ '-p[0-9]{3}(-|$)'
```

同文件 rustdoc 里把：

```rust
    /// `session_id NOT LIKE '%-p%'`（docs 键域排除；占位段行 session_id
```

改成：

```rust
    /// `session_id !~ '-p[0-9]{3}(-|$)'`（docs 键域排除——PDF 分块键
    /// `-p` + 恰三位数字，与 Rust 侧 `is_pdf_block_key` 同义；占位段行 session_id
```

`backend/trait_def.rs` 里把：

```rust
    /// 守卫（`untrusted = FALSE AND session_id NOT LIKE '%-p%'`）
```

改成：

```rust
    /// 守卫（`untrusted = FALSE AND session_id !~ '-p[0-9]{3}(-|$)'`）
```

`crates/lingtai-memory/src/hooks.rs` 里把：

```rust
    /// 段可索引守卫：untrusted / docs 键域（`session_id` 含 `-p` 分量）
```

改成：

```rust
    /// 段可索引守卫：untrusted / docs 键域（PDF 分块键 `…-pNNN`）
```

- [ ] **Step 7: 跑测试确认通过**

Run: 同 Step 5 的命令。
Expected: PASS。

Run: `cargo test -p lingtai-search`
Expected: 全绿。

- [ ] **Step 8: 提交**

```bash
/usr/bin/git add crates/lingtai-search/src/index.rs crates/lingtai-store/src/pg/retrieval.rs crates/lingtai-store/src/backend/trait_def.rs crates/lingtai-memory/src/hooks.rs crates/lingtai-store/src/dual_tests/retrieval.rs
/usr/bin/git commit -m "fix: 段索引的 -p 守卫只认 PDF 分块键域

- 此前 contains(\"-p\") / NOT LIKE '%-p%' 是子串粗匹配，键名里「横线后接 p」的普通会话（如 my-plugin-w001）被整段排除出召回
- 改为只排除 -p + 恰三位数字 + 结尾或 -（PDF 块序入键形态）；PG 改正则，Rust 与 SQL 同义
- 段索引启动时全量重建，重启后此前被误排除的段自动入索引
- 单测 + pg_search 真库用例锁边界

Refs: docs/specs/2026-12-12-code-audit-fixes.md"
```

---

### Task 10: scope 含逗号拒写

**Files:**
- Modify: `crates/lingtai-types/src/model.rs:167-195`（`NewMemory::validate`）
- Test: `crates/lingtai-types/src/model.rs`（`new_memory_accepts_project_scope` 之后）、`crates/lingtai-server/tests/serve.rs`（`api_roundtrip` 之后）
- Docs: `docs/api.md:67`、`docs/api.zh-CN.md:67`

**Interfaces:**
- Produces: `NewMemory::validate` 新增一条失败形态——scope 含 `,` → `CoreError::Invalid("scope must not contain ',' (the scope= filter splits on commas), got {:?}")`。既有「前缀不对」的文案不变。

- [ ] **Step 1: 写失败测试（类型层 + REST 层）**

`model.rs` 的 `new_memory_accepts_project_scope` 之后追加：

```rust
    /// scope 含逗号拒写：逗号是查询面 `scope=` 的多值分隔符，带逗号的
    /// 行落库后无法被单值过滤命中——校验给专名文案（与「前缀不对」
    /// 的文案区分开）。
    #[test]
    fn new_memory_rejects_scope_with_comma() {
        let m = NewMemory {
            type_: MemoryType::Semantic,
            scope: "team:eng,ops".into(),
            title: None,
            body: "连接池耗尽用 pgbouncer 缓解。".into(),
            confidence: 0.5,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
        };
        let err = m.validate().unwrap_err();
        assert!(
            matches!(&err, CoreError::Invalid(s) if s.contains("scope must not contain ','")),
            "{err:?}"
        );
        // 多段子 scope 的冒号分隔不受影响
        let ok = NewMemory {
            scope: "personal:alice:lingtai".into(),
            ..m
        };
        assert!(ok.validate().is_ok());
    }
```

`tests/serve.rs` 的 `api_roundtrip` 之后追加：

```rust
/// scope 含逗号拒写：400 + 专名文案（查询面 `scope=` 按逗号切分，
/// 带逗号的行无法被单值过滤命中）。
#[tokio::test]
async fn memory_scope_with_comma_rejected() {
    let dir = DataDir::new();
    let app = build_router(test_state(dir.path()));
    let resp = post_json(
        &app,
        "/api/memories",
        r#"{"type":"feedback","body":"回答一律用中文","scope":"team:eng,ops"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let v: serde_json::Value =
        serde_json::from_str(&body_string(resp.into_body()).await).unwrap();
    assert!(
        v["error"]
            .as_str()
            .is_some_and(|s| s.contains("scope must not contain ','")),
        "400 文案须点明逗号：{v}"
    );
}
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test -p lingtai-types new_memory_rejects_scope_with_comma && cargo test -p lingtai-server --test serve memory_scope_with_comma_rejected`
Expected: 两条都 FAIL——`called Result::unwrap_err() on an Ok value` 与 `left: 201, right: 400`。

- [ ] **Step 3: 实现**

`NewMemory::validate` 里，前缀校验的 `if !Self::is_valid_scope(&self.scope) { … }` 块之后插入：

```rust
        // 逗号是查询面 `scope=` 的多值分隔符——带逗号的行落库后无法被
        // 单值过滤命中，落库即拒
        if self.scope.contains(',') {
            return Err(CoreError::Invalid(format!(
                "scope must not contain ',' (the scope= filter splits on commas), got {:?}",
                self.scope
            )));
        }
```

- [ ] **Step 4: 跑测试确认通过**

Run: `cargo test -p lingtai-types && cargo test -p lingtai-server --test serve`
Expected: 全绿。

- [ ] **Step 5: 文档随动**

`docs/api.md` 第 67 行里把：

```text
Validation 400s: a blank `body`, a scope outside the `personal:` / `team:` / `project:` prefixes, a `semantic` / `procedural` body under 10 characters, an unknown `type`:
```

改成：

```text
Validation 400s: a blank `body`, a scope outside the `personal:` / `team:` / `project:` prefixes, a scope containing `,` (the `scope=` filter splits on commas, so such a row could never be matched by a single-value filter; managed team / project codes cannot contain commas either), a `semantic` / `procedural` body under 10 characters, an unknown `type`:
```

`docs/api.zh-CN.md` 第 67 行里把：

```text
校验 400：`body` 空白、scope 不在 `personal:` / `team:` / `project:` 三前缀内、`semantic` / `procedural` 正文不足 10 字符、未知 `type`：
```

改成：

```text
校验 400：`body` 空白、scope 不在 `personal:` / `team:` / `project:` 三前缀内、scope 含逗号（`scope=` 过滤按逗号切分，带逗号的行无法被单值过滤命中；受管团队 / 项目码本身也不含逗号）、`semantic` / `procedural` 正文不足 10 字符、未知 `type`：
```

- [ ] **Step 6: 提交**

```bash
/usr/bin/git add crates/lingtai-types/src/model.rs crates/lingtai-server/tests/serve.rs docs/api.md docs/api.zh-CN.md
/usr/bin/git commit -m "fix: scope 含逗号的写入拒掉

- 逗号是查询面 scope= 的多值分隔符，带逗号的行落库后无法被单值过滤命中；NewMemory::validate 新增拒判与专名文案
- REST 400 + 类型层单测；既有前缀校验文案不变，MCP 工具描述不动
- docs/api.md 中英同步

Refs: docs/specs/2026-12-12-code-audit-fixes.md"
```

---

### Task 11: `config set auth_token` 回显脱敏

**Files:**
- Modify: `crates/lingtai-cli/src/cli/commands/config.rs`（`Set` 分支 + 文件末尾）
- Test: 同文件 `#[cfg(test)]` 模块

**Interfaces:**
- Consumes: `crate::config::settings::mask_secret(&str) -> String`（既有，`config show` 与 login 确认行同源）。

- [ ] **Step 1: 写失败测试**

`config.rs` 末尾追加：

```rust
#[cfg(test)]
mod tests {
    use super::echo_value;

    /// `auth_token` 回显脱敏（尾 4 位可见，与 config show 同源）；
    /// 其余键原值回显。
    #[test]
    fn echo_value_masks_auth_token_only() {
        assert_eq!(echo_value("auth_token", "tok-m8-secret-1234"), "****1234");
        assert_eq!(echo_value("auth_token", "ab"), "**");
        assert_eq!(
            echo_value("server_url", "http://127.0.0.1:8420"),
            "http://127.0.0.1:8420"
        );
    }
}
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test -p lingtai-cli --bin lingtai echo_value_masks_auth_token_only`
Expected: 编译失败——`use super::echo_value` 找不到。

- [ ] **Step 3: 实现**

`config.rs` 顶部导入改成：

```rust
use crate::config::settings::{Settings, mask_secret};
```

`Set` 分支改成：

```rust
        ConfigCommands::Set { key, value } => {
            let mut settings = load(path)?;
            settings.set("client", &key, &value)?;
            save(&settings, path)?;
            println!(
                "{}",
                ctf(
                    "config.set_done",
                    &[("key", &key), ("value", &echo_value(&key, &value))],
                )
            );
        }
```

`load` 函数之前加：

```rust
/// `config set` 回显值：`auth_token` 是凭据——落盘后 `config show` 与
/// login 确认行都脱敏，回显不得把明文打回终端（终端回滚与 shell
/// 日志都留痕）；其余键原值。
fn echo_value(key: &str, value: &str) -> String {
    if key == "auth_token" {
        mask_secret(value)
    } else {
        value.to_string()
    }
}
```

- [ ] **Step 4: 跑测试确认通过**

Run: `cargo test -p lingtai-cli --bin lingtai echo_value_masks_auth_token_only && cargo test -p lingtai-cli --test cli_lang_e2e`
Expected: PASS（既有 e2e 断言的是 `server_url` 的非敏感回显行，不受影响）。

- [ ] **Step 5: 真命令核一眼**

```bash
C=$(mktemp /tmp/lt-cfg-XXXXXX.toml)
"$CARGO_TARGET_DIR/debug/lingtai" config --config "$C" set auth_token tok-smoke-abcd1234
/usr/bin/grep -c "tok-smoke-abcd1234" "$C"
```

Expected: 第一行输出 `已设置 client.auth_token = ****1234`；第二行 `1`（文件里仍是明文全值——脱敏只在回显，不影响落盘）。

- [ ] **Step 6: 提交**

```bash
/usr/bin/git add crates/lingtai-cli/src/cli/commands/config.rs
/usr/bin/git commit -m "fix: config set auth_token 的回显脱敏

- 此前把凭据明文原样打回终端；改走 mask_secret（与 config show、login 确认行同源，尾 4 位可见）
- 只改回显，落盘值不变；非敏感键原值回显

Refs: docs/specs/2026-12-12-code-audit-fixes.md"
```

---
### Task 12: 注释与 CLI help 文案对齐现状

**Files:**
- Modify: `crates/lingtai-cli/src/cli/args.rs`（27、41、108、258、395、409、528-529 行）
- Modify: `crates/lingtai-store/src/pg/mod.rs:193-194`、`crates/lingtai-store/src/dual_tests/pg_connect.rs:971`、`crates/lingtai-store/src/test_support.rs:102`、`:106`、`crates/lingtai-memory/tests/pg_facade.rs:604`、`crates/lingtai-cli/tests/bin_e2e.rs:743`
- Modify: `crates/lingtai-search/src/engine.rs`（向量路注释 1195、`load_candidates` rustdoc 2029-2030）

**Interfaces:**
- Consumes: 无。只改注释与 help 字符串，不改任何代码路径。

- [ ] **Step 1: CLI help 五处**

`args.rs` 逐处替换（左旧右新）：

```text
    /// 本地网关：stdio MCP server + /mcp http 反代
```

→

```text
    /// 本地 MCP 网关：单进程双监听——stdio 与本地 streamable-http（缺省
    ///   127.0.0.1:8421），两面都经 REST 调 serve
```

```text
    /// 记忆域命令组：add / search / get / view / import / export
```

→

```text
    /// 记忆域命令组：add / search / get / view / profile / import / export
```

```text
    /// 设置配置项（server_url | gateway_bind）
```

→

```text
    /// 设置配置项（server_url | gateway_bind | default_user | auth_token |
    ///   shared_cache_dir）
```

`ProfileArgs`、`SkillsArgs`、`DueArgs` 三个结构体里各有一行（共三处，全文替换）：

```text
    /// scope（缺省 personal:default）
```

→

```text
    /// scope（缺省不传 = 不按 scope 过滤，出行级可见范围内的全部）
```

`ViewArgs` 里同样的一行**不动**（`/api/index` 省略 scope 确实落 `personal:default`）。所以不能用全局替换——按结构体名定位，一次改一处。

eval `--pg-dsn` 的说明：

```text
    /// 注意 advisory lock 是实例级：评测期间该 PG 实例上不得有
    /// 其他 lingtai serve（跨 database 也互斥 fail-fast）。
```

→

```text
    /// 守卫 advisory lock 按 database 互斥（同库再起一个 serve 即
    /// fail-fast）；但同实例上并行跑其他全量测试/评测实证会相撞，
    /// 评测期间该 PG 实例宜独占。
```

- [ ] **Step 2: 核对 help 输出**

Run: `cargo build -p lingtai-cli && "$CARGO_TARGET_DIR/debug/lingtai" local --help && "$CARGO_TARGET_DIR/debug/lingtai" config set --help && "$CARGO_TARGET_DIR/debug/lingtai" skills --help && "$CARGO_TARGET_DIR/debug/lingtai" memory --help`
Expected: 四条 help 的新文案都出现；`lingtai memory view --help` 仍是「缺省 personal:default」。

- [ ] **Step 3: 「advisory lock 实例级」七处**

逐处替换（左旧右新）。

`crates/lingtai-store/src/pg/mod.rs`：

```rust
/// 低 32 位取库 OID——advisory lock 的键空间是实例级的，按库派生键
/// 才能让同实例上它库的首启引导互不阻塞、锁滞留的波及面止于本库。
```

→

```rust
/// 低 32 位取库 OID——advisory lock 的键空间按 database 隔离（PG17
/// 实测同实例跨库不互斥），按库派生键只是把同一隔离面写显式；键值不变。
```

`crates/lingtai-store/src/dual_tests/pg_connect.rs`：

```rust
        // 守卫 key 是实例级的，这里取锁会与并行用例互斥造成假红。
```

→

```rust
        // 守卫 key 按 database 互斥：同库的 8 路并发连接取锁仍会
        // 互斥造成假红，这里不取。
```

`crates/lingtai-store/src/test_support.rs`：

```rust
/// （api 副本形态：不取实例级 advisory lock，可与 harness 持锁
```

→

```rust
/// （api 副本形态：不取 advisory 守卫锁，可与 harness 持锁
```

```rust
/// 根因背景：session advisory lock 键固定
/// 且**实例级**（跨库互斥，「换库隔离」不成立）；且 `drop(PgStore)` 后
```

→

```rust
/// 根因背景：session advisory lock 键固定
/// 且**按 database 互斥**（harness 与 pgsearch 段连同一个库，仍互斥）；且 `drop(PgStore)` 后
```

`crates/lingtai-memory/tests/pg_facade.rs`：

```rust
    // 副本连接（不二次取锁不自死锁、不取实例级 advisory lock，与持锁
```

→

```rust
    // 副本连接（不二次取锁不自死锁、不取 advisory 守卫锁，与持锁
```

`crates/lingtai-cli/tests/bin_e2e.rs`：

```rust
/// 目录——M20 实例级互斥铁则：e2e 不碰 PG 矩阵；`[auth.ldap]` 直绑指真
```

→

```rust
/// 目录——M20「e2e 不碰 PG 矩阵」铁则（避开守卫锁与共享测试库的互扰）；`[auth.ldap]` 直绑指真
```

改完扫尾：
Run: `/usr/bin/grep -rn "实例级" crates --include='*.rs'`
Expected: 没有把 advisory lock 说成实例级的命中（别的语义的「实例级」如有，逐条看过再定）。

- [ ] **Step 4: engine.rs 两处状态可见集注释**

向量路注释：

```rust
        // KnnFilter（type/scope + active|pending 可见集）随 knn 下推到后端
```

→

```rust
        // KnnFilter（type/scope + 可见状态集：显式 active/pending 取单状态、
        // 缺省仅 active——pending 默认不可见）随 knn 下推到后端
```

`load_candidates` 的 rustdoc 首句：

```rust
    /// MemFilter → 向量路候选记忆（type/scope 过滤 + active|pending 可见性，
    /// 与 [`Indexer::search`] 的状态语义一致）。type/scope 列表原样
```

→

```rust
    /// MemFilter → 向量路候选记忆（type/scope 过滤 + 状态可见性：显式状态
    /// 取该状态、缺省 active|pending 超集——比 knn 下推面〔缺省仅 active〕
    /// 宽，候选是元数据面，最终可见集由下游过滤收口）。type/scope 列表原样
```

- [ ] **Step 5: 编译与 lint**

Run: `cargo build --workspace --all-targets && cargo clippy --workspace --all-targets -- -D warnings && cargo fmt --all -- --check`
Expected: 全过（只改注释与字符串，不该有任何告警）。

- [ ] **Step 6: 提交**

```bash
/usr/bin/git add crates/lingtai-cli/src/cli/args.rs crates/lingtai-store/src/pg/mod.rs crates/lingtai-store/src/dual_tests/pg_connect.rs crates/lingtai-store/src/test_support.rs crates/lingtai-memory/tests/pg_facade.rs crates/lingtai-cli/tests/bin_e2e.rs crates/lingtai-search/src/engine.rs
/usr/bin/git commit -m "chore: 注释与 CLI help 文案对齐现状

- help：local（已不是 /mcp 反代）、memory 组补 profile、config set 列全五个键、profile/skills/due 的 scope 缺省实为不过滤
- 七处把 advisory lock 说成「实例级」的注释改为按 database 互斥（PG17 实测）
- engine.rs 两处状态可见集注释停在 pending 默认可见的年代，按现行语义改写
- 不动任何代码路径

Refs: docs/specs/2026-12-12-code-audit-fixes.md"
```

---

### Task 13: engine.rs 拆分——六个 stage 方法平移到 engine_stages.rs

**Files:**
- Modify: `crates/lingtai-search/src/engine.rs`（984-1490：`stage_rewrite` 的 rustdoc 起到 `stage_rerank` 的收尾 `}`）
- Modify: `crates/lingtai-search/src/engine/engine_stages.rs`（沿既有先例追加）

**Interfaces:**
- Consumes: 既有 `engine_stages.rs`（`use super::*; impl SearchEngine { pub(super) fn stage_assemble_and_touch … }`）。
- Produces: `stage_rewrite` / `stage_time_bounds` / `stage_channel_dispatch` / `stage_dual_recall` / `stage_fuse` / `stage_rerank` 六个方法改为 `pub(super)`，落在 `engine_stages.rs`；调用点不变（都在 `impl SearchEngine` 内，`Self::…` 解析不受子模块影响）。

- [ ] **Step 1: 定边界**

```bash
cd /private/tmp/lt-fix1-wt
/usr/bin/grep -n "阶段 1（改写）\|async fn stage_rewrite\|fn stage_time_bounds\|async fn stage_channel_dispatch\|async fn stage_dual_recall\|fn stage_fuse\|async fn stage_rerank\|async fn pure_bm25_weighted" crates/lingtai-search/src/engine.rs
```

记下：`START` = `/// 阶段 1（改写）` 那行；`pure_bm25_weighted` 的 rustdoc 首行 = 往上数到第一个非 `    ///` 行的下一行，记作 `DOC_NEXT`；`END` = `DOC_NEXT - 2`（中间隔一个空行）。六段应连续覆盖 START..END。

- [ ] **Step 2: 平移**

用一段 Python 做机械搬运（500 行不手抄）：

```bash
cd /private/tmp/lt-fix1-wt
/usr/bin/git show HEAD:crates/lingtai-search/src/engine.rs > /tmp/docaudit4/engine_before.rs
/opt/homebrew/bin/python3 - <<'PYMOVE'
import io, re
p = "crates/lingtai-search/src/engine.rs"
q = "crates/lingtai-search/src/engine/engine_stages.rs"
lines = io.open(p, encoding="utf-8").read().split("\n")
fn_stage = next(i for i, l in enumerate(lines) if l.startswith("    async fn stage_rewrite("))
start = fn_stage
while lines[start - 1].startswith("    ///"):
    start -= 1
fn_next = next(i for i, l in enumerate(lines) if l.startswith("    async fn pure_bm25_weighted("))
d = fn_next
while lines[d - 1].startswith("    ///"):
    d -= 1
assert lines[d - 1] == "", repr(lines[d - 1])
block = lines[start:d - 1]  # 六个方法连同各自 rustdoc，不含尾随空行
assert block[0].strip() == "/// 阶段 1（改写）" and block[-1] == "    }", (block[0], block[-1])
names = re.compile(r"^    (?:async )?fn (stage_\w+)")
moved = [names.match(l).group(1) for l in block if names.match(l)]
assert moved == [
    "stage_rewrite", "stage_time_bounds", "stage_channel_dispatch",
    "stage_dual_recall", "stage_fuse", "stage_rerank",
], moved
new_block = [re.sub(r"^    (async )?fn (stage_\w+)", r"    pub(super) \1fn \2", l) for l in block]
io.open(p, "w", encoding="utf-8").write("\n".join(lines[:start] + lines[d:]))
dst = io.open(q, encoding="utf-8").read().rstrip("\n")
dst += (
    "\n\n"
    "/// 阶段 1–6（改写 → 时间界 → 通道分发 → 双路召回 → 融合 → 重排）：\n"
    "/// 体自 engine.rs 机械平移，签名不变，仅可见性放宽到 pub(super)。\n"
    "impl SearchEngine {\n" + "\n".join(new_block) + "\n}\n"
)
io.open(q, "w", encoding="utf-8").write(dst)
print("moved", len(block), "lines")
PYMOVE
```

- [ ] **Step 3: 平移等价核验（逐字节）**

```bash
cd /private/tmp/lt-fix1-wt
/opt/homebrew/bin/python3 - <<'PYCHECK'
import io, re
before = io.open("/tmp/docaudit4/engine_before.rs", encoding="utf-8").read().split("\n")
after = io.open("crates/lingtai-search/src/engine.rs", encoding="utf-8").read().split("\n")
stages = io.open("crates/lingtai-search/src/engine/engine_stages.rs", encoding="utf-8").read().split("\n")
fn_stage = next(i for i, l in enumerate(before) if l.startswith("    async fn stage_rewrite("))
start = fn_stage
while before[start - 1].startswith("    ///"):
    start -= 1
fn_next = next(i for i, l in enumerate(before) if l.startswith("    async fn pure_bm25_weighted("))
d = fn_next
while before[d - 1].startswith("    ///"):
    d -= 1
n = d - 1 - start
assert before[:start] + before[d:] == after, "engine.rs 在被搬走的块之外还有差异"
plain = [re.sub(r"^    pub\(super\) ((?:async )?fn stage_)", r"    \1", l) for l in stages]
i = next(i for i, l in enumerate(plain) if l.strip().startswith("/// 阶段 1（改写）："))
assert plain[i:i + n] == before[start:d - 1], "engine_stages.rs 里的块与原文不一致"
print("MOVE-EQUIV ok:", n, "lines")
PYCHECK
```

Expected: `MOVE-EQUIV ok: 485 lines`（实测值；`cargo fmt` 会把 `stage_time_bounds` 的签名折成四行，是平移后唯一的格式差异）。

- [ ] **Step 4: 格式化、编译、测试**

Run: `cargo fmt --all && cargo build -p lingtai-search --all-targets && cargo test -p lingtai-search && cargo clippy -p lingtai-search --all-targets -- -D warnings`
Expected: 全过。

Run: `wc -l crates/lingtai-search/src/engine.rs crates/lingtai-search/src/engine/engine_stages.rs`
Expected: `engine.rs` 约 1800 行（其中测试约 185 行，生产代码约 1615 行）；`engine_stages.rs` 约 575 行。都在 2000 行上限内。

- [ ] **Step 5: 提交**

```bash
/usr/bin/git add crates/lingtai-search/src/engine.rs crates/lingtai-search/src/engine/engine_stages.rs
/usr/bin/git commit -m "refactor(search): engine.rs 的六个 stage 方法平移到 engine_stages.rs

- engine.rs 生产代码 2121 行逼近 2000 行上限；沿既有 engine_stages.rs 先例把阶段 1–6（改写/时间界/通道分发/双路召回/融合/重排）机械平移
- 签名不变，仅可见性放宽到 pub(super)；逐字节 diff 核过平移等价

Refs: docs/specs/2026-12-12-code-audit-fixes.md"
```

---

### Task 14: 全量门、收口记档

**Files:**
- Modify: `docs/specs/2026-12-12-code-audit-fixes.md`（追加 §八）

- [ ] **Step 1: 全量门**

先确认容器活着：`/opt/homebrew/bin/docker --context colima-dev ps --format '{{.Names}} {{.Status}}'`（要有 `lingtai-pg17-all`；LDAP 容器 `lingtai-openldap-test` 按 CLAUDE.md「跑前起、跑完 down」）。

```bash
cd /private/tmp/lt-fix1-wt
export PATH="$HOME/.cargo/bin:/opt/homebrew/bin:$PATH" CARGO_TARGET_DIR=/private/tmp/lt-fix1-target
LINGTAI_TEST_ALL_LOG=/tmp/docaudit4/test-all-batch2.log scripts/test-all.sh > /tmp/docaudit4/test-all-batch2.stdout 2>&1; echo "EXIT=$?" >> /tmp/docaudit4/test-all-batch2.stdout
```

放后台跑（基线 626–775 秒）。Expected: 日志尾行 `== test-all EXIT rc=0 ==`，四段全过；用例数 = 基线 2197 + 本批新增（Task 1 改 1 个、Task 2 +1、Task 3 +1、Task 4 改 1 个、Task 5 +1、Task 6 改 1 个、Task 7 +1、Task 8 +1、Task 9 +2、Task 10 +2、Task 11 +1，共 +10 → 2207，以实测为准）。开跑后看重编单元数——本批动了 `lingtai-types`，下游全部 crate 都该重编；如果只编了三五个单元就是缓存复用错了，停下来查。

跑的过程中不要在同一 PG 实例上并行跑别的全量或评测。

- [ ] **Step 2: 浏览器级验证结果**

Task 6 Step 6 的日志：`/usr/bin/grep -n "EXIT=\|passed\|failed\|FAIL" /tmp/docaudit4/ui-verify-batch2.log | tail -20`。Expected: `ui-verify EXIT=0`，失败项 0。

- [ ] **Step 3: 账本追加 §八**

把下面这段的占位读数换成实测值后追加到账本文末：

```markdown

## 八、第二批落地与读数（2026-12-12）

十三条全部落地，分支 `fix-audit-batch2`，提交 <N> 笔（首笔为计划与本节前的 §七）。与 §七 落法的差异：

- <逐条写实施中偏离计划的地方；没有就写「无」>

读数：

- 全量门：**<ALL PASS / 失败数>**，<目标数> 目标 <通过数> 过 <失败数> 失败，四段用时 <workspace / examples / clippy / fmt>。
- 浏览器级验证：`scripts/ui-verify.sh --build` 退出码 <0/3>，<通过数> 过 <失败数> 失败。
- 独立审查：<审查者结论与处置>。

行为证据：

- 限流启动日志（Task 2）：<两段日志摘录>
- `skills_supply=false`（Task 3）：<两条路径的结果>
- `config set auth_token`（Task 11）：<回显行与落盘核对>

遗留给后续批次的事项：

- 鉴权关闭下的限流语义（anon 窗不挂载）本批只如实报日志，没有改挂载。
- `config.example.toml` 之外的部署物若有单配 LDAP 的，升级后会启动报错——这是有意的。
- 会话结束 hook 整文件上送的根治（§五）仍待设计。
```

- [ ] **Step 4: 独立审查**

派一个不带走本会话结论的审查者（`superpowers:requesting-code-review` 的做法）：给它分支 diff 的范围（`14f196c..HEAD`）、账本路径与本计划路径，让它逐条核「测试是否真能拦住回归、文档是否与行为一致、有没有计划外的改动」，回报问题清单。按清单逐条处置，真问题修掉并补测试，误报在 §八记一笔。

- [ ] **Step 5: 收口提交**

```bash
/usr/bin/git add docs/specs/2026-12-12-code-audit-fixes.md
/usr/bin/git commit -m "docs: 速修第二批收口记档——账本补落地差异、全量门与行为证据读数

Refs: docs/specs/2026-12-12-code-audit-fixes.md"
```

- [ ] **Step 6: 向用户报告并停下**

报告：十三条落地情况、全量门与浏览器级验证读数、独立审查结论、遗留给后续批次的事项；分支 `fix-audit-batch2` 就绪**未合并、未推送**，等用户发话再合并。合并后的 `docs: …收口记档`（里程碑索引两语补行，落点 = 合并提交）留到那时做。
