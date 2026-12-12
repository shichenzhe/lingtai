# 灵台第六轮 backlog：仓库内 follow-up 线索盘点（2026-12-06）

**性质**：round5 全终结（b24 落地 / b25 终结 / R5-C 记档）后的**内向轮**——与 round1–5 的外部业界侦察不同，本轮扫描面是仓库自身的记档债务：testing.md 读数档案、specs 递延池、SDD 账本观察项里所有「属后续批 / follow-up / wave 2 / 观察项」标记。同日外部侦察无增量（round5 刚扫完全部主要玩家），仓库自记的债是确定有值的扫描面。

---

## 一、真实候选（记档明确、未经裁定终结）

### R6-A：same-slot supersession 触发器产品化（StaleBench 实证的落产）

| 维度 | 内容 |
|---|---|
| 事实源 | testing.md §2.1 supersession 臂（B1 wave 2，2026-12-01）：写入流内 LLM 同槽判定（仅更早年份候选）+ 状态面软失效 → **full_corpus c@1 +30.2pp / contamination@5 −18.8pp**；但触发器在 **eval driver 脚本侧**（ingest 时流内 LLM 调用），生产路径没有。218 行记档原文：「productizing that trigger is follow-up work, distinct from the mechanism these readings prove」 |
| 差距实质 | 生产写入路径（Rewrite 触发软失效已有）缺「新事实与既有同槽事实」的自动检测——同槽矛盾现在只靠 dream on-write cross_check（矛盾向）覆盖，「同槽换值」（同主体同槽位的新值）不是矛盾但需要取代语义 |
| 形态（裁定点 R6-A-1） | 候选挂点：① dream 新 pass（supersession）；② on-write cross_check 的第六裁决（`supersede` 已有裁决值——扩 its 判定面）；③ serve 写入门前置钩子。成本面：每条写入一次 LLM 判定（须 `[llm.chat]` 在场 + 配置键可选 + 缺省关零漂移——extract_on_add 先例） |
| 风险 | 中（代码批 + LLM 成本门槛设计 + false-positive 面——StaleBench 实测 live ~10% FP，生产面需更保守判据如年份/时间约束） |
| **裁定（2026-12-06）** | **挂点 = ② on-write cross_check 第六裁决**（用户裁定；`supersede` 裁决值已存在，扩其判定面）——**落地（b26/M105，2026-12-07）** ✅：prompt v2 同槽教义（同主体同槽位+event_date 时间先后，JSON 契约不动）+ `event_date_of` 底账回溯（resolve_pointer，无指针/反解不出→null 不回落行时间）+ 时间倒挂硬守卫（双在场且旧晚于新→降级 new_suspect 人审；单方向硬拦）；骑 audit_on_write 零增量 LLM 成本；test-all rc=0 + accept-m3 全臂绿（PG 段真跑）。spec: docs/archive/specs/2026-12-06-lingtai-m105-supersede-crosscheck-design.md |

### R6-B：b16 sensitive 零产出根修（redact 粒度）

| 维度 | 内容 |
|---|---|
| 事实源 | b16 encode-quality 首跑观察项（SDD 账本 2026-12-06）：sensitive 类 **PROD=0**——encode 对含明文凭据的 transcript 整段零产出，**非密钥事实（限流 120 次/分、备份策略）被连带丢弃**；原文：「观察项：redact 粒度（按段丢弃 vs 按事实过滤），修 encode 属后续批」「sensitive 零产出观察项留待后续批」 |
| 差距实质 | 现行 redact 命中 = 整段不进 encode（fail-safe 保守面）——安全但过度：含一个凭据的段里全部非密钥知识丢失。**M106 根因复核勘误（2026-12-07）：此表述不成立——管线早已全链替换式（ingest scrub / 输入侧先脱敏后截断 / 产出侧替换），不存在「整段不进 encode」路径；真因是 encode 模型见 `[REDACTED:*]` 标记放弃整段（模型认知面）** |
| 形态（裁定点 R6-B-1） | 候选：① redact 替换后照常编码（凭据已替换为 `[REDACTED:x]`，段内其余事实保全——泄露面取决于 redact 库 16+ 模式的覆盖度）；② LLM 事实级分流（密钥事实丢弃、非密钥编码——判定失误即泄密，风险最高）；③ 维持现状记档（保守面是特性）。**安全权衡需用户裁定** |
| 风险 | 低-中（代码批小；风险全在安全口径选择——①依赖 redact 库无漏网，②依赖 LLM 不失误） |
| **裁定（2026-12-06）** | **口径 = ① redact 替换后照常编码**（用户裁定）——b27/M106 排队，随 M105 后收口 |
| **落地（b27/M106c，2026-12-07）** | ✅ 三步收敛：M106 system 增补段（落码但真模型无效——sensitive 仍 PROD=0）→ M106b user 面条件前缀（亦无效 0/3）→ **M106c 三件套终形态**（控制实验矩阵：仅 system 0 / 仅 user note 0/3 / 双路 2/3 / note+标记内联 2/3 / **三件齐 3/3**——标记自解释 `[REDACTED:<类>（此处原为敏感信息，已由系统脱敏移除）]` 是必要成分）。终验 recall 0.889→**0.944**（sensitive 首次出活）+ 安全面双核零回显；`secret-db-password-redact` 仍 0（概率残留，已知边界）。详 testing.md §1.6 双语 + SDD 账本（本地） |

