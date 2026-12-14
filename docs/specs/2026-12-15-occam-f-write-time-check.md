# 奥卡姆批 F：audit pass 改写入时校验

> 开工日期 2026-12-15；分支 `occam-f-audit-write-time` 自批 E 尖端 `244ed87c` 叠放（批 B–E 都停在合并确认点，未合入 main）。
> 状态：进行中（2026-12-15：测量完成；规格书、测量记录与实施计划已落；代码两个提交已落；任务审查、文档随动、行为门与全量门未做）。

总账 `docs/specs/2026-12-12-occam-program.md` 第 8 项：「`audit` pass：未补齐：应改写入时校验一次」；拆批表：「F：audit 改写入时校验，先量 encode 的编造率」。本批两步：先量，再改。

## §一 背景与问题

audit pass 现状（读码核实，行号对 `244ed87c`）：dream 每轮（缺省每小时）由 `random_active_episodic` 随机抽 `[dream] audit_sample`（缺省 20）条 active episodic 记忆，逐条从 `lt:t:` 指针取源段原文，让小模型裁决（`AUDIT_SYSTEM_PROMPT`，四值 consistent / contradictory / coexist / unverifiable），三分支仲裁——相反且给得出更正则新条代旧、相反无更正则作废旧条、不可证则置 conflict 进人审。

三个缺口：

1. **无水位，每轮重复付钱**。每轮独立抽样，同一条可以反复命中；小库里每轮都在重审同一批。
2. **覆盖随库变大而变慢**。库里 M 条时，一条记忆平均要等 M / 20 轮才第一次被抽到；在那之前它一直是 active、可以被检索到。
3. **只抽 episodic**。encode 直产的 user / feedback 型记忆永远不进抽样面。

一个决定设计方向的事实：audit 的判决输入是「记忆正文 × 源段原文」，而源段原文是**哈希门控**的——行内容的 FNV-1a 与指针里的 hash16 相等才对照（`audit_pass.rs:544-576`）。所以一条记忆的判决输入从写入那一刻起就不变了：写入时判一次，与事后任何时刻判一次，看到的是同一对字节。事后判只是更晚，并且每轮重复付钱。（一处输入差：encode 交给判别器的原文是编码器看到的那一段，段内有脱敏命中时带 `ENCODE_REDACT_NOTE` 前缀；测量用的旧 audit 输入没有这段前缀。行为门 F-B-1 在生产二进制上端到端覆盖了它。）

写入之前判比事后判多一种处置：**不写**。事后判只能把已经 active 的记忆归档或置 conflict；写入前判可以让有问题的记忆从一开始就不进可见集。

## §二 测量：encode 产物的无据率

测量方案、读数定义与判定规则都在取正式读数之前落笔（预登记全文与执行偏差见 `docs/specs/2026-12-15-occam-f-measurement.md`）。这里只记结论所需的读数。

**问题**：生产 encode 写成 active 的记忆里，有多少条被生产 audit 的判决 prompt 对照源段原文判为相反或不可证；判决器本身有多稳、多准。

**做法**：生产管线端到端——私有 serve + 生产 `session ingest claude-code` + 生产 encode（其余 pass 全关），扫完取库快照；再让生产 audit pass 全量抽样（`audit_sample` 取大），逐条判决。判决 prompt、脱敏、截断、哈希门控全是生产代码，没有另写判决器。语料是本机 39 个 Claude Code 会话里的 75 段（三个项目目录，都是编码 Agent 会话；生活化语料上生产 prompt 输出空数组，不可用）。编码模型两个：glm-5.4 与本地 Qwen3.6-35B（配置了 `enable_thinking = false`；行为门之后的探针显示该端点并不停止推理，测量记录 §九）。判决器两个：glm-5.4（强）与 glm-5.3-flash（批 E 行为门用过的小模型）。人工校准：从产物里随机抽样，由控制者与两个只读子代理对照源段原文逐项核事实要素。

**读数**（预登记全文、执行偏差与完整读数表见测量记录 §三、§五、§六）：

