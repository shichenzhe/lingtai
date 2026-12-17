# 批 K：压缩边界联动 dream（bench-k-compact-wake）

> 状态：实施完成、四门读数已取；**2026-12-17 随批 L 合入本地 main**（合并提交 `aeda4b12`，未推送；合入记档见 §八「合入记档」）。基线 main `741cff77`，分支 `bench-k-compact-wake`，工作树 `/private/tmp/lt-bench-k-wt`；执行轨迹、改判与门读数见 §八。
> 来源：letta-code 第二轮对比的两条真差距之一。姊妹批：批 L（置顶记忆档，叠放于本批尖端）。

## 一、事实（开工前核实；行号对 `741cff77`）

**P1 承重前提——会话记录在压缩后只追加（实测）**

- 无头 `claude -p` 两轮（v2.1.337，`CLAUDE_CODE_AUTO_COMPACT_WINDOW=100000`），PreCompact / SessionEnd 各留快照：turn1 压缩时 563,828 字节 ⊂ 结束时 870,559 字节；turn2 870,559 ⊂ 1,437,711——**逐字节前缀**；`-c` 续接同一 `session_id` 与同一 `transcript_path`，跨进程也逐字节相同。
- 抽样 8 个经历过压缩的真实长会话：压缩边界之前 `tool_result` 空内容 0 个、真实工具结果文本 36 万～96 万字符——压缩不清旧内容。
- 适配器（`crates/lingtai-ingest/src/adapters/claude_code.rs:61-112`）只取 `type ∈ {user, assistant}` 且带 `timestamp` 的行；窗边界只取决于此前消息、段内容纯拼接（`extract.rs:198-278`）。⇒ 压缩时采 + 结束时再采 = `Growth` / `Unchanged`（`crates/lingtai-store/src/backend/rows.rs:297-321`），不触发 Rewrite 软失效。
- PreCompact 的 stdin 实测键：`session_id` / `transcript_path` / `cwd` / `prompt_id` / `hook_event_name` / `trigger`（`manual` | `auto`）/ `custom_instructions`；PreCompact 阻塞压缩（官方 hooks 文档）。

**采集链路**

- `integrations/claude-code/hooks/precompact.sh`（34 行）：L21 `input=$(cat)` 读走后丢弃；L22 `command -v lingtai`；L23-24 取索引；L25-33 拼装、9500 自截、输出。stdout 即压缩摘要指令。`session-end.sh:12` 是 `lingtai session flush --enqueue >/dev/null 2>&1`。
- `crates/lingtai-cli/src/cli/args.rs:97-120` `SessionCommand::Flush`；`main.rs:86-106` 接线。
- `crates/lingtai-cli/src/cli/commands/session/flush.rs`：`PendingRecord`（L24-47）；`record_name` = 路径 SHA-256 前 32 位（L67-71），同路径登记**整体覆盖**（L185-192）；`record_from_hook_input`（L445-476）；`execute` 的 `--enqueue` 路径（L1136-1169：读 stdin → 登记 → 封顶检查 → 起脱离投递进程；不读会话文件、不碰网络）；`prepare`（L622-669：`read_settled` → 解析 → 可选图片描述（总时限 120 秒，超时留占位）→ 切段）；`post_segments`（L588-607，逐段 POST `/api/capture`；两个调用点 L781、L870）；`handle`（L849-918，`Disposition::Delivered(0)` = 没发过请求、不计送达，见 L1061-1066）。
- 图片描述缓存 `~/.lingtai/imgcache`（`ingest.rs:98-120`，按原图 sha256）；`backfill_session_images` 返回（耗时, 成功数, 失败数），缓存命中计入成功（`lingtai-ingest/src/vision.rs:303-`）。
- 服务端入口 `crates/lingtai-server/src/api/memories.rs:949-975`：`capture` → 门 → `transcript_write_owner` → `lingtai_mcp::direct::capture_event`（`crates/lingtai-mcp/src/direct.rs:393-428`；`TranscriptPayload` 无 `deny_unknown_fields`——`at` / `untrusted` 是加法键先例）。

**dream 调度**

- `crates/lingtai-server/src/sched.rs:35-61` `spawn_tick_loop`：ticker + `MissedTickBehavior::Skip`，无唤醒通道。`dream_sched.rs:149-255` 在 `schedule_secs == 0` 时不进循环；`dream_tick`（L262-546）六 pass 表驱动、稳态安静（全零报告不落事件、不出 info 日志）。
- `ServerRole`（`config.rs:476-506`）：`api` 角色不跑调度器、不持守卫锁——**唤醒必须跨进程**。
- `dream_state` 契约（`crates/lingtai-store/src/backend/trait_def.rs:499-511`）含 `take_dream_state`：单语句原子取走，双后端等价有测试（`dual_tests/stats_cache.rs:165`）。门面 `Lingtai { pub store: Arc<dyn StoreBackend>, … }`（`facade.rs:29-30`）。

