# 部署与运维（deployment）

中文 | [English](deployment.md)

> **本文档是什么**：把 LingTai 作为服务搭建并运维的参考——四种部署形态（单机/团队/集群/远程托管 MCP）、两套存储后端（SQLite 零配置与 PostgreSQL 三件套），以及运维面：备份与灾备、schema 迁移、单写者守卫、凭证与日志卫生、transcripts 保留、per-user 导出/抹除。**给谁看**：安装并运行服务端的人。成员机接入（会话底账自动同步、Claude Code hooks、`lingtai local` 网关）见 [integrations.md](integrations.zh-CN.md)；配置键全参考见 [configuration.md](configuration.zh-CN.md)；测试容器环境见 [testing.md](testing.zh-CN.md)。

## 0. 分发与安装

预编译产物经 GitHub Releases 分发，`curl | sh` / `irm | iex` 一键安装（脚本在仓库根 `install.sh` / `install.ps1`）：

```bash
curl -fsSL https://raw.githubusercontent.com/shichenzhe/lingtai/main/install.sh | sh          # macOS / Linux
# Windows: irm https://raw.githubusercontent.com/shichenzhe/lingtai/main/install.ps1 | iex
```

| 项 | 值 |
|---|---|
| 产物矩阵 | darwin arm64/x64、linux x86_64/aarch64（glibc）、windows x86_64（msvc）——5 target |
| 产物命名 | `lingtai-v{tag}-{target}.tar.gz`（Windows `.zip`）+ `checksums.txt`（sha256） |
| Web UI | 随每个产物交付：`/app` 工作台的静态文件构建期内嵌；工作目录下放 `static/` 可覆盖 |
| 安装目录 | `~/.local/bin` / `%LOCALAPPDATA%\lingtai\bin`（用户级无 sudo；`--install-dir` 可覆盖） |
| 目标机依赖 | Linux：glibc ≥ 2.35 + libssl3（构建容器锁 ubuntu:22.04 基线）；macOS/Windows 无额外依赖 |
| 版本控制 | 缺省 latest（GitHub API）；`--version` / `$LINGTAI_VERSION` 指定；镜像 `$LINGTAI_DOWNLOAD_BASE`；Windows 的 `install.ps1` 管道形态不带参数——须先设 `$env:LINGTAI_VERSION`，或改用下载后的脚本形态 `-Version` / `-InstallDir` |
| 发布管线 | `.github/workflows/release.yml`：tag `v*` push 触发构建+冒烟+建 Release；`workflow_dispatch` 为 dry-run（不上传）；tag ↔ Cargo.toml version 强校验 |
| Docker 镜像 | `ghcr.io/shichenzhe/lingtai:<tag>` + `:latest`——多 arch linux amd64/arm64，由同一发布管线的 `docker` job 推送（独立于二进制 Release 依赖图） |

发布 runbook：改 `[workspace.package] version` → commit →（可选）Actions 手动 dry-run 验矩阵 → `git tag vX.Y.Z && git push origin vX.Y.Z` → Release 6 资产（5 产物 + checksums.txt）。

install.sh 本地测试法：`python3 -m http.server` 起目录服务模拟 release 布局（`v0.1.0/lingtai-v0.1.0-<target>.tar.gz` + `checksums.txt`），`LINGTAI_DOWNLOAD_BASE=http://127.0.0.1:<port> LINGTAI_VERSION=v0.1.0 sh install.sh --install-dir <tmp>` 全流程真跑（HOME 重定向防污染真实 rc）。

已知边界：musl 静态产物未做（后备路径）；Windows 兼容性靠 CI 冒烟兜底（SQLite 本地形态为支持面）；GitHub API 匿名限流影响 latest 解析时报错指路 `--version` 绕行；**首个 `v*` tag 尚未推送**（2026-12-12 核对：仓库无 Release），一键安装脚本当前无产物可下、`ghcr.io/shichenzhe/lingtai:<tag>` / `:latest` 在首个版本发布前拉不到——这段时间请从源码构建（`cargo build --release`，或按仓库根 `Dockerfile` `docker build`）。

Docker / compose：仓库根 `Dockerfile` 构建单二进制镜像（多阶段；debian-slim 运行时含 CA 证书与自带的 PG17 `pg_dump`、非 root uid 1000——单二进制哲学保留，docker 是补充交付物）；团队 PostgreSQL 一键样例在 [deploy/compose/](../deploy/compose/)——`db` 服务 = `lingtai-pg17-all` 镜像（PostgreSQL 17 + pg_search + pgvector + Apache AGE 同库，与开发机测试容器、集群参考栈是同一个库；它是本地构建的镜像，`build/` 产物不入库——部署前先按 `environments/cluster/README.md` 的「前置 1」构建，或在已构建的机器上 `docker save` / `docker load` 搬运；数据卷挂 `/var/lib/postgresql/data`）。把样例拉起共四步：(1) 两个镜像先备在本机——`db` 用 `docker compose -f environments/pg17-all/docker-compose.yml build` 构建；应用镜像在仓库根按 `lingtai` 服务引用的名字构建，`docker build -t ghcr.io/shichenzhe/lingtai:latest .`（该镜像尚未发布，见上文已知边界）；(2) 在 `deploy/compose/` 里 `cp .env.example .env` 并填 `LINGTAI_PG_PASSWORD`——必填，缺了 compose 拒绝启动；(3) 按仓库根 `config.server.example.toml` 写本目录 `config.toml`（已 git-ignore，只读挂载到 `/etc/lingtai/config.toml`），`[storage.postgres] dsn` 指向 `db` 服务——`postgres://lingtai:<密码>@db:5432/lingtai`；(4) `docker compose up -d`。随仓镜像自带 `pg_dump` / `pg_restore` 17（构建时从官方 `postgres:17-bookworm` 镜像拷入——运行层只多几 MB，arm64 实测 7 MB），PG 形态开箱即有快照；pg_dump 拒转储比它新的服务端，服务端高于 17 时把 `PG_DUMP_BIN` 指到不低于服务端大版本的二进制。样例原先用 ParadeDB 官方镜像：2026-12-10 用当日的 `latest`（PostgreSQL 19 + pg_search 0.28）实机拉起过整份样例，迁移、写入、置 active、BM25 检索全部通过；但 `latest` 是浮动 tag，PG 大版本随上游换代、数据目录位置也跟着变，故 2026-12-11 起换成本仓自己钉版本的 `lingtai-pg17-all`（换镜像后的首启冒烟见 §7.1）。本地验证：`docker build -t lingtai . && docker run --rm lingtai --version`。

## 1. 形态速览

![部署三形态](images/deployment-topologies.zh-CN.svg)

| | A——单机 | B——团队服务器 | C——集群 | D——远程 MCP |
|---|---|---|---|---|
| 适用 | 一台机器、本机 agent | 一个团队共用一台服务器 | B 需要读/并发扩容 | 信任边界外的 agent 须直连 `/mcp` |
| 存储 | SQLite（缺省，零配置） | PostgreSQL 三件套 | B 的 PG 三件套——共享不变 | 叠在 B/C 之上（OAuth 叠加层，不是新存储形态） |
| 进程 | 1 × `lingtai serve` | 1 × `lingtai serve` | N × api + 1 × worker，前置 nginx | 同所叠的 B/C，进程不变 |
| 客户端入口 | 本机 `:8420` | 服务器地址 | nginx 对外地址（`:8420`） | 同一地址；`/mcp` 对 MCP client 开放 |

A 与 B 是基础形态（§2、§3）；C 与 D 在其上扩容或外露（§7）；§4–§6 是适用一切形态的运维参考；§8 是 transcripts 保留运维；§9 是已知边界与待人工验收清单。

## 2. 形态 A——单机（SQLite，零配置）

1. **启动**：`cargo build --release`，然后 `./target/release/lingtai serve`。无配置文件时存储后端缺省 SQLite（缺省 `data_dir`），bind `0.0.0.0:8420`——REST + MCP(http) + Web UI。
2. **接 agent 客户端**：`lingtai install <target>` 给各客户端写指向本 serve `/mcp` 的直连条目（落点见 [integrations.md](integrations.zh-CN.md) §2.2）；`lingtai local` 网关（同进程双监听——stdio MCP server + 127.0.0.1:8421 本地挂载的 streamable-http MCP 端点，两面都持网关 token 调 serve 的 REST `/api/*`，已不是 `/mcp` 的反代）经 `lingtai install --gateway` 仍可用，面向 stdio-only 客户端。
3. **健康自检**：`lingtai doctor`（§5.6）。

该形态须知的两个行为：

- **无鉴权启动警告**：未配 `auth_token` 且 bind 非回环时，启动打一行 warn 指路 `[server] auth_token`——语义与静默法见 §5.2。
- **单写者**：SQLite 形态由 tantivy 文件锁串行化——一个 `data_dir` 一个 serve 进程（PG 侧对应物见 §3.3）。

## 3. 形态 B——团队服务器（PostgreSQL 三件套）

### 3.1 准备数据库——三种可互换形态

| 形态 | 得到什么 | 要求 |
|---|---|---|
| `lingtai-pg17-all` 镜像（仓库样例与集群参考栈用它） | pg_search + pgvector + AGE；pg_search 的 preload 来自 compose 的 `command`（`-c shared_preload_libraries=pg_search`），并未内置于镜像——此外自包含 | 先在本机构建（`build/` 产物不入库，步骤见 `environments/cluster/README.md` 前置 1）。ParadeDB 官方镜像同样可用，但须钉明确版本——`latest` 是浮动 tag，2026-12 起漂到 PG19，数据目录不在 `/var/lib/postgresql/data` |
| 既有 PG + deb/rpm/pkg 包 | 自己的 PG 上装 pg_search | PG15+，`shared_preload_libraries='pg_search'` 必需 |
| 托管 PG（无法 preload） | 以本地 tantivy 索引替代 pg_search | 设 `bm25_backend="tantivy"`——逃生舱 |

