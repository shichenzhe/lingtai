# M73：MCP OAuth 实现计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 内置轻量 AS（授权码+PKCE S256+public client 注册）+ JWT HS256 第五通道，`/mcp` 远程托管授权流（超管 JWT 直连；普通用户走 local 网关过 REST ACL）。

**Architecture:** serve crate 新 `oauth.rs` 承载 AS 端点组（well-known×2/register/authorize 同意页/token）+ JWT 原语（HS256 手写复用 webhook_sched HMAC 构造）；`[auth.oauth]` 配置在场性门控一切新面（缺省零漂移）；auth_mw 扩第五通道 JWT 验签注入 AuthContext（super claim 跟随授权者）；/mcp 门 M9-T4 零改动。

**Tech Stack:** axum 现有栈 + sha2（既有）+ ulid（既有）；**零新依赖**（不引 jsonwebtoken，沿 R-M8-2 手写精神）。

**Spec:** `docs/archive/specs/2026-11-28-lingtai-m73-mcp-oauth-design.md`（R-M73-1..8 裁定表是唯一权威；本 plan 是其论证展开）

## Global Constraints

- **零漂移铁则**：`[auth.oauth]` 段缺席 = 全部新路由不挂载/JWT 通道不激活/行为逐字节不变；既有测试不改照绿（spec R-M73-7）。
- **零新依赖**：JWT/base64url/HMAC 全手写；sha2/ulid/serde 既有（spec §2 组件落点）。
- **语言铁则**：提交信息/文档/代码注释全中文；技术术语与代码标识符保持原文。
- **计数终值**：路由 48→53（well-known×2+register+authorize+token 五路由）、handler 59→（新增计数）、MCP 8 件套不变、CLI 19 不变、表 17 不变（client 走 dream_state kv 无新表）。
- **/mcp 门零改动**：auth_mw 的 `path == "/mcp" && !ctx.is_super → 403`（M9-T4）原样保留——超管 JWT（super claim=true）自然过门，普通用户 JWT 撞 403（spec R-M73-5）。
- **signing_key ≥32 字节**启动校验，违规明确报错（配置错误不得静默铁则）。
- **code 一次性拿即删 + 60s TTL**（HashMap 单锁内 remove-then-check，spec §5）。
- **PKCE S256 强制**（plain 拒 400）；redirect_uri 严格预注册精确匹配（防开放重定向）。

---

### Task 1: JWT 原语层 + OAuthCfg 配置面

**Files:**
- Create: `crates/lingtai-serve/src/oauth.rs`
- Modify: `crates/lingtai-serve/src/lib.rs`（`pub mod oauth;` + `AuthSection` 加 `oauth` 子键 + `OAuthCfg` 定义放 oauth.rs 或 lib.rs 裁定）
- Modify: `crates/lingtai-serve/src/webhook_sched.rs`（hmac 提字节核心 `hmac_sha256(key,msg)->[u8;32]`，hex 壳调它——RFC 4231 向量测试双保险）

**Interfaces:**
- Produces（后续任务依赖的精确签名）:
  - `pub(crate) fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32]`（webhook_sched.rs，hex 版重构为调它）
  - `pub(crate) fn b64url_encode(data: &[u8]) -> String` / `pub(crate) fn b64url_decode(s: &str) -> Option<Vec<u8>>`（oauth.rs；标准字母表 `A-Za-z0-9-_` 无 padding）
  - `pub(crate) fn sign_jwt(claims: &serde_json::Value, key: &[u8]) -> String`（HS256；header 固定 `{"alg":"HS256","typ":"JWT"}`）
  - `pub(crate) fn verify_jwt(token: &str, key: &[u8], now_secs: u64) -> Option<serde_json::Value>`（验签+exp 校验；**恒时比较**签名沿 auth.rs 常量时间精神——逐字节 XOR 累积）
  - `pub struct OAuthCfg { pub signing_key: String, pub token_ttl_secs: u64 }`（`[auth.oauth]`；serde(default) + deny_unknown_fields 沿 LdapCfg 形态；token_ttl_secs 缺省 3600 钳 ≥60）
- Consumes: `webhook_sched::hmac_sha256_hex` 既有构造（ipad/opad 两轮 SHA-256）。

- [ ] **Step 1: 写失败测试**（oauth.rs `#[cfg(test)]` 模块）：
  - `hmac_sha256` 字节版 RFC 4231 Test Case 1 向量（key `0x0b`×20, data `"Hi There"` → hex `b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7`，断言字节序列）
  - `b64url_encode(&[0xfb, 0xff])` == `"-_8"`（RFC 4648 §5 向量变体）；`b64url_decode` 往返 + 非法字符 `+`/`/`/`=` → None
  - JWT 往返：`sign_jwt({"sub":"alice","exp":<now+600>}, key)` → 三段式；`verify_jwt` 同 key 返回 claims；错 key → None；exp 过期 → None；两段/四段畸形 → None；签名段被篡改（末字符换）→ None
  - RFC 7515 附录 A.2 向量可选（HS256 base64url 测试向量）——若手算成本高则以 RFC 4231 HMAC 向量+往返/tamper 为准（在 plan 记录此裁定）
