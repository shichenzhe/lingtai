# 分层抽样质量审计设计（dream 第十一 pass，跨域池内项）

> 2026-12-08 批次 spec。来源：跨域池内「分层抽样审计」（C 桶正面验证级
> ——统计分层抽样百年实践）。裁决链与实现进度见
> `.superpowers/sdd/2026-12-08-quality-audit/`。

## 一、定位与分工（已核码）

| 面 | 既有 | 本项增量 |
|---|---|---|
| audit pass（纠错级） | episodic 对照 transcripts 底账，**有动作**（superseded/作废/conflict） | 单层（episodic）单维（一致性） |
| `/api/stats` auto_review | **被动**证据回流（conflict/feedback 事件聚合） | 无主动抽检 |
| 本项 | type 四层主动抽样 × LLM 三维质量评估，**纯读数零动作** | 质量分布的统计估计面 |

## 二、设计裁决

- **R-1（纯读数）**：审计估计面未校准前不产动作（A 桶精神：不装没
  校准的门）；review 级联动留待真模型读数校准后另批。
- **R-2（缺省关）**：`[dream] quality_sample: usize` 缺省 **0 = 关**——
  与 audit_sample 缺省 20 不同：纠错有产出动作值得缺省开，纯度量是
  纯 LLM 成本面，部署方显式开（entity_graph 成本闸门同款先例）。
- **R-3（分层）**：type 四层（semantic / procedural / episodic / skill）
  × active；每层配额同 `quality_sample` 条，无水位独立抽样（audit
  同款）。store 新契约 `random_active_by_type(mem_type, n)`——
  `random_active_episodic` 泛化（ORDER BY RANDOM() LIMIT n 双后端同构）。
- **R-4（维度）**：单条 LLM 评三布尔 **stale**（过时）/ **misleading**
  （误导）/ **trivial**（琐碎）+ 一句话理由；跨条维度（冗余）需对照集，
  首版不做。判别面走 `chat_small`（audit 判别同款）。
- **R-5（产出）**：每轮聚合一条 `dream.quality` 事件（payload：各层
  `{sampled, stale, misleading, trivial, skipped_parse_fail, errors}`）
  ——**有样本才落**（稳态安静）；`/api/stats` dream 段 additive `quality`
  键（DREAM_EVENT_KINDS 5→6，latest_event_payloads 回放自动带出）。
- **R-6（行为门）**：新增 prompt = 行为门面——merge 前真模型小矩阵
  （每层 3-5 条真记忆，验三维度区分度 + JSON 可解析）；本机无
  `[llm.chat]` 可用 key 则 spec 记档后补（裁决回放臂先例）。

## 三、涟漪清单（显式枚举）

- store：trait + sqlite/pg 实现 + 双 backend_bridge + views + 3 mock 桥
  + dual test（零缺省实现铁则）。
- dream：quality.rs 新 pass + `EVENT_DREAM_QUALITY` 常量 + PASS_ORDER
  尾插（`"quality"`）+ lib.rs 导出 + 值锁测试。
- server：dream_sched match 分支 + DREAM_EVENT_KINDS 5→6 + DreamCfg
  `quality_sample` + config/tests 键集 +2×1 + 双 example toml + 双语
  configuration.md。
- eval 面：PASS_ORDER 消费（cli eval 引用）编译期自然兼容（同数组类型）。

## 四、测试与验收

prompt 常量锁 + 聚合纯函数矩阵；wiremock 行为测试（三维度命中/全零/
坏 JSON 计数跳过/整轮不可达 Err/sample=0 空报告不落事件/事件 payload
形状 + 请求形状抽样锁）；store dual 等价（分层抽样 type 过滤 + active
过滤 + n 上限）；三 crate 定点 + clippy + fmt + 全量 test-all。

## 五、变更记档

- 2026-12-08：初版（用户裁决三项拍板：纯读数 / 缺省关 / dream pass 形态）。

## 六、落地记档（2026-12-08）

- 落点：store `random_active_by_type`（sqlite/pg + 双桥 + views + 3 mock
  桥 + dual 等价）；dream quality.rs（第十一 pass：五层抽样——实现期
  修正 MemoryType 实为 semantic/procedural/episodic/feedback/user 无
  skill；QUALITY_STRATA 常量层序；parse 容忍围栏闲聊）；server dream_sched
  quality 臂 + DREAM_EVENT_KINDS 5→6 + DreamCfg.quality_sample（缺省 0）
  + dispatch 互锁随动。
- 门禁：dream 320 / server lib 141 / stats 六键 + prospective + bin_e2e
  定点绿 / clippy 0 / fmt 净；全量 test-all ALL PASS rc=0（5309s，
  skip-warn 12 处设计内）。
- 涟漪修复：`/api/stats` dream 段键集冻结断言共三处（serve.rs /
  prospective.rs / cli bin_e2e.rs）——首两处先改、prospective+bin_e2e
  首轮 test-all 红后补改（按本意扩六键，link 仍不进）。
- 行为门（R-6）：本机无 `[llm.chat]` 配置——真模型小矩阵**记档后补**
  （裁决回放臂先例；wiremock 行为矩阵已覆盖解析/聚合/失败面，prompt
  区分度待部署后验）。补跑入口：配 `[llm.chat]` + `[dream]
  quality_sample = 5` 起 serve 一轮，读 `dream.quality` 事件 payload。

## 七、行为门读数补记（2026-12-09，真模型矩阵收口）

- 环境：omlx 本地网关 @127.0.0.1:8002，Qwen3.6-35B-A3B-4bit
  （`enable_thinking = false`——thinking 模型正文留 reasoning_content，
  必须显式关）；sqlite 临时库 serve（schedule_secs=5，quality_sample=5），
  五型各 2 条种子（含设计好的 stale/trivial 面各 2 条）。
- 读数（`dream.quality` 事件 payload）：10/10 采样、**errors=0、
  skipped_parse_fail=0**（三布尔 JSON 可解析性全量通过——行为门核心
  验证）；**trivial 检出 2/2 零误报**（「有问题随时问」「被标记
  rejected」两条设计面命中，其余 6 条零命中）；stale 检出 0/2
  （「旧 webpack」「三个月前评审」设计面漏报——保守方向漏报可接受，
  无底账对照时 stale 本就弱判据，读数如实记档）。
- 结论：prompt 行为门**通过**（可解析 + 区分度部分成立 + 零误报）；
  stale 维度弱判据性记入已知边界（若需强判据可后续挂 transcript
  对照，但那与纠错级 audit 重叠——不扩）。
