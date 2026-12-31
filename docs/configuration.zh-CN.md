# 配置参考（configuration）

[English](configuration.md) | 简体中文

本文是 lingtai **全部节/键/缺省/降级边界**的权威参考，覆盖两个配置面：

- **服务端配置文件**（`config.toml`，`lingtai serve` 消费），与
- **客户端配置**（`~/.lingtai/config.toml`，`lingtai` CLI 消费）。

写给部署或运行 lingtai 服务端的运维者，以及任何把 CLI 指向一个服务端的用户。

阅读顺序：[配置面速览](#配置面速览)是一张全节地图；§1–§15 与 §17–§18 是逐节参考（键/缺省/语义）；§16 汇总降级铁则、刻意不设的键与已移除键。

## 约定

- **`config.example.toml` 是唯一示例源**（本地单机形态）；团队 PG 部署模板另见 `config.server.example.toml`。
- **`config.example.toml` 是真实参考配置**：每个生效键都以缺省值在场——复制本文件为 config.toml 即得缺省行为零改；缺省=不写的能力段键（`[llm.*]` / `[auth.ldap]` / `[auth.oauth]`）以注释示例文档化——解除注释即启用。文档化键集与「缺省值与代码缺省一致」由 `crates/lingtai-server/src/config/tests.rs` 的 `example_config_effective_keys_frozen` 测试锁定（测试名承史实存——冻结本身已解除）。
- 派生可用配置：复制示例文件、改写需要的取值（如 bind / data_dir）、按需解注释，例如：

  ```bash
  sed 's|8420|9420|; s|\./data|/srv/lingtai/data|' config.example.toml > config.toml
  ```

- **降级铁则**：可选能力未配置时静默降级，绝不报错（全表见 §16）。
- 部署形态与运维背景见 [docs/deployment.zh-CN.md](deployment.zh-CN.md)；架构背景见 [docs/architecture.zh-CN.md](architecture.zh-CN.md)。

## 配置面速览

| 节 | 管什么 | 缺省姿态 |
|---|---|---|
| `[server]` | 监听地址、bootstrap token、集群角色、cookie Secure、per-user 与匿名限流、受信反代网段 | 零配置单机 |
| `[auth]` → `[auth.ldap]` / `[auth.oauth]` | 身份源：LDAP 登录、OAuth 授权服务器 | 两子段皆缺 = 两者皆关 |
| `[security]` | 存库机密（模型接入设置）的主密钥 | 未设 = 启动时在数据目录自动生成密钥文件 |
| `[storage]` / `[storage.postgres]` | 存储后端、BM25 通道、守卫探活 | sqlite + 本地 `./data` |
| `[backup]` | 快照滚动 | 开（300s 间隔、留 24） |
| `[llm.chat]` / `[llm.chat_small]` / `[llm.embedding]` / `[llm.reranker]` / `[llm.vision]` | LLM 能力 | 各段缺席 = 该能力关 |
| `[dream]` / `[dream.entity_graph]` | 离线固化各 pass | pass 缺省开；实体图谱**关** |
| `[governance]` | 写入审批门禁 | 空列表 = 直通 |
| `[gen]` | 2026-12-16 已删（奥卡姆批 H）——存量配置带该段启动即失败并报段名 | — |
| `[ingest]` / `[ingest.roots]` | 增量会话/文档采集 | agents 空 = 不起调度 |
| `[webhook]` | 事件外发节奏与护栏 | 调度器恒起、走缺省 |
| `[transcripts]` | 原始会话保留 | **缺省启用，30 天** |
| `[prospective]` | 到期触发记忆扫描 | **缺省启用，60 秒** |
| `[monitor]` | dream 产出遥测门（SPC 收窄版） | **缺省启用，600 秒** |
| `[events_retention]` | events 底账分级保留 | **缺省启用，86400 秒** |
| `[search]` / `[search.type_weights]` | 检索排序参数 | 校准缺省，无须 LLM |
| `[mcp]` | 原生 MCP skills 通道（SEP-2640） | **关**（`skills_supply = false`）；`skills_supply = true` 才是显式开启 |
| `[client]`（+ 客户端文件内 `[llm.vision]`） | CLI 寻址、本地网关 | 内置默认 |

> 可直接抄用的推荐搭配在 `docs/recipes/`：**llm-tiered-config.md**（分级姿态——主模型管生成、小模型管判别/抽取、VLM 管 docs 图片）。原 **finetune-bge-m3.md**（嵌入微调数据配方，GAP-9 延续）已于 2026-12-16 随 `finetune-data` 生成 target 一并移除（奥卡姆批 H）。

## 1. 服务器核心（[server]）

| 节.键 | 缺省 | 说明 |
|---|---|---|
| `server.bind` | `0.0.0.0:8420` | 监听 |
| `server.auth_token` | 无 | bootstrap 超管 token（可选；兼作 users 表多用户形态的管理通道）。不写 = 鉴权关；非空值 = 全端点鉴权（REST `/api`、MCP `/mcp`、Web UI）；**空串启动报错**。生成建议 `openssl rand -hex 32`；取值过字符集校验（仅 ASCII 字母数字与 `-._~+/=`——含其它字符启动报错）。未配本键且监听非回环地址（非 `127.0.0.1` / `::1` / `localhost`）时启动打一行 warn：任何可达本机网络者均可读写全部记忆。多用户账号由超管经 `POST /api/users` 建号入库 |
| `server.role` | `all` | 集群角色：`all`（缺省）/ `api`（无状态读扩容副本——不持守卫锁、不 spawn 调度器）/ `worker`（调度器持有者，行为同 `all`）。`LINGTAI_ROLE` env 覆盖（env > toml；未设/空串不覆盖；未知值启动报错）。集群角色仅 PG 形态可用；`api` 拒绝 `bm25_backend="tantivy"`。见 [docs/deployment.zh-CN.md](deployment.zh-CN.md) §7 形态 C |
| `server.cookie_secure` | false | 登录 cookie Secure 标记：`true` 时登录 cookie（`?token=` 换发与 `/login` 表单两流）追加 `Secure`，供 HTTPS（TLS 终结/反代）部署用；纯 HTTP 勿开（浏览器拒收 Secure cookie，登录失效）。见 [docs/deployment.zh-CN.md](deployment.zh-CN.md) §5 |
| `server.rate_limit_per_min` | 0（关） | per-user 限流——机制见 §1.1 |
| `server.rate_limit_anon_per_min` | 0（关） | 匿名限流：只限流三通道均无凭据的请求，且只罩程序化前缀 `/api` `/mcp` `/oauth` `/.well-known`（UI 静态面透传——浏览器加载 css/js 永不被限流）；机制与 per-user 限流同款（60s 固定窗 / 429 + 响应头），键为**客户端 IP**（IPv6 按 /64 计——同一个 /64 后面的终端共用一个窗）——缺省取连接的对端地址；反代网段列入 `server.trusted_proxies` 后取反代在 `X-Forwarded-For` 里转发的客户端地址（见下一行）。仅在鉴权开启（`server.auth_token` 在场）时挂载——该层包在鉴权中间件外层，无鉴权部署没有这层中间件。依赖 peer 地址扩展——真实 serve 恒挂载；无扩展的进程内测试 fail-open 放行。429 命中数在 stats `auth.anon_throttled` 浮现 |
| `server.trusted_proxies` | `[]`（关） | 受信反代网段——CIDR（如 `10.0.0.0/8`），或单个地址（仅该主机）。空（缺省）= 不读转发头，直连客户端无法自选限流键。对端地址落在列出的网段内时，匿名限流改按 `X-Forwarded-For` 取键：全部头行当同一个列表读（RFC 9110——代理把追加的地址另起一行写时，不能让客户端自填的第一行成为键），自右向左取第一个不在受信网段内的地址为客户端——读到它就停，它更左侧的条目是客户端自填的（伪造的或读不出的），既不读、也不能让整个头作废（多级代理 CDN → nginx → 灵台的链路同样成立，前提是每一级代理的地址都列入名单）。头缺失、该地址右侧出现无法解析的条目（乱码或非文本字节——受信链路自己追加的那部分读不出来）或整条链皆受信时回落到对端地址。匿名限流与失败登录限流的地址维度（§2.1）消费该键（per-user 窗按 token 计）。反代须追加该头（nginx：`proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;`）。**名单里只写链路上各个代理的地址——落在名单内的地址可以任选限流键（放到登录面上就是：换键绕过地址维度，或者把失败登录记到别人的地址上、把那个地址挡在登录页外），切勿图省事写成全部内网段**（内网客户端会落进受信集合，它自填的条目会被采信）。多级代理漏列某一级时，那一级的地址就成了键：经它来的客户端共用一个窗。IPv4 映射写法（`::ffff:10.0.0.0/104`）同样认：归一成 IPv4、前缀减 96；前缀小于 96 的映射网段盖不住 IPv4 部分，启动即报错。写错的项启动即报错，指名键与原值 |
| `server.metrics_enabled` | true | Prometheus `/metrics` 端点：`true` 安装全局 metrics recorder 并挂载 `GET /metrics`（Prometheus 文本格式；鉴权开时无凭据 401，与 `/api/*` 同款）；`false` 不安装、路由不挂载（404 形态）。指标族与基数守卫见 [docs/api.md](api.zh-CN.md) §1.7。计数器进程生命周期——重启 reset 由抓取端 `rate()` 处理 |

最小定制示例（完整注释键字典见 `config.example.toml`）：

```toml
[server]
bind = "0.0.0.0:8420"
# auth_token = "<长随机串>"   # Token 鉴权：不写 = 关闭；非空值 = 开启（bootstrap 超管通道）
```

### 1.1 限流机制详解（`server.rate_limit_per_min`）

- 配额模型：**60s 固定窗内每 token 指纹**的最大请求数（键 = sha256(token) 前 16 hex）。token 提取与鉴权通道同源（Bearer / `X-Lingtai-Token` / cookie），不查身份表，也不豁免超管。
- 覆盖面：一层中间件覆盖 `/api/*` + `/mcp`（HTTP 层 429 传输防护，MCP wire 本身零变化）；OAuth 端点组在自己的子 router 上另挂同一层。
- 超限 → `429` + `Retry-After: <窗剩余秒>` + `X-RateLimit-Limit` / `X-RateLimit-Remaining: 0`；启用期间每个被计数的响应都附带 Limit/Remaining 两个响应头。
- **0 = 关**——不挂中间件、零响应头、零行为漂移。无 token 的请求恒透传（无键可计数，也不挂头）。
- 计数是进程内状态：集群形态下每个副本各计各的窗，被分摊到 N 个副本的客户端实际配额约为配置值的 N 倍。
- hooks 轮询形态推荐 ≥ 300/min。

### 1.2 匿名限流（`server.rate_limit_anon_per_min`）

- 同一 `RateLimitStack` 上的第二重窗，键为 **peer IP**（取 axum `ConnectInfo` 扩展；缺席 → 透传，fail open）。缺省取 TCP 对端——不读 `X-Forwarded-For`，反向代理之后全部匿名请求共用代理地址的那一个窗；把反代所在网段列入 `server.trusted_proxies`（§1 表）后，键切换为转发的客户端地址。IPv6 客户端按 /64 计——与失败登录限流的地址维度（§2.1）同一把尺子。携带任一凭据（Bearer / `X-Lingtai-Token` / cookie）的请求豁免——本窗只计纯匿名流量。
- 覆盖面：挂在 auth 中间件**更外层**（内层看不到无凭据请求——外层 401 已先行淘汰），只罩程序化前缀 `/api` / `/mcp` / `/oauth` / `/.well-known`；UI 静态面原样透传（浏览器取 css/js 不带凭据）。
- 响应形态与响应头与 per-user 限流一致；每次 429 递增 stats `auth.anon_throttled` 计数。
- **0 = 关**（缺省）——匿名限流器根本不构造，零漂移。鉴权关闭（`server.auth_token` 缺席）时无论取值都不挂载——该层包在鉴权中间件外层。

认证失败可观测性同栈搭载（无配置键）：鉴权开启时，对**确实携带** token 的请求答 401 会落一条节流的 `user.login_failed` 审计事件——每 token 指纹每 5 分钟窗至多一条（payload `{reason:"invalid_token", count, token_fingerprint}`，重复计入 `count`，token 本体永不出现）；活窗总数在 stats `auth.invalid_token_5m` 浮现。错口令登录另行计数与审计——见 §2.1 的 `auth.ldap.login_*` 键；`POST /api/auth/login` 自己答的 401 就是口令错，不会记成无效 token，也不进这个计数。

## 2. 认证（[auth] / [auth.ldap] / [auth.oauth]）

支持五种认证形态：**无鉴权 / bootstrap token / 多用户（users 表）/ LDAP 登录 / MCP OAuth**。在配置面上：

- 无鉴权——`server.auth_token` 与两个 `[auth.*]` 子段全缺。
- bootstrap token——配 `server.auth_token`。
- 多用户——bootstrap token + 经 `POST /api/users` 建号；账号无配置键（全在 users 表）。
- LDAP——`[auth.ldap]`（§2.1）；OAuth——`[auth.oauth]`（§2.2）。

已移除的旧面：

| 形态 | 行为 |
|---|---|
| `[auth]` 旧键（tokens/admins 等） | TOML **解析层**即拒、报错指名键；账号走 users 表 |
| `[auth]` 空段（ldap/oauth 两子键皆缺） | 唯一能走到启动检查的形态——启动报错附迁移指引 |

### 2.1 LDAP 身份源（[auth.ldap]）

整段可选——段缺失 = LDAP 登录能力关闭（`/api/auth/login` 恒 404；`GET /login` 303 到静态提示页——POST 无凭证落 401、带有效凭证 404）。本段以 `server.auth_token` 在场为前提：缺席时下面七条校验照常先执行，随后**启动报错**并指名 `[server] auth_token`——与 `[auth.oauth]` 同一条规则（LDAP 表单登录以登录态为前提，登录态依赖 bootstrap token 建立的身份表；配置错误不得静默放过）。示例文件整段保持注释形态（能力段形态——解除注释即启用）。绑定形态二选一：**直绑**（只配 `dn_template`）或**搜索**（`user_base` + `user_filter` 必备，服务账号可选）。

| 节.键 | 缺省 | 说明 |
|---|---|---|
| `auth.ldap.url` | `""`（空串） | LDAP 服务器 `ldap://host:389` 或 `ldaps://host:636`（连接即 TLS）；段已配置而 url 为空 → 启动报错（规则 1） |
| `auth.ldap.starttls` | false | 明文端口上协商 STARTTLS；与 `ldaps://` 互斥（规则 4） |
| `auth.ldap.timeout_secs` | 5 | 连接/绑定/搜索超时秒（钳 ≥1；每登录新建连接，无池化） |
| `auth.ldap.dn_template` | 无 | 直绑形态：用户 DN 模板，`{login}` 占位（如 `uid={login},ou=people,dc=example,dc=com`）——免服务账号 |
| `auth.ldap.service_dn` | 无 | 搜索形态：预绑定的服务账号 DN；无 `service_password` 也合法（匿名服务 bind），配置时与之成对 |
| `auth.ldap.service_password` | 无 | 服务账号密码；已配置而无 `service_dn` 启动报错（规则 6——孤儿键属配置残留） |
| `auth.ldap.user_base` | 无 | 用户搜索基 DN（搜索形态必备，规则 3） |
| `auth.ldap.user_filter` | 无 | 用户搜索过滤器，`{login}` 占位，如 `(&(objectClass=person)(uid={login}))`（搜索形态必备，规则 3） |
| `auth.ldap.login_max_failures_per_account` | 10 | 失败登录限流·账号维度：同一账号在 `login_window_secs` 内被接受的错口令次数（登录面与来源地址合并计）；超过后登录答 429、不再外呼 LDAP，直到最早一次失败出窗；`0` = 该维度关 |
| `auth.ldap.login_max_failures_per_ip` | 30 | 失败登录限流·地址维度：同一客户端地址（IPv6 按 /64 计——同一个 /64 后面的终端共用这份配额）在 `login_window_secs` 内被接受的错口令次数（账号合并计——针对口令喷洒）；`0` = 该维度关；取不到对端地址时不起作用 |
| `auth.ldap.login_window_secs` | 900 | 两个维度的滑动窗秒数；任一阈值大于 0 时须在 1..86400（规则 7） |

**启动校验七条（fail-fast——配置错误不得静默放行）**：

1. 段已配置但 `url` 为空 → 报错（不得静默当作关闭）；
2. `dn_template` 与任一 service 形态键（`service_dn`/`service_password`/`user_base`/`user_filter`）同配 → 报错（直绑与搜索二选一）；
3. service 形态缺 `user_base` 或 `user_filter` → 报错（两者是定位用户 DN 的必备键；`service_dn`/`service_password` 可缺省——匿名 bind/search 是有意允许的形态）；
4. `ldaps://`（大小写不敏感）+ `starttls = true` → 报错（双重 TLS 封装，多数服务器将拒绝）；
5. 绑定形态一个都没配（只配 `url`）→ 报错（每次登录恒 Unreachable）；
6. 孤儿 `service_password`（无 `service_dn`）→ 报错（密码只与服务账号 DN 成对使用）。
7. 任一登录限流阈值大于 0 而 `login_window_secs` 不在 1..86400 → 报错（窗长是会悄悄改写每个阈值含义的那一个旋钮；0 等于被挡的人立刻又能试）。

**失败登录限流**——上面三行 `auth.ldap.login_*` 键，本段配置后缺省即开：

- 错口令登录在滑动窗内按两个独立维度计数：**按账号**（跨来源地址）与**按客户端地址**（跨账号）。任一维度到阈值后，`POST /api/auth/login` 答 429（`Retry-After` 带等待秒数）、`POST /login` 表单答错误横幅，并且**不再外呼 LDAP**，直到最早一次被计的失败出窗。判定与占位是同一步——并发突发时真去验凭证的次数也不会超过阈值。两个面共用计数；CLI 走 REST。
- 只有 LDAP 的错凭据应答计数（空口令也算）。上游不可达、用户名不过白名单、账号被禁用都不计——LDAP 故障不能让恢复时所有人都进不来。凭证验证通过即清掉该账号的失败（包括随后因账号被禁用而答 403、或因存储层故障而答 503 的情形），不清地址上的。
- 每次真做了校验的失败落一条 `user.login_failed` 审计事件——payload `{reason:"invalid_credentials", username, ip, face, blocked_by}`——取不到对端地址时 `ip` 为 `null`，否则是精确地址（/64 归并只用于计数器的键）；`face` 取 `rest` 或 `form`，`blocked_by` 列出这次失败正好推到阈值的维度（`account` / `ip`，多数时候为空）——actor `anonymous`，绝不含口令。被拒的尝试既不计数也不落事件，只在日志里留痕——每轮拦截第 1 次被拒告警一行 WARN，之后每个数量级（10、100、1000…）各一行，其余每次一行 debug。两个阈值都配 0 时事件照落；按人抹除会删掉这些行里 `username` 是该用户的那部分的 `ip` 键（它是个人数据；`username` 按架构文档 §8.3 改写，其余键保留）。
- 客户端地址沿用匿名限流的规则：取 TCP 对端；`[server] trusted_proxies`（§1 表）列入反代网段后，自右向左取第一个非受信的 `X-Forwarded-For` 条目（全部头行当一行读；IPv6 按 /64 计）。取不到对端地址时只有账号维度生效。
- 计数在进程内存里——重启即清，每个 api 副本各计各的窗。账号维度谁都能触发（知道用户名就行）；可用性更要紧的部署把 `login_max_failures_per_account = 0` 配上，只留地址维度。目录自身有锁定策略时，账号阈值宜配在它的锁定阈值之下（问目录管理员——常见产品的缺省值这里没有核实）：相等或更高时 429 来得比目录锁定晚，限流就保护不了账号不被目录锁。

LDAP 登录行为（管道/JIT 建号/多 token）见 [docs/architecture.zh-CN.md](architecture.zh-CN.md) §4.1 / §4.2；登录三面见 [docs/api.zh-CN.md](api.zh-CN.md)。

**token TTL——按次登录可选，刻意不设全局缺省键**：

- `POST /api/auth/login` 带 additive body 键 `expires_in_secs`（u64；0/缺省 = 永久），CLI 以 `lingtai login --ttl-secs <N>` 透传；取值由服务端钳制在 60..31_536_000（1 分钟..365 天），不回 400。
- 签发 token 的到期写入 `user_tokens.expires_at` 并在认证时强制——过期 token 与未知 token 同答 401；JIT 建号的首枚 token 同样遵循 TTL（携带请求的到期）。
- 管理动作 `reset-token` 恒发永久 token（重置 = 重新开始）。

### 2.2 OAuth 授权层（[auth.oauth]）

整段可选——段缺失 = 全部 OAuth 端点不挂载（404）、JWT 凭证通道不激活（五条路由与通道语义见 [docs/api.zh-CN.md](api.zh-CN.md) §1）。

**启用前提**：`[server] auth_token` 必须在场——authorize 流以登录态为前提，故鉴权关闭 + 本段在场**启动报错**（错误文案附指引）。示例文件整段保持注释形态（能力段形态——解除注释即启用）。

| 节.键 | 缺省 | 说明 |
|---|---|---|
| `auth.oauth.signing_key` | `""`（空串） | JWT HS256 签发密钥——**事实必填**：不足 32 字节启动报错（RFC 7518 对 HS256 的密钥强度下限）；用 `openssl rand -base64 48` 生成 |
| `auth.oauth.token_ttl_secs` | 3600 | access token 有效期秒（60 分钟）；低于 60 启动报错（过短 TTL 令客户端拿到 token 即过期） |

最小启用配置（远程托管 MCP 配方，见 [docs/deployment.zh-CN.md](deployment.zh-CN.md) §7）。建议另配 LDAP 表单登录，让普通用户能走浏览器流；bootstrap 单管理员部署可不经表单——授权 URL 直接附 `&token=<bootstrap>` 走换发流（见形态 D 实测注记）：

```toml
[server]
auth_token = "<openssl rand -hex 32>"   # 前提：鉴权须开启

[auth.oauth]
signing_key = "<openssl rand -base64 48>" # 强制 ≥32 字节
token_ttl_secs = 3600                   # 可选（本即缺省值）
```

### 2.3 机密主密钥（[security]）

| Section.key | 缺省 | 说明 |
|---|---|---|
| `security.secrets_key` | 未设 = `<data_dir>/secrets.key` | 加密**存库机密**的主密钥——目前是 Web UI（`/app/settings`，见 [docs/api.zh-CN.md](api.zh-CN.md) §1.8）保存的模型接入设置。取值为 64 位 hex，或 base64 的 32 字节。未设 = 启动时在数据目录自动生成密钥文件（0600）。**密钥文件须随数据库一起备份**——换了密钥，库内设置无法解密（服务回退配置文件基线并提示文档不可读，重新保存即可覆盖恢复）。多节点部署须在每个节点显式配置同一把密钥：密钥文件按主机各管各的，数据库是共享的。取值非法（不是 64 位 hex / 32 字节 base64）不阻断启动：打一条 error 日志，库内设置不可读（沿用配置文件的 `[llm.*]`），设置面转为只读（保存回 503），修正密钥并重启后才恢复——密钥文件建不出或读不出时同样如此 |

## 3. 存储（[storage] / [storage.postgres]）

| 节.键 | 缺省 | 说明 |
|---|---|---|
| `storage.data_dir` | `./data` | SQLite 目录/索引/快照 |
| `storage.backend` | `sqlite` | `sqlite`（单机零配置）/ `postgres`（团队部署）；未知值启动报错，不静默回退 |
| `storage.postgres.dsn` | 无 | PG 连接 DSN——`backend = "postgres"` 时**必填**；缺失或连不上启动报错、**不回退** sqlite |
| `storage.postgres.max_pool` | 8 | 连接池上限（钳 ≥2；单写者守卫连接恒占池中 1 条——业务可用连接 = max_pool − 1） |
| `storage.postgres.bm25_backend` | `pg_search` | BM25 通道：`pg_search`（BM25 内置于 PG，需 ≥ 0.25 + `shared_preload_libraries` 预加载）/ `tantivy`（装不了 pg_search 的环境的逃生舱——本地 tantivy 索引，不探测扩展、不建索引）；未知值启动报错 |
| `storage.postgres.guard_probe_secs` | 30 | 守卫连接 split-brain 探活周期秒；失联/失锁/超时 → fail-closed 退出（宁可停服不可双写）；**0 = 关**（split-brain 风险由部署侧自行承担）。`api` 角色不持守卫连接，本键对其不生效。见 [docs/deployment.zh-CN.md](deployment.zh-CN.md) |

## 4. 备份（[backup]）

| 节.键 | 缺省 | 说明 |
|---|---|---|
| `backup.strategy` | `snapshot` | 仅实现 `snapshot`：其它取值启动 warn 一次，快照照常执行 |
| `backup.interval_secs` | 300 | 快照滚动间隔（秒；钳 ≥1——0 不是关闭而是 1 秒一轮的热循环） |
| `backup.keep` | 24 | 保留份数（钳 ≥1——至少保留最新一份） |

没有关闭开关：持调度角色的实例（`all` / `worker`）启动即写第一份快照，之后每个间隔一份；`api` 角色不跑备份。PG 形态的快照是 `pg_dump -Fc` 产物——二进制在 `PATH` 上找（随仓两个 Docker 镜像都带 17 版），可用 `PG_DUMP_BIN` 环境变量指路；缺失时启动 warn 一次、每轮跳过（读写不受影响）。

## 5. LLM 能力（[llm.chat] / [llm.chat_small] / [llm.embedding] / [llm.reranker] / [llm.vision]）

`[llm.*]` 全部可选——未配置 = 该能力关闭，不报错（见 §16）。端点全部 OpenAI 兼容（`base_url` 是含 `/v1` 前缀的兼容根）。

| 节.键 | 缺省 | 说明 |
|---|---|---|
| `llm.chat.base_url/model/api_key` | 无 = 能力关 | 主 chat 模型；eval `--qa-judge` 同源消费。`api_key` 可缺省（无鉴权服务） |
| `llm.chat.enable_thinking` | 不发送 | 思考模式开关，以 `chat_template_kwargs.enable_thinking` 透传；关思考实测大幅提速（Qwen3 系思考模型须配 `false`——否则正文留在 `reasoning_content`、该次调用按失败计）。端点认不认这个开关因端点而异——本机 omlx 端点 2026-12-15 试的六种写法都不生效（读数见 [docs/testing.zh-CN.md](testing.zh-CN.md) §2 的批 F 行为门）。缺键 = 请求体逐字节不变（零漂移） |
| `llm.chat_small.*`（`base_url/model/api_key/enable_thinking`） | 无 = 判别类调用全走主模型（零漂移） | 判别/抽取**小模型**（主/辅分级）——独立完整的 ChatCfg 形状。写入时校验与横向对账走这一段：判别模型越弱，写入时校验的调用失败越多、整轮 encode 越慢（读数见 [docs/testing.zh-CN.md](testing.zh-CN.md) §2 的批 F 行为门，2026-12-15；横向对账没有单独量过）。未配置或配置无效（base_url 不可解析等）时，启动单次 warn 后回退到主 `[llm.chat]` 客户端（同一 Arc 实例，行为逐字节一致）。路由明细见下 |
| `llm.embedding.base_url/model/api_key/dims` | 无 = 检索退化纯 BM25 | `dims` 缺省 1024，须与模型实际输出一致——否则嵌入写入被维度守卫拒绝。已有库以库内向量维度为事实源：配置不符仅启动 warn 一次（此后新写入缺向量、检索报维度错——须人工对齐 `dims` 或重建库）。换成另一个嵌入模型（地址或模型名变了——指纹 = 去尾 `/` 的地址 + `|` + 模型名，任一变即换）时，全部带指纹的记忆向量掉队，调度器的下一轮用新模型把它们全部重算（一轮算完，期间别的回填答 busy）；只改 `dims`（未配 ↔ 显式配同一个值）与在设置页重新保存同一个模型都不触发重算——`dims` 不进指纹；新模型维度与库内不符、或鉴权 / 路径不对时每轮只试一行、打一条 warn、不往下试（`aborted: true`）；其它失败整轮连续 5 次也同样停下。2026-12-29 之前记的向量哈希只认内容、换模型不重算，段向量没有哈希：升级后跑一次 `lingtai embed --force`，之后每次换模型为段向量再跑一次（可续跑：中断时报错里给出游标，用 `--cursor` 回传接着跑） |
| `llm.embedding.query_prefix` | 缺省不配 = 两面裸文本（零漂移） | instruction-aware 嵌入模型（如 Qwen3-Embedding `"Instruct: …\nQuery: "`）的 query 侧指令前缀——只作用于检索/查询嵌入（`embed_queries`）；文档面（播种/backfill）按官方 passage 侧约定恒为裸文本 |
| `llm.reranker.base_url/api_key/format/model` | 无 = 无精排段 | 双形态：`format` 缺省 `"tei"` / `"cohere"`；`model` 仅 cohere 形态透传（未配则请求省略该字段——TEI 无 model 概念）；未知 format 启动明确报错；设置页有对应的「接口形态」下拉 |
| `llm.vision.*`（`base_url/model/api_key/enable_thinking`） | 无 = 图片引用原样保留（零漂移） | docs 摄取 + session 图片回填的 VLM 图片描述——详见下文 |
| `llm.<槽>.timeout_secs`——五个槽位各一个：`llm.chat.timeout_secs`、`llm.chat_small.timeout_secs`、`llm.embedding.timeout_secs`、`llm.reranker.timeout_secs`、`llm.vision.timeout_secs` | 60 | 该槽客户端单次 HTTP 请求的总超时秒数（连接 + 等应答 + 读正文合计）。须 ≥ 1——配 0 启动即报错 `[llm.<槽>] timeout_secs must be >= 1`（请求必须会结束，没有「不超时」）。它是这个客户端发出请求的缺省值；自带预算的调用点不受它影响（设置面探测 15 秒、写入面置信度判定 15 秒、原子化抽取 30 秒、查询改写 10 秒、评测 300 秒） |

**在界面上覆盖**——五个槽位也可以不写配置文件，改在 `/app/settings` 页填写：取值存库（用 `[security] secrets_key` 主密钥加密，见 §2.3），**按槽整份覆盖**配置文件的对应段；配置文件仍是基线，清除某槽的覆盖即回到基线。保存后**即时生效**（在处理请求的进程上原地热刷新；其余进程——别的 api 副本、worker——约 30 秒内收敛，各自每 30 秒从库里重读一次、变了才重建客户端；无须重启）；嵌入模型的 `dims` 锁定为库内向量维度。保存前先校验、校验不过不落库：每个槽位的 `base_url` 须为 http(s)，chat 形态各槽与嵌入槽的 `model` 须非空，嵌入槽若带 `dims` 则须等于库内维度——任一槽不过整次保存被拒（400 并指名字段）。每个槽位带「测试连接」——发一次最小真实请求，不落库。设置页按槽位分页签（网址带 `#槽位`，可直达）；重排槽在页面上选「接口形态」（TEI / Cohere），TEI 形态不收模型名。保存时留空的密钥沿用——先看上一份库内覆盖，没有则取配置文件里的密钥（所以配置文件里已有密钥的槽位，在页面上只改地址不会把密钥弄丢）。

**运行时覆盖里的 `timeout_secs`**——`PUT /api/system/settings/llm` 的槽对象里这个键是三态：键不在 = 沿用（该槽的库内覆盖，没有则取配置文件基线）、`null` = 清除（回缺省 60）、数字 = 覆盖；配 0 → 400，`field` = `<槽>.timeout_secs`。设置页没有这个字段、也不发这个键，所以在页面上保存不会冲掉现行的超时（配置文件的值或先前经 API 存进去的值）。连通性探测恒用自己的 15 秒预算，不看这个键。

**chat_small 路由**（见 [docs/architecture.zh-CN.md](architecture.zh-CN.md) §7）：**小**模型承接 encode 内的写入时校验（每条候选记忆入库前对照源段原文）/ 横向对账（encode 内挂的 on-write 钩子）/ entity / merge / promote；**主**模型承接 encode 总结 / upgrade / profile。小模型太弱时写入时校验的调用失败更多、更慢（横向对账同槽位同机理，未单独量）——见上表该行的注。`dream scheduler started` 日志带 additive `chat_small` 字段标示当前形态。

**vision 详解**：

- 端点形状：OpenAI 兼容**多模态**端点（图片走 user 消息的 `image_url` data URL 分量）。两面共用同一 describer 与缓存：增量采集调度面的 `docs` agent 占位行描述 + **session 图片回填**——claude-code JSONL 内嵌 base64 图片重新挂回其 `[图片 sha256=…]` 占位行并描述（原料按原图 sha256 落 `<data_dir>/imgraw/`——仅在配置了 `[llm.vision]` 时写入；无 describer 时回填不被调用、不落盘）；配置无效时单次 warn 降级（图片原样保留，不阻断调度）。
- 识别面：仅 markdown **内嵌相对路径**引用——`http(s)://` 与绝对路径原样跳过；PDF 文件只落抽取文本（内嵌图片不抽出）。
- 预处理规则（常量硬编码、不可配）：长边 >1568 等比缩小 + JPEG q85 重编码；小图字节级透传；GIF 取首帧。
- 思考模型须配 `enable_thinking = false`——否则正文留在 `reasoning_content`、该次调用按失败计（fail-open 保留原行）。
- 缓存：以**原图** sha256 为键落 `<data_dir>/imgcache/`——客户端面见 §15。

## 6. dream 离线固化（[dream] / [dream.entity_graph]）

| 节.键 | 缺省 | 说明 |
|---|---|---|
| `dream.schedule_secs` | 3600 | 调度间隔（钳 ≥1）；**0 = dream 调度器关**（压缩唤醒一并关——标记留到重新开启后的首轮定时轮）；调度器开着时压缩边界的采集另会唤醒一轮，间隔不大于 60 秒时标记总由定时轮取走（architecture §7.1） |
| `dream.default_user` | `default` | owner=="default" 的 dream 落库映射到的用户（同源映射，凡 owner 与 scope 互转的地方都读它：dream 的 encode 落点与 profile 聚合；serve 侧写入未带 scope 时的缺省 scope——直连形态的 `memory_add` 与提案、REST `POST /api/memories` 与 upsert-by-source——与直连面请求没有会话身份时的回落属主；以及哪些 active 引用能让转录豁免清理——豁免只认转录属主自己 `personal:` scope 族里的引用；具名 owner 恒落 `personal:<owner>`，不受此键影响）。**升级提示（2026-12-20，保留期豁免按属主绑定）**：改过 `default_user` 的部署、或带存量跨属主 `lt:t:` 引用行的部署，升级后首轮清理会清掉此前被豁免的过期转录——不可逆。先导出：`lingtai memory export --with-transcripts`（缺省导出只覆盖记忆层；PG 形态用 `GET /api/export?with_transcripts=1` 或 per-user 导出）；首轮的 `pending = n` 预警不区分绑定收紧新增的那部分，且清理在同一轮紧随预警开始 |
| `dream.upgrade_scan` | 2000 | 每轮扫描的最近 active episodic 窗口条数；0 = 升级级关（含批准对账） |
| `dream.merge_scan` | 1000 | 每轮扫描的最近 active 记忆窗口条数；0 = 归并级关 |
| `dream.redact` | true | LLM 管道双重过滤（输入侧：transcript 文本先脱敏再送出；产出侧：产出的记忆 title/body 入库前再脱敏）；false = 直通——此时送 LLM 的与落库的都是未脱敏全文 |
| `dream.audit_on_write` | true | encode 写入时的两道检查：写入时校验（每条候选记忆入库前对照源段原文裁决一次）与横向对账（每条新记忆对同 scope 既有记忆裁决）；false = 两道整体短路 |
| `dream.profile` | true | 画像级开关（逐 owner 的 user/feedback 聚合） |
| `dream.invalidate_on_rewrite` | true | 会话回退软失效联动——Rewrite 重捕获时旧 source 记忆批量置 conflict（软失效不删除，可人工回滚）；false = 三态判定仍返回但不联动 |
| `dream.encode_prompt` | — | encode 级 system prompt 覆盖。**缺省/空白 = 现行生产 prompt 常量逐字零漂移**；配置值 trim 后在 encode_pass 选择点生效（输出 JSON 数组契约与 parse 层不动）。动机是消融跑数 D/H 臂的域适配 prompt（生产 prompt 为编码 Agent 会话口径，对日常生活语料结构性输出 `[]`）——方法学对照件非生产建议：域适配值只进跑数 `LINGTAI_EVAL_EXTRA_TOML` 与报告；config.example.toml 仅注释示例 |
| `dream.promote` | **false** | 晋升级总开关——**2026-12-16 起缺省关**（奥卡姆批 H）：该级的收益兑现前提（project/team 映射 + ACL + chat 模型在场）在缺省部署普遍不成立；显式 `true` 开回（false = 整体短路、循环照跑） |
| `dream.promote_scan` | 500 | 每轮候选上限（近窗无水位）；0 = 该级关 |
| `dream.promote_confidence_floor` | 0.7 | L1 晋升低置信人审阈（越界值消费时钳 [0,1]；NaN 启动报错） |
| `dream.generalize_confidence_floor` | 0.8 | L2 泛化人审阈（比 L1 严——team 广播面更宽，误泛化代价更高）。仅当 `generalize_require_approval = false` 时才决定 L2 落点：confidence ≥ 阈值 → active，低于 → pending |
| `dream.generalize_require_approval` | true | L2 泛化恒人审：不论置信度高低，泛化产物一律落 team 库 pending（批准前不进检索可见集）。`false` 回到由 `generalize_confidence_floor` 决定落点的置信度路径 |
| `dream.promote_dedup_sim` | 0.6 | 目标库前置查重下限（L1/L2 共用——top-1 相似度 ≥ 此值即跳过重写） |
| `dream.entity_graph.enabled` | **false** | 实体图谱总开关（成本闸门——抽取逐记忆一次 LLM 调用，且无 ACL 式资格门兜底）。false = 整体 skip 且不消费水位（重新启用后从水位续扫）；开启而无 `[llm.chat]` = pass 内部自 skip、单次 warn。本开关同时门控检索侧的 `graph_hits` 上下文块（§13）：关着时该键恒不出现；开着时也只在精确 `personal:` scope 上锚定（尾星前缀或无 scope → 恒空） |
| `dream.entity_graph.hops` | 1 | 实体邻接遍历跳数上限（查询面参数；钳 1..=2 防深链爆炸） |

## 7. 写入门禁（[governance]）

| 节.键 | 缺省 | 说明 |
|---|---|---|
| `governance.require_approval` | `[]` = 直通 | scope 门禁列表——命中该 scope 的写入须审批。前缀匹配语义：尾星条目（`team:*`）命中全部子域（`team:eng`）；无尾星条目按精确等值。消费点只有一处：`POST /api/memories/upsert-by-source` 的**新 source 分支**（`lingtai memory import` 的服务端落点）——命中落 pending、未命中落 active；该路由的 update 分支、REST save 与 MCP `memory_add` 都不受本列表影响 |
| `governance.judge_confidence` | `true` = 开 | 写入面置信度判定。REST save / MCP memory_add **不采信客户端自报的 `confidence`**：开关开且配了 `[llm.chat]` 时，写入当次由模型给分并落库（该分再参与 `auto_approve_min_confidence` 自动审）；开关关或没有主模型时取缺省 0.5。判定调用失败时取缺省分**并**不对该行自动批准（fail-closed——留在待审）。同一判定器也用于个人库 edit 提案的自动审（判定对象是编辑后内容）。Web UI 不提供置信度输入。单次判定允许 4096 个输出 token：正文只是一个小 JSON 对象，余量留给思考模型的推理 token（它计入输出上限）。思考模型会让每次写入多出数秒与几百个输出 token；求快可换非思考模型，或在端点支持的前提下配 llm.chat.enable_thinking = false。若 OpenAI 兼容端点按「max_tokens + prompt ≤ 上下文长度」校验而回 400、判定持续失败，换判定模型或关掉 judge_confidence——判定失败期间带判定的写入都会留审。（判定提示词的真模型读数见 [docs/testing.zh-CN.md](testing.zh-CN.md) §2.16；判决未过。）**自动批准按设计是尽力而为**（2026-12-31 裁定维持无鉴权缺省 `auto_approve_min_confidence = 0.5`——收紧会把个人部署的写入全卡进人审，业界无此形态）。该定性的实测依据（§2.16）：4bit 量化判定器分不开相邻档（档 2 / 档 3 都读在 0.55–0.6）、非思考对照判定器两语全线倒挂——把分数当粗滤器用，别当等级；换更大 / 未量化的判定模型是已知改善路径 |
| `governance.auto_approve_min_confidence` | 未设 = 关 | 用户写入面自动审的置信度阈值。设置后，REST save / MCP memory_add 落 pending 的行若**系统判定**的置信度 `>= x` 在同次调用内自动批为 active（actor `auto`、审计事件 `memories.approved` reason=`auto:confidence>=x`、版本链快照可回滚）。procedural 类恒豁免（直达 agent 执行面——经会话启动的 Skill 目录与规则文件的流程节；投影为 SKILL.md 是显式开启的原生 skills 通道，见 §14）。`sources` 里以 `lt:` 指针命名空间打头的条目，这样的写入到不了这道策略——写面在落库前就拒（`400` / `invalid_params`；提案的自动应用只有提案自动审一条路，且带置顶前置条件）。未设时：鉴权开启（`server.auth_token` 在场）= 关，行恒 pending；鉴权关闭则缺省注入 `min = 0.5` 的策略——系统判定置信度 ≥ 0.5 的非 procedural 行自动批 active（无判定器时缺省分 0.5 即达阈；判定失败留 pending；不注入矛盾预检 floor）；显式配置优先。同一策略也审个人库上的 edit / deprecate 提案：编辑后内容判定达阈值的 edit 提案同调用内应用，deprecate 提案不看阈值直接应用，两者都返回目标行；团队 / 项目库、procedural 记忆与置顶目标的提案恒留 pending 交人工审批（矛盾预检 floor 不作用于提案）。两处边界：REST 提案路由是 Writer 门——经显式 ACL 行拿到他人个人库 Writer 的用户，在那边同样得到自动应用（直连 `/mcp` 面先判属主，不受影响）；改了 `confidence` 的 edit 提案会把该值原样写入目标行——判定器只给编辑后内容打分，不看这个数 |
| `governance.auto_approve_conflict_floor` | 未设 = 关 | 矛盾预检 BM25 floor（仅在 min_confidence 在场时联动生效）：自动批前对照同 scope BM25 top-5（排除自命中、仅 active 行），任一命中分数 `>= x` → 留 pending 交人工裁决。BM25 分数未归一——经验校准走 `/api/stats` `auto_review` 质量两键回流（`auto_approved` / `conflict_opened_after`；feedback 计数键随反馈线退役，批 B）。分数分布也不是恒定的：随语料、随分词口径变（2026-12-14 起大小写变体并成一个词项；公开语料上的实测偏移见 testing.zh-CN.md §2.7）——升级动了分词口径后复核 `x`。 |
| `governance.extract_on_add` | `false` = 关 | 写入面原子化抽取。`true` 时 REST save / MCP memory_add 的 body 达 `extract_min_chars` 字符即经一次 LLM chat 调用拆为 N 条自包含原子事实，逐条走同一 pending 门（原文行**不**落库）；响应返回首条拆分行 + additive `extracted_ids`（全部 N 条 id，批量锚 `extract-on-add:<8hex>` 落每行 `sources`）。LLM 失败或 <2 条回退原文单条（fail-open，`trigger_dropped` 先例）。抽取真的触发时，请求里的 `trigger_at` / `expires_at` 不下传给拆分行——长正文提醒的触发时间会被丢掉。需 `[llm.chat]`——chat 缺席 = 能力关，仅启动单次 warn |
| `governance.extract_min_chars` | `200` | 抽取触发下限（body 字符数，钳 ≥1）；低于此值原文直通，不调 LLM |
| `governance.extract_max_items` | `8` | 单次抽取条目上限；LLM 产出超限截断前 N 条（钳制 [1,32]，话痨防御——不报错） |

## 8. 生成物（[gen]）——已删除

`[gen]` 段（`gen.l0` / `gen.l0_sessions` / `gen.l0_lines`——L0 会话摘要端点的三开关）已于 2026-12-16（奥卡姆批 H）随 `GET /api/l0` 一并删除。存量配置带该段启动即失败：TOML 解析被拒并报出段名（``unknown field `gen` ``）。升级须知见 [docs/deployment.zh-CN.md](deployment.zh-CN.md) §4.3。

## 9. 增量采集（[ingest] / [ingest.roots]）

| 节.键 | 缺省 | 说明 |
|---|---|---|
| `ingest.agents` | `[]` | 启用的 adapter 名（agent wire 名；registry 按名解析——未知名 warn 后跳过）。空 = 不 spawn 采集调度。`docs` 形态是本地目录文档摄取（递归 `.md` + `.pdf`，扩展名大小写不敏感）；CLI 面 `--path` 必填（无默认根），serve 面的根来自 `[ingest.roots]` |
| `ingest.roots.<agent>` | _(缺省)_ | per-agent 扫描根覆盖（`[ingest.roots]` 表：键 = agent wire 名，值 = 路径数组）。三态：键**存在（含空数组）即完全取代**该 agent 的默认根（空 = 显式不扫）；**缺键 = 保持默认根**行为；配置目录不存在时启动 warn 一次、按空扫描（tick 面天然宽容——目录出现后下一轮自动生效）。路径按字面量使用，不展开 `~`——请写绝对路径 |
| `ingest.interval_secs` | 300 | 扫描间隔（钳 ≥1） |
| `ingest.quiet_secs` | 120 | 会话静默判定（mtime 距今超过该秒数才算写完——进行中的会话不采集） |

两件值得知道的行为：

- **docs 源文件删除后的清理**：已扫描的 docs 文件消失（其 root 本轮仍在场且可扫）时，其会话清单对应的 transcripts 行 tombstone 化（content 置空 + `purged_at`，行与元数据留驻——`lt:t:` 指针解析为 purged 占位）并抹掉水位；派生记忆不动，文件放回即重新摄取。不清理的三类：配置里移走的 root 或本轮不可达的 root，以及按旧 v1 水位（无会话清单）摄取的文件。
- **与调度器并列的 CLI 路径**：`lingtai session ingest` 经 `POST /api/capture` 推送，独立于上面的 serve 调度器——缺省一次性；`--follow` 持续轮询（`--follow-interval`，缺省 30 秒），每轮只导入 mtime 晚于上一轮开始时刻的文件；Ctrl-C 退出。

## 10. Webhook 事件外发（[webhook]）

本段只承载**调度参数**——订阅清单在 `webhooks` 表、经 REST（`/api/webhooks`，users 族超管门）动态管理；建订阅即刻生效，无须重启。

投递模型：

- 拉取游标调度器（at-least-once）对每次投递 POST 完整事件 envelope + HMAC-SHA256 签名头（`X-Lingtai-Signature`；secret 在建订阅时由服务端生成，唯一一次可见）。单订阅内保序（队头阻塞）。
- 与 `[ingest]`（`agents` 空 = 不起调度）不同，webhook 调度器在持调度角色的实例上**恒起**——订阅是动态的，`[webhook]` 段缺席 = 走缺省值而非关闭；零订阅时每轮 tick 首查即短路、零写入。
- 订阅 `url` 受超管门（users 族）——SSRF 面（localhost/内网/metadata 端点）在该信任边界内。

| 节.键 | 缺省 | 说明 |
|---|---|---|
| `webhook.interval_secs` | 10 | 投递轮询间隔（钳 ≥1） |
| `webhook.batch` | 100 | 单订阅单轮拉取上限（钳 ≥1） |
| `webhook.max_attempts` | 5 | 单事件重投轮数上限，耗尽即跳过（钳 ≥1） |
| `webhook.backoff_base_secs` | 10 | 指数退避基间隔（钳 ≥1） |
| `webhook.backoff_cap_secs` | 3600 | 指数退避封顶 |
| `webhook.disable_after_skips` | 3 | 连续 skip 死信阈值；**0 = 关自动禁用** |

**重投、退避与死信**：

- 失败事件按指数退避重投——下次可试时刻 = now + min(base×2^(attempts-1), cap)，逐事件持久化在 kv、跨重启不丢。`max_attempts` 轮耗尽即跳过，并落可观测的 `webhook.skipped` 事件。
- 每次跳过使订阅级连续 skip 计数 +1（任一成功投递即清零）；达到 `disable_after_skips` 即置订阅 `enabled=false` 并落 `webhook.disabled` 审计事件（payload：webhook_id/url/consecutive_skips/threshold）。经 `PATCH enabled=true` 重新启用后从零重新计数。
- 退避与死信禁用缺省即启用（安全默认，Stripe/GitHub 惯例）；未配这些键的旧配置经 serde 缺省兼容，行为不破。

## 11. Transcripts 保留策略（[transcripts]）

原始会话层保留策略——**缺省启用**（30 天；业界锚点：Claude Code 本地转录 `cleanupPeriodDays` 30 天默认、云端 30 天）。

- 过期是 **tombstone 化而非物理删除**：`content` 置空、`purged_at` 落清理时刻，行与元数据留驻（id/machine/project/session_id/agent/at/owner）——`lt:t:` 行 id 指针解析为 `purged` 占位（200），不会断链 404。
- 两档豁免保活：**被引用**（active 记忆的 `sources` 含指向该行的 `lt:t:` 行 id 指针；二代内容寻址指针在清理后落 changed→purged 降级路径，同样不断链）与 **dream 未提炼**（行 id 超出该 owner 水位 `enc:o:<owner>`，或无水位）。2026-12-20 起被引用豁免按属主绑定——引用行须落在转录属主自己的 `personal:` scope 族（`personal:<owner>`，信任态 owner `default` 映射 `personal:<default_user>`，都可带第三段）；他人库与 `project:` / `team:` scope 不豁免。保留期调度器从 `[dream] default_user` 取值。
- 调度器只在持调度角色运行，单轮批 ≤500（最老先清），有清理的轮落一条 `transcripts.purged` 事件。
- 首轮清理前 warn 存量预警（旧库命运可见；需要保留的原文先经 `lingtai memory export` / per-user export 导出）。

| 节.键 | 缺省 | 说明 |
|---|---|---|
| `transcripts.retention_days` | 30 | `at` 距今超过该天数即清理（两档豁免后）；**0 = 关闭**（永续行为） |
| `transcripts.interval_secs` | 3600 | 清理循环间隔（钳 ≥60） |

## 12. 到期触发扫描（[prospective]）

到期触发记忆——携带 `trigger_at` 的记忆行到点浮现：独立扫描循环逐行 fire `memory.due` 事件（webhook / events 路由 / hooks 会话启动到期注入三面消费；写入/消费/ack 全语义见 [architecture.zh-CN.md](architecture.zh-CN.md) §7.8 与 [api.zh-CN.md](api.zh-CN.md) §1.1）。**缺省启用**——段缺席 = `scan_secs = 60` 生效（「写入即生效」产品直觉，dream 调度器缺省开先例：存了触发无须再开配置）；无到期行时循环零事件零日志（事实零漂移）。

| 节.键 | 缺省 | 说明 |
|---|---|---|
| `prospective.scan_secs` | 60 | 到期触发扫描间隔（钳 ≥30——分钟级提醒粒度；fire 本身幂等去重，但空扫描仍是库负载）；**0 = 关闭**（不进循环，启动一行 info） |

姿态注记：

- 扫描候选谓词在 core 单点：**仅 active 行**（pending 行不触发——审批通过即进扫描面），`trigger_at <= now AND fired_at IS NULL`，单轮批 ≤200 最老先触发；fire 单事务（`fired_at` + 事件）。
- `config.example.toml` 以缺省值（`scan_secs = 60`）携带此键。

## 13. 检索参数（[search] / [search.type_weights]）

只影响混合排序（兼管 transcript 检索通道自身机制）——检索无须任何 LLM 即完整可用（`[llm.embedding]` 缺席时纯 BM25）。

| 节.键 | 缺省 | 说明 |
|---|---|---|
| ~~`search.exposure_log`~~ | — | **已移除**（2026-12-13，随检索反馈线一并退役）：每次检索落一条曝光事件，却全仓没有消费方——没有聚合、没有去偏、没有学习器，写了只为 30 天后被清掉。仍配此键的部署**启动即报错**：`[search]` 拒未知键，错误指名该键——按提示删掉残留行即可。存量 `memory.exposed` 事件由 `[events_retention]` 排空（§18） |
| `search.confidence_hint` | true | 检索低置信元信号总开关（spec 2026-12-08-confidence-hint）：thin（返回 < 3 且查询非空）时响应附 additive `retrieval` 键 `{hint:"low", reasons, suggestion:"rephrase-or-graph"}`；**false = 恒缺席** |
| `search.rerank_score_min` | 0.0 | rerank 分数门阈值：精排跑过且 top 分 < 此值 → reasons 加 `rerank_score`。**0 = 门关**——tei/cohere 分数域不同，按自配格式校准后开（未校准的门不如没有） |
| `search.recency_weight` | 0.1 | w_r——融合分中的 recency 加成（`1 + w_r·exp(-days_ago/τ) + w_c·confidence`）；recency 信号 = recency 锚点——`occurred_at` 单键（业务发生时间；缺值行读面回落 `created_at`，新写的行自带最强加成；2026-12-31 起的 #59/#73 裁定：访问回写与编辑不再挪锚——§2.15 暴露的命中回写反馈环就此闭合）。**实测（2026-12-20，LoCoMo 记忆臂——testing §2.14）**：同龄库上锚点改动的效果 ≈「关掉 recency」加平局裁决；在合成重铺（年龄分化）的库上，缺省权重（0.1 / 30）下 recency 开比关在 k = 5 少中 17 题（超出随机带）、k = 20 少中 9 题——缺省值还没有在真实时间结构上量过，要调请带配对 A/B（逐题落盘口 `LINGTAI_EVAL_RETRIEVAL_DUMP`）。0 = 该因子关；负值钳 0。**实测（2026-12-30 语料原生时间结构，testing §2.17；2026-12-31 在 occurred_at 锚上四臂复测，testing §2.19）**：τ = 30 时 recency 开对关为配对净负（§2.17 的 −22 / −13；§2.19 的 −23 / −7，k = 5 超随机带）——伤害在半衰形状而非锚点；τ = 365 读中性（+1 / +2，两次运行逐位一致）——缺省 τ 据此落 365 |
| `search.confidence_weight` | 0.0 | w_c——实测有害因子（保持 0；非零组合压低词法 R@5/MRR） |
| `search.recency_tau_days` | 365 | τ——recency 时间常数天（w_r>0 且 τ>0 才生效；缺省 2026-12-31 由 30 → 365，testing §2.19） |
| `search.rrf_k` | 60 | RRF 融合常数（`1/(k+rank)` 求和；k 越大位次差越平缓）；0 钳 1；负值/非整数 TOML 解析即拒 |
| `search.bm25_road_weight` | 1.0 | RRF BM25 路权重（`w_bm25·1/(k+rank_bm25) + w_vec·1/(k+rank_vec)`）；0 = 该路零贡献（条目仍入池）；负值钳 0；NaN 启动报错；inf 合法 |
| `search.vec_road_weight` | 1.0 | RRF 向量路权重（语义同上） |
| `search.query_rewrite` | false | BM25 路查询改写（双重闸：需 `[llm.chat]`——未配 chat 恒关、单次 warn；改写失败回退原查询） |
| `search.query_rewrite_roads` | `bm25` | 改写喂哪几路：`bm25`（向量路吃原查询）/ `both`；未知值 TOML 解析即拒 |
| `search.hybrid_recall` | 30 | 两路召回条数；0 钳 1；负值/非整数解析即拒；过滤在场时 over-fetch 窗另受 200 钳制 |
| `search.rerank_top` | 20 | 精排窗口（融合序前 N 条送精排；扩窗抬天花板、文本量线性涨）；0 钳 1 |
| `search.rerank_context` | `plain` | 精排文本上下文：`plain`（嵌入文本：title + body）/ `meta`（追加 `\n[YYYY-MM-DD] tags: …`——日期是 `lt:t:` 指针回溯的事件时间而非行回写时间；无指针 → 无日期段、不回退行时间）；未知值解析即拒 |
| `search.transcript_enabled` | true | transcript 检索通道总开关（2026-12-31 三轮 G1 ③ 门落定缺省开：管线验证、LoCoMo 单会话段评分 recall@5 0.791 vs 指针回溯 0.348、延迟预算内）；false = 通道、`/api/search` 与 `memory_search` 的 additive `transcript_hits` 块、四机制整体缺席。通道机制：architecture.zh-CN.md §6.6 |
| `search.transcript_top_k` | 20 | transcript 通道自有召回/返回窗——`transcript_hits` 不与 memory 通道共享 `limit`；0 钳 1；窗仍受 200 上限钳制 |
| `search.transcript_budget_tokens` | 16000 | `transcript_hits` token 预算——snippet chars/4 逐段累计，超预算尾裁（首段保底；裁剪先丢邻段） |
| `search.adjacent_w` | 0 | 邻段扩展窗：入选每段随附同会话 ±w 邻段（`adjacent` 键——不占 top_k 名额）；0 = 关（键恒缺席） |
| `search.transcript_render` | `full` | transcript snippet 渲染模式：`full`（缺省）= 现行三件套渲染（`<past_conversation index>` 框架 + 自然日期前缀 + 相对时间标注——零漂移）；`plain` = 裸 snippet 三剥（无包裹/无日期前缀/无 ` [i.e. …]` 标注；content 前 200 字符截断口径不变）——消融跑数借此分离渲染增益；未知值解析即拒。**消融读数：full 对 QA 为 −0.92pp 判负——QA 最优位形配 `plain`（full 的保留立场是渲染零漂移，非检索增益）** |
| `search.backfill_secs` | 300 | 嵌入回填调度间隔秒（钳 ≥60）：周期驱动 `Lingtai::backfill_embeddings` 收敛缺向量行（dims 漂移 / embed 服务宕机窗口落下的缺行——此前只有手动触发点，`lingtai embed`）。记忆与会话段两面都收敛（采集时没有 embedder 的段在这里补上向量）。补缺行，2026-12-23 起也重算掉队的向量——向量行带的内容哈希对不上当前内容的行（嵌入失败之后内容又变了，或重嵌读行之后行被改写、落库时没写）；升级前写入的向量不带哈希，不重算。换嵌入模型后下一轮把全部带指纹的记忆向量重算（见 `[llm.embedding]`）；`lingtai embed --force`（中断后可用 `--cursor` 续跑）管的是 2026-12-29 之前的哈希与段向量。只有内容被端点拒的行（恰 400 / 413 / 422 三类；401 / 404 / 405 / 429 等别的 4xx 不算）按轮退避——1、3、7……轮，封顶 63（2026-12-29 起）；端点类失败（宕机、超时、5xx、限流、鉴权、维度守卫）不进退避，端点恢复后的下一轮即全部重试；系统性失败（维度不符、401 / 403 / 404 / 429——试一行即停）与整轮连续 5 次非「内容被拒」的失败（一条 `warn`、不记账）都让本轮提前收尾（`aborted: true`）——新端点对每行都失败或挂住时至多付 5 次调用；手动回填（`lingtai embed` / 不带 `force` 的 REST 端点）与换嵌入模型都先清账。embedder 未配置时空转 no-op；无缺行、无掉队行时零嵌入调用（PG 各一次扫描查询；SQLite 的掉队扫描按 id 游标分块查询）；0 = 关闭 |
| `search.type_weights.<type>` | 无子表 = 全 1 | type 路由权重：五 type 显式键（`episodic`/`semantic`/`procedural`/`feedback`/`user`；非法 type 名解析即拒），混合排序段逐行乘 w_type；未给键槽位 = 1（identity）；值须为正有限浮点且不超过 `f32::MAX`——≤0/NaN/inf/超过 `f32::MAX` 解析即拒（0 在此不是合法「关闭」；关闭态 = 不给键） |
| ~~`search.mmr_lambda`~~ / ~~`search.session_weight`~~ | — | **已移除**：MMR 选择段与 transcript 通道会话级两级重排经真实语料消融判负移除（C1 四臂全负、multi-hop 单调恶化；session 重排 −0.38pp——业界 7 家成熟记忆产品零采纳）。仍配此两键的部署**启动即报错**：`[search]` 拒未知键，错误指名该键——按提示删掉残留行即可。读数存档：testing.zh-CN.md §2.1（M91 与 C1 块） |
| ~~`search.graph_weight`~~ / ~~`search.edge_weight_floor`~~ | — | **已移除**：检索图路经真实语料 A/B 判负废弃（MRR −19.4%，与权重无关）。仍配此两键的部署**启动即报错**：`[search]` 拒未知键，错误指名该键——按提示删掉残留行即可。本行当年保留未动的记忆边层已于 2026-12-14 退役（§16）；`graph_hits` 上下文块（实体图谱）仍在排序外消费图——受 `dream.entity_graph.enabled` 门控（缺省关，§6），且只在精确 `personal:` scope 上锚定 |

## 14. MCP 面（[mcp]）

单键。整段可选——缺席即缺省姿态（零漂移）。

| 节.键 | 缺省 | 说明 |
|---|---|---|
| `mcp.skills_supply` | false | 原生 MCP skills 通道（`io.modelcontextprotocol/skills`，SEP-2640）——**缺省关**，设 `true` 即显式开启（缺省于 2026-12-14 奥卡姆批 D 翻转）：开启后全部 active procedural 记忆（排除 TTL 过期）投影为 MCP skill，经 `skills/list` / `skills/get` / `resources/list` / `resources/read` 四方法供给（面语义见 [api.zh-CN.md](api.zh-CN.md) §3.1）；供给面变化点亮 `notifications/resources/list_changed` / `notifications/resources/updated` 订阅通知。`false` = capability 广告整体撤下 skills / resources / list_changed / subscribe，四个供给方法直接请求也答 `method_not_found`（-32601）——客户端只见纯工具面形态（企业自审场景：供给侧内容管控）。两种取值下工具 wire 均不变。客户端覆盖（2026-12-14 官方清单）：Claude Code（公测）与 OpenCode（实验开关）；Codex、Cursor、Gemini CLI 不支持——所以缺省关。`lingtai local` 网关不读此键——两面恒关 |

姿态注记：

- 供给面由 `render_skill_md` 单源渲染（`skill_render.rs`——hook 的 Skill 目录、到期目录也由同一模块渲染），无第二内容路径。
- 限额是固定常量、非配置键：供给钳**最新 100** 条（客户端每 server 上限；`modified_at` 降序），渲染产物超 **100KB** 跳过供给——两者触发时均在日志 warn。
- 可见性：非超管会话见本人 `personal:<sub>` 的 skill 加有读权的团队 / 项目库 skill（与 REST `/api/memories` 同一份行级可见视图）；超管 / 无鉴权见全库。
- `config.example.toml` 以缺省值（`skills_supply = false`）携带此键。

## 15. 客户端（~/.lingtai/config.toml，[client] + [llm.vision]）

客户端配置优先级：`LINGTAI_URL` / `LINGTAI_TOKEN` 环境变量 > `~/.lingtai/config.toml` > 内置默认（空白 env 视同未设）。`lingtai config init` 建骨架、`config set` 逐键改写；文件以 0600 权限落盘。`lingtai login` 的 LDAP 密码可由 `LINGTAI_PASSWORD` 环境变量非交互注入（空白视同未设，回落隐藏读；绝不进 argv），换发的 token 写入 `[client] auth_token`。

| 节.键 | 缺省 | 说明 |
|---|---|---|
| `client.server_url` | `http://127.0.0.1:8420` | serve 根地址（REST `/api` 与 MCP `/mcp` 同源）；`LINGTAI_URL` env 覆盖 |
| `client.gateway_bind` | `127.0.0.1:8421` | `lingtai local` 本地挂载的 streamable-http MCP 面的监听地址（stdio 网关的伴生面）——仅在 `--gateway` 可选形态下用到（install 缺省写直连 `/mcp` 条目） |
| `client.auth_token` | 空 = 不发送 | serve 鉴权 token（生效优先级 `LINGTAI_TOKEN` env > 本键；空白 = 未配置） |
| `client.default_user` | `default` | MCP 缺省落点的用户段：`lingtai local` 网关 memory_add 无 scope 时落 `personal:<default_user>`——与上游 serve `[dream] default_user` 保持同值 |
| `llm.vision.*`（`base_url/model/api_key/enable_thinking`） | 段缺席 = 不做图片识别 | **客户端面** `[llm.vision]`——`lingtai session ingest` 与会话结束 hook 的投递进程（`lingtai session flush --drain`）消费（docs 类 agent 推送前做本地 markdown 图片描述；非 docs 类 agent 与投递进程把内嵌 session 图片回填到占位行——预处理规则同 serve 面，见 §5；投递进程里每条记录的这一步有 120 秒总时限）。缓存落 `~/.lingtai/imgcache/`、原料落 `~/.lingtai/imgraw/`，键 = 原图 sha256（目录不可配、仅本人可读写、不自动清理） |

客户端 vision 编辑注记：**`lingtai config set` 没有此键的通道——须手编 TOML**（set 只覆盖上表四个 `[client]` 键；`config init` 的骨架输出逐字节不变，该段仅在配置时才序列化落盘）。本段无 env 覆盖通道。

客户端网络行为：对 lingtai 自有面（serve / `lingtai local` 网关 / REST——地址恒为本机或内网）的请求恒直连、不走系统代理（Clash 等系统代理劫持回环流量只会带来启动停顿与断链）；用户配置的外部 LLM/嵌入/重排端点（`[llm.*]`）保留系统代理（公司网络可能依赖代理出公网）。

### 15.1 输出语言（`--lang` / `LT_LANG` / `lt-lang`）

不是配置文件键——两个人类面的输出语言是运行期选择（协商链、字典分布与 rust-i18n 消费形态见 [docs/architecture.zh-CN.md](architecture.zh-CN.md) §2.5）：

| 面 | 机制（优先级序） | 缺省 |
|---|---|---|
| CLI 输出 | `--lang <zh\|en>` 全局 flag（全部子命令可用）→ `LT_LANG` env | zh |
| Web UI | `lt-lang` cookie → Header「中 / EN」切换按钮（写 cookie 后整页 reload）→ 无 cookie 时自动检测——**两条链、两种回落**：服务端链（壳页标题、登录文案）按 `Accept-Language` 协商（zh* → zh、en* → en），其余落 zh；工作台 JS 按 `navigator.language`（zh* → zh），其余落 en——非 zh 浏览器得到 en | zh（服务端链）/ 浏览器语言（工作台） |

- 两缺省都等于此前现状（零漂移）；`RUST_LOG` 诊断日志行不做本地化——目前以中文为主、中英混杂，不作契约面，告警请匹配结构化字段与 target，不要匹配消息文本。
- 取值为小写字符串 `zh` / `en`，先归一再匹配（`ZH`、`zh-CN` → zh）；未知值静默回落缺省，绝不报错。
- 两条链互相独立、不共享偏好存储。
- 刻意不做：MCP 工具描述与 REST API 错误消息不翻译（保持现状语言）。

## 16. 缺省、降级与已移除键

**降级铁则——未配置绝不等于坏：**

| 未配置 | 行为 |
|---|---|
| `[llm.chat]` | dream 的 LLM 级每轮跳过（启动单次 warn），调度循环照常运行；检索不受影响 |
| `[llm.chat_small]` | 判别类调用走主 `[llm.chat]` 客户端（同一 Arc 实例） |
| `[llm.embedding]` | 检索退化纯 BM25（无向量路） |
| `[llm.reranker]` | 无精排段 |
| `[llm.vision]` | 图片引用原样保留 |
| `server.auth_token` | 鉴权关——且此时若未设 `governance.auto_approve_min_confidence`，写入面自动审缺省落到 min = 0.5（REST save / MCP memory_add 中系统判定置信度 ≥ 0.5 的行落 active，见 §7；个人库提案的自动审也随之缺省开） |
| `[auth.ldap]` | LDAP 登录关（`/api/auth/login` 404；`GET /login` → 静态提示页） |
| `[auth.oauth]` | OAuth 端点不挂载（404）；JWT 通道不激活 |
| `auth.ldap.login_*` 取缺省 | 配了 `[auth.ldap]` 即开启失败登录限流——同一账号 10 次 / 同一客户端地址 30 次错口令（15 分钟内），之后答 429 且不外呼 LDAP（§2.1） |
| `dream.entity_graph.enabled = false` | pass 跳过且不消费水位 |
| `server.rate_limit_per_min = 0` | 无限流中间件、零响应头 |
| `server.rate_limit_anon_per_min = 0` | 无匿名限流器（根本不构造） |
| `server.trusted_proxies = []` | 不读转发头；客户端 IP = TCP 对端（该键出现之前的既有行为） |
| `governance.extract_on_add` false/未设 | 每次 add 落原文单条，零 LLM 调用（既有行为） |
| `ingest.agents = []` | 不起采集调度 |
| `[webhook]` 段缺席 | 调度器仍按缺省跑（订阅在表侧） |
| `[transcripts]` 段缺席 | **缺省生效——保留开（30 天）**；`retention_days = 0` 才是显式关闭 |
| `[prospective]` 段缺席 | **缺省生效——到期扫描开（60 秒）**；`scan_secs = 0` 才是显式关闭 |
| `[monitor]` 段缺席 | **缺省生效——遥测门开（600 秒）**；`enabled = false` / `scan_secs = 0` 才是显式关闭 |
| `[mcp]` 段缺席 | 原生 skills 通道**关**（缺省 false）；`skills_supply = true` 才是显式开启 |

**刻意不设的键**（设计注记而非遗漏）：**没有全局 token TTL 缺省**——到期按次登录指定（`expires_in_secs` / `--ttl-secs`），定时采集任务这类长寿命凭证除非显式签发，否则恒永久；vision 预处理常量（1568/q85）与 imgcache 目录固定、不可配。

**已移除键**：`[auth]` 旧键（tokens/admins）与 `[auth]` 空段（§2）；`search.graph_weight` / `search.edge_weight_floor`（§13）；`search.mmr_lambda` / `search.session_weight`（§13）；`dream.decay_soft_days` / `dream.decay_hard_days` / `dream.decay_type_days` / `dream.quality_sample`（随 dream decay / quality pass 一并退役）；`dream.audit_sample` / `governance.audit_auto_confidence`（随 dream 抽查 pass 一并退役）。`[auth]` 两类快速失败——TOML 解析报错或启动报错，绝不静默接受。四个 `search.*` 键同样：残留行使 TOML 解析失败并指名该键。退役的 `dream.*` 键与 `governance.audit_auto_confidence` 同样。客户端侧（§15）：`client.memory_dir` / `client.watch_scope`——随 `lingtai watch` 一并移除，残留行使 TOML 解析失败并指名该键，`config set` 也不再接受。

自 2026-12-13（奥卡姆批 B）起随检索反馈线退役的三键——**自该日起存量配置残留即启动失败**：TOML 解析被拒并报 ``unknown field `<键名>` ``。升级前先删掉这些行：

- `[dream.feedback]`——整段（`rejected_floor` / `actors_floor` / `window_days`），随 dream 反馈隔离级退役；报错指名 `feedback`。
- `search.exposure_log`——随检索曝光日志退役（§13）；报错指名 `exposure_log`。
- `governance.auto_invalidate`——唯一消费者是反馈隔离级，随其退役；报错指名 `auto_invalidate`。

由 `crates/lingtai-server/src/config/tests.rs` 的 `retired_feedback_keys_are_rejected` 锁定。

自 2026-12-14（奥卡姆批 C）起随记忆边图谱退役的三处配置——**存量配置残留即启动失败**：TOML 解析被拒并报 ``unknown field `<键名>` ``。升级前先删掉这些行：

- `storage.postgres.graph_backend`——随图引擎这条轴一并退役；报错指名 `graph_backend`。**两份样例配置都带着这一行**——照任一份样例配出来的部署升级时都会撞上（与 `storage.backend` 取值无关，一样被拒）。
- `[storage.graph]`——整段（含 `neo4j` 子表）；报错指名 `graph`。
- `[dream.link]`——整段（`top_n` / `sim_floor`），随 dream link pass 退役；报错指名 `link`。**两份样例配置同样带着整段生效行**——同一趟删掉（解析在第一个未知字段处就停）。

由 `crates/lingtai-server/src/config/tests.rs` 的 `retired_memory_graph_keys_are_rejected` 锁定。

缺省翻转（2026-12-14，奥卡姆批 D）——**两种情况都不影响启动，但缺省姿态变了**：`[mcp] skills_supply` 缺省改为 `false`（§14）。依赖旧缺省的配置升级后会失去原生 MCP skills 面——此前批准过 `lingtai:lingtai-<id>` 技能的 Claude Code 会发现技能清单消失；显式设 `skills_supply = true` 即恢复。已经显式写了该键的配置不受影响。同批退役了 `generate` 的 `skill-md` 目标与 `skill_list` / `skill_read` 两件工具——这几处锐边见 [deployment.zh-CN.md](deployment.zh-CN.md) §4.3。

**2026-12-15（奥卡姆批 F）删除——带旧键启动即失败**：配置里有 `[dream] audit_sample` 或 `[governance] audit_auto_confidence` 时启动失败并报出键名，手删这两行即可。本批之前两份样例配置的 `audit_sample = 20` 都是生效行，照样例配出来的部署升级都会撞上（`audit_auto_confidence` 在两份里都是注释行）。它们驾驭的抽查 pass 已退役——判决器改在 encode 里每条候选记忆入库前跑一次（写入时校验，见 [docs/architecture.zh-CN.md](architecture.zh-CN.md) §7.4），encode 阶段的 token 量约为原来的 2.2–3.4 倍；`[dream] audit_on_write = false` 可把两道写入时检查一并关掉。

**2026-12-16（奥卡姆批 H）删除——启动 / 加载即失败**：服务端配置带 `[gen]` 段（§8）启动失败并报段名；客户端配置带 `client.shared_cache_dir` 加载失败并报键名——本批之前两份样例配置都带 `[gen]` 段，照抄样例的部署升级前须删掉。同批把 `[dream] promote` 缺省翻 **false**（§6）——不失败，但缺省部署升级后不再自动晋升；要保留显式设 `dream.promote = true`。完整升级须知见 [docs/deployment.zh-CN.md](deployment.zh-CN.md) §4.3。

**未知键**：服务端与客户端的全部配置结构体都拒收未识别键（`deny_unknown_fields`）——任何段里拼错键或残留已废弃的键，TOML 解析即失败，错误指名该键；不存在「静默接受、缺省值照常生效」的段或子表（`[llm.chat]` 这类子表同样拒收未知键）。模型接入设置面（Web UI 与 `PUT /api/system/settings/llm`）的槽配置同样只认既定字段。

---

**团队部署模板是 `config.server.example.toml`**。PG 部署的三个前提：服务端安装 pgvector；缺省模式下安装 pg_search（≥ 0.25 + `shared_preload_libraries` 预加载；三种部署形态见 [docs/deployment.zh-CN.md](deployment.zh-CN.md) / README）——缺失则启动报错；部署机 PATH 里有 pg_dump——缺失则 warn。

---

## 17. dream 产出遥测门（[monitor]）

四段门禁证明组装正确，不证产出有效——M106 教训（encode prompt 改动产出归零而四门全绿；全账见 30 天复盘档）。本门是纯消费 events 表：独立 tick 扫描最近的 `dream.encode` 事件并按三固定阈值规则评估，越限落 `monitor.alert` 告警事件（actor `monitor`）+ 一行 warn 日志。**SPC 收窄版**——单 EWMA + 固定阈值、无自动调参（AIOps 退潮教训：非平稳流量上的异常检测 = 告警疲劳）。稳态安静（零事件零日志，due/retention 同口径）；webhook 订阅方（空 kinds 或 `monitor.*`）零扇出面改动即收到告警。

| Section.key | 缺省 | 说明 |
|---|---|---|
| `monitor.enabled` | true | 总开关（false = 不 spawn 遥测循环） |
| `monitor.scan_secs` | 600 | 评估间隔（钳 ≥60——遥测是分钟级需求，encode 事件本身小时级产出）；**0 = 显式关闭** |
| `monitor.zero_rounds` | 2 | Rule A：per-owner 连续零产出轮阈值（钳 ≥1）——`transcripts_scanned>0 && memories_created==0 && skipped_dup<transcripts_scanned`（全 dup 重复捕获轮为良性排除；M106 签名允许 `llm_error = 0`，故不要求错误计数） |
| `monitor.ewma_alpha` | 0.3 | Rule B、C：最近 20 条进样本的 encode 事件按 oldest→newest 折叠的 EWMA 平滑系数（(0,1]；NaN/越界经 `validate_monitor_floats` 启动拒） |
| `monitor.error_ratio_max` | 0.8 | Rule B、C：`skipped_llm_error / transcripts_scanned`（编码调用失败）与 `check_errors / (check_checked + check_errors)`（写入时校验失败——没有候选的轮、校验关闭的轮、校验上线前的事件都不进样本、也不占样本窗名额）两条比率的 EWMA 告警上限（[0,1]；最小样本 3 轮） |
| `monitor.cooldown_hours` | 24 | 同 (rule, owner) 告警冷却（进程内存；重启可能重复一条——记档接受） |

## 18. events 分级保留（[events_retention]）

events 底账设计上只插不删——没有任何面删过行：自托管 SQLite 文件无界增长，长期的高频主力是 `memory.exposed`（每次用户面检索一条，payload 内嵌至多 20 条 hits）。该种类已退役——检索不再写入——所以缺省白名单只留这一项（`memory.exposed` 30 天），用来把库里存量排空（升级后约 30 天内清完）。本调度器是 Kafka log compaction / S3 lifecycle 的同构物：事件 kind 的**白名单**，各配保留窗口。未列入的 kind——包括未来新增的一切事件常量——默认永久保留（审计底账安全边）。零删除的轮不落任何事件（`events.pruned` 仅在该 kind 真丢了行时才写——稳态安静，due/retention 同口径；actor `retention`，与 transcripts 保留调度器共用保留治理域身份）。与 `[transcripts]` 保留正交：对象、节奏、开关各自独立。两后端 schema 均随批补了 `(kind, at)` 索引，DELETE 永不全表扫。

| 键 | 缺省 | 含义 |
|---|---|---|
| `events_retention.enabled` | true | 总开关（false = 不 spawn 保留循环） |
| `events_retention.interval_secs` | 86400 | 清理循环间隔（钳 ≥600——治理日批非紧急面） |
| `events_retention.retire_days.<kind>` | `"memory.exposed" = 30`（已退役的曝光种类——只为排空存量，见上） | 白名单：事件 kind → 保留天数（`at` 距今超窗即删）；**0 = 该 kind 不清**。加行即扩白名单（如 `"memory.due" = 90`——到期触发历史，审计价值低）。自行设置 `retire_days` 的部署整表替换缺省，库里的存量 `memory.exposed` 不会被自动清（现状即如此） |
