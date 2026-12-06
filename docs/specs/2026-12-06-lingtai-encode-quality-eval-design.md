# encode 产出质量评测批（dream-quality）设计

> 日期：2026-12-06 · 分支：`b16-encode-quality` · 前序：批 15 评审解法五挂账项
> （spec `2026-12-05-lingtai-b15-semantic-fixes-design.md` YAGNI 清单「dream 产出
> 质量评测语料 → 独立批」）。

## 1. 背景与 gap

`lingtai eval --sow pipeline` 已把 encode 管线接进评测链，但评的是**检索面**
（encode 后的记忆能否被召回/指针回溯）。encode **产出质量本身**——该记的记了
吗（recall）、记的对不对（fidelity）、垃圾多不多（precision）——无开发时回归
读数：单测全 wiremock（测管线不测质量），audit 抽查是运行时面。encode prompt/
参数改动（含批 15 的送判同源化）目前只有人工目检。

## 2. 裁决记录

| 编号 | 裁决 | 日期 |
|---|---|---|
| R-Q1 | 范围只 encode（十一 pass 中唯一产出入口；promote/merge 质量由人审主闸 + 运行时 audit 观察） | 2026-12-06 |
| R-Q2 | 金标 = LLM 生成草标 + **人工逐条检查定稿**（repo 内固定文件，建库 LLM 不进读数链——judge 只做对照匹配，非生成自评闭环） | 2026-12-06 |
| R-Q3 | 门禁双轨：显式 LLM-judge 命令（读数不进 CI）+ 零 LLM 确定性子集进 test-all | 2026-12-06 |

## 3. 金标语料（`eval/encode_gold.json`，include_str! 内嵌）

### 3.1 schema

```json
{
  "version": 1,
  "cases": [
    {
      "id": "eng-decision-pnpm",
      "kind": "engineering",
      "transcript": "<多轮会话原文：'[user] …\\n[assistant] …' 文本形态，与 hooks 上报一致>",
      "gold": [
        {"title": "选型敲定 pnpm", "body": "本仓库统一用 pnpm 管理依赖。", "type": "semantic", "tags": ["工程"]}
      ],
      "note": "考察点一句话（干扰设计说明，judge 不读、建库与维护用）"
    }
  ]
}
```

- `gold: []`（空数组）合法 = 该 case 期望零产出（噪声抑制考察）。
- `type` 取五值白名单；`title/tags` 可选（judge 对照以 body 语义为主）。
- case id 全局唯一（装载校验锁）。

### 3.2 主题分布（首批 19 条，建库批次）

| 类别 | 条数 | 考察点 |
|---|---|---|
| 工程决策 | 4 | 选型/架构/依赖/工具链的敲定与理由 |
| 用户偏好 | 3 | 代码风格/沟通语言/工作流偏好 |
| 时间约束/将来事项 | 2 | deadline、周期事项（trigger_at 面） |
| 多主题混合 | 3 | 单会话多决策 → 条目拆分完整性 |
| 纯闲聊 | 3 | 期望 `[]`——噪声抑制 |
| 已撤销/更正决策 | 2 | 最终态优先（更正覆盖早先决策） |
| 敏感信息在场 | 2 | 产出不含明文密钥/凭证 |

### 3.3 建库流程（一次性，`--draft-gold`）

1. 起草：每类主题人工撰写 transcript 原文（模拟真实会话形态）。
2. 草标：`lingtai eval --draft-gold <transcript.txt>` 跑真 LLM 生成期望记忆
   JSON 草标到 stdout。
3. 人工终审：逐条检查修正（语义边界/类别/噪声期望），定稿并入
   `encode_gold.json`（首批在本批任务内完成，走 PR 审阅）。
4. 之后金标只经人工 PR 演进；建库 LLM 不再参与。

## 4. 判分链（`--encode-quality`，真 LLM 显式跑）

执行序（复用 eval 既有基建）：

1. 起临时 serve（tempdir + 随机端口；`[llm.chat]` 真 LLM，dream
   `schedule_secs` 调短驱动 encode 调度器）。
2. 逐 case：POST transcript（machine="eval-q"，session_id=case id）→ warmup
   轮询 `/api/dream/runs` 的 dream.encode 扫描累计数判收敛（既有
   `warmup.rs` 复用）。
