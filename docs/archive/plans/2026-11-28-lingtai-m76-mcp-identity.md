# M76：MCP 工具层身份贯穿 实现计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** MemIdentity 经 rmcp extensions 贯穿八工具——非超管 scope/owner 服务端钳制，M9-T4 门退役，普通用户 JWT/token 直连 /mcp 权限闭环。

**Architecture:** lingtai-mcp 定义 MemIdentity+容缺提取器 IdentityPart（手写 FromContextPart，None=自由零漂移）；scope 解析单点身份感知（非超管显式拒绝非 personal:<sub>）；serve auth_mw 双插身份+移除 /mcp 403 门。

**Tech Stack:** rmcp 0.6.4 既有（FromContextPart/ToolCallContext 已探明 pub）；零新依赖。

**Spec:** `docs/archive/specs/2026-11-28-lingtai-m76-mcp-identity-design.md`（R-M76-1..7 裁定权威）

## Global Constraints

- **零漂移铁则**：IdentityPart None 路径=现状代码路径；无鉴权/超管/网关行为逐字节不变；既有测试除 R-M76-4 列明断言组外不改照绿（spec R-M76-6）。
- **MCP wire 零变化**：IdentityPart 非 wire 参数，工具 schema 不变（spec §3）。
- **语言铁则**：注释全中文；术语标识符原文。
- **M9-T4 断言组退役清单**（唯一可改既有测试）：oauth_flow.rs 的 `full_flow_normal_user_403_on_mcp`（403→可用+钳制）与 `super_jwt_passes_mcp_gate` 的 403 反例断言语义（超管仍非 403，普通从 403 变可用）；auth 层如有 /mcp 门直接单测同批。
- **rmcp 混参风险前置**：T1 首步 PoC（单工具编译+调用验证）再铺量。

---

### Task 1: MemIdentity + IdentityPart 容缺提取器 + resolve_scope + 单工具 PoC

**Files:**
- Modify: `crates/lingtai-mcp/src/lib.rs`（MemIdentity/IdentityPart/resolve_scope + mem_search 接线）
- Test: lib.rs `#[cfg(test)]`

**Interfaces（Produces，后续任务依赖）:**
- `pub struct MemIdentity { pub user: String, pub is_super: bool }`（derive Clone/Debug/PartialEq）
- `pub struct IdentityPart(pub Option<MemIdentity>)`；`impl<S> rmcp::handler::server::common::FromContextPart<rmcp::handler::server::tool::ToolCallContext<'_, S>> for IdentityPart`——提取链：`context.as_request_context().extensions.get::<http::request::Parts>()` → `parts.extensions.get::<MemIdentity>().cloned()` → 全链缺失 `Ok(IdentityPart(None))` **恒不 Err**（http crate 依赖：rmcp 重导出 `rmcp::transport::...`？——实现者验证 `http` 类型来源，rmcp 0.6.4 重导出 http 或 Cargo 已有 http 依赖——serve 有，mcp 查 Cargo.toml，缺则加 `http` workspace 依赖〔零新第三方——http 是 axum/tower 底层已牵〕）
- `pub fn resolve_scope(requested: Option<String>, default_scope: &str, identity: &IdentityPart) -> Result<String, String>`（Err=中文工具错误文案含「身份钳制：仅可访问 personal:<sub>」与被拒 scope 值）
- mem_search 签名加 `identity: IdentityPart`；scope 解析改 `resolve_scope(p.scope.as_deref().map(str::to_string), &self.default_scope, &identity)`

- [ ] Step 1: **PoC 编译验证**（混参形态）——mem_search 单工具加参数+IdentityPart 定义+最小 FromContextPart impl，`cargo build -p lingtai-mcp` 过即通路成立（不过则回报形态偏差，裁定调整）
- [ ] Step 2: 失败测试：IdentityPart 提取（有/无）；resolve_scope 15 臂矩阵（身份三态×scope 五态）
- [ ] Step 3: 实现转绿 + 既有 mem_search 测试照绿（None 路径零漂移）
- [ ] Step 4: Commit `feat(m76): MemIdentity+IdentityPart 容缺提取器+resolve_scope 钳制单点+mem_search PoC 接线`

### Task 2: 八工具全量接线 + owner 钳制 + direct 集成矩阵

**Files:** `crates/lingtai-mcp/src/lib.rs`（余七工具）+ `crates/lingtai-mcp/tests/`（新 mcp_identity_direct.rs）

**Consumes:** T1 三接口。
**要点:** mem_capture owner 非超管强制 sub（声明值忽略+注释记审计递延）；mem_get/mem_source 指针 owner 门吃 scope 钳制结果；mem_add/mem_edit/mem_deprecate/mem_feedback scope 全走 resolve_scope；**mem_search 已 PoC 不动**。direct 集成测试：注入 MemIdentity 场景（direct backend 直调工具层——查 lingtai-mcp 既有 direct 测试形态复用）×钳制矩阵。
- [ ] TDD 红→绿→Commit `feat(m76): 八工具身份接线+owner 钳制+direct 集成矩阵`

### Task 3: serve 面——auth_mw 双插 + M9-T4 门退役 + e2e

**Files:** `crates/lingtai-serve/src/auth.rs`（双插+门移除）+ `crates/lingtai-serve/tests/oauth_flow.rs`（断言组改造）+ 新 `tests/mcp_identity.rs`

**Consumes:** T2 工具层钳制。
**要点:** auth_mw 三通道命中处与 JWT 命中处并插 `MemIdentity`（`req.extensions_mut().insert` AuthContext 旁同插——映射 user/is_super）；/mcp 非超管 403 块**删除**（注释记 M9-T4 退役引 M76）；e2e：普通 JWT 直连 initialize+mem_search（personal:<sub> 可用/跨 scope 工具错）+旧通道非超管 token 同钳制+超管自由；oauth_flow 两断言改造（R-M76-4 清单）；零漂移锚（无鉴权全工具自由）。
- [ ] TDD 红→绿→Commit `feat(m76): auth_mw 双插 MemIdentity+M9-T4 门退役+直连 e2e 钳制矩阵`

### Task 4: 文档滚动

**Files:** `docs/api.md`+`api.zh-CN.md`（/mcp 认证形态段：JWT/token 直连钳制语义+网关；M9-T4 退役注记）+ `docs/architecture.md`+`architecture.zh-CN.md`（§5 /mcp 直连 bullet 改写+OAuth 授权层 bullet 补「工具层身份贯穿（M76）」）+ CLAUDE.md（serve crate 行 MCP 描述补身份钳制一句；**计数零滚动**——路由/MCP 件数不变，核对无误改）

- [ ] 双语对照改写→计数核对（53/65 零变动确认）→Commit `docs(m76): /mcp 直连钳制语义+M9-T4 退役（双语）`

---

## 接口契约
T1 产 MemIdentity/IdentityPart/resolve_scope → T2/T3 消费；T2 产工具层钳制 → T3 e2e 断言；全程 sqlite 测试（无 PG 新面）；全量走 lingtai_m76 专用库组（惯例）。

## 风险
spec §4 表全量继承；T1 PoC 失败回退路径=宏形态调研（rmcp examples/tests 找混参先例）。
