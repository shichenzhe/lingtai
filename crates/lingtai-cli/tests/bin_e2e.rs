//! 子进程 e2e（fix-wave F1a/F2 + M4-C1）：用真实 `lingtai` 二进制复现
//! 评审缺陷路径与真实信号语义。
//!
//! - F1a：serve 存活（持 tantivy 索引锁）时 `lingtai export` 仍可用且不触碰索引；
//! - F2：gateway_bind 端口被占时 `lingtai local` 不退出，stdio MCP 握手照常完成；
//! - M4-C1：serve 收 SIGTERM 后优雅退出——在途慢请求（半发送头）被排空
//!   服务完成为 200，进程退出码 0；
//! - M6-B3：排空期内第二个 SIGINT/SIGTERM → warn 一句 + 立即退出（真进程
//!   双信号，退出码 0）。

use std::process::Stdio;
use std::time::Duration;

use lingtai_core::Lingtai;
use lingtai_core::model::{MemoryStatus, MemoryType, NewMemory};

fn nm(body: &str) -> NewMemory {
    NewMemory {
        type_: MemoryType::Semantic,
        scope: "personal:hjx".into(),
        title: Some("回归".into()),
        body: body.into(),
        confidence: 0.9,
        status: MemoryStatus::Active,
        tags: vec![],
        sources: vec![],
    }
}

/// F1a 回归：export 只读底账库，不得开整个 Lingtai 门面。
/// 旧实现经门面开索引 → 与运行中的 serve 抢 tantivy writer 锁 → 被误判为
/// “缓存损坏”而清空 index/（拆掉 serve 的索引）；锁错误改为硬失败后，旧实现
/// 则直接 export 失败。两种行为都不对：锁被占时 export 必须照常产出。
#[tokio::test]
async fn export_works_while_index_lock_held() {
    let dir = tempfile::tempdir().unwrap();
    // 模拟 serve：打开 Lingtai 并保持存活（持有 tantivy writer 锁）
    let lt = Lingtai::open(dir.path()).unwrap();
    let m = lt.add(nm("export 不得触碰运行中实例的索引")).await.unwrap();

    let out = tempfile::tempdir().unwrap();
    let st = std::process::Command::new(env!("CARGO_BIN_EXE_lingtai"))
        .args(["export", "--data-dir"])
        .arg(dir.path())
        .args(["--out"])
        .arg(out.path())
        .output()
        .expect("spawn lingtai export");
    assert!(
        st.status.success(),
        "export 应只读底账、不碰索引锁；stderr={}",
        String::from_utf8_lossy(&st.stderr)
    );

    // 导出内容正确（直读 SQLite，不经 REST）
    let f = out
        .path()
        .join("personal/hjx/memories")
        .join(format!("{}.md", m.id));
    assert!(f.exists(), "导出应包含 {}.md", m.id);
    // 运行中实例的索引目录未被清空
    assert!(dir.path().join("index/meta.json").exists());
}

/// T4-M1 回归：数据目录没有 `lingtai.db` 时（如 PG 后端的 data_dir，或任意
/// 未初始化目录）`lingtai export` 必须**报错退出**——不得静默新建空库导出
/// 空树（R-M3-10：`lingtai export` 是 sqlite 专属，PG 逃生舱 = pg_dump 快照）。
#[test]
fn export_fails_fast_on_missing_sqlite_db() {
    let dir = tempfile::tempdir().unwrap(); // 空数据目录：无 lingtai.db
    let out = tempfile::tempdir().unwrap();
    let out_path = out.path().join("export"); // 尚不存在的导出目录
    let st = std::process::Command::new(env!("CARGO_BIN_EXE_lingtai"))
        .args(["export", "--data-dir"])
        .arg(dir.path())
        .args(["--out"])
        .arg(&out_path)
        .output()
        .expect("spawn lingtai export");
    let stderr = String::from_utf8_lossy(&st.stderr);
    assert!(
        !st.status.success(),
        "缺 lingtai.db 应报错退出而非导出空树；stderr: {stderr}"
    );
    assert!(
        stderr.contains("不是 sqlite 后端库或未初始化"),
        "报错应指明目录形态：{stderr}"
    );
    assert!(
        stderr.contains("pg_dump"),
        "报错应指引 PG 逃生舱 pg_dump：{stderr}"
    );
    // 零残留：不得静默新建 lingtai.db，也不得创建导出目录
    assert!(
        !dir.path().join("lingtai.db").exists(),
        "export 不得静默新建空 lingtai.db"
    );
    assert!(!out_path.exists(), "报错退出不得留下导出目录");
}

