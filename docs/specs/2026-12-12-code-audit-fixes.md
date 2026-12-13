# docs 审计后的代码侧问题复核与速修（2026-12-12）

**性质**：2026-12-12 的 docs 同步审计（分支 `docs-sync-audit`）在收尾时报了约 30 条代码侧待办。用户令「认真看一下这些代码问题是否真的值得改，或者说真的是问题」——逐条回码复核、分三类裁定；看完裁定后用户令「继续」「合并」。**分支** `fix-audit-batch1`（自 `main`@`9ec247e`，2026-12-12 合入 main `d5021dd`）。本账本记裁定、实测依据与欠账；本批合入 main 之前这些结论只在对话里。

## 一、复核裁定

口径：每条先读码核实，再分三类——坐实且值得改（标批次）/ 真限制但暂不改 / 撤回。行号会漂，证据以符号名为准。

### 坐实、值得改

| # | 问题 | 证据 | 处置 |
|---|---|---|---|
| 1 | session-end hook 上送超 2MB 的会话恒 413、outbox 永久重放 | `api/memories.rs` 的 `capture` 用 `Json` 提取器，axum 0.8 缺省 2MB；全仓无 `DefaultBodyLimit`。审计时未发现，复核时实测坐实 | **第一批已修**（上限 64 MiB，见 §四） |
| 2 | hook 行未脱敏，且与 ingest 段对同一会话重复入库 | `hooks/session-end.sh` 以 `--rawfile` 上送整文件；`lingtai-mcp` 的 `capture_event` 原样落库；`Redactor` 只在 ingest 路径调用；ingest 段 id 是 `<key>-wNNN`（`lingtai-ingest` 的 `extract.rs`），hook 是裸会话 id | 第二批。根治 = hook 改走适配器路径（切段），连带解决 #1 的残留 |
| 3 | `[dream.decay_type_days.<type>]` 不拒未知键 | `lingtai-dream` 的 `TypeDecayDays` 缺 `deny_unknown_fields`；守卫测试 `unknown_keys_are_rejected_in_every_section` 的段清单也漏了这段。违反 2026-12-11「全部配置结构体拒未知键」的裁定 | **第一批已修** |
| 4 | LDAP 单配（无 `auth_token`）时 `/api/auth/login` 仍可建号发 token | `run.rs` 的 `effective_auth_identities` 对 OAuth 单配启动报错，对 LDAP 走 `Ok(None)`；验证器照样装配；`login_core` 会 JIT 建号。测试 `effective_auth_identities_validates_ldap_section_at_startup` 把现状钉成「现状兼容」（写于登录管道接线之前） | 第二批。改成与 OAuth 同款启动报错，测试随之改 |
| 5 | `/api/dream/runs` 看不到 feedback pass | 十一个 pass 里只有 `lingtai-dream` 的 `feedback.rs` 直写 `lt.store.append_event`，绕过了门面的 `run_id` 注入；聚合丢弃无 `run_id` 的行，与 api.md 写明的口径不符 | **第一批已修** |
| 6 | `[mcp] skills_supply = false` 只撤广告不拦请求 | `lingtai-mcp` 的 `list_resources` / `read_resource` 不读该开关，直接请求照常供给 | 第二批 |
| 7 | `DELETE /api/entities/{id}/aliases/{alias}` 不校验别名归属 | `api/entities.rs` 的 `entity_alias_delete` 只查 `{id}` 在 scope 内存在，随后按 `(alias, scope)` 删 | 第二批 |
| 8 | docs 键域 `-p` 守卫过宽 | `lingtai-search` 的 `TranscriptIndexer::indexable` 用 `contains("-p")`，PG 侧 `NOT LIKE '%-p%'`；本意只排 PDF 多块的 `-pNNN`，路径里带「横线加 p」的 md 文档被误排 | 第二批（两后端同改，修后需重建索引） |
| 9 | 换嵌入模型后没有强制重嵌 | `lingtai-search` 的 `backfill_embeddings` 只补缺向量行；设置页热保存没有任何提示，旧向量静默混排 | 第三批（发布前）：`lingtai embed --force` + 界面提示 |
| 10 | 官方镜像缺 `pg_dump` | `Dockerfile` 运行层只有 CA 证书；compose 样例的 PG 形态拿不到快照，每轮一条 error | 第三批（发布前） |
| 11 | 反代后匿名限流共用一个窗 | `rate_limit.rs` 的 `peer_ip` 只取连接地址，全仓不读 `X-Forwarded-For`；TLS 反代部署下一个客户端即可把所有人的登录 / OAuth 打到 429 | 第三批：受信代理开关 |
| 12 | 小修一批 | 见下表 | 多数归第二批；两条已随第一批修 |

小修明细：

| 问题 | 证据 | 处置 |
|---|---|---|
| `devlog-bootstrap.sh` 收敛超时分支崩溃 | 脚本开 `set -u`，提示语引用未定义的 `$DATASET`（应为 `$JSONL_DIR`） | **第一批已修** |
| session-start hook 取索引失败时留空标题 | 先打两行标题再调 CLI | **第一批已修** |
| 个人数据导出漏 `expires_at` / `trigger_at` / `fired_at` | `api/users.rs` 的 `memory_jsonl`，注释却写「全字段」 | 第二批 |
| `/api/export` 带 transcripts 不受 scope 过滤，界面无提示 | `api/export.rs` 的 `unprocessed_transcripts(None, ..)`。超管本就能读，不是越权；问题是导出文件可能被转手 | 第二批：至少加界面提示 |
| 清空显示名存 `""` 而非 null | `api/me.rs` 的 `me_profile_patch` 直传；前端有回退，界面无感 | 第二批 |
| 事件 payload 解码失败两后端不对称 | `sqlite/events.rs` 置 null，`pg/events.rs` 整查报错。几乎不可达，但违反双后端等价铁则 | 第二批 |
| 守卫锁注释写成「实例级」 | `pg/mod.rs`、`dual_tests/pg_connect.rs`。PG17 实测 advisory lock 按库隔离 | 第二批（注释） |
| `lingtai config set auth_token` 明文回显 | `cli/commands/config.rs` | 第二批 |
| scope 含逗号不拒 | `lingtai-types` 的 `NewMemory::validate` 只查前缀，`scope=` 过滤永远选不中 | 第二批 |
| `engine.rs` 生产段 2121 行 | 全仓唯一超 2000 行硬上限的文件 | 第二批（拆分） |
| 无鉴权时启动日志仍打 rate limit enabled | `run.rs` 的日志只看配置键，`lib.rs` 的 `None` 分支不挂层 | 第二批 |
| 过期注释与 CLI help 文案 | 审计清单 | 第二批 |

### 真限制、暂不改（设计取舍）

