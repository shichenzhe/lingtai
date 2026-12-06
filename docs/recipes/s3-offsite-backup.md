# S3 异地备份推送配方（M103 · R4-E3）

配方针向：消费 serve 既有快照产物做**异地循环推送**——零 lingtai 新代码，
纯运维配方。快照事实（[deployment.md](../deployment.md) §4.1）：`[backup]
strategy="snapshot"` 周期落 `<data_dir>/backups/`（SQLite 文件快照 / PG
`pg_dump -Fc`），temp+rename 原子写、滚动保留 `keep` 份。

## 1. 前置

- 远端对象存储凭据已备（AWS S3 / 兼容 S3 的自托管 MinIO、R2、OSS 均同构）；
- 本机装 `rclone`（单二进制、跨远端统一抽象——业界备份事实标准）并完成
  `rclone config`（remote 名下文以 `remote:` 指代）。

## 2. 推送循环（rclone）

```bash
# 首推 + 增量同步（--backup-dir 把被覆盖/删除的旧版滚存到日期目录）
rclone sync <data_dir>/backups/ remote:lingtai-backups/current \
  --backup-dir "remote:lingtai-backups/$(date +%Y%m%d)" \
  --transfers 4 --checkers 8
```

- `sync` 保证远端与本地快照集一致；`--backup-dir` 让每日滚存独立可回溯
  （本地 `keep` 只留近 N 份，远端滚存补足长 retention）。

## 3. 定时（二选一）

cron：

```cron
17 3 * * * rclone sync /var/lib/lingtai/data/backups/ remote:lingtai-backups/current --backup-dir "remote:lingtai-backups/$(date +\%Y\%m\%d)" >> /var/log/lingtai-s3-sync.log 2>&1
```

systemd timer（与 [deploy/systemd/lingtai.service](../../deploy/systemd/lingtai.service)
同家族）：

```ini
# /etc/systemd/system/lingtai-backup-sync.service
[Unit]
Description=LingTai offsite backup sync

[Service]
Type=oneshot
ExecStart=/usr/bin/rclone sync /var/lib/lingtai/data/backups/ remote:lingtai-backups/current --backup-dir remote:lingtai-backups/%f

# /etc/systemd/system/lingtai-backup-sync.timer
[Unit]
Description=LingTai offsite backup daily

[Timer]
OnCalendar=*-*-* 03:17:00
Persistent=true

[Install]
WantedBy=timers.target
```

（systemd 单元里 `%f` 不做日期滚存——要日期滚存用 wrapper 脚本或 cron 形态。）

## 4. 远端长 retention 修剪（可选）

```bash
# 滚存目录保留 90 天：列出 + 清旧（rclone lsf 按名排序，目录名即日期）
rclone lsf remote:lingtai-backups/ --dirs-only | sort | head -n -90 \
  | while read -r d; do rclone purge "remote:lingtai-backups/$d"; done
```

## 5. 还原演练一句话

异地副本回灌 = `rclone copy remote:lingtai-backups/current/ <本地还原目录>/`
后走 [deployment.md](../deployment.md) §4.2 既有 restore 流程（PG 形态恢复
目标库需 pg_search + preload，accept-m3 段 B 端到端演练过）。

## 边界注记

- 快照内含记忆正文与 transcripts 底账——远端桶权限收紧到备份角色只读写本前缀，
  传输面 rclone 默认走 TLS；对敏感部署可再叠 `rclone crypt`（客户端加密，
  服务端只见密文）。
- 推送频率独立于 `[backup] interval_secs`——先有本地快照再有异地副本，
  RPO = 推送周期。
