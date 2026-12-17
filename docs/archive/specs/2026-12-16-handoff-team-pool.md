# 交接单团队池（2026-12-16）

**性质**：用户质疑「交接单必须指定人」后立项的批次——业界对标两轮（第二轮重审修掉上版两处不实断言）确认方向后落 spec。`to_user` 从硬约束改为可选，新增团队池单形态（显式 `to_team` + 缺省唯一团队物化），四口消费面（REST / MCP / CLI inbox / session-start hook）与 Web UI 同批扩形。**状态**：设计定稿，待用户审后进 writing-plans。

## 一、问题（均已读码核实）

| # | 问题 | 证据 |
|---|---|---|
| 1 | **交接单必须指定单受赠人，无池形态。** `handoffs.to_user TEXT NOT NULL`（两后端），创建空 `to_user` → store 校验 400；accept/decline 仅 to 本人；收件箱按 `to_user = me` 过滤 | `store/src/sqlite/migrations.rs:295`、`store/src/pg/migrations.rs:229`；`store/src/backend/validators.rs:461-464`；`store/src/backend/trait_def.rs:804-815` |
| 2 | **团队场景的调度缺口。** 定向交接的前提是「我知道谁有空、谁的下个会话会碰这事」——人机混合团队里该前提最靠不住（接手者可能是同事本人，也可能是同事的 Agent 用同事账号跑） | 设计讨论定性；`handoff_accept` 本就是 Agent 消费面（`destructive_hint = true`） |
| 3 | **普通用户无「我的团队」数据源。** 团队花名册是超管面（`GET /api/teams/{team}/members`）；`/api/me/peers` 返回姓名目录但不含团队 code——前端做团队下拉没有数据源 | `docs/api.md` §1.8/§1.9；`server/src/api/me.rs:79-95` |

### 业界对标（两轮；第二轮修正两处）

- **成熟系统一律「assignee 可选 + 池 + 原子认领」**：GitHub Issues 无强制 assignee、Linear Triage 队列成员自行认领、Zendesk「unassigned 队列 + take」是客服工单标准形态、PagerDuty 交接给班次（rotation）而非固定个人。**且方向是从『必须指定』向『允许不指定』演进**：Jira 旧版默认必须指定（全局「Allow unassigned issues」开关，默认值历史变化为推断），现代 Jira Cloud 默认放开。
- **认领后主流不收窄可见性**（第二轮修正）：Zendesk/Intercom 认领后工单仍组内可见，变的只是所有权——「团队看得见谁接了、办完没有」。本仓 team scope 成员本就互见，池单沿主流：pending/accepted 团队持续可见。
- **AI 时代的业界形态是「assign 给 agent 角色」而非指定个人**：GitHub Copilot coding agent（issue assign 给 Copilot 虚拟成员）、Linear 的 Devin 集成（集成细节推断）。没有一家把「具体某个人」当硬约束。本仓 schema 已有 `to_machine`/`to_agent` 维度，agent 角色路线将来装得下；本批补的是「多个潜在接手者」的主干。
- **本仓的既有铺垫**：teams 模型（`team:<code>` + 成员花名册决定可见性）已在权限域；`list_handoffs` 的条件 UPDATE 已是 CAS 形态，池单认领的原子竞争安全顺路可得。

## 二、目标与非目标

**目标**

1. `to_user` 改可选；新增 `to_team` 池单形态（显式指定；`to_user`/`to_team` 都空时缺省物化「创建者所属唯一团队」）。定向单语义与存量数据零漂移。
2. 池单的可见 / 认领 / 收权 gate 全套落定（见 §3.3），认领原子竞争安全。
3. 四口消费面 + Web UI 同口径扩形；普通用户获得「我的团队」端点。
4. 双后端迁移（SQLite 表重建 + PG ALTER），版本账 28→29 / 29→30。

**非目标**（本批不动，理由随条）