connect 教义（serve 每次连接都做）：先探测库是否已在当前版本且扩展齐——是则只走 extversion ≥ 0.25 代际门与幂等迁移（含 BM25 索引自愈）；否则取库级引导锁，锁内 `CREATE EXTENSION IF NOT EXISTS`、代际门、迁移（§4.3），多实例同时首连全新库只引导一次。自愈同时覆盖既有库中途切换 `bm25_backend` 的场景。

### 3.2 服务端配置

最小 PG 配置（dsn 缺失 / 连不上启动**明确报错，绝不静默回退 sqlite**）：

```toml
[storage]
backend = "postgres"
data_dir = "./data"            # pg_search 模式下仅承载快照目录

[storage.postgres]
dsn = "postgresql://user:pass@host:5432/lingtai"
max_pool = 8                   # bm25_backend 缺省 pg_search；"tantivy" = 显式逃生舱
```

团队完整模板是 `config.server.example.toml`（键位说明见 [configuration.md](configuration.zh-CN.md)）。

### 3.3 启动——迁移与单写者守卫

`lingtai serve` 连接、自动执行 schema 迁移（§4.3），然后取 PG session advisory lock。**每个 PG 库只跑一个 serve 实例**：advisory lock 的键空间是库（PG17 实测——同实例的另一个库仍能取得同一 key），同实例上的多个 lingtai 库各跑各的调度器持有者；connect 成功 = 已取锁（专用守卫连接长持；取锁在 2 秒窗口内重试、至多 4 次，吸收秒级自灭的半开连接）；同库第二个抢锁实例 fail-fast 明确报错。守卫恒占 `max_pool` 1 条；集群角色下语义放宽为**「一库一调度器持有者」**（§7.1）。

**周期探活**：serve 启动时拉起一个周期任务（缺省 30s，`[storage.postgres] guard_probe_secs` 可配，0 = 关闭），经守卫连接自检 `pg_locks` 中的锁持有——既探活又验锁在，探针 10s 超时封顶。失联/失锁/超时 → `error!` + `exit(1)` fail-closed，宁可停服不可双写；成功则静默零日志。部署注记：勿对 lingtai 角色开 `idle_session_timeout`——静默掐掉守卫等于打开 split-brain 窗口。SQLite 形态不受影响（tantivy 文件锁，§2）。

用 `lingtai doctor` 经服务器地址验证（§5.6）。

### 3.4 实体图谱（无图数据库）

实体图谱（`entities` / `entity_relations`，由 dream `entity` pass 产出）直接在关系表上做邻接遍历，经 `GET /api/graph/entities`、`/api/entities*`、`/app/entities` 页与 `graph_hits` 上下文块暴露——没有图引擎这条轴，也没有图引擎配置键。此前此处的记忆边图谱（`memory_edges` 写入、dream link pass、`/api/graph`、Apache AGE / Neo4j 查询投影）已于 2026-12-14 退役（奥卡姆批 C）：`memory_edges` 表留在 schema 里停写不删，`lingtai-pg17-all` 镜像仍带 AGE 扩展——没有任何代码再加载它。退役形态的遗留物无须处理：独立 Neo4j 实例（或开发机上的 Neo4j 测试容器）可以停掉并删除——它只是 `memory_edges` 的镜像，边表本身留在库里；库里已建的 AGE 图原样留着，没有任何代码读它。

### 3.5 成员机

每名成员配 `~/.lingtai/config.toml`（`server_url` + token）；会话底账自动入库走 session-end hook 或 `session ingest`（见 [integrations.md](integrations.zh-CN.md) §4）；管理员用 Web UI 做 review 与 ACL 管理。

### 3.6 鉴权——token 账号，或 LDAP 自助

- **token 账号**（bootstrap 形态）：管理员建号发 token。token 多枚并存——一机一枚，`/app/users` 页可单枚吊销。login 可选 TTL——REST body 键 `expires_in_secs` / CLI `lingtai login --ttl-secs`——签短寿命 token（服务端钳 60 秒..365 天；缺省 = 永久，零漂移）。见 [configuration.md](configuration.zh-CN.md) §2.1。
- **企业 LDAP/AD**：服务端配置加 `[auth.ldap]` 段（键表与启动校验七条见 [configuration.md](configuration.zh-CN.md) §2.1；直绑 `dn_template` 或服务账号搜索——目录允许哪种形态问目录管理员；须同时配 `[server] auth_token`——LDAP 登录以登录态为前提，鉴权关闭 + 本段在场**启动报错**并在报错里给指引，与 `[auth.oauth]` 同一条规则）。配置后账号流倒转，成员**自助接入**：每台机器运行 `lingtai login`（用户名+密码 → JIT 建号，恒非超管，token 落本机 `[client] auth_token`），替代管理员「建号 → 发 token」的逐人循环。超管只能由既有超管在 `/app/users` 页授予（PATCH is_admin）——LDAP 登录路径本身不提供任何提权。禁用账号（登录 403）与吊销即时生效。仓内 `environments/ldap/`（osixia/openldap，127.0.0.1:1389 明文，不常驻）是测试夹具，不是生产参考——矩阵见 [testing.md](testing.zh-CN.md) §5。

### 3.7 多团队 runbook（按序）

建号 → 成员持本人 token 接入（缺省直连条目，或走 `lingtai local` 网关）→ 开门禁（`[governance] require_approval`）→ 配置 ACL → project-team 映射。

### 3.8 进程守护与 fail-closed 拉起

PG 单写者守卫在守卫锁失联/守卫连接失活时**主动杀掉 serve**（fail-closed，退出码非 0）——这是**特性不是崩溃**：重启后重新竞争 session advisory lock，旧持锁进程真死则新进程安全接管；半开代理连接滞留锁则新进程启动失败、`RestartSec` 后再试。守护回路 = systemd `Restart=on-failure` + 固定 `RestartSec=5s`（样例单元 [deploy/systemd/lingtai.service](../deploy/systemd/lingtai.service)）；compose `restart: unless-stopped` 与 k8s restart policy 同构——任意外部监督器皆可，lingtai 自身不 fork watcher。

**停机要多久**：`lingtai serve` 停机的最坏时长 = 排空窗口 10 秒 +（排空成功时）等在途的检索回写至多 2 秒（`last_accessed_at` 回写）；排空超时则不等回写，最坏仍是 10 秒。容器的停止宽限期缺省 10 秒（docker `-t`、compose `stop_grace_period`）——要让等回写那一截走完就设到 12 秒以上。

## 4. 备份、灾备与 schema 迁移

### 4.1 备份与快照

`[backup] strategy="snapshot" interval_secs=300 keep=24`：

- **SQLite**：文件快照滚动保留。
- **PG**：`pg_dump -Fc`——密码经 **PGPASSWORD env** 不进 argv；pg_dump 路径可经 `PG_DUMP_BIN` 覆盖；缺失时启动 warn，此后备份循环逐轮打 error、始终产不出快照。随仓两个镜像（仓库根 `Dockerfile` 与 `environments/cluster/Dockerfile`）都在二进制旁自带 `pg_dump` / `pg_restore` 17，PG 形态开箱即有快照。pg_dump 拒转储比它新的服务端：服务端高于 17 时把 `PG_DUMP_BIN` 指到不低于服务端大版本的二进制。
- 快照两后端同走**临时名 + rename 原子写**——强退/断电至多留 `.tmp` 残留（下次启动清扫）；正式名要么完整要么不在。
- **快照集**：文件落为 `<data_dir>/backups/lingtai-<yyyyMMddTHHmmss><.db|.dump>`（UTC 时间戳；两后端同一命名空间），启动即写第一份，`keep` 钳 ≥1（0 会把最新恢复点也轮转掉）。
- **异地推送**有现成配方、零 lingtai 代码：用 rclone 把快照目录同步到 S3 / MinIO / R2 / OSS——见 [recipes/s3-offsite-backup.md](recipes/s3-offsite-backup.md)。
- **机密主密钥文件属于备份集**——`<data_dir>/secrets.key`（首次使用自动生成，0600；或 `[security] secrets_key` 配的值）是**存库机密**（目前是 `/app/settings` 保存的模型接入设置）的主密钥。恢复出的数据库若没有同一把密钥，这些设置无法解密：服务回退配置文件基线、提示库内设置不可读，逐槽重新保存即可覆盖。多节点部署须各节点显式配同一把密钥。

### 4.2 灾备与恢复

- **pg_search 形态灾备**：dump 产物内嵌 bm25 索引 DDL 与扩展项——恢复目标库必须具备 pg_search ≥ 0.25 + `shared_preload_libraries='pg_search'`（否则 restore 建索引处硬失败，正确拦下「恢复到跑不了 BM25 的库」）。在 ParadeDB 官方镜像的全新库上 restore 可能打 `schema "paradedb" already exists`——已知良性 ignore（`lingtai-pg17-all` 上的同场景未另测）。
- 恢复链路由活跃验收脚本 `scripts/accept-m3.sh` 端到端演练（段 B：dump → 全新库 restore → connect → bm25 命中；脚本体系见 [testing.md](testing.zh-CN.md)）。
- **落盘的检索索引不在任何备份之内**：`<data_dir>/index/` 与 `<data_dir>/transcripts-index/` 是不刷盘的可重建缓存（architecture §2.4）。恢复只需要数据库——下次打开时按库重建两者；从崩溃主机原样带过来的数据目录也不必修（残缺的索引目录启动时自愈）。

### 4.3 schema 迁移（每次启动自动）

