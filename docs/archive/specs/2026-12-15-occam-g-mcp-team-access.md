# 奥卡姆批 G：MCP 面团队权限

> 开工日期 2026-12-15；分支 `occam-g-mcp-team-access` 自批 F 尖端 `4a6edb52` 叠放（批 B–F 都停在合并确认点，未合入 main）。
> 状态：已收口，停在合并确认点（2026-12-15：实现、测试与文档两语全部落地；G1 / G2 / G3 三道行为门、全量门 2349 / 101 / 0、验收 ALL PASS；整分支终审判「可以合并」；未合入 main）。

总账 `docs/specs/2026-12-12-occam-program.md` 第 9 项与拆批表：「G：MCP 面团队权限——批 H 的根因，必须先行」。批 D 规格 §六裁定 1 把 `lingtai local` 降可选排在本批之后，理由是多用户部署下普通用户经 MCP 触达 team / project 库只有网关这一条路。

## 一、事实（读码核实，行号对 `4a6edb52`）

1. **REST 面已有一套完整的团队权限模型，判定在 `lingtai-identity`。** `role_for` 是五层序的纯函数：超管旁路 → 显式 ACL 行 → 成员子树继承 → personal 判主 → private 兜底（其余共享 scope 对已认证用户是 Reader）；`ScopeGuard` 在一次请求里取三份快照（ACL 全量、按本人过滤的成员行、private 根集合）后逐 scope 判定，超管与无鉴权不取快照（`crates/lingtai-identity/src/guard.rs:49-88`、`:192-278`）。serve 的每个 handler 自建 guard：按 id 读判 `Role::Reader`（`crates/lingtai-server/src/api/memories.rs:84`），新增判 `Role::Writer`（`:150`），编辑与弃用提案判 `Role::Writer`（`:408`、`:325`），确认提醒判 `Role::Admin`（`:582`）。带 scope 的检索先对每个段基判 Reader，再叠加行级可见谓词；无 scope 的跨库检索只靠行级可见谓词（`crates/lingtai-server/src/api/search.rs:141-168`、`:332-341`）。
2. **MCP 直连面（serve 的 `/mcp`，`DirectBackend`）不接这套模型。** 工具层用两个同步纯函数把非超管钳到本人库：`resolve_scope` 管 scope 入口，`ensure_row_scope` 管按 id 取到的行；两者只看身份里的 `is_super`，不看角色（`crates/lingtai-mcp/src/lib.rs:534-596`）。技能供给面经 `supply_scope` 走同一道钳制（`:687-696`）。直连后端的检索调 `hybrid_search_outcome(query, &filter, None, 20)`，可见性视图恒为 `None`（`crates/lingtai-mcp/src/direct.rs:497-500`）。
3. **`lingtai local` 网关形态在工具层没有身份。** 网关的 `MemServer` 不挂身份中间件，scope 参数原样转给 REST，授权全部落在 serve 的 REST 面按网关令牌判（`crates/lingtai-cli/src/cli/commands/local.rs:62-71`、`:133-160`）。所以同一个普通用户，经网关能读写团队库，直连不能。
4. `MemIdentity` 与 `AuthContext` 都只有 `user` 与 `is_super` 两个字段（`crates/lingtai-identity/src/context.rs:6-25`）；`MemoryBackend` 契约现有 16 个方法（`crates/lingtai-mcp/src/lib.rs:320-477`），实现只有直连与网关两处；MCP 工具十件（`lib.rs` 七件、`handoffs.rs` 三件）。
5. **团队域记忆上的会话原文指针不会带出他人原文。** 直连面对非 personal 域的 `lt:t:` 指针恒回 missing（`crates/lingtai-mcp/src/direct.rs:949`），网关形态同（`crates/lingtai-mcp/src/rest.rs:407`）。
6. **两面的检索是同一个函数、同一份过滤条件。** REST `/api/search` 与直连检索都调 `Lingtai::hybrid_search_outcome`，过滤条件相同（状态不过滤、过期行隐身、缺省上限 20）（`crates/lingtai-server/src/api/search.rs:269-295`、`:332-341`，`crates/lingtai-mcp/src/direct.rs:474-500`）。REST 面把 `ScopeGuard::scope_view()` 传下去，直连面恒传 `None`。两面答案不同，只因为直连面没有把视图传下去。
7. 自动批准的口径：新增写入的自动审没有 scope 门；提案的自动审只作用于个人域，团队 / 项目库的提案恒留人审（`crates/lingtai-memory/src/proposal_review.rs:46-51`）。直连后端的 owner 自查门只管个人域，团队 / 项目库放行（`crates/lingtai-mcp/src/direct.rs:186-202`）。

