# M73：MCP OAuth（T-9）——/mcp 远程托管授权流 设计 spec

- **日期**：2026-11-28；**领取**：T-9（用户裁定开工——AskUserQuestion「开 T-9 MCP OAuth」）；监督会话
- **基点**：main a60266c；**量级**：大（AS 三端点+PKCE+JWT+/mcp RS 面+测试矩阵）
- **业界参照**：MCP Authorization 规范（2025-03-26 初版/2025-06-18 修订——HTTP 传输 MCP server = OAuth Resource Server + 外部或内置 AS + PKCE 强制 + 动态注册 SHOULD + resource indicators RFC 8707）；mcp.mem0.ai（OAuth+API key 并存）、supermemory（按空间授权）。**形态裁定：内置轻量 AS**（自托管无外部依赖——Auth0/Keycloak 对接递延）。

## §0 裁定表（R-M73-N）

| # | 裁定 | 依据/成本 |
|---|---|---|
| R-M73-1 | **内置轻量 AS**：`/.well-known/oauth-authorization-server`（issuer/token_endpoint/authorization_endpoint/grant_types=authorization_code/response_types=code/code_challenge_methods=S256/registration_endpoint）+ `/.well-known/oauth-protected-resource`（RS 元数据：authorization_servers 指自体）——**仅在 `[auth.oauth]` 配置在场时挂载**（缺省无此段=零漂移——两元数据路由不出现） | 自托管一体；外部 AS 对接递延 |
| R-M73-2 | **授权码 + PKCE（S256 强制）**：`GET /oauth/authorize?client_id&redirect_uri&response_type=code&code_challenge&code_challenge_method&state&resource?` → 未登录跳 `/login?next=` 复用既有登录面（三形态全通）→ 已登录出**授权同意页**（零 JS 表单：显示 client 名/请求资源/同意拒绝按钮）→ POST 同意 → 302 `redirect_uri?code&state`；code 一次性 60s TTL（内存 HashMap+过期清扫——**内存态裁定**：code 是 60s 一次性短凭证，崩溃丢失=用户重点一次，不值得持久化） | MCP 规范强制 PKCE；登录复用=四形态身份源全兼容 |
| R-M73-3 | **client 注册面**：`POST /oauth/register {client_name?, redirect_uris[]}` → `{client_id, client_secret?}`——**public client（无 secret，MCP client 皆公开客户端 PKCE 护持）**；注册即记（内存或 kv——**dream_state kv 持久**：client_id/redirect_uris 白名单须跨重启，写 `oauth:client:{id}`）；**redirect_uri 必须预注册匹配**（开放重定向防线） | RFC 7591 简化 public 形态；MCP client（Claude Code 等）是本地公开客户端 |
| R-M73-4 | **token 签发**：`POST /oauth/token`（grant_type=authorization_code+code+code_verifier+client_id+redirect_uri）→ `{access_token, token_type=Bearer, expires_in, scope?}`——access_token = **JWT HS256**（`[auth.oauth] signing_key` 配置必填 32+ 字节；claims：iss/aud=resource 或 `lingtai-mcp`/sub=用户名/exp 60min/iat/jti ULID/**super=bool——授权时登录者身份级别**（超管授权的 client 得超管 JWT，普通用户授权得普通 JWT——授权跟随用户是标准语义，同意页对超管明示「将授予管理员权限」））；code_verifier 校验 S256 | 无状态验签（/mcp 每请求验 JWT 无库查）；refresh_token 递延（60min+重授权流程短） |
| R-M73-5 | **JWT 通道**：auth_mw 扩第五通道——`Authorization: Bearer <JWT 三段式>` 识别（heuristic：两 `.` 分三段）→ HS256 验签+exp/iss/aud → `AuthContext{user: sub, is_super: super claim}`；无效 JWT → 401 + `WWW-Authenticate: Bearer error="invalid_token"`；无任何凭证且 oauth 在场 → 401 + `WWW-Authenticate: Bearer resource_metadata="/.well-known/oauth-protected-resource"`（MCP client 发现锚）。**/mcp 门 M9-T4 零改动**：超管 JWT 过门直连（消除长期 token 分发面）；普通用户 JWT 403——**普通用户 MCP 接入走 `lingtai local` 网关**（stdio→REST 转发，REST 面已有完整 scope ACL）。探查结论：MemServer 无逐请求身份（scope 客户端声明），放行普通用户直连=提权；工具层身份贯穿+scope 钳制是跨 crate 架构项 → R-M73-8 递延 | 五通道并存零漂移（无 oauth 段时 JWT 识别不激活）；user_tokens 表不记 JWT（无状态，审计靠 MCP 层） |
| R-M73-6 | **scope**：v1 单 scope `mcp`（token 带/不带均放行——**不裁权限粒度**，用户身份即 ACL 面）；细粒度递延 | 灵台无 scope 体系；MCP 八件套已有 owner/scope ACL |
| R-M73-7 | **缺省零漂移**：`[auth.oauth]` 段缺席 = 全部新路由不挂载/JWT 通道不激活/行为逐字节不变；既有测试不改照绿 | 配置门控铁则 |
| R-M73-8 | **递延**：refresh_token、外部 AS 对接（issuer 外指）、client 凭证轮换、scope 细粒度、token 撤销名单（jti 黑名单）、按空间授权（supermemory 形态）、**MCP 工具层身份贯穿+scope 钳制**（~~普通用户直连 /mcp~~ **已落 M76/M78**）、~~匿名限流~~、~~team ACL~~ | v1 完整授权码流已满足 MCP client 接入（超管直连+普通用户网关）。**2026-11-28 用户三裁定终态：refresh_token 不做（access 长效+过期重授权流程短够用）/ 匿名限流不做（内网信任定位+反代 limit_req 兜底口径成立）/ team ACL 不做（M48 三档+is_member 门现状够用）**——余外部 AS/client 轮换/scope 细粒度/jti/按空间授权维持远期递延（无重启需求） |

