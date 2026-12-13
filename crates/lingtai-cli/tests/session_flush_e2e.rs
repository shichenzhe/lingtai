//! session flush 真二进制端到端：hook 登记 → 脱离的后台投递 → capture 收到清洗过的段。

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

fn bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_lingtai"))
}

/// 本文件的用例串行跑：执行真二进制的用例会触发系统对新构建二进制的首次
/// 执行检查（实测约 2.5 秒，期间进程创建整体变慢），与「hook 路径在 1.5 秒
/// 预算内」的计时断言撞在一起会假红。
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// 异步用例取锁。
async fn serial() -> tokio::sync::MutexGuard<'static, ()> {
    SERIAL.lock().await
}

/// 同步用例取锁。
fn serial_blocking() -> tokio::sync::MutexGuard<'static, ()> {
    SERIAL.blocking_lock()
}

/// HOME 指临时目录；LINGTAI_URL 指假服务端；界面语言走缺省（中文）；
/// PATH 里不放 lingtai——投递进程只能经 `current_exe()` 起。
fn env_for(home: &Path, url: &str) -> Vec<(String, String)> {
    let keep = ["PATH", "LANG", "TMPDIR"];
    std::env::vars()
        .filter(|(k, _)| keep.contains(&k.as_str()))
        .chain([
            ("HOME".into(), home.display().to_string()),
            ("LINGTAI_URL".into(), url.into()),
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
    let _serial = serial().await;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, ResponseTemplate};
    let srv = wiremock::MockServer::start().await;
    // 每段应答拖 2 秒（两段串行，投递至少 4 秒）：登记进程退出时投递必然还没
    // 完成——下面的断言不看绝对耗时（新构建的二进制首次执行要过系统检查，
    // 可能要两三秒），只看「登记进程退出时投递尚未完成」这一先后关系
    Mock::given(method("POST"))
        .and(path("/api/capture"))
        .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(2)))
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
            (
                "2026-12-13T01:00:00.000Z",
                "secret is sk-abcdefghijklmnopqrstuvwxyz0123456789 here",
            ),
            ("2026-12-13T03:00:00.000Z", "second window"),
        ],
    );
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
    // 这两个管道，这里得等它投递完、退出之后才返回
    let out = st.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out.stdout.is_empty() && out.stderr.is_empty(),
        "hook 路径零输出"
    );
    // 队列里剩下的：待发的 + 投递进程认领在手里的（处理期间记录在 claim/）
    let pending = home.join(".lingtai/spool/pending");
    let claim = home.join(".lingtai/spool/claim");
    let left_now = || {
        [&pending, &claim]
            .into_iter()
            .filter_map(|dir| std::fs::read_dir(dir).ok())
            .map(|it| it.count())
            .sum::<usize>()
    };
    // 登记进程已经退出，而投递还没完成：后台进程既没有跟着它一起死，也没有
    // 继承它的 stdio（继承了的话上面那句要等投递结束才返回）
    let n = srv.received_requests().await.unwrap().len();
    let left = left_now();
    assert!(
        n < 2 || left > 0,
        "登记进程退出时投递已经完成（请求 {n}，待发 {left}）——后台进程没有脱离"
    );
    // 登记进程不在了，投递在脱离的进程里继续：等两段请求、等记录被移出队列
    let deadline = Instant::now() + Duration::from_secs(40);
    loop {
        let n = srv.received_requests().await.unwrap().len();
        let left = left_now();
        if n >= 2 && left == 0 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "后台投递进程没有把段送完：请求 {n}，待发 {left}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let reqs = srv.received_requests().await.unwrap();
    let first = serde_json::from_slice::<serde_json::Value>(&reqs[0].body).unwrap();
    assert_eq!(first["payload"]["session_id"], "e2e-w001");
    assert_eq!(
        first["payload"]["at"], "2026-12-13T01:00:00.000Z",
        "at 取窗首消息时间"
    );
    assert_eq!(first["payload"]["project"], "lingtai");
    assert!(
        !String::from_utf8_lossy(&reqs[0].body).contains("sk-abcdefghij"),
        "凭据不得入库"
    );
    // 状态行：队列已空
    let st = std::process::Command::new(bin())
        .args(["session", "flush"])
        .env_clear()
        .envs(env_for(&home, &srv.uri()))
        .output()
        .unwrap();
    let line = String::from_utf8_lossy(&st.stdout);
    assert!(
        st.status.success() && line.contains("待发 0 条") && line.contains("失败 0 条"),
        "{line}"
    );
    srv.verify().await;
}

