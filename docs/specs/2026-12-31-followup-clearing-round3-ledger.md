# 第三轮清账台账（2026-12-31）

仓库主人 2026-12-31 派单（`/tmp/lt-speed-probe/dispatch-r3-2026-12-31.txt`）对第二轮裁定清单 10 条逐条落定：#20/#26/#116/#62/#85/#59/#73 做、#47/#132/#159 关账；另派 G1（recency/pending/transcripts 缺省三件）、G2（历史回看通道实证带止损）、G6（文档收口）；维持没做 #239/#241。执行序 G3→G4→G5→G1→G2→G6，每组「一页清单 → 实现并提交 → 台账一行」。

**读法**：做完的在来源规格挂回标「〔2026-12-31 三轮清账回标〕」。第二轮裁定清单的逐条去向在本台账 G3–G5 组；第二轮台账（`2026-12-31-followup-clearing-round2-ledger.md`）裁定清单段由此不再单独回标。

## 六组收口

| 组 | 提交 | 条目 | 一句话 |
|---|---|---|---|
| G3 | `ada9d44f` | #62 #85 #65 | 状态转移面 apply 前 scope 再判（409 Stale）+ 越权留痕 + 直连提案角色门复判 |
| G4 | `acda3b86` | #20 | 一次性登录码（store login_codes 表 + identity ?code= 换发 + 超管签发端点 + 审计两 kind；?token= 旧通道退役） |
| G5 | `d7fc099a` | #116 #26 | purge 匿名化内嵌面（actor 哈希 + reason 占位）+ `session purge-legacy-hook-rows` 一次性命令（干跑缺省 + --apply） |
| G1 | `ded5c29a` | #69 #59 #73 + ②③ | recency 锚点 occurred_at 单键化 + τ 缺省 30→365（§2.19 四臂门）+ pending 检索面防回退钉两枚 + transcripts 通道缺省开（§2.20 门） |
| G2 | `d12a1a57` | 历史回看通道 | 检索面 `as_of` 显式参数（三通道 status 放宽 + TimeRange 时间上界；默认面零漂移）+ MCP `memory_search` 扩参 |
| G6 | `58a15d2d` `270646f8` `ded5c29a`(随笔) + 收尾 | api 两语多轮 + 五件规格回标 + 台账/裁定清单标去向/milestones | 文档收口 |

## 裁定清单 10 条去向

| # | 裁定 | 去向 |
|---|---|---|
| 20 | 做（一次性登录码，签名 URL 不做） | G4（`acda3b86`） |
| 26 | 做（CLI 一次性命令，不做常驻 REST） | G5（`d7fc099a`） |
| 116 | 做（actor 哈希 + reason 替换占位） | G5（`d7fc099a`） |
| 62 | 做 | G3（`ada9d44f`） |
| 85 | 做（与 62 同条） | G3（`ada9d44f`） |
| 59 | 做（锚点 occurred_at 优先随 69） | G1（`ded5c29a`） |
| 73 | 做（同上） | G1（`ded5c29a`） |
| 47 | 关账（维持现状） | — |
| 132 | 关账（维持文本绊线现状） | — |
| 159 | 关账（维持裸 hex 现状） | — |

## G1 三件读数（testing.md §2.19 / §2.20）

- **① 锚点+τ**：§2.19 四臂门——守卫 D-warm≡cold（净 -1/+1 flips 带内，断环确认）；采纳线 D 对 W0 净 -23/-7 超带有害（不采）；落点 T365 对 W0 净 +1/+2 与 §2.18 逐位一致 → τ 缺省 30→365、锚点 occurred_at 单键。
- **② pending 检索缺省不可见**：开工普查结论 = R-B15-1 已就位（三通道同规则：BM25 缺省仅 Active、KNN pre-filter 同、显式 Conflict/Archived 全通道空手）；零生产行为改动，补 rest/direct 两枚防回退钉。
- **③ transcripts 通道缺省开**：§2.20 门——T 轨管线工作（LoCoMo 单会话 recall@5 0.791 vs 指针回溯 0.348、LME 十题配对中性、p50 32ms 预算内、memory 面 additive 零漂移）→ 缺省 false→true；消费面普查零涟漪。

## G2 历史回看通道（`d12a1a57`）

**通道已落地**：检索面显式参数 `as_of`（REST `/api/search` + MCP `memory_search`，与 `since`/`until` 互斥 400）——时间效果折叠为 `time.until`（行 `occurred_at` 缺值回落 `created_at` ≤ 时点；下推/后滤全链复用既有 `TimeRange` 消费面，PG 两轨零 SQL 改动），状态效果 = 三通道 status 规则放宽为 active|conflict|archived（pending 不放——未审内容不因历史回看泄漏；显式 status 优先、显式 Conflict 仍空手的既有契约不变）。默认面（无 `as_of`）逐字节零漂移——pending 防回退钉与既有 supersession 行为不变。

**实证未做——通道已落地、读数欠**（仓库主人 2026-12-31 指示「非要验吗？不验行不？你就把该改的改完再说」；原「抬不到显著线按读数关」的止损条款随之失效）。取证已完成并落盘（`/tmp/lt-r3-ctrl/g2-pages/`）：Zep 论文（bi-temporal 四时间戳、LME temporal-reasoning +38.4%/+48.2% vs full-context、knowledge-update mini 倒挂 −3.36%）、Graphiti `SearchFilters` 源码（valid_at/invalid_at 显式区间过滤 = 本通道的对标接口形态）、StaleBench 论文（cosine store-all stale@1 0.530、Graphiti 写路径失效但默认检索不看标志 0.347→尊重后 0.833）；MemOS「before 查询」开源树不可核（记档不立项）。**指示前已完成一次 StaleBench 四臂检索对照**（full_corpus test、n=468、零 LLM、纯 REST）：生产语义模拟臂（旧版置 conflict）dated as-of@1 = 0.000、通道上界臂（全放回）= 0.3534（base）/ 0.6466（正文带年份形态）——配对净增 +164 / +299，随机带 25.6 / 34.6，双双超带；害面同测（裸放回的 value-agnostic current@1 跌 37.5pp）→ 通道做成显式参数、默认面不动的构造即由此而来。**as_of 落地后的通道行为读数未跑**（行为门豁免，同指示）；日后补验照 g2-list 预登记判据执行。

**连带修复（G4 遗留，`5349460a`）**：浏览器级全套暴露 `?code=` 换发的 cookie `Path=/app` 限定把壳页 JS 的 /api 调用全打 401（cookie Path 只限浏览器发送范围、不是安全边界）——换发恒 `Path=/`（与 /login 表单流同形态），签发端点 `path` 参数/表列全链退役（G4 迁移未推送，DDL 直改）。ui-verify 套件登录引导 67 处迁 `?code=`（`29d45dd3`）。

## G6 文档收口

- `58a15d2d`：api.md 两语 /status 段补 `expected_scope` 键与 409 三前置条件语义行（G3 随动 + 审查 Minor-5）；webhook 段补受众边界注记（Minor-4）；五件规格回标（#26/#116/#62/#85/#59/#73/#20 的来源规格 §七 各条）。
- `270646f8`：testing 两语 §2.20（③ 门读数）。
- 收尾：本台账成文 + specs README 加行 + 第二轮台账头部补裁定去向提示 + progress.md 终态 + milestones 一行。
- #6 两语（judge_confidence 行补「自动批准判定不可靠」实测结论）随 G1 提交同笔。
