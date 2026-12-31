//! Repository 视图：Store 是唯一入口，消费方经窄视图访问所属域的方法。
//! 视图 = 编译期封装（dream 拿不到 webhooks()），方法一行委托 Backend。
use std::path::Path;
use std::sync::Arc;

use lingtai_types::model::{
    ConflictRecord, ConflictResolution, ConflictStatus, HandoffRecord, HandoffStatus, Memory,
    MemoryStatus, MemoryType, NewConflict, NewEvent, NewHandoff, NewMemory, NewTranscript,
    ProposalPatch, TranscriptRecord,
};

use crate::backend::{
    AclRow, AliasRow, Entity, Event, ExportBundle, KnnFilter, LoginCodeRow, MemFilter, MemoryOrder,
    NewLoginCode, ProjectTeamRow, PurgeCounts, PurgeScope, Relation, Restored, Role, RolledBack,
    ScopeMetaRow, ScopeView, SearchHit, StatsCounts, StoreBackend, TeamMemberRow, TimeRange,
    TokenRecord, TranscriptFilter, TranscriptSummary, TranscriptUpsert, UserRecord, VersionRow,
    Visibility, WebhookRecord,
};

/// Clone = 共享同一后端 Arc 的廉价句柄（检索域 fire-and-forget 任务
/// 需要 'static 句柄；内芯 Arc 语义不变）。
#[derive(Clone)]
pub struct Store {
    inner: Arc<dyn StoreBackend>,
}

impl Store {
    pub fn from_arc(inner: Arc<dyn StoreBackend>) -> Self {
        Self { inner }
    }

    /// 底层契约引用（指针族解析等泛型 `S: StoreBackend` 消费面的
    /// 逃生通道；视图面方法仍是首选）。
    pub fn as_backend(&self) -> &dyn StoreBackend {
        self.inner.as_ref()
    }

    /// 实现名（sqlite/pg），诊断面。
    pub fn backend_name(&self) -> &'static str {
        self.inner.backend_name()
    }

    pub fn memories(&self) -> MemoriesRef<'_> {
        MemoriesRef {
            inner: self.inner.as_ref(),
        }
    }
    pub fn transcripts(&self) -> TranscriptsRef<'_> {
        TranscriptsRef {
            inner: self.inner.as_ref(),
        }
    }
    pub fn users(&self) -> UsersRef<'_> {
        UsersRef {
            inner: self.inner.as_ref(),
        }
    }
    pub fn acl(&self) -> AclRef<'_> {
        AclRef {
            inner: self.inner.as_ref(),
        }
    }
    pub fn login_codes(&self) -> LoginCodesRef<'_> {
        LoginCodesRef {
            inner: self.inner.as_ref(),
        }
    }
    pub fn events(&self) -> EventsRef<'_> {
        EventsRef {
            inner: self.inner.as_ref(),
        }
    }
    pub fn conflicts(&self) -> ConflictsRef<'_> {
        ConflictsRef {
            inner: self.inner.as_ref(),
        }
    }
    pub fn handoffs(&self) -> HandoffsRef<'_> {
        HandoffsRef {
            inner: self.inner.as_ref(),
        }
    }
    pub fn webhooks(&self) -> WebhooksRef<'_> {
        WebhooksRef {
            inner: self.inner.as_ref(),
        }
    }
    pub fn entities(&self) -> EntitiesRef<'_> {
        EntitiesRef {
            inner: self.inner.as_ref(),
        }
    }
    pub fn triggers(&self) -> TriggersRef<'_> {
        TriggersRef {
            inner: self.inner.as_ref(),
        }
    }
    pub fn dream_state(&self) -> DreamStateRef<'_> {
        DreamStateRef {
            inner: self.inner.as_ref(),
        }
    }
    pub fn vectors(&self) -> VectorsRef<'_> {
        VectorsRef {
            inner: self.inner.as_ref(),
        }
    }
    pub fn compliance(&self) -> ComplianceRef<'_> {
        ComplianceRef {
            inner: self.inner.as_ref(),
        }
    }
}

/// 记忆域视图。
pub struct MemoriesRef<'a> {
    inner: &'a dyn StoreBackend,
}

