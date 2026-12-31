//! StoreBackend 薄桥：逐法一行委托域文件真体（双层形态，与 sqlite 侧
//! backend_bridge.rs 同构——真体在域文件，本文件只做 trait 面）。
//! 镜像：`sqlite/backend_bridge.rs`
use super::*;

#[async_trait::async_trait]
impl StoreBackend for PgStore {
    async fn add_memory(&self, m: &NewMemory) -> anyhow::Result<Memory> {
        self.add_memory(m).await
    }

    async fn get_memory(&self, id: &str) -> anyhow::Result<Option<Memory>> {
        self.get_memory(id).await
    }

    async fn get_memory_quiet(&self, id: &str) -> anyhow::Result<Option<Memory>> {
        self.get_memory_quiet(id).await
    }

    async fn get_memory_as_of(
        &self,
        id: &str,
        at: &str,
    ) -> anyhow::Result<Option<(Memory, Option<i64>)>> {
        self.get_memory_as_of(id, at).await
    }

    async fn touch_accessed(&self, ids: &[String]) -> anyhow::Result<()> {
        self.touch_accessed(ids).await
    }

    async fn update_memory(
        &self,
        id: &str,
        m: &NewMemory,
        actor: &str,
        reason: &str,
    ) -> anyhow::Result<Memory> {
        self.update_memory(id, m, actor, reason).await
    }

