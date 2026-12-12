# 灵台竞品差距第三轮 backlog（2026-11-30）

**性质**：第二轮（2026-11-28，全收口）与 M93 跟进池清偿之后的增量轮。三路并行调研（记忆平台组增量 / 编码器原生组增量 / 新玩家+盲区维度），窗口重点 2026-11-15~11-30（路 3 盲区维度放宽至 09 起）。全部一手来源（官方 changelog/releases/blog/定价页/arXiv/AML 归档页解析）。

**本轮两条主线判断**：
1. **竞品自托管/开源面系统性收缩**（Zep 11-04 物理删除社区版代码+MCP server 示例、Honcho 双仓 404〔11-30 实测〕、Letta 开源端停滞、Mem0 开源仓仅安全修复）——灵台「Rust 单二进制+install 五 target+真自托管」的差异化空间被竞品主动让出，**机会面大于差距面**。
2. **记忆安全/信任分级产品化起势**（A5 域升级证据三处同窗：Basic Memory trusted/locked+宿主验证解锁+受信笔记直通 MCP skills;Zep 治理面收费化;Bilinc 以 verifiable/versioned memory 登顶 DolphinBench 第三方复跑）。

---

## 一、防误报复核剔除（勿重复立项）

- **HA/多副本拓扑（伪差距）**：业界自托管参赛系统清一色单实例 SQLite/单机 PG（AML 全榜一手观察）;托管三家 HA 黑盒无一手数据。灵台 PG 单写者+SQLite 与自托管全同构。
- **MemoryDojo/MOSAIC**：空模板/查无——不存在，勿入。
- **RAW-RAG/Cordmem/plain-memory/MemTrace**：工程派生件无独立思想（其引用的 ReFind 论文〔原始日志直搜对抗结构化记忆〕值得记档——灵台原始轮直灌路线外部互证 +1）。
- 已覆盖确认：Zep bi-temporal（10-29 博客）、Cognee 团队规则/PII、Mem0 Temporal Search、编码器八家窗内「memory」条目全为 RAM/泄漏/修复类工程项。
- 在飞（M91）不计：transcript 段级检索/会话排序/时间标注/窗口打包/框架标签/蒸馏三臂。
- 治理债已清（M93）：图邻域 TTL/UI TTL/v21 自愈/夹具等。

## 二、真差距总表

### A 档：能力升级（零件多、快兑现）

| # | 项 | 实质 | 来源/证据 | 复核 |
|---|---|---|---|---|
| A1 | **Skills-over-MCP 供给面**〔2026-11-30 回标：E1 先行已成——M94 合并 main（rmcp 3.12+2026-07-28 代际）；**2026-12-01 终局：已收口=M95**（merge ab79fcc，DB 直供+订阅点亮；详见 §六）〕 | 灵台 skill 产物（gen skill-md/M92 skill_read 工具）升级为**经 MCP skills 面分发**（Claude Code 2.1.332 `server:skill` beta〔11-24〕/ OpenCode MCP skills 逐项批准〔11-29〕/ MCP 官方 Agent Skills 文档页/Zep Agent Skills 收费卡位）。M92 是工具形态，非 skills 供给形态——升级而非补课 | 路 2+路 1 交叉，五处同向 | ✅ 代码库核实形态差异 |
| A2 | **prospective memory（到期触发记忆）** | `trigger_at` 类记忆+到期事件（经 webhook/调度投递）——记忆层品类**真空**（Mem0/Zep/Supermemory 无 reminder 面;完整形态只在个人 agent 品类 talorys）。灵台基础设施全在：TTL 调度、webhook 投递（M64/M72）、审批面 | 路 3 B4 | ✅ `trigger_at/remind` 零命中 |
| A3 | **决策记忆生命周期（rejected 标记）** | 被否决方案再次命中时标注/告警（deja-vu `promote --state rejected`，Trendshift 日榜 #1）——deprecate+feedback 信号低改造成;对应 AML textual D 列（Memory Governance）得分项 | 路 3 A2 | ✅ 状态机无 rejected |
| A4 | **记忆信任分级产品面**（上轮 A5 升级） | untrusted 标记位（M86）之上做显式信任分级（trusted/locked/宿主验证解锁）+ 投毒检测落 conflicts 审阅队列（M86 A3 已建）。业界从基准讨论走向产品面（Basic Memory 11-26/27;E²-Mem 检索面 redaction 互补形态） | 路 1+路 3 | ✅ untrusted 单级在 |

