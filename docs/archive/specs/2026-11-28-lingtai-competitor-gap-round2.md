# 灵台竞品差距第二轮 backlog（2026-11-28）

**性质**：2026-11-26 竞品差距清单清空终局之后的**增量轮**——三路并行调研业界 2026 年（重点近三个月）动态，合并去重并逐项对照灵台代码库复核（防误报），产出本轮真差距与领取状态。

**用户裁定（2026-11-28）**：
- 第一梯队领取：**A 组治理包**（A1/A2/A3/A4/A6/A7）、**D1 编码双向回注**、**D3 图导航/子图 API**；
- 重项处置：全档记档不领取，唯 **D5-PDF 先行**（多模态三步走第一步）；
- 其余项记档观察；
- 追加（同日会话保留调研）：**A8 transcripts 保留策略**立项，缺省 30 天、默认启用意向（领取时裁零漂移面）。

---

## 一、调研方法与来源

三路并行（各带灵台基线清单排除已具备能力，仅一手来源：官方 changelog/releases/blog、arXiv API、TechCrunch 原文）：

1. **记忆平台组**：Mem0 / Zep / Letta / Supermemory / Honcho / Cognee / Basic Memory；
2. **编码器原生组**：Claude Code / Codex CLI / Cursor / Devin / Windsurf / OpenCode / Gemini CLI / GitHub Copilot；
3. **品类趋势组**：融资/基准潮/MCP 生态/技术趋势/集成生态 14 条趋势线。

关键来源索引（节选）：
- Mem0：Dream 后台整理（2026-09-03）、User Profiles（2026-09-23）、DolphinBench（arXiv 2609.24971，dolphinbench.ai）、记忆过期（2026-06-27）
- Zep：Agent Skills trace→SKILL.md 五步管线（2026-11-05）、v4 Context API 图导航（2026-10-14）、双时间线（2026-10-29）、Smart Query（2026-11-24）、投毒防御六控制（2026-09-02）
- Honcho：结论引用（v3.5.0）、多租户 RLS（v3.6.0）、dream run 审计 API
- Cognee：连接器生态（Slack/Telegram/Obsidian/Granola 等 12+）、代码图谱、冲突裁决 API（v1.6.6）
- Basic Memory：MCP resources（memory:// URI）、PDF 摄取、BEAM 集成
- 编码器侧：Codex Chronicle 环境感知、Cursor Agent SDK memory journal、Devin 记忆=Git 仓库、Gemini CLI auto-memory 审批收件箱、Copilot 投票排序+分层过期+Dreaming
- 学术基准潮（2026-09~11）：DolphinBench / HEAMS / StaleBench / MemoryDojo / MemForm / MCPHallu / MemDev-Bench / MOSAIC / 群聊多主体（2611.04867）等

**品类判断**（第三路结论）：竞争焦点已从召回准确率转向**治理（投毒/溯源/审计）+ 成本 + 基准义务**；编码 agent 插件生态四家全部下场，中立层差异化只剩「跨产品 + 可审计 + 可迁移」。这与灵台自托管治理定位天然对齐。

---

## 二、防误报复核剔除清单（业界有、灵台已覆盖——不算差距）

本轮核验依据为代码库实证（非文档口径），防后续重复立项：

