# Sync, Ingestion, and Integrations (integrations)

English | [简体中文](integrations.zh-CN.md)

> **Purpose**: This file is the authoritative document for LingTai's sync and ingestion integration surface — watch sync, the offline shared cache (`lingtai pull`), multi-Agent session ingestion (`lingtai-ingest`), and the Claude Code integration assets (the three hook scripts / the settings template / the memory guidelines). Integration asset sources live in `integrations/claude-code/` (hooks in its `hooks/` subdirectory).

## 1. watch sync

- **watch**: scheduled pull (`/api/memories?status=active`, paginated) + push (upsert-by-source, mtime arbitration: server newer → skip with `skipped_stale`); **initial alignment is pull-then-push** (prevents an older local copy from overwriting a newer server state); auto-memory directory file events trigger push with debounce / pull on a timer; **deletes do not propagate** (Remove events are skipped — file deletion only ever happens locally). When a require_approval hit occurs, push lands as pending (write governance: see [architecture.md](architecture.md)). When `shared_cache_dir` is configured, the OKF shared tree is refreshed along the way.

## 2. Offline shared cache (`lingtai pull`)

- **Offline shared cache (`lingtai pull`)**: pulls the shared-memory OKF file tree from serve down into `shared_cache_dir` (MEMORY.md / profile.md / manifest.toml; atomic write + manifest), so retrieval falls back to the local tree when disconnected (offline fallback). **Snapshot-view semantics** (what the server no longer has, the local tree no longer has either); **a non-empty directory without a manifest refuses to be overwritten** (guards against wiping user files by mistake).

## 3. Multi-Agent session ingestion (`lingtai-ingest`)

- **Multi-Agent session ingestion (`lingtai-ingest`)**: the registry carries 10 resolvable agents (claude-code / codex / gemini-cli / opencode / pi / cursor / trae with two instances in one file / workbuddy / deepseek-harness / qoder) + 2 stubs awaiting format samples (qwen-office / doubao-work — the registry's error points the way). Shared layer extract.rs: segmentation at 30-min windows / 20 messages, 24k truncation, credential redaction as a mandatory filter, at-timestamp fidelity, machine=`hostname -s`. Three consumption surfaces converge idempotently on the same key `(owner, machine, session_id)`:
  - `lingtai import`: one-shot import of stock history (--since/--limit/--dry-run);
  - serve `ingest_sched`: incremental scheduling (`[ingest]` agents/interval_secs=300/quiet_secs=120; empty `agents` = no spawn; the watermark reuses the dream_state key `ingest:<agent>:<path>`; event `ingest.scan`);
  - session-end hook: reported when a Claude Code session ends (see §4 of this file).

  Each adapter ships measured **default scan roots** (`default_roots()`, defaulting to whichever exist; when none exist, `import` errors out and lists the default roots — specify one with `--path <root>`); SQLite-shaped sources are always opened **read-only** (missing table / missing database = an empty scan, not an error).

## 4. Claude Code integration assets (`integrations/claude-code/`)

Directory contents: `hooks/` (three scripts) + `settings.example.json` + `CLAUDE-memory.md`.

**Three-step setup** (this section is the authority for the setup manual; for the full MCP wire picture see [docs/api.md](api.md)):

1. **MCP**: copy the `mcpServers.lingtai` block from `settings.example.json` into your project (or `~/.claude/settings.json`); point `env.LINGTAI_URL` at the serve address.
2. **Hooks**: in the settings template's three hook commands, replace `/path/to` with this repository's actual path; optional env vars are listed on each script's line below (`LINGTAI_USER` / `LINGTAI_URL` / `LINGTAI_TOKEN`).
3. **Memory guidelines**: merge `CLAUDE-memory.md` into your project `CLAUDE.md` — the iron rules such as retrieve-before-answer and semantic-requires-two-independent-scenarios are in §4.3.

### 4.1 The three hook scripts

- **`hooks/session-start.sh`**: injects the `lingtai index` memory index (a catalog view of ≤200 lines; the Agent drills into details on demand over MCP); `LINGTAI_USER` selects the scope (default `personal:default`); lingtai missing / failing / empty index all exit 0 silently — it never blocks the session.
- **`hooks/session-end.sh`**: reads `transcript_path` / `session_id` from stdin JSON and archives the session ledger via curl straight to `POST /api/capture` (not via the CLI — `LINGTAI_URL` is the report address; `LINGTAI_TOKEN` carries credentials explicitly; when serve runs without auth, none is injected).
- **`hooks/precompact.sh`**: prints a plain-text pre-compaction context hint to stdout (**Claude Code PreCompact contract**: additionalContext is not supported; output beginning with `{` gets JSON-parsed with no fallback — hence always plain text; the official per-hook injection cap is **10000 characters**, and the over-limit case keeps the first 10k + appends the official truncation marker); self-truncates at 120 lines / 9500 characters (leaving headroom under the official counting); lingtai missing / failing / empty index exits 0 silently — it never blocks compaction (R-M7-4).

### 4.2 The settings template (`settings.example.json`)

- `mcpServers.lingtai`: command `lingtai` + args `local` (the per-machine stdio MCP gateway); env sets `LINGTAI_URL` (the token is injected via `LINGTAI_TOKEN` — env takes precedence over `[client] auth_token` in `~/.lingtai/config.toml`; when serve runs without auth, configure nothing and send nothing; comment keys inside the template must be deleted once used).
- The three hook templates: `SessionStart` / `SessionEnd` wire up their corresponding scripts directly; `PreCompact` carries `matcher: "manual|auto"` — both compaction trigger modes pass through precompact.sh.

### 4.3 The memory guidelines (`CLAUDE-memory.md`)

Agent usage guidelines to merge into the project `CLAUDE.md` (per the file's current content):

- Session-start retrieval: go straight to `mem_search` hybrid retrieval across all types (M36's final ruling A3-1 declared type routing the loser — no per-type rounds; with a reranker configured, hits are reranked automatically, with episodic and semantic participating in the same pool); when process details / provenance are needed, `mem_source` drills down along the pointer — semantic's `lt:e:` entries lead to the episodic originals (drill-down can continue), episodic's `lt:t:` entries lead to the raw transcript text.
- For questions touching past work / preferences / lessons learned, run `mem_search` before answering; when the user says "remember this / always do it this way from now on", call `mem_add` (pick the type by: episodic = one-off event, procedural = fixed procedure, semantic = verified pattern; never tag semantic without validation across two independent scenarios).
- The 【LingTai 记忆索引】 injected into new sessions is only a catalog — drill into details with `mem_get`; before context compaction (/compact or automatic compaction) the index is injected again — if clues go missing after compaction, recover them with `mem_search` instead of inventing them.
- When the server is unreachable (MCP call failure / `lingtai doctor` FAIL), fall back to the local copy of shared memory: first read the master index at `<shared_cache_dir>/MEMORY.md`, locate the scope, then read the subdirectory `MEMORY.md`, or Grep the tree directly (frontmatter scope/type/tags all work as grep anchors). The copy is a snapshot as of `manifest.toml`'s `generated_at`; label it truthfully when citing; while offline, write operations are unavailable (tell the user honestly; never fabricate a successful write).