### B 档：评测面（治理能力变现）

| # | 项 | 实质 | 证据 |
|---|---|---|---|
| B1 | **StaleBench + HEAMS 双参评**〔2026-11-30 回标：解锁——M91 已合并 main；**2026-12-01 第一波已跑：StaleBench 首读数入档 testing.md §2.1（八配置对照，主战场 anchor_free 灵台+time c@1 0.712 与官方 time-rerank 0.737 同档）；**2026-12-01 第二波 supersession 臂已跑：contam@5 全六配置收敛 8-23pp（全生态唯一），full_corpus c@1 反升 +30.2pp**——HEAMS 评估后押后（框架影响力未证实+确认已强面边际低，见 §七）〕 | StaleBench 真可用（892 条真实更新事实+frozen evaluator+EACL 2027;结论「无日期时相似度检索 53-59% 返回陈旧版」**正面背书灵台 bi-temporal+M91 时间标注路线**）;HEAMS（Mila，Apache-2.0）五维含**用户主权**（编辑/删除/保留/召回）——恰是灵台审批/抹除/TTL 强项，托管三家无人参评 | 路 3 B5 |
| B2 | **DolphinBench 第三方复跑**（上轮 B1 升级） | Bilinc 范式（官方 harness+全量评分文件+sha256 封印+verify.py 自发布，443/600@$55.61 超 Mem0 自报）——不经主办方出公信读数;任务完成制+成本 Pareto 与现有口径互补 | 路 1 |
| B3 | **AML Cycle 3 效度跟踪**（决策情报） | Cycle 2 效度缺陷曝光（Issue #30/31/32：前十名次统计不可区分〔分差 1.27<1 SE〕、H1 与 Overall 相关 −0.75 疑奖励空检索、noisy 条件无效）——**高召回+治理型系统在 H1 结构性吃亏**;Cycle 3 未开放未预告（11-30 实测）。跟踪契约修复再定投入 | 路 1 |

### C 档：检索算法（攻 AML B 列多跳短板）

| # | 项 | 实质 | 证据 |
|---|---|---|---|
| C1 | ~~**检索面互补性选择**~~（**已收口判负 2026-12-01**） | 查询重建残差作「尚未覆盖信息」代理做增量选段（PaiMem AML #4，Evidence Recall@100 91.5→97.2）——插在 rerank 之后、窗口打包之前;MMR 之外的残差代理法。**终局**：两步协议第一步 MMR 臂四跑（LoCoMo 真实语料 QA 消费面 λ=0.7/0.5/0.3）全负、multi-hop 分层单调恶化——「选择面多样性帮助多跳」被证伪;按协议第二步 MemPursuit 残差形态不实现（同插槽同信号源+双路稀释结构因素对残差法同样成立）。读数全文=docs/testing.md §2.1 C1 块双语 | 路 3 A1 |
| C2 | 同分 newest-first（参考记档） | 被覆盖旧值永不压过新值的廉价排序修复（uuyz AML #6）——灵台 recency_boost 部分覆盖，与 bi-temporal 隐身互补 | 路 3 A1 |

### D 档：叙事/文档（写作成本极低）

| # | 项 | 实质 |
|---|---|---|
| D1 | 成本/延迟同口径表 | p50/p95 检索延迟+每千次检索 token/本地算力成本入 docs/testing.md——对照 Supermemory 187ms/$5 per 1M、Mem0 +1ms;**托管三家给不出自托管口径** |
| D2 | 中文能力显性化 | tantivy+jieba+bge-m3 的 CJK 一等公民处理写成卖点+中文读数——美系三家零声明的空位;中国生态（AML 榜）CJK trigram/bigram 是标配动作 |
| D3 | 拓扑声明 | 「单写者=一致性边界」架构声明（对照业界 HA 黑盒） |

### E 档：中期工程

| # | 项 | 实质 | 备注 |
|---|---|---|---|
| E1 | **MCP 协议代际升级**〔2026-11-30 回标：**已收口=M94**（rmcp 0.6.4→3.12.0 + sessionless/discover/subscriptions 端点/OAuth iss；事件订阅分发循环 defer M95）〕 | 2026-07-28 版：stateless/`server/discover`/MRTR/`subscriptions/listen`/Deprecate Roots·Sampling·Logging;客户端已 newest-first 探测（OpenCode 11-23）。`subscriptions/listen` 与灵台 webhook/事件回放同构——一次升级打通「事件订阅+技能供给」两面 | rmcp 0.6 现状;实施前核上游对 2026-07-28 支持度 |
| E2 | **Coding 记忆赛道适配** | AML Coding 组 1.8B tokens/300 实例成本届最大赛道，灵台零对标;PDF/回注/sources 管线离「工程经验记忆」只差 benchmark 适配层 | InsightMem 63.33% 可参照 |

