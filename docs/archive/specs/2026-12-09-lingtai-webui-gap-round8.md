# 灵台第八轮 backlog：Web UI 管理观测面与闭环端点缺口（2026-12-09）

**性质**：2026-12-09 会话「Web 端功能齐全度对照（管理员/用户双视角）」产出——round1/2（能力面）与 round7（呈现面）收口后的**增量轮**。对标对象：Langfuse（自托管管理台范式：settings/audit log/usage）/ Supabase（backups 页与角色裁剪导航）/ Mem0·OpenMemory·Basic Memory（Add memory 表单与反馈打分）/ Grafana（admin settings 白名单脱敏）。扫描面：`crates/lingtai-server/static/` 16 页 + 3 Rust 保留页逐面盘点（探索报告 2026-12-09）+ docs/api.md 70 路由契约逐项核实。

---

## 〇、收口铁则与执行规约（先读这段）

1. **收口铁则（用户 2026-12-09 要求）**：§二 清单 **R8-A … R8-F 全部落地并通过验收**，本轮任务才可结束——沿 round7 先例，**不允许「挑重点落地、其余记档」的半收口**。每项验收口径见各表，全局 DoD 见 §四。
2. **不确定点处理规约（沿 round7 §〇 规约 2）**：执行中遇到本文件未预答的不确定点，**一律先参照业界成熟方案**（各表「业界参照与默认裁决」列已给出逐项默认裁决），取业界默认做法落地；确无业界共识面的，才回用户裁定。对业界默认的任何偏离，须在收口回标时记档偏离理由。
3. **仓库红线不动**：前端零依赖零编译哲学保留；AntD 风手写组件层保留；serve 唯一写入点、双后端等价铁则、locales 键集守卫、store 契约无缺省实现等既有约束随动；MCP wire 冻结不触碰（本轮全部 REST/UI 面）。

## 一、防误报复核（不立项面）

| 候选 | 处置 |
|---|---|
| per-user 用量 metering 基建（读流量计数器/auth_mw per-user 维度） | **记档观察不立项**。events 底账有意不载读流量（M98 §2 高频写放大）；auth_mw 加 user 维度是指标 cardinality 新面，超出本轮「呈现面补缺」定位。R8-F 只做 stats 已有 additive 段的呈现补齐 |
| 到期消费 UI（/api/due + ack 人类页面） | **记档观察**。due 体系主消费面 = hooks 会话启动注入（M60/M85 设计意图），人类 UI 消费属增强项，业界无强共识形态 |
| /api/index（MEMORY.md 视图）/ /api/l0 页面化 | **记档观察**。API-only 面（MCP/CLI 消费为主），无业界标配页面形态 |
| 提案提交 UI（edit-proposal/deprecate-proposal） | **防误报**。M51 设计即 agent-only 门禁提案流（人类走编辑模态 = 既有编辑面），不做 |
| 邀请邮件流 / SCIM / OIDC | 已裁定面（M50 递延 + LDAP JIT 现状），不翻案 |
| SSE 实时 / 移动端 / SPA 重写 | round7 §一 已裁定，不重复立项 |

## 二、待办清单（全部必做）

### R8-A：记忆新建表单——写入闭环端点补缺

