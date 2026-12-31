# LingTai Architecture Overview

English | [简体中文](architecture.zh-CN.md)

**What this document is.** The architecture panorama of LingTai, a self-hosted Agent memory hub: data model, identity and access, write paths, retrieval, Dream distillation, governance, operations, and known boundaries. It describes the current implementation as it stands (state as of 2026-11-29); wherever it disagrees with the code, the code prevails.

**The one-sentence claim.** LingTai is one auditable ledger with everything else built as views over it: the store is the single source of truth and `lingtai-server` the sole writer, and every capability on top — retrieval, offline distillation, client adaptation, human governance — reads and writes through that ledger under four standing rules: single source of truth, dual-backend equivalence, zero-drift degradation, gated writes (§1).

![Five-layer architecture](images/architecture-layers.svg)

**Who it is for.**

- A first-time reader building a mental model: read §1–§3 in order, then jump to the question you care about — §4 identity and access, §5 write paths, §6 retrieval, §7 dream distillation, §8 governance.
- A contributor changing behavior: treat §2 (overall shape), §3 (data model), and §5 (write surfaces) as the load-bearing map, and check §10 before assuming something is missing rather than deliberately bounded.
- Operators: deploy via [docs/deployment.md](deployment.md); the interface surface (81 REST route entries / 10 MCP tools / 15 CLI subcommands) is [docs/api.md](api.md); configuration keys are [docs/configuration.md](configuration.md); evaluation and acceptance are [docs/testing.md](testing.md); client onboarding is [docs/integrations.md](integrations.md).

---

## 1. Architectural Thesis

LingTai is a **self-hosted (intranet-first) Agent memory hub**: an individual shares context/memory/experience across machines and across Agents; a team shares by scope internally. Agents read and write over MCP; humans review and govern via the Web UI (the `/app` static workbench) and REST; all LLM calls go to **self-deployed** endpoints (vLLM / OpenAI-compatible chat, Embedding, and TEI-shaped Reranker are each configured independently), with zero external SaaS dependencies.

The architecture rests on four principles (established at kickoff, derived from early pain points); everything later in this document is an application of one of them:

1. **Single source of truth** — the database is the ledger and never a cache: every memory lands in the store traceably, the version chain supports rollback, and every action enters the events audit stream. The escape hatch keeps the ledger yours — Markdown export plus a plain single-file SQLite database; at any moment the data does not belong to the system.
2. **Dual-backend equivalence** — one set of behavioral semantics, test-by-test equivalent on SQLite and PostgreSQL (retrieval, filtering, and migration included).
3. **Zero-drift degradation** — LLM unconfigured = capability off, never an error: retrieval degrades to pure BM25 in the vectorless state; when the endpoint is unavailable, L0 summarization drops that segment while generate still emits the rest; every new switch defaults to the previous world byte-for-byte.
4. **Governance gates** — human quality control narrowed to DELETE-class (the auto-approval policy): REST save / MCP `memory_add` land pending first — they reach active only through human approval or the auto-review policy; dream pipeline outputs are auto-approved straight to active (§7.3); the upsert-by-source new-source branch remains the only other write surface landing active directly, gated by require_approval (§5.2).

### Quick numbers

| Face | Count |
|---|---|
| Crates | 12 (`types` / `store` / `llm` / `memory` / `search` / `graph` / `identity` / `dream` / `ingest` / `mcp` / `server` / `cli`) + 1 integration directory |
| Core tables | 20 (migrations v1..v32, PG chain v1..v33 — the PG-specific v9/v24 land only on that side; vector storage and the PG-side bm25 index sit outside the core tables) |
| REST | 81 route entries (101 method handlers) |
| Web UI | the `/app` static workbench (21 pages; JS modules over REST, no build chain) |
| MCP | 10 tools (wire frozen) + optional native skills face (off by default) |
| CLI | 15 top-level subcommands (`memory`/`session`/`handoff` noun groups; `config` carries 3 subcommands of its own) |
| Dream pipeline | six passes (6 pass functions; the write-time checks are three — the encode source check, the entity source check (both candidates against their own source before they are stored) and the cross_check hook — none is a pass slot) |
| Graph | `entities` / `entity_relations` tables, adjacency walk, `graph_hits` pipeline (the memory-edge graph is retired) |
| Ingest | 11 implemented adapters + 2 registered stubs (13 known agent names) |

## 2. Overall Shape

Bottom-up: the five layers (§2.1), the workspace topology (§2.2), the runtime modes and ports (§2.3), the rationale behind the technology choices (§2.4), and the bilingual language negotiation on the human faces (§2.5).

### 2.1 The Five Layers at a Glance

- **L0 — the ledger (storage).** The storage abstraction lives in `lingtai-store`: the `StoreBackend` trait with two behaviorally equivalent backends (SQLite for zero-config standalone, PostgreSQL for teams), the version chain, the audit stream, the Markdown escape hatch, and the `Store` facade exposing 13 narrow repository views (`store.memories()` etc.) — consumers go through the views, never the whole `Store`. The two backends' query faces converge on single-sourced construction: the `list_memories` WHERE clause is built once by the dialect IR (`query_ir.rs` — a `Dialect` trait carrying every WHERE difference between the backends across its eleven methods: placeholder form, text/int/timestamptz cast resolution, boolean literals, empty-stack anchor, TTL-now and time-bound binding forms, the tags multi-value traversal forms (`tags_source` / `tags_elem`); row mapping/execution/paging stay per backend), the four-channel visibility predicate is a database view (`v_scope_visible`, created and self-healed on both engines, equivalence-locked against the frozen inline template — §4.7), the purge cascade's table order is one shared list (`purge_ir.rs`), and the SQLite migration ladder is folded to the same two-phase shape as PG (§3.2). The same IR also builds the audit-browse WHERE (`build_events_where`: kind IN → actor equality → an `at` range — a half-open `[since, until)`, unlike the memories' closed interval on the business event time `occurred_at` (rows without one fall back to `created_at`; §3.4)). The shared `lingtai-types` kernel is driver-free (CoreError carries `Db(String)`; driver errors convert to text at the store edge). Everything above it reads and writes through this ledger; the database is the single source of truth, never a cache.
- **L1 — the service (`lingtai-server`).** The axum process that is the **sole write point**: REST `/api`, MCP `/mcp` (streamable-http), the static Web UI, authentication, backup scheduling, and the schedulers (dream / ingest / transcripts-retention / events-retention / webhook delivery / prospective due scan / monitor telemetry / embed backfill). Cluster roles split it into stateless `api` replicas and the single lock-holding `worker`.
- **L2 — the distillation (`lingtai-dream` + `lingtai-ingest`).** The offline passes that turn raw transcripts into layered memory: encode episodic summaries (each candidate memory checked against its source transcript before it is stored), upgrade to semantic, merge equivalents, build profiles, extract entities (each entity/relation candidate checked against its source before it is stored, since 2026-12-31 — a fail-open gain, not a gate: a failed judging call stores the candidates), promote to shared scopes. Ingest adapters feed the raw layer through 11 implemented adapters (10 Agent formats + the docs channel) plus 2 registered stubs. Dream outputs are auto-approved with a rollback-able safety net.
- **L3 — the adaptation (`lingtai-mcp` + `integrations/`).** What Agent clients actually touch: the MCP ten-tool surface over stdio or http — on rmcp 3.12 with **two protocol generations coexisting** (2026-07-28: sessionless direct connection, no `initialize`/`Mcp-Session-Id`, signaled per-request via `_meta`; 2025-06-18: the legacy `initialize` session — both advertised, clients pick), the new `server/discover` and `subscriptions/listen` endpoints, and the unchanged identity chain (auth_mw double-inserts AuthContext + MemIdentity into the request extensions; rmcp carries them into the tool context as `http::request::Parts`, extracted by `IdentityPart` — isomorphic across both paths), plus the optional per-machine local gateway (8421) and the Claude Code hooks package (session-start / session-end / precompact). Beyond the tool surface, the optional native MCP **skills supply face** — SEP-2640's `skills/list` / `skills/get` / `resources/list` / `resources/read` serving every active procedural memory straight from the DB (`[mcp] skills_supply` gating, off by default; §6.7), with resource subscription notifications lit through `subscriptions/listen` when it is on.
- **L4 — the governance.** The human review surfaces and guardrails layered over everything: the `/app/review` queue, write gates (`require_approval`), TTL and retention, the conflicts adjudication queue, ACL/team/tier management, the append-only events audit, and per-user export/purge — plus the tiered events-retention scheduler (whitelist-only pruning of the event kinds listed in `[events_retention]` — the default whitelist holds only the retired `memory.exposed` at 30 days, to drain its stock — self-audited as `events.pruned`; unlisted kinds including every future event constant stay forever — the audit-ledger safety edge; the GDPR anonymization UPDATE in §8.3 remains the sole other mutation face).

### 2.2 Workspace Topology

```
lingtai/
├── crates/
│   ├── lingtai-types    # shared kernel, zero IO: model.rs (Memory/
│   │                    #   MemoryType/MemoryStatus/Transcript/Event/
│   │                    #   HandoffRecord/HandoffStatus + validate), query.rs
│   │                    #   (selectors), pointer.rs (`lt:t:` parsing primitives,
│   │                    #   consumed alike by dream/MCP/REST), reasons.rs
│   │                    #   (event reason constants), i18n.rs (Lang
│   │                    #   normalization + Accept-Language q negotiation),
│   │                    #   text.rs (truncate_chars / truncate_chars_ellipsis)
│   ├── lingtai-store    # storage: the StoreBackend contract
│   │                    #   + the two
│   │                    #   equivalent backends + the Store facade with 13
│   │                    #   narrow repository views (views.rs; consumers go
│   │                    #   through the views, never the whole Store)
│   │   ├── backend/      #   7 files: mod (umbrella re-exports) + kinds
│   │                #   (event/limit constants) + rows (row types) + validators
│   │                #   (shared input validation) + trait_def (the StoreBackend
│   │                #   async contract) + search_contract (retrieval types) +
│   │                #   tests; TimeRange/ScopeSel re-exported from lingtai-types
│   │   ├── sqlite/      #   16 production files: mod/migrations/backend_bridge
│   │   │                #   + 13 domain files (two-tier: real bodies
│   │   │                #   + thin bridges); rusqlite + on_blocking_pool;
│   │   │                #   PRAGMA user_version two-phase migration (v0 = DDL +
│   │   │                #   full init sequence / current-version
│   │   │                #   structural self-heal / intermediates refused);
│   │   │                #   tests/ holds the embedded unit tests (mod.rs + 11 files)
│   │   ├── pg/          #   same-shape 16 files (two-tier); the
│   │   │                #   dual-backend equivalence suite lives in src/dual_tests/;
│   │   │                #   sqlx (no macros); schema_migrations ledger; pgvector
│   │   │                #   HNSW + pg_search BM25 (pdb.jieba / pre-tokenized array
│   │   │                #   queries / TopK push-down + Rust tiebreak; tantivy
│   │   │                #   escape hatch) + session advisory lock single-writer
│   │   │                #   guard + periodic probe
│   │   ├── query_ir.rs  #   dialect IR: Dialect (Sqlite/Pg) + MemQuery +
│   │   │                #   build_memories_where — the list_memories WHERE clause is
│   │   │                #   built once here, both backends consume it; the tags
│   │   │                #   multi-value OR predicate joins the clause chain (SQLite
│   │   │                #   json_each / PG jsonb_array_elements_text symmetric forms,
│   │   │                #   zero new BoundArg variants)
│   │   ├── purge_ir.rs  #   purge cascade IR: one FK-ordered shared table
│   │   │                #   list + per-table DELETE text; both backends loop it
│   │   ├── tpointer_store.rs  # display-semantics pointer resolver (couples
│   │   │                #   StoreBackend; the pure parsing primitives live in
│   │   │                #   lingtai-types::pointer)
│   │   ├── test_support.rs   # cross-crate test-fixture single source (the
│   │   │                #   dual-backend harness; test-util feature gate)
│   │   └── export.rs    #   Markdown escape-hatch export (the compliance face)
│   ├── lingtai-llm      # LLM clients, OpenAI-compatible,
│   │                    #   port-per-file —
│   │   ├── chat.rs      #   ChatClient (completions; 60s default total timeout —
│   │   │                #   per-slot `timeout_secs` key; with_timeout_secs overrides)
│   │   ├── embed.rs     #   EmbedClient (embed / embed_queries)
│   │   ├── rerank.rs    #   RerankFormat (tei/cohere) + RerankerCfg + the
│   │   │                #   Reranker HTTP client (4 wiremock tests + 1
│   │   │                #   env-gated live round-trip)
│   │   ├── config.rs    #   ChatCfg / EmbedCfg (the [llm.*] config face)
│   │   └── http.rs      #   HTTP client builder for lingtai's own faces
│   │                    #   (serve / local gateway / REST forwarding — always
│   │                    #   no_proxy; the external [llm.*] endpoints stay out)
│   ├── lingtai-memory   # memory-write domain (the search/graph/llm deps —
│   │                    #   the topmost core-domain crate) —
│   │   ├── events.rs    #   events-table audit constants single-sourced (event
│   │   │                #   kinds defined here, plus memory.ack / memory.due
│   │   │                #   re-exported from lingtai-store — + 3 auxiliaries
│   │   │                #   RETENTION_ACTOR / INVALIDATE_ACTOR /
│   │   │                #   INVALIDATE_EVENT_IDS_MAX; values byte-identical,
│   │   │                #   legacy *_EVENT_KIND unified under the EVENT_* prefix;
│   │   │                #   memory.feedback / memory.exposed are the retired feedback
│   │   │                #   line's kinds, kept for reading stock)
│   │   ├── service.rs   #   MemoryService — 18 method bodies (16 pub incl.
│   │   │                #   new + the 2 private audit helpers; borrows the
│   │   │                #   facade-held run_context / invalidate-on-rewrite
│   │   │                #   slots per call)
│   │   ├── ledger.rs    #   LedgerService — the 5 ledger methods (capture /
│   │   │                #   capture_timed / index_transcript / deindex_transcript /
│   │   │                #   invalidate_transcript_memories)
│   │   ├── hooks.rs     #   cross-domain retrieval side-effect ports: WriteHooks
│   │   │                #   (sync_index / embed_memory / index_add / bm25_search)
│   │   │                #   + LedgerHooks (transcript_indexable / embed_transcript /
│   │   │                #   transcript_index_add / transcript_index_delete,
│   │   │                #   supertrait = WriteHooks); the Lingtai facade implements
│   │   │                #   them, forwarding to the lingtai-search engine;
│   │   │                #   services are built per call via
│   │   │                #   mem_svc()/ledger_svc() — no Arc cycles
│   │   └── facade.rs    #   the Lingtai composite facade: open/open_with_dims/
│   │                    #   open_with_backend assembly + assemble + the pub
│   │                    #   method family + the WriteHooks/LedgerHooks impls +
│   │                    #   snapshot/index_view; held by server/mcp/dream in
│   │                    #   production and by cli test fixtures
│   ├── lingtai-search   # retrieval domain (depends on types+store+llm, the
│   │                    #   Lingtai facade keeps one-line delegations) —
│   │   ├── engine.rs    #   SearchEngine — the facade's retrieval method
│   │   │                #   family (BM25/vector dual-road fusion +
│   │   │                #   conditional rerank + the transcripts segment
│   │   │                #   channel + embed backfill); hybrid_search_inner
│   │   │                #   is a seven-stage pipeline, SearchPlan
│   │   │                #   passed explicitly (stage-local vars stay in the
│   │   │                #   stage fns, cross-stage products ride the plan);
│   │   │                #   the only two pub fields
│   │   │                #   (index/transcript_index) are private — five
│   │   │                #   narrow delegate methods (index_add /
│   │   │                #   index_delete_memory_documents /
│   │   │                #   transcript_index_add / transcript_index_delete /
│   │   │                #   transcript_index_search) are the public face
│   │   ├── engine/      #   engine_stages.rs — the seven pipeline stages
│   │   │                #   (rewrite → time bounds → channel dispatch → dual
│   │   │                #   recall → fuse → rerank → hit assembly + touch
│   │   │                #   write-back) mechanically lifted out of engine.rs
│   │   ├── tuning.rs    #   SearchTuning — the 15 facade tuning slots
│   │   │                #   collapsed into one struct assigned at once;
│   │   │                #   clamping semantics single-sourced in normalized()
│   │   ├── index.rs     #   Indexer + TranscriptIndexer (jieba + tantivy BM25;
│   │   │                #   doubles as the pg_search query-side pre-tokenizer)
│   │   ├── cache_directory.rs  # CacheDirectory — the no-fsync tantivy Directory
│   │   │                #   behind both on-disk indexes (rebuildable caches)
│   │   ├── vector.rs    #   Embedder/Reranker thin wrappers + cosine / RRF /
│   │   │                #   recency pure functions
│   │   └── timeannot.rs #   TranscriptRender + deterministic time-notation
│   │                    #   primitives (no LLM, no IO)
│   ├── lingtai-graph    # graph domain (depends on store; the Lingtai facade
│   │                    #   keeps one-line delegations; dev-deps = tempfile /
│   │                    #   serde_json / lingtai-types / tokio / async-trait) —
│   │   ├── lib.rs       #   module declarations + re-exports only (the
│   │   │                #   memory-edge GraphBackend adapter layer is retired)
│   │   ├── service.rs   #   GraphService — the entity-graph query slot
│   │   │                #   (enabled / hops) + search_graph_hits /
│   │   │                #   entity_neighborhood + the TTL filter; one-line
│   │   │                #   delegations off the Lingtai facade, the setter
│   │   │                #   injected by the serve open chain)
│   │   └── hits.rs      #   graph_hits consumption primitives: the GraphHit
│   │                    #   family + graph_hits_anchor + the
│   │                    #   search_graph_hits pipeline — one shared source
│   │                    #   for REST /api/search and MCP memory_search
│   ├── lingtai-identity # identity domain (the rand/ldap3 production deps
│   │                    #   live here — lingtai-server carries neither
│   │                    #   (form_urlencoded/sha2 stay dev-only there for
│   │                    #   six test files); the five-form stacking
│   │                    #   relation is the crate doc's one figure (quoted
│   │                    #   in §4.1) —
│   │   ├── context.rs      #   AuthContext (the in-server consumption identity) +
│   │   │                #   MemIdentity (the MCP tool-layer identity —
│   │   │                #   defined here, re-exported by lingtai-mcp; the
│   │   │                #   middleware double-inserts both)
│   │   ├── credentials.rs  #   credential primitives: 32-byte random token
│   │   │                #   generation / sha256 hex storage / constant-time
│   │   │                #   comparison
│   │   ├── guard.rs        #   the authorization gate: role_for's five-tier
│   │   │                #   order + ScopeGuard's three-snapshot adjudication
│   │   │                #   + the Denial family (the management faces' 403
│   │   │                #   response bodies)
│   │   ├── identities.rs   #   AuthIdentities — the token identity table,
│   │   │                #   two-source resolve single point (static
│   │   │                #   bootstrap entry + users-table DB source) +
│   │   │                #   SUPER_USER + valid_username whitelist
│   │   ├── jwt.rs          #   JWT HS256 verification primitives, hand-written
│   │   │                #   (b64url / hmac_sha256 / verify_jwt — no
│   │   │                #   jsonwebtoken/hmac crates; the HMAC byte core
│   │   │                #   also serves the webhook signature)
│   │   ├── ldap.rs         #   Ldap3Verifier + LdapCfg + validate_ldap (the
│   │   │                #   ldap3 rustls stack; one fresh connection per
│   │   │                #   verification, whole-run deadline cap)
│   │   ├── login.rs        #   login_core — the six-step login pipeline
│   │   │                #   (404→422→400→429→401→503→403 ladder; three faces
│   │   │                #   share it; LoginCtx state face assembled by the
│   │   │                #   composition root)
│   │   ├── login_throttle.rs #  failed-login throttle counter: the sliding window per
│   │   │                #   account / per client address (policy + reserve/commit
│   │   │                #   slot + failure tracker; consumed by login_core; its
│   │   │                #   limiter_address — the IPv6-per-/64 key — by the anon limiter too)
│   │   ├── middleware.rs   #   auth_mw's nine segments became the explicit
│   │   │                #   ordered AuthStep chain (default_chain = the
│   │   │                #   assembly-order single point; auth_mw the thin
│   │   │                #   traversal) + PUBLIC_PATHS (mount/allow
│   │   │                #   single-source) + inject_identity (the
│   │   │                #   double-insert single point)
│   │   └── oauth.rs        #   the built-in lightweight AS: the five-endpoint
│   │                    #   group (well-known ×2 / register / authorize /
│   │                    #   token) + PKCE S256 + JWT issuance (OAuthCtx
│   │                    #   state face assembled by the composition root)
│   ├── lingtai-ingest   # multi-Agent session capture adapters: adapters/ registry with
│   │                    #   11 implementations (claude-code/codex/gemini-cli/opencode/pi/
│   │                    #   cursor/trae/workbuddy/deepseek-harness/qoder/docs; two more
│   │                    #   names registered as stubs awaiting format samples) +
│   │                    #   extract.rs common layer (segmentation / 24k truncation /
│   │                    #   credential redaction / at fidelity) + vision.rs (VLM
│   │                    #   description of docs inline images + session-JSONL image
│   │                    #   backfill: placeholder-line append, sha256-keyed
│   │                    #   original-image cache + raw-byte store / 1568 downscale +
│   │                    #   JPEG q85 / fail-open throughout) + the docs channel's
│   │                    #   PDF text extraction (pdf-extract, pinned =0.7.12) and
│   │                    #   ruzstd (deepseek-harness multi-frame zstd decoding)
│   ├── lingtai-dream    # L2 offline distillation, six passes: encode (with the built-in
│   │                    #   cross_check on-write hook + the write-time check) / upgrade /
│   │                    #   merge / profile / entity / promote (lib.rs: PASS_ORDER = the
│   │                    #   execution-order single source; per-pass files encode / upgrade /
│   │                    #   merge / profile / entity / promote +
│   │                    #   write_check (encode's write-time check, not a pass) +
│   │                    #   cross_check (the hook) + redact (the shared pattern library) +
│   │                    #   common (the owner↔scope mapping and LLM-output helpers); enc:o:
│   │                    #   ug: nm: mj: pf:o: ent:o: pv: gv: lt:e: lt:profile:
│   │                    #   lt:promote: lt:generalize: - the pointer and watermark keys)
│   ├── lingtai-mcp      # MCP dual transport: DirectBackend (stdio) / RestBackend (http);
│   │                    #   the ten tools memory_search/memory_get/memory_add/source_view/
│   │                    #   memory_edit/memory_deprecate (the latter two go through the gated
│   │                    #   proposal form)
│   │                    #   + reminder_ack (prospective due-reminder consumption ack —
│   │                    #   clears trigger_at/fired_at, keeps the row, idempotent)
│   │                    #   + handoff_list/handoff_get/handoff_accept (handoff notes — list /
│   │                    #   full read / idempotent recipient accept)
│   │                    #   + optional skills supply face (SEP-2640 skills/list / skills/get /
│   │                    #   resources list+read serving SKILL.md from the DB —
│   │                    #   [mcp] skills_supply gates, off by default; resource
│   │                    #   subscription notifications)
│   │                    #   + tool-layer authorization (MemIdentity — defined in
│   │                    #   lingtai-identity, re-exported here); access.rs (authorize_scope /
│   │                    #   authorize_row — role checks through ScopeGuard); extract.rs (write-face atomic
│   │                    #   extraction), judge.rs (write-face confidence judge),
│   │                    #   source_view.rs (the source_view pointer family —
│   │                    #   resolution / truncation / aggregated response, one
│   │                    #   source shared by direct and rest), skill_render.rs (the
│   │                    #   skill projection renderer — one source for the skills
│   │                    #   supply face and the hook's skill and due catalogs),
│   │                    #   subscription.rs (the subscriptions/listen
│   │                    #   polling loop, read-failure backoff)
│   ├── lingtai-server    # axum: REST + /mcp streamable-http + static workbench UI + auth (the
│   │                    #   auth domain's implementation homed in lingtai-identity;
│   │                    #   serve keeps the composition-root assembly
│   │                    #   face + the REST/UI login transport shells) + backup
│   │                    #   scheduling + dream_sched (six passes; discriminative/
│   │                    #   generative dual-client routing via [llm.chat_small]) +
│   │                    #   ingest_sched (incremental capture; [llm.vision] -> docs image
│   │                    #   description + session image backfill, cache under
│   │                    #   <data_dir>/imgcache, raw under <data_dir>/imgraw) + due_sched
│   │                    #   (prospective due-trigger scan, [prospective] scan_secs)
│   │                    #   + backfill_sched (embed backfill, [search] backfill_secs)
│   │                    #   + llm_settings.rs (the model-access settings face:
│   │                    #   /api/system/settings/llm + /test; the kv document
│   │                    #   settings:llm sealed with AES-256-GCM under
│   │                    #   [security] secrets_key; hot reload; event settings.updated)
│   │                    #   + the /metrics route + governance;
│   │                    #   src/api/ split per
│   │                    #   domain (mod.rs = router + cross-domain helpers; the
│   │                    #   seventeen domain files
│   │                    #   search/memories/transcripts/handoffs/conflicts/dream/users/admin/events/graph/
│   │                    #   audit/entities/export/me/team_project/kind_catalog/system),
│   │                    #   the composition root split (config.rs +
│   │                    #   config/tests.rs + storage.rs + run.rs, with run()
│   │                    #   as prepare → wire → serve_loop), sched.rs = the
│   │                    #   shared spawn_tick_loop skeleton (Template Method
│   │                    #   — eight interval tick loops homogenized: dream /
│   │                    #   ingest / webhook / transcripts-retention / due / monitor /
│   │                    #   events-retention / embed backfill; backup
│   │                    #   keeps its sleep loop), dream_sched dispatch
│   │                    #   table-driven by iterating lingtai_dream::PASS_ORDER
│   │                    #   (+ the serve-side dispatch-lock interlock test);
│   │                    #   cluster roles: role=api stateless replicas xN + the
│   │                    #   worker holding the scheduler (guard demotion: one scheduler
│   │                    #   holder per database; api holds no lock and coexists with a
│   │                    #   lock-holding worker)
│   └── lingtai-cli      # the lingtai binary (15 top-level subcommands + 3 config
│                        #   subcommands)
├── integrations/claude-code/   # hooks: session-start / session-end / precompact
│                               #   + settings.example.json + CLAUDE-memory.md
├── environments/pg17-all/      # test-container compose (PG17 all-in-one age+pg_search+vector)
├── environments/cluster/       # cluster-role compose (nginx + api ×2 + worker + PG17 all-in-one)
├── environments/ldap/          # OpenLDAP test container for real-LDAP tests (bootstrap.ldif)
├── deploy/                     # compose/ (the PG team production sample) + systemd/ unit sample
├── scripts/                    # test-all.sh standard full-gate entry + accept-m3.sh (PG
│                               #   serve end-to-end acceptance; contract doc
│                               #   docs/frozen-contracts.md) + devlog-bootstrap.sh
│                               #   + ui-verify.sh (browser-level Web UI behavior
│                               #   verification; suites under ui-verify/)
├── Dockerfile                  # multi-stage production image (the single binary's companion)
├── install.sh                  # one-shot installer — prebuilt release download
│                               #   (install.ps1 = the Windows counterpart)
├── README.zh-CN.md             # the Chinese README
├── config.example.toml         # the single-machine reference config (every key
│                               #   + its default + comments; capability keys
│                               #   as commented examples)
└── config.server.example.toml  # PG team-deployment template (same key set)
```

> **Restructure note (terminal 12-crate shape)**: the tree above is the terminal 12-crate
> shape, reached with zero behavior drift; the per-batch landing history lives in the SDD
> ledgers (`.superpowers/sdd/`). Two facts are recorded here because they are stated
> nowhere else:
>
> - **Authenticator, minimal form (adjudicated zero-code)**: the spec §4.4
> "outward `Authenticator::verify() -> Identity`" face does not get a wrapper
> struct — the chain + the supply are already single-sourced and stateable
> (`default_chain()` assembly order + `AuthIdentities` two-source resolve +
> `inject_identity`), verify()'s semantics living in the chain's two steps
> (ResolveChannels / JwtChannel); a wrapper would be a pass-through layer
> (YAGNI).
> - The serve crate's three startup log lines carry the **lingtai-server** name (changed
> with the crate's rename — announced breakage; REST paths, MCP wire, config keys, and
> persisted keys are byte-identical). The L0 summary face that used to live here
> (`session_summary.rs`, `GET /api/l0`, the `[gen] l0*` keys) was retired on 2026-12-16
> (Occam batch H).

### 2.3 Runtime Modes and Ports

| Mode | Command | Storage | Description |
|---|---|---|---|
| Standalone serve | `lingtai serve` | default SQLite (`data_dir`) | Full-featured, runs on one machine |
| Team serve | `lingtai serve --config server.toml` | `[storage] backend="postgres"` | The trio: fact tables + pgvector + pg_search BM25; pg_dump backups |
| Local gateway | `lingtai local` | pure REST client | **8421** serves streamable-http MCP (RestBackend, same surface as stdio); an optional local access point for stdio-only Agent clients (client wiring defaults to direct `/mcp` entries); performs no storage |

serve defaults to port **8420**; the local gateway to **8421**.

### 2.4 Technology Choices (Why)

- **rusqlite + sqlite-vec 0.1.9**: zero-config standalone; vec0 virtual tables (MATCH/k syntax, no OR REPLACE, cannot ORDER BY distance, zero vectors must be NULL — all of these limitations are already internalized in the implementation).
- **sqlx + pgvector (pg16, HNSW, `<=>` cosine)**: team scale + SQL push-down filtering (scope / type / time all go into WHERE — the row-level ACL does not, §6.1).
- **PG-mode BM25 = pg_search (ParadeDB)**: the memories data and the full-text index share one database —
  - `USING bm25` index + pdb.jieba tokenization, same dictionary lineage as jieba-rs on the tantivy side;
  - **case folding on both backends**: pdb.jieba lowercases by default (tantivy `LowerCaser` in its filter chain); the tantivy index tokenizer and the pre-tokenized query arrays mirror it through the single `jieba_folded_tokens` body (jieba cut → drop whitespace tokens → lowercase each token), so BM25 is case-insensitive for Latin letters on both backends (before 2026-12-14 a mixed-case query such as `macOS` hit on SQLite and missed on PG). Premise: the bm25 indexes are the default-configured `pdb.jieba` — the lowering lives on the index side, so an index built with `lowercase=false` would never be hit by a capitalized word;
  - queries use Rust-pre-tokenized token arrays + `|||` (OR) to sidestep the whitespace-token trap, TopK push-down + Rust-side (score, id) tiebreak;
  - tantivy is retained for the **sqlite full pipeline** (zero behavior change when pg_search mode was introduced) and the **PG tantivy escape hatch** (`bm25_backend="tantivy"`, for managed PG that cannot preload); "BM25 always tantivy" is retired in PG mode (retained in SQLite mode);
  - **the on-disk tantivy indexes are caches, not data**: `<data_dir>/index/` and `<data_dir>/transcripts-index/` are rebuilt from the ledger (the memories / transcripts tables) on every open, so they are opened through `CacheDirectory` (`crates/lingtai-search/src/cache_directory.rs`) — a tantivy `Directory` that delegates reads, deletes, locks and change watching to `MmapDirectory` and skips only the disk syncs (upstream syncs every segment file at terminate and replaces `meta.json` / `.managed.json` through a synced temp file — thirteen file syncs for a one-document commit (six segment files each synced at terminate, six `.managed.json` rewrites, one `meta.json` replacement), plus a directory sync whenever garbage collection removed files; on macOS each is an `F_FULLFSYNC`). The ledger stays durable per write (SQLite WAL with the default `synchronous`); the commit cadence is unchanged — every write still commits before it returns and is searchable at once. After a power loss the two directories may be incomplete and startup heals them: a broken `meta.json` / `.managed.json` fails the open and the existing wipe-and-retry rebuilds the directory, damaged segment files are retired by the rebuild's leading `delete_all_documents` before any query can read them ([testing.md](testing.md) §2.8). They belong to no backup set and need not be migrated. Measured 2026-12-14 on macOS, SQLite form, serial `POST /api/memories`: 125 ms → 12 ms per add on a machine shared with another session's builds, 126–129 ms → 6 ms in a quieter window (Linux / Windows not measured; readings in [testing.md](testing.md) §2.8). Before 2026-12-14 every index commit was flushed to disk;
  - the query-side tantivy **whitespace chunking** semantics stay as-is (dodging QueryParser phrase semantics — whole natural-language sentences would zero-hit).
