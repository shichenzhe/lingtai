# 批 K：压缩边界联动 dream 实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** PreCompact hook 把会话登记进待发队列并带压缩标记投递，serve 落库后留 `wk:dream` 标记，dream 调度循环取到标记即开一轮提炼（跨进程、秒级）。

**Architecture:** 采集侧复用会话结束 hook 的待发队列与后台投递进程，只在登记记录与请求体上各加一个 `compact` 标记；提炼侧给 tick 循环骨架加一个可唤醒变体（轮询 dream_state 单键标记、`take` 即消费），dream 调度器改走它。零新配置键、零迁移、零新端点。

**Tech Stack:** Rust workspace（edition 2024）、tokio（`select!` + `interval`）、clap derive、wiremock、bash hook 脚本（`include_str!` 嵌入）。

**Spec:** `docs/archive/specs/2026-12-16-bench-k-compact-wake.md`（规则与裁定以它为准；本计划只管怎么落）

## Global Constraints

- 工作目录 `/private/tmp/lt-bench-k-wt`（分支 `bench-k-compact-wake`）；所有 cargo 命令带 `CARGO_TARGET_DIR=/private/tmp/lt-bench-k-target`。下文命令一律先 `cd /private/tmp/lt-bench-k-wt && export CARGO_TARGET_DIR=/private/tmp/lt-bench-k-target`。
- git 一律 `git -C /private/tmp/lt-bench-k-wt …`，不设 `GIT_DIR`；每次提交后核对分支与 `git status` 干净。
- 与用户交流、注释、提交信息用中文；代码标识符保持原文。
- 新写的 rustdoc 注释不超过 3 行；注释里不写批次名、裁定编号、spec 文件名（规则细节进 docs，代码留一句话）。
- 不改 `session-end.sh` / `session-start.sh` / `CLAUDE-memory.md`、`ingest.rs` 的 `segment_body`、`lingtai-mcp` 的 `TranscriptPayload`、存储 schema、配置键、`static/`。
- 非压缩记录的落盘形态与请求体必须与改动前逐字节相同（既有调用面零漂移）。
- 每个任务结束跑 `cargo clippy -p <crate> --all-targets -- -D warnings` 与 `cargo fmt --all -- --check`。
- 不要跑 `scripts/test-all.sh`（全量门统一在 Task 9 排队跑）；不要并行跑多个全量。

---

### Task 1: CLI 旗标 `--compact` 与接线

**Files:**
- Modify: `crates/lingtai-cli/src/cli/args.rs:97-120`（`SessionCommand::Flush`）与 `:1903-1942`（旗标互斥测试）
- Modify: `crates/lingtai-cli/src/main.rs:93-106`
- Test: `crates/lingtai-cli/src/cli/args.rs`（`session_flush_flags_and_config_scope`）

**Interfaces:**
- Produces: `SessionCommand::Flush { …, compact: bool }`；`FlushArgs.compact: bool`（Task 2 给 `FlushArgs` 加字段）

- [ ] **Step 1: 改测试（先失败）**

`args.rs` 的 `session_flush_flags_and_config_scope` 整个函数替换为：

```rust
    /// `session flush` 的旗标互斥与 `--config` 的作用面：`--enqueue` 是 hook
    /// 路径、不读客户端配置，与 `--config` 互斥；`--spawn` 带 `--config`
    /// 合法（原样传给后台投递进程）；`--compact` 只与 `--enqueue` 连用。
    #[test]
    fn session_flush_flags_and_config_scope() {
        use SessionCommand::Flush;
        let parse =
            |args: &[&str]| Cli::try_parse_from(["lingtai", "session", "flush"].iter().chain(args));
        let flags = |cli: Cli| match cli.command {
            Command::Session {
                command:
                    Flush {
                        enqueue,
                        spawn,
                        drain,
                        status,
                        config,
                        compact,
                    },
            } => (enqueue, spawn, drain, status, config, compact),
            other => panic!("应解析为 Session(Flush)，实际 {other:?}"),
        };
        assert_eq!(
            flags(parse(&[]).unwrap()),
            (false, false, false, false, None, false),
            "不带开关 = 看状态"
        );
        assert_eq!(
            flags(parse(&["--spawn", "--config", "/x/lt.toml"]).unwrap()),
            (false, true, false, false, Some("/x/lt.toml".into()), false)
        );
        assert_eq!(
            flags(parse(&["--enqueue", "--compact"]).unwrap()),
            (true, false, false, false, None, true),
            "--compact 与 --enqueue 连用合法"
        );
        for bad in [
            &["--enqueue", "--drain"][..],
            &["--spawn", "--drain"][..],
            &["--enqueue", "--status"][..],
            &["--status", "--config", "/x/lt.toml"][..],
            &["--enqueue", "--config", "/x/lt.toml"][..],
            &["--compact"][..],
            &["--spawn", "--compact"][..],
            &["--drain", "--compact"][..],
        ] {
            assert!(parse(bad).is_err(), "{bad:?} 应当互斥");
        }
    }
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test -p lingtai-cli session_flush_flags_and_config_scope`
Expected: 编译失败，报 `no field 'compact'` 之类

- [ ] **Step 3: 加旗标**

`args.rs` 里 `enqueue: bool,` 字段之后插入：

```rust
        /// 与 --enqueue 连用：登记来自压缩边界（PreCompact hook），投递的每一段带
        /// 压缩标记，服务端落库后唤醒 dream 提炼
        #[arg(
            long,
            requires = "enqueue",
            conflicts_with_all = ["spawn", "drain", "status"]
        )]
        compact: bool,
```

`main.rs` 的解构与构造两处各加一行 `compact,`：

```rust
                SessionCommand::Flush {
                    enqueue,
                    spawn,
                    drain,
                    status,
                    config,
                    compact,
                },
        } => cli::commands::session::flush::execute(FlushArgs {
            enqueue,
            spawn,
            drain,
            status,
            config,
            compact,
        })?,
```

- [ ] **Step 4: 给 `FlushArgs` 加字段（否则本任务编不过）**

`crates/lingtai-cli/src/cli/commands/session/flush.rs` 的 `FlushArgs`（`status: bool,` 之后）加：

```rust
    /// 登记来自压缩边界（hook 路径专用）。
    pub compact: bool,
```

- [ ] **Step 5: 跑测试确认通过**

Run: `cargo test -p lingtai-cli session_flush_flags_and_config_scope`
Expected: PASS（1 passed）

Run: `cargo test -p lingtai-cli cli::args`
Expected: 全绿（既有旗标用例不受影响）

- [ ] **Step 6: lint 与提交**

Run: `cargo clippy -p lingtai-cli --all-targets -- -D warnings && cargo fmt --all -- --check`
Expected: 无输出

```bash
git -C /private/tmp/lt-bench-k-wt add crates/lingtai-cli/src/cli/args.rs crates/lingtai-cli/src/main.rs crates/lingtai-cli/src/cli/commands/session/flush.rs
git -C /private/tmp/lt-bench-k-wt commit -m "feat(cli): session flush 加 --compact 旗标——与 --enqueue 连用，标记这次登记来自压缩边界"
```

---

### Task 2: 待发记录的压缩位与登记取或

**Files:**
- Modify: `crates/lingtai-cli/src/cli/commands/session/flush.rs`（`PendingRecord` L24-47、`Spool` 的 `enqueue` 之后 L192、`record_from_hook_input` L466-475、`execute` 的 `spool.enqueue(&rec)?` L1144）
- Test: `crates/lingtai-cli/src/cli/commands/session/flush_tests.rs`（夹具 `rec` L5-16；文件末尾追加两个用例）

**Interfaces:**
- Consumes: Task 1 的 `FlushArgs.compact`
- Produces: `PendingRecord.compact: bool`；`Spool::enqueue_hook(&self, rec: &PendingRecord, compact: bool) -> Result<PathBuf>`

- [ ] **Step 1: 夹具与测试（先失败）**

`flush_tests.rs` 的 `rec()` 夹具在 `failed_at: None,` 之后加一行 `compact: false,`。

文件末尾追加：

```rust

// ---- 压缩边界登记：待发记录的压缩位 ----

/// `compact` 位的落盘形态：为 true 才写键（普通记录与旧二进制写出的同形）；
/// 没有这个键的旧记录读回 false。
#[test]
fn compact_flag_roundtrips_and_old_records_read_false() {
    let tmp = tempfile::tempdir().unwrap();
    let t = tmp.path().join("a.jsonl");
    let mut c = rec(&t, "2026-12-16T01:00:00Z");
    c.compact = true;
    assert_eq!(serde_json::to_value(&c).unwrap()["compact"], true);
    let plain = serde_json::to_value(rec(&t, "2026-12-16T01:00:00Z")).unwrap();
    assert!(plain.get("compact").is_none(), "普通记录不带键：{plain}");
    let old = r#"{"transcript_path":"/x/a.jsonl","session_id":"s","project":"p","enqueued_at":"2026-12-16T01:00:00Z"}"#;
    let back: PendingRecord = serde_json::from_str(old).unwrap();
    assert!(!back.compact, "没有 compact 键的旧记录读回 false");
}

/// 同一路径重复登记：新登记照常覆盖，但压缩位取或——压缩登记还没投递、
/// 会话就结束再来登记，不丢唤醒意图。
#[test]
fn compact_flag_survives_a_later_plain_registration() {
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let t = tmp.path().join("a.jsonl");
    std::fs::write(&t, "x").unwrap();
    spool.enqueue_hook(&rec(&t, "2026-12-16T01:00:00Z"), true)
        .unwrap();
    spool.enqueue_hook(&rec(&t, "2026-12-16T02:00:00Z"), false)
        .unwrap();
    let all = spool.pending().unwrap();
    assert_eq!(all.len(), 1, "同一路径是覆盖不是追加");
    assert_eq!(
        all[0].1.enqueued_at, "2026-12-16T02:00:00Z",
        "新登记照常覆盖"
    );
    assert!(all[0].1.compact, "压缩位保留");

    // 两次都是普通登记：不会无中生有
    let t2 = tmp.path().join("b.jsonl");
    std::fs::write(&t2, "x").unwrap();
    spool.enqueue_hook(&rec(&t2, "2026-12-16T01:00:00Z"), false)
        .unwrap();
    spool.enqueue_hook(&rec(&t2, "2026-12-16T02:00:00Z"), false)
        .unwrap();
    let all = spool.pending().unwrap();
    let (_, b) = all.iter().find(|(_, r)| r.transcript_path == t2).unwrap();
    assert!(!b.compact, "普通登记重复仍是普通登记");
}
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test -p lingtai-cli compact_flag`
Expected: 编译失败，报 `no field 'compact'` / `no method named 'enqueue_hook'`