| 维度 | 内容 |
|---|---|
| 现状 | `memories.js` 无新建入口（工具栏只有筛选）；`governance.rs` 头注释明确「UI 无新建表单（只有编辑/裁决/回滚）」；空态 CTA 给的是 curl 命令。人类不经 agent 会话直接沉淀一条记忆只能 curl |
| 业界参照与默认裁决 | Mem0/OpenMemory/Basic Memory 的「Add memory」表单是标配。默认：memories 页工具栏「新建记忆」按钮 + modalForm 模态（复用 common.js 声明式表单）：`body` 必填 textarea，`title`/`type`（五值枚举下拉，执行时核字面量集）/`scope`（M113 scope-facets 下拉同源）/`tags`（逗号分隔）/`confidence`（0–1 数字）/`expires_at`/`trigger_at`（datetime-local 可选）→ `POST /api/memories`；成功 toast「已提交待审」（badge 30s 内自现，R7-C 面既有）+ 清表单留在模态（连续录入）；空态 CTA 改为「新建记忆」按钮 + curl 示例降为次要文案 |
| 数据面 | 已核实（api.md §1.1）：`POST /api/memories` body `{type?, title?, body, scope?, tags?, confidence?, expires_at?, trigger_at?}` → 201 + DTO，**writer+ 门**（Reader-only 提交 403 走既有横幅形态）；恒落 pending（auto_approve_min_confidence 命中则同调用自批——UI 不特殊处理，toast 文案中性「已提交」）；extract_on_add 分裂键零 UI（201 DTO additive extracted_ids 仅 toast 提示条数）。**零后端改动** |
| 验收 | memories 页任一可见 scope 下不经 CLI/curl 完成一次「新建 → 待审 → 审核页可见」全链；必填校验（空 body 不发请求）；403 横幅形态与既有一致 |
| **落地（b37/M114，2026-12-09）** | ✅ 纯前端零后端兑现——memories.js `openCompose`（modalForm 九字段：body 必填 textarea / type 五值下拉 / scope 走 M113 facets 单源失败退化手输 / tags 逗号切分 / confidence parseFloat 门 / expires_at·trigger_at 走 **common.js `html_type` additive 透传 datetime-local** → toISOString 归一 UTC）+ 页头 actions 槽按钮（handoffs 同款惯例）+ 空态 CTA 按钮化 curl 降次要 + 201 DTO `extracted_ids` toast 分叉；i18n 17 键双语 + 双向键集守卫随动 + static_ui m114_compose 冒烟。**偏离记档**：modalForm 原生无 datetime 控件形态，公共层 additive 一参（html_type 缺省不变，既有 11 处调用点逐字节零漂移——审查者核；提交信息中「九处」系终审勘误前计数，以本行 11 处为准）记档沿规约。行为证据：临时 serve 实例 curl 全链（201 pending + tags/confidence 回读 + expires_at/trigger_at 归一 UTC 落库） |

### R8-B：检索反馈打分——质量闭环呈现端补缺

| 维度 | 内容 |
|---|---|
| 现状 | `POST /api/feedback`（M52）路由在、前端零消费（`feedback.rs` 无页面消费）；search 页不能点「有用/无用」——stats 已呈现 by_feedback 消费计数但输入端无 UI，闭环断在呈现端 |
| 业界参照与默认裁决 | Mem0 feedback / Langfuse annotation 是标配。默认：search.js 命中行尾「有用/无用」两图标按钮 → `POST /api/feedback`；query = 当前搜索词、rank = hit 在响应中的 1-based 序、source = `manual`（脱敏溯源键既有语义）；点击后该行双按钮置灰防重复（会话内单票，业界默认）；失败 toast 不阻断结果浏览 |
| 数据面 | 已核实（api.md §1.3）：body `{memory_id, signal, query?, rank?, source?}`，gate = **reader on target memory scope**（signal 不是内容写，无 scope 检查会变 id 探针——后端已有）；signal 枚举字面量执行时核（adopted/rejected）。**零后端改动** |
| 验收 | 检索任一命中可完成一次打分（events 落 `memory.feedback`）；badge/stats 的 feedback 段读数联动可抽查；query/rank 落库值与当次检索一致 |
| **落地（b37/M114，2026-12-09）** | ✅ 纯前端零后端兑现——search.js 行内 👍/👎 按钮组（`data-fb` 双字面量 + aria-label/title 双语；`stopPropagation` 短路行导航）+ `postFeedback`（rank = **offset+页内序+1 全结果集位次** / query 空 q 省键 / source=manual / 行内单票成功后双按钮置灰 + ✓ 标记 / 失败 toast 不阻断浏览）；i18n 4 键双语 + 双向键集守卫随动 + static_ui m114_feedback 冒烟。**记档（Minor 挂账）**：双按钮在 POST 成功后才禁用——在途窗口快速双击会双发信号（本地 HTTP 窗口极小；修法 = 点击时同步禁用失败再启，随终审 triage）。行为证据：临时 serve 实例 curl（`{"recorded":true}` + sqlite events payload `{"memory_id","query","rank":1,"signal":"adopted","source":"manual"}` 精确形态） |

