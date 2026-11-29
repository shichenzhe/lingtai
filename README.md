# LingTai

English | [简体中文](README.zh-CN.md)

> Clarity of mind, order of memory.

**What this is**: a self-hosted memory hub for AI agents (Rust workspace). Long-term memories and session transcripts consolidate into one pluggable storage backend as the single source of truth — SQLite by default, zero-config on a single machine; team deployments switch to the PostgreSQL trio (fact tables + pgvector vectors + pg_search BM25). Clients such as Claude Code, Codex, and Cursor read and write through MCP / REST; a session injects only a ≤200-line memory index, and the agent deep-reads details on demand.

**Who it's for**: anyone who wants their coding agents to remember across sessions — solo on one machine, or as a team. **Project status**: under active development; the external interfaces and configuration surface are held stable by the [frozen contracts](docs/frozen-contracts.md).

## Features

### Memory core

- **Tiered memories**: an offline pipeline (`dream`) distills raw transcripts into curated memories through ten passes (encode, audit, upgrade, merge, profile, decay, link, entity, promote); LLM output lands via auto-approval, with version-chain rollback and a full audit trail
- **Hybrid retrieval**: BM25 and vector roads fused by RRF, with optional rerank / MMR / query rewrite; without a vector endpoint it degrades to pure BM25, silently
- **As-of reads**: `GET /api/memories/{id}?at=<RFC3339>` rebuilds a memory's form at time T from the version-chain snapshot
- **Memory TTL**: every memory may carry an absolute `expires_at` (REST save and MCP `mem_add` both accept it; absent = permanent); expired rows vanish from listings and search (`include_expired=true` surfaces them) — data stays put, reversible
- **Transcripts retention**: the raw-session layer auto-expires, 30 days by default (`[transcripts] retention_days`); tombstone-style (content blanked, metadata and pointer chain preserved), with exemptions for referenced and un-distilled rows; `0` restores keep-forever

### Governance

- **Conflict adjudication**: `GET /api/conflicts` review queue + `POST /api/conflicts/{id}/resolve` human terminal; version-chain rollback
- **Dream-run audit**: every scheduler round carries a `run_id`; `GET /api/dream/runs` exposes aggregated and per-run read-only views
- **Untrusted isolation**: capture's optional `untrusted` marker, anti-poisoning — rows land normally, distillation skips them, reads unaffected
- **Boolean exclusion**: `not_type` / `not_scope` segments on search
- **Hit-level citations**: `SearchHit.sources` provenance pointers
- **Data export & erasure (GDPR)**: jsonl/md dual-format export (self or super admin); layered purge — personal data physically deleted, audit stream anonymized, shared team assets survive
- **Agent self-edit (proposal-gated)**: agents draft edits via `mem_edit` / `mem_deprecate`; proposals always land pending for human approval, applied in one transaction
- **Feedback signals**: `mem_feedback` collects per-hit adopted/rejected signals; summaries rank net-negative-first

### Graph, handoff, promotion

- **Entity graph + disambiguation**: entity-predicate-entity triples extracted from memories; same-name judgment escalates in three levels — canonical/alias exact hits first, then one conservative batched LLM pass, where a `same` verdict lands an alias and canonical names are never rewritten. Retrieval results attach an independent `graph_hits` context block (outside ranking)
- **Handoff channel**: cross-user / cross-machine / cross-agent session handoff notes — self-contained bundle + drillable transcripts + gen injection
- **Project promotion**: two-tier sharing of curated knowledge, personal → project → team; copy, never move — traceable via pointers

### Ingestion & clients