- **SQLite** 经 `PRAGMA user_version` 记版本；**PG** 经 `schema_migrations` 表（规范态是单行、记当前版本；手工升级后旧行留在旁边——代码读最大值）。当前 schema 版本 = **SQLite 32 / PG 33**。
- 迁移内建于 connect/启动，且**历史链已截断**（项目从未发过版本）：新库一步建到当前全形；停在中间版本的库被**拒绝——须重建**（不再提供升级路径）；处于当前版本的库走结构自愈。**升级 lingtai = 换二进制 + 重启**——没有手工迁移步骤（迁移账见 [architecture.zh-CN.md](architecture.zh-CN.md) §3.2）。
- **升级须知——2026-12-31，第三轮清账（登录码 + 抹除内嵌面 + 裸行命令批）**：schema 版本走到 SQLite 31 → 32 / PG 32 → 33——停在旧版本的库 connect 即被最低版本拒绝门拦下。两侧建 `login_codes` 表（签名 URL 一次性登录码，§5.1）：纯建表、零回填——除了重建库，**也可以**手工补结构并记账：SQLite——`CREATE TABLE IF NOT EXISTS login_codes (id TEXT PRIMARY KEY, code_hash TEXT NOT NULL UNIQUE, username TEXT NOT NULL, cookie_value TEXT NOT NULL, path_prefix TEXT NOT NULL, expires_at TEXT NOT NULL, used_at TEXT, created_at TEXT NOT NULL); CREATE INDEX IF NOT EXISTS idx_login_codes_open ON login_codes(code_hash) WHERE used_at IS NULL;` 之后 `PRAGMA user_version = 32;`；PG——同形但 `expires_at`/`used_at`/`created_at` 为 `TIMESTAMPTZ`，记账 `INSERT INTO schema_migrations (version) VALUES (33);`（列名是 `username`、**不是** `user`——PG 保留字）。配方锁用例为 `hand_recipe_books_a_v31_library_to_v32` / `pg_hand_recipe_books_a_v32_library_to_v33`（PG 那份在独立新库上跑；与下方 2026-12-23 注里的名字不同，因为配方锁恒对准当前最低版本——门随版本前进，旧锁名随之换代）。同一轮还有一处抹除语义变化：purge 匿名化现在也改写**内嵌** payload `$.actor` 键（值谓词 `human:<u>`）为 `human:purged:<sha8>` 哈希、内嵌 `$.reason` 键为占位 `"purged"`（仅操作者行；幸存版本链非 NULL 的 `reason` 列同款）——见 architecture.zh-CN.md §8.3；无迁移，既有 purge 不重算。另加一条一次性命令 `lingtai session purge-legacy-hook-rows`（§6.2）——墓碑化 2026-12-13 之前旧会话结束 hook 留下的裸会话 id 行；缺省干跑，`--apply` 才写。`user.*` 事件种类加二（`user.login_code_issued` / `user.login_code_used`）进审计浏览与 `/api/events`；订阅 `user.*` 的 Webhook additive 可见。
- **升级须知——2026-12-30，归档行恢复转移批**：没有增删配置键、工具名、参数与 schema（SQLite 31 / PG 32 不变），启动不会失败。新增一个端点与一个事件种类（破例记档见 [frozen-contracts.zh-CN.md](frozen-contracts.zh-CN.md) 第 27 条）：`POST /api/memories/{id}/restore` 让归档行离开归档态、只翻状态位（归档后的编辑保留），`memories.restored` 在同一事务里落；该种类进审计浏览、`/api/events`、种类目录、订阅 `memories.*` 的 Webhook 与 MCP 订阅通知。Web UI 自同日的下一批起跟上——详情页归档行上的「恢复」改发这条恢复端点（不再撤回归档后的编辑；此前发回滚端点），审计页给 `memories.restored` 一条专门摘要。
- **升级须知——2026-12-23，回滚的审计事件进回滚事务批**：没有增删配置键、工具名、参数、事件种类与 schema，启动不会失败。`memories.rolled_back` 自此在回滚事务内写：回滚失败就不落事件，事件写不进去（events 表不可写）时整个回滚以 500 失败，不再「回滚成功而没留痕」。PG 上回滚等行锁（别的会话扣着同一行）超过 5 秒同样以 500 失败、什么都不写，不会一直挂着（回滚等行锁期间持着进程级的事件写序锁）。旧的崩溃窗口里（回滚已提交、进程在旁路写入之前退出）可能丢掉的事件不回填——没有任何记录可据以找回；旧日志里的 `audit event write failed` 告警指向的是写失败，不是崩溃。
- **升级须知——2026-12-29，LLM 客户端超时可配 + 回填报告加键批**：新增可选配置键——`[llm.*]` 五个槽位各一个 `timeout_secs`（缺省 60、行为不变；须 ≥ 1，配 0 启动即报错指名字段），存量配置不用改。`POST /api/admin/embed-backfill` 的响应多两个键 `stale` / `skipped`（additive——旧 CLI 的解码器忽略未知键，新 CLI 对旧服务端按 0 读）。回退要留意：经设置面存过 `timeout_secs` 的库内覆盖文档，旧版 serve 读不出来（旧版的配置结构体拒收这个键）——按空文档起步、以配置文件为准，下一次保存即覆盖；回退前先把这个键清掉（`null`）更稳妥。
- **升级须知——2026-12-29，向量哈希带嵌入模型指纹 + 回滚带回前像批**：没有增删配置键、工具名、参数、事件种类，**schema 不变**（SQLite 31 / PG 32），启动不会失败。两处行为变化。（1）向量哈希带嵌入模型指纹（地址 + 模型；`dims` 不进）：换嵌入模型后调度器的下一轮把全部带指纹的记忆向量按新模型重算——一轮算完，期间别的回填答 busy；新模型维度与库内不符、或鉴权 / 路径不对时每轮只试一行、打一条 warn、不往下试（不记账；REST 报告 `aborted: true`）——其它失败整轮连续 5 次也同样停下，新端点对每行都失败或挂住时至多付 5 次调用。此前写入的行记的是只认内容的哈希、换模型不重算，段向量没有哈希——**动作项：升级后跑一次 `lingtai embed --force`**，让存量记忆向量进入指纹跟踪（可续跑：`--cursor`）；段向量每次换模型仍要 `--force`。（2）回滚只在改了 title / body、或这一行还没有向量行时重嵌向量；纯状态回退（Web UI 归档行上的「恢复」）对已有向量的行不再调嵌入端点——还没有向量的行在回滚里就地补上（不留给调度器）。
- **升级须知——2026-12-23，向量带内容哈希批**：没有增删配置键、工具名、参数与事件种类，启动不会失败。schema 版本走到 SQLite 30 → 31 / PG 31 → 32，停在旧版本的库 connect 即被最低版本拒绝门拦下（即上面的截断链规则——报错点名账面版本）。两后端都是纯建表 / 加列、零回填——除了重建库，**也可以**手工补结构并记账：SQLite——`CREATE TABLE IF NOT EXISTS mem_vec_hash (memory_id TEXT PRIMARY KEY REFERENCES memories(id) ON DELETE CASCADE, content_hash TEXT NOT NULL);` 之后 `PRAGMA user_version = 31;`；PG——`ALTER TABLE memory_vectors ADD COLUMN IF NOT EXISTS content_hash TEXT;` 之后 `INSERT INTO schema_migrations (version) VALUES (32);`（两份配方各有一条配方锁用例——锁名已随最低版本门前进换代，现名见上方 2026-12-31 注——PG 那份在独立新库上跑，另在本机的 v31 测试库上实跑过一次：先被拒连，补列记账后新二进制可用；记完账是 {31, 32} 两行，无碍——代码读最大值）。行为变化三处：①重嵌落库改条件写——读行与落库之间该行被改写或删除就不写（此前无条件覆盖，两次内容写交错时先写者迟到的向量可能后落）；②回填（调度器、`lingtai embed`、`POST /api/admin/embed-backfill`）除了补缺行，还重算「带哈希、哈希对不上当前内容」的掉队向量——嵌入失败后内容又变了的行自此自动收敛，回填报告的 `embedded` / `errors` 把它们一并计入（响应形状不变）；③升级前写入的向量行不带哈希，回填不重算它们——升级前就掉队的行要清，或想让全库带上哈希，跑一次 `lingtai embed --force`。升级守卫照旧：旧二进制拒绝更高的账面版本——滚动升级先停旧进程。
- **升级须知——2026-12-22，Webhook 通配订阅按点分界批**：没有增删配置键、工具名、参数与事件种类，启动不会失败，但 Webhook 投递面收窄（破例记档见 [frozen-contracts.zh-CN.md](frozen-contracts.zh-CN.md) 第 22 条）：订阅 `kinds` 里 `prefix.*` 的条目自此只匹配以 `prefix.` 开头的 kind——订阅 `memories.*` 不再收到 `memories2.x` 这类 kind（采集面放行的自定义 kind）；要继续收它，加它的精确条目、加它自己的 `prefix.*`、或把 kinds 清空（订阅全部）。存量订阅不改写；只写精确 kind 或留空 kinds 的订阅不受影响。
- **升级须知——2026-12-22，内容回退后向量随之重算批**：没有增删配置键、工具名、参数与事件种类，启动不会失败。每次回滚（含 Web UI 归档行上的「恢复」与版本链上的「回滚到此版」）多一次嵌入调用（一律重嵌——归档行恢复这类纯状态回退也调；内联等待，与 PATCH 同量级——嵌入端点挂起时回滚应答最长等约 60 秒（`[llm.embedding] timeout_secs`），索引同步与审计事件排在重嵌之前、不受它拖累；没配 embedder 的部署空转）——回滚后的行按还原后的内容参与语义检索。不做数据迁移：升级之前回滚过的行，向量仍停在回退前内容的；升级后回滚重嵌失败（日志 `re-embed after rollback failed`）留下的也是陈旧向量——当时的回填只补没有向量的行，要清它们得跑 `lingtai embed --force` 全库重算；2026-12-23 起回填自己会重算这类行（见上一条升级须知）。
- **升级须知——2026-12-22，采集面保留服务端自有的事件域批**：没有增删配置键、工具名、参数与事件种类，启动不会失败，但有一处通告式收紧生效（破例记档见 [frozen-contracts.zh-CN.md](frozen-contracts.zh-CN.md) 第 21 条）：`POST /api/capture` 的非 transcript `kind` 首个点分段落在服务端自有的事件域里（种类目录的 16 个域）时改答 `400`、零写入——对任何请求者一致，超管也不例外；此前这类行以请求者本人的事件落库，进审计列表、`/api/events`、Webhook 投递与 MCP 订阅通知。只发 `kind="transcript"` 的客户端（CLI 的 `session ingest` / `session flush`、hooks）与发域外自定义 kind 的客户端不受影响。不做数据迁移：升级之前落库的伪造行留在底账里。
- **升级须知——2026-12-19，写面拒绝保留的提案指针批**：没有增删配置键、工具名、参数与事件种类，启动不会失败，但有一处通告式收紧生效（破例记档见 [frozen-contracts.zh-CN.md](frozen-contracts.zh-CN.md) 第 15 条）：`sources` 带保留提案指针（`lt:edit:` / `lt:deprecate:`）的写入由「落库」改为答 `400` / MCP `invalid_params`、零写入——REST save、upsert-by-source 与两形态的 MCP `memory_add`（此前经 save 与 `memory_add` 落 pending，经 upsert-by-source 落 active 或并入既有行）。只有客户端 bug 或伪造尝试才会送这种条目；提案走 `memory_edit` / `memory_deprecate` 或 REST 的提案路由。不做数据迁移：升级之前落库的伪造行留在底账里，批准时仍被拒（422）。
- **升级须知——2026-12-19，写面保留 `lt:` 指针命名空间批**：没有增删配置键、工具名、参数与事件种类，启动不会失败，也不做数据迁移（破例记档见 [frozen-contracts.zh-CN.md](frozen-contracts.zh-CN.md) 第 16 条）。两类请求开始答 `400`：带 `lt:` 条目的写面请求——REST save 与 upsert-by-source；两形态的 MCP `memory_add` 答 `invalid_params`——以及 `source` 空白的 upsert-by-source（``parameter `source` must not be empty``）。只有客户端 bug 或伪造尝试才会送这种请求：`lt:` 命名空间系统专属（capture、dream 各 pass、`propose_*`），提案走 `memory_edit` / `memory_deprecate` 或 REST 的提案路由，`lingtai memory import` 只写 `import:` 键。一处接受的损失：sources 带 `lt:file:` 的存量行（已退役的 `watch` 同步留下的，现已无生产者）不能再按键 upsert——本来就没有东西生产它们。依赖「送 `lt:` 条目」用法的客户端须换键。additive、其余无害：`source_view` 的 memory 条目多一个 `scope` 键；upsert-by-source 的判存探测走静默查询（只是前缀相同的行不再被触）。混版本：旧版 `lingtai local` 网关仍只认提案两族，其余 `lt:` 族会放过工具层、由新 serve 答 `400`，网关把它包成 MCP `internal_error`（`POST /api/memories failed: 400 Bad Request: …`）——条目照样被拒，只是错误码不透明；网关也一并升级。
- **升级须知——2026-12-17，置顶记忆档**：没有增删配置键，启动不会失败。schema 版本走到 SQLite 29 → 30 / PG 30 → 31，停在旧版本的库 connect 即被最低版本拒绝门拦下（即上面的截断链规则——报错点名账面版本）。置顶是纯加列、零回填——除了重建库，**也可以**手工补列并记账：SQLite——`ALTER TABLE memories ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0;` 之后 `PRAGMA user_version = 30;`；PG——`ALTER TABLE memories ADD COLUMN IF NOT EXISTS pinned BOOLEAN NOT NULL DEFAULT FALSE;` 之后 `INSERT INTO schema_migrations (version) VALUES (31);`（两后端配方都在真实旧库上跑过：先被拒连，补列记账后在旧库上新二进制可用、置顶生效，列清单与新库相同）。升级守卫照旧：旧二进制拒绝更高的账面版本——滚动升级先停旧进程。一项动作：已装的 `~/.lingtai/hooks/session-start.sh` 还是旧副本——没有置顶段，置顶记忆不进上下文，重跑 `lingtai install claude-code` 后才有（`lingtai doctor` 会报已装脚本与当前版本不一致）。新旧混用其余无害：新 hook 配旧 serve——`pinned=` 被忽略，客户端二次过滤后置顶段为空、画像取数丢旗标（那边没有置顶行）；新 CLI 配旧 serve——`lingtai memory pinned` 空输出（`--usage` 读数全 0），`lingtai memory pin` 报「服务端没有保存置顶位」并非零退出（`unpin` 退出 0——DTO 缺键读作 false，恰为目标值）。置顶 / 取消都进版本链——回滚能恢复置顶位。
- **升级须知——2026-12-16，交接单团队池批次**：schema 版本走到 SQLite 28 → 29 / PG 29 → 30，停在旧版本的库**connect 即被最低版本拒绝门拦下**（即上面的截断链规则——报错点名账面版本）。SQLite：v29 是 `handoffs` 表重建（`to_user` 去 NOT NULL、尾加 `to_team` 列与索引），没有安全的手工等价改法——重建库并重导内容（先导出，再 `lingtai memory import`，见 [integrations.zh-CN.md](integrations.zh-CN.md) §6）。PG：同样重建，**或**手工补 v30 形态并记账——先 `ALTER TABLE handoffs ALTER COLUMN to_user DROP NOT NULL;` 再 `ALTER TABLE handoffs ADD COLUMN IF NOT EXISTS to_team TEXT;` 再 `CREATE INDEX IF NOT EXISTS idx_handoffs_team ON handoffs(to_team, status);` 最后 `INSERT INTO schema_migrations (version) VALUES (30);`（四句就是二进制自身迁移步的语句，幂等；拒绝门读的是记账行）。
- **升级须知——2026-12-16，压缩边界联动 dream（奥卡姆批 K）**：没有增删配置键，启动不会失败。只有一项动作：已装的 `~/.lingtai/hooks/precompact.sh` 还是旧副本——它不登记压缩，唤醒静默不生效，重跑 `lingtai install claude-code` 后才生效（`lingtai doctor` 会报已装脚本与当前版本不一致）。新旧混用无害：新 hook 配旧 CLI 时，hook 里的登记因不认 `--compact` 旗标而失败，其余照常；新 CLI 配旧 serve 时采集照常落库、只是不唤醒。新 hook 装好后，压缩采集落库后约 13 秒内唤醒 dream（`[dream] schedule_secs` 不大于 60 秒时改由定时轮取走标记，见 [architecture.zh-CN.md](architecture.zh-CN.md) §7.1）。
- **升级须知——2026-12-16，奥卡姆批 H（promote 缺省关、generate 收缩、pull 与 L0 退役）**：一批四处通告式破坏（破例记档见 [frozen-contracts.zh-CN.md](frozen-contracts.zh-CN.md) 第 10 条）。（1）服务端配置仍带 `[gen]` 段的**启动失败**并报段名（``unknown field `gen` ``）——本批之前两份样例配置都带该段，照样例配出来的部署升级前先删掉；客户端的 `client.shared_cache_dir` 键同样加载即失败（删掉该行）。（2）`lingtai pull` 不再是合法子命令（clap 拒绝）——离线共享缓存快照随之退役；Agent 断开 serve 时如实降级（无本地兜底）。（3）`lingtai generate` 只认 `--target agents-md | claude-md`——`cursor-rules` 与 `finetune-data` clap 拒绝；`GET /api/l0` 答路由层 404。（4）`[dream] promote` 缺省翻 `false`——不失败，但依赖缺省的部署升级后不再自动晋升；要保留显式设 `dream.promote = true`。另有一项非配置的动作项：CLAUDE-memory.md 规范文件本批删掉了离线 fallback 条——重跑 `lingtai install claude-code` 让 `~/.claude/CLAUDE.md` 的记忆规范 marker 段收敛到现行文本（`lingtai doctor` 只报 hook 旧副本、不查规范段）。
- **升级须知——2026-12-15，奥卡姆批 D′（install 缺省直连）**：`lingtai install <target>` 给各客户端写的条目从 stdio `lingtai local` 换成直连 `http://<serve>/mcp` 的远程条目。解析到令牌时写的是环境变量引用（`LINGTAI_TOKEN` 须在客户端会话环境可见）；Gemini CLI 的条目不带凭证（其远程形态不展开 headers 里的环境变量——走它的内建 OAuth 或手加静态头）。重跑 install 即把已装客户端迁移到直连条目；要保 stdio 网关形态传 `--gateway`。`lingtai local` 命令本身不变。
- **升级须知——2026-12-15，奥卡姆批 G（MCP 面团队权限）**：本批没有增删配置键、工具名、参数与事件 kind，启动不会失败，但多用户部署的 `/mcp` 直连会话行为变了——普通账号的会话不再只到本人库：按它的角色（ACL 行、团队成员、库的档位——与 REST 面同一套模型）读写团队 / 项目库，`memory_search` 不带 scope 时跨库检索。此前靠旧钳制把团队库挡在直连 Agent 之外的部署，要把这些库设成 `private` 并管好成员名单（private 的项目库只能靠 ACL 行开放）；REST 面与 `lingtai local` 网关一直是这样（[api.zh-CN.md](api.zh-CN.md) §3）。
- **升级须知——2026-12-15，奥卡姆批 F（dream 抽查 pass 退役，改由写入时校验承接）**：删除两个配置键——配置里仍带 `[dream]` 段的 `audit_sample` 或 `[governance]` 段的 `audit_auto_confidence` 的，**启动失败**（TOML 解析被拒，错误指名该键，``unknown field `audit_sample` ``）；升级前先删掉这两行——本批之前两份样例配置的 `audit_sample = 20` 都是生效行，照样例配出来的部署升级都会撞上（`audit_auto_confidence` 在两份里都是注释行）；完整的已移除键清单见 [configuration.zh-CN.md](configuration.zh-CN.md) §16。同批五点行为变化。（1）抽查 pass 不再运行——`/api/stats` 的 dream 段保留 `audit` 键但恒为 `null`，`audit_unverifiable` 一类矛盾不再产生（存量行仍可裁决）。（2）encode 每条候选记忆入库前对照源段原文裁决一次（写入时校验，见 [architecture.zh-CN.md](architecture.zh-CN.md) §7.4）：判相反且给得出更正的候选换成更正正文入库，给不出更正的落 **pending** 人审（在 `/app/review` 可见，批准前不进检索）；每条候选多一次判别调用，encode 阶段的 token 量约为原来的 2.2–3.4 倍——`[dream] audit_on_write = false` 可把两道写入时检查一并关掉。（3）`dream.encode` 事件 payload 新增 additive 四键（`check_checked` / `check_corrected` / `check_pending` / `check_errors`），统计页的提炼管道卡与管道表按三个在役级计数。（4）被处置的候选另在事件 payload 上新增 additive 键——换成更正的行，其 `memories.approved` 带 `check` / `check_reason` / `draft_body`（`draft_body` 是被换掉的草稿正文，已脱敏——webhook 订阅方收到全量 payload）；留审的行，其 `memories.added` 带 `check` / `check_reason`；指标标签 `pass="audit"` 不再产生（由 `pass="check"` 取代）；订阅了 `dream.audit` 的 webhook 不再触发；`monitor.alert` 多一种规则取值 `encode_check_error_ewma`（写入时校验失败率的 EWMA，阈值与编码调用错误率规则共用）。（5）判别模型是思考模型时每次校验更慢、输出 token 更多（读数见 docs/testing.md §2 的批 F 行为门）；带提醒时刻（`trigger_at`）的留审条目批准前不触发。
- **升级须知——2026-12-14，奥卡姆批 E（提案自动审 + 到期提醒）**：本批没有新增或删除配置键，但有四点行为变化。（1）`memory_edit` / `memory_deprecate` 与两条 REST 提案路由在个人库上改走自动审——自动审策略在场时同调用内应用（无鉴权部署缺省注入 min = 0.5——未配判定器时缺省分即达阈，个人库提案同调用落定），调用返回目标行（active / conflict）而非 pending 提案；团队 / 项目库与 procedural 记忆仍需人工审批，版本链回滚照旧可用。（2）`lingtai due` 与 `GET /api/due` 的目录不再限 24h 时间窗——已触发提醒 ack 前一直在列；要显式窗口传 `--due-window-secs` / `window_secs`；`lingtai due` 截断时（hook 截 30 行）段尾出一行报未列出的条数。（3）会话启动 hook 的到期块截 30 行、尾行提示句变了——重跑 `lingtai install claude-code` 刷新已装副本——hook 与 CLAUDE-memory.md 规范两样都变了（`lingtai doctor` 只报 hook 旧副本，不查规范文件）。（4）单次判定允许 4096 个输出 token（原 256，思考模型的判定大多被截断），判定槽位配思考模型时每次带判定的写入会多出几秒——在意的话换非思考模型，或在端点支持时配 `llm.chat.enable_thinking = false`。
- **升级须知——2026-12-14，奥卡姆批 D（Skill 通道取一）**：本批没有删除配置键、启动不会失败，但升级后有五处锐边可见。（1）`lingtai generate --target skill-md` 不再是合法取值——clap 直接拒绝；procedural 记忆改经会话启动 hook 的 Skill 目录 + `memory_get`、规则文件的流程节与显式开启的原生 skills 面到达 Agent（见 [integrations.md](integrations.zh-CN.md) §3.4）。（2）旧版本落盘的 skill 目录（项目级或用户级的 `.claude/skills/lingtai-*`）不再有工具清理，Claude Code 会继续装载它们、内容停在最后一次生成——手工删：`find .claude/skills ~/.claude/skills -maxdepth 1 -type d -name 'lingtai-*' -exec rm -rf {} +`（某一层从未生成过时会打印一行 not-found，无碍）。（3）已安装的 hook 副本（`~/.lingtai/hooks/session-start.sh`）的旧尾行仍写着已退役的工具——升级二进制后重跑 `lingtai install claude-code`（`lingtai doctor` 会报「已装的 hook 脚本 … 与当前版本不一致」）；在那之前 Agent 照旧话去调会得到工具不存在。（4）`[mcp] skills_supply` 缺省改为 `false`——要保留 Claude Code / OpenCode 的原生 MCP skills，显式设 `skills_supply = true`（见 [configuration.md](configuration.zh-CN.md) §14）。（5）输出变化：hook 注入的两个目录块行首形态变了——`lingtai skills` 与 `lingtai due` 的输出不再带 `lingtai-` 前缀，行首就是 `memory_get` / `reminder_ack` 能用的记忆 id；照旧形态解析 hook 输出的脚本要去掉剥前缀的那一步。同批摘除了 MCP 工具 `skill_list` 与 `skill_read`（工具 12 → 10）——缓存了旧工具清单的 MCP 客户端须重连才刷新（已记录的破例见 [frozen-contracts.md](frozen-contracts.zh-CN.md)）。
- **升级须知——2026-12-14 起删除的配置键**（记忆边图谱退役，奥卡姆批 C）：配置里仍带 `[storage.postgres]` 段的 `graph_backend`、`[storage.graph]` 段（含 `neo4j` 子表）或 `[dream.link]` 段的，**启动失败**——TOML 解析被拒，错误指名该键（``unknown field `graph_backend` `` / ``unknown field `graph` `` / ``unknown field `link` ``）。**两份样例配置都带着其中两处生效行**——`[storage.postgres]` 段的 `graph_backend = "relational"`（与 `storage.backend` 取值无关，一样被拒）与 `[dream.link]` 段（`top_n` / `sim_floor`）——照任一份样例配出来的部署升级时都会撞上：升级前两处都删掉。解析在第一个未知字段处就停，只删 `graph_backend` 那一行，下次启动会接着报 ``unknown field `link` ``。同批摘除了 `GET /api/graph` 与 `/app/graph` 页（实体图谱路由不动）——部署目录里若放了 `static/` 覆盖目录（服务端静态资源磁盘优先——源码树路径 → CWD 相对 `static/` → 内嵌表，见 `crates/lingtai-server/src/ui.rs` 的 `read_static`），升级时一并刷新，否则旧的图谱页壳与侧栏入口还会被送出、点进去数据面 404。同批 `/api/system/config` 去掉 `neo4j_password` 密钥位；完整的已移除键清单见 [configuration.zh-CN.md](configuration.zh-CN.md) §16。
- **升级须知——2026-12-13 起删除的配置键**（检索反馈线退役，奥卡姆批 B）：配置里仍带 `[dream.feedback]` 段、`search.exposure_log` 或 `governance.auto_invalidate` 的，**启动失败**——TOML 解析被拒、错误指名键名（残留段报 ``unknown field `feedback` ``）。升级前先删掉这些行；完整的已移除键清单见 [configuration.zh-CN.md](configuration.zh-CN.md) §16。同批另摘除两个 MCP 工具（`session_capture` 与 `memory_feedback`）——缓存了旧工具清单的 MCP 客户端须重连才刷新（已记录的破例见 [frozen-contracts.zh-CN.md](frozen-contracts.zh-CN.md)）。
- **降级守卫**：由更新版本 LingTai 创建的库（记账版本高于本二进制）在 connect 即拒绝、明确报错，版本号绝不向下回写——勿把旧二进制指向新库。
- **客户端 / serve 版本偏差**：wire 上的加键是单向的——旧 serve 会静默丢弃新客户端发来的 `occurred_at` 键，新客户端读旧 serve 则拿到空的 `occurred_at`（而非承诺的 RFC3339 UTC 值）；`POST /api/capture` 的 `compact` 键同理（旧 serve 照常落库、只是不唤醒 dream）；`pinned` 键同款（旧 serve 静默丢弃 PATCH body 里的 `pinned`、忽略列表的 `pinned=` 参数——CLI 按返回 DTO 核对：`lingtai memory pinned` 空输出、`lingtai memory pin` 报「服务端没有保存置顶位」而非谎报成功）。schema 守卫已禁止同库混版本，这里说的只是客户端对远端 serve 的偏差。团队池批起 handoff 行的 `to_user` 可空（池单答 `null`）——把 `to_user` 按非空字符串解码的旧 **typed** 客户端，对含池单的收件箱**整体解码失败**，session-start hook 的交接单段随之静默消失（hook 把 CLI 的报错输出丢弃）。先升 serve，再升客户端（`lingtai local`、MCP direct）。
- **首连引导锁（PG）**：全新库或待引导库上多个实例同时启动时，建扩展 + 迁移在库级 advisory lock 内串行执行（键按库 OID 派生，同实例上它库的首启互不阻塞，与单写者守卫锁是两把锁）。已到当前版本且扩展齐的库不取锁，启动路径不变。等锁窗口缺省 120 秒，耗尽即明确报错并点名持锁会话（`首启引导锁等待超时`）——另一实例正在初始化时稍后重启即可，持锁连接滞留时清掉该会话再重启。残余边界：已到当前版本的库上，DBA 手动 DROP 对象后多实例同时重启触发的自愈重建仍可能撞唯一约束——失败方 fail-closed 退出，重启即收敛。
- **没有 sqlite → PostgreSQL 的迁移工具**（裁定不做）：上述机制只升级同一后端内的 schema 版本——从形态 A 迁到 B 须重新导入内容（先导出，再 `lingtai memory import`，见 [integrations.md](integrations.zh-CN.md) §6），或直接起一个全新 PG 库。

