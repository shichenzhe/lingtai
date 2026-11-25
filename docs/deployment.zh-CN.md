# 部署与运维（deployment）

中文 | [English](deployment.md)

> **定位**：本文件是 LingTai 存储运维与部署形态的权威文档——备份与灾备、PG 三件套部署、图引擎适配层、PG 单写者守卫、DSN 安全与 doctor、export/清理运维面，以及单机/团队两种部署形态与待人工验收清单。配置键参考见 [configuration.md](configuration.md)；测试容器环境见 [testing.md](testing.md)。

## 1. 备份与灾备

- **备份**：`[backup] strategy="snapshot" interval_secs=300 keep=24`——SQLite 文件快照滚动保留；PG 走 `pg_dump -Fc`（密码经 **PGPASSWORD env** 不进 argv；pg_dump 路径可经 PG_DUMP_BIN 覆盖；缺失启动 warn）。快照两后端同走**临时名 + rename 原子写**（强退/断电至多留 `.tmp` 残留——正式名要么完整要么不在）。**pg_search 形态灾备**：dump 产物内嵌 bm25 索引 DDL 与扩展项——恢复目标库必须具备 pg_search ≥ 0.25 + `shared_preload_libraries='pg_search'`（否则 restore 建索引处硬失败，正确拦下"恢复到跑不了 BM25 的库"）；paradedb 镜像全新库 restore 的 `schema "paradedb" already exists` 为已知良性 ignore。恢复链路有验收冒烟（accept-m3 段 B：dump → 全新库 restore → connect → bm25 命中；脚本体系见 [testing.md](testing.md)）。

## 2. PostgreSQL 三件套部署

- **PG 三件套部署**：三形态——paradedb 官方镜像（自带 pg_search+pgvector+preload）/ 既有 PG 装 deb/rpm/pkg（PG15+，`shared_preload_libraries='pg_search'` 必需）/ 托管 PG 无法 preload → `bm25_backend="tantivy"` 逃生舱。connect 教义：`CREATE EXTENSION IF NOT EXISTS pg_search` + extversion ≥ 0.25 代际门（R-M16-6）+ v9 索引自愈。部署形态全景见本文 §7；团队模板 `config.server.example.toml` 的键位说明见 [configuration.md](configuration.md)。

最小 PG 配置（dsn 缺失 / 连不上启动**明确报错，绝不回退 sqlite**）：

```toml
[storage]
backend = "postgres"
data_dir = "./data"            # pg_search 模式下仅承载快照目录

[storage.postgres]
dsn = "postgresql://user:pass@host:5432/lingtai"
max_pool = 8                   # bm25_backend 缺省 pg_search；"tantivy" = 显式逃生舱
```

## 3. 图引擎适配层（GraphBackend）

- **图引擎适配层**：`GraphBackend` 独立 trait（`graph_neighborhood` / `sync_edges` / `rebuild_graph` 三法）三实现——**RelationalGraph**（递归 CTE，双后端通用，缺省零漂移）、**AgeGraph**（Apache AGE openCypher，PG 同库同事务强一致镜像；openCypher 无参数绑定——字符串值经 `cypher_escape` 转义拼接，seed id 走白名单）、**Neo4jGraph**（neo4rs bolt 原生 `$param` 绑定——注入结构性闭死；跨服务**最终一致**：边写经 `EdgeMirrorHook` 追写镜像，失败 warn + 计数不回滚，启动 rebuild 全量收敛；hops 钳 1..=2 白名单两条字面语句分派）。**memory_edges 表恒为事实源**：图引擎只作查询面镜像，节点元数据实时自 memories 表装配；检索融合路径零触碰。**图/存储后端解耦**：权威键 `[storage.graph] graph_backend`（未设回落 `[storage.postgres] graph_backend`），`"neo4j"` 与存储正交（sqlite/PG + Neo4j 均合法；sqlite+age 启动拒绝——同库同事务前提），`[storage.graph.neo4j] {uri,user,password}` 三键必填。三实现同数据同查询集合一致由真容器用例锁定（容器矩阵见 [testing.md](testing.md)）。

