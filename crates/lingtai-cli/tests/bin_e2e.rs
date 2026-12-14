//! 子进程 e2e（fix-wave F1a/F2 + M4-C1）：用真实 `lingtai` 二进制复现
//! 评审缺陷路径与真实信号语义。
//!
//! - F1a：serve 存活（持 tantivy 索引锁）时 `lingtai memory export` 仍可用且不触碰索引；
//! - F2：gateway_bind 端口被占时 `lingtai local` 不退出，stdio MCP 握手照常完成；
//! - M4-C1：serve 收 SIGTERM 后优雅退出——在途慢请求（半发送头）被排空
//!   服务完成为 200，进程退出码 0；
//! - M6-B3：排空期内第二个 SIGINT/SIGTERM → warn 一句 + 立即退出（真进程
//!   双信号，退出码 0）；
//! - M49（spec §6）：api + worker 双进程同库 e2e——worker 持锁起 / api
//!   无守卫并存（LINGTAI_ROLE env 覆盖 toml 同验）/ api 写入落库 /
//!   第二 worker fail-fast / worker 停后 api 读面独立（PG 容器依赖，
//!   skip-warn 降级）；
//! - M50（Task 9）：LDAP 真库全链 e2e——真 openldap 容器 + real-serve
//!   （sqlite tempdir + [auth.ldap] 直绑）+ 真 `lingtai login` 子进程
//!   （LINGTAI_PASSWORD 非交互）：退出码 0 / auth_token 落盘 / token 调
//!   /api/search 200 / 底账 JIT 建号行与 user.ldap_login、
//!   user.token_issued 审计事件（容器未起 skip-warn 降级）；
//! - M54（Task 2）：TTL 全链 e2e——进程内真 serve（MockVerifier 注入，
//!   TTL 语义与验证器实现无关）+ 真 `lingtai login --ttl-secs 60` 子进程：
//!   窗口内 /api/search 200 → 直连 sqlite 把该行 expires_at 改过去时 →
//!   同 token 401（v17 认证过滤生效）。

use std::process::Stdio;
use std::time::Duration;

