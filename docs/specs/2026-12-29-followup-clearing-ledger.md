# 清账台账：各批规格 §七 后续账里「可排」的条目一次清完（仓库主人 2026-12-29 指示）

> **口径**。仓库主人 2026-12-29 看过各批规格 §七 后续账的普查之后说：「把仪式中的步骤精简掉，先清理可排的这 81 条，做完跑一次全量即可。」
> - **范围**：普查共 411 条——已做 114、等裁定 43、顺延 35、不排 61、可排 84、非条目 74；这一轮只清「可排」，下表按组排开。「等裁定」「顺延」不在这一轮；可排条目与某条等裁定强耦合、不裁就做不下去的，按仓库主人 12-17 的常设指示（疑问按业界主流产品方案）自己裁、做掉，并在这一行写明裁了什么；涉及安全或破坏性操作的不自己做，记「需仓库主人裁定」后跳过。
> - **重复条目**：同一欠账在几份规格各记一次的，按欠账做，这里并排记、一起回标。
> - **做法**：按面归组，次序 ①–⑤（产品行为）→ ⑥ ⑦ → ⑧；每组三步——一份不超过一页的清单（做哪几条、每条怎么验）→ 实现并提交 → 本表记行。修 bug 的条目先写一条会红的断言、看它红、再修到绿；不配变异批（新断言落在 `docs/testing.md` §3.7 触发行上的，只对那几条做）；动 LLM prompt / 解析语义 / 检索可见性 / 接线的条目照旧行为门。
> - **提交前的检查**：`cargo fmt --all -- --check`、`cargo clippy`（受影响的 crate，`--all-targets`，`-D warnings`）、受影响 crate 的 `cargo test -p <crate> --all-targets`；动了 `static/` 的组只跑涉及的 ui-verify 场景（`scripts/ui-verify/run.cjs` 的 `--scene` / `--only`）；动了事务 / 并发 / 鉴权 / 检索可见性的组，提交前派一个审查者只看该组的差异、只列问题，当场处理完再提交。
> - **不再逐批做**：长篇规格、独立的任务审查与修复回合、变异批与预登记 / 判决器 / 订正件、逐批的浏览器级全套、逐批的收口成文。在飞的批 N 四十二级按同一口径收（不写它规格的 §六）。
> - **红线**：直接在 main 上提交、不推送；不碰别人未提交的改动；凭据不入库；依赖方向、文件行数上限、双后端等价这些设计原则不动。提交说明写短——哪几条、改了什么、怎么验的。
> - **收尾只做一次**：`docs/` 板块受影响的说法随动、`docs/milestones.md` 加一行、`docs/testing.md` §3.7 加一句指向这里；然后 `scripts/test-all.sh` 一次加浏览器级全套一次，红了修到绿再跑；最后写收尾报告（各组做了几条、没做的几条及原因、全量读数、需要仓库主人裁定或只有仓库主人能做的事）。

**读法**：每条一行。「#」是普查编号（普查件不入库，留档不回改；「内容」一列取自普查件的一句话）；「来源」是规格文件（`docs/specs/` 下）与 §七 的条目号；做完的在来源规格的那一条之后挂回标「〔2026-12-29 清账回标〕」。状态三种：已做 / 没做（写原因）/ 待做。

## 分组与进度

| 组 | 面 | 条数 | 已做 | 没做 | 待做 | 提交 |
|---|---|---|---|---|---|---|
| N42 | 批 N 四十二级已关（规格 2026-12-29-llm-client-timeout-and-backfill-counters） | 5 | 5 | 0 | 0 | `524b2202`（规格 `d095fdd9`） |
| 核实 | 清账前核实已由别的批次做掉 | 1 | 1 | 0 | 0 | — |
| ① | hook 投递与采集面 | 6 | 6 | 0 | 0 | `b35d2430` |
| ② | 向量回填 | 5 | 5 | 0 | 0 | ②a `9998b656`（#161 #162 #164）；②b `d1d4cf7f`（#180 #160） |
| ③ | 回滚 / 提案 / 审核面后端 | 12 | 0 | 1 | 11 | — |
| ④ | 审核页 / 详情页 / 列表页前端 | 21 | 1 | 0 | 20 | — |
| ⑤ | 鉴权 / 网关 / serve | 4 | 1 | 1 | 2 | — |
| ⑥ | 超限文件拆分与文档过时说法 | 8 | 8 | 0 | 0 | `a883862d` |
| ⑦ | 测试与验收脚本自身 | 19 | 4 | 6 | 9 | — |
| ⑧ | 需要真模型评测或实机 | 3 | 0 | 0 | 3 | — |
| 合计 | — | 84 | 31 | 8 | 45 | — |

组一行里的「提交」只是该组的头一笔；逐条的提交号在下面各行。

## 台账

