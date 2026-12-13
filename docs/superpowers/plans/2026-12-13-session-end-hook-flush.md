# 会话结束 hook 根治（方案 C：hook 只登记、后台投递）实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 把 Claude Code 的 SessionEnd hook 缩成毫秒级的登记垫片，投递交给脱离 hook 生命周期的后台进程，走既有适配器路径（解析 → 脱敏 → 切段 → 逐段带 `at` 上送），一举消掉设计稿 §三 的 P1–P12。

**Architecture:** `lingtai session flush --enqueue` 读 hook 的 stdin，把「哪个文件、哪个会话」写成 `~/.lingtai/spool/pending/<哈希>.json`（临时文件 + rename），随即 `current_exe()` 起一个自成进程组、stdio 接空的 `lingtai session flush --drain`。`--drain` 对 `spool/.lock` 取排他文件锁保证单实例，按最旧优先逐条投递，失败分瞬时（留在队首、退避重试、几轮后退出）与永久（挪进 `spool/failed/`、附原因）；老 hook 留在 `~/.lingtai/outbox/` 的整文件载荷按同一条管线转送后删除。服务端零改动，`settings.json` 的 hook 形态不变。

**Tech Stack:** Rust（edition 2024 / 1.91）、clap、reqwest、tokio、serde、fs4 0.8（已在 Cargo.lock，声明成 `lingtai-cli` 的直接依赖）、bash hook 脚本、wiremock。

**Spec:** [2026-12-13-session-end-hook-design.md](../../specs/2026-12-13-session-end-hook-design.md)（方案 C；§七 裁定、§八 行为门）。账本：[2026-12-12-code-audit-fixes.md](../../specs/2026-12-12-code-audit-fixes.md) §九 / §十。

## 全局约束

- SessionEnd hook 的缺省预算是 1.5 秒：hook 路径上只允许「一次进程启动 + 一次小文件写」，不读会话文件、不碰网络、不做 JSON 以外的解析。
- 投递与 `lingtai session ingest` 用同一段代码（时间过滤 → 脱敏 → 切段 → capture 请求体），不另起一套口径。
- 段 id 形态 `<会话 id>-wNNN`、`at` 取窗首消息时间戳、`machine` 取 `machine_name()`、`owner` 不发送（服务端身份面）、`untrusted` 不设（自己的 Agent 会话是可信内容，与 `session ingest` 一致）。
- CLI 绝不直连 Store（铁则同 embed）；全量门 `--all-targets` 口径；改 `static/` 才跑浏览器级验证（本计划不改）。
- 用户可见文案双语，键落 `crates/lingtai-cli/locales/cli.yml`，键数守卫（`crates/lingtai-cli/src/cli/i18n.rs` 的 `cli_yml_keys_both_langs`）随动。
- rustdoc ≤ 3 行；生产文件 < 2000 行（`args.rs` 1884 行附近、`install.rs` 1876 行附近——都不要再往里堆）。
- **不跑真模型**：本计划没有任何步骤调 `claude -p` 上的真实模型；需要 Claude Code 本体的取证只用「本地桩模型端点」或留给用户手动跑（Task 0）。

## 开工复核（2026-12-13，对照 `d61b412d`）

计划里的事实断言落笔后逐条回码核过（防返工规约第一条）：

- `session/ingest.rs`：`HTTP_TIMEOUT` 是私有 `const`；`run_import_with` 里「(role, text, ts_raw) → 时间过滤 → 逐条脱敏 → `segment_session`」一段与 capture 请求体（`machine` / `project` / `session_id` / `agent` / `content` / `at`）确如 Task 1 所述；HTTP 客户端 = `lingtai_llm::http::lingtai_client().timeout(..).default_headers(lingtai_mcp::auth_headers(auth))`。
- `lingtai-ingest`：`ClaudeCodeAdapter::parse(&SessionFile)`（`SessionFile { path, project, rel_path, mtime_secs, size }`）只留 user / assistant 且带 `timestamp` 的行；`RawSegment` / `IngestSegment` 带 `PartialEq`；`segment_session` 按消息距窗首 ≥30 分钟或满 20 条开新窗，段 id `<session_key>-wNNN`、`at` 取窗首消息时间戳；`adapters::claude_code` 是 `pub mod`。
- `args.rs` 的 `SessionCommand` 目前只有 `Ingest` 一个变体（`args.rs` 1892 行、`install.rs` 1876 行——都逼近 2000 行上限，只做小改）；`main.rs` 的分发在 `Command::Session` 臂；`cli.yml` 键数守卫现为 77；`cli.yml` 在 `crates/lingtai-cli/locales/`。
- fs4 0.8.4 已在 `Cargo.lock`（tantivy 带进来的），unix 下 `try_lock_exclusive` = `rustix::flock(NonBlockingLockExclusive)`；`sha2 = "0.10"` 已是 workspace 依赖。两者声明成 `lingtai-cli` 的直接依赖不新增 crate。
- R3 的涟漪面已普查：评测管线自己拼请求体、调度器只透传 `raw.project`、既有适配器用例的夹具没有 `cwd`——无需随动（Task 2b Step 1）。
- **与初稿不同的三处**：`read_stable` 改成「等一拍再重读」（官方参考：会话记录异步写）；R3 从末尾挪到 `parse_text` 之后（Task 5 的断言按 R3 口径写，否则先红）；`session-end.sh` 的垫片直接把 stdin 交给 `lingtai`，不经 `input=$(cat)` 中转。

## 裁定取法（哪些是用户裁的、哪些是按设计稿建议取的）

| 裁定点 | 取法 | 来源 |
|---|---|---|
| R1 方案 | C | 用户 2026-12-13 裁定「开工」 |
| R8 行为门实验 | 先不跑真模型 | 用户裁定「先别跑真模型」 |
| R3 `project` 口径 | 适配器改取首条消息 `cwd` 的目录名（Task 2b，单独提交、可单独回退） | 设计稿建议，未逐项问 |
| R4 保真度 | 接受适配器既有口径（只留 user/assistant 文本，每段 24k） | 设计稿建议，未逐项问 |
| R5 64 MiB 上限 | 留着，不动 | 设计稿建议，未逐项问 |
| R6 命名 | `lingtai session flush`、`~/.lingtai/spool/` | 设计稿建议，未逐项问 |
| R7 文件锁 | fs4 | 设计稿建议，未逐项问 |
| R2 库里的裸会话 id 行 | **不在本批**：墓碑化需要新增一个破坏性的 REST 入口（现有 `/api/transcripts` 只有读与段直写），属于要单独裁定的管理面；本机从未装过这组 hook，没有存量。记为待裁定 | 我的判断，偏离设计稿建议 |

## 文件结构

| 文件 | 职责 |
|---|---|
| `crates/lingtai-cli/src/cli/commands/session/flush.rs`（新） | 待发记录、队列目录（登记 / 列举 / 挪失败 / 封顶 / 锁）、失败分类、退避、稳定读、投递循环、存量 outbox 转送、hook stdin 解析、后台进程唤起，含单测 |
| `crates/lingtai-cli/src/cli/commands/session/ingest.rs` | 抽出 `segment_body` / `to_segments` / `segments_of` 供两边共用；`HTTP_TIMEOUT` 改 `pub(crate)` |
| `crates/lingtai-ingest/src/adapters/claude_code.rs` | `parse_text`（从文本解析，`parse` 委托给它）；R3：`project` 取首条消息 `cwd` 的目录名 |
| `crates/lingtai-cli/src/cli/args.rs` | `SessionCommand::Flush { … }` |
| `crates/lingtai-cli/src/main.rs` | 分发到 `session::flush::execute` |
| `crates/lingtai-cli/src/cli/commands/install.rs` | `claude_hook_drift_lines`（已装脚本与内嵌版本比对） |
| `crates/lingtai-cli/src/cli/commands/doctor.rs` | 打印漂移提示行 |
| `integrations/claude-code/hooks/session-end.sh` | 75 行 → 垫片 |
| `integrations/claude-code/hooks/session-start.sh` | 加一行唤起 |
| `crates/lingtai-cli/tests/session_flush_e2e.rs`（新） | 真 hook 脚本行为测试 + 真二进制端到端 |
| `crates/lingtai-cli/locales/cli.yml`、`src/cli/i18n.rs` | 四枚键，守卫 77 → 81 |
| `crates/lingtai-cli/Cargo.toml` | `fs4 = "0.8"`、`sha2.workspace = true` |

---

### Task 0: 开工前取证（不跑真模型）

设计稿 §八 的四项里，E-D（stdin 字段）已由程序文本核对，实现里对 `cwd` 缺席做了回落，不依赖它。其余三项：

- [x] **Step 1: 读官方 hooks 参考里关于后台进程与取消的原文**（`https://code.claude.com/docs/en/hooks`，2026-12-13 读完）。与方案 C 一致，并据此定了六处实现细节：

  - 「hook 里起后台程序必须放后台并重定向它的 stdout/stderr，否则非 async 的 hook 在自己进程退出后还要等到 10 秒上限才结束」→ [`detach`]（Task 6）把 stdio 全接 `Stdio::null()`；Task 6 的端到端用例用「登记进程的管道在它自己退出时即关闭」钉住这一点。
  - 「`claude -p` 收尾会取消还在跑的 async hook；要活过会话的工作得从 hook 里起一个完全脱离的进程」→ 自成进程组 + 接空 stdio + 不等待。
  - macOS / Linux 的 command hook 在没有控制终端的独立会话里跑 → 不需要 `setsid`，自成进程组即可。
  - 「`transcript_path` 是异步写的，可能落后于内存里的对话」→ 投递前的稳定读要**等一拍再重读**（Task 4：最多 5 次、间隔 500 毫秒），不是立刻连读三次。
  - 「hook 输入的 `cwd` 跟着 Claude 当前目录走，`CLAUDE_PROJECT_DIR` 停在会话开始的目录」→ 待发记录的 `project` 取 stdin 里的 `cwd`（Task 3），缺失才回落到进程工作目录。
  - SessionEnd 的 `reason`（`clear` / `resume` / `logout` / `prompt_input_exit` / `other`）全部投递、不过滤；SessionEnd 没有决策控制，脚本恒 `exit 0`。

