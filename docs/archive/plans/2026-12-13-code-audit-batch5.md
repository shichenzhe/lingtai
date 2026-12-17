# 代码审计速修第五批：登录失败限流与审计 实施记录

> **给执行的 Agent：** 本文件是**实施后补记**——这一批没有先写计划再动手：开工前定好了设计裁定（计数件放哪个域、判定点在哪、哪些失败计数、审计事件长什么样、缺省值取多少），随后按「计数件 → 管道与两个面 → CLI → 变异核验 → 独立审查 → 修复回合 → 文档 → 全量门」做下来，事后把落点、用例与读数补在这里，供复核与接手。设计与裁决的全账在 `docs/specs/2026-12-12-code-audit-fixes.md` §十三；接手前以那一节为准，本文件只记「落在哪」。

**目标：** 落实账本 §十一「顺带核实的一条」——配了 `[auth.ldap]` 之后，口令爆破这一面既不限流也不留痕。本批给登录失败加「按账号 + 按客户端地址」两个维度的滑动窗限流，每次真做了凭证校验的失败落一条审计事件（不含口令）。

**架构：** 不新增 crate、不改 `AppState` 的形状、不新增 store 契约方法。计数件放 lingtai-identity（`login_throttle.rs`：策略 + 运行态 + 占位/落定，纯内存）；判定与记账收在三面共用的 `login_core` 管道里（REST 壳、表单壳、CLI 经 REST 都走它，漏不掉一个面）；运行态挂在既有的 `AppState.auth_fail`（`AuthFailThrottle.login`），客户端地址沿用匿名限流的 `client_ip` + `[server] trusted_proxies` 规则。审计事件复用 kind `user.login_failed`（与「带 token 的 401」节流审计同 kind，以 `reason` 区分两种 payload 形态）。

**技术栈：** Rust 1.91 / edition 2024，axum 0.8（`http::request::Parts` 提取器读 `ConnectInfo` extension），tokio，wiremock，rust-i18n。

**账本：** `docs/specs/2026-12-12-code-audit-fixes.md` §十三

## 全局约束

- 工作目录：工作树 `/private/tmp/lt-fix5-wt`，分支 `fix-audit-batch5`，基线 `f7852ac9`（主干）。独立构建缓存 `/private/tmp/lt-fix5-target`。不动主检出 `/Users/hjx/workspace/lingtai`（起 LDAP 测试容器时在它下面跑 compose，仅此一处）。
- 命令前缀：`source /tmp/lt-fix5/env.sh`（PATH 与 `CARGO_TARGET_DIR`）；shell 的工作目录与导出的环境变量每条命令后都会复位，`cd`、DSN 必须与 cargo 写在同一条命令里。
- 口令三不进不变：不进日志、不进审计 payload、不进错误体。
- 被拒的尝试不外呼 LDAP、不记账、不落审计——刷请求既推不远拦截时长，也刷不爆审计。
- 上游不可达、用户名不合法、账号禁用都不计失败。
- 协议层错误文案英文、只加不改（新增 429 的 `{error, retry_after_secs}` 与 `Retry-After`）。
- 结构性 git 事实一律用原始 `/usr/bin/git`；日志落 `/tmp`。
- 提交信息中文，末行 `Refs: docs/specs/2026-12-12-code-audit-fixes.md`，不加署名尾注。**只提交到分支，合并等用户发话，不推送。**
- 双后端等价铁则：清除白名单的改动在 SQLite 与 PG 两份清除用例里各补断言。

提交序列（分支上自旧到新）：

| 提交 | 内容 |
|---|---|
| `57694af2` | 计数件（首版：先判后记） |
| `4337a391` | 管道、两个面、装配、审计目录与清除联动 |
| `1b862fe9` | CLI 429 |
| `ef4d3f05` `5355d670` `7a40ffd1` | 变异核验带出的三处（清除白名单用例、`ceil_secs` 取整、两处用例缺口） |
| `a00f2922` | 文档板块联动（15 个文件） |
| `65666574` | 与主干对齐（合并 main，主干此时是 `971c1052`） |
| `aab2db42` | **审查修复回合**：判定即占位、`blocked_by`、清扫退避、审计中间件跳过登录端点、用例补缺口 |
| `fe310fb9` | 审查修复回合：CLI 分辨两种 429 |
| `04538e12` | 审查修复回合：注释条数、`auth_fail` 字段注释、键数守卫 |
| `760a6827` | 审查修复回合的文档联动 |

---

### Task 1: 计数件（`57694af2`，重写于 `aab2db42`）

**Files:** `crates/lingtai-identity/src/login_throttle.rs`（新）、`crates/lingtai-identity/src/lib.rs`

- [x] `LoginThrottlePolicy { max_per_account, max_per_ip, window }`，缺省 10 / 30 / 900 秒；阈值为 0 = 该维度关
- [x] `LoginThrottleState::guard(ip, face)` 给每次登录一个 `LoginGuard`；`reserve` 判定并占位（任一在用维度在窗内已到阈值即拒，`retry_after` = 最早一次出窗的时刻 − 现在，两维都拦取较长者），返回 `Reservation`；`commit` 把占位留作失败并返回落定时仍在阈值上的维度（`Reached`），其余结局随析构撤回；`verified` 清该账号的失败
- [x] 键表清扫：达到 4096 个键时顺带全扫；清扫腾不出位置时下一次的触发线抬到在窗键数的两倍（摊还 O(1)）
- [x] 对外面只留 `LoginThrottlePolicy`、`LoginThrottleState`、`LoginGuard`（类型）与 `new` / `guard`；占位、标记与计数表都是 crate 内部
- [x] 单测 20 条（可控时钟）：阈值点与 retry_after 算术、出窗、逐格衰减、两个维度、两维都拦取较长等待、无地址、阈值 0、单维独立运行、成功只清该账号、键按精确名隔离、占位撤回、并发突发只放行阈值个、落定时复核 ×2、清扫与清扫退避、缺省策略钉值

