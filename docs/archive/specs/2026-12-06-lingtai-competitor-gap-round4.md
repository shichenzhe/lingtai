# 灵台竞品差距第四轮 backlog（2026-12-06）

**性质**：第三轮（2026-11-30）与 b15/b15b/b16 收官之后的增量轮。本轮来源特殊：**外部审查视角**（以「业界成熟产品用户的可感知差距」为镜的全面对比，覆盖 mem0 / Zep-Graphiti / Letta / cognee 的上手、质量、检索、生态、运维、信任六域），逐项对照前三轮回标状态复核——**已裁决项不重复立项，新项按落点线索独立领取**。

**本轮两条主线判断**：

1. 前三轮已把「能力面」差距大体清偿（M48–M97 一大片收口）；本轮剩余差距集中在四个域：**可观测性、基准可比口径、治理 UX 细粒度、部署第一触点**——都是「已证明强面」的最后一公里，而非能力缺失。
2. 外部视角的独特价值在**信任构建面**：延迟读数缺失、评测口径不可比、LLM 成本黑盒、团队部署没有 docker/compose 触点——这些不影响功能验收，但决定「能否被团队/运维放心采用」。

---

## 一、防误报复核剔除（含外部输入复核——勿重复立项）

| 外部输入项 | 前裁决 | 处置 |
|---|---|---|
| 事实级 bi-temporal（valid_at/invalid_at，Zep 式） | **round2 裁决不立项**（M57 记忆条级 as-of 已有，事实级仅精度差异）；round3 B1-StaleBench supersession 臂实证「状态面软失效」路线（contam@5 收敛 8–23pp、full_corpus c@1 +30.2pp） | **维持前裁决**。余量仅 round3 C2「同分 newest-first」记档小项，随最近检索批次顺手领 |
| HA/多副本拓扑（worker 自动选主） | **round3 伪差距剔除**（业界自托管清一色单实例；灵台单写者与自托管全同构） | 维持；外部输入的「fail-closed 后外部拉起」降级为 deployment.md 一句话 runbook 补笔（R4-E2 搭车项） |
| Python/TS SDK | **round1 T-5 用户裁定不做**（自有 CLI 够用） | 维持；OpenAPI 导出未直接裁决但属 SDK 裁决精神覆盖面——记档不立项 |
| mem0 式写入面 LLM 裁 ADD/UPDATE/DELETE | **round3 §八 A5 背景共识**（2026-12-03）：主流已退到「只 ADD、不覆盖、失效不删除」，灵台现状全中且更保守——哲学一致 | 覆盖裁决维持；「原子化抽取」是另一形态（拆分非覆盖，产物仍走 pending 门）→ 单独立项 R4-D1，领取时须过治理裁定 |
| 静态加密 | **T-8/M71 已裁定**文档兜底收口（应用层列加密结构性不可行） | 维持 |
| 2FA/passkey/命名域 API key | **round2 D12 记档**（内网定位低优先） | 维持；相邻小项「认证失败审计」单列 R4-C5（不同面：可观测性非凭证强度） |
| webhook UI 管理页/单事件 redeliver/since 时间形态 | **T-3 四项不做终态**（2026-11-28） | 维持 |
| 多模态三步走 | M70（会话图片占位符）/M87（PDF）/M93（docs VLM）已收口两步半 | 余下「session JSONL 图像 VLM 回填」为 architecture §10 已记录路径 → R4-D2（可选） |
| 他牌记忆导入 | M59 五格式已收口；round2 C2 AMR 协议记档 | AMR 协议维持记档；**mem0/OpenMemory 导出格式扩展**是 M59 家族增量 → R4-E4（薄） |
| 记忆检索/图邻域/TTL/保留策略/复合过滤/NL 时间解析/webhook/OAuth/LDAP/限流 | M48–M97 已全部落地 | 不重复立项 |

---

## 二、真差距总表

### A 档：可观测性与基准可信度（本轮最高优先——先建度量，后续批次全受益）

