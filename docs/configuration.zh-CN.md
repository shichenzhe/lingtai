# 配置参考（configuration）

[English](configuration.md) | 简体中文

本文是 lingtai **全部节/键/缺省/降级边界**的权威参考，覆盖两个配置面：

- **服务端配置文件**（`config.toml`，`lingtai serve` 消费），与
- **客户端配置**（`~/.lingtai/config.toml`，`lingtai` CLI 消费）。

写给部署或运行 lingtai 服务端的运维者，以及任何把 CLI 指向一个服务端的用户。

阅读顺序：[配置面速览](#配置面速览)是一张全节地图；§1–§15 是逐节参考（键/缺省/语义）；§16 汇总降级铁则、刻意不设的键与已移除键。

## 约定

- **`config.example.toml` 是唯一示例源**（本地单机形态）；团队 PG 部署模板另见 `config.server.example.toml`。
- **`config.example.toml` 是真实参考配置**：每个生效键都以缺省值在场——复制本文件为 config.toml 即得缺省行为零改；缺省=不写的能力段键（`[llm.*]` / `[auth.ldap]` / `[auth.oauth]` / 图谱权威键）以注释示例文档化——解除注释即启用。文档化键集与「缺省值与代码缺省一致」由 `crates/lingtai-server/src/config/tests.rs` 的 `example_config_effective_keys_frozen` 测试锁定（测试名承史实存——冻结本身已解除）。
- 派生可用配置：复制示例文件、改写需要的取值（如 bind / data_dir）、按需解注释，例如：

  ```bash
  sed 's|8420|9420|; s|\./data|/srv/lingtai/data|' config.example.toml > config.toml
  ```

- **降级铁则**：可选能力未配置时静默降级，绝不报错（全表见 §16）。
- 部署形态与运维背景见 [docs/deployment.zh-CN.md](deployment.zh-CN.md)；架构背景见 [docs/architecture.zh-CN.md](architecture.zh-CN.md)。

## 配置面速览

| 节 | 管什么 | 缺省姿态 |
|---|---|---|
| `[server]` | 监听地址、bootstrap token、集群角色、cookie Secure、per-user 限流 | 零配置单机 |
| `[auth]` → `[auth.ldap]` / `[auth.oauth]` | 身份源：LDAP 登录、OAuth 授权服务器 | 两子段皆缺 = 两者皆关 |
| `[storage]` / `[storage.postgres]` / `[storage.graph]` | 存储后端、BM25 通道、图引擎、守卫探活 | sqlite + 本地 `./data` |
| `[backup]` | 快照滚动 | 开（300s 间隔、留 24） |
| `[llm.chat]` / `[llm.chat_small]` / `[llm.embedding]` / `[llm.reranker]` / `[llm.vision]` | LLM 能力 | 各段缺席 = 该能力关 |
| `[dream]` / `[dream.link]` / `[dream.entity_graph]` | 离线固化各 pass | pass 缺省开；实体图谱**关** |
| `[governance]` | 写入审批门禁 | 空列表 = 直通 |
| `[gen]` | L0 摘要端点 | 开 |
| `[ingest]` / `[ingest.roots]` | 增量会话/文档采集 | agents 空 = 不起调度 |
| `[webhook]` | 事件外发节奏与护栏 | 调度器恒起、走缺省 |
| `[transcripts]` | 原始会话保留 | **缺省启用，30 天** |
| `[prospective]` | 到期触发记忆扫描 | **缺省启用，60 秒** |
| `[monitor]` | dream 产出遥测门（SPC 收窄版） | **缺省启用，600 秒** |
| `[search]` / `[search.type_weights]` | 检索排序参数 | 校准缺省，无须 LLM |
| `[mcp]` | MCP skills 供给面（SEP-2640） | 开（`skills_supply = true`） |
| `[client]`（+ 客户端文件内 `[llm.vision]`） | CLI 寻址、本地网关、watch/pull | 内置默认 |

> 可直接抄用的推荐搭配在 `docs/recipes/`：**llm-tiered-config.md**（分级姿态——主模型管生成、小模型管判别/抽取、VLM 管 docs 图片）与 **finetune-bge-m3.md**（嵌入微调数据配方，GAP-9 延续）。

## 1. 服务器核心（[server]）

| 节.键 | 缺省 | 说明 |
|---|---|---|
| `server.bind` | `0.0.0.0:8420` | 监听 |
| `server.auth_token` | 无 | bootstrap 超管 token（可选；兼作 users 表多用户形态的管理通道）。不写 = 鉴权关；非空值 = 全端点鉴权（REST `/api`、MCP `/mcp`、Web UI）；**空串启动报错**。生成建议 `openssl rand -hex 32`；多用户账号由超管经 `POST /api/users` 建号入库 |
| `server.role` | `all` | 集群角色：`all`（缺省）/ `api`（无状态读扩容副本——不持守卫锁、不 spawn 调度器）/ `worker`（调度器持有者，行为同 `all`）。`LINGTAI_ROLE` env 覆盖（env > toml；未设/空串不覆盖；未知值启动报错）。集群角色仅 PG 形态可用；`api` 拒绝 `bm25_backend="tantivy"`。见 [docs/deployment.zh-CN.md](deployment.zh-CN.md) §7 形态 C |
| `server.cookie_secure` | false | 登录 cookie Secure 标记：`true` 时登录 cookie（`?token=` 换发与 `/login` 表单两流）追加 `Secure`，供 HTTPS（TLS 终结/反代）部署用；纯 HTTP 勿开（浏览器拒收 Secure cookie，登录失效）。见 [docs/deployment.zh-CN.md](deployment.zh-CN.md) §5 |
| `server.rate_limit_per_min` | 0（关） | per-user 限流——机制见 §1.1 |
| `server.rate_limit_anon_per_min` | 0（关） | 匿名限流：只限流三通道均无凭据的请求，且只罩程序化前缀 `/api` `/mcp` `/oauth` `/.well-known`（UI 静态面透传——浏览器加载 css/js 永不被限流）；机制与 per-user 限流同款（60s 固定窗 / 429 + 响应头），键为 peer IP。依赖 peer 地址扩展——真实 serve 恒挂载；无扩展的进程内测试 fail-open 放行。429 命中数在 stats `auth.anon_throttled` 浮现 |
| `server.metrics_enabled` | true | Prometheus `/metrics` 端点：`true` 安装全局 metrics recorder 并挂载 `GET /metrics`（Prometheus 文本格式；鉴权开时无凭据 401，与 `/api/*` 同款）；`false` 不安装、路由不挂载（404 形态）。指标族与基数守卫见 [docs/api.md](api.zh-CN.md) §1.7。计数器进程生命周期——重启 reset 由抓取端 `rate()` 处理 |

最小定制示例（完整注释键字典见 `config.example.toml`）：

```toml
[server]
bind = "0.0.0.0:8420"
# auth_token = "<长随机串>"   # Token 鉴权：不写 = 关闭；非空值 = 开启（bootstrap 超管通道）
```

### 1.1 限流机制详解（`server.rate_limit_per_min`）

- 配额模型：**60s 固定窗内每 token 指纹**的最大请求数（键 = sha256(token) 前 16 hex）。token 提取与鉴权通道同源（Bearer / `X-Lingtai-Token` / cookie），不查身份表，也不豁免超管。
- 覆盖面：一层中间件覆盖 `/api/*` + `/mcp`（HTTP 层 429 传输防护，MCP wire 本身零变化）。
- 超限 → `429` + `Retry-After: <窗剩余秒>` + `X-RateLimit-Limit` / `X-RateLimit-Remaining: 0`；启用期间每个被计数的响应都附带 Limit/Remaining 两个响应头。
- **0 = 关**——不挂中间件、零响应头、零行为漂移。无 token 的请求恒透传（无键可计数，也不挂头）。
- hooks/watch 轮询形态推荐 ≥ 300/min。

### 1.2 匿名限流（`server.rate_limit_anon_per_min`）

- 同一 `RateLimitStack` 上的第二重窗，键为 **peer IP**（取 axum `ConnectInfo` 扩展；缺席 → 透传，fail open）。携带任一凭据（Bearer / `X-Lingtai-Token` / cookie）的请求豁免——本窗只计纯匿名流量。
- 覆盖面：挂在 auth 中间件**更外层**（内层看不到无凭据请求——外层 401 已先行淘汰），只罩程序化前缀 `/api` / `/mcp` / `/oauth` / `/.well-known`；UI 静态面原样透传（浏览器取 css/js 不带凭据）。
- 响应形态与响应头与 per-user 限流一致；每次 429 递增 stats `auth.anon_throttled` 计数。
- **0 = 关**（缺省）——匿名限流器根本不构造，零漂移。

认证失败可观测性同栈搭载（无配置键）：鉴权开启时，对**确实携带** token 的请求答 401 会落一条节流的 `user.login_failed` 审计事件——每 token 指纹每 5 分钟窗至多一条（payload `{reason:"invalid_token", count, token_fingerprint}`，重复计入 `count`，token 本体永不出现）；活窗总数在 stats `auth.invalid_token_5m` 浮现。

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

`[auth]` 段内仅 `ldap` / `oauth` 合法，其余键解析层即拒。

### 2.1 LDAP 身份源（[auth.ldap]）

整段可选——段缺失 = LDAP 登录能力关闭（`/api/auth/login` 恒 404；`GET /login` 303 到静态提示页——POST 无凭证落 401、带有效凭证 404）。示例文件整段保持注释形态（能力段形态——解除注释即启用）。绑定形态二选一：**直绑**（只配 `dn_template`）或**搜索**（`user_base` + `user_filter` 必备，服务账号可选）。

| 节.键 | 缺省 | 说明 |
|---|---|---|
| `auth.ldap.url` | `""`（空串） | LDAP 服务器 `ldap://host:389` 或 `ldaps://host:636`（连接即 TLS）；段已配置而 url 为空 → 启动报错（规则 1） |
| `auth.ldap.starttls` | false | 明文端口上协商 STARTTLS；与 `ldaps://` 互斥（规则 4） |
| `auth.ldap.timeout_secs` | 5 | 连接/绑定/搜索超时秒（每登录新建连接，无池化） |
| `auth.ldap.dn_template` | 无 | 直绑形态：用户 DN 模板，`{login}` 占位（如 `uid={login},ou=people,dc=example,dc=com`）——免服务账号 |
| `auth.ldap.service_dn` | 无 | 搜索形态：预绑定的服务账号 DN；无 `service_password` 也合法（匿名服务 bind），配置时与之成对 |
| `auth.ldap.service_password` | 无 | 服务账号密码；已配置而无 `service_dn` 启动报错（规则 6——孤儿键属配置残留） |
| `auth.ldap.user_base` | 无 | 用户搜索基 DN（搜索形态必备，规则 3） |
| `auth.ldap.user_filter` | 无 | 用户搜索过滤器，`{login}` 占位，如 `(&(objectClass=person)(uid={login}))`（搜索形态必备，规则 3） |

**启动校验六条（fail-fast——配置错误不得静默放行）**：

1. 段已配置但 `url` 为空 → 报错（不得静默当作关闭）；
2. `dn_template` 与任一 service 形态键（`service_dn`/`service_password`/`user_base`/`user_filter`）同配 → 报错（直绑与搜索二选一）；
3. service 形态缺 `user_base` 或 `user_filter` → 报错（两者是定位用户 DN 的必备键；`service_dn`/`service_password` 可缺省——匿名 bind/search 是有意允许的形态）；
4. `ldaps://`（大小写不敏感）+ `starttls = true` → 报错（双重 TLS 封装，多数服务器将拒绝）；
5. 绑定形态一个都没配（只配 `url`）→ 报错（每次登录恒 Unreachable）；
6. 孤儿 `service_password`（无 `service_dn`）→ 报错（密码只与服务账号 DN 成对使用）。

LDAP 登录行为（管道/JIT 建号/多 token）见 [docs/architecture.zh-CN.md](architecture.zh-CN.md) §5；登录三面见 [docs/api.zh-CN.md](api.zh-CN.md)。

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
| `security.secrets_key` | 未设 = `<data_dir>/secrets.key` | 加密**存库机密**的主密钥——目前是 Web UI（`/app/settings`，见 [docs/api.zh-CN.md](api.zh-CN.md) §1.8）保存的模型接入设置。取值为 64 位 hex，或 base64 的 32 字节。未设 = 首次使用时在数据目录自动生成密钥文件（0600）。**密钥文件须随数据库一起备份**——换了密钥，库内设置无法解密（服务回退配置文件基线并提示文档不可读，重新保存即可覆盖恢复）。多节点部署须在每个节点显式配置同一把密钥：密钥文件按主机各管各的，数据库是共享的 |

## 3. 存储（[storage] / [storage.postgres] / [storage.graph]）

| 节.键 | 缺省 | 说明 |
|---|---|---|
| `storage.data_dir` | `./data` | SQLite 目录/索引/快照 |
| `storage.backend` | `sqlite` | `sqlite`（单机零配置）/ `postgres`（团队部署）；未知值启动报错，不静默回退 |
| `storage.postgres.dsn` | 无 | PG 连接 DSN——`backend = "postgres"` 时**必填**；缺失或连不上启动报错、**不回退** sqlite |
| `storage.postgres.max_pool` | 8 | 连接池上限（钳 ≥2；单写者守卫连接恒占池中 1 条——业务可用连接 = max_pool − 1） |
| `storage.postgres.bm25_backend` | `pg_search` | BM25 通道：`pg_search`（BM25 内置于 PG，需 ≥ 0.25 + `shared_preload_libraries` 预加载）/ `tantivy`（装不了 pg_search 的环境的逃生舱——本地 tantivy 索引，不探测扩展、不建索引）；未知值启动报错 |
| `storage.postgres.graph_backend` | `relational` | 图谱查询面引擎（**回退键**——权威键是 `[storage.graph] graph_backend`）：`relational`（递归 CTE）/ `age`（PG 专用，需 `CREATE EXTENSION age`；扩展缺席启动报错、不静默回退）/ `neo4j`（参数在 `[storage.graph.neo4j]`）；未知值启动报错。SQLite 部署经 `[storage.graph]` 键选图后端——本键不被消费 |
| `storage.postgres.guard_probe_secs` | 30 | 守卫连接 split-brain 探活周期秒；失联/失锁/超时 → fail-closed 退出（宁可停服不可双写）；**0 = 关**（split-brain 风险由部署侧自行承担）。`api` 角色不持守卫连接，本键对其不生效。见 [docs/deployment.zh-CN.md](deployment.zh-CN.md) |
| `storage.graph.graph_backend` | 无（回退 postgres 键） | **权威键**（两键同设时以本键为准）：`relational` / `age` / `neo4j`。图谱面与存储后端正交（sqlite/PG + Neo4j 合法；sqlite + age 启动拒绝——age 需同库同事务前提） |
| `storage.graph.neo4j.uri/user/password` | 无 | `graph_backend = "neo4j"` 时三键必填（缺任一启动时指名报错）。uri 形态 `neo4j://host:port`（bolt 端口缺省 7687；uri userinfo 里的凭据不被解析——认证走 user/password 两键） |

## 4. 备份（[backup]）

| 节.键 | 缺省 | 说明 |
|---|---|---|
| `backup.strategy` | `snapshot` | 仅支持 `snapshot` |
| `backup.interval_secs` | 300 | 快照滚动间隔（秒） |
| `backup.keep` | 24 | 保留份数 |

## 5. LLM 能力（[llm.chat] / [llm.chat_small] / [llm.embedding] / [llm.reranker] / [llm.vision]）

`[llm.*]` 全部可选——未配置 = 该能力关闭，不报错（见 §16）。端点全部 OpenAI 兼容（`base_url` 是含 `/v1` 前缀的兼容根）。

| 节.键 | 缺省 | 说明 |
|---|---|---|
| `llm.chat.base_url/model/api_key` | 无 = 能力关 | 主 chat 模型；eval `--qa-judge` 同源消费。`api_key` 可缺省（无鉴权服务） |
| `llm.chat.enable_thinking` | 不发送 | 思考模式开关，以 `chat_template_kwargs.enable_thinking` 透传；关思考实测大幅提速（Qwen3 系思考模型须配 `false`——否则正文留在 `reasoning_content`、该次调用按失败计）。缺键 = 请求体逐字节不变（零漂移） |
| `llm.chat_small.*`（`base_url/model/api_key/enable_thinking`） | 无 = 判别 pass 全走主模型（零漂移） | 判别/抽取**小模型**（主/辅分级）——独立完整的 ChatCfg 形状。未配置或配置无效（base_url 不可解析等）时，启动单次 warn 后回退到主 `[llm.chat]` 客户端（同一 Arc 实例，行为逐字节一致）。路由明细见下 |
| `llm.embedding.base_url/model/api_key/dims` | 无 = 检索退化纯 BM25 | `dims` 缺省 1024，须与模型实际输出一致——否则嵌入写入被维度守卫拒绝 |
| `llm.embedding.query_prefix` | 缺省不配 = 两面裸文本（零漂移） | instruction-aware 嵌入模型（如 Qwen3-Embedding `"Instruct: …\nQuery: "`）的 query 侧指令前缀——只作用于检索/查询嵌入（`embed_queries`）；文档面（播种/backfill）按官方 passage 侧约定恒为裸文本 |
| `llm.reranker.base_url/api_key/format/model` | 无 = 无精排段 | 双形态：`format` 缺省 `"tei"` / `"cohere"`；`model` 仅 cohere 形态透传（未配则请求省略该字段——TEI 无 model 概念）；未知 format 启动明确报错 |
| `llm.vision.*`（`base_url/model/api_key/enable_thinking`） | 无 = 图片引用原样保留（零漂移） | docs 摄取 + session 图片回填的 VLM 图片描述——详见下文 |

**在界面上覆盖**——五个槽位也可以不写配置文件，改在 `/app/settings` 页填写：取值存库（用 `[security] secrets_key` 主密钥加密，见 §2.3），**按槽整份覆盖**配置文件的对应段；配置文件仍是基线，清除某槽的覆盖即回到基线。保存后**重启服务才生效**（页面会标出待生效的槽位）；嵌入模型的 `dims` 锁定为库内向量维度。每个槽位带「测试连接」——发一次最小真实请求，不落库。

**chat_small 路由**（见 [docs/architecture.zh-CN.md](architecture.zh-CN.md) §7）：**小**模型承接 audit / cross_check（encode 内挂的 on-write 钩子）/ entity / link / merge / promote；**主**模型承接 encode 总结 / upgrade / profile。`dream scheduler started` 日志带 additive `chat_small` 字段标示当前形态。

**vision 详解**：

- 端点形状：OpenAI 兼容**多模态**端点（图片走 user 消息的 `image_url` data URL 分量）。两面共用同一 describer 与缓存：增量采集调度面的 `docs` agent 占位行描述 + **session 图片回填**——claude-code JSONL 内嵌 base64 图片重新挂回其 `[图片 sha256=…]` 占位行并描述（原料恒落 `<data_dir>/imgraw/`，无 describer 也先落盘、描述可后补）；配置无效时单次 warn 降级（图片原样保留，不阻断调度）。
- 识别面：仅 markdown **内嵌相对路径**引用——`http(s)://` 与绝对路径原样跳过；PDF 文件只落抽取文本（内嵌图片不抽出）。
- 预处理规则（常量硬编码、不可配）：长边 >1568 等比缩小 + JPEG q85 重编码；小图字节级透传；GIF 取首帧。
- 思考模型须配 `enable_thinking = false`——否则正文留在 `reasoning_content`、该次调用按失败计（fail-open 保留原行）。
- 缓存：以**原图** sha256 为键落 `<data_dir>/imgcache/`——客户端面见 §15。

## 6. dream 离线固化（[dream] / [dream.link] / [dream.entity_graph]）

| 节.键 | 缺省 | 说明 |
|---|---|---|
| `dream.schedule_secs` | 3600 | 调度间隔（钳 ≥1）；**0 = dream 调度器关** |
| `dream.default_user` | `default` | owner=="default" 的 dream 落库映射到的用户（同源映射三处消费：encode 落点 / audit 反解 / profile 聚合；具名 owner 恒落 `personal:<owner>`，不受此键影响） |
| `dream.audit_sample` | 20 | 每轮随机抽查的 active episodic 条数；0 = 纠错级关 |
| `dream.quality_sample` | 0 | 分层质量审计每层配额（第十一位 pass，2026-12-08）：五型记忆各随机抽这么多条 active 行，LLM 评三布尔（stale 过时 / misleading 误导 / trivial 琐碎），每轮聚合一条 `dream.quality` 事件 + `/api/stats` dream 段 `quality` 键。**纯读数零动作**——估计面校准前不产动作。0 = 整级关（缺省；纯 LLM 成本闸门，按需开——entity_graph 同款） |
| `dream.upgrade_scan` | 2000 | 每轮扫描的最近 active episodic 窗口条数；0 = 升级级关（含批准对账） |
| `dream.merge_scan` | 1000 | 每轮扫描的最近 active 记忆窗口条数；0 = 归并级关 |
| `dream.decay_soft_days` | 90 | 未访问超此天数 → confidence ×0.9（地板 0.1；user/feedback 永不衰减）；0 = 软级关 |
| `dream.decay_hard_days` | 180 | 超此天数**且** conf<0.2 → conflict 提议人工裁决（永不自动归档）；两参全 0 = 整级关（衰减级纯规则——无 `[llm.chat]` 也照常运行） |
| `dream.feedback.rejected_floor` | 0 = 关 | 反馈隔离级（第 11 pass）：窗口内同一记忆的 `memory.feedback` rejected 信号按 **distinct actors** 去重达此阈 → Active 行置 conflict 入人审队列（检索即隐；resolve dismiss 即恢复；游标滞回防拉锯）。0 = 整级关（缺省零漂移——负反馈维持纯观测现状） |
| `dream.feedback.actors_floor` | 2 | 同判据的 distinct actor 下限（防围剿：单 actor 再多 rejected 也不隔离） |
| `dream.feedback.window_days` | 7 | 信号新鲜度窗——窗外 rejected 不计（陈年信号不能翻案） |
| `dream.redact` | true | LLM 管道双重过滤（输入侧 + 产出 body）；false = 直通 |
| `dream.audit_on_write` | true | on-write audit 矛盾钩子（encode 每条新记忆的同 scope 横向对账）；false = 钩子整体短路 |
| `dream.profile` | true | 画像级开关（逐 owner 的 user/feedback 聚合） |
| `dream.invalidate_on_rewrite` | true | 会话回退软失效联动——Rewrite 重捕获时旧 source 记忆批量置 conflict（软失效不删除，可人工回滚）；false = 三态判定仍返回但不联动 |
| `dream.encode_prompt` | — | encode 级 system prompt 覆盖。**缺省/空白 = 现行生产 prompt 常量逐字零漂移**；配置值 trim 后在 encode_pass 选择点生效（输出 JSON 数组契约与 parse 层不动）。动机是消融跑数 D/H 臂的域适配 prompt（生产 prompt 为编码 Agent 会话口径，对日常生活语料结构性输出 `[]`）——方法学对照件非生产建议：域适配值只进跑数 `LINGTAI_EVAL_EXTRA_TOML` 与报告；config.example.toml 仅注释示例 |
| `dream.promote` | true | 晋升级总开关（false = 整体短路；缺省零漂移由 ACL 资格门保证——无 project ACL 行的部署，晋升级全程零动作） |
| `dream.promote_scan` | 500 | 每轮候选上限（近窗无水位）；0 = 该级关 |
| `dream.promote_confidence_floor` | 0.7 | L1 晋升低置信人审阈（越界值消费时钳 [0,1]；NaN 启动报错） |
| `dream.generalize_confidence_floor` | 0.8 | L2 泛化人审阈（比 L1 严——team 广播面更宽，误泛化代价更高） |
| `dream.promote_dedup_sim` | 0.6 | 目标库前置查重下限（L1/L2 共用——top-1 相似度 ≥ 此值即跳过重写） |
| `dream.entity_graph.enabled` | **false** | 实体图谱总开关（成本闸门——抽取逐记忆一次 LLM 调用，且无 ACL 式资格门兜底）。false = 整体 skip 且不消费水位（重新启用后从水位续扫）；开启而无 `[llm.chat]` = pass 内部自 skip、单次 warn |
| `dream.entity_graph.hops` | 1 | 实体邻接遍历跳数上限（查询面参数；钳 1..=2 防深链爆炸） |
| `dream.link.top_n` | 8 | 链接级 knn 候选邻居数；0 = 该级关 |
| `dream.link.sim_floor` | 0.35 | 链接级候选余弦下限（纯规则分阈——候选便宜且确定） |

链接级降级：无 `[llm.chat]` → 候选降级为规则边（weight 恒 0.5、reason `rule:knn`）；无 `[llm.embedding]` → 链接级整体 skip（单次 warn、零写入零报错）。

## 7. 写入门禁（[governance]）

| 节.键 | 缺省 | 说明 |
|---|---|---|
| `governance.require_approval` | `[]` = 直通 | scope 门禁列表——命中该 scope 的写入须审批。前缀匹配语义：尾星条目（`team:*`）命中全部子域（`team:eng`）；无尾星条目按精确等值 |
| `governance.judge_confidence` | `true` = 开 | 写入面置信度判定。REST save / MCP memory_add **不采信客户端自报的 `confidence`**：开关开且配了 `[llm.chat]` 时，写入当次由模型给分并落库（该分再参与 `auto_approve_min_confidence` 自动审）；开关关或没有主模型时取缺省 0.5。判定调用失败时取缺省分**并**不对该行自动批准（fail-closed——留在待审）。Web UI 不提供置信度输入 |
| `governance.auto_approve_min_confidence` | 未设 = 关 | 用户写入面自动审的置信度阈值。设置后，REST save / MCP memory_add 落 pending 的行若**系统判定**的置信度 `>= x` 在同次调用内自动批为 active（actor `auto`、审计事件 `memories.approved` reason=`auto:confidence>=x`、版本链快照可回滚）。procedural 类恒豁免（投影为 SKILL.md 直达 agent 执行面）。未设 = 既有行为恒 pending |
| `governance.auto_approve_conflict_floor` | 未设 = 关 | 矛盾预检 BM25 floor（仅在 min_confidence 在场时联动生效）：自动批前对照同 scope BM25 top-1（排除自命中、仅 active 行），分数 `>= x` → 留 pending 交人工裁决。BM25 分数未归一——经验校准走 `/api/stats` `auto_review` 质量三键回流 |
| `governance.extract_on_add` | `false` = 关 | 写入面原子化抽取。`true` 时 REST save / MCP memory_add 的 body 达 `extract_min_chars` 字符即经一次 LLM chat 调用拆为 N 条自包含原子事实，逐条走同一 pending 门（原文行**不**落库）；响应返回首条拆分行 + additive `extracted_ids`（全部 N 条 id，批量锚 `extract-on-add:<8hex>` 落每行 `sources`）。LLM 失败或 <2 条回退原文单条（fail-open，`trigger_dropped` 先例）。需 `[llm.chat]`——chat 缺席 = 能力关，仅启动单次 warn |
| `governance.extract_min_chars` | `200` | 抽取触发下限（body 字符数）；低于此值原文直通，不调 LLM |
| `governance.extract_max_items` | `8` | 单次抽取条目上限；LLM 产出超限截断前 N 条（钳制 [1,32]，话痨防御——不报错） |
| `governance.auto_invalidate` | false = 关 | dream 全自动失效：`true` 时 decay 硬级提议与 feedback 隔离翻转**直通 Archived**（缺省 `false` = 落 **Conflict** 进 `/app/review` 冲突段人审）。两种取值下版本链落款前缀（`decay candidate: ` / `feedback quarantine: `）不变——否决抑制（人工恢复带 `veto:` reason 即不再重复提案）与 stats `invalidation` 分列都按前缀判定、与终态无关；feedback 全自动轮额外不开 conflicts 行、不发 `conflicts.opened`（`memories.invalidated` 单点事件保 stats `quarantined` 计数口径不变）。启用前经 `/api/stats` `invalidation.by_*` + `vetoed` 校准 |
| `governance.audit_auto_confidence` | 未设 = 关 | audit pass 的 contradictory 置信门槛（仅在 audit pass 运行时生效——需 `[llm.*]`）：LLM 裁决 `contradictory` 但 `confidence` 缺失或 `< θ` 时**降级走 `unverifiable` 路径**进人审，不自动 apply 纠正——安全阀优先于自动归档，反馈隔离阈值模式镜像。未设 = 裁决按面值采信，逐字节零漂移 |

## 8. 生成物（[gen]）

| 节.键 | 缺省 | 说明 |
|---|---|---|
| `gen.l0` | true | L0 端点开关（false → `GET /api/l0` 404——配置性关停 = 能力不存在；CLI 侧降级省段） |
| `gen.l0_sessions` | 8 | 输入窗口：最近 N 会话（钳 ≥1；不足 N 返回现有全部） |
| `gen.l0_lines` | 15 | 产出行数上限 |

## 9. 增量采集（[ingest] / [ingest.roots]）

| 节.键 | 缺省 | 说明 |
|---|---|---|
| `ingest.agents` | `[]` | 启用的 adapter 名（agent wire 名；registry 按名解析——未知名 warn 后跳过）。空 = 不 spawn 采集调度。`docs` 形态是本地目录文档摄取（递归 `.md` + `.pdf`，扩展名大小写不敏感）；CLI 面 `--path` 必填（无默认根），serve 面的根来自 `[ingest.roots]` |
| `ingest.roots.<agent>` | _(缺省)_ | per-agent 扫描根覆盖（`[ingest.roots]` 表：键 = agent wire 名，值 = 路径数组）。三态：键**存在（含空数组）即完全取代**该 agent 的默认根（空 = 显式不扫）；**缺键 = 保持默认根**行为；配置目录不存在时启动 warn 一次、按空扫描（tick 面天然宽容——目录出现后下一轮自动生效） |
| `ingest.interval_secs` | 300 | 扫描间隔（钳 ≥1） |
| `ingest.quiet_secs` | 120 | 会话静默判定（mtime 距今超过该秒数才算写完——进行中的会话不采集） |

## 10. Webhook 事件外发（[webhook]）

本段只承载**调度参数**——订阅清单在 `webhooks` 表、经 REST（`/api/webhooks`，users 族超管门）动态管理；建订阅即刻生效，无须重启。

投递模型：

- 拉取游标调度器（at-least-once）对每次投递 POST 完整事件 envelope + HMAC-SHA256 签名头（`X-Lingtai-Signature`；secret 在建订阅时由服务端生成，唯一一次可见）。单订阅内保序（队头阻塞）。
- 与 `[ingest]`（`agents` 空 = 不起调度）不同，webhook 调度器在持调度角色的实例上**恒起**——订阅是动态的，`[webhook]` 段缺席 = 走缺省值而非关闭；零订阅时每轮 tick 首查即短路、零写入。
- 订阅 `url` 受超管门（users 族）——SSRF 面（localhost/内网/metadata 端点）在该信任边界内。

| 节.键 | 缺省 | 说明 |
|---|---|---|
| `webhook.interval_secs` | 10 | 投递轮询间隔（钳 ≥1） |
| `webhook.batch` | 100 | 单订阅单轮拉取上限 |
| `webhook.max_attempts` | 5 | 单事件重投轮数上限，耗尽即跳过 |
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
- 两档豁免保活：**被引用**（active 记忆的 `sources` 含指向该行的 `lt:t:` 行 id 指针；二代内容寻址指针在清理后落 changed→purged 降级路径，同样不断链）与 **dream 未提炼**（行 id 超出该 owner 水位 `enc:o:<owner>`，或无水位）。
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
| `search.exposure_log` | true | 检索曝光底账（spec 2026-12-08-exposure-signals）：每次用户面检索（REST `/api/search`、MCP `memory_search`）落一条 `memory.exposed` 事件 `{query, hits: [{memory_id, rank}] 前 20 + overflow, total}`——去偏/FSRS 所需的带 rank 曝光分母；**false = no-op**（events 表增速的运维逃生舱） |
| `search.confidence_hint` | true | 检索低置信元信号总开关（spec 2026-12-08-confidence-hint）：thin（返回 < 3 且查询非空）时响应附 additive `retrieval` 键 `{hint:"low", reasons, suggestion:"rephrase-or-graph"}`；**false = 恒缺席** |
| `search.rerank_score_min` | 0.0 | rerank 分数门阈值：精排跑过且 top 分 < 此值 → reasons 加 `rerank_score`。**0 = 门关**——tei/cohere 分数域不同，按自配格式校准后开（未校准的门不如没有） |
| `search.recency_weight` | 0.1 | w_r——融合分中的 recency 加成（`1 + w_r·exp(-days_ago/τ) + w_c·confidence`）；recency 信号 = `last_accessed_at`（命中异步回写 + get 单条刷新同源）。0 = 该因子关；负值钳 0 |
| `search.confidence_weight` | 0.0 | w_c——实测有害因子（保持 0；非零组合压低词法 R@5/MRR） |
| `search.recency_tau_days` | 30 | τ——recency 时间常数天（w_r>0 且 τ>0 才生效） |
| `search.rrf_k` | 60 | RRF 融合常数（`1/(k+rank)` 求和；k 越大位次差越平缓）；0 钳 1；负值/非整数 TOML 解析即拒 |
| `search.bm25_road_weight` | 1.0 | RRF BM25 路权重（`w_bm25·1/(k+rank_bm25) + w_vec·1/(k+rank_vec)`）；0 = 该路零贡献（条目仍入池）；负值钳 0；NaN 启动报错；inf 合法 |
| `search.vec_road_weight` | 1.0 | RRF 向量路权重（语义同上） |
| `search.query_rewrite` | false | BM25 路查询改写（双重闸：需 `[llm.chat]`——未配 chat 恒关、单次 warn；改写失败回退原查询） |
| `search.query_rewrite_roads` | `bm25` | 改写喂哪几路：`bm25`（向量路吃原查询）/ `both`；未知值 TOML 解析即拒 |
| `search.hybrid_recall` | 30 | 两路召回条数；0 钳 1；负值/非整数解析即拒；过滤在场时 over-fetch 窗另受 200 钳制 |
| `search.rerank_top` | 20 | 精排窗口（融合序前 N 条送精排；扩窗抬天花板、文本量线性涨）；0 钳 1 |
| `search.rerank_context` | `plain` | 精排文本上下文：`plain`（嵌入文本：title + body）/ `meta`（追加 `\n[YYYY-MM-DD] tags: …`——日期是 `lt:t:` 指针回溯的事件时间而非行回写时间；无指针 → 无日期段、不回退行时间）；未知值解析即拒 |
| `search.transcript_enabled` | false | transcript 检索通道总开关：false = 通道、`/api/search` 与 `memory_search` 的 additive `transcript_hits` 块、四机制整体缺席（零漂移）；true = 段混合通道就绪（BM25+向量通道内 RRF + token 预算尾裁）。通道机制：architecture.zh-CN.md §6.6 |
| `search.transcript_top_k` | 20 | transcript 通道自有召回/返回窗——`transcript_hits` 不与 memory 通道共享 `limit`；0 钳 1；窗仍受 200 上限钳制 |
| `search.transcript_budget_tokens` | 16000 | `transcript_hits` token 预算——snippet chars/4 逐段累计，超预算尾裁（首段保底；裁剪先丢邻段） |
| `search.adjacent_w` | 0 | 邻段扩展窗：入选每段随附同会话 ±w 邻段（`adjacent` 键——不占 top_k 名额）；0 = 关（键恒缺席） |
| `search.transcript_render` | `full` | transcript snippet 渲染模式：`full`（缺省）= 现行三件套渲染（`<past_conversation index>` 框架 + 自然日期前缀 + 相对时间标注——零漂移）；`plain` = 裸 snippet 三剥（无包裹/无日期前缀/无 ` [i.e. …]` 标注；content 前 200 字符截断口径不变）——消融跑数借此分离渲染增益；未知值解析即拒。**消融读数：full 对 QA 为 −0.92pp 判负——QA 最优位形配 `plain`（full 的保留立场是渲染零漂移，非检索增益）** |
| `search.backfill_secs` | 300 | 嵌入回填调度间隔秒（钳 ≥60）：周期驱动 `Lingtai::backfill_embeddings` 收敛缺向量行（dims 漂移 / embed 服务宕机窗口落下的缺行——此前只有手动触发点）。embedder 未配置时空转 no-op；无缺行零嵌入调用；0 = 关闭 |
| `search.type_weights.<type>` | 无子表 = 全 1 | type 路由权重：五 type 显式键（`episodic`/`semantic`/`procedural`/`feedback`/`user`；非法 type 名解析即拒），混合排序段逐行乘 w_type；未给键槽位 = 1（identity）；值须为正有限浮点——≤0/NaN/inf 解析即拒（0 在此不是合法「关闭」；关闭态 = 不给键） |
| ~~`search.mmr_lambda`~~ / ~~`search.session_weight`~~ | — | **已移除**：MMR 选择段与 transcript 通道会话级两级重排经真实语料消融判负移除（C1 四臂全负、multi-hop 单调恶化；session 重排 −0.38pp——业界 7 家成熟记忆产品零采纳）。仍配此两键的部署**不会报错**：`[search]` 不拒未知键，残留行被静默接受、无任何效果——删除即可。读数存档：testing.zh-CN.md §3.2/§C1 |
| ~~`search.graph_weight`~~ / ~~`search.edge_weight_floor`~~ | — | **已移除**：检索图路经真实语料 A/B 判负废弃（MRR −19.4%，与权重无关）。仍配此两键的部署**不会报错**：`[search]` 不拒未知键，残留行被静默接受、无任何效果——删除即可。边层本身未动，`graph_hits` 上下文块仍在排序外消费图 |

## 14. MCP 面（[mcp]）

单键。整段可选——缺席即缺省姿态（零漂移）。

| 节.键 | 缺省 | 说明 |
|---|---|---|
| `mcp.skills_supply` | true | MCP skills 供给面（SEP-2640）：全部 active procedural 记忆（排除 TTL 过期）投影为 MCP skill，经 `skills/list` / `skills/get` / `resources/list` / `resources/read` 四方法供给（面语义见 [api.zh-CN.md](api.zh-CN.md) §3.1）；供给面变化点亮 `notifications/resources/list_changed` / `notifications/resources/updated` 订阅通知。`false` = capability 广告整体撤下 skills / resources / list_changed / subscribe——客户端只见纯工具面形态（企业自审场景：供给侧内容管控）。两种取值下工具 wire 均不变 |

姿态注记：

- 供给面复用渲染器单源（`render_skill_md`）——每份 SKILL.md 与 `generate --target skill-md` 落盘及 `skill_read` 工具逐字节同源，无第二内容路径。
- 限额是固定常量、非配置键：供给钳**最新 100** 条（客户端每 server 上限；`modified_at` 降序），渲染产物超 **100KB** 跳过供给——两者触发时均在日志 warn。
- 身份钳制与工具面同款：非超管会话只见本人 `personal:<sub>` 的 skill（缺省 scope 回填、显式越界拒绝）；超管 / 无鉴权见全库（`skill_list` 语义）。
- `config.example.toml` 以缺省值（`skills_supply = true`）携带此键。

## 15. 客户端（~/.lingtai/config.toml，[client] + [llm.vision]）

客户端配置优先级：`LINGTAI_URL` / `LINGTAI_TOKEN` 环境变量 > `~/.lingtai/config.toml` > 内置默认（空白 env 视同未设）。`lingtai config init` 建骨架、`config set` 逐键改写；文件以 0600 权限落盘。

| 节.键 | 缺省 | 说明 |
|---|---|---|
| `client.server_url` | `http://127.0.0.1:8420` | serve 根地址（REST `/api` 与 MCP `/mcp` 同源）；`LINGTAI_URL` env 覆盖 |
| `client.gateway_bind` | `127.0.0.1:8421` | `lingtai local`（stdio MCP 网关）的 http 反代监听地址 |
| `client.auth_token` | 空 = 不发送 | serve 鉴权 token（生效优先级 `LINGTAI_TOKEN` env > 本键；空白 = 未配置） |
| `client.memory_dir` | 空 = 未启用 | `lingtai watch` 的 auto memory 同步根目录（与 Claude Code 的 autoMemoryDirectory 指向同一目录） |
| `client.watch_scope` | `personal:default` | `lingtai watch` 同步的 scope |
| `client.default_user` | `default` | MCP 缺省落点的用户段：`lingtai local` 网关 memory_add 无 scope 时落 `personal:<default_user>`——与上游 serve `[dream] default_user` 保持同值 |
| `client.shared_cache_dir` | 空 = 缺省路径 | `lingtai pull` 的共享缓存根目录（空 = `~/.lingtai/shared-cache`；**非空时启用 watch 叠加刷新**） |
| `llm.vision.*`（`base_url/model/api_key/enable_thinking`） | 段缺席 = 不做图片识别 | **客户端面** `[llm.vision]`——`lingtai session ingest` 消费（docs 类 agent 推送前做本地 markdown 图片描述；非 docs 类 agent 把内嵌 session 图片回填到占位行——预处理规则同 serve 面，见 §5）。缓存落 `~/.lingtai/imgcache/`、原料落 `~/.lingtai/imgraw/`，键 = 原图 sha256（目录不可配） |

客户端 vision 编辑注记：**`lingtai config set` 没有此键的通道——须手编 TOML**（set 只覆盖上表七个 `[client]` 键；`config init` 的骨架输出逐字节不变，该段仅在配置时才序列化落盘）。本段无 env 覆盖通道。

客户端网络行为：对 lingtai 自有面（serve / `lingtai local` 网关 / REST——地址恒为本机或内网）的请求恒直连、不走系统代理（Clash 等系统代理劫持回环流量只会带来启动停顿与断链）；用户配置的外部 LLM/嵌入/重排端点（`[llm.*]`）保留系统代理（公司网络可能依赖代理出公网）。

### 15.1 输出语言（`--lang` / `LT_LANG` / `lt-lang`）

不是配置文件键——两个人类面的输出语言是运行期选择（协商链、字典分布与 rust-i18n 消费形态见 [docs/architecture.zh-CN.md](architecture.zh-CN.md) §2.5）：

| 面 | 机制（优先级序） | 缺省 |
|---|---|---|
| CLI 输出 | `--lang <zh\|en>` 全局 flag（全部子命令可用）→ `LT_LANG` env | zh |
| Web UI | `lt-lang` cookie → Header「中 / EN」切换按钮（写 cookie 后整页 reload）→ 无 cookie 时 `Accept-Language` 自动检测（zh* → zh、en* → en，两者皆无 → 落缺省 zh） | zh |

- 两缺省都等于此前现状（零漂移）；`RUST_LOG` 诊断日志保持英文。
- 取值为小写字符串 `zh` / `en`，先归一再匹配（`ZH`、`zh-CN` → zh）；未知值静默回落缺省，绝不报错。
- 两条链互相独立、不共享偏好存储。
- 刻意不做：MCP 工具描述与 REST API 错误消息不翻译（保持现状语言）。

## 16. 缺省、降级与已移除键

**降级铁则——未配置绝不等于坏：**

| 未配置 | 行为 |
|---|---|
| `[llm.chat]` | encode/upgrade/profile 跳过 LLM 段；检索不受影响 |
| `[llm.chat_small]` | 判别 pass 走主 `[llm.chat]` 客户端（同一 Arc 实例） |
| `[llm.embedding]` | 检索退化纯 BM25（无向量路） |
| `[llm.reranker]` | 无精排段 |
| `[llm.vision]` | 图片引用原样保留 |
| `server.auth_token` | 鉴权关 |
| `[auth.ldap]` | LDAP 登录关（`/api/auth/login` 404；`GET /login` → 静态提示页） |
| `[auth.oauth]` | OAuth 端点不挂载（404）；JWT 通道不激活 |
| `dream.entity_graph.enabled = false` | pass 跳过且不消费水位 |
| `server.rate_limit_per_min = 0` | 无限流中间件、零响应头 |
| `server.rate_limit_anon_per_min = 0` | 无匿名限流器（根本不构造） |
| `governance.auto_invalidate` 未设/false | decay/feedback 提议落 Conflict 交人审（既有行为） |
| `governance.audit_auto_confidence` 未设 | audit 裁决按面值采信（既有行为） |
| `governance.extract_on_add` false/未设 | 每次 add 落原文单条，零 LLM 调用（既有行为） |
| `ingest.agents = []` | 不起采集调度 |
| `[webhook]` 段缺席 | 调度器仍按缺省跑（订阅在表侧） |
| `[transcripts]` 段缺席 | **缺省生效——保留开（30 天）**；`retention_days = 0` 才是显式关闭 |
| `[prospective]` 段缺席 | **缺省生效——到期扫描开（60 秒）**；`scan_secs = 0` 才是显式关闭 |
| `[monitor]` 段缺席 | **缺省生效——遥测门开（600 秒）**；`enabled = false` / `scan_secs = 0` 才是显式关闭 |
| `[mcp]` 段缺席 | skills 供给面**开**（缺省 true——SEP-2640 capability 照广告）；`skills_supply = false` 才是显式关闭 |

**刻意不设的键**（设计注记而非遗漏）：**没有全局 token TTL 缺省**——到期按次登录指定（`expires_in_secs` / `--ttl-secs`），watch 守护进程这类长寿命凭证除非显式签发，否则恒永久；vision 预处理常量（1568/q85）与 imgcache 目录固定、不可配。

**已移除键**：`[auth]` 旧键（tokens/admins）与 `[auth]` 空段（§2）；`search.graph_weight` / `search.edge_weight_floor`（§13）；`search.mmr_lambda` / `search.session_weight`（§13）。`[auth]` 两类快速失败——TOML 解析报错或启动报错，绝不静默接受。四个 `search.*` 键则不然：`[search]` 忽略未知键，残留行被静默接受、无任何效果。

**未知键**：只有 `[auth]` 与 `[search.type_weights]` 拒收未识别键（`deny_unknown_fields`——在这两处拼错键会让 TOML 解析失败）。其余各段一律忽略：拼错或已废弃的键照常解析通过，不报错、不打日志，缺省值照常生效。改完配置文件后请对照本文各表核对键名，不要指望启动报错来兜底。

---

**团队部署模板是 `config.server.example.toml`**。PG 部署的三个前提：服务端安装 pgvector；缺省模式下安装 pg_search（≥ 0.25 + `shared_preload_libraries` 预加载；三种部署形态见 [docs/deployment.zh-CN.md](deployment.zh-CN.md) / README）——缺失则启动报错；部署机 PATH 里有 pg_dump——缺失则 warn。

---

## 17. dream 产出遥测门（[monitor]）

四段门禁证明组装正确，不证产出有效——M106 教训（encode prompt 改动产出归零而四门全绿；全账见 30 天复盘档）。本门是纯消费 events 表：独立 tick 扫描最近的 `dream.encode` 事件并按两固定阈值规则评估，越限落 `monitor.alert` 告警事件（actor `monitor`）+ 一行 warn 日志。**SPC 收窄版**——单 EWMA + 固定阈值、无自动调参（AIOps 退潮教训：非平稳流量上的异常检测 = 告警疲劳）。稳态安静（零事件零日志，due/retention 同口径）；webhook 订阅方（空 kinds 或 `monitor.*`）零扇出面改动即收到告警。

| Section.key | 缺省 | 说明 |
|---|---|---|
| `monitor.enabled` | true | 总开关（false = 不 spawn 遥测循环） |
| `monitor.scan_secs` | 600 | 评估间隔（钳 ≥60——遥测是分钟级需求，encode 事件本身小时级产出）；**0 = 显式关闭** |
| `monitor.zero_rounds` | 2 | Rule A：per-owner 连续零产出轮阈值——`transcripts_scanned>0 && memories_created==0 && skipped_dup<transcripts_scanned`（全 dup 重复捕获轮为良性排除；M106 签名允许 `llm_error = 0`，故不要求错误计数） |
| `monitor.ewma_alpha` | 0.3 | Rule B：最近 20 条 encode 事件按 oldest→newest 折叠的 EWMA 平滑系数（(0,1]；NaN/越界经 `validate_monitor_floats` 启动拒） |
| `monitor.error_ratio_max` | 0.8 | Rule B：`skipped_llm_error / transcripts_scanned` 的 EWMA 告警上限（[0,1]；最小样本 3 轮） |
| `monitor.cooldown_hours` | 24 | 同 (rule, owner) 告警冷却（进程内存；重启可能重复一条——记档接受） |

## `[events_retention]` —— events 分级保留

events 底账设计上只插不删——没有任何面删过行：自托管 SQLite 文件无界增长，高频主力是 `memory.exposed`（每次用户面检索一条，payload 内嵌至多 20 条 hits）。本调度器是 Kafka log compaction / S3 lifecycle 的同构物：事件 kind 的**白名单**，各配保留窗口。未列入的 kind——包括未来新增的一切事件常量——默认永久保留（审计底账安全边）。零删除的轮不落任何事件（`events.pruned` 仅在该 kind 真丢了行时才写——稳态安静，due/retention 同口径；actor `retention`，与 transcripts 保留调度器共用保留治理域身份）。与 `[transcripts]` 保留正交：对象、节奏、开关各自独立。两后端 schema 均随批补了 `(kind, at)` 索引，DELETE 永不全表扫。

| 键 | 缺省 | 含义 |
|---|---|---|
| `events_retention.enabled` | true | 总开关（false = 不 spawn 保留循环） |
| `events_retention.interval_secs` | 86400 | 清理循环间隔（钳 ≥600——治理日批非紧急面） |
| `events_retention.retire_days.<kind>` | `"memory.exposed" = 30` | 白名单：事件 kind → 保留天数（`at` 距今超窗即删）；**0 = 该 kind 不清**。加行即扩白名单（如 `"memory.due" = 90`——到期触发历史，审计价值低） |
| `dream.decay_type_days.<type>.{soft_days,hard_days}` | （缺席） | type 分层衰减覆盖表（2026-12-09）：衰减域三型（episodic / semantic / procedural）各配 soft/hard 窗——表内 type 只覆盖该型的全局两键，表外型走全局。**缺省不配此表 = 纯全局语义零漂移**（未校准的隐式分层难审计——按读数配，业界共识如 episodic 短窗 / semantic 长窗）。`user`/`feedback` 恒不衰减是 store 契约铁则，配键启动拒（`validate_decay_type_days`） |
