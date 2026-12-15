# 奥卡姆批 I：entity 读数做实（评测批）实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 按 spec 预登记设计取三面读数（I-A 人审 / I-B 双臂增益 / I-C 成本），按判定矩阵落裁定——eval 加 additive 图臂与判分端点分离，产品代码零改动。

**Architecture:** Task 1 是唯一代码任务（eval 评测面：`--qa-context-graph` 旗 + judge 端点分离 env + 报告 additive 键）；Task 2–4 是控制者运行的仪器编排（语料构建 → 真模型双臂矩阵 → 人审），脚本落 `/tmp/lt-occam-i-ctrl/`；Task 5 读数落档与收口。

**Tech Stack:** Rust（lingtai-cli eval 模块）、bash + python3 编排脚本、真实 LLM 端点（本地 omlx Qwen3.6-35B 抽取/生成 + 代理 judge）。

**Spec:** `docs/specs/2026-12-16-occam-i-entity-readings.md`（提交 `b343d918`）——计划从 spec 立论，执行者两份都读。

## Global Constraints

- 分支 `occam-i-entity-readings`（工作树 `/private/tmp/lt-occam2-wt`，缓存 `CARGO_TARGET_DIR=/private/tmp/lt-occam2-target`）；git 一律 `git -C /private/tmp/lt-occam2-wt`，不设 `GIT_DIR`；提交后核对分支/父提交/status；提交不带署名尾注、消息中文。
- 环境前缀：`export PATH="/opt/homebrew/opt/libpq/bin:/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"`；cargo 前 `export CARGO_INCREMENTAL=0 CARGO_TARGET_DIR=/private/tmp/lt-occam2-target`；`/usr/bin/grep`、`/usr/bin/python3 -I`。
- 代理地址与令牌只从环境变量读进脚本、只写 0600 临时配置，绝不回显到输出/聊天/日志。
- 注释中文、rustdoc ≤3 行、无里程碑编号与流程词；生产文件 <2000 行；用户可见文案双语（本批无新 UI 文案）。
- 产品代码零改动（entity.rs / graph_hits / 配置键 / 五件消费面 / 51 测试全不动）；代码只动 `crates/lingtai-cli/src/cli/commands/eval/` 与 `cli/args.rs` 的 eval 旗区。
- 真模型跑前在对话里报估时与费用（spec §五）；判定矩阵与通过线跑前定死（R-I-3）。
- 实现者不提交（控制者审后提交）；每任务独立任务审查；裁定记 `Ruling: <决定> — <理由> — <错了的代价>`。

## 已核事实（计划断言的全部依据，行号对 `1b28e39b`）

- QA 主路检索传 `scope=None`（mod.rs:638/656）；`graph_hits_anchor(None) → None → 恒空图`（hits.rs:65-71）——图臂必须逐 personal scope 另行取数。
- 语料 scope 集 `SCOPES = ["team:eng", "personal:eval", "team:qa", "personal:beta"]`（dataset.rs:15）；entity pass 扫描集 = `personal:<X> ↔ owner X` 恒等双射的 active 记忆（entity.rs:5-14）——两个 personal scope 都会有图，team 恒空。
- REST add 无 confidence → confidence 0.5、status **active**（2026-12-16 实证探针：POST 后 GET 回读 active）——播种语料可被 entity pass 扫到；检索面 None 过滤 = Active|Pending 都可见（engine.rs:1589）。
- `/api/search` 响应带 additive `graph_hits` 键（search.rs:353-391，`{src_name, predicate, dst_name, source_memory_id, src_status}`——lingtai-mcp lib.rs:130）；`/api/entities` 响应 `{total, items}`（entities.rs:196）；`/metrics` Prometheus 面（M98，auth 前，`[server] metrics_enabled` 缺省 true），entity tokens 计数器 `lingtai_dream_llm_tokens_total{pass="entity",direction=...}`（common.rs:81-88）。
- eval 播种经 REST add 并发 8 路（seeding.rs:25-60）；`--data-dir` 持久库跑完不删、seed-map 复用（mod.rs:1159-1173）；dream 调度键 `[dream] schedule_secs`（testing §2.6 在用）；`LINGTAI_EVAL_EXTRA_TOML` 原样追加进 eval serve 配置（serve_infra.rs:44）。
- QA 上下文拼接点 mod.rs:720-734（mem_ctx + tr_ctx 的 match）；judge 调用 mod.rs:748-756；QaChat 构造 mod.rs:186-230；报告构造 mod.rs:1038-1058（`bootstrap_context: chat.bootstrap_context.then_some(true)` 先例）；qa.rs 纯函数先例（`qa_context`/`parse_judge_form`）；报告键先例 report.rs:199-204。
- devqa = synth 套件 `--suite synth-zh-<N>`（dataset.rs:120-128，10..=1000）；§2.5 双臂是全混合形态（embedding 在，testing.md:406）；judge 分离是 §2.5 自记的 strengthening path（testing.md:420）。