/// F2 回归：gateway_bind 端口被占（本机已有另一 local 实例）时，
/// `lingtai local` 不得整体退出——stdio MCP server 应照常完成 initialize
/// 握手；stdio 结束（stdin EOF）时进程仍以 0 退出。
#[tokio::test]
async fn local_stdio_handshake_survives_busy_gateway_port() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    // 占住 gateway 端口，模拟另一实例已在监听
    let hold = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = hold.local_addr().unwrap().port();

    let cfg_dir = tempfile::tempdir().unwrap();
    let cfg = cfg_dir.path().join("lingtai.toml");
    std::fs::write(
        &cfg,
        format!(
            "[client]\nserver_url = \"http://127.0.0.1:9\"\ngateway_bind = \"127.0.0.1:{port}\"\n"
        ),
    )
    .unwrap();
    let stderr_path = cfg_dir.path().join("stderr.log");
    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_lingtai"))
        .args(["local", "--config"])
        .arg(&cfg)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(std::fs::File::create(&stderr_path).unwrap())
        .spawn()
        .expect("spawn lingtai local");

    // 喂一行 initialize；端口被占时进程必须仍活着并完成 stdio 握手
    let mut stdin = child.stdin.take().unwrap();
    stdin
        .write_all(
            b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":\
               {\"protocolVersion\":\"2025-03-26\",\"capabilities\":{},\
                \"clientInfo\":{\"name\":\"bin-e2e\",\"version\":\"0\"}}}\n",
        )
        .await
        .unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    let n = tokio::time::timeout(Duration::from_secs(20), reader.read_line(&mut line))
        .await
        .expect("等待 initialize 响应超时")
        .expect("读 stdout 失败");
    assert!(n > 0, "stdout 不应 EOF：local 因端口占用退出了整个进程");
    assert!(
        line.contains("lingtai"),
        "initialize 响应应含 serverInfo: {line}"
    );

    // 补发 notifications/initialized 完成握手（缺它时 stdin EOF 会被 rmcp
    // 判为会话中断，exit 1——见 README 人工清单第 1 项）
    stdin
        .write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n")
        .await
        .unwrap();

    // stdio 结束 → 进程结束，退出码 0
    drop(stdin);
    let status = tokio::time::timeout(Duration::from_secs(20), child.wait())
        .await
        .expect("等待进程退出超时")
        .expect("wait 失败");
    assert!(
        status.success(),
        "stdin EOF 后应干净退出 0，实际 {status:?}"
    );

    // 服务端应留有降级告警（仅 stdio 模式运行）
    let stderr = std::fs::read_to_string(&stderr_path).unwrap();
    assert!(
        stderr.contains("stdio-only"),
        "bind 失败应有降级告警，stderr: {stderr}"
    );
}

// ---- M4-C1：serve 优雅退出（SIGTERM → 排空在途请求 → 退出码 0）----

