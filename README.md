# LingTai

English | [简体中文](README.zh-CN.md)

> Clarity of mind, order of memory.

Self-hosted Agent memory hub service (Rust workspace): memories and the session ledger (transcripts) are consolidated into a pluggable storage backend (**SQLite by default**, zero-config on a single machine; team deployments switch to the PostgreSQL trio — fact tables + pgvector vectors + pg_search BM25) as the single source of truth, and served uniformly via MCP / REST to clients such as Claude Code, Codex, and Cursor for retrieval and writes; a session injects only a ≤200-line memory index, with details deep-read by the Agent on demand.

## Features

- **Handoff channel**: cross-user / cross-machine / cross-Agent session handoff notes — self-contained bundle + drillable session transcripts + gen injection
- **Entity graph + disambiguation**: dream extracts an entity-predicate-entity triple graph from memories, with three-level same-judgment (canonical/alias exact hit → one conservative batched LLM disambiguation — a `same` verdict lands an alias, canonical names never rewritten); retrieval results attach an independent `graph_hits` context block (candidate names = canonical ∪ aliases)
- **As-of reads**: `GET /api/memories/{id}?at=<RFC3339>` returns a memory's row form at time T, rebuilt from the version-chain snapshot (additive `as_of`/`as_of_version` keys, quiet read — M57)
- **Transcripts retention (M83)**: the raw-session layer auto-expires — on by default at 30 days (`[transcripts] retention_days`, industry-aligned with Claude Code's local-transcript cleanup), tombstone-style (content blanked, metadata + `lt:t:` pointer chain preserved), with active-reference and dream-unencoded exemptions; `0` restores keep-forever
- **Memory TTL (M85)**: per-memory optional expiry — REST save / MCP `mem_add` take an optional absolute `expires_at` (RFC3339, absent = permanent); expired rows are read-side dynamically invisible (hidden from listings/search by default, `include_expired=true` surfaces them, get still returns the row with the field) — data stays put and reversible (no cleanup pass, version chain rollback-able)
- **Governance pack (M86)**: conflict-adjudication REST face (`GET /api/conflicts` review queue + `POST /api/conflicts/{id}/resolve` human terminal — four-branch state machine, version-chain rollback-able); dream-run audit resource (`run_id` per scheduler round + `GET /api/dream/runs` aggregated/detail read-only face); untrusted isolation post-TTL (capture's optional `untrusted` marker — rows land normally, distillation skips them, anti-poisoning); boolean NOT retrieval (`not_type`/`not_scope` exclusion segments); hit-level citation sources (`SearchHit.sources` provenance pointers)
- **Multi-Agent ingestion**: raw session data import from 10 Agent products (+ 2 stubs), with a common layer for segmentation / redaction / time fidelity
- **Third-party memory/rules import**: `lingtai import` ingests Cursor / Windsurf / `.clinerules` / `CLAUDE.md` rule and memory files (five formats + auto sniffing, `import:` source keys, direct active) — the bidirectional closed loop with `gen`'s agents-md / claude-md (M88, marker-section merge into CLAUDE.md) / cursor-rules / skill-md distribution (M59)
- **LDAP login + multi-token**: enterprise LDAP/AD authentication — REST / UI form / CLI `lingtai login` self-service onboarding with JIT account creation; one token per machine, individually revocable (v16 `user_tokens`)
- **MCP OAuth (remote-hosted form)**: a built-in lightweight AS — authorization-code + PKCE S256, public-client dynamic registration, zero-JS consent page; JWT (HS256, super claim follows the authorizer) rides the fifth auth channel (M73). Non-super direct sessions are server-side clamped at the tool layer — scope pinned to `personal:<sub>`, owner forced, row-level gates; the super-admin-only /mcp gate is retired (M76–M78)
- **Embedding fine-tune data pipeline**: `lingtai gen --target finetune-data` — LLM-generated queries + retrieval-mined hard negatives into FlagEmbedding-contract JSONL, with a training/validation/swap-back recipe (M77)
- **Discriminative small-model tiering**: `[llm.chat_small]` routes dream's discriminative/extraction passes (audit / audit_write / entity / link / merge / promote) to a cheaper OpenAI-compatible endpoint while encode/upgrade/profile stay on the main `[llm.chat]` — unconfigured = everything on the main model, zero drift (M82)
- **Document image recognition**: `[llm.vision]` points docs ingestion at an OpenAI-compatible multimodal endpoint — markdown inline relative-path image refs become description placeholder lines (`[图片 alt=… path=… sha256=…] <desc>`, the M70 placeholder precedent), original-sha256-keyed cache, long-edge-1568 + JPEG q85 preprocessing, fail-open on every failure (M82)
- **PDF ingestion (M87)**: the docs channel eats `.pdf` directly — `lingtai ingest docs --path` and serve `[ingest.roots]` walk md/pdf mixed in one channel; pdf-extract pure-Rust text extraction (zero external binaries), failed extractions skip at file level; pdf keys keep the extension so same-stem md/pdf never collide
- **Per-user data export & erasure**: the GDPR face — jsonl/md dual-format export (self or super admin) + layered purge (M56: personal data physically deleted, audit stream anonymized, tombstone evidence; shared team assets survive)
- **Agent self-edit (proposal-gated)**: agents draft memory edits/deprecations via `mem_edit` / `mem_deprecate` (M51) — proposals always land pending for human approval, applied in one transaction through the existing review face
- **Feedback signals**: `mem_feedback` / `POST /api/feedback` collect per-hit adopted/rejected signals (M52); the summary aggregates net-negative-first, closing the retrieval-quality loop
- **Memory tiering**: dream's ten-pass offline consolidation (encode / audit / upgrade / merge / profile / decay / link / entity / promote), with LLM output taking effect via auto-approval
- **Project promotion**: two-tier promotion of shared knowledge, personal → project → team (dual-alive — copy, never move; traceable via pointers)
- **Hybrid retrieval + rerank**: two-way RRF fusion of BM25 + vector, conditional rerank / MMR / query rewrite — zero drift when unconfigured

For details on each feature, follow the documentation map below into the corresponding section.

## Quickstart

### 1. Install

```bash
cargo build --release          # 产物 ./target/release/lingtai（Rust 1.85+）
```

### 2. Run (zero-config with SQLite)

```bash
./target/release/lingtai serve    # 缺省 bind 0.0.0.0:8420、数据目录 ./data；REST /api + MCP /mcp + Web UI（零 JS）
./target/release/lingtai doctor   # 连通性自检（REST /api/index + MCP /mcp initialize 握手；任一失败退出码 1）
```

Smoke-test from another terminal:

```bash
export LINGTAI_URL=http://127.0.0.1:8420
./target/release/lingtai save "用户偏好 TOML 配置而非 YAML" --type semantic --title "配置格式偏好" --tags prefs
./target/release/lingtai search "配置偏好"   # save 恒落 pending，search 结果 STATUS=pending 属正常
./target/release/lingtai get <ULID>          # ULID 取自 save 末行 / search 表格 id 列
```

Open `http://127.0.0.1:8420/` in a browser for the Web UI (`/` search, `/review` review queue, `/stats`, `/acl`, `/users`, `/graph` — all zero-JS); client addressing can be persisted to disk to skip the per-shell export: `lingtai config set server_url http://127.0.0.1:8420`. Full REST routes / MCP wire / CLI reference → **docs/api.md**; full configuration reference → **docs/configuration.md**; team PG template `config.server.example.toml` and deployment topologies → **docs/deployment.md**.

### 3. Connect Claude Code

Integration assets live in `integrations/claude-code/` (three hook scripts + settings template + memory spec; details and pitfalls → **docs/integrations.md**):

1. **MCP**: copy the `mcpServers.lingtai` block from `settings.example.json` into the project (or `~/.claude/settings.json`); point `env.LINGTAI_URL` at the serve address.
2. **Hooks**: replace `/path/to` in the three hook commands with the actual path of this repository; optional env: `LINGTAI_USER` (index scope) / `LINGTAI_URL` / `LINGTAI_TOKEN` (credentials when serve runs with auth enabled).
3. **Memory spec**: merge `CLAUDE-memory.md` into the project `CLAUDE.md` (iron rules such as retrieve-before-answer, and semantic memories requiring validation in two independent scenarios).

One-liner wiring for Claude Code / Codex / Cursor / Gemini CLI / OpenCode: `lingtai install claude-code|codex|cursor|gemini-cli|opencode` (symmetric `lingtai uninstall`; what gets written → **docs/integrations.md** §4.6). Other MCP clients: the client panorama and the two generic MCP connection forms (stdio gateway / http endpoint) are in **docs/integrations.md** — any MCP-capable client works.

## Documentation

Documentation authority order: the docs/ section (factual authority — the code prevails) > this README; `docs/specs/` and `.superpowers/sdd/` are process-output records (historical archives, not the current source of truth).

| Document | Content |
|---|---|
| README.md (this file) | Entry point: install / run / connect in three steps + feature overview + testing entry |
| docs/architecture.md | Architecture panorama: five layers / data model / retrieval pipeline / dream ten passes / memory & entity graph / handoff / promotion / security governance / known boundaries |
| docs/api.md | Full reference of all 52 REST routes + MCP wire + full table of 19 CLI subcommands + provenance pointer family |
| docs/configuration.md | Full configuration reference (server / client / `[llm.*]` / `[dream]` / `[search]` / `[ingest]` / `[governance]`) |
| docs/deployment.md | Deployment topologies: SQLite / PG trio in three forms / single-writer guard / snapshot disaster recovery / graph engine |
| docs/integrations.md | Client panorama (MCP access, two forms) + multi-Agent ingestion support matrix + third-party memory/rules import (`lingtai import`, five formats) + Claude Code deep integration and hooks + watch / pull consumption surface |
| docs/testing.md | Testing system / container matrix / testing pitfalls / accept acceptance / eval benchmarking |
| docs/frozen-contracts.md | Frozen contract clauses in full (accept script freeze / config zero-effective keys / MCP wire stability / zero-drift invariant / stats five keys) |
| `docs/specs/` (four files) | Process-output records (historical archives): main spec summary / memory tiering & auto-approval / handoff channel / entity graph — not the current source of truth; for current designs see the docs/ section |

The "why" ledger (complete adjudication chain): `.superpowers/sdd/<plan>/progress.md`.

## Testing

```bash
scripts/test-all.sh   # 标准入口四段 fail-fast：workspace 测试（--all-targets）/ examples / clippy / fmt
                      # 日志落 target/test-all.log，尾行 `== test-all EXIT rc=N ==` 是完成标记
```

PG / graph-engine real-database cases depend on the container matrix (single container, three databases `lingtai-pg17-all` @15436 + Neo4j @17687; DSN defaults are built into the scripts); **with the containers down, cases silently degrade to running sqlite only — all-green ≠ both backends actually ran**. For testing pitfalls, accept-m3 acceptance, and the full eval picture → **docs/testing.md**.