## 4. PG 单写者守卫

- **PG 单写者守卫**：PG 形态 connect 成功 = 已取 session advisory lock（专用守卫连接长持）；同库第二实例启动 fail-fast 明确报错——「一库一 serve」由机器级互斥强制（守卫恒占 max_pool 1 条）。**周期探活**：serve 启动 spawn 周期任务（缺省 30s，`guard_probe_secs` 可配，0 = 关闭）经守卫连接自检 `pg_locks` 锁持有（既探活又验锁在，探针 10s 超时封顶），失联/失锁/超时 → `error!` + `exit(1)` fail-closed（宁可停服不可双写）；成功静默零日志。部署注记：勿对 lingtai 角色开 `idle_session_timeout`（静默掐守卫 = split-brain 窗口）。SQLite 形态零触碰（tantivy 文件锁）。

## 5. DSN 安全与 doctor

- **DSN 安全**：日志/错误链全程 `redact_dsn`；`strip_dsn_password` 用于展示。
- **doctor**：探测 serve 健康（连通/索引/鉴权三态行；黑洞地址 5s 超时判 FAIL 不挂起）。

## 6. export 与残留清理

- **export**：Markdown 逃生舱（按 scope/status 导出记忆层；`--with-transcripts` opt-in 追加 T0 原文——`--transcript-max-chars` 缺省 24000 沿 dream 24k 口径、0 不截断，截断行标 `truncated`/`chars_total` 不静默；本地直读 = 文件系统权限即授权）。UI 侧 `/ui/export` 页 + `/ui/export/download` 单文件下载（逐条口径与 CLI 同源复用）。
- **cleanup-tmp.sh**（已归档 `scripts/archive/`，R-SCRPT-2）：残留清理（dry-run 缺省；`--yes <path>` + `--count N` 锁 + 24h 年龄保护）。

## 7. 部署形态

**形态 A 单机**：`lingtai serve`（sqlite）+ Claude Code hooks 指本机（接入物见 [integrations.md](integrations.md)）；`lingtai local` 8421 网关可选。

**形态 B 团队**：服务器 PG 三件套（事实表 + pgvector + pg_search——paradedb 镜像 / deb+rpm+pkg + preload / 托管 PG 走 tantivy 逃生舱，见本文 §2），`config.server.example.toml` 模板；成员配 `~/.lingtai/config.toml`（server_url+token）+ watch 同步（见 [integrations.md](integrations.md)）；管理员用 UI 审核/ACL。同一 PG 库只跑一个 serve 实例（session advisory lock 启动强制，第二实例明确报错退出——见本文 §4 单写者守卫）。多团队 runbook 按序：建号 → 成员持本人 token 走 local 网关 → 开门禁（`[governance] require_approval`）→ 落 ACL → project-team 映射。

## 8. 待人工验收清单

**待人工验收**（需真实环境；本清单为权威完整面，README 验收速览链接至此）：

- 双机 watch 同步；
- Claude Code 全链路（SessionEnd→transcripts→dream→review→gen + PreCompact 三项）；
- 真实 PG 服务器部署（含 pg_search 三形态之一 + pg_dump 备份恢复演练——恢复目标库须具备 pg_search + preload）；
- 多用户三角色走查；
- 内网 vLLM/Embedding/Reranker 实探（reranker 形状探测定 `format` 取值——tei/cohere 双形态在管，其余形状仍不进管线）；
- 图引擎部署实探（AGE 扩展安装 + `graph_backend="age"`，或独立 Neo4j 实例 + `[storage.graph] graph_backend="neo4j"`——三实现同查询面）；
- LOCOMO/LongMemEval 真基线实跑（转换命令链见 [testing.md](testing.md) eval 外部基准节）；
- 多 Agent 采集实机矩阵（fixture 落地的 adapter 待真机验证——见 [integrations.md](integrations.md)）。
