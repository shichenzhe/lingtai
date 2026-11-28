# Configuration Reference (configuration)

English | [简体中文](configuration.zh-CN.md)

This document is the **authoritative reference for every section/key/default** of lingtai (server + client). Example-file conventions:

- **`config.example.toml` is the single example source** (local single-machine form); for the team PG deployment template see `config.server.example.toml`.
- **Zero-effective-key invariant**: every key in `config.example.toml` exists only as a commented example, zero effective keys (locked by the `example_config_effective_keys_frozen` test) — the invariant itself is in [docs/frozen-contracts.md](frozen-contracts.md).
- Degradation rule: all of `[llm.*]` is optional — unconfigured = capability off, never an error (retrieval degrades to pure BM25, L0/gen degrades by skipping segments).
- For deployment forms and operations background see [docs/deployment.md](deployment.md); for architecture background see [docs/architecture.md](architecture.md).

## 1. Server ([server])

| Section.key | Default | Description |
|---|---|---|
| `server.bind` | `0.0.0.0:8420` | Listen address |
| `server.auth_token` | none | Bootstrap super admin (optional; the management channel for users-table multi-user mode) |
| `server.role` | `all` | Cluster role: `all` (default, zero drift) / `api` (stateless read-scaling replica — no guard lock, no scheduler spawn) / `worker` (scheduler holder, behaviorally same as all); the `LINGTAI_ROLE` env overrides (env > toml; unset/empty = no override, unknown value fails startup); cluster roles are PG-only, and `api` rejects `bm25_backend="tantivy"`. See [docs/deployment.md](deployment.md) §7 Topology C |
| `server.cookie_secure` | false | Login-cookie Secure flag (M54 SEC-3): `true` appends `Secure` to the login cookie (`?token=` exchange and `/login` form, both flows) — for HTTPS (TLS-terminated / reverse-proxied) deployments; plain HTTP must not enable it (browsers reject Secure cookies and login breaks). See [docs/deployment.md](deployment.md) §5 |
| `server.rate_limit_per_min` | 0 (off) | Per-user rate limit (M68): max requests per **60s fixed window per token fingerprint** (key = first 16 hex of sha256(token); extraction shares the auth three channels Bearer / X-Lingtai-Token / cookie, no identity-table lookup; super-admin not exempt). One middleware layer covers `/api/*` + `/mcp` (HTTP-level 429 transport guard — MCP wire unchanged). Over quota → `429` + `Retry-After: <seconds to window end>` + `X-RateLimit-Limit`/`X-RateLimit-Remaining: 0`; while enabled the Limit/Remaining pair is attached to every counted response. **0 = off — no middleware mounted, zero headers, zero behavior drift**; requests carrying no token always pass through (no key to count, no headers). Recommended ≥ 300/min for hooks/watch polling shapes |
| `[auth]` (legacy keys such as tokens/admins) | — | **Removed (M15)**: rejected at the TOML **parse layer** with the offending key named; accounts live in the users table |
| `[auth]` empty section (neither the ldap nor the oauth sub-key) | — | **Removed (M15)**: the only form that still reaches startup — fails startup with migration guidance attached |
| `[auth.ldap]` | section absent = off (zero drift) | **LDAP identity source (M50)** — key table below; two binding forms, pick exactly one |
| `[auth.oauth]` | section absent = off (zero drift) | **OAuth authorization layer (M73)** — the built-in lightweight AS for remote-hosted MCP; subsection 1b below |

Minimal customization example (for the full commented dictionary see the frozen `config.example.toml` — that file has zero effective keys):

```toml
[server]
bind = "0.0.0.0:8420"
# auth_token = "<long random string>"   # Token auth: omit by default = off; a non-empty value = on (bootstrap super-admin channel)
#                                       # Generation suggestion: openssl rand -hex 32; multi-user accounts are created by the super admin via POST /api/users
```

### 1a. LDAP identity source ([auth.ldap], M50)

The whole section is optional — absent = the LDAP login capability is off, existing behavior byte-for-byte (zero drift: `/api/auth/login` stays 404; `/login` stays the notice page — POST gets the existing 401 without credentials, 404 with valid credentials). Only the `ldap` and `oauth` sub-keys are legal inside `[auth]` (anything else is rejected at the TOML parse layer). The example file keeps this entire block commented (zero-effective-key invariant). Two binding forms, exactly one: **direct bind** (`dn_template` only) or **search** (`user_base`+`user_filter` mandatory, service account optional).

