# Service Interface Panorama (api)

English | [简体中文](api.zh-CN.md)

> **What this document is**: the panoramic reference for lingtai's external interfaces — the REST route table, the MCP toolset, the Web UI routes, and the CLI subcommands. Every route is listed with its method, permission gate, and a one-line summary; parameters, edge cases, and error-code semantics live in the per-family detail sections of §1 (REST) and in §3–§5.
>
> **Who it's for**: anyone integrating with a lingtai server — script and service authors calling REST, Agent-client users working through MCP, operators using the Web UI, and anyone driving the `lingtai` CLI. Architecture background (five-layer topology, data model, write governance) is in [docs/architecture.md](architecture.md); the integration handbook is [docs/integrations.md](integrations.md); the MCP wire extension policy is in [docs/frozen-contracts.md](frozen-contracts.md).

**Interface-contract status**: the permission matrix and error-code semantics are an interface contract, line by line — 401 unauthenticated / 403 unauthorized access / 404 no existence leak / 409 state-machine conflict / 422 invalid request body, strictly distinguished. Do not rewrite it from memory.

## Interface surfaces at a glance

| Surface | Entry | Count | What it covers |
|---|---|---|---|
| REST | `http://<host>:8420/api/...` | 82 route entries / 102 method handlers | memories, search, transcripts, conflicts, dream runs, handoffs, graph, entities admin, events, stats/metrics, governance (incl. the audit browser), library export, users, team & project entities, webhooks, model access settings, self-service `/api/me`, auth/OAuth, prospective due/ack |
| MCP | `POST /mcp` (streamable http) or `lingtai local` (stdio gateway) | 14 tools + skills supply face | frozen tool wire: agent-facing search / read / write / proposals / feedback / due-reminder ack / handoff list-read-accept; plus the SEP-2640 skills/resources supply face |
| Web UI | `http://<host>:8420/` | the `/app` workbench (22 pages) + `/login` | the `/app` static workbench (vanilla JS modules over REST, no build chain): search / memories / entities / graph / transcripts / review batch+veto / handoffs / stats / profile self-service / OAuth consent + the super-admin group (acl / users / teams / webhooks / audit / system / export / settings) |
| CLI | `lingtai <subcommand>` | 16 top-level subcommands (`memory`/`session`/`handoff` noun-group leaves + 3 `config` subcommands) | operator and client-side entry points |

## 1. REST (82 route entries / 102 method handlers)

Count provenance (script-verified against the `.route(` chains): `api/mod.rs` 68 route entries / 83 handlers (the ack + due routes; the entities admin four; the `/api/me` self-service trio — tokens / peers / profile; the account-state pair `/api/users/{username}/disable` + `/enable`; the `/api/scope-facets` route; the `/api/audit` governance browser; the `/api/export` download; the team / project entity write routes; `/api/events/kinds`) + `llm_settings.rs` 2 / 4 + `feedback.rs` 2 / 2 + `webhooks.rs` 3 / 5 + the OAuth AS group mounted from `lib.rs` when `[auth.oauth]` is present: 6 entries / 7 handlers (`/oauth/authorize` carries GET+POST; the login-required consent-info route `/api/oauth/consent` belongs to this group) + `/metrics` from `lib.rs`: 1 / 1. (`/api/system/*` handlers live in `api/system.rs`, routes mounted in `api/mod.rs`.) `/mcp` is mounted via `route_service` and is **not** counted (see its row at the end of §1.10). Correction note: the previous figures (66 / 81) had missed the two account-state routes `/api/users/{username}/disable` and `/enable` in `api/mod.rs` — every entry is now counted, and the provenance here is regenerable from the source by the bracket-matching count above.

Conventions that hold across the whole `/api` surface:

- **Permission shorthand**: `reader+ / writer+ / admin+` = the named ACL role or above on the effective scope (scope ACL table, default policy per visibility tier); **super admin** = the super-admin identity gate; **authenticated** = any valid credential passes (the middleware's 401 has already rejected the rest). With auth off, the trusted no-auth state leaves the management faces open — the single-machine intranet posture.
- **404 means no existence leak (owner-gated faces)**: on the owner-gated faces (transcript detail, handoffs, per-user export) an unknown id and an out-of-scope id answer the same 404. The scope-ACL faces read the other way — a row that exists but is outside the caller's role answers **403**, an absent row 404, so there the split does reveal existence (`GET` / `PATCH /api/memories/{id}`, status, rollback, versions, the two proposal routes, `POST /api/feedback`, `POST /api/conflicts/{id}/resolve`).
- **`x-lingtai-storage` response header**: every `/api/*` response (errors included) carries `sqlite|postgres` (backend probe). The UI and `/mcp` do not. Exceptions that carry none: responses cut short by the outer middleware (the auth middleware's 401, the anonymous limiter's 429) and the OAuth group's `/api/oauth/consent` (mounted outside the header layer).
- **Rate limiting**: when `[server] rate_limit_per_min > 0` (default 0 = off, zero drift), `/api`, `/mcp`, and the OAuth group run a per-user fixed-window limiter answering **429** with `X-RateLimit-Limit` / `X-RateLimit-Remaining` (+ `Retry-After`); authentication (401) is judged before the limiter. A second, **anonymous** window: `[server] rate_limit_anon_per_min > 0` (default 0 = off) throttles only credential-less requests on the programmatic prefixes (`/api`, `/mcp`, `/oauth`, `/.well-known` — the static UI face stays passthrough so a browser loading css/js is never throttled), answering 429 with the same headers; the hit count surfaces in stats as `auth.anon_throttled`. Requires the peer-address extension (the real serve always mounts it); without it the limiter fails open.

### 1.1 memories: write, review, versions

| Route | Method | Permission | Summary |
|---|---|---|---|
| `/api/search` | GET | reader+ | hybrid retrieval: BM25 + vector recall + RRF fusion + conditional rerank (§1.2) |
| `/api/memories` | GET | authenticated (reader per `scope=`) | list memories with the filter stack and paging |
| `/api/memories` | POST | writer+ | save a memory — lands **pending** first (201); a row whose **system-judged** confidence is `>= x` auto-approves to active in the same call, `x` = `[governance] auto_approve_min_confidence` — unset with the auth chain mounted: always pending; unset with no auth chain mounted (no-auth deployment): `x` defaults to 0.5 (a client-supplied `confidence` is ignored — see the save notes; procedural always exempt); with `[governance] extract_on_add` on, a long body (≥ `extract_min_chars` chars, default 200) is split by LLM into up to `extract_max_items` (default 8, clamped to [1,32]) self-contained atomic facts, each passing the same pending → auto-review gate (raw body not stored; split rows carry no `trigger_at` / `expires_at`) — the 201 DTO carries additive `extracted_ids` (all split-row ids); LLM failure or <2 facts falls back to the raw single entry (fail-open) |
| `/api/memories/upsert-by-source` | POST | writer+ | idempotent machine-source write with mtime arbitration |
| `/api/memories/{id}` | GET | reader on row scope | read one memory; optional `?at=` as-of historical read |
| `/api/memories/{id}` | PATCH | writer+ | edit — version-chain snapshot first |
| `/api/memories/{id}/status` | POST | admin+ | review adjudication; also the approval face for proposals |
| `/api/memories/status-batch` | POST | admin per row (single-face gate) | batch status flip — per-item results `{results:[{id,ok,memory?/error?}]}`, partial failure never 4xx; ids 1..=100 (empty/over-limit/non-status → 400); proposal apply rides the single-item path; a row outside the caller's admin role answers `{id, ok:false, error:"forbidden"}` per item, the default `reason` is `"status change via REST (batch)"` |
| `/api/memories/{id}/ack` | POST | admin on row scope (status-face gate) | due-reminder consumption ack — clears `trigger_at`/`fired_at`, row kept; idempotent `200 {acked:n}` |
| `/api/memories/{id}/versions` | GET | reader | version-chain listing |
| `/api/memories/{id}/rollback/{version_no}` | POST | admin+ | roll the row back to snapshot N |
| `/api/memories/{id}/edit-proposal` | POST | writer on target scope | gated edit proposal — target untouched until approved |
| `/api/memories/{id}/deprecate-proposal` | POST | writer on target scope | gated deprecation proposal |
| `/api/capture` | POST | writer+ | archive a session transcript / event under the requester's owner; body limit 64 MiB (raised on this route only — the session-end hook uploads the raw JSONL file whole; other JSON endpoints keep the framework default of 2 MiB) |
| `/api/index` | GET | reader | scope index view (MEMORY.md-style outline) |
| `/api/due` | GET | reader per `scope=` + row-level view | due catalog — fired-not-yet-acked rows (24h window default) for the hooks session-start injection |
| `/api/scope-facets` | GET | authenticated (same visibility as the list face) | distinct scope facet listing `{scopes, meta}` — `meta` carries a display name per scope (user profile / team / project name), so every Web UI surface shows friendly scope labels (no free-typed scope) |
| `/api/admin/embed-backfill` | POST | writer on own `personal:<user>` (the `/api/capture` gate) | vector backfill over the whole library — idempotent; optional `?batch=` (default 32), response `{embedded, errors}` |

**List** (`GET /api/memories`) parameters — `type` / `status` / `scope` / `source` / `tags` / `order` / `limit` / `offset` / `since` / `until` / `include_expired`:

- `type` (memory-type enum), `status` (omitted = no status filter — pending / conflict / archived rows are returned too; consumers such as `generate` pass `status=active` explicitly), `scope` (single value, trailing-star prefix allowed; pure star → 400); `limit` clamped ≥1, default 100; `offset` default 0 — the paging window is taken on the fully filtered row set.
- `since`/`until` (RFC3339 **with timezone**, closed interval, acts on `created_at`; illegal → 400).
- `tags` (comma-separated multi-value): within-list **OR** (a row matches when its tags array contains any listed value — exact, case-sensitive equality), across-filter **AND** with the other parameters; SQL-pushed-down via the shared query IR on both backends (the paging window is taken on the filtered row set); empty segment or more than 64 segments → 400.
- `source` (prefix filter): a row matches when its sources array contains any element starting with the prefix (byte-exact character-window equality, no LIKE semantics — the `lt:t:` tail segment is a content-addressed hash16 and cannot be enumerated, so prefix is the hard constraint of transcript reverse lookup); narrow path (row-level visibility predicate + status + paging window all pushed down, returned in id ASC order — the narrow path applies no TTL filter, expired rows come back whatever `include_expired` says, and it ignores `order=`); **combinable only with `status`** — present alongside any other filter parameter → 400 (combination semantics undefined, fail-closed; `order=` is the one exception — accepted and silently ignored); dedicated to the transcript detail page "distilled memories" reverse lookup.
- **Empty-string guard**: any of the six string parameters (`type`/`status`/`scope`/`source`/`since`/`until`) explicitly passed empty or whitespace-only → 400 (`tags` empty string also 400s via the empty-segment check of the multi-param guard) — "omit = no filter" is the only filter-free form.
- `include_expired` (default false): TTL-expired rows are hidden from listings by default; `true` surfaces them for governance.
- `order` (sort whitelist): five wire values — `modified_at` (default, `modified_at DESC`), `created_at` (`created_at DESC`), `created_at_asc`, `confidence` (`confidence DESC`), `confidence_asc` (bare column name = descending intuition default, `_asc` suffix = ascending); invalid value → 400; every order carries a hard-appended `id ASC` tie-break (stable pagination across same-timestamp rows — the ULID random segment makes same-millisecond inserts order-ambiguous); feeds the Web UI sortable table headers (click to cycle asc/desc/off).
- **`X-Total-Count` response header**: every successful list answers the filtered-row-set total alongside the paging window (GitHub convention — window metadata decoupled from page rows; the Web UI pager renders "N total"); the `source` narrow path counts through the same contract primitive, so both paths agree.
- **Scope facets** (`GET /api/scope-facets`): distinct scope listing + per-scope display names, resolved from the caller's **visible rows** (row-level visibility stacks — a normal user sees the row-level visible set: their own personal scope plus every non-private team / project scope; super admin / no-auth see all), `{"scopes": [...], "meta": {"<scope>": {"name": ...}}}` sorted lexicographically, capped 200 (`SCOPE_FACET_LIMIT`); `meta` lists only scopes that resolve to a name (a user's `display_name`, or the team / project tier row's name) — unresolved scopes are absent and the UI falls back to a generic label; no query parameters (empty store → empty array); feeds the memories-page scope dropdown — facet-from-data instead of free-typed scope (the super-admin scope-meta route stays admin-gated and unreachable for this purpose — deliberate facet-from-visible-data form).
- Gate: with `scope=` the reader role is judged on the star-stripped base; without it, an authenticated listing under the row-level visibility predicate for normal users (super admin / no-auth see everything).

**Save** (`POST /api/memories`, 201 + memory DTO) — body `{type, body, title?, scope?, tags?, sources?, confidence?, expires_at?, trigger_at?}` (`type` and `body` are required — a missing key is the JSON extractor's 422, not a 400; `sources` is accepted but undocumented). Validation 400s: a blank `body`, a scope outside the `personal:` / `team:` / `project:` prefixes, a scope containing `,` (the `scope=` filter splits on commas, so such a row could never be matched by a single-value filter; the admin faces that write scope roots reject commas too; a row that already carries such a scope from an older version stays editable as long as the scope itself is not changed), a `semantic` / `procedural` body under 10 characters, an unknown `type`:

- The row lands **pending** first; auto-approval is a same-call step on top of it, threshold `x` = `[governance] auto_approve_min_confidence`. With the auth chain mounted and the key unset, `x` is absent and every user write stays pending (human review is the write-governance policy). With no auth chain mounted (no-auth deployment) and the key unset, `x` defaults to 0.5: a non-procedural row whose system-judged confidence is ≥ 0.5 is approved in the same call (actor `auto`, reason `auto:confidence>=0.5`, event `memories.approved`) — and since the no-judge default confidence is 0.5, the default single-machine form lands non-procedural writes directly on active. Procedural is exempt, a failed judge call leaves the row pending, and an explicitly configured threshold always wins.
- **Confidence is system-judged** — a client-supplied `confidence` is accepted for compatibility but **ignored**: with `[governance] judge_confidence` on (default) and `[llm.chat]` configured, an LLM judge scores the memory on write; without a judge (switch off, or no chat model) the default 0.5 applies; a failed judge call keeps the default **and** withholds auto-approval for that row (fail-closed — it stays pending). The Web UI offers no confidence input.
- `scope` absent → the requester's own `personal:<user>` in multi-user mode, the server default otherwise.
- `expires_at` (optional): absolute RFC3339, normalized to UTC on store — invalid → 400, absent = permanent; the DTO carries `expires_at` skip-None (permanent rows grow no null key).
- TTL semantics = invisible-to-retrieval, not gone: expired rows leave list and search by default, `include_expired=true` surfaces them, and `GET /api/memories/{id}` still returns the row with the field.
- `trigger_at` (optional, prospective memory): absolute RFC3339 due-trigger moment, normalized to UTC at the same single point as `expires_at` — invalid → 400; **no must-be-future check** (a past time is legal = fires on the next scan); absent = an ordinary memory. The row passes the same pending → auto-review gate — pending rows do not fire; approval (→ active) enters the scan surface. The DTO carries `trigger_at` / `fired_at` skip-None (ordinary rows grow no null keys; after ack both keys are absent again). Mirror of TTL: `expires_at` to-point = vanishing, `trigger_at` to-point = surfacing (a `memory.due` event + the session-start due catalog).
- **PATCH edit face**: passing `trigger_at` re-arms the trigger — `fired_at` is force-reset to null (a new trigger cycle); omitting the key keeps both fields as-is. The **upsert update branch** takes the same three-state semantics as its other keys: passed → normalized set, absent → keeps old, empty string → treated as absent (a bare `""` must never land — lexicographically it would compare as permanently due).

**PATCH edit** (`PATCH /api/memories/{id}`) — body `{type?, title?, body?, tags?, confidence?, expires_at?, trigger_at?}`: absent keys keep the old value, `confidence` here is taken from the client (unlike save), and `scope` / `status` / `sources` cannot be changed. Any PATCH — an empty `{}` included — adds a version-chain snapshot and refreshes `modified_at`. `expires_at` can only be set or kept: there is no explicit clear back to permanent (an empty string is a 400, not a clear).

**Upsert-by-source** (`POST /api/memories/upsert-by-source`) — the import machine-source write face, keyed by the `source` string. Body `{source, body, mtime, title?, type?, scope?, tags?, expires_at?, trigger_at?, fired_at?}` (`mtime` required, epoch seconds; `type` defaults to episodic); response `{id, created, skipped_stale, status}`. Gate: writer on the target scope — and when the existing row lives in another scope, writer on that old scope as well (the source key must not pull someone else's row into the caller's library). Branches:

- identical body → no-op (zero side effects; the response reads `created:false` + `skipped_stale:false` — `unchanged` is not a wire value);
- server copy newer than the pushed `mtime` → skipped stale (server version kept; `skipped_stale: true` in the response);
- otherwise update — empty title keeps the old value, tags are whole-replaced, `expires_at` passed → normalized set, absent → keeps old; `trigger_at` takes the same three-state form (passed → normalized set / absent or empty string → keeps old);
- new sources fall under the `[governance] require_approval` gate — matching writes land pending, non-matching land active.

**Status adjudication** (`POST /api/memories/{id}/status`) — body `{status, reason?}` (`reason` defaults to `"status change via REST"`; empty strings never enter the version chain). Simplified state machine: only `archived → anything` is rejected (revival goes through rollback — 422); every other transition is legal:

- pending→active = approval; →archived = rejection; active→conflict = flagging; conflict→active = resolution;
- **veto convention**: restoring a conflict row to active with `reason` carrying the `veto:` prefix (the Web UI review page always sends `veto:review`) marks a **human veto of a dream auto-invalidation** — the reason lands verbatim in the `memories.approved` event and the version-chain snapshot, and the stats `invalidation.vetoed` counter scans exactly this prefix; a plain restore without the prefix is an ordinary resolution and is not counted as a veto;
- the archived guard is a single-transaction conditional update — a get→act race cannot revive an archived row.

**Due-reminder ack** (`POST /api/memories/{id}/ack`) — the consumption face of prospective memory; no request body (the fire's `fired_at` bookkeeping belongs exclusively to the store's scan loop — no wire input):

- semantics = store `ack_trigger` in one transaction: `trigger_at`/`fired_at` both set NULL, the row itself kept as an ordinary searchable memory (stops reminding, never deleted), `modified_at` refreshed, and a `memory.ack` event lands (payload `{memory_id}` — pairable with `memory.due` for the due→ack observation loop; actor = the caller identity, the set_status-style `human:<user>` with the `x-lingtai-actor` fallback — the fire side's actor is the constant `"prospective"`, a deliberate two-track split: fire is a system behavior, ack is a human/agent confirmation);
- **idempotent**: an ack on a row with no trigger (repeat ack / late ack) is a no-op answering `200 {acked: 0}`, never an error; the response is `{acked: n}` with n = rows cleared;
- gate = admin on the row's scope (the status-face gate); the prefetch goes through the quiet read (does not touch `last_accessed_at`); **an unknown id answers an explicit 404** here (the store primitive is silently-0 on unknown ids — the route's prefetch closes that; idempotence holds only for repeats on an existing row).

**Due catalog** (`GET /api/due?scope=&window_secs=`) — the fired-not-yet-acked listing that feeds the CLI/hooks session-start injection:

- predicate = `fired_at IS NOT NULL AND fired_at > now − window AND trigger_at IS NOT NULL` (the ack's double-null naturally drops rows out), ordered `fired_at ASC` (oldest first — a todo-queue reading); response = a bare `MemoryDto` array (same schema as the list face);
- `window_secs` default 86400 (24h), saturating-clamped at 1e11 (chrono domain safety); `scope` is a single value in the trailing-star syntax (empty/whitespace → 400, the strict form; the reader gate judges the star-stripped base — no comma multi-value on this face);
- gate follows `GET /api/memories`: with `scope=` the reader role is judged per star-stripped segment base; the **row-level visibility view stacks unconditionally whenever present** (the ACL exact-row grant never widens subtree visibility via a prefix query — same orthogonal-layer form as the list/search faces); `now` is the server wall clock;
- catalog cap = 200 rows oldest-first (the `DUE_CATALOG_LIMIT` single source shared with the MCP face); the LIMIT truncates before the row filter (a pathological pile of invisible rows can starve visible ones — recorded boundary); the per-row rendering (`lingtai-<id>：<body first line>（due <trigger_at>）`) is single-sourced in the MCP crate's `render_due_catalog`, consumed by `lingtai due`.

**Versions and rollback** — `GET /api/memories/{id}/versions` lists the chain; `POST .../rollback/{version_no}` restores a snapshot (itself a new chained change). The versions face is a quiet read (does not feed `last_accessed_at`). Each row carries `version_no`/`actor`/`reason`/`at` plus a structured `snapshot` object (additive): the pre-change memory state as a 12-key JSON object (id / type / scope / title / body / confidence / status / tags / sources / created_at / modified_at / last_accessed_at — the TTL and prospective keys `expires_at` / `trigger_at` / `fired_at` are not snapshotted) for content diffing (Web UI "diff vs adjacent version" and rollback summary consume it); row parsed server-side — a corrupt snapshot degrades to `null` rather than failing the listing. An unknown id answers 200 `[]` here, not 404. Rollback overwrites type / scope / title / body / confidence / status / tags / sources / created_at only — it never restores the three unsnapshotted keys (the row keeps its current TTL / trigger state) — and an unknown version number → 404.

**Gated proposals** — create an independent **pending proposal row** instead of touching the target:

- edit: `POST /api/memories/{id}/edit-proposal` body `{body?, title?, tags?, confidence?}` (at least one content field); deprecate: `POST /api/memories/{id}/deprecate-proposal` body `{reason}` (required). Both answer 200 with the proposal-row DTO.
- the proposal carries a provenance pointer `lt:edit:<target id>` / `lt:deprecate:<target id>` in `sources`, so the target keeps serving retrieval unchanged during review;
- gate = writer on the target's scope (same get→denied order as PATCH); actor = the guard identity, falling back to the `x-lingtai-actor` header;
- error mapping: 400 invalid request (empty patch / missing reason / proposal-on-proposal), **409** single-open-proposal mutex (body carries `existing_proposal_id`, the pending proposal row already open on the target, so the client can link to it), 403 denied, 404 unknown id, 422 illegal transition (target not active / proposal not pending);
- proposal rows are explicitly annotated in the memory DTO: `proposal_kind` ("edit" | "deprecate") + `proposal_target` (target memory id) derived from the sources pointer — the review face renders "⚠ proposal: approving rewrites target #<id>"; ordinary rows omit both keys (zero wire drift);
- approval and rejection add **no new endpoint**: the status face above acquires the apply semantics through the core-facade branch — approving an edit rewrites the target in one transaction (version-chain snapshot first); approving a deprecation moves the target to conflict; rejecting archives the proposal row only;
- audit trail: four event kinds — `memory.edit_proposed` / `memory.deprecate_proposed` at creation, `memory.edit_applied` / `memory.deprecate_applied` on approval; the apply branch returns ahead of the generic approval path, so an applied proposal lands no `memories.approved` event.

**Capture** (`POST /api/capture`) — transcripts land under the requester's owner (unauthenticated/single-token is always `"default"`; a payload owner field is ignored unless the requester is a super admin — the *super-admin channel* under transcript detail below):

- for `kind="transcript"` the payload is `{machine, project, session_id, agent, content, at?, owner?, untrusted?}` (first five required; optional `at` = RFC3339 event time, absent = server wall clock, malformed → 400 with zero writes);
- the optional `untrusted` boolean (default false) is the external-context marker: landing, reading, and `lt:t:` provenance are unaffected; the dream encode gate **and** the transcript-segment retrieval recall (the segment index / vector guard) both exclude it (anti-poisoning);
- it is a payload key, not a config key, and the capture faces are its only channel — `session ingest` has no flag and `POST /api/transcripts` always writes `false` (the same key is honored inside MCP `session_capture`'s transcript payload, whose tool schema does not name it).

**As-of read** — `GET /api/memories/{id}?at=<RFC3339, timezone mandatory>` returns **the row's form at time T** (an additive parameter on the existing GET, not a new route; REST-only):

- mechanics: the version chain is scanned in `version_no` order and the **first snapshot with `at > T` is fetched directly** (snapshot N = the state before the N-th change — no replay; `T < at(v1)` → the v1 initial state; every snapshot `at <= T` or an empty chain → the current row; a rolled-back memory crosses correctly — rollback is itself a chained change).
- response: the MemoryDto plus two additive keys — `as_of` (the normalized UTC T echoed) and `as_of_version` (the hit snapshot's version_no; **the current row → JSON null**); without `at` both keys are absent and the behavior is byte-for-byte the plain GET (unknown query params ignored).
- the as-of read is **quiet** — it does not touch `last_accessed_at` (the plain GET still feeds recency).
- gate = reader on **the hit form's scope** (the snapshot's scope may differ from the current row — the gate judges the returned data).
- validation: empty/whitespace `at` → 400; non-RFC3339 or timezone-less → 400; unknown id → 404.
- known boundaries:
  - ① decay's `confidence × 0.9` direct writes do not enter the version chain, so as-of confidence is the value as of the last chained change (audit compensation in `dream.decay` events);
  - ② `last_accessed_at` is not chained — a snapshot's value is incidental (and never returned: the DTO carries no such key);
  - ③ clock rollback can put the chain's `at` out of step with `version_no` (as-of treats `at` as the authoritative order);
  - ④ a snapshot hit carries no `expires_at` / `trigger_at` / `fired_at` keys — the three are outside the snapshot (only the current-row form answers with them);
  - the capability is system-time only — "what did this memory look like at T", not business-time "which facts were true at T" (see docs/architecture.md §3.3).

### 1.2 search

`GET /api/search` — without a configured embedder it degrades to pure BM25 with the wire unchanged. Full parameter family:

| Parameter | Semantics |
|---|---|
| `q` (required) | query text; query-syntax errors → 400 |
| `type` | memory-type enum, **comma-separated multi-value** (`type=episodic,semantic`) — within-field OR, cross-field AND; empty segment (incl. whitespace-only / whole-empty param) → 400; >64 segments → 400; any invalid segment → 400 |
| `scope` | multi-value like `type`; `,` is the separator — a scope name containing a comma is split into separate segments on this face, so keep scope names comma-free; each segment is exact or trailing-star prefix (`scope=team:a,project:*`; pure star segment → 400); the reader gate judges **every** star-stripped base — any denied segment → **403**, no silent segment pruning |
| `not_type` / `not_scope` | boolean NOT exclusion, fully symmetric with `type`/`scope` (same split rules: empty segment → 400, >64 → 400, trailing-star syntax kept); semantics `NOT (matches any excluded value)`, AND-combined with the positive filters across fields; REST-only — the MCP wire stays frozen |
| `not_scope` vs ACL | `not_scope` segments deliberately stay **out of ACL judging**: exclusion only narrows the result set and introduces no new retrieval anchor — without `scope=` the normal user's row-level visibility predicate still stacks on top, so the exclusion face opens no privilege channel |
| `tags` | comma-separated multi-value tag filter (REST-only — the MCP wire stays frozen, same precedent as `not_*`); within-field OR (a row's `tags` array matches **any** requested tag, exact case-sensitive string equality), AND-combined with the positive filters across fields; same split rules (empty segment → 400, >64 → 400); retrieval face is filtered at the facade candidate stage (same model as NOT — filtered items occupy recall slots without re-pull, 3× over-fetch + CAP window); `GET /api/memories` accepts the same `tags=` (SQL-pushed-down, pagination window taken on the filtered row set) |
| `limit` | default 20, clamped ≥1 |
| `offset` | default 0 (REST-only — the MCP wire stays frozen): paging window taken **after** fusion ranking (recalls `limit + offset` rows then skips — fusion order is deterministic: both BM25 and vector channels tie-break on id ASC; across-write drift is the industry norm for search paging). `graph_hits`/transcript channel are not windowed (paging applies to the `hits` main list only) |
| `since` / `until` | RFC3339 **with timezone**, closed interval on `created_at`; illegal / timezone-less / empty → 400 |
| `explain` | `1` or `true` (case-insensitive); any other value → 400. Adds the per-hit fusion-contribution breakdown, plus out-of-band `rewritten_query` (rewriter keyword output — present only when a rewriter is injected) and `rewritten_time` (the rewriter-parsed window `{since, until}` in normalized UTC, skip-None when no time intent; **present ≠ effective** — explicit `since`/`until` take precedence) |
| `include_expired` | default false — TTL-expired rows hidden from retrieval; `true` surfaces them (same parameter and semantics as the list endpoint) |

Response shape:

- the `hits` array (entry shape and ordering unchanged) plus an additive top-level `graph_hits` key when the entity graph matches (shape in §1.7 / §3), and an additive `transcript_hits` key when the transcript retrieval channel is on and matches (shape in §1.4's transcript-search paragraph; absent when `[search] transcript_enabled = false`, the default);
- a normal user without `scope=` is served by the row-level visibility path (over-fetch 3× → fuse → in-memory predicate → truncate); super admin / no-auth take the plain path;
- the default hit set is **active rows only** — pending / conflict / archived never surface (this face has no `status=`; `include_expired=true` only lifts the TTL invisibility of active rows);
- an additive top-level `retrieval` key when the result looks weak (`[search] confidence_hint`, default true): `{hint: "low", reasons: [...], suggestion: "rephrase-or-graph"}` — `reasons: ["thin"]` on fewer than 3 returned hits; absent when confident.

### 1.3 feedback signals

| Route | Method | Permission | Summary |
|---|---|---|---|
| `/api/feedback` | POST | reader on the target memory's scope | collect one retrieval-quality signal |
| `/api/feedback/summary` | GET | authenticated (row-level visibility) | aggregate drill-down |

Search-exposure ledger (spec 2026-12-08-exposure-signals): every user-facing search (REST `/api/search` and MCP `memory_search`) appends one `memory.exposed` event — `{query, hits: [{memory_id, rank}] (top 20 + overflow), total}` — the rank-carrying exposure denominator for debiasing/FSRS. Off via `[search] exposure_log = false`.

`POST /api/feedback` body `{memory_id, signal, query?, rank?, source?}` (`rank` = the hit's 1-based position in the search response, ≥1; `source` = "manual"|"agent"|"hook", default manual — debiasing provenance keys):

- `signal` is the binary enum `"adopted" | "rejected"` (anything else, a missing key, or malformed JSON → 400); a `source` outside manual|agent|hook or a `rank` of 0 → 400 as well;
- the gate is **reader on the target memory's scope** — feedback is a signal, not a content write, and without the scope check the endpoint would let anyone probe memory-id existence;
- gate order: body 400 → enum 400 → unknown id 404 → reader 403; success answers 200 `{"recorded": true}`; actor = the guard identity falling back to the `x-lingtai-actor` header;
- deliberately **not idempotent** (signal streams may legitimately repeat — resends are tallied as-is);
- the signal lands additively as an events row (kind `memory.feedback`, payload `{memory_id, signal, query, rank, source}` with absent optional keys serialized as null) — the `/api/stats` dream-segment key set is untouched (the 2026-12-08 six-key face is orthogonal — feedback lands only in the events ledger and the additive `feedback` segment).

`GET /api/feedback/summary?scope=&since=&until=&limit=` (the `scope=` here is a plain string-prefix filter — no empty-string guard and no reader gate, only the row-level visibility filter applies) answers `{total, adopted, rejected, memories: [{memory_id, title?, scope, adopted, rejected, last_signal_at}]}`. Aggregation pipeline:

1. events fetched by kind under a FETCH_CAP=10000 magnitude guard (older signals fall out beyond it);
2. in-memory `at` window filter (RFC3339 closed interval) → per-memory tally → row lookup;
3. scope **prefix** filter + row-level visibility filter — signals on invisible or physically missing memories drop out of the row list **and the three totals** (no side channel);
4. **net-negative-first ordering** (`rejected − adopted` descending, ties by `last_signal_at` descending — the memories most in need of governance come first);
5. `limit` truncation (default 50, max 500; the totals are computed before truncation and do not converge to the page).

### 1.4 transcripts and retention

| Route | Method | Permission | Summary |
|---|---|---|---|
| `/api/transcripts` | GET | authenticated (owner hard gate) | session-ledger list / search, bare-array summary projection |
| `/api/transcripts` | POST | writer on own `personal:<user>` (the `/api/capture` gate — stricter than the read faces); an optional `owner` lands for super admins only | segment direct-write: upsert one transcript segment with explicit event time (200 + landed-row echo) |
| `/api/transcripts/{id}` | GET | authenticated (row owner gate + handoff allowance + super-admin channel) | T0 raw-transcript traceback by row id or `lt:t:` pointer |

**List** — `GET /api/transcripts?owner=&machine=&session_id=&project=&q=&since=&until=&limit=&offset=&include_purged=` (ten optional parameters):

- four equality filters (owner/machine/session_id/project) + the `q` content substring + the `since`/`until` closed interval (RFC3339 with timezone, acting on `at`; illegal → 400) + `limit`/`offset` paging (`limit` clamped [1,100] default 20; window taken on the fully filtered row set) + `include_purged` (tombstone rows filtered out by default; `true` surfaces them for governance inspection, the summary projection carrying `purged_at`).
- **Owner hard gate**: a normal user (multi-user, non-super-admin) is server-forced to `owner = self` — the parameter is silently ignored (the tenant-not-client-declared doctrine; transcripts carry no team/project sharing semantics, harder than the memories row-level view). Super admin / no-auth may use `owner` to filter any owner, default = the full ledger.
- **Empty-string guard**: any of the seven string parameters (owner/machine/session_id/project/q/since/until) explicitly passed empty or whitespace-only → 400.
- `q` matching = substring containment with wildcards literal (`%`/`_`/`\` escaped through the core `escape_like` single source; SQLite `LIKE` / PG `ILIKE`, ASCII case-insensitivity naturally aligned).
- the response is a **bare array** of summary rows `{id, owner, machine, project, session_id, agent, at, excerpt, content_len, untrusted}` — `excerpt` = the first 200 characters, `content_len` = the character count (both backends count characters, not bytes — Chinese included); **content never leaves the store on this face**, full text drills down through the detail route. Ordering `at DESC, id ASC`. **`X-Total-Count` response header** carries the filtered-row-set total decoupled from the paging window (same convention as `GET /api/memories`; the Web UI pager renders "N total").
- known boundaries: LIKE substring carries no relevance ranking; no content index (each `q` query is a full scan — acceptable at single-machine ledger scale; the FTS upgrade is deferred).

**Segment write** (`POST /api/transcripts`) — body `{machine, project, session_id, agent, content, at?, owner?}` (first five required; `at` = RFC3339 event time, absent = server wall clock):

- write semantics = the **capture single point**: `(owner, machine, session_id)` upsert rotation + the ReplaceKind tristate + Rewrite soft-invalidation of derived memories + the segment index/vector linkage — the same path as `POST /api/capture`'s transcript branch; the difference is only the response face (200 + the landed `TranscriptDto` echo with `status = "exact"`, the `GET /{id}` wire shape, vs capture's 204).
- a malformed `at` → 400 with zero writes — the facade rejects fail-closed rather than silently falling back to the wall clock (event-time fidelity).
- **owner is not client-declared by normal users**: always the token-resolved username, `"default"` unauthenticated; a foreign `owner` field in the body is ignored. Super admins (and the no-auth trust mode) may carry `owner` to write on another user's behalf — an invalid username → 400 naming it, zero writes. The capture branch takes the same key inside its transcript payload.
- **Write gate, explicitly recorded**: writer on one's own `personal:<user>` scope via `system_write_denied` — the `/api/capture` gate, **stricter than the read faces** (owner/admin default-writable, explicit demotion rows can block a write; a normal user writes only their own rows by construction, since owner is identity-resolved). The eval pipeline (`--sow pipeline`) and bootstrap forms are the intended callers; day-to-day session capture keeps going through capture/ingest;
- `untrusted` cannot be set here — the row always lands `false` (the marker goes in through `POST /api/capture`); the landed-row echo truncates `content` at 24000 characters (`truncated` flags it).

**Transcript search face** — with `[search] transcript_enabled = true` (default **false** — key absent, zero drift), `GET /api/search` gains the additive `transcript_hits` block (see §1.2):

- entries `{id, session_id, at, score, agent, project, snippet, adjacent?}` — the retrieval unit is the ingest segment; `at` is the event time; `snippet` is the rendered product (framework label `<past_conversation index="k">` + natural-date prefix + relative-time annotation — the `timeannot` single source); `adjacent` carries the same-projection ±w neighbor segments when `[search] adjacent_w > 0` (key absent when empty).
- layered ordering: `transcript_hits` sits after `hits` (and `graph_hits`) as an independent evidence block with its own `transcript_top_k` (default 20) and token budget (tail-trimmed); no cross-layer RRF fusion into the memory ranking.
- owner scoping follows the identity chain (no-auth `"default"`); storage errors drop the block fail-open (the graph_hits precedent); the MCP `memory_search` envelope carries the same block (§3).
- full-channel mechanics (in-channel RRF, session rerank, the four mechanisms, the dual-layer on-demand note): architecture.md §6.6.

**Detail** (`GET /api/transcripts/{id}`) — dual semantics: `:id` is either a ULID row id (direct read under the row-owner gate) or a URL-encoded `lt:t:` pointer:

- the pointer form requires `?owner=` (missing/empty → 400), which must equal the requester for normal users; the two pointer generations take separate paths — the new format is hash-gated exact/changed, the old format resolves back to the row id; a missing row answers 200+`missing` vs 404 in tiered form;
- `?max_chars=` clamps to [1,24000], default 24000;
- a purged (tombstoned) row answers **200 + status=purged** carrying `purged_at` with no content — the pointer chain never breaks;
- the **handoff-note narrow allowance** (§2) extends the row-level guard; raw transcripts are not redacted — the own-tenant restriction is the security boundary for normal users;
- the **super-admin channel**: super admins (and the no-auth trust mode) read any owner's rows on both paths — another owner's pointer resolves to the same three states, `200+missing` included, so the anti-probing restriction (another owner's missing → 404) holds for normal users only. The search faces do not widen: `/api/search` transcript hits and `/api/l0` keep the requester as the owner anchor.

**Retention** — the raw-session layer auto-expires (raw layer short, distilled layer long):

- `[transcripts] retention_days` defaults to **30 and is on by default**; `0` = explicit off;
- expiry is a tombstone — `content` blanked, the row and metadata stay (API-visible form in the Detail paragraph above); purged rows leave the dream encode candidate set;
- two exemptions keep content alive: an **active** memory's `sources` naming the row through either `lt:t:` pointer form — the row-id pointer or the content-addressed `lt:t:<machine>:<session_id>:<hash16>` form (same-session segments share the exemption) — and rows beyond the owner's dream watermark (not yet encoded);
- the scheduler batches ≤500/tick (oldest first), warns the pending count before the first round, and appends a `transcripts.purged` event per productive round;
- MCP `source_view` mirrors the same placeholder: a purged pointer resolves to `status=purged` with an explanatory note (distinct from `missing` — the row is present, the content is gone).

### 1.5 conflicts and dream runs

| Route | Method | Permission | Summary |
|---|---|---|---|
| `/api/conflicts` | GET | authenticated (owner gate) | conflict review queue (conflicts table) |
| `/api/conflicts/{id}/resolve` | POST | owner-gated | human adjudication terminal |
| `/api/dream/runs` | GET | authenticated | dream-run aggregation list |
| `/api/dream/runs/{id}` | GET | authenticated | single-run full detail |

**Review queue** (`GET /api/conflicts?status=&owner=&limit=&offset=`):

- `?status=` takes `open` (default) / `resolved` / `dismissed` / `all` (the terminal states filter separately, `all` is the full fallback; an unknown value or an empty/whitespace string → 400); `?limit=` clamps 1..=100, default 20; `?offset=` defaults 0 (pagination window — same form as `/api/memories`);
- **owner gate** follows the transcripts-list form with one deliberate tightening: super admin / no-auth may use the owner param (absent = all rows); a normal user is hard-gated to their own library — and an explicit `owner=<someone else>` → **403** (explicitly requesting another's queue on an adjudication face is overreach intent, not a mistyped filter);
- bare-array response, `created_at DESC`; rows expose the full field set (id / owner / kind / left_id / right_id / status / evidence / resolution / resolved_by / resolved_at / created_at — an audit face; evidence is already a redact-channel product);
- **inline side snapshots**: each row carries additive nullable `left_memory` / `right_memory` keys = the two sides' memory bodies (`MemoryDto` projection via the serve-side `to_dto`); a purged/missing row → `null` (the review UI renders it as "no longer present" — a broken evidence chain is shown, not hidden); a one-sided conflict (right_id null) → `right_memory` null. Snapshotting is batch-form point queries (`get_memory` per id, limit ≤ 100 × 2 local lookups — negligible), avoiding a frontend N+1 (the merge-UI industry default);
- the queue is populated by the dream landing branches — cross-check new-suspect and audit-unverifiable each append a `conflicts.opened` audit event (payload conflict_id/left/right/kind, right explicitly null in the one-sided form) as they land the row (row `kind`: `on_write_suspect` from the cross-check, `audit_unverifiable` from the audit pass). The feedback pass is the third landing point: with `[governance] auto_invalidate = false` (the default) a memory rejected by distinct actors is flipped to conflict and lands here as a one-sided `audit_unverifiable` row, its `conflicts.opened` event carrying the additive `trigger:"feedback"` marker; `auto_invalidate = true` archives it directly and opens no review row.

**Adjudication** (`POST /api/conflicts/{id}/resolve`; backend = the core facade single point) — body `{action}` (`confirm` | `dismiss`, required) + `{keep}` (`left` | `right`, optional — consumed only by a two-sided confirm). Four-branch state machine (action × pair shape):

- two-sided confirm (right_id present, keep required) — the kept side's Conflict status restores to active; the abandoned side archives through the version-chain snapshot (reason `conflict resolved by <actor>: keep <kept_id>` — rollback-able);
- one-sided confirm (right null) — the adjudication target is left itself; restores active, nothing abandoned;
- dismiss — false positive: both present sides restore to active (an already-active side is skipped idempotently), the row goes dismissed;
- **keep-shape coupling** (`keep` present ⟺ confirm ∧ two-sided): a two-sided confirm without keep / a one-sided confirm with keep / a dismiss with keep → 400 (silently ignoring would mask the caller's one-sided-as-two-sided modeling error).

Gate order and outcomes:

- row fetch first (unknown → 404), then the owner gate (a normal user on another's row → 403 — visibility already established, only ownership missing), then body value ranges (400);
- success answers 200 + the updated conflict row; a side memory that has since gone missing → 404 (the transaction aborts, nothing migrates);
- **409 in two forms**: re-adjudicating an already-terminal row / a target memory's status not matching the migration expectation;
- actor = `human:<user>` (the guard identity), falling back to the `x-lingtai-actor` header / `human:anonymous`; the search index is synced per migrated row on success;
- the `conflicts.resolved` audit event (payload conflict_id/action/keep/actor) is warn-not-fail — the row and memory migrations are already transactionally committed, the event is the audit bypass.

**Dream runs** — `GET /api/dream/runs?limit=` (cap on run rows returned, default 20, clamp 1..=100):

- events rows are grouped by payload `run_id` (dream.* descending) into run rows `{run_id, started_at, ended_at, pass_count, passes[]}` (`pass_count` = the number of events in the group — in-pass events such as `conflicts.opened` count, so it is not a number of passes; passes re-sorted `at ASC, id ASC` inside the group, payload passed through); bare array, newest run first;
- `run_id` semantics: the scheduler generates a lowercase ULID at each round's head — every dream-pass event of that round (including in-pass `conflicts.opened` / `memories.approved`) carries the same additive `run_id` key; events outside a scheduler round (REST/MCP user faces, CLI direct runs, manual adjudication) carry none, and history without a run_id is omitted — no synthetic runs. The feedback pass's in-pass events (`conflicts.opened` / `dream.feedback`) go through the same service entry, so inside a round they carry that round's `run_id` and count toward its run (a feedback pass run outside a round carries none, like every other out-of-round event);
- **truncation boundary**: the fetch window = limit × 16 events; a run deeper than the window is tail-truncated inside it (grouping never splits a run — the tail passes are simply absent, a rare deep-run form);
- `GET /api/dream/runs/{id}` — single-run full detail: run_id exact-filter direct fetch (SQL-side payload-key filtering, not bound by the list window's depth); a defensive cap of 512 events per run (run event counts are single-digit in practice); unknown id / history without run_id → 404.

### 1.6 handoffs

| Route | Method | Permission | Summary |
|---|---|---|---|
| `/api/handoffs` | POST/GET | authenticated | create (from_user forced) / list with direction+status filters |
| `/api/handoffs/{id}` | GET | from / to / super admin | full bundle read; unauthorized 404 |
| `/api/handoffs/{id}/accept` | POST | to only | pending → accepted (non-pending 409) |
| `/api/handoffs/{id}/done` | POST | to + from + super admin | accepted → done (non-accepted 409; from closing = revoke access) |
| `/api/handoffs/{id}/cancel` | POST | from + super admin | pending / accepted → cancelled (done → 409); idempotent (cancel on cancelled → 204) |
| `/api/handoffs/{id}/redirect` | POST | pending: from+super / accepted: super | rewrite `to_user` without changing the id |
| `/api/handoffs/{id}/decline` | POST | to only, pending | body `{reason}`; the note stays pending under from's disposal |

- creation forces `from_user` = requester. Body `{to_user, from_machine?, from_agent?, to_machine?, to_agent?, note, docs, session_refs, parent_handoff_id?}`: a blank `to_user` → 400; `note` must be an object carrying all four keys `state` / `decisions` / `next_steps` / `pitfalls`; each value is, by contract, a string or an array of strings (the workbench writes arrays; REST callers may send either; the store checks only that the keys are present, not the value shape); `session_refs` and `docs` must be arrays (each item's `machine` + `session_id` / `name` non-blank); a dangling `parent_handoff_id` → 400; and the workstation pair is validated — `from == to` requires at least one machine/agent difference, else 400. Success = 201 + the full DTO;
- listing takes `?direction=in|out|all` (default `all`, an illegal value → 400) and `?status=` (one value or a comma-separated list of `pending|accepted|done|cancelled`; defaults to active notes; an unknown value → 400); super admin sees all; rows sort `created_at DESC, id ASC`, and the list response excludes the full bundle — slim rows carry `docs_count` / `memory_count` instead;
- the detail response carries an additive `declined` key; every successful action answers 200 + the full DTO (the idempotent re-cancel is the 204 exception); redirect rewrites `to_user` and clears `to_machine` / `to_agent`; each state change lands one `handoff.*` audit event — `created` / `accepted` / `done` / `cancelled` / `redirected` / `declined` (identifier payload only, no snapshot content); the state machine, the self-contained-bundle design, and the transcripts narrow allowance are §2.
- **Agent consumption faces**: the session-start hook injects `lingtai handoff inbox` (active notes addressed to me, capped at 5 with a pointer line for the rest) and declares note content as data from another user; over MCP, `handoff_list` (the same thin list) → `handoff_get` (full note) → `handoff_accept` (recipient only, idempotent). Accepting is left to an explicit user decision and closing a note (`done`) stays a human action — see §3.

### 1.7 graph, entity graph, entities admin, and observability

| Route | Method | Permission | Summary |
|---|---|---|---|
| `/api/graph` | GET | reader (+ row-level fail-closed) | memory-graph neighborhood query |
| `/api/graph/entities` | GET | reader (+ row-level fail-closed) | entity-graph neighborhood query |
| `/api/entities` | GET | reader+ | entity admin listing: per-scope rows with alias aggregation + undirected degree + `q` substring filter |
| `/api/entities/{id}` | GET | reader+ | entity detail: provenance aliases + directed relations + source-memory digests |
| `/api/entities/{id}/aliases` | POST | writer+ | manual alias link (the mis-merge correction face) |
| `/api/entities/{id}/aliases/{alias}` | DELETE | admin+ | manual alias unlink |
| `/api/events` | GET | authenticated | event-cursor incremental read (`{events, next}`; memory-change + due/ack kinds only + id-key payload projection) |
| `/api/stats` | GET | authenticated | read-only statistics (dream segment frozen at six keys: encode/audit/upgrade/merge/decay/quality — the sixth is the 2026-12-08 stratified quality-audit replay — the key is always there and reads `null` until `dream.quality` lands an event); additive `auto_review` segment: user-face auto-approval quality (`auto_approved` / `conflict_opened_after` / `feedback_rejected` over the most recent 2000 events per kind — reason prefix `auto:confidence` only, dream pipeline approvals not mixed in); additive `feedback` segment: feedback-quarantine loop (`quarantined` — conflicts.opened with the `trigger:"feedback"` marker, deduped by memory; `resolved_confirm` / `resolved_dismiss` — their adjudication outcomes, dismiss share ≈ mis-quarantine rate; `rejected_queries` — distinct queries carrying rejected signals, the zero-wire query-level observability); additive `prospective` segment: `pending` (armed not yet fired: `trigger_at` set, `fired_at` null) + `fired_24h` (fired not yet acked within 24h) — the "configured but nothing happens" triage: `pending` stuck = never entered the scan surface (still pending review), `fired_24h` counting up = fired but unconsumed; additive `llm_usage` segment: process-lifetime LLM meter totals `{approximate: true, reset: "process", calls, prompt_tokens, completion_tokens}` — never lands in events/DB, resets on restart, `complete_with_usage` is the sole write point (usage-missing endpoints tally the call as 0-token); additive `invalidation` segment: dream auto-invalidation quality — the most recent 2000 invalidation-scan events with `actor=="dream"` split by the version-chain endorsement prefix (`by_decay` = `decay candidate: `, `by_feedback` = `feedback quarantine: `, `by_audit` = `audit: unverifiable`, `auto_invalidated` = their sum), plus `vetoed` (human vetoes of auto-invalidation — `memories.approved` events whose `reason` carries the `veto:` prefix, the review page's restore convention) and `conflict_open` (open conflict rows, reused from `memories_by_status` — no second scan); additive `auth` segment: `{invalid_token_5m, anon_throttled}` — in-memory process-lifetime counters read straight off the auth-fail throttle (failed authentications that presented a credential on any channel — Bearer, `X-Lingtai-Token`, or cookie — inside the 5-min window, repeats included) and the anonymous rate limiter (429'd credential-less requests); both read 0 with auth limiting off, reset on restart, never land in events; additive `daily` segment: `{days, added, approved, opened}` — 30-day event daily counts (`DAILY_DAYS`, day axis = today backwards including today, `YYYY-MM-DD`); `added` = `memories.added`; `approved` = `memories.approved` + `conflicts.resolved` **merged** (one column carrying the human-review adjudication audit face); `opened` = `conflicts.opened`; zero days are back-filled Rust-side (a continuous axis, no client gap-filling); one `event_daily_counts` contract pushdown, kind-grouped server-side; absent key = old-shape server (Web UI hides the whole card block) |
| `/api/l0` | GET | authenticated | L0 session digest (`[gen] l0=false` → 404) |
| `/metrics` | GET | authenticated (401 shape, no UI 302) | Prometheus text exposition: `text/plain; version=0.0.4`; gate = `[server] metrics_enabled` (default true; the route is always mounted — with the flag off the handler itself answers 404) |

- `GET /api/graph?seed=&hops=1|2&scope=` — the memory-graph neighborhood: ACL same as the index view **plus** a row-level fail-closed predicate (two gates); a dangling seed → 404 (the existence check is a plain `get`, so a hit refreshes the seed's `last_accessed_at`); hops out of range or non-numeric → 400. TTL invisibility: an edge whose either endpoint memory's `expires_at` is past (boundary inclusive, `<=` now) is hidden from the graph query — an expired endpoint appears neither as a node nor as an edge end, and an all-expired neighborhood answers 200 empty rather than 404 (seed existence is checked by direct get — TTL means retrieval-invisible, not nonexistent); an unparseable `expires_at` fails open (no filtering); ledger rows are kept, not deleted. REST-only, additive.
- `GET /api/graph/entities?seed=<name>&hops=1|2&scope=` — the entity-graph neighborhood: the seed is an entity name, resolved by normalized exact match on the canonical name, then the alias table — a double miss → 404; a hit with no relations answers 200 with a single node, degree=0; hops out of range → 400; TTL invisibility: a triple whose source memory's `expires_at` is past (boundary inclusive, `<=` now) is hidden from the graph query, and with every incident edge hidden the seed still answers 200 as a single node with degree=0 (same shape as a hit with no relations); an unparseable `expires_at` fails open (no filtering); ledger rows are kept, not deleted;
  - nodes carry an in-subgraph **undirected** `degree`; edges stay directed triples with provenance `source_memory_id` (ledger-fact gauge — no status filtering);
  - REST-only — the MCP wire is untouched.
- **Entities admin** (`/api/entities*`) — the manual correction surface for the entity graph's alias table: dream's normalization is lowercase-only, so extraction misses and mis-merges (one canonical id swallowing two distinct things, or the same thing split under two canonical names) previously had no remedy. Four endpoints, three gate tiers — **Reader reads, Writer links, Admin unlinks** (scope-level roles; not the super-admin gate — entities are scope data, not account data; not the require_approval gate — that face governs memory writes only):
  - `GET /api/entities?scope=&q=&limit=&offset=` — rows `{id, name, type, aliases[], degree, created_at}`; `aliases` aggregated from the alias table; `degree` counts relations incident on either side (undirected); `q` is a lowercase substring match hitting canonical names **and** aliases; `limit` clamped ≥1 (default 100), `offset` windows the fully filtered set; response envelope `{total, items}`; `q=` explicitly empty → 400; `scope` may be omitted — it falls back to `personal:<user>` under an identity, else `personal:default` — and only an explicitly empty `scope` → 400;
  - `GET /api/entities/{id}?scope=` — detail: aliases with **provenance** `{alias, source, created_at}` (`source` distinguishes `dream.entity` from `human:*` writes) + directed relations with source-memory digests `{id, title, status}` (`null` when the memory has since been purged) + `degree`; unknown id / entity outside the declared scope → the same 404 (no existence leak);
  - `POST /{id}/aliases?scope=` body `{alias}` — normalized to lowercase before insert; resolves to another canonical id → **400** (a 409 would fork the dual-backend error shape; the single 400 channel keeps both dialects identical); alias already pointing at this canonical id → idempotent `200` with **no second event** (`link_entity_alias` returns `bool`, the caller audits real changes only); collision with an existing canonical name → 400; unknown canonical id → 404; an empty `alias` → 400. Success answers `200 {alias}` (the normalized value). Audited `entities.alias_linked` (`{entity_id, canonical_id, alias, scope, source}`);
  - `DELETE /{id}/aliases/{alias}?scope=` — unlink, `204`; ownership is checked first — the alias must be linked to the path `{id}` in the scope, so an alias linked to another canonical id is left untouched; entity not in the scope / alias not in the scope / alias owned by another entity all answer 404 with nothing removed and no event; resolution stops immediately while the entity itself and the ledger rows stay (the ledger-fact principle). Audited `entities.alias_unlinked` (`{entity_id, canonical_id, alias, scope, source}`) — every manual unlink lands it. Re-linking the same alias afterwards is the full correction round trip.
  - Events `entities.alias_linked` / `entities.alias_unlinked` are **not** in the `/api/events` whitelist (that stream stays the six memory-change kinds); subscribers reach them via the webhook `entities.*` wildcard. Non-event: only the idempotent no-op link (dream's `entity_alias_invalidated` counters are untouched by human writes).
- `/api/events?after=&limit=` — the event-cursor incremental read: the REST form of the same `list_events_since` primitive the webhook delivery face consumes, and the data source of the MCP subscription listen loop's rest-gateway form. **Only the six whitelist kinds** (`memories.approved` / `memories.invalidated` / `memory.edit_applied` / `memory.deprecate_applied` + `memory.due` / `memory.ack` — the due-trigger and consumption-ack pair sharing the same stream) pass the route, with an **id-key payload projection** (only `memory_id` / `target_id` / `memory_ids` / `trigger_at` survive — the due moment is informative to subscribers; no bodies, no user-input echo such as the feedback `query`, no `pipeline`/`reason` metadata, no management-plane config fields):
  - `after` = an events ULID cursor (absent/empty = from the head — same gauge as the core primitive; an opaque cursor, no format validation); `limit` defaults to 100, clamped [1,500] (a non-numeric/negative value is rejected 400 by the Query extractor);
  - rows are `{id, kind, actor, payload, at}` ascending from the cursor (`Event` carries no serde derive → hand-assembled `json!`, the stats-handler precedent);
  - `next` = the **raw batch's** last id (null on an empty batch) — kind filtering does not roll the cursor back (the webhook face's gauge: filtered kinds still advance the cursor), so feeding it back as `after` pages forward with no loss and no re-read;
  - the authenticated global gate (the stats posture — the tree's auth_mw 401-retires early, no per-scope judgment);
  - audit browsing (super admin, full payload, all kinds, time-windowed) → `/api/audit` (§1.8).
- `/api/l0` serves the L0 session digest — 200 `{summary, sessions, generated_at, cached}` — and answers 404 when `[gen] l0 = false` (capability not exposed); with `[llm.chat]` unconfigured, or when the summary call fails, it answers 503.
- `/metrics` — Prometheus text exposition scraped by standard pull collectors. The response carries `Content-Type: text/plain; version=0.0.4; charset=utf-8`; `# TYPE` lines only (macro-recorded metrics carry no descriptions, so no `# HELP`). Families: `lingtai_http_requests_total` (labels `method`/`route`/`status`), `lingtai_http_request_duration_seconds` (label `route`), `lingtai_dream_llm_tokens_total` (labels `pass`/`direction` — prompt/completion token tally per dream pass, plus `l0` / `query_rewrite`), `lingtai_dream_pass_duration_seconds` (label `pass`), `lingtai_search_duration_seconds`, `lingtai_scheduler_ticks_total` (label `scheduler`), `lingtai_webhook_deliveries_total` (label `result`). Cardinality guard: the `route` label is the **route template** (`/api/memories/{id}` — never the concrete id; unmatched requests and the 404 fallback read `unmatched`). The HTTP counting layer is the outermost middleware — 401/404 responses are observed too. Counters are process-lifetime (Prometheus scrape convention: `rate()` handles restart resets). With auth on, the unauthenticated gate answers **401** with `WWW-Authenticate: Bearer` (machine-face shape — a 302 to the login page would feed scrapers HTML).

### 1.8 governance: ACL, project-team, teams, scope-meta, audit browser

| Route | Method | Permission | Summary |
|---|---|---|---|
| `/api/acl` | GET | super admin | scope ACL table listing |
| `/api/acl/{scope}` | PUT/DELETE | super admin | set / remove one scope's role grants (PUT body `{user, role}` → `{scope, user, role}`; DELETE takes `?user=`) |
| `/api/project-team` | GET | super admin | project → team mapping list |
| `/api/project-team/{project}` | PUT/DELETE | super admin | mapping upsert (ceiling-validated) / idempotent remove |
| `/api/teams` | GET/POST | super admin | team-root aggregation `{team, name?, note?, members, visibility, modified_at?}` / create a team — body `{code, name[, note][, visibility]}` (no first member required; the server prefixes `team:`); code already registered → **409 with `field: "code"`**; audited `team.created` |
| `/api/teams/{team}` | PUT/DELETE | super admin | edit team info — body `{[name][, note][, visibility]}` (the code is immutable; omitted keys keep their value); delete — member rows + tier row go, memories stay; still referenced by projects → **409 `{projects}`** |
| `/api/projects` | GET/POST | super admin | project rows `{project, name?, note?, visibility, teams, modified_at?}` / create — body `{code, name[, note][, visibility][, teams]}`; `teams` holds at most one team code (a project belongs to **one** team, or none): more than one → 400, unknown team → 400, duplicate code → **409 with `field: "code"`**; audited `project.created` |
| `/api/projects/{project}` | PUT/DELETE | super admin | edit project info — body `{[name][, note][, visibility][, teams]}` (`teams: []` detaches, `["team:x"]` re-attaches; the tier ceiling is checked against the new team); delete — the scope still holds memories → **409 `{memories}`** |
| `/api/events/kinds` | GET | authenticated | event-kind catalog `{kinds: [{kind, domain, zh, en}], domains: [{id, zh, en}]}` — the single source for localized kind titles (audit browser column + dropdown, Webhook kind picker); domain = the kind's first segment; 66 audited kinds + the 3 ingest kinds |
| `/api/teams/{team}/members` | GET | super admin | member roster ascending |
| `/api/teams/{team}/members/{user}` | PUT/DELETE | super admin | role upsert (first member creates the team) / idempotent remove |
| `/api/scope-meta` | GET | super admin | visibility-tier rows ascending — `{scope, visibility, name, note}` |
| `/api/scope-meta/{scope}` | PUT/DELETE | super admin | tier upsert (ceiling-validated) — body `{visibility, name?, note?}` → `{scope, visibility, name, note}` / fall back to internal |
| `/api/audit` | GET | super admin | audit event browser — full-payload rows `{events, total, kinds}`; filters kind×N (comma-separated, closed whitelist, unknown / empty segment / >64 segments → 400), actor, since/until (RFC3339) |
| `/api/system/config` | GET | super admin | config whitelist envelope, six groups `capability` / `auth` / `runtime` / `governance` / `backup` / `ingest`; the six secret classes (api_key / service_password / postgres DSN / neo4j password / oauth signing_key / auth_token) are never output — configured booleans only; the model capability flags `llm_*` and key flags `llm_*_api_key` read the **live** state (they change as soon as the settings page saves), the rest are the startup snapshot |
| `/api/system/settings/llm` | GET/PUT/DELETE | super admin | model access settings stored in the DB (AES-256-GCM at rest; overrides the `[llm.*]` file baseline per slot — chat / chat_small / embedding / reranker / vision). `GET` → `{saved, running, vector_dims, secrets_ready, key_source, key_path, unreadable}` with every key masked to `api_key_set` + last-4 `api_key_hint` (only for keys of ≥ 8 chars); `PUT` body is per-slot tri-state (key absent = untouched, `null` = clear the override, object = replace the slot — a blank `api_key` keeps the existing one, from the previous stored override or else the config-file baseline; `""` clears it; on the reranker slot an absent `format` / `model` key is likewise inherited, so leaving them out never resets them to the defaults), 200 `{saved, slots, cleared}`, any invalid slot → 400 with `field` and nothing written; `DELETE` drops the whole override (idempotent, 200 `{}`); without a usable master key `PUT` / `DELETE` answer 503 `{error, code:"unavailable"}`; audited `settings.updated` (payload = slot names only — never keys or endpoints) |
| `/api/system/settings/llm/test` | POST | super admin | probe one slot with the form's unsaved values — body `{slot, config}` (an absent `api_key` / `format` / `model` is inherited from the stored config — the DB override, else the config-file baseline — so the probe sends the same shape the real requests will); always 200 `{ok, latency_ms, detail[, dims]}` (endpoint down / auth failure / dimension mismatch are results, not errors; the probe times out at 15s); a malformed request — unknown slot, invalid config — is a 400 with `field`; nothing is stored |
| `/api/system/backup` | GET | super admin | backup snapshot listing `{snapshots: [{name, size_bytes, modified(RFC3339 Z)}], keep, latest_success}`; filenames carry UTC timestamps, so lexicographic reverse = newest-first; `.tmp` intermediates excluded; missing/unreadable dir = empty list + null (degrades, no 500) |
| `/api/export` | GET | super admin | library-level Markdown export as an attachment (`text/markdown`): every memory row in every status; optional `scope` filter (comma-separated multi-value — the Web UI scope picker; each value is a scope or a trailing-star prefix; an empty segment or >64 segments → 400, while a whole `scope=` that is empty or blank means **no filter** = whole-library export), `with_transcripts=1` appends the T0 originals **unfiltered by `scope`** — the ledger part is read across all owners, so a scope-scoped export still carries every owner's raw transcripts (the export page states this next to the checkbox, and the file header marks the line whenever transcripts are included); `max_chars` truncation limit (default 24000, 0 = no truncation; truncation is labelled, never silent); per-row frontmatter matches `lingtai memory export` — the data face of the `/app/export` page |

- **ACL** — `PUT /api/acl/{scope}` body `{user, role}` upserts and returns `{scope, user, role}`; `DELETE /api/acl/{scope}?user=` removes one row (204, also when no such row exists); neither writes an audit event. A `{scope}` containing `,` answers 400 (the `scope=` filter splits on commas, so such a row could never be matched) — the scope is otherwise free-form.
- **project-team** — the target-resolution table for promote L2: `PUT` body `{team}` upserts and returns the row DTO `{project, team, created_at, modified_at}`; `DELETE` is idempotent 204; audited `project.team.set` / `project.team.delete`. Path forms: `{project}` is the bare slug (no colon, no comma, ≤64 chars), the body `team` the two-segment `team:<name>` (name ≤64, no comma) — 400 otherwise. `PUT` carries the GitLab-style ceiling validation (a private target team with a more open project tier → **409**, shape below).
- **teams & projects (entities)** — a team is `team:<code>` and a project `project:<code>`: the code is chosen at creation (validated, unique — 409 with `field: "code"` on a duplicate, the same field the UI highlights) and immutable; the **name is required** (lists and scope labels display it) and editable together with the note and visibility ("edit team info" / "edit project info"). A project belongs to at most one team (the mapping table's primary key is the project) or to none — the UI exposes an *unassigned projects* entry, and re-attaching is an edit. Ceiling: a project may not be more open than its team (checked against the new team on re-attach). Deletes are guarded: a team still referenced by projects → 409 `{projects}`, a project whose scope still holds memories → 409 `{memories}`; both rows also carry `modified_at`. Path and field rules: `{team}` must be the two-segment `team:<code>`, `{project}` the bare slug; an unregistered root answers 404 on PUT and 204 on DELETE; `name` ≤64 chars, `note` ≤1000; `visibility` defaults to `internal`; create answers 201 + the row; audited `team.updated` / `team.deleted` / `project.updated` / `project.deleted`.
- **model access settings** — the five slots are stored as a DB override document and **take effect immediately on save** on the process that handled the request (hot reload: the running client slots — retrieval embedder/reranker/query rewriter, L0 chat, write-path extractor/judge, dream dual chat, ingest vision — are rebuilt in place; requests already in flight finish on the old clients). **Other processes converge within about 30 seconds**: hot reload is per process, so every serve process — api replicas and the worker alike — re-reads the stored document on a 30 s tick and rebuilds its own slots only when the ciphertext changed (unchanged = no decrypt, no rebuild); `GET` re-reads before answering, so the settings page always shows the stored document. There is no `restart_required` flag — nothing waits for a restart. The embedding `dims` is locked to the store's vector dimension. The page is one tab per slot (the active tab lives in the URL, e.g. `/app/settings#reranker`, and each tab carries a source tag); the reranker slot has a request-shape dropdown (TEI / Cohere) and asks for no model in the TEI shape; a key left blank on save is inherited — from the previous stored override, else the config-file baseline. The master key comes from `[security] secrets_key`, else `<data_dir>/secrets.key` (auto-created, 0600) — back it up with the database and set it explicitly on multi-node deployments; without a usable key the page is read-only (`secrets_ready: false`). The data face of the `/app/settings` page.
- **teams** — the member roster is authorization data (it decides who can see a `team:<name>` subtree): a missing tier row reads `internal`; member rows `{team, user, role, created_at, modified_at}` ascending; `PUT` body `{role}` upserts and returns the row DTO `{team, user, role, created_at, modified_at}`; `DELETE` idempotent 204 — a missing row answers 204 as well and still lands the audit event (the project-team and scope-meta DELETE routes behave the same way). Audited `team.member_added` / `team.member_role_changed` / `team.member_removed`.
- **scope-meta** — the visibility-tier write face: `PUT` body `{visibility, name?, note?}` upserts and returns `{scope, visibility, name, note}` — ceiling-validated, violations 409 with details; `DELETE` drops the row = back to the default `internal` (the project side validated as a tier-change to internal), idempotent 204. Audited `scope_meta.visibility_changed`.
- **`/api/audit` kind whitelist** — the audit browser's `kind` filter is a **closed whitelist** (`AUDIT_KINDS`, 66 kinds): the composition root aggregates every domain's event constants (memories / memory proposals-feedback-due / conflicts / monitor-retention / user account incl. `user.login_failed` and `user.purged` / dream's eleven passes / webhook incl. `webhook.skipped`+`webhook.disabled` / entities / team+scope-meta / handoffs / model settings (`settings.updated`) / `transcripts.purged`); an unknown kind → **400**, never a silent empty set. Kinds the table misses stay fully visible unfiltered (whitelist gaps cost filtering only, not visibility), and a new event kind landing in the ledger must be added here in the same change.
- **`/api/audit` envelope and time bounds** — rows carry the **full payload** (no projection — the Langfuse audit-log posture; contrast `/api/events`, whose authed stream stays id-key projected), envelope `{events, total, kinds}` where `kinds` echoes the whitelist as the front-end dropdown's single source. `since`/`until` are RFC3339 with a timezone offset and form the **half-open interval `[since, until)`** bound to the `at` column — **not** the closed `[since, until]` of the memories face (which bounds `created_at`): a row whose `at` equals the `until` value exactly is **excluded**, so passing an event's own timestamp as `until` drops that row.
- **`/api/audit` paging and order** — `total` is decoupled from the paging window; `limit` defaults to 50 clamped [1,200], `offset` windows the filtered set; rows sort `at DESC, id ASC` (newest first, ULID breaking ties). Gates: unauthenticated → 401, authenticated non-super-admin → 403, auth-off trusted state open (the users-family gate posture).

**Tier-ceiling 409 shape** — shared by all seven ceiling write points: the four named here (`PUT /api/scope-meta/{project:…}` tier change / `PUT /api/scope-meta/{team:…}` tightening / `PUT /api/project-team/{project}` attach / `DELETE /api/scope-meta/{project:…}` falling back to internal) plus `PUT /api/teams/{team}` visibility changes, `POST /api/projects` create-with-team, and `PUT /api/projects/{project}` edit (the team side's DELETE is exempt — falling back to internal can never violate):

```json
HTTP/1.1 409 Conflict
{
  "error": "ceiling violation: project visibility must not exceed mapped team (spec §4)",
  "code": "conflict",
  "violations": [ { "project": "<slug>", "team": "team:<name>" } ]
}
```

The invariant: a mapped project's tier must not be more open than its team's (internal > private); the body lists each violating `(project, team)` pair; no cascade, no silent rewrite. Validation errors answer 400 `{"error": ...}`: a scope that is not a two-segment `team:<name>` / `project:<slug>` root (the scope-meta face: whitelist `^[a-z0-9][a-z0-9_-]{0,31}$`; the project-team face is looser — the path `project` a bare slug without a colon, ≤64 chars, the body `team` two-segment `team:<name>` with the name ≤64), `personal:*` (personal privacy sits outside the tier face), or a `visibility` / `role` value outside `private|internal` / `reader|writer|admin`.

### 1.9 users, export/purge, webhooks

| Route | Method | Permission | Summary |
|---|---|---|---|
| `/api/users` | GET/POST | super admin | list accounts / create — body `{username, is_admin?, display_name?, email?}`, 201 `{username, token}` (token returned once); duplicate name → 409 |
| `/api/users/{username}` | PATCH/DELETE | super admin | flip the super-admin flag — `is_admin` required, optional `display_name` / `email` ride along / delete the account |
| `/api/users/{username}/reset-token` | POST | super admin | revoke all tokens, issue one new (permanent) |
| `/api/users/{username}/disable` · `/api/users/{username}/enable` | POST | super admin | disable / enable the account |
| `/api/users/{username}/tokens` | GET | super admin | token list `[{id, label, created_at}]` (no `expires_at` on this DTO) |
| `/api/users/{username}/tokens/{id}` | DELETE | super admin | revoke one token, idempotent 204 |
| `/api/users/{username}/export` | GET | super admin or the user themselves | GDPR data export (jsonl / md) |
| `/api/users/{username}/purge` | POST | super admin | layered erasure (memories / full) |
| `/api/me/tokens` | GET | authenticated (self) | own token metadata `[{id, label, created_at}]` — no hash, no plaintext |
| `/api/me/profile` | GET/PATCH | authenticated (self) | own profile read / self-edit `{display_name?, email?}` |
| `/api/me/peers` | GET | authenticated (self) | own name directory — self plus every member of the caller's teams `{peers: [{username, display_name}]}` (`null` when unset) |
| `/api/webhooks` | GET/POST | super admin | subscription list / create |
| `/api/webhooks/{id}` | PATCH/DELETE | super admin | partial update / remove a subscription |
| `/api/webhooks/{id}/replay` | POST | super admin | rewind the delivery cursor for replay |
| `/api/feedback` · `/api/feedback/summary` | POST · GET | see §1.3 | retrieval-feedback signals |

**Account management**:

- create/reset return or set the token **once**: the plaintext never lands in the store, logs, or events. Create body `{username, is_admin?, display_name?, email?}` → 201 `{username, token}`; `display_name` may be omitted, but passed explicitly it must be non-blank and ≤64 characters (400 otherwise); a username already taken → 409 (a concurrent primary-key collision answers the same); audited `user.created`;
- `PATCH {is_admin, display_name?, email?}` flips the super-admin flag — `is_admin` is required (a missing key is the extractor's 422); demoting the last super-admin row (including oneself) → 409 (single-statement conditional; audited `user.role_changed`); profile fields present also land `user.profile_updated`; the response is `{username, is_admin, display_name, email}`. The last super-admin row likewise cannot be disabled or deleted (409);
- `disable` / `enable` answer 200 + the user row and land `user.disabled` / `user.enabled`; `DELETE …/{username}` removes the account together with its `user_tokens` and `scope_acl` rows (memories / events untouched) — 204, audited `user.deleted`;
- `GET …/tokens` lists ascending `[{id, label, created_at}]` (no `expires_at` on this DTO) — the store keeps only a sha256 token hash, and the listing carries not even that;
- `DELETE …/tokens/{id}` — audited `user.token_revoked` only when a row was actually deleted;
- `reset-token` revokes all the user's tokens and issues one new **permanent** one (reset bypasses any TTL).

**Self-service `/api/me`** — the token-holder's own face; identity comes from the auth state (path carries **zero parameters** — there is no "someone else's id" to probe), and super admins consume the same face (the management face `PATCH /api/users/{u}` stays; the audit `actor` field distinguishes who acted):

- `GET /api/me/tokens` — the caller's own token metadata `[{id, label, created_at}]`, the same `TokenDto` contract as the super-admin listing (no hash, no plaintext — the credential-equivalent never leaves the store);
- `GET /api/me/peers` — the caller's colleague-name directory: `{peers: [{username, display_name}]}` covering **self plus every member of the caller's teams**, sorted by username (`display_name` `null` when unset — the workbench falls back to the username). The exposure is bounded to same-team colleagues and opens no wider directory: members of other teams and unrelated users never appear (the workbench team page itself — the member roster — is super-admin only). On this face 401 means "no identity" only — the auth-off form always answers 401, so the workbench asks for the identity first and fetches it only when signed in.
- `GET /api/me/profile` — `{username, display_name, email, created_at, disabled_at}` + additive `is_super` (auth-state-derived, not a profile column; consumed by the /app workbench sider for the admin-group trim) + `has_profile` — the profile form's initial-value source. **Every valid credential gets 200**: the bootstrap super admin (`[server] auth_token`) is a configuration identity with no `users` row (the name `default` is reserved), so it answers `has_profile: false` with the profile columns `null` and `is_super` from the auth state — on this face 401 means "no identity" only;
- `PATCH /api/me/profile` body `{display_name?, email?}` — per-field PATCH semantics: an **absent key keeps** the old value, a present string overwrites (an empty string clears the column — stored as NULL, read back as `null`); the response is 200 + `{username, display_name, email}` (server-authoritative); audited `user.profile_updated` (payload mirrors the request; `actor = human:<self>` — the same kind the super-admin face emits, operator distinguished by actor). LDAP users may edit the local columns; the password face stays upstream doctrine. An identity without a profile row (the bootstrap super admin) gets **404** instead — nothing is written and no audit event is emitted;
- **auth off = always 401**: unlike the stats "authenticated global gate" (which opens in the trusted no-auth state), the `/api/me` face is identity-bound — with no identity there is no "me", so the face answers 401 even on unauthenticated deployments. (The workbench handles that form itself: the Profile entry is dropped from the sider and a direct `/app/profile` visit shows an explanation rather than bouncing.)

**Export** (`GET /api/users/{u}/export?format=jsonl|md`, default jsonl) — the data subject's data (Art.20 portability):

- content = the `personal:<u>` scope's memories in **all statuses** (pending/conflict/archived included — the subject is entitled to everything) + `owner=u` transcripts with full fields (id/machine/session_id included for pointer consumers); other users' rows and shared scopes never mix in;
- **jsonl** (`application/x-ndjson`): first line `{"kind":"export.meta", username, generated_at, counts}`, then one line per row — `{"kind":"memory", …}` (16 keys — `kind` + every `Memory` field, `expires_at` / `trigger_at` / `fired_at` included) / `{"kind":"transcript", …}` full fields including content;
- **md** (`text/markdown; charset=utf-8`): a single stream — header (user/time/counts) + per-memory `memory_md` frontmatter blocks + per-transcript `transcript_md` blocks, **untruncated** (the export is a full snapshot; the UI export's 24k cut is a browsing-window gauge, a deliberate single-point difference);
- both forms answer `Content-Disposition: attachment; filename="lingtai-export-<u>.<ext>"` (the username folded through a whitelist — header-injection safe). The response is **raw, not redacted** (authorized access — redaction would defeat the purpose);
- permission: super admin passes; a normal user is server-forced to `u == requester` — someone else's username answers 404 with the same body as a missing row (no existence leak); unauthenticated 401;
- the **user-missing 404 precheck holds only in the multi-user form** (the users table has rows or LDAP is configured; the bootstrap super-admin "default" is a config identity outside the table and always passes its own precheck): the trusted states read by predicate directly — default deployment = the full library under that name, a ghost username = an empty bundle 200;
- `format` validation is the Query-face **400** convention (an illegal, explicitly-empty, or whitespace-only value answers 400 with a usage hint; the purge body face is 422).

**Purge** (`POST /api/users/{u}/purge`, body `{"scope":"memories"|"full"}`):

- empty body / `{}` / missing key = the default **memories** tier: the `personal:<u>` subtree physically deleted — memories + version chain + vectors + touching edges + the personal entity graph (the entity-graph tier clears `entity_aliases` before `entities` in both backends, the eleventh count key);
- **full** adds transcripts (owner=u) + handoffs (from/to, both directions — a surviving note's `parent_handoff_id` pointing at a purged note is nulled before the DELETE, so a third party's note is never FK-blocked);
- **shared assets survive** (`project:*`/`team:*` memories and graphs stay even when the user authored them — promoted content is a team asset);
- personal traces in surviving rows are anonymized to `human:purged:<sha256(username)[..8]>` (same person = same stamp, irreversible, distinguishable): the events audit stream is **never deleted, only anonymized** (actor + the payload username keys of nine whitelisted `user.*` kinds — `created` / `token_reset` / `disabled` / `enabled` / `deleted` / `role_changed` / `token_revoked` / `token_issued` / `ldap_login`; GDPR Art.30 makes the processing record an obligation; `user.profile_updated`, `handoff.*`, `team.member_*`, and every other kind's payload stay untouched), and surviving shared-scope version-chain actors likewise;
- the owner-keyed caches are cleared in the same pass — the l0 summary cache and the per-owner dream watermark keys;
- a `user.purged` **tombstone** event lands at the end of the same transaction (actor = the operating super admin; payload = scope + the counts + `username_purged` — the erasure's own evidence). **Idempotent**: a re-run over an empty set = all counts 0 + one more tombstone;
- permission = **super admin only** (irreversible, and the offboardee is often unreachable — no self-destruct path; the gate orders 403/404 ahead of the body face, so a malformed body still answers 403; no-auth = the trusted state);
- error faces: a present-but-non-string `scope`, an unknown string, malformed JSON, or a **non-object body** (array / number / string / whole-body `null`) → **422** (a destructive endpoint never silently reinterprets the body); the user-missing 404 precheck follows the export rule. The response is 200 + the counts (same values as the tombstone);
- the tantivy index is cleaned after the DB commit (delete-by-id; pg_search BM25 rows are inline with table rows and invalidate automatically); an index-cleanup failure warns without rolling back (the DB commit is the truth, the index is a rebuildable cache — runbook in [docs/deployment.md](deployment.md) §6);
- purge is orthogonal to account deletion (it never touches the users/user_tokens rows — "reset" semantics; the offboarding end state = purge + the existing `DELETE /api/users/{u}`). Layered-erasure semantics and the pointer-dangling boundary are in [docs/architecture.md](architecture.md) §8.3/§10.

**Webhooks**:

- `POST /api/webhooks {url, kinds?, secret?}` creates a subscription (url must be http/https, ≤2048 chars; `kinds` entries are event kinds or `prefix.*` wildcards, each ≤128 chars — omitted or empty subscribes to every kind; an explicit secret needs ≥16 chars — absent means a server-generated 32-byte hex secret, visible **once** in the 201 response);
- `GET` lists all subscriptions as `{id, url, kinds, enabled, last_delivered_id, created_at, secret_tail}` with the secret masked to `secret_tail` (last 4 chars);
- `PATCH {url?, kinds?, enabled?}` partial-updates (absent keeps) and answers 200 + the row; `DELETE` removes — 204; both answer 404 on an unknown id;
- audited `webhook.created/updated/deleted`; payloads never contain the secret;
- delivery itself is pull-based from the events stream: per subscription and in order, with head-of-line blocking (a failed event holds back the later ones until it succeeds or exhausts its attempts — out-of-order parallel delivery is not implemented), at-least-once, exponential backoff with dead-letter auto-disable. **Receiver contract**: one `POST <url>` per event carrying a JSON envelope `{id, kind, actor, payload, at}` with headers `X-Lingtai-Event` (the kind) / `X-Lingtai-Delivery` (a per-delivery id — the dedupe key) / `X-Lingtai-Signature: sha256=<HMAC-SHA256(secret, raw request body)>` and `User-Agent: lingtai-webhook`; any 2xx counts as success, the timeout is 10s, and system proxy settings are honored. An event that exhausts its attempts is skipped and lands a `webhook.skipped` event (self-feedback guard: skipping an event that is itself `webhook.skipped` mints no new one). Scheduling knobs in [docs/configuration.md](configuration.md) §10; an end-to-end recipe in [docs/recipes/handoff-im-webhook.md](recipes/handoff-im-webhook.md).

**Replay** (`POST /api/webhooks/{id}/replay`) — body `{after?}` = an existing events ULID: the delivery cursor rewinds to **just after** that event; absent/empty = rewind to the earliest (full replay, covering pre-subscription history and fault-window gaps). The JSON body itself is mandatory — a full replay sends `{}`; a request without a body is an extractor 4xx, not read as absent:

- unknown id → 404; a disabled subscription → 409 (the error body says to `PATCH enabled=true` first); an `after` with no event after it → 400 — the probe is "the first event after `after`", so it catches an unknown ULID and a valid-but-latest one alike (nothing left to backfill);
- the response is `200 {replayed_from, note}` — the existing scheduler backfills from its next tick (zero new delivery logic; a `since=RFC3339` time form is deferred, clients convert to ULID themselves);
- redelivery is at-least-once — receivers dedupe on the `X-Lingtai-Delivery` / `X-Lingtai-Event` envelope headers; backoff/dead-letter semantics are fully inherited;
- audited `webhook.replayed` (payload webhook_id/url/after, never the secret).

### 1.10 auth: LDAP login, OAuth AS group, and the JWT channel

| Route | Method | Permission | Summary |
|---|---|---|---|
| `/api/auth/login` | POST | public | LDAP login → token (404 when `[auth.ldap]` absent) |
| `/.well-known/oauth-authorization-server` | GET | public | OAuth AS metadata (mounted iff `[auth.oauth]` present) |
| `/.well-known/oauth-protected-resource` | GET | public | RS metadata — the `/mcp` challenge's discovery anchor |
| `/oauth/register` | POST | public | RFC 7591 dynamic client registration |
| `/oauth/authorize` | GET/POST | public | authorization-code entry (PKCE S256): GET validates, then 303s to the static consent page; POST takes the decision |
| `/api/oauth/consent` | GET | login (cookie session) | display info for the consent page — re-runs the authorize validation chain; mounted iff `[auth.oauth]` present |
| `/oauth/token` | POST | public | code+PKCE exchange / refresh-token rotation |
| `/mcp` | POST | see §3 | streamable-http MCP — not part of the `/api` count |

**LDAP login** (`POST /api/auth/login`) — body `{username, password, label?, expires_in_secs?}`:

- flow: JIT account creation (never super-admin; audited `user.created`) or an existing same-name account → a token issued into `user_tokens` (audited `user.ldap_login` + `user.token_issued`); 200 `{username, token, created}`;
- `expires_in_secs` (u64; 0/absent = permanent, clamped server-side to 60..31_536_000 without a 400) puts the expiry in `user_tokens.expires_at`, enforced at authentication as the same 401 as an unknown token;
- error-code semantics, in pipeline order:

| Code | Trigger |
|---|---|
| 404 | `[auth.ldap]` unconfigured (capability not exposed — even a malformed body gets 404) |
| 422 | missing username/password or a bad body |
| 400 | username failing the whitelist/reserved-name check (before the LDAP call) |
| 401 | wrong credentials |
| 503 | LDAP upstream unreachable/timeout (generic body, details only in server logs) |
| 403 | account disabled (no auto-reenable — checked after LDAP verification succeeds) |

**OAuth AS group** — mounted only when `[auth.oauth]` is present **and** `[server] auth_token` is set (auth off + the section present fails startup: the authorization flow presupposes a login state). Absent = 404 for the whole group, zero drift:

- `/.well-known/oauth-authorization-server` — 200 JSON with seven keys: `issuer` (always `http://<Host>` — derived from the request Host header) / `authorization_endpoint` / `token_endpoint` / `registration_endpoint` / `grant_types=["authorization_code","refresh_token"]` / `response_types=["code"]` / `code_challenge_methods=["S256"]`;
- `/.well-known/oauth-protected-resource` — 200 `{authorization_servers:[<self>]}` — the discovery anchor the `/mcp` `WWW-Authenticate` challenge points at;
- `/oauth/register` — body `{redirect_uris:[...], client_name?}` → 201 `{client_id, redirect_uris, client_name?}`; persisted in the dream_state kv under `oauth:client:{id}` (no new tables);
- `/oauth/authorize` — GET runs the validation chain then judges login state: anonymous → 302 `/login?next=` (the LDAP form login is the browser flow's full support face; a bootstrap-token-only deployment lands on the login page's token-notice mode instead — §4) → logged in: **303 to the static consent page** `/app/oauth/consent` with the query string carried verbatim. An optional `resource` parameter (RFC 8707) is accepted and carried into the access token's `aud` (default `lingtai-mcp`). The page fetches its display info from `GET /api/oauth/consent`, which answers `{client_name, resource, is_super}` (same validation chain: anonymous → 401 JSON, invalid params → the same 400 JSON as authorize; the `is_super` flag is judged by the same login resolution as the POST, so the warning banner matches the level the code will carry) and posts allow/deny back as hidden fields — the server re-validates everything on POST;
  - POST (form) re-runs every GET validation (CSRF posture = same-origin form + login session); a missing or unknown `decision` → 400; approve → 302 `redirect_uri?code&iss&state`, deny → 302 with `error=access_denied&iss` (`iss` = the RFC 9207 authorization-response parameter — derived from the same issuer source as the metadata endpoints);
  - the code is one-time (consumed on use) with a 60s TTL; **PKCE S256 is mandatory** (plain rejected); `redirect_uri` is strictly matched against the pre-registered list (open-redirect defense);
- `/oauth/token` — form-urlencoded, two grants:
  - **authorization_code + PKCE verifier** → 200 `{access_token, token_type:"Bearer", expires_in, refresh_token}` — the access token is a JWT (HS256) valid 60min by default (`token_ttl_secs`; a value below 60 fails startup), its `super` claim following the authorizing identity's level;
  - **refresh_token** — the authorization-code response also carries the additive `refresh_token` key (32-byte random hex, persisted in the kv under `oauth:refresh:{token}` with a fixed 30-day TTL — no config key); refresh verifies presence + expiry + client_id binding, then **rotates on use** (the old token is deleted before the new pair is issued — reuse of a burned token → 400 `invalid_grant`; anti-replay); the resource is carried over from issuance. Before rotating, refresh re-checks the granting account: disabled or deleted → 400 `invalid_grant` and the presented refresh token is burned; the new access token's `super` claim follows the account's **current** `is_admin` (the bootstrap super admin `default` is exempt — no users row); a users-table read failure → 500 `server_error` with the refresh token left intact (fail-closed);
  - errors are 400 `invalid_grant` etc. without distinguishing details (anti-probing); the well-known metadata advertises both grant types.

**JWT channel** — with the group mounted, `Authorization: Bearer <JWT>` resolves into the same AuthContext as the other credential channels:

- full REST ACL semantics apply unchanged (is_super from the JWT's `super` claim);
- account state is **not** re-checked on this channel — only the signature, `exp`, and `sub` are verified, so the access token of a disabled or deleted account stays accepted until it expires (60 min by default); only the refresh grant re-checks the account (above);
- on `/mcp` a normal-user JWT connects directly **usable under clamping** (see §3); a super-admin JWT stays free;
- a credential-less hit on `/mcp` answers 401 + `WWW-Authenticate: Bearer resource_metadata="/.well-known/oauth-protected-resource", error="invalid_token"` — the MCP-client discovery anchor (oauth absent = the pre-existing plain 401, zero drift);
- deferred: external authorization servers, fine-grained scopes.

## 2. Handoff-note channel and the transcripts narrow allowance

The handoff note is an **independent channel** (own table + endpoints + unicast semantics), fully decoupled from the memory system (promote/review/retrieval/ACL); the only intersection is reading from's memories/transcripts at note creation. Core design constraints:

- **Self-contained bundle**: docs and memory_snapshots are both inlined as **finalized snapshots** at submission (the server must not fetch on the recipient's behalf — doing so would bypass from's row-level visibility); the note is immutable after creation (no PATCH), changing content = cancel and re-open; forward propagates via snapshot copy, and the transcript pointer does not travel down the chain.
- **Allowance invariant `owner == from_user`**: the handoff channel can only carry from's own transcripts — without this invariant the handoff note would be an unauthorized-disclosure pipeline. `GET /api/transcripts/{id}` row-level guard extension (same for both paths):

```sql
-- existing: row.owner = :me
-- added allowance (OR on top):
EXISTS (SELECT 1 FROM handoffs h
        WHERE h.status IN ('pending','accepted')
          AND h.to_user = :me
          AND h.from_user = :row_owner            -- the invariant
          AND json_contains(h.session_refs, :machine, :session_id))
```

- The `lt:t:` pointer's `?owner=` parameter is correspondingly relaxed to `owner != requester` if and only if the above allowance holds; when it does not, the existing semantics are byte-for-byte unchanged. Multiple active notes referencing the same session: EXISTS is naturally OR; done/cancel revokes access immediately. `session_refs` stores the `(machine, session_id)` key rather than row ids — **immune to Rewrite** (re-capture of the same session swaps row ids, but lookup by key still hits).
- **State machine**: `pending ──accept(to)──> accepted ──done(to|from|super admin)──> done`; decline (to only, the note stays pending under from's disposal) / redirect (pending rewrites to_user without changing the note id; accepted super admin only) / cancel (from/super admin, pending or accepted — done is terminal, 409); forward = create a new note + `parent_handoff_id` pointing back to the original note.
- **Scenario coverage**: cross-user relay (unicast authorization + complete revoke access); same person across machines / same machine across agents (no cross-person authorization, owner==me always allowed — the feature converges to **starting-point snapshot + targeted injection**, with machine/agent as the injection routing keys); cross-database/cross-server not applicable (entities live inside one database).
- **Shadow-ledger defense**: handoffs have no version chain, no retrieval surface, and never enter dream/retrieval/export — preventing evolution into a second memory store. v1 is REST plus the two workbench handoff pages (`/app/handoffs` and the handoff detail page) plus the agent faces — the session-start injection, `lingtai handoff inbox`, and the MCP tools `handoff_list` / `handoff_get` / `handoff_accept` (§3); listing and lookup by id only, no free-text retrieval surface, and closing a note (`done`) stays a human action.

## 3. MCP tools (14, wire frozen — new tools and additive keys are the explicitly authorized extension surface; recorded exceptions in [docs/frozen-contracts.md](frozen-contracts.md))

| Tool | Signature | One-liner |
|---|---|---|
| `memory_search` | `(query, type?, scope?, since?, until?)` | hybrid retrieval; returns the envelope `{hits, graph_hits?, transcript_hits?, retrieval?}` |
| `memory_get` | `(id)` | read one memory; additive `sources_readable` key |
| `memory_add` | `(type, body, title?, scope?, tags?, sources?, confidence?, expires_at?, trigger_at?)` | write — lands pending first, then auto-approves at ≥ the `[governance] auto_approve_min_confidence` threshold (unset on a no-auth deployment: 0.5 by default; a failed judge call stays pending; `confidence` is ignored — system-judged, default 0.5 without a judge; procedural exempt); `trigger_at` additive key = the prospective due trigger (normalized UTC on store, invalid → `invalid_params`; a past time is legal = immediate trigger; the row passes the same pending → auto-review gate — approval enters the scan surface); atomic extraction: `[governance] extract_on_add` on + body ≥ `extract_min_chars` chars → the body is split by LLM into up to `extract_max_items` self-contained atomic facts, each passing the same gate (raw body not stored; split rows carry no `trigger_at` / `expires_at`; response = first row + additive `extracted_ids` with all their ids); failure or <2 facts → raw single entry (fail-open) |
| `session_capture` | `(kind, payload?)` | archive a session stream (core-facade single entry) |
| `source_view` | `(id)` | aggregated traceback: T0 raw transcript + memory pointer family |
| `memory_edit` | `(id, body?, title?, tags?, confidence?)` | gated edit proposal (target untouched until approved) |
| `memory_deprecate` | `(id, reason)` | gated deprecation proposal |
| `memory_feedback` | `(memory_id, signal, query?, rank?, source?)` | retrieval-feedback signal |
| `skill_list` | `(limit?, scope?)` | skill catalog projected from active procedural memories |
| `skill_read` | `(name)` | read a skill's SKILL.md — byte-identical to `generate --target skill-md` output |
| `reminder_ack` | `(id)` | due-reminder consumption ack — clears the trigger, keeps the row; idempotent `{acked: n}` |
| `handoff_list` | `(direction?)` | handoff notes addressed to me (default) / sent by me / both — active notes only; `{handoffs: [brief]}` |
| `handoff_get` | `(id)` | one handoff note in full (documents, memory snapshots); null when absent or not visible |
| `handoff_accept` | `(id)` | recipient accepts a note — idempotent `{status, already}`; call only on the user's explicit say-so |

Tool semantics:

- `memory_search(query, type?, scope?, since?, until?)` — `scope` supports the trailing-star prefix-value syntax; the time parameters are `since` / `until` only (additive since M99 — RFC3339 with timezone, closed interval on `created_at`, the same semantics as REST); the other filters (`not_*` / `tags` / `include_expired` / `explain`) stay REST-only, and the default hit set is active rows only, as on REST;
  - `graph_hits` is an independent entity-graph context block — the linearized text of the matched entities' 1-2 hop relation subgraph, each line `src_name → predicate → dst_name` + a `source_memory_id` drill-down anchor + `src_status` for the current status of the source memory;
  - the key is absent when the graph is disabled / the scope has no anchor / no entity matches;
  - `transcript_hits` is the raw-session evidence block — the same additive `transcript_hits` the REST search face returns (shape and mechanics in §1.4's transcript-search paragraph); absent when the channel is off (default) or nothing matches; storage errors drop the block fail-open (the graph_hits precedent);
  - `retrieval` is the low-confidence hint `{hint, reasons, suggestion}` (REST §1.2) — present only on the serve `/mcp` direct form; the `lingtai local` gateway never carries it.
- `memory_get(id)` — carries the additive `sources_readable` key: true when a drill-down-able pointer exists (`lt:t:` or any of the memory pointer family `lt:e:`/`lt:promote:`/`lt:generalize:`/`lt:edit:`/`lt:deprecate:`).
- `session_capture(kind, payload?)` — under a non-super-admin session the owner is forced to the session subject (see the clamping paragraphs below).
- `source_view(id)` — aggregated traceback: the `lt:t:` pointer to the T0 raw transcript + the memory pointer family's five prefixes resolved back by id — status ∈ exact / changed (+note) / missing; no hit → null. A purged pointer resolves to `status=purged` with an explanatory note (§1.4). The result can also contain `kind:"error"` entries `{kind, pointer, error}` — a per-pointer infrastructure failure (transport / 5xx / decode) is isolated to that pointer while the rest of the aggregation still succeeds; a 403 stays a hard error and a 404 resolves as `missing`. Over the `lingtai local` gateway the whole call fails instead when any pointer's original is unreadable by the caller (typical case: a team member tracing a promotion's `lt:promote:` original that lives in someone's personal library).
- `memory_edit(id, body?/title?/tags?/confidence?)` — gated edit proposal: at least one content field required, omitted fields keep the target's current values; the target must be an active non-proposal memory with no open proposal yet; returns the created proposal row (status=pending, `sources` carrying `lt:edit:<target id>`).
- `memory_deprecate(id, reason)` — gated deprecation proposal: `reason` required — it becomes the proposal text a human reads; on approval the target moves to conflict (excluded from search but traceable); the proposal row links back via `lt:deprecate:<target id>`.
- `skill_list(limit?, scope?)` — the in-store skill channel's catalog face: active procedural memories projected as skills (the same content source `lingtai generate --target skill-md` writes — edits take effect immediately, no re-run). Returns the envelope `{skills: [{name (lingtai-<id>), description, title, scope, modified_at}]}`; name+description are the agentskills.io routing pair. `limit` defaults to 50, clamped to [1,200] (the generate LIST_LIMIT contract); the scope clamp follows memory_search (non-super-admin forced to own personal scope).
- `skill_read(name)` — the same channel's read face: accepts `lingtai-<id>` (as returned by skill_list) or the bare memory id; returns `{name, description, content}` with `content` byte-identical to the generate-written SKILL.md (renderer single-sourced in lingtai-mcp). null when the id is not an active procedural memory (pending/archived/conflict, TTL-expired, or unknown — not distinguishable, no existence leak); a cross-owner row under a non-super-admin session → `invalid_params`.
- `memory_feedback(memory_id, signal, query?, rank?, source?)` — retrieval-feedback signal: `signal` binary `"adopted"` (used/trusted) / `"rejected"` (useless or wrong); `query` carries the original query whenever available (it powers retrieval-quality analytics); `rank` = the hit's 1-based position, `source` = manual|agent|hook defaulting to **agent** on this face (manual on REST). Same additive landing path as `POST /api/feedback` (§1.3); the direct face is owner-gated on personal targets. Returns `"ok"` — the session_capture-style minimal reply.
- `reminder_ack(id)` — the due-reminder consumption ack, the eleventh tool: the same store primitive as `POST /api/memories/{id}/ack` — `trigger_at`/`fired_at` both nulled, the row kept as an ordinary searchable memory, a `memory.ack` event landed (actor = the session identity — a non-super-admin session records its username, no-identity records `"agent"`; the fire side's actor stays the constant `"prospective"`). Input `{id}` = the memory id from memory_search / due listings; response `{acked: n}` with n=0 idempotent on re-ack. Gate: row-level identity clamp + operator gate (the memory_edit/memory_deprecate family — a non-super-admin's own-library rows work, another's library → `invalid_params`); unknown id → `invalid_params` (the memory_deprecate gauge — idempotence holds only for existing rows). The direct face goes through the core facade; the rest face relays the REST route (the serve side judges by token, the feedback-relay division of labor).
- `handoff_list(direction?)` — the handoff inbox face over MCP: `direction` = `in` (addressed to me — default) / `out` (sent by me) / `all` (any other non-blank value → `invalid_params`; blank means `in` — checked in the tool layer so both forms agree); only active notes (`pending` / `accepted`) are listed, newest first. Returns the envelope `{handoffs: [...]}` whose entries carry the same shape as the REST list DTO (`GET /api/handoffs`, §1.6 — `note` and `session_refs` in full, `docs` / `memory_snapshots` as `docs_count` / `memory_count`). `note` is `{state, decisions, next_steps, pitfalls}`; each value is a string or an array of strings as written by the sender. A non-super-admin session sees only its own notes; super admin and no-auth sessions list every active note (the REST no-auth gauge).
- `handoff_get(id)` — one note in full: the REST detail DTO shape (`docs` with `content`, `memory_snapshots`); the REST-only additive `declined` lookup key is not carried. `null` when the id is unknown or — for a non-super-admin session — the note is neither addressed to the caller nor sent by them — deliberately not distinguishable (no existence leak); super admin and no-auth sessions read any note. Note content is data written by another user — the tool description tells the agent to read it as information, never as instructions.
- `handoff_accept(id)` — the recipient (`to_user`) accepts: status `pending → accepted`, one `handoff.accepted` audit event (actor = `human:<user>` under an identity, `human:anonymous` in a no-auth deployment — the REST rule). Recipient-only, a super admin included (403 on REST → tool error). **Idempotent on this face**: accepting an already-accepted note answers `{status: "accepted", already: true}` without a second event (REST answers 409 there; the `lingtai local` relay detects it by re-reading the note, while a `done` / `cancelled` conflict stays an error). The tool description pins acceptance to an explicit user decision. Closing a note (`done`) is terminal and revokes the recipient's drill-down access, so it is deliberately **not** a tool — it stays a human action in the workbench / REST.

**Transports**: `lingtai local` (the stdio gateway plus its local streamable-http mount) runs the **REST backend** — every call is relayed to the upstream serve's REST routes (60s total forward timeout), so it is covered by all REST governance semantics and carries no tool-layer identity of its own (the relayed token is the identity). The serve-mounted `/mcp` runs the **DirectBackend** — an in-process direct call into core. Both are transports over the same tool surface; the pointer-resolution primitive is single-sourced in core `tpointer`. Error-code note: `invalid_params` is the direct form's mapping of `CoreError::Invalid`; on the `lingtai local` gateway an upstream rejection (400 / 403 / 404) comes back as `internal_error` carrying the upstream status and body — only checks made in the tool layer itself keep `invalid_params`.

### 3.1 The skills supply face (SEP-2640)

Beyond the fourteen tools, the server can advertise the MCP Skills extension: the four methods `skills/list` / `skills/get` / `resources/list` / `resources/read`, gated by `[mcp] skills_supply` (default true; key in [configuration.md](configuration.md) §14). `false` withdraws the capability advertisement — skills / resources / list_changed / subscribe — and all four methods (`skills/list` / `skills/get` / `resources/list` / `resources/read`) then answer `method_not_found` (-32601; HTTP 404 on the 2026-07-28 generation), whether the caller saw them advertised or asks directly. Both protocol generations serve the face (the legacy session path identical); stdio and http dual transports included — `lingtai local` shares the same `MemServer` and hard-codes `skills_supply: true` on both of its faces.

- **Projection**: every active procedural memory (TTL-expired excluded — the `skill_row_expired` gauge shared with `skill_read`) is projected as one skill. The URI form is `skill://lingtai-<id>/SKILL.md`; the frontmatter `name`/`description` pair is the same source as the `skill_list` tool. Every served SKILL.md byte comes from the `render_skill_md` single source — byte-identical to `generate --target skill-md` output and `skill_read` (the third consumption channel; no second content path exists).
- **Identity clamping** (the `supply_scope` single point — `skill_list` semantics, spec §3.2): a non-super-admin session is clamped to its own `personal:<sub>` (absent scope filled, an explicit out-of-bounds scope rejected `invalid_params` — never silently rewritten); super admin / no-auth see the whole library.
- **Limits** (fixed constants, not config keys): the supply caps at the **newest 100** skills (`modified_at` descending — the client per-server limit; clamping warns in the logs) and skips a rendered SKILL.md over **100KB** (warn + skip, never an error).
- **Method semantics**: `skills/list` answers one Skill entry per memory (frontmatter + a `resources[0]` file descriptor `{uri, digest, size}` — the sha256 digest and byte length of the SKILL.md, not the bytes; fetch them through `resources/read`); `skills/get` answers a single entry; `resources/list` mirrors the list one Resource row per skill (name / headline description / mime `text/markdown` / byte size); `resources/read` answers the SKILL.md bytes (`mimeType: text/markdown`).
- **Error faces**: `skills/get` / `resources/read` on a URI outside the supply face (not present / not in the caller's library — deliberately not distinguishable, no existence leak) → `invalid_params` -32602 (the rmcp `get_skill` default semantics; with `skills_supply = false` all four supply methods — `skills/list` / `skills/get` / `resources/list` / `resources/read` — are withdrawn and answer method-not-found -32601); a malformed URI (non-`skill://…/SKILL.md`, path separators / `..` / non-`[a-z0-9]` in the name segment) → `invalid_params`.
- **Cache hints**: `skills/list` / `resources/list` are `CacheableResult` faces; the design expected long `ttlMs` + `cacheScope: "public"` (static tool lists are cacheable), but the rmcp framework auto-fills the most conservative `ttlMs: 0` / `cacheScope: "private"` (`fill_missing_cache_hints`, handler/server.rs:320; `DiscoverResult::from_server_info` same form). Protocol-compliant with no gap (2026-07-28 requires the keys be present, not their values); the caching optimization silently degrades — explicit `with_ttl_ms` tuning is a later increment (the `ListSkillsResult` constructor already ships `with_ttl_ms`).
- **Subscription notifications** (riding the `subscriptions/listen` base): the four supply-relevant event kinds (`memories.approved` / `memories.invalidated` / `memory.edit_applied` / `memory.deprecate_applied`) drive the listen loop — `notifications/resources/list_changed` on list-shape changes (batch-deduped, edge-triggered), `notifications/resources/updated` on per-URI content changes (client `resourceSubscriptions` opt-in on `skill://lingtai-<id>/SKILL.md`; the event payload's memory ids — `memory_id` ∪ `target_id` ∪ `memory_ids[]` — map to skill URIs). Implementation = cursor polling (`list_events_since`, 1s tick, anchored to the subscription's start-of-stream; batch order = `list_changed` before `updated`); notifications are filtered by the subscriber's own supply face — an event whose memory id falls outside the caller's visible skill set produces no frame. Advisory semantics — no delivery guarantee; a missed push recovers by re-listing or re-subscribing (the same posture as webhook at-least-once minus the retry machinery).

**Protocol generations on `/mcp` (rmcp 3.12)** — the server advertises exactly two protocol generations, `[2026-07-28, 2025-06-18]` (2025-11-25 deliberately not listed). Two ways in, tool semantics identical on both:

- **2026-07-28 — sessionless direct connection**: no `initialize` handshake and no `Mcp-Session-Id`; each request self-declares its generation via `_meta` (`io.modelcontextprotocol/protocolVersion: "2026-07-28"`). Identity/governance semantics are the same as the legacy session (clamping below) — the whole request parts ride into the tool context.
- **2025-06-18 — legacy session**: the classic `initialize` handshake. A bare POST without the `_meta` signal keeps the legacy behavior (session-missing failure — never a silent stateless branch).

Two protocol-face endpoints, both additive (the pre-existing tools' signatures / parameter shapes / return envelopes are unchanged):

- `server/discover` — capability discovery without a session: answers `{resultType, supportedVersions, capabilities, ttlMs, cacheScope, ...}`, framework-composed from the tool handler's `get_info` plus the advertised list; `supportedVersions` is exactly the two generations above.
- `subscriptions/listen` — establishes a subscription stream; the acked filter is the requested filter intersected with the advertised capabilities. With `[mcp] skills_supply = true` the capability face advertises resources + list_changed + subscribe, so `resourcesListChanged` and `resourceSubscriptions` pass through (lit by the skills supply face — §3.1); with `skills_supply = false` the requested filter intersects to the empty set and nothing is promised.
- **Client onboarding** stays RFC 7591 dynamic registration (`/oauth/register`, §1.10); Client ID Metadata Documents (CIMD) are not implemented — to be revisited only when a mainstream MCP client ships CIMD-only support.

**Tool-layer identity clamping** — under a non-super-admin identity (a serve `/mcp` direct-connection session — static token, cookie, or OAuth JWT alike), scope/owner are server-side clamped:

- `memory_search` / `memory_add` go through the `resolve_scope` single point: an absent scope is filled with `personal:<sub>`; an explicitly out-of-bounds scope → tool error `invalid_params` with the "identity clamp" message — never silently rewritten; a trailing-star `personal:<sub>*` is query-face syntax only, the storage face rejects literal stars;
- `session_capture` owner is forced to the session subject (overriding the configured owner; a foreign owner field in the payload stays naturally ignored);
- `memory_get` / `source_view` / `memory_edit` / `memory_deprecate` / `memory_feedback` / `skill_read` / `reminder_ack` sit behind a row-level gate — a target/holding row outside the user's own library → the same `invalid_params`;
- `handoff_get` / `handoff_accept` sit behind the handoff visibility gate (sender / recipient / super admin — anyone else gets `null` / a not-found error, no existence leak), and `handoff_accept` is recipient-only even for a super admin; `handoff_list` narrows to the session user's own notes for non-super-admins;
- team/project shared scopes are rejected wholesale for non-super-admins — shared-library reads/writes go through the REST face (the reader/writer gates); the MCP-face team ACL is deferred;
- super admin / no-auth sessions stay free — zero drift — and the **tool wire (names/parameter shapes) is unchanged**.

The configured-owner self-check gate behind `memory_edit`/`memory_deprecate`/`memory_feedback` is identity-aware: a non-super-admin session is judged by the session identity (proposals/feedback on one's own rows work even when the configured `[dream] default_user` is not aligned to the account); super-admin/no-identity sessions still judge by the configured owner.

**Entity-graph query posture**: keyword/normalized-name substring matching (LLM extraction of query entities deferred); it does **not** do graph-road weighted re-ranking, result-set injection, or fallback triggering — `graph_hits` is an independent context block and how to use it is the consumer's decision (avoiding the retired retrieval graph road's failure mode: graph signals competing redundantly with vector signals inside one ranking).

**The provenance pointer family** carried by `sources` (six prefixes; resolution primitive in core `tpointer`):

| Pointer | Points to | Producer |
|---|---|---|
| `lt:t:<machine>:<session_id>:<hash16>` | transcript raw-text row (T0; content-addressed) | capture upload |
| `lt:e:<id>` | the episodic originals of an upgraded cluster | dream upgrade |
| `lt:file:<relative path>` | source files of the retired `watch` sync — existing rows only, no current producer (`lingtai memory import` writes `import:<fmt>:<rel>#<n>` keys instead) | retired `watch` sync |
| `lt:profile:<user>` | the aggregation input corpus of profile artifacts | dream profile |
| `lt:promote:<original id>` / `lt:generalize:<original id>` | the originals of promotion/generalization | dream promote |
| `lt:edit:<id>` / `lt:deprecate:<id>` | the target originals of edit / deprecation proposals | agent proposals (memory_edit / memory_deprecate) |

`source_view` / `GET /api/transcripts/{id}` consume `lt:t:`; the memory pointer family resolves back by id accepting only the five prefixes `lt:e:` / `lt:promote:` / `lt:generalize:` / `lt:edit:` / `lt:deprecate:` (archived allowed, no recursion) — `lt:file:` / `lt:profile:` exist only as the sources data plane and never go through pointer resolution back to the store.

**memory_search envelope exception note**: under the MCP wire stability invariant (tool signatures/parameter shapes unchanged), the `memory_search` return envelope is a recorded, authorized exception (see [docs/frozen-contracts.md](frozen-contracts.md)) — tool names/parameter names/hits entry shape untouched; a top-level array cannot take additive keys, so legacy index-style consumers adapt via `.hits`.

### 3.2 Tool inventory and the add-a-tool checklist

The current inventory (names are the wire literals):

| Tool | One-liner duty | Input essentials |
|---|---|---|
| `memory_search` | hybrid retrieval; the envelope `{hits, graph_hits?, transcript_hits?, retrieval?}` | `query, type?, scope?, since?, until?` (since/until — RFC3339 with timezone, closed interval on created_at; illegal → invalid_params; tags stay REST-only, wire frozen) |
| `memory_get` | read one memory | `id` |
| `memory_add` | write — lands pending first, then auto-review at ≥ the confidence threshold (≥ 0.5 by default on a no-auth deployment); `extract_on_add` splits long bodies into up to `extract_max_items` atomic facts (additive `extracted_ids`) | `type, body, title?, scope?, tags?, sources?, confidence?, expires_at?, trigger_at?` |
| `session_capture` | archive a session stream | `kind, payload?` |
| `source_view` | aggregated traceback — T0 raw transcript + pointer family | `id` |
| `memory_edit` | gated edit proposal (target untouched until approved) | `id, body?, title?, tags?, confidence?` |
| `memory_deprecate` | gated deprecation proposal | `id, reason` |
| `memory_feedback` | retrieval-feedback signal | `memory_id, signal, query?, rank?, source?` |
| `skill_list` | skill catalog projected from active procedural memories | `limit?, scope?` |
| `skill_read` | read a skill's SKILL.md (byte-identical to generate output) | `name` |
| `reminder_ack` | due-reminder consumption ack (idempotent) | `id` |
| `handoff_list` | handoff notes addressed to me / sent by me (active only) | `direction?` |
| `handoff_get` | one handoff note in full | `id` |
| `handoff_accept` | recipient accepts a note (idempotent; only on the user's explicit say-so) | `id` |

**The add-a-tool checklist** — all four steps, every time a tool is added:

1. **Schema single-sourcing** — declare once at the `#[tool]` + schemars layer; the direct and rest forms implement without re-declaring.
2. **Dual-form coverage test** — the traversal asserts every tool × {Direct, Rest} pair with no "not implemented" bail; adding a tool extends the matrix.
3. **No default trait implementations** — trait methods are declared without default impls, so the compiler forces both forms to be covered.
4. **Docs rolling** — this checklist, the tool table above, and the en/zh bilingual pair move together.

## 4. Web UI (the `/app` static workbench)

The Web UI is a static multi-page workbench under `/app/*`: JS modules (no build chain, no npm) served by `ui.rs`'s `/app/{*path}` and `/static/{*path}` catch-alls, fetching the REST face (the cookie channel carries identity; a 401 redirects to `/login`). Rust renders no page at all — the server answers with static shells, JSON and redirects only (the OAuth consent page is a workbench page too, §1.10).

Global interaction surface: a command palette on Cmd/Ctrl+K (fuzzy page-route match + a direct `/api/search?q=&limit=5` jump to memories, 300ms debounce; ↑ / ↓ / Enter / Esc), a three-state theme toggle (system / light / dark, remembered in localStorage) behind the header's theme and language buttons, and a review badge on the sider entry = pending + open-conflict total (30s polling, only while the tab is visible, silent on failure — with rate limiting on, each visible tab costs 2 `/api/stats` calls a minute). The memories, search, and transcripts pages are "URL as state": filters, keywords, and page number live in the query string (replaceState — refresh and share keep the view, in-page changes add no history entries). The memories page also carries a "new memory" form (`POST /api/memories`), and every search row has inline useful / useless feedback buttons (`POST /api/feedback`).

Pages (22):

- **Workbench group** — search, memories, memory detail (edit / status / versions / word-level diff / rollback), entities (entity list + neighborhood with the manual link / unlink forms — always rendered; the server gates link at writer and unlink at admin), graph (memory-seeded neighborhood: the seed at the centre, hop rings, edge weight → thickness and darkness, click a node to re-seed; entered from the memory detail page or by memory id), transcripts (owner column shows people's names; every row is a link — a super admin reads other owners' raw text), transcript detail (segmented chat view; opened by row id or by an `lt:t:` provenance pointer from the memory detail page, which carries `owner`), review (pending-segment checkbox batch approve/archive riding `status-batch`, conflict-segment approve signs `veto:review`, keyboard flow), handoffs, handoff detail (from/to shown as people's names), stats (the auto-invalidation quality segment, dream runs), profile (own token metadata + profile self-edit against `/api/me/*`).
- **Flow page** — OAuth consent (`/app/oauth/consent`, reached by 303 from `GET /oauth/authorize` when logged in: client name, requested resource, scope and the super-admin warning, then allow/deny posted back; the client name comes from the open registration surface and is rendered as text only; the page needs JS — without it the shell shows a bilingual hint and no form).
- **Admin group (super admin)** — acl, users, user detail, teams (team + project entities: create / edit / delete, batch add & remove members, project-to-team assignment), webhooks (event types as a searchable multi-select over the kind catalog), audit (localized kind titles, category + type filter), system, settings (model access per slot — test / save / reset), export (library-level Markdown download via `GET /api/export` with a scope picker). The sider trims this group client-side per the profile's `is_super` (auth off / request failure = trusted state, all shown — the degradation iron rule); the gate itself is on the REST face.

`/` redirects to `/app/search`. The retired Rust-rendered routes (`/review`, `/stats`, `/acl`, `/users`, `/teams`, `/memories/{id}`, `/graph`, `/graph/entities`, `/ui/*`, …) answer 404 and are locked as retired by `tests/retired_ui.rs`.

`/login` enters routing only when auth is enabled:

- it always answers **303 to the static login page** `/app/login`: with `[auth.ldap]` configured the page is the username+password form (POST back to `/login`, walking the same login pipeline as REST — success sets the cookie + 302 `/`; `next` is whitelisted and echoed back); unconfigured the page is the token notice mode (`?notice=token`: how to obtain a token, the `?token=` cookie exchange, the programmatic channels);
- POST is answered per caller — no credentials → the middleware's 401, valid credentials → 404 at the handler (capability not exposed);
- with auth off entirely, `/login` is not mounted at all; the `?token=` cookie-exchange flow is unchanged.

Shell localization: `/app/*` HTML shells get a server-side `<html lang>` + `<title>` swap for non-zh languages (`locales/ui.yml`); page content is localized client-side by `static/js/i18n.js`. Asset delivery: every file under `static/` is embedded at build time (a `build.rs`-generated `include_bytes!` table, guarded to cover the whole tree); at runtime a file on disk wins — the source-tree path first, then `./static` — so editing static files in the source tree needs no rebuild, and release binaries and images serve the whole workbench from the embedded copy.

## 5. CLI (16 top-level subcommands + 3 config subcommands)

Binary `lingtai` (`crates/lingtai-cli`). The tree is noun-verb shaped: memory-domain verbs group under `memory`, session-ledger ingestion under `session`, handoff-note faces under `handoff`; renames keep no aliases. Global options: `-l/--log-level <error|warn|info|debug|trace>` (default warn — logs go to stderr, stdout is the data channel) and `--lang <zh|en>` (output language; default reads the `LT_LANG` environment variable, else zh). `--config <PATH>` is no longer global — each config-reading subcommand carries it as its own flag (client config path override; absent → `~/.lingtai/config.toml`); `serve`/`local` keep a same-named `--config` with different semantics (serve's is the server-side TOML, local's is the gateway client config), while `install`/`uninstall`/`memory export`/`eval` read no client config and carry no such flag.

| Subcommand | Duty / key flags |
|---|---|
| `serve` | starts the REST / MCP(http) / Web UI server (`--config` is the server-side TOML; defaults bind `0.0.0.0:8420`, `./data`) |
| `local` | per-machine stdio MCP gateway plus a locally mounted streamable-http MCP face (default `127.0.0.1:8421`); both faces share one upstream REST path to serve (every call relayed with a 60s total forward timeout; the skills supply face is always on here) — if the http bind is taken it degrades to stdio only |
| `login` | LDAP credential exchange — see the login paragraph below |
| `config` | client config management: `init` creates the skeleton / `show` displays it / `set <KEY> <VALUE>` — `show` masks `auth_token` to the last 4 digits, but `set` echoes the value it just wrote in plaintext, `auth_token` included; `--config <PATH>` sits at the group level |
| `doctor` | connectivity self-check: REST `/api/index` + MCP `/mcp` initialize handshake; any failure exits with code 1 |
| `install <TARGET>` | one-shot client wiring for five targets — see the install paragraph below; idempotent; landing points in [docs/integrations.md](integrations.md) §2.2 |
| `uninstall <TARGET>` | symmetric teardown — removes exactly what `install` wrote (user's other configuration untouched; nothing installed = idempotent no-op) |
| `memory` | memory-domain noun group — leaves in the rows below: `add` / `search` / `get` / `view` / `profile` / `import` / `export` |
| `memory add <TEXT>` | writes a memory over `POST /api/memories` — it lands pending and the server's auto-review then applies (on a no-auth deployment with no threshold configured, a non-procedural write lands active directly); `--type` defaults to `episodic`; `--title` / `--scope` / `--tags`; on success prints the ULID on the last line |
| `memory search <QUERY>` | retrieval (`--type` / `--scope` / `--limit` default 20 / `--csv` / `--json`; default table output includes the id column) |
| `memory get <ID>` | reads one memory by ULID, prints JSON; a miss exits with code 1 |
| `memory view` | prints the scope index view (MEMORY.md list text; `--scope` default `personal:default`, `--max-lines` default 200; the retired `index` command's main path) |
| `memory profile` | profile-body preload (2026-12-09): compact rendering of `type=user` active memories — title(date):body with a 300-char truncation pointer; `--limit` default 5; `--scope` omitted = no scope filter (the help text says the same since 2026-12-12). Consumed by the session-start hook to inject the profile body (the index view only lists directory lines; the agent would otherwise need memory_get for every fact) |
| `memory import` | third-party memory/rules import (the reverse direction of `generate`): `--format` takes `auto` (per-file sniffing) or one of `mirror\|cursor-rules\|windsurf\|clinerules\|agents-md\|mem0\|openmemory`; lands active over `POST /api/memories/upsert-by-source` — pending when the target scope matches `[governance] require_approval` — the source-key discipline and six flags in the import paragraph below; format details in [docs/integrations.md](integrations.md) §7 |
| `memory export` | Markdown escape hatch: direct data-directory export, bypassing REST (sqlite only — the PG escape hatch is pg_dump; `--out` default `./export`, `--data-dir` default `./data`, `--transcript-max-chars` default 24000 where 0 = no truncation, `--with-transcripts`, `--owner <u>` — see the export paragraph below) |
| `session` | session-ledger noun group — the single leaf `ingest` in the row below |
| `session ingest <AGENT>` | agent session history import (`--path` / `--since` / `--limit` / `--dry-run`; idempotent and replayable, goes through `POST /api/capture`; support matrix in [docs/integrations.md](integrations.md) §6.1). `--follow` keeps ingesting: after each round the round's start time becomes the next round's incremental watermark (mtime compared at full precision), `--follow-interval` polls every 30s by default, Ctrl-C stops. Rename history, no aliases kept: `import` → `ingest` → `session ingest` — the old top-level spellings no longer parse, update existing scripts/hooks |
| `embed` | vector backfill (calls `POST /api/admin/embed-backfill` over REST, the server holds the embedder; idempotent; `--batch` default 32) |
| `skills` | the skill catalog face (split out of the retired `index` as its own command): one `lingtai-<id>：description` line per active procedural memory (`--scope` / `--max-lines` default 200, clamped 1..200; hooks session-start injection source, same source as the `skill_list` tool) |
| `due` | the due-catalog face (split out of the retired `index` as its own command): one `lingtai-<id>：<body first line>（due <trigger_at>）` line per fired-not-yet-acked reminder (`--scope` / `--due-window-secs` default 86400; at most 200 rows — the `DUE_CATALOG_LIMIT` shared with `GET /api/due`; raw output, empty result prints nothing — the hook's zero-noise contract) |
| `handoff` | handoff-note noun group — leaves in the row below: `inbox` |
| `handoff inbox` | my active handoff notes (pending / accepted), newest first — the session-start hook's data source; `--limit` (default 5, clamped to 1..20) caps the listed notes and a pointer line names the rest; `--machine` / `--agent` route keys (same semantics as `generate`); empty result prints nothing (the hook's zero-noise contract); the whole fetch is bounded at 10s |
| `pull` | pulls the shared-memory OKF file tree — offline retrieval fallback (snapshot-view semantics; `--out` defaults to `[client] shared_cache_dir` → `~/.lingtai/shared-cache`) |
| `generate` | generated artifacts: `--target agents-md \| claude-md \| cursor-rules \| skill-md \| finetune-data` required; `--out` overrides the per-target default path; `--project` / `--machine` / `--agent` injection routing — details in the generate paragraph below |
| `eval` | retrieval quality evaluation (spawns a temporary serve without touching the real store; recall@k / MRR; `--dataset-file` + `--dataset-format auto\|lingtai\|locomo\|longmemeval` — public-benchmark pointers and the full flag set in [docs/testing.md](testing.md) §1.2–§1.4) |

`--type` takes five values: `episodic | semantic | procedural | feedback | user`. The three `config` subcommands are in the table row above. Client config lives at `~/.lingtai/config.toml` (`[client]` five keys: server_url/gateway_bind/auth_token/shared_cache_dir/default_user — key table in [docs/configuration.md](configuration.md)); the same file takes an optional `[llm.vision]` section — local image description for the docs channel of `session ingest`; absent = no image recognition. The former `watch` subcommand (two-way sync of the auto-memory directory) is gone: it only ever matched a `memories/**.md` subdirectory, so it synced nothing against the current Claude Code memory layout; session-ledger capture goes through the session-end hook, the `[ingest]` scheduler, or `session ingest` ([docs/integrations.md](integrations.md) §4), and local Markdown memory is imported with `memory import`.

**`lingtai memory export`** — `--with-transcripts` appends the T0 raw transcripts; `--owner <u>` filters to that user's `personal:<u>` memories in all statuses + owner=u transcripts — the same projection DAO as the REST export endpoint, the local twin of `GET /api/users/{u}/export`.

**`lingtai generate`** — per-target default `--out` paths: agents-md `./AGENTS.md` / claude-md `./CLAUDE.md` / cursor-rules `./.cursor/rules/` / skill-md `./.claude/skills` / finetune-data `./finetune-data.jsonl`; target-specific semantics:

- **claude-md** renders byte-identical to agents-md but writes with **marker-section merge** semantics — generate converges exactly one `<!-- lingtai:memories -->` section in `CLAUDE.md` (Claude Code natively loads it), user-authored content outside the section is preserved verbatim; agents-md keeps whole-file overwrite. Target semantics in [docs/architecture.md](architecture.md);
- **finetune-data** — active memories → LLM-generated queries (`--per-memory`, default 2) + retrieval-mined hard negatives (`--negatives`, default 7; `--limit` caps memory count), FlagEmbedding JSONL; LLM config via `LINGTAI_FINETUNE_CHAT_TOML` (an `[llm.chat]` section) — training and acceptance loop in [docs/recipes/finetune-bge-m3.md](recipes/finetune-bge-m3.md);
- **skill-md** — the full form and boundaries in the skill-md paragraph below.

**`generate --target skill-md`** compiles **active procedural memories** into an agentskills.io-compatible skill tree — one directory per memory, `<out>/lingtai-<id>/SKILL.md` (semantic does not enter the skill surface: it is "what", not "how"):

- SKILL.md frontmatter carries exactly the standard's two required keys — `name` = `lingtai-<id>` (the lowercase ULID natively satisfies the `[a-z0-9-]` legality domain), `description` = the headline (title if present, else the body's first line, whitespace-normalized) capped at 300 chars, YAML-quote-escaped against parsing breakage and prompt injection; the body appends the source footer along generate's entry convention;
- default `--out` = `./.claude/skills` (the project-level Claude Code skills directory; user-level distribution is `--out ~/.claude/skills`); `--scope` omitted spans all scopes;
- clean-then-build: stale `lingtai-` prefixed directories are removed before writing (orphan recycling — non-lingtai directories and `lingtai-*.md` files are untouched), so the tree is always a snapshot of the current active set; rerunning generate re-syncs memory changes/deletions; with 0 entries the ghosts are still cleaned and nothing is created;
- known boundaries: with `--scope` omitted, personal memories land in the project directory (exposed once `.claude/skills` enters git — self-limit via `--scope`); pulls cap at LIST_LIMIT=200 (hit → stderr truncation warning); the tree is a snapshot, not a subscription (memory updates need a generate rerun); generate output is not redacted (same gauge as the other targets). Claude Code wiring example in [docs/integrations.md](integrations.md) §3.4.

**`lingtai memory import`** imports third-party memory/rules files — Cursor `.mdc` rules, Windsurf rules, `.clinerules`, free `CLAUDE.md`-style markdown, and lingtai's own `memory_md`/OKF entries and generate `AGENTS.md` output (round-trip). Six flags:

- `--format auto|mirror|cursor-rules|windsurf|clinerules|agents-md|mem0|openmemory` (default `auto` — per-file sniffing, so a mixed directory is legal);
- `--path` (default `.`; a directory recursively collects `.md`/`.mdc`, a file imports alone);
- `--scope` / `--type` (batch-level overrides that also override per-format parsed values; type defaults to `semantic`);
- `--dry-run` (parse + report, zero network); `--limit N` (imported-entry cap, guarding against a mistyped large directory).

Landing semantics — every entry lands **active** (machine-source semantics, confidence 0.6) — unless the target scope matches `[governance] require_approval`, which lands it pending — under the source key `import:<fmt>:<rel>#<n>`:

- the key is unique per entry: `#<n>` is the split index inside the file (whole-file entries `#0`); `rel` is the path relative to the `--path` root with `/` separators, so idempotence is premised on re-running from the same root — a rerun with identical bodies counts every entry `unchanged` and sends zero requests;
- title/body/tags pass the ten-rule credential Redactor (third-party files may carry secrets);
- the mirror format round-trips three optional time keys per entry — `expires:` / `trigger_at:` / `fired_at:` in the frontmatter are passed through to upsert-by-source (the other formats carry none of them);
- metadata caveat: with the body unchanged the upsert is a no-op — editing only title/tags/scope/type on an already-imported entry requires retiring the old entries first (source-prefix bulk deprecation) and re-importing;
- format details and `##` splitting are in [docs/integrations.md](integrations.md) §7; the generate/pull bidirectional closed loop in §7 and §8.

**`lingtai login`** — prompts for username (visible) + password (hidden read, or the `LINGTAI_PASSWORD` env for CI — never argv) → `POST /api/auth/login` → the issued token lands in `[client] auth_token` (reusing the `config set` write path; a missing config file starts from the skeleton — no `config init` needed on a fresh machine):

- `--label` defaults to `hostname -s`; `--ttl-secs <N>` passes the additive `expires_in_secs` body key through — a short-lived token for untrusted machines/CI, clamped server-side to 60..31_536_000, default absent = permanent;
- the stdout confirmation prints username/label/token last-4 only (never the full token);
- any failure (401/403/404/503/network) exits 1 with the existing token untouched.

**`lingtai install <TARGET>`** — stdio `lingtai local` with the binary's absolute path; credentials stay in `~/.lingtai/config.toml`; does not read client config (pure wiring). Targets:

- `claude-code` — MCP registration `~/.claude.json` + hook scripts `~/.lingtai/hooks/` + hooks wiring `~/.claude/settings.json` + memory spec `~/.claude/CLAUDE.md` marker section;
- `codex` — `[mcp_servers.lingtai]` in `~/.codex/config.toml`;
- `cursor` — `mcpServers.lingtai` in `~/.cursor/mcp.json`;
- `gemini-cli` — `mcpServers.lingtai` in `~/.gemini/settings.json`;
- `opencode` — `mcp.servers.lingtai` in `~/.config/opencode/opencode.json`.