| 编码模型 | 产物 N | 强判决器首轮拦下 | 其中盲核成立 | 放行样本里的无据率 | 校正后无据率 R\* |
|---|---|---|---|---|---|
| 本地 Qwen3.6-35B（`enable_thinking = false`，端点仍推理） | 269 | 12（4.46%） | 9 | 4 / 49（8.16%） | 11.1% |
| glm-5.4 | 240 | 3（1.25%） | 2 | 0 / 25（0.00%） | 0.8% |

- **判决器的精度**：盲核强判决器两轮拦下的 23 条，17 条成立、6 条不成立；「相反」这一判 20 条里 16 条成立，给出的 16 条更正全部忠实于源文；「不可证」这一判 3 条里 1 条成立。
- **判决器的召回**：校准样本里 5 条实际无据或相反的本地 Qwen3.6 产物，强判决器首轮拦到 1 条、两轮内 3 条。
- **稳定性**：同一个判决器对已放行的条目再判一轮，0.85%–2.14% 改判。
- **小判决器 glm-5.3-flash**：14.23% 的调用拿不到有效判决（67 / 471）；两轮共拦 5 条，同一批上强判决器首轮就拦 10 条。
- **校准样本**共 75 条：本地 Qwen3.6 的 50 条里有据 41、过度概括 4、无据 2、相反 3；glm-5.4 的 25 条里有据 22、过度概括 3、无据 0、相反 0。
- **代价**：每条候选记忆各判一次，encode 阶段的 token 总量约为原来的 2.2–3.4 倍（强判决器）。
- **一处敏感性**：glm-5.4 的 0.8% 来自 25 条放行样本里 0 条无据；其中一条被盲判「有据（拿不准）」，若改判相反，放行样本里的无据率是 1 / 25（4.0%），R\* 是 4.78%。

**三条预登记规则的判定**：audit pass 退役（方向已定，读数不改变）；R\* 不是都低于 3% → 写入时校验要建；拦下的条目里实际有据的比例是 26.09%（6 / 23），超过 20% → 不可证不作为拦阻依据。第三条踩着线过去：6 条不成立里有 4 条是盲核者自己标了拿不准的（3 条「相反」、1 条「不可证」）——若全部改判成立，合计是 8.70%（2 / 23）；若全部剔除，是 10.53%（2 / 19）；合计读数落回线下。只看「不可证」这一判，同样两种算法下是 1 / 3（33.33%）与 1 / 2（50.00%），都在线上，但样本只有 3 条（测量记录 §七）。

## §三 设计

### 3.1 encode 写入时校验

把 audit 的判决原样挪到入库之前：encode 每条候选记忆在入库前对照**编码器刚看过的同一段原文**裁决一次，每条恰一次。

```
LLM 提炼 → parse_items → 逐条：
  trigger_at 归一 → 产出侧脱敏 → 条目级判重
  → 写入时校验（chat_audit 一次调用）：{memory: {title, body}, transcript_content}
       consistent / coexist         → 照写 active
       contradictory + correction  → 正文换成更正（脱敏、去首尾空白），标题不带；
                                     approved 事件带判词与原稿
       contradictory 无 correction  → 留 pending；memories.added 事件带判词
       unverifiable                → 照写 active（不拦）
       调用失败 / 解析失败           → 照写 active（放行），计 check_errors
  → lt.add
       pending：落 memories.added，到此为止（不嵌入、不落 approved、不做横向对账）
       active：memories.approved（pipeline = encode）→ 后台嵌入 → 横向对账（若开）
```