use lingtai_memory::Lingtai;
use lingtai_types::model::{MemoryStatus, MemoryType, NewMemory};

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
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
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
        .args(["memory", "export", "--data-dir"])
        .arg(dir.path())
        .args(["--out"])
        .arg(out.path())
        .output()
        .expect("spawn lingtai memory export");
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
/// 未初始化目录）`lingtai memory export` 必须**报错退出**——不得静默新建空库导出
/// 空树（R-M3-10：`lingtai memory export` 是 sqlite 专属，PG 逃生舱 = pg_dump 快照）。
#[test]
fn export_fails_fast_on_missing_sqlite_db() {
    let dir = tempfile::tempdir().unwrap(); // 空数据目录：无 lingtai.db
    let out = tempfile::tempdir().unwrap();
    let out_path = out.path().join("export"); // 尚不存在的导出目录
    let st = std::process::Command::new(env!("CARGO_BIN_EXE_lingtai"))
        .args(["memory", "export", "--data-dir"])
        .arg(dir.path())
        .args(["--out"])
        .arg(&out_path)
        .output()
        .expect("spawn lingtai memory export");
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
    // 网关 stdio 面的能力位随缺省：只有 tools——原生 skills / resources 不广告
    let init: serde_json::Value =
        serde_json::from_str(line.trim()).expect("initialize 响应是单行 JSON");
    let caps = &init["result"]["capabilities"];
    assert!(caps.get("tools").is_some(), "tools 能力位须在场：{line}");
    assert!(
        caps.get("resources").is_none(),
        "网关 stdio 面不得广告 resources（原生 skills 随缺省关）：{line}"
    );
    assert!(
        caps.get("extensions")
            .and_then(|e| e.get("io.modelcontextprotocol/skills"))
            .is_none(),
        "网关 stdio 面不得广告 skills 扩展位：{line}"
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
            && r.status().as_u16() == 200
        {
            ready = true;
            break;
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
            && r.status().as_u16() == 200
        {
            ready = true;
            break;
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

// ---- M49（spec §6）：集群角色双进程 e2e（api + worker 同库）----

/// 就绪探测：/api/index 给 200（与 M4-C1 / M6-B3 同一口径——api 与
/// worker 两角色都起完整 HTTP 面）。20s 内未就绪返回 false。
async fn wait_serve_ready(port: u16) -> bool {
    for _ in 0..100 {
        if let Ok(Ok(r)) = tokio::time::timeout(Duration::from_secs(2), async {
            reqwest::get(format!("http://127.0.0.1:{port}/api/index")).await
        })
        .await
            && r.status().as_u16() == 200
        {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    false
}

/// 空闲端口取号（bind :0 后释放；racy 窗口对本文件用例可接受——既有先例）。
async fn free_port() -> u16 {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    l.local_addr().unwrap().port()
}

/// 进程清理守卫：断言失败（panic 展开）也先杀子进程，不泄漏常驻 serve。
struct KillOnDrop(tokio::process::Child);
impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = self.0.start_kill();
    }
}

/// M49（spec §6）集群双进程行为锁定：api + worker 同库——
/// ① worker 持锁起（守卫行 + 调度分派证据），api 不持锁可并存
///    （toml 写 worker + `LINGTAI_ROLE=api` 覆盖：env 优先级若失守，
///    api 会去抢守卫而 fail-fast，起不来即红）；
/// ② api 写入落共享库（REST save 恒落 pending，M30 政策——直查 PG 证实）；
/// ③ 第二 worker fail-fast（守卫互斥 = 一库一调度器持有者）；
/// ④ worker 停（SIGTERM 优雅退出）后 api 读面独立存活，检索命中 ② 的写入。
/// 独立临时库自建自清理（沿 lingtai-server 工厂 PG 用例建库先例：admin 连
/// base 库 DROP IF EXISTS FORCE + CREATE，空库由 connect 自建扩展与迁移）；
/// 容器未起（DSN 未设）skip-warn 不挂。固定库名令上轮失败残留自愈（下次
/// 运行开头 DROP 清场）。
#[tokio::test]
async fn cluster_roles_two_process_e2e() {
    let Ok(base_dsn) = std::env::var("LINGTAI_TEST_PGSEARCH_DSN") else {
        eprintln!("skip-warn: LINGTAI_TEST_PGSEARCH_DSN 未设置，集群双进程 e2e 跳过");
        return;
    };
    // 独立临时库：lingtai_test 是全量共享库（他线亦可能动），e2e 自建
    // lingtai_test_m49e 杜绝互踩（全量测试排队执行的仓库铁则内无并行面）。
    let admin = sqlx::PgPool::connect(&base_dsn).await.unwrap();
    let db = "lingtai_test_m49e";
    sqlx::query(&format!("DROP DATABASE IF EXISTS {db} WITH (FORCE)"))
        .execute(&admin)
        .await
        .unwrap();
    sqlx::query(&format!("CREATE DATABASE {db}"))
        .execute(&admin)
        .await
        .unwrap();
    let dsn = base_dsn
        .rsplit_once('/')
        .map(|(prefix, _)| format!("{prefix}/{db}"))
        .expect("LINGTAI_TEST_PGSEARCH_DSN 非 URL 形");

    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().display().to_string();
    // 三个临时 toml（同库同 DSN，端口各异）：worker / api / 第二 worker。
    // dream 调度关断（schedule_secs = 0）不污染断言——其关闭 info 行恰是
    // 调度分派证据（api 副本零后台任务，不得出现）；backup 拉长间隔
    // （worker 启动即打首份快照，api 不跑备份循环）。
    let cfg_toml = |role: &str, port: u16| {
        format!(
            "[server]\nrole = \"{role}\"\nbind = \"127.0.0.1:{port}\"\n\n\
             [storage]\nbackend = \"postgres\"\ndata_dir = \"{data_dir}\"\n\n\
             [storage.postgres]\ndsn = \"{dsn}\"\nmax_pool = 4\n\n\
             [dream]\nschedule_secs = 0\n\n\
             [backup]\nstrategy = \"snapshot\"\ninterval_secs = 3600\nkeep = 2\n"
        )
    };
    let (w1_port, api_port, w2_port) = (free_port().await, free_port().await, free_port().await);
    let w1_cfg = dir.path().join("w1.toml");
    std::fs::write(&w1_cfg, cfg_toml("worker", w1_port)).unwrap();
    let w1_log = dir.path().join("w1.log");
    let mut worker = KillOnDrop(
        tokio::process::Command::new(env!("CARGO_BIN_EXE_lingtai"))
            .args(["-l", "info", "serve", "--config"])
            .arg(&w1_cfg)
            .stderr(std::fs::File::create(&w1_log).unwrap())
            .spawn()
            .expect("spawn worker"),
    );
    // ① worker 持锁起（调度器持有者）
    if !wait_serve_ready(w1_port).await {
        panic!(
            "worker 20s 内未就绪；日志：{}",
            std::fs::read_to_string(&w1_log).unwrap_or_default()
        );
    }
    let w1_logs = std::fs::read_to_string(&w1_log).unwrap_or_default();
    assert!(
        w1_logs.contains("advisory lock acquired") && w1_logs.contains("role=worker"),
        "worker 启动日志应有持锁行（M49 spec §2）：{w1_logs}"
    );
    assert!(
        w1_logs.contains("dream 调度关闭"),
        "worker 应走调度分派路径（schedule_secs=0 的关闭 info 行即证据）：{w1_logs}"
    );

    // ② api 副本起并存（不持锁不报错）。toml 故意写 worker：LINGTAI_ROLE
    // env 覆盖若失守，本进程会去抢守卫而 fail-fast（端口永不动即红）。
    let a1_cfg = dir.path().join("a1.toml");
    std::fs::write(&a1_cfg, cfg_toml("worker", api_port)).unwrap();
    let a1_log = dir.path().join("a1.log");
    let mut api = KillOnDrop(
        tokio::process::Command::new(env!("CARGO_BIN_EXE_lingtai"))
            .args(["-l", "info", "serve", "--config"])
            .arg(&a1_cfg)
            .env("LINGTAI_ROLE", "api")
            .stderr(std::fs::File::create(&a1_log).unwrap())
            .spawn()
            .expect("spawn api"),
    );
    if !wait_serve_ready(api_port).await {
        panic!(
            "api 副本应不持锁与 worker 并存（LINGTAI_ROLE 覆盖 toml）；日志：{}",
            std::fs::read_to_string(&a1_log).unwrap_or_default()
        );
    }
    let a1_logs = std::fs::read_to_string(&a1_log).unwrap_or_default();
    assert!(
        a1_logs.contains("lingtai-server api 副本"),
        "api 启动日志应有无守卫行：{a1_logs}"
    );
    assert!(
        !a1_logs.contains("advisory lock acquired"),
        "api 副本不得持锁：{a1_logs}"
    );
    assert!(
        !a1_logs.contains("dream 调度关闭"),
        "api 副本零后台任务，不得 spawn dream 调度器：{a1_logs}"
    );

    // api 写入落库（REST save 恒落 pending，M30 政策）；stdout 末行纯 ULID
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_lingtai"))
        .env("LINGTAI_URL", format!("http://127.0.0.1:{api_port}"))
        .args([
            "memory",
            "add",
            "M49 双进程 e2e 标记",
            "--type",
            "semantic",
            "--title",
            "m49-e2e",
            "--tags",
            "m49",
        ])
        .output()
        .expect("spawn lingtai memory add");
    assert!(
        out.status.success(),
        "api memory add 应成功：{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let save_out = String::from_utf8_lossy(&out.stdout);
    let id = save_out
        .split_whitespace()
        .last()
        .unwrap_or_default()
        .to_string();
    assert!(
        !id.is_empty(),
        "memory add 末行应打印新记忆 ULID：{save_out}"
    );
    // 直查 PG 共享库：写入真实落库且恒 pending（worker 持锁不碍 api 写）
    let pool = sqlx::PgPool::connect(&dsn).await.unwrap();
    let (status, title): (String, String) =
        sqlx::query_as("SELECT status, coalesce(title, '') FROM memories WHERE id = $1")
            .bind(&id)
            .fetch_one(&pool)
            .await
            .expect("api 写入应落共享库 memories 表");
    // R-B15-2：无鉴权部署缺省注入 auto-approve（自报 confidence ≥0.5
    // 自动批）——直查落库即 active；恒 pending 旧义仅存于有鉴权形态
    assert_eq!(
        status, "active",
        "无鉴权 REST save 自动批（R-B15-2）：{status}"
    );
    assert_eq!(title, "m49-e2e", "title 应原样落库：{title}");

    // ③ 第二 worker fail-fast（守卫互斥，退出码非 0 + 报错文案）。互斥若
    // 失守 w2 会常驻服务——wait 加 30s 超时防挂死（fail 而非 hang）。
    let w2_cfg = dir.path().join("w2.toml");
    std::fs::write(&w2_cfg, cfg_toml("worker", w2_port)).unwrap();
    let w2 = tokio::process::Command::new(env!("CARGO_BIN_EXE_lingtai"))
        .args(["serve", "--config"])
        .arg(&w2_cfg)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn 第二 worker");
    let w2out = tokio::time::timeout(Duration::from_secs(30), w2.wait_with_output())
        .await
        .expect("第二 worker 30s 内未退出（互斥失守则会常驻服务）")
        .expect("wait 第二 worker 失败");
    assert!(
        !w2out.status.success(),
        "第二 worker 必须 fail-fast（一库一调度器持有者），实际 {:?}",
        w2out.status
    );
    let err = String::from_utf8_lossy(&w2out.stderr);
    assert!(
        err.contains("调度器持有者") || err.contains("advisory"),
        "报错应明示守卫互斥：{err}"
    );

    // ④ worker 停（SIGTERM 优雅退出），api 读面仍独立服务——检索命中 ②
    // 写入的记忆（pending 属检索缺省可见集 active|pending）
    let kill = std::process::Command::new("kill")
        .arg("-TERM")
        .arg(worker.0.id().expect("worker pid").to_string())
        .status()
        .expect("kill -TERM worker");
    assert!(kill.success(), "kill -TERM 应成功发出");
    let wstat = tokio::time::timeout(Duration::from_secs(15), worker.0.wait())
        .await
        .expect("worker 15s 内未退出")
        .expect("wait worker 失败");
    assert!(wstat.success(), "worker 优雅退出应为 0，实际 {wstat:?}");
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_lingtai"))
        .env("LINGTAI_URL", format!("http://127.0.0.1:{api_port}"))
        .args(["memory", "search", "m49-e2e"])
        .output()
        .expect("spawn lingtai memory search");
    assert!(
        out.status.success(),
        "worker 停后 api 应继续服务（读面独立）：{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let hits = String::from_utf8_lossy(&out.stdout);
    assert!(
        hits.contains(&id),
        "api 检索应命中 ② 写入的记忆 {id}：{hits}"
    );

    // spec §6 矩阵收口：api 副本 /api/stats dream 段恒六键：accept-m7
    // 冻结口径 encode/audit/upgrade/merge/decay/quality（audit / decay /
    // quality 三键已退役、恒 null）；api 只读共享库——键形不变，该级未
    // 跑过则值为 null
    let stats: serde_json::Value = reqwest::get(format!("http://127.0.0.1:{api_port}/api/stats"))
        .await
        .expect("worker 停后 api 应继续服务 /api/stats")
        .json()
        .await
        .expect("/api/stats 应返回 JSON");
    let mut dream_keys: Vec<&str> = stats["dream"]
        .as_object()
        .expect("/api/stats dream 段应为对象")
        .keys()
        .map(|k| k.as_str())
        .collect();
    dream_keys.sort_unstable();
    assert_eq!(
        dream_keys,
        vec!["audit", "decay", "encode", "merge", "quality", "upgrade"],
        "dream 段恒六键（accept-m7 冻结口径 + 2026-12-08 quality additive 键）：{stats}"
    );

    // 清理：api 进程 + 连接池 + 临时库（DROP FORCE 掐断残余连接；临时目录
    // 由 tempdir Drop 自动回收）
    let _ = api.0.kill().await;
    let _ = api.0.wait().await;
    pool.close().await;
    sqlx::query(&format!("DROP DATABASE IF EXISTS {db} WITH (FORCE)"))
        .execute(&admin)
        .await
        .unwrap();
    admin.close().await;
}

// ---- M50（Task 9）：LDAP 真库全链 e2e（真容器 + real-serve + 真 CLI）----

/// 就绪探测（ldap 配置态）：`GET /login` 是公开页（Task 7——ldap 已配置
/// 为登录表单，恒 200）。不用 M49 的 `/api/index` 200 口径：本用例 serve
/// 配了 `[server] auth_token`（鉴权在场才有「token → 200」的断言力），
/// 无凭证请求 `/api/*` 是 401。探测预算 = 100 次 ×（单次 2s 超时 + 200ms
/// 间隔）——最坏 ~220s、连接拒绝即刻返回时 ~20s；预算内未就绪返回 false。
async fn wait_login_page_ready(port: u16) -> bool {
    for _ in 0..100 {
        if let Ok(Ok(r)) = tokio::time::timeout(Duration::from_secs(2), async {
            reqwest::get(format!("http://127.0.0.1:{port}/login")).await
        })
        .await
            && r.status().as_u16() == 200
        {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    false
}

/// M50（Task 9）LDAP 真库全链：tempdir 起 `lingtai serve`（**sqlite** 数据
/// 目录——M20「e2e 不碰 PG 矩阵」铁则（避开守卫锁与共享测试库的互扰）；`[auth.ldap]` 直绑指真
/// openldap 容器）→ 子进程 `lingtai login`（`LINGTAI_PASSWORD` 非交互 +
/// stdin 喂用户名 + `--config` 指 tempdir 客户端配置——**绝不动
/// ~/.lingtai**）→ 断言链：
/// ① 退出码 0 + stdout 确认行（尾 4 位脱敏，与落盘 token 一致）且不回显
///    密码（密码三不进）；
/// ② 客户端配置 `auth_token` 落盘（明文全量——R-M15-1 口径，0600 权限归
///    `Settings::save_to` 既有路径）；
/// ③ 无 token `/api/search` 401（鉴权在场）→ 换发 token `/api/search`
///    200（JIT 用户 token 经 users 表 DB 身份源认证）；
/// ④ SIGTERM 优雅退出后直查 sqlite 底账：`users` 表 JIT 建号行（非超管）+
///    `user.ldap_login` / `user.token_issued` 审计事件（payload username +
///    label）。
/// 容器未起（`LINGTAI_TEST_LDAP_URL` 未设或空白）skip-warn 降级。
#[tokio::test]
async fn ldap_login_container_e2e() {
    use tokio::io::AsyncWriteExt as _;

    let ldap_url = std::env::var("LINGTAI_TEST_LDAP_URL")
        .ok()
        .map(|u| u.trim().to_string())
        .filter(|u| !u.is_empty());
    let Some(ldap_url) = ldap_url else {
        eprintln!("skip-warn: LINGTAI_TEST_LDAP_URL 未设置，LDAP 容器 e2e 跳过");
        return;
    };

    let port = free_port().await;
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    // 服务端配置：sqlite（backend 缺省）+ 鉴权在场 + [auth.ldap] 直绑指
    // 真容器。{{login}} 是 format! 转义——落盘后即 dn_template 的 {login} 占位
    let cfg = dir.path().join("serve.toml");
    std::fs::write(
        &cfg,
        format!(
            "[server]\nbind = \"127.0.0.1:{port}\"\nauth_token = \"boot-ldap-e2e\"\n\n\
             [storage]\ndata_dir = \"{}\"\n\n\
             [backup]\nstrategy = \"snapshot\"\ninterval_secs = 3600\nkeep = 2\n\n\
             [auth.ldap]\nurl = \"{ldap_url}\"\n\
             dn_template = \"uid={{login}},ou=people,dc=lingtai,dc=test\"\n",
            data_dir.display()
        ),
    )
    .unwrap();
    let log = dir.path().join("serve.log");
    let mut serve = KillOnDrop(
        tokio::process::Command::new(env!("CARGO_BIN_EXE_lingtai"))
            .args(["-l", "info", "serve", "--config"])
            .arg(&cfg)
            .stderr(std::fs::File::create(&log).unwrap())
            .spawn()
            .expect("spawn lingtai serve"),
    );
    if !wait_login_page_ready(port).await {
        panic!(
            "serve 探测 100 次未就绪（最坏预算 ~220s）；日志：{}",
            std::fs::read_to_string(&log).unwrap_or_default()
        );
    }

    // ①② 真 CLI login：--config 指 tempdir（首登机器骨架起步语义），
    // username 走 stdin（可见读），密码走 env 非交互通道（不进 argv）。
    // tokio Command + 30s timeout 罩 wait（:629 先例形态）——login 卡死
    // （如交互读挂起）时 fail 而非 hang 整个测试
    let client_cfg = dir.path().join("client.toml");
    let mut login = tokio::process::Command::new(env!("CARGO_BIN_EXE_lingtai"))
        .args(["login", "--config"])
        .arg(&client_cfg)
        .args(["--label", "e2e-ldap"])
        .env("LINGTAI_PASSWORD", "alicepass")
        .env("LINGTAI_URL", format!("http://127.0.0.1:{port}"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn lingtai login");
    {
        let mut stdin = login.stdin.take().expect("login stdin");
        stdin.write_all(b"alice\n").await.expect("喂用户名");
    }
    let out = tokio::time::timeout(Duration::from_secs(30), login.wait_with_output())
        .await
        .expect("lingtai login 30s 内未完成（防挂死——fail 而非 hang）")
        .expect("wait lingtai login");
    assert!(
        out.status.success(),
        "login 应退出码 0；stderr：{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("login ok: alice label=e2e-ldap"),
        "stdout 应有确认行：{stdout}"
    );
    assert!(
        !stdout.contains("alicepass"),
        "stdout 不得回显密码（密码三不进）：{stdout}"
    );

    // 客户端配置 token 落盘（明文全量）；确认行尾 4 位与之一致
    let raw = std::fs::read_to_string(&client_cfg).expect("auth_token 应落盘");
    let parsed: toml::Value = toml::from_str(&raw).expect("client.toml 应为合法 TOML");
    let token = parsed["client"]["auth_token"]
        .as_str()
        .expect("[client].auth_token 落盘")
        .to_string();
    assert!(!token.is_empty(), "换发 token 非空");
    let tail4 = &token[token.len() - 4..];
    assert!(
        stdout.contains(&format!("token=****{tail4}")),
        "确认行尾 4 位脱敏应与落盘 token 一致：{stdout}"
    );

    // ③ 无 token 401（鉴权在场，200 不是无鉴权态放水）→ 换发 token 200
    let r = reqwest::get(format!("http://127.0.0.1:{port}/api/search?q=e2e"))
        .await
        .expect("无 token 请求应到达");
    assert_eq!(r.status().as_u16(), 401, "无 token 应 401");
    let r = reqwest::Client::new()
        .get(format!("http://127.0.0.1:{port}/api/search?q=e2e"))
        .bearer_auth(&token)
        .send()
        .await
        .expect("带 token 请求应到达");
    assert_eq!(r.status().as_u16(), 200, "换发 token 调 /api/search 应 200");

    // ④ 停 serve（优雅退出，锁释放）后直查 sqlite 底账
    let kill = std::process::Command::new("kill")
        .arg("-TERM")
        .arg(serve.0.id().expect("serve pid").to_string())
        .status()
        .expect("kill -TERM serve");
    assert!(kill.success(), "kill -TERM 应成功发出");
    let status = tokio::time::timeout(Duration::from_secs(15), serve.0.wait())
        .await
        .expect("serve 15s 内未退出")
        .expect("wait serve 失败");
    assert!(status.success(), "SIGTERM 优雅退出应为 0：{status:?}");

    use lingtai_store::backend::StoreBackend;
    let lt = Lingtai::open(&data_dir).expect("打开 e2e 数据目录");
    let alice = StoreBackend::get_user(&*lt.store, "alice")
        .await
        .expect("users 表读取")
        .expect("JIT 建号行应落库");
    assert_eq!(alice.username, "alice");
    assert!(!alice.is_admin, "JIT 建号恒非超管");
    let payloads = StoreBackend::latest_event_payloads(
        &*lt.store,
        &[
            "user.ldap_login".to_string(),
            "user.token_issued".to_string(),
        ],
    )
    .await
    .expect("审计事件读取");
    assert_eq!(payloads.len(), 2, "两审计事件齐落：{payloads:?}");
    for (kind, payload) in &payloads {
        let p = payload
            .as_ref()
            .unwrap_or_else(|| panic!("{kind} 应有 payload"));
        assert_eq!(p["username"], "alice", "{kind} payload 含 username");
        assert_eq!(p["label"], "e2e-ldap", "{kind} label 应记 CLI 传入值");
        assert!(!p.to_string().contains("alicepass"), "{kind} 不含密码");
    }
}

// ---- M54（Task 2）：TTL 全链 e2e（MockVerifier 真 serve + 真 CLI）----

/// M54 Task 2 TTL 全链：进程内真 serve（`AppState` + MockVerifier 注入
/// ——真 LDAP 容器归 [`ldap_login_container_e2e`]；TTL 语义与验证器实现
/// 无关）+ 真 `lingtai login --ttl-secs 60` 子进程（`--config` 指
/// tempdir——绝不动 ~/.lingtai；stdin 喂用户名、LINGTAI_PASSWORD 非交互）：
/// ① 退出码 0 + auth_token 落盘 + 令牌行真带 expires_at（≈ now+60，
///    `--ttl-secs` 旗标 → body `expires_in_secs` 键 → 管道钳制换算 →
///    `issue_token` 到期串全链落地）；
/// ② 换发 token 调 `/api/search` 200（TTL 窗口内认证通过）；
/// ③ 测试内直连 sqlite 把该行 `expires_at` UPDATE 为过去时（时间伪造
///    过期——不等真实 60s）→ 同 token `/api/search` 401（v17 认证过滤
///    生效；与未知 token 同语义）。
/// 预建号走既有用户分支（`issue_token` 签发面）；JIT + TTL 首枚同样
/// 尊重 TTL 的面由 ldap_login.rs 单测锁定（spec §1 勘误）。
#[tokio::test]
async fn login_ttl_full_chain_e2e() {
    use lingtai_mcp::{DirectBackend, MemServer};
    use lingtai_server::LdapCfg;
    use lingtai_server::auth::AuthIdentities;
    use lingtai_server::ldap::{LdapVerifier, MockVerifier};
    use lingtai_server::{AppState, build_router_with_identities};
    use std::sync::Arc;
    use tokio::io::AsyncWriteExt as _;

    const BOOT: &str = "boot-ttl-e2e";

    let data = tempfile::tempdir().unwrap();
    let verifier = Arc::new(MockVerifier::new());
    // 真 listener serve（login.rs 单测 spawn_ldap_serve 同构装配——run()
    // 的 Mock 同位注入形态）
    let lt = Arc::new(Lingtai::open(data.path()).unwrap());
    let backend = Arc::new(DirectBackend::with_defaults(Arc::clone(&lt)));
    let state = AppState {
        system_config: Default::default(),
        lt: Arc::clone(&lt),
        governance: lingtai_server::governance::GovernanceGate::default(),
        session_summary: lingtai_server::session_summary::GenState::default(),
        mcp: MemServer {
            backend,
            default_scope: "personal:default".into(),
            skills_supply: true,
        },
        ldap: Some(LdapCfg {
            url: "ldap://ldap.example.com:389".into(),
            dn_template: Some("uid={login},dc=example,dc=com".into()),
            ..LdapCfg::default()
        }),
        ldap_verifier: Some(verifier as Arc<dyn LdapVerifier>),
        rate_limiter: None,
        auth_fail: std::sync::Arc::new(lingtai_server::rate_limit::AuthFailThrottle::new()),
        oauth: None,
        metrics: None,
    };
    let ids = AuthIdentities::db_backed(Some(BOOT.into()), Arc::clone(&lt)).with_ldap_login();
    let app = build_router_with_identities(state, Some(ids));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    // 探测/断言共用直连客户端（.no_proxy()——watch daemon 前科：系统代理
    // 劫持回环流量）
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let base = format!("http://127.0.0.1:{port}");

    // 预建号（bootstrap 超管）——走 issue_token 签发面
    let r = http
        .post(format!("{base}/api/users"))
        .bearer_auth(BOOT)
        .json(&serde_json::json!({ "username": "tina" }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 201, "bootstrap 预建号应 201");

    // ① 真 CLI login --ttl-secs 60：退出码 0 + token 落盘
    let dir = tempfile::tempdir().unwrap();
    let client_cfg = dir.path().join("client.toml");
    let mut login = tokio::process::Command::new(env!("CARGO_BIN_EXE_lingtai"))
        .args(["login", "--config"])
        .arg(&client_cfg)
        .args(["--label", "ttl-e2e", "--ttl-secs", "60"])
        .env("LINGTAI_PASSWORD", "pw-ttl-e2e")
        .env("LINGTAI_URL", &base)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn lingtai login");
    {
        let mut stdin = login.stdin.take().expect("login stdin");
        stdin.write_all(b"tina\n").await.expect("喂用户名");
    }
    let out = tokio::time::timeout(Duration::from_secs(30), login.wait_with_output())
        .await
        .expect("lingtai login 30s 内未完成（防挂死）")
        .expect("wait lingtai login");
    assert!(
        out.status.success(),
        "login 应退出码 0；stderr：{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let raw = std::fs::read_to_string(&client_cfg).expect("auth_token 应落盘");
    let parsed: toml::Value = toml::from_str(&raw).expect("client.toml 应为合法 TOML");
    let token = parsed["client"]["auth_token"]
        .as_str()
        .expect("[client].auth_token 落盘")
        .to_string();
    assert!(!token.is_empty(), "换发 token 非空");

    // ①b 令牌行真带到期（≈ now+60——签发面落地，非仅 200）
    let rows = lingtai_store::backend::StoreBackend::list_tokens(&*lt.store, "tina")
        .await
        .unwrap();
    let exp = rows
        .iter()
        .rev()
        .find(|t| t.label == "ttl-e2e")
        .expect("TTL 登录枚应在表")
        .expires_at
        .clone()
        .expect("--ttl-secs 60 签发行应带 expires_at");
    let delta = chrono::DateTime::parse_from_rfc3339(&exp)
        .expect("expires_at 应为合法 RFC3339")
        .signed_duration_since(chrono::Utc::now());
    assert!(
        (50..=60).contains(&delta.num_seconds()),
        "到期 ≈ now+60（实际 {exp}）"
    );

    // ② TTL 窗口内：token 调 /api/search 200
    let r = http
        .get(format!("{base}/api/search?q=ttl"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(
        r.status().as_u16(),
        200,
        "窗口内 token 调 /api/search 应 200"
    );

    // ③ 时间伪造过期：直连 sqlite UPDATE 过去时（WAL 并发写安全）→ 同
    // token 401（认证 JOIN 过滤即时生效——无身份缓存）
    let conn = rusqlite::Connection::open(data.path().join("lingtai.db")).unwrap();
    let n = conn
        .execute(
            "UPDATE user_tokens SET expires_at = '2000-01-01T00:00:00.000000000Z' \
             WHERE username = 'tina' AND label = 'ttl-e2e'",
            [],
        )
        .unwrap();
    assert_eq!(n, 1, "应恰更新一行（label 定位 TTL 登录枚）");
    drop(conn);
    let r = http
        .get(format!("{base}/api/search?q=ttl"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 401, "过期后同 token 应 401");
}

// ---- 他牌记忆导入全链 e2e（`lingtai memory import`）----

/// M59 e2e 辅助：进程内真 serve（sqlite tempdir，无鉴权态）于 127.0.0.1:0，
/// 返回 (Lingtai 句柄, 根地址, 数据目录)。CLI 是纯远程消费方——子进程只经
/// REST 落库；数据目录由测试持有（M50/M54 同款）。
async fn import_spawn_serve() -> (std::sync::Arc<Lingtai>, String, tempfile::TempDir) {
    use lingtai_mcp::{DirectBackend, MemServer};
    use lingtai_server::{AppState, build_router};
    use std::sync::Arc;

    let data = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(data.path()).unwrap());
    let backend = Arc::new(DirectBackend::with_defaults(Arc::clone(&lt)));
    let app = build_router(AppState {
        system_config: Default::default(),
        lt: Arc::clone(&lt),
        governance: lingtai_server::governance::GovernanceGate::default(),
        session_summary: lingtai_server::session_summary::GenState::default(),
        mcp: MemServer {
            backend,
            default_scope: "personal:default".into(),
            skills_supply: true,
        },
        ldap: None,
        ldap_verifier: None,
        rate_limiter: None,
        auth_fail: std::sync::Arc::new(lingtai_server::rate_limit::AuthFailThrottle::new()),
        oauth: None,
        metrics: None,
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (lt, format!("http://{addr}"), data)
}

/// e2e 辅助：真 CLI 子进程跑 `lingtai memory import`，断言退出码 0 并返回
/// (stdout, stderr)。
async fn import_cli(base: &str, args: &[&str]) -> (String, String) {
    let mut argv = vec!["memory", "import"];
    argv.extend_from_slice(args);
    let out = tokio::time::timeout(
        Duration::from_secs(60),
        tokio::process::Command::new(env!("CARGO_BIN_EXE_lingtai"))
            .args(&argv)
            .env("LINGTAI_URL", base)
            .output(),
    )
    .await
    .expect("lingtai memory import 60s 内未完成（防挂死）")
    .expect("spawn lingtai memory import");
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        out.status.success(),
        "memory import 应退出码 0；argv={argv:?}；stdout：{stdout}；stderr：{stderr}"
    );
    (stdout, stderr)
}

/// M59 混合 fixture（六文件九条）：mirror / cursor-rules(.mdc) / windsurf /
/// clinerules 多 `##` 条 / clinerules 无 `##` 单条 / agents-md（含项目节
/// 与来源尾注）。
fn import_mixed_dir() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(
        root.join("mirror.md"),
        "---\ntype: semantic\nscope: personal:hjx\ntags: [\"镜像\", \"rust\"]\n\
         sources: [\"lt:t:01MIXMIRRORSOURCE00000000\"]\n---\n\n# 镜像条目标题\n\n镜像正文足够长，覆盖 frontmatter 全字段。\n",
    )
    .unwrap();
    std::fs::create_dir_all(root.join(".cursor/rules")).unwrap();
    std::fs::write(
        root.join(".cursor/rules/rust.mdc"),
        "---\ndescription: Rust 工程约定\nglobs: [\"**/*.rs\", \"Cargo.toml\"]\n---\n\n\
         # Rust 约定\n\ncursor 规则正文足够长，含 globs 转 tags。\n",
    )
    .unwrap();
    std::fs::create_dir_all(root.join(".windsurf/rules")).unwrap();
    std::fs::write(
        root.join(".windsurf/rules/deploy.md"),
        "---\ntrigger: always_on\ndescription: 部署守则\n---\n\n# 部署守则标题\n\n\
         windsurf 规则正文足够长，trigger 与 description 转 tags。\n",
    )
    .unwrap();
    std::fs::write(
        root.join("CLAUDE.md"),
        "# 项目规约\n\n前言不进条目。\n\n## 构建规范\n\n构建正文足够长，可过校验。\n\n\
         ### 子节\n\n子节归并。\n\n## 测试规范\n\n测试正文足够长，可过校验。\n",
    )
    .unwrap();
    std::fs::create_dir(root.join("notes")).unwrap();
    std::fs::write(
        root.join("notes/single.md"),
        "无二级标题的整文件单条正文足够长。\n",
    )
    .unwrap();
    std::fs::write(
        root.join("AGENTS.md"),
        "# LingTai Agent Memories\n> scope: personal:hjx ｜ 共 3 条\n\n\
         ## 规则（semantic）\n\n### 往返规则甲\n\n规则往返正文足够长，可过校验。\n\n\
         > 来源: 01AGENTSRULESOURCE0000000000\n\n\
         ## 项目：demo\n\n### 项目内条目\n\n项目往返正文足够长，可过校验。\n\n\
         > 来源: 01AGENTSPROJSOURCE0000000000\n\n\
         ## 流程（procedural）\n\n### 往返流程乙\n\n流程往返正文足够长，可过校验。\n\n\
         > 来源: 01AGENTSPROCSOURCE0000000000\n",
    )
    .unwrap();
    dir
}

/// M59（Task 3）全链：mixed 目录导入 → 检索命中且字段正确（scope/type/
/// tags/source 键 `import:` 前缀）→ **重跑全 unchanged** → `--dry-run`
/// 零落库（前后 count 不变）。
#[tokio::test]
async fn import_mixed_dir_roundtrip_e2e() {
    use lingtai_store::backend::StoreBackend;

    let (lt, base, _data) = import_spawn_serve().await;
    let dir = import_mixed_dir();
    let http = reqwest::Client::builder().no_proxy().build().unwrap();

    // ① 首跑：九条全 imported
    let (stdout, stderr) = import_cli(&base, &["--path", &dir.path().to_string_lossy()]).await;
    assert!(
        stdout.contains("imported 9"),
        "汇总行应 imported 9（实际 stdout：{stdout}；stderr：{stderr}）"
    );
    assert_eq!(
        StoreBackend::list_memories(&*lt.store, None, None, None, None, None, u32::MAX, 0)
            .await
            .unwrap()
            .len(),
        9,
        "库内应恰九条（直 active）"
    );

    // source 键形态逐条（R-M59-4：import:<fmt>:<rel>#<n>，跨文件唯一）
    for key in [
        "import:mirror:mirror.md#0",
        "import:cursor-rules:.cursor/rules/rust.mdc#0",
        "import:windsurf:.windsurf/rules/deploy.md#0",
        "import:clinerules:CLAUDE.md#0",
        "import:clinerules:CLAUDE.md#1",
        "import:clinerules:notes/single.md#0",
        "import:agents-md:AGENTS.md#0",
        "import:agents-md:AGENTS.md#1",
        "import:agents-md:AGENTS.md#2",
    ] {
        assert_eq!(
            StoreBackend::memories_by_source(&*lt.store, key)
                .await
                .unwrap()
                .len(),
            1,
            "source 键应恰命中一条：{key}"
        );
    }

    // 字段面：mirror（解析 scope/tags 全保）+ agents-md 项目节（scope 映射
    // + mtype 沿父节）+ cursor（globs→tags、无 scope 落服务端缺省、type
    // 缺省 semantic）
    let ids = StoreBackend::memories_by_source(&*lt.store, "import:mirror:mirror.md#0")
        .await
        .unwrap();
    let m = lt.get(&ids[0]).await.unwrap().unwrap();
    assert_eq!(m.scope, "personal:hjx");
    assert_eq!(m.type_, MemoryType::Semantic);
    assert_eq!(m.tags, vec!["镜像".to_string(), "rust".to_string()]);
    assert_eq!(m.title.as_deref(), Some("镜像条目标题"));
    assert_eq!(
        m.status,
        MemoryStatus::Active,
        "upsert 直 active（R-M59-3）"
    );
    assert!((m.confidence - 0.6).abs() < 1e-9, "confidence 0.6");

    let ids = StoreBackend::memories_by_source(&*lt.store, "import:agents-md:AGENTS.md#1")
        .await
        .unwrap();
    let proj = lt.get(&ids[0]).await.unwrap().unwrap();
    assert_eq!(proj.scope, "project:demo", "项目节 scope 映射");
    assert_eq!(proj.type_, MemoryType::Semantic, "无后缀节 mtype 沿父节");
    assert!(!proj.body.contains("来源"), "来源尾注行已剥离");

    let ids = StoreBackend::memories_by_source(
        &*lt.store,
        "import:cursor-rules:.cursor/rules/rust.mdc#0",
    )
    .await
    .unwrap();
    let cur = lt.get(&ids[0]).await.unwrap().unwrap();
    assert_eq!(
        cur.tags,
        vec!["**/*.rs".to_string(), "Cargo.toml".to_string()]
    );
    assert_eq!(cur.scope, "personal:default", "无解析 scope 落服务端缺省");
    assert_eq!(cur.type_, MemoryType::Semantic, "type 缺省 semantic");

    // 检索命中：REST /api/search 命中导入条目（索引已同步；M47 起响应为
    // {"hits": [...]} 包络）
    let r = http
        .get(format!("{base}/api/search?q=镜像正文"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200);
    let hits: serde_json::Value = r.json().await.unwrap();
    let hit_ids: Vec<String> = hits["hits"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|h| h["id"].as_str().map(str::to_string))
        .collect();
    assert!(
        hit_ids.contains(&m.id),
        "检索应命中 mirror 条目 {}：{hits}",
        m.id
    );

    // ② 重跑：source 键幂等 → 全 unchanged、库内仍九条
    let (stdout, _) = import_cli(&base, &["--path", &dir.path().to_string_lossy()]).await;
    assert!(
        stdout.contains("unchanged 9"),
        "重跑应全 unchanged（实际 stdout：{stdout}）"
    );
    assert!(
        stdout.contains("imported 0"),
        "重跑应零 imported（实际 stdout：{stdout}）"
    );
    assert_eq!(
        StoreBackend::list_memories(&*lt.store, None, None, None, None, None, u32::MAX, 0)
            .await
            .unwrap()
            .len(),
        9
    );

    // ③ dry-run 零落库：新文件（未导入过）dry-run 前后 count 不变
    std::fs::write(
        dir.path().join("fresh.md"),
        "## 新段\n\n尚未入库的正文足够长。\n",
    )
    .unwrap();
    let before = StoreBackend::list_memories(&*lt.store, None, None, None, None, None, u32::MAX, 0)
        .await
        .unwrap()
        .len();
    let (stdout, _) = import_cli(
        &base,
        &[
            "--path",
            &dir.path().join("fresh.md").to_string_lossy(),
            "--dry-run",
        ],
    )
    .await;
    assert!(stdout.contains("dry-run"), "dry-run 汇总行：{stdout}");
    assert_eq!(
        StoreBackend::list_memories(&*lt.store, None, None, None, None, None, u32::MAX, 0)
            .await
            .unwrap()
            .len(),
        before,
        "dry-run 零网络零落库"
    );

    // ④ 单文件根真导入：source 键取文件名（rel 相对单文件根），不带绝对路径
    let (stdout, _) = import_cli(
        &base,
        &["--path", &dir.path().join("fresh.md").to_string_lossy()],
    )
    .await;
    assert!(stdout.contains("imported 1"), "单文件导入一条：{stdout}");
    assert_eq!(
        StoreBackend::memories_by_source(&*lt.store, "import:clinerules:fresh.md#0")
            .await
            .unwrap()
            .len(),
        1,
        "单文件根 source 键应为文件名直下形（无绝对路径）"
    );
}

/// M59（Task 3）：`--type`/`--scope` 显式覆盖（覆盖含解析值——新 source
/// 键上生效）+ `--limit` 截断（超出计 skipped）。
#[tokio::test]
async fn import_overrides_and_limit_e2e() {
    use lingtai_store::backend::StoreBackend;

    let (lt, base, _data) = import_spawn_serve().await;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    // 覆盖面：agents-md 副本（解析值 semantic / personal:hjx / project:demo
    // → --type procedural / --scope team:e2e 全覆盖）
    std::fs::create_dir(root.join("a")).unwrap();
    std::fs::write(
        root.join("a/AGENTS.md"),
        "# LingTai Agent Memories\n> scope: personal:hjx ｜ 共 2 条\n\n\
         ## 规则（semantic）\n\n### 覆盖规则\n\n覆盖正文足够长，可过校验。\n\n\
         ## 项目：demo\n\n### 覆盖项目条\n\n覆盖项目正文足够长，可过校验。\n",
    )
    .unwrap();
    let (stdout, _) = import_cli(
        &base,
        &[
            "--path",
            &root.join("a").to_string_lossy(),
            "--type",
            "procedural",
            "--scope",
            "team:e2e",
        ],
    )
    .await;
    assert!(stdout.contains("imported 2"), "应导入两条：{stdout}");
    // rel 相对 --path 根（此处即 a/ 目录）→ 键为 AGENTS.md 直下形
    for key in [
        "import:agents-md:AGENTS.md#0",
        "import:agents-md:AGENTS.md#1",
    ] {
        let ids = StoreBackend::memories_by_source(&*lt.store, key)
            .await
            .unwrap();
        assert_eq!(ids.len(), 1, "source 键 {key}");
        let m = lt.get(&ids[0]).await.unwrap().unwrap();
        assert_eq!(m.type_, MemoryType::Procedural, "--type 覆盖含解析值");
        assert_eq!(m.scope, "team:e2e", "--scope 覆盖含解析值");
    }

    // limit 面：三 `##` 条文件 --limit 2 → 2 imported + 1 skipped
    std::fs::create_dir(root.join("b")).unwrap();
    std::fs::write(
        root.join("b/many.md"),
        "## 甲段\n\n甲段正文足够长，可过校验。\n\n## 乙段\n\n乙段正文足够长，可过校验。\n\n## 丙段\n\n丙段正文足够长，可过校验。\n",
    )
    .unwrap();
    let (stdout, _) = import_cli(
        &base,
        &["--path", &root.join("b").to_string_lossy(), "--limit", "2"],
    )
    .await;
    assert!(
        stdout.contains("imported 2"),
        "--limit 2 应只导两条：{stdout}"
    );
    assert!(
        stdout.contains("skipped 1"),
        "超 limit 一条计 skipped：{stdout}"
    );
    let n = StoreBackend::memories_by_source(&*lt.store, "import:clinerules:many.md")
        .await
        .unwrap()
        .len();
    assert_eq!(n, 2, "库内只落 limit 窗内两条（实际 {n}）");
}