---

### Task 1: eval 图臂 + 判分端点分离（唯一代码任务）

**Files:**
- Modify: `crates/lingtai-cli/src/cli/args.rs`（qa 旗区，~:596 `qa_bootstrap_context` 后）
- Modify: `crates/lingtai-cli/src/cli/commands/eval/qa.rs`（新常量无需；新结构体 + 两函数 + QaChat 两字段）
- Modify: `crates/lingtai-cli/src/cli/commands/eval/mod.rs`（QaChat 构造 :186-230、QA 循环拼接 :699-734、judge 调用 :748-756、报告构造 :1038-1058）
- Modify: `crates/lingtai-cli/src/cli/commands/eval/report.rs`（QaJudgeMetrics 加 `context_graph` 键）
- Test: `crates/lingtai-cli/src/cli/commands/eval/tests/qa.rs`（纯函数测试，随文件既有风格）

**Interfaces:**
- Consumes: `lingtai_mcp::GraphHitDto`（pub，字段 src_name/predicate/dst_name/source_memory_id/src_status）；`lingtai_llm::http::lingtai_client()`（seeding.rs:192 先例）；`super::dataset::SCOPES`。
- Produces: `pub(super) context_graph: bool` 与 `pub(super) judge_client: Option<ChatClient>`（QaChat 新字段——mod.rs 构造点与 QA 循环消费）；`pub(super) async fn fetch_graph_hits(&RestBackend, &str) -> Result<Vec<GraphHitDto>>`；`pub(super) fn qa_context_graph_block(&[GraphHitDto]) -> String`；报告键 `qa_judge.context_graph`；env `LINGTAI_EVAL_JUDGE_TOML`。

- [ ] **Step 1: 写失败测试**（tests/qa.rs，随文件既有 use/模块风格；渲染纯函数两断言：逐行 `src -pred-> dst`、`\n` 连接、空集空串）

```rust
/// graph_hits 块渲染（--qa-context-graph）：逐行 `src -谓词-> dst`、
/// 块内换行连接、空集空串。
#[test]
fn qa_context_graph_block_renders_lines() {
    use lingtai_mcp::GraphHitDto;
    let mk = |s: &str, p: &str, d: &str| GraphHitDto {
        src_name: s.into(),
        predicate: p.into(),
        dst_name: d.into(),
        source_memory_id: "m1".into(),
        src_status: "active".into(),
    };
    let hits = vec![mk("Alice", "joins", "team"), mk("Bob", "reviews", "PR")];
    assert_eq!(
        qa_context_graph_block(&hits),
        "Alice -joins-> team\nBob -reviews-> PR"
    );
    assert_eq!(qa_context_graph_block(&[]), "");
}
```

- [ ] **Step 2: 跑测试确认失败**——`cargo test -p lingtai-cli --bin lingtai qa_context_graph_block`，预期编译错（函数未定义）。
- [ ] **Step 3: 实现**——五处落点（全部实码，照抄）：

① args.rs `qa_bootstrap_context` 字段后加：

```rust
    /// QA 上下文实体图臂：--qa-judge 的生成上下文在 title+body（与
    /// transcript 块）之后追加 graph_hits 三元组文本（`实体 -谓词-> 实体`，
    /// 逐 personal scope 锚定取数——serve 需 `[dream.entity_graph]`
    /// enabled 且库有实体行）；臂间唯一差异 = 该块之有无；检索打分
    /// （r@k/MRR）不受影响；报告 qa_judge 块加 context_graph: true 键；
    /// 仅 --qa-judge 开时生效，缺省关 = 零漂移（零新增 REST 调用、报告
    /// 零新键）
    #[arg(long)]
    pub qa_context_graph: bool,
```

② qa.rs 文件尾（`qa_context_transcripts` 后）加两函数 + 响应视图；QaChat 结构体（`transcript_ctx_budget` 字段后）加两字段：