- [ ] **Step 2: 跑测试确认失败**（`cargo test -p lingtai-serve oauth`——编译错误即红）
- [ ] **Step 3: 实现**——webhook_sched 提字节核心（hex 壳 `fold` 格式化改调核心，既有 RFC 4231 测试不动照绿）；oauth.rs 实现 b64url/JWT；`OAuthCfg` 定义 + `AuthSection` 加 `pub oauth: Option<OAuthCfg>`（`deny_unknown_fields` 窄结构加子键，ldap 先例）；启动校验函数 `pub fn validate_oauth(cfg: &OAuthCfg) -> anyhow::Result<()>`（signing_key ≥32 字节、token_ttl 钳）在 `run()` 装配序调用（lib.rs 找 validate_ldap 调用点同位）
- [ ] **Step 4: 测试绿**（oauth 模块 + webhook_sched 既有测试双绿）
- [ ] **Step 5: Commit** `feat(m73): JWT HS256 原语层（b64url/签发/验签）+ [auth.oauth] 配置段——RFC 向量锁`

### Task 2: AS 端点组——well-known×2 + register + authorize 同意页

**Files:**
- Modify: `crates/lingtai-serve/src/oauth.rs`（端点组 + `OAuthState`）
- Modify: `crates/lingtai-serve/src/lib.rs`（`AppState` 加 `pub oauth: Option<Arc<OAuthState>>`（None=零漂移）；`build_router_with_identities` 装配 oauth 子路由——**在 auth_mw layer 之前 merge 进主 router**，并给 auth_mw 加 `/oauth/*` 与 `/.well-known/oauth-*` 公开放行（沿 POST /login 免鉴权先例）；`run()` 装配 OAuthState）
- Create: `crates/lingtai-serve/tests/oauth_as.rs`（集成测试）

**Interfaces:**
- Consumes: Task 1 的 `OAuthCfg`/`sign_jwt`；`AuthIdentities::resolve`（authorize 判登录态：cookie `lingtai_auth` → resolve → AuthContext）；`crate::login` 管道不改——登录复用 GET `/login` 表单（三形态），**`/login` 表单需带 `next` 跳回**（Modify `crates/lingtai-serve/src/auth.rs`：`login_form_body` 加 hidden `next` 字段、`login_submit` 成功后 302 到 next 而非 `/`——**next 白名单：以 `/` 开头且不以 `//` 开头且不含 `\`**，违规回 `/`（防开放重定向）；GET `/login?next=` 渲染时嵌入）。
- Produces:
  - `pub struct OAuthState { pub cfg: OAuthCfg, pub identities: Arc<AuthIdentities>, pub clients: std::sync::Mutex<std::collections::HashMap<String, Vec<String>>>, pub codes: std::sync::Mutex<std::collections::HashMap<String, PendingCode>>, pub now: std::sync::Arc<std::sync::atomic::AtomicU64> }`（`PendingCode{client_id, redirect_uri, challenge, sub, is_super, exp}`；`now` AtomicU64 测试时钟注入 0=系统时钟——沿 M69 tick 注入精神；clients HashMap 是 kv 的内存缓存层，启动时从 kv 惰性加载或直接读写 kv——**裁定：直接读写 kv，无缓存**（注册频度极低，简单优先），`clients` 字段删除，改 `pub kv: Arc<Lingtai>` 经 AppState 直取）
  - 端点：`GET /.well-known/oauth-authorization-server`（issuer/token_endpoint/authorization_endpoint/grant_types=["authorization_code"]/response_types=["code"]/code_challenge_methods=["S256"]/registration_endpoint，issuer 从请求 Host 头推导 `http://{host}`，无 Host 用 `lingtai` 字面量）；`GET /.well-known/oauth-protected-resource`（`{"authorization_servers":[<issuer>]}`）；`POST /oauth/register`（JSON `{client_name?, redirect_uris[]}` → 201 `{client_id, client_name?, redirect_uris}`；client_id = ULID；redirect_uris 空/缺 → 400；落 dream_state kv `oauth:client:{id}` 值 JSON；**重复 POST = 新 client**（追加语义不做——R-M73-3 说「重复 redirect_uri 追加」指测试可注册多个含同 uri 的 client，非同 client 追加））；`GET /oauth/authorize`（校验 client_id 存在/redirect_uri 精确匹配白名单/response_type=code/code_challenge_method=S256/有 challenge（43-128 字符 base64url）→ 未登录 302 `/login?next=<urlencode(authorize 完整 URL)>` → 已登录渲染同意页（零 JS 表单：client 名/请求资源（resource 参数或「lingtai 记忆服务」）/超管授权警示横幅（登录者是超管时显示）/同意+拒绝按钮，POST 回 `/oauth/authorize` 带 hidden 表单域回传全部 query 参数）；`POST /oauth/authorize`（表单：decision=approve/deny + 回传域；deny → 302 `redirect_uri?error=access_denied&state`；approve → code=ULID 入 codes（exp=now+60）→ 302 `redirect_uri?code&state`）
