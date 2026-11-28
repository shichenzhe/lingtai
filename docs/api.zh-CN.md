# 服务接口全景（api）

[English](api.md) | 简体中文

本文是 lingtai 对外接口的**全景参考**：REST 路由表、MCP 工具、Web UI 路由与 CLI 子命令。架构背景（五层拓扑、数据模型、写入治理）见 [docs/architecture.md](architecture.md)；接入手册见 [docs/integrations.md](integrations.md)；CLI 参数细节即本文 §5；MCP wire 的扩展授权口径见 [docs/frozen-contracts.md](frozen-contracts.md)。

**接口契约地位**：权限矩阵与错误码语义（401/403/404/409/422 严格区分——401 未认证 / 403 越权 / 404 存在性不泄露 / 409 状态机冲突 / 422 请求体不合法）是接口契约，逐行如下表，不得凭记忆改写。

## 1. REST（58 route 项 / 70 个 method handler，role 矩阵在 api.rs + feedback.rs + webhooks.rs；OAuth AS 端点组为公开面——门是 `[auth.oauth]` 在场性，handler 在 oauth.rs）

| 路由 | 方法 | 权限 |
|---|---|---|
| `/api/search` | GET | 已认证 reader+（?q/&type/&limit/&offset/&scope=（含尾星）/&status/&since/&until/&explain=1；additive `graph_hits` 键；explain 面另附 `rewritten_query`——改写器关键词产物，注入改写器时才有——与 `rewritten_time`——改写器解析的时间窗 `{since, until}` 归一 UTC 形态，skip-None（无时间意图时缺席）；呈现 ≠ 生效：显式 `since`/`until` 优先；M62：`type`/`scope` 收**逗号分隔多值**（`type=episodic,semantic`、`scope=team:a,project:*`）——字段内 OR（IN；跨字段 AND 不变）、scope 逐段沿用尾星语法、空段（含纯空白/整参空串）→ 400 严格式、每参至多 64 段（超限 → 400）、多段时 reader 门逐段判星剥基——**任一段 denied 即 403**，不静默裁剪段；逗号即分隔符，scope 命名不含逗号——；M85 增 `include_expired`（缺省 false——TTL 过期行检索面隐身，`true` 显式含过期；与列表端点同参数名同语义）；M86 增 `not_type`/`not_scope` 布尔 NOT 排除（REST-only，MCP wire 冻结不动——沿 explain 先例）：与 `type`/`scope` 完全对称的逗号分隔多值（同套切分规则：空段 400 / 每参超 64 段 400 / scope 逐段沿用尾星语法），语义 `NOT（匹配任一排除值）`、与正面过滤跨字段 AND 组合；`not_scope` 段**有意不进 ACL 判定**（排除只收窄结果集、不引入新检索锚——无 `scope=` 参数时普通用户的行级可见谓词〔scope_view，M10-TA2〕照常叠加，排除面无越权通道） |
| `/api/memories` | GET/POST | list（全过滤参数）· save（恒 pending；M85 增可选 body 键 `expires_at`——绝对 RFC3339，落库归一 UTC，非法 400，不传 = 永续，wire additive；记忆 DTO 带 `expires_at` skip-None——永续行不长 null 键；列表面增 `include_expired` 缺省 false：过期行缺省从列表与检索隐身，`include_expired=true` 显式可见，`GET /api/memories/{id}` 照常带字段直取——TTL = 检索不可见而非不存在） |
| `/api/memories/upsert-by-source` | POST | writer+（mtime 仲裁，响应含 skipped_stale；新 source 受门禁） |
| `/api/memories/{id}` | GET/PATCH | 读（additive `?at=` as-of 历史读——见下 as-of 端点注记） · 编辑（版本链） |
| `/api/memories/{id}/status` | POST | admin+（审核裁决） |
| `/api/memories/{id}/versions` | GET | 读 |
| `/api/memories/{id}/rollback/{version_no}` | POST | admin+ |
| `/api/memories/{id}/edit-proposal` | POST | 目标 scope 的 writer+（过门禁编辑提案——见下提案两端点注记） |
| `/api/memories/{id}/deprecate-proposal` | POST | 目标 scope 的 writer+（过门禁弃用提案） |
| `/api/capture` | POST | writer+（transcripts/事件；transcripts 落请求者名下 owner——未鉴权/单 token 恒 "default"，payload owner 字段忽略；M86：transcript payload 收可选 `untrusted` 布尔，缺省 false——外部上下文标记〔A6〕：行照常落库读面照常、`lt:t:` 溯源不受影响，dream encode 门下推排除——不可信会话不进提炼防污染；是请求体参数非配置键） |
| `/api/index` | GET | 读（索引视图） |
| `/api/graph` | GET | 读（图谱邻域查询 ?seed=&hops=1\|2&scope=——ACL 同 index_view + 行级 fail-closed 两道；seed 悬空 404 / hops 越界或非数字 400；additive REST-only） |
| `/api/graph/entities` | GET | 读（M89 实体图谱邻域 ?seed=<名>&hops=1\|2&scope=——实体名 seed，归一后精确匹配 canonical 再过别名表解析，双 miss 404；节点带**子图内**无向 `degree`；边保持有向三元组 + 溯源 `source_memory_id`（底账口径不滤状态）；命中无关系 200 单节点 degree=0；hops 越界 400；additive REST-only，MCP wire 不动） |
| `/api/admin/embed-backfill` | POST | 超管（向量回填） |
| `/api/stats` | GET | 已认证 |
| `/api/l0` | GET | 已认证（[gen] l0=false → 404） |
| `/api/transcripts` | GET | 已认证（底账列表/检索，M53——十可选参数、owner 硬门、裸数组摘要投影；见下 transcripts 检索端点注记；M83 增 `include_purged`——tombstone 行默认滤除） |
| `/api/transcripts/{id}` | GET | 已认证（T0 原文回溯，双语义：`:id` = ULID 行 id 直读（行 owner 门）或 URL 编码 `lt:t:` 指针（`?owner=` 必带且 == 请求者，缺/空 400；两代指针分径——新格式哈希门控 exact/changed / 旧格式行 id 回表；无行 200+missing 与 404 分层）；`?max_chars=` 钳 [1,24000] 缺省 24000；M83：已过期（tombstone）行回 **200 + status=purged** 携 `purged_at`、无 content——指针链不断；**交接单窄放行**见下文第 2 节；原文未脱敏——本人租户限制是安全边界） |
| `/api/handoffs` | POST/GET | 已认证（建单 from_user=请求者强制，工作位校验：from==to 须 machine/agent 至少一项差异否则 400；列表 `?direction=in\|out\|all` + `?status=` 缺省活跃单，超管全量；响应不含 bundle 全文） |
| `/api/handoffs/{id}` | GET | from/to/超管可读（全量 bundle；越权 404——存在性不泄露；additive `declined` 键） |
| `/api/handoffs/{id}/accept` | POST | 仅 to（非 pending 409） |
| `/api/handoffs/{id}/done` | POST | to + from + 超管（非 accepted 409；from 关单=收回读权的正当场景） |
| `/api/handoffs/{id}/cancel` | POST | from + 超管（任意态；幂等：cancelled 再 cancel 204） |
| `/api/handoffs/{id}/redirect` | POST | pending 态 from+超管 / accepted 态仅超管（body `{to_user}` 改单不换 id；to 方不可原地改道——脱手走 decline/forward） |
| `/api/handoffs/{id}/decline` | POST | 仅 to 且 pending（body `{reason}`；单保持 pending 归 from 处置，不自动 cancel） |
| `/api/conflicts` | GET | 已认证（M86 A3 审阅队列——conflicts 表，v22）：查询 `?status=`（open 缺省 / resolved / dismissed / all——终态两支各自可筛、all 全量兜底；未知取值与空串/纯空白串 → 400）+ `?owner=` + `?limit=`（行数钳 1..=100，缺省 20）。**owner 门**沿 M53 transcripts 列表形态 + 一处有意收严：超管/无鉴权 owner 入参可用（缺省全量）；普通用户硬门本人库——且与 M53 的「入参无视」不同，显式 `owner=他人` → **403**（治理裁决面上显式索取他人队列是越权意图，不是拼错过滤参数）。裸数组响应，`created_at DESC`；行全字段透出（id/owner/kind/left_id/right_id/status/evidence/resolution/resolved_by/resolved_at/created_at——治理审计面；evidence 已是 redact 通道产物）。落表来源 = dream 两分支：audit_write new_suspect 与 audit unverifiable 落行时各追加 `conflicts.opened` 审计事件（payload conflict_id/left/right/kind，单侧形态 right 显式 null） |
| `/api/conflicts/{id}/resolve` | POST | owner 门裁决终态（M86 A3；后端 = core 门面 `Lingtai::resolve_conflict` 单点）：body `{action}`（confirm \| dismiss，必填）+ `{keep}`（left \| right，可选——仅双侧 confirm 消费）。**四分支状态机**（action × 矛盾对形态）：双侧 confirm（right_id 在场，必带 keep）——kept 侧 Conflict 态恢复 active、被弃侧走既有 archived 链（旧行快照入版本链，reason `conflict resolved by <actor>: keep <kept_id>`——可回滚）；单侧 confirm（right 为 null）——裁决对象即 left 本身，恢复 active，无弃置；dismiss——误报，在场两侧恢复 active（本就 active 的侧幂等跳过），行转 dismissed。**keep 形态对合**（keep 在场 ⟺ confirm ∧ 双侧）：双侧 confirm 缺 keep / 单侧 confirm 带 keep / dismiss 带 keep → 400（静默忽略会掩盖调用方把单侧当双侧的建模错误）。门序：先读行（未知 → 404）→ owner 门（普通用户 × 他人行 → 403——可见性已立、仅缺归属）→ body 值域（400）。409 两形态（IllegalTransition，`handoff_conflict` 同款手动构造）：已终态行再裁 / 目标记忆态与迁移预期不符。actor 沿 M80 口径（`human:<user>`，无鉴权回落 `x-lingtai-actor` 头 / `human:anonymous`）；成功后逐迁移行同步检索索引；`conflicts.resolved` 审计事件（payload conflict_id/action/keep/actor）warn-not-fail——行与记忆迁移已事务提交，事件是审计旁路 |
| `/api/dream/runs` | GET | 已认证（M86 A4 dream run 聚合列表——门形态沿 `/api/stats`：已认证全局门，reader 可见——内网口径只读观测聚合；中间件 401 已拒未认证）：`?limit=` = 返回 run 行数上限（缺省 20，钳 1..=100）。events 行按 payload `run_id` 聚合（dream.* 倒序）为 run 行 `{run_id, started_at, ended_at, pass_count, passes[]}`（组内 passes 重排 `at ASC, id ASC`、payload 全透出）；裸数组响应，最新 run 在前。`run_id` 语义：scheduler 轮首生成小写 ULID 并 set run 上下文——整轮 dream pass 事件（含 pass 内 conflicts.opened / memories.approved）自动附同一 additive `run_id` 键；调度器轮外事件（REST/MCP 用户面、CLI 直跑路径、人工裁决）不带。A4 前历史事件无 run_id 则省略——不造伪 run。**截尾边界**：取回窗口 = limit × 16 条事件；深于窗口的 run 在窗口内截尾（按 run_id 聚合不分裂——尾段 pass 缺席，低频深 run 形态） |
| `/api/dream/runs/{id}` | GET | 已认证（M86 A4 单 run 全明细——stats 同款门）：run_id 精确过滤直取（SQL 侧 payload 键过滤，不受列表端点取回窗口深度限制）；单 run 取回上限 512 条事件（防御性上限——run 事件数实践为个位数量级）。未知 id / A4 前无 run_id 历史 → 404 |
| `/api/acl`、`/api/acl/{scope}` | GET / PUT·DELETE | **仅超管** |
| `/api/project-team`、`/api/project-team/{project}` | GET / PUT·DELETE | **仅超管**（项目归属映射：PUT UPSERT body `{team}` 回读行 DTO / DELETE 幂等 204；promote L2 的目标解析表；PUT 挂 GitLab 式天花板校验——目标 team private 且 project 档位更开放 → 409，形状见下） |
| `/api/teams`、`/api/teams/{team}/members`、`/api/teams/{team}/members/{user}` | GET · GET / PUT·DELETE | **仅超管**（403 face `teams`；团队根聚合 `{team, members, visibility}`——档位缺行读 internal / 成员行 `{team, user, role, created_at, modified_at}` 升序 / PUT body `{role}` UPSERT 回读行 DTO——首个成员隐式建团 / DELETE 幂等 204；审计 `team.member_added` / `team.member_role_changed` / `team.member_removed`） |
| `/api/scope-meta`、`/api/scope-meta/{scope}` | GET / PUT·DELETE | **仅超管**（403 face `scope-meta`；档位行 `{scope, visibility}` 升序 / PUT body `{visibility}` UPSERT 回 `{scope, visibility}`——天花板校验，违例 409 列明细 / DELETE 删行 = 回缺省 internal，project 侧视同调档 internal 校验，幂等 204；审计 `scope_meta.visibility_changed`） |
| `/api/users`、`/api/users/{u}/…` | GET/POST · POST reset-token/disable/enable · PATCH is_admin · DELETE · GET tokens · DELETE tokens/{id} | **仅超管**（建/重置/login 的 token 一次性返回或 cookie 落地；`PATCH {is_admin}` 翻超管位——把含自己在内的最后超管降级 → 409，单语句条件判定，审计 `user.role_changed`；`GET …/tokens` 列 `[{id, label, created_at}]` 升序——库里本就无 hash 可泄；`DELETE …/tokens/{id}` 单枚吊销，幂等 204，审计 `user.token_revoked`——仅实际删行时落；reset-token **吊销该用户全部 token 并发一枚新**（多 token 下「重置 = 核弹」心智保持成立，v16；新枚恒永久——M54 起 reset 仍不吃任何 TTL）；最后超管行禁删——单语句条件判定） |
| `/api/users/{u}/export` | GET | 超管或本人（M56 per-user 数据导出，GDPR Art.20——见下 per-user 导出/抹除端点注记） |
| `/api/users/{u}/purge` | POST | **仅超管**（无鉴权信任态放行——users 管理族门口径；见下 per-user export/purge 注；M89 起图谱档在两后端先清 `entity_aliases` 再清 `entities`〔第十一计数键〕——修复挂过别名的用户 purge 被 FK 卡死整个事务的缺陷） |
| `/api/feedback` | POST | 目标记忆 scope 的 reader（检索反馈信号采集——见下反馈两端点注记） |
| `/api/feedback/summary` | GET | 已认证（聚合下钻；普通用户按行级可见性过滤、超管/无鉴权全量——`/api/search` 同款 ScopeView 口径） |
| `/api/webhooks`, `/api/webhooks/{id}` | GET/POST · PATCH/DELETE | **仅超管**（M64 webhook 订阅管理——users 族门；`POST {url, kinds?, secret?}` 建订阅（url 须 http/https、kinds 条目为事件 kind 或 `prefix.*` 通配、显式 secret 须 ≥16 字符——缺省服务端生成 32 字节 hex，201 响应**唯一一次**可见）；`GET` 列表 secret 脱敏 `secret_tail` 尾 4 位；`PATCH {url?, kinds?, enabled?}` 部分更新（None 不动）；`DELETE` 删除——未知 id 404；审计 `webhook.created/updated/deleted`，payload 永不含 secret） |
| `/api/webhooks/{id}/replay` | POST | **仅超管**（M72 事件回放——游标回拨；users 族门；未知 id 404 / 禁用订阅 409（错误体言明先 PATCH enabled=true）/ `after` 查无 400——存在性经 events 尾探测，合法但即最新的 ULID 同样 400：其后已无可补）。body `{after?}` = events 既有 ULID——投递游标回拨到该事件**之后**重投；缺省/空 = 回拨到最早（全量回放，补订阅前历史与故障窗口漏投）。响应 `200 {replayed_from, note}`——既有调度器下个 tick 起补投（零新投递逻辑；since=RFC3339 时间形态递延，客户端自行换算 ULID）。重投即 at-least-once——接收方按 `X-Lingtai-Delivery`/`X-Lingtai-Event` 信封头去重；退避/死信语义全继承 M69。审计 `webhook.replayed`（payload：webhook_id/url/after，永不含 secret） |
| `/api/auth/login` | POST | **免鉴权公开端点**——LDAP 登录（M50）：body `{username, password, label?}` → JIT 建号（恒非超管，审计 `user.created`）或既有同名号 → 发一枚 token 入 `user_tokens`（审计 `user.ldap_login` + `user.token_issued`）；200 `{username, token, created}`。M54 增 additive body 键 `expires_in_secs`（u64；0/缺省 = 永久，服务端钳 60..31_536_000 不回 400）——签出 token（含 JIT 建号首枚）的到期落 `user_tokens.expires_at`（v17），认证时强制——过期与未知 token 同答 401。错误码语义（管道序）：未配置 `[auth.ldap]` → **404**（能力不暴露、零漂移——畸形 body 也恒 404）；缺 username/password 或坏 body → **422**；username 不过白名单/保留名 → **400**（先于 LDAP 外呼）；凭据错 → **401**；LDAP 上游不可达/超时 → **503**（通用文案，细节只进服务端日志）；账号禁用 → **403**（拒登不自动恢复——LDAP 验证通过后才查禁用） |
| `/.well-known/oauth-authorization-server` | GET | **免鉴权公开端点**——AS 元数据 200 JSON（M73 OAuth 授权层；七键：`issuer` / `authorization_endpoint` / `token_endpoint` / `registration_endpoint` / `grant_types=["authorization_code"]` / `response_types=["code"]` / `code_challenge_methods=["S256"]`）；`[auth.oauth]` 在场才挂载——缺席恒 404 零漂移（本组五行同口径）；`issuer` 从请求 Host 头推导 |
| `/.well-known/oauth-protected-resource` | GET | **公开**——RS 元数据 200 `{authorization_servers:[<自指>]}`（M73）——/mcp `WWW-Authenticate` 挑战头指向的发现锚；`[auth.oauth]` 在场才挂载（同上） |
| `/oauth/register` | POST | **公开**——public client 动态注册（M73，RFC 7591）：body `{redirect_uris:[...], client_name?}` → **201** `{client_id, redirect_uris, client_name?}`；落 dream_state kv `oauth:client:{id}` 持久（无新表）；挂载门同上 |
| `/oauth/authorize` | GET/POST | **公开**——授权码同意面（M73）：GET 跑校验链后判登录态——匿名 302 `/login?next=`（LDAP 表单登录是浏览器流完整支持面；bootstrap-token-only 部署无表单，该断链是已知递延边界）→ 零 JS 同意页（复用 /login 会话）；POST（表单）重跑 GET 全部校验（CSRF 姿态 = 同源表单 + 登录会话），同意 → 302 `redirect_uri?code&state`、拒绝 → 302 带 `error=access_denied`；code 一次性（用后即删）+ 60s TTL；**PKCE S256 强制**（plain 拒）；`redirect_uri` 与预注册清单严格匹配（防开放重定向）；挂载门同上 |
| `/oauth/token` | POST | **公开**——双 grant，form-urlencoded（M73 授权码+PKCE / **M81 refresh**）：授权码 + PKCE verifier 交换 → 200 `{access_token, token_type:"Bearer", expires_in}`——JWT（HS256）有效期缺省 60 分钟（`token_ttl_secs`；<60 启动报错），`super` claim 跟随授权者身份级别；`grant_type=refresh_token`（**M81**）：授权码响应新增 additive `refresh_token` 键（32 字节随机 hex，kv `oauth:refresh:{token}` 持久，固定 30 天 TTL——设计上不加配置键），refresh 验在场+未过期+client_id 绑定后**用即旋转**（旧凭证先删再签新对——已焚凭证复用 → 400 `invalid_grant`；防重放），resource 沿用签发时的；错误面 400 `invalid_grant` 等不区分细节（防探测）；well-known 元数据宣告双 grant；挂载门同上 |
| `/mcp` | POST | streamable-http MCP（多用户模式：M76 起普通用户凭证〔JWT/静态 token/cookie〕直连**被钳制可用**——工具层身份钳制：scope 恒解析为 `personal:<sub>`〔显式越界 → 工具错 invalid_params「身份钳制」；缺省回填本人库〕、mem_capture owner 强制 sub、行级门封跨库 id 直取；超管/无鉴权自由零漂移〔M9-T4 超管专用门退役，R-M76-4〕；M73 远程托管形态：OAuth 流签发的 JWT 进同一套钳制语义——见下 JWT 通道注记；无凭证撞 /mcp 答 401 + `WWW-Authenticate` 挑战头指向 protected-resource 元数据即发现锚；非 `/api` REST 面，不计入 58 route 项——lib.rs `route_service` 挂载） |