| 调研候选 | 灵台现状（核验点） |
|---|---|
| Dream 后台整理（Mem0/Supermemory/Letta sleep-time） | serve dream 调度 + 十 pass 体系化（`crates/lingtai-dream/`） |
| 使用信号驱动衰减（Copilot 投票/Devin 无使用删除） | `decay.rs` 判龄用 `last_accessed_at`（NULL 回落 created_at）+ 检索 `recency_boost`（M5-T1）+ M52 feedback（adopted/rejected 双信号） |
| 事实级 bi-temporal（Zep 双时间线） | M57 `get_memory_as_of` + `memory_versions` 版本链（记忆条级 as-of；Zep 事实级仅精度差异，不立项） |
| 溯源 lineage（LEDGER/Zep provenance） | `memories.sources` 指针族（`lt:t:`/`lt:e:`/`lt:promote:`/`lt:edit:`）+ MCP `mem_source` + `GET /api/transcripts/:id` 双语义 |
| 版本化可回滚（Devin 记忆=Git 仓库） | `memory_versions` 表（version_no/snapshot/actor/reason/at），版本链即回滚面 |
| 提炼审批收件箱（Gemini inbox） | M51 提案→人批单点流（mem_edit/mem_deprecate 过门禁） |
| Agent Skills 编译管线（Zep 五步） | M55 `gen --target skill-md` + M51 自编辑零件；余差仅「后台自动定时」（并入 D1 回注通道考量，不单独立项） |
| 团队共享记忆（Claude Tag/Reload Epic） | personal/project/team 三级 scope + promote 泛化（M44）+ 档位（M48） |
| 多租户隔离（Honcho RLS） | 五形态认证 + `scope_acl` 行级门 + owner 硬门（应用层 ACL；PG RLS 形态差异不构成用户可见差距） |
| PII 脱敏（Codex 写前脱敏） | `redact.rs` 采集公共层（ingest 切段/脱敏/时间保真） |
| token 成本计量（DolphinBench 三件套之 token） | M58 eval 报告 additive 三键（延迟见 B1 记档） |
| Web UI 基础面 | `ui.rs` 零 JS Web UI 已有（富面=图谱可视化/dream 审阅，M64 递延池既有项） |
| 注入预算/JIT 路径注入/Team Rules/model_decision 注入/prompt-audit | 消费方（编码 agent）prompt 工程职责，灵台定位（记忆服务）之外 |
| 结论级引用消费面（Honcho 式 hit 内引用，A2 立项核验点复核） | **A2 消费面 REST `/api/search`（explain/非 explain 两路）与 MCP `mem_search` 均逐命中回 MemoryDto（含 `sources`，`lingtai-mcp` DTO 早已有）——消费方本无二次 `mem_source` 之需**；立项核验点只看了 core `SearchHit` 结构体（M86 A2 已补齐 `SearchHit.sources`，内外一致——防后续重复立项放大） |
| 会话分叉/决策模型/agent 运行时（Letta） | 品类差异（agent runtime vs 记忆服务），不适用 |
| BEAM 基准 | 一手公开数据面未核实（仅 Basic Memory release 佐证集成存在）；DolphinBench 有 leaderboard 可对标，取 B1 弃 BEAM |

---

## 三、真差距总表（合并去重后）

### A 档：治理与质量（基线零件多、快兑现）

| # | 项 | 实质 | 来源 | 状态 |
|---|---|---|---|---|
| A1 | 记忆级 TTL | `memories` 加 `expiration_date` 列（additive）+ 读路径过滤 + dream 清理 pass；`showExpired` 查询开关 | Mem0（2026-06-27） | **M85 已合并 main（f0b9101，2026-11-28）**（实施裁定：列名落 `expires_at`；读面动态隐身替代 dream 清理 pass——用户裁定；快审六修 + 终审两 Important 清偿） |
| A2 | 结论级引用 | `SearchHit` 现 only id/score/snippet（`index.rs:86`）——加 `sources` 指针字段（additive），消费方免二次 `mem_source` | Honcho v3.5.0 | **M86 已合并 main（ee63ea0，2026-11-29，T6）**——`SearchHit.sources` 溯源指针列表（serde 空跳过，wire additive 零漂移）+ 门面检索路两回填点（融合路候选元数据 / 纯 BM25 路批取）；REST/MCP 消费面本回 MemoryDto（sources 早已在，§二复核行已记） |
| A3 | 冲突裁决面 | 矛盾审计（dream audit pass）结果对外 REST API/审阅队列，人工裁决终态 | Cognee v1.6.6 | **M86 已合并 main（ee63ea0，2026-11-29，T2-T4）**——conflicts 表 v22 + 落表两分支（audit_write new_suspect / audit unverifiable，`conflicts.opened` 事件）+ REST 两路由（`GET /api/conflicts` 审阅队列 owner 门 M53 形态 + 显式他人 owner 403 收严；`POST /api/conflicts/{id}/resolve` 四分支状态机、409 两形态、`conflicts.resolved` 事件，版本链可回滚） |
| A4 | dream 审计资源 | dream run 历史/变更表 REST 化（现仅 `dream_state` 水位 + events 流水） | Honcho | **M86 已合并 main（ee63ea0，2026-11-29，T5）**——`run_id` 门面单点注入（scheduler 轮首 set/轮尾 clear；CLI 直跑与轮外事件不带键，与历史同态）+ REST 两只读路由（`GET /api/dream/runs` 聚合 / `/{id}` 明细，stats 形态门；不建新表——events 单一事实源按 run_id 聚合） |
| A5 | 记忆投毒防线 | 写入侧投毒检测/隔离/来源信誉标记 | Zep 六控制 / MemoryDojo / MemForm | 记档（中重，观察基准成熟度） |
| A6 | 外部上下文隔离 | 不可信会话/文档标记位 → 提炼跳过防污染（对应 Codex `disable_on_external_context`） | Codex | **M86 已合并 main（ee63ea0，2026-11-29，T2）**——`transcripts.untrusted` 标记列（v22）+ capture 可选 payload 参数（缺省 false 零漂移，请求参数非配置键）+ encode 门 SQL 下推排除（行照常落库、读面/`lt:t:` 溯源不受影响） |
| A7 | 布尔 NOT 检索 | 复合过滤（M62）现仅 OR-of-list，补排除语法 | Basic Memory v1.0 | **M86 已合并 main（ee63ea0，2026-11-29，T1）**——`not_type`/`not_scope` REST-only 多值 NOT 排除（与 type/scope 同套切分规则；双后端 SQL 下推 + 融合管线后滤；not_scope 有意不进 ACL 判定——排除只收窄无越权通道，MCP wire 冻结不动） |
| A8 | transcripts 保留策略 | 原始会话自动过期：`retention_days` 配置 + 过期 tombstone（内容清除留元数据+指针活性位，`lt:t:` 消费面回「已过期」占位防断链）+ **被引用豁免**（仍被 active 记忆 sources 指针引用、或 dream encode 水位未追的会话不清理——对应业界「被使用不删」）；M56 抹除/export 零件复用。**用户裁定：缺省 30 天、默认启用意向**（领取时须裁零漂移面：缺省配置行为变化与既有冻结测试的关系） | 业界共识（2026-11-28 补充调研：Claude Code 本地转录 30 天默认 `cleanupPeriodDays` 可调+Desktop 豁免/Anthropic 云端商业 30 天/Codex Chronicle 帧 >6h 删/Copilot 记忆 90 天分层过期；**业界原始层短（30 天主流锚点）、提炼层长（Devin Git 永久），灵台是唯一永续例外**——且溯源链硬依赖是灵台特有约束，须 tombstone 化而非硬删） | **M83 已合并 main（4b1b399，2026-11-28）** |