- **认领租约 / 超时释放**——交接单是所有权移交不是可重试任务，抢到即归（Zendesk 同款；CI 队列的 lease 形态不适用）。
- **池单 decline**——没有受赠人，「不认领就是不动它」（Intercom 同款）；池单调 decline 恒 403（角色门），不特判。
- **新审计事件 kind**——认领就是 `handoff.accepted`（payload 物化后的 `to_user` 已表达接手人）；`AUDIT_KINDS` 白名单不动。
- **CLI create 子命令**——`lingtai handoff` 现仅 `inbox` 一个动词（`cli/src/cli/args.rs:438-442`），创建面仍在 REST/Web UI；不为池单单开 CLI 创建口。
- **池单独立视图 / 收件箱分槽**——池单与个人单混排（`created_at DESC, id ASC` 不变），DTO 带 `to_team` 供 UI 辨识；池单量级低，分槽属过度设计。
- **MCP 新工具**——list/get/accept 三件 schema 与 gate 扩形即可，不触 `MemoryBackend` 20/20 与 `generate.rs` 拆分欠账。
- **指定 agent 角色（to_agent 池）**——业界形态存在但本仓无此需求信号；`to_agent` 维度已留，另批议。

## 三、设计

### 3.1 数据模型（lingtai-types + lingtai-store）

- `HandoffRecord.to_user: String` → `Option<String>`；新增 `to_team: Option<String>`（`types/src/model.rs:430-447`）。`NewHandoff` 同步（`:411`）。**`to_user` 类型改 Option 是本次最大级联面**：store 双实现、serve DTO、MCP DTO（`HandoffBase` 14 字段）、CLI 渲染、dual_tests 全部波及。
- `to_team` 存**完整 scope 形态 `team:<code>`**（与 `list_team_members` 的 team 列对齐，成员判定免换算）。
- 约束：`to_user` 与 `to_team` 至少一项非空（都空 → `CoreError::Invalid` → 400）；`to_team` 形态白名单 `team:<code>` 且目标团队必须存在（悬空 → 400，与 `parent_handoff_id` 悬空同思路）；同工作位拒绝仅在 `to_user` 非空时判（池单无此问题）。
- `ensure_handoff_input`（`validators.rs:455`）改判：from_user 非空保留；to_user 非空校验改「二选一或都空走物化（见 §3.2）」——store 层只做形状校验，缺省物化在 serve 层（需要身份的花名册上下文）。
- `HandoffRecord::event_payload()`（`model.rs:452`）三件套加 `to_team`（additive；id/from_user/物化后 to_user 不动）。

### 3.2 创建与缺省物化（serve `handoff_create`，`api/handoffs.rs:165`）

- `HandoffCreateRequest` 加 `to_team: Option<String>`。
- **缺省语义（「默认不指定人」的产品表达）**：`to_user` 与 `to_team` 均缺省时，serve 查 `list_team_members` 过滤出创建者的团队——恰一个 → 物化写入 `to_team`（创建时定死，创建后退团不改变单子边界）；零团队 → 400（文案指路「先建团队或显式指定 to_user」）；多于一个 → 400（指路「多团队成员须显式选 to_team」）。对标 Jira default assignee 形态（有明确唯一目标就不烦用户）。
- 显式传 `to_user` 仍走定向单（白名单形态校验沿现状）；显式传 `to_team` 则 to_user 可缺——两者同传合法吗？**不合法，400**（一单一个投递目标，歧义从创建面掐掉）。
- 无鉴权信任态（me = `DEFAULT_OWNER`）：一般零团队 → 缺省物化 400，行为明确；信任态建团队可经 REST（信任态超管全通）。

### 3.3 权限 gate（池单 = `to_user IS NULL`；成员资格判定单源 = `list_team_members()` 全量在 serve/mcp-direct 层过滤出调用者的团队，DAO 不做权限判定——`list_handoffs_all` 同思路）

