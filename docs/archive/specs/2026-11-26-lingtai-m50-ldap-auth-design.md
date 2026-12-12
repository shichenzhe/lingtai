# M50 LDAP 认证（认证第四形态 + 多 token 并存）

> 状态：设计档（用户三裁定 + 逐节批准于 2026-11-26 会话；未进实现）。
> 动机：企业团队部署接企业 IdP（2026-11 对比调研：Zep/Letta/Conductor/Windsurf 均有 SSO/SCIM，灵台认证三形态止步 token——差距分析第一梯队 #4）。

## 0. 范围与三裁定

| 裁定 | 内容 | 否决项 |
|---|---|---|
| **R-M50-1 登录面** | 三面全做：REST `POST /api/auth/login` + Web UI 登录表单 + CLI `lingtai login` | 「只做 REST」（成员自助接入是体验跃迁：管理员不再逐人发 token） |
| **R-M50-2 token 语义** | **多 token 并存**：迁移 v16 `user_tokens` 一对多；每台机器各自 login 各持一枚互不踢 | 「登录即换发（旧失效）」——一人多机时 A 机 login 踢掉 B 机 watch，与三面体验目标直接冲突 |
| **R-M50-3 超管来源** | 手工提升，**操作面 = 后台 `/users` 页**（管理员以服务端默认管理员账号〔bootstrap token〕登录操作）：每用户行新增「设/撤超管」表单；`PATCH /api/users/{u} {is_admin}` 为同口径 REST 机件面（本地用户同样受益——现状缺口：is_admin 只在建号时定）。LDAP 登录路径不提供任何提权 | LDAP 组映射——组查询失败 fail-open/closed 抉择、降级时机、与库内 is_admin 双源冲突裁决，复杂度不成比例；递延读数后议 |

**非目标（v1 明确不做）**：LDAP 组映射/SCIM、本人 token 自助管理面（远期）、登录限流（账号锁定策略归 LDAP 服务器，边界如实记录）、bind 连接池（每登录新建连接）、OIDC/SAML、`auth_source` 列（不区分本地/LDAP 建号来源）。

## 1. 架构：LdapVerifier 抽象 + login 管道

- `lingtai-serve` 新增 `LdapVerifier` async trait：`verify(username, password) -> Result<(), LdapError>`；真实现走 `ldap3` crate（async/tokio 兼容、纯 Rust、无 C 依赖）；`MockVerifier` 进测试。core 不动认证语义，store 面扩五方法（§2）。
- **login 核心管道一处实现，三面共用**（REST handler / UI 表单 POST / CLI 经 REST）：

```
1. [auth.ldap] 未配置                → 404（能力不暴露）
2. body 缺 username/password          → 422
3. username 白名单（valid_username：^[a-z0-9][a-z0-9_-]{0,31}$，
   default 保留名/禁冒号）不过         → 400
4. LDAP bind 验证：
   - 凭据无效                         → 401
   - 服务器不可达/超时/上游错          → 503（对称 L0「上游错如实 503」）
5. 查 users 表：
   - 存在且 disabled_at 非空           → 403（拒登不自动恢复）
   - 不存在                            → JIT 建号（恒非超管）+ 审计 user.created
   - 存在（本地建或前次 JIT）           → 直接发 token（同名语义见下）
6. 发 token：32 字节 hex（沿 R-M15-7）、sha256 入库 user_tokens、
   审计 user.token_issued（payload = username + label，不含密码）
7. 200 {username, token, created}      （created 标识本次是否 JIT 建号）
```

- **同名语义（裁定随 R-M50-3）**：LDAP bind 通过即可为该 username 发 token——身份权威归 LDAP 密码，token 通道与本地建号共享；管理员手工建的号，其主人同样可以 LDAP 登录换发新 token（等价于「该用户名的密码归 LDAP 管」）。不引入来源区分。
- 集群零负担：api 副本各自 bind，无状态；worker 不涉。

## 2. 数据模型：迁移 v16（双后端同形）

```sql
CREATE TABLE user_tokens (
  id         INTEGER PRIMARY KEY,   -- sqlite rowid / PG bigserial
  username   TEXT NOT NULL REFERENCES users(username),
  token_hash TEXT NOT NULL UNIQUE,  -- sha256 hex，与现状同格式
  label      TEXT NOT NULL,         -- 如 "login@macbook"；CLI 缺省 hostname -s
  created_at TEXT NOT NULL
);
CREATE INDEX idx_user_tokens_username ON user_tokens(username);
-- 迁移：users 现有 token_hash 单列搬为首行（label='migrated'），随后 DROP COLUMN users.token_hash
```

