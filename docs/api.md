# Service Interface Panorama (api)

English | [简体中文](api.zh-CN.md)

This document is the **panoramic reference** for lingtai's external interfaces: the REST route table, MCP tools, Web UI routes, and CLI subcommands. For architecture background (five-layer topology, data model, write governance) see [docs/architecture.md](architecture.md); for the integration handbook see [docs/integrations.md](integrations.md); CLI parameter details are §5 of this document; for the MCP wire extension-authorization policy see [docs/frozen-contracts.md](frozen-contracts.md).

**Interface-contract status**: The permission matrix and error-code semantics (401/403/404/409/422 strictly distinguished — 401 unauthenticated / 403 unauthorized access / 404 no existence leak / 409 state-machine conflict / 422 invalid request body) are an interface contract, line by line in the table below; do not rewrite it from memory.

## 1. REST (42 route entries / 51 method handlers, role matrix in api.rs + feedback.rs)

| Route | Method | Permission |
|---|---|---|
| `/api/search` | GET | Authenticated reader+ (?q/&limit/&offset/&scope= (incl. trailing star)/&status/&since/&until/&explain=1; an additive `graph_hits` key) |
| `/api/memories` | GET/POST | list (all filter params) · save (always pending) |
| `/api/memories/upsert-by-source` | POST | writer+ (mtime arbitration, response includes skipped_stale; new sources subject to the write gate) |
| `/api/memories/{id}` | GET/PATCH | read · edit (version chain) |
| `/api/memories/{id}/status` | POST | admin+ (review adjudication) |
| `/api/memories/{id}/versions` | GET | read |
| `/api/memories/{id}/rollback/{version_no}` | POST | admin+ |
| `/api/memories/{id}/edit-proposal` | POST | writer+ on target scope (gated edit proposal — see the proposal-endpoints note below) |
| `/api/memories/{id}/deprecate-proposal` | POST | writer+ on target scope (gated deprecation proposal) |
| `/api/capture` | POST | writer+ (transcripts/events; transcripts land under the requester's owner — unauthenticated/single-token is always "default", the payload owner field is ignored) |
| `/api/index` | GET | read (index view) |
| `/api/graph` | GET | read (graph neighborhood query ?seed=&hops=1\|2&scope= — ACL same as index_view plus row-level fail-closed, two gates; dangling seed 404 / hops out of range or non-numeric 400; additive REST-only) |
| `/api/admin/embed-backfill` | POST | Super admin (vector backfill) |
| `/api/stats` | GET | Authenticated |
| `/api/l0` | GET | Authenticated ([gen] l0=false → 404) |
| `/api/transcripts/{id}` | GET | Authenticated (T0 raw-transcript traceback, dual semantics: `:id` = ULID row id direct read (row owner gate) or URL-encoded `lt:t:` pointer (`?owner=` mandatory and == requester, missing/empty 400; the two pointer generations take separate paths — new format hash-gated exact/changed / old format resolves back to the row id; missing row 200+missing vs 404 tiered); `?max_chars=` clamped to [1,24000], default 24000; **handoff-note narrow allowance** (see §2 below); raw transcripts are not redacted — the own-tenant restriction is the security boundary) |
| `/api/handoffs` | POST/GET | Authenticated (note creation forces from_user=requester, workstation validation: from==to requires at least one machine/agent difference else 400; listing `?direction=in\|out\|all` + `?status=` defaults to active notes, super admin sees all; the response excludes the full bundle) |
| `/api/handoffs/{id}` | GET | readable by from/to/super admin (full bundle; unauthorized access 404 — no existence leak; additive `declined` key) |
| `/api/handoffs/{id}/accept` | POST | to only (non-pending 409) |
| `/api/handoffs/{id}/done` | POST | to + from + super admin (non-accepted 409; from closing a note = the legitimate revoke-access scenario) |
| `/api/handoffs/{id}/cancel` | POST | from + super admin (any state; idempotent: cancel on cancelled → 204) |
| `/api/handoffs/{id}/redirect` | POST | pending state from+super admin / accepted state super admin only (body `{to_user}` rewrites the note without changing its id; the to party cannot redirect in place — onward routing goes through decline/forward) |
| `/api/handoffs/{id}/decline` | POST | to only and pending (body `{reason}`; the note stays pending under from's disposal, no auto-cancel) |
| `/api/acl`, `/api/acl/{scope}` | GET / PUT·DELETE | **Super admin only** |
| `/api/project-team`, `/api/project-team/{project}` | GET / PUT·DELETE | **Super admin only** (project-ownership mapping: PUT UPSERT body `{team}` returns the row DTO / DELETE idempotent 204; the target-resolution table for promote L2; PUT carries the GitLab-style ceiling validation — a private target team with a more open project tier → 409, shape below) |
| `/api/teams`, `/api/teams/{team}/members`, `/api/teams/{team}/members/{user}` | GET · GET / PUT·DELETE | **Super admin only** (403 face `teams`; team-root aggregation `{team, members, visibility}` — a missing tier row reads internal / member rows `{team, user, role, created_at, modified_at}` ascending / PUT body `{role}` UPSERT returns the row DTO — the first member implicitly creates the team / DELETE idempotent 204; audit `team.member_added` / `team.member_role_changed` / `team.member_removed`) |
| `/api/scope-meta`, `/api/scope-meta/{scope}` | GET / PUT·DELETE | **Super admin only** (403 face `scope-meta`; visibility-tier rows `{scope, visibility}` ascending / PUT body `{visibility}` upserts and returns `{scope, visibility}` — ceiling-validated, violations 409 with details / DELETE drops the row = back to the default internal, the project side validated as a tier-change to internal, idempotent 204; audit `scope_meta.visibility_changed`) |
| `/api/users`, `/api/users/{u}/…` | GET/POST · POST reset-token/disable/enable · PATCH is_admin · DELETE · GET tokens · DELETE tokens/{id} | **Super admin only** (create/reset/login return or set the token once; `PATCH {is_admin}` flips the super-admin flag — demoting the last super-admin row (including oneself) → 409, single-statement conditional, audited `user.role_changed`; `GET …/tokens` lists `[{id, label, created_at}]` ascending — no hash in the library to leak; `DELETE …/tokens/{id}` revokes one token, idempotent 204, audited `user.token_revoked` — only when a row was actually deleted; reset-token **revokes all of the user's tokens and issues one new** (the "reset = nuke" model holds under multi-token, v16); the last super-admin row cannot be deleted — single-statement conditional) |
| `/api/feedback` | POST | reader on the target memory's scope (retrieval-feedback signal collection — see the feedback-endpoints note below) |
| `/api/feedback/summary` | GET | Authenticated (aggregation drill-down; normal users get the row-level visibility filter, super admin/no-auth see all — the `/api/search` ScopeView criteria) |
| `/api/auth/login` | POST | **Public (unauthenticated)** — the LDAP login endpoint (M50): body `{username, password, label?}` → JIT account creation (never super-admin, audited `user.created`) or an existing same-name account → a token issued into `user_tokens` (audited `user.ldap_login` + `user.token_issued`); 200 `{username, token, created}`. Error-code semantics, in pipeline order: unconfigured `[auth.ldap]` → **404** (capability not exposed, zero drift — even a malformed body gets 404); missing username/password or a bad body → **422**; username failing the whitelist/reserved-name check → **400** (before the LDAP call); wrong credentials → **401**; LDAP upstream unreachable/timeout → **503** (generic body, details only in server logs); account disabled → **403** (no auto-reenable — checked after LDAP verification succeeds) |
| `/mcp` | POST | streamable-http MCP (multi-user mode super-admin direct connection only; not part of the `/api` REST surface, not counted in the 42 route entries — mounted by lib.rs `route_service`) |

**Tier-ceiling 409 shape** — shared by all four ceiling write points (`PUT /api/scope-meta/{project:…}` tier change / `PUT /api/scope-meta/{team:…}` tightening / `PUT /api/project-team/{project}` attach / `DELETE /api/scope-meta/{project:…}` falling back to internal; the team side's DELETE is exempt — falling back to internal can never violate):

```json
HTTP/1.1 409 Conflict
{
  "error": "ceiling violation: project visibility must not exceed mapped team (spec §4)",
  "violations": [ { "project": "<slug>", "team": "team:<name>" } ]
}
```

The invariant: a mapped project's tier must not be more open than its team's (internal > private); the body lists each violating `(project, team)` pair; no cascade, no silent rewrite. Validation errors answer 400 `{"error": ...}`: a scope that is not a two-segment `team:<name>` / `project:<slug>` root (whitelist `^[a-z0-9][a-z0-9_-]{0,31}$`), `personal:*` (personal privacy sits outside the tier face), or a `visibility` / `role` value outside `private|internal` / `reader|writer|admin`.

**Proposal endpoints (M51)** — `POST /api/memories/{id}/edit-proposal` body `{body?, title?, tags?, confidence?}` (at least one content field) and `POST /api/memories/{id}/deprecate-proposal` body `{reason}` (required) create an independent **pending proposal row** instead of touching the target: the proposal lands pending with a provenance pointer `lt:edit:<target id>` / `lt:deprecate:<target id>` in `sources`, so the target keeps serving retrieval unchanged during review; both answer 200 with the proposal-row DTO. Gate = Writer on the target's scope (get→denied order, same as PATCH); actor = the guard identity, falling back to the `x-lingtai-actor` header. Errors follow the existing `error_response` mapping: 400 invalid request (empty patch / missing reason / an open proposal already exists on the target / proposal-on-proposal), 403 denied, 404 unknown id, 422 illegal transition (target not active / proposal not pending). Approval and rejection add **no new endpoint** — the existing `POST /api/memories/{id}/status` (Admin gate unchanged) and the UI status button acquire the apply semantics through the core-facade branch automatically: approving an edit proposal rewrites the target in one transaction (version-chain snapshot first); approving a deprecation moves the target to conflict; rejecting archives the proposal row only, the target untouched.

**Feedback signal endpoints (M52)** — `POST /api/feedback` body `{memory_id, signal, query?}` collects a retrieval-quality signal: `signal` is the binary enum `"adopted" | "rejected"` (anything else → 400, same for a missing key or malformed JSON); the gate is **Reader on the target memory's scope** (being able to read it qualifies you to rate it — feedback is a signal, not a content write; without the scope check the endpoint would let anyone probe memory-id existence), gate order body-400 → enum-400 → unknown id 404 → reader 403; success answers 200 `{"recorded": true}`; actor = the guard identity falling back to the `x-lingtai-actor` header; deliberately **not idempotent** (the signal stream may legitimately repeat — resends are tallied as-is). The signal lands additively as an events row (kind `memory.feedback`, payload `{memory_id, signal, query}` with the absent query serialized as null) — the `/api/stats` five-key freeze is untouched. `GET /api/feedback/summary?scope=&since=&until=&limit=` is the drill-down: `{total, adopted, rejected, memories: [{memory_id, title?, scope, adopted, rejected, last_signal_at}]}`. Two-pass aggregation: events fetched by kind under the FETCH_CAP=10000 magnitude guard (beyond that older signals fall out of the window — SQL GROUP BY deferred to phase two) → in-memory `at` window filter (since/until RFC3339 closed interval, the `/api/search` criteria) → per-memory tally → `memories_by_ids` row lookup → scope **prefix** filter + row-level ScopeView visibility filter (signals on invisible or physically missing memories drop out of the row list **and the three totals** — no side channel) → **net-negative-first ordering** (`rejected − adopted` descending, ties by `last_signal_at` descending — the memories most in need of governance come first) → `limit` truncation (default 50, max 500; the totals are computed before truncation and do not converge to the page).

## 2. Handoff-note channel and the transcripts narrow allowance

The handoff note is an **independent channel** (new table + new endpoints + unicast semantics), fully decoupled from the memory system (promote/review/retrieval/ACL); the only intersection is reading from's memories/transcripts at note creation. Core design constraints:

- **Self-contained bundle**: docs and memory_snapshots are both inlined as **finalized snapshots** at submission (the server must not fetch on the recipient's behalf — doing so would bypass from's row-level visibility); the note is immutable after creation (no PATCH), changing content = cancel and re-open; forward propagates via snapshot copy, and the transcript pointer does not travel down the chain.
- **Allowance invariant `owner == from_user`**: the handoff channel can only carry from's own transcripts — without this invariant the handoff note would be an unauthorized-disclosure pipeline. `GET /api/transcripts/{id}` row-level guard extension (same for both paths):

```sql
-- 既有：row.owner = :me
-- 新增放行（OR 叠加）：
EXISTS (SELECT 1 FROM handoffs h
        WHERE h.status IN ('pending','accepted')
          AND h.to_user = :me
          AND h.from_user = :row_owner            -- 不变式
          AND json_contains(h.session_refs, :machine, :session_id))
```

- The `lt:t:` pointer's `?owner=` parameter is correspondingly relaxed to `owner != requester` if and only if the above allowance holds; when the allowance does not hold, the existing semantics are byte-for-byte unchanged. Multiple active notes referencing the same session: EXISTS is naturally OR; done/cancel revokes access immediately. session_refs stores the `(machine, session_id)` key rather than row ids — **immune to Rewrite** (re-capture of the same session swaps row ids, but lookup by key still hits).
- **State machine**: `pending ──accept(to)──> accepted ──done(to|from|super admin)──> done`; decline (to only, the note stays pending under from's disposal) / redirect (pending rewrites to_user without changing the note id; accepted super admin only) / cancel (from/super admin, any state); forward = create a new note + parent_handoff_id pointing back to the original note.
- **Scenario coverage**: cross-user relay (unicast authorization + complete revoke access); same person across machines / same machine across agents (no cross-person authorization, owner==me always allowed — the feature converges to **starting-point snapshot + targeted injection**, with machine/agent as the injection routing keys); cross-database/cross-server not applicable (entities live inside one database).
- **Shadow-ledger defense**: handoffs have no version chain, no retrieval surface, and never enter dream/retrieval/export — preventing evolution into a second memory store. v1 is REST-only (no MCP tools, no UI pages — options kept in reserve).

## 3. MCP tools (8, wire frozen — additive keys are the explicitly authorized extension surface; recorded exceptions in docs/frozen-contracts.md)

`mem_search(query, type?, scope?)` (scope supports the trailing-star prefix-value syntax; no time parameters; **returns the envelope `{hits, graph_hits?}`** — `hits` entry shape and ordering unchanged, `graph_hits` is an independent entity-graph context block: linearized text of the matched entities' 1-2 hop relation subgraph, each line `src_name → predicate → dst_name` + a `source_memory_id` drill-down anchor + `src_status` for the current status of the source memory; the key is absent when disabled / scope has no anchor / no entity match), `mem_get(id)` (additive `sources_readable` key — true when a drill-down-able pointer exists (`lt:t:` or any of the memory pointer family `lt:e:`/`lt:promote:`/`lt:generalize:`/`lt:edit:`/`lt:deprecate:`)), `mem_add` (always pending), `mem_capture(kind, payload?)` (session-stream archiving, single entry point via the core facade), `mem_source(id)` (aggregated traceback: `lt:t:` pointer to the T0 raw transcript + the memory pointer family's five prefixes resolved back by id — status ∈ exact/changed (+note)/missing; no hit → null), `mem_edit(id, body?/title?/tags?/confidence?)` (gated edit proposal — at least one content field required, omitted fields keep the target's current values; returns the created proposal row, status=pending, `sources` carrying `lt:edit:<target id>`; the target is not modified until a human approves via the status face), `mem_deprecate(id, reason)` (gated deprecation proposal — reason required, it becomes the proposal text a human reads; on approval the target moves to conflict, excluded from search but traceable; the proposal row links back via `lt:deprecate:<target id>`), `mem_feedback(memory_id, signal, query?)` (retrieval-feedback signal, M52 — the agent's high-frequency feedback source: report right in the task whether the hit was useful, `signal` binary `"adopted"` (used/trusted) / `"rejected"` (useless or wrong), `query` carries the original query whenever available (it powers retrieval-quality analytics); lands as a `memory.feedback` events row via the same additive path as `POST /api/feedback`, direct face owner-gated on personal targets; returns `"ok"`, the mem_capture-style minimal reply).

stdio (DirectBackend in-process direct call into core) and http (RestBackend→REST, covered by all REST governance semantics) are dual transports over the same tool surface; the pointer-resolution primitive is single-sourced in core `tpointer`. The entity-graph query side starts with keyword/normalized-name substring matching (LLM extraction of query entities deferred); it does **not** do graph-road weighted re-ranking, result-set injection, or fallback triggering — graph_hits is an independent context block and how to use it is the consumer's decision (avoiding the retired retrieval graph road's failure mode: graph signals competing redundantly with vector signals inside one ranking).

The provenance pointer family carried by `sources` (six prefixes; resolution primitive in core `tpointer`):

| Pointer | Points to | Producer |
|---|---|---|
| `lt:t:<machine>:<session_id>:<hash16>` | transcript raw-text row (T0; content-addressed) | capture upload |
| `lt:e:<id>` | the episodic originals of an upgraded cluster | dream upgrade |
| `lt:file:<relative path>` | source files synced by watch | watch push |
| `lt:profile:<user>` | the aggregation input corpus of profile artifacts | dream profile |
| `lt:promote:<original id>` / `lt:generalize:<original id>` | the originals of promotion/generalization | dream promote |
| `lt:edit:<id>` / `lt:deprecate:<id>` | the target originals of edit / deprecation proposals | agent proposals (M51, via mem_edit / mem_deprecate) |

`mem_source` / `GET /api/transcripts/{id}` consume `lt:t:`; the memory pointer family resolves back by id accepting only the five prefixes `lt:e:` / `lt:promote:` / `lt:generalize:` / `lt:edit:` / `lt:deprecate:` (archived allowed, no recursion) — `lt:file:` / `lt:profile:` exist only as the sources data plane and never go through pointer resolution back to the store.

**mem_search envelope exception note**: Under the MCP wire stability invariant (tool signatures/parameter shapes unchanged), the `mem_search` return envelope is a recorded, authorized exception (see [docs/frozen-contracts.md](frozen-contracts.md)) — tool names/parameter names/hits entry shape untouched; a top-level array cannot take additive keys, so legacy index-style consumers adapt via `.hits`.

## 4. Web UI (zero JS, html_escape full coverage, 29 routes)

`/` (home), `/review` (review queue — includes promote low-confidence pending proposals + an "auto-approval (dream)" observation section), `/stats`, `/acl`, `/users` (account management, token shown once; each row carries set/unset-super-admin forms; per-user token subpage `/users/{username}/tokens` — label/created_at list + per-row revoke + reset-and-reissue, super-admin gate), `/project-team` (project-ownership management, 303 PRG), `/teams` (team management — member roster + visibility-tier forms + ceiling-409 detail display, 303 PRG), `/memories/{id}` (detail), `/graph` (SVG neighborhood page: seed centered with two rings radiating out, edge shading maps weight, clicking a node re-seeds — the seed itself is reader-gated) + `/ui/export` and `/ui/export/download` (super-admin gate, per-item semantics same source as the CLI) + 17 POST routes (edit/status/rollback/acl-set/acl-delete/users-create/users-reset-token/users-set-admin/users-token-revoke/users-disable/users-enable/users-delete/project-team-set/project-team-delete/teams-set/teams-delete/teams-meta) + `/login` (enters routing only when auth is enabled, not counted in ui::router's 29 entries: with `[auth.ldap]` configured it renders a username+password form walking the same login pipeline as REST — success sets the cookie + 302 `/`, failure re-renders with an error and no password refill; unconfigured it stays the byte-for-byte notice page, and POST is answered per caller — no credentials → the existing 401 (the middleware's non-GET arm), valid credentials → 404 at the handler (capability not exposed); with auth off entirely, `/login` is not mounted at all; the existing `?token=` exchange flow is unchanged). The top navigation of the admin entry points is visible to super admins only (with no auth the trusted state is on the same screen).

## 5. CLI (18 top-level subcommands + 3 config subcommands)

Binary `lingtai` (`crates/lingtai-cli`). Global options: `-l/--log-level <error|warn|info|debug|trace>` (default warn — logs go to stderr, stdout is the data channel) and `--config <PATH>` (client config path override; serve/local additionally carry a same-named `--config` with different semantics — serve's is the server-side TOML, local's is the gateway client config; the subcommand governs).

| Subcommand | Duty / key flags |
|---|---|
| `serve` | Starts the REST / MCP(http) / Web UI server (`--config` is the server-side TOML; defaults bind `0.0.0.0:8420`, `./data`) |
| `local` | Per-machine stdio MCP gateway + `/mcp` http reverse proxy (default `127.0.0.1:8421`), forwarding uniformly to serve |
| `save <TEXT>` | Writes a memory (always pending review; `--type` / `--title` / `--scope` / `--tags`; on success prints the ULID on the last line) |
| `search <QUERY>` | Retrieval (`--type` / `--scope` / `--limit` default 20 / `--csv` / `--json`; default table output includes the id column) |
| `get <ID>` | Reads one memory by ULID, prints JSON; a miss exits with code 1 |
| `index` | Prints the scope index view (MEMORY.md list text; `--scope` default `personal:default`, `--max-lines` default 200) |
| `export` | Markdown escape hatch: exports by connecting directly to the data directory, bypassing REST (sqlite only — the PG escape hatch is pg_dump; `--with-transcripts` appends T0 raw transcripts) |
| `gen` | Generated artifacts: `--target agents-md \| cursor-rules` required (semantics in the generated-artifacts section of [docs/architecture.md](architecture.md)); `--project` / `--machine` / `--agent` are the injection routing keys |
| `config` | Client config management: `init` creates the skeleton / `show` displays it / `set <KEY> <VALUE>` (auth_token shows only the last 4 digits, redacted) |
| `doctor` | Connectivity self-check: REST /api/index + MCP /mcp initialize handshake; any failure exits with code 1 |
| `embed` | Vector backfill (calls `POST /api/admin/embed-backfill` over REST, the server holds the embedder; idempotent; `--batch` default 32) |
| `import <AGENT>` | Agent session history import (`--path` / `--since` / `--limit` / `--dry-run`; idempotent and replayable, goes through `POST /api/capture`; support matrix in [docs/integrations.md](integrations.md)) |
| `pull` | Pulls the shared-memory OKF file tree — offline retrieval fallback (snapshot-view semantics; `--out` defaults to `[client] shared_cache_dir` → `~/.lingtai/shared-cache`) |
| `watch` | Cross-machine bidirectional sync of the auto memory directory (`--dir` / `--debounce-ms` default 2000 / `--pull-secs` default 30; on startup pull first, then push) |
| `eval` | Retrieval quality evaluation (spawns a temporary serve without touching the real store; recall@k / MRR; full flag set in [docs/testing.md](testing.md)) |
| `login` | LDAP credential exchange (M50): prompts for username (visible) + password (hidden read, or the `LINGTAI_PASSWORD` env for CI — never argv) → `POST /api/auth/login` → the issued token lands in `[client] auth_token` (reusing the `config set` write path; a missing config file starts from the skeleton — no `config init` needed on a fresh machine); `--label` defaults to `hostname -s`; the stdout confirmation prints username/label/token last-4 only (never the full token); any failure (401/403/404/503/network) exits 1 with the existing token untouched |
| `install <TARGET>` | One-shot client wiring (`claude-code`: MCP registration `~/.claude.json` + hook scripts `~/.lingtai/hooks/` + hooks wiring `~/.claude/settings.json` + memory spec `~/.claude/CLAUDE.md` marker section; `codex`: `[mcp_servers.lingtai]` in `~/.codex/config.toml`; `cursor`: `mcpServers.lingtai` in `~/.cursor/mcp.json`) — stdio `lingtai local` with the binary's absolute path, credentials stay in `~/.lingtai/config.toml`; does not read client config (pure wiring); idempotent; landing points in [docs/integrations.md](integrations.md) §4.6 |
| `uninstall <TARGET>` | Symmetric teardown — removes exactly what `install` wrote (user's other configuration untouched; nothing installed = idempotent no-op) |

`--type` takes five values: `episodic | semantic | procedural | feedback | user`. The three `config` subcommands are in the table row above. Client config lives at `~/.lingtai/config.toml` (`[client]` seven keys: server_url/gateway_bind/auth_token/memory_dir/shared_cache_dir/watch_scope/default_user — key table in [docs/configuration.md](configuration.md)).