impl MemoriesRef<'_> {
    pub async fn add_memory(&self, m: &NewMemory) -> anyhow::Result<Memory> {
        self.inner.add_memory(m).await
    }

    pub async fn update_memory(
        &self,
        id: &str,
        m: &NewMemory,
        actor: &str,
        reason: &str,
    ) -> anyhow::Result<Memory> {
        self.inner.update_memory(id, m, actor, reason).await
    }

    pub async fn get_memory(&self, id: &str) -> anyhow::Result<Option<Memory>> {
        self.inner.get_memory(id).await
    }

    pub async fn get_memory_quiet(&self, id: &str) -> anyhow::Result<Option<Memory>> {
        self.inner.get_memory_quiet(id).await
    }

    pub async fn get_memory_as_of(
        &self,
        id: &str,
        at: &str,
    ) -> anyhow::Result<Option<(Memory, Option<i64>)>> {
        self.inner.get_memory_as_of(id, at).await
    }

    pub async fn set_status(
        &self,
        id: &str,
        status: MemoryStatus,
        actor: &str,
        reason: &str,
        expected_scope: Option<&str>,
    ) -> anyhow::Result<Memory> {
        self.inner
            .set_status(id, status, actor, reason, expected_scope)
            .await
    }

    pub async fn rollback_memory(
        &self,
        id: &str,
        version_no: i64,
        actor: &str,
        _expected_latest_version: Option<i64>,
    ) -> anyhow::Result<RolledBack> {
        self.inner
            .rollback_memory(id, version_no, actor, _expected_latest_version)
            .await
    }

    pub async fn restore_archived(
        &self,
        id: &str,
        actor: &str,
        _expected_latest_version: Option<i64>,
    ) -> anyhow::Result<Restored> {
        self.inner
            .restore_archived(id, actor, _expected_latest_version)
            .await
    }

    pub async fn touch_accessed(&self, ids: &[String]) -> anyhow::Result<()> {
        self.inner.touch_accessed(ids).await
    }

    pub async fn has_ttl_memories(&self) -> anyhow::Result<bool> {
        self.inner.has_ttl_memories().await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn list_memories(
        &self,
        type_: Option<&[MemoryType]>,
        status: Option<&MemoryStatus>,
        scope: Option<&[String]>,
        not_type: Option<&[MemoryType]>,
        not_scope: Option<&[String]>,
        limit: u32,
        offset: u32,
    ) -> anyhow::Result<Vec<Memory>> {
        self.inner
            .list_memories(type_, status, scope, not_type, not_scope, limit, offset)
            .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn list_memories_ranged(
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
        self.inner
            .list_memories_ranged(
                type_,
                status,
                scope,
                not_type,
                not_scope,
                tags,
                view,
                range,
                exclude_expired,
                pinned,
                order,
                limit,
                offset,
            )
            .await
    }

    /// 行数计数（trait 面 [`StoreBackend::count_memories_ranged`]，M113/
    /// R7-I② `X-Total-Count` 面）——纯转发，类型透传。
    #[allow(clippy::too_many_arguments)]
    pub async fn count_memories_ranged(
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
        self.inner
            .count_memories_ranged(
                type_,
                status,
                scope,
                not_type,
                not_scope,
                tags,
                view,
                range,
                exclude_expired,
                pinned,
                source,
            )
            .await
    }

    /// 可见 scope facet（trait 面 [`StoreBackend::distinct_scopes`]，
    /// M113/R7-I① 下拉源）——纯转发，类型透传。
    pub async fn distinct_scopes(
        &self,
        view: Option<&ScopeView>,
        limit: u32,
    ) -> anyhow::Result<Vec<String>> {
        self.inner.distinct_scopes(view, limit).await
    }

    /// transcripts 行数计数（trait 面 [`StoreBackend::count_transcripts`]，
    /// M113/R7-I②）——纯转发，类型透传。
    pub async fn count_transcripts(&self, filter: &TranscriptFilter) -> anyhow::Result<u64> {
        self.inner.count_transcripts(filter).await
    }

    /// 事件按日计数（trait 面 [`StoreBackend::event_daily_counts`]，
    /// M113/R7-J 时序图数据源）——纯转发，类型透传。
    pub async fn event_daily_counts(
        &self,
        kinds: &[String],
        days: u32,
    ) -> anyhow::Result<Vec<(String, String, u64)>> {
        self.inner.event_daily_counts(kinds, days).await
    }

    pub async fn memories_by_ids(&self, ids: &[String]) -> anyhow::Result<Vec<Memory>> {
        self.inner.memories_by_ids(ids).await
    }

    pub async fn memories_by_source(&self, prefix: &str) -> anyhow::Result<Vec<String>> {
        self.inner.memories_by_source(prefix).await
    }

    pub async fn memories_by_source_prefix(&self, prefix: &str) -> anyhow::Result<Vec<Memory>> {
        self.inner.memories_by_source_prefix(prefix).await
    }

    pub async fn memories_without_vector(&self, limit: usize) -> anyhow::Result<Vec<String>> {
        self.inner.memories_without_vector(limit).await
    }

    pub async fn memory_ids_after(
        &self,
        after_id: Option<&str>,
        limit: usize,
    ) -> anyhow::Result<Vec<String>> {
        self.inner.memory_ids_after(after_id, limit).await
    }

    pub async fn recent_active_episodic(&self, limit: u32) -> anyhow::Result<Vec<Memory>> {
        self.inner.recent_active_episodic(limit).await
    }

    pub async fn propose_memory_edit(
        &self,
        target_id: &str,
        patch: &ProposalPatch,
    ) -> anyhow::Result<Memory> {
        self.inner.propose_memory_edit(target_id, patch).await
    }

    pub async fn propose_memory_deprecation(
        &self,
        target_id: &str,
        reason: &str,
    ) -> anyhow::Result<Memory> {
        self.inner
            .propose_memory_deprecation(target_id, reason)
            .await
    }

    pub async fn apply_memory_proposal(
        &self,
        proposal_id: &str,
        actor: &str,
        reason: &str,
        expected_target_pinned: Option<bool>,
        _expected_proposal_version: Option<i64>,
    ) -> anyhow::Result<Memory> {
        self.inner
            .apply_memory_proposal(
                proposal_id,
                actor,
                reason,
                expected_target_pinned,
                _expected_proposal_version,
            )
            .await
    }

    pub async fn stats_counts(&self) -> anyhow::Result<StatsCounts> {
        self.inner.stats_counts().await
    }
}

/// 底账（transcripts）域视图。
pub struct TranscriptsRef<'a> {
    inner: &'a dyn StoreBackend,
}

