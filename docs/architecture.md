# LingTai Architecture Overview

English | [简体中文](architecture.zh-CN.md)

**What this document is.** The architecture panorama of LingTai, a self-hosted Agent memory hub: data model, identity and access, write paths, retrieval, Dream distillation, governance, operations, and known boundaries. It describes the current implementation as it stands (state as of 2026-11-29); wherever it disagrees with the code, the code prevails.

**The one-sentence claim.** LingTai is one auditable ledger with everything else built as views over it: the store is the single source of truth and `lingtai-server` the sole writer, and every capability on top — retrieval, offline distillation, client adaptation, human governance — reads and writes through that ledger under four standing rules: single source of truth, dual-backend equivalence, zero-drift degradation, gated writes (§1).

![Five-layer architecture](images/architecture-layers.svg)

**Who it is for.**

- A first-time reader building a mental model: read §1–§3 in order, then jump to the question you care about — §4 identity and access, §5 write paths, §6 retrieval, §7 dream distillation, §8 governance.
- A contributor changing behavior: treat §2 (overall shape), §3 (data model), and §5 (write surfaces) as the load-bearing map, and check §10 before assuming something is missing rather than deliberately bounded.
- Operators: deploy via [docs/deployment.md](deployment.md); the interface surface (61 REST routes / 11 MCP tools / 19 CLI subcommands) is [docs/api.md](api.md); configuration keys are [docs/configuration.md](configuration.md); evaluation and acceptance are [docs/testing.md](testing.md); client onboarding is [docs/integrations.md](integrations.md).

---

## 1. Architectural Thesis

LingTai is a **self-hosted (intranet-first) Agent memory hub**: an individual shares context/memory/experience across machines and across Agents; a team shares by scope internally. Agents read and write over MCP; humans review and govern via the Web UI (zero JS) and REST; all LLM calls go to **self-deployed** endpoints (vLLM / OpenAI-compatible chat, Embedding, and TEI-shaped Reranker are each configured independently), with zero external SaaS dependencies.

The architecture rests on four principles (established at kickoff, derived from early pain points); everything later in this document is an application of one of them:

1. **Single source of truth** — the database is the ledger and never a cache: every memory lands in the store traceably, the version chain supports rollback, and every action enters the events audit stream. The escape hatch keeps the ledger yours — Markdown export plus a plain single-file SQLite database; at any moment the data does not belong to the system.
2. **Dual-backend equivalence** — one set of behavioral semantics, test-by-test equivalent on SQLite and PostgreSQL (retrieval, filtering, and migration included).
3. **Zero-drift degradation** — LLM unconfigured = capability off, never an error: retrieval degrades to pure BM25 in the vectorless state; when the endpoint is unavailable, L0 summarization drops that segment while generate still emits the rest; every new switch defaults to the previous world byte-for-byte.
4. **Governance gates** — human quality control narrowed to DELETE-class (the auto-approval policy): REST save / MCP `memory_add` always land pending; dream pipeline outputs are auto-approved straight to active (§7.3); the upsert-by-source new-source branch remains the only other write surface landing active directly, gated by require_approval (§5.2).

### Quick numbers

| Face | Count |
|---|---|
| Crates | 12 (`types` / `store` / `llm` / `memory` / `search` / `graph` / `identity` / `dream` / `ingest` / `mcp` / `server` / `cli`) + 1 integration directory |
| Core tables | 19 (migrations v1..v25, PG chain v1..v26 — the PG-specific v9/v24 land only on that side; vector storage and the PG-side bm25 index sit outside the core tables) |
| REST | 61 route entries (74 method handlers) |
| Web UI | 29 routes (zero JS) |
| MCP | 11 tools (wire frozen) + skills supply face (SEP-2640, M95) |
| CLI | 16 top-level subcommands (`memory`/`session` noun groups; `config` carries 3 subcommands of its own) |
| Dream pipeline | eleven passes (10 pass functions + the audit hook built into encode) |
| Graph engine | 3 implementations (Relational / AGE / Neo4j) |
| Ingest | 11 implemented adapters + 2 registered stubs (13 known agent names) |

## 2. Overall Shape

Bottom-up: the five layers (§2.1), the workspace topology (§2.2), the runtime modes and ports (§2.3), the rationale behind the technology choices (§2.4), and the bilingual language negotiation on the human faces (§2.5).

### 2.1 The Five Layers at a Glance

- **L0 — the ledger (storage).** The storage abstraction lives in `lingtai-store` (batch 2): the `StoreBackend` trait with two behaviorally equivalent backends (SQLite for zero-config standalone, PostgreSQL for teams), the version chain, the audit stream, the Markdown escape hatch, and the `Store` facade exposing 13 narrow repository views (`store.memories()` etc.) — consumers go through the views, never the whole `Store`. Since batch 3 the two backends' query faces converge on single-sourced construction: the `list_memories` WHERE clause is built once by the dialect IR (`query_ir.rs` — a `Dialect` trait carrying every WHERE difference between the backends across its nine methods: placeholder form, text/int/timestamptz cast resolution, boolean literals, empty-stack anchor, TTL-now and time-bound binding forms; row mapping/execution/paging stay per backend), the four-channel visibility predicate is a database view (`v_scope_visible`, created and self-healed on both engines, equivalence-locked against the frozen inline template — §4.7), the purge cascade's table order is one shared list (`purge_ir.rs`), and the SQLite migration ladder is folded to the same two-phase shape as PG (§3.2). The shared `lingtai-types` kernel is driver-free (CoreError carries `Db(String)`; driver errors convert to text at the store edge). Everything above it reads and writes through this ledger; the database is the single source of truth, never a cache.
- **L1 — the service (`lingtai-server`).** The axum process that is the **sole write point**: REST `/api`, MCP `/mcp` (streamable-http), the zero-JS Web UI, authentication, backup scheduling, and the schedulers (dream / ingest / retention / webhook delivery / prospective due scan). Cluster roles split it into stateless `api` replicas and the single lock-holding `worker`.
- **L2 — the distillation (`lingtai-dream` + `lingtai-ingest`).** The offline passes that turn raw transcripts into layered memory: encode episodic summaries, audit them, upgrade to semantic, merge equivalents, build profiles, decay, link, extract entities, promote to shared scopes. Ingest adapters feed the raw layer from 11 Agent formats plus a docs channel. Dream outputs are auto-approved with a rollback-able safety net.
- **L3 — the adaptation (`lingtai-mcp` + `integrations/`).** What Agent clients actually touch: the MCP eleven-tool surface over stdio or http — on rmcp 3.12 with **two protocol generations coexisting** (2026-07-28: sessionless direct connection, no `initialize`/`Mcp-Session-Id`, signaled per-request via `_meta`; 2025-06-18: the legacy `initialize` session — both advertised, clients pick), the new `server/discover` and `subscriptions/listen` endpoints, and the unchanged identity chain (auth_mw double-inserts AuthContext + MemIdentity into the request extensions; rmcp carries them into the tool context as `http::request::Parts`, extracted by `IdentityPart` — isomorphic across both paths), plus the per-machine local gateway (8421) and the Claude Code hooks package (session-start / session-end / precompact). M95 adds the MCP **skills supply face** alongside the tool surface — SEP-2640's `skills/list` / `skills/get` / `resources/list` / `resources/read` serving every active procedural memory straight from the DB (`[mcp] skills_supply` gating, §6.7), with resource subscription notifications lit through `subscriptions/listen`.
- **L4 — the governance.** The human review surfaces and guardrails layered over everything: the `/review` queue, write gates (`require_approval`), TTL and retention, the conflicts adjudication queue, ACL/team/tier management, the append-only events audit, and per-user export/purge.

### 2.2 Workspace Topology

```
lingtai/
├── crates/
│   ├── lingtai-types    # shared kernel, zero IO (batch 1): model.rs (Memory/
│   │                    #   MemoryType/MemoryStatus/Transcript/Event/
│   │                    #   HandoffRecord/HandoffStatus + validate), query.rs
│   │                    #   (selectors), pointer.rs (`lt:t:` parsing primitives,
│   │                    #   consumed alike by dream/MCP/REST), reasons.rs
│   │                    #   (event reason constants)
│   ├── lingtai-store    # storage landed (batch 2): the StoreBackend contract
│   │                    #   + the two
│   │                    #   equivalent backends + the Store facade with 13
│   │                    #   narrow repository views (views.rs; consumers go
│   │                    #   through the views, never the whole Store)
│   │   ├── backend/      #   7 files (batch 14): mod (umbrella re-exports) + kinds
│   │                #   (event/limit constants) + rows (row types) + validators
│   │                #   (shared input validation) + trait_def (the StoreBackend
│   │                #   async contract) + search_contract (retrieval types) +
│   │                #   tests; TimeRange/ScopeSel re-exported from lingtai-types
│   │   ├── sqlite/      #   16 production files: mod/migrations/backend_bridge
│   │   │                #   + 13 domain files (batch 12b two-tier: real bodies
│   │   │                #   + thin bridges); rusqlite + on_blocking_pool;
│   │   │                #   PRAGMA user_version two-phase migration (batch 3
│   │   │                #   fold: v0 = DDL + full init sequence / current-version
│   │   │                #   structural self-heal / intermediates refused);
│   │   │                #   tests.rs holds the embedded unit tests
│   │   ├── pg/          #   same-shape 16 files (batch 12b two-tier); the
│   │   │                #   dual-backend equivalence suite lives in src/dual_tests/;
│   │   │                #   sqlx (no macros); schema_migrations ledger; pgvector
│   │   │                #   HNSW + pg_search BM25 (pdb.jieba / pre-tokenized array
│   │   │                #   queries / TopK push-down + Rust tiebreak; tantivy
│   │   │                #   escape hatch) + session advisory lock single-writer
│   │   │                #   guard + periodic probe
│   │   ├── query_ir.rs  #   dialect IR (batch 3): Dialect (Sqlite/Pg) + MemQuery +
│   │   │                #   build_memories_where — the list_memories WHERE clause is
│   │   │                #   built once here, both backends consume it; M99: the tags
│   │   │                #   multi-value OR predicate joins the clause chain (SQLite
│   │   │                #   json_each / PG jsonb_array_elements_text symmetric forms,
│   │   │                #   zero new BoundArg variants)
│   │   ├── purge_ir.rs  #   purge cascade IR (batch 3): one FK-ordered shared table
│   │   │                #   list + per-table DELETE text; both backends loop it
│   │   ├── tpointer_store.rs  # display-semantics pointer resolver (couples
│   │   │                #   StoreBackend; the pure parsing primitives live in
│   │   │                #   lingtai-types::pointer)
│   │   └── export.rs    #   Markdown escape-hatch export (batch 5: the compliance
│   │   │                #   face moved in from the core crate)
│   ├── lingtai-llm      # LLM clients landed (batch 4), OpenAI-compatible,
│   │                    #   port-per-file —
│   │   ├── chat.rs      #   ChatClient (completions; 60s default total timeout,
│   │   │                #   with_timeout_secs tightens budgets)
│   │   ├── embed.rs     #   EmbedClient (embed / embed_queries)
│   │   ├── rerank.rs    #   RerankFormat (tei/cohere) + RerankerCfg + the
│   │   │                #   Reranker HTTP client (homed here in batch 6 T1
│   │   │                #   from core's vector.rs; 5 wiremock tests along)
│   │   └── config.rs    #   ChatCfg / EmbedCfg (the [llm.*] config face)
│   ├── lingtai-memory   # memory-write domain landed (batch 5; batch 13b added
│   │                    #   the search/graph/llm deps — the topmost core-domain
│   │                    #   crate) —
│   │   ├── events.rs    #   events-table audit constants single-sourced (12 =
│   │   │                #   10 event kinds + 2 auxiliaries INVALIDATE_ACTOR /
│   │   │                #   INVALIDATE_EVENT_IDS_MAX; values byte-identical,
│   │   │                #   legacy *_EVENT_KIND unified under the EVENT_* prefix)
│   │   ├── service.rs   #   MemoryService — 18 migration bodies moved in from
│   │   │                #   the Lingtai facade (16 pub + the 2 private audit
│   │   │                #   helpers; borrows the facade-held run_context
│   │   │                #   / invalidate-on-rewrite slots per call)
│   │   ├── ledger.rs    #   LedgerService — the 5 ledger methods (capture /
│   │   │                #   capture_timed / index_transcript / deindex_transcript /
│   │   │                #   invalidate_transcript_memories)
│   │   ├── hooks.rs     #   cross-domain retrieval side-effect ports: WriteHooks
│   │   │                #   (sync_index / embed_memory / index_add / bm25_search)
│   │   │                #   + LedgerHooks (transcript_indexable / embed_transcript /
│   │   │                #   transcript_index_add / transcript_index_delete,
│   │   │                #   supertrait = WriteHooks); the Lingtai facade implements
│   │   │                #   them, forwarding to the lingtai-search engine
│   │   │                #   (batch 6); services are built per call via
│   │   │                #   mem_svc()/ledger_svc() — no Arc cycles
│   │   └── facade.rs    #   the Lingtai composite facade (batch 13b, from the
│   │                    #   retired core crate): open/open_with_dims/
│   │                    #   open_with_backend assembly + assemble + the 57 pub
│   │                    #   method family + the WriteHooks/LedgerHooks impls +
│   │                    #   snapshot/index_view; held by server/mcp/dream in
│   │                    #   production and by cli test fixtures
│   ├── lingtai-search   # retrieval domain landed (batch 6; depends on
│   │                    #   types+store+llm, the Lingtai facade keeps
│   │                    #   one-line delegations) —
│   │   ├── engine.rs    #   SearchEngine — the facade's retrieval method
│   │   │                #   family moved in (BM25/vector dual-road fusion +
│   │   │                #   conditional rerank + the transcripts segment
│   │   │                #   channel + embed backfill); hybrid_search_inner
│   │   │                #   split into a seven-stage pipeline, SearchPlan
│   │   │                #   passed explicitly (stage-local vars stay in the
│   │   │                #   stage fns, cross-stage products ride the plan);
│   │   │                #   batch 8 narrowing: the only two pub fields
│   │   │                #   (index/transcript_index) went private — five
│   │   │                #   narrow delegate methods (index_add /
│   │   │                #   index_delete_memory_documents /
│   │   │                #   transcript_index_add / transcript_index_delete /
│   │   │                #   transcript_index_search) are the public face
│   │   ├── tuning.rs    #   SearchTuning — the 13 facade tuning slots
│   │   │                #   collapsed into one struct assigned at once;
│   │   │                #   clamping semantics single-sourced in normalized()
│   │   ├── index.rs     #   Indexer + TranscriptIndexer (jieba + tantivy BM25;
│   │   │                #   doubles as the pg_search query-side pre-tokenizer)
│   │   ├── vector.rs    #   Embedder/Reranker thin wrappers + cosine / RRF /
│   │   │                #   recency pure functions
│   │   └── timeannot.rs #   TranscriptRender + deterministic time-notation
│   │                    #   primitives (no LLM, no IO)
│   ├── lingtai-graph    # graph domain landed (batch 8; depends on
│   │                    #   types+store, the Lingtai facade keeps one-line
│   │                    #   delegations; the transitional dev-dep circle
│   │                    #   closed in batch 12 — tests/facade.rs retired
│   │                    #   (the mirror-failure and live-Neo4j cases became
│   │                    #   GraphService+Store-layer assertions in the lib's
│   │                    #   embedded tests, the default-assembly case moved
│   │                    #   to the facade tests (lingtai-memory's
│   │                    #   tests/graph_default since batch 13b); dev-deps =
│   │                    #   tempfile only) —
│   │   ├── lib.rs       #   GraphBackend, its own trait (not a StoreBackend
│   │   │                #   extension), three implementations:
│   │   │                #   RelationalGraph (recursive-CTE semantics reused
│   │   │                #   via edges_for) / AgeGraph (openCypher mirror,
│   │   │                #   same-transaction sync hook) / Neo4jGraph (bolt
│   │   │                #   native parameter binding + EdgeMirrorHook
│   │   │                #   eventually-consistent mirror); moved in from
│   │   │                #   core (which thereby shed its sqlx/neo4rs
│   │   │                #   production deps; sqlx stayed dev-only there
│   │   │                #   until the crate retired in batch 13b)
│   │   ├── service.rs   #   GraphService — the graph's three facade slots
│   │   │                #   (graph backend / edge mirror / entity-graph
│   │   │                #   query, merged into one facade slot) + 9 methods
│   │   │                #   (the 3 setters + replace_edges /
│   │   │                #   graph_neighborhood / entity_neighborhood /
│   │   │                #   entity_graph_enabled / entity_graph_hops /
│   │   │                #   search_graph_hits) re-homed off the Lingtai
│   │   │                #   facade (one-line delegations; setters injected
│   │   │                #   by the serve open chain)
│   │   └── hits.rs      #   graph_hits consumption primitives: the GraphHit
│   │                    #   family + graph_hits_anchor + the
│   │                    #   search_graph_hits pipeline — one shared source
│   │                    #   for REST /api/search and MCP memory_search
│   ├── lingtai-identity # identity domain landed (batch 9; carved out of
│   │                    #   lingtai-server, which thereby sheds the rand/
│   │                    #   ldap3 production deps entirely (form_urlencoded/
│   │                    #   sha2 stay dev-only for five test fixtures); the
│   │                    #   five-form stacking relation is the crate doc's
│   │                    #   one figure (quoted in §4.1) —
│   │   ├── context.rs      #   AuthContext (the in-server consumption identity) +
│   │   │                #   MemIdentity (the MCP tool-layer clamping anchor —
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
│   │   │                #   (404→422→400→401→503→403 ladder; three faces
│   │   │                #   share it; LoginCtx state face assembled by the
│   │   │                #   composition root)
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
│   │                    #   backfill (M102): placeholder-line append, sha256-keyed
│   │                    #   original-image cache + raw-byte store / 1568 downscale +
│   │                    #   JPEG q85 / fail-open throughout)
│   ├── lingtai-dream    # L2 offline distillation, eleven passes: encode (with the built-in
│   │                    #   cross_check on-write hook) / audit / upgrade / merge / profile /
│   │                    #   decay / feedback / link / entity / promote (enc:o: ug: nm: mj: pf:o:
│   │                    #   lk:o: ent:o: pv: gv: lt:e: lt:profile: lt:promote:
│   │                    #   lt:generalize: - the pointer and watermark keys)
│   ├── lingtai-mcp      # MCP dual transport: DirectBackend (stdio) / RestBackend (http);
│   │                    #   the eleven tools memory_search/memory_get/memory_add/session_capture/
│   │                    #   source_view/memory_edit/memory_deprecate/memory_feedback
│   │                    #   (memory_edit/memory_deprecate go through the gated proposal form;
│   │                    #   memory_feedback carries retrieval feedback signals)
│   │                    #   + skill_list/skill_read (M92: in-store skill channel — active
│   │                    #   procedural memories projected as SKILL.md, byte-identical to
│   │                    #   generate skill-md output, renderer single-sourced here)
│   │                    #   + reminder_ack (M96: prospective due-reminder consumption ack —
│   │                    #   clears trigger_at/fired_at, keeps the row, idempotent)
│   │                    #   + skills supply face (M95: SEP-2640 skills/list / skills/get /
│   │                    #   resources list+read serving SKILL.md from the DB —
│   │                    #   [mcp] skills_supply gates; resource subscription notifications)
│   │                    #   + tool-layer identity clamping (MemIdentity — defined in
│   │                    #   lingtai-identity (batch 9), re-exported here / resolve_scope /
│   │                    #   row-level gate)
│   ├── lingtai-server    # axum: REST + /mcp streamable-http + zero-JS UI + auth (the
│   │                    #   auth domain's implementation homed in lingtai-identity
│   │                    #   (batch 9); serve keeps the composition-root assembly
│   │                    #   face + the REST/UI login transport shells) + backup
│   │                    #   scheduling + dream_sched (eleven passes; discriminative/
│   │                    #   generative dual-client routing via [llm.chat_small]) +
│   │                    #   ingest_sched (incremental capture; [llm.vision] -> docs image
│   │                    #   description + session image backfill (M102), cache under
│   │                    #   <data_dir>/imgcache, raw under <data_dir>/imgraw) + due_sched
│   │                    #   (M96: prospective due-trigger scan, [prospective] scan_secs)
│   │                    #   + governance
│   │                    #   + session_summary (the L0 face — module renamed in
│   │                    #   batch 12; the route /api/l0 and the config keys
│   │                    #   unchanged); batch 12 structure: src/api/ split per
│   │                    #   domain (mod.rs = router + cross-domain helpers; the
│   │                    #   ten domain files
│   │                    #   search/memories/transcripts/handoffs/conflicts/dream/users/admin/events/graph),
│   │                    #   the composition root split (config.rs +
│   │                    #   config/tests.rs + storage.rs + run.rs, with run()
│   │                    #   as prepare → wire → serve_loop), sched.rs = the
│   │                    #   shared spawn_tick_loop skeleton (Template Method
│   │                    #   — five interval tick loops homogenized, backup
│   │                    #   keeps its sleep loop), dream_sched dispatch
│   │                    #   table-driven by iterating lingtai_dream::PASS_ORDER
│   │                    #   (+ the serve-side dispatch-lock interlock test);
│   │                    #   cluster roles: role=api stateless replicas xN + the
│   │                    #   worker holding the scheduler (guard demotion: one scheduler
│   │                    #   holder per database; api holds no lock and coexists with a
│   │                    #   lock-holding worker)
│   └── lingtai-cli      # the lingtai binary (16 top-level subcommands + 3 config
│                        #   subcommands)
├── integrations/claude-code/   # hooks: session-start / session-end / precompact
│                               #   + settings.example.json + CLAUDE-memory.md
├── environments/pg17-all/      # test-container compose (PG17 all-in-one age+pg_search+vector)
├── scripts/                    # test-all.sh standard full-gate entry + accept-m3.sh (PG
│                               #   serve end-to-end acceptance; contract doc
│                               #   docs/frozen-contracts.md) + devlog-bootstrap.sh
├── config.example.toml         # the single-machine reference config (every key
│                               #   + its default + comments; capability keys
│                               #   as commented examples)
└── config.server.example.toml  # PG team-deployment template (same key set)
```

