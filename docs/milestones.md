# Milestone Index (M1–M119 + DDD restructure batches 0–16 + the unnumbered batches through 2026-12-14)

> Nature: **a one-line-per-entry index** (theme + landing), not a narrative archive — the
> facts, ruling chains, and process detail behind each line live in `docs/archive/specs/` (design
> decisions), `.superpowers/sdd/` (implementation ledgers), and git history; on conflict,
> the code and the live docs/ panels are authoritative. Chinese counterpart:
> [milestones.zh-CN.md](milestones.zh-CN.md).

## 1. Product milestones (M1–M119)

| Milestone | Theme | Landing |
|---|---|---|
| M1 | Personal loop: core/serve/CLI/local gateway + full Claude Code integration (two-machine shared-memory acceptance) | spec §10 (agent-memory-hub-design) |
| M2 | Dream distillation pipeline + full tool integrations + UI edit/review/rollback + watch two-way sync (later removed — `lingtai watch` retired 2026-12-11) + vectors & reranker | spec §10 |
| M3 | Team phase-in + storage-backend abstraction (the SQLite/PG dual-backend contract takes shape) | spec §12.1 |
| M4 | KNN pre-filter dual track (pgvector SQL pushdown / sqlite-vec window expansion) + doctor backend probe header | sdd 2026-11-16-m4-followup |
| M5 | Third distillation tier + merge proposals + retrieval weighting | spec §12.2 |
| M6 | Memoization unified onto dream_state keys + backup snapshot atomicity (temp+rename) | sdd 2026-11-17-m6 |
| M7 | Memory lifecycle + light operations + pre-compression injection | spec §12.3 |
| M8 | API auth (bootstrap token) + decay-scan governance | spec §12.4 |
| M9 | L4 governance minimum: multi-user identity + scope ACL | spec §12.5 |
| M10 | Cross-ledger read filtering + gateway semantics cured | spec §12.6 |
| M11 | Evaluation infrastructure + memory safety + retrieval enhancements | spec §12.7 |
| M12 | Retrieval parameter calibration + write gating + profile induction | spec §12.8 |
| M13 | Time filtering + the L0 session-summary layer | spec §12.9 |
| M14 | Session-rewind soft invalidation linkage (paradigm A: rewrite flags old-source memories conflict) | spec §12.10 |
| M15 | Accounts into the DB + unified admin management (users-table credential primitives) | spec §12.11 |
| M16 | PG BM25 built in — pg_search (ParadeDB) | spec §12.12 |
| M17 | Query rewriting (BM25-side LLM keywordization) + the `--adopt` adoption track | spec §12.13 |
| M18 | Transcripts tenant isolation: owner column + capture identity injection + four consumer chains owner-scoped | spec §12.14 |
| M19 | Public-benchmark alignment: eval external-dataset loaders and offline conversion | spec §12.15 |
| M20 | PG single-writer serve guard (session advisory lock) | spec §12.16 |
| M21 | Graph phase: memory-edge model + link pass + retrieval-road fusion (the retrieval road later removed, R-GRAPH-AB negative) | spec §12.17/§12.44 |
| M22 | Hardening: same-scope clustering gate + edge weight threshold + test reinforcement | spec §12.18 |
| M23 | Graph visual search: AGE engine adapter and neighborhood query face | spec §12.19 |
| M24 | Neo4j GraphBackend — first dedicated graph DB | spec §12.20 |
| M25 | Guard-connection split-brain liveness probing | spec §12.21 |
| M26 | Reranker dual form (tei/cohere) + configurable rerank window | spec §12.22 |
| M27 | Retrieval calibration wave two: RRF road weights / rerank context / dual rewrite / recall window | spec §12.23 |
| M28 | Eval execution efficiency: thinking passthrough / warmup store / seeding concurrency | spec §12.24 |
| M29 | The QA-judge evaluation layer | spec §12.25 |
| M30 | Four-pipeline auto-approval + audit three-branch arbitration (manual QC narrowed to DELETE-class) | spec §12.26 |
| M31 | T0 look-through: pointer-resolution primitives + REST dual-semantics endpoint + MCP source suite | spec §12.27 |
| M32 | Organization: project sub-scope tagging on the production side + team profiles | spec §12.28 |
| M33 | Temporal QA enhancement — low-cost patch judged negative | spec §12.29 |
| M34 | `lt:e:` pointer cluster — layered drill-down chain completed | spec §12.30 |
| M35 | Real-corpus benchmark + time semantics (M33's negative overturned) | spec §12.31 |
| M36 | Type-routing A/B final evidence experiment — four-layer spec cleared | spec §12.32 |
| M37 | Closing batch of three: degraded-road type factor / eval per_query / encode warn output | spec §12.33 |
| M38 | per_query narrowing + encode parse-fail single retry | spec §12.34 |
| M39 | Encode type expansion: pure-AI pipeline T3 entry completed | spec §12.35 |
| M40 | Observability micro-batch: explain type_w dual road + sched parse_retried logging | spec §12.36 |
| M41 | MCP robustness trio: poison-pointer isolation / default_user propagation / direct identity | spec §12.37 |
| M42 | Small-pool quartet: run() anchor / constructor slimming / archived pinning / verification hardening | spec §12.38 |
| M43 | On-write cross-check: contradiction discovery at write time | spec §12.39 |
| M44 | Parallel double line: project-promotion pipeline (personal→project→team) + MMR diversity rerank (the MMR stage later removed, 2026-12-02 — judged negative on the real corpus) | spec §12.40/§12.41 |
| M45 | Deferred-pool trio: vectors_for batch port / BM25 token safety / run() anchor | spec §12.42 |
| M46 | Memory handoff (cross-session / cross-person knowledge transfer ledger) | spec 2026-11-24-m46 |
| M47 | Entity graph — the Mem0 consumption shape, LingTai implementation (graph-2.0 criterion-A user reversal) | spec 2026-11-24-m47 |
| M48 | Team visibility tiers (substr byte order / four ceiling closeouts) | merge 8e5d6a2 |
| M49 | Cluster roles | merge (incl. watch root-cause fix 51bd7dd) |
| M50 | LDAP login (four forms / multi-token v16 / login three faces) | merge d566cb7 |
| M51 | Agent self-edit proposals (gated proposal → human-approved single-transaction apply) | merge 3bc1e37 |
| M52 | Feedback signals (binary signal onto events + two-pass aggregation) | merge a6e77e3 |
| M53 | Transcript search (transcripts query face + summary projection) | merge 44a2d58 |
| M54 | Security hardening (TTL v17 / startup warnings / cookie Secure / nginx $uri) | merge bf7f4dc |
| M55 | Skill artifacts (gen skill-md third target) | merge 15ef8cb |
| M56 | User export / layered erasure (GDPR dual formats) | merge da26a8e |
| M57 | Entity aliases + as-of snapshot reads (alias table v18 / three-level same-judgment) | merge e9a023c |
| M58 | Public evaluation benchmarks (LoCoMo/LongMemEval direct read + token metering) | merge 2195e18 |
| M59 | Third-party import (ingest renamed + import five formats) | merge 424f909 |
| M60 | NL time parsing (rewriter dual product / TIME: line fail-open) | merge 6acbd81 |
| M61 | Guard retry (M20 half-open residue false-red cured) | merge f7178eb |
| M62 | Composite filtering (/api/search type/scope multi-value + MemFilter Vec) | merge 8703c90 line |
| M63 | install expansion (targets 3→5: gemini-cli + opencode) | merge 5a3b367 |
| M64 | Webhook egress (v19 table + pull-cursor delivery + HMAC) | merge 5f27f57 |
| M65 | pgsearch drop-order closeout (fields drop in declaration order) | merge (M62 IMP-1) |
| M66 | Harness field-order fix (M65 same-direction 3 lines) | merge |
| M67 | Embedding prefix (query_prefix applies to the query side only) | merge 9da929f |
| M68 | Per-user rate limiting (fixed window / token fingerprint key / 429) | merge b018aa0 |
| M69 | Webhook backoff + dead-letter (exponential backoff / skip-streak disablement) | merge 7084530 |
| M70 | Image-reference placeholders (fingerprint reference lines, payloads left in source) | merge 87e6e6a |
| M71 | Encryption at rest — deferred by ruling + deployment.md documentation fallback | deployment.md §5 |
| M72 | Webhook replay (replay cursor rewind for history) | merge 3ddd2b3 |
| M73 | MCP OAuth (built-in lightweight AS + PKCE + JWT fifth channel) | merge 20d6e17 |
| M74 | Docs ingestion (docs adapter, md) | merge 064bb1f |
| M75 | Ingest roots (`[ingest.roots]` three-state override cures the silent no-op) | merge 75ce57e |
| M76 | Tool-layer identity (MemIdentity clamping / eight-tool closure) | merge 2f348ee |
| M77 | Fine-tune data pipeline (finetune-data official-contract JSONL) | merge 805de97 |
| M78 | Operator gate cured (non-super-admin usable on own ledger write faces) | merge a8fce1f (M79 reversal d7aea5e / M80 actor linkage ee81226 on the same line) |
| M79 | Bootstrap-token OAuth "broken chain" reversal documented (authorize URL + token issuance flow) | d7aea5e |
| M80 | events quadruple actor linkage | ee81226 |
| M81 | refresh_token (OAuth authorization-code flow complete + rotate-on-use replay protection) | merge a697993 |
| M82 | LLM config expansion (chat_small discriminate routing + vision VLM) | merge 30e8082 |
| M83 | Transcripts retention (tombstone / hard default 30 days / two-tier exemptions) | merge 4b1b399 |
| M84 | Public-benchmark readings closeout (LoCoMo/lme six-class stratification + r@20 three-corpus cross-confirmation) | docs/testing.md §2.1 |
| M85 | Memory TTL (expires_at read-side dynamic invisibility + partial-index gate) | merge f0b9101 |
| M86 | Group-A governance pack (A2/A3/A4/A6/A7 seven tasks) | merge ee63ea0 |
| M87 | PDF ingestion (pdf-extract multi-segment chunking) | merge 7b0ef50 |
| M88 | Encoding two-way write-back (claude-md fifth target + marker-segment merged writes) | merge 62fbe52 |
| M89 | Entity-graph REST (seed+hops+in-subgraph degree, route 54) | merge 5904aa8 |
| M90 | One-command install distribution (install.sh/ps1 + release 5-target pipeline + vision hardening) | merge 8aa569f |
| M91 | Ablation-matrix finale (four mechanisms all negative / dual-track stable-positive on two corpora / distillation −37pp) | merge 819a8a9 |
| M92 | In-library skills direct read (skill_list/skill_read channel + renderer single-source) | sdd m92-skill-read-channel |
| M93 | Debt pack (five-line Minors cleared + M85 real defect fixed) | merge 6f9dd49 |
| M94 | rmcp upgrade (0.6.4→3.12, four zero-drift repairs) | merge e325361 |
| M95 | Skills supply face (skills/resources four methods direct-fed + subscription notifications) | merge ab79fcc |
| M96 | Prospective memory (trigger_at/fired_at + REST ack/due + reminder_ack) | merge 8feca11 |
| M97 | Bilingual i18n (Web UI + CLI dual-language + `lingtai-types::i18n` primitives + rust-i18n) | c9daa71 (the series' last commit on main — the original merge became unreachable in the history rewrite) |
| M98 | Observability base (`/metrics` Prometheus face + LLM token meters + eval latency keys + lenient judge arm) | merge 8155512 |
| M99 | Retrieval filters (MCP `memory_search` since/until additive keys + REST `tags=` multi-value — list SQL push-down / search candidate-side filtering) | merge 68bc5fb |
| M100 | Entity management face (R4-A3 — REST entities-admin four: listing/detail + manual alias link/unlink with provenance; role-tiered gates + `entities.alias_*` events + Web UI entities page) | merge d782391 |
| M101 | Governance UX pack (round3 §八 A5 four-step: dream full-auto opt-in `auto_invalidate` + audit contradictory confidence floor + veto loop with stats `invalidation` segment — plus C-batch: status-batch UI + `/api/me` self-service face + auth-fail audit `user.login_failed` + anonymous rate limit `rate_limit_anon_per_min`) | merge 6e720a7 |
| M102 | Write-surface atomic extraction (R4-D1: `extract_on_add` splits long bodies into N self-contained facts via LLM, all through the pending gates, raw body not stored, additive `extracted_ids`; fail-open fallback) + R4-D2 session image backfill (claude-code JSONL inline images ride `RawSegment.images`, raw bytes under `<data_dir>/imgraw`, shared describer+cache appends onto the M70-frozen placeholder lines — multimodal three-step closes) | merge a7db140 |
| M103 | Deployment ecosystem (R4-E1..E4: multi-arch Docker image on ghcr.io via the release pipeline + team ParadeDB compose sample + systemd unit with the fail-closed restart runbook + S3 offsite-backup and IM-webhook recipes + `memory import` mem0/openmemory formats) | merge ad653b8 |
| M104 | Memory-security narrative + public-caliber cross-reference (round5 b24, zero code: architecture §8.4 poisoning-defense matrix — the industry's four defense directions mapped to LingTai mechanisms plus the LingTai-specific untrusted-source row, signing ruled out by threat model; testing §2.1 industry public-readings table with the cognee-eval existence correction — every public LoCoMo number is a self-report; README/integrations poisoning lines) | merge 494700a |
| M105 | On-write cross-check supersede ruling hardened: same-slot doctrine + time-inversion guard in the sixth ruling (StaleBench's two conservative criteria productized; prompt v2 — same subject/same slot + event_date precedence, JSON contract byte-identical) | merge fa0b859 |
| M106 | encode redact awareness addendum — the root fix for the sensitive-zero-yield gap (the model-cognition side; final form M106c: self-explaining markers + system addendum + user-note prefix, 3/3 revived) | merge 6507be1 (+ a6a5966) |
| M107 | Review-loop pack — adjudication out of the black box (round7 R7-A/C: conflicts inline both-side snapshots + review dual-column compare card and keyboard flow + backlog badge) | merge 2fe979b |
| M108 | Provenance cross-links — clickable pointers + session-output reverse lookup (round7 R7-B) | merge 482c7d1 |
| M109 | Search-experience pack — URL-as-state + hit highlighting + filter paging (round7 R7-D/E) | merge 75b13d2 |
| M110 | Graph visualization — entity one-hop neighborhood subgraph (round7 R7-F; vendored cytoscape) | merge c8e31e7 |
| M111 | Version diff — adjacent-version comparison in the version chain + rollback summary (round7 R7-G) | merge ec2c05a |
| M112 | Global command palette — Cmd/Ctrl+K on any page (round7 R7-H, pure frontend) | merge a3317fa |
| M113 | Presentation polish pack — scope dropdown single-source + true totals + column sorting + relative time + empty-state CTA + stats daily bars + transcript segmentation (round7 R7-I+J+K) | merge 0cab951 |
| M114 | Write & feedback loop pack — memory creation form + search feedback scoring (round8 R8-A/B) | merge 91dee02 |
| M115 | Audit event browser — `GET /api/audit` + `/app/audit` (round8 R8-C) | merge 7a2fca6 |
| M116 | dream runs observability — the stats page's recent-runs segment (round8 R8-D) | merge 5532f23 |
| M117 | Navigation role pruning and discoverability — profile `is_super` + MENU pruned by role + the three retained pages in the nav (round8 R8-E) | merge 7c14d55 |
| M118 | System observability pack — system config/backup endpoints + `/app/system` page + stats five segments (round8 R8-F) | merge 7c5ec94 |
| M119 | Handoff agent consumption — note array-shape digest fix + `lingtai handoff inbox` + session-start handoff injection + MCP `handoff_list` / `handoff_get` / `handoff_accept` (read-first, idempotent accept, `done` stays human) | merge 9180aaa |

## 2. The DDD restructure and follow-up batches (batches 0–16, 2026-12-02 → 2026-12-06)

Authoritative spec: [2026-12-02-lingtai-ddd-restructure-design.md](archive/specs/2026-12-02-lingtai-ddd-restructure-design.md)
(rulings D1–D5: balanced comment cleanup / full contract unfreezing / true-redundancy +
parameterized tests / industry-granularity crate re-partition / plan-A domain-by-domain moves).

| Batch | Theme | Landing (merge) |
|---|---|---|
| b0 | Contract unfreezing kickoff: archive 12 scripts retired + frozen-contracts rewritten to the restructure-era wording + CLAUDE.md three sections planted | 6a128e0 |
| b1 | lingtai-types crate (model/query/pointer moved in) | a7100ee |
| b2 | lingtai-store crate (backend/sqlite/pg + 13 narrow views + contract culling) | a53a825 |
| b3 | Store dialect IR (query_ir/purge_ir) + sqlite migration two-phase fold | e72137a |
| b4 | lingtai-llm crate (chat/embed/rerank/config four ports, zero workspace deps) | 7e2df3d |
| b5 | lingtai-memory crate (events 12 constants + MemoryService/LedgerService + hooks ports) | 95846d3 |
| b6 | lingtai-search crate (SearchEngine seven stages + SearchTuning 13-slot convergence) | 44cede6 |
| b7 | Dream tidied (common seven-item single-source + PASS_ORDER master table + four renames) | 021111a |
| b8 | lingtai-graph crate (GraphBackend three impls + GraphService + hits) | bfad1b0 |
| b9 | lingtai-identity crate (AuthStep chain + login_core + OAuth AS + LDAP) | e8d9f48 |
| b10 | lingtai-ingest D1 comment cleanup (66 sites, all cleared) | be77410 |
| b11 | MCP tool renames (nine-suite new names onto the wire + dual-form coverage tests) | 124cf2d |
| b12 | Server domain split (src/api ten domains) + scheduler skeletonization (spawn_tick_loop) | a18615f |
| b13 | CLI noun-verb tree (16 vertices + args structs + eval axis split) | 3750c59 |
| b13b | core retired — the 12-crate end state reached (facade moved to memory + shims cleared) | 73db354 |
| b12b | Store large-file split (sqlite/ 17 + pg/ 16 two-layer + dual_tests 140 lifted) | 6bb4798 |
| b14 | Closing cleanup batch (see the closeout narrative below) | a290491 |
| b15 | Semantic correctness batch — rulings R-B15-1/2/3: default-visible set Active-only / no-auth auto-review floor 0.5 / L2 team generalize human gate (+ batch approve, outbox, 60s local gateway) | fa560a6 |
| b15b | Deferred trio closeout — A4b review pagination + proposal badges + 409 existing_proposal_id / B2 encode per-row fail watermark (3-strike cap) / C2 dims-drift startup warn + periodic embed backfill | c65dfa7 |
| b16 | Encode output-quality eval arm — `lingtai eval --encode-quality`: gold-corpus LLM-judge four-state scoring → three readings (gold_recall/precision/empty_case_pass), 19-case seven-kind gold (R-Q2 human-PR maintenance), `--draft-gold` drafting mode, readings never in CI (R-Q3); first reading 0.889/0.667/3/3 | aa207ce |

Batches 0–6 cite their per-batch commits on main: the original merge commits became unreachable when that stretch of history was linearized (the cited commits carry the same trees).

### Batch-14 closeout narrative (2026-12-05)

Batch 14 = the restructure's closing cleanup batch, seven tasks in series (T6→T1→T2→T3→T4→T5→T7):

1. **Old command-name tail cleanup** (25 sites: 21 rewritten + 4 blind-spot expansions + 2
   MCP-wire freeze exemptions);
2. **Full production comment-surface milestone-number cleanup**, 2724 sites (7 crates,
   80 files; 31 string-literal sites exempted and recorded);
3. **Event-constant prefix closeout** (two store constants renamed `EVENT_MEMORY_DUE/ACK` +
   the ten dream pass kinds const-ified, values byte-frozen + dual value locks);
4. **Naming and facade finale** (`stage_assemble_and_touch` renamed + engine.rs micro-extract
   holding the line-count limit + three exemptions recorded);
5. **Store governance pack** (backend.rs 3290 → the `backend/` seven-file vertical split +
   purge segment interlock + test-util feature gate + mcp/engine line-count gap-fill —
   **all production files across the repo now < 2000 lines**);
6. **Test slimming** (seven families table-driven under the assertion-set-equivalence lock +
   three structural items; **ruling D3's −15~25% estimate was corrected by measurement to
   the −0.7% true value as the end state** — criteria over numbers: zero literal-duplicate
   test bodies repo-wide + per-family assertion-equivalence mappings + llvm-cov six-domain
   non-decrease, a triple proof; readings in [testing.md](testing.md) §3.6);
7. **Docs finalization** (this milestones pair + CLAUDE.md final calibration +
   architecture/testing panels rolled + the EX-1..12 exemption face recorded + the
   `truncate_chars` text primitives unified into types::text).

The restructure ran with zero behavioral drift throughout (structural batches 1–13) plus a
controlled closeout (batch 14); every batch merged to main independently under the full
gate (test-all rc=0 + clippy -D warnings + fmt --check + accept-m3 green).

## 3. The unnumbered batches (2026-12-07 → 2026-12-14)

Milestone numbering continued inside round6/7/8 (§1); the batches below landed in the
same window without an M-number.

| Batch | Theme | Landing (merge) |
|---|---|---|
| b29 engineering-efficiency pack | the 30-day PR-slowness analysis landed (zero product code): a pre-commit hook that rustfmt-normalizes staged `.rs` files (`.githooks/pre-commit`, activated per machine via `core.hooksPath`) + test-all per-stage timing lines with a total line and a startup WARN at host load1 > 4 (the IO-starvation false-hang form — a warning, never a failure) + the three ops notes rolled into testing.md §5.3 | 6408b9c |
| b28 LME wide-window readings | readings completion (zero product code): the LongMemEval ×2-budget wide-window arm under the adjudicated aligned recipe — QA 0.3857 → 0.4714 (+8.6pp over the 16k-window T baseline; the wide-context gain reproduced on a second corpus) — plus the top-200 rung of the LME top-N curve (the Mem0-benchmark window form, QA 0.5095); rolled into testing.md §2.1 | 215485b, a478340 |
| cross-domain borrowing, first wave | 30-day retrospective (the five anti-rework rules) + the adjudication-replay eval arm (`eval --adjudicate-replay`, a behavior gate for prompt-revision precedent adherence) + the monitor output telemetry gate | e0401dc |
| exposure signals | search-exposure ledger + feedback provenance keys — every user-facing search (REST `/api/search`, MCP `memory_search`) appends one `memory.exposed` event carrying the per-hit rank (the denominator position-bias debiasing needs) and feedback events gain additive `rank` / `source` keys (the numerator provenance); the consumption half waits for signal volume; `[search] exposure_log = false` is the ops escape hatch | e0401dc (same merge as the cross-domain first wave) |
| confidence hint | low-confidence retrieval meta-signal — thin + rerank score gates + the additive `retrieval` key on REST/MCP direct (default gate off) | 123b788 |
| events retention | tiered events retention — whitelist windows + the `(kind, at)` index on both backends (schema v26 / PG v27) + the `events.pruned` self-audit; default `memory.exposed` 30d | 107aca6 |
| quality audit | stratified-sampling quality audit — dream's eleventh pass (five strata × three booleans, read-only) + the `dream.quality` aggregate event + the stats sixth key (default off) | f2fd65f |
| context sweep | interference-yield k-sweep arm — the QA chain rerun per k over the same hit set + the `context_sweep` gain-curve segment | 1bd47f8 |
| profile preload | session prefetch — the `memory profile` subcommand + the hook's profile-body block (serve untouched) | 3a38127 |
| decay type days | per-type decay rates — the `decay_type_days` override table + the typed decay pass (default zero drift) | ab30e73 |
| memory bisect | as-of point-by-point attribution arm + the 3.2pp noise band | d6801af |
| docs rollups | cross-domain batch docs panel rollup; behavior-gate real-model readings closed out (quality matrix + k-sweep curve) | 07c72dd, 7a2c0cf |
| retire-rust-ui | the Rust-side UI retired — graph/export ported to the static workbench, the OAuth consent page moved in, `static/` embedded at build time, the browser-level verification script | d6311ee |
| fix-me-profile | the profile page explains instead of bouncing under the no-profile and auth-off identities | b98ff9e |
| legacy-baggage + round9 webui | legacy-baggage fixes (OAuth refresh re-checks the account state, timeouts on the four hook commands, the cluster reference stack boots, MSRV raised to 1.91, `.env.example` tracked; the unknown-config-key and watch items were left open here and closed by the next row) + the management-console pack — system-judged confidence with no client-supplied score (`[governance] judge_confidence`), friendly scope labels on every surface, the standard dialog shell on all form modals, team & project entities (fixed prefix, required unique name, batch members, one team per project), a searchable kind picker for subscriptions, localized audit titles, an export scope picker, model access settings stored in the DB behind `/app/settings`, and no mixed-language copy | c88fa97 |
| decisions follow-up (fix-followup-decisions) | the seven rulings closed out: every config struct rejects unknown keys (leftover keys fail startup by name); super admins read and write other users' transcripts (three-state read gate + a single write-side owner ruling); the cluster first-boot race fixed (a per-database boot lock, AGE graph creation under the same lock, the production sample moved to lingtai-pg17-all); `lingtai watch` removed (16 → 15 subcommands); a script-syntax gate before the browser suites start | 2a09ea3 |
| recommended pack (second merge of the same branch) | the recommended pack: teammate names via `/api/me/peers`, `session ingest --follow` continuous capture with full-precision mtime watermarks, model-access settings hot-reload on save (the five settings slots — chat / chat_small / embedding / reranker / vision — take effect without a restart, every LLM client slot in the serving process rebuilt in place; the `restart_required` flag it kept was retired by the fix-llm-propagation batch below), and the error-message l10n verdict (protocol-layer English kept as the agent-facing contract) | 236b95f |
| fix-peers-noauth | regression of the teammate-name directory fixed — `/api/me/peers` answers 401 without an identity by contract (the auth-off form), and the workbench fetched it through `api()`, so the sessions and handoffs pages (list and detail) bounced to `/login` (a 404 blank page in that form); the fetch now asks for the identity first, the pages suite's auth-off section covers the four consumer pages, and the ui-verify sandbox rule takes the real path so checkouts under a symlink work | 9f2a296 |
| fix-llm-propagation | model-access settings propagate across processes — the hot reload only rebuilt slots in the process that handled the save, so the other api replicas and the worker kept the old config until restart; every serve process now re-reads the sealed DB document every 30 s (no decrypt or rebuild while it is unchanged, the settings GET syncs first), and `restart_required` is retired (the field is gone from GET/PUT/DELETE, DELETE answers `{}`, the restart banner and the pending badge are dropped) | 06e25e9 |
| round10 webui | the settings page split into one tab per slot (source tags on the tabs, only the active card shown, the active tab kept in the URL, unsaved input kept across tab switches) and a request-shape dropdown on the reranker slot (TEI / Cohere, no model under TEI); saving no longer resets a stored `format` or drops a config-file key (absent keys inherit from the stored override, else the file baseline — the probe follows the same rule), and the system observability flags read the live state | 474583c |
| fix-teams-page | the teams & projects page rebuilt around partitioned rendering (the shell, list, right column and panel repaint separately; the panel container is written once) — fixing the always-spinning skeleton card, the dead New-project button in the unassigned view, the clipped action column on the project table, the horizontal overflow at ≤ 900 px, raw-English ceiling errors, the never-ending skeleton for non-super users and on load failure, and the focus loss on checkbox / search; plus a first-run empty state, the URL hash keeping team + tab, compact filters, and localized 409 details naming the blocking projects | 19c1c42 |
| fix-time-local | absolute times across the workbench shown in the browser's timezone — the server's UTC stamps were truncated and displayed as UTC wall-clock (8 hours behind for UTC+8 users) by twelve page modules' own `fmtAt` and by the relAt hover title; one shared `fmtAt` in common.js now converts them (zone-less stamps read as UTC, date-only values left alone) and every consumer was migrated | 682867c |
| fix-audit-batch1 | first quick-fix batch from the code-side review that followed the docs audit — `POST /api/capture` body limit raised from axum's 2 MB default to 64 MiB on that route only (the session-end hook uploads the raw JSONL whole; sessions over 2 MB were always 413 and replayed forever from the outbox; the cap is sized by the measured memory amplification of indexing a whole file as one document); `[dream.decay_type_days.<type>]` rejects unknown keys; the dream feedback pass writes its events through the facade so they carry `run_id` and show up in `/api/dream/runs`; `devlog-bootstrap.sh` no longer aborts in its timeout branch; the session-start hook leaves no empty heading when the index fetch fails | d5021dd |
| docs-sync-audit | docs/code sync audit — about 330 revisions across the eight doc pairs, recipes, README and CLAUDE.md, with three facts the docs and comments had wrong corrected by measurement (PG advisory locks are per database; auth-off deployments default to auto-approve min=0.5; containers down under test-all.sh is a loud red); 85 closed specs and 8 implementation plans archived under `docs/archive/` with the lifecycle written down; code-class changes are comment-only | d4d7ada |
| fix-audit-batch2 | second quick-fix batch from the code-side review — thirteen items: LDAP together with auth off is a startup error (the same rule as OAuth); the rate-limit startup log states what is really mounted; `skills_supply = false` withdraws all four skills / resources methods (before, only `skills/*` was stopped, by rmcp's capability gate); alias unlink checks ownership and answers 404 instead of deleting another scope's alias; the personal export jsonl carries `expires_at` / `trigger_at` / `fired_at`; the export page and the file header say that the transcript part is not scope-filtered; clearing the profile stores NULL instead of `""` on both backends; a SQLite event payload that fails to decode is surfaced like on PG (the consumers a corrupt row stalls are recorded); the transcript-index `-p` guard no longer mis-excludes ordinary sessions such as `my-plugin-w001`; scopes containing a comma are rejected (existing rows stay updateable); `config set auth_token` masks the echo; `engine.rs` stages moved to `engine/engine_stages.rs`; CLI help and seven "advisory lock is instance-wide" comments corrected to per-database | 0d3f9942 |
| fix-audit-batch3 | third quick-fix batch from the code-side review plus its three security findings — alias unlink is one conditional DELETE (no resolve-then-delete window); a webhook round isolates the subscription whose event read fails; `[server] trusted_proxies` gates `X-Forwarded-For` for anonymous rate limiting behind a reverse proxy (verified against real nginx and client containers); the official images carry `pg_dump` / `pg_restore`; transcript segment vector backfill (`transcripts_without_vector`) and forced re-embed (`reembed_step`, `force` / `cursor` on `/api/admin/embed-backfill`, `lingtai embed --force`); the settings page hints at re-embedding when the embedding model changes; `lingtai-mcp` `lib.rs` split (skill rendering and the subscription loop moved out); `subscriptions/listen` backs off on read failures; the login form rejects cross-site submits; OAuth refresh rotation is take-and-delete with the record stored hashed and legacy keys still accepted; the session-end hook root-cause design (plan C: the hook only enqueues, a detached process delivers through the adapter path — behavior experiments not run) | 31790205 |
| fix-audit-batch4 | docs orphan cleanup now de-indexes the segments it tombstones (the store contract `tombstone_transcript_sessions` returns the tombstoned row ids; the index linkage lives behind the facade `Lingtai::tombstone_transcript_sessions`, the same shape as retention cleanup), and the read side is guarded for rows already in the database — `transcript_knn` skips purged segments on both backends and the transcript search channel drops them; deleted documents used to keep occupying segment-search slots and came back as hits with empty excerpts | 6b80c390 |
| occam-a-retire-inert | Occam retirement batch A: the dream `decay` and `quality` passes are retired (pure deletion) — eleven passes down to nine; config keys `decay_soft_days` / `decay_hard_days` / `quality_sample` and the `decay_type_days` table are removed (an existing config carrying them fails at startup naming the key); store contract methods `stale_memories` / `adjust_confidence` / `random_active_by_type` are removed; the stats dream segment keeps six keys with the two retired ones permanently null and no longer replayed; the scheduler no longer gates on `[llm.chat]` — the loop staying alive is what lets model settings saved from the settings page take effect (re-ruled during execution, spec §3.4); as-of stays by ruling. Also lands the spec and plan of batch J (`occurred_at`). Merge-point full gate 2244 / 0, browser-level 627 / 627 | 55e99968 |
| feat/session-end-hook-flush | session-end hook root fix (plan C of the third batch's design): the SessionEnd hook only enqueues the session file path under `~/.lingtai/spool/` (a shim that always exits 0 without reading the session file); a background process detached from the session, `lingtai session flush --drain`, delivers through the same code as `session ingest` and converges idempotently on the same key; failures fall into three classes (transient: eight backoff rounds then give up, five confirmed give-ups across triggers move the record to `failed/`; auth: the whole round stops and leaves the queue alone; permanent: quarantined at once with the reason); a claim step means one delivery only ever touches the copy it claimed; whole-file payloads left in the legacy `outbox/` are relayed automatically; `session-start.sh` kicks off a catch-up drain; `lingtai doctor` reports script drift and queue backlog; three independent reviews (20 + 13 + 12 findings) all dispositioned. Merge-point full gate 2339 / 0; the real-model experiments E-A / E-C were not run | 0f9027db |
| occurred_at (occam J, tier 1) | business event time — `memories.occurred_at` (SQLite v28 / PG v29), encode takes the session event time / upgrade takes the earliest cluster member / promote and audit inherit, `MemoryDto.occurred_at`, `since` / `until` re-axed onto the event time (`COALESCE(occurred_at, created_at)`), mirror export round-trip, eval `--qa-context-date` reads the column (pointer backtracking retired); behavior gates A / B / C readings in testing.md §2.6. Merge-point full gate 2362 / 0, accept-m3 ALL PASS | 68146600 |
| fix-audit-batch5 | failed-login throttling and audit: a sliding window in two independent dimensions — per account (10) and per client address (30) over 15 minutes, on once `[auth.ldap]` is configured; over a threshold the login answers 429 without an LDAP call; judging and reserving the slot is a single step, so a concurrent burst sends no more credential checks than the threshold; every checked failure lands a `user.login_failed` event (`blocked_by` names the dimension full when the failure landed; never the password); the auth-failure audit middleware skips the login endpoint (its 401 is always a wrong password); the CLI tells the two 429s apart. Review dispositions, the industry benchmark and the readings live in ledger §十三 of `docs/specs/2026-12-12-code-audit-fixes.md`. Merge-point full gate 2407 / 0 | dc1ee92f |
| fix-audit-batch6 | the failed-login throttle's leftovers and client-address resolution: the per-user purge deletes the `ip` key of wrong-password `user.login_failed` rows (matched by the attempted username); every `X-Forwarded-For` header line is read as one list, scanned from the right on the raw bytes and stopping at the first non-trusted address (an unreadable entry voids the header only to the right of the real client); limiter keys group IPv6 per /64 (audit rows keep the exact address); refused attempts leave a log trace (WARN on the 1st refusal of a block and on each order of magnitude); the `run()` wiring anchors and the 503-still-clears case are under test. NIST's cumulative cap was ruled not done. Review dispositions and the readings live in ledger §十四 of `docs/specs/2026-12-12-code-audit-fixes.md`. Merge-point full gate 2421 / 0 | 9ecc9627 |
| fix-bm25-case-fold | BM25 case-insensitivity aligned across the two backends: the SQLite form's index-side jieba tokenization and query pre-tokenization fold case through one function (`jieba_folded_tokens`, per character like pg_search's `LowerCaser`), so a name that appears only in upper case in the corpus is found in either spelling — before, SQLite answered 20 / 0 hits for `Caroline` / `caroline` and PG 0 / 20, both 20 / 20 after. Paired readings on 1650 common questions (pure BM25, LoCoMo, both backends): PG R@5 +5.75pp, SQLite +1.25pp; the standard instrument 0.3576 → 0.3685. Not a docs-audit item — it came from a behaviour finding in the 2026-12-12 Web UI acceptance. Review dispositions and readings in ledger §十五 of `docs/specs/2026-12-12-code-audit-fixes.md` and testing §2.7. Merge-point full gate 2440 / 0 | bc87d52d |
| fix-sqlite-index-commit | the SQLite form's on-disk index commits no longer fsync file by file: the two on-disk tantivy indexes (`index/`, `transcripts-index/`) are caches of the ledger, rebuilt at every start, yet upstream `MmapDirectory` synced on every commit (thirteen syncs over eight files per one-document commit, `F_FULLFSYNC` on macOS); the new `CacheDirectory` in lingtai-search delegates reads, deletes, locks and watch to `MmapDirectory` and keeps its write semantics (WORM, temp file + rename, owner-only mode) without the disk syncs; each add's p50 went from 125 ms to 12 ms (machine shared) / 6 ms (quiet), retrieval readings unchanged. Not a docs-audit item either — it is the attribution of the "about 6 adds/s on the SQLite write path" measured while tuning the case-folding batch's instrument. Review dispositions and readings in ledger §十六 of `docs/specs/2026-12-12-code-audit-fixes.md` and testing §2.8. Merge-point full gate 2440 / 0 | 088153ef |
| occam-b…i | the Occam retirement program's nine batches merged as one chain (`42053ad8`, 2339/98 at the merge point): feedback line retired (B), memory-edge graph retired (C), skill channels to the native supply (D), proposal auto-review and due-delivery windows (E), the audit pass rebuilt as write-time checking (F), MCP direct face on the REST role model (G), install defaults to the direct connection (D′), promote optional + generate slimmed + pull/L0 retired (H), and the entity readings batch (I): gain established - stays optional (default off), extraction 95.0%/95.6%, ~683k tokens per 1,000 memories; the transcripts distillation path's scope-coverage hole recorded for the program ledger |
| handoff-team-pool | handoff notes go pool-form (`to_user` optional + `to_team` pool notes, default-sown to the creator's sole team; spec `docs/archive/specs/2026-12-16-handoff-team-pool.md`, merged `d89cb44a` on 2026-12-17, branch read 2368/98 ALL PASS + ui-verify 599/599 before merge; merge-point calibration in §3.1): `claim_handoff` CAS claiming, team-visible pending/accepted with the done revocation gate, REST/MCP/CLI/hook/UI one caliber, `/api/me/teams`; behavior gate B-2's unauthorized-batch failure mode eliminated by boundary copy — user ruling accepts the asks-back form as compliant-conservative (registered line kept on record) |
| occam-j-cleanup | the Occam cleanup tail merged `c95d826d` on 2026-12-17 (2373/98 at the merge point, merge-point calibration in testing §3.1; spec `docs/archive/specs/2026-12-16-occam-j-cleanup.md`): retrieval tie-breaking made deterministic (recency inputs truncated to whole seconds, id tiebreak keys on the fused and BM25 reranks; cross-process hit-list agreement 99.4%, vs 90–95% before — earlier hit-order readings are not comparable past this merge), the TIME: protocol gains single-sided-window guidance (behaviour gate 14/14), `occurred_dt` fails closed on bad input and pins sub-microsecond precision to microseconds (both backends byte-identical), accept-m3 entry 4 sows an explicit occurred_at into the equivalence diff, the WebUI memories page shows created and occurred columns (fixing the always-empty created column) with view/profile on the occurrence axis, plus three test pins (empty-string 400, export frontmatter key order, NULL fallback) |
| bench-k-compact-wake | the compaction-boundary wake: the Claude Code PreCompact hook registers the session before every compaction (`session flush --enqueue --compact`), each posted segment carries the additive key `compact`, serve books the `wk:dream` marker once such a capture lands and the dream loop runs a wake round instead of waiting for `[dream] schedule_secs`; no new config key; spec `docs/archive/specs/2026-12-16-bench-k-compact-wake.md`, gate readings in testing §2.13 | merged `aeda4b12` on 2026-12-17 together with bench L, which was stacked on it (its own branch read 2359/98 at `d0726a29`, before bench L — stacked on it — was aligned to main twice; the merge-point gate is the one on the bench-l row) |
| webui-pinned-toggle | WebUI pinned surfaces: list-page pin toggle + pinned-only filter, detail-page toggle & header tag, review-face "pinned row / target pinned" markers (one additive DTO field `proposal_target_pinned`); zero schema/routes/deps; spec `docs/archive/specs/2026-12-17-webui-pinned-toggle.md`, gates in testing §4.3 | merged `0e747e60` on 2026-12-17 (2440/99 at the merge point — the merge tree is byte-identical to the branch tip `f40f0dc7`; ui-verify 621/621; merge-point calibration in §3.1) |
| webui-pinned-followups | the pinned-toggle follow-up batch: the detail page marks live (pending) proposal rows with "proposal" / "target pinned" tags and its approve confirm names the target and its pin state (danger when pinned); the adjudication queue's side cards mark a pinned side with "pinned row"; the three tag helpers move up to common.js for three consumers; zero server / schema / i18n keys; spec `docs/archive/specs/2026-12-17-webui-pinned-followups.md`, gates in testing §4.3 | merged `80f1df9a` on 2026-12-18 (the merge tree is byte-identical to the branch tip `4d94c160`: ui-verify 641/641, static_ui 42/42, code tip `3c60cb02`; the whole-branch final review's two Important findings, the scoped re-review's five and the follow-up review's two edge cases are all cleared; the Rust surface and the i18n dictionary are byte-identical to pre-merge main, so the full-gate reading stays 2440/99) |
| pinned-quiet-backfill | the pinned-state backfill batch: the single-row GET's default path backfills `proposal_target_pinned` on proposal rows (a quiet read of the target — the target row's recency untouched; a gone target row reads false; the `?at=` history read carries no key); the two applied audit kinds carry `target_pinned` (the trace of a human approval past pin protection); the detail page drops its two fetches of the target row and re-reads the proposal row before the confirm; zero schema / dependencies / i18n keys; spec `docs/archive/specs/2026-12-18-pinned-quiet-backfill.md`, gate readings in testing §3.1 and §4.3 | merged `8e90730b` on 2026-12-18 (the merge tree is byte-identical to the branch tip `80869c11`: full gate 2443 / 99, ui-verify 645/645, code tip `dbd46e0b`; merge-point calibration in testing §3.1) |
| pinned-apply-precondition | batch N tier 4: the precondition for approving a proposal — `apply_memory_proposal` takes an optional expected target pin state, compared inside the apply transaction on both backends (after the read, pushed down into the target UPDATE's `WHERE`, with a zero-row re-read telling stale from archived → `CoreError::Stale` → REST 409); `set_status_with_expectation` on the memory service (an expectation on any other path → 400); the auto-review always applies with "target unpinned", closing the verdict→apply window; write-face rows carrying a proposal pointer never enter the confidence auto-approval (they stay pending — closes the baseline path that applied a proposal without the precondition); the detail page sends the flag its confirm dialog was rendered with and re-reads the row on 409 (i18n key `mem.st.stale`); the apply transaction rejects a cross-scope proposal row (422) — write faces accept client-supplied `sources`, and a forged pointer row approved in its own scope used to rewrite a memory in another scope (a baseline authorization gap; its automatic variant is the path closed above); zero schema / dependencies; spec `docs/specs/2026-12-18-pinned-apply-precondition.md`, gate readings in testing §3.1 | merged `78c9d1f9` on 2026-12-18 (the merge tree differs from the branch tip `ac69b831` only by the three files of the flake-fix merge `bafa1998`: full gate 2450 / 0 / 99 — re-run at the merge point — ui-verify 653/653, code tip `226240e4`; merge-point calibration in testing §3.1) |
| write-face-pointer-guard | the write faces reject reserved proposal pointers: proposal rows are born only through `propose_*` — a `sources` entry starting with `lt:edit:` / `lt:deprecate:` (a bare or nested prefix included, the two families side by side too) is refused with the entry named (`MemoryService::add` before the ledger write — every write face funnels through it; `MemoryService::update` refuses a reserved pointer the old row did not already carry, reading the old row quietly; upsert-by-source rejects at the entry, before its writer gate and existence probe; REST save and the direct form check again at `DirectBackend::add`, before extraction and confidence judging, so a rejected write never spends a model call; MCP `memory_add` checks in the tool layer so the `lingtai local` gateway answers `invalid_params` as well, and a long body carrying a reserved pointer never spends the extraction call; REST 400 / MCP `invalid_params`); the pointer check in `add_reviewed` that this makes unreachable is removed; rows forged before the guard stay untouched and are still stopped on approval by the same-scope guard — their remaining side effects are listed under known boundaries in architecture; zero schema / dependencies / UI; spec `docs/specs/2026-12-18-write-face-pointer-guard.md`, gate readings in testing §3.1 | merged into local main 2026-12-19 (`e86ca1b1`, merge-point full gate 2460 / 0 / 99 in 4672 s, not pushed); on branch `write-face-pointer-guard` (gate readings taken at code tip `5f9cf38a`; the commits after it touch docs only): full gate 2460 / 0 / 99 (288 s), accept-m3 ALL PASS, ui-verify 653/653 adopted by face equivalence (`static/` and the Web route files byte-identical to the batch N tier 4 merge point `4442320d`), mutations 20/20 killed |
| export-zip-okf-tree | exports as one archive: the download faces emit the OKF tree as a single ZIP (`GET /api/export?archive=zip`, per-user `format=zip`); store tree-rendering single point + zip assembly; the flat md / jsonl defaults stay byte-identical; WebUI export shape radio; spec `docs/archive/specs/2026-12-17-export-zip-okf-tree.md`, gates in testing §4.3 | merged `74707218` on 2026-12-17 (2439/99 at the merge point — the merge tree is byte-identical to the branch tip `05114c3c`; ui-verify 605/605; merge-point calibration in §3.1) |
| bench-l-pinned-tier | the pinned tier: a per-memory `pinned` flag set only by people (REST `PATCH`, `upsert-by-source`, the CLI's `memory pin` / `unpin`); the user's own pinned active memories are injected in full at every session start through the Claude Code SessionStart hook inside a resident budget (6000 characters / 50 rows / 800 per row — `lingtai memory pinned`); dream never auto-archives a pinned row and a proposal on one never auto-applies; additive only (migrations SQLite v30 / PG v31, the DTO's `pinned` key, version-snapshot key 14, export / mirror-import round trip; spec `docs/archive/specs/2026-12-16-bench-l-pinned-tier.md`; behavior-gate readings in testing §2.14) | merged `aeda4b12` on 2026-12-17 (2431/99 at the merge point — the merge tree is byte-identical to the branch tip `5e6b4138`, code tip `56bd5827`; accept-m3 ALL PASS; eight mutants killed; behavior gates in testing §2.14; carries bench K underneath, the row above; merge-point calibration in §3.1) |

---

*Maintenance convention: this table rolls forward as new milestones/batches complete; one
line per entry, no narrative expansion — detail belongs to specs and the SDD ledgers.*