- **认证查表路径改**：`AuthIdentities` 的 DB 源从「users 表 token_hash 等值查」改为「user_tokens 等值查 JOIN users（`disabled_at IS NULL` 过滤不变）」→ `(username, is_admin)`。bootstrap 静态表与恒时比较不动；双源撞值 warn 语义不动（bootstrap 优先）。
- **disable 语义自然升级**：禁用用户全部 token 齐失效（查表 JOIN 过滤，比现状更严，方向一致）。
- **`StoreBackend` 扩五方法**（sqlite/pg 逐测试等价铁则）：`find_user_by_token_hash` / `issue_token(username, hash, label) -> id` / `list_tokens(username) -> Vec<(id, label, created_at)>` / `revoke_token(username, id) -> bool` / `revoke_all_tokens(username) -> u64`。
- **级联删除走手工三语句**（`delete_user_cascade` 扩为：先 `DELETE FROM user_tokens`、再 `scope_acl`、最后 users 行——顺序保证 PG 侧 FK 不阻塞）——不依赖 sqlite FK pragma（rusqlite 缺省关），双后端对称（PG 同样手工）。记忆/transcripts 保留（per-user 数据抹除不在本里程碑）。

## 3. API 面（additive；错误码 401/403/404/409/422 语义严格区分）

| 端点 | 语义 |
|---|---|
| `POST /api/auth/login` `{username, password, label?}` | 管道如 §1；**免鉴权公开端点**（中间件白名单，同 /login 页先例——登录前无身份可言）；未配置 LDAP 恒 404 |
| `PATCH /api/users/{u}` `{is_admin}` | 仅超管；404 不存在；**最后超管锁死**（单语句条件判定，同 disable/delete 先例——降级含自己在内的最后超管 → 409）；审计 `user.role_changed`（payload = username + is_admin）；200 回 `{username, is_admin}`；**UI 表单 `/ui/users/{username}/set-admin` 同口径消费**（api.rs「UI 建号表单同口径消费」先例——REST 与 UI 共用同一校验/锁死判定，仅错误呈现不同：UI 409 重渲染页面带错误消息） |
| `GET /api/users/{u}/tokens` | 仅超管；404 用户不存在；`[{id, label, created_at}]`（id 升序；无 token 明文——库里本就没有） |
| `DELETE /api/users/{u}/tokens/{id}` | 仅超管；幂等 204（对称 teams DELETE 先例——行不存在再删 = 无操作）；审计 `user.token_revoked`（payload = username + id） |
| `POST /api/users/{u}/reset-token` | **语义微调**：吊销该用户**全部** token + 发一枚新（「重置 = 核弹」心智在多 token 下保持成立）；响应与审计 `user.token_reset` 不变 |

路由数：+3 route 项（login / tokens 列表 / token 吊销），`PATCH` 挂既有 `/api/users/{u}` 项——api.md 的「35 route 项 / 43 method handler」随实现更新为实数。

## 4. UI 与 CLI

**`/login` 条件变身（零漂移关键点）**：

- 配置了 `[auth.ldap]`：GET `/login` 渲染用户名+密码表单（零 JS 保持）；POST `/login`（form-urlencoded）→ 走同一 login 核心管道 → 成功 Set-Cookie（`AUTH_COOKIE`，HttpOnly/SameSite=Lax/Path=/）+ 302 `/`；失败 401 重渲染表单带错误消息（不回填密码）。
- 未配置：GET `/login` 提示页**逐字节不变**（零漂移断言进测试）；POST `/login` 404。
- 既有 `?token=` 换 cookie 流不变（两条 UI 登录路径并存）。

**`/users` 后台页增强（R-M50-3 操作面，零 JS 表单沿既有模式）**：

- 每用户行新增「设为超管 / 撤销超管」表单按钮（`POST /ui/users/{username}/set-admin`，对称 disable/enable/delete 先例）；最后超管锁死时页面渲染错误消息（REST 同判定）。
- 新增令牌管理子页 `/users/{username}/tokens`（列表 `(label, created_at)` + 单枚吊销按钮 + 「重置全部并换发」按钮——吊销后即时反馈新 token 的先例沿 `reset-token` 页内展示）。
- 操作身份 = 服务端默认管理员（bootstrap token 经 `?token=` 换 cookie，或任一超管账号）——LDAP 登录的普通成员对该页 403（`user_management_denied` 既有门）。

**CLI `lingtai login [--label <s>]`**：

- server_url 取 `[client]`；交互读 username（可见）/ password（`rpassword` 隐藏读，不进 argv/日志；`LINGTAI_PASSWORD` 环境变量存在时非交互直取——CI 场景）；label 缺省 `hostname -s`（与 ingest 的 machine 口径一致）。
- 成功：token 写 `~/.lingtai/config.toml` 的 `[client] auth_token`（复用 `config set` 落点）；stdout 确认行含 username/label/token 尾 4 位（**不打印完整 token**——多机各自 login，无需复制；stdout 数据通道铁则保持）。
- 失败（401/503/网络错）：stderr 报错，退出码 1。

## 5. 配置与启动校验

`config.example.toml` **零生效键冻结**——LDAP 段全注释进 example（`config.server.example.toml` 同步注释行）：