- **axum + static workbench**: the Web UI is vanilla JS modules over REST with no frontend build chain (one vendored library, cytoscape); Rust renders no workbench page — dynamic text is escaped at every interpolation client-side, and the permission gate lives on the REST face. Absolute times are rendered in the browser's timezone through one shared `fmtAt` (server stamps are always UTC; a zone-less stamp is read as UTC).
- **shared page-loading helper**: eighteen page modules (the thirteen list pages, the four detail pages and the teams page) load through one `app.load` in `static/js/common.js`. A first load paints the skeleton; a re-read keeps the old rows until the new data lands (the page body carries a light refetch mask and goes `inert`); a fetch's result is merged into the page's `state` only while that load is still the newest one — a stale completion is dropped together with its error; **starting a new load aborts the superseded read** (since 2026-12-30, the React Query / SWR behaviour: `load` hands the fetch callback an `AbortSignal`, and the eighteen modules' callbacks pass it to every `api()` / `apiMeta()` read they issue in that load, including reads issued through their fetch helpers; page-lifetime name tables fetched once — `loadScopeNames` / `loadKindCatalog` — and reads outside the load function do not take it, otherwise an aborted name-table read would leave it empty for good; an aborted rejection is still dropped by sequence number); reads through `static/js/api.js` (GET / HEAD) have a 30 s default timeout — with a caller-supplied signal the two abort sources are combined (whichever fires first aborts the read) — the client aborts and throws an error carrying `timeout: true` (text `api.timeout`, landing as the “load failed” empty state plus the banner on a first load), while writes and `apiRaw` downloads get no default (a timeout is only the client giving up; the server may already have committed, so reporting “failed” would mislead); a 401 that is about to redirect leaves the picture untouched before the redirect (the helper recognises the “redirecting” mark on the error, not the status — a 401 without that mark, i.e. trust mode where there is no identity to fetch with, lands as an ordinary failure; since 2026-12-27, api-401-routing; see `docs/specs/2026-12-27-api-401-routing.md` §二). A bfcache restore (`pageshow` with `persisted`) revalidates in the background: no mask, no `inert`, no render at the entry, and when the returned value is byte-identical (normalized JSON) to the last landing nothing is re-rendered, so input, focus, selection and expanded rows stay as they were; when the returned value did change but the page body holds unsubmitted input (the same draft test the soft ticket uses — a user-edited control still in the document) nothing is re-rendered either: the result is not merged, the landing is not recorded (the next restore / switch-back still sees “changed” and tries again), and one toast says so (`common.load.held`, at most one per page per 10 s; since 2026-12-30) — the mainstream conservative approximation, React Query and a form library each owning their state; there is no component tree here. A user-started reload does not take this branch and re-renders as before (the search page's query box is itself a draft control). `load` answers `true` (landed and re-rendered), `"same"` (background, unchanged), `"held"` (background, changed, unsubmitted input in the page body) or `false` (not landed). Two contracts on the fetch callback: it does not write module-level mutable state — a textual source-marker guard holds this across the eighteen modules (a write routed through another function or a non-binding name is not caught), and its return value must be JSON-compatible (a contract in the helper's header comment), because the unchanged check compares the JSON text (on the teams page the current team and tab are the user's selection, not data — the callback leaves the selection it settled on in the load function's local, and the render function handed to the helper writes it back just before the landing re-render; it never enters the return value, which would pollute the unchanged check). The page's tail work happens after `load`, keyed on its answer — the six modules that read the answer recognise only `true` / `"same"`, so `"held"` falls into their existing “not landed” branch. Six pages have such tail work: the memory detail, audit and stats pages collapse an expanded row when a user-started re-read begins, and after a background revalidation only if the data changed; the entity page re-fetches an expanded row's detail once the list lands, or when an unchanged revalidation finds the row still a placeholder, and after a failed re-read collapses the expanded row only when the row on screen is still a placeholder (since the 2026-12-26 refetch-on-return batch: a failed background revalidation leaves an expanded complete detail card in place without re-rendering that block, the reason going to the top banner; deep semantics in `docs/specs/2026-12-26-refetch-on-return.md` §二); the transcript detail page re-fetches the distillation card only when the data changed; the teams page re-fetches the member list once the lists land (re-rendering the panel only on the members tab and only when the members changed) and, after a background landing, reads the memory counts once more. The other two ways of coming back to the page — switching back to the tab (`visibilitychange` on `document` to visible) and the network coming back (`online` on `window`, while the page is visible) — go through the same registration helper (`refetchOnReturn` in `common.js`) with a soft ticket: the entry of `load` admits it on three conditions (no other load in flight, no user-edited control still in the document inside the page body, and at least `STALE_MS = 5000` ms since the last successful landing [an unchanged landing counts; a failure does not re-anchor it — when the lid opens, the fetch the tab switch starts often fails before the network is back, and it must not shut out the network-back revalidation that follows]); a refused ticket answers `false` and does nothing, an admitted one takes the background path, and a page that never loaded reruns its first-load branch. Triggers arriving while a revalidation this registration started is in flight count as the same one (on a real restore `visibilitychange` precedes `pageshow`). Drafts count only user events (`isTrusted`) on controls inside `#page-body`, never a modal's input; controls replaced by a re-render are dropped from the set on the next input event. None of the registered load functions hand `load`'s answer back — the helper can tell only whether a load is the one it started, never whether it was admitted. Deep semantics in `docs/specs/2026-12-26-revalidate-on-visible.md` §二. The shell (the sider and header that `init()` injects) catches up on its own, outside this registration helper: it reads the review badge once more (always on a restore, under the `STALE_MS` rule counted from the last successful read on a tab switch-back / the network coming back — a failed read does not count; a read already in flight is not started again by a later switch-back / the network coming back / the poll, while a restore always reads, in flight or not), probes the identity face once more (always on a restore; under the `STALE_MS` rule counted from the last conclusive probe on a tab switch-back / the network coming back — an inconclusive probe does not count; a probe already in flight is not started again by a later switch-back / the network coming back, while a restore always probes, in flight or not; a full reload only when the probe finds a settled face — a logged-in identity or trust mode — that differs from the one the document was built with; an inconclusive probe or an expired session never reloads), reloads the whole page when the language was switched elsewhere, and re-applies the theme from `localStorage` in place — the last two only on a restore or a tab switch-back; the two reads are deferred to the next task, so the page's own revalidation read goes out first; a full reload the shell starts itself (identity face or language changed) goes through `reloadShell`: the switch-back / network-back one yields to a draft in the page body or an open modal and the forced probe on a restore does not — while it yields, the document stays on the identity face and language it was built with and is checked again on the next return; see `docs/specs/2026-12-27-shell-refresh-on-return.md` §二 and `2026-12-27-shell-staleness-on-success.md` §二 for the details; the in-flight dedupe (one in-flight counter per read, the same shape as `load`'s `inflight`, since 2026-12-27) is in `2026-12-27-shell-inflight-dedupe.md` §二; the network-back identity probe, the decision matrix and the yield are in `2026-12-27-shell-identity-closeout.md` §二. `oauth-consent.js` keeps its own loader.
- **Entity graph without a graph database**: the entity graph (`entities` / `entity_relations`, produced by the dream `entity` pass) is walked on the relational tables by recursive CTE and served by `GET /api/graph/entities`, `/api/entities*`, the `/app/entities` page, and the `graph_hits` context block. The memory-edge graph that used to sit here — `memory_edges` writes, the dream link pass, `GET /api/graph`, and the Apache AGE / Neo4j query projections — was retired on 2026-12-14 (Occam batch C); the `memory_edges` table stays in the schema, unwritten.
- **tokio fully async**; rusqlite isolated via `on_blocking_pool`.
- **pdf-extract pinned `=0.7.12`** (the docs channel's PDF text extraction): deliberate — under 0.x semver a minor bump is a breaking change, so the pin is not to be normalized back to `^0.7`.
- **ring 0.17**: the AEAD primitive behind the model-access settings seal (§9.3) — the whole settings document is sealed with AES-256-GCM (12-byte random nonce) under a key HKDF-derived (SHA-256, domain-separated) from the `[security] secrets_key` master key; the JWT / token primitives elsewhere stay hand-written, no SDK.
- **rust-i18n 4**: the two Rust-side dictionaries (serve `locales/ui.yml` / cli `locales/cli.yml`) ride rust-i18n — external YAML with a `t!` macro and a zh fallback chain, compile-time embedded (no runtime file reads). Selection rationale and the serve/cli consumption-shape difference are in §2.5.

### 2.5 Language Negotiation on the Human Faces

The two human-facing surfaces are bilingual (Chinese/English); the Agent-facing surfaces are deliberately untouched — MCP tool descriptions and REST API error messages keep their current language (a stated non-goal). The two negotiation chains are independent and share no preference storage:

| Face | Negotiation chain | Default |
|---|---|---|
| Web UI | `lt-lang` cookie → header toggle button showing the target language (中 when in English, EN when in Chinese; sets the cookie, then reloads) → `Accept-Language` auto-detection when no cookie (zh* → zh, en* → en; no zh*/en* entry at all → the zh default) | zh |
| CLI | `--lang <zh\|en>` global flag (available on every subcommand) → `LT_LANG` env | zh |

- Both defaults equal the previous posture, so the default paths are zero-drift (the Web UI was Chinese; CLI prose was mostly Chinese). `RUST_LOG` diagnostic logging stays English on both faces.
- Everything on the wire is the lowercase string `zh` / `en`; inputs are normalized before matching (`ZH`, `zh-CN` → zh), and unknown values fall back silently to the face default — never an error. `Accept-Language` parsing honors q values (RFC 7231: bare entries weigh q=1.0, first entry wins ties). Pure-JS pages auto-detect from `navigator.language` (browser side) while the server-rendered entries read `Accept-Language` — same priority shape, different detection source.
- Dictionary layout: Web UI **page content** lives in `static/js/i18n.js` — a hand-written JS dictionary (zero new JS dependencies) with `t()` and `{name}` interpolation; since 2026-12-29 the dictionary tables are split by first-segment key prefix into seven `static/js/i18n-<domain>.js` fragments (admin / common / login / memories / nav / review / teams, each exporting `{ zh, en }` with one key per line) that the entry merges with `Object.assign` — duplicate keys have no runtime guard there and are pinned by the key-set guards' cross-fragment uniqueness; the **server-rendered pieces** (the shell `<title>` / `<html lang>` swap and the login form / error copy) live in `lingtai-server/locales/ui.yml`; CLI output lives in `lingtai-cli/locales/cli.yml`. Key-set guards on all three dictionaries lock zh/en parity and the key count.
- **rust-i18n 4** carries the two Rust-side YAML dictionaries — `_version: 2` one-file bilingual form, compile-time embedded, miss → zh fallback → the key itself; interpolation is `%{name}` (the JS side's `{name}` coexists, each documented at its call site). The two consumers differ in shape, each matching its concurrency model: serve is per-request multilingual, so every lookup passes the locale explicitly (`t!(key, locale = …)` — no global `set_locale`, which concurrent requests would trample); the CLI is process-level single-language, so the entry point resolves once (`--lang` / `LT_LANG` / default) and calls `rust_i18n::set_locale` globally. The `Lang` enum and the negotiation primitives (normalization, Accept-Language q parsing) are single-sourced in `lingtai-types::i18n` — rust-i18n itself does no negotiating.

## 3. Data Model (What Is Stored)

The data model spans nineteen core tables: §3.1 gives the inventory, the ER skeleton, and the authoritative DDL; §3.2 the migration ledger v1..v31; §3.3 the memory lifecycle and state machine. The lifecycle governance of the raw layer (transcript retention, memory TTL, untrusted isolation, prospective triggers) lives with the distillation story in §7.8.

### 3.1 The Nineteen Core Tables (SQLite DDL authoritative form; PG mirrors the shape)

Inventory first, DDL after. Vector storage and the PG full-text index are deliberately outside this set (they are derived/rebuildable from the core tables).

| # | Table | Role |
|---|---|---|
| 1 | `memories` | The memory ledger itself (type/scope/status/confidence/sources + TTL column + prospective-trigger columns + business event-time column) |
| 2 | `memory_versions` | The version chain — full snapshots on every edit/status flip/rollback |
| 3 | `transcripts` | Raw Agent sessions (dream encode's raw material; tenant `owner` column) |
| 4 | `events` | The append-only audit stream |
| 5 | `scope_acl` | Explicit per-scope ACL rows (reader/writer/admin) |
| 6 | `dream_state` | KV store for dream watermarks and dedup memos |
| 7 | `gen_cache` | Server-side generated-artifact cache (legacy — no longer read or written since the L0 face was retired on 2026-12-16; the table is kept, not dropped) |
| 8 | `users` | User accounts (super-admin flag, soft-disable) |
| 9 | `user_tokens` | Multi-token credentials (hash-only, per-token label and optional TTL) |
| 10 | `memory_edges` | memory↔memory undirected edges (legacy — no longer written since the memory-edge graph was retired on 2026-12-14; the table is kept, not dropped) |
| 11 | `project_team` | project→team ownership mapping (promote L2's resolution source) |
| 12 | `handoffs` | Cross-user handoff notes (the session-handoff channel's ledger) |
| 13 | `entities` | Entity-graph nodes (normalized names) |
| 14 | `entity_relations` | Entity-graph directed edges (triples with provenance) |
| 15 | `team_members` | Team membership rows |
| 16 | `scope_meta` | Shared-root visibility tiers (private/internal) |
| 17 | `entity_aliases` | Entity aliases (level-2 exact resolution of same-judgment) |
| 18 | `webhooks` | Event-delivery subscriptions (v19) |
| 19 | `conflicts` | The conflict adjudication queue (v22) |

![Data model ER skeleton](images/data-model.svg)

```sql
memories (
  id TEXT PRIMARY KEY,            -- ULID
  type TEXT NOT NULL,             -- episodic | semantic | procedural | user | feedback
  scope TEXT NOT NULL,            -- personal:<user> | team:<name> | project:<name> ...
  title TEXT, body TEXT NOT NULL,
  confidence REAL NOT NULL DEFAULT 0,
  status TEXT NOT NULL,           -- pending | active | conflict | archived
  tags TEXT NOT NULL DEFAULT '[]',    -- JSON array
  sources TEXT NOT NULL DEFAULT '[]', -- JSON array (provenance pointers; dream writes lt: pointers)
  created_at TEXT NOT NULL,       -- RFC3339 nanosecond fixed-width Z (lexicographic = chronological)
  modified_at TEXT NOT NULL,      -- refreshed by review/edit/set_status alike
  last_accessed_at TEXT,          -- written by real access only (retrieval hits, permitted reads / edits); one recency-anchor input (§6.2)
  expires_at TEXT,                -- v21 TTL column (NULL = permanent; TIMESTAMPTZ on PG)
  trigger_at TEXT,                -- v25 prospective due trigger (NULL = ordinary memory; TIMESTAMPTZ on PG)
  fired_at TEXT,                  -- v25 one-shot trigger ledger (NULL = not yet fired; the dedup key)
  occurred_at TEXT                -- v28 business event time (NULL = unset; reads and the since/until predicate fall back to created_at; TIMESTAMPTZ on PG)
  pinned INTEGER NOT NULL DEFAULT 0   -- v30 pinned tier flag (the human-pinned resident tier, §3.6; BOOLEAN NOT NULL DEFAULT FALSE on PG)
);
memory_versions (                 -- version chain (edit/review/rollback all leave snapshots)
  id INTEGER PRIMARY KEY, memory_id TEXT NOT NULL REFERENCES memories(id),
  version_no INTEGER NOT NULL, snapshot TEXT NOT NULL,  -- full JSON snapshot (14 keys incl. occurred_at and pinned; pre-column rows carry 13)
  actor TEXT NOT NULL,            -- human:<user> | dream | monitor | retention | webhook | ingest | capture | prospective | anonymous
  reason TEXT, at TEXT NOT NULL
);
transcripts (                     -- raw Agent sessions (dream encode's raw material)
  id TEXT PRIMARY KEY, machine TEXT, project TEXT, session_id TEXT,
  agent TEXT, content TEXT NOT NULL, at TEXT NOT NULL,
  owner TEXT NOT NULL DEFAULT 'default',  -- tenant column (v10): the username resolved
                                          -- from the presented token; unauthenticated /
                                          -- single-token modes are always "default"
  purged_at TEXT,                         -- v20 tombstone (NULL = live; TIMESTAMPTZ on PG)
  untrusted INTEGER NOT NULL DEFAULT 0    -- v22 external-context flag (boolean on PG)
  -- Unique index (owner, machine, session_id) (v10, replacing the v2 form):
  -- re-capturing the same session for the same owner = DELETE+INSERT whole-row
  -- replacement; the same session under different owners coexists as separate rows.
  -- Replacement carries the three-state adjudication (Unchanged/Growth/Rewrite, pure
  -- bytes); Rewrite triggers soft invalidation of old-source memories (set to conflict,
  -- never deleted - behavior details on the capture row in §8.1; a named owner only
  -- invalidates that person's ledger, the shared "default" tenant keeps full hits).
  -- The owner column is also L0's filtering dimension (§9: the requester's recent N
  -- sessions). Read face: GET /api/transcripts list/search - owner hard gate + four
  -- equality keys + q substring + time window + summary projection (content stays in
  -- the store); full text via the {id} endpoint drill-down.
);
events (                          -- audit stream (append-only; two controlled mutations only =
                                  --   the purge anonymization UPDATE: actor / whitelisted
                                  --   user.* payload.username -> human:purged:<sha8(u)>, the
                                  --   wrong-password rows' payload ip key dropped, the
                                  --   operator rows' embedded $.actor -> the same hash and
                                  --   $.reason -> the "purged" placeholder (§8.3), and
                                  --   the tiered-retention whitelist DELETE
                                  --   (§7.8 — only kinds explicitly listed in
                                  --   [events_retention] are pruned; every other kind
                                  --   is kept forever); no other UPDATE/DELETE path exists)
  id TEXT PRIMARY KEY, kind TEXT, actor TEXT, payload TEXT, at TEXT NOT NULL
);
scope_acl (                       -- v6: explicit ACL rows
  scope TEXT NOT NULL, "user" TEXT NOT NULL,
  role TEXT NOT NULL CHECK (role IN ('reader','writer','admin')),
  PRIMARY KEY (scope, "user")
);
dream_state (                     -- v3: KV watermark/memo table (sqlite TEXT kv / pg same shape)
  key TEXT PRIMARY KEY, value TEXT
  -- (value is nullable on both backends)
  -- Key families in use: enc:o:<owner> row watermark + enc:o:<owner>:t:<m>:<s>
  --   encoding-hash watermark (content-addressed dedup),
  --   enc:fail:<owner>:<rowid> per-row fail counter (capped at 3),
  --   pf:o:<owner> (incl. pf:o:team:<name>) profile watermark,
  --   lk:o:<owner> link watermark (legacy — the link pass is retired),
  --   ent:o:<owner> entity watermark,
  --   ea:<owner>:<hash16> same-judgment veto memo (content-addressed over the
  --   pending-names x canonical-set product - an unchanged set is not re-sent to
  --   the LLM), nm:/mj: merge memos (the mj:<early>:<late> value carries the
  --   generation count + member modified_at watermark), ug:<cluster hash> upgrade veto,
  --   pv:/gv: promotion/generalization vetoes, feedback_cursor (a legacy
  --   key — the retired feedback pass's cursor; no longer written),
  --   ingest:<agent>:<path> incremental-capture watermark (reused by ingest_sched),
  --   ingest:docs:<abs> docs-channel watermark,
  --   oauth:client:{id} OAuth dynamic-registration records,
  --   oauth:refresh:<sha256> refresh-token records (keyed by the sha256 of the token; 30-day TTL),
  --   webhook:att:/next:/dead: delivery retry / backoff / dead-letter state,
  --   settings:llm the Web-UI model-access overrides document (§9.3);
  --   the legacy encode_watermark is read-only migration residue.
);
gen_cache (                       -- v7: server-side generated-artifact cache (retired 2026-12-16
                                  -- with the L0 face; table kept, nothing reads or writes it)
  cache_key TEXT PRIMARY KEY,     -- server-constant-derived (the L0 key shape), no user input face
  payload TEXT NOT NULL,          -- redacted, line-clamped summary JSON
  fingerprint TEXT NOT NULL,      -- FNV-1a 64: hash of the selected N rows' (id,content) + N
  updated_at TEXT NOT NULL
);
users (                           -- v8: user accounts (token storage moved to user_tokens in v16)
  username TEXT PRIMARY KEY,      -- whitelist ^[a-z0-9][a-z0-9_-]{0,31}$ (API write face enforced)
  is_admin BOOLEAN NOT NULL,      -- global super-admin (bypasses every scope ACL; PATCH
                                  --   /api/users/{u} can flip - the last super-admin is locked)
  display_name TEXT,              -- v24 Web UI user-profile column (NULL = unfilled); the v8
                                  --   CREATE already carries both - fresh databases reach the
                                  --   final shape directly, the v16 rebuild swallowed them and
                                  --   v24 claws them back (migration ledger §3.2)
  email TEXT,                     -- v24 same face (NULL = unfilled)
  created_at TEXT NOT NULL,
  disabled_at TEXT                -- soft disable (non-null = authentication fails; the row
                                  --   stays and can be re-enabled - disabling invalidates
                                  --   all of that user's tokens at once)
);
user_tokens (                     -- v16: multiple coexisting tokens (one per machine, no kicking)
  id INTEGER PRIMARY KEY,         -- sqlite rowid / PG bigserial (the targeted key for single revocation)
  username TEXT NOT NULL REFERENCES users(username),
  token_hash TEXT NOT NULL UNIQUE,-- sha256(token) hex - an equality lookup is a safe lookup;
                                  --   plaintext never lands in the store (the v8 column moved
                                  --   in as the first row, label='migrated')
  label TEXT NOT NULL,            -- human-readable purpose ("login@macbook" / migrated /
                                  --   reset / created; clamped at 128 chars at the entry face)
  created_at TEXT NOT NULL,
  expires_at TEXT                 -- v17: expiry (RFC3339, NULL = permanent); the auth JOIN
                                  --   filters null-or-future
  -- idx_user_tokens_username(username): the auth JOIN and per-user revocation
);
memory_edges (                    -- v11: memory↔memory undirected edges (canonical storage order;
                                  --   no longer written since 2026-12-14 — kept, not dropped)
  src_id TEXT NOT NULL,           -- both endpoint ids sorted lexicographically before the
                                  --   write, the smaller becomes src (guards duplicate
                                  --   bidirectional edges)
  dst_id TEXT NOT NULL,           -- PG same shape (weight DOUBLE PRECISION, created_at TIMESTAMPTZ)
  weight REAL NOT NULL CHECK (weight > 0 AND weight <= 1),  -- strength in (0,1]
  reason TEXT NOT NULL DEFAULT '',-- why the edge exists (rule:knn / LLM verdict excerpt)
  created_at TEXT NOT NULL,
  PRIMARY KEY (src_id, dst_id)    -- + idx_edges_dst(dst_id) for both-direction queries
);
project_team (                    -- v12: project -> team ownership mapping (promote L2 target resolution)
  project TEXT PRIMARY KEY,       -- project slug
  team TEXT NOT NULL,             -- team scope (two segments, team:<name>)
  created_at TEXT NOT NULL, modified_at TEXT NOT NULL
);
handoffs (                        -- v13: handoff-note ledger (cross-user session handoff channel,
                                  --   REST face in docs/api.md)
  id TEXT PRIMARY KEY,            -- ULID
  from_user TEXT NOT NULL, from_machine TEXT, from_agent TEXT,   -- sending workstation (nullable)
  to_user TEXT,           to_machine TEXT,   to_agent TEXT,     -- injection routing keys (NULL = unrestricted);
                                  --   to_user nullable since v29 — a team-pool note carries to_team
  to_team TEXT,                   -- v29 team pool (team:<code> scope form; a claim materializes
                                  --   to_user, to_team kept as the pool-origin marker)
  note TEXT NOT NULL,             -- JSON {state, decisions, next_steps, pitfalls} (all keys
                                  --   required; each value = a string or an array of strings)
  docs TEXT NOT NULL DEFAULT '[]',             -- JSON [{name, path?, content}] finalized snapshots
  memory_snapshots TEXT NOT NULL DEFAULT '[]', -- JSON [{id, type, title, body, src_scope}] inline snapshots
  session_refs TEXT NOT NULL DEFAULT '[]',     -- JSON [{machine, session_id}] (owner is always
                                                --   from_user, not stored)
  parent_handoff_id TEXT REFERENCES handoffs(id),  -- forward re-handoff chain
  status TEXT NOT NULL,           -- pending | accepted | done | cancelled
  created_at TEXT NOT NULL, accepted_at TEXT, closed_at TEXT
  -- idx_handoffs_inbox(to_user, status) / idx_handoffs_outbox(from_user, status)
  --   / idx_handoffs_team(to_team, status) (v29, covers the pool branch)
);
entities (                        -- v14: entity-graph nodes
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,             -- normalized form (case folding)
  scope TEXT NOT NULL, type TEXT, created_at TEXT NOT NULL,
  UNIQUE (scope, name)            -- library-level invariant behind idempotent merges of
                                  --   normalized names
);
entity_relations (                -- v14: entity-graph directed edges (triples)
  src_id TEXT NOT NULL, dst_id TEXT NOT NULL,
  predicate TEXT NOT NULL,        -- short verb/prepositional phrase
  source_memory_id TEXT NOT NULL, -- provenance anchor (drill-down/audit/disambiguation lean on it)
  scope TEXT NOT NULL, created_at TEXT NOT NULL,
  PRIMARY KEY (src_id, dst_id, predicate, source_memory_id)  -- same-source same-predicate
                                                -- same-pair idempotent
  -- Direction is not folded (unlike memory_edges: relation semantics carry a directional
  -- payload); + idx_entity_relations_dst(dst_id) for both-direction adjacency discovery
);
team_members (                    -- v15: team members (the membership entity)
  team TEXT NOT NULL,             -- full two-segment root `team:<name>` (same shape as
                                  --   project_team.team)
  "user" TEXT NOT NULL,           -- a users-table username
  role TEXT NOT NULL CHECK (role IN ('reader','writer','admin')),
  created_at TEXT NOT NULL, modified_at TEXT NOT NULL,
  PRIMARY KEY (team, "user")      -- + idx_team_members_user("user") (own membership snapshot)
);
scope_meta (                      -- v15: shared-root visibility tiers (library openness)
  scope TEXT PRIMARY KEY,         -- two-segment root: team:<name> / project:<slug> (personal:* rejected)
  visibility TEXT NOT NULL CHECK (visibility IN ('private','internal')),
  name TEXT,                      -- display name (NULL = unfilled; the v27 additive
                                  --   column — fresh CREATEs carry it)
  note TEXT,                      -- human-readable note (NULL = none; already in the
                                  --   v15 CREATE on both backends — no version row,
                                  --   no self-heal probe)
  created_at TEXT NOT NULL, modified_at TEXT NOT NULL
);
entity_aliases (                  -- v18: entity aliases (level-2 exact resolution of same-judgment)
  id TEXT PRIMARY KEY,
  canonical_id TEXT NOT NULL REFERENCES entities(id),
  alias TEXT NOT NULL,            -- stored normalized (normalize_entity_name before the
                                  --   write - the same gauge as canonical names)
  source TEXT NOT NULL,           -- writer marker (provenance-on-every-mapping convention;
                                  --   dream.entity is the sole writer so far; a confidence
                                  --   column is deferred - conservative binary judgment has
                                  --   no confidence to record; additive when prompts grow one)
  scope TEXT NOT NULL, created_at TEXT NOT NULL,
  UNIQUE (scope, alias)           -- at most one row per normalized alias per scope (the same
                                  --   alias across scopes is a different row - scope
                                  --   discipline); disjointness from canonical names is
                                  --   validated by the write path (colliding with any
                                  --   existing canonical name -> Invalid - the ambiguity of
                                  --   an alias pointing at two entities cannot be undone);
                                  --   no cross-table constraint at the library level
);
webhooks (                        -- v19: event-delivery subscriptions
  id TEXT PRIMARY KEY,
  url TEXT NOT NULL,
  secret TEXT NOT NULL,           -- plaintext row: an HMAC shared secret must reach the
                                  --   receiver, masking lives at the management face
  kinds TEXT NOT NULL DEFAULT '[]',  -- JSON array (empty = all kinds, dot-boundary prefix.* wildcards)
  enabled INTEGER NOT NULL DEFAULT 1,
  last_delivered_id TEXT NOT NULL DEFAULT '',  -- delivery cursor (create anchors at the
                                  --   then-max event id - new subscriptions start from
                                  --   creation time, no history replay)
  created_at TEXT NOT NULL
);
conflicts (                       -- v22: the conflict adjudication queue
  id TEXT PRIMARY KEY,
  owner TEXT NOT NULL,
  kind TEXT NOT NULL CHECK (kind IN ('on_write_suspect','audit_unverifiable')),
                                  -- kinds: on_write_suspect = the encode-embedded cross-check
                                  --   hook's new-entry suspicion (the only current producer);
                                  --   audit_unverifiable = the audit pass's unverifiable
                                  --   fallback until its retirement (2026-12-15; the retired
                                  --   feedback pass's quarantine rows stay as stock) — no
                                  --   producer for that kind any more, stock rows stay
                                  --   readable (§8.2)
  left_id TEXT NOT NULL, right_id TEXT,  -- the suspect pair (on_write: left old, right new;
                                  --   unverifiable: left = memory id, right NULL)
  status TEXT NOT NULL DEFAULT 'open' CHECK (status IN ('open','resolved','dismissed')),
                                  -- open -> resolved/dismissed, one-shot terminal
  evidence TEXT,                  -- redacted LLM verdict summary (through the redact channel)
  resolution TEXT, resolved_by TEXT, resolved_at TEXT,  -- the adjudication audit face
  created_at TEXT NOT NULL
);
```

**Vector and index storage (outside the core tables).**

- SQLite side: a `mem_vec` vec0 virtual table (created by migration v5; dims = DEFAULT_DIMS = 1024 locked at open, the bge-m3 convention).
- PG side: `memory_vectors` (v4) + an HNSW index.
- Vector content hashes (since 2026-12-23): every vector row remembers which content it was computed for — the SQLite side table `mem_vec_hash(memory_id, content_hash)` (v31; a vec0 virtual table cannot take a column) and the nullable PG column `memory_vectors.content_hash` (its v32). The hash is the sha256 of the row's `title` (NULL as the empty string) + a blank line + `body` as stored — and, since 2026-12-29, a newly written row hashes the embedding model fingerprint (base URL without a trailing slash + `|` + model — the two things a document vector depends on; `dims` stays out of the fingerprint: the store's vector dimension is fixed at open, so one base URL + model yields one dimension, and a settings-page save flips `dims` from unset to the explicit store dimension, which must not read as a model change; `query_prefix` is query-side only and stays out) + a newline ahead of that same content; PG's stale scan mirrors both formulas in SQL with core functions (the text never leaves the database) and SQLite pages the hash table by id cursor and recomputes it row by row outside the connection lock (one snapshot per chunk — a row rewritten between chunks is re-judged by the next round). Two consumers: (1) a re-embed lands as a conditional write — one embedding call sits between the read and the write, and the vector is not written when the row's title / body no longer match byte for byte (rewritten or deleted; the later writer's own re-embed is the right answer). PG decides on its single statement's snapshot: a content write that lands after that snapshot can still be overwritten by the earlier writer's vector, but that vector carries the earlier content's hash, so the next backfill recomputes it — and PG's text comparison follows the database's default collation, which is byte equality as long as that collation is deterministic (the default); (2) besides filling missing rows the backfill recomputes **stale** vectors — rows whose stored hash is neither the fingerprinted hash of the row's current content nor its content-only hash. A row is stale under any fingerprint other than the one it was hashed with, so **switching the embedding model** (base URL or model) makes every fingerprinted vector stale and the next scheduler round recomputes the whole library with the new model (one round; other backfills answer `busy` meanwhile — the brake on that recompute is the systemic-failure short-circuit below); rows hashed before 2026-12-29 carry the content-only hash and are not stale by fingerprint — unknown provenance, recomputed only when their content changes — until one `lingtai embed --force` rewrites them with a fingerprint, after which they self-heal too. A vector row without a hash (written before the hash columns existed, or seeded directly) is of unknown provenance and the backfill leaves it alone — `lingtai embed --force` recomputes the whole library (through the same conditional write: a row counts as embedded only once its vector landed).
- Segment vectors (the transcript retrieval channel, §6.6): SQLite `transcript_vec` vec0 (v23); PG `transcript_vectors` + HNSW (its v23). Vector rows are written only for transcript rows that are present and not purged — the capture path and the backfill share one live-row write, because a stale record written by its old id would create a placeholder row that breaks the ledger's batch decode on SQLite. The missing-row backfill pages by id cursor and never overwrites an existing vector; `lingtai embed --force` does (segment vectors carry no hash, so a model change is invisible to the backfill here — `--force` is the only way).
- Backfill rounds (the `[search] backfill_secs` scheduler, `POST /api/admin/embed-backfill` and the per-step `lingtai embed --force`) carry two pieces of in-process state. **Poison rows back off per round**: a row whose embedding keeps failing (its content rejected by the endpoint) is retried after 1, 3, 7, … rounds (`2^fails − 1`, capped at 63), counted in `backoff` instead of `errors` while it waits, logged at `warn` only for its first three rejections and at `debug` after that; endpoint-side failures (downtime, timeouts, 5xx, rate limits, auth, the dims guard) never enter the account and are retried every round, so an outage of any length costs nothing after recovery; **systemic failures stop the round** (since 2026-12-29): a failure that does not depend on the row — the store's dims guard answering `VectorDimMismatch` (a model with another dimension), 401 / 403 / 404 / 429 — is counted once in `errors`, logged with one `warn` naming the cause, and the round returns at once with `aborted = true`: the remaining missing rows, the stale scan and the segments are not tried and nothing is booked in the backoff account (the next round starts over). It is the brake on the whole-library recompute a model change triggers — without it every round would call the endpoint once per row and fail each. 5xx / 408 / link errors and anything else may be content-specific and still go row by row — but the whole round shares one consecutive-failure counter (**the consecutive-failure brake**, same date): the fifth such failure in a row (content rejections do not count, one success resets it, rows skipped in backoff leave it alone) logs one `warn` with the cause and ends the round the same way (`aborted = true`, nothing booked, no pruning) — without it a new endpoint answering 5xx or hanging on every row would cost one call, or one full timeout, per row of the whole library under the single-flight lock; the account is keyed by memory / transcript id, cleared the moment the row embeds, by a manual backfill without `force` and by switching the embedder, pruned of rows the round no longer lists, forgotten on restart and bypassed by forced re-embeds (an explicit human action) — the scheduler's periodic rounds no longer pay an embedding call and a `warn` per poison row every time. **Single flight**: one in-process mutex guards both `backfill_embeddings` and `reembed_step`; a caller that cannot take it gets an all-zero report with `busy = true` immediately (REST maps it to 409 for non-`force`, to 200 + `busy` + the echoed cursor for `force`; the scheduler's round is simply not logged), so the scheduler and a CLI run never embed the same stale row twice — the lock is per process, which is also the unit the single-writer guard already enforces. Cursor paging on both backends (`memory_ids_after`, `transcripts_without_vector`, `unprocessed_transcripts`) is a plain `id > $1` with `None` bound to the empty string (ids are server-generated ULIDs, never empty): the earlier `(?) IS NULL OR id > ?` form made both planners scan the index from the start on every page, and an `EXPLAIN QUERY PLAN` guard pins the SQLite side to `SEARCH … USING INDEX`.
- PG full-text (v9, pg_search-specific): `idx_memories_bm25 ON memories USING bm25 ((id::pdb.literal), (title::pdb.jieba), (body::pdb.jieba), type, scope, status, created_at)` — `id::pdb.literal` serves as the tiebreaker and the filter columns are configured in one pass (paradedb allows only one bm25 index per table); tantivy escape-hatch mode skips the DDL but still records version 9 (a mid-flight switch to pg_search is self-healed and rebuilt by connect). The segment counterpart is the **PG-specific v24** `idx_transcripts_bm25 ON transcripts USING bm25 ((id::pdb.literal), (content::pdb.jieba), owner, untrusted, session_id)` — same pg_search-only rule; the SQLite segment road always goes through the facade tantivy `TranscriptIndexer`.

### 3.2 Migration Ledger v1..v32 (PG chain v1..v33 — the PG-specific v9/v24 land only on that side; numbering realigns at v10, and the PG chain runs one step ahead again from v25)

| Version | Content |
|---|---|
| v1 | Four core tables (memories/memory_versions/transcripts/events) |
| v2 | transcripts dedup by (machine, session_id) + unique index |
| v3 | dream_state watermark table |
| v4 | PG memory_vectors + pgvector extension/index |
| v5 | SQLite mem_vec vec0 virtual table |
| v6 | scope_acl |
| v7 | gen_cache |
| v8 | users (accounts into the database) |
| v9 | PG-specific pg_search bm25 index (DDL executed only in pg_search mode; the tantivy escape hatch records the version with an empty set) |
| v10 | transcripts gains the owner column + unique-index generational change to `(owner, machine, session_id)` + an `(owner, at DESC)` index (tenant isolation; the two backends' version numbers re-align from here — SQLite `user_version` 8→10 skips the PG-specific v9) |
| v11 | memory_edges edge table + `idx_edges_dst` (graph-ification; undirected edges in canonical storage order + weight CHECK) |
| v12 | project_team ownership table (project→team mapping; the resolution source for promote L2) |
| v13 | handoffs handoff-note table + inbox/outbox dual indexes (the cross-user session handoff channel) |
| v14 | entities + entity_relations, the two entity-graph tables (directed triples + provenance) |
| v15 | team_members member entity + scope_meta visibility tiers (member subtree inheritance + the GitLab-style ceiling) |
| v16 | user_tokens multi-token table — the users.token_hash single column moves in as the first row (label='migrated') then the column is dropped (SQLite goes through a table rebuild: an inline-UNIQUE column cannot be DROPped); the auth equality lookup becomes user_tokens JOIN users (old tokens upgrade imperceptibly) |
| v17 | user_tokens gains the `expires_at` expiry column (TEXT RFC3339, NULL = permanent — a pure additive ALTER, both backends); the auth JOIN adds `(expires_at IS NULL OR expires_at > now)` — an expired token answers 401 the same as an unknown one |
| v18 | entity_aliases entity-alias table — `UNIQUE(scope, alias)`, alias stored in normalized form, canonical_id foreign-keyed to entities, source writer marker (column semantics in the §3.1 DDL); pure additive, zero backfill — existing query paths unchanged (zero drift; the three-level same-judgment semantics live in §7's entity pass) |
| v19 | webhooks event-delivery subscription table — url/secret/kinds JSON array (empty = all, dot-boundary `prefix.*` wildcard)/enabled/last_delivered_id delivery cursor (column semantics in the §3.1 DDL); pure additive, zero backfill |
| v20 | transcripts gains the `purged_at` tombstone column (semantics in the §7.8 retention block) |
| v21 | memories gains the `expires_at` TTL column + the `idx_memories_ttl` partial index (semantics in the §7.8 TTL block) |
| v22 | transcripts gains the `untrusted` flag + the conflicts adjudication table (semantics in the §7.8 untrusted block and §8.2) |
| v23 | transcripts segment-vector virtual table `transcript_vec` (sqlite-vec vec0, cosine — the transcript retrieval channel's sqlite vector road; rebuildable cache, `IF NOT EXISTS` idempotent). **PG-side counterpart lands as its v23** — `transcript_vectors` + an HNSW index, the same shape. The segment BM25 index is a separate **PG-specific v24** (`idx_transcripts_bm25`) the SQLite chain does not record (the v9 precedent for independent backend numbering; the sqlite segment-BM25 form always goes through the facade tantivy TranscriptIndexer) |
| v24 | users gains `display_name TEXT` / `email TEXT` (NULL = unfilled — the Web UI user-profile face). The v8 CREATE TABLE already carries both columns (fresh databases reach the final shape directly), but the v16 users rebuild (token_hash moved out to user_tokens — SQLite cannot DROP an inline-UNIQUE column, forcing a table rebuild) produced a `users_v16` shape without them, swallowing the columns on fully-migrated libraries; this step claws them back at the chain tail (the v20 column_exists-guard precedent, idempotent — a present column is a no-op). **PG lands the same shape as its v25** (independent backend numbering, the v9 precedent) |
| v25 | memories gains `trigger_at` + `fired_at` (prospective memory — the due-trigger moment and its one-shot ledger column, the mirror of v21's TTL: to-point surfacing vs to-point vanishing) + the `idx_memories_due` partial index (`WHERE trigger_at IS NOT NULL AND fired_at IS NULL` — only armed-not-yet-fired rows, the `idx_memories_ttl` partial-index precedent). **PG lands the same shape as its v26** (independent backend numbering — sqlite v24/PG v25 were already taken by the user-profile face, hence 25 here and 26 on PG) |
| v26 | events gains the `(kind, at)` composite index `idx_events_kind_at` (the tiered-retention DELETE's kind-equality + at-range predicate goes through an index). **PG lands the same shape as its v27** (independent backend numbering — it is that chain's v27 because its v26 is this ledger's v25) |
| v27 | scope_meta gains the `name TEXT` display-name column — the human label of a team / project scope, maintained on the management face and the single source for scope labels across the Web UI (lists, detail pages, pickers). Pure additive, zero backfill, `column_exists`-guarded. `note TEXT` has no row of its own: both backends' v15 CREATE already carry it (no self-heal probe either). **PG lands the same shape as its v28** |
| v28 | memories gains the `occurred_at` business event-time column (PG v29) — when the remembered event happened or was learned; RFC3339, NULL = unset (reads and the `since`/`until` predicate fall back to `created_at`). Pure additive, zero backfill, `column_exists`-guarded; no index. |
| v29 | handoffs gains the team-pool shape (PG v30): `to_user` drops NOT NULL (nullable — a pool note carries `to_team` instead) + the `to_team` column (full `team:<code>` scope form) + `idx_handoffs_team(to_team, status)` covering the pool branch. SQLite goes through a v16-style table rebuild (ALTER cannot drop NOT NULL; all sixteen existing columns copied, single transaction, `column_exists(to_team)`-guarded); PG is a plain ALTER pair. The v13 baseline body lands the same shape on both sides (fresh databases build it directly, and the self-heal probe replays it). Existing rows all carry `to_user` — zero drift. |
| v30 | memories gains the `pinned` tier-flag column (PG v31) — the human-pinned resident tier (§3.6): `INTEGER NOT NULL DEFAULT 0` on SQLite / `BOOLEAN NOT NULL DEFAULT FALSE` on PG. Pure additive, zero backfill, `column_exists`-guarded (the v28 precedent — fresh databases build the column directly in the baseline body, and the self-heal probe replays the same ALTER); existing rows take the default 0 — zero drift; no index. |
| v31 | Vector content hashes (PG v32): SQLite gains the `mem_vec_hash` table (`memory_id` primary key, cascade delete, `content_hash`) and PG the nullable `memory_vectors.content_hash` column. Pure table / column addition, zero backfill — existing vector rows carry no hash and count as unknown provenance; `table_exists` / column-probe guarded; purge needs no change (the foreign key cascades). Semantics in §3.1 under vector and index storage. |
| v32 | One-time login codes (PG v33, 2026-12-31): both backends gain the `login_codes` table (`id` ULID primary key; `code_hash` UNIQUE — only the SHA-256 lands, the code itself is never stored; `username` — not `user`, a PG reserved word; `cookie_value`; `path_prefix`; `expires_at` TIMESTAMPTZ on PG; `used_at` — redemption burns the row; `created_at`) plus the partial index `idx_login_codes_open` on unburned rows. Pure table addition, zero backfill; `table_exists` / probe guarded. Consumer: the signed-URL login-code exchange (§9.1) and `POST /api/users/{u}/login-code`. |

SQLite uses `PRAGMA user_version`, PG uses the `schema_migrations` table (no macros, hand-written migrations).

**Migration-chain truncation (pre-release ruling)** — the project has never shipped a release, so there are no external legacy libraries to keep compatible. The PG side's then-27-step historical chain (v2-v28) is abolished: a fresh database goes through a **single-step full baseline** (all tables in final shape → column normalization via idempotent `ADD COLUMN IF NOT EXISTS` → all indexes, recorded as one `SCHEMA_VERSION` ledger row). The SQLite side is folded to the **same two-phase shape**: after two refusal guards only two states remain reachable — `user_version = 0` (fresh) runs the shared DDL full shape plus the idempotent initialization sequence in one pass (the historical per-step `version < N` gates are dead doors on that path and were deleted in the fold; each step's semantics live on in its `MIGRATE_vN` doc comment), and `user_version = SQLITE_SCHEMA_VERSION` (current) takes structural self-heal. Self-heal segments no longer touch the version ledger (structure repair is an ops surface, decoupled from migration history). A database at any intermediate version is refused by the minimum-version gate below rather than upgraded.

**Self-healing doctrine** — at connect/open, if the version ledger is ≥N but a table/column/index is missing → info log + idempotent rebuild (data is not recovered). The transaction shape is backend-dependent: on PG every multi-statement replay (a table together with its indexes) is one transaction; on SQLite only v11/v13/v14 are wrapped in an explicit BEGIN/COMMIT at the probe (v5/v10/v16 hold a transaction inside their step function, and the single-statement rebuilds need none):

- v4/v5 vector tables (`memory_vectors` + HNSW on PG, `mem_vec` on SQLite): a probe-missing table is rebuilt **empty** — vectors are a rebuildable cache, `lingtai embed` refills them. On SQLite the `mem_vec_hash` rows go with it (the whole library is back to unknown provenance, the same state as PG's rebuilt empty table).
- v6 scope_acl / v12 project_team: a probe-missing table is rebuilt empty by one idempotent statement — ACL rows and project→team mappings are not recovered (re-grant / re-map). The v7 gen_cache self-heal block was removed with the L0 face (2026-12-16): the table is retired, nothing reads or writes it.
- v8 users: only an **empty table** is rebuilt — account rows are not recovered; the super-admin recreates accounts via `POST /api/users` / UI `/app/users`.
- v11 memory_edges (+ `idx_edges_dst`): table and index replay together; a **dropped** edge table is recreated empty — stock rows are not recovered, and nothing writes new ones (the link pass is retired).
- v13 handoffs (+ its dual indexes): table and indexes replay together; handoff notes are not recovered — lost active notes void the release, and recipients request a new note.
- v14 entities / entity_relations: existing entities and relations are not recovered — they re-accumulate only from newly extracted memories (the entity watermark is already past, the v18 alias case below).
- v15 team_members/scope_meta: membership/tier rows are not recovered — re-grant / fall back to the default internal (a lost tier row falling back to internal is a drift toward openness, an acceptable self-heal semantic).
- v16 user_tokens: a probe-missing table — or a residual users.token_hash column — replays the v16 step to converge the shape; tokens themselves are not recovered (affected users log in again / get a token re-issued, same family as the v8 empty-table rebuild).
- v17→v18: (a library at v17 no longer exists to upgrade — since the truncation an intermediate library is refused; what remains is the structural probe) a probe-missing v18 entity_aliases table self-heals by replaying the CREATE (single idempotent statement, both backends — the alias mappings themselves are not recovered: the entity watermark is already past, so rows re-accumulate only from newly extracted memories).
- v9 pg_search mode: a missing `idx_memories_bm25` is verified and rebuilt (hard dependency of the BM25 channel; the tantivy escape hatch is not probed). Its segment sibling, the PG-specific v24 `idx_transcripts_bm25`, takes the same index-presence probe and rebuild.
- v10: the column probe replays in a single transaction whenever the owner column is missing or either index is missing (ALTER only when the column is missing, indexes always run — guarding against a "half-healed" state).
- v27 scope_meta.name (PG v28): a probe-missing column replays the additive ALTER (rows untouched).
- v28 memories.occurred_at (PG v29): same — a probe-missing column replays the additive ALTER (rows untouched; the backfilled NULL means the event time falls back to the creation time).
- v29 handoffs to_team (PG v30): a probe-missing column replays the migration — the additive ALTER on PG, the v16-style rebuild on SQLite (rows untouched in both; the backfilled `to_team` NULL means a directed note).
- v31 `mem_vec_hash` (PG v32 `memory_vectors.content_hash`): a probe-missing table / column replays v31 — what comes back is an empty table / an all-NULL column, so existing vector rows count as unknown provenance from then on (the backfill leaves them alone; `lingtai embed --force` re-records the whole library).
- v32 `login_codes` (PG v33): a probe-missing table replays v32 — what comes back is an empty table (codes are short-lived by construction; nothing to preserve).
- v30 memories.pinned (PG v31): a probe-missing column replays the additive ALTER (rows untouched; the re-added `pinned` takes the default 0 — the tier flag reads as unpinned).
- v17 `user_tokens.expires_at` / v20 `transcripts.purged_at` / v21 `memories.expires_at` (+ `idx_memories_ttl`) / v22 `transcripts.untrusted` + the conflicts table / v23 segment vectors (`transcript_vec` on SQLite, `transcript_vectors` + HNSW on PG) / v24 users profile columns `display_name` / `email` (PG v25) / v25 `memories.trigger_at` + `fired_at` (+ `idx_memories_due`; PG v26): a probe-missing column replays the additive ALTER, a probe-missing table the CREATE — rows untouched (a re-added trigger column is NULL, i.e. the row falls back to an ordinary memory; rebuilt vectors are refilled by the index linkage).
- Probe granularity is table presence or column presence: an index dropped alone from a present table is not rebuilt (`idx_edges_dst`, `idx_handoffs_*`, `idx_memories_ttl`, `idx_memories_due` alike) — only v10 probes its indexes, plus the pg_search pair under v9.
- **Not probed** (a dropped object in these spots is not self-healed): the SQLite v26 / PG v27 `idx_events_kind_at` index; the PG users profile columns (its v25); `scope_meta.note` on both backends.
- v_scope_visible: a probe-missing visibility view on either engine is (re)created idempotently at connect — no version-ledger bump (the view is structure, not migration history; the four-channel semantics and the equivalence lock live in §4.7).

Version guards are two-directional: `user_version > SCHEMA_VERSION` (a newer library) refuses to open, and `0 < user_version < SCHEMA_VERSION` (a historical intermediate library) is likewise refused after the truncation — neither direction ever silently rewrites the ledger.

### 3.3 Memory Lifecycle and State Machine

![Memory lifecycle and state machine](images/memory-lifecycle.svg)

The machine in one sentence: new writes land **pending** and reach active only through human approval (the gated upsert-by-source branch aside — §5); dream outputs enter active directly (a candidate that encode's write-time check holds pending aside); from active, the Rewrite soft-invalidation linkage pushes old-source entries to **conflict** for human adjudication (the on-write cross-check's new_suspect lands its row in **conflict** at write time), merge/upgrade reconciliations archive the superseded original (a pinned original is never auto-archived — §3.6), and human archive is the terminal move — every transition leaves a version-chain snapshot, so any past state is rollback-reachable.

- **Effectiveness semantics for machine writes**: REST save / MCP `memory_add` land pending first (active only via human approval or the auto-review policy, §7.3); dream pipeline outputs are auto-approved straight to active (the write-time check's pending holds aside — §7.4); the upsert-by-source new-source branch remains the only other write surface landing active directly (panorama in §5, the require_approval gate in §5.2).
- Every edit (PATCH), status flip (status), and rollback (rollback) appends a memory_versions snapshot; actor records the identity (`human:<user>` for people, `dream` / `monitor` / `retention` / `webhook` / `ingest` / `capture` / `prospective` for the system writers, `anonymous` for a rejected credential). The snapshot is a 14-key JSON object (the 13 previous keys plus `pinned` — the resident-tier flag, set only by the human; pre-pinned snapshots carry 13 and a rollback keeps the row's current `pinned`; pre-occurred_at ones carry 12 and read back with the `created_at` fallback).
- **As-of reads**: the additive REST parameter `GET /api/memories/{id}?at=<RFC3339, timezone mandatory>` rebuilds **the row's form at time T** from the chain —
  - the first snapshot with `at > T` fetched directly (no replay; the snapshot-N "state before the N-th change" invariant survives rollback, so as-of crosses rollbacks correctly);
  - the response carries the additive keys `as_of` (normalized T echoed) / `as_of_version` (the hit snapshot's version_no, JSON null for the current row);
  - a quiet read that does not touch last_accessed_at; without `at`, byte-for-byte the current GET;
  - full parameter/error semantics and the known boundaries (the last_accessed_at exclusion / clock-rollback ordering) in [docs/api.md](api.md) §1.
- **Graphiti semantic alignment (honest)**: against Zep/Graphiti's bi-temporal model —
  - LingTai's as-of answers **"what did this memory look like at T"** on a single **system-time** axis ordered by change (the snapshot-chain row form);
  - a conflict/archived memory's on-chain snapshot `at` plays the role of Graphiti's `invalid_at` (soft invalidation keeps the row — conflict/archived is a status flip, the pre-flip form stays chained);
  - **historical look-up on the retrieval face (2026-12-31 round-3 G2)**: the `as_of` parameter (REST `/api/search` + MCP `memory_search`, mutually exclusive with `since`/`until`) answers "what was visible at T" — the visible set widens to active|conflict|archived (pending stays hidden) and only rows whose event time is at or before T are returned (folded into the `TimeRange` chain); the default face without `as_of` stays byte-for-byte active-only. Wire precedent: the single-row `?at=` above; industry anchor: Graphiti's `SearchFilters` interval filters;
  - LingTai still does **not** claim automatic business-time validity "which facts were true at T": validity intervals per row and the `invalid_at` edge remain a deferred independent line — `as_of` is an explicit look-up channel, not an automatic validity filter;
  - edge-level dual-time columns are likewise deferred (entity_relations carry only created_at — LingTai models change history as row-level snapshot chains, not edge attributes; a shape difference recorded as-is).

### 3.4 Time Range Comparison Semantics (`TimeRange`)

The `since`/`until` query parameters (memory list and search) normalize into a **closed interval on the business event time `occurred_at`** (rows stored without one fall back to `created_at` — the predicate is `COALESCE(occurred_at, created_at)`; not `modified_at` — the latter is disturbed by review/touch). Each bound must be RFC3339 **with a timezone**; parsing normalizes it into the fixed-width UTC form `YYYY-MM-DDTHH:MM:SS.nnnnnnnnnZ` (chrono `SecondsFormat::Nanos` — the very shape both backends write `created_at` in), so inputs expressing the same instant at different offsets collapse to one string and **lexicographic order equals chronological order**: SQLite pushes the bound strings down as TEXT comparisons directly; PG binds `DateTime<Utc>` natively against TIMESTAMPTZ (`since_dt`/`until_dt`). The one asymmetry is sub-µs handling: PG TIMESTAMPTZ has only microsecond resolution (sqlx encodes by truncating down), so the **lower** bound's sub-µs fraction is **ceiled up to the next µs** — flooring would relax the lower bound (rows inside the sub-µs slip window below the bound would be wrongly included by the PG SQL path while SQLite's lexicographic path excludes them, diverging the two backends), while ceiling keeps µs-aligned rows (PG `created_at` is always µs-aligned) judged identically case-by-case with ns-exact comparison, and ceil is idempotent on µs-aligned inputs. The upper bound keeps full ns precision — flooring an upper bound only tightens it, the same direction as lexicographic comparison, so both backends already agree there. The dialect IR's other time face is the audit browse (`build_events_where`, §2.1 L0): its `at` range is **half-open `[since, until)`**, not the memories' closed interval.

### 3.5 Business Event Time (`occurred_at`): Derivation Rules and Known Boundaries

`memories.occurred_at` is when the remembered event happened (or was learned); `created_at` stays when the row entered the ledger. The column is nullable and purely additive (no backfill): a row stored without one reads back its `created_at`, and the `since`/`until` predicate of §3.4 judges it on `COALESCE(occurred_at, created_at)`.

**Write face — two states, one normalization point.** `NewMemory.occurred_at` is `Some` = set (normalized in `MemoryService::add` — the same block as `expires_at` / `trigger_at`, covering REST save, MCP `memory_add`, the create branch of upsert-by-source and dream) or `None` = absent (insert takes the creation time; update keeps the stored value — `COALESCE(?new, occurred_at)` in both backends). The edit faces (PATCH and the update branch of upsert-by-source) normalize in the handler, per the existing rule that the update path does not re-normalize in the store. A malformed value is a 400 — **an empty string counts as malformed, not as absent** (unlike `trigger_at` / `fired_at`, where an empty string means "not given"); `null` means absent. Rollback restores the key together with the other snapshotted ones (a 12-key snapshot written before the column landed keeps the row's current value).

**How each write surface derives it**

| Surface | `occurred_at` of the new row |
|---|---|
| REST `POST /api/memories`, MCP `memory_add` | the optional request key (RFC3339 with timezone); rows split out by `memory_add` extraction each inherit the request value; absent = creation time |
| PATCH | given = set; absent / `null` = kept |
| upsert-by-source (house mirror import) | update branch: absent = kept; create branch: absent = creation time |
| dream encode | the session row's `at` |
| dream upgrade | the earliest member of the cluster |
| dream promote (copy / generalize), `memory_edit` / `memory_deprecate` proposal rows | inherited from the source memory (they describe the same event) |
| dream profile | not set |
| export / mirror import | frontmatter `occurred_at:` written only when the event time differs from `created_at` |

**Known boundaries**

- Rows that entered via data-only copy, an old backup restore, or an import whose source carries no event time (pre-column exports, third-party formats) have no event time: they fall back to the creation time, so their date is the ingest date.
- Rows captured by whole-session hooks carry `at` = the session-end time (server wall clock), so the event time of a long session runs late.
- The value records **when the user said it**. An explicit date in the body that differs from the time of telling is not covered (recorded as a follow-up: event-time extraction from the body).
- The `COALESCE` predicate does not use a single-column index; on the pg_search path the time condition most likely stops pushing down into the segment scan and filters after fetching (inferred, not measured) — function is unaffected.
- A relative time window ("last month") is rewritten against the server's current time, so on backfilled corpora (sessions months old) it filters to empty — a direct consequence of the re-axis; the further the corpus's event times are from today, the larger the effect.
- Proposal rows (`memory_edit` / `memory_deprecate`) take the target's value; when the target itself is a fallback row they take the fallback.
- The rerank date segment, `cross_check` and StaleBench still take the event date by backtracking `lt:t:` pointers; they are no longer the same date source as `--qa-context-date` (which reads the column).
- Client/server version skew: an older serve silently drops an unknown `occurred_at` key sent by a newer client, and a newer client reading an older serve sees `""` — upgrade serve first ([deployment.md](deployment.md) §4.3).

### 3.6 The Pinned Tier (`pinned`): Rules and Known Boundaries

`memories.pinned` is the human-pinned resident tier — a per-row flag that injects the row's full text at every session start (the session-start hook's pinned block, [integrations.md](integrations.md) §3.1). The column is a pure additive boolean (v30 on SQLite, v31 on PG; existing rows default to false — §3.1/§3.2). **Pinning recognizes human action only**: the agent face can see the flag (every memory DTO carries `pinned`) but cannot set it — MCP `memory_add` / `memory_edit` / `memory_deprecate` take no `pinned` parameter — and pinning goes through REST `PATCH /api/memories/{id}`, the CLI verbs (`lingtai memory pin` / `unpin` / `pinned`), or the Web UI. (An agent holding `LINGTAI_TOKEN` can call the REST face like any integration — the same boundary every REST write face has.)

**Write face — two states.** `pinned` follows the same two-state form as `occurred_at`: given `true` / `false` = set, absent = kept on update (insert takes false) — `COALESCE(?new, pinned)` in both backends, the same single SET slot.

**How each write surface treats the tier flag**

| Surface | `pinned` of the row |
|---|---|
| REST `POST /api/memories` (save), MCP `memory_add` | not writable — a new row is never pinned |
| PATCH | the optional request key: given = set, absent / `null` = kept (a PATCH carrying only `pinned` is still an edit — chain snapshot, reason `edit via PATCH`) |
| upsert-by-source (house mirror import) | create branch: given = set, absent = false; update branch: given = set, absent = kept |
| MCP `memory_edit` / `memory_deprecate` | no parameter (wire frozen); the returned DTO carries the flag |
| dream new outputs (encode / upgrade / promote / generalization) | not set — dream never pins |
| dream profile upsert | kept (the whole-row overwrite writes the keep default): the pinned profile row's body still evolves with the profile round |
| status flips (`set_status`, proposal apply, human archive) | kept — the flag rides the row; an archived / conflict / expired pinned row is not injected (the fetch carries `status=active`); restored to active — or an expired row renewed — it returns |
| export / mirror import | frontmatter `pinned: true` written only when pinned — read back by this format only |

**Governance and dream exemptions.** The flag is a human's standing decision, so the automated lanes stand down on it:

- Proposals on a pinned target never auto-apply: the auto-review domain gate (`in_auto_domain`) excludes pinned targets, so `memory_edit` / `memory_deprecate` and the two REST proposal routes stay pending even in a personal library with the policy on — the same class as team/project libraries and procedural rows (the two tools' descriptions carry "Pinned memories, team/project libraries and procedural memories always need a human reviewer."). A human-approved apply keeps the flag (the SET list carries no `pinned`). The apply itself is guarded by a precondition: all three Web UI approve entries (the detail page, the review page's per-row entry and its batch entry) carry the target's pinned state as rendered in the confirm dialog (`expected_target_pinned`; on the batch face the key applies only to items that approve a pending proposal) and the auto-review always carries "unpinned" — the store compares it inside the apply transaction (after the read, pushed down into the target UPDATE's `WHERE`, with a zero-row re-read telling stale from archived), answering 409 on the REST face and leaving the proposal pending on the auto-review face. The three layers are defence in depth: under READ COMMITTED the row lock taken before the UPDATE (the version snapshot's `SELECT … FOR UPDATE`) waits out a concurrent writer and comes back with the committed row version, on which the `WHERE` condition is evaluated — that condition is what closes the read→update window (the after-read comparison works on the pre-lock snapshot; the other two layers are unreachable in a single process).
- dream never auto-archives a pinned row, at all three of its archive points: equivalence-merge skips the pair (neither row archived, counted nowhere, quiet every round — a debug log the only trace); cross_check's supersede downgrades to new_suspect when the old entry is pinned (the third gate after the source-asymmetry gate — the new entry goes to human review, the old row untouched); upgrade's same-round reconciliation skips a pinned original (debug log, handled like a non-episodic target).
- Not exempted: the Rewrite soft-invalidation linkage still pushes a pinned old-source row to **conflict** (a proven source change invalidates resident content too — restored to active, the flag returns).

**Session-start injection and budget.** The hook injects only the user's own `personal:<user>` pinned active rows (team/project scope pins are list-visible but not injected), in full text, before the profile block; the profile fetch then carries `--exclude-pinned`, so a pinned user-type row appears once and takes no profile slot (with an empty pinned block the flag is off — a mixed-version window never hides a pinned row from the context). Zero-noise contract: no pinned rows, no pinned block — the hook's output stays byte-identical to the no-tier form. The budget: at most 50 rows per fetch, 6000 characters total, a single entry's body truncated at 800 characters with a memory_get pointer; rows that stay unloaded get one closing line. Retrieval ranking ignores `pinned` — the tier is residency, not relevance. Every pin / unpin rides the version chain (rollback restores the flag).

**Known boundaries**

- Team/project scope pins are not injected (the session's own scope only, the profile's rule).
- No hard cap on the pin count — the budget is the only bound; beyond it each session gets the one-line pointer.
- A single entry over 800 characters is truncated (the full text stays one memory_get away).
- A pinned profile row's injected body changes with the profile round (pinning a profile row makes its full text resident, not frozen).
- No channel for an agent to request a pin — an agent can propose content (`memory_add`); the human decides the pin.
- The Web UI has the pinned face: the list page carries a row pin toggle and a pinned-only filter, the detail page a toggle with the header pinned tag, and the review face's pending/conflict segments mark "pinned row" / "target pinned". The detail page marks live (pending) proposal rows with "proposal" / "target pinned" tags and its approve confirm names the target and its pin state (danger when pinned; the target's pin state arrives with the proposal row itself — the single-row GET's default path backfills `proposal_target_pinned` through a quiet read of the target, so the detail page never fetches the target row and never touches its recency, and re-reads the proposal row quietly right before the confirm (`GET /api/memories/{id}?quiet=true` — the proposal row's own `last_accessed_at` is not refreshed; since 2026-12-30, a loud read before that); the approval request then carries the pinned state the confirm dialog was rendered with as a precondition (snapshotted in the same synchronous step that builds the dialog text), and a 409 (the target was pinned between the re-read and the confirm) shows a notice and re-reads the row for the user to decide again); the adjudication queue's side cards mark a pinned side with "pinned row" (the pinned-toggle follow-up batch, `docs/archive/specs/2026-12-17-webui-pinned-followups.md`; the quiet backfill, `docs/archive/specs/2026-12-18-pinned-quiet-backfill.md`). Pinning also goes through the CLI / REST face. Action buttons follow the requester's role (since 2026-12-30): **the role bit is computed server-side per requester and shipped with the row** (the memory DTO's `viewer_role` — the same `role_for` on the same guard snapshot as the authorization decision, computed per row on the list face with no extra query) and the front end never copies the role decision — the review face's per-row decisions and checkboxes and the detail page's approve / disable / restore / roll back need admin, edit / pin need writer, and where a button is withheld a one-line permission note says so (an older server omits the key = buttons shown, as before). The memory list page also marks archived proposal rows "Applied" / "Not applied" from the DTO's `proposal_applied` (the server reads the version chain once per archived row carrying a pointer; the detail page reads the chain itself).
- Mirror re-import onto an unchanged body skips the whole entry (the existing no-op early exit): the file's `pinned` does not reach the existing row on that pass; importing into a fresh library restores it.
- The chain reason for a pin / unpin rides the existing `edit via PATCH` (no new constant).
- Mixed versions only lose the block (an old hook has no pinned block; an old CLI answers the unknown subcommand; an old serve ignores `pinned=` and the client-side refilter empties the answer) — the profile block is unchanged; re-run `lingtai install claude-code` after upgrading to restore it.

## 4. Identity and Access (How You Get In: the Gate)

Access control has two halves: **who you are** (authentication — five progressive forms, §4.1–§4.5) and **what you can see** (the scope namespaces, the row-level filter predicate, and the ACL/tier management surface — §4.6–§4.8). Four login forms stack progressively; an OAuth authorization layer rides on top and issues a fifth credential channel. Each step up is opt-in — the previous world keeps its behavior byte-for-byte. The figure carries the gate chain from an incoming request through the credential channels down to the tool-layer authorization on `/mcp`:

![Identity and authentication gate chain](images/identity-gate.svg)

### 4.1 The Five Authentication Forms and Credential Channels

Implementation home: the four credential-bearing forms' supply lives in
`lingtai-identity` — `AuthIdentities` (the two-source token identity table: the
static bootstrap entry + the users-table DB source) for the bootstrap/users forms,
the LDAP `login_core` pipeline, and the OAuth AS with its JWT verification
primitives; the no-auth form is the middleware simply not being mounted (the chain
not assembled). The five forms' stacking relation (each later form depending on
the earlier ones) is one figure in the lingtai-identity crate doc, quoted here:

```text
no auth         = the chain not mounted
bootstrap token = a static single super-admin
users table     = sha256-hash lookup against the table
LDAP            = the login pipeline JIT-creating rows in users
MCP OAuth       = the JWT fifth channel (the AS's login-state check rides on the first three)
```

| Mode | Identity source | Identity |
|---|---|---|
| No auth (default) | no auth key configured | Fully open (intranet trust period; the x-lingtai-actor header is a display name only) |
| Bootstrap single token | `[server] auth_token = "..."` | Always maps to the super-admin **"default"** (constant-time comparison, never stored) |
| Multi-user (accounts in the users table) | users table (the super-admin creates accounts via `POST /api/users` / UI `/app/users`; legacy `[auth]` — note below) | token → `sha256` equality lookup on **user_tokens** (JOIN users with `disabled_at IS NULL`; also `expires_at` null-or-future) → username; `is_admin` = super-admin bypass; disabled rows invalidate immediately (all of that user's tokens at once) |
| LDAP login | enterprise LDAP/AD (`[auth.ldap]`, dual bind forms: direct-bind `dn_template` or service-account search `user_base`+`user_filter`) | username+password → LDAP bind verification → **JIT account creation** (never super-admin) or an existing same-name account → a token is issued into user_tokens; identity authority rests with the LDAP password — no source distinction |
| OAuth (authorization layer, not a login mode) | `[auth.oauth]` on top of the above | browser authorize+consent → JWT HS256 as a **fifth credential channel** (§4.5) |

Legacy `[auth]` note: the section was removed — legacy keys such as `tokens`/`admins` are rejected at the TOML parse layer, and an `[auth]` section with neither legal sub-key (`ldap` / `oauth`) present — i.e. an empty section — still fails startup with migration guidance attached.

Channel and credential semantics:

- **Three channels**: `Authorization: Bearer <t>` / `X-Lingtai-Token: <t>` headers; the browser login gesture is the one-time login code (`#20` signed-URL ruling): an admin mints a code per user (`POST /api/users/<username>/login-code`, short-lived + single-use + cookie Path scoped), and hitting `?code=<c>` once on any browser page exchanges it for an **HttpOnly SameSite=Lax** cookie (the code itself is that cookie's token value). The old `?token=<t>` exchange (a perpetual token in the URL — server logs, browser history, Referer) is retired: a `token` query parameter is no longer claimed and such URLs fall through to the normal 401 face.
- Bootstrap comparison is a constant-time XOR fold; the users-table path is a sha256 equality lookup on user_tokens (empty credentials early-return, skipping the probe); the same token hitting both sources logs a **warn at startup, not a crash** (bootstrap wins; 2^256 is theoretically unreachable); an empty-string auth_token fails startup (config errors must not be silent).
- The username whitelist is `^[a-z0-9][a-z0-9_-]{0,31}$` (no colons — the scope delimiter); the reserved name `default` cannot be created; the bootstrap token whitelist is `[A-Za-z0-9-._~+/=]` (user tokens are server-generated and always hex, naturally compliant).
- **401 (unauthenticated) / 403 (authenticated, unauthorized)** are strictly distinguished.
- **Authenticated without a profile**: the bootstrap identity never gets a `users` row (reserved name), so the self-service face treats it as a valid credential — `GET /api/me/profile` → 200 with `has_profile: false`, `PATCH` → 404 (nothing written, nothing audited); `/app/profile` shows an explanation instead of the edit form. A valid token is therefore never recorded under the invalid-token shape of `user.login_failed` — that shape stays reserved for actually invalid tokens (the wrong-password shape is §4.2).
- **No identity at all (auth off — the default form)**: `/api/me/*` keeps answering 401 (identity-bound face, no "me" without identity). The workbench detects the form on every page (`/api/me/profile` 401 while `/api/stats` is readable anonymously), drops the Profile entry from the sider, and a direct `/app/profile` visit shows an explanation instead of bouncing to `/login` — that route does not exist in this form, so the generic 401 bounce used to land on a blank 404; since 2026-12-27 (api-401-routing) the generic handling probes the identity face first and a 401 in this form lands as an ordinary failed read instead of bouncing. A probe that breaks its contract and rejects is caught inside the wrapper (since 2026-12-28, api-401-closeout): it logs to the console, lands as an inconclusive probe, and the 401 still goes to the login page — the probe's error is not thrown to the caller. A resolved value of the wrong shape (not an object with a `face` string) is treated the same way (since 2026-12-28, shell-identity-small-items): it logs `face probe malformed`, lands as an inconclusive probe, and the 401 still goes to the login page; the re-probe on returning queues behind the document-build probe and takes its conclusion in the callback — while that probe is still in flight, the initial value is no longer what the comparison reads.
- **Peer names**: `GET /api/me/peers` → `{peers: [{username, display_name}]}` — the caller plus the members of the teams the caller belongs to (sorted by username; `display_name` is null when unfilled and the UI falls back to the username). Membership is already visible to members (the team page is the member list), so this is not a global user directory — other teams' members and unknown users stay out; identity-bound (401 when auth is off).
- Credential effective timing: bootstrap requires a config change + restart; user tokens take effect **immediately** on create/issue/revoke/disable/enable (no restart); `reset-token` = revoke **all** of that user's tokens + issue one new (the "reset = nuke" mental model holds under multi-token).
- **Multi-token semantics**: one row per token in user_tokens, each labeled (login label / `migrated` / `reset` / `created`, clamped at 128 chars) — one person, multiple machines, each machine logs in and holds its own token, none kicks another; single-token revocation is targeted by row id, idempotent 204; a deleted user's rows are cascade-cleaned before the users row (hand-written three-statement order, both backends).
- **TTL per login**: token TTL is **optional per login** — the `POST /api/auth/login` body key `expires_in_secs` / CLI `lingtai login --ttl-secs` (server-side clamp 60s..365d, default = permanent, zero drift; JIT account creation honors it too) — landing in `user_tokens.expires_at` and enforced at authentication; reset-token keeps issuing a permanent token.
- **Transport-face hardening**: `[server] cookie_secure = true` appends `Secure` to the login cookie (HTTPS reverse-proxy deployments; key in [docs/configuration.md](configuration.md) §1); startup warns once when no auth is configured on a non-loopback bind (the default `0.0.0.0:8420` qualifies — the intranet-trust positioning made visible, never fires for the authenticated forms); the nginx access-log recipe keeping `?token=` out of logs is in [docs/deployment.md](deployment.md) §5.

### 4.2 The Login Pipeline (implemented once, three faces)

REST `POST /api/auth/login` / Web UI `/login` form / CLI `lingtai login` over REST share one pipeline (the flow is carried by the figure above; the text keeps the semantics and boundaries):

- The auth middleware admits these login endpoints **unauthenticated** while `[auth.ldap]` is configured (one holds no token before logging in); unconfigured, `POST /api/auth/login` answers 404 outright and `POST /login` follows the UI-face fork described below; with auth off entirely, `/login` is not mounted.
- Error ladder: unconfigured `[auth.ldap]` → 404 (capability not exposed — zero drift); missing body fields 422; username whitelist/reserved-name 400 (checked before the LDAP call); failed-login throttle 429 (the account or the client address has reached its window threshold — nothing is checked against LDAP, see below); wrong credentials 401; upstream unreachable/timeout 503 (honest upstream errors); disabled account 403 (no auto-reenable).
- Pass → JIT creation (audited `user.created`) or continue; token 32-byte hex, sha256 into user_tokens, audited `user.ldap_login` + `user.token_issued`.
- GET `/login` always answers 303 to the static login page `/app/login`: with `[auth.ldap]` configured it is the username+password form (a zero-JS form posting back to `/login` — no CSRF token; **login CSRF** is closed by rejecting cross-site submissions: a request carrying `Sec-Fetch-Site: cross-site` (the header every current browser puts on requests initiated by another site) is refused before the form is parsed or credentials verified — 303 back to the login page with an error banner, no cookie; clients that send no such header are unaffected; success sets the auth cookie + 302 `/`); unconfigured it is the token notice mode (`?notice=token`). POST is answered per caller — no credentials → the existing 401, valid credentials → 404 at the handler; the existing `?token=` exchange flow is unchanged.
- CLI `lingtai login [--label]` reads the password hidden (or `LINGTAI_PASSWORD`), writes the token to `[client] auth_token`, prints only the last 4 digits.
- Password handling (LDAP): never into logs, never into argv, never into audit payloads or error bodies (503 carries a generic message); each login opens one fresh LDAP connection, used and dropped (no pool), timeout default 5s. **Failed-login audit posture**: a 401 answer to a request that *did* carry a token lands a `user.login_failed` event — throttled to one per token fingerprint per 5-min window (payload `{reason:"invalid_token", count, token_fingerprint}` — a sha256 prefix, never the token; repeats ride `count`); a wrong-password login lands one `user.login_failed` per checked failure on every face (payload `{reason:"invalid_credentials", username, ip, face, blocked_by}`, actor `anonymous`, never the password); attempts refused by the failed-login throttle are not audited (they performed no credential check — hammering cannot flood the audit).
- **Failed-login throttle** (`[auth.ldap]` `login_*` keys, on by default): wrong-password failures are counted over a sliding window in two independent dimensions — per client address across accounts (an IPv6 /64 counts as one address), per account across addresses. When either reaches its threshold the login answers 429 (REST) or the form's error banner (303) and **nothing is checked against LDAP** until the oldest failure leaves the window (no permanent lockout — the block decays by itself: each failure leaving the window frees one slot, so at most the threshold's worth of attempts is admitted in any window). Judging and reserving the slot is a single step, so a concurrent burst never sends more LDAP checks than the threshold. Only the LDAP wrong-credential answer counts: an unreachable upstream, a malformed username and a disabled account do not; a verified credential clears that account's failures — including when the answer is then 403 for a disabled account or 503 for a storage failure — but never the address's; refused attempts are neither counted nor audited — they leave a trace in the log only (§10). The client address follows the anonymous limiter's rule (`[server] trusted_proxies`); with no peer address only the account dimension runs. State is per process (a restart clears it) — boundaries in §10.

### 4.3 The User Management Surface

- The eleven-route `/api/users` family — nine management endpoints (list/create/reset-token/disable/enable/delete/PATCH is_admin/tokens list/token revoke) + the per-user export/purge pair (§8.3) — + the UI `/app/users` page, super-admin only.
- Tokens from create/reset/login are returned or cookie-set once (plaintext never stored/logged/evented).
- Disabling/deleting the last super-admin row is rejected by a single conditional statement (409; enable is the exception and is always allowed; PATCH demoting the last super-admin including oneself → 409, same single-statement lock).
- Fourteen `user.*` audit event kinds — created/token_reset/disabled/enabled/deleted/role_changed/token_revoked carry the target username (+ role_changed adds is_admin, token_revoked adds the row id); the login pair ldap_login/token_issued carries username + machine label (never a password), and token_issued additionally carries `expires_in_secs` (the clamped effective value) when a login TTL was requested (absent for permanent tokens). The login-code pair (2026-12-31, §9.1): `user.login_code_issued` (super-admin issuance; username + cookie path + expiry) and `user.login_code_used` (redemption; never the code itself). Three more kinds: `user.profile_updated` (the self-service `/api/me` PATCH and the super-admin face share the kind — the `actor` field distinguishes who acted; payload mirrors the request), `user.login_failed` (two payload shapes — the throttled invalid-token audit and one row per checked wrong-password login, posture above), and `user.purged` (the per-user erasure tombstone, §8.3).

### 4.4 /mcp Direct Connection and Tool-Layer Authorization

The historical super-admin-only direct-connection gate is retired — tool-layer identity propagation (auth_mw injects MemIdentity, extracted to the tools through rmcp extensions) plus **role-based tool-layer authorization** (the REST face's `ScopeGuard`: ACL rows → team membership → personal ownership → tier) holds the line:

- For a non-super-admin, each tool is judged by the role its REST counterpart needs: a scope entry (the star-stripped base) and a by-id tool's target row, each against the tool's required role — a denial is a tool error `invalid_params` starting with `身份无权` and naming the missing role, never silently rewritten. Without a scope `memory_search` covers every row the session can see and `memory_add` lands in the caller's own `personal:<sub>` (per-tool roles in [docs/api.md](api.md) §3). The row is taken quietly before it is judged: since 2026-12-19 the by-id tools read the target through the backend contract's quiet read (`MemoryBackend::get_quiet`), judge the role, and only then read it aloud — a denied request touches no row's `last_accessed_at` (the three REST write faces follow the same order through `row_for_write`; what feeds recency is listed in §10).
- A normal user's credentials (JWT/static token/cookie) connecting directly are **usable, permissions = that account's roles** — team/project libraries are read and written by ACL rows, team membership, and the scope's tier exactly as on REST; super-admin direct connection stays free; no-auth stays fully open (zero drift).
- Normal-user Agents may also go through the local gateway (8421, the per-machine stdio gateway — REST identity holding that user's token) or REST; the direct connection is no longer the personal-library-only form.
- Identity-aware self-check gates: the configured-owner self-check behind `memory_edit`/`memory_deprecate`/`reminder_ack` judges a non-super-admin session by the session identity (proposals on one's own rows are usable; a `[dream] default_user` ("default") not aligned to the account no longer blocks with "outside operator scope"); super-admin/no identity still judges by the configured owner. The configured owner (`DirectBackend.owner`) has exactly two read sites left: the identity self-check shared by `memory_edit` / `memory_deprecate` / `reminder_ack`, and the owner anchor `search_as` hands to the transcripts segment channel.
- Event actor linkage: proposal/ack events from a non-super direct session carry the **bare session username** as actor (`operator.unwrap_or("agent")` — the REST face writes `human:<user>`); no-identity/gateway sessions keep the "agent" status quo.
- Handoff tools (handoff_list / handoff_get / handoff_accept) sit on their own gate: visibility = sender / recipient / super-admin, plus the pool branch for an active team-pool note (`to_team` in the session user's teams, pending/accepted — done/cancelled narrows back); handoff_accept is recipient-or-pool-team-member only (a super admin still cannot accept someone else's note; a pool-note claim rides the same atomic CAS as REST); a non-super-admin's list narrows to the session identity; no identity = trust mode, where "me" is the constant DEFAULT_OWNER ("default" — the same value as the REST no-auth branch, independent of the configured owner) and listing behaves as super-admin.
- Landed 2026-12-15: the MCP face shares the REST authorization model for team/project libraries (ACL rows, team membership, tier), so the local gateway is no longer the only route to them (record in `docs/archive/specs/2026-12-15-occam-g-mcp-team-access.md`).

### 4.5 The OAuth Authorization Layer

OAuth is **not a fifth login mode** — it is an authorization layer stacked on top of the existing forms (the browser flow rides on the login session; the issued JWT is a fifth credential channel).

- `[auth.oauth]` present enables the built-in lightweight AS — authorization code + **PKCE S256** (plain rejected) + public-client dynamic registration (persisted in dream_state kv under `oauth:client:{id}` — no new tables) + a consent page in the static workbench (`/app/oauth/consent`: a logged-in `GET /oauth/authorize` answers 303 with the query string carried over; the page reads its display info from the login-required `GET /api/oauth/consent`, which re-runs the validation chain, and posts allow/deny back as a form — the identity crate emits JSON and redirects only, no HTML) (the LDAP form mode is the browser flow's full support face — a bootstrap-token-only mode has no form; that OAuth browser-flow broken link is a known deferred boundary).
- `POST /oauth/token` issues a **JWT HS256, 60min default** (`token_ttl_secs`; a value below 60 fails startup), its `super` claim following the authorizing identity's level; `Bearer <JWT>` is a **fifth credential channel** injecting AuthContext (is_super from the super claim, full REST ACL). Refresh tokens: the token endpoint's second grant branch (see [docs/deployment.md](deployment.md)). Refresh records are stored under the SHA-256 of the token — a database dump or backup holds no usable long-lived credential — and rotate **atomically**: taking the old record is one statement that returns and deletes it, so of concurrent requests presenting the same refresh token exactly one is granted new tokens and the rest get `invalid_grant`. Refresh is the layer's **revocation point**: it re-checks the granting account's current state first — a disabled or deleted account is refused with 400 `invalid_grant` and its refresh token burned (re-enabling does not revive it), and the rotated access token's `super` claim follows the account's **current** `is_admin` rather than the level at authorization time; the bootstrap super admin `default` (a config identity with no users row) refreshes as before. Known boundary: an access JWT already issued is self-contained and stays valid until its own expiry (at most `token_ttl_secs` — the JWT channel resolves from claims with no per-request lookup — `verify_jwt` checks only the signature, the `alg` whitelist (HS256) and `exp`; `iss` / `aud` are written but not checked), and `reset-token` rotates users-table tokens only, leaving OAuth refresh records untouched — disable the account to cut an OAuth client off.
- Direct-connection semantics: a normal-user JWT connects directly with that account's roles (see §4.4), a super-admin JWT stays free (the "eliminating the long-term-token distribution face for MCP clients" benefit preserved).
- Prerequisites: `[server] auth_token` present (auth off + the section present fails startup); the whole section absent = every OAuth face 404 / JWT channel inert (zero drift); `issuer` is derived from the Host header (a reverse proxy must pass Host through).
- A credential-less /mcp 401 carries a `WWW-Authenticate` resource_metadata discovery anchor. Tool-layer authorization follows the account's roles (§4.4).
- Further boundaries: refresh rotation is a kv get → delete → issue sequence (not atomic); Client ID Metadata Documents (CIMD) is not implemented — dynamic registration stays, to be revisited only when a mainstream MCP client ships CIMD-only support.

The wire flow in one sentence (carried by the gate-chain figure above): an unauthenticated `GET /mcp` answers 401 with the resource_metadata anchor → `/.well-known/oauth-protected-resource` points at this server's AS → `/.well-known/oauth-authorization-server` publishes the metadata → `POST /oauth/register` (first contact) persists a client_id → the browser `GET /oauth/authorize` round-trip (login + consent) returns a code → `POST /oauth/token` (code+verifier) issues the JWT → `GET /mcp` with `Bearer <JWT>` opens the MCP session.

### 4.6 scope Namespaces

- `personal:<user>`: **private by default** — visible and writable only by the owner (and the super-admin); explicit ACL rows can open it up.
- `team:<name>`: **authenticated-reader by default** — any authenticated user can read; writing requires writer/admin.
- Others (`project:<x>` etc.): the same semantics as team.
- The super-admin (an `is_admin` row in users / the bootstrap auth_token's "default") bypasses all scope ACLs.

**Third-segment project sub-scopes.**

- Forms: `team:<group>:<project>` / `personal:<owner>:<project>` — `validate`'s split_once naturally lets them through (zero mechanism change); retrieval filters the subtree by segment with the trailing-star prefix (`?scope=personal:alice*`).
- Producer-side tagging: the encode prompt judges an optional `project` field (slug form; omitted when undecidable, never fabricated) + upgrade inherits the third segment from cluster members (multiple members take the lexicographically smallest).
- Consumer side: generate agents-md groups sections by project.
- **Visibility/permission is adjudicated by the first-segment owner** (`personal:bob2` is not a sub-scope — colon-delimited); the SQL predicate matches the in-memory version exactly.
- **ACL exact-match semantics**: ACL rows do not inherit into subtrees — a holder of a `personal:alice` base row still cannot see the `personal:alice:lingtai` subtree (scope_acl hits on exact equality, fail-closed); sharing a subtree is an explicit `set_acl(personal:xxx:proj)` action (automatic inheritance would silently spread the grant to all future project subtrees).

**Shared-root visibility tiers (scope_meta).**

- The two-segment roots of shared scopes (`team:<name>` / `project:<slug>`) carry an openness tier `private | internal`; a **missing row = the internal default** (= the status quo, zero drift).
- The tier tightens the read fallback for non-member authenticated users — a private root's subtree is invisible to non-members; internal roots keep the authenticated-reader default.
- **Third-segment sub-scopes follow the root**: `team:<group>:<project>` carries no independent tier — visibility is adjudicated by the owning two-segment root's tier.
- **Member subtree inheritance** (team_members): a member row `(team:<name>, user, role)` makes that root's subtree visible to the member — **explicit row > member row > tier**: members and explicit ACL rows on a private root stay visible (intentional grants keep the crack open).
- **`personal:*` is rejected from tiers** (400 at the write surface) — personal privacy semantics are independent and never enter the tier face.
- Root names on the team/project entity faces follow the username whitelist `^[a-z0-9][a-z0-9_-]{0,31}$` (no colon = guarantees a two-segment root; `_` is legal — the LIKE pitfall it dodges is laid out in §4.7). The tier face itself (`PUT /api/scope-meta/{scope}`) is looser: exactly two segments `team:<name>` / `project:<slug>`, a non-empty name of ≤31 chars from `[a-z0-9_-]` — a leading `_` / `-` is admitted there. Across every write face a scope may not contain `,` — the `scope=` filter splits on commas; the entity / member / tier faces exclude it through the whitelist, and the project-team table and the ACL scopes reject it explicitly (memory writes: [api.md](api.md) §1.1).

### 4.7 Row-Level Filter Predicate (cross-ledger read gating)

List paths inject visibility at the SQL layer through the **`v_scope_visible` database view** (created and self-healed on both engines, identical channel semantics). The view enumerates the full set of `(owner, scope)` pairs "viewer `owner` may see a row in `scope`"; the query-side clause is `scope IN (SELECT scope FROM v_scope_visible v WHERE v.owner = :u OR v.owner IS NULL)` — a single bind parameter `u` (the old second parameter `p = personal:<me>` is derived inside the view by channel (1)'s colon truncation; the NULL-sentinel rows are the tier channel's owner-independent visibility). Neither engine parameterizes views, which is why the owner parameter stays on the query side. The inline SQL below is the **semantic reference** — the frozen template the `v_scope_visible_view_matches_inline_template` dual_tests lock proves equivalent to the view on the same library and data (view ≡ template, drift-proof). Subtree matching uses **substr byte-exact equality**, not LIKE — `_` is a single-character LIKE wildcard and whitelist-legal (`a_b`), so `LIKE 'team:foo_bar:%'` would over-match the `team:fooXbar` subtree; substr equality is byte-exact and wildcard semantics never apply:

```sql
(scope = :personal_me                                            -- (1) personal exact/subtree (third segment follows the owner)
 OR (substr(scope, 1, length(:personal_me)) = :personal_me
     AND substr(scope, length(:personal_me) + 1, 1) = ':')
 OR scope IN (SELECT scope FROM scope_acl WHERE "user" = :me)    -- (2) explicit ACL row (row > tier)
 OR EXISTS (SELECT 1 FROM team_members t WHERE t."user" = :me    -- (3) member channel
            AND (scope = t.team
                 OR (substr(scope, 1, length(t.team)) = t.team
                     AND substr(scope, length(t.team) + 1, 1) = ':')))
 OR (substr(scope, 1, 9) <> 'personal:'                          -- (4) non-personal fallback
     AND NOT EXISTS (SELECT 1 FROM scope_meta m                  --     private tightening
                     WHERE m.visibility = 'private'
                       AND (memories.scope = m.scope
                            OR (substr(memories.scope, 1, length(m.scope)) = m.scope
                                AND substr(memories.scope, length(m.scope) + 1, 1) = ':')))))
```

Key points:

- The super-admin skips; no-auth mode skips (= status quo, everything visible).
- The four-channel decision tree follows the SQL comments' order: personal first-segment → explicit ACL row (**row > tier**) → member root ∪ colon-subtree → non-personal fallback (private-root set invisible, internal = the status quo). The view materializes the same four channels as rows (the tier channel as NULL-sentinel owner rows); list WHERE construction itself is single-sourced in the dialect IR (`build_memories_where`, §2.1 L0).
- Isolation is expressed as **invisible (empty set), not 403** (403 lives only on write faces and the management surface).
- Hybrid retrieval over-fetches on both roads (BM25/knn) and applies the same-semantics in-memory predicate after fusion weighting and before rerank (`ScopeView::is_visible` is the isomorphic decision tree; the view/in-memory two expressions × sqlite/pg two backends are locked four-way equivalent by parameterized tests).

**scope prefix syntax.** `?scope=team:eng*` with a trailing star = recursive prefix (matches `team:eng`, `team:engops`...); no trailing star = exact equality. Empty star / pure star → 400. REST list/search and the MCP `memory_search` scope parameter share the same syntax (syntax inside the value, wire untouched).

### 4.8 ACL and the Management Surface

`/api/acl` (GET list / PUT·DELETE `/api/acl/{scope}`) is **super-admin only**. The UI `/app/acl` page carries the same authority.

The membership & tier management surface (all additive, all super-admin, the same gauge as /api/acl and /api/users; the no-auth trust state passes through like every existing management face):

| Endpoint | Semantics |
|---|---|
| `POST /api/teams` body `{code, name[, note][, visibility]}` / `PUT·DELETE /api/teams/{team}` | Team **entity** face — create (no first member required; the code is prefixed `team:` and immutable, a duplicate answers 409 with `field: "code"`), edit info (name / note / visibility), delete (member rows + tier row; still referenced by projects → 409) |
| `GET·POST /api/projects` / `PUT·DELETE /api/projects/{project}` | Project **entity** face — rows `{project, name?, note?, visibility, teams, modified_at?}`; a project belongs to **at most one team** (the mapping table's primary key is the project) or none; edit can re-attach / detach; delete is refused while the scope still holds memories (409) |
| `GET /api/teams` | Team-root aggregation (distinct: team_members roots ∪ scope_meta's `team:` roots, ascending), rows `{team, name?, note?, members, visibility, modified_at?}` (missing row = internal) |
| `GET /api/teams/{team}/members` | Member list (`(team, user)` ascending, passed through in DAO order) |
| `PUT /api/teams/{team}/members/{user}` body `{role}` | UPSERT member (the first member implicitly creates the team; 200 returns the row DTO; write-side whitelist gate: team root name and user name follow the username whitelist) |
| `DELETE /api/teams/{team}/members/{user}` | Delete row (idempotent 204) |
| `GET /api/scope-meta` | All tier rows (scope ascending, passed through in DAO order) |
| `PUT /api/scope-meta/{scope}` body `{visibility[, name][, note]}` | Set tier + the root's display name / note (omitted keys keep the old value; 200 returns `{scope, visibility, name, note}`; ceiling-validated, violations 409) |
| `DELETE /api/scope-meta/{scope}` | Delete row = back to the default internal (idempotent 204; the project side is validated as a tier-change to internal) |
| `PUT /api/project-team/{project}` (existing mount) | Attach/rewrite the mapping (ceiling collection point 3) |
| `GET /api/project-team` / `DELETE /api/project-team/{project}` | Mapping list (all rows, `project` ascending, `{project, team, created_at, modified_at}`) / detach (idempotent 204 — a missing row answers the same) |

- **Permission gates**: three 403 faces — `"teams"` (the member face) / `"scope-meta"` (the tier face) / `"projects"` (the project-entity face), reusing the `management_denied` base, 403 bodies same-source (`{"error":"forbidden for scope <face> as admin"}`).
- **UI**: the `/app/teams` page — team list + project list (with an *unassigned projects* entry), create / edit-info / delete for both entities, batch add (a searchable multi-select, deduplicated) and batch remove of members, inline role edits, tier setting, and the ceiling-409 detail display; the write paths are the REST `/api/teams*` / `/api/projects*` / `/api/scope-meta*` endpoints (same validation, no bypass face), with the 409 detail shown inline.
- **Audit event family**: `team.member_added` / `team.member_removed` / `team.member_role_changed` / `scope_meta.visibility_changed` (minimal payloads: target team/user/visibility; failures warn only and never block the main operation); project_team writes emit their own `project.team.set` / `project.team.delete`; the entity face adds `team.created/updated/deleted` and `project.created/updated/deleted` (payload = display name, visibility, and for projects the owning team). The frozen `/api/stats` six keys are untouched (new kinds replay via events/events_tail only).

**The ceiling's four collection points (GitLab-style monotonicity).**

Invariant = a mapped project's tier must be **≤** its team's tier (openness partial order internal > private). **Both sides of every write are validated**; violations answer **409** with the violating details in the body, **no cascade, no silent rewrite**:

| # | Write point | Validation |
|---|---|---|
| 1 | `PUT /api/scope-meta/project:x` tier change | Look up the mapped team; a target tier more open than the team → 409 (naming the mapping) |
| 2 | `PUT /api/scope-meta/team:eng` tighten to private | Reverse-look-up projects mapped to the team; any more open (internal) row → 409 (listing what must tighten first) |
| 3 | `PUT /api/project-team/{project}` attach a new mapping | Target team private and the project tier more open → 409 |
| 4 | `DELETE /api/scope-meta/project:x` (back to the default internal) | **Validated as a tier-change to internal** — deletion drops the ledger face back to the default, equally a write point that can break the invariant (team-side deletion is exempt — falling back to internal can never violate) |

409 shape: `{"error": "ceiling violation: project visibility must not exceed mapped team (spec §4)", "code": "conflict", "violations": [{"project": "<slug>", "team": "team:<name>"}, ...]}`.

Boundaries: an unmapped project sets tiers freely (no ceiling); `personal:*` is rejected (400); explicit ACL rows override tiers; on the promote chain internal → private is the tightening direction and always legal (an inverted state cannot exist from the root).

## 5. Write Paths and Effectiveness (How You Get In: the Road)

Three entry paths govern how anything becomes effective, and the figure carries them: **human/agent faces land pending first** (REST save, MCP `memory_add` — they reach active only through human approval or the auto-review policy, §7.3); **the dream pipeline auto-approves straight to active** (§7.3); **agents editing existing memories go through the proposal gate** (§8.2 — in a personal library under the auto-review policy the proposal is applied in the same call with actor `auto`, a pinned target excepted: its proposals stay pending even there, §3.6; otherwise the target row stays untouched until a human applies the proposal). The safety net underneath all three is the rollback-able version chain plus the replayable events audit.

![Write paths and landing states](images/write-paths.svg)

### 5.1 Write-Surface Panorama (who writes, landing in which state)

| Entry | Landing |
|---|---|
| REST `POST /api/memories` (save) | **Pending** first (the review contract; the auto-review policy below may then approve it); the stored confidence is **system-judged** (`[governance] judge_confidence`, default on — one LLM call per write; a client-supplied `confidence` is ignored); with `[governance] extract_on_add` on, a qualifying long body is first split into N atomic facts that land pending individually — the raw body row is not stored (the response's first row + additive `extracted_ids` represent the batch; failure/<2 facts falls back to the raw single entry) |
| MCP `memory_add` (direct / gateway) | **Pending** first (the same extraction as the REST row above — one `DirectBackend::add` single point serves both faces); then the auto-review policy (§7.3) — an explicit `[governance] auto_approve_min_confidence`, or, **when the auth chain is not mounted and the key is unset**, a default-injected AutoReviewPolicy min=0.5: a non-procedural row whose system-judged confidence clears the bar auto-approves to active (a client-supplied `confidence` is ignored; with no judge model the confidence is the default 0.5; procedural is always exempt; a failed judge call stays pending) |
| dream encode/upgrade/profile output + promote L1 + L2 generalization under `generalize_require_approval = false` | **Directly active** (the auto-approval policy — the dream pipelines take effect with zero human touch + `memories.approved` events; merge archives the earlier entry on equivalence-merge (a pinned earlier entry skips the pair — neither row archived, the pair not counted; a pinned original is never auto-archived, §3.6); L2 generalization under the default `generalize_require_approval = true` lands **pending** for human review instead — §7.4; encode's write-time check likewise holds a contradictory-without-correction candidate **pending**) |
| dream entity pass | Produces **entities/entity_relations/entity_aliases three-table rows** (not memory writes; the disambiguation step additionally lands alias rows, source=`dream.entity`; the entity surface does not filter memory status — relations are ledger facts of the extraction surface, and archived/conflict provenance memories are weighed by the consumer) |
| The cross_check hook (inside encode) | supersede → the new entry active + the old entry archived; new_suspect → conflict into /review. **Source-asymmetry gate**: a dream-sourced new entry may not directly archive a human-curated old one (sources without dream pointers) — the supersede downgrades to new_suspect (human review); read failure of the old entry fails safe into review. **Pinned gate** (the third, same downgrade shape — §3.6): a pinned old entry is never auto-archived, the supersede downgrades to new_suspect there too |
| REST `POST /api/memories/upsert-by-source` **new-source branch** | **Lands active by default** (machine-source mtime arbitration for imports — the only user-facing write that reaches active with neither a human nor the auto-review policy); a new source matching a `require_approval` prefix lands pending (see below) |
| The same endpoint's update branch / `PATCH` (edit existing) | Keeps the old state (edits are rollback-able via the version chain, no gate) |
| MCP `memory_edit` / `memory_deprecate` + REST edit-proposal / deprecate-proposal | Creates an independent **pending proposal row** (full-content snapshot; `sources` carries `lt:edit:` / `lt:deprecate:` pointers to the target) — in a personal library with the auto-review policy on, the proposal is applied in the same call through the facade's reviewed single point (an edit needs the judged confidence to reach the threshold, a deprecate has none; actor `auto`) and the target row is returned (a pinned target never auto-applies — its proposals stay pending like team/project and procedural ones, §3.6); every other proposal stays pending — the target row is untouched while the proposal is open; proposal rows are not retrievable (the pending filter covers them), same as any pending write |
| `POST /{id}/status` / rollback | Human adjudication actions themselves |
| UI forms | The memories page's create form lands **pending** through the REST save path above (no confidence input — system-judged); every other form edits / adjudicates / rolls back |
| `POST /api/capture` | transcripts/events (not memory writes); goes through the Lingtai facade's `capture_transcript` as a single point — three-state adjudication (Unchanged/Growth/Rewrite, pure byte comparison) + on Rewrite with `[dream] invalidate_on_rewrite` (default true), old-source memories are **soft-invalidated** to conflict (`memories.invalidated` event audit; the callers are `lingtai session ingest`, the session-end hook drainer, and hand-built requests — the serve-side ingest scheduler enters the same facade method in-process; REST always 204) |

**Standing semantic revisions**: (1) the **default retrieval visible set is active only** — pending exits the default recall of all four retrieval roads (tantivy / pg_search / PG KNN / MCP+REST passthrough); explicit `status=pending` queries remain for the review/CLI management faces; the due-fire gate already carried `status='active'` on both backends. (2) L2 generalization (`[dream] generalize_require_approval`, default true) lands **pending** for human review — the team-wide trust boundary gets a human gate (pending skips the on-write cross-check; `false` restores the confidence route). (3) Batch adjudication: `POST /api/memories/status-batch` (≤100 ids, per-item results; a failed item carries a structured `code`; the optional `expected_target_pinned` key applies only to items that approve a pending proposal — the same single source `proposal_approval_of` the service layer's apply branch uses). (4) promote judge/share same-view: full text to the judge, redacted full text lands (no truncation split). (5) (historical — the link pass was retired on 2026-12-14) link verdicts anchor by chunk-local `idx` echo — positional alignment retired.

### 5.2 The require_approval Write Gate

```toml
[governance]
require_approval = ["team:*"]   # scope prefix list; default empty = status-quo direct pass (zero drift)
```

- Prefix semantics match retrieval's trailing star (`team:*` matches `team:eng`); empty-string/pure-star entries **fail startup**.
- Matched **new writes** (functional landing spots = upsert-by-source new-source) land **pending** for human review — anti-poisoning: team-scope sync writes are no longer review-exempt.
- **The super-admin is equally gated** (governance switches do not discriminate by identity); for the write faces (which land pending anyway) the gate is semantically redundant.
- Bypass matrix (13 entries verified one by one): no bypass and no over-reach — the only `MemoryStatus::Active` creation point in all production code is the gated upsert branch; dream system writes bypass REST and are untouched by user gates, and users have no path to borrow dream as a bypass.

## 6. Retrieval (How It Is Read)

Reading has a core pipeline and two derived consumption faces: §6.1 walks the hybrid pipeline, §6.2 the parameter defaults and calibration conclusions, §6.3 the time filtering; §6.4 records the retired L0 rolling-summary layer; §6.5 (the generate artifacts) is the read face Agent clients actually consume; §6.6 covers the transcript retrieval channel — the raw-session layer's own hybrid search, off by default.

![Hybrid retrieval pipeline](images/retrieval-pipeline.svg)

### 6.1 Pipeline (`Lingtai::hybrid_search`)

```
query ──┬─> BM25 road (single wiring point Lingtai::bm25_channel) ──candidate ids─┐
        │   (optional: LLM query rewrite, [search] query_rewrite default off;    │
        │    query_rewrite_roads="both" feeds the rewrite to the vector road     │
        │    too; dual-product protocol: a second TIME: line carries a time      │
        │    filter, fail-open, explicit values take priority)                   │
        │   ├─ bm25_native backend (pg_search mode): tokenize_query              │
        │   │    pre-tokenized array → bm25_search (||| OR + TopK push-down +    │
        │   │    Rust-side (score DESC, id ASC) tiebreak)                        │
        │   └─ otherwise (sqlite full pipeline / PG tantivy escape hatch):       │
        │        local tantivy Indexer::search (whitespace-chunked query)        │
        │                                                                         ├─ pre-fusion filter: scope / type / time
        └─> vector knn (pgvector HNSW <=> SQL push-down                     │   (pushed into SQL where the road supports
            / sqlite-vec MATCH k per-candidate) ──candidates ───────────────┘    it; row-level ACL is not — in-memory, post-weighting)
                          ↓
              RRF fusion: score = w_bm25·1/(k+rank_bm25) + w_vec·1/(k+rank_vec)
                (k default 60; road weights default 1.0/1.0 equal - zero drift:
                 0 = the road contributes nothing, negatives clamped to 0,
                 NaN is an error, inf is legal)
                          ↓
              weighting: final = rrf × (1 + w_r·exp(-Δdays/τ) + w_c·confidence) × w_type
                Δdays from the recency anchor (since 2026-12-31: occurred_at alone — the business
                event time; a row without one reads back as created_at so a new row starts with the
                strongest term; access write-backs and edits no longer move the anchor — the §2.15
                hit write-back feedback loop is closed; an unparseable occurred_at has no anchor and
                no recency term);
                w_type from [search.type_weights] (no sub-table = all-1 identity)
                          ↓
              (optional) Reranker precision pass (format = tei default | cohere):
                the post-weighting top rerank_top entries go to POST {base}/rerank,
                the response is re-seated as (input index, score) sorted by score
                desc; the reranked text defaults to title+\n\n+body ("meta" appends
                \n[created date] tags: ... — the date is the event date)
                          ↓
              truncate to limit and return
```

(There is no third graph-retrieval road: an RRF road over memory edges once measured negative on real corpus and was abolished — the reading is quoted in §7.6; `graph_weight`/`edge_weight_floor`/`rrf_add_road`/`graph_rank` do not exist in the current code.)

- **BM25 road (single wiring point)**: `StoreBackend` gains `bm25_native() -> bool` and `bm25_search(query_tokens, filter, cap)` —
  - **None = no built-in channel, the facade falls back to local tantivy** (sqlite always false / the PG escape hatch); **Some = backend-owned** (pg_search mode); **Err = error channel**, SQL failures propagate as-is fail-closed, never swallowed into degraded service;
  - query strings are pre-tokenized via `Indexer::tokenize_query` (the same `jieba_folded_tokens` body as the tantivy indexing tokenizer — case-folded tokens that match pdb.jieba's lowercased index terms); the array elements match index terms literally — the pg_search road has no query-syntax surface of its own (`title:x`, quotes and wildcards are not interpreted; locked by `pgsearch_bm25_dsl_bearing_tokens_never_error` in `lingtai-store/src/dual_tests/retrieval.rs`);
  - in pg_search mode the pre-fusion filters (status/scope trailing star/type/`COALESCE(occurred_at, created_at)`) push down into SQL WHERE — the row-level ACL does not, on none of the three roads (tantivy / pg_search / PG KNN): it is an in-memory filter applied after fusion weighting and before rerank, fail-closed for rows whose scope cannot be read; an empty token array = 0 hits;
  - in pg_search mode all tantivy writes are skipped and dream similarity searches reroute to `Lingtai::bm25_search`.
- **Cross-backend equivalence criterion (set-level)**: the same data under the same query yields equivalent hit-id sets; BM25 scores and ordering need not match bit-for-bit (RRF only takes rank). pg_search mode has no highlighting; the snippet falls back to `excerpt_plain` (first 100 characters of the body).
- **over-fetch CAP** = `min(200, max(recall, 3×limit))` (recall = the two roads' recall slots, `[search] hybrid_recall` default 30; the unfiltered branch uses bare slots):
  - the widening triggers are a row-level ACL view / private roots / a time range / NOT exclusion / tags (a scope exact/prefix filter alone is not one): both roads widen their windows by the same multiple/cap, scope/time filter before fusion while the row-level ACL filters in memory after weighting, and truncation semantics stay consistent with the row-level-gate doctrine;
  - when **private roots are in flight** (scope_meta holds private rows) the visibility predicate counts as a filter in flight and both roads (the fusion road and the pure-BM25 degraded road) widen their windows by the same multiplier/cap — the smaller the visible subset's share, the wider the window, widening until `limit` fills (an identity merge into the existing view trigger — zero new behavior).
- **tags multi-value filter (REST-only)**: `MemFilter.tags` (comma-separated, within-list OR) joins the same closed loop as NOT/time — the candidate assembly retains only rows whose tags array contains any listed value (the candidate set is the filtered set), so the BM25 road flips to membership filtering and the vector road's by_id assembly drops misses automatically; `KnnFilter`/pg_search SQL/the tantivy query tree stay frozen, and tags in flight triggers the same over-fetch widening + fail-closed degradation split as the other candidate-side filters. The list face (`GET /api/memories?tags=`) takes a different road entirely — the predicate pushes down into the shared query IR on both backends.
- **Deferred**: tantivy boolean-filter push-down (composing per-request boolean filters into the index query — symmetric to the pg_search SQL push-down, zero materialization); trigger condition: private deployments' coverage share grows past what widening can compensate.
- Degradation: no `[llm.embedding]` → pure BM25; no reranker → no reranking; vector dims must match the model (`dims` default 1024).
- **explain**: `/api/search?explain=1` attaches `{bm25_rank?, vec_rank?, rrf, recency_boost?, confidence_w, type_w?, final}` to each hit (fields for missing roads / an absent type-weight sub-table are simply absent; identity tests lock this in). The same face grows three additive top-level keys, each present only when it has content: `rewritten_query` / `rewritten_time {since, until}` (the rewrite's time window, carried out-of-band) and the low-confidence signal `retrieval {hint, reasons, suggestion}` (reasons from `thin` — fewer than 3 hits — and `rerank_score`, the latter gated only when `rerank_score_min > 0`; also present without explain; absent when confident). REST-only optional parameter; paging is `offset`.
- **Hit-level citation (`SearchHit.sources`)**: the core hit struct carries a `sources` provenance-pointer list (serde skip-empty — an empty array grows no key, wire additive zero-drift; `explain` likewise skip-None aligned).
  - Backfilled at the two facade choke points: the fusion road assembles from the by-id candidate metadata, zero extra queries; the pure-BM25 degraded road batch-fetches `memories_by_ids` ≤limit after truncation, failure warns and leaves empty — availability-side degradation.
  - The tantivy / pg_search engine roads construct it empty for the facade to fill (both tracks equivalent); the sync-contract face and dream's `bm25_search` keep sources permanently empty (no provenance consumer there).
  - REST/MCP consumer faces still return MemoryDto (which has carried `sources` all along) — this field closes the core-struct completeness gap so direct SearchHit consumers need no second `source_view`/per-id get (conclusion-level citation, the Honcho form).
- **The edge layer today**: the memory-edge graph — `memory_edges` writes, the dream link pass, `GET /api/graph`, and the AGE/Neo4j projections — was retired on 2026-12-14 with no ranking road ever returning; retrieval carries no graph ranking road, and the `memory_edges` table stays, unwritten.

### 6.2 Parameters and Calibrated Defaults

`[search]` parameters and defaults:

| Key | Default | Meaning |
|---|---|---|
| `recency_weight` | `0.1` | recency weight w_r in the weighting formula (the signal is the recency anchor: `occurred_at` alone — business event time, `created_at` fallback on read; 0 = the recency term is off entirely) |
| `confidence_weight` | `0.0` | confidence weight w_c in the weighting formula |
| `recency_tau_days` | `30` | recency decay constant τ (days between the anchor and now) |
| `rrf_k` | `60` | RRF fusion constant k |
| `bm25_road_weight` | `1.0` | BM25 road weight |
| `vec_road_weight` | `1.0` | vector road weight |
| `rerank_context` | `"plain"` | rerank text form (plain / meta) |
| `rerank_top` | `20` | entries sent to the reranker |
| `hybrid_recall` | `30` | the two roads' recall slots |
| `query_rewrite` | `false` | LLM query-rewrite switch |
| `query_rewrite_roads` | `"bm25"` | roads the rewrite feeds (bm25 / both) |
| `confidence_hint` | `true` | low-confidence meta-signal switch — a thin result (fewer than 3 hits) attaches the additive `retrieval` key (§6.1); `false` = always absent |
| `rerank_score_min` | `0.0` | rerank score gate behind the hint's `rerank_score` reason (rerank ran and the top score is below it → reason attached); `0.0` = gate off — tei/cohere score domains differ, calibrate per deployment |
| `backfill_secs` | `300` | embed backfill scheduler interval (§2.1 L1 — converges rows missing vectors and recomputes stale ones; no-op without an embedder); 0 = off; clamped ≥60 |
| `transcript_enabled` | `true` | transcript retrieval channel master switch (§6.6; default on since 2026-12-31 round-3 G1 gate §2.19; off = the channel, its additive `transcript_hits` block, and all four mechanisms are absent) |
| `transcript_top_k` | `20` | the transcript channel's own recall/return window (0 clamps to 1; capped at 200) |
| `transcript_budget_tokens` | `16000` | `transcript_hits` token budget — snippet chars/4 per segment, tail-trimmed when exceeded |
| `transcript_render` | `"full"` | transcript snippet rendering: `full` = the three-piece render (framework labels + natural-date prefix + relative-time annotation); `plain` = bare snippet |
| `adjacent_w` | `0` | adjacent-segment expansion window (±w neighbors ride along, not occupying top-k slots; 0 = off) |
| `[search.type_weights]` | no sub-table | type weights w_type (no sub-table = all-1 identity) |

Calibration conclusions (synth-zh-100 / seed 42 measured + the public-benchmark LOCOMO experiments; the README tuning guide holds the full tables):

- All weights off (0/0) is the eval global optimum, but the default recency weighting is part of the frozen default behavior → take the optimum inside the default-compatible domain, **0.1/0**.
- **w_c is a measured harmful factor** (0.1 alone pushes lexical recall@5 down to ~0.84); k×weight interactions exist (at k=600 + 0.2/0.2, R@5 collapses to ~0.41). Change parameters with same-seed eval A/B (injected via `LINGTAI_EVAL_EXTRA_TOML`).
- Public-benchmark (LOCOMO) findings: hybrid_recall 30→100 is a negative gain in both arms (the default 30 is empirically backed); rerank_top 20→50 makes zero difference; the MMR selection stage was repealed after the real-corpus C1 ablation came back negative on every λ (testing.md §2.1, item C1).

### 6.3 Time Filtering

- `GET /api/memories` and `GET /api/search` accept optional `since` / `until`: RFC3339 **must carry a timezone**; illegal or timezone-less → 400; **closed interval**; target column **the business event time `occurred_at`**, with rows stored without one falling back to `created_at` (modified_at is polluted by review/touch and is not business time).
- Timezone normalization: inputs normalize to UTC fixed-width strings before parameterized binding (parameterized throughout, no injection surface); +08:00 and Z at the same instant yield the same result (measured on both backends).
- Sub-µs edge: PG timestamptz encoding truncates to µs while SQLite ns lexicographic order is exact → on the since side the PG binding layer **rounds up to the next µs**; both backends and both roads (knn/BM25) judge identically (the cost is that rows inside the sub-µs sliding window are consistently excluded; noted in the contract documentation).
- MCP `memory_search` takes the same `since` / `until` (additive since M99, same semantics as REST; an illegal value answers the `invalid_params` tool error).
- The LLM rewrite's `TIME:` line resolves against the **server's local-time now** — there is no user-timezone concept; on MCP the rewritten window applies silently (no `rewritten_query` / `rewritten_time` pass-through, §6.1).

### 6.4 The L0 Session Summary Layer (retired)

The L0 rolling-summary layer — `session_summary.rs`, the `GET /api/l0` route, the `[gen] l0*` config keys, and the gen_cache read/write — was retired on 2026-12-16 (Occam batch H): it was generate's internal acceleration segment with no independent consumer (the front end never called it). The `gen_cache` table stays in the schema, unwritten. Record in `docs/archive/specs/2026-12-15-occam-h-promote-generate-pull-l0.md`.

### 6.5 Generated Artifacts (`lingtai generate`)

CLI generate pulls and generates over REST — one sedimentation, multi-client distribution: agents-md for generic Agent clients, claude-md for Claude Code's natively-loaded project instructions. Output defaults: agents-md `./AGENTS.md`; claude-md `./CLAUDE.md`.

- **agents-md**: meta info + semantic/procedural memory listings (pulling `/api/memories?type=semantic|procedural&scope=`) + **two project-sharing sections**:
  - `--project <slug>` pulls `scope=project:<slug>` semantic/procedural and appends a project-shared section (defaulting to the basename of $PWD; the session ledger's `project` column takes the basename of the session's first message `cwd` — the same value when the session starts in the project root);
  - **a `## Active handoff notes addressed to me` section**: pulls `GET /api/handoffs?direction=in&status=pending,accepted` (the inbox) and filters by the **injection routing keys** — a note is injected only when `to_machine` is NULL or == `--machine` and `to_agent` is NULL or == `--agent` (NULL = unrestricted; `--machine`/`--agent` default to None = unrestricted routing, **no implicit hostname probing** — hostname drift would break routing reproducibility);
  - each note lists the from-workstation annotation / the note's id / its status (pending or accepted) / a four-field note summary / the docs roster / the count of drill-down-able sessions.
- **claude-md** (back-injection): byte-identical rendering to agents-md (same sections, same best-effort project/handoff pulls — locked by a byte-equality test on the section content), but the file-level write is **marker-section merge** semantics:
  - generate converges exactly one `<!-- lingtai:memories -->…<!-- /lingtai:memories -->` section and never touches anything outside it — CLAUDE.md's ecological slot is a human-and-agent co-written file, so user-authored content is preserved verbatim;
  - the same convergence algorithm as install's memory-spec section in `~/.claude/CLAUDE.md`, deliberately different marker names so install and generate never strip each other's section;
  - agents-md keeps whole-file overwrite (its slot is a pure generated artifact, the round-trip design).
- **skill-md**: retired on 2026-12-14 (Occam batch D) — the file channel's content fully overlapped the procedure sections above; procedural memories reach agents through the session-start hook's skill catalog + `memory_get` (§6.7). Record in `docs/archive/specs/2026-12-14-occam-d-skill-channels.md`.
- **cursor-rules / finetune-data**: retired on 2026-12-16 (Occam batch H) — cursor-rules' output duplicated the user's hand-written `.cursor/rules/` tree, and finetune-data was a data-engineering export, not a memory face (the recipe was removed with it; the reverse read side of `.cursor/rules/*.mdc` lives on in `memory import`). Record in `docs/archive/specs/2026-12-15-occam-h-promote-generate-pull-l0.md`.
- **Zero-drift hard assertions**: with no active notes, the agents-md output is byte-for-byte unchanged; with generate parameters defaulted, the existing behavior is byte-for-byte unchanged (frozen compatibility threshold).
- Pulls carry a LIST_LIMIT cap; on a hit, a stderr truncation warning appears (non-blocking). No cache-invalidation concerns: agents-md is generated live.

### 6.6 The transcript retrieval channel

The raw-session layer as a **first-class retrieval citizen** (Zep episode / Letta conversation lineage) — a third searchable surface alongside memories and the entity graph, on by default (`[search] transcript_enabled = true` since 2026-12-31 round-3 G1 gate §2.19; `false` turns the whole surface off):

- **Retrieval unit = the ingest segment** (`-wNNN`, 30min/20-message windows). Segment content carries a hybrid index on both backends: tantivy + sqlite-vec (sqlite) / pg_search + pgvector (PG); writes ride the capture single point (`index_transcript` / `deindex_transcript` — rotation, retention purge, and per-user erasure all stay in sync; the index is a rebuildable cache). `untrusted` segments and the docs key domain `-pNNN` stay out of the index by default.
- **In-channel fusion only**: the transcript channel runs its own BM25 + vector RRF (k=60 default). **No cross-layer RRF with the memory channel** (§7.6's negative reading generalizes: a third road pollutes ranking).
- **Envelope, not fusion**: `/api/search` and `memory_search` return `transcript_hits` as an independent context block after `hits` — own `transcript_top_k` (default 20) and own token budget (`transcript_budget_tokens`, default 16k, tail-trimmed with the first segment guaranteed; adjacent segments go first when trimming). Storage errors drop the block fail-open (the graph_hits precedent).
- **Three mechanisms** (AML ablation-inspired; date annotation and framework labels are default-on through `transcript_render = "full"`, only adjacent-segment expansion is opt-in with `adjacent_w` default 0 = off): date annotation (natural-date prefix + relative-time annotation, deterministic rules — `timeannot` single source), adjacent-segment expansion (`adjacent_w`, ±w neighbors ride along without occupying top-k slots), framework labels (`<past_conversation index="k">` wrapping — also an injection-defense dividend for consumer models). Ablation readings and the default-on verdicts: testing.md §2.1. A fourth mechanism — session-level two-stage rerank (`session_weight`) — was removed after the ablation read negative (−0.38pp) and the seven-product industry survey found zero adoption.
- **The dual-layer on-demand mechanism**: the server-side waterfall ("query the raw layer only when distilled hits seem insufficient") was rejected — the sufficiency judgment is unreliable (starwingMem's same-scenario LLM sufficiency check measured 72%/64% false negatives) and the high-confidence-but-incomplete silent miss is exactly the target scenario. What ships instead is **parallel return + layered ordering + independent budgets** on the server, with **agent-side pointer drill-down** (`memory_search` → `source_view` over the `lt:t:` family, the MemGPT/ReFind lineage) as the complementary second layer — the two recorded as one dual-layer on-demand mechanism.
- Write face: `POST /api/transcripts` (api.md §1.4) is the additive REST write entry (eval pipeline and bootstrap forms); owner is identity-resolved, never client-declared.
- **Purged segments never surface as hits**: when a segment row is tombstoned (retention cleanup, the docs orphan cleanup) it leaves the index in the same step — vector row and index document together (facade `deindex_transcript` / `tombstone_transcript_sessions`). The read side has its own guard for leftovers (a failed deindex, or vector rows left before the fix): `transcript_knn` filters `purged_at IS NULL` on both backends, and the channel drops rows that come back purged instead of emitting an empty-snippet hit. Leftover vector rows are harmless but not reclaimed (no self-heal).

### 6.7 Skill distribution to Agents (hook catalog + `memory_get`; the optional MCP skills supply face)

Procedural memories reach Agents over two channels. The default one is **the session-start hook's skill catalog plus `memory_get`**: `lingtai skills` renders the active procedural memories live from the DB as a catalog — one `<id>：<description>` line per memory, the row head being the bare memory id `memory_get` takes — the Claude Code session-start hook injects it capped at 30 lines, and the Agent reads a chosen skill's full text with `memory_get` (finding more with `memory_search` and `type=procedural`); clients without the hook reach procedural memories through the procedure sections of the generate rule files (§6.5) and retrieval. The second is **DB supply over the MCP Skills extension (`io.modelcontextprotocol/skills`, SEP-2640)** — an optional, explicitly enabled channel: every active procedural memory is projected live as an MCP skill served through `skills/list` / `skills/get` / `resources/list` / `resources/read`, no landing directory involved (method semantics in [docs/api.md](api.md) §3.1; gate key `[mcp] skills_supply`, off by default — its client coverage is Claude Code's public beta and OpenCode's experimental toggle, which is why it is not the default). Its supply semantics: visibility follows the caller's row-level visible set — the same role model as REST (api.md §3.1); it caps at the newest 100 skills and skips SKILL.md over 100KB — both fixed constants, api.md §3.1. `skill_render.rs` is the single rendering point for both — the supply face's SKILL.md (`render_skill_md`) and the hook's skill and due catalogs. The file form `generate --target skill-md` and the two tools `skill_list` / `skill_read` were retired on 2026-12-14; the record is in `docs/archive/specs/2026-12-14-occam-d-skill-channels.md`.

- **Why DB supply, not rmcp's SkillCatalog** (spec `2026-11-30-lingtai-mcp-2026-07-28-skills.md` §3.1, three reasons): the directory-tree form cannot do per-caller visibility filtering (MemIdentity — every client would share one global snapshot); a landing tree is a **second fact source** (violates the serve-is-the-sole-write-point doctrine); a directory snapshot + explicit reload carries a staleness window — DB supply is always live (an edit reaches the next list with no reload step).
- **The event subscription channel** (built on the `subscriptions/listen` base): the listen loop (`subscription.rs`) cursor-polls `list_events_since` (1s tick — the same primitive the webhook delivery face and `GET /api/events` consume; a failed read, cursor or supply face, backs the tick off 1→2→4…→60 s and the next successful read returns it to 1 s) and maps the six supply-relevant event kinds — `memories.approved` / `memories.invalidated` / `memories.rolled_back` / `memories.restored` / `memory.edit_applied` / `memory.deprecate_applied` (dream pipelines, rewrite linkage, the proposal flow applies, rollback, and the archive-restore transition) — to notifications: `notifications/resources/list_changed` for list-shape changes (batch-deduped, edge-triggered) and per-URI `notifications/resources/updated` for clients who subscribed to a skill URI (`resourceSubscriptions` opt-in; the event payload's memory ids — `memory_id` ∪ `target_id` ∪ `memory_ids[]` — map back to `skill://lingtai-<id>/SKILL.md`). Notifications gate on the subscriber's own supply face (the listen loop takes the authorization guard per batch by the subscriber's identity, extraction is limited to the five kinds, and an event's extracted ids must intersect the subscriber's `supply_skills` face before any frame is sent; an accepted filter with neither promise nor per-URI subscriptions short-circuits to cancel-wait). Advisory semantics — no delivery guarantee; a missed push recovers by re-listing or re-subscribing (deliberately a different path from the webhook face's retry machinery). The cursor-polling implementation is the recorded O-4 ruling.

## 7. Dream Distillation and Evolution (How It Grows)

dream (`lingtai-dream`) turns raw sessions into layered memory offline: six passes run in order, every output auto-approved, with the rollback-able version chain and the replayable events audit as the safety net. §7.1 covers scheduling, §7.2 LLM routing, §7.3 the approval policy, §7.4 the pass-by-pass catalog, §7.5–§7.7 the entity-graph story, the empirical readings, and stats/kill switches; §7.8 closes with the lifecycle boundaries — transcript retention, memory TTL, untrusted isolation, and prospective triggers.

![Dream six-pass flow](images/dream-passes.svg)

### 7.1 Scheduling and Round Identity

- Scheduling (`dream_sched`, `[dream] schedule_secs = 3600` default) runs one round in the order: encode → upgrade → merge → profile → entity → promote (6 pass functions; encode carries the write-time check and the cross_check hook; promote is gated off by default since 2026-12-16 — the loop itself keeps running). The serve-side scheduler dispatches by iterating `lingtai_dream::PASS_ORDER` (table-driven — the order has exactly one consumption point).
- Without `[llm.chat]`, LLM-level stages auto-skip every tick (one startup warn, not a flood) while the scheduler loop keeps running. The loop staying alive is what lets models configured later from the settings page take effect without a restart.
- **redact defaults on** (`[dream] redact = true`): double filtering on the LLM input side and the produced body; false = pass-through — promote's judgment input goes through this switch (redacted, **not truncated** — the judge sees the redacted full text; the 120/480 truncation applies only to the entity inputs). Replaced markers are **self-explaining** (`[REDACTED:<class>（此处原为敏感信息，已由系统脱敏移除）]`, single `redacted_marker` template) and encode pairs them with a redact addendum on the system face plus a conditional user-message note — the three-piece set that stops the encode model from abandoning redacted segments wholesale (experiment matrix and readings in testing.md §1.6).
- **Run identity (`run_id`)**: the scheduler mints a lowercase ULID at each round's head and sets it as the facade's run context —
  - every event the round's passes write through `Lingtai::append_event` (dream.* reports plus in-pass conflicts.opened / memories.approved / memories.added) carries the same additive `run_id` payload key — one round = one run, rounds naturally isolated;
  - the context clears at the round's tail: events outside a scheduler round (REST/MCP user faces, login/ingest/retention/webhook schedulers, manual adjudication) and the CLI direct-run path carry no run key, byte-identical with history;
  - the read face is `GET /api/dream/runs` (+ `/{id}` detail) — events grouped by run_id into run rows (no synthetic runs for pre-run_id history).
- **Compaction wake** (2026-12-16): the Claude Code PreCompact hook registers the current session before every compaction (`session flush --enqueue --compact`); each segment the drainer posts carries the additive key `compact`. After such a capture lands, the serve `capture` handler writes the single `dream_state` key `wk:dream` (a fresh ULID) — the api role receives captures while the worker role runs dream, so the marker travels through the database. The dream loop (`sched::spawn_tick_loop_with_wake`) follows five rules: (1) it polls every 5 seconds; (2) every round, timer rounds included, takes the marker first (encode handles at most 20 segments per owner per round — `ENCODE_BATCH` — and the remainder waits for the next timer or wake round; the marker is taken either way); (3) after taking a marker it settles for 8 seconds (one capture is posted segment by segment), takes again to absorb anything that arrived meanwhile, then runs the wake round; (4) within 60 seconds of the previous round's start it does not even probe — the marker is delayed, never dropped — and it probes nothing while a round is still running; (5) a failed probe only warns. Worst case from the capture landing (the marker being written) to round start is 13 seconds (poll 5 + settle 8) once the previous round has ended and is a minute old; a capture that lands inside that minute waits for it to pass — at most 73 seconds (a timer round that starts meanwhile takes the marker and handles the content itself); one that lands while a round is still running waits for that round to end and for the minute since it started to pass — within 13 seconds of its end when it ran past its first minute, at most 73 seconds after it started otherwise. With `schedule_secs` at 60 seconds or less no wake round ever appears — every probe falls inside the minute, so the marker is always taken by a timer round, within `schedule_secs`. Timer rounds are the fallback throughout: the only way a marker is lost is a delete that committed without its response coming back, and the content then waits for the next timer round; wake rounds run at most once a minute and log one `info` line (`dream 唤醒轮：压缩边界采集触发`, with `run_id` and the marker value) plus `lingtai_dream_wake_rounds_total`. Segments that land after the settle window re-set the marker and are picked up by the follow-up round (once the first round is a minute old, plus up to 13 seconds); segments beyond the per-round encode cap wait for the next timer or wake round. Premise (measured on Claude Code v2.1.337): the transcript is append-only across compaction, so capturing at compaction and again at session end classifies as Growth.

### 7.2 LLM Routing — Small vs Main (`[llm.chat_small]`)

`dream_sched` builds a two-client `DreamChats` (discriminative/extraction vs generative tiering, the Graphiti convention — discriminative calls are short-verdict calls that a cheap model serves; the passes that author memory bodies keep the main model's quality). Not every discriminative call is indifferent to the model behind it: on a weak judge the write-time check fails more of its calls and the encode round runs slower (a thinking model as the judge spends most of its output budget on reasoning) — readings in the batch-F behavior gates (2026-12-15), testing.md §2; the cross_check hook shares the slot and the mechanism but was not measured on its own (inference).

- Invariant: **small is Some iff main is Some** — unconfigured, or configured but invalid (single warn), small falls back to the main client's same Arc instance (zero drift: not configuring it is byte-identical); both None without `[llm.chat]` — the LLM-level dream stages stay off.

| pass | client |
|---|---|
| encode — summarization body | main `[llm.chat]` |
| encode → **write-time check** (each candidate memory vs its source transcript) | small `[llm.chat_small]` |
| encode → **cross_check** hook (on-write contradiction adjudication) | small |
| upgrade (semantic distillation) | main |
| merge (equivalence adjudication) | small |
| profile (user/portrait summarization) | main |
| entity (triple extraction + disambiguation) | small |
| promote (L1/L2 eligibility judgment) | small |

The scheduler-started info log carries the additive `chat_small` field (whether explicitly configured); retrieval-side consumers of `[llm.chat]` (query rewrite, L0) are untouched by this split.

### 7.3 Auto-Approval Policy

The four pipelines' outputs take effect **with zero human touch**:

- encode/upgrade/profile produce new entries directly active + per-entry `memories.approved` audit events (the payload carries the pipeline / an `auto:`-prefixed reason; the `/app/review` page's "Auto-approved (dream)" section replays the latest 20). One exception inside encode: the write-time check holds a contradictory-without-correction candidate **pending** instead — it lands `memories.added`, not `memories.approved` (§7.4); a candidate whose body the check corrected lands active, and its `memories.approved` payload carries the verdict and the replaced draft (§7.4);
- merge merges on equivalence (the earlier entry is soft-deleted to archive, no new approval produced);
- the review queue's current source is the on-write cross-check's `on_write_suspect`; the `audit_unverifiable` class has no producer any more (its stock — landed by the audit pass until its 2026-12-15 retirement, earlier by the retired feedback pass's quarantine — stays in the queue and follows the current adjudication flow). The veto signature still applies to that stock: restoring such a row to active is a human veto (the review page signs it `veto:review`); the veto counter and per-source split stay observable in stats `invalidation`;
- confidence becomes a telemetry field **populated by the write-face judge** (`[governance] judge_confidence`, default on — one LLM call scores each user write; without a judge the default 0.5 applies, and a failed call withholds auto-approval for that row); REST save / MCP memory_add land **pending first** — they reach active only through (a) human approval, (b) the auto-review policy: an explicit `[governance] auto_approve_min_confidence`, or — when the auth chain is not mounted (an unauthenticated deployment) and the key is unset — a default-injected min=0.5 (without a judge model the confidence is the default 0.5, so non-procedural writes auto-approve with reason `auto:confidence>=0.5`; procedural is exempt; a failed judge call stays pending), or (c) the dream pipelines' auto-approval.
- Auto-review details: the policy runs after the row has landed pending (`add_reviewed`); an optional `[governance] auto_approve_conflict_floor` holds the row for review when a same-scope Active BM25 top-5 hit (self excluded) scores ≥ floor — the pre-check fails open on a retrieval failure; a row left pending lands `memories.added`, an auto-approved one `memories.approved` (actor `auto`, reason `auto:confidence>=<min>`); the `extract_on_add` split entries each walk the same pending/auto-approve gate. A write whose `sources` carries an entry starting with the `lt:` pointer namespace never gets this far (since 2026-12-19 the whole namespace): the three client entries reject it before any row exists, all with `CoreError::Invalid` — the direct backend at its own entry (`DirectBackend::add` — the path REST save takes), before extraction and confidence judging, so a rejected write never spends a model call; MCP in the tool layer before any backend is reached, so both forms answer `invalid_params`; and the upsert-by-source entry. The domain choke point `MemoryService::add` / `update` keeps guarding the two proposal families only (the dream passes land the other families through it): `add` rejects a reserved proposal pointer before the ledger write, `update` rejects one the old row did not already carry. Proposal rows are born only through `propose_*`, so the only automatic apply of a proposal is the proposal auto-review below, which carries the pin precondition. The same policy also reviews edit / deprecate proposals on personal libraries: an applied proposal lands `memory.edit_applied` / `memory.deprecate_applied` with actor `auto` (never `memories.approved`) — the domain gate (personal library, non-procedural) excludes pinned targets: their proposals stay pending for a human reviewer (§3.6).

### 7.4 The Pass Catalog

Summary first; per-pass detail after. All watermarks/memos live in the dream_state KV table (§3.1); the execution order's single source of truth = `lingtai_dream::PASS_ORDER` (interlocked twice: the dream-side mirror test + the serve-side dispatch-lock test).

| pass | one-line role | idempotency instrument |
|---|---|---|
| encode (+ write-time check + cross_check hook) | transcripts → active memories, per owner (episodic by default; user / feedback only when the model's self-reported type passes the whitelist) | `enc:o:` cursors + content-addressed hashes |
| upgrade | episodic → semantic distillation | `lt:e:` pointers + `ug:` memo |
| merge | equivalent-pair merge | `nm:`/`mj:` memos (the `mj:` value carries the generation + watermark) |
| profile | per-owner (∪ team) portrait summarization | `pf:o:` watermark |
| entity | triple extraction + three-level same-judgment | `ent:o:` watermark + `ea:` memo |
| promote | L1 personal→project + L2 project→team | `pv:`/`gv:` memos + triple dedup |

Tunable parameters and defaults of the six passes (kill switches in §7.7):

| Parameter | Default | Role |
|---|---|---|
| `[dream] schedule_secs` | `3600` | scheduling period (seconds; 0 = the dream scheduler off) |
| `[dream] redact` | `true` | double redaction of LLM input and output |
| `[dream] audit_on_write` | `true` | the switch for both write-time checks inside encode (the write-time check + the cross_check hook) |
| `[dream] upgrade_scan` | `2000` | upgrade's per-round window of the latest active episodic entries (0 = the upgrade stage off) |
| `[dream] merge_scan` | `1000` | merge's per-round window of the latest active memories (0 = the merge stage off) |
| `[dream] default_user` | `"default"` | the owner the ownerless world is named after (owner `default` maps to `personal:<default_user>`) |
| `[dream] encode_prompt` | unset | operator override of the encode system prompt (unset = the built-in production constant, byte-identical) |
| `[dream] profile` | `true` | stage switch (`false` skips the stage) |
| `[dream] promote` | `false` | stage switch — **off by default since 2026-12-16** (Occam batch H): the pass's payoff assumes project/team mapping + ACL + a chat model in place, which default deployments lack; teams that want it set `true` explicitly (the loop keeps running with the stage short-circuited) |
| `[dream] invalidate_on_rewrite` | `true` | on a transcript Rewrite, soft-invalidate the old-source memories to conflict (§5.1) |
| `[dream] promote_scan` | `500` | promotion scan window |
| `[dream] promote_confidence_floor` | `0.7` | L1 promotion confidence floor |
| `[dream] generalize_confidence_floor` | `0.8` | L2 generalization confidence floor (stricter than L1) |
| `[dream] generalize_require_approval` | `true` | the L2 landing gate: `true` = team-scope products always land pending for human review; `false` = the confidence floor alone decides active |
| `[dream] promote_dedup_sim` | `0.6` | target-ledger dedup similarity threshold |
| `[dream.entity_graph] enabled` | `false` | the entity-graph pass master switch |
| `[dream.entity_graph] hops` | `1` | hops of the relation subgraph `graph_hits` linearizes (clamped 1..=2) |

**encode** — the entry pass.

- **Per-owner**: owners = transcripts DISTINCT owner (lexicographic determinism); each owner's transcripts → LLM-encoded into **active** memories (auto-approved). **Type whitelist**: the model's self-reported `type` admits only `user` / `feedback`; everything else — explicit `episodic`, `semantic` / `procedural` (not opened here: distillation is upgrade's and the human faces' semantics, a direct encode product would bypass that governance), an unmatched or missing value — lands conservatively as **episodic**.
- scope mapped via `scope_of_owner`: owner=="default" → `personal:<default_user>`, named → `personal:<owner>` (the mapping's single source lives in `lingtai_types::pointer` since 2026-12-20 — dream's `scope_of_owner` / `owner_of_scope_str` delegate to it, and the retention exemption binds to the same mapping, §7.8).
- **Producer-side project tagging**: the prompt judges an optional `project` (slug); valid → three-segment sub-scope `personal:<owner>:<project>`, absent/invalid → the base two segments, zero drift; **default chain**: an element-level valid `project` wins, then the top-level wrapped one, then the transcript row's own `project` column (what the hooks report, `basename $PWD`), and only then the base two segments; dedup hit surface = base exact ∪ the `base:` subtree.
- Over-long input truncated by characters at 24k. Each scheduler tick encodes at most `ENCODE_BATCH = 20` transcripts (the watermark scan's limit).
- The candidate gate excludes `untrusted = 1` rows in SQL pushdown (the §7.8 anti-poisoning isolation).
- Idempotency: per-owner cursor `enc:o:<owner>` (when this window holds zero rows for the owner, push to the window end — anti-starvation); dedup is **content-addressed** —
  - source = `lt:t:<machine>:<session_id>:<hash16>` (FNV-1a 64), and `enc:o:<owner>:t:<machine>:<session_id>` records the session's most recently encoded hash — re-capturing the same session with the same content (Unchanged) is a whole-entry NOOP with zero LLM calls;
  - a same-hash hit skips + the `memories_by_source` double check;
  - the hash watermark advances only when encoding succeeds (including empty output).
- **Lossy-row cap**: a transcript row whose round is lossy (whole-output parse failure / partially bad items / partial add failures) counts up under `enc:fail:<owner>:<rowid>`; a parse failure is retried **once** inside the round (counted `parse_retried`), and at `ENCODE_FAIL_CAP = 3` consecutive lossy rounds the watermark is advanced past the row (`fail_capped`, error log) — a bad row cannot block the queue forever; a fully successful round resets the count.
- **Prospective addendum**: the system prompt always appends the prospective addendum (`ENCODE_PROSPECTIVE_ADDENDUM`, an independent constant — the base prompt stays byte-identical) plus a dynamic today-anchor line `今天是 YYYY-MM-DD（周X）。` at the **final position** (the anchor is the prompt's last line, adjacent to the user turn; a stable prefix + a daily-varying last line is cache-friendly) — future commitments/plans/appointments voiced in the session surface as memory rows carrying `trigger_at` (RFC3339, normalized; the products land direct-active and enter the scan surface). **fail-open**: a relative time that cannot be reliably converted drops the field but keeps the row, counting `trigger_dropped` (report/event/log, never silent — better a missed reminder than a wrong date). A write-time check's correction drops the draft `trigger_at` the same way (the corrected statement is not necessarily the commitment the reminder was set for). Known boundary (UTC discipline): the anchor is stamped in **UTC** (the system-wide time rule — `trigger_at` stores UTC Z, no per-user timezone exists); for UTC+8 users, encode rounds in the local 00:00–08:00 window anchor to the previous calendar day, so a "tomorrow"-type commitment can land a day off — the product is a legal-but-shifted RFC3339 that fail-open (which only catches unparseable shapes) cannot intercept.

**cross_check (the on-write cross-check hook, inside encode).**

- After each new memory from encode lands: same-scope near neighbors (**N=5, pure vector knn** — same scope, Active status, the new entry itself removed) clear a similarity gate (top-1 cosine ≥ 0.35, otherwise zero LLM calls) and go to LLM contradiction adjudication — supersede → the new replaces the old (new entry active + old entry archived — a pinned old entry is never archived: the pair downgrades to new_suspect, §3.6) / new_suspect → conflict into /review; failures skip without blocking the encode main road; without an embedder the hook is **gated** (no query-vector source — a whole-pass skip), not degraded to BM25.
- **Same-slot supersession doctrine**: the supersede verdict carries two hard constraints — the prompt's same-slot doctrine (supersession only when the same subject's **same attribute slot** gets its old value replaced; same subject across different slots → coexist) plus a code-level **temporal inversion guard** (both `event_date`s present and the old later than the new → downgrade to new_suspect for human review; single-direction block — missing/ordered dates pass; the productionized equivalent of StaleBench's earlier-year filter). A **source-asymmetry gate** rides the same downgrade: a dream-sourced new entry may not directly archive a human-curated old one (old sources without dream pointers) — supersede downgrades to new_suspect for human review, and a failed read of the old entry fails safe the same way. The **pinned gate** is the third of the same shape: a pinned old entry is never auto-archived — the supersede downgrades to new_suspect the same way (§3.6). `event_date` = the date face of the transcript row resolved from the first `lt:t:` pointer in sources (missing pointer / unresolvable owner / Missing / read failure → null, never falling back to row time); it rides the existing payload (`new_memory.event_date` + `neighbors[].event_date`) at zero extra LLM cost.
- No watermark; `[dream] audit_on_write` defaults on.

**Write-time check (inside encode).**

- What it is: before each candidate memory is stored (after the item-level dedup gate), encode judges it once against the same source segment the encoder just read — already redacted and truncated to 24k chars, the exact input the summarizer saw. Each candidate is checked exactly once; there is no after-the-fact sampling. The judgment input (memory × source text) is content-hash addressed and immutable from the moment of writing, so one write-time verdict is final.
- The judge: the retired audit pass's prompt verbatim (`CHECK_SYSTEM_PROMPT`); output cap 4096; metric `lingtai_dream_llm_tokens_total{pass="check"}`; routed to the small client (`chat_small`).
- Four dispositions:
  - **consistent / coexist / unverifiable** → written active as drafted (unverifiable does not block — it misfired too often in measurement to serve as a blocking basis);
  - **contradictory with a correction** → the body is replaced by the correction (redacted, surrounding whitespace trimmed), the title is dropped (the original title may be wrong the same way; the correction is self-contained), the draft's reminder time (`trigger_at`) is dropped with it (the correction is a different statement — the draft's time may not hold for it), the corrected row passes the item-level dedup gate once more, and the row lands active — its `memories.approved` payload carries additive `check: "corrected"`, `check_reason` (the verdict's reason) and `draft_body` (the replaced draft), both redacted;
  - **contradictory without a correction** → held **pending**: it lands `memories.added` (actor `dream`, payload `{memory_id, scope, check, check_reason}` — the verdict's reason rides along), no `memories.approved`, no background embed, no cross-check; a held prospective row keeps its `trigger_at` and fires only after approval (the due scan reads active rows only);
  - **failed call or unparseable output** → written active, counted `check_errors`.
- Fail-open and the breaker: the check is a gain, not a correctness precondition — a failed or unparseable call always admits the row; after 5 consecutive failures the rest of the round skips checking (each such item still counted `check_errors`), so an unreachable endpoint costs at most a few timeouts per round. The breaker bounds failed calls only, not slow-but-healthy ones: a judge endpoint that answers late stretches a round by up to `candidates × 60 s` — the judge client's default, adjustable with `[llm.chat_small] timeout_secs` (no dedicated timeout or per-round budget yet — §10). A judge endpoint that stays broken trips the monitor's `encode_check_error_ewma` rule (§9.4).
- Switch: `[dream] audit_on_write` (default `true`) governs both write-time checks — this one and the cross_check hook; `false` short-circuits both.
- Report: the `dream.encode` payload carries four additive keys — `check_checked` (verdicts obtained), `check_corrected` (bodies replaced by corrections), `check_pending` (contradictory-without-correction holds), `check_errors` (no verdict obtained) — all four count landed rows only (a corrected candidate that the follow-up duplicate check skips is counted nowhere).
- Recall is limited: of five memories the calibration judged unsupported or contradictory, the judge's first pass caught one — the misses are mostly "partially contradictory" (the core fact holds, one element is reversed); raising recall takes a judge-prompt change or repeated samples.
- Provenance: since 2026-12-15 this replaces the audit pass's per-round random sampling (measurements in [docs/archive/specs/2026-12-15-occam-f-measurement.md](archive/specs/2026-12-15-occam-f-measurement.md)); the encode stage's token volume is roughly 2.2–3.4× what it was.

**upgrade** — episodic → semantic distillation.

- **Candidate → cluster → eligibility**: the window (`upgrade_scan=2000` latest active episodic) clusters under a **same-scope gate** (candidates are bucketed by scope — cross-scope, i.e. cross-tenant, members never cluster) by vector cosine **> 0.80**; with no vectors the road degrades to a BM25 mutual-neighbor test (each the other's in-batch top-5 above a low score floor — a coarse screen, the LLM decides equivalence). A cluster must span **≥2 distinct sessions** (the session segment of each member's first `lt:t:` pointer) before it is submitted — a single-scene cluster is not eligible.
- The LLM judges generalizable → the semantic proposal lands directly active (**the proposal scope inherits the cluster members' project segment** — inconsistent members take the lexicographically smallest) + the `lt:e:<source-id>` pointer into sources + **same-round reconciliation archives** the original episodic (signed `upgraded to <id>`; type-guard: only episodic gets archived) — a pinned original is not archived: skipped with a debug log (the steady state hits it on every upgrade round, so it stays off the alert face), handled the same way as a non-episodic target (§3.6).
- Idempotency: `lt:e:` pointers; the reconciliation scan recognizes only semantic type + the lt:e: prefix (`lt:profile:` stays out of the scan); `ug:` false-cluster memoization (no resubmission for 10 rounds while the member set is unchanged). The pointer is honoured only inside its own ledger: a carrying row in another scope neither archives the original (reconciliation requires the carrying row to have the target's scope) nor suppresses its upgrade (the eligibility dedup counts `lt:e:` references from the pointed memory's own scope only).

**merge** — equivalence merging.

- Equivalent-pair detection → **merge on equivalence**: the earlier entry snapshots into the version chain then archives (soft delete is rollback-able and does not count as DELETE-class), the later entry stays active; the `dream.merge` event's `merged` counter. A pinned earlier entry skips the pair entirely — not sent to the LLM, neither row archived, the pair counted nowhere (`merged` and `pairs_scanned` both stay zero — a no-op round leaves no `dream.merge` event, quiet every round), a debug log the only trace (§3.6).
- Idempotency: `nm:`/`mj:` memoization + the generation + watermark factors carried in the `mj:` value guard against "revival after edit"; the dedup anchor = the earlier entry's chain `merge: superseded by` signature.

**profile** — per-owner (∪ team) portraits.

- Owners = transcripts DISTINCT owner ∪ memories' personal holders ∪ **team-scope holders** (a `team:`-prefixed ledger contributes its first two segments; sub-scopes roll up to the first-segment team).
- Aggregation rounds: personal rounds aggregate the owner's own ledger; team rounds aggregate the `team:<name>` main ledger ∪ the `team:<name>:*` subtree (privacy boundary: members' personal ledgers excluded) for **user/feedback-type active** memories (profile entries themselves excluded to prevent self-reference).
- Output: LLM summarization in Chinese → an **active user-type profile** upserted under the single key `lt:profile:<that ledger's user segment>` (auto-approved; no-op when content is unchanged; the same id's version chain is rollback-able — the update branch emits no approved event; one `dream.profile` event per owner). The upsert keeps the row's `pinned` (the whole-row overwrite writes the "keep" default): a pinned profile row's body still evolves with the profile round — pinning a profile row makes its full text resident, not frozen at one version (§3.6). The single-key probe is bound to the owner's own ledger (a row carrying the key in another ledger is neither taken as the anchor nor updated), takes the first non-archived row (pending and conflict entries are still updated — a content change flips them back to active; their disposition is an open item), and runs before the induction call (the unchanged-content comparison uses the row as probed before the call); an archived profile entry is the user's call — left alone, counted as `skipped_archived` (event key of the same name), watermark advanced, no LLM call, and the round moves on to the next owner; an entry archived while the induction call is in flight still aborts that round once (the next round skips it as archived).
- Idempotency: `pf:o:<owner>` input watermark (max modified_at — status flips advance the watermark too); team owners go straight into the `pf:o:team:<name>` namespace; the memo is written only after the summarization settles (failed rounds retry).

**entity** (fifth position, same round after profile).

- For each new active memory in an owner's two-segment `personal:<owner>` base scope — **the only scan set**: team / project scopes always hold an empty graph and three-segment project sub-scopes stay outside it (the coverage boundary in §7.5/§10) — the LLM extracts "entity-predicate-entity" triples → entity names normalized (case folding) + **three-level same-judgment**:
  - (1) exact hit on the scope's canonical names reuses the id → (2) exact hit on an alias (entity_aliases) resolves to its canonical id → (3) the unresolved remainder goes through **one batched conservative LLM disambiguation** ("same" only when clearly the same real-world object);
  - a `same` verdict lands the new name as an alias row (source=`dream.entity`; **the canonical name is never rewritten**, preserving the UNIQUE(scope,name) merge invariant and id stability);
  - `distinct` / a failed or unparseable disambiguation call falls back to creating a new entity (counted and skipped, the watermark not rolled back; an unreachable chat aborts the whole round instead).
- **Input is always redacted and truncated**: title / body go through redact regardless of the `[dream] redact` switch, then truncate at 120 / 480 chars (the entity pass's own budgets — these 120/480 limits appear on no other pass's LLM input).
- Relations merge into entities/entity_relations (**every relation carries source_memory_id provenance** — Mem0 lacks this, a LingTai differentiator; directed triples do not fold direction; scope discipline as everywhere else — invisible across scopes).
- Asynchronous graph production does not block the add main road (Mem0 extracts synchronously at add time — the dream async form shares the encode philosophy). Without chat the whole pass skips — there is no rule-degradation channel (a single warn).
- `[dream.entity_graph] enabled` defaults **false** (a cost gate — one LLM call per memory; the default is revisited once readings land); self-skips inside the pass without chat; event `dream.entity` (payload carries the additive `aliases_linked`/`disambiguated` counters; the mis-merge observability boundary is recorded in §10).
- Idempotency: `ent:o:<owner>` watermark (the first sweep backfills the stock at full — the watermark starts from zero); re-extracting the same memory does not duplicate entities (UNIQUE(scope,name) idempotent merge); the disambiguation veto memo `ea:<owner>:<hash16>` (an unchanged (pending-names × canonical-set) content hash is not resubmitted to the LLM; cost converges: disambiguation runs only on exact-miss names, so a rich alias library reaches a steady state of zero judgment LLM calls).

**promote** (sixth position, same-round finale after entity) — **off by default since 2026-12-16** (Occam batch H): `[dream] promote = false` short-circuits the stage (the round still runs; `promote = true` re-enables it explicitly).

- **L1 personal→project promotion + L2 project→team generalization (immediately following in the same round)**: a near window (`promote_scan=500`, no watermark) of active three-segment personal semantic/procedural entries.
- Each through "eligibility gate → triple dedup defense → LLM judgment":
  - eligibility gate (the four-parameter `is_member`): an explicit scope_acl `(project:<slug>, owner)` row with writer|admin **or** member-default ≥Writer — the four-parameter extension adds subtree eligibility via membership; readers observe / no row and no membership means no promotion / the super-admin bypass earns no eligibility;
  - the member-default channel has zero production consumers today (L1 targets never sit inside a `team:` root subtree; the L2 phase carries no eligibility gate by design — authorization rides the project_team mapping surface); locked by pure-function tests as forward infrastructure;
  - triple dedup defense: `lt:promote:<id>` pointer / `pv:<id>:<hash16>` content-addressed veto memo (editing rescues) / target-ledger knn top-1 ≥ `promote_dedup_sim=0.6`;
  - the LLM judges worth_sharing + confidence.
- ≥ `promote_confidence_floor=0.7` → a `project:<slug>` new entry **active** (verbatim copy, confidence 0.5, `memories.approved` + the on-write reconciliation hook); low confidence → **pending** into /review; !worth → a `pv:` memo. The already-promoted / already-generalized pointer guard counts pointer rows only in the target ledger (`project:<slug>`, or the mapped team for L2) — a pointer row in another ledger does not suppress, and a remapped team regains generalization.
- **L2**: two-segment project candidates resolve the team target via the **project_team ownership table** (skip when unmapped); the equivalent cluster serves only as a judgment signal with **zero writes**; org_level+confidence ≥ `generalize_confidence_floor=0.8` (stricter than L1) → a team-scope entry (sources = one `lt:generalize:<id>` each for the candidate + cluster members) whose landing obeys `generalize_require_approval` (default `true`): **pending for human review whenever the flag is set or the confidence is below the floor; active only with the flag at `false` and the floor cleared** — a pending L2 product also skips the on-write cross-check.
- Judge/share same view: the LLM sees the redacted **full** title/body (`sanitize_for_judge` — no truncation at any length; what is shared and what is judged come out of the same function), and the redacted full text is what lands.
- **Dual-alive invariant**: originals are never modified, and deleting the original does not cascade (`source_view` traces provenance). One `dream.promote` event per non-all-zero round.
- Idempotency: no watermark (the triple dedup defense carries the idempotency — when chat is unreachable the whole round returns Err and the next round rescans the same window, neither losing nor duplicating); `pv:`/`gv:` content-addressed memos (title+body FNV-1a — editing the original breaks the hash match and auto-unlocks re-judgment); single-entry LLM failures count and skip (parse failures write no memo).
- **Structural zero-eligibility short-circuit**: no `project:` ACL rows at writer-or-above and an empty mapping → an early return before scanning on an all-zero round (a quiet steady state on default deployments).

### 7.5 Why an Entity Graph (the value story)

Vector retrieval answers "what is similar to X" — but the relational questions users actually ask ("how do A and B relate", "who was involved in deciding X") are precisely what similarity ranking answers poorly.

The dream entity pass fills that gap: it extracts "entity-predicate-entity" triples from memories (every relation carrying its `source_memory_id` provenance), and retrieval hits attach `graph_hits` as an independent context block — the linearized text of the matched entities' 1-2 hop relation subgraph — so an Agent can bring the whole relation network into the prompt without multi-round retrieval.

- No division of labor with a memory-edge graph: `memory_edges` (memory↔memory similarity edges) was retired on 2026-12-14 — the entity graph alone answers "what relation network surrounds the entities".
- The dream side runs **three-level same-judgment** (alias/disambiguation — see the entity pass above) and the query side (`search_graph_hits`) matches tokens against the candidate name set = **canonical names ∪ aliases** (an alias hit resolves to its canonical id into the seed — the `graph_hits` wire is unchanged, aliases are consumed inside the matching process; the alias pull is fail-open).
- The entity graph also has a **direct REST read face**: `GET /api/graph/entities?seed=<name>&hops=1|2&scope=` returns the seeded neighborhood with in-subgraph undirected `degree` per node and directed triples with provenance (REST-only, MCP wire untouched; a ledger-fact gauge — no status filtering, unlike graph_hits which annotates `src_status` for the retrieval block).
- **Coverage boundary**: the dream pass scans only two-segment `personal:<owner>` base scopes, so team / project ledgers hold an empty graph and three-segment project sub-scopes are not extracted (§10) — and since transcripts-distilled memories land in exactly those sub-scopes, the production distillation main path is structurally invisible to the graph (the batch I finding, §7.6). On the query side `graph_hits` needs two more conditions: the request's scope must be an **exact** `personal:` scope — a scope-less search or a trailing-star prefix search anchors on nothing and returns an empty block — and `[dream.entity_graph] enabled` must be on (default off).

### 7.6 Empirical Contrast (QA-judge)

On the devqa dataset (218 queries; entity library 2978 entities / 2695 relations), the two-arm QA-judge reading turns the story into data — the control arm (retrieval top-5 body text as context) scored 0.5275, the graph arm (the same hits plus the `graph_hits` triple text in context) 0.5596 — **+3.2pp (relative +6.1%)**, with `graph_hits` covering 211/218 queries (96.3%).

- Read against retrieval's lack of a graph road (§6.1): stuffing the graph **into** ranking (a third RRF road) measured **-19.4% MRR**, a negative gain; placing the graph **outside** ranking (an independent context block) measures +3.2pp on QA — the graph's value is consumed outside ranking.
- Honesty notes: n=218, a positive point estimate is not strong significance (+7 questions ≈ 0.9σ); generation and judging share one model (self-eval bias — the known QA-judge limitation, see [docs/testing.md](testing.md)); strengthening paths (multi-seed runs / a different-model judge / per-subset attribution) remain open.

**The strengthening path was run (Occam batch I, 2026-12-16)** — all three open items above: 3 reruns, a split judge endpoint, per-subset attribution. On LoCoMo (domain-adapted mother, 1347 memories / 1173 entities, pure BM25, 600 questions) the arm deltas came in **+15.70 / -1.11 / +18.31pp (mean +10.96pp)**, with the pre-registered B-class recovery line passing outright: **6 multi-hop questions scored 0 across all three control reruns and 1 across all three graph reruns**. Per-subset: multi-hop +24.6~+31.8pp and cat3 +19.2~+23.1pp (all positive across reruns — aggregation queries are where the triple block pays), cat2 (temporal) ~0 (the block carries no date face). Extraction quality audited at 95.0% (entities) / 95.6% (relations). Full instrument, mechanism profile, and the sign-flip rerun caveat: [docs/testing.md](testing.md) §2.11. One boundary these readings sharpened: they were taken **after an instrument-side scope surgery** that made distilled memories visible to the entity scan — in production the transcripts main path lands in `personal:<owner>:<project>` sub-scopes which the exact base-scope scan never picks up (the R-I-9 coverage hole; §10), so the readings stand as the upper bound of what the graph delivers once that hole is closed.

### 7.7 Stats and Kill Switches

- The dream segment of `/api/stats` always carries exactly six keys (encode/audit/upgrade/merge/decay/quality — frozen; `audit`, `decay` and `quality` are retired and stay `null`, no longer replayed from events), the three live ones each taking the **latest** event payload of that kind — once encode-level per-owner events multiply, the segment shows the report of the **most recently processed owner** (only the scheduling layer consumes the aggregated report; the payload's additive `owner` key marks attribution; the full set is replayable via events_tail/the events table).
- `dream.profile`, `dream.entity`, `dream.promote` are visible via events_tail (outside the frozen stats six keys).
- The additive top-level `prospective` segment `{pending, fired_24h}` (semantics in §7.8) sits outside the frozen dream segment — the auto_review additive-segment precedent.
- Two more additive segments: top-level `invalidation` — the dream auto-invalidation quality loop: the most recent 2000 scan events with `actor=="dream"` split by endorsement prefix (`by_decay` / `by_feedback` / `by_audit` — all three historical only, their passes retired, so the numbers reflect stock events; `auto_invalidated` = the sum) + `vetoed` (human vetoes, scanned off the `veto:`-prefixed restore reasons) + `conflict_open` (reused from `memories_by_status`); top-level `auth` — `{invalid_token_5m, anon_throttled}`, in-memory process-lifetime counters read off the auth-fail throttle and the anonymous rate limiter (§4.1/§8.1).
- Write-surface observation, one more additive top-level segment: `auto_review` — `{auto_approved, conflict_opened_after}`, each over the latest 2000 events of its kind (auto-approvals = the distinct ids of `memories.approved` rows whose reason carries the `auto:confidence` prefix; then how many of those were later cited by a `conflicts.opened` — the precision signal for threshold calibration, read as "already contradicted by evidence", not "certainly right").
- Kill switches:
  - `[dream] profile = false` skips the profile stage; `upgrade_scan`/`merge_scan` at 0 disables the corresponding stage;
  - `promote = false` or `promote_scan = 0` disables the promote stage;
  - `[dream.entity_graph] enabled = false` (the default) short-circuits the whole stage — re-enabling resumes from the last watermark without losing stock;
  - the three float keys (promote_confidence_floor/generalize_confidence_floor/promote_dedup_sim) clamp to [0,1] at consumption; NaN fails startup validation with an error.

### 7.8 Retention, TTL, Untrusted Isolation, and Prospective Triggers

The lifecycle boundaries of what enters and leaves the ledger (the column-level substrate is the §3.1 DDL; the migration entries are v20/v21/v22/v25 + the v26 events index).

**Transcript retention (v20 tombstones).**

- The raw-session layer gains a `purged_at` column (NULL = live; TEXT on SQLite, TIMESTAMPTZ on PG). Retention is **on by default**: `[transcripts] retention_days = 30` (the user ruling and the industry anchor — Claude Code local `cleanupPeriodDays` 30 / cloud 30 / Codex Chronicle >6h / Copilot 90d-tiered; the distilled layer stays long-lived, only the raw layer is short).
- Expiry is a tombstone, never a delete: `content` blanked + `purged_at` stamped in one statement; the row and all metadata columns stay.
- Unbroken pointers: the `lt:t:` row-id consumers (`GET /api/transcripts/{id}`, MCP `source_view`) answer 200 + `status=purged` instead of a broken 404; second-generation content-addressed pointers degrade through the changed→purged path (also unbroken).
- Two exemptions keep content: **referenced** (an active memory's `sources` names the row id inside an `lt:t:` pointer — non-active references do not exempt; both pointer generations match: an old row-id pointer by id, a second-generation content-addressed pointer through its session_id segment) and **not-yet-encoded** (row id beyond the owner's dream watermark `enc:o:<owner>`, or no watermark — never encoded). The referenced match is element-level and exact on both backends (the element must start with `lt:t:`; a source without the prefix, an `LT:t:` case variant, an id split across two adjacent elements and `_` / `%` wildcard readings do not exempt). Since 2026-12-20 the referenced exemption is bound to the transcript's owner: the referencing row must sit in the owner's own ledger — `personal:<user>` or its three-segment sub-scope, where `user` is the transcript's owner, except that the trust-mode owner `default` maps to `personal:<default_user>`; a reference from another user's ledger or a non-personal scope (`project:` / `team:`) exempts nothing (legitimate `lt:t:` rows are only ever born in the transcript owner's own scope family — cross-owner references come from stock forged rows only, which stay in place and from now on exempt only their own owner's transcripts). The scheduler takes `default_user` from `[dream] default_user`.
- The scheduler (retention_sched.rs, scheduler-holding roles; ticks every `[transcripts] interval_secs = 3600`, clamped ≥60) batches ≤500 rows per tick oldest-first, warns the pending count before the first round (legacy-library fate visibility; export is the escape hatch), appends a `transcripts.purged` event per productive round, and excludes tombstones from the dream encode candidate set.

**Events tiered retention (the v26 `idx_events_kind_at` index; PG v27).**

- The events table is append-only with exactly two controlled mutations (§3.1 / §8.1): the purge anonymization UPDATE and this whitelist DELETE. `[events_retention]` is **whitelist-based**: only the kinds listed in `retire_days` (kind → days; a value of 0 = this kind is not pruned) are ever deleted — kinds absent from the map, including future event constants, are kept forever.
- Default: `enabled = true`, `interval_secs = 86400` (clamped ≥600), `retire_days = {"memory.exposed": 30}` — the default whitelist holds only this one item: the exposure event is retired and no longer written, so the default entry exists to drain the stock (an upgraded library empties out within about 30 days; a deployment that overrides `retire_days` replaces the whole map and its stock is not auto-drained — the status quo). Per kind, rows with `at` older than the window are deleted (`WHERE kind = ? AND at < ?`, the composite index's predicate); an `events.pruned` event (`{kind, deleted, before, retire_days}`, actor `retention`) lands **only for a kind that actually deleted something** — steady state is silent. `enabled = false` = the loop is not spawned; the first tick is immediate, so stock already past the window is cleared on startup.

**Memory TTL (v21).**

- `memories.expires_at` (NULL = permanent; TEXT on SQLite, TIMESTAMPTZ on PG). Expiry is **read-side dynamic invisibility**, never a state change: rows past `expires_at` drop out of listings and search by default (`include_expired=true` surfaces them; `GET /api/memories/{id}` still returns the row with the field — TTL means invisible-to-retrieval, not gone).
- Write faces take an optional absolute RFC3339 key (REST save body / MCP `memory_add` additive key; normalized to UTC on store, invalid → 400).
- No dream cleanup pass, no status mutation (the distilled-layer-stays-long consensus + the soft-invalidation iron rule; raw-layer volume governance already belongs to retention above).
- Filtering lands as SQL pushdown on the list face and a post-fusion retain on the search face (the row-filter slot — candidate metadata is already loaded there; missing-metadata rows pass through, an availability-side fail-open that keeps the no-TTL-data world byte-identical).

**Untrusted isolation (v22).**

- `transcripts.untrusted` — the external-context marker, set by the capture face's optional payload key (a request parameter, not a config key). The row still lands and reads normally (`lt:t:` provenance unaffected); the dream encode gate excludes it in SQL pushdown (`untrusted = 0`), so untrusted sessions never enter distillation (anti-poisoning: a scraped/pasted external context cannot contaminate the distilled layer).
- The nineteenth core table `conflicts` — the adjudication-queue substrate; columns and semantics in the DDL above and in §8.2's adjudication flow. Pure additive column + table, zero backfill.

**Prospective memory (v25; PG v26).**

`memories.trigger_at` (the due moment) + `fired_at` (the one-shot trigger ledger and dedup key) + the `idx_memories_due` partial index (only armed-not-yet-fired rows — the v21 has_ttl precedent). The **mirror of TTL**: `expires_at` to-point = vanishing (negative lifecycle), `trigger_at` to-point = surfacing (positive reminder) — the two halves of the time dimension.

- **Write faces** (all normalized to UTC at the same single point as `expires_at`; invalid → 400/`invalid_params`; a past time is legal = fires on the next scan — a feature, not an error): the REST save body key, the MCP `memory_add` additive key, the PATCH edit face (passing a value re-arms — `fired_at` resets to null, a new trigger cycle), the upsert update branch (three-state: passed → set, absent → keep, empty string → treated as absent). Rows still land **pending** — pending rows do not fire; approval enters the scan surface. Export/import carries both fields (the TTL gauge).
- **The scheduler** (`due_sched.rs`, scheduler-holding roles; `[prospective] scan_secs` default 60 (clamped ≥30), 0 = off — the section absent means the default takes effect, the dream-scheduler default-on precedent) scans `trigger_at <= now AND fired_at IS NULL AND status='active'` (the partial index) in ≤200-row batches oldest-first. **fire = one transaction** (`fired_at = now` + the `memory.due` event, actor = the constant `"prospective"`, payload `{memory_id, body, trigger_at, scope}` — the full payload rides the webhook/listen consumption faces); one-shot by the `fired_at` dedup key (repeat scans never refire); the first tick is immediate (backfill: rows that came due during downtime fire on startup). **The row itself is untouched** — never deleted, never demoted, retrieval-unaffected.
- **Consumption**: three faces share the event/listing stream — webhooks (pull-cursor delivery, full payload), `GET /api/events` (kind-whitelisted, id-key projection), and the hooks session-start due injection (`lingtai due` over `GET /api/due`, no time-window limit — fired rows stay listed until acked, oldest first; the hook injects at most 30 of them (a closing line reports how many are cut off), and a webhook recipe can wake a headless agent — docs/recipes/due-reminder-webhook.md). The encode NL extraction (§7.4's addendum) is the fourth, supply-side face: future commitments voiced in sessions grow `trigger_at` organically.
- **ack** (the consumption confirmation): `POST /api/memories/{id}/ack` / MCP `reminder_ack` null both fields in one transaction — "this is handled": the row stays an ordinary searchable memory, naturally leaving every due listing (the predicate requires the fields present), and a `memory.ack` event lands (payload `{memory_id}`, actor = the acking identity — the due→ack pair is queryable as an observation loop). **Idempotent**: an ack on a trigger-less row is a no-op `200 {acked: 0}`. No third column — ack = both fields null is the whole state.
- **stats**: the additive top-level `prospective` segment `{pending, fired_24h}` (§7.7; the dream six keys untouched) — the "configured but nothing happens" triage.
- **Deferred**: cron recurrence (one-shot first; periodic items are the calendar's domain) and due-row retrieval weighting/top-pinning (the ranking-face "add signal" family carries a six-straight-negative record — retrieval stays untouched).

## 8. Governance (How It Is Governed)

Governance stacks on the write paths: the append-only events audit (§8.1), the two adjudication flows — conflict resolution and the agent proposal gate (by a human, or by the personal-library auto-review — §8.2, carried by the figure) — and the per-user export/erasure lifecycle (§8.3) — with §8.4 collecting the same stack into a memory-poisoning defense matrix.

![Governance flows: conflict adjudication and the proposal gate](images/governance-flows.svg)

### 8.1 Events Audit

The events table is append-only — with exactly two controlled mutations, the purge anonymization UPDATE (§8.3) and the tiered-retention whitelist DELETE (§7.8): dream passes, review actions, ACL changes, gate interceptions, user lifecycle and login events — all fully recorded (kind/actor/payload/at); consumed by `/api/stats` and the UI `/app/stats`, `/app/review`.

- The user face carries the twelve `user.*` kinds (enumerated with their payload keys in §4.3; tokens themselves never appear in any payload). **The failed-login audit posture**: a 401 answer to a request that *did* carry a token lands a `user.login_failed` audit event — throttled to at most one per token fingerprint per 5-min window (`payload {reason:"invalid_token", count, token_fingerprint}`; the fingerprint is sha256-prefix, never the token; repeats ride the `count` field, the live window total reads out in stats `auth.invalid_token_5m`) — brute-force *visibility* without brute-force event flood. Since the failed-login throttle landed, the same kind also carries one row per **checked wrong-password login** (`reason:"invalid_credentials"`, payload `{username, ip, face, blocked_by}` — §4.2), so no login face's wrong-credential answer is event-less any more; attempts refused by the throttle (429) leave no row. Deep inspection still belongs to the LDAP server (§4.2).
- **The status events**: `memories.approved` / `memories.invalidated` are emitted by `Lingtai::set_status` — whatever the caller (REST status face, the UI buttons, dream's conflict/arbitration flips), the audit row lands at that choke point with `{memory_id, reason, confidence}` — but not there alone: the dream passes append `memories.approved` directly when their products land active (encode / upgrade / profile / promote L1 and L2 / cross_check; a candidate that encode's write-time check holds pending lands `memories.added` instead — §7.4 — and a candidate whose body its write-time check corrected carries the verdict and the replaced draft on the `memories.approved` row — §7.4), and the capture Rewrite linkage in `ledger.rs` appends its own `memories.invalidated` row (`{machine, session, memory_ids, overflow}`, §5.1). The stats invalidation breakdown keys off the `actor` ("dream" vs human) and the reason's endorsement prefixes rather than separate event kinds. A rollback (the restore road for archived rows) lands its own kind instead — `memories.rolled_back` (`{memory_id, version_no, from_status, to_status}`, since 2026-12-23 written by the store's `rollback_memory` inside the rollback transaction — before that a bypass write by `Lingtai::rollback` after the commit); it lands neither `approved` nor `invalidated`, so the stats counts do not read a restore as a fresh approval.
- The two recorded exceptions: the purge path's anonymization rewrite (§8.3 — an UPDATE; idempotent, other kinds' payloads untouched) and the tiered-retention whitelist DELETE (§7.8 — only kinds listed in `[events_retention] retire_days`, with an `events.pruned` self-audit per productive kind); every other kind and every other path holds the append-only contract untouched.
- The tenth kind `user.purged` is the purge tombstone (§8.3); the eleventh/twelfth are `user.profile_updated` / `user.login_failed` (§4.3).
- **The audit browser's payload-value filter** (`GET /api/audit?payload=<key>=<value>`; the wire contract is docs/api.md §1.8) is built in the dialect IR (`query_ir::build_events_where` — one WHERE stack for the row query and the COUNT): the key is bound as a parameter (SQLite as the JSON path string `$.<key>`, PG as the `->` / `->>` key text) and never spliced into SQL; boolean and text are **type-sensitive JSON equality** — SQLite `json_type(…) = 'true' | 'false' | 'text'` (the string body via `json_extract`, all behind a `json_valid` CASE because SQLite's JSON functions raise on a malformed payload), PG `(payload -> key) = 'true'::jsonb` / `= to_jsonb(text)` — so the string `"true"` or the number `1` never match `true`, and a text never matches the spelling of a number or boolean; `null` is the text extraction reading NULL, which is JSON null, an absent key and a non-object payload alike on both backends (`!null` is its negation).

**The retired retrieval feedback line.** The retrieval feedback line — signal collection over REST and MCP, the search exposure log, and the dream feedback-quarantine pass — was retired on 2026-12-13; its three event kinds (`memory.feedback` / `memory.exposed` / `dream.feedback`) stay readable as history (the constants, kind-catalog entries, and audit-whitelist entries are kept) — see `docs/archive/specs/2026-12-13-occam-b-feedback-retire.md`.

### 8.2 Conflict Adjudication and the Proposal Flow

The figure carries the two flows; the text keeps the semantics and the boundaries.

**The conflict adjudication flow.**

- Sources: the queue's current producer is the on-write cross-check hook's new_suspect (`on_write_suspect`, old-left/new-right pair) — it sets the target(s) to conflict **and** appends a `conflicts.opened` audit event as the conflicts row lands. The `audit_unverifiable` kind (left = the memory id, right null) was landed by the audit pass until its retirement (2026-12-15) and, until its own 2026-12-13 retirement, by the feedback pass's quarantine (its `conflicts.opened` events carry the additive `trigger: "feedback"` marker); no producer remains for that kind, and the stock rows stay adjudicable under the current flow.
- The queue = `GET /api/conflicts` (owner-gated, with the explicit-other-owner 403 tightening); human adjudication is the terminal single point `Lingtai::resolve_conflict` (REST `POST /api/conflicts/{id}/resolve`), a four-branch state machine: two-sided confirm keeps one side (conflict→active restored) and archives the other through the version-chain snapshot (reason-signed, rollback-able); one-sided confirm restores the target; dismiss restores both present sides as a false positive; the row goes resolved/dismissed one-shot (re-adjudication 409).
- **The veto signature**: the other restore road — the status face flipping a conflict row back to active (`POST /{id}/status`) — is the human-veto channel for dream auto-invalidations: the review page signs it `reason = "veto:review"`, and the reason lands verbatim in the `memories.approved` event and the version-chain snapshot. The stats `invalidation.vetoed` counter scans exactly this prefix. No dream producer re-queues such a row any more — the `audit_unverifiable` kind has no producer (§7.3).
- Memory migration + row terminal state commit in one DAO transaction, the search index syncs per migrated row (conflict/archived immediately invisible to retrieval), and `conflicts.resolved` audits the terminal (warn-not-fail).
- The version chain is the safety net throughout — every abandon is a snapshot, every restore is a flip, nothing is ever deleted.

**The gated self-edit form (agents edit by proposal).**

- Approval reaches the same facade apply branch by two doors — human (`POST /{id}/status` / the UI status button, Admin gate unchanged) and automatic (personal-library edit / deprecate proposals under the auto-review policy, applied in the same call with actor `auto` — proposals on pinned targets are not auto-applied: human review only, §3.6) — where the Lingtai facade detects a proposal row and applies it in **one transaction** (edit: version-chain snapshot then full-content rewrite, then — once the transaction has committed — the audit event, the index sync and only then the re-embed, so a hung embedding endpoint delays neither of the first two — a rollback likewise leaves the re-embed for last, though it syncs the index before writing the audit event (since 2026-12-23); deprecate: target to conflict — "outdated but traceable"; the proposal row archives in the same transaction; rejection archives the proposal row only, the target untouched).
Three guards run inside that transaction before anything is written, in this order: the proposal row's version chain must carry no applied snapshot (the first guard — next sentence), the proposal row must share the target's scope (proposal rows are always created in the target's scope, so a cross-scope pointer is a forged row — approval rights are checked on the proposal row's scope, and a client-supplied pointer can only be a row forged before the write faces started rejecting reserved proposal pointers (`MemoryService::add` / `update`); the guard makes that scope the target's; a mismatch answers 422 — the remaining side effects of such a row are listed under known boundaries in §10), and an optional expected pin state must hold (`expected_target_pinned`, carried by all three Web UI approve entries [the detail page and the review page's per-row entry send the state re-read before the dialog; the review page's batch entry keeps proposals on a pinned target out of the batch and sends "unpinned" for the rest] and always "unpinned" for the auto-review — a mismatch answers 409 and leaves both rows untouched; with no key the behaviour is unchanged down to the returned row, the events and the rejection texts, while the SQL carries one always-true predicate). Since 2026-12-29 an optional expected proposal version sits in the same transaction before the pin check (`expected_proposal_version`: the caller states the newest version number on the proposal row's own chain as seen when confirming — what the reviewer saw is what gets applied; the transaction reads the chain's `MAX(version_no)` after taking the proposal row's lock and compares — a mismatch answers 409 and leaves both rows untouched, a negative value is `Invalid`, and with no key there is no comparison; it is judged after the pending check and the applied guard and before the pin check — when both preconditions fail the client gets the version 409; on PG the compared number is read after the proposal row's lock, so a snapshot committed by a transaction that held the proposal row is seen; the auto-review's apply carries no version). That first guard (since 2026-12-24) reads "applied" off the version chain: a proposal row whose chain carries the `"proposal applied"` snapshot is final and is not applied again whatever its status column says — it answers 422 right after the pointer check, before any target-side judgment; only rows that reached pending again before the rollback guard (2026-12-23) can meet it, and since that guard none are produced. The check takes no lock of its own: the only writer that can add an applied snapshot is another apply transaction, which archives the proposal row. On PG the apply transaction reads the proposal row once without a lock just to get the target id, then takes the target row `FOR UPDATE` (the first lock point — unchanged from before, when the snapshot step locked the target first and the archive step the proposal), then takes the proposal row `FOR UPDATE` and re-reads it: the pending check, the pointer re-check, the applied guard and the version comparison all use that locked copy, so two concurrent approvals serialise on the target row: the loser takes the target lock after the winner committed, then locks the proposal row, reads the archived row and is stopped at the pending check — the same text the archive step's zero-row branch gives (that branch stays as defence in depth; observed 20 of 20 without a holder too). Pinned three ways: a concurrent double-approve case (another session holds the target row until both transactions queue on it), a lock-point case (with the target row held by another session, the proposal row is still free to a `NOWAIT` locker) and a version-read-timing case (another session holds the proposal row with an uncommitted snapshot on its chain: the apply queues on the proposal row and answers 409 once released — reading the number before the proposal lock would let it through). A proposal row whose pointer changed between the unlocked read and the lock answers 422 (defensive — the write faces refuse reserved pointers). The lock order — target row, then proposal row — is the same as before and matches per-user purge's multi-row `DELETE`, which locks rows in heap order (the target row is inserted before its proposal row); it shares no cycle with the single-row locks of PATCH / propose / rollback, so no two applies both commit. Residual on the purge side: when heap order and id order disagree a cycle is still possible in theory — PG's deadlock detector aborts one side (500) and both sides can be retried; pre-existing, not introduced here. Rejection forms: a proposal row that is not pending, carries no pointer, was already applied, targets another scope or targets an archived row → `IllegalTransition` (422); a missing proposal or target row → `NotFound` (404; on PG a missing target is reported after the proposal-row checks — a lock on a missing row takes nothing, so the rejection order is the same on both backends); a failed pin or proposal-version precondition → `Stale` (409) — all of them leave both rows untouched. The concurrency guarantee assumes the database default isolation level `READ COMMITTED` — nothing in the repo pins it (every transaction is `pool.begin()` at the database default); under a stricter default a concurrent pin ends the apply's row-lock wait in 40001 → 500: fail-closed, not 409.
- At most one open proposal per target in the target's scope (edit/deprecate alike; since 2026-12-19 the mutex query and the 409's `existing_proposal_id` count only a pending proposal row that shares the target's scope — a cross-scope row — forged before the guards, or a legitimate one whose target was moved to another scope afterwards — neither holds the mutex nor is named). Since 2026-12-29, when the open row holding the mutex was already applied (a revived applied row), the 409 body also carries `existing_proposal_applied: true` and the `error` names the way out (archive that row in the review queue before proposing again) — the same sentence the MCP tools answer; the judgement is a service-layer single point and the store's mutex query is unchanged; audit events `memory.edit_proposed` / `memory.deprecate_proposed` / `memory.edit_applied` / `memory.deprecate_applied` record the proposal lifecycle without memory bodies; the two applied kinds also carry `target_pinned` (the target's pin state at apply time — `true` records that the target was pinned at apply time — never one of the two built-in automatic paths — it only comes from an approval made outside them; informed consent is a property of the request, not of the actor). Since 2026-12-21 the two applied kinds also carry `expected_target_pinned` (the informed-consent bit — the boolean the request carried, `null` when it carried no key) and `reason` (the caller's reason verbatim): additive keys that `/api/events` projects away and webhooks receive; the proposal row's archive snapshot lands with the reserved reason `"proposal applied"` (`lingtai_types::reasons::PROPOSAL_ROW_ARCHIVED` — the generic status path rejects a caller-supplied copy, and since 2026-12-29 the store's own snapshot entry rejects it too: only the apply transaction can write it, through the module-private unchecked kernel), which is what marks a proposal row as "applied"; since 2026-12-29 the `versions` DTO carries it as the structured key `proposal_applied` (computed server-side from the constant) and the Web UI reads that key instead of comparing the reason string.
- Trust boundary (declared): on the direct face, team/project-scope targets are proposable by the operator (the trusted-operator doctrine — the approval gate stays Admin); personal targets carry an owner self-check mirroring source_view.

### 8.3 Per-User Lifecycle: Export and Layered Erasure

`GET /api/users/{u}/export?format=jsonl|md` (super admin or the user themselves — a normal user is forced to `u == requester`, the owner hard gate; trusted states read by predicate) + `POST /api/users/{u}/purge` (super admin only; scope `memories` default / `full`) form the GDPR/offboarding face.

- Erasure is **layered** (the GDPR-mainstream form):
  - the personal data body is **physically deleted** (the `personal:<u>` subtree: memories + version chain + vectors + touching edges + the personal entity graph; the full tier adds transcripts + handoffs; the explicit cascade table order is single-sourced in `purge_ir.rs` — one FK-dependency-ordered list both backends loop, dialect placeholder differences resolved through the same `Dialect` as §2.1);
  - **shared assets survive** (project/team scopes stay even when user-authored — promoted content is a team asset);
  - the events audit stream is **never deleted by the purge, only anonymized** — `actor` and the whitelisted `user.*` payload usernames (the `username` of wrong-password `user.login_failed` rows included; rows of that kind without the key are skipped) rewrite to `human:purged:<sha256(username)[..8]>` (same person = same stamp, irreversible, distinguishable); on those whitelisted rows the `ip` key — the only `user.*` payload key carrying a client address — is deleted. The match is by **the username that was attempted**: purging user A touches the rows whose `username` is A, whoever sent them — an attacker's row that guessed A loses its address too, while a row that carries A's own address under a mistyped username (`aalice`) keeps it (the audit row records no account for the sender — its actor is `anonymous` — so there is nothing to match A's addresses by);
  - **embedded payload faces** (the §七-9 ruling, finalized 2026-12-31): on operator rows (the events-table `actor` = `human:<u>`) the embedded payload `$.actor` key rewrites to the same `human:purged:<sha8>` hash when its value is `human:<u>` (a value predicate — exact, kind-independent), and the embedded payload `$.reason` key rewrites to the fixed placeholder `"purged"` whenever present and not JSON-null. Free text cannot be hashed meaningfully (the text *is* the data), so reasons are **replaced, not hashed** — the GitHub-ghost / GitLab-redacted form: event structure stays stable, the audit reader sees that a reason existed and was erased. This covers the application events' caller-supplied reason (`memory.edit_applied` / `memory.deprecate_applied`, the n13 informed-consent audit keys), the status events' reason (`memories.approved` / `memories.invalidated`), and the server-side enum reasons on the whitelisted rows (`user.login_failed`'s `invalid_credentials`) — all are disposal records about the erased user, so the rule is uniform (key present → placeholder), with no per-kind enum/free-text classification that would drift as kinds grow. The same placeholder applies to the surviving shared-scope version chain's `reason` column (non-NULL rows only — an absent reason stays absent);
- This anonymization UPDATE is **the sole UPDATE face on the append-only events table** (the only other controlled mutation is §7.8's tiered-retention DELETE), recorded as such in §3.1/§8.1 (GDPR Art.30 makes the processing record an obligation — deleting audit would violate it). Surviving shared-scope version-chain actors are anonymized likewise, and their non-NULL `reason` column values take the `"purged"` placeholder (the n13 embedded-face ruling above).
- Both tiers also clear the user's **owner-keyed cache family**, not counted in the tombstone: the L0 summaries under the `gen_cache` prefix `l0:o=<u>:` (the table itself is retired — the delete statement stays for the residual rows of pre-retirement databases) and the per-owner `dream_state` keys (`enc:o:<u>` ∪ its `:t:<machine>:<session>` session sub-keys, `pf:o:<u>` / `lk:o:<u>` / `ent:o:<u>`). Global keys (the legacy `feedback_cursor` / `decay_cursor` cursors, the pre-migration leftovers) and the memory-id memo families (`ug:`/`nm:`/`mj:`/`pv:`/`gv:`) are left alone.
- A `user.purged` **tombstone** event lands in the same transaction (actor = the operating super admin; payload = scope + eleven counts + username_purged) — the erasure's own evidence.
- purge is idempotent (empty-set rerun = all-zero counts + one more tombstone) and **orthogonal to account deletion** (it never touches users/user_tokens rows — "reset" semantics; offboarding end state = purge + the existing `DELETE /api/users/{u}`; runbook in [docs/deployment.md](deployment.md) §6).
- Known boundary: pointers in surviving rows may dangle after a purge — the tolerance envelope is recorded in §10.

### 8.4 The Memory-Poisoning Defense Matrix

Memory poisoning — adversarial content entering the store through documents, scraped context, or agent sessions and later steering retrieval — is a recognized standalone attack surface for long-term agent memory; the industry's consensus defense directions are human-in-the-loop checkpoints, anomaly detection over memory writes, provenance verification, and cryptographic signing. LingTai's governance stack covers the first three in full and adds a fourth of its own; this subsection is the single map (each mechanism's semantics live in its home section).

| Defense direction (industry) | LingTai mechanism | Where |
|---|---|---|
| Human-in-the-loop checkpoints | The write gate: REST save / MCP `memory_add` land **pending** first (the auto-review policy of §7.3 aside — a confidence-gated machine approval, on by default in unauthenticated deployments, not a human one); agent self-edits ride the proposal gate. With the default-visible set Active-only, pending rows are invisible to retrieval — content that stays below the bar cannot leak through the read face before a human passes it; what is auto-approved is held by the three layers below. | §5.2, §7.3, §8.2 |
| Anomaly detection over writes | Encode's write-time check first adjudicates each candidate against its source transcript — contradictory with a correction swaps the corrected body in, contradictory without one holds the row **pending** (invisible until a human approves it; a held row skips what follows) — then, for the rows that passed, the on-write cross-check five-verdict adjudication: a new row contradicting better-trusted neighbors is `new_suspect`, landing **conflict** and entering `/app/review`, not the visible set. | §8.2, §7 |
| Provenance verification | Every distilled memory carries the pointer family back to its source (`lt:t:`/`lt:e:`); the events audit is append-only (who / which pipeline / when — purge anonymizes rather than removes); scope ACL filters rows at read time, and tenant identity is server-resolved from the token, never client-claimed. | §8.1, §7, §4.7 |
| Untrusted-source isolation (LingTai-specific) | The capture face's optional `untrusted` payload key: the row lands, reads, and keeps its `lt:t:` provenance exactly as normal — but the dream encode gate excludes `untrusted = 1` rows in SQL pushdown, so scraped/pasted external context can never enter the distilled layer. | §7.8 |
| Cryptographic signing | **Not implemented, by ruling** — a known boundary. The threat model does not support application-layer signing here: an attacker able to tamper with the store can equally exfiltrate or tamper with any signing key stored alongside it; the real remedy belongs to the external-key domain (KMS / full-disk encryption), the same ruling logic as encryption-at-rest (deployment §5). The events audit + version chain remain the tamper-*evidence* layer: any mutation is reconstructible and rollback-able. | this section (the ruling above) |

The composite claim is the defense: no single mechanism stands alone — pending gates keep unreviewed content invisible, cross-check marks it for human eyes, provenance keeps it attributable to a source, and the version chain keeps it reversible. An attacker must defeat four independent layers rather than one store.

## 9. Running and Operations (How It Runs)

### 9.1 Deployment Forms

Two serve forms plus the per-machine gateway (modes and ports in §2.3; the full matrix with provisioning and runbooks is [docs/deployment.md](deployment.md)): standalone `lingtai serve` on default SQLite; team serve on the PostgreSQL trio (fact tables + pgvector + pg_search BM25) with cluster roles — stateless `role=api` replicas ×N plus the single lock-holding `worker` (one scheduler holder per database); `lingtai local` as the per-machine MCP gateway.

![Deployment topologies](images/deployment-topologies.svg)

### 9.2 Backup

- serve runs a snapshot loop: periodic `Lingtai::snapshot()` into `<data_dir>/backups/`, then pruning beyond `keep` by timestamp-filename order (timestamp lexicographic = chronological); a failed round logs an error and the loop continues. The loop is a plain sleep loop of its own (the only scheduler not on the shared tick-loop skeleton), spawned only by scheduler-holding roles; each round snapshots first and then waits, so the first snapshot lands at startup; defaults `strategy = "snapshot"`, `interval_secs = 300` (clamped ≥1), `keep = 24` (clamped ≥1); the SQLite `.db` and PG `.dump` products rotate together in that directory.
- The PG team form backs up via pg_dump; secrets never enter logs or argv (DSNs, pg_dump — see [docs/deployment.md](deployment.md) §5).
- The on-disk search indexes (`<data_dir>/index/`, `<data_dir>/transcripts-index/`) are in no backup set: they are rebuildable caches opened through the no-fsync `CacheDirectory` (§2.4) — a restored database rebuilds them at its next open, and a restored data directory may carry them over or drop them.
- Restore, disaster recovery, and the automatic startup migrations are documented in [docs/deployment.md](deployment.md) §4.

### 9.3 Security Posture

**The redact pattern library (redact.rs, 14 patterns / 12 classes).**

Connection strings (postgres/mysql/redis etc. user:pass@), the password-assignment family (`password` / `passwd` / `pwd` only), Bearer, JWT (eyJ...), `sk-`, `AIza[0-9A-Za-z_-]{35}`, `AKIA...`, `gh*`/`github_pat_`/`glpat`, `xox[abprse]` (Slack), **scheme-less credential pairs** `user:pass@host`, **truncated PEM blocks** (BEGIN without END; line-length guard {1,4096}). Hits are replaced with the self-explaining marker `[REDACTED:<class>（此处原为敏感信息，已由系统脱敏移除）]` (§7.1) and counted.

**Known miss surface (declared in the README)**: generalized assignment keys, low-entropy tokens, split mutations, IPv6 userinfo; the conservative false-positive surface: `mailto:`, Windows paths `C:\Users\foo@bar.com`. The boundaries of static regexes are documented honestly — no false promises.

**Other hardening.**

- Secrets never enter logs/argv (pg_dump, DSNs — see [docs/deployment.md](deployment.md)); the LLM api_key enters only the client constructor.
- Model access settings saved from the Web UI (`/app/settings`) are sealed with AES-256-GCM before they reach the database, under a key derived (HKDF, domain-separated) from the `[security] secrets_key` master key; the read face returns only an `api_key_set` boolean and the last four characters, the audit payload carries slot names only, and the probe endpoint never persists. The overrides apply at startup and then hot-reload on every save (the running retrieval / generation / write-path / dream / ingest client slots are rebuilt in place; a client that fails to build degrades to capability-off with a single warn). Hot reload is per process — a save refreshes only the process that handled it — so every serve process, api replicas and the worker alike, also runs a 30 s propagation tick that re-reads the stored ciphertext and rebuilds its own slots only when it changed — **back the key file up with the database** ([docs/deployment.md](deployment.md) §4).
- Per-user rate limiting: `[server] rate_limit_per_min > 0` mounts a 60s fixed-window counter keyed by **token fingerprint** (first 16 hex of sha256(token); extraction shares the auth three channels, no identity-table resolution; super-admin not exempt) as one middleware layer over `/api/*` + `/mcp`.
  - Over-quota answers HTTP 429 + `Retry-After` + `X-RateLimit-Limit`/`X-RateLimit-Remaining` (transport-level guard, MCP wire unchanged); default 0 = not mounted (zero drift); token-less requests pass through uncounted.
  - Key in [docs/configuration.md](configuration.md) §1.
- Anonymous rate limiting: `[server] rate_limit_anon_per_min > 0` (default 0 = off) mounts a second 60s fixed-window counter keyed by **client IP** (IPv6 counted per /64), layered outside the auth middleware and covering only the programmatic prefixes `/api` / `/mcp` / `/oauth` / `/.well-known` — credential-less requests are stopped before authentication (the brute-force face the per-token counter never sees); requests carrying a credential pass through to the per-token counter, UI static assets / `/login` / `/metrics` are not covered, and a missing peer address fails open. 429s here accumulate in stats `auth.anon_throttled`. The client IP is the TCP peer unless `[server] trusted_proxies` lists the proxy's network — then the first non-trusted `X-Forwarded-For` entry from the right, every header line read as one (the list is empty by default, so a direct client can never pick its own key).
- Failed-login throttle (§4.2): wrong-password logins are counted per account and per client address over a sliding window (`[auth.ldap] login_*`, defaults 10 / 30 in 15 minutes, on once `[auth.ldap]` is configured); over a threshold the login answers 429 without an LDAP call, and every checked failure lands a `user.login_failed` event. The client address uses the same `trusted_proxies` rule as the anonymous limiter.
- The LLM-input-side redact of L0/dream is the sole defense line of the ledger chain (L0 metadata machine/session_id/agent is not filtered — the same gauge as dream, non-credential class).
- rmcp 3.12's streamable-http entry ships a **Host-header DNS rebinding guard** (default allow-list = loopback only, non-loopback Host → 403); serve assembly **disables it** (`disable_allowed_hosts()`, a zero-drift ruling — serve binds 0.0.0.0 behind reverse proxies/container networks, and pre-upgrade behavior was Host-independent); a deployment wanting the tighter posture re-enables `allowed_hosts` in code (no config key). The difference and the tightening path are recorded in [docs/deployment.md](deployment.md) §5.7.
- UI dynamic text is escaped at every client-side interpolation (the static workbench). The server renders no HTML; the OAuth consent page renders the client name — writable by anyone through the open registration surface — as DOM text only, and never builds the submit form unless the server has re-validated the request. SQL is parameterized throughout (including the time-filter boundary-normalized strings).
- transcripts raw text is not redacted; tenant isolation (the owner gate + the handoff-note narrow-release invariant owner==from_user) is its security boundary. The **manual write faces are not redacted either**: redact acts only on the dream LLM pipeline, L0, and the ingest splitter — REST save / `memory_add` / PATCH / upsert-by-source bodies land verbatim.
- **The session-end hook's delivery path** (since 2026-12-13, [docs/integrations.md](integrations.md) §3.1): the hook only registers — a pending record is a pointer to the session file and carries no session text, identity or credentials; a process detached from the hook delivers through ingest segmentation, so it **passes the credential Redactor, is segmented and carries `at`** (it used to post the raw JSONL file whole — the only capture face that bypassed the Redactor). The pending queue `~/.lingtai/spool/` lives in the user's home directory, readable by its owner only (directories 0700, files 0600; the background drainer appends its log to `spool/drain.txt`, owner-only as well and truncated first when it exceeds 256 KiB); the drainer reaches serve over REST `POST /api/capture` (`LINGTAI_URL` / `LINGTAI_TOKEN` / the client config) and never touches storage directly; when a legacy outbox file is moved to `failed/` the session text in its payload is replaced by a placeholder, and an unreadable record leaves only its file name and the reason; an auth failure (401 / 403) moves nothing — the round ends and the records stay queued. A record being delivered is claimed by an atomic rename into `claim/`, the delivery works from the copy it actually claimed and only ever touches that copy; tightening permissions is best-effort (a filesystem without permission bits does not break registration); with `[llm.vision]` configured the raw images land under `~/.lingtai/imgraw/`, tightened to owner-only where the filesystem allows (best-effort as well), with no automatic pruning. Legacy: the bare-session-id rows written by whole-file uploads before 2026-12-13 are still in the database (unredacted); how to clean them up is awaiting a ruling (the [audit ledger](specs/2026-12-12-code-audit-fixes.md), §十二).

### 9.4 Observability (`/metrics`)

The serve process exposes runtime metrics as a Prometheus text endpoint — `GET /metrics`, gated by `[server] metrics_enabled` (default true; `false` skips the global recorder install and the handler answers 404 — the route itself stays mounted; with authentication on the endpoint is auth-gated like any `/api` face). Implementation is the `metrics` + `metrics-exporter-prometheus` crate pair (the standard Rust pull-export path; OTel is the traces/logs direction and is not blocked: the exposition stays the Prometheus wire this stack scrapes). The push-gateway future is never started — the recorder installs via `build_recorder()` with a self-managed upkeep task, so the process binds no extra port (no 9299 exporter, no multi-process conflicts in test matrices).

Metric families (all process-lifetime counters/histograms; scrape-side `rate()` handles restart resets):

- `lingtai_http_requests_total` (`method`/`route`/`status`) + `lingtai_http_request_duration_seconds` (`route`) — the outermost middleware observes every response including 401/404; the `route` label is the **route template** (`/api/memories/{id}`), never a concrete id (cardinality guard; unmatched/fallback reads `unmatched`);
- `lingtai_dream_llm_tokens_total` (`pass`/`direction`) — prompt/completion token tally per pass, recorded at the `complete_metered` call sites (all dream passes + `cross_check` + the write-time check (`pass="check"`); `l0` and `query_rewrite` self-record through `complete_with_usage`). Four sites call the unmetered `complete` and are not in this family: encode's parse-retry call, the write-surface extractor, the confidence judge, and the model-settings probe;
- `lingtai_dream_pass_duration_seconds` (`pass`) — per-pass wall time in the dream scheduler loop;
- `lingtai_search_duration_seconds` — the hybrid retrieval inner path;
- `lingtai_scheduler_ticks_total` (`scheduler`) — the shared tick-loop skeleton (`spawn_tick_loop`) counts each scheduler's wake;
- `lingtai_dream_wake_rounds_total` — dream rounds started because a compaction-boundary capture set the `wk:dream` wake marker; such rounds also count in `lingtai_scheduler_ticks_total{scheduler="dream"}`;
- `lingtai_webhook_deliveries_total` (`result`) — delivery outcomes `ok`/`retry`/`skip`/`disable`.

The structured (dimensionless) totals for `/api/stats` come from `LlmMeter`, an in-process AtomicU64 ledger whose sole write point is `complete_with_usage` — the macro face (dimensioned, `/metrics`) and the snapshot face (dimensionless, `llm_usage` with `approximate`/`reset` declarations) complement each other; neither lands in events/DB.

**Dream output telemetry gate (`[monitor]`)**: an independent scheduler consuming the events table (not a metric family; default on, `scan_secs = 600` clamped ≥60 — `enabled = false` or `scan_secs = 0` means the loop is not spawned): each tick evaluates recent `dream.encode` events against three fixed-threshold rules — the per-owner zero-yield streak (`scanned>0 && created==0 && dup<scanned`; the M106 signature where the LLM "succeeds" with empty output), a global EWMA of the encode llm-error ratio (`skipped_llm_error / transcripts_scanned`) and a global EWMA of the write-time check's failure ratio (`check_errors / (check_checked + check_errors)` — rounds with no candidates, the check switched off, or events from before the check contribute no sample; rule id `encode_check_error_ewma`), the two EWMA rules sharing a window of the 20 most recent sampled events (events that contribute no sample take no slot), min sample 3 and the `error_ratio_max` ceiling — appending `monitor.alert` events (actor `monitor`) with a 24h per-(rule, owner) cooldown; silent in steady state; webhook subscribers receive alerts through the existing kind matching (empty kinds or `monitor.*`). Deliberately not a `/metrics` family nor a stats segment: an alert is an audit fact (events-table replay), not a counter. Keys and defaults in [configuration.md](configuration.md) §17.

## 10. Known Boundaries and Long-Term Roadmap

**Known boundaries** (each locked by tests or documentation; changes must clear the corresponding threshold):

- **Retrieval and ranking**: over-fetch truncation semantics (§6.1 — under extreme score ties, in-window items may still be truncated); the sub-µs time sliding window (§6.3); other reranker shapes are not in the pipeline (the tei/cohere dual forms are in); the redact miss surface (§9.3).
- **the write-time check's judge endpoint** (§7.4): the breaker bounds failed calls only — a slow-but-healthy judge stretches an encode round by up to `candidates × 60 s` — the judge client's default, adjustable with `[llm.chat_small] timeout_secs` (no dedicated timeout or per-round budget yet); recall is limited (of five calibration-judged bad memories the first pass caught one); a held row's verdict is on its `memories.added` event, not yet on the review page; a held prospective row keeps its `trigger_at` and fires only after approval. The trace keys carry text (a corrected row's replaced draft and the verdict's reason): `/api/events` projects them out (id keys only), `/api/audit` and webhook deliveries see the full payload, and like `memory.due`'s body they are not cleaned up by per-user erasure.
- **compaction wake** (§7.1): a compaction registration whose images are not fully described (only with `[llm.vision]` configured and the image model failing or timing out) is not delivered — the session-end capture takes over as usual — and the skip leaves no trace (it lands in neither `failed/` nor `lingtai doctor` output); a registration overwrites any earlier pending record of the same session file, so a compaction still undelivered when its session ends is superseded by the plain session-end registration and that stretch waits for the next timer round (or `lingtai session ingest`); encode handles at most 20 segments per owner per round (`ENCODE_BATCH`), so a long session's remainder waits for a later round; a capture that lands inside a running round is probed only once that round ends; the guard only covers the placeholder → description direction (a compaction captured with descriptions and a session end that finds the image cache gone and describes differently is still classified as a rewrite — the pre-existing edge in [integrations.md](integrations.md) §3.1).
- **transcripts tenant isolation**:
  - **default_user name collision** — when configured to a named owner's same-name value, both land in `personal:alice`; profile reverse-derivation always takes default; the profile's single key is later-write-overwrites (the version chain keeps the trail, rollback-able);
  - **the shared `default` capture tenant** — the MCP capture face is retired: capture reaches serve over REST `POST /api/capture` (the serve-side ingest scheduler enters the same facade method in-process), and the owner is resolved from the presented credential: unauthenticated and single-token deployments keep landing every capture in `default` (only a privileged request — super-admin or the no-auth trust state — may declare another `owner`), so their rewrite linkage hits across ledgers at full breadth (the collision surface = the no-auth / single-token face).
- **docs ingestion orphan cleanup** (serve scheduler only; semantics in [docs/integrations.md](integrations.md) §5.4): the diff domain is restricted to roots successfully scanned this round — a root removed from config, a scan failure, or the root directory itself being absent (mount flap / network drive / wholesale deletion are indistinguishable) are all missing observations, not vanished files (no cleanup; prevents "disabling docs scanning wipes all transcripts" and a wholesale tombstone that would renew every row id and dangle existing `lt:t:` pointers); pre-upgrade watermarks without the session list are skipped until that file is re-ingested once (abs → session_id is not reversible); the retention block's two exemptions do not apply — the trigger is source-of-truth disappearance, not retention expiry (derived memories stay; `lt:t:` pointer consumers get the purged placeholder). Tombstoned segments leave the index in the same step (vector row + index document, through the facade's `tombstone_transcript_sessions`) — a tombstone without the index linkage left deleted documents occupying both roads of the transcript channel.
- **pg_search mode**:
  - TopK two-column (score,id) push-down is unsupported at 0.27.0 (tiebreak on the Rust side); pdb.jieba treats spaces as tokens (the query side must use pre-tokenized arrays — internalized);
  - paradedb allows a single bm25 index per table (adding columns requires DROP+CREATE); the extversion ≥ 0.25 generational gate;
  - first-connect bootstrap (`CREATE EXTENSION` plus migration on a fresh database) is serialized behind a database-level advisory lock since 2026-12-11 — three containers booting against a fresh database no longer have losing starters, and AGE graph creation takes the same lock ([deployment.md](deployment.md) §4.3, the bootstrap lock); what remains is the concurrent self-heal rebuild window on a database already at the current version (a DBA drops an object, several instances restart at once), fail-closed and retryable;
  - cross-backend BM25 scores/ordering are not bit-comparable (the set-level criterion — tantivy's title×2 boost / pdb.jieba's subword recall surface (search_mode keeps sub-words) / no snippet highlighting, three differences). Case is not a difference: both sides fold case (§2.4; the 2026-12-14 before/after readings in [testing.md](testing.md) §2.7).
- **On-disk search indexes (the tantivy form — the SQLite pipeline and the PG tantivy escape hatch)**:
  - they are not fsync'd (§2.4), so a hard power loss can leave the directory incomplete; every shape probed recovers at startup (the ten-shape table is in [testing.md](testing.md) §2.8). One residue: files tantivy no longer tracks are never swept — segment files whose managed-file list `.managed.json` was lost while they and `meta.json` survived, and the dot-prefixed temp files a crash can leave mid-replacement. They are referenced by nothing and cost disk only; the segment files go at the next wipe-and-retry, the temp files are skipped by name (a collision moves on to the next name). A journalled filesystem is not expected to produce the lost-list shape (inference);
  - when an index already exists its on-disk schema is reused as-is: field names are validated (a missing field fails the open and triggers the wipe-and-retry), field options are not — a future schema change that alters options without renaming fields would keep the old on-disk schema until the directory is wiped;
  - the write-path gain was measured on macOS only, where `F_FULLFSYNC` dominates the cost; Linux and Windows were not measured.
- **Memory-edge graph (retired)**: the `memory_edges` table and its rows stay in existing databases, unwritten — nothing reads them (purge and compliance deletes still clear them, `PurgeCounts.edges` stays as a key, possibly always 0 or the legacy count). Dropping the table together with its purge / compliance delete statements is a recorded debt for the next schema version.
- **As-of reads**:
  - `last_accessed_at` is excluded from as-of semantics (not chained — the snapshot value is incidental, returned as-is);
  - clock rollback can put the chain's `at` out of step with version_no (no in-DB guard — as-of treats `at` as the authoritative order); system-time only, not business-time (the Graphiti alignment paragraph in §3.3).
- **forged proposal rows that predate the write-face guards**: until 2026-12-19 the write faces accepted a client-supplied `sources` entry starting with `lt:edit:` / `lt:deprecate:`, so a row pointing at any id could be created in any scope the caller could write to. Those rows stay in the ledger untouched (no data migration, no bulk rejection): they cannot rewrite another scope's memory — the apply transaction's same-scope guard answers 422 — and since the same day their read paths are scope-bound too. The one-open-proposal mutex and the 409's `existing_proposal_id` count only a pending proposal row in the target's scope, so a cross-scope row no longer blocks legitimate proposals on its target; the `proposal_target_pinned` backfill (single GET and list alike) reads `false` when the target row is not in the proposal row's scope, so the one bit about someone else's row no longer leaks. The one effect left is that a pending forged row sits in its owner's review queue — the queue is that row's own list, and the admin of its scope archives it to clear it; a forged row created active through upsert (upsert-by-source lands active by default) holds no mutex and stays searchable like any of its owner's rows. An inspection pass over the stock is not built (follow-up list).
- **stock `lt:` pointer rows outside the proposal surface: consumers bind pointers to the owner's ledger; two faces are left** (updated 2026-12-19, the consumer scope-binding batch): since 2026-12-19 the write faces reject every entry starting with `lt:` — the whole namespace, a bare prefix, an unknown family and a nested prefix included; save, `memory_add` in both forms and upsert-by-source, each at its client entry — while the domain choke point (`MemoryService::add` / `update`) keeps guarding the proposal families only, because the dream passes land the other families through it. A client can therefore no longer forge a row of the other families (`lt:t:`, `lt:e:`, `lt:promote:`, `lt:generalize:`, `lt:profile:` …); rows forged before that day stay in the ledger, and the dream / compliance consumers now bind each pointer to the carrying row's ledger, the way the encode dedup always has: the upgrade pass's `reconcile_archived` archives an `lt:e:` target only when the carrying row has the target's scope (a cross-scope pointer is skipped at debug level — stock rows recur every round); the upgrade eligibility dedup counts `lt:e:` references from the pointed memory's own scope only, so a pointer in another ledger no longer masks upgrade; the promote / generalize pointer guard counts pointer rows only in the target ledger (`project:<slug>`, or the mapped team), so a forged row in another ledger no longer suppresses promotion and a remapped team regains generalization; the profile pass probes its own ledger only (a row carrying the key in another ledger is neither taken as the anchor nor updated), takes the first non-archived row, and leaves an archived profile entry alone — `skipped_archived`, watermark advanced, no induction call, no abort at a single `?` — except the narrow window of an entry archived while the induction call is in flight, which still aborts that round once (see the profile pass above); the transcript retention "referenced" exemption is an element-level exact match on both backends (the element must start with `lt:t:` and name the transcript id or hold `:<session_id>:`), which closes SQLite's two live bypasses — a source without the `lt:t:` prefix, an `LT:t:` case variant — together with LIKE wildcard readings of `_` / `%`. `source_view`'s read-back for the memory pointer families no longer touches the pointed row ahead of the read check (since 2026-12-19 the direct form reads back quietly and the tool layer judges each entry on its own `scope` first; the gateway form is covered by the REST single-row GET's change). What changed for stock rows since 2026-12-20: the retention exemption is bound to the transcript's owner (§7.8) — an active row in another ledger whose `lt:t:` element names that transcript's id or holds its `:<session_id>:` segment no longer keeps it past retention (it used to, reachable only through a stock forged row carrying the target's transcript id or session id); and the stock rows themselves are neither cleaned nor rejected — inspection and bulk disposition await the repository owner's ruling. Pre-existing.
- **`source_view` drill-down recency narrows for two identities**: since 2026-12-19 the direct form's read-back of the memory pointer family is a quiet read, and a super-admin's or a no-identity session's drill-down no longer touches the pointed row's `last_accessed_at` (it used to — those sessions skip the tool layer's per-entry check and so no longer read the pointed row aloud at all). A normal user's permitted drill-down still counts as one access on the pointed row; the gateway form is unchanged (its read-back goes through REST `GET /api/memories/{id}`). A read side effect only, recorded as it is.
- **the tool layer and the REST write faces judge before they read** (updated 2026-12-19, the authorize-before-side-effects batch): `ensure_identity_row` (the by-id precheck of `source_view` / `memory_edit` / `memory_deprecate` / `reminder_ack`), `memory_get` and the direct form's proposal gate (`gated_target`) take the row through the backend contract's quiet read — `MemoryBackend::get_quiet`: direct form `get_memory_quiet`, gateway form the REST quiet read `GET /api/memories/{id}?quiet=true` (authorization stays on serve with the same order; since 2026-12-30 — it used to delegate to `get`, the default aloud read, so a denied request touched the row; an old serve ignores the parameter and reads aloud as before) — judge the role on the row's scope, and only then read aloud; REST `PATCH /api/memories/{id}` and the two proposal routes share one gate, `row_for_write`, with the same order and a re-judge on the scope the aloud read returns. A denied request touches no row's `last_accessed_at`; a permitted read or edit still counts as one access. `reminder_ack` on the direct form no longer touches its target (it used to through the precheck — it now matches the REST ack).
- **what feeds `last_accessed_at`** (since 2026-12-19): three kinds of access — search hits (the engine's asynchronous `touch_accessed` — best effort: a failed write-back only warns; on graceful shutdown serve waits up to 2 s for in-flight write-backs after draining HTTP — only when the drain succeeded, a drain timeout skips the wait (`SearchEngine::wait_touches`, a timeout only warns; since 2026-12-30), and whatever is still in flight after that is dropped with the process — the scheduler and backup loops' in-flight rounds are still dropped with the process exit; the per-hit row fetch that fills the DTOs is one quiet-read choke point on both search faces — REST `/api/search` since 2026-12-20 (`hit_rows`) and the direct form's `memory_search` since 2026-12-20 (`hit_dtos`) — so on both a hit row's access time comes from the hit write-back alone, best effort on both faces since then (the direct form used to write it synchronously on request)); a permitted single-row read (the REST single-row GET's default branch, MCP `memory_get`, `source_view` on the holding row and the permitted pointed rows); a permitted edit taking its row (REST PATCH and the two proposal routes, MCP `memory_edit` / `memory_deprecate`). Everything else is quiet: status / ack / versions / rollback, re-embedding (inline and backfill), the review queue's side snapshots, the dream cross-check's neighbor fetch and the graph hits' source-status lookup — the last four used to read aloud, so a row written with an inline re-embed (REST save and MCP `memory_add` included) was born with a recency boost and one backfill run flattened the real access history. A row therefore carries no access time from its birth — and since 2026-12-20 that no longer costs it ranking weight: the recency anchor reads `occurred_at` alone since 2026-12-31 (a row without one reads back as `created_at`), so a newly written row starts with the strongest recency term and ages from its event time, with or without an inline re-embed — and a hit write-back no longer re-anchors it (the feedback loop §2.15 exposed is closed by construction; the four-arm confirmation is testing §2.19). The A/B that settled this, and the feedback loop it exposed (in the old semantics a row carried no boost until first hit, so a row hit once kept a ×1.1 lead over rows not yet hit), are in [testing.md](testing.md) §2.15 and `docs/specs/2026-12-20-recency-creation-anchor.md` §六 / §七. Two edges stand: a row moved to another scope between the quiet and the aloud read is re-judged on the scope the aloud read returns — in `memory_get`, `row_for_write`, the direct form's `gated_target` (operator gate only: its facade carries no operator guard of its own, so the gate is the only operator check on that path, and the writer role there is judged on the quiet read's scope only) and `source_view`'s holding row; when that re-judge denies, the row has been touched once — accepted — and a `source_view` drill-down read failure degrades to a warning instead of failing the call (a failed row does not stop the rows after it; the log does not claim whether that row was touched).
- **Failed-login throttle** (§4.2):
  - the counters live in process memory — a restart clears them and each api replica keeps its own window (a global cap belongs at the reverse proxy / gateway);
  - the account dimension can be provoked by anyone who knows a username (lockout-DoS) — set `login_max_failures_per_account = 0` to trade it away for availability;
  - behind a reverse proxy the address dimension needs `[server] trusted_proxies`, otherwise every client shares the proxy's window;
  - IPv6 is counted per /64 in both limiters (an end host normally holds a whole /64 — per-address counting would limit nothing), so the devices behind one /64 — a home or small office, a container network addressed per segment, every client of one Teredo server — share one window: a misconfigured agent in the prefix fills it and the others wait, and the same grouping applies to the anonymous limiter's `rate_limit_anon_per_min`. Where that bites, raise `login_max_failures_per_ip` or enforce by exact address at the gateway;
  - a sliding window caps the rate, not the total — an account stays open to guesswork at threshold-per-window indefinitely, with no cumulative cap (NIST SP 800-63B-4 asks for no more than 100 consecutive failures on one account before the authenticator is disabled). Ruled on 2026-12-14 as not done: of the products compared when the defaults were set (GitLab, Grafana, Keycloak, Vault, Nextcloud), none keeps a cross-window cumulative counter by default — each locks for a time or makes the attacker wait — and a permanent lockout (django-axes' default, NIST's requirement) needs a recovery flow LingTai does not have — revisit when one is built;
  - refused attempts leave no audit row and no stats counter — the trace is in the log only: one WARN line on the 1st refusal of each block and then on each order of magnitude (10, 100, 1000 …), DEBUG otherwise, carrying account, address, the blocking dimensions and the running count. REST 429s still show in `/metrics` by route and status; the form face answers 303 and is not separable there. A deployment that must review lockout events (OWASP asks for it) alerts on the log — match the structured fields (`refused`, `account_threshold`, `ip_threshold`) and the target `lingtai_identity::login`, not the message text (log lines are not localized and are not a contract surface — today most are Chinese with some English);
  - every checked failure is one audit row, so the volume scales with the number of source addresses (at the defaults at most 120 rows per address per hour) — a long-exposed deployment can put `"user.login_failed"` in `[events_retention] retire_days` (§7.8);
  - server logs are outside the purge too: the failed-login throttle's WARN lines carry the attempted username and the client address, so log retention is the deployment's call.
- **Entity graph**:
  - entity merging is the §7 three-level same-judgment (canonical exact → alias exact → conservative batched LLM disambiguation; aliases landed in entity_aliases, canonical names never rewritten);
  - disambiguation mis-merges have a **manual correction surface**: the REST entities-admin four (`/api/entities` listing/detail + alias link/unlink, Reader read / Writer link / Admin unlink, audited `entities.alias_linked`/`entities.alias_unlinked`) repair the alias table only — entity-ontology deletion and cross-entity merge stay out of scope (ledger-fact principle; the mis-merge's original `dream.entity` event and counter trail are history, not rewritten); disambiguation quality still rides on the LLM's conservative gauge (the `ea:` memo dampens flapping);
  - a manual unlink is **not sticky** — it only deletes the alias row (no veto memo is written), so when the same name reappears in newly extracted memories the next dream round's same-judgment may link it again; alias/canonical disjointness is likewise validated only on the alias-link write side (a new canonical entity may still take an existing alias's name);
  - listing is whole-set per scope: a ranged listing contract is deferred until one scope actually holds >10k entities, and a cross-scope aggregate listing is not done (single-scope exact, the `/api/graph/entities` gauge);
  - the `ea:` memo's hit rate decays as the entity set grows (content-addressed over the pending-names × full-canonical set — a growing canonical set changes the hash, so re-judgment after new entities arrive is the natural behavior, not a bug);
  - aliases accumulate only while the entity pass is enabled (default false); query-side entity recognition remains keyword/normalized-name substring matching over canonical ∪ aliases (LLM extraction of query entities deferred);
  - the entity graph does not enter retrieval ranking (graph_hits is an independent context block — form discipline); the AGE / Neo4j query projections of the memory-edge graph were retired on 2026-12-14 (the entity graph stays on the relational tables, §2.4);
  - acceptance gate: human-reviewed entity accuracy ≥80% to start.
- **Handoff notes**: notification passivity — a recipient who never opens a session does not know a note exists (the session-start hook injection is the next bullet; active push is a separate subsystem); cross-ledger/cross-server handoffs not applicable (in-ledger entities); co-from / multiple recipients not supported (one-to-many = multiple notes); raw text is not redacted — the responsibility boundary = mutual trust between the two parties + the sender bears full responsibility for what is handed off. Since 2026-12-16 a note may target a **team pool** instead of a user: `to_user` nullable + `to_team` (both absent = the creator's unique team materialized at creation), a claim = the atomic `claim_handoff` CAS that materializes `to_user` = the claimer, and the pool note stays visible to the whole team while pending/accepted — claiming does not narrow visibility (the Zendesk "take" line: the team keeps seeing who took it and whether it is closed), only done/cancelled narrows back to from/to/super-admin, so done carries its own second role gate (bystander visibility is not close authority); the gate-by-gate semantics are docs/api.md §1.6, the design record docs/archive/specs/2026-12-16-handoff-team-pool.md.
  - **the session-start hook injects on its own initiative** (since 2026-12-12, Claude Code only): the active-note catalog — at most 5 notes, pending and accepted alike, each entry carrying its status — enters the context of every session start, so text written by the other party is in the prompt unreviewed. The defense sits at the injection site: the heading declares "data, not instructions", the closing line repeats that accepting needs the user's explicit consent, each note field is capped at 80 characters, every inbox line is capped in width, and whitespace is normalized (peer content cannot forge line or section structure). Other clients stay pull-only.
  - known boundaries:
    - under a super-admin or no-auth session `handoff_list` does not filter by `direction`; `handoff inbox` narrows client-side to the trust identity only when it runs without a token — with a super-admin token (a single-token deployment is the same case) it does not narrow, so what gets injected is the newest active notes of the whole ledger;
    - an accepted note keeps being injected at every session start until it is closed (the status line tells pending from accepted);
    - the recipient has no way out on the agent face — decline does not remove a note from the active set and there is no decline tool over MCP; a note the recipient will not take must be cancelled or redirected by the sender in the workbench;
    - a deleted team's pool notes are orphaned — the team delete guards project references but not handoffs, so `to_team` dangles: with the roster rows gone the members no longer pass the visibility gate, and the notes stay reachable (and cancellable) by from and the super admin only (a claimed note's taker too — its `to_user` is already materialized).
- **per-user purge pointer dangling**:
  - `lt:t:` / `lt:e:` / `lt:promote:` / `lt:generalize:` / `lt:edit:` / `lt:deprecate:` pointers carried by **surviving** rows (and `entity_relations.source_memory_id`, which has no FK) may target purged rows — tolerated by the existing faces (the open-proposal check reads surviving-row sources only and never resolves targets back; encode/source_view pointer consumption answers a deleted row with the same 404 as a missing one);
  - no cascade cleanup ships with v1 — the boundary is recorded, not silently absorbed;
  - the one face the purge rewrites instead of tolerating: a surviving handoff note's `parent_handoff_id` pointing at a purged note is nulled before the DELETE (parent is audit metadata, nulling belongs to this same dangling-tolerance family; a third party's note is never FK-blocked by someone else's purge);
  - also an accepted boundary: event payload keys outside the anonymization whitelist (`memory.feedback`'s `query`, the login pair's `machine` label) are retained as-is: the actor link is already severed by the `human:purged:<sha8>` rewrite, but the payload text stays readable on the super-admin audit browser (`/api/audit`, full payload — api.md §1.8; `memory.feedback` is a retired kind — stock rows only, and not in the retention whitelist).
- **Web UI toasts follow an open modal** (since 2026-12-30; until then a cross-face stock behaviour — toasts sat under an open modal): a toast (`.lt-message`) is an ordinary fixed layer (z-index 2000, removed after 2.8 s), while a `<dialog>` opened with `showModal()` is in the top layer, so a toast host under `body` was dimmed under the backdrop and faded before the modal closed. Now `message()` places the host under the open modal (`dialog[open]`, else `body`); `openModal` and the command palette move an existing host into the dialog right after `showModal()`; and a capture-phase `close` listener on `document` moves it back (a closed dialog is `display: none` — left inside, the toast would vanish with the modal). Inside a `<dialog>` without transform / filter the fixed host still positions against the viewport and is not clipped by `.lt-modal-body`'s overflow (measured in the browser-level suites: the toast's centre hit-tests to itself, not to the backdrop). A flow that must tell the user something across a confirm still puts it in the confirm body (since 2026-12-21 the review page's batch approve does so for selected rows that no longer exist) — a toast fades in 2.8 s while a confirm may stay open longer.
- **Stock edges of the review page's batch approve** (three were measured by the 2026-12-21 whole-branch final review; former edge (1) — no in-progress state while submitting, re-submittable — was closed on 2026-12-30: after the confirm the batch bar shows "submitting batch k/n", both batch buttons are disabled and the batch entry is single-flight; the check / submit progress is announced to screen readers by a persistent live region under `body` (`.lt-live`, `role="status"` + `aria-live="polite"`) — whether a real screen reader speaks has not been measured, the browser-level suite checks DOM structure only; the selected rows are chunked client-side by the server's per-request limit of 100 and submitted in order, each chunk carrying only its own proposals' version-precondition entries, and a chunk whose request itself fails stops the run — chunks already submitted are booked and reported as usual, unsent rows stay selected; the pre-batch re-read of off-page selected rows is capped at 6 in flight): (2) the re-read of selected rows that are not on the current page, done before the batch, used to go through the loud path of `GET /api/memories/{id}` — excluded pinned-target proposals and rows not sent after the check also got their `last_accessed_at` refreshed (**closed**: since 2026-12-30 `GET /api/memories/{id}?quiet=true` is the "quiet + backfill" read, and the review page's pre-batch re-read and both pre-confirm re-reads of a live proposal row use it, so this is no longer an edge); (3) the re-read had no default timeout (`api.js` had no AbortController — a cross-face stock behaviour; closed 2026-12-30 — reads get a 30 s default timeout, writes none by design, see the shared page-loading helper bullet). The fixes and where each went are in `docs/specs/2026-12-21-review-batch-edges.md` §7 items 9–11.
- **Write-face / export micro-boundaries**:
  - PATCH's `expires_at` can only set a value or keep the old one — there is no explicit clear (back to permanent) channel;
  - the CLI `lingtai memory export` directory tree maps only `personal:` / `team:` scopes (`personal/<u>/…`, `team/<name>/…`); `project:*` and any other scope form are skipped with a warn, not exported;
- **the PG event write-order lock domain** (established by the 2026-12-23 rollback-audit-in-transaction batch's whole-branch final review, by reading the code; recorded — the purge-outside-the-lock and unbounded-fire/ack-wait gaps closed since 2026-12-29): the write-order lock is **one per `PgStore` instance** (`connect` creates one, `Clone` shares it) — a serve process builds exactly one instance (`open_lingtai` in `crates/lingtai-server/src/storage.rs` picks one of the two connect forms), so it is process-level in effect; an api replica is another process and is outside the lock domain. `append_event` takes it directly; the four transaction paths that write an event inside a transaction (rollback / fire / ack / purge) all enter through `PgStore::event_write_tx` (take the lock → `begin` → a transaction-scoped `lock_timeout`), covering the whole ULID-generation → commit window. Inside the domain every lock wait is bounded (a transaction-scoped `lock_timeout` of 5 seconds: when another session holds the lock and does not let go, the transaction answers an error at the limit — a 500 the caller retries for rollback / purge, a retry on the next tick for fire / ack — writes nothing, and the lock goes with the transaction, so the instance's other event writes no longer hang behind it). The limit covers more than row locks: running into a table-level lock (an operations window's `CREATE INDEX` / `REINDEX` / `VACUUM FULL`) used to mean only a slow statement and now answers an error at 5 seconds — fire heals on the next tick, rollback / purge are retried by the caller. purge holds the lock until it commits — the instance's event writes queue behind it, reads are unaffected, and the tombstone lands or fails together with the deletes (a separate short transaction for the tombstone was rejected: it gives up all-or-nothing); when it ends it logs how long it held the lock (`debug`, `warn` above 5 seconds). One stock gap remains: cross-process is outside the lock domain — under the api-replica topology each process generates and commits on its own, both the lock and the monotonic ULID reach only the instance / process, so the cross-process miss window remains (inferred, not measured); the pool still sets neither `statement_timeout` nor `lock_timeout`.
- **Open ledger items** (recorded as-is; the events-payload decode asymmetry and the engine.rs line-count overage were closed on 2026-12-12 — both event read faces now fail closed on both backends, and the seven pipeline stages live in `engine/engine_stages.rs`; the generate.rs and i18n.js line-count overages were closed on 2026-12-29 — generate.rs keeps its production face at 800 lines with the inline test module moved to `generate_tests.rs`, and `i18n.js` became a 44-line merge entry over seven `i18n-<domain>.js` fragments of 49–529 lines, with the key-set guards scanning every fragment and pinning cross-fragment key uniqueness):
  - the quality audit's `stale` criterion reads weak (first behavior-gate reading: stale detected 0/2 while trivial was 2/2) — without a ledger to compare against, stale is a weak criterion, which is why the pass stays a pure readout (the decay / quality passes are retired — this item stays as history);
  - the promote round's on-write cross-check failure count only goes to `tracing::warn`, not into the `dream.promote` payload — it is not replayable from events;
  - `GET /api/export` with `with_transcripts=1` returns the transcript part (the raw ledger) unfiltered by `scope` — the memories part is filtered, the transcripts call takes no scope; super-admin only, which is what contains it; the export page says so next to the checkbox and the file header marks the line (2026-12-12);
  - a corrupt row in the `events` payload — reachable only by editing the database outside the server, every writer serializing through serde_json — is surfaced instead of skipped: the event read faces fail closed on both backends and the error names the row id. Until the row is repaired, every reader whose window covers it stalls: `GET /api/events` and `GET /api/audit` answer 500; the affected webhook subscription fails its round alone — other subscriptions keep being delivered and its cursor stays put until the row is repaired; an open MCP `subscriptions/listen` stream keeps its cursor parked and retries with exponential backoff (1 s doubling to 60 s — at most one warning a minute). Per-subscription webhook isolation and the listen backoff are built (2026-12-12); every stalled reader still resumes only once the row is repaired;
  - the transcript-index guard takes effect at write time: sessions wrongly excluded by the old `-p` substring rule (a plugin name such as `my-plugin-w001`) return to BM25 recall after a restart (the tantivy segment index is rebuilt from the ledger on every open; pg_search filters in SQL), and their segment vectors were never written at the time; `backfill_embeddings` now also fills missing transcript-segment vectors (the same call, after the memory rows; it scans only rows that pass the write-time guard), so running it once brings those sessions back into vector recall (corrected 2026-12-29 — this note used to say no transcript-vector backfill existed, 2026-12-12).
- **DDD restructure final-state exemption face** (closing rulings recorded as EX-1..12 — exemption-by-ruling wording, each with its provenance; changing any of these requires overturning the corresponding ruling first):
  - the `Lingtai` facade struct name stays (95+ consumer sites, pure churn for zero gain — EX-1); the facade's sync `search()` stays (zero production consumers, but the hybrid equivalence lock's sync arm carries ~15 assertions — EX-2); the facade's three convenience ports snapshot/index_view/export_md stay as one-line delegations (physically store/search, the composition-root shape — EX-3);
  - EX-4 (overturned 2026-12-10; superseded 2026-12-14): the `skill_list` / `skill_read` descriptions kept the retired command wording `lingtai gen --target skill-md` — the exemption's basis, the wire freeze, had itself been lifted by D2, and an agent following the description would run a command that does not exist; both were re-pointed to the then-real command `lingtai generate --target skill-md`, and a guard in the CLI crate checks every `lingtai <subcommand>` hint in lingtai-mcp against the clap command tree; both tools and the `skill-md` target have since been retired (Occam batch D, 2026-12-14 — §6.7), the hint guard stays;
  - production string literals carrying milestone numbers (~31 sites in tracing/error/context strings) are not the comment surface and stay under the zero-behavior-change rule (EX-5 — except the user-facing `--help` surface, cleaned 2026-12-10 and locked by a guard in the CLI crate); the rustdoc structured-list runs in types model.rs keep the standing exemption (EX-6);
  - the LDAP 37/38 count baseline delta (EX-7) and the zh-CN over-listing (EX-8) stay as informational records; the agent-memory-hub spec §12.20 orphans are process-archive history, not rewritten (EX-9);
  - the test-file numbering surface (~1807 sites, EX-10) is outside the "no milestone-number comment residue in production code" acceptance scope, cleaned in place only where touched; store's `redact_dsn` stays pub (production consumers verified — EX-11); examples/generate_devqa.rs (2077 lines) is not production crate code (EX-12);
  - the text-truncation primitives are single-sourced in `lingtai_types::text` (`truncate_chars`/`truncate_chars_ellipsis`, two semantic families); lingtai-llm and lingtai-ingest each keep one local mirror (the zero-workspace-dep / independent-leaf dependency red lines, with a single-source pointer in the doc comment).
- **archived rows: two doors out of the archived state — rollback and the restore transition — and "applied" is read off the version chain** (since 2026-12-21, the archive-restore-proposal-audit batch; the restore transition since 2026-12-30): the status face refuses `archived → active` (422), so a row leaves the archived state through one of two store transactions. **Rollback** (`rollback_memory`, `memories.rolled_back`) reverts content: it overwrites the row from a snapshot (the Web UI detail page's "Restore" on an archived row sent it until 2026-12-30 and sends the restore transition since) — rolling back to the newest non-archived snapshot undoes the post-archive edits together with type / scope / confidence and the pin flag (scope is reachable through the sync channel's update branch, not through the detail page), and a row archived by dream gets re-archived by the next upgrade round (that face has no reversal memory — merge has `filter_rejected`; pinning is the only exemption); rollback lands a `memories.rolled_back` audit event (since 2026-12-22 — `{memory_id, version_no, from_status, to_status}`; since 2026-12-23 the event is written in the rollback transaction itself: the store's `rollback_memory` restores the row, snapshots the old row and writes the event all-or-nothing, and a rollback whose event cannot be written fails as a whole — before that the event was a bypass write after the commit with failures only logged, a crash window in which the rollback had happened and no audit row existed; `from_status` is the status of the old row as snapshotted inside the transaction (PG reads it after `SELECT … FOR UPDATE`) and always equals the `status` of the snapshot the same transaction writes to the version chain — before it came from a quiet read taken before the transaction, which a write landing in between would make the event misreport; on PG the rollback takes the event write-order lock across ULID generation → commit, and its row-lock wait inside the transaction is capped at 5 seconds — when another session holds the row, the rollback answers a 500 at the limit, writes nothing, and the lock goes with the transaction); a rollback re-embeds the vector after it succeeds (since 2026-12-22 — since 2026-12-29 only when the rollback changed the row's title or body, or the row has no vector yet: the store's `rollback_memory` returns the pre-image it read and snapshotted inside the transaction plus whether the row has a vector row (`RolledBack { memory, previous, has_vector }` — the flag is one primary-key lookup inside the same transaction), and when the row has its vector and title / body are byte-identical before and after — a status-only rollback such as restoring an archived row — the vector still matches the content and the embedding call is skipped (until then every rollback re-embedded unconditionally, so a status-only rollback paid a call whose result was the same vector); a row without a vector — written while no embedder was configured, or whose embedding had failed — is re-embedded even by a status-only rollback, so it does not stay invisible to vector search until some later backfill (`backfill_secs = 0` deployments never had one); the re-embed comes after the index sync — it is the only external I/O in a rollback (the audit event is already durable in the transaction; the embedding client's default total timeout is 60 seconds, adjustable with `[llm.embedding] timeout_secs`), so a hanging endpoint holds up neither index consistency nor the audit trail; an embedding failure — a vector write rejected by the dims guard included — only warns: a row that already had a vector keeps the pre-rollback one until the next backfill — since 2026-12-23 vector rows carry a content hash, so the backfill reads the hash, finds the row stale and recomputes it (before that the backfill only filled rows without a vector and did not fix it; vectors written before the upgrade carry no hash and are not recomputed — `lingtai embed --force` for those), a row without one gets it on the next backfill; the re-embed compares the content when it lands — since 2026-12-23 a row rewritten or deleted between the read and the write is left alone (before that the write was unconditional: when two content writes interleaved within one embedding's duration the earlier writer's late result could land last — a race PATCH, proposal apply and upsert-by-source share); before that a rollback did not re-embed and the vector stayed at the edited content); a restore request carries a precondition against a stale view (since 2026-12-23 — beforehand it carried none): the rollback endpoint takes an optional `expected_latest_version`, the newest version number on the row's chain as the caller saw it, compared inside the rollback transaction after the row lock and before the row is written back — `409` on a mismatch, the transaction rolled back with nothing written; the Web UI's "Roll back here" sends it (its "Restore" sends the same key on the restore endpoint — the restore transition below), and a request without the key carries no precondition (the final-proposal guard below is not optional). **The restore transition** (`restore_archived`, `POST /api/memories/{id}/restore`, `memories.restored`; since 2026-12-30) flips only the status bit: the target status is the row's status in the archive action's own snapshot (the newest non-archived snapshot below the restore's own — a proposal row still pending at archive time returns to `pending`, a `conflict` row to `conflict`; `active` when the chain holds no earlier non-archived snapshot — a row archived at birth and then edited in the archived state returns to `active` too), and every post-archive edit — title / body / tags / type / scope / confidence / the pin flag / sources — stays (that is the difference from rollback); the current row is snapshotted first with reason `restore from archive`, and the event is written in the same transaction (`{memory_id, from_status, to_status}` with `from_status` always `archived`; a restore whose event cannot be written fails as a whole, and on PG the restore runs in the event write-order lock domain with the same 5-second row-lock wait cap); it takes the same optional `expected_latest_version` as rollback — compared after the row lock, `409` on a mismatch, a stale view answered before the final-proposal guard — refuses a row that is not archived with `422` and nothing written, and refuses an applied proposal row with rollback's `422`; after it succeeds the service syncs the index and re-embeds only a row without a vector (content did not change, so a present vector still matches). Like the rollback door it has no reversal memory: an original archived by dream's upgrade round and restored through it is re-archived by the next reconciliation round (the stock narrow path, same as rollback — the detail page's confirm keeps that warning; pinning is the exemption). The Web UI detail page's "Restore" on an archived row sends this transition (since 2026-12-30): the request body is only `{ expected_latest_version }`, the confirm names the target state taken from the newest non-archived snapshot (the server's own rule), says that post-archive edits are kept, and warns on a dream-archived row to pin it — the transition keeps the pin flag, so a pin made before or after restoring both stay; the audit page summarises `memories.restored` as `<memory short id> Restored from archive: {from} → {to}` (the rollback summary's sibling branch). Everything else in this bullet describes the rollback door. "Applied" means the proposal row's chain carries the apply transaction's snapshot (reason `"proposal applied"` — a reserved reason the generic status path rejects and, since 2026-12-29, the store's own snapshot entry rejects too, so only the apply transaction can write it; the `versions` DTO carries the marker as the structured key `proposal_applied`, which is what the Web UI reads); an applied proposal row offers neither "Restore" nor version-chain rollbacks that would leave the archived state (the REST rollback endpoint refuses the same rollbacks since 2026-12-23: the store's `rollback_memory` checks inside the transaction that the target snapshot is non-archived and the row carries a proposal pointer and the chain has the reserved-reason snapshot — `422`, nothing written), and a row rolled back to pending by hand and rejected again still reads "applied". Since 2026-12-24 the apply transaction reads the same ledger: a proposal row whose status column is back to pending while its chain carries that snapshot (stock from before the rollback guard) is not applied again — `422`, both rows and both chains untouched; the detail page gives it the "Applied" tag and no "Approve", the review queue relies on the status face's answer. The list face carries no verdict markers (no version-chain data there). The events table is open to writers for writer-chosen kinds only: since 2026-12-22 `POST /api/capture` refuses a non-transcript kind whose first dot-separated segment is a server-owned event domain (the kind catalog's domain table — the rule is derived from the table, so a kind the catalog does not list yet is refused too) with `400` and zero writes, for every requester; the match is byte-exact, so `Memories.rolled_back` lands as a writer-chosen kind that no reader mistakes for a server event. A refusal leaves no per-request trace — no event, no log line; the route×status metric is the only counter (default configuration; same as the `lt:` pointer refusal). The check sits in the capture handler; the single-call-site test in `kind_catalog.rs` is a text tripwire (one list of calls, one of bare references), not a type-level guarantee — a path that writes `events` without going through `capture_event` is outside its reach, so any new such path must apply the same check. Forged rows that predate the rule stay in the ledger — read an audit row as the lead and the version chain as the fact.
- **a restore revalidation re-renders the page body when the data changed** (since the 2026-12-26 restore-revalidate-background batch; recorded, not changed in that batch): the revalidation a bfcache restore starts runs in the background and re-renders nothing when the returned data is unchanged, but the page body is one `innerHTML` block — when the returned data did change (even if only a subset of it), the whole block is re-rendered and unsubmitted input inside it (a half-typed form) is lost [half of this was closed on 2026-12-30: with a user-edited control still in the document inside the page body, a background revalidation that finds changed data no longer re-renders, merges or records the landing — it only shows one toast (`common.load.held`, at most one per page per 10 s); a user-started reload still re-renders and the form still takes the server's values]; and an unchanged revalidation leaves the transcript detail page's distillation card as it was (another data set, possibly stale until the next re-read). Mainstream component frameworks keep a form and a list as two subtrees; splitting the form into its own render unit, or reusing DOM nodes, is the recorded follow-up (the batch's spec §二-2, §三-2, §三-3 and §七-2).
  - **a tab switch or network-back revalidation yields silently to a draft, and a failed in-flight attempt is not replayed** (since the 2026-12-26 revalidate-on-visible batch; recorded, not changed in that batch): with a user-edited control in the page body, neither switching back to the tab nor the network coming back revalidates, and neither says so — the data on screen may be stale until a user-initiated reload re-renders the page body and replaces that control (one typed into and emptied again still counts); the mandatory bfcache-restore revalidation is not affected. A full reload the shell starts itself (identity face or language changed) follows the same rule — the switch-back / network-back one yields, the forced probe on a restore does not (since 2026-12-27, shell-identity-closeout batch). The other side: a trigger arriving while a revalidation is in flight is ignored as the same one, and if the in-flight one fails, the ignored trigger is not replayed — when the network comes back during a slow failing fetch, waking from sleep takes one more tab switch to refresh (the registered load functions do not hand `load`'s answer back, so the helper cannot tell admitted from refused). A background revalidation always clears the banner at the entry: leaving with an error banner and coming back to unchanged data, the banner is gone at the entry. While a load the registration started hangs without settling (reads have no timeout), every later trigger, a real bfcache restore included, is swallowed until it settles; after the wall clock is set backwards, staleness holds until the clock catches up with the landing time plus 5 seconds. The fixes are follow-ups in the batch's spec §七-1 / -8 / -9 and batch N tier 27's spec §七-8 (§七-10 was closed by the 2026-12-26 refetch-on-return batch).
  - **the shell only catches up on returning to the page, and the catch-up is incomplete** (since the 2026-12-27 shell-refresh-on-return batch; recorded, not changed in that batch): the review badge, the identity face, the language and the theme are only checked on a bfcache restore / a tab switch-back / the network coming back — no cross-tab live sync (the page has to be returned to first). Two places where it stops halfway: ① after auth is turned off (a logged-in identity becomes trust mode), an open page does not reload — the sider keeps the old trim and the Profile entry until a refresh (the trim and the removed entry take DOM nodes out, which cannot be put back) [closed the same day by the shell-identity-closeout batch: no inverse operation is written — a probe on returning to the page that finds a settled face differing from the one the document was built with reloads the whole page; the same batch closed two more gaps — the network coming back used to re-read only the badge and not probe the identity face (after waking from a closed lid the identity face waited for the next tab switch-back), and a document whose probe at build time was inconclusive never probed the identity face again; now all three triggers share one gate, and the latter reloads once it later finds a settled face]; ② after the session expires, a page where only the 30 s poll is still running was no longer taken to the login page (the badge read stayed silent on a 401) — it waited for the page's own next read [closed on 2026-12-27 by the api-401-routing batch: the badge read went back through `api()`, whose 401 handling probes the identity face first and navigates once per departure, so the read on returning to the page and the 30 s poll's read both take the page to the login page again]. A third place was closed the same day: the staleness of the shell's two reads used to be anchored at the start of the read, and a failed read counted — on waking from a closed lid the tab switch-back read usually failed before the network was back, the network-back trigger a second or two later was blocked by the 5 s staleness rule, and the badge waited for the 30 s poll (the page body anchors its staleness at a successful landing and does revalidate on that same network-back trigger) — the shell-staleness-on-success batch moved both timestamps to after the read / probe succeeds — the staleness anchor is now the same as the page body's. The in-flight dedupe of the two reads (the extra-read surface that batch's whole-branch final review recorded: while a read / probe was in flight, every new trigger started another) was added by the shell-inflight-dedupe batch — a switch-back / the network coming back / the poll no longer starts a new read while one is in flight, a restore still reads and probes regardless, the same shape as the page body's in-flight gate in `load`. On the other side, the full reload after a user or language change at first did not yield to an unsubmitted draft in the page body (the yield in the item above used to exist only in the page body's revalidation helper) — closed the same day by the shell-identity-closeout batch (the switch-back / network-back one yields, the forced probe on a restore does not; see the item above). Items §七-2 / -5 of that batch's spec were closed with it and §七-12 / -13 by the shell-staleness-on-success batch; §七-7 (place ② above) was closed by the api-401-routing batch.

**Long-term candidates**:

- **Stronger embedding-model selection** — the deep-tail gap: gold sits outside each road's top-100, and even the wide fusion window (hybrid_recall=240) only reaches R@200 0.9103 — the r@20 ≈ 0.717 plateau is a fusion-window construction limit, not an embedding limit; the embedding-limited share is the tail beyond R@200. The public-benchmark runner is in place, with LoCoMo/LongMemEval readings feeding the selection directly — see [docs/testing.md](testing.md) §1.1 and the §2.1 window curve.
- **Multimodal memory** — all three steps landed: step one claude-code session-image reference placeholders (fingerprint references with payloads left in the source, see [docs/integrations.md](integrations.md) §5.5); step two the **docs face**: `[llm.vision]` describes markdown inline images into placeholder lines at ingest time — see [docs/integrations.md](integrations.md) §5.5; step three the **session-JSONL face**: inline base64 image bytes ride the `RawSegment.images` sideband to the backfill stage, raw bytes always land under `<data_dir>/imgraw/` (even without a describer — description can be backfilled later), and the shared describer + cache appends the description onto the existing placeholder line (the frozen placeholder format is untouched).
- **Domain fine-tuning** of the embedding model on LingTai's own corpus — moot: the finetune-data pipeline that fed it was retired on 2026-12-16 (Occam batch H; the recipe was removed with it — git history keeps it).
- Handoff-note **active push over IM** (the webhook half landed — events-table fan-out to subscribed HTTP endpoints, pull-cursor + HMAC-signed at-least-once; see [docs/api.md](api.md) /api/webhooks).
- Typed `kind` memory edges — moot: the memory-edge graph was retired on 2026-12-14 (`memory_edges` is kept unwritten; dropping the table is a recorded debt). (A former candidate here has landed and moved into the body: the entity REST management face for alias add/remove and mis-merge correction, in the entity-graph boundary above.)
- **Graph-database backing for the entity graph** — deferred until `entity_neighborhood` P95 becomes a bottleneck on real data (the entity graph stays on the relational tables, §2.4).
- Per-tool identity at the MCP session layer — landed (the direct `/mcp` session is authorized per tool by role, §4.4); stats UI drill-down; `generate --all-scopes`.
- Business-time validity: the `valid_at` interval and the `invalid_at` edge (the single-sided business time `occurred_at` has landed — §3.5).
- Shelved / cut long-term lines (recorded so they are not re-proposed as new): the transactive-memory / KM face (a "who knows what" meta-memory portrait) — shelved until the IM-push attention face exists (a sedimentation face without an attention face is a ghost town); IRT-weighted evaluation — waits on a large item bank (a data precondition); a QPP retriever-quality predictor — cut (no production deployment record; the half that was kept, the low-confidence hint, has shipped in §6.1).
- Competitor-gap backlog still open (round 2, 2026-11-28 — 14 unclaimed): the write-side poisoning-defense product face (A5, carried into round 3's A4), DolphinBench integration (B1), git-ized memory artifacts (C1), the AMR standard + import protocol (C2), MCP Registry listing (C3), connector channels (C4), a reasoning-style query API (D2), a User Profiles API (D4), audio/video ingestion (D5), SaaS connectors (D6), a code graph (D7), group-chat multi-agent memory (D8), ontology engineering (D9), 2FA / named API keys (D12). Round 3, 2026-11-30 — 9 open: the rejected marker (A3), the trust-tier product face (A4 — only the single `untrusted` flag exists today), a DolphinBench third-party rerun (B2), AML Cycle 3 validity tracking (B3), same-score newest-first (C2), Chinese-capability visibility (D2), the topology declaration (D3), the Coding-track adaptation (E2), and HEAMS (re-claim trigger: a third-party rerun ecosystem or community citations appear). The same round's front-end ES5 item was closed on 2026-12-06 as not-to-do.

---

*Maintenance convention: this document rolls forward as the corresponding architecture surface changes; README is the entry-point quick view and yields to this document on conflict.*
