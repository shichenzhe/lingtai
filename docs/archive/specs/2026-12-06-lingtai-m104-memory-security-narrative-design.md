# M104 记忆安全叙事 + 公开口径对照（round5 b24）——设计

**性质**：round5 backlog b24，纯文档批（零代码）。内容 = R5-B 全部（记忆投毒防御叙事面）+ R5-A 甲（testing.md §2.1 业界公开读数对照，清偿 round4 R4-A2-③ 的「对照列」半边）。用户裁定（2026-12-06）：「b24 一批：零代码文档面」。

## 0. 侦察修正（cognee-eval 不存在——本批最重要的中途发现）

round5 spec 引用的「Cognee Eval（github.com/topoteretes/cognee-eval，15 框架 × 12 指标第三方 harness）」**经 GitHub API 核实不存在**（2026-12-06：repo API 404；`users/topoteretes/repos` 全 15 仓库列表无 eval/benchmark 对应物；全站搜索仅命中无关个人仓库）。搜索面讹传源头不明。

**真实对应物**：cognee 主仓库 `evals/` 目录——「Cognee's published technical evaluation reports」：
- `evals/locomo/REPORT.md`（2026-11-19 修订版直读核实）：LoCoMo 自评 **~91%**（1,762 评估题两跑 90.7%/91.3%；全题不排除口径 85.2%/85.6%）；judge = gpt-5.1（answer = gpt-5-mini）；排除清单（96 open-domain + 审计标记题 143）、judge prompt、复现命令、原始工件**全部公开**——业界透明度最高，但**仍是自评**。
- `evals/beam/REPORT.md`：BEAM 0.79（100K 主跑）/ 0.67（10M 探索跑）。

**对批内容的变形**：
- R5-A 甲的「Cognee Eval 对照列」→ 落地为「业界公开读数对照」小节：引用可核实的 cognee LoCoMo 报告读数 + Mem0/MemU 自报数字，**逐家披露口径与工件公开度**；并记录第三方 harness 存在性核查结论（查无对应物）。
- R5-A 乙（接入 cognee-eval harness 作第 16 框架）**前提坍塌，终结记档**（round5 spec §二/§五同步勘误）。
- R4-A2-③ 的「真实读数」半边（带 M98 延迟键的公开基准重跑）**不在本批**：b24 是零代码文档批，跑次依赖本地端点与数据集环境；testing.md 延迟表维持 awaiting 行现状（M98 键 auto-present，随下一次公开基准重跑自然回填）——本批收口的是 ③ 的「业界对照列」半边。

## 一、落点（五处文档面 + 三处回标）

| # | 落点 | 内容 |
|---|---|---|
| T1 | docs/architecture.md §8 新小节 **§8.4 Memory-poisoning defense matrix** + zh-CN 对应 | 业界共识四防御方向 × 灵台机制对照表：HITL = pending 门（REST/MCP 恒落 pending、watch team-scope 同步写入不再豁免）+ 冲突裁决队列 + agent 提案门（default-visible = Active-only → pending 对检索不可见）；anomaly detection = on-write cross_check 五裁决（new_suspect 置 conflict 进人审）+ auto_review 置信门槛 + 否决回路（veto: 落款，dream 抑制重提案）；provenance = lt:t:/lt:e: 指针族 + append-only events 审计 + scope ACL 行级过滤 + owner 租户不可声明；**灵台独有第五行** = `transcripts.untrusted` 采集面标记（落库可读可溯源，encode 门 SQL 下推排除 `untrusted = 1`，永不进提炼层——§7.8 anti-poisoning isolation）；signing 行**不立项记档**（威胁模型论证：攻击者能改库时应用层签名密钥同库可窃；真解法属 KMS/外部密钥域——M71 静态加密同款裁定逻辑；文档兜底 = 版本链可回滚 + events 事后取证）。§8 导语补 §8.4 一句。 |
| T2 | README.md Governance「Poisoning defense」行改写 | 现行表述「suspicious sources store normally but skip distillation」只覆盖 untrusted 一行且未指路；改写为完整叙事一句话 + 指向 architecture §8.4。README 无中文对应物（单语）。 |
| T3 | docs/integrations.md §6.2 末尾加「不受信采集内容防线」段 + zh-CN | 13 家适配器采集通道视角：credential redaction 强制过滤（已有）+ `untrusted` payload 键（落库/读取/溯源不受影响、encode 门排除）+ 采集行恒落 pending（watch 路径）→ 指向 architecture §8.4。 |
| T4 | docs/testing.md §2.1 末尾（M98 D1 小节之后、§2.2 之前）加「业界公开读数对照（M104）」小节 + zh-CN | 对照表：Cognee LoCoMo ~91%（口径与工件公开度逐项列）/ Mem0 ~87% 自报（top-200 窗、≥0.5 宽松）/ MemU 92.09% 自报（无公开工件）；第三方 harness 存在性核查结论；对灵台的含义（自建 harness + strict/lenient 双臂 + window 曲线 + 排除面披露 = 当前生态下唯一诚实的可比姿态）。R4-A2-③ 对照列半边收口记档。 |
| T5 | round5 spec 勘误 + 回标 | §二 R5-A 表补侦察修正注记（乙终结）；§五来源行勘误；§四 b24 行回标 ✅（收官时）。 |
| T6 | milestones.md / milestones.zh-CN.md 加 M104 行 | 主题 + 落点一行。 |

## 二、机制事实源（写作前逐一核实，2026-12-06）

- pending 门与 Active-only 可见集：architecture.md §5.2（997 行 watch team-scope anti-poisoning）+ b15 裁定（round4 spec §二 DDD 表）。
- on-write cross_check 五裁决：`crates/lingtai-dream/src/cross_check.rs`（consistent/coexist/supersede/new_suspect/unverifiable；new_suspect → conflict 进 /review + `conflicts.opened` 事件）。
- `transcripts.untrusted`：architecture.md 1365 行 + api.md 110 行 + §7.8（1238 行 encode 门 SQL 下推排除）。
- 否决回路与置信门槛：architecture.md §8.2（1299 行 veto 落款）+ b15（no-auth auto-review floor 0.5）+ M101 A5-2。
- provenance 指针族：CLAUDE.md 指针族段 + §8.2 版本链安全网。
- Cognee LoCoMo 报告读数与口径：`evals/locomo/REPORT.md` 直读（§4.1 主表）。

## 三、裁定链

- R-M104-1：**cognee-eval 勘误即记档**——侦察引用讹传在落地前核实并修正，宁可对照列少一个「第三方 harness」卖点也不把不存在的仓库写进 docs；诚实披露「第三方同构 harness 查无对应物」反而强化灵台自建口径声明的正当性。
- R-M104-2：signing 行不立项（沿 round5 spec R5-B-1 倾向裁定，M71 同款逻辑），architecture §8.4 以「known boundary」口径记档，不立 follow-up 项。
- R-M104-3：延迟表不跑次回填（零代码批边界；M98 键 auto-present，awaiting 行语义自足）。
- R-M104-4：README 行改写而非新增（避免特性速览膨胀；「Poisoning defense」已有行位，只换内容与指路）。