impl TranscriptsRef<'_> {
    pub async fn upsert_transcript_tristate_timed(
        &self,
        t: &NewTranscript,
        at: Option<&str>,
    ) -> anyhow::Result<TranscriptUpsert> {
        self.inner.upsert_transcript_tristate_timed(t, at).await
    }

    pub async fn get_transcript(&self, id: &str) -> anyhow::Result<Option<TranscriptRecord>> {
        self.inner.get_transcript(id).await
    }

    pub async fn get_transcripts_by_ids(
        &self,
        ids: &[String],
    ) -> anyhow::Result<Vec<TranscriptRecord>> {
        self.inner.get_transcripts_by_ids(ids).await
    }

    pub async fn latest_transcript_for(
        &self,
        owner: &str,
        machine: &str,
        session_id: &str,
    ) -> anyhow::Result<Option<TranscriptRecord>> {
        self.inner
            .latest_transcript_for(owner, machine, session_id)
            .await
    }

    pub async fn list_transcripts(
        &self,
        filter: &TranscriptFilter,
        limit: u32,
        offset: u32,
    ) -> anyhow::Result<Vec<TranscriptSummary>> {
        self.inner.list_transcripts(filter, limit, offset).await
    }

    pub async fn unprocessed_transcripts(
        &self,
        after_id: Option<&str>,
        limit: u32,
        include_untrusted: bool,
    ) -> anyhow::Result<Vec<TranscriptRecord>> {
        self.inner
            .unprocessed_transcripts(after_id, limit, include_untrusted)
            .await
    }

    pub async fn transcript_owners(&self) -> anyhow::Result<Vec<String>> {
        self.inner.transcript_owners().await
    }

    pub async fn transcript_neighbors(
        &self,
        seg_session_id: &str,
        owner: &str,
        machine: &str,
        adjacent: usize,
    ) -> anyhow::Result<Vec<TranscriptRecord>> {
        self.inner
            .transcript_neighbors(seg_session_id, owner, machine, adjacent)
            .await
    }

    pub async fn tombstone_transcript_sessions(
        &self,
        owner: &str,
        machine: &str,
        session_ids: &[String],
        now_rfc3339: &str,
    ) -> anyhow::Result<Vec<String>> {
        self.inner
            .tombstone_transcript_sessions(owner, machine, session_ids, now_rfc3339)
            .await
    }

    pub async fn count_expired_transcripts(
        &self,
        retention_days: u32,
        now_rfc3339: &str,
        default_user: &str,
    ) -> anyhow::Result<u64> {
        self.inner
            .count_expired_transcripts(retention_days, now_rfc3339, default_user)
            .await
    }

    pub async fn purge_expired_transcripts_ids(
        &self,
        retention_days: u32,
        batch: u32,
        now_rfc3339: &str,
        default_user: &str,
    ) -> anyhow::Result<Vec<String>> {
        self.inner
            .purge_expired_transcripts_ids(retention_days, batch, now_rfc3339, default_user)
            .await
    }

    pub async fn transcript_upsert_vec(
        &self,
        transcript_id: &str,
        embedding: &[f32],
    ) -> anyhow::Result<()> {
        self.inner
            .transcript_upsert_vec(transcript_id, embedding)
            .await
    }

    /// 段向量写入的生产形态（活行条件写、不建占位行；语义见
    /// [`StoreBackend::transcript_upsert_vec_live`]）。
    pub async fn transcript_upsert_vec_live(
        &self,
        transcript_id: &str,
        embedding: &[f32],
    ) -> anyhow::Result<bool> {
        self.inner
            .transcript_upsert_vec_live(transcript_id, embedding)
            .await
    }

    /// 无向量行的会话段完整行（段向量回填的扫描入口；语义见
    /// [`StoreBackend::transcripts_without_vector`]）。
    pub async fn transcripts_without_vector(
        &self,
        after_id: Option<&str>,
        limit: usize,
    ) -> anyhow::Result<Vec<TranscriptRecord>> {
        self.inner.transcripts_without_vector(after_id, limit).await
    }

    pub async fn transcript_delete_vec(&self, ids: &[&str]) -> anyhow::Result<()> {
        self.inner.transcript_delete_vec(ids).await
    }

    pub async fn transcript_knn(
        &self,
        qvec: &[f32],
        k: usize,
        owner: &str,
        range: Option<&TimeRange>,
    ) -> anyhow::Result<Vec<(String, f32)>> {
        self.inner.transcript_knn(qvec, k, owner, range).await
    }

    pub async fn transcript_bm25_native(
        &self,
        q: &str,
        owner: &str,
        limit: usize,
    ) -> Option<anyhow::Result<Vec<(String, f32)>>> {
        self.inner.transcript_bm25_native(q, owner, limit).await
    }
}