| Section.key | Default | Description |
|---|---|---|
| `auth.ldap.url` | `""` (empty) | LDAP server `ldap://host:389` or `ldaps://host:636` (TLS on connect); section present but url empty fails startup (rule 1) |
| `auth.ldap.starttls` | false | STARTTLS negotiation on the plaintext port; mutually exclusive with `ldaps://` (rule 4) |
| `auth.ldap.timeout_secs` | 5 | connect/bind/search timeout (a fresh connection per login, no pool) |
| `auth.ldap.dn_template` | none | Direct-bind form: user DN template with the `{login}` placeholder (e.g. `uid={login},ou=people,dc=example,dc=com`) — no service account needed |
| `auth.ldap.service_dn` | none | Search form: service account DN for the pre-bind; legal without `service_password` (anonymous service bind), pairs with it when set |
| `auth.ldap.service_password` | none | Service account password; present without `service_dn` fails startup (rule 6 — an orphan key is a config leftover) |
| `auth.ldap.user_base` | none | Search base DN (mandatory in the search form, rule 3) |
| `auth.ldap.user_filter` | none | Search filter with the `{login}` placeholder, e.g. `(&(objectClass=person)(uid={login}))` (mandatory in the search form, rule 3) |

**Startup validation, six rules (fail-fast — config errors must not be silent; the empty-string `auth_token` precedent)**:

1. Section present but `url` empty → error (configuring the section without a server address is the worst state — must not be silently treated as off);
2. `dn_template` together with any service-form key (`service_dn`/`service_password`/`user_base`/`user_filter`) → error (direct bind and search are mutually exclusive);
3. Service form missing `user_base` or `user_filter` → error (the two are mandatory for locating the user DN; `service_dn`/`service_password` are optional — anonymous bind/search is a deliberately allowed form);
4. `ldaps://` (case-insensitive) + `starttls = true` → error (double TLS wrapping; most servers reject it);
5. No binding form at all (only `url`) → error (no way to locate the user DN — every login would be Unreachable; fail fast at startup);
6. Orphan `service_password` without `service_dn` → error (the password only pairs with a service account DN).

LDAP login behavior (pipeline, JIT, multi-token) is in [docs/architecture.md](architecture.md) §5; the login surfaces in [docs/api.md](api.md).

**Token TTL (M54 SEC-1) — optional per login, no global default**: `POST /api/auth/login` takes an additive body key `expires_in_secs` (u64; 0/absent = permanent) and the CLI passes it through as `lingtai login --ttl-secs <N>`; values are clamped server-side to 60..31_536_000 (1 minute..365 days) without a 400. The issued token's expiry lands in `user_tokens.expires_at` (migration v17) and is enforced at authentication — an expired token answers 401 the same as an unknown one; JIT account creation honors the TTL too (the first token carries the requested expiry). Long-lived credentials such as the watch daemon's stay permanent by default — the deliberately absent global TTL default prevents auto-expiring them (spec ruling R-M54-2). The `reset-token` management action keeps issuing a permanent token (reset = fresh start).

### 1b. OAuth authorization layer ([auth.oauth], M73)

The whole section is optional — absent = every OAuth endpoint stays unmounted (404) and the JWT credential channel stays inert, existing behavior byte-for-byte (**zero drift**; the five routes and the channel semantics are in [docs/api.md](api.md) §1). **Prerequisite**: `[server] auth_token` must be present — OAuth without an identity face is a dead end (the authorize flow presupposes a login state), so auth off + this section present **fails startup** with guidance in the error. The example file keeps this entire block commented (zero-effective-key invariant).

| Section.key | Default | Description |
|---|---|---|
| `auth.oauth.signing_key` | `""` (empty) | JWT HS256 signing secret — **effectively required**: a shorter-than-32-bytes value fails startup (RFC 7518 strength floor for HS256); generate with `openssl rand -base64 48` |
| `auth.oauth.token_ttl_secs` | 3600 | access-token TTL in seconds (60min); values below 60 fail startup (a too-short TTL means the token expires as the client receives it) |