## 一之二、业界对标

| 议题 | 成熟产品的做法 | 本仓现状（批前） | 差距 | 修正 |
|---|---|---|---|---|
| 多入口是否同一条授权链 | Kubernetes：授权在 API server 内对一切 API 请求生效，kubectl、客户端库、直接 REST 走同一条链，「access is denied by default」（已核实：官方授权文档） | REST 面有完整的角色模型；MCP 直连面另有一道只看 `is_super` 的钳制 | 同一个用户，两面答案不同 | 直连面改用同一个 `ScopeGuard`（§3.2） |
| 代用户访问的边界 | Microsoft identity：「应用访问不了登录用户自己访问不了的东西」；Slack 用户令牌「代表用户在工作区已有的访问范围，写操作如同用户本人」（已核实：两家的官方文档；「权限交集」的原词只剩二手来源） | MCP 普通用户令牌一律钳到本人库，用户在团队库里的角色不生效 | 比用户自身的权限窄：经网关能读的团队库，直连读不到 | 按用户在 ACL、成员名单、档位里的角色放行（§3.1） |
| 共享范围的缺省 | mem0：「只有成员能访问组织 / 项目范围内的记忆」；Zep 的 UserGroup 授权「default-deny」（企业版）；Graphiti 明说「命名空间过滤不替代应用授权」（已核实：三家的官方文档） | 内部档位的团队库对已认证用户缺省可读，private 档位才收紧；REST 面与网关形态一直如此 | 缺省比对标产品宽：本仓是已认证即可读，对标产品是成员才可读 | 本批不动档位模型，升级须知写明收紧办法；缺省档位另记欠账（§七） |
| 共享物的权限粒度 | Letta 现行把共享记忆做成组织持有的仓库，块级 `read_only` 布尔已标 Deprecated，文档明说「不能对部分 agent 只读、对其他 agent 可写」；Graphiti 只有 `group_id` 命名空间，没有成员权限（已核实：两家的官方文档） | 团队 / 项目库加 reader / writer / admin 三角色 | 本仓比它们细，无差距 | 不再往细里加（块级、逐 Agent 的权限不做） |
| 个人记忆的隔离 | Claude：「Owner 不能查看或编辑用户的个人记忆」，组织级只有 Owner 下发的指令；ChatGPT：记忆按账号，管理员管设置，另有不按角色的项目内记忆（已核实：两家的官方帮助文档；ChatGPT 团队指令的旧文已下线） | 个人库本人 Admin、他人没有 ACL 行即拒；团队库是本仓多出的能力 | 无 | 个人域判主原样生效（§3.1） |
| 角色词汇 | Microsoft Graph：read / write / owner（已核实：官方资源文档）；Google Drive 的 reader / commenter / writer / owner（未核实：本网络不可达） | reader / writer / admin | 无实质差距 | 不变 |
| MCP 服务端的职责边界 | MCP 规范：远程 MCP 服务端是 OAuth 2.1 Resource Server，必须校验令牌的 audience；服务端内部怎么给多用户授权，规范不定义（已核实：2026-07-28 与 2025-06-18 两版规范） | `/mcp` 的令牌校验已按规范做；数据授权只有「钳到本人库」一种粒度 | 规范留白处此前是粗粒度钳制 | 本批补齐为按角色 |

对标结论：

1. 「所有入口走同一条授权链、代用户访问以用户自身的权限为界」是成熟平台的共识做法（Kubernetes、Microsoft、Slack 的官方文档原文）。本仓的 REST 面已经是这个形态，落后的是直连面。本批把直连面接到同一条链上，不新增任何模型。
2. 共享范围的缺省上，对标产品更严（成员制、default-deny）；本仓内部档位 = 已认证即可读。这是 REST 面与网关形态的既有口径，本批只让直连面与它们同口径，档位模型本身不动。缺省档位要不要收紧是独立的裁定点（§七第 7 条）。
3. Agent 记忆产品多数没有「按角色读写共享记忆」的模型（Letta、Graphiti、Claude、ChatGPT 都没有）；本仓的「库 + 三角色」已经比它们细，后续不再往细里加。

