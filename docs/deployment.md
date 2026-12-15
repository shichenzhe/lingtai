# Deployment & Operations

English | [简体中文](deployment.zh-CN.md)

> **What this document is**: the reference for standing up and operating a LingTai service — the deployment topologies (single machine / team / cluster / remotely hosted MCP), the two storage backends (SQLite zero-config and the PostgreSQL trio), and the operations surface: backup and disaster recovery, schema migrations, the single-writer guard, credential/log hygiene, transcripts retention, and per-user export/purge. **Who it is for**: whoever installs and runs the server side. Member-machine setup (session-ledger auto-capture, Claude Code hooks, the `lingtai local` gateway) is in [integrations.md](integrations.md); the full configuration-key reference is in [configuration.md](configuration.md); the test-container environment is in [testing.md](testing.md).

## 0. Distribution and installation

Prebuilt binaries are distributed via GitHub Releases, installed one-line with `curl | sh` / `irm | iex` (the scripts live at the repo root: `install.sh` / `install.ps1`):

```bash
curl -fsSL https://raw.githubusercontent.com/shichenzhe/lingtai/main/install.sh | sh          # macOS / Linux
# Windows: irm https://raw.githubusercontent.com/shichenzhe/lingtai/main/install.ps1 | iex
```

| Item | Value |
|---|---|
| Artifact matrix | darwin arm64/x64, linux x86_64/aarch64 (glibc), windows x86_64 (msvc) — 5 targets |
| Artifact naming | `lingtai-v{tag}-{target}.tar.gz` (`.zip` on Windows) + `checksums.txt` (sha256) |
| Web UI | inside every artifact: the `/app` workbench's static files are embedded at build time; a `static/` directory in the working directory overrides them |
| Install directory | `~/.local/bin` / `%LOCALAPPDATA%\lingtai\bin` (user-level, no sudo; override with `--install-dir`) |
| Target-machine deps | Linux: glibc ≥ 2.35 + libssl3 (the build container pins the ubuntu:22.04 baseline); macOS/Windows: no extra deps |
| Version control | latest by default (GitHub API); pin with `--version` / `$LINGTAI_VERSION`; mirror via `$LINGTAI_DOWNLOAD_BASE`; the Windows pipe form of `install.ps1` takes no arguments — set `$env:LINGTAI_VERSION` first, or run the downloaded script with `-Version` / `-InstallDir` |
| Release pipeline | `.github/workflows/release.yml`: pushing a `v*` tag triggers build + smoke test + Release creation; `workflow_dispatch` is a dry-run (no upload); tag ↔ Cargo.toml version strictly validated |
| Docker image | `ghcr.io/shichenzhe/lingtai:<tag>` + `:latest` — multi-arch linux amd64/arm64, pushed by the same release pipeline's `docker` job (independent of the binary Release dependency graph) |

Release runbook: bump `[workspace.package] version` → commit → (optionally) a manual Actions dry-run to verify the matrix → `git tag vX.Y.Z && git push origin vX.Y.Z` → the Release carries 6 assets (5 binaries + checksums.txt).

Local testing of install.sh: serve the directory with `python3 -m http.server` to mimic the release layout (`v0.1.0/lingtai-v0.1.0-<target>.tar.gz` + `checksums.txt`), then run `LINGTAI_DOWNLOAD_BASE=http://127.0.0.1:<port> LINGTAI_VERSION=v0.1.0 sh install.sh --install-dir <tmp>` for a full real pass (redirect HOME to keep the real rc clean).

Known boundaries: no musl static binaries yet (the fallback path); Windows compatibility is backstopped by CI smoke tests (the SQLite local form is the supported surface); when anonymous GitHub API rate limiting breaks latest resolution, the error points at `--version` as the way around; **no `v*` tag has been pushed yet** (checked 2026-12-12: the repo has no Release), so the one-line installers have nothing to download and `ghcr.io/shichenzhe/lingtai:<tag>` / `:latest` are not pullable until the first release — build from source in the meantime (`cargo build --release`, or `docker build` on the repo-root `Dockerfile`).

Docker / compose: the repo-root `Dockerfile` builds the single-binary image (multi-stage; debian-slim runtime with CA certs and a bundled PG17 `pg_dump`, non-root uid 1000 — the single-binary philosophy stays, docker is a supplementary delivery); the team PostgreSQL one-shot lives at [deploy/compose/](../deploy/compose/) — the `db` service is the `lingtai-pg17-all` image (PostgreSQL 17 + pg_search + pgvector + Apache AGE in one database — the same database as the dev-machine test container and the cluster reference stack; it is built locally and the `build/` artifacts are not committed, so build it first per step 1 of `environments/cluster/README.md` or carry it over with `docker save` / `docker load` from a machine that has it; the data volume mounts at `/var/lib/postgresql/data`). Bringing the sample up is four steps: (1) have both images locally — build `db` with `docker compose -f environments/pg17-all/docker-compose.yml build`, and build the app image at the repo root under the name the `lingtai` service references, `docker build -t ghcr.io/shichenzhe/lingtai:latest .` (that image is not published yet, see Known boundaries above); (2) in `deploy/compose/`, `cp .env.example .env` and set `LINGTAI_PG_PASSWORD` — required, compose refuses to start without it; (3) write `deploy/compose/config.toml` from `config.server.example.toml` (git-ignored, mounted read-only at `/etc/lingtai/config.toml`) with `[storage.postgres] dsn` pointing at the `db` service — `postgres://lingtai:<password>@db:5432/lingtai`; (4) `docker compose up -d`. The shipped image bundles `pg_dump` / `pg_restore` 17 (copied at build time from the official `postgres:17-bookworm` image — a few MB on top of the runtime layer, 7 MB measured on arm64), so the PG form takes snapshots out of the box; pg_dump refuses a server newer than itself, so against PostgreSQL above 17 point `PG_DUMP_BIN` at a binary of at least the server's major version. The sample used to run the official ParadeDB image: on 2026-12-10 it was brought up for real against that day's `latest`, PostgreSQL 19 + pg_search 0.28 — migrate, write, activate, and a BM25 search all passed. But `latest` is a floating tag whose PG major follows upstream (and so does the data-directory location), so as of 2026-12-11 the sample uses `lingtai-pg17-all`, whose versions this repo pins (the first-boot smoke after the switch is recorded in §7.1). Local verify: `docker build -t lingtai . && docker run --rm lingtai --version`.

## 1. Topologies at a glance

![Deployment topologies](images/deployment-topologies.svg)

