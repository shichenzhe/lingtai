# M65：pg_only/pgsearch_only drop 序竞态收口 设计 spec

- **日期**：2026-11-27
- **领取**：M62 终审 IMP-1 递延独立项（测试基建）；监督会话自领（M64=webhooks 已被并行线领取后改领）
- **基点**：main 8703c90
- **量级**：小（一 struct + 两函数签名 + 26 调用点机械适配 + 并发验证门）

## §0 裁定表（R-M65-N）

| # | 裁定 | 依据/成本 |
|---|---|---|
| R-M65-1 | `pg_only`/`pgsearch_only` 返回 **struct `PgCase { store, _guard }`**（字段序：store 在前、guard 在后）——Rust drop 逆序使 store（sqlx 池=守卫会话持有者）**先于** PG_GUARD 释放，半开连接滞后窗口结构上推出互斥区外 | 与 M61 守卫线修 `Harness` 字段序手法同构（先例在库）；终审 IMP-1 建议原样 |
| R-M65-2 | 调用点机械适配 `let Some(case) = …` + `let pgs = &case.store;`（原 `pgs.*` 用法经引用方法调用零改动）；`pgsearch_under_guard`（M62 R2 形态）与 `Harness` 不动 | 最小 diff；无语义变化 |
| R-M65-3 | 验证门 = `cargo test -p lingtai-core --lib` **默认并行连跑两遍**全绿（--test-threads=1 是绕过非修复）；DSN 用 lingtai_m65/m65pg/m65age 新建组 | 并发形态才暴露 drop 序窗口 |

## §1 问题

`pg_only`/`pgsearch_only` 返回 tuple `(PgStore, MutexGuard)`：调用方 `let Some((pgs, _g))` 解构成两个局部——drop 逆序 **guard 先释放、store 池后异步关**。窗口内下一测试线程取得 PG_GUARD → connect 撞 store 滞后未关的守卫会话 → M20 fail-fast 假红（本会话 M62 线三轮全量实录；终审 IMP-1 定级：既有基线缺陷，2 条既有测试偶发红）。`Harness`（M61 字段序修复）与 `pgsearch_under_guard`（M62 R2 unguarded）已收口，唯此两函数残留 tuple 形态。

## §2 方案

```rust
/// PG 独有用例宿主（M65，R-M65-1）：字段序裁定 = store 在前、guard 在
/// 后——Rust drop 逆序使 store（sqlx 池=守卫会话持有者）先于 PG_GUARD
/// 释放，半开连接滞后窗口（colima 转发断开延迟）结构上被推出互斥区外
/// （M61 Harness 字段序同手法；终审 IMP-1 收口）。
struct PgCase {
    store: PgStore,
    _guard: tokio::sync::MutexGuard<'static, ()>,
}
```

两函数返回 `Option<PgCase>`（内部组装序不变：先取锁后连接）；调用点 `let Some((pgs, _g)) = X().await` → `let Some(case) = X().await` + 紧随 `let pgs = &case.store;`。tuple 解构的 `_g` 语义由 `_guard` 字段承载（保活到 case 作用域尾）。

## §3 测试设计

无新行为测试（纯结构重构）——门即验证：core --lib 并行两遍全绿 + 既有断言零改动（grep diff 无 assert 变更）+ fmt/clippy。

## §4 边界与不做

- 不动 `Harness`/`pgsearch_under_guard`/M20 守卫语义本身（实例级锁键库编码是冻结面独立议题）。
- 不改任何测试逻辑/断言/夹具数据。
- 迁移零新增；计数零变化；产品代码零触碰（仅 `#[cfg(test)]` 区）。
