# M98 可观测性基座 设计(2026-12-06)

> 来源:round4 backlog(`2026-12-06-lingtai-competitor-gap-round4.md`)R4-A1 + R4-A2,b17 批次。
> SDD 账本:`.superpowers/sdd/2026-12-06-lingtai-m98-observability/`。

## 1. 背景与问题

- **LLM 成本黑盒**:dream 每轮 11 pass + L0 + query rewrite 的 LLM 调用,token 消耗无任何计量——自托管 vLLM 用户对 GPU 资源消耗零可见性。
- **运维指标空白**:61 路由 + 5 调度器 + webhook 投递的服务,对外仅 `/api/stats` 与 events 流;团队部署进不了 Prometheus 告警体系(业界自托管服务 `/metrics` 标配)。
- **基准口径不可比**:eval 严格 0/1 judge 的公开读数与 Mem0/Zep 宽松口径(≥0.5 计对)不可比(README 已自认 "not directly comparable");检索延迟读数缺失——hooks 会话启动是延迟敏感场景,信任构建面缺口。

## 2. 现状核实(2026-12-06)

- usage 计量挂点现成:`ChatClient::complete_with_usage`(`lingtai-llm/src/chat.rs:130`,usage 字段缺失/缺键容错 0,M58 落地)——但生产调用面(dream 各 pass / L0 / query rewrite)走的是无 usage 的 `complete`,计量未接入。
- `/api/stats` 处理器 `api/dream.rs:284` + `stats_view`(`api/mod.rs:458`);dream 段五键冻结、additive 段先例(auto_review/feedback/prospective)。
- eval 报告 additive 三键(dataset.format / qa_judge.judge_form / qa_judge.token_usage,M58)——judge_form 键已存在,可直接承载宽松口径。
- events 表是底账面:**计量不落 events**(高频写放大;append-only 底账不做遥测载体)。

## 3. 范围(六任务)

| 任务 | 内容 |
|---|---|
| T1 | `GET /metrics` 端点 + HTTP 请求计数/延迟直方图中间件 |
| T2 | LLM token 计量:dream/L0/rewrite 调用面切 `complete_with_usage` + 进程内计数器 |
| T3 | dream 各 pass 耗时与调度器 tick 计数挂点 |
| T4 | eval 报告 additive 延迟键(P50/P95/P99) |
| T5 | eval 宽松 judge 臂(`--judge-form lenient`) |
| T6 | 文档滚动(api/configuration/architecture/testing)+ D1 延迟/成本同口径表(读数落 testing.md 与 README) |

## 4. 裁定点

### R4-A1-1 指标实现形态:引 `metrics` + `metrics-exporter-prometheus` crate(2026-12-06 用户裁定,业界 Rust 主流)

- **裁定改判**:初案手写文本格式(仓库 JWT/LDAP/HMAC 手写惯例先例),用户以「每点采用业界成熟方案」为准绳改判引 crate——Rust 生态主流 metrics facade(axum-prometheus 同栈),直方图聚合/转义/注册表管理久经实战。**手写惯例豁免记档**进 SDD 账本(R-M98-1)。
- 全局 recorder 模式:记录方(search/dream/llm/server 各 crate)直接 `counter!()/histogram!()` 宏记录,不穿 crate 边界传 Metrics 结构;serve 装配根 `install` exporter,CLI/测试形态不安装(宏 no-op 零成本零漂移)。
- 输出格式 `text/plain; version=0.0.4`,与 OTel Collector prometheus receiver 完全兼容(未来上 OTel 不挡路);缺省直方图桶 = Prometheus 惯例桶([0.005…10]),不显式设桶。

### R4-A1-2 采集形态:进程内原子计数器,不持久化

- 全局 `Metrics` 结构(`Arc` 挂 AppState):`AtomicU64` 计数器 + 固定桶直方图桶(秒:[0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1, 2.5, 5, 10] Prometheus 惯例桶)。
- **重启清零如实声明**(Prometheus 约定:counter 重置由抓取端 `rate()` 处理);不建表、不落库——双后端零 schema 变更。
- 集群形态(role=api ×N + worker):每实例暴露各自进程的计数,不跨实例聚合(Prometheus 抓取端聚合,惯例)。

### R4-A1-3 端点与门:同端口挂载 + authenticated 门 + 缺省开

- `GET /metrics` 挂在 serve 同端口(无独立 bind——运维隔离走反向代理,deployment 文档给 nginx 样例)。
- 门 = authenticated(与 `/api/stats` 同门:任何有效凭据;超管不必需);auth off 信任态同其余管理面放行(内网一致性)。
- 配置键 `[server] metrics_enabled`,**缺省 true**(`[mcp] skills_supply` 缺省 true 先例:新面无 previous world,给 kill switch 不做漂移规避);false = 路由不挂载(404 形态,`[gen] l0=false` 先例)。

### R4-A1-4 指标清单 v1(七族;route 标签 = 路由模板,非原始 path)