Minimal enabling configuration (the remote-hosted-MCP recipe — see [docs/deployment.md](deployment.md) §7; LDAP form login additionally recommended so normal users can complete the browser flow; a bootstrap single-admin deployment can skip the form — append `&token=<bootstrap>` to the authorization URL for the exchange path, see the live-check note in Topology D):

```toml
[server]
auth_token = "<openssl rand -hex 32>"   # prerequisite: auth must be on

[auth.oauth]
signing_key = "<openssl rand -base64 48>" # ≥32 bytes enforced
token_ttl_secs = 3600                   # optional (this is the default)
```

## 2. Storage ([storage] / [storage.postgres] / [storage.graph])

| Section.key | Default | Description |
|---|---|---|
| `storage.data_dir` | `./data` | SQLite directory/index/snapshots |
| `storage.backend` | `sqlite` | With `postgres`, `[storage.postgres] dsn` is required (missing/unreachable fails startup, **no fallback**) + `max_pool=8` |
| `storage.postgres.bm25_backend` | `pg_search` | BM25 channel: `pg_search` (built-in, requires ≥ 0.25 + preload) / `tantivy` (escape hatch); unknown values fail startup |
| `storage.postgres.graph_backend` | `relational` | Graph query-surface engine (**fallback key**): `relational` / `age` (PG-only, requires `CREATE EXTENSION age`) / `neo4j` (parameters in `[storage.graph.neo4j]`) |
| `storage.postgres.guard_probe_secs` | 30 | Guard-connection split-brain probe interval in seconds; lost connection/lost lock/timeout → fail-closed exit; **0=off**. See [docs/deployment.md](deployment.md) |
| `storage.graph.graph_backend` | none (falls back to the postgres key) | **Authoritative key** (when both keys are set this one wins); `neo4j` is orthogonal to the storage backend (sqlite/PG + Neo4j is legal, sqlite+age is rejected at startup) |
| `storage.graph.neo4j.uri/user/password` | none | All three keys are required when `graph_backend = "neo4j"` (any missing one fails startup with the key named) |

## 3. Backup ([backup])

| Section.key | Default | Description |
|---|---|---|
| `backup.strategy/interval_secs/keep` | `snapshot/300/24` | Rolling snapshots |

## 4. LLM capabilities ([llm.chat] / [llm.chat_small] / [llm.embedding] / [llm.reranker] / [llm.vision])

| Section.key | Default | Description |
|---|---|---|
| `llm.chat.base_url/model/api_key` | none = capability off | OpenAI-compatible; consumed from the same source by eval `--qa-judge` |
| `llm.chat.enable_thinking` | not sent | Thinking-mode switch passed through — disabling thinking is measurably much faster; the default request body has zero drift |
| `llm.chat_small.base_url/model/api_key/enable_thinking` (M82) | none = discriminative passes on the main model (zero drift) | Discriminative/extraction **small model** (Graphiti-style tiering) — a full independent ChatCfg shape. Unconfigured, or configured but invalid (unparseable base_url etc.), degrades with a single startup warn to the main `[llm.chat]` client (the same Arc instance — byte-identical behavior). Routing (see [docs/architecture.md](architecture.md) §7): **small** = audit / audit_write (the on-write hook inside encode) / entity / link / merge / promote; **main** = encode summarization / upgrade / profile. The `dream scheduler started` log carries the additive `chat_small` field |
| `llm.embedding.base_url/model/api_key/dims` | none = pure BM25 | dims defaults to 1024 |
| `llm.embedding.query_prefix` (M67) | none = both faces bare text (zero drift) | query-side instruction prefix for instruction-aware embedders (e.g. Qwen3-Embedding `"Instruct: …\nQuery: "`) — applied only to retrieval/query embeddings ([`embed_queries`]); the document face (ingest/backfill) stays bare per the vendors' passage-side convention |
| `llm.reranker.base_url/api_key/format/model` | none = no re-ranking | Dual forms: `format` defaults `"tei"` / `"cohere"`; `model` is passed through only in the cohere form; an unknown format fails startup with an explicit error |
| `llm.vision.base_url/model/api_key/enable_thinking` (M82) | none = image references kept verbatim (zero drift) | VLM image description for docs ingestion — an OpenAI-compatible **multimodal** endpoint (image rides the `image_url` data-URL part of the user message). Consumed only by the `docs` agent on the incremental-ingest scheduler; invalid config degrades with a single warn (images stay verbatim, the scheduler is not blocked). Scope: markdown **inline relative-path** references only — `http(s)://` and absolute paths are skipped as-is; PDF ingestion is deferred (ruling: convert to md externally first). Preprocessing (constant, not configurable): proportional downscale when the long edge >1568 + JPEG q85 re-encode; small images pass through byte-identical; GIF takes the first frame. Thinking models need `enable_thinking = false` (otherwise the reply text stays in `reasoning_content` and the call counts as failed — fail-open keeps the original line). Cache: keyed by the **original** image's sha256 under `<data_dir>/imgcache/` — see §10 for the client-side face |