**档位天花板 409 形状**——四个天花板写入点共用（`PUT /api/scope-meta/{project:…}` 调档 / `PUT /api/scope-meta/{team:…}` 收紧 / `PUT /api/project-team/{project}` 挂映射 / `DELETE /api/scope-meta/{project:…}` 回落 internal；team 侧 DELETE 免——回落 internal 恒不违例）：

```json
HTTP/1.1 409 Conflict
{
  "error": "ceiling violation: project visibility must not exceed mapped team (spec §4)",
  "violations": [ { "project": "<slug>", "team": "team:<name>" } ]
}
```

不变式：经映射的 project 档位不得比所属 team 更开放（internal > private）；响应体逐项列出违例 `(project, team)` 对；不级联、不静默改写。校验失败答 400 `{"error": ...}`：scope 非 `team:<name>` / `project:<slug>` 两段根（白名单 `^[a-z0-9][a-z0-9_-]{0,31}$`）、`personal:*`（personal 私有语义不入档位面）、`visibility` / `role` 值超出 `private|internal` / `reader|writer|admin`。

**提案两端点（M51）**——`POST /api/memories/{id}/edit-proposal` body `{body?, title?, tags?, confidence?}`（至少一项内容字段）与 `POST /api/memories/{id}/deprecate-proposal` body `{reason}`（必填）创建独立 **pending 提案行**而不动目标：提案行落 pending、`sources` 携 `lt:edit:<目标id>` / `lt:deprecate:<目标id>` 溯源指针，评审期目标行照常检索服务；两端点 200 回提案行 DTO。门 = 目标 scope 的 Writer（get→denied 顺序，同 PATCH）；actor = guard 身份，缺失回落 `x-lingtai-actor` 头。错误映射沿既有 `error_response`：400 请求不合法（patch 全空 / reason 缺失 / 目标已有 open 提案 / 提案嵌套提案）、403 越权、404 目标不存在、422 非法状态（目标非 active / 提案非 pending）。批准与驳回**不加新端点**——既有 `POST /api/memories/{id}/status`（Admin 门不变）与 UI 状态按钮经 core 门面分支自动获得 apply 语义：edit 提案批准 = 单事务改写目标行（先版本链快照）；deprecate 提案批准 = 目标置 conflict；驳回只归档提案行，目标不动。