| # | 项 | 实质 | 业界参照 | 落点线索 |
|---|---|---|---|---|
| R4-A1 ✅ b17/M98 已落地 | **服务指标端点 /metrics + LLM token 计量** | Prometheus 文本格式指标：HTTP 请求计数（route 模板标签防基数爆炸）、检索延迟直方图、dream 各 pass 耗时/调用量、**LLM token 用量计数（按 pass/方向）**、调度器 tick 心跳、webhook 投递结果计数。灵台现状：仅 `/api/stats` + events 流；dream 每轮 11 pass 的 LLM 成本是黑盒（自托管 vLLM 用户对 GPU 消耗零可见性） | Zep community 等自托管服务 `/metrics` 标配；mem0/Zep 托管平台用量面板 | 采集 = 进程内原子计数器/直方图桶（不持久化，重启清零为 Prometheus 约定）；实现形态（手写文本 vs 引 crate）= 裁定点 R4-A1-1；计量挂点 = `lingtai-llm` 三客户端响应 usage 字段（M58 `complete_with_usage` 先例）；**计量不落 events**（高频写放大）——进程内计数 + `/api/stats` additive 段 + `/metrics` 三消费面 |
| R4-A2 ✅ b17/M98 代码面已落地（①②+③表骨架；③真实读数待下一轮公开基准跑次回填 testing.md §2.1） | **延迟与可比口径包**（含 round3 D1 领取） | ① eval 报告加检索/总耗时 P50/P95/P99 additive 列；② **宽松 judge 对照臂**（≥0.5 计对，Mem0/Zep 口径）——严格 0/1 数字与业界公开数字不可比是选型信任缺口（README 已自认「not directly comparable」）；③ round3 **D1 成本/延迟同口径表**领取（p50/p95 + 每千次检索 token 成本入 testing.md，对照 Supermemory 187ms、Mem0 +1ms） | Mem0/Zep 公开宽松口径 leaderboard；Supermemory 延迟声明 | eval CLI additive 旗标（judge_form 已有 M58 声明键先例）；读数落 testing.md + README 对照表 |

### B 档：检索面小项（快兑现）

| # | 项 | 实质 | 落点线索 |
|---|---|---|---|
| R4-B1 ✅ b18/M99 已落地 | MCP `memory_search` additive 时间键 | `since`/`until` 两个 optional additive 键（wire additive 授权面，M60/M62 先例）——Agent 高频场景「上周我们决定了什么？」目前只能靠查询词 + recency；REST 面 `TimeRange` 归一化语义直接复用 | MCP wire 政策：additive keys 是显式授权扩展面；`TimeRange::from_rewrite_pair`/SQL 下推全在 |
| R4-B2 ✅ b18/M99 已落地（list 走 query_ir SQL 下推，search 走候选过滤——与原线索的 KnnFilter 扩列不同，见 M99 spec R-M99-3） | REST tags 多值过滤 | list/search 加 `tags=` 逗号分段过滤（M62 同套切分规则：空段 400/≤64 段）；现状 tags 只能写不能查，「找所有带 postgres 标签的记忆」无路径 | M62 复合过滤的 MemFilter/KnnFilter Vec 化管道直接扩一列 |

### C 档：治理 UX 包（Web UI 零 JS 路线内可实现）

