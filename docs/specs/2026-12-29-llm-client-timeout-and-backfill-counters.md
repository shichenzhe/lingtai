# 批 N 四十二级：LLM 客户端的超时可配 + 向量回填的计数可读——`[llm.*]` 五槽位加可选键 `timeout_secs`、serve 启动校验与设置面三态、回填报告加 `stale` / `skipped` 两键

> 状态：已按 12-29 清账口径收（仓库主人 2026-12-29 指示：精简每批的仪式——不做独立的任务审查与修复回合，在飞的变异批跑完即止，这一批不跑全量门与浏览器级全套，§六 不成文；全量门与浏览器级全套在这一轮清账的收尾各跑一次，见 `docs/specs/2026-12-29-followup-clearing-ledger.md`）。2026-12-29 开工并收；直接在 main 上提交（按仓库主人 2026-12-26 的指示不开分支、没有合并）：规格 `d095fdd9` → T0 + T1 + T2 + T3 一笔（提交号见台账）；基线 main `926852a7`，`origin/main` `3c1daa7b`；推送不在会话的授权内。来源：批 N 十九级规格 §七-2 / -10 / -18；本批的五槽位 `timeout_secs` 另关掉批 N 十六级规格 §七-i 与批 N 十八级规格 §七-b 各记一次的「嵌入调用超时不可配」（这一行原先写「超时可配不在任何后续账里」，不准——订正见 §六）。范围：`lingtai-llm` 的三个 pub 配置结构体各加一个字段（六个 crate 消费）、`lingtai-search` 的 `BackfillReport` 加两个字段、`lingtai-server` 的启动校验 / 设置面 / REST 出口、文档两语随动；`static/` 不动。验证范围：§四 的断言表与变异预登记照做，提交前过了 fmt、clippy 与受影响 crate 的测试（读数在台账的那几行）；§七-1 … -5 是这一批新记的后续账，不在这次清账的范围里。

## 一、问题与事实

行号取自 `926852a7`。`lingtai-llm` = `crates/lingtai-llm`，`llm_settings.rs` = `crates/lingtai-server/src/llm_settings.rs`，`engine_backfill.rs` = `crates/lingtai-search/src/engine/engine_backfill.rs`。