- **判决器**：`AUDIT_SYSTEM_PROMPT` 逐字沿用（常量迁入新模块 `crates/lingtai-dream/src/write_check.rs`，改名 `CHECK_SYSTEM_PROMPT`），四值 verdict 与解析容错沿旧，另容忍 `reason` / `correction` 的显式 `null`（R-F-13）。测量里它判「相反」时八成成立、给的更正全部忠实，但只拦得住一部分无据的记忆——召回有限，这一点由 §3.4 与 §七 记账。输出 token 上限 1024 → 4096：测量里 glm-5.3-flash 在 1024 上限下有 14.23%（67 / 471）的调用拿不到有效判决——53 次是调用报错（输出额度被推理用完、正文为空），14 次是输出不可解析；批 E 的 `JUDGE_MAX_TOKENS` 同款处置。
- **输入**：记忆取产出侧脱敏之后的 title / body，原文取编码器看到的同一段（已脱敏、已截断）。更正正文再过一遍产出侧脱敏。
- **不丢弃**：更正可得就以更正入库；拿不到更正的相反留 pending 人审——不进检索可见集，也不丢。audit 的「作废旧条」在写入前没有可作废的行；直接丢弃不可恢复。换了更正的条目再过一次条目级判重，提醒型记忆的触发时刻随更正一并摘掉（R-F-14）。
- **不可证不拦**：测量前定下的规则——「拦下的条目里实际有据的比例超过 20%」时，不可证不作为拦阻依据。盲核下来，强判决器拦下的 23 条里 6 条不成立，其中不可证 3 条里 2 条不成立（读数见 §二）；只有「相反」这一判留作拦阻依据。合计读数踩线：6 条不成立里 4 条是盲核者自标拿不准的，全部改判或全部剔除都会让合计落回线下（§二）；规则三要定的是「不可证」的去向，这一判单独看的读数在两种算法下都在线上，裁定维持——留 pending 的代价直接落在评审队列（不可证 3 条里 2 条其实有据），照写的代价是少数确实无据的记忆照常 active，与不做校验时一致。
- **判定失败放行**：校验是增益件不是正确性前置，与横向对账同口径——任何失败（HTTP 4xx/5xx、连接不可达、解析失败）计数跳过，记忆照写 active，encode 主路不受扰。判定器长期失效时 encode 退回今天的行为，而不是全量进 pending。连续 5 次失败后本轮余下条目不再校验（每条计 `check_errors`）——判别端点不可达时每次调用都要等满超时，不设闸会让 encode 每轮为每条候选记忆白等一次。熔断器一轮一个、各 owner 共用；四个计数只记落库的记忆（R-F-15）。熔断只兜「调用失败」，不兜「慢而不坏」：判别端迟迟不回时，一轮 encode 最多被拖长「候选条数 × 单次调用超时」（60 秒）；专用超时或轮预算记欠账（§七）。判别端长期失效时 encode 照常写库，由监控器的 `encode_check_error_ewma` 规则告警（`check_errors / (check_checked + check_errors)` 的 EWMA 越过 `monitor.error_ratio_max`，窗取最近 20 个进样本的事件——零候选的轮不占名额；最小样本与冷却沿既有规则）。
- **开关与路由**：沿用 `[dream] audit_on_write`（缺省 true）——它现在同时管两道写入时检查（本节的纵向校验与 §3.3 的横向对账）；模型走 `chat_small`（缺省回落主模型），沿 audit 与横向对账的既有分层。
- **覆盖**：encode 的全部三种产物类型（episodic / user / feedback）都过校验。
- **报告**：`EncodeReport` 加四个计数，`dream.encode` 事件 payload 同名追加四键——`check_checked`（拿到有效判决的条数）、`check_corrected`、`check_pending`（相反无更正留 pending 的条数）、`check_errors`（没拿到有效判决的条数）。指标 `lingtai_dream_llm_tokens_total{pass="check"}`。
- **待审信号**：留 pending 的条目落 `memories.added`（actor `dream`，payload `{memory_id, scope, check, check_reason}`）——既有的「等人审」信号事件，统计页的时序柱图自然计入。
- **留痕**：更正与留审两种处置带判词入库——更正行的 `memories.approved` payload 加 `check: "corrected"`、`check_reason`、`draft_body`（被换掉的草稿），留审行的 `memories.added` payload 加 `check: "contradictory"`、`check_reason`；都是 additive 键，判词与草稿已脱敏。自动批准的安全网是「版本链可回滚 + events 审计」——更正行是判别模型写的一句话直接进可见集，原稿不在版本链里，所以落在事件里。
- **提醒型条目留审时**：草稿的 `trigger_at` 原样带着等人审；到期扫描只取 active，批准之后的下一轮扫描才触发。

设计裁定（执行中不改；改判另记）：

