# Testing & Evaluation (testing)

English | [简体中文](testing.zh-CN.md)

> **What this is, and who it is for.** The authoritative reference for LingTai's testing and evaluation surface, written for engineers new to the repository. It answers four questions, in the order a newcomer needs them:
>
> 1. **How do I evaluate retrieval quality?** — `lingtai eval`, in three additive layers: the built-in synthetic suite (the first command, zero setup) → external datasets (your own corpus, or public benchmarks read directly) → the QA-judge answer-quality reading (§1).
> 2. **What have the recorded readings established?** — the readings archive: public-benchmark first readings, the embedding-selection verdicts, and the graph experiments behind the current retrieval design (§2).
> 3. **What does "all green" mean?** — the full-suite testing standard (§3) and the acceptance-script system that locks end-to-end behavior (§4).
> 4. **What environment do the real-database tests need?** — the test container matrix and the pitfalls checklist (§5).
>
> For the configuration key reference see [configuration.md](configuration.md); for the frozen contract clauses governing acceptance scripts see [frozen-contracts.md](frozen-contracts.md).

## 1. Running an evaluation (`lingtai eval`)

One command, three additive layers: start with the built-in synthetic suite; add an external dataset file when you need your own corpus or a public benchmark; switch on the QA judge when you need an answer-quality reading on top of retrieval scoring.

### 1.1 Start here — the built-in synthetic suite

```
lingtai eval
```

The command spins up its own **temporary serve** (tempdir + random port + subprocess; everything cleaned on exit) and runs the deterministic dataset `synth-zh-100` (fixed seed):

- **Corpus design**: lexical clusters (memories sharing keywords) + rewrite clusters (paraphrased phrasings with zero lexical overlap), at a **lexical:rewrite = 3:2** ratio, seeded across scopes.
- **Metrics**: recall@k (`--k`) and MRR, **reported separately for the lexical/rewrite subsets** — the rewrite-subset delta is the hybrid retrieval gain.
- **Framework self-check**: under pure BM25, a rewrite-subset recall of ≈0 is the expected self-check reading.

### 1.2 External datasets

`--dataset-file <path>` (mutually exclusive with `--suite`) loads a single JSON dataset `{memories, queries}`:

- Deterministic validation — duplicate ids / dangling gold / empty gold / malformed JSON are all rejected with located error reporting.
- The report gains an additive `dataset` provenance block.
- Scope-prefix sanity splits the signal: external-set probes with zero hits report n/a instead of false positives.
- Queries may carry `answer` (reference answers) — the scoring anchor consumed by the QA judge (§1.3).

**Format detection** — `--dataset-format auto|lingtai|locomo|longmemeval` (default auto, detected by schema features):

| format | schema feature |
|---|---|
| lingtai | top-level `memories` key |
| locomo | top-level `samples` key (the HF wrapper form), or a top-level array whose elements carry `conversation` |
| longmemeval | array elements carrying `question_type` (or `question_id`) |

No feature hit → an error listing the three formats plus acquisition pointers; an explicit value skips detection. The lingtai format is zero-drift: an auto hit or an explicit `lingtai` walks the original `parse_dataset_file` full validation. LongMemEval's `answer` field is passed through (the reference-answer anchor for the QA-judge chain; questions without an answer are counted as-is, not skipped — a missing gold is the skip cause).

Report keys added on this face: `dataset.format` ("lingtai"/"locomo"/"longmemeval"), `qa_judge.judge_form` (always `"strict_0_1"`), `qa_judge.token_usage` (per-question prompt/completion accumulated for the answerer; judge scoring is not metered).

**Acquisition pointers** — datasets are neither bundled nor downloaded; the default path stays zero-network, fully local, deterministic. Check licenses before use:

- LoCoMo (ACL 2024): `data/locomo10.json` in github.com/snap-research/locomo.
- LongMemEval (ICLR 2025): HF `xiaowu0162/longmemeval-cleaned` (oracle/s/m variants; starting with `longmemeval_oracle.json` is recommended). When HF is unreachable, set `HF_ENDPOINT=https://hf-mirror.com` to go through the mirror.
- Licenses **unverified** (LoCoMo suspected CC BY-NC, LongMemEval suspected CC BY 4.0) — verify against the official repo/dataset card before use; this repository neither redistributes nor endorses them.

**Conversion script**: `cargo run -p lingtai-cli --example convert_bench` (LOCOMO/LongMemEval → loader schema). The conversion logic lives in the in-crate module `src/cli/commands/eval_datasets.rs`; the example is a thin shell over it, and its unit tests ride the regular `cargo test -p lingtai-cli` gate (no `--examples` special case).

**Run example**:

```
lingtai eval --dataset-file locomo10.json --k 5,20 --json --embedding-url <url> --embedding-model bge-m3
```

The QA face rides the same flags and injection (`--qa-judge` [+ refinement flags] + `LINGTAI_EVAL_EXTRA_TOML` injecting the `[llm.chat]` section — the reference-answer scoring anchor is the answer pass-through above).

### 1.3 QA judge

`--qa-judge` adds an LLM-as-judge reading on top of retrieval scoring (the industry Mem0/Zep QA methodology). Per query:

1. The top-5 retrieval hits serve as context.
2. The chat endpoint generates a short answer.
3. The judge scores it strictly 0/1.

Semantics:

- Illegal judge output counts as 0 and is tallied in `judge_parse_fail` without being removed from the denominator.
- The report gains an additive `qa_judge{score,n,judge_parse_fail,judge_model}` block; with the flag off, the key does not appear (zero drift).
- The QA chain runs serially inside the per-query loop.
- Two query classes are excluded from the QA denominator: HTTP 400 syntax-class skips, and missing answers.
- The chat config shares the serve origin — eval parses the `[llm.chat]` section of `LINGTAI_EVAL_EXTRA_TOML` in-process.
- **Same-model caveat**: generator and judge share one endpoint (self-evaluation bias is a known limitation; the `judge_model` key preserves provenance).

Refinement flags (all effective only while `--qa-judge` is on; default off = zero drift):

- `--qa-context-date` — prefixes the generation context with a date. The date source is the first `lt:t:` pointer among hit sources, traced back to the transcript timestamp; with no pointer, no date is guessed.
- `--qa-bootstrap-context` — pre-seeds QA context with tiered reads: after main retrieval it appends top-3 each of type=user/semantic as two channels, simulating session-startup tiered reading. Retrieval scoring is unaffected.
- `--qa-per-query` — adds a per_query array to the report (must be given together with `--qa-judge`).

### 1.4 Parameters and injection surface

- `--k` — recall@k list; `--json` — machine-readable output; `--seed` / `--adopt` — seeding control.
- `--embedding-url` / `--embedding-model` — point the vector road at an embedding endpoint.
- `LINGTAI_EVAL_EXTRA_TOML` — inject arbitrary config sections; the official route for A/B weights/rrf_k/type_weights and for the `[llm.chat]` section the QA judge needs. When it carries its own `[llm.embedding]` section, that section takes precedence over the `--embedding-url`/`--embedding-model` parameter section (plain concatenation otherwise produces a duplicate-key TOML parse error), and it is the only channel for `dims`/`query_prefix`.

### 1.5 Execution efficiency rules

- `--data-dir <PATH>` — reuse a pre-warmed store across arms. The directory carries an `eval-seed-map.json` corpus fingerprint, double-guarded with explicit errors. **Iron rule: every arm of a multi-arm run gets its own `cp -r` copy** — retrieval hits trigger `touch_accessed` write-backs, and a shared path cross-contaminates the recency ledger.
- `--warmup-secs <N>` — wait for the graph edge set to converge: polls `/api/graph` with 8 samples; three consecutive readings flat across two intervals = converged. Only meaningful once `[llm.chat]` is configured so the link pass produces edges.
- Seeding/heterogenization run at concurrency 8; **scoring stays serial** — recency write-back ordering is the precondition for cross-arm comparability.
- For LLM-arm speedups see also `[llm.chat] enable_thinking`.