**业界对标**（官方原文 2026-12-16 核实）：Letta Code 的反思触发器三档 Off / Step count / Compaction event（推荐）；mem0 在 `add` 调用内即抽取；Claude Code 压缩后重新读盘注入 CLAUDE.md。共识：事件驱动提炼是主流，周期批是兜底、不该是唯一触发。

## 二、目标与非目标

**目标**

1. 压缩边界（PreCompact，`manual` 与 `auto`）把当前会话登记进待发队列——长会话的原文在会话结束前就沉淀，不等 SessionEnd。
2. 压缩标记的采集在 serve 落库后唤醒 dream，下一轮提炼在秒级跟上；api / worker 分角色部署下同样成立。
3. hook 任何失败不影响索引注入与压缩；新旧版本混用安全；零新配置键。

**非目标**

- 不改切段、三态判定、软失效语义与 encode 的 prompt / 批量。
- 不挂 PostCompact（见 R-K-1）；不做 run 行的触发源展示、不加事件种类（R-K-12）。
- 不做逐 owner 唤醒；不做 Claude Code 之外客户端的压缩 hook。
- 不改 `session-end.sh` / `session-start.sh` / `CLAUDE-memory.md`；不动存储 schema（无迁移）。

## 三、设计

### 3.1 链路

```
PreCompact hook ──(stdin 原样)──► lingtai session flush --enqueue --compact   【毫秒级，本地】
      │                                       │ 写 spool/pending/<hash>.json（compact=true）
      ▼                                       ▼
  索引注入照常（stdout）              脱离的投递进程 session flush --drain
                                              │ 读记录 → 解析 → 脱敏 → 切段
                                              ▼
                                  逐段 POST /api/capture（payload.compact = true）
                                              │ 三态 upsert（Growth）
                                              ▼
                                  serve：落库成功 → dream_state["wk:dream"] = <ULID>
                                              │（api 角色进程写、worker 角色进程读——同库）
                                              ▼
                                  dream 循环每 5 秒 take 一次标记 → 命中：静置 8 秒 → 唤醒轮
```

### 3.2 hook：`precompact.sh`

在 `command -v lingtai` 检查之后、取索引之前插入（逐字）：

```bash
# 压缩边界登记采集：一段对话在此收口，原文此刻就该沉淀、提炼此刻就该跟上，
# 不等会话结束。只登记（毫秒级，不读会话文件、不碰网络），投递由脱离的后台
# 进程完成，见 session-end.sh；--compact 让投递的每一段带压缩标记，服务端
# 落库后唤醒 dream。失败绝不影响下面的索引注入与压缩。
printf '%s' "$input" | lingtai session flush --enqueue --compact >/dev/null 2>&1 || true
```

L21 的行尾注释改为「读走 stdin hook JSON（压缩登记时原样转交）」。登记放在取索引**之前**：索引请求走网络、可能慢或失败，登记不能被它拖累。输出全部重定向——stdout 是压缩摘要指令，不得混入。

### 3.3 CLI 登记

- `SessionCommand::Flush` 加 `compact: bool`，`#[arg(long, requires = "enqueue", conflicts_with_all = ["spawn", "drain", "status"])]`（`requires` 单挂会被 clap 的「被要求的旗标与在场旗标互斥」豁免放过，故与 `--enqueue` 同样双挂互斥），帮助文案：「与 --enqueue 连用：登记来自压缩边界（PreCompact hook），投递的每一段带压缩标记，服务端落库后唤醒 dream 提炼」。
- `PendingRecord` 加 `#[serde(default, skip_serializing_if = "std::ops::Not::not")] pub compact: bool`（旧二进制写的记录读得回）。
- `execute` 的 `--enqueue` 路径：`rec.compact = a.compact`。同路径已有待发记录时整条被新登记覆盖，压缩位也取本次登记的——压缩登记还没投递、会话就结束时，会话结束这次是照常采集的那一回，不带压缩位（原「取或」裁定经整分支终审撤回，见 R-K-11）。其余字段的覆盖语义不变（新登记不欠旧记录的账）。
- `main.rs` 接线随动。

### 3.4 投递

- `post_segments` 加 `compact: bool` 入参：为 true 时每段请求体 `payload.compact = true`（`segment_body` 的返回值上置键——`ingest.rs` 不动）；`handle` 传 `rec.compact`，旧版 outbox 转送（L781）传 false。非压缩记录的请求体逐字节不变。
- **图片描述不完整的压缩记录不投递**（R-K-9）：`prepare` 另带回「是否有图片没描述成」= 配了 vision 且（失败数 > 0 或 成功数 + 失败数 < 图片数）。`handle` 里 `rec.compact` 且该标志为真 → 删认领件、返回 `Disposition::Delivered(0)`，并打一行 warn；不清 failed/ 里的旧副本——这次什么都没送出，上次登记留下的失败提示还得由 doctor 报（终审 M-1）。理由：没描述成的图留着占位行，会话结束那次若描述成功，同一段内容就变了——会被判成改写、连带软失效。非压缩记录行为不变。