/// 用户与令牌域视图。
pub struct UsersRef<'a> {
    inner: &'a dyn StoreBackend,
}

impl UsersRef<'_> {
    pub async fn create_user(
        &self,
        username: &str,
        token_hash: &str,
        is_admin: bool,
        expires_at: Option<&str>,
    ) -> anyhow::Result<()> {
        self.inner
            .create_user(username, token_hash, is_admin, expires_at)
            .await
    }

    pub async fn get_user(&self, username: &str) -> anyhow::Result<Option<UserRecord>> {
        self.inner.get_user(username).await
    }

    pub async fn list_users(&self) -> anyhow::Result<Vec<UserRecord>> {
        self.inner.list_users().await
    }

    pub async fn find_user_by_token_hash(
        &self,
        token_hash: &str,
    ) -> anyhow::Result<Option<UserRecord>> {
        self.inner.find_user_by_token_hash(token_hash).await
    }

    pub async fn issue_token(
        &self,
        username: &str,
        token_hash: &str,
        label: &str,
        expires_at: Option<&str>,
    ) -> anyhow::Result<i64> {
        self.inner
            .issue_token(username, token_hash, label, expires_at)
            .await
    }

    pub async fn revoke_token(&self, username: &str, id: i64) -> anyhow::Result<u64> {
        self.inner.revoke_token(username, id).await
    }

    pub async fn list_tokens(&self, username: &str) -> anyhow::Result<Vec<TokenRecord>> {
        self.inner.list_tokens(username).await
    }

    pub async fn reset_user_token(&self, username: &str, token_hash: &str) -> anyhow::Result<()> {
        self.inner.reset_user_token(username, token_hash).await
    }

    pub async fn set_user_admin(&self, username: &str, is_admin: bool) -> anyhow::Result<bool> {
        self.inner.set_user_admin(username, is_admin).await
    }

    pub async fn set_user_disabled(&self, username: &str, disabled: bool) -> anyhow::Result<()> {
        self.inner.set_user_disabled(username, disabled).await
    }

    pub async fn update_user_profile(
        &self,
        username: &str,
        display_name: Option<&str>,
        email: Option<&str>,
    ) -> anyhow::Result<bool> {
        self.inner
            .update_user_profile(username, display_name, email)
            .await
    }

    pub async fn delete_user_cascade_guard_last_admin(
        &self,
        username: &str,
    ) -> anyhow::Result<bool> {
        self.inner
            .delete_user_cascade_guard_last_admin(username)
            .await
    }

    pub async fn disable_user_guard_last_admin(&self, username: &str) -> anyhow::Result<bool> {
        self.inner.disable_user_guard_last_admin(username).await
    }
}

/// ACL 与档位（scope/team/project 映射）域视图。
pub struct AclRef<'a> {
    inner: &'a dyn StoreBackend,
}

