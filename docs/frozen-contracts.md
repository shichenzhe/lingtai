# Contracts — Restructure Era (2026-12-02 onward)

English | [简体中文](frozen-contracts.zh-CN.md)

> **Authority change**: LingTai is unpublished; per ruling D2 (2026-12-02, see
> `docs/archive/specs/2026-12-02-lingtai-ddd-restructure-design.md`) all former freeze
> clauses are lifted. This file now records the era's contract surface and the
> design rulings that survive on their merits. The old freeze text lives in git
> history.

## The gate (every batch)

1. `scripts/test-all.sh` rc=0 (four stages — workspace tests / examples /
   clippy / fmt; colima PG + LDAP matrix up; 2h budget), `cargo clippy
   --workspace --all-targets -- -D warnings`, `cargo fmt --all -- --check`,
   `scripts/accept-m3.sh` green. Changes to `static/`, the `/app`, `/static`,
   `/login` routes, or the OAuth authorization flow additionally run
   `scripts/ui-verify.sh` (browser-level; not part of test-all).
2. **Zero behavior drift for structural batches**: batches 1-13 move and
   reorganize code; observable behavior must stay byte-equivalent (existing
   tests green, unchanged in meaning). Test *reduction* happens only in batch 14
   under ruling D3.
3. Wire faces change per the spec §5 tables as **announced breakage, never silent drift**: batch 11
   landed the MCP tool renames; batch 12 turned the config example into the full-key reference
   config and renamed the serve crate (lingtai-serve → lingtai-server — three startup log lines
   changed with it; REST paths, MCP wire, config keys, and persisted keys byte-identical); CLI
   command names remain batch 13's face.
4. **Announced wire corrections** (description text only — tool names and parameter
   shapes untouched): 2026-12-10 — `skill_list` / `skill_read` descriptions name the
   real CLI command `lingtai generate --target skill-md`, replacing the retired
   `lingtai gen` wording that exemption EX-4 had kept (architecture.md §10) — both
   tools and that target were retired on 2026-12-14 (see item 8).

5. **Announced additive keys and one semantic change** (2026-12-13, the `occurred_at` batch): additive keys — `MemoryDto.occurred_at` (always present), `occurred_at` on `memory_add` / REST save / PATCH / upsert-by-source, the 13th version-snapshot key, `occurred_at:` in the mirror export. Semantic change with an unchanged shape — `since` / `until` filter on the business event time (`occurred_at`; rows without one fall back to `created_at`) instead of `created_at`; the `memory_search` / `memory_add` descriptions changed accordingly (text only).

6. **Announced additive answers on the login face** (2026-12-13, the failed-login throttle batch): `POST /api/auth/login` answers 429 + `Retry-After` + `{error, retry_after_secs}` once the per-account or per-client-address window threshold is reached (defaults 10 / 30 in 900 s, on whenever `[auth.ldap]` is configured; `0` switches a dimension off) — a new status on an existing endpoint, so a client that handled only 401/403/404/503 must now treat 429 as retry-later; the form face keeps answering 303. Additive audit shape: `user.login_failed` gains the `reason:"invalid_credentials"` payload (`username`, `ip`, `face`, `blocked_by`).

7. **`GET /api/graph` and the `/app/graph` page withdrawn; three config entries and one secret flag removed** (2026-12-14, Occam batch C): the memory-edge graph (the dream link pass, the `memory_edges` read/write chain, and the Apache AGE / Neo4j query projections) was retired in one step, with no deprecation window and no MCP wire change — item 3's principle (wire faces change only as announced breaking changes, never by silent drift) has no provision for withdrawing a route, so the withdrawal is recorded here as a sanctioned deviation of the same kind as batch B's MCP exception below. The entity-graph routes are untouched: `GET /api/graph/entities` keeps its path (renaming would be pure ripple) and answers as before. In the same batch the config entries `storage.postgres.graph_backend`, `[storage.graph]` (with its `neo4j` sub-table), and `[dream.link]` were deleted — a stock config that still carries one fails at startup naming the key; **both sample configs carried `graph_backend = "relational"` and a live `[dream.link]` section**. `/api/system/config` lost the `neo4j_password` flag from `auth.secrets` (configured booleans only, as before). Replacement path: memory-to-memory adjacency is no longer a product surface — `GET /api/graph/entities`, `/app/entities`, and the `graph_hits` block carry the entity graph. The `memory_edges` table stays in the schema, unwritten; dropping it is a recorded debt. Record: `docs/archive/specs/2026-12-14-occam-c-memory-graph-retire.md`.