## 三、记档不立项（机会面，放大既有优势）

- **开源收缩趋势**：Zep/Honcho/Letta/Mem0 四实证——README/发布叙事的一等素材。
- **企业定制来源管控潮**（Copilot `strictPluginOnlyCustomization`/Claude Code `managed-mcp.json`）：自托管中立+企业自审的差异化;同时给 C3（Registry 收录）补了「不做就被 marketplace 挡在外」的升级理由。
- **Cursor Live Apps 深度绑定**（11-05）：中立可迁移最新论据（HF Funes 以「记忆是数据集」抢跑迁移所有权叙事——灵台 export/import 闭环对位）。
- **Cognee LLM-free 降本路线**（GLiNER+pplx-embed-0.6b CPU 全管线）：dream 提取 pass 降本远期参照。
- **MCP 事件驱动自动化**（OpenCode Automations/Devin Bots/Copilot Automations）：与 E1 同收割，不单独立项。
- **bm_man 工具手册页**+统一 refusal 语义：低severity DX 参考。
- **经验记忆类型**（LMC-5 E 坐标 agent 自述教训）：Dream 蒸馏加一类产物的远期参考——待 A2 prospective 落地后一并考虑类型学扩展。

## 四、领取建议（供裁定）

1. **第一梯队候选**：A1（Skills-over-MCP——生态窗口正开，五处同向证据，skill 通道天然延伸）+ B1（StaleBench/HEAMS——治理面变现最短路径，且 StaleBench 结论免费背书 M91）。
2. **次优**：A2（prospective——无人区+基础设施全在）或 D1+D2+D3 打包（纯文档一轮收口）。
3. **依赖前置**：E1 待 rmcp 上游;E2 待 B 系评测管线验证;C1 建议等 M91 三臂读数后再定（排序面改造有交互）。

---

## 五、回标（2026-11-30，M94/M91 收口后）

- **E1 → 已收口=M94**（merge e325361：rmcp 0.6.4→3.12.0 + 2026-07-28 全量收口；subscriptions/listen 端点立起、事件循环 defer M95）。
- **A1 → M95 在备**：spec `2026-11-30-lingtai-mcp-2026-07-28-skills.md` §3 已批（DB 直供/全量投影/skills_supply 开关），plan 待写；终审三必带项（O-3 值向分歧、wire 闸负路径臂、stateless 超管臂）在 M94 里程碑记忆。
- **M91 → 已合并 main（4f28450）**，B1 解锁可领；M91 三臂消融读数仍在跑（C1 维持等待）。
- spike 实证补记：A1 与 E1 是**依赖链**而非并列项（Skills extension 硬依赖 2026-07-28 代际）——本轮原清单低估了 E1 的体量（sessionless 身份贯穿/Host 闸/priming 字节面）。

## 六、回标（2026-12-01，M95 收口后）

- **A1 → 已收口=M95**（merge ab79fcc no-ff 双父，树指纹恒等免复跑）：MemServer skills 四方法 DB 直供（supply_scope 身份钳制双径/100 钳+100KB 跳过/M92 三通道同源逐字节锚）+ capability 条件广告（[mcp] skills_supply 缺省 true）+ GET /api/events（限四 kind+payload 白名单——终审 R-M95-F-1 收敛跨租户泄露面）+ subscriptions/listen 游标轮询点亮（身份链闭合+供给面可见性门+scan 游标根治网关钝滞）。终审 With fixes 修复波全清；test-all 65 suites/1913 passed + accept-m3 ALL PASS。
- 终审三必带项全部兑现：O-3 值向分歧记档（testing.md §3.5，实测 ttlMs:0/private 与记档互证）/ wire 闸负路径臂（-32020 头闸锁）/ stateless 超管直通臂。
- **第一梯队仅余 B1**（StaleBench/HEAMS 双参评——M91 已解锁待领取）；C1 维持等待三臂读数。

## 七、回标（2026-12-01，B1 第一波收口后）