## 5. dream offline consolidation ([dream] / [dream.link] / [dream.entity_graph])

| Section.key | Default | Description |
|---|---|---|
| `dream.schedule_secs` | 3600 | Scheduling interval |
| `dream.default_user` | `default` | The user that dream rows with owner=="default" map to (one same-source mapping used in three places: encode landing / audit reverse-resolution / profile aggregation) |
| `dream.audit_sample` | 20 | 0=off |
| `dream.upgrade_scan` | 2000 | 0=off (includes approval reconciliation) |
| `dream.merge_scan` | 1000 | 0=off |
| `dream.decay_soft_days` | 90 | ×0.9 with floor 0.1; 0=soft tier off |
| `dream.decay_hard_days` | 180 | and conf<0.2 → conflict proposal; both params 0 = the whole tier off |
| `dream.redact` | true | LLM pipeline double-filtering switch |
| `dream.audit_on_write` | true | On-write audit contradiction hook switch |
| `dream.profile` | true | Profile-level switch |
| `dream.invalidate_on_rewrite` | true | Session-rollback soft-invalidation linkage — when Rewrite re-captures, old source memories are batch-set to conflict (soft-invalidation never deletes, manual rollback possible); false = the three-state verdict is still returned but no linkage |
| `dream.promote` | true | Promotion-tier master switch (false = short-circuits the whole tier; default zero drift is guaranteed by the ACL eligibility gate) |
| `dream.promote_scan` | 500 | Per-round candidate cap (near-window, no watermark; 0=off) |
| `dream.promote_confidence_floor` | 0.7 | L1 low-confidence human-review threshold |
| `dream.generalize_confidence_floor` | 0.8 | L2 generalization human-review threshold (stricter than L1) |
| `dream.promote_dedup_sim` | 0.6 | Pre-write dedup similarity floor against the target store (shared by L1/L2) |
| `dream.entity_graph.enabled` | **false** | Entity-graph master switch (cost gate; false = skip entirely without consuming the watermark, re-enabling resumes scanning from the watermark) |
| `dream.entity_graph.hops` | 1 | Entity adjacency traversal hop cap (query-surface parameter; clamped to 1..=2 to prevent deep-chain explosion) |
| `dream.link.top_n` | 8 | Link-tier knn candidate neighbor count; 0=that tier off |
| `dream.link.sim_floor` | 0.35 | Link-tier candidate cosine floor |

## 6. Write gate ([governance])

| Section.key | Default | Description |
|---|---|---|
| `governance.require_approval` | `[]` = pass-through | Scope-prefix gate list |

## 7. Generated artifacts ([gen])

| Section.key | Default | Description |
|---|---|---|
| `gen.l0` | true | L0 endpoint switch (false→404) |
| `gen.l0_sessions` | 8 | Input window |
| `gen.l0_lines` | 15 | Output line cap |

## 8a. Webhook delivery ([webhook], M64 + M69)