## 5. 凭证、日志与传输安全

### 5.1 URL 里的凭据——按杠杆排序的缓解

浏览器登录手势 = 一次性登录码（`?code=<c>`，#20 签名 URL）：管理员按用户签码（`POST /api/users/<用户名>/login-code`，短时效、一次性、cookie Path 限定），URL 能泄露的只是几分钟（缺省 15）内或首次使用即废的码——不是永续令牌。已退役的 `?token=<t>` 换发（URL 里放永续令牌）曾把明文 token 送进**服务端 access log**（反向代理缺省 `combined` 格式完整记录请求行）与**浏览器历史/书签**；换发后的 redirect 剥参只救地址栏，救不了日志。缓解（按代码流次序）：

1. **进 URL 的是码不是令牌**：换发 URL 只带一次性码；永续令牌永不进 URL（换发下发的 cookie 值 = 码自身的令牌值）。仍在分发 `?token=` 链接的改用签码。
2. **日志不落 query string**：随仓 `environments/cluster/nginx.conf` 显式声明 `log_format`，以 `$uri`（归一化路径）替代 `$request`（完整请求行）——码参数不进 access log（样例受静态测试锁定）。自管反代照抄同款配方——log_format 中不得出现 `$request`/`$args`。
3. **凭证不走 URL**：配置 `[auth.ldap]` 后人类走 `/login` 表单或 CLI `lingtai login`（密码在 POST body / 隐藏读，永不进 URL）。
4. **压缩暴露窗口**：短寿命 login token（机制见 §3.6）。

