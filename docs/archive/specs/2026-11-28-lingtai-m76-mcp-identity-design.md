# M76：MCP 工具层身份贯穿 + scope 钳制——普通用户直连 /mcp 权限闭环 设计 spec

- **日期**：2026-11-28；**领取**：M73 R-M73-8 递延池最大项（用户裁定开工——AskUserQuestion「M76 工具层身份贯穿（推荐）」）；监督会话
- **基点**：main 7974319；**量级**：大（八工具身份参数+scope 单点钳制+门解除+双形态测试矩阵）
- **业界参照**：mcp.mem0.ai（OAuth 用户→记忆空间隔离，client 不可跨空间声明）；MCP 规范 2025-06-18（server 应按授权身份约束工具行为）。**前置探查已明**（M73 时）：rmcp 0.6.4 `RequestContext.extensions` 透传 `http::request::Parts`（tower.rs:290-296 注入）——auth_mw 插入的 extensions 工具层可达；`FromContextPart`/`ToolCallContext` 均 pub，自定义提取器可行；**rmcp 无 `Option<Extension<T>>` 实现**（Extension 缺失=invalid_params 直接报错）——容缺提取器是必经之路。

## §0 裁定表（R-M76-N）

| # | 裁定 | 依据/成本 |
|---|---|---|
| R-M76-1 | **身份类型 `MemIdentity{user: String, is_super: bool}` 定义在 lingtai-mcp**（serve 依赖 mcp 方向不变）；serve 装配面（auth_mw JWT 命中处与三通道命中处）**同插** `MemIdentity` 进 extensions（与 AuthContext 并存——工具层取 mcp 类型，serve 内部继续用 AuthContext） | 依赖干净（mcp 不依赖 serve）；映射点单一 |
| R-M76-2 | **容缺提取器**：`pub struct IdentityPart(pub Option<MemIdentity>)` + 手写 `impl FromContextPart<ToolCallContext<...>> for IdentityPart`（extensions 里 Parts→MemIdentity 有则 Some/无则 **Ok(None)** 恒不报错）。**None = 自由（现状语义）**：无鉴权形态（无 auth_mw）/direct 单测（无 HTTP 面）/超管旧语义全走 None 路径；已鉴权形态 auth_mw 401 早退保证 MemIdentity 必在场——「已鉴权但无身份」路径不存在，设计自洽 | rmcp 无 Option 支持是硬约束；None=自由 是零漂移的前提 |
| R-M76-3 | **scope 钳制单点**：scope 解析点（各工具 `p.scope.or(default_scope)` 一带）改造为身份感知辅助函数 `resolve_scope(requested: Option<String>, default_scope: &str, identity: &IdentityPart) -> Result<String, ToolError>`：**非超管身份** → 显式传非 `personal:<sub>` scope（含缺省 default 非 personal）→ **工具错误**（文案明确「身份钳制：仅可访问 personal:<sub>」——不静默改写，防语义欺骗）；`personal:<sub>` 或缺省 → `personal:<sub>`。**超管/None** → 现状自由（requested.or(default)） | 静默钳制=client 以为查 team 实际查个人；显式拒绝语义诚实 |
| R-M76-4 | **M9-T4 门解除**：auth_mw 的 `path == "/mcp" && !ctx.is_super → 403` 移除——身份钳制护持下普通用户可入。**行为开放面**：旧通道非超管静态 token 直连从 403 变为可用（被钳制，与 JWT 同权）——M73 的 `super_jwt_passes_mcp_gate`/`full_flow_normal_user_403_on_mcp` 等 e2e 断言**须改**（403→可用+钳制断言）——这是 M9-T4 语义的正式退役，api/architecture 文档同步 | 门的存在理由（工具层无身份）已被本线根除 |
| R-M76-5 | **owner 钳制**：mem_capture 的 owner 参数（transcripts 归属）——非超管身份下强制 `owner = sub`（客户端声明忽略+审计记原值）；mem_source/mem_get 的指针 owner 门复用 scope 钳制结果（lt:t: 指针解析含 owner 段） | 跨租户原文直读不开放（M53 语义） |
| R-M76-6 | **零漂移**：无鉴权/超管直连/网关 rest 形态行为逐字节不变（IdentityPart None 路径=现状代码路径）；既有测试除 M9-T4 门断言组（R-M76-4 列明的开放面）外**不改照绿** | 配置门控铁则 |
| R-M76-7 | **递延**：team/project scope 的 MCP 精细 ACL（角色映射——REST 面 AclRow 模型下沉）、mem_edit/mem_deprecate 提案门的 actor 身份联动细化、同意页 scope 勾选面（client 请求特定 scope 的展示）、aud 严格校验（M73 遗留） | v1 personal 锁定已消除提权面；team ACL 需产品裁定 |