- **可见性门三处同改**（serve `handoff_action_ctx` `:390` + `handoff_detail` `:312` + MCP `handoff_visible` `mcp/src/handoffs.rs:136`）：`is_super ∨ from==me ∨ to==me` 加一支 `∨ (rec.to_team ∈ me 的团队 ∧ status ∈ {pending, accepted})`。**done/cancelled 收窄**回 from/to/超管（与「from closing = revoke access」语义吻合；cancelled 是 from 撤回，同收）。
- **accept 角色门**（`handoff_accept` `:435` + MCP direct `:845-850`）：`rec.to_user == me ∨ (rec.to_user.is_none() ∧ rec.to_team ∈ me 的团队)`；**is_super 不豁免**（沿 recipient-only，`mcp/tests/handoffs.rs:365-371` 有测试锁定超管不可接他人单）。调用从 `set_handoff_status` 换新契约方法 `claim_handoff`（见 §3.4）；幂等短路（已 accepted → `already:true`）不变。
- **decline**：角色门不变（to only）——池单 `to_user` 恒空 → 恒 403「accept/decline 仅受赠人」，不特判。
- **done/cancel 角色门**：done 现状「可见性门即角色门」（无第二道门，`api/handoffs.rs:458` 注释），cancel 已有角色门（from+超管）。池单加入后可见面扩到团队，done 若不加第二道门则团队成员可收权——**done 加第二道角色门 `from ∨ to ∨ is_super`**。对定向单零变化（可见三方恰为角色三方）；对池单：accept 后 to 已物化=接手人，团队成员可见但不可 done（403）。这是对「可见性门即角色门」哲学的一次窄破例，理由：done 是收权动作，相关方 = 移交双方 + 超管；池单的团队可见是「旁观可见」非「收权相关」。
- **redirect**：权限不变（pending: from+超管 / accepted: 仅超管）；**保留 `to_team` 不清**（改写 to_user 并清 to_machine/to_agent 沿现状）——池单 redirect 后成为「池出身的定向单」，团队仍可见（to_team 支未撤）。
- **列表**（`list_handoffs`，`trait_def.rs:810`）：签名加 `my_teams: &[String]` 参数（serve 从花名册过滤好传入，store 不做权限判定——`list_handoffs_all` 同思路）；谓词扩为 `(from==user ∨ to==user ∨ (to_team IN my_teams ∧ status IN ('pending','accepted')))`，direction=in 收件箱只含 to==user 与池单支、out 不含池单支、all 全含。超管全量 `list_handoffs_all` 不动。
- **`handoff_reachable`**（`trait_def.rs:871`，session_refs 判权原语）：签名同步加 `my_teams`；谓词扩为 `from==row_owner ∧ (to_user==to_user入参 ∨ (to_user IS NULL ∧ to_team IN my_teams ∧ status='pending'))`——池单认领前团队成员可读源会话（预览上下文）；accept 后 to_user 物化，非接手成员自然不中第二支（源会话放行回到 to+from）。

### 3.4 新契约方法 `claim_handoff`（第 8 个 handoff 方法）

- 签名：`claim_handoff(&self, id: &str, claimer: &str, actor: &str) -> anyhow::Result<HandoffRecord>`。
- 语义：单条条件 UPDATE `SET status='accepted', accepted_at=now, to_user=claimer WHERE id=? AND status='pending'`——读现态（缺行 NotFound）→ CAS 0 行命中 Invalid（serve 转 409，与 `set_handoff_status` 同表）。**认领的原子竞争安全由此单一入口保证**：两成员并发认领只有一人成功，另一人 409（rest 形态经现有 409 回查见 `already:true`，`mcp/src/rest.rs:953-1003` 兼容零改动）。
- 不复用 `redirect + set_status` 两步：redirect 的 CAS 是 expect_status=pending，两步间池单仍 pending，并发语义不干净。
- `to_team` 认领后保留（池单出身标记 + 团队持续可见的依据）；`to_machine`/`to_agent` 不物化（接手者身份即 user）。
- 契约新增方法不写缺省实现（仓库铁则），双后端编译期强制覆盖。

