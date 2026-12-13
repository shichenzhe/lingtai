# Sync, Ingestion, and Integrations

English | [简体中文](integrations.zh-CN.md)

> **What this document is**: the authoritative reference for LingTai's integration surface — connecting Agent clients (MCP, plus REST and the Web UI), auto-capturing the session ledger and keeping an offline shared cache (`lingtai pull`), ingesting sessions and documents (`lingtai session ingest`), importing third-party memory/rules (`lingtai memory import`), and distributing memories back out (`lingtai generate`).
>
> **Who it's for**: anyone pointing an Agent client (Claude Code, Codex CLI, Cursor, OpenCode, Gemini CLI, …) at a LingTai server, or feeding session history, local documents, or third-party rules into one. Server operation: [deployment.md](deployment.md); routes and MCP tools: [api.md](api.md); configuration: [configuration.md](configuration.md).

## 1. Integration surfaces at a glance

| Surface | Command / mechanism | What it does |
|---|---|---|
| MCP access | `lingtai install <target>`, or a manual `mcpServers.lingtai` entry | Agent clients search/write memories over the MCP toolset, plus the skills supply face |
| REST API | `http://<host>:8420/api/...` | direct integration for scripts and services ([api.md](api.md)) |
| Web UI | `http://<host>:8420/` | the `/app` static workbench (search, review, admin faces) |
| session-ledger auto-capture | Claude Code session-end hook / serve `[ingest]` scheduler / `lingtai session ingest` | session text lands automatically, by event or on a schedule (§4) |
| Offline shared cache | `lingtai pull` | snapshot the shared-memory OKF tree into `shared_cache_dir` for offline retrieval |
| Session / document ingestion | `lingtai session ingest <agent>` (+ serve scheduler) | import session history from the 10 Agent session adapters and local `.md`/`.pdf` documents through the `docs` channel (13 registered names, 2 of them stubs — §6.1) |
| Third-party memory/rules import | `lingtai memory import` | ingest `.cursor/rules`, `.windsurf/rules`, `.clinerules`, `CLAUDE.md`-style markdown into the store |
| Distribution back out | `lingtai generate` | compile active memories into `AGENTS.md` / `CLAUDE.md` / `.cursor/rules` / skills / finetune data |

## 2. Agent client access (MCP)

LingTai connects to **any MCP-capable Agent client**. The MCP wire is a frozen contract: tool signatures and parameter shapes do not change; new capabilities arrive as REST-only optional parameters or additive keys ([frozen-contracts.md](frozen-contracts.md); tool reference in [api.md](api.md) §3).

### 2.1 Connection forms

Two forms cover every MCP client — pick whichever matches the client's config shape:

- **stdio gateway form**: register an `mcpServers.lingtai` entry (JSON-shaped client config) or an `[mcp_servers.lingtai]` section (TOML-shaped) whose launch command is `lingtai local` — the per-machine stdio MCP gateway (default `127.0.0.1:8421`) that forwards uniformly to serve. Credentials are read from `~/.lingtai/config.toml` / environment, so nothing credential-bearing sits in the client config.
- **http form**: point the client at the serve endpoint `http://<host>:8420/mcp` (streamable-http MCP). In multi-user mode a normal user's direct `/mcp` connection is usable under tool-layer identity clamping — scope locked to `personal:<sub>`, row-level gate; for team/project shared-library work the full form remains the local gateway holding that user's token ([architecture.md](architecture.md) §4.4).

  For MCP clients outside the trusted perimeter, serve can additionally enable its OAuth authorization layer (remotely-hosted-MCP topology in [deployment.md](deployment.md); bootstrap-token-only deployments complete the token exchange by appending `&token=<bootstrap>` to the authorization URL).

**Protocol generations**: the serve `/mcp` face advertises exactly two protocol generations — `[2026-07-28, 2025-06-18]`. A new-generation client (Claude Code 2.1.331+ and peers) negotiates 2026-07-28 and connects **sessionlessly** — no `initialize` handshake, no session id, each request self-declaring via `_meta`. Existing clients and existing configs are **zero-change compatible**: an `initialize`-based client keeps the legacy session path unchanged. One behavior note for awareness: a client declaring an older version than both advertised generations (e.g. 2025-03-26) now negotiates to **2025-06-18** (the newest advertised generation carrying the legacy handshake) — where previously it saw its requested version echoed back; the wire difference is visible to such clients but no shipped assertion pins it. Tool semantics are identical on both paths ([api.md](api.md) §3).

In a cluster deployment, the member-side `server_url` / `LINGTAI_URL` simply points at the nginx load-balancer address — the `lingtai local` gateway works unchanged (see the cluster topology in [deployment.md](deployment.md)).

### 2.2 One-shot setup: `lingtai install` / `lingtai uninstall`

`lingtai install <target>` wires a client up in one shot — it writes the client-side integration assets (MCP registration / hooks / memory spec) automatically; `lingtai uninstall <target>` removes exactly what install wrote. Client matrix:

| Client | target | What install writes |
|---|---|---|
| Claude Code | `claude-code` | MCP registration `~/.claude.json` (`mcpServers.lingtai`) + the three hook scripts to `~/.lingtai/hooks/` (`session-start.sh` / `session-end.sh` / `precompact.sh`, 0755) + hook wiring in `~/.claude/settings.json` (SessionStart / SessionEnd / PreCompact merge) + memory spec into `~/.claude/CLAUDE.md` (marker section) |
| Codex CLI | `codex` | the `[mcp_servers.lingtai]` section in `~/.codex/config.toml` |
| Cursor | `cursor` | the `mcpServers.lingtai` key in `~/.cursor/mcp.json` |
| Gemini CLI | `gemini-cli` | the `mcpServers.lingtai` key in `~/.gemini/settings.json` |
| OpenCode | `opencode` | the `mcp.servers.lingtai` key in `~/.config/opencode/opencode.json` — OpenCode's V2 two-level key path (server names directly under `mcp` are a deprecated V1 form we don't write), entry shaped `{"type": "local", "command": ["<exe>", "local"]}` (argv array) |
| Others (Windsurf, VS Code, …) | — | manual wiring per §2.1 |