## 2. Readings and experimental conclusions

This section is the readings archive — the empirical foundation for the calibration defaults and all later tuning (reading methodology and date annotation as in §1). Historical full-run measurement ledgers live in the `.superpowers/sdd/` archives and the main spec §12 under `docs/specs/` (process-output records).

### 2.1 Public-benchmark first readings (2026-11-28)

Live runs: LoCoMo locomo10 + LongMemEval oracle; retrieval = hybrid BM25+vector via local bge-m3-mlx-8bit; judge = local Qwen3.6-35B-A3B strict 0/1; top-5 QA context.

**LoCoMo** (5882-memory corpus, 1973 questions, 323 skipped by the known rewrite syntax-class path):

- R@5/R@20/MRR = 0.5193/0.7172/0.4287 (n=1650).
- QA = **0.4225** (n=1297, judge_parse_fail 0).
- By category: cat4 0.5931 > cat3 0.3377 > multi-hop 0.2143 > cat2-temporal 0.1979 — multi-hop/temporal drag is the known long-horizon pattern.

**LongMemEval oracle** (10960-memory haystack corpus, 500 questions, 80 abstention-class skipped):

- R@5/R@20/MRR = 0.4981/0.7186/0.5154 (n=420).
- QA = **0.4262** (n=420, judge_parse_fail 0).
- By question_type: single-session-assistant 0.8148 (n=27) > single-session-user 0.746 (n=63) > knowledge-update 0.6267 (n=75) > multi-session 0.252 (n=123) > temporal-reasoning 0.2479 (n=117) > single-session-preference 0.2 (n=15, small sample) — the multi-session/temporal drag reproduces LoCoMo's multi-hop/temporal pattern, a cross-corpus confirmation of the long-horizon weakness.
- End-to-end QA 0.4262 sits almost level with LoCoMo's 0.4225 — stable across corpora.

**Headline**: the r@20 retrieval ceiling reproduces across three independent corpora (own devqa 0.716 / LoCoMo 0.7172 / LongMemEval 0.7186) — the bge-m3 gold-not-in-top-100 ceiling disclosed in §2.2 is dataset-independent and systemic, now cross-validated. The cross-system comparison caveats (§2.2) still stand.

Tooling fix from the live run: LongMemEval `answer` integer normalization — real cleaned data carries numeric answers, refuting the "always string" assumption; `de_answer_string` is shared with the LoCoMo path.

### 2.2 Comparability and ceiling caveats

- **Judge-methodology declaration (cross-system numbers are not directly comparable)**: LingTai's QA judge is strictly 0/1 (self-evidenced by the report's `qa_judge.judge_form: "strict_0_1"` key); Mem0's memory-benchmarks count a numeric score ≥0.5 as correct — the two methodologies' numbers **must not be compared directly**.
- **QA context window**: LingTai top-5 vs Mem0 top-200 — window widening was measured as a negative gain in this repository's own experiments (weak consensus crowds out strong hits); the window difference is a measured ruling, not a defect.
- **Ceiling disclosure (honest)**: under bge-m3, r@20 ≈ 0.716 is the hard retrieval-face ceiling — gold items do not make the top-100 on either road (see the "stronger embedding model" long-term candidate in architecture.md §12). Public-benchmark answer accuracy is capped by it; the embedding-selection readings below are the direct probe of what could lift it.

### 2.3 Embedding-model selection — bge-m3 stays (two-round final)

**Round one, 0.6B tier (2026-11-27; devqa-m43, 258 queries × 1325-corpus A/B; same judge + same chat, embedding the only variable)**:

