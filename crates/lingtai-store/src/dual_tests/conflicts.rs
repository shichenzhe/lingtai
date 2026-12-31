//! conflicts 域双后端等价用例（三法 DAO/解决状态机）。

use super::harness::*;
use lingtai_types::model::{ConflictKind, ConflictStatus, MemoryStatus, NewConflict, NewMemory};

/// conflicts 三法双后端等价：insert（服务端
/// 生成 id/created_at、初态 open、入参校验空白拒 Invalid）→ list
/// （owner 过滤 / status 过滤 / limit / 全量、`created_at DESC, id ASC`
/// 确定性序）→ get（命中同形 / 未命中 None）。行为面由 dream 写入侧集成测试
/// （tests/cross_check.rs）锁定——`audit_unverifiable` 一类自抽查 pass 退役
/// 后没有生产者，存量行照读；本用例锁 DAO 语义两后端逐测试等价。
#[tokio::test]
async fn conflicts_dao_three_methods_dual() {
    let h = harness().await;
    for (name, b) in &h.cases {
        // 入参校验：空白 owner / 空白 left_id / 空白 right_id（N2，
        // T4 清偿——Some("") 与 None 不同义，显式空串拒收）→ Invalid
        for bad in [
            NewConflict {
                owner: "   ".into(),
                kind: ConflictKind::OnWriteSuspect,
                left_id: "01l".into(),
                right_id: None,
                evidence: None,
            },
            NewConflict {
                owner: "alice".into(),
                kind: ConflictKind::AuditUnverifiable,
                left_id: "".into(),
                right_id: None,
                evidence: None,
            },
            NewConflict {
                owner: "alice".into(),
                kind: ConflictKind::OnWriteSuspect,
                left_id: "01l".into(),
                right_id: Some("  ".into()),
                evidence: None,
            },
        ] {
            let err = b.insert_conflict(&bad).await.unwrap_err();
            assert!(
                err.to_string().to_lowercase().contains("invalid"),
                "[{name}] 空白入参拒 Invalid：{err:#}"
            );
        }

        let a = b
            .insert_conflict(&NewConflict {
                owner: "alice".into(),
                kind: ConflictKind::OnWriteSuspect,
                left_id: "01old".into(),
                right_id: Some("01new".into()),
                evidence: Some("旧条更可信，新条可疑".into()),
            })
            .await
            .unwrap();
        assert_eq!(a.status, ConflictStatus::Open, "[{name}] 初态 open");
        assert!(!a.id.is_empty(), "[{name}] 服务端生成 id");
        assert_eq!(a.resolution, None, "[{name}] 裁决面字段留空");
        assert_eq!(a.resolved_by, None, "[{name}]");
        assert_eq!(a.resolved_at, None, "[{name}]");
        assert!(
            a.created_at.ends_with('Z'),
            "[{name}] created_at 归一 RFC3339 UTC 串"
        );

        // 隔 2ms 保证 created_at 严格递增（events 用例同手法）
        std::thread::sleep(std::time::Duration::from_millis(2));
        let bb = b
            .insert_conflict(&NewConflict {
                owner: "bob".into(),
                kind: ConflictKind::AuditUnverifiable,
                left_id: "01m".into(),
                right_id: None,
                evidence: None,
            })
            .await
            .unwrap();
        assert!(bb.created_at > a.created_at, "[{name}] 时间戳推进");

        // 全量：两行俱在、确定性序 created_at DESC（后插入在前）
        let all = b.list_conflicts(None, &[], 10, 0).await.unwrap();
        assert_eq!(all.len(), 2, "[{name}] 全量");
        assert_eq!(all[0].id, bb.id, "[{name}] 最新在前（created_at DESC）");
        assert_eq!(all[1].id, a.id, "[{name}]");
        // list 读回与 insert 返回同形（逐字段等价）
        assert_eq!(&all[1], &a, "[{name}] list 与 insert 返回同形");
        assert_eq!(&all[0], &bb, "[{name}]");

        // owner 过滤：本人库可见 / 他人库不可见
        let mine = b.list_conflicts(Some("alice"), &[], 10, 0).await.unwrap();
        assert_eq!(mine.len(), 1, "[{name}] owner 过滤");
        assert_eq!(mine[0].owner, "alice");
        assert!(
            b.list_conflicts(Some("carol"), &[], 10, 0)
                .await
                .unwrap()
                .is_empty(),
            "[{name}] 他人 owner 零可见"
        );

        // status 过滤：open 全量 / 终态（resolved|dismissed）空集
        assert_eq!(
            b.list_conflicts(None, &[ConflictStatus::Open], 10, 0)
                .await
                .unwrap()
                .len(),
            2,
            "[{name}] open 过滤全量"
        );
        assert!(
            b.list_conflicts(
                None,
                &[ConflictStatus::Resolved, ConflictStatus::Dismissed],
                10,
                0
            )
            .await
            .unwrap()
            .is_empty(),
            "[{name}] 终态过滤空集"
        );

        // limit 截断（最新在前——截掉旧行）
        let top1 = b.list_conflicts(None, &[], 1, 0).await.unwrap();
        assert_eq!(top1.len(), 1, "[{name}] limit 截断");
        assert_eq!(top1[0].id, bb.id, "[{name}] 截窗保最新");

        // get：命中同形 / 未命中 None
        assert_eq!(
            b.get_conflict(&a.id).await.unwrap().as_ref(),
            Some(&a),
            "[{name}] get 命中同形"
        );
        assert!(
            b.get_conflict("01nonexistent").await.unwrap().is_none(),
            "[{name}] 未命中 None"
        );
    }
}