- 备份没有关闭开关，未知 strategy 只 warn（`backup.rs`、`run.rs` 的 `prepare`）。要加的话是 `interval_secs = 0` 表示关。
- AGE / Neo4j 每次启动全量重建，api 角色也做（`storage.rs`）。文档已把它当 purge 后的补偿口，只在图很大时才有成本。
- OAuth issuer 固定 `http`。HTTPS 公网部署下严格的远程 MCP 客户端会拒，要补才值得做成配置键。
- JWT 缺省 60 分钟内不回查账号态。无状态换来的，TTL 短。

### 撤回

- 「保存 chat 设置后 dream 调度器不重生」是审计时的误判：循环恒启动，每个 tick 读热槽（`dream_sched.rs`、`llm_settings.rs`），保存后下一拍生效。
- 「embed-backfill 对所有 writer 开放」是既定裁定（`admin.rs` 的 embed=writer），幂等且文档已记。

### 未复核（按低优先处理）

`/login` 表单无 CSRF token、`?token=` 可在任意 GET 换登录态、refresh 轮换非原子。

## 二、第一批速修的内容

| 改动 | 落点 | 行为测试 |
|---|---|---|
| `/api/capture` 请求体上限 64 MiB，仅本路由放宽 | `api/mod.rs` 的 `CAPTURE_MAX_BODY_BYTES` 与路由层 | `capture_accepts_transcript_larger_than_default_body_limit`（超 2MB 入库；其余 JSON 端点超限仍 413） |
| `TypeDecayDays` 加 `deny_unknown_fields` | `lingtai-dream` 的 `decay.rs` | 守卫测试段清单补 `[dream.decay_type_days.episodic]` |
| feedback pass 两处事件改走门面 | `lingtai-dream` 的 `feedback.rs` | `feedback_pass_events_carry_run_id_within_round`（轮内带 `run_id`，轮外不带） |
| `devlog-bootstrap.sh` `$DATASET` → `$JSONL_DIR` | `scripts/` | 脚本，无自动化测试 |
| session-start hook 先取索引再出标题 | `integrations/claude-code/hooks/session-start.sh` | `session_start_hook_index_header_follows_view_result`（三态：取到 / 取失败 / 取到为空） |

session-start hook 的取舍：索引为空时仍出标题与工具指引两行——零记忆部署靠它引导 agent 用 `memory_add`；只有「取失败」不再留空标题。已装 hook 的用户须重跑 `lingtai install claude-code` 才拿到新脚本。

可见面变化：`dream.feedback` 报告事件从此带 `run_id`，会出现在 `/api/dream/runs` 的 run 明细里（前端经 kind 目录取标题，无需改动）。

## 三、验证证据

- 定向测试全绿后做变异核验：撤回四处修复、保留测试，四个新测试全红（失败原因逐条对上），恢复后全绿。
- 三个受影响 crate 整套（裸 `cargo test`，PG / LDAP 真库用例未跑）：lingtai-dream 322、lingtai-server 663、lingtai-cli 374，共 1359 过 0 失败；clippy（`--all-targets -D warnings`）与 fmt 干净。
- 全量门：见 §六。

运行时读数（发布版二进制，临时实例，SQLite）：

| 场景 | 读数 |
|---|---|
| 修前 | 1.9MB → 204；2.1MB / 5MB → 413 `length limit exceeded` |
| 本机分布 | 1765 份 Claude Code 会话文件，175 份（9.9%）超 2MB，占字节量 47.3% |
| 修后边界 | 63.9 MiB → 204（3.5s）；64.1 MiB → 413 |
| 最大的一份真实会话 | 原始 68.6MB，经 jq 转义后请求体 72.4MB（一小时内从 60MB 长上来，仍在增长） |

## 四、裁定：capture 上限定 64 MiB

起初想开到 128 MiB，量了内存后改了主意。hook 行是把整份 JSONL 当**一条**底账行、**一个** tantivy 文档处理的（jieba 分词带词位置 + 原文入索引），内存峰值随正文放大：

| 内容形态 | 请求体 → 进程内存峰值 | 耗时 |
|---|---|---|
| 中英混排 | 10MiB → 168MB；20MiB → 215MB；41MiB → 311MB；61MiB → 408MB | 61MiB：0.29s |
| 英文为主（最坏） | 69MiB → 2392MB（约为请求体的 33 倍） | 3.0s |

64 MiB 对应最坏约 2.2GB 峰值，本机回环下约 3.5s，落在 hook 的 5 秒超时以内。128 MiB 最坏约 4GB，在内存 ≤4GB 的机器上会被一份大会话打成 OOM，且 outbox 会反复重放——故不取。

这不是泄漏：连续 30 次 1MiB 采集后常驻 773MB，再 30 次 0.1MiB 采集仍是 775MB；`vmmap` 显示是分配器留着的已释放大块（MALLOC_LARGE empty）。峰值是瞬时的，但确实要占。

## 五、已知欠账

#1 的残留与 #2 同根，都是「hook 整文件上送」，第二批一并设计：

- 超过 64 MiB 的会话仍归档不了（本机那一份 72.4MB 的就是）。
- hook 的 `curl -m 5` 没动：慢链路或慢机器上大文件传不完，落 outbox 后每次会话结束重放、每次失败；服务端处理超过 5 秒的请求会被客户端提前放弃（服务端仍会落库，但 outbox 文件删不掉）。
- 整文件单文档索引的内存放大（§四）本身。
- 超限的 413 属永久失败，却和「serve 宕机」一样进 outbox，最多积 50 份。

根治方向：hook 改走适配器路径（切段 ≤24k 字符、过 Redactor），四条一并消失，届时 64 MiB 这个上限也不再要紧。改之前须重新核对 hook 的 outbox 语义与投递时限。

## 六、全量门

合入 main 前在分支上跑 `scripts/test-all.sh`：**ALL PASS**，99 目标 2197 过 0 失败（上一批基线 2194 + 本批新增 3），四段用时 workspace 736s / examples 18s / clippy 21s / fmt 0s，总计 775s。

与验收容器 `lingtai-ui-verify`（同一 PG 实例上的 `lingtai_ui` 库）并行跑，未出现假红。跳过项均为环境性的：Neo4j 未注入（缺省不进矩阵）、宿主未装 pg_dump（快照恢复断言）、真 rerank 端点未配；PG 与 LDAP 真库用例实际执行。

## 七、第二批范围与开工前裁定（2026-12-12）

范围 = §一「坐实、值得改」里标「第二批」的全部条目，**不含**「会话结束 hook 整文件上送」的根治（§五——须先出设计，另批）。实施计划：`docs/superpowers/plans/2026-12-12-code-audit-batch2.md`。

开工前把计划里的事实断言逐条回码核了一遍（防返工规约第一条）。核实修正了三处认知：`skills/*` 其实已被 rmcp 的 capability 门拦下，要补的只有 `resources/*`；限流只该改日志、不该改挂载；`index.rs` 段索引守卫的说明注释是准确的，不动。其余照原判落，逐条落法：