### R6-C：LongMemEval 宽窗臂补跑 + supersession judge 增强（读数补全，零生产代码）

| 维度 | 内容 |
|---|---|
| 事实源 | testing.md §2.1：①「The LongMemEval wide-window arm was not completed — local endpoint instability」——宽窗曲线只有 LoCoMo 单语料读数；② supersession 臂 honest limits：「judge recall ~0.33……a stronger judge (two-stage subject extraction, larger model) is pure follow-up headroom」 |
| 形态 | ① LongMemEval 宽窗臂重跑（端点已就绪——omlx bge-m3/Qwen3.6 活，M104 追加跑次同环境）；② supersession judge 两阶段主体抽取臂（StaleBench driver 脚本侧改动，不入仓库）。**领取裁定后侦察（2026-12-06）**：②的 StaleBench 外围环境（数据集 + driver 脚本）已不在本机（/tmp 与 home 无命中，driver 当时在仓库外现无存档）——重做需重建 clone + 数据 + driver 脚本，成本不成比例于「headroom 量化」性质，**②记档押后**；本轮只收① |
| **跑次处置（2026-12-06 夜）** | top-200 配方首发被用户裁定废弃（与 LoCoMo 宽窗臂配方不可对照）→ 已杀；**23:2X 按对齐配方重发**（`--k 5,20 --qa-judge --qa-context-top 10 --qa-transcript-ctx-budget 28000`，EXTRA_TOML=omlx embedding+chat(Qwen3.6,thinking off)+transcript_enabled；nohup 落 /tmp/lingtai-eval/lme-wide-x2.json）——跑完回填 testing.md |
| **落地（①收口，2026-12-07）** | ✅ 宽窗重发 57min 完成：**QA 0.4714（较 16k 窗 T 基线 0.3857 = +8.6pp）**、r@5 0.4981 / r@20 0.7202 / MRR 0.5152（n=420/500，80 无锚跳过）——宽上下文正增益第二语料复现，同向 LoCoMo ×2 臂且更陡；testing.md 双语回填（§2.1 缺口句收口 + M91 LME ×2 表 + 检索面不逐位可比注记 + `mode` 标签瑕疵记档）。**②维持押后**（环境重建成本不成比例） |
| 风险 | 零-低（①纯评测跑次；②押后） |

### R6-D：工程效能包——验证环节三类机械税（30 天 PR 慢度分析落产）

| 维度 | 内容 |
|---|---|
| 事实源 | 2026-12-06「最近 30 天 PR 慢度分析」：50 merge 仅 9 个 >8h，慢因 = **长命分支 × 高频 main（日均 1.7 merge）× 串行验证队列**三乘积。量化：**6/50 合并撞冲突**（m50-ldap 9 文件 / M91 transcript 8 文件——docs 双语面各撞一对，冲突面直接翻倍）；**5 个纯 fmt 收编/漂移修复提交**（批 15b 原话「落码后漏跑 cargo fmt 的机械修复」）；SDD 账本 fmt 回合每批 3–11 次（b12b/b14 达 11）；test-all 无计时埋点（grep date/SECONDS 零命中），曾因宿主 load>4 IO 饥饿挂死数小时、表象伪装成代码回归（记忆 accept-m3-psql-shim-and-io-starvation 实证）；评测与 test-all 同 15436 实例互斥（单写者守卫实例级） |
| 差距实质 | 三类税全是机械/环境面，零产品代码：① fmt 漂移靠人肉门禁回合兜底（core.hooksPath 空，**全仓无任何 hook 基建**）；② test-all 四段无计时、无启动 load 守卫（仅 run_in_background timeout 2h 兜底，且曾双跑并行 tee 交错写日志的误判事故）；③ accept-m3 psql 容器垫片 + 评测实例隔离方案只活在会话记忆，未入仓成脚本/文档 |
| 形态（裁定点 R6-D-1） | ① pre-commit hook 跑 `cargo fmt`（落地改动文件；含 --no-verify 逃生口与 merge commit 短路）；② test-all.sh 四段计时埋点 + 启动前 `uptime` load>4 warn（建议错峰非硬失败）；③ 垫片与实例隔离方案固化（scripts/ 垫片生成器或 docs/testing.md 运维节入档）——三件相互独立可拆领。**附规约建议（非代码件）**：>8h 长命分支收工前 rebase onto main（M91/M96 两笔冲突税均为「过夜撞车」）；docs 英文镜像 merge 前单点生成（削双语冲突面）。**落地（b29，2026-12-06）**：①②③ 全收口——`.githooks/pre-commit`（本机已 `core.hooksPath` 激活；三条路径实测：归一重暂存 / 不一致跳过告警 / 无 .rs 静默）；test-all 段计时 + total 行 + load1>4 WARN（EXIT 标记行格式不动）；垫片与 load 错峰知识入 testing.md §5.3 双语；规约两条留记档待用 |
| 风险 | 零-低（脚本/hook/文档面；hook 需处理 merge commit、非 cargo 根目录、无改动文件三短路） |

