//! `session flush` 的单元用例（从 `flush.rs` 拆出，生产面留在原处）。

use super::*;

fn rec(path: &Path, at: &str) -> PendingRecord {
    PendingRecord {
        transcript_path: path.to_path_buf(),
        session_id: "s".into(),
        project: "p".into(),
        enqueued_at: at.into(),
        given_up: false,
        confirmed_giveups: 0,
        retry_after: None,
        failed_reason: None,
        failed_at: None,
        compact: false,
        vision_deferrals: 0,
    }
}

/// 往旧版待发目录（`~/.lingtai/outbox/`）写一份旧版 hook 留下的整文件载荷：
/// 一行用户消息 `text`，会话 id `session_id`。
fn write_legacy(spool: &Spool, name: &str, session_id: &str, text: &str) {
    let content = format!(
        r#"{{"type":"user","timestamp":"2026-12-12T01:00:00.000Z","message":{{"content":"{text}"}}}}
"#
    );
    let payload = serde_json::json!({"kind":"transcript","payload":{"machine":"m","project":"oldproj",
        "session_id":session_id,"agent":"claude-code","content":content}});
    std::fs::create_dir_all(spool.legacy_outbox()).unwrap();
    std::fs::write(spool.legacy_outbox().join(name), payload.to_string()).unwrap();
}

/// 等到桩收到第一个请求（上限 30 秒——投递一直不发请求时别无限等）。
async fn wait_until_requested(srv: &wiremock::MockServer) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while srv.received_requests().await.unwrap().is_empty() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "30 秒内没等到任何请求"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// 盘上（pending/ 或 failed/）某个会话文件的那条记录；两边都没有返回 None。
fn stored(spool: &Spool, t: &Path) -> Option<PendingRecord> {
    let name = record_name(t);
    [&spool.pending_dir(), &spool.failed_dir()]
        .into_iter()
        .filter_map(|dir| std::fs::read(dir.join(&name)).ok())
        .find_map(|b| serde_json::from_slice(&b).ok())
}

/// 可拨的时钟：返回（拨盘，取值闭包）——放弃过的记录按「下次可试时刻」
/// 轮转，多回投递累计计次的用例靠推它过冷却。
fn fixed_clock(
    at: &'static str,
) -> (
    std::rc::Rc<std::cell::Cell<&'static str>>,
    impl Fn() -> String,
) {
    let cell = std::rc::Rc::new(std::cell::Cell::new(at));
    let probe = std::rc::Rc::clone(&cell);
    let clock = move || probe.get().to_string();
    (cell, clock)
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
    for (name, at) in [
        ("b.jsonl", "2026-12-13T03:00:00Z"),
        ("a.jsonl", "2026-12-13T01:00:00Z"),
    ] {
        let t = tmp.path().join(name);
        std::fs::write(&t, "x").unwrap();
        spool.enqueue(&rec(&t, at)).unwrap();
    }
    std::fs::create_dir_all(tmp.path().join("spool/pending")).unwrap();
    std::fs::write(tmp.path().join("spool/pending/broken.json"), b"{not json").unwrap();
    let all = spool.pending().unwrap();
    let names: Vec<_> = all
        .iter()
        .map(|(p, _)| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    let want: Vec<_> = [
        record_name(&tmp.path().join("a.jsonl")),
        record_name(&tmp.path().join("b.jsonl")),
    ]
    .into_iter()
    .collect();
    assert_eq!(names, want, "最旧优先；读不出的记录不堵队首");
    let failed = std::fs::read_dir(tmp.path().join("spool/failed"))
        .unwrap()
        .count();
    assert_eq!(failed, 1, "读不出的记录挪进 failed");
}

/// 读不出的记录挪进 failed/ 时只留文件名与原因，不抄内容——不知道里面
/// 是什么的东西原样搬家等于换个目录继续放着。
#[test]
fn unreadable_record_is_quarantined_without_its_bytes() {
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    std::fs::create_dir_all(spool.pending_dir()).unwrap();
    std::fs::write(
        spool.pending_dir().join("broken.json"),
        b"{not json, SECRET sk-abcdefghijklmnopqrstuvwxyz0123456789",
    )
    .unwrap();
    assert!(spool.pending().unwrap().is_empty());
    let moved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(spool.failed_dir().join("broken.json")).unwrap())
            .unwrap();
    assert_eq!(moved["failed_file"], "broken.json");
    assert_eq!(moved["failed_reason"], "unreadable_record");
    assert!(moved.get("transcript_path").is_none(), "{moved}");
    let failed = std::fs::read_to_string(spool.failed_dir().join("broken.json")).unwrap();
    assert!(!failed.contains("SECRET"), "{failed}");
}

/// pending/ 里混进一个不是文件的东西（比如同名目录）：跳过，不让它
/// 每次都把列举弄失败、堵住整条队列。
#[test]
fn pending_ignores_entries_that_are_not_files() {
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let t = tmp.path().join("a.jsonl");
    std::fs::write(&t, "x").unwrap();
    spool.enqueue(&rec(&t, "2026-12-13T01:00:00Z")).unwrap();
    std::fs::create_dir_all(spool.pending_dir().join("dir.json")).unwrap();
    let all = spool.pending().unwrap();
    assert_eq!(all.len(), 1, "{all:?}");
    assert!(
        spool.pending_dir().join("dir.json").is_dir(),
        "别人的东西不动"
    );
    assert_eq!(
        spool.counts().unwrap(),
        (1, 0, Some("2026-12-13T01:00:00Z".into()))
    );
}

/// 看状态与 doctor 只读：队列里有读不出的记录时照样算在待发里、不挪动
/// 它——挪是投递进程的事，诊断命令不该动状态。
#[test]
fn counts_does_not_touch_the_queue() {
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let t = tmp.path().join("a.jsonl");
    std::fs::write(&t, "x").unwrap();
    spool.enqueue(&rec(&t, "2026-12-13T02:00:00Z")).unwrap();
    let b = tmp.path().join("b.jsonl");
    std::fs::write(&b, "x").unwrap();
    spool.enqueue(&rec(&b, "2026-12-13T01:00:00Z")).unwrap();
    std::fs::write(spool.pending_dir().join("broken.json"), b"{not json").unwrap();
    let (pending, failed, oldest) = spool.counts().unwrap();
    assert_eq!((pending, failed), (3, 0), "读不出的也算在待发里");
    assert_eq!(oldest.as_deref(), Some("2026-12-13T01:00:00Z"));
    assert!(
        spool.pending_dir().join("broken.json").exists(),
        "看状态不挪记录"
    );
    assert!(!spool.failed_dir().exists(), "更不该建 failed/");
}

/// 队列目录与文件仅本人可读：记录里有会话文件路径，failed/ 里还有旧
/// 载荷的元信息。
#[cfg(unix)]
#[test]
fn spool_dirs_and_files_are_private_to_the_owner() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let t = tmp.path().join("a.jsonl");
    std::fs::write(&t, "x").unwrap();
    spool.enqueue(&rec(&t, "2026-12-13T01:00:00Z")).unwrap();
    let (path, snap) = spool.pending().unwrap().remove(0);
    let claimed = spool.claim(&path).unwrap().unwrap();
    let f = spool
        .quarantine(&claimed, &snap, "source_missing", "2026-12-13T01:05:00Z")
        .unwrap();
    drop(spool.lock().unwrap().unwrap());
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    for dir in [
        spool.root.clone(),
        spool.pending_dir(),
        spool.claim_dir(),
        spool.failed_dir(),
    ] {
        assert_eq!(mode(&dir), 0o700, "{}", dir.display());
    }
    assert_eq!(mode(&f), 0o600, "failed/ 里的记录");
    assert_eq!(mode(&spool.root.join(".lock")), 0o600, "锁文件");
}

/// 永久失败：以快照为准附上原因与时刻，挪进 failed/，认领件删掉。
#[test]
fn quarantine_attaches_reason_and_removes_the_record() {
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let t = tmp.path().join("a.jsonl");
    std::fs::write(&t, "x").unwrap();
    spool.enqueue(&rec(&t, "2026-12-13T01:00:00Z")).unwrap();
    let (path, snap) = spool.pending().unwrap().remove(0);
    let claimed = spool.claim(&path).unwrap().unwrap();
    assert!(
        !path.exists() && claimed.exists(),
        "认领 = 从待发挪进 claim/"
    );
    assert!(spool.claim(&path).unwrap().is_none(), "已经不在待发里了");
    let f = spool
        .quarantine(&claimed, &snap, "source_missing", "2026-12-13T01:05:00Z")
        .unwrap();
    assert!(f.starts_with(tmp.path().join("spool/failed")));
    assert!(!claimed.exists());
    let body: PendingRecord = serde_json::from_slice(&std::fs::read(&f).unwrap()).unwrap();
    assert_eq!(body.failed_reason.as_deref(), Some("source_missing"));
    assert_eq!(body.failed_at.as_deref(), Some("2026-12-13T01:05:00Z"));
    assert_eq!(spool.counts().unwrap(), (0, 1, None));
}

/// 认领件还没送出去：看状态与 doctor 把它算在待发里——投递进程半路崩溃
/// 之后，记录只在 claim/ 里，不能两边都不计、像凭空消失了一样。
#[test]
fn a_claimed_record_still_counts_as_pending() {
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let t = tmp.path().join("a.jsonl");
    std::fs::write(&t, "x").unwrap();
    spool.enqueue(&rec(&t, "2026-12-13T01:00:00Z")).unwrap();
    let (path, _) = spool.pending().unwrap().remove(0);
    spool.claim(&path).unwrap().unwrap();
    assert_eq!(
        spool.counts().unwrap(),
        (1, 0, Some("2026-12-13T01:00:00Z".into())),
        "认领件算在待发里"
    );
}

/// 从 failed/ 挪回 pending/ 的旧版待发文件（整文件载荷，不是待发记录的
/// 形状）：挪进 failed/ 时不覆盖 failed/ 里已有的同名文件。
#[test]
fn an_unreadable_record_does_not_overwrite_its_failed_copy() {
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    std::fs::create_dir_all(spool.failed_dir()).unwrap();
    std::fs::create_dir_all(spool.pending_dir()).unwrap();
    std::fs::write(
        spool.failed_dir().join("session-end-1.json"),
        r#"{"transcript_path":"/keep/me.jsonl"}"#,
    )
    .unwrap();
    std::fs::write(
        spool.pending_dir().join("session-end-1.json"),
        r#"{"transcript_path":"/keep/me.jsonl"}"#,
    )
    .unwrap();
    assert!(spool.pending().unwrap().is_empty());
    assert!(
        !spool.pending_dir().join("session-end-1.json").exists(),
        "待发里的那份拿掉"
    );
    assert_eq!(
        std::fs::read_to_string(spool.failed_dir().join("session-end-1.json")).unwrap(),
        r#"{"transcript_path":"/keep/me.jsonl"}"#,
        "failed/ 里的原样留着"
    );
}

/// 隔离一条读不出的待发记录时，它在「看出读不出」与「动手隔离」之间又没
/// 了（微秒级窗口，这里直接调函数造）：占位照留、不算错。
#[test]
fn quarantining_an_unreadable_record_that_is_already_gone_is_not_an_error() {
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let gone = spool.pending_dir().join("deadbeef.json");
    spool
        .quarantine_unreadable(&gone, "unreadable_record", "2026-12-13T01:00:00Z")
        .unwrap();
    let v: serde_json::Value =
        serde_json::from_slice(&std::fs::read(spool.failed_dir().join("deadbeef.json")).unwrap())
            .unwrap();
    assert_eq!(v["failed_file"], "deadbeef.json");
    assert_eq!(v["failed_reason"], "unreadable_record");
}

/// 投递进程处理一条记录前先把它从 pending/ 挪进 claim/（认领）；半路崩溃
/// 的话认领件留在那里——下一次投递一开始就放回待发重送（同键幂等）。
#[tokio::test]
async fn a_claim_left_by_a_crashed_drainer_is_delivered_next_time() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, ResponseTemplate};
    let (srv, base) = mock().await;
    Mock::given(method("POST"))
        .and(path("/api/capture"))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(srv)
        .await;
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let t = transcript(
        tmp.path(),
        "abc.jsonl",
        &[("2026-12-13T01:00:00.000Z", "hi")],
    );
    spool.enqueue(&rec(&t, "2026-12-13T01:05:00Z")).unwrap();
    let name = record_name(&t);
    std::fs::create_dir_all(spool.root.join("claim")).unwrap();
    std::fs::rename(
        spool.pending_dir().join(&name),
        spool.root.join("claim").join(&name),
    )
    .unwrap();
    assert!(!spool.is_idle().unwrap(), "有认领件就不算空闲");
    let rep = drain(&spool, &base, None, None, &mut |_| {})
        .await
        .unwrap()
        .unwrap();
    assert_eq!((rep.delivered, rep.failed, rep.pending), (1, 0, 0));
    assert_eq!(
        std::fs::read_dir(spool.root.join("claim")).unwrap().count(),
        0,
        "处理完 claim/ 是空的"
    );
    srv.verify().await;
}

/// 整轮收手（鉴权失败）时，正在处理的那一条放回待发，不丢。
#[tokio::test]
async fn the_record_in_hand_goes_back_when_the_round_stops() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, ResponseTemplate};
    let (srv, base) = mock().await;
    Mock::given(method("POST"))
        .and(path("/api/capture"))
        .respond_with(ResponseTemplate::new(401))
        .mount(srv)
        .await;
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let t = transcript(
        tmp.path(),
        "abc.jsonl",
        &[("2026-12-13T01:00:00.000Z", "hi")],
    );
    spool.enqueue(&rec(&t, "2026-12-13T01:05:00Z")).unwrap();
    drain(&spool, &base, None, None, &mut |_| {})
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        spool.counts().unwrap(),
        (1, 0, Some("2026-12-13T01:05:00Z".into()))
    );
}

#[test]
fn trim_oldest_drops_beyond_the_cap() {
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    for i in 0..5 {
        let t = tmp.path().join(format!("{i}.jsonl"));
        std::fs::write(&t, "x").unwrap();
        spool
            .enqueue(&rec(&t, &format!("2026-12-13T01:0{i}:00Z")))
            .unwrap();
    }
    assert_eq!(spool.trim_oldest(3).unwrap(), 2);
    let all = spool.pending().unwrap();
    let keep: Vec<_> = all
        .iter()
        .map(|(p, _)| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        keep,
        vec![
            record_name(&tmp.path().join("2.jsonl")),
            record_name(&tmp.path().join("3.jsonl")),
            record_name(&tmp.path().join("4.jsonl")),
        ]
    );
    assert_eq!(
        spool.counts().unwrap().2.as_deref(),
        Some("2026-12-13T01:02:00Z")
    );
}

/// 封顶丢的是登记时刻最旧的那条——放弃过的记录排在没试过的后面（那是
/// 投递次序），不能因此把更老的留下、丢掉更新的。
#[test]
fn trim_oldest_drops_the_oldest_even_if_it_was_tried_before() {
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let mut old = rec(&tmp.path().join("a.jsonl"), "2026-12-13T01:05:00Z");
    old.given_up = true;
    std::fs::write(&old.transcript_path, "x").unwrap();
    spool.enqueue(&old).unwrap();
    for (i, name) in ["b", "c"].iter().enumerate() {
        let t = tmp.path().join(format!("{name}.jsonl"));
        std::fs::write(&t, "x").unwrap();
        spool
            .enqueue(&rec(&t, &format!("2026-12-13T01:0{}:00Z", 6 + i)))
            .unwrap();
    }
    assert_eq!(spool.trim_oldest(2).unwrap(), 1);
    let left: Vec<_> = spool
        .pending()
        .unwrap()
        .into_iter()
        .map(|(p, _)| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        left,
        vec![
            record_name(&tmp.path().join("b.jsonl")),
            record_name(&tmp.path().join("c.jsonl")),
        ],
        "丢的是最旧的 a（放弃过的那一条）"
    );
}