- **B1-StaleBench → 第一波已跑**（store-all 口径，数据不入仓库）：八配置 × 两臂（灵台裸 BM25 对拍臂 / BM25+time 重排臂）vs 官方 cosine/time-rerank，全部经冻结评测器同源打分。头条：主战场 anchor_free 灵台+time c@1 0.712（官方 cosine 0.111 / 官方 time-rerank 0.737）——论文「廉价修复」在灵台纯 BM25 检索序上同构成立；最难配置 full_corpus_anchor_free 0.581 vs 0.590 近平。诚实弱点如实入档：top-2 候选质量差（BM25 miss 10-15% vs cosine 1-4%）+ 撇号 QueryParser 400 skip（0.85-1.07%）+ contam@5 是 supersession 问题非排序问题（两侧同确认）。全表与定性见 docs/testing.md §2.1。
- **后续增量**：supersession 臂（LLM 同 fact 判同、协议内合法）+ HEAMS 用户主权面（STALE/Erasability/Retention/Transparency/Contextual Integrity）= B1 第二波待领取。

### §七补记（2026-12-01，supersession 臂收口后）

- **B1-supersession 臂 → 已跑**（同日）：写入流内 LLM 同 slot 判定（仅更早年份候选）+ 状态面软失效 + 检索面状态隔离。六单值配置 contam@5 收敛 8-23pp（官方基线全配置纹丝不动）；full_corpus c@1 **+30.2pp**（0.491→0.793，旧版本让出 BM25 排位）。判同 R≈0.33/真分布假阳 ~10% 如实入档（判定器增强=纯余量）。scale 双配置不跑（set-valued 语义不适用）。全表与定性见 docs/testing.md §2.1。
- **HEAMS → 押后**（用户裁定 2026-12-01）：框架影响力未证实（10 stars、无第三方复跑生态）+用户主权是灵台已证强面（评测大概率确认已知）+STALE 与 StaleBench 主题重叠——边际收益不抵 2-3 天投入。触发重领条件：HEAMS 出现第三方复跑生态或社区引用。

## 八、增补条目（2026-12-03，内部设计讨论产出）

### A5 软失效人审分流（治理面自动化）

**背景共识**（2026-12-03 讨论定调）：主流框架从「LLM 裁 ADD/UPDATE/DELETE」退到「只 ADD、不覆盖、失效不删除、多信号排序」——灵台现状全中且更保守（DAO 无删除口、四态软状态机、dream 全管线对既有记忆的唯一写是 `set_status`）。但保守的代价在**人审面**，本条目处理它。

- **现状**：软失效四处入人审队列——audit 矛盾（`audit.rs:325`）/ audit_write 写入矛盾预检（`audit_write.rs:313,351`）/ decay 硬级（`decay.rs:173`）/ feedback 隔离（`feedback.rs:158`）；merge/upgrade 旧条 Archived 已全自动（`merge.rs:294`/`upgrade.rs:401`）。
- **问题**：人审积压 = 变相删除——Conflict 行从检索面消失，积压即批量 silent miss（为防误失效而建的人审被积压架空后，实效等于持续误失效，且用户连「丢了」的感知都没有）。误 ADD 是噪音可被排序沉降，误失效/积压失效是丢失——不对称性真实，但答案不是人审而是判据分流 + 可发现性。
- **方向**（按判据置信分流，四步）：
  1. **确定性判据 → 全自动**：decay 硬级（confidence<0.2 且超期未访问，纯算术）与 feedback 隔离（distinct-actor 达阈，纯计数）假阳性结构性地低，直接放行——软失效可逆 + events 审计 + 版本链已是兜底；
  2. **LLM 判矛盾 → 沿 M86 auto_review 模式**：高置信自动失效，低置信进人审——队列从「全部」压到「边缘带」；
  3. **人审的真正价值是否决回路而非逐条审**：decay「人工否决永不重提」先例是人在系统里的最高杠杆用法（纠正判据而非纠正单条），保留并扩展该模式；
  4. **失效可发现性优先于逐条人审**：被隔离记忆的 digest/周摘要（「本周自动失效 N 条、误判申诉 M 条」）——审 100 条没人干，看一条异常率摘要有人干；stats 面已有 conflict 计数键可作底。
- **外部互证**：Zep/Graphiti 失效边（t_valid/t_invalid）全自动形态；灵台 M86 auto_review（用户写入面置信阈值 + 确定性矛盾预检自动放行）已开判据自动化先例——本条目是该先例向失效面的延伸。
- **关联**：A4（信任分级产品面——conflicts 队列同底座，实施时可一并考虑）。

