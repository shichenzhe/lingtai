# 记忆 bisect 设计（as-of 逐点归因，跨域池内项）

> 2026-12-09 批次 spec。B 桶约束：LLM-judge 方差可能淹没逐轮 delta
> （本仓 +3.2pp ≈ 0.94σ 自有警示）——只信大幅跳变或多 seed 复跑。
> 裁决链见 `.superpowers/sdd/2026-12-09-memory-bisect/`。

## 一、设计裁决

- **R-1（as-of 面）**：复用 REST `/api/search` 既有 `until`（闭区间
  过滤 created_at）——「该时刻已存在」的记忆集，store/serve 零改动。
- **R-2（薄臂形态）**：`--bisect ts1,ts2,...`（RFC3339 逗号表；memory
  臂专用——pipeline 段播种无 as-of 语义，启动拒）；逐查询循环内 per
  点追检（`search_until_graded`），ranked/gold 同主跑口径。
- **R-3（噪声带）**：报告 `bisect` 段 per 点
  `{until, mrr, recall_at_max_k, n, delta_prev_mrr, noise}`——
  |Δ| < 3.2pp（本仓 0.94σ 读数）标 `noise: true`：带内差异不构成
  归因证据；首点无前值恒 noise（防把绝对值当 delta 读）。git bisect
  同构警告：自信的假箭头比没箭头糟。
- **R-4（多 seed 纪律）**：单跑 bisect 只定位候选点；确证归因须
  `--seed` 多跑取均值收窄（B 桶纪律写死在段语义里）。

## 二、测试与验收

bisect_points 聚合纯函数（per-ts 指标/相邻 delta/噪声带边界/首点
恒 noise）；防御门（空表/pipeline 拒）；旗标关报告零漂移；
clippy/fmt/test-all。

## 三、落地记档（2026-12-09）

- 落点：rest `search_until_graded`（until 闭区间注入）+ args `--bisect`
  + eval_body_sow 穿参（run_eval/eval_body 薄包装转发 `&[]` 零波及面）
  + 循环内 per 点追检（400 skip 同款降级）+ 报告 `bisect` additive 段
  （skip-None）+ metrics::bisect_points 聚合纯函数。
- 门禁：聚合纯函数 1 例 / cli 定点 / clippy 0 / fmt 净；全量 test-all
  ALL PASS rc=0（见 test-all.log）。
- 行为面：as-of 检索确定性（created_at 过滤 + 种子库）无 LLM 依赖——
  无后补挂账；真库跑次 `lingtai eval --bisect <ts,...>`（--data-dir
  持久库形态）即出归因曲线。