/// `resolve_conflict` 状态机双后端等价——四分支迁移（双侧
/// confirm 弃置/恢复 + 单侧 confirm + dismiss）+ 版本链 reason + 两
/// 形态拒绝（已裁决再裁 / 目标记忆态不符）+ to=Open 入参拒 + 无行
/// NotFound。
#[tokio::test]
async fn conflicts_resolve_state_machine_dual() {
    let h = harness().await;
    for (name, b) in &h.cases {
        // 记忆对：old active + new conflict（dream 置 Conflict 同形）
        let old = b
            .add_memory(&NewMemory {
                status: MemoryStatus::Active,
                ..nm("旧条：X 方案")
            })
            .await
            .unwrap();
        let new = b
            .add_memory(&NewMemory {
                status: MemoryStatus::Active,
                ..nm("新条：Y 方案")
            })
            .await
            .unwrap();
        b.set_status(
            &new.id,
            MemoryStatus::Conflict,
            "dream",
            "audit_write: suspect",
            None,
        )
        .await
        .unwrap();
        let cf = b
            .insert_conflict(&NewConflict {
                owner: "hjx".into(),
                kind: ConflictKind::OnWriteSuspect,
                left_id: old.id.clone(),
                right_id: Some(new.id.clone()),
                evidence: None,
            })
            .await
            .unwrap();

        // to=Open 入参（调用方 bug）→ Invalid
        let err = b
            .resolve_conflict(
                &cf.id,
                ConflictStatus::Open,
                "keep x",
                "human:hjx",
                &[],
                &[],
                "r",
            )
            .await
            .unwrap_err();
        assert!(
            err.to_string().to_lowercase().contains("invalid"),
            "[{name}] to=Open 拒 Invalid：{err:#}"
        );

        // confirm-keep-left：right 归档 + 版本链 reason；old 保持 active
        let reason = format!("conflict resolved by human:hjx: keep {}", old.id);
        let out = b
            .resolve_conflict(
                &cf.id,
                ConflictStatus::Resolved,
                &format!("keep {}", old.id),
                "human:hjx",
                std::slice::from_ref(&new.id),
                std::slice::from_ref(&old.id),
                &reason,
            )
            .await
            .unwrap();
        assert_eq!(out.conflict.status, ConflictStatus::Resolved, "[{name}]");
        assert_eq!(
            out.conflict.resolution.as_deref(),
            Some(format!("keep {}", old.id).as_str()),
            "[{name}]"
        );
        assert_eq!(
            out.conflict.resolved_by.as_deref(),
            Some("human:hjx"),
            "[{name}]"
        );
        assert!(out.conflict.resolved_at.is_some(), "[{name}]");
        assert_eq!(out.migrated.len(), 2, "[{name}] 迁移行集含双侧");
        assert_eq!(
            b.get_memory_quiet(&new.id).await.unwrap().unwrap().status,
            MemoryStatus::Archived,
            "[{name}] 被弃侧归档"
        );
        assert_eq!(
            b.get_memory_quiet(&old.id).await.unwrap().unwrap().status,
            MemoryStatus::Active,
            "[{name}] kept 侧保持 active"
        );
        let vs = b.list_versions(&new.id).await.unwrap();
        assert_eq!(
            vs.last().and_then(|(_, _, r, _, _)| r.clone()),
            Some(reason.clone()),
            "[{name}] 被弃侧版本链 reason：{vs:?}"
        );
        // kept 侧（active）幂等跳过：无版本快照
        assert!(
            b.list_versions(&old.id).await.unwrap().is_empty(),
            "[{name}] active 侧跳过不落快照"
        );

        // 已裁决再裁 → IllegalTransition（409 形态一）
        let err = b
            .resolve_conflict(
                &cf.id,
                ConflictStatus::Dismissed,
                "dismiss false positive",
                "human:hjx",
                &[],
                std::slice::from_ref(&old.id),
                "r",
            )
            .await
            .unwrap_err();
        let msg = format!("{err:#}");
        assert!(
            msg.contains("illegal transition") || msg.contains("不可再裁"),
            "[{name}] 已裁决再裁拒 IllegalTransition：{msg}"
        );

        // 单侧 confirm：裁决对象即 left，恢复 active
        let m3 = b
            .add_memory(&NewMemory {
                status: MemoryStatus::Active,
                ..nm("孤证")
            })
            .await
            .unwrap();
        b.set_status(
            &m3.id,
            MemoryStatus::Conflict,
            "dream",
            "audit: unverifiable",
            None,
        )
        .await
        .unwrap();
        let cf2 = b
            .insert_conflict(&NewConflict {
                owner: "hjx".into(),
                kind: ConflictKind::AuditUnverifiable,
                left_id: m3.id.clone(),
                right_id: None,
                evidence: None,
            })
            .await
            .unwrap();
        let out = b
            .resolve_conflict(
                &cf2.id,
                ConflictStatus::Resolved,
                &format!("keep {}", m3.id),
                "human:hjx",
                &[],
                std::slice::from_ref(&m3.id),
                &format!("conflict resolved by human:hjx: keep {}", m3.id),
            )
            .await
            .unwrap();
        assert_eq!(out.conflict.status, ConflictStatus::Resolved, "[{name}]");
        assert_eq!(
            b.get_memory_quiet(&m3.id).await.unwrap().unwrap().status,
            MemoryStatus::Active,
            "[{name}] 单侧 confirm 恢复 active"
        );

        // dismiss：Conflict 侧恢复 active、active 侧跳过
        let old4 = b
            .add_memory(&NewMemory {
                status: MemoryStatus::Active,
                ..nm("dismiss 旧")
            })
            .await
            .unwrap();
        let new4 = b
            .add_memory(&NewMemory {
                status: MemoryStatus::Active,
                ..nm("dismiss 新")
            })
            .await
            .unwrap();
        b.set_status(
            &new4.id,
            MemoryStatus::Conflict,
            "dream",
            "audit_write: suspect",
            None,
        )
        .await
        .unwrap();
        let cf3 = b
            .insert_conflict(&NewConflict {
                owner: "hjx".into(),
                kind: ConflictKind::OnWriteSuspect,
                left_id: old4.id.clone(),
                right_id: Some(new4.id.clone()),
                evidence: None,
            })
            .await
            .unwrap();
        let dismiss_reason = "conflict dismissed by human:hjx: false positive".to_string();
        let out = b
            .resolve_conflict(
                &cf3.id,
                ConflictStatus::Dismissed,
                "dismiss false positive",
                "human:hjx",
                &[],
                &[old4.id.clone(), new4.id.clone()],
                &dismiss_reason,
            )
            .await
            .unwrap();
        assert_eq!(out.conflict.status, ConflictStatus::Dismissed, "[{name}]");
        assert_eq!(
            b.get_memory_quiet(&new4.id).await.unwrap().unwrap().status,
            MemoryStatus::Active,
            "[{name}] dismiss 恢复 Conflict 侧"
        );
        assert!(
            b.list_versions(&old4.id).await.unwrap().is_empty(),
            "[{name}] dismiss 的 active 侧不落快照"
        );
        let vs = b.list_versions(&new4.id).await.unwrap();
        assert_eq!(
            vs.last().and_then(|(_, _, r, _, _)| r.clone()),
            Some(dismiss_reason),
            "[{name}] dismiss 恢复快照 reason：{vs:?}"
        );

        // 目标记忆态不符（409 形态二）：被弃侧已被外部归档
        let old5 = b
            .add_memory(&NewMemory {
                status: MemoryStatus::Active,
                ..nm("外部归档")
            })
            .await
            .unwrap();
        b.set_status(
            &old5.id,
            MemoryStatus::Archived,
            "human:hjx",
            "external",
            None,
        )
        .await
        .unwrap();
        let cf4 = b
            .insert_conflict(&NewConflict {
                owner: "hjx".into(),
                kind: ConflictKind::OnWriteSuspect,
                left_id: old5.id.clone(),
                right_id: Some(new4.id.clone()),
                evidence: None,
            })
            .await
            .unwrap();
        let err = b
            .resolve_conflict(
                &cf4.id,
                ConflictStatus::Resolved,
                "keep x",
                "human:hjx",
                std::slice::from_ref(&old5.id),
                std::slice::from_ref(&new4.id),
                "r",
            )
            .await
            .unwrap_err();
        let msg = format!("{err:#}");
        assert!(
            msg.contains("illegal transition") || msg.contains("目标记忆态不符"),
            "[{name}] 归档目标拒 IllegalTransition：{msg}"
        );

        // 无行 → NotFound
        let err = b
            .resolve_conflict(
                "01nonexistent",
                ConflictStatus::Dismissed,
                "d",
                "human:hjx",
                &[],
                &[],
                "r",
            )
            .await
            .unwrap_err();
        assert!(
            err.to_string().to_lowercase().contains("not found"),
            "[{name}] 无行 NotFound：{err:#}"
        );
    }
}