- [x] **Step 2: E-B 的本机证据（不依赖模型，不调 `claude`）**——两条用例：Task 6 Step 5 的单测钉住「`detach` 起的子进程自成进程组」；Task 6 Step 2 的端到端用例钉住「登记进程已退出、它的 stdout / stderr 管道已关闭之后，后台投递进程仍把两段送完并把记录移出队列」。
- [x] **Step 3: E-A（Claude Code 到时取消杀的是什么）不取动态证据**——不跑 `claude -p`，桩模型也不跑（用户裁定「先别跑真模型」；本机 Claude Code 2.1.337 是 412 MB 的原生二进制，JS 文本不出连续上下文，想从程序文本静态核对「超时杀进程还是杀进程组」也不可得，2026-12-13 试过）。按构造保证：投递进程自成进程组、不持有 hook 的任何管道，按 pid 或按进程组杀 hook 都碰不到它。留给用户手动跑的命令写进账本 §十二 与收口报告。

---

### Task 1: ingest.rs 抽出共用函数（纯重构）

**Files:**
- Modify: `crates/lingtai-cli/src/cli/commands/session/ingest.rs`

- [x] **Step 1: 先跑一遍现有用例作基线**

Run: `cargo test -p lingtai-cli --bin lingtai session::ingest`
Expected: 全绿（记下条数）。

- [x] **Step 2: 抽函数**

在 `summary_line` 之后加：

```rust
/// 段 → capture 请求体（ingest 与 session flush 共用；owner 不发送——
/// 服务端身份面）。
pub(crate) fn segment_body(machine: &str, seg: &IngestSegment) -> serde_json::Value {
    json!({
        "kind": "transcript",
        "payload": {
            "machine": machine,
            "project": seg.project,
            "session_id": seg.session_id,
            "agent": seg.agent,
            "content": seg.content,
            "at": seg.at,
        }
    })
}

/// 解析结果 → 段列表：时间过滤（时间戳非法或缺失的消息跳过——时间
/// 保真链断，不猜）→ 逐条脱敏 → 切段。图片描述由调用方在此之前做。
pub(crate) fn to_segments(
    ad: &dyn AgentAdapter,
    raws: Vec<lingtai_ingest::adapter::RawSegment>,
    redactor: &mut Redactor,
    st: &mut IngestStats,
) -> Vec<IngestSegment> {
    let mut out = Vec::new();
    for raw in raws {
        let msgs: Vec<_> = raw
            .messages
            .into_iter()
            .filter_map(|(role, text, ts_raw)| {
                let user = matches!(role, Role::User);
                let ts = chrono::DateTime::parse_from_rfc3339(&ts_raw)
                    .ok()?
                    .with_timezone(&chrono::Utc);
                Some((user, ts_raw, ts, text))
            })
            .collect();
        let msgs = msgs
            .into_iter()
            .map(|(user, ts_raw, ts, text)| lingtai_ingest::extract::RawMsg {
                user,
                ts_raw,
                ts,
                text: redactor.scrub(&text),
            })
            .collect::<Vec<_>>();
        st.messages += msgs.len();
        out.extend(segment_session(
            ad.agent(),
            &raw.project,
            &raw.session_key,
            msgs,
            st,
        ));
    }
    out
}

/// [`to_segments`] 的自带计数形态：session flush 用（没有图片描述这一步）。
pub(crate) fn segments_of(
    ad: &dyn AgentAdapter,
    raws: Vec<lingtai_ingest::adapter::RawSegment>,
) -> (Vec<IngestSegment>, IngestStats) {
    let mut redactor = Redactor::new();
    let mut st = IngestStats::default();
    let segs = to_segments(ad, raws, &mut redactor, &mut st);
    st.segments = segs.len();
    (segs, st)
}
```

`run_import_with` 里 `for mut raw in raws { … }` 保留图片描述那两段，其后从「(role, text, ts_raw) → …」到 `all_segments.extend(segment_session(…))` 整段换成：

```rust
                    all_segments.extend(to_segments(ad, vec![raw], &mut redactor, &mut st));
```

落库循环里的 `let body = json!({…})` 换成 `let body = segment_body(&machine, seg);`。`const HTTP_TIMEOUT` 改 `pub(crate)`。

- [x] **Step 3: 跑基线用例 + 全 crate**

Run: `cargo test -p lingtai-cli --bin lingtai`
Expected: 条数与 Step 1 相同、全绿；`cargo clippy -p lingtai-cli --all-targets -- -D warnings` 无告警。

- [x] **Step 4: Commit** — `refactor: session ingest 抽出「解析结果 → 段列表」与 capture 请求体两个共用函数（供 session flush 复用）`

---

### Task 2: lingtai-ingest 的 `parse_text`

**Files:**
- Modify: `crates/lingtai-ingest/src/adapters/claude_code.rs`
- Test: 同文件 `tests` 模块

- [x] **Step 1: 写失败的测试**

```rust
    /// `parse_text` 与 `parse`（读文件）对同一份内容给出同一个原始段——
    /// session flush 转送存量 outbox 时没有源文件，靠它走同一条解析。
    #[test]
    fn parse_text_matches_parse_on_the_same_content() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("s1.jsonl");
        let raw = concat!(
            r#"{"type":"user","timestamp":"2026-12-13T01:00:00.000Z","cwd":"/w/lingtai","message":{"content":"hi"}}"#,
            "\n",
            r#"{"type":"assistant","timestamp":"2026-12-13T01:00:05.000Z","message":{"content":"hello"}}"#,
            "\n",
            "not json\n",
        );
        std::fs::write(&p, raw).unwrap();
        let ad = ClaudeCodeAdapter;
        let file = SessionFile {
            path: p.clone(),
            project: Some("proj".into()),
            rel_path: None,
            mtime_secs: 0,
            size: 0,
        };
        let via_file = ad.parse(&file).unwrap();
        assert_eq!(
            via_file,
            vec![ad.parse_text(raw, "s1", "proj")]
        );
    }
```

- [x] **Step 2: 看它红**——Run: `cargo test -p lingtai-ingest parse_text_matches`；Expected: 编译错误（`parse_text` 不存在）。

- [x] **Step 3: 实现**

```rust
impl ClaudeCodeAdapter {
    /// 从 JSONL 文本解析（没有源文件的场合——session flush 转送存量 outbox）。
    pub fn parse_text(&self, raw: &str, session_key: &str, project: &str) -> RawSegment {
        let mut messages = Vec::new();
        let mut images = Vec::new();
        for line in raw.lines() {
            // ……原 parse 里 for 循环的循环体逐字搬进来……
        }
        RawSegment {
            session_key: session_key.to_string(),
            project: project.to_string(),
            messages,
            images,
        }
    }
}
```

`parse` 的后半段换成 `let raw = std::fs::read_to_string(&file.path)?; Ok(vec![self.parse_text(&raw, &session_key, &project)])`。

- [x] **Step 4: Run:** `cargo test -p lingtai-ingest`；Expected: 全绿。
- [x] **Step 5: Commit** — `feat: lingtai-ingest 的 claude-code 适配器补「从文本解析」入口`

---

---

### Task 2b（R3）: 适配器 `project` 取首条消息 `cwd` 的目录名

设计稿 R3 按建议取（未逐项问）；单独提交，可单独回退。排在 [`parse_text`] 之后、投递循环之前——Task 5 的断言按这个口径写。

**Files:**
- Modify: `crates/lingtai-ingest/src/adapters/claude_code.rs`（`parse_text`；模块头注释里「project = 文件父目录名」一句）
- Test: 同文件 `tests` 模块

- [x] **Step 1: 查涟漪**（2026-12-13 已做，结论：无需随动）——`grep -rn "\.project\b" crates/lingtai-cli/src/cli/commands/eval crates/lingtai-server/src/ingest_sched.rs`：评测管线自己拼 capture 请求体（`project` 是夹具给的 `synth` / `encode-quality`），不经适配器的目录名规则；`ingest_sched.rs:424` 只是透传 `raw.project`；既有适配器用例 `parses_text_only_and_strips_tool_thinking_parts` 用的 `MINI` 没有 `cwd`，走回落分支，照常绿。
- [x] **Step 2: 测试（先红）**

```rust
    /// R3：project 取首条带 cwd 的消息的目录名（取不到再回落到调用方给的
    /// 值）；hook、命令行导入、serve 调度器三面从此同一个口径。
    #[test]
    fn project_comes_from_the_first_message_cwd() {
        let ad = ClaudeCodeAdapter;
        let raw = concat!(
            r#"{"type":"summary","summary":"t","cwd":"/w/other"}"#, "\n",
            r#"{"type":"user","cwd":"/w/java_h6/sub","timestamp":"2026-12-13T01:00:00.000Z","message":{"content":"hi"}}"#, "\n",
            r#"{"type":"user","cwd":"/elsewhere","timestamp":"2026-12-13T01:00:01.000Z","message":{"content":"again"}}"#, "\n",
        );
        let seg = ad.parse_text(raw, "s", "-Users-w-java-h6");
        assert_eq!(seg.project, "sub", "取首条带 cwd 的 user/assistant 行的目录名，不是编码后的目录名");
        let no_cwd = r#"{"type":"user","timestamp":"2026-12-13T01:00:00.000Z","message":{"content":"hi"}}"#;
        assert_eq!(ad.parse_text(no_cwd, "s", "fallback-dir").project, "fallback-dir", "没有 cwd 就回落");
    }
```