### R8-C：审计事件浏览页——治理定位的呈现面补缺

| 维度 | 内容 |
|---|---|
| 现状 | 全站审计呈现只有 stats 页 events_tail 尾部（无过滤无分页）；`GET /api/events` 是**六 kind 白名单游标增量流**（id-key payload 投影，webhook/MCP 订阅数据源——api.md 已核实），**不是审计浏览面**；dream.*/conflicts.*/memory.feedback/webhook.*/user.*/entities.* 审计事件全量在 events 表但无读取路径 |
| 业界参照与默认裁决 | Langfuse audit log = 管理员专用 + kind/actor/时间过滤 + 分页；GitHub audit log 同形态。默认：① 新超管门 `GET /api/audit?kind=&actor=&since=&until=&limit=&offset=`——全 kind 审计浏览（含 id-key 投影之外的完整 payload：审计是治理面，actor/payload 原文对超管可见，Langfuse 同态）；kind 白名单枚举校验非法 400（沿 parse_order 白名单铁则）；② 新页 `/app/audit` 入 Administration 组——kind/actor 下拉（从返回行集 facet 或全 kind 常量单源）+ 时间范围 + 分页 + 相对时间 + payload 行展开 JSON 美化 |
| 数据面 | 新 store 契约方法 `list_events_filtered`（kind 多值/actor/since/until/offset 窗）——**无缺省实现**，query_ir 谓词单源，双方言等价测试随动（沿 M108/M113 先例）；超管门（管理面 `management_denied` 形态，审计是治理呈现面非数据面）；X-Total-Count 响应头沿 M113 形态（COUNT 同栈 join） |
| 验收 | 超管在 /app/audit 可过滤出某 kind/actor 的事件流并翻页；非超管 403；与 stats events_tail / audit 页抽查同一事件三方读数一致；非法 kind 400 |
| **落地（b38/M115，2026-12-09）** | ✅ store 契约 `list_events_filtered`（无缺省实现；query_ir `EventQuery`+`build_events_where` 谓词单源；行查询与 COUNT 同 WHERE 栈单方法返回 `(Vec<Event>, u64)`——沿 M113 双方法是裸数组冻结面所迫，本端点无此约束故单方法；mock 桥三处纯转发）+ sqlite/pg 双实现（at TEXT 字典序=时间序 / TIMESTAMPTZ DateTime 绑定）+ 六臂等价测试双后端真跑；serve 新超管门 `GET /api/audit`（guard `audit_management_denied` + **AUDIT_KINDS 57 项白名单** serve 组合根聚合跨域事件常量，复核 grep 抓 3 遗漏域补齐；非法 kind/RFC3339 → CoreError::Invalid 400）+ 包络 `{events,total,kinds}`（kinds facet = 前端下拉全 kind 常量单源——对账本「X-Total-Count 沿 M113」的记档偏离：新端点无裸数组冻结面且 kinds 必须进包络，total 随包络返回）；**kind 多值 = 逗号分段**（复用 split_multi_param——plan 原裁决「重复键聚合」在 serde_urlencoded 下无可用路径，单值必 400，实现者实测复现后纠正，审查者三证据支持）；前端 /app/audit 页（kind 下拉包络单源 + actor datalist 行集聚合 + since/until datetime-local + payload 行内 lt-pre JSON 展开 + total 分页解耦）+ MENU Administration 组入导航（命令面板自动收录）+ i18n 14 键双语 + ui.rs shell_title_key + ui.yml + static_ui m115 冒烟；docs 双语四处（计数 71 / §1.8 表行含半开区间显式声明 / bullets / §1.7 指针）。行为证据：临时 serve curl 十臂（total=5 过滤/白名单 400/半开未来窗 0 行/403/逗号多值并集/分页 total 解耦/payload 含非投影 scope 键）。**Minor 挂账（终审判定记档随行）**：① events payload 解码不对称（sqlite fail-open vs pg fail-closed——沿 list_events_since 族既有不对称，后续批次整族统一，单点修会造第三种口径）② tie-break `id ASC` 无同 at 双行测试臂（排序子句两后端逐字同栈无方言差异面，低风险）③ actor×kind×range 组合谓词零测试臂（子句 AND 组合路径未锁定，后续测试补强批）。 |