impl AclRef<'_> {
    pub async fn set_acl(&self, scope: &str, user: &str, role: Role) -> anyhow::Result<()> {
        self.inner.set_acl(scope, user, role).await
    }

    pub async fn delete_acl(&self, scope: &str, user: &str) -> anyhow::Result<()> {
        self.inner.delete_acl(scope, user).await
    }

    pub async fn list_acl(&self) -> anyhow::Result<Vec<AclRow>> {
        self.inner.list_acl().await
    }

    pub async fn set_project_team(&self, project: &str, team: &str) -> anyhow::Result<()> {
        self.inner.set_project_team(project, team).await
    }

    pub async fn delete_project_team(&self, project: &str) -> anyhow::Result<()> {
        self.inner.delete_project_team(project).await
    }

    pub async fn list_project_team(&self) -> anyhow::Result<Vec<ProjectTeamRow>> {
        self.inner.list_project_team().await
    }

    pub async fn upsert_team_member(
        &self,
        team: &str,
        user: &str,
        role: Role,
    ) -> anyhow::Result<()> {
        self.inner.upsert_team_member(team, user, role).await
    }

    pub async fn delete_team_member(&self, team: &str, user: &str) -> anyhow::Result<()> {
        self.inner.delete_team_member(team, user).await
    }

    pub async fn list_team_members(&self) -> anyhow::Result<Vec<TeamMemberRow>> {
        self.inner.list_team_members().await
    }

    pub async fn upsert_scope_meta(
        &self,
        scope: &str,
        visibility: Visibility,
        name: Option<&str>,
        note: Option<&str>,
    ) -> anyhow::Result<()> {
        self.inner
            .upsert_scope_meta(scope, visibility, name, note)
            .await
    }

    pub async fn delete_scope_meta(&self, scope: &str) -> anyhow::Result<()> {
        self.inner.delete_scope_meta(scope).await
    }

    pub async fn list_scope_meta(&self) -> anyhow::Result<Vec<ScopeMetaRow>> {
        self.inner.list_scope_meta().await
    }
}

/// 一次性登录码域视图（#20：签发与兑换，消费方 = serve 写入面与 identity 换发流）。
pub struct LoginCodesRef<'a> {
    inner: &'a dyn StoreBackend,
}

impl LoginCodesRef<'_> {
    pub async fn create_login_code(&self, code: &NewLoginCode) -> anyhow::Result<LoginCodeRow> {
        self.inner.create_login_code(code).await
    }

    pub async fn consume_login_code(&self, code: &str) -> anyhow::Result<Option<LoginCodeRow>> {
        self.inner.consume_login_code(code).await
    }
}

/// 事件审计域视图。
pub struct EventsRef<'a> {
    inner: &'a dyn StoreBackend,
}

impl EventsRef<'_> {
    pub async fn append_event(&self, e: &NewEvent) -> anyhow::Result<String> {
        self.inner.append_event(e).await
    }

    pub async fn list_events_by_kind(&self, kind: &str, limit: u32) -> anyhow::Result<Vec<Event>> {
        self.inner.list_events_by_kind(kind, limit).await
    }

    /// 分级保留删除口（治理调度器专用，spec 2026-12-08-events-retention）。
    pub async fn prune_events(&self, kind: &str, before: &str) -> anyhow::Result<u64> {
        self.inner.prune_events(kind, before).await
    }

    pub async fn list_events_since(
        &self,
        after_id: &str,
        limit: u32,
    ) -> anyhow::Result<Vec<Event>> {
        self.inner.list_events_since(after_id, limit).await
    }

    pub async fn list_recent_events(
        &self,
        limit: u32,
    ) -> anyhow::Result<Vec<(String, String, String, String)>> {
        self.inner.list_recent_events(limit).await
    }

    pub async fn latest_event_payloads(
        &self,
        kinds: &[String],
    ) -> anyhow::Result<Vec<(String, Option<serde_json::Value>)>> {
        self.inner.latest_event_payloads(kinds).await
    }

    pub async fn list_dream_run_events(
        &self,
        run_id: Option<&str>,
        limit: u32,
    ) -> anyhow::Result<Vec<Event>> {
        self.inner.list_dream_run_events(run_id, limit).await
    }
}

/// 矛盾裁决域视图。
pub struct ConflictsRef<'a> {
    inner: &'a dyn StoreBackend,
}

