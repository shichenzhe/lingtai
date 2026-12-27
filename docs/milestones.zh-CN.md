# 里程碑索引（M1→M119 + DDD 重构批 0-16 + 截至 2026-12-26 的未编号批次）

> 性质：**一行一条的索引**（主题 + 落点），非叙事档案——每条背后的事实、裁决链与
> 过程细节以 `docs/archive/specs/`（设计定案）、`.superpowers/sdd/`（实施账本）与 git 历史为准，
> 冲突时以代码与 docs/ 现行板块为权威。英文对位版本：[milestones.md](milestones.md)。

## 1. 产品里程碑（M1→M119）

| 里程碑 | 主题 | 落点 |
|---|---|---|
| M1 | 个人闭环：core/serve/CLI/本地网关 + Claude Code 全套接入（两机共享记忆验收） | spec §10（agent-memory-hub-design） |
| M2 | dream 提炼管道 + 全工具接入 + UI 编辑/审核/回滚 + watch 双向同步（后移除——`lingtai watch` 于 2026-12-11 退役）+ 向量与 Reranker | spec §10 |
| M3 | 团队化起步 + 存储后端抽象（SQLite/PG 双后端契约成型） | spec §12.1 |
| M4 | KNN 预过滤双轨（pgvector SQL 下推 / sqlite-vec 扩窗）+ doctor 后端探测头 | sdd 2026-11-16-m4-followup |
| M5 | 提炼第三级 + 归并提议 + 检索加权 | spec §12.2 |
| M6 | 记忆化统一走 dream_state 键值 + 备份快照原子化（temp+rename） | sdd 2026-11-17-m6 |
| M7 | 记忆生命周期 + 轻量运营 + 压缩前注入 | spec §12.3 |
| M8 | API 鉴权（bootstrap token）+ 衰减扫描治理 | spec §12.4 |
| M9 | L4 治理最小可用：多用户身份 + scope ACL | spec §12.5 |
| M10 | 跨库读过滤 + 网关语义根治 | spec §12.6 |
| M11 | 评测基建 + 记忆安全 + 检索增强 | spec §12.7 |
| M12 | 检索参数配置化校准 + 写入门禁 + 画像归纳 | spec §12.8 |
| M13 | 时间过滤 + L0 会话摘要层 | spec §12.9 |
| M14 | 会话回退软失效联动（范式 A：Rewrite 触发旧源记忆置 conflict） | spec §12.10 |
| M15 | 账号入库 + 管理员统一管理面（users 表凭证原语） | spec §12.11 |
| M16 | PG 形态 BM25 内置化——pg_search（ParadeDB） | spec §12.12 |
| M17 | 查询改写（BM25 路 LLM 关键词化）+ 采纳度量轨 `--adopt` | spec §12.13 |
| M18 | transcripts 租户隔离：owner 列 + capture 身份注入 + 四消费链 owner 化 | spec §12.14 |
| M19 | 公开基准对齐：eval 外部数据集加载器与离线转换 | spec §12.15 |
| M20 | PG 单写者 serve 守卫（session advisory lock） | spec §12.16 |
| M21 | 图谱化：记忆边模型 + link pass + 检索图路融合（图路后经 R-GRAPH-AB 判负移除） | spec §12.17/§12.44 |
| M22 | 加固批：same-scope 聚类门 + 边 weight 门槛 + 测试补强 | spec §12.18 |
| M23 | 图谱显示搜索：AGE 图引擎适配层与邻域查询面 | spec §12.19 |
| M24 | Neo4j GraphBackend——专业图数据库首例接入 | spec §12.20 |
| M25 | 守卫连接 split-brain 探活 | spec §12.21 |
| M26 | Reranker 双形态（tei/cohere）+ rerank 窗可配 | spec §12.22 |
| M27 | 检索管线校准第二波：RRF 路权/rerank 上下文/改写双路/召回窗 | spec §12.23 |
| M28 | eval 执行效率：thinking 透传/预热库/播种并发 | spec §12.24 |
| M29 | QA-judge 评测层 | spec §12.25 |
| M30 | 四管道自动批准 + audit 三分支仲裁（人工质控收窄至 DELETE 类） | spec §12.26 |
| M31 | T0 原文回溯：指针解析原语 + REST 双语义端点 + MCP source 五件套 | spec §12.27 |
| M32 | 组织批：项目子 scope 产侧打标 + 团队画像 | spec §12.28 |
| M33 | temporal QA 增强——低成本补法判负 | spec §12.29 |
| M34 | `lt:e:` 簇指针——分层下钻链贯通 | spec §12.30 |
| M35 | 真实语料基准 + 时间语义贯通（M33 判负推翻） | spec §12.31 |
| M36 | type 路由 A/B 终局证据实验——四层 spec 销账 | spec §12.32 |
| M37 | 收尾批三件：降级路 type 因子/eval per_query/encode warn 输出体 | spec §12.33 |
| M38 | per_query 收窄 + encode parse-fail 单次重试 | spec §12.34 |
| M39 | encode 扩型：纯 AI 流水线 T3 入口贯通 | spec §12.35 |
| M40 | 观测微批：explain type_w 两路 + sched parse_retried 日志 | spec §12.36 |
| M41 | MCP 面 robustness 三件：毒指针隔离/default_user 传播/direct 身份 | spec §12.37 |
| M42 | 小件池四件：run() 锚/构造减面/archived 钉死/验证固化 | spec §12.38 |
| M43 | on-write 横向对账：矛盾发现写入即查 | spec §12.39 |
| M44 | 并行双线：项目晋升管道（personal→project→team）+ MMR 多样性重排（MMR 段后移除，2026-12-02——真实语料判负） | spec §12.40/§12.41 |
| M45 | 递延池三件：vectors_for 批口/BM25 token 安全化/run() 锚 | spec §12.42 |
| M46 | 记忆交接 handoff（跨会话/跨人知识移交底账） | spec 2026-11-24-m46 |
| M47 | 实体图谱——Mem0 消费形态的灵台实现（图 2.0 判据 A 用户翻案） | spec 2026-11-24-m47 |
| M48 | 团队档位（substr 字节序/天花板四收口） | merge 8e5d6a2 |
| M49 | 集群角色 cluster-roles | merge（含 watch 根因修复 51bd7dd） |
| M50 | LDAP 登录（四形态/多 token v16/login 三面） | merge d566cb7 |
| M51 | agent 自编辑提案（过门禁提案→人批单事务 apply） | merge 3bc1e37 |
| M52 | 反馈信号（signal 二元落 events + 两遍法聚合） | merge a6e77e3 |
| M53 | 会话检索（transcripts 检索面 + 摘要投影） | merge 44a2d58 |
| M54 | 安全加固（TTL v17/启动警告/cookie Secure/nginx $uri） | merge bf7f4dc |
| M55 | Skill 产物化（gen skill-md 第三 target） | merge 15ef8cb |
| M56 | 用户导出/分层抹除（GDPR 双格式） | merge da26a8e |
| M57 | 实体别名 + as-of 快照读（别名表 v18/三级判同） | merge e9a023c |
| M58 | 公共评测基准（LoCoMo/LongMemEval 直读 + token 计量） | merge 2195e18 |
| M59 | 他牌导入（ingest 改名 + import 五格式） | merge 424f909 |
| M60 | NL 时间解析（改写器双产物/TIME: 行 fail-open） | merge 6acbd81 |
| M61 | 守卫重试（M20 半开残留假红根治） | merge f7178eb |
| M62 | 复合过滤（/api/search type/scope 多值 + MemFilter Vec 化） | merge 8703c90 系 |
| M63 | install 扩展（目标 3→5：gemini-cli + opencode） | merge 5a3b367 |
| M64 | webhook 外发（v19 表 + 拉取游标投递 + HMAC） | merge 5f27f57 |
| M65 | pgsearch drop 序收口（字段按声明序 drop） | merge（M62 IMP-1） |
| M66 | Harness 字段序修正（M65 同向 3 行） | merge |
| M67 | 嵌入前缀（query_prefix 只作用查询面） | merge 9da929f |
| M68 | per-user 限流（固定窗/token 指纹键/429） | merge b018aa0 |
| M69 | webhook 退避 + 死信（指数退避/连续 skip 禁用） | merge 7084530 |
| M70 | 图片引用占位（指纹引用占位行，本体留源） | merge 87e6e6a |
| M71 | 静态加密——裁定递延实现 + deployment.md 文档兜底收口 | deployment.md §5 |
| M72 | webhook 回放（replay 游标回拨补历史） | merge 3ddd2b3 |
| M73 | MCP OAuth（内置轻量 AS + PKCE + JWT 第五通道） | merge 20d6e17 |
| M74 | 文档摄取（docs 适配器 md 摄取） | merge 064bb1f |
| M75 | ingest roots（`[ingest.roots]` 三态覆盖根治静默 no-op） | merge 75ce57e |
| M76 | 工具层身份贯穿（MemIdentity 钳制/八工具闭合） | merge 2f348ee |
| M77 | 微调数据管线（finetune-data 官方契约 JSONL） | merge 805de97 |
| M78 | operator 门根治（非超管本人库写面可用） | merge a8fce1f（M79 翻案 d7aea5e/M80 actor 联动 ee81226 随线） |
| M79 | bootstrap-token OAuth「断链」翻案文档化（authorize URL 附 token 换发流） | d7aea5e |
| M80 | events 四元组 actor 联动 | ee81226 |
| M81 | refresh_token（OAuth 授权码流完备 + 用即旋转防重放） | merge a697993 |
| M82 | LLM 配置面扩展（chat_small 判别路由 + vision VLM） | merge 30e8082 |
| M83 | transcripts 保留（tombstone/硬默认 30 天/两档豁免） | merge 4b1b399 |
| M84 | 业界集评测读数收口（LoCoMo/lme 六类分层 + r@20 三语料交叉印证） | docs/testing.md §2.1 |
| M85 | 记忆 TTL（expires_at 读面动态隐身 + 部分索引门） | merge f0b9101 |
| M86 | A 组治理包（A2/A3/A4/A6/A7 七任务） | merge ee63ea0 |
| M87 | PDF 摄取（pdf-extract 分块多段） | merge 7b0ef50 |
| M88 | 编码双向回注（claude-md 第五 target + marker 段合并落盘） | merge 62fbe52 |
| M89 | 实体图谱 REST（seed+hops+子图内 degree 第 54 路由） | merge 5904aa8 |
| M90 | 一键安装分发（install.sh/ps1 + release 5 target 管线 + vision 加固） | merge 8aa569f |
| M91 | 消融矩阵终局（四机制全负/双轨两语料稳定正/蒸馏 -37pp） | merge 819a8a9 |
| M92 | skills 库内直读（skill_list/skill_read 通道 + 渲染器单源） | sdd m92-skill-read-channel |
| M93 | 债务打包（五线 Minor 全清 + M85 真缺陷修复） | merge 6f9dd49 |
| M94 | rmcp 升级（0.6.4→3.12 四处零漂移修复） | merge e325361 |
| M95 | skills 供给面（skills/resources 四方法直供 + 订阅通知） | merge ab79fcc |
| M96 | prospective memory（trigger_at/fired_at + REST ack/due + reminder_ack） | merge 8feca11 |
| M97 | 中英双语 i18n（Web UI + CLI 双语 + `lingtai-types::i18n` 原语 + rust-i18n） | c9daa71（M97 系列在 main 上的末提交——原 merge 提交已随历史改写不可达） |
| M98 | 可观测性基座（`/metrics` Prometheus 面 + LLM token 计量 + eval 延迟键 + 宽松 judge 臂） | merge 8155512 |
| M99 | 检索过滤扩展（MCP `memory_search` since/until additive 时间键 + REST `tags=` 多值过滤——list SQL 下推 / search 候选后滤） | merge 68bc5fb |
| M100 | 实体管理面（R4-A3——REST entities-admin 四端点：清单/详情 + 人工别名补链/拆链含溯源；Role 三级门 + `entities.alias_*` 事件 + Web UI 实体页） | merge d782391 |
| M101 | 治理 UX 包（round3 §八 A5 四步：dream 全自动选单 `auto_invalidate` + audit contradictory 置信门槛 + 否决回路含 stats `invalidation` 段——外加 C 批：review 批量裁决 + `/api/me` 自助面 + 认证失败审计 `user.login_failed` + 匿名限流 `rate_limit_anon_per_min`） | merge 6e720a7 |
| M102 | 写入面原子化抽取（R4-D1：`extract_on_add` 经 LLM 把长正文拆为 N 条自包含事实、逐条走 pending 门、原文行不落库、additive `extracted_ids`；失败 fail-open 回退原文）+ R4-D2 session 图片回填（claude-code JSONL 内嵌图片经 `RawSegment.images` 旁路、原料落 `<data_dir>/imgraw`、共用 describer+缓存追加到 M70 冻结占位行——多模态三步走收官） | merge a7db140 |
| M103 | 部署生态（R4-E1..E4：ghcr.io 多 arch 镜像挂发布管线 + 团队 ParadeDB compose 样例 + systemd 单元与 fail-closed 拉起 runbook + S3 异地备份与 IM webhook 两 recipe + `memory import` mem0/openmemory 两格式） | merge ad653b8 |
| M104 | 记忆安全叙事 + 公开口径对照（round5 b24，零代码：architecture §8.4 投毒防御矩阵——业界四防御方向 × 灵台机制对照 + 灵台独有不受信来源隔离行，signing 按威胁模型裁定不立项；testing §2.1 业界公开读数对照表附 cognee-eval 存在性勘误——业界公开 LoCoMo 数字全部是自报；README/integrations 投毒叙事行） | merge 494700a |
| M105 | on-write cross_check 取代裁决面强化：第六裁决补同槽教义 + 时间倒挂守卫（StaleBench 两条保守判据产品化；prompt v2——同主体同槽位 + event_date 时间先后，JSON 契约逐字节不动） | merge fa0b859 |
| M106 | encode redact 认知增补段——sensitive 零产出根修（修的是模型认知面；终形态 M106c：标记自解释 + system 增补段 + user note 前缀，3/3 救活） | merge 6507be1（+ a6a5966） |
| M107 | 审核闭环包——裁决去盲盒（round7 R7-A/C：conflicts 行内联双侧快照 + review 双栏对比卡与键盘流 + 积压 badge） | merge 2fe979b |
| M108 | 溯源互链包——指针可点 + 会话产出反查（round7 R7-B） | merge 482c7d1 |
| M109 | 检索体验包——URL-as-state + 命中高亮 + 过滤翻页（round7 R7-D/E） | merge 75b13d2 |
| M110 | 图谱可视化——实体一跳邻域子图（round7 R7-F；vendored cytoscape） | merge c8e31e7 |
| M111 | 版本 diff——版本链相邻版本对比 + 回滚摘要（round7 R7-G） | merge ec2c05a |
| M112 | 全局命令面板——任意页 Cmd/Ctrl+K（round7 R7-H，纯前端） | merge a3317fa |
| M113 | 呈现打磨包——scope 下拉单源 + 真实总数 + 列排序 + 相对时间 + 空态 CTA + stats 时序柱图 + transcript 分段对话（round7 R7-I+J+K） | merge 0cab951 |
| M114 | 写入与反馈闭环包——记忆新建表单 + 检索反馈打分（round8 R8-A/B） | merge 91dee02 |
| M115 | 审计事件浏览页——`GET /api/audit` + `/app/audit`（round8 R8-C） | merge 7a2fca6 |
| M116 | dream runs 观测——stats 页近期 runs 段（round8 R8-D） | merge 5532f23 |
| M117 | 导航角色裁剪与可发现性——profile `is_super` + MENU 按角色裁剪 + 三个保留页入导航（round8 R8-E） | merge 7c14d55 |
| M118 | 系统观测包——system config/backup 两端点 + `/app/system` 页 + stats 五段（round8 R8-F） | merge 7c5ec94 |
| M119 | 交接单 Agent 消费面——note 数组形态摘要修复 + `lingtai handoff inbox` + session-start 交接单注入 + MCP `handoff_list` / `handoff_get` / `handoff_accept`（先读后写、接手幂等、`done` 留给人） | merge 9180aaa |

