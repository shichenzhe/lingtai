# Configuration Reference (configuration)

English | [简体中文](configuration.zh-CN.md)

This document is the authoritative reference for every configuration **section / key / default / degradation boundary** of lingtai, covering both config surfaces:

- the **server config file** (`config.toml`, consumed by `lingtai serve`), and
- the **client config** (`~/.lingtai/config.toml`, consumed by the `lingtai` CLI).

It is written for operators deploying or running a lingtai server and for anyone pointing the CLI at one.

Reading order: the [surface overview](#configuration-surface-at-a-glance) is a one-table map of every section; §1–§15 and §17–§18 are the per-section references (keys, defaults, semantics); §16 collects the degradation rules, deliberately-absent keys, and removals.

## Conventions

- **`config.example.toml` is the single example source** (local single-machine form); for the team PG deployment template see `config.server.example.toml`.
- **`config.example.toml` is a real reference config**: every effective key appears with its default value — copying the file as `config.toml` yields the default behavior unchanged; capability keys whose default is *absent* (the `[llm.*]` / `[auth.ldap]` / `[auth.oauth]`) stay as commented examples — uncommenting enables them. The documented key set and the defaults-equal-code invariants are locked by the `example_config_effective_keys_frozen` test in `crates/lingtai-server/src/config/tests.rs` (the test name is historical — the freeze itself has since been lifted).
- Deriving a working config: copy the example, rewrite the values you want changed (e.g. bind / data_dir), and uncomment what you need, e.g.

  ```bash
  sed 's|8420|9420|; s|\./data|/srv/lingtai/data|' config.example.toml > config.toml
  ```

- **Degradation rule**: optional capabilities degrade quietly when unconfigured — never an error (the full list is in §16).
- Deployment forms and operations background: [docs/deployment.md](deployment.md); architecture background: [docs/architecture.md](architecture.md).

## Configuration surface at a glance

| Section | Controls | Default posture |
|---|---|---|
| `[server]` | listen address, bootstrap token, cluster role, cookie Secure flag, per-user and anonymous rate limits, trusted reverse proxies | zero-config single node |
| `[auth]` → `[auth.ldap]` / `[auth.oauth]` | identity sources: LDAP login, OAuth authorization server | both sub-sections absent = both off |
| `[security]` | master key for secrets stored in the database (the model access settings) | unset = key file auto-created under the data directory at startup |
| `[storage]` / `[storage.postgres]` | storage backend, BM25 channel, guard probe | sqlite + local `./data` |
| `[backup]` | rolling snapshots | on (300s interval, keep 24) |
| `[llm.chat]` / `[llm.chat_small]` / `[llm.embedding]` / `[llm.reranker]` / `[llm.vision]` | LLM capabilities | each section absent = that capability off |
| `[dream]` / `[dream.entity_graph]` | offline consolidation passes | passes on by default; entity graph **off** |
| `[governance]` | write-approval scope gate | empty list = pass-through |
| `[gen]` | removed 2026-12-16 (Occam batch H) — a leftover section fails startup with the section named | — |
| `[ingest]` / `[ingest.roots]` | incremental session/document ingestion | empty agents = no scheduler |
| `[webhook]` | event-delivery pacing and guardrails | scheduler always runs on defaults |
| `[transcripts]` | raw-transcript retention | **on by default, 30 days** |
| `[prospective]` | prospective-memory due-trigger scan | **on by default, 60s** |
| `[monitor]` | dream output telemetry gate (SPC narrowed form) | **on by default, 600s** |
| `[events_retention]` | events ledger tiered retention | **on by default, 86400s** |
| `[search]` / `[search.type_weights]` | retrieval ranking parameters | tuned defaults, no LLM required |
| `[mcp]` | native MCP skills channel (SEP-2640) | **off** (`skills_supply = false`); `skills_supply = true` is the explicit opt-in |
| `[client]` (+ `[llm.vision]` in the client file) | CLI addressing, local gateway | built-in defaults |

> Recommended ready-to-copy pairings live in `docs/recipes/`: **llm-tiered-config.md** (tiered posture — main model for generation, small model for discrimination/extraction, VLM for docs images). The former **finetune-bge-m3.md** (embedding fine-tuning data recipe, GAP-9 follow-on) was removed on 2026-12-16 with the `finetune-data` generate target (Occam batch H).

## 1. Server core ([server])

| Section.key | Default | Description |
|---|---|---|
| `server.bind` | `0.0.0.0:8420` | Listen address |
| `server.auth_token` | none | Bootstrap super-admin token (optional; doubles as the management channel for users-table multi-user mode). Omitted = auth off; a non-empty value = auth on for every surface (REST `/api`, MCP `/mcp`, Web UI); an **empty string fails startup**. Generate with `openssl rand -hex 32`; the value is charset-checked (ASCII letters/digits and `-._~+/=` only — anything else fails startup). With the key absent and a non-loopback bind (not `127.0.0.1` / `::1` / `localhost`) startup logs one warn: anyone who can reach the host reads and writes everything. Multi-user accounts are created by the super admin via `POST /api/users` |
| `server.role` | `all` | Cluster role: `all` (default) / `api` (stateless read-scaling replica — holds no guard lock, spawns no schedulers) / `worker` (scheduler holder; behaviorally identical to `all` today). The `LINGTAI_ROLE` env var overrides (env > toml; unset/empty = no override; unknown value fails startup). Cluster roles are PG-only, and `api` rejects `bm25_backend="tantivy"`. See [docs/deployment.md](deployment.md) §7 Topology C |
| `server.cookie_secure` | false | Login-cookie Secure flag: `true` appends `Secure` to the login cookie (both the `?token=` exchange and the `/login` form flows) — for HTTPS (TLS-terminated / reverse-proxied) deployments. Plain HTTP must not enable it (browsers reject Secure cookies and login breaks). See [docs/deployment.md](deployment.md) §5 |
| `server.rate_limit_per_min` | 0 (off) | Per-user rate limit — mechanics in §1.1 |
| `server.rate_limit_anon_per_min` | 0 (off) | Anonymous rate limit: throttles only requests whose all three credential channels are empty, on the programmatic prefixes `/api` `/mcp` `/oauth` `/.well-known` (the static UI face stays passthrough — a browser loading css/js is never throttled); same 60s fixed-window / 429 + headers mechanics as the per-user limiter, keyed by the **client IP** (an IPv6 /64 counts as one address, so the devices behind one /64 share the window) — the connection's peer address, or the client address it forwards in `X-Forwarded-For` once the proxy is listed in `server.trusted_proxies` (next row). Mounted only when auth is on (`server.auth_token` present) — it wraps the auth middleware, which a no-auth deployment does not have. Needs the peer-address extension — the real serve always mounts it; in-process tests without it fail open. The 429 hit count surfaces in stats `auth.anon_throttled` |
| `server.trusted_proxies` | `[]` (off) | Trusted reverse-proxy networks — CIDR such as `10.0.0.0/8`, or a bare address meaning that one host. Empty (the default) = the forwarding header is never read, so a direct client cannot pick its own rate-limit key. Once the peer address falls inside a listed network, the anonymous limiter keys on `X-Forwarded-For` instead: every header line is read as one list (RFC 9110 — a proxy that appends its address as a separate line must not leave the client's own first line as the key), scanned from the right, and the first address outside the trusted networks is the client — scanning stops there, so entries the client wrote itself further left (forged or unparsable) are neither read nor able to void the header (a multi-tier CDN → nginx → LingTai chain works once every tier's address is listed). A missing header, an unparsable entry to the right of that address (garbage or non-text bytes — what the trusted chain itself appended is unreadable) or an all-trusted chain falls back to the peer address. Consumed by the anonymous limiter and by the failed-login throttle's address dimension (§2.1); the per-user window is keyed by token. The proxy must append the header (nginx: `proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;`). **List every proxy address in the chain and nothing else — an address inside the list can choose any key it likes (on the login face: rotate past the address dimension, or land failed logins on somebody else's address and shut that address out of the login page), so never widen it to all private ranges** (LAN clients would land inside the trusted set and their forged entries would be believed). A tier missing from the list becomes the key: all clients arriving through it share one window. IPv4-mapped notation (`::ffff:10.0.0.0/104`) is accepted and normalized to IPv4 with the prefix reduced by 96; a mapped network whose prefix is below 96 cannot cover the IPv4 part and is rejected at startup. An invalid entry fails startup naming the key and the value |
| `server.metrics_enabled` | true | Prometheus `/metrics` endpoint: `true` installs the global metrics recorder and mounts `GET /metrics` (Prometheus text format; auth on → 401 without credentials, same as `/api/*`); `false` skips installation and the route is not mounted (404 shape). Metric families and the cardinality guard are in [docs/api.md](api.md) §1.7. Counters are process-lifetime — scrape-side `rate()` handles restarts |

Minimal customization example (the full annotated key reference is `config.example.toml`):

```toml
[server]
bind = "0.0.0.0:8420"
# auth_token = "<long random string>"   # Token auth: omit = off; non-empty = on (bootstrap super-admin channel)
```

### 1.1 Rate limiting in detail (`server.rate_limit_per_min`)

- Quota model: max requests per **60s fixed window per token fingerprint** (key = first 16 hex of sha256(token)). Token extraction shares the auth channels (Bearer / `X-Lingtai-Token` / cookie) — no identity-table lookup; the super admin is not exempt.
- Scope: one middleware layer covers `/api/*` + `/mcp` (an HTTP-level 429 transport guard — the MCP wire itself is unchanged); the OAuth endpoint group mounts the same layer on its own sub-router.
- Over quota → `429` + `Retry-After: <seconds to window end>` + `X-RateLimit-Limit` / `X-RateLimit-Remaining: 0`; while enabled, the Limit/Remaining pair is attached to every counted response.
- **0 = off** — no middleware mounted, zero headers, zero behavior drift. Requests carrying no token always pass through (no key to count, no headers).
- Counters are process-local state: in a cluster every replica keeps its own window, so a client spread over N replicas gets about N× the configured quota.
- Recommended ≥ 300/min for hooks polling shapes.