| | A — single machine | B — team server | C — cluster | D — remote MCP |
|---|---|---|---|---|
| Fits when | one machine, local agents | one team sharing one server | B needs read/concurrency scaling | agents outside the trust perimeter must reach `/mcp` directly |
| Storage | SQLite (default, zero config) | PostgreSQL trio | B's PG trio — shared, unchanged | stacks on B or C (an OAuth overlay, not a new storage form) |
| Processes | 1 × `lingtai serve` | 1 × `lingtai serve` | N × api + 1 × worker behind nginx | same processes as the underlying B/C |
| Client entry | local `:8420` | server address | nginx public address (`:8420`) | same address; `/mcp` opened to MCP clients |

A and B are the base forms (§2, §3). C and D scale or expose them (§7). §4–§6 are the operations reference that applies to whichever form you run; §8 covers transcripts retention; §9 lists known boundaries and the pending manual-acceptance checklist.

## 2. Topology A — single machine (SQLite, zero config)

1. **Start**: `cargo build --release`, then `./target/release/lingtai serve`. With no configuration file the storage backend defaults to SQLite under the default `data_dir`, binding `0.0.0.0:8420` — REST + MCP(http) + Web UI.
2. **Wire the agent clients**: Claude Code hooks point at the local machine (integration artifacts in [integrations.md](integrations.md)); the `lingtai local` gateway (one process with two listeners — a stdio MCP server plus a locally mounted streamable-http MCP endpoint on 127.0.0.1:8421 — both calling serve's REST `/api/*` with the gateway token; it is no longer a reverse proxy to `/mcp`) is optional on a single machine.
3. **Check health**: `lingtai doctor` (§5.6).

Two behaviors to know on this form:

- **No-auth startup warning**: no `auth_token` + a non-loopback bind logs one startup warn pointing at `[server] auth_token` — semantics and how to silence it in §5.2.
- **Single writer**: SQLite mode is serialized by the tantivy file lock — one serve process per `data_dir` (the PG-side counterpart is §3.3).

## 3. Topology B — team server (PostgreSQL trio)

### 3.1 Provision the database — three interchangeable forms

| Form | What you get | Requirement |
|---|---|---|
| `lingtai-pg17-all` image (what the repo sample and the cluster reference stack use) | pg_search + pgvector + AGE; pg_search is preloaded by the compose `command` (`-c shared_preload_libraries=pg_search`), not baked into the image — otherwise self-contained | Build it locally first (the `build/` artifacts are not committed; see prerequisite 1 of `environments/cluster/README.md`). The official ParadeDB image works too, but pin an explicit version — `latest` is a floating tag that moved to PG19 in 2026-12, where the data directory is no longer `/var/lib/postgresql/data` |
| Existing PG + deb/rpm/pkg packages | pg_search on your own PG | PG15+, `shared_preload_libraries='pg_search'` required |
| Managed PG (preload impossible) | a local tantivy index instead of pg_search | set `bm25_backend="tantivy"` — the escape hatch |

Connect doctrine (what serve does on every connect): it first probes whether the database is already at the current version with its extensions in place — if so, only the `extversion ≥ 0.25` generation gate and the idempotent migration (including BM25 index self-healing) run; otherwise it takes a per-database boot lock and runs `CREATE EXTENSION IF NOT EXISTS`, the generation gate and the migration inside it (§4.3), so several instances booting against a fresh database for the first time bootstrap it exactly once. The self-healing also covers switching `bm25_backend` mid-life on an existing database.

### 3.2 Server configuration

Minimal PG configuration (a missing dsn, or an unreachable server at startup, is an explicit error — never a silent fallback to sqlite):

```toml
[storage]
backend = "postgres"
data_dir = "./data"            # in pg_search mode this only holds the snapshot directory

[storage.postgres]
dsn = "postgresql://user:pass@host:5432/lingtai"
max_pool = 8                   # bm25_backend defaults to pg_search; "tantivy" = explicit escape hatch
```

The full team template is `config.server.example.toml` (key map in [configuration.md](configuration.md)).

### 3.3 Start — migrations and the single-writer guard

`lingtai serve` connects, runs schema migrations automatically (§4.3), then takes the PG session advisory lock. **One serve instance per PG database**: the advisory lock's key space is the database (verified on PG 17 — the same key held in one database can still be taken from another database of the same instance), so several lingtai databases sharing one PG instance each run their own scheduler holder; connect success means the lock has been taken (held long-term on a dedicated guard connection; acquisition retries for a 2 s window, at most 4 attempts, to absorb a half-open connection that clears within seconds); a second lock-seeking instance on the same database fail-fasts with an explicit error. The guard permanently occupies one of `max_pool`; under the cluster role split the semantics relax to "one database, one scheduler holder" (§7.1).

**Periodic liveness probing**: serve startup spawns a periodic task (default 30s, `[storage.postgres] guard_probe_secs`, 0 = off) that self-checks lock holding in `pg_locks` over the guard connection (probing both liveness and that the lock is held; the probe caps at a 10s timeout). Lost connection / lost lock / timeout → `error!` + `exit(1)` fail-closed — stopping the service beats dual writers; on success it stays silent with zero logs. Deployment note: do not enable `idle_session_timeout` for the lingtai role (silently killing the guard = a split-brain window). SQLite mode is untouched (tantivy file lock, §2).

Verify with `lingtai doctor` through the server address (§5.6).

### 3.4 Entity graph (no graph database)

The entity graph (`entities` / `entity_relations`, produced by the dream `entity` pass) is served from the relational tables by adjacency walk and exposed through `GET /api/graph/entities`, `/api/entities*`, the `/app/entities` page, and the `graph_hits` context block — there is no graph-engine axis and no graph-engine configuration key. The memory-edge graph that used to sit here (`memory_edges` writes, the dream link pass, `GET /api/graph`, the Apache AGE / Neo4j query projections) was retired on 2026-12-14 (Occam batch C): the `memory_edges` table stays in the schema, unwritten, and the `lingtai-pg17-all` image still carries the AGE extension — nothing loads it. Leftovers from the retired form need no action: a standalone Neo4j instance (or the dev-machine Neo4j test container) can be shut down and removed — it only ever mirrored `memory_edges`, which stays in the database — and an AGE graph already created in a database is left in place; nothing reads it.

### 3.5 Member machines

Each member configures `~/.lingtai/config.toml` (`server_url` + token); session-ledger capture goes through the session-end hook or `session ingest` (see [integrations.md](integrations.md) §4); admins use the Web UI for review and ACL management.

### 3.6 Authentication — token accounts, or LDAP self-service

- **Token accounts** (the bootstrap form): admins create accounts and hand out tokens. Tokens are multi-instance — one per machine, revocable individually from the `/app/users` page. Login accepts an optional TTL — REST body key `expires_in_secs` / CLI `lingtai login --ttl-secs` — issuing short-lived tokens (server-side clamp 60s..365d; default = permanent, zero drift). See [configuration.md](configuration.md) §2.1.
- **Enterprise LDAP/AD**: add an `[auth.ldap]` block to the server config (key table and the seven startup validation rules in [configuration.md](configuration.md) §2.1; direct-bind `dn_template` or service-account search — ask the directory admins which form the directory allows; `[server] auth_token` must be present as well — LDAP login presupposes a login state, so auth off + this block present **fails startup** with guidance in the error, the same as `[auth.oauth]`), and the account flow inverts — members onboard **self-service**: each machine runs `lingtai login` (username+password → JIT account creation, never super-admin, token written to that machine's `[client] auth_token`), replacing the admin's "create account → hand out token" loop. Super-admin rights are granted only by an existing super-admin on the `/app/users` page (PATCH is_admin) — the LDAP login path itself never elevates. Disabled accounts (403 at login) and revocations take effect immediately. The repo's `environments/ldap/` (osixia/openldap on plaintext 127.0.0.1:1389, not resident) is a test fixture, not a production reference — matrix in [testing.md](testing.md) §5.

### 3.7 Multi-team runbook (in order)

create accounts → members use their own token through the local gateway → enable the write gate (`[governance] require_approval`) → apply ACLs → project-team mapping.

### 3.8 Process supervision and fail-closed restart

The PG single-writer guard kills serve on guard-lock loss / guard-connection loss (fail-closed, non-zero exit) — that is a **feature, not a crash**: a restart re-contends the session advisory lock, so if the old holder is truly dead the new process takes over safely; if a half-open proxy connection keeps the lock held, the new process fails startup and retries after `RestartSec`. The supervision loop = systemd `Restart=on-failure` + fixed `RestartSec=5s` (sample unit at [deploy/systemd/lingtai.service](../deploy/systemd/lingtai.service)); compose `restart: unless-stopped` and k8s restart policies are isomorphic — any external supervisor works, lingtai itself never forks watchers.

## 4. Backup, disaster recovery, and schema migrations

### 4.1 Backup and snapshots

`[backup] strategy="snapshot" interval_secs=300 keep=24`:

- **SQLite**: file snapshots kept on a rolling basis.
- **PG**: `pg_dump -Fc` — the password travels via the **PGPASSWORD env**, never argv; the pg_dump path can be overridden with `PG_DUMP_BIN`; a missing binary logs a startup warning, and the backup loop then logs an error every round without ever producing a snapshot. Both shipped images (repo-root `Dockerfile` and `environments/cluster/Dockerfile`) bundle `pg_dump` / `pg_restore` 17 next to the binary, so the PG form snapshots out of the box. pg_dump refuses a server newer than itself: against PostgreSQL above 17 point `PG_DUMP_BIN` at a binary of at least the server's major version.
- Snapshots on both backends use a **temp name + atomic rename write** — a hard kill/power cut leaves at most a `.tmp` residue (swept at the next startup); the final name is either fully written or absent.
- **The snapshot set**: files land as `<data_dir>/backups/lingtai-<yyyyMMddTHHmmss><.db|.dump>` (UTC timestamp; one namespace for both backends), the first snapshot is written right at startup, and `keep` is clamped to ≥1 (0 would rotate away the newest restore point).
- **Offsite push** is a ready recipe with no lingtai code: rclone-sync the snapshot directory to S3 / MinIO / R2 / OSS — [recipes/s3-offsite-backup.md](recipes/s3-offsite-backup.md) (Chinese).
- **The secrets key file is part of the backup set** — `<data_dir>/secrets.key` (auto-created on first use, 0600; or the value of `[security] secrets_key`) is the master key for secrets stored **in the database** (today: the model access settings saved from `/app/settings`). A restored database without the same key cannot decrypt them: the service falls back to the config file, flags the stored settings as unreadable, and re-saving each slot overwrites them. On multi-node deployments set the same explicit key on every node.

### 4.2 Disaster recovery and restore

- **pg_search-mode DR**: the dump embeds bm25 index DDL and extension items — the restore target database must have pg_search ≥ 0.25 + `shared_preload_libraries='pg_search'` (otherwise restore hard-fails at the index-creation step, correctly blocking "restore into a database that cannot run BM25"). Restoring into a fresh database on the official ParadeDB image may print `schema "paradedb" already exists` — a known-benign ignore (the same scenario on `lingtai-pg17-all` has not been measured separately).
- The restore path is exercised end-to-end by the active acceptance script `scripts/accept-m3.sh` (stage B: dump → restore into a fresh database → connect → bm25 hit; the script system is covered in [testing.md](testing.md)).

### 4.3 Schema migrations (automatic on every startup)

- **SQLite** books its version in `PRAGMA user_version`; **PG** in a `schema_migrations` table (a single row carrying the current version). The current schema version is **28 on SQLite / 29 on PG**.
- Migrations are built into connect/startup, and **the historical chain is truncated** (the project has never shipped a release): a fresh database is built to the full current shape in one step; a library left at an intermediate version is **refused — rebuild it** (there is no upgrade path for it); a library at the current version gets structural self-heal. **Upgrading lingtai = replacing the binary and restarting** — there is no manual migration step (ledger in [architecture.md](architecture.md) §3.2).
- **Upgrade note — 2026-12-15, Occam batch F (the dream audit pass retired, replaced by the write-time check)**: two config keys were removed — a config that still carries `audit_sample` under `[dream]` or `audit_auto_confidence` under `[governance]` **fails at startup** (the TOML parse is rejected and the error names the key, ``unknown field `audit_sample` ``); delete those lines before upgrading — both sample configs carried `audit_sample = 20` as an effective line until this batch, so a deployment set up from either sample hits this on upgrade (`audit_auto_confidence` was a comment line in both); the full removed-key list is in [configuration.md](configuration.md) §16. Five behavior changes ride along. (1) The audit pass no longer runs — `/api/stats`'s dream segment keeps the `audit` key but it is always `null`, and the `audit_unverifiable` conflict kind has no producer any more (stock rows stay adjudicable). (2) encode judges every candidate memory against its source transcript before storing it (the write-time check, [architecture.md](architecture.md) §7.4): a contradictory candidate that comes with a correction lands with the corrected body, one without lands **pending** for human review (visible on `/app/review`, not searchable until approved); each candidate costs one more judging call, so the encode stage's token volume is roughly 2.2–3.4× what it was — `[dream] audit_on_write = false` turns both write-time checks off. (3) The `dream.encode` event payload gains four additive keys (`check_checked` / `check_corrected` / `check_pending` / `check_errors`), and the stats page's dream card and pipeline table count the three live pipelines. (4) Two more payloads gain additive keys on the acted-on candidates — a corrected row's `memories.approved` carries `check` / `check_reason` / `draft_body` (`draft_body` is the replaced draft's text, redacted — webhook subscribers receive the full payload), a held row's `memories.added` carries `check` / `check_reason`; the metric label `pass="audit"` is no longer produced (`pass="check"` replaces it); a webhook subscribed to `dream.audit` no longer fires; `monitor.alert` gains the rule value `encode_check_error_ewma` (the write-time check's failure-ratio EWMA, same ceiling as the encode llm-error rule). (5) A thinking model as the judge makes each check slower and spends more output tokens (readings: the batch-F behavior gates in docs/testing.md §2); a held row that carries a reminder time (`trigger_at`) does not fire before it is approved.
- **Upgrade note — 2026-12-14, Occam batch E (proposal auto-review + due reminders)**: no config key was added or removed, but four behaviors change. (1) `memory_edit` / `memory_deprecate` and the two REST proposal routes now auto-apply in personal libraries when the auto-review policy is on (auth-off deployments inject min = 0.5 by default — with no judge configured the default score qualifies, so personal-library proposals land in the same call); the call then returns the target row (active / conflict) instead of a pending proposal. Team/project libraries and procedural memories still need a human reviewer. Rollback stays available through the version chain. (2) `lingtai due` and `GET /api/due` no longer limit the listing to the past 24h — fired reminders stay listed until acked; pass `--due-window-secs` / `window_secs` for an explicit window. When `lingtai due` truncates (the hook caps at 30 lines) it ends with a line saying how many later reminders are not listed. (3) The session-start hook's due block now caps at 30 lines and its closing hint changed — re-run `lingtai install claude-code` to refresh an installed copy — the session-start hook and the CLAUDE-memory.md rules both changed (`lingtai doctor` reports a stale hook copy; it does not check the rules file). (4) One judge call now allows 4096 output tokens (was 256, which truncated most verdicts from a thinking model); a thinking model on the judge slot therefore adds a few seconds to each judged write — use a non-thinking model, or set llm.chat.enable_thinking = false where the endpoint honors it, if that matters.
- **Upgrade note — 2026-12-14, Occam batch D (skill channel consolidation)**: no config key was removed and nothing fails at startup, but five edges are visible after the upgrade. (1) `lingtai generate --target skill-md` is no longer a legal value — clap rejects it; procedural memories now reach agents through the session-start hook's skill catalog + `memory_get`, the rule files' procedure sections, and the opt-in native skills face ([integrations.md](integrations.md) §3.4). (2) Skill directories written by earlier versions (`.claude/skills/lingtai-*`, project or user level) are not cleaned up by any tool and Claude Code keeps loading them, frozen at their last generation — remove them by hand: `find .claude/skills ~/.claude/skills -maxdepth 1 -type d -name 'lingtai-*' -exec rm -rf {} +` (a not-found line for a level you never generated is harmless). (3) An installed hook copy (`~/.lingtai/hooks/session-start.sh`) still carries the old closing lines that name the retired tools — re-run `lingtai install claude-code` after upgrading the binary (`lingtai doctor` reports it: "the installed hook script … differs from this version"); until then an Agent following the old line gets unknown-tool errors. (4) `[mcp] skills_supply` now defaults to `false` — to keep Claude Code / OpenCode native MCP skills, set `skills_supply = true` explicitly ([configuration.md](configuration.md) §14). (5) Output change: the two catalog blocks the hook injects changed their row shape — `lingtai skills` and `lingtai due` no longer prefix rows with `lingtai-`; the row head is the memory id `memory_get` / `reminder_ack` take, so a script that parsed the old shape drops its prefix-stripping step. In the same batch the MCP tools `skill_list` and `skill_read` were removed (tools 12 → 10) — an MCP client that cached the old tool list needs a reconnect to refresh it (the recorded exception: [frozen-contracts.md](frozen-contracts.md)).
- **Upgrade note — config keys removed on 2026-12-14** (the memory-edge graph's retirement, Occam batch C): a config that still carries `graph_backend` under `[storage.postgres]`, the `[storage.graph]` section (with its `neo4j` sub-table), or the `[dream.link]` section **fails at startup** — the TOML parse is rejected and the error names the key (``unknown field `graph_backend` `` / ``unknown field `graph` `` / ``unknown field `link` ``). **Both sample configs carried two of these as effective lines** — `graph_backend = "relational"` under `[storage.postgres]` (rejected regardless of `storage.backend`) and the `[dream.link]` section (`top_n` / `sim_floor`) — so a deployment set up from either sample hits this on upgrade: delete both before upgrading. The parse stops at the first unknown field, so deleting only the `graph_backend` line just moves the failure to ``unknown field `link` `` on the next start. In the same batch `GET /api/graph` and the `/app/graph` page were withdrawn (the entity-graph routes are untouched) — a deployment directory that carries a `static/` override directory (server-side static assets are disk-first: source-tree path → CWD-relative `static/` → the embedded table; see `read_static` in `crates/lingtai-server/src/ui.rs`) must refresh it in the same upgrade, otherwise the old graph page shell and its sidebar entry keep being served and clicking through ends in a 404 on the data route. In the same batch, too, the `neo4j_password` flag left `/api/system/config`; the full removed-key list is in [configuration.md](configuration.md) §16.
- **Upgrade note — config keys removed on 2026-12-13** (the retrieval feedback line's retirement, Occam batch B): a config that still carries the `[dream.feedback]` section, `search.exposure_log`, or `governance.auto_invalidate` **fails at startup** — the TOML parse is rejected and the error names the key (``unknown field `feedback` `` for a leftover section). Delete those lines before upgrading; the full removed-key list is in [configuration.md](configuration.md) §16. Two MCP tools (`session_capture` and `memory_feedback`) were removed in the same batch — an MCP client that cached the old tool list needs a reconnect to refresh it (the recorded exception: [frozen-contracts.md](frozen-contracts.md)).
- **Downgrade guard**: a database created by a newer LingTai (booked version above this binary's) is rejected at connect with an explicit error, and the version is never rewritten downward — do not point an older binary at a newer database.
- **Client/server version skew**: additive wire keys are one-way — an older serve silently drops an unknown `occurred_at` key sent by a newer client, and a newer client reading an older serve sees an empty `occurred_at` instead of the promised RFC3339 UTC value (the schema guard already forbids mixed binaries on one database; this is only a client against a remote serve). Upgrade serve first, then the clients (`lingtai local`, MCP direct).
- **First-connect bootstrap lock (PG)**: when several instances start at once against a fresh or not-yet-bootstrapped database, extension creation and migration run serialized inside a database-level advisory lock (the key is derived from the database OID, so first boots of other databases on the same instance never block each other; it is a different lock from the single-writer guard). A database already at the current version with its extensions in place takes no lock — its startup path is unchanged. The wait window defaults to 120 s; when it runs out the error is explicit and names the holding session (`首启引导锁等待超时`) — restart later if another instance is initializing, or clear the stale session first. Remaining edge: on a database at the current version, a self-heal rebuild triggered after a DBA manually drops an object while several instances restart at once can still hit a unique constraint — the losing side exits fail-closed and converges on restart.
- **No sqlite → PostgreSQL migration tool** (ruled out): the machinery above upgrades schema versions inside one backend only — moving from Topology A to B means re-importing the content (export, then `lingtai memory import`, [integrations.md](integrations.md) §7) or starting a fresh PG database.

## 5. Credentials, logs, and transport security

### 5.1 `?token=` in URLs — mitigations in order of leverage

Hitting any page with `?token=<t>` once to exchange it for a cookie is the official browser login gesture, and the query string travels further than the address bar — the **server-side access log** (a reverse proxy's default `combined` format records the full request line) and **browser history/bookmarks** all retain the plaintext token; the post-exchange redirect strips the parameter from the address bar but cannot scrub logs. Mitigations:

1. **Do not log query strings**: the shipped `environments/cluster/nginx.conf` declares its own `log_format` recording `$uri` (the normalized path) instead of `$request` (the full request line), so the token parameter never reaches the access log (locked by a static test on the sample). A self-managed reverse proxy should copy the same recipe — no `$request`/`$args` in the log_format.
2. **Credentials out of the URL**: with `[auth.ldap]` configured, humans go through the `/login` web form or CLI `lingtai login` (the password travels in a POST body / hidden read, never a URL); `?token=` remains for programmatic/bookmarked use.
3. **Bound the exposure window**: short-lived login tokens (mechanics in §3.6).

Two low-severity observations are on record and left unfixed. **Login CSRF**: the `?token=` exchange takes effect on a GET of any page and carries no anti-CSRF state, so an attacker can build a LingTai URL that carries the attacker's own token and log the victim in under the attacker's identity — the victim's subsequent writes land in scopes the attacker can read. It needs the victim to open an attacker-built URL, and shrinks as humans move to the `/login` form. **A constant-time gap**: token resolution checks the bootstrap table first and returns on a hit without the users-table query, so response timing tells a presented bootstrap token apart from a user token. Which source a token belongs to is not rated a high-value secret, so no padding lookup was added.

### 5.2 No-auth startup warning

With no `auth_token` configured **and** a non-loopback bind (the default `0.0.0.0:8420` qualifies), startup logs one warn line pointing at `[server] auth_token` — no-auth open on all NICs deserves a warning. Silence it by setting `[server] auth_token` or binding loopback — the check reads only that key and the bind address (an `[auth.ldap]` block alone never gets this far — it fails startup first, §3.6); it never fires for the authenticated forms.

### 5.3 Cookie Secure flag

Where TLS terminates at the reverse proxy, set `[server] cookie_secure = true` — the login cookie (`?token=` exchange and `/login` form, both flows) then carries `Secure` (sent over HTTPS only). Do not enable on plain HTTP (browsers reject Secure cookies and login breaks). Key reference in [configuration.md](configuration.md) §1.

### 5.4 DSN security

`redact_dsn` throughout the log/error chain; `strip_dsn_password` for display.

### 5.5 Encryption at rest (the boundary sits at the deployment tier)

Self-hosted memory peers (open-source mem0/Zep) do not ship application-layer column encryption either — the security boundary lives at the deployment tier; cloud KMS is the hosted-SaaS play. The structural reason for lingtai: **the retrieval corpus is the secret** — transcripts/memory bodies are exactly what BM25 and the vector index must see, and an encrypted column cannot participate in either index (credentials are already sha256-hashed, never stored plaintext). SQLCipher-style per-DB encryption would cover SQLite only, with no PG equivalent, breaking the dual-backend equivalence iron rule. Recipe: full-disk/volume encryption on the host (FileVault/LUKS/cloud volume encryption as fits) + restricted filesystem permissions on `data_dir`; TLS on the wire remains the reverse-proxy's job (§7.1).

### 5.6 doctor

`lingtai doctor` probes serve health — connectivity/index/auth as three-state rows; black-hole addresses hit a 5s timeout and report FAIL instead of hanging; failures exit non-zero.

### 5.7 Host validation (rmcp 3.x DNS rebinding guard — disabled at serve by default)

Since the rmcp 3.12 upgrade, the streamable-http MCP entry validates the request **Host** header by default (DNS rebinding protection): only `localhost` / `127.0.0.1` / `::1` are accepted, anything else is rejected with 403. LingTai serve **explicitly disables this guard at assembly** (`StreamableHttpServerConfig::disable_allowed_hosts()`) — the zero-drift ruling: serve binds `0.0.0.0` and legitimate traffic arrives through reverse proxies and container/LAN networks whose Host is a non-loopback name, and the pre-upgrade behavior was Host-independent; a default-on guard would have silently broken those deployments.

Deployments that want the tighter posture (serve exposed where every legitimate client hits a loopback or an allow-listed Host) re-enable it in code — `StreamableHttpServerConfig` `allowed_hosts` (a config key is deliberately not exposed; wire-invisible, assembly-face only). Note the interaction with §7.2: the OAuth `issuer` derivation already requires the proxy to pass the real Host through — that passthrough stays mandatory regardless of this guard.

### 5.8 `/metrics`

`GET /metrics` (Prometheus text format) is **on by default**; `[server] metrics_enabled = false` makes it answer 404. When auth is on it sits behind the same challenge as `/api/*` — a scrape must carry credentials (e.g. `Authorization: Bearer <token>`), otherwise 401; with auth off it is readable without credentials. Counters live in process memory and reset on restart: in Topology C each api replica counts on its own, so scrape the instances one by one rather than through the nginx round-robin and aggregate on the Prometheus side. Metric families: [api.md](api.md) §1.7.

## 6. export, residue cleanup, and per-user GDPR/offboarding

### 6.1 export — the Markdown escape hatch

`lingtai memory export` exports the whole memory tier in all statuses — there are no `--scope` / `--status` filter flags — as a directory tree, and it is **SQLite-only**: a direct read of `<data_dir>/lingtai.db`, so pointed at a PG-form `data_dir` it errors out. PG deployments export through the REST face instead: super-admin `GET /api/export` (works on both backends, optional `?scope=` filter, single Markdown download) or the per-user export (§6.3). `--with-transcripts` opts in to appending T0 originals — `--transcript-max-chars` defaults to 24000 following the dream 24k convention, 0 means no truncation, and truncated lines are marked with `truncated`/`chars_total` rather than silently cut. `--owner <u>` filters the export to that user's `personal:<u>` memories in all statuses + owner=u transcripts — the same projection DAO as the REST export endpoint; local direct read = filesystem permission is the authorization. The tree maps only `personal:<u>` → `personal/<u>/memories/<id>.md` and `team:<t>` → `team/<t>/…`; `project:*` and any other scope form are skipped with a warn line only — the REST single-file export does not go through this mapping. UI side: the super-admin `/app/export` page issues `GET /api/export` and downloads a single Markdown file (per-item semantics shared with the CLI).

### 6.2 Residue cleanup

The `cleanup-tmp.sh` residue-cleanup tool was deleted along with the archive on 2026-12-02 (unfreeze ruling D2) — residue cleanup now lives only in git history.

### 6.3 Per-user GDPR / offboarding runbook

The per-user face is `GET /api/users/{u}/export` (super admin or the user themselves; jsonl|md) + `POST /api/users/{u}/purge` (super admin only; body `{"scope":"memories"|"full"}`, default memories); the CLI `lingtai memory export --owner <u>` is the local sqlite direct-read twin of the export. Recommended order:

1. **Export first** (Art.20 portability, an export filed before any deletion): `?format=jsonl` is the machine-readable full-field form, `md` the human-readable one; the bundle covers all statuses — pending/conflict/archived included.
2. **Purge**: `memories` tier = the `personal:<u>` subtree (memories + version chain + vectors + touching edges + personal entity graph); `full` adds transcripts (owner=u) + handoffs (from/to). Shared project/team assets survive by design; the purge anonymizes the events audit stream (rewrites `actor` and the `username` key of whitelisted payloads to `human:purged:<sha8>`) and deletes no event rows — the only thing that deletes events is the separate `[events_retention]` whitelist (§8), on by default for the retired `memory.exposed` kind at 30 days — draining stock rows only, since no search writes that event any more. Idempotent — a re-run answers all-zero counts plus one more tombstone.
3. **Offboarding end state** = purge **then** the existing `DELETE /api/users/{u}` (the DELETE cascades user_tokens/scope_acl; purge alone leaves the account row in place — "reset" semantics).
4. **Tombstone verification**: every purge lands a `user.purged` events row in the same transaction (actor = the operating super admin; payload = scope + eleven counts + `username_purged` = `human:purged:<sha8>`) — the processing record for compliance; query the events table on either backend, e.g. `sqlite3 data/lingtai.db "select at, actor, payload from events where kind='user.purged'"` (PG: the same predicate on the events table).
5. **Index compensation**: the DB commit is the truth. If the serve log carries the purge index-cleanup warn (tantivy), probe with a search for a formerly-hit keyword — stale documents are wiped by the next serve restart (startup rebuilds the tantivy index from the memories table); pg_search deployments need no action (BM25 rows are inline with the table rows and die with the DELETE).

## 7. Scaling and exposure topologies

### 7.1 Topology C — cluster (role split; read/concurrency scaling)

The "stateless api replicas × N + singleton worker" paradigm (industry-isomorphic: GitLab web+Sidekiq / Mastodon / Django+Celery) on top of Topology B's PG trio — the shared PG stays the single source of truth and background scheduling converges into the one worker. The role key is `[server] role` (`all` / `api` / `worker`, default `all`; the `LINGTAI_ROLE` env overrides the toml per container — env > toml, the only divergence point of one shared image and config; an unknown value fails startup explicitly):

| role | HTTP face (REST/MCP/UI/auth) | guard (advisory lock) | background schedulers — nine: dream / ingest / webhook delivery / transcripts retention / prospective due scan / backup / monitor / events retention / embedding backfill |
|---|---|---|---|
| `all` (default) | yes | yes — fail-fast when the lock is unavailable | yes |
| `api` | yes | no — no lock taken, no guard connection | not spawned |
| `worker` | yes | yes, same as all | yes, same as all |

`all` and `worker` are behaviorally equivalent today (the two names are semantic self-documentation — single machine vs cluster scheduler holder); the worker keeps its HTTP face (doctor probes any role unchanged; the LB routes only the api services into its upstream, and a worker briefly taking traffic is harmless since it is a full-featured instance). The guard's mutual exclusion under the cluster roles is **"one database, one scheduler holder"** (§3.3): `role=api` replicas connect via the unguarded path (no lock, no guard connection) and coexist with the lock-holding worker, while a second `worker`/`all` instance on the same database still fails fast (§3.3). Startup validation (fail-fast): cluster roles are PG-only (`api`/`worker` + `backend=sqlite` is rejected — sqlite files lock under multi-process sharing); `api` + `bm25_backend="tantivy"` is rejected with the error pointing at pg_search — **the tantivy escape hatch (managed-PG scenario) has no read-scaling capability** (worker tantivy is legal: a singleton local index is exactly the current behavior).

The reference stack ships in `environments/cluster/` (docker-compose, same style as the test-container environment):

```
nginx (:8420 public entry; round-robin upstream over the two api services, no stickiness — tokens carry no session state)
 ├─ lingtai-api ×2 (replica count adjustable)  LINGTAI_ROLE=api     anonymous /data volume (api runs no backup loop)
 └─ lingtai-worker ×1                          LINGTAI_ROLE=worker  restart: always; worker-snapshots volume (backup is
                                                                       worker-exclusive, zero snapshot contention on api)
                                                                       + ingestion-source mounts as needed (ingest adapters
                                                                       read session files, so the sources must reach the worker)
db (lingtai-pg17-all — the same PG17 + pg_search + AGE + vector image as the test matrix,
   built locally from environments/pg17-all/)
```

Deployment rulings:

- **worker stays at exactly 1 replica**: two workers fail-fast into a restart loop (a restart storm) — not an HA lever. Worker availability = `restart: always` + the api plane surviving independently (a down worker stops scheduling while api replicas keep serving reads and online writes; dream artifacts wait for the worker to come back; startup/doctor/smoke steps and rolling-upgrade commands live in `environments/cluster/README.md`).
- **PG connection budget**: N × api `max_pool` + worker `max_pool` ≤ PG `max_connections` — the guard connection is one of the worker's `max_pool`, not an extra one; rescale in server.toml as the replica count changes.
- **Rolling upgrade order**: api replicas one by one first, the worker last (an interrupted dream round is acceptable — the watermark keys resume on the next run).
- **Rate limiting is per process**: the fixed-window counters behind `rate_limit_per_min` / `rate_limit_anon_per_min` (§7.2) live in process memory — each api replica keeps its own window, so the effective quota is about N × the configured value; distributed rate limiting is a deferred item (a global cap belongs at the reverse proxy).
- **Anonymous limiter behind the proxy**: the per-IP window keys on the address the connection arrives from — behind nginx that is the nginx container for every client. The shipped `environments/cluster/nginx.conf` appends `X-Forwarded-For`; list the network nginx reaches the api replicas from in `[server] trusted_proxies` so each client gets its own window (`docker network inspect <project>_default -f '{{(index .IPAM.Config 0).Subnet}}'`; the compose project name defaults to the directory name, `cluster`). Keep it to that one network — widened to all private ranges, LAN clients land inside the trusted set and their forged header entries would be believed. With further tiers in front of nginx, list each tier's address as well: a tier missing from the list becomes the key and every client arriving through it shares one window. Key reference: [configuration.md](configuration.md) §1.
- **Login throttle behind the proxy**: the failed-login throttle's address dimension ([configuration.md](configuration.md) §2.1) keys on the same client-address rule — without `trusted_proxies` every client shares the proxy's window (the default 30 wrong passwords / 15 minutes then covers the whole office behind one nginx), and the per-process rule above applies to its counters too.
- **Webhook delivery runs on the worker only**: subscriptions (`POST /api/webhooks`, super admin) are stored in the database, but the delivery loop is a background scheduler — receivers must be reachable from the worker, not from the api replicas. Recipe: [recipes/handoff-im-webhook.md](recipes/handoff-im-webhook.md) (webhook events → Feishu/Slack IM card relay; Chinese). Due reminders: [recipes/due-reminder-webhook.md](recipes/due-reminder-webhook.md) (webhook `memory.due` → headless agent handles and acks; Chinese).
- **Member onboarding is zero-change**: `server_url` points at the nginx address; the `lingtai local` gateway is unchanged (see [integrations.md](integrations.md)).
- nginx hardening note: MCP streamable-http long connections (SSE) — if idle connections drop at the nginx default of 60s, set `proxy_read_timeout` as needed; the shipped `environments/cluster/nginx.conf` also carries the access-log recipe (query strings kept out of logs — §5.1).
- **Live smoke (2026-12-10 — the stack's first real boot)**: `docker build` with the classic builder, then `docker compose up -d` from an empty database. `lingtai doctor` through the nginx entry passes (REST + MCP handshake, storage `postgres`); both api containers log zero scheduler lines; the worker alone holds the guard advisory lock (`pg_locks` shows exactly one holder — the worker's address); a second worker started against the same database fails fast with the explicit guard error; with one api stopped, 40/40 requests were served at a worst latency of 2.0s (the shipped `proxy_connect_timeout 2s` — before it, a stopped api's recycled IP black-holed the connect and 2 of 10 probe requests timed out client-side). Four fixes came out of that boot, each locked by a guard test in `crates/lingtai-server/src/config/tests.rs`: the image had no `CMD` (compose sets no `command`, so containers ran the bare CLI, printed help and restart-looped); the Dockerfile used BuildKit-only syntax (`RUN --mount`) that the reference machine's docker CLI — no buildx component — cannot build; the db service's `paradedb/paradedb:latest` had floated to a PostgreSQL 19 image whose entrypoint refuses a volume mounted at `/var/lib/postgresql/data`; and nginx had no connect timeout.
- **Smoke after the first-boot race fix (2026-12-11)**: the database of the production sample `deploy/compose` (`lingtai-pg17-all`, fresh — no extensions, no migration ledger) with serve processes on the host, api ×3 + worker ×1 connecting for the first time simultaneously. All four instances stayed up (`/api/index` answered 200 on each) with no "extension unavailable" and no unique-violation in their logs; the migration ledger has exactly one row, `pg_search` and `vector` are installed; the guard key `0x4c494e4754410014` has exactly one holder (the worker) and the bootstrap key has zero rows (nothing left behind); one more api started afterwards against the steady-state database and came up normally. **Inspection note**: not every advisory row in `pg_locks` belongs to lingtai — pg_search's own background worker holds `0x7064627377656570` (ASCII `pdbsweep`); filter by key before counting holders instead of counting advisory rows. The container form of the cluster stack (`environments/cluster/`, booted from a fresh volume) was re-run the same day: with api ×2 + worker facing a fresh database at once, all three containers stayed up with zero restarts and no race error in their logs (before the fix the loser exited once with "extension unavailable"); the api logs carry no scheduler lines and the guard lock has exactly one holder — the worker; starting one more worker against the same database is rejected by the single-writer guard with the holder's pid and address named; `lingtai doctor` passes through the nginx entry; after stopping one api, 10/10 requests still answered 200.
- **Known behaviors of the stack**: (1) on a fresh database the three lingtai containers used to create the `vector` / `pg_search` extensions concurrently, and the losers exited once with a misleading "extension unavailable" error — **fixed 2026-12-11**: first-connect bootstrap (extensions / migration / self-heal) is serialized behind a database-level advisory lock on databases that still need it (§4.3, the bootstrap lock). Regression case: `pg_concurrent_first_connects_on_fresh_database_all_succeed` (7 of 8 concurrent connectors failed before the fix, on a `pg_namespace_nspname_index` unique violation). (2) Open-source nginx resolves upstream hostnames at startup: if nginx restarts while an api container is absent it crash-loops (`host not found in upstream`) until that api returns — compose now gates nginx on both api healthchecks at bring-up, but daemon-level restart ordering (a host reboot) can still hit it, and it self-heals.

### 7.2 Topology D — remotely hosted MCP (OAuth authorization layer)

Exposing `/mcp` to MCP clients outside the trusted perimeter (agents on other machines connecting directly instead of through a per-machine `lingtai local` gateway). Stacks on Topology B/C — the enabling recipe is three config sections together:

- `[server] auth_token` — prerequisite: auth must be on (auth off + `[auth.oauth]` present fails startup);
- `[auth.ldap]` — form login, the browser flow's full support face. A bootstrap-token-only deployment has no form, but the token-exchange path is verified working: append `&token=<bootstrap>` to the authorization URL in the browser — the `?token=` exchange branch 302s back to authorize with the token stripped + sets the auth cookie, establishing the login state (the form UX remains LDAP-only);
- `[auth.oauth]` — key table in [configuration.md](configuration.md) §2.2; the whole section absent = every OAuth face 404, zero drift.

MCP-client onboarding (Claude Code direct-connection form) walks the seven-step flow of [architecture.md](architecture.md) §4.5: client discovery (credential-less /mcp → 401 challenge header → protected-resource metadata → AS metadata) → dynamic registration → browser authorization (the consent page is a page of the `/app` static workbench and needs JavaScript in that browser) → token → `Bearer <JWT>` on /mcp.

**Authorizing as a super admin = a super-admin-permission client** (the consent page carries a warning banner for admin identities) — least-privilege practice: a dedicated normal account for MCP purposes keeps the client's permissions limited, and its /mcp direct connection is then authorized by that account's roles ([architecture.md](architecture.md) §4.4) — with no ACL row and no team membership it can write only its own `personal:<account>`, but it still reads every team/project library whose tier is not `private`; to keep a library away from it set that library to `private` and manage its member list (the JWT also rides the full REST ACL).

**Refresh tokens**: the token endpoint's second grant branch `refresh_token` (RFC 6749 §6; `grant_types` in the AS metadata advertises both `authorization_code` and `refresh_token`) — the authorization-code response ships a `refresh_token` (persisted server-side, fixed 30-day TTL), and refresh is rotate-on-use (the old record is taken atomically as the new one is issued — replay-resistant, and concurrent use of one refresh token yields exactly one winner; records are keyed by the SHA-256 of the token, so a database dump holds no usable credential). Records issued before the key change stay usable: on first refresh the record under its legacy plaintext key is found and taken, and the new one lands under the hashed key — no re-authorization needed with client-binding validation. A 60-minute access-token expiry therefore does not force the client back through the browser authorization flow. Refresh is also where account revocation reaches OAuth clients: a disabled or deleted account is refused at refresh (400 `invalid_grant`, token burned) and the rotated token's `super` follows the account's current role — while an access token already issued stays valid until it expires, and `reset-token` does not touch OAuth refresh records (disable the account to cut a client off).

Reverse-proxy note: `issuer` is derived from the request **Host** header — the proxy must pass Host through (`X-Forwarded-Host` is not supported; v1 expects the proxy configured against the real Host). The scheme is a fixed `http` literal: `issuer` and every endpoint URL advertised in the metadata are `http://<Host>`, `X-Forwarded-Proto` is not read, and no config key overrides it (`[auth.oauth]` carries only `signing_key` / `token_ttl_secs`) — a TLS-terminating proxy still gets `http://` URLs in the AS metadata. **Anonymous-registration rate-limit boundary**: `POST /oauth/register` is open and unauthenticated (RFC 7591). Anonymous rate limiting exists but is off by default and only mounted when auth is on: set `[server] rate_limit_anon_per_min > 0` to count credential-less requests per peer IP on the programmatic prefixes `/api` / `/mcp` / `/oauth` / `/.well-known` (mechanics in [configuration.md](configuration.md) §1.2); with the default `0` they are never counted, and the per-token limiter `rate_limit_per_min` does not see them either. The peer IP is the TCP peer address — `X-Forwarded-For` / `X-Real-IP` are not read — so behind a reverse proxy all anonymous clients share the proxy's single window. A public-facing deployment should still cap the registration face with a reverse-proxy `limit_req` (lingtai is positioned for the intranet-trust period).

## 8. Transcripts retention operations

The raw-session layer auto-expires **on by default** (`[transcripts] retention_days = 30`; industry-aligned — Claude Code local `cleanupPeriodDays` 30 / cloud 30). Operations notes:

1. **Content that must outlive retention** belongs in `lingtai memory export` / per-user export (the escape hatch; on PG the CLI form does not apply — use `GET /api/export?with_transcripts=1` or the per-user export, §6.1 — and its tree covers only `personal:` / `team:` scopes) — expired rows keep metadata and pointer-chain placeholders but lose content irrecoverably.
2. The first scheduler round logs a `warn` with the pending count before cleaning (legacy-library visibility — read it before assuming data loss).
3. Both exemptions are automatic (active `lt:t:` references, dream-unencoded rows), no operator action needed.
4. To restore the old keep-forever behavior set `retention_days = 0` (the scheduler is not spawned at all).
5. Cleanup observability = `transcripts.purged` events (payload: purged/retention_days/batch).
6. The per-user `full`-tier purge (§6.3) still physically deletes transcripts including tombstoned rows — the two mechanisms are orthogonal.

**Events tiered retention** runs beside it as a separate loop (`[events_retention]`): on by default, one round per 86400 s (clamped ≥600), and whitelist-based — default `"memory.exposed" = 30` (the retired search-exposure kind — no search writes it any more, so the default entry only drains the stock rows still in the ledger: gone within about 30 days of the upgrade; a deployment that has customized `retire_days` replaced the whole table, so its stock rows are not cleaned automatically); kinds not listed, audit kinds such as `user.purged` and `transcripts.purged` included, are kept forever, and a listed kind with 0 days is never cleaned. A round that actually deletes rows appends an `events.pruned` event per pruned kind (actor `retention`; payload kind / deleted / before / retire_days). Object, cadence and switch are independent of transcripts retention (`enabled = false` stops the loop); key table in [configuration.md](configuration.md).

## 9. Boundaries and pending manual acceptance

**Pending manual acceptance** (requires real environments; this list is the authoritative complete surface — the README acceptance quick-view links here):

- Multi-machine session-ledger capture (session-end hook and the serve `[ingest]` scheduler verified once on real multi-machine setup);
- Claude Code full chain (SessionEnd→transcripts→dream→review→generate + the three PreCompact items);
- Real PG server deployment (including one of the three pg_search forms + a pg_dump backup/restore drill — the restore target database must have pg_search + preload);
- Cluster compose live smoke — **done 2026-12-10** (results and the two known behaviors in §7.1). Not yet exercised on the real stack: a rolling upgrade across image versions;
- Multi-user three-role walkthrough;
- Real enterprise LDAP/AD integration: one live login through all three faces — REST `POST /api/auth/login`, the `/login` web form, and CLI `lingtai login` (the container matrix covers osixia/openldap only — a plaintext, non-resident test fixture, not a production reference; group mapping/SCIM/OIDC are recorded non-goals);
- On-prem vLLM/Embedding/Reranker live probing (reranker shape probing determines the `format` value — the tei/cohere dual forms are managed; other shapes still stay out of the pipeline);
- LOCOMO/LongMemEval real baseline runs (conversion command chain in [testing.md](testing.md), the eval external-benchmark section);
- Multi-Agent ingestion live-machine matrix (fixture-landed adapters pending real-machine verification — see [integrations.md](integrations.md)).