    async fn set_status(
        &self,
        id: &str,
        status: MemoryStatus,
        actor: &str,
        reason: &str,
        expected_scope: Option<&str>,
    ) -> anyhow::Result<Memory> {
        self.set_status(id, status, actor, reason, expected_scope)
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
        self.list_memories(type_, status, scope, not_type, not_scope, limit, offset)
            .await
    }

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
        self.list_memories_ranged(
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

    async fn list_versions(&self, id: &str) -> anyhow::Result<Vec<VersionRow>> {
        self.list_versions(id).await
    }

    async fn has_ttl_memories(&self) -> anyhow::Result<bool> {
        self.has_ttl_memories().await
    }

    // ---- prospective memory 四原语（与 SQLite 逐
    //      语义等价，dual_tests 参数化锁定） ----

    async fn list_due_triggers(&self, now: &str, batch: u32) -> anyhow::Result<Vec<Memory>> {
        self.list_due_triggers(now, batch).await
    }

    async fn fire_due_triggers(&self, ids: &[String], now: &str) -> anyhow::Result<u64> {
        self.fire_due_triggers(ids, now).await
    }

    async fn ack_trigger(&self, id: &str, actor: &str) -> anyhow::Result<u64> {
        self.ack_trigger(id, actor).await
    }

    async fn prospective_stats(&self, now: &str) -> anyhow::Result<(u64, u64)> {
        self.prospective_stats(now).await
    }

    async fn list_fired_triggers(
        &self,
        now: &str,
        window_secs: u64,
        scope: Option<&str>,
        limit: u32,
    ) -> anyhow::Result<Vec<Memory>> {
        self.list_fired_triggers(now, window_secs, scope, limit)
            .await
    }

    async fn rollback_memory(
        &self,
        id: &str,
        version_no: i64,
        actor: &str,
        _expected_latest_version: Option<i64>,
    ) -> anyhow::Result<RolledBack> {
        self.rollback_memory(id, version_no, actor, _expected_latest_version)
            .await
    }

    async fn restore_archived(
        &self,
        id: &str,
        actor: &str,
        _expected_latest_version: Option<i64>,
    ) -> anyhow::Result<Restored> {
        self.restore_archived(id, actor, _expected_latest_version)
            .await
    }

    async fn propose_memory_edit(
        &self,
        target_id: &str,
        patch: &ProposalPatch,
    ) -> anyhow::Result<Memory> {
        self.propose_memory_edit(target_id, patch).await
    }

    async fn propose_memory_deprecation(
        &self,
        target_id: &str,
        reason: &str,
    ) -> anyhow::Result<Memory> {
        self.propose_memory_deprecation(target_id, reason).await
    }

    async fn apply_memory_proposal(
        &self,
        proposal_id: &str,
        actor: &str,
        reason: &str,
        expected_target_pinned: Option<bool>,
        _expected_proposal_version: Option<i64>,
    ) -> anyhow::Result<Memory> {
        self.apply_memory_proposal(
            proposal_id,
            actor,
            reason,
            expected_target_pinned,
            _expected_proposal_version,
        )
        .await
    }

    async fn upsert_transcript_tristate_timed(
        &self,
        t: &NewTranscript,
        at: Option<&str>,
    ) -> anyhow::Result<TranscriptUpsert> {
        self.upsert_transcript_tristate_timed(t, at).await
    }

    async fn get_transcript(&self, id: &str) -> anyhow::Result<Option<TranscriptRecord>> {
        self.get_transcript(id).await
    }

    async fn get_transcripts_by_ids(
        &self,
        ids: &[String],
    ) -> anyhow::Result<Vec<TranscriptRecord>> {
        self.get_transcripts_by_ids(ids).await
    }

    async fn transcript_neighbors(
        &self,
        seg_session_id: &str,
        owner: &str,
        machine: &str,
        adjacent: usize,
    ) -> anyhow::Result<Vec<TranscriptRecord>> {
        self.transcript_neighbors(seg_session_id, owner, machine, adjacent)
            .await
    }

    async fn latest_transcript_for(
        &self,
        owner: &str,
        machine: &str,
        session_id: &str,
    ) -> anyhow::Result<Option<TranscriptRecord>> {
        self.latest_transcript_for(owner, machine, session_id).await
    }

    async fn unprocessed_transcripts(
        &self,
        after_id: Option<&str>,
        limit: u32,
        include_untrusted: bool,
    ) -> anyhow::Result<Vec<TranscriptRecord>> {
        self.unprocessed_transcripts(after_id, limit, include_untrusted)
            .await
    }

    async fn transcript_owners(&self) -> anyhow::Result<Vec<String>> {
        self.transcript_owners().await
    }

    async fn purge_expired_transcripts_ids(
        &self,
        retention_days: u32,
        batch: u32,
        now_rfc3339: &str,
        default_user: &str,
    ) -> anyhow::Result<Vec<String>> {
        self.purge_expired_transcripts_ids(retention_days, batch, now_rfc3339, default_user)
            .await
    }

    async fn count_expired_transcripts(
        &self,
        retention_days: u32,
        now_rfc3339: &str,
        default_user: &str,
    ) -> anyhow::Result<u64> {
        self.count_expired_transcripts(retention_days, now_rfc3339, default_user)
            .await
    }

    async fn tombstone_transcript_sessions(
        &self,
        owner: &str,
        machine: &str,
        session_ids: &[String],
        now_rfc3339: &str,
    ) -> anyhow::Result<Vec<String>> {
        self.tombstone_transcript_sessions(owner, machine, session_ids, now_rfc3339)
            .await
    }

    async fn export_user_data(&self, username: &str) -> anyhow::Result<ExportBundle> {
        self.export_user_data(username).await
    }

    async fn purge_user_data(
        &self,
        username: &str,
        scope: PurgeScope,
        operator: &str,
    ) -> anyhow::Result<PurgeCounts> {
        self.purge_user_data(username, scope, operator).await
    }

    async fn recent_active_episodic(&self, limit: u32) -> anyhow::Result<Vec<Memory>> {
        self.recent_active_episodic(limit).await
    }

    async fn get_dream_state(&self, key: &str) -> anyhow::Result<Option<String>> {
        self.get_dream_state(key).await
    }

    async fn set_dream_state(&self, key: &str, value: &str) -> anyhow::Result<()> {
        self.set_dream_state(key, value).await
    }

    async fn list_transcripts(
        &self,
        filter: &TranscriptFilter,
        limit: u32,
        offset: u32,
    ) -> anyhow::Result<Vec<TranscriptSummary>> {
        self.list_transcripts(filter, limit, offset).await
    }

    async fn list_acl(&self) -> anyhow::Result<Vec<AclRow>> {
        self.list_acl().await
    }

    async fn set_acl(&self, scope: &str, user: &str, role: Role) -> anyhow::Result<()> {
        self.set_acl(scope, user, role).await
    }

    async fn delete_acl(&self, scope: &str, user: &str) -> anyhow::Result<()> {
        self.delete_acl(scope, user).await
    }

    async fn create_login_code(&self, code: &NewLoginCode) -> anyhow::Result<LoginCodeRow> {
        self.create_login_code(code).await
    }

    async fn consume_login_code(&self, code: &str) -> anyhow::Result<Option<LoginCodeRow>> {
        self.consume_login_code(code).await
    }

    // ---- project_team DAO（与 SQLite 同形同口径） ----

    async fn list_project_team(&self) -> anyhow::Result<Vec<ProjectTeamRow>> {
        self.list_project_team().await
    }

    async fn set_project_team(&self, project: &str, team: &str) -> anyhow::Result<()> {
        self.set_project_team(project, team).await
    }

    async fn delete_project_team(&self, project: &str) -> anyhow::Result<()> {
        self.delete_project_team(project).await
    }

    // ---- team_members + scope_meta DAO（与 SQLite 同形同口径） ----

    async fn list_team_members(&self) -> anyhow::Result<Vec<TeamMemberRow>> {
        self.list_team_members().await
    }

    async fn upsert_team_member(&self, team: &str, user: &str, role: Role) -> anyhow::Result<()> {
        self.upsert_team_member(team, user, role).await
    }

    async fn delete_team_member(&self, team: &str, user: &str) -> anyhow::Result<()> {
        self.delete_team_member(team, user).await
    }

    async fn list_scope_meta(&self) -> anyhow::Result<Vec<ScopeMetaRow>> {
        self.list_scope_meta().await
    }

    async fn upsert_scope_meta(
        &self,
        scope: &str,
        visibility: Visibility,
        name: Option<&str>,
        note: Option<&str>,
    ) -> anyhow::Result<()> {
        self.upsert_scope_meta(scope, visibility, name, note).await
    }

    async fn delete_scope_meta(&self, scope: &str) -> anyhow::Result<()> {
        self.delete_scope_meta(scope).await
    }

    // ---- users DAO（与 SQLite 同形同口径） ----
    // ---- token 面：user_tokens 多 token DAO（v16）----

    async fn find_user_by_token_hash(
        &self,
        token_hash: &str,
    ) -> anyhow::Result<Option<UserRecord>> {
        self.find_user_by_token_hash(token_hash).await
    }

    async fn get_user(&self, username: &str) -> anyhow::Result<Option<UserRecord>> {
        self.get_user(username).await
    }

    async fn list_users(&self) -> anyhow::Result<Vec<UserRecord>> {
        self.list_users().await
    }

    async fn create_user(
        &self,
        username: &str,
        token_hash: &str,
        is_admin: bool,
        expires_at: Option<&str>,
    ) -> anyhow::Result<()> {
        self.create_user(username, token_hash, is_admin, expires_at)
            .await
    }

    async fn issue_token(
        &self,
        username: &str,
        token_hash: &str,
        label: &str,
        expires_at: Option<&str>,
    ) -> anyhow::Result<i64> {
        self.issue_token(username, token_hash, label, expires_at)
            .await
    }

    async fn list_tokens(&self, username: &str) -> anyhow::Result<Vec<TokenRecord>> {
        self.list_tokens(username).await
    }

    async fn revoke_token(&self, username: &str, id: i64) -> anyhow::Result<u64> {
        self.revoke_token(username, id).await
    }

    async fn reset_user_token(&self, username: &str, token_hash: &str) -> anyhow::Result<()> {
        self.reset_user_token(username, token_hash).await
    }

    async fn set_user_admin(&self, username: &str, is_admin: bool) -> anyhow::Result<bool> {
        self.set_user_admin(username, is_admin).await
    }

    async fn update_user_profile(
        &self,
        username: &str,
        display_name: Option<&str>,
        email: Option<&str>,
    ) -> anyhow::Result<bool> {
        self.update_user_profile(username, display_name, email)
            .await
    }

    async fn set_user_disabled(&self, username: &str, disabled: bool) -> anyhow::Result<()> {
        self.set_user_disabled(username, disabled).await
    }

    async fn disable_user_guard_last_admin(&self, username: &str) -> anyhow::Result<bool> {
        self.disable_user_guard_last_admin(username).await
    }

    async fn delete_user_cascade_guard_last_admin(&self, username: &str) -> anyhow::Result<bool> {
        self.delete_user_cascade_guard_last_admin(username).await
    }

    async fn memories_by_ids(&self, ids: &[String]) -> anyhow::Result<Vec<Memory>> {
        self.memories_by_ids(ids).await
    }

    // ---- 实体图谱：entities / entity_relations
    // DAO（trait 面 docs 见 [`StoreBackend::upsert_entity`] 等四法；与
    // sqlite.rs 语义等价，dual_tests 参数化锁定） ----

    async fn upsert_entity(
        &self,
        name: &str,
        scope: &str,
        type_: Option<&str>,
    ) -> anyhow::Result<String> {
        self.upsert_entity(name, scope, type_).await
    }

    async fn entities_for(
        &self,
        scope: &str,
        names: Option<&[String]>,
    ) -> anyhow::Result<Vec<Entity>> {
        self.entities_for(scope, names).await
    }

    async fn entities_by_ids(&self, scope: &str, ids: &[&str]) -> anyhow::Result<Vec<Entity>> {
        self.entities_by_ids(scope, ids).await
    }

    async fn insert_relation(
        &self,
        src_id: &str,
        dst_id: &str,
        predicate: &str,
        source_memory_id: &str,
        scope: &str,
    ) -> anyhow::Result<()> {
        self.insert_relation(src_id, dst_id, predicate, source_memory_id, scope)
            .await
    }

    async fn relations_from_entities(
        &self,
        scope: &str,
        ids: &[String],
        hops: u32,
    ) -> anyhow::Result<Vec<Relation>> {
        self.relations_from_entities(scope, ids, hops).await
    }

    // ---- entity_aliases 三法
    //（trait 面 docs 见 [`StoreBackend::link_entity_alias`] 等三法；与
    // sqlite.rs 语义等价，dual_tests 参数化锁定） ----

    async fn link_entity_alias(
        &self,
        canonical_id: &str,
        alias: &str,
        scope: &str,
        source: &str,
    ) -> anyhow::Result<bool> {
        self.link_entity_alias(canonical_id, alias, scope, source)
            .await
    }

    async fn resolve_entity_alias(
        &self,
        alias: &str,
        scope: &str,
    ) -> anyhow::Result<Option<String>> {
        self.resolve_entity_alias(alias, scope).await
    }

    async fn list_entity_aliases(
        &self,
        scope: &str,
        names: Option<&[String]>,
    ) -> anyhow::Result<Vec<(String, String)>> {
        self.list_entity_aliases(scope, names).await
    }

    async fn unlink_entity_alias(
        &self,
        alias: &str,
        scope: &str,
        canonical_id: &str,
    ) -> anyhow::Result<bool> {
        self.unlink_entity_alias(alias, scope, canonical_id).await
    }

    async fn list_alias_rows(
        &self,
        scope: &str,
        canonical_id: Option<&str>,
    ) -> anyhow::Result<Vec<AliasRow>> {
        self.list_alias_rows(scope, canonical_id).await
    }

    async fn upsert_vector(&self, memory_id: &str, dim: usize, vec: &[f32]) -> anyhow::Result<()> {
        self.upsert_vector(memory_id, dim, vec).await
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
        self.upsert_vector_if_content(memory_id, dim, vec, title, body, model_fp)
            .await
    }

    async fn stale_vector_ids(&self, limit: usize, model_fp: &str) -> anyhow::Result<Vec<String>> {
        self.stale_vector_ids(limit, model_fp).await
    }

    async fn get_all_vectors(&self) -> anyhow::Result<Vec<(String, usize, Vec<f32>)>> {
        self.get_all_vectors().await
    }

    async fn memories_without_vector(&self, limit: usize) -> anyhow::Result<Vec<String>> {
        self.memories_without_vector(limit).await
    }

    async fn memory_ids_after(
        &self,
        after_id: Option<&str>,
        limit: usize,
    ) -> anyhow::Result<Vec<String>> {
        self.memory_ids_after(after_id, limit).await
    }

    async fn transcripts_without_vector(
        &self,
        after_id: Option<&str>,
        limit: usize,
    ) -> anyhow::Result<Vec<TranscriptRecord>> {
        self.transcripts_without_vector(after_id, limit).await
    }

    async fn knn(
        &self,
        query_vec: &[f32],
        k: usize,
        filter: &KnnFilter,
    ) -> anyhow::Result<Vec<(String, f32)>> {
        self.knn(query_vec, k, filter).await
    }

    async fn knn_ranged(
        &self,
        query_vec: &[f32],
        k: usize,
        filter: &KnnFilter,
        range: Option<&TimeRange>,
    ) -> anyhow::Result<Vec<(String, f32)>> {
        self.knn_ranged(query_vec, k, filter, range).await
    }

    // ---- transcripts 段向量三方法（语义见 trait 文档；与
    // memory_vectors 三法同构，占位段行语义见各方法注） ----

    async fn transcript_upsert_vec(
        &self,
        transcript_id: &str,
        embedding: &[f32],
    ) -> anyhow::Result<()> {
        self.transcript_upsert_vec(transcript_id, embedding).await
    }

    async fn transcript_upsert_vec_live(
        &self,
        transcript_id: &str,
        embedding: &[f32],
    ) -> anyhow::Result<bool> {
        self.transcript_upsert_vec_live(transcript_id, embedding)
            .await
    }

    async fn transcript_delete_vec(&self, ids: &[&str]) -> anyhow::Result<()> {
        self.transcript_delete_vec(ids).await
    }

    async fn transcript_knn(
        &self,
        qvec: &[f32],
        k: usize,
        owner: &str,
        range: Option<&TimeRange>,
    ) -> anyhow::Result<Vec<(String, f32)>> {
        self.transcript_knn(qvec, k, owner, range).await
    }

    async fn transcript_bm25_native(
        &self,
        q: &str,
        owner: &str,
        limit: usize,
    ) -> Option<anyhow::Result<Vec<(String, f32)>>> {
        self.transcript_bm25_native(q, owner, limit).await
    }

    async fn memories_by_source(&self, prefix: &str) -> anyhow::Result<Vec<String>> {
        self.memories_by_source(prefix).await
    }

    async fn memories_by_source_prefix(&self, prefix: &str) -> anyhow::Result<Vec<Memory>> {
        self.memories_by_source_prefix(prefix).await
    }

    async fn list_memories_by_source(
        &self,
        source_prefix: &str,
        view: Option<&ScopeView>,
        status: Option<&MemoryStatus>,
        limit: u32,
        offset: u32,
    ) -> anyhow::Result<Vec<Memory>> {
        self.list_memories_by_source(source_prefix, view, status, limit, offset)
            .await
    }

    async fn append_event(&self, e: &NewEvent) -> anyhow::Result<String> {
        self.append_event(e).await
    }

    async fn list_recent_events(
        &self,
        limit: u32,
    ) -> anyhow::Result<Vec<(String, String, String, String)>> {
        self.list_recent_events(limit).await
    }

    async fn stats_counts(&self) -> anyhow::Result<StatsCounts> {
        self.stats_counts().await
    }

    /// 行数计数（trait 面 [`StoreBackend::count_memories_ranged`]，M113/
    /// R7-I② `X-Total-Count` 面）——纯转发。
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
        self.count_memories_ranged(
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
    /// M113/R7-I① 下拉源）——纯转发。
    async fn distinct_scopes(
        &self,
        view: Option<&ScopeView>,
        limit: u32,
    ) -> anyhow::Result<Vec<String>> {
        self.distinct_scopes(view, limit).await
    }

    /// transcripts 行数计数（trait 面 [`StoreBackend::count_transcripts`]，
    /// M113/R7-I②）——纯转发。
    async fn count_transcripts(&self, filter: &TranscriptFilter) -> anyhow::Result<u64> {
        self.count_transcripts(filter).await
    }

    /// 事件按日计数（trait 面 [`StoreBackend::event_daily_counts`]，
    /// M113/R7-J 时序图数据源）——纯转发。
    async fn event_daily_counts(
        &self,
        kinds: &[String],
        days: u32,
    ) -> anyhow::Result<Vec<(String, String, u64)>> {
        self.event_daily_counts(kinds, days).await
    }

    async fn latest_event_payloads(
        &self,
        kinds: &[String],
    ) -> anyhow::Result<Vec<(String, Option<serde_json::Value>)>> {
        self.latest_event_payloads(kinds).await
    }

    async fn list_events_by_kind(
        &self,
        kind: &str,
        limit: u32,
    ) -> anyhow::Result<Vec<crate::backend::Event>> {
        self.list_events_by_kind(kind, limit).await
    }

    async fn prune_events(&self, kind: &str, before: &str) -> anyhow::Result<u64> {
        self.prune_events(kind, before).await
    }

    async fn list_dream_run_events(
        &self,
        run_id: Option<&str>,
        limit: u32,
    ) -> anyhow::Result<Vec<crate::backend::Event>> {
        self.list_dream_run_events(run_id, limit).await
    }

    /// 审计浏览窗口（trait 面 [`StoreBackend::list_events_filtered`]，
    /// R8-C/M115）——纯转发。
    async fn list_events_filtered(
        &self,
        q: &crate::query_ir::EventQuery<'_>,
        offset: u32,
        limit: u32,
    ) -> anyhow::Result<(Vec<crate::backend::Event>, u64)> {
        self.list_events_filtered(q, offset, limit).await
    }

    // ---- webhooks 六法（v19）——与 SQLite 逐语义
    // 等价（kinds JSONB ↔ TEXT JSON 串；enabled BOOLEAN ↔ INTEGER；行
    // 解码 kinds 损坏 fail-open 空集同款） ----

    async fn create_webhook(
        &self,
        url: &str,
        secret: &str,
        kinds: &[String],
    ) -> anyhow::Result<crate::backend::WebhookRecord> {
        self.create_webhook(url, secret, kinds).await
    }

    async fn list_webhooks(&self) -> anyhow::Result<Vec<crate::backend::WebhookRecord>> {
        self.list_webhooks().await
    }

    async fn update_webhook(
        &self,
        id: &str,
        url: Option<&str>,
        kinds: Option<&[String]>,
        enabled: Option<bool>,
    ) -> anyhow::Result<Option<crate::backend::WebhookRecord>> {
        self.update_webhook(id, url, kinds, enabled).await
    }

    async fn delete_webhook(&self, id: &str) -> anyhow::Result<bool> {
        self.delete_webhook(id).await
    }

    async fn set_webhook_cursor(&self, id: &str, last_delivered_id: &str) -> anyhow::Result<()> {
        self.set_webhook_cursor(id, last_delivered_id).await
    }

    async fn list_events_since(
        &self,
        after_id: &str,
        limit: u32,
    ) -> anyhow::Result<Vec<crate::backend::Event>> {
        self.list_events_since(after_id, limit).await
    }

    async fn delete_dream_state(&self, key: &str) -> anyhow::Result<()> {
        self.delete_dream_state(key).await
    }

    /// trait [`StoreBackend::take_dream_state`] 桥接。
    async fn take_dream_state(&self, key: &str) -> anyhow::Result<Option<String>> {
        self.take_dream_state(key).await
    }

    async fn list_dream_state_prefix(&self, prefix: &str) -> anyhow::Result<Vec<(String, String)>> {
        self.list_dream_state_prefix(prefix).await
    }

    async fn snapshot_to(&self, dst: &Path) -> anyhow::Result<()> {
        self.snapshot_to(dst).await
    }

    fn snapshot_suffix(&self) -> &'static str {
        self.snapshot_suffix()
    }

    fn backend_name(&self) -> &'static str {
        self.backend_name()
    }