| # | 来源 | 内容 | 组 | 改了什么 | 怎么验的 | 状态 |
|---|---|---|---|---|---|---|
| 6 | 2026-12-11-webui-management-console §四-1 | 置信度判定提示词未经真模型验证（多采样矩阵） | ⑧ | — | — | 待做 |
| 31 | 2026-12-12-code-audit-fixes §十二-饿死 | 放弃过的记录没有「下次可试时刻」会饿死 | ① | 放弃过的记录带 `retry_after` 冷却轮转（60 秒起按被证实的放弃次数翻倍、封顶 30 分钟），投递循环不认领冷却中的记录；三条放回路径统一经 `put_back_given_up` | 先红后绿（`a_record_that_gave_up_is_not_starved_by_two_poison_records_ahead_of_it` 修前 `(0,0,3)` 对 `(1,0,2)`）；fmt、clippy（cli / server / ingest）、`lingtai-cli` 540 / 0、`lingtai-server` 797 / 0、`lingtai-ingest` 69 / 0（PG 臂真跑）；变异两条红（去掉到点过滤、放回不写 `retry_after`），一条（排序键去掉 `retry_after`）在现行断言下不可观察、如实留档 | 已做 |
| 32 | 2026-12-12-code-audit-fixes §十二-图片 | 三采集面图片描述分叉；图片端点挂住无熔断 | ① | 图片描述超时的记录推迟（已描述的留在缓存；至多三次，之后带占位上送）并在本回熔断——之后带图的记录只给 2 秒短时限 | 先红后绿（图片用例五条修前红、修后 flush 模块 91 / 0）；fmt、clippy（cli / server / ingest）、`lingtai-cli` 540 / 0、`lingtai-server` 797 / 0、`lingtai-ingest` 69 / 0（PG 臂真跑） | 已做 |
| 33 | 2026-12-12-code-audit-fixes §十二-观测 | 投递可观测性与入口（/dev/null、--drain rc0、积压年龄、认领租约） | ① | 后台投递进程的 stderr 落 `spool/drain.txt`（0600、超 256 KiB 先截断、打不开退回接空）；每回结束一行读数（有失败 / 残留 / 推迟告警级）；`--drain` 有失败或残留退出码 1；`--status` 与 doctor 显示最旧一条已等多久。认领租约那一点经对码不另做——排他锁本身就是租额，残留认领由下一回开头的 `sweep_claims` 回收 | fmt、clippy（cli / server / ingest）、`lingtai-cli` 540 / 0、`lingtai-server` 797 / 0、`lingtai-ingest` 69 / 0（PG 臂真跑）；单测钉日志文件的权限 / 追加 / 截断 / 退回、退出码、时长写法 | 已做 |
| 34 | 2026-12-12-code-audit-fixes §十二-端口 | eval free_port 先占后释竞态致全量门偶发假红 | ① | 换号重试早已有（2026-12-14），这一轮把骨架提成 `retry_on_port_taken`（各次日志尾进最终报错；没走到拉起的失败不按被占重试）并补用例 | `eval/tests/serve_spawn.rs` 新增四条（被占换号、非被占不重试、重试用尽、拉起前失败不重试）；fmt、clippy（cli / server / ingest）、`lingtai-cli` 540 / 0、`lingtai-server` 797 / 0、`lingtai-ingest` 69 / 0（PG 臂真跑） | 已做 |
| 61 | 2026-12-19-authz-before-side-effects §七-4 | memory_add 的 sources 参数描述（prompt 面） | ⑤ | — | — | 待做 |
| 65 | 2026-12-19-authz-before-side-effects §七-8 | 直连提案路径角色门窄窗（gated_target 复判只盖 owner） | ⑤ | 没做。原文：直连提案路径的角色门只判在工具层那次静默读到的 scope 上，`gated_target` 响读后的复判只覆盖 owner 门——行从调用者有角色的 scope 迁到无角色的 scope 的窄窗（只经 rollback 还原 scope 触达）里，直连形态仍会落提案（REST `row_for_write` 会拒）；要补须把守卫带进后端契约（`propose_*_as` 加参数） | — | 没做（需仓库主人裁定：属于收紧鉴权——要把 scope 角色门带进 store 契约（`propose_memory_edit` / `propose_memory_deprecation` 加参），按清账口径安全类不由批会话自裁；窗口只经 rollback 还原 scope 触达） |
| 69 | 2026-12-20-recency-creation-anchor §七-4 | 缺省 recency 权重未在真实时间结构上量过 | ⑧ | — | — | 待做 |
| 77 | 2026-12-20-direct-search-quiet-backfill §六-4 | serve 优雅退出等一拍在途回写任务 | ⑤ | — | — | 待做 |
| 83 | 2026-12-20-review-approve-pinned-precondition §七-1c | 预弹框 GET 无 busy 态 / 无超时 | ④ | — | — | 待做 |
| 89 | 2026-12-20-review-approve-pinned-precondition §七-7 | 批量确认产品面：点名被排除行、分报改写/下线 | 核实 | 没改——批 N 十二级已做（确认正文点名被排除的置顶行上的提案，随批提案分报「改写 / 下线」） | 对码核实：`crates/lingtai-server/static/js/i18n.js` 的 `rev.batch.proposal.edit` / `rev.batch.proposal.deprecate` / `rev.batch.pinned.names` 三组文案，与批 N 十二级规格的主题行 | 已做（批 N 十二级；清账时核实并回标） |
| 91 | 2026-12-20-review-approve-pinned-precondition §七-9 | flex-wrap 无断言；invalid/error 两值无用例 | ⑦ | 清账前核实：后一半早已做掉——批 N 十二级 `0df62b82`（`batch_failure` 的 code 映射单元用例 `batch_failure_code_by_variant`）、批 N 十三级 `3262d3ca`（批量面 `invalid` 的集成断言）；`.side-h` 的 `flex-wrap` 那一半不补断言 | 对码 `crates/lingtai-server/src/api/memories.rs` 的 `batch_failure_code_by_variant` 与 `tests/proposals.rs` 的 `"invalid"` 断言；`flex-wrap` 是纯视觉，断言只能钉 CSS 字面（与读源码等价），不补 | 已做（后一半早已做掉；`flex-wrap` 那一半不补，原因见左） |
| 92 | 2026-12-20-review-approve-pinned-precondition §七-10 | console 套件新建团队段时序依赖（waitClosed 后立读） | ⑦ | 清账前核实：已由批 N 十二级 `0df62b82` 做掉（`waitClosed()` 之后软等清单与信息条都出现新团队再读，断言名与条数不变） | 对码 `scripts/ui-verify/suite-console.cjs` 新建团队段的 `waitForFunction` 与 `git log` | 已做（核实回标） |
| 94 | 2026-12-21-review-batch-edges §七-1 | 提示条被模态 top layer 压暗（跨面） | ④ | — | — | 待做 |
| 95 | 2026-12-21-review-batch-edges §七-2 | i18n.js 2140 行、generate.rs 2317 行超限拆分 | ⑥ | `generate.rs`（2317 行）的内联测试模块外置到同目录 `generate_tests.rs`（`#[path]` 接法，照 `flush.rs` / `install.rs` 先例），生产面 800 行，纯搬移 | 搬移前后 `--list` 逐行相同（`static_ui` 剥模块前缀排序后 65 / 65、CLI 485 / 485）；批会话独立做行多重集比对——只有守卫随动、读取替换与 rustfmt 重排；`static_ui` 65 / 0、`lingtai-server` 797 / 0、`lingtai-cli` 540 / 0、fmt、clippy（workspace）；浏览器级页面套件 909 / 909（两形态） | 已做 |
| 97 | 2026-12-21-review-batch-edges §七-4 | 大选择集重取无应用层并发上限 | ④ | — | — | 待做 |
| 98 | 2026-12-21-review-batch-edges §七-5 | 超限提示 rev.batch.toomany 落成功样式 | ④ | — | — | 待做 |
| 102 | 2026-12-21-review-batch-edges §七-9 | 批量提交期间无进行态、可重复提交 | ④ | — | — | 待做 |
| 103 | 2026-12-21-review-batch-edges §七-10 | 批量前重取走响读路径（刷新 last_accessed_at） | ④ | — | — | 待做 |
| 104 | 2026-12-21-review-batch-edges §七-11a | 重取无超时（api.js 无 AbortController，跨面） | ④ | — | — | 待做 |
| 106 | 2026-12-21-review-batch-edges §七-12 | 核对指示的读屏播报大概率没落地 | ⑦ | — | — | 待做 |
| 107 | 2026-12-21-review-batch-edges §七-13 | 100 条上限要手动分批；无自动分块/进度 | ④ | — | — | 待做 |
| 109 | 2026-12-21-archive-restore-proposal-audit §七-2 | 显式 Archived → Active 恢复转移（一次收四条） | ③ | — | — | 待做 |
| 113 | 2026-12-21-archive-restore-proposal-audit §七-6 | 「已应用」事实源结构化（快照加结构化标记） | ③ | — | — | 待做 |
| 115 | 2026-12-21-archive-restore-proposal-audit §七-8 | 审计位按值筛选（/api/audit payload 过滤） | ③ | — | — | 待做 |
| 118 | 2026-12-21-archive-restore-proposal-audit §七-11 | 列表页的提案行终态标注（列表 DTO 回填或逐行取链） | ④ | — | — | 待做 |
| 119 | 2026-12-21-archive-restore-proposal-audit §七-12 | 角色呈现：非 admin 见「恢复/禁用/批准」点了 403 | ④ | — | — | 待做 |
| 120 | 2026-12-21-archive-restore-proposal-audit §七-13 | 预弹框 GET 无超时/busy（api.js AbortController） | ④ | — | — | 待做 |
| 121 | 2026-12-21-archive-restore-proposal-audit §七-14 | i18n.js 拆表（存量超 2000 行） | ⑥ | `static/js/i18n.js`（2140 行）按键首段前缀拆成七个 `i18n-<域>.js` 片段（各导出 `{ zh, en }`），入口 44 行按文件名序 `Object.assign` 合并；页面模块的导入路径与接口不变。守卫随动：键集守卫逐片段提取、钉片段内与跨片段无重复键；`contains` 类守卫统一读 `i18n_src()` | 搬移前后 `--list` 逐行相同（`static_ui` 剥模块前缀排序后 65 / 65、CLI 485 / 485）；批会话独立做行多重集比对——只有守卫随动、读取替换与 rustfmt 重排；`static_ui` 65 / 0、`lingtai-server` 797 / 0、`lingtai-cli` 540 / 0、fmt、clippy（workspace）；浏览器级页面套件 909 / 909（两形态）；条目行多重集与旧表相等（2106 行、1053 键每键 zh / en 各一）；跨片段重复键的守卫红→绿各一次 | 已做 |
| 129 | 2026-12-22-capture-kind-namespace §七-1 | kind 卫生：采集面无空白/长度/字符集校验 | ① | 采集面的 kind 与订阅条目共用形态校验 `event_kind_problem`（非空、至多 128 字符、不含空白 / 控制字符）；采集面不合的 400 零写入 | 先红后绿（`" hook.call"` 采集 204 → 400）；集成 `capture_rejects_malformed_kinds`；fmt、clippy（cli / server / ingest）、`lingtai-cli` 540 / 0、`lingtai-server` 797 / 0、`lingtai-ingest` 69 / 0（PG 臂真跑） | 已做 |
| 130 | 2026-12-22-capture-kind-namespace §七-2 | 落库点 → 目录没有机械绑定（守卫缺口） | ① | ingest 三个事件常量下沉到 `lingtai-ingest`，落库点与目录同引一处；加两枚守卫——事件常量与生产段里的 kind 字面量必须在目录里（CLI 文案键按文案表顶层键机械放行） | 守卫现行树绿（13 / 0）、验牙两条（临时加常量与字面量各红一次）；对码 CLI 侧没有 `ingest.*` 的落库点；fmt、clippy（cli / server / ingest）、`lingtai-cli` 540 / 0、`lingtai-server` 797 / 0、`lingtai-ingest` 69 / 0（PG 臂真跑） | 已做 |
| 145 | 2026-12-22-rollback-reembed §七-i | 嵌入调用超时不可配（缺省 60s） | N42 | `lingtai-llm`：`ChatCfg` / `EmbedCfg` / `RerankerCfg` 各加可选键 `timeout_secs`（缺省 60，`0` 不合法——判在 `resolve_timeout_secs` 一点），`ChatClient` 记住现行超时、`with_no_proxy` 沿用；serve 启动校验 `validate_llm_timeouts`；设置面 PUT 对这个键三态（键不在 = 沿用、`null` = 清除、数字 = 覆盖、`0` → 400）；配置参考、API、架构、部署两语与示例配置随动；连带订正架构文档里回滚重嵌「最长等 60 秒」与判别端「候选 × 60 秒」两处说法 | 新断言：`lingtai-llm` 11 条、`lingtai-server` 5 条（T1 的修前红是真断言失败：集成 `4 passed; 1 failed`）；提交前检查全绿：fmt、clippy（workspace）与受影响 crate 的 `--all-targets` 测试——llm 36 / search 55 / memory 197 / dream 282 / mcp 192 / server 789 / cli 526，失败 0（PG 臂真跑；读数件在控制目录 `cargo-n42-*.out`、`tier-n42-*.out`） | 已做 |
| 146 | 2026-12-22-webhook-wildcard-dot §七-1 | 订阅式形态校验：不合形态条目拒还是归一 | ⑤ | 裁「拒、不归一」：订阅条目含 `*` 只接受「前缀.*」（前缀非空、不含 `*`、不以点结尾），其余 400；存量订阅不迁、不重写 | 先红后绿（`["hook call"]` 201 → 400；十组坏通配逐条）；POST 与 PATCH 两面；fmt、clippy（cli / server / ingest）、`lingtai-cli` 540 / 0、`lingtai-server` 797 / 0、`lingtai-ingest` 69 / 0（PG 臂真跑） | 已做 |
| 152 | 2026-12-23-proposal-apply-reembed-order §七-b | 嵌入调用超时不可配 | N42 | 同 #145（同一欠账在两份规格各记一次） | 同 #145 | 已做 |
| 157 | 2026-12-23-vector-content-hash §七-2 | 可观测性：掉队行数与跳过次数无读数 | N42 | `BackfillReport` 加 `stale` / `skipped` 两键，贯通两个回填 REST 端点、调度器日志（判断抽成 `backfill_round_is_loggable`）与 CLI 解码；`/metrics` 计数与 CLI 摘要行那一半没做，记在批 N 四十二级规格 §七-1 | 矩阵用例（`crates/lingtai-memory/tests/rollback_reembed.rs`，sqlite + PG）与 `serve` 两条用例加断言、调度器纯函数单测；修前红两处是真断言失败（`serve` 两条、会话段的 `[sqlite]` 臂）；变异 MA 5 / MB 7 / MC 9 逐条符合预登记；提交前检查全绿：fmt、clippy（workspace）与受影响 crate 的 `--all-targets` 测试——llm 36 / search 55 / memory 197 / dream 282 / mcp 192 / server 789 / cli 526，失败 0（PG 臂真跑；读数件在控制目录 `cargo-n42-*.out`、`tier-n42-*.out`） | 已做 |
| 160 | 2026-12-23-vector-content-hash §七-5 | 哈希不记嵌入模型（换模型不能自愈） | ② | 向量内容哈希带嵌入模型指纹（地址 + 模型，`EmbedClient::fingerprint()`；算式 `content_hash_for` = sha256(指纹 + 换行 + 标题 + 空行 + 正文)；维度不进指纹——库内维度开库时定死，配置文件没配 `dims` 与设置页保存后强制成库维度不该被当成换模型）。不加列、不抬 schema：掉队 = 存的哈希既不等于带现行指纹的新形、又不等于存量的旧形——带指纹的行换了模型即掉队、由调度器从下一轮起重算；存量行（旧算式）内容没变不因指纹掉队（升级后跑一次 `lingtai embed --force` 进入指纹跟踪；会话段向量没有哈希、不在其中）。两个刹车（换模型触发全库重算时必须有）：不挑内容的系统性失败（新模型维度与库内不符——类型化错误 `VectorDimMismatch`；HTTP 401 / 403 / 404 / 429）回填本轮只试一行、打一条 warn 就返回；其余失败整轮连续 5 次（内容被拒的不计、一次成功清零）也停；两条早退都置报告的 `aborted`（REST 响应与 CLI DTO 同步），不记账。设置页换模型提示文案两语随动 | store 矩阵（两臂）：指纹 A 写的行用 A 扫不掉队、用 B 扫掉队；存量行（哈希列直改成旧算式）在 A / B 下都不因指纹掉队、内容变了照样掉队——含 NULL 标题与特殊字符的八组刁钻输入（Rust 与 PG 的 SQL 镜像逐字节一致）；哈希列为空的行不算掉队。引擎矩阵：换模型一回 `stale 2 / embedded 2`、存量行不动、第三回零条目；系统性失败一回端点恰 1 次（三个循环各盖一条）、`errors 1 / backoff 0 / aborted true`、日志恰一条 warn（修前红 `cargo-g2b-5b-prered.out` 0 / 1，端点实得 2 次）；连续 5 次失败刹车——端点恰 5 次、毒行不计入、中途成功清零、会话段同款（修前红 `cargo-g2b-fix1-b-prered.out` 14 / 2，端点实得 7 次）。定值锁（`content_hash_for` 四个期望值、超长指纹的 sha256 后缀）由 python hashlib 独立算出，批会话两次复核全部一致。变异九条全红（写路径不带指纹、扫描不认旧形——SQLite 与 PG 各一处、PG 存量候选的标题空值处理改坏、刹车阈值恒假、删缺行循环的短路、删会话段循环的短路、另两条见 #180）。crate 全量 llm 39 / store 368 / search 60 / memory 212 / graph 11 / dream 282 / mcp 192 / server 799 / cli 545，失败 0（PG 臂真跑）；fmt、clippy；设置页浏览器级场景 45 / 45；审查者看过差异。审查后改掉的一处设计错：指纹原带维度，配置文件没配 `dims` 与设置页保存之后会各记一种指纹、同一个模型也全库重算——去掉维度分量。自裁已认可：`VectorDimMismatch` 的文案统一成一句（原两后端措辞不同，行 id 由日志的结构化字段带）；「库里查不出来的混排状态」没有另做可观测面（候选甲，需抬 schema，裁定不做） | 已做 |
| 161 | 2026-12-23-vector-content-hash §七-6 | 毒行无退避、无「删了别再试」 | ② | 向量回填的毒行按轮退避（进程内账，不落库、不改 schema）。只有「内容被端点拒」——恰 HTTP 400 / 413 / 422 三类——才记账，按 `2^fails − 1` 跳轮（封顶 63），成功即清账、轮末剪掉没再见到的行；端点类失败（宕机 / 超时 / 5xx / 限流 / 鉴权 / 维度守卫）不记账，恢复后下一轮即全部重试；换嵌入模型（`set_embedder`）与手动回填（REST 非 force，`SearchEngine::reset_backoff`）都先清账；同一行被拒不超过 3 次照旧 warn、之后降到 debug；`BackfillReport` 加 `backoff`（REST 响应与调度器日志字段都带上，只有 backoff 的轮不打日志）；强制重嵌（`lingtai embed --force`）是用户的显式动作，不退避。配套：`lingtai-llm` 把嵌入端点非 2xx 的错误类型化（`HttpStatusError`，文案逐字不变） | 矩阵（sqlite + PG 两臂）：修前红 `cargo-g2a-prered.out` 2 / 4（第二回 `(backoff, errors)` 实得 `(0, 2)`，断言失败）；审查后的修复回合新写「端点宕机三回后恢复——下一回立即全部重试」，在收窄前的代码上红 `cargo-g2a-fix1-prered2.out`（实得 `backoff 3`）、修后绿 `cargo-g2a-fix1-post.out` 8 / 0；「换模型清账」同批红绿；`backoff_rounds` 与 `is_content_rejection` 的定值单测（批会话把内容被拒收窄成恰好三类之后 search 58 / 0 重跑）；crate 全量 llm 37 / store 363 / search 58 / memory 203 / server 799 / cli 545，失败 0（PG 臂真跑）；fmt、clippy；变异两条（缺行循环不查账、判定恒真）都红 | 已做 |
| 162 | 2026-12-23-vector-content-hash §七-7 | 回填并发不认领行（三处同跑各嵌一次） | ② | 回填的进程内单飞：`SearchEngine.backfill_guard`，`backfill_embeddings` / `reembed_step` 开头 `try_lock`，拿不到即答 `busy`（计数全 0；强制重嵌的游标原样回传）；REST 非 force 且 busy → 409 `embed backfill already running`，force 且 busy → 200 带 `busy: true` 与原样 cursor（不 busy 时响应不多键）；CLI `lingtai embed`（带不带 `--force`）撞上都按同一节奏等待——busy / 409 的那一步不计步数、每 2 秒重试、一段连续至多 150 次（约 5 分钟）后报错（`--force` 的报错带续跑点；文案键 `embed.force_waiting` / `embed.force_busy`，键集 88 → 90）；调度器不改 | 矩阵两条（第一条扣在桩上时第二条立即 busy、放行后那一行只嵌一份；扣住的强制重嵌在飞时回填也答 busy）；REST `embed_backfill_is_single_flight_over_rest`（409 正文只有 error 一键、force 的 busy + 原样 cursor、放行后不 busy 的 force 响应没有 `busy` 键）与 `embed_backfill_rest_round_clears_the_backoff_account`（修前红 `cargo-g2a-fix1-rest-prered.out` 0 / 1、修后 `cargo-g2a-fix1-rest-post.out` 4 / 0）；CLI 等待 / 放弃 / 非 409 不等三条（`cargo-g2a-fix1-cli-embed.out` 10 / 0）；修前红 `cargo-g2a-prered.out`（busy 实得 false）；一条既有用例随新行为改了预期——`rollback_reembed.rs` 的 `a_late_reembed_does_not_overwrite_the_newer_contents_vector`（回填与强制重嵌不再可能同时在飞，拆成两段各与内联形态并发，原断言没丢）；并发断言变异三条（回填不取锁、强制重嵌不取锁、REST 不答 409）都红 | 已做 |
| 164 | 2026-12-23-vector-content-hash §七-9 | memory_ids_after 每页从头扫索引（--force 游标） | ② | 两后端六处游标枚举的谓词从 `(?) IS NULL OR id > ?` 改成恒 `id > ?1`、无游标绑空串（id 是服务端生成的 ULID 不会为空）；SQL 提成同模块的 `pub(crate) const`（实现与守卫共用一份）；新守卫 `crates/lingtai-store/src/sqlite/tests/cursor_plans.rs` 对三条 SQL 各跑 `EXPLAIN QUERY PLAN`——B-tree 行须 `SEARCH … USING [COVERING] INDEX`、vec0 虚表行须约束驱动（索引号非 0） | 守卫对旧 SQL 红 `cargo-g2a-164-prered4.out` 0 / 3（计划行 `SCAN … USING INDEX`）、对新 SQL 绿 `cargo-g2a-164-post2.out` 3 / 0；PG 臂真跑（store 363 / 0）。这条不是 bug 修复，没有先红后绿的行为断言；PG 侧没有既有的 EXPLAIN 用例，没加守卫 | 已做 |
| 165 | 2026-12-23-vector-content-hash §七-10 | 缺行段条件写跳过无专属用例 | N42 | 补矩阵用例 `a_missing_row_rewritten_during_backfill_is_skipped_not_counted`、`a_segment_gone_while_embedding_is_skipped_not_counted`，另两条「embedder 中途被摘不算」（记忆行与会话段各一） | 修前红是 `[sqlite]` 臂的真断言失败（计成 (1, 0, 1)）；修复回合之后 `rollback_reembed` 16 / 0 / 0（PG 臂真跑）；MC 变异盖住；提交前检查全绿：fmt、clippy（workspace）与受影响 crate 的 `--all-targets` 测试——llm 36 / search 55 / memory 197 / dream 282 / mcp 192 / server 789 / cli 526，失败 0（PG 臂真跑；读数件在控制目录 `cargo-n42-*.out`、`tier-n42-*.out`） | 已做 |
| 172 | 2026-12-23-vector-content-hash §七-17 | fresh_db 残库不跨进程清 | ⑦ | — | — | 待做 |
| 173 | 2026-12-23-vector-content-hash §七-18 | 架构文档「段向量没有回填通道」是旧说法 | N42 | `docs/architecture.md` 与 `docs/architecture.zh-CN.md` 的已知边界改口：`backfill_embeddings` 也补缺向量的会话段（只扫过得过写入时守卫的行） | 文档订正脚本：11 个文件、17 处替换 + 7 处插入，锚点逐处核对，落盘后回读 | 已做 |
| 174 | 2026-12-23-vector-content-hash §七-19 | 交错/掉队用例 PG 臂无单独变异 | ⑦ | 不做，回标关账 | — | 没做（口径已变：整条是「补只动 PG 侧调用路径的变异」，仓库主人 2026-12-29 起不配变异批） |
| 175 | 2026-12-23-vector-content-hash §七-20 | new_ulid 同毫秒随机序：存量测试偶发红面 | ⑦ | 记档（无代码改动）：有界普查零发现——按 id 排序的读入口（`memories_without_vector` / `memory_ids_after` / `transcripts_without_vector` / `list_memories_by_source` 与两个 `*_by_ids`）的断言都已先排序再比（`want.sort()` 一类），没有按创建先后写下标的；普查有界，「同一事务批量改 `modified_at` 造成并列」那一类没扫到 | `git grep` 读入口的 `ORDER BY … id ASC` 与 `crates/lingtai-store/src/dual_tests/` 里的 `.sort()` 写法（分析者普查 + 批会话抽核） | 已做（记档：普查零发现，没有可修的点） |
| 179 | 2026-12-23-rollback-audit-in-transaction §七-3 | 事件写序锁域三处欠账（purge 锁/行锁上限/跨进程） | ③ | — | — | 待做 |
| 180 | 2026-12-23-rollback-audit-in-transaction §七-4 | rollback_memory 带回旧行 → 省 title/body 未变的嵌入 | ② | 回滚契约 `rollback_memory` 的返回值从回滚之后的那一行扩成 `RolledBack { memory, previous, has_vector }`——`previous` 是事务内读到、快照进版本链的那一份旧行（不多读一次），`has_vector` 是事务内一条主键查询；事务的步骤一步没动。服务层在「这一行有向量行、且 title / body 与前像逐字相同」时跳过重嵌（纯状态回退——归档行的恢复就是这种），没有向量行的回退照旧重嵌（补上向量，不依赖调度器）；索引同步不变；REST / MCP 的回滚响应不变 | 矩阵（sqlite + PG 两臂）：有向量的纯状态回退嵌入桩零调用、向量行不动（修前红 `cargo-g2b-180-prered.out` 0 / 1，断言「零调用」实得一次）；没有向量行的回退嵌入恰一次、向量行补上（审查后补的断言，修前红 `cargo-g2b-fix1-c-prered.out` 0 / 1）；store 层 `previous` 与调用前那一行逐字段相同、等于同一事务写进版本链的快照，`has_vector` 有 / 无两例如实；PG 行锁交错用例加强——前像是行锁之下读到的那一行。两条既有用例随新行为改了预期（纯状态回退「也重嵌恰一次」→ 零调用，其中一条改名）；内容回滚照旧重嵌的断言没动；变异两条（服务层去掉「内容没变就跳过」、服务层不看 `has_vector`）都红。crate 全量 store 368 / memory 212 / server 799 / cli 545，失败 0（PG 臂真跑）；fmt、clippy；审查者看过差异 | 已做 |
| 181 | 2026-12-23-rollback-audit-in-transaction §七-5 | 审计姿态两记档点（旁路统一 / 失败可辨） | ③ | 没做。两个记档点是方向性候选、未立项：① 服务层其余旁路审计仍是「写失败仅告警」，与回滚的「同事务、写不进去则失败」并存（发件箱式统一要逐个写面评估代价）；② 审计写失败对管理员是通用 500 `internal error`，受「协议层英文是稳定契约」的既有裁定约束、日后可加 additive code | — | 没做（记档点、未立项：① 逐写面把审计事件收进事务是跨七个写面的事务改动，不在清账的颗粒度里；② 撞 2026-12-11「协议层英文不动」的裁定） |
| 185 | 2026-12-23-rollback-precondition §七-2 | 保留 reason 结构化标记（回滚 EXISTS 读者跟） | ③ | — | — | 待做 |
| 186 | 2026-12-23-rollback-precondition §七-3 | 显式 Archived → Active 转移带同款键 | ③ | — | — | 待做 |
| 191 | 2026-12-23-rollback-precondition §七-8 | 批准面对提案行自身内容的版本前置条件 | ③ | — | — | 待做 |
| 193 | 2026-12-23-rollback-precondition §七-10 | 浏览器套件第三条流程（假过期重读） | ⑦ | 清账前核实：已由批 N 二十三级 `245666f7` 做掉（场景 `pins-archive-review` 的「令牌旧、行新——答 409、页面提示并重读本行」与「假过期重读之后行仍是归档态」两条断言） | 对码 `scripts/ui-verify/suite-pages.cjs` 的两条断言名与 `git log` | 已做（核实回标） |
| 196 | 2026-12-23-apply-applied-guard §七-2 | 复活行占互斥位：409 / 详情页指路（MCP 无解） | ③ | — | — | 待做 |
| 197 | 2026-12-23-apply-applied-guard §七-3 | 保留 reason 结构化标记（store 侧纵深） | ③ | — | — | 待做 |
| 199 | 2026-12-23-apply-applied-guard §七-5 | 存量检测 SQL 并进 lingtai doctor | ③ | — | — | 待做 |
| 200 | 2026-12-23-apply-applied-guard §七-6 | 已应用事实源不随导出走（import 未核） | ③ | — | — | 待做 |
| 212 | 2026-12-24-detail-first-load §七-9 | 记忆页真实 403 流程（造 personal:<他人> 行） | ④ | — | — | 待做 |
| 219 | 2026-12-24-detail-pages-first-load §七-5 | 页面套件五条失败流程与 openApp 改用 drain(page) | ⑦ | — | — | 待做 |
| 220 | 2026-12-24-detail-pages-first-load §七-6 | 文档事实漂移：generate.rs 行数史 / 套件脚本迟早拆 | ⑥ | `docs/architecture.md` 两语：`generate.rs` 行数史那条挂账收口（实测 800 行生产面 + 外置测试），「套件迟早拆」记为触发条件 | 纯文档；随 `a883862d` 提交 | 已做 |
| 227 | 2026-12-24-shared-load-reload §七-4 | 五条失败流程与 openApp 改 drain(page) | ⑦ | — | — | 待做 |
| 228 | 2026-12-24-shared-load-reload §七-5 | 写请求在途时动作按钮不禁用（busy()） | ④ | — | — | 待做 |
| 229 | 2026-12-24-shared-load-reload §七-6 | 文档事实漂移（generate.rs / 套件体量） | ⑥ | 同 #220（同一欠账的重复条目） | 同 #220 | 已做 |
| 230 | 2026-12-24-shared-load-reload §七-7 | 骨架转圈定位在动画里被改写（transform 冲突） | ④ | — | — | 待做 |
| 235 | 2026-12-24-shared-load-reload §七-12 | 转圈位置与光标（长页滚出首屏 / 无 progress） | ④ | 清账前核实：已由批 N 二十六级 `f49aae8c` 做掉（`.lt-refetch::before` 由 absolute 改 fixed——长页面滚到页尾时转圈仍在视口里；忙碌光标挂内容区 `.lt-content:has(> .lt-refetch) { cursor: progress; }`） | 对码 `crates/lingtai-server/static/css/app.css` 的两条规则与该提交的说明（浏览器级 I4「转圈与光标」两条） | 已做（核实回标） |
| 236 | 2026-12-24-shared-load-reload §七-13 | 两份套件同形夹具收进 harness（makeHarness） | ⑥ | 清账前核实：已由批 N 二十六级 `8ef4fe4e` 做掉（`until` / `holdNext` / `unauthGets` / `failNext` / `through401` / `snapScript` / `waitBanner` 收进 `run.cjs` 的 `makeHarness`，两份套件从 harness 解构；`SNAP` 全仓 0 处） | 对码 `scripts/ui-verify/run.cjs` 的 `makeHarness`、两份套件开头的解构、`grep -rn SNAP scripts/ui-verify` 0 处 | 已做（核实回标） |
| 238 | 2026-12-25-list-pages-load §七-2 | 写请求在途时动作按钮不禁用 | ④ | — | — | 待做 |
| 239 | 2026-12-25-list-pages-load §七-3 | 加载态延迟：先量重取耗时分布再定 | ⑦ | 没做；主流缺省（AntD Spin `delay` 缺省 0）是不加延迟，现行骨架与重取遮罩立即出现不变 | — | 没做（需仓库主人裁定：原文要「本地与远程部署各一」的重取耗时分布，远程读数只有仓库主人能取；要加就是一个 150 毫秒的常量） |
| 241 | 2026-12-25-list-pages-load §七-5 | Firefox / Safari 实机（inert / 伪元素 / pageshow） | ⑧ | — | — | 待做 |
| 243 | 2026-12-25-list-pages-load §七-7 | teams.js 接助手、登记回到本页重验、403 分工 | ④ | — | — | 待做 |
| 244 | 2026-12-25-list-pages-load §七-8 | 文档事实漂移（generate.rs / 套件体量 / i18n 超限） | ⑥ | 同 #220，另加 `i18n.js` 超限那条挂账的收口记档 | 同 #220 | 已做 |
| 245 | 2026-12-25-list-pages-load §七-9 | 骨架转圈定位在动画里被改写 | ⑦ | — | — | 待做 |
| 246 | 2026-12-25-list-pages-load §七-10 | 五条失败流程与 openApp 改 drain(page) | ⑦ | — | — | 待做 |
| 252 | 2026-12-25-list-pages-load §七-16 | tests/static_ui.rs 拆分（3214+ 行超限） | ⑥ | `tests/static_ui.rs`（4593 行）拆成同一测试目标下的九个子模块 `tests/static_ui/*.rs`（入口 28 行；助手进 `support.rs`），纯搬移 | 搬移前后 `--list` 逐行相同（`static_ui` 剥模块前缀排序后 65 / 65、CLI 485 / 485）；批会话独立做行多重集比对——只有守卫随动、读取替换与 rustfmt 重排；`static_ui` 65 / 0、`lingtai-server` 797 / 0、`lingtai-cli` 540 / 0、fmt、clippy（workspace）；浏览器级页面套件 909 / 909（两形态）；机械扫描的 85 条命中全是原样搬移的测试行里的对齐双空格（搬移前就在 HEAD 里） | 已做 |
| 253 | 2026-12-25-list-pages-load §七-17 | 转圈与短页面主体脱节 / 窄视口压侧栏 | ④ | — | — | 待做 |
| 256 | 2026-12-25-list-pages-load §七-20 | /app/webhooks 403 文案把范围名写成 users | ④ | — | — | 待做 |
| 262 | 2026-12-25-restore-revalidate-background §七-2 | 数据变了时未提交的输入仍丢 | ④ | — | — | 待做 |
| 265 | 2026-12-25-restore-revalidate-background §七-5 | 控制台套件三组段序（FM2/M3/M8 只有中止读数） | ⑦ | 不做，回标关账 | — | 没做（口径已变：只有变异读数才受影响） |
| 268 | 2026-12-25-restore-revalidate-background §七-8 | 被更新的加载顶掉之后读不中止 | ⑦ | — | — | 待做 |
| 272 | 2026-12-25-restore-revalidate-background §七-12 | 验证脚本体量（suite-pages 4818 行等） | ⑥ | 裁「本轮不拆」：验证脚本（`scripts/ui-verify/suite-*.cjs`）不拆，`docs/testing.md` §4.3 记触发条件（单个套件超 2000 行，或两人以上并行改同一份套件）；`tests/static_ui.rs` 的落点说法随动 | 纯文档；随 `a883862d` 提交 | 已做（裁不拆、记触发条件） |
| 273 | 2026-12-25-restore-revalidate-background §七-13 | 连锁变异中止点：C2 硬点击 / J2 填写改软等 | ⑦ | 不做，回标关账 | — | 没做（口径已变：整条是变异批下的中止读数） |
| 280 | 2026-12-26-revalidate-on-visible §七-5 | 恢复那一张票上的草稿保护（数据变了输入丢） | ④ | — | — | 待做 |
| 281 | 2026-12-26-revalidate-on-visible §七-6 | 下拉框草稿在套件里造不出来 | ⑦ | — | — | 待做 |
| 294 | 2026-12-26-refetch-on-return §七-7 | 页面套件相邻断言共用夹具状态（连带红） | ⑦ | 不做，回标关账 | — | 没做（口径已变：连带红只在变异之下出现，绿路径与按场景隔离审计不受影响） |
| 297 | 2026-12-26-drain-settle-on-leave §七-2 | 过度清账类的变异没配（守卫钉着整行） | ⑦ | 不做，回标关账 | — | 没做（口径已变：整条是变异批条目） |
| 302 | 2026-12-26-drain-settle-on-leave §七-7 | 浏览器级全套逐套件墙钟（harness 段前后打行） | ⑦ | — | — | 待做 |