### 1.2 Anonymous rate limiting (`server.rate_limit_anon_per_min`)

- Second window on the same `RateLimitStack`, keyed by **peer IP** (from the axum `ConnectInfo` extension; absent → pass through, fail open). By default the key is the TCP peer — `X-Forwarded-For` is not read, so behind a reverse proxy every anonymous request shares the proxy's single window; listing the proxy's network in `server.trusted_proxies` (§1 table) switches the key to the forwarded client address. IPv6 clients are counted per /64 — the same measure as the failed-login throttle's address dimension (§2.1). Requests carrying any credential (Bearer / `X-Lingtai-Token` / cookie) are exempt — this window only counts fully anonymous traffic.
- Scope: mounted **outside** the auth middleware (the inner layer never sees credential-less requests — the outer 401 has already retired them), covering only the programmatic prefixes `/api` / `/mcp` / `/oauth` / `/.well-known`; the static UI face passes through untouched (a browser fetching css/js sends no credentials).
- Response shape and headers identical to the per-user limiter; every 429 increments the stats `auth.anon_throttled` counter.
- **0 = off** (default) — the anon limiter is not even constructed, zero drift. With auth off (`server.auth_token` absent) it is not mounted either, whatever the value — the layer wraps the auth middleware.

Auth-failure observability rides the same stack (no config key): with auth on, a 401 answer to a request that **did** carry a token lands a throttled `user.login_failed` audit event — at most one per token fingerprint per 5-min window (payload `{reason:"invalid_token", count, token_fingerprint}`, repeats counted in `count`, never the token itself); the live window total surfaces in stats `auth.invalid_token_5m`. Wrong-password logins are counted and audited separately — see §2.1 (`auth.ldap.login_*` keys); a 401 answered by `POST /api/auth/login` itself is a wrong password, never recorded as an invalid token and never fed to this counter.

## 2. Authentication ([auth] / [auth.ldap] / [auth.oauth])

Five auth forms are supported: **no auth / bootstrap token / multi-user (users table) / LDAP login / MCP OAuth**. On the config plane:

- No auth — omit `server.auth_token` and both `[auth.*]` sub-sections.
- Bootstrap token — set `server.auth_token`.
- Multi-user — bootstrap token plus accounts created over `POST /api/users`; there are no config keys for accounts (they live in the users table).
- LDAP — `[auth.ldap]` (§2.1). OAuth — `[auth.oauth]` (§2.2).

Removed legacy surface:

| Form | Behavior |
|---|---|
| `[auth]` legacy keys (tokens/admins etc.) | Rejected at the TOML **parse layer** with the offending key named; accounts live in the users table |
| `[auth]` empty section (neither `ldap` nor `oauth`) | The only form that still reaches startup checks — fails startup with migration guidance attached |

### 2.1 LDAP identity source ([auth.ldap])

The whole section is optional — absent = the LDAP login capability is off (`/api/auth/login` stays 404; `GET /login` 303s to the static notice page — POST gets 401 without credentials, 404 with valid credentials). The section presupposes `server.auth_token` being present: without it the seven rules below are still validated first, and startup then **fails** with a named error pointing at `[server] auth_token` — the same rule as `[auth.oauth]` (LDAP form login needs a login state, and the login state rests on the identity table the bootstrap token creates; a configuration error must not pass silently). The example file keeps this entire block commented (the capability-section form — uncomment to enable). Two binding forms, exactly one: **direct bind** (`dn_template` only) or **search** (`user_base` + `user_filter` mandatory, service account optional).

| Section.key | Default | Description |
|---|---|---|
| `auth.ldap.url` | `""` (empty) | LDAP server `ldap://host:389` or `ldaps://host:636` (TLS on connect); section present but url empty fails startup (rule 1) |
| `auth.ldap.starttls` | false | STARTTLS negotiation on the plaintext port; mutually exclusive with `ldaps://` (rule 4) |
| `auth.ldap.timeout_secs` | 5 | connect/bind/search timeout in seconds (clamped ≥1; a fresh connection per login, no pool) |
| `auth.ldap.dn_template` | none | Direct-bind form: user DN template with the `{login}` placeholder (e.g. `uid={login},ou=people,dc=example,dc=com`) — no service account needed |
| `auth.ldap.service_dn` | none | Search form: service account DN for the pre-bind; legal without `service_password` (anonymous service bind), pairs with it when set |
| `auth.ldap.service_password` | none | Service account password; present without `service_dn` fails startup (rule 6 — an orphan key is a config leftover) |
| `auth.ldap.user_base` | none | Search base DN (mandatory in the search form, rule 3) |
| `auth.ldap.user_filter` | none | Search filter with the `{login}` placeholder, e.g. `(&(objectClass=person)(uid={login}))` (mandatory in the search form, rule 3) |
| `auth.ldap.login_max_failures_per_account` | 10 | Failed-login throttle, account dimension: wrong passwords accepted for one account over `login_window_secs` (faces and addresses pooled); beyond it logins answer 429 without an LDAP call until the oldest failure leaves the window; `0` = dimension off |
| `auth.ldap.login_max_failures_per_ip` | 30 | Failed-login throttle, address dimension: wrong passwords accepted for one client address (an IPv6 /64 counts as one address — the devices behind one /64 share the quota) over `login_window_secs` (accounts pooled — the password-spraying face); `0` = dimension off; inert without a peer address |
| `auth.ldap.login_window_secs` | 900 | Sliding window of both dimensions in seconds; must be 1..86400 while any threshold is above 0 (rule 7) |

**Startup validation, seven rules (fail-fast — config errors must not be silent)**:

1. Section present but `url` empty → error (must not be silently treated as off);
2. `dn_template` together with any service-form key (`service_dn`/`service_password`/`user_base`/`user_filter`) → error (direct bind and search are mutually exclusive);
3. Service form missing `user_base` or `user_filter` → error (the two are mandatory for locating the user DN; `service_dn`/`service_password` are optional — anonymous bind/search is a deliberately allowed form);
4. `ldaps://` (case-insensitive) + `starttls = true` → error (double TLS wrapping; most servers reject it);
5. No binding form at all (only `url`) → error (every login would be Unreachable);
6. Orphan `service_password` without `service_dn` → error (the password only pairs with a service account DN).
7. A login-throttle threshold above 0 with `login_window_secs` outside 1..86400 → error (the window is the one knob that silently changes what every threshold means; 0 would let a blocked caller straight back in).

**Login failure throttling** — the three `auth.ldap.login_*` rows above, on by default once the section is configured:

- Wrong-password logins are counted over a sliding window in two independent dimensions: **per account** across addresses and **per client address** across accounts. Once either reaches its threshold, further logins answer 429 on `POST /api/auth/login` (`Retry-After` carries the wait) or the error banner on the `POST /login` form, and are **not checked against LDAP** until the oldest counted failure leaves the window. Judging and reserving the slot is a single step, so a concurrent burst never sends more LDAP checks than the threshold. Both faces share the counters; the CLI rides REST.
- Only the LDAP wrong-credential answer counts (an empty password included). An unreachable upstream, a username failing the whitelist and a disabled account do not — an LDAP outage must not lock everybody out at recovery. A verified credential clears that account's failures — including when the answer is then 403 for a disabled account or 503 for a storage failure — not the address's.
- Every checked failure lands a `user.login_failed` audit event — payload `{reason:"invalid_credentials", username, ip, face, blocked_by}` — `ip` is `null` when the peer address is unknown and otherwise the exact address (the /64 grouping applies to the counter's key only), `face` is `rest` or `form`, `blocked_by` names the dimensions this very failure pushed to their threshold (`account` / `ip`; usually empty) — actor `anonymous`, never the password. Refused attempts are neither counted nor audited; they leave a log trace only — WARN on the 1st refusal of a block and then on each order of magnitude (10, 100, 1000 …), DEBUG otherwise. The events land even with both thresholds at 0; the per-user purge deletes the `ip` key of the rows whose `username` is the purged user (it is personal data; the `username` is rewritten as described in [docs/architecture.md](architecture.md) §8.3, the other keys stay).
- The client address follows the anonymous limiter's rule: the TCP peer, or, when `[server] trusted_proxies` (§1 table) lists the proxy, the first non-trusted `X-Forwarded-For` entry scanning from the right (every header line read as one; an IPv6 /64 counts as one address). Without a peer address only the account dimension runs.
- The counters live in process memory — a restart clears them and each api replica keeps its own window. The account dimension can be provoked by anyone who knows a username; where availability outweighs that, set `login_max_failures_per_account = 0` and keep the address dimension. Keep the account threshold below the directory's own lockout threshold when it has one (ask the directory admins — the common products' defaults were not verified here): at or above it the 429 arrives later than the directory's lock, and the throttle no longer keeps the account from being locked there.

LDAP login behavior (pipeline, JIT provisioning, multi-token) is in [docs/architecture.md](architecture.md) §4.1 / §4.2; the login surfaces are in [docs/api.md](api.md).

**Token TTL — optional per login, no global default key (deliberate)**:

- `POST /api/auth/login` takes an additive body key `expires_in_secs` (u64; 0/absent = permanent); the CLI passes it through as `lingtai login --ttl-secs <N>`. Values are clamped server-side to 60..31_536_000 (1 minute..365 days) without a 400.
- The issued token's expiry lands in `user_tokens.expires_at` and is enforced at authentication — an expired token answers 401 the same as an unknown one. JIT account creation honors the TTL too (the first token carries the requested expiry).
- The `reset-token` management action always issues a permanent token (reset = fresh start).

### 2.2 OAuth authorization layer ([auth.oauth])

The whole section is optional — absent = every OAuth endpoint unmounted (404), the JWT credential channel inert (the five routes and channel semantics are in [docs/api.md](api.md) §1).

**Prerequisite**: `[server] auth_token` must be present — the authorize flow presupposes a login state, so auth off + this section present **fails startup** with guidance in the error. The example file keeps this entire block commented (the capability-section form — uncomment to enable).

| Section.key | Default | Description |
|---|---|---|
| `auth.oauth.signing_key` | `""` (empty) | JWT HS256 signing secret — **effectively required**: a shorter-than-32-bytes value fails startup (RFC 7518 strength floor for HS256); generate with `openssl rand -base64 48` |
| `auth.oauth.token_ttl_secs` | 3600 | Access-token TTL in seconds (60 min); values below 60 fail startup (a too-short TTL means the token expires as the client receives it) |

Minimal enabling configuration (the remote-hosted-MCP recipe — see [docs/deployment.md](deployment.md) §7; LDAP form login is additionally recommended so normal users can complete the browser flow; a bootstrap single-admin deployment can skip the form — append `&token=<bootstrap>` to the authorization URL for the exchange path, see the live-check note in Topology D):

```toml
[server]
auth_token = "<openssl rand -hex 32>"   # prerequisite: auth must be on

[auth.oauth]
signing_key = "<openssl rand -base64 48>" # >=32 bytes enforced
token_ttl_secs = 3600                   # optional (this is the default)
```

### 2.3 Secrets master key ([security])

