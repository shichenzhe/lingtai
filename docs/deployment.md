# Deployment & Operations (deployment)

English | [简体中文](deployment.zh-CN.md)

> **Scope**: This document is the authoritative reference for LingTai's storage operations and deployment topologies — backup and disaster recovery, the PG trio deployment, the graph-engine adapter layer, the PG single-writer guard, credential/log-surface security (tokens, cookies, DSN) and doctor, the export/cleanup operations surface, plus the single-machine/team/cluster deployment topologies and the pending-manual-acceptance checklist. For the configuration key reference see [configuration.md](configuration.md); for the test container environment see [testing.md](testing.md).

## 1. Backup and disaster recovery

- **Backup**: `[backup] strategy="snapshot" interval_secs=300 keep=24` — SQLite file snapshots kept on a rolling basis; PG goes through `pg_dump -Fc` (the password travels via the **PGPASSWORD env**, never argv; the pg_dump path can be overridden with PG_DUMP_BIN; a missing binary logs a startup warning). Snapshots on both backends use a **temp name + atomic rename write** (a hard kill/power cut leaves at most a `.tmp` residue — the final name is either fully written or absent). **pg_search-mode disaster recovery**: the dump embeds bm25 index DDL and extension items — the restore target database must have pg_search ≥ 0.25 + `shared_preload_libraries='pg_search'` (otherwise restore hard-fails at the index-creation step, correctly blocking "restore into a database that cannot run BM25"); the `schema "paradedb" already exists` error when restoring into a fresh database on the paradedb image is a known-benign ignore. The restore path has an acceptance smoke (accept-m3 stage B: dump → restore into a fresh database → connect → bm25 hit; for the script system see [testing.md](testing.md)).

## 2. PostgreSQL trio deployment

- **PG trio deployment**: three forms — the official paradedb image (ships pg_search+pgvector+preload) / existing PG plus deb/rpm/pkg packages (PG15+, `shared_preload_libraries='pg_search'` required) / managed PG without preload → the `bm25_backend="tantivy"` escape hatch. Connect doctrine: `CREATE EXTENSION IF NOT EXISTS pg_search` + the extversion ≥ 0.25 generation gate + v9 index self-healing. For the full deployment-topology picture see §7 of this document; for the key map of the team template `config.server.example.toml` see [configuration.md](configuration.md).

Minimal PG configuration (missing dsn / unreachable at startup = explicit error, never a silent fallback to sqlite):

```toml
[storage]
backend = "postgres"
data_dir = "./data"            # in pg_search mode this only holds the snapshot directory

[storage.postgres]
dsn = "postgresql://user:pass@host:5432/lingtai"
max_pool = 8                   # bm25_backend defaults to pg_search; "tantivy" = explicit escape hatch
```

## 3. Graph engine adapter layer (GraphBackend)

- **Graph engine adapter layer**: `GraphBackend` is an independent trait (three methods: `graph_neighborhood` / `sync_edges` / `rebuild_graph`) with three implementations — **RelationalGraph** (recursive CTE, common to both backends, default with zero drift), **AgeGraph** (Apache AGE openCypher, strong-consistency mirror in the same PG database and transaction; openCypher has no parameter binding — string values are escaped and concatenated via `cypher_escape`, and seed ids go through a whitelist), **Neo4jGraph** (neo4rs bolt native `$param` binding — injection structurally closed; cross-service **eventual consistency**: edge writes are mirrored via `EdgeMirrorHook`, failures log a warn + counter without rolling back, and a startup rebuild converges the full set; hops clamped to 1..=2 with dispatch across two whitelisted literal statements). **The memory_edges table is always the source of truth**: graph engines serve only as a query-surface mirror, node metadata is assembled live from the memories table, and the retrieval fusion path is untouched. **Graph/storage backend decoupling**: the authoritative key is `[storage.graph] graph_backend` (falls back to `[storage.postgres] graph_backend` when unset); `"neo4j"` is orthogonal to storage (sqlite/PG + Neo4j are both legal; sqlite+age is rejected at startup — same-database same-transaction premise); the three keys `{uri,user,password}` under `[storage.graph.neo4j]` are all required. Same-data same-query-set consistency across the three implementations is locked by real-container cases (container matrix in [testing.md](testing.md)).