- [ ] **Step 1: 失败测试**（tests/oauth_as.rs，Router 装配带 identities+oauth 态）：
  - well-known×2：在场 200 JSON 键断言 + issuer 形态；**oauth None 态两路由 404**（零漂移锚）
  - register：合法 → 201 + client_id ULID 形态断言 + kv 落盘（重启态再查=另一 OAuthState 实例同 Lingtai 下 register 后 authorize 可用）；redirect_uris 空 400
  - authorize 参数矩阵：未知 client 400 / redirect_uri 不匹配 400 / response_type≠code 400 / method=plain 400 / 缺 challenge 400 / challenge 非 43-128 400
  - 未登录 authorize → 302 `/login?next=...`（next 白名单往返：构造登录 cookie 后带 next 提交 `/login` 成功 302 回 authorize）
  - 同意页：GET 已登录 200 含表单与 client 名；POST approve → 302 `redirect_uri?code&state`；POST deny → `error=access_denied`；超管登录同意页含警示横幅
  - login next 白名单：`next=//evil.com` 提交成功后 302 `/` 非 `//evil.com`
- [ ] **Step 2: 确认红** → **Step 3: 实现**（上述接口；同意页沿 ui::page/login_form_body 模板风格；html_escape 全动态文本）→ **Step 4: 绿** → **Step 5: Commit** `feat(m73): AS 端点组——well-known×2/register kv/authorize 同意页/login next 跳回`

### Task 3: token 交换 + auth_mw 第五通道 + RS 面 e2e

**Files:**
- Modify: `crates/lingtai-serve/src/oauth.rs`（token 端点）
- Modify: `crates/lingtai-serve/src/auth.rs`（auth_mw 第五通道 + `/oauth/token` 公开放行 + 无凭证 /mcp 401 带 resource_metadata 挑战头——**仅 oauth 在场时**）
- Modify: `crates/lingtai-serve/src/lib.rs`（装配：AuthIdentities 与 OAuthState 的关联——auth_mw state 需能拿到 signing_key 验签；**裁定：AuthIdentities 加 `pub(crate) jwt_key: Option<Vec<u8>>` 字段**（装配时从 OAuthCfg 填），auth_mw 判 JWT 时取用；`AuthIdentities::single_super`/测试构造处补 None 零漂移）
- Create: `crates/lingtai-serve/tests/oauth_flow.rs`（全链 e2e）

**Interfaces:**
- Consumes: Task 2 的 `OAuthState`/`PendingCode`/端点组。
- Produces:
  - `POST /oauth/token`（form-urlencoded：grant_type=authorization_code/code/code_verifier/client_id/redirect_uri）→ 验 code（**remove-then-check 单锁**：取出即删，不存在/过期/双花 → 400 invalid_grant）→ 验 client_id/redirect_uri 与 PendingCode 一致 → PKCE：`b64url(sha256(verifier))` == challenge（恒时比较）→ `sign_jwt`（claims：iss=issuer、aud=resource 参数或 `lingtai-mcp`、sub、super、iat、exp=now+ttl、jti=ULID）→ 200 `{access_token, token_type:"Bearer", expires_in}`；grant_type 其他 → 400 unsupported_grant_type
  - auth_mw 第五通道：三通道（Bearer/X/cookie）未命中后、login 公开段之前——**Bearer 值是三段式（两 `.`）且 jwt_key 在场** → `verify_jwt` → 命中 `AuthContext{user: sub, is_super: super}` 注入（**进入既有 `/mcp` 门判定——零改动自然分流**）→ 验签失败 401 + `WWW-Authenticate: Bearer error="invalid_token"`
  - 无凭证且 oauth 在场且（path == `/mcp`）：401 + `WWW-Authenticate: Bearer resource_metadata="/.well-known/oauth-protected-resource"`（MCP client 发现锚）；oauth 不在场 → 既有 unauthorized_response 原样（零漂移）