1. **三个 LLM 客户端的总超时写死 60 秒，没有配置键。** `crates/lingtai-llm/src/lib.rs:26` `const DEFAULT_TIMEOUT_SECS: u64 = 60`，`:28` `http_with_timeout(secs)`（`Client::builder().timeout(…)`——整次请求的总超时），`:35` `default_timeout_secs()`；crate 之外零引用（`crates/` 下 `.rs` 全仓 grep）。构造点：`ChatClient::new`（`chat.rs:71`，`:75` `http_with_timeout(DEFAULT_TIMEOUT_SECS)?`）、`EmbedClient::new`（`embed.rs:17`，`:21` 同款）、`Reranker::new`（`rerank.rs:63`，`:67` `http_with_timeout(default_timeout_secs())?`）。三个配置结构体都 `#[serde(deny_unknown_fields)]`、都没有超时键：`ChatCfg`（`config.rs:11`；`base_url` / `model` / `api_key` / `enable_thinking`）、`EmbedCfg`（`config.rs:27`；`base_url` / `model` / `api_key` / `dims` / `query_prefix`）、`RerankerCfg`（`rerank.rs:37`；`base_url` / `api_key` / `format` / `model`）。换一个慢的本地模型（首次请求要加载权重）时，60 秒不够只能改代码。
2. **覆盖入口只有代码级的 `with_timeout_secs`**（`chat.rs:82` / `embed.rs:27` / `rerank.rs:76`），生产调用点七处：`crates/lingtai-cli/src/cli/commands/eval/mod.rs:212`（300）、`llm_settings.rs:1232` / `:1243` / `:1257`（`PROBE_TIMEOUT_SECS = 15`，定义在 `:40`）、`crates/lingtai-server/src/storage.rs:210`（`JUDGE_TIMEOUT_SECS = 15`）/ `:251`（`EXTRACT_TIMEOUT_SECS = 30`）/ `:317`（`QUERY_REWRITE_TIMEOUT_SECS = 10`）。`chat.rs:93` `with_no_proxy`（测试钩子）重建客户端时写回 `DEFAULT_TIMEOUT_SECS`，rustdoc 写明「不与 [`Self::with_timeout_secs`] 组合使用（将重置回默认超时）」。
3. **构造失败在 serve 里会被吞成「能力关闭」。** `storage.rs:338` `apply_embedder_reranker`（「段缺失 / 构造失败 = 能力关闭（单次 warn 降级铁则）」）、`crates/lingtai-server/src/dream_sched.rs:86` / `:97`、`crates/lingtai-server/src/ingest_sched.rs:86` 都把构造的 `Err` 当降级。配置里放一个非法值，只在构造点拦不住静默降级。serve 启动已有「配置错误响亮红」的同形态先例：`crates/lingtai-server/src/config.rs:177` `validate_monitor_floats`、`:890` `validate_search_road_weights`、`:909` `validate_dream_promote_floats`、`:1068` `validate_cluster_role`，调用点 `crates/lingtai-server/src/run.rs:490` / `:524` / `:527`，测试在 `crates/lingtai-server/src/config/tests.rs`；`run.rs` 里的接线本身没有断言盖住（`validate_*` 在 `crates/lingtai-server/` 下的测试只直接调函数）。
4. **设置面的槽对象直接按配置结构体收。** `llm_settings.rs:844` `PutRequest` 每槽三态（键不在 = 不动；`null` = 清除覆盖；对象 = 覆盖）：chat / chat_small / vision 按 `ChatCfg`、embedding 按 `EmbedCfg`、重排按 `RerankerPut`（`:862`）。槽内可选键的「键不在 = 沿用、`null` = 清除」有先例——`RerankerPut.model` 用 `double_option`；`merge_chat`（`:897`）与 `put_settings`（`:941`）只对 `api_key`（和重排槽的 `format` / `model`）沿用，沿用源是 `inherit(saved, base)`（`:875`）= 写前库内覆盖 → 文件基线，其余字段整槽覆盖。设置页表单按字段组装槽对象（`crates/lingtai-server/static/js/settings.js:123–126`），不认识的键不会发。
5. **回填报告只有四个计数。** `BackfillReport`（`crates/lingtai-search/src/engine.rs:77`）：`embedded` / `errors` / `segments_embedded` / `segment_errors`。`backfill_embeddings`（`engine_backfill.rs:50`）三段——缺行记忆、掉队记忆（`:82` `stale_vector_ids(i64::MAX)`，列出的行数不进报告）、会话段；条件写跳过（嵌入期间行被改写或已不在——写了会盖掉后写者内容的向量）三处都只打 debug、不计数（`:69` / `:91` 与会话段的 `Ok(false) => {}`），`reembed_step`（`:139`）同形（`:158`）。一轮跑完，操作者分不清「没有掉队行」和「有、但都被跳过了」。
6. **报告的出口**：`crates/lingtai-server/src/api/admin.rs:24–26`（rustdoc 写响应形状）、`:58` / `:72`（不带与带 `force` 的两个端点显式拼四个键）；`crates/lingtai-server/src/backfill_sched.rs:81`（调度器日志四个字段）；`crates/lingtai-cli/src/cli/commands/embed.rs:27` `BackfillReportDto`（字段带 `#[serde(default)]`；摘要行走 `embed.done` / `embed.force_done`）。`crates/lingtai-server/src/metrics.rs` 里没有回填计数（grep `backfill` 零命中）。`BackfillReport` 的全字段字面量构造点在测试里一处（`crates/lingtai-memory/tests/hybrid.rs:2128`）。
7. **条件写跳过的用例只盖了掉队段。** `crates/lingtai-memory/tests/rollback_reembed.rs:709` 起的 `a_late_reembed_does_not_overwrite_the_newer_contents_vector`（双后端矩阵；扣住夹具是 `TextEmbeddings` + `hold_for`，时间型）让回填、内联、`--force` 三路各输一次，断言的是向量不被覆盖和 `(embedded, errors) == (0, 0)`；缺行段的条件写跳过没有专属用例。
8. **回填端点的既有断言**在 `crates/lingtai-server/tests/serve.rs`：`embed_backfill_endpoint_reports_and_idempotent`（`:2513` 起；`:2545–2556` 断言 `embedded` / `errors` 两键）与 `embed_backfill_force_steps_with_cursor`（`:2564` 起）。
9. **涟漪面。** 三个配置结构体的全字段字面量构造点都在测试模块里，编译期强制随动——机械数过（括号配对扫全仓 `crates/`）：全字段字面量 61 处 / 27 个文件——测试模块与 `tests/` 下 59 处（`crates/lingtai-dream/tests/` 的 9 个文件 14 处、`crates/lingtai-mcp/tests/direct.rs` 8 处、`crates/lingtai-server/tests/dream_sched.rs` 10 处、其余零散），example 1 处（`crates/lingtai-cli/examples/generate_devqa.rs:1020`），生产 1 处（`llm_settings.rs:720`，在 `complete_reranker` 里）；带 `..` 的 11 处不用动。依赖 `lingtai-llm` 的 crate 六个：`lingtai-cli`、`lingtai-dream`、`lingtai-mcp`、`lingtai-memory`、`lingtai-search`、`lingtai-server`。示例配置的生效键集是冻结的（`config/tests.rs:1138` `example_config_effective_keys_frozen`：`config.example.toml` 的生效键集 = 全键清单、生效值与 `ServeConfig::default` 全等；能力段以注释示例文档化、不进生效集）。
10. **架构文档两处要随动。** `docs/architecture.md:109` / `docs/architecture.zh-CN.md:102` 的「60s default total timeout」；`docs/architecture.md:1631` / `docs/architecture.zh-CN.md:1547` 写「段向量没有回填通道（`backfill_embeddings` 只覆盖记忆）」——事实 5 的会话段那段早已并入 `backfill_embeddings`，这两句是旧说法（批 N 十九级规格 §七-18 的记档，本次对码复核仍成立）。
11. **业界**（一手，2026-12-29 取页）：openai-node 仓库根 README 的「Timeouts」一节——「Requests time out after 10 minutes by default. You can configure this with a `timeout` option」，示例是 client 级 `new OpenAI({ timeout: 20 * 1000 })` 与逐请求覆盖，超时抛 `APIConnectionTimeoutError`，同一 README 的「Retries」写明超时的请求缺省重试两次。