Scheduling parameters only — the subscription list itself lives in the `webhooks` table and is managed dynamically over REST (`/api/webhooks`, users-family admin gate); subscriptions created there take effect immediately, no restart. Delivery model: pull-cursor scheduler (at-least-once; a failed event retries with **exponential backoff** (M69) — next eligible time = now + min(base×2^(attempts-1), cap), persisted per event in kv so it survives restarts — and is skipped with an observable `webhook.skipped` event after `max_attempts` rounds; head-of-line blocking per subscription preserves order). Dead-letter auto-disable (M69): each skip increments a per-subscription consecutive-skip counter (reset by any successful delivery); reaching `disable_after_skips` sets the subscription `enabled=false` and appends a `webhook.disabled` audit event (payload: webhook_id/url/consecutive_skips/threshold) — re-enabling via `PATCH enabled=true` restarts the count from zero. Each delivery POSTs the full event envelope with an HMAC-SHA256 signature header (`X-Lingtai-Signature`; the secret is server-generated at subscription creation and visible exactly once). Keys: `interval_secs` (default 10, clamped ≥1) / `batch` (default 100, per-subscription per-tick fetch cap) / `max_attempts` (default 5) / `backoff_base_secs` (default 10, clamped ≥1) / `backoff_cap_secs` (default 3600) / `disable_after_skips` (default 3; **0 = auto-disable off**). Backoff and dead-letter disable are on by default (safe defaults — Stripe/GitHub convention); old configs without the new keys keep working via serde defaults with the upgraded retry rhythm. Note: unlike `[ingest]` (empty `agents` = no scheduler), the webhook scheduler is **always spawned** on scheduler-holding roles (R-M64-7 — subscriptions are dynamic; an absent `[webhook]` section means defaults, not off; with zero subscriptions each tick short-circuits on the first lookup and writes nothing). The subscription `url` is admin-gated (users-family) — the SSRF surface (localhost/intranet/metadata endpoints) is inside that trust boundary per R-M64-4.

## 8. Incremental ingestion ([ingest])

| Section.key | Default | Description |
|---|---|---|
| `ingest.agents` | `[]` | Enabled adapter names (empty = no ingestion scheduler spawned; M74 adds the `docs` shape — local-directory markdown ingestion, `--path` mandatory on CLI, no default roots) |
| `ingest.roots.<agent>` | _(absent)_ | Per-agent scan-root override (M75 `[ingest.roots]` table: key = agent wire name, value = path array). A present key (even an empty array) **fully replaces** that agent's default roots (empty = deliberately scan nothing); an absent key keeps the default-roots behavior — the zero-drift path for the existing 13 agents. Missing directories warn once at startup and scan as empty |
| `ingest.interval_secs` | 300 | Scan interval (clamped ≥1) |
| `ingest.quiet_secs` | 120 | Session quiet-period determination (mtime must be this far in the past before a session counts as finished writing) |

## 8b. Transcripts retention ([transcripts], M83)

Raw-session retention policy — **on by default** (R-M83-1, user ruling; industry anchor: Claude Code local transcripts `cleanupPeriodDays` 30-day default, Anthropic cloud 30 days). An absent section means the defaults, not off; `retention_days = 0` is the explicit off. Expiry is **tombstone, not delete**: `content` is blanked and `purged_at` stamped, the row and its metadata stay (id/machine/project/session_id/agent/at/owner) — `lt:t:` row-id pointers resolve to a `purged` placeholder (200), never a broken 404. Two exemptions keep rows alive: **referenced** (an active memory's `sources` carries an `lt:t:` pointer naming the row id — content-addressed second-generation pointers degrade to the changed→purged path instead) and **not-yet-encoded** (row id beyond the owner's dream watermark `enc:o:<owner>`, or no watermark at all). The scheduler runs only on scheduler-holding roles, batches ≤500 rows per tick (oldest first), warns with the pending count before the first cleanup (legacy-library visibility; `lingtai export`/per-user export is the escape hatch for content you need to keep), and appends one `transcripts.purged` event per productive round.

| Section.key | Default | Description |
|---|---|---|
| `transcripts.retention_days` | 30 | Days of `at` age past which a row is purged (both exemptions applied); **0 = off** (the old keep-forever behavior) |
| `transcripts.interval_secs` | 3600 | Cleanup loop interval (clamped ≥60) |

## 9. Retrieval parameters ([search] / [search.type_weights])