8. **CLI target `lingtai generate --target skill-md` and the MCP tools `skill_list` / `skill_read` retired; the `[mcp] skills_supply` default flipped off** (2026-12-14, Occam batch D): the channel carrying procedural memories to Agents converges on one — the session-start hook's skill catalog + `memory_get` for the full text — and native MCP skills (`io.modelcontextprotocol/skills`) become explicitly opt-in. The MCP toolset goes from twelve to ten — calling `skill_list` / `skill_read` gets unknown tool; `--target skill-md` is rejected by clap; the default capability bits no longer advertise skills / resources / list_changed / subscribe, the four supply methods answer `method_not_found`, and an explicit `skills_supply = true` restores them. The session-start hook's two catalog blocks (skill catalog, due reminders) now start each row with the bare memory id, so the output of `lingtai skills` and `lingtai due` no longer carries the `lingtai-` prefix. `.claude/skills/lingtai-*` directories written earlier are no longer cleaned up by any tool, and an installed hook copy keeps pointing at the deleted tools until `lingtai install claude-code` is re-run. Replacement paths and upgrade notes: `docs/integrations.md` §3.4 and the upgrade subsection of `docs/deployment.md`. Record: `docs/archive/specs/2026-12-14-occam-d-skill-channels.md`.
9. **Two config keys removed and the dream audit pass retired** (2026-12-15, Occam batch F): `[dream] audit_sample` and `[governance] audit_auto_confidence` were deleted — a stock config that still carries one fails at startup naming the key (``unknown field `audit_sample` ``). Both sample configs carried `audit_sample = 20` as an effective line until this batch, so a deployment set up from either sample hits this on upgrade (`audit_auto_confidence` was a comment line in both). The audit pass's judge moved in front of the write: encode adjudicates every candidate memory against its source transcript before storing it (the write-time check), so a contradictory-without-correction candidate lands pending with a `memories.added` event — a producer that kind did not have on the dream side before — and the `dream.encode` payload gains four additive keys (`check_checked` / `check_corrected` / `check_pending` / `check_errors`). Two event payloads gain additive keys on the two acted-on dispositions: a corrected candidate's `memories.approved` row carries `check` / `check_reason` / `draft_body`, a held candidate's `memories.added` row carries `check` / `check_reason`. `monitor.alert` gains the rule value `encode_check_error_ewma`. `/api/stats`'s dream segment keeps its six keys (`audit` is always `null` from here on — rulings item 2). No REST path and no MCP wire shape changed; the metric label `pass="audit"` is no longer produced (`pass="check"` replaces it), and a webhook subscribed to `dream.audit` no longer fires. Record: `docs/archive/specs/2026-12-15-occam-f-write-time-check.md`.
10. **Four announced breakages in one batch** (2026-12-16, Occam batch H): (a) the `lingtai generate` target set shrank to `agents-md | claude-md` — `--target cursor-rules` and `--target finetune-data` are rejected by clap (the `skill-md` precedent, item 8); the `docs/recipes/finetune-bge-m3.md` recipe was removed with the pipeline (the `.mdc` read side of `memory import` is untouched). (b) The `lingtai pull` subcommand was removed — clap rejects it, and the `client.shared_cache_dir` key was deleted with it; a client config that still carries the key fails to load naming it. (c) `GET /api/l0` was unmounted (route-layer 404), the `[gen]` section (`gen.l0` / `gen.l0_sessions` / `gen.l0_lines`) was deleted — a server config that still carries the section fails at startup naming it (**both sample configs carried the section until this batch**) — and the `session_summary` module, the `gen_cache` read/write contract, and the `pass="l0"` metric family were removed with the route; the `gen_cache` table stays in the schema, unwritten (the `memory_edges` precedent, item 7). (d) `[dream] promote` flipped to default `false` — no startup failure, but default deployments stop auto-promoting on upgrade; `dream.promote = true` restores it, and the loop keeps running with the stage short-circuited. The MCP `memory_add` description changed text-only: `type` is now optional with the default `episodic` (schema additive — an explicit `type` still parses, so no wire break). Upgrade notes in the deployment doc's upgrade subsection. Record: `docs/archive/specs/2026-12-15-occam-h-promote-generate-pull-l0.md`.
11. **Announced additive keys and one nullable widening** (2026-12-16, the handoff team-pool batch): additive keys — `to_team` on every handoff DTO (detail and slim list rows, `null` on directed notes) and on the `handoff.created` / `handoff.accepted` event payloads. Shape-preserving semantic changes — the inbox (`GET /api/handoffs?direction=in`, MCP `handoff_list`) now includes active notes addressed to a **team pool** the caller belongs to, and `to_user` is **nullable** (an unclaimed pool note answers `null`; a claim materializes it, a redirect rewrites it). A typed client that decodes `to_user` as a non-null string fails to decode an inbox containing a pool note as a whole — the session-start hook's handoff section silently disappears on such a client — so typed consumers must upgrade (the schema version moves with it: 28 → 29 SQLite / 29 → 30 PG, upgrade notes in the deployment doc). Record: `docs/archive/specs/2026-12-16-handoff-team-pool.md`.
12. **`POST /api/capture` additive key and PreCompact hook behavior change** (2026-12-16, compaction-boundary wake batch): the transcript payload gains an optional `compact` boolean (default false) — when true, a successful landing writes the `dream_state` key `wk:dream` and the dream scheduler runs a round as soon as it takes it (previously timer rounds only); CLI `session flush --enqueue` gains an optional `--compact`; `precompact.sh` now registers the current session before printing the index. An old serve ignores `compact` and an old CLI rejects `--compact` as an unknown flag (already swallowed inside the hook), so mixed versions are safe; re-run `lingtai install claude-code` after upgrading.
13. **Announced additive keys and the human-only pinned tier** (2026-12-17, the pinned tier): additive keys — `MemoryDto.pinned` (always present, bool; an older wire without the key reads as false), `pinned` on PATCH and upsert-by-source (passed → set, absent → kept; `null` counts as absent), the `pinned=true|false` list query parameter (combinable except with `source`), the 14th version-snapshot key `pinned`, `pinned: true` in the mirror export (written only when pinned, read back by that format only), the user-export jsonl's 18th key. Behavior notes — wire shapes unchanged: a proposal on a pinned target never auto-applies (the auto-review domain gate excludes pinned targets: MCP `memory_edit` / `memory_deprecate` and the REST proposal routes stay pending even in a personal library, the same class as team/project libraries and procedural rows), and dream never auto-archives a pinned row (equivalence-merge skips the pair; cross_check's supersede downgrades to new_suspect; upgrade's reconciliation skips the original — the Rewrite soft-invalidation linkage is not exempt). The `memory_edit` / `memory_deprecate` descriptions carry the added sentence "Pinned memories, team/project libraries and procedural memories always need a human reviewer." (text only). Non-wire faces that ride the flag: the session-start hook's pinned block (full-text injection with a budget; zero noise without pinned rows) and the CLI verbs `lingtai memory pin` / `unpin` / `pinned` plus `profile --exclude-pinned`. No MCP tool takes a `pinned` parameter — the agent face sees the tier but cannot set it (an integration holding `LINGTAI_TOKEN` can call the REST face, as on every REST write face). Record: `docs/archive/specs/2026-12-16-bench-l-pinned-tier.md`.
14. **Announced additive key on the status face** (2026-12-18, the pinned-apply-precondition batch): `POST /api/memories/{id}/status` takes an optional `expected_target_pinned` (bool) — the precondition for an informed approval of a pending proposal. An older server ignores the unknown key (the approval degrades to "no precondition"); a new server answers an approval without the key exactly as before. A mismatch answers 409 with the proposal and the target untouched; carrying the key on any path other than approving a pending proposal answers 400. The auto-review's apply now always carries "target unpinned", and a row whose `sources` carries a proposal pointer no longer enters the write-face confidence auto-approval (it stays pending; superseded by item 15 — such a write is now rejected outright) — so an applied event's `target_pinned: true` never comes from the two built-in automatic paths — only from an approval made outside them (informed consent is a property of the request, not of the actor; item 13's behaviour note is tightened, not changed: proposals on a pinned target never auto-apply). The apply transaction also rejects a proposal row whose target lies in another scope (422): approval rights are checked on the proposal row's scope, and the guard keeps that scope equal to the target's.
15. **Announced wire tightening on the write faces** (2026-12-19, the write-face pointer guard batch; the same day's widening from the two proposal families to the whole `lt:` namespace is item 16): a write whose `sources` carries a reserved pointer — an entry starting with `lt:`, the bare prefix and a nested prefix included — is rejected instead of being written (it used to land pending through save and `memory_add`, and active — or merged into the existing row — through upsert-by-source). REST save and upsert-by-source answer `400`, MCP `memory_add` (both forms) answers `invalid_params` — the check is made in the tool layer, so the `lingtai local` gateway does not turn it into the `internal_error` it gives an upstream rejection; the message names the offending entry and nothing is written. upsert-by-source rejects at the entry, before its existence probe. PATCH is unaffected (it reuses the row's existing `sources`). The proposal auto-review is unaffected: proposal rows are born only through `propose_*`. A forged row that predates these items stays in the ledger untouched: approval is still rejected by item 14's same-scope guard (422), and since item 16 its read paths are scope-bound too — the one-open-proposal mutex and the `proposal_target_pinned` backfill no longer reach across scopes for it; what remains is its place in its owner's review queue.
16. **The `lt:` namespace reserved whole — three announced wire changes and several shape-unchanged behaviour changes** (2026-12-19, the `lt:` namespace guard batch): (a) item 15's tightening widens from the two proposal families to the whole `lt:` pointer namespace — a `sources` entry (REST save, MCP `memory_add` in both forms) or a `source` (upsert-by-source) starting with `lt:` answers `400` / `invalid_params` and nothing is written; a bare `lt:`, an unknown family and a nested prefix are rejected the same way, the check is a case-sensitive prefix match (`LT:` is an ordinary entry, and so is an entry carrying `lt:` in the middle), the message reads `sources entry uses a reserved pointer prefix (the lt: namespace is system-owned): {entry}`, and on MCP it is made in the tool layer, so the `lingtai local` gateway answers `invalid_params` as well. The namespace is system-owned — its rows come only from capture, the dream passes and `propose_*`; the domain choke point (`MemoryService::add` / `update`) keeps guarding the proposal families only, because the dream passes land the other families through it. Unchanged by it: PATCH adds no pointer (it reuses the row's `sources`), `lingtai memory import` writes `import:` keys only (a mirror entry's original `sources` are not sent), and `propose_*` and the dream passes land pointer rows as before. (b) upsert-by-source answers `400` when `source` is blank after trimming (``parameter `source` must not be empty``) — a blank prefix used to match the whole library; its existence probe is a quiet read from here on (a row that merely shares the prefix is no longer touched). (c) `source_view`'s `kind:"memory"` entries gain the additive key `scope` (the pointed row's scope; present only when the pointed row is in the store — an older wire without the key is unaffected). Behaviour change with an unchanged shape: on the direct `/mcp` form a super-admin's or a no-identity session's `source_view` drill-down no longer touches the pointed row's `last_accessed_at` (it used to) — the read-back is a quiet read and those sessions skip the per-entry check, so they no longer read the pointed row aloud; a normal user's permitted drill-down still counts as one access on each pointed row, and a denied one touches nothing (on the direct form every entry is judged before any pointed row is read aloud); the gateway form is unchanged (its read-back goes through REST `GET /api/memories/{id}`). Also shape unchanged: a forged proposal row that predates item 15 no longer reaches across scopes on the read paths — the one-open-proposal mutex and the 409's `existing_proposal_id` count only a pending proposal in the target's scope, and `proposal_target_pinned` (single GET and list) reads `false` for a target in another scope; and the REST single-row GET's default branch now judges the read right before it reads a row aloud (a denied request touches no `last_accessed_at`; the 404 / 403 order and the success response are unchanged). No data is migrated: stock forged rows stay in the ledger, and the only effect left is a pending one's place in its owner's review queue (the admin of that scope archives it).
17. **Authorize before side effects + recency hygiene — no wire change, several shape-unchanged behaviour changes** (2026-12-19, the authorize-before-side-effects batch): `last_accessed_at` is the recency signal, and the store has two row reads — an aloud read (`get_memory`, which stamps it) and a quiet read (`get_memory_quiet`). (a) Row fetches that judge a role now take the row quietly first and read it aloud only after the judge passes — the tool layer's by-id precheck (`source_view` / `memory_edit` / `memory_deprecate` / `reminder_ack`), `memory_get`, the direct form's proposal gate, and the three REST write faces (`PATCH /api/memories/{id}` and the two proposal routes, through one `row_for_write` gate that re-judges on the scope the aloud read returns): a denied request touches no row's `last_accessed_at`, a permitted read or edit still counts as one access; the 404 / 403 order, the write faces' 404 body and every success response are unchanged. The backend contract `MemoryBackend` gains the quiet read `get_quiet` (18 methods; direct form `get_memory_quiet`, gateway form a delegate to `get`). (b) `reminder_ack` on the direct `/mcp` form no longer touches its target row (it used to through the precheck — it now matches the REST ack). (c) Maintenance reads are quiet from here on — re-embedding (inline and backfill), the review queue's side snapshots (`GET /api/conflicts`), the dream cross-check's neighbor fetch and the graph hits' source-status lookup, all four of which used to read aloud: with an embedder configured, a row written with an inline re-embed (REST save `POST /api/memories` — the face the `lingtai local` gateway's `memory_add` and the CLI's `memory add` write through — MCP `memory_add` on the direct form, REST upsert-by-source, the dream passes' output, an applied edit proposal) no longer carries `last_accessed_at` at birth (its birth recency boost is gone until it is searched up or read with a right), a backfill run no longer flattens the access history, and listing the queue no longer refreshes the two sides. What still writes `last_accessed_at`: search hits (the engine's asynchronous write-back — plus the per-hit read-aloud REST `/api/search` and the direct form's `memory_search` do to fill the DTOs, a known redundancy), a permitted single-row read, a permitted edit taking its row. (d) One failure answer changes: when only that side-effect read of a `source_view` drill-down fails, the direct form returns the aggregated response and logs a warning instead of failing the whole call with `internal_error` (the rows after it are still read). No data is migrated and no stock `last_accessed_at` is rewritten — stamps written by the old maintenance reads stay as they are.
18. **Recency anchor settled + search backfill quiet + retention exemption bound to the owner — no wire change, three shape-unchanged behaviour changes** (2026-12-20, the recency creation-anchor batch): (a) the recency term of the ranking formula (`final = base × (1 + w_r·exp(−Δdays/τ) + w_c·conf)`) is measured from the **recency anchor** — the latest parseable of `last_accessed_at` / `created_at` / `modified_at` (a row whose three are all unparseable has no anchor and no term; `last_accessed_at` is still written by real access only, per item 17) — so a newly written row starts with the strongest term and ages from its write time, where before it carried none until first accessed; formula and defaults are unchanged; settled by a pre-registered five-arm A/B on the LoCoMo memory arm (B vs A net +6 / +9, B0 vs A +34 / +17, both clear of the noise ruler and the random band — testing.md §2.15). (b) REST `GET /api/search` fills its hit rows through one quiet-read choke point — the per-hit row fetch no longer stamps `last_accessed_at`; on that face only the engine's hit write-back does (response shape unchanged; the direct form's `memory_search` still reads aloud per hit — known redundancy, follow-up list). (c) the transcript retention "referenced" exemption is bound to the transcript's owner: the referencing active row must sit in the owner's own `personal:` scope family (`personal:<owner>`, or `personal:<default_user>` for the trust-mode owner `default`, each optionally with a third segment); a reference in another ledger or a `project:` / `team:` scope exempts nothing — stock forged rows stay in place and from now on exempt only their own owner's transcripts. Consequence on upgrade: a deployment that renamed `[dream] default_user`, or that carries stock cross-owner `lt:t:` reference rows, purges on the first retention round after upgrading the expired transcripts the exemption used to keep (irreversible) — export first (`lingtai memory export --with-transcripts`; on PG `GET /api/export?with_transcripts=1`). The owner↔scope mapping single source moved down to `lingtai_types::pointer` (`scope_of_owner` / `owner_of_scope_with_default`; dream's same-named functions delegate); the store contract's two retention methods take `default_user` (the scheduler passes `[dream] default_user`). No config key, no wire field, no migration.