| Section.key | Default | Description |
|---|---|---|
| `security.secrets_key` | unset = `<data_dir>/secrets.key` | Master key that encrypts secrets stored **in the database** — today the model access settings saved from the Web UI (`/app/settings`, see [docs/api.md](api.md) §1.8). Value: 64 hex chars, or base64 of exactly 32 bytes. Unset = a key file is auto-created under the data directory (0600) at startup. **Back the key file up together with the database** — without the same key the stored settings cannot be decrypted (the service falls back to the config file and flags the document unreadable until it is re-saved). On multi-node deployments set the same explicit key on every node: the key file is per host, the database is shared. An invalid value (not 64 hex chars / 32-byte base64) does not block startup: it logs one error, the stored settings stay unreadable (the file's `[llm.*]` stays in effect) and the settings face turns read-only (saves answer 503) until the key is fixed and the service restarted — the same when the key file cannot be created or read |

## 3. Storage ([storage] / [storage.postgres])

| Section.key | Default | Description |
|---|---|---|
| `storage.data_dir` | `./data` | SQLite directory / index / snapshots |
| `storage.backend` | `sqlite` | `sqlite` (single machine, zero config) / `postgres` (team deployment); unknown values fail startup, no silent fallback |
| `storage.postgres.dsn` | none | PG connection DSN — **required** when `backend = "postgres"`; missing or unreachable fails startup, **no fallback** to sqlite |
| `storage.postgres.max_pool` | 8 | Connection pool cap (clamped ≥2; the single-writer guard connection permanently occupies one slot — business availability = max_pool − 1) |
| `storage.postgres.bm25_backend` | `pg_search` | BM25 channel: `pg_search` (built into PG, requires ≥ 0.25 + `shared_preload_libraries` preload) / `tantivy` (escape hatch for environments that cannot install pg_search — local tantivy index, no extension probing); unknown values fail startup |
| `storage.postgres.guard_probe_secs` | 30 | Guard-connection split-brain probe interval in seconds; lost connection / lost lock / timeout → fail-closed exit (better to stop than double-write); **0 = off** (the split-brain risk is then the deployment's to manage). The `api` role holds no guard connection, so this key has no effect there. See [docs/deployment.md](deployment.md) |

## 4. Backup ([backup])

| Section.key | Default | Description |
|---|---|---|
| `backup.strategy` | `snapshot` | Only `snapshot` is implemented: any other value draws one startup warn and snapshots still run |
| `backup.interval_secs` | 300 | Rolling-snapshot interval (seconds; clamped ≥1 — 0 is not an off switch but a 1-second loop) |
| `backup.keep` | 24 | Retention count (clamped ≥1 — at least the newest snapshot is kept) |

There is no off switch: on scheduler-holding roles (`all` / `worker`) the loop writes the first snapshot right at startup and then one per interval; the `api` role runs no backups. On PG the snapshot is a `pg_dump -Fc` dump — the binary is looked up on `PATH` (both shipped Docker images carry pg_dump 17), override with the `PG_DUMP_BIN` env var; missing → one startup warn and every round is skipped (reads/writes unaffected).

## 5. LLM capabilities ([llm.chat] / [llm.chat_small] / [llm.embedding] / [llm.reranker] / [llm.vision])

Every `[llm.*]` section is optional — unconfigured = that capability off, never an error (see §16). All endpoints are OpenAI-compatible (`base_url` is the compatible root including the `/v1` prefix).

| Section.key | Default | Description |
|---|---|---|
| `llm.chat.base_url/model/api_key` | none = capability off | Main chat model; also consumed from the same source by eval `--qa-judge`. `api_key` may be omitted (unauthenticated service) |
| `llm.chat.enable_thinking` | not sent | Thinking-mode switch passed through as `chat_template_kwargs.enable_thinking`; disabling thinking is measurably much faster (Qwen3-family thinking models need `false` — otherwise the reply text stays in `reasoning_content` and the call counts as failed). Whether the endpoint honours the switch is endpoint-specific — the local omlx endpoint ignored all six spellings tried on 2026-12-15 (the batch-F behavior gates in [docs/testing.md](testing.md) §2). Absent key = the request body is byte-identical (zero drift) |
| `llm.chat_small.*` (`base_url/model/api_key/enable_thinking`) | none = discriminative calls ride the main model (zero drift) | Discriminative/extraction **small model** (main/auxiliary tiering) — a full independent ChatCfg shape. The write-time check and the cross_check hook ride this slot: a weaker judge fails more of the write-time check's calls and makes the encode round slower (readings: the batch-F behavior gates, 2026-12-15, in [docs/testing.md](testing.md) §2; the cross_check hook was not measured on its own). Unconfigured, or configured but invalid (unparseable base_url etc.), degrades with a single startup warn to the main `[llm.chat]` client (the same Arc instance — byte-identical behavior). Routing detail below |
| `llm.embedding.base_url/model/api_key/dims` | none = pure BM25 retrieval | `dims` defaults to 1024 and must match the model's actual output — otherwise embedding writes are rejected by the dimension guard. On an existing store the stored vector dimension is the source of truth: a `dims` that differs from it only draws one startup warn (new writes then miss their vectors and retrieval reports a dimension error — align `dims` or rebuild the store). Switching to a different embedding model (a different base URL or model name — the fingerprint is the base URL without a trailing slash + `|` + model name and changes with either) makes every fingerprinted memory vector stale, and the scheduler recomputes all of them with the new model in its next round (one round; other backfills answer `busy` meanwhile). Changing only `dims` (unset ↔ the same explicit value) or re-saving the same model on the settings page triggers no recompute — `dims` is not part of the fingerprint. When the new model's dimension does not match the store, or auth / the path is wrong, each round tries one row, logs one `warn` and stops (`aborted: true`); any other failure that repeats five rows in a row stops the round the same way. Vectors hashed before 2026-12-29 (content-only hash) are not recomputed on a model change and segment vectors carry no hash: run `lingtai embed --force` once after upgrading, and after every model change for the segments (resumable: an interrupted run reports the cursor to pass back as `--cursor`) |
| `llm.embedding.query_prefix` | none = both faces bare text (zero drift) | Query-side instruction prefix for instruction-aware embedders (e.g. Qwen3-Embedding `"Instruct: …\nQuery: "`) — applied only to retrieval/query embeddings (`embed_queries`); the document face (ingest/backfill) stays bare per the vendors' passage-side convention |
| `llm.reranker.base_url/api_key/format/model` | none = no re-ranking stage | Dual forms: `format` defaults `"tei"` / `"cohere"`; `model` is passed through only in the cohere form (omitted from the request when unset — TEI has no model concept); an unknown format fails startup with an explicit error; the settings page has a matching request-shape dropdown |
| `llm.vision.*` (`base_url/model/api_key/enable_thinking`) | none = image references kept verbatim (zero drift) | VLM image description for docs ingestion + session image backfill — detail below |
| `llm.<slot>.timeout_secs` — one per slot: `llm.chat.timeout_secs`, `llm.chat_small.timeout_secs`, `llm.embedding.timeout_secs`, `llm.reranker.timeout_secs`, `llm.vision.timeout_secs` | 60 | Total timeout in seconds for one HTTP request of that slot's client (connect + waiting for the response + reading the body). Must be ≥ 1 — `0` fails startup with `[llm.<slot>] timeout_secs must be >= 1` (a request must always terminate; there is no "never time out"). It is the default for the requests that client sends; call sites with a budget of their own are not affected by it (settings probe 15s, write-path confidence judge 15s, atomic extraction 30s, query rewrite 10s, eval 300s) |

**Runtime override from the Web UI** — the five slots can also be filled in on the `/app/settings` page instead of the config file: the values are stored in the database (encrypted with the `[security] secrets_key` master key, §2.3) and **override the file section per slot as a whole**; the file stays the baseline, and clearing a slot's override returns to it. Saves **take effect immediately** on the serving process and reach every other process (the other api replicas, the worker) within about 30 seconds — each process re-reads the stored document on a 30 s tick and rebuilds its clients only when it changed; no restart; the embedding `dims` is locked to the store's vector dimension. Saves are validated before anything is written: every slot needs an http(s) `base_url`, the chat-shaped slots and embedding need a non-empty `model`, and a supplied embedding `dims` must equal the store's dimension — one failing slot rejects the whole save (400 naming the field). Each slot has a "test connection" probe that sends one minimal real request without saving. The page is one tab per slot (the active tab lives in the URL as `#<slot>`, so links go straight to it); the reranker slot picks its request shape (TEI / Cohere) on the page and asks for no model in the TEI shape. A key left blank on save is inherited — from the previous stored override, else the config file — so editing only the endpoint of a slot that already has a key in the config file never drops the key.

**`timeout_secs` under the runtime override** — inside a `PUT /api/system/settings/llm` slot object the key is tri-state: absent = inherit (the stored override of that slot, else the config-file baseline), `null` = clear (back to the default of 60), a number = override; `0` → 400 with `field` = `<slot>.timeout_secs`. The settings page has no field for it and never sends the key, so saving the form keeps whatever timeout is in effect (the file's value or one saved earlier through the API). The connectivity probe always runs on its own 15s budget, whatever the key says.

**chat_small routing** (see [docs/architecture.md](architecture.md) §7): the **small** model serves the write-time check (each candidate memory against its source transcript, inside encode) / cross_check (the on-write hook inside encode) / entity / merge / promote; the **main** model serves encode summarization / upgrade / profile. A weak small model makes the write-time check fail more calls and run slower (cross_check shares the slot and the mechanism, unmeasured) — see the note on the table row above. The `dream scheduler started` log line carries an additive `chat_small` field showing which form is active.

**vision detail**:

- Endpoint shape: an OpenAI-compatible **multimodal** endpoint (the image rides the `image_url` data-URL part of the user message). Two faces share the same describer and cache: the `docs` agent's placeholder-line description on the incremental-ingest scheduler, and **session image backfill** — claude-code JSONL inline base64 images are re-attached to their `[图片 sha256=…]` placeholder lines and described (raw bytes land under `<data_dir>/imgraw/` keyed by the original sha256 — only while `[llm.vision]` is configured; with no describer the backfill is not invoked and nothing is written); invalid config degrades with a single warn (images stay verbatim, the scheduler is not blocked).
- Scope: markdown **inline relative-path** references only — `http(s)://` and absolute paths are skipped as-is; PDF files land as extracted text only (embedded images are not extracted).
- Preprocessing (constants, not configurable): proportional downscale when the long edge >1568 + JPEG q85 re-encode; small images pass through byte-identical; GIF takes the first frame.
- Thinking models need `enable_thinking = false` — otherwise the reply text stays in `reasoning_content` and the call counts as failed (fail-open keeps the original line).
- Cache: keyed by the **original** image's sha256 under `<data_dir>/imgcache/` — the client-side face is in §15.

## 6. dream offline consolidation ([dream] / [dream.entity_graph])

| Section.key | Default | Description |
|---|---|---|
| `dream.schedule_secs` | 3600 | Scheduling interval (clamped ≥1); **0 = dream scheduler off** (compaction wake is off with it — the marker stays until the first timer round after the scheduler is turned back on); while the scheduler is on, a compaction-boundary capture wakes an extra round — with an interval of 60 seconds or less the marker is always taken by a timer round instead (architecture §7.1) |
| `dream.default_user` | `default` | The user that dream rows with owner=="default" map to (one same-source mapping, read wherever an owner becomes a scope or a scope becomes an owner: dream's encode landing and profile aggregation; the server's default scope for writes that carry none — direct-form `memory_add` and proposals, REST `POST /api/memories` and upsert-by-source — and the fallback owner of the direct-form face when a request carries no session identity; and which active references can exempt a transcript from retention — the exemption only counts references in the transcript owner's own `personal:` scope family; named owners always land on `personal:<owner>` and are unaffected). **Upgrade note (2026-12-20, the retention exemption bound to the owner)**: a deployment that renamed `default_user`, or that carries stock cross-owner `lt:t:` reference rows, purges on the first retention round after upgrading the expired transcripts the exemption used to keep — irreversible. Export first: `lingtai memory export --with-transcripts` (the default export covers the memory layer only; on PG use `GET /api/export?with_transcripts=1` or the per-user export); the first round's `pending = n` warning does not separate the newly purgeable share, and the purge starts in the same round, right after the warning |
| `dream.upgrade_scan` | 2000 | Recent-active episodic window scanned per round; 0 = upgrade pass off (includes approval reconciliation) |
| `dream.merge_scan` | 1000 | Recent-active memory window scanned per round; 0 = merge pass off |
| `dream.redact` | true | LLM-pipeline double filtering (input side: transcript text is redacted before it is sent; output side: produced memory title/body are redacted before they are stored); false = pass-through — what is sent to the LLM and what lands in the store is then the unredacted full text |
| `dream.audit_on_write` | true | Both write-time checks inside encode: the write-time check (each candidate memory is judged against its source transcript before it is stored) and the on-write cross-check (same-scope adjudication per new memory); false = both fully short-circuited |
| `dream.profile` | true | Profile-tier switch (per-owner user/feedback aggregation) |
| `dream.invalidate_on_rewrite` | true | Session-rollback soft-invalidation linkage — when Rewrite re-captures, old source memories are batch-set to conflict (soft invalidation never deletes; manual rollback possible); false = the three-state verdict is still returned but no linkage |
| `dream.encode_prompt` | — | encode-tier system prompt override. **Absent/blank = the production prompt constant verbatim (zero drift)**; a configured value is trimmed and takes effect at the encode_pass selection point (the output JSON-array contract and parse layer stay unchanged). Motivation is the ablation D/H arms' domain-adapted prompt (the production prompt is coding-agent-session scoped and structurally yields `[]` on daily-life corpora) — a methodological comparison piece, not a production recommendation: the domain value lives only in the ablation runs' `LINGTAI_EVAL_EXTRA_TOML` and the report; config.example.toml carries it as a comment-only sample |
| `dream.promote` | **false** | Promotion-tier master switch — **off by default since 2026-12-16** (Occam batch H): the tier's payoff assumes project/team mapping + ACL + a chat model in place, which default deployments lack; `true` re-enables it explicitly (false = the whole tier short-circuits while the loop keeps running) |
| `dream.promote_scan` | 500 | Per-round candidate cap (recent-active window, no watermark); 0 = tier off |
| `dream.promote_confidence_floor` | 0.7 | L1 promotion low-confidence human-review threshold (out-of-range values clamp to [0,1]; NaN fails startup) |
| `dream.generalize_confidence_floor` | 0.8 | L2 generalization human-review threshold (stricter than L1 — team broadcast surface is wider, mis-generalization costs more). It decides the L2 landing only while `generalize_require_approval = false`: confidence ≥ floor → active, below → pending |
| `dream.generalize_require_approval` | true | L2 generalization always needs human approval: every L2 product lands in the team store as pending, whatever its confidence (pending rows stay out of retrieval until approved). `false` restores the confidence path governed by `generalize_confidence_floor` |
| `dream.promote_dedup_sim` | 0.6 | Pre-write dedup similarity floor against the target store (shared by L1/L2 — top-1 similarity ≥ this skips the write) |
| `dream.entity_graph.enabled` | **false** | Entity-graph master switch (cost gate — extraction is one LLM call per memory and there is no ACL-style eligibility gate to lean on). false = skip entirely without consuming the watermark (re-enabling resumes scanning from the watermark); enabled but no `[llm.chat]` = the pass self-skips with a single warn. The switch also gates the search-side `graph_hits` context block (§13): while off the key never appears; when on, it still anchors on an exact `personal:` scope only (prefix-star or no scope → empty) |
| `dream.entity_graph.hops` | 1 | Entity adjacency traversal hop cap (query-surface parameter; clamped to 1..=2 to prevent deep-chain explosion) |

## 7. Write gate ([governance])

| Section.key | Default | Description |
|---|---|---|
| `governance.require_approval` | `[]` = pass-through | Scope gate list — writes landing on a matching scope require approval. Matching is prefix-style: a trailing-star entry (`team:*`) matches all its children (`team:eng`); an entry without a star matches exactly. Consumed at one point only: the **new-source branch** of `POST /api/memories/upsert-by-source` (the server-side landing of `lingtai memory import`) — a hit lands pending, a miss lands active; that route's update branch, REST save and MCP `memory_add` are unaffected by this list |
| `governance.judge_confidence` | `true` = on | Write-face confidence judging. REST save / MCP memory_add **never trust a client-supplied `confidence`**: with this on and `[llm.chat]` configured, one LLM call scores the memory on write and that score is stored (it then feeds `auto_approve_min_confidence`); with the switch off, or no chat model, the default 0.5 applies. A failed judge call keeps the default score **and** withholds auto-approval for that row (fail-closed — it stays pending). The same judge also reviews edit proposals on personal libraries (the judged object is the edited content). The Web UI offers no confidence input. One judge call allows 4096 output tokens: the answer is a single small JSON object and the rest is headroom for a thinking model's reasoning tokens, which count toward the output limit. A thinking model adds seconds and a few hundred output tokens to every write; for speed use a non-thinking model, or set llm.chat.enable_thinking = false where the endpoint honors that switch. If judge calls keep failing with a 400 from an OpenAI-compatible endpoint that validates max_tokens + prompt against its context window, switch the judge model or turn judge_confidence off — every judged write stays pending. **Auto-approval is best-effort by design** (the 2026-12-31 ruling keeps the auth-off default `auto_approve_min_confidence = 0.5` — tightening it would hold every write of a personal deployment for human review, a form no mainstream product ships). The readings behind that framing ([docs/testing.md](testing.md) §2.17, verdict: not passed): a 4-bit quantized judge cannot separate adjacent scale tiers (tier 2 vs tier 3 both read 0.55–0.6), and a non-thinking control judge inverts the ordering across the board — so treat the score as a coarse filter, not a grade; switching to a larger / non-quantized judge model is the known improvement path |
| `governance.auto_approve_min_confidence` | unset = off | Confidence threshold for user-face auto-review. When set, REST save / MCP memory_add rows that land pending are auto-approved to active if the **system-judged** confidence `>= x` (actor `auto`, audit event `memories.approved` with reason `auto:confidence>=x`, version-chain snapshot for rollback). Procedural memories are always exempt (they reach agent execution — through the session-start skill catalog and the rule files' procedure sections; the SKILL.md projection is the opt-in native skills channel, §14). A write whose `sources` carries an entry starting with the `lt:` pointer namespace never reaches this policy: the write faces reject it before the row exists (`400` / `invalid_params`; the only automatic apply of a proposal is the proposal auto-review, which carries the pin precondition). Unset = off when auth is on (`server.auth_token` present): rows stay pending. Unset with auth off: a default policy of `min = 0.5` is injected instead — non-procedural rows whose system-judged confidence is ≥ 0.5 land active (no judge configured → the default 0.5 qualifies; a failed judge call keeps the row pending; no conflict floor is injected); an explicit value always wins. The same policy reviews edit/deprecate proposals on personal libraries: an edit whose judged confidence reaches the threshold is applied in the same call, a deprecate proposal is applied without a threshold, and both return the target row; team/project libraries, procedural memories, and pinned targets always stay pending for a human reviewer (the conflict floor does not apply to proposals). Two boundaries to know: the REST proposal routes are Writer-gated, so a user granted Writer on someone else's personal library through an explicit ACL row gets the same auto-apply there (the direct `/mcp` face checks the owner first); and an edit proposal that changes `confidence` writes that value through — the judge scores the edited content, not the number |
| `governance.auto_approve_conflict_floor` | unset = off | Conflict pre-check floor (takes effect only together with `auto_approve_min_confidence`): before auto-approval, any of the top 5 BM25 hits within the same scope (self-hit excluded, active rows only) with score `>= x` keeps the row pending for human review. BM25 scores are not normalized — calibrate `x` via the two `/api/stats` `auto_review` quality counters (`auto_approved` / `conflict_opened_after`; the feedback counter retired with the feedback line, batch B). The score distribution is not fixed either: it moves with the corpus and with tokenizer changes (since 2026-12-14 case variants fold into one term; the measured shift on a public corpus is in testing.md §2.7) — re-check `x` after an upgrade that touches tokenization. |
| `governance.extract_on_add` | `false` = off | Write-face atomic extraction. When true, REST save / MCP `memory_add` bodies ≥ `extract_min_chars` chars are split by one LLM chat call into N self-contained atomic facts, each landing pending through the same gates (the raw body is **not** stored); the response returns the first split row plus additive `extracted_ids` (all N ids, batch anchor `extract-on-add:<8hex>` in every row's `sources`). LLM failure or <2 facts falls back to the raw single entry (fail-open, `trigger_dropped` precedent). When extraction does trigger, the request's `trigger_at` / `expires_at` are not inherited by the split rows — the trigger time of a long-body reminder is dropped. Requires `[llm.chat]` — absent chat = capability off with a single startup warn |
| `governance.extract_min_chars` | `200` | Minimum body length (chars) for extraction to trigger (clamped ≥1); shorter bodies pass through untouched without an LLM call |
| `governance.extract_max_items` | `8` | Cap on facts per extraction; LLM output beyond the cap is truncated to the first N (clamped to [1,32], chatter defense — never an error) |

## 8. Generated artifacts ([gen]) — removed

The `[gen]` section (`gen.l0` / `gen.l0_sessions` / `gen.l0_lines` — the L0 session-summary endpoint's switches) was removed on 2026-12-16 (Occam batch H) together with `GET /api/l0`. A config that still carries the section fails at startup: the TOML parse is rejected with the section name (`unknown field `gen``). Upgrade notes in [docs/deployment.md](deployment.md) §4.3.

## 9. Incremental ingestion ([ingest] / [ingest.roots])

| Section.key | Default | Description |
|---|---|---|
| `ingest.agents` | `[]` | Enabled adapter names (agent wire names; the registry resolves by name — an unknown name warns and is skipped). Empty = no ingestion scheduler spawned. The `docs` shape is local-directory document ingestion (recursive `.md` + `.pdf`, extension case-insensitive); on the CLI `--path` is mandatory (no default roots), on serve the roots come from `[ingest.roots]` |
| `ingest.roots.<agent>` | _(absent)_ | Per-agent scan-root override (`[ingest.roots]` table: key = agent wire name, value = path array). Three states — a **present key (even an empty array) fully replaces** that agent's default roots (empty = deliberately scan nothing); an **absent key keeps** the default-roots behavior; a configured directory that does not exist warns once at startup and scans as empty (the tick face is tolerant — the directory appearing takes effect on a later round). Paths are used literally — `~` is not expanded, so write absolute paths |
| `ingest.interval_secs` | 300 | Scan interval (clamped ≥1) |
| `ingest.quiet_secs` | 120 | Session quiet-period determination (mtime must be this far in the past before a session counts as finished writing — in-progress sessions are not captured) |

Two behaviors worth knowing:

- **docs source-file removal**: when a scanned docs file disappears (its root still present and scannable this round), the transcripts rows of its session list are tombstoned (content blanked + `purged_at`, row and metadata kept — `lt:t:` pointers resolve to the purged placeholder) and its watermark is erased; derived memories are untouched, and putting the file back re-ingests. Not cleaned: roots dropped from the config or unreachable this round, and files ingested under the old v1 watermark (no session list).
- **CLI path alongside the scheduler**: `lingtai session ingest` pushes over `POST /api/capture` independently of the serve scheduler above — one-shot by default; `--follow` keeps polling (`--follow-interval`, default 30 seconds) and imports the files whose mtime is later than the previous round's start; Ctrl-C stops.

## 10. Webhook delivery ([webhook])

This section carries **scheduling parameters only** — the subscription list itself lives in the `webhooks` table and is managed dynamically over REST (`/api/webhooks`, users-family admin gate); subscriptions created there take effect immediately, no restart.

Delivery model:

- A pull-cursor scheduler (at-least-once) POSTs the full event envelope with an HMAC-SHA256 signature header (`X-Lingtai-Signature`; the secret is server-generated at subscription creation and visible exactly once). Per-subscription head-of-line blocking preserves order.
- Unlike `[ingest]` (empty `agents` = no scheduler), the webhook scheduler is **always spawned** on scheduler-holding roles — subscriptions are dynamic, so an absent `[webhook]` section means defaults, not off; with zero subscriptions each tick short-circuits on the first lookup and writes nothing.
- The subscription `url` is admin-gated (users family) — the SSRF surface (localhost/intranet/metadata endpoints) sits inside that trust boundary.

| Section.key | Default | Description |
|---|---|---|
| `webhook.interval_secs` | 10 | Delivery polling interval (clamped ≥1) |
| `webhook.batch` | 100 | Per-subscription per-tick fetch cap (clamped ≥1) |
| `webhook.max_attempts` | 5 | Retry rounds per event before it is skipped (clamped ≥1) |
| `webhook.backoff_base_secs` | 10 | Exponential-backoff base (clamped ≥1) |
| `webhook.backoff_cap_secs` | 3600 | Exponential-backoff cap |
| `webhook.disable_after_skips` | 3 | Consecutive-skip dead-letter threshold; **0 = auto-disable off** |

**Retry, backoff, and dead-letter**:

- A failed event retries with exponential backoff — next eligible time = now + min(base×2^(attempts-1), cap), persisted per event in kv so it survives restarts. After `max_attempts` rounds the event is skipped with an observable `webhook.skipped` event.
- Each skip increments a per-subscription consecutive-skip counter (reset by any successful delivery); reaching `disable_after_skips` sets the subscription `enabled=false` and appends a `webhook.disabled` audit event (payload: webhook_id/url/consecutive_skips/threshold). Re-enabling via `PATCH enabled=true` restarts the count from zero.
- Backoff and dead-letter disable are on by default (safe defaults, Stripe/GitHub convention); configs that do not set these keys keep working via serde defaults.

## 11. Transcripts retention ([transcripts])

Raw-session retention policy — **on by default** (30 days; industry anchor: Claude Code local transcripts `cleanupPeriodDays` 30-day default, Anthropic cloud 30 days).

- Expiry is a **tombstone, not a delete**: `content` is blanked and `purged_at` stamped, while the row and its metadata stay (id/machine/project/session_id/agent/at/owner) — `lt:t:` row-id pointers resolve to a `purged` placeholder (200), never a broken 404.
- Two exemptions keep rows alive: **referenced** (an active memory's `sources` carries an `lt:t:` pointer naming the row id — content-addressed second-generation pointers degrade to the changed→purged path instead, equally unbroken) and **not-yet-encoded** (row id beyond the owner's dream watermark `enc:o:<owner>`, or no watermark at all). Since 2026-12-20 the referenced exemption is bound to the transcript's owner — the referencing row must sit in the owner's own `personal:` scope family (`personal:<owner>`, or `personal:<default_user>` for the trust-mode owner `default`, each optionally with a third segment); other ledgers and `project:` / `team:` scopes exempt nothing. The retention scheduler reads `default_user` from `[dream]`.
- The scheduler runs only on scheduler-holding roles, batches ≤500 rows per tick (oldest first), and appends one `transcripts.purged` event per productive round.
- Before the first cleanup it warns with the pending count (legacy-library visibility; `lingtai memory export` / per-user export is the escape hatch for content you need to keep).

| Section.key | Default | Description |
|---|---|---|
| `transcripts.retention_days` | 30 | Days of `at` age past which a row is purged (both exemptions applied); **0 = off** (keep-forever behavior) |
| `transcripts.interval_secs` | 3600 | Cleanup loop interval (clamped ≥60) |

## 12. Prospective due-trigger scan ([prospective])

Prospective memory — memories carrying a `trigger_at` surface when due: an independent scan loop fires a `memory.due` event per due row (consumed by webhooks / the events route / the hooks session-start due injection; the full write/consume/ack semantics are in [architecture.md](architecture.md) §7.8 and [api.md](api.md) §1.1). **On by default** — the section absent means `scan_secs = 60` takes effect (the write-takes-effect product intuition, the dream-scheduler default-on precedent: storing a trigger needs no extra config); with zero due rows the loop writes no events and logs nothing (factual zero drift).

| Section.key | Default | Description |
|---|---|---|
| `prospective.scan_secs` | 60 | due-trigger scan interval (clamped ≥30 — minute-level reminder granularity; the fire itself is idempotent-deduped, but an empty scan is still store load); **0 = off** (the loop is not spawned, one startup info line) |

Posture notes:

- The scan candidate predicate is single-sourced in core: **active rows only** (pending rows do not fire — approval enters the scan surface), `trigger_at <= now AND fired_at IS NULL`, batched ≤200 per tick oldest-first; fire is one transaction (`fired_at` + the event).
- `config.example.toml` carries this key with its default value (`scan_secs = 60`).

## 13. Retrieval parameters ([search] / [search.type_weights])

These shape hybrid ranking (and the transcript retrieval channel's own mechanics) — retrieval works fully without any LLM (pure BM25 when `[llm.embedding]` is absent).

| Section.key | Default | Description |
|---|---|---|
| ~~`search.exposure_log`~~ | — | **Removed** (2026-12-13, together with the retrieval feedback line): the per-search exposure event had no consumer — no aggregation, no debiasing, no learner; it was written only to be pruned 30 days later. A deployment that still sets the key **fails at startup**: `[search]` rejects unknown keys and the error names the key — delete the leftover line as prompted. Stock `memory.exposed` events drain through `[events_retention]` (§18) |
| `search.confidence_hint` | true | low-confidence meta-signal master switch (spec 2026-12-08-confidence-hint): when `thin` (returned hits < 3, non-blank query) the response carries an additive `retrieval` key `{hint:"low", reasons, suggestion:"rephrase-or-graph"}`; **false = key always absent** |
| `search.rerank_score_min` | 0.0 | rerank score gate: when the reranker ran and its top score < this value, `rerank_score` joins the reasons. **0 = gate off** — tei/cohere score domains differ; calibrate to your configured reranker before enabling (an uncalibrated gate is worse than none) |
| `search.recency_weight` | 0.1 | w_r — recency boost in the fused score (`1 + w_r·exp(-days_ago/τ) + w_c·confidence`); recency signal = the recency anchor — `occurred_at` alone (the business event time; a row without one reads back as `created_at`, so a new row starts with the strongest term; since 2026-12-31, #59/#73 — access write-backs and edits no longer move the anchor, closing the hit write-back feedback loop of §2.15). **Measured (2026-12-20, LoCoMo memory arm — testing §2.15)**: on a same-age library the anchor change amounts to "recency off" plus tie-breaks; on a synthetically age-stratified library, recency on at the defaults (0.1 / 30) hits 17 fewer queries at k = 5 (outside the random band) and 9 fewer at k = 20 than recency off — the default has not been measured on real time structures yet; change it with a paired A/B (per-query dump: `LINGTAI_EVAL_RETRIEVAL_DUMP`). 0/absent effect = factor off; negatives clamp to 0. **Measured (2026-12-30 corpus-native time structure, testing §2.18; re-measured 2026-12-31 on the occurred_at anchor with four arms, testing §2.19)**: at τ = 30 recency on reads a paired net negative vs recency off (−22 / −13 in §2.18; −23 / −7 in §2.19, k = 5 outside the random band) — the harm is the half-life shape, not the anchor; at τ = 365 the term reads neutral (+1 / +2, byte-identical across the two runs) — the default τ moved to 365 on those readings. |
| `search.confidence_weight` | 0.0 | w_c — measured to be a harmful factor (left at 0; nonzero combinations depress lexical R@5/MRR) |
| `search.recency_tau_days` | 365 | τ — recency time constant in days (effective only when w_r>0 and τ>0; default moved 30 → 365 on 2026-12-31, testing §2.19) |
| `search.rrf_k` | 60 | RRF fusion constant (`1/(k+rank)` summation; larger k flattens rank differences); 0 clamps to 1; negative/non-integer values fail TOML parse |
| `search.bm25_road_weight` | 1.0 | RRF BM25-road weight (`w_bm25·1/(k+rank_bm25) + w_vec·1/(k+rank_vec)`); 0 = zero contribution from that road (entries still pool); negatives clamp to 0; NaN fails startup; inf is legal |
| `search.vec_road_weight` | 1.0 | RRF vector-road weight (same semantics) |
| `search.query_rewrite` | false | BM25-road query rewrite (double gate: requires `[llm.chat]` — unconfigured chat keeps it off with a single warn; on rewrite failure falls back to the original query) |
| `search.query_rewrite_roads` | `bm25` | Which roads the rewrite feeds: `bm25` (vector road eats the original query) / `both`; unknown values fail TOML parse |
| `search.hybrid_recall` | 30 | Recall count for the two roads; 0 clamps to 1; negative/non-integer values fail TOML parse; with filters present the over-fetch window is additionally capped at 200 |
| `search.rerank_top` | 20 | Re-ranking window (top N of the fused order sent to the reranker; widening raises accuracy ceiling at linear text cost); 0 clamps to 1 |
| `search.rerank_context` | `plain` | Re-ranking text context: `plain` (embedded text: title + body) / `meta` (appends `\n[YYYY-MM-DD] tags: …` — the date is the event time backtraced from the `lt:t:` pointer, not the row write time; no pointer → no date line, no fallback); unknown values fail TOML parse |
| `search.transcript_enabled` | true | transcript retrieval channel master switch (default on since 2026-12-31 round-3 G1 gate §2.19: pipeline verified, LoCoMo single-session segment-scoring recall@5 0.791 vs pointer-trace 0.348, latency within budget); false = the channel, the additive `transcript_hits` block on `/api/search` and `memory_search`, and the four mechanisms are all absent. Channel mechanics: architecture.md §6.6 |
| `search.transcript_top_k` | 20 | the transcript channel's own recall/return window — `transcript_hits` does not share the memory channel's `limit`; 0 clamps to 1; window still capped at 200 |
| `search.transcript_budget_tokens` | 16000 | `transcript_hits` token budget — snippet chars/4 accumulated per segment, tail-trimmed when exceeded (first segment guaranteed; adjacent segments trimmed first) |
| `search.adjacent_w` | 0 | adjacent-segment expansion window: each returned segment rides along its same-session ±w neighbors (the `adjacent` key — not occupying top_k slots); 0 = off (key always absent) |
| `search.transcript_render` | `full` | transcript snippet render mode: `full` (default) = the current three-piece render (`<past_conversation index>` frame + natural-date prefix + relative-time annotation — zero drift); `plain` = bare snippet with all three stripped (no frame, no date prefix, no ` [i.e. …]` annotation; the content-first-200-chars truncation upstream is unchanged) — ablation runs use it to isolate the rendering gain; unknown values fail TOML parse. **Ablation reading: full is −0.92pp on QA (negative) — `plain` is the QA-optimal shape (full's retention basis is render zero-drift, not retrieval gain)** |
| `search.backfill_secs` | 300 | Embedding backfill scheduler interval in seconds (clamped ≥60): periodically drives `Lingtai::backfill_embeddings` to converge missing-vector rows left behind by dims drift or embed-service downtime windows (before this scheduler the only trigger was manual, `lingtai embed`). Converges both memories and transcript segments (a segment captured while no embedder was configured gets its vector here). Fills missing rows and, since 2026-12-23, recomputes stale vectors — rows whose vector carries a content hash that no longer matches the row (an embed failure followed by a content change, or a re-embed skipped because the row changed while it was embedding); vectors written before that carry no hash and are left alone. After switching the embedding model the next round recomputes every fingerprinted memory vector (see `[llm.embedding]`); `lingtai embed --force` (resumable with `--cursor`) is for pre-2026-12-29 hashes and segment vectors. Only rows whose embedding the endpoint rejects on content grounds (exactly 400 / 413 / 422; other 4xx such as 401 / 404 / 405 / 429 do not) back off per round — 1, 3, 7, … rounds, capped at 63, since 2026-12-29; endpoint-side failures (downtime, timeouts, 5xx, rate limits, auth, the dims guard) never enter the backoff, so once the endpoint recovers the very next round retries every row; a round also ends early (`aborted: true`) on a systemic failure (dims mismatch, 401 / 403 / 404 / 429 — after one row) or on the fifth non-content failure in a row across the whole round (one `warn`; nothing booked), so a new endpoint that fails or hangs on every row costs at most five calls; a manual backfill (`lingtai embed` or the REST endpoint without `force`) and switching the embedding model both clear the account first. No-op while no embedder is configured; zero embed calls when no rows are missing or stale (one scan query each on PG; SQLite pages the stale scan by id cursor); 0 = off |
| `search.type_weights.<type>` | no sub-table = all 1 | Type routing weights: five explicit type keys (`episodic`/`semantic`/`procedural`/`feedback`/`user`; unknown type names fail TOML parse), the hybrid ranking segment multiplies each row by its w_type; unset slots = 1 (identity); values must be positive finite floats no greater than `f32::MAX` — ≤0/NaN/inf/above-`f32::MAX` fail TOML parse (0 is not a legal "off" here; the off state is simply not giving the key) |
| ~~`search.mmr_lambda`~~ / ~~`search.session_weight`~~ | — | **Removed**: the MMR selection stage and the transcript channel's session-level two-stage rerank were repealed after real-corpus ablations came back negative (C1: negative on every λ, monotonically worse on multi-hop; session rerank −0.38pp — zero adoption across 7 mature memory products). A deployment that still sets these keys **fails at startup**: `[search]` rejects unknown keys and the error names the key — delete the leftover lines as prompted. Readings archived: testing.md §2.1 (the M91 and C1 blocks) |
| ~~`search.graph_weight`~~ / ~~`search.edge_weight_floor`~~ | — | **Removed**: the retrieval graph road was repealed after the real-corpus A/B measured a uniform negative gain (MRR −19.4%, weight-independent). A deployment that still sets these keys **fails at startup**: `[search]` rejects unknown keys and the error names the key — delete the leftover lines as prompted. The memory-edge layer this row left untouched was itself retired on 2026-12-14 (§16); the `graph_hits` context block — the entity graph — still consumes graph context outside ranking — gated by `dream.entity_graph.enabled` (default off, §6) and anchored on an exact `personal:` scope only |

## 14. MCP face ([mcp])

One key. The whole section is optional — absent = the default posture (zero drift).

| Section.key | Default | Description |
|---|---|---|
| `mcp.skills_supply` | false | The native MCP skills channel (`io.modelcontextprotocol/skills`, SEP-2640) — **off by default**, opt in with `true` (the default flipped on 2026-12-14, Occam batch D): once on, every active procedural memory (TTL-expired excluded) is projected as an MCP skill served through `skills/list` / `skills/get` / `resources/list` / `resources/read` (face semantics in [api.md](api.md) §3.1); supply-face changes light the `notifications/resources/list_changed` / `notifications/resources/updated` subscription notifications. `false` = the capability advertisement drops skills / resources / list_changed / subscribe wholesale, and all four supply methods answer `method_not_found` (-32601) even when asked directly — clients see the tools-only posture (the enterprise self-review scenario: supply-side content governance). The tool wire is unchanged either way. Client coverage (the official lists, 2026-12-14): Claude Code (public beta) and OpenCode (experimental toggle); Codex, Cursor, and Gemini CLI do not support it — hence the default off. The `lingtai local` gateway does not read this key — both of its faces stay off |

Posture notes:

- The supply face is rendered by the `render_skill_md` single source (`skill_render.rs` — the same module renders the hook's skill and due catalogs); there is no second content path.
- Limits are fixed constants, not config keys: the supply caps at the **newest 100** skills (the client per-server limit; `modified_at` descending) and skips a rendered SKILL.md over **100KB** — both warn in the logs when they bite.
- Visibility: a non-super-admin session sees its own `personal:<sub>` skills plus the team/project skills it can read (the same row-level visible view as REST `/api/memories`); super admin / no-auth see the whole library.
- `config.example.toml` carries this key with its default value (`skills_supply = false`).

## 15. Client (~/.lingtai/config.toml, [client] + [llm.vision])

Client config precedence: `LINGTAI_URL` / `LINGTAI_TOKEN` environment variables > `~/.lingtai/config.toml` > built-in defaults (blank env values count as unset). `lingtai config init` creates the skeleton, `config set` rewrites key by key; the file is written with 0600 permissions. `lingtai login` reads the LDAP password from the `LINGTAI_PASSWORD` env for non-interactive use (blank = unset, then the hidden prompt; never argv) and writes the issued token to `[client] auth_token`.

| Section.key | Default | Description |
|---|---|---|
| `client.server_url` | `http://127.0.0.1:8420` | serve root address (REST `/api` and MCP `/mcp` same origin); `LINGTAI_URL` env overrides |
| `client.gateway_bind` | `127.0.0.1:8421` | Listen address of `lingtai local`'s locally mounted streamable-http MCP face (the stdio gateway's companion face) — exercised only in the optional `--gateway` wiring (install defaults to direct `/mcp` entries) |
| `client.auth_token` | empty = not sent | The serve auth token (effective precedence `LINGTAI_TOKEN` env > this key; blank/whitespace = unset) |
| `client.default_user` | `default` | The user segment of the MCP default landing: when the `lingtai local` gateway's memory_add carries no scope it lands on `personal:<default_user>` — keep aligned with the upstream serve `[dream] default_user` |
| `llm.vision.*` (`base_url/model/api_key/enable_thinking`) | section absent = no image recognition | The **client-side** `[llm.vision]` face — consumed by `lingtai session ingest` and by the session-end hook's drainer (`lingtai session flush --drain`; docs agents do local markdown image description before the push; non-docs agents and the drainer backfill inline session images onto their placeholder lines — same preprocessing as the serve face, see §5; in the drainer the step has a 120 s overall budget per record). Cache lands at `~/.lingtai/imgcache/`, raw bytes at `~/.lingtai/imgraw/`, keyed by the original image's sha256 (directories not configurable, owner-only permissions, no automatic pruning) |

Client-vision editing notes: **`lingtai config set` has no channel for this key — hand-edit the TOML** (set covers only the four `[client]` keys above; `config init`'s skeleton output stays byte-identical, the section serializes only when present). No env override for this section.

Client HTTP behaviour: requests to lingtai's own face (serve / `lingtai local` gateway / REST — addresses are always loopback or LAN) always connect directly, bypassing the system proxy (a system proxy such as Clash hijacking loopback traffic only adds start-up stalls and link breakage). User-configured external LLM/embedding/reranker endpoints (`[llm.*]`) keep the system proxy (a corporate network may depend on it for outbound access).

### 15.1 Output language (`--lang` / `LT_LANG` / `lt-lang`)

Not config-file keys — the output language of the two human faces is a runtime selection (the negotiation chains, dictionary layout, and the rust-i18n consumption shapes are in [docs/architecture.md](architecture.md) §2.5):

| Face | Mechanism (precedence order) | Default |
|---|---|---|
| CLI output | `--lang <zh\|en>` global flag (available on every subcommand) → `LT_LANG` env | zh |
| Web UI | `lt-lang` cookie → header language toggle (中/EN; sets the cookie, then reloads) → auto-detection when no cookie — **two chains, two fallbacks**: the server chain (shell titles, login texts) negotiates on `Accept-Language` (zh* → zh, en* → en) and falls back to zh for anything else; the workbench JS follows `navigator.language` (zh* → zh) and falls back to en, so a non-zh browser gets en | zh (server chain) / browser language (workbench) |

- Both defaults equal the pre-existing posture (zero drift); `RUST_LOG` diagnostic log lines are not localized — today most are Chinese with some English, they are not a contract surface, so alert on the structured fields and the target rather than the message text.
- Values are the lowercase strings `zh` / `en`, normalized before matching (`ZH`, `zh-CN` → zh); unknown values fall back silently to the default — never an error.
- The two chains are independent and share no preference storage.
- Out of scope by design: MCP tool descriptions and REST API error messages are not translated (unchanged).

## 16. Defaults, degradation, and removed keys

**Degradation iron rules — unconfigured never means broken:**

| Unconfigured | Behavior |
|---|---|
| `[llm.chat]` | the LLM-level dream stages skip every tick (one startup warn) while the scheduler loop keeps running; retrieval unaffected |
| `[llm.chat_small]` | discriminative calls ride the main `[llm.chat]` client (same Arc instance) |
| `[llm.embedding]` | retrieval degrades to pure BM25 (no vector road) |
| `[llm.reranker]` | no re-ranking stage |
| `[llm.vision]` | image references kept verbatim |
| `server.auth_token` | auth off — and with `governance.auto_approve_min_confidence` unset the write-face auto-review then defaults to min = 0.5 (REST save / MCP memory_add rows with system-judged confidence ≥ 0.5 land active, §7; personal-library proposals are auto-reviewed under it as well) |
| `[auth.ldap]` | LDAP login off (`/api/auth/login` 404; `GET /login` → static notice page) |
| `[auth.oauth]` | OAuth endpoints unmounted (404); JWT channel inert |
| `auth.ldap.login_*` at their defaults | once `[auth.ldap]` is configured the failed-login throttle is on — 10 wrong passwords per account / 30 per client address in 15 minutes, then 429 without an LDAP call (§2.1) |
| `dream.entity_graph.enabled = false` | pass skipped without consuming the watermark |
| `server.rate_limit_per_min = 0` | no rate-limit middleware, zero headers |
| `server.rate_limit_anon_per_min = 0` | no anonymous limiter (not even constructed) |
| `server.trusted_proxies = []` | the forwarding header is never read; client IP = TCP peer (the behavior from before the key existed) |
| `governance.extract_on_add` false/unset | every add stores the raw single entry, zero LLM calls (pre-existing behavior) |
| `ingest.agents = []` | no ingestion scheduler |
| `[webhook]` absent | scheduler still runs on defaults (subscriptions are table-side) |
| `[transcripts]` absent | **defaults apply — retention is ON (30 days)**; `retention_days = 0` is the explicit off |
| `[prospective]` absent | **defaults apply — the due-trigger scan is ON (60s)**; `scan_secs = 0` is the explicit off |
| `[monitor]` absent | **defaults apply — the telemetry gate is ON (600s)**; `enabled = false` / `scan_secs = 0` is the explicit off |
| `[mcp]` absent | native skills channel **off** (default false); `skills_supply = true` is the explicit opt-in |

**Deliberately absent keys** (design notes, not oversights): there is **no global token-TTL default** — expiry is per login (`expires_in_secs` / `--ttl-secs`) so long-lived credentials like those of a scheduled ingest job stay permanent unless explicitly issued otherwise; vision preprocessing constants (1568/q85) and the imgcache directories are fixed, not configurable.

**Removed keys**: `[auth]` legacy keys (tokens/admins) and the empty `[auth]` section (§2); `search.graph_weight` / `search.edge_weight_floor` (§13); `search.mmr_lambda` / `search.session_weight` (§13); `dream.decay_soft_days` / `dream.decay_hard_days` / `dream.decay_type_days` / `dream.quality_sample` (retired with the dream decay / quality passes); `dream.audit_sample` / `governance.audit_auto_confidence` (retired with the dream audit pass). The `[auth]` cases fail fast — a TOML parse error or a startup error, never silent acceptance. The four `search.*` keys fail the same way: a leftover line fails the TOML parse and the error names the key. The retired `dream.*` keys and `governance.audit_auto_confidence` fail the same way too. Client side (§15): `client.memory_dir` / `client.watch_scope`, removed together with `lingtai watch` — a leftover line fails the TOML parse with the key named, and `config set` no longer accepts them.

Retired with the retrieval feedback line on 2026-12-13 (Occam batch B) — **a config that still carries one of them (a leftover line or section) fails at startup**: the TOML parse is rejected with ``unknown field `<key>` ``, the key named. Delete these lines before upgrading:

- `[dream.feedback]` — the whole section (`rejected_floor` / `actors_floor` / `window_days`), retired with the dream feedback-quarantine pass; the error names `feedback`.
- `search.exposure_log` — retired with the search exposure log (§13); the error names `exposure_log`.
- `governance.auto_invalidate` — its only consumer was the feedback-quarantine pass, retired with it; the error names `auto_invalidate`.

Locked by `retired_feedback_keys_are_rejected` in `crates/lingtai-server/src/config/tests.rs`.

Retired with the memory-edge graph on 2026-12-14 (Occam batch C) — **a config that still carries one of them fails at startup**: the TOML parse is rejected with ``unknown field `<key>` `` naming the key. Delete these lines before upgrading:

- `storage.postgres.graph_backend` — retired with the graph-engine axis; the error names `graph_backend`. **Both sample configs carried this line** — a deployment set up from either sample hits it on upgrade (rejected regardless of `storage.backend`).
- `[storage.graph]` — the whole section (including its `neo4j` sub-table); the error names `graph`.
- `[dream.link]` — the whole section (`top_n` / `sim_floor`), retired with the dream link pass; the error names `link`. **Both sample configs carried the whole section as effective lines**, so delete it in the same pass — the parse stops at the first unknown field.

Locked by `retired_memory_graph_keys_are_rejected` in `crates/lingtai-server/src/config/tests.rs`.

Default flipped on 2026-12-14 (Occam batch D) — **no startup failure either way, but the default posture changed**: `[mcp] skills_supply` now defaults to `false` (§14). A config that relied on the old default loses the native MCP skills face on upgrade — a Claude Code that had approved `lingtai:lingtai-<id>` skills sees its skills list disappear; set `skills_supply = true` explicitly to restore it. A config that already sets the key explicitly is unaffected. The same batch retired the `skill-md` generate target and the `skill_list` / `skill_read` tools — those edges are in [deployment.md](deployment.md) §4.3.

**Removed on 2026-12-15 (Occam batch F) — startup failure by design**: a config carrying `[dream] audit_sample` or `[governance] audit_auto_confidence` fails startup with the key named; delete the two lines. Both sample configs carried `audit_sample = 20` as an effective line until this batch, so a deployment set up from either sample hits this on upgrade (`audit_auto_confidence` was a comment line in both). The audit pass they steered is retired — its judge now runs once per candidate memory inside encode (the write-time check, [docs/architecture.md](architecture.md) §7.4), so the token volume of the encode stage is roughly 2.2–3.4× what it was; `[dream] audit_on_write = false` turns both write-time checks off.

**Removed on 2026-12-16 (Occam batch H) — startup/load failure by design**: a config carrying the `[gen]` section (server side, §8) fails startup with the section named; a client config carrying `client.shared_cache_dir` fails to load with the key named — both sample configs carried the `[gen]` section until this batch, and deployments that copied it must delete it before upgrading. The same batch flipped `[dream] promote` to **default false** (§6) — no startup failure, but default deployments stop auto-promoting on upgrade; set `dream.promote = true` explicitly to keep it. Full upgrade notes in [docs/deployment.md](deployment.md) §4.3.

**Unknown keys**: every config struct on the server and the client rejects unrecognized keys (`deny_unknown_fields`) — a misspelled or obsolete key in any section fails the TOML parse and the error names the key; no section or sub-table accepts a key silently while the default stays in effect (sub-tables such as `[llm.chat]` reject unknown keys too). The LLM settings face (Web UI and `PUT /api/system/settings/llm`) likewise accepts only the defined fields of each slot.

---

The **team deployment template is `config.server.example.toml`** (PG trio prerequisites: the server has pgvector installed + pg_search in the default schema (≥ 0.25 + `shared_preload_libraries`; the three deployment forms are in [docs/deployment.md](deployment.md) / README) — missing → startup error; the deployment machine's PATH has pg_dump — missing → warn).

---

## 17. Dream output telemetry gate ([monitor])

The four quality gates prove assembly, not yield — the M106 lesson (an encode prompt change produced zero memories while every gate stayed green; the full account is in the 30-day retrospective). This gate is pure consumption of the events table: an independent tick scans recent `dream.encode` events and evaluates three fixed-threshold rules; a breach appends a `monitor.alert` event (actor `monitor`) plus one warn log line. **SPC narrowed form** — a single EWMA with fixed thresholds, no auto-tuning (the AIOps retreat lesson: anomaly detection on non-stationary traffic fatigues alerts). Silent in steady state (zero events, zero logs, the due/retention doctrine); webhook subscribers (empty kinds or `monitor.*`) receive alerts with zero fan-out change.

| Section.key | Default | Description |
|---|---|---|
| `monitor.enabled` | true | master switch (`false` = the loop is not spawned) |
| `monitor.scan_secs` | 600 | evaluation interval (clamped ≥60 — telemetry is minute-level, encode events are hour-level); **0 = explicit off** |
| `monitor.zero_rounds` | 2 | Rule A: per-owner consecutive zero-yield rounds (clamped ≥1) — `transcripts_scanned>0 && memories_created==0 && skipped_dup<transcripts_scanned` (the all-dup re-capture round is benign and excluded; the M106 signature allows `llm_error = 0`, so no error count is required) |
| `monitor.ewma_alpha` | 0.3 | Rules B and C: EWMA smoothing coefficient over the most recent 20 encode events that contribute a sample, folded oldest→newest ((0,1]; NaN/out-of-range rejected at startup via `validate_monitor_floats`) |
| `monitor.error_ratio_max` | 0.8 | Rules B and C: alert ceiling for the EWMA of `skipped_llm_error / transcripts_scanned` (encode call failures) and of `check_errors / (check_checked + check_errors)` (write-time check failures — rounds with no candidates, the check switched off, or events from before the check contribute no sample and take no window slot) ([0,1]; minimum sample 3 rounds) |
| `monitor.cooldown_hours` | 24 | per-(rule, owner) alert cooldown (in-process map; a restart may repeat one alert — accepted and documented) |

## 18. Events tiered retention (`[events_retention]`)

The events ledger is append-only by design; nothing ever deleted rows — on a self-hosted SQLite box the file grows without bound, and for a long time the dominant writer was `memory.exposed` (one row per user-facing search; its payload embeds up to 20 hits). That kind is retired — no search writes it any more — so the default whitelist carries just that one entry, `memory.exposed` at 30 days, to drain the stock rows still in the ledger (gone within about 30 days of the upgrade). This scheduler is the Kafka-log-compaction / S3-lifecycle analogue: a **whitelist** of event kinds, each with its own retention window. Kinds not listed — including every event constant added in the future — are retained forever by default (the audit-ledger safety edge). A round that deletes nothing appends nothing (`events.pruned` is only written when a kind actually lost rows — steady-state silence, the due/retention doctrine; actor `retention`, shared with the transcripts retention scheduler as the retention-governance domain identity). Orthogonal to `[transcripts]` retention: different object, different cadence, independent switch. Both schema versions gained an `(kind, at)` index so the DELETE never scans the table.

| Key | Default | Meaning |
|---|---|---|
| `events_retention.enabled` | true | master switch (`false` = the loop is not spawned) |
| `events_retention.interval_secs` | 86400 | cleanup loop interval (clamped ≥600 — a governance daily batch, not urgent) |
| `events_retention.retire_days.<kind>` | `"memory.exposed" = 30` (the retired exposure kind — drains stock only, see above) | whitelist: event kind → retention days (rows with `at` older than now − days are deleted); **0 = this kind is not cleaned**. Add lines to widen the whitelist (e.g. `"memory.due" = 90` — fired-reminder history, low audit value). A deployment that sets `retire_days` itself replaces the whole table, so its stock `memory.exposed` rows are not cleaned automatically (that was already the behavior) |