### R8-D：dream runs 观测——离线管道 run 历史呈现

| 维度 | 内容 |
|---|---|
| 现状 | `GET /api/dream/runs?limit=` + `/{id}`（M86-A4）REST 现成、前端零消费；stats 页 dream 卡只有五管道最新摘要——run 历史/失败轨迹不可见 |
| 业界参照与默认裁决 | Langfuse ingestion runs / Mem0 dream 后台。默认：stats 页 dream 卡扩「近期 runs」段——最近 10 条（run_id 短码/开始时间/事件数/错误 kind 计数）+ 行点行内展开 detail 摘要（kind 分布表 + error 事件原文，**不渲染全部 512 条**——折叠呈现）；零后端 |
| 数据面 | 已核实（api.md）：`/api/dream/runs?limit=` 默认 20 clamp 1..100；`/{id}` 单 run 全明细 ≤512 events。authenticated 门（非 admin）——与 stats 同门，UI 挂 stats 页零新门 |
| 验收 | stats 页可见近期 run 列表；任一 run 可展开看到 kind 分布与错误事件；absent 键/空 runs 整段隐去（降级铁则） |
| **落地（b39/M116，2026-12-09）** | ✅ 零后端兑现——stats.js dream 卡扩「近期 runs」段（`GET /api/dream/runs?limit=10` allSettled 并行不拖垮 stats 主面，失败/absent 整段隐去、空态文案；列表行 = run_id 短码/relAt 开始/事件数/错误列；行点展开拉 `/{id}` 全明细（512 上限无截断歧义）渲染 kind 分布 + 错误事件原文 + 行内缓存防重拉 + 404 历史提示）。**错误事件形态实核**：无独立 error kind（pass 失败 warn 不落库），错误以计数键散布——ERR_PAYLOAD_KEYS 八键清单（encode 六键/audit errors/entity skipped_invalid/merge·upgrade·profile 族）顶层 + promote l1/l2 / quality strata 嵌套子对象同清单扫描（审查修复轮补嵌套面）；`skipped_parse_fail` 计入错误面（观测宽口径裁决，审查者独立支持）；门 = stats 同款 authenticated 零新门。i18n 10 键双语 + static_ui m116 冒烟。**Minor 挂账（记档随行）**：dream 源侧 promote `cross_check_errors` 只走 tracing::warn 不落事件 payload——stats 错误列对 promote 轮 on-write cross-check 失败恒不可见（源侧可观测性缺口，encode 侧对应物 on_write_errors 有落 payload；后续源侧批次收口） |

### R8-E：导航角色裁剪 + 保留页入导航 + api.md §4 退役段清理