### 3.5 serve：capture 落唤醒标记

- 键常量单源 `lingtai_dream::WAKE_KEY = "wk:dream"`（`crates/lingtai-dream/src/lib.rs`；`wk:` 前缀表「唤醒」，非 owner 命名空间——用户数据抹除的 purge 不碰它）。
- `capture` handler：`compact = ev.kind == "transcript" && payload.compact == true`（严格布尔，缺键 / 其它类型 = false）。`capture_event` 返回 Ok 且 `compact` → `st.lt.store.set_dream_state(WAKE_KEY, <新 ULID>)`；写标记失败只 warn、不改响应（采集已落库，下次定时轮兜底）。debug 日志带 `wake` 与 `session_id`，供与唤醒轮日志对账。
- **每一段**带 `compact` 的采集都置标记（不区分首段末段）：长会话逐段上送可跨数秒到数十秒，唤醒轮取走标记之后才落库的段会再置一次标记，由 `min_gap` 之后的一轮补上（R-K-7）。
- `TranscriptPayload` 不动：未知键被忽略（`compact` 不进 transcripts 表，R-K-10）。

### 3.6 dream 循环：可唤醒的 tick 骨架

`sched.rs` 加 [`spawn_tick_loop`] 的变体 [`spawn_tick_loop_with_wake`]，既有 `spawn_tick_loop` 不动，其余 8 个调度器继续走它（dream 改走新变体）：

```rust
pub struct WakePoll { pub poll: Duration, pub settle: Duration, pub min_gap: Duration }  // pub：经 pub fn spawn_dream_scheduler_with_wake 进公开接口
/// 取走标记：Ok(Some(标记值)) = 取到；Ok(None) = 没有。
pub(crate) type WakeFuture<'a> = Pin<Box<dyn Future<Output = anyhow::Result<Option<String>>> + Send + 'a>>;

pub(crate) fn spawn_tick_loop_with_wake<T, P>(
    sched_name: &'static str,
    interval_secs: u64,
    wake: WakePoll,
    err_msg: &'static str,
    prologue: P,
    tick: impl for<'a> FnMut(&'a mut T, bool, Option<&'a str>) -> TickFuture<'a> + Send + 'static,
    //        ^^^^^^^^^^^ (state, first, 取到的标记值)；定时轮恒传 None
    take_wake: impl for<'a> FnMut(&'a mut T) -> WakeFuture<'a> + Send + 'static,
) -> tokio::task::JoinHandle<()>
```

循环规则（normative）：

1. 定时 ticker 与轮询 ticker 同在一个 `tokio::select!`（`biased`，定时优先）。入口处两个 ticker 的首拍都立即就绪，所以**第一个执行的轮恒是定时轮**；`first` 对第一个执行的轮为 true（定时与唤醒同理）。
2. **任何一轮开轮前都取走标记**——定时轮也取：轮内会处理全部新内容，标记没有剩余价值，免得定时轮刚跑完又来一轮冗余唤醒。取失败只 warn，轮照跑。
3. 轮询点：距上一轮开轮不足 `min_gap` → 不探测（标记留在库里，下个轮询点再看）；否则调 `take_wake`。取到 → 静置 `settle`，静置结束再取一次（吸收静置期内新到的，丢弃其值），把**第一次**取到的值交给 tick，开**唤醒轮**；没取到 → 继续；出错 → warn，继续。
4. 每轮（定时与唤醒）都给 `lingtai_scheduler_ticks_total{scheduler}` 计数（保持「ticks = 轮数」）。

`dream_sched.rs`：常量 `WAKE: WakePoll`（`poll` 5 秒 / `settle` 8 秒 / `min_gap` 60 秒，理由见 R-K-3 / R-K-6 / R-K-7；值由用例钉死）并在模块里再导出 `WakePoll`；`take_wake` = `lt.store.take_dream_state(lingtai_dream::WAKE_KEY)` 的结果；`dream_tick` 加 `wake: Option<String>` 入参（循环层把标记值转成 owned 串交给 tick）。`spawn_dream_scheduler` / `spawn_dream_scheduler_with_chat_slot` 签名不变（生产走 `WakePoll` 的常量值）；另开 `pub fn spawn_dream_scheduler_with_wake(…, wake: WakePoll)` 供集成测试传短时长。从采集落库（写标记）到开轮的最坏时延 = poll + settle = 13 秒——前提是上一轮已跑完且开轮已满一分钟；上一轮仍在跑时循环不探测，这一轮结束后 5 秒内首探；落在最小间隔内的标记等间隔一到再开（最坏 73 秒，其间若逢定时轮由定时轮取走）。

### 3.7 可观测性