    fn bm25_native(&self) -> bool {
        self.bm25_native()
    }

    async fn bm25_search(
        &self,
        query_tokens: &[String],
        filter: &MemFilter,
        cap: usize,
    ) -> anyhow::Result<Option<Vec<SearchHit>>> {
        self.bm25_search(query_tokens, filter, cap).await
    }

    // ---- handoffs 交接单 DAO（v13 表；sqlite 同形，双后端等价） ----

    async fn create_handoff(&self, h: &NewHandoff) -> anyhow::Result<HandoffRecord> {
        self.create_handoff(h).await
    }

    async fn get_handoff(&self, id: &str) -> anyhow::Result<Option<HandoffRecord>> {
        self.get_handoff(id).await
    }

    async fn list_handoffs(
        &self,
        user: &str,
        my_teams: &[String],
        direction: &str,
        statuses: &[HandoffStatus],
    ) -> anyhow::Result<Vec<HandoffRecord>> {
        self.list_handoffs(user, my_teams, direction, statuses)
            .await
    }

    async fn list_handoffs_all(
        &self,
        statuses: &[HandoffStatus],
    ) -> anyhow::Result<Vec<HandoffRecord>> {
        self.list_handoffs_all(statuses).await
    }

    // ---- conflicts 矛盾裁决表三法（v22 表；sqlite 同形，双后端
    // 等价——契约源 = backend.rs trait 文档） ----

