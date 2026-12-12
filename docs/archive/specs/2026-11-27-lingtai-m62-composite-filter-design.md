# M62：复合过滤（T-2）——/api/search type/scope 多值 设计 spec

- **日期**：2026-11-27
- **领取**：T-2（backlog 第三梯队）；监督会话自领（M60 收口后续领）
- **基点**：main 60b245a
- **量级**：中小（core 三路过滤 Vec 化 + serve 参数解析 + 双后端等价矩阵）
- **业界参照**：Mem0 V2 filters（嵌套 AND/OR 谓词树）——本期取其主用件（字段内多值 IN），完整树递延（YAGNI：灵台无真实嵌套树用例驱动）

## §0 裁定表（R-M62-N）

| # | 裁定 | 依据/成本 |
|---|---|---|
| R-M62-1 | **wire**：`type`/`scope` 查询参数值支持逗号分隔多值（`type=insight,fact`、`scope=team/a,org/*`）；单值形态零漂移；空段（`a,,b`）→ 400 严格式（沿 R-FU-2 空参数口径）；REST-only（MCP wire 零变化，沿 explain/since 先例） | additive 参数值形态扩展，无新参数名 |
| R-M62-2 | **语义**：字段内多值 = OR（IN）；跨字段 = AND（现状不变）；scope 每段独立星语法（尾星前缀递归，段级 `ScopeSel::parse` 沿用） | 「复合过滤」的主用件 = 字段内组合；跨字段组合已由多参数并存承载 |
| R-M62-3 | **ACL**：多 scope 每段判 reader，**任一段 denied 即 403**（可见集 = 授权段并集——未授权段不得进任何召回/过滤） | 安全语义保守向：混合授权+未授权段的请求整只拒绝，不静默裁剪段 |
| R-M62-4 | **core**：`MemFilter.type_: Option<Vec<MemoryType>>`、`scope: Option<Vec<String>>`（两字段类型直改——诚实 IN 语义；全构造点编译器指路机械 vec 化）；`KnnFilter` 同步；tantivy collector / SQL（sqlite+pg）/ knn pre-filter 三路消费改 OR-of-list；dual_tests 补多值等价 case | 类型直改优于 additive 旁字段（旁字段两套语义并存更贵）；构造点全在 crate 内 |
| R-M62-5 | **零漂移**：单值请求行为逐字节不变（vec![单值] 与旧单值同语义）；既有全部测试与验收脚本不改照绿；MCP mem_search 构造点 vec 化（wire 不变） | 缺省路径不触多值分支 |
| R-M62-6 | **递延**：跨字段 OR / NOT / 嵌套谓词树（真需求出现时连同 MemFilter 语义一起全量重设计——届时 wire 形态走 `filter=` JSON 树） | 当前无用例；谓词树的 KNN pre-filter/双后端等价实现价大 |

## §1 问题

`/api/search` 现有过滤参数平铺单选（type 一值/scope 一值），跨字段隐式 AND。常见组合需求「insight 或 fact 的记忆」「team-a 与 team-b 两团队」需要字段内多值——当前只能多次请求客户端合并（召回窗口/去重语义歪）。

## §2 方案

### wire 与解析（serve）

- `type=insight,fact` → 每段 `MemoryType::from_str`（任一段非法 → 400，沿用现 type 错误语义）；单段 = 现行为。
- `scope=team/a,org/*` → 逗号分段，每段独立：空段 → 400（严格式）；段内语法 `ScopeSel::parse` 沿用（尾星前缀/纯星 400）。
- `require_scope_reader` 扩多段：任一段 `guard.denied(段基, Reader)` → 403。
- `since`/`until`/`explain`/`q`/`limit` 零变化。

### core 消费（三路 OR-of-list）

| 路 | 现单值 | 多值 |
|---|---|---|
| tantivy collector | type_field == t / scope 前缀匹配 | IN 集合 / 段列表 OR（任一命中） |
| SQL（sqlite/pg） | `type = ?` / `scope = ?` 或 `LIKE 'pfx%'` | `type IN (...)` / `(scope = ?a OR LIKE ?b OR …)` 参数化 |
| knn pre-filter | 等值/前缀 | 集合成员/段列表任一 |

- `MemFilter::knn_filter()`：type_/scope 原样透传（KnnFilter 字段同步 Vec）。
- scope 星语义解析位置不后移（透传原串含星——三面同语义解析现状不变，只是列表化）。

### 改动面

| 文件 | 改动 |
|---|---|
| `crates/lingtai-core/src/index.rs` | MemFilter 两字段 Vec 化 + knn_filter 适配 |
| `crates/lingtai-core/src/backend.rs` | KnnFilter 两字段 Vec 化 + 相关 trait 注释 |
| `crates/lingtai-core/src/sqlite.rs` / `pg.rs` | SQL 构造 IN/OR-of-list（参数化，无拼接）；dual_tests 多值 case |
| `crates/lingtai-core/src/index.rs`（collector） | tantivy 过滤 OR-of-list |
| `crates/lingtai-serve/src/api.rs` | search handler 参数解析多值 + reader 门循环 + 其余 MemFilter 构造点 vec 化 |
| `crates/lingtai-mcp/src/direct.rs`（及 rest.rs 若有） | 构造点 vec 化（wire 不变） |
| `docs/api.md` + `.zh-CN.md` | `/api/search` 参数说明多值形态（双语对称） |

## §3 测试设计

1. **解析单测**（serve）：type 多段合法/任一段非法 400/空段 400/单值零漂移；scope 多段（含混合尾星段）/空段 400/纯星段 400。
2. **ACL 单测**（serve）：多段中任一 denied → 403；全授权 → 200；无鉴权态恒放行。
3. **三路等价**（core dual_tests，沿既有等价测试风格）：type 双值命中集等价（sqlite=pg=tantivy 路径）；scope 双段（一精确一前缀星）等价；type+scope 多值组合 AND 交叉。
4. **零漂移**：既有 dual/serve/mcp 测试不改照绿（构造点 vec 化属机械适配，断言不动）。
5. **验收**：test-all + accept-m3。

## §4 边界与不做

- 跨字段 OR/NOT/嵌套树递延（R-M62-6）。
- scope 值含逗号的场景：文档言明「逗号为分隔符，scope 名不得含逗号」（现状 scope 命名空间无逗号字符）。
- MCP wire 零变化；time/status 面零变化；CLI/迁移零改动；计数零变化（路由 45/handler 54/CLI 19/MCP 8/表 17）。

## §5 风险

| 风险 | 处置 |
|---|---|
| MemFilter 类型改动波及面（构造点 N 处） | 编译器指路机械 vec 化；构造点全在 crates 内（grep 确认无外部消费者） |
| SQL IN 参数化遗漏致拼接 | 实现规约：全参数化占位符；审查点 |
| scope 多段 ACL 语义误设（并集 vs 交集） | R-M62-3 保守向（任一 denied 即 403）+ ACL 单测锁 |
| 星段与精确段混合的 LIKE 构造 | 沿用现有前缀 LIKE 形态列表化（参数化 `LIKE ?` 每段一参） |
