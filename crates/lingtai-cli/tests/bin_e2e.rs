//! 子进程 e2e（fix-wave F1a/F2）：用真实 `lingtai` 二进制复现评审缺陷路径。
//!
//! - F1a：serve 存活（持 tantivy 索引锁）时 `lingtai export` 仍可用且不触碰索引；
//! - F2：gateway_bind 端口被占时 `lingtai local` 不退出，stdio MCP 握手照常完成。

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