## 二、设计

### 1. T0：`lingtai-llm`——槽位级可选键 `timeout_secs`

- `ChatCfg` / `EmbedCfg` / `RerankerCfg` 各加一个字段，写法逐字：
  ```rust
  /// 单次请求的总超时秒数（可选键）：缺省走 60；须 ≥ 1。
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub timeout_secs: Option<u64>,
  ```
- `lib.rs` 加一个公开的纯函数，三个客户端的构造点共用（判「0 不合法」只在这一点）：
  ```rust
  /// 配置键 `timeout_secs` 的落定：缺键 = 缺省值；0 不合法（调用必须会结束）。
  pub fn resolve_timeout_secs(configured: Option<u64>) -> Result<u64> {
      let secs = configured.unwrap_or(DEFAULT_TIMEOUT_SECS);
      if secs == 0 {
          bail!("timeout_secs must be >= 1");
      }
      Ok(secs)
  }
  ```
- 三个 `new()` 把写死的缺省换成 `http_with_timeout(resolve_timeout_secs(cfg.timeout_secs)?)?`。`ChatClient` 另记一个私有字段 `timeout_secs: u64`（构造时落定）：`with_timeout_secs` 同步改它，`with_no_proxy` 重建客户端时用它（`Duration::from_secs(self.timeout_secs)`），rustdoc 里「不与 with_timeout_secs 组合使用（将重置回默认超时）」那一句删掉、改成「沿用现行超时（配置键或 [`Self::with_timeout_secs`] 给的）」。`EmbedClient` / `Reranker` 不加字段（它们没有重建客户端的入口）。
- `with_timeout_secs` 的语义不变（覆盖）；七处生产调用点一行不动（Ruling R-42-3）。
- 全仓的全字段字面量构造点随动（事实 9；机械，以 `cargo check --workspace --all-targets` 的编译错为准）：测试与 example 里补 `timeout_secs: None`；`complete_reranker` 里那一处 T0 先补 `None`、由 T1 接三态（Ruling R-42-13）。

### 2. T1：`lingtai-server`——启动校验 + 设置面三态

- `config.rs` 加 `pub fn validate_llm_timeouts(cfg: &ServeConfig) -> anyhow::Result<()>`（沿 `validate_monitor_floats` 的形态）：五个槽位（`chat` / `chat_small` / `embedding` / `reranker` / `vision`）各取 `timeout_secs`，`Some(_)` 的交给 `lingtai_llm::resolve_timeout_secs` 判，`Err` 时报文 `[llm.<槽位>] timeout_secs must be >= 1`；`None` 跳过。从 `lib.rs` 导出、在 `run.rs` 的 `validate_monitor_floats(&cfg)?;` 之后加一行调用。
- `llm_settings.rs`：
  - PUT 的槽对象不再直接按配置结构体收，改收 `SlotPut<C>`（配置本体 `cfg: C` + 三态键 `timeout_secs: Option<Option<u64>>`），由一个泛型的 `deserialize_with` 解：外层 `null` → `Some(None)`（清槽，同现在）；对象 → 先摘掉 `timeout_secs` 这一个键（摘不到 = `None`，`null` = `Some(None)`，其余按 `u64` 解成 `Some(Some(_))`），剩下的原样 `serde_json::from_value` 成配置结构体（`deny_unknown_fields` 照旧生效）。五个槽位都走它，`RerankerPut` 不动字段。
  - 新的私有纯函数：
    ```rust
    /// PUT 对象里 `timeout_secs` 的三态落定：键不在 = 沿用；`null` = 清除（回缺省）；
    /// 数字 = 覆盖，0 不合法。
    fn resolve_timeout(
        incoming: Option<Option<u64>>,
        inherited: Option<u64>,
    ) -> Result<Option<u64>, &'static str>
    ```
    键不在回 `inherited`；`null` 回 `None`；数字经 `lingtai_llm::resolve_timeout_secs` 判（不另写比较），`0` 回 `Err`。`merge_chat`、`put_settings` 的 embedding 分支、`complete_reranker` 三处接线：沿用源 = `inherit(prev.<槽>, base.<槽>).and_then(|p| p.timeout_secs)`（与 `api_key` 同一条链）；`Err` 落 400，字段名经 `field()` 映射表新增的五行（`"chat.timeout_secs"` / `"chat_small.timeout_secs"` / `"vision.timeout_secs"` / `"embedding.timeout_secs"` / `"reranker.timeout_secs"`），文案「超时须为不小于 1 的整数秒」。`complete_reranker` 多收一个 `timeout_secs: Option<Option<u64>>` 入参（保存与探测两处调用点随动）。
  - GET 的两个视图、热刷新、跨进程传播不改代码：`masked()` 是序列化槽位，键没配就不出现（`skip_serializing_if`）；生效路径照旧经 `apply_embedder_reranker`。
- 探测端点（`…/llm/test`）的预算照旧是 15 秒（Ruling R-42-3）。它的 `config` 是按槽位各解一次的（`:1150` chat 形态按 `ChatCfg`、`:1169` embedding 按 `EmbedCfg`、`:1194` 重排按 `RerankerPut`）：前两支在 T0 之后自然认 `timeout_secs`，`0` 由构造点报成内联的失败结果；重排那一支改解 `SlotPut<RerankerPut>`、把摘下来的三态值交给 `complete_reranker`——否则只有重排槽的探测请求体会因为带这个键答 400。