- [x] **Step 3: 看它红**——Run: `cargo test -p lingtai-ingest project_comes_from`；Expected: 断言失败在第一条（实际是 `sub`，期待 `-Users-w-java-h6`）。
- [x] **Step 4: 实现**——`parse_text` 的循环里，遇到第一条带字符串 `cwd` 的 user / assistant 行就记下它的目录名（`Path::new(cwd).file_name()`；根目录或取不到目录名的不记）；返回时 `project` = 记下的目录名，没记下就用调用方传入的回落值。模块头注释改成「project = 首条消息 `cwd` 的目录名（取不到回落到文件父目录名）」。
- [x] **Step 5: Run** — `cargo test -p lingtai-ingest`、`cargo test -p lingtai-cli --bin lingtai session::`、`cargo test -p lingtai-server --lib ingest` 全绿。
- [x] **Step 6: Commit** — `refactor: claude-code 适配器的 project 改取首条消息 cwd 的目录名（hook、命令行导入、调度器三面同口径）`

---

### Task 3: 队列目录 `Spool`

**Files:**
- Create: `crates/lingtai-cli/src/cli/commands/session/flush.rs`
- Modify: `crates/lingtai-cli/src/cli/commands/session/mod.rs`（`pub mod flush;`）、`crates/lingtai-cli/Cargo.toml`（`fs4 = "0.8"`、`sha2.workspace = true`）

**Interfaces:**
- Produces: `Spool::new(root)`、`enqueue(&PendingRecord) -> Result<PathBuf>`、`pending() -> Result<Vec<(PathBuf, PendingRecord)>>`（按 `(enqueued_at, 文件名)` 从旧到新）、`fail(&Path, &str, &str) -> Result<PathBuf>`、`trim_oldest(max) -> Result<usize>`、`counts() -> Result<(usize, usize, Option<String>)>`、`lock() -> Result<Option<std::fs::File>>`、`legacy_outbox() -> PathBuf`、`failed_dir() -> PathBuf`、`now_rfc3339() -> String`、`record_from_hook_input(&str, &Path, &str) -> Option<PendingRecord>`、`record_name(&Path) -> String`。

- [x] **Step 1: 写失败的测试**（flush.rs 的 `tests` 模块）

```rust
    fn rec(path: &Path, at: &str) -> PendingRecord {
        PendingRecord {
            transcript_path: path.to_path_buf(),
            session_id: "s".into(),
            project: "p".into(),
            enqueued_at: at.into(),
            failed_reason: None,
            failed_at: None,
        }
    }

    #[test]
    fn enqueue_is_atomic_and_same_path_overwrites() {
        let tmp = tempfile::tempdir().unwrap();
        let spool = Spool::new(tmp.path().join("spool"));
        let t = tmp.path().join("a.jsonl");
        std::fs::write(&t, "x").unwrap();
        let p1 = spool.enqueue(&rec(&t, "2026-12-13T01:00:00Z")).unwrap();
        let p2 = spool.enqueue(&rec(&t, "2026-12-13T02:00:00Z")).unwrap();
        assert_eq!(p1, p2, "同一路径重复登记是覆盖，不是追加");
        let all = spool.pending().unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].1.enqueued_at, "2026-12-13T02:00:00Z");
        assert_eq!(all[0].1.failed_reason, None);
        let leftovers: Vec<_> = std::fs::read_dir(tmp.path().join("spool/pending"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with(".tmp-"))
            .collect();
        assert!(leftovers.is_empty(), "不留临时文件：{leftovers:?}");
    }

    #[test]
    fn pending_orders_oldest_first_and_quarantines_unreadable() {
        let tmp = tempfile::tempdir().unwrap();
        let spool = Spool::new(tmp.path().join("spool"));
        for (name, at) in [("b.jsonl", "2026-12-13T03:00:00Z"), ("a.jsonl", "2026-12-13T01:00:00Z")] {
            let t = tmp.path().join(name);
            std::fs::write(&t, "x").unwrap();
            spool.enqueue(&rec(&t, at)).unwrap();
        }
        std::fs::create_dir_all(tmp.path().join("spool/pending")).unwrap();
        std::fs::write(tmp.path().join("spool/pending/broken.json"), b"{not json").unwrap();
        let all = spool.pending().unwrap();
        let names: Vec<_> = all.iter().map(|(p, _)| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        let want: Vec<_> = [record_name(&tmp.path().join("a.jsonl")), record_name(&tmp.path().join("b.jsonl"))].into_iter().collect();
        assert_eq!(names, want, "最旧优先；读不出的记录不堵队首");
        let failed = std::fs::read_dir(tmp.path().join("spool/failed")).unwrap().count();
        assert_eq!(failed, 1, "读不出的记录挪进 failed");
    }

    #[test]
    fn fail_attaches_reason_and_removes_pending() {
        let tmp = tempfile::tempdir().unwrap();
        let spool = Spool::new(tmp.path().join("spool"));
        let t = tmp.path().join("a.jsonl");
        std::fs::write(&t, "x").unwrap();
        let p = spool.enqueue(&rec(&t, "2026-12-13T01:00:00Z")).unwrap();
        let f = spool.fail(&p, "source_missing", "2026-12-13T01:05:00Z").unwrap();
        assert!(f.starts_with(tmp.path().join("spool/failed")));
        assert!(!p.exists());
        let body: PendingRecord = serde_json::from_slice(&std::fs::read(&f).unwrap()).unwrap();
        assert_eq!(body.failed_reason.as_deref(), Some("source_missing"));
        assert_eq!(body.failed_at.as_deref(), Some("2026-12-13T01:05:00Z"));
        assert_eq!(spool.counts().unwrap(), (0, 1, None));
    }

    #[test]
    fn trim_oldest_drops_beyond_the_cap() {
        let tmp = tempfile::tempdir().unwrap();
        let spool = Spool::new(tmp.path().join("spool"));
        for i in 0..5 {
            let t = tmp.path().join(format!("{i}.jsonl"));
            std::fs::write(&t, "x").unwrap();
            spool.enqueue(&rec(&t, &format!("2026-12-13T01:0{i}:00Z"))).unwrap();
        }
        assert_eq!(spool.trim_oldest(3).unwrap(), 2);
        let all = spool.pending().unwrap();
        let keep: Vec<_> = all.iter().map(|(p, _)| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(keep, vec![record_name(&tmp.path().join("2.jsonl")), record_name(&tmp.path().join("3.jsonl")), record_name(&tmp.path().join("4.jsonl"))]);
        assert_eq!(spool.counts().unwrap().2.as_deref(), Some("2026-12-13T01:02:00Z"));
    }

    #[test]
    fn lock_is_exclusive_and_released_with_the_handle() {
        let tmp = tempfile::tempdir().unwrap();
        let spool = Spool::new(tmp.path().join("spool"));
        let first = spool.lock().unwrap();
        assert!(first.is_some());
        assert!(spool.lock().unwrap().is_none(), "第二个投递进程拿不到锁");
        drop(first);
        assert!(spool.lock().unwrap().is_some(), "句柄释放即解锁（进程崩溃同理）");
    }

    #[test]
    fn hook_input_becomes_a_record_or_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let t = tmp.path().join("abc.jsonl");
        std::fs::write(&t, "x").unwrap();
        let cwd = tmp.path().join("work/lingtai");
        let ok = record_from_hook_input(
            &format!(r#"{{"session_id":"abc","transcript_path":{},"cwd":{}}}"#, serde_json::json!(t), serde_json::json!(cwd)),
            Path::new("/fallback"),
            "2026-12-13T01:00:00Z",
        )
        .unwrap();
        assert_eq!(ok.transcript_path, t);
        assert_eq!(ok.session_id, "abc");
        assert_eq!(ok.project, "lingtai", "project = basename(cwd)");
        // stdin 不带 cwd 与 session_id：project 回落到进程工作目录的目录名，
        // session_id 取记录文件名去扩展名
        let no_cwd = record_from_hook_input(
            &format!(r#"{{"transcript_path":{}}}"#, serde_json::json!(t)),
            Path::new("/elsewhere/proj"),
            "2026-12-13T01:00:00Z",
        )
        .unwrap();
        assert_eq!(no_cwd.project, "proj");
        assert_eq!(no_cwd.session_id, "abc");
        // 记录文件不存在：没东西可送，不登记
        let missing = tmp.path().join("gone.jsonl");
        assert!(record_from_hook_input(
            &format!(r#"{{"transcript_path":{}}}"#, serde_json::json!(missing)),
            Path::new("/fallback"),
            "2026-12-13T01:00:00Z",
        )
        .unwrap()
        .is_none());
        // stdin 不是 JSON、或没带 transcript_path：同样不登记，不报错
        for stdin in ["not json", r#"{"session_id":"abc"}"#] {
            assert!(record_from_hook_input(stdin, Path::new("/fallback"), "2026-12-13T01:00:00Z")
                .unwrap()
                .is_none(), "{stdin}");
        }
    }
```

- [x] **Step 2: 看它红**——Run: `cargo test -p lingtai-cli --bin lingtai session::flush`；Expected: 编译错误（模块不存在）。

- [x] **Step 3: 实现**