impl ConflictsRef<'_> {
    pub async fn insert_conflict(&self, c: &NewConflict) -> anyhow::Result<ConflictRecord> {
        self.inner.insert_conflict(c).await
    }

    pub async fn get_conflict(&self, id: &str) -> anyhow::Result<Option<ConflictRecord>> {
        self.inner.get_conflict(id).await
    }

    pub async fn list_conflicts(
        &self,
        owner: Option<&str>,
        statuses: &[ConflictStatus],
        limit: u32,
        offset: u32,
    ) -> anyhow::Result<Vec<ConflictRecord>> {
        self.inner
            .list_conflicts(owner, statuses, limit, offset)
            .await
    }

    /// 目标记忆的在席提案行 id（批 15b A4b：提案互斥 409 数据源）。
    pub async fn open_proposal_for(&self, target_id: &str) -> anyhow::Result<Option<String>> {
        self.inner.open_proposal_for(target_id).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn resolve_conflict(
        &self,
        id: &str,
        to: ConflictStatus,
        resolution: &str,
        actor: &str,
        abandon: &[String],
        restore: &[String],
        reason: &str,
    ) -> anyhow::Result<ConflictResolution> {
        self.inner
            .resolve_conflict(id, to, resolution, actor, abandon, restore, reason)
            .await
    }
}

/// 交接单域视图。
pub struct HandoffsRef<'a> {
    inner: &'a dyn StoreBackend,
}

impl HandoffsRef<'_> {
    pub async fn create_handoff(&self, h: &NewHandoff) -> anyhow::Result<HandoffRecord> {
        self.inner.create_handoff(h).await
    }

    pub async fn get_handoff(&self, id: &str) -> anyhow::Result<Option<HandoffRecord>> {
        self.inner.get_handoff(id).await
    }

    pub async fn handoff_reachable(
        &self,
        to_user: &str,
        my_teams: &[String],
        row_owner: &str,
        machine: &str,
        session_id: &str,
    ) -> anyhow::Result<bool> {
        self.inner
            .handoff_reachable(to_user, my_teams, row_owner, machine, session_id)
            .await
    }

    pub async fn redirect_handoff(
        &self,
        id: &str,
        new_to_user: &str,
        expect_status: HandoffStatus,
        actor: &str,
    ) -> anyhow::Result<HandoffRecord> {
        self.inner
            .redirect_handoff(id, new_to_user, expect_status, actor)
            .await
    }

    pub async fn set_handoff_status(
        &self,
        id: &str,
        to: HandoffStatus,
        actor: &str,
    ) -> anyhow::Result<HandoffRecord> {
        self.inner.set_handoff_status(id, to, actor).await
    }

    /// 池单认领（CAS）——成员资格 gate 在 serve/mcp，DAO 只做原子转移。
    pub async fn claim_handoff(
        &self,
        id: &str,
        claimer: &str,
        actor: &str,
    ) -> anyhow::Result<HandoffRecord> {
        self.inner.claim_handoff(id, claimer, actor).await
    }

    pub async fn list_handoffs(
        &self,
        user: &str,
        my_teams: &[String],
        direction: &str,
        statuses: &[HandoffStatus],
    ) -> anyhow::Result<Vec<HandoffRecord>> {
        self.inner
            .list_handoffs(user, my_teams, direction, statuses)
            .await
    }

    pub async fn list_handoffs_all(
        &self,
        statuses: &[HandoffStatus],
    ) -> anyhow::Result<Vec<HandoffRecord>> {
        self.inner.list_handoffs_all(statuses).await
    }
}

/// webhook 订阅域视图。
pub struct WebhooksRef<'a> {
    inner: &'a dyn StoreBackend,
}

impl WebhooksRef<'_> {
    pub async fn create_webhook(
        &self,
        url: &str,
        secret: &str,
        kinds: &[String],
    ) -> anyhow::Result<WebhookRecord> {
        self.inner.create_webhook(url, secret, kinds).await
    }

    pub async fn update_webhook(
        &self,
        id: &str,
        url: Option<&str>,
        kinds: Option<&[String]>,
        enabled: Option<bool>,
    ) -> anyhow::Result<Option<WebhookRecord>> {
        self.inner.update_webhook(id, url, kinds, enabled).await
    }

    pub async fn delete_webhook(&self, id: &str) -> anyhow::Result<bool> {
        self.inner.delete_webhook(id).await
    }

    pub async fn list_webhooks(&self) -> anyhow::Result<Vec<WebhookRecord>> {
        self.inner.list_webhooks().await
    }

    pub async fn set_webhook_cursor(
        &self,
        id: &str,
        last_delivered_id: &str,
    ) -> anyhow::Result<()> {
        self.inner.set_webhook_cursor(id, last_delivered_id).await
    }
}

/// 实体图谱域视图。
pub struct EntitiesRef<'a> {
    inner: &'a dyn StoreBackend,
}