#[test]
fn lock_is_exclusive_and_released_with_the_handle() {
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let first = spool.lock().unwrap();
    assert!(first.is_some());
    assert!(spool.lock().unwrap().is_none(), "第二个投递进程拿不到锁");
    drop(first);
    // macOS 上关掉持锁的句柄后，紧接着重开取锁偶尔仍被拒（整套跑 90 次见过
    // 1 次，内核的解锁晚几微秒）——等到解开为止，上限 2 秒
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while spool.lock().unwrap().is_none() {
        assert!(
            std::time::Instant::now() < deadline,
            "句柄释放即解锁（进程崩溃同理）"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// 后台投递进程的命令行带上 `--config`——否则 `--spawn --config` 静默无效。
#[test]
fn drainer_command_carries_the_config_path() {
    let tmp = tempfile::tempdir().unwrap();
    let log = drain_log(tmp.path());
    let args = |cmd: &std::process::Command| {
        cmd.get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
    };
    let plain = drainer_command(Path::new("/bin/lingtai"), None, &log);
    assert_eq!(args(&plain), ["session", "flush", "--drain"]);
    let with = drainer_command(
        Path::new("/bin/lingtai"),
        Some(Path::new("/x/lt.toml")),
        &log,
    );
    assert_eq!(
        args(&with),
        ["session", "flush", "--drain", "--config", "/x/lt.toml"]
    );
}

/// 后台投递进程的 stderr 追加到 spool 根下的 drain.txt（unix 下仅本人可读写）：
/// 起两次各追加一段、stdin / stdout 仍接空；起进程之前文件已超过上限就先截断
/// 再追加；文件打不开（这里是目录挡着）时 stderr 退回接空、进程照常起。
#[cfg(unix)]
#[test]
fn drainer_command_appends_stderr_to_the_spool_log() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let log = drain_log(tmp.path());
    assert_eq!(log, tmp.path().join("drain.txt"));
    // 假的可执行文件：/bin/sh 把 `session` 当脚本名——报错走 stderr
    let run = || {
        drainer_command(Path::new("/bin/sh"), None, &log)
            .output()
            .unwrap()
    };
    let first = run();
    assert!(!first.status.success(), "sh 找不到脚本");
    assert!(
        first.stdout.is_empty() && first.stderr.is_empty(),
        "stdin / stdout 接空、stderr 进文件：{:?}",
        first
    );
    let text = std::fs::read_to_string(&log).unwrap();
    assert!(text.contains("session"), "{text}");
    assert_eq!(
        std::fs::metadata(&log).unwrap().permissions().mode() & 0o777,
        0o600,
        "仅本人可读写"
    );
    run();
    let more = std::fs::read_to_string(&log).unwrap();
    assert!(
        more.len() > text.len() && more.starts_with(&text),
        "追加而不是覆盖：{more:?}"
    );
    // 超过上限：先截断再追加
    std::fs::write(&log, "x".repeat(DRAIN_LOG_MAX as usize + 1)).unwrap();
    run();
    let cut = std::fs::read_to_string(&log).unwrap();
    assert!(
        cut.len() < DRAIN_LOG_MAX as usize && cut.contains("session") && !cut.contains("xxxx"),
        "起进程之前先截断：{} 字节",
        cut.len()
    );
    // 打不开：目录挡着 → stderr 接空、进程照常起
    std::fs::remove_file(&log).unwrap();
    std::fs::create_dir(&log).unwrap();
    let fallback = run();
    assert!(
        fallback.stdout.is_empty() && fallback.stderr.is_empty(),
        "stderr 退回接空：{:?}",
        fallback
    );
}

/// `--drain` 的退出码：全送完 0；有挪进 failed/ 的或仍有待发 1。
#[test]
fn drain_exit_code_is_nonzero_when_anything_is_left() {
    let mut rep = DrainReport::default();
    assert_eq!(drain_exit_code(&rep), 0, "空队列");
    rep.delivered = 3;
    rep.segments = 7;
    rep.legacy = 1;
    assert_eq!(drain_exit_code(&rep), 0, "全送完");
    rep.failed = 1;
    assert_eq!(drain_exit_code(&rep), 1, "有失败");
    rep.failed = 0;
    rep.pending = 1;
    assert_eq!(
        drain_exit_code(&rep),
        1,
        "有残留（含推迟与冷却中的放弃记录）"
    );
}

/// 积压年龄的人读形态：秒 / 分 / 时分 / 天各在边界上换档；没有待发、
/// 解析不出都是 `-`；登记时刻在未来（时钟回拨）按 0 秒算。
#[test]
fn waited_text_reads_like_a_clock() {
    let now = "2026-12-13T02:00:00Z";
    assert_eq!(waited_text(now, None), "-");
    assert_eq!(waited_text(now, Some("garbage")), "-");
    assert_eq!(waited_text("garbage", Some(now)), "-");
    let ago = |secs: i64| {
        (chrono::DateTime::parse_from_rfc3339(now).unwrap() - chrono::Duration::seconds(secs))
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
    };
    for (secs, want) in [
        (0, "0s"),
        (45, "45s"),
        (59, "59s"),
        (60, "1m"),
        (3 * 60, "3m"),
        (3599, "59m"),
        (3600, "1h00m"),
        (7500, "2h05m"),
        (86399, "23h59m"),
        (86400, "1d"),
        (4 * 86400, "4d"),
    ] {
        assert_eq!(waited_text(now, Some(&ago(secs))), want, "{secs} 秒前");
    }
    assert_eq!(waited_text(now, Some(&ago(-5))), "0s", "登记在未来");
}

/// 队列里没有待发记录、旧版待发目录也空：不用起投递进程（会话开始与
/// 结束各触发一次，绝大多数时候队列都是空的）。
#[test]
fn idle_spool_has_nothing_to_do() {
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    assert!(spool.is_idle().unwrap(), "还没建目录就是空的");
    let t = tmp.path().join("a.jsonl");
    std::fs::write(&t, "x").unwrap();
    let p = spool.enqueue(&rec(&t, "2026-12-13T01:00:00Z")).unwrap();
    assert!(!spool.is_idle().unwrap(), "有待发记录");
    std::fs::remove_file(&p).unwrap();
    assert!(spool.is_idle().unwrap());
    std::fs::create_dir_all(spool.legacy_outbox()).unwrap();
    std::fs::write(spool.legacy_outbox().join("notes.txt"), "x").unwrap();
    assert!(spool.is_idle().unwrap(), "旧版待发目录里只有别的文件");
    std::fs::write(spool.legacy_outbox().join("session-end-1.json"), "{}").unwrap();
    assert!(!spool.is_idle().unwrap(), "有旧版待发文件");
}

/// doctor 的提示行：队列里有积压或失败记录才有。
#[test]
fn spool_note_reports_backlog_and_failures() {
    let tmp = tempfile::tempdir().unwrap();
    assert_eq!(spool_note(tmp.path()), None, "空队列不提示");
    let spool = Spool::new(spool_dir(tmp.path()));
    let t = tmp.path().join("a.jsonl");
    std::fs::write(&t, "x").unwrap();
    spool.enqueue(&rec(&t, "2026-12-13T01:00:00Z")).unwrap();
    let note = spool_note(tmp.path()).unwrap();
    assert!(
        note.contains("1 条待发") && note.contains("0 条投递失败"),
        "{note}"
    );
    // 有待发时另起一行：最旧一条等了多久（登记在 2026-12-13，等了按天计）
    let mut lines = note.lines();
    let head = lines.next().unwrap();
    let age = lines.next().unwrap_or_default();
    assert!(head.contains("1 条待发"), "{note}");
    // 登记在 2026-12-13：按天计
    let waited = age
        .split("已等了 ")
        .nth(1)
        .and_then(|rest| rest.split("——").next())
        .unwrap_or_default();
    assert!(
        waited.len() >= 2 && waited.ends_with('d'),
        "积压年龄按天计：{waited:?}（{age:?}）"
    );
    assert!(
        age.contains("lingtai session flush --drain"),
        "指路前台投递：{age:?}"
    );
    assert_eq!(lines.next(), None, "只两行：{note}");
    let (path, snap) = spool.pending().unwrap().remove(0);
    let claimed = spool.claim(&path).unwrap().unwrap();
    spool
        .quarantine(&claimed, &snap, "source_missing", "2026-12-13T01:05:00Z")
        .unwrap();
    let note = spool_note(tmp.path()).unwrap();
    assert!(
        note.contains("0 条待发") && note.contains("1 条投递失败"),
        "{note}"
    );
    assert_eq!(note.lines().count(), 1, "没有待发就不出积压年龄行：{note}");
}

#[test]
fn hook_input_becomes_a_record_or_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let t = tmp.path().join("abc.jsonl");
    std::fs::write(&t, "x").unwrap();
    let cwd = tmp.path().join("work/lingtai");
    let ok = record_from_hook_input(
        &format!(
            r#"{{"session_id":"abc","transcript_path":{},"cwd":{}}}"#,
            serde_json::json!(t),
            serde_json::json!(cwd)
        ),
        Path::new("/fallback"),
        "2026-12-13T01:00:00Z",
    )
    .unwrap();
    assert_eq!(ok.transcript_path, t);
    assert_eq!(ok.session_id, "abc");
    assert_eq!(ok.project, "lingtai", "project = basename(cwd)");
    assert_eq!(ok.enqueued_at, "2026-12-13T01:00:00Z");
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
    assert!(
        record_from_hook_input(
            &format!(r#"{{"transcript_path":{}}}"#, serde_json::json!(missing)),
            Path::new("/fallback"),
            "2026-12-13T01:00:00Z",
        )
        .is_none()
    );
    // stdin 不是 JSON、或没带 transcript_path：同样不登记，不报错
    for stdin in ["not json", r#"{"session_id":"abc"}"#] {
        assert!(
            record_from_hook_input(stdin, Path::new("/fallback"), "2026-12-13T01:00:00Z").is_none(),
            "{stdin}"
        );
    }
}

#[test]
fn failures_split_into_transient_and_permanent() {
    use reqwest::StatusCode;
    assert_eq!(
        classify_status(StatusCode::TOO_MANY_REQUESTS),
        Failure::Transient("429 Too Many Requests".into())
    );
    assert_eq!(
        classify_status(StatusCode::BAD_GATEWAY),
        Failure::Transient("502 Bad Gateway".into())
    );
    assert_eq!(
        classify_status(StatusCode::REQUEST_TIMEOUT),
        Failure::Transient("408 Request Timeout".into())
    );
    for s in [StatusCode::UNAUTHORIZED, StatusCode::FORBIDDEN] {
        assert_eq!(
            classify_status(s),
            Failure::Auth(format!("http {}", s.as_u16())),
            "{s}"
        );
    }
    for s in [
        StatusCode::NOT_FOUND,
        StatusCode::PAYLOAD_TOO_LARGE,
        StatusCode::UNPROCESSABLE_ENTITY,
    ] {
        assert_eq!(
            classify_status(s),
            Failure::Permanent(format!("http {}", s.as_u16())),
            "{s}"
        );
    }
}

#[test]
fn backoff_doubles_from_two_seconds_caps_at_sixty_then_gives_up() {
    let mut b = Backoff::default();
    let waits: Vec<_> = std::iter::from_fn(|| b.next_wait()).collect();
    let want: Vec<Duration> = [2, 4, 8, 16, 32, 60, 60, 60]
        .iter()
        .map(|s| Duration::from_secs(*s))
        .collect();
    assert_eq!(waits, want);
    b.reset();
    assert_eq!(b.next_wait(), Some(Duration::from_secs(2)));
}

/// 放弃放回后的冷却：60 秒起按被证实的放弃次数翻倍，封顶 30 分钟；很大
/// 的计次不溢出、仍封顶。
#[test]
fn giveup_cooldown_doubles_per_confirmed_giveup_and_caps_at_thirty_minutes() {
    let secs = |n: u64| Duration::from_secs(n);
    assert_eq!(giveup_cooldown(0), secs(60));
    assert_eq!(giveup_cooldown(1), secs(120));
    assert_eq!(giveup_cooldown(2), secs(240));
    assert_eq!(giveup_cooldown(4), secs(960));
    assert_eq!(giveup_cooldown(5), secs(1800), "60 × 32 封顶到 30 分钟");
    assert_eq!(giveup_cooldown(u32::MAX), secs(1800));
}

/// 到点与否：没放弃过的恒到点；放弃过的看 `retry_after`——没写过、解析
/// 不出、不晚于现在都算到点，晚于现在才算没到。
#[test]
fn a_record_is_due_unless_its_retry_time_is_still_ahead() {
    let now = "2026-12-13T02:00:00Z";
    let t = Path::new("/nope/x.jsonl");
    let mut r = rec(t, "2026-12-13T01:00:00Z");
    assert!(r.is_due(now), "没放弃过的恒到点");
    r.given_up = true;
    assert!(r.is_due(now), "放弃过但没写过下次可试时刻：到点");
    r.retry_after = Some("not a time".into());
    assert!(r.is_due(now), "解析不出不扣住记录");
    for at in ["2026-12-13T01:59:59Z", "2026-12-13T02:00:00Z"] {
        r.retry_after = Some(at.into());
        assert!(r.is_due(now), "{at} 不晚于现在：到点");
    }
    r.retry_after = Some("2026-12-13T02:00:01Z".into());
    assert!(!r.is_due(now), "晚于现在：冷却中");
    assert!(r.is_due("garbage"), "现在解析不出：按到点");
    // 排序：没推迟过的最前，之后按下次可试时刻从早到晚
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let given = |name: &str, at: &'static str, retry: Option<&'static str>| {
        let t = tmp.path().join(name);
        std::fs::write(&t, "x").unwrap();
        let mut r = rec(&t, at);
        r.given_up = true;
        r.retry_after = retry.map(str::to_string);
        spool.enqueue(&r).unwrap();
    };
    given(
        "late.jsonl",
        "2026-12-13T01:00:00Z",
        Some("2026-12-13T02:30:00Z"),
    );
    given("never.jsonl", "2026-12-13T01:05:00Z", None);
    given(
        "soon.jsonl",
        "2026-12-13T01:10:00Z",
        Some("2026-12-13T02:01:00Z"),
    );
    given("bad.jsonl", "2026-12-13T01:01:00Z", Some("garbage"));
    let order: Vec<String> = spool
        .pending()
        .unwrap()
        .into_iter()
        .map(|(p, _)| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    let name = |n: &str| record_name(&tmp.path().join(n));
    assert_eq!(
        order,
        [
            name("bad.jsonl"),
            name("never.jsonl"),
            name("soon.jsonl"),
            name("late.jsonl")
        ],
        "没推迟过（含解析不出的）最前，再按下次可试时刻、登记时刻"
    );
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
    assert_eq!(
        text, "line 4\n",
        "最后一次读到的是第 5 次尝试之前写入的内容"
    );
    assert_eq!(
        attempts,
        (1..=4).collect::<Vec<_>>(),
        "封顶 5 次读；最后一次读完就返回，不多等一拍"
    );
}

/// 假服务端（Box::leak 保活到进程结束——测试里按 `&'static` 传引用）。
async fn mock() -> (&'static wiremock::MockServer, reqwest::Url) {
    let srv = Box::leak(Box::new(wiremock::MockServer::start().await));
    (srv, reqwest::Url::parse(&srv.uri()).unwrap())
}

/// Claude Code 形态的会话文件：每条消息一行（间隔 ≥30 分钟即各成一窗）。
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

#[tokio::test]
async fn drain_delivers_redacted_segments_with_event_time() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, ResponseTemplate};
    let (srv, base) = mock().await;
    Mock::given(method("POST"))
        .and(path("/api/capture"))
        .respond_with(ResponseTemplate::new(200))
        .expect(2)
        .mount(srv)
        .await;
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let t = transcript(
        tmp.path(),
        "abc.jsonl",
        &[
            (
                "2026-12-13T01:00:00.000Z",
                "my key is sk-abcdefghijklmnopqrstuvwxyz0123456789",
            ),
            ("2026-12-13T03:00:00.000Z", "later window"),
        ],
    );
    spool.enqueue(&rec(&t, "2026-12-13T03:05:00Z")).unwrap();
    let rep = drain(&spool, &base, Some("tok"), None, &mut |_| {})
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (rep.delivered, rep.segments, rep.failed, rep.pending),
        (1, 2, 0, 0),
        "一份会话两段送达，记录移出待发"
    );
    let reqs = srv.received_requests().await.unwrap();
    let ids: Vec<_> = reqs
        .iter()
        .map(|r| {
            serde_json::from_slice::<serde_json::Value>(&r.body).unwrap()["payload"]["session_id"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect();
    assert_eq!(
        ids,
        vec!["abc-w001", "abc-w002"],
        "段 id 与 session ingest 同键"
    );
    let first = serde_json::from_slice::<serde_json::Value>(&reqs[0].body).unwrap();
    assert_eq!(
        first["payload"]["at"], "2026-12-13T01:00:00.000Z",
        "at 取窗首消息时间，不是投递时刻"
    );
    assert!(
        !first["payload"]["content"]
            .as_str()
            .unwrap()
            .contains("sk-abcdefghij"),
        "凭据已脱敏"
    );
    assert_eq!(
        first["payload"]["project"], "lingtai",
        "project 取首条消息的 cwd 目录名，不是登记时的工作目录"
    );
    assert_eq!(first["payload"]["agent"], "claude-code");
    assert!(
        first["payload"].get("compact").is_none(),
        "普通登记不带 compact 键（既有请求体零漂移）"
    );
    assert!(
        first["payload"].get("owner").is_none(),
        "owner 不发送（服务端身份面）"
    );
    assert_eq!(
        reqs[0]
            .headers
            .get("x-lingtai-token")
            .unwrap()
            .to_str()
            .unwrap(),
        "tok"
    );
    assert!(!spool.pending_dir().join(record_name(&t)).exists());
    srv.verify().await;
}

#[tokio::test]
async fn transient_failure_keeps_the_record_at_the_head_then_gives_up() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, ResponseTemplate};
    let (srv, base) = mock().await;
    Mock::given(method("POST"))
        .and(path("/api/capture"))
        .respond_with(ResponseTemplate::new(503))
        .mount(srv)
        .await;
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let t = transcript(
        tmp.path(),
        "abc.jsonl",
        &[("2026-12-13T01:00:00.000Z", "hi")],
    );
    spool.enqueue(&rec(&t, "2026-12-13T01:05:00Z")).unwrap();
    let mut waits = Vec::new();
    let rep = drain(&spool, &base, None, None, &mut |d| waits.push(d))
        .await
        .unwrap()
        .unwrap();
    let want: Vec<Duration> = [2, 4, 8, 16, 32, 60, 60, 60]
        .iter()
        .map(|s| Duration::from_secs(*s))
        .collect();
    assert_eq!(waits, want, "留在队首按退避重试，八轮后放弃");
    assert_eq!(
        (rep.delivered, rep.failed, rep.pending),
        (0, 0, 1),
        "不挪进 failed，留给下次触发"
    );
    let stored = stored(&spool, &t).unwrap();
    assert!(
        stored.given_up && stored.confirmed_giveups == 0,
        "标上「放弃过」；没有别的记录送达，不计次：{stored:?}"
    );
}

#[tokio::test]
async fn permanent_failure_moves_on_to_the_next_record() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, ResponseTemplate};
    let (srv, base) = mock().await;
    Mock::given(method("POST"))
        .and(path("/api/capture"))
        .respond_with(ResponseTemplate::new(404))
        .mount(srv)
        .await;
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let gone = tmp.path().join("gone.jsonl"); // 源文件已不存在
    let t = transcript(
        tmp.path(),
        "abc.jsonl",
        &[("2026-12-13T01:00:00.000Z", "hi")],
    );
    spool.enqueue(&rec(&gone, "2026-12-13T01:00:00Z")).unwrap();
    spool.enqueue(&rec(&t, "2026-12-13T01:05:00Z")).unwrap();
    let rep = drain(&spool, &base, None, None, &mut |_| panic!("永久失败不退避"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!((rep.delivered, rep.failed, rep.pending), (0, 2, 0));
    let failed = spool.failed_dir();
    let mut reasons: Vec<_> = std::fs::read_dir(&failed)
        .unwrap()
        .map(|e| {
            let b = std::fs::read(e.unwrap().path()).unwrap();
            serde_json::from_slice::<PendingRecord>(&b)
                .unwrap()
                .failed_reason
                .unwrap()
        })
        .collect();
    reasons.sort();
    assert_eq!(reasons, vec!["http 404", "source_missing"]);
}

/// 令牌过期或写错（401 / 403）：重试没有意义，但记录也不能判死——
/// 整回立即收手、一条不动、不退避，令牌修好后下次触发就送出去。
#[tokio::test]
async fn auth_failure_stops_the_round_and_keeps_everything_pending() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, ResponseTemplate};
    let (srv, base) = mock().await;
    Mock::given(method("POST"))
        .and(path("/api/capture"))
        .respond_with(ResponseTemplate::new(401))
        .expect(1)
        .mount(srv)
        .await;
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let t1 = transcript(tmp.path(), "a.jsonl", &[("2026-12-13T01:00:00.000Z", "hi")]);
    let t2 = transcript(tmp.path(), "b.jsonl", &[("2026-12-13T01:00:00.000Z", "hi")]);
    spool.enqueue(&rec(&t1, "2026-12-13T01:05:00Z")).unwrap();
    spool.enqueue(&rec(&t2, "2026-12-13T01:06:00Z")).unwrap();
    // 旧版待发目录里也有东西：转送先撞上 401 就收手，待发队列不必去试
    // （上面 expect(1)）
    write_legacy(
        &spool,
        "session-end-1700000000-1.json",
        "legacy1",
        "old hook row",
    );
    let rep = drain(&spool, &base, Some("stale"), None, &mut |_| {
        panic!("鉴权失败不退避")
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(
        (rep.delivered, rep.failed, rep.pending, rep.legacy),
        (0, 0, 2, 0),
        "一条不动：不挪进 failed，也不接着试下一条"
    );
    assert_eq!(
        spool.counts().unwrap(),
        (2, 0, Some("2026-12-13T01:05:00Z".to_string()))
    );
    assert!(
        spool
            .legacy_outbox()
            .join("session-end-1700000000-1.json")
            .exists(),
        "旧版待发文件也不动"
    );
    srv.verify().await;
}

/// 旧版待发目录先于待发队列转送：同一个会话的旧快照（旧版 hook 留下的整
/// 文件载荷）先落库、新内容后落库——与旧脚本「先 outbox 后当前文件」的
/// 次序一致，旧快照不会反过来盖掉新内容。
#[tokio::test]
async fn legacy_snapshots_land_before_fresh_pending_records() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, ResponseTemplate};
    let (srv, base) = mock().await;
    Mock::given(method("POST"))
        .and(path("/api/capture"))
        .respond_with(ResponseTemplate::new(200))
        .mount(srv)
        .await;
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let t = transcript(
        tmp.path(),
        "s.jsonl",
        &[("2026-12-13T01:00:30.000Z", "new line")],
    );
    spool.enqueue(&rec(&t, "2026-12-13T01:05:00Z")).unwrap();
    write_legacy(
        &spool,
        "session-end-1700000000-1.json",
        "s",
        "old snapshot line",
    );
    let rep = drain(&spool, &base, None, None, &mut |_| {
        panic!("都是 200，不退避")
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(
        (rep.delivered, rep.failed, rep.legacy, rep.pending),
        (1, 0, 1, 0)
    );
    let reqs = srv.received_requests().await.unwrap();
    assert_eq!(reqs.len(), 2);
    for req in &reqs {
        let body = serde_json::from_slice::<serde_json::Value>(&req.body).unwrap();
        assert!(
            body["payload"].get("compact").is_none(),
            "旧快照与新登记都是普通记录，不带 compact 键"
        );
    }
    let text = |i: usize| String::from_utf8_lossy(&reqs[i].body).into_owned();
    assert!(
        text(0).contains("old snapshot line") && text(1).contains("new line"),
        "旧快照在前、新内容在后"
    );
    let id = |i: usize| {
        serde_json::from_slice::<serde_json::Value>(&reqs[i].body).unwrap()["payload"]["session_id"]
            .clone()
    };
    assert_eq!(
        (id(0), id(1)),
        (serde_json::json!("s-w001"), serde_json::json!("s-w001")),
        "两边是同一个会话"
    );
}

/// 旧版待发文件每个这一回只试一次、不退避——旧脚本就是对 outbox 逐个
/// curl 一遍；瞬时失败的文件留在原处等下次触发，也不挡后面的文件。
#[tokio::test]
async fn legacy_relay_tries_every_file_once_and_never_backs_off() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, ResponseTemplate};
    let (srv, base) = mock().await;
    Mock::given(method("POST"))
        .and(path("/api/capture"))
        .respond_with(ResponseTemplate::new(503))
        .mount(srv)
        .await;
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let t = transcript(
        tmp.path(),
        "abc.jsonl",
        &[("2026-12-13T01:00:00.000Z", "hi")],
    );
    spool.enqueue(&rec(&t, "2026-12-13T01:05:00Z")).unwrap();
    let names = [
        "session-end-1700000000-1.json",
        "session-end-1700000000-2.json",
        "session-end-1700000000-3.json",
    ];
    for (i, name) in names.iter().enumerate() {
        write_legacy(&spool, name, &format!("legacy{}", i + 1), "old hook row");
    }
    let mut waits = Vec::new();
    let rep = drain(&spool, &base, None, None, &mut |d| waits.push(d))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(waits.len(), 8, "只有待发记录那一条退避；旧版文件不退避");
    assert_eq!(
        (rep.delivered, rep.failed, rep.legacy),
        (0, 0, 0),
        "瞬时失败：不挪进 failed"
    );
    let reqs = srv.received_requests().await.unwrap();
    for (i, id) in ["legacy1", "legacy2", "legacy3"].iter().enumerate() {
        let n = reqs
            .iter()
            .filter(|r| {
                serde_json::from_slice::<serde_json::Value>(&r.body).unwrap()["payload"]["session_id"]
                    == format!("{id}-w001")
            })
            .count();
        assert_eq!(n, 1, "{id} 只试一次");
        assert!(
            spool.legacy_outbox().join(names[i]).exists(),
            "文件留着等下次触发"
        );
    }
    assert_eq!(reqs.len(), 12, "旧版 3 个各一次 + 待发记录 1 + 8 次重试");
}

