//! session flush 真二进制端到端：hook 登记 → 脱离的后台投递 → capture 收到清洗过的段。

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

fn bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_lingtai"))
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
    let pending = home.join(".lingtai/spool/pending");
    let left_now = || {
        std::fs::read_dir(&pending)
            .map(|it| it.count())
            .unwrap_or(0)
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
    drop(lock);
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
}
