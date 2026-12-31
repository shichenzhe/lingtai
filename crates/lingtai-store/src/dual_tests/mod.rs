//! 双后端等价用例集（原 pg.rs dual_tests 上提 crate 级：用例对
//! StoreBackend trait 编程、sqlite+pg 双臂参数化，非 pg 私有）。
// ---- 双后端参数化契约测试（同一断言集，sqlite + pg 都绿是核心交付）。
// 夹具助手族（harness/pg_only/pgsearch_only）的同源副本在
// lingtai-memory tests/pg_facade（门面用例所需）——批 14 收敛 ----
mod acl_team;
mod apply_applied_guard;
mod compliance;
mod conflicts;
mod entity_graph;
mod events;
mod harness;
mod login_codes;
mod memories;
mod memories_query;
mod migrations;
mod occurred_at;
mod pg_connect;
mod pinned;
mod restore_archived;
mod retrieval;
mod rollback_audit;
mod rollback_guard;
mod stats_cache;
mod transcripts;
mod triggers;
mod users_auth;
mod vector_hash;
mod webhooks;