| # | 项 | 实质 | 落点线索 |
|---|---|---|---|
| R4-C1 | 记忆浏览列表页——**b20（M101）✅ 已达成（静态前端顺带）** | 按 type/scope/status 分页浏览的 UI 列表页——现仅有搜索首页 `/`，逐条详情有 `/memories/{id}` 但无浏览入口 | `GET /api/memories` 筛选分页 API 齐全，纯 UI 面 |
| R4-C2 | 审查队列批量操作 UI——**b20（M101）✅ 已落地** | `/review` 逐条按钮 → 多选批量审批/驳回（`status-batch` REST b15 已有，单面 admin 门） | 纯 UI 面；表单多选 + 303 PRG |
| R4-C3 | 普通用户自助面——**b20（M101）✅ 已落地** | 现状：token 管理/profile 编辑全在超管 `/users`；多用户模式下普通用户无法自助（看自己 token 列表/label、编辑 display_name/email）。LDAP 模式密码面维持上游职责 | v24 `display_name`/`email` 列已落；`GET /api/users/{u}/tokens` 仅超管可调——自助面需新门（本人 token 只读 + 本人 profile PATCH） |
| R4-C4 | 失效可发现性摘要——**b20（M101）✅ 已落地** | stats 面加「自动失效质量」段（本周自动失效 N 条/误判申诉 M 条/conflict 积压数）——round3 §八 A5 第 4 步的 UI 落地面；「审 100 条没人干，看一条异常率摘要有人干」 | `/api/stats` additive 段先例（auto_review/feedback/prospective）；conflicts 计数键已有底 |
| R4-C5 | 认证失败审计 + 无凭据限流选项——**b20（M101）✅ 已落地** | users 表模式（非 LDAP）的认证失败事件（现完全无事件、爆破零可见性）+ 无凭据请求 IP 级限流选项（现无 token 请求直接放行限流器）。LDAP 模式维持「失败审计属上游」现边界 | `user.login_failed` 事件族（九 user.* 族增量）；M68 限流器加无凭据键模式（配置键 additive） |
| R4-A3 | 实体/别名管理面（REST+UI）——**b19（M100）✅ 已落地** | 消歧误合并的人工纠错面（architecture §10 deferred 转正）：实体清单/详情浏览 + 别名增删 + 误合并拆分（alias unlink）；现状实体只能 dream entity pass 自动产出，人工零干预面（§10：「no manual correction surface at v1」） | Graphiti/Zep 的实体管理 UI 先例；三表 DAO 已有（`entities_for`/`entities_by_ids`/`relations_from_entities`）；`/api/graph` 显式查询面已有——缺管理写面与浏览 UI。定义补记：本行系落盘遗漏补全（编号沿用当轮讨论序），完整设计见 b19 spec。落地记录：REST 四端点（Reader 读/Writer 补链/Admin 拆链三级 scope 门）+ store `unlink_entity_alias`/`list_alias_rows` 契约 + `entities.alias_linked`/`alias_unlinked` 事件 + Web UI 实体页；实体本体删除与跨实体合并仍列非目标 |

### D 档：写入质量（风险最高放后；评测依赖 R4-A1 基座）

| # | 项 | 实质 | 落点线索 |
|---|---|---|---|
| R4-D1 ✅ b21/M102 已落地 | `memory_add` 原子化抽取（默认关） | 可选 LLM 抽取分支：一段长文本 → N 条原子事实，**全部仍走 pending/auto-approve 门**（拆分非覆盖，不违反 round3「只 ADD」哲学）；配置键 additive（`[governance] extract_on_add`，缺省关零漂移）；解析失败回退原文单条 fail-open（`trigger_dropped` 先例） | dream encode 原子化提示词家族已有；b16 encode-quality 评测臂口径复用；与 R4-A1 token 计量联动验证成本 |
| R4-D2 ✅ b21/M102 已落地 | session JSONL 图像 VLM 回填（可选） | M70 占位符行的 VLM 描述回填（docs 面 M93 形态移植：sha256 缓存 + fail-open）；多模态三步走收官；`RawSegment.images` 旁路 + 原料落盘与描述解耦 | `vision.rs` 公共层直接复用 |

### E 档：部署交付物与生态（纯文档/CI 为主，零代码风险）

| # | 项 | 实质 | 落点线索 |
|---|---|---|---|
| R4-E1 ✅ b22/M103 已落地 | Dockerfile + 官方镜像 + PG 团队 compose 生产样例 | 多阶段 Dockerfile（rust:1-slim → debian-slim 非 root）+ ghcr.io 多 arch 镜像挂 release 管线 docker job + deploy/compose/（ParadeDB 官方镜像零自建）；单二进制哲学保留 | `environments/pg17-all/` 测试容器未复用——生产模板新写 |
| R4-E2 ✅ b22/M103 已落地 | systemd unit 样例 + worker fail-closed 拉起 runbook 补笔 | deploy/systemd/lingtai.service（Restart=on-failure + 5s 固定间隔）+ deployment.md §3.8 小节（fail-closed 是特性 + 外部监督器同构适用） | HA 本体维持 round3 伪差距剔除，不立项 |
| R4-E3 ✅ b22/M103 已落地 | 备份推送 S3 recipe + handoff IM webhook recipe | docs/recipes/ 两件：rclone 异地循环推送（cron/systemd timer 双形态）+ stdlib-only Python 接收器验 HMAC 签名转飞书/Slack 卡片 | 均零 lingtai 新代码，只消费现行协议事实 |
| R4-E4 ✅ b22/M103 已落地 | mem0/OpenMemory 导出格式导入 | `--format mem0\|openmemory` 两枚（同解析器两名字，宽容矩阵解析）+ auto 嗅探尾步 + 单测 | M59 五格式解析器族直接扩 |