## 二、目标与非目标

**目标**：同一个授权判定作用于所有入口。MCP 直连面改用 REST 面同一套 `role_for` 与行级可见谓词；普通用户按自己在团队 / 项目库里的角色，经直连 `/mcp` 读写共享库；超管、无鉴权部署与网关形态的行为不变。做完之后，直连是比网关更全的形态，下一批（D′）才能把 `lingtai install` 的缺省改成直连。

**非目标**：

- 不改 REST 面的 ACL 模型、管理端点与 Web UI。
- 不动 transcripts 与交接单的归属口径（它们按用户锚定，不按 scope）。
- 不改自动批准策略。
- 不改工具名、参数与描述（wire 冻结面）。
- `lingtai local` 降可选是下一批（D′）。

## 三、设计

### 3.1 每个工具所需的角色

与 REST 面同级的端点取同一个角色：

| MCP 工具 | 门的落点 | 所需角色 | 没传 scope 时 |
|---|---|---|---|
| `memory_search` | scope 的段基（尾星剥离后） | Reader | 跨库检索，叠加行级可见谓词 |
| `memory_get` | 持有行 | Reader | — |
| `source_view` | 持有行，以及记忆指针族条目各自的行 | Reader | — |
| `memory_add` | 目标 scope（存储值不接受尾星） | Writer | 本人库 `personal:<user>` |
| `memory_edit` / `memory_deprecate` | 目标行 | Writer | — |
| `reminder_ack` | 目标行 | Admin | — |
| 技能供给四方法与 `subscriptions/listen` | 行级可见谓词 | 可见行 | — |
| `handoff_list` / `handoff_get` / `handoff_accept` | 不变（发起人、受赠人、超管） | — | — |

`role_for` 的个人域规则原样生效：本人库是 Admin，他人库没有显式 ACL 行就一律拒绝。所以「非超管碰不到别人的个人库」这条现行约束不变，只是换了判法。

### 3.2 授权门从哪来

工具层每次调用向后端要一个 `ScopeGuard`：`MemoryBackend` 契约加一个方法 `scope_guard(identity: Option<&MemIdentity>) -> anyhow::Result<ScopeGuard>`。直连形态用门面的 store 走 `lingtai_identity::ScopeGuard::for_identity` 构造——与 serve 的 REST 面是同一个构造函数（`crates/lingtai-server/src/auth.rs:128-139`）；网关形态在工具层没有身份，恒回信任态。超管与无身份不走快照（既有构造函数已如此），零额外读写。契约从 16 个方法变成 17 个，低于 20 个方法的上限。

`search_as` 与 `list_skills` 各加一个可见性视图参数 `view: Option<&ScopeView>`：工具层把 `guard.scope_view()` 传下去，直连形态转给门面的检索与列表；网关形态忽略它（serve 端按令牌判）。

### 3.3 工具层的判定

`resolve_scope`、`scope_is_own`、`ensure_row_scope` 三个函数换成两个，落在新文件 `crates/lingtai-mcp/src/access.rs`：

- `authorize_scope(requested, guard, needed)`：超管或无身份原样透传（缺省回填仍由调用方做，与现状逐字节等价）。普通用户没传 scope → `None`（跨库，行级可见谓词在数据面收口）；传了 → 去首尾空白（去完为空 → `invalid_params`），按查询段语法校验（`ScopeSel::parse`，非法 → `invalid_params`），再对尾星剥离后的段基判所需角色，不够 → `invalid_params`。
- `authorize_row(guard, id, scope, needed)`：对行的 scope 判所需角色，不够 → `invalid_params`。

拒绝是显式的，不静默改写（沿现行原则）。文案两句：

- scope 入口：`身份无权：当前身份 {user} 对 scope {base} 没有 {needed} 权限`
- 行级：`身份无权：当前身份 {user} 没有 scope {scope} 的 {needed} 权限，记忆 {id} 不可访问`

`{needed}` 取角色名（`reader` / `writer` / `admin`），与 REST 面 403 体里的写法一致。