**反馈信号两端点（M52）**——`POST /api/feedback` body `{memory_id, signal, query?}` 采集检索质量信号：`signal` 二元枚举 `"adopted" | "rejected"`（他值 / 缺键 / 坏 JSON 一律 400）；门 = **目标记忆 scope 的 Reader**（能读即可评——反馈是信号不是内容写，不做 scope 校验会让任意人探测 memory_id 存在性），门序 body 400 → 枚举 400 → 目标不存在 404 → reader 403；成功 200 `{"recorded": true}`；actor = guard 身份回落 `x-lingtai-actor` 头；**非幂等**（信号流天然可重复——重发如实计票）。信号 additive 落 events 行（kind `memory.feedback`、payload `{memory_id, signal, query}`，query 缺省序列化为 null）——`/api/stats` 五键冻结不动。`GET /api/feedback/summary?scope=&since=&until=&limit=` 为下钻面：回 `{total, adopted, rejected, memories: [{memory_id, title?, scope, adopted, rejected, last_signal_at}]}`。两遍法聚合：按 kind 拉取事件（FETCH_CAP=10000 量级护栏——超量级旧信号出窗截断，SQL GROUP BY 二期）→ 内存 `at` 窗过滤（since/until RFC3339 闭区间，`/api/search` 同口径）→ per-memory 计票 → `memories_by_ids` 回查记忆行 → scope **前缀**过滤 + 行级 ScopeView 可见性过滤（不可见/物理缺席记忆的信号从行列表**与三总量**中剔除——防侧信道）→ **净负优先排序**（`rejected − adopted` 差值降序、同差按 `last_signal_at` 降序——最需治理的记忆排前）→ `limit` 截断（缺省 50、上限 500；总量在截断前求和，不随截断收敛）。

