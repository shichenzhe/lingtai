# LingTai

English | [简体中文](README.zh-CN.md)

> Clarity of mind, order of memory.

**What this is**: a self-hosted memory hub service for AI agents (Rust workspace). Long-term memories and raw session transcripts consolidate into one pluggable storage backend as the single source of truth — SQLite by default, zero-config on a single machine; team deployments switch to the PostgreSQL trio (fact tables + pgvector vectors + pg_search BM25). Clients such as Claude Code, Codex, and Cursor read and write through MCP / REST. A session injects only a ≤200-line memory index up front; the agent deep-reads details on demand.

**Who it's for**: anyone who wants their coding agents to remember across sessions — solo on one machine with SQLite, or as a team on PostgreSQL with LDAP login. **Project status**: under active development — the external interfaces and configuration surface are held stable by the frozen contracts (see docs/frozen-contracts.md), and behavioral semantics follow the docs/ section. This page is the entry point: skim the features and Quickstart, then follow the documentation map below into the section you need.

## Features

### Memory core

- **Tiered memories**: an offline pipeline (`dream`) distills raw transcripts into curated memories through ten passes — encode / audit / upgrade / merge / profile / decay / link / entity / promote — with LLM output taking effect via auto-approval (safety net: version chains are rollback-able, everything lands in the audit stream)
- **Hybrid retrieval + rerank**: two-way RRF fusion of BM25 + vector search, optional rerank / MMR / query rewrite — unconfigured means pure-BM25 fallback, zero drift
- **As-of reads**: `GET /api/memories/{id}?at=<RFC3339>` rebuilds a memory's row form at time T from the version-chain snapshot (additive `as_of` / `as_of_version` keys)
- **Memory TTL**: per-memory optional expiry — REST save / MCP `mem_add` take an absolute `expires_at` (RFC3339, absent = permanent); expired rows are hidden from listings/search by default (`include_expired=true` surfaces them), data stays put and is reversible
- **Transcripts retention**: the raw-session layer auto-expires — 30 days by default (`[transcripts] retention_days`), tombstone-style (content blanked, metadata + pointer chain preserved), with active-reference and dream-unencoded exemptions; `0` restores keep-forever

### Governance

- **Conflict adjudication**: `GET /api/conflicts` review queue + `POST /api/conflicts/{id}/resolve` human terminal — a four-branch state machine, version-chain rollback-able
- **Dream-run audit**: every scheduler round carries a `run_id`; `GET /api/dream/runs` exposes aggregated / per-run read-only views
- **Untrusted isolation**: capture's optional `untrusted` marker — rows land normally, distillation skips them (anti-poisoning; isolation applies to distillation, not deletion)
- **Boolean NOT retrieval**: `not_type` / `not_scope` exclusion segments on search
- **Hit-level citations**: `SearchHit.sources` provenance pointers
- **Data export & erasure (GDPR)**: jsonl/md dual-format export (self or super admin) + layered purge — personal data physically deleted, audit stream anonymized, shared team assets survive
- **Agent self-edit, proposal-gated**: agents draft edits/deprecations via `mem_edit` / `mem_deprecate` — proposals always land pending for human approval, applied in one transaction
- **Feedback signals**: `mem_feedback` collects per-hit adopted/rejected signals; summaries rank net-negative-first, closing the retrieval-quality loop

### Graph, handoff, promotion

- **Entity graph + disambiguation**: dream extracts an entity-predicate-entity triple graph from memories; three-level same-judgment (canonical/alias exact hit first, then one conservative batched LLM pass — a `same` verdict lands an alias, canonical names are never rewritten); retrieval results attach an independent `graph_hits` context block (kept deliberately outside ranking)
- **Handoff channel**: cross-user / cross-machine / cross-agent session handoff notes — self-contained bundle + drillable session transcripts + gen injection
- **Project promotion**: two-tier sharing of curated knowledge, personal → project → team (copy, never move; traceable via pointers)

### Ingestion & clients

