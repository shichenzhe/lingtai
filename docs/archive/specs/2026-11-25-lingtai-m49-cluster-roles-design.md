# M49 集群角色拆分(cluster roles:无状态 api × N + 单例 worker)

> 状态:设计档(用户逐节批准于 2026-11-25 会话;未进实现)。
> 动机裁定:集群部署的主要动机 = **读/并发扩容**(非高可用、非 dream 提炼加速);目标部署环境 = **docker-compose**(与 `environments/pg17-all/` 同风格)。

## 0. 定位、范围与裁定

**R-M49-1 形态裁定**:采用业界「无状态 API 多副本 + 单例 worker」范式(同构:GitLab web+Sidekiq / Mastodon 三角色 / Django+Celery;K8s 语境即 `Deployment(replicas=N)` + `Deployment(replicas=1)`)。共享 PG 为唯一事实源,后台调度任务收口到单 worker。对照项:

| 范式 | 业界同构 | 取舍 |
|---|---|---|
| **A 无状态 api + 单例 worker** | GitLab / Mastodon / Celery | **采用**:改造量最小,守卫与调度器代码复用率最高 |
| B 全活性对等 + 分布式锁 | K8s leader election / pgboss / Graphile Worker(`SKIP LOCKED`) | 递延:dream 十 pass 需逐 pass 锁 + 水位推进原子化,是将来「dream 提炼加速」的二期路径,与 A 不冲突(worker 内部演进) |
| C 主备 standby | Patroni / Redis Sentinel 姿势 | 不符动机(仅 HA 非读扩容),对照项 |

**技术事实(方案边界,已代码验证)**:

- Neo4j 镜像多写者安全:`CYPHER_MERGE_EDGE_SET` UNWIND 批 MERGE+SET 幂等 upsert(canonical 归一定向),api 副本写边触发 `EdgeMirrorHook` 无需改造。
- 在线写路径并发安全:review/handoff 状态机全 `WHERE status = 转移前值` CAS;transcripts 按 `(owner, machine, session_id)` upsert。
- **dream 调度不可多实例**:「读一批 → LLM → 写回 → 推水位」非原子;audit/upgrade/merge 无水位、靠 `nm:`/`mj:`/`ug:` 记忆化键防重送,并发同轮会重复送 LLM + 键竞争。
- REST save 恒落 pending,api 副本写路径无 LLM 副作用;`audit_on_write` 钩子挂在 encode_pass 内(worker 侧),不在 REST 写路径。
- tantivy 逃生舱(`bm25_backend="tantivy"`)为本地文件索引,读写都依赖本地态,与多副本互斥。

## 1. 角色模型

新配置键 `[server] role`,枚举 `all`(缺省)/ `api` / `worker`;支持 env `LINGTAI_ROLE` 覆盖(优先级 env > toml,沿客户端 `LINGTAI_URL` 同序惯例;同镜像多角色的唯一分叉点,容器改 env 不动配置文件;其余键不做 env override——YAGNI)。

| role | HTTP 面(REST/MCP/UI/auth) | 守卫(advisory lock) | 三调度器(dream/ingest/backup) |
|---|---|---|---|
| `all`(缺省) | ✅ | ✅ 拿不到 fail-fast | ✅ |
| `api` | ✅ | ❌ 不取锁不占连接 | ❌ 不 spawn |
| `worker` | ✅ | ✅ 同 all | ✅ 同 all |

**R-M49-2 role 语义裁定**:

- `all` 与 `worker` 当前行为**等价**;保留双名是语义自文档(单机 vs 集群调度器持有者),并预留将来 worker 分化(dream 专用 / ingest 专用)枚举空间。
- **worker 保留 HTTP 面**:角色分派只条件化「守卫 + 三调度器」两个 spawn 点,代码改动集中;doctor 零改动可探任何角色;compose healthcheck 统一 `/api/index`。LB 只将 api service 指进 upstream,worker 不接流量(worker 短暂接流亦无害——它本就是全功能实例)。

## 2. 守卫降位(M20/M25 复用)

`pg.rs` 守卫代码**原样保留**:session advisory lock 锁 key、专用守卫连接长持、`guard_probe_secs` 周期探活、失联/失锁 fail-closed `exit(1)`。变化仅两处:

- 互斥语义从「一库一 serve」收窄为「一库一调度器持有者」——第二实例报错文案相应更新;
- `role=api` 的 connect 路径跳过守卫(不占 max_pool 1 条,不持锁)。

附带收益:worker 挂掉时调度停但 api 副本继续服务读/在线写——方案 A 免费送的高可用面(dream 产物延迟到 worker 拉起)。

## 3. 启动校验(fail-fast,新增两条 + 既有一条)

| 场景 | 行为 |
|---|---|
| `role ∈ {api, worker}` + `backend=sqlite` | 启动拒绝,明确报错——集群角色仅 PG 形态(sqlite 文件多进程共享锁竞争,守卫不覆盖) |
| `role=api` + `bm25_backend="tantivy"` | 启动拒绝,提示切 pg_search——本地文件索引多副本读写都漂移 |
| 第二 `worker`/`all` 实例同库 | 既有 fail-fast 报错照旧(M20) |

worker 允许 tantivy(单例本地索引 = 现行为);即 **tantivy 逃生舱(托管 PG 场景)无读扩容能力**,此边界记入 deployment 文档。

## 4. compose 拓扑(交付物 `environments/cluster/`)

```
nginx(:8420 对外,轮询 upstream,无粘性——token 无会话状态)
 ├─ lingtai-api ×2(scale 可调)   LINGTAI_ROLE=api     healthcheck /api/index
 └─ lingtai-worker ×1             LINGTAI_ROLE=worker  restart: always
     ├─ 卷:快照目录(backup 专属 worker,api 零快照竞争)
     └─ 卷:多 Agent 采集源路径(ingest adapters 读会话文件,须挂进 worker)
PG 三件套(paradedb 镜像,自包含)+ Neo4j(可选服务)
```

**R-M49-3 部署裁定**:

- **worker 恒 1 副本**:双 worker 会 fail-fast 重启循环(重启风暴),不是 HA 手段;worker 可用性靠 `restart: always` + api 面独立存活。文档明示。
- 成员侧接入**零变化**:`server_url` 指 nginx 地址,watch / local 网关照旧。
- PG 连接预算入文档:N×api 的 `max_pool` + worker `max_pool` + 守卫 1,按副本数在 server.toml 调。
- 滚动升级顺序:先 api 逐个,worker 最后(dream 轮中断可接受——水位键续跑)。

## 5. 零漂移论证

- `role` 缺省 `all`:单机 sqlite、单实例 PG 团队形态行为与现状**逐字节等价**(分派点走全量分支);全部既有测试、accept-m3、冻结断言照绿。
- `config.example.toml`(冻结面)零触碰:`role` 键只进 `config.server.example.toml` 注释行与 configuration.md。
- `/api/stats` dream 段五键:api 副本读同一张 dream_state 表(Worker 写入),五键形状不变。
- MCP wire、零漂移铁则、accept 冻结面:全保。

## 6. 测试矩阵

- **单测**:role 解析与缺省;`LINGTAI_ROLE` env 覆盖;三条启动校验拒绝路径(sqlite+集群角色 / api+tantivy / 第二实例 fail-fast 在 role=all 下既有用例照绿)。
- **cargo e2e**(容器起时,沿用 cli real-serve e2e 先例):同库双进程 spawn——api save → worker dream 轮产出 → api search 读到;第二 worker 起断言 fail-fast;api 起在 worker 旁断言零报错零调度器日志;api 副本 `/api/stats` 五键。
- **compose 冒烟(人工)**:起 `environments/cluster` → doctor 探 nginx → 两 api 日志确认零调度器 spawn → worker 持锁日志。

## 7. 文档滚动(仓库铁则)

- `docs/deployment.md` §7 新增「形态 C 集群」(角色表 / compose 拓扑 / tantivy 边界 / 连接预算 / 滚动升级顺序)+ §8 人工验收清单补 compose 冒烟项;
- `docs/configuration.md`:`role` 键 + `LINGTAI_ROLE`;
- `config.server.example.toml`:`role` 注释行;
- `docs/architecture.md`:L1 层角色分派一句;`docs/integrations.md`:server_url 指 LB 说明。

## 8. 验收口径

R-SCRPT-2 后日常验收面收口 accept-m3;本里程碑行为验证走 cargo e2e(§6),compose 冒烟列入 deployment §8 待人工验收清单——**不新增 accept 脚本,不动冻结面**。