另有两项低危观察项已记档。**login CSRF**：`?code=` 换发对任意页面的 GET 都生效、不带任何 anti-CSRF 状态，攻击者可以用自己的码构造灵台 URL，令受害者以攻击者身份登录——受害者之后写入的内容落在攻击者可见的 scope。前提是受害者打开攻击者构造的 URL，面窄；人类改走 `/login` 表单后此面继续萎缩（码的短时效同时收窄重放窗）。**恒时小缝**：token 解析先查 bootstrap 静态表、命中即返回不再查 users 表，响应时序可区分呈递的是 bootstrap token 还是用户 token。「token 属哪个源」未评为高价值秘密，故未加垫齐用的查表。

### 5.2 无鉴权启动警告

未配置 `auth_token` **且** bind 非回环（缺省 `0.0.0.0:8420` 即命中）时启动打一行 warn 指路 `[server] auth_token`——无鉴权亮全网卡就该有提示。配 `[server] auth_token` 或改回环监听即静默——判定只看这一个键与 bind 地址（单配 `[auth.ldap]` 块走不到这里——启动已先行报错，§3.6）；已鉴权形态恒不警。

### 5.3 cookie Secure 标记

TLS 终结在反代的部署设 `[server] cookie_secure = true`——登录 cookie（`?code=` 换发与 `/login` 表单两流）追加 `Secure`（仅经 HTTPS 发送）。纯 HTTP 勿开（浏览器拒收 Secure cookie，登录失效）。键参考见 [configuration.md](configuration.zh-CN.md) §1。