```toml
# [auth.ldap]
# url = "ldap://ldap.example.com:389"    # 或 ldaps://...:636
# starttls = false                        # ldap:// 升级 starttls
# timeout_secs = 5
# 绑定形态二选一（{login} 占位符）：
# dn_template = "uid={login},ou=people,dc=example,dc=com"     # 直绑
# —— 或服务账号搜索形态 ——
# service_dn = "cn=lingtai,ou=svc,dc=example,dc=com"
# service_password = "<svc 密码>"
# user_base = "ou=people,dc=example,dc=com"
# user_filter = "(&(objectClass=person)(uid={login}))"
```

**启动校验 fail-fast**（对称空串 `auth_token`「配置错误不得静默」先例）：段存在但 `url` 空 → 报错；`dn_template` 与 `service_*` 两形态同时配 → 报错；service 形态缺 `user_base`/`user_filter` → 报错；`ldaps://` + `starttls = true` 互斥 → 报错。

## 6. 安全与边界（如实记录）

- 密码三不进：不进日志、不进 argv（CLI 隐藏读/环境变量）、不进审计事件 payload。
- 失败登录**不记审计事件**——暴力破解审计归 LDAP 服务器日志（边界如实记录，不做虚假承诺）。
- UI 表单无 CSRF token（零 JS 无状态面，现状 `?token=` 流同面；SameSite=Lax 缓解）——与现状同边界，不新增承诺。
- 每登录新建 LDAP 连接、用后即弃（无池化）；超时 `timeout_secs` 缺省 5s。
- service_password 仅进客户端构造（对称 LLM api_key 处理）。

## 7. 零漂移论证

- 未配置 `[auth.ldap]`：全部既有行为逐字节不变——既有测试 + accept-m3 照绿不改；`/login` 提示页逐字节（断言进测试）；`/api/auth/login` 404。
- v16 迁移对既有用户无感：旧库（单 token_hash）升级后旧 token 照常认证（迁移用例锁定）。
- MCP wire 不动（无新 MCP 工具）；`/api/stats` 五键不动；`config.example.toml` 零生效键（全注释形态）。
- 既有 token 格式与 sha256 存储不变——变的只是存哪张表。

## 8. 测试矩阵

- **Mock 单测**（login 管道全语义）：JIT 建号 / 同名发 token / disabled 拒登 403 / 白名单拒 400 / `default` 撞名 400 / 缺字段 422 / 凭据错 401 / 上游错 503 / 未配置 404 / 审计事件形状（`user.created` + `user.token_issued` + `user.role_changed` + `user.token_revoked`）/ PATCH 最后超管锁死 409。
- **UI 表单用例**：`set-admin` 提升/撤销成功重渲染 / 最后超管锁死页面错误消息 / 令牌子页列表与吊销 / 非超管（LDAP 普通成员身份）对 UI 用户面 403。
- **v16 迁移用例**（双后端）：旧库升级 → 旧 token 照常认证；升级后 users.token_hash 列已删。
- **多 token 行为**：双 token 并存认证各自通过；吊销单枚另一枚照常；reset 后全失效；disable 后全失效。
- **容器矩阵扩档**：`environments/ldap/`（osixia/openldap + 预置 ldif 两用户 alice/bob），`LINGTAI_TEST_LDAP_URL` 缺省内置 test-all.sh；**容器未起静默降级只跑 mock**（仓库既有模式，全绿 ≠ 真跑了——文档照例提示）。真库用例：直绑 / 搜索两形态、凭据错 401、`url` 指向死端口断言 503（不动共享容器）。
- **e2e**（真容器起时）：real-serve + LDAP → CLI login → token 走 `/api/search` → JIT 审计事件断言。
- **零漂移断言**：未配置态 `/login` 逐字节 + login 404 + 既有全绿。

## 9. 文档滚动（仓库铁则）

| 文档 | 变更 |
|---|---|
| `docs/architecture.md` | §5 认证「三形态」→「四形态」表（+ LDAP 源与 login 管道）；§3.2 迁移账 v16；§3.1 十五张表 → 十六张；§8 写入面/审计事件族补四个新事件 |
| `docs/api.md` | 路由表 +3 项（login/tokens/token 吊销）+ PATCH 说明 + reset 语义微调注记；CLI 表 +1 子命令（login，17→18）；Web UI 路由数随实增（set-admin / 令牌子页）；错误码语义表补 login 行 |
| `docs/configuration.md` | `[auth.ldap]` 键表 + 启动校验四条 |
| `docs/deployment.md` | 形态 B 团队 runbook 更新：LDAP 配置步 + 成员自助 `lingtai login` 替代「建号→发 token」流 |
| `docs/integrations.md` | §4.6 install 后接 `lingtai login` 一步（三步接入补半步） |
| `README.md` | 特性一览补一行（LDAP 登录 + 多 token） |
| `docs/frozen-contracts.md` | 无新条款（零漂移铁则/零生效键既有条款覆盖） |

## 10. 验收口径

R-SCRPT-2 后日常验收面收口 accept-m3——本里程碑**不新增 accept 脚本、不动冻结面**；行为验证走 cargo 测试 + e2e（§8）。人工验收一项：接一次真企业 LDAP/AD（用户公司环境）跑通 login 三面。