**transcripts 列表/检索端点（M53）**——`GET /api/transcripts?owner=&machine=&session_id=&project=&q=&since=&until=&limit=&offset=` 开仓会话底账读面（此前仅按 id / `lt:t:` 指针直取）：十个可选参数——等值过滤×4（owner/machine/session_id/project）+ `q` content 子串 + `since`/`until` 闭区间（RFC3339 必带时区，作用 `at` 列；非法 → 400）+ `limit`/`offset` 分页（`limit` 钳 [1,100] 缺省 20、`offset` 缺省 0；窗口在全部谓词过滤后的行集上取——R-M10-1 同口径）。**owner 硬门**：普通用户（多用户态非超管）服务端强制 `owner=本人`——入参 owner 静默无视（沿 M18「租户不可客户端声明」教义；transcripts 无 team/project 共享语义，比 memories 的 ScopeView 更硬）；超管/无鉴权 owner 入参可用（过滤任意 owner），缺省全量。**空串守卫**：七个字符串参数（owner/machine/session_id/project/q/since/until）任一显式传空/纯空白 → 400（沿 `/api/search` 守卫文案——拼错参数立即暴露而非静默忽略；q 同入守卫）。`q` 匹配 = 子串包含、通配符按字面（`%`/`_`/`\` 经 core `escape_like` 单点转义；sqlite `LIKE` / pg `ILIKE`，ASCII 大小写不敏感天然对齐）。响应为摘要投影行的**裸数组** `{id, owner, machine, project, session_id, agent, at, excerpt, content_len}`——`excerpt` = content 前 200 字符、`content_len` = 字符数（双后端均按字符非字节——中文同口径）；**本面 content 不出库**，全文经零改动的 `GET /api/transcripts/{id}` 下钻。排序 `at DESC, id ASC`（同 `at` 并列确定）。已知边界（如实记）：LIKE 子串无相关性排序（命中按 `at` 倒序）；v1 content 无索引（带 q 的查询全表扫——单机底账量级可接受；FTS 升级递延见 spec §6）。

**transcripts 保留策略（M83）**——原始会话层自动过期（业界对齐：原始层短、提炼层长）。`[transcripts] retention_days` 缺省 **30 且默认启用**（R-M83-1；`0` = 显式关闭）。过期是 tombstone 化：content 置空、`purged_at` 落时刻、行与元数据留驻——`GET /api/transcripts/{id}`（行 id 与 `lt:t:` 指针两路径同）回 **200 + status=purged** 携 `purged_at`、无 content，永不落断链 404；列表面默认滤 tombstone（`?include_purged=true` 治理巡检可见，摘要投影携 `purged_at`）；purged 行退出 dream encode 候选集（`unprocessed_transcripts` 排除）。两档豁免保内容：**active** 记忆 `sources` 经 `lt:t:` 行 id 指针引用该行；行 id 超 owner dream 水位（未提炼）。调度器单轮批 ≤500（最老先清）、首轮前 warn 存量预警、有清理轮落 `transcripts.purged` 事件。MCP `mem_source` 同款占位：purged 指针解析为 `status=purged` 带说明 note（与 `missing` 分层——行在场、内容已清）。

**per-user 导出/抹除端点（M56）**——GDPR / 离职清理面，REST-only（无 MCP 工具；零 schema 迁移）。`GET /api/users/{u}/export?format=jsonl|md`（缺省 jsonl）导出数据主体本人的数据（Art.20 可携带权）：内容 = `personal:<u>` scope 的**全 status** 记忆（pending/conflict/archived 含——数据主体有权拿到全部）+ `owner=u` transcripts 全字段（指针消费面所需的 id/machine/session_id 在列）；他人行与共享 scope 零混入。**jsonl**（`application/x-ndjson`）：首行 `{"kind":"export.meta", username, generated_at, counts}`，随后每行一条——`{"kind":"memory", …}` 全字段 / `{"kind":"transcript", …}` 全字段含 content。**md**（`text/markdown; charset=utf-8`）：单流——头部（用户/时间/两计数）+ 逐记忆 `memory_md` frontmatter 块 + 逐转录 `transcript_md` 块，**不截断**（导出是全量快照；UI 导出的 24k 截断是浏览面口径，单点差异在案）。两形态均回 `Content-Disposition: attachment; filename="lingtai-export-<u>.<ext>"`（`u` 经白名单折叠——无头注入面）。响应是**原文不接 redact**（R-M56-6：本人导本人/超管导出是授权态，脱敏破坏用途）。**权限**：超管放行；普通用户服务端强制 `u == 请求者`（M53 owner 硬门同款语义——他人用户名答 404 且与无行同文案，存在性不泄露）；未认证 401（中间件面）。**用户不存在 404 前置读仅多用户形态生效**（R-M56-12：users 表有行或 LDAP 在场；bootstrap 超管 "default" 是 users 表外的配置身份，恒过自身前置读）：信任态（无鉴权/单 token）按谓词直取——default 部署 = 该名下全库、ghost 用户名 = 空 bundle 200。错误面：`format` 校验走 Query 面 **400** 惯例（非法/显式空串/纯空白值答 400 附用法指路；purge body 面是 422——各随其面先例）。

`POST /api/users/{u}/purge`，body `{"scope":"memories"|"full"}`：空 body / `{}` / 缺键 = 缺省 **memories** 档（`personal:<u>` 子树物理删——记忆 + 版本链 + 向量 + 触碰边 + personal 实体图谱）；**full** 档加 transcripts（owner=u）+ handoffs（from/to 双向归属全清——幸存交接单指向被抹除父单的 `parent_handoff_id` 在 DELETE 前置空，R-M56-10 悬空容忍家族，他人交接单不被 FK 卡死）。**共享资产不删**（R-M56-5：`project:*`/`team:*` 记忆与图谱保持——即使源自该用户，晋升后是团队资产）；幸存行里的个人痕迹匿名化为 `human:purged:<sha256(username)[..8]>`（同人同标识、不可逆、可区分）：events 审计流**恒不删、只匿名化**（actor + 白名单 `user.*` 族 payload 的 username 键——GDPR Art.30 处理记录是义务，删审计反而违约；其余 kind 的 payload 不动，memory id 本就不可关联），幸存共享 scope 版本链的 actor 同款匿名化。事务末落 `user.purged` **tombstone** 事件（actor = 操作超管；payload = scope + 十键 counts + `username_purged`——「抹除发生过」的自证）。**幂等**：对空集重跑 = 全计数 0 + 再落一条 tombstone。**权限 = 仅超管**（不可逆高危 + 离职场景本人常失联——无自毁路径；普通用户携坏 body 也 403——门序 403/404 先于 body 面；无鉴权放行 = 信任态，users 管理族同口径）。错误面：`scope` 键在场但值非串、未知串、坏 JSON、**整 body 非对象**（数组/数字/字符串/整 body `null`）→ **422**（破坏性端点不静默重释 body）；用户不存在 404 前置读同 export 的 R-M56-12 规则。响应 200 + 十键 counts（与 tombstone payload 同源数值）。tantivy 索引在 DB 提交后清理（按 id 删；pg_search 的 BM25 行内联表行随 DELETE 自动失效——无须动作）；索引清理失败仅 warn 不回滚（DB 已提交是事实源，索引是可重建缓存——runbook 与补偿见 [docs/deployment.md](deployment.md) §6）。purge 与删号正交（R-M56-8：不动 users/user_tokens 行——「重置」语义；离职终态 = purge + 既有 `DELETE /api/users/{u}`）。分层抹除语义与指针悬空边界记档在 [docs/architecture.md](architecture.md) §5/§12。

**as-of 读端点（M57）**——`GET /api/memories/{id}?at=<RFC3339 必须带时区>` 回**T 时刻的行形态**（既有 GET 上的 additive 参数——非新路由，43 route 计数不动；REST-only）：按 version_no 升序扫版本链，**直取第一条 `at > T` 的快照**（快照 N = 第 N 次变更前状态——不重放；`T < at(v1)` → v1 初态；全部快照 `at <= T` 或空链 → 当前行；回滚过的行跨回滚正确——回滚本身也是变更、前置态已入链）。响应 = MemoryDto 之上 handler 层 additive 组装双键：`as_of`（回显归一 UTC 串 T）与 `as_of_version`（命中快照的 version_no；**当前行 → JSON null**）；无 `at` 时两键不出现、行为与现状 GET 逐字节一致（未知查询参忽略——零漂移；MCP 面恒不出现该两键）。as-of 是 **quiet 读**——不触 `last_accessed_at`（与 versions 面共用的历史读惯例；缺省 GET 仍喂 recency）。门 = **命中形态 scope** 的 Reader（快照 scope 可与当前行相异——门判所回数据）。校验：`at` 空串/纯空白 → 400（R-FU-2 严格式）；非 RFC3339 或缺时区 → 400（沿 since/until 文案）；未知 id → 404。已知边界（如实记）：① **confidence 的 decay 软级盲区**——decay 的 `confidence × 0.9` 直写不进版本链（R-M7-1 既有裁定），as-of 重建的 confidence = 上次入链变更时的值（审计补偿在 `dream.decay` events）；② **last_accessed_at 排除出 as-of 语义**——不入链，快照里的值是偶然值、如实返回；③ **时钟回拨可致链上 `at` 与 version_no 不同序**（库内无守卫；as-of 以 `at` 为权威序）；且本能力是 system-time 单轴——答「T 时刻这条记忆长什么样」，不答 business-time「T 时刻哪些事实为真」（Graphiti 语义对齐段见 docs/architecture.zh-CN.md §3.3）。

**JWT 通道 / OAuth AS 端点组（M73）**——`[auth.oauth]` 在场（且 `[server] auth_token` 在场——鉴权关闭 + 该段在场启动报错：授权流以登录态为前提）时挂载上述五条 OAuth AS 路由并激活**第五凭证通道**：`Authorization: Bearer <JWT>` 与既有通道同入 AuthContext——REST 完整 ACL 语义不变（is_super 来自 JWT `super` claim，签发时跟随授权者身份）；/mcp 面 M76 起门语义更张（**M9-T4 门退役**，R-M76-4）：MemIdentity 经 rmcp extensions 贯穿到工具 + scope/owner/行级三级钳制护持——普通用户 JWT 直连**被钳制可用**（scope 恒 `personal:<sub>`、显式越界工具错 invalid_params、capture owner 强制、行级门封跨库直取），超管 JWT 直连自由（M73「消除 MCP 客户端长期 token 分发面」的收益保持）。无凭证撞 /mcp 答 401 + `WWW-Authenticate: Bearer resource_metadata="/.well-known/oauth-protected-resource", error="invalid_token"`（MCP client 发现锚；oauth 缺席 = 既有纯 401 零漂移）。递延（R-M73-8）：refresh token（60min 到期后重新授权）、外部授权服务器、scope 细粒度（其中「MCP 工具层身份贯穿」一项已由 M76 落地，见 §3）。

## 2. 交接单通道与 transcripts 窄放行

交接单是**独立通道**（新表 + 新端点 + 单播语义），与记忆体系（promote/审核/检索/ACL）完全解耦，唯一交点是建单时读 from 的记忆/会话。核心设计约束：

- **自包含 bundle**：docs 与 memory_snapshots 均为**定稿快照**内联提交（服务端禁代取——代取会绕过 from 的行级可见性）；建单后不可编辑（无 PATCH），改内容 = cancel 重开；forward 靠快照复制传递，原文指针不随链传递。
- **放行不变式 `owner == from_user`**：交接通道只能搬运 from 自己的 transcripts——无此不变式则交接单是越权泄露管道。`GET /api/transcripts/{id}` 行级守卫扩展（两径同款）：

```sql
-- 既有：row.owner = :me
-- 新增放行（OR 叠加）：
EXISTS (SELECT 1 FROM handoffs h
        WHERE h.status IN ('pending','accepted')
          AND h.to_user = :me
          AND h.from_user = :row_owner            -- 不变式
          AND json_contains(h.session_refs, :machine, :session_id))