- **Multi-agent ingestion**: raw session data from 10 agent products (+2 stubs awaiting format samples), through a shared layer for segmentation / credential redaction / time fidelity
- **Docs + PDF ingestion**: the `docs` channel walks a local tree of `.md` + `.pdf` (`lingtai ingest docs --path`, or serve-side `[ingest.roots]` incremental scheduling); pdf-extract is pure Rust with zero external binaries, failed extractions skip at file level
- **Third-party memory/rules import**: `lingtai import` ingests Cursor / Windsurf / `.clinerules` / `CLAUDE.md` files (five formats + auto sniffing, `import:` source keys, direct active) — the bidirectional closed loop with `gen`'s five distribution targets (agents-md / claude-md with marker-section merge into `CLAUDE.md` / cursor-rules / skill-md / finetune-data)
- **One-line client wiring**: `lingtai install claude-code|codex|cursor|gemini-cli|opencode` (symmetric uninstall); any other MCP-capable client connects via the stdio gateway or the http endpoint
- **LDAP login + multi-token**: enterprise LDAP/AD authentication — REST / UI form / CLI `lingtai login` self-service with JIT account creation; one token per machine, individually revocable
- **MCP OAuth (remote form)**: a built-in lightweight AS — authorization code + PKCE S256 + refresh token, public-client dynamic registration, zero-JS consent page; JWT rides the fifth auth channel. Non-super direct sessions are server-side clamped at the tool layer — scope pinned to `personal:<sub>`, owner forced, row-level gates

### Model & eval extras

- **Small-model tiering**: `[llm.chat_small]` routes dream's discriminative passes (audit / audit_write / entity / link / merge / promote) to a cheaper OpenAI-compatible endpoint while encode/upgrade/profile stay on the main `[llm.chat]` — unconfigured = everything on the main model
- **Document image recognition**: `[llm.vision]` points docs ingestion at a multimodal endpoint — inline image refs become description placeholder lines, original-sha256-keyed cache, long-edge-1568 + JPEG q85 preprocessing, fail-open
- **Embedding fine-tune pipeline**: `lingtai gen --target finetune-data` — LLM-generated queries + retrieval-mined hard negatives into FlagEmbedding-contract JSONL, with a training/validation/swap-back recipe
- **Public-benchmark eval**: `lingtai eval` runs local retrieval and QA against LoCoMo / LongMemEval datasets (user-supplied) — externally comparable numbers and internal regression guarding

For details on each feature, follow the documentation map below.

## Quickstart

### 1. Install

System requirements: macOS or Linux; Rust 1.85+. The single-machine form depends only on SQLite (bundled, zero external services); the team form needs PostgreSQL with the pgvector and pg_search extensions (versions and the container matrix → the deployment doc).

```bash
cargo build --release          # binary at ./target/release/lingtai (Rust 1.85+)
```

### 2. Run (zero-config with SQLite)

```bash
./target/release/lingtai serve    # default bind 0.0.0.0:8420, data dir ./data; REST /api + MCP /mcp + Web UI (zero JS)
./target/release/lingtai doctor   # connectivity self-check (REST /api/index + MCP /mcp initialize handshake; exit code 1 on failure)
```

Smoke-test from another terminal:

```bash
export LINGTAI_URL=http://127.0.0.1:8420
./target/release/lingtai save "User prefers TOML config over YAML" --type semantic --title "Config format preference" --tags prefs
./target/release/lingtai search "config preference"   # save always lands pending; STATUS=pending in search results is normal
./target/release/lingtai get <ULID>                   # ULID from save's last line / the search table's id column
```

Open `http://127.0.0.1:8420/` in a browser for the Web UI (`/` search, `/review` review queue, `/stats`, `/acl`, `/users`, `/graph` — all zero-JS); persist client addressing to skip the per-shell export: `lingtai config set server_url http://127.0.0.1:8420`. Full REST routes / MCP wire / CLI reference → **docs/api.md**; full configuration reference → **docs/configuration.md**; team PG template `config.server.example.toml` and deployment topologies → **docs/deployment.md**.

### 3. Connect Claude Code

Integration assets live in `integrations/claude-code/` (three hook scripts + settings template + memory spec; details and pitfalls → **docs/integrations.md**):

1. **MCP**: copy the `mcpServers.lingtai` block from `settings.example.json` into the project (or `~/.claude/settings.json`); point `env.LINGTAI_URL` at the serve address.
2. **Hooks**: replace `/path/to` in the three hook commands with the actual path of this repository; optional env: `LINGTAI_USER` (index scope) / `LINGTAI_URL` / `LINGTAI_TOKEN` (credentials when serve runs with auth enabled).
3. **Memory spec**: merge `CLAUDE-memory.md` into the project `CLAUDE.md` (iron rules such as retrieve-before-answer, and semantic memories requiring validation in two independent scenarios).