- 唤醒轮开轮一行 `info`（`run_id`、`wake = <标记值>`、`session` 不在此处）：「dream 唤醒轮：压缩边界采集触发」。唤醒轮只在真有压缩采集落库时发生（至多每分钟一轮），这一行是「为什么这一轮跑了」的排障锚；其余日志沿用稳态安静。
- 新计数器 `lingtai_dream_wake_rounds_total`（无标签）。
- 不加事件种类、`GET /api/dream/runs` 的 run 行不带触发源（R-K-12）。

### 3.8 信任边界与速率

- `compact` 与 `at` / `untrusted` 同级：能调 `/api/capture` 的调用方本来就能写任意正文并在下一个定时轮触发提炼；`compact` 只是把这一轮提前。
- 唤醒轮频率上限 = 每分钟一轮（`min_gap`）+ 定时轮；Unchanged 的压缩采集也会唤醒一轮（静默、零 LLM 调用）。

### 3.9 升级与混用

hooks 经 `include_str!` 嵌入、逐字节写进 `~/.lingtai/hooks/`：**升级后须重跑 `lingtai install claude-code`**，旧 hook 不登记压缩（功能静默不生效，无副作用）。新旧混用安全：新 hook + 旧 CLI → `--compact` 是未知旗标，命令失败被 `|| true` 吸收，索引注入照常；新 CLI + 旧 serve → `compact` 键被忽略，采集照常落库、只是不唤醒。

## 四、涟漪清单（消费面普查）

| 面 | 文件 | 改动 | 验证 |
|---|---|---|---|
| hook 模板 | `integrations/claude-code/hooks/precompact.sh` | §3.2 逐字 | `install_tests.rs`：登记行在取索引之前；桩 `lingtai` 收到原样 stdin 与 `--enqueue --compact`；登记子命令失败时仍输出索引、退出 0、stderr/stdout 不混入 |
| CLI 旗标 | `crates/lingtai-cli/src/cli/args.rs`、`main.rs` | §3.3 | `args.rs` 旗标互斥测试：`--compact` 无 `--enqueue` 报错；有则通过 |
| 队列 | `…/session/flush.rs`（新测试模块 `flush_compact_tests.rs`） | §3.3 / §3.4 | 记录序列化往返；旧记录（无 `compact` 键）读回 false；同路径覆盖、压缩位取本次登记；压缩登记未出队时会话结束再登记 → 图片没描述成也照常带占位行投递；压缩记录每段请求体带 `compact`、非压缩不带；图片描述不完整不投递（`Delivered(0)`，零请求）；描述齐全照常投递；旧版 outbox 转送不带键 |
| dream 常量 | `crates/lingtai-dream/src/lib.rs` | `WAKE_KEY` | — |
| 循环骨架 | `crates/lingtai-server/src/sched.rs` | §3.6 | 单元测试（假 tick / 假 take，短时长）：取到标记即多开一轮并带上标记值；没标记不多开轮；定时轮顺手取走残留标记；`min_gap` 内不探测且标记不丢；静置期内新到的标记被吸收（只开一轮）；探测出错循环存活（各用例首轮恒为定时轮） |
| dream 接线 | `crates/lingtai-server/src/dream_sched.rs` | §3.6 / §3.7 | `tests/dream_sched.rs`：定时轮远未到时置标记 → 唤醒轮秒级开跑、水位推进、标记取走即消费、开轮 info 行带标记值；`WAKE` 生产常量值钉死 |
| capture | `crates/lingtai-server/src/api/memories.rs` | §3.5 | `tests/transcripts.rs`：带键落标记、不带键不落、非布尔不落、采集失败不落；旧调用方请求体零漂移 |
| 文档 | 见下 | — | 两语逐条 |

文档：`docs/api.md`(+zh)（`/api/capture` 的 `compact` 键、`session flush --compact`）；`architecture.md`(+zh)（dream 调度的唤醒、`lingtai_dream_wake_rounds_total`、`ticks` 语义、`wk:dream` 键）；`integrations.md`(+zh)（precompact.sh 职责变更 + 升级须重装）；`deployment.md`(+zh)（PreCompact 提及处、api/worker 分角色下的唤醒）；`testing.md`(+zh)（行为门读数）；`frozen-contracts.md`(+zh)（加法键条目）；`milestones.md`(+zh)；`docs/specs/README.md` 登记。

**明确不动**：`session-end.sh` / `session-start.sh` / `CLAUDE-memory.md`；`ingest.rs` 的 `segment_body`；`lingtai-mcp` 的 `TranscriptPayload`；存储 schema 与迁移；配置键；`static/` 与 Web 路由（**不需要浏览器级验证**）；locales 键集（无新增用户可见运行时文案——新日志走 tracing）。

## 五、验证

### 5.1 自动化

全量门 `scripts/test-all.sh`（标准入口；私有库 `lingtai_r{,pg,restore}@15436`；LDAP 容器跑前起、跑完 down；与别的会话的全量排队）。新增用例见 §四「验证」列。

### 5.2 变异核验（抽样，先确认变异成立、再确认被杀、`git checkout -- <文件>` 恢复）

