//! 快照备份循环：周期性 `Lingtai::snapshot()` 落 `<data_dir>/backups/`，
//! 成功后按文件名（时间戳字典序 = 时间序）清理超出 `keep` 的旧快照；
//! 失败 `tracing::error!` 后继续下一轮，不终止循环。

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use lingtai_memory::Lingtai;

/// 备份主循环。`interval_secs` 钳 ≥1（避免 0 退化成热循环）；
/// 每轮先快照再等待（启动即产生首份快照）。
pub async fn backup_loop(lt: Arc<Lingtai>, interval_secs: u64, keep: usize) {
    let interval = Duration::from_secs(interval_secs.max(1));
    loop {
        match lt.snapshot().await {
            Ok(path) => {
                tracing::info!(snapshot = %path.display(), "backup snapshot written");
                prune(&path, keep);
            }
            Err(e) => {
                tracing::error!(error = %e, "backup snapshot failed; retry next interval")
            }
        }
        tokio::time::sleep(interval).await;
    }
}

/// 删除 backups 目录中超出 `keep` 的最旧快照（文件名排序即时间排序）。
/// 单个删除失败仅告警，不影响其余清理。
fn prune(latest: &Path, keep: usize) {
    // keep=0 会连最新快照一起删光，失去全部恢复点；钳制 ≥1，至少保留最新一份。
    let keep = keep.max(1);
    let Some(dir) = latest.parent() else { return };
    let mut names: Vec<String> = match std::fs::read_dir(dir) {
        Ok(rd) => rd
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            // M3-4（T2 Minor-2）：sqlite 产物 .db 与 pg 的 pg_dump 产物 .dump
            // 都是快照，统一轮转（sqlite→pg 迁移期同一目录两种产物共存）
            .filter(|n| n.starts_with("lingtai-") && (n.ends_with(".db") || n.ends_with(".dump")))
            .collect(),
        Err(e) => {
            tracing::warn!(dir = %dir.display(), error = %e, "backup prune: read dir failed");
            return;
        }
    };
    names.sort_unstable();
    let excess = names.len().saturating_sub(keep);
    if excess == 0 {
        return;
    }
    for name in &names[..excess] {
        if let Err(e) = std::fs::remove_file(dir.join(name)) {
            tracing::warn!(snapshot = name, error = %e, "backup prune: remove old snapshot failed");
        }
    }
    tracing::info!(removed = excess, keep, "backup pruned old snapshots");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prune_keeps_newest_by_name() {
        let dir = tempfile::tempdir().unwrap();
        let b = dir.path().join("backups");
        std::fs::create_dir_all(&b).unwrap();
        for n in [
            "lingtai-20260101T000000.db",
            "lingtai-20260102T000000.db",
            "lingtai-20260103T000000.db",
            "junk.db",
            "lingtai-notes.txt",
        ] {
            std::fs::write(b.join(n), b"x").unwrap();
        }
        prune(&b.join("lingtai-20260103T000000.db"), 2);
        let mut left: Vec<String> = std::fs::read_dir(&b)
            .unwrap()
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .collect();
        left.sort_unstable();
        // 只保留最新 2 个快照；无关文件不动
        assert_eq!(
            left,
            vec![
                "junk.db".to_string(),
                "lingtai-20260102T000000.db".to_string(),
                "lingtai-20260103T000000.db".to_string(),
                "lingtai-notes.txt".to_string(),
            ]
        );
    }

    #[test]
    fn prune_noop_when_within_keep() {
        let dir = tempfile::tempdir().unwrap();
        let b = dir.path().join("backups");
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(b.join("lingtai-20260101T000000.db"), b"x").unwrap();
        prune(&b.join("lingtai-20260101T000000.db"), 24);
        assert!(b.join("lingtai-20260101T000000.db").exists());
    }

    #[test]
    fn prune_keep_zero_still_keeps_latest() {
        let dir = tempfile::tempdir().unwrap();
        let b = dir.path().join("backups");
        std::fs::create_dir_all(&b).unwrap();
        for n in ["lingtai-20260101T000000.db", "lingtai-20260102T000000.db"] {
            std::fs::write(b.join(n), b"x").unwrap();
        }
        // keep=0 不得删光快照：钳为 1，至少保留最新一份
        prune(&b.join("lingtai-20260102T000000.db"), 0);
        assert!(!b.join("lingtai-20260101T000000.db").exists());
        assert!(
            b.join("lingtai-20260102T000000.db").exists(),
            "keep=0 也不得删掉最新快照"
        );
    }

    /// M3-4（T2 Minor-2）：pg 后端的 pg_dump 产物（.dump）与 sqlite 产物
    /// （.db）在同一 backups 目录统一轮转（按文件名时间序，keep 计数合并）。
    #[test]
    fn prune_rotates_both_db_and_dump_suffixes() {
        let dir = tempfile::tempdir().unwrap();
        let b = dir.path().join("backups");
        std::fs::create_dir_all(&b).unwrap();
        for n in [
            "lingtai-20260101T000000.db",
            "lingtai-20260102T000000.dump",
            "lingtai-20260103T000000.db",
            "lingtai-notes.txt",
        ] {
            std::fs::write(b.join(n), b"x").unwrap();
        }
        prune(&b.join("lingtai-20260103T000000.db"), 1);
        assert!(
            !b.join("lingtai-20260101T000000.db").exists(),
            "旧 .db 快照应被轮转"
        );
        assert!(
            !b.join("lingtai-20260102T000000.dump").exists(),
            "旧 .dump 快照应被轮转"
        );
        assert!(
            b.join("lingtai-20260103T000000.db").exists(),
            "最新快照保留"
        );
        assert!(b.join("lingtai-notes.txt").exists(), "无关文件不动");
    }

    /// M6-B2：原子写的 `.tmp` 中间产物不属正式快照——prune 不计数
    /// （不挤占 keep 名额）、不删除（残留由启动清扫回收）。
    #[test]
    fn prune_ignores_tmp_leftovers() {
        let dir = tempfile::tempdir().unwrap();
        let b = dir.path().join("backups");
        std::fs::create_dir_all(&b).unwrap();
        for n in [
            "lingtai-20260101T000000.db",
            "lingtai-20260101T000000.db.tmp",
            "lingtai-20260102T000000.db",
        ] {
            std::fs::write(b.join(n), b"x").unwrap();
        }
        prune(&b.join("lingtai-20260102T000000.db"), 1);
        assert!(
            b.join("lingtai-20260102T000000.db").exists(),
            "最新正式名保留"
        );
        assert!(
            !b.join("lingtai-20260101T000000.db").exists(),
            "keep=1：最旧正式名轮转"
        );
        assert!(
            b.join("lingtai-20260101T000000.db.tmp").exists(),
            ".tmp 不属正式快照：不计数不删除（启动清扫负责）"
        );
    }
}