### 3. T2：`lingtai-search` + 出口——回填报告加 `stale` / `skipped`

- `BackfillReport` 加两个字段（带 rustdoc；位置在 `errors` 之后）：`pub stale: usize`（本轮掉队扫描列出的记忆行数——是「进入重算的行数」，不是「本轮之后还剩多少」）与 `pub skipped: usize`（条件写跳过的次数）。
- `engine_backfill.rs` 的四个计数点把 `Ok(Some(false) | None)` 拆成两支：`Ok(Some(false))` → `report.skipped += 1` 并保留各自的 debug；`Ok(None)`（embedder 中途被摘掉）只打 debug、不计。会话段的两处 `Ok(false) => {}` 改成 `report.skipped += 1`。掉队段取到列表后 `report.stale = stale.len();`。`reembed_step` 不扫掉队，`stale` 恒 0。
- 出口：`api/admin.rs` 两个端点的 JSON 各加两键、rustdoc 的响应形状随动；`backfill_sched.rs` 的日志加 `stale` / `skipped` 两个字段；CLI 的 `BackfillReportDto` 加两个 `#[serde(default)]` 字段（只解码——摘要行不动，Ruling R-42-9）。

### 4. T3：文档（批会话自己写）

`docs/configuration.md` 与 `.zh-CN.md`（`[llm.*]` 的键表加 `timeout_secs`、启动校验与设置面三态、探测预算 15 秒不随键变）；`docs/api.md` 与 `.zh-CN.md`（设置面 PUT 的 `timeout_secs` 三态与 400 字段名；回填端点响应的两个新键）；`docs/architecture.md` 与 `.zh-CN.md`（事实 10 的两处）；`config.example.toml` 与 `config.server.example.toml` 的 `[llm.*]` 注释示例段各加一行注释掉的 `timeout_secs`（不进生效键集）；`CLAUDE.md` 的 `lingtai-llm` 一行；里程碑两语与 `docs/specs/README.md` 的状态格在收口时改。

### 5. 不做

- 设置页不加表单字段（Ruling R-42-6）。
- 内部预算调用点与配置键不取小（Ruling R-42-3）。
- 不提供「0 = 不超时」（Ruling R-42-1）。
- 不拆连接超时 / 读超时 / 首字节超时（只有一个总超时键，与 `http_with_timeout` 现状一致）。
- CLI 摘要行、`/metrics` 计数不动（Ruling R-42-9）。

## 三、边界与裁定

- **Ruling R-42-1（`0` 不合法，须 ≥ 1）**：不提供「0 = 不超时」——降级铁则要求每个 LLM 调用会结束，一次挂死的请求会扣住 dream / 检索 / 采集的 worker。判在 `lingtai-llm` 的 `resolve_timeout_secs` 一点；serve 启动再拦一次（事实 3：构造点的 `Err` 在 serve 里被吞成能力关闭）。非 serve 的 CLI 路径（评测、`embed`、采集）在构造点拿到带 `timeout_secs must be >= 1` 的错。错了的代价：想要「不超时」的部署得自己写一个大数。
- **Ruling R-42-2（键放槽位级）**：五个槽位各一个键，不在 `[llm]` 段级放一个总键——嵌入、重排、对话的合理预算差一个量级（嵌入是批量、重排在检索关键路径上、对话是长生成）；业界 SDK 也是客户端级一个值、按需逐请求覆盖（事实 11）。
- **Ruling R-42-3（内部预算调用点不受键影响）**：`with_timeout_secs` 仍是「覆盖」，判定 15 / 抽取 30 / 查询改写 10 / 探测 15 / 评测 300 七处照旧。配置键回答的是「这个端点我最多等多久」的缺省，内部预算是各调用面自己的上界（查询改写在交互检索的关键路径上）。「两边取小」更严谨（配置写得比预算紧时预算该跟着紧），但要多一个概念、动五个调用点，本批不做（§七）。文档里把这一点写明。
- **Ruling R-42-4（设置面三态）**：PUT 对象里 `timeout_secs` 键不在 = 沿用（沿用源与 `api_key` 同一条链）、`null` = 清除（回缺省）、数字 = 覆盖，`0` → 400 字段 `<槽>.timeout_secs`。沿 `RerankerPut.model` 的先例；配置文件里「键不在」与 `null` 同义（TOML 没有 null），所以三态只在 PUT 层做、不进配置结构体。没有「沿用」的话，设置页每保存一次就把文件里或库内已配的超时悄悄冲回 60（事实 4）。
- **Ruling R-42-5（PUT 层的实现取通用解法）**：先摘掉这一个键、其余原样按配置结构体收（§二-2），不另抄 `ChatPut` / `EmbedPut`——槽对象的字段清单只在配置结构体一处，日后加字段不会因为漏抄一行而被设置页的保存静默清掉。
- **Ruling R-42-6（设置页不加字段）**：界面不发这个键，靠 Ruling R-42-4 的「键不在 = 沿用」保住已配的值；GET 视图带键属 additive。加表单字段要动 `static/` 与浏览器级验证，值不上（§七）。
- **Ruling R-42-7（`with_no_proxy` 沿用现行超时）**：键进了配置之后，「重建客户端就回到 60」从文档化的限制变成会咬人的坑（配了 1 秒的测试钩子挂 60 秒）；`ChatClient` 记住现行超时，限制作废。
- **Ruling R-42-8（两个键的语义）**：`stale` = 本轮掉队扫描列出的记忆行数（本轮进入重算的行数；等于其中重算成功 + 条件写跳过 + 失败）；`skipped` = 条件写跳过的次数（缺行记忆、掉队记忆、会话段三处合计；`reembed_step` 同样计；`Ok(None)` 不算——那是能力中途没了，不是「这一行被跳过」）。
- **Ruling R-42-9（顺延）**：CLI 摘要行与 `/metrics` 计数（批 N 十九级规格 §七-2 的另一半）、设置页表单字段、内部预算取小、批 N 十九级 §七 的其余小项都顺延（§七）。
- **Ruling R-42-10（全量门跑一次）**：三个 pub 配置结构体加字段、六个 crate 消费，`docs/testing.md` §3.7 的「types / 跨 crate」触发行成立；自 `2d74a472` 之后推送前也欠一次。跑在最终工作树上、一次。
- **Ruling R-42-11（不跑的）**：浏览器级全套不跑（`static/` 不动）；`scripts/accept-m3.sh` 不跑（启动只加一道校验，REST 主链与搜索不变）；没有 prompt / 解析 / 可见性改动，无行为门。
- **Ruling R-42-12（变异仪器是 cargo 级）**：新断言全是 cargo 测试，变异逐条打补丁、跑点名的那几个测试、还原；预登记件先于 T0 派单落盘。
- **Ruling R-42-13（生产里唯一的字面量由 T1 接）**：`complete_reranker` 补全重排槽对象时带不带 `timeout_secs` 属于设置面三态的一部分，归 T1；T0 到 T1 之间它在库内覆盖文档上的值会被整槽覆盖冲掉——中间态、不单独提交。

