# 检索低置信元信号设计（confidence hint，backlog 第 4 项）

> 2026-12-08 批次 spec。来源：跨域借鉴待办第 4 项（QPP 降级保留半边——
> calibrated abstention；预测器已按 A 桶裁决砍除）。裁决链与实现进度见
> `.superpowers/sdd/2026-12-08-confidence-hint/`。

## 一、设计裁决

- **R-1（业界对照修订）**：no-consensus 旗标出局（用户裁决「正常都有
  reranker，no-consensus 没必要」）——有裁判时 rerank 分数门已覆盖（仲裁后
  低分 = 一切弱信号并集）；无裁判时零交集是罕见边缘且无成熟先例（生产检索
  系统对双路分歧的答案是仲裁不是报告：Elasticsearch/Azure/Vespa 二阶段
  精排）。设计坍缩为 **thin + rerank 分数门**，引擎融合点零改线。
- **R-2**：rerank 分数门 = 成熟形态（RAG 生产「rerank top 分低于阈值 → 低
  置信」标准实践）；精排分是模型输出**跨后端可比**（BM25/RRF 分不可比的反
  对意见不适用）。stage_rerank 现成的 `(index, score)` 对里分数当前被丢弃
  ——捕获零成本。
- **R-3（阈值缺省 off）**：tei/cohere 分数域不同，单一缺省阈值跨格式不
  成立——`rerank_score_min` 缺省 **0.0 = 门关**，部署方按自配格式校准后开
  （不装没校准过的门，A 桶精神）；thin 缺省开（Google "no great matches"
  先例）。
- **R-4**：无 reranker 部署（零配置 sqlite 形态）hint 退化为 thin-only——
  降级诚实。

## 二、信号与呈现

| reason | 判据 | 缺省 |
|---|---|---|
| `thin` | 返回 hits < 3（查询非空） | 开 |
| `rerank_score` | 精排跑过且 top 分 < `rerank_score_min`（>0 才判） | 门随阈值开 |

响应顶层 additive 键（confident 时键缺席，skip-serializing 零漂移）：

```json
"retrieval": {"hint": "low", "reasons": ["thin"], "suggestion": "rephrase-or-graph"}
```

两面同构：REST `/api/search` 与 MCP `memory_search`（direct 面；rest 网关
形态 v1 不解析——additive 缺席兼容旧 serve，记档）。

## 三、事实基线（已核码）

- stage_rerank（engine.rs:1252-1370）：行过滤/TTL → 条件精排
  （`rr.rerank` 返回 `(usize, f32)` 对，现仅用序）→ truncate(limit)。
- 薄结果判据的 hits 数 = truncate 后 `plan.order.len()`（= 最终返回数）。
- 配置注入先例：`[search]` 段 + SearchCfg serde(default) + 键集守卫。

## 四、落点

- engine：SearchPlan 增 `rerank_applied` + `rerank_top_score`（stage_rerank
  Ok 分支捕获）；纯函数 `low_confidence_hint(...)` → `ExplainOutcome`/
  outcome 族加性 `hint: Option<LowConfidenceHint>`。
- facade：outcome 两方法透传；REST 响应组装 + MCP direct search_as 渲染
  `retrieval` 键。
- 配置：`[search] confidence_hint`（缺省 true）+ `rerank_score_min`
  （缺省 0.0 = 关）。

## 五、测试与验收

纯函数矩阵（thin/分数门/门关/开关关/查询空）；REST 与 MCP direct 响应
additive 键在场/缺席两态；三 crate 测试 + clippy + fmt + test-all。

## 六、变更记档

- 2026-12-08：初版（对话裁决：no-consensus 出局、rerank 分数门缺省 off）。

## 七、落地记档（2026-12-08）

- 落点：tuning 两槽位（confidence_hint/rerank_score_min）+ SearchPlan 精排
  捕获 + `low_confidence_hint` 纯函数 + `ExplainOutcome.hint` + REST/MCP direct
  两面 `retrieval` additive 键（rest 网关 v1 不解析——旧 serve 兼容）。
- 门禁：search+memory 179 / server config 72 / feedback 路由 12 / clippy/fmt
  干净；全量 test-all ALL PASS rc=0（2026-12-08，1593s，skip-warn 12 处设计内）。
- 涟漪修复：serve.rs 两处存量「顶层仅 hits」严格键数断言被 additive `retrieval`
  键击穿——按断言本意改写（rewritten_* 缺席 + 键白名单 hits/retrieval），
  非放宽语义。
- MCP outputSchema：LowConfidenceHint 加 schemars derive（rmcp 从返回类型
  生成 schema）——字段 String 化。