```rust
/// graph_hits 取数响应的 eval 侧视图（只取 additive `graph_hits` 键；
/// 键缺席 = 空集——`[dream.entity_graph]` 关 / scope 无锚 / 无匹配 /
/// 存储错丢块四形态同形，`serde(default)` 容忍）。
#[derive(serde::Deserialize)]
struct GraphOnlyResponse {
    #[serde(default)]
    graph_hits: Vec<lingtai_mcp::GraphHitDto>,
}

/// `--qa-context-graph` 的 graph_hits 取数：逐 personal scope 锚定
/// （graph_hits 的锚定单点只认精确 personal scope——语料两个 personal
/// scope 各取一路，team scope 恒空图不取）。limit=1：hits 与本臂无关
/// （图块只消费 additive 键），最小化检索开销。失败硬中断：与 QA 链
/// chat 失败同口径（eval 自起 serve，静默吞掉反而掩盖回归）。只进 QA
/// 生成链，不进检索打分。
pub(super) async fn fetch_graph_hits(
    backend: &RestBackend,
    query: &str,
) -> Result<Vec<lingtai_mcp::GraphHitDto>> {
    let client = lingtai_llm::http::lingtai_client()
        .build()
        .context("构造 graph_hits 取数客户端")?;
    let mut all = Vec::new();
    for scope in super::dataset::SCOPES
        .iter()
        .filter(|s| s.starts_with("personal:"))
    {
        let mut url = backend.base.join("/api/search").context("join /api/search")?;
        {
            let mut q = url.query_pairs_mut();
            q.append_pair("q", query);
            q.append_pair("scope", scope);
            q.append_pair("limit", "1");
        }
        let resp: GraphOnlyResponse = client
            .get(url)
            .send()
            .await
            .with_context(|| format!("graph_hits 取数失败（scope {scope:?}, query {query:?}）"))?
            .error_for_status()
            .with_context(|| format!("graph_hits 取数非 2xx（scope {scope:?}）"))?
            .json()
            .await
            .with_context(|| format!("graph_hits 取数解码失败（scope {scope:?}）"))?;
        all.extend(resp.graph_hits);
    }
    Ok(all)
}

/// graph_hits 块渲染（纯函数供测试锁）：`实体 -谓词-> 实体` 逐行，
/// 块内换行连接——独立上下文块的证据形态（不融合不重排，与 serve 面
/// graph_hits 的独立块语义一致）。
pub(super) fn qa_context_graph_block(hits: &[lingtai_mcp::GraphHitDto]) -> String {
    hits.iter()
        .map(|g| format!("{} -{}-> {}", g.src_name, g.predicate, g.dst_name))
        .collect::<Vec<_>>()
        .join("\n")
}
```

QaChat 加字段（`transcript_ctx_budget: usize` 之后）：

```rust
    /// `--qa-context-graph`：开 = QA 生成上下文在 hits/transcript 块后
    /// 追加 graph_hits 三元组文本（[`fetch_graph_hits`] 逐 personal
    /// scope 取数 + [`qa_context_graph_block`] 渲染）；关 = 零新增
    /// REST 调用，零漂移。
    pub(super) context_graph: bool,
    /// 判分端点分离（读数仪器面）：`LINGTAI_EVAL_JUDGE_TOML` 给出时 =
    /// 独立 judge 客户端（生成沿主客户端——同模型偏差分离）；缺席 =
    /// None，judge 沿主客户端（零漂移）。
    pub(super) judge_client: Option<lingtai_llm::ChatClient>,
```

（qa.rs 顶部 use 增补按编译器提示补齐。）

③ mod.rs QaChat 构造点（:186 `let qa = if qa_judge {` 块内）：`let cfg = qa_chat_cfg(&extra)?;` 之后加 judge 分离解析；字段初始化区（`bootstrap_context: qa_bootstrap_context,` 后）加两行；`judge_model: cfg.model,` 改为分离感知：

```rust
        // 判分端点分离（读数仪器面）：LINGTAI_EVAL_JUDGE_TOML 给出
        // [llm.chat] 段时构造独立 judge 客户端；缺席 = 同主客户端
        //（零漂移）。坏 TOML 早失败（与主配置同口径）。
        let judge_extra = std::env::var("LINGTAI_EVAL_JUDGE_TOML").unwrap_or_default();
        let judge_cfg = if judge_extra.trim().is_empty() {
            None
        } else {
            Some(qa_chat_cfg(&judge_extra).context(
                "解析 LINGTAI_EVAL_JUDGE_TOML 失败（判分端点分离——需 [llm.chat] 段）",
            )?)
        };
```