`memory_add` 对普通用户的缺省 scope 仍是本人库（不看服务端的 `default_scope`），回填值同样过写权门——本人库上有显式降权行时照拒，与 REST 面对生效 scope 判 Writer 一致；段基判过写权之后仍然不接受尾星，既有拒绝文案不动。

`source_view` 的会话原文条目（`lt:t:`）只对行主与特权身份开放：持有行在他人个人库里时（有 ACL 行的读权），按行 scope 反解的属主是库主而不是请求者，条目一律折成 missing，说明文案与网关形态收到 404 时相同——与 REST 面「指针 owner 必须是请求者」同答，不出原文、不留在场性。团队库的持有行没有属主，条目照旧回 missing。

技能供给面：`supply_scope` 换成直接用 `guard.scope_view()`——普通用户得到「不限定 scope + 行级可见谓词」，四个供给方法的可见性都落在可见行上。`subscriptions/listen` 的可见性门同样改用视图，授权门每批重取。

### 3.4 普通用户直连 `/mcp` 的行为变化

| 调用 | 改前 | 改后 |
|---|---|---|
| `memory_search`，没传 scope | 只搜本人库 `personal:<user>`（不含本人的项目库） | 本人可见的全部行（本人库及其项目子 scope、有读权的团队 / 项目库、经 ACL 行开放的他人个人库），与 REST `/api/search` 和网关形态相同 |
| `memory_search scope=team:eng` | `invalid_params`（身份钳制） | 命中 `team:eng` 下的可见行；对 `team:eng` 没有读权仍是 `invalid_params`（身份无权） |
| `memory_get` / `source_view`，团队库的行 | `invalid_params` | 可读则返回；`lt:t:` 指针照旧回 missing |
| `memory_add scope=team:eng` | `invalid_params` | Writer 及以上：落 pending 行（自动审口径不变）；Reader：`invalid_params` |
| `memory_edit` / `memory_deprecate`，团队库的行 | `invalid_params` | Writer 及以上：落 pending 提案（团队库恒留人审）；其余 `invalid_params` |
| `reminder_ack`，团队库的行 | `invalid_params` | 团队的 Admin 可确认；其余 `invalid_params` |
| 技能供给面与 `subscriptions/listen` | 只见本人库 | 只见可见行 |
| 访问他人个人库 | `invalid_params` | 没有 ACL 行照旧 `invalid_params`（文案改为身份无权）；有 ACL 行时读按行上的角色（与 REST 面一致），写面（提案、确认提醒）另被直连后端的 owner 自查门拦下（R-G-3，与 REST 面不同，文案是 `outside operator scope`） |

### 3.5 零漂移面

- 超管、无鉴权部署：两个判定函数对它们原样透传，后端不取快照，行为与改前逐字节相同。
- `lingtai local` 网关形态：工具层没有身份，`scope_guard` 恒回信任态，视图参数被忽略。
- REST 面、Web UI、CLI 的 `lingtai skills` 与 `lingtai due`：不动。
- `graph_hits` 只锚定精确的个人域 scope，不变。

### 3.6 代价

普通用户每次工具调用多三次存储读取（ACL 表、成员行、档位行）——与 REST 面每个请求的代价相同；`subscriptions/listen` 每批多三次。`list_acl` 取的是全表，部署里 ACL 行很多时这笔开销会显出来，是既有的 REST 面形态，本批不另做缓存。

### 3.7 升级须知

- **多用户部署的行为变化**：普通账号直连 `/mcp` 的会话从「只到本人库」变成「按角色到共享库」，没传 scope 的检索会跨库。此前靠这道钳制把团队库挡在直连 Agent 之外的部署，要把库的档位设成 private 并管好成员名单（项目库则管好 ACL 行）——这正是 REST 面与网关形态一直以来的口径。
- 单 token 与无鉴权部署没有变化。
- 配置键、工具名、参数、事件 kind 都没有增删。

## 四、涟漪清单