```rust
//! session flush：会话结束 hook 的待发队列与后台投递（设计稿
//! `docs/specs/2026-12-13-session-end-hook-design.md` 方案 C）。hook 只登记
//! （毫秒级，不读会话文件、不碰网络）；投递进程走适配器路径——解析、
//! 脱敏、切段、逐段带 `at` 上送，与 `session ingest` 同一段代码。

use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::cli::commands::session::ingest::{segments_of, HTTP_TIMEOUT};
use lingtai_ingest::adapters::claude_code::ClaudeCodeAdapter;
use lingtai_ingest::adapter::RawSegment;
use lingtai_ingest::extract::{machine_name, IngestSegment};

/// 待发记录封顶条数（超限丢最旧并告警；记录只是指针，通常到不了）。
pub(crate) const MAX_PENDING: usize = 1000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PendingRecord {
    /// 会话记录文件路径（登记时不读、不解析——只当指针）。
    pub transcript_path: PathBuf,
    pub session_id: String,
    /// 登记时的 `basename(cwd)`；记录里取不到 `cwd` 时才用它。
    pub project: String,
    /// 登记时刻（RFC3339）；队列按它从旧到新排。
    pub enqueued_at: String,
    /// 挪进 failed/ 时附上的原因与时刻（pending 里恒 None）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed_at: Option<String>,
}

/// 记录文件名 = 路径的 SHA-256 前 32 位：同一路径重复登记覆盖同一条。
pub(crate) fn record_name(path: &Path) -> String {
    use sha2::{Digest, Sha256};
    let hex = format!("{:x}", Sha256::digest(path.to_string_lossy().as_bytes()));
    format!("{}.json", &hex[..32])
}

/// 待发队列目录：`<root>/pending/`、`<root>/failed/`、`<root>/.lock`。
#[derive(Debug, Clone)]
pub(crate) struct Spool {
    pub root: PathBuf,
}
```

`Spool` 的方法按 Interfaces 一节实现；`lock()`：

```rust
    /// 投递进程的排他锁：拿不到（另一实例在跑）返回 None；进程退出或崩溃
    /// 时由操作系统释放，不需要陈旧锁判定。
    pub(crate) fn lock(&self) -> Result<Option<fs::File>> {
        use fs4::FileExt;
        fs::create_dir_all(&self.root)
            .with_context(|| format!("创建目录 {} 失败", self.root.display()))?;
        let f = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(self.root.join(".lock"))
            .context("打开 spool/.lock 失败")?;
        match f.try_lock_exclusive() {
            Ok(()) => Ok(Some(f)),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(None),
            Err(e) => Err(e).context("取 spool/.lock 排他锁失败"),
        }
    }
```

- [x] **Step 4: Run:** `cargo test -p lingtai-cli --bin lingtai session::flush`；Expected: 全绿。
- [x] **Step 5: Commit** — `feat: session flush 的待发队列——登记、最旧优先、挪失败、封顶、排他锁、hook stdin 解析`

---

### Task 4: 失败分类、退避、稳定读

**Files:**
- Modify: `crates/lingtai-cli/src/cli/commands/session/flush.rs`

**Interfaces:**
- Produces: `Failure::{Transient, Permanent}(String)`、`classify_status(reqwest::StatusCode) -> Failure`、`classify_error(&reqwest::Error) -> Failure`、`Backoff`（`Default`；`next_wait(&mut self) -> Option<Duration>`、`reset(&mut self)`）、`SETTLE_ATTEMPTS: usize`、`SETTLE_WAIT: Duration`、`read_stable(&Path, &mut dyn FnMut(usize)) -> io::Result<String>`、`read_settled(&Path) -> io::Result<String>`。

- [x] **Step 1: 测试**

```rust
    #[test]
    fn failures_split_into_transient_and_permanent() {
        use reqwest::StatusCode;
        assert_eq!(classify_status(StatusCode::TOO_MANY_REQUESTS), Failure::Transient("429 Too Many Requests".into()));
        assert_eq!(classify_status(StatusCode::BAD_GATEWAY), Failure::Transient("502 Bad Gateway".into()));
        for s in [StatusCode::UNAUTHORIZED, StatusCode::FORBIDDEN, StatusCode::NOT_FOUND, StatusCode::PAYLOAD_TOO_LARGE, StatusCode::UNPROCESSABLE_ENTITY] {
            assert_eq!(classify_status(s), Failure::Permanent(format!("http {}", s.as_u16())), "{s}");
        }
    }

    #[test]
    fn backoff_doubles_from_two_seconds_caps_at_sixty_then_gives_up() {
        let mut b = Backoff::default();
        let waits: Vec<_> = std::iter::from_fn(|| b.next_wait()).collect();
        let want: Vec<Duration> = [2, 4, 8, 16, 32, 60, 60, 60].iter().map(|s| Duration::from_secs(*s)).collect();
        assert_eq!(waits, want);
        b.reset();
        assert_eq!(b.next_wait(), Some(Duration::from_secs(2)));
    }

    #[test]
    fn unstable_read_waits_and_rereads_until_the_file_settles() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("t.jsonl");
        std::fs::write(&p, "a\n").unwrap();
        // 会话记录是异步写的，hook 触发时最后几行可能还没落盘：第一次读完
        // 文件变了 → 等一拍重读 → 第二次读到的内容稳定 → 返回它，不再等
        let mut attempts = Vec::new();
        let text = read_stable(&p, &mut |attempt| {
            attempts.push(attempt);
            if attempt == 1 {
                std::fs::write(&p, "a\nb\n").unwrap();
            }
        })
        .unwrap();
        assert_eq!(text, "a\nb\n");
        assert_eq!(attempts, vec![1, 2], "稳定下来就不再等");
    }

    #[test]
    fn file_that_never_settles_is_read_best_effort_and_bounded() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("t.jsonl");
        std::fs::write(&p, "line 0\n").unwrap();
        // 每次读完都在变：试满 SETTLE_ATTEMPTS 次后按最后一次读到的内容返回
        let mut attempts = Vec::new();
        let text = read_stable(&p, &mut |attempt| {
            attempts.push(attempt);
            std::fs::write(&p, format!("line {attempt}\n")).unwrap();
        })
        .unwrap();
        assert_eq!(text, "line 4\n", "最后一次读到的是第 5 次尝试之前写入的内容");
        assert_eq!(attempts, (1..=5).collect::<Vec<_>>(), "封顶 5 次，不多等");
    }
```

- [x] **Step 2: 看它红**（编译错误：`Failure` 等未定义）。
- [x] **Step 3: 实现**

```rust
/// 一次投递的失败：瞬时（连接失败、超时、5xx、429——留在队首退避重试）
/// 或永久（4xx 与解析错误——挪进 failed/）。字符串是给人看的原因。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Failure {
    Transient(String),
    Permanent(String),
}

pub(crate) fn classify_status(status: reqwest::StatusCode) -> Failure {
    if status.is_server_error() || status == reqwest::StatusCode::TOO_MANY_REQUESTS {
        Failure::Transient(status.to_string())
    } else {
        Failure::Permanent(format!("http {}", status.as_u16()))
    }
}

pub(crate) fn classify_error(e: &reqwest::Error) -> Failure {
    // 连不上、超时、请求体没发完是瞬时；其余（重定向环、构造失败）按永久
    if e.is_connect() || e.is_timeout() || e.is_body() {
        Failure::Transient(e.to_string())
    } else {
        Failure::Permanent(e.to_string())
    }
}

/// 瞬时失败的退避：2 秒起逐轮翻倍、封顶 60 秒，八轮后放弃（下次触发再来）。
#[derive(Debug, Default)]
pub(crate) struct Backoff {
    round: u32,
}

impl Backoff {
    /// 下一轮要等多久；放弃返回 None。
    pub(crate) fn next_wait(&mut self) -> Option<Duration> {
        if self.round >= 8 {
            return None;
        }
        self.round += 1;
        Some(Duration::from_secs(2u64.pow(self.round)).min(Duration::from_secs(60)))
    }

    pub(crate) fn reset(&mut self) {
        self.round = 0;
    }
}

/// 文件还在变时最多试这么多次、两次之间等这么久（合计约 2 秒）。
pub(crate) const SETTLE_ATTEMPTS: usize = 5;
pub(crate) const SETTLE_WAIT: Duration = Duration::from_millis(500);

/// 会话记录是异步写的，hook 触发时最后几行可能还没落盘：读前读后各取一次
/// `(大小, mtime)`，不一致就调一次 `between`（第几次尝试）再重读；试满仍
/// 不稳定就按最后一次读到的内容返回。`between` 生产里等一拍，测试里改文件。
pub(crate) fn read_stable(path: &Path, between: &mut dyn FnMut(usize)) -> io::Result<String> {
    for attempt in 1..=SETTLE_ATTEMPTS {
        let before = stamp(path)?;
        let text = fs::read_to_string(path)?;
        between(attempt);
        if attempt == SETTLE_ATTEMPTS || stamp(path)? == before {
            return Ok(text);
        }
    }
    unreachable!()
}

fn stamp(path: &Path) -> io::Result<(u64, Option<std::time::SystemTime>)> {
    let md = fs::metadata(path)?;
    Ok((md.len(), md.modified().ok()))
}

/// [`read_stable`] 的生产形态：两次尝试之间等 [`SETTLE_WAIT`]。
pub(crate) fn read_settled(path: &Path) -> io::Result<String> {
    read_stable(path, &mut |_| std::thread::sleep(SETTLE_WAIT))
}
```

- [x] **Step 4: Run + 变异**——`cargo test -p lingtai-cli --bin lingtai session::flush` 全绿；然后逐个变异看对应用例变红、改回：`SETTLE_ATTEMPTS` 改 3（`file_that_never_settles…`）；去掉 `|| stamp(path)? == before` 这个提前返回（`unstable_read…`）；`classify_status` 把 429 归永久（`failures_split…`）。
- [x] **Step 5: Commit** — `feat: session flush 的失败分类、退避与稳定读`

---

### Task 5: 投递循环与存量 outbox 转送

**Files:** `crates/lingtai-cli/src/cli/commands/session/flush.rs`

**Interfaces:**
- Produces: `http_client(Option<&str>) -> Result<reqwest::Client>`、`post_segments(&Client, &Url, &str, &[IngestSegment]) -> async Result<usize, Failure>`、`DrainReport { delivered, segments, failed, legacy, pending }`、`drain(&Spool, &Url, Option<&str>, &mut dyn FnMut(Duration)) -> Result<Option<DrainReport>>`（`None` = 另一实例在跑）。

- [x] **Step 1: 测试**（wiremock 起假服务端；`pause` 用记录器代替真睡）