| 变异 | 预期变红 |
|---|---|
| m1 handler 不置标记 | capture 集成测试的置标记正用例（唤醒集成测试不红——它直接置标记、不经 capture；两跳之间是同一个常量 `lingtai_dream::WAKE_KEY`，端到端由行为门 K-B1 / K-B2 证） |
| m2 `take_wake` 改成只读不取 | `tests/dream_sched.rs` 的「标记取走即消费」断言（`sched_tests.rs` 用的是假取标记、不红——终审更正） |
| m3 去掉图片描述不完整守卫 | 「不完整不投递」用例 |
| m4 hook 登记行挪到取索引之后 | 「登记先于取索引」用例 |

### 5.3 行为门（预登记；接线类改动须有真二进制证据）

共同装置：K 分支真二进制、每臂新库、开跑前先跑行为探针（`lingtai session flush --help` 含 `--compact`）、行为门期间不跑 cargo。桩 chat = 本地 HTTP 端点，对 `/chat/completions` 回 `{"choices":[{"message":{"role":"assistant","content":"[]"}}]}` 并记录每个请求的到达时刻。

| 门 | 问题 | 装置与读数 | 通过线 | 估时 |
|---|---|---|---|---|
| **K-B1** 压缩标记唤醒提炼（两臂配对） | 压缩标记的采集能否让 dream 在秒级开轮；无标记是否不动 | SQLite 临时库，`schedule_secs = 3600`，`audit_on_write = false`。前台 `session flush --drain` 投同一份真实会话文件的两个登记：压缩臂 `--compact`、对照臂不带。读数 Δ = 桩端点首个 chat 请求时刻 − 首个 capture 请求时刻；对照臂读 60 秒观察窗内的 chat 请求数 | 压缩臂两遍 Δ ≤ 20 秒；对照臂两遍请求数 = 0 | 约 5 分钟 |
| **K-B2** 跨进程唤醒 | api 角色收采集、worker 角色跑 dream 时是否成立 | 私有 PG 库同库两个 serve：`role = "api"`（收 capture）与 `role = "worker"`（`schedule_secs = 3600`，桩 chat）。读数同 K-B1；另看 api 进程无 `dream scheduler started` 日志 | worker 侧 Δ ≤ 20 秒，两遍；api 侧无调度日志 | 约 5 分钟 |
| **K-B3** 真实客户端真链路 + 前提复核（真模型） | 真 Claude Code 压缩能否驱动整条链；压缩时采 + 结束时再采是否不触发改写软失效 | `lingtai install claude-code` 装进隔离 HOME，指向临时 serve（真 chat 模型）。stream-json 无头会话、`CLAUDE_CODE_AUTO_COMPACT_WINDOW=100000`：消息 1 = 含若干可记事实的独白；消息 1 之后先来一轮短问答凑够两个助手响应块（不足两块时自动压缩报 `too_few_groups` 不执行，而 PreCompact 照样触发；须断言 `compact_result == success`，否则这一遍算仪器未命中）；消息 3 = 约 7 万 token 填充；消息 4 =「继续」→ 自动压缩 → PreCompact → 投递 → 唤醒 → encode。(a) 会话仍存活时 `memory_search` 能找回消息 1 的至少一条事实；(b) 结束会话 → SessionEnd 采集后（用 SIGINT；2.1.337 的流式无头会话关 stdin 不退出），`memories.invalidated` 事件里没有该会话的条目；(c) `lingtai session flush --enqueue --compact` 单独量 20 次的耗时 p50 / max | (a) 两遍各至少一条；(b) 两遍零条——**不满足即 FAIL，按 R-K-2 回退**；(c) p50 < 100 毫秒，只作读数 | 预估约 10 分钟；每遍约 30 万输入 token（代理缺省模型）+ 一轮 encode 的真模型调用（实测见 §八） |
| **K-B4** 静置期覆盖（只记读数） | 8 秒静置期能否覆盖长会话的逐段上送 | ≥ 40 段的会话文件走压缩臂，读「首段 capture 请求 → 末段 capture 请求」的跨度与唤醒轮开轮时刻；正式读数配 `[llm.embedding]`（未配嵌入时每段上送只有几毫秒，测不到 R-K-7 要覆盖的「逐段上送跨数秒到数十秒」——终审建议） | 不设通过线 | 约 3 分钟 |

K-B1、K-B2 是确定性接线，任一遍不过即 FAIL。K-B3(a) 依赖真模型产出，两遍里找回条数都记；K-B3(b) 是硬线。

## 六、裁定（决定 — 理由 — 错了的代价）

