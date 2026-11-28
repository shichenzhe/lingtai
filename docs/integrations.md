# Sync, Ingestion, and Integrations (integrations)

English | [简体中文](integrations.zh-CN.md)

> **Purpose**: This file is the authoritative document for LingTai's sync and ingestion integration surface — watch sync, the offline shared cache (`lingtai pull`), multi-Agent session ingestion (`lingtai-ingest`), third-party memory/rules import (`lingtai import`), and the Agent-client access surface (the MCP client panorama + the Claude Code integration assets: the three hook scripts / the settings template / the memory guidelines). Integration asset sources live in `integrations/claude-code/` (hooks in its `hooks/` subdirectory).

## 1. watch sync

- **watch**: scheduled pull (`/api/memories?status=active`, paginated) + push (upsert-by-source, mtime arbitration: server newer → skip with `skipped_stale`); **initial alignment is pull-then-push** (prevents an older local copy from overwriting a newer server state); auto-memory directory file events trigger push with debounce / pull on a timer; **deletes do not propagate** (Remove events are skipped — file deletion only ever happens locally). When a require_approval hit occurs, push lands as pending (write governance: see [architecture.md](architecture.md)). When `shared_cache_dir` is configured, the OKF shared tree is refreshed along the way. In a cluster deployment ([deployment.md](deployment.md) §7 Topology C) the member-side `server_url` / `LINGTAI_URL` simply points at the nginx load-balancer address — watch and the `lingtai local` gateway work unchanged.

## 2. Offline shared cache (`lingtai pull`)

- **Offline shared cache (`lingtai pull`)**: pulls the shared-memory OKF file tree from serve down into `shared_cache_dir` (MEMORY.md / profile.md / manifest.toml; atomic write + manifest), so retrieval falls back to the local tree when disconnected (offline fallback). **Snapshot-view semantics** (what the server no longer has, the local tree no longer has either); **a non-empty directory without a manifest refuses to be overwritten** (guards against wiping user files by mistake).

## 3. Multi-Agent session ingestion (`lingtai-ingest`)