- **Multi-agent ingestion**: raw session import from 10 agent products (+2 stubs awaiting format samples), through a shared layer for segmentation, credential redaction, and time fidelity
- **Docs ingestion**: the `docs` channel walks local `.md` + `.pdf` trees (`lingtai ingest docs --path`, or serve-side `[ingest.roots]` incremental scheduling); PDF text extraction is pure Rust, failed files skip
- **Third-party import**: `lingtai import` ingests Cursor, Windsurf, `.clinerules`, and `CLAUDE.md` rule/memory files (five formats auto-sniffed, active on landing)
- **Bidirectional loop**: `gen` distributes five targets back out (agents-md / claude-md / cursor-rules / skill-md / finetune-data); writes into `CLAUDE.md` merge by marker section and never overwrite hand-written content
- **One-line wiring**: `lingtai install claude-code|codex|cursor|gemini-cli|opencode` (symmetric uninstall); any other MCP client connects via the stdio gateway or the http endpoint
- **LDAP login + multi-token**: enterprise LDAP/AD auth — REST / UI form / CLI `lingtai login` self-service with JIT account creation; one token per machine, individually revocable
- **MCP OAuth**: a built-in authorization server — authorization code + PKCE + refresh token, public-client dynamic registration, zero-JS consent page. Non-super direct sessions are clamped at the tool layer: scope pinned to `personal:<sub>`, owner forced, row-level gates

### Model & eval extras

- **Small-model tiering**: `[llm.chat_small]` routes dream's discriminative passes (audit, entity, link, merge, promote, …) to a cheaper OpenAI-compatible endpoint while generative passes stay on `[llm.chat]`; unconfigured = everything on the main model
- **Document image recognition**: `[llm.vision]` points docs ingestion at a multimodal endpoint; inline images become description placeholder lines, cached by original sha256, failures never block
- **Embedding fine-tune pipeline**: `lingtai gen --target finetune-data` emits FlagEmbedding-contract JSONL (LLM-generated queries + retrieval-mined hard negatives) with a training and swap-back recipe
- **Public-benchmark eval**: `lingtai eval` runs local retrieval and QA against LoCoMo / LongMemEval (user-supplied) — externally comparable numbers and an internal regression guard

## Quickstart

### 1. Install

System requirements: macOS or Linux; Rust 1.85+. The single-machine form depends only on SQLite (bundled, zero external services); the team form needs PostgreSQL with the pgvector and pg_search extensions (see the deployment doc).

```bash
cargo build --release          # binary at ./target/release/lingtai
```

### 2. Run (zero-config with SQLite)

```bash
./target/release/lingtai serve    # default bind 0.0.0.0:8420, data dir ./data; REST /api + MCP /mcp + Web UI
./target/release/lingtai doctor   # connectivity self-check; exit code 1 on any failed handshake
```

Smoke-test from another terminal:

```bash
export LINGTAI_URL=http://127.0.0.1:8420
./target/release/lingtai save "User prefers TOML config over YAML" --type semantic --title "Config format preference" --tags prefs
./target/release/lingtai search "config preference"   # save always lands pending; STATUS=pending in results is normal
./target/release/lingtai get <ULID>                   # ULID from save's last line / the search table's id column
```

Open `http://127.0.0.1:8420/` for the Web UI (`/` search, `/review`, `/stats`, `/acl`, `/users`, `/graph` — all zero-JS). Persist client addressing to skip the per-shell export: `lingtai config set server_url http://127.0.0.1:8420`. Full REST / MCP / CLI reference → **docs/api.md**; configuration → **docs/configuration.md**; the team PG template and deployment topologies → **docs/deployment.md**.

### 3. Connect Claude Code

Integration assets live in `integrations/claude-code/` (three hook scripts + settings template + memory spec):

1. **MCP**: copy the `mcpServers.lingtai` block from `settings.example.json` into the project (or `~/.claude/settings.json`); point `env.LINGTAI_URL` at the serve address.
2. **Hooks**: replace `/path/to` in the three hook commands with the actual path of this repository; optional env: `LINGTAI_USER` (index scope) / `LINGTAI_URL` / `LINGTAI_TOKEN` (credentials when serve runs with auth enabled).
3. **Memory spec**: merge `CLAUDE-memory.md` into the project `CLAUDE.md` (iron rules such as retrieve-before-answer, and semantic memories requiring validation in two independent scenarios).

