# environments/cluster —— 集群形态部署栈

nginx + lingtai api ×2 + worker ×1 + PG17 三合一（`lingtai-pg17-all`：pg_search +
vector + AGE，与测试矩阵同镜像）。同镜像同配置，`LINGTAI_ROLE` 环境变量是
api / worker 的唯一分叉（env > toml，见 docs/deployment.md §7 形态 C）。

2026-12-10 实机冒烟通过（起栈 → doctor → 守卫锁 → 故障转移），结论与两个
已知行为记在 docs/deployment.md §7.1。2026-12-11 首启竞态根治后整栈重跑：
全新卷起栈三容器零重启、无竞态报错，doctor / 守卫锁 / worker 单实例拒绝 /
故障转移全部复验通过（读数同处）。

## 文件清单

| 文件 | 用途 |
|---|---|
| `Dockerfile` | lingtai 应用镜像（builder + PG 客户端级 + 运行层三段；自带 PG17 的 `pg_dump` / `pg_restore`，PG 形态的快照用）；`CMD` 缺省即 `serve --config /app/config.toml` |
| `server-config.toml` | 集群共享配置模板（role 不写死，由各服务 env 注入；`trusted_proxies` 的注释示例与网段查法在内） |
| `nginx.conf` | 轮询 upstream，无粘性（token 无会话状态）；access log 记 `$uri` 不记 `$request`（`?token=` 明文凭证不落日志，见 docs/deployment.md §5）；`proxy_connect_timeout 2s`（api 挂掉后及时换台）；追加 `X-Forwarded-For`（匿名限流按客户端分窗的前提，api 侧配 `trusted_proxies` 才采信） |
| `docker-compose.yml` | 集群栈编排（worker 恒 1 副本；api 带健康检查，nginx 等两台 api 就绪再启动；Neo4j 走 `--profile graph`） |

## 起停 / doctor / 冒烟

```bash
# 前置 1：PG 镜像（与测试矩阵同一个；需先备好 environments/pg17-all/build/ 产物）
docker compose -f environments/pg17-all/docker-compose.yml build

# 前置 2：应用镜像——只构建一次。
#   不要用 `docker compose -f ... build`：三个服务各带 build 段，会并行跑三遍
#   完整 release 编译。镜像须能用 classic builder 构建（本机 docker CLI 无
#   buildx 组件），故 Dockerfile 不用 RUN --mount 之类 BuildKit 专用语法。
docker build -f environments/cluster/Dockerfile -t lingtai-cluster:latest .

# 1. 起栈（--no-build：直接用上一步的镜像）
docker compose -f environments/cluster/docker-compose.yml up -d --no-build

# 2. doctor 自检（经 nginx 负载均衡入口；doctor 无 --url 参数，
#    URL 走 LINGTAI_URL env > 客户端配置，缺省即 http://127.0.0.1:8420）
LINGTAI_URL=http://127.0.0.1:8420 lingtai doctor
#   或 curl http://127.0.0.1:8420/api/index

# 3. 停栈（-v 连同数据库卷一起清）
docker compose -f environments/cluster/docker-compose.yml down -v
```

勿把 db 换成 `paradedb/paradedb:latest`：2026-12 起它是 PostgreSQL 19 镜像，
入口脚本拒收挂在 `/var/lib/postgresql/data` 的卷，db 起不来、整栈不可用。

## 验收观察点

- **两个 api 容器日志无调度行**：`docker compose logs lingtai-api-1 lingtai-api-2`
  中**不得**出现 dream / ingest / backup 调度行（缺省日志级别下，调度器的启动
  提示 `dream_sched …` 只应出现在 worker 日志里）。
- **守卫锁只由 worker 持有**（缺省日志级别为 warn，持锁细节不打日志——从库侧看）：

  ```bash
  docker compose -f environments/cluster/docker-compose.yml exec db \
    psql -U lingtai -d lingtai -c \
    "select a.client_addr, l.granted from pg_locks l join pg_stat_activity a on a.pid = l.pid
     where l.locktype = 'advisory' and a.client_addr is not null"
  ```

  恰一行，`client_addr` 等于 worker 容器的 IP（api 角色走无守卫连接，不持锁）。
- **worker 单实例**：对同库再起一个 worker 会被明确拒绝、退出码 1——

  ```bash
  docker compose -f environments/cluster/docker-compose.yml \
    run --rm --no-deps -e LINGTAI_ROLE=worker lingtai-worker
  # Error: serve 单写者守卫失败（语义 = 一库一调度器持有者）…
  ```

- **一台 api 挂掉另一台继续服务**：`docker compose stop lingtai-api-1` 后连续
  `curl http://127.0.0.1:8420/api/stats` 应全部 200；nginx 每 ~10s 重探一次
  已停的 peer，撞上时该次请求慢约 2s（`proxy_connect_timeout 2s`）。

## 已知行为

- **全新库首启零退出**（2026-12-11 起）：首连引导（建扩展 / 迁移）在待引导库上由
  库级 advisory lock 串行化，三个容器对全新库同时首启全部正常起来——
  `docker compose ps` 里三个 lingtai 服务都是 running，`docker inspect -f
  '{{.RestartCount}}' <容器>` 都是 0。此前这一步会有一两个容器退出一次再被
  `restart: always` 拉起（见 docs/deployment.md §4.3 首连引导锁）。
- **nginx 在 api 缺席时起不来**：nginx 启动时解析 upstream 主机名，某台 api 容器
  不在就报 `host not found in upstream` 进重启循环，直到该 api 回来。compose 已让
  nginx 等两台 api 健康再启动，拉起顺序这条路径不会撞；宿主重启时 docker 自行
  恢复各容器的顺序不受 compose 约束，可能短暂撞上并自愈。

## 滚动升级顺序

先 api 逐个替换，worker 最后：

```bash
docker compose -f environments/cluster/docker-compose.yml up -d --no-deps --build lingtai-api-1
docker compose -f environments/cluster/docker-compose.yml up -d --no-deps --build lingtai-api-2
docker compose -f environments/cluster/docker-compose.yml up -d --no-deps --build lingtai-worker
```

worker 持单写者守卫锁，先动 api 保持读扩容面在线，worker 收尾换版。
（每条命令各触发一次镜像构建；跨版本的滚动升级尚未在真栈上演练。）

## 可选组件

```bash
# Neo4j 图引擎(可选 profile)
docker compose -f environments/cluster/docker-compose.yml --profile graph up -d
```
