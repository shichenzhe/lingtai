//! 临时 serve 编排的失败路径（子进程提前退出即判、不盲等就绪上限）。
use super::*;

use super::serve_infra::spawn_serve;

/// 子进程立即退出时不盲等就绪上限：很快带退出码返回「提前退出」。
#[cfg(unix)]
#[tokio::test]
async fn spawn_serve_reports_early_exit_without_waiting_out() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("fake-serve");
    std::fs::write(&bin, "#!/bin/sh\nexit 3\n").unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let started = std::time::Instant::now();
    let err = spawn_serve(
        &bin,
        &dir.path().join("serve.toml"),
        &dir.path().join("serve.log"),
        |_| Ok(()),
    )
    .await
    .err()
    .expect("子进程立即退出须报错");
    let msg = format!("{err:#}");
    assert!(msg.contains("提前退出（exit 3）"), "{msg}");
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "不得盲等就绪上限：{msg}"
    );
}