| 编号 | 裁定 | 理由 | 错了的代价 |
|---|---|---|---|
| R-F-1 | 判决器原样沿用，只挪时机 | 测量里这个 prompt 判「相反」的精度已核（八成成立、更正全部忠实）；另写 prompt 要另走一轮行为验证 | 错了是拦截效果不如测量读数，回滚是改一处调用点 |
| R-F-2 | 每条候选记忆一次调用，不按段批判决 | 批判决省 token，但输出对齐、漏项、条间串扰都要另写另验；先上逐条 | 错了是 encode 的 token 量比必要的多（见 §七 欠账 1） |
| R-F-3 | 有问题的记忆不丢弃 | 写入前丢弃不可恢复；pending 既不进可见集也不丢 | 错了是评审队列里多几条待人处理的记忆 |
| R-F-4 | 判定失败放行 | 增益件失败不该让 encode 停产；判定器坏了时退回今天的行为 | 错了是判定器失效期间有问题的记忆照常入库（与今天一致） |
| R-F-5 | 沿用 `audit_on_write`，不新增键 | 两道检查语义同类（写入时做一次）、取舍一致（要成本就都要省）；新增键多一个配置面 | 错了是想单独关一道检查的人没有开关（记欠账） |
| R-F-6 | 输出上限 4096 | 判决正文是一个小 JSON，余量全是推理空间；跨供应商通用 | 错了是病态模型单次校验最多多烧约三千个输出 token |
| R-F-7 | 校验放在条目级判重之后 | 有损重扫轮里已入库的好条不必再判一次 | 错了是零 |
| R-F-8 | 待审信号沿 `memories.added` | 既有「等人审」信号；另起事件种类要动目录、白名单、订阅面 | 错了是订阅方看到 actor 为 dream 的 added 事件（与文档口径一致即可） |
| R-F-9 | `audit_sample`、`audit_auto_confidence` 两个键退役 | 抽样面不复存在；置信门槛保护的是「自动作废已入库的记忆」这条路径，新设计里没有作废动作 | 错了是想要按置信度分流相反判定的部署没有旋钮（新设计里相反无更正一律留 pending 人审，比按置信度分流更保守；`confidence` 字段本批不读，测量里也没有它的读数） |
| R-F-10 | 退役面沿批 A 的先例 | 批 A R-A-2 / R-A-3 / R-A-5 已定：统计键恒 null、常量与目录项留作历史只读、存量数据不迁移 | 错了是存量部署升级后统计页或审计页少一类历史事件的标题 |
| R-F-11 | 不可证不拦，只有「相反」作拦阻依据 | 预登记规则三：合计 6 / 23 = 26.09%，不可证单独 2 / 3，都过了 20% 线；合计读数对 4 条自标拿不准的盲核判决敏感，不可证单独看的结论不受影响（§二） | 错了是少数确实无据的记忆照常入库 active |
| R-F-12 | 连续 5 次失败后本轮余下条目不再校验 | 判别端点不可达时每次调用等满超时；不设闸 encode 一轮白等「条数 × 超时」 | 错了是判别器偶发失败率高于约一成时，部分条目本轮没被校验（计在 `check_errors` 里，可见） |
| R-F-13 | `reason` / `correction` 的显式 `null` 容忍为空串 | 模型常用 `null` 表示「给不出更正」；按解析失败放行会让该留 pending 的条目照写 active，还给熔断器记一步（任务 1 评审 Minor 1） | 错了是零——`null` 本就没有更正可用 |
| R-F-14 | 换了更正的条目再判一次重，并摘掉草稿的触发时刻 | 更正可能恰与同 source 已入库的某条正文相同（有损重扫轮）；更正是另一句陈述，原提醒时刻对它未必成立（任务 1 评审 Minor 2、3） | 错了是极少数重复条目等 merge pass 收敛、少一条提醒 |
| R-F-15 | 熔断器一轮一个、各 owner 共用；四个计数只记落库的记忆 | 端点不可达是轮级属性，不该每个 owner 各付一遍超时；add 失败的条目不在库里（任务 1 评审 Minor 4、8） | 错了是多 owner 部署里后处理的 owner 有条目本轮没被校验（计在 `check_errors` 里，可见） |
| R-F-16 | 更正与留审带判词落事件（`check` / `check_reason` / `draft_body`，additive） | 自动批准的每一行要查得到「改了什么、凭什么」；更正行的原稿不在版本链里，不落事件就无处可查（整分支终审） | 错了是订阅方见到 additive 的新键，旧订阅方不受影响；新键里有草稿正文与判词（已脱敏）——经 webhook 原样外发、不随 per-user 抹除清理，与 `memory.due` 的正文同一边界（§七 8） |
| R-F-17 | 判别端长期失效由监控器规则 `encode_check_error_ewma` 告警，沿用 `monitor.error_ratio_max` 与既有窗、最小样本、冷却 | 校验失败一律放行，encode 照常写库，别的读数看不出校验已名存实亡；不新增配置键 | 错了是告警线（0.8）比行为门的通过线（5%）宽，判别端坏到八成调用以上才告警 |