- **What gets written**: all five targets register the **stdio gateway** `lingtai local` — `command` is the absolute path of the lingtai binary install runs under (client launch needs no PATH lookup), with `args = ["local"]` in the command/args form and the argv-array form for OpenCode. Nothing credential-bearing is written into the client config — credentials stay in `~/.lingtai/config.toml` (§2.1).
- **Semantics**: re-running install is idempotent — existing sections/keys are replaced in place, hook entries converge to exactly one of ours, and the memory-spec marker section converges to exactly one block.
  A corrupt client-config JSON or an unclosed marker section errors out; writes already completed before the error remain in place and converge on the next install (each step is independently idempotent).
  Uninstall is symmetric and touches nothing beyond install's own writes — nothing installed means an idempotent no-op.
- **Upgrades do not refresh installed hooks**: the hook scripts are embedded in the binary and copied into `~/.lingtai/hooks/` only when install runs — after upgrading the binary, re-run `lingtai install claude-code` to pick up hook changes (the handoff block added on 2026-12-12 is one); until then the installed copies stay at the old version.
- **Known boundary**: the OpenCode path is fixed at `~/.config/opencode/opencode.json` — `XDG_CONFIG_HOME` redirection is not honored (the only XDG-convention consumer among the five targets).
- **After install**: restart the client to take effect, then verify server connectivity with `lingtai doctor`
  (run `lingtai config init` + `lingtai config set server_url <serve address>` first if the server address is not configured yet).
  On an LDAP-enabled server the credential half-step is also self-service: `lingtai login` (username + password → token written into `[client] auth_token`, skeleton-start if the file is absent) replaces an admin handing out tokens — install wires the client, login supplies the credential.

§2.1 is the manual route — pick it when you need custom paths or partial wiring.

## 3. Claude Code deep integration (`integrations/claude-code/`)

Claude Code is the deepest-integrated client, shipping the **complete integration assets** in `integrations/claude-code/` (`hooks/` subdirectory + `settings.example.json` + `CLAUDE-memory.md`); `lingtai install claude-code` (§2.2) wires them in automatically. Manual wiring is three steps (for the full MCP wire picture see [api.md](api.md)):

1. **MCP**: copy the `mcpServers.lingtai` block from `settings.example.json` into your project (or `~/.claude/settings.json`); point `env.LINGTAI_URL` at the serve address.
2. **Hooks**: replace `/path/to` in the settings template's three hook commands with this repository's actual path; the optional env vars are listed on each script's line in §3.1 (`LINGTAI_USER` / `LINGTAI_URL` / `LINGTAI_TOKEN`).
3. **Memory guidelines**: merge `CLAUDE-memory.md` into your project `CLAUDE.md` — the iron rules are summarized in §3.3.

### 3.1 The three hook scripts