| # | 条目 | 复核结论 | 落法 |
|---|---|---|---|
| 1 | LDAP 单配 | 现状确为静默：`effective_auth_identities` 的 `bootstrap.is_none()` 分支只对 OAuth 报错，LDAP 段放行后跑无鉴权形态 | 与 OAuth 同一条规则——启动报错，指名 `[auth.ldap]` 与 `[server] auth_token` |
| 2 | 限流启动日志 | anon 窗（`anon_limit_mw`）只在鉴权开启分支挂载；per-token 窗（`rate_limit_mw`）对无凭证请求直通。鉴权关闭时「anon enabled」恒假，「per-token enabled」名不副实 | 只改日志（纯函数分流），不动挂载行为 |
| 3 | `skills_supply` 拦截 | **探针实证**：false 时 `resources/list`、`resources/read` 在无状态（2026-07-28）与会话（旧代际）两条路径上都 200 出数据。`skills/*` 是被 rmcp 的 capability 门拦下的（-32601），`resources/*` 不在那道门的范围 | 四个 handler 自读开关，统一答 `method_not_found` |
| 4 | 别名拆链归属 | `entity_alias_delete` 只校验实体在 scope 内在场，就按 `(scope, alias)` 删 | 先解析别名归属，不等于路径 id 答 404，零删除零事件 |
| 5 | 个人导出 jsonl | `memory_jsonl` 缺 `expires_at` / `trigger_at` / `fired_at` 三键，rustdoc 却写「全字段」 | 补三键 |
| 6 | 导出面提示 | 导出页勾选框与文件头都没有「底账不受 scope 过滤」的提示 | 页内提示 + 文件头标注 + i18n 键 |
| 7 | 档案清空 | 两后端 `COALESCE` 把 `""` 原样落库；没有任何测试钉住这个行为 | `CASE WHEN` 空串落 NULL；存量 `""` 行读回仍是空串，下次保存即归位，不做迁移 |
| 8 | 事件 payload 解码失败 | SQLite fail-open 折成 `Null`；PG 列是 JSONB，不可能存坏值 | SQLite 同 PG 口径上抛。记档风险：脏行只在库被外部改写时出现，出现后读到它的消费面都会卡住（影响面四条与取舍见 §八）——有意的响亮失败 |
| 9 | `-p` 守卫 | `contains("-p")` / `NOT LIKE '%-p%'` 会误伤键名里「横线 + p」的普通会话（如 `my-plugin-w001`） | 只排除 `-p` + 恰三位数字 + 结尾或 `-`；PG 改正则。BM25 段索引启动时全量重建，重启后此前被误排除的段自动回到 BM25 召回；它们的段向量当初没写入、也没有回填通道，向量召回仍是空的（欠账，见 §八） |
| 10 | scope 含逗号 | 校验只查前缀与 unit 非空；仓内没有任何测试或写入方产出带逗号的 scope | `NewMemory::validate` 拒逗号并给专名文案；不动 MCP 工具描述（wire 冻结）。实施中独立审查发现回归：存量带逗号的行因此永远改不了——补了豁免，scope 原样带过的更新照常放行 |
| 11 | `config set auth_token` | 回显原值，等于把凭据明文打回终端 | `auth_token` 走 `mask_secret`（与 `config show`、login 确认行同源） |
| 12 | `engine.rs` 体量 | 生产代码 2121 行，逼近 2000 行上限 | 沿既有 `engine/engine_stages.rs` 先例，机械平移六个 `stage_*` 方法 |
| 13 | 注释与 CLI help | `local`、`memory` 组、`config set` 的 help 滞后；三处 scope help 写「缺省 personal:default」而实际不传 = 不过滤；七处「advisory lock 实例级」与 PG17 实测（按 database 隔离）不符；`engine.rs` 两处状态可见集注释停在 R-B15-1 之前 | 逐处改文案，不动代码 |

## 八、第二批收口记档（2026-12-12）

十三条全部落在分支 `fix-audit-batch2`（基线 `14f196c`）。独立审查之后又补了一轮修正，一并记在这里。

**合入记档（2026-12-13）**：用户裁定「合并，不推送」。按二 → 三 → 四的顺序合入本地 main：本批合并提交 `0d3f9942`（`--no-ff`；主干头 `09dc6fe4`，基线 `14f196c`）。合并时五处文档冲突的取舍记在合并提交说明里；自动合并面核过两处：`cli.yml` 键数 73 与键数守卫一致（主干这边多了交接单的一枚键），`lingtai-mcp` 的 `lib.rs` 合并后 1989 行、未超上限（第三批拆分）。合并结果上的全量门：ALL PASS（100 目标，2240 过 0 失败，785 秒：workspace 735 / examples 1 / clippy 48 / fmt 1）。**未推送 origin。**

### 落地差异（相对 §七 与实施计划）

- **导出提示的中文文案**：界面中文不得含拉丁字母（`static_ui.rs` 的 `dict_does_not_mix_languages` 守卫），「owner」写成「所有人 / 全部所有者」；页面套件补了中英两条断言。
- **`skills_supply = false` 的答法**：四个方法都答 `method_not_found`（-32601）。2026-07-28 无状态路径上它映射成 HTTP 404，旧会话路径是带内错误——测试两条路径分别断言。
- **限流启动日志**：serve 缺省日志级别是 warn，INFO 级的「rate limit enabled」在缺省启动下本就看不见；新出现的是鉴权关闭时那一行 warn（缺省级别可见）。行为证据里的 INFO 行用 `--log-level info` 取。
- **事件解码失败**：§七 只点了 `list_events_since`，实施中发现 `list_events_filtered`（审计浏览面）同样 fail-open，一并改成上抛；`sqlite/events.rs` 里五处 payload 解码点现在全部 fail-closed。
- **`engine.rs` 拆分**：实搬 485 行（计划估 507）。搬后 `engine.rs` 1821 行、`engine/engine_stages.rs` 554 行（七个 stage 方法按阶段顺序同在一个 impl 块）。
- **scope 逗号规则对存量行**：独立审查指出，照 §七 的写法存量带逗号的行会永远改不了——任何更新都过不了新校验。补了豁免（`validate_on_update`）：scope 与行现值相同（原样带过）时不查逗号，要改成带逗号的新值仍然拒。提案路径（`lt:edit` / `lt:deprecate` 的目标）同口径。
- **管理面的 scope 写入补拒逗号**：团队 / 项目实体的代码、团队成员根名、档位行本就有白名单（不含逗号）；`PUT /api/acl/{scope}` 的 scope 与 `PUT /api/project-team/{project}` 的项目码、团队名原先不查。三处补拒，规则在全部写入方上一致。

### 取舍：事件脏行 fail-closed 之后卡住的是谁

脏行只可能来自服务端之外改库（写入方一律经 serde_json 序列化）。出现后，窗口读到它的消费面都会停：

| 消费面 | 表现 |
|---|---|
| `GET /api/events`、`GET /api/audit` | 500，服务端日志带脏行 id |
| webhook 投递 | 轮次在受影响的订阅处中止；本轮排在后面的订阅不投递，下轮同样 |
| MCP `subscriptions/listen` | 每秒 warn 一次，游标停在该行之前 |
| dream 反馈 pass（开启时） | 每轮失败，游标不进 |