/// 转送旧版待发目录期间新登记的记录，由同一回投递接着送——待发队列是
/// 在转送之后才读的，不用等下次触发。
#[tokio::test]
async fn a_record_enqueued_during_the_legacy_relay_is_delivered_by_the_same_drain() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, ResponseTemplate};
    let (srv, base) = mock().await;
    Mock::given(method("POST"))
        .and(path("/api/capture"))
        .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(2)))
        .mount(srv)
        .await;
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    write_legacy(
        &spool,
        "session-end-1700000000-1.json",
        "legacy1",
        "old hook row",
    );
    let t = transcript(
        tmp.path(),
        "late.jsonl",
        &[("2026-12-13T01:00:00.000Z", "hi")],
    );
    let (spool2, t2) = (spool.clone(), t.clone());
    let during = async move {
        wait_until_requested(srv).await;
        spool2.enqueue(&rec(&t2, "2026-12-13T01:09:00Z")).unwrap();
    };
    let mut pause = |_d: Duration| {};
    let (rep, ()) = tokio::join!(drain(&spool, &base, None, None, &mut pause), during);
    let rep = rep.unwrap().unwrap();
    assert_eq!(
        (rep.delivered, rep.failed, rep.legacy, rep.pending),
        (1, 0, 1, 0),
        "转送期间登记的记录由同一回投递送出去"
    );
}

/// 请求已发出、响应前连接被对端关掉（serve 正在重启）：不是连接失败，
/// 但重一次就好——按瞬时，记录留队、走退避。
#[tokio::test]
async fn connection_closed_before_the_response_is_transient() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = reqwest::Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
    listener.set_nonblocking(true).unwrap();
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop2 = stop.clone();
    // 收一个连接立刻关掉，一个字节都不回
    let closer = std::thread::spawn(move || {
        while !stop2.load(std::sync::atomic::Ordering::Relaxed) {
            match listener.accept() {
                Ok((stream, _)) => drop(stream),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(e) => panic!("accept: {e}"),
            }
        }
    });
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let t = transcript(
        tmp.path(),
        "abc.jsonl",
        &[("2026-12-13T01:00:00.000Z", "hi")],
    );
    spool.enqueue(&rec(&t, "2026-12-13T01:05:00Z")).unwrap();
    let mut waits = Vec::new();
    let rep = drain(&spool, &base, None, None, &mut |d| waits.push(d))
        .await
        .unwrap()
        .unwrap();
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    closer.join().unwrap();
    assert_eq!(waits.len(), 8, "按瞬时退避重试");
    assert_eq!(
        (rep.delivered, rep.failed, rep.pending),
        (0, 0, 1),
        "不挪进 failed"
    );
}

/// 退避的轮数是每条记录自己的：前一条试了几轮才判永久，后一条的退避
/// 仍从 2 秒起。
#[tokio::test]
async fn backoff_rounds_do_not_leak_between_records() {
    use wiremock::matchers::{body_partial_json, method, path};
    use wiremock::{Mock, ResponseTemplate};
    let (srv, base) = mock().await;
    let hit = |id: &'static str| {
        Mock::given(method("POST"))
            .and(path("/api/capture"))
            .and(body_partial_json(serde_json::json!({
                "payload": {"session_id": id}
            })))
    };
    hit("sick-w001")
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(2)
        .mount(srv)
        .await;
    hit("sick-w001")
        .respond_with(ResponseTemplate::new(404))
        .mount(srv)
        .await;
    hit("well-w001")
        .respond_with(ResponseTemplate::new(503))
        .mount(srv)
        .await;
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let sick = transcript(
        tmp.path(),
        "sick.jsonl",
        &[("2026-12-13T01:00:00.000Z", "hi")],
    );
    let well = transcript(
        tmp.path(),
        "well.jsonl",
        &[("2026-12-13T01:00:00.000Z", "hi")],
    );
    spool.enqueue(&rec(&sick, "2026-12-13T01:05:00Z")).unwrap();
    spool.enqueue(&rec(&well, "2026-12-13T01:06:00Z")).unwrap();
    let mut waits = Vec::new();
    let rep = drain(&spool, &base, None, None, &mut |d| waits.push(d))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (rep.delivered, rep.failed, rep.pending),
        (0, 1, 1),
        "sick 判永久挪走，well 留队"
    );
    let want: Vec<Duration> = [2, 4, 2, 4, 8, 16, 32, 60, 60, 60]
        .iter()
        .map(|s| Duration::from_secs(*s))
        .collect();
    assert_eq!(waits, want, "sick 退避两轮后判永久；well 从 2 秒重新起");
}

/// 队首毒丸：一条一直瞬时失败的记录（比如服务端对这份内容恒 500）退避
/// 八轮放弃后，后面的记录这一轮就跟着送——不是整轮收手、每次触发都卡
/// 在它身上。
#[tokio::test]
async fn transient_give_up_does_not_block_the_rest_of_the_queue() {
    use wiremock::matchers::{body_partial_json, method, path};
    use wiremock::{Mock, ResponseTemplate};
    let (srv, base) = mock().await;
    let hit = |id: &'static str| {
        Mock::given(method("POST"))
            .and(path("/api/capture"))
            .and(body_partial_json(serde_json::json!({
                "payload": {"session_id": id}
            })))
    };
    hit("sick-w001")
        .respond_with(ResponseTemplate::new(503))
        .mount(srv)
        .await;
    hit("well-w001")
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(srv)
        .await;
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let sick = transcript(
        tmp.path(),
        "sick.jsonl",
        &[("2026-12-13T01:00:00.000Z", "hi")],
    );
    let well = transcript(
        tmp.path(),
        "well.jsonl",
        &[("2026-12-13T01:00:00.000Z", "hi")],
    );
    spool.enqueue(&rec(&sick, "2026-12-13T01:05:00Z")).unwrap();
    spool.enqueue(&rec(&well, "2026-12-13T01:06:00Z")).unwrap();
    let mut waits = Vec::new();
    let rep = drain(&spool, &base, None, None, &mut |d| waits.push(d))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (rep.delivered, rep.failed, rep.pending),
        (1, 0, 1),
        "毒丸留队，后面的照送"
    );
    assert_eq!(waits.len(), 8, "退避只给毒丸；后面那条不重试");
    assert!(!spool.pending_dir().join(record_name(&well)).exists());
    srv.verify().await;
}

/// 毒丸之后的那条也瞬时失败：说明服务端整体不可用，本轮就此收手——
/// 再后面的记录各留队等下次触发，不逐条空等。
#[tokio::test]
async fn a_second_transient_failure_in_the_same_round_stops_it() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, ResponseTemplate};
    let (srv, base) = mock().await;
    Mock::given(method("POST"))
        .and(path("/api/capture"))
        .respond_with(ResponseTemplate::new(503))
        .mount(srv)
        .await;
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    for (i, name) in ["a", "b", "c"].iter().enumerate() {
        let t = transcript(
            tmp.path(),
            &format!("{name}.jsonl"),
            &[("2026-12-13T01:00:00.000Z", "hi")],
        );
        spool
            .enqueue(&rec(&t, &format!("2026-12-13T01:0{}:00Z", 5 + i)))
            .unwrap();
    }
    let mut waits = Vec::new();
    let rep = drain(&spool, &base, None, None, &mut |d| waits.push(d))
        .await
        .unwrap()
        .unwrap();
    assert_eq!((rep.delivered, rep.failed, rep.pending), (0, 0, 3));
    assert_eq!(waits.len(), 8, "只有队首那条退避，第二条试一次就收手");
    let reqs = srv.received_requests().await.unwrap();
    assert_eq!(reqs.len(), 10, "队首 1 + 8 次重试，第二条 1 次，第三条没试");
}

/// 跨触发计次：瞬时失败的记录放弃后标上「放弃过」，之后每次触发只试
/// 一次——不再每回都退避八轮。放弃的同一回投递里有别的记录送达（服务端
/// 是好的、就它送不出去）才记一次；记满五次挪进 failed/。放弃放回后有
/// 冷却（60 秒起逐次翻倍、封顶 30 分钟），每回把时钟推过冷却它才再到点。
#[tokio::test]
async fn a_record_that_keeps_failing_while_others_succeed_is_quarantined_after_five() {
    use wiremock::matchers::{body_partial_json, method, path};
    use wiremock::{Mock, ResponseTemplate};
    let (srv, base) = mock().await;
    let hit = |id: &'static str| {
        Mock::given(method("POST"))
            .and(path("/api/capture"))
            .and(body_partial_json(serde_json::json!({
                "payload": {"session_id": id}
            })))
    };
    hit("poison-w001")
        .respond_with(ResponseTemplate::new(503))
        .mount(srv)
        .await;
    hit("fresh-w001")
        .respond_with(ResponseTemplate::new(200))
        .mount(srv)
        .await;
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let msg: &[(&str, &str)] = &[("2026-12-13T01:00:00.000Z", "hi")];
    let poison = transcript(tmp.path(), "poison.jsonl", msg);
    spool
        .enqueue(&rec(&poison, "2026-12-13T01:05:00Z"))
        .unwrap();
    // 每回推 31 分钟：冷却最长 30 分钟，推过它毒丸才再到点
    const TIMES: [&str; 5] = [
        "2026-12-13T03:00:00Z",
        "2026-12-13T03:31:00Z",
        "2026-12-13T04:02:00Z",
        "2026-12-13T04:33:00Z",
        "2026-12-13T05:04:00Z",
    ];
    let (now, clock) = fixed_clock(TIMES[0]);
    for round in 1..=5u32 {
        now.set(TIMES[(round - 1) as usize]);
        // 同一个路径每回重新登记：上一回的记录送达后已删；文件名里的会话 id
        // 保持 fresh-w001，好让桩认出来
        let fresh = transcript(tmp.path(), "fresh.jsonl", msg);
        spool
            .enqueue(&rec(&fresh, &format!("2026-12-13T02:0{round}:00Z")))
            .unwrap();
        let mut waits = Vec::new();
        let rep = drain_with(&spool, &base, None, None, VISION_BUDGET, &clock, &mut |d| {
            waits.push(d)
        })
        .await
        .unwrap()
        .unwrap();
        assert_eq!(
            waits.len(),
            if round == 1 { 8 } else { 0 },
            "退避只烧第一回（第 {round} 回）"
        );
        assert_eq!(
            rep.delivered, 1,
            "每回都有一条正常记录先送达（第 {round} 回）"
        );
        if round < 5 {
            assert_eq!((rep.failed, rep.pending), (0, 1), "第 {round} 回");
            assert_eq!(
                stored(&spool, &poison).unwrap().confirmed_giveups,
                round,
                "第 {round} 回之后"
            );
        }
    }
    assert_eq!(
        spool.counts().unwrap(),
        (0, 1, None),
        "第五次被证实的放弃：挪进 failed/"
    );
    let failed = stored(&spool, &poison).unwrap();
    let reason = failed.failed_reason.as_deref().unwrap();
    assert!(
        reason.starts_with("transient_exhausted: ") && reason.contains("503"),
        "死信原因带上最后一次失败的原因（后台进程的日志不进任何地方，事后只能看它）：{reason}"
    );
    let reqs = srv.received_requests().await.unwrap();
    let poison_reqs = reqs
        .iter()
        .filter(|r| String::from_utf8_lossy(&r.body).contains("poison-w001"))
        .count();
    assert_eq!(poison_reqs, 9 + 4, "第一回 1 + 8 次重试，之后每回 1 次");
}