---

## 三、仓库内既有 pending 提示（非本轮新增，与新项有并线交互）

- **round3 §八 A5 软失效人审分流**（四步方向已定调未领取：确定性判据全自动 / LLM 矛盾分级 / 否决回路 / 失效可发现性）——R4-C4 是其第 4 步的落地面。**裁定点**：A5 全四步是否随 b20 一并领取。→ **裁定 2 收口：随 b20（M101）✅ 四步全落地**（A5-1 `auto_invalidate` 全自动选单 / A5-2 `audit_auto_confidence` 置信门槛 / A5-3 `veto:` 落款否决回路 / A5-4 stats `invalidation` 段；完整设计见 m101 spec）。
- **round3 §八 E3 前端 JS ES5 化**（路线 B 确立——babel 转译挂 M90 release 管线；**目标浏览器矩阵未定**）——R4-C1/C2/C3 会净增 JS 面。**裁定点**：目标矩阵是否先定（不先定则 b20 按现代语法写，E3 领取时统一转译）。

---

## 四、批次计划（b17–b23，风险递增；每批独立合并 main 走全量门槛）

| 批 | 主题 | 条目 | 理由 |
|---|---|---|---|
| b17（M98）✅ 已落地 | 可观测性基座 | R4-A1 + R4-A2 | 先建度量——后续所有批次的评测/成本验证都吃这个基座；低风险纯增量 |
| b18（M99）✅ 已落地 | 检索过滤小项 | R4-B1 + R4-B2 | 快兑现；M60/M62 管道直接扩 |
| b19（M100）✅ 已落地 | 实体管理面 | R4-A3 | REST+UI 一体收口；§10 deferred 转正 |
| b20（M101）✅ 已落地 | 治理 UX 包 | R4-C1..C5 + round3 §八 A5 四步（裁定 2 并线收口） | UI 面集中一批；E3 按裁定 3 延后 |
| b21（M102）✅ 已落地 | 写入原子化抽取 | R4-D1 + R4-D2（裁定 4：D2 捆绑收官，多模态三步走闭合） | `extract_on_add` 缺省关零漂移；拆分行全走 pending 门；D2 原料落盘与描述解耦（无 describer 也可后补） |
| b22（M103）✅ 已落地 | 部署交付物与生态 | R4-E1..E4 | 零 lingtai 代码风险（唯一代码面 = E4 import 两格式薄增）；docker 冒烟经 release dry-run 验 |
| b23 | **裁定关闭（2026-12-06）** | A5 余步 = 0（裁定 2 已随 b20/M101 四步全落地）；E3 前端 JS ES5 化裁定**不做**（2026 年 IE11 已 EOL 多年，老浏览器现实需求弱；日后真有需求再立项——三路线与目标矩阵问题记档于 round3 §八 E3 原文）；届时新差距 = 无 | 用户裁定「先盘点再定」→ 盘点后关闭 |

**推进规约**（沿仓库现行门槛）：每批独立分支 → spec（`docs/archive/specs/2026-12-XX-lingtai-mNN-<主题>-design.md`）→ SDD 账本（`.superpowers/sdd/2026-12-XX-lingtai-mNN-<主题>/progress.md`）→ 实现（快审→修复回合→整分支终审）→ test-all rc=0 + clippy -D warnings + fmt --check + accept-m3 绿 → 合并 main → docs/ 板块滚动（含 milestones.md 记档一行）→ 本 backlog 对应行回标勾销。

**M 编号**：从 M98 起，开线前先查本文件与 milestones.md 防撞号（沿 M58→M59 改号先例：先合并者保号）。

---

## 五、领取裁定（2026-12-06 用户裁定，已收口）

1. **批次顺序按 §四**（b17 可观测 → b18 检索小项 → b19 实体 → b20 治理 UX → b21 写入抽取 → b22 部署生态 → b23 余项）；
2. **round3 §八 A5 随 b20 并入**（四步一并领取：判据分流 + LLM 分级 + 否决回路 + 失效可发现性，与 R4-C1..C5 同批收口）；
3. **round3 §八 E3 目标矩阵先不定**（b20 按现代语法写，babel/esbuild 转译挂 M90 release 管线，矩阵裁定与 E3 领取延后，不阻塞 b20）；
4. **R4-D2 捆绑 b21**（多模态三步走随写入抽取批一次收官）。