### 3.2 audit pass 退役

| 面 | 处置 |
|---|---|
| `PASS_ORDER` | 七项 → 六项：`encode`、`upgrade`、`merge`、`profile`、`entity`、`promote`；分派臂、互锁测试、序锁与面外名哨同步 |
| `crates/lingtai-dream/src/audit_pass.rs` 与 `tests/audit_pass.rs` | 删除；`session_hint_of`（upgrade 在用）迁 `common.rs` |
| serve 调度 | `dream_sched.rs` 去 audit 分派臂与启动日志里的 `audit_sample` 字段 |
| 配置 | `[dream] audit_sample`、`[governance] audit_auto_confidence` 两个键删除（两实现、校验、示例配置、键集守卫测试、脚本）；存量配置带这两个键时启动失败并报出键名（既有口径，不设兼容期） |
| store 契约 | `random_active_episodic` 随唯一生产调用方删除：trait、sqlite / pg 两实现、两 `backend_bridge`、`views.rs`、测试调用点与三处跨 crate 测试 wrapper |
| `/api/stats` dream 段 | 六键不动；`audit` 进「退役键恒 null」组（与 `decay`、`quality` 同款），不再从 events 回放 |
| `dream.audit` 事件常量、种类目录项、审计浏览白名单 | 保留作历史只读，注释标注已退役 |
| `invalidation.by_audit` | 保留：读的是存量事件，退役后不再增长 |
| `ConflictKind::AuditUnverifiable` 与评审页「审计不可证」标签 | 保留：存量 conflicts 行与两后端的 CHECK 约束要读；文档标注不再有生产者 |
| `scripts/devlog-bootstrap.sh` | 去掉 `audit_sample` 行与 `DEVLOG_AUDIT_SAMPLE` |
| Web UI 统计页 | `PASS_NAME` 与摘要键表去 `audit`；两语 `stat.pass.audit` 键删除 |
| 文档 | architecture / configuration / api / testing / frozen-contracts / recipes / README 两语 / CLAUDE.md 的 pass 数与 audit 段随动 |

### 3.3 与横向对账的关系

encode 里从此有两道写入时检查，共用开关与 `chat_audit`，先后有序：

- **纵向校验**（本批）：新记忆 vs 它的源段原文。不需要嵌入；部署里没配 `[llm.embedding]` 时它是唯一的自动检查。
- **横向对账**（既有 `cross_check`）：新记忆 vs 同 scope 的既有记忆。需要嵌入，没有嵌入配置时整条不判（`Gated`）。

纵向在前：源段撑不住的记忆不进入横向对账；留 pending 的条目也不进入。

### 3.4 本批不做

- 按段批判决（R-F-2）。
- 「过度概括」——事实有据但强度写过头的记忆（校准样本 75 条里 7 条，见 §二）。校准样本里的 7 条过度概括，强判决器两轮一条没拦；小判决器只覆盖其中 4 条，也没拦（校准样本与判决矩阵的对齐表，测量记录 §六）；要治得动 encode prompt，另起批次。
- upgrade / promote / merge 的产物不做纵向校验——audit 从来只覆盖 encode 的 episodic 产物。

## §四 配置与升级须知

| 键 | 本批之后 | 说明 |
|---|---|---|
| `[dream] audit_on_write` | 缺省 `true`，语义扩为「encode 写入时的两道检查」 | `false` = 纵向校验与横向对账一并短路 |
| `[dream] audit_sample` | 删除 | — |
| `[governance] audit_auto_confidence` | 删除 | — |
| `[llm.chat_small]` | 不变 | 纵向校验、横向对账、entity / merge / promote 走这一段。判别模型越弱，调用失败越多、整轮 encode 越慢（读数见 testing §2 的批 F 行为门，2026-12-15；§七 4） |

升级须知：