### 5.4 DSN 安全

日志/错误链全程 `redact_dsn`；`strip_dsn_password` 用于展示。

### 5.5 静态加密（边界落在部署层）

自托管同类（开源 mem0/Zep）同样不内置应用层列加密——安全边界下放部署层，云 KMS 属托管 SaaS 形态。灵台停在部署层的结构性理由：**检索语料即秘密**。transcripts/memory 正文恰是 BM25 与向量索引必须直视的内容，加密列无法参与任一索引；凭证已 sha256 哈希，不落明文。SQLCipher 形态的整库加密又只覆盖 SQLite、无 PG 等价物，破双后端等价铁则。配方：宿主开全盘/卷加密（FileVault/LUKS/云卷加密按环境取）+ 收紧 `data_dir` 文件系统权限；传输面 TLS 仍归反向代理（§7.1）。

### 5.6 doctor

`lingtai doctor` 探测 serve 健康——两项检查打成表行：REST `/api/index` 与 MCP `/mcp` initialize 握手；黑洞地址 5s 超时判 FAIL 不挂起；失败退出码非零。表格后的显示行不参与 FAIL：存储后端、鉴权探测（三态），以及（2026-12-29 起）存量自检——REST 可达时调一次 `GET /api/admin/integrity`（配了 token 就带上；信任态 / 无鉴权部署没有 token 也发，端点在那里本就开放），打「存量自检：回到待审的已应用提案 N 条」（N > 0 追加「在审核队列把它们归档」；服务端答 `truncated: true` 时再追加「这个数是下界」）；401 / 403 / 404（旧服务端）/ 超时（这一请求 15 秒）→ 这一行静默不打；REST 不可达 → 不发。

### 5.7 Host 校验（rmcp 3.x DNS rebinding 防护——serve 缺省关闭）

rmcp 3.12 升级起，streamable-http MCP 入口缺省校验请求 **Host** 头（DNS rebinding 防护）：仅放行 `localhost` / `127.0.0.1` / `::1`，其余 Host 一律 403 拒绝。灵台 serve 在装配面**显式关闭该防护**（`StreamableHttpServerConfig::disable_allowed_hosts()`）——零漂移裁定：serve 绑 `0.0.0.0`，合法流量经反向代理与容器网/局域网到达、Host 是非 loopback 名，升级前行为与 Host 无关；防护缺省开启会静默打断这些部署。

需要更紧姿态的部署（serve 暴露面上每个合法客户端都命中 loopback 或可枚举 Host 名）可在代码面重新启用——`StreamableHttpServerConfig` 的 `allowed_hosts`（刻意不设 config 键；wire 不可见，仅装配面）。注意与 §7.2 的交互：OAuth `issuer` 推导本就要求代理透传真实 Host——无论本防护开关与否，透传要求不变。

### 5.8 `/metrics`

`GET /metrics`（Prometheus 文本格式）**缺省开启**；`[server] metrics_enabled = false` 后回 404。鉴权开启时与 `/api/*` 同款挑战——抓取须带凭据（如 `Authorization: Bearer <token>`），否则 401；鉴权关闭时无凭据即可读。计数是进程内状态、重启清零：形态 C 下每个 api 副本各计各的，须逐实例抓取（不要经 nginx 轮询入口抓）再在 Prometheus 侧聚合。指标族见 [api.md](api.zh-CN.md) §1.7。

## 6. export、残留清理与 per-user GDPR/离职

### 6.1 export——Markdown 逃生舱

`lingtai memory export` 把整层记忆全 status 导出为目录树（没有 `--scope` / `--status` 过滤旗标），且**仅支持 SQLite**：直读 `<data_dir>/lingtai.db`，指向 PG 形态的 `data_dir` 会直接报错。PG 部署改走 REST 面：超管 `GET /api/export`（双后端可用，可选 `?scope=` 过滤，单文件 Markdown 下载）或 per-user 导出（§6.3）。`--with-transcripts` 选择追加 T0 原文：`--transcript-max-chars` 缺省 24000（沿 dream 24k 惯例），0 表示不截断；截断行标 `truncated`/`chars_total`，不静默截断。`--owner <u>` 把导出过滤为该用户的 `personal:<u>` 全 status 记忆 + owner=u transcripts——与 REST 导出端点同款投影 DAO；本地直读的授权就是文件系统权限。目录树只映射 `personal:<u>` → `personal/<u>/memories/<id>.md` 与 `team:<t>` → `team/<t>/…`；`project:*` 等其余 scope 形态只打一行 warn 即跳过——REST 单文件导出不经这层映射。UI 侧超管 `/app/export` 页走 `GET /api/export` 单文件下载（逐条语义与 CLI 同源复用）。

### 6.2 残留清理

`cleanup-tmp.sh` 残留清理工具已于 2026-12-02 按解冻裁定 D2 随归档面全删——残留清理现仅存于 git 历史。

**裸 hook 行墓碑化（一次性，2026-12-31）**：2026-12-13 之前的会话结束 hook 采集的 transcripts 行带客户端原始会话 UUID、正文是未脱敏整文件（审计 R2 的「裸会话 id 行」；hook 此后改走适配器路径，恒切段为 `<key>-wNNN`）。`lingtai session purge-legacy-hook-rows` 把它们找出来——谓词 =「session_id 不以 `-w` + 恰三位数字结尾」，不会误伤段行（ingest 切段层无条件加该尾、docs 通道同；UUID 十六进制字母表不含 `w`）——并经记忆门面墓碑化，段向量行与索引文档随行清理。**先停 serve**：命令开完整门面（tantivy 写锁独占；serve 在跑时本命令快速失败；PG 单写者守卫同样互斥）。缺省干跑（列 id/owner/machine/session_id/at/content_len 与计数，零写入）；核对后带 `--apply` 重跑落墓碑。幂等——墓碑行离开读面，重跑恒报 0。行与元数据留驻库中（tombstone 语义；`lt:t:` 指针消费面读占位）。

### 6.3 per-user GDPR / 离职 runbook

per-user 面 = `GET /api/users/{u}/export`（超管或本人；jsonl|md）+ `POST /api/users/{u}/purge`（仅超管；body `{"scope":"memories"|"full"}`，缺省 memories）；CLI `lingtai memory export --owner <u>` 是导出的 sqlite 本地直读对齐面。建议顺序：