## 2. DDD 重构与后续批次（批 0-16，2026-12-02 → 2026-12-06）

权威 spec：[2026-12-02-lingtai-ddd-restructure-design.md](archive/specs/2026-12-02-lingtai-ddd-restructure-design.md)
（裁定 D1-D5：平衡清洗注释/全面解冻契约/真冗余+参数化测试/业界粒度 crate 重划/方案甲逐域搬家）。

| 批 | 主题 | 落点（merge） |
|---|---|---|
| 批 0 | 契约解冻起步：archive 12 脚本退役 + frozen-contracts 重写为重构期口径 + CLAUDE.md 三节植入 | 6a128e0 |
| 批 1 | lingtai-types crate（model/query/pointer 迁入） | a7100ee |
| 批 2 | lingtai-store crate（backend/sqlite/pg + 13 窄视图 + 契约清退） | a53a825 |
| 批 3 | store 方言 IR（query_ir/purge_ir）+ sqlite 迁移两段式折叠 | e72137a |
| 批 4 | lingtai-llm crate（chat/embed/rerank/config 四端口，零 workspace 依赖） | 7e2df3d |
| 批 5 | lingtai-memory crate（events 12 常量 + MemoryService/LedgerService + hooks 端口） | 95846d3 |
| 批 6 | lingtai-search crate（SearchEngine 七阶段 + SearchTuning 13 槽位收敛） | 44cede6 |
| 批 7 | dream 整理（common 七项单点 + PASS_ORDER 总表 + 四改名） | 021111a |
| 批 8 | lingtai-graph crate（GraphBackend 三实现 + GraphService + hits） | bfad1b0 |
| 批 9 | lingtai-identity crate（AuthStep 链 + login_core + OAuth AS + LDAP） | e8d9f48 |
| 批 10 | lingtai-ingest D1 注释清洗（66 处全清） | be77410 |
| 批 11 | MCP 工具重命名（九件套新名落 wire + 双形态覆盖测试） | 124cf2d |
| 批 12 | server 分域（src/api 十域）+ 调度器骨架化（spawn_tick_loop） | a18615f |
| 批 13 | CLI 名词-动词树（16 顶点 + args struct 化 + eval 拆轴） | 3750c59 |
| 批 13b | core 退役——12-crate 终态达成（门面迁 memory + shim 清退） | 73db354 |
| 批 12b | store 大文件拆分（sqlite/ 17 + pg/ 16 双层化 + dual_tests 140 上提） | 6bb4798 |
| 批 14 | 收尾清洗批（见下节收官叙事） | a290491 |
| 批 15 | 语义正确性批——三裁决 R-B15-1/2/3：默认可见集仅 Active / 无鉴权自动批下限 0.5 / L2 team 泛化人审（另含批量审批、outbox、local 网关 60s） | fa560a6 |
| 批 15b | 递延三项收口——A4b review 分页+提案标注+409 existing_proposal_id / B2 encode 行级 fail 水位（3 次封顶）/ C2 dims 漂移启动 warn + 嵌入回填周期调度 | c65dfa7 |
| 批 16 | encode 产出质量评测臂——`lingtai eval --encode-quality`：金标对照 LLM-judge 四态判分 → 三读数（gold_recall/precision/empty_case_pass），19 条七类金标（R-Q2 人工 PR 维护）+ `--draft-gold` 建库模式，读数不进 CI（R-Q3）；首跑 0.889/0.667/3/3 | aa207ce |

批 0-6 指向各批在 main 上的提交：原 merge 提交已随历史改写（线性化）不可达，
所指提交的树与原 merge 相同。

### 批 14 收官叙事（2026-12-05）

批 14 = DDD 重构收尾清洗批，七件串行（T6→T1→T2→T3→T4→T5→T7）：

1. **旧命令名清尾**（25 处处置：21 改 + 盲区扩面 4 + MCP wire 冻结豁免 2）；
2. **生产注释面编号全量清洗** 2724 处（7 crate 80 文件；串面 31 处豁免记档）；
3. **事件常量前缀收口**（store 两常量改名 `EVENT_MEMORY_DUE/ACK` + dream 十 pass kind
   常量化，值逐字节冻结 + 双值锁）；
4. **命名与门面终局**（`stage_assemble_and_touch` 改名 + engine.rs 微外提守行数线 +
   三豁免落账）；
5. **store 治理包**（backend.rs 3290 → `backend/` 目录七文件纵切 + purge 段界互锁 +
   test-util feature 门 + mcp/engine 行数线补漏——**全仓生产文件 <2000 行达标**）；
6. **测试精简**（断言集合等价锁判据下七族表驱动化 + 结构面三件；**裁定 D3 预估
   −15~25% 经实测修正为 −0.7% 真值终态**——判据优先于数字：全仓字面重复测试体
   0 组 + 断言等价逐族映射 + llvm-cov 六域不降三重证，读数详见
   [testing.md](testing.md) §3.6）；
7. **docs 终态化**（本 milestones 双语 + CLAUDE.md 终版 + 架构/测试板块滚动 +
   豁免面 EX-1~12 终态记档 + `truncate_chars` 文本原语归一 types::text）。

重构全程行为零漂移（结构批 1-13）+ 受控收尾（批 14）；每批独立合并 main、全量门槛
（test-all rc=0 + clippy -D warnings + fmt --check + accept-m3 绿）。

## 3. 未编号批次（2026-12-07 → 2026-12-26）

里程碑编号在 round6/7/8 内延续（见 §1）；下列批次在同一窗口落地，未占 M 编号。