impl EntitiesRef<'_> {
    pub async fn upsert_entity(
        &self,
        name: &str,
        scope: &str,
        type_: Option<&str>,
    ) -> anyhow::Result<String> {
        self.inner.upsert_entity(name, scope, type_).await
    }

    pub async fn entities_by_ids(&self, scope: &str, ids: &[&str]) -> anyhow::Result<Vec<Entity>> {
        self.inner.entities_by_ids(scope, ids).await
    }

    pub async fn entities_for(
        &self,
        scope: &str,
        names: Option<&[String]>,
    ) -> anyhow::Result<Vec<Entity>> {
        self.inner.entities_for(scope, names).await
    }

    pub async fn insert_relation(
        &self,
        src_id: &str,
        dst_id: &str,
        predicate: &str,
        source_memory_id: &str,
        scope: &str,
    ) -> anyhow::Result<()> {
        self.inner
            .insert_relation(src_id, dst_id, predicate, source_memory_id, scope)
            .await
    }

    pub async fn relations_from_entities(
        &self,
        scope: &str,
        ids: &[String],
        hops: u32,
    ) -> anyhow::Result<Vec<Relation>> {
        self.inner.relations_from_entities(scope, ids, hops).await
    }

    pub async fn link_entity_alias(
        &self,
        canonical_id: &str,
        alias: &str,
        scope: &str,
        source: &str,
    ) -> anyhow::Result<bool> {
        self.inner
            .link_entity_alias(canonical_id, alias, scope, source)
            .await
    }

    pub async fn resolve_entity_alias(
        &self,
        alias: &str,
        scope: &str,
    ) -> anyhow::Result<Option<String>> {
        self.inner.resolve_entity_alias(alias, scope).await
    }

    pub async fn list_entity_aliases(
        &self,
        scope: &str,
        names: Option<&[String]>,
    ) -> anyhow::Result<Vec<(String, String)>> {
        self.inner.list_entity_aliases(scope, names).await
    }

    pub async fn unlink_entity_alias(
        &self,
        alias: &str,
        scope: &str,
        canonical_id: &str,
    ) -> anyhow::Result<bool> {
        self.inner
            .unlink_entity_alias(alias, scope, canonical_id)
            .await
    }

    pub async fn list_alias_rows(
        &self,
        scope: &str,
        canonical_id: Option<&str>,
    ) -> anyhow::Result<Vec<AliasRow>> {
        self.inner.list_alias_rows(scope, canonical_id).await
    }
}

/// 到期触发（prospective）域视图。
pub struct TriggersRef<'a> {
    inner: &'a dyn StoreBackend,
}

impl TriggersRef<'_> {
    pub async fn ack_trigger(&self, id: &str, actor: &str) -> anyhow::Result<u64> {
        self.inner.ack_trigger(id, actor).await
    }

    pub async fn fire_due_triggers(&self, ids: &[String], now: &str) -> anyhow::Result<u64> {
        self.inner.fire_due_triggers(ids, now).await
    }

    pub async fn list_due_triggers(&self, now: &str, batch: u32) -> anyhow::Result<Vec<Memory>> {
        self.inner.list_due_triggers(now, batch).await
    }

    pub async fn list_fired_triggers(
        &self,
        now: &str,
        window_secs: u64,
        scope: Option<&str>,
        limit: u32,
    ) -> anyhow::Result<Vec<Memory>> {
        self.inner
            .list_fired_triggers(now, window_secs, scope, limit)
            .await
    }

    pub async fn prospective_stats(&self, now: &str) -> anyhow::Result<(u64, u64)> {
        self.inner.prospective_stats(now).await
    }
}

/// dream 水位与生成缓存域视图。
pub struct DreamStateRef<'a> {
    inner: &'a dyn StoreBackend,
}

impl DreamStateRef<'_> {
    pub async fn get_dream_state(&self, key: &str) -> anyhow::Result<Option<String>> {
        self.inner.get_dream_state(key).await
    }

    pub async fn set_dream_state(&self, key: &str, value: &str) -> anyhow::Result<()> {
        self.inner.set_dream_state(key, value).await
    }

    pub async fn delete_dream_state(&self, key: &str) -> anyhow::Result<()> {
        self.inner.delete_dream_state(key).await
    }

    pub async fn take_dream_state(&self, key: &str) -> anyhow::Result<Option<String>> {
        self.inner.take_dream_state(key).await
    }

    pub async fn list_dream_state_prefix(
        &self,
        prefix: &str,
    ) -> anyhow::Result<Vec<(String, String)>> {
        self.inner.list_dream_state_prefix(prefix).await
    }
}

/// 向量与 BM25 检索域视图。
pub struct VectorsRef<'a> {
    inner: &'a dyn StoreBackend,
}