| Section.key | Default | Description |
|---|---|---|
| `search.recency_weight` | 0.1 | w_r |
| `search.confidence_weight` | 0.0 | w_c (measured to be a harmful factor) |
| `search.recency_tau_days` | 30 | τ |
| `search.rrf_k` | 60 | RRF constant (0 clamped to 1) |
| `search.query_rewrite` | false | BM25-road query rewrite (double gate: requires `[llm.chat]`; on failure falls back to the original query) |
| ~~`search.graph_weight`~~ / ~~`search.edge_weight_floor`~~ | — | **Removed 2026-11-25**: the retrieval graph road was repealed after the real-corpus A/B measured a uniform negative gain (MRR -19.4%, weight-independent). Deployments that still set these keys get a TOML unknown-key error on restart — delete the two lines |
| `search.rerank_top` | 20 | Re-ranking window (0 clamped to 1) |
| `search.bm25_road_weight` | 1.0 | RRF BM25-road weight (0 = zero contribution from that road; negatives clamped to 0; NaN errors; inf is legal) |
| `search.vec_road_weight` | 1.0 | RRF vector-road weight |
| `search.rerank_context` | `plain` | Re-ranking text context: `plain` / `meta` (appends date+tags); unknown values error at parse time |
| `search.query_rewrite_roads` | `bm25` | Which roads the query rewrite feeds: `bm25` / `both` |
| `search.hybrid_recall` | 30 | Recall count for the two roads (0 clamped to 1; the over-fetch window is capped at CAP 200) |
| `search.mmr_lambda` | 0.0 | MMR diversity re-ranking λ: when >0, MMR selection picks limit items from the re-ranking/weighted window; off by default |
| `search.type_weights.<type>` | no sub-table = all 1 | Type routing weights: five explicit type keys, the hybrid ranking segment multiplies each row by w_type; 0 = invalid (rejected at parse) |

## 10. Client (~/.lingtai/config.toml, [client])

Client config precedence: `LINGTAI_URL` / `LINGTAI_TOKEN` environment variables > `~/.lingtai/config.toml` > built-in defaults. `lingtai config init` creates the skeleton, `config set` rewrites key by key.

| Section.key | Default | Description |
|---|---|---|
| `client.server_url` | built-in default | serve root address (REST `/api` and MCP `/mcp` same origin) |
| `client.gateway_bind` | built-in default | The http reverse-proxy listen address for `lingtai local` (default 127.0.0.1:8421) |
| `client.auth_token` | empty = not sent | The serve auth token (effective precedence `LINGTAI_TOKEN` env > this key) |
| `client.memory_dir` | empty = not enabled | The auto memory sync root directory for `lingtai watch` (points at the same directory as Claude Code's autoMemoryDirectory) |
| `client.watch_scope` | built-in default | The scope `lingtai watch` syncs |
| `client.default_user` | `default` | The user segment of the MCP default landing: when the `lingtai local` gateway's mem_add has no scope it lands on `personal:<default_user>` — aligned with the upstream serve `[dream] default_user` |
| `client.shared_cache_dir` | empty = default path | The shared cache root directory for `lingtai pull` (empty = lands at `~/.lingtai/shared-cache`; **when non-empty, watch overlay refresh is enabled**) |
| `llm.vision.base_url/model/api_key/enable_thinking` (M82) | section absent = no image recognition | The **client-side** `[llm.vision]` face — consumed only by `lingtai ingest docs` (local markdown image description before the push; same placeholder-line format and preprocessing as the serve face, see §4). Cache lands at `~/.lingtai/imgcache/`, keyed by the original image's sha256 (no key to configure the directory). **`lingtai config set` has no channel for this key — hand-edit the TOML** (set covers only the seven `[client]` keys above; `config init`'s skeleton output stays byte-identical, the section serializes only when present). No env override for this section |

Client HTTP behaviour: requests to lingtai's own face (serve / `lingtai local` gateway / REST — addresses are always loopback or LAN) always connect directly, bypassing the system proxy (a system proxy such as Clash hijacking loopback traffic only adds start-up stalls and link breakage). User-configured external LLM/embedding/reranker endpoints (`[llm.*]`) keep the system proxy (a corporate network may depend on it for outbound access).

---

The server defaults to sqlite; **team deployment template `config.server.example.toml`** (PG trio prerequisites: the server has pgvector installed + pg_search in the default schema (≥ 0.25 + `shared_preload_libraries`; the three deployment forms are in [docs/deployment.md](deployment.md) / README) — missing → startup error; the deployment machine's PATH has pg_dump — missing → warn).

