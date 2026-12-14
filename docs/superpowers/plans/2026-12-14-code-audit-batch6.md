# 代码审计速修第六批：登录限流的遗留项与客户端地址取值 实施记录

> **给执行的 Agent：** 本文件是**实施后补记**——这一批沿用第五批的做法：先定设计裁定（账本 §十四），按「转发头与地址键 → 被拒计数与日志 → 用例 → 文档 → 变异核验 → 独立审查 → 修复回合 → 全量门」做下来，事后把落点、用例与读数补在这里，供复核与接手。设计与裁决的全账在 `docs/specs/2026-12-12-code-audit-fixes.md` §十四；接手前以那一节为准，本文件只记「落在哪」。

**目标：** 处理账本 §十三「遗留」里用户 2026-12-14 令「待办继续」的几条：按人抹除时审计行的 `ip` 键一并删掉；转发头多行并读、读到即停；限流地址键 IPv6 按 /64 归并；被拒的登录尝试进日志留痕；两处只有人工覆盖的路径补自动化用例。NIST 的累计上限经核实后裁定不做。

**架构：** 不新增 crate、不改 `AppState` 的形状、不新增 store 契约方法。地址键的归并函数放 lingtai-identity（`login_throttle.rs`：`limiter_address`），登录限流与匿名限流共用；转发头的读取收在 lingtai-server `rate_limit.rs` 的 `client_ip`（直接在请求头的字节上自右向左扫全部头行），两个消费面都走它；被拒计数住在计数件既有的键表里（格从时刻表变成 `{ times, refused }`）。

**技术栈：** Rust 1.91 / edition 2024，axum 0.8，tokio，rusqlite（用例注入存储层读失败），tracing / tracing-subscriber（用例捕获日志）。

**账本：** `docs/specs/2026-12-12-code-audit-fixes.md` §十四

## 全局约束

- 工作目录：工作树 `/private/tmp/lt-fix5-wt`，分支 `fix-audit-batch6`，基线 `c95e3d94`（主干）。独立构建缓存 `/private/tmp/lt-fix5-target`（与第五批共用）。不动主检出 `/Users/hjx/workspace/lingtai`（起 LDAP 测试容器时在它下面跑 compose，仅此一处）。
- 命令前缀：`source /tmp/lt-fix5/env.sh`（PATH 与 `CARGO_TARGET_DIR`）；shell 的工作目录与导出的环境变量每条命令后都会复位，`cd`、DSN 必须与 cargo 写在同一条命令里。
- 口令三不进不变：不进日志、不进审计 payload、不进错误体——本批新增的日志行只带账号、地址、在拦的维度、等待秒数与累计数。
- 被拒的尝试不记账、不落审计、不外呼不变；留痕只进日志。
- 审计行的 `ip` 记精确地址；归并只发生在限流键上。
- 结构性 git 事实一律用原始 `/usr/bin/git`；日志落 `/tmp`。
- 提交信息中文，末行 `Refs: docs/specs/2026-12-12-code-audit-fixes.md`，不加署名尾注。**只提交到分支，合并等用户发话，不推送。**
- 双后端等价铁则：抹除删 `ip` 键的断言在 SQLite 与 PG 两份清除用例里各一份（含「别人的行原样」的反向断言）。

提交序列（分支上自旧到新）：

| 提交 | 内容 |
|---|---|
| `51287bcd` | 按人抹除时审计行的 `ip` 键一并删除（两后端 + 两份清除用例） |
| `f8c0aaff` | 计数件：`limiter_address`（IPv6 按 /64）、格里的被拒计数、`Denied`、管道里的日志留痕与告警节律 |
| `bb039768` | 取址：转发头多行并读、`client_ip` 读到即停、匿名限流的键按 /64 计 |
| `37525cfe` | 用例：多头行转发头、IPv6 /64、503 也清账、`run()` 接线、日志留痕（单独成文件）；日志捕获夹具上移 `tests/common` |
| `1fb61679` | `run()` 接线锚补受信代理名单；`client_ip` 补 IPv4 映射写法的断言 |
| `69f12f6d` | 文档板块联动（两语 8 个文件） |
| `db96daef` | 两处断言收紧 |
| `c40a8eb7` | 自查：§10 累计上限的裁定句改准确 |
| `43a7bb30` | 自查：读不成文本的头行替换坏字节后并入（后来被 `66f42004` 取代） |
| `66f42004` | **审查修复回合**：取址改在请求头的字节上自右向左扫，不拼接、不分配；`forwarded_for` 删除；更正前两笔里说过头的影响面 |
| `5ec28f37` | 审查修复回合：四处用例收紧（日志留痕改真错口令、`run()` 接线锚两半、/64 用例换地址、夹具改名与说明） |
| `52a092b2` | 审查修复回合：两份清除用例补反向断言；两处说明压缩回去 |
| `a720af72` | 审查修复回合：登录管道里三处注释 |
| `057dc8af` | 审查修复回合的文档联动（两语 6 个文件 + 两份配置样例） |
| `60aba4cc` | 变异核验带出的两处用例缺口：告警节律的单测盖住 2–99；两份清除用例补「操作者是被抹除者、目标是别人」的行 |

