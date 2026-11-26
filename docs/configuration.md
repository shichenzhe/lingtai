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
| `[auth]` (any form, including an empty section) | — | **Removed**: presence fails startup with migration guidance; accounts live in the users table |

Minimal customization example (for the full commented dictionary see the frozen `config.example.toml` — that file has zero effective keys):

```toml
[server]
bind = "0.0.0.0:8420"
# auth_token = "<long random string>"   # Token auth: omit by default = off; a non-empty value = on (bootstrap super-admin channel)
#                                       # Generation suggestion: openssl rand -hex 32; multi-user accounts are created by the super admin via POST /api/users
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

## 4. LLM capabilities ([llm.chat] / [llm.embedding] / [llm.reranker])

| Section.key | Default | Description |
|---|---|---|
| `llm.chat.base_url/model/api_key` | none = capability off | OpenAI-compatible; consumed from the same source by eval `--qa-judge` |
| `llm.chat.enable_thinking` | not sent | Thinking-mode switch passed through — disabling thinking is measurably much faster; the default request body has zero drift |
| `llm.embedding.base_url/model/api_key/dims` | none = pure BM25 | dims defaults to 1024 |
| `llm.reranker.base_url/api_key/format/model` | none = no re-ranking | Dual forms: `format` defaults `"tei"` / `"cohere"`; `model` is passed through only in the cohere form; an unknown format fails startup with an explicit error |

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

## 8. Incremental ingestion ([ingest])

| Section.key | Default | Description |
|---|---|---|
| `ingest.agents` | `[]` | Enabled adapter names (empty = no ingestion scheduler spawned) |
| `ingest.interval_secs` | 300 | Scan interval (clamped ≥1) |
| `ingest.quiet_secs` | 120 | Session quiet-period determination (mtime must be this far in the past before a session counts as finished writing) |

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

Client HTTP behaviour: requests to lingtai's own face (serve / `lingtai local` gateway / REST — addresses are always loopback or LAN) always connect directly, bypassing the system proxy (a system proxy such as Clash hijacking loopback traffic only adds start-up stalls and link breakage). User-configured external LLM/embedding/reranker endpoints (`[llm.*]`) keep the system proxy (a corporate network may depend on it for outbound access).

---

The server defaults to sqlite; **team deployment template `config.server.example.toml`** (PG trio prerequisites: the server has pgvector installed + pg_search in the default schema (≥ 0.25 + `shared_preload_libraries`; the three deployment forms are in [docs/deployment.md](deployment.md) / README) — missing → startup error; the deployment machine's PATH has pg_dump — missing → warn).