### E3 前端 JS ES5 化（老式浏览器兼容）

**背景**（用户裁定 2026-12-03）：Web UI 前端 JS 改为符合 ES5 标准，便于兼容老式浏览器。

- **现状**（2026-12-03 侦察）：`crates/lingtai-serve/static/js/` 20 文件共 ~3984 行（i18n.js 最大 51.3K——607 键双语字典）。ES6+ 特性普遍使用：箭头函数、let/const、模板字面量、async/await、可选链 `?.`/`??`、解构展开（`api.js:10` `...opts`）。两处结构性事实：
  1. **模块加载**：全部页面经 `<script type="module">`（如 `html/stats.html:14`），import/export 贯穿文件间（`api.js` `import { t } from "./i18n.js"`）；
  2. **网络层单点**：fetch 全仓仅 `api.js` 一处封装（其余 19 文件零 fetch 直调），鉴权 same-origin cookie——改造面天然收敛。
- **改造面三层拆解**：
  1. **语法面**（机械可转）：箭头函数→function、let/const→var（注意块级作用域/TDZ 语义差异）、模板串→拼接、可选链→显式判空、解构→逐项赋值；
  2. **模块面**（真障碍——ES5 无 module）：三路线供裁夺——(a) 保持零构建形态：手转 + 去 import/export，改传统 `<script>` 串联加载/全局命名空间（文件顺序依赖须管理）；(b) 引转译器（esbuild `--target=es5`）挂 M90 release 管线构建步，源码保持现代语法、产物 ES5（**注意：与「静态前端零构建」形态裁定冲突，须用户再裁定**）；(c) 语法转 ES5 但 module 保留（仅兼容 Safari 10.1+/老 Chrome——非全 ES5 时代浏览器）；
  3. **API 面**：fetch/Promise 是 Web API 非语法——IE11 级目标需 `api.js` 单点 XHR 回退或 Promise polyfill；async/await 语法转译产出 generator 或回调形态，与路线选择联动。
- **实施第一步（先决）**：**目标浏览器矩阵定义**——决定改造深度是「语法 ES5」还是「语法+API 全 ES5 时代」（后者 polyfill 面大得多：Promise/fetch/Object.assign/Array.from 等）；建议同时盘点 `app.css` 是否用到 Grid/Flex 等老浏览器同样不支持的特性（CSS 面不在本条目范围但同期裁定更完整）。
- **量级预估**：语法面 ~4000 行机械转译 + 模块面结构性改造（路线 a 为最重）；i18n.js 大头是字符串字典、转译风险低。
- **关联**：M90 release 管线（路线 b 的挂点）；Web UI 静态前端转型线（零构建形态裁定复核）。

**裁定回标（2026-12-03，路线 B 确立）**：

- **用户裁定**：路线 B——转译挂 M90 release 管线构建步，源码保持现代语法、发布产物 ES5。「静态前端零构建」形态随之**收窄为源码开发面**（serve 直出源码不动，零构建开发体验不变），构建步只作用于发布产物。
- **技术勘误（领取前必读）——纯 `esbuild --target=es5` 不可行**：esbuild 官方文档明示「esbuild only supports transforming most newer JavaScript syntax features to **es6**」，不支持的语法在目标下**直接报错而非降级**；async/await 在 esbuild 支持表中最低降级目标 es2017，spread/解构降 es5 需 helper 注入（esbuild 不做——那是 babel 的活）。而前端 async/await 普遍（`api.js` 导出面即 `export async function api`，common.js/search.js 各 3-6 处）、`...opts` 展开在用。路线 B 落地形态修正二选一：
  - **b1（推荐）babel 主导**：`@babel/preset-env` targets=es5 + `regenerator-runtime`（async 降级）+ `core-js`（按目标浏览器矩阵注 polyfill），可叠 esbuild 仅作打包/minify 段；发布物多一层 node 工具链依赖（挂 release.yml 的 dist 步）；
  - **b2 源码深度手改**：去 async/await（改 Promise 链）+ spread/解构手写展开，改完 esbuild 单工具可通——但改造面接近半手转（与路线 a 的手转重合度上升），性价比领取时再评估。
- **仍待定**：目标浏览器矩阵（决定 core-js polyfill 面——「语法 ES5」与「IE11 级全 API」两档）；serve 静态资源策略（dev 直出源码与 release 产物的路径并存方案）。