- bge-m3 (incumbent): R@5/R@20/MRR/QA = 0.8359/0.9416/0.7918/0.7471.
- Qwen3-Embedding-0.6B-8bit: 0.7720/0.8729/0.7477/0.7276 — the candidate loses 6-7pp on both recall slots (subset split: cross-topic +10pp for the candidate, but profile −26.7pp / temporal −7.7pp drag it under).
- **Ruling: bge-m3 stays the default (reading-backed).**
- Methodology caveat: Qwen3-Embedding is instruction-aware (its query side expects an `Instruct: … Query: …` prefix), while LingTai's Embedder call face sends bare queries — the bare-query arm measures the 0.6B tier's **under-served usage**, not its ceiling.
- The fair re-measure uses the per-model instruction-prefix call face (`query_prefix`, query-side only). On the same dataset, the prefixed arm C: 0.7964/0.9030/0.7541/0.7432 — the prefix recovers +2.4/+3.0pp recall over the bare-query arm B but still trails bge-m3 by ~4pp across the board (subset B→C: cross-topic 0.55→0.60, profile 0.60→0.667, temporal 0.662→0.692).
- **Final ruling (round one): bge-m3 stays the default on this workload (Chinese technical-memory corpus) — the 0.6B tier loses even at full strength; the remaining path for the "gold outside top-100 on both roads" ceiling is the 8B tier (4096-dim, dimension migration + slower inference, gain uncertain) or a domain-tuned embedder.**

**Round two, 8B tier (2026-11-28; devqa-v4, 219 queries × 1342-corpus A′/D′ dual-arm re-run; same judge + same chat, embedding the only variable)**:

- The original m43 dataset was lost from /tmp; devqa-v4.json is the pre-registered replacement (same generator family) — readings are internally comparable across the two arms but **not directly comparable with the round-one m43 numbers**.
- Qwen3-Embedding-8B-4bit-DWQ at full strength (official `Instruct: … Query: ` prefix + dims=4096): R@5/R@20/MRR/QA = 0.9220/0.9817/0.8375/0.8349 vs bge-m3 baseline 0.9312/0.9702/0.8388/0.8394 — a wash: the 8B tier's only edge is R@20 (+1.1pp deep recall), while the consumption-face R@5 (−0.9pp) and end-to-end QA (−0.5pp) both trail slightly; temporal −5pp (0.847 vs 0.898).
- **Ruling: the 8B tier (4096-dim migration + several-fold slower inference + 4-bit quantization) does not justify a model swap on this workload. Combined with round one (0.6B at full strength −4pp), bge-m3's incumbency is final across the Qwen3-Embedding family; the only remaining ceiling path is a domain-tuned embedder.**
- Tooling landed alongside: `serve_toml` yields the `--embedding-url`/`--embedding-model` parameter section when `LINGTAI_EVAL_EXTRA_TOML` carries its own `[llm.embedding]` (§1.4) — previously plain text concatenation produced a duplicate-key TOML parse error.

### 2.4 The retrieval graph road — A/B negative, removed (2026-11-25)

On the frozen v4 devlog library (1342 memories, 8565 dream-link edges, hybrid form with embeddings loaded, 219 LLM-derived queries), `graph_weight=0.1` and `0.3` both measured **worse than off**:

- MRR 0.8531→0.6880/0.6888 (-19.4%), r@5 0.9725→0.9450 — weight-independent, so the third RRF road itself pollutes ranking.
- Interpretation: link-pass edges are "same-topic" weak consensus, not "same-gold" equivalence; their associative value is already covered by the r@20 recall union at baseline 0.99. Same failure mode as the negative on widening the recall window (weak consensus crowds out strong hits).

The retrieval graph road was **removed**; the `graph_hits` block deliberately consumes graph context outside ranking — the design lesson drawn from this result.

Pitfalls recorded alongside:

- The graph road only engaged in the full hybrid form (the pure-BM25 degraded path early-returns before the road segment).
- Reusing a devqa dataset across library regenerations requires verifying corpus∩library id overlap (a `--resume` re-digest replaces every ULID).