1. **先 export**（Art.20 可携带权——删除前先归档导出件）：`?format=jsonl` 机器可读全字段形态、`md` 人类可读形态；bundle 覆盖全 status——pending/conflict/archived 含。
2. **后 purge**：`memories` 档 = `personal:<u>` 子树（记忆 + 版本链 + 向量 + 触碰边 + personal 实体图谱）；`full` 档加 transcripts（owner=u）+ handoffs（from/to）。共享 project/team 资产按设计不删；events 审计流只做匿名化（把 `actor`、白名单 payload 的 `username` 键与操作者行内嵌 `$.actor` 改写为 `human:purged:<sha8>`，内嵌 `$.reason` 键——与幸存版本链非 NULL 的 `reason` 列——替换为 `"purged"`；architecture.zh-CN.md §8.3）、purge 不删任何事件行——唯一会删 events 的是独立的 `[events_retention]` 白名单（§8，缺省对已退役的 `memory.exposed` 开 30 天——检索不再写该事件，缺省项只为排空存量）。幂等——重跑答全 0 计数 + 再落一条 tombstone。
3. **离职终态** = purge **再** 既有 `DELETE /api/users/{u}`（DELETE 级联 user_tokens/scope_acl；只 purge 不删号 = 账号行保留的「重置」语义）。
4. **tombstone 查证**：每次 purge 在同事务落一条 `user.purged` 事件行（actor = 操作超管；payload = scope + 十一键 counts + `username_purged` = `human:purged:<sha8>`）——合规用的处理记录；双后端查 events 表即得，如 `sqlite3 data/lingtai.db "select at, actor, payload from events where kind='user.purged'"`（PG：events 表同谓词）。
5. **索引补偿指引**：DB 提交是事实源。serve 日志出现 purge 索引清理 warn（tantivy）时，用原命中关键词做 search 探针——残留文档由下次 serve 重启清除（启动时按 memories 表全量重建 tantivy 索引——落盘索引是不刷盘的可重建缓存，见 architecture §2.4）；pg_search 部署无须动作（BM25 行内联表行、随 DELETE 同死）。AGE/Neo4j 图引擎形态下另有一条：purge 对 `memory_edges`/entities 的原生 DELETE 不经过边镜像写钩子，镜像侧行可能残留。REST 面自愈（节点元数据从 memories/entities 表实时装配，端点剔除源行已缺席的行）；DB 级镜像残留须重建——现成补偿口是 `rebuild_graph`，AGE 与 Neo4j 均在 serve 启动时全量执行，重启即收敛。

## 7. 扩容与外露形态

### 7.1 形态 C——集群（角色拆分；读/并发扩容）

「无状态 api 副本 × N + 单例 worker」范式（业界同构：GitLab web+Sidekiq / Mastodon / Django+Celery），落在形态 B 的 PG 三件套之上——共享 PG 恒为唯一事实源，后台调度任务统一由唯一 worker 承载。角色键 `[server] role`（`all` / `api` / `worker`，缺省 `all`；`LINGTAI_ROLE` env 按容器覆盖 toml——env > toml，同镜像同配置的唯一分叉点；未知值启动明确报错）：

| role | HTTP 面（REST/MCP/UI/auth） | 守卫（advisory lock） | 后台调度器——共九个：dream / ingest / webhook 投递 / transcripts 保留 / 到期触发扫描 / backup / monitor / events 保留 / 嵌入回填 |
|---|---|---|---|
| `all`（缺省） | ✅ | ✅ 拿不到 fail-fast | ✅ |
| `api` | ✅ | ❌ 不取锁不占守卫连接 | ❌ 不 spawn |
| `worker` | ✅ | ✅ 同 all | ✅ 同 all |

`all` 与 `worker` 当前行为等价——双名是语义自文档（单机 vs 集群调度器持有者）；worker 保留 HTTP 面（doctor 零改动可探任何角色；LB 只把 api 服务指进 upstream，worker 短暂接流亦无害——它本就是全功能实例）。守卫互斥在集群角色下的语义是**「一库一调度器持有者」**（见 §3.3）：`role=api` 副本走无守卫连接路径（不持锁、不占守卫连接），可与持锁 worker 并存；同库第二个 `worker`/`all` 实例照旧 fail-fast（§3.3）。启动校验（fail-fast）：集群角色仅支持 PG——`api`/`worker` + `backend=sqlite` 拒绝（sqlite 文件多进程共享会锁竞争）；`api` + `bm25_backend="tantivy"` 拒绝、报错文案指路 pg_search——**tantivy 逃生舱（托管 PG 场景）无读扩容能力**（worker 用 tantivy 合法：单例本地索引即现行为）。

参考栈交付于 `environments/cluster/`（docker-compose，与测试容器环境同风格）：

```
nginx（:8420 对外；轮询 upstream 两 api 服务，无粘性——token 无会话状态）
 ├─ lingtai-api ×2（副本数可调）  LINGTAI_ROLE=api     匿名卷 /data 兜底（api 不跑备份循环）
 └─ lingtai-worker ×1            LINGTAI_ROLE=worker  restart: always；worker-snapshots 快照卷（backup 专属
                                                                  worker，api 零快照竞争）+ 多 Agent 采集源路径按需
                                                                  挂载（ingest adapters 读会话文件，源须进 worker）
db（lingtai-pg17-all——与测试矩阵同镜像：PG17 + pg_search + AGE + vector，
   由 environments/pg17-all/ 本地构建）
```

部署裁定：

- **worker 恒 1 副本**：双 worker 会 fail-fast 重启循环（重启风暴）——不是 HA 手段。worker 可用性 = `restart: always` + api 面独立存活（worker 挂掉调度停但 api 副本继续服务读/在线写，dream 产物等 worker 拉起；起停 / doctor / 冒烟三步与滚动升级命令见 `environments/cluster/README.md`）。
- **PG 连接预算**：N × api `max_pool` + worker `max_pool` ≤ PG `max_connections`——守卫连接是 worker `max_pool` 里的一条，不额外占；按副本数在 server.toml 调整。
- **滚动升级顺序**：先 api 逐个，worker 最后（dream 轮中断可接受——水位键下次续跑）。
- **限流按进程计**：`rate_limit_per_min` / `rate_limit_anon_per_min`（§7.2）背后的固定窗计数是进程内状态——每个 api 副本各计各的窗，有效配额约为配置值的 N 倍；分布式限流为递延项（全局上限交给反向代理）。
- **匿名限流在反代之后**：per-IP 窗的键取连接到达的地址——经 nginx 时所有客户端看到的都是 nginx 容器那一个地址。随栈的 `environments/cluster/nginx.conf` 追加 `X-Forwarded-For`；把 nginx 连到 api 副本的那个网段写进 `[server] trusted_proxies`，各客户端才有各自的窗（`docker network inspect <project>_default -f '{{(index .IPAM.Config 0).Subnet}}'`；compose 项目名缺省取目录名 `cluster`）。只写这一个网段——放宽成全部内网段时，内网客户端会落进受信集合，它自填的转发条目就会被采信。nginx 前面还有别的代理层时，每层的地址也要列入：漏列的那一层会成为键，经它来的客户端共用一个窗。键参考见 [configuration.md](configuration.zh-CN.md) §1。
- **登录限流在反代之后**：失败登录限流的地址维度（[configuration.md](configuration.zh-CN.md) §2.1）取同一条客户端地址规则——不配 `trusted_proxies` 时所有客户端共用反代那一个窗（缺省的 15 分钟 30 次错口令就成了一个 nginx 后面整个办公室的额度），其计数同样适用上面的按进程计。
- **webhook 投递只在 worker 上跑**：订阅（`POST /api/webhooks`，超管）存在数据库里，但投递循环是后台调度器——接收端须对 worker 可达，而不是对 api 副本可达。配方：[recipes/handoff-im-webhook.md](recipes/handoff-im-webhook.md)（webhook 事件 → 飞书/Slack IM 卡片转发）。到期提醒：[recipes/due-reminder-webhook.md](recipes/due-reminder-webhook.md)（webhook `memory.due` → 无头 Agent 处理并 ack）。
- **压缩唤醒跨角色**：api 副本收采集并写 `wk:dream` 标记，worker 的 dream 循环约 13 秒内取走并开一轮（唤醒轮至多每分钟一轮，见 [architecture.zh-CN.md](architecture.zh-CN.md) §7.1）。worker 不在时标记留在库里，它回来后的首轮定时轮取走。滚动升级期间新旧 api 副本并存无害：旧 worker 不读标记——worker 升级后的首轮定时轮取走。
- **成员接入零变化**：`server_url` 指 nginx 地址，install 写的直连条目带该地址，`lingtai local` 网关照旧（见 [integrations.md](integrations.zh-CN.md)）。
- nginx 加固注记：MCP streamable-http 长连接（SSE）如遇 60s 空闲断（nginx 缺省 `proxy_read_timeout` 60s），按需设 `proxy_read_timeout`；随仓 `environments/cluster/nginx.conf` 另带 access log 配方（query string 不落日志——见 §5.1）。
- **实机冒烟（2026-12-10——该栈首次真实启动）**：classic builder `docker build`，空库上 `docker compose up -d`。经 nginx 入口 `lingtai doctor` 通过（REST + MCP 握手，存储后端 `postgres`）；两个 api 容器日志零调度行；守卫 advisory lock 只由 worker 持有（`pg_locks` 恰一名持有者，地址即 worker）；对同库再起一个 worker 被守卫报错明确 fail-fast；停掉一台 api 期间 40/40 请求成功、最慢 2.0s（随仓 `proxy_connect_timeout 2s`——修复前，停掉容器的 IP 被回收致 connect 黑洞，10 次探测请求有 2 次在客户端超时）。这次启动共修四处，各有守卫测试锁定（`crates/lingtai-server/src/config/tests.rs`）：镜像没有 `CMD`（compose 不写 `command`，容器起的是裸 CLI，打印 help 后进重启循环）；Dockerfile 用了 BuildKit 专用语法（`RUN --mount`），参考机的 docker CLI 没有 buildx 组件、构不出来；db 服务的 `paradedb/paradedb:latest` 已漂到 PostgreSQL 19 镜像，其入口脚本拒收挂在 `/var/lib/postgresql/data` 的卷；nginx 没有连接超时。
- **首启竞态根治后的冒烟（2026-12-11）**：生产样例 `deploy/compose` 的库（`lingtai-pg17-all`，全新——无扩展、无版本账）+ 宿主上的 serve 进程，api ×3 + worker ×1 同时首连。四个实例全部存活（`/api/index` 均 200），日志无「扩展不可用」与唯一约束冲突；版本账恰一行，`pg_search` 与 `vector` 在场；守卫键 `0x4c494e4754410014` 恰一名持有者（worker），引导键零行、不残留；稳态后再起一个 api 正常起来。**巡检注记**：`pg_locks` 里的 advisory 行不止 lingtai 的——pg_search 的后台 worker 自己持一把 `0x7064627377656570`（ASCII `pdbsweep`），按键过滤后再数持有者，别数 advisory 总行数。同日整栈容器形态也重跑了一遍（`environments/cluster/`，全新卷起栈）：api ×2 + worker 同时面对全新库，三容器零重启、日志无竞态报错（修复前该场景输家报「扩展不可用」退出一次）；api 日志零调度行，守卫锁恰一行且持有者是 worker；对同库再起一个 worker 被单写者守卫明确拒绝（报错指名持锁会话 pid 与地址）；经 nginx 入口 `lingtai doctor` 通过；停掉一台 api 后 10/10 请求仍 200。
- **该栈的已知行为**：(1) 全新库上三个 lingtai 容器并发建 `vector` / `pg_search` 扩展、输家报「扩展不可用」退出一次——**2026-12-11 已根治**：首连引导（建扩展 / 迁移 / 自愈）在待引导库上由库级 advisory lock 串行化（§4.3 首连引导锁）。回归用例 `pg_concurrent_first_connects_on_fresh_database_all_succeed`（修复前 8 方并发 7 方失败，实为 `pg_namespace_nspname_index` 唯一约束冲突）。(2) 开源 nginx 在启动时解析 upstream 主机名：nginx 重启时若某台 api 容器不在，会报 `host not found in upstream` 进重启循环，直到该 api 回来——compose 现已让 nginx 等两台 api 健康检查通过再启动，但守护进程层面的重启顺序（宿主重启）仍可能撞上，会自愈。