- **R-K-1 挂 PreCompact，不挂 PostCompact** — PostCompact 非阻塞且带摘要，但官方文档没标最低版本，旧客户端不触发；PreCompact 各版本在场、本仓已有这个 hook，压缩前正是「原文即将退出上下文」的时点 — PreCompact 阻塞压缩：登记必须是本地毫秒级操作（K-B3(c) 量），且不得排在取索引之后 — 若新版把 PreCompact 弃用或改语义，要再挂一处（加法）。
- **R-K-2 采集 + 唤醒，不是只唤醒** — 唤醒要有新内容可提炼；长会话与异常退出的会话本就需要中途检查点。前提 P1 两组实测成立（§一） — 回退预案：K-B3(b) 不过就删掉 hook 的登记行（回到现状），唤醒通道保留给后续事件源 — 错了 = 每个压缩过的会话在结束时被判改写、派生记忆被软失效。
- **R-K-3 唤醒走 `dream_state` 单键标记，不走进程内通道** — api / worker 分角色下采集与 dream 不在同进程；`take_dream_state` 单语句原子、双后端已有等价测试；零新表、零新端点 — 代价是每个 dream 循环每 5 秒一次空读 — 要亚秒级时得换 LISTEN / NOTIFY。
- **R-K-4 标记全局单键，不按 owner** — 唤醒轮本来就跑全部 owner 的 pass；合并唤醒即风暴保护 — 多 owner 下甲的压缩顺带跑乙的增量（定时轮也要跑）。
- **R-K-5 定时轮开轮前也取走标记** — 轮内处理全部新内容；定时轮取走之后才写入的标记不会被取走，仍会唤醒 — 免掉紧随定时轮的冗余唤醒轮。
- **R-K-6 `min_gap` 60 秒，标记不丢只延迟** — 界定唤醒轮频率（至多每分钟一轮）；能调 capture 的调用方就能触发 — 连续压缩时第二次唤醒最多晚 60 秒 — 没有它，高频采集可把 dream 变成连续循环。
- **R-K-7 `settle` 8 秒、每段都置标记** — 长会话逐段上送（每段一次 upsert + 重嵌入）会跨数秒到数十秒；晚于静置期的段靠「每段都置标记」在 60 秒后补一轮 — 首轮可能只提炼了前几段，其余等补轮 — 不静置则首轮常撞在半截上。
- **R-K-8 零新配置键** — 成本中性：同样的提炼只是提前；关闭途径是不装新 hook 或 `schedule_secs = 0` — 没有单独的成本闸 — 要时再加布尔键（加法，缺省开）。
- **R-K-9 图片描述不完整的压缩记录不投递** — 占位行换成描述会改变同一段的内容，结束那次会被判改写并软失效；宁可少一次唤醒 — 配了 vision 且图片描述偶发失败时，这次压缩不采集（会话结束照常）；被跳过的这一次不留痕——不进 failed/、doctor 不报、脱离进程的 warn 不落日志（计数面记为后续）。
- **R-K-10 `compact` 是请求级加法键，不进表** — 只在「落库 → 唤醒」一跳有用，行级没有消费面 — 日后要统计「多少段来自压缩边界」得加列（迁移）。
- **R-K-11 同路径重复登记时 `compact` 取本次登记的**（2026-12-17 整分支终审撤回原裁定「取或」）— 原裁定与 R-K-9 合看有缺口：压缩登记还在待发队列时会话结束，会话结束的登记继承压缩位，轮到它投递时图片若仍没描述成，就被 R-K-9 的守卫丢掉——那是这个会话唯一一次采集，且不留任何痕迹；取或的收益只是罕见情形下少等一个定时轮 — 代价：压缩登记没投递就结束的会话，这次压缩的内容随会话结束的登记照常入库，但提炼要等下一个定时轮（`schedule_secs`）。
- **R-K-12 只加一行 info 与一个计数器，不加事件、不加 run 字段** — 唤醒轮至多每分钟一轮，一行日志是「为什么这一轮跑了」的锚；事件种类与 run 聚合面不动 — WebUI 的 run 行看不到触发源，要时加法扩。

## 七、已知边界