/// 服务端没起来的那几回不能把记录记成死信：整回投递没有一条送达时，
/// 放弃的记录只标上「放弃过」、原样留队；服务端回来就照送。
#[tokio::test]
async fn an_outage_leaves_every_record_pending_until_the_server_is_back() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, Request, ResponseTemplate};
    let (srv, base) = mock().await;
    let up = std::sync::Arc::new(AtomicBool::new(false));
    let flag = up.clone();
    Mock::given(method("POST"))
        .and(path("/api/capture"))
        .respond_with(move |_: &Request| {
            ResponseTemplate::new(if flag.load(Ordering::SeqCst) {
                200
            } else {
                503
            })
        })
        .mount(srv)
        .await;
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let msg: &[(&str, &str)] = &[("2026-12-13T01:00:00.000Z", "hi")];
    for (i, name) in ["a", "b", "c"].iter().enumerate() {
        let t = transcript(tmp.path(), &format!("{name}.jsonl"), msg);
        spool
            .enqueue(&rec(&t, &format!("2026-12-13T01:0{}:00Z", 5 + i)))
            .unwrap();
    }
    // 同一时钟下十回：放弃放回后有冷却，第二回起三条都在冷却里、一条都不试
    let (now, clock) = fixed_clock("2026-12-13T01:10:00Z");
    let mut waits_total = 0;
    for _ in 0..10 {
        let mut waits = Vec::new();
        let rep = drain_with(&spool, &base, None, None, VISION_BUDGET, &clock, &mut |d| {
            waits.push(d)
        })
        .await
        .unwrap()
        .unwrap();
        waits_total += waits.len();
        assert_eq!((rep.delivered, rep.failed), (0, 0));
    }
    assert_eq!(
        spool.counts().unwrap(),
        (3, 0, Some("2026-12-13T01:05:00Z".into())),
        "十回触发之后都还在待发里，没有一条进 failed/"
    );
    assert_eq!(waits_total, 16, "每条记录的退避只烧一回");
    up.store(true, Ordering::SeqCst);
    // 时钟推过冷却（60 秒），服务端回来就三条都送
    now.set("2026-12-13T01:11:00Z");
    let mut waits = Vec::new();
    let rep = drain_with(&spool, &base, None, None, VISION_BUDGET, &clock, &mut |d| {
        waits.push(d)
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!((rep.delivered, rep.failed, rep.pending), (3, 0, 0));
    assert!(waits.is_empty(), "服务端回来了不用退避");
}

/// 放弃过的记录排在没试过的后面：毒丸不能一直占着队首。
#[test]
fn a_record_that_gave_up_waits_behind_records_never_tried() {
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let poison = tmp.path().join("poison.jsonl");
    std::fs::write(&poison, "x").unwrap();
    let fresh = tmp.path().join("fresh.jsonl");
    std::fs::write(&fresh, "x").unwrap();
    spool
        .enqueue(&rec(&poison, "2026-12-13T01:05:00Z"))
        .unwrap();
    spool.enqueue(&rec(&fresh, "2026-12-13T01:06:00Z")).unwrap();
    let (path, mut snap) = spool.pending().unwrap().remove(0);
    let claimed = spool.claim(&path).unwrap().unwrap();
    snap.given_up = true;
    spool.unclaim(&claimed, &snap).unwrap();
    let order: Vec<String> = spool
        .pending()
        .unwrap()
        .into_iter()
        .map(|(p, _)| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        order,
        [record_name(&fresh), record_name(&poison)],
        "没试过的在前"
    );
}

/// 两条毒丸占着队首：第一回后面的记录没轮到（第二条也瞬时失败就收手）；
/// 第二回没试过的记录排在它们前面先送——不被毒丸一直挡着。两条毒丸这一回
/// 都在冷却中（放弃放回时写下下次可试时刻），一次都不被打、不计次。
#[tokio::test]
async fn two_poison_records_do_not_starve_the_records_behind_them() {
    use wiremock::matchers::{body_partial_json, method, path};
    use wiremock::{Mock, ResponseTemplate};
    let (srv, base) = mock().await;
    let hit = |id: &'static str, code: u16| {
        Mock::given(method("POST"))
            .and(path("/api/capture"))
            .and(body_partial_json(serde_json::json!({
                "payload": {"session_id": id}
            })))
            .respond_with(ResponseTemplate::new(code))
            .mount(srv)
    };
    hit("p1-w001", 503).await;
    hit("p2-w001", 503).await;
    hit("h-w001", 200).await;
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let msg: &[(&str, &str)] = &[("2026-12-13T01:00:00.000Z", "hi")];
    let mut files = Vec::new();
    for (i, name) in ["p1", "p2", "h"].iter().enumerate() {
        let t = transcript(tmp.path(), &format!("{name}.jsonl"), msg);
        spool
            .enqueue(&rec(&t, &format!("2026-12-13T01:0{}:00Z", 5 + i)))
            .unwrap();
        files.push(t);
    }
    let mut waits = Vec::new();
    let rep = drain(&spool, &base, None, None, &mut |d| waits.push(d))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (rep.delivered, rep.failed, rep.pending),
        (0, 0, 3),
        "第一回"
    );
    assert_eq!(waits.len(), 8, "只有 p1 退避；p2 试一次就收手");
    let mut waits = Vec::new();
    let rep = drain(&spool, &base, None, None, &mut |d| waits.push(d))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (rep.delivered, rep.failed, rep.pending),
        (1, 0, 2),
        "第二回：没试过的 h 先送达"
    );
    assert!(waits.is_empty(), "放弃过的记录每回只试一次");
    // 两条毒丸都在冷却中（整回没送达：放弃放回时写下 60 秒冷却），这一回
    // 一次都没被打——p1 没有新的失败，计次仍是 0；两条都标着放弃过
    for t in &files[..2] {
        let s = stored(&spool, t).unwrap();
        assert!(
            s.given_up && s.confirmed_giveups == 0 && s.retry_after.is_some(),
            "{s:?}"
        );
    }
    let reqs = srv.received_requests().await.unwrap();
    let hits = |id: &str| {
        reqs.iter()
            .filter(|r| String::from_utf8_lossy(&r.body).contains(id))
            .count()
    };
    assert_eq!(
        (hits("p1-w001"), hits("p2-w001"), hits("h-w001")),
        (9, 1, 1),
        "第一回 p1 退避 1 + 8 次、p2 截断 1 次；第二回只送 h"
    );
}

/// 三条都是放弃过的记录：p1、p2 持续瞬时失败（毒丸）登记在前，h 登记最晚。
/// 毒丸放弃放回时写下「下次可试时刻」，冷却中投递不认领它们——h 排到最前
/// （从没推迟过）并送达，不再被两个毒丸回回截断在前；冷却过了毒丸才再各试
/// 一次，没有送达就不计次。
#[tokio::test]
async fn a_record_that_gave_up_is_not_starved_by_two_poison_records_ahead_of_it() {
    use wiremock::matchers::{body_partial_json, method, path};
    use wiremock::{Mock, ResponseTemplate};
    let (srv, base) = mock().await;
    let hit = |id: &'static str, code: u16| {
        Mock::given(method("POST"))
            .and(path("/api/capture"))
            .and(body_partial_json(serde_json::json!({
                "payload": {"session_id": id}
            })))
            .respond_with(ResponseTemplate::new(code))
            .mount(srv)
    };
    hit("p1-w001", 503).await;
    hit("p2-w001", 503).await;
    hit("h-w001", 200).await;
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let msg: &[(&str, &str)] = &[("2026-12-13T01:00:00.000Z", "hi")];
    let mut files = Vec::new();
    for (i, name) in ["p1", "p2", "h"].iter().enumerate() {
        let t = transcript(tmp.path(), &format!("{name}.jsonl"), msg);
        spool
            .enqueue(&rec(&t, &format!("2026-12-13T01:0{}:00Z", 5 + i)))
            .unwrap();
        // 放弃过：认领 → 标 given_up → 放回
        let (path, mut snap) = spool.pending().unwrap().remove(0);
        let claimed = spool.claim(&path).unwrap().unwrap();
        snap.given_up = true;
        spool.unclaim(&claimed, &snap).unwrap();
        files.push(t);
    }
    let (now, clock) = fixed_clock("2026-12-13T02:00:00Z");
    async fn hits(
        srv: &'static wiremock::MockServer,
        ids: [&'static str; 3],
    ) -> (usize, usize, usize) {
        let reqs = srv.received_requests().await.unwrap();
        let n = |id: &str| {
            reqs.iter()
                .filter(|r| String::from_utf8_lossy(&r.body).contains(id))
                .count()
        };
        (n(ids[0]), n(ids[1]), n(ids[2]))
    }
    // 第一回：p1 试一次放弃，p2 紧接着失败被截断——都放回并写下冷却
    let mut pause = |_d: Duration| {};
    let rep = drain_with(&spool, &base, None, None, VISION_BUDGET, &clock, &mut pause)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (rep.delivered, rep.failed, rep.pending),
        (0, 0, 3),
        "第一回"
    );
    assert_eq!(hits(srv, ["p1-w001", "p2-w001", "h-w001"]).await, (1, 1, 0));
    // 第二回（时钟不推）：h 排到最前并送达；p1 / p2 冷却中，一次都没被打
    let mut pause = |_d: Duration| {};
    let rep = drain_with(&spool, &base, None, None, VISION_BUDGET, &clock, &mut pause)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (rep.delivered, rep.failed, rep.pending),
        (1, 0, 2),
        "第二回：h 排到最前并送达，毒丸冷却中"
    );
    for t in &files[..2] {
        let s = stored(&spool, t).unwrap();
        assert!(
            s.given_up
                && s.confirmed_giveups == 0
                && s.retry_after.as_deref() == Some("2026-12-13T02:01:00Z"),
            "毒丸放弃放回时写下下次可试时刻（现在 + 60 秒）：{s:?}"
        );
    }
    assert!(
        !spool.claim_dir().join(record_name(&files[2])).exists(),
        "h 送达后认领件已删"
    );
    assert_eq!(
        hits(srv, ["p1-w001", "p2-w001", "h-w001"]).await,
        (1, 1, 1),
        "第二回 p1 / p2 一次都没被打"
    );
    // 第三回：时钟推过冷却——p1 被试一次、p2 截断；这回没有送达，p1 不计次
    now.set("2026-12-13T02:05:00Z");
    let mut pause = |_d: Duration| {};
    let rep = drain_with(&spool, &base, None, None, VISION_BUDGET, &clock, &mut pause)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (rep.delivered, rep.failed, rep.pending),
        (0, 0, 2),
        "第三回"
    );
    assert_eq!(
        hits(srv, ["p1-w001", "p2-w001", "h-w001"]).await,
        (2, 2, 1),
        "第三回 p1 试一次、p2 截断"
    );
    let p1 = stored(&spool, &files[0]).unwrap();
    assert!(
        p1.confirmed_giveups == 0 && p1.retry_after.as_deref() == Some("2026-12-13T02:06:00Z"),
        "没有送达就不计次，冷却从这一回起重新算：{p1:?}"
    );
}

/// 退避期间同一个会话文件又被登记：新登记是一条新的待发记录——旧记录
/// 放回时不能盖掉它，新登记也不继承旧记录的「放弃过」。
#[tokio::test]
async fn a_record_registered_again_during_the_backoff_keeps_the_fresh_registration() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, ResponseTemplate};
    let (srv, base) = mock().await;
    Mock::given(method("POST"))
        .and(path("/api/capture"))
        .respond_with(ResponseTemplate::new(503))
        .mount(srv)
        .await;
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let t = transcript(
        tmp.path(),
        "twice.jsonl",
        &[("2026-12-13T01:00:00.000Z", "first")],
    );
    spool.enqueue(&rec(&t, "2026-12-13T01:05:00Z")).unwrap();
    let (spool2, t2) = (spool.clone(), t.clone());
    let mut waits = Vec::new();
    let mut pause = |d: Duration| {
        waits.push(d);
        if waits.len() == 1 {
            let mut s = std::fs::read_to_string(&t2).unwrap();
            s.push_str(
                r#"{"type":"user","cwd":"/w/lingtai","timestamp":"2026-12-13T01:00:20.000Z","message":{"content":"tail line"}}
"#,
            );
            std::fs::write(&t2, s).unwrap();
            spool2.enqueue(&rec(&t2, "2026-12-13T01:09:00Z")).unwrap();
        }
    };
    let rep = drain(&spool, &base, None, None, &mut pause)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(waits.len(), 8);
    assert_eq!((rep.delivered, rep.failed, rep.pending), (0, 0, 1));
    let s = stored(&spool, &t).unwrap();
    assert_eq!(s.enqueued_at, "2026-12-13T01:09:00Z", "留的是新登记");
    assert!(
        !s.given_up && s.confirmed_giveups == 0,
        "新登记不欠旧记录的账：{s:?}"
    );
    let claims = std::fs::read_dir(spool.claim_dir())
        .map(|it| it.count())
        .unwrap_or(0);
    assert_eq!(claims, 0, "认领件不留在手里");
}

/// 计次字段是后加的：升级前写下的记录没有这两个键，照样读得出来（当作
/// 没放弃过）。
#[test]
fn records_written_before_the_counter_fields_still_load() {
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let t = tmp.path().join("a.jsonl");
    std::fs::write(&t, "x").unwrap();
    let body = serde_json::json!({
        "transcript_path": t,
        "session_id": "a-w001",
        "project": "p",
        "enqueued_at": "2026-12-13T01:05:00Z"
    });
    std::fs::create_dir_all(spool.pending_dir()).unwrap();
    std::fs::write(
        spool.pending_dir().join(record_name(&t)),
        serde_json::to_vec_pretty(&body).unwrap(),
    )
    .unwrap();
    let all = spool.pending().unwrap();
    assert_eq!(all.len(), 1);
    assert!(!all[0].1.given_up && all[0].1.confirmed_giveups == 0);
    // 新写的记录不带这两个键
    let fresh = tmp.path().join("b.jsonl");
    std::fs::write(&fresh, "x").unwrap();
    let p = spool.enqueue(&rec(&fresh, "2026-12-13T01:06:00Z")).unwrap();
    let text = std::fs::read_to_string(p).unwrap();
    assert!(
        !text.contains("given_up") && !text.contains("confirmed_giveups"),
        "{text}"
    );
}

/// 崩溃留下的认领件读不出成记录：放回待发之后按读不出的记录处置——
/// 占位挪进 failed/，不堵队首。
#[tokio::test]
async fn an_unreadable_claim_left_behind_is_quarantined_on_the_next_drain() {
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    std::fs::create_dir_all(spool.claim_dir()).unwrap();
    std::fs::write(spool.claim_dir().join("dead.json"), b"{not a record").unwrap();
    let base = reqwest::Url::parse("http://127.0.0.1:1").unwrap();
    let rep = drain(&spool, &base, None, None, &mut |_| {})
        .await
        .unwrap()
        .unwrap();
    assert_eq!((rep.delivered, rep.pending), (0, 0));
    assert_eq!(spool.counts().unwrap(), (0, 1, None));
    assert!(!spool.claim_dir().join("dead.json").exists());
    let text = std::fs::read_to_string(spool.failed_dir().join("dead.json")).unwrap();
    assert!(text.contains("unreadable_record"), "{text}");
}

/// 列举待发时挪进 failed/ 的（读不出的记录）也算进 `--drain` 摘要的失败数
/// ——摘要说「失败 0」而 failed/ 里躺着东西，是漏报。
#[tokio::test]
async fn records_quarantined_while_listing_count_as_failed() {
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let t = transcript(
        tmp.path(),
        "abc.jsonl",
        &[("2026-12-13T01:00:00.000Z", "hi")],
    );
    spool.enqueue(&rec(&t, "2026-12-13T01:05:00Z")).unwrap();
    std::fs::write(spool.pending_dir().join("broken.json"), b"{not json").unwrap();
    let base = reqwest::Url::parse("http://127.0.0.1:1").unwrap();
    let rep = drain(&spool, &base, None, None, &mut |_| {})
        .await
        .unwrap()
        .unwrap();
    assert_eq!((rep.delivered, rep.failed, rep.pending), (0, 1, 1));
    assert_eq!(
        spool.counts().unwrap(),
        (1, 1, Some("2026-12-13T01:05:00Z".into()))
    );
}