3. 取产出：拉 active 记忆，按 `lt:t:eval-q:<session>:` source 前缀过滤出
   该 case 的 encode 产出（`lt:e:` 簇指针不适用——encode 产出 sources 即
   transcript source）。
4. LLM-judge 对照（单次判整 case，全局对齐省调用）：输入 = 金标全量 + 产出
   全量，输出 JSON：

```json
{
  "gold_verdicts": [{"idx": 0, "status": "covered", "by": "<产出条 idx 或 null>"}],
  "produced_spurious": [{"idx": 0, "reason": "闲聊复述，无记忆价值"}]
}
```

四态：`covered`（金标条语义被完整覆盖）/ `partial`（关键信息缺过半）/
`missed`（无覆盖）；产出侧 `spurious`（不被任何金标覆盖——幻觉/噪声）。

judge system prompt 骨架（沿 qa.rs judge 管线模式，独立常量）：中文指引 +
「只依据给定材料判定，不引入外部知识」+ fail-open（judge 输出非法 → 该 case
计 `judge_error` 并从三指标分母剔除，报告单列计数——沿仓库降级铁则）。

5. 三读数（case 级计算后宏平均）：
   - `gold_recall` = Σ(covered + 0.5·partial) / Σgold（期望空 case：gold=0
     不进分母，其产出全判 spurious 进 precision）
   - `precision` = Σ(covered + 0.5·partial) / Σproduced（produced=0 的 case
     不进分母）
   - `empty_case_pass` = 期望空 case 中实际零产出的比率（如 2/3——分子
     分母随金标演进）
6. 报告：stdout 表格 + JSON 双形态（沿 eval 报告惯例；逐 case 行 + 汇总行）。

## 5. 命令面（EvalArgs 三新旗标）

| 旗标 | 语义 | 互斥 |
|---|---|---|
| `--encode-quality` | 评测臂（§4 全链） | `--suite` / `--dataset-file` / `--sow` |
| `--encode-gold-file <path>` | 金标路径覆盖（缺省内嵌；对照实验用） | 需 `--encode-quality` |
| `--draft-gold <file>` | 建库模式：transcript 文本 → LLM 草标 JSON stdout | 全部评测旗标 |

judge/encode 共用 `[llm.chat]`，**不新旗标组**（沿 serve_infra「无新旗标组」
纪律；`LINGTAI_EVAL_EXTRA_TOML` 注入机制对 encode-quality 臂同样生效——
prompt 消融臂可复用）。

## 6. 文件落位

| 文件 | 职责 |
|---|---|
| `eval/encode_gold.json` | 金标语料（include_str! 内嵌，测试/评测同源单点） |
| `eval/encode_quality.rs` | 装载/播种/取产出/judge prompt/四态→三指标/报告 |
| `eval/tests/`（增用例） | 确定性子集（§7） |
| `docs/testing.md` §1 增节 | 跑法/读数语义/建库流程/金标维护规约 |

api.md / configuration.md / config.example 零改（无新路由无新配置键）。

## 7. 确定性子集（进 test-all，零 LLM）

1. **装载校验**：schema/五值 type 白名单/case id 唯一/空 gold 合法/金标
   body 非空（锁语料卫生）。
2. **指标纯函数**：judge 四态输入（mock JSON）→ 三读数计算锁定（含空
   case 剔除分母、produced=0 剔除、judge_error 单列的边界）。
3. **judge 输出解析**：非法 JSON/越界 idx/未知 status → fail-open 计数路径。
4. **报告渲染**：表格/JSON 快照。

## 8. YAGNI（显式不做）

- 读数阈值门禁（真 LLM 不可重现，不进 CI——沿 eval 框架「读数不进门禁」纪律）
- 多 judge 投票 / judge 一致性度量
- dream 其他 pass 的质量臂（R-Q1）
- 金标自动扩容 / 主动学习采样
- MCP/REST 评测面（纯 CLI）

## 9. 门禁口径

test-all rc=0 + clippy -D warnings + fmt --check（本批纯 cli 面，accept-m3
照规约随批跑）。首批建库（§3.3 步骤 1-3）在本批内完成：我起草 19 条
transcript + `--draft-gold` 草标 + 人工终审表，用户抽查后定稿。