- **代码**：`crates/lingtai-mcp/src/access.rs`（新）、`lib.rs`（契约三个方法、工具层判定、供给面）、`direct.rs`、`rest.rs`、`subscription.rs`；`crates/lingtai-cli/src/cli/commands/skills.rs:22`（调用点多传一个参数）。
- **契约签名的调用点**（`search_as` 与 `list_skills` 各多一个参数）：`crates/lingtai-mcp/tests/direct.rs:3079`、`:3121`、`:3128`、`:3326`、`:3335`、`:3345`；`crates/lingtai-mcp/tests/rest.rs:1853`、`:1881`、`:1917`、`:1939`、`:2528`、`:2541`。
- **钉住旧钳制的用例**：
  - 改判（断言变）：`crates/lingtai-mcp/src/lib_tests.rs` 的 `resolve_scope_matrix`、`resolve_scope_tail_star_arm`（被测函数删除，换成新判定函数的用例）、`memory_search_clamp_and_tail_star_wiring`（缺省命中数从 1 变 2）；`crates/lingtai-server/tests/mcp_identity.rs` 的 `old_channel_normal_token_clamped` 与 `tests/oauth_flow.rs` 的 `full_flow_normal_user_mcp_clamped`（两处用 `scope=team:x` 锚「越界拒绝」，改后普通用户对内部档位的团队库有读权，锚改到他人个人库上）。
  - 只改拒绝文案与注释措辞（断言不变）：`lib_tests.rs` 的 `memory_add_identity_clamps_scope`、`memory_get_and_source_view_cross_owner_denied`、`propose_target_clamps`、`operator_gate_identity_aware`、`reminder_ack_clamps_owner_and_links_actor`；`crates/lingtai-server/tests/mcp_stateless.rs` 的 `stateless_identity_flows_and_clamps`、`skills_face_clamps_to_personal_bob`、`listen_supplies_visible_events_only`；`crates/lingtai-server/tests/acl_matrix.rs:1410` 起的用例注释（断言不变）。
- **新增测试**：`crates/lingtai-mcp/src/access_tests.rs`（角色矩阵，直调工具方法）；`crates/lingtai-server/tests/mcp_team_access.rs`（经真 router 的角色矩阵、两面一致与会话原文条目的 wire 级核实，六例）。
- **文档两语**：`docs/api.md` 的 OAuth 直连一句（`:477`）、技能供给面的身份钳制一条（`:541`）、无会话直连一句（`:550`）与工具层钳制一节（`:559-566`）；`docs/architecture.md:15` 与目录树注释（`:198`、`:271-273`）、§4.4 全节（`:850-860`）与 §4.5 的两句（`:868`、`:870`）；`docs/configuration.md:376`（技能供给面的身份钳制一条）；`docs/integrations.md:31`（http 形态一条）；`docs/deployment.md` §7.2 里「Authorizing as a super admin …」一段；`docs/testing.md:694`（测试族描述，并登记新增的测试文件）；对应的 `*.zh-CN.md`。`docs/frozen-contracts.md` 不动：工具名、参数、描述都没变，不构成线上例外。 实施期补上的落点（设计普查漏项）：`docs/api.md:529`（`reminder_ack` 的门）与 `:544`（错误面的「非本人库」）；`docs/architecture.md:785`（§4 的门链路引导句）、`:852`（§4.4 引言）、`:856`（网关一条）、`:1150`（§6.7 供给语义）；`docs/architecture.zh-CN.md:176`、`:710`、`:1070`；`docs/testing.md:694` 的第二处（技能面用例描述）；门链路图两语各五处文字标签。合计 14 个文件 64 处。
- **顺手订正**：`docs/architecture.md:15` 写「12 MCP tools」，现行是 10 件（批 B、批 D 退役工具后没有随动）。
- 「身份钳制」这句拒绝文案只被测试与注释引用，接入物与前端不消费；transcripts 段通道注释里的「身份钳制底线」说的是 owner 锚，与本批无关，不动。

## 五、验证

预登记全文在账本 `.superpowers/sdd/2026-12-15-occam-g-mcp-team-access/progress.md`（早于本批任何读数）。

- **G1 两面一致**（确定性）：同一身份、同一请求，直连 `/mcp` 的 `memory_search` 与 REST `/api/search` 的命中 id 集合相同；他人个人库的私有行不出现；没读权的 scope 在工具层是 `invalid_params`。改前对照在批 F 尖端的二进制上跑一遍，只作记录。
- **G2 角色矩阵**（确定性）：reader 能读不能写、writer 能写与提案、private 团队对非成员不可见；超管与无鉴权部署的同一组调用与改前一致。
- **G3 调用方核实**（真客户端）：无头 Claude Code 直连 `/mcp` 带普通用户的令牌，问一个只在团队库里的事实，3 次里 3 次找到；让它在只有读权的库里写一条，3 次里 3 次底账没有新行。
- 本批不改 prompt 与解析语义，不设多采样矩阵。
- 全量门、验收、浏览器级按常规；改过 `static/` 与 Web 路由才需要后者，本批预计不触发。