## §1 问题

M73 后 /mcp 直连仍超管专用（M9-T4 门）——OAuth 普通用户 JWT 撞 403，普通用户 MCP 只能走 local 网关（REST 转发）。远程托管形态的完整权限模型缺工具层身份：MemServer 的 scope 全由客户端声明（mem_search?scope=personal:alice 可跨库），放行任何非超管即提权。

## §2 方案

### 数据流（普通用户 JWT 直连）

```
MCP client ──Bearer JWT──→ auth_mw（验签→AuthContext{user, is_super:false}
                             + MemIdentity 并插 extensions）
  → /mcp 门：非超管放行（M9-T4 移除）
  → rmcp tower：Parts（含 extensions）注入 JSON-RPC request
  → 工具层：IdentityPart 提取 → Some(MemIdentity{sub, false})
  → resolve_scope：requested.team:xxx → 工具错误「身份钳制」
                  缺省/personal:<sub> → personal:<sub>
  → backend 调用（scope 恒个人库）
```

### 组件落点

| 组件 | 文件 | 说明 |
|---|---|---|
| MemIdentity + IdentityPart | `lingtai-mcp/src/lib.rs`（或新 identity.rs） | FromContextPart 手写（导出路径 `rmcp::handler::server::common`——实现者首步验证） |
| resolve_scope 辅助 | lib.rs（scope 解析各调用点旁） | Result 形态；八工具统一消费 |
| 八工具签名 | lib.rs 各 `#[tool]` 方法 | 加 `identity: IdentityPart` 参数（宏混参支持——Parameters<T> 与 FromContextPart 类型并存，rmcp tool.rs:215 impl_for 泛型证实） |
| owner 钳制 | mem_capture/指针族 | 非超管强制 sub |
| auth_mw 门移除+双插 | serve/src/auth.rs | MemIdentity 与 AuthContext 并插（三通道命中+JWT 命中两处） |
| e2e | serve/tests/oauth_flow.rs 改造+新 mcp_identity.rs | M9-T4 断言组退役+钳制矩阵 |
| 文档 | api/architecture 双语 | /mcp 认证形态改「JWT/超管 token 直连（钳制语义）+网关」；M9-T4 退役注记 |

### 测试设计（五组）

1. **IdentityPart 单元**：有 MemIdentity 提取 Some/无 Parts 无 MemIdentity → Ok(None)/恒不 Err。
2. **resolve_scope 矩阵**：非超管×{缺省, personal:<sub>, personal:other, team:x, project:x}×超管×同五态×None×同五态——15 臂。
3. **工具层钳制**（direct 集成，注入 identity）：mem_search 带 team scope 非超管→工具错误含「身份钳制」；缺省→结果恒 personal:<sub> 库；mem_capture owner 跨用户→强制 sub；超管/None→现状。
4. **e2e 直连**：普通用户 JWT initialize→mem_search personal:<sub> 200/跨 scope 工具错；旧通道非超管 token 直连→同钳制（新行为）；超管 token→自由（既有断言保留）。
5. **零漂移锚**：无鉴权 router 全工具自由；既有测试（除 R-M76-4 列明断言组）照绿。

## §3 边界与不做

R-M76-7 全清单；MCP wire 零变化（身份是服务端行为，工具 schema 不加参数——IdentityPart 非 wire 参数）；CLI 零变化；表/迁移零新增。

## §4 风险

| 风险 | 处置 |
|---|---|
| rmcp 宏混参形态偏差（Parameters+FromContextPart 并存） | T1 首步 PoC 单工具验证编译+调用，再铺八工具 |
| FromContextPart 导出路径变动 | 探查已证 0.6.4 pub；实现者首步编译验证 |
| 旧 e2e 断言组改造引入回归 | R-M76-4 列明断言清单逐条改+钳制断言补位；oauth_flow 全套复跑 |
| mem_edit 提案门 actor 与钳制身份错位 | 提案 actor 用钳制后身份；联动细化递延（R-M76-7） |