## 四、验证计划

按 12-29 清账口径（见状态行）：§四-1 / -2 / -3 照做；§四-4 的分级门只做到「fmt、clippy 与受影响 crate 的测试」，全量门与浏览器级全套不在这一批跑，留给这一轮清账的收尾。

### 1. 新断言（名字是契约）

**T0（`lingtai-llm`，都在各文件的 `tests` 模块里；`lib.rs` 新开 `tests` 模块）**

| 名字 | 断什么 |
|---|---|
| `resolve_timeout_secs_defaults_rejects_zero_and_passes_through` | 键不在 → 60；给了 0 → `Err`；给了 300 → 300 |
| `embed_timeout_secs_config_reaches_the_client` / `chat_…` / `rerank_…`（三条） | 配置 `Some(1)`、端点延时 3 秒：请求以超时错返回（不走 `with_timeout_secs`） |
| `embed_client_rejects_zero_timeout_secs` / `chat_client_…` / `reranker_…`（三条） | `Some(0)` 的 `new()` 是 `Err`，错误链含 `timeout_secs must be >= 1` |
| `embed_cfg_timeout_secs_is_optional_and_omitted_when_unset` / `chat_cfg_…` / `reranker_cfg_…`（三条） | JSON 里键不在 → `None`、`null` → `None`、数字 → `Some(数字)`；`None` 序列化时不带这个键 |
| `chat_no_proxy_keeps_the_configured_timeout` | 配置 `Some(1)` + `with_no_proxy()` 对延时 3 秒的端点仍是超时错 |

延时端点的写法沿 `embed.rs:287` 的 `embed_times_out_via_test_hook`（`ResponseTemplate::new(200).set_delay(Duration::from_secs(3))`）；外面包一层 `tokio::time::timeout(20 秒)`，变异体下 20 秒内必红、不挂 60 秒。

**T1（`lingtai-server`）**

| 位置 | 名字 | 断什么 |
|---|---|---|
| `src/config/tests.rs` | `validate_llm_timeouts_rejects_zero_in_every_slot_and_accepts_the_rest` | 五个槽位各一条：`Some(0)` → `Err`，报文含 `[llm.<槽位>]` 与 `timeout_secs must be >= 1`；`Some(1)` 与缺键 → `Ok`；`ServeConfig::default()` → `Ok` |
| `src/llm_settings.rs` | `resolve_timeout_inherits_clears_and_rejects_zero` | `(None, Some(120))` → `Some(120)`；`(None, None)` → `None`；`(Some(None), Some(120))` → `None`；`(Some(Some(300)), _)` → `Some(300)`；`(Some(Some(0)), _)` → `Err` |
| `src/llm_settings.rs` | `put_request_separates_absent_null_and_value_timeout_secs` | `PutRequest` 直接从 JSON 解：三态各一条；槽对象里的未知键照旧被拒；`timeout_secs` 给字符串被拒 |
| `tests/llm_settings.rs` | `llm_settings_timeout_secs_inherits_clears_and_rejects_zero` | 三个形态各走一遍：带键保存 → GET 视图里是那个数；再存一次不带键 → 还是那个数；`null` → 视图里不再有这个键；`0` → 400、`field` 是 `<槽>.timeout_secs`、视图不变。末尾两步：探测请求体带 `timeout_secs`——chat 一支给 1、端点延时 2 秒 → 探测成功（预算仍是 15 秒）；重排一支给 120 → 不是 400、探测成功 |