- [ ] **Step 1: 失败测试**（tests/oauth_flow.rs 全链）：
  - **完整流**：register → GET authorize（登录 cookie）→ POST 同意 → 302 取 code+state → POST token（S256 verifier 对）→ 200 access_token 三段式 → claims 解出 sub/exp/super 断言
  - 失败矩阵：verifier 错 400 / code 复用 400 / code 超 TTL 400（OAuthState.now 注入 +65）/ client_id 不符 400 / redirect_uri 不符 400 / grant_type=client_credentials 400
  - **RS 面**：超管登录授权 → JWT 带 `Authorization: Bearer` GET `/mcp`（MCP initialize POST）→ 非 403（过 M9-T4 门，2xx 或 MCP 协议响应）；普通用户（users 表建普通 token 登录）授权 → JWT → `/mcp` 403（M9-T4 语义锚）+ JWT 过 `/api/memories`（GET 带 JWT）→ 200（REST ACL 完整可用）
  - 过期 JWT（OAuthState.now 注入）→ `/api/memories` 401 + invalid_token 头
  - 无凭证 `/mcp` + oauth 在场 → 401 + resource_metadata 头；**oauth None → 无该头**（零漂移锚）
  - 旧通道并存：超管静态 token 直连 `/mcp` 照常（既有测试不改照绿）
  - **零漂移锚**：oauth None 态全 router——既有 tests 照绿（跑 `cargo test -p lingtai-serve`）
- [ ] **Step 2: 红** → **Step 3: 实现** → **Step 4: 绿** → **Step 5: Commit** `feat(m73): token PKCE 交换 + auth_mw JWT 第五通道——/mcp 超管直连/REST 完整 ACL/零漂移锚`

### Task 4: 文档滚动 + 计数

**Files:**
- Modify: `docs/configuration.md` + `docs/configuration.zh-CN.md`（`[auth.oauth]` 段参考：signing_key/token_ttl_secs/生成建议 openssl rand -base64 48/远程托管启用配方 + 普通用户走 local 网关指引）
- Modify: `docs/api.md` + `docs/api.zh-CN.md`（五新路由入表——计数 48→53；`/mcp` 认证形态说明：超管 JWT/静态 token、普通用户网关）
- Modify: `docs/architecture.md` + `docs/architecture.zh-CN.md`（认证四形态→五形态段补 OAuth；授权码流数据流七步图引 spec）
- Modify: `docs/deployment.md` + `docs/deployment.zh-CN.md`（远程托管形态：OAuth 启用/MCP client 接入步骤/Claude Code 直连配置示例 + 反代 Host 头注意事项（issuer 推导））
- Modify: `config.example.toml`（**零生效键铁则**——只加注释块示例 `[auth.oauth]`，全注释）
- Modify: `CLAUDE.md`（api.md 计数 48→53 同步）

**Interfaces:** 无代码——纯文档。计数链以 `grep -rn "48 路由\|48 routes\|/api/search" docs/api.md` 核对每处。

- [ ] **Step 1: 八文档全改**（双语对照逐节）→ **Step 2: 计数链核对**（`git grep -n "48" docs/api.md docs/api.zh-CN.md CLAUDE.md | grep 路由` 逐处确认 53 无漏；M64/M72 计数漏更教训——`git log -S` 逻辑链闭合）→ **Step 3: Commit** `docs(m73): OAuth 文档滚动——configuration/api 53 计数/architecture 五形态/deployment 远程托管（双语）`

---

## 任务间接口契约（SDD 装配用）

- T1 产 `hmac_sha256`/`b64url_*`/`sign_jwt`/`verify_jwt`/`OAuthCfg`/`validate_oauth` —— T2/T3 消费。
- T2 产 `OAuthState`（kv clients + codes + now 时钟）/四端点/login next —— T3 消费 PendingCode 与时钟。
- T3 产第五通道 —— T4 文档描述行为。
- 全程 sqlite 测试即可（client 走 dream_state kv 在 sqlite 主库）；PG 面零新表零迁移——全量时专用库组按惯例 lingtai_m73/m73pg/m73age 建。

## 风险与裁定记录

- **M9-T4 门与 R-M73-5 的矛盾**（探查发现）：MemServer 无逐请求身份、scope 客户端声明——放行普通用户 JWT 直连 = 提权。裁定=super claim 跟随授权者 + 门零改动 + 工具层身份贯穿递延（spec 7ce6028 已落 R-M73-4/5/8 修订）。
- **RFC 7515 A.2 向量**：手算 base64url 测试向量成本高——以 RFC 4231 HMAC 向量 + b64url RFC 4648 向量 + 往返/tamper 测试组合覆盖（T1 Step 1 记录）。
- **register 频度**：无认证开放（RFC 7591）——M68 限流已覆盖 `/oauth/*`（api 子 router 同层）——T2 验证限流面确实盖到新端点（装配在 api::router 之外时要并入限流层——**装配裁定：oauth 子路由 merge 进带限流的 api router 同层**）。
