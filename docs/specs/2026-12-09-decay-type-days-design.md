# type 分层衰减率设计（跨域池内项）

> 2026-12-09 批次 spec。业界对照：S3 lifecycle 按类期限表（C 桶同构）
> + 记忆系统共识（mem0/letta：episodic 短窗衰减、semantic/procedural
> 慢、user 画像近乎不衰）。裁决链见 `.superpowers/sdd/2026-12-09-decay-type-days/`。

## 一、设计裁决

- **R-1（分层形态）**：`[dream.decay_type_days]` per-type 覆盖表——
  `[dream.decay_type_days.semantic] soft_days = 180 hard_days = 360`；
  type 键白名单 = 衰减域三型（episodic/semantic/procedural，见 R-4），
  未知键与域外型启动拒（拼错/越域立即暴露）。
- **R-2（缺省空表零漂移）**：缺省无表 = 现全局两键语义不变（A 桶
  精神：不装没校准的分层缺省——部署按读数配；如 user 型配大窗或
  soft_days=0 不衰）。
- **R-3（判据生效值）**：逐条按其 type 取生效阈值（表命中优先，否则
  全局两键）；`stale_memories` 全局窗口取**全部生效阈值最小值**（窗口
  只宽不窄，不漏候选）；0=0 的 type 等价整级关该 type（两键全 0 跳过）。
- **R-4（修正——既有豁免铁则不动）**：衰减域 = episodic/semantic/
  procedural 三型是 store 契约层硬编码（stale_memories type IN，user/
  feedback 恒出域——config 文档化显式契约，业界共识：画像/反馈燃料
  不衰减）；分层白名单收紧为三型，user/feedback 配键启动拒。

## 二、测试与验收

阈值解析纯函数矩阵（命中/回落/全 0 跳过/混合窗最小值）；decay 行为
测试（分层命中——两 type 不同阈值下各归各级、表外 type 走全局）；
config 键集守卫；clippy/fmt/test-all。

## 三、变更记档

- 2026-12-09：初版（自动推进模式；拍板沿业界对照推荐）。

## 四、落地记档（2026-12-09）

- 落点：dream DecayThresholds/TypeDecayDays（of 覆盖优先 / window_min
  全启用值最小）+ decay_pass_typed 分层入口（旧 4 参签名保留转发——
  既有调用/测试零改）+ 判据位换生效阈值；server DreamCfg.decay_type_days
  （缺省空表零漂移）+ validate_decay_type_days 白名单启动校验（run 挂
  点）+ dream_sched typed 接线；双 example 注释示例 + 双语
  configuration.md（键集守卫零波及——注释示例不进生效集）。
- 实现期事实修正：R-1 白名单五型→三型（衰减域 user/feedback 恒出域
  是 store 契约硬编码铁则，越域配键拒）。
- 门禁：decay 13（含阈值纯函数 + 分层行为 2 例）+ config 校验 1 例 /
  clippy 0 / fmt 净；全量 test-all ALL PASS rc=0（3621s）。