---

## 二、盘点剔除（记档已有裁定/远期，勿重复立项）

| 线索 | 前裁决 | 处置 |
|---|---|---|
| HEAMS 用户主权面（STALE/Erasability） | **2026-12-01 用户裁定押后**（框架影响力未证实——10 stars、无第三方复跑生态；用户主权是灵台已证强面） | 维持押后 |
| StaleBench BM25 top-2 嵌入修复 | 记录为 deliberately not armed（store-all 口径纯度选择） | 不立项 |
| 更强嵌入模型（deep tail） | architecture §10 长期候选（r@20 平台已修正是构造限，目标改深尾） | 远期 |
| ERP 第二语料源 | M35 递延（协议转换器后接）——语料在用户域 | 用户域 |
| type 路由机制（A3-2） | M35 递延（gold 面单一化是载体问题，依赖语料扩） | 依赖 R6 语料面 |
| 图 2.0 重议 | M35 递延→M47 entity graph 已落地消费形态，结构面（排序内第三路）A/B 判负已终 | 已了结 |
| 类型化边 kind 列 | M21 递延（additive 远期可补不破 schema） | 远期 |
| eval 逐查询明细键 / 观测增强（encode warn 带体） | M35 递延池小项——部分已随 M40/M37 收口 | 已了结 |

---

## 三、批次草案（供裁定）

| 批 | 主题 | 条目 | 理由 |
|---|---|---|---|
| b26（M105） | 写入同槽取代产品化 | R6-A | ✅ **已落地（2026-12-07）**——StaleBench 实证机制生产化（同槽教义+时间倒挂硬守卫进 on-write cross_check，零增量 LLM 成本） |
| b27（M106，可选） | encode 敏感段粒度根修 | R6-B | ✅ **已落地（2026-12-07，M106c 三件套）**——根因反转（代码面早已替换式，真因模型弃段）+ 实验矩阵定稿三件套（标记自解释+双路说明）；recall +5.5pp，sensitive 首次出活 |
| b28（可选，随手） | 读数补全 | R6-C | 零生产代码；可随任一批搭车或单独收口 |
| b29（可选，随手×3） | 工程效能包 | R6-D | ✅ **已落地（2026-12-06）**——fmt hook / test-all 计时+load 守卫 / 垫片入档三件全收口，零产品代码（rust 源零改，四门免复跑论证沿批 13 先例） |

**M 编号**：从 M105 起（M104 已占用）。

---

## 四、来源

- testing.md §2.1（supersession 臂 honest limits / LongMemEval 宽窗臂缺口 / 218 行 productizing 记档）
- .superpowers/sdd/2026-12-06-lingtai-encode-quality-eval/progress.md（b16 观察项原文）
- round3 spec §七回标（HEAMS 押后裁定原文）
- 本轮盘点 grep 面：docs/testing.md + docs/archive/specs/*（follow-up/后续批/wave 2/观察项/递延 全词扫描）
- 30 天 PR 慢度分析（2026-12-06：50 merge 时长/提交节奏统计 + merge 正文冲突标记统计 + SDD 账本 fmt 回合频次 + hook 基建核查）→ R6-D
- 记忆 accept-m3-psql-shim-and-io-starvation（IO 饥饿挂死实证 + psql 垫片命令全文）→ R6-D-③