保留 fail-closed：底账读面静默少行比报错更糟（投递「成功」却漏了事件、审计页少行且无人知道），报错指名行 id，修一行即全部恢复。没做的两件列入遗留：webhook 轮次按订阅隔离、订阅流读退避。

### 更正：`-p` 守卫补不回向量

§七 写「重启后此前被误排除的段自动入索引」，只对 BM25 成立——tantivy 段索引每次启动按底账重建，pg_search 在 SQL 里过滤。段向量只在采集时写入（`index_transcript`），`backfill_embeddings` 只覆盖记忆。被旧规则误排除的会话（如 `my-plugin-w001`）重启后回到 BM25 召回，向量召回仍是空的，列入遗留。

### 读数

- **全量门**（`scripts/test-all.sh`，头 `82f4f0f`）：**ALL PASS**，99 目标 2212 过 0 失败，四段用时 workspace 558s / examples 4s / clippy 0s / fmt 1s，总计 563s。只重编 `lingtai-server` 与 `lingtai-cli` 两个 crate——与上一轮（`0eb4d6e`，2211 过）之间只改了这两处，缓存无陈旧。跳过项均为环境性的：Neo4j 未注入（缺省不进矩阵）、宿主未装 pg_dump（快照恢复断言）、真 rerank 端点未配；PG 与 LDAP 真库用例实际执行。收口提交只改文档，代码头不变。
- **浏览器级验证**（`scripts/ui-verify.sh`，`--form both --suite all`，最终代码头的调试二进制）：**623/623**（两种交付形态 × 页面 / OAuth 授权流 / 管理控制台三套件，另含发布形态替身的沙箱自检），含导出提示的中英两条断言。
- **变异核验**：审查后补的三处测试里，导出文件头与回显脱敏是修复先于测试落地（测试一写就是绿的），限流接线测试的红只是「函数不存在」的编译错——三处都另做变异核验：把修复临时改坏，对应测试转红，再原样恢复。

### 独立审查处置

审查覆盖了十三条主体提交及其后的修正（至 `40fb531`），没有发现代码正确性缺陷；提出 15 条意见，逐条回码核实后处置：

| # | 意见 | 处置 |
|---|---|---|
| 1 | api.md「错误面」还写 `resources/read` 照常应答，与同节上文相反 | 属实，已改（两语） |
| 2 | 事件脏行 fail-closed 会卡住四个消费面 | 属实；保留 fail-closed，影响面见上节与 architecture.md 两语 |
| 3 | 「-p 重启后自动入索引」只对 BM25 成立 | 属实；更正见上节 |
| 4 | system.rs 的 auth_mode 注释还写「ldap-only 信任态 off」 | 属实，已改 |
| 5 | engine_stages.rs 模块头只写阶段 7、两个 impl 块先 7 后 1–6 | 属实，已改；行多重集核对方法体未变 |
| 6 | testing.md 的 mcp_stateless 用例数 18 → 19 | 属实，已改（两语） |
| 7 | 存量带逗号的行永远改不了 | 属实，是本批引入的回归；已修（`validate_on_update` 豁免） |
| 8 | 三处测试没锁住行为：限流日志的接线、`config set auth_token` 的命令级回显、导出文件头「未含」 | 已补：装配与日志抽成 `build_rate_limiter` + 捕获日志的接线测试；CLI 端到端两语断言；导出断言。三处均变异核验 |
| 9 | `validate` 的 rustdoc 没提逗号规则 | 已随 #7 补 |
| 10 | 别名拆链「解析归属」与「删除」之间有并发窗口 | 不做：要改 store 契约签名（两后端加五处桥接），窗口只在两个管理员并发改挂同一别名时出现。列入遗留 |
| 11 | users_auth 双后端测试的新用例挂在孤儿标题下 | 属实（基线上标题下已无用例），已改 |
| 12 | `KnnFilter::visible()` 的说明写 active\|pending | 属实（实际只 active），已改 |
| 13 | ledger.rs「docs -p 键域」措辞不准 | 已改为 PDF 分块键 |
| 14 | `skills_supply = false` 的配置说明只说撤广告 | 已补：配置示例、configuration.md 两语、两处 rustdoc |
| 15 | 不带 scope 过滤时导出文件头也写「不受 scope 过滤」 | 不改：底账确实不受过滤，说的是事实 |
| 附 | ACL 与项目归属的写入校验不查逗号（核实 api.md 一句话时发现） | 已补拒逗号，见落地差异 |

### 行为证据

- 限流启动日志（真 serve 进程）：无鉴权 + 两个限流键 → 缺省级别只见一行 `WARN rate limit keys set but auth is off…`，`--log-level info` 下也没有任何 `rate limit enabled` 行；有鉴权 → 两行 `INFO rate limit enabled (per-token … per_min=30)` / `(anon per-IP … per_min=60)`，无 warn。
- `config set auth_token`（真命令）：中文 `已设置 client.auth_token = ****1234`、英文 `Set client.auth_token = ****1234`；配置文件里是全值；非敏感键（`server_url`）照常回显原值。
- `skills_supply = false`：`resources/list`、`resources/read` 修复前在两条协议路径上都 200 出数据，修复后答 -32601。

### 遗留

- `crates/lingtai-mcp/src/lib.rs` 1945 行，离 2000 行上限很近——下次往里加东西要先拆。
- 段向量回填通道（见上）。
- 事件脏行之后的自愈：webhook 轮次按订阅隔离、订阅流读退避。
- 别名拆链的并发窗口（#10）。
- 会话结束 hook 整文件上送的根治（§五，须先出设计）。
- §一「真限制、暂不改」里的镜像与反代（第三批）。

## 九、第三批与安全复核记档（2026-12-12 ～ 12-13）

**范围**：§八「遗留」的五条、§一里标「第三批」的三条（#9 #10 #11）、§一「未复核」的三条安全项，以及「会话结束 hook 整文件上送」的设计稿。**分支** `fix-audit-batch3`（自 `fix-audit-batch2` 的 `9818405` 叠起，同一个工作树）。用户令「没做的能继续做不？」之后开工；hook 根治按 §五 / §七 的裁定**只出设计不动实现**。截至本节落笔，代码头 `464490fb`，**未合入 main、未推送**。

### 逐条落地