字段区：

```rust
            // --qa-context-graph：同族随 QA 链携带（qa 关时闲置）
            context_graph: qa_context_graph,
            // 判分端点分离（LINGTAI_EVAL_JUDGE_TOML；缺席 = None 沿主客户端）
            judge_client: judge_cfg
                .as_ref()
                .map(lingtai_llm::ChatClient::new)
                .transpose()
                .context("构造 judge 分离客户端失败（LINGTAI_EVAL_JUDGE_TOML）")?,
```

`judge_model` 行替换为（报告溯源反映实际判分端点）：

```rust
            judge_model: judge_cfg
                .as_ref()
                .map(|c| c.model.clone())
                .unwrap_or_else(|| cfg.model.clone()),
```

④ mod.rs QA 循环：`let window: &[MemoryDto] = ...;` 之后、`let sweep_vals` 之前加每查询一次的图块取数；`let ctx = match (...)` 改为先组再追加：

```rust
                // --qa-context-graph：逐 personal scope 取 graph_hits
                //（每查询一次，k-sweep 各 k 复用同一块——臂间唯一差异
                // = 该块之有无）；失败硬中断（与 bootstrap 路同口径）
                let graph_block = if chat.context_graph {
                    qa_context_graph_block(&fetch_graph_hits(backend, &c.query).await?)
                } else {
                    String::new()
                };
```

ctx 构造替换（原 match 四臂不动，只把绑定变 mut 并在末尾追加图块）：

```rust
                    let mut ctx = match (mem_ctx.is_empty(), tr_ctx.is_empty()) {
                        (true, true) => String::new(),
                        (true, false) => tr_ctx,
                        (false, true) => mem_ctx,
                        (false, false) => format!("{mem_ctx}\n---\n{tr_ctx}"),
                    };
                    // graph_hits 独立上下文块追加在末位（非空才接 ---
                    // 分隔——空块零漂移）
                    if !graph_block.is_empty() {
                        if ctx.is_empty() {
                            ctx = graph_block;
                        } else {
                            ctx = format!("{ctx}\n---\n{graph_block}");
                        }
                    }
```

judge 调用（:748 `let verdict = chat.client.complete(...)`）换客户端选择：

```rust
                        // 判分端点分离：LINGTAI_EVAL_JUDGE_TOML 配置时
                        // judge 走独立客户端（同模型偏差分离），缺席沿主客户端
                        let judge = chat.judge_client.as_ref().unwrap_or(&chat.client);
                        let verdict = judge
                            .complete(
                                JUDGE_SYSTEM_PROMPT,
                                &judge_user(&c.query, gold, &generated),
                                JUDGE_MAX_TOKENS,
                            )
                            .await
                            .with_context(|| format!("judge 打分失败（query {:?}）", c.query))?;
```

⑤ mod.rs 报告构造（:1058 `bootstrap_context: chat.bootstrap_context.then_some(true),` 后）加：

```rust
            context_graph: chat.context_graph.then_some(true),
```

report.rs QaJudgeMetrics（`bootstrap_context` 字段后）加：

```rust
    /// `--qa-context-graph` 溯源键：开 = QA 生成上下文追加了 graph_hits
    /// 三元组文本（entity 读数批的 graph 臂）；旗标关 = 键不出现
    /// （报告逐字节零漂移）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) context_graph: Option<bool>,
```

（`judge_form`/`context_sweep` 等其余字段构造不动——新增字段落点在既有初始化列表内，编译器排齐。）

- [ ] **Step 4: 跑测试与静态门**——`cargo test -p lingtai-cli --bin lingtai`（全 bin 测试含 eval 面全绿）；`cargo clippy -p lingtai-cli --all-targets -- -D warnings`；`cargo fmt --all -- --check`（若 fmt 报格式，跑 `cargo fmt --all` 后复检）。
- [ ] **Step 5: 控制者审查后提交**——实现者不提交；报告落 `/tmp/lt-occam-i-ctrl/task-1-report.md`。

---

### Task 2: 仪器编排脚本 + 冒烟（控制者执行，真模型小额）

> **2026-12-16 修订（spec `278f53bf`）**：冒烟实证 synth 语料不可用（无 answer、39 记忆仅 7 关系），语料转向 LoCoMo locomo10 母库（裁定 R-I-5/R-I-6）——本任务实际形态 = `corpus-locomo.sh`（pipeline 播种 299 段 → dream 双稳态探针 6 小时上限）+ `subsample.py`（1973 题 → 801 题分类保比例）+ synth 冒烟（保留为仪器验证记录）。

