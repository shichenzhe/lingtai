# 裁决回放臂设计（`lingtai eval --adjudicate-replay`）

> 2026-12-08 批次 spec。来源：跨域借鉴待办第 2 项（docs/archive/specs/2026-12-07-cross-domain-borrowing-backlog.md §三；B 桶约束「滚动补充 + 留出集纪律」）。
> 裁决链与实现进度见 `.superpowers/sdd/2026-12-08-adjudication-replay/`。

## 一、背景与目标

防返工规约 R3（行为门）：cross_check/audit 类 prompt 改版的行为有效性证据不在
merge gate 内——M106 三步收敛、M97-R5 归一化零接线皆此形态。本臂把**人工裁决
历史**变成 prompt 改版的回归门：已裁决冲突样本回放判定，粗级一致率低于阈值
exit 1。

## 二、事实基线（落笔前已核码）

| 断言 | 证据 |
|---|---|
| conflicts 行：`kind ∈ {on_write_suspect, audit_unverifiable}`；on_write_suspect = 左旧右新双侧；终态 status ∈ {resolved, dismissed} | store sqlite/migrations.rs v22；types ConflictRecord |
| `resolution` 列自带终裁语义：Confirm → `"keep <kept_memory_id>"`；Dismiss → `"dismiss false positive"` | lingtai-memory/src/service.rs:482-491 |
| 判定面：`CROSS_CHECK_SYSTEM_PROMPT` 常量 + 单近邻数组 user JSON + `complete_metered` + `parse_verdict`（序号→近邻 id） | lingtai-dream/src/cross_check.rs:89-93/265-311 |
| Verdict 五类：Consistent / Coexist / SupersedeOld{old_id} / NewSuspect{old_id?} / Unverifiable | cross_check.rs:123-137 |
| eval 配置通道：`LINGTAI_EVAL_EXTRA_TOML`（qa_chat_cfg 先例，[llm.chat] 视图） | cli eval/qa.rs:103 |
| CLI 早分派先例（encode_quality 自建 runtime 先于数据集/serve 动作） | cli eval/mod.rs:95-102 |
| cli 已依赖 lingtai-server（`open_lingtai(&ServeConfig)` 可用） | cli/Cargo.toml:29；server storage.rs:64 |

## 三、设计

### v1 范围（R-1）

只覆盖 **on_write_suspect 双侧已裁决样本**（resolved + dismissed）——双侧语义
清晰（左旧右新，人工择留一侧或判误报）。audit_unverifiable 单侧形态的
confirm/dismiss 与方向映射语义两可（两种 action 都「恢复在场」），v2 先做语义
考古再纳入；报告以「未覆盖样本」计数呈现（诚实面）。

### 判定驱动（R-2）

dream 侧导出 `pub judge_pair(lt, chat, new, old, redact) -> PairJudge{Decided
Verdict | LlmError | ParseFail}`：与生产 cross_check **同一** system prompt /
user 组装 / `complete_metered` / `parse_verdict` 路径，零落库零事件。时间倒挂
与来源不对称守卫属**动作层**策略，不适用（回放测判定层；守卫另有代码测试）。

### 期望类映射与评分（R-3/R-4）

| 人工终裁（resolution 列） | 期望 | 粗级命中 | 细级命中 |
|---|---|---|---|
| `dismiss false positive` | 无矛盾 | Consistent \| Coexist | 同粗级 |
| `keep <right_id>`（保新） | 取代 | SupersedeOld \| NewSuspect | SupersedeOld 且 old_id=left |
| `keep <left_id>`（保旧） | 新疑 | SupersedeOld \| NewSuspect | NewSuspect |

- **粗级（矛盾 vs 无矛盾）是主门指标**；细级（方向）只报告。
- `Unverifiable` 计 miss（人工已裁出结果，「诚实不裁」与门语义不一致），
  单独计数报告。
- `ParseFail` 计 miss（输出形态劣化正是行为回归信号——M106 形态的近亲）。
- `LlmError` 排除分母（基础设施故障 ≠ 分歧），单独计数报告。

### 时间分层（R-5，teaching-to-the-test 对策）

按 `resolved_at`（缺则 created_at）升序切 70/30 旧新桶，分桶报告粗级一致率
——prompt 若过拟合旧判例，新桶先掉。

### 门禁语义

`--replay-floor 0.8`（粗级一致率低于 → exit 1）；`--replay-min 20`（样本不足
→ exit 0 + 醒目 WARN「行为门降级为报告」——20 条样本撑不起硬门，不装门）。

### 安全与运行形态

- `redact = true` 默认（历史记忆内容送 LLM 前脱敏，dream redact 通道）。
- 建议对生产库**副本**跑（EXTRA_TOML `[storage]` 指副本）——回放纯读零写入，
  但判定内容出网。
- chat 路由 `chat_small.or(chat)`（近似生产 fallback；small 配置无效时
  fail-loud 不静默回落——显式跑读数可解释优先）。
- 真 LLM 显式跑，读数不进 CI（encode_quality 同 posture）；装载/映射/评分/
  报告全为纯函数进 test-all。

## 四、非目标（v1 不做）

encode/upgrade prompt 回放（无人工真值面）；as-of 历史内容重建（v1 用当前
内容——裁决后 edit 改内容的边界记档）；feedback 检索回放（第 3 项信号包）；
REST/MCP 面（CLI 工具面）。

## 五、测试与验收

纯函数测试：映射三分支 + 未知 resolution 防御；评分分支（Unverifiable miss /
ParseFail miss / LlmError 排除）；70/30 分桶确定性；报告渲染 smoke；门禁决策
（floor/min/降级）。门禁：`cargo test -p lingtai-cli -p lingtai-dream` +
clippy + fmt。

## 六、变更记档

- 2026-12-08：初版（对话设计呈报后用户「继续」＝按推荐裁决开工：两级评分
  粗作门细作报告；样本不足 exit 0+WARN）。
- 2026-12-08：落地终态（裁决链 R-1..R-8 与门禁读数见
  `.superpowers/sdd/2026-12-08-adjudication-replay/progress.md`；cli 377 +
  dream 310 测试全绿 + clippy/fmt 干净；真 LLM 读数待判例积累 ≥20 条）。