## 提交记录

| 组 | 提交 | 备注 |
|---|---|---|
| N42 | `524b2202`（规格 `d095fdd9`） | 规格 `d095fdd9` → T0 + T1 + T2 + T3 一笔；按 12-29 清账口径收（不做独立审查与修复回合，变异批在飞的 MC 九条跑完即止，不跑这一批的全量门与浏览器级全套） |
| 核实 | — | 批 N 十二级（`38e31a70`）早已做掉；清账时对码核实，本笔只回标 |
| ① | `b35d2430` | 六条一笔；#146（⑤ 组的条目，与 #129 共用校验器）并入同一笔；不派审查者（不动事务 / 并发 / 鉴权 / 检索可见性），批会话看差异 |
| ② | ②a `9998b656`（#161 #162 #164）；②b `d1d4cf7f`（#180 #160） | 向量回填分两笔：②a 退避 / 单飞 / 游标（审查者指出退避不区分失败种类，修复回合按失败种类记账）；②b 回滚带回旧行 + 哈希带嵌入模型指纹（批会话在派单前补了系统性失败短路的刹车；审查者指出指纹带维度会在设置页保存后翻转，修复回合去掉维度、加连续失败刹车、没有向量行的回退不跳过重嵌） |
| ⑥ | `a883862d` | 七条一笔（三处纯搬移 + 四条文档）；提前到 ② 之前做——后面每批都要改这三个文件；不派审查者 |
