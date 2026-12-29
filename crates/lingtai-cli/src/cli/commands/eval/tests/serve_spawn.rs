//! 临时 serve 编排的失败路径（子进程提前退出即判、不盲等就绪上限；端口
//! 被占换号重试的骨架）。
use super::*;

use std::sync::atomic::{AtomicUsize, Ordering};

use super::serve_infra::{AttemptFailure, retry_on_port_taken, spawn_serve};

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

const TAKEN: &str =
    "Error: 配置加载失败: Os { code: 48, kind: AddrInUse, message: \"Address already in use\" }";

/// 端口被占（日志尾有被占信号）就换号重试：第一回失败、第二回成功 → 结果是
/// 第二回的值，恰试两次。
#[tokio::test]
async fn a_taken_port_is_retried_on_a_fresh_one() {
    let calls = AtomicUsize::new(0);
    let r = retry_on_port_taken(
        3,
        |attempt: u8| {
            let n = calls.fetch_add(1, Ordering::SeqCst) + 1;
            async move {
                if n == 1 {
                    Err(AttemptFailure {
                        port: Some(40000 + u16::from(attempt)),
                        error: anyhow::anyhow!("临时 serve 提前退出（exit 1）"),
                    })
                } else {
                    Ok(n)
                }
            }
        },
        || TAKEN.to_string(),
    )
    .await
    .unwrap();
    assert_eq!(r, 2, "结果是第二回的值");
    assert_eq!(calls.load(Ordering::SeqCst), 2, "恰试两次");
}

/// 不是被占的失败不重试：日志尾没有被占信号 → 只试一次、错误带日志尾。
#[tokio::test]
async fn a_failure_that_is_not_a_taken_port_is_not_retried() {
    let calls = AtomicUsize::new(0);
    let tail = "Error: 配置加载失败: invalid type at line 3";
    let err = retry_on_port_taken(
        3,
        |_: u8| {
            calls.fetch_add(1, Ordering::SeqCst);
            async {
                Err::<usize, AttemptFailure>(AttemptFailure {
                    port: Some(40001),
                    error: anyhow::anyhow!("临时 serve 提前退出（exit 1）"),
                })
            }
        },
        || tail.to_string(),
    )
    .await
    .expect_err("须报错");
    assert_eq!(calls.load(Ordering::SeqCst), 1, "只试一次");
    let msg = format!("{err:#}");
    let want = format!(
        "临时 serve 未就绪（已试 1 次）：临时 serve 提前退出（exit 1）\nserve.log 尾部：\n{tail}"
    );
    assert!(msg == want, "{msg}");
    assert!(!msg.contains("此前各次"), "没有历史：{msg}");
}

/// 每次都被占：三次之后报错，错误里有各次的日志尾与最后一次的日志尾。
#[tokio::test]
async fn retry_gives_up_after_the_last_attempt() {
    let calls = AtomicUsize::new(0);
    let err = retry_on_port_taken(
        3,
        |attempt: u8| {
            calls.fetch_add(1, Ordering::SeqCst);
            async move {
                Err::<usize, AttemptFailure>(AttemptFailure {
                    port: Some(40000 + u16::from(attempt)),
                    error: anyhow::anyhow!("临时 serve 提前退出（exit 1）"),
                })
            }
        },
        || TAKEN.to_string(),
    )
    .await
    .expect_err("须报错");
    assert_eq!(calls.load(Ordering::SeqCst), 3, "试满三次");
    let msg = format!("{err:#}");
    let head = format!(
        "临时 serve 未就绪（已试 3 次）：临时 serve 提前退出（exit 1）\nserve.log 尾部：\n{TAKEN}"
    );
    assert!(msg.starts_with(&head), "{msg}");
    let history_at = msg.find("此前各次的日志尾部：").expect("有历史");
    let history = &msg[history_at..];
    assert!(
        history.contains("--- 第 1 次（端口 40001 被占，换号重试）---")
            && history.contains("--- 第 2 次（端口 40002 被占，换号重试）---"),
        "历史行点名次序与端口：{history}"
    );
    assert!(
        !history.contains("第 3 次"),
        "最后一次的日志尾在正文里、不重复进历史：{history}"
    );
    assert!(
        msg.matches(TAKEN).count() == 3,
        "三次的日志尾各出现一次：{msg}"
    );
}

/// 没走到拉起的失败（取号、落配置）没有本回的日志尾——日志文件还是上一回
/// 被占时的内容也不按被占重试。
#[tokio::test]
async fn a_failure_before_the_child_was_spawned_is_not_retried_even_with_a_stale_taken_tail() {
    let calls = AtomicUsize::new(0);
    let err = retry_on_port_taken(
        3,
        |attempt: u8| {
            calls.fetch_add(1, Ordering::SeqCst);
            async move {
                if attempt == 1 {
                    Err::<usize, AttemptFailure>(AttemptFailure {
                        port: Some(40001),
                        error: anyhow::anyhow!("临时 serve 提前退出（exit 1）"),
                    })
                } else {
                    Err::<usize, AttemptFailure>(anyhow::anyhow!("写配置失败").into())
                }
            }
        },
        || TAKEN.to_string(),
    )
    .await
    .expect_err("须报错");
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    let msg = format!("{err:#}");
    assert!(
        msg.contains("已试 2 次）：写配置失败"),
        "第二回没拉起子进程：带着原因报错、不再重试：{msg}"
    );
    assert!(
        msg.contains("此前各次的日志尾部：\n--- 第 1 次（端口 40001 被占，换号重试）---"),
        "第一回被占的历史照带：{msg}"
    );
}