```rust
    async fn mock() -> (&'static wiremock::MockServer, reqwest::Url) { /* MockServer::start().await；Box::leak 保活；返回 base */ }

    fn transcript(tmp: &Path, name: &str, msgs: &[(&str, &str)]) -> PathBuf {
        let mut s = String::new();
        for (ts, text) in msgs {
            s.push_str(&format!(r#"{{"type":"user","cwd":"/w/lingtai","timestamp":"{ts}","message":{{"content":{}}}}}"#, serde_json::json!(text)));
            s.push('\n');
        }
        let p = tmp.join(name);
        std::fs::write(&p, s).unwrap();
        p
    }

    #[tokio::test]
    async fn drain_delivers_redacted_segments_with_event_time() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, ResponseTemplate};
        let (srv, base) = mock().await;
        Mock::given(method("POST")).and(path("/api/capture"))
            .respond_with(ResponseTemplate::new(200))
            .expect(2)
            .mount(srv).await;
        let tmp = tempfile::tempdir().unwrap();
        let spool = Spool::new(tmp.path().join("spool"));
        let t = transcript(tmp.path(), "abc.jsonl", &[
            ("2026-12-13T01:00:00.000Z", "my key is sk-abcdefghijklmnopqrstuvwxyz0123456789"),
            ("2026-12-13T03:00:00.000Z", "later window"),
        ]);
        spool.enqueue(&rec(&t, "2026-12-13T03:05:00Z")).unwrap();
        let rep = drain(&spool, &base, Some("tok"), &mut |_| {}).await.unwrap().unwrap();
        assert_eq!((rep.delivered, rep.segments, rep.failed, rep.pending), (1, 2, 0, 0));
        let reqs = srv.received_requests().await.unwrap();
        let ids: Vec<_> = reqs.iter().map(|r| serde_json::from_slice::<serde_json::Value>(&r.body).unwrap()["payload"]["session_id"].as_str().unwrap().to_string()).collect();
        assert_eq!(ids, vec!["abc-w001", "abc-w002"]);
        let first = serde_json::from_slice::<serde_json::Value>(&reqs[0].body).unwrap();
        assert_eq!(first["payload"]["at"], "2026-12-13T01:00:00.000Z", "at 取窗首消息时间，不是投递时刻");
        assert!(!first["payload"]["content"].as_str().unwrap().contains("sk-abcdefghij"), "凭据已脱敏");
        assert_eq!(first["payload"]["project"], "lingtai", "R3：首条消息 cwd 的目录名");
        assert_eq!(reqs[0].headers.get("x-lingtai-token").unwrap().to_str().unwrap(), "tok");
    }

    #[tokio::test]
    async fn transient_failure_keeps_the_record_at_the_head_then_gives_up() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, ResponseTemplate};
        let (srv, base) = mock().await;
        Mock::given(method("POST")).and(path("/api/capture"))
            .respond_with(ResponseTemplate::new(503))
            .mount(srv).await;
        let tmp = tempfile::tempdir().unwrap();
        let spool = Spool::new(tmp.path().join("spool"));
        let t = transcript(tmp.path(), "abc.jsonl", &[("2026-12-13T01:00:00.000Z", "hi")]);
        spool.enqueue(&rec(&t, "2026-12-13T01:05:00Z")).unwrap();
        let mut waits = Vec::new();
        let rep = drain(&spool, &base, None, &mut |d| waits.push(d.as_secs())).await.unwrap().unwrap();
        assert_eq!(waits, vec![2, 4, 8, 16, 32, 60, 60, 60], "瞬时失败：这条留在队首退避重试，八轮后放弃");
        assert_eq!((rep.delivered, rep.failed, rep.pending), (0, 0, 1), "不挪进 failed，留给下次触发");
    }

    #[tokio::test]
    async fn permanent_failure_moves_on_to_the_next_record() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, ResponseTemplate};
        let (srv, base) = mock().await;
        Mock::given(method("POST")).and(path("/api/capture"))
            .respond_with(ResponseTemplate::new(401))
            .mount(srv).await;
        let tmp = tempfile::tempdir().unwrap();
        let spool = Spool::new(tmp.path().join("spool"));
        let gone = tmp.path().join("gone.jsonl");   // 源文件已不存在
        let t = transcript(tmp.path(), "abc.jsonl", &[("2026-12-13T01:00:00.000Z", "hi")]);
        spool.enqueue(&rec(&gone, "2026-12-13T01:00:00Z")).unwrap();
        spool.enqueue(&rec(&t, "2026-12-13T01:05:00Z")).unwrap();
        let rep = drain(&spool, &base, None, &mut |_| panic!("永久失败不退避")).await.unwrap().unwrap();
        assert_eq!((rep.delivered, rep.failed, rep.pending), (0, 2, 0));
        let failed = spool.failed_dir();
        let bodies: Vec<_> = std::fs::read_dir(&failed).unwrap().map(|e| std::fs::read(e.unwrap().path()).unwrap())
            .map(|b| serde_json::from_slice::<PendingRecord>(&b).unwrap()).collect();
        let mut reasons: Vec<_> = bodies.iter().map(|r| r.failed_reason.clone().unwrap()).collect();
        reasons.sort();
        assert_eq!(reasons, vec!["http 401", "source_missing"]);
    }

    #[tokio::test]
    async fn legacy_outbox_payloads_are_delivered_through_the_pipeline() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, ResponseTemplate};
        let (srv, base) = mock().await;
        Mock::given(method("POST")).and(path("/api/capture"))
            .respond_with(ResponseTemplate::new(200)).expect(1).mount(srv).await;
        let tmp = tempfile::tempdir().unwrap();
        let spool = Spool::new(tmp.path().join("spool"));
        let content = format!("{}\n", r#"{"type":"user","sessionId":"legacy1","timestamp":"2026-12-12T01:00:00.000Z","message":{"content":"old hook row"}}"#);
        let payload = serde_json::json!({"kind":"transcript","payload":{"machine":"m","project":"oldproj","session_id":"legacy1","agent":"claude-code","content":content}});
        fs::create_dir_all(spool.legacy_outbox()).unwrap();
        fs::write(spool.legacy_outbox().join("session-end-1700000000-1.json"), payload.to_string()).unwrap();
        let rep = drain(&spool, &base, None, &mut |_| {}).await.unwrap().unwrap();
        assert_eq!((rep.legacy, rep.failed), (1, 0));
        assert_eq!(fs::read_dir(spool.legacy_outbox()).unwrap().count(), 0, "送达即删");
        let reqs = srv.received_requests().await.unwrap();
        let body = serde_json::from_slice::<serde_json::Value>(&reqs[0].body).unwrap();
        assert_eq!(body["payload"]["session_id"], "legacy1-w001");
        assert_eq!(body["payload"]["project"], "oldproj", "行里没有 cwd：回落到载荷里的 project");
        assert_eq!(body["payload"]["at"], "2026-12-12T01:00:00.000Z");
    }

    #[tokio::test]
    async fn second_drainer_exits_without_touching_the_queue() {
        let tmp = tempfile::tempdir().unwrap();
        let spool = Spool::new(tmp.path().join("spool"));
        let held = spool.lock().unwrap();
        let (_, base) = mock().await;
        assert!(drain(&spool, &base, None, &mut |_| {}).await.unwrap().is_none());
        drop(held);
    }

    #[tokio::test]
    async fn connect_failure_is_transient_and_exhausts_the_backoff() {
        let tmp = tempfile::tempdir().unwrap();
        let spool = Spool::new(tmp.path().join("spool"));
        let t = transcript(tmp.path(), "abc.jsonl", &[("2026-12-13T01:00:00.000Z", "hi")]);
        spool.enqueue(&rec(&t, "2026-12-13T01:05:00Z")).unwrap();
        // 没人监听的端口：连接被拒 → 瞬时（serve 没起是最常见的一种）
        let base = reqwest::Url::parse("http://127.0.0.1:1").unwrap();
        let mut waits = Vec::new();
        let rep = drain(&spool, &base, None, &mut |d| waits.push(d)).await.unwrap().unwrap();
        assert_eq!(waits.len(), 8, "退避八轮后放弃");
        assert_eq!((rep.delivered, rep.failed, rep.pending), (0, 0, 1), "留在待发，不挪进 failed");
        assert_eq!(spool.counts().unwrap().1, 0);
    }
```

- [x] **Step 2: 看它红**（编译错误）。
- [x] **Step 3: 实现**（要点）

```rust
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct DrainReport {
    pub delivered: usize,
    pub segments: usize,
    pub failed: usize,
    pub legacy: usize,
    pub pending: usize,
}

/// 前台投递：取锁 → 最旧优先逐条 → 转送存量 outbox。瞬时失败留队首、
/// 按 [`Backoff`] 等（`pause` 生产传 `std::thread::sleep`，测试传记录器）、
/// 几轮后退出；永久失败挪进 failed/ 继续。返回 None = 另一实例在跑。
pub(crate) async fn drain(
    spool: &Spool,
    base: &reqwest::Url,
    auth: Option<&str>,
    pause: &mut dyn FnMut(Duration),
) -> Result<Option<DrainReport>> {
    let Some(_guard) = spool.lock()? else {
        return Ok(None);
    };
    let mut backoff = Backoff::default();
    let mut rep = DrainReport::default();
    loop {
        let Some((path, rec)) = spool.pending()?.into_iter().next() else { break };
        let outcome = deliver(spool, base, auth, &rec).await;
        match settle(&path, rec, outcome, spool, &mut backoff, pause)? {
            Flow::Continue => rep.delivered += 1,   // 同时累加 segments
            Flow::Failed => rep.failed += 1,
            Flow::Stop => break,
        }
    }
    // 存量 outbox：同一个分类；瞬时失败整轮停下（文件留着）
    …
    rep.pending = spool.pending()?.len();
    Ok(Some(rep))
}
```

