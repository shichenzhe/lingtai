# M106 设计 spec：encode 敏感段零产出根修——redact 认知增补段（round6 R6-B 落产，b27）

**日期**：2026-12-06　**分支**：m106-encode-redact-addendum（base = M105 合并后的 main）　**裁定链**：R6-B-1（口径 = ① redact 替换后照常编码，用户 2026-12-06）

## 1. 根因复核（实现前代码考古，修正 round6 backlog 的机制表述）

- **代码面已是「替换后照常编码」**：ingest `Redactor::scrub`（lingtai-ingest extract.rs:112 就地替换）→ encode 预调用替换（encode.rs:556-562，A1 裁定先脱敏后截断）→ 产出侧 title/body 再过滤（encode.rs:682-690）。全链路**无任何「命中即丢」分支**；serve `/api/transcripts` 原文落库不做 redact。
- **round6 backlog R6-B「差距实质 = 整段不进 encode」表述有误**——该行为不存在于代码。
- **真根因（LLM 行为面）**：redact 替换后输入含 `[REDACTED:api_key]` 类标记，b16 encode-quality 实测 sensitive 类 PROD=0——encode 模型见脱敏标记密集段放弃整段输出（`[]`），非密钥事实（限流 120 次/分）连带丢失。裁定 ① 的意图（凭据替换、其余事实保全）在代码面已成立，缺口在**模型不知道标记是什么**。

## 2. 形态

### T1 新增 `ENCODE_REDACT_AWARE_ADDENDUM` 常量（encode.rs）

增补段（独立常量，沿 prospective 增补段先例；本体冻结）：告知模型 `[REDACTED:<类名>]` 标记 = 系统脱敏替换；三指引——不提炼/复述凭据本身、不虚构被替换值、**标记之外的其余事实照常提炼（不因脱敏标记放弃整段）**。

### T2 装配（prospective_system_prompt 扩参）

`prospective_system_prompt(base, now, redact)`：`redact = true` 时在 prospective 增补段**之后**、今日锚**之前**插入 `\n{REDACT_AWARE}`（既有文本逐字节不动、相对序不变——冻结契约安全）；`redact = false` 时 prompt 逐字节零漂移（该部署无标记，增补是噪声）。`encode_pass` 传既有 `redact` 参数（装配点可见，encode.rs:367→381）。

### T3 测试

- src 单测：装配三分支（redact=true 含增补段+锚 / false 缺增补段含锚 / base 覆盖时同样生效）。
- tests/encode.rs 集成：redact=true 的 `/chat/completions` 请求 system 消息含增补段、user 内容含 `[REDACTED:*]`（既有断言 additive）；redact=false system 消息不含增补段。

### T4 真 LLM 验证（验收核心）

omlx 同环境重跑 encode-quality eval（19 case 全量，分钟级）：sensitive 两案例 PROD>0（限流事实提炼成功、无明文 key 回显）；其余类读数不回退。读数回填 testing.md。

### T5 docs 回标

- testing.md encode-quality 段：b16 观察项清偿 + 根因修正记档（双语）。
- round6 backlog R6-B 行：回标 ✅ + 「差距实质」机制表述勘误（代码面本已替换式；修的是模型认知面）。
- architecture.md encode pass：一句增补段语义指针（双语）。

## 3. 非目标

- redact 规则库扩面（16+ 模式覆盖度是另一维，b16 未报漏检）。
- 事实级 LLM 分流（裁定 ② 已否决——判定失误即泄密）。

## 4. 风险与回滚

- prompt 增补 = 判定面软化（鼓励提炼被脱敏段中的非密钥事实）——泄露面不变（凭据已被替换，产出侧还有第二道过滤）；行为单调向好（sensitive 类从零产出变为可能产出）。
- 版本链可回滚 + 产出侧 redact 双保险不变。

## 5. 验收

test-all rc=0 + clippy + fmt + T4 真 LLM sensitive PROD>0 + docs 双语回标。