Or skip the manual steps entirely: `lingtai install claude-code` (also `codex` / `cursor` / `gemini-cli` / `opencode`; symmetric `lingtai uninstall`; what gets written → **docs/integrations.md** §2.2). Other MCP clients: the client panorama and the two generic MCP connection forms (stdio gateway / http endpoint) are in **docs/integrations.md**.

## Documentation

Documentation authority order: the docs/ section (factual authority — the code prevails) > this README; `docs/specs/` and `.superpowers/sdd/` are process-output records (historical archives, not the current source of truth). Every document below opens with a "what this is / who it's for" intro; each is bilingual (`X.md` English, `X.zh-CN.md` 简体中文).

| Document | Content |
|---|---|
| README.md (this file) | Entry point: install / run / connect in three steps + feature overview + testing entry |
| docs/architecture.md | Architecture panorama (with three SVG diagrams: layers / retrieval pipeline / dream passes): five layers / data model (19 tables) / retrieval pipeline / dream ten passes / memory & entity graph / handoff / promotion / security governance / known boundaries |
| docs/api.md | Full interface reference: REST route table (58 route entries / 70 method handlers, grouped into functional families) + MCP wire (8 tools) + Web UI (29 routes) + CLI (19 subcommands) + provenance pointer family |
| docs/configuration.md | Full configuration reference: server / client / `[llm.*]` / `[dream]` / `[search]` / `[ingest]` / `[governance]` — every key with default and zero-drift semantics |
| docs/deployment.md | Deployment topologies (with an SVG topology diagram): SQLite / PG trio in three forms / single-writer guard / snapshot disaster recovery / schema migration (v22) / graph engine |
| docs/integrations.md | Client panorama (MCP access, two forms) + multi-agent ingestion support matrix (13 adapters) + third-party memory/rules import (`lingtai import`, five formats) + Claude Code deep integration and hooks + watch / pull consumption surface |
| docs/testing.md | Testing system / container matrix / testing pitfalls / accept acceptance / eval benchmarking (public-dataset readings) |
| docs/frozen-contracts.md | Frozen contract clauses in full (accept script freeze / config zero-effective keys / MCP wire stability / zero-drift invariant / stats five keys) |
| `docs/specs/` (four files) | Process-output records (historical archives): main spec summary / memory tiering & auto-approval / handoff channel / entity graph — not the current source of truth; for current designs see the docs/ section |

The "why" ledger (complete adjudication chain): `.superpowers/sdd/<plan>/progress.md`.

## Testing

```bash
scripts/test-all.sh   # standard entry, four fail-fast stages: workspace tests (--all-targets) / examples / clippy / fmt
                      # log at target/test-all.log; the trailing `== test-all EXIT rc=N ==` line is the completion marker
```

PG / graph-engine real-database cases depend on the container matrix (single container, three databases `lingtai-pg17-all` @15436 + Neo4j @17687; DSN defaults are built into the scripts); **with the containers down, cases silently degrade to running sqlite only — all-green ≠ both backends actually ran**. For testing pitfalls, accept-m3 acceptance, and the full eval picture → **docs/testing.md**.

### Eval results (public benchmarks)

LoCoMo and LongMemEval (retrieval = hybrid BM25 + vector on local bge-m3-mlx-8bit; QA judge = local Qwen3.6-35B strict 0/1; top-5 QA context; datasets user-supplied, never bundled):

| Dataset | Retrieval R@5 / R@20 / MRR | QA (strict 0/1) |
|---|---|---|
| LoCoMo | 0.5193 / 0.7172 / 0.4287 | **0.4225** |
| LongMemEval oracle | 0.4981 / 0.7186 / 0.5154 | **0.4262** |

- **Cross-system comparability**: the QA judge here is strict 0/1 (memory-benchmarks of the Mem0 kind score numeric ≥0.5 as correct) — the two methodologies' numbers must not be compared directly. Context window is top-5 (widening was measured as a negative gain).
- **Ceiling, disclosed honestly**: under bge-m3, r@20 ≈ 0.716–0.719 — cross-confirmed on three independent corpora (gold items miss the top-100 on both retrieval roads), capping public-benchmark QA accuracy from above.
- **Embedding selection, final**: two A/B rounds across the Qwen3-Embedding family (0.6B loses 6-7pp on both recall slots; 8B at full strength is a wash) — bge-m3 stays the default; the remaining path to lift the ceiling is a domain-tuned embedder.
- Full readings — six-category stratifications, every selection arm, the graph-road A/B → **docs/testing.md**.

## License

[MIT](LICENSE)
