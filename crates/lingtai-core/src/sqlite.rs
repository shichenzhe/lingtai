//! SQLite 实现已迁 lingtai-store；保路径 shim（重构期过渡）。
//! 门面（Lingtai）依赖的交接单用例留 core 侧（经门面建库断言）。
pub use lingtai_store::sqlite::*;

#[cfg(test)]
mod facade_tests {
    use crate::model::*;

    /// M46 主链路：v13 迁移（经 [`crate::Lingtai::open`] 全链路建库）→
    /// 建单（服务端 ULID/created_at、pending 初态）→ accepted（封
    /// accepted_at）→ 同态重复转移拒绝（Invalid）→ 同工作位拒绝 →
    /// 同人跨机放行 → in/out 方向 + 活跃 status 过滤 → done 收权后活跃
    /// 过滤不含（并封 closed_at）。
    ///
    /// （brief 测试草稿的两处编译面适配：`Lingtai::open` 为同步构造，
    /// 不带 `.await`；CoreError 断言走 `downcast_ref` 先例——DAO 面为
    /// anyhow::Result，语义与草稿逐字一致。）
    #[tokio::test]
    async fn handoff_v13_migration_and_crud() {
        let dir = tempfile::tempdir().unwrap();
        let lt = crate::Lingtai::open(dir.path()).unwrap();
        // 建单：跨用户
        let h = lt
            .store
            .create_handoff(&NewHandoff {
                from_user: "alice".into(),
                from_machine: Some("mac-1".into()),
                from_agent: Some("claude-code".into()),
                to_user: "bob".into(),
                to_machine: None,
                to_agent: None,
                note: serde_json::json!({"state":"s","decisions":"d","next_steps":"n","pitfalls":"p"}),
                docs: serde_json::json!([{"name":"spec.md","path":"docs/spec.md","content":"# spec"}]),
                memory_snapshots: serde_json::json!([{"id":"01X","type":"semantic","title":"t","body":"b","src_scope":"personal:alice"}]),
                session_refs: serde_json::json!([{"machine":"mac-1","session_id":"abc"}]),
                parent_handoff_id: None,
            })
            .await
            .unwrap();
        assert_eq!(h.status, HandoffStatus::Pending);
        assert!(!h.id.is_empty());
        assert!(!h.created_at.is_empty());
        // 状态机
        let h2 = lt
            .store
            .set_handoff_status(&h.id, HandoffStatus::Accepted, "bob")
            .await
            .unwrap();
        assert_eq!(h2.status, HandoffStatus::Accepted);
        assert!(h2.accepted_at.is_some());
        assert!(h2.closed_at.is_none(), "accepted 不封 closed_at");
        // 非法转移：pending 才能接受 → accepted→accepted 拒（Invalid）
        let err = lt
            .store
            .set_handoff_status(&h.id, HandoffStatus::Accepted, "bob")
            .await
            .unwrap_err();
        assert!(
            matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Invalid(_))),
            "同态重复转移应 Invalid：{err:#}"
        );
        // 同工作位 400（Invalid）
        let err = lt
            .store
            .create_handoff(&NewHandoff {
                from_user: "alice".into(),
                from_machine: Some("mac-1".into()),
                from_agent: None,
                to_user: "alice".into(),
                to_machine: Some("mac-1".into()),
                to_agent: None,
                note: serde_json::json!({"state":"","decisions":"","next_steps":"","pitfalls":""}),
                docs: serde_json::json!([]),
                memory_snapshots: serde_json::json!([]),
                session_refs: serde_json::json!([]),
                parent_handoff_id: None,
            })
            .await
            .unwrap_err();
        assert!(
            matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Invalid(_))),
            "同工作位建单应 Invalid：{err:#}"
        );
        // 同人跨机合法（machine 不同）
        lt.store
            .create_handoff(&NewHandoff {
                from_user: "alice".into(),
                from_machine: Some("mac-1".into()),
                from_agent: None,
                to_user: "alice".into(),
                to_machine: Some("mac-2".into()),
                to_agent: None,
                note: serde_json::json!({"state":"","decisions":"","next_steps":"","pitfalls":""}),
                docs: serde_json::json!([]),
                memory_snapshots: serde_json::json!([]),
                session_refs: serde_json::json!([]),
                parent_handoff_id: None,
            })
            .await
            .unwrap();
        // 列表方向 + status 过滤（alice 的 outbox 同时含同人跨机单——
        // brief 草稿预期 1 漏计了该单，正确实现下应为 2）
        let inbox = lt
            .store
            .list_handoffs(
                "bob",
                "in",
                &[HandoffStatus::Pending, HandoffStatus::Accepted],
            )
            .await
            .unwrap();
        assert_eq!(inbox.len(), 1);
        let out = lt
            .store
            .list_handoffs(
                "alice",
                "out",
                &[HandoffStatus::Pending, HandoffStatus::Accepted],
            )
            .await
            .unwrap();
        assert_eq!(out.len(), 2, "跨用户单 + 同人跨机单都在 alice 的 outbox");
        assert!(out.iter().any(|r| r.id == h.id));
        // done 收权后活跃过滤不含（并封 closed_at）
        let h3 = lt
            .store
            .set_handoff_status(&h.id, HandoffStatus::Done, "alice")
            .await
            .unwrap();
        assert_eq!(h3.status, HandoffStatus::Done);
        assert!(h3.closed_at.is_some());
        let inbox2 = lt
            .store
            .list_handoffs(
                "bob",
                "in",
                &[HandoffStatus::Pending, HandoffStatus::Accepted],
            )
            .await
            .unwrap();
        assert!(inbox2.is_empty());
    }

    /// M46 放行查询（Task 5 消费）：活跃单（pending/accepted）+
    /// to_user/from_user/machine/session_id 四元全中 → true；任一不匹配
    /// 或单已终态（done 收权）→ false。
    #[tokio::test]
    async fn handoff_reachable_positive_and_negative_gates() {
        let dir = tempfile::tempdir().unwrap();
        let lt = crate::Lingtai::open(dir.path()).unwrap();
        let h = lt
            .store
            .create_handoff(&NewHandoff {
                from_user: "alice".into(),
                from_machine: Some("mac-1".into()),
                from_agent: None,
                to_user: "bob".into(),
                to_machine: None,
                to_agent: None,
                note: serde_json::json!({"state":"","decisions":"","next_steps":"","pitfalls":""}),
                docs: serde_json::json!([]),
                memory_snapshots: serde_json::json!([]),
                session_refs: serde_json::json!([{"machine":"mac-1","session_id":"abc"}]),
                parent_handoff_id: None,
            })
            .await
            .unwrap();
        // 活跃单 + 四元全中
        assert!(
            lt.store
                .handoff_reachable("bob", "alice", "mac-1", "abc")
                .await
                .unwrap()
        );
        // to_user 不匹配（非受赠人）
        assert!(
            !lt.store
                .handoff_reachable("carol", "alice", "mac-1", "abc")
                .await
                .unwrap()
        );
        // from_user 不匹配（row_owner 非发起人）
        assert!(
            !lt.store
                .handoff_reachable("bob", "carol", "mac-1", "abc")
                .await
                .unwrap()
        );
        // session_refs 三元不命中（machine / session_id 各自不中）
        assert!(
            !lt.store
                .handoff_reachable("bob", "alice", "mac-2", "abc")
                .await
                .unwrap()
        );
        assert!(
            !lt.store
                .handoff_reachable("bob", "alice", "mac-1", "xyz")
                .await
                .unwrap()
        );
        // done 收权后不再放行（状态机：pending→accepted→done 两步走）
        lt.store
            .set_handoff_status(&h.id, HandoffStatus::Accepted, "bob")
            .await
            .unwrap();
        lt.store
            .set_handoff_status(&h.id, HandoffStatus::Done, "alice")
            .await
            .unwrap();
        assert!(
            !lt.store
                .handoff_reachable("bob", "alice", "mac-1", "abc")
                .await
                .unwrap()
        );
    }

    /// M46 补充面（Task 3/5/6 依赖的签名面）：parent 悬空拒绝 → parent
    /// 在场续交链合法 → get 往返（JSON 列完整）→ "all" 方向两向并集 →
    /// 超管全量（空切片 = 不过滤）→ redirect 改派（清 to_machine/agent）
    /// → cancelled 封 closed_at → 终态 redirect 拒 → username 白名单拒。
    #[tokio::test]
    async fn handoff_redirect_cancel_all_and_parent_guards() {
        let dir = tempfile::tempdir().unwrap();
        let lt = crate::Lingtai::open(dir.path()).unwrap();
        let h = lt
            .store
            .create_handoff(&NewHandoff {
                from_user: "alice".into(),
                from_machine: Some("mac-1".into()),
                from_agent: None,
                to_user: "bob".into(),
                to_machine: Some("mac-9".into()),
                to_agent: None,
                note: serde_json::json!({"state":"","decisions":"","next_steps":"","pitfalls":""}),
                docs: serde_json::json!([]),
                memory_snapshots: serde_json::json!([]),
                session_refs: serde_json::json!([{"machine":"mac-1","session_id":"abc"}]),
                parent_handoff_id: None,
            })
            .await
            .unwrap();
        // parent 悬空拒绝
        let err = lt
            .store
            .create_handoff(&NewHandoff {
                from_user: "bob".into(),
                from_machine: None,
                from_agent: None,
                to_user: "carol".into(),
                to_machine: None,
                to_agent: None,
                note: serde_json::json!({"state":"","decisions":"","next_steps":"","pitfalls":""}),
                docs: serde_json::json!([]),
                memory_snapshots: serde_json::json!([]),
                session_refs: serde_json::json!([]),
                parent_handoff_id: Some("ghost".into()),
            })
            .await
            .unwrap_err();
        assert!(
            matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Invalid(_))),
            "parent 悬空应 Invalid：{err:#}"
        );
        // parent 在场 → 续交链合法（bob 再交 carol）
        let child = lt
            .store
            .create_handoff(&NewHandoff {
                from_user: "bob".into(),
                from_machine: None,
                from_agent: None,
                to_user: "carol".into(),
                to_machine: None,
                to_agent: None,
                note: serde_json::json!({"state":"","decisions":"","next_steps":"","pitfalls":""}),
                docs: serde_json::json!([]),
                memory_snapshots: serde_json::json!([]),
                session_refs: serde_json::json!([]),
                parent_handoff_id: Some(h.id.clone()),
            })
            .await
            .unwrap();
        assert_eq!(child.parent_handoff_id.as_deref(), Some(h.id.as_str()));
        // get 往返：JSON 列完整
        let got = lt.store.get_handoff(&h.id).await.unwrap().unwrap();
        assert_eq!(got.note, h.note);
        assert_eq!(got.session_refs, h.session_refs);
        assert_eq!(got.to_machine.as_deref(), Some("mac-9"));
        // "all" 方向：bob 两向并集 = 收件箱 h + 发件箱 child
        let all = lt
            .store
            .list_handoffs("bob", "all", &[HandoffStatus::Pending])
            .await
            .unwrap();
        assert_eq!(all.len(), 2, "all = in ∪ out");
        // 超管全量：空切片 = 不过滤，两单都在
        let everything = lt.store.list_handoffs_all(&[]).await.unwrap();
        assert_eq!(everything.len(), 2);
        // redirect 改派：to_user 换新、to_machine/to_agent 清空（R-M46-4-2：
        // expect 态 CAS——serve 按"授权判定时所读状态"传期望态）
        let redirected = lt
            .store
            .redirect_handoff(&h.id, "carol", HandoffStatus::Pending, "bob")
            .await
            .unwrap();
        assert_eq!(redirected.to_user, "carol");
        assert_eq!(redirected.to_machine, None);
        assert_eq!(redirected.to_agent, None);
        assert!(
            lt.store
                .list_handoffs("carol", "in", &[HandoffStatus::Pending])
                .await
                .unwrap()
                .len()
                == 2,
            "carol 收件箱 = 改派单 + 续交单"
        );
        // cancelled：pending → cancelled 合法并封 closed_at
        let cancelled = lt
            .store
            .set_handoff_status(&child.id, HandoffStatus::Cancelled, "bob")
            .await
            .unwrap();
        assert_eq!(cancelled.status, HandoffStatus::Cancelled);
        assert!(cancelled.closed_at.is_some());
        assert!(
            cancelled.accepted_at.is_none(),
            "未接手撤单不留 accepted_at"
        );
        // 终态再动一律拒：cancelled → accepted / redirect 都 Invalid
        for to in [HandoffStatus::Accepted, HandoffStatus::Cancelled] {
            let err = lt
                .store
                .set_handoff_status(&child.id, to, "bob")
                .await
                .unwrap_err();
            assert!(
                matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Invalid(_))),
                "终态 → {to:?} 应 Invalid：{err:#}"
            );
        }
        let err = lt
            .store
            .redirect_handoff(&child.id, "dave", HandoffStatus::Pending, "bob")
            .await
            .unwrap_err();
        assert!(
            matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Invalid(_))),
            "终态 redirect 应 Invalid：{err:#}"
        );
        // R-M46-4-2 CAS 拒绝用例（并发语义模拟）：期望态与当前态不符 →
        // Invalid（0 行命中——serve 转 409，客户端重读重判）
        let err = lt
            .store
            .redirect_handoff(&h.id, "dave", HandoffStatus::Accepted, "bob")
            .await
            .unwrap_err();
        assert!(
            matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Invalid(_))),
            "CAS 拒绝：期望 accepted 实际 pending 应 Invalid：{err:#}"
        );
        lt.store
            .set_handoff_status(&h.id, HandoffStatus::Accepted, "bob")
            .await
            .unwrap();
        let err = lt
            .store
            .redirect_handoff(&h.id, "dave", HandoffStatus::Pending, "bob")
            .await
            .unwrap_err();
        assert!(
            matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Invalid(_))),
            "CAS 拒绝：期望 pending 实际 accepted（并发 accept 翻态后旧读值）\
             应 Invalid：{err:#}"
        );
        // CAS 命中：expect=accepted 与当前一致 → 改派成功
        let accepted_redirect = lt
            .store
            .redirect_handoff(&h.id, "dave", HandoffStatus::Accepted, "bob")
            .await
            .unwrap();
        assert_eq!(accepted_redirect.to_user, "dave");
        // redirect username 白名单（大写拒——同 serve auth::valid_username 口径）
        let err = lt
            .store
            .redirect_handoff(&h.id, "Carol", HandoffStatus::Accepted, "bob")
            .await
            .unwrap_err();
        assert!(
            matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Invalid(_))),
            "username 白名单外应 Invalid：{err:#}"
        );
    }
}