/// 队列目录读不出来（权限坏了之类）不能当成空队列：登记时照样起投递
/// 进程，doctor 把读不出来的原因报出来——不是静默。
#[cfg(unix)]
#[test]
fn an_unreadable_queue_is_not_mistaken_for_an_idle_one() {
    use std::os::unix::fs::PermissionsExt;
    struct Restore(std::path::PathBuf);
    impl Drop for Restore {
        fn drop(&mut self) {
            let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o700));
        }
    }
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let spool = Spool::new(spool_dir(home));
    std::fs::create_dir_all(spool.pending_dir()).unwrap();
    std::fs::set_permissions(spool.pending_dir(), std::fs::Permissions::from_mode(0o000)).unwrap();
    let _restore = Restore(spool.pending_dir());
    // root 无视权限位：读得出来就测不了
    if std::fs::read_dir(spool.pending_dir()).is_ok() {
        return;
    }
    assert!(spool.is_idle().is_err());
    assert!(!looks_idle(&spool), "读不出队列算不空闲");
    assert!(spool.counts().is_err());
    let note = spool_note(home).unwrap();
    assert!(note.contains("读不出来"), "{note}");
}

/// 载荷里没有能解析的行（比如从 failed/ 挪回 outbox/ 的——原文已经换成
/// 占位）：没有东西送出去，不能算「转送成功」把文件删掉；按永久失败挪进
/// failed/。
#[tokio::test]
async fn a_legacy_file_with_nothing_to_send_is_not_counted_as_relayed() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, ResponseTemplate};
    let (srv, base) = mock().await;
    Mock::given(method("POST"))
        .and(path("/api/capture"))
        .respond_with(ResponseTemplate::new(200))
        .mount(srv)
        .await;
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let name = "session-end-1700000000-1.json";
    let payload = serde_json::json!({"kind":"transcript","payload":{"machine":"m","project":"oldproj",
        "session_id":"legacy1","agent":"claude-code","content":"<omitted>"}});
    std::fs::create_dir_all(spool.legacy_outbox()).unwrap();
    std::fs::write(spool.legacy_outbox().join(name), payload.to_string()).unwrap();
    let rep = drain(&spool, &base, None, None, &mut |_| {
        panic!("不发请求就不退避")
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(
        (rep.legacy, rep.failed),
        (0, 1),
        "没有可送的内容不算转送成功"
    );
    assert!(srv.received_requests().await.unwrap().is_empty());
    assert!(!spool.legacy_outbox().join(name).exists());
    let moved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(spool.failed_dir().join(name)).unwrap()).unwrap();
    assert_eq!(moved["failed_reason"], "no_segments");
}

/// 权限收紧是尽力而为：chmod 失败（不支持权限位的文件系统）不让登记
/// 失败——记录只是路径指针，少收紧一次也比会话静默丢掉强。
#[cfg(unix)]
#[test]
fn restricting_permissions_is_best_effort() {
    let tmp = tempfile::tempdir().unwrap();
    // 不存在的路径上 chmod 必然失败
    restrict(&tmp.path().join("nope"), 0o700);
    assert!(private_dir(&tmp.path().join("spool/pending")).is_ok());
}

/// 1×1 的两张测试图（红 / 蓝），指纹不同、缓存键不同。
const PNG_RED: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC";
const PNG_BLUE: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGNgYPgPAAEDAQAIicLsAAAAAElFTkSuQmCC";

/// 一条用户消息带 N 张图（base64 PNG）的会话文件。
fn image_session(dir: &Path, name: &str, images: &[&str]) -> PathBuf {
    let mut parts = vec![r#"{"type":"text","text":"看这张图"}"#.to_string()];
    for data in images {
        parts.push(format!(
            r#"{{"type":"image","source":{{"type":"base64","media_type":"image/png","data":"{data}"}}}}"#
        ));
    }
    let line = format!(
        r#"{{"type":"user","timestamp":"2026-12-16T01:00:00.000Z","message":{{"content":[{}]}}}}"#,
        parts.join(",")
    );
    let t = dir.join(name);
    std::fs::write(&t, line).unwrap();
    t
}

/// 描述栈：图片端点是桩 `vision`，缓存与原料目录都在 tmp 下（不碰真实家目录）。
fn vision_stack(tmp: &Path, vision: &'static wiremock::MockServer) -> VisionStack {
    use crate::cli::commands::session::ingest::VisionCtx;
    let vcfg = lingtai_llm::ChatCfg {
        base_url: vision.uri(),
        model: "test-vlm".to_string(),
        ..Default::default()
    };
    let (cache, raw) = (tmp.join("imgcache"), tmp.join("imgraw"));
    VisionStack::new(&VisionCtx {
        cfg: &vcfg,
        cache_dir: Some(&cache),
        raw_dir: Some(&raw),
    })
    .unwrap()
}

/// 图片端点挂住的桩：每个请求 4 秒后才回（比测试里的总时限长、比 LLM 客户端
/// 自己的 60 秒超时短——没有总时限的话要等它回）。
async fn stuck_vision_mock() -> &'static wiremock::MockServer {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, ResponseTemplate};
    let vision = Box::leak(Box::new(wiremock::MockServer::start().await));
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_delay(Duration::from_secs(4))
                .set_body_json(serde_json::json!({
                    "choices": [{"message": {"role": "assistant", "content": "一个红色方块"}}]
                })),
        )
        .mount(vision)
        .await;
    vision
}

/// 采集端点收到的 (session_id, content) 列表。
async fn captured(srv: &'static wiremock::MockServer) -> Vec<(String, String)> {
    srv.received_requests()
        .await
        .unwrap()
        .iter()
        .map(|r| {
            let v = serde_json::from_slice::<serde_json::Value>(&r.body).unwrap();
            (
                v["payload"]["session_id"].as_str().unwrap().to_string(),
                v["payload"]["content"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

/// 配了 vision 时图片描述有总时限：图片模型卡住（每张都要等到请求超时）
/// 不能让攥着排他锁的投递进程无限期等下去——到点这条记录推迟放回待发
/// （推迟满三次才带占位上送），没有等它回来。
#[tokio::test]
async fn image_description_is_capped_so_a_stuck_vision_endpoint_cannot_hold_the_drain() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, ResponseTemplate};
    let vision = stuck_vision_mock().await;
    let (srv, base) = mock().await;
    Mock::given(method("POST"))
        .and(path("/api/capture"))
        .respond_with(ResponseTemplate::new(200))
        .mount(srv)
        .await;
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let t = image_session(tmp.path(), "img.jsonl", &[PNG_RED]);
    spool.enqueue(&rec(&t, "2026-12-13T01:05:00Z")).unwrap();
    let stack = vision_stack(tmp.path(), vision);
    let started = std::time::Instant::now();
    let rep = drain_with(
        &spool,
        &base,
        None,
        Some(&stack),
        Duration::from_millis(300),
        &now_rfc3339,
        &mut |_| {},
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(
        (rep.delivered, rep.failed, rep.pending, rep.deferred),
        (0, 0, 1, 1),
        "到点推迟而不是带占位上送"
    );
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "没有等图片模型回来（桩要 4 秒才回）：{:?}",
        started.elapsed()
    );
    // 时限到点时在途的那一个请求被取消；机器很慢时限内连请求都没发出去
    // 也算对——要紧的是没有等它回来
    assert!(vision.received_requests().await.unwrap().len() <= 1);
}

/// 图片描述超时的记录推迟而不是带占位上送：采集端点一个请求都没收到、
/// 不计送达也不计失败、不算瞬时失败（不标放弃），`vision_deferrals` 记一次；
/// 描述缓存留着，下次触发接着描述。
#[tokio::test]
async fn a_vision_timeout_defers_the_record_instead_of_delivering_placeholders() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, ResponseTemplate};
    let vision = stuck_vision_mock().await;
    let (srv, base) = mock().await;
    Mock::given(method("POST"))
        .and(path("/api/capture"))
        .respond_with(ResponseTemplate::new(200))
        .mount(srv)
        .await;
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let t = image_session(tmp.path(), "img.jsonl", &[PNG_RED]);
    spool.enqueue(&rec(&t, "2026-12-16T01:05:00Z")).unwrap();
    let stack = vision_stack(tmp.path(), vision);
    let mut waits = Vec::new();
    let rep = drain_with(
        &spool,
        &base,
        None,
        Some(&stack),
        Duration::from_millis(300),
        &now_rfc3339,
        &mut |d| waits.push(d),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(
        (
            rep.delivered,
            rep.segments,
            rep.failed,
            rep.pending,
            rep.deferred
        ),
        (0, 0, 0, 1, 1),
        "超时：推迟放回待发，什么都不计"
    );
    assert!(
        srv.received_requests().await.unwrap().is_empty(),
        "采集端点一个请求都没收到"
    );
    assert!(waits.is_empty(), "推迟不是瞬时失败，不退避");
    let s = stored(&spool, &t).unwrap();
    assert_eq!(s.vision_deferrals, 1, "{s:?}");
    assert!(
        !s.given_up && s.confirmed_giveups == 0,
        "推迟不是放弃：{s:?}"
    );
    // 推迟的记录在待发里、不在认领目录里
    assert!(spool.pending_dir().join(record_name(&t)).is_file());
    assert!(!spool.claim_dir().join(record_name(&t)).exists());
}

/// 本回熔断：一条记录的图片描述超时之后，同一回里其余带图记录只给短时限
/// 再试一次——挂住的端点多半还是超时（都推迟），纯文本记录照常送达；
/// 总耗时远小于每条各等一个时限（三条记录各等一次稳定读 + 两个时限之内）。
#[tokio::test]
async fn after_a_vision_timeout_the_rest_of_the_round_stops_waiting_for_vision() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, ResponseTemplate};
    let vision = stuck_vision_mock().await;
    let (srv, base) = mock().await;
    Mock::given(method("POST"))
        .and(path("/api/capture"))
        .respond_with(ResponseTemplate::new(200))
        .mount(srv)
        .await;
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let img1 = image_session(tmp.path(), "img1.jsonl", &[PNG_RED]);
    let img2 = image_session(tmp.path(), "img2.jsonl", &[PNG_BLUE]);
    let plain = transcript(
        tmp.path(),
        "plain.jsonl",
        &[("2026-12-16T01:00:00.000Z", "hi")],
    );
    for (i, t) in [&img1, &img2, &plain].iter().enumerate() {
        spool
            .enqueue(&rec(t, &format!("2026-12-16T01:0{}:00Z", 5 + i)))
            .unwrap();
    }
    let stack = vision_stack(tmp.path(), vision);
    let budget = Duration::from_millis(1500);
    let started = std::time::Instant::now();
    let rep = drain_with(
        &spool,
        &base,
        None,
        Some(&stack),
        budget,
        &now_rfc3339,
        &mut |_| {},
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(
        (rep.delivered, rep.failed, rep.pending, rep.deferred),
        (1, 0, 2, 2),
        "纯文本送达，两条带图的都推迟"
    );
    assert!(
        started.elapsed() < SETTLE_WAIT * 3 + budget * 2,
        "第二条带图记录没有再等一个时限（三条稳定读 + 两个时限之内）：{:?}",
        started.elapsed()
    );
    let got = captured(srv).await;
    assert_eq!(got.len(), 1, "只有纯文本那条送达");
    assert!(got[0].0.contains("plain"), "{}", got[0].0);
    for t in [&img1, &img2] {
        assert_eq!(
            stored(&spool, t).unwrap().vision_deferrals,
            1,
            "{}",
            t.display()
        );
    }
}

/// 熔断打开后的短时限再试：缓存里已经有的描述立刻命中，这样的记录完整
/// 上送；要打端点的还是超时、推迟。r1 有两张图（桩第一个请求立刻回、之后
/// 挂住）：第一张进缓存、第二张超时，r1 推迟；r2 只有第一张——命中缓存、
/// 带描述送达；r3 只有第二张——短时限也超时、推迟。
#[tokio::test]
async fn after_a_vision_timeout_a_record_whose_images_are_cached_is_delivered_complete() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, ResponseTemplate};
    let (vision, _) = mock().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "choices": [{"message": {"role": "assistant", "content": "一个红色方块"}}]
        })))
        .up_to_n_times(1)
        .mount(vision)
        .await;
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
    let r1 = image_session(tmp.path(), "r1.jsonl", &[PNG_RED, PNG_BLUE]);
    let r2 = image_session(tmp.path(), "r2.jsonl", &[PNG_RED]);
    let r3 = image_session(tmp.path(), "r3.jsonl", &[PNG_BLUE]);
    for (i, t) in [&r1, &r2, &r3].iter().enumerate() {
        spool
            .enqueue(&rec(t, &format!("2026-12-16T01:0{}:00Z", 5 + i)))
            .unwrap();
    }
    let stack = vision_stack(tmp.path(), vision);
    let rep = drain_with(
        &spool,
        &base,
        None,
        Some(&stack),
        Duration::from_millis(300),
        &now_rfc3339,
        &mut |_| {},
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(
        (rep.delivered, rep.failed, rep.pending, rep.deferred),
        (1, 0, 2, 2),
        "r2 命中缓存完整送达；r1、r3 推迟"
    );
    let got = captured(srv).await;
    assert_eq!(got.len(), 1, "只有 r2 送达");
    assert!(got[0].0.contains("r2"), "{}", got[0].0);
    assert!(
        got[0].1.contains("一个红色方块"),
        "缓存里的描述接在占位行后面：{}",
        got[0].1
    );
    for t in [&r1, &r3] {
        assert_eq!(
            stored(&spool, t).unwrap().vision_deferrals,
            1,
            "{}",
            t.display()
        );
    }
    assert!(stored(&spool, &r2).is_none(), "r2 送达后已移出待发");
}

/// 同一时钟下连跑四回：前三回都推迟（每回 `vision_deferrals` 加一），第四回
/// 推迟满了、带着占位上送。
#[tokio::test]
async fn a_record_deferred_three_times_is_delivered_with_placeholders() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, ResponseTemplate};
    let vision = stuck_vision_mock().await;
    let (srv, base) = mock().await;
    Mock::given(method("POST"))
        .and(path("/api/capture"))
        .respond_with(ResponseTemplate::new(200))
        .mount(srv)
        .await;
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let t = image_session(tmp.path(), "img.jsonl", &[PNG_RED]);
    spool.enqueue(&rec(&t, "2026-12-16T01:05:00Z")).unwrap();
    let stack = vision_stack(tmp.path(), vision);
    for round in 1..=3u32 {
        let rep = drain_with(
            &spool,
            &base,
            None,
            Some(&stack),
            Duration::from_millis(300),
            &now_rfc3339,
            &mut |_| {},
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(
            (rep.delivered, rep.failed, rep.pending, rep.deferred),
            (0, 0, 1, 1),
            "第 {round} 回：推迟"
        );
        assert_eq!(
            stored(&spool, &t).unwrap().vision_deferrals,
            round,
            "第 {round} 回之后"
        );
    }
    let rep = drain_with(
        &spool,
        &base,
        None,
        Some(&stack),
        Duration::from_millis(300),
        &now_rfc3339,
        &mut |_| {},
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(
        (rep.delivered, rep.failed, rep.pending, rep.deferred),
        (1, 0, 0, 0),
        "第四回：推迟满了带占位上送"
    );
    let got = captured(srv).await;
    assert_eq!(got.len(), 1);
    assert!(
        got[0].1.contains("[图片 sha256=") && !got[0].1.contains("一个红色方块"),
        "没描述完的留着占位：{}",
        got[0].1
    );
}

/// 退避重试的是上送，不是解析：同一条记录这一回只解析一次（含图片描述
/// ——它有总时限，每次重试都重做的话一条记录最长等九个时限）。
#[tokio::test]
async fn retries_resend_the_same_segments_without_parsing_again() {
    use crate::cli::commands::session::ingest::VisionCtx;
    use wiremock::matchers::{body_partial_json, method, path};
    use wiremock::{Mock, ResponseTemplate};
    const PNG_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
    let (vision, _) = mock().await;
    // 描述一直失败（失败的不进缓存）：解析做几次，图片模型就被调几次
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(500))
        .mount(vision)
        .await;
    let (srv, base) = mock().await;
    // 前两次上送瞬时失败，第三次成功
    let hit = |code: u16, times: u64| {
        Mock::given(method("POST"))
            .and(path("/api/capture"))
            .and(body_partial_json(serde_json::json!({
                "payload": {"session_id": "img-w001"}
            })))
            .respond_with(ResponseTemplate::new(code))
            .up_to_n_times(times)
            .mount(srv)
    };
    hit(503, 2).await;
    hit(200, u64::MAX).await;
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let t = tmp.path().join("img.jsonl");
    let line = r#"{"type":"user","timestamp":"2026-12-13T01:00:00.000Z","message":{"content":[{"type":"text","text":"看这张图"},{"type":"image","source":{"type":"base64","media_type":"image/png","data":"{PNG_B64}"}}]}}"#
        .replace("{PNG_B64}", PNG_B64);
    std::fs::write(&t, line).unwrap();
    spool.enqueue(&rec(&t, "2026-12-13T01:05:00Z")).unwrap();
    let cache = tmp.path().join("imgcache");
    let raw = tmp.path().join("imgraw");
    let vcfg = lingtai_llm::ChatCfg {
        base_url: vision.uri(),
        model: "test-vlm".to_string(),
        ..Default::default()
    };
    let stack = VisionStack::new(&VisionCtx {
        cfg: &vcfg,
        cache_dir: Some(&cache),
        raw_dir: Some(&raw),
    })
    .unwrap();
    let mut waits = Vec::new();
    let rep = drain(&spool, &base, None, Some(&stack), &mut |d| waits.push(d))
        .await
        .unwrap()
        .unwrap();
    assert_eq!((rep.delivered, rep.failed), (1, 0));
    assert_eq!(waits.len(), 2, "瞬时失败两次之后送达");
    assert_eq!(
        vision.received_requests().await.unwrap().len(),
        1,
        "解析（含图片描述）这一回只做一次"
    );
    assert_eq!(srv.received_requests().await.unwrap().len(), 3);
}