**T2（`lingtai-memory` / `lingtai-server`）**

| 位置 | 名字 | 断什么 |
|---|---|---|
| `crates/lingtai-memory/tests/rollback_reembed.rs`（既有，改写） | `a_late_reembed_does_not_overwrite_the_newer_contents_vector` | 新增：`(rep.stale, rep.skipped) == (1, 1)`；`force.report.skipped == 1` |
| 同上（新） | `a_missing_row_rewritten_during_backfill_is_skipped_not_counted` | 一行没有向量：回填列出它、嵌入被扣住；期间改内容并让后写者的内联重嵌做完；放行后 `(embedded, errors, skipped, stale) == (0, 0, 1, 0)`，向量是后写者内容的；再跑一轮四个计数全 0 |
| 同上（新） | `a_row_listed_before_the_embedder_was_removed_is_left_for_the_next_round` | 两行缺向量：第一行的嵌入被扣住时摘掉 embedder；放行后 `(embedded, errors, skipped) == (1, 0, 0)`，第二行仍缺向量（`Ok(None)` 不算跳过） |
| `crates/lingtai-server/tests/serve.rs`（既有，改写） | `embed_backfill_endpoint_reports_and_idempotent` | 新增：两处响应里 `stale` / `skipped` 都是 0；加一段——把一条已有向量的行在存储层改了内容（不经服务层、不重嵌）让它掉队，再调端点 → `stale == 1`、`embedded == 1`、`skipped == 0` |
| 同上（既有，改写） | `embed_backfill_force_steps_with_cursor` | 新增：带 `force` 的响应里 `stale` / `skipped` 都是 0 |

缺行夹具的写法参照 `crates/lingtai-memory/tests/backfill_matrix.rs`（`lt.set_embedder(Some(embedder_for(…)))` 之前写的行就是缺行）。

### 2. 变异预登记（cargo 级；每条打补丁 → 只跑点名的那几个测试 → 还原 → 对字节）

| 编号 | 变异 | 预期红 | 预期存活（点名跑了、应当还绿） |
|---|---|---|---|
| MA-1 | 三个 `new()` 整个改回 T0 之前的样子（http 客户端与 `ChatClient` 的新字段都写死缺省，不再调 `resolve_timeout_secs`） | `embed_timeout_secs_config_reaches_the_client`、`chat_…`、`rerank_…`；`chat_no_proxy_keeps_the_configured_timeout`；`…_rejects_zero_…` 三条（共 7 条） | 三条 serde 断言、`resolve_timeout_secs_defaults_rejects_zero_and_passes_through`（共 4 条） |
| MA-2 | `resolve_timeout_secs` 去掉拒绝 `0` 的那一段（放行成 `Ok(0)`） | `resolve_timeout_secs_defaults_rejects_zero_and_passes_through`、`…_rejects_zero_…` 三条（共 4 条） | 三条超时断言、三条 serde 断言、`chat_no_proxy_keeps_the_configured_timeout`（共 7 条） |
| MA-3 | `resolve_timeout_secs` 的缺省值改成 30（`unwrap_or(30)`） | `resolve_timeout_secs_defaults_rejects_zero_and_passes_through`（1 条） | 其余 10 条全部 |
| MA-4 | `EmbedCfg` 的 `skip_serializing_if` 去掉 | `embed_cfg_timeout_secs_is_optional_and_omitted_when_unset`（1 条） | `chat_cfg_…`、`reranker_cfg_…`、`embed_timeout_secs_…`、`embed_client_rejects_zero_…`（点名跑的 5 条） |
| MA-5 | `with_no_proxy` 改回 `DEFAULT_TIMEOUT_SECS` | `chat_no_proxy_keeps_the_configured_timeout`（1 条） | `chat_timeout_secs_config_reaches_the_client`、`chat_client_rejects_zero_timeout_secs`、`chat_cfg_timeout_secs_is_optional_and_omitted_when_unset`（点名跑的 3 条） |
| MB-1 | `validate_llm_timeouts` 的槽位表去掉 `embedding` 一行 | `validate_llm_timeouts_rejects_zero_in_every_slot_and_accepts_the_rest`（1 条） | —（只点名跑这 1 条） |
| MB-2 | `resolve_timeout` 的 `0` 放行 | `resolve_timeout_inherits_clears_and_rejects_zero`、`llm_settings_timeout_secs_inherits_clears_and_rejects_zero`（2 条） | `put_request_separates_absent_null_and_value_timeout_secs`（点名跑的 1 条） |
| MB-3 | `resolve_timeout` 的键不在改成回 `None`（不沿用） | 同 MB-2 的 2 条 | 同 MB-2 |
| MB-4 | `resolve_timeout` 的 `null` 改成沿用 | 同 MB-2 的 2 条 | 同 MB-2 |
| MB-5 | `complete_reranker` 不接 `timeout_secs`（恒回 `None`） | `llm_settings_timeout_secs_inherits_clears_and_rejects_zero`（1 条） | `resolve_timeout_inherits_clears_and_rejects_zero`（点名跑的 1 条） |
| MB-6 | 探测的 `chat` 一支去掉 `with_timeout_secs(PROBE_TIMEOUT_SECS)` | `llm_settings_timeout_secs_inherits_clears_and_rejects_zero`（末尾那一步：1 秒预算下延时 2 秒的端点探测失败；1 条） | —（只点名跑这 1 条） |
| MB-7 | 探测的重排一支改回直接解 `RerankerPut` | `llm_settings_timeout_secs_inherits_clears_and_rejects_zero`（末尾那一步：带键的探测请求体答 400；1 条） | —（只点名跑这 1 条） |
| MC-1 | 缺行段的 `report.skipped += 1` 去掉 | `a_missing_row_rewritten_during_backfill_is_skipped_not_counted`（1 条） | `a_late_reembed_does_not_overwrite_the_newer_contents_vector`（点名跑的 1 条） |
| MC-2 | 掉队段的 `report.skipped += 1` 去掉 | `a_late_reembed_does_not_overwrite_the_newer_contents_vector`（1 条） | `a_missing_row_rewritten_during_backfill_is_skipped_not_counted`（点名跑的 1 条） |
| MC-3 | `report.stale = stale.len();` 去掉 | `a_late_reembed_does_not_overwrite_the_newer_contents_vector`、`embed_backfill_endpoint_reports_and_idempotent`（2 条） | `a_missing_row_rewritten_during_backfill_is_skipped_not_counted`（它的 `stale` 本来就是 0）、`embed_backfill_force_steps_with_cursor`（点名跑的 2 条） |
| MC-4 | 缺行段的 `Ok(None)` 也计进 `skipped` | `a_row_listed_before_the_embedder_was_removed_is_left_for_the_next_round`（1 条） | `a_missing_row_rewritten_during_backfill_is_skipped_not_counted`（点名跑的 1 条） |
| MC-5 | `reembed_step` 的 `report.skipped += 1` 去掉 | `a_late_reembed_does_not_overwrite_the_newer_contents_vector`（1 条） | `a_missing_row_…`、`a_row_listed_…`（点名跑的 2 条） |
| MC-6 | `api/admin.rs` 不带 `force` 的端点少拼 `skipped` 键 | `embed_backfill_endpoint_reports_and_idempotent`（1 条） | `embed_backfill_force_steps_with_cursor`（点名跑的 1 条） |
| **已知存活（不配）** | 会话段两处 `report.skipped += 1`、`backfill_sched.rs` 的日志字段、`run.rs` 的接线 | 没有断言盖住这三面——如实记进 §六，不假装有牙 | — |

