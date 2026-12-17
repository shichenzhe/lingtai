# spec 在飞账本（活文档）

> **地位**：本目录只放**仍在修订中**的 spec / 账本——批次收口、存续事实滚进 docs/ 板块之后，下一次文档巡检会把它整体挪进 [`docs/archive/specs/`](../archive/specs/README.md)。现行事实源是 docs/ 板块与代码，本目录只回答「为什么」。

## 现存文件

| 文件 | 主题 | 状态 |
|---|---|---|
| `2026-12-11-legacy-baggage-fixes.md` | 历史包袱修复批 + 其后各收口批的记档位（裁定落地、模型设置热加载与跨进程传播等） | 仍在追加收口记档 |
| `2026-12-11-webui-management-console.md` | WebUI 管理控制台整批与 round10 欠账（含未清条目） | 仍有欠账条目 |
| `2026-12-12-code-audit-fixes.md` | docs 审计后代码侧问题的逐条复核裁定 + 速修批次记档 + 会话结束 hook 根治的落地记档 + 第五批登录失败限流与审计的记档 + 第六批登录限流遗留项与客户端地址取值的记档 + 第七批 BM25 大小写两后端对齐的记档（§十五）+ 第八批 SQLite 形态磁盘索引提交不再逐文件 fsync 的记档（§十六）（速修八批与 hook 根治都已合入本地 main，未推送；第七批在分支 `fix-bm25-case-fold` 上、第八批在叠于其上的 `fix-sqlite-index-commit` 上完成，按先七后八的顺序合入；安全三项的复核结论在 §九，各批的审查处置、读数与遗留裁定在 §十 ～ §十六） | 仍有欠账条目 |
| `2026-12-12-handoff-agent-consumption.md` | 交接单 Agent 消费面（note 数组形态修复 + `lingtai handoff inbox` + session-start 注入 + MCP `handoff_list` / `handoff_get` / `handoff_accept`） | 已收口 |
| `2026-12-12-occam-program.md` | 奥卡姆退役程序总账（功能冗余逐项判定、拆批 A–J、跨批裁定、业界对标闸口结论、各批状态） | 在飞 |
| `2026-12-12-occam-a-retire-inert.md` | 批 A：decay / quality 退役（纯删除；dream 十一 pass 收到九个，stats 六键保留两键恒 null；as-of 经审阅改裁保留） | 已合入（55e99968） |
| `2026-12-13-occam-j-occurred-at.md` | 批 J 一级：业务发生时间 `occurred_at`（列 + 派生规则 + DTO + `since` / `until` 换轴；评测日期源改列） | 已收口（已合入本地 main 68146600，未推送；读数见 docs/testing.md §2.6，收口记档见 spec §八） |
| `2026-12-13-occam-b-feedback-retire.md` | 批 B：反馈线退役 + `session_capture` 摘除（检索反馈采集、曝光日志、dream 反馈隔离级一并退；MCP 工具 14 → 12、dream 九 pass 收到八个；三个事件种类留作历史只读） | 已收口，停在合并确认点（分支 `occam-b-feedback-retire` 尖端见 spec §八，未合入 main；读数与收口记档见 spec §八） |
| `2026-12-14-occam-c-memory-graph-retire.md` | 批 C：记忆边图谱退役（dream `link` pass、`memory_edges` 读写面、`GraphBackend` 三实现与 AGE / Neo4j 镜像、`/app/graph` 页；dream 八 pass 收到七个、REST 路由 80 → 79；实体图不动；`memory_edges` 表停写不删） | 已收口，停在合并确认点（分支 `occam-c-memory-graph-retire` 自批 B 尖端 `2f093343` 线性叠放，未合入 main；全量门 2275 / 98 目标，验收 ALL PASS，浏览器级 595 / 595，行为门 C1 改前改后各 24 / 24；读数与收口记档见 spec §八） |
| `2026-12-14-occam-d-skill-channels.md` | 批 D：Skill 通道取一（删 `generate skill-md` 与 `skill_list` / `skill_read`、MCP Skills 扩展缺省关、hook 目录改指 `memory_get`；`lingtai local` 降可选挪到批 G 之后） | 已收口，停在合并确认点（分支 `occam-d-skill-local` 自批 C 尖端叠放，未合入 main；全量门 2305 / 99，行为门 D1 28 / 28、D2 6 / 6；收口记档见 spec §八） |
| `2026-12-14-occam-e-proposal-auto-and-due-delivery.md` | 批 E：提案个人域自动审 + 到期提醒窗口与送达（`memory_edit` / `memory_deprecate` 在个人域与新增同策略自动应用、team / project 仍人审；`lingtai due` 与 `GET /api/due` 的缺省窗口改无界；hook 到期段截 30 行、截断时段尾报未列出的条数；webhook → 无头 Agent 的参考接收器与配方） | 已收口，停在合并确认点（分支 `occam-e-proposal-auto-and-due-delivery` 自批 D 尖端叠放、开工前并入 main `6aef3cf2`，未合入 main；全量门 2342 / 100，验收 ALL PASS，行为门 E1 四项全过、E2-A 通过、E2-B 协议面全过（「可办」场景的写库子线四次里一次未过，记观察）；收口记档见 spec §八） |
| `2026-12-15-occam-f-write-time-check.md` | 批 F：audit pass 改写入时校验（encode 每条候选记忆入库前对照源段原文判一次：相反有更正就换正文、没有更正留 pending、不可证照写；`audit_sample` / `audit_auto_confidence` 两键删除；更正与留审带判词落事件；监控器加 `encode_check_error_ewma`） | 已收口，停在合并确认点（分支 `occam-f-audit-write-time` 自批 E 尖端 `244ed87c` 线性叠放，未合入 main；全量门 2337 / 100，验收 ALL PASS，浏览器级 599 / 599；行为门 F-B-1 两遍都通过（复判 276 条拦 3、257 条拦 1）；F-B-2 两遍都按字面不过线——第一遍的判分回空正文是仪器缺陷，第二遍仪器干净、precision 开 − 关 −4.91 个百分点（线 2），差来自一次运行的产出条数，待用户裁定；F-B-3 只记读数；读数见 docs/testing.md §2.7，收口记档见 spec §八） |
| `2026-12-15-occam-f-measurement.md` | 批 F 测量记录：encode 产物的无据率（预登记的读数定义与三条规则、两判决器四份快照、拦下条目的盲核、人工校准、R\* 与 FFR 读数、判定与局限） | 已收口（读数定稿；方法与读数入库，原始数据是会话的本机产物、不入库） |
| `2026-12-15-occam-g-mcp-team-access.md` | 批 G：MCP 面团队权限（serve 的 `/mcp` 直连面改用 REST 面同一套角色判定：普通用户按 ACL、成员名单、档位里的角色读写团队 / 项目库，没传 scope 的检索跨库；契约加 `scope_guard`，`search_as` / `list_skills` 带行级可见视图；超管、无鉴权部署与网关形态不变） | 已收口，停在合并确认点（分支 `occam-g-mcp-team-access` 尖端 `dff5b365` + 收口记档一笔，未合入 main；全量门 2349 / 101 / 0、验收 ALL PASS；G1 63 项 / G2 18 项 / 零漂移 4 项零未过、G3 正负例各 3 / 3；整分支终审判「可以合并」；执行细节与审查轨迹见 spec §八） |
| `2026-12-15-occam-dp-local-optional.md` | 批 D′：`lingtai install` 缺省直连（五家客户端缺省写直连 serve `/mcp` 的远程条目、凭证按各家语法写 `LINGTAI_TOKEN` 环境变量引用不写值、Gemini 裸 `httpUrl` + OAuth 提示；`--gateway` 旗保 stdio 网关条目逐字节同现状；`lingtai local` 命令与 uninstall 不动，文档把网关形态降为可选） | 已收口，停在合并确认点（分支 `occam-dp-local-optional` 尖端 `23037c46` + 收口记档一笔，未合入 main；全量门 2361 / 101 / 0、验收 ALL PASS、D′-B1 探针 4/4 + 负例 401/401/200；执行细节与审查轨迹见 spec §八） |
| `2026-12-15-occam-h-promote-generate-pull-l0.md` | 批 H：promote 缺省翻 false（能力与事件/指针面全保留）、generate 收缩到 agents-md / claude-md 两 target（删 cursor-rules 与 finetune-data）、`lingtai pull` 与 L0 会话摘要面退役即删（`[gen]` 段三键、`gen_cache` 停用不删、`shared_cache_dir` 键删）、MCP `memory_add` 的 type 改可选缺省 episodic（schema 与读面不动） | 已收口，停在合并确认点（分支 `occam-h-promote-generate-pull-l0` 尖端 `b3f07fa0` + 收口记档一笔，未合入 main；全量门 2319 / 98 / 0、验收 ALL PASS、H-G1 四例全绿 + 变异抽样杀；执行细节、审查轨迹与五点升级提醒见 spec §八） |
| `2026-12-16-bench-k-compact-wake.md` | 批 K：压缩边界联动 dream（PreCompact 登记会话采集 `session flush --enqueue --compact`、capture 加法键 `compact`、serve 落 `wk:dream` 标记、dream 循环加可唤醒 tick 骨架；零新配置键） | 已收口，停在合并确认点（分支 `bench-k-compact-wake`，代码尖端 `4f08a3d4`，未合并；行为门读数见 docs/testing.md §2.13（与 main 对齐时由 §2.12 顺延），执行轨迹与改判见 spec §八） |
| `2026-12-16-bench-l-pinned-tier.md` | 批 L：置顶记忆档（`pinned` 一等字段、只认人的显式动作、dream 不自动归档、对置顶行的提案不自动应用、会话启动全文注入带预算；CLI `memory pin / unpin / pinned`；WebUI 开关拆批 N） | 已收口，停在合并确认点（分支 `bench-l-pinned-tier`，代码尖端 `56bd5827`，未合并；分支已与 main `c95d826d` 对齐、同时带着批 K；行为门读数见 docs/testing.md §2.14 / 中文 §2.13；执行轨迹与门见 spec §十） |
| `2026-12-13-session-end-hook-design.md` | 会话结束 hook 整文件上送的根治：现行脚本的实测、方案取舍、业界对标、八处裁定点与开工前须实测的行为门 | 方案 C 已落地并合入本地 main（0f9027db；没跑真模型，落地记档在审计账本 §十二） |

## 约定

- 文件名前缀是落档日期，其后是批次标识（`lingtai-m<编号>-…` 对应里程碑编号，其余以批次名直接命名）。
- 批次收口时把 `.superpowers/sdd/<plan>/progress.md` 的终态裁决段滚动进对应账本（`.superpowers/` 不入库），并把存续事实滚进 docs/ 板块。
- 已收口的存量（85 份 spec / 设计文档与 8 份实施 plan）已于 2026-12-12 归档到 `docs/archive/`。