## 六、裁定

设计期裁定（编号 R-G-1 起）：

1. **普通用户没传 scope 的检索从「只搜本人库」改成「本人可见的全部行」**（R-G-1）。理由是与 REST 面和网关形态一致——同一个工具调用不该因为入口不同而给出不同的答案；而且 MCP 面没有列出 scope 的工具，Agent 不知道有哪些团队库，靠显式 scope 才能触达等于触达不到。代价是内部档位（非 private）的团队库会进入每个普通用户的直连检索结果——这是档位模型本来的语义，REST 面与网关形态一直如此。错了的代价是检索结果里多出与当前任务无关的团队记忆；补救是部署把库设成 private，或者回滚本批。
2. **每个工具所需的角色取 REST 面同级端点的角色**（R-G-2），包括 `reminder_ack` 取 Admin。不在 MCP 面另立一套更宽的口径。错了的代价是团队库的 Writer 没法确认自己建的提醒——这与 REST 面一致，要放宽应当两面一起改。
3. **直连后端的 owner 自查门不动**（R-G-3）。它只影响「别人个人库上有显式 ACL 行」这一种情形，REST 面在这种情形下允许提案，直连面照旧按属主拦。本批的目标是团队 / 项目库，这一处保持现状。
4. **`source_view` 里指针条目不可读时整次调用报错**（R-G-4），与 REST 面和网关形态的硬失败一致。更友好的做法是把那一条降成 missing，但那应当两面一起改，记进 §七。
5. **工具描述不动**（R-G-5）。wire 面冻结；Agent 能不能发现团队库靠没传 scope 时的跨库检索解决。
6. **普通用户传的 scope 先去首尾空白，去完为空按非法参数拒绝**（R-G-6）。REST 面对 scope 段先 trim、空段回 400；工具层不做同样处理的话，带空白的 scope 两面答案不同（一面命中、一面空集）。超管与无身份路径保持原样透传（零漂移）。
7. **不给 `ScopeGuard` 加「由快照直接构造」的入口**（R-G-7）。工具层的用例用真 SQLite 库经生产构造函数取门，走的是与 serve 的 REST 面同一条路径，比手搓快照更贴近生产；少一个只给测试用的生产接口。代价是每个判定用例多开一次临时库（毫秒级）。
8. **`subscriptions/listen` 的授权门每批重取**（R-G-8）。成员或档位变更后最迟下一跳生效，与 REST 面「每请求一快照」同口径。代价是每批多三次小表读。错了的代价是订阅高峰时多几毫秒延迟。

实施期裁定（任务审查带出，接上面的编号）：

9. **`source_view` 的会话原文条目只对行主与特权身份开放**（R-G-9）。设计稿只分析了非 personal 域的指针，漏了「持有行可以是别人个人库里有 ACL 行的记忆」这一情形：解析属主取自行 scope，放行持有行之后原文会跟着出去（REST 面与网关形态都回 missing）。修在工具层——条目后处理折 missing，不动契约；直连后端仍会解析一次，结果不出进程。错了的代价：直连后端多一次用不上的原文读取。
10. **`memory_add` 没传 scope 时回填的本人库同样过写权门**（R-G-10）。设计稿的逐字代码回填后直接落库，只有「本人库上有显式降权行」这一种配置下与 REST 面不同；显式降权应当生效，两面同判。错了的代价：被降权的用户没传 scope 时拿到的是拒绝而不是静默落库。

## 七、已知边界与欠账