/// 「同一回有别的记录送达」也包括旧版 outbox 的文件：服务端明明收下了
/// 旧载荷，待发记录却送不出去——这一回的放弃照样计一次。
#[tokio::test]
async fn a_legacy_file_relayed_in_the_same_drain_counts_as_evidence() {
    use wiremock::matchers::{body_partial_json, method, path};
    use wiremock::{Mock, ResponseTemplate};
    let (srv, base) = mock().await;
    let hit = |id: &'static str, code: u16| {
        Mock::given(method("POST"))
            .and(path("/api/capture"))
            .and(body_partial_json(serde_json::json!({
                "payload": {"session_id": id}
            })))
            .respond_with(ResponseTemplate::new(code))
            .mount(srv)
    };
    hit("legacy1-w001", 200).await;
    hit("sick-w001", 503).await;
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    write_legacy(
        &spool,
        "session-end-1700000000-1.json",
        "legacy1",
        "old hook row",
    );
    let sick = transcript(
        tmp.path(),
        "sick.jsonl",
        &[("2026-12-13T01:00:00.000Z", "hi")],
    );
    spool.enqueue(&rec(&sick, "2026-12-13T01:05:00Z")).unwrap();
    let mut waits = Vec::new();
    let rep = drain(&spool, &base, None, None, &mut |d| waits.push(d))
        .await
        .unwrap()
        .unwrap();
    assert_eq!((rep.delivered, rep.legacy, rep.pending), (0, 1, 1));
    assert_eq!(waits.len(), 8);
    let s = stored(&spool, &sick).unwrap();
    assert!(
        s.given_up && s.confirmed_giveups == 1,
        "旧版文件送达了，这一回的放弃要计：{s:?}"
    );
}

/// 旧版 outbox 是过渡路径：它读不出来（权限坏了之类）不该挡住待发记录
/// ——转送本身出错只告警，照常处理待发队列。
#[cfg(unix)]
#[tokio::test]
async fn a_broken_legacy_outbox_does_not_stop_pending_records() {
    use std::os::unix::fs::PermissionsExt;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, ResponseTemplate};
    let (srv, base) = mock().await;
    Mock::given(method("POST"))
        .and(path("/api/capture"))
        .respond_with(ResponseTemplate::new(200))
        .mount(srv)
        .await;
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let t = transcript(
        tmp.path(),
        "abc.jsonl",
        &[("2026-12-13T01:00:00.000Z", "hi")],
    );
    spool.enqueue(&rec(&t, "2026-12-13T01:05:00Z")).unwrap();
    std::fs::create_dir_all(spool.legacy_outbox()).unwrap();
    std::fs::set_permissions(
        spool.legacy_outbox(),
        std::fs::Permissions::from_mode(0o000),
    )
    .unwrap();
    struct Restore(PathBuf);
    impl Drop for Restore {
        fn drop(&mut self) {
            let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o700));
        }
    }
    let _restore = Restore(spool.legacy_outbox());
    // root 无视权限位：读得出来就测不了
    if std::fs::read_dir(spool.legacy_outbox()).is_ok() {
        return;
    }
    let rep = drain(&spool, &base, None, None, &mut |_| {})
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (rep.delivered, rep.failed, rep.legacy, rep.pending),
        (1, 0, 0, 0),
        "旧版目录读不出来，待发记录照送"
    );
}

/// 列举之后文件已经不在（迁移重叠期的旧脚本、或用户刚处理掉）：跳过，
/// 不算失败。
#[tokio::test]
async fn a_legacy_file_that_is_already_gone_is_skipped() {
    let (_srv, base) = mock().await;
    let tmp = tempfile::tempdir().unwrap();
    let gone = tmp.path().join("outbox/session-end-1700000000-1.json");
    let http = capture_client(None).unwrap();
    assert_eq!(
        deliver_legacy(&http, &base, &gone).await,
        Ok(None),
        "文件已经不在：跳过"
    );
}

/// 隔离旧版文件时源文件已经不在：占位照留、不算错——不然整轮投递在这一
/// 步报错退出，待发队列这一回根本没开始。
#[test]
fn quarantining_a_legacy_file_that_is_already_gone_is_not_an_error() {
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let gone = spool.legacy_outbox().join("session-end-1700000000-1.json");
    quarantine_legacy(&spool, &gone, "http 404").unwrap();
    let v: serde_json::Value = serde_json::from_slice(
        &std::fs::read(spool.failed_dir().join("session-end-1700000000-1.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(v["failed_file"], "session-end-1700000000-1.json");
    assert_eq!(v["failed_reason"], "http 404");
}

/// 转送途中文件被别的进程处理掉（这里：前一个文件还在路上时删掉了后一
/// 个）：跳过它——不算转送成功、不往 failed/ 写占位，整轮照常结束。
#[tokio::test]
async fn a_legacy_file_removed_during_the_relay_is_skipped() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, ResponseTemplate};
    let (srv, base) = mock().await;
    // 第一个文件 2 秒后才回：桩先记下请求再延迟，期间删掉第二个文件
    Mock::given(method("POST"))
        .and(path("/api/capture"))
        .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(2)))
        .up_to_n_times(1)
        .mount(srv)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/capture"))
        .respond_with(ResponseTemplate::new(200))
        .mount(srv)
        .await;
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    write_legacy(
        &spool,
        "session-end-1700000000-1.json",
        "a1",
        "first legacy",
    );
    write_legacy(
        &spool,
        "session-end-1700000000-2.json",
        "a2",
        "second legacy",
    );
    let victim = spool.legacy_outbox().join("session-end-1700000000-2.json");
    let during = async move {
        wait_until_requested(srv).await;
        std::fs::remove_file(&victim).unwrap();
    };
    let mut pause = |_d: Duration| {};
    let (rep, ()) = tokio::join!(drain(&spool, &base, None, None, &mut pause), during);
    let rep = rep.unwrap().unwrap();
    assert_eq!(
        (rep.delivered, rep.failed, rep.legacy, rep.pending),
        (0, 0, 1, 0),
        "只算真正送出去的那一个"
    );
    assert_eq!(
        std::fs::read_dir(spool.failed_dir())
            .map(|it| it.count())
            .unwrap_or(0),
        0,
        "不往 failed/ 写占位"
    );
}

/// 旧版待发目录里混进一个名字像旧版文件的目录项（不是普通文件）：不碰
/// 它，其后的文件照常转送。
#[tokio::test]
async fn a_directory_in_the_legacy_outbox_is_left_alone() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, ResponseTemplate};
    let (srv, base) = mock().await;
    Mock::given(method("POST"))
        .and(path("/api/capture"))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(srv)
        .await;
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    std::fs::create_dir_all(spool.legacy_outbox().join("session-end-0.json")).unwrap();
    write_legacy(
        &spool,
        "session-end-1700000000-1.json",
        "a1",
        "old hook row",
    );
    let mut pause = |_d: Duration| {};
    let rep = drain(&spool, &base, None, None, &mut pause)
        .await
        .unwrap()
        .unwrap();
    assert_eq!((rep.legacy, rep.failed, rep.pending), (1, 0, 0));
    assert!(
        spool.legacy_outbox().join("session-end-0.json").is_dir(),
        "目录项原样留着"
    );
    srv.verify().await;
}

/// 没有可送的段的记录（空会话文件）：没东西可送，移出待发——但它没发
/// 过一个请求，证明不了服务端是好的，同一回里放弃的记录不能因为它被计次。
#[tokio::test]
async fn an_empty_session_is_not_evidence_that_the_server_is_up() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, ResponseTemplate};
    let (srv, base) = mock().await;
    Mock::given(method("POST"))
        .and(path("/api/capture"))
        .respond_with(ResponseTemplate::new(503))
        .mount(srv)
        .await;
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let empty = tmp.path().join("empty.jsonl");
    std::fs::write(&empty, "").unwrap();
    spool.enqueue(&rec(&empty, "2026-12-13T01:05:00Z")).unwrap();
    let sick = transcript(
        tmp.path(),
        "sick.jsonl",
        &[("2026-12-13T01:00:00.000Z", "hi")],
    );
    spool.enqueue(&rec(&sick, "2026-12-13T01:06:00Z")).unwrap();
    let mut waits = Vec::new();
    let rep = drain(&spool, &base, None, None, &mut |d| waits.push(d))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (rep.delivered, rep.failed, rep.pending),
        (0, 0, 1),
        "空会话移出待发，不算送达"
    );
    assert!(stored(&spool, &empty).is_none());
    let s = stored(&spool, &sick).unwrap();
    assert!(
        s.given_up && s.confirmed_giveups == 0,
        "空会话不是证据：{s:?}"
    );
}

/// 列举之后、轮到它之前，同一个会话文件又被登记（队列前面有记录在退避
/// 时这个窗口是分钟级）：认领到的是新登记的那一份，按它算——新登记不欠
/// 旧记录的账，不继承旧的放弃计数。
#[tokio::test]
async fn a_record_registered_again_before_its_turn_is_judged_as_the_new_registration() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, ResponseTemplate};
    let (srv, base) = mock().await;
    Mock::given(method("POST"))
        .and(path("/api/capture"))
        .respond_with(ResponseTemplate::new(503))
        .mount(srv)
        .await;
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let msg: &[(&str, &str)] = &[("2026-12-13T01:00:00.000Z", "hi")];
    let first = transcript(tmp.path(), "first.jsonl", msg);
    let late = transcript(tmp.path(), "late.jsonl", msg);
    spool.enqueue(&rec(&first, "2026-12-13T01:05:00Z")).unwrap();
    // 旧登记：已经放弃了四回
    let mut old = rec(&late, "2026-12-13T01:06:00Z");
    old.given_up = true;
    old.confirmed_giveups = 4;
    spool.enqueue(&old).unwrap();
    let (spool2, late2) = (spool.clone(), late.clone());
    let mut waits = Vec::new();
    let mut pause = |d: Duration| {
        waits.push(d);
        if waits.len() == 1 {
            // first 还在退避：列举早已结束，late 还没轮到
            spool2
                .enqueue(&rec(&late2, "2026-12-13T01:20:00Z"))
                .unwrap();
        }
    };
    let rep = drain(&spool, &base, None, None, &mut pause)
        .await
        .unwrap()
        .unwrap();
    assert_eq!((rep.delivered, rep.failed, rep.pending), (0, 0, 2));
    let s = stored(&spool, &late).unwrap();
    assert_eq!(s.enqueued_at, "2026-12-13T01:20:00Z", "留的是新登记");
    assert!(
        s.confirmed_giveups == 0 && s.failed_reason.is_none(),
        "新登记不继承旧登记的计数：{s:?}"
    );
}

/// 用户照 doctor 的提示把 failed/ 里的记录挪回 pending/：重送从头计账
/// ——按没试过的排（所以排在更晚登记的记录前面）、退避重烧，不是带着旧
/// 的五次放弃只试一次、再失败一回就又进 failed/。
#[tokio::test]
async fn a_record_moved_back_from_failed_starts_with_a_clean_sheet() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, Request, ResponseTemplate};
    let (srv, base) = mock().await;
    Mock::given(method("POST"))
        .and(path("/api/capture"))
        .respond_with(move |_: &Request| ResponseTemplate::new(503))
        .mount(srv)
        .await;
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let msg: &[(&str, &str)] = &[("2026-12-13T01:00:00.000Z", "hi")];
    let sick = transcript(tmp.path(), "sick.jsonl", msg);
    let mut back = rec(&sick, "2026-12-13T01:05:00Z");
    back.given_up = true;
    back.confirmed_giveups = 5;
    back.failed_reason = Some("transient_exhausted".into());
    back.failed_at = Some("2026-12-13T01:30:00Z".into());
    spool.enqueue(&back).unwrap();
    let fresh = transcript(tmp.path(), "fresh.jsonl", msg);
    spool.enqueue(&rec(&fresh, "2026-12-13T01:06:00Z")).unwrap();
    let mut waits = Vec::new();
    let rep = drain(&spool, &base, None, None, &mut |d| waits.push(d))
        .await
        .unwrap()
        .unwrap();
    assert_eq!((rep.delivered, rep.failed, rep.pending), (0, 0, 2));
    assert_eq!(waits.len(), 8, "挪回来的记录退避从头烧");
    let reqs = srv.received_requests().await.unwrap();
    let hits = |id: &str| {
        reqs.iter()
            .filter(|r| String::from_utf8_lossy(&r.body).contains(id))
            .count()
    };
    assert_eq!(
        (hits("sick-w001"), hits("fresh-w001")),
        (9, 1),
        "挪回来的按没试过的排：它烧满退避，后面那条只试一次"
    );
    let s = stored(&spool, &sick).unwrap();
    assert!(
        s.confirmed_giveups == 0 && s.failed_reason.is_none() && s.failed_at.is_none(),
        "从头的账算起：{s:?}"
    );
    assert_eq!(spool.counts().unwrap().1, 0, "没有再进 failed/");
}

/// 认领件读不出来是错误，不能当成一条空记录往下走。
#[test]
fn a_claim_that_cannot_be_read_is_an_error() {
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    std::fs::create_dir_all(spool.claim_dir()).unwrap();
    let p = spool.claim_dir().join("x.json");
    std::fs::write(&p, "not json").unwrap();
    assert!(spool.read_claimed(&p).is_err());
    std::fs::remove_file(&p).unwrap();
    assert!(spool.read_claimed(&p).is_err());
}

/// 一条记录送达之后服务端整体不可用：P 连败放弃，C 紧接着也失败（整轮
/// 收手）。日志说的是「服务端整体不可用」——C 只标「放弃过」，不记被证实
/// 的放弃：P 是会把服务端打崩的毒丸时，C 回回跟着撞上重启窗口，照记的话
/// 五回之后无辜的 C 也进 failed/。
#[tokio::test]
async fn a_record_cut_off_right_after_another_gave_up_is_not_counted() {
    use wiremock::matchers::{body_partial_json, method, path};
    use wiremock::{Mock, ResponseTemplate};
    let (srv, base) = mock().await;
    let hit = |id: &'static str, code: u16| {
        Mock::given(method("POST"))
            .and(path("/api/capture"))
            .and(body_partial_json(serde_json::json!({
                "payload": {"session_id": id}
            })))
            .respond_with(ResponseTemplate::new(code))
            .mount(srv)
    };
    hit("a-w001", 200).await;
    hit("p-w001", 503).await;
    hit("c-w001", 503).await;
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let msg: &[(&str, &str)] = &[("2026-12-13T01:00:00.000Z", "hi")];
    let mut files = Vec::new();
    for (i, name) in ["a", "p", "c"].iter().enumerate() {
        let t = transcript(tmp.path(), &format!("{name}.jsonl"), msg);
        spool
            .enqueue(&rec(&t, &format!("2026-12-13T01:0{}:00Z", 5 + i)))
            .unwrap();
        files.push(t);
    }
    let mut waits = Vec::new();
    let rep = drain(&spool, &base, None, None, &mut |d| waits.push(d))
        .await
        .unwrap()
        .unwrap();
    assert_eq!((rep.delivered, rep.failed, rep.pending), (1, 0, 2));
    let p = stored(&spool, &files[1]).unwrap();
    let c = stored(&spool, &files[2]).unwrap();
    assert!(
        p.given_up && p.confirmed_giveups == 1,
        "P 的放弃有送达对照，计一次：{p:?}"
    );
    assert!(
        c.given_up && c.confirmed_giveups == 0,
        "C 是被截断的，只标放弃过：{c:?}"
    );
}

/// 同一个会话文件上一次登记失败时留在 failed/ 的副本，随这次登记的送达
/// 一并清掉：不然 doctor 一直报失败，照提示挪回去还会重送一遍。
#[tokio::test]
async fn a_delivered_record_takes_its_earlier_failure_out_of_failed() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, ResponseTemplate};
    let (srv, base) = mock().await;
    Mock::given(method("POST"))
        .and(path("/api/capture"))
        .respond_with(ResponseTemplate::new(200))
        .mount(srv)
        .await;
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let t = transcript(
        tmp.path(),
        "twice.jsonl",
        &[("2026-12-13T01:00:00.000Z", "hi")],
    );
    let mut old = rec(&t, "2026-12-13T01:05:00Z");
    old.failed_reason = Some("http 404".into());
    old.failed_at = Some("2026-12-13T01:06:00Z".into());
    std::fs::create_dir_all(spool.failed_dir()).unwrap();
    std::fs::write(
        spool.failed_dir().join(record_name(&t)),
        serde_json::to_vec(&old).unwrap(),
    )
    .unwrap();
    spool.enqueue(&rec(&t, "2026-12-13T01:20:00Z")).unwrap();
    let mut pause = |_d: Duration| {};
    let rep = drain(&spool, &base, None, None, &mut pause)
        .await
        .unwrap()
        .unwrap();
    assert_eq!((rep.delivered, rep.failed, rep.pending), (1, 0, 0));
    assert_eq!(
        spool.counts().unwrap(),
        (0, 0, None),
        "会话文件已经送出去了，失败副本不该再留着"
    );
}

