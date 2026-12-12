# M68：per-user 限流（T-7）设计 spec

- **日期**：2026-11-27
- **领取**：T-7（backlog 第三梯队低优先——前序可自主项已清空）；监督会话自领（M67 被 embed-instruction 线占用让号）
- **基点**：main a1f897c
- **量级**：小中（中间件 + 配置 + 测试）
- **业界参照**：GitHub API / nginx 限流（固定窗计数 + 余量头）；tower 生态（governor 无锁——**未采**：单机 per-user 键空间小，手写固定窗足够且零新依赖）

## §0 裁定表（R-M68-N）

| # | 裁定 | 依据/成本 |
|---|---|---|
| R-M68-1 | **算法 = 固定窗计数**（60s 窗，per-key 计数，周期翻转）——手写 `RwLock<HashMap<String, Cell>>`（key=token 指纹，Cell={window_start, count}），惰性过期清理 | 单机键空间小（用户数级）；可解释、Retry-After 好算；governor 引依赖不值 |
| R-M68-2 | **限流键 = 认证 token 的 sha256 前 16 hex**（token 指纹）——**无鉴权态恒放行**（单机场景限流无意义，且无键可分）；**不豁免超管**（防滥用不分身份） | 中间件层轻提取（Authorization Bearer/Cookie 提 token 串哈希——不查库不解析用户）；无鉴权=无键=放行零漂移 |
| R-M68-3 | **配置 additive**：`[server] rate_limit_per_min = 0`（缺省 0 = 关，**零漂移门**——关时不挂中间件不占内存）；>0 启用 | config.example.toml 零生效键冻结——**不加进 example**（只进 configuration.md 与代码默认）……核查：example 冻结是「零生效键」（注释可以加）——加注释行+文档，生效键只在真实 config |
| R-M68-4 | **挂载面**：`/api/*` 全部路由 + `/mcp`（HTTP 层 429，MCP wire 零变化——限流是传输层防护非 wire 语义）；**挂载点 = router() 构建尾 `.layer(from_fn_with_state)`**（认证后语义近似：token 提取在中间件内独立做，不依赖 handler 的 guard） | 一层覆盖；MCP 429 对 client 是 HTTP 错误重试面（MCP 协议允许传输层错误） |
| R-M68-5 | **响应契约**：超限 → `429 Too Many Requests` + `Retry-After: <秒>`（窗剩余）+ `X-RateLimit-Limit` / `X-RateLimit-Remaining: 0`；未超限 → 不加头（**零漂移**——启用且未超限时也可加 X-RateLimit-* 头？裁定：启用时恒加 Limit/Remaining 两头〔可观测性〕，关闭时零头零行为） | 业界惯例头；关闭态字节级零漂移 |
| R-M68-6 | **递延**：全局限流（跨用户总闸）、滑动窗/令牌桶、按路由差异化配额、Redis 分布式限流（集群形态）、IPv4/CIDR 规则 | 单机 MVP 不需要；真需求再上 |

## §1 问题

团队多用户部署（M50 users/LDAP）下，单用户失控客户端（循环轮询/重试风暴）可拖垮单机 serve（sqlite 写锁/LLM 调用面）。业界托管平台标配 per-user 限流，自托管同需。

## §2 方案

### 组件

| 组件 | 落点 | 说明 |
|---|---|---|
| `RateLimiter` | serve 新文件 `rate_limit.rs` | 固定窗：`HashMap<String, Cell>` + RwLock；`check(key) -> Decision{Allow(remaining), RetryAfter(secs)}`；惰性清理（check 时顺带扫过期——或周期 task，取惰性：单机键少） |
| 中间件 | `rate_limit.rs` `async fn rate_limit_mw` | 提 token（Authorization Bearer / cookie auth_token 两通道——沿 auth.rs 提取口径）→ sha256 前 16 hex 键 → check → 429 或放行+头注入 |
| 接线 | `api.rs` router()/mcp router 构建尾 layer；AppState 加 `rate_limiter: Option<Arc<RateLimiter>>`（None=关） | lib.rs AppState 扩字段（编译器指路构造点） |
| 配置 | ServeConfig `[server] rate_limit_per_min: u64`（默认 0） | serve 启动装配 |

### 边界

- token 提取失败/无 token（无鉴权态）→ 放行（R-M68-2）。
- 窗口边界并发：RwLock 写锁内 check-and-increment 原子（单机足够；不用原子 CAS 优化）。
- 键空间增长：每 key 一 Cell（~100B），万用户级 ~1MB——惰性清理兜底（check 遍历时清过期窗）。

## §3 测试设计

1. **限流器单测**（rate_limit.rs）：窗内计数/窗翻转重置/多键隔离/惰性清理。
2. **中间件 e2e**（serve tests）：配置 2/min → 第 3 请求 429 + Retry-After/Remaining 头值断言；两 token 隔离；无鉴权态恒放行；**缺省（0）零漂移**——既有全部测试不改照绿（无头无行为）。
3. **MCP 面**：/mcp 限流 429 一条（HTTP 层，wire 不变）。

## §4 边界与不做

- R-M68-6 递延项全不做；`config.example.toml` 冻结不破（注释行说明即可——核查 R-SCRPT 冻结口径后落）；CLI/MCP/迁移零改动；计数零变化（无新路由——中间件非端点）。

## §5 风险

| 风险 | 处置 |
|---|---|
| token 提取口径与 auth.rs 漂移（cookie 名/头形态） | 提取逻辑引用 auth.rs 同源常量/函数（不复制）；review 点 |
| 限流误伤 hooks/watch 轮询 | 缺省关（0）；文档给推荐值指引（如 300/min） |
| AppState 扩字段波及构造点 | 编译器指路机械适配（M62 先例） |