1. 带这两个已删键的存量配置启动会失败，错误报出键名；手删这两行。两份样例配置的 `[dream]` 段此前都带着**生效的** `audit_sample = 20`——照样例配出来的部署升级都会撞上；`audit_auto_confidence` 在样例里只是注释行。
2. encode 的模型调用变多：每条候选记忆多一次判别调用。按测量的记忆密度（每段 4–6 条），encode 阶段的 token 总量约为原来的 2.2–3.4 倍（判别调用看的原文与编码调用是同一段，每条记忆多付一次；读数见测量记录）。不想要就把 `audit_on_write = false`，两道写入时检查一并关掉。
3. 留 pending 的 encode 产物不进检索，直到在评审页批准；它们带 `lt:t:` 源指针，可以回看源段，判词在它的 `memories.added` 事件里（评审页暂不显示）。带提醒时刻的条目在批准前不触发。
4. `/api/stats` 的 `dream.audit` 从此恒 null；已有的 `dream.audit` 事件仍可按种类浏览。
5. 判别模型是思考模型时，每次校验更慢、输出 token 更多（读数见 docs/testing.md §2 的批 F 行为门）。
6. 事件 payload 的 additive 键：encode 的更正行，`memories.approved` 加 `check` / `check_reason` / `draft_body`（被换掉的草稿正文，已脱敏——webhook 订阅方收到全量 payload）；留审行，`memories.added` 加 `check` / `check_reason`。
7. 指标标签 `pass="audit"` 不再产生，新增 `pass="check"`；`monitor.alert` 多一种 `rule` 取值 `encode_check_error_ewma`。
8. 订阅了 `dream.audit` 的 webhook 升级后不再触发（该种类不再有生产者）。

## §五 测试与行为门

**wiremock 测试**（随全量门）：

- `write_check` 模块：四种判决的解析；围栏与闲聊包裹的容错；更正缺省为空串；未知 verdict 与坏 JSON 归解析失败；输入体形状（`memory.title` / `memory.body` / `transcript_content`）与 prompt 逐字；请求的 `max_tokens`。
- encode 接线：有据照写 active 并落 approved；有更正时正文被换、标题不带；相反无更正留 pending、落 `memories.added`、不落 approved、不做横向对账；不可证照写 active；判定失败放行并计 `check_errors`；连续失败到阈值后本轮不再校验；`audit_on_write = false` 时零调用零漂移；三种产物类型都过校验；四个计数进报告与 `dream.encode` 事件 payload；留 pending 的条目不进横向对账（库里有同 scope 的 active 近邻，照写的条目会走到对账的 LLM 裁决）；`correction: null` 按无更正处置；更正后判重与摘触发时刻；熔断器跨 owner 共用。
- 既有横向对账的三条测试随新调用序改（校验调用先于对账调用）。
- 退役面：`PASS_ORDER` 序锁；stats `audit` 键恒 null 且带存量 `dream.audit` 事件造数；键集守卫；`random_active_episodic` 的测试调用点删除。
- 更正与留审的留痕：approved 行的 `check` / `check_reason` / `draft_body` 与 added 行的 `check` / `check_reason` 精确等值；照写的行不带留痕键；判词与原稿脱敏后才落事件；被判重跳过的更正行不留 approved（`tests/write_check.rs`）。
- 监控规则 `encode_check_error_ewma`：样本函数的三条不进样本路径；告警、冷却与最小样本门的两侧；零候选的轮不占样本窗名额（`monitor_sched.rs` 的单测与集成用例）。

**行为门**（真模型；通过线先于读数定死）：