### B 档：评测面

| # | 项 | 实质 | 来源 | 状态 |
|---|---|---|---|---|
| B1 | DolphinBench 接入 | 任务完成式基准（带历史必成/无历史必败双向验证）+ 成本/延迟入报告三件套；对标公共 leaderboard | Mem0 | 记档（本轮未领取） |
| B2 | 陈旧性/副作用维度 | StaleBench 式更新事实集；谄媚度/多样性漂移 | StaleBench（2611.19752）/ MemBubble | 记档 |

### C 档：互操作与分发

| # | 项 | 实质 | 来源 | 状态 |
|---|---|---|---|---|
| C1 | git 化记忆工件 | 版本化可 diff 导出（DB 外第二形态；M56 export 零件在） | SMFS / Letta Context Repos / Devin | 记档 |
| C2 | AMR 标准 + 导入协议化 | Agent Memory Repo 格式 + 版本化 JSONL（externalId 幂等/dry-run） | Devin AMR / Copilot | 记档 |
| C3 | MCP resources + Registry | `memory://` URI 寻址 + MCP Registry 官方目录收录 | Basic Memory v0.24 | 记档 |
| C4 | 连接器通道 | Claude Connector 等非 MCP 通道 | Supermemory / Mem0 | 记档 |

### D 档：垂直深化