/// 第五次被证实的放弃遇上投递期间的新登记：进 failed/ 的是手里认领的旧
/// 登记新登记留在待发，紧接着那一回送达——送达后旧登记的失败副本清掉。
#[tokio::test]
async fn the_fifth_confirmed_give_up_leaves_the_fresh_registration_alone() {
    use wiremock::matchers::{body_partial_json, method, path};
    use wiremock::{Mock, ResponseTemplate};
    let (srv, base) = mock().await;
    let hit = |id: &'static str, code: u16| {
        Mock::given(method("POST"))
            .and(path("/api/capture"))
            .and(body_partial_json(serde_json::json!({
                "payload": {"session_id": id}
            })))
            .respond_with(ResponseTemplate::new(code))
            .mount(srv)
    };
    // 毒丸的第一个请求 1 秒后才回：桩先记下请求再延迟，期间重新登记
    Mock::given(method("POST"))
        .and(path("/api/capture"))
        .and(body_partial_json(serde_json::json!({
            "payload": {"session_id": "poison-w001"}
        })))
        .respond_with(ResponseTemplate::new(503).set_delay(Duration::from_secs(2)))
        .up_to_n_times(1)
        .mount(srv)
        .await;
    hit("poison-w001", 200).await;
    hit("fresh-w001", 200).await;
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let msg: &[(&str, &str)] = &[("2026-12-13T01:00:00.000Z", "hi")];
    let poison = transcript(tmp.path(), "poison.jsonl", msg);
    let mut old = rec(&poison, "2026-12-13T01:05:00Z");
    old.given_up = true;
    old.confirmed_giveups = 4;
    spool.enqueue(&old).unwrap();
    let fresh = transcript(tmp.path(), "fresh.jsonl", msg);
    spool.enqueue(&rec(&fresh, "2026-12-13T01:06:00Z")).unwrap();
    let (spool2, poison2) = (spool.clone(), poison.clone());
    let during = async move {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        loop {
            let seen = srv
                .received_requests()
                .await
                .unwrap()
                .iter()
                .any(|r| String::from_utf8_lossy(&r.body).contains("poison-w001"));
            assert!(
                tokio::time::Instant::now() < deadline,
                "30 秒内没等到毒丸的请求"
            );
            if seen {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        spool2
            .enqueue(&rec(&poison2, "2026-12-13T01:30:00Z"))
            .unwrap();
    };
    let mut pause = |_d: Duration| {};
    let (rep, ()) = tokio::join!(drain(&spool, &base, None, None, &mut pause), during);
    let rep = rep.unwrap().unwrap();
    assert_eq!((rep.delivered, rep.failed, rep.pending), (1, 1, 1));
    let in_failed = std::fs::read(spool.failed_dir().join(record_name(&poison)))
        .map(|b| serde_json::from_slice::<PendingRecord>(&b).unwrap());
    assert_eq!(
        in_failed.as_ref().unwrap().confirmed_giveups,
        5,
        "进 failed/ 的是手里那份旧登记"
    );
    let in_pending = stored(&spool, &poison).unwrap();
    assert!(
        !in_pending.given_up
            && in_pending.confirmed_giveups == 0
            && in_pending.enqueued_at == "2026-12-13T01:30:00Z",
        "新登记留在待发：{in_pending:?}"
    );
    let mut pause = |_d: Duration| {};
    let rep = drain(&spool, &base, None, None, &mut pause)
        .await
        .unwrap()
        .unwrap();
    assert_eq!((rep.delivered, rep.failed, rep.pending), (1, 0, 0));
    assert_eq!(
        spool.counts().unwrap(),
        (0, 0, None),
        "新登记送达后，旧登记的失败副本不该再留着"
    );
}

/// 上一个投递进程刚退出、锁在系统里还没清干净（macOS 上实测：关掉锁句柄
/// 后立刻再取，约一成次数报「已被占用」，百微秒内恢复）：取锁失败先短暂
/// 重试，不把它当成「另一个实例在跑」直接退出——不然这一回的记录要等
/// 下次触发。
#[test]
fn a_lock_that_frees_up_moments_later_is_still_taken() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, ResponseTemplate};
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (srv, base) = rt.block_on(mock());
    rt.block_on(
        Mock::given(method("POST"))
            .and(path("/api/capture"))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(srv),
    );
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let t = transcript(
        tmp.path(),
        "abc.jsonl",
        &[("2026-12-13T01:00:00.000Z", "hi")],
    );
    spool.enqueue(&rec(&t, "2026-12-13T01:05:00Z")).unwrap();
    // 另一个实例握着锁，30 毫秒后放手（它刚退出）
    let held = spool.lock().unwrap().unwrap();
    let holder = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(30));
        drop(held);
    });
    let mut pause = |_d: Duration| {};
    let rep = rt
        .block_on(drain(&spool, &base, None, None, &mut pause))
        .unwrap();
    holder.join().unwrap();
    assert_eq!(
        rep.unwrap().delivered,
        1,
        "锁 30 毫秒后就空出来了，这一回照常投递"
    );
}

/// 一条记录放弃之后，后面的记录撞上鉴权失败（整轮收手）：手里那份放弃的
/// 认领件要放回待发，不能留在 claim/ 里等下一回。
#[tokio::test]
async fn a_record_that_gave_up_is_put_back_when_a_later_record_fails_auth() {
    use wiremock::matchers::{body_partial_json, method, path};
    use wiremock::{Mock, ResponseTemplate};
    let (srv, base) = mock().await;
    let hit = |id: &'static str, code: u16| {
        Mock::given(method("POST"))
            .and(path("/api/capture"))
            .and(body_partial_json(serde_json::json!({
                "payload": {"session_id": id}
            })))
            .respond_with(ResponseTemplate::new(code))
            .mount(srv)
    };
    hit("p-w001", 503).await;
    hit("q-w001", 401).await;
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let msg: &[(&str, &str)] = &[("2026-12-13T01:00:00.000Z", "hi")];
    let mut files = Vec::new();
    for (i, name) in ["p", "q"].iter().enumerate() {
        let t = transcript(tmp.path(), &format!("{name}.jsonl"), msg);
        spool
            .enqueue(&rec(&t, &format!("2026-12-13T01:0{}:00Z", 5 + i)))
            .unwrap();
        files.push(t);
    }
    let mut waits = Vec::new();
    let rep = drain(&spool, &base, None, None, &mut |d| waits.push(d))
        .await
        .unwrap()
        .unwrap();
    assert_eq!((rep.delivered, rep.failed, rep.pending), (0, 0, 2));
    assert_eq!(waits.len(), 8);
    assert_eq!(
        std::fs::read_dir(spool.claim_dir())
            .map(|it| it.count())
            .unwrap_or(0),
        0,
        "放弃的那份放回了待发"
    );
    let p = stored(&spool, &files[0]).unwrap();
    assert!(p.given_up && p.confirmed_giveups == 0, "{p:?}");
}

/// 上一回崩溃留下的认领件放回待发时，待发里已经有同一个会话文件的新
/// 登记：留新的，认领件删掉。
#[test]
fn a_swept_claim_yields_to_a_fresher_registration() {
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let t = tmp.path().join("twice.jsonl");
    std::fs::write(&t, "x").unwrap();
    spool.enqueue(&rec(&t, "2026-12-13T01:05:00Z")).unwrap();
    let mut pending = spool.pending().unwrap();
    let (path, _) = pending.remove(0);
    let claimed = spool.claim(&path).unwrap().unwrap();
    assert!(claimed.exists(), "崩溃留下的认领件");
    spool.enqueue(&rec(&t, "2026-12-13T01:20:00Z")).unwrap();
    spool.sweep_claims().unwrap();
    assert!(!claimed.exists(), "认领件删掉");
    assert_eq!(spool.pending().unwrap().len(), 1);
    assert_eq!(
        stored(&spool, &t).unwrap().enqueued_at,
        "2026-12-13T01:20:00Z",
        "留的是新登记"
    );
}

/// 丢失唤醒：投递期间（比如另一个会话刚结束）新登记的记录，由正在跑
/// 的这一轮接着送，不等下次触发（后起的投递进程拿不到锁即退）。
#[tokio::test]
async fn a_record_enqueued_during_the_round_is_delivered_by_the_same_drain() {
    use wiremock::matchers::{body_partial_json, method, path};
    use wiremock::{Mock, ResponseTemplate};
    let (srv, base) = mock().await;
    Mock::given(method("POST"))
        .and(path("/api/capture"))
        .and(body_partial_json(serde_json::json!({
            "payload": {"session_id": "slow-w001"}
        })))
        .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(2)))
        .mount(srv)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/capture"))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(srv)
        .await;
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let slow = transcript(
        tmp.path(),
        "slow.jsonl",
        &[("2026-12-13T01:00:00.000Z", "hi")],
    );
    let late = transcript(
        tmp.path(),
        "late.jsonl",
        &[("2026-12-13T02:00:00.000Z", "hi")],
    );
    spool.enqueue(&rec(&slow, "2026-12-13T02:05:00Z")).unwrap();
    // 第一条还在路上（服务端 1 秒后才回）时登记第二条
    let (spool2, late2) = (spool.clone(), late.clone());
    let during = async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        spool2
            .enqueue(&rec(&late2, "2026-12-13T02:06:00Z"))
            .unwrap();
    };
    let mut pause = |_d: Duration| {};
    let (rep, ()) = tokio::join!(drain(&spool, &base, None, None, &mut pause), during);
    let rep = rep.unwrap().unwrap();
    assert_eq!(
        (rep.delivered, rep.failed, rep.pending),
        (2, 0, 0),
        "投递期间登记的那条这一轮就送"
    );
    assert!(!spool.pending_dir().join(record_name(&late)).exists());
    srv.verify().await;
}

/// 投递期间同一个会话文件又被登记（会话结束后马上接着聊、再结束一次）：
/// 新登记写出的是一条新的待发记录，与投递进程手里认领的那份互不相干——
/// 旧内容那次照常了结，新内容由紧接着的一轮送出去。
#[tokio::test]
async fn a_record_registered_again_during_delivery_is_not_lost() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, ResponseTemplate};
    let (srv, base) = mock().await;
    // 第一条慢：请求收到后 1 秒才回，期间把会话补上一行并重新登记
    Mock::given(method("POST"))
        .and(path("/api/capture"))
        .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(2)))
        .mount(srv)
        .await;
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let t = transcript(
        tmp.path(),
        "twice.jsonl",
        &[("2026-12-13T01:00:00.000Z", "first")],
    );
    spool.enqueue(&rec(&t, "2026-12-13T01:05:00Z")).unwrap();
    let (spool2, t2) = (spool.clone(), t.clone());
    let during = async move {
        wait_until_requested(srv).await;
        let mut s = std::fs::read_to_string(&t2).unwrap();
        s.push_str(
            r#"{"type":"user","cwd":"/w/lingtai","timestamp":"2026-12-13T01:00:20.000Z","message":{"content":"tail line"}}
"#,
        );
        std::fs::write(&t2, s).unwrap();
        spool2.enqueue(&rec(&t2, "2026-12-13T01:09:00Z")).unwrap();
    };
    let mut pause = |_d: Duration| {};
    let (rep, ()) = tokio::join!(drain(&spool, &base, None, None, &mut pause), during);
    let rep = rep.unwrap().unwrap();
    assert_eq!(
        (rep.delivered, rep.failed, rep.pending),
        (2, 0, 0),
        "旧内容一次、新内容一次"
    );
    let reqs = srv.received_requests().await.unwrap();
    assert_eq!(reqs.len(), 2);
    let last = serde_json::from_slice::<serde_json::Value>(&reqs[reqs.len() - 1].body).unwrap();
    assert!(
        last["payload"]["content"]
            .as_str()
            .unwrap()
            .contains("tail line"),
        "重新登记后的内容要送出去：{}",
        last["payload"]["content"]
    );
}

/// 同上，但旧内容那次是永久失败：进 failed/ 的是认领的那份（旧登记），
/// 新登记的那一份不跟着进去，紧接着送达（送达后旧登记的失败副本清掉）。
#[tokio::test]
async fn a_record_registered_again_during_a_failing_delivery_is_not_quarantined() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, ResponseTemplate};
    let (srv, base) = mock().await;
    Mock::given(method("POST"))
        .and(path("/api/capture"))
        .respond_with(ResponseTemplate::new(404).set_delay(Duration::from_secs(2)))
        .up_to_n_times(1)
        .mount(srv)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/capture"))
        .respond_with(ResponseTemplate::new(200))
        .mount(srv)
        .await;
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let t = transcript(
        tmp.path(),
        "twice.jsonl",
        &[("2026-12-13T01:00:00.000Z", "x")],
    );
    spool.enqueue(&rec(&t, "2026-12-13T01:05:00Z")).unwrap();
    let (spool2, t2) = (spool.clone(), t.clone());
    let during = async move {
        wait_until_requested(srv).await;
        spool2.enqueue(&rec(&t2, "2026-12-13T01:09:00Z")).unwrap();
    };
    let mut pause = |_d: Duration| {};
    let (rep, ()) = tokio::join!(drain(&spool, &base, None, None, &mut pause), during);
    let rep = rep.unwrap().unwrap();
    assert_eq!(
        (rep.delivered, rep.failed, rep.pending),
        (1, 1, 0),
        "旧登记进了 failed/；新登记紧接着送达"
    );
    assert_eq!(srv.received_requests().await.unwrap().len(), 2);
    assert_eq!(
        std::fs::read_dir(spool.failed_dir())
            .map(|it| it.count())
            .unwrap_or(0),
        0,
        "旧登记进过 failed/（计了一次失败），新登记紧接着送达——失败副本随之清掉"
    );
    assert!(stored(&spool, &t).is_none(), "两份都有了结");
}