判决规则随预登记一起落盘：点名的那几个测试里，预期红的必须红、预期存活的必须绿，才算「符合」；红集多出来或少一条都算「不符」。矩阵用例（`rollback_reembed.rs`）按测试名判，两个后端臂都算在这一个名字下。

### 3. 修前红

能取到的是：`serve.rs` 的两个既有用例里新增的断言（断言写在实现之前，对着没有这两个键的树跑——键不在，`Value` 的下标取到 `Null`，断言失败而不是编译错）；`tests/llm_settings.rs` 里「`0` → 400」那一步同理（T0 之后 `timeout_secs: 0` 进得了配置结构体，T1 的校验还没写——落 200）。其余新断言引用的是新符号，修前是编译错、没有区分力——证据取 §四-2 的变异。实现者的报告里贴修前红的原始输出。

### 4. 分级门与全量门

- 每个任务：`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、受影响 crate 的 `cargo test -p <crate> --all-targets`（T0：`lingtai-llm` 加 `cargo check --workspace --all-targets`；T1：`lingtai-server`；T2：`lingtai-search`、`lingtai-memory`（PG 臂要真跑：先确认容器活着）、`lingtai-server`、`lingtai-cli`）。
- 全量门 `scripts/test-all.sh` 一次，跑在最终工作树上（Ruling R-42-10）；跑前确认 `lingtai-pg17-all` 活着、没有别的会话占共享 PG 测试库。
- 任务审查一环，覆盖 T0 + T1 + T2 的整份差异（带「对比业界」一节）。终审按触发行：三个任务的生产代码差异合计超过约 150 行、或任务审查出 Important，就派整分支终审；否则不派。

## 五、对比业界成熟做法

| 面 | 产品做法 | 本仓现状（这一批之前） | 差距 | 修正 |
|---|---|---|---|---|
| 缺省超时 | openai-node：10 分钟，超时抛 `APIConnectionTimeoutError`（一手） | 60 秒总超时，写死 | 缺省值本身合理（本仓的客户端坐在请求关键路径上，比 SDK 的缺省紧得多） | 缺省不动 |
| 可配 | openai-node：client 级 `timeout` + 逐请求覆盖（一手） | 只有代码级的逐调用覆盖（`with_timeout_secs`），运维改不了 | 有 | T0：client 级配置键；`with_timeout_secs` 继续当逐调用覆盖 |
| 非法值 | SDK 的 `timeout` 没有下限约定（`0` 传给 fetch 的 `AbortSignal.timeout(0)` 是立即超时——推断，没取到实现源码） | 不适用 | — | 本仓拒绝 `0`（Ruling R-42-1）：调用必须会结束 |
| 重试 | openai-node：超时的请求缺省重试两次、`maxRetries` 可配（一手） | 没有自动重试，调用方自己降级 | 不在这一批的题上 | — |
| 批任务报告 | 批处理 / 工作流系统的任务报告通常分「成功 / 失败 / 跳过」三类（推断：没取页） | 回填报告只有成功与失败 | 跳过不可见 | T2：`skipped`；另给 `stale` 让「本轮扫到多少掉队行」可读 |
| 保存配置不冲掉界面没画的字段 | 通用做法是界面不发的键服务器沿用（推断） | 槽内只有 `api_key` 与重排槽两个键沿用，新键默认会被整槽覆盖冲掉 | 有 | T1：`timeout_secs` 键不在 = 沿用（Ruling R-42-4） |
| 启动时拒绝非法配置 | 常见做法是启动即拒、不带着坏配置跑（推断） | `timeout_secs` 这类值只在构造点拦，serve 里会被吞成能力关闭 | 有 | T1：`validate_llm_timeouts` |

## 六、门与审查链

按 12-29 清账口径收，这里不成文。读数在清账台账 `2026-12-29-followup-clearing-ledger.md` 的对应行，原件在不入库的控制目录 `/tmp/lt-n42-ctrl/`。

**订正两处（收笔时）**

- 状态行原写「超时可配不在任何后续账里」不准：批 N 十六级规格 §七-i、批 N 十八级规格 §七-b 各记了一次「嵌入调用超时不可配」（清账普查 #145 / #152）；本批五槽位的 `timeout_secs` 把它们一并关掉。
- 事实 9 的计数偏低——落笔时的扫描漏了带路径限定的字面量（`lingtai_llm::ChatCfg {` 一类）。以最终树为准（Ruling R-42-14）：`timeout_secs: None` 的字面量 74 处 / 30 个文件——example 1 处、测试模块与 `tests/` 下 73 处、生产 0 处（`complete_reranker` 里 T0 先补的那一处由 T1 换成三态解析）。

## 七、后续账

1. **CLI 摘要行与 `/metrics` 计数**（批 N 十九级规格 §七-2 的另一半）：`lingtai embed backfill` 的摘要行（`embed.done` / `embed.force_done`，占位 n / s / m / k）不带这两个数；`/metrics` 没有跨轮累计的回填计数。要做的话是 `crates/lingtai-cli/src/cli/commands/embed.rs` 的摘要与 locales、`crates/lingtai-server/src/metrics.rs` 的计数器。
2. **内部预算与配置键取小**（Ruling R-42-3 的另一半）：判定 15 / 抽取 30 / 查询改写 10 / 探测 15 四处改成「`min(配置, 预算)`」；评测的 300 是放宽，保持覆盖语义。
3. **设置页的 `timeout_secs` 表单字段**（Ruling R-42-6）：`static/js/settings.js` 五个槽位各一个数字输入 + i18n；要配浏览器级断言。
4. **会话段的条件写跳过没有断言盖住**（§四-2 的「已知存活」）：要补就写「段行在嵌入期间被重采或清理」的扣住用例（夹具同 `rollback_reembed.rs` 的 `TextEmbeddings`）。
5. **`run.rs` 的接线没有断言盖住**（与既有四道启动校验同形，事实 3）：要补就得有「带坏配置起 serve、断言退出码与非零输出」的用例。
6. **批 N 十九级规格 §七 的其余小项顺延**：§七-5（哈希不记嵌入模型）、§七-6（毒行无退避）、§七-7（回填并发不认领行）、§七-9（`memory_ids_after` 每页从头扫索引）、§七-17（`fresh_db` 残库不跨进程清）、§七-19（交错用例的 PG 臂无单独变异）、§七-20（`new_ulid` 同毫秒随机序）。——2026-12-29 起这几条进清账台账的 ② / ⑦ 组（#160 / #161 / #162 / #164、#172、#174 / #175），做完与否以台账为准。
7. **记档不排**：批 N 二十二级规格 §七-6「导出 / 导入迁库丢版本链」——对码核过不成立：导出（`crates/lingtai-server/src/api/export.rs`）只有人读的 Markdown 与 zip，唯一的导入面是 `lingtai session ingest --import`（会话转录），没有「导入导出件」的路径，无从丢版本链。
8. **普查件的一处误判**（不入库的 `/tmp/lt-n42-ctrl/survey-items.md`，留档不回改）：批 N 十一级规格 §七-7「批量确认产品面」被归成「可排」，其实已由批 N 十二级做掉（那一批的标题就是它）。清账台账 #89 记「已做」并回标到批 N 十一级规格 §七-7（核实：`rev.batch.proposal.edit` / `rev.batch.proposal.deprecate` 分报，`rev.batch.pinned.names` 点名被排除的行）。
9. **下一批的候选**（全仓后续账普查的可排 84 条里）：hook 投递欠账四条（`docs/specs/2026-12-12-code-audit-fixes.md` §十二：饿死 / 图片熔断 / 观测 / `free_port` 竞态——最后一条对码核过已有换号重试，范围要重核）；`crates/lingtai-cli/src/cli/commands/generate.rs`（2317 行）与 `crates/lingtai-server/static/js/i18n.js`（2140 行）超 2000 行硬上限的拆分；WebUI 请求层与写动作忙碌态一族；kind 卫生两条。——2026-12-29 起由清账台账接手（分组 ① / ④ / ⑥ 等），这一条不再单独跟。