- [ ] **Step 3: 实现**

`PendingRecord` 在 `failed_at` 字段之后加：

```rust
    /// 这次登记来自压缩边界：投递的每一段带 `compact` 标记，服务端落库后
    /// 唤醒 dream。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub compact: bool,
```

`record_from_hook_input` 的 `Some(PendingRecord { … })` 字面量在 `failed_at: None,` 之后加 `compact: false,`。

`Spool` 的 `enqueue` 方法之后加：

```rust
    /// 登记一条来自 hook 的待发记录；`compact` = 这次登记是不是压缩边界。
    /// 同一路径已有待发记录且它是压缩登记时，压缩位保留（没投递就又被
    /// 登记，不丢唤醒意图）；其余字段照常被新登记覆盖。
    pub(crate) fn enqueue_hook(&self, rec: &PendingRecord, compact: bool) -> Result<PathBuf> {
        let mut rec = rec.clone();
        rec.compact = compact
            || std::fs::read(self.pending_dir().join(record_name(&rec.transcript_path)))
                .ok()
                .and_then(|b| serde_json::from_slice::<PendingRecord>(&b).ok())
                .is_some_and(|old| old.compact);
        self.enqueue(&rec)
    }
```

`execute` 里 `spool.enqueue(&rec)?;`（`--enqueue` 路径那一处）改为 `spool.enqueue_hook(&rec, a.compact)?;`。

- [ ] **Step 4: 跑测试确认通过**

Run: `cargo test -p lingtai-cli compact_flag`
Expected: PASS（2 passed）

Run: `cargo test -p lingtai-cli session::flush`
Expected: 全绿（既有用例随新字段补齐）

- [ ] **Step 5: lint 与提交**

Run: `cargo clippy -p lingtai-cli --all-targets -- -D warnings && cargo fmt --all -- --check`
Expected: 无输出

```bash
git -C /private/tmp/lt-bench-k-wt add crates/lingtai-cli/src/cli/commands/session/flush.rs crates/lingtai-cli/src/cli/commands/session/flush_tests.rs
git -C /private/tmp/lt-bench-k-wt commit -m "feat(cli): 待发记录加压缩位——同路径重复登记时取或，压缩登记没投递就再登记不丢唤醒意图"
```

---

### Task 3: 投递带压缩键 + 图片描述不完整守卫

**Files:**
- Modify: `crates/lingtai-cli/src/cli/commands/session/flush.rs`（`post_segments` L588-607、调用点 L781 与 L870、`prepare` L619-669、`handle` L849-868）
- Test: `crates/lingtai-cli/src/cli/commands/session/flush_tests.rs`（既有用例 `drain_delivers_redacted_segments_with_event_time` L738-742 处加一条断言；文件末尾追加四个用例）

**Interfaces:**
- Consumes: Task 2 的 `PendingRecord.compact` / `Spool::enqueue_hook`
- Produces: `post_segments(http, base, segs, compact: bool)`；`prepare(ctx, rec) -> Result<(Vec<IngestSegment>, bool), String>`（第二项 = 有图片没描述成）

- [ ] **Step 1: 写测试（先失败）**

既有用例 `drain_delivers_redacted_segments_with_event_time` 里 `assert_eq!(first["payload"]["agent"], "claude-code");` 之后插入：

```rust
    assert!(
        first["payload"].get("compact").is_none(),
        "普通登记不带 compact 键（既有请求体零漂移）"
    );
```

文件末尾追加：

```rust

// ---- 压缩边界登记的投递 ----

/// 压缩登记：每一段的请求体都带 `compact: true`；投递出队之后再登记是新的一条、
/// 不带压缩位（唤醒已经发生过了）。
#[tokio::test]
async fn compact_record_carries_the_compact_key_on_every_segment() {
    use wiremock::matchers::{body_partial_json, method, path};
    use wiremock::{Mock, ResponseTemplate};
    let (srv, base) = mock().await;
    Mock::given(method("POST"))
        .and(path("/api/capture"))
        .and(body_partial_json(serde_json::json!({"payload": {"compact": true}})))
        .respond_with(ResponseTemplate::new(200))
        .expect(2)
        .mount(srv)
        .await;
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let t = transcript(
        tmp.path(),
        "compact.jsonl",
        &[
            ("2026-12-16T01:00:00.000Z", "first window"),
            ("2026-12-16T03:00:00.000Z", "later window"),
        ],
    );
    spool.enqueue_hook(&rec(&t, "2026-12-16T03:05:00Z"), true)
        .unwrap();
    let rep = drain(&spool, &base, None, None, &mut |_| {})
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (rep.delivered, rep.segments, rep.failed, rep.pending),
        (1, 2, 0, 0),
        "两段都带着压缩标记送达"
    );
    srv.verify().await;
    spool.enqueue_hook(&rec(&t, "2026-12-16T04:00:00Z"), false)
        .unwrap();
    let all = spool.pending().unwrap();
    assert_eq!(all.len(), 1);
    assert!(!all[0].1.compact, "出队之后的登记是新的一条");
}

/// 图片描述栈的测试装配：带一张图的会话文件 + 指向桩端点的 vision 配置。
/// 返回（会话文件路径, VisionCfg, 缓存目录, 原料目录）。
fn one_image_session(dir: &Path, vision: &wiremock::MockServer) -> (PathBuf, lingtai_llm::ChatCfg, PathBuf, PathBuf) {
    const PNG_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
    let t = dir.join("img.jsonl");
    let line = r#"{"type":"user","timestamp":"2026-12-16T01:00:00.000Z","message":{"content":[{"type":"text","text":"看这张图"},{"type":"image","source":{"type":"base64","media_type":"image/png","data":"{PNG_B64}"}}]}}"#
        .replace("{PNG_B64}", PNG_B64);
    std::fs::write(&t, line).unwrap();
    let cache = dir.join("imgcache");
    let raw = dir.join("imgraw");
    let vcfg = lingtai_llm::ChatCfg {
        base_url: vision.uri(),
        model: "test-vlm".to_string(),
        ..Default::default()
    };
    (t, vcfg, cache, raw)
}

/// 压缩登记有图片没描述成（图片模型报错）就不投递：一个请求都不发、记录移出
/// 待发、不计送达。占位行换成描述会改变同一段内容，结束那次会被判成改写。
#[tokio::test]
async fn compact_record_with_a_failed_image_description_is_not_delivered() {
    use crate::cli::commands::session::ingest::VisionCtx;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, ResponseTemplate};
    let (vision, _) = mock().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(500))
        .mount(vision)
        .await;
    let (srv, base) = mock().await;
    Mock::given(method("POST"))
        .and(path("/api/capture"))
        .respond_with(ResponseTemplate::new(200))
        .mount(srv)
        .await;
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let (t, vcfg, cache, raw) = one_image_session(tmp.path(), vision);
    spool.enqueue_hook(&rec(&t, "2026-12-16T01:05:00Z"), true)
        .unwrap();
    let stack = VisionStack::new(&VisionCtx {
        cfg: &vcfg,
        cache_dir: Some(&cache),
        raw_dir: Some(&raw),
    })
    .unwrap();
    let rep = drain_with(
        &spool,
        &base,
        None,
        Some(&stack),
        Duration::from_secs(10),
        &mut |_| {},
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(
        (rep.delivered, rep.segments, rep.failed, rep.pending),
        (0, 0, 0, 0),
        "没发过请求：不计送达也不算失败，记录移出待发"
    );
    assert!(
        srv.received_requests().await.unwrap().is_empty(),
        "一个请求都不发"
    );
    assert!(
        !spool.claim_dir().join(record_name(&t)).exists(),
        "认领件已删"
    );
}

/// 图片模型卡住、到总时限也没描述完：压缩登记同样不投递（普通登记是到点带
/// 占位行照常上送，见 image_description_is_capped_so_a_stuck_vision_endpoint_cannot_hold_the_drain）。
#[tokio::test]
async fn compact_record_whose_image_description_times_out_is_not_delivered() {
    use crate::cli::commands::session::ingest::VisionCtx;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, ResponseTemplate};
    let (vision, _) = mock().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(4)))
        .mount(vision)
        .await;
    let (srv, base) = mock().await;
    Mock::given(method("POST"))
        .and(path("/api/capture"))
        .respond_with(ResponseTemplate::new(200))
        .mount(srv)
        .await;
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let (t, vcfg, cache, raw) = one_image_session(tmp.path(), vision);
    spool.enqueue_hook(&rec(&t, "2026-12-16T01:05:00Z"), true)
        .unwrap();
    let stack = VisionStack::new(&VisionCtx {
        cfg: &vcfg,
        cache_dir: Some(&cache),
        raw_dir: Some(&raw),
    })
    .unwrap();
    let rep = drain_with(
        &spool,
        &base,
        None,
        Some(&stack),
        Duration::from_millis(300),
        &mut |_| {},
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(
        (rep.delivered, rep.segments, rep.failed, rep.pending),
        (0, 0, 0, 0)
    );
    assert!(
        srv.received_requests().await.unwrap().is_empty(),
        "一个请求都不发"
    );
}

/// 图片都描述成了：压缩登记照常投递，请求体带描述与压缩标记。
#[tokio::test]
async fn compact_record_with_fully_described_images_is_delivered() {
    use crate::cli::commands::session::ingest::VisionCtx;
    use wiremock::matchers::{body_partial_json, method, path};
    use wiremock::{Mock, ResponseTemplate};
    let (vision, _) = mock().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "choices": [{"message": {"role": "assistant", "content": "一个红色方块"}}]
        })))
        .expect(1)
        .mount(vision)
        .await;
    let (srv, base) = mock().await;
    Mock::given(method("POST"))
        .and(path("/api/capture"))
        .and(body_partial_json(serde_json::json!({"payload": {"compact": true}})))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(srv)
        .await;
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let (t, vcfg, cache, raw) = one_image_session(tmp.path(), vision);
    spool.enqueue_hook(&rec(&t, "2026-12-16T01:05:00Z"), true)
        .unwrap();
    let stack = VisionStack::new(&VisionCtx {
        cfg: &vcfg,
        cache_dir: Some(&cache),
        raw_dir: Some(&raw),
    })
    .unwrap();
    let rep = drain(&spool, &base, None, Some(&stack), &mut |_| {})
        .await
        .unwrap()
        .unwrap();
    assert_eq!((rep.delivered, rep.segments, rep.failed), (1, 1, 0));
    let reqs = srv.received_requests().await.unwrap();
    let content = serde_json::from_slice::<serde_json::Value>(&reqs[0].body).unwrap()["payload"]
        ["content"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(content.contains("] 一个红色方块"), "描述接在占位行后面：{content}");
    srv.verify().await;
}
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test -p lingtai-cli compact_record`
Expected: 4 个全 FAIL（请求体没有 `compact` 键，wiremock 期望不满足；守卫未实现，压缩登记照常上送）