| # | 条目 | 落法 | 证据 |
|---|---|---|---|
| 1 | 别名拆链的并发窗口（§八 #10） | store 契约 `unlink_entity_alias(alias, scope, canonical_id)`：两后端都是单条带归属条件的 DELETE，别名不链到该实体时零删除、返回 false；接口层去掉「先解析再删」。第二批记「不做」的理由是要改契约签名——这次还是改了，窗口虽然窄，但改法是机械的 | 双后端新增 `entity_alias_unlink_requires_matching_canonical`；去掉任一后端的归属条件即红 |
| 2 | webhook 轮次按订阅隔离 | 单个订阅读事件出错只记一条 error 并继续投递同轮其它订阅，出错订阅游标不动。此前 `?` 直接上抛，窗口里有一条坏行时排在后面的订阅本轮全不投递 | `tick_isolates_subscription_whose_event_read_fails`（外部改坏一条事件 payload）；恢复成整轮中止即红 |
| 3 | 反代后的匿名限流（§一 #11） | 新配置 `[server] trusted_proxies`：对端地址在名单内才读 `X-Forwarded-For`，自右向左取第一个非受信地址；头缺失、含坏条目、整链皆受信都回落对端地址。缺省空名单 = 不读转发头。写错的项启动即报错并指名原值。集群栈的 `nginx.conf` 补 `X-Forwarded-For`（守卫测试锁住） | 真 serve + 真 nginx 容器 + 多个客户端容器，六个阶段：缺省时两个客户端共用一个窗（第二个客户端首个请求就 429）；名单列全后各算各的窗，客户端自填的转发头不采信；名单漏列一跳时全体共用那一跳的窗；名单放宽到客户端所在整段时不伪造的回落成一个窗、伪造的每次换键永不限流；名单内的地址直连可以自选键（文档写明的代价）。原始输出 `/tmp/docaudit4/xff-evidence.txt` |
| 4 | 官方镜像缺 `pg_dump`（§一 #10） | 两份 Dockerfile 各加一级 `postgres:17-<同底>` 阶段，只拷 `pg_dump` / `pg_restore` 与配套 libpq。不直装 `postgresql-client`：会连带 perl，多约 85 MB；拷法实测只增 7–8 MB。守卫测试锁住取件与拷贝行；发布流水线对真构建产物跑一次 `pg_dump --version` | 两个镜像各自对一个 PG17 实例转储 → 恢复 → 读回 500 行；镜像内 serve 启动即写出第一份 `pg_dump -Fc` 快照（`pg_restore` 读同一份文件 105 条目录条目）。输出 `/tmp/docaudit4/pgdump-verify-final.txt` |
| 5 | 段向量回填 + `lingtai embed --force`（§一 #9、§八） | 回填只覆盖记忆的缺口补上：存储契约新增 `transcripts_without_vector`，采集时没有 embedder 的会话段不再永远没有向量。换模型后库里的旧向量缺行回填管不到：新增 `reembed_step`（先记忆后会话段、各按 id 升序、一步有界、游标续跑）与契约 `memory_ids_after`；REST `/api/admin/embed-backfill` 增 `force` / `cursor`；CLI `lingtai embed --force` 逐步驱动到游标为空 | 契约面双后端：`dual_tests/retrieval.rs` 的 `transcripts_without_vector_returns_indexable_live_rows_only` / `memory_ids_after_pages_in_id_order`（审查后补 `transcript_upsert_vec_live_writes_only_for_live_rows`）。编排面起初只在 SQLite 上测，独立审查后补了矩阵用例 `backfill_matrix.rs`（两臂同跑，见 §十 F5）；细节用例在 `hybrid.rs`，REST 一条、CLI 五条。变异核验 `mut_backfill_store.py` / `mut_reembed.py` / `mut_cli_force.py` |
| 6 | 设置页换模型的重嵌提示 | 嵌入槽在已有配置上换了接口地址或模型名并保存 → 表单上方出提示，附要在服务器上执行的 `lingtai embed --force`。首次配置、没换模型再保存不出；清除后回落到配置文件里的另一个模型 → 提示保留，回落到没有向量模型 → 收起（后半句是独立审查 F11 之后补的，原先无条件收起）。提示只在本页比对得出、不落库——刷新后不保留，「先清除、之后另配一个模型」也不出 | 管理控制台套件两条：实现前红（提示元素不存在，其后 21 项连带未执行，130/131），实现后 152/152；补「清除回落」那条时先红（152/153）后绿（153/153） |
| 7 | `lingtai-mcp` 的 `lib.rs` 拆分（§八） | skill 渲染 → `skill_render.rs`，订阅轮询循环 → `subscription.rs`，对外路径不变 | 1945 行 → 1645 行；lingtai-mcp 全部测试与订阅流存量用例读数不变 |
| 8 | 订阅流读失败退避（§八） | `subscriptions/listen` 读失败的那一跳不计，下一跳间隔逐跳翻倍到 60 秒封顶，读成功归位 1 秒；游标读与供给面读同口径；退避等待随时可被取消打断 | 真 HTTP 集成两条（上游恒 500 时 11 秒内只读 3–4 次，恢复后回到每秒一跳）；实现前读数 10 次 / 9 次。六个变异全被杀，其中「不封顶」只有纯状态机单测能抓——集成用例的观测窗太短，够不着 60 秒 |

### 安全三项复核（§一「未复核」）

逐条回码核实，**三条都坐实**；两条已修，一条留待裁定。

| 项 | 结论 | 处置 |
|---|---|---|
| `/login` 表单无 CSRF token | 属实。表单是零 JS 的普通 POST，浏览器会带上 `SameSite=Lax` 的 cookie，所以攻击者能用「让受害者在不知情时登进攻击者自己的账号」这一手（登录 CSRF）；REST 的 `/api/auth/login` 走不进这条路——它要求 JSON 内容类型且没有 CORS | **已修**：带 `Sec-Fetch-Site: cross-site` 的提交在解析表单前拒绝（303 落静态登录页的错误横幅，不种 cookie；提交 `464490fb` 的说明里写成 403，有误，见 §十）。不发这个头的浏览器与非浏览器客户端不受影响 |
| `?token=` 可在任意 GET 换登录态 | 属实，低危。这是只有 token 的部署里文档写明的浏览器登录方式；`SameSite=Lax` 已经挡住了跨站子资源种 cookie，剩下的是「诱导点一个带攻击者 token 的链接」与 token 进浏览器历史 | **待裁定**，见下 |
| refresh 轮换非原子 | 属实。「先读后删」两步之间有窗口，同一个 refresh token 并发使用时多个请求都能换到新 token（修复前实测 8 路并发 7 路得手） | **已修**：store 契约新增 `take_dream_state`（`DELETE … RETURNING` 单语句），轮换改成「取走即删」；记录同时改成按 token 的 SHA-256 存储，库导出与备份里不再有能直接用的长效凭证 |

变异核验（`/tmp/docaudit4/sec-mut.log`、`sec-mut3.log`）：原样全绿；登录表单不拒跨站提交 → `ldap_login` 红（302 对 303）；refresh 键回到明文 → 三条红；轮换改回「先读后删」 → 并发用例红（2 个赢家对 1 个）；sqlite 取走不删 → 双后端用例红；只改 PG 实现让取走不删 → 双后端用例同样红（证明 PG 那一臂真被守着）；sqlite 改成连接锁内「先读后删」两条语句 → 仍绿，属信息性——连接锁本身就串行，单语句是双保险。