/// M4-C1 回归：真进程 + 真信号。在途慢请求 = 只发送了一半请求头的连接
/// （服务端视角请求未完成、连接非空闲）——SIGTERM 后旧实现（默认信号
/// 处理 = 立即死）会直接断连退出 143；优雅退出须（1）信号后进程仍存活
/// 排空，（2）补完请求头后该请求仍被服务完成（HTTP 200），（3）排空
/// 完毕进程以退出码 0 退出。启动日志应带优雅退出提示行。
#[tokio::test]
async fn serve_sigterm_graceful_shutdown_drains_inflight_request() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    // 空闲端口（bind :0 取号后释放，racy 窗口对本测试可接受）
    let port = {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        l.local_addr().unwrap().port()
    };
    let data_dir = tempfile::tempdir().unwrap();
    let cfg_dir = tempfile::tempdir().unwrap();
    let cfg = cfg_dir.path().join("serve.toml");
    std::fs::write(
        &cfg,
        format!(
            "[server]\nbind = \"127.0.0.1:{port}\"\n\n[storage]\ndata_dir = \"{}\"\n\n\
             [backup]\nstrategy = \"snapshot\"\ninterval_secs = 3600\nkeep = 2\n",
            data_dir.path().display()
        ),
    )
    .unwrap();
    let stderr_path = cfg_dir.path().join("serve.log");
    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_lingtai"))
        .args(["-l", "info", "serve", "--config"])
        .arg(&cfg)
        .stderr(std::fs::File::create(&stderr_path).unwrap())
        .spawn()
        .expect("spawn lingtai serve");

    // 就绪：/api/index 给 200（也证明信号处理器随 serve 一同就位）
    let mut ready = false;
    for _ in 0..100 {
        if let Ok(Ok(r)) = tokio::time::timeout(Duration::from_secs(2), async {
            reqwest::get(format!("http://127.0.0.1:{port}/api/index")).await
        })
        .await
        {
            if r.status().as_u16() == 200 {
                ready = true;
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert!(ready, "serve 20s 内未就绪；日志：{}", {
        std::fs::read_to_string(&stderr_path).unwrap_or_default()
    });

    // 回归（实现首版缺陷：排空超时误罩整个 serve future——无信号也会在
    // 10s 处被当"排空超时"强退）：跨过排空窗口时长后进程必须仍存活且
    // 照常服务（排空计时只能在信号到达后开始）
    tokio::time::sleep(Duration::from_secs(11)).await;
    assert!(
        child.try_wait().unwrap().is_none(),
        "无信号时 serve 不得在排空窗口时长处自行退出；日志：{}",
        { std::fs::read_to_string(&stderr_path).unwrap_or_default() }
    );
    let r = reqwest::get(format!("http://127.0.0.1:{port}/api/index"))
        .await
        .expect("跨过 10s 后 serve 应照常服务");
    assert_eq!(r.status().as_u16(), 200);

    // 在途慢请求：只发一半请求头（无终止空行），服务端请求不完整、连接在途
    let mut slow = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("connect slow request");
    slow.write_all(
        format!(
            "GET /api/index?scope=personal:default&max_lines=1 HTTP/1.1\r\n\
             Host: 127.0.0.1:{port}\r\nConnection: close\r\n"
        )
        .as_bytes(),
    )
    .await
    .unwrap();

    // SIGTERM（真实信号；进程收到的就是 serve 将来部署时 systemd/脚本发的那个）
    let kill = std::process::Command::new("kill")
        .arg("-TERM")
        .arg(child.id().expect("child pid").to_string())
        .status()
        .expect("kill -TERM");
    assert!(kill.success(), "kill -TERM 应成功发出");

    // （1）信号后 800ms 进程仍存活：正在排空（旧实现此时已死于默认 SIGTERM）
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert!(
        child.try_wait().unwrap().is_none(),
        "SIGTERM 后在途请求未排空前进程不得退出；日志：{}",
        { std::fs::read_to_string(&stderr_path).unwrap_or_default() }
    );

    // （2）补完请求头 → 该在途请求仍被服务完成（200，读至连接关闭）
    slow.write_all(b"\r\n").await.unwrap();
    let mut resp = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), slow.read_to_end(&mut resp))
        .await
        .expect("在途请求 10s 内未完成（未排空即被强退？）")
        .expect("读在途请求响应失败");
    let resp = String::from_utf8_lossy(&resp);
    assert!(
        resp.starts_with("HTTP/1.1 200"),
        "在途慢请求应被排空服务为 200，实际：{}",
        resp.lines().next().unwrap_or("")
    );

    // （3）排空完毕 → 进程自行退出，退出码 0
    let status = tokio::time::timeout(Duration::from_secs(10), child.wait())
        .await
        .expect("排空完成后进程 10s 内未退出")
        .expect("wait 失败");
    assert!(
        status.success(),
        "SIGTERM 优雅退出应为退出码 0，实际 {status:?}"
    );

    // 启动日志提示行（M4-C1 交付物之一）
    let log = std::fs::read_to_string(&stderr_path).unwrap();
    assert!(
        log.contains("graceful shutdown armed"),
        "启动日志应有优雅退出提示行：{log}"
    );
}