fn record_file(pending: &Path, transcript: &Path) -> PathBuf {
    use sha2::{Digest, Sha256};
    let hex = format!(
        "{:x}",
        Sha256::digest(transcript.to_string_lossy().as_bytes())
    );
    pending.join(format!("{}.json", &hex[..32]))
}

/// 待发封顶：队列满（1000 条）时再登记，丢最旧的一条，总数不超过封顶。
/// 测试进程先占住投递锁——登记时唤起的后台投递拿不到锁立即退出，队列不被
/// 动，断言不与它赛跑。
#[test]
fn enqueue_keeps_the_queue_within_the_cap() {
    let _serial = serial_blocking();
    use fs4::FileExt;
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let spool = home.join(".lingtai/spool");
    let pending = spool.join("pending");
    std::fs::create_dir_all(&pending).unwrap();
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(spool.join(".lock"))
        .unwrap();
    lock.try_lock_exclusive().unwrap();
    for i in 0..1000 {
        let t = tmp.path().join(format!("old{i}.jsonl"));
        std::fs::write(&t, "{}\n").unwrap();
        let rec = serde_json::json!({
            "transcript_path": t,
            "session_id": format!("old{i}"),
            "project": "p",
            "enqueued_at": format!("2026-12-12T00:{:02}:{:02}Z", i / 60, i % 60),
        });
        std::fs::write(record_file(&pending, &t), rec.to_string()).unwrap();
    }
    let oldest = record_file(&pending, &tmp.path().join("old0.jsonl"));
    let newest = tmp.path().join("new.jsonl");
    std::fs::write(&newest, "{}\n").unwrap();

    let mut st = std::process::Command::new(bin())
        .args(["session", "flush", "--enqueue"])
        .env_clear()
        .envs(env_for(&home, "http://127.0.0.1:1"))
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
                r#"{{"session_id":"new","transcript_path":{}}}"#,
                serde_json::json!(newest)
            )
            .as_bytes(),
        )
        .unwrap();
    let out = st.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!oldest.exists(), "超过封顶时丢最旧的一条");
    assert!(record_file(&pending, &newest).exists(), "新登记的在队列里");
    let st = std::process::Command::new(bin())
        .args(["session", "flush"])
        .env_clear()
        .envs(env_for(&home, "http://127.0.0.1:1"))
        .output()
        .unwrap();
    let line = String::from_utf8_lossy(&st.stdout);
    assert!(
        line.contains("待发 1000 条") && line.contains("失败 0 条"),
        "{line}"
    );
    // 锁一直持到断言做完：后台投递进程拿不到锁就走，不会在断言与 status
    // 之间把队列清掉
    drop(lock);
}

/// 队列空的时候 `--spawn`、没登记到记录的 `--enqueue` 都不起投递进程：
/// 会话开始、结束各触发一次，绝大多数时候队列都是空的。投递进程一起来
/// 就取锁建 `.lock`——它不在就是没起。
#[test]
fn an_empty_queue_starts_no_drainer() {
    let _serial = serial_blocking();
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let url = "http://127.0.0.1:1";
    let out = std::process::Command::new(bin())
        .args(["session", "flush", "--spawn"])
        .env_clear()
        .envs(env_for(&home, url))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let missing = tmp.path().join("gone.jsonl");
    let mut st = std::process::Command::new(bin())
        .args(["session", "flush", "--enqueue"])
        .env_clear()
        .envs(env_for(&home, url))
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
                r#"{{"session_id":"x","transcript_path":{}}}"#,
                serde_json::json!(missing)
            )
            .as_bytes(),
        )
        .unwrap();
    let out = st.wait_with_output().unwrap();
    assert!(out.status.success(), "{:?}", out.stderr);
    std::thread::sleep(Duration::from_millis(800));
    assert!(
        !home.join(".lingtai/spool/.lock").exists(),
        "队列空却起了投递进程"
    );
}