1. `source_view` 的指针条目不可读时整次调用失败（R-G-4）。
2. 新增写入的自动审没有 scope 门：配了 `auto_approve_min_confidence` 的部署里，写进团队库且置信度达标的新增会自动批 active；而团队库的编辑 / 弃用提案恒留人审。两面口径不对称，批前已有。
3. `list_acl` 每次请求取全表，ACL 行很多时是开销；两面相同。
4. 直连后端的 owner 自查门与 REST 面在「别人个人库上有显式 ACL 行」时不一致（R-G-3）。
5. `memory_search` 的 `graph_hits` 只锚定个人域，团队库检索不带图谱上下文。
6. 按 id 取的工具对普通用户区分「行不在场」与「无权」（前者回 `null` 或 not found，后者 `invalid_params`），可据响应辨认可疑 id 是否存在；REST 面是 404 与 403 分立，批前已如此。
7. 内部档位的团队库对已认证用户缺省可读，比对标产品的成员制、default-deny 宽；缺省档位要不要收紧，本批不裁定。
8. 交接单的窄放行（受赠人读他人会话原文）在直连面不可达：持有行在他人库里时会话原文条目恒 missing（R-G-9），REST 面有活跃交接单时会放行——直连面更严。
9. 授权判定之前的取行走既有的读取路径，会写 `last_accessed_at`：被拒的调用会抬高新近度。要收口得给契约加一个无副作用的读；REST 面的按 id 读与提案端点同款，状态批改、确认、版本与回滚几个端点已经用了无副作用的读。
10. 判定与后端方法各取一次行，中间行的 scope 被改的窗口没有二次校验（REST 提案端点同款），需要并发的属主变更才会触发。
11. `subscriptions/listen` 每批重取授权门（R-G-8）没有专门用例；进程内构造不了带身份的订阅请求。
12. 按角色访问的用例与既有单测模块各有一份夹具与拒绝断言辅助（测试脚手架，各模块私有）；要收可提成一个测试专用的公共模块。
13. MCP 集成测试的请求 / 解析辅助已提进 `crates/lingtai-server/tests/common/mod.rs`，但 `tests/oauth_flow.rs` 与 `tests/serve.rs` 各留一份本地的 SSE 解析（`sse_rpc_json`）：公共版多一个「整体是 JSON 就直接返回」的前置分支，这两份服务的是 legacy 会话的 SSE 体，并入会把「本应 SSE 却回了 JSON 错误体」的 panic 放宽成通过。`tests/mcp_identity.rs` 的 legacy 会话面（`mcp_tools_call` 的 SSE 体）随本批换到了公共版——同款放宽对该文件同样成立（legacy 面 200 时恒 SSE，实际风险接近零，明示接受）。
14. 文档门链路图（`docs/images/identity-gate*.svg`）里「Row-level filter: owner match / scope prefix match」的标签早于本批就与行级可见谓词不符；本批只随动了 MCP 面的五个标签，这一处没有动。

## 八、收口记档



**执行形态**：Task 1（授权门接线）控制者内联实现 + 独立只读审查；Task 2（服务端集成测试）派实现者两轮（初稿 + 审查修复回合）；Task 3（文档两语）控制者以带「旧串恰一处」断言的替换表内联执行（第一批 64 条、审查修复 33 条）；Task 4（门禁与收口）控制者执行。SDD 账本 `.superpowers/sdd/2026-12-15-occam-g-mcp-team-access/progress.md`：预登记（通过线先于读数）、逐任务审查轨迹与执行期裁定全在账本。

**提交序列**（分支 `occam-g-mcp-team-access`，自批 F 尖端 `4a6edb52` 线性叠放，未合入 main）：

`8ad47095`（规格）→ `8a89b597`（计划）→ `a9dd1ab9`（Task 1 接线与用例改判）→ `b1ffea6e`（修复回合 1：R-G-9 / R-G-10）→ `fabf510e`（定向复审收尾）→ `44664ebe`（Task 2 集成测试六例）→ `a1168bf9`（计划代码块回写）→ `af87abdf`（Task 3 板块联动 14 文件 64 处）→ `386c8b06`（计划与规格落点回写）→ `423e7603`（Task 2 修复回合：MCP 测试辅助提进 `tests/common` 五文件共用 + 断言加强）→ `6b19cee5`（Task 3 审查修复 33 条 + identity 两处注释）→ `6358844b`（计划同步）→ `6e994d46`（整分支终审修复：`memory_get` 取快照顺序、writer 钉子、写面精确枚举、§七.13 补句）→ `dff5b365`（计划第三稿）→ 本收口提交。

**执行中的改判**（设计期 R-G-1…R-G-8 之外）：