| # | 项 | 实质 | 来源 | 状态 |
|---|---|---|---|---|
| D1 | 编码双向回注 | 记忆/skill 产物 → 消费方 CLAUDE.md/AGENTS.md/skills 目录落盘通道（M55 skill-md + M63 install 零件在；插件战卡位：Mem0/Zep/Supermemory 四家全下场） | Mem0 / Zep / Supermemory | **M88 已合并 main（62fbe52，2026-11-28）**（用户裁定：只加 claude-md target 最小增量 + render 层与 AGENTS.md 同构；快审 F1 修复后文件级为 marker 段合并——段外用户手写内容保留，R-M88-4；终审 READY_WITH_MINOR，M1 协调清偿、M2+Nit×3 跟进池；watch 自动化/install 联动递延） |
| D2 | 推理型查询 API | Smart Query 式多跳 agentic 检索 / Honcho .chat() 分档推理 | Zep / Honcho | 记档 |
| D3 | 图导航/子图 API | 实体图谱补 `list_neighbors`/degree 排序/k 跳子图/hyperedges（现仅检索面 graph_hits） | Zep v4 | **M89 已合并 main（5904aa8，2026-11-28）**（用户裁定：实体邻域+degree——`GET /api/graph/entities` 第 54 路由 seed+hops+子图内无向 degree；快审 F1 深挖出 M56 purge 别名 FK 卡死真 bug 一并修复〔十一计数键〕；opus 六维终审 READY_TO_MERGE；子图导出/hyperedges 递延记档） |
| D4 | User Profiles API | dream profile pass 已有，缺对外 get/generate 结构化画像 API | Mem0 | 记档 |
| D5 | 多模态摄取 | **PDF 先行**（文本抽取通道，可复用 M74 docs 摄取架构）；音频转录/视频后续 | Supermemory / Basic Memory / Cognee | **PDF → M87 已合并 main（7b0ef50，2026-11-28）**（docs 通道扩展 + pdf-extract 分块多段 `-pNNN`；终审 C1 修复回合闭环）；音视频记档 |
| D6 | SaaS 连接器生态 | Slack/Notion/OneDrive/Telegram 等 | Supermemory(500) / Cognee(12+) | 记档 |
| D7 | 代码图谱 | 源码符号 + docstring 链接 | Cognee | 记档 |
| D8 | 群聊多主体记忆 | 按人归属/冲突消解/「该不该说」 | 2611.04867 / Reload | 记档 |
| D9 | 本体工程 | 层级实体类型/strict_ontology/受保护属性 | Zep / Cognee | 记档（低优先） |
| D10 | Web 富控制台 | 图谱可视化/用量分析/dream 审阅 | Supermemory 等 | 既有递延池项（M64），不重复立项 |
| D11 | 导入时间戳保真 | 他牌 import 的 documentDate 回填/oldest-first（ingest 面已保真，import 面待细核） | Supermemory / Mem0 | 记档（薄，随最近 import 接触时顺手核） |
| D12 | 2FA/passkey + 命名域 API key | 认证强化 | Supermemory / Honcho | 记档（内网定位低优先） |

---

## 四、领取状态汇总

**待领取（第一梯队，2026-11-28 裁定）**：
- [x] **A 组治理包**：A1 → M85〔f0b9101〕；A2/A3/A4/A6/A7 → M86（2026-11-29 已合并 main ee63ea0：七任务 SDD+整分支终审 READY_WITH_MINOR+合并树全量 rc=0；Minor-1 untrusted 导出面缝隙+Nit×3 留跟进池）
- [x] **A8 transcripts 保留策略** → M83（2026-11-28 已合并 main 4b1b399：v20 tombstone + 硬默认 30 天 + 两档豁免 + 快审五修一论证，终审 READY_WITH_MINOR 两 Minor 留跟进池）
- [x] **D1 编码双向回注** → M88（2026-11-28 已合并 main 62fbe52：claude-md target + marker 段合并语义，快审五修+终审 M1 协调清偿）
- [x] **D3 图导航/子图 API** → M89（2026-11-28 已合并 main 5904aa8：实体邻域+degree + M56 purge FK 修复顺带收口）
- [x] **D5-PDF 多模态第一步** → M87（2026-11-28 已合并 main 7b0ef50：pdf-extract 分块多段，终审 BLOCKED→C1 清偿→复核 READY）

**记档不领取**：A5、B1、B2、C1–C4、D2、D4、D5（音视频）、D6–D9、D11、D12；D10 归既有递延池。

**跟进池清偿（2026-11-30 回标，M93 分支 `m93-debt-pack`）**：M83 两 Minor（②MCP purged 占位双形态行为测——rest 面经考古核实亦缺，一并补）/ M85 三 Minor（①图邻域 TTL 滤②UI TTL 指示③PG DROP COLUMN 自愈测）/ M87 Minor×3（依赖钉法 =0.7.12、docs 孤儿清理〔水位 diff + tombstone + root 不可达兜底〕、扩展名大小写〔考古推翻不修——已有实现与测试〕）/ M88 M2（marker 孤立 END 残行薄加固）/ M89 四项（backend.rs 十键注释、PG dual 别名 purge 断言、F4 miss 全表扫→entities_by_ids DAO、F6 夹具上移 common 26+19 处）——**全部由 M93 收口**，另有 T7b 追加（sqlite v21 部分索引基线 DDL 遮蔽自愈 + 真·v20 旧库升级必死，M85 真缺陷修复，R-M93-7）。详见 `docs/archive/specs/2026-11-29-lingtai-m93-debt-pack.md`。

**领取规约**（沿 2026-11-26 前例）：领取后在本文档对应行回标线号/里程碑号；完成合并后勾销并记 `docs/` 板块滚动更新义务。