### 7.2 形态 D——远程托管 MCP（OAuth 授权层）

把 `/mcp` 暴露给信任边界外的 MCP client（其他机器上的 agent 经不可信网络直连——install 缺省即直连形态）。叠在形态 B/C 之上——启用配方是三段配置齐备：

- `[server] auth_token`——前提：鉴权须开启（鉴权关闭 + `[auth.oauth]` 在场启动报错）；
- `[auth.ldap]`——表单登录，浏览器流的完整支持面。bootstrap-token-only 部署无表单，登录态建立走一次性登录码：先经用户管理端点给 bootstrap 管理员签码（用户名 `default`），浏览器以 `?code=<码>` 命中任意页即换出登录 cookie（表单 UX 仍限 LDAP 形态）；
- `[auth.oauth]`——键表见 [configuration.md](configuration.zh-CN.md) §2.2；整段缺席 = 全部 OAuth 面 404 零漂移。

MCP client 接入（Claude Code 直连形态）走 [architecture.md](architecture.zh-CN.md) §4.5 的七步流：client 发现（无凭证 /mcp → 401 挑战头 → protected-resource 元数据 → AS 元数据）→ 动态注册 → 浏览器授权（同意页是 `/app` 静态工作台的一页，浏览器须启用 JavaScript）→ token → `Bearer <JWT>` 连 /mcp。

**超管授权 = 超管权限 client**（同意页对管理员身份带警示横幅）——最小权限实践：为 MCP 用途建专用普通账号则 client 权限受限，其 /mcp 直连则按该账号的角色授权（[architecture.md](architecture.zh-CN.md) §4.4）——没有 ACL 行也不是团队成员时，它只能写自己的 `personal:<账号>`，但档位不是 private 的 team/project 库它仍然读得到；要把某个库挡在外面，就把该库设成 private 并管好成员名单——项目库则管好 ACL 行（JWT 过 REST 完整 ACL 不受影响）。

**refresh token**：token 端点第二 grant 分支 `refresh_token`（RFC 6749 §6；AS 元数据 `grant_types` 同时宣告 `authorization_code` 与 `refresh_token`）。授权码响应附带 `refresh_token`（服务端持久化，固定 30 天 TTL）；刷新 rotate-on-use——发新时原子取走旧记录，防重放，同一枚 refresh 被并发使用时恰有一个成功；记录以 token 的 SHA-256 为键，库转储里没有可用凭证。改键之前签发的记录照常可用：首次刷新时按旧版明文键找到并取走，新记录落在哈希键下，不需要重新授权——并做 client 绑定校验。60 分钟 access token 到期后，MCP client 可用 refresh token 续期，不必重走浏览器授权流。账号撤销也在刷新处落到 OAuth 客户端：账号被禁用或删除后刷新被拒（400 `invalid_grant`，token 焚毁），续签 token 的 `super` 跟随账号当前角色；已签发的 access token 到自身过期为止仍有效，`reset-token` 不触碰 OAuth refresh 记录（要切断客户端请禁用账号）。

反代注意：`issuer` 从请求 **Host** 头推导——反代须透传 Host（不支持 `X-Forwarded-Host`，现行版本按真实 Host 配置反代）。scheme 是固定的 `http` 字面量：`issuer` 与元数据里宣告的各端点 URL 都是 `http://<Host>`，不读 `X-Forwarded-Proto`，也没有配置键可覆盖（`[auth.oauth]` 只有 `signing_key` / `token_ttl_secs`）——TLS 在反代终结的部署，AS 元数据里拿到的仍是 `http://` URL。**匿名注册限流边界**：`POST /oauth/register` 开放无认证（RFC 7591）。匿名限流已有但缺省关闭、且仅在鉴权开启时挂载：设 `[server] rate_limit_anon_per_min > 0` 后按 peer IP 对程序化前缀 `/api` / `/mcp` / `/oauth` / `/.well-known` 上的无凭据请求计数（机制见 [configuration.md](configuration.zh-CN.md) §1.2）；缺省 `0` 时无凭据请求完全不计数，per-token 限流 `rate_limit_per_min` 也看不到它们。peer IP 取的是 TCP 对端地址——不读 `X-Forwarded-For` / `X-Real-IP`——反代之后全部匿名客户端共用代理那一个窗。公网暴露形态仍应在反代配 `limit_req` 限制注册面（灵台定位内网信任期）。

## 8. Transcripts 保留运维

原始会话层自动过期**默认启用**（`[transcripts] retention_days = 30`；业界对齐——Claude Code 本地 `cleanupPeriodDays` 30/云端 30）。运维要点：

1. **需要活得比保留期长的内容**走 `lingtai memory export --with-transcripts`/per-user export（逃生舱；CLI 形态缺省只导记忆层、带该旗标才追加转录原文 T0；PG 形态下 CLI 形式不适用——用 `GET /api/export?with_transcripts=1` 或 per-user 导出，见 §6.1；且其目录树只覆盖 `personal:` / `team:` 两类 scope）——过期行留元数据与指针链占位但内容不可恢复。
2. 调度器首轮清理前会以 `warn` 打存量计数（旧库命运可见——先看日志再判断是否丢数据）。
3. 两档豁免全自动（active `lt:t:` 引用、dream 未提炼行），无需运维介入；2026-12-20 起被引用豁免按属主绑定（引用行须在转录属主自己的 `personal:` scope 族——信任态 owner `default` 对应 `personal:<[dream] default_user>`），他人库里的引用不再让转录免清。**升级提示**：改过 `[dream] default_user` 的部署、或带存量跨属主 `lt:t:` 引用行的部署，升级后首轮清理会清掉此前被豁免的过期转录（不可逆）——先导出（`lingtai memory export --with-transcripts`；PG 形态用 `GET /api/export?with_transcripts=1` 或 per-user 导出）。首轮的 `pending = n` 预警不区分绑定收紧新增的那部分，且清理在同一轮紧随预警开始。
4. 要恢复旧的永续行为设 `retention_days = 0`（调度器完全不 spawn）。
5. 清理可观测面 = `transcripts.purged` 事件（payload：purged/retention_days/batch）。
6. per-user `full` 档抹除（§6.3）仍物理删 transcripts（含 tombstone 行）——两机制正交。

**events 分级保留**是与之并列的另一条循环（`[events_retention]`）：缺省开启，每 86400 秒一轮（钳 ≥600），白名单制——缺省仅 `"memory.exposed" = 30`（已退役的检索曝光种类——检索不再写入，缺省项只为把库里存量排空：升级后约 30 天内清完；自定义过 `retire_days` 的部署整表替换了缺省表，存量不会被自动清）；未列入白名单的 kind（含 `user.purged`、`transcripts.purged` 等审计类）永久保留，列入但天数为 0 的 kind 也不清。本轮实际删了行的每个 kind 各落一条 `events.pruned` 事件（actor `retention`；payload 为 kind / deleted / before / retire_days）。对象、节奏与开关都独立于 transcripts 保留（`enabled = false` 即停）；键表见 [configuration.md](configuration.zh-CN.md)。

## 9. 边界与待人工验收

**待人工验收**（需真实环境；本清单为权威完整面，README 验收速览链接至此）：

- 多机会话底账采集（session-end hook 与 serve `[ingest]` 调度器在真实多机环境下同步跑通一次）；
- Claude Code 全链路（SessionEnd→transcripts→dream→review→generate + PreCompact 三项；压缩边界登记与 dream 唤醒由行为门覆盖，见 [testing.md](testing.zh-CN.md)）；
- 真实 PG 服务器部署（含 pg_search 三形态之一 + pg_dump 备份恢复演练——恢复目标库须具备 pg_search + preload）；
- 集群 compose 实机冒烟——**2026-12-10 已完成**（结论与两个已知行为见 §7.1）。真栈上尚未演练的：跨镜像版本的滚动升级；
- 多用户三角色走查；
- 真企业 LDAP/AD 接入：三面真跑通一次登录——REST `POST /api/auth/login`、`/login` 网页表单、CLI `lingtai login`（容器矩阵只覆盖 osixia/openldap——明文、不常驻的测试夹具，不是生产参考；组映射/SCIM/OIDC 为已记档非目标）；
- 内网 vLLM/Embedding/Reranker 实探（reranker 形状探测定 `format` 取值——tei/cohere 双形态在管，其余形状仍不进管线）；
- LOCOMO/LongMemEval 真基线实跑（转换命令链见 [testing.md](testing.zh-CN.md) eval 外部基准节）；
- 多 Agent 采集实机矩阵（已具 fixture 的 adapter 待真机验证——见 [integrations.md](integrations.zh-CN.md)）。