- **F-B-1 端到端残余率**：新二进制，私有 serve，编码模型本地 Qwen3.6-35B（配置了 `enable_thinking = false`），判别模型 glm-5.4，语料与测量相同（75 段）。读 `dream.encode` 的四个计数；然后把库里的 active episodic 记忆交给**旧冻结二进制**的 audit pass 全量复判一轮（同一判决器）。通过线：复判的相反与不可证合计不超过复判条数的 3%；`check_errors / check_checked ≤ 5%`。线的来历：测量的首轮拦截率是 4.46%（§二）；同一个判决器对已放行的条目再判一轮，四份快照的改判率是 0.85%–2.14%——3% 高于这个噪声底、低于不校验时的基线。这条线最初写的是 1%，在行为门开跑之前改定：1% 落在同判复测的噪声范围里，照它判会把判决器自身的随机性记成接线失败。
- **F-B-2 产出量与金标**：`lingtai eval --encode-quality`（内嵌 19 条金标），同一编码模型下校验开 / 关各跑两遍；两臂的其余 pass 全关（经 `LINGTAI_EVAL_EXTRA_TOML` 注入 `[dream]` 段：`schedule_secs = 1`、`upgrade_scan = 0`、`merge_scan = 0`、`profile = false`、`promote_scan = 0`——评测臂缺省把四个 pass 全开；extra 一旦带了 `[dream]` 段，评测臂就不再自己追加 `schedule_secs = 1`，不写调度会落回缺省间隔）。通过线：开的时候 `gold_recall` 比关的时候低不超过 5 个百分点，`precision` 不低超过 2 个百分点；同配置两遍之间的差当噪声尺子。
- **F-B-3 小判别模型读数**（只记读数，不设通过线）：同 F-B-1，判别模型换 glm-5.3-flash。记它拦到多少、留 pending 多少、调用失败多少、慢多少——配方与配置参考里「判别模型越弱，调用失败越多、整轮越慢」这一告诫的读数依据（testing §2 的批 F 行为门，2026-12-15）。

## §六 业界对标

| 产品 / 框架 | 做法 | 来源档次 |
|---|---|---|
| mem0 | `add()` 时两阶段：抽取，再与既有记忆对照决定 ADD / UPDATE / DELETE / NOOP。没有对已入库记忆的周期性抽查，也没有单独的「对照原文核实」步骤 | 已核实（论文 arXiv 2504.19413 全文、官方文档 memory operations） |
| Zep / Graphiti | 每个 episode 入库时抽实体与事实，每条事实都追溯到产生它的 episode；逐个顺序入库，后来的要看到先入库的实体与事实 | 已核实（GitHub README、论文 arXiv 2501.13956 摘要） |
| LangMem | 写入时由 LLM 决定扩展还是合并记忆状态；会话中的主动形成与会话间的后台形成，都发生在摄入时 | 已核实（官方概念指南） |
| RAGAS faithfulness | 「响应里的断言被上下文支持的比例」：先列断言，再逐条对照上下文 | 已核实（官方文档） |
| Vectara HHEM | 评「摘要与源文档是否事实一致」的模型与榜单；只评能对照源文档的一致性 | 已核实（GitHub README） |
| AIS（arXiv 2112.12870） | 「模型输出的陈述是否有源可归」的评估框架（人工标注） | 已核实（摘要） |
| Liu et al. 2023（arXiv 2304.09848） | 带引用的生成里，平均只有 51.5% 的句子被引用完全支持 | 已核实（摘要） |
| TensorFlow Data Validation | 校验机器学习数据、按 schema 推断与异常检测 | 已核实（README）；「校验放在管道入口、不回头抽样已存数据」是本文的归纳（知识面） |

对标结论：

1. 表内三家记忆产品（mem0、Zep / Graphiti、LangMem）的写入路径都是「入库时处理一次」：抽取、与既有内容对照、留来源追溯。表里没有一家对已入库的记忆做周期性随机抽查去对照原文。LingTai 的 audit pass（每小时随机抽 20 条重判、无水位）在这个对标里是孤例，而且它的判决输入是不变的，事后判并不比写入时判多知道什么。
2. 「产出是否被源支持」在业界是评测时的读数（faithfulness / factual consistency / AIS），用来决定要不要在写入路径上加闸，而不是常驻的抽样 pass。本批的测量就是这一步：读数说明要加，于是加在写入路径上，判一次。
3. mem0 等产品不做纵向核实，一个推断是它们的定位是「尽量多记」（按产品定位做的归因，没有核对过各家的设计说明）；LingTai 的定位带治理（pending 人审、版本链、评审队列），encode 产物又直接自动批准——本地 Qwen3.6 做编码模型时校正后的无据率是 11.1%，对「自动批准」这条默认路径是实的，加一道写入时校验与产品已有的治理面同向。

## §七 欠账与顺带发现

**欠账**