## §1 问题
`/mcp` 现仅 bearer token（三通道）——远程托管形态（公网 MCP client 接入）需标准 OAuth：client 经浏览器授权拿短期 token，无长期静态 token 泄露面。

## §2 方案

### 端点与数据流

```
MCP client（Claude Code 等）                        lingtai serve
  │ ①GET /mcp 无凭证 ──────────────────────→ 401 + WWW-Authenticate(resource_metadata)
  │ ②GET /.well-known/oauth-protected-resource → {authorization_servers:[self]}
  │ ③GET /.well-known/oauth-authorization-server → AS 元数据
  │ ④POST /oauth/register（首次）──────────→ client_id（kv 持久）
  │ ⑤浏览器 GET /oauth/authorize?...&code_challenge=S256
  │    └→ /login（未登录）→ 同意页 → 302 redirect_uri?code&state
  │ ⑥POST /oauth/token(code+verifier) ─────→ JWT access_token(60min, super claim)
  │ ⑦GET /mcp Authorization: Bearer <JWT> ──→ 验签 → 超管 JWT 过 M9-T4 门 → MCP 会话
  │    （普通用户 JWT 撞门 403——MCP 接入走 lingtai local 网关，JWT 过 REST 完整 ACL）
```

### 组件落点

| 组件 | 文件 | 说明 |
|---|---|---|
| OAuthCfg + 装配 | lib.rs `[auth.oauth] {signing_key, token_ttl_secs?}` | 在场性门控一切新面 |
| AS 端点组 | serve 新 `oauth.rs`：well-known×2 + `/oauth/register` + `/oauth/authorize`（GET 出同意页/POST 同意发码）+ `/oauth/token` | code 与 pending 授权内存（60s TTL 清扫）；client kv 持久 |
| JWT 签发/验签 | `oauth.rs`（HS256 手写 HMAC 复用 M64 手写 HMAC-SHA256 原语？——HMAC 已有 `hmac_sha256_hex`，JWT 需字节版 `hmac_sha256`——提为字节函数+base64url；**不引 jsonwebtoken 依赖**沿 R-M8-2 手写精神） | base64url 编解码手写（标准字母表无 padding） |
| 同意页 | `oauth.rs` 零 JS 表单（沿 ui.rs 模板风格） | 复用登录会话 cookie |
| auth_mw 第五通道 | auth.rs | JWT 三段 heuristic+验签→AuthContext |
| 文档 | configuration.md（oauth 段）/api.md（新路由计数滚动 48→53：well-known×2+register+authorize+token）/architecture.md（认证五形态→六形态）/deployment.md（远程托管形态） | 双语 |

### 安全边界

- redirect_uri 严格预注册匹配（防开放重定向）；state 透传不校验内容（client 责任，MCP 规范）；code 一次性（用后即删）+60s TTL；PKCE S256 强制（plain 拒）；signing_key <32 字节启动报错；同意页 CSRF——同源表单+登录会话（沿 /login 既有防护形态）；timing 恒时比较沿 auth.rs 既有精神。

## §3 测试设计

1. **注册**：register→client_id/redirect_uris 落 kv；重复 redirect_uri 追加。
2. **授权码全链 e2e**：register→authorize（登录+同意）→302 code→token（verifier 对）→JWT 三段可解/iss/aud/sub/exp/**super claim**（超管登录→super=true→/mcp 放行；普通用户→super=false→/mcp 403 M9-T4 语义锚）断言；verifier 错 400；code 复用 400；code 超 TTL 400（注入时钟）；PKCE plain 400。
3. **RS 面**：JWT 过 /mcp → MCP initialize 成功（sub 身份）；过期 JWT 401+WWW-Authenticate；无凭证+oauth 在场 401+resource_metadata；**无 oauth 段**→全部新路由 404+JWT 通道不激活+既有全测试照绿（零漂移锚）。
4. **旧通道并存**：既有 bearer token（超管直连语义）与 JWT 并行可用。
5. 计数滚动 53（api.md 双语+CLAUDE.md）。

## §4 边界与不做
R-M73-8 全清单；迁移零新增（client 用 kv）；CLI 零变化；MCP wire 零变化（认证是 HTTP 层）。

## §5 风险

| 风险 | 处置 |
|---|---|
| JWT 手写实现缺陷（编码/时序） | base64url/JWT 向量锁测（RFC 7515 测试向量）；HMAC 恒时比较；终审安全重点 |
| code 并发竞态（同 code 双请求） | HashMap 单锁内 remove-then-check（拿即删） |
| 同意页 CSRF/会话固定 | 复用 /login 会话 Cookie 既有防护；同意 POST 校验登录态 |
| client kv 无限增长 | 注册无认证（RFC 7591 开放）——**终审 I-2 纠错**：M68 限流中间件对匿名流量空转（无 token = 无键 = 纯透传），匿名 register 无程序性限流；v1 边界 = 内网信任定位 + 反代 `limit_req` 兜底（deployment 形态 D 明文）；匿名 IP 指纹限流递延（动 M68 语义须独立裁定） |