| 维度 | 内容 |
|---|---|
| 现状 | ① static 侧边栏 MENU 管理组四入口**恒渲染**（`common.js:229-244` is_super 零消费），非超管点击后 403 横幅——门在服务端安全但体验糙（业界默认按角色裁剪导航）；② Rust 三保留页 `/graph`（记忆邻域 SVG）/`/graph/entities`（实体图）/`/ui/export`（超管导出）不在任何导航，可发现性为零；③ `docs/api.md` §4（589-616 行）仍描述 zero-JS 30 路由历史形态，已被 2026-12-01 静态前端退役，未同步 |
| 业界参照与默认裁决 | GitHub/Langfuse/Supabase 均按角色裁剪导航。默认：① `GET /api/me/profile` 响应 additive `is_super` 键（服务端每请求现算身份零缓存面；缺席 = 旧形态服务端 → MENU 保持现状全渲染，降级铁则）；common.js init 时取 profile 一次按 is_super 裁剪管理组；② 「记忆图谱」(/graph) + 「实体图谱」(/graph/entities) 入 Workbench 组、「导出」(/ui/export) 入 Administration 组（绝对 href；nav active 高亮判定对非 /app 域跳过——执行时按 common.js 既有 active 逻辑顺手处理）；③ api.md §4 改写为现行三保留页文档（双语随动） |
| 数据面 | ① profile 响应 additive 键（零新端点；`/api/me` identity-bound 门既有——auth off 401 形态不变，MENU 裁剪在 auth off 信任态按现状全渲染处理：无 profile 响应即不裁剪）；② ③ 零后端 |
| 验收 | 非超管登录侧边栏无管理组四入口；超管可见全组；三保留页可从导航直达；api.md §4 与现行一致 |
| **落地（b40/M117，2026-12-09）** | ✅ profile additive `is_super`（me.rs json! 追加一键，auth off 401 形态不变；serve 双臂断言：普通用户 false / 建 root(is_admin=true) true——bootstrap 臂勘误：bootstrap "default" 无 users 表行 profile 恒 401，改 root 真臂）+ common.js 裁剪：init 渲染后原生 fetch profile（**api() 401 分支跳 /login 会踢离 auth off 部署——审查 Critical 修复，原生 fetch + credentials same-origin 绕开**），200 且 is_super===false 才裁（DOM a 移除 + MENU.splice 双同步，palette 重读数组自动跟随；401/失败/缺席键 = 信任态全显降级铁则，与 ui.rs nav_admin_links unwrap_or(true) 同构）+ 三保留页入导航（/graph /graph/entities 入工作台组 entities 后、/ui/export 入管理组第六条；ICONS graph/export 两键；active 高亮全等匹配自然跳过零改动）+ api.md §4 双语改写（两面描述/表行入口标注/导航可见性两 bullet/§1 profile 条目补 is_super；en 12 表行 vs zh 13 路由计数不对称为既有账沿现状）+ i18n 三键双语 + m117 冒烟七断言。行为证据 = 临时 serve 十二臂 curl（单 token profile 401 / root true / alice false / 无 token 401 / graph·entities 200 / export root 200·alice 403 / common.js 接线标记 / auth off profile 401·export 200·graph 200）。管理组按现行五入口+export 共六条裁剪（spec 立项时点「四入口」已过时） |

### R8-F：系统观测包——config 只读摘要 + backup 状态 + stats additive 段呈现补齐