## 4. PG single-writer guard

- **PG single-writer guard**: in PG mode, a successful connect = the session advisory lock has been taken (held long-term on a dedicated guard connection); a second lock-seeking instance on the same database fail-fasts with an explicit error — enforced at machine level (the cluster-role split demotes the semantics from "one database, one serve" to "one database, one scheduler holder": `role=api` replicas connect unguarded and coexist with the lock holder, see §7 Topology C; the guard permanently occupies one of max_pool). **Periodic liveness probing**: serve startup spawns a periodic task (default 30s, configurable via `guard_probe_secs`, 0 = off) that self-checks lock holding in `pg_locks` over the guard connection (probing both liveness and that the lock is held; the probe caps at a 10s timeout); lost connection / lost lock / timeout → `error!` + `exit(1)` fail-closed (stopping the service beats dual writers); on success it stays silent with zero logs. Deployment note: do not enable `idle_session_timeout` for the lingtai role (silently killing the guard = a split-brain window). SQLite mode is untouched (tantivy file lock).

## 5. Credential/log-surface security and doctor

- **Credentials and the log surface (`?token=`, M54 SEC-4)**: hitting any page with `?token=<t>` once to exchange it for a cookie is the official browser login gesture, and the query string travels further than the address bar — the **server-side access log** (a reverse proxy's default `combined` format records the full request line) and **browser history/bookmarks** all retain the plaintext token; the post-exchange redirect strips the parameter from the address bar but cannot scrub logs. Mitigations, in order of leverage:
  - **Do not log query strings**: the shipped `environments/cluster/nginx.conf` declares its own `log_format` recording `$uri` (the normalized path) instead of `$request` (the full request line), so the token parameter never reaches the access log (locked by a static test on the sample); a self-managed reverse proxy should copy the same recipe — no `$request`/`$args` in the log_format.
  - **Credentials out of the URL**: with `[auth.ldap]` configured, humans go through the `/login` web form or CLI `lingtai login` (the password travels in a POST body / hidden read, never a URL); `?token=` remains for programmatic/bookmarked use.
  - **Bound the exposure window**: login accepts an optional TTL — REST body key `expires_in_secs` / CLI `lingtai login --ttl-secs` — issuing short-lived tokens (server-side clamp 60s..365d; default = permanent, zero drift). See [configuration.md](configuration.md) §1a.
- **No-auth startup warning (SEC-2)**: with no `auth_token` configured **and** a non-loopback bind (the default `0.0.0.0:8420` qualifies), startup logs one warn line pointing at `[server] auth_token` — the "intranet trust period" positioning made visible: no-auth open on all NICs deserves a warning. Silence it by configuring auth (token or the LDAP block) or binding loopback; it never fires for the three authenticated forms.
- **Cookie Secure flag (SEC-3)**: where TLS terminates at the reverse proxy, set `[server] cookie_secure = true` — the login cookie (`?token=` exchange and `/login` form, both flows) then carries `Secure` (sent over HTTPS only). Do not enable on plain HTTP (browsers reject Secure cookies and login breaks). Key reference in [configuration.md](configuration.md) §1.
- **DSN security**: `redact_dsn` throughout the log/error chain; `strip_dsn_password` for display.
- **Static encryption at rest (T-8 ruling: deferred at the application layer, disk-level is the recipe)**: self-hosted memory peers (open-source mem0/Zep) do not ship application-layer column encryption either — the security boundary lives at the deployment tier (disk/volume encryption), cloud KMS being the hosted-SaaS play. The structural reason it stops there for lingtai: **the retrieval corpus is the secret** — transcripts/memory bodies are exactly what BM25 and the vector index must see, and an encrypted column cannot participate in either index (application-layer column encryption has a near-empty applicable surface here; credentials are already sha256-hashed, never stored plaintext). SQLCipher-style per-DB encryption would also cover SQLite only with no PG equivalent, breaking the dual-backend equivalence iron rule. Recipe: enable full-disk/volume encryption on the host (FileVault/LUKS/cloud volume encryption as fits) and restrict filesystem permissions on `data_dir`; TLS on the wire remains the reverse-proxy's job (§7).
- **doctor**: probes serve health (connectivity/index/auth as three-state rows; black-hole addresses hit a 5s timeout and report FAIL instead of hanging).

## 6. export and residue cleanup

- **export**: the Markdown escape hatch (exports the memory tier by scope/status; `--with-transcripts` opts in to appending T0 originals — `--transcript-max-chars` defaults to 24000 following the dream 24k convention, 0 means no truncation, and truncated lines are marked with `truncated`/`chars_total` rather than silently cut; `--owner <u>` (M56) filters the export to that user's `personal:<u>` memories in all statuses + owner=u transcripts — the same projection DAO as the REST export endpoint; local direct read = filesystem permission is the authorization). UI side: the `/ui/export` page + `/ui/export/download` single-file download (per-item semantics shared with and reused from the CLI).
- **cleanup-tmp.sh** (archived under `scripts/archive/` per the two-round script-consolidation rulings): residue cleanup (dry-run by default; `--yes <path>` + a `--count N` lock + 24h age protection).

### Per-user GDPR / offboarding runbook (M56)

The per-user face is `GET /api/users/{u}/export` (super admin or the user themselves; jsonl|md) + `POST /api/users/{u}/purge` (super admin only; body `{"scope":"memories"|"full"}`, default memories); the CLI `lingtai export --owner <u>` is the local sqlite direct-read twin of the export. Recommended order:

1. **Export first** (Art.20 portability, an export filed before any deletion): `?format=jsonl` is the machine-readable full-field form, `md` the human-readable one; the bundle covers all statuses — pending/conflict/archived included.
2. **Purge**: `memories` tier = the `personal:<u>` subtree (memories + version chain + vectors + touching edges + personal entity graph); `full` adds transcripts (owner=u) + handoffs (from/to). Shared project/team assets survive by design; the events audit stream is anonymized, never deleted. Idempotent — a re-run answers all-zero counts plus one more tombstone.
3. **Offboarding end state** = purge **then** the existing `DELETE /api/users/{u}` (the DELETE cascades user_tokens/scope_acl; purge alone leaves the account row in place — "reset" semantics, R-M56-8).
4. **Tombstone verification**: every purge lands a `user.purged` events row in the same transaction (actor = the operating super admin; payload = scope + ten counts + `username_purged` = `human:purged:<sha8>`) — the processing record for compliance; query the events table on either backend, e.g. `sqlite3 data/lingtai.db "select at, actor, payload from events where kind='user.purged'"` (PG: the same predicate on the events table).
5. **Index compensation**: the DB commit is the truth. If the serve log carries the purge index-cleanup warn (tantivy), probe with a search for a formerly-hit keyword — stale documents are wiped by the next serve restart (startup rebuilds the tantivy index from the memories table); pg_search deployments need no action (BM25 rows are inline with the table rows and die with the DELETE). Under the AGE/Neo4j graph-engine deployment forms, purge's raw `memory_edges`/entities DELETE does not traverse the edge-mirror write hook, so mirror-side rows may linger: the REST face self-heals (node metadata is assembled live from the memories/entities tables and the endpoints prune rows whose source row is gone), but DB-level mirror residue calls for a rebuild — the ready-made compensation port is `rebuild_graph`, which both AGE and Neo4j run in full at serve startup (a restart converges the mirror back to the adjacency-table source of truth).

## 7. Deployment topologies

**Topology A — single machine**: `lingtai serve` (sqlite) + Claude Code hooks pointing at the local machine (integration artifacts in [integrations.md](integrations.md)); the `lingtai local` 8421 gateway is optional.

**Topology B — team**: server-side PG trio (fact tables + pgvector + pg_search — paradedb image / deb+rpm+pkg + preload / managed PG via the tantivy escape hatch, see §2 of this document), the `config.server.example.toml` template; members configure `~/.lingtai/config.toml` (server_url+token) + watch sync (see [integrations.md](integrations.md)); admins use the UI for review/ACL. Only one serve instance runs per PG database (enforced at startup by the session advisory lock; a second instance errors out explicitly — see §4, the single-writer guard, of this document). Multi-team runbook in order: create accounts → members use their own token through the local gateway → enable the write gate (`[governance] require_approval`) → apply ACLs → project-team mapping. **With an enterprise LDAP/AD (M50)**: add an `[auth.ldap]` block to the server config (key table and the six startup validation rules in [configuration.md](configuration.md) §1a; direct-bind `dn_template` or service-account search — ask the directory admins which form the directory allows) and the account flow inverts — members onboard **self-service**: each machine runs `lingtai login` (username+password → JIT account creation, never super-admin, token written to that machine's `[client] auth_token`), replacing the admin's "create account → hand out token" loop; tokens are multi-instance (v16 `user_tokens` — one per machine, revocable individually from the `/users` page); super-admin rights are granted only by an existing super-admin on the `/users` page (PATCH is_admin) — the LDAP login path itself never elevates; disabled accounts (403 at login) and revocations take effect immediately.

**Topology C — cluster (cluster role split; read/concurrency scaling)**: the "stateless api replicas × N + singleton worker" paradigm (industry-isomorphic: GitLab web+Sidekiq / Mastodon / Django+Celery) on top of Topology B's PG trio — the shared PG stays the single source of truth and background scheduling converges into the one worker. The role key is `[server] role` (`all` / `api` / `worker`, default `all`; the `LINGTAI_ROLE` env overrides the toml per container — env > toml, the only divergence point of one shared image and config; an unknown value fails startup explicitly):

| role | HTTP face (REST/MCP/UI/auth) | guard (advisory lock) | three schedulers (dream/ingest/backup) |
|---|---|---|---|
| `all` (default) | yes | yes — fail-fast when the lock is unavailable | yes |
| `api` | yes | no — no lock taken, no guard connection | not spawned |
| `worker` | yes | yes, same as all | yes, same as all |

`all` and `worker` are behaviorally equivalent today (the two names are semantic self-documentation — single machine vs cluster scheduler holder — reserving room for future worker specialization); the worker keeps its HTTP face (doctor probes any role unchanged; the LB routes only the api services into its upstream, and a worker briefly taking traffic is harmless since it is a full-featured instance). The guard's mutual exclusion is demoted by the cluster-role split from "one database, one serve" to **"one database, one scheduler holder"**: `api` connects via the unguarded path (no lock, no guard connection) and coexists with the lock-holding worker, while a second `worker`/`all` instance on the same database still fails fast. Startup validation (fail-fast): cluster roles are PG-only (`api`/`worker` + `backend=sqlite` is rejected — sqlite files lock under multi-process sharing); `api` + `bm25_backend="tantivy"` is rejected with the error pointing at pg_search — **the tantivy escape hatch (managed-PG scenario) has no read-scaling capability** (worker tantivy is legal: a singleton local index is exactly the current behavior).

The reference stack ships in `environments/cluster/` (docker-compose, same style as the test-container environment):

```
nginx (:8420 public entry; round-robin upstream over the two api services, no stickiness — tokens carry no session state)
 ├─ lingtai-api ×2 (replica count adjustable)  LINGTAI_ROLE=api     anonymous /data volume (api runs no backup loop)
 └─ lingtai-worker ×1                          LINGTAI_ROLE=worker  restart: always; worker-snapshots volume (backup is
                                                                       worker-exclusive, zero snapshot contention on api)
                                                                       + ingestion-source mounts as needed (ingest adapters
                                                                       read session files, so the sources must reach the worker)
db (paradedb image — the PG trio self-contained) + neo4j (optional service, --profile graph)
```

Deployment rulings:

- **worker stays at exactly 1 replica**: two workers fail-fast into a restart loop (a restart storm) — not an HA lever. Worker availability = `restart: always` + the api plane surviving independently (a down worker stops scheduling while api replicas keep serving reads and online writes; dream artifacts wait for the worker to come back; startup/doctor/smoke steps and rolling-upgrade commands live in `environments/cluster/README.md`).
- **PG connection budget**: N × api `max_pool` + worker `max_pool` + the guard's 1 connection ≤ PG `max_connections` — rescale in server.toml as the replica count changes.
- **Rolling upgrade order**: api replicas one by one first, the worker last (an interrupted dream round is acceptable — the watermark keys resume on the next run).
- **Member onboarding is zero-change**: `server_url` points at the nginx address; watch and the `lingtai local` gateway are unchanged (see [integrations.md](integrations.md)).
- nginx hardening note: MCP streamable-http long connections (SSE) — if idle connections drop at the nginx default of 60s, set `proxy_read_timeout` as needed; the shipped `environments/cluster/nginx.conf` also carries the M54 access-log recipe (query strings kept out of logs — see §5 of this document).

**Topology D — remotely hosted MCP (OAuth authorization layer, M73)**: exposing `/mcp` to MCP clients outside the trusted perimeter (agents on other machines connecting directly instead of through a per-machine `lingtai local` gateway). Stacks on Topology B/C — the enabling recipe is three config sections together: `[server] auth_token` (prerequisite — auth must be on; auth off + `[auth.oauth]` present fails startup), `[auth.ldap]` (form login — the browser flow's full support face; a bootstrap-token-only deployment has no form and the OAuth browser flow is a known broken-link boundary), and `[auth.oauth]` (key table in [configuration.md](configuration.md) §1b; whole section absent = every OAuth face 404, zero drift). MCP-client onboarding (Claude Code direct-connection form) walks the seven-step flow of [architecture.md](architecture.md) §5: client discovery (credential-less /mcp → 401 challenge header → protected-resource metadata → AS metadata) → dynamic registration → browser authorization (consent page) → token → `Bearer <JWT>` on /mcp. **Authorizing as a super admin = a super-admin-permission client** (the consent page carries a warning banner for admin identities) — least-privilege practice: a dedicated normal account for MCP purposes keeps the client's permissions limited, but then /mcp direct connection is 403 (normal-user MCP goes through the local gateway — the JWT still rides the full REST ACL). Reverse-proxy note: `issuer` is derived from the request **Host** header — the proxy must pass Host through (`X-Forwarded-Host` is not supported; v1 expects the proxy configured against the real Host). Deferred: no refresh token — after the 60min TTL the client re-runs the authorization flow (R-M73-8).

## 8. Pending manual acceptance checklist

**Pending manual acceptance** (requires real environments; this list is the authoritative complete surface — the README acceptance quick-view links here):

- Two-machine watch sync;
- Claude Code full chain (SessionEnd→transcripts→dream→review→gen + the three PreCompact items);
- Real PG server deployment (including one of the three pg_search forms + a pg_dump backup/restore drill — the restore target database must have pg_search + preload);
- Cluster compose live smoke (`environments/cluster/`: stack up → `lingtai doctor` through the nginx entry; both api containers' logs show zero scheduler lines; the worker log shows the guard lock line plus `role=worker`; killing one api container leaves the other still serving);
- Multi-user three-role walkthrough;
- Real enterprise LDAP/AD integration (M50): one live login through all three faces — REST `POST /api/auth/login`, the `/login` web form, and CLI `lingtai login` (the container matrix covers osixia/openldap only; group mapping/SCIM/OIDC are recorded non-goals);
- On-prem vLLM/Embedding/Reranker live probing (reranker shape probing determines the `format` value — the tei/cohere dual forms are managed; other shapes still stay out of the pipeline);
- Graph engine deployment live probing (AGE extension install + `graph_backend="age"`, or a standalone Neo4j instance + `[storage.graph] graph_backend="neo4j"` — the same query surface across all three implementations);
- LOCOMO/LongMemEval real baseline runs (conversion command chain in [testing.md](testing.md), the eval external-benchmark section);
- Multi-Agent ingestion live-machine matrix (fixture-landed adapters pending real-machine verification — see [integrations.md](integrations.md)).