> **Restructure, 2026-12-02 → 2026-12-04 (terminal 12-crate shape)**: `lingtai-types` has landed
> (batch 1) — the model/query/pointer primitives moved there. `lingtai-store` has landed (batch 2: backend/sqlite/pg
> moved in + the `Store` facade with 13 narrow repository views + the trait contract shed
> 8 orphan methods with zero production callers), and its second wave landed in batch 3 —
> the dialect IR (`query_ir.rs`: single-sourced WHERE construction), the `v_scope_visible`
> four-channel visibility view (the inline predicate template exits Rust; view ≡ template,
> equivalence-locked by dual_tests), the shared purge cascade list (`purge_ir.rs`), the
> SQLite migration fold to the two-phase shape (PG-aligned), and CoreError::Db(String)
> driver decoupling (lingtai-types carries no DB driver). `lingtai-llm` has landed
> (batch 4) — the OpenAI-compatible clients split port-per-file (chat/embed/rerank/config)
> with `RerankFormat` moving along (freeing the llm → vector dependency). `lingtai-memory`
> has landed (batch 5) — the memory-write domain (types+store downstream): the 12
> events-table audit constants single-sourced in `events.rs` (10 event kinds + the
> 2 auxiliaries INVALIDATE_ACTOR/INVALIDATE_EVENT_IDS_MAX; values byte-identical,
> the legacy `*_EVENT_KIND` spellings unified under `EVENT_*`), the 18 memory-write
> migration bodies (16 pub + 2 private audit) and the 5 ledger methods moved out
> of the `Lingtai` facade into
> `MemoryService`/`LedgerService` (the facade keeps one-line delegations;
> `index_transcript`'s zero-consumer delegation was deleted), the cross-domain retrieval
> side effects flowing through the `WriteHooks`/`LedgerHooks` ports (implemented by
> the Lingtai facade, forwarding to the lingtai-search engine since batch 6), and `export.rs` moved
> to `lingtai-store` (compliance face co-located; the embedded tests moved along in
> batch 13b). `lingtai-search` has landed (batch 6) — the retrieval
> face: index/vector/timeannot moved in from core, the `Reranker` HTTP client homed in `lingtai-llm::rerank` (T1, 5 wiremock
> tests along), the facade's retrieval method family re-homed on `SearchEngine` with
> `SearchTuning` collapsing the 13 tuning setters into one assigned-at-once struct
> (serve startup goes 13 setter calls to one apply; clamping single-sourced in
> `normalized()`), and the single-function `hybrid_search_inner` split into a
> seven-stage pipeline with `SearchPlan` passed explicitly (evaluation order
> unchanged; the seven stages: rewrite → time_bounds → channel_dispatch →
> dual_recall → fuse → rerank → filter_and_touch — the supplementary channels
> (transcript / graph_hits) are envelope-layer independent entries, not stages
> of the hybrid pipeline); the facade keeps one-line delegations plus the three component
> injectors (embedder/reranker/query-rewriter), and the `WriteHooks`/`LedgerHooks`
> impls sit in the facade (lingtai-memory::facade since batch 13b), forwarding to the
> engine. `lingtai-graph` has landed
> (batch 8) — the graph domain: the `GraphBackend` trait with its three
> implementations (Relational recursive CTE / AGE openCypher / Neo4j bolt) moved
> in from core (which thereby shed its sqlx/neo4rs production deps; sqlx stayed
> dev-only there for the handoffs test tooling until the crate retired in batch 13b); `GraphService` (the graph/edge-mirror/entity-graph three
> slots + 9 methods) and the `hits.rs` primitives (GraphHit family /
> graph_hits_anchor / the search_graph_hits pipeline) re-homed off the `Lingtai`
> facade (one-line delegations; the three slots merged into one facade slot).
> A transitional dev-dep circle came with it: the facade-level integration
> tests (tests/facade.rs) asserted through the core crate, so lingtai-graph
> dev-depped core while core production-depped graph — both linking the same
> rlib (the E0277 double-copy deadlock's solution; that is why those tests
> lived in the integration target rather than the lib's embedded tests). The
> transitional face closed in batch 12: tests/facade.rs retired — the
> mirror-failure and live-Neo4j cases re-homed as GraphService+Store-layer
> assertions in the lib's embedded tests, the default-assembly case moved to
> the core-side facade tests (re-homed to lingtai-memory's
> tests/graph_default in batch 13b), from_graph/wipe_for_test demoted to private
> + cfg(test), and the graph dev-deps collapsed to tempfile only (the circle
> is gone). Batch 8 also narrowed the
> SearchEngine field face — the two pub fields (index/transcript_index) went
> private, five narrow delegate methods now the public face (a batch-6
> deferral paid off). Batches 11–13 homed the remaining shells (MCP tool
> renames, the CLI noun-verb tree), and batch 13b retired the core crate
> itself: the `Lingtai` composite facade landed whole in
> `lingtai-memory::facade` (D-1; the http/i18n/redact entity modules went to
> lingtai-llm::http / lingtai-types::i18n / lingtai-dream::redact along the
> way), the workspace reaching its terminal 12-crate shape with zero behavior
> drift (162 tests migrated conservation-locked).
> `lingtai-identity` has landed (batch 9) — the identity/auth domain carved
> out of lingtai-server (not off the core facade: the auth implementation had
> lived server-side since M50/M73): the auth middleware's nine segments became
> the explicit ordered `AuthStep` chain (`default_chain()` the assembly-order
> single point, `auth_mw` the thin traversal), `PUBLIC_PATHS` single-sourced
> with the route mounting, and the OAuth AS (five-endpoint group + JWT HS256
> issuance, hand-written) plus the LDAP `login_core` six-step pipeline +
> `LdapVerifier` moved in from serve — which thereby sheds the rand/ldap3
> production deps entirely (form_urlencoded/sha2 stay dev-only for five test
> fixtures); `AuthContext`/`MemIdentity`/`AuthIdentities` and the `ScopeGuard`
> gate live here, lingtai-mcp re-exporting `MemIdentity` unchanged.
> **Authenticator, minimal form (adjudicated zero-code)**: the spec §4.4
> "outward `Authenticator::verify() -> Identity`" face does not get a wrapper
> struct — the chain + the supply are already single-sourced and stateable
> (`default_chain()` assembly order + `AuthIdentities` two-source resolve +
> `inject_identity`), verify()'s semantics living in the chain's two steps
> (ResolveChannels / JwtChannel); a wrapper would be a pass-through layer
> (YAGNI). `lingtai-ingest` stays as-is (spec §4.5 adjudication, batch 10)
> — the ingest domain's present shape is already the target shape (the
> adapters/ implementations + the extract/vision common layers), so this
> batch takes no structural action; its only action is the D1
> comment-numbering cleanup landing in place (spec §6: M/R milestone-number
> archaeology zeroed out, 61 spots, semantics fully preserved), the
> Cargo.toml dependency-annotation numbers zeroed along with it (5 lines)
> — with this, the dependency annotations of all 8 migrated crates are
> clean, mcp/serve/cli each deferred to its own batch. **Batch 12** landed the
> serve crate's target shape: lingtai-serve renamed **lingtai-server** (the
> spec §2 composition root's name; three startup log lines changed with it —
> announced breakage; REST paths, MCP wire, config keys, and persisted keys
> byte-identical), `l0.rs` → `session_summary.rs` (the module and its
> internal identifiers; the route `/api/l0`, the `[gen] l0*` keys, and the
> `l0:o=` cache prefix untouched), the 6014-line api.rs split per domain
> into `src/api/` (mod.rs = the router + cross-domain helpers; the ten
> domain files
> search/memories/transcripts/handoffs/conflicts/dream/users/admin/events/graph),
> the 4392-line lib.rs split into config.rs (+ config/tests.rs) / storage.rs
> / run.rs with run() as prepare → wire → serve_loop (byte-preserving moves,
> the assembly order unchanged), sched.rs = the
> shared `spawn_tick_loop` skeleton (Template Method: the five interval
> tick loops homogenized — zero-value short-circuits, clamps, and one-shot
> warns stay per-scheduler; backup keeps its sleep loop), dream_sched
> dispatching by iterating `lingtai_dream::PASS_ORDER` (table-driven — the
> order's true single consumption point, interlocked serve-side by a
> dispatch-recording test), and the config example turned into the real
> reference config (every effective key with its default; capability keys
> as commented examples — see [docs/configuration.md](configuration.md)).
> The tree above is the terminal 12-crate shape; the per-batch landing history lives in the SDD ledgers (`.superpowers/sdd/`).

### 2.3 Runtime Modes and Ports

| Mode | Command | Storage | Description |
|---|---|---|---|
| Standalone serve | `lingtai serve` | default SQLite (`data_dir`) | Full-featured, runs on one machine |
| Team serve | `lingtai serve --config server.toml` | `[storage] backend="postgres"` | The trio: fact tables + pgvector + pg_search BM25; pg_dump backups |
| Local gateway | `lingtai local` | pure REST client | **8421** serves streamable-http MCP (RestBackend, same surface as stdio); the local MCP access point for Agent clients; performs no storage |
| Two-machine sync | `lingtai watch` | local SQLite ↔ serve | Scheduled pull+push reconciliation sync |

serve defaults to port **8420**; the local gateway to **8421**. watch's `interval_secs` is client-side configuration.

### 2.4 Technology Choices (Why)

- **rusqlite + sqlite-vec 0.1.9**: zero-config standalone; vec0 virtual tables (MATCH/k syntax, no OR REPLACE, cannot ORDER BY distance, zero vectors must be NULL — all of these limitations are already internalized in the implementation).
- **sqlx + pgvector (pg16, HNSW, `<=>` cosine)**: team scale + SQL push-down filtering (scope/ACL/time all go into WHERE).
- **PG-mode BM25 = pg_search (ParadeDB)**: the memories data and the full-text index share one database —
  - `USING bm25` index + pdb.jieba tokenization, same dictionary lineage as jieba-rs on the tantivy side;
  - queries use Rust-pre-tokenized token arrays + `|||` (OR) to sidestep the whitespace-token trap, TopK push-down + Rust-side (score, id) tiebreak;
  - tantivy is retained for the **sqlite full pipeline** (zero behavior change) and the **PG tantivy escape hatch** (`bm25_backend="tantivy"`, for managed PG that cannot preload); "BM25 always tantivy" is retired in PG mode (retained in SQLite mode);
  - the query-side tantivy **whitespace chunking** semantics stay as-is (dodging QueryParser phrase semantics — whole natural-language sentences would zero-hit).
- **axum + zero-JS UI**: the review pages need no frontend build chain; html_escape covers everything.
- **Graph-engine adapter**: the `GraphBackend` trait has three implementations —
  - default Relational (recursive CTE, zero dependencies on both backends);
  - Apache AGE (same-database, same-transaction strongly-consistent mirror on PG);
  - Neo4j (neo4rs bolt native parameter binding, cross-service eventually-consistent mirror).
- The memory_edges table is always the source of truth; graph engines only mirror the query/display surface — retrieval fusion is untouched. See [docs/deployment.md](deployment.md) for details.
- **tokio fully async**; rusqlite isolated via `on_blocking_pool`.
- **rust-i18n 4 (M97)**: the two Rust-side dictionaries (serve `locales/ui.yml` / cli `locales/cli.yml`) ride rust-i18n — external YAML with a `t!` macro and a zh fallback chain, compile-time embedded (no runtime file reads). Selection rationale and the serve/cli consumption-shape difference are in §2.5.

### 2.5 Language Negotiation on the Human Faces (M97)

Since M97 the two human-facing surfaces are bilingual (Chinese/English); the Agent-facing surfaces are deliberately untouched — MCP tool descriptions and REST API error messages keep their current language (a stated non-goal). The two negotiation chains are independent and share no preference storage:

| Face | Negotiation chain | Default |
|---|---|---|
| Web UI | `lt-lang` cookie → header toggle button showing the target language (中 when in English, EN when in Chinese; sets the cookie, then reloads) → `Accept-Language` auto-detection when no cookie (zh* → zh, en* → en; no zh*/en* entry at all → the zh default) | zh |
| CLI | `--lang <zh\|en>` global flag (available on every subcommand) → `LT_LANG` env | zh |

- Both defaults equal the pre-M97 posture, so the default paths are zero-drift (the Web UI was Chinese; CLI prose was mostly Chinese — the M97-R4 erratum). `RUST_LOG` diagnostic logging stays English on both faces.
- Everything on the wire is the lowercase string `zh` / `en`; inputs are normalized before matching (`ZH`, `zh-CN` → zh), and unknown values fall back silently to the face default — never an error. `Accept-Language` parsing honors q values (RFC 7231: bare entries weigh q=1.0, first entry wins ties — M97-R2). Pure-JS pages auto-detect from `navigator.language` (browser side) while the server-rendered entries read `Accept-Language` — same priority shape, different detection source.
- Dictionary layout: Web UI **page content** lives in `static/js/i18n.js` — a hand-written JS dictionary (607 keys per language, zero new JS dependencies) with `t()` and `{name}` interpolation; the **server-rendered pieces** (shell `<title>` / `<html lang>`, the ui.rs fragments, the login three faces) live in `lingtai-server/locales/ui.yml` (83 keys); CLI output lives in `lingtai-cli/locales/cli.yml` (74 keys). Key-set guards lock zh/en parity on all three dictionaries.
- **rust-i18n 4** carries the two Rust-side YAML dictionaries — `_version: 2` one-file bilingual form, compile-time embedded, miss → zh fallback → the key itself; interpolation is `%{name}` (the JS side's `{name}` coexists, each documented at its call site). The two consumers differ in shape, each matching its concurrency model: serve is per-request multilingual, so every lookup passes the locale explicitly (`t!(key, locale = …)` — no global `set_locale`, which concurrent requests would trample); the CLI is process-level single-language, so the entry point resolves once (`--lang` / `LT_LANG` / default) and calls `rust_i18n::set_locale` globally. The `Lang` enum and the negotiation primitives (normalization, Accept-Language q parsing) are single-sourced in `lingtai-types::i18n` (moved there from the core crate's i18n module in batch 13b) — rust-i18n itself does no negotiating.

## 3. Data Model (What Is Stored)

The data model spans nineteen core tables: §3.1 gives the inventory, the ER skeleton, and the authoritative DDL; §3.2 the migration ledger v1..v25; §3.3 the memory lifecycle and state machine. The lifecycle governance of the raw layer (transcript retention, memory TTL, untrusted isolation, prospective triggers) lives with the distillation story in §7.8.

### 3.1 The Nineteen Core Tables (SQLite DDL authoritative form; PG mirrors the shape)

Inventory first, DDL after. Vector storage and the PG full-text index are deliberately outside this set (they are derived/rebuildable from the core tables).