// ---- hook 脚本行为（真 bash 跑仓库 integrations/ 里的脚本；PATH 上放一个假的
// lingtai 记参数）。LINGTAI_URL 一律指死端口：脚本若还自己发请求，也送不到
// 任何真服务端。----

/// 最小 HTTP 应答器：收一个请求、记下请求体、回一段固定 JSON、关连接。
/// 请求体进共享的 Vec（按到达顺序）。线程随测试进程结束。
fn tiny_server(reply: &'static str) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let bodies = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = bodies.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut buf = Vec::new();
            let mut chunk = [0u8; 8192];
            let mut head_end = None;
            let mut len = 0usize;
            loop {
                let n = stream.read(&mut chunk).unwrap_or(0);
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk[..n]);
                if head_end.is_none()
                    && let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n")
                {
                    head_end = Some(i + 4);
                    let head = String::from_utf8_lossy(&buf[..i]).to_ascii_lowercase();
                    len = head
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length:"))
                        .and_then(|v| v.trim().parse().ok())
                        .unwrap_or(0);
                }
                if head_end.is_some_and(|h| buf.len() >= h + len) {
                    break;
                }
            }
            if let Some(h) = head_end {
                seen.lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&buf[h..]).into_owned());
            }
            let _ = stream.write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    reply.len(),
                    reply
                )
                .as_bytes(),
            );
        }
    });
    (url, bodies)
}

/// 接线证据：`--drain --config` 读到 `[llm.vision]` 时真去调视觉端点——
/// 配置 → 描述栈 → 投递这一段在 execute 里，单测覆盖不到。
#[test]
fn drain_describes_images_when_the_config_has_vision() {
    let _serial = serial_blocking();
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let (vision_url, vision_bodies) =
        tiny_server(r#"{"choices":[{"message":{"role":"assistant","content":"一个红色方块"}}]}"#);
    let (serve_url, capture_bodies) = tiny_server("{}");
    let cfg = tmp.path().join("lt.toml");
    std::fs::write(
        &cfg,
        format!(
            "[client]\nserver_url = \"{serve_url}\"\n\n[llm.vision]\nbase_url = \"{vision_url}\"\nmodel = \"test-vlm\"\n"
        ),
    )
    .unwrap();
    const PNG_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
    let t = tmp.path().join("img.jsonl");
    std::fs::write(
        &t,
        r#"{"type":"user","timestamp":"2026-12-13T01:00:00.000Z","message":{"content":[{"type":"text","text":"看这张图"},{"type":"image","source":{"type":"base64","media_type":"image/png","data":"__PNG__"}}]}}"#
            .replace("__PNG__", PNG_B64),
    )
    .unwrap();
    let pending = home.join(".lingtai/spool/pending");
    std::fs::create_dir_all(&pending).unwrap();
    std::fs::write(
        record_file(&pending, &t),
        serde_json::json!({
            "transcript_path": t,
            "session_id": "img",
            "project": "p",
            "enqueued_at": "2026-12-13T01:05:00Z",
        })
        .to_string(),
    )
    .unwrap();
    let out = std::process::Command::new(bin())
        .args(["session", "flush", "--drain", "--config"])
        .arg(&cfg)
        .env_clear()
        .envs(env_for(&home, &serve_url))
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.contains("已投递 1 份会话"),
        "{:?} {stdout}",
        out.stderr
    );
    assert_eq!(vision_bodies.lock().unwrap().len(), 1, "调了一次视觉端点");
    let captured = capture_bodies.lock().unwrap();
    assert_eq!(captured.len(), 1);
    assert!(
        captured[0].contains("一个红色方块"),
        "描述接在占位行后面：{}",
        captured[0]
    );
    assert!(!record_file(&pending, &t).exists(), "送达后记录移出待发");
}

fn hooks_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../integrations/claude-code/hooks")
}