/// M6-B3 回归：真进程双信号。半发送请求头持住排空窗口（请求不完成 →
/// 排空不结束）→ SIGINT（首击：开始排空，进程存活）→ SIGTERM（第二击：
/// warn 一句 + **立即**退出，远早于 10s 排空超时），退出码 0（与排空
/// 超时强退同口径）。首击/二击用不同信号种类，覆盖两个已注册流。
#[tokio::test]
async fn serve_second_signal_exits_immediately_during_drain() {
    use tokio::io::AsyncWriteExt;

    // 空闲端口（bind :0 取号后释放，racy 窗口对本测试可接受）
    let port = {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        l.local_addr().unwrap().port()
    };
    let data_dir = tempfile::tempdir().unwrap();
    let cfg_dir = tempfile::tempdir().unwrap();
    let cfg = cfg_dir.path().join("serve.toml");
    std::fs::write(
        &cfg,
        format!(
            "[server]\nbind = \"127.0.0.1:{port}\"\n\n[storage]\ndata_dir = \"{}\"\n\n\
             [backup]\nstrategy = \"snapshot\"\ninterval_secs = 3600\nkeep = 2\n",
            data_dir.path().display()
        ),
    )
    .unwrap();
    let stderr_path = cfg_dir.path().join("serve.log");
    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_lingtai"))
        .args(["-l", "info", "serve", "--config"])
        .arg(&cfg)
        .stderr(std::fs::File::create(&stderr_path).unwrap())
        .spawn()
        .expect("spawn lingtai serve");

    // 就绪探测（/api/index 200）
    let mut ready = false;
    for _ in 0..100 {
        if let Ok(Ok(r)) = tokio::time::timeout(Duration::from_secs(2), async {
            reqwest::get(format!("http://127.0.0.1:{port}/api/index")).await
        })
        .await
        {
            if r.status().as_u16() == 200 {
                ready = true;
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert!(ready, "serve 20s 内未就绪；日志：{}", {
        std::fs::read_to_string(&stderr_path).unwrap_or_default()
    });

    // 在途慢请求：只发一半请求头（无终止空行）→ 请求不完整、排空不结束
    let mut slow = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("connect slow request");
    slow.write_all(
        format!(
            "GET /api/index?scope=personal:default&max_lines=1 HTTP/1.1\r\n\
             Host: 127.0.0.1:{port}\r\nConnection: close\r\n"
        )
        .as_bytes(),
    )
    .await
    .unwrap();

    // 首击 SIGINT：开始排空——300ms 后进程必须仍在（在途请求未完成）
    let kill = std::process::Command::new("kill")
        .arg("-INT")
        .arg(child.id().expect("child pid").to_string())
        .status()
        .expect("kill -INT");
    assert!(kill.success(), "kill -INT 应成功发出");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        child.try_wait().unwrap().is_none(),
        "首击后仍在排空（在途请求未完成），进程不得退出；日志：{}",
        { std::fs::read_to_string(&stderr_path).unwrap_or_default() }
    );

    // 第二击 SIGTERM：立即退出（若机制缺失，进程要等满 10s 排空超时——
    // 5s 上限即可判别），退出码 0
    let kill = std::process::Command::new("kill")
        .arg("-TERM")
        .arg(child.id().expect("child pid").to_string())
        .status()
        .expect("kill -TERM");
    assert!(kill.success(), "kill -TERM 应成功发出");
    let started = std::time::Instant::now();
    let status = tokio::time::timeout(Duration::from_secs(5), child.wait())
        .await
        .expect("第二信号后 5s 内未退出（仍要等满 10s 排空超时？）")
        .expect("wait 失败");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "第二信号应立即退出，实际等了 {:?}",
        started.elapsed()
    );
    assert!(
        status.success(),
        "第二信号立即退出应为退出码 0（与排空超时强退同口径），实际 {status:?}"
    );

    // 日志：首击排空行 + 第二击 warn 行
    let log = std::fs::read_to_string(&stderr_path).unwrap();
    assert!(
        log.contains("received SIGINT, draining"),
        "首击应有排空日志：{log}"
    );
    assert!(
        log.contains("second SIGINT/SIGTERM during drain"),
        "第二击应有立即退出 warn：{log}"
    );
}