投递成功 = 记录从 `pending/` 删除；永久失败 = `spool.fail(&path, &reason, &now_rfc3339())`；瞬时失败 = 记录原地不动，等 `Backoff::next_wait()`（`None` 即本轮放弃、留在队首）。`post_segments` 逐段 POST，任一段失败即返回那个 `Failure`（已送出的段幂等，重送无害）。

`deliver`：源文件不在 → `Permanent("source_missing")`；`read_settled(path)` → `parse_text(&text, &文件名去扩展名, &rec.project)`（会话键取文件名去扩展名，与 `session ingest` 同键——两条路径写同一批行）→ `segments_of(&ClaudeCodeAdapter, vec![raw])` → `post_segments`。

存量 outbox（`~/.lingtai/outbox/session-end-*.json`，按文件名序）：载荷 `payload.{project, session_id, content}` → `parse_text(&content, &session_id, &project)` → `segments_of` → `post_segments`；成功删文件；永久失败把原文件挪进 `failed/`（JSON 里补 `failed_reason` / `failed_at`）；瞬时失败整轮停下，文件留着。

- [x] **Step 4: Run + 变异** — 全绿；然后逐个变异、看红、改回：`classify_error` 去掉 `e.is_connect()`（`connect_failure_is_transient…` 红）；瞬时分支改成永久（`transient_failure_keeps…` 红）；稳定读不在这里变异（效力在 Task 4 已单独钉住）。
- [x] **Step 5: Commit** — `feat: session flush 的投递循环——最旧优先、瞬时退避、永久挪失败、存量 outbox 转送`

---

### Task 6: 命令面（args、分发、文案、后台进程）

**Files:**
- Modify: `crates/lingtai-cli/src/cli/args.rs`（`SessionCommand::Flush`）、`src/main.rs`、`src/cli/commands/session/flush.rs`、`locales/cli.yml`、`src/cli/i18n.rs`
- Test: `crates/lingtai-cli/tests/session_flush_e2e.rs`（真二进制）

**Interfaces:**
- Consumes: Task 3 的 `Spool` / `record_from_hook_input` / `MAX_PENDING`，Task 5 的 `drain`，`ingest.rs` 的 `segments_of` 与 `HTTP_TIMEOUT`。
- Produces: `FlushArgs { enqueue, spawn, drain, status, config }`、`execute(FlushArgs) -> Result<()>`、`spool_dir(home: &Path) -> PathBuf`、`detach(&mut std::process::Command)`、`spawn_drainer(exe: &Path) -> Result<()>`；文案键 `flush.summary` / `flush.status` / `flush.busy`。

- [x] **Step 1: args**（`SessionCommand` 加一个变体）

```rust
    /// 会话结束 hook 的待发队列（登记 / 唤起后台投递 / 前台投递 / 看状态）
    Flush {
        /// 供 hook 调用：读 stdin 的 hook JSON、登记、起后台投递，随即退出
        #[arg(long, conflicts_with_all = ["spawn", "drain", "status"])]
        enqueue: bool,
        /// 起后台投递后立即返回（供 session-start hook 与手工触发）
        #[arg(long, conflicts_with_all = ["drain", "status"])]
        spawn: bool,
        /// 前台投递直到队列空或瞬时失败放弃，打一行摘要（排障与定时任务）
        #[arg(long, conflicts_with = "status")]
        drain: bool,
        /// 打印待发数、失败数、最旧一条的登记时间（不带任何开关时也是它）
        #[arg(long)]
        status: bool,
        /// 客户端配置文件路径（缺省 ~/.lingtai/config.toml）
        #[arg(long)]
        config: Option<PathBuf>,
    },
```

- [x] **Step 2: 端到端测试（先红）**——新建 `tests/session_flush_e2e.rs`（整文件；Task 7 往里加 hook 脚本的行为用例）：

```rust
//! session flush 真二进制端到端：hook 登记 → 脱离的后台投递 → capture 收到清洗过的段。

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

fn bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_lingtai"))
}

/// HOME 指临时目录；LINGTAI_URL 指假服务端；界面语言钉中文；PATH 里不放 lingtai。
fn env_for(home: &Path, url: &str) -> Vec<(String, String)> {
    let keep = ["PATH", "LANG", "TMPDIR"];
    std::env::vars()
        .filter(|(k, _)| keep.contains(&k.as_str()))
        .chain([
            ("HOME".into(), home.display().to_string()),
            ("LINGTAI_URL".into(), url.into()),
            ("LT_LANG".into(), "zh".into()),
        ])
        .collect()
}

fn transcript(dir: &Path, name: &str, msgs: &[(&str, &str)]) -> PathBuf {
    let mut s = String::new();
    for (ts, text) in msgs {
        s.push_str(&format!(
            r#"{{"type":"user","cwd":"/w/lingtai","timestamp":"{ts}","message":{{"content":{}}}}}"#,
            serde_json::json!(text)
        ));
        s.push('\n');
    }
    let p = dir.join(name);
    std::fs::write(&p, s).unwrap();
    p
}

#[tokio::test(flavor = "multi_thread")]
async fn enqueue_returns_at_once_and_the_detached_drainer_delivers() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, ResponseTemplate};
    let srv = wiremock::MockServer::start().await;
    // 每段应答拖 3 秒：后台投递进程至少活 3 秒，晚于登记进程退出——
    // 它若跟着登记进程一起死、或继承了登记进程的 stdio，下面的断言会红
    Mock::given(method("POST"))
        .and(path("/api/capture"))
        .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(3)))
        .expect(2)
        .mount(&srv)
        .await;
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let t = transcript(
        tmp.path(),
        "e2e.jsonl",
        &[
            ("2026-12-13T01:00:00.000Z", "secret is sk-abcdefghijklmnopqrstuvwxyz0123456789 here"),
            ("2026-12-13T03:00:00.000Z", "second window"),
        ],
    );
    let started = Instant::now();
    let mut st = std::process::Command::new(bin())
        .args(["session", "flush", "--enqueue"])
        .env_clear()
        .envs(env_for(&home, &srv.uri()))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    st.stdin
        .take()
        .unwrap()
        .write_all(
            format!(
                r#"{{"session_id":"e2e","transcript_path":{},"cwd":{},"hook_event_name":"SessionEnd","reason":"clear"}}"#,
                serde_json::json!(t),
                serde_json::json!("/w/lingtai")
            )
            .as_bytes(),
        )
        .unwrap();
    // wait_with_output 要读到 stdout / stderr 的 EOF 才返回：后台投递进程若继承了
    // 这两个管道，这里得等它 6 秒后退出
    let out = st.wait_with_output().unwrap();
    let exited_after = started.elapsed();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(exited_after < Duration::from_secs(2), "登记进程 {exited_after:?} 才退出——后台进程没有脱离");
    assert!(out.stdout.is_empty() && out.stderr.is_empty(), "hook 路径零输出");
    // 登记进程已退出；投递在脱离的进程里继续：等两段请求、等记录被移出队列
    // （移出发生在应答之后，即登记进程退出 3 秒之后）
    let pending = home.join(".lingtai/spool/pending");
    let deadline = started + Duration::from_secs(40);
    loop {
        let n = srv.received_requests().await.unwrap().len();
        let left = std::fs::read_dir(&pending).map(|it| it.count()).unwrap_or(0);
        if n >= 2 && left == 0 {
            break;
        }
        assert!(Instant::now() < deadline, "后台投递进程没有把段送完：请求 {n}，待发 {left}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let reqs = srv.received_requests().await.unwrap();
    let first = serde_json::from_slice::<serde_json::Value>(&reqs[0].body).unwrap();
    assert_eq!(first["payload"]["session_id"], "e2e-w001");
    assert_eq!(first["payload"]["at"], "2026-12-13T01:00:00.000Z", "at 取窗首消息时间");
    assert_eq!(first["payload"]["project"], "lingtai");
    assert!(!String::from_utf8_lossy(&reqs[0].body).contains("sk-abcdefghij"), "凭据不得入库");
    // 状态行：队列已空
    let st = std::process::Command::new(bin())
        .args(["session", "flush"])
        .env_clear()
        .envs(env_for(&home, &srv.uri()))
        .output()
        .unwrap();
    let line = String::from_utf8_lossy(&st.stdout);
    assert!(st.status.success() && line.contains("待发 0 条") && line.contains("失败 0 条"), "{line}");
}
```

- [x] **Step 3: 看它红**——Run: `cargo test -p lingtai-cli --test session_flush_e2e`；Expected: `--enqueue` 不被识别（rc=2）。
- [x] **Step 4: 实现**

`main.rs` 的 `Command::Session` 臂：

```rust
        Command::Session {
            command: SessionCommand::Flush { enqueue, spawn, drain, status, config },
        } => cli::commands::session::flush::execute(FlushArgs { enqueue, spawn, drain, status, config })?,
```

`flush.rs`：