---

### Task 1: 按人抹除时审计行的 `ip` 键一并删除（`51287bcd`、`52a092b2`）

**Files:** `crates/lingtai-store/src/{sqlite,pg}/compliance.rs`、`src/backend/{kinds,trait_def}.rs`、`src/sqlite/tests/export_purge.rs`、`src/dual_tests/compliance.rs`

- [x] SQLite：`json_set(json_remove(payload, '$.ip'), '$.username', ?2)`；PG：`jsonb_set(payload - 'ip', '{username}', to_jsonb($2::text))`——`username` 改写不变，`ip` 键删除，其余键原样
- [x] 两份清除用例的断言翻过来（两后端都先看红）：错口令行没有 `ip` 键、`face` 与 `blocked_by` 原样；无效 token 形态的行不受影响
- [x] 审查修复回合：两份用例各补一条别人的错口令行、断言整行原样；无效 token 行补断言没有被补上 `username`
- [x] 清除规则的说明（`kinds.rs` / `trait_def.rs`）随动；匹配边界（按被尝试的用户名）写在 architecture §8.3
- [x] 变异核验补缺：两份用例各播一条 actor 是被抹除者、payload.username 是别人的 `user.disabled` 行，断言 actor 改写、整份 payload 不动（`events_anonymized` 4 → 5）——「改写 payload 时不看 username 是不是本人」的变异此前两后端都活了下来，是清除逻辑既有的缺口

### Task 2: 取址——转发头与地址键（`bb039768`、`43a7bb30`、`66f42004`）

**Files:** `crates/lingtai-server/src/rate_limit.rs`、`src/login.rs`；`crates/lingtai-identity/src/login_throttle.rs`（`limiter_address`）

- [x] `client_ip(peer, &HeaderMap, trusted)`：对端不受信 → 对端（连头都不读）；受信 → 按到达顺序取全部 `X-Forwarded-For` 头行，逐行在字节上按逗号自右向左切，读到第一个非受信地址即停。读不出的条目（文本垃圾或非 UTF-8 字节）在真实客户端右侧 → 整个头作废、回落对端；在左侧不读。不拼接、不分配
- [x] `limiter_address`：IPv6 取前 64 位，IPv4 映射的 IPv6 先归一为 IPv4；登录限流的 `ip_key` 与匿名限流的键都走它
- [x] 两个消费面（`anon_limit_mw`、`login_guard`）改传请求头；`LoginThrottle::context` 吃 `&HeaderMap`
- [x] 单测：左侧坏条目与空条目不读、右侧坏条目整头作废、多条头行当一行（含跨行的受信内层代理）、坏字节在左 / 在右 / 并入同一行、映射写法的条目与对端、`limiter_address` 的三个形态、地址维度按 /64 计
- [x] 改过的两版（先把头行拼成一个 `String`、把坏字节换成替换字符并入）与改掉的原因在账本 §十四 D2a

### Task 3: 被拒计数与日志留痕（`f8c0aaff`）

**Files:** `crates/lingtai-identity/src/{login_throttle,login}.rs`

- [x] 键表的值从时刻表变成格 `Cell { times, refused }`；被拒时在拦的键各加一，`push`（放行）时清零
- [x] `reserve` 的错误类型 `Denied { retry_after, blocked_by, refused }`：两个维度都在拦时 `refused` 报账号维度的累计
- [x] `login_core`：`refusal_worth_a_warning(refused)` 为真时一行 WARN（账号、地址、两个维度是否在拦、等待秒数、累计数），否则一行 debug；返回值与状态码不变
- [x] 单测：被拒计数累计与放行后从头数、报哪一份计数、`blocked_by`、告警节律（0、1、2–9、10、11、99、各数量级、`u64::MAX`）

