//! StoreBackend 薄桥：on_blocking_pool 包装逐法委托固有真体（整块原样）。
//! 镜像：`pg/backend_bridge.rs`
use super::*;

/// async 数据面桥接：每个 trait 方法克隆句柄（廉价，Arc 共享连接）并把
/// 参数转为 owned 后移进阻塞线程池执行同步 DAO——语义与同步方法逐字
/// 相同（同一函数体），仅执行线程不同。
#[async_trait::async_trait]
impl StoreBackend for SqliteStore {
    async fn add_memory(&self, m: &NewMemory) -> anyhow::Result<Memory> {
        let store = self.clone();
        let m = m.clone();
        on_blocking_pool(move || store.add_memory(&m)).await
    }

    async fn get_memory(&self, id: &str) -> anyhow::Result<Option<Memory>> {
        let store = self.clone();
        let id = id.to_string();
        on_blocking_pool(move || store.get_memory(&id)).await
    }

    async fn get_memory_quiet(&self, id: &str) -> anyhow::Result<Option<Memory>> {
        let store = self.clone();
        let id = id.to_string();
        on_blocking_pool(move || store.get_memory_quiet(&id)).await
    }

    /// as-of 历史读（trait 面）：转发同步实现
    /// [`SqliteStore::get_memory_as_of`]（含当前行 quiet 语义契约）。
    async fn get_memory_as_of(
        &self,
        id: &str,
        at: &str,
    ) -> anyhow::Result<Option<(Memory, Option<i64>)>> {
        let store = self.clone();
        let id = id.to_string();
        let at = at.to_string();
        on_blocking_pool(move || store.get_memory_as_of(&id, &at)).await
    }

    async fn touch_accessed(&self, ids: &[String]) -> anyhow::Result<()> {
        let store = self.clone();
        let ids = ids.to_vec();
        on_blocking_pool(move || store.touch_accessed(&ids)).await
    }

    async fn update_memory(
        &self,
        id: &str,
        m: &NewMemory,
        actor: &str,
        reason: &str,
    ) -> anyhow::Result<Memory> {
        let store = self.clone();
        let id = id.to_string();
        let m = m.clone();
        let actor = actor.to_string();
        let reason = reason.to_string();
        on_blocking_pool(move || store.update_memory(&id, &m, &actor, &reason)).await
    }

    async fn set_status(
        &self,
        id: &str,
        status: MemoryStatus,
        actor: &str,
        reason: &str,
        expected_scope: Option<&str>,
    ) -> anyhow::Result<Memory> {
        let store = self.clone();
        let id = id.to_string();
        let actor = actor.to_string();
        let reason = reason.to_string();
        let expected_scope = expected_scope.map(|s| s.to_string());
        on_blocking_pool(move || {
            store.set_status(&id, status, &actor, &reason, expected_scope.as_deref())
        })
        .await
    }

    async fn list_memories(
        &self,
        type_: Option<&[MemoryType]>,
        status: Option<&MemoryStatus>,
        scope: Option<&[String]>,
        not_type: Option<&[MemoryType]>,
        not_scope: Option<&[String]>,
        limit: u32,
        offset: u32,
    ) -> anyhow::Result<Vec<Memory>> {
        StoreBackend::list_memories_ranged(
            self,
            type_,
            status,
            scope,
            not_type,
            not_scope,
            None,
            None,
            None,
            false,
            None,
            MemoryOrder::ModifiedAtDesc,
            limit,
            offset,
        )
        .await
    }

    /// 时间区间列表（trait 面）：既有过滤栈与发生时间闭区间的
    /// AND 组合下推进 WHERE（同步实现 [`SqliteStore::list_memories_ranged`]
    /// 的语义契约）；view/range 为 None 时对应谓词不参与；exclude_expired
    /// true = 滤 TTL 过期行（缺省调用面传 false 零漂移）。
    /// not_type/not_scope NOT 排除同栈下推。order 排序键白名单闭集
    /// （M113/R7-I③，缺省 ModifiedAtDesc 零漂移）。
    async fn list_memories_ranged(
        &self,
        type_: Option<&[MemoryType]>,
        status: Option<&MemoryStatus>,
        scope: Option<&[String]>,
        not_type: Option<&[MemoryType]>,
        not_scope: Option<&[String]>,
        tags: Option<&[String]>,
        view: Option<&ScopeView>,
        range: Option<&TimeRange>,
        exclude_expired: bool,
        pinned: Option<bool>,
        order: MemoryOrder,
        limit: u32,
        offset: u32,
    ) -> anyhow::Result<Vec<Memory>> {
        let store = self.clone();
        let type_ = type_.map(|t| t.to_vec());
        let status = status.cloned();
        let scope = scope.map(|s| s.to_vec());
        let not_type = not_type.map(|t| t.to_vec());
        let not_scope = not_scope.map(|s| s.to_vec());
        let tags = tags.map(|t| t.to_vec());
        let view = view.cloned();
        let range = range.cloned();
        on_blocking_pool(move || {
            store.list_memories_ranged(
                type_.as_deref(),
                status.as_ref(),
                scope.as_deref(),
                not_type.as_deref(),
                not_scope.as_deref(),
                tags.as_deref(),
                view.as_ref(),
                range.as_ref(),
                exclude_expired,
                pinned,
                order,
                limit,
                offset,
            )
        })
        .await
    }

    async fn list_versions(&self, id: &str) -> anyhow::Result<Vec<VersionRow>> {
        let store = self.clone();
        let id = id.to_string();
        on_blocking_pool(move || store.list_versions(&id)).await
    }

    /// `?source=` 窄查询（语义契约见 trait 面）：同步实现
    /// [`SqliteStore::list_memories_by_source`]。
    async fn list_memories_by_source(
        &self,
        source_prefix: &str,
        view: Option<&ScopeView>,
        status: Option<&MemoryStatus>,
        limit: u32,
        offset: u32,
    ) -> anyhow::Result<Vec<Memory>> {
        let store = self.clone();
        let source_prefix = source_prefix.to_string();
        let view = view.cloned();
        let status = status.cloned();
        on_blocking_pool(move || {
            store.list_memories_by_source(
                &source_prefix,
                view.as_ref(),
                status.as_ref(),
                limit,
                offset,
            )
        })
        .await
    }