1. P1 只在 Claude Code v2.1.337 上实测；其它版本与其它客户端未测，K-B3(b) 在合并前复核一次。
2. 压缩边界只覆盖 Claude Code；空闲压缩（idle compaction，`trigger = auto`）同样会登记——同一会话闲置时多采一次，无害。
3. `dream` 关闭（`schedule_secs = 0`）时标记不被消费，开启后首轮定时轮取走；备份或快照恢复带回旧标记会多一轮静默唤醒。
4. 晚于静置期落库的段，最晚在 60 秒后的补轮提炼（R-K-7）；K-B4 给覆盖面的读数。
5. Unchanged 的压缩采集也会开一轮唤醒轮（零 LLM 调用，有一行 info）。
6. run 行不显示触发源；`wk:dream` 出现在 dream_state 键清单里属正常。
7. R-K-9 的投递守卫没有可见痕迹：被跳过的压缩采集不进 `failed/`、`doctor` 不报，脱离进程的 warn 不落日志（计数面要动 `DrainReport` 与 locales 键集，记为后续——终审 M-9）。守卫只管「占位 → 描述」一个方向：压缩时已描述、会话结束时图片缓存已丢且描述不同或失败，仍判改写——前提是缓存丢失，属既有边界（integrations §3.1，终审 M-11）。
8. 压缩登记还在待发队列时会话结束：新登记整条覆盖、不带压缩位（R-K-11 撤回后）——这次压缩的内容随会话结束的登记照常采集，但不触发唤醒，提炼等下一个定时轮（`schedule_secs`）。
9. encode 每轮每个 owner 至多提炼 20 段（`ENCODE_BATCH`，全局扫描窗口；定时轮同样）——超出的段不丢（水位只推到已处理的行），但打满批量后没有标记再置，等的是下一轮定时轮或下一次唤醒，而不是「60 秒后的补轮」；R-K-5 / R-K-7 的「轮内处理全部新内容」只在 20 段/owner 以内成立。打满批量时重置标记可以让余段跟上，代价是积压时 dream 从「每轮 20 段」变成「每分钟 20 段」——不在本批，报用户裁。
10. `schedule_secs ≤ 60` 时唤醒轮恒不出现（每个轮询点距上一轮开轮都不满一分钟），标记总由定时轮在 `schedule_secs` 内取走；分角色部署下 worker 不在时标记留库，回来后首轮定时轮取走。
11. 时延上界的隐含前提：锚点是采集落库（写标记），不是压缩——前面还有投递一腿（读文件稳定一拍 0.5 秒、图片描述至多 120 秒预算或按 R-K-9 不投递、capture 瞬时失败时 2→60 秒八轮退避、队列里排在别的记录后面）；「13 / 73 秒」都隐含上一轮已跑完——落在仍在跑的一轮里的压缩，这一轮结束后才探测（时延 = 轮剩余 + ≤ 13 秒）。标记唯一会丢的情形是删除已提交而响应没回来，兜底是定时轮。

## 八、收口记档

**执行轨迹**（2026-12-16～17；账本 `.superpowers/sdd/2026-12-16-bench-k-compact-wake/progress.md`，不入库）

- 八个任务逐个「实现者 + 审查（规格合规 / 质量双裁决）」：T1 CLI 旗标 → T2 队列记录的压缩位 → T3 投递（每段带键、R-K-9 守卫）→ T4 hook（PreCompact 登记）→ T5 可唤醒循环骨架 → T6 dream 接线 → T7 serve 落标记（capture 处理与用例）→ T8 文档两语。T7+8 审查「规格 ✅、质量 Needs fixes」→ 修复回合 1（`1bb24145`：非 transcript kind 带 `compact` 的负用例、严格布尔负空间补 `1` / `null`、precompact hook 用例钉 `LINGTAI_USER`；`9a5284ed`：时延上界补「上一轮开轮不满一分钟」）→ 范围内复审全部解决。
- 整分支终审（opus，基线 `741cff77` → `9a5284ed`）：With fixes——0 Critical / 5 Important / 12 Minor。
- 修复回合 2（`28f7e726` 规格随裁定 → `92c36e30` 撤回继承、守卫不清 failed/ → `97e8af05` 旧版转送断言、容差放宽、注释校正 → `d0726a29` 文档两语 28 处）→ 范围内复审「全部发现已解决，无新的 Critical / Important」；复审留下的一条 Minor（rustdoc 里 panic 的时点）随 `4f08a3d4` 改准。

**终审改判**（均已落地）

- R-K-11 撤回（§六）：「取或」与 R-K-9 合看会丢会话结束的登记。
- R-K-9 的守卫不清 `failed/` 里的旧失败提示（这次什么都没送出）。
- 计划把涟漪清单里的 deployment 条目收窄成一行——升级须知与「压缩唤醒跨角色」的部署裁定已补。
- 文档四处：integrations 两语的路径计数；`schedule_secs` 说明（0 = 连唤醒一并关，≤ 60 秒无唤醒轮）；R-K-9 守卫入档；时延锚点改「采集落库」并补隐含前提（§七 第 11 条）。

**偏离与计划缺陷**（均已裁决）：`--compact` 的 clap 约束双挂；T5 的最小间隔用例改单标记、另补「静置吸收」用例；T7 夹具常量删一个游离引号（`aad3ce7d`）；一个测试名与计划差一个字母；合并派发的简报拼了修订前的旧 T7 段（实现者识破）；修复简报里写了纯 bin crate 不可用的 `--lib` 命令形态。计划文件 `docs/superpowers/plans/2026-12-16-bench-k-compact-wake.md:201` 仍写着已退役的用例名 `compact_flag_survives_a_later_plain_registration`——计划是派发时的过程记录，不再改。

**门**