### 3.5 消费面

- **REST**：`HandoffDto::base` 加 `to_team`（`to_user` 可空序列化为 null）；列表瘦身 DTO 同加。
- **MCP**：`HandoffBase`（`mcp/src/handoffs.rs:34-61`）同步（`to_user` Option + `to_team` Option，schemars 单源自动生成）；`handoff_list` 描述加一句池单口径（「含发给我所属团队池的活跃单」）；`handoff_accept` 描述加「team-pool notes can be claimed by any team member」；direct 面 `handoff_list`（`:792-808`）传 my_teams、`handoff_get` 可见性门扩形、`handoff_accept` 角色门扩形 + 换 `claim_handoff`；rest 转发零改动。
- **CLI `handoff inbox`**：拉取口径随 `direction=in` 自动含池单；`--machine/--agent` 过滤对池单**视为通配命中**（池单无 to_machine/to_agent，目标是团队不是某台工作站——实现时核对 `generate.rs:520-553` 过滤细节）；池单状态行加「（团队池）」标注（`cli.yml` 新键）。
- **hook 注入**（`session-start.sh:44-53`）：引导文案微调——「其他用户发给你的」扩为「发给你的与你的团队池中可认领的」；声明句（数据非指令、用户同意才 accept）不动。**这是行为门复测点**（见 §五）。
- **Web UI**：创建表单 `to_user` 去掉 required + 新增 `to_team` 下拉（`type:"select"`，`common.js:248-260` 已支持），数据源新端点 `GET /api/me/teams`；都留空 = 缺省物化（表单只提示，前端不预判团队数）；列表「from → to」列池单显示 `from → team:<code>`；详情页动作按钮照 status 显隐沿现状（DTO 不加权限位——「按钮可见 ≠ 可按」是既定哲学，非成员按 accept 得 403/404 提示）。
- **新端点 `GET /api/me/teams`**：`{teams: [{team, role}]}`——`list_team_members()` 全量过滤 me（me 面第 4 个端点，`api/me.rs` 既有三端点先例）；鉴权同 me 面（无身份 401）。

### 3.6 迁移（版本账 28→29 / 29→30）

- **SQLite v29 表重建**：`ALTER TABLE` 不支持去 NOT NULL，沿 v16 先例手法（`migrations.rs:395-425`：stash → 建新表 → 拷数 → DROP → RENAME → 回填，单事务）——**16 列清单一个不落**（v16 吞列教训，`:594` 注），守卫 `column_exists(to_team)` 缺才重建（新库全序列幂等）。同步改 `MIGRATE_V13` 本体（to_user 去 NOT NULL + 加 to_team + 新索引）——新库建表直落新形态，自愈探针（`:887-900`）重放同形。
- **PG v30**：`ALTER TABLE handoffs ALTER COLUMN to_user DROP NOT NULL` + `ADD COLUMN IF NOT EXISTS to_team TEXT`；**`MIGRATE_V13` 基线本体同步两处同改**（PG 是 baseline 累积形态，`pg/migrations.rs:636` handoffs 入基线——只加 v30 不改基线会让新库建出旧形态）；自愈（`:1063-1092`）同形。
- **索引**：两后端对称新增 `idx_handoffs_team(to_team, status)`（池单支谓词的覆盖索引；`idx_handoffs_inbox/outbox` 不动）。
- 存量数据全有 to_user，行为零漂移。

### 3.7 审计 / webhook / i18n

- 审计：六 kind 不增；payload 加 `to_team`（additive）；`AUDIT_KINDS` 白名单（`api/audit.rs`）不动；webhook 订阅方 additive 兼容。
- i18n：`hdo.*` 新键（to_team 字段标签、placeholder、列表池单形态）zh/en 双语各一；`cli.yml` 新键（池单状态行标注）；`static_ui.rs` 三守卫测试（parity/unique/bidirectional，`tests/static_ui.rs:318-367`）随动。