| 批次 | 主题 | 落点（merge） |
|---|---|---|
| b29 工程效能包 | 30 天 PR 慢度分析落产（零产品代码）：pre-commit hook 对暂存 .rs 过 rustfmt（`.githooks/pre-commit`，每台机器经 `core.hooksPath` 激活）+ test-all 四段计时行与 total 行、启动时宿主 load1>4 打 WARN（IO 饥饿假死形态——只告警不失败）+ 三条运维知识双语入档 testing.md §5.3 | 6408b9c |
| b28 LME 宽窗读数 | 读数补全（零产品代码）：LongMemEval ×2 预算宽窗臂按对齐配方补全——QA 0.3857 → 0.4714（较 16k 窗 T 基线 +8.6pp，宽上下文正增益在第二语料复现）+ LME top-N 曲线 top-200 档落表（Mem0 基准窗口形态，QA 0.5095）；回填 testing.md §2.1 | 215485b, a478340 |
| 跨域借鉴首批 | 30 天复盘（防返工规约五条）+ 裁决回放臂（`eval --adjudicate-replay`，prompt 改版判例遵循率行为门）+ monitor 产出遥测门 | e0401dc |
| exposure signals | 曝光底账 + 反馈溯源键——每次用户面检索（REST `/api/search`、MCP `memory_search`）落一条带逐命中 rank 的 `memory.exposed` 事件（位置去偏所需的曝光分母），反馈事件 additive 加 `rank` / `source` 两键（分子溯源）；消费半边等信号存量；`[search] exposure_log = false` 是运维逃生舱 | e0401dc（与跨域借鉴首批同一次 merge） |
| confidence hint | 检索低置信元信号——thin + rerank 分数门 + REST/MCP direct 的 additive `retrieval` 键（缺省门关） | 123b788 |
| events 分级保留 | 白名单窗口清理 + 双后端 `(kind, at)` 索引（schema v26 / PG v27）+ `events.pruned` 自审计；缺省 `memory.exposed` 30d | 107aca6 |
| quality audit | 分层抽样质量审计——dream 第十一 pass（五层 × 三布尔，纯读数）+ `dream.quality` 聚合事件 + stats 第六键（缺省关） | f2fd65f |
| context sweep | 干扰收益实证 k-sweep 臂——同命中集逐 k 重跑 QA 链 + `context_sweep` 增益曲线段 | 1bd47f8 |
| profile preload | 会话预取——`memory profile` 子命令 + hook 的画像正文段（serve 零改动） | 3a38127 |
| decay type days | type 分层衰减率——`decay_type_days` 覆盖表 + 分型衰减 pass（缺省零漂移） | ab30e73 |
| memory bisect | as-of 逐点归因臂 + 3.2pp 噪声带 | d6801af |
| docs 滚动 | 跨域批次文档板块滚动补账；两处行为门真模型读数收口（quality 矩阵 + k-sweep 曲线） | 07c72dd, 7a2c0cf |
| retire-rust-ui | Rust 版 UI 退役——图谱/导出移植进静态工作台、OAuth 同意页迁入、`static/` 编译期内嵌、浏览器级验证脚本入库 | d6311ee |
| fix-me-profile | 个人设置页在无档案与鉴权关闭身份下显示说明而不跳走 | b98ff9e |
| 历史包袱 + round9 WebUI | 历史包袱修复（OAuth refresh 回查账号态、hooks 四命令超时、集群参考栈可起、MSRV 抬到 1.91、`.env.example` 入库；未知配置键与 watch 两项本批未动，由下一行收口）+ 管理控制台整批——置信度由系统判定、不采信客户端自报（`[governance] judge_confidence`），各处范围标签友好显示，全部表单弹框走标准壳，团队与项目实体（前缀定死、名称必填且唯一、成员批量操作、项目一对一归属），订阅的事件类型可搜索多选，审计标题中文化，导出范围勾选，模型接入设置存库并经 `/app/settings` 配置，界面文案不中英混排 | c88fa97 |
| 裁定落地（fix-followup-decisions） | 七条裁定收口：全部配置结构体拒未知键（残留键启动报错指名）；超管可读、写他人底账（读门三态 + 写面 owner 裁定单点）；集群首启竞态根治（库级引导锁 + AGE 建图同锁，生产样例换 lingtai-pg17-all）；移除 `lingtai watch`（16 → 15 子命令）；浏览器套件开跑前加脚本语法门 | 2a09ea3 |
| 推荐批次（同分支二次合并） | 推荐批次：`/api/me/peers` 同事姓名表、`session ingest --follow` 持续采集（mtime 全精度水位线）、模型接入设置保存后热加载（五个设置槽位 chat / chat_small / embedding / reranker / vision 免重启生效，serve 进程内各 LLM 客户端槽位原地重建；本批保留的 `restart_required` 标志由下面的 fix-llm-propagation 批退役）、错误文案 l10n 裁定（协议层英文保留为面向 Agent 的契约） | 236b95f |
| fix-peers-noauth | 同事姓名表回归修复——`/api/me/peers` 按契约在无身份时答 401（鉴权关闭形态恒如此），而工作台经 `api()` 直接取它，导致会话页与交接单页（列表与详情）被弹去 `/login`（该形态下是 404 空白页）；现改为先问身份、已登录才取，页面套件的鉴权关闭段覆盖这四个消费页，ui-verify 的沙箱规则改用真实路径（软链下的 checkout 也能跑） | 9f2a296 |
| fix-llm-propagation | 模型接入设置跨进程传播——热加载此前只重建处理保存请求的那个进程里的槽位，其余 api 副本与 worker 要等重启才换新；现在每个 serve 进程每 30 秒从库里重读密封文档（没变不解密、不重建，设置 GET 应答前先同步），并退役 `restart_required`（GET/PUT/DELETE 不再带该字段，DELETE 答 `{}`，重启横幅与待生效角标移除） | 06e25e9 |
| round10 webui | 系统设置页按槽位分页签（页签带来源标签、只显示当前卡片、当前页签记在网址里、切页签不丢未保存输入），重排槽加接口形态下拉（TEI / Cohere，TEI 下无模型名）；保存不再重置已存的 `format` 或弄丢配置文件里的密钥（缺席键沿用库内覆盖、没有则取配置文件基线——探测端点同规则），系统可观测位读实时状态 | 474583c |
| fix-teams-page | 团队·项目页改为分区重绘（壳、清单、右栏与面板各自重画；面板容器只写一次）——修掉骨架卡一直转、未归属视图里「新建项目」按钮点了没反应、项目表操作列被裁切、≤ 900 px 下的横向溢出、天花板报错露出英文原文、非超管与加载失败时骨架不停、勾选框 / 搜索框丢焦点；另补首用空态、网址记团队 + 页签、紧凑筛选，以及点名阻塞项目的本地化 409 详情 | 19c1c42 |
| fix-time-local | 工作台绝对时间按浏览器时区显示——服务端的 UTC 戳原先被十二个页面模块各自的 `fmtAt` 与 relAt 悬停标题截断后当作 UTC 墙钟显示（UTC+8 用户看到的时间慢 8 小时）；common.js 里一份共享 `fmtAt` 统一换算（无时区的戳按 UTC 读、纯日期值不动），全部消费方已迁移 | 682867c |
| 速修第一批（fix-audit-batch1） | docs 审计后代码侧复核的第一批速修：`POST /api/capture` 请求体上限 2MB → 64 MiB（仅本路由——session-end hook 整文件上送，超 2MB 的会话原先恒 413、outbox 永久重放；上限按「整文件当单文档建索引」的实测内存放大定）；`[dream.decay_type_days.<type>]` 拒未知键；dream feedback pass 的事件改走门面、带 `run_id` 进 `/api/dream/runs`；`devlog-bootstrap.sh` 超时分支不再崩溃；session-start hook 取索引失败不留空标题 | d5021dd |
| docs-sync-audit | 板块与代码同步审计——八对板块文档 + recipes + README / CLAUDE.md 约 330 处修订，三条被文档与注释写错的事实以实测纠正（PG advisory lock 按库隔离、无鉴权部署缺省自动审 min=0.5、经 test-all.sh 跑时容器未起是响亮红）；85 份已收口 spec 与 8 份实施 plan 归档到 `docs/archive/` 并写明生命周期；代码类改动只有注释 | d4d7ada |
| 速修第二批（fix-audit-batch2） | docs 审计后代码侧复核的第二批速修，十三条：LDAP 与关闭鉴权同配改为启动报错（与 OAuth 同一规则）；限流启动日志如实反映实际挂载；`skills_supply = false` 撤下 skills / resources 四方法（此前只有 `skills/*` 被 rmcp 的 capability 门拦下）；别名拆链校验归属，答 404 而不是删掉别的 scope 的别名；个人导出 jsonl 补 `expires_at` / `trigger_at` / `fired_at`；导出页与文件头明示 transcript 部分不受 scope 过滤；档案清空两后端落 NULL 而不是 `""`；SQLite 事件 payload 解码失败与 PG 同口径上抛（脏行卡住哪些消费面已记档）；段索引 `-p` 守卫不再误伤 `my-plugin-w001` 这类普通会话；scope 含逗号拒收（存量行仍可改）；`config set auth_token` 回显脱敏；`engine.rs` 的阶段方法平移到 `engine/engine_stages.rs`；CLI help 与七处「advisory lock 实例级」注释按实测（按库隔离）更正 | 0d3f9942 |
| 速修第三批（fix-audit-batch3） | docs 审计后代码侧复核的第三批速修 + 三条安全项复核：别名拆链改为带归属条件的单条 DELETE（去掉先解析再删的窗口）；webhook 轮次按订阅隔离（读事件失败的订阅不拖累同轮其它订阅）；`[server] trusted_proxies` 把门 `X-Forwarded-For`，反代后的匿名限流按真实客户端计（真 nginx + 客户端容器实测）；官方镜像补 `pg_dump` / `pg_restore`；段向量回填（`transcripts_without_vector`）与强制重嵌（`reembed_step`、`/api/admin/embed-backfill` 的 `force` / `cursor`、`lingtai embed --force`）；设置页换嵌入模型时提示重嵌；`lingtai-mcp` 的 `lib.rs` 拆分（skill 渲染与订阅循环迁出）；`subscriptions/listen` 读失败退避；登录表单拒跨站提交；OAuth refresh 轮换改取走即删、记录按哈希存储并兼容旧键；会话结束 hook 的根治设计稿（方案 C：hook 只登记、脱离的后台进程走适配器路径投递——行为门实验未跑） | 31790205 |
| 速修第四批（fix-audit-batch4） | docs 孤儿清理补上索引联动：store 契约 `tombstone_transcript_sessions` 返回被标记的行 id，索引联动收进门面 `Lingtai::tombstone_transcript_sessions`（与保留期清理同形）；读侧对存量兜底——两后端 `transcript_knn` 跳过已清理的段、段检索通道丢弃已清理的行；此前已删文档的段继续占段检索名额，并以片段为空的命中返回 | 6b80c390 |
| 奥卡姆退役批 A（occam-a-retire-inert） | dream 的 decay / quality 两个 pass 退役（纯删除）：十一 pass 收为九个，配置删 `decay_soft_days` / `decay_hard_days` / `quality_sample` 与 `decay_type_days` 子表（存量配置带这些键时启动报错指名），存储契约删 `stale_memories` / `adjust_confidence` / `random_active_by_type`；stats 的 dream 段六键保留、退役两键恒 null 不再回放；调度器无 chat 时不设门——循环存活是模型接入热加载的消费者（执行中改判，spec §3.4）；as-of 经审阅改裁保留。连带落档批 J（`occurred_at`）的 spec 与实施计划。合并点全量门 2244 / 0、浏览器级 627 / 627 | 55e99968 |
| 会话结束 hook 根治（feat/session-end-hook-flush） | 审计第三批设计稿的方案 C 落地：SessionEnd hook 只把会话文件路径登记进 `~/.lingtai/spool/`（垫片恒退出 0、不读会话文件），脱离会话的后台进程 `lingtai session flush --drain` 走与 `session ingest` 同一段代码投递，同键幂等收敛；失败分三类（瞬时：退避八轮后放弃、跨触发计满五次进 `failed/`；鉴权：整轮收手、留队；永久：直接隔离并附原因）；认领制保证一次投递只动自己那一份；旧版 `outbox/` 的整文件载荷自动转送；`session-start.sh` 开头补送上次放弃的；`lingtai doctor` 接脚本漂移提示与队列积压；三轮独立审查（20 + 13 + 12 条）全部处置。合并点全量门 2339 / 0；真模型实验 E-A / E-C 没跑 | 0f9027db |
| occurred_at（奥卡姆批 J 一级） | 业务发生时间——`memories.occurred_at`（SQLite v28 / PG v29）；encode 取会话事件时间、upgrade 取簇最早、promote 与 audit 继承；`MemoryDto.occurred_at`；`since` / `until` 换轴到发生时间（`COALESCE(occurred_at, created_at)`）；镜像导出往返；eval `--qa-context-date` 改读列（指针回溯退役）；行为门 A / B / C 读数见 testing.md §2.6。合并点全量门 2362 / 0、验收 ALL PASS | 68146600 |
| 速修第五批（fix-audit-batch5） | 登录失败限流与审计：按账号（10 次）与客户端地址（30 次）两个独立维度的滑动窗（15 分钟），配了 `[auth.ldap]` 即生效；到阈值答 429 且不外呼 LDAP；判定即占位，并发突发时真去验凭证的次数不超过阈值；每次真做了凭证校验的失败落一条 `user.login_failed`（`blocked_by` 标出落定时已到阈值的维度，不含口令）；认证失败审计中间件跳过登录端点（登录端点的 401 恒为口令错）；CLI 分辨两种 429。两路独立审查的处置、对标业界与读数见 `docs/specs/2026-12-12-code-audit-fixes.md` §十三。合并点全量门 2407 / 0 | dc1ee92f |
| 速修第六批（fix-audit-batch6） | 登录限流的遗留项与客户端地址取值：按人抹除时删掉错口令 `user.login_failed` 行的 `ip` 键（按被尝试的用户名匹配）；`X-Forwarded-For` 的全部头行当同一个列表、在字节上自右向左读到第一个非受信地址即停（读不出的条目只在真实客户端右侧才让整个头作废）；限流地址键 IPv6 按 /64 计（审计行仍记精确地址）；被拒的尝试进日志留痕（每轮拦截第 1 次与之后每个数量级各一行告警）；补 `run()` 接线锚与「验证通过后答 503 也清账」的用例。NIST 的累计上限经核实后裁定不做。两路独立审查的处置与读数见 `docs/specs/2026-12-12-code-audit-fixes.md` §十四。合并点全量门 2421 / 0 | 9ecc9627 |
| 速修第七批（fix-bm25-case-fold） | BM25 大小写两后端对齐：SQLite 形态的索引侧 jieba 分词与查询预分词走同一个折叠函数（`jieba_folded_tokens`，与 pg_search 的 `LowerCaser` 一样逐字符折），语料里只以大写形态出现的专名用哪种写法都查得到——改前 SQLite 查 `Caroline` / `caroline` 各 20 / 0 命中、PG 各 0 / 20，改后两边都是 20 / 20。1650 道公共题配对（纯 BM25、LoCoMo、两后端）：PG R@5 +5.75pp、SQLite +1.25pp；标准仪器 0.3576 → 0.3685。不是 docs 审计带出的条目——来自 2026-12-12 Web UI 验收时的行为发现。两路独立审查的处置与读数见 `docs/specs/2026-12-12-code-audit-fixes.md` §十五与 testing §2.7。合并点全量门 2440 / 0 | bc87d52d |
| 速修第八批（fix-sqlite-index-commit） | SQLite 形态的磁盘索引提交不再逐文件 fsync：两个落盘 tantivy 索引（`index/`、`transcripts-index/`）只是底账的缓存、每次启动全量重建，上游 `MmapDirectory` 却每次提交都刷盘（一次单文档提交是八个文件上的十三次同步，macOS 上每次是 `F_FULLFSYNC`）；lingtai-search 新增 `CacheDirectory`，读、删、锁、监听委托 `MmapDirectory`、写保持它的语义（WORM、临时文件 + rename、属主读写权限），只是不做磁盘同步；每条加写 p50 从 125 毫秒降到 12 毫秒（机器被占时）/ 6 毫秒（较闲时），检索读数不变。同样不是 docs 审计带出的条目——它是调大小写折叠批的仪器时量到的「SQLite 写路径约 6 adds/s」的归因。两路独立审查的处置与读数见 `docs/specs/2026-12-12-code-audit-fixes.md` §十六与 testing §2.8。合并点全量门 2440 / 0 | 088153ef |
| 奥卡姆九批（occam-b…i 单链） | 奥卡姆退役程序九批单链合入：反馈线退役（B）、记忆边图谱退役（C）、Skill 通道取一走原生供给（D）、提案自动审与到期提醒窗口（E）、audit pass 改写入时校验（F）、MCP 直连面用 REST 角色模型（G）、install 缺省直连（D′）、promote 降可选 + generate 收缩 + pull 与 L0 退役（H）、entity 读数做实（I）——增益成立、保留可选（缺省关），人审抽取 95.0% / 95.6%，约 68.3 万 tokens / 千条记忆；transcripts 蒸馏主路径的 scope 覆盖洞记入程序总账 | 合并 `42053ad8`，2026-12-16（合并点 2339 / 98、验收 ALL PASS；收口 `741cff77`；单链 158 笔） |
| 交接单团队池（handoff-team-pool） | 交接单改池单形态（`to_user` 可选 + `to_team` 池单、缺播种到创建者的唯一团队；规格 `docs/archive/specs/2026-12-16-handoff-team-pool.md`）：`claim_handoff` CAS 认领、团队可见的 pending / accepted 与完成撤回门、REST / MCP / CLI / hook / UI 同口径、`GET /api/me/teams`；行为门 B-2 的未授权批量失败模式被边界文案消灭——用户裁定接受「反问 = 合规保守行为」（预登记线按原样留档） | 合并 `d89cb44a`，2026-12-17（分支读数 2368 / 98 ALL PASS + ui-verify 599 / 599；合并点校准见 §3.1；收口 `eda2565f`） |
| 批 J 挂账清理（occam-j-cleanup） | 检索平局裁决稳定化（时效输入取整秒 + 两处 id 平局次键，跨进程命中清单一致率 99.4%、改前 90–95%——此前的命中序读数与本批之后不可比）、TIME: 协议单侧窗引导（行为门 14 / 14）、`occurred_dt` 坏输入 fail-closed + 亚微秒钉微秒（两后端逐字节等）、accept-m3 条目 4 显式 occurred_at 参与等价 diff、WebUI 记忆页创建 / 发生两列（修「创建」列渲染 DTO 缺键恒空的既有 bug）+ view / profile 换轴、三条测试钉（空串 400、导出 frontmatter 键序、NULL 回落） | 合并 `c95d826d`，2026-12-17（合并点全量门 2373 / 0 / 98、验收三段真跑 ALL PASS、ui-verify 599 / 599；收口 `9877f75a`；testing §3.1 校准） |
| 压缩边界联动 dream（bench-k-compact-wake） | 压缩边界唤醒：Claude Code 的 PreCompact hook 在每次压缩前登记当前会话（`session flush --enqueue --compact`），投递的每段带加法键 `compact`，serve 在这类采集落库后写 `wk:dream` 标记，dream 循环取到即开一轮、不等 `[dream] schedule_secs`；零新配置键；规格 `docs/archive/specs/2026-12-16-bench-k-compact-wake.md`，行为门读数见 testing §2.12 | 与叠在其上的批 L 同批合并 `aeda4b12`，2026-12-17（本批分支自己的读数是 `d0726a29` 上的 2359 / 98，早于叠在其上的批 L 两次对齐 main；合并点门禁记在批 L 那一行） |
| 置顶记忆档（bench-l-pinned-tier） | 置顶记忆档：逐条可置顶的 `pinned` 一等布尔位，只认人的显式动作（REST `PATCH`、`upsert-by-source`、CLI 的 `memory pin` / `unpin`）；本人置顶的 active 记忆在每次会话启动经 Claude Code 的 SessionStart hook 全文注入，带常驻预算（6000 字符 / 50 条 / 单条 800 字符——`lingtai memory pinned`）；dream 不自动归档置顶行、置顶行上的提案不自动应用；纯加法（迁移 SQLite v30 / PG v31、DTO 的 `pinned` 键、版本快照第 14 键、导出与镜像导入往返；规格 `docs/archive/specs/2026-12-16-bench-l-pinned-tier.md`；行为门读数见 testing §2.13） | 已合并 `aeda4b12`，2026-12-17（合并点 2431 / 99——合并树与分支尖端 `5e6b4138` 逐字节相同，代码尖端 `56bd5827`；accept-m3 ALL PASS；变异八次全杀；行为门读数见 testing §2.13；叠着上一行的批 K；合并点校准见 §3.1） |
| 导出为压缩包（export-zip-okf-tree） | 下载面把 OKF 树打成单个 ZIP（`GET /api/export?archive=zip`、per-user `format=zip`）；store 树渲染单点 + zip 装配；平铺 md / jsonl 缺省逐字节不变；WebUI 导出形态单选；规格 `docs/archive/specs/2026-12-17-export-zip-okf-tree.md`，门读数见 testing §4.3 | 已合并 `74707218`，2026-12-17（合并点 2439 / 99——合并树与分支尖端 `05114c3c` 逐字节相同；ui-verify 605/605；合并点校准见 §3.1） |
| 置顶开关与审核面标记（webui-pinned-toggle） | WebUI 置顶面：列表页行内开关 + 只看置顶筛选、详情页开关与头部置顶 tag、审核面「置顶行 / 目标已置顶」标记（服务端 `proposal_target_pinned` 一个 additive 字段）；零 schema / 新路由 / 依赖；规格 `docs/archive/specs/2026-12-17-webui-pinned-toggle.md`，门读数见 testing §4.3 | 已合并 `0e747e60`，2026-12-17（合并点 2440 / 99——合并树与分支尖端 `f40f0dc7` 逐字节相同；ui-verify 621/621；合并点校准见 §3.1） |
| 置顶标记补两处（webui-pinned-followups） | 批 N 二级：详情页对在途提案行带「提案 / 目标已置顶」tag、批准确认点明目标与置顶态（目标置顶转 danger），人工裁决队列左右栏对置顶的一侧带「置顶行」tag；三个 tag 助手上提 common.js 供三处共用；零服务端、零 schema、零 i18n 新键；规格 `docs/archive/specs/2026-12-17-webui-pinned-followups.md`，门读数见 testing §4.3 | 已合并 `80f1df9a`，2026-12-18（合并树与分支尖端 `4d94c160` 逐字节相同：ui-verify 641/641、static_ui 42/42，代码尖端 `3c60cb02`；整分支终审 With fixes 的两条 Important、定向复审的五条与续审的两条边角全清；Rust 面与 i18n 字典相对合并前的 main 逐字节未动，全量门读数沿 2440 / 99） |
| 置顶位随行回填（pinned-quiet-backfill） | 批 N 三级：REST 单条 GET 缺省路径在提案行上回填 `proposal_target_pinned`（目标 quiet 读——不触目标行 recency；目标行不在按 false；`?at=` 历史读不带），应用提案的两类审计事件带 `target_pinned`（人工越过置顶保护的留痕），详情页撤掉对目标行的两次自取、弹框前重读提案行；零 schema / 依赖 / i18n 键；规格 `docs/archive/specs/2026-12-18-pinned-quiet-backfill.md`，门读数见 testing §3.1 与 §4.3 | 已合并 `8e90730b`，2026-12-18（合并树与分支尖端 `80869c11` 逐字节相同：全量门 2443 / 99、ui-verify 645/645，代码尖端 `dbd46e0b`；合并点校准见 testing §3.1） |
| 批准提案的前置条件（pinned-apply-precondition） | 批 N 四级：批准提案的知情确认前置条件——`apply_memory_proposal` 加可选的期望目标置顶态，两后端在 apply 事务内比对（读后比对、同款条件下沉目标 UPDATE 的 WHERE、0 行臂重读区分过期与归档 → `CoreError::Stale` → REST 409）；记忆服务 `set_status_with_expectation`（其余路径带期望 → 400）；自动审恒带「目标未置顶」应用，关掉判定到应用的窗口；写面自带提案指针的行不进置信度自动批（恒留 pending——关掉基线上不带前置条件就应用提案的旁路）；详情页带确认框据以渲染的置顶位、409 时重读本行（i18n 键 `mem.st.stale`）；apply 事务拒绝跨 scope 的提案行（422）——写面接受客户端自带的 `sources`，在本 scope 批准一条伪造指针行曾能改写别的 scope 的记忆（基线既有的越界面，上一条关掉的是它的全自动变体）；零 schema / 依赖；规格 `docs/archive/specs/2026-12-18-pinned-apply-precondition.md`，门读数见 testing §3.1 | 已合并 `78c9d1f9`，2026-12-18（合并树相对分支尖端 `ac69b831` 只多抖动修复合并 `bafa1998` 的三个文件：全量门 2450 / 0 / 99——合并点重跑——ui-verify 653/653，代码尖端 `226240e4`；合并点校准见 testing §3.1） |
| 写面拒绝保留的提案指针（write-face-pointer-guard） | 提案行只经 `propose_*` 出生：`sources` 里以 `lt:edit:` / `lt:deprecate:` 打头（含裸前缀与嵌套前缀，两族并存同样）的条目被拒并点名——`MemoryService::add` 落库前拒（所有写面汇于此）、`MemoryService::update` 拒旧值里没有的保留指针（旧值走静默读）、upsert-by-source 在入口即拒（先于 writer 门与判存探测）、REST save 与 direct 形态在 `DirectBackend::add` 入口再判一次（先于抽取与置信度判定，被拒的写入不花模型调用）、MCP `memory_add` 在工具层判定（`lingtai local` 网关同样答 `invalid_params`，带保留指针的长正文不再先花一次抽取调用），REST 400 / MCP `invalid_params`；删 `add_reviewed` 里因此不再可达的指针判定；守卫之前的伪造行不动数据、批准仍被同 scope 守卫拒——其余旁效见 architecture 已知边界；零 schema / 依赖 / UI；规格 `docs/archive/specs/2026-12-18-write-face-pointer-guard.md`，门读数见 testing §3.1 | 2026-12-19 已合入本地 main（合并 `e86ca1b1`，合并点全量门 2460 / 0 / 99〔4672 秒〕，未推送）；在分支 `write-face-pointer-guard` 上（门读数取自代码尖端 `5f9cf38a`，其后的提交只动文档）：全量门 2460 / 0 / 99（288 秒）、accept-m3 ALL PASS、ui-verify 653 / 653（按面等价沿用——`static/` 与 Web 路由文件相对批 N 四级合并点 `4442320d` 逐字节相同）、变异二十条全 killed |
| 写面保留 `lt:` 指针命名空间 + 伪造提案行读路径（lt-namespace-guard） | 客户端写面拒一切以 `lt:` 打头的条目——`sources` 条目（REST save、两形态的 MCP `memory_add`）或 upsert-by-source 的 `source` 以 `lt:` 打头（含裸前缀、未知族与嵌套前缀，区分大小写）即答 `400` / `invalid_params`、点名条目、零写入；判定在三个客户端入口（MCP 工具层、`DirectBackend::add`、upsert 入口），领域咽口仍只守提案两族——dream 各 pass 照常落其余族；存量伪造提案行在读路径上不再跨 scope 生效——单开互斥、409 的 `existing_proposal_id` 与 `proposal_target_pinned` 回填（单条与列表）只认目标所在 scope 的 pending 提案；三处取行路径先判权后触 recency——REST 单条 GET 的缺省分支（静默读 → 判权 → 响读，响读后按现 scope 复判）、`source_view` 下钻（回表静默读、memory 条目带 additive 键 `scope`、工具层先判完全部条目再逐行响读）、upsert-by-source 的判存探测（一次静默前缀查询；空白 `source` 答 400）；规格 `docs/archive/specs/2026-12-19-lt-namespace-guard.md` | 已合入本地 main（合并 `051b102f`，合并点全量门 2471 / 0 / 99〔6356 秒〕，未推送）；在分支 `lt-namespace-guard` 上收口（代码尖端 `500c376a`；基线 main `7f16af09`）：全量门 2471 / 0 / 99（514 秒）、accept-m3 ALL PASS、ui-verify 655/655 passed、变异四十一条全 killed、真进程探针 13 / 13；审查链：任务审查 ×5 Approved、整分支终审（opus）「还需修（轻）」→ 修复波次 `85296294` + `03d83a4d` → 定向复审（opus）全部处置、无新的 Critical / Important → 尾项 `500c376a` |
| 指针消费位绑定属主 + 画像轮归档行容错 + 保留期豁免收紧（lt-consumer-scope-guard） | 批 N 七级：dream 的指针消费位把每条 `lt:` 指针绑定到承载行所在的库——升格轮的批准对账只在承载行与目标同 scope 时归档 `lt:e:` 指向的原件、参与资格判重只认原件所在 scope 的引用；晋升 / 泛化的已做防重只认目标库（`project:<slug>`，或映射到的 team）里的指针行，映射改过的 team 重新获得泛化；画像轮的单键探测只取 owner 自己库里的行（首见的未归档行，在 LLM 调用之前探测），画像件已归档的 owner 计 `skipped_archived`（事件键与调度日志字段同名）、水位照推进、不调 LLM，不再中止整轮；转录保留期的「被引用」豁免两后端统一成元素级精确匹配（`lt:t:` 前缀锚定、不在用户串上用 LIKE——SQLite 的两条现存绕过与通配读法一并收掉）；存量伪造行不删不改；规格 `docs/archive/specs/2026-12-19-lt-consumer-scope-guard.md` | 已合入本地 main（合并 `16ec910f`，合并点全量门 2479 / 0 / 99〔按树等价采纳——合并树与分支尖端同树，未重跑〕，未推送）；在分支 `lt-consumer-scope-guard` 上收口（代码尖端 `11f416f0`；基线 main `3a02e045`）：全量门 2479 / 0 / 99（640 秒）、变异十五条全 killed、任务审查五组 Approved（任务 1–5）、整分支终审（opus）「可合并」→ 修复波次 `12ead606` → 定向复审（opus）全部处置 → 尾项 `11f416f0`；ui-verify 与 accept-m3 按面等价不重跑（`static/`、Web 路由文件与 serve 的路由、应答零改动） |
| 判权先于副作用的收尾 + recency 卫生（authz-before-side-effects） | 批 N 八级：`last_accessed_at`（recency 信号）只由真实访问写入——要判角色的取行经后端契约新增的静默读口 `MemoryBackend::get_quiet`（直连形态走 `get_memory_quiet`，网关形态委托 `get`）取行、判权通过后才响读：MCP 工具层的按 id 预检（`source_view` / `memory_edit` / `memory_deprecate` / `reminder_ack`）、`memory_get`、直连形态的提案取目标门 `gated_target`，以及 REST 三条写面（`PATCH /api/memories/{id}` 与两条提案路由，共用取行门 `row_for_write`），取行门都按响读到的现 scope 复判（`source_view` 的持有行同）——被拒的请求不触任何行；四类维护性读改静默（内联与回填的重嵌、审阅队列的侧记忆快照、dream 横向对账的近邻回表、图谱命中的溯源状态回表）——带内联重嵌落库的行（REST save 与 MCP `memory_add` 都在内）出生不再带访问时刻，跑回填不再抹平访问历史；直连形态的 `reminder_ack` 不再触目标行；`source_view` 下钻读失败降级 warn；REST `/api/search` 与直连 `memory_search` 的逐命中响读保留（已知冗余，记后续账）；除这处失败应答外 wire 零变化；创建时间要不要自带新鲜度信号等裁定（规格 §七 第 2 条）；规格 `docs/specs/2026-12-19-authz-before-side-effects.md` | 已合入本地 main（合并 `a5d1cd85`，合并点全量门 2489 / 0 / 99〔按树等价采纳——合并树与分支尖端同树，未重跑〕，未推送）；2026-12-20 在分支 `authz-before-side-effects` 上收口（代码尖端 `b87f3053`，基线 main `9b9309e1`）：全量门 2489 / 0 / 99（552 秒；修复波次之前 625 秒、之后 551 秒，三遍同读数）、变异十六条全 killed（计划清单十条 + 逐调用位五条 + 「下钻读失败即中止」一条）、任务审查四组 Approved、整分支终审（opus）「With fixes」（0 Critical / 2 Important / 9 Minor）→ 修复波次 `d54a979b` + `c8928f62` → 定向复审（opus）十一条全部处置或已排期——它在修复 diff 里抓到一处修复波次自己引入的文档错误（REST PATCH 被列进「不再带访问时刻」的写入面），连同两处 Minor 与范围外观察第 1 条随尾项 `b87f3053` + `6d2030ac` 处置，第 2 条记规格 §七 第 8 条；ui-verify 与 accept-m3 不重跑（`static/`、Web 路由文件、`scripts/`、`integrations/` 零改动） |
| recency 定稿 + 检索回表冗余读 + 保留期豁免按属主绑定（recency-creation-anchor） | 批 N 九级：排序公式的 recency 项改从 recency 锚点起算（`last_accessed_at` / `created_at` / `modified_at` 里可解析的最晚一个；三者都不可解析的行无锚点、无 recency 项）——新写的行自带最强的一项、从写入时刻起衰减（批 N 八级之后它在被访问之前一项都不带）；由预登记的五臂 A/B 定稿（LoCoMo 记忆臂：B 对 A 净 +6 / +9、B0 对 A +34 / +17，都越过噪声尺与随机带），并在待合并二进制上补跑三臂复核（T0 / T02 / W0：+34 / +17 复现；同龄库上这次改动近似等于「关掉访问驱动的 recency」加平局裁决；在合成年龄分化的库上，缺省权重下 recency 开比关少中 17 / 9 题——net(W0 对 B)，k = 5 超出随机带——所以缺省值在真实时间结构上还没有量过，记后续账）；REST `GET /api/search` 的命中行回填收成一个静默读单点（`hit_rows`），逐命中取行不再写 `last_accessed_at`——该面上只有引擎尽力而为的命中回写写它（直连形态的 `memory_search` 仍逐命中响读；记后续账）；转录保留期的「被引用」豁免按属主绑定（引用的 active 行必须落在转录属主自己的 `personal:` scope 族；存量跨属主引用从此不豁免任何转录），owner↔scope 映射单源下沉 `lingtai_types::pointer`；评测新增逐题明细落盘口（`LINGTAI_EVAL_RETRIEVAL_DUMP`；`idx` = 源数据集的行下标）；wire 零变化、无配置键、无迁移；升级提示：改过 `[dream] default_user`、或带存量跨属主 `lt:t:` 引用行的部署，升级后首轮清理会清掉此前被豁免的过期转录——先导出（`lingtai memory export --with-transcripts`）；规格 `docs/specs/2026-12-20-recency-creation-anchor.md` | 2026-12-20 合入本地 main（合并提交 `999abedd`；代码尖端 `72ed455c`，基线 main `210446e8`，分支尖端 `15d1dbbb`；未推送）：全量门 2503 / 0 / 100（620 秒，宿主负载偏高；第一轮在 `54cb9ca8` 上红两条逐位恒等用例——锚点改动暴露的时序偶红，修法不动被测语义）、变异二十四条全 killed（计划十八条 + 打分循环下标变异 + 命中回写清空 + PG 单侧 LIKE 两条 + 为定向复审要求补的断言配的两条）、任务审查四组 Approved、整分支终审（opus）「With fixes」（0 开口 Critical / 3 Important / 16 Minor）→ 修复波次 `9ed05974` + `a287b612` + 文档订正 `0e312adc` → 定向复审（opus）「With fixes」（终审 19 条判决：16 ADDRESSED / 1 部分处置 / 1 合理未改 / 1 按约定不计；修复 diff 新发现 0 Critical / 1 Important / 9 Minor）→ 尾项 `72ed455c`（REST 用例补检索前的前置断言、落盘用例的 gold 断言比 id、四处 rustdoc 收到 3 行）+ 文档二次订正 `70ec5300`（重铺库上对 recency 关的直接配对、k = 5 限定、`dream.default_user` 消费面、OpenAI 与 Elasticsearch 的取证标注、0 起的 rank 算式）→ 在 `72ed455c` 上变异整批（二十四条）与全量门重跑；ui-verify 与 accept-m3 不重跑（`static/`、Web 路由文件、`scripts/`、`integrations/` 零改动） |
| 直连 `memory_search` 回填改静默读（direct-search-quiet-backfill） | 批 N 十级：直连形态 `memory_search` 经一个静默读单点（`hit_dtos`）回填命中行——命中行的 `last_accessed_at` 只来自引擎的命中回写（此前回填 Dto 的逐命中响读会对同一批行再写一次；检索回表冗余的最后半边，REST 半边随批 N 九级闭合）；wire、可见性与排序不变；该面上的访问时刻自此尽力而为（引擎的异步回写——改前随请求同步写上）；两个检索面的源码标记守卫对齐（直连面按生产段计数三种响读拼写 `.get(` / `::get(` / `get_memory(`，恰为已知的三处 `self.lt.get(`，另一个写者 `touch_accessed(` 零出现；`api/search.rs` 测试模块之前四种拼写零出现）；规格 `docs/specs/2026-12-20-direct-search-quiet-backfill.md` | 2026-12-20 合入本地 main（合并提交 `73b0db00`；代码尖端 `445bbcc3`，基线 main `e225cb94`，分支尖端 `9f9e4e5b`；未推送）：全量门 2507 / 0 / 101（571 秒）、变异二十二条全 killed（计划四条 + 执行期十八条）、任务审查（sonnet）Approved（0 Critical / 0 Important / 1 Minor）→ 整分支终审（opus）With fixes（0 Critical / 1 Important / 7 Minor）→ 修复波次 `896c4af0` + `768c0d32` + 文档 `fbcc54ab` → 定向复审（opus）全部发现已处置、无新的 Critical / Important（五条新 Minor 与一条范围外观察随收口处置：测试 `445bbcc3`、文档 `a89d6c2d` + `e7e4188d`）；ui-verify 与 accept-m3 不重跑（`static/`、Web 路由文件、`scripts/`、`integrations/` 零改动） |
| 审核页批准入口的知情确认（review-approve-pinned-precondition） | 批 N 十一级：审核页的单条 / 批量批准接置顶前置条件——与详情页同一份知情确认（弹框前重取、目标置顶转 danger、409 提示并重读本页）；批量批准把目标置顶的提案排除在外（确认正文第一行报实际发出的条数、第二行只报实际随批的在途提案）、其余提案带「期望未置顶」、确认期间置顶态变了的逐条 stale 并单独提示，跨页选中的条目批量前逐条重取、重取期间连点让位；`POST /api/memories/status-batch` 加通告式期望键 `expected_target_pinned`（只对批准在途提案的条目生效）、失败项带结构化 `code`；批准判定收成单源 `proposal_approval_of`；裁决队列行内置顶一侧带「置顶行」tag；提案动词按类型分「改写 / 下线」；规格 `docs/specs/2026-12-20-review-approve-pinned-precondition.md` | 2026-12-21 合入本地 main（合并提交 `38a1f432`；代码尖端 `3733b136`，基线 main `42bbf2ab`，分支尖端 `9e26ea0e`；未推送）：全量门 2510 / 0 / 101（612 秒）、浏览器级全套 715 / 715（页面套件 145 × 2）、变异三十九条（服务端 9、前端 30）全 killed；任务审查（sonnet）服务端规格符合 ✅、前端规格符合 ❌（一条 Important），质量都是 With fixes（各 0 Critical / 1 Important / 3 Minor）→ 修复 `0f67fd2a` / `05834662` → 整分支终审（opus）With fixes（0 Critical / 3 Important / 11 Minor）→ 修复波次 `09adbeb7` + `fd52f90f` + `3d2cf4f3` + 断言 `fa7601d9` + 文档（二）→ 定向复审（opus）：终审 14 条全部已处置或规约处置成立、专项核对六项成立；修复 diff 里量出 1 条 Important（批量确认正文第二行的在途提案条数含被排除的条目）与 2 条 Minor → 复审尾项 `3085f316` + `3733b136`（第二行只报实际随批的在途提案；两道让位守卫各补一条断言，F25 / F26 从单独存活转被杀）+ 文档（三） |
| 审核页批量面的边角收尾（review-batch-edges） | 批 N 十二级：审核页批量批准——不在当前页的选中条目并行重取、核对期间两个批量按钮禁用且入口单飞（取代批 N 十一级的逐条重取与连点让位：`batchSeq` 退役，批 N 十一级尾段的两条让位断言随之退役），以重取完成后的选择集为准（含补读循环与空选择集守卫）；重取答 404 的行跳过并从选择集清掉（幽灵选中自愈——「已不在」写进确认正文第二行，不出确认框的三条早退路径走提示条）；上限检查挪到剔除之后；确认正文点名被排除的置顶行上的提案（归一去首尾、按码点截断到 24）且随批的提案按改写 / 下线分报；核对指示带 `role="status"`、批量条标 `aria-busy`、转圈有样式；服务端只加 `batch_failure` 的 `code` 映射单元用例；wire 不变；规格 `docs/specs/2026-12-21-review-batch-edges.md` | 已合入本地 main（2026-12-21 快进合并，合并点 `38e31a70`——分支先 rebase 到线性化后的主干 `5504641d`；代码尖端 `a752fdfc`；未推送）：全量门 2511 / 0 / 101（750 秒）、浏览器级全套 751 / 751（页面套件 163 × 2）、变异五十二条（服务端 3、前端 48 + 组合 1）—— 51 killed、1 预期存活；任务审查（sonnet）→ 整分支终审（opus：0 Critical / 3 Important / 11 Minor）→ 一次修复波次 `e3121ecf` + `b459b93e` → 定向复审（opus：0 Critical / 0 Important / 6 Minor）→ 复审尾项 `66d001b9` + `a752fdfc`；门读数、审查链与合入记档见规格 §六 |
| 归档行的恢复入口 + 提案行终态标注 + 提案应用的审计位（archive-restore-proposal-audit） | 批 N 十三级：归档行在详情页的主操作从「启用」（必答 422 的死路——状态面拒绝 `archived → active`）改为「恢复」——发既有的回滚端点回到归档前最后一版（新在前第一条快照状态在场且非归档的版本），确认框写明将恢复为哪种状态与版本号、将撤回的归档后修改（标题 / 正文 / 标签的变化量，类型 / 所属范围 / 置信度 / 置顶位回到归档前——没改过不出）与归档原因（按原字显示），dream 归档的行带「可能再次归档、要长期保留请在恢复之后再置顶」的警示；已应用的提案行是终局——头部「已应用」标注（按版本链里有没有应用快照判，不是最新一条）、不出「恢复」、版本链上回到非归档状态的回滚也不提供；未应用的归档提案行可恢复、确认框点明恢复后重新待审；版本链自己的回滚确认点明状态变化；提案 tag 的 tooltip 按状态取（非在途不出将来时），详情页与审核页的禁用确认不再说「可再启用」；两类 applied 事件 additive 带知情位 `expected_target_pinned` 与调用方 `reason`（`/api/events` 的 id 键投影滤掉、webhook 收得到），审计页摘要把治理位前置成 tag；`"proposal applied"` 提成 types 常量 `PROPOSAL_ROW_ARCHIVED` 并成为保留 reason（通用状态路径带上它答 400、批量逐条 `invalid`）；没有新端点、没有 DTO 扩形；规格 `docs/specs/2026-12-21-archive-restore-proposal-audit.md` | 已合入本地 main、未推送（2026-12-22 快进合并，合并点 `591b8bfc1`——没有合并提交；代码尖端 `5234b76f`，基线 main `467235e0`；三道门在分支尖端 `6fddf548` 上读——其后只多两笔文档提交，合并点门按树等价采纳、未重跑）：全量门 2517 / 0 / 101（475 秒）、浏览器级全套 829 / 829（页面套件 197 × 2）、变异 36 条（前端 29、服务端 7）全部 killed 且杀点都对着目标断言；任务审查（sonnet）Approved（0 Critical / 0 Important / 4 Minor）→ 整分支终审（opus：0 Critical / 4 Important / 10 Minor）→ 定向复审（opus：四条 Important 全部关闭、修复 diff 没有引入 Critical / Important）→ 复审尾项；门读数、审查链与裁定见规格 §六 |
| 回滚落审计事件（rollback-audit-event） | 批 N 十四级：回滚落审计事件——记忆回滚（含归档行的「恢复」）补一条 `memories.rolled_back` 审计事件（payload 恰四键 `memory_id` / `version_no` / `from_status` / `to_status`；领域层 `MemoryService::rollback` 在回滚事务提交后旁路落库，回滚前用静读取取旧状态——读不出就不回滚；写失败仅告警，版本链仍是原子事实源）；审计白名单 66 → 67、种类目录加「记忆已回滚」、`/api/events` 路由白名单六类 → 七类（投影键不动——路由面只出 `memory_id`）、MCP 订阅通知的供给相关判定四类 → 五类（提取面不动）、Webhook 零改动（`memories.*` 通配与精确订阅可达、投原始 payload）；不补落 `memories.approved` / `memories.invalidated`（恢复不是新批准，stats 与 dream 观测计数不被污染）；审计页回滚类型的摘要显示「回滚到第 {version} 版：禁用 → 启用」（两语），状态名映射提成 `common.js` 的 `statusName()` 三处共用；没有新端点、没有 DTO 扩形；规格 `docs/specs/2026-12-22-rollback-audit-event.md` | 已合入本地 main、未推送（2026-12-22 快进合并，合并点 `35ebbcc96`——没有合并提交；代码尖端 `0c885423`，基线 main `0789538d`；门在分支尖端 `71e5a3e2` 上读——其后只多文档提交，合并后没有重跑任何门）：全量门 2525 / 0 / 102（533 秒）、浏览器级全套 841 / 841（页面套件 197 × 2、控制台套件 164 × 2）、变异 29 条（前端 12、服务端 17）全部 killed 且杀点都对着目标断言；审查链 = 控制者自查 → `95ed51b4`；任务审查（sonnet，只读）Approved with comments（0 Critical / 0 Important / 3 Minor）→ `0a5b6e63`；整分支终审（opus，只读）Approved with comments（0 Critical / 1 Important〔存量缺口：采集面不校验事件 kind，记规格 §七 首位〕/ 15 Minor）→ `0c885423`；定向复审（opus，只读）Addressed with residuals——终审 16 条全部处置到位（ADDRESSED 13 / RECORDED 3），修复 diff 没有 Critical / Important、残留 8 条 Minor（六条纯文档笔 `71e5a3e2`、两条补取证变异 `S-M16` / `S-M17`）；门读数、审查链、裁定与合入记档见规格 §六 |
| 采集面保留服务端自有的事件域（capture-kind-namespace） | 批 N 十五级：采集面保留服务端自有的事件域——`POST /api/capture` 对 kind 首个点分段落在种类目录域表里的非 transcript 事件答 `400` 零写入（16 个域；按域表派生——目录里还没有的同域 kind 同样拒），对任何请求者一致（超管与无鉴权信任态同拒）；比对逐字节，形似值仍是 writer 自有的 kind；应答回显的 kind 截到 64 个字符；判定落在 serve 的采集 handler（`capture_event` 的唯一生产调用点——文本绊线钉住调用与引用两张清单），`lingtai-mcp` 不动；没有新端点、没有 DTO 扩形、没有迁移；规格 `docs/specs/2026-12-22-capture-kind-namespace.md` | 已合入本地 main、未推送（2026-12-22 快进合并，合并点 `a3c3951c`——没有合并提交；代码尖端 `4a4147c0`，基线 main `e801e09f`；门在分支尖端 `39fc2565` 上读——其后只多文档提交，合并后没有重跑任何门）：全量门 2531 / 0 / 102（518 秒）、accept-m3 ALL PASS（宿主无 pg_dump 的 SKIP）、变异 18 条全部 killed 且 25 份判据读数逐条对上预期表；任务审查 sonnet（0 / 0 / 1 Minor）→ 整分支终审 opus（Approved with comments，0 / 0 / 12 Minor）→ 一次修复波次三笔 → 定向复审 opus（Addressed with residuals，0 / 0 / 7 Minor，尾项全部处置）；门读数、审查链、裁定与合入记档见规格 §六 |
| 内容回退后向量随之重算（rollback-reembed） | 批 N 十六级：内容回退后向量随之重算——回滚是「内容回退的正门」，但回滚后只同步 BM25、不重嵌向量（title / body 回退之后向量仍是回退前内容的，语义检索对着已被撤回的内容；改前读数：真嵌入模型三个种子，回滚把正文还原之后目标行的向量位次 8 / 1 纹丝不动）；领域层 `MemoryService::rollback` 在 `rollback_memory` 成功后**一律重嵌**（与 `sync_index` 同口径、排在索引同步与审计事件之后——它是回滚里唯一的外部 I/O；嵌入失败只 warn、回滚照常成功；重嵌走静默读），不做「内容变没变」的 noop 检测——规格初稿是条件重嵌，控制者自查与任务审查各自独立发现它拿事务前的读当前像有并发窗口（已撤回内容的向量会留存），改成一律重嵌；归档行「恢复」这类纯状态回退也多一次嵌入调用（向量不变——嵌入确定时）；写入时没配 embedder、之后配上的行回滚顺带补向量；store 契约、`WriteHooks` 端口、REST wire、审计事件 payload、Web UI 都不动；领域层双后端矩阵七条 + REST 一条 + 真嵌入模型的行为门 G1（回滚后向量位次 8 → 1、被撤回话题 1 → 14）；规格 `docs/specs/2026-12-22-rollback-reembed.md` | 已合入本地 main、未推送（2026-12-22 快进合并，合并点 `3fd5fc31`——没有合并提交；代码尖端 `e2efbd38`，基线 main `22d12098`；门在分支尖端 `f8635079` 上读——其后只多文档提交，合并后没有重跑任何门）：全量门 2539 / 0 / 103（643 秒）、accept-m3 ALL PASS（SKIP(B PG 快照): pg_dump 不在 PATH——快照与灾备冒烟断言跳过（已核对启动 warn））、变异 15 条全部 killed 且 22 份判据读数逐条对上预期表；审查链 = 控制者自查 → 任务审查 sonnet（0 / 0 / 3 Minor）→ 设计修订（一律重嵌）→ 整分支终审 opus（0 / 2 / 14）→ 一次修复波次 → 定向复审 opus（16 条全部处置、0 / 0 / 8 Minor）→ 尾项全部处置（动测试文件的一笔：顺序用例加 `biased`、补一条扣住期内的向量断言）；门读数、审查链、裁定与合入记档见规格 §六 |
| Webhook 通配订阅按点分界（webhook-wildcard-dot） | 批 N 十七级：Webhook 订阅的 `prefix.*` 通配按字符串前缀匹配、不查点边界——订阅 `memories.*` 的端点会收到采集面写得进来的 `memories2.x` 这类自定义 kind，而 Web UI 把同一个订阅只归在 `memories` 域下；本批让通配在点分界上匹配：`prefix.*` 只命中以 `prefix.` 开头的 kind（点后缀不限层数、空前缀 `.*` 仍是订阅全部、精确条目不动；订阅面校验、存储、REST wire、Web UI 都不动，没有迁移与配置键）；本批起按验收分级收口（`docs/testing.md` §3.7）——只跑了受影响 crate 的全部测试目标，没有跑全量门、accept-m3、变异批与整分支终审；读数、审查与理由见规格 §六 |
| edit 提案应用的重嵌排到索引同步与审计事件之后（proposal-apply-reembed-order） | 批 N 十八级：edit 提案被批准应用时，门面 apply 分支把重嵌排在审计事件与索引同步之前——嵌入端点挂起时目标行的索引内容（tantivy 形态——SQLite 缺省与 PG tantivy 逃生舱；pg_search 形态下 `sync_index` 直接返回，被拖后的只有审计事件）与 `memory.edit_applied` 被拖到嵌入超时（缺省 60 秒）之后；本批改成审计事件 → 索引同步 → 重嵌（失败仅 warn），只挪重嵌这一步——重嵌同样排在最后，回滚那边是先同步索引、后落审计事件（deprecate 那一支不动；人工批准与自动审的应用都经这里；没有迁移、配置键与 wire 变化）；新增双后端顺序用例（扣住嵌入端点期间读索引、事件与向量）；验收按 `docs/testing.md` §3.7 分级——读数、审查与理由见规格 §六 |
| 向量带内容哈希（vector-content-hash） | 批 N 十九级：记忆向量是无条件覆盖写、向量行不记得自己是给哪份内容算的——(a) 嵌入失败后那一行的向量停在旧内容上，回填只补缺行、修不了它；(b) 两次内容写挤在同一次嵌入的时长里，先写者的结果可能后落。本批让向量行带内容哈希（SQLite v31 旁表 `mem_vec_hash` / PG v32 `memory_vectors.content_hash` 列）：重嵌落库改条件写——读行与落库之间该行被改写或删除就不写；回填多一段掉队重算（调度器每轮、`lingtai embed` 不带 `--force` 也收敛）；升级前写入的向量不带哈希、回填不动（wire、CLI 文案键、配置键都不变；停在旧 schema 版本的库被拒开，手工配方见 [deployment.zh-CN.md](deployment.zh-CN.md) §4.3）；验收按 `docs/testing.md` §3.7 分级——读数、变异核验、审查与理由见规格 §六 |
| 回滚的审计事件进回滚事务（rollback-audit-in-tx） | 批 N 二十级：`memories.rolled_back` 此前由服务层在回滚事务提交后旁路写、`from_status` 取事务之前的静读取——带着两个窗口：静读取与事务之间落进的并发写会让事件记成读到的状态；事务提交之后、事件写入之前进程崩溃，回滚发生了却没有审计行。本批把事件挪进两个后端的回滚事务：`from_status` 取事务内被快照的旧行状态，事件写不进去则整个回滚失败，PG 侧回滚取事件写序锁、事务内等行锁的上限 5 秒；服务层不再在事务前读取，kind 常量的定义挪到 lingtai-store（memory 侧再导出）；验收按 `docs/testing.md` §3.7 分级——读数、变异核验、审查与理由见规格 §六 |
| 回滚带前置条件（rollback-precondition） | 批 N 二十一级：回滚此前是无条件写——确认框列的是页面加载时读到的版本链，其间别处落进一次写（行被编辑、置顶、归档或又回滚过）就被悄悄盖掉。详情页的两个回滚入口自此都带上确认时看到的链上最新快照号（`expected_latest_version`）；store 在事务里、行锁之后比对，不符答 409 且什么都不写，畸形或负数答 400，已应用的提案行不能经回滚离开归档态（422——链上有带保留 reason `"proposal applied"`）；验收按 `docs/testing.md` §3.7 分级——动了 store 契约的签名，所以全量门在分支尖端跑了一遍；读数、变异核验、审查与理由见规格 §六 |
| 复活到在途的已应用提案在 apply 事务处被拒（apply-applied-guard） | 批 N 二十二级：apply 事务此前只认一个条件——提案行是 `pending`——不读「这条提案已经应用过」的记录（它自己的归档步落在版本链上的保留 reason 快照）。批 N 二十一级堵住回滚这条路之前，经 REST 回滚回到在途的已应用提案行仍在底账里：它们带着原指针重新满足「在途提案」，再被批准一次就把同一次改写落到目标行上第二遍（edit 把目标再覆盖一次、悄悄撤掉其后的修改；deprecate 把目标再置一次 conflict）。两个后端自此在提案行的版本链上有应用快照时于 apply 事务里答 422——落任何写入之前、不取锁（能给链上添应用快照的写者只有另一个 apply，它在归档步的条件 UPDATE 上判负）；审核页批量面逐条答 `illegal_transition`，详情页对这类行不出批准入口、「已应用」按版本链判；验收按 `docs/testing.md` §3.7 分级——没有动 store 契约签名、迁移、types 与工具链，所以不跑全量门；读数、变异核验、审查与理由见规格 §六 |
| 详情页加载失败出空态、两条读之间的写有套件钉住（detail-first-load） | 批 N 二十三级：记忆详情页此前首次加载行读失败（行的 id 不存在或服务端答错）时页面主体停在骨架上、只有顶部一条错误横幅，URL 没带 id 时页面主体空白；浏览器套件也没有钉住「写落在版本链读之后、行读之前」这条设计降级路。详情页自此在行读失败后复位并重渲染——页面没有行时出空态（只有 404 说「未找到该记忆」，403 / 5xx / 网络失败说「加载失败」，原因留在横幅里），仍有旧行时把重读开头画出的骨架换回旧行，URL 没带 id 时同样出空态、没有横幅；套件补加载失败 6 条断言与回滚新流程 3 条（行读请求扣住、经接口置顶再放行——令牌旧、行新，服务端答 409、什么都不写，页面提示并重读）。只动前端、验证脚本与文档；验收按 `docs/testing.md` §3.7 分级——没有动 store 契约签名、迁移、types 与工具链，所以不跑全量门；读数、变异核验、审查与理由见规格 §六 |
| 三个姊妹详情页加载失败出空态、四个详情页的加载收进共用助手（detail-pages-first-load） | 批 N 二十四级：会话 / 交接单 / 用户三个详情页与改造前的记忆详情页同形——首次加载失败停在骨架上、URL 没带定位参数时页面主体空白、动作之后的重读失败同样停在骨架上，会话详情页对指针缺行（端点答 200 + `missing`）照常渲染一张空卡片。`common.js` 自此有两个共用助手：`app.load`（画骨架、取数，失败记下错误再上抛，`guard` 返回后仍在加载就复位并重渲染）与 `emptyState`（没有错误对象或 404 取「未找到」，其它取「加载失败」）；四个详情页都经它们加载——首次加载失败出空态、没带定位参数出空态且没有横幅、重读失败把骨架换回旧行，指针缺行出一句说明的空态；「加载失败」是共用键 `common.loadfail`。只动前端、验证脚本与文档；验收按 `docs/testing.md` §3.7 分级——没有动 store 契约签名、迁移、types 与工具链，所以不跑全量门；读数、变异核验、审查与理由见规格 §六 |
| 重读不画骨架、过期的完成丢弃、401 跳转前不出「加载失败」（shared-load-reload） | 批 N 二十五级：共用加载助手 `app.load` 此前每次加载都从画骨架开始——动作之后的重读也闪成骨架；两次重读并发时各自写 `state`、各自渲染、各自弹横幅；行读答 401 时已在跳登录、页面却画着「加载失败」并挂「未登录」的横幅。助手自此定型：首次加载画骨架，重取留旧行到新数据到（页面主体经 `lt-refetch` + `aria-busy` 盖一层轻遮罩与转圈）；`fn` 返回的对象只在这一次仍是最近一次加载时并入 `state`，过期的完成连同错误一起丢弃；401 的错挂 `status: 401`，画面与横幅都不动。四个详情页都把取数结果返回给助手，会话详情页只在加载落地后才取提炼产出。只动前端、验证脚本与文档；验收按 `docs/testing.md` §3.7 分级——没有动 store 契约签名、迁移、types 与工具链，所以不跑全量门；读数、变异核验、审查与理由见规格 §六 |
| 列表页接共用加载助手——首次加载失败的空态、重取留旧行；重取期间页面主体置 `inert`、bfcache 恢复后重验、转圈随视口居中（list-pages-load） | 批 N 二十六级：十三个列表页模块的加载函数此前同形——`state.loading = true; render();` 之后经动作包装 `guard` 取数、直接写 `state`、收尾一行兜底复位；于是首次加载失败时横幅挂着、骨架常转（403 与 5xx 不分），动作之后的重读闪成骨架、失败后骨架留在屏上，两次重读并发时各自写 `state`，行读答 401 时页面挂着「未登录」的横幅。自此十三页都经批 N 二十四 / 二十五级定型的助手 `load` 加载：首次加载失败出空态（「加载失败」；403 是「无权查看」），原因留在横幅里；重取留旧行到新数据到。助手收尾：重取期间页面主体置 `inert`（聚焦、点击、读屏都进不来，侧栏与顶栏照常可用）；后退 / 前进回到本页时页面重验（`pageshow` 带 `persisted`；401 早退的那一帧在恢复时补跑）；转圈固定定位、随视口居中，内容区是忙碌光标；实体页展开行的详情在列表落地后重取。两份浏览器级套件的同形夹具收进 harness，另加按需起 bfcache 浏览器的入口、两条真实往返进套件。只动前端、验证脚本与文档；验收按 `docs/testing.md` §3.7 分级——没有动 store 契约签名、迁移、types 与工具链，所以不跑全量门；分级门两次 58 个目标 770 / 0 / 0、浏览器级全套 `--form both --build` 1121 / 1121、浏览器级前端变异 47 组（31 条）killed 41 / 预期存活 6、守卫变异 68 / 68 取自代码尖端 `2ebe37e2`；审查链 = 任务审查 T0 0 / 0 / 3 → T1 1 / 0 / 2 → 处置两笔 → T2 0 / 1 / 3 → 处置两笔 → 整分支终审 0 / 2 / 8 → 处置 → 定向复审（sonnet）0 / 0 / 6——六条逐条对码后全部记档、不动代码（Ruling R-26-18）；读数、变异核验、审查链、裁定与理由见规格 §六 |
| bfcache 恢复后的重验走后台——不阻塞、数据没变不重画；页面套件段序与夹具的空值安全（restore-revalidate-background） | 批 N 二十七级：批 N 二十六级让后退 / 前进回到页面时页面重验，但走的是用户发起的重取那一条路——盖遮罩、置 `inert`、入口与落地各整块重画一次页面主体（未提交的输入丢失、阻塞一个往返——相对二十六级之前的 bfcache 行为是回退）。自此助手 `load` 把恢复起的那一次加载认出来：走后台——不盖遮罩、不置 `inert`、入口不渲染——取回的返回值与上一次落地逐字相同（规范化 JSON）就一点不重画（`load` 回 `true` / `"same"` / `false`）；页面的收尾按这个返回值分流（记忆详情页、审计页、统计页：用户发起的重读一开始收起展开的行，后台重验之后只在数据变了时收起；实体页：没变的重验发现展开行还是占位就补取详情；会话详情页：数据变了才重取提炼产出卡）。源码标记守卫钉着十七个页面模块的取数回调不写模块级的可变状态；助手的契约要求返回值 JSON 兼容。页面套件的 super 段挪到列表页加载、助手收尾、详情页重取三段之后、`focusProbe` 空值安全、那一处硬点击改限时软等，harness 起的两个浏览器都带 `--no-proxy-server`（读浏览器进程自己的启动参数自证）。只动前端、验证脚本与文档；验收按 `docs/testing.md` §3.7 分级——没有动 store 契约签名、迁移、types 与工具链，所以不跑全量门；分级门 3 次——最后一次 58 个目标 772 / 0 / 0、浏览器级全套 `--form both --build` 1217 / 1217、浏览器级前端变异 64 组（48 条）killed 58 / 预期存活 6、守卫变异 111 / 111 取自尖端 `26056172`；定向复审处置 `9aa6307c`（套件的一条断言删去一处恒真的合取项）之后浏览器级全套重取——1217 / 1217，基线与点名那条断言的变异 FA4 / FA15 一并重取、结果不变；审查链 = 任务审查 T0 0 / 0 / 3 → T1 0 / 1 / 1 → 整分支终审 0 / 2 / 11 → 处置 → 定向复审（sonnet）0 / 0 / 3——三条 Minor 的处置 `9aa6307c` + 收口；读数、变异核验、审查链、裁定与理由见规格 §六 |
| 切回标签页 / 网络恢复时也重验——带陈旧度、有草稿就让路、在途不另起（revalidate-on-visible） | 批 N 二十八级：批 N 二十七级让 bfcache 恢复走后台重验，但主流数据层缺省开的另两条触发面（回到可见、网络恢复）本仓没有——切到别的标签页看了几分钟再切回、合盖睡醒、断网恢复之后，屏上还是离开时的那一帧。自此登记助手听三个触发面：bfcache 恢复必验（不变）；切回标签页（`document` 的 `visibilitychange` 到 visible）与网络恢复（`window` 的 `online`，且页面可见）发 soft 票，由 `load` 入口按三件事放行——距上一次成功落地满 `STALE_MS = 5000` 毫秒（「没变」的那一次也算落地，失败不记——合盖睡醒时切回那次取数常在网络恢复之前失败，不能让它把随后的网络恢复挡住）、页面主体里没有用户改过且还连在文档里的控件（只认用户的事件；模态框里的不算）、没有别的加载在途；没放行回 `false` 什么都不做，放行之后走后台路径，没成功加载过的页面紧接着就照首载分支重跑；这份登记起的重验在途时后到的触发算同一次。窗口 `focus` 不接。已知边界：让路是静默的；在途那次失败不补跑被忽略的触发；实体页后台重验失败会把展开行收起（记后续账）。只动前端、验证脚本与文档；验收按 `docs/testing.md` §3.7 分级——没有动 store 契约签名、迁移、types 与工具链，所以不跑全量门；分级门 2 次——最后一次 58 个目标 773 / 0 / 0 与守卫变异 113 / 113 在 `098975fa` 上跑（其后只有文档）；浏览器级前端变异 39 组（34 条）killed 38 / 预期存活 1 / 判决不过 0 取自尖端 `81d13700`、浏览器级全套 `--form both --build` 1293 / 1293 取自其后的 `77da6ca7`（整分支终审处置，其后只有文档）；审查链 = 任务审查 T0 0 / 0 / 2 → T1 0 / 1 / 5 → 处置 → 整分支终审 0 / 0 / 8 → 处置 → 定向复审（sonnet）0 / 0 / 1；读数、变异核验、审查链、裁定与理由见规格 §六 |
| 实体页后台重验失败不收起展开行；登记助手改名 `refetchOnReturn`（refetch-on-return） | 批 N 二十九级：批 N 二十八级留下的已知边界——登记助手起的重验（bfcache 恢复、切回标签页、网络恢复）失败时，实体页的收尾把展开的完整详情卡收起并重画，之后数据没变的那一次不会把它展开回来；登记助手的名字 `refetchOnRestore` 只说对三个触发面里的一个，十七处登记行注释对没成功加载过的页面不准。本批：实体页的失败收起只认「屏上那一行还是占位」——展开的是完整详情卡时留着、那一块不重画、原因进顶部横幅；占位照旧收起，不留一个转不停的占位；`reload` 不接形参、按屏上状态判（T1 订正——批 N 二十八级 §七-10 记的「或用户发起」那一半在现有调用点下冗余）。登记助手改名不留别名、十七处登记行注释改准；新守卫 `a_failed_background_revalidation_keeps_the_expanded_entity_detail`，上一批只给了守卫的三条守卫变异（HB4 / HB6 / HB7）配上浏览器级对应物（连锁类）。只动前端、守卫字面、验证脚本与文档；验收按 `docs/testing.md` §3.7 分级——没有动 store 契约 / 迁移 / types / 工具链，所以不跑全量门；分级门两次——最后一次 58 个目标 774 / 0 / 0 与守卫变异 114 / 114 在 `108583d4` 上跑（其后只有文档）；浏览器级前端变异 13 组（11 条）killed 13〔含只有中止读数的 1 组〕/ 判决不过 0 取自同一尖端（预登记在实跑之后订正一处；重跑范围漏的两条补跑）；浏览器级全套 `--form both --build` 1297 / 1297 取自 `0fcd4b1e`；审查链 = 任务审查 T0 + T1 0 / 0 / 1 → T2 0 / 0 / 1 → 整分支终审（opus）0 / 0 / 4；按仓库主人 2026-12-26 的指示，收口后直接合并进本地 main、不再停在合并确认点；读数、变异核验、审查链、裁定与理由见规格 §六 |
| 浏览器级验证的在途账随主文档的离开清账；`drain` 回「是否落定」（drain-settle-on-leave） | 批 N 三十级：批 N 二十八级（§七-11）、二十九级（§七-5）留下的夹具欠账——页面套件每一遍有 29 次 `drain` 等满 5 秒上限（145 秒，占 328 秒墙钟的 44%）：页面读到 401 不读响应体就跳登录页，旧文档名下还没结束的请求再等不到 Playwright 的 `requestfinished` / `requestfailed`（探针量得读答 401 的、扣着没应答的、服务端还没答的都一样），在途账永远不归零。本批：主文档发出跨文档导航的请求时整账划掉；`drain` 回「是否落定」；页面套件配一条自检断言；守卫钉字面。只动验证脚本、守卫与文档——规格；读数、变异核验、审查链、裁定与理由见规格 §六。分级门一次（fmt、clippy、`cargo test -p lingtai-server --all-targets`：58 个目标 775 / 0 / 0）与变异（守卫 5 / 5；浏览器级 11 组——killed 10、预期存活 1）在 `818f1b05` 上跑；页面套件墙钟 328 → 198 秒、控制台套件 92 → 52 秒；浏览器级全套 `--form both --build` 1299 / 1299 取自 `8a36a24c`；任务审查（一环，sonnet）0 / 0 / 2 → 整分支终审（opus）0 / 0 / 5；按仓库主人 2026-12-26 的指示直接在本地 main 上做（不开分支、没有合并），未推送 |
| 外壳的切回即刷：回到本页时审核角标、身份面、语言与主题跟上（shell-refresh-on-return） | 批 N 三十一级：批 N 二十八级（§七-2）、二十六级（§七-6）、二十七级（§七-11）留下的三条挂账——外壳（`init()` 注入的侧栏与页头）不跟「回到本页」：审核角标只有 30 秒轮询；身份面只在建文档时探一次，换人登录之后后退回来，侧栏与顶栏还是旧身份画的；语言、主题在别处切过之后，恢复出来的文档外壳还是旧的。本批：三个触发面与页面主体的重验同款——角标恢复必读、切回 / 网络恢复按 5 秒陈旧度读（这条读走原生 fetch，会话失效时不另起导航）；身份面恢复必探、切回按陈旧度，探到有登录身份且与建文档时不同才整页重载、探不出结论不动；语言变了整页重载、主题就地重套（都在恢复与切回时核；网络恢复只补读角标）；两条读排到下一个任务、同一轮里接连到的触发并成一次。只动 `static/js/common.js`、页面套件与守卫。验收按 `docs/testing.md` §3.7 分级——没有动 store 契约 / 迁移 / types / 工具链，所以不跑全量门；分级门三次——最后一次 58 个目标 776 / 0 / 0；守卫变异 28 条——主判决 24 / 24（SB11 在初版守卫上存活过，守卫加强之后补钉），整分支终审处置补的 4 条红 3〔SB28 存活〕；浏览器级变异主判决 23 组（本批 17 条 + 重跑 6 条）killed 23 / 判决不过 0，终审处置补 4 组〔两对——各是第一次那条与它的重议〕——第一次判决不过 2、重议后 killed 2，都在 `52651275` 上跑；浏览器级全套 `--form both --build` 1339 / 1339 取自 `52651275`；审查链 = 任务审查（一环，sonnet）0 / 0 / 5 → 定向复审（第二轮补丁，sonnet）0 / 0 / 3 → 整分支终审（opus）0 / 0 / 7；按仓库主人 2026-12-26 的指示直接在本地 main 上做（不开分支、没有合并），未推送；读数、变异核验、审查链、裁定与理由见规格 §六 |
| 外壳两条读的陈旧度锚到成功上：读 / 探失败不算读过；守卫补三处漏钉（shell-staleness-on-success） | 批 N 三十二级：批 N 三十一级（§七-12、§七-13）留下的两条挂账——外壳的审核角标与身份面探测距上一次读满 5 秒才再读，起读时刻记在发请求之前，读 / 探失败也算读过：合盖睡醒时切回那一次的读常在网络恢复之前失败，一两秒后网络恢复那一次被陈旧度挡掉（角标要等 30 秒轮询、身份面 5 秒内的再切回不探），而页面主体的陈旧度锚在成功落地上；那一批的守卫另有三处同类漏钉。本批：角标的 `badgeAt` 挪到体解析成功之后，身份面的再探回调先判 `unknown` 早退、再记 `faceAt`（`on` / `off` / `gone` 算探成）——陈旧度的锚与页面主体和 TanStack Query 的 `dataUpdatedAt` 同一个口径；守卫把回到本页时拿它比的两个来源进切片标记、比较行改钉去空白的整行相等、早退钉死为恰三条、另钉两个起读时刻的位置（任务审查之后另加一条：早退总数按 `return` 词元数钉）；页面套件「外壳·」十八条 → 二十条。只动 `static/js/common.js`、页面套件与守卫。验收按 `docs/testing.md` §3.7 分级——没有动 store 契约 / 迁移 / types / 工具链，所以不跑全量门；分级门两遍（fmt、clippy、`cargo test -p lingtai-server --all-targets`：58 个目标 776 / 0 / 0——T0 + T1 之后一遍、守卫加强提交 `86c62853` 之后一遍）；变异：守卫级 38 条（批 N 三十一级的 28 条整份重跑 + 本批 10 条，含守卫加强那一笔配的 3 条）在 `86c62853` 上全红，浏览器级 8 组（本批 4 条 + 重跑 4 条）在 `31c6e030` 上 killed 8、判决不过 0；浏览器级全套 `--form both --build` 1343 / 1343 取自 `31c6e030`；审查链 = 任务审查（一环，sonnet）0 / 0 / 5 → 整分支终审（opus）0 / 0 / 5，处置都已落；按仓库主人 2026-12-26 的指示直接在本地 main 上做（不开分支、没有合并），未推送；读数、变异核验、审查链、裁定与理由见规格 §六 |
| 外壳两条读的在途去重：在途时来的切回 / 网络恢复 / 轮询不另起，恢复必读必探那一次不认在途；守卫换邻接钉（shell-inflight-dedupe） | 批 N 三十三级：批 N 三十二级规格 §七 的六条——那一批整分支终审记下的多读面（读 / 探在途未落定时每一个新触发都另起一条并发读，行为上无害、多的是读量；页面主体的重验有 `load` 的在途门与专测，外壳两处没有），以及守卫的早退钉还有 `throw` 这种不用 `return` 的等价退出、`off` / `gone` 算探成没有浏览器级断言、措辞两处、跑批脚本的退出码约定、推送前欠的全量门。本批：两条读各一个在途计数（起读置位、落定〔含失败〕清位，门里加一句）——在途时来的切回 / 网络恢复 / 轮询不另起，恢复必读必探那一次不看在途、照旧另起（基线行为），被挡的触发不补；守卫换邻接钉（早退行与比较行钉成跨行字面，总数钉两条留作第二道）；页面套件「外壳·」二十条 → 二十五条；断言名与注释各一处措辞改准。只动 `static/js/common.js`、页面套件与守卫。验收按 `docs/testing.md` §3.7 分级——没有动 store 契约 / 迁移 / types / 工具链，所以按验收分级以分级门把关（那一批欠的全量门已在代码尖端上补跑一次：2600 / 0 / 107，530 秒）；分级门一遍（fmt、clippy、`cargo test -p lingtai-server --all-targets`：58 个目标 776 / 0 / 0）；变异：守卫级 47 条（批 N 三十二级的 38 条整份重跑 + 本批 9 条；`throw` 形态先在旧钉上存活一次）在 `2d74a472` 上全红——整份取了三遍（第一遍里 SC2 的变异体写坏；订正 SD6 的变异定义之后第三遍是成文用的），浏览器级 15 组（本批 7 条 + 重跑 8 条）在 `2d74a472` 上 killed 15、判决不过 0——第一次判决两组不过：SD6 存活（那条变异体与原代码行为等价，订正变异定义后重取）、SB21 少红一条（预登记多推了一条，订正后重取），整份重判；浏览器级全套 `--form both --build` 1353 / 1353 取自 `2d74a472`；审查链 = 任务审查（一环，sonnet）0 / 0 / 5〔APPROVE、APPROVE〕→ 补核一 0 / 2 / 1〔仪器与记档的质量 REJECT〕→ 补核二 0 / 0 / 2〔仪器与记档的质量 APPROVE〕，处置都已落；没有派整分支终审（按仓库主人 2026-12-27 上午定的提速办法——小批不派）；按仓库主人 2026-12-26 的指示直接在本地 main 上做（不开分支、没有合并）；前两笔已在远端〔`origin/main` 2026-12-27 09:23:14 被推进到 `2d74a472`，不是本会话推的〕、收口这一笔未推送；读数、变异核验、审查链、裁定与理由见规格 §六 |
| 外壳身份面收口：网络恢复也探身份面、建文档时探不出结论的文档之后探出确定形态就整页重载补、鉴权被关掉之后整页重载、换人 / 语言重载给草稿与开着的模态框让路（shell-identity-closeout） | 批 N 三十四级：交接清单里的批 A——批 N 三十三级规格 §七「剩下的怎么排」里并成的两批之一，条目出自批 N 三十二级 §七-9 / -10、批 N 三十一级 §七-2 / -5 / -8 / -10 / -11、批 N 三十三级 §七-3 / -4。本批：软的那一路抽成 `shellSoft`，切回与网络恢复共用（角标按陈旧度与在途读；身份面过陈旧度与在途两道门才探），恢复必读必探那一次仍不看门；`checkIdentity` 去掉「建文档时探不出结论就不探」的早退、加信任态那一支——回到本页探到确定形态〔有登录身份或信任态〕而与建文档时不同才整页重载，探不出结论与会话已失效不动；外壳发起的整页重载都从 `reloadShell` 走——切回 / 网络恢复那一次遇到页面主体里的草稿或开着的 `<dialog>` 就让路、恢复必探那一次不让（任务审查指出模态框挂在 body 下、`hasDraft()` 不认它——修复回合补的）。页面套件「外壳·」二十五条 → 三十四条；夹具：轮询那一拍的 `/api/stats` 读带标记头单独计、「期望不重载」的断言之后补收敛夹具、角标两条断言名改准。只动 `static/js/common.js`、页面套件与守卫。验收按 `docs/testing.md` §3.7 分级（没有动 store 契约 / 迁移 / types / 工具链）：分级门两遍（修复回合前后各一遍：58 个目标 776 / 0 / 0）；变异：守卫级 62 条（带入的 47 条整份重跑 + 本批 15 条）在 `05e719e4` 上全红，浏览器级两轮——修复之前那一轮 23 组在 `3e3f9de8` 上（原判决 killed 20、判决不过 3，订正后重判 killed 23；读数留档不计入最终判决），修复之后整批重跑 35 组在 `05e719e4` 上 killed 35；浏览器级全套 1377 / 1377。审查链：任务审查 0 / 1 / 10〔Important-1：让路不认模态框里的输入——修掉〕→ 合并终审 0 / 0 / 12〔能留在 main 上〕。提交链四笔（规格、T0 + T1、T2 修复回合、收口），不推送 |
| `api()` 的 401 分流：同一轮多个 401 只去一次登录页、信任态的 401 按普通失败落地而不去登录页、角标那条读回到 `api()`（会话失效后回到本页那一拍与轮询那一拍都把页面带到登录页）（api-401-routing） | 批 N 三十五级：交接清单里的批 B——条目出自批 N 三十一级 §七-6 / -7 与批 N 三十四级 §一-6 / §七-11。本批：去登录收成 `api.js` 的一个入口 `toLogin()`——模块级的「正在离开」判重，一次离开只导航一次、文档从 bfcache 恢复出来时复位；读答 401 先现探一次身份面（探针由 `common.js` 在模块体顶层注册；在途的探共用），结论是信任态就按普通失败落地、其余才去登录页；三个入口共用 `reject()`，`unauth()` 挂 `redirecting` 标记——加载助手按标记认「正在跳登录」、不再按状态码认；角标那条读从原生 fetch 回到 `api()`（批 N 三十一级 Ruling R-31-10 的订正）；`profile.js` 与 `oauth-consent.js` 两处一行随动。页面套件 439 条 → 445 条（六条浏览器级流程与加载助手矩阵一行；「探出 gone 算探成」那条撤掉、「角标读不另起导航」那条的期望反过来）；守卫新函数十一条（守卫 58 → 59）。验收按 `docs/testing.md` §3.7 分级（没有动 store 契约 / 迁移 / types / 工具链）：分级门两遍（修复回合前后各一遍：58 个目标 777 / 0 / 0）；变异：守卫级两遍——`d47b43ed` 上 82 条（第一遍 7 条多红——预登记少推，实读订正之后重判 killed 82；留档不计）与 `652e0473` 上 84 条 killed 84；浏览器级两轮——修复之前那一轮 14 组在 `d47b43ed` 上（判决不过 2：两组在交接单页那条断言上中止——夹具缺口；留档不计）与修复之后整批重跑 14 组在 `652e0473` 上 killed 14；浏览器级全套 1389 / 1389。审查链：任务审查 0 / 0 / 8〔八条 Minor 全落在修复回合〕→ 合并终审 0 / 0 / 7〔能留在 main 上〕。提交链四笔（规格、T0 + T1、T2 修复回合、收口），不推送 |
| `api()` 的 401 分流的收尾：探针违约有兜底（控制台报一条、照旧去登录页）、守卫认全去登录的写法（先剔注释再用正则找，带自检样例表）、401 分流去重那条的夹具不靠时序（api-401-closeout） | 批 N 三十六级：条目出自批 N 三十五级规格 §七-6 / -7 / -8 与批 N 三十四级规格 §七-7。本批：`api.js` 的 `probeFace` 给探针的 reject 接 `catch`——`console.error("face probe rejected", e)` 之后按「探不出结论」落地，读答 401 的那一拍照旧去登录页（现注册的探针不会 reject，产品里的可观察行为不变）；`on401` 收回 `export`；`common.js` 一句注释收准。守卫 NA-2 从六种字面的计数改成「词法级剔注释 + 两条正则 + 位置断言」——全树的去登录导航恰等于 `api.js` 的 `toLogin` 里那一处；扫描器带自检样例表（新测试函数 `login_navigation_scanner_examples`；守卫 59 → 60；`regex` 进 `lingtai-server` 的 dev-dependencies）；NA-3 另钉「`on401` 不导出」、NA-5 加兜底钉；identity 邻接钉去缩进。页面套件 445 条 → 447 条（新增「探针违约」流程与它那一页的收尾检查；401 分流去重那条的期望加两个读数——探针那条档案读也扣住）。验收按 `docs/testing.md` §3.7 分级（没有动 store 契约 / 迁移 / types / 工具链）：分级门四遍（T0 + T1、T2、T2 补、T3 之后各一遍：58 个目标 778 / 0 / 0）；变异：守卫级——最终 103 条（带入 84 + 新配 19）在 10cfbab2 上 killed 103〔其中预期存活 3〕，另有一条补充变异 GB20 killed（定向复审之后补配、不入表——给既有计数钉当牙），c781c3fa 上 100 条 killed 100（留档不计），浏览器级 17 组在 c781c3fa 上 killed 17；浏览器级全套 1393 / 1393。审查链：任务审查 0 / 0 / 9〔都是 Minor——其中两条是守卫的真实缺口，修复回合 T3 补钉并另配 3 条变异〕→ 定向复审 0 / 0 / 6；小批，没有派整分支终审。提交链六笔（规格、T0 + T1、T2 修复回合、T2 补、T3 修复回合、收口），不推送 |

---

*维护惯例：新里程碑/新批次完成时本表滚动追加；一行一条不展开叙事，细节归 specs 与
SDD 账本。*