**Files:**
- Create: `/tmp/lt-occam-i-ctrl/corpus.sh`（三阶段：播种 → dream 收敛 → 探针）
- Create: `/tmp/lt-occam-i-ctrl/arms.sh`（臂复制 + 双臂 eval 跑数）
- Create: `/tmp/lt-occam-i-ctrl/read-pair.py`（读报告对：accuracy 差、逐题翻转清单）

**Interfaces:**
- Consumes: Task 1 的 `--qa-context-graph` 旗与 `LINGTAI_EVAL_JUDGE_TOML`；`/api/entities` `{total}`、`/metrics` 计数器、`--data-dir` 持久库。
- Produces: 冒烟读数一份（synth-zh-30 单种子双臂）+ 仪器可行性结论；估时校准点。

- [ ] **Step 1: 写 corpus.sh**——参数 `<suite-N> <seed> <lib-dir>`；阶段 A：eval `--suite synth-zh-<N> --seed <S> --data-dir <lib> --k 5`，EXTRA_TOML 只含 `[llm.embedding]`（无 chat——播种期不起 dream）；阶段 B：落独立 dream 配置（sqlite 同 `<lib>`、`[llm.chat]`=抽取端点、`[llm.embedding]`、`[dream] schedule_secs = 5`、`[dream.entity_graph] enabled = true`）起独立 serve，轮询 `GET /api/entities?limit=1` 的 `total` 每 30s 一次，连续两次相等且 >0 判收敛（超时 40 分钟判失败），收敛后 `curl /metrics` 存 `<lib>-metrics.txt`，SIGTERM 关停；阶段 C：`GET /api/stats` 存库实况。LLM 端点与 key 一律从环境变量读（`LT_I_CHAT_TOML` / `LT_I_EMBED_TOML` 形态的 0600 文件或 env），输出不回显。
- [ ] **Step 2: 写 arms.sh**——参数 `<lib> <suite-N> <seed> <tag>`；`cp -R <lib> <lib>-<tag>-{control,graph}` 两份；EXTRA_TOML（chat=生成端点 + embedding + `[dream.entity_graph] enabled = true` + `[dream] schedule_secs = 3600`）跑两臂：control `--qa-judge --qa-per-query`、graph 加 `--qa-context-graph`；`LINGTAI_EVAL_JUDGE_TOML` 指向判分端点；`--json` 各存 `<tag>-{control,graph}.json`。
- [ ] **Step 3: 写 read-pair.py**——输入两臂 JSON：总 accuracy、逐题（per_query 按 idx join）翻转三清单（control=0→graph=1 / 反向 / 不变计数），graph 臂报告的 `context_graph` 键在场断言。
- [ ] **Step 4: 冒烟**——`corpus.sh 30 7 /tmp/lt-occam-i-ctrl/smoke-lib` + `arms.sh ...`（synth-zh-30：语料约百条、抽取约 3-5 分钟、双臂各 30 题）；跑前在对话里报小额估时。检查点：entity total > 0、graph 臂 `context_graph: true` 键在、control 臂报告无该键、读数管道通。
- [ ] **Step 5: 仪器结论入账本**——冒烟读数与校准后的全矩阵估时写 `/tmp/lt-occam-i-ctrl/journal.md`。

---

### Task 3: I-B 全矩阵 + I-C 成本（控制者执行，真模型）

> **2026-12-16 修订（spec `278f53bf`）**：矩阵 = 母库副本 × 双臂 × 3 重跑（tag r1/r2/r3），题集 801 题；I-C 读数自母库单进程 metrics（encode/entity 分 pass 账）。

**Files:**
- Create: `/tmp/lt-occam-i-ctrl/matrix.sh`（3 种子 × {corpus, arms} 编排 + 汇总）
- Create: `/tmp/lt-occam-i-ctrl/aggregate.py`（判定矩阵计算器）

