# Contracts — Restructure Era (2026-12-02 onward)

English | [简体中文](frozen-contracts.zh-CN.md)

> **Authority change**: LingTai is unpublished; per ruling D2 (2026-12-02, see
> `docs/specs/2026-12-02-lingtai-ddd-restructure-design.md`) all former freeze
> clauses are lifted. This file now records the era's contract surface and the
> design rulings that survive on their merits. The old freeze text lives in git
> history.

## The gate (every batch)

1. `scripts/test-all.sh` rc=0 (colima PG matrix up; 2h budget), `cargo clippy
   --workspace --all-targets -- -D warnings`, `cargo fmt --all -- --check`,
   `scripts/accept-m3.sh` green.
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
   `lingtai gen` wording that exemption EX-4 had kept (architecture.md §10).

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
   The edge layer stays shared infrastructure (`memory_edges` table, dream link
   pass, `GET /api/graph`, AGE/Neo4j projections, entity graph).
   `graph_hits` deliberately consumes the graph **outside** ranking.
2. **`/api/stats` dream segment carries exactly six keys** (encode / audit / upgrade / merge / decay / quality — kept as a stable consumer surface; the former accept-m7 five-key lock lives here, extended by the additive `quality` key on 2026-12-08).
3. **Baseline semantics** (former accept-m1): save returns a ULID (last stdout
   line); writes land pending-review by default; dream's four auto-approve
   pipelines go straight to active with version-chain rollback + event audit
   as the safety net.
4. **Dual-backend equivalence**: identical behavioral semantics on SQLite and
   PG, locked test-by-test. This is the refactoring safety net and stays.