All three steps in one line: `lingtai install claude-code` (also `codex` / `cursor` / `gemini-cli` / `opencode`; symmetric `lingtai uninstall`; what gets written → **docs/integrations.md** §2.2). Connection forms for other MCP clients (stdio gateway / http endpoint) are in the same doc.

## Documentation

Authority order: the docs/ section (code prevails) > this README; `docs/specs/` and `.superpowers/sdd/` are process archives, not current fact. Every document is bilingual (`X.md` English, `X.zh-CN.md` Chinese) with an intro header.

| Document | Content |
|---|---|
| README.md (this file) | Entry point: install / run / connect in three steps + feature overview + eval results |
| docs/architecture.md | Architecture panorama (with three diagrams: layers / retrieval pipeline / dream passes): five layers / data model (19 tables) / retrieval / distillation / graph / handoff / promotion / security / known boundaries |
| docs/api.md | Interface panorama: REST 58 routes / MCP 8 tools / Web UI 29 routes / CLI 19 subcommands + provenance pointers |
| docs/configuration.md | Configuration reference: server / client / `[llm.*]` / `[dream]` / `[search]` / `[ingest]` / `[governance]`, key by key |
| docs/deployment.md | Deployment topologies (with a topology diagram): SQLite / PG trio / single-writer guard / snapshot disaster recovery / schema migration / graph engine |
| docs/integrations.md | Client access + 13-adapter ingestion matrix + third-party import + Claude Code deep integration + watch / pull |
| docs/testing.md | Testing system / container matrix / pitfalls / acceptance / full eval readings |
| docs/frozen-contracts.md | Frozen contract clauses in full |
| `docs/specs/` (four files) | Process archives: main spec / memory tiering / handoff / entity graph |

The "why" ledger (adjudication chain): `.superpowers/sdd/<plan>/progress.md`.

## Testing

```bash
scripts/test-all.sh   # standard entry, four fail-fast stages: workspace tests (--all-targets) / examples / clippy / fmt
                      # log at target/test-all.log; the trailing `== test-all EXIT rc=N ==` line is the completion marker
```

PG / graph-engine real-database cases depend on the container matrix (`lingtai-pg17-all` @15436 + Neo4j @17687); **with the containers down, cases silently degrade to sqlite only — all-green ≠ both backends actually ran**. Pitfalls and acceptance details → **docs/testing.md**.

### Eval results (public benchmarks)

LoCoMo and LongMemEval (retrieval = hybrid BM25 + vector on local bge-m3-mlx-8bit; QA judge = local Qwen3.6-35B strict 0/1; top-5 QA context; datasets user-supplied, never bundled):

| Dataset | Retrieval R@5 / R@20 / MRR | QA (strict 0/1) |
|---|---|---|
| LoCoMo | 0.5193 / 0.7172 / 0.4287 | **0.4225** |
| LongMemEval oracle | 0.4981 / 0.7186 / 0.5154 | **0.4262** |

- **Cross-system comparability**: the QA judge here is strict 0/1 (memory-benchmarks of the Mem0 kind score numeric ≥0.5 as correct) — the two methodologies' numbers must not be compared directly. The context window is top-5 (widening measured as a negative gain).
- **Ceiling, disclosed honestly**: under bge-m3, r@20 ≈ 0.716–0.719 — cross-confirmed on three independent corpora (gold misses the top-100 on both roads), capping public-benchmark QA accuracy.
- **Embedding selection, final**: two A/B rounds across the Qwen3-Embedding family (0.6B loses 6-7pp on both recall slots; 8B at full strength a wash) — bge-m3 stays the default; the remaining path to lift the ceiling is a domain-tuned embedder.
- Full readings (six-category stratifications, every selection arm, the graph-road A/B) → **docs/testing.md**.

## License

[MIT](LICENSE)