- [ ] **Step 1: 跑前报估时与费用**（spec §五）——冒烟校准后的数字进对话，等确认口径（常设指令下自行开工，但数字先落对话）。
- [ ] **Step 2: 跑矩阵**——种子 {7, 17, 27} × synth-zh-218：每种子 corpus.sh（I-C 读数随收：`lingtai_dream_llm_tokens_total{pass="entity"}` prompt/completion、判同调用数自 events `dream.entity` 计数键、级②命中占比自事件 11 键）+ arms.sh；六份报告 JSON + 三份 metrics 落 ctrl 目录。
- [ ] **Step 3: aggregate.py 判定**——预登记通过线（spec §3.2）：逐种子差全同号且均值 ≥ +3.2pp 过线；B 类找回清单（control=0→graph=1 翻转题 + 该题 graph 块三元组）输出供 Task 4 前人工裁决 ≥2 条全 miss 找回；I-C 三行读数（首扫 tokens、逐记忆调用数、判同收敛）。
- [ ] **Step 4: 读数入 journal.md**——全部数字由脚本产出（防返工规约：进文档的读数做成脚本并真实干跑）。

---

### Task 4: I-A 人审（控制者执行，模型人审）

**Files:**
- Create: `/tmp/lt-occam-i-ctrl/sample-audit.py`（分层抽样 + 盲序工作单）
- Create: `/tmp/lt-occam-i-ctrl/audit-verdicts.jsonl`（逐条判定留档）
- Create: `/tmp/lt-occam-i-ctrl/audit-aggregate.py`（准确率与错误类型聚合）

- [ ] **Step 1: 抽样**——seed 7 收敛库起只读 serve（无 chat 配置）：canonical 实体按度数分层抽 ≥60（`/api/entities` 列表 + 关联计数），关系按 predicate 长尾分层抽 ≥60（`/api/entities/:id` 或邻域面取三元组）；盲序（随机序、不带计数与置信）工作单逐条带 source_memory_id 对应记忆原文（`GET /api/memories/:id`）。
- [ ] **Step 2: 逐条判定**——实体判「名规范/类型恰当」、三元组判「关系被原文支持」，二元判 + 错误类型（幻觉/过泛/类型错/关系曲解）；判定写 verdicts.jsonl。
- [ ] **Step 3: 聚合**——实体/关系准确率各一（M47 门 ≥80%）；错误类型分布；与 archive n=20 点估计（85%）对照。

---

### Task 5: 读数落档与收口（控制者执行）

**Files:**
- Modify: `docs/testing.md` + `docs/testing.zh-CN.md`（新 §2.9 两语：三面读数 + 仪器 + 局限）
- Modify: `docs/architecture.md`（§7.5/§7.6 entity 段补读数指针一行）
- Modify: `docs/specs/2026-12-16-occam-i-entity-readings.md`（§八收口记档 + 状态行）
- Modify: 队列 `.superpowers/sdd/2026-12-13-occam-run/queue.md` 批 I 行、账本 progress.md、记忆 `continuous-todo-run-2026-12-13.md`

- [ ] **Step 1: testing §2.9 两语**——数字只抄 aggregate.py/audit-aggregate.py 输出；仪器段（模型、种子、库形态、judge 分离）与局限段（模型人审、合成语料、personal-only）。
- [ ] **Step 2: 判定矩阵裁定落档**——按 spec §六矩阵落裁定（读数弱 → 维持可选记弱价值或退役建议；读数强 → 保留可选记档）——裁定进 spec §八与 testing §2.9。
- [ ] **Step 3: 全量门 + 验收**（本批产品代码零改动，门防意外）：`scripts/test-all.sh` 包装排队（LDAP 闸门当闸门用）、`scripts/accept-m3.sh`。
- [ ] **Step 4: 收口提交**——spec §八、队列、账本终态；停在合并确认点（合并顺序 B → C → D → E → F → G → D′ → H → I）。

---

## Self-Review

1. **Spec 覆盖**：I-A→Task 4、I-B→Tasks 2-3（含 judge 分离与 B 类找回）、I-C→Task 3 Step 2、判定矩阵→Task 5 Step 2、文档联动→Task 5 Step 1、非目标（产品代码零改动）→Task 1 边界。无缺。
2. **占位符扫描**：Task 1 五处落点全实码；Tasks 2-4 是仪器脚本任务（脚本本体由控制者按步骤规格现场写——行为门先例形态，非实现者简报），步骤规格含全部参数与判定线。无 TBD。
3. **类型一致性**：`GraphHitDto` 字段名与 lib.rs:130-136 逐一核对；`qa_context_graph_block` 签名在测试与实现一致；QaChat 两字段构造点与消费点同名；报告键 `context_graph` 与 `bootstrap_context` 同形态。
4. **行号时效**：全部行号对 `1b28e39b` 亲核（2026-12-16）；Task 1 落点若因实现漂移，以锚文本（函数名/字段名）为准。