| 维度 | 内容 |
|---|---|
| 现状 | ① 全部运行面配置（LLM 能力开关/限流/保留策略/治理门禁/备份节奏/TTL）只在 config.toml，UI 零呈现——管理员无法在页面确认「哪些能力开着」（doctor 是 CLI）；② backup 循环只落日志（`backup.rs:12`），无快照清单/最近成功时间呈现；③ stats 响应五个 additive 段（`auto_review`/`feedback`/`prospective`/`llm_usage`/`auth`）服务端已产出而 stats.js **零消费**——API 面跑在 UI 面前面 |
| 业界参照与默认裁决 | Grafana `/api/admin/settings` 白名单式输出 / Supabase backups 页 / Langfuse settings 页。默认：① 新超管门 `GET /api/system/config`——**显式字段白名单**输出（非反射全量，密文面零外泄）：能力开关位（llm.chat/embed/rerank 配置态、metrics_enabled、auth 形态三选一、rate_limit_per_min、transcript_retention_days、memory TTL 缺省、governance.require_approval 列表、auto_approve_min_confidence、backup interval/keep、ingest roots 计数）——敏感值（api_key/bind_password/DSN）零输出只回「已配置/未配置」布尔；② 新超管门 `GET /api/system/backup`——扫 `<data_dir>/backups/` 快照清单（文件名/大小/mtime 字典序倒序）+ keep 上限 + 最近成功时间；目录缺席 = 空态（未启用备份的部署呈现「未启用」）；③ 新页 `/app/system` 入 Administration 组渲染 ①②（两张卡）+ ④ stats.js 补五 additive 段呈现（各一小卡/表，absent 键整卡隐去） |
| 数据面 | ①② 两个新只读端点（超管门；**零 schema 变更**——config 从 AppState 装配态直读、backups 从文件系统扫）；serve 集成测试随动；③ 零后端 |
| 验收 | 超管在 /app/system 可见能力开关全景与备份健康（快照数/最近成功）；敏感值（token/key/password/DSN 密文）页面与端点响应均零出现（响应体 grep 断言随动）；非超管 403；stats 五新段与 API 响应抽查一致 |
| **落地（b41/M118，2026-12-09）** | ✅ `GET /api/system/config`（超管门 system_management_denied face="system"；**SystemConfigView 显式白名单结构非反射**——run() 装填一次性提取，六类敏感值（api_key×4/service_password/postgres dsn/neo4j password/oauth signing_key/auth_token——**spec 原文 bind_password 勘误为 service_password**）类型层零进入只存九布尔位；包络六组 capability/auth(mode+secrets)/runtime/governance/backup/ingest）+ `GET /api/system/backup`（**Lingtai 加 pub data_dir() 访问器**零 AppState 改动；快照文件名字典序倒序（UTC 时间戳名 = 时间序）、.tmp 排除、keep 从 view 取、**「最近成功时间」= 最新快照 mtime RFC3339 Z——零新状态零新事件 kind（偏离 spec events 通道设想，prune keep≥1 保底重启保真）；目录缺席 = snapshots 空数组 + latest_success null**）+ /app/system 双卡页入 Administration 组第七条（trimMenuForRole 两处清单同步；gauge 图标新键；shell.title.system 双语）+ stats.js「运行面观测」外卡五小节（auto_review/feedback/auth/prospective/llm_usage，absent 整节隐去全 absent 外卡不渲染，llm_usage 约计标注）。**对 spec 偏离记档**：① memory TTL 缺省字段不输出（实核无全局 TTL 配置键——逐行 expires_at，输出假字段不如不输出）；② auth_mode 四值 ldap>oauth>token>off；③ 能力位含全五级（chat_small/vision 补入）；④ ingest_roots_total 口径 = 配置扫描根（计入 agents 名单外键）。**涟漪**：AppState 加 system_config 字段 49 处构造点机械补 Default（brief 预估 1 处失实）。docs 双语：计数 73 route entries/87 handlers（溯源段三轮收敛：62/73 实数化+归属说明句 /api/system/*）、§1.8 两表行、Pages 18、管理组七条。i18n 56 键/侧。行为证据 = 临时 serve 十臂（无 token 401×2 / alice 403×2 / root config 200 六组全键+token 值零出现 / backup 200 混合排序+tmp 排除+latest_success / /app/system 壳页与 js 200 / MENU 第七条 ×3 处 / stats 五段在场 / auth off 信任态 200×2）；集成测试三态门+脱敏 grep（sk-test-secret-123 与 BOOTSTRAP token 值零出现断言）+快照倒序/.tmp/缺席空态 |

## 三、批次草案与编号

| 批 | 主题 | 条目 | 后端改动 |
|---|---|---|---|
| b37（M114） | 写入与反馈闭环包 | R8-A + R8-B | 零——✅ **已落地（2026-12-09）**——新建表单（openCompose + html_type 透传 + 空态 CTA 按钮化）+ 检索反馈（行内 👍/👎 + rank 全结果集位次）；i18n 21 键双语守卫随动 + static_ui 两测试；行为证据 = 临时 serve 全链 curl + events payload 核 |
| b38（M115） | 审计浏览页 | R8-C | store 契约 + serve 新端点——✅ **已落地（2026-12-09）**：`list_events_filtered` 谓词单源（query_ir）+ AUDIT_KINDS 57 项白名单 + `/api/audit` 超管门（包络 {events,total,kinds}，kind 逗号分段）+ /app/audit 页 + i18n 14 键 + 双后端六臂等价测试；行为证据 curl 十臂 |
| b39（M116） | dream runs 观测 | R8-D | 零——✅ **已落地（2026-12-09）**：stats 页 dream 卡「近期 runs」段（列表 + 展开拉 detail 全明细 + 错误计数键顶层/嵌套扫描 + 降级铁则）；i18n 10 键 + m116 冒烟 |
| b40（M117） | 导航与可发现性包 | R8-E | profile additive is_super 键——✅ **已落地（2026-12-09）**：is_super additive + MENU 渲染后裁剪（原生 fetch 降级铁则）+ 三保留页入导航 + api.md §4 双语改写；行为证据 curl 十二臂 |
| b41（M118） | 系统观测包 | R8-F | 两个新只读端点——✅ **已落地（2026-12-09）**：/api/system/config 白名单脱敏（六组包络六类敏感值布尔位）+ /api/system/backup 快照清单（mtime=最近成功，零新状态）+ /app/system 页 + stats 五段；行为证据 curl 十臂 |

**编号占用**：批从 b37 起（b36 已收口）；M 从 M114 起（M113 已收口；M114–M129 全库 grep 未占用，2026-12-09 核实）。每批分支命名沿 `m114-*` 惯例。

### b37/M114 收官记档（2026-12-09）

- **裁决链**：R-M114-1 modalForm `html_type` additive 一参（缺省路径逐字节零漂移，既有 11 处调用点——终审核数）；R-M114-2 空态 curl 示例保留为次要文案（计划 4d 步骤笔误漏 `mem.empty.cta` 消费点，实现者正确保留、审查三证据确认）；R-M114-3 新建 toast 中性文案不承诺待审/直批（auto_approve 分叉由服务端定）；R-M114-4 行内单票防重复——终审 triage 升级为本轮修：点击即同步禁用防在途双击双发（双发会污染 by_feedback 闭环读数；团队 PG 部署在途窗口达百毫秒级），失败恢复可用可重试、成功置灰 + ✓。
- **整分支终审**：3 Minor 全裁决（F1 openCompose 注释 403 机制名修正为模态内 setError 横幅 / F2 账本调用点计数九处→11 处勘误 / F3 即 R-M114-4 本轮修），scoped 复审 CLEAN。
- **四门**：fmt/clippy 零告警；test-all rc=0 四段全绿（1178s，PG 三路真跑，Neo4j 缺省 skip-warn，容器存活已核）；accept-m3 ALL PASS（段 B PG 独立库真跑 + 段 C 双后端等价逐字段一致 3 条 / scope 归一化集合 / transcript 通道 session_id 集合一致；pg_dump/pg_restore 快照两断言按设计 SKIP）。
- **分支收官**：m114-compose-feedback 单 feat（wip 两笔 soft reset 合一 + 终审修复 amend）→ no-ff merge main（沿 round7 惯例）。

## 四、完成判定（DoD）——任务结束的必要条件

1. §二 **R8-A … R8-F 全部子条落地**，逐项验收口径通过（缺一不可收口）；
2. `scripts/test-all.sh` 四段全绿（`--all-targets` 口径）+ clippy + fmt 零告警；
3. 动后端的面（R8-C/R8-E/R8-F）：双后端等价测试随动；store 契约新增方法无缺省实现；locales 键集守卫测试随动（新增文案全双语）；
4. docs 滚动更新：api.md（新增 /api/audit、/api/system/* 路由与 profile is_super 键，§4 退役段清理）/ architecture.md（呈现面语义若有变）/ testing.md（若新增验证面）；
5. 收口回标：逐项在本文件表格内补「落地（bXX，日期）」行（沿 round7 先例）；对业界默认的偏离逐条记档理由；
6. 完成判定自证：收口前跑 `docker --context colima-dev ps` 确认容器存活，全绿 ≠ 双后端真跑过（testing.md §5.3 陷阱）。

## 六、round8 收口记档（2026-12-10）

**收口判定：R8-A…F 六项全落地（b37–b41 五批），无半收口。**

| 批 | 分支 | merge | 内容一句 |
|---|---|---|---|
| b37/M114 | m114-compose-feedback | 91dee02 | R8-A 记忆新建表单 + R8-B 检索反馈打分（零后端） |
| b38/M115 | m115-audit-browser | 7a2fca6 | R8-C 审计浏览页（store 契约 list_events_filtered + /api/audit 超管门 + /app/audit） |
| b39/M116 | m116-dream-runs | 5532f23 | R8-D dream runs 观测（stats 页近期 runs 段 + 错误计数扫描，零后端） |
| b40/M117 | m117-nav-discoverability | 7c14d55 | R8-E 导航角色裁剪 + 三保留页入导航 + api.md §4 清理（profile additive is_super） |
| b41/M118 | m118-system-observability | 7c5ec94 | R8-F 系统观测包（/api/system/config 白名单脱敏 + /api/system/backup + /app/system 页 + stats 五段） |

**DoD 六项自证（2026-12-10）**：① 六项全落地逐项验收通过（本文件 §二 落地行）；② test-all 四段全绿（M118 收官 2782s rc=0）+ clippy + fmt 零告警；③ 双后端等价随动（M115 store 契约六臂等价测试；M118 system 面 AppState/文件系统无 store 契约新增——audit/等价由既有 dual_tests 矩阵覆盖；locales 键集守卫随动全双语）；④ docs 滚动（api.md/zh 73 route entries + audit/system 两路由 + profile is_super + §4 现行化 + Pages 18；architecture.md 呈现面语义未变零触碰；testing.md 无新增验证面）；⑤ 五批落地行 + 偏离记档全补；⑥ 容器存活核验（lingtai-pg17-all Up 2 weeks healthy——test-all PG 三路真跑 + accept-m3 段 B/C 真跑）。

**收官链每批四门证据**：fmt/clippy 零告警 + test-all rc=0（M114 1178s / M115 / M116 / M118 2782s，PG 三路真跑 Neo4j 缺省 skip-warn）+ accept-m3 ALL PASS（段 B PG 独立库 + 段 C 双后端逐字段一致；pg_dump/pg_restore 两断言按设计 SKIP）+ 每批行为自证 curl 矩阵（M114 全链 curl + M115 十臂 + M116 空库空态与展开链 + M117 十二臂 + M118 十臂）。

**沿沿革挂账（不阻塞收口，后续批次候选）**：M115 payload 解码不对称/tie-break 无测试臂/组合谓词臂；M116 dream 源侧 promote cross_check_errors 不落 payload（源侧可观测性缺口）；M117 bootstrap 身份无 users 表行 → profile 恒 401（单 token 部署信任态全显 = 设计行为，如需显式 is_super 需行为门改动另立项）；M118 profile/entities 壳页 title 不在 shell_title_key 表（en 壳 title 不换译）+ 脱敏 grep 引子仅两类（其余七 secrets 位靠结构层保证）+ F3 pub mod system 风格不一（tests 可见性所需）。

**终态裁决滚动（SDD 防返工规约第五条）**：五批 progress.md 终态已随各自落地行滚动至 §二（R-M114-1..4 / M115 三 Minor 挂账 + 逗号分段裁决 / M116 嵌套扫描与 skipped_parse_fail 宽口径 / M117 bootstrap 臂勘误与原生 fetch 修复 / M118 四偏离 + auth_mode 判定序终态 oauth>ldap>token>off）——`.superpowers/` 不入库，本文件为权威终态账本。

## 五、来源

- 2026-12-09 会话「Web 端功能齐全度对照」分析：16 页 + 3 Rust 保留页逐面盘点（探索报告）+ round1/2/7 三份账本考古 + `governance.rs`/`backup.rs`/`metrics.rs`/api.md 逐项契约核实
- 业界参照面：Langfuse（audit log/settings/ingestion runs）/ Supabase（backups 页/角色裁剪导航）/ Mem0·OpenMemory·Basic Memory（Add memory/feedback）/ Grafana（admin settings 白名单脱敏）/ GitHub（audit log/导航裁剪）
- round7 账本（编号占用与回标格式先例）：docs/archive/specs/2026-12-06-lingtai-webui-gap-round7.md