/// PATH 上放一个假的 lingtai：把参数记进 `$STUB_LOG`、把 stdin 原样追加进
/// `$STUB_STDIN`；`session flush` 的调用故意往 stdout / stderr 各吐一行（hook
/// 必须把它们丢掉）。
fn stub_lingtai(tmp: &Path) -> PathBuf {
    let bin = tmp.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let stub = bin.join("lingtai");
    std::fs::write(
        &stub,
        concat!(
            "#!/bin/sh\n",
            // session flush 的调用故意出声：钉住 hook 侧把它的输出丢弃
            "case \"$1 $2\" in \"session flush\") echo 'stub stdout'; echo 'stub stderr' >&2;; esac\n",
            "printf '%s\\n' \"$*\" >> \"$STUB_LOG\"\n",
            "cat >> \"$STUB_STDIN\"\n",
        ),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    bin
}

fn read_lines(p: &Path) -> Vec<String> {
    std::fs::read_to_string(p)
        .unwrap_or_default()
        .lines()
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect()
}

/// 会话结束时 hook 只做登记：不读会话文件（60 MB，远超命令行参数上限——
/// 旧脚本在这一点上必丢）、不碰网络、零输出，在 1.5 秒缺省预算内返回。
#[test]
fn session_end_hook_registers_within_the_hook_budget_without_reading_the_session() {
    let _serial = serial_blocking();
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let bin = stub_lingtai(tmp.path());
    let log = tmp.path().join("calls.log");
    let stdin_copy = tmp.path().join("stdin.json");
    let t = tmp.path().join("big.jsonl");
    let line = format!(
        "{}\n",
        r#"{"type":"user","cwd":"/w/lingtai","timestamp":"2026-12-13T01:00:00.000Z","message":{"content":"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"}}"#
    );
    let f = std::fs::File::create(&t).unwrap();
    let mut w = std::io::BufWriter::new(&f);
    for _ in 0..(60 * 1024 * 1024 / line.len()) {
        w.write_all(line.as_bytes()).unwrap();
    }
    w.flush().unwrap();

    // 连跑三次取最快的一次：hook 的预算是硬约束，但测试机的进程创建会被
    // 系统级的瞬时卡顿拖慢（并行跑着的别的构建、新构建二进制的首次执行检查）
    let hook_input = format!(
        r#"{{"session_id":"big","transcript_path":{},"cwd":{},"hook_event_name":"SessionEnd","reason":"other"}}"#,
        serde_json::json!(t),
        serde_json::json!("/w/lingtai")
    );
    let mut elapsed = Vec::new();
    for _ in 0..3 {
        // 假件把每次的 stdin 追加进同一个文件：每次只留本次的
        let _ = std::fs::remove_file(&stdin_copy);
        let start = Instant::now();
        let mut st = std::process::Command::new("/bin/bash")
            .arg(hooks_dir().join("session-end.sh"))
            .env_clear()
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .env("HOME", &home)
            .env("LINGTAI_URL", "http://127.0.0.1:1")
            .env("STUB_LOG", &log)
            .env("STUB_STDIN", &stdin_copy)
            .current_dir(tmp.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        st.stdin
            .take()
            .unwrap()
            .write_all(hook_input.as_bytes())
            .unwrap();
        let out = st.wait_with_output().unwrap();
        elapsed.push(start.elapsed());
        assert_eq!(out.status.code(), Some(0), "{:?}", out.stderr);
        assert!(
            out.stdout.is_empty() && out.stderr.is_empty(),
            "hook 契约零输出：{:?} / {:?}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let fastest = elapsed.iter().min().unwrap();
    assert!(
        *fastest < Duration::from_millis(1500),
        "hook 路径必须在 1.5 秒缺省预算内（三次实测：{elapsed:?}）"
    );
    assert_eq!(
        read_lines(&log),
        vec!["session flush --enqueue".to_string(); 3]
    );
    let got: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&stdin_copy).unwrap()).unwrap();
    assert_eq!(
        got["transcript_path"],
        serde_json::json!(t),
        "hook JSON 原样转交"
    );
    assert_eq!(got["session_id"], "big");
    assert!(
        !home.join(".lingtai").join("outbox").exists(),
        "不再写旧版待发目录"
    );
}

#[test]
fn session_end_hook_is_silent_without_lingtai() {
    let _serial = serial_blocking();
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let t = tmp.path().join("s.jsonl");
    std::fs::write(&t, "{}\n").unwrap();
    let mut out = std::process::Command::new("/bin/bash")
        .arg(hooks_dir().join("session-end.sh"))
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", &home)
        .env("LINGTAI_URL", "http://127.0.0.1:1")
        .current_dir(tmp.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    out.stdin
        .take()
        .unwrap()
        .write_all(format!(r#"{{"transcript_path":{}}}"#, serde_json::json!(t)).as_bytes())
        .unwrap();
    let out = out.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert!(out.stdout.is_empty() && out.stderr.is_empty());
    assert!(!home.join(".lingtai").exists(), "没装 lingtai 就什么都不落");
}

/// 会话开始 hook 唤起后台投递（上次会话结束时瞬时失败放弃的，这次补上），
/// 且它的输出不混进注入文本。
#[test]
fn session_start_hook_wakes_the_drainer() {
    let _serial = serial_blocking();
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let bin = stub_lingtai(tmp.path());
    let log = tmp.path().join("calls.log");
    let out = std::process::Command::new("/bin/bash")
        .arg(hooks_dir().join("session-start.sh"))
        .env_clear()
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("HOME", &home)
        .env("STUB_LOG", &log)
        .env("STUB_STDIN", tmp.path().join("stdin.json"))
        .current_dir(tmp.path())
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{:?}", out.stderr);
    let calls = read_lines(&log);
    assert!(
        calls.iter().any(|c| c == "session flush --spawn"),
        "会话开始要唤起后台投递：{calls:?}"
    );
    assert_eq!(
        calls[0], "session flush --spawn",
        "先唤起再取索引（取索引失败会提前退出）"
    );
    // 空索引 → 只有标题与工具指引两行（既有契约），投递的唤起不混进注入文本
    let stdout = String::from_utf8_lossy(&out.stdout);
    let injected: Vec<&str> = stdout.lines().collect();
    assert_eq!(injected.len(), 2, "{injected:?}");
    assert!(
        injected[0].starts_with("【LingTai 记忆索引】"),
        "{injected:?}"
    );
    assert!(
        injected
            .iter()
            .all(|l| !l.contains("stub") && !l.contains("flush")),
        "{injected:?}"
    );
}

/// 行为证据（不依赖假件）：真 hook 脚本 + 真 lingtai + 真 serve（sqlite 临时
/// 库）。会话结束 → 脱离的后台投递把两段送进 serve → 底账里出现带发生
/// 时间的段、凭据已脱敏、project 取自消息里的 cwd、全文可经 REST 读回。
#[tokio::test(flavor = "multi_thread")]
async fn session_end_hook_lands_redacted_segments_in_a_real_serve() {
    let _serial = serial().await;
    let port = {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        l.local_addr().unwrap().port()
    };
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let data_dir = tmp.path().join("data");
    let cfg = tmp.path().join("serve.toml");
    std::fs::write(
        &cfg,
        format!(
            "[server]\nbind = \"127.0.0.1:{port}\"\n\n[storage]\ndata_dir = \"{}\"\n\n\
             [backup]\nstrategy = \"snapshot\"\ninterval_secs = 3600\nkeep = 2\n",
            data_dir.display()
        ),
    )
    .unwrap();
    let serve_log = tmp.path().join("serve.log");
    let mut serve = tokio::process::Command::new(bin())
        .args(["-l", "info", "serve", "--config"])
        .arg(&cfg)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(std::fs::File::create(&serve_log).unwrap())
        .spawn()
        .expect("spawn lingtai serve");
    let url = format!("http://127.0.0.1:{port}");
    let http = reqwest::Client::new();
    let mut ready = false;
    for _ in 0..150 {
        if let Ok(Ok(r)) = tokio::time::timeout(
            Duration::from_secs(2),
            http.get(format!("{url}/api/index")).send(),
        )
        .await
            && r.status().as_u16() == 200
        {
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert!(
        ready,
        "serve 30s 内未就绪；日志：{}",
        std::fs::read_to_string(&serve_log).unwrap_or_default()
    );

    // hook 按 PATH 上的名字 `lingtai` 调 CLI：临时目录里放一个指向被测二进制的链接
    #[cfg(unix)]
    {
        let bin_dir = tmp.path().join("bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        std::os::unix::fs::symlink(bin(), bin_dir.join("lingtai")).unwrap();
    }
    let t = transcript(
        tmp.path(),
        "real.jsonl",
        &[
            (
                "2026-12-13T01:00:00.000Z",
                "my key is sk-abcdefghijklmnopqrstuvwxyz0123456789 keep this sentence",
            ),
            (
                "2026-12-13T03:00:00.000Z",
                "second window of the same session",
            ),
        ],
    );
    let mut st = std::process::Command::new("/bin/bash")
        .arg(hooks_dir().join("session-end.sh"))
        .env_clear()
        .env(
            "PATH",
            format!("{}:/usr/bin:/bin", tmp.path().join("bin").display()),
        )
        .env("HOME", &home)
        .env("LINGTAI_URL", &url)
        .current_dir(tmp.path())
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
                r#"{{"session_id":"real","transcript_path":{},"cwd":{},"hook_event_name":"SessionEnd","reason":"other"}}"#,
                serde_json::json!(t),
                serde_json::json!("/somewhere/else")
            )
            .as_bytes(),
        )
        .unwrap();
    let out = st.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{:?}", out.stderr);
    assert!(
        out.stdout.is_empty() && out.stderr.is_empty(),
        "hook 契约零输出"
    );

    // 后台投递是异步的、逐段上送：轮询两段的底账列表直到都在（只查一次
    // 第二段的话，第一段刚落库时它可能还没到）
    let mut rows: Vec<serde_json::Value> = Vec::new();
    let mut second: Vec<serde_json::Value> = Vec::new();
    async fn rows_of(
        http: &reqwest::Client,
        base: &str,
        id: &str,
    ) -> Option<Vec<serde_json::Value>> {
        http.get(format!("{base}/api/transcripts?session_id={id}"))
            .send()
            .await
            .ok()?
            .json::<Vec<serde_json::Value>>()
            .await
            .ok()
    }
    for _ in 0..200 {
        if let (Some(a), Some(b)) = (
            rows_of(&http, &url, "real-w001").await,
            rows_of(&http, &url, "real-w002").await,
        ) && !a.is_empty()
            && !b.is_empty()
        {
            rows = a;
            second = b;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(
        rows.len(),
        1,
        "第一段 20s 内没有落库；serve 日志：{}",
        std::fs::read_to_string(&serve_log).unwrap_or_default()
    );
    // 列表把时间归一成九位小数的 RFC3339：按时刻比
    let at =
        |v: &serde_json::Value| chrono::DateTime::parse_from_rfc3339(v.as_str().unwrap()).unwrap();
    assert_eq!(
        at(&rows[0]["at"]),
        chrono::DateTime::parse_from_rfc3339("2026-12-13T01:00:00.000Z").unwrap(),
        "at 是发生时间，不是投递时刻"
    );
    assert_eq!(
        rows[0]["project"], "lingtai",
        "project 取自首条消息的 cwd，不是登记时的工作目录"
    );
    assert_eq!(rows[0]["agent"], "claude-code");
    assert_eq!(second.len(), 1, "第二段也在");
    // 全文：凭据脱敏、正文保留
    let id = rows[0]["id"].as_str().unwrap();
    let detail: serde_json::Value = http
        .get(format!("{url}/api/transcripts/{id}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let full = detail.to_string();
    assert!(!full.contains("sk-abcdefghij"), "凭据不得入库：{full}");
    assert!(full.contains("sk-***"), "脱敏占位在：{full}");
    assert!(full.contains("keep this sentence"), "{full}");

    let _ = serve.start_kill();
    let _ = serve.wait().await;
}