核验过程中自己踩了一坑，记下来免得下次再写错：第一版「sqlite 先读后删」的变异调了会再次抢同一把连接锁的 `get_dream_state`，自己把自己锁死，测试挂了九分多钟才发现。变异脚本里凡是「调用同对象的另一个方法」，先看那个方法会不会抢同一把锁。

### `?token=` 的收紧选项（待裁定）

| 选项 | 做法 | 代价 |
|---|---|---|
| T0 不动 | 维持现状，文档里继续写「链接登录」 | 登录 CSRF 与 token 进历史两点留着 |
| T1 路径白名单 | 只在 `/login` 与 `/` 这几个路径上认 `?token=`，别处忽略 | 改动小；但现有「任意页面带 token 直接进」的链接会失效，属于行为变更 |
| T2 一次性登录码 | 链接里不再是长期 token，而是短时效、用一次即废的登录码（`?login_code=`），由 CLI `lingtai login` 之类签发 | 根治：链接泄露的窗口只有几十秒，token 不进历史。要新增签发面与存储，是一个小批次 |

建议：先把文档里的建议写清楚（token 设短有效期、走 HTTPS），T2 作为后续小批；T1 不做——它挡不住「诱导点链接」，只是缩小了面。

### 同批顺带的两处更正

- `docs/integrations*.md` §6.3 的标题与引语、`ingest_sched.rs` 的模块头都写「三面同键幂等收敛」，与事实相反：session-end hook 写的是裸会话 id 的单行，适配器路径写的是 `<id>-wNNN` 的段行，同一会话两行并存。已改为「同一 upsert 键形；hook 那一行是并存的另一行」。
- OAuth refresh 记录没有清理通道：过期记录永远留在 kv 里。量很小（每条几十字节），列为观察项，不在本批处理。

### 会话结束 hook：设计稿与实测

设计稿：[2026-12-13-session-end-hook-design.md](2026-12-13-session-end-hook-design.md)。**只出设计，未动实现**，等裁定。

出设计前把现行脚本实测了一遍（合成会话记录喂仓库里的真实脚本，假服务端，`HOME` 指临时目录），在账本原有的两条之外坐实了十二条问题。最要紧的三条：

- **超过约 1 MiB 的会话根本发不出去**。`curl -d "$payload"` 把整个载荷放在命令行参数里，macOS 的 `ARG_MAX` 是 1 MiB。实测 0.8 MB 能发、1.2 MB 起全部落 outbox。本机 1791 份会话记录里 595 份（33%）超过 1 MiB。
- **脚本自身就能超过 Claude Code 的预算**。SessionEnd hook 缺省只有 1.5 秒（官方文档明示；`settings.example.json` 与 `lingtai install` 写的接线都没配 `timeout`），60 MB 的会话光拼载荷加写 outbox 就要 1.51 秒，被取消时连 outbox 都没写——这次会话静默丢失。
- **有积压时本次会话排在旧请求后面**。脚本先重放积压再投递，每个请求上限 5 秒；实测一个 8 MB 积压加每请求 2.5 秒的服务端，脚本跑了 6.07 秒，本次会话排在第二个。

推荐方案 C：hook 只把「哪个文件、哪个会话」登记进本机待发队列（毫秒级，不读会话文件、不碰网络），随即唤起一个脱离 hook 生命周期的后台投递进程，走现有的适配器路径（解析 → 脱敏 → 切段 → 逐段带时间上送）。服务端零改动，`settings.json` 不用改。八处裁定点与四项开工前须实测的行为门见设计稿 §七、§八。

本机没有装这组 hook（`~/.lingtai/hooks/` 下无脚本、`settings.json` 无 SessionEnd 条目），所以没有生产数据可以对照，上面的读数都来自隔离实验。行为门实验要跑 `claude -p`、会调用户代理上的模型，没有擅自跑。

### 遗留与待裁定

- 会话结束 hook 根治：设计稿 R1–R8。
- `?token=` 收紧：上表 T0 / T2。
- OAuth refresh 重用检测（同一 token 被第二次使用时连带吊销它换出的那一族）——要有宽限窗的设计，另议。
- `/api/capture` 的 64 MiB 上限：等老脚本换代后收回。
- claude-code 适配器的 `project` 取值（设计稿 P10 / R3）：走调度器与命令行导入的会话落出 `personal:<owner>:-Users-…` 这样的项目子 scope。

## 十、第三批收口记档（2026-12-13）

**分支与头**：`fix-audit-batch3`，自第二批的 `9818405` 叠起（同一个工作树）。独立审查修复后的代码头 `90cf1fcd`，本节记档提交在其后。**已合入本地 main**（合并提交与读数见下方合入记档），**未推送**。

**合入记档（2026-12-13）**：叠在第二批之后合入本地 main，合并提交 `31790205`（`--no-ff`；父为第二批的收口记档提交与分支头 `397b84b3`）。合并结果上的全量门 ALL PASS（101 目标，2273 过 0 失败，755 秒：workspace 701 / examples 9 / clippy 44 / fmt 1）。**未推送 origin。**

### 独立审查处置

独立审查（只读，范围 `9818405..c3a3294a`）提了 11 条。逐条回码核实后处置如下。