### 2.5 The entity graph — value consumed outside ranking (+3.2pp)

The counter-reading to §2.4, same `--qa-judge` methodology, two arms on the devqa dataset (218 queries; entity library 2978 entities / 2695 relations):

- Control arm (retrieval top-5 body text as context): 0.5275.
- Graph arm (the same hits plus the `graph_hits` triple text in context): 0.5596 — **+3.2pp (relative +6.1%)**; `graph_hits` covered 211/218 queries (96.3%).

The two readings side by side: the retrieval graph road (removed) put the graph into ranking (third RRF road) and measured -19.4% MRR; the entity graph keeps the graph outside ranking (independent context block) and measures +3.2pp on QA — the graph's value is consumed outside ranking.

Statistical honesty: n=218, a positive point estimate is not strong significance (+7 questions ≈ 0.94σ); generator and judge share one model (the same-model caveat, §1.3); strengthening paths (multi-seed runs / a different-model judge / per-subset attribution) remain open.

## 3. Full-suite testing standard

### 3.1 The standard and its entry point

Full-suite criteria (measured 2026-11-24): **1085 tests pass / 41 suites** — `cargo test --workspace --all-targets`, including the PG real-database parameterized equivalence.

The standard entry `scripts/test-all.sh` runs four stages:

1. Workspace tests with `--all-targets` — plain `cargo test` does not execute example unit tests (an early lesson).
2. A separate `-p lingtai-cli --examples` stage.
3. `clippy -D warnings`.
4. `fmt --check`.

Logs tee to `target/test-all.log`; the tail line `== test-all EXIT rc=N ==` is the completion marker — SIGINT/SIGTERM also print the marker before exiting, so a log tail without the EXIT line means the process was silently terminated and must be investigated, not treated as success. Fail-fast, with the failing stage named.

### 3.2 What the suite locks

- Per-test equivalence across both backends (SQLite and PG).
- Identity equations locked (explain/recall).
- Behavior-level assertions: wiremock request bodies/counts, row-level store checks, version-chain row counts, byte-for-byte output comparison.

### 3.3 Feature-family inventory

- **Proposal family** — the PG-parameterized dual-backend matrix carries:
  - the propose validation chain: unknown target / target not active / proposal-on-proposal / single-open-proposal mutex / success shape field by field;
  - apply as one transaction — edit: version-chain snapshot + full rewrite + proposal archived; deprecate: target to conflict;
  - rejection with zero side effects;
  - the target-archived double-reject (both propose and apply refuse).
- **Feedback family**:
  - core facade — enum validation / missing-target NotFound / event-row shape: kind, payload keys incl. the null `query`, actor;
  - serve router family — collection gate/error matrix, reader-gate 403, no-auth actor falling back to `x-lingtai-actor`, and summary aggregation correctness: tallying, net-negative ordering, time window, scope prefix, limit truncation, visibility filtering;
  - MCP wire — tools/list carries the eighth tool, the direct-face owner gate's three states with event readback, the rest relay locked by wiremock;
  - the event write itself rides the existing dual-backend `append_event` path — no new SQL face.