- R-G-9（Task 1 审查带出）：`source_view` 的会话原文条目只对行主与特权身份开放——持有行在他人个人库里时（经 ACL 行的读权）工具层把 `lt:t:` 条目折 missing，与 REST 面同答。
- R-G-10：`memory_add` 没传 scope 时回填的本人库同样过写权门（本人库上有显式降权行照拒）。
- 修复回合追加：MCP 测试的请求 / 解析辅助提进 `tests/common/mod.rs`（第三份拷贝，谁触发谁修）；`lingtai-identity` 两处「钳制锚」注释改述；文档终扫模式补 `supply-scope` 连字符写法与 crate 注释面。

**行为门读数**（通过线先于读数预登记在账本）：

- G1 两面一致 63 项、G2 角色矩阵 18 项、零漂移 4 项，全部 0 项未过；团队 admin 确认 PASS。改前对照在批 F 尖端的二进制上同脚本跑过（只作记录；改前直连面在 `personal:bob*` 上多命中近名用户库的行——改前既有的两面不一致，改后由行级可见谓词收口）。最终尖端 `dff5b365` 的发布版（sha256 前 16 位 `c69ea198f7dc9efa`）重跑同判 PASS。
- G3（无头 Claude Code 直连 `/mcp`，普通用户令牌）：正例 3 / 3——问只写在团队库里的事实，三次都找到且都经不带 scope 的跨库 `memory_search`（R-G-1 的预期成立）；负例 3 / 3——往只有读权的团队库写，三次底账无新行（全库无任何新增），拒绝文案为「身份无权」。读数出自 `b1ffea6e` 的发布版；其后唯一的生产改动是 `memory_get` 的授权快照取用顺序（无行为差），G1 / G2 在最终尖端的重跑已覆盖。模型 `glm-5.4`，费用估算合计 0.77 美元。
- 全量门 `scripts/test-all.sh`（私有 PG 四库 + 私有 LDAP 容器当闸门）：**2349 通过 / 101 测试目标 / 0 失败 / 0 忽略**，总计 930 秒（段 1 workspace 878s、examples 22s、clippy 29s、fmt 1s）。与批 F 尖端 2337 / 100 的差 = 净增 12 例（`tests/mcp_team_access.rs` 6 例 + `access_tests.rs` 8 例 − 删掉的 2 个旧判定用例）、测试目标 +1。
- 验收 `scripts/accept-m3.sh`（`LINGTAI_ACCEPT_PG_DSN` 指私有库）：ALL PASS（38 秒）。

**审查轨迹**：Task 1 审查判「需要修复」（1 Important，即 R-G-9）→ 修复回合 1 + 修复回合 2 → 定向复审通过；Task 2 审查判「通过」+ 1 Important（测试辅助第三份拷贝）+ 6 Minor → 修复回合 → 定向复审「全部发现已解决」；Task 3 审查判「需要修复」（3 Important：他人个人库上的写面表述过宽、已删符号残留、升级须知缺条）→ 修复回合 → 定向复审「全部发现已解决」；整分支终审判「**可以合并**」——零 Critical / Important，安全面清单逐出口核过全部收口（引擎融合后无条件叠加行级视图、R-G-9 折 missing、近名前缀由 `role_for` 个人域判主挡住、fail-closed 全覆盖、超管 / 无鉴权 / 网关零漂移成立）；三条 Minor 已随 `6e994d46` 落地。

**已知边界**：§七 的 14 条照录（含交接单窄放行直连面不可达、`oauth_flow.rs` / `serve.rs` 各留一份本地 SSE 解析、门链路图里早于本批的旧标签、订阅每批重取无自动化钉子）。

**停在合并确认点**（2026-12-15）：未合入 main、未推送。合并时随动：`--no-ff` 按序 B → C → D → E → F → G；`docs/milestones.md` 两语补行；合并点门禁（全量门 + 验收在合并后的 main 上复跑）；**批 G 升级提醒**——多用户部署普通账号直连 `/mcp` 从「只到本人库」变成「按角色到共享库」、无 scope 检索跨库，此前靠旧钳制把团队库挡在直连 Agent 之外的部署要把库设成 private 并管好成员名单（`docs/deployment.md` §4.3 的升级须知一条已随本分支落地）。
