# M78：operator 门身份感知根治——mem_edit/deprecate/feedback 三工具本人库可用 设计 spec（精简）

- **日期**：2026-11-28；**领取**：M76 终审 F-1 根治项（用户「继续」语境推进我方推荐项）；监督会话
- **基点**：main 2f348ee；**量级**：小（单任务——trait 三缺省法+Direct 三覆写+工具层三接线+测试+文档回改）
- **依据**：M76 终审 F-1 修复指引（「direct.rs 三法身份感知门，capture_with_owner 同款模式」）；M76 spec R-M76-7 递延项「提案门 actor 身份联动」的 operator 面收口。

## §0 裁定

| # | 裁定 | 依据 |
|---|---|---|
| R-M78-1 | **trait `MemoryBackend` 加三缺省法**：`propose_edit_as(target_id, patch, operator: Option<&str>)` / `propose_deprecate_as(target_id, reason, operator)` / `feedback_as(memory_id, signal, query, operator)`——缺省实现弃 operator 委托既有三法（**RestBackend 零改动零漂移**；沿 T2 capture_with_owner 先例） | 参数传递是唯一身份通道（backend 是会话无关共享 Arc，身份不可驻留） |
| R-M78-2 | **DirectBackend 覆写三法**：`effective_owner = operator.unwrap_or(&self.owner)`——`ensure_operator_scope` 判定用 effective_owner（身份在场时身份优先，缺省配置 owner 现状）。team/project 放行语义不变（trusted-operator） | F-1 缺口闭合：非超管 sub 对 personal:<sub> 行三工具通过 |
| R-M78-3 | **工具层接线**：lib.rs mem_edit/mem_deprecate/mem_feedback 从 IdentityPart 取 operator——非超管 → `Some(user)`；超管/None → `None`（配置 owner 现状）。提案 actor 仍恒 "agent"（M76 语义不变——actor 联动是另一递延面） | 身份感知只动门判定不动审计链 |
| R-M78-4 | **零漂移**：无身份（网关/direct 单测/无鉴权）与超管路径逐字节现状；既有测试照绿 | 配置门控铁则 |
| R-M78-5 | **文档回改**：M76 F-1 清偿补的四文件边界句（api/architecture 双语）更新为根治语义——「另受 M51 配置 owner 门……递延」句改为「M78 起身份感知：非超管按会话身份判，default_user 未对齐不再阻断本人库」 | 文档跟行为 |

## §1 问题

M76 终审 F-1：非超管直连的 mem_edit/mem_deprecate/mem_feedback 三工具，在缺省部署（[dream] default_user 未与账号对齐）下对**本人库**目标行被 M51 配置 owner 自查门拒（"outside operator scope"）——「被钳制可用」对 3/8 工具不成立，与 local 网关（REST Writer ACL 可提案）两形态不一致。

## §2 测试设计

1. `operator_gate_identity_aware`（direct 集成）：配置 owner="default" 下，非超管 bob 身份对 personal:bob 行：edit 提案 ✓/deprecate 提案 ✓/feedback ✓（F-1 缺口闭合锚）；对 personal:alice 行三工具全拒（越界不变）。
2. 现状锚：无身份（None）对 personal:default ✓/personal:bob 拒（配置门原样）；超管自由。
3. e2e（serve 直连，mcp_identity.rs 补一臂）：普通用户 JWT → mem_edit 本人行提案成功（default_user 未对齐部署形态）。
4. 既有测试照绿（三 trait 缺省法委托路径 RestBackend 零改动验证）。

## §3 边界

提案 actor 身份联动（actor=会话用户名而非恒 "agent"）仍递延（R-M76-7 余项）；team/project 的 operator 语义不变。