```

- `lt:t:` 指针的 `?owner=` 参数随之放宽为 `owner != 请求者` 当且仅当上述放行成立；放行不成立的既有语义逐字节不变。多张活跃单引用同会话：EXISTS 天然 OR；done/cancel 即刻收权。session_refs 存 `(machine, session_id)` 键而非行 id——**免疫 Rewrite**（同会话重捕获换行 id 后按键回查仍命中）。
- **状态机**：`pending ──accept(to)──> accepted ──done(to|from|超管)──> done`；decline（仅 to，保持 pending 归 from 处置）/ redirect（pending 改 to_user 单据不换 id；accepted 仅超管）/ cancel（from/超管任意态）；forward = 建新单 + parent_handoff_id 指回原单。
- **场景覆盖**：跨用户接力（单播授权 + 收权完整）；同人跨机器 / 同机跨 agent（无跨人授权，owner==me 恒放行——功能收敛为**起点快照 + 定向注入**，machine/agent 是注入路由键）；跨库/跨服务器不适用（库内实体）。
- **影子库防线**：handoffs 无版本链、无检索面、不进 dream/检索/export——防演化成第二记忆库。v1 REST-only（无 MCP 工具、无 UI 页——留后手）。

## 3. MCP 工具（8 个，wire 冻结——additive 键为明示授权扩展面，破例记档见 docs/frozen-contracts.md）

`mem_search(query, type?, scope?)`（scope 支持尾星前缀值语法；无时间参数；**返回包络 `{hits, graph_hits?}`**——`hits` 条目形状与排序不变，`graph_hits` 为实体图谱独立上下文块：命中实体的 1-2 跳关系子图线性化文本，每条 `src_name → predicate → dst_name` + `source_memory_id` 下钻锚 + `src_status` 溯源记忆当前状态；disabled / scope 无锚 / 实体无匹配时键缺席）、`mem_get(id)`（additive `sources_readable` 键——存在可下钻指针（`lt:t:` 或记忆指针族 `lt:e:`/`lt:promote:`/`lt:generalize:`/`lt:edit:`/`lt:deprecate:` 任一）→ true）、`mem_add`（恒 pending）、`mem_capture(kind, payload?)`（会话流水归档，经 core 门面单点）、`mem_source(id)`（聚合回溯：`lt:t:` 指针 T0 原文 + 记忆指针族五前缀按 id 回表——status ∈ exact/changed（+note）/missing；未命中 → null）、`mem_edit(id, body?/title?/tags?/confidence?)`（过门禁编辑提案——至少一项内容字段，未传字段继承目标现值；返回创建的提案行 status=pending、`sources` 携 `lt:edit:<目标id>`；人批经 status 面前目标行不动）、`mem_deprecate(id, reason)`（过门禁弃用提案——reason 必填，即评审人读到的提案文本；批准后目标置 conflict，退出检索但可溯源；提案行经 `lt:deprecate:<目标id>` 回链目标）、`mem_feedback(memory_id, signal, query?)`（检索反馈信号，M52——agent 高频反馈源：在任务现场随手上报命中是否有用，`signal` 二元 `"adopted"`（用到/采信）/ `"rejected"`（无用/有误），`query` 尽量带原查询（供检索质量分析）；与 `POST /api/feedback` 同 additive 路径落 `memory.feedback` 事件行，direct 面 personal 目标带 owner 自查门；返回 `"ok"`，mem_capture 同款极简回执）。

stdio（DirectBackend 进程内直调 core）与 http（RestBackend→REST，被 REST 全部治理语义覆盖）双传输同工具面；指针解析原语单点在 core `tpointer`。**工具层身份钳制（M76）**：非超管身份（serve /mcp 直连会话）下 scope/owner 服务端钳制——mem_search/mem_add 经 `resolve_scope` 单点（缺省回填 `personal:<sub>`、显式越界工具错 invalid_params「身份钳制」不静默改写；`personal:<sub>*` 尾星是查询面语法，存储面拒字面星）、mem_capture owner 强制会话 sub（覆盖配置 owner；payload 外来 owner 字段仍被天然忽略）、mem_get/mem_source/mem_edit/mem_deprecate/mem_feedback 行级门（目标/持有行非本人库 → 同款 invalid_params）；team/project 共享 scope 对非超管一并拒——共享库读写走 REST 面（M48 reader/writer 门），MCP 面 team ACL 递延（R-M76-7）；**工具 wire（名称/参数形状）零改动**。local 网关形态工具层无身份（IdentityPart 缺席 = 自由），治理由 REST ACL 承担——现状不变。实体图谱查询侧起步用关键词/规范化名子串匹配（LLM 抽查询实体递延）；**不做**图路加权重排、结果集注入、兜底触发——graph_hits 是独立上下文块，怎么用由消费方决定（避开检索图路〔已废止〕当年的死因：图信号与向量信号同排序冗余竞争）。 注（M78）：`mem_edit`/`mem_deprecate`/`mem_feedback` 身后的 M51 配置 owner 自查门身份感知——非超管按会话身份判（本人库提案/反馈可用，`[dream] default_user` 缺省（"default"）未与账号对齐不再阻断）；超管/无身份仍按配置 owner（现状）。

`sources` 携带的溯源指针族（六前缀；解析原语在 core `tpointer`）：

| 指针 | 指向 | 产侧 |
|---|---|---|
| `lt:t:<machine>:<session_id>:<hash16>` | transcript 原文行（T0；内容寻址） | capture 上传 |
| `lt:e:<id>` | 升格簇的 episodic 原件 | dream upgrade |
| `lt:file:<相对路径>` | watch 同步的源文件 | watch push |
| `lt:profile:<user>` | 画像件的聚合输入库 | dream profile |
| `lt:promote:<原id>` / `lt:generalize:<原id>` | 晋升/泛化的原件 | dream promote |
| `lt:edit:<id>` / `lt:deprecate:<id>` | edit / deprecate 提案的目标原件 | agent 提案（M51，经 mem_edit / mem_deprecate） |

`mem_source` / `GET /api/transcripts/{id}` 消费 `lt:t:`；记忆指针族按 id 回表仅认 `lt:e:` / `lt:promote:` / `lt:generalize:` / `lt:edit:` / `lt:deprecate:` 五前缀（archived 放行、不递归）——`lt:file:` / `lt:profile:` 只作 sources 数据面，不经指针解析回表。

**mem_search 包络破例注记**：MCP wire 稳定铁则（工具签名/参数形状不变）下，`mem_search` 返回包络是已记档的授权破例（见 [docs/frozen-contracts.md](frozen-contracts.md)）——工具名/参数名/hits 条目形状不动，数组顶层无法 additive 挂键，旧索引式消费者按 `.hits` 适配。

## 4. Web UI（零 JS，html_escape 全覆盖，29 路由）

`/`（home）、`/review`（审核队列——含 promote 低置信 pending 提议 + 「自动批准（dream）」观测段）、`/stats`、`/acl`、`/users`（账号管理，token 一次性显示；每行带设/撤超管表单；per-user 令牌子页 `/users/{username}/tokens`——label/created_at/到期（`—` = 永久，M54）列表 + 行级吊销 + 重置换发（重置发的恒永久 token），超管门）、`/project-team`（项目归属管理，303 PRG）、`/teams`（团队管理——成员名册 + 档位表单 + 天花板 409 明细展示，303 PRG）、`/memories/{id}`（详情）、`/graph`（SVG 邻域页：种子居中两环辐射、边深浅映射 weight、节点点击换种子——种子本体 reader 门）+ `/ui/export` 与 `/ui/export/download`（超管门，逐条口径与 CLI 同源）+ 17 个 POST（edit/status/rollback/acl-set/acl-delete/users-create/users-reset-token/users-set-admin/users-token-revoke/users-disable/users-enable/users-delete/project-team-set/project-team-delete/teams-set/teams-delete/teams-meta）+ `/login`（仅鉴权开启时入路由，不计入 ui::router 的 29 项：配置了 `[auth.ldap]` 时渲染用户名+密码表单、走与 REST 同一 login 管道——成功 Set-Cookie + 302 `/`，失败重渲染带错误消息不回填密码；未配置时逐字节保持提示页，POST 按呈递分岔——无凭证落既有 401（中间件非 GET 臂）、带有效凭证穿到 handler 404（能力不暴露）；无鉴权态 `/login` 整个不挂载；既有 `?token=` 换 cookie 流不变）。管理入口顶部导航仅超管可见（无鉴权信任态同屏）。

## 5. CLI（19 顶层子命令 + config 3 子命令）

二进制 `lingtai`（`crates/lingtai-cli`）。全局选项：`-l/--log-level <error|warn|info|debug|trace>`（缺省 warn——日志走 stderr，stdout 是数据通道）与 `--config <PATH>`（客户端配置路径覆盖；serve/local 另带同名 `--config` 且语义不同——serve 是服务端 TOML、local 是网关客户端配置，以子命令为准）。

| 子命令 | 职责 / 关键旗标 |
|---|---|
| `serve` | 启动 REST / MCP(http) / Web UI 服务端（`--config` 为服务端 TOML；缺省 bind `0.0.0.0:8420`、`./data`） |
| `local` | 每台机器的 stdio MCP 网关 + `/mcp` http 反代（缺省 `127.0.0.1:8421`），统一转发 serve |
| `save <TEXT>` | 写入记忆（恒 pending 待审；`--type` / `--title` / `--scope` / `--tags`；成功时末行打印 ULID） |
| `search <QUERY>` | 检索（`--type` / `--scope` / `--limit` 缺省 20 / `--csv` / `--json`；默认表格输出含 id 列） |
| `get <ID>` | 按 ULID 读单条记忆，打印 JSON；未命中退出码 1 |
| `index` | 打印 scope 索引视图（MEMORY.md 列表文本；`--scope` 缺省 `personal:default`、`--max-lines` 缺省 200） |
| `export` | Markdown 逃生舱：直连数据目录导出、不走 REST（sqlite 专属——PG 逃生舱 = pg_dump；`--with-transcripts` 追加 T0 原文；`--owner <u>`（M56）过滤为该用户的 `personal:<u>` 全 status 记忆 + owner=u transcripts——与 REST 导出端点同款投影 DAO，`GET /api/users/{u}/export` 的本地直读对齐面） |
| `gen` | 生成物：`--target agents-md \| claude-md \| cursor-rules \| skill-md \| finetune-data` 必填（语义见 [docs/architecture.md](architecture.md) 生成物节）；`--out` 覆盖各 target 缺省输出路径（agents-md `./AGENTS.md` / claude-md `./CLAUDE.md` / cursor-rules `./.cursor/rules/` / skill-md `./.claude/skills` / finetune-data `./finetune-data.jsonl`）；claude-md（M88 D1 回注）渲染与 agents-md 逐字节同构、仅缺省文件名不同——但文件级为 **marker 段合并**语义（gen 只收敛 `<!-- lingtai:memories -->` 段、段外用户手写内容原样保留，install 记忆规范段同款算法）；`--project` / `--machine` / `--agent` 注入路由；**finetune-data**（M77 GAP-9 终章）：active 记忆 → LLM 生成查询（`--per-memory` 缺省 2）+ 检索取 hard negatives（`--negatives` 缺省 7，`--limit` 限记忆数），FlagEmbedding JSONL；LLM 配置经 `LINGTAI_FINETUNE_CHAT_TOML`（[llm.chat] 段）——训练与验收回环见 [docs/recipes/finetune-bge-m3.md](recipes/finetune-bge-m3.md) |
| `config` | 客户端配置管理：`init` 建骨架 / `show` 查看 / `set <KEY> <VALUE>`（auth_token 展示尾 4 位脱敏） |
| `doctor` | 连通性自检：REST /api/index + MCP /mcp initialize 握手，任一失败退出码 1 |
| `embed` | 向量回填（REST 调 `POST /api/admin/embed-backfill`，服务端持有 embedder；幂等；`--batch` 缺省 32） |
| `ingest <AGENT>` | Agent session 历史导入（`--path` / `--since` / `--limit` / `--dry-run`；幂等可重放，走 `POST /api/capture`；支持矩阵见 [docs/integrations.md](integrations.md) §3）。M59 由 `import` 改名而来——既有脚本/hooks 须跟改（`lingtai import <agent>` 现在落在新他牌记忆导入命令上且拒绝位置参数） |
| `import` | 他牌记忆/rules 导入（M59，`gen` 的反向通道）：五格式 + `auto` 逐文件嗅探；经 `POST /api/memories/upsert-by-source` 直 active 入库，source 键 `import:<fmt>:<rel>#<n>`——六 flag 与 source 键纪律见下 import 段；格式明细与双向闭环见 [docs/integrations.md](integrations.md) §5 |
| `pull` | 共享记忆 OKF 文件树拉取——离线检索兜底（快照视图语义；`--out` 缺省 `[client] shared_cache_dir` → `~/.lingtai/shared-cache`） |
| `watch` | auto memory 目录跨机双向同步（`--dir` / `--debounce-ms` 缺省 2000 / `--pull-secs` 缺省 30；启动先 pull 后 push） |
| `eval` | 检索质量评测（自起临时 serve 不碰真实库；recall@k / MRR；公共基准官方 JSON 直读 `--dataset-file` + `--dataset-format auto\|lingtai\|locomo\|longmemeval` 缺省 auto 探测——获取指引/judge 口径声明/天花板披露见 [docs/testing.md](testing.md) §1.1；全套旗标亦见该文档） |
| `login` | LDAP 凭证换发（M50）：交互读用户名（可见）+ 密码（隐藏读，或 `LINGTAI_PASSWORD` env 走 CI——绝不进 argv）→ `POST /api/auth/login` → 换发 token 落盘 `[client] auth_token`（复用 `config set` 写入路径；配置文件不存在时骨架起步——首登机器无须先 `config init`）；`--label` 缺省 `hostname -s`；`--ttl-secs <N>`（M54）透传 additive body 键 `expires_in_secs`——不可信机器/CI 用短寿命 token，服务端钳 60..31_536_000，缺省不传 = 永久；stdout 确认行只打 username/label/token 尾 4 位（绝不打完整 token）；任一失败（401/403/404/503/网络错）退出码 1、既有 token 不动 |
| `install <TARGET>` | 一键接入客户端（`claude-code`：MCP 注册 `~/.claude.json` + hooks 三脚本 `~/.lingtai/hooks/` + hooks 配置 `~/.claude/settings.json` + 记忆规范 `~/.claude/CLAUDE.md` marker 段；`codex`：`~/.codex/config.toml` 的 `[mcp_servers.lingtai]`；`cursor`：`~/.cursor/mcp.json` 的 `mcpServers.lingtai`；`gemini-cli`：`~/.gemini/settings.json` 的 `mcpServers.lingtai`；`opencode`：`~/.config/opencode/opencode.json` 的 `mcp.servers.lingtai`，M63）——stdio `lingtai local`、写入二进制绝对路径，凭证收敛 `~/.lingtai/config.toml`；不读客户端配置（纯接线动作）；幂等；落点清单见 [docs/integrations.md](integrations.md) §4.6 |
| `uninstall <TARGET>` | 对称卸载——只移除 `install` 写入的内容（不动用户其他配置；无已安装内容即幂等无操作） |