1. 按段批判决：一段的候选记忆并成一次判别调用。实测逐条判决的输入 token 合计是编码调用的 3.96–5.60 倍（测量记录 §六），并成按段判能省多少没有测过（推断：降到几分之一）；要先写 prompt 并在测量的快照上对照逐条判决验证一致性。
2. 「过度概括」：事实有据但把一次做法写成「必须 / 禁止」的记忆，判决器放行。属于 encode prompt 的口径，另起批次。
3. `audit_on_write` 不能单独关纵向校验或横向对账（R-F-5）。
4. webhook 订阅的种类选择器里，`dream.audit` 目录项为旧事件的标题而保留，订阅它不会再触发——与批 A 留下的 `dream.decay` / `dream.quality` 同一个欠账（给目录项加退役标记、选择器置灰）。
5. 评测算臂 `lingtai eval --encode-quality` 的 19 条金标偏少，F-B-2 的噪声尺子不窄；金标要经人工 PR 演进。
6. 判决器的召回：校准认定的 5 条无据或相反的记忆，首轮只拦到 1 条；没拦到的多是「局部相反」——核心事实有据，某一个要素与源文相悖。提高召回要么改判决 prompt（R-F-1 的前提就不成立了，要另走行为验证），要么同一条多判几次取并集（代价按次数线性涨）。
7. 判别调用没有专用超时或轮预算：熔断只兜调用失败，判别端「慢而不坏」时一轮 encode 最多被拖长「候选条数 × 60 秒」。
8. 评审页的 pending 段不显示写入时校验的判词（判词在 `memories.added` 事件的 `check_reason` 里）。留痕键里有草稿正文与判词：`/api/events` 的投影不出它们（只出 id 键），`/api/audit` 与 webhook 投递看得到全量 payload；与批 E 的 `memory.due` 正文一样不随 per-user 抹除清理——抹除时要不要按 `memory_id` 清掉事件 payload 里的正文键，是跨批（E、F）的待裁定项。
9. 留 pending 的条目跨有损重扫不去重：草稿逐字相同的会被条目级判重拦下，编码输出漂移的会再入库一条近似的 pending 行（pending 行不进归并级，无人收敛）。
10. 其余判别类调用的输出上限仍是 512–1024（横向对账 1024、归并 1024、晋升 512、实体消歧 1024）：思考模型做判别端时同样会把额度花在推理上、正文为空。

**顺带发现（批前已有，不在本批范围）**

1. **dream 的 LLM 调用超时会让一段编码永久丢失**。`lingtai-llm` 的 chat 客户端缺省 60 秒总超时，dream 各 pass 没有配置项；超时不是连接错误，`is_unreachable` 判否，于是走「单条失败、水位照推」——该段不重试、不计入行级 fail 计数。测量里 glm-5.4 做编码模型，75 段里 30 段（40%）这样丢掉（每段 50–60 秒）。慢端点或思考模型做编码模型时，这是静默的数据丢失。
2. **encode 的调用失败日志只有地址**。`encode.rs` 的 `error = %e` 只打外层错误的 Display（`POST <地址>`），状态码与原因在错误链里没打出来；调度器各 pass 臂的失败日志同样只打 Display。
3. 旧 audit 的判决调用在思考模型上约一成正文为空（输出上限 1024 被推理用完）——写入时校验随判决器迁走时把上限提到 4096（R-F-6）；其余判别类调用的上限没有动（欠账 10）。
4. 判决器的强弱差得远：测量里同一批记忆上强判决器首轮拦 10 条、小判决器两轮共拦 5 条，并且小判决器 14.23% 的调用拿不到有效判决（读数见 §二）——那是输出上限 1024 下的读数，小判决器的调用大多败在「输出额度被推理用完」。写入时校验把上限提到 4096 后，行为门 F-B-3 里它的更正数与强判决器持平，代价是调用失败更多、整轮耗时约两倍（testing §2 的批 F 行为门，2026-12-15）。
5. `static/js/stats.js` 的 `dreamSummary` 给 audit 列的键 `["checked","flagged"]` 里 `flagged` 早已不存在于事件 payload——本批随统计页改动一并清掉。

## §八 执行记档

（批次执行时滚动填写：执行形态、提交序列、执行中的改判、行为门读数、审查轨迹、停在合并确认点与合并时随动。）