| 编号 | 意见 | 核实 | 处置与证据 |
|---|---|---|---|
| F1 | **重要**：段向量按扫描时读到的旧记录回写，行已被重采删除（DELETE+INSERT 换 id）时会凭空造出占位行 | 属实，后果比意见写的更重：占位行的 `machine` / `session_id` 为 NULL，`unprocessed_transcripts` 整批解码失败，SQLite 形态重新开门面直接起不来 | store 契约新增 `transcript_upsert_vec_live`——只对在场且未清理的行写，缺席即 `Ok(false)` 且不落行（PG 是一条带 `WHERE EXISTS` 的语句）；采集联动与回填都改走它。双后端 `transcript_upsert_vec_live_writes_only_for_live_rows`；`stale_segment_record_never_creates_placeholder_row`。变异 N1（sqlite 判定失效）、N2（PG 去掉 `WHERE EXISTS`）、N3（引擎退回旧写法）全被杀；N7 是信息性——明知有占位行时重新开门面确实失败（`Invalid column type Null … name: machine`）。`29233070` |
| F2 | refresh 记录改按哈希存键后，升级前签发的记录失效 | 属实：两种键都是 64 位 hex 后缀，形状上分不出，只能两处都查 | 读记录与取走记录改成「先查哈希键、查不到再查旧版明文键」，焚毁两键同删。两条升级兼容用例；变异 O1–O3 被杀。`8190ee5c` |
| F3 | 文档里的 refresh 记录键仍写成明文 token | 属实 | api / architecture 两语更正 |
| F4 | 段回填一轮把全库缺行读进内存 | 属实 | `transcripts_without_vector` 带游标按页取。**单轮不设上限、缺行全补**是设计，注释更正。`segment_backfill_pages_past_failed_rows_without_looping`；N4 被杀（失败行计数 2 对 1）。`29233070` |
| F5 | 回填与重嵌的编排行为没有 PG 臂；账本写「dual_tests 新增回填与强制重嵌用例」不实 | 属实 | 新增矩阵用例 `backfill_matrix.rs`（两臂同一断言集）；§九 #5 已改写。N8：只改坏 PG 的段向量覆盖语义 → pg 臂红（一步 2 条段错误对 0），sqlite 臂不受影响。`90cf1fcd` |
| F6 | SQLite 取走 kv 行遇到 NULL 值按列类型报错，PG 答「不存在」 | 属实 | 改成同口径。`take_dream_state_treats_null_value_as_none`。`8190ee5c` |
| F7 | 网段解析不认 IPv4 映射地址，名单里写了永远匹配不上 | 属实 | 映射地址归一成 IPv4、前缀减 96；前缀小于 96 的映射网段启动报错。`cidr_parse_canonicalizes_ipv4_mapped_addresses`。`96e60b62` |
| F8 | `lingtai embed --force` 对旧版服务端误报成功；没有 `--cursor`，失败时不给游标 | 属实（红测试：对没有 `cursor` 键的应答答了 Ok） | `cursor` 键不在场即报错；新增 `--cursor`；某步失败时带续跑点；每步把下一游标打到 stderr。两条用例，变异 C1–C4 被杀；端到端读数见下。`32afc6e3` |
| F9 | 键形守卫「`-pNNN` 结尾」那一条没有用例 | 属实 | 夹具补一行、用例补游标走查；N5 / N6 被杀。`29233070` |
| F10 | 文档「见下文」指代落空；拒绝跨站提交的状态码写成 403 | 属实：`login_denied_page` 不看传入的状态码，恒 303；用例断言的也是 303 | 文档更正。**提交 `464490fb` 的说明里写了「403 回登录页」，是错的**——提交说明不改写，在此更正 |
| F11 | 设置页重嵌提示漏两种情形：清除覆盖后回落到另一个模型；配置 → 清除 → 另配一个模型 | 属实 | 前一种已修：保存与清除共用一个判据（浏览器级先红 152/153、后绿 153/153）。后一种与「刷新后不保留」记为已知局限，根治方向见下。`7283aa8a` |

`embed --force` 续跑的端到端读数（真命令行 → 真 serve → 假嵌入服务；脚本与原始输出在 `/tmp/docaudit4/embed-e2e.*`，未入库）：

- 全程（3 条记忆、每步 1 条）：stderr 三行游标 + 汇总「记忆 3 条……（共 4 步）」，退出码 0。
- 第 3 个回填请求被网关 502：退出码 1，报错 `强制重嵌中断；续跑：lingtai embed --force --cursor m:…`——给的是失败这一步的起点。
- 带该游标续跑：重算失败那一步加收尾，共 2 步，退出码 0。
- 服务端答旧版形状（没有 `cursor` 键）：退出码 1，`server does not support forced re-embed (no `cursor` key in the response) — upgrade serve`。
- `--cursor` 不带 `--force`：参数层拒绝，退出码 2。

### 读数

- **全量门**（代码头 `90cf1fcd`，日志 `/tmp/docaudit4/test-all-batch3-final2.log`）：`== test-all ALL PASS ==`——100 个测试目标、2245 过 / 0 失败（比审查处置前多 1 个目标、10 条用例），workspace 696 秒 / examples 7 秒 / clippy 12 秒 / fmt 1 秒，合计 716 秒。唯一的 `panicked` 行来自 `env_restore_guard_survives_panic`，是用例故意触发的。
- **浏览器级验证**（同一代码头的调试二进制，日志 `/tmp/docaudit4/ui-verify-batch3-final2.log`）：627/627——源码树形态与发布形态替身各三套件加沙箱自检，比审查处置前多 2 项（新增的「清除回落」检查在两种形态各一项）。
- **文档检查**：中英对齐 96 个差异节，与基线一致；锚点失配 1 处、链接失配 8 处，都是存量。
- 全量门跑完之后只动了文档（本节、实施记录、测试文档的用例族与两处用例数、配置与架构文档的随动）；仓库里没有读文档文件的测试。

### 重嵌提示的已知局限与根治方向

设置页的提示靠页面比对「保存前后生效的向量模型」得出，不落库，所以有三处管不到：页面刷新或换个人打开后不保留；先清除、之后另配一个模型（页面看到的是首次配置）；直接改配置文件里的 `[llm.embedding]` 再重启。这三处的后果一样——库里是旧模型算的向量、现行模型是另一个，检索静默混排。

根治要服务端记住两件事：库内向量出自哪个模型（`embed:profile`），以及是否已经偏离（`embed:stale`）。每个 serve 进程在生效的向量模型发生变化时（启动、保存、清除回落、热刷新跟进）各观测一次：

- 库里没有向量 → 记下现行模型，不置位。
- 库里有向量、记录为空 → 记下现行模型，不置位（存量库升级后无从得知旧向量出自谁，按未偏离处理）。
- 库里有向量、现行模型与记录不同 → 置位，并把记录更新为现行模型。
- `--force` 全程零失败跑完 → 记录改成现行模型、清位；有失败或中断则不动。

设置页读 `embed:stale` 出提示，不再自己比对。多进程下各进程在 30 秒内先后观测到同一次切换，判据是对记录而不是对「本进程上一次的值」，所以不会互相反复置位；只有 `--force` 在 30 秒收敛窗内就跑完时，迟到的切换观测可能再置一次位（多提示一次，无害）。要动 REST 应答形状与设置页，约一个小批次——**等裁定**。

### 审查带出的观察项（存量问题，不在本批处理）

1. **docs 孤儿清理只打 tombstone、不摘索引**（已核实）。`ingest_sched.rs` 里源文件被删后的清理调 `tombstone_transcript_sessions` 抹水位，但不删段向量行与段索引文档；保留期清理（`retention_sched.rs`）是删的。后果：这些段继续占段检索两路的名额，近邻一路还会给出片段为空的命中——`transcript_knn` 与 `get_transcripts_by_ids` 都没有 `purged_at IS NULL`。审查意见的原话是「近邻查询缺 `purged_at IS NULL`」，核实下来保留期那条路径有索引联动兜着，真正漏的是 docs 这条。修法是清理后按 id 摘索引（契约现在只回条数，要改成回 id）。
2. refresh 轮换没有宽限窗：并发共用同一枚 refresh token 的客户端里，输家必须重新授权。业界对标（凭记忆，未重新核对产品文档）：Auth0 的重用间隔、Okta 的轮换宽限期缺省也都是 0，但可配。要加就得设计「宽限窗内旧 token 换出的新 token 归入同一族、重用时整族吊销」，另议。
3. `--force` 是全库重算，门却与普通回填相同（本人 `personal:<user>` 的 writer）。任何 writer 都能触发全库的嵌入调用，反复调用就是反复计费。建议收紧到超管——**等裁定**。
4. `/login` 表单 POST 不在匿名限流的覆盖前缀内（那一层只罩 `/api`、`/mcp`、`/oauth`、`/.well-known`），这一面没有按 IP 的窗；账号维度的失败节流是否罩到表单登录没有核实。
5. 过期的 OAuth refresh 记录没有清理通道（§九 已记）。