19. **Direct-form `memory_search` backfill is a quiet read — no wire change, one shape-unchanged behaviour change** (2026-12-20, the direct-search quiet-backfill batch): the direct `/mcp` form's `memory_search` fills the hit rows' DTOs through one quiet-read choke point (`hit_dtos`), so on that face a hit row's `last_accessed_at` now comes from the engine's hit write-back alone — it used to be written a second time by the per-hit read-aloud that filled the DTOs (the redundancy item 17 (c) named for both search faces and item 18 (b) left open on the direct form; closed here). One observable difference: on this face an access time is now best effort — it lands when the engine's asynchronous write-back lands, so a failed write-back, or a task still queued when the process exits, loses that access, where before a successful request had already written it synchronously. The response shape is unchanged (`MemoryDto` carries no `last_accessed_at`) and so is visibility — the rows the backfill fetches are the hits the engine already filtered on the caller's view, and the backfill does not re-judge the scope (as before, the same as REST `/api/search`). Not touched: the gateway form (its `search` goes through REST `/api/search`, quiet since item 18 (b)) and `source_view`'s read-aloud on the pointed rows. No config key, no wire field, no migration. Record: `docs/specs/2026-12-20-direct-search-quiet-backfill.md`.
20. **Announced additive key and a structured failure code on the batch face** (2026-12-20, the review-approve pinned-precondition batch): `POST /api/memories/status-batch` takes an optional `expected_target_pinned` (bool) — the same semantics as item 14, but it applies only to items that approve a pending proposal (a batch is heterogeneous; the other items ignore it and are not rejected with a 400; a batch without the key behaves exactly as before). `true` is the informed approval of a proposal on a pinned target — the proposal applies, the target is rewritten and the pin stays; the Web UI's review page keeps such proposals out of the batch, so it is direct callers that use it. An `ok:false` item also carries a `code` (`forbidden` / `not_found` / `invalid` / `illegal_transition` / `stale` / `error`) and the `error` text is unchanged — the Web UI counts by `code` and never parses the text. Web UI: the review page's per-row and batch approvals now send the key (the same informed confirm as the detail page), and the batch entry keeps proposals on a pinned target out of the batch.
21. **Announced wire tightening on the capture face** (2026-12-22, the capture-kind-namespace batch): `POST /api/capture` with a non-transcript `kind` whose first dot-separated segment is a server-owned event domain (the kind catalog's domain table — `memories`, `memory`, `dream`, …; derived from the table, so a kind the catalog does not list yet is refused too) now answers `400` with `{"error": "kind uses a reserved event domain (<domain>): <kind>"}` (the echoed kind is cut at 64 characters, with `…` appended when something was cut) and nothing is written — for every requester, super admins and the unauthenticated trust state included. Beforehand such a request appended the row as the requester's own event, and it reached the audit list, `/api/events`, webhook deliveries and MCP notifications. `kind="transcript"` and writer-chosen kinds outside the domain table are unchanged (the match is byte-exact — case- and whitespace-sensitive). No config key, no migration: forged rows that predate the upgrade stay in the ledger — read an audit row as the lead and the version chain as the fact. Record: `docs/specs/2026-12-22-capture-kind-namespace.md`.
22. **Webhook wildcard subscriptions match at a dot boundary — the wire is unchanged, one behaviour change on the delivery face** (2026-12-22, the webhook-wildcard-dot batch): a subscription `kinds` entry written `prefix.*` now matches only event kinds that start with `prefix.`. Beforehand it matched every kind that merely started with the `prefix` string, so a subscription to `memories.*` also received kinds such as `memories2.x` (the capture face admits writer-chosen kinds whose first dot-separated segment is not a server-owned domain). The request and response shapes are unchanged (`POST /api/webhooks`, `PATCH /api/webhooks/{id}` — `kinds` entries are stored as given) and no stored subscription is rewritten; the part after the dot may still hold further dots, an empty prefix (`.*`) still subscribes to every kind, and exact entries are untouched. To keep receiving a kind that the old string-prefix match had pulled in, add its exact entry, add its own `prefix.*`, or clear `kinds` (subscribe to everything). No config key, no migration. Record: `docs/specs/2026-12-22-webhook-wildcard-dot.md`.
23. **Vector rows carry a content hash — the wire is unchanged, three shape-unchanged behaviour changes** (2026-12-23, the vector-content-hash batch): (a) a re-embed lands as a conditional write instead of an unconditional overwrite — a row rewritten or deleted between the read and the write is left alone (when two content writes interleave within one embedding's duration the earlier writer's late vector no longer overwrites the later writer's); the signature of `embed_memory` and its warn-only failure semantics are unchanged. (b) The backfill (`POST /api/admin/embed-backfill` without `force`, the `lingtai embed` CLI, the `search.backfill_secs` scheduler) besides filling missing rows recomputes stale vectors — rows whose hash no longer matches the row; the response shape and the four counters are unchanged (stale rows count in `embedded` / `errors`). (c) Vector rows written before the upgrade carry no hash and are not recomputed — run `lingtai embed --force` once to clear them or to bring the whole library under hashes. Schema versions SQLite 30 → 31 / PG 31 → 32 (a library left at the old version is refused by the minimum-version gate; the hand recipes are in [deployment.md](deployment.md) §4.3); no config key. Recorded in `docs/specs/2026-12-23-vector-content-hash.md`.
24. **Announced additive key on the rollback face and two announced wire tightenings** (2026-12-23, the rollback-precondition batch): (a) `POST /api/memories/{id}/rollback/{version_no}` takes an optional JSON body `{ "expected_latest_version": <integer> }` — the caller states the newest version number on the row's version chain as seen when confirming; the rollback transaction compares it inside the transaction, after the row lock and before the row is written back, and answers `409` with `{"error": "memory <id> moved on: latest version is <actual>, expected <expected>"}` on a mismatch, writing nothing. An empty body, `{}` or a `null` key means no precondition — requests without the key behave exactly as before. A body that does not parse as that object (a non-integer value included) or a negative value answers `400` (`invalid rollback body: …` / `expected_latest_version must be a version number (>= 0), got <n>`) and is never silently treated as "no key"; a JSON sequence such as `[5]` parses as the same object (serde's default, as on the other struct-body endpoints). (b) A rollback that would take an applied proposal row — a row carrying an `lt:edit:` / `lt:deprecate:` pointer whose version chain has the reserved-reason snapshot (`"proposal applied"`) — out of the archived state now answers `422` (`proposal <id> was already applied: it is final and cannot be rolled back to a non-archived state (undo on the target row's version chain; a new change needs a new proposal)`) with the row, its chain and the target row untouched; rollbacks to archived-state snapshots of that row stay allowed. Beforehand the endpoint revived such a row into a pending proposal that could be approved a second time — only the Web UI withheld the entry points. A stale view is answered first (`409`). (c) The route now reads the body: a body over the framework default of 2 MiB answers `413` and rolls nothing back — beforehand the body was not read and such a request rolled back as usual. The `413` is the body-limit rejection before the handler, so it comes before the role check inside the handler: a non-admin gets `413` too, while an unauthenticated request is still answered `401` by the authentication middleware outside the handler. No config key, no migration; the Web UI's "Restore" and "Roll back here" send the key. Record: `docs/specs/2026-12-23-rollback-precondition.md`.

25. **Announced wire tightening on the approval face — the wire is unchanged,
  one behaviour change** (2026-12-24, the apply-applied-guard batch):
  approving a pending proposal row whose version chain already carries the
  apply transaction's own archive snapshot (reason `"proposal applied"`)
  now answers `422` (`{"error": "proposal <id> was already applied: it is final and cannot be applied again (undo on the target row's version chain; a new change needs a new proposal)"}`)
  on `POST /api/memories/{id}/status`, and a per-row
  `{"ok": false, "code": "illegal_transition"}` result on
  `POST /api/memories/status-batch` (the batch itself still answers 200);
  the proposal row, the target row and both version chains are untouched.
  Beforehand such a row — one that reached pending again before the rollback
  guard of item 24 — was approved like any live proposal and put the same
  change on the target row a second time; since that guard no new ones are
  produced. The check runs right after the pointer check, before the target
  row is read, and takes no lock. The Web UI detail page gives such a row
  the "Applied" tag and no "Approve" button; the review queue has no
  version chain and relies on this answer.
  Record: `docs/specs/2026-12-23-apply-applied-guard.md`.

26. **Announced additive key on the status face and its per-row form on the
  batch face — compared inside the apply transaction under the proposal row's
  lock** (2026-12-29, the proposal-version-precondition batch):
  `POST /api/memories/{id}/status` takes an optional `expected_proposal_version`
  (integer) — the caller states the newest version number on the proposal row's
  own version chain as seen when confirming (0 for a proposal nobody edited
  since it was proposed); the apply transaction compares it after taking the
  proposal row's lock and before the pin check (after the target row is read),
  and answers `409` with
  `{"error": "proposal <id> changed since review: latest version is <actual>, expected <expected>"}` on a mismatch,
  writing nothing. A request without the key behaves exactly as before (no
  comparison); a negative value answers `400`
  (`expected_proposal_version must be a version number (>= 0), got <n>`); the
  key carried on any path other than approving a pending proposal answers `400`
  (as the pinned key of item 14); a non-integer value is rejected by the body
  parser with `422`. On `POST /api/memories/status-batch` the per-row form is
  `expected_proposal_versions` — an object `{id: version}` (a content version is
  per proposal row, so the pinned key's single scalar cannot carry it) that
  applies only to the items it names that approve a pending proposal; a mismatch
  is a per-row `{"ok": false, "code": "stale"}` result (the batch still answers
  200); entries for ids outside the batch or for other items have no effect on
  the per-row comparison; a negative value anywhere in the object rejects the
  whole batch with `400` before any item is processed. Lock order on PG: the
  apply's first lock point is still the target row (unchanged from before) — the
  transaction reads the proposal row once without a lock to get the target id,
  locks the target row, then locks the proposal row and re-reads it; the pending
  check, the pointer re-check, the applied guard and the version comparison all
  use that locked copy, so two concurrent approvals of one proposal serialise on
  the target row and the loser is refused at the pending check — same `422` text
  as before (`proposal <id> is not pending (got archived)`), a different point
  in the transaction; the order target row → proposal row matches per-user
  purge's multi-row `DELETE` (heap order) and shares no cycle with the
  single-row locks of PATCH / propose / rollback (residual on the purge side:
  when heap order and id order disagree a cycle is still possible in theory —
  PG's deadlock detector aborts one side with `500` and both sides can be
  retried; pre-existing). The compared number is read after the proposal row's
  lock: a snapshot committed by a transaction that held the proposal row is
  seen. The auto-review's apply carries no version (`None`). Web UI: the detail
  page sends the newest version off the version chain it shows (as of page load)
  and does not open the approve dialog when that chain could not be read; the
  review page's per-row and batch approvals read
  `GET /api/memories/{id}/versions` before the dialog (a quiet read), then
  re-read the row and refuse when it no longer matches the loaded list row
  (`changed after you saw it`) or cannot be read — so the token covers from the
  list load to the confirm, not only from the chain read. No config key, no
  migration.

27. **Announced additive endpoint and event kind on the archived-row face —
  no wire change to any existing route** (2026-12-30, the archive-restore
  transition batch): `POST /api/memories/{id}/restore` is a new route that
  takes an archived row out of the archived state by flipping only the status
  bit — the target status is the row's status in the archive action's own
  snapshot (a proposal row still pending at archive time returns to
  `pending`, a `conflict` row to `conflict`; `active` when the chain holds no
  earlier non-archived snapshot — a row archived at birth and then edited in the
  archived state returns to `active` as well) and every post-archive edit stays (title / body / tags /
  type / scope / confidence / the pin flag / sources — the difference from
  rollback, which overwrites the whole row from a snapshot). The current row
  is snapshotted first with the reason `restore from archive`; the new event
  kind `memories.restored` (`{memory_id, from_status, to_status}`, `from_status`
  always `archived`) is written in the same transaction (a restore whose event
  cannot be written fails as a whole; on PG the restore runs in the event
  write-order lock domain with the 5-second row-lock wait cap). The route
  takes the same optional JSON body as rollback — `{ "expected_latest_version":
  <integer> }`, compared inside the transaction after the row lock, `409` on a
  mismatch with
  `{"error": "memory <id> moved on since it was read: latest version is <actual>, expected <expected>; nothing was restored"}`,
  `400` for a body that does not parse (`invalid restore body: …`) or a negative
  value — and the same gate (admin on the row's scope; `403` before `400`
  before `404`). A row that is not archived answers `422`
  (`memory <id> is <status>, not archived; only archived rows can be restored`)
  with nothing written; an applied proposal row (item 24 (b)) answers the same
  `422` as rollback; a stale view is answered first (`409`). The response is
  the restored row in the rollback endpoint's DTO. `memories.restored` joins
  the `/api/events` whitelist (eight kinds), the `/api/audit` kind whitelist
  (68 kinds) and the kind catalog (zh "归档记忆已恢复" / en "Archived memory
  restored"), and is supply-relevant for the MCP listen loop (six kinds).
  Subscriptions to `memories.*` receive the new kind without changes; an older
  server answers the new route with the route-layer 404. The Web UI detail
  page's "Restore" on an archived row sends this restore transition since
  2026-12-30 (the same day's follow-up batch; before that it sent the
  rollback endpoint, which undid post-archive edits) and the audit page
  summarises `memories.restored` as
  `<memory short id> Restored from archive: {from} → {to}`. The generic status
  path still refuses `archived → *` (422). No config key, no migration.

28. **Announced additive keys on the memory read faces, a quiet-read parameter,
  and a face-name correction in a 403 body** (2026-12-30, the role-presentation
  and quiet-read batch): (a) additive keys — `GET /api/memories/{id}` (the
  default branch and `?quiet=true`) and every row of the `GET /api/memories`
  list carry two more optional keys: `viewer_role` (the requester's effective
  role on the row's scope — `reader` / `writer` / `admin`, from the same
  `role_for` and the same guard snapshot as the authorization decision, `admin`
  always in the unauthenticated trust state; the Web UI shows or hides its
  action buttons from it and never copies the role decision) and
  `proposal_applied` (only on archived rows carrying a proposal pointer,
  boolean — `true` when the version chain holds the reserved-reason snapshot the
  apply transaction wrote; the same rule as the versions endpoint's structured
  key; the list page renders its end-state tag from it). The `?at=` history
  read, PATCH / save / proposal responses, search and the due catalog, and both
  MCP forms do not carry them (the rest gateway strips them, direct never sets
  them). (b) `GET /api/memories/{id}?quiet=true` — a look-only quiet read: it
  does not touch the row's `last_accessed_at` and the response has the same
  shape as the default read (a proposal row still backfills
  `proposal_target_pinned`); the authorization order is unchanged (`reader` is
  judged right after the quiet read; a row that cannot be read still answers
  403 / 404); with `at` present `at` wins; the parameterless default read still
  feeds recency. The review page's pre-batch re-read and both pre-confirm
  re-reads of a live proposal row use it; the MCP gateway form's quiet reads
  (`MemoryBackend::get_quiet` — `memory_get`'s pre-judge read and
  `ensure_identity_row`'s role precheck) go through it too (2026-12-30 fix
  round; they used to delegate to the default aloud read). (c) **Face-name
  correction in a 403
  body (handled as a typo fix — it touches the "protocol-layer English is a
  stable contract" rule, recorded here)**: the 403 body `/api/webhooks*` and
  `GET /api/export` answered for a non-super-admin used to be
  `{"error":"forbidden for scope users as admin"}` — the face was misnamed
  `users`; since 2026-12-30 it is `forbidden for scope webhooks as admin` /
  `forbidden for scope export as admin`. The decision (super admin only; the
  unauthenticated trust state passes) and the status code are unchanged; no
  code in the repository matched on the old sentence.
29. **A parameter description on the MCP write tool, and a wait before exit on
  graceful shutdown** (2026-12-30, the backlog-sweep batch): (a) `memory_add`'s
  `inputSchema.properties.sources` carries one more key, `description` —
  additive: only the parameter's description text is added (provenance strings;
  entries starting with `lt:` are rejected and must never be passed); the
  tool-level description and the rest of the schema are unchanged, and both MCP
  forms serve the same schema; no parameter was added, renamed or made
  required, and the server-side `lt:` rejection is unchanged. (b) serve's
  graceful shutdown waits, after draining HTTP and only when the drain
  succeeded, up to 2 s for in-flight search write-backs
  (`SearchEngine::wait_touches`) — a behaviour change, not a wire change:
  nothing in the REST / MCP wire differs, `last_accessed_at` is merely less
  often left stale after a stop; a drain timeout skips the wait, so the
  worst-case stop time stays at the 10 s drain window; a second SIGINT/SIGTERM
  during either stage (drain or write-back wait) still exits immediately.
30. **The entity source check's counters, an agent-facing /login notice under auth-off, and the three rewritten `memory_add` parameter descriptions** (2026-12-31, the second clearing round): (a) the entity pass's report and its `dream.entity` event payload gain three additive counter keys — `check_blocked_entities` / `check_blocked_relations` / `check_failed` (the write-time source check itself is a fail-open gain, not a gate: a failed judging call stores the candidates and counts `check_failed`; consumers that ignore unknown keys see no change); (b) with auth off entirely, `GET /login` renders a static bilingual notice page with **200** — a behavior change on a browser navigation face (it answered 404 before); no API wire change; (c) the Web UI's 401 handling yields when the user is mid-input (a relogin bar instead of the automatic redirect) and the redirect to `/login` now carries `next` — UI behavior, no wire change; (d) the `memory_add` `inputSchema.properties` descriptions for `confidence` / `expires_at` / `trigger_at` are rewritten from developer notes into agent-facing text — the keys themselves are unchanged, the description strings differ (a client pinning the old text verbatim would notice).

## Design rulings that survive on merit (do not undo casually)

1. **No third retrieval road** (real-corpus A/B, frozen v4 devlog library:
   1342 memories, 8565 link edges, hybrid form, 219 queries):

   | Configuration | MRR | r@5 |
   |---|---|---|
   | Two-road fusion baseline | 0.8531 | 0.9725 |
   | Baseline + graph road (w=0.1) | 0.688 (-19.4%) | 0.9450 |
   | Baseline + graph road (w=0.3) | 0.6888 | 0.9450 |

   Both arms hurt equally, weight-independently — the third RRF road itself
   pollutes ranking. The `[search]` `graph_weight` / `edge_weight_floor` keys,
   the `graph_rank` explain key, and `rrf_add_road` therefore do not exist.
   The memory-edge layer was retired on 2026-12-14 (`memory_edges` stays in the schema, unwritten); the entity graph is the only graph surface.
   `graph_hits` deliberately consumes the graph **outside** ranking.
2. **`/api/stats` dream segment carries exactly six keys** (encode / audit / upgrade / merge / decay / quality — kept as a stable consumer surface; the former accept-m7 five-key lock lives here, extended by the additive `quality` key on 2026-12-08). Since the Occam batch A (2026-12) `decay` and `quality` are retired: both keys stay in the segment and are always `null` (no longer replayed from events). Since 2026-12-15 (Occam batch F) `audit` joins them — the key stays, always `null`, never replayed.
3. **Baseline semantics** (former accept-m1): save returns a ULID (last stdout
   line); REST save / MCP `memory_add` land pending first and reach active
   only by (a) human approval, (b) the auto-review policy — explicit
   `[governance] auto_approve_min_confidence`, or a default-injected min=0.5
   on unauthenticated deployments (auth chain not mounted) when the key is
   unset; with no confidence judge available the confidence defaults to 0.5,
   so there non-procedural writes auto-approve in the same call (procedural
   writes are exempt; a failed judge call leaves the row pending) — or (c)
   dream's four auto-approve pipelines, which go straight to active with
   version-chain rollback + event audit as the safety net.
4. **Dual-backend equivalence**: identical behavioral semantics on SQLite and
   PG, locked test-by-test. This is the refactoring safety net and stays.

## Recorded MCP wire exceptions

The MCP wire invariant is "tool signatures and parameter shapes do not
change; new capabilities arrive as additive keys". These are the recorded
deviations from it — the three below plus one more of batch B's kind
recorded as item 8 of the gate list above (batch D's removal of two
tools, 2026-12-14):

- **`memory_search` return envelope**: the structured output used to be a bare
  `Vec<MemoryDto>` array. An array cannot take additive keys, so the envelope
  became an object — `{hits, graph_hits?, transcript_hits?, retrieval?}`
  (absent keys rather than empty values). Tool name, parameter names, and the
  hits-entry shape are untouched; legacy index-style consumers adapt via
  `.hits`.
- **`memory_search` parameters `since` / `until`** (optional, added with M99;
  RFC3339 with timezone, closed interval on the business event time `occurred_at` — rows without one fall back to `created_at`; until 2026-12-13 it was `created_at` — same semantics as
  REST `/api/search`).
- **MCP tools 14 → 12 and two REST routes removed** (2026-12-13, Occam
  batch B): the tools `memory_feedback` and `session_capture` and the
  routes `POST /api/feedback` and `GET /api/feedback/summary` were
  withdrawn in one step, with no deprecation window. The invariant above —
  "tool signatures and parameter shapes do not change; new capabilities
  arrive as additive keys" — governs how existing tools evolve; it has no
  provision for withdrawing a tool or a route, so the withdrawal is recorded
  here as a sanctioned deviation. Replacement paths: a wrong or stale
  memory goes through `memory_edit` / `memory_deprecate` (gated proposals —
  human approval; since batch E personal-library proposals go through the
  same auto-review as new writes); session-text capture goes through REST
  `POST /api/capture` (`lingtai session ingest` and the session-end hook
  both post there). In the same batch `/api/stats` dropped the additive
  `feedback` segment and `auto_review.feedback_rejected`
  (`invalidation.by_feedback` stays as a historical reading — it replays
  past events), and the three config keys `[dream.feedback]`,
  `search.exposure_log`, and `governance.auto_invalidate` were deleted — a
  stock config that still carries one fails at startup naming the key.
  Record: `docs/archive/specs/2026-12-13-occam-b-feedback-retire.md`.