| 指标 | 类型 | 标签 | 挂点 |
|---|---|---|---|
| `lingtai_http_requests_total` | counter | method, route, status | axum 中间件(route 模板经 matchit 匹配信息取;未匹配 = `unmatched`) |
| `lingtai_http_request_duration_seconds` | histogram | route | 同上 |
| `lingtai_search_duration_seconds` | histogram | —(不加 scope 标签,基数守卫) | `SearchEngine` 管线入口/出口 |
| `lingtai_dream_pass_duration_seconds` | histogram | pass | dream_sched 调度侧包住 pass 调用 |
| `lingtai_dream_llm_tokens_total` | counter | pass, direction(prompt/completion) | T2 计量挂点 |
| `lingtai_scheduler_ticks_total` | counter | scheduler | `spawn_tick_loop` 骨架单点(五调度器免费) |
| `lingtai_webhook_deliveries_total` | counter | result(ok/retry/skip/disable) | webhook_sched 投递分支 |

- **基数守卫**:route 标签只取路由模板(` /api/memories/{id}`),禁原始 path;测试断言标签集合大小 ≤ 路由模板数 + 常量。`/mcp` 记 `route="mcp"` 单值。

### R4-A1-5 token 计量面:进程内 + /metrics + stats additive 段,不落 events/DB

- dream 十 pass + cross_check、L0、query rewrite 的调用点切 `complete_with_usage`(usage 缺失容错 0 已内建);`complete` 本体零改动。
- 计数按 `(pass, direction)` 累加到 Metrics;`/api/stats` 增 additive `llm_usage` 段:`{calls, prompt_tokens, completion_tokens}`(进程生命周期累计,重启清零,响应注释字段如实声明 `approximate: true` 语义)。
- dream pass 标签值 = PASS_ORDER 常量(`encode`/`audit`/…/`promote` + `cross_check` + `l0` + `query_rewrite`)。

### R4-A2-1 eval 延迟列:additive 键,缺省形态零漂移

- eval 管线 per-query 计时(检索阶段耗时 + 全流程耗时);报告 additive 顶层键 `latency: {search_p50_ms, search_p95_ms, search_p99_ms, total_p50_ms, samples}`。
- 旗标缺省即计时不缺省不报?——**缺省报**(eval 是离线 harness,加字段无线上影响;M58 additive 三键同形态)。

### R4-A2-2 宽松 judge 臂:`--judge-form strict|lenient`,缺省 strict 零漂移

- lenient 口径 = 数字型答案 ≥0.5 阈值计对(Mem0 基准口径;非数字答案仍严格 0/1)。
- 报告 `qa_judge.judge_form` 键已存在,直接承载 `lenient`;README 对照表标注口径列。
- 宽松臂**不替代严格臂作为默认回归口径**——严格口径是自家回归护栏,宽松口径仅用于公开可比读数。

### R4-A2-3 D1 同口径表:读数落 testing.md + README(本批验收产出)

- p50/p95 检索延迟(sqlite/PG × hybrid/hybrid+rerank 四臂)+ 每千次检索 token 成本(query rewrite 开/关两态)+ 宽松 judge 公开对照行。
- 对照锚:Supermemory 187ms、Mem0 +1ms 自报口径(文档注明自报 vs 自测不可直比,给自托管同口径是目的)。

## 5. 非目标

- OpenTelemetry / 指标持久化 / 跨实例聚合(§R4-A1-2);SDK 面(round1 T-5 裁决);/metrics 独立端口(bind 复杂度);UI 指标页(stats 页够用,图形化递延)。
- log 面改造:`RUST_LOG` tracing 保持现状(指标面与日志面正交)。

## 6. 测试矩阵

| 面 | 断言 |
|---|---|
| 渲染 | Prometheus 文本格式 escape(标签值转义 `\` `"` `\n`)、HELP/TYPE 行、计数器/直方图形态 |
| 直方图 | 桶边界归位、`+Inf` 桶、sum/count 一致 |
| 基数守卫 | route 标签 = 模板集合;`{id}` 不入标签;未匹配路径 = `unmatched` 单值 |
| 门 | metrics_enabled=false → 404;auth on 无凭据 → 401;有凭据 → 200 |
| 计量挂点 | usage 缺失容错 0(既有测试);dream 切换后 pass 计数正确;L0/rewrite 同 |
| stats | llm_usage additive 段;dream 五键冻结不动(auto_review 先例锁) |
| eval | latency 键存在与形态;judge_form=lenient 读数路径 |
| 双后端 | 计量面不触 store(架构保证);声明性测试不设 |

## 7. 验收门槛与文档滚动

- 门槛:test-all rc=0 + `cargo clippy --workspace --all-targets -- -D warnings` + `cargo fmt --all -- --check` + accept-m3 绿。
- 文档:api.md(路由计数 61→62 滚动 + /metrics 行)、configuration.md(`[server] metrics_enabled`)、architecture.md(§9 运营段指标面小节)、testing.md(D1 表 + 宽松臂读数)、README(评测表对照行)、milestones.md(M98 一行)、本 backlog 回标。
