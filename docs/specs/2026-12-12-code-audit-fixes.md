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