- **Multi-Agent session ingestion (`lingtai-ingest`)**: the registry carries 11 resolvable agents (claude-code / codex / gemini-cli / opencode / pi / cursor / trae with two instances in one file / workbuddy / deepseek-harness / qoder + **docs = local-directory document ingestion [M74, GAP-8 thin slice]**) + 2 stubs awaiting format samples (qwen-office / doubao-work — the registry's error points the way). **docs shape**: `lingtai ingest docs --path <dir>` walks recursively for `.md` + `.pdf` (M87, D5 first step: pdf-extract text extraction, pure-Rust zero-binary; a failed extraction skips that file at the file level — warn, never blocks the batch; **pdf keeps its `.pdf` extension in rel_path/session_key so same-stem a.md/a.pdf never collide**, md stays extension-stripped); each file is one independent segment (session_key = extension-stripped relative path for md, extension-kept for pdf, same-name files in different dirs never collide; ts = mtime; the whole file is one message); markdown image/link references survive as plain text (M70 spirit); no default roots (`--path` mandatory on CLI); **serve incremental scheduling now works via the `[ingest.roots]` channel** (M75: `[ingest.roots] docs = ["<dir>"]` plus `"docs"` in `agents` enables incremental ingestion; a present key fully replaces default roots). Shared layer extract.rs: segmentation at 30-min windows / 20 messages, 24k truncation, credential redaction as a mandatory filter, at-timestamp fidelity, machine=`hostname -s`. **Session image reference placeholders (M70)**: the claude-code adapter emits a placeholder line `[图片 sha256=<64hex> mime=<m> bytes=<n>]` for image parts at message-content top level and inside tool_result (fingerprint = sha256 over the base64-decoded bytes; bad base64 / non-base64 shapes degrade to `sha256=?`). The image payload itself stays in the source JSONL (session_key + fingerprint can re-locate it); the retrieval side never decodes. tool_result text is still stripped (M35 contract unchanged). Three consumption surfaces converge idempotently on the same key `(owner, machine, session_id)`:

  - `lingtai ingest`: one-shot import of stock history (--since/--limit/--dry-run);
  - serve `ingest_sched`: incremental scheduling (`[ingest]` agents/interval_secs=300/quiet_secs=120; empty `agents` = no spawn; the watermark reuses the dream_state key `ingest:<agent>:<path>`; event `ingest.scan`);
  - session-end hook: reported when a Claude Code session ends (see §4 of this file).

  **docs embedded-image recognition (M82, optional `[llm.vision]`)**: pointing a VLM at docs ingestion turns markdown inline image references into description placeholder lines at ingest time (the M70 placeholder precedent, now carrying the description text):

  ```markdown
  ![架构图](assets/arch.png)          # before (or when unconfigured / on failure)
  [图片 alt="架构图" path="assets/arch.png" sha256="<16hex>"] 一张三层架构示意图，图中文字为……
  ```

  - **serve route**: `[llm.vision]` in the server config (base_url/model/api_key — an OpenAI-compatible multimodal endpoint) + the M75 `[ingest.roots]` docs scheduling; the description cache lands at `<data_dir>/imgcache/`.
  - **CLI route**: the same `[llm.vision]` shape in the **client** config `~/.lingtai/config.toml`, consumed by `lingtai ingest docs --path <dir>`; the cache lands at `~/.lingtai/imgcache/`. **`lingtai config set` has no channel for this key — hand-edit the TOML** (see [docs/configuration.md](configuration.md) §10).
  - Boundary set: only inline **relative-path** refs `![alt](rel)` are recognized — `http(s)://` and absolute paths are skipped verbatim; preprocessing = proportional downscale when the long edge >1568 + JPEG q85 (small images pass through; GIF takes the first frame); the cache is keyed by the **original** image's sha256 (a re-describe never fires for an unchanged image); thinking models need `enable_thinking = false`. Fail-open everywhere: read/decode/VLM failures keep the original line and count (`图片描述 X/失败 Y` appended to the CLI summary only when non-zero) — file ingestion is never blocked.
  - PDF ingestion is deferred by ruling (no mature Rust path for embedded images + OCR) — convert to markdown externally and drop it into the docs root instead.

  Each adapter ships measured **default scan roots** (`default_roots()`, defaulting to whichever exist; when none exist, `ingest` errors out and lists the default roots — specify one with `--path <root>`); SQLite-shaped sources are always opened **read-only** (missing table / missing database = an empty scan, not an error).

## 4. Agent client access (MCP)

LingTai connects to **any MCP-capable Agent client** — Claude Code, Codex CLI, Cursor, OpenCode, Gemini CLI, Windsurf, VS Code, and more. On top of MCP, the ingestion side separately supports import from 13 session/document sources (11 implemented adapters [incl. the M74 docs shape] + 2 stubs — see §3).

### 4.1 Generic MCP access (any client)

Two connection forms cover every MCP client (pick whichever matches the client's config shape):

- **stdio gateway form**: register an `mcpServers.lingtai` entry (JSON-shaped client config) / an `[mcp_servers.lingtai]` section (TOML-shaped) whose launch command is `lingtai local` — the per-machine stdio MCP gateway (default `127.0.0.1:8421`) that forwards uniformly to serve;
- **http form**: point the client at the serve endpoint `http://<host>:8420/mcp` (streamable-http MCP; in multi-user mode a normal user's direct `/mcp` connection is since M76 usable under tool-layer identity clamping — scope locked to `personal:<sub>`, capture owner forced, row-level gate; the local gateway holding that user's token remains the full form for team/project shared-library work, see [architecture.md](architecture.md) §5).

### 4.2 Claude Code deep integration (`integrations/claude-code/`)

Claude Code is the deepest-integrated client: it ships the **complete integration assets** (MCP settings template + the three hook scripts + the memory spec); `lingtai install claude-code` (§4.6) wires them in automatically, and the three manual steps below are the manual way (for the full MCP wire picture see [docs/api.md](api.md)). Directory contents: `hooks/` (three scripts) + `settings.example.json` + `CLAUDE-memory.md`.

1. **MCP**: copy the `mcpServers.lingtai` block from `settings.example.json` into your project (or `~/.claude/settings.json`); point `env.LINGTAI_URL` at the serve address.
2. **Hooks**: in the settings template's three hook commands, replace `/path/to` with this repository's actual path; optional env vars are listed on each script's line below (`LINGTAI_USER` / `LINGTAI_URL` / `LINGTAI_TOKEN`).
3. **Memory guidelines**: merge `CLAUDE-memory.md` into your project `CLAUDE.md` — the iron rules such as retrieve-before-answer and semantic-requires-two-independent-scenarios are in §4.5.

**Skill distribution (`lingtai gen --target skill-md`, M55)**: compiles active procedural memories into agentskills.io-compatible `lingtai-<id>/SKILL.md` trees that Claude Code (and the agentskills ecosystem) loads natively — the same memory set distributed in a third form, alongside agents-md for generic Agent clients and cursor-rules for Cursor (one sedimentation, multi-client distribution). Two landing forms: **project-level** — the default `--out` lands in the project's `./.claude/skills`; **user-level** — `--out ~/.claude/skills` (a personal skill pool across projects). The tree is a snapshot of the current active set: rerun gen to re-sync after memory changes/deletions. Exposure note: with `--scope` omitted the pull spans all scopes — personal memories landing in a project directory are exposed once `.claude/skills` enters git, so self-limit via `--scope` (the project-level form suits `team:`/`project:` scope memories; the user-level form suits personal ones). Full form/boundaries in [docs/api.md](api.md) §5.

### 4.3 The three hook scripts

- **`hooks/session-start.sh`**: injects the `lingtai index` memory index (a catalog view of ≤200 lines; the Agent drills into details on demand over MCP); `LINGTAI_USER` selects the scope (default `personal:default`); lingtai missing / failing / empty index all exit 0 silently — it never blocks the session.
- **`hooks/session-end.sh`**: reads `transcript_path` / `session_id` from stdin JSON and archives the session ledger via curl straight to `POST /api/capture` (not via the CLI — `LINGTAI_URL` is the report address; `LINGTAI_TOKEN` carries credentials explicitly; when serve runs without auth, none is injected).
- **`hooks/precompact.sh`**: prints a plain-text pre-compaction context hint to stdout (**Claude Code PreCompact contract**: additionalContext is not supported; output beginning with `{` gets JSON-parsed with no fallback — hence always plain text; the official per-hook injection cap is **10000 characters**, and the over-limit case keeps the first 10k + appends the official truncation marker); self-truncates at 120 lines / 9500 characters (leaving headroom under the official counting); lingtai missing / failing / empty index exits 0 silently — it never blocks compaction.

### 4.4 The settings template (`settings.example.json`)

- `mcpServers.lingtai`: command `lingtai` + args `local` (the per-machine stdio MCP gateway); env sets `LINGTAI_URL` (the token is injected via `LINGTAI_TOKEN` — env takes precedence over `[client] auth_token` in `~/.lingtai/config.toml`; when serve runs without auth, configure nothing and send nothing; comment keys inside the template must be deleted once used).
- The three hook templates: `SessionStart` / `SessionEnd` wire up their corresponding scripts directly; `PreCompact` carries `matcher: "manual|auto"` — both compaction trigger modes pass through precompact.sh.

### 4.5 The memory guidelines (`CLAUDE-memory.md`)

Agent usage guidelines to merge into the project `CLAUDE.md` (per the file's current content):

- Session-start retrieval: go straight to `mem_search` hybrid retrieval across all types (type routing was evaluated and dropped — no per-type rounds; with a reranker configured, hits are reranked automatically, with episodic and semantic participating in the same pool); when process details / provenance are needed, `mem_source` drills down along the pointer — semantic's `lt:e:` entries lead to the episodic originals (drill-down can continue), episodic's `lt:t:` entries lead to the raw transcript text.
- For questions touching past work / preferences / lessons learned, run `mem_search` before answering; when the user says "remember this / always do it this way from now on", call `mem_add` (pick the type by: episodic = one-off event, procedural = fixed procedure, semantic = verified pattern; never tag semantic without validation across two independent scenarios).
- When an existing memory looks wrong / outdated, do not pile a contradicting `mem_add` on top of it — propose a correction instead: `mem_edit(id, ...)` (at least one of body/title/tags/confidence; omitted fields keep the target's values) or `mem_deprecate(id, reason)` (reason required). Both only create a **pending proposal** — proposals pass the gate by human review, and the memory is not modified until a person approves (via the existing review face; an approved deprecation moves the memory to conflict — out of search but traceable). Track progress by reading the proposal row back with `mem_get`, and reach the target original with `mem_source` along the `lt:edit:` / `lt:deprecate:` pointer.
- When a retrieved hit proves useful — or useless — in the task at hand, report it on the spot with `mem_feedback(memory_id, signal, query?)`: `signal` is the binary `"adopted"` (you used/trusted the hit) or `"rejected"` (it was useless or wrong); judge and report immediately, no batching needed, and pass the original query whenever available (it powers retrieval-quality analytics).
- The 【LingTai 记忆索引】 injected into new sessions is only a catalog — drill into details with `mem_get`; before context compaction (/compact or automatic compaction) the index is injected again — if clues go missing after compaction, recover them with `mem_search` instead of inventing them.
- When the server is unreachable (MCP call failure / `lingtai doctor` FAIL), fall back to the local copy of shared memory: first read the master index at `<shared_cache_dir>/MEMORY.md`, locate the scope, then read the subdirectory `MEMORY.md`, or Grep the tree directly (frontmatter scope/type/tags all work as grep anchors). The copy is a snapshot as of `manifest.toml`'s `generated_at`; label it truthfully when citing; while offline, write operations are unavailable (tell the user honestly; never fabricate a successful write).

### 4.6 Quick-setup commands (`lingtai install` / `lingtai uninstall`)

`lingtai install <target>` wires a client up in one shot — it writes the client-side integration assets (MCP registration / hooks / memory spec) automatically; `lingtai uninstall <target>` removes exactly what install wrote. Five targets:

| target | What install writes |
|---|---|
| `claude-code` | MCP registration `~/.claude.json` (`mcpServers.lingtai`) + the three hook scripts `~/.lingtai/hooks/` (`session-start.sh` / `session-end.sh` / `precompact.sh`, 0755) + hooks wiring `~/.claude/settings.json` (SessionStart / SessionEnd / PreCompact merge) + memory spec `~/.claude/CLAUDE.md` (marker section) |
| `codex` | the `[mcp_servers.lingtai]` section in `~/.codex/config.toml` |
| `cursor` | the `mcpServers.lingtai` key in `~/.cursor/mcp.json` |
| `gemini-cli` | the `mcpServers.lingtai` key in `~/.gemini/settings.json` (M63) |
| `opencode` | the `mcp.servers.lingtai` key in `~/.config/opencode/opencode.json` — OpenCode's V2 two-level key path (server names directly under `mcp` are a deprecated V1 form we don't write) with the heterogeneous entry `{"type": "local", "command": ["<exe>", "local"]}` (argv array, M63) |

Form: all five targets register the **stdio gateway** `lingtai local` — `command` is the absolute path of the lingtai binary install runs under (client launch needs no PATH lookup), with `args = ["local"]` for the command/args form and the argv-array form for OpenCode; nothing credential-bearing is written into the client config — credentials stay converged in `~/.lingtai/config.toml` (read by the `local` gateway and the CLI surface). Known boundary: the OpenCode path is the fixed `~/.config/opencode/opencode.json` — `XDG_CONFIG_HOME` redirection is not honored (the only XDG-convention consumer among the five targets).

Semantics: re-running install is idempotent (existing sections / keys are replaced in place, hook entries converge to exactly one entry of ours, the memory-spec marker section converges to exactly one block; a corrupt client-config JSON or an unclosed marker section errors out — writes already completed before the error remain in place and converge on the next install, since each step alone is idempotent); uninstall is symmetric and touches nothing beyond install's own writes — nothing installed means an idempotent no-op. After install: restart the client to take effect, then `lingtai doctor` verifies server connectivity (`lingtai config init` + `lingtai config set server_url <serve address>` first if the server address is not configured yet). On an LDAP-enabled server (M50) the credential half-step is also self-service: `lingtai login` (username+password → token written into `[client] auth_token`, skeleton-start if the file is absent) replaces the admin handing out tokens — install wires the client, login supplies the credential.

§4.1–4.2 above remain the manual way (pick them when you need custom paths / partial wiring).

## 5. Third-party memory/rules import (`lingtai import`, M59)

`lingtai import` ingests third-party memory/rules files into the store — the reverse direction of gen, closing the loop with the other tools' rule formats (Claude `/import`, Codex `/import`, and `/init` absorbing `.cursor/rules` / `.windsurf` / `.clinerules` are the industry reference points). Five formats (plus `auto`):

| Format | Source shape | Parsing |
|---|---|---|
| `mirror` | lingtai's own `memory_md`/OKF entry | frontmatter `type` / `scope` / `tags` (JSON array) / `sources` (JSON) mapped losslessly onto the entry + body; `title` = frontmatter key or the first `# ` heading |
| `cursor-rules` | `.cursor/rules/*.mdc` | frontmatter `description` (title fallback: the first `# ` heading wins, else the description capped at 300 chars) / `globs` (→ tags; array and comma/space-separated string both accepted); body = content |
| `windsurf` | `.windsurf/rules/*.md` | frontmatter `trigger` / `description` → tags; body = content |
| `clinerules` | `.clinerules` and free markdown (`CLAUDE.md` style) | split per R-M59-2: one entry per `## ` second-level heading (title = the heading text), `### ` third-level subsections merge into the parent entry (not split separately), a file without any `## ` = one whole-file entry (title = the file-name stem) |
| `agents-md` | lingtai gen's `AGENTS.md` output (round-trip) | header `> scope: <s>｜共 N 条` line → scope default; `## 规则（semantic）` / `## 流程（procedural）` / `## 项目：<p>` sections → type/scope mapping (project-section entries scope=`project:<p>`, type inherited from the parent section); `### <title>` one entry each; `> 来源: <ULID>` footer lines stripped out of the body; the L0-summary and handoff-note sections are skipped (not memory entries) |

`--format auto` (the default) sniffs **per file** (a mixed directory is legal), in order: `.mdc` extension → cursor-rules; path contains `.windsurf/` → windsurf; path contains `.clinerules` → clinerules; body contains an agents-md section header (`## 规则（semantic）` or `## 流程（procedural）`) → agents-md; frontmatter `type:` whose value is a legal memory type → mirror; anything else → clinerules (the free-split fallback). `--path` (default `.`) takes a directory (recursive `.md`/`.mdc` collection) or a single file; `--scope` / `--type` are batch-level overrides that also override the per-format parsed values (type defaults to `semantic`); `--dry-run` parses and reports with zero network; `--limit N` caps imported entries (guarding against a mistyped large directory). Frontmatter is a hand-rolled minimal parser (R-M59-5, zero new dependencies): scalar `key: value` lines with quoted strings and JSON-array tags; nested/multi-line YAML is not supported (unsupported keys are skipped, not fatal).

**Source key and idempotence**: every entry lands through `POST /api/memories/upsert-by-source` **direct active** (watch-family machine-source semantics — not the pending path of REST save / mem_add; confidence 0.6) under the source key `import:<fmt>:<rel>#<n>` — unique per entry (`#<n>` = the split index inside the file, whole-file entries `#0`; `rel` = the path relative to the `--path` root with `/` separators). Rerunning from the same root is idempotent: identical bodies count `unchanged` (the client content-compare gate sends zero requests), changed bodies take the server's update branch (`updated`); the report tallies imported / updated / unchanged / skipped per run. The `import:` prefix is deliberately not an `lt:` pointer — `memories_by_source_prefix("import:")` is the bulk-claim face for retirement/cleanup. Boundaries: (a) the `mtime` sent is the file's epoch seconds as f64 (the endpoint contract, same form as watch pushes — it feeds the stale arbitration); (b) with the body unchanged the upsert is a no-op — **editing only title/tags/scope/type metadata on an already-imported entry requires retiring the old entries first (source-prefix bulk deprecation) and re-importing**; (c) `extra_sources` (a mirror entry's original `sources`, an agents-md entry's source ULIDs) are **not** sent (R-M59-7: the frozen channel takes a single source; provenance stays resident in the source file — round-trip traceability is preserved on the file side); (d) title/body/tags pass the ten-rule credential Redactor on import (third-party files may carry secrets); (e) changing the `--path` root changes `rel` and therefore mints new keys/new entries (idempotence is premised on re-running from the same root). Safety net (R-M59-3): version-chain rollback + source-prefix bulk deprecation, and governance `require_approval` still gates the write where configured.

**The bidirectional closed loop** (one sedimentation, multi-format interop — text diagram):

- **gen → other tools**: `lingtai gen --target agents-md | cursor-rules | skill-md` compiles the store's active memories into `AGENTS.md` (generic Agent clients), `.cursor/rules/*.mdc` (Cursor), and `.claude/skills` trees (Claude Code / the agentskills ecosystem) — lingtai memories consumed through the other tools' native rule/skill mechanisms;
- **other tools → lingtai**: `lingtai import` ingests the other tools' rules and memory markdown (`.cursor/rules`, `.windsurf/rules`, `.clinerules`, `CLAUDE.md`, …) back into the store under `import:` source keys — third-party rules become searchable, dream-consolidated memories;
- **OKF tree**: `lingtai pull` snapshots the shared-memory OKF file tree (mirror-format markdown) into `shared_cache_dir` for offline retrieval, and the `md` export face emits the same mirror format — that tree is re-importable elsewhere with `--format mirror`.