`--type` 取值五件：`episodic | semantic | procedural | feedback | user`。`config` 三个子命令见上表行。客户端配置 `~/.lingtai/config.toml`（`[client]` 七键：server_url/gateway_bind/auth_token/memory_dir/shared_cache_dir/watch_scope/default_user——键表见 [docs/configuration.md](configuration.md)）。

`gen --target skill-md`（M55）把 **active procedural 记忆**编译为 agentskills.io 兼容的 skill 目录树——每条记忆一目录 `<out>/lingtai-<id>/SKILL.md`（semantic 不入 skill 面：它是「是什么」不是「怎么做」）。SKILL.md frontmatter 恰规范必填两键——`name` = `lingtai-<id>`（小写 ULID 天然满足 `[a-z0-9-]` 合法域）、`description` = 标题行（title 在场取 title，缺席取 body 首行，空白归一）截 300 字符，过 YAML 引号转义防解析破坏与提示注入；正文沿 gen 条目惯例追加溯源尾注。缺省 `--out` = `./.claude/skills`（项目级 Claude Code skills 目录；用户级分发 `--out ~/.claude/skills`）；`--scope` 省略跨全部 scope。**先清后建**：写前清理 `lingtai-` 前缀旧目录（孤儿回收——非 lingtai 目录与 `lingtai-*.md` 文件不动），产物恒为当前 active 集快照，重跑 gen 即同步记忆变更/删除；0 条时 ghost 照清、零新建（沿 cursor-rules 空集惯例）。已知边界：`--scope` 省略含 personal 记忆落盘项目目录（`.claude/skills` 进 git 即暴露——用户 `--scope` 自限）；拉取上限 LIST_LIMIT=200（命中出 stderr 截断警告）；快照非订阅（记忆更新需重跑 gen）；gen 直投不脱敏（与既有两 target 同口径）。Claude Code 接入用例见 [docs/integrations.md](integrations.md) §4.2。

