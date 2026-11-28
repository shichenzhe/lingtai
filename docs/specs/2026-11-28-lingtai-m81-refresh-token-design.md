# M81：refresh_token——OAuth 授权码流完备（60min 后免重授权） 设计 spec（精简）

- **日期**：2026-11-28；**领取**：M73 R-M73-8 递延项（用户「继续做」授权推进）；监督会话
- **基点**：main ee81226；**量级**：单任务（oauth.rs 扩展+token 端点第二 grant 分支+测试）
- **业界参照**：RFC 6749 §6（refresh_token grant：旋转推荐——本实现取 rotate-on-use 防重放）；MCP client 长会话形态（Claude Code 重启免浏览器重授权）。

## §0 裁定

| # | 裁定 | 依据 |
|---|---|---|
| R-M81-1 | **签发**：authorization_code grant 成功时响应加 `refresh_token` 字段——随机 32 字节 hex（服务端生成，同 user token 形态）；持久 kv `oauth:refresh:{token}` → JSON `{sub, is_super, client_id, resource, exp}`；**TTL 30 天固定**（v1 不加配置键——config.example.toml 零生效铁则+单值不值得配置面；注释言明） | refresh 是长期凭证须跨重启（code 的内存态裁定不适用） |
| R-M81-2 | **刷新**：token 端点 `grant_type=refresh_token` 分支——验 refresh 在场（kv 查）+未过期+client_id 匹配 → **rotate**（旧 refresh 即删、发新 refresh+新 access）→ 200 同 authorization_code 响应形态。旧 refresh 复用 → 400 `invalid_grant`（已删自然拒——防重放） | RFC §6 旋转推荐 |
| R-M81-3 | **scope/client 绑定**：刷新时 client_id 必须与签发时一致（不匹配 400）；resource 沿用签发时的（刷新请求不带 resource——绑定不变） | client 绑定防跨 client 盗用 |
| R-M81-4 | **零漂移**：oauth None 态不变；既有 authorization_code 流测试照绿（响应多一个键是 additive——`refresh_token` 新键不破坏既有断言）；refresh token 不过 auth_mw（它只进 token 端点换 JWT，不直接用） | additive 铁则 |
| R-M81-5 | **递延**：refresh 撤销 API（按 client/user 吊销清单）、refresh_token 轮换可配置 TTL、PKCE on refresh（RFC 7636 §4.5 可选形态）；**审查追加备注（2026-11-29）**：rotate 的 kv get→delete 并发窗（并发双发理论可双双成功——终态=两条活链，前置是攻击者已持 token；低成本收口形态=OAuthState 内 Mutex 串行化 codes/refresh 同款，不值得为此扩 backend trait） | v1 旋转+30d 已消除重授权痛点 |

## §1 问题

M73 后 access_token 60min 过期须重走浏览器授权——MCP client 长期使用形态（每日重启）每小时的浏览器打断不可忍。

## §2 测试设计

1. 签发：authorization_code 流 200 响应含 refresh_token（32 字节 hex 断言）+ kv 落盘（另一 OAuthState 实例可见——持久证）。
2. 刷新流：refresh grant → 200 新 access（JWT 可验/sub/is_super 断言）+**新 refresh ≠ 旧**（旋转）；旧 refresh 复用 → 400。
3. 绑定：client_id 不匹配 400；过期（now 注入 +31d）400。
4. 既有流照绿：oauth_flow 全套（authorization_code 断言不破——多键 additive）。
5. 零漂移：oauth None 态（既有锚）。

## §3 边界

不加配置键；不加 REST 管理面；audit 事件不加（token 签发是 AS 面非 events 审计流——与 M73 同口径）。
