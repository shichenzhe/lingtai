# Frozen Contracts

English | [简体中文](frozen-contracts.zh-CN.md)

> **Purpose**: This file is the single authority for LingTai's frozen contracts — the full clauses, the revision rules, and the authorized extension surface to date. The freeze section in CLAUDE.md is a quick view linking here; in case of conflict this file prevails. Revising any clause requires explicit authorization from the controller and an entry in the SDD ledger.

## Frozen Contracts and the Compatibility Invariant (must-read before touching anything)

1. **Acceptance scripts are change-frozen**. The current verification surface:
   - **Active**: `scripts/accept-m3.sh` (PG serve end-to-end acceptance — cargo's serve e2e runs sqlite only and `dual_tests` stop at the store layer, so this is the one surface cargo cannot cover); the shared skeleton `scripts/lib.sh` (change-frozen alike); `scripts/test-all.sh`; `scripts/devlog-bootstrap.sh`.
   - **Archived** under `scripts/archive/` (zero content changes; re-run directly via `bash scripts/archive/accept-m<N>.sh`): accept-m1 (**permanently frozen** user contract, identity preserved), m2, m5, m7, m8, m9, m30, m31, m32, m44, m46, and cleanup-tmp. Archive rationale: cargo coverage already spans dream's ten passes (13 dedicated test files), the `mcp/tests/{direct,rest,smoke_stdio}` wire trio, `tests/{handoffs,project_team}.rs`, and cli real-serve e2e.
   - **Revision rule**: modifying any acceptance script (archived ones and `lib.sh` included) requires explicit controller authorization and an SDD ledger entry, with each revision site marked by a ruling-id comment inside the script.
   - **Known loss**: the full-chain serial view (bash end-to-end with a real serve + scheduler + stub LLM, e.g. the /review observation e2e and the admin-plane UI) sits outside the day-to-day verification surface — re-run the archived scripts when needed.
   - Historical revision details and ruling IDs: `.superpowers/sdd/<plan>/progress.md`.
2. **`config.example.toml` has zero effective keys**: only comments are allowed (locked by the `example_config_effective_keys_frozen` test); the sed target strings `8420` / `./data` / `interval_secs = 300` must not be touched.
3. **MCP wire stability**: tool signatures and parameter shapes do not change; new capabilities arrive as new tools, REST-only optional parameters (explain and since/until follow this form), or additive keys. Authorized extension surface to date: the fifth tool `mem_source(id)` and the additive `sources_readable` key on `mem_get`; the ninth/tenth tools `skill_list(limit?, scope?)` / `skill_read(name)` (M92, R-M92-2 — the in-store skill channel; renderer single-sourced in lingtai-mcp, byte-identical to gen skill-md output); the `mem_search` return is the object envelope `{hits, graph_hits?}` (a recorded exception — tool name, parameter names, and hits entry shape untouched; an array top level cannot take additive keys, so legacy index-style consumers adapt via `.hits`). **M94 additive record (2026-11-30)**: protocol generation upgraded to 2026-07-28 (advertised alongside 2025-06-18 — dual generation, sessionless direct connection via per-request `_meta` for the new generation); the new `server/discover` and `subscriptions/listen` endpoints are protocol-face additive (tool signatures / parameter shapes / return envelopes unchanged); the OAuth authorize response now carries `iss` (RFC 9207 compliance, additive).
4. **Baseline behavioral contract** (locked by accept-m1): tool semantics, save returning a ULID (last line of stdout), pending-review by default, etc.
5. **Compatibility invariant**: single token / no auth + default configuration = **zero drift** for existing behavior; all existing tests plus acceptance scripts staying green without modification is the gate for every batch.
6. The `/api/stats` dream segment always carries exactly five keys (accept-m7 frozen assertion).
7. **No third retrieval graph road**. Negative-result readings from the real-corpus A/B (frozen v4 devlog library: 1342 memories, 8565 link edges, hybrid form, 219 queries):

   | Configuration | MRR | r@5 |
   |---|---|---|
   | Two-road fusion baseline | 0.8531 | 0.9725 |
   | Baseline + graph road (w=0.1) | 0.688 (-19.4%) | 0.9450 |
   | Baseline + graph road (w=0.3) | 0.6888 | 0.9450 |

   Both arms were hurt equally, weight-independently — the third RRF road itself pollutes ranking (the link pass's "same-topic" weak consensus crowds out strong hits). Accordingly the `[search]` `graph_weight` / `edge_weight_floor` keys, the `graph_rank` explain key, and `rrf_add_road` do not exist in the current code. The edge layer remains shared infrastructure: the `memory_edges` table, the dream link pass, `GET /api/graph`, the AGE/Neo4j graph projections, and the entity graph (independently implemented, zero dependency on the removed code). The `graph_hits` block deliberately consumes the graph **outside** ranking (independent context, no fusion) — the design lesson drawn from this negative result.