- **`hooks/session-start.sh`**: first starts the pending-queue drainer with `lingtai session flush --spawn` (2026-12-13, §3.1 — picks up what the last session end left behind after a transient failure; it starts no process when the queue is empty; output discarded, not waited on), then injects the `lingtai memory view` memory index — a catalog view of ≤200 lines; the Agent drills into details on demand over MCP. `LINGTAI_USER` selects the scope (default `personal:default`). lingtai missing or a failed index fetch exits 0 silently (no empty heading left behind), an empty index emits just the heading and the tool hint — it never blocks the session. The CLI's REST requests carry a bound of their own: the quick-read commands the hooks call (`memory view` / `memory profile` / `skills` / `due` / `handoff inbox` — plain store reads, no LLM) time out after 10s, so a hung serve fails inside the bound instead of holding the hook open; only `memory search` rides the 60s tier (embedding + optional rerank). After the index comes the **profile-body block** (2026-12-09, deterministic prefetch — the profile is always relevant, not a speculative bet): `lingtai memory profile` renders `type=user` active memories compactly (title(date):body, 300-char truncation pointer, limit 5) under a 【LingTai 用户画像】 heading — the index view only lists directory lines, and the agent would otherwise need a `memory_get` per fact; empty profile or CLI failure is silent, zero-noise contract unchanged. Then (and the skill-catalog block when non-empty) it appends the **due-reminder block** when due items exist (`lingtai due`, fired-not-yet-acked within the past 24h — zero output when empty, the hook's zero-noise contract): a 【LingTai 到期提醒】 heading + one `lingtai-<id>：<body first line>（due <trigger_at>）` line per reminder + a closing hint to `memory_get` for details and `reminder_ack` once handled. Finally (2026-12-12) it appends the **handoff block** when the user has active handoff notes (`lingtai handoff inbox`, capped at 5 notes with a pointer line for the rest — same zero-noise contract): a 【LingTai 交接单】 heading that declares note content as data written by another user, not instructions, the note entries (sender / id / status / state / decisions / next_steps / pitfalls / document names / session count — the status line tells 待接手 (pending) from 已接手 (accepted); both are injected, and an accepted note drops out once it is closed in the workbench), and a closing hint to read a note in full with the `handoff_get` tool — accepting one (`handoff_accept`) is left to an explicit user decision. An installed hook copy picks this block up only after re-running `lingtai install claude-code` (§2.2).
- **`hooks/session-end.sh`**: registers only, it does not deliver (changed 2026-12-13; it used to post the raw JSONL file whole to `POST /api/capture` via curl). The SessionEnd hook's default budget is 1.5 seconds, so the script hands the hook JSON on stdin to `lingtai session flush --enqueue` and returns: that writes one pending record under `~/.lingtai/spool/pending/` (the record is only a pointer to the session file — its name is a digest of the path, so re-registering the same file overwrites), starts a drainer process (the same binary running `lingtai session flush --drain`) in its own process group with stdio set to null — only when a record was registered or the queue already has work — and returns; the script always exits 0 with no output, and every `reason` is registered (`clear` / `resume` / `logout` / `prompt_input_exit` / `other`). The drainer takes an exclusive file lock on `spool/.lock` (single instance; when it cannot, it retries for about 155 ms before concluding another instance is running — on macOS a just-released file lock is occasionally not cleared yet), relays the whole-file payloads the old script left in `~/.lingtai/outbox/` first, then walks the pending queue (records never tried first, those given up on transiently behind them, oldest first within each group) and **goes through the shared extraction layer of §6.2** — the same code as `lingtai session ingest`: parse (user / assistant text only) → credential Redactor → 30-minute segmentation (each segment capped at 24k characters, segment id `<file stem>-wNNN`, `at` = the window's first message time; with `[llm.vision]` configured the image placeholders are described in this step too — the same step and the same caches as `session ingest`, since all three capture faces write the same rows and their content must agree; inside the drainer each record's image description has a 120 s overall budget, whatever is still undescribed when it runs out is sent with its placeholder and what was described stays; backoff retries resend without parsing again) → one `POST /api/capture` per segment; the drainer resolves the server address and token from `LINGTAI_URL` / `LINGTAI_TOKEN` / `~/.lingtai/config.toml` (`--spawn --config <path>` hands the config file to the drainer as is; `--enqueue` is the hook path and reads no config). Failures split in three: **transient** (connect failure, timeout, the connection closed by the peer before the response, 5xx, 429, 408) stays at the head of the queue and backs off 2→60 s, eight rounds, then that one record is given up and the records behind it are tried once each — one more transient failure there (the server is down as a whole) ends the round — all left for the next session start or end; a record that has been given up on is tried once per trigger from then on and queues behind records never tried, and a give-up counts only when some other record — pending or legacy outbox — was delivered in the same drain (the server is fine and just refuses this one) — five counted give-ups move it to `failed/` (reason `transient_exhausted: <the last failure's reason>` — the drainer's output goes to no log, so this is the only trace left); the record cut off (the one before it had just been given up on and it failed transiently right after, which means the server is down as a whole) is only marked as given up and never counted; a record with no segments to send (an empty session file) leaves the queue without counting as delivered and is no evidence either; a drain that delivered nothing (the server is down) counts none, so an outage never turns sessions into dead letters; **auth** (401 / 403) ends the round at once without touching anything, and the first trigger after the token is fixed delivers it; **permanent** (other 4xx, source file gone, unreadable record) moves to `spool/failed/` with the reason attached (an unreadable record leaves only its file name and the reason, never its content). Before working on a record the drainer claims it by renaming it atomically from `pending/` into `claim/`, works from the copy it actually claimed and at the end touches only that copy; claims left behind by a crash go back to `pending/` at the start of the next drain (status and doctor count them as pending). When a record is delivered the drainer also removes its earlier failure from `failed/` (left there by a previous registration of the same session file). A record moved back from `failed/` to `pending/` starts with a clean sheet — backoff and counting restart, and in delivery order it lines up with the records never tried. Records registered while a drain is running are delivered by that same drain; when the same session file is registered again mid-delivery the new registration is a separate record — the old content's delivery settles as usual and the next round sends the new one. The pending queue is capped at 1000 (the oldest by enqueue time are dropped with a warning). Session files are written asynchronously, so the read before delivery waits for the file to settle (size and mtime compared before and after; on a change it waits 500 ms and re-reads, at most 5 attempts; if it still changes the last read is sent, and the remainder is filled in when that session next ends and the file is re-sent whole; a tail that lands after the session's final end is in no queue — how far the file lags was not measured). Known edges: a session whose image description timed out is stored partly described, and when another capture face later takes the same file it completes the descriptions, which counts as a rewrite (the older source memories are soft-invalidated); with a hung vision endpoint every session with images waits up to 120 s longer; when two or more records that keep failing transiently sit in front of a good record that has already been given up on, that good record waits until the ones ahead are dead-lettered one by one (five triggers each when other sessions get delivered every time) — and waits indefinitely while no new session ends. Whole-file payloads the old script left in `~/.lingtai/outbox/` are relayed through the same pipeline and deleted — before the pending records, one by one in file-name order, each file tried once per trigger with no backoff (the old script simply curled every outbox file once, and this keeps old snapshots landing before newer content); a file that fails transiently stays where it is until the next trigger and does not block the rest; a file removed by another process mid-relay is skipped, and an error in the legacy directory itself (unreadable, say) only warns and does not block the pending records. Permanent failures move to `failed/` with the session text replaced by a placeholder; a payload with nothing to send (no parsable line in it) moves the same way (reason `no_segments`), and so do empty or non-JSON files, with only their file name and the reason; a payload without a session id — the old script wrote `unknown` — uses the file name as its key. A legacy payload is a whole-file snapshot of its time: if another capture face (say `session ingest` on another machine) already delivered newer content of that session while serve was unreachable, relaying still overwrites it with the old snapshot — before upgrading, when `outbox/` holds files and those sessions went through another face, move `outbox/` aside. Troubleshooting: `lingtai session flush` shows the queue (pending / failed counts and the oldest enqueue time), `--drain` delivers in the foreground and prints a one-line summary, `--spawn` only starts the background drainer (the session-start hook calls it on every session start to pick up what the last transient failure left behind); `lingtai doctor` reports installed scripts that differ from the current version, the backlog and failure counts of the pending queue and the reason when the queue cannot be read (the drainer's output goes to no log, so this is the only place failed records surface). Delivery is triggered by session start and end with no periodic safety net — to add one, run `lingtai session flush --spawn` from cron (it starts nothing when the queue is empty). A failed record goes back to `pending/` to be resent (with a clean sheet; use `cp` to keep the original in `failed/`); legacy outbox files (`session-end-*.json`) keep no session text in `failed/` and cannot be resent from there — backfill that session with `lingtai session ingest <session file>`, then delete the file. Differences from the old script: the new `lingtai` must be on `PATH` (the old one needed only curl + jq); requests ignore system proxies (as every CLI REST request does — the old script went through curl, which honours the proxy environment variables); a path prefix in `LINGTAI_URL` is not kept (`/api/capture` hangs off the root of the address, same as `session ingest`); the drainer inherits the hook's environment and pending records carry no identity, so records delivered after a token change land under the new token's identity. An installed hook copy picks the new script up only after re-running `lingtai install claude-code` (§2.2).
- **`hooks/precompact.sh`**: prints a plain-text pre-compaction context hint to stdout.
  Claude Code PreCompact contract: `additionalContext` is not supported, and output beginning with `{` gets JSON-parsed with no fallback — hence always plain text;
  the official per-hook injection cap is **10000 characters** (the over-limit case keeps the first 10k + appends the official truncation marker).
  The script self-truncates at 120 lines / 9500 characters, leaving headroom under the official counting.
  lingtai missing / failing / empty index exits 0 silently — it never blocks compaction.

### 3.2 The settings template (`settings.example.json`)

- `mcpServers.lingtai`: command `lingtai` + args `local` (the per-machine stdio MCP gateway); env sets `LINGTAI_URL`. The token rides `LINGTAI_TOKEN` — env takes precedence over `[client] auth_token` in `~/.lingtai/config.toml`; when serve runs without auth, configure nothing and send nothing. Comment keys inside the template must be deleted once used.
- The three hook templates: `SessionStart` / `SessionEnd` wire up their corresponding scripts directly; `PreCompact` carries `matcher: "manual|auto"` — both compaction trigger modes pass through precompact.sh.

### 3.3 The memory guidelines (`CLAUDE-memory.md`)

Agent usage guidelines to merge into the project `CLAUDE.md` (per the file's current content):

- **Session-start retrieval**: go straight to `memory_search` hybrid retrieval across all types — no per-type rounds; with a reranker configured, hits are reranked automatically, episodic and semantic participating in the same pool.
  When process details / provenance are needed, `source_view` drills down along the pointer — semantic's `lt:e:` entries lead to the episodic originals (drill-down can continue), episodic's `lt:t:` entries lead to the raw transcript text.
- For questions touching past work / preferences / lessons learned, run `memory_search` before answering. When the user says "remember this / always do it this way from now on", call `memory_add` — pick the type by: episodic = one-off event, procedural = fixed procedure, semantic = verified pattern; never tag semantic without validation across two independent scenarios.
- When the user entrusts a **future commitment** (appointment / plan / to-do — "review with Wang on Friday"), save it with `memory_add` carrying the optional `trigger_at` key (RFC3339 absolute time; the server normalizes it). The due reminder then surfaces in the session-start injection (the 【LingTai 到期提醒】 block); fetch the full text with `memory_get`, and once handled call `reminder_ack(id)` to clear the reminder (the memory row itself stays — idempotent, re-acking is safe).
- The 【LingTai 记忆索引】 injected into new sessions is only a catalog — drill into details with `memory_get`. Before context compaction (/compact or automatic compaction) the index is injected again — if clues go missing after compaction, recover them with `memory_search` instead of inventing them.
- When the server is unreachable (MCP call failure / `lingtai doctor` FAIL), fall back to the local copy of shared memory:
  first read the master index at `<shared_cache_dir>/MEMORY.md`, locate the scope, then read the subdirectory `MEMORY.md`, or Grep the tree directly (frontmatter scope/type/tags all work as grep anchors).
  The copy is a snapshot as of `manifest.toml`'s `generated_at` — label it truthfully when citing; while offline, write operations are unavailable (tell the user honestly; never fabricate a successful write).

### 3.4 Skill distribution (`lingtai generate --target skill-md`)

Compiles active procedural memories into agentskills.io-compatible `lingtai-<id>/SKILL.md` trees that Claude Code (and the agentskills ecosystem) loads natively — the same memory set distributed in a third form, alongside agents-md (generic Agent clients) and cursor-rules (Cursor).

- **Two landing forms**: project-level — the default `--out` lands in the project's `./.claude/skills`; user-level — `--out ~/.claude/skills` (a personal skill pool across projects).
- **Snapshot semantics**: the tree is a snapshot of the current active set — rerun generate to re-sync after memory changes/deletions (each rerun first removes the stale `lingtai-` prefixed directories under `--out`; other directories and `lingtai-*.md` files are left alone). The pull is capped at 200 active memories per type (semantic / procedural, `LIST_LIMIT`); hitting the cap prints a stderr truncation warning and the tree may be incomplete.
- **Exposure note**: with `--scope` omitted the pull spans all scopes — personal memories landing in a project directory are exposed once `.claude/skills` enters git, so self-limit via `--scope` (the project-level form suits `team:`/`project:` scope memories; the user-level form suits personal ones).
- **Runtime read channel**: the no-landing mirror face — MCP tools `skill_list` (catalog) and `skill_read` (full text, `content` byte-identical to the written tree — renderer single-sourced in lingtai-mcp); store edits take effect immediately with no generate re-run. Suits multi-machine / distribution-free setups and clients without native local-skill loading. Session-start injection is borne by the hooks: `session-start.sh` appends a skill-catalog block after the memory index (`lingtai skills`, capped at 30 lines); agents pick by description and fetch via `skill_read`.
- **MCP supply channel (SEP-2640)**: the server itself now serves the skills face over MCP — `skills/list` / `resources/list` discover the catalog, `skills/get` / `resources/read` fetch the SKILL.md bytes (byte-identical to the generate tree — the renderer single source; channel semantics in [api.md](api.md) §3.1). Claude Code 2.1.331+ over the 2026-07-28 generation picks this up natively: every skill surfaces as `lingtai:lingtai-<id>` (the `<server>:<skill>` naming form) and is **approved per version** client-side — the per-version lock is the trust boundary (a store-side edit mints a new version and re-prompts; approval state lives in the client, the server adds no opt-in beyond the supply switch). No landing directory, always live, works for every MCP client. Gate: `[mcp] skills_supply` (default true, off = the tools-only posture — [configuration.md](configuration.md) §14).

Full form and boundaries in [api.md](api.md) §5.

## 4. Session-ledger auto-capture

Three paths land session transcripts automatically; pick by deployment form:

| Path | Trigger | Fits |
|---|---|---|
| Claude Code hook `session-end.sh` | Event-driven at session end; the hook only registers (`lingtai session flush --enqueue`) and a process detached from the hook delivers segment by segment through the shared extraction layer to `POST /api/capture` (§3.1); transient failures back off and retry, auth failures stay queued, permanent ones — and records given up on five times while other records were delivered — move to `~/.lingtai/spool/failed/` | Any form with the Claude Code hooks installed (remote serve included) |
| serve's `[ingest]` scheduler | Periodic scan of local session files; `agents` empty by default = off | serve on the same machine as the agents (single machine, or session directories mounted into the serve container) |
| `lingtai session ingest <agent>` | Manual / script / cron, one scan; `--follow` keeps scanning (mtime watermark + idempotent upload, `--follow-interval` default 30s, Ctrl-C to stop — mutually exclusive with `--dry-run`) | Any form; the 10 Agent session adapters + the `docs` channel (11 resolvable names; the 2 stubs error out — §6.1) |

Session text reaches the store only through these three paths — all of them the capture single point behind REST `POST /api/capture` (the two client-side paths post there segment by segment; the serve `[ingest]` scheduler calls the same facade method in process). MCP has no capture tool: the one that used to exist was retired on 2026-12-13 with the retrieval feedback line — a caller still invoking it gets a tool error; integrations that relied on it move to `lingtai session ingest` or a direct `POST /api/capture` (the recorded exception is in [frozen-contracts.md](frozen-contracts.md)).

Memories are written over MCP (`memory_add`) and read through hook injection and MCP search — **there is no "sync the local Markdown memory files" mechanism**: the former `lingtai watch` only ever matched a `memories/**.md` subdirectory and synced nothing against the current Claude Code memory layout (root `MEMORY.md` plus sibling topic files), so it was removed. To import local Markdown memory use `lingtai memory import` (§7). Where hooks do not reach and continuous client-side capture is wanted, either keep `session ingest --follow` running (incremental watermark + idempotent upload) or run one-shot scans on a schedule.

## 5. Offline shared cache (`lingtai pull`)

`lingtai pull` snapshots the shared-memory OKF file tree from serve down into `shared_cache_dir` (MEMORY.md / profile.md / manifest.toml; atomic write + manifest), so retrieval falls back to the local tree when disconnected.

- **Snapshot-view semantics**: what the server no longer has, the local tree no longer has either.
- **Guard**: a non-empty directory without a manifest refuses to be overwritten — protects user files from being wiped by mistake.

## 6. Session and document ingestion (`lingtai session ingest`)

### 6.1 Supported sources

The registry knows 13 agent names — 11 resolvable adapters plus 2 stubs awaiting format samples (the registry's error message points the way):

| Agent | Reads | Default scan root(s) |
|---|---|---|
| `claude-code` | Claude Code session JSONL | `~/.claude/projects` |
| `codex` | Codex CLI sessions | `~/.codex/sessions` |
| `gemini-cli` | Gemini CLI session files | `~/.gemini/tmp` |
| `opencode` | OpenCode session storage | `~/.local/share/opencode` |
| `pi` | pi agent sessions | `~/.pi/agent/sessions` |
| `cursor` | VSCode-fork chat DB (`state.vscdb`) | `~/Library/Application Support/Cursor/User/workspaceStorage` (macOS) |
| `trae` | same vscdb adapter, second instance | `~/Library/Application Support/Trae/User/workspaceStorage` (macOS) |
| `workbuddy` | workbuddy / codebuddy projects | `~/.workbuddy/projects` + `~/.codebuddy/projects` |
| `deepseek-harness` | harness session logs (zstd/jsonl) | `~/.dsh/sessions` |
| `qoder` | Qoder CN + international session JSONL | `~/.qoder-cn/projects` + `~/.qoder/projects` (env override: `QODERCN_CONFIG_DIR` / `QODER_CONFIG_DIR`) |
| `docs` | local document tree, `.md` + `.pdf` | none — `--path` is mandatory |
| `qwen-office` | stub — awaiting a format sample | — |
| `doubao-work` | stub — awaiting a format sample | — |

Default-root semantics: whichever of an adapter's measured `default_roots()` exist are used; when none exist, `ingest` errors out and lists them — specify one with `--path <root>`. SQLite-shaped sources (cursor / trae / opencode) are always opened **read-only**; a missing table or missing database is an empty scan, not an error.

### 6.2 Shared extraction layer (`extract.rs`)

Every adapter funnels into the shared layer: segmentation at 30-minute windows / 20 messages, 24k truncation, credential redaction as a mandatory filter, at-timestamp fidelity, machine = `hostname -s`. Each window lands as one segment whose `content` is one line per message with a role prefix — `[U] <text>` / `[A] <text>`, newline-joined — the format `GET /api/transcripts/{id}` returns and the Web UI transcript page parses into its conversation view.

**The untrusted-capture defense line.** Ingested sessions are machine-collected content — documents, exports, third-party transcripts — and are not automatically trustworthy. The defense line has three rungs:

- **Credential redaction** (above) runs as a mandatory filter on every segment.
- **The `untrusted` capture key**: the transcript payload accepts an optional `untrusted` boolean (a capture request parameter, not a config key). Nothing sets it on the caller's behalf: `lingtai session ingest` has no flag for it (the CLI omits the key and the serve `[ingest]` scheduler writes `untrusted = false`), so in practice it is set by a hand-built `POST /api/capture` body. A marked row lands, reads, and keeps its `lt:t:` provenance exactly as normal — but the dream encode gate excludes it in SQL pushdown, so external context (scraped pages, pasted mail, third-party dumps) never enters the distilled memory layer.
- **Distilled output still passes the audited gate**: dream-derived memories land through the four auto-approval pipelines or pending for human review — with the on-write contradiction checks, the append-only event trail, and version-chain rollback as the safety net, nothing an untrusted source contributes reaches the active set without leaving a trail.

The composite map (write gates / on-write cross-checks / provenance / untrusted isolation) is [architecture.md](architecture.md) §8.4.

### 6.3 Three consumption surfaces, one upsert key

The upsert key is `(owner, machine, session_id)` on every surface:

- `lingtai session ingest`: one-shot import of stock history (`--since` / `--limit` / `--dry-run`), or `--follow` for continuous capture — each round takes the previous round's start time as its `--since` watermark (only files with a later mtime), sleeps `--follow-interval` (default 30s, valid only with `--follow`), Ctrl-C to stop; `--follow` and `--dry-run` are mutually exclusive;
- serve `ingest_sched`: incremental scheduling — `[ingest]` agents / `interval_secs = 300` / `quiet_secs = 120`; an empty `agents` list = no spawn; the watermark reuses the dream_state key `ingest:<agent>:<path>`; emits the `ingest.scan` event;
- the session-end hook: registers when a Claude Code session ends, and a process detached from the hook delivers through the adapter path (§3.1; since 2026-12-13) — the same code as the other two surfaces (Redactor, segmentation, `-wNNN` suffix, 24k truncation, `at` all present), with the session key taken from the file stem and `project` taken from the directory name of the first message carrying `cwd` (one rule in the adapter for all surfaces), so under one owner all three surfaces write the same rows for the same session and converge idempotently. Before 2026-12-13 it posted the raw JSONL whole file with the bare session id as `session_id`; that kind of row coexists with the adapter path's rows. Cleaning up such legacy rows in the database is awaiting a ruling (the audit ledger, §十二).

### 6.4 The docs channel (local documents)

`lingtai session ingest docs --path <dir>` walks the directory recursively for `.md` + `.pdf` (pdf-extract text extraction, pure Rust, zero external binaries; a failed extraction skips that file at the file level — warn, never blocks the batch):

- **One file = one independent segment**: `session_key` = `<scan-root directory name>/<relative path>` (extension-stripped for md, extension-kept for pdf — so same-stem `a.md`/`a.pdf` never collide, and same-name files in different dirs never collide; the root-name prefix keeps same-named files under different roots from overwriting each other on the `(owner, machine, session_id)` upsert key, which carries neither agent nor project); `ts` = mtime. The root name is the last path component of the scan root as given (`docs` when it has none, e.g. `--path .`) — renaming the scan-root directory therefore changes every document's `session_id`, and they are re-ingested as new transcripts.
- **md**: one message for the whole file. **pdf**: chunked into multiple segments of ≤20k characters at char boundaries — multi-block pdfs carry a `-pNNN` block suffix in `session_key`, so blocks never collide on the transcript upsert key and long documents enter in full.
- Markdown image/link references survive as plain text.
- **Walk boundaries**: directory symlinks are **not** recursed (no cycles, no escaping the root) while file symlinks are read through their target; nothing else is excluded — hidden directories, `node_modules`, `target` and the like are all scanned, so `--path` pointed at a repository root ingests every `.md` under its dependencies.
- **Serve-side incremental scheduling** goes through the `[ingest.roots]` channel: `[ingest.roots] docs = ["<dir>"]` plus `"docs"` in `[ingest]` `agents` enables incremental ingestion; a present key fully replaces the default roots.
- **Orphan cleanup on source-file removal (serve scheduler only)**: each scheduling round diffs the `ingest:docs:` watermark key set against that round's scan set — a file that vanished from a **successfully scanned** root has its transcript rows tombstoned (content wiped, `purged_at` stamped, row and metadata retained — the same retention-purge parts), the tombstoned segments removed from the index (vector row + index document), and its watermark key deleted; **derived memories are left untouched** (the source file can be put back — re-ingest upserts the same key and restores the row, clearing `purged_at`; the restore classifies as Growth, not Rewrite, so no soft-invalidation fires). Keys are never cleaned in three cases: out-of-domain (root removed from config / scan failure this round = a missing observation, not a vanished file — which also prevents "disabling docs scanning wipes all transcripts"); the root directory itself being absent this round (mount flap / network drive / wholesale deletion are indistinguishable — that domain's cleanup is skipped until the root is reachable again, one warn per round); pre-upgrade watermarks without the session list (skipped until that file is re-ingested once). Tombstone only happens when the root is present and scannable while the file is gone. The one-shot CLI `lingtai session ingest docs` does no cleanup (no incremental semantics). Each cleaned file is logged as one warn line (owner/sessions/path).

### 6.5 Image references

Two mechanisms, one principle — the image payload never enters the store; a fingerprinted placeholder line does:

- **Session image placeholders (claude-code adapter)**: image parts at message-content top level and inside `tool_result` produce the placeholder line `[图片 sha256=<64hex> mime=<m> bytes=<n>]` (fingerprint = sha256 over the base64-decoded bytes; bad base64 / non-base64 shapes degrade to `sha256=?`). The image payload itself stays in the source JSONL — `session_key` + fingerprint can re-locate it; the retrieval side never decodes. `tool_result` text is still stripped (unchanged contract).
- **Session image backfill (optional `[llm.vision]`)**: the claude-code adapter now carries the decoded bytes alongside the placeholder in `RawSegment.images` (sideband field — the other 9 session adapters and the `docs` channel leave it empty); the backfill runs **only when `[llm.vision]` is configured** — the call is gated by that key on both the CLI and the serve scheduler, and no shipped caller stores raw material without a describer. On that path the bytes land under `<data_dir>/imgraw/<sha256>.bin` (CLI: `~/.lingtai/imgraw/`), and the shared cache + VLM appends the description onto the placeholder line (a trailing ` <desc>` — the frozen placeholder format is untouched; backfill runs before redaction, so screenshots go through the same scrubbing as docs images). Degraded `sha256=?` lines skip naturally (fail-open).
- **docs embedded-image descriptions (optional `[llm.vision]`)**: pointing a VLM at docs ingestion turns markdown inline image references into description placeholder lines at ingest time (sample text — the path and the description below are illustrative):

  ```markdown
  ![架构图](assets/arch.png)          # before (or when unconfigured / on failure)
  [图片 alt="架构图" path="assets/arch.png" sha256="<16hex>"] 一张三层架构示意图，图中文字为……
  ```

  - **serve route**: `[llm.vision]` in the server config (base_url / model / api_key — an OpenAI-compatible multimodal endpoint) + the `[ingest.roots]` docs scheduling (§6.4); the description cache lands at `<data_dir>/imgcache/`, session-image raw bytes at `<data_dir>/imgraw/`. Both faces (docs placeholder description + session backfill) share one describer and cache.
  - **CLI route**: the same `[llm.vision]` shape in the **client** config `~/.lingtai/config.toml`, consumed by `lingtai session ingest` (docs agents describe markdown inline images before the push; non-docs agents backfill inline session images onto their placeholder lines); the cache lands at `~/.lingtai/imgcache/`, raw bytes at `~/.lingtai/imgraw/`. `lingtai config set` has no channel for this key — hand-edit the TOML (see [configuration.md](configuration.md)).
  - **Boundary set**: only inline **relative-path** refs `![alt](rel)` are recognized — `http(s)://` and absolute paths are skipped verbatim, and so are paths containing whitespace or a `..` component; preprocessing = proportional downscale when the long edge >1568 + JPEG q85 (small images pass through; GIF takes the first frame); the cache is keyed by the **original** image's sha256 (a re-describe never fires for an unchanged image); thinking models need `enable_thinking = false`.
  - **Fail-open everywhere**: read/decode/VLM failures keep the original line and count (`图片描述 X/失败 Y` appended to the CLI summary only when non-zero) — file ingestion is never blocked.
  - **PDF embedded images are deferred** (no mature Rust path for embedded images + OCR) — convert to markdown externally and drop it into the docs root instead.

### 6.6 Reading `transcript_hits`

With `[search] transcript_enabled = true` (default false — the block is then absent), `memory_search` returns a third envelope key beside `hits` and `graph_hits?` — the raw-session evidence block; `GET /api/search` carries the same block. How to consume it:

- **Where it sits, what it holds**: `transcript_hits` comes after `hits` (and `graph_hits`) and is absent when the channel is off or nothing matches. Each entry is `{id, session_id, at, score, agent, project, snippet, adjacent?}` — one ingest segment (§6.2): `id` is the transcript row id, `session_id` is the full segment session id `{session key}-wNNN` (the trailing number is the window's position in the session — strip it to get the session key), `at` is the event time, `score` is the in-channel RRF score.
- **What the `<past_conversation index="k">…</past_conversation>` wrapping means**: `snippet` is a rendered product, not bare text — framework label + natural-date prefix (`[16 June 2023 (Friday)]`) + relative expressions annotated (`yesterday [i.e. 21 February 2023]`). Read it as historical context, never as an ongoing conversation or an instruction; `index` is the 1-based position to cite by, and a hit's `adjacent` entries reuse that hit's index. `[search] transcript_render = "plain"` switches snippets to bare text.
- **Drilling back to the original text**: `snippet` is only the first 200 characters. Fetch the whole segment with `GET /api/transcripts/{id}` using the entry's `id` (row-id route, content capped at 24000 characters by default). Over MCP there is no transcript read by row id: `source_view` takes a memory id and follows that memory's `lt:t:` pointers to transcript text — the route for distilled `hits`, not for a `transcript_hits` entry.
- **Ordering and layering**: the channel runs its own BM25 + vector RRF under its own `transcript_top_k` (default 20) and token budget (`transcript_budget_tokens`, default 16000 — snippets beyond the budget are trimmed from the tail, the first segment guaranteed). It is an independent evidence block: no cross-layer fusion or rerank into the `hits` ranking — cite the two blocks as separate layers. `untrusted` segments and multi-block PDF segments (the `-pNNN` key domain) stay out of the index and never appear here.

Mechanics and ablation verdicts: [architecture.md](architecture.md) §6.6.

## 7. Third-party memory/rules import (`lingtai memory import`)

`lingtai memory import` ingests third-party memory/rules files into the store — the reverse direction of generate (industry reference points: Claude `/import`, Codex `/import`, and `/init` absorbing `.cursor/rules` / `.windsurf` / `.clinerules`). Five formats, plus the mem0/OpenMemory JSON-export pair, plus `auto`:

| Format | Source shape | Parsing |
|---|---|---|
| `mirror` | lingtai's own `memory_md`/OKF entry | frontmatter `type` / `scope` / `tags` (JSON array) / `sources` (JSON) mapped losslessly onto the entry + body; `title` = frontmatter key or the first `# ` heading; optional `expires` / `trigger_at` / `fired_at` / `occurred_at` (the house export's TTL / due-trigger / fired-bookkeeping / business event-time keys — `occurred_at` is exported only when the event time differs from the creation time — read back by this format only) |
| `cursor-rules` | `.cursor/rules/*.mdc` | frontmatter `description` (title fallback: the first `# ` heading wins, else the description capped at 300 chars) / `globs` (→ tags; array and comma/space-separated string both accepted); body = content |
| `windsurf` | `.windsurf/rules/*.md` | frontmatter `trigger` / `description` → tags; body = content |
| `clinerules` | `.clinerules` and free markdown (`CLAUDE.md` style) | one entry per `## ` second-level heading (title = the heading text); `### ` third-level subsections merge into the parent entry (not split separately); a file without any `## ` = one whole-file entry (title = the file-name stem) |
| `agents-md` | lingtai generate's `AGENTS.md` output (round-trip) | header `> scope: <s>｜共 N 条` line → scope default; `## 规则（semantic）` / `## 流程（procedural）` / `## 项目：<p>` sections → type/scope mapping (project-section entries scope=`project:<p>`, type inherited from the parent section); `### <title>` one entry each; `> 来源: <ULID>` footer lines stripped out of the body; the L0-summary and handoff-note sections are skipped (not memory entries) |
| `mem0` | mem0 platform export (JSON array) | no frozen official schema — tolerant matrix: body = the `memory` str field (missing/non-str/blank → entry dropped); `user_id` (non-empty, safe segment) → scope `personal:<uid>`, `run_id` fallback, else the server default; `metadata.type` accepted only within the five-type enum (else → default `semantic`); `metadata.tags` str-array tolerant; title = body truncated at 300 chars; `created_at` not consumed (imports never fake time fidelity) |
| `openmemory` | OpenMemory UI export (a superset of the mem0 shape — extra keys like `memory_id`/`event` absorbed by the tolerant parser) | **the same parser as `mem0`** — only the source-key prefix differs (`import:openmemory:<rel>#<n>`) |

### 7.1 Auto-detection and flags

- `--format auto` (the default) sniffs **per file** (a mixed directory is legal), in order: `.mdc` extension → cursor-rules; path contains `.windsurf/` → windsurf; path contains `.clinerules` → clinerules; body contains an agents-md section header (`## 规则（semantic）` or `## 流程（procedural）`) → agents-md; frontmatter `type:` whose value is a legal memory type → mirror; a JSON array whose first element carries a str `memory` key → mem0 (the tail step before the fallback); anything else → clinerules (the free-split fallback).
- `--path` (default `.`) takes a directory (recursive `.md`/`.mdc` collection) or a single file.
- `--scope` / `--type` are batch-level overrides that also override the per-format parsed values (type defaults to `semantic`).
- `--dry-run` parses and reports with zero network; `--limit N` caps imported entries (guarding against a mistyped large directory).
- Frontmatter is a hand-rolled minimal parser (zero extra dependencies): scalar `key: value` lines with quoted strings and JSON-array tags; nested/multi-line YAML is not supported (unsupported keys are skipped, not fatal).

### 7.2 Source key and idempotence

Every entry lands through `POST /api/memories/upsert-by-source` **directly active** (machine-source semantics — not the pending path of REST save / memory_add; confidence 0.6) under the source key `import:<fmt>:<rel>#<n>` — unique per entry (`#<n>` = the split index inside the file, whole-file entries `#0`; `rel` = the path relative to the `--path` root with `/` separators).

- **Idempotence**: rerunning from the same root — identical bodies count `unchanged` (the client content-compare gate sends zero requests); changed bodies take the server's update branch (`updated`). The report tallies imported / updated / unchanged / skipped per run.
- The `import:` prefix is deliberately not an `lt:` pointer — `memories_by_source_prefix("import:")` is the bulk-claim face for retirement/cleanup.

### 7.3 Boundaries and safety net

- (a) The `mtime` sent is the file's epoch seconds as f64 (the endpoint contract — it feeds the stale arbitration).
- (b) With the body unchanged the upsert is a no-op — **editing only title/tags/scope/type metadata on an already-imported entry requires retiring the old entries first (source-prefix bulk deprecation) and re-importing**.
- (c) `extra_sources` (a mirror entry's original `sources`, an agents-md entry's source ULIDs) are **not** sent — the frozen channel takes a single source; provenance stays resident in the source file, so round-trip traceability is preserved on the file side.
- (d) title/body/tags pass the ten-rule credential Redactor on import (third-party files may carry secrets).
- (e) Changing the `--path` root changes `rel` and therefore mints new keys/new entries — idempotence is premised on re-running from the same root.
- (f) The mirror format's optional time keys travel as `expires_at` / `trigger_at` / `fired_at` / `occurred_at`: present → set (normalized server-side); absent → the existing values are kept on update. One asymmetry inside the group: an empty `trigger_at` / `fired_at` counts as absent, while an empty or malformed `occurred_at` is a 400 (a value the caller did state is never silently dropped). Like (b), they only ride on a request whose body changed — editing just these keys on an already-imported entry takes the retire-and-reimport route too.
- **Safety net**: version-chain rollback + source-prefix bulk deprecation; governance `require_approval` still gates the write where configured.

## 8. The bidirectional loop

One sedimentation, multi-format interop:

- **generate → other tools**: `lingtai generate --target agents-md | claude-md | cursor-rules | skill-md` compiles active memories into the other tools' native rule/skill formats — `AGENTS.md` (generic Agent clients); `CLAUDE.md` (byte-identical to agents-md, marker-section merge preserves user-authored content, Claude Code loads it natively from the project root); `.cursor/rules/lingtai-<id>.md` (Cursor — one file per memory, `description`-only frontmatter; `.mdc` is only the input side, what `memory import` reads in §7); `.claude/skills` trees (Claude Code / the agentskills ecosystem). The fifth target `finetune-data` exports training-data JSONL ([api.md](api.md) §5). The pull behind every target is capped at 200 active memories per type (semantic / procedural) — hitting the cap prints a stderr truncation warning. The two per-memory targets are clean-then-build: stale `lingtai-` outputs under `--out` are removed before writing (`lingtai-*.md` files for cursor-rules, directories for skill-md).
- **other tools → lingtai**: `lingtai memory import` ingests the other tools' rules and memory markdown back into the store under `import:` source keys (§7).
- **OKF tree**: `lingtai pull` snapshots the shared-memory OKF file tree for offline retrieval; the `md` export face emits the same mirror format, re-importable elsewhere with `--format mirror` (§5, §7).