- **Transcript-search family**:
  - store layer, dual-backend equivalence matrix — sqlite inline `list_transcripts_filter_query_range_order_paging` / `list_transcripts_summary_projection` + the PG-parameterized same-assertion pair:
    - the eq×4 filter matrix alone and combined; q substring hits/misses incl. `%`/`_`/`\` literal escaping and ASCII case-insensitivity;
    - closed time-window both bounds; `at DESC, id ASC` tie determinism; limit/offset paging-window integrity;
    - the summary projection's excerpt-200/character-count semantics incl. Chinese; empty set;
  - serve router family `tests/transcripts_list.rs`, nine cases — super-admin full list + filter stack; no-auth full list + owner param usable; q case-insensitivity + percent literal; the normal-user owner hard gate ignoring the param; empty-string params and malformed RFC3339 → 400; limit floor 1 / cap 100 + offset windows; the bare-array projection without content; the existing row-id drill-down zero regression.
- **As-of family**:
  - store layer, dual-backend equivalence matrix — sqlite inline `get_memory_as_of_intervals_and_boundaries` + the PG-parameterized `get_memory_as_of_equivalent_across_backends`, the delimitation matrix:
    - `T < at(v1)` → the v1 initial state; in-range → the corresponding snapshot; `at ≥` the last snapshot → the current row;
    - the `T == at(vK)` strict-greater boundary → the post-vK form;
    - a rollback-crossed chain (rollback is itself a change — as-of crosses it); unknown id → None; empty `at` → Invalid;
  - serve router family in `tests/serve.rs` — the three intervals + the T-equals-last-snapshot boundary with `as_of_version` as JSON null; `as_of` echoing the normalized UTC string incl. the `+08:00` offset form; no-`at` and unknown query params → both keys absent (zero drift); empty-string/bad-format/timezone-less → 400; unknown id → 404; the reader gate judged on the hit form's scope; the quiet assertion — `last_accessed_at` untouched while the default GET still feeds recency.
- **Alias/disambiguation family**:
  - the v18 migration on both backends — a hand-built v17-form library upgrades in place (version advances and the table appears); a probe-dropped table self-heals; the `UNIQUE(scope, alias)` DB backstop;
  - the three store methods on the equivalence matrix — same-target relink idempotent no-op / cross-target link → Invalid / an alias colliding with any existing canonical name → Invalid / resolve + list, names-filtered and full;
  - entity-pass three-level same-judgment family in `lingtai-dream` — an exact alias hit reuses the canonical id with no new row; an LLM `same` verdict lands the alias with the canonical name unchanged + the additive event counters + the judgment input always redacted; a `distinct` veto → new entity + the `ea:` memo proven by a watermark-rewind rescan making zero LLM calls; a judgment failure counted-and-skipped with the watermark still advancing;
  - query-side resolution family in `lingtai-core` — an alias hit resolved into the seed with the `graph_hits` wire unchanged; the MIN_MATCH_CHARS length gate applying to aliases with the same gauge as canonical names; the alias pull failing **fail-open** (only the extended candidates are lost, the search itself never fails).

## 4. Acceptance script system

Milestone acceptance locks end-to-end behavior; the frozen contract clauses themselves live in [frozen-contracts.md](frozen-contracts.md). After the two-round script consolidation, the active acceptance surface is a single script plus its shared skeleton; the rest is archived.

### 4.1 Active surface

- **`scripts/accept-m3.sh`** — dual-backend storage abstraction serve end-to-end; hooks `LINGTAI_ACCEPT_PG_DSN` pointing at 15436; stage B includes a disaster-recovery smoke. The PG serve surface is the one gap cargo e2e cannot cover: cargo's serve e2e are all sqlite, and `dual_tests` only reaches the store layer.
- **`scripts/lib.sh`** — shared skeleton (free_port/wait_http/wait_for/hash16/urlencode/fetch/pass/fail); timeout counts are tunable via `WAIT_HTTP_TRIES`/`WAIT_FOR_TRIES` with zero changes at call sites.
- **`scripts/test-all.sh`** — the full four stages (§3).
- **`scripts/devlog-bootstrap.sh`** — the bootstrap chain.

### 4.2 Archived surface

11 acceptance scripts + cleanup-tmp.sh are archived under `scripts/archive/`:

- accept-m1 (baseline contract, permanently frozen with its identity preserved) / m2 / m5 / m7 / m8 / m9 / m30 / m31 / m32 / m44 / m46 — content untouched, a consolidation-ruling marker in the header, re-run directly by bash path.
- cleanup-tmp.sh — residue cleanup.

Cargo coverage backing the archived surface:

- 13 dedicated dream ten-pass test files;
- the three MCP wire pieces (direct/rest/smoke_stdio);
- `tests/{handoffs,project_team}.rs`;
- cli real-serve e2e — auth_tests/doctor/embed/pull/watch/local series; the cluster-role split adds the two-process cluster case `cluster_roles_two_process_e2e` in `bin_e2e.rs`: api+worker on one PG database — coexistence, api writes landing, second-worker fail-fast, api surviving the worker's death; depends on the PG container and skip-warns when it is down.

**Known gap**: the full-chain orchestration view (true serve + scheduler + stub LLM bash end-to-end, e.g. /review observation e2e, the admin UI) has left the daily verification surface — see frozen-contracts.md clause 1, the script-consolidation entry.

## 5. Test container matrix and environment pitfalls

### 5.1 Container matrix (dev machine)

On the colima dev profile:

- **PG17 all-in-one instance** `lingtai-pg17-all` @127.0.0.1:15436 (age 1.7.0 + pg_search 0.27.0 + vector 0.8.7; compose definition in `environments/pg17-all/`) carries the three-way PG test matrix via database isolation:
  - `lingtai_test` — pg_search main path
  - `lingtai_tantivy` — escape-hatch fixture
  - `lingtai_age` — AGE graph
- Instance-level bootstrap (`lingtai_ro` CONNECT-only role / `lingtai_noext` / `lingtai_test_restore` databases) must be redone after a container rebuild.
- **Neo4j container** @17687 (separate container, hosting the three-implementation graph equivalence matrix).
- `LINGTAI_ACCEPT_PG_DSN` (acceptance, points at 15436).
- Prepend `/opt/homebrew/opt/libpq/bin` to PATH; machine-level setup steps live in project memory `lingtai-pg-test-env`.

### 5.2 DSN defaults (built into test-all.sh)

- `LINGTAI_TEST_PG_DSN` → `/lingtai_tantivy` (tantivy escape-hatch path)
- `LINGTAI_TEST_PGSEARCH_DSN` → `/lingtai_test` (pg_search main path)
- `LINGTAI_TEST_AGE_DSN` → `/lingtai_age` (AGE graph engine, with `CREATE EXTENSION age` + `create_graph('lingtai')` already applied on the database)
- `LINGTAI_TEST_NEO4J_URI` @17687

### 5.3 Pitfalls (verify before changing or debugging)

- With the container down, PG/graph cases **silently degrade** (skip-warn runs sqlite only, test count unchanged) — all green ≠ both backends actually ran. Before running, confirm the container is alive with `docker --context colima-dev ps`.
- Full-suite runs sharing PG test databases across processes truncate each other into false failures — **the full suite must run serially, never in parallel**.
- After an interrupted run, clear idle client backends on the `lingtai%` databases first (`pg_terminate_backend`) — a killed test process leaves half-open connections through the colima proxy, and the PG guard lock can linger 40+ minutes (residue = false reds: connect-refused / doubled counts).
- The PG single-writer guard lock is **instance-level**: any `lingtai serve` or evaluation sharing the 15436 instance is mutually exclusive with test-all (eval on the sqlite copy does not conflict; multi-arm PG evaluation does).
- Plain `cargo test --workspace` does not execute example unit tests (compiles only) — the full-suite criteria require `--all-targets`.
- Do not configure `LINGTAI_TEST_PG_RESTORE_DSN` with a read-only user (the snapshot restore cases go red with 42501).
- The two lingtai-cli watch daemon deadline cases are load-sensitive (occasional timeouts under heavy load are on record).
- Serve multi-user fixtures all create accounts via the DB (same path as production).

## 6. Process records

- **SDD process** (superpowers:subagent-driven-development): per task, implementer → reviewer → fix rounds (≤5) → whole-branch final review; the adjudication chain is recorded in full in `.superpowers/sdd/<plan>/progress.md` — the "why" behind any entry in this document lives there.