`lingtai import`（M59）导入他牌记忆/rules 文件——Cursor `.mdc` 规则、Windsurf 规则、`.clinerules`、`CLAUDE.md` 式自由 markdown，以及灵台自家 `memory_md`/OKF 条目与 gen `AGENTS.md` 产物（往返）。六 flag：`--format auto|mirror|cursor-rules|windsurf|clinerules|agents-md`（缺省 `auto`——逐文件嗅探，混合目录合法）、`--path`（缺省 `.`；目录递归收集 `.md`/`.mdc`，文件则单文件）、`--scope` / `--type`（批级覆盖，连各格式解析值一并覆盖；type 缺省 `semantic`）、`--dry-run`（只解析 + 报告，零网络）、`--limit N`（至多导入条数，防误指大目录）。逐条经 `POST /api/memories/upsert-by-source` **直 active** 入库（watch 同族机器 source 语义，confidence 0.6），source 键 `import:<fmt>:<rel>#<n>`——每条唯一（`#<n>` 为文件内拆条序号，整文件条 `#0`；`rel` 相对 `--path` 根、分隔符统一 `/`，幂等以「同根重跑」为前提）：body 全同的重跑逐条计 `unchanged`、零请求发出。title/body/tags 过十条凭据 Redactor（他牌文件可能夹带 secret）。元数据注意：body 未变时 upsert 即 no-op——只改已导入条目的 title/tags/scope/type 须先下线旧条目（source 前缀批量下线）再重导。五格式明细、`##` 拆条语义与 gen/pull 双向闭环见 [docs/integrations.md](integrations.md) §5。