impl VectorsRef<'_> {
    pub async fn upsert_vector(
        &self,
        memory_id: &str,
        dim: usize,
        vec: &[f32],
    ) -> anyhow::Result<()> {
        self.inner.upsert_vector(memory_id, dim, vec).await
    }

    /// 带内容哈希的条件写（重嵌落库口，契约语义见 [`StoreBackend::upsert_vector_if_content`]）。
    pub async fn upsert_vector_if_content(
        &self,
        memory_id: &str,
        dim: usize,
        vec: &[f32],
        title: Option<&str>,
        body: &str,
        model_fp: &str,
    ) -> anyhow::Result<bool> {
        self.inner
            .upsert_vector_if_content(memory_id, dim, vec, title, body, model_fp)
            .await
    }

    /// 掉队的向量行（契约语义见 [`StoreBackend::stale_vector_ids`]）。
    pub async fn stale_vector_ids(
        &self,
        limit: usize,
        model_fp: &str,
    ) -> anyhow::Result<Vec<String>> {
        self.inner.stale_vector_ids(limit, model_fp).await
    }

    pub async fn get_all_vectors(&self) -> anyhow::Result<Vec<(String, usize, Vec<f32>)>> {
        self.inner.get_all_vectors().await
    }

    pub async fn knn(
        &self,
        query_vec: &[f32],
        k: usize,
        filter: &KnnFilter,
    ) -> anyhow::Result<Vec<(String, f32)>> {
        self.inner.knn(query_vec, k, filter).await
    }

    pub async fn knn_ranged(
        &self,
        query_vec: &[f32],
        k: usize,
        filter: &KnnFilter,
        range: Option<&TimeRange>,
    ) -> anyhow::Result<Vec<(String, f32)>> {
        self.inner.knn_ranged(query_vec, k, filter, range).await
    }

    pub async fn bm25_search(
        &self,
        query_tokens: &[String],
        filter: &MemFilter,
        cap: usize,
    ) -> anyhow::Result<Option<Vec<SearchHit>>> {
        self.inner.bm25_search(query_tokens, filter, cap).await
    }

    pub fn bm25_native(&self) -> bool {
        self.inner.bm25_native()
    }
}

/// 合规（导出/抹除/快照/版本链）域视图。
pub struct ComplianceRef<'a> {
    inner: &'a dyn StoreBackend,
}

impl ComplianceRef<'_> {
    pub async fn export_user_data(&self, username: &str) -> anyhow::Result<ExportBundle> {
        self.inner.export_user_data(username).await
    }

    pub async fn purge_user_data(
        &self,
        username: &str,
        scope: PurgeScope,
        operator: &str,
    ) -> anyhow::Result<PurgeCounts> {
        self.inner.purge_user_data(username, scope, operator).await
    }

    pub async fn snapshot_to(&self, dst: &Path) -> anyhow::Result<()> {
        self.inner.snapshot_to(dst).await
    }

    pub fn snapshot_suffix(&self) -> &'static str {
        self.inner.snapshot_suffix()
    }

    pub async fn list_versions(&self, id: &str) -> anyhow::Result<Vec<VersionRow>> {
        self.inner.list_versions(id).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sqlite::SqliteStore;

    /// 装配冒烟：tempdir SQLite 上 13 视图各走一法 + 固有 backend_name
    /// （证视图接线与 dyn 派发，语义由各域既有测试承担）。
    #[tokio::test]
    async fn views_wiring_smoke() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::from_arc(Arc::new(
            SqliteStore::open(&dir.path().join("smoke.db")).unwrap(),
        ));
        assert_eq!(store.backend_name(), "sqlite");

        store.memories().stats_counts().await.unwrap();
        store.transcripts().transcript_owners().await.unwrap();
        store.users().list_users().await.unwrap();
        store.acl().list_acl().await.unwrap();
        store.events().list_recent_events(1).await.unwrap();
        store
            .conflicts()
            .list_conflicts(None, &[], 1, 0)
            .await
            .unwrap();
        store
            .handoffs()
            .list_handoffs("u1", &[], "all", &[])
            .await
            .unwrap();
        store.webhooks().list_webhooks().await.unwrap();
        store
            .entities()
            .entities_for("personal:u1", None)
            .await
            .unwrap();
        store
            .triggers()
            .prospective_stats("2026-12-03T00:00:00Z")
            .await
            .unwrap();
        store.dream_state().get_dream_state("k").await.unwrap();
        assert!(!store.vectors().bm25_native());
        store.vectors().get_all_vectors().await.unwrap();
        store.compliance().list_versions("nope").await.unwrap();
        assert_eq!(store.compliance().snapshot_suffix(), ".db");
    }
}