    async fn insert_conflict(&self, c: &NewConflict) -> anyhow::Result<ConflictRecord> {
        self.insert_conflict(c).await
    }

    async fn list_conflicts(
        &self,
        owner: Option<&str>,
        statuses: &[ConflictStatus],
        limit: u32,
        offset: u32,
    ) -> anyhow::Result<Vec<ConflictRecord>> {
        self.list_conflicts(owner, statuses, limit, offset).await
    }

    async fn open_proposal_for(&self, target_id: &str) -> anyhow::Result<Option<String>> {
        self.open_proposal_for(target_id).await
    }

    async fn get_conflict(&self, id: &str) -> anyhow::Result<Option<ConflictRecord>> {
        self.get_conflict(id).await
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
        self.resolve_conflict(id, to, resolution, actor, abandon, restore, reason)
            .await
    }

    async fn set_handoff_status(
        &self,
        id: &str,
        to: HandoffStatus,
        _actor: &str,
    ) -> anyhow::Result<HandoffRecord> {
        self.set_handoff_status(id, to, _actor).await
    }

    async fn claim_handoff(
        &self,
        id: &str,
        claimer: &str,
        _actor: &str,
    ) -> anyhow::Result<HandoffRecord> {
        self.claim_handoff(id, claimer, _actor).await
    }

    async fn redirect_handoff(
        &self,
        id: &str,
        new_to_user: &str,
        expect_status: HandoffStatus,
        _actor: &str,
    ) -> anyhow::Result<HandoffRecord> {
        self.redirect_handoff(id, new_to_user, expect_status, _actor)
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
        self.handoff_reachable(to_user, my_teams, row_owner, machine, session_id)
            .await
    }
}