- 全量门（`d0726a29`）：ALL PASS，2359 通过 / 0 失败 / 0 忽略，98 个目标，383 秒；PG 与 LDAP 真跑。代码尖端 `4f08a3d4` 只比它多一句 rustdoc，补跑 clippy 与 fmt 均干净。
- 验收 `scripts/accept-m3.sh`（`d0726a29`）：ALL PASS，含 PG 段与两后端等价抽检。
- 变异核验（`4f08a3d4`）：m1 / m2 / m3 / m4 全部被杀、恢复后转绿。m1 的杀手是 capture 集成测试——唤醒集成测试直接置标记、不经 capture，§5.2 的预期已改准。
- 行为门（`4f08a3d4` 的发布二进制；每遍新库；期间不跑 cargo；读数全文见 docs/testing.md §2.13——与 main 对齐时由 §2.12 顺延）：K-B1 压缩臂 Δ = 11.34 / 11.32 秒、对照臂两遍零请求；K-B2 跨进程 Δ = 11.00 / 11.01 秒，api 侧只写标记、worker 侧开唤醒轮；K-B3 两遍 `compact_result: success`，(a) 找回 7 / 7 与 7 / 7，(b) 点名本会话的失效事件 0 / 0（硬线），(c) 登记 p50 4.50 / 4.68 毫秒、最大 6.76 / 7.02 毫秒；K-B4 短段会话一轮唤醒只提炼 42 段里的前 20 段，长段会话（每段约 1.4 万字符、带嵌入、首末段跨度 83 秒）三轮唤醒提炼 6 + 20 + 16 = 42 段。K-B3 两遍的会话用量：输入 11,285 + 缓存读 9,024、输出 4,447，与输入 88,203、输出 15,731；代理估价 1.87 + 3.06 美元（成本基准未知），另加 serve 侧 encode 的调用。

**尖端与合并确认点**

分支 `bench-k-compact-wake`（基线 main `741cff77`），代码尖端 `4f08a3d4`，收口记档在其上；**停在合并确认点，未合并、未推送**。合并时另做：合并点全量门、`milestones.md`(+zh) 补批次行、`docs/testing.md` §3.1 两语校准（先例同奥卡姆 B～I）。

**合入记档**（2026-12-17）

用户对批 L 发话「合并」，本批叠在其下随之进 main。合并提交 `aeda4b12`（父 = main `c60e50f5` 与批 L 分支尖端 `5e6b4138`；本批的提交都在其祖先里）。合并点全量门 **2431 通过 / 0 失败 / 0 忽略，99 个测试目标**，494 秒，验收 accept-m3 ALL PASS——合并树与批 L 分支尖端逐字节相同，读数取自在合并树上重跑的全量门，本批与批 L 的用例一并计入。上面「合并时另做」的三项已随批 L 的合并点收口提交落掉：`milestones.md`(+zh) 补本批行、`docs/testing.md` §3.1 两语校准到合并点。上面「门」一段记的是本批尖端自己的读数；其后批 L 的两次对齐没有重测它，现行读数就是上面的合并点全量门。未推送；ENCODE_BATCH 重置标记仍待裁。

**留给后续的账**

- 唤醒轮打满 `ENCODE_BATCH` 时重置标记（让余段在 60 秒后的补轮里跟上；代价是积压超过 20 段 / owner 时 dream 从「每轮 20 段」变成「每分钟 20 段」）——报用户裁，不在本批。
- 守卫跳过的计数面（`DrainReport.skipped` + locales 两语与键集守卫，终审 M-9）；探测出错的 warn 按「首次 + 恢复」去重（M-8）。
- `crates/lingtai-cli/src/cli/args.rs` 1960 行（含测试模块），距 2000 行上限 40 行——下一个加旗标的批次先把测试模块拆到 `args_tests.rs`。
- 升级后须重跑 `lingtai install claude-code`：已装的 `precompact.sh` 是旧副本、不登记压缩，`lingtai doctor` 会报脚本与当前版本不一致。
- K-B1 / K-B2 的全链装置（真 serve + 调度器 + 桩 chat）留在仓库外（`/tmp/lt-bench-k-ctrl/gate/`，待用户清理）——docs/testing.md §4.1 的「全链串联视角不在日常验证面」这条已知缺口，可以用它为基础补一个进仓的冒烟脚本（未做）。

- 与 main 对齐（2026-12-17，在批 L 分支的合并提交 `dd3eb33f` 里完成——本批叠在批 L 之下随之进 main）：main 先合入交接单团队池批（`d89cb44a`）与批 J 挂账清理（`c95d826d`），本批的收口文档与它们撞号，合并时顺延——`docs/frozen-contracts.md`(+zh) 门槛清单条目由第 11 条变第 12 条；`docs/testing.md`(+zh) 行为门读数小节由 EN §2.12 / 中文 §2.11 变 EN §2.13 / 中文 §2.12；`docs/deployment.md`(+zh) 的升级须知列表两条并列（团队池批在前）；「客户端 / serve 版本偏差」一条做了词级三方合并。本文件与 `docs/specs/README.md` 的两处交叉引用随改；计划文件里的「第 11 条 / §2.12」是当时的写法，不改。本批尖端 `ed9add17` 上的门禁读数不因文档顺延重测；合并进 main 前须在当时的合并点重跑。