### Task 2: 管道、两个面、装配、审计目录与清除联动（`4337a391`）

**Files:** `crates/lingtai-identity/src/{login,ldap}.rs`；`crates/lingtai-server/src/{rate_limit,login,auth,run,lib}.rs`、`api/audit.rs`、`locales/ui.yml`；`crates/lingtai-store/src/backend/kinds.rs`；`crates/lingtai-server/tests/{login_throttle,ldap_login}.rs`

- [x] `login_core`：用户名白名单之后、外呼 LDAP 之前判定；到阈值返回 `LoginDenied::Throttled { retry_after_secs }`（不外呼、不记账、不落审计）；LDAP 错凭据（含空口令早拒）计失败并落 `user.login_failed`（actor `anonymous`）；验证通过后清该账号的失败（不清地址维度）
- [x] 配置三键与启动校验规则七（任一阈值大于 0 时窗须在 1..86400）
- [x] 服务端：`AuthFailThrottle.login` + `with_login_throttle`（策略与受信代理名单在 `run()` 装配）；`login_guard` 两个传输面共用；REST 429 + `Retry-After` + `retry_after_secs`；表单面 303 带文案 `login.err.throttled`（中英）
- [x] 审计目录 kind 白名单；清除白名单 `PURGE_PAYLOAD_KINDS` 加入该 kind

### Task 3: CLI（`1b862fe9`，补于 `fe310fb9`）

**Files:** `crates/lingtai-cli/src/cli/commands/login.rs`

- [x] 429 → 按响应体 `error` 分辨「失败次数过多，服务端暂缓接受登录」与「请求过于频繁，服务端限流中」，带「约 N 秒后可重试」；秒数以 `Retry-After` 头为准、头缺失退回响应体，都没有则「请稍后重试」

### Task 4: 变异核验带出的三处（`ef4d3f05`、`5355d670`、`7a40ffd1`）

- [x] **清除白名单那一行原先没有用例守着**（修复先于测试落地）：两份清除用例（`sqlite/tests/export_purge.rs`、`dual_tests/compliance.rs`）各播一条错口令行与一条无效 token 行，断言前者 `username` 改写、actor 不动、其余键原样，后者跳过；摘掉白名单行两后端都红
- [x] **变异存活两处**：「封顶」用例原先的时刻表（同一时刻 100 次）观察不到封顶，换成每 10 秒一次连来六次；「空口令计失败并落审计」没有用例，新增一条
- [x] **先写后跑的单测抓到一个真 bug**：`ceil_secs` 的取整顺序写反——不足 1 秒的等待被报成 2 秒，改成先取整再兜底 1

### Task 5: 独立审查与修复回合

**Files:** `crates/lingtai-identity/src/{login_throttle,login,middleware,ldap}.rs`；`crates/lingtai-server/src/{rate_limit,login,auth,lib,run,config,i18n}.rs`、`config/tests.rs`、`tests/common/mod.rs`、`tests/login_throttle.rs`；`crates/lingtai-cli/src/cli/commands/login.rs`

- [x] 两路独立审查（安全与正确性 / 规约、测试质量、文档准确性），读的是与主干对齐后的分支尖端 `65666574`；逐条回码核实后处置，处置表在账本 §十三
- [x] 实质修复五处：判定即占位（并发突发不再超出阈值）；审计标记 `blocked_by` 并在落定时复核；键表清扫的触发线随在窗键数上抬；外层认证失败审计中间件跳过登录端点（带 token 的口令错不再多落一条「无效 token」）；CLI 分辨两种 429
- [x] 代码质量与用例缺口：对外面收窄、`peer_ip` 去重、测试夹具归位、八处「六条」改「七条」、键数守卫改到实际键数；集成用例 13 → 19（并发突发、带 token 的口令错、禁用账号、白名单先于限流、单关一维、地址维度单独到阈值）
- [x] 变异核验在最终代码上重做：50 个变异，49 个被杀，1 个预期等价（表单面恒答 303，状态码实参不外显），无存活（清单与逐变异日志 `/tmp/lt-fix5/mut2/`）

### Task 6: 真进程取证与文档

- [x] 真进程冒烟（不跑真模型）：真 serve + 真 LDAP 测试容器 + 真 CLI，31 项全过（配置键生效、两个维度、`blocked_by` 分维度、被拒不落事件、带 Bearer 的口令错只落一条、事件带 `ip` 与 `face`、stats 不计、出窗恢复、成功清账号、重启清状态、规则七启动报错、限流关、自填转发头不采信）
- [x] 浏览器级 `scripts/ui-verify.sh`（读数见账本 §十三「取证」）
- [x] 文档两语成对：configuration（键表三行、规则七、限流说明段、缺省行为表、`trusted_proxies` 的消费者与后果、§1.2）、api（横切面条目、错误码表 429 行、`lingtai login`）、architecture（错误阶梯、审计姿态两处、限流条目、kind 枚举、§4.1、清除白名单句、§9.3、§10 已知边界、拓扑树）、deployment、testing、两份配置样例、README、CLAUDE.md crate 表、冻结契约补一条

### Task 7: 全量门与收口

- [x] `scripts/test-all.sh` 全量门（读数见账本 §十三「取证」）
- [x] 账本 §十三；本实施记录；在飞账本索引；testing 的全量标准校准
- [x] 里程碑索引两语补行——随合并收口（合并提交 `dc1ee92f`，合并点全量门 2407 / 0 / 0，102 目标，737 秒）