- [ ] **Step 3: 实现**

`post_segments` 整个函数替换为：

```rust
/// 逐段 POST /api/capture；任一段失败即返回那一段的归类（已送出的段幂等，
/// 重送无害）。`compact` = 压缩边界的采集：每段带加法键 `compact: true`
/// （服务端落库后唤醒 dream）；false 时请求体与从前逐字节相同。
async fn post_segments(
    http: &reqwest::Client,
    base: &reqwest::Url,
    segs: &[IngestSegment],
    compact: bool,
) -> std::result::Result<usize, Failure> {
    let machine = machine_name();
    let url = base
        .join("/api/capture")
        .map_err(|e| Failure::Permanent(e.to_string()))?;
    for seg in segs {
        let mut body = segment_body(&machine, seg);
        if compact {
            body["payload"]["compact"] = serde_json::Value::Bool(true);
        }
        let sent = http.post(url.clone()).json(&body).send().await;
        match sent {
            Ok(resp) if !resp.status().is_success() => return Err(classify_status(resp.status())),
            Ok(_) => {}
            Err(e) => return Err(classify_error(&e)),
        }
    }
    Ok(segs.len())
}
```

调用点两处：`deliver_legacy` 里的 `post_segments(http, base, &segs).await.map(|_| Some(()))` 改为 `post_segments(http, base, &segs, false).await.map(|_| Some(()))`；`handle` 里的 `post_segments(ctx.http, ctx.base, &segs).await` 改为 `post_segments(ctx.http, ctx.base, &segs, rec.compact).await`。

`prepare` 整个函数替换为：

```rust
/// 一条待发记录 → （段, 是否有图片没描述成）：读会话文件、解析、图片描述。
/// 会话键取文件名去扩展名，与 `session ingest` 同键（两条路径写同一批行）；
/// 出错只会是永久的（源文件不在、读不出来），Err 是原因。
async fn prepare(
    ctx: &Ctx<'_>,
    rec: &PendingRecord,
) -> std::result::Result<(Vec<IngestSegment>, bool), String> {
    let Ctx {
        vision,
        vision_budget,
        ..
    } = ctx;
    if !rec.transcript_path.is_file() {
        return Err("source_missing".into());
    }
    let path = &rec.transcript_path;
    let text = read_settled(path).map_err(|e| format!("read: {e}"))?;
    let session_key = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| rec.session_id.clone());
    let ad = ClaudeCodeAdapter;
    let mut raw = ad.parse_text(&text, &session_key, &rec.project);
    let images = raw.images.len();
    let mut undescribed = false;
    // 图片描述与 session ingest 同一步（配了 [llm.vision] 才做）：三个采集面
    // 写同一批行，内容不一致会被判成改写、连带软失效派生出来的记忆
    if let Some(v) = vision {
        // 投递进程攥着排他锁：图片模型卡住不能让它无限期等下去。到点就
        // 带着还没描述的占位行照常上送（描述过的保留，缓存也留着）
        let (ok, fail) = match tokio::time::timeout(
            *vision_budget,
            v.describe_session_images(std::slice::from_mut(&mut raw)),
        )
        .await
        {
            Ok(r) => r,
            Err(_) => {
                tracing::warn!(session = %session_key, "session flush：图片描述超过时限，没描述的图片留着占位");
                (0, 0)
            }
        };
        // 超时时内层的结果拿不回来（按 0 计）：没处理的张数自然对不上
        undescribed = fail > 0 || ok + fail < images;
        tracing::debug!(ok, fail, "session flush：图片描述");
    }
    let (segs, st) = segments_of(&ad, vec![raw]);
    tracing::debug!(
        session = %session_key,
        segments = st.segments,
        redacted = %st.redacted.len(),
        "session flush：解析完成"
    );
    Ok((segs, undescribed))
}
```

`handle` 开头的 `let segs = match prepare(ctx, rec).await { … }` 整段（到 `}` 结束）替换为：

```rust
    let (segs, undescribed) = match prepare(ctx, rec).await {
        Ok(x) => x,
        Err(reason) => {
            tracing::warn!(session = %rec.session_id, reason = %reason, "session flush：永久失败，挪进 failed");
            ctx.spool
                .quarantine(claimed, rec, &reason, &now_rfc3339())?;
            backoff.reset();
            return Ok(Disposition::Failed);
        }
    };
    // 压缩边界的登记若有图片没描述成就不投递：占位行换成描述会改变同一段
    // 内容，会话结束那次会被判成改写、连带软失效。宁可这次不采（会话结束
    // 照常）。着落与空会话相同——没发过请求，不计送达。
    if rec.compact && undescribed {
        tracing::warn!(session = %rec.session_id, "session flush：压缩边界的登记有图片没描述成，这次不投递（会话结束时照常采集）");
        fs::remove_file(claimed)
            .with_context(|| format!("删 {} 失败", claimed.display()))?;
        if let Err(e) = ctx.spool.forget_failure(claimed) {
            tracing::warn!(error = %e, "session flush：清 failed/ 里的旧副本失败");
        }
        backoff.reset();
        return Ok(Disposition::Delivered(0));
    }
```

- [ ] **Step 4: 跑测试确认通过**

Run: `cargo test -p lingtai-cli compact_record`
Expected: PASS（4 passed）

Run: `cargo test -p lingtai-cli session::flush`
Expected: 全绿（含既有 `image_description_is_capped_…`、`drain_describes_images_…`——普通登记行为不变）

- [ ] **Step 5: lint 与提交**

Run: `cargo clippy -p lingtai-cli --all-targets -- -D warnings && cargo fmt --all -- --check`
Expected: 无输出

```bash
git -C /private/tmp/lt-bench-k-wt add crates/lingtai-cli/src/cli/commands/session/flush.rs crates/lingtai-cli/src/cli/commands/session/flush_tests.rs
git -C /private/tmp/lt-bench-k-wt commit -m "feat(cli): 压缩边界的登记投递时每段带 compact 键；图片没描述成的压缩登记不投递，免得结束那次被判成改写"
```

---

### Task 4: hook 模板的登记行 + hook 行为测试

**Files:**
- Modify: `integrations/claude-code/hooks/precompact.sh:21-23`
- Test: `crates/lingtai-cli/src/cli/commands/install_tests.rs`（`session_start_hook_index_header_follows_view_result` 用例之后追加一个用例）

**Interfaces:**
- Consumes: Task 1 的 `--compact` 旗标（桩不依赖真实现）

- [ ] **Step 1: 写测试（先失败）**

`install_tests.rs` 在 `session_start_hook_index_header_follows_view_result` 整个用例结束之后追加：

