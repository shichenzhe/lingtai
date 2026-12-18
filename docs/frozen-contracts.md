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
15. **Announced wire tightening on the write faces** (2026-12-19, the write-face pointer guard batch): a write whose `sources` carries a reserved proposal pointer — an entry starting with `lt:edit:` or `lt:deprecate:`, the bare prefix and a nested prefix included — is rejected instead of being written (it used to land pending through save and `memory_add`, and active — or merged into the existing row — through upsert-by-source). REST save and upsert-by-source answer `400`, MCP `memory_add` (both forms) answers `invalid_params` — the check is made in the tool layer, so the `lingtai local` gateway does not turn it into the `internal_error` it gives an upstream rejection; the message names the offending entry and nothing is written. upsert-by-source rejects at the entry, before its existence probe. PATCH is unaffected (it reuses the row's existing `sources`). The proposal auto-review is unaffected: proposal rows are born only through `propose_*`. A forged row that predates this item stays in the ledger untouched: approval is still rejected by item 14's same-scope guard (422), but its other side effects remain (a pending one stays in its owner's review queue and holds the one-open-proposal mutex on its target across scopes; one created active through upsert is searchable; for both the `proposal_target_pinned` backfill still reads the target).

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