| # | Table | Role |
|---|---|---|
| 1 | `memories` | The memory ledger itself (type/scope/status/confidence/sources + TTL column + prospective-trigger columns) |
| 2 | `memory_versions` | The version chain — full snapshots on every edit/status flip/rollback |
| 3 | `transcripts` | Raw Agent sessions (dream encode's raw material; tenant `owner` column) |
| 4 | `events` | The append-only audit stream |
| 5 | `scope_acl` | Explicit per-scope ACL rows (reader/writer/admin) |
| 6 | `dream_state` | KV store for dream watermarks and dedup memos |
| 7 | `gen_cache` | Server-side generated-artifact cache (currently L0 only) |
| 8 | `users` | User accounts (super-admin flag, soft-disable) |
| 9 | `user_tokens` | Multi-token credentials (hash-only, per-token label and optional TTL) |
| 10 | `memory_edges` | memory↔memory undirected edges (the memory-graph substrate) |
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
  last_accessed_at TEXT,          -- refreshed on retrieval hits via touch_accessed (recency input)
  expires_at TEXT,                -- v21 TTL column (NULL = permanent; TIMESTAMPTZ on PG)
  trigger_at TEXT,                -- v25 prospective due trigger (NULL = ordinary memory; TIMESTAMPTZ on PG)
  fired_at TEXT                   -- v25 one-shot trigger ledger (NULL = not yet fired; the dedup key)
);
memory_versions (                 -- version chain (edit/review/rollback all leave snapshots)
  id INTEGER PRIMARY KEY, memory_id REFERENCES memories(id),
  version_no INTEGER NOT NULL, snapshot TEXT NOT NULL,  -- full JSON snapshot
  actor TEXT NOT NULL,            -- human:<user> | dream | sync:<machine> ...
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
events (                          -- audit stream (append-only; the sole UPDATE exception =
                                  --   the purge anonymization rewrite: actor / whitelisted
                                  --   user.* payload.username -> human:purged:<sha8(u)> -
                                  --   rows are never deleted, append-only semantics hold;
                                  --   see §5 per-user lifecycle and §8.3)
  id TEXT PRIMARY KEY, kind TEXT, actor TEXT, payload TEXT, at TEXT NOT NULL
);
scope_acl (                       -- v6: explicit ACL rows
  scope TEXT NOT NULL, "user" TEXT NOT NULL,
  role TEXT NOT NULL CHECK (role IN ('reader','writer','admin')),
  PRIMARY KEY (scope, "user")
);
dream_state (                     -- v3: KV watermark/memo table (sqlite TEXT kv / pg same shape)
  key TEXT PRIMARY KEY, value TEXT NOT NULL
  -- Key families in use: enc:o:<owner> row watermark + enc:o:<owner>:t:<m>:<s>
  --   encoding-hash watermark (content-addressed dedup),
  --   pf:o:<owner> (incl. pf:o:team:<name>) profile watermark,
  --   lk:o:<owner> link watermark, ent:o:<owner> entity watermark,
  --   ea:<owner>:<hash16> same-judgment veto memo (content-addressed over the
  --   pending-names x canonical-set product - an unchanged set is not re-sent to
  --   the LLM), nm:/mj: merge memos, ug:<cluster hash> upgrade veto,
  --   pv:/gv: promotion/generalization vetoes, generation:watermark, decay_cursor,
  --   ingest:<agent>:<path> incremental-capture watermark (reused by ingest_sched),
  --   oauth:client:{id} OAuth dynamic-registration records.
  -- (audit has no watermark - each round samples independently at random)
);
gen_cache (                       -- v7: server-side generated-artifact cache (currently L0 only)
  cache_key TEXT PRIMARY KEY,     -- server-constant-derived (key shape in §9), no user input face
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
memory_edges (                    -- v11: memory↔memory undirected edges (canonical storage order)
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
  to_user TEXT NOT NULL,   to_machine TEXT,   to_agent TEXT,     -- injection routing keys (NULL = unrestricted)
  note TEXT NOT NULL,             -- JSON {state, decisions, next_steps, pitfalls} (all keys required)
  docs TEXT NOT NULL DEFAULT '[]',             -- JSON [{name, path?, content}] finalized snapshots
  memory_snapshots TEXT NOT NULL DEFAULT '[]', -- JSON [{id, type, title, body, src_scope}] inline snapshots
  session_refs TEXT NOT NULL DEFAULT '[]',     -- JSON [{machine, session_id}] (owner is always
                                                --   from_user, not stored)
  parent_handoff_id TEXT REFERENCES handoffs(id),  -- forward re-handoff chain
  status TEXT NOT NULL,           -- pending | accepted | done | cancelled
  created_at TEXT NOT NULL, accepted_at TEXT, closed_at TEXT
  -- idx_handoffs_inbox(to_user, status) / idx_handoffs_outbox(from_user, status)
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
  kinds TEXT NOT NULL DEFAULT '[]',  -- JSON array (empty = all kinds, prefix.* wildcards)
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
                                  -- two sources: the encode-embedded audit hook's new-entry
                                  --   suspicion / the audit_pass's unverifiable fallback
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
- PG full-text (v9, pg_search-specific): `idx_memories_bm25 ON memories USING bm25 ((id::pdb.literal), (title::pdb.jieba), (body::pdb.jieba), type, scope, status, created_at)` — `id::pdb.literal` serves as the tiebreaker and the filter columns are configured in one pass (paradedb allows only one bm25 index per table); tantivy escape-hatch mode skips the DDL but still records version 9 (a mid-flight switch to pg_search is self-healed and rebuilt by connect).

### 3.2 Migration Ledger v1..v25 (PG chain v1..v26 — the PG-specific v9/v24 land only on that side; numbering realigns at v10)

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
| v19 | webhooks event-delivery subscription table — url/secret/kinds JSON array (empty = all, `prefix.*` wildcard)/enabled/last_delivered_id delivery cursor (column semantics in the §3.1 DDL); pure additive, zero backfill |
| v20 | transcripts gains the `purged_at` tombstone column (semantics in the §7.8 retention block) |
| v21 | memories gains the `expires_at` TTL column + the `idx_memories_ttl` partial index (semantics in the §7.8 TTL block) |
| v22 | transcripts gains the `untrusted` flag + the conflicts adjudication table (semantics in the §7.8 untrusted block and §8.2) |
| v23 | transcripts segment-vector virtual table `transcript_vec` (sqlite-vec vec0, cosine — the M91 transcript retrieval channel's sqlite vector road; rebuildable cache, `IF NOT EXISTS` idempotent). **PG-side counterpart lands as its v24** — a pg_search segment BM25 index the SQLite chain does not record (the v9 precedent for independent backend numbering; the sqlite segment-BM25 form always goes through the facade tantivy TranscriptIndexer) |
| v24 | users gains `display_name TEXT` / `email TEXT` (NULL = unfilled — the Web UI user-profile face). The v8 CREATE TABLE already carries both columns (fresh databases reach the final shape directly), but the v16 users rebuild (token_hash moved out to user_tokens — SQLite cannot DROP an inline-UNIQUE column, forcing a table rebuild) produced a `users_v16` shape without them, swallowing the columns on fully-migrated libraries; this step claws them back at the chain tail (the v20 column_exists-guard precedent, idempotent — a present column is a no-op). **PG lands the same shape as its v25** (independent backend numbering, M83/M91 precedent) |
| v25 | memories gains `trigger_at` + `fired_at` (M96 prospective memory — the due-trigger moment and its one-shot ledger column, the mirror of v21's TTL: to-point surfacing vs to-point vanishing) + the `idx_memories_due` partial index (`WHERE trigger_at IS NOT NULL AND fired_at IS NULL` — only armed-not-yet-fired rows, the `idx_memories_ttl` partial-index precedent). **PG lands the same shape as its v26** (independent backend numbering — the M96 numbering yield: sqlite v24/PG v25 were already taken by the user-profile face, hence 25 here and 26 on PG) |

SQLite uses `PRAGMA user_version`, PG uses the `schema_migrations` table (no macros, hand-written migrations).

**Migration-chain truncation (2026-12-02, pre-release ruling)** — the project has never shipped a release, so there are no external legacy libraries to keep compatible. The PG side's 27-step historical chain (v2-v26) is abolished: a fresh database goes through a **single-step full baseline** (all tables in final shape → column normalization via idempotent `ADD COLUMN IF NOT EXISTS` → all indexes, recorded as one `SCHEMA_VERSION` ledger row). The SQLite side is folded to the **same two-phase shape** (batch 3): after two refusal guards only two states remain reachable — `user_version = 0` (fresh) runs the shared DDL full shape plus the idempotent initialization sequence in one pass (the historical per-step `version < N` gates are dead doors on that path and were deleted in the fold; each step's semantics live on in its `MIGRATE_vN` doc comment), and `user_version = SQLITE_SCHEMA_VERSION` (current) takes structural self-heal. Self-heal segments no longer touch the version ledger (structure repair is an ops surface, decoupled from migration history). A database at any intermediate version is refused by the minimum-version gate below rather than upgraded.

**Self-healing doctrine** — at connect/open, if the version ledger is ≥N but a table/column/index is missing → info log + idempotent rebuild in a single transaction (data is not recovered):

- v6/v7/v11/v13/v14/v15: a probe-missing table is rebuilt together with its indexes in one replayed transaction.
- v8 users: an empty table gets the bootstrap super-admin account rebuilt.
- v11 memory_edges: an emptied edge table is rebuilt by the link pass rescan.
- v13 handoffs: handoff notes are not recovered — lost active notes void the release, and recipients request a new note.
- v15 team_members/scope_meta: membership/tier rows are not recovered — re-grant / fall back to the default internal (a lost tier row falling back to internal is a drift toward openness, an acceptable self-heal semantic).
- v16 user_tokens: a probe-missing table — or a residual users.token_hash column — replays the v16 step to converge the shape; tokens themselves are not recovered (affected users log in again / get a token re-issued, same family as the v8 empty-table rebuild).
- v17→v18: a library upgrades in place imperceptibly; a probe-missing v18 entity_aliases table self-heals by replaying the CREATE (single idempotent statement, both backends — the alias mappings themselves are not recovered: the entity watermark is already past, so rows re-accumulate only from newly extracted memories).
- v9 pg_search mode: a missing `idx_memories_bm25` is verified and rebuilt (hard dependency of the BM25 channel; the tantivy escape hatch is not probed).
- v10: the column probe replays in a single transaction whenever the owner column is missing or either index is missing (ALTER only when the column is missing, indexes always run — guarding against a "half-healed" state).
- v_scope_visible (batch 3): a probe-missing visibility view on either engine is (re)created idempotently at connect — no version-ledger bump (the view is structure, not migration history; the four-channel semantics and the equivalence lock live in §4.7).

Version guards are two-directional: `user_version > SCHEMA_VERSION` (a newer library) refuses to open, and `0 < user_version < SCHEMA_VERSION` (a historical intermediate library) is likewise refused after the 2026-12-02 truncation — neither direction ever silently rewrites the ledger.

### 3.3 Memory Lifecycle and State Machine

![Memory lifecycle and state machine](images/memory-lifecycle.svg)

The machine in one sentence: new writes land **pending** and reach active only through human approval (the gated upsert-by-source branch aside — §5); dream outputs enter active directly; from active, decay hard proposals (180d unvisited and confidence<0.2) and the audit-unverifiable fallback push entries to **conflict** for human adjudication, merge/upgrade reconciliations archive the superseded original, and human archive is the terminal move — every transition leaves a version-chain snapshot, so any past state is rollback-reachable.

- **Effectiveness semantics for machine writes**: REST save / MCP `memory_add` always land pending; dream pipeline outputs are auto-approved straight to active; the upsert-by-source new-source branch remains the only other write surface landing active directly (panorama in §5, the require_approval gate in §5.2).
- Every edit (PATCH), status flip (status), and rollback (rollback) appends a memory_versions snapshot; actor records the identity (`human:<user>` / `dream` / `sync:<machine>`).
- user/feedback types never enter decay (the stability guarantee for profile raw material).
- **As-of reads**: the additive REST parameter `GET /api/memories/{id}?at=<RFC3339, timezone mandatory>` rebuilds **the row's form at time T** from the chain —
  - the first snapshot with `at > T` fetched directly (no replay; the snapshot-N "state before the N-th change" invariant survives rollback, so as-of crosses rollbacks correctly);
  - the response carries the additive keys `as_of` (normalized T echoed) / `as_of_version` (the hit snapshot's version_no, JSON null for the current row);
  - a quiet read that does not touch last_accessed_at; without `at`, byte-for-byte the current GET;
  - full parameter/error semantics and the known boundaries (the decay confidence blind spot / last_accessed_at exclusion / clock-rollback ordering) in [docs/api.md](api.md) §1.
- **Graphiti semantic alignment (honest)**: against Zep/Graphiti's bi-temporal model —
  - LingTai's as-of answers **"what did this memory look like at T"** on a single **system-time** axis ordered by change (the snapshot-chain row form);
  - a conflict/archived memory's on-chain snapshot `at` plays the role of Graphiti's `invalid_at` (soft invalidation keeps the row — conflict/archived is a status flip, the pre-flip form stays chained);
  - LingTai does **not** claim business-time "which facts were true at T" — that needs `valid_at` inside the memory body, a marked directional gap deferred as an independent line;
  - edge-level dual-time columns are likewise deferred (entity_relations carry only created_at — LingTai models change history as row-level snapshot chains, not edge attributes; a shape difference recorded as-is).

### 3.4 Time Range Comparison Semantics (`TimeRange`)

The `since`/`until` query parameters (memory list and search) normalize into a **closed interval on `created_at`** (not `modified_at` — the latter is disturbed by review/touch). Each bound must be RFC3339 **with a timezone**; parsing normalizes it into the fixed-width UTC form `YYYY-MM-DDTHH:MM:SS.nnnnnnnnnZ` (chrono `SecondsFormat::Nanos` — the very shape both backends write `created_at` in), so inputs expressing the same instant at different offsets collapse to one string and **lexicographic order equals chronological order**: SQLite pushes the bound strings down as TEXT comparisons directly; PG binds `DateTime<Utc>` natively against TIMESTAMPTZ (`since_dt`/`until_dt`). The one asymmetry is sub-µs handling: PG TIMESTAMPTZ has only microsecond resolution (sqlx encodes by truncating down), so the **lower** bound's sub-µs fraction is **ceiled up to the next µs** — flooring would relax the lower bound (rows inside the sub-µs slip window below the bound would be wrongly included by the PG SQL path while SQLite's lexicographic path excludes them, diverging the two backends), while ceiling keeps µs-aligned rows (PG `created_at` is always µs-aligned) judged identically case-by-case with ns-exact comparison, and ceil is idempotent on µs-aligned inputs. The upper bound keeps full ns precision — flooring an upper bound only tightens it, the same direction as lexicographic comparison, so both backends already agree there.

## 4. Identity and Access (How You Get In: the Gate)

Access control has two halves: **who you are** (authentication — five progressive forms, §4.1–§4.5) and **what you can see** (the scope namespaces, the row-level filter predicate, and the ACL/tier management surface — §4.6–§4.8). Four login forms stack progressively; an OAuth authorization layer rides on top and issues a fifth credential channel. Each step up is opt-in — the previous world keeps its behavior byte-for-byte. The figure carries the gate chain from an incoming request through the credential channels down to the tool-layer clamp on `/mcp`:

![Identity and authentication gate chain](images/identity-gate.svg)

### 4.1 The Five Authentication Forms and Credential Channels

Implementation home (batch 9): the four credential-bearing forms' supply lives in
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
| Multi-user (accounts in the users table) | users table (the super-admin creates accounts via `POST /api/users` / UI `/users`; legacy `[auth]` — note below) | token → `sha256` equality lookup on **user_tokens** (JOIN users with `disabled_at IS NULL`; also `expires_at` null-or-future) → username; `is_admin` = super-admin bypass; disabled rows invalidate immediately (all of that user's tokens at once) |
| LDAP login | enterprise LDAP/AD (`[auth.ldap]`, dual bind forms: direct-bind `dn_template` or service-account search `user_base`+`user_filter`) | username+password → LDAP bind verification → **JIT account creation** (never super-admin) or an existing same-name account → a token is issued into user_tokens; identity authority rests with the LDAP password — no source distinction |
| OAuth (authorization layer, not a login mode) | `[auth.oauth]` on top of the above | browser authorize+consent → JWT HS256 as a **fifth credential channel** (§4.5) |

Legacy `[auth]` note: the section was removed — legacy keys such as `tokens`/`admins` are rejected at the TOML parse layer, and an `[auth]` section with neither legal sub-key (`ldap` / `oauth`) present — i.e. an empty section — still fails startup with migration guidance attached.

Channel and credential semantics:

- **Three channels**: `Authorization: Bearer <t>` / `X-Lingtai-Token: <t>` headers; hitting `?token=<t>` once on any browser page exchanges it for an **HttpOnly SameSite=Lax** cookie.
- Bootstrap comparison is a constant-time XOR fold; the users-table path is a sha256 equality lookup on user_tokens (empty credentials early-return, skipping the probe); the same token hitting both sources logs a **warn at startup, not a crash** (bootstrap wins; 2^256 is theoretically unreachable); an empty-string auth_token fails startup (config errors must not be silent).
- The username whitelist is `^[a-z0-9][a-z0-9_-]{0,31}$` (no colons — the scope delimiter); the reserved name `default` cannot be created; the bootstrap token whitelist is `[A-Za-z0-9-._~+/=]` (user tokens are server-generated and always hex, naturally compliant).
- **401 (unauthenticated) / 403 (authenticated, unauthorized)** are strictly distinguished.
- Credential effective timing: bootstrap requires a config change + restart; user tokens take effect **immediately** on create/issue/revoke/disable/enable (no restart); `reset-token` = revoke **all** of that user's tokens + issue one new (the "reset = nuke" mental model holds under multi-token).
- **Multi-token semantics**: one row per token in user_tokens, each labeled (login label / `migrated` / `reset` / `created`, clamped at 128 chars) — one person, multiple machines, each machine logs in and holds its own token, none kicks another; single-token revocation is targeted by row id, idempotent 204; a deleted user's rows are cascade-cleaned before the users row (hand-written three-statement order, both backends).
- **TTL per login**: token TTL is **optional per login** — the `POST /api/auth/login` body key `expires_in_secs` / CLI `lingtai login --ttl-secs` (server-side clamp 60s..365d, default = permanent, zero drift; JIT account creation honors it too) — landing in `user_tokens.expires_at` and enforced at authentication; reset-token keeps issuing a permanent token.
- **Transport-face hardening**: `[server] cookie_secure = true` appends `Secure` to the login cookie (HTTPS reverse-proxy deployments; key in [docs/configuration.md](configuration.md) §1); startup warns once when no auth is configured on a non-loopback bind (the default `0.0.0.0:8420` qualifies — the intranet-trust positioning made visible, never fires for the authenticated forms); the nginx access-log recipe keeping `?token=` out of logs is in [docs/deployment.md](deployment.md) §5.

### 4.2 The Login Pipeline (implemented once, three faces)

REST `POST /api/auth/login` / Web UI `/login` form / CLI `lingtai login` over REST share one pipeline (the flow is carried by the figure above; the text keeps the semantics and boundaries):

- The auth middleware admits these login endpoints **unauthenticated** while `[auth.ldap]` is configured (one holds no token before logging in); unconfigured, `POST /api/auth/login` answers 404 outright and `POST /login` follows the UI-face fork described below; with auth off entirely, `/login` is not mounted.
- Error ladder: unconfigured `[auth.ldap]` → 404 (capability not exposed — zero drift); missing body fields 422; username whitelist/reserved-name 400 (checked before the LDAP call); wrong credentials 401; upstream unreachable/timeout 503 (honest upstream errors); disabled account 403 (no auto-reenable).
- Pass → JIT creation (audited `user.created`) or continue; token 32-byte hex, sha256 into user_tokens, audited `user.ldap_login` + `user.token_issued`.
- With `[auth.ldap]` configured, GET `/login` renders a username+password form (zero JS; success sets the auth cookie + 302 `/`); unconfigured, the page is the standing notice page, and POST is answered per caller — no credentials → the existing 401, valid credentials → 404 at the handler; the existing `?token=` exchange flow is unchanged (two UI login paths coexist).
- CLI `lingtai login [--label]` reads the password hidden (or `LINGTAI_PASSWORD`), writes the token to `[client] auth_token`, prints only the last 4 digits.
- Password handling (LDAP): never into logs, never into argv, never into audit payloads or error bodies (503 carries a generic message); each login opens one fresh LDAP connection, used and dropped (no pool), timeout default 5s. **Failed-login audit posture (M101 revision)**: REST 401s to token-carrying requests now land a `user.login_failed` event — throttled to one per token fingerprint per 5-min window (payload `{reason:"invalid_token", count, token_fingerprint}` — a sha256 prefix, never the token; repeats ride `count`); the password-form flow's wrong-credential answer stays event-less (its telemetry remains the LDAP server's logs — the recorded boundary narrows to the programmatic faces).

### 4.3 The User Management Surface

- The nine `/api/users` method endpoints (list/create/reset-token/disable/enable/delete/PATCH is_admin/tokens list/token revoke) + the UI `/users` page, super-admin only.
- Tokens from create/reset/login are returned or cookie-set once (plaintext never stored/logged/evented).
- Disabling/deleting the last super-admin row is rejected by a single conditional statement (409; enable is the exception and is always allowed; PATCH demoting the last super-admin including oneself → 409, same single-statement lock).
- Eleven `user.*` audit event kinds — created/token_reset/disabled/enabled/deleted/role_changed/token_revoked carry the target username (+ role_changed adds is_admin, token_revoked adds the row id); the login pair ldap_login/token_issued carries username + machine label (never a password), and token_issued additionally carries `expires_in_secs` (the clamped effective value) when a login TTL was requested (absent for permanent tokens). M101 adds two: `user.profile_updated` (the self-service `/api/me` PATCH and the super-admin face share the kind — the `actor` field distinguishes who acted; payload mirrors the request) and `user.login_failed` (the throttled auth-fail audit, posture above).

### 4.4 /mcp Direct Connection and Tool-Layer Identity Clamping

The historical super-admin-only direct-connection gate is retired — tool-layer identity propagation (auth_mw injects MemIdentity, extracted to the tools through rmcp extensions) plus the **scope/owner/row-level three-level clamp** holds the line:

- For a non-super-admin, scope is always `personal:<sub>` (an explicitly out-of-bounds scope → tool error invalid_params, the "identity clamp" message — never silently rewritten), session_capture owner is forced to the session sub, and the by-id direct-fetch tools sit behind a row-level gate sealing cross-library fetches.
- A normal user's credentials (JWT/static token/cookie) connecting directly are **usable under clamping** — the old super-admin-bypass hole is closed at the tool layer; super-admin direct connection stays free; no-auth stays fully open (zero drift).
- Normal-user Agents may still go through the local gateway (8421, REST identity holding that user's token — the full form for team/project shared-library reads/writes) or REST.
- Identity-aware self-check gates: the configured-owner self-check behind `memory_edit`/`memory_deprecate`/`memory_feedback` judges a non-super-admin session by the session identity (proposals/feedback on one's own rows are usable; a `[dream] default_user` ("default") not aligned to the account no longer blocks with "outside operator scope"); super-admin/no identity still judges by the configured owner.
- Event actor linkage: proposal/feedback/capture events from a non-super direct session carry the session username as actor, aligned with the REST `human:<user>` convention; no-identity/gateway sessions keep the "agent" status quo.
- Deferred: fine-grained team/project ACLs on the MCP face.

### 4.5 The OAuth Authorization Layer

OAuth is **not a fifth login mode** — it is an authorization layer stacked on top of the existing forms (the browser flow rides on the login session; the issued JWT is a fifth credential channel).

- `[auth.oauth]` present enables the built-in lightweight AS — authorization code + **PKCE S256** (plain rejected) + public-client dynamic registration (persisted in dream_state kv under `oauth:client:{id}` — no new tables) + a zero-JS consent page reusing the /login session (the LDAP form mode is the browser flow's full support face — a bootstrap-token-only mode has no form; that OAuth browser-flow broken link is a known deferred boundary).
- `POST /oauth/token` issues a **JWT HS256, 60min default** (`token_ttl_secs`; a value below 60 fails startup), its `super` claim following the authorizing identity's level; `Bearer <JWT>` is a **fifth credential channel** injecting AuthContext (is_super from the super claim, full REST ACL). Refresh tokens: the token endpoint's second grant branch (see [docs/deployment.md](deployment.md)).
- Direct-connection semantics: a normal-user JWT connects directly usable under clamping (see §4.4), a super-admin JWT stays free (the "eliminating the long-term-token distribution face for MCP clients" benefit preserved).
- Prerequisites: `[server] auth_token` present (auth off + the section present fails startup); the whole section absent = every OAuth face 404 / JWT channel inert (zero drift); `issuer` is derived from the Host header (a reverse proxy must pass Host through).
- A credential-less /mcp 401 carries a `WWW-Authenticate` resource_metadata discovery anchor. Fine-grained scope clamping stays deferred.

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
- Root names follow the username whitelist `^[a-z0-9][a-z0-9_-]{0,31}$` (no colon = guarantees a two-segment root; `_` is legal — the LIKE pitfall it dodges is laid out in §4.7).

### 4.7 Row-Level Filter Predicate (cross-ledger read gating)

List paths inject visibility at the SQL layer through the **`v_scope_visible` database view** (batch 3; created and self-healed on both engines, identical channel semantics). The view enumerates the full set of `(owner, scope)` pairs "viewer `owner` may see a row in `scope`"; the query-side clause is `scope IN (SELECT scope FROM v_scope_visible v WHERE v.owner = :u OR v.owner IS NULL)` — a single bind parameter `u` (the old second parameter `p = personal:<me>` is derived inside the view by channel (1)'s colon truncation; the NULL-sentinel rows are the tier channel's owner-independent visibility). Neither engine parameterizes views, which is why the owner parameter stays on the query side. The inline SQL below is the **semantic reference** — the frozen template the `v_scope_visible_view_matches_inline_template` dual_tests lock proves equivalent to the view on the same library and data (view ≡ template, drift-proof). Subtree matching uses **substr byte-exact equality**, not LIKE — `_` is a single-character LIKE wildcard and whitelist-legal (`a_b`), so `LIKE 'team:foo_bar:%'` would over-match the `team:fooXbar` subtree; substr equality is byte-exact and wildcard semantics never apply:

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
- Hybrid retrieval over-fetches on both roads (BM25/knn) and applies the same-semantics in-memory predicate before fusion (`ScopeView::is_visible` is the isomorphic decision tree; the view/in-memory two expressions × sqlite/pg two backends are locked four-way equivalent by parameterized tests).

**scope prefix syntax.** `?scope=team:eng*` with a trailing star = recursive prefix (matches `team:eng`, `team:engops`...); no trailing star = exact equality. Empty star / pure star → 400. REST list/search and the MCP `memory_search` scope parameter share the same syntax (syntax inside the value, wire untouched).

### 4.8 ACL and the Management Surface

`/api/acl` (GET list / PUT·DELETE `/api/acl/{scope}`) is **super-admin only**. The UI `/acl` page carries the same authority.

The membership & tier management surface (all additive, all super-admin, the same gauge as /api/acl and /api/users; the no-auth trust state passes through like every existing management face):

| Endpoint | Semantics |
|---|---|
| `GET /api/teams` | Team-root aggregation (distinct: team_members roots ∪ scope_meta's `team:` roots, ascending), rows `{team, members, visibility}` (missing row = internal) |
| `GET /api/teams/{team}/members` | Member list (`(team, user)` ascending, passed through in DAO order) |
| `PUT /api/teams/{team}/members/{user}` body `{role}` | UPSERT member (the first member implicitly creates the team; 200 returns the row DTO; write-side whitelist gate: team root name and user name follow the username whitelist) |
| `DELETE /api/teams/{team}/members/{user}` | Delete row (idempotent 204) |
| `GET /api/scope-meta` | All tier rows (scope ascending, passed through in DAO order) |
| `PUT /api/scope-meta/{scope}` body `{visibility}` | Set tier (200 returns `{scope, visibility}`; ceiling-validated, violations 409) |
| `DELETE /api/scope-meta/{scope}` | Delete row = back to the default internal (idempotent 204; the project side is validated as a tier-change to internal) |
| `PUT /api/project-team/{project}` (existing mount) | Attach/rewrite the mapping (ceiling collection point 3) |

- **Permission gates**: two 403 faces — `"teams"` (the member face) / `"scope-meta"` (the tier face), reusing the `management_denied` base, 403 bodies same-source (`{"error":"forbidden for scope <face> as admin"}`).
- **UI (zero JS)**: the `/teams` page — member roster + tier-setting forms + ceiling-409 detail display; the three form write paths run the same validation as REST (bypass face sealed), 303 PRG.
- **Audit event family**: `team.member_added` / `team.member_removed` / `team.member_role_changed` / `scope_meta.visibility_changed` (minimal payloads: target team/user/visibility; failures warn only and never block the main operation); project_team events reuse `project.team.set`. The frozen `/api/stats` five keys are untouched (new kinds replay via events/events_tail only).

**The ceiling's four collection points (GitLab-style monotonicity).**

Invariant = a mapped project's tier must be **≤** its team's tier (openness partial order internal > private). **Both sides of every write are validated**; violations answer **409** with the violating details in the body, **no cascade, no silent rewrite**:

| # | Write point | Validation |
|---|---|---|
| 1 | `PUT /api/scope-meta/project:x` tier change | Look up the mapped team; a target tier more open than the team → 409 (naming the mapping) |
| 2 | `PUT /api/scope-meta/team:eng` tighten to private | Reverse-look-up projects mapped to the team; any more open (internal) row → 409 (listing what must tighten first) |
| 3 | `PUT /api/project-team/{project}` attach a new mapping | Target team private and the project tier more open → 409 |
| 4 | `DELETE /api/scope-meta/project:x` (back to the default internal) | **Validated as a tier-change to internal** — deletion drops the ledger face back to the default, equally a write point that can break the invariant (team-side deletion is exempt — falling back to internal can never violate) |

409 shape: `{"error": "ceiling violation: project visibility must not exceed mapped team (spec §4)", "violations": [{"project": "<slug>", "team": "team:<name>"}, ...]}`.

Boundaries: an unmapped project sets tiers freely (no ceiling); `personal:*` is rejected (400); explicit ACL rows override tiers; on the promote chain internal → private is the tightening direction and always legal (an inverted state cannot exist from the root).

## 5. Write Paths and Effectiveness (How You Get In: the Road)

Three entry paths govern how anything becomes effective, and the figure carries them: **human/agent faces always land pending** (REST save, MCP `memory_add` — they reach active only through human approval); **the dream pipeline auto-approves straight to active** (§7.3); **agents editing existing memories go through the proposal gate** (§8.2 — the target row stays untouched until a human applies the proposal). The safety net underneath all three is the rollback-able version chain plus the replayable events audit.

![Write paths and landing states](images/write-paths.svg)

### 5.1 Write-Surface Panorama (who writes, landing in which state)

| Entry | Landing |
|---|---|
| REST `POST /api/memories` (save) | Always **pending** (the review contract); with `[governance] extract_on_add` on (M102), a qualifying long body is first split into N atomic facts that land pending individually — the raw body row is not stored (the response's first row + additive `extracted_ids` represent the batch; failure/<2 facts falls back to the raw single entry) |
| MCP `memory_add` (direct / gateway) | Always **pending** (hardcoded in direct.rs; same M102 extraction as the REST row above — one `DirectBackend::add` single point serves both faces); **unauthenticated deployments** default-inject AutoReviewPolicy min=0.5 (self-reported confidence ≥0.5 auto-approves to active; explicit `[governance] auto_approve_min_confidence` wins; procedural is always exempt — R-B15-2) |
| dream encode/upgrade/profile/audit output | **Directly active** (the auto-approval policy — the four pipelines take effect with zero human touch + `memories.approved` events; merge archives the earlier entry on equivalence-merge) |
| dream entity pass | Produces **entities/entity_relations/entity_aliases three-table rows** (not memory writes; the disambiguation step additionally lands alias rows, source=`dream.entity`; the entity surface does not filter memory status — relations are ledger facts of the extraction surface, and archived/conflict provenance memories are weighed by the consumer) |
| The on-write audit hook (inside encode) | supersede → the new entry active + the old entry archived; new_suspect → conflict into /review. **Source-asymmetry gate (R-B15)**: a dream-sourced new entry may not directly archive a human-curated old one (sources without dream pointers) — the supersede downgrades to new_suspect (human review); read failure of the old entry fails safe into review |
| REST `POST /api/memories/upsert-by-source` **new-source branch** | **The only write surface that may land active directly** (required by watch sync's mtime arbitration semantics) — gated by require_approval (see below) |
| The same endpoint's update branch / `PATCH` (edit existing) | Keeps the old state (edits are rollback-able via the version chain, no gate) |
| MCP `memory_edit` / `memory_deprecate` + REST edit-proposal / deprecate-proposal | Creates an independent **pending proposal row** (full-content snapshot; `sources` carries `lt:edit:` / `lt:deprecate:` pointers to the target) — the target row is untouched while the proposal is open; proposal rows are not retrievable (the pending filter covers them), same as any pending write |
| `POST /{id}/status` / rollback | Human adjudication actions themselves |
| UI forms | All of them edit/adjudicate/rollback (no create form) |
| `POST /api/capture` / MCP `session_capture` | transcripts/events (not memory writes); both go through the Lingtai facade's `capture_transcript` as a single point — three-state adjudication (Unchanged/Growth/Rewrite, pure byte comparison) + on Rewrite with `[dream] invalidate_on_rewrite` (default true), old-source memories are **soft-invalidated** to conflict (`memories.invalidated` event audit; behavior identical on the REST and MCP direct sides; REST always 204, MCP replies "ok" unchanged) |

**Batch-15 semantic revisions (R-B15-1/2/3)**: (1) the **default retrieval visible set is active only** — pending exits the default recall of all four retrieval roads (tantivy / pg_search / PG KNN / MCP+REST passthrough); explicit `status=pending` queries remain for the review/CLI management faces; the due-fire gate already carried `status='active'` on both backends. (2) L2 generalization (`[dream] generalize_require_approval`, default true) lands **pending** for human review — the team-wide trust boundary gets a human gate (pending skips the on-write cross-check; `false` restores the confidence route). (3) Batch adjudication: `POST /api/memories/status-batch` (≤100 ids, per-item results). (4) promote judge/share same-view: full text to the judge, redacted full text lands (no truncation split). (5) link verdicts anchor by chunk-local `idx` echo — positional alignment retired.

### 5.2 The require_approval Write Gate

```toml
[governance]
require_approval = ["team:*"]   # scope prefix list; default empty = status-quo direct pass (zero drift)
```

- Prefix semantics match retrieval's trailing star (`team:*` matches `team:eng`); empty-string/pure-star entries **fail startup**.
- Matched **new writes** (functional landing spots = upsert-by-source new-source / watch push) land **pending** for human review — anti-poisoning: team-scope sync writes are no longer review-exempt.
- **The super-admin is equally gated** (governance switches do not discriminate by identity); for the always-pending faces the gate is semantically redundant.
- watch hitting the gate: push lands pending, pull only pulls active → no sync before approval (the expected governance behavior).
- Bypass matrix (13 entries verified one by one): no bypass and no over-reach — the only `MemoryStatus::Active` creation point in all production code is the gated upsert branch; dream system writes bypass REST and are untouched by user gates, and users have no path to borrow dream as a bypass.

## 6. Retrieval (How It Is Read)

Reading has a core pipeline and two derived consumption faces: §6.1 walks the hybrid pipeline, §6.2 the parameter defaults and calibration conclusions, §6.3 the time filtering; §6.4 (the L0 rolling summary) and §6.5 (the generate artifacts) are the read faces Agent clients actually consume; §6.6 covers the transcript retrieval channel (M91) — the raw-session layer's own hybrid search, off by default.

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
        │                                                                         ├─ pre-fusion filter: row-level ACL
        └─> vector knn (pgvector HNSW <=> SQL push-down                     │   + scope (exact/prefix) + time
            / sqlite-vec MATCH k per-candidate) ──candidates ───────────────┘   (pgvector: WHERE fully pushed down)
                          ↓
              RRF fusion: score = w_bm25·1/(k+rank_bm25) + w_vec·1/(k+rank_vec)
                (k default 60; road weights default 1.0/1.0 equal - zero drift:
                 0 = the road contributes nothing, negatives clamped to 0,
                 NaN is an error, inf is legal)
                          ↓
              weighting: final = rrf × (1 + w_r·exp(-Δdays/τ) + w_c·confidence) × w_type
                Δdays from last_accessed_at (refreshed by touch on retrieval hits);
                w_type from [search.type_weights] (no sub-table = all-1 identity)
                          ↓
              (optional) Reranker precision pass (format = tei default | cohere):
                the pre-weighting top rerank_top entries go to POST {base}/rerank,
                the response is re-seated as (input index, score) sorted by score
                desc; the reranked text defaults to title+\n\n+body ("meta" appends
                \n[created date] tags: ...)
                          ↓
              truncate to limit and return
```

(There is no third graph-retrieval road: an RRF road over memory edges once measured negative on real corpus and was abolished — the reading is quoted in §7.6; `graph_weight`/`edge_weight_floor`/`rrf_add_road`/`graph_rank` do not exist in the current code.)

- **BM25 road (single wiring point)**: `StoreBackend` gains `bm25_native() -> bool` and `bm25_search(query_tokens, filter, cap)` —
  - **None = no built-in channel, the facade falls back to local tantivy** (sqlite always false / the PG escape hatch); **Some = backend-owned** (pg_search mode); **Err = error channel**, SQL failures propagate as-is fail-closed, never swallowed into degraded service;
  - query strings are pre-tokenized via `Indexer::tokenize_query` (same jieba-rs lineage as the indexing side);
  - in pg_search mode the pre-fusion filters (status/scope trailing star/type/created_at/row-level ACL) all push down into SQL WHERE; an empty token array = 0 hits;
  - in pg_search mode all tantivy writes are skipped and dream similarity searches reroute to `Lingtai::bm25_search`.
- **Cross-backend equivalence criterion (set-level)**: the same data under the same query yields equivalent hit-id sets; BM25 scores and ordering need not match bit-for-bit (RRF only takes rank). pg_search mode has no highlighting; the snippet falls back to `excerpt_plain` (first 100 characters of the body).
- **over-fetch CAP** = `min(200, max(recall, 3×limit))` (recall = the two roads' recall slots, `[search] hybrid_recall` default 30; the unfiltered branch uses bare slots):
  - while scope/time filters are in flight both roads widen their windows, filtering happens before fusion, and truncation semantics stay consistent with the row-level-gate doctrine;
  - when **private roots are in flight** (scope_meta holds private rows) the visibility predicate counts as a filter in flight and both roads (the fusion road and the pure-BM25 degraded road) widen their windows by the same multiplier/cap — the smaller the visible subset's share, the wider the window, widening until `limit` fills (an identity merge into the existing view trigger — zero new behavior).
- **tags multi-value filter (M99, REST-only)**: `MemFilter.tags` (comma-separated, within-list OR) joins the same closed loop as NOT/time — the candidate assembly retains only rows whose tags array contains any listed value (the candidate set is the filtered set), so the BM25 road flips to membership filtering and the vector road's by_id assembly drops misses automatically; `KnnFilter`/pg_search SQL/the tantivy query tree stay frozen, and tags in flight triggers the same over-fetch widening + fail-closed degradation split as the other candidate-side filters. The list face (`GET /api/memories?tags=`) takes a different road entirely — the predicate pushes down into the shared query IR on both backends.
- **Deferred**: tantivy boolean-filter push-down (composing per-request boolean filters into the index query — symmetric to the pg_search SQL push-down, zero materialization); trigger condition: private deployments' coverage share grows past what widening can compensate.
- Degradation: no `[llm.embedding]` → pure BM25; no reranker → no reranking; vector dims must match the model (`dims` default 1024).
- **explain**: `/api/search?explain=1` attaches `{bm25_rank?, vec_rank?, rrf, recency_boost?, confidence_w, final}` to each hit (fields for missing roads are simply absent; identity tests lock this in). REST-only optional parameter.
- **Hit-level citation (`SearchHit.sources`)**: the core hit struct carries a `sources` provenance-pointer list (serde skip-empty — an empty array grows no key, wire additive zero-drift; `explain` likewise skip-None aligned).
  - Backfilled at the two facade choke points: the fusion road assembles from the by-id candidate metadata, zero extra queries; the pure-BM25 degraded road batch-fetches `memories_by_ids` ≤limit after truncation, failure warns and leaves empty — availability-side degradation.
  - The tantivy / pg_search engine roads construct it empty for the facade to fill (both tracks equivalent); the sync-contract face and dream's `bm25_search` keep sources permanently empty (no provenance consumer there).
  - REST/MCP consumer faces still return MemoryDto (which has carried `sources` all along) — this field closes the core-struct completeness gap so direct SearchHit consumers need no second `source_view`/per-id get (conclusion-level citation, the Honcho form).
- **The edge layer today**: `memory_edges`, the dream link pass, `/api/graph`, and the AGE/Neo4j projections are unaffected shared infrastructure — retrieval carries no graph ranking road; storage and the explicit query surfaces were never touched.

### 6.2 Parameters and Calibrated Defaults

`[search]` parameters and defaults:

| Key | Default | Meaning |
|---|---|---|
| `recency_weight` | `0.1` | freshness weight w_r in the weighting formula |
| `confidence_weight` | `0.0` | confidence weight w_c in the weighting formula |
| `recency_tau_days` | `30` | freshness decay constant τ (days) |
| `rrf_k` | `60` | RRF fusion constant k |
| `bm25_road_weight` | `1.0` | BM25 road weight |
| `vec_road_weight` | `1.0` | vector road weight |
| `rerank_context` | `"plain"` | rerank text form (plain / meta) |
| `rerank_top` | `20` | entries sent to the reranker |
| `hybrid_recall` | `30` | the two roads' recall slots |
| `query_rewrite` | `false` | LLM query-rewrite switch |
| `query_rewrite_roads` | `"bm25"` | roads the rewrite feeds (bm25 / both) |
| `transcript_enabled` | `false` | transcript retrieval channel master switch (M91 — §6.6; off = the channel, its additive `transcript_hits` block, and all four mechanisms are absent) |
| `transcript_top_k` | `20` | the transcript channel's own recall/return window (0 clamps to 1; capped at 200) |
| `transcript_budget_tokens` | `16000` | `transcript_hits` token budget — snippet chars/4 per segment, tail-trimmed when exceeded |
| `adjacent_w` | `0` | adjacent-segment expansion window (±w neighbors ride along, not occupying top-k slots; 0 = off) |
| `[search.type_weights]` | no sub-table | type weights w_type (no sub-table = all-1 identity) |

Calibration conclusions (synth-zh-100 / seed 42 measured + the public-benchmark LOCOMO experiments; the README tuning guide holds the full tables):

- All weights off (0/0) is the eval global optimum, but the default recency weighting is part of the frozen default behavior → take the optimum inside the default-compatible domain, **0.1/0**.
- **w_c is a measured harmful factor** (0.1 alone pushes lexical recall@5 down to ~0.84); k×weight interactions exist (at k=600 + 0.2/0.2, R@5 collapses to ~0.41). Change parameters with same-seed eval A/B (injected via `LINGTAI_EVAL_EXTRA_TOML`).
- Public-benchmark (LOCOMO) findings: hybrid_recall 30→100 is a negative gain in both arms (the default 30 is empirically backed); rerank_top 20→50 makes zero difference; the MMR selection stage was repealed after the real-corpus C1 ablation came back negative on every λ (2026-12-02, testing.md §C1).

### 6.3 Time Filtering

- `GET /api/memories` and `GET /api/search` accept optional `since` / `until`: RFC3339 **must carry a timezone**; illegal or timezone-less → 400; **closed interval**; target column **created_at** (memory formation time — modified_at is polluted by review/touch and is not business time).
- Timezone normalization: inputs normalize to UTC fixed-width strings before parameterized binding (parameterized throughout, no injection surface); +08:00 and Z at the same instant yield the same result (measured on both backends).
- Sub-µs edge: PG timestamptz encoding truncates to µs while SQLite ns lexicographic order is exact → on the since side the PG binding layer **rounds up to the next µs**; both backends and both roads (knn/BM25) judge identically (the cost is that rows inside the sub-µs sliding window are consistently excluded; noted in the contract documentation).
- MCP `memory_search` does **not** take time parameters (wire frozen, following the explain REST-only precedent).

### 6.4 The L0 Session Summary Layer

The **rolling summary of recent sessions** that has not been reviewed — the bottommost context layer of generate output (clearly distinguished from the review layer):

- `GET /api/l0` (an authenticated global gate, reader+; `[gen] l0=false` → 404): returns `{summary, sessions, generated_at, cached}`.
- Input: **owner-based scoping** — the window filters by the requester's identity (owner = the token's username; no-auth mode is always `"default"`; unrelated to the `[dream] default_user` config — L0 is a ledger view, not a memory-store view), taking the requester's own most recent `l0_sessions=8` sessions — deduped by (owner, machine, session_id), at descending; other people's rows neither enter the window nor occupy slots; zero own rows returns the empty-summary shape.
- Pipeline: input redact → a Chinese system prompt (constant) → the LLM ≤ `l0_lines=15` lines → the output redacted again + the line count clamped.
- Cache (the gen_cache table): fingerprint = the FNV-1a hash of the selected N rows' (id,content) + N (re-capturing the same session changes the fingerprint and triggers a recompute; at does not participate — immune to clock perturbation); on a hit it replays directly without touching the LLM.
- On LLM failure the endpoint **reports 503 honestly** (three paths: chat unconfigured / upstream error / empty output); the generate side drops the segment and does not block.
- cache_key is server-side constant-derived (`l0:o=<owner>:s=8:l=15`); query-parameter injection is fully ignored; POST is 405.

### 6.5 Generated Artifacts (`lingtai generate`)

CLI generate pulls and generates over REST — one sedimentation, multi-client distribution: agents-md for generic Agent clients, claude-md for Claude Code's natively-loaded project instructions, cursor-rules for Cursor, skill-md for Claude Code and the agentskills.io-compatible ecosystem, finetune-data for embedding-model training. Output defaults: agents-md `./AGENTS.md`; claude-md `./CLAUDE.md`; cursor-rules `./.cursor/rules/`; skill-md `./.claude/skills`; finetune-data `./finetune-data.jsonl`.

- **agents-md**: meta info + a `## Recent Session Summary (L0 · unreviewed)` section (when L0 is available) + semantic/procedural memory listings (pulling `/api/memories?type=semantic|procedural&scope=`) + **two project-sharing sections**:
  - `--project <slug>` pulls `scope=project:<slug>` semantic/procedural and appends a project-shared section (defaulting to the basename of $PWD, the same gauge as the hooks session-end project column);
  - **a `## Active handoff notes addressed to me` section**: pulls `GET /api/handoffs?direction=in&status=pending,accepted` (the inbox) and filters by the **injection routing keys** — a note is injected only when `to_machine` is NULL or == `--machine` and `to_agent` is NULL or == `--agent` (NULL = unrestricted; `--machine`/`--agent` default to None = unrestricted routing, **no implicit hostname probing** — hostname drift would break routing reproducibility);
  - each note lists the from-workstation annotation / a four-field note summary / the docs roster / the count of drill-down-able sessions / the note's id.
- **claude-md** (back-injection): byte-identical rendering to agents-md (same sections, same best-effort L0/project/handoff pulls — locked by a byte-equality test on the section content), but the file-level write is **marker-section merge** semantics:
  - generate converges exactly one `<!-- lingtai:memories -->…<!-- /lingtai:memories -->` section and never touches anything outside it — CLAUDE.md's ecological slot is a human-and-agent co-written file, so user-authored content is preserved verbatim;
  - the same convergence algorithm as install's memory-spec section in `~/.claude/CLAUDE.md`, deliberately different marker names so install and generate never strip each other's section;
  - agents-md keeps whole-file overwrite (its slot is a pure generated artifact, the round-trip design).
- **cursor-rules**: one `.cursor/rules/` file per active memory (no L0/project-share/handoff sections; those requests are not even sent).
- **skill-md**: each active **procedural** memory becomes one skill directory `<out>/lingtai-<id>/SKILL.md` (semantic does not enter the skill surface — it is "what", not "how"); frontmatter carries exactly the agentskills.io open standard's two required keys `name` (`lingtai-<id>`) / `description` (headline capped at 300 chars, YAML-quote-escaped against injection).
  - Governance fully reuses the memory flows: active-only (approval = the existing pending→active gate), content revision = the proposal flow, versioning = memory_versions.
  - Clean-then-build — stale `lingtai-` prefixed directories are recycled before writing, so the tree is always a snapshot of the current active set (rerun generate to re-sync; snapshot, not a subscription); known boundaries and Claude Code wiring forms in [docs/api.md](api.md) §5 and [docs/integrations.md](integrations.md) §4.2.
- **finetune-data** (the embedding-selection data pipeline): `lingtai generate --target finetune-data` exports a FlagEmbedding-format training JSONL from active memories (LLM-generated queries via `LINGTAI_FINETUNE_CHAT_TOML` + retrieval-mined hard negatives); the training itself is external — recipe in [recipes/finetune-bge-m3.md](recipes/finetune-bge-m3.md).
- **Zero-drift hard assertions**: with no active notes, the agents-md output is byte-for-byte unchanged; with generate parameters defaulted, the existing behavior is byte-for-byte unchanged (frozen compatibility threshold).
- Pulls carry a LIST_LIMIT cap; on a hit, a stderr truncation warning appears (non-blocking). No cache-invalidation concerns: agents-md is generated live; gen_cache is L0-only.

### 6.6 The transcript retrieval channel (M91)

The raw-session layer as a **first-class retrieval citizen** (Zep episode / Letta conversation lineage) — a third searchable surface alongside memories and the entity graph, off by default (`[search] transcript_enabled = false`, zero drift):

- **Retrieval unit = the ingest segment** (`-wNNN`, 30min/20-message windows). Segment content carries a hybrid index on both backends: tantivy + sqlite-vec (sqlite) / pg_search + pgvector (PG); writes ride the capture single point (`index_transcript` / `deindex_transcript` — rotation, M83 purge, and M56 erasure all stay in sync; the index is a rebuildable cache). `untrusted` segments (R-M91-3) and the docs key domain `-pNNN` (R-M91-7) stay out of the index by default.
- **In-channel fusion only**: the transcript channel runs its own BM25 + vector RRF (k=60 default). **No cross-layer RRF with the memory channel** (§7.6's negative reading generalizes: a third road pollutes ranking).
- **Envelope, not fusion**: `/api/search` and `memory_search` return `transcript_hits` as an independent context block after `hits` — own `transcript_top_k` (default 20) and own token budget (`transcript_budget_tokens`, default 16k, tail-trimmed with the first segment guaranteed; adjacent segments go first when trimming). Storage errors drop the block fail-open (the M47 graph_hits precedent).
- **Three mechanisms** (AML ablation-inspired, default off/neutral): date annotation (natural-date prefix + relative-time annotation, deterministic rules — `timeannot` single source), adjacent-segment expansion (`adjacent_w`, ±w neighbors ride along without occupying top-k slots), framework labels (`<past_conversation index="k">` wrapping — also an injection-defense dividend for consumer models). Ablation readings and the default-on verdicts: testing.md §2.1's M91 block. The fourth M91 mechanism — session-level two-stage rerank (`session_weight`) — was removed 2026-12-02 after the ablation read negative (−0.38pp) and the seven-product industry survey found zero adoption.
- **The dual-layer on-demand mechanism (R-M91-2)**: the server-side waterfall ("query the raw layer only when distilled hits seem insufficient") was rejected — the sufficiency judgment is unreliable (starwingMem's same-scenario LLM sufficiency check measured 72%/64% false negatives) and the high-confidence-but-incomplete silent miss is exactly the target scenario. What ships instead is **parallel return + layered ordering + independent budgets** on the server, with **agent-side pointer drill-down** (`memory_search` → `source_view` over the `lt:t:` family, the MemGPT/ReFind lineage) as the complementary second layer — the two recorded as one dual-layer on-demand mechanism.
- Write face: `POST /api/transcripts` (api.md §1.4) is the additive REST write entry (eval pipeline and bootstrap forms); owner is identity-resolved, never client-declared.

### 6.7 The MCP skills supply face (M95)

The procedural-memory skill distribution gains a third consumption channel: **DB supply over the MCP Skills extension (SEP-2640)** — every active procedural memory is projected live as an MCP skill served through `skills/list` / `skills/get` / `resources/list` / `resources/read`, no landing directory involved (method semantics in [docs/api.md](api.md) §3.1; gate key `[mcp] skills_supply`, default true). The channels of one `render_skill_md` single source: generate `skill-md` output (files) / the `skill_read` tool / **the MCP skills supply face** — byte-identical across the three (the hooks' `lingtai skills` injection rides the same renderer too). Supply semantics: identity clamping via the `supply_scope` single point (`skill_list` semantics), caps at the newest 100 skills and skips SKILL.md over 100KB — both fixed constants, api.md §3.1.

- **Why DB supply, not rmcp's SkillCatalog** (spec `2026-11-30-lingtai-mcp-2026-07-28-skills.md` §3.1, three reasons): the directory-tree form cannot do per-owner filtering (MemIdentity — every client would share one global snapshot); a landing tree is a **second fact source** (violates the serve-is-the-sole-write-point doctrine); a directory snapshot + explicit reload carries a staleness window — DB supply is always live (an edit reaches the next list with no reload step).
- **The event subscription channel** (the M95-T3 harvest of M94's `subscriptions/listen` base): the listen loop cursor-polls `list_events_since` (1s tick — the same primitive the webhook delivery face and `GET /api/events` consume) and maps the four supply-relevant event kinds — `memories.approved` / `memories.invalidated` / `memory.edit_applied` / `memory.deprecate_applied` (dream pipelines, rewrite linkage, and the M51 proposal applies) — to notifications: `notifications/resources/list_changed` for list-shape changes (batch-deduped, edge-triggered) and per-URI `notifications/resources/updated` for clients who subscribed to a skill URI (`resourceSubscriptions` opt-in; the event payload's memory ids — `memory_id` ∪ `target_id` ∪ `memory_ids[]` — map back to `skill://lingtai-<id>/SKILL.md`). Notifications gate on the subscriber's own supply face (the R-M95-F-2 final-review fix: the listen loop opens with the supply-scope identity chain, extraction is limited to the four kinds, and an event's extracted ids must intersect the subscriber's `supply_skills` face before any frame is sent; an accepted filter with neither promise nor per-URI subscriptions short-circuits to cancel-wait). Advisory semantics — no delivery guarantee; a missed push recovers by re-listing or re-subscribing (deliberately a different path from the webhook face's retry machinery). The cursor-polling implementation is the recorded O-4 ruling.

## 7. Dream Distillation and Evolution (How It Grows)

dream (`lingtai-dream`) turns raw sessions into layered memory offline: eleven passes run in order, every output auto-approved, with the rollback-able version chain and the replayable events audit as the safety net. §7.1 covers scheduling, §7.2 LLM routing, §7.3 the approval policy, §7.4 the pass-by-pass catalog, §7.5–§7.7 the entity-graph story, the empirical readings, and stats/kill switches; §7.8 closes with the lifecycle boundaries — transcript retention, memory TTL, untrusted isolation, and prospective triggers.

![Dream eleven-pass flow](images/dream-passes.svg)

### 7.1 Scheduling and Round Identity

- Scheduling (`dream_sched`, `[dream] schedule_secs = 3600` default) runs one round in the order: encode → audit → upgrade → merge → profile → decay → feedback → link → entity → promote (10 pass functions + **cross_check**: an on-write hook built into encode, not an independent pass slot). The serve-side scheduler dispatches by iterating `lingtai_dream::PASS_ORDER` (table-driven since batch 12 — the order has exactly one consumption point).
- Without `[llm.chat]`, LLM-level stages auto-skip (one startup warn, not a flood); decay is pure rules and runs as usual; link without chat degrades to rule edges and still runs (needs an embedder).
- **redact defaults on** (`[dream] redact = true`): double filtering on the LLM input side and the produced body; false = pass-through — link always redacts LLM input regardless of this switch (conservative bias); promote's judgment input goes through this switch (redact first, then truncate at 120/480 chars). Replaced markers are **self-explaining** (`[REDACTED:<class>（此处原为敏感信息，已由系统脱敏移除）]`, single `redacted_marker` template) and encode pairs them with a redact addendum on the system face plus a conditional user-message note — the three-piece set that stops the encode model from abandoning redacted segments wholesale (M106c; experiment matrix and readings in testing.md §1.6).
- **Run identity (`run_id`)**: the scheduler mints a lowercase ULID at each round's head and sets it as the facade's run context —
  - every event the round's passes write through `Lingtai::append_event` (dream.* reports plus in-pass conflicts.opened / memories.approved) carries the same additive `run_id` payload key — one round = one run, rounds naturally isolated;
  - the context clears at the round's tail: events outside a scheduler round (REST/MCP user faces, login/ingest/retention/webhook schedulers, manual adjudication) and the CLI direct-run path carry no run key, byte-identical with history;
  - the read face is `GET /api/dream/runs` (+ `/{id}` detail) — events grouped by run_id into run rows (no synthetic runs for pre-run_id history).

### 7.2 LLM Routing — Small vs Main (`[llm.chat_small]`)

`dream_sched` builds a two-client `DreamChats` (discriminative/extraction vs generative tiering, the Graphiti convention — discriminative passes are short-verdict calls that a cheap model serves; the passes that author memory bodies keep the main model's quality).

- Invariant: **small is Some iff main is Some** — unconfigured, or configured but invalid (single warn), small falls back to the main client's same Arc instance (zero drift: not configuring it is byte-identical); both None without `[llm.chat]` = no dream.

| pass | client |
|---|---|
| encode — summarization body | main `[llm.chat]` |
| encode → **cross_check** hook (on-write contradiction adjudication) | small `[llm.chat_small]` |
| audit (sampling cross-check) | small |
| upgrade (semantic distillation) | main |
| merge (equivalence adjudication) | small |
| profile (user/portrait summarization) | main |
| decay | no LLM (pure rules) |
| link — LLM confirm stage (no chat → rule edges) | small |
| entity (triple extraction + disambiguation) | small |
| promote (L1/L2 eligibility judgment) | small |

The scheduler-started info log carries the additive `chat_small` field (whether explicitly configured); retrieval-side consumers of `[llm.chat]` (query rewrite, L0) are untouched by this split.

### 7.3 Auto-Approval Policy

The four pipelines' outputs take effect **with zero human touch**:

- encode/upgrade/profile produce new entries directly active + per-entry `memories.approved` audit events (the payload carries the pipeline / an `auto:`-prefixed reason; the `/review` page's "Auto-approved (dream)" section replays the latest 20);
- merge merges on equivalence (the earlier entry is soft-deleted to archive, no new approval produced); audit arbitrates via three branches;
- human quality control narrows to DELETE-class (decay hard proposals), the unverifiable fallback, and feedback-quarantined rows (the feedback pass's trigger=feedback conflicts); the `/review` queue = decay hard proposals + unverifiable + feedback quarantines + legacy unadjudicated rows. **M101 adds the full-auto opt-in**: `[governance] auto_invalidate = true` routes the two DELETE-class flags straight to Archived (endorsement prefixes unchanged — see §7.4). The veto loop: restoring such a row to active is a human veto (the review page signs it `veto:review`); suppression is keyed on the **endorsement prefix** — a version chain already carrying a `decay candidate: ` / `feedback quarantine: ` entry means "proposed once", and the pass skips the row entirely (pre-existing `already_proposed` semantics, extended to the feedback pass in M101), so the veto sticks even though the restored row re-enters the active scan pool with its rejection signals intact; the veto counter and per-source split stay observable in stats `invalidation`;
- confidence becomes a telemetry field; REST save / MCP memory_add stay always-pending, unchanged.

### 7.4 The Pass Catalog

Summary first; per-pass detail after. All watermarks/memos live in the dream_state KV table (§3.1); the execution order's single source of truth = `lingtai_dream::PASS_ORDER` (interlocked twice since batch 12: the dream-side mirror test + the serve-side dispatch-lock test).

| pass | one-line role | idempotency instrument |
|---|---|---|
| encode (+ cross_check hook) | transcripts → active episodic memories, per owner | `enc:o:` cursors + content-addressed hashes |
| audit | random-sample cross-check against the ledger | none (independent sampling) || upgrade | episodic → semantic distillation | `lt:e:` pointers + `ug:` memo |
| merge | equivalent-pair merge | `nm:`/`mj:` memos + generation watermark |
| profile | per-owner (∪ team) portrait summarization | `pf:o:` watermark |
| decay | confidence soft decay + hard proposals (`[governance] auto_invalidate` → straight to Archived; default conflict for review) | `decay_cursor` + already-proposed chain scan |
| feedback | retrieval-rejection quarantine: distinct-actor rejected signals within the window reach the floor → set conflict (auto_invalidate → Archived, no conflicts row), land in the human adjudication queue (retrieval-hidden; resolve dismiss restores; a chain-signed veto sticks) | `feedback_cursor` + status filter (conflict rows leave the Active set) + already-proposed chain scan |
| link | memory↔memory edge production | `lk:o:` watermark + no-vector barrier |
| entity | triple extraction + three-level same-judgment | `ent:o:` watermark + `ea:` memo |
| promote | L1 personal→project + L2 project→team | `pv:`/`gv:` memos + triple dedup |

Tunable parameters and defaults of the eleven passes (kill switches in §7.7):

| Parameter | Default | Role |
|---|---|---|
| `[dream] schedule_secs` | `3600` | scheduling period (seconds) |
| `[dream] redact` | `true` | double redaction of LLM input and output |
| `[dream] audit_on_write` | `true` | the encode-embedded audit hook switch |
| `[dream] audit_sample` | `20` | audit's per-round sample size |
| `[dream] decay_soft_days` | `90` | unvisited-days threshold for soft decay |
| `[dream] decay_hard_days` | `180` | unvisited-days threshold for hard proposals |
| `[dream.feedback] rejected_floor` | `0` (off) | feedback-quarantine master switch: distinct-actor rejected count floor within the window |
| `[dream.feedback] actors_floor` | `2` | anti-brigading distinct-actor floor |
| `[dream.feedback] window_days` | `7` | signal freshness window |
| `[dream.link] top_n` | `8` | knn rule-candidate neighbor count |
| `[dream.link] sim_floor` | `0.35` | rule-edge cosine floor |
| `[dream] promote_scan` | `500` | promotion scan window |
| `[dream] promote_confidence_floor` | `0.7` | L1 promotion confidence floor |
| `[dream] generalize_confidence_floor` | `0.8` | L2 generalization confidence floor (stricter than L1) |
| `[dream] promote_dedup_sim` | `0.6` | target-ledger dedup similarity threshold |
| `[dream.entity_graph] enabled` | `false` | the entity-graph pass master switch |

**encode** — the entry pass.

- **Per-owner**: owners = transcripts DISTINCT owner (lexicographic determinism); each owner's transcripts → LLM-encoded into **active episodic** memories (auto-approved).
- scope mapped via `scope_of_owner`: owner=="default" → `personal:<default_user>`, named → `personal:<owner>`.
- **Producer-side project tagging**: the prompt judges an optional `project` (slug); valid → three-segment sub-scope `personal:<owner>:<project>`, absent/invalid → the base two segments, zero drift; dedup hit surface = base exact ∪ the `base:` subtree.
- Over-long input truncated by characters at 24k.
- The candidate gate excludes `untrusted = 1` rows in SQL pushdown (the §7.8 anti-poisoning isolation).
- Idempotency: per-owner cursor `enc:o:<owner>` (when this window holds zero rows for the owner, push to the window end — anti-starvation); dedup is **content-addressed** —
  - source = `lt:t:<machine>:<session_id>:<hash16>` (FNV-1a 64), and `enc:o:<owner>:t:<machine>:<session_id>` records the session's most recently encoded hash — re-capturing the same session with the same content (Unchanged) is a whole-entry NOOP with zero LLM calls;
  - a same-hash hit skips + the `memories_by_source` double check;
  - the hash watermark advances only when encoding succeeds (including empty output).
- **M96 prospective addendum**: the system prompt always appends the prospective addendum (`ENCODE_PROSPECTIVE_ADDENDUM`, an independent constant — the base prompt stays byte-identical) plus a dynamic today-anchor line `今天是 YYYY-MM-DD（周X）。` at the **final position** (the anchor is the prompt's last line, adjacent to the user turn; a stable prefix + a daily-varying last line is cache-friendly) — future commitments/plans/appointments voiced in the session surface as memory rows carrying `trigger_at` (RFC3339, normalized; the products land direct-active and enter the scan surface). **fail-open**: a relative time that cannot be reliably converted drops the field but keeps the row, counting `trigger_dropped` (report/event/log, never silent — better a missed reminder than a wrong date). Known boundary (UTC discipline): the anchor is stamped in **UTC** (the system-wide time rule — `trigger_at` stores UTC Z, no per-user timezone exists); for UTC+8 users, encode rounds in the local 00:00–08:00 window anchor to the previous calendar day, so a "tomorrow"-type commitment can land a day off — the product is a legal-but-shifted RFC3339 that fail-open (which only catches unparseable shapes) cannot intercept.

**cross_check (on-write audit hook, inside encode).**

- After each new memory from encode lands: same-scope near neighbors + LLM contradiction adjudication — supersede → the new replaces the old (new entry active + old entry archived) / new_suspect → conflict into /review; failures skip without blocking the encode main road.
- **Same-slot supersession doctrine (M105)**: the supersede verdict carries two hard constraints — the prompt's same-slot doctrine (supersession only when the same subject's **same attribute slot** gets its old value replaced; same subject across different slots → coexist) plus a code-level **temporal inversion guard** (both `event_date`s present and the old later than the new → downgrade to new_suspect for human review; single-direction block — missing/ordered dates pass; the productionized equivalent of StaleBench's earlier-year filter). `event_date` = the date face of the transcript row resolved from the first `lt:t:` pointer in sources (missing pointer / unresolvable owner / Missing / read failure → null, never falling back to row time); it rides the existing payload (`new_memory.event_date` + `neighbors[].event_date`) at zero extra LLM cost.
- No watermark; `[dream] audit_on_write` defaults on.

**audit** — the sampling cross-check.

- Each round randomly samples `audit_sample=20` active episodic entries and cross-checks them against the ledger for correction (the hallucination defense line — the only proactive quality-control surface since auto-approval).
- Two pointer generations take separate paths: the old format looks rows up by row id; the new format goes through **hash gating** —
  - the owner is reverse-derived from the memory's scope, the latest row of that owner's session is taken, and the cross-check happens only when the row content hash == the pointer's hash16 (the original text present byte-for-byte);
  - on mismatch or a missing row it skips gracefully and counts `skipped_no_transcript` (guarding against fabricated contradictions); new-format pointers on non-personal scopes count `skipped_non_personal`.
- **Three-branch arbitration**: contradictory+correction → the new replaces the old; contradictory without correction → void the old entry (no new entry produced); coexist → both stay active untouched; unverifiable → conflict fallback into /review. The `conflicts` counter splits into the three keys `superseded`/`coexist`/`unverifiable`.
- **Contradictory confidence floor** (M101 A5-2): with `[governance] audit_auto_confidence = θ` set, an LLM verdict of contradictory whose `confidence` is missing or `< θ` degrades to the unverifiable path (human review) instead of auto-applying — the safety valve fires before auto-archival (missing-field tolerance = degrade to review, the conservative direction); unset = verdicts taken at face value, byte-for-byte zero drift. The verdict parse carries the additive `confidence` key.
- No watermark: each round `random_active_episodic` (`ORDER BY RANDOM()`) samples independently (entries whose state changed naturally exit the sampling pool).

**upgrade** — episodic → semantic distillation.

- The LLM judges generalizable → the semantic proposal lands directly active (**the proposal scope inherits the cluster members' project segment** — inconsistent members take the lexicographically smallest) + the `lt:e:<source-id>` pointer into sources + **same-round reconciliation archives** the original episodic (signed `upgraded to <id>`; type-guard: only episodic gets archived).
- Idempotency: `lt:e:` pointers; the reconciliation scan recognizes only semantic type + the lt:e: prefix (`lt:profile:` stays out of the scan); `ug:` false-cluster memoization (no resubmission for 10 rounds while the member set is unchanged).

**merge** — equivalence merging.

- Equivalent-pair detection → **merge on equivalence**: the earlier entry snapshots into the version chain then archives (soft delete is rollback-able and does not count as DELETE-class), the later entry stays active; the `dream.merge` event's `merged` counter.
- Idempotency: `nm:`/`mj:` memoization + the `generation:watermark` dual factors guard against "revival after edit"; the dedup anchor = the earlier entry's chain `merge: superseded by` signature.

**profile** — per-owner (∪ team) portraits.

- Owners = transcripts DISTINCT owner ∪ memories' personal holders ∪ **team-scope holders** (a `team:`-prefixed ledger contributes its first two segments; sub-scopes roll up to the first-segment team).
- Aggregation rounds: personal rounds aggregate the owner's own ledger; team rounds aggregate the `team:<name>` main ledger ∪ the `team:<name>:*` subtree (privacy boundary: members' personal ledgers excluded) for **user/feedback-type active** memories (profile entries themselves excluded to prevent self-reference).
- Output: LLM summarization in Chinese → an **active user-type profile** upserted under the single key `lt:profile:<that ledger's user segment>` (auto-approved; no-op when content is unchanged; the same id's version chain is rollback-able — the update branch emits no approved event; one `dream.profile` event per owner).
- Idempotency: `pf:o:<owner>` input watermark (max modified_at — status flips advance the watermark too); team owners go straight into the `pf:o:team:<name>` namespace; the memo is written only after the summarization settles (failed rounds retry).

**decay** — confidence aging.

- Soft decay: `decay_soft_days=90` unvisited → confidence ×0.9 (floor 0.1); hard proposal: `decay_hard_days=180` and confidence<0.2 → a conflict proposal for human adjudication (**never auto-archives** — the system-wide sole DELETE-class human-review gate; `[governance] auto_invalidate = true` lifts the gate: the hard tier goes straight to Archived with the endorsement prefix unchanged, M101 A5-1); user/feedback types exempt.
- Suppression: a version chain already carrying a `decay candidate: ` entry is skipped whole (`already_proposed` — proposed once, never re-proposed; this is what makes a human veto stick).
- Idempotency: `decay_cursor` watermark; the event payload carries the soft_decayed/hard_proposed detail lists (each truncated at 100 + an overflow count).

**link** — memory-edge production.

- memory↔memory undirected edge production (the edge source for the memory-graph surface — consumed by `/api/graph` and the graph-engine projections): two stages — knn rule candidates (top_n=8, cosine ≥ sim_floor=0.35, visible rows) → with `[llm.chat]` present an LLM judges related/weight/reason; when absent, on blocked failures, or on illegal entries it degrades to rule edges (weight fixed at 0.5, reason `rule:knn`); no embedder → the whole pass skips.
- Canonical order + `replace_edges` full-swap per touched endpoint for idempotency; cross-scope refused; one `dream.link` event per owner.
- Idempotency: `lk:o:<owner>` per-owner watermark (the first scan is a full sweep); **no-vector barrier** — the watermark only advances up to the first vectorless new memory (guarding against encode's same-tick embedding race causing permanent skips); rows above the barrier are rescanned every round (ops: run the embed backfill first — the link pass needs vectors).

**entity** (eighth position, same round after link).

- For each new active memory, the LLM extracts "entity-predicate-entity" triples → entity names normalized (case folding) + **three-level same-judgment**:
  - (1) exact hit on the scope's canonical names reuses the id → (2) exact hit on an alias (entity_aliases) resolves to its canonical id → (3) the unresolved remainder goes through **one batched conservative LLM disambiguation** ("same" only when clearly the same real-world object);
  - a `same` verdict lands the new name as an alias row (source=`dream.entity`; **the canonical name is never rewritten**, preserving the UNIQUE(scope,name) merge invariant and id stability);
  - `distinct` / no-chat / failure falls back to creating a new entity (counted and skipped, the watermark not rolled back).
- Relations merge into entities/entity_relations (**every relation carries source_memory_id provenance** — Mem0 lacks this, a LingTai differentiator; directed triples do not fold direction; scope discipline as everywhere else — invisible across scopes).
- Asynchronous graph production does not block the add main road (Mem0 extracts synchronously at add time — the dream async form shares the encode/link philosophy); without chat the disambiguation step degrades to pure exact matching (zero drift).
- `[dream.entity_graph] enabled` defaults **false** (a cost gate — one LLM call per memory; the default is revisited once readings land); self-skips inside the pass without chat; event `dream.entity` (payload carries the additive `aliases_linked`/`disambiguated` counters; the mis-merge observability boundary is recorded in §10).
- Idempotency: `ent:o:<owner>` watermark (the first sweep backfills the stock at full — the watermark starts from zero); re-extracting the same memory does not duplicate entities (UNIQUE(scope,name) idempotent merge); the disambiguation veto memo `ea:<owner>:<hash16>` (an unchanged (pending-names × canonical-set) content hash is not resubmitted to the LLM; cost converges: disambiguation runs only on exact-miss names, so a rich alias library reaches a steady state of zero judgment LLM calls).

**promote** (ninth position, same-round finale after entity).

- **L1 personal→project promotion + L2 project→team generalization (immediately following in the same round)**: a near window (`promote_scan=500`, no watermark) of active three-segment personal semantic/procedural entries.
- Each through "eligibility gate → triple dedup defense → LLM judgment":
  - eligibility gate (the four-parameter `is_member`): an explicit scope_acl `(project:<slug>, owner)` row with writer|admin **or** member-default ≥Writer — the four-parameter extension adds subtree eligibility via membership; readers observe / no row and no membership means no promotion / the super-admin bypass earns no eligibility;
  - the member-default channel has zero production consumers today (L1 targets never sit inside a `team:` root subtree; the L2 phase carries no eligibility gate by design — authorization rides the project_team mapping surface); locked by pure-function tests as forward infrastructure;
  - triple dedup defense: `lt:promote:<id>` pointer / `pv:<id>:<hash16>` content-addressed veto memo (editing rescues) / target-ledger knn top-1 ≥ `promote_dedup_sim=0.6`;
  - the LLM judges worth_sharing + confidence.
- ≥ `promote_confidence_floor=0.7` → a `project:<slug>` new entry **active** (verbatim copy, confidence 0.5, `memories.approved` + the on-write reconciliation hook); low confidence → **pending** into /review; !worth → a `pv:` memo.
- L2: two-segment project candidates resolve the team target via the **project_team ownership table** (skip when unmapped); the equivalent cluster serves only as a judgment signal with **zero writes**; org_level+confidence ≥ `generalize_confidence_floor=0.8` (stricter than L1) → team-scope active (sources = one `lt:generalize:<id>` each for the candidate + cluster members).
- **Dual-alive invariant**: originals are never modified, and deleting the original does not cascade (`source_view` traces provenance). One `dream.promote` event per non-all-zero round.
- Idempotency: no watermark (the triple dedup defense carries the idempotency — when chat is unreachable the whole round returns Err and the next round rescans the same window, neither losing nor duplicating); `pv:`/`gv:` content-addressed memos (title+body FNV-1a — editing the original breaks the hash match and auto-unlocks re-judgment); single-entry LLM failures count and skip (parse failures write no memo).
- **Structural zero-eligibility short-circuit**: no `project:` ACL rows at writer-or-above and an empty mapping → an early return before scanning on an all-zero round (a quiet steady state on default deployments).

### 7.5 Why an Entity Graph (the value story)

Vector retrieval answers "what is similar to X" — but the relational questions users actually ask ("how do A and B relate", "who was involved in deciding X") are precisely what similarity ranking answers poorly.

The dream entity pass fills that gap: it extracts "entity-predicate-entity" triples from memories (every relation carrying its `source_memory_id` provenance), and retrieval hits attach `graph_hits` as an independent context block — the linearized text of the matched entities' 1-2 hop relation subgraph — so an Agent can bring the whole relation network into the prompt without multi-round retrieval.

- Division of labor with the memory-edge graph (the `memory_edges` table + graph-engine adapter): memory edges answer "which memories are similar"; the entity graph answers "what relation network surrounds the entities".
- The dream side runs **three-level same-judgment** (alias/disambiguation — see the entity pass above) and the query side (`search_graph_hits`) matches tokens against the candidate name set = **canonical names ∪ aliases** (an alias hit resolves to its canonical id into the seed — the `graph_hits` wire is unchanged, aliases are consumed inside the matching process; the alias pull is fail-open).
- The entity graph also has a **direct REST read face**: `GET /api/graph/entities?seed=<name>&hops=1|2&scope=` returns the seeded neighborhood with in-subgraph undirected `degree` per node and directed triples with provenance (REST-only, MCP wire untouched; a ledger-fact gauge — no status filtering, unlike graph_hits which annotates `src_status` for the retrieval block).

### 7.6 Empirical Contrast (QA-judge)

On the devqa dataset (218 queries; entity library 2978 entities / 2695 relations), the two-arm QA-judge reading turns the story into data — the control arm (retrieval top-5 body text as context) scored 0.5275, the graph arm (the same hits plus the `graph_hits` triple text in context) 0.5596 — **+3.2pp (relative +6.1%)**, with `graph_hits` covering 211/218 queries (96.3%).

- Read against retrieval's lack of a graph road (§6.1): stuffing the graph **into** ranking (a third RRF road) measured **-19.4% MRR**, a negative gain; placing the graph **outside** ranking (an independent context block) measures +3.2pp on QA — the graph's value is consumed outside ranking.
- Honesty notes: n=218, a positive point estimate is not strong significance (+7 questions ≈ 0.94σ); generation and judging share one model (self-eval bias — the known QA-judge limitation, see [docs/testing.md](testing.md)); strengthening paths (multi-seed runs / a different-model judge / per-subset attribution) remain open.

### 7.7 Stats and Kill Switches

- The dream segment of `/api/stats` always carries exactly five keys (encode/audit/upgrade/merge/decay — frozen), each taking the **latest** event payload of that kind — once encode-level per-owner events multiply, the segment shows the report of the **most recently processed owner** (only the scheduling layer consumes the aggregated report; the payload's additive `owner` key marks attribution; the full set is replayable via events_tail/the events table).
- `dream.profile`, `dream.link`, `dream.entity`, `dream.promote` are visible via events_tail (outside the frozen stats five keys).
- M96 adds the additive top-level `prospective` segment `{pending, fired_24h}` (semantics in §7.8) — outside the frozen dream segment, the auto_review/feedback additive-segment precedent.
- M101 adds two more additive segments: top-level `invalidation` — the dream auto-invalidation quality loop: the most recent 2000 scan events with `actor=="dream"` split by endorsement prefix (`by_decay` / `by_feedback` / `by_audit`, `auto_invalidated` = the sum) + `vetoed` (human vetoes, scanned off the `veto:`-prefixed restore reasons) + `conflict_open` (reused from `memories_by_status`); top-level `auth` — `{invalid_token_5m, anon_throttled}`, in-memory process-lifetime counters read off the auth-fail throttle and the anonymous rate limiter (§4.1/§8.1).
- Kill switches:
  - `[dream] profile = false` skips the profile stage; `audit_sample`/`upgrade_scan`/`merge_scan` at 0 disables the corresponding stage;
  - `[dream.link] top_n = 0` disables the link stage; `promote = false` or `promote_scan = 0` disables the promote stage;
  - `[dream.entity_graph] enabled = false` (the default) short-circuits the whole stage — re-enabling resumes from the last watermark without losing stock;
  - governance knobs (M101): `[governance] auto_invalidate` (default false) and `audit_auto_confidence` (default unset) keep every pass in its pre-M101 human-review posture — off = zero drift;
  - the three float keys (promote_confidence_floor/generalize_confidence_floor/promote_dedup_sim) clamp to [0,1] at consumption; NaN fails startup validation with an error.

### 7.8 Retention, TTL, Untrusted Isolation, and Prospective Triggers

The lifecycle boundaries of what enters and leaves the ledger (the column-level substrate is the §3.1 DDL; the migration entries are v20/v21/v22/v24).

**Transcript retention (v20 tombstones).**

- The raw-session layer gains a `purged_at` column (NULL = live; TEXT on SQLite, TIMESTAMPTZ on PG). Retention is **on by default**: `[transcripts] retention_days = 30` (the user ruling and the industry anchor — Claude Code local `cleanupPeriodDays` 30 / cloud 30 / Codex Chronicle >6h / Copilot 90d-tiered; the distilled layer stays long-lived, only the raw layer is short).
- Expiry is a tombstone, never a delete: `content` blanked + `purged_at` stamped in one statement; the row and all metadata columns stay.
- Unbroken pointers: the `lt:t:` row-id consumers (`GET /api/transcripts/{id}`, MCP `source_view`) answer 200 + `status=purged` instead of a broken 404; second-generation content-addressed pointers degrade through the changed→purged path (also unbroken).
- Two exemptions keep content: **referenced** (an active memory's `sources` names the row id inside an `lt:t:` pointer — non-active references do not exempt) and **not-yet-encoded** (row id beyond the owner's dream watermark `enc:o:<owner>`, or no watermark — never encoded).
- The scheduler (retention_sched.rs, scheduler-holding roles) batches ≤500 rows per tick oldest-first, warns the pending count before the first round (legacy-library fate visibility; export is the escape hatch), appends a `transcripts.purged` event per productive round, and excludes tombstones from the dream encode candidate set.

**Memory TTL (v21).**

- `memories.expires_at` (NULL = permanent; TEXT on SQLite, TIMESTAMPTZ on PG). Expiry is **read-side dynamic invisibility**, never a state change: rows past `expires_at` drop out of listings and search by default (`include_expired=true` surfaces them; `GET /api/memories/{id}` still returns the row with the field — TTL means invisible-to-retrieval, not gone).
- Write faces take an optional absolute RFC3339 key (REST save body / MCP `memory_add` additive key; normalized to UTC on store, invalid → 400).
- No dream cleanup pass, no status mutation (the distilled-layer-stays-long consensus + the soft-invalidation iron rule; raw-layer volume governance already belongs to retention above).
- Filtering lands as SQL pushdown on the list face and a post-fusion retain on the search face (the row-filter slot — candidate metadata is already loaded there; missing-metadata rows pass through, an availability-side fail-open that keeps the no-TTL-data world byte-identical).

**Untrusted isolation (v22).**

- `transcripts.untrusted` — the external-context marker, set by the capture face's optional payload key (a request parameter, not a config key). The row still lands and reads normally (`lt:t:` provenance unaffected); the dream encode gate excludes it in SQL pushdown (`untrusted = 0`), so untrusted sessions never enter distillation (anti-poisoning: a scraped/pasted external context cannot contaminate the distilled layer).
- The nineteenth core table `conflicts` — the adjudication-queue substrate; columns and semantics in the DDL above and in §8.2's adjudication flow. Pure additive column + table, zero backfill.

**Prospective memory (v24).**

`memories.trigger_at` (the due moment) + `fired_at` (the one-shot trigger ledger and dedup key) + the `idx_memories_due` partial index (only armed-not-yet-fired rows — the v21 has_ttl precedent). The **mirror of TTL**: `expires_at` to-point = vanishing (negative lifecycle), `trigger_at` to-point = surfacing (positive reminder) — the two halves of the time dimension.

- **Write faces** (all normalized to UTC at the same single point as `expires_at`; invalid → 400/`invalid_params`; a past time is legal = fires on the next scan — a feature, not an error): the REST save body key, the MCP `memory_add` additive key, the PATCH edit face (passing a value re-arms — `fired_at` resets to null, a new trigger cycle), the upsert update branch (three-state: passed → set, absent → keep, empty string → treated as absent). Rows still land **pending** — pending rows do not fire; approval enters the scan surface. Export/import carries both fields (the M85 TTL gauge).
- **The scheduler** (`due_sched.rs`, scheduler-holding roles; `[prospective] scan_secs` default 60, 0 = off — the section absent means the default takes effect, the dream-scheduler default-on precedent) scans `trigger_at <= now AND fired_at IS NULL AND status='active'` (the partial index) in ≤200-row batches oldest-first. **fire = one transaction** (`fired_at = now` + the `memory.due` event, actor = the constant `"prospective"`, payload `{memory_id, body, trigger_at, scope}` — the full payload rides the webhook/listen consumption faces); one-shot by the `fired_at` dedup key (repeat scans never refire); the first tick is immediate (backfill: rows that came due during downtime fire on startup). **The row itself is untouched** — never deleted, never demoted, retrieval-unaffected.
- **Consumption**: three faces share the event/listing stream — webhooks (pull-cursor delivery, full payload), `GET /api/events` (kind-whitelisted, id-key projection), and the hooks session-start due injection (`lingtai due` over `GET /api/due`, 24h window — fired-not-yet-acked rows, oldest first). The encode NL extraction (§7.4's addendum) is the fourth, supply-side face: future commitments voiced in sessions grow `trigger_at` organically.
- **ack** (the consumption confirmation): `POST /api/memories/{id}/ack` / MCP `reminder_ack` null both fields in one transaction — "this is handled": the row stays an ordinary searchable memory, naturally leaving every due listing (the predicate requires the fields present), and a `memory.ack` event lands (payload `{memory_id}`, actor = the acking identity — the due→ack pair is queryable as an observation loop). **Idempotent**: an ack on a trigger-less row is a no-op `200 {acked: 0}`. No third column — ack = both fields null is the whole state.
- **stats**: the additive top-level `prospective` segment `{pending, fired_24h}` (§7.7; the dream five keys untouched) — the "configured but nothing happens" triage.
- **Deferred**: cron recurrence (one-shot first; periodic items are the calendar's domain) and due-row retrieval weighting/top-pinning (the ranking-face "add signal" family carries a six-straight-negative record — retrieval stays untouched).

## 8. Governance (How It Is Governed)

Governance stacks on the write paths: the append-only events audit with its feedback signals (§8.1), the two human adjudication flows — conflict resolution and the agent proposal gate (§8.2, carried by the figure) — and the per-user export/erasure lifecycle (§8.3) — with §8.4 collecting the same stack into a memory-poisoning defense matrix.

![Governance flows: conflict adjudication and the proposal gate](images/governance-flows.svg)

### 8.1 Audit and Feedback Signals

The events table is append-only: dream passes, review actions, ACL changes, gate interceptions, user lifecycle and login events — all fully recorded (kind/actor/payload/at); consumed by `/api/stats` and the UI `/stats`, `/review`.

- The user face carries the eleven `user.*` kinds (enumerated with their payload keys in §4.3; tokens themselves never appear in any payload). **M101 revises the failed-login posture**: a 401 answer to a request that *did* carry a token now lands a `user.login_failed` audit event — throttled to at most one per token fingerprint per 5-min window (`payload {reason:"invalid_token", count, token_fingerprint}`; the fingerprint is sha256-prefix, never the token; repeats ride the `count` field, the live window total reads out in stats `auth.invalid_token_5m`) — brute-force *visibility* without brute-force event flood; deep inspection still belongs to the LDAP server (§4.2).
- **The single-point status events**: `memories.approved` / `memories.invalidated` are emitted by `Lingtai::set_status` alone — whatever the caller (REST status face, the UI buttons, dream's conflict/arbitration flips), the audit row lands at one choke point with `{memory_id, reason, confidence}`; the stats invalidation breakdown keys off the `actor` ("dream" vs human) and the reason's endorsement prefixes rather than separate event kinds.
- The one recorded UPDATE exception: the purge path's anonymization rewrite (§8.3) — idempotent, other kinds' payloads untouched; everywhere else the append-only contract holds untouched.
- The tenth kind `user.purged` is the purge tombstone (§8.3); the eleventh/twelfth (M101) are `user.profile_updated` / `user.login_failed` (§4.3).

**The feedback signal flow.**

- Retrieval quality closes its loop on the events stream — collection is `POST /api/feedback` / MCP `memory_feedback`, landing **additively** as `memory.feedback` event rows (payload `{memory_id, signal: adopted|rejected, query?}` — zero migrations, the `/api/stats` five-key freeze untouched).
- The drill-down is `GET /api/feedback/summary` (per-memory net-negative-first aggregation).
- The consumption side is deliberately deferred to phase two: decay/merge do not read feedback weights yet — with zero collected signal stock, wiring decay to feedback is meaningless (accumulate first); the phase-two sketch is a `feedback_net = adopted − rejected` decay-factor input alongside `last_accessed_at`/`confidence`.

### 8.2 Conflict Adjudication and the Proposal Flow

The figure carries the two flows; the text keeps the semantics and the boundaries.

**The conflict adjudication flow.**

- Sources: the dream side's two suspicion branches land rows — the on-write hook's new_suspect (`on_write_suspect`, old-left/new-right pair) and the audit_pass's unverifiable fallback (`audit_unverifiable`, left = the memory id, right null) — each setting the target(s) to conflict **and** appending a `conflicts.opened` audit event as the conflicts row lands.
- The queue = `GET /api/conflicts` (owner-gated, with the explicit-other-owner 403 tightening); human adjudication is the terminal single point `Lingtai::resolve_conflict` (REST `POST /api/conflicts/{id}/resolve`), a four-branch state machine: two-sided confirm keeps one side (conflict→active restored) and archives the other through the version-chain snapshot (reason-signed, rollback-able); one-sided confirm restores the target; dismiss restores both present sides as a false positive; the row goes resolved/dismissed one-shot (re-adjudication 409).
- **The veto signature (M101 A5-3)**: the other restore road — the status face flipping a conflict row back to active (`POST /{id}/status`) — is the human-veto channel for dream auto-invalidations: the review page signs it `reason = "veto:review"`, and the reason lands verbatim in the `memories.approved` event and the version-chain snapshot. The stats `invalidation.vetoed` counter scans exactly this prefix; dream-side suppression (§7.3) reads the endorsement prefix already on the chain, so a vetoed row is never re-proposed.
- Memory migration + row terminal state commit in one DAO transaction, the search index syncs per migrated row (conflict/archived immediately invisible to retrieval), and `conflicts.resolved` audits the terminal (warn-not-fail).
- The version chain is the safety net throughout — every abandon is a snapshot, every restore is a flip, nothing is ever deleted.

**The gated self-edit form (agents edit by proposal).**

- Approval flows through the single adjudication face (`POST /{id}/status` / the UI status button, Admin gate unchanged), where the Lingtai facade detects a proposal row and applies it in **one transaction** (edit: version-chain snapshot then full-content rewrite + re-embed; deprecate: target to conflict — "outdated but traceable"; the proposal row archives in the same transaction; rejection archives the proposal row only, the target untouched).
- At most one open proposal per target (edit/deprecate alike); audit events `memory.edit_proposed` / `memory.deprecate_proposed` / `memory.edit_applied` / `memory.deprecate_applied` record the proposal lifecycle without memory bodies.
- Trust boundary (declared): on the direct face, team/project-scope targets are proposable by the operator (the trusted-operator doctrine — the approval gate stays Admin); personal targets carry an owner self-check mirroring source_view.

### 8.3 Per-User Lifecycle: Export and Layered Erasure

`GET /api/users/{u}/export?format=jsonl|md` (super admin or the user themselves — a normal user is forced to `u == requester`, the owner hard gate; trusted states read by predicate) + `POST /api/users/{u}/purge` (super admin only; scope `memories` default / `full`) form the GDPR/offboarding face.

- Erasure is **layered** (the GDPR-mainstream form):
  - the personal data body is **physically deleted** (the `personal:<u>` subtree: memories + version chain + vectors + touching edges + the personal entity graph; the full tier adds transcripts + handoffs; the explicit cascade table order is single-sourced in `purge_ir.rs` — one FK-dependency-ordered list both backends loop, dialect placeholder differences resolved through the same `Dialect` as §2.1);
  - **shared assets survive** (project/team scopes stay even when user-authored — promoted content is a team asset);
  - the events audit stream is **never deleted, only anonymized** — `actor` and the whitelisted `user.*` payload usernames rewrite to `human:purged:<sha256(username)[..8]>` (same person = same stamp, irreversible, distinguishable).
- This anonymization UPDATE is **the sole UPDATE face on the append-only events table**, recorded as such in §3.1/§8.1 (GDPR Art.30 makes the processing record an obligation — deleting audit would violate it). Surviving shared-scope version-chain actors are anonymized likewise.
- A `user.purged` **tombstone** event lands in the same transaction (actor = the operating super admin; payload = scope + ten counts + username_purged) — the erasure's own evidence.
- purge is idempotent (empty-set rerun = all-zero counts + one more tombstone) and **orthogonal to account deletion** (it never touches users/user_tokens rows — "reset" semantics; offboarding end state = purge + the existing `DELETE /api/users/{u}`; runbook in [docs/deployment.md](deployment.md) §6).
- Known boundary: pointers in surviving rows may dangle after a purge — the tolerance envelope is recorded in §10.

### 8.4 The Memory-Poisoning Defense Matrix

Memory poisoning — adversarial content entering the store through documents, scraped context, or agent sessions and later steering retrieval — is a recognized standalone attack surface for long-term agent memory; the industry's consensus defense directions are human-in-the-loop checkpoints, anomaly detection over memory writes, provenance verification, and cryptographic signing. LingTai's governance stack covers the first three in full and adds a fourth of its own; this subsection is the single map (each mechanism's semantics live in its home section).

| Defense direction (industry) | LingTai mechanism | Where |
|---|---|---|
| Human-in-the-loop checkpoints | The write gate: REST save / MCP `memory_add` land **pending** unconditionally; watch's team-scope sync writes are likewise no longer review-exempt; agent self-edits ride the proposal gate. With the default-visible set Active-only, pending rows are invisible to retrieval — poisoned content cannot leak through the read face before a human passes it. | §5.2, §8.2 |
| Anomaly detection over writes | On-write cross-check five-verdict adjudication — a new row contradicting better-trusted neighbors is `new_suspect`: it lands **conflict** and enters `/review`, not the visible set. The audit pass's confidence floor auto-holds weak rows below the review threshold, and the veto signature suppresses dream re-proposals of human-rejected invalidations. | §8.2, §7 |
| Provenance verification | Every distilled memory carries the pointer family back to its source (`lt:t:`/`lt:e:`); the events audit is append-only (who / which pipeline / when — purge anonymizes rather than removes); scope ACL filters rows at read time, and tenant identity is server-resolved from the token, never client-claimed. | §8.1, §7, §4.7 |
| Untrusted-source isolation (LingTai-specific) | The capture face's optional `untrusted` payload key: the row lands, reads, and keeps its `lt:t:` provenance exactly as normal — but the dream encode gate excludes `untrusted = 1` rows in SQL pushdown, so scraped/pasted external context can never enter the distilled layer. | §7.8 |
| Cryptographic signing | **Not implemented, by ruling** — a known boundary. The threat model does not support application-layer signing here: an attacker able to tamper with the store can equally exfiltrate or tamper with any signing key stored alongside it; the real remedy belongs to the external-key domain (KMS / full-disk encryption), the same ruling logic as encryption-at-rest (deployment §5). The events audit + version chain remain the tamper-*evidence* layer: any mutation is reconstructible and rollback-able. | §10 |

The composite claim is the defense: no single mechanism stands alone — pending gates keep unreviewed content invisible, cross-check marks it for human eyes, provenance keeps it attributable to a source, and the version chain keeps it reversible. An attacker must defeat four independent layers rather than one store.

## 9. Running and Operations (How It Runs)

### 9.1 Deployment Forms

Two serve forms plus the per-machine gateway and sync (modes and ports in §2.3; the full matrix with provisioning, runbooks, and the graph-engine axis is [docs/deployment.md](deployment.md)): standalone `lingtai serve` on default SQLite; team serve on the PostgreSQL trio (fact tables + pgvector + pg_search BM25) with cluster roles — stateless `role=api` replicas ×N plus the single lock-holding `worker` (one scheduler holder per database); `lingtai local` as the per-machine MCP gateway; `lingtai watch` as the two-machine reconciliation sync.

![Deployment topologies](images/deployment-topologies.svg)

### 9.2 Backup

- serve runs a snapshot loop: periodic `Lingtai::snapshot()` into `<data_dir>/backups/`, then pruning beyond `keep` by timestamp-filename order (timestamp lexicographic = chronological); a failed round logs an error and the loop continues.
- The PG team form backs up via pg_dump; secrets never enter logs or argv (DSNs, pg_dump — see [docs/deployment.md](deployment.md) §5).
- Restore, disaster recovery, and the automatic startup migrations are documented in [docs/deployment.md](deployment.md) §4.

### 9.3 Security Posture

**The redact pattern library (redact.rs, 16+ patterns).**

Connection strings (postgres/mysql/redis etc. user:pass@), the api_key assignment family (incl. password=), Bearer, JWT (eyJ...), `sk-`, `AIza[0-9A-Za-z_-]{35}`, `AKIA...`, `gh*`/`glpat`, `xox[abprse]` (Slack), **scheme-less credential pairs** `user:pass@host`, **truncated PEM blocks** (BEGIN without END; line-length guard {1,4096}). Hits are replaced with `[REDACTED:<kind>]` and counted.

**Known miss surface (declared in the README)**: generalized assignment keys, low-entropy tokens, split mutations, IPv6 userinfo; the conservative false-positive surface: `mailto:`, Windows paths `C:\Users\foo@bar.com`. The boundaries of static regexes are documented honestly — no false promises.

**Other hardening.**

- Secrets never enter logs/argv (pg_dump, DSNs — see [docs/deployment.md](deployment.md)); the LLM api_key enters only the client constructor.
- Per-user rate limiting: `[server] rate_limit_per_min > 0` mounts a 60s fixed-window counter keyed by **token fingerprint** (first 16 hex of sha256(token); extraction shares the auth three channels, no identity-table resolution; super-admin not exempt) as one middleware layer over `/api/*` + `/mcp`.
  - Over-quota answers HTTP 429 + `Retry-After` + `X-RateLimit-Limit`/`X-RateLimit-Remaining` (transport-level guard, MCP wire unchanged); default 0 = not mounted (zero drift); token-less requests pass through uncounted.
  - Key in [docs/configuration.md](configuration.md) §1.
- The LLM-input-side redact of L0/dream is the sole defense line of the ledger chain (L0 metadata machine/session_id/agent is not filtered — the same gauge as dream, non-credential class).
- rmcp 3.12's streamable-http entry ships a **Host-header DNS rebinding guard** (default allow-list = loopback only, non-loopback Host → 403); serve assembly **disables it** (`disable_allowed_hosts()`, the M94 zero-drift ruling — serve binds 0.0.0.0 behind reverse proxies/container networks, and pre-upgrade behavior was Host-independent); a deployment wanting the tighter posture re-enables `allowed_hosts` in code (no config key). The difference and the tightening path are recorded in [docs/deployment.md](deployment.md) §5.7.
- UI html_escape covers everything; SQL is parameterized throughout (including the time-filter boundary-normalized strings).
- transcripts raw text is not redacted; tenant isolation (the owner gate + the handoff-note narrow-release invariant owner==from_user) is its security boundary.

### 9.4 Observability (`/metrics`)

M98: the serve process exposes runtime metrics as a Prometheus text endpoint — `GET /metrics`, gated by `[server] metrics_enabled` (default true; `false` skips the global recorder install and leaves the route unmounted, 404 shape). Implementation is the `metrics` + `metrics-exporter-prometheus` crate pair (the 2026-12-06 user ruling — the standard Rust pull-export path; OTel is the traces/logs direction and is not blocked: the exposition stays the Prometheus wire this stack scrapes). The push-gateway future is never started — the recorder installs via `build_recorder()` with a self-managed upkeep task, so the process binds no extra port (no 9299 exporter, no multi-process conflicts in test matrices).

Metric families (all process-lifetime counters/histograms; scrape-side `rate()` handles restart resets):

- `lingtai_http_requests_total` (`method`/`route`/`status`) + `lingtai_http_request_duration_seconds` (`route`) — the outermost middleware observes every response including 401/404; the `route` label is the **route template** (`/api/memories/{id}`), never a concrete id (cardinality guard; unmatched/fallback reads `unmatched`);
- `lingtai_dream_llm_tokens_total` (`pass`/`direction`) — prompt/completion token tally per pass, recorded at the `complete_metered` call sites (all dream passes + `cross_check` + `l0` + `query_rewrite`);
- `lingtai_dream_pass_duration_seconds` (`pass`) — per-pass wall time in the dream scheduler loop;
- `lingtai_search_duration_seconds` — the hybrid retrieval inner path;
- `lingtai_scheduler_ticks_total` (`scheduler`) — the shared tick-loop skeleton (`spawn_tick_loop`) counts each scheduler's wake;
- `lingtai_webhook_deliveries_total` (`result`) — delivery outcomes `ok`/`retry`/`skip`/`disable`.

The structured (dimensionless) totals for `/api/stats` come from `LlmMeter`, an in-process AtomicU64 ledger whose sole write point is `complete_with_usage` — the macro face (dimensioned, `/metrics`) and the snapshot face (dimensionless, `llm_usage` with `approximate`/`reset` declarations) complement each other; neither lands in events/DB.

## 10. Known Boundaries and Long-Term Roadmap

**Known boundaries** (each locked by tests or documentation; changes must clear the corresponding threshold):

- **Retrieval and ranking**: over-fetch truncation semantics (§6.1 — under extreme score ties, in-window items may still be truncated); the sub-µs time sliding window (§6.3); other reranker shapes are not in the pipeline (the tei/cohere dual forms are in); the redact miss surface (§9.3); the L0 owner-based scoping and its "unreviewed" positioning (§6.4).
- **transcripts tenant isolation**:
  - **default_user name collision** — when configured to a named owner's same-name value, both land in `personal:alice`; audit reverse-derivation always takes default; the profile's single key is later-write-overwrites (the version chain keeps the trail, rollback-able);
  - **the /mcp shared default tenant** — narrowed by tool-layer clamping: a non-super-admin direct-mount session's captures are owner-clamped to the session sub and land in that user's ledger; only super-admin/no-auth direct-mount sessions (carrying no clamping identity) keep landing captures in default, with their rewrite linkage hitting across ledgers at full breadth (the collision surface = the super-admin/no-auth face).
- **docs ingestion orphan cleanup** (M93, serve scheduler only; semantics in [docs/integrations.md](integrations.md) §6.4): the diff domain is restricted to roots successfully scanned this round — a root removed from config, a scan failure, or the root directory itself being absent (mount flap / network drive / wholesale deletion are indistinguishable) are all missing observations, not vanished files (no cleanup; prevents "disabling docs scanning wipes all transcripts" and a wholesale tombstone that would renew every row id and dangle existing `lt:t:` pointers); pre-upgrade watermarks without the session list are skipped until that file is re-ingested once (abs → session_id is not reversible); M83's two exemptions do not apply — the trigger is source-of-truth disappearance, not retention expiry (derived memories stay; `lt:t:` pointer consumers get the purged placeholder, the M93 T9 face).
- **pg_search mode**:
  - TopK two-column (score,id) push-down is unsupported at 0.27.0 (tiebreak on the Rust side); pdb.jieba treats spaces as tokens (the query side must use pre-tokenized arrays — internalized);
  - paradedb allows a single bm25 index per table (adding columns requires DROP+CREATE); the extversion ≥ 0.25 generational gate;
  - concurrent first-connect migration/self-heal CREATE INDEX races fail-closed and are retryable (eradication deferred to a pg_advisory_lock candidate);
  - cross-backend BM25 scores/ordering are not bit-comparable (the set-level criterion — tantivy's title×2 boost / pdb.jieba's subword recall surface / no snippet highlighting, three differences; the README's "cross-backend known differences" section).
- **Memory-edge graph** (the `memory_edges` table and graph-engine adapter surface):
  - scaling edge contributions by `weight` has no consumption surface (§6.1 carries no graph ranking road — the real-corpus A/B measured negative); typed edges (a `kind` column) deferred;
  - during the link pass's no-vector barrier period, processed rows are rescanned every round (ops: run the embed backfill first);
  - the retrieval fusion road keeps its no-result-injection boundary (explicit graph queries go through the separate `/api/graph` surface).
- **As-of reads**:
  - confidence's decay soft level writes bypass the version chain (the standing ruling — the as-of-rebuilt confidence is the value at the last chained change; audit compensation in `dream.decay` events);
  - `last_accessed_at` is excluded from as-of semantics (not chained — the snapshot value is incidental, returned as-is);
  - clock rollback can put the chain's `at` out of step with version_no (no in-DB guard — as-of treats `at` as the authoritative order); system-time only, not business-time (the Graphiti alignment paragraph in §3.3).
- **Entity graph**:
  - entity merging is the §7 three-level same-judgment (canonical exact → alias exact → conservative batched LLM disambiguation; aliases landed in entity_aliases, canonical names never rewritten);
  - disambiguation mis-merges gained a **manual correction surface** in M100 (R4-A3; spec 2026-12-06-lingtai-m100-entity-management-design): the REST entities-admin four (`/api/entities` listing/detail + alias link/unlink, Reader read / Writer link / Admin unlink, audited `entities.alias_linked`/`entities.alias_unlinked`) repair the alias table only — entity-ontology deletion and cross-entity merge stay out of scope (ledger-fact principle; the mis-merge's original `dream.entity` event and counter trail are history, not rewritten); disambiguation quality still rides on the LLM's conservative gauge (the `ea:` memo dampens flapping);
  - the `ea:` memo's hit rate decays as the entity set grows (content-addressed over the pending-names × full-canonical set — a growing canonical set changes the hash, so re-judgment after new entities arrive is the natural behavior, not a bug);
  - aliases accumulate only while the entity pass is enabled (default false); query-side entity recognition remains keyword/normalized-name substring matching over canonical ∪ aliases (LLM extraction of query entities deferred);
  - the entity graph does not enter retrieval ranking (graph_hits is an independent context block — form discipline); AGE/Neo4j mirroring deferred (SQLite/PG adjacency tables as the source of truth to start);
  - acceptance gate: human-reviewed entity accuracy ≥80% to start.
- **Handoff notes**: notification passivity — a recipient who never opens a session does not know a note exists (active push is a separate subsystem); cross-ledger/cross-server handoffs not applicable (in-ledger entities); co-from / multiple recipients not supported (one-to-many = multiple notes); raw text is not redacted — the responsibility boundary = mutual trust between the two parties + the sender bears full responsibility for what is handed off.
- **per-user purge pointer dangling**:
  - `lt:t:` / `lt:e:` / `lt:promote:` / `lt:generalize:` / `lt:edit:` / `lt:deprecate:` pointers carried by **surviving** rows (and `entity_relations.source_memory_id`, which has no FK) may target purged rows — tolerated by the existing faces (the open-proposal check reads surviving-row sources only and never resolves targets back; encode/source_view pointer consumption answers a deleted row with the same 404 as a missing one);
  - no cascade cleanup ships with v1 — the boundary is recorded, not silently absorbed;
  - the one face the purge rewrites instead of tolerating: a surviving handoff note's `parent_handoff_id` pointing at a purged note is nulled before the DELETE (parent is audit metadata, nulling belongs to this same dangling-tolerance family; a third party's note is never FK-blocked by someone else's purge);
  - also an accepted boundary: event payload keys outside the anonymization whitelist (`memory.feedback`'s `query`, the login pair's `machine` label) are retained as-is — the actor link is already severed by the `human:purged:<sha8>` rewrite and these payloads have no read face beyond the DB itself.
- **DDD restructure final-state exemption face** (batch-14 closing rulings recorded as EX-1..12 — exemption-by-ruling wording, each with its provenance; changing any of these requires overturning the corresponding ruling first):
  - the `Lingtai` facade struct name stays (95+ consumer sites, pure churn for zero gain — EX-1); the facade's sync `search()` stays (zero production consumers, but the hybrid equivalence lock's sync arm carries ~15 assertions — EX-2); the facade's three convenience ports snapshot/index_view/export_md stay as one-line delegations (physically store/search, the composition-root shape — EX-3);
  - two MCP wire tool-description strings keep the legacy command wording `lingtai gen --target skill-md` (changing them is schema drift against the wire freeze — EX-4);
  - production string literals carrying milestone numbers (~31 sites in tracing/error/context strings) are not the comment surface and stay under the zero-behavior-change rule (EX-5); the rustdoc structured-list runs in types model.rs keep the standing exemption (EX-6);
  - the LDAP 37/38 count baseline delta (EX-7) and the zh-CN over-listing (EX-8) stay as informational records; the agent-memory-hub spec §12.20 orphans are process-archive history, not rewritten (EX-9);
  - the test-file numbering surface (~1807 sites, EX-10) is outside the "no milestone-number comment residue in production code" acceptance scope, cleaned in place only where touched; store's `redact_dsn` stays pub (production consumers verified — EX-11); examples/generate_devqa.rs (2077 lines) is not production crate code (EX-12);
  - the text-truncation primitives are single-sourced in `lingtai_types::text` (`truncate_chars`/`truncate_chars_ellipsis`, two semantic families); lingtai-llm and lingtai-ingest each keep one local mirror (the zero-workspace-dep / independent-leaf dependency red lines, with a single-source pointer in the doc comment).

**Long-term candidates**:

- **Stronger embedding-model selection** — the deep-tail gap: gold sits outside each road's top-100, and even the wide fusion window (hybrid_recall=240) only reaches R@200 0.9103 — the r@20 ≈ 0.717 plateau is a fusion-window construction limit, not an embedding limit; the embedding-limited share is the tail beyond R@200. The public-benchmark runner is in place, with LoCoMo/LongMemEval readings feeding the selection directly — see [docs/testing.md](testing.md) §1.1 and the §2.1 window curve.
- **Multimodal memory** — all three steps landed (M70 → M93 → M102): step one claude-code session-image reference placeholders (fingerprint references with payloads left in the source, see [docs/integrations.md](integrations.md) §3); step two the **docs face**: `[llm.vision]` describes markdown inline images into placeholder lines at ingest time — see [docs/integrations.md](integrations.md) §3; step three the **session-JSONL face** (M102): inline base64 image bytes ride the `RawSegment.images` sideband to the backfill stage, raw bytes always land under `<data_dir>/imgraw/` (even without a describer — description can be backfilled later), and the shared describer + cache appends the description onto the existing placeholder line (the M70 frozen format is untouched).
- **Domain fine-tuning** of the embedding model on LingTai's own corpus (the finetune-data pipeline feeds it; recipe in recipes/finetune-bge-m3.md).
- Handoff-note **active push over IM** (the webhook half landed — events-table fan-out to subscribed HTTP endpoints, pull-cursor + HMAC-signed at-least-once; see [docs/api.md](api.md) /api/webhooks).
- Graph-engine mirroring (revisit after readings); typed `kind` memory edges; an entity REST management face (alias manual add/remove and mis-merge correction).
- Per-tool identity at the MCP session layer; stats UI drill-down; `generate --all-scopes`.
- Wrapping migrations in pg_advisory_lock to eradicate the concurrent first-connect race.
- Business-time valid_at inside the memory body.

---

*Maintenance convention: this document rolls forward as the corresponding architecture surface changes; README is the entry-point quick view and yields to this document on conflict.*