### 遗留与待裁定

**用户裁定（2026-12-13，第三批汇报后逐项问过）**：

- **合并**：二 → 三 → 四依次合入本地 main，每批合并后补收口记档；**不推送**。
- **会话结束 hook 根治**：方案 C **开工**；行为门实验**先不跑真模型**——不需要真模型的取证先做，非要真模型的留给你手动跑。设计稿 R2–R7 没有逐项问，按设计稿的建议取，实施计划里注明哪些是按建议取的。
- **登录失败既不限流也不留痕**（§十一）：做——按「IP + 账号」限流 `/login` 与 `/api/auth/login` 的失败，失败落审计事件（不含口令），独立小批。
- **不做**：重嵌提示落库；`lingtai embed --force` 收紧到超管（维持账本 §一「对所有 writer 开放」的既定裁定）；`?token=` 改一次性登录码（维持现状）。
- **暂不做**：OAuth refresh 轮换的宽限窗。

- 会话结束 hook 根治：设计稿 R1–R8（要不要跑行为门实验也在其中——要调真模型）。
- `?token=` 收紧：T0 / T2。
- `--force` 的门是否收紧到超管；重嵌提示要不要做服务端记录；refresh 宽限窗。
- `/api/capture` 的 64 MiB 上限：等老脚本换代后收回。
- claude-code 适配器的 `project` 取值（设计稿 P10 / R3）。
- 上面五条观察项。

## 十一、第四批速修：docs 孤儿清理的索引联动与段检索的读侧兜底（2026-12-13）

**起因**：§十观察项 1。用户令「继续」之后开工。**分支** `fix-audit-batch4`（叠在第三批的 `397b84b3` 之上，同一个工作树），代码头 `cce4bcf4`。**已合入本地 main**（合并提交与读数见下方合入记档），**未推送**。

**合入记档（2026-12-13）**：叠在第三批之后合入本地 main，合并提交 `6b80c390`（`--no-ff`；父为第三批的收口记档提交与分支头 `13192a79`）。合并结果上的全量门 ALL PASS（101 目标，2276 过 0 失败，980 秒）；浏览器级验证在同一合并点的调试二进制上 627/627（两形态 × 三套件）。**未推送 origin。**登录失败的限流与审计已由用户选定为下一小批；会话结束 hook 的根治（方案 C）用户已令开工。

### 根因

- docs 摄取的孤儿清理（`ingest_sched.rs`）在源文件被删后把段行 tombstone（正文清空），然后抹水位键，**没有摘索引**。保留期清理（`retention_sched.rs`）做的是同一件事，但带了联动：先拿到被清理的行 id，再逐行 `deindex_transcript`（删段向量行 + 删段索引文档）。普查下来，其余几条路径——采集轮换旧行、GDPR 清除——也都带了联动，漏的只有这一条。
- 读侧没有兜底：`transcript_knn` 自向量表出发 JOIN 段行，不带 `purged_at IS NULL`；通道回读段行用的 `get_transcripts_by_ids` 也不过滤。
- 后果（复现用例 `docs_orphan_cleanup_deindexes_tombstoned_segments`，修复前红）：已删文档的段继续占段检索两路的名额，并且作为命中返回——片段为空，因为正文已清空。段索引文档在重启后随重建消失，**段向量行不会**：存量库里过去清理过的文档，向量行至今还占着名额。

### 修法

| 层 | 改动 | 用例 |
|---|---|---|
| 写侧 | store 契约 `tombstone_transcript_sessions` 改为返回被 tombstone 的行 id（与保留期清理的 `purge_expired_transcripts_ids` 同形）。索引联动收进记忆域：门面 `Lingtai::tombstone_transcript_sessions`（标记 + 批量摘索引），孤儿清理改走门面；摘索引失败只告警不回滚，同保留期清理的口径 | `docs_orphan_cleanup_deindexes_tombstoned_segments`；双后端 `tombstone_transcript_sessions_equivalent_across_backends` 改为断言返回的 id |
| 读侧 | `transcript_knn` 两后端都加 `purged_at IS NULL`（占位行不受影响）；段检索通道回读到已清理的行直接丢弃 | 双后端 `transcript_knn_skips_purged_segments_across_backends`；`transcript_search_never_returns_purged_segments` |

读侧兜底管的是存量：升级前清理过的文档，向量行留在库里，新版本不再让它们出命中、不再占名额。向量行本身不回收（没有自愈面），无害。

变异核验（`/tmp/docaudit4/rev-mut5.log`）七个全被杀：清理绕过门面、门面不摘索引 → 复现用例红；两后端各去掉未清理门 → 幂等断言红；两后端各去掉近邻过滤 → 各自那一臂红；通道不丢弃已清理段 → 门面用例红。

### 读数

- **全量门**（代码头 `cce4bcf4`，日志 `/tmp/docaudit4/test-all-batch4-final.log`）：`== test-all ALL PASS ==`——100 个测试目标、2248 过 / 0 失败（比第三批多 3 条用例），workspace 773 秒 / examples 27 秒 / clippy 1 秒 / fmt 1 秒，合计 802 秒。唯一的 `panicked` 行来自 `env_restore_guard_survives_panic`，是用例故意触发的。本批没有改 `static/`，不涉及浏览器级验证。
- **文档检查**：中英对齐 96 个差异节、锚点失配 1 处、链接失配 8 处，都与基线一致。
- 全量门跑完之后只动了文档（本节、实施记录、在飞账本索引）。

### 顺带核实的一条：登录失败既不限流也不留痕（§十观察项 4 的后半句）

原先只写了「账号维度的失败节流是否罩到表单登录没有核实」。核实下来没有，而且比原先写的更空：

- `/login` 表单 POST 不在匿名限流的覆盖前缀内（那一层只罩 `/api`、`/mcp`、`/oauth`、`/.well-known`）；匿名限流本身缺省也是关的。
- 登录失败不落审计事件——`login_core` 里写明「失败登录不记审计」，是有意为之。`auth_fail_audit_mw` 记的 `user.login_failed` 只针对带 token 的 401；`AuthFailThrottle` 是防事件洪水的，不是防爆破的。
- 仓库里没有锁定，也没有尝试次数限制。

也就是说，配了 `[auth.ldap]` 且暴露在本机之外的部署，口令爆破这一面既不限流也不留痕。业界通行做法是按「IP + 账号」双维度记失败次数、超限短暂拒绝，失败落审计（不含口令）——这一段是通识，没有逐一核对各家产品文档。要补的话是一个独立的小批次——用户 2026-12-13 已选定为下一小批（按「IP + 账号」限流登录失败，失败落审计事件、不含口令）。

### 遗留

- 第三批的各裁定项不变（§十）。
- 存量孤儿向量行不回收（无害）。
- 登录失败的限流与审计（上）——已选定为下一小批。
