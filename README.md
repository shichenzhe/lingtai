# LingTai

English | [简体中文](README.zh-CN.md)

> Clarity of mind, order of memory.

**What this is**: a self-hosted memory hub for AI agents (Rust workspace). Long-term memories and session transcripts consolidate into one pluggable storage backend as the single source of truth — SQLite by default, zero-config on a single machine; team deployments switch to the PostgreSQL trio (fact tables + pgvector vectors + pg_search BM25). Clients such as Claude Code, Codex, and Cursor read and write through MCP / REST; a session injects only a ≤200-line memory index, and the agent deep-reads details on demand.

**Who it's for**: anyone who wants their coding agents to remember across sessions — solo on one machine, or as a team. **Project status**: under active development; the contract surface of the restructure era (wire faces change as announced breakage, never silent drift) is recorded in the [contracts file](docs/frozen-contracts.md).

## Features

### Memory core

- **Tiered memories**: an offline pipeline distills raw sessions into structured memories — six passes, rollback-able, fully audited
- **Pinned memories**: any active memory can be pinned by a human — the pinned tier is injected in full at every session start, with a per-item-and-total budget; only humans pin or unpin, the dream pipeline never auto-archives a pinned row, and edits to one await human review (CLI `lingtai memory pin / unpin / pinned` — or the Web UI's per-row toggle)
- **Hybrid retrieval**: keyword and semantic roads fused, with optional rerank and query rewrite (results below)
- **Memory TTL**: every memory may carry an expiry; expired rows vanish, data stays reversible
- **Prospective memory**: commitments may carry a due trigger — a background scan fires reminders that surface in the session-start injection (TTL's mirror: due-point surfacing vs expiry-point vanishing)
- **As-of reads**: any memory can be read as it was at any point in time
- **Transcripts retention**: raw records auto-expire after 30 days by default (tunable, disable-able); distilled memories persist

### Governance

- **Human gatekeeping**: agent edits and deprecations follow the same auto-review policy as new writes in personal libraries (applied in the call, rollback via version chains); team/project libraries still await human review; pipeline output auto-lands but rolls back via version chains
- **Conflict adjudication**: detected memory conflicts queue up for human resolution
- **Poisoning defense**: four independent layers — unapproved writes stay invisible to retrieval, on-write contradiction checks flag suspect rows for human review, provenance pointers trace every memory to its source, and untrusted capture skips distillation entirely ([defense matrix](docs/architecture.md#84-the-memory-poisoning-defense-matrix))
- **Data rights (GDPR)**: dual-format export, layered erasure

### Graph & collaboration

- **Entity graph**: entity relations extracted automatically; retrieval attaches graph context (outside ranking)
- **Session handoff**: cross-user, cross-machine, cross-agent handoff notes; agents list and read them over MCP (`handoff_list` / `handoff_get`) and take one over only on the user's explicit say-so (`handoff_accept`); Claude Code sessions start with the active-note inbox injected
- **Knowledge promotion**: personal → project → team, two-tier sharing

### Access

- **Multi-source ingestion**: sessions from 10 agent products + local document (md/pdf) ingestion
- **Third-party import**: Cursor, Windsurf, `CLAUDE.md`, and more — a bidirectional loop with five distribution targets
- **One-line wiring**: `lingtai install` connects five major clients; any MCP client works
- **Enterprise auth**: LDAP/AD login (with failed-login throttling and audit), one token per machine; remote MCP over OAuth

### Advanced

- **Model tiering**: discriminative tasks route to a small model; document image recognition; embedding fine-tune data generation
- **Evaluation**: built-in public benchmarks and regression eval (results below)

This is the overview — full capability, interface, and configuration reference in the [documentation map](#documentation).

## Eval results (public benchmarks)

Models (all local): embedding `bge-m3-mlx-8bit`; reranker `bge-reranker-v2-m3` (enabled only on the "hybrid + rerank" row); QA generation and judging `Qwen3.6-35B-A3B-4bit` (strict 0/1). Top-5 QA context; datasets LoCoMo and LongMemEval oracle, user-supplied.

| Retrieval form | LoCoMo R@5/R@20/MRR | LoCoMo QA | LongMemEval R@5/R@20/MRR | LongMemEval QA |
|---|---|---|---|---|
| Pure BM25 (keyword only) | 0.3579 / 0.4891 / 0.2964 | 0.2806 | 0.3965 / 0.5613 / 0.3900 | 0.3429 |
| Hybrid (BM25 + vector, RRF) | 0.5193 / 0.7172 / 0.4287 | 0.4225 | 0.4981 / 0.7186 / 0.5154 | 0.4262 |
| Hybrid (Qwen3-Embedding-0.6B, official prefix) | 0.5082 / 0.7029 / 0.4127 | 0.4094 | — | — |
| Hybrid (Qwen3-Embedding-8B, 4096-dim + official prefix) | **0.5718** / **0.7563** / 0.4585 | **0.4595** | — | — |
| Hybrid + rerank | **0.6826** / 0.7172 / **0.6409** | **0.5266** | **0.5513** / 0.7186 / **0.5231** | **0.4452** |
| Hybrid + rerank (Qwen3-Reranker-0.6B) | 0.6648 / 0.7172 / 0.5703 | 0.5096 | — | — |
| Hybrid + wide context (top-200, fusion window 240) | 0.4928 / 0.6871 / 0.4154 | **0.6199** | — | — |

- The vector road (BM25 → hybrid) adds ~23pp of R@20 recall on both corpora; rerank gains are asymmetric — LoCoMo (multi-hop heavy) MRR +49.5%, QA +10.4pp; LongMemEval (multi-session/temporal heavy) MRR +1.5%, QA +1.9pp. Rerank reorders within the window only — the recall union (R@20) is unchanged by construction.
- **The pure-BM25 rows predate the 2026-12-14 case fold.** Since then both BM25 backends fold case, so `macOS` and `macos` return the same set on either backend (on PG a capitalized query term used to match nothing). Re-running the LoCoMo retrieval arm with this repo's own eval entry, before → after: 0.3576 / 0.4891 / 0.2964 → 0.3685 / 0.5023 / 0.3103. The table keeps the pre-fold row because its QA column was measured on the same pre-fold retrieval; on PG the paired gain over the common question set is +5.8pp R@5 and +7.8pp R@20 (readings and the paired noise rows in testing §2.7). The hybrid rows were not re-run — their BM25 road carries the same change.
- **Qwen embedding comparison (LoCoMo)**: the 0.6B tier (official prefix, dims 1024) trails bge-m3 by 1.1–1.6pp; the **8B tier (4096-dim + official prefix) beats bge-m3 across the board** — R@5 +5.3pp, R@20 +3.9pp, QA +3.7pp. On the Chinese own corpus the 8B is a wash (two selection rounds → testing §2.3) — bge-m3 stays for Chinese; for English-heavy workloads switching to Qwen3-8B is a real gain (at the cost of 4096 dims and several-fold slower inference). The Qwen 0.6B reranker trails bge-reranker-v2-m3 by 7.1pp MRR; the bge reranker stays.
- **Own corpus (devqa — production session data from this repository)**: 258 queries × 1325 memories — hybrid retrieval sqlite R@5/MRR 0.8359/0.7918, PG 0.8776/0.8386, PG + rerank 0.9102/0.9057 (R@20 flat across arms at ~0.942); on another frozen library (219 queries × 1342) the hybrid baseline reads R@5/R@20/MRR 0.9312/0.9702/0.8388 with QA 0.8394 — real-distribution recall and QA sit markedly higher than the adversarial public benchmarks.
- **Graph augmentation (graph_hits)**: the entity graph attaches as an independent context block (outside ranking). Own-corpus A/B (218 questions; entity library 2978 entities / 2695 relations): QA 0.5275 → 0.5596 (+3.2pp), covering 96.3% of queries — a single run, weakly significant. Contrast: putting the graph into ranking (a third RRF road) once measured MRR -19.4% and was removed — the graph pays off outside ranking.
- **Cross-system comparability**: the QA judge here is strict 0/1 (Mem0-style benchmarks count numeric ≥0.5 as correct) — the two are not directly comparable; the Mem0 benchmark context window is top-200, and the same-form arm (LoCoMo, wide fusion window) reads QA **0.6199**, with the window curve 5→20→200 at 0.4225 / 0.5405 / 0.6199 (a wide context window is a positive QA gain; it is a different layer from the fusion window that hurts ranking — see testing). The comparability halves: `--judge-form lenient` runs the judge in the public ≥0.5 caliber (a lenient-arm reading is directly comparable to Mem0/Zep published numbers), and every eval report auto-carries search P50/P95/P99 latency (`testing.md` §2.1 caliber table) alongside the `/metrics` token meters.
- **Recall ceiling (honest)**: r@20 ≈ 0.716–0.719 across three corpora is the construction limit of the default fusion window (hybrid_recall=30) — the wide fusion window recalls deep gold (R@100 0.8619 / R@200 0.9103) at the cost of ranking; the embedding-limited share sits in the tail beyond R@200.
- Full readings (six-category stratifications, every embedding-selection arm, the graph-road A/B) → **docs/testing.md**.

## Quickstart

### 1. Install

One-line install (prebuilt binaries from GitHub Releases; macOS arm64/x64 + Linux x64/arm64 + Windows x64):

```bash
curl -fsSL https://raw.githubusercontent.com/shichenzhe/lingtai/main/install.sh | sh
```

Windows (PowerShell):

```powershell
irm https://raw.githubusercontent.com/shichenzhe/lingtai/main/install.ps1 | iex
```

Installs to `~/.local/bin` by default (`%LOCALAPPDATA%\lingtai\bin` on Windows); on Unix, appends to your shell rc automatically when not on PATH (Windows: user PATH via the registry); re-running upgrades in place. Pin a version with `--version vX.Y.Z` / `$LINGTAI_VERSION`; mirror base via `$LINGTAI_DOWNLOAD_BASE`; custom directory via `--install-dir`. Linux binaries require glibc ≥ 2.35 + libssl3 — mainstream distros since 2022 qualify, but RHEL/Alma/Rocky 9 (glibc 2.34) do not; more in docs/deployment.md "Distribution and installation".

Or via Docker (image `ghcr.io/shichenzhe/lingtai` — multi-arch linux amd64/arm64, published by the release pipeline):

```bash
docker pull ghcr.io/shichenzhe/lingtai:latest
docker run -p 8420:8420 ghcr.io/shichenzhe/lingtai:latest          # zero-config SQLite serve
# team PostgreSQL one-shot compose: deploy/compose/ (db image lingtai-pg17-all: pg_search + pgvector + Apache AGE, built locally — environments/cluster/README.md)
```

Building from source (the fallback): `cargo build --release` (Rust 1.91+, binary at `./target/release/lingtai`).

### 2. Run (zero-config with SQLite)

```bash
lingtai serve    # default bind 0.0.0.0:8420, data dir ./data; REST /api + MCP /mcp + Web UI
lingtai doctor   # connectivity self-check; exit code 1 on any failed handshake
```

Smoke-test from another terminal:

```bash
export LINGTAI_URL=http://127.0.0.1:8420
lingtai memory add "User prefers TOML config over YAML" --type semantic --title "Config format preference" --tags prefs
lingtai memory search "config preference"   # zero-config serve auto-approves writes (STATUS=active); with auth on and no [governance] auto_approve_min_confidence set, new memories stay pending until approved
lingtai memory get <ULID>                   # ULID from memory add's last line / the search table's id column
```

Open `http://127.0.0.1:8420/` for the Web UI — `/` redirects to the `/app` static workbench (search, memories, review, stats, entities, admin pages; vanilla JS over REST, no build step). The workbench ships inside the binary: its static assets are embedded at build time, and a `static/` directory in the working directory (or the source tree) takes precedence at runtime. Persist client addressing to skip the per-shell export: `lingtai config set server_url http://127.0.0.1:8420`. Full REST / MCP / CLI reference → **docs/api.md**; configuration → **docs/configuration.md**; the team PG template and deployment topologies → **docs/deployment.md**.

### 3. Connect Claude Code

Integration assets live in `integrations/claude-code/` (three hook scripts + settings template + memory spec):

1. **MCP**: copy the `mcpServers.lingtai` block from `settings.example.json` into the project (or `~/.claude/settings.json`); point `url` at the serve address (`…/mcp`), and with auth on make sure `LINGTAI_TOKEN` is visible in the session environment (delete the `headers` block when auth is off).
2. **Hooks**: replace `/path/to` in the three hook commands with the actual path of this repository; optional env: `LINGTAI_USER` (index scope) / `LINGTAI_URL` / `LINGTAI_TOKEN` (credentials when serve runs with auth enabled).
3. **Memory spec**: merge `CLAUDE-memory.md` into the project `CLAUDE.md` (iron rules such as retrieve-before-answer, and semantic memories requiring validation in two independent scenarios).

All three steps in one line: `lingtai install claude-code` (also `codex` / `cursor` / `gemini-cli` / `opencode`; symmetric `lingtai uninstall`; what gets written → **docs/integrations.md** §2.2). Connection forms for other MCP clients (http endpoint by default / stdio gateway) are in the same doc.

## Documentation

Authority order: the docs/ section (code prevails) > this README; `docs/archive/` (closed-out specs and implementation plans, archived 2026-12-12) and `docs/specs/` (specs still in flight) and `.superpowers/sdd/` are process records, not current fact. Every document is bilingual (`X.md` English, `X.zh-CN.md` Chinese) with an intro header.

| Document | Content |
|---|---|
| README.md (this file) | Entry point: feature overview + eval results + install / run / connect in three steps |
| docs/architecture.md | Architecture panorama (with three diagrams: layers / retrieval pipeline / dream passes): five layers / data model (19 tables) / retrieval / distillation / graph / handoff / promotion / security / known boundaries |
| docs/api.md | Interface panorama: REST 81 route entries / MCP 10 tools + optional native skills face / Web UI: the `/app` workbench (21 pages) / CLI 15 top-level subcommands + provenance pointers |
| docs/configuration.md | Configuration reference: server / client / `[llm.*]` / `[dream]` / `[search]` / `[ingest]` / `[governance]`, key by key |
| docs/deployment.md | Deployment topologies (with a topology diagram): SQLite / PG trio / single-writer guard / snapshot disaster recovery / schema migration |
| docs/integrations.md | Client access + ingestion matrix (13 registered names: 10 Agent session adapters + the docs channel + 2 stubs) + third-party import + Claude Code deep integration |
| docs/testing.md | Testing system / container matrix / pitfalls / acceptance / full eval readings |
| docs/frozen-contracts.md | Contract surface of the restructure era + design rulings that survive on merit |
| docs/milestones.md | Milestone index: what landed per milestone / batch and where (commit, merge, spec) |
| `docs/specs/` | Specs and ledgers still being revised — closed-out batches roll their durable facts into the board and move to the archive at the next doc sweep |
| `docs/archive/` | Process records, frozen: 85 spec / design docs (`specs/`) + 8 implementation plans (`plans/`) — the "why" behind past batches; not current fact |

The "why" ledger (adjudication chain): `.superpowers/sdd/<plan>/progress.md`.

## Testing

```bash
scripts/test-all.sh   # standard entry, four fail-fast stages: workspace tests (--all-targets) / examples / clippy / fmt
                      # log at target/test-all.log; the trailing `== test-all EXIT rc=N ==` line is the completion marker
```

PG / LDAP real-database cases depend on the container matrix (`lingtai-pg17-all` @15436 + `lingtai-openldap-test` @1389). Through `scripts/test-all.sh` the DSNs are always injected, so **a container that is down fails loudly instead of degrading to sqlite** — grep the log for `skip-warn` to confirm nothing was skipped. Silent skipping (cases drop to sqlite, test count unchanged) happens only under bare `cargo test` with the variables unset. Pitfalls and acceptance details → **docs/testing.md**.

## License

[MIT No Claude (NC-1.1)](LICENSE) — a variant of the MIT license that additionally prohibits Anthropic and its Claude models from using, copying, or training on this software. Human licensees using Claude Code (or any other agent) against their own deployments are unaffected. Not an OSI-approved open-source license; SPDX has no identifier for it.