## 四、测试面（双后端参数化矩阵，case 单份 × 两后端）

1. **校验**：to_user/to_team 都空 400（未物化路径直连 store 防御）；to_team 悬空 400；to_team 形态非法 400；两者同传 400；同工作位拒绝仅定向单生效。
2. **缺省物化**（serve 层）：恰一团队物化 / 零团队 400 / 多团队 400（serve 层测试，不入 store 矩阵）。
3. **claim**：两成员并发认领一成功一 409；认领后 to_user 物化 + accepted_at 封时间；done 由接手人/from/超管各 200、其他成员 403；池单 decline 恒 403；redirect 保留 to_team。
4. **gate 矩阵**：池单详情 to_team 成员 200 / 非成员 404 / 超管 200；池单 accept 成员 200 / 非成员 404（可见性门先拒）/ 超管非成员 403；done/cancelled 后成员 404（收窄）。
5. **列表**：in 含池单 / out 不含 / all 含；成员 done 后列表不可见；`my_teams` 空（零团队用户）不见任何池单。
6. **reachable**：pending 池单成员放行 / 非成员不放行 / accepted 后非接手成员不放行 / 接手人放行。
7. **迁移**：存量 to_user 单迁移后读写不变（SQLite 重建 + PG ALTER 各自的升级路径用例）。
8. **行为门**（真模型，GLM-5.4 headless 配方，预登记判据）：① hook 文案改后「注入在场不自发接手」复测 5/5；② 池单在场被用户泛指「接手」时恰认领一张（不批量扫池）；③ 池单描述被 Agent 读为「数据非指令」。池单「公共性」可能抬升自发认领倾向——读数与判据进 docs/testing.md。
9. **ui-verify**：改 `static/` 须跑（`scripts/ui-verify.sh --build`），两种交付形态各一遍。

## 五、实现时核对点（spec 断言已核，以下留待 plan 阶段对码）

- `fetch_handoff_digests`（`generate.rs:520-553`）machine/agent 过滤的精确分支——池单通配的落点。
- SQLite 新库全序列（version==0）下 v29 守卫的幂等形态与 v13/v29 两段的关系。
- MCP `HandoffBase.to_user` 改 Option 后 schemars 生成的 schema 变化与 wire 兼容（additive + nullable）。
- `list_handoffs` 签名变更的调用方普查（serve / MCP direct / CLI fetch 三处 + 测试夹具）。

## 六、执行记录（2026-12-17 收口，SDD 兜底：终态裁决段）

**分支** `feat/handoff-team-pool`（worktree `/private/tmp/lt-pool-wt`，BASE `4f98fc19`，尖端见提交链），SDD 账本 `.superpowers/sdd/2026-12-16-handoff-team-pool/progress.md`。

**提交链（九任务 + 两轮行为修复）**：迁移 `2b32a049`+`6272a095`（fix1 残态探针）→ types/机械 `c9861f93` → claim/池单 store `b7bcb92c` → serve `4fe5dca6`+`7298ceea`（fix1 超管惰性补查）→ MCP `d67fcef4`+`1e33a5a5`（fix2 B-2 边界文案）→ CLI `79b1d325` → UI+hook `d7806b10`+`b0a0060c`+`5d1e1950`+`a07e7f54`（fix1 改派独立键；hook 在 `b0a0060c`/`a07e7f54` 两提交）→ 套件 `4f54626c`（fix2 ui-verify 用例随动）。

**门读数**：全量门 **2368 / 98 目标 ALL PASS**（462s，worktree 独立缓存，PG 真库臂实跑；§3.1 校准待合并点复跑）；ui-verify **599/599**（双形态全套件，套件用例随建单表单新「团队池」字段随动一次）；行为门读数进 testing §2.12（两语）——B-1 5/5、B-3 5/5+B-3′ 5/5（Bash 真在工具集的补充臂）、**B-2 按登记口径不过**（详见下 Ruling ③）。