### Task 4: 用例（`37525cfe`、`1fb61679`、`db96daef`、`5ec28f37`）

**Files:** `crates/lingtai-server/tests/{login_throttle,serve,login_refusal_log}.rs`、`tests/common/mod.rs`

- [x] 登录限流：多条转发头行当一行读（审计行的 `ip` 与限流计的都是代理追加的那个地址）；同一 /64 共用地址窗（同一个 /48 里的另一个 /64 不受牵连）、审计行记精确地址；凭证验证通过后撞上存储层读失败（`ALTER TABLE users RENAME`）也清账
- [x] 匿名限流：多条转发头行；IPv6 按 /64
- [x] `run()` 接线锚两条（真起服）：两个阈值键各装进自己的维度（同一账号换地址第三次被拒、同一地址换账号第四次被拒——没接过去或接反都红）；`[server] trusted_proxies` 交给地址维度。起服夹具的就绪探测加了 bootstrap token 参数（鉴权开启时 `/api/index` 对无凭据请求答 401）
- [x] 日志留痕：`tests/login_refusal_log.rs` 单独成文件——同一个错口令请求先被验证器拒绝 10 次，再被拒 100 次；WARN 恰在累计 1、10、100，其余 97 次各一行 debug 且各带自己的累计数，不落审计行，验证器的调用记录停在 10
- [x] 日志捕获夹具 `SharedBuf` / `log_capture` 从 `serve.rs` 上移到 `tests/common`，说明里写了适用边界（只捕本线程 poll 的请求；callsite 兴趣缓存的失败窗口）

### Task 5: 文档两语成对（`69f12f6d`、`c40a8eb7`、`057dc8af`）

- [x] architecture：§3.1 图与拓扑树、§4.2 失败登录限流条目、§8.3 清除规则与匹配边界、§9.3 匿名限流条目、§10（/64 的误伤面、日志留痕与告警怎么匹配、日志不在抹除范围、累计上限的裁定）
- [x] configuration：`trusted_proxies` 行写清「全部头行当同一个列表读、读到即停、右侧读不出的条目仍作废」；匿名限流与 `login_max_failures_per_ip` 行、§1.2、§2.1、§15.1 随动
- [x] api 横切面条目补 /64；testing 的失败登录限流族（22 例）、日志留痕一条、匿名限流与接线锚一条
- [x] 两份配置样例的限流注释补「IPv6 按 /64 计」

### Task 6: 变异核验、独立审查与修复回合

- [x] 变异核验（最终代码 `60aba4cc` 上）：93 个（本批 43 + 第五批 50 重跑，五处锚点随新代码重锚），92 个被杀、1 个预期等价，无存活；带出上面两处用例缺口
- [x] 两路独立审查（安全与正确性 / 规约、用例与文档），读的是 `c95e3d94..db96daef`；无阻断项，应修 2 + 4 条、可选 5 + 19 条，逐条回码核实后处置，处置表在账本 §十四
- [x] 修复回合的实质改动：取址改在字节上扫（审查甲-1、乙-1；同时解决甲-可选 4）；四处用例收紧；文档随动 6 个文件 + 配置样例
- [x] 审查者甲-1 的场景判断（「nginx 后面所有人被挡」）经推敲不成立，按更正后的说法落账

### Task 7: 取证与收口

- [x] 真进程冒烟（不跑真模型）：43 项全过（第五批 31 项 + 本批三节 12 项：多头行转发头、被拒日志的告警节律、抹除删 `ip`）
- [x] 浏览器级 `scripts/ui-verify.sh`：627 / 627 通过（两种交付形态各一遍）
- [x] `scripts/test-all.sh` 全量门（读数见账本 §十四「取证」）：ALL PASS，2421 过 / 0 失败 / 0 忽略，103 个测试目标，998 秒（相对第五批合并点 +14 用例、+1 目标）
- [x] 账本 §十四；本实施记录；在飞账本索引行
- [x] 里程碑索引两语补行、testing 的全量标准校准——随合并收口（合并提交 `9ecc9627`，合并点全量门 2421 / 0 / 0，103 目标，1026 秒）