```rust
/// PreCompact 的压缩边界登记：stdin 原样交给 `session flush --enqueue
/// --compact`，排在取索引**之前**；登记子命令失败（非零退出、有输出）也不
/// 影响索引注入——stdout 只有索引、stderr 为空、退出 0。
#[cfg(unix)]
#[test]
fn precompact_hook_registers_the_compaction_before_the_index() {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    fs::create_dir_all(&bin).unwrap();
    let log = dir.path().join("stub.log");
    // PATH 桩：按调用顺序把子命令记进日志（`session flush` 那次连 stdin 一起
    // 记）并故意失败；`memory view` 回一行目录文本
    let stub = bin.join("lingtai");
    fs::write(
        &stub,
        format!(
            r#"#!/bin/sh
echo "$*" >> "{LOG}"
if [ "$1" = session ]; then cat >> "{LOG}"; echo >> "{LOG}"; echo flush-out; echo flush-err >&2; exit 7; fi
if [ "$1" = memory ] && [ "$2" = view ]; then echo stub-index; fi
exit 0
"#,
            LOG = log.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).unwrap();
    let script = dir.path().join("precompact.sh");
    fs::write(&script, HOOK_PRECOMPACT).unwrap();
    let json = r#"{"session_id":"abc","transcript_path":"/x/abc.jsonl","cwd":"/y","hook_event_name":"PreCompact","trigger":"auto","custom_instructions":null}"#;

    let mut child = std::process::Command::new("bash")
        .arg(&script)
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(json.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "hook 恒退出 0");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        stdout,
        "【LingTai 记忆索引】以下为此前沉淀的记忆目录（episodic/semantic/procedural）。\n生成压缩摘要时请保留这些记忆线索的引用；压缩后需要细节时调用 MCP 工具 memory_search / memory_get 深读。\nstub-index\n",
        "stdout 只有索引（登记子命令的输出不得混进压缩摘要指令）"
    );
    assert!(
        out.stderr.is_empty(),
        "登记子命令的 stderr 不外泄：{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let logged = fs::read_to_string(&log).unwrap();
    assert_eq!(
        logged,
        format!(
            "session flush --enqueue --compact\n{json}\nmemory view --scope personal:default --max-lines 120\n"
        ),
        "登记排在取索引之前，stdin 原样转交"
    );
}
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test -p lingtai-cli precompact_hook_registers`
Expected: FAIL——`logged` 实际是 `memory view --scope personal:default --max-lines 120\n`（脚本还没登记）

- [ ] **Step 3: 改 hook 模板**

`precompact.sh` 的 L21 改为：

```bash
input=$(cat)  # 读走 stdin hook JSON（压缩登记时原样转交）
```

L22 `command -v lingtai >/dev/null 2>&1 || exit 0` 之后、`index=$(lingtai memory view …` 之前插入（逐字）：

```bash
# 压缩边界登记采集：一段对话在此收口，原文此刻就该沉淀、提炼此刻就该跟上，
# 不等会话结束。只登记（毫秒级，不读会话文件、不碰网络），投递由脱离的后台
# 进程完成，见 session-end.sh；--compact 让投递的每一段带压缩标记，服务端
# 落库后唤醒 dream。失败绝不影响下面的索引注入与压缩。
printf '%s' "$input" | lingtai session flush --enqueue --compact >/dev/null 2>&1 || true
```

- [ ] **Step 4: 跑测试确认通过**

Run: `cargo test -p lingtai-cli precompact_hook_registers`
Expected: PASS（1 passed）

Run: `cargo test -p lingtai-cli claude_code_install_writes_hooks_mcp_settings_and_spec`
Expected: PASS（逐字节锁定随新模板更新）

- [ ] **Step 5: lint 与提交**

Run: `cargo clippy -p lingtai-cli --all-targets -- -D warnings && cargo fmt --all -- --check`
Expected: 无输出

```bash
git -C /private/tmp/lt-bench-k-wt add integrations/claude-code/hooks/precompact.sh crates/lingtai-cli/src/cli/commands/install_tests.rs
git -C /private/tmp/lt-bench-k-wt commit -m "feat(hooks): PreCompact 在压缩边界登记会话采集——登记先于取索引，失败不影响索引注入与压缩"
```

---

### Task 5: 循环骨架的可唤醒变体

**Files:**
- Modify: `crates/lingtai-server/src/sched.rs`（文件末尾追加类型与函数；末尾加测试模块声明）
- Create: `crates/lingtai-server/src/sched_tests.rs`
- Test: `crates/lingtai-server/src/sched_tests.rs`

**Interfaces:**
- Produces: `pub struct WakePoll { pub poll: Duration, pub settle: Duration, pub min_gap: Duration }`（`Clone + Copy + Debug + PartialEq + Eq`）；`pub(crate) type WakeFuture<'a>`；`pub(crate) fn boxed_wake`；`pub(crate) fn spawn_tick_loop_with_wake(sched_name, interval_secs, wake, err_msg, prologue, tick, take_wake)`——tick 闭包 `FnMut(&mut T, bool, Option<&str>) -> TickFuture`，take_wake 闭包 `FnMut(&mut T) -> WakeFuture`（`Ok(Some(标记值))` = 取到）

- [ ] **Step 1: 写测试（先失败）**

新建 `crates/lingtai-server/src/sched_tests.rs`：

```rust
//! 可唤醒 tick 骨架的单元用例：假 tick、假标记，时长取毫秒级。

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::*;

/// 测试用轮询与静置时长。
const POLL: Duration = Duration::from_millis(20);

/// 假调度器状态：记每轮的（首轮标志, 取到的标记值）与开轮时刻；`pending`
/// 是「库里」的标记；`outages` = 接下来几次取标记要报错的次数；
/// `reseed_with` = 取到标记后立刻再放一枚（模拟静置期内新到的）。
#[derive(Default)]
struct Fake {
    rounds: Vec<(bool, Option<String>)>,
    started: Vec<Instant>,
    pending: Option<String>,
    outages: u32,
    probes: Vec<Instant>,
    reseed_with: Option<&'static str>,
}

/// 起循环、按 `script` 摆布状态、等 `wait` 后收回记录。定时轮取 3600 秒——
/// 观察窗内只有开机那一轮定时轮。
async fn run(
    min_gap: Duration,
    initial: Option<&str>,
    outages: u32,
    script: impl FnOnce(&Arc<Mutex<Fake>>) + Send + 'static,
    wait: Duration,
) -> (Vec<(bool, Option<String>)>, Vec<Instant>, Vec<Instant>) {
    let shared = Arc::new(Mutex::new(Fake {
        pending: initial.map(str::to_string),
        outages,
        ..Default::default()
    }));
    let task = spawn_tick_loop_with_wake(
        "fake",
        3600,
        WakePoll {
            poll: POLL,
            settle: POLL,
            min_gap,
        },
        "fake scheduler: tick failed",
        {
            let shared = Arc::clone(&shared);
            move || Some(shared)
        },
        |st: &mut Arc<Mutex<Fake>>, first, marker| {
            let mut f = st.lock().unwrap();
            f.started.push(Instant::now());
            f.rounds.push((first, marker.map(str::to_string)));
            boxed(async { Ok(()) })
        },
        |st: &mut Arc<Mutex<Fake>>| {
            let taken = {
                let mut f = st.lock().unwrap();
                f.probes.push(Instant::now());
                if f.outages > 0 {
                    f.outages -= 1;
                    Err(anyhow::anyhow!("库连不上"))
                } else {
                    let taken = f.pending.take();
                    if taken.is_some() {
                        f.pending = f.reseed_with.take().map(str::to_string);
                    }
                    Ok(taken)
                }
            };
            boxed_wake(async move { taken })
        },
    );
    script(&shared);
    tokio::time::sleep(wait).await;
    task.abort();
    let f = shared.lock().unwrap();
    (f.rounds.clone(), f.started.clone(), f.probes.clone())
}

/// 稍后往「库里」放一枚标记。
fn mark_after(f: &Arc<Mutex<Fake>>, wait: Duration, marker: &'static str) {
    let f = Arc::clone(f);
    tokio::spawn(async move {
        tokio::time::sleep(wait).await;
        f.lock().unwrap().pending = Some(marker.to_string());
    });
}

/// 取到标记 → 多开一轮，标记值交给 tick；首轮是定时轮。
#[tokio::test]
async fn a_marker_runs_an_extra_round_carrying_its_value() {
    let (rounds, _, _) = run(
        Duration::ZERO,
        None,
        0,
        |f| mark_after(f, Duration::from_millis(80), "w1"),
        Duration::from_millis(400),
    )
    .await;
    assert_eq!(rounds, vec![(true, None), (false, Some("w1".into()))]);
}

/// 没有标记就不多开轮（轮询在跑：探测次数持续增长）。
#[tokio::test]
async fn no_marker_means_no_extra_round() {
    let (rounds, _, probes) =
        run(Duration::ZERO, None, 0, |_| {}, Duration::from_millis(200)).await;
    assert_eq!(rounds, vec![(true, None)]);
    assert!(probes.len() >= 5, "轮询照常在探测：{}", probes.len());
}

/// 开机首轮是定时轮，它顺手取走库里残留的标记——之后不再有唤醒轮。
#[tokio::test]
async fn the_timer_round_takes_a_stale_marker() {
    let (rounds, _, _) = run(
        Duration::ZERO,
        Some("stale"),
        0,
        |_| {},
        Duration::from_millis(300),
    )
    .await;
    assert_eq!(
        rounds,
        vec![(true, None)],
        "残留标记被开机首轮取走，不该再开唤醒轮：{rounds:?}"
    );
}

/// 距上一轮开轮不满最小间隔时不探测；标记留在原地，间隔一到就开轮
/// （标记是单槽值：间隔内后到的覆盖先到的，一轮把它们都处理掉）。
#[tokio::test]
async fn a_marker_inside_the_minimum_gap_waits_without_being_dropped() {
    let gap = Duration::from_millis(300);
    let (rounds, started, probes) = run(
        gap,
        None,
        0,
        |f| mark_after(f, Duration::from_millis(80), "w1"),
        Duration::from_millis(900),
    )
    .await;
    assert_eq!(
        rounds,
        vec![(true, None), (false, Some("w1".into()))],
        "间隔内的标记不丢：间隔一到就开唤醒轮"
    );
    let second_gap = started[1] - started[0];
    assert!(
        second_gap >= gap - Duration::from_millis(5),
        "唤醒轮距上一轮开轮不小于最小间隔：{second_gap:?}"
    );
    assert!(
        !probes.iter().any(|p| {
            *p > started[0] + Duration::from_millis(5)
                && *p < started[0] + gap - Duration::from_millis(5)
        }),
        "间隔之内不探测"
    );
}

/// 静置期内新到的标记被静置后的那次取走吸收（值丢弃）：只开一轮唤醒轮。
/// 第二枚在取到第一枚的同一时刻放回「库」——等价于静置期内的任意时刻。
#[tokio::test]
async fn a_marker_arriving_during_settle_is_absorbed() {
    let (rounds, _, _) = run(
        Duration::ZERO,
        None,
        0,
        |f| {
            f.lock().unwrap().reseed_with = Some("late");
            mark_after(f, Duration::from_millis(80), "w1");
        },
        Duration::from_millis(500),
    )
    .await;
    assert_eq!(
        rounds,
        vec![(true, None), (false, Some("w1".into()))],
        "静置期内的 late 被吸收：不开第二轮，标记值仍是第一次取到的"
    );
}

/// 取标记报错：只告警，循环存活，下一个轮询点接着取。
#[tokio::test]
async fn probe_errors_do_not_kill_the_loop() {
    let (rounds, _, _) = run(
        Duration::ZERO,
        None,
        3,
        |f| mark_after(f, Duration::from_millis(80), "w1"),
        Duration::from_millis(500),
    )
    .await;
    assert_eq!(rounds, vec![(true, None), (false, Some("w1".into()))]);
}
```

`sched.rs` 末尾追加测试模块声明：

```rust

#[cfg(test)]
#[path = "sched_tests.rs"]
mod tests;
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test -p lingtai-server --lib sched::tests`
Expected: 编译失败（`cannot find function 'spawn_tick_loop_with_wake'` / `WakePoll` / `boxed_wake`）

- [ ] **Step 3: 实现**

`sched.rs` 的 `spawn_tick_loop` 之后（测试模块声明之前）追加。四个新项各带一行 `#[allow(dead_code)]`：它们在 Task 6 接线之前没有调用点，带上才能让这一笔提交过 clippy 门；Task 6 的提交把四行删掉：

```rust
/// 唤醒轮询参数（[`spawn_tick_loop_with_wake`]）：轮询间隔、取到标记后的
/// 静置期、相邻两轮的最小开轮间隔。
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WakePoll {
    pub poll: Duration,
    pub settle: Duration,
    pub min_gap: Duration,
}

/// 取走唤醒标记的单轮 future：`Ok(Some(标记值))` = 取到，`Ok(None)` = 没有。
#[allow(dead_code)]
pub(crate) type WakeFuture<'a> =
    Pin<Box<dyn Future<Output = anyhow::Result<Option<String>>> + Send + 'a>>;

/// 取标记 future 的装箱点（闭包返回位的类型收口）。
#[allow(dead_code)]
pub(crate) fn boxed_wake<'a, F: Future<Output = anyhow::Result<Option<String>>> + Send + 'a>(
    fut: F,
) -> WakeFuture<'a> {
    Box::pin(fut)
}

/// [`spawn_tick_loop`] 的可唤醒变体：按 `wake.poll` 轮询唤醒标记（`take_wake`
/// 取走即消费），取到就多开一轮、把标记值交给 tick。定时轮也顺手取走标记、
/// 最小间隔内不探测——规则全文见 docs/architecture.md 的 dream 调度一节。
#[allow(dead_code)]
pub(crate) fn spawn_tick_loop_with_wake<T, P>(
    sched_name: &'static str,
    interval_secs: u64,
    wake: WakePoll,
    err_msg: &'static str,
    prologue: P,
    mut tick: impl for<'a> FnMut(&'a mut T, bool, Option<&'a str>) -> TickFuture<'a> + Send + 'static,
    mut take_wake: impl for<'a> FnMut(&'a mut T) -> WakeFuture<'a> + Send + 'static,
) -> tokio::task::JoinHandle<()>
where
    T: Send + 'static,
    P: FnOnce() -> Option<T> + Send + 'static,
{
    tokio::spawn(async move {
        let Some(mut state) = prologue() else { return };
        let mut ticker = tokio::time::interval(Duration::from_secs(interval_secs));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip); // 慢轮不补跑
        let mut poller = tokio::time::interval(wake.poll);
        poller.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut first = true;
        let mut last_round: Option<std::time::Instant> = None;
        loop {
            let marker = tokio::select! {
                biased;
                _ = ticker.tick() => {
                    // 定时轮也取走标记：轮内会处理全部新内容，留着只会多开一轮
                    if let Err(e) = take_wake(&mut state).await {
                        tracing::warn!(error = %e, "{} scheduler: 取走唤醒标记失败（本轮照跑）", sched_name);
                    }
                    None
                }
                _ = poller.tick() => {
                    // 最小间隔之内不探测：标记留在原地，只延迟不丢失
                    if last_round.is_some_and(|t| t.elapsed() < wake.min_gap) {
                        continue;
                    }
                    let marker = match take_wake(&mut state).await {
                        Ok(marker) => marker,
                        Err(e) => {
                            tracing::warn!(error = %e, "{} scheduler: 取走唤醒标记失败（下个轮询点再试）", sched_name);
                            continue;
                        }
                    };
                    let Some(marker) = marker else { continue };
                    // 静置：同一次采集的其余部分还在逐段落库
                    tokio::time::sleep(wake.settle).await;
                    if let Err(e) = take_wake(&mut state).await {
                        tracing::warn!(error = %e, "{} scheduler: 取走唤醒标记失败（本轮照跑）", sched_name);
                    }
                    Some(marker)
                }
            };
            last_round = Some(std::time::Instant::now());
            metrics::counter!("lingtai_scheduler_ticks_total", "scheduler" => sched_name)
                .increment(1);
            if let Err(e) = tick(&mut state, first, marker.as_deref()).await {
                tracing::warn!(error = %e, "{}", err_msg);
            }
            first = false;
        }
    })
}
```

- [ ] **Step 4: 跑测试确认通过**

Run: `cargo test -p lingtai-server --lib sched::tests`
Expected: PASS（6 passed）。连跑三遍确认不闪红：`for i in 1 2 3; do cargo test -p lingtai-server --lib sched::tests || break; done`

- [ ] **Step 5: lint 与提交**

Run: `cargo clippy -p lingtai-server --all-targets -- -D warnings && cargo fmt --all -- --check`
Expected: 无输出（fmt 若要重排新代码，跑 `cargo fmt --all` 后再 `--check`）

```bash
git -C /private/tmp/lt-bench-k-wt add crates/lingtai-server/src/sched.rs crates/lingtai-server/src/sched_tests.rs
git -C /private/tmp/lt-bench-k-wt commit -m "feat(server): tick 循环骨架加可唤醒变体——轮询唤醒标记、定时轮顺手取走、最小间隔内只延迟不丢"
```

---

### Task 6: dream 接线

**Files:**
- Modify: `crates/lingtai-server/src/dream_sched.rs`（`use` 段 L38-43、常量区 L45-46、`spawn_dream_scheduler_with_chat_slot` L147-255、`dream_tick` L262 与 L292-293）
- Test: `crates/lingtai-server/tests/dream_sched.rs`（import L13；文件末尾追加两个用例）

**Interfaces:**
- Consumes: Task 5 的 `WakePoll` / `spawn_tick_loop_with_wake` / `boxed_wake`；Task 7 的 `lingtai_dream::WAKE_KEY`（本任务先加常量，Task 7 用）
- Produces: `dream_sched::WAKE: WakePoll`；`dream_sched::WakePoll`（再导出）；`pub fn spawn_dream_scheduler_with_wake(state, cfg, chats, wake) -> JoinHandle<()>`

- [ ] **Step 1: 写测试（先失败）**

`tests/dream_sched.rs` 的 L13 改为：

```rust
use lingtai_server::dream_sched::{
    DreamChats, DreamChatsSlot, WAKE, WakePoll, spawn_dream_scheduler,
    spawn_dream_scheduler_with_wake,
};
```

同文件的 `fn buf_string` 函数之后加。全局 subscriber 只能装一次：既有的 `dream_scheduler_encode_log_carries_parse_retried` 自己装了一个并断言日志，新用例再装会让后跑的那个 `expect` 失败——所以改成断言日志的两个用例共用一份缓冲：

```rust
/// 本二进制的日志捕获缓冲：全局 subscriber 只能装一次——断言日志的测试
/// 都从这取，先到的测试装、后到的直接用。
fn global_log_buf() -> SharedBuf {
    static BUF: std::sync::OnceLock<SharedBuf> = std::sync::OnceLock::new();
    BUF.get_or_init(|| {
        let buf = SharedBuf(Default::default());
        let sub = tracing_subscriber::fmt()
            .with_writer(buf.clone())
            .with_ansi(false)
            .finish();
        tracing::subscriber::set_global_default(sub).expect("本二进制只在这里装全局 subscriber");
        buf
    })
    .clone()
}
```

既有用例 `dream_scheduler_encode_log_carries_parse_retried` 里装 subscriber 的六行

```rust
    let buf = SharedBuf(Default::default());
    let sub = tracing_subscriber::fmt()
        .with_writer(buf.clone())
        .with_ansi(false)
        .finish();
    tracing::subscriber::set_global_default(sub).expect("本二进制仅此测试装全局 subscriber");
```

替换为 `    let buf = global_log_buf();`；它文档注释里的「本二进制内仅此测试装 subscriber，」改为「subscriber 经 [`global_log_buf`] 只装一次，」。

文件末尾追加：

```rust

// ---- 压缩边界唤醒：标记落库即开轮，不等定时轮 ----

/// 测试用的短轮询参数（生产值见 WAKE，另有钉死用例）。
fn quick_wake() -> WakePoll {
    WakePoll {
        poll: Duration::from_millis(50),
        settle: Duration::from_millis(50),
        min_gap: Duration::from_millis(200),
    }
}

/// 假 chat：LLM 说「没有值得记的」——本轮 0 条记忆但会调 chat、水位推进。
async fn fake_chat(cfg: &mut ServeConfig) -> wiremock::MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{"message": {"role": "assistant", "content": "[]"}}]
        })))
        .mount(&server)
        .await;
    cfg.llm.chat = Some(ChatCfg {
        base_url: server.uri(),
        model: "test-chat-model".into(),
        api_key: None,
        enable_thinking: None,
    });
    server
}

/// 定时轮远未到时置标记：唤醒轮在秒级开跑并推进水位；标记被取走；
/// 开轮一行 info 带标记值。
#[tokio::test]
async fn wake_marker_runs_a_round_long_before_the_timer() {
    let dir = tempfile::tempdir().unwrap();
    let state = test_state(dir.path());
    let mut cfg = ServeConfig::default();
    cfg.dream.schedule_secs = 3600;
    let _server = fake_chat(&mut cfg).await;
    let buf = global_log_buf();
    let slot: DreamChatsSlot =
        std::sync::Arc::new(std::sync::RwLock::new(DreamChats::build(&cfg.llm)));
    let task = spawn_dream_scheduler_with_wake(state.clone(), &cfg, slot, quick_wake());
    // 等开机的首轮定时轮跑完（库里没有会话，它什么都不做）
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(
        state
            .lt
            .store
            .get_dream_state("enc:o:default")
            .await
            .unwrap()
            .is_none(),
        "定时轮之后、唤醒之前没有东西可编码"
    );
    let t_id = upsert_transcript(&state.lt).await;
    state
        .lt
        .store
        .set_dream_state(lingtai_dream::WAKE_KEY, "wake-1")
        .await
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if state
            .lt
            .store
            .get_dream_state("enc:o:default")
            .await
            .unwrap()
            .is_some()
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "5 秒内唤醒轮应推进水位（定时轮在 3600 秒外）"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(
        state
            .lt
            .store
            .get_dream_state("enc:o:default")
            .await
            .unwrap()
            .as_deref(),
        Some(t_id.as_str())
    );
    assert!(
        state
            .lt
            .store
            .get_dream_state(lingtai_dream::WAKE_KEY)
            .await
            .unwrap()
            .is_none(),
        "标记取走即消费"
    );
    let logs = buf_string(&buf);
    assert!(
        logs.lines()
            .any(|l| l.contains("dream 唤醒轮：压缩边界采集触发") && l.contains("wake=wake-1")),
        "唤醒轮开轮一行 info（带标记值）：{logs}"
    );
    task.abort();
}

/// 生产轮询参数钉死：5 + 8 = 压缩后到开轮的最坏时延 13 秒；唤醒轮至多每分钟一轮。
#[test]
fn wake_poll_production_values_are_pinned() {
    assert_eq!(
        WAKE,
        WakePoll {
            poll: Duration::from_secs(5),
            settle: Duration::from_secs(8),
            min_gap: Duration::from_secs(60),
        }
    );
}
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test -p lingtai-server --test dream_sched wake`
Expected: 编译失败（`spawn_dream_scheduler_with_wake` / `WAKE` / `WAKE_KEY` 未定义）

- [ ] **Step 3: 实现**

`crates/lingtai-dream/src/lib.rs` 的 `PASS_ORDER` 常量之后加：

```rust
/// 压缩边界唤醒标记的 dream_state 键：serve 的 capture 在带 `compact` 标记
/// 的采集落库后写入，dream 调度循环取走即开一轮——采集与提炼可以不在同一
/// 进程，标记走库；前缀不是 owner 命名空间，用户数据抹除不碰它。
pub const WAKE_KEY: &str = "wk:dream";
```

`dream_sched.rs`：

`use std::sync::Arc;` 之后加 `use std::time::Duration;`；`use crate::sched;` 改为：

```rust
use crate::sched;
pub use crate::sched::WakePoll;
```

`ENCODE_BATCH` 常量之后加：

```rust
/// 压缩边界唤醒的轮询参数：poll + settle = 压缩后到开轮的最坏时延；settle
/// 留给同一次采集的其余段落库；min_gap 界住唤醒轮频率（标记不丢只延迟）。
pub const WAKE: WakePoll = WakePoll {
    poll: Duration::from_secs(5),
    settle: Duration::from_secs(8),
    min_gap: Duration::from_secs(60),
};
```

`spawn_dream_scheduler_with_chat_slot` 整个函数（L147-255）替换为下面两个函数——第一个只做转发，第二个是原函数体、改动处用 `// ← 改` 标出：

```rust
/// [`spawn_dream_scheduler`] 的槽注入形态（serve 组合根用：槽句柄同时
/// 收集进模型接入热刷新面；其余调用面走旧签名——行为零漂移）。
pub fn spawn_dream_scheduler_with_chat_slot(
    state: AppState,
    cfg: &ServeConfig,
    chats: DreamChatsSlot,
) -> tokio::task::JoinHandle<()> {
    spawn_dream_scheduler_with_wake(state, cfg, chats, WAKE)
}

/// 同上，唤醒轮询参数由调用方给（集成测试传短时长；生产取 [`WAKE`]）。
pub fn spawn_dream_scheduler_with_wake(
    state: AppState,
    cfg: &ServeConfig,
    chats: DreamChatsSlot,
    wake: WakePoll,
) -> tokio::task::JoinHandle<()> {
    // …（原 with_chat_slot 的函数体原样保留，只改下面两处）…
```

原函数体里的第一处改动：`sched::spawn_tick_loop(` 改为 `sched::spawn_tick_loop_with_wake(`，并在 `"dream",` 与 `schedule_secs,` 两个实参之后插入 `wake,`。第二处改动：末尾的 tick 闭包

```rust
        |st: &mut DreamLoop, _first: bool| sched::boxed(dream_tick(st.clone())),
    )
}
```

替换为：

```rust
        |st: &mut DreamLoop, _first, wake| {
            sched::boxed(dream_tick(st.clone(), wake.map(str::to_string)))
        },
        |st: &mut DreamLoop| {
            let store = Arc::clone(&st.lt.store);
            sched::boxed_wake(async move { store.take_dream_state(lingtai_dream::WAKE_KEY).await })
        },
    )
}
```

`dream_tick` 的签名改为 `async fn dream_tick(st: DreamLoop, wake: Option<String>) -> anyhow::Result<()> {`，并在 `lt.set_dream_run_context(&run_id);` 之后加：

```rust
    // 唤醒轮至多每分钟一轮：一行 info 是「为什么这一轮跑了」的排障锚，
    // 其余日志沿用稳态安静
    if let Some(wake) = wake.as_deref() {
        metrics::counter!("lingtai_dream_wake_rounds_total").increment(1);
        tracing::info!(run_id = %run_id, wake = %wake, "dream 唤醒轮：压缩边界采集触发");
    }
```

同文件单测里的另一个调用点 `        dream_tick(st).await.unwrap();` 改为 `        dream_tick(st, None).await.unwrap();`。

`crates/lingtai-server/src/sched.rs`：删掉 Task 5 留下的四行 `#[allow(dead_code)]`（四个新项此时都有调用点了）。

- [ ] **Step 4: 跑测试确认通过**

Run: `cargo test -p lingtai-server --test dream_sched`
Expected: 全绿（既有 11 个 + 新增 2 个 = 13）。连跑三遍 `wake_marker_runs_a_round_long_before_the_timer` 确认不闪红。

- [ ] **Step 5: lint 与提交**

Run: `cargo clippy -p lingtai-server -p lingtai-dream --all-targets -- -D warnings && cargo fmt --all -- --check`
Expected: 无输出

```bash
git -C /private/tmp/lt-bench-k-wt add crates/lingtai-dream/src/lib.rs crates/lingtai-server/src/dream_sched.rs crates/lingtai-server/src/sched.rs crates/lingtai-server/tests/dream_sched.rs
git -C /private/tmp/lt-bench-k-wt commit -m "feat(server): dream 调度器改走可唤醒循环——压缩边界采集落库后秒级开轮，定时轮顺手取走标记，唤醒轮至多每分钟一轮"
```

---

### Task 7: capture 落唤醒标记

**Files:**
- Modify: `crates/lingtai-server/src/api/memories.rs`（`capture` 的 rustdoc 932-948 末尾加两行；`capture` handler 末段 971-975 的五行换成落标记的 match）
- Test: `crates/lingtai-server/tests/transcripts.rs`（文件末尾追加三个用例）

**Interfaces:**
- Consumes: `lingtai_dream::WAKE_KEY`（Task 6 已加）
- Produces: wire 加法键 `payload.compact`（严格布尔 true 才生效）

- [ ] **Step 1: 写测试（先失败）**

`tests/transcripts.rs` 末尾追加：

```rust

// ---- 压缩边界采集：落库后留 dream 唤醒标记 ----

/// 一份带占位符的 capture 请求体；`"COMPACT"` 换成想要的键片段。
const COMPACT_CAPTURE: &str = r#"{"kind":"transcript","payload":{"machine":"mac-k","project":"lingtai","session_id":"s-compact","agent":"claude-code","content":"压缩前的一段对话""COMPACT"}}"#;

/// 发一次 capture，返回（状态码, 库里的唤醒标记）。
async fn capture_and_marker(body: String) -> (StatusCode, Option<String>) {
    let data = DataDir::new();
    let st = state_with(data.path());
    let lt = st.lt.clone();
    let resp = build_router(st)
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/capture")
                .header("content-type", "application/json")
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    let marker = lt
        .store
        .get_dream_state(lingtai_dream::WAKE_KEY)
        .await
        .unwrap();
    (resp.status(), marker)
}

/// 带 `compact: true` → 204、行照常落库、dream_state 里有唤醒标记（值 = ULID）。
#[tokio::test]
async fn capture_with_compact_sets_the_wake_marker() {
    let data = DataDir::new();
    let st = state_with(data.path());
    let lt = st.lt.clone();
    let resp = build_router(st)
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/capture")
                .header("content-type", "application/json")
                .body(Body::from(
                    COMPACT_CAPTURE.replace("\"COMPACT\"", ",\"compact\":true"),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    let rows = lt
        .store
        .unprocessed_transcripts(None, 10, false)
        .await
        .unwrap();
    assert_eq!(rows.len(), 1, "采集照常落库");
    let marker = lt
        .store
        .get_dream_state(lingtai_dream::WAKE_KEY)
        .await
        .unwrap()
        .expect("落库后有唤醒标记");
    assert_eq!(marker.len(), 26, "标记值是 ULID：{marker}");
}

/// 缺键、false、字符串 "true"（不是严格布尔）→ 都 204、都不置标记。
#[tokio::test]
async fn capture_without_a_true_compact_leaves_no_marker() {
    for keys in ["", ",\"compact\":false", ",\"compact\":\"true\""] {
        let (status, marker) =
            capture_and_marker(COMPACT_CAPTURE.replace("\"COMPACT\"", keys)).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "键片段 {keys:?}");
        assert!(marker.is_none(), "键片段 {keys:?} 不该置标记：{marker:?}");
    }
}

/// 采集被拒（at 畸形 → 400）时不置标记。
#[tokio::test]
async fn rejected_capture_leaves_no_marker() {
    let (status, marker) = capture_and_marker(COMPACT_CAPTURE.replace(
        "\"COMPACT\"",
        ",\"compact\":true,\"at\":\"not-a-timestamp\"",
    ))
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(marker.is_none(), "没落库就不置标记：{marker:?}");
}
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test -p lingtai-server --test transcripts capture_with_compact`
Expected: FAIL——`落库后有唤醒标记` 的 expect panic

- [ ] **Step 3: 实现**

`memories.rs` 两处：

1. `capture` 的 rustdoc 末行 `/// `lt:t:` 溯源照常），encode 门下推排除（不可信会话不进提炼）。` 之后加两行：

```rust
/// transcript payload 可选 `compact`（bool，缺省 false）= 压缩边界的采集：
/// 落库后留 dream 唤醒标记，提炼不等下一个定时轮。
```

2. owner 守卫块之后、从 `    match capture_event(&st.lt, ev, &actor, &owner).await {` 起到函数收尾的 `}` 为止的五行

```rust
    match capture_event(&st.lt, ev, &actor, &owner).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => error_response(e),
    }
}
```

替换为下面整段（owner 守卫块 `let declared = …` 起到 `    };` 都不动）：

```rust
    // 压缩边界的采集（payload.compact 严格布尔 true）：落库后留唤醒标记，
    // dream 调度循环取走即开一轮——不等下一个定时轮。采集与提炼可以不在
    // 同一进程，标记走库；旧 serve 忽略这个键，混用安全。
    let compact = ev.kind == "transcript"
        && ev
            .payload
            .get("compact")
            .and_then(serde_json::Value::as_bool)
            == Some(true);
    let session_id = ev
        .payload
        .get("session_id")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    match capture_event(&st.lt, ev, &actor, &owner).await {
        Ok(()) => {
            if compact {
                let wake = ulid::Ulid::new().to_string();
                match st
                    .lt
                    .store
                    .set_dream_state(lingtai_dream::WAKE_KEY, &wake)
                    .await
                {
                    Ok(()) => tracing::debug!(
                        wake = %wake,
                        session_id = session_id.as_deref().unwrap_or(""),
                        "capture：压缩边界采集已落库，留 dream 唤醒标记"
                    ),
                    Err(e) => tracing::warn!(
                        error = %e,
                        "capture：写 dream 唤醒标记失败（下次定时轮兜底）"
                    ),
                }
            }
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => error_response(e),
    }
}
```

- [ ] **Step 4: 跑测试确认通过**

Run: `cargo test -p lingtai-server --test transcripts capture_`
Expected: PASS（既有 `capture_*` 用例 + 新增 3 个）

- [ ] **Step 5: lint 与提交**

Run: `cargo clippy -p lingtai-server --all-targets -- -D warnings && cargo fmt --all -- --check`
Expected: 无输出

```bash
git -C /private/tmp/lt-bench-k-wt add crates/lingtai-server/src/api/memories.rs crates/lingtai-server/tests/transcripts.rs
git -C /private/tmp/lt-bench-k-wt commit -m "feat(server): capture 的压缩标记采集落库后写 dream 唤醒标记——api 角色收采集、worker 角色被唤醒"
```

---

### Task 8: 文档两语

**Files:**
- Modify: `docs/api.md`、`docs/api.zh-CN.md`（`/api/capture` 的 payload 键清单与 `untrusted` 说明 L121-122；CLI 速查的 `session flush` 行 en L657 / zh L658；`Capturing session text` / `采集会话原文` 条目 L168）
- Modify: `docs/architecture.md`、`docs/architecture.zh-CN.md`（§7.1 末尾 en L1165 / zh L1086 之后；指标清单的 ticks 行 en L1495 / zh L1413 之后）
- Modify: `docs/integrations.md`（precompact 条目 L75 与 L79；采集触发表 L115 之后）、`docs/integrations.zh-CN.md`（precompact 条目 L71；采集触发表 L106 之后）
- Modify: `docs/deployment.md` L290、`docs/deployment.zh-CN.md` L289
- Modify: `docs/frozen-contracts.md`（第 10 条 L42 之后）、`docs/frozen-contracts.zh-CN.md`（第 10 条 L35 之后）
- Modify: `docs/configuration.md` L230、`docs/configuration.zh-CN.md` L230

**Interfaces:** 无代码接口；内容以 spec §3 为准。两个语言版本是同一条目：下面每段标明落到哪个文件；一律行内编辑（表格行、列表项都不要断行），「改为」指把引号里的原文整段换掉。

- [ ] **Step 1: `docs/api.md` 与 `docs/api.zh-CN.md`**

1. 两份的 L121 里 `at?, owner?, untrusted?}` 改为 `at?, owner?, untrusted?, compact?}`。
2. L122（`untrusted` 那条）之后各加一条。

`docs/api.md`：

```markdown
- the optional `compact` boolean (default false) marks a capture that a compaction boundary triggered (the PreCompact hook's registration): once the row lands, serve writes the `wk:dream` wake marker and the dream scheduler runs a round within about 13 seconds instead of waiting for `[dream] schedule_secs`; an older serve ignores the key
```

`docs/api.zh-CN.md`：

```markdown
- 可选 `compact`（布尔，缺省 false）标记这次采集来自压缩边界（PreCompact hook 的登记）：行落库后 serve 写 dream_state 键 `wk:dream`，dream 调度循环取到标记即开一轮提炼（最坏约 13 秒后），不等 `[dream] schedule_secs`；旧 serve 忽略该键
```

3. CLI 速查的 `session flush` 行（`docs/api.md` L657、`docs/api.zh-CN.md` L658），每份两处：

- 用法单元里 `` `session flush [--enqueue \| --spawn \| --drain \| --status]` `` 改为 `` `session flush [--enqueue [--compact] \| --spawn \| --drain \| --status]` ``（两份相同）；
- `docs/api.md`：`it conflicts with `--enqueue` / `--status`). See [docs/integrations.md](integrations.md) §3.1 |` 改为：

```markdown
it conflicts with `--enqueue` / `--status`). `--compact` only pairs with `--enqueue`: the registration comes from the PreCompact hook (a compaction boundary), so every segment the drainer posts carries the `compact` marker. See [docs/integrations.md](integrations.md) §3.1 |
```

- `docs/api.zh-CN.md`：`与 `--enqueue` / `--status` 互斥）。见 [docs/integrations.md](integrations.zh-CN.md) §3.1 |` 改为：

```markdown
与 `--enqueue` / `--status` 互斥）。`--compact` 只与 `--enqueue` 连用：登记来自 PreCompact hook（压缩边界），投递的每一段带 `compact` 标记。见 [docs/integrations.md](integrations.zh-CN.md) §3.1 |
```

4. L168 的采集单点条目：

- `docs/api.md`：`where `lingtai session ingest` and the session-end hook's drainer post segment by segment` 改为 `where `lingtai session ingest`, the session-end hook's drainer, and the pre-compaction hook's drainer post segment by segment`；
- `docs/api.zh-CN.md`：`` `lingtai session ingest` 与会话结束 hook 的投递进程逐段 POST `` 改为 `` `lingtai session ingest` 与会话结束、压缩前两个 hook 的投递进程逐段 POST ``。

- [ ] **Step 2: `docs/architecture.md` 与 `docs/architecture.zh-CN.md`**

§7.1 末尾：最后一个小节行之后各加一个顶层列表项（紧接在那一行后面，另起一行）——`docs/architecture.md` 是 L1165 那行 `  - the read face is `GET /api/dream/runs`…`，`docs/architecture.zh-CN.md` 是 L1086 那行 `  - 读面 = `GET /api/dream/runs`…`）各加一个顶层列表项（另起一行，前面留一个空行不需要——紧接在那一行后面）：

`docs/architecture.md`：

```markdown
- **Compaction wake** (2026-12-16): the Claude Code PreCompact hook registers the current session before every compaction (`session flush --enqueue --compact`); each segment the drainer posts carries the additive key `compact`. After such a capture lands, the serve `capture` handler writes the single `dream_state` key `wk:dream` (a fresh ULID) — the api role receives captures while the worker role runs dream, so the marker travels through the database. The dream loop (`sched::spawn_tick_loop_with_wake`) follows five rules: (1) it polls every 5 seconds; (2) every round, timer rounds included, takes the marker first (the round handles all new content); (3) after taking a marker it settles for 8 seconds (one capture is posted segment by segment), takes again to absorb anything that arrived meanwhile, then runs the wake round; (4) within 60 seconds of the previous round's start it does not even probe — the marker is delayed, never dropped; (5) a failed probe only warns. Worst case from compaction to round start is 13 seconds; wake rounds run at most once a minute and log one `info` line (`dream 唤醒轮：压缩边界采集触发`, with `run_id` and the marker value) plus `lingtai_dream_wake_rounds_total`. Segments that land after the settle window re-set the marker and are picked up by the follow-up round. Premise (measured on Claude Code v2.1.337): the transcript is append-only across compaction, so capturing at compaction and again at session end classifies as Growth.
```

`docs/architecture.zh-CN.md`：

```markdown
- **压缩边界唤醒**（2026-12-16）：Claude Code 的 PreCompact hook 在每次压缩前把当前会话登记进待发队列（`session flush --enqueue --compact`），投递的每段带加法键 `compact`。这类采集落库后，serve 的 `capture` 写 dream_state 单键 `wk:dream`（值为新 ULID）——api 角色收采集、worker 角色跑 dream，标记走库。dream 循环（`sched::spawn_tick_loop_with_wake`）五条规则：① 每 5 秒轮询一次；② 任何一轮开轮前都 `take` 走标记——定时轮也取（轮内会处理全部新内容）；③ 取到后静置 8 秒（同一次采集逐段上送），静置结束再取一次吸收新到的，然后开唤醒轮；④ 距上一轮开轮不足 60 秒不探测——标记只延迟不丢失；⑤ 探测出错只告警。压缩后到开轮最坏 13 秒；唤醒轮至多每分钟一轮，开轮一行 info（`dream 唤醒轮：压缩边界采集触发`，带 `run_id` 与标记值）并计 `lingtai_dream_wake_rounds_total`。晚于静置期落库的段会再置标记，由补轮提炼。前提（Claude Code v2.1.337 实测）：会话记录在压缩后只追加，压缩时采 + 结束时再采判 Growth。
```

指标清单：ticks 那行（`docs/architecture.md` L1495、`docs/architecture.zh-CN.md` L1413，本身不动）之后各加一行。

`docs/architecture.md`：

```markdown
- `lingtai_dream_wake_rounds_total` — dream rounds started because a compaction-boundary capture set the `wk:dream` wake marker; such rounds also count in `lingtai_scheduler_ticks_total{scheduler="dream"}`;
```

`docs/architecture.zh-CN.md`：

```markdown
- `lingtai_dream_wake_rounds_total`——压缩边界采集置了 `wk:dream` 唤醒标记而开跑的 dream 轮数；这类轮同样计入 `lingtai_scheduler_ticks_total{scheduler="dream"}`；
```

- [ ] **Step 3: `docs/integrations.md` 与 `docs/integrations.zh-CN.md`**

1. `docs/integrations.md` 的 precompact 条目两处：

- L75 整行 `- **`hooks/precompact.sh`**: prints a plain-text pre-compaction context hint to stdout.` 改为：

```markdown
- **`hooks/precompact.sh`**: registers the compaction, then prints a plain-text pre-compaction context hint to stdout. The registration runs first: `printf '%s' "$input" | lingtai session flush --enqueue --compact` hands the hook JSON to the pending queue (millisecond-level and local — no transcript read, no network; a detached drainer delivers, see `session-end.sh`), and every failure is swallowed so the hint and the compaction are never affected. Each segment the drainer posts carries the `compact` marker, so serve wakes the dream scheduler after it lands instead of waiting for the next timer round.
```

- L79 `  lingtai missing / failing / empty index exits 0 silently — it never blocks compaction.` 改为：

```markdown
  lingtai missing / failing / empty index exits 0 silently — it never blocks compaction. Changed 2026-12-16: hooks are embedded in the binary, so re-run `lingtai install claude-code` after upgrading — an old hook simply does not register.
```

2. `docs/integrations.zh-CN.md` L71 是一整行，两处：

- 开头的 `- **`hooks/precompact.sh`**：明文 stdout 输出压缩前上下文提示。` 改为：

```markdown
- **`hooks/precompact.sh`**：先登记压缩边界，再输出纯文本的压缩前上下文提示。登记在前：`printf '%s' "$input" | lingtai session flush --enqueue --compact` 把 hook JSON 原样交给待发队列（毫秒级、纯本地——不读会话文件、不碰网络；脱离的后台进程投递，见 `session-end.sh`），任何失败都被吸收，绝不影响提示输出与压缩本身。投递的每一段带 `compact` 标记，serve 落库后即唤醒 dream，不等下一个定时轮。
```

- 该行结尾的 `lingtai 缺失 / 失败 / 空索引静默退出 0，绝不阻塞压缩。` 改为：

```markdown
lingtai 缺失 / 失败 / 空索引静默退出 0，绝不阻塞压缩。2026-12-16 变更：hook 嵌在二进制里，升级后须重跑 `lingtai install claude-code`——旧 hook 不登记、功能静默不生效。
```

3. 采集触发表（三列：路径 / 触发 / 适用形态）：`session-end.sh` 那一行之后各加一行——`docs/integrations.md` 在 L115 之后，`docs/integrations.zh-CN.md` 在 L106 之后。

`docs/integrations.md`：

```markdown
| Claude Code hook `precompact.sh` | Event-driven at every compaction boundary (`/compact` and auto-compact): the hook only registers (`lingtai session flush --enqueue --compact`) and the detached drainer posts segment by segment with the `compact` marker; serve wakes the dream scheduler once it lands | Any form with the Claude Code hooks installed (remote serve included) |
```

`docs/integrations.zh-CN.md`：

```markdown
| Claude Code hook `precompact.sh` | 每个压缩边界事件触发一次（`/compact` 与自动压缩）；hook 只登记（`lingtai session flush --enqueue --compact`），脱离 hook 的后台进程逐段上送并带 `compact` 标记，serve 落库后唤醒 dream | 装了 Claude Code hooks 的任何形态（含远程 serve） |
```

- [ ] **Step 4: `docs/deployment.md` L290 与 `docs/deployment.zh-CN.md` L289**

「待人工验收」清单里 Claude Code 全链路那一行，括号里补一句（两行各自整行替换）。

`docs/deployment.md`：`- Claude Code full chain (SessionEnd→transcripts→dream→review→generate + the three PreCompact items);` 改为：

```markdown
- Claude Code full chain (SessionEnd→transcripts→dream→review→generate + the three PreCompact items; the compaction-boundary registration and the dream wake are covered by the behavior gate, see [testing.md](testing.md));
```

`docs/deployment.zh-CN.md`：`- Claude Code 全链路（SessionEnd→transcripts→dream→review→generate + PreCompact 三项）；` 改为：

```markdown
- Claude Code 全链路（SessionEnd→transcripts→dream→review→generate + PreCompact 三项；压缩边界登记与 dream 唤醒由行为门覆盖，见 [testing.md](testing.zh-CN.md)）；
```

- [ ] **Step 5: `docs/frozen-contracts.md` 与 `docs/frozen-contracts.zh-CN.md`**

时代契约面的第 10 条（`docs/frozen-contracts.md` L42、`docs/frozen-contracts.zh-CN.md` L35，各是一整行）之后各加第 11 条（第 10 条与其后的空行都保留）。

`docs/frozen-contracts.md`：

```markdown
11. **`POST /api/capture` additive key and PreCompact hook behavior change** (2026-12-16, compaction-boundary wake batch): the transcript payload gains an optional `compact` boolean (default false) — when true, a successful landing writes the `dream_state` key `wk:dream` and the dream scheduler runs a round as soon as it takes it (previously timer rounds only); CLI `session flush --enqueue` gains an optional `--compact`; `precompact.sh` now registers the current session before printing the index. An old serve ignores `compact` and an old CLI rejects `--compact` as an unknown flag (already swallowed inside the hook), so mixed versions are safe; re-run `lingtai install claude-code` after upgrading.
```

`docs/frozen-contracts.zh-CN.md`：

```markdown
11. **`POST /api/capture` 加法键与 PreCompact hook 行为变更**（2026-12-16，压缩边界联动批）：transcript payload 加可选 `compact`（布尔，缺省 false）——为 true 时落库后写 dream_state 键 `wk:dream`，dream 调度循环取到即开一轮（原先只有定时轮）；CLI `session flush --enqueue` 加可选 `--compact`；`precompact.sh` 在输出索引前先登记当前会话。旧 serve 忽略 `compact`、旧 CLI 把 `--compact` 当未知旗标（hook 里已吸收），新旧混用安全；升级后须重跑 `lingtai install claude-code`。
```

- [ ] **Step 6: `docs/configuration.md` L230 与 `docs/configuration.zh-CN.md` L230**

`[dream] schedule_secs` 那一行各补半句（整行替换）。

`docs/configuration.md`：`| `dream.schedule_secs` | 3600 | Scheduling interval (clamped ≥1); **0 = dream scheduler off** |` 改为：

```markdown
| `dream.schedule_secs` | 3600 | Scheduling interval (clamped ≥1); **0 = dream scheduler off**; a compaction-boundary capture also wakes a round (architecture §7.1) |
```

`docs/configuration.zh-CN.md`：`| `dream.schedule_secs` | 3600 | 调度间隔（钳 ≥1）；**0 = dream 调度器关** |` 改为：

```markdown
| `dream.schedule_secs` | 3600 | 调度间隔（钳 ≥1）；**0 = dream 调度器关**；压缩边界的采集另会唤醒一轮（architecture §7.1） |
```

- [ ] **Step 7: 核对与提交**

Run:

```bash
cd /private/tmp/lt-bench-k-wt && for f in api architecture integrations deployment frozen-contracts configuration; do for l in "" .zh-CN; do printf '%s%s: ' "$f" "$l"; grep -c -E 'wk:dream|--compact|压缩边界|compaction-boundary' docs/$f$l.md; done; done; git -C /private/tmp/lt-bench-k-wt diff --name-only
```

Expected: 十二个文件每个计数 ≥ 1；`diff --name-only` 列出的恰好是这十二个文件（没有别的）。

```bash
git -C /private/tmp/lt-bench-k-wt add docs/api.md docs/api.zh-CN.md docs/architecture.md docs/architecture.zh-CN.md docs/integrations.md docs/integrations.zh-CN.md docs/deployment.md docs/deployment.zh-CN.md docs/frozen-contracts.md docs/frozen-contracts.zh-CN.md docs/configuration.md docs/configuration.zh-CN.md
git -C /private/tmp/lt-bench-k-wt commit -m "docs: 压缩边界联动 dream 两语记档——capture 加法键 compact、session flush --compact、precompact.sh 登记职责与升级须重装、唤醒循环规则与新计数器、时代契约第 11 条、schedule_secs 说明"
git -C /private/tmp/lt-bench-k-wt log --oneline -1
git -C /private/tmp/lt-bench-k-wt status --short
```

Expected: 提交落在 `bench-k-compact-wake`；最后一条 `status` 无输出。

---


### Task 9: 全量门、验收与变异核验（主控执行，不派实现者）

**Files:** 无新增；只读与临时变异（变异后必须 `git -C /private/tmp/lt-bench-k-wt checkout -- <文件>` 恢复，并确认 `git status` 干净）

- [ ] **Step 1: 全量门**

排队检查（别的会话有全量在跑就等它），然后在本机队列文件所记的私有 PG 库覆盖下跑 `scripts/test-all.sh`（DSN 含凭据，只在本机不入库的队列文件里，不写进任何提交物），日志落 `/tmp`。
Expected: 尾行 `== test-all EXIT rc=0 ==`，0 failed；记下 passed / 目标数。

- [ ] **Step 2: 验收**

Run: `scripts/accept-m3.sh`
Expected: `ALL PASS`

浏览器级 `scripts/ui-verify.sh` **不跑**：`static/` 与 `/app`、`/static`、`/login`、OAuth 授权流都没动（收口记档写明）。

- [ ] **Step 3: 变异核验（四个，每个先确认变异成立、再确认被杀）**

| 变异 | 做法 | 预期变红的用例 |
|---|---|---|
| m1 | `memories.rs` 里把 `if compact {` 改成 `if false && compact {` | `capture_with_compact_sets_the_wake_marker` |
| m2 | `dream_sched.rs` 的 `take_wake` 闭包把 `take_dream_state` 改成 `get_dream_state` | `sched::tests` 的 `the_timer_round_takes_a_stale_marker`、`a_marker_inside_the_minimum_gap_waits_without_being_dropped`（标记取不走 → 轮数或探测断言不符） |
| m3 | `flush.rs` 的 `if rec.compact && undescribed {` 改成 `if false {` | `compact_record_with_a_failed_image_description_is_not_delivered` |
| m4 | `precompact.sh` 里把登记那行挪到 `index=$(lingtai memory view …)` 之后 | `precompact_hook_registers_the_compaction_before_the_index` |

每个变异只跑对应 crate 的对应用例（不跑全量）；杀掉后恢复文件。

- [ ] **Step 4: 回到干净树**

Run: `git -C /private/tmp/lt-bench-k-wt status --short`
Expected: 空输出

---

### Task 10: 行为门与收口（主控执行，不派实现者）

行为门的装置、读数、通过线见 spec §5.3（K-B1～K-B4），开跑前在对话里报估时与费用。

- [ ] **Step 1: 建真二进制并跑行为探针**——`cargo build --release`（独立 `CARGO_TARGET_DIR`），`./target/release/lingtai session flush --help | grep -- '--compact'` 必须命中（确认二进制含本批改动）。
- [ ] **Step 2: K-B1**（桩 chat、两臂配对）——读数入账本；不过线即停、回 spec 修。
- [ ] **Step 3: K-B2**（api + worker 双进程，PG）。
- [ ] **Step 4: K-B3**（真实 Claude Code 真链路 + 前提复核，真模型）；(b) 软失效条数不为零即 FAIL，按 spec R-K-2 回退。
- [ ] **Step 5: K-B4**（只记读数）。
- [ ] **Step 6: 收口记档**——`docs/testing.md`(+zh) 新小节记四门读数；spec §八 补执行细节、审查轨迹、读数与尖端提交；`docs/milestones.md`(+zh) 补行；`docs/specs/README.md` 的状态改「已收口，停在合并确认点」。
- [ ] **Step 7: 停在合并确认点**——不合并、不推送；向用户报尖端提交、读数与遗留。
