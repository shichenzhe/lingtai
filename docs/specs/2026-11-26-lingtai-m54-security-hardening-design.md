# M54 安全加固（SEC-1..4：token TTL / 启动警告 / cookie Secure / ?token= 日志面）

> 状态：设计档（短设计经用户 2026-11-26 批准「按你推荐继续」；来源 = 2026-11-26 管理员判定路径安全审查 + gap-backlog SEC 节）。
> 前置：SEC-1 依赖 M50 v16 `user_tokens`（已合并 d566cb7）——**已满足**。

## 0. 范围与裁定

| 裁定 | 内容 |
|---|---|
| **R-M54-1** | SEC 批次四项一个里程碑收口；全部 **additive 零漂移**（缺省行为逐字节不变） |
| **R-M54-2** | TTL 只做**按次登录可选**（`expires_in_secs`），不做服务端全局缺省 TTL——全局缺省会自动过期长寿命 watch token，属危险漂移；配置面缺省恒「永久」（边界记录，读数后议） |
| **R-M54-3** | SEC-2 收缩为**启动警告 only**——doctor 是客户端视角，看不到服务端 bind/鉴权配置；无鉴权部署的告警责任归启动日志（边界如实记录，不向 /api/index 加键——避免动既有响应形状的断言面） |
| **R-M54-4** | SEC-4 的 nginx 缓解 = access log 用 `$uri` 不记 `$request`（不落 query string，最简且无正则维护面）+ 注释指路；文档明示 `?token=` 的日志/历史书签风险与 `/login` 引导 |

**非目标**：服务端全局 TTL 配置、过期 token 行的物理清理调度（查询惰性过滤即可；purge 留 backup/调度器远期）、静态加密（T-8）、限流（T-7）。

## 1. SEC-1 token TTL

- **v17 迁移（双后端同形）**：`ALTER TABLE user_tokens ADD COLUMN expires_at TEXT`（NULL = 永久）。`TokenRecord` 增 `expires_at: Option<String>`（RFC3339 UTC，与 created_at 同格式——字符串序可比）。
- **认证过滤**：`find_user_by_token_hash` 的 JOIN 加 `(t.expires_at IS NULL OR t.expires_at > <now_rfc3339>)`——过期即 401（与未知 token 同语义，不新增 401 变体）。
- **签发面**：`issue_token` 增参数 `expires_at: Option<&str>`（workspace 内部 API，M50 引入无外部消费方）；`reset_user_token` 恒 NULL（管理员重置 = 新永久 token，现状零漂移）；JIT 建号首枚**同样尊重 TTL**（`create_user` 扩 `expires_at: Option<&str>` 参数，镜像 `issue_token` 形态——workspace 内部 API，M50 引入无外部消费方）。〔勘误 2026-11-26 协调器裁定：原文「JIT `create_user` 首枚恒 NULL」与 SEC-1 泄漏收口目标相悖——用户显式 `--ttl-secs` 却拿永久 token 是静默降级安全语义；修正为 JIT 尊重 TTL，`None` 调用点（管理员建号/无 TTL 登录）零漂移不变。〕
- **REST**：`POST /api/auth/login` body additive 可选键 `expires_in_secs: u64`（钳 60..31_536_000 即 1 分钟..365 天；缺省/0 = 永久）——MCP wire 不动（REST-only additive）。
- **CLI**：`lingtai login --ttl-secs <N>`（缺省 = 永久；透传 `expires_in_secs`）。
- **UI**：令牌子页列表加「到期」列（`—`/时间）；无新操作面。
- **审计**：`user.token_issued` payload 增 `expires_in_secs`（additive，缺省不带键）。

## 2. SEC-2 无鉴权 + 非 loopback 启动警告

- 启动（serve `run()`）：`[server] auth_token` 缺失 **且** bind host ∉ {`127.0.0.1`, `::1`, `localhost`} → `tracing::warn!` 一行中文（指路 `[server] auth_token` 与 docs/deployment；措辞含「内网信任期」定位说明）。多用户态不警告（已有鉴权）。
- bind 解析：取 `bind` 配置 host 部分（`SocketAddr` 或 `host:port` 字符串拆分；解析失败按非 loopback 处理——保守方向）。

## 3. SEC-3 cookie Secure

- `[server] cookie_secure`（bool，缺省 false）——开启后 `set_auth_cookie`（M50 单一 choke point）追加 `; Secure`。`?token=` 换 cookie 流与 `/login` 表单流同吃。example 两文件加注释行（零生效键）。

## 4. SEC-4 `?token=` 日志面收口

- `environments/cluster/` nginx 样例：`log_format` 用 `$uri` 替换 `$request`（query string 不落日志）+ 注释说明缘由（`?token=` 凭证过日志面）。
- `docs/deployment.md`（双语）：新增「凭证与日志面」小节——`?token=` 的 access log/浏览器历史/书签风险、nginx `$uri` 配方、LDAP 态人类走 `/login` 的引导。
- `README`/登录提示页不改（`/login` 提示页是冻结敏感面——M50 golden 逐字节锁，不动）。

## 5. 零漂移论证

未配置任何新键 = 四项全部不激活：无 TTL（恒 NULL 列 + 无参数键）、无警告条件（auth_token 在场即不警；缺省 bind 0.0.0.0 会警——**这是 SEC-2 的有意行为**：缺省无鉴权 + 全网卡本就该警；既有测试若断言启动日志面需核（预期无——测试不断言日志），冒烟照旧）；cookie 无 `Secure`；nginx 样例非运行面。既有测试 + accept-m3 不改照绿。

## 6. 测试矩阵

- **v17 迁移**：旧库（v16）升级无感——既有 token 照常认证、`expires_at` 恒 NULL（双后端）。
- **TTL 语义**：签发带 TTL → 过期前认证通过 / 时间伪造过期后 401；永久 token 不受影响；`expires_in_secs` 边界钳制（<60 → 400 或钳 60——**裁定：钳 60 并在响应/文档明示，不 400**，减少 CLI 侧分支）；reset 恒永久、JIT 尊重 TTL（勘误同上）；审计 payload 键。
- **SEC-2**：无鉴权+0.0.0.0 → 捕获 stderr/warn 断言（实现层用可测 hook 或直接函数级单测判定式）；auth_token 在场 → 无警；127.0.0.1 → 无警。
- **SEC-3**：false → cookie 串无 Secure；true → 有（复用 M50 cookie 形态断言先例）。
- **SEC-4**：样例 conf 静态断言（`$uri` 在 log_format、`$request` 不在）或文档 grep——轻量即可。
- **全量门**：test-all 四段 rc=0（容器矩阵）。

## 7. 文档滚动

configuration.md（+zh）：`expires_in_secs`/`--ttl-secs`/`cookie_secure` 键；api.md（+zh）：login 行 additive 键 + 令牌子页列；deployment.md（+zh）：§凭证与日志面 + SEC-4；architecture.md（+zh）：§5 认证面补 TTL/cookie_secure 一句、迁移账 v17；CLAUDE.md 迁移账一句；README 特性行不动（安全加固非用户特性）；backlog 回标 M54 状态。

## 8. 验收口径

不新增 accept 脚本（R-SCRPT-2）；cargo 测试 + e2e（login --ttl-secs 全链：CLI login 带 TTL → token 短窗可用 → 过期 401）覆盖；test-all 四段 rc=0。