```rust
/// session flush 的旗标（`lingtai session flush [--enqueue | --spawn | --drain | --status]`）。
pub(crate) struct FlushArgs {
    pub enqueue: bool,
    pub spawn: bool,
    pub drain: bool,
    pub status: bool,
    pub config: Option<PathBuf>,
}

/// 待发队列目录：`~/.lingtai/spool/`。
pub(crate) fn spool_dir(home: &Path) -> PathBuf {
    home.join(".lingtai").join("spool")
}

pub fn execute(a: FlushArgs) -> Result<()> {
    let home = dirs::home_dir().context("无法确定家目录（HOME）")?;
    let spool = Spool::new(spool_dir(&home));
    if a.enqueue {
        // hook 路径：只做「读 stdin + 写一个小文件 + 起后台进程」
        let mut input = String::new();
        std::io::stdin()
            .read_to_string(&mut input)
            .context("读取 hook 输入失败")?;
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
        let now = now_rfc3339();
        if let Some(rec) = record_from_hook_input(&input, &cwd, &now) {
            spool.enqueue(&rec)?;
            if let Err(e) = spool.trim_oldest(MAX_PENDING) {
                tracing::warn!(error = %e, "session flush：待发队列封顶检查失败");
            }
        }
        // 唤起失败不影响登记：记录已在盘上，下次会话开始或结束再来
        if let Err(e) = spawn_drainer(&std::env::current_exe().context("取当前可执行文件路径失败")?) {
            tracing::warn!(error = %e, "session flush：唤起后台投递失败");
        }
        return Ok(());
    }
    if a.spawn {
        spawn_drainer(&std::env::current_exe().context("取当前可执行文件路径失败")?)?;
        return Ok(());
    }
    if a.drain {
        let client = resolve_client(a.config.as_deref())?;
        let base = reqwest::Url::parse(&client.server_url)
            .map_err(|e| anyhow::anyhow!("invalid server_url {:?}: {e}", client.server_url))?;
        let auth = client.effective_auth_token().map(str::to_string);
        let rt = tokio::runtime::Runtime::new()?;
        let Some(rep) = rt.block_on(drain(&spool, &base, auth.as_deref(), &mut std::thread::sleep))? else {
            println!("{}", ct("flush.busy"));
            return Ok(());
        };
        println!(
            "{}",
            ctf(
                "flush.summary",
                &[
                    ("delivered", &rep.delivered.to_string()),
                    ("segments", &rep.segments.to_string()),
                    ("failed", &rep.failed.to_string()),
                    ("legacy", &rep.legacy.to_string()),
                    ("pending", &rep.pending.to_string()),
                ],
            )
        );
        return Ok(());
    }
    let (pending, failed, oldest) = spool.counts()?;
    println!(
        "{}",
        ctf(
            "flush.status",
            &[("pending", &pending.to_string()), ("failed", &failed.to_string()), ("oldest", oldest.as_deref().unwrap_or("-"))],
        )
    );
    Ok(())
}

/// 把命令设成「脱离」形态：自成进程组、stdio 全接空、不等待。hook 进程
/// 退出、被取消或被按进程组杀，都碰不到它；它也不持有 hook 的任何管道
/// （官方参考：后台程序不重定向 stdout / stderr 的话，hook 要等它结束）。
pub(crate) fn detach(cmd: &mut std::process::Command) {
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
}

/// 唤起后台投递进程（同一个可执行文件的 `session flush --drain`）；它拿不到
/// 锁（已有实例）就立即退出。
pub(crate) fn spawn_drainer(exe: &Path) -> Result<()> {
    let mut cmd = std::process::Command::new(exe);
    cmd.args(["session", "flush", "--drain"]);
    detach(&mut cmd);
    cmd.spawn().context("起后台投递进程失败")?;
    Ok(())
}
```

`now_rfc3339()` = `chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)`（Task 3 的 `execute` 侧与 Task 5 的 `fail` 时刻共用）。

`cli.yml` 加三枚键（`%{name}` 占位，与既有条目同形）：

```yaml
# ---- session flush（会话结束 hook 的待发队列）----
flush.summary:
  zh: '会话待发队列：已投递 %{delivered} 份会话（%{segments} 段），永久失败 %{failed} 条，转送旧版待发文件 %{legacy} 条，仍在待发 %{pending} 条。'
  en: 'session spool: delivered %{delivered} session(s) (%{segments} segment(s)), %{failed} permanently failed, %{legacy} legacy outbox file(s) relayed, %{pending} still pending.'
flush.status:
  zh: '会话待发队列：待发 %{pending} 条，失败 %{failed} 条，最旧一条登记于 %{oldest}。'
  en: 'session spool: %{pending} pending, %{failed} failed, the oldest enqueued at %{oldest}.'
flush.busy:
  zh: '另一个投递进程正在跑，本次不重复投递。'
  en: 'another drainer is running; this run does nothing.'
```

`i18n.rs` 的键数守卫 77 → 80（Task 8 再加一枚）。

- [x] **Step 5: 单测钉住 `detach` 的进程组**（flush.rs 的 `tests` 模块；先红——此时 `detach` 还没有 `process_group(0)` 一行，把 Step 4 实现里的那一行先留空再补，或者先写用例看它红）

```rust
    #[cfg(unix)]
    #[test]
    fn detached_child_gets_its_own_process_group() {
        let tmp = tempfile::tempdir().unwrap();
        let pid_file = tmp.path().join("pid");
        let mut cmd = std::process::Command::new("/bin/sh");
        cmd.args(["-c", r#"echo $$ > "$1"; exec sleep 30"#, "sh"]).arg(&pid_file);
        detach(&mut cmd);
        let mut child = cmd.spawn().unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let pid = loop {
            if let Ok(s) = fs::read_to_string(&pid_file)
                && !s.trim().is_empty()
            {
                break s.trim().to_string();
            }
            assert!(std::time::Instant::now() < deadline, "子进程没起来");
            std::thread::sleep(Duration::from_millis(20));
        };
        let pgid = std::process::Command::new("ps")
            .args(["-o", "pgid=", "-p", &pid])
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&pgid.stdout).trim(), pid, "自成进程组，不挂在唤起方那一组");
        std::process::Command::new("kill").args(["-9", &pid]).status().unwrap();
        let _ = child.wait();
    }
```

- [x] **Step 6: Run + 变异**——`cargo test -p lingtai-cli --bin lingtai session::flush`、`--test session_flush_e2e`、`--bin lingtai cli_yml_keys` 全绿；`cargo test -p lingtai-cli --test cli_lang_e2e` 不因新子命令变红。然后逐个变异、看红、改回：`detach` 去掉 `process_group(0)`（单测红）；`detach` 的 stdio 改 `inherit()`（端到端红在「登记进程 … 才退出」）；`--enqueue` 分支去掉 `spawn_drainer`（端到端红在「没有把段送完」）。
- [x] **Step 7: Commit** — `feat: lingtai session flush 命令面——登记即唤起脱离的后台投递，--drain / --status 供排障`

---

### Task 7: hook 脚本改写与行为测试

**Files:**
- Modify: `integrations/claude-code/hooks/session-end.sh`（整文件替换）、`integrations/claude-code/hooks/session-start.sh`
- Test: `crates/lingtai-cli/tests/session_flush_e2e.rs`

- [x] **Step 1: 测试（先红——旧脚本会去读 60 MB 的会话并撞参数上限）**

```rust
fn hooks_dir() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../integrations/claude-code/hooks")
}

/// PATH 上放一个假的 lingtai：记下被调用的参数，吞掉 stdin。
fn stub_lingtai(tmp: &Path) -> std::path::PathBuf {
    let bin = tmp.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join("lingtai"), "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$STUB_LOG\"\ncat >> \"$STUB_STDIN\"\n").unwrap();
    bin
}

#[test]
fn session_end_hook_registers_within_the_hook_budget_without_reading_the_session() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let bin = stub_lingtai(tmp.path());
    // 60 MB 的会话：远超命令行参数上限，旧脚本在这一点上必丢
    let t = tmp.path().join("big.jsonl");
    let line = format!("{}\n", r#"{"type":"user","cwd":"/w/lingtai","timestamp":"2026-12-13T01:00:00.000Z","message":{"content":"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"}}"#);
    let f = std::fs::File::create(&t).unwrap();
    let mut w = std::io::BufWriter::new(&f);
    for _ in 0..(60 * 1024 * 1024 / line.len()) { w.write_all(line.as_bytes()).unwrap(); }
    w.flush().unwrap();
    let start = std::time::Instant::now();
    let out = std::process::Command::new("bash").arg(hooks_dir().join("session-end.sh"))
        .env_clear()
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("HOME", &home).env("STUB_LOG", tmp.path().join("calls.log")).env("STUB_STDIN", tmp.path().join("stdin.json"))
        .current_dir(tmp.path())
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    out.stdin.take().unwrap().write_all(format!(r#"{{"session_id":"big","transcript_path":{},"hook_event_name":"SessionEnd","reason":"other"}}"#, serde_json::json!(t)).as_bytes()).unwrap();
    let out = out.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert!(start.elapsed() < std::time::Duration::from_millis(1500), "hook 路径必须在 1.5 秒缺省预算内：{:?}", start.elapsed());
    assert!(out.stdout.is_empty() && out.stderr.is_empty());
    assert_eq!(std::fs::read_to_string(tmp.path().join("calls.log")).unwrap(), "session flush --enqueue\n");
    let got = std::fs::read_to_string(tmp.path().join("stdin.json")).unwrap();
    let v: serde_json::Value = serde_json::from_str(got.trim()).unwrap();
    assert_eq!(v["transcript_path"], serde_json::json!(t));
    assert_eq!(v["session_id"], "big", "hook JSON 原样转交");
}
```

再加：`session_end_hook_is_silent_without_lingtai`（PATH 里没有 lingtai → rc 0、零输出、`home/.lingtai` 不存在）；`session_start_hook_wakes_the_drainer`（假 lingtai 记到 `session flush --spawn`，且 stdout 里没有它的输出——其余 `lingtai` 调用让桩对 `memory view` 等返回空）。

- [x] **Step 2: 看它红**——Run: `cargo test -p lingtai-cli --test session_flush_e2e session_end_hook`；Expected: 旧脚本不调 `session flush --enqueue`（且 `calls.log` 不存在）。
- [x] **Step 3: 改脚本**

`session-end.sh` 整文件替换：

```bash
#!/usr/bin/env bash
# LingTai: SessionEnd（会话真正结束）只登记，投递交给后台进程。
#
# hook 的缺省预算只有 1.5 秒：这里不读会话文件、不碰网络，只把 stdin 的
# hook JSON 经 stdin 原样交给 `lingtai session flush --enqueue`（毫秒级——往
# ~/.lingtai/spool/pending/ 写一条待发记录，起一个脱离本进程的投递进程）。
# 投递走适配器路径：解析、脱敏、切段、逐段带发生时间上送；瞬时失败退避
# 重试，永久失败挪进 spool/failed/。排障：`lingtai session flush`（看队列）、
# `lingtai session flush --drain`（前台投递）。
command -v lingtai >/dev/null 2>&1 || exit 0
lingtai session flush --enqueue >/dev/null 2>&1
exit 0
```