    /// TTL 门：EXISTS 走 v21 部分索引（O(1)）。
    async fn has_ttl_memories(&self) -> anyhow::Result<bool> {
        let store = self.clone();
        on_blocking_pool(move || {
            store
                .inner
                .conn
                .lock()
                .unwrap()
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM memories WHERE expires_at IS NOT NULL)",
                    [],
                    |r| r.get::<_, bool>(0),
                )
                .context("check ttl memories presence")
        })
        .await
    }

    // ---- prospective 四原语 trait 面（blocking 池桥接） ----

    /// 到期候选批（trait 契约见
    /// [`StoreBackend::list_due_triggers`]）。
    async fn list_due_triggers(&self, now: &str, batch: u32) -> anyhow::Result<Vec<Memory>> {
        let store = self.clone();
        let now = now.to_string();
        on_blocking_pool(move || store.list_due_triggers(&now, batch)).await
    }

    /// fire 单事务（trait 契约见
    /// [`StoreBackend::fire_due_triggers`]）。
    async fn fire_due_triggers(&self, ids: &[String], now: &str) -> anyhow::Result<u64> {
        let store = self.clone();
        let ids = ids.to_vec();
        let now = now.to_string();
        on_blocking_pool(move || store.fire_due_triggers(&ids, &now)).await
    }

    /// ack 消费确认（trait 契约见 [`StoreBackend::ack_trigger`]）。
    async fn ack_trigger(&self, id: &str, actor: &str) -> anyhow::Result<u64> {
        let store = self.clone();
        let id = id.to_string();
        let actor = actor.to_string();
        on_blocking_pool(move || store.ack_trigger(&id, &actor)).await
    }

    /// stats 两键（trait 契约见
    /// [`StoreBackend::prospective_stats`]）。
    async fn prospective_stats(&self, now: &str) -> anyhow::Result<(u64, u64)> {
        let store = self.clone();
        let now = now.to_string();
        on_blocking_pool(move || store.prospective_stats(&now)).await
    }

    /// 到期目录批（trait 契约见
    /// [`StoreBackend::list_fired_triggers`]）。
    async fn list_fired_triggers(
        &self,
        now: &str,
        window_secs: u64,
        scope: Option<&str>,
        limit: u32,
    ) -> anyhow::Result<Vec<Memory>> {
        let store = self.clone();
        let now = now.to_string();
        let scope = scope.map(str::to_string);
        on_blocking_pool(move || {
            store.list_fired_triggers(&now, window_secs, scope.as_deref(), limit)
        })
        .await
    }

    async fn rollback_memory(
        &self,
        id: &str,
        version_no: i64,
        actor: &str,
        _expected_latest_version: Option<i64>,
    ) -> anyhow::Result<RolledBack> {
        let store = self.clone();
        let id = id.to_string();
        let actor = actor.to_string();
        on_blocking_pool(move || {
            store.rollback_memory(&id, version_no, &actor, _expected_latest_version)
        })
        .await
    }

    async fn restore_archived(
        &self,
        id: &str,
        actor: &str,
        _expected_latest_version: Option<i64>,
    ) -> anyhow::Result<Restored> {
        let store = self.clone();
        let id = id.to_string();
        let actor = actor.to_string();
        on_blocking_pool(move || store.restore_archived(&id, &actor, _expected_latest_version))
            .await
    }

    async fn propose_memory_edit(
        &self,
        target_id: &str,
        patch: &ProposalPatch,
    ) -> anyhow::Result<Memory> {
        let store = self.clone();
        let target_id = target_id.to_string();
        let patch = patch.clone();
        on_blocking_pool(move || store.propose_memory_edit(&target_id, &patch)).await
    }

    async fn propose_memory_deprecation(
        &self,
        target_id: &str,
        reason: &str,
    ) -> anyhow::Result<Memory> {
        let store = self.clone();
        let target_id = target_id.to_string();
        let reason = reason.to_string();
        on_blocking_pool(move || store.propose_memory_deprecation(&target_id, &reason)).await
    }

    async fn apply_memory_proposal(
        &self,
        proposal_id: &str,
        actor: &str,
        reason: &str,
        expected_target_pinned: Option<bool>,
        _expected_proposal_version: Option<i64>,
    ) -> anyhow::Result<Memory> {
        let store = self.clone();
        let proposal_id = proposal_id.to_string();
        let actor = actor.to_string();
        let reason = reason.to_string();
        on_blocking_pool(move || {
            store.apply_memory_proposal(
                &proposal_id,
                &actor,
                &reason,
                expected_target_pinned,
                _expected_proposal_version,
            )
        })
        .await
    }

    async fn upsert_transcript_tristate_timed(
        &self,
        t: &NewTranscript,
        at: Option<&str>,
    ) -> anyhow::Result<TranscriptUpsert> {
        let store = self.clone();
        let t = t.clone();
        let at = at.map(str::to_string);
        on_blocking_pool(move || store.upsert_transcript_tristate(&t, at.as_deref())).await
    }

    async fn get_transcript(&self, id: &str) -> anyhow::Result<Option<TranscriptRecord>> {
        let store = self.clone();
        let id = id.to_string();
        on_blocking_pool(move || store.get_transcript(&id)).await
    }

    async fn latest_transcript_for(
        &self,
        owner: &str,
        machine: &str,
        session_id: &str,
    ) -> anyhow::Result<Option<TranscriptRecord>> {
        let store = self.clone();
        let (owner, machine, session_id) = (
            owner.to_string(),
            machine.to_string(),
            session_id.to_string(),
        );
        on_blocking_pool(move || store.latest_transcript_for(&owner, &machine, &session_id)).await
    }

    async fn unprocessed_transcripts(
        &self,
        after_id: Option<&str>,
        limit: u32,
        include_untrusted: bool,
    ) -> anyhow::Result<Vec<TranscriptRecord>> {
        let store = self.clone();
        let after_id = after_id.map(str::to_string);
        on_blocking_pool(move || {
            store.unprocessed_transcripts(after_id.as_deref(), limit, include_untrusted)
        })
        .await
    }

    async fn transcript_owners(&self) -> anyhow::Result<Vec<String>> {
        let store = self.clone();
        on_blocking_pool(move || store.transcript_owners()).await
    }

    /// trait [`StoreBackend::purge_expired_transcripts_ids`] 桥接。
    async fn purge_expired_transcripts_ids(
        &self,
        retention_days: u32,
        batch: u32,
        now_rfc3339: &str,
        default_user: &str,
    ) -> anyhow::Result<Vec<String>> {
        let store = self.clone();
        let (days, batch, now, default_user) = (
            retention_days,
            batch,
            now_rfc3339.to_string(),
            default_user.to_string(),
        );
        on_blocking_pool(move || {
            store.purge_expired_transcripts_ids(days, batch, &now, &default_user)
        })
        .await
    }

    /// trait [`StoreBackend::count_expired_transcripts`] 桥接。
    async fn count_expired_transcripts(
        &self,
        retention_days: u32,
        now_rfc3339: &str,
        default_user: &str,
    ) -> anyhow::Result<u64> {
        let store = self.clone();
        let (days, now, default_user) = (
            retention_days,
            now_rfc3339.to_string(),
            default_user.to_string(),
        );
        on_blocking_pool(move || store.count_expired_transcripts(days, &now, &default_user)).await
    }

    /// trait [`StoreBackend::tombstone_transcript_sessions`]
    /// 桥接（docs 摄取孤儿清理的行级清空面）。
    async fn tombstone_transcript_sessions(
        &self,
        owner: &str,
        machine: &str,
        session_ids: &[String],
        now_rfc3339: &str,
    ) -> anyhow::Result<Vec<String>> {
        let store = self.clone();
        let (owner, machine) = (owner.to_string(), machine.to_string());
        let (sids, now) = (session_ids.to_vec(), now_rfc3339.to_string());
        on_blocking_pool(move || store.tombstone_transcript_sessions(&owner, &machine, &sids, &now))
            .await
    }

    /// per-user 导出投影：同步实现
    /// [`SqliteStore::export_user_data`] 的语义契约（trait 文档同语义）。
    async fn export_user_data(&self, username: &str) -> anyhow::Result<ExportBundle> {
        let store = self.clone();
        let username = username.to_string();
        on_blocking_pool(move || store.export_user_data(&username)).await
    }

    /// 分层抹除：同步实现
    /// [`SqliteStore::purge_user_data`] 的语义契约（trait 文档同语义）。
    async fn purge_user_data(
        &self,
        username: &str,
        scope: PurgeScope,
        operator: &str,
    ) -> anyhow::Result<PurgeCounts> {
        let store = self.clone();
        let username = username.to_string();
        let operator = operator.to_string();
        on_blocking_pool(move || store.purge_user_data(&username, scope, &operator)).await
    }

    async fn recent_active_episodic(&self, limit: u32) -> anyhow::Result<Vec<Memory>> {
        let store = self.clone();
        on_blocking_pool(move || store.recent_active_episodic(limit)).await
    }

    async fn get_dream_state(&self, key: &str) -> anyhow::Result<Option<String>> {
        let store = self.clone();
        let key = key.to_string();
        on_blocking_pool(move || store.get_dream_state(&key)).await
    }

    async fn set_dream_state(&self, key: &str, value: &str) -> anyhow::Result<()> {
        let store = self.clone();
        let key = key.to_string();
        let value = value.to_string();
        on_blocking_pool(move || store.set_dream_state(&key, &value)).await
    }

    /// transcripts 列表/检索：同步实现
    /// [`SqliteStore::list_transcripts`] 的语义契约。
    async fn list_transcripts(
        &self,
        filter: &TranscriptFilter,
        limit: u32,
        offset: u32,
    ) -> anyhow::Result<Vec<TranscriptSummary>> {
        let store = self.clone();
        let filter = filter.clone();
        on_blocking_pool(move || store.list_transcripts(&filter, limit, offset)).await
    }

    async fn list_acl(&self) -> anyhow::Result<Vec<AclRow>> {
        let store = self.clone();
        on_blocking_pool(move || store.list_acl()).await
    }

    async fn set_acl(&self, scope: &str, user: &str, role: Role) -> anyhow::Result<()> {
        let store = self.clone();
        let scope = scope.to_string();
        let user = user.to_string();
        on_blocking_pool(move || store.set_acl(&scope, &user, role)).await
    }

    async fn delete_acl(&self, scope: &str, user: &str) -> anyhow::Result<()> {
        let store = self.clone();
        let scope = scope.to_string();
        let user = user.to_string();
        on_blocking_pool(move || store.delete_acl(&scope, &user)).await
    }

    async fn create_login_code(&self, code: &NewLoginCode) -> anyhow::Result<LoginCodeRow> {
        let store = self.clone();
        let code = code.clone();
        on_blocking_pool(move || store.create_login_code(&code)).await
    }

    async fn consume_login_code(&self, code: &str) -> anyhow::Result<Option<LoginCodeRow>> {
        let store = self.clone();
        let code = code.to_string();
        on_blocking_pool(move || store.consume_login_code(&code)).await
    }

    // ---- project_team DAO trait 桥（阻塞池转发） ----

    async fn list_project_team(&self) -> anyhow::Result<Vec<ProjectTeamRow>> {
        let store = self.clone();
        on_blocking_pool(move || store.list_project_team()).await
    }

    async fn set_project_team(&self, project: &str, team: &str) -> anyhow::Result<()> {
        let store = self.clone();
        let project = project.to_string();
        let team = team.to_string();
        on_blocking_pool(move || store.set_project_team(&project, &team)).await
    }

    async fn delete_project_team(&self, project: &str) -> anyhow::Result<()> {
        let store = self.clone();
        let project = project.to_string();
        on_blocking_pool(move || store.delete_project_team(&project)).await
    }

    // ---- team_members + scope_meta DAO trait 桥(阻塞池转发) ----

    async fn list_team_members(&self) -> anyhow::Result<Vec<TeamMemberRow>> {
        let store = self.clone();
        on_blocking_pool(move || store.list_team_members()).await
    }

    async fn upsert_team_member(&self, team: &str, user: &str, role: Role) -> anyhow::Result<()> {
        let store = self.clone();
        let team = team.to_string();
        let user = user.to_string();
        on_blocking_pool(move || store.upsert_team_member(&team, &user, role)).await
    }

    async fn delete_team_member(&self, team: &str, user: &str) -> anyhow::Result<()> {
        let store = self.clone();
        let team = team.to_string();
        let user = user.to_string();
        on_blocking_pool(move || store.delete_team_member(&team, &user)).await
    }

    async fn list_scope_meta(&self) -> anyhow::Result<Vec<ScopeMetaRow>> {
        let store = self.clone();
        on_blocking_pool(move || store.list_scope_meta()).await
    }

    async fn upsert_scope_meta(
        &self,
        scope: &str,
        visibility: Visibility,
        name: Option<&str>,
        note: Option<&str>,
    ) -> anyhow::Result<()> {
        let store = self.clone();
        let scope = scope.to_string();
        let name = name.map(str::to_string);
        let note = note.map(str::to_string);
        on_blocking_pool(move || {
            store.upsert_scope_meta(&scope, visibility, name.as_deref(), note.as_deref())
        })
        .await
    }

    async fn delete_scope_meta(&self, scope: &str) -> anyhow::Result<()> {
        let store = self.clone();
        let scope = scope.to_string();
        on_blocking_pool(move || store.delete_scope_meta(&scope)).await
    }

    // ---- users DAO trait 桥（阻塞池转发） ----

    async fn find_user_by_token_hash(
        &self,
        token_hash: &str,
    ) -> anyhow::Result<Option<UserRecord>> {
        let store = self.clone();
        let token_hash = token_hash.to_string();
        on_blocking_pool(move || store.find_user_by_token_hash(&token_hash)).await
    }

    async fn get_user(&self, username: &str) -> anyhow::Result<Option<UserRecord>> {
        let store = self.clone();
        let username = username.to_string();
        on_blocking_pool(move || store.get_user(&username)).await
    }

    async fn list_users(&self) -> anyhow::Result<Vec<UserRecord>> {
        let store = self.clone();
        on_blocking_pool(move || store.list_users()).await
    }

    async fn create_user(
        &self,
        username: &str,
        token_hash: &str,
        is_admin: bool,
        expires_at: Option<&str>,
    ) -> anyhow::Result<()> {
        let store = self.clone();
        let username = username.to_string();
        let token_hash = token_hash.to_string();
        let expires_at = expires_at.map(str::to_string);
        on_blocking_pool(move || {
            store.create_user(&username, &token_hash, is_admin, expires_at.as_deref())
        })
        .await
    }

    async fn issue_token(
        &self,
        username: &str,
        token_hash: &str,
        label: &str,
        expires_at: Option<&str>,
    ) -> anyhow::Result<i64> {
        let store = self.clone();
        let username = username.to_string();
        let token_hash = token_hash.to_string();
        let label = label.to_string();
        let expires_at = expires_at.map(str::to_string);
        on_blocking_pool(move || {
            store.issue_token(&username, &token_hash, &label, expires_at.as_deref())
        })
        .await
    }

    async fn list_tokens(&self, username: &str) -> anyhow::Result<Vec<TokenRecord>> {
        let store = self.clone();
        let username = username.to_string();
        on_blocking_pool(move || store.list_tokens(&username)).await
    }

    async fn revoke_token(&self, username: &str, id: i64) -> anyhow::Result<u64> {
        let store = self.clone();
        let username = username.to_string();
        on_blocking_pool(move || store.revoke_token(&username, id)).await
    }

    async fn reset_user_token(&self, username: &str, token_hash: &str) -> anyhow::Result<()> {
        let store = self.clone();
        let username = username.to_string();
        let token_hash = token_hash.to_string();
        on_blocking_pool(move || store.reset_user_token(&username, &token_hash)).await
    }

    async fn set_user_admin(&self, username: &str, is_admin: bool) -> anyhow::Result<bool> {
        let store = self.clone();
        let username = username.to_string();
        on_blocking_pool(move || store.set_user_admin(&username, is_admin)).await
    }

    async fn update_user_profile(
        &self,
        username: &str,
        display_name: Option<&str>,
        email: Option<&str>,
    ) -> anyhow::Result<bool> {
        let store = self.clone();
        let username = username.to_string();
        let display_name = display_name.map(str::to_string);
        let email = email.map(str::to_string);
        on_blocking_pool(move || {
            store.update_user_profile(&username, display_name.as_deref(), email.as_deref())
        })
        .await
    }

    async fn set_user_disabled(&self, username: &str, disabled: bool) -> anyhow::Result<()> {
        let store = self.clone();
        let username = username.to_string();
        on_blocking_pool(move || store.set_user_disabled(&username, disabled)).await
    }

    async fn disable_user_guard_last_admin(&self, username: &str) -> anyhow::Result<bool> {
        let store = self.clone();
        let username = username.to_string();
        on_blocking_pool(move || store.disable_user_guard_last_admin(&username)).await
    }

    async fn delete_user_cascade_guard_last_admin(&self, username: &str) -> anyhow::Result<bool> {
        let store = self.clone();
        let username = username.to_string();
        on_blocking_pool(move || store.delete_user_cascade_guard_last_admin(&username)).await
    }

    // ---- handoffs DAO trait 桥（阻塞池转发） ----

    async fn create_handoff(&self, h: &NewHandoff) -> anyhow::Result<HandoffRecord> {
        let store = self.clone();
        let h = h.clone();
        on_blocking_pool(move || store.create_handoff(&h)).await
    }

    async fn get_handoff(&self, id: &str) -> anyhow::Result<Option<HandoffRecord>> {
        let store = self.clone();
        let id = id.to_string();
        on_blocking_pool(move || store.get_handoff(&id)).await
    }

    async fn list_handoffs(
        &self,
        user: &str,
        my_teams: &[String],
        direction: &str,
        statuses: &[HandoffStatus],
    ) -> anyhow::Result<Vec<HandoffRecord>> {
        let store = self.clone();
        let user = user.to_string();
        let my_teams = my_teams.to_vec();
        let direction = direction.to_string();
        let statuses = statuses.to_vec();
        on_blocking_pool(move || store.list_handoffs(&user, &my_teams, &direction, &statuses)).await
    }

    async fn list_handoffs_all(
        &self,
        statuses: &[HandoffStatus],
    ) -> anyhow::Result<Vec<HandoffRecord>> {
        let store = self.clone();
        let statuses = statuses.to_vec();
        on_blocking_pool(move || store.list_handoffs_all(&statuses)).await
    }

    async fn set_handoff_status(
        &self,
        id: &str,
        to: HandoffStatus,
        actor: &str,
    ) -> anyhow::Result<HandoffRecord> {
        let store = self.clone();
        let id = id.to_string();
        let actor = actor.to_string();
        on_blocking_pool(move || store.set_handoff_status(&id, to, &actor)).await
    }

    async fn claim_handoff(
        &self,
        id: &str,
        claimer: &str,
        actor: &str,
    ) -> anyhow::Result<HandoffRecord> {
        let store = self.clone();
        let id = id.to_string();
        let claimer = claimer.to_string();
        let actor = actor.to_string();
        on_blocking_pool(move || store.claim_handoff(&id, &claimer, &actor)).await
    }

    async fn redirect_handoff(
        &self,
        id: &str,
        new_to_user: &str,
        expect_status: HandoffStatus,
        actor: &str,
    ) -> anyhow::Result<HandoffRecord> {
        let store = self.clone();
        let id = id.to_string();
        let new_to_user = new_to_user.to_string();
        let actor = actor.to_string();
        on_blocking_pool(move || store.redirect_handoff(&id, &new_to_user, expect_status, &actor))
            .await
    }

    async fn handoff_reachable(
        &self,
        to_user: &str,
        my_teams: &[String],
        row_owner: &str,
        machine: &str,
        session_id: &str,
    ) -> anyhow::Result<bool> {
        let store = self.clone();
        let to_user = to_user.to_string();
        let my_teams = my_teams.to_vec();
        let row_owner = row_owner.to_string();
        let machine = machine.to_string();
        let session_id = session_id.to_string();
        on_blocking_pool(move || {
            store.handoff_reachable(&to_user, &my_teams, &row_owner, &machine, &session_id)
        })
        .await
    }

    async fn upsert_vector(&self, memory_id: &str, dim: usize, vec: &[f32]) -> anyhow::Result<()> {
        let store = self.clone();
        let memory_id = memory_id.to_string();
        let vec = vec.to_vec();
        on_blocking_pool(move || store.upsert_vector(&memory_id, dim, &vec)).await
    }

    async fn upsert_vector_if_content(
        &self,
        memory_id: &str,
        dim: usize,
        vec: &[f32],
        title: Option<&str>,
        body: &str,
        model_fp: &str,
    ) -> anyhow::Result<bool> {
        let store = self.clone();
        let memory_id = memory_id.to_string();
        let vec = vec.to_vec();
        let title = title.map(str::to_string);
        let body = body.to_string();
        let model_fp = model_fp.to_string();
        on_blocking_pool(move || {
            store.upsert_vector_if_content(
                &memory_id,
                dim,
                &vec,
                title.as_deref(),
                &body,
                &model_fp,
            )
        })
        .await
    }

    async fn stale_vector_ids(&self, limit: usize, model_fp: &str) -> anyhow::Result<Vec<String>> {
        let store = self.clone();
        let model_fp = model_fp.to_string();
        on_blocking_pool(move || store.stale_vector_ids(limit, &model_fp)).await
    }

    async fn get_all_vectors(&self) -> anyhow::Result<Vec<(String, usize, Vec<f32>)>> {
        let store = self.clone();
        on_blocking_pool(move || store.get_all_vectors()).await
    }

    async fn knn(
        &self,
        query_vec: &[f32],
        k: usize,
        filter: &crate::backend::KnnFilter,
    ) -> anyhow::Result<Vec<(String, f32)>> {
        let store = self.clone();
        let query_vec = query_vec.to_vec();
        let filter = filter.clone();
        on_blocking_pool(move || store.knn(&query_vec, k, &filter)).await
    }

    /// 带时间区间的 KNN（trait 面）：发生时间闭区间并入逐候选
    /// 行判定（同步实现 [`SqliteStore::knn_ranged`] 的语义契约）；
    /// range = None 时与 [`StoreBackend::knn`] 同语义。
    async fn knn_ranged(
        &self,
        query_vec: &[f32],
        k: usize,
        filter: &crate::backend::KnnFilter,
        range: Option<&TimeRange>,
    ) -> anyhow::Result<Vec<(String, f32)>> {
        let store = self.clone();
        let query_vec = query_vec.to_vec();
        let filter = filter.clone();
        let range = range.cloned();
        on_blocking_pool(move || store.knn_ranged(&query_vec, k, &filter, range.as_ref())).await
    }

    // ---- transcripts 段向量三方法（阻塞池转发） ----

    async fn transcript_upsert_vec(
        &self,
        transcript_id: &str,
        embedding: &[f32],
    ) -> anyhow::Result<()> {
        let store = self.clone();
        let transcript_id = transcript_id.to_string();
        let embedding = embedding.to_vec();
        on_blocking_pool(move || store.transcript_upsert_vec(&transcript_id, &embedding)).await
    }

    async fn transcript_upsert_vec_live(
        &self,
        transcript_id: &str,
        embedding: &[f32],
    ) -> anyhow::Result<bool> {
        let store = self.clone();
        let transcript_id = transcript_id.to_string();
        let embedding = embedding.to_vec();
        on_blocking_pool(move || store.transcript_upsert_vec_live(&transcript_id, &embedding)).await
    }

    async fn transcript_delete_vec(&self, ids: &[&str]) -> anyhow::Result<()> {
        let store = self.clone();
        let ids = ids.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        on_blocking_pool(move || {
            store.transcript_delete_vec(&ids.iter().map(String::as_str).collect::<Vec<_>>())
        })
        .await
    }

    async fn transcript_knn(
        &self,
        qvec: &[f32],
        k: usize,
        owner: &str,
        range: Option<&TimeRange>,
    ) -> anyhow::Result<Vec<(String, f32)>> {
        let store = self.clone();
        let qvec = qvec.to_vec();
        let owner = owner.to_string();
        let range = range.cloned();
        on_blocking_pool(move || store.transcript_knn(&qvec, k, &owner, range.as_ref())).await
    }

    /// 段行批量回填（阻塞池转发）。
    async fn get_transcripts_by_ids(
        &self,
        ids: &[String],
    ) -> anyhow::Result<Vec<TranscriptRecord>> {
        let store = self.clone();
        let ids = ids.to_vec();
        on_blocking_pool(move || store.get_transcripts_by_ids(&ids)).await
    }

    /// 段邻查（阻塞池转发）。
    async fn transcript_neighbors(
        &self,
        seg_session_id: &str,
        owner: &str,
        machine: &str,
        adjacent: usize,
    ) -> anyhow::Result<Vec<TranscriptRecord>> {
        let store = self.clone();
        let seg = seg_session_id.to_string();
        let owner = owner.to_string();
        let machine = machine.to_string();
        on_blocking_pool(move || store.transcript_neighbors(&seg, &owner, &machine, adjacent)).await
    }

    async fn memories_without_vector(&self, limit: usize) -> anyhow::Result<Vec<String>> {
        let store = self.clone();
        on_blocking_pool(move || store.memories_without_vector(limit)).await
    }

    async fn memory_ids_after(
        &self,
        after_id: Option<&str>,
        limit: usize,
    ) -> anyhow::Result<Vec<String>> {
        let store = self.clone();
        let after_id = after_id.map(str::to_string);
        on_blocking_pool(move || store.memory_ids_after(after_id.as_deref(), limit)).await
    }

    async fn transcripts_without_vector(
        &self,
        after_id: Option<&str>,
        limit: usize,
    ) -> anyhow::Result<Vec<TranscriptRecord>> {
        let store = self.clone();
        let after_id = after_id.map(str::to_string);
        on_blocking_pool(move || store.transcripts_without_vector(after_id.as_deref(), limit)).await
    }

    async fn memories_by_source(&self, prefix: &str) -> anyhow::Result<Vec<String>> {
        let store = self.clone();
        let prefix = prefix.to_string();
        on_blocking_pool(move || store.memories_by_source(&prefix)).await
    }

    async fn memories_by_source_prefix(&self, prefix: &str) -> anyhow::Result<Vec<Memory>> {
        let store = self.clone();
        let prefix = prefix.to_string();
        on_blocking_pool(move || store.memories_by_source_prefix(&prefix)).await
    }

    async fn append_event(&self, e: &NewEvent) -> anyhow::Result<String> {
        let store = self.clone();
        let e = e.clone();
        on_blocking_pool(move || store.append_event(&e)).await
    }

    async fn list_recent_events(
        &self,
        limit: u32,
    ) -> anyhow::Result<Vec<(String, String, String, String)>> {
        let store = self.clone();
        on_blocking_pool(move || store.list_recent_events(limit)).await
    }

    async fn stats_counts(&self) -> anyhow::Result<StatsCounts> {
        let store = self.clone();
        on_blocking_pool(move || store.stats_counts()).await
    }

    /// 行数计数（trait 面 [`StoreBackend::count_memories_ranged`]，M113/
    /// R7-I② `X-Total-Count` 面）：同步实现进 blocking 池。
    async fn count_memories_ranged(
        &self,
        type_: Option<&[MemoryType]>,
        status: Option<&MemoryStatus>,
        scope: Option<&[String]>,
        not_type: Option<&[MemoryType]>,
        not_scope: Option<&[String]>,
        tags: Option<&[String]>,
        view: Option<&ScopeView>,
        range: Option<&TimeRange>,
        exclude_expired: bool,
        pinned: Option<bool>,
        source: Option<&str>,
    ) -> anyhow::Result<u64> {
        let store = self.clone();
        let type_ = type_.map(|t| t.to_vec());
        let status = status.cloned();
        let scope = scope.map(|s| s.to_vec());
        let not_type = not_type.map(|t| t.to_vec());
        let not_scope = not_scope.map(|s| s.to_vec());
        let tags = tags.map(|t| t.to_vec());
        let view = view.cloned();
        let range = range.cloned();
        let source = source.map(str::to_string);
        on_blocking_pool(move || {
            store.count_memories_ranged(
                type_.as_deref(),
                status.as_ref(),
                scope.as_deref(),
                not_type.as_deref(),
                not_scope.as_deref(),
                tags.as_deref(),
                view.as_ref(),
                range.as_ref(),
                exclude_expired,
                pinned,
                source.as_deref(),
            )
        })
        .await
    }

    /// 可见 scope facet（trait 面 [`StoreBackend::distinct_scopes`]，
    /// M113/R7-I① 下拉源）：同步实现进 blocking 池。
    async fn distinct_scopes(
        &self,
        view: Option<&ScopeView>,
        limit: u32,
    ) -> anyhow::Result<Vec<String>> {
        let store = self.clone();
        let view = view.cloned();
        on_blocking_pool(move || store.distinct_scopes(view.as_ref(), limit)).await
    }

    /// transcripts 行数计数（trait 面 [`StoreBackend::count_transcripts`]，
    /// M113/R7-I②）：同步实现进 blocking 池。
    async fn count_transcripts(&self, filter: &TranscriptFilter) -> anyhow::Result<u64> {
        let store = self.clone();
        let filter = filter.clone();
        on_blocking_pool(move || store.count_transcripts(&filter)).await
    }

    /// 事件按日计数（trait 面 [`StoreBackend::event_daily_counts`]，
    /// M113/R7-J 时序图数据源）：同步实现进 blocking 池。
    async fn event_daily_counts(
        &self,
        kinds: &[String],
        days: u32,
    ) -> anyhow::Result<Vec<(String, String, u64)>> {
        let store = self.clone();
        let kinds = kinds.to_vec();
        on_blocking_pool(move || store.event_daily_counts(&kinds, days)).await
    }

    async fn latest_event_payloads(
        &self,
        kinds: &[String],
    ) -> anyhow::Result<Vec<(String, Option<serde_json::Value>)>> {
        let store = self.clone();
        let kinds = kinds.to_vec();
        on_blocking_pool(move || store.latest_event_payloads(&kinds)).await
    }

    /// 按 kind 的最近事件桥接（`/review` 观测段读取口）。
    async fn list_events_by_kind(
        &self,
        kind: &str,
        limit: u32,
    ) -> anyhow::Result<Vec<crate::backend::Event>> {
        let store = self.clone();
        let kind = kind.to_string();
        on_blocking_pool(move || store.list_events_by_kind(&kind, limit)).await
    }

    /// 分级保留删除口桥接（治理调度器专用）。
    async fn prune_events(&self, kind: &str, before: &str) -> anyhow::Result<u64> {
        let store = self.clone();
        let kind = kind.to_string();
        let before = before.to_string();
        on_blocking_pool(move || store.prune_events(&kind, &before)).await
    }

    /// dream runs 读取口桥接（`GET /api/dream/runs` 两路由）。
    async fn list_dream_run_events(
        &self,
        run_id: Option<&str>,
        limit: u32,
    ) -> anyhow::Result<Vec<crate::backend::Event>> {
        let store = self.clone();
        let run_id = run_id.map(str::to_string);
        on_blocking_pool(move || store.list_dream_run_events(run_id.as_deref(), limit)).await
    }

    /// 审计浏览窗口桥接（trait 面
    /// [`StoreBackend::list_events_filtered`]，R8-C/M115）：过滤参数取
    /// owned 后进 blocking 池（借用面不入池，同桥内既有形态）。
    async fn list_events_filtered(
        &self,
        q: &crate::query_ir::EventQuery<'_>,
        offset: u32,
        limit: u32,
    ) -> anyhow::Result<(Vec<crate::backend::Event>, u64)> {
        let store = self.clone();
        let kinds = q.kinds.to_vec();
        let actor = q.actor.map(str::to_string);
        let range = q.range.cloned();
        let payload = q.payload.to_vec();
        on_blocking_pool(move || {
            let q = crate::query_ir::EventQuery {
                kinds: &kinds,
                actor: actor.as_deref(),
                range: range.as_ref(),
                payload: &payload,
            };
            store.list_events_filtered(&q, offset, limit)
        })
        .await
    }

    // ---- webhooks 六法桥接（v19）----

    async fn create_webhook(
        &self,
        url: &str,
        secret: &str,
        kinds: &[String],
    ) -> anyhow::Result<crate::backend::WebhookRecord> {
        let store = self.clone();
        let url = url.to_string();
        let secret = secret.to_string();
        let kinds = kinds.to_vec();
        on_blocking_pool(move || store.create_webhook(&url, &secret, &kinds)).await
    }

    async fn list_webhooks(&self) -> anyhow::Result<Vec<crate::backend::WebhookRecord>> {
        let store = self.clone();
        on_blocking_pool(move || store.list_webhooks()).await
    }

    async fn update_webhook(
        &self,
        id: &str,
        url: Option<&str>,
        kinds: Option<&[String]>,
        enabled: Option<bool>,
    ) -> anyhow::Result<Option<crate::backend::WebhookRecord>> {
        let store = self.clone();
        let id = id.to_string();
        let url = url.map(str::to_string);
        let kinds = kinds.map(|k| k.to_vec());
        on_blocking_pool(move || {
            store.update_webhook(&id, url.as_deref(), kinds.as_deref(), enabled)
        })
        .await
    }

    async fn delete_webhook(&self, id: &str) -> anyhow::Result<bool> {
        let store = self.clone();
        let id = id.to_string();
        on_blocking_pool(move || store.delete_webhook(&id)).await
    }

    async fn set_webhook_cursor(&self, id: &str, last_delivered_id: &str) -> anyhow::Result<()> {
        let store = self.clone();
        let id = id.to_string();
        let cursor = last_delivered_id.to_string();
        on_blocking_pool(move || store.set_webhook_cursor(&id, &cursor)).await
    }

    // ---- conflicts 矛盾裁决表三法桥接（v22 表） ----

    async fn insert_conflict(&self, c: &NewConflict) -> anyhow::Result<ConflictRecord> {
        let store = self.clone();
        let c = c.clone();
        on_blocking_pool(move || store.insert_conflict(&c)).await
    }

    async fn list_conflicts(
        &self,
        owner: Option<&str>,
        statuses: &[ConflictStatus],
        limit: u32,
        offset: u32,
    ) -> anyhow::Result<Vec<ConflictRecord>> {
        let store = self.clone();
        let owner = owner.map(str::to_string);
        let statuses = statuses.to_vec();
        on_blocking_pool(move || store.list_conflicts(owner.as_deref(), &statuses, limit, offset))
            .await
    }

    async fn open_proposal_for(&self, target_id: &str) -> anyhow::Result<Option<String>> {
        let store = self.clone();
        let id = target_id.to_string();
        on_blocking_pool(move || store.open_proposal_for(&id)).await
    }

    async fn get_conflict(&self, id: &str) -> anyhow::Result<Option<ConflictRecord>> {
        let store = self.clone();
        let id = id.to_string();
        on_blocking_pool(move || store.get_conflict(&id)).await
    }

    async fn resolve_conflict(
        &self,
        id: &str,
        to: ConflictStatus,
        resolution: &str,
        actor: &str,
        abandon: &[String],
        restore: &[String],
        reason: &str,
    ) -> anyhow::Result<ConflictResolution> {
        let store = self.clone();
        let id = id.to_string();
        let resolution = resolution.to_string();
        let actor = actor.to_string();
        let abandon = abandon.to_vec();
        let restore = restore.to_vec();
        let reason = reason.to_string();
        on_blocking_pool(move || {
            store.resolve_conflict(&id, to, &resolution, &actor, &abandon, &restore, &reason)
        })
        .await
    }

    async fn list_events_since(
        &self,
        after_id: &str,
        limit: u32,
    ) -> anyhow::Result<Vec<crate::backend::Event>> {
        let store = self.clone();
        let after_id = after_id.to_string();
        on_blocking_pool(move || store.list_events_since(&after_id, limit)).await
    }

    async fn delete_dream_state(&self, key: &str) -> anyhow::Result<()> {
        let store = self.clone();
        let key = key.to_string();
        on_blocking_pool(move || {
            let conn = store.inner.conn.lock().unwrap();
            conn.execute("DELETE FROM dream_state WHERE key = ?1", params![key])?;
            Ok(())
        })
        .await
    }

    /// trait [`StoreBackend::take_dream_state`] 桥接。
    async fn take_dream_state(&self, key: &str) -> anyhow::Result<Option<String>> {
        let store = self.clone();
        let key = key.to_string();
        on_blocking_pool(move || store.take_dream_state(&key)).await
    }

    /// trait [`StoreBackend::list_dream_state_prefix`] 桥接。
    async fn list_dream_state_prefix(&self, prefix: &str) -> anyhow::Result<Vec<(String, String)>> {
        let store = self.clone();
        let prefix = prefix.to_string();
        on_blocking_pool(move || {
            let conn = store.inner.conn.lock().unwrap();
            // 定长截取等值（substr 按字符计数，UTF-8 边界唯一性下与
            // 字节前缀等价）——不走 LIKE：键含文件路径，`%`/`_` 是合法
            // 文件名字符，通配域会误配
            let mut stmt = conn.prepare(
                "SELECT key, value FROM dream_state
                 WHERE substr(key, 1, length(?1)) = ?1
                 ORDER BY key ASC",
            )?;
            let rows = stmt
                .query_map(params![prefix], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows)
        })
        .await
    }

    /// by ids 批查桥接（图谱面节点元数据装配）。
    async fn memories_by_ids(&self, ids: &[String]) -> anyhow::Result<Vec<Memory>> {
        let store = self.clone();
        let ids = ids.to_vec();
        on_blocking_pool(move || store.memories_by_ids(&ids)).await
    }

    // ---- 实体图谱四法桥接 ----

    async fn upsert_entity(
        &self,
        name: &str,
        scope: &str,
        type_: Option<&str>,
    ) -> anyhow::Result<String> {
        let store = self.clone();
        let name = name.to_string();
        let scope = scope.to_string();
        let type_ = type_.map(str::to_string);
        on_blocking_pool(move || store.upsert_entity(&name, &scope, type_.as_deref())).await
    }

    async fn entities_for(
        &self,
        scope: &str,
        names: Option<&[String]>,
    ) -> anyhow::Result<Vec<Entity>> {
        let store = self.clone();
        let scope = scope.to_string();
        let names = names.map(<[String]>::to_vec);
        on_blocking_pool(move || store.entities_for(&scope, names.as_deref())).await
    }

    /// by ids 批查桥接（实体邻域装配精取）。trait 面
    /// `&[&str]` 借用集在此转持有（blocking pool 闭包 `'static` 界——
    /// `memories_by_ids` 桥接 `ids.to_vec()` 同款一次性成本）。
    async fn entities_by_ids(&self, scope: &str, ids: &[&str]) -> anyhow::Result<Vec<Entity>> {
        let store = self.clone();
        let scope = scope.to_string();
        let ids: Vec<String> = ids.iter().map(|s| s.to_string()).collect();
        on_blocking_pool(move || store.entities_by_ids(&scope, &ids)).await
    }

    async fn insert_relation(
        &self,
        src_id: &str,
        dst_id: &str,
        predicate: &str,
        source_memory_id: &str,
        scope: &str,
    ) -> anyhow::Result<()> {
        let store = self.clone();
        let src_id = src_id.to_string();
        let dst_id = dst_id.to_string();
        let predicate = predicate.to_string();
        let source_memory_id = source_memory_id.to_string();
        let scope = scope.to_string();
        on_blocking_pool(move || {
            store.insert_relation(&src_id, &dst_id, &predicate, &source_memory_id, &scope)
        })
        .await
    }

    async fn relations_from_entities(
        &self,
        scope: &str,
        ids: &[String],
        hops: u32,
    ) -> anyhow::Result<Vec<Relation>> {
        let store = self.clone();
        let scope = scope.to_string();
        let ids = ids.to_vec();
        on_blocking_pool(move || store.relations_from_entities(&scope, &ids, hops)).await
    }

    // ---- entity_aliases 三法桥接 ----

    async fn link_entity_alias(
        &self,
        canonical_id: &str,
        alias: &str,
        scope: &str,
        source: &str,
    ) -> anyhow::Result<bool> {
        let store = self.clone();
        let canonical_id = canonical_id.to_string();
        let alias = alias.to_string();
        let scope = scope.to_string();
        let source = source.to_string();
        on_blocking_pool(move || store.link_entity_alias(&canonical_id, &alias, &scope, &source))
            .await
    }

    async fn resolve_entity_alias(
        &self,
        alias: &str,
        scope: &str,
    ) -> anyhow::Result<Option<String>> {
        let store = self.clone();
        let alias = alias.to_string();
        let scope = scope.to_string();
        on_blocking_pool(move || store.resolve_entity_alias(&alias, &scope)).await
    }

    async fn list_entity_aliases(
        &self,
        scope: &str,
        names: Option<&[String]>,
    ) -> anyhow::Result<Vec<(String, String)>> {
        let store = self.clone();
        let scope = scope.to_string();
        let names = names.map(<[String]>::to_vec);
        on_blocking_pool(move || store.list_entity_aliases(&scope, names.as_deref())).await
    }

    async fn unlink_entity_alias(
        &self,
        alias: &str,
        scope: &str,
        canonical_id: &str,
    ) -> anyhow::Result<bool> {
        let store = self.clone();
        let alias = alias.to_string();
        let scope = scope.to_string();
        let canonical_id = canonical_id.to_string();
        on_blocking_pool(move || store.unlink_entity_alias(&alias, &scope, &canonical_id)).await
    }

    async fn list_alias_rows(
        &self,
        scope: &str,
        canonical_id: Option<&str>,
    ) -> anyhow::Result<Vec<AliasRow>> {
        let store = self.clone();
        let scope = scope.to_string();
        let canonical_id = canonical_id.map(str::to_string);
        on_blocking_pool(move || store.list_alias_rows(&scope, canonical_id.as_deref())).await
    }

    async fn snapshot_to(&self, dst: &Path) -> anyhow::Result<()> {
        let store = self.clone();
        let dst = dst.to_path_buf();
        on_blocking_pool(move || store.snapshot_to(&dst)).await
    }

    /// sqlite 后端标识（编译期强制覆盖——trait 无默认）。
    fn backend_name(&self) -> &'static str {
        "sqlite"
    }

    /// sqlite 形态 BM25 恒本地 tantivy（SQLite 形态
    /// 零变化）；[`StoreBackend::bm25_search`] 显式 `Ok(None)` 覆盖
    ///（门面回落 [`crate::index::Indexer`]，行为逐字节现状）。
    fn bm25_native(&self) -> bool {
        false
    }

    /// sqlite 恒无内置段 BM25 通道——显式 `None`（原 trait 缺省语义的
    /// 零缺省化收编：门面回落本地 tantivy 段索引，行为逐字节现状）。
    async fn transcript_bm25_native(
        &self,
        _q: &str,
        _owner: &str,
        _limit: usize,
    ) -> Option<anyhow::Result<Vec<(String, f32)>>> {
        None
    }

    /// sqlite 快照 = `VACUUM INTO` 产物，后缀 `.db`（原 trait 缺省
    /// ".db" 的零缺省化收编——语义逐字节现状）。
    fn snapshot_suffix(&self) -> &'static str {
        ".db"
    }

    /// sqlite 恒本地 tantivy——显式 `Ok(None)`（原 trait 缺省语义的
    /// 零缺省化收编：门面回落 [`crate::index::Indexer`]，行为逐字节现状）。
    async fn bm25_search(
        &self,
        _query_tokens: &[String],
        _filter: &MemFilter,
        _cap: usize,
    ) -> anyhow::Result<Option<Vec<SearchHit>>> {
        Ok(None)
    }
}