/// 旧版待发目录里有一个空文件（旧脚本没装 jq 时写出来的就是空的）：
/// 它挪进 failed/，其后的文件照常转送——不是整个转送报错退出、后面的
/// 永远卡住。
#[tokio::test]
async fn legacy_file_that_is_not_json_is_quarantined_and_does_not_block_the_rest() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, ResponseTemplate};
    let (srv, base) = mock().await;
    Mock::given(method("POST"))
        .and(path("/api/capture"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(srv)
        .await;
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    std::fs::create_dir_all(spool.legacy_outbox()).unwrap();
    std::fs::write(
        spool.legacy_outbox().join("session-end-1700000000-1.json"),
        "",
    )
    .unwrap();
    std::fs::write(
        spool.legacy_outbox().join("session-end-1700000000-2.json"),
        serde_json::json!({"kind":"transcript","payload":{"machine":"m","project":"p",
            "session_id":"legacy2","agent":"claude-code",
            "content":"{\"type\":\"user\",\"timestamp\":\"2026-12-12T01:00:00.000Z\",\"message\":{\"content\":\"old hook row\"}}\n"}})
        .to_string(),
    )
    .unwrap();
    let rep = drain(&spool, &base, None, None, &mut |_| {})
        .await
        .unwrap()
        .unwrap();
    assert_eq!((rep.legacy, rep.failed), (1, 1));
    assert_eq!(
        std::fs::read_dir(spool.legacy_outbox()).unwrap().count(),
        0,
        "空文件挪走、好文件送达"
    );
    let moved: serde_json::Value = serde_json::from_slice(
        &std::fs::read(spool.failed_dir().join("session-end-1700000000-1.json")).unwrap(),
    )
    .unwrap();
    assert!(
        moved["failed_reason"]
            .as_str()
            .unwrap()
            .starts_with("json:"),
        "{moved}"
    );
    assert_eq!(moved["failed_file"], "session-end-1700000000-1.json");
    srv.verify().await;
}

/// 旧版待发文件是合法 JSON 但不是对象（`[]`）：同样挪进 failed/，不 panic。
#[tokio::test]
async fn legacy_file_whose_json_is_not_an_object_is_quarantined() {
    let (srv, base) = mock().await;
    let _ = srv;
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    std::fs::create_dir_all(spool.legacy_outbox()).unwrap();
    std::fs::write(
        spool.legacy_outbox().join("session-end-1700000000-3.json"),
        "[]",
    )
    .unwrap();
    let rep = drain(&spool, &base, None, None, &mut |_| {})
        .await
        .unwrap()
        .unwrap();
    assert_eq!((rep.legacy, rep.failed), (0, 1));
    let moved: serde_json::Value = serde_json::from_slice(
        &std::fs::read(spool.failed_dir().join("session-end-1700000000-3.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(moved["failed_reason"], "no_payload", "{moved}");
}

/// 旧脚本取不到会话 id 时写的是 "unknown"：各文件共用一个键会互相覆盖，
/// 转送时改用文件名当键。
#[tokio::test]
async fn legacy_payload_without_a_session_id_gets_a_key_from_its_file_name() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, ResponseTemplate};
    let (srv, base) = mock().await;
    Mock::given(method("POST"))
        .and(path("/api/capture"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(srv)
        .await;
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let content = r#"{"type":"user","timestamp":"2026-12-12T01:00:00.000Z","message":{"content":"old hook row"}}
"#;
    let payload = serde_json::json!({"kind":"transcript","payload":{"machine":"m","project":"p",
        "session_id":"unknown","agent":"claude-code","content":content}});
    std::fs::create_dir_all(spool.legacy_outbox()).unwrap();
    std::fs::write(
        spool.legacy_outbox().join("session-end-1700000000-7.json"),
        payload.to_string(),
    )
    .unwrap();
    drain(&spool, &base, None, None, &mut |_| {})
        .await
        .unwrap()
        .unwrap();
    let reqs = srv.received_requests().await.unwrap();
    let body = serde_json::from_slice::<serde_json::Value>(&reqs[0].body).unwrap();
    assert_eq!(body["payload"]["session_id"], "legacy-1700000000-7-w001");
    srv.verify().await;
}

/// 配了 `[llm.vision]`：投递与 `session ingest` 同一步——图片占位行
/// 后面跟上描述。否则三个采集面写同一批行却内容不同，来回改写。没配时
/// 占位行原样上送。
#[tokio::test]
async fn drain_describes_images_when_vision_is_configured() {
    use crate::cli::commands::session::ingest::VisionCtx;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, ResponseTemplate};
    const PNG_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
    const PNG_SHA: &str = "c414cd0e204de974f73753c7e28d7638e7b3691bb8b1a2bab6b25bb7fed7ce77";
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
        .respond_with(ResponseTemplate::new(200))
        .mount(srv)
        .await;
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let t = tmp.path().join("img.jsonl");
    let line = r#"{"type":"user","timestamp":"2026-12-13T01:00:00.000Z","message":{"content":[{"type":"text","text":"看这张图"},{"type":"image","source":{"type":"base64","media_type":"image/png","data":"{PNG_B64}"}}]}}"#
        .replace("{PNG_B64}", PNG_B64);
    std::fs::write(&t, line).unwrap();
    let content = |req: &wiremock::Request| {
        serde_json::from_slice::<serde_json::Value>(&req.body).unwrap()["payload"]["content"]
            .as_str()
            .unwrap()
            .to_string()
    };

    // 没配 vision：占位行原样上送
    spool.enqueue(&rec(&t, "2026-12-13T01:05:00Z")).unwrap();
    let rep = drain(&spool, &base, None, None, &mut |_| {})
        .await
        .unwrap()
        .unwrap();
    assert_eq!((rep.delivered, rep.failed), (1, 0));
    let reqs = srv.received_requests().await.unwrap();
    let plain = content(&reqs[0]);
    assert!(
        plain.contains("[图片 sha256=") && !plain.contains("一个红色方块"),
        "{plain}"
    );

    // 配了 vision：占位行后面跟上描述，原料落进同一个 imgraw 目录
    spool.enqueue(&rec(&t, "2026-12-13T01:06:00Z")).unwrap();
    let cache = tmp.path().join("imgcache");
    let raw = tmp.path().join("imgraw");
    let vcfg = lingtai_llm::ChatCfg {
        base_url: vision.uri(),
        model: "test-vlm".to_string(),
        ..Default::default()
    };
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
    assert_eq!((rep.delivered, rep.failed), (1, 0));
    let reqs = srv.received_requests().await.unwrap();
    let described = content(&reqs[1]);
    assert!(
        described.contains("] 一个红色方块"),
        "描述接在占位行后面：{described}"
    );
    assert!(
        raw.join(format!("{PNG_SHA}.bin")).is_file(),
        "原料与 session ingest 落同一个目录"
    );
    srv.verify().await;
}

#[tokio::test]
async fn legacy_outbox_payloads_are_delivered_through_the_pipeline() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, ResponseTemplate};
    let (srv, base) = mock().await;
    Mock::given(method("POST"))
        .and(path("/api/capture"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(srv)
        .await;
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let content = format!(
        "{}\n",
        r#"{"type":"user","sessionId":"legacy1","timestamp":"2026-12-12T01:00:00.000Z","message":{"content":"old hook row"}}"#
    );
    let payload = serde_json::json!({"kind":"transcript","payload":{
        "machine":"m","project":"oldproj","session_id":"legacy1","agent":"claude-code","content":content}});
    std::fs::create_dir_all(spool.legacy_outbox()).unwrap();
    std::fs::write(
        spool.legacy_outbox().join("session-end-1700000000-1.json"),
        payload.to_string(),
    )
    .unwrap();
    let rep = drain(&spool, &base, None, None, &mut |_| {})
        .await
        .unwrap()
        .unwrap();
    assert_eq!((rep.legacy, rep.failed, rep.delivered), (1, 0, 0));
    assert_eq!(
        std::fs::read_dir(spool.legacy_outbox()).unwrap().count(),
        0,
        "送达即删"
    );
    let reqs = srv.received_requests().await.unwrap();
    let body = serde_json::from_slice::<serde_json::Value>(&reqs[0].body).unwrap();
    assert_eq!(body["payload"]["session_id"], "legacy1-w001");
    assert_eq!(
        body["payload"]["project"], "oldproj",
        "行里没有 cwd：回落到载荷里的 project"
    );
    assert_eq!(body["payload"]["at"], "2026-12-12T01:00:00.000Z");
    srv.verify().await;
}

#[tokio::test]
async fn second_drainer_exits_without_touching_the_queue() {
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let held = spool.lock().unwrap();
    let (_, base) = mock().await;
    assert!(
        drain(&spool, &base, None, None, &mut |_| {})
            .await
            .unwrap()
            .is_none()
    );
    drop(held);
}

#[tokio::test]
async fn connect_failure_is_transient_and_exhausts_the_backoff() {
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let t = transcript(
        tmp.path(),
        "abc.jsonl",
        &[("2026-12-13T01:00:00.000Z", "hi")],
    );
    spool.enqueue(&rec(&t, "2026-12-13T01:05:00Z")).unwrap();
    // 没人监听的端口：连接被拒 → 瞬时（serve 没起是最常见的一种）
    let base = reqwest::Url::parse("http://127.0.0.1:1").unwrap();
    let mut waits = Vec::new();
    let rep = drain(&spool, &base, None, None, &mut |d| waits.push(d))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(waits.len(), 8, "退避八轮后放弃");
    assert_eq!(
        (rep.delivered, rep.failed, rep.pending),
        (0, 0, 1),
        "留在待发，不挪进 failed"
    );
    assert_eq!(spool.counts().unwrap().1, 0);
}

#[test]
fn read_settled_waits_a_beat_between_attempts() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path().join("t.jsonl");
    std::fs::write(&p, "a\n").unwrap();
    // 投递线程之外有一个「写手」：第一次读之后 100 毫秒才把最后一行落盘。
    // 立刻重读读到的是旧内容；等一拍（500 毫秒）再读就完整了。
    let p2 = p.clone();
    let writer = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        std::fs::write(&p2, "a\nb\n").unwrap();
    });
    let text = read_settled(&p).unwrap();
    writer.join().unwrap();
    assert_eq!(text, "a\nb\n", "等一拍之后读到了写手补上的最后一行");
}

/// 旧版待发文件的两种失败：永久（4xx）挪进 failed/ 并补上原因；瞬时
/// （5xx）文件留在原处等下次触发，不退避。
#[tokio::test]
async fn legacy_failures_are_split_like_pending_records() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, ResponseTemplate};
    let (srv, base) = mock().await;
    Mock::given(method("POST"))
        .and(path("/api/capture"))
        .respond_with(ResponseTemplate::new(503))
        .mount(srv)
        .await;
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let content = r#"{"type":"user","timestamp":"2026-12-12T01:00:00.000Z","message":{"content":"old hook row"}}
"#;
    let payload = |session_id: &str| {
        serde_json::json!({"kind":"transcript","payload":{"machine":"m","project":"oldproj",
            "session_id":session_id,"agent":"claude-code","content":content}})
        .to_string()
    };
    std::fs::create_dir_all(spool.legacy_outbox()).unwrap();
    let name = "session-end-1700000000-1.json";
    std::fs::write(spool.legacy_outbox().join(name), payload("legacy1")).unwrap();

    // 瞬时：不退避，文件不动
    let rep = drain(&spool, &base, None, None, &mut |_| panic!("旧版文件不退避"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!((rep.legacy, rep.failed), (0, 0));
    assert!(
        spool.legacy_outbox().join(name).exists(),
        "瞬时失败：文件留着"
    );

    // 永久：挪进 failed/，原因写在文件里
    srv.reset().await;
    Mock::given(method("POST"))
        .and(path("/api/capture"))
        .respond_with(ResponseTemplate::new(404))
        .mount(srv)
        .await;
    let rep = drain(&spool, &base, None, None, &mut |_| panic!("永久失败不退避"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!((rep.legacy, rep.failed), (0, 1));
    assert!(!spool.legacy_outbox().join(name).exists());
    let moved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(spool.failed_dir().join(name)).unwrap()).unwrap();
    assert_eq!(moved["payload"]["session_id"], "legacy1", "原载荷保留");
    assert_eq!(
        moved["payload"]["content"], "<omitted>",
        "会话原文不进 failed/"
    );
    assert_eq!(moved["failed_reason"], "http 404");
    assert!(moved["failed_at"].as_str().is_some_and(|s| !s.is_empty()));
}

/// 钉住接线：投递用的是「等一拍再重读」的稳定读，不是一次普通读——
/// 会话记录在投递开始后 100 毫秒才补上最后一行，送出去的段里得有它。
#[test]
fn drain_waits_for_a_session_file_that_is_still_being_written() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, ResponseTemplate};
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (srv, base) = rt.block_on(mock());
    rt.block_on(
        Mock::given(method("POST"))
            .and(path("/api/capture"))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(srv),
    );
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let t = transcript(
        tmp.path(),
        "abc.jsonl",
        &[("2026-12-13T01:00:00.000Z", "first line")],
    );
    spool.enqueue(&rec(&t, "2026-12-13T01:05:00Z")).unwrap();
    let p2 = t.clone();
    let writer = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        let line = r#"{"type":"user","cwd":"/w/lingtai","timestamp":"2026-12-13T01:00:30.000Z","message":{"content":"late line"}}
"#;
        std::fs::write(&p2, std::fs::read_to_string(&p2).unwrap() + line).unwrap();
    });
    let rep = rt
        .block_on(drain(&spool, &base, None, None, &mut |_| {}))
        .unwrap()
        .unwrap();
    writer.join().unwrap();
    let reqs = rt.block_on(srv.received_requests()).unwrap();
    let content =
        serde_json::from_slice::<serde_json::Value>(&reqs[0].body).unwrap()["payload"]["content"]
            .as_str()
            .unwrap()
            .to_string();
    rt.block_on(srv.verify());
    assert_eq!(rep.delivered, 1);
    assert!(
        content.contains("late line"),
        "等一拍之后才送，最后一行没丢：{content:?}"
    );
}

/// `detach` 起的子进程自成进程组：hook 进程被按进程组杀也碰不到它。
#[cfg(unix)]
#[test]
fn detached_child_gets_its_own_process_group() {
    let tmp = tempfile::tempdir().unwrap();
    let pid_file = tmp.path().join("pid");
    let mut cmd = std::process::Command::new("/bin/sh");
    cmd.args(["-c", r#"echo $$ > "$1"; exec sleep 30"#, "sh"])
        .arg(&pid_file);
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
    // 进程组号 = 组长的 pid：对「-pid」这一组发 0 号信号，只有它自成
    // 一组时才找得到（不依赖 ps 的列输出）
    let own_group = std::process::Command::new("kill")
        .args(["-0", &format!("-{pid}")])
        .status()
        .unwrap();
    assert!(own_group.success(), "自成进程组，不挂在唤起方那一组");
    std::process::Command::new("kill")
        .args(["-9", &pid])
        .status()
        .unwrap();
    let _ = child.wait();
}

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

/// 同一路径重复登记：新登记整条覆盖旧记录，压缩位取本次登记的——压缩登记
/// 还没投递、会话就结束时，会话结束这次是照常采集的那一回，不带压缩位。
#[test]
fn plain_registration_overwrites_a_pending_compact_one() {
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    // 先压缩、后普通：取后一次（普通）
    let t = tmp.path().join("a.jsonl");
    std::fs::write(&t, "x").unwrap();
    spool
        .enqueue_hook(&rec(&t, "2026-12-16T01:00:00Z"), true)
        .unwrap();
    spool
        .enqueue_hook(&rec(&t, "2026-12-16T02:00:00Z"), false)
        .unwrap();
    let all = spool.pending().unwrap();
    assert_eq!(all.len(), 1, "同一路径是覆盖不是追加");
    assert_eq!(
        all[0].1.enqueued_at, "2026-12-16T02:00:00Z",
        "新登记照常覆盖"
    );
    assert!(
        !all[0].1.compact,
        "压缩位取本次登记的，不继承：会话结束这次不带压缩位"
    );

    // 两次都是普通登记：不会无中生有
    let t2 = tmp.path().join("b.jsonl");
    std::fs::write(&t2, "x").unwrap();
    spool
        .enqueue_hook(&rec(&t2, "2026-12-16T01:00:00Z"), false)
        .unwrap();
    spool
        .enqueue_hook(&rec(&t2, "2026-12-16T02:00:00Z"), false)
        .unwrap();
    let all = spool.pending().unwrap();
    let (_, b) = all.iter().find(|(_, r)| r.transcript_path == t2).unwrap();
    assert!(!b.compact, "普通登记重复仍是普通登记");

    // 先普通、后压缩：取后一次（压缩）
    let t3 = tmp.path().join("c.jsonl");
    std::fs::write(&t3, "x").unwrap();
    spool
        .enqueue_hook(&rec(&t3, "2026-12-16T01:00:00Z"), false)
        .unwrap();
    spool
        .enqueue_hook(&rec(&t3, "2026-12-16T02:00:00Z"), true)
        .unwrap();
    let all = spool.pending().unwrap();
    let (_, c) = all.iter().find(|(_, r)| r.transcript_path == t3).unwrap();
    assert!(c.compact, "后一次是压缩登记，就是压缩登记");
}

// ---- 压缩边界登记的投递 ----

/// 压缩登记：每一段的请求体都带 `compact: true`；投递出队之后再登记是
/// 新的一条、不带压缩位（唤醒已经发生过了）。
#[tokio::test]
async fn compact_record_carries_the_compact_key_on_every_segment() {
    use wiremock::matchers::{body_partial_json, method, path};
    use wiremock::{Mock, ResponseTemplate};
    let (srv, base) = mock().await;
    Mock::given(method("POST"))
        .and(path("/api/capture"))
        .and(body_partial_json(
            serde_json::json!({"payload": {"compact": true}}),
        ))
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
    spool
        .enqueue_hook(&rec(&t, "2026-12-16T03:05:00Z"), true)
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
    spool
        .enqueue_hook(&rec(&t, "2026-12-16T04:00:00Z"), false)
        .unwrap();
    let all = spool.pending().unwrap();
    assert_eq!(all.len(), 1);
    assert!(!all[0].1.compact, "出队之后的登记是新的一条");
}

/// 图片描述栈的测试装配：带一张图的会话文件 + 指向桩端点的 vision 配置。
/// 返回（会话文件路径, VisionCfg, 缓存目录, 原料目录）。
fn one_image_session(
    dir: &Path,
    vision: &wiremock::MockServer,
) -> (PathBuf, lingtai_llm::ChatCfg, PathBuf, PathBuf) {
    let t = image_session(dir, "img.jsonl", &[PNG_RED]);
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
/// 待发、不计送达，failed/ 里的旧失败提示也留着（这次什么都没送出）。占位行
/// 换成描述会改变同一段内容，结束那次会被判成改写。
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
    // 上一次登记留下的失败提示：这次什么都没送出，它该原样留着（还得由 doctor 报）
    let mut old = rec(&t, "2026-12-16T01:04:00Z");
    old.failed_reason = Some("http 404".into());
    old.failed_at = Some("2026-12-16T01:04:30Z".into());
    std::fs::create_dir_all(spool.failed_dir()).unwrap();
    std::fs::write(
        spool.failed_dir().join(record_name(&t)),
        serde_json::to_vec(&old).unwrap(),
    )
    .unwrap();
    spool
        .enqueue_hook(&rec(&t, "2026-12-16T01:05:00Z"), true)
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
        &now_rfc3339,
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
    assert!(
        spool.failed_dir().join(record_name(&t)).exists(),
        "这次什么都没送出：failed/ 里的旧失败提示原样留着"
    );
}

/// 压缩登记还没出队时会话结束再登记：新登记不带压缩位，图片模型报错时照常
/// 带占位行投递——这是该会话唯一一次采集，不能被压缩守卫丢掉。
#[tokio::test]
async fn plain_registration_after_a_pending_compact_one_is_delivered_with_placeholders() {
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
    spool
        .enqueue_hook(&rec(&t, "2026-12-16T01:05:00Z"), true)
        .unwrap();
    spool
        .enqueue_hook(&rec(&t, "2026-12-16T01:20:00Z"), false)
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
        &now_rfc3339,
        &mut |_| {},
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(
        (rep.delivered, rep.segments, rep.failed, rep.pending),
        (1, 1, 0, 0),
        "会话结束的登记照常送达"
    );
    let reqs = srv.received_requests().await.unwrap();
    assert_eq!(reqs.len(), 1, "队列里只有一条记录，只发一个请求");
    let payload =
        serde_json::from_slice::<serde_json::Value>(&reqs[0].body).unwrap()["payload"].clone();
    assert!(
        payload.get("compact").is_none(),
        "会话结束的登记不带压缩键：{payload}"
    );
    let content = payload["content"].as_str().unwrap();
    assert!(
        content.contains("[图片 sha256="),
        "没描述成的图留着占位行照常上送：{content}"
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
    spool
        .enqueue_hook(&rec(&t, "2026-12-16T01:05:00Z"), true)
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
        &now_rfc3339,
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
async fn compact_records_with_fully_described_images_is_delivered() {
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
        .and(body_partial_json(
            serde_json::json!({"payload": {"compact": true}}),
        ))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(srv)
        .await;
    let tmp = tempfile::tempdir().unwrap();
    let spool = Spool::new(tmp.path().join("spool"));
    let (t, vcfg, cache, raw) = one_image_session(tmp.path(), vision);
    spool
        .enqueue_hook(&rec(&t, "2026-12-16T01:05:00Z"), true)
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
    let content: String =
        serde_json::from_slice::<serde_json::Value>(&reqs[0].body).unwrap()["payload"]["content"]
            .as_str()
            .unwrap()
            .to_string();
    assert!(
        content.contains("] 一个红色方块"),
        "描述接在占位行后面：{content}"
    );
    srv.verify().await;
}