`session-start.sh` 在 `command -v lingtai …` 之后加：

```bash
# 待发队列的后台投递：只唤起、不在前台等（上次会话结束时瞬时失败放弃的，
# 下次开会话就补上）
lingtai session flush --spawn >/dev/null 2>&1 || true
```

- [x] **Step 4: Run** — `cargo test -p lingtai-cli --test session_flush_e2e` 全绿；`install.rs` 的既有用例（脚本逐字节落盘）照常绿。
- [x] **Step 5: Commit** — `feat: 会话结束 hook 缩成登记垫片，会话开始 hook 唤起后台投递`

---

### Task 8: doctor 提示「已装脚本与内嵌版本不一致」

**Files:**
- Modify: `crates/lingtai-cli/src/cli/commands/install.rs`、`src/cli/commands/doctor.rs`、`locales/cli.yml`、`src/cli/i18n.rs`

- [x] **Step 1: 测试（先红）**

install.rs 的 tests：

```rust
    /// 手工拷了新脚本、二进制没换：新脚本调不到 `session flush`，采集会
    /// 静默停掉——doctor 要能指出来。没装的脚本不提。
    #[test]
    fn hook_drift_names_only_installed_scripts_that_differ() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        assert!(claude_hook_drift_lines(home).is_empty(), "没装 → 不提");
        let dir = claude_hooks_dir(home);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("session-end.sh"), "#!/usr/bin/env bash\necho old\n").unwrap();
        fs::write(dir.join("session-start.sh"), HOOK_SESSION_START).unwrap();
        let lines = claude_hook_drift_lines(home);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].contains(&dir.join("session-end.sh").display().to_string()));
    }
```

- [x] **Step 2: 看它红**（编译错误）。
- [x] **Step 3: 实现**

```rust
/// 已装 hook 脚本与内嵌版本逐字节比对，不一致的各给一行提示（没装的不
/// 提）。防「手工拷了新脚本、二进制没换」静默失效。
pub(crate) fn claude_hook_drift_lines(home: &Path) -> Vec<String> {
    let dir = claude_hooks_dir(home);
    CLAUDE_HOOK_SCRIPTS
        .iter()
        .filter(|(name, src)| {
            fs::read(dir.join(name)).is_ok_and(|installed| installed != src.as_bytes())
        })
        .map(|(name, _)| {
            let path = dir.join(name).display().to_string();
            ctf("doctor.hook_drift", &[("path", &path)])
        })
        .collect()
}
```

`doctor.rs` 的 `execute` 在 `println!("{table}")` 之后：

```rust
    if let Some(home) = dirs::home_dir() {
        for line in crate::cli::commands::install::claude_hook_drift_lines(&home) {
            println!("{line}");
        }
    }
```

`cli.yml` 加 `doctor.hook_drift`；守卫 → 81。

- [x] **Step 4: Run** — `cargo test -p lingtai-cli --bin lingtai hook_drift`、`cli_yml_keys` 全绿。
- [x] **Step 5: Commit** — `feat: lingtai doctor 提示已装 hook 脚本与内嵌版本不一致`

---

### Task 10: 文档与账本

**Files:**
- Modify: `docs/integrations.md`、`docs/integrations.zh-CN.md`（§3.1 SessionEnd 一段、§6.3 对照表、outbox 的说法）、`docs/api.md` / `api.zh-CN.md`（CLI 速查补 `lingtai session flush`）、`docs/architecture.md` / zh（安全或已知边界一节：待发记录不带身份、投递进程读客户端配置；hook 路径不再写裸会话 id 行）、`docs/testing.md` / zh（用例数与新增测试文件）、`docs/specs/2026-12-12-code-audit-fixes.md`（新增「十二、会话结束 hook 根治落地」一节：落地差异、读数、E-A/E-B/E-C 的证据状态、遗留）、`docs/specs/README.md`（设计稿行改「已落地」）、`docs/milestones*.md`（两语补行，落点 = 合并提交）
- 可能需要同步：`crates/lingtai-server/src/ingest_sched.rs` 模块头（如果它还写着「hook 那一行是并存的另一行」）、`README.md`

- [x] **Step 1: 逐处改**，事实句回码核（防返工规约第一条）。
- [x] **Step 2: 文档三项检查**（两语对齐 / 锚点 / 链接）读数与基线一致或更好。
- [x] **Step 3: Commit** — `docs: 会话结束 hook 根治的文档随动与账本记档`

---

### Task 11: 收口

- [x] **Step 1:** `scripts/test-all.sh`（后台，`LINGTAI_TEST_ALL_LOG=/tmp/…`；先确认机器上没有别的全量在跑）→ ALL PASS。
- [x] **Step 2:** 文档三项检查；`/tmp/docaudit` 的链接检查无新失配。
- [x] **Step 3:** 独立审查（子代理，给它 diff 与设计稿，不给我的结论），逐条回码核实后处置。
- [x] **Step 4:** 账本 §十二 终态 + 里程碑两语行；向用户报告：读数、按建议取的裁定点（R3–R7）、没做的 R2、留给用户手动跑的 E-A/E-B 命令、残留路径的清理命令。

## 执行偏差（2026-12-13 收口时补记；裁定全账在 `docs/specs/2026-12-12-code-audit-fixes.md` §十二）

- **fs4 的路径写错了**：同步 `FileExt` 在 crate 根导出（`use fs4::FileExt;`），不是 `fs4::fs_std`；取锁失败是 `io::ErrorKind::WouldBlock`。
- **投递循环的结构**：计划里是「`while let` 取下一条」。变异核验时「送达后不删记录」这个变异让循环在同一份记录上无限重投，改成外层按开轮快照、内层对同一条按退避重试；独立审查后又改成外层续轮（投递期间新登记的由同一轮接着送）+ 毒丸不堵队。
- **端到端用例不写绝对时间断言**：macOS 对新构建的大二进制有首次执行检查，拖慢进程创建，写死的「N 秒内」会假红；改为断言先后次序，hook 预算那条取三次里最快的一次。
- **旧版待发目录的转送自带退避**，不与待发队列共用轮数。
- **独立审查之后补的**（五组修复，逐条的核实与处置见账本 §十二）：失败从两类改三类（鉴权失败留队收手）；传输层错误除构造 / 重定向 / 解码外一律瞬时；毒丸不堵队；续轮接住投递期间登记的记录；删与挪之前核对记录没变；旧版目录里的坏文件不堵转送、读不出的记录不抄内容；`--config` 传给后台进程；空队列不起进程；doctor 报队列积压；队列目录与文件仅本人可读写；配了 `[llm.vision]` 时投递也做图片描述。
- **Task 3 重写 `session/mod.rs` 时把模块头注释删掉了**，审查发现后补回。
- **看状态与 doctor 只读**：`counts()` 原先顺手把读不出的记录挪进 `failed/`，改成只计数（挪是投递进程的事）。
- **排他锁用例改条件等待**：macOS 上 flock 在 close 之后要过几微秒才释放（约 1/90 的概率），同一进程里「放锁再取锁」的用例写成条件等待（上限 2 秒）。→ 第三次审查之后测准了，改成投递里取锁短暂重试，见下面「取锁重试」。
- **第二次独立审查之后补的**（第三轮五笔，逐条的核实与处置见账本 §十二）：「删前核对」换成认领制（处理前原子改名挪进 `claim/`，结束只动自己认领的那份，崩溃留下的认领下次投递一开始放回）；瞬时失败的记录跨触发计次（放弃过的每回只试一次、排在没试过的后面；放弃时同一回投递里有别的记录或旧版文件送达才记一次，记满五次挪进 `failed/`；服务端没起来的那几回不记）；旧版 outbox 先于待发队列转送、每个文件每回只试一次、不退避，没有可送内容的不算转送成功；`--drain` 摘要计入列举时挪进 `failed/` 的条数；队列读不出来不算空闲、doctor 报原因；权限收紧尽力而为；图片描述加 120 秒总时限、原图目录仅本人可读写。
- **计次规则的改判**：原方案是「每放弃一次记一次、满五次挪进 `failed/`」，推演时发现服务端没起来的那几回也会计——五回触发就把会话记成死信；改成只在同一回投递里有别的记录送达时才记。
- **取锁重试取代「只在用例里条件等待」**：上面那条只罩住了那一条用例。单线程小实验实测（本机 Darwin 25.6）：关掉握着排他锁的句柄后立刻再取，约一成次数报「已被占用」（握 0 微秒 0.8%，握 50 微秒以上 6%–12%），同一个句柄上解锁再上锁也一样（10%）；关到再开之间隔 100 微秒降到 0.06%、隔 500 微秒为 0。连续投递的用例（「停机十回」那条）在并行跑时约一半概率红，取锁加 5/10/20/40/40/40 毫秒重试（共约 155 毫秒）之后连跑六遍全绿；真有另一实例在跑时照样按「在跑」退出。
- **第三次独立审查之后补的**（十笔，逐条的核实与处置见账本 §十二）：旧版 outbox 是过渡路径——转送出错不挡待发队列，转送途中被删的文件与目录项跳过，隔离时源文件不在不算错；空会话（零段）不算「服务端是好的」证据；认领之后回读认领件（以盘上那一份为准）；从 `failed/` 挪回的记录清账、按没试过的排；被截断的那条不计次；死信原因带上最后一次失败的原因；送达时清掉 `failed/` 里同一会话的失败副本；封顶按登记时刻丢最旧；退避重试只重送上送、解析（含图片描述，120 秒时限按记录算）每回只做一次；`vision.rs` 原图目录收紧权限改尽力而为（macOS 上用不可改标志造出真实的 chmod 失败钉住）、图片描述完一张写回一张（取消时已描述的留着）。