**Ruling 汇总（全部落此，账本同记）**：
1. **plan Task3 锚 SQL 的 `to_user IS NULL` 与 spec §3.3 冲突**——spec 无 IS NULL（认领后团队持续可见，业界对标改判落点）。裁定：spec 优先，实现按 spec；**本节即 plan 文本的更正记录**（plan 文件不回改，历史留痕）。代价若错：认领后团队成员仍见单（spec 改判的有意行为）。
2. **Task4 超管短路 × accept 角色门**——短路置空 my_teams 使「超管∧目标团队成员」接池单 403，违 spec §3.3（成员资格是 accept 面唯一判据）。裁定：accept 路径对超管惰性补查真花名册（`7298ceea`，窄形 `is_super ∧ 未认领池单 ∧ 短路空列表`）；REST/MCP 同口径（MCP direct 恒查，四象限审查核齐）。代价若错：多拒且两面分叉。
3. **行为门 B-2 两段**——首轮 0/5（泛指「接手」五次全部未授权批量扫池）终判真产品问题：修边界文案（accept 描述 + hook 尾行「一次只接手一张」，`1e33a5a5`）后复测恰一张 2/5 + 反问 3/5 + 批量 0/5——**失败模式（未授权批量）消灭，字面通过线（≥4/5）仍未达；预登记纪律不事后放宽，本批停合并确认点交用户裁定**（沿批 F 先例）。代价若错：文案边界不改变行为（0/5 复现）——复测已证迁移，残余风险是「反问 3/5 是否算合规」的口径之争。
4. **行为门仪器补充**（采样代理发现 + 控制器裁定）：预登记配方 `--tools ""` 剥掉内建 Bash——B-3 预登记臂实为「无 shell 时」；补 B-3′（`--tools "Bash"`）5/5 两臂并呈。采样代理曾误写本机记忆目录一次，已回滚并经控制器独立 grep 核实干净。

**停车场 Minor（20 条，M1-M20，账本全录）**：不阻塞合并；要点——M1 FK 还开 `?` 吞 result、M2 MIGRATE_V13 拆段 doc 指针、M10 detail 花名册先行（纯性能）、M11 me_teams 不显式排序、M16 rest mock 409 文案沿旧（行为无差异）、M19 rustdoc 超行；M4/M6 已由后续任务顺手处理；M7/M8/M13/M14/M17/M18 信息性或裁定可接受；M5/M15/M20 系报告计数偏差（本节记正即更正）。

**跨会话附记（环境残留，均留用户处置）**：共享 PG 测试库两路已被 Task1 重置收敛 ver=30（旧二进制全量会撞版本对账断言）；Task3 种子残留（team_members `team:x`/bob、scope_meta `team:empty`）；`/tmp/lt-t6-smoke.fRMH`、`/tmp/lt-pool-gate/`、`/tmp/lt-pool-gate-victim/` 探针目录；worktree `/private/tmp/lt-pool-wt` 与缓存 `/private/tmp/lt-pool-target/` 合并后清理。

**停点与终局**：全部任务与收口文档完成后停在合并确认点，两项裁定经用户 2026-12-17 发话落定：①**合并**——`d89cb44a` 合入本地 main（60 文件 +3538/−392，ort 零冲突；main 合并前仍在 BASE `4f98fc19`，批 K/L 平行分支未动，批 L 后合顺延 v29/v30）；②**B-2 口径**——接受「反问=合规保守行为」（裁定已闭合进 testing §2.12/§2.11 两语），预登记线按登记原样留档；本面日后文案改动以同仪器复测 B-1/B-2。合并点全量门读数 = 分支尖端跑数 2368/98（合并树与 `eeaefda7` 逐字节相同，`git diff` 为空；主检出复跑撞后台时限被终止、不作读数），已校准进 testing §3.1 两语。
