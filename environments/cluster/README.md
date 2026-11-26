# environments/cluster —— 集群形态部署栈(M49)

nginx + lingtai api ×2 + worker ×1 + paradedb(PG,自带 pg_search + pgvector)。
同镜像同配置,`LINGTAI_ROLE` 环境变量是 api / worker 的唯一分叉
(env > toml,见 docs/deployment.md §7 形态 C)。

## 文件清单

| 文件 | 用途 |
|---|---|
| `Dockerfile` | lingtai 应用镜像(builder + 运行层两段) |
| `server-config.toml` | 集群共享配置模板(role 不写死,由各服务 env 注入) |
| `nginx.conf` | 轮询 upstream,无粘性(token 无会话状态);log_format 记 `$uri` 不记 `$request`(M54 SEC-4:`?token=` 明文凭证不落 access log,见 docs/deployment.md §5) |
| `docker-compose.yml` | 集群栈编排(worker 恒 1 副本;Neo4j 走 `--profile graph`) |

## 起停 / doctor / 冒烟三步

```bash
# 前置:构建镜像(首次或代码变更后)
docker compose -f environments/cluster/docker-compose.yml build

# 1. 起栈
docker compose -f environments/cluster/docker-compose.yml up -d

# 2. doctor 自检(经 nginx 负载均衡入口;doctor 无 --url 参数,
#    URL 走 LINGTAI_URL env > 客户端配置,缺省即 http://127.0.0.1:8420)
LINGTAI_URL=http://127.0.0.1:8420 lingtai doctor
#   或 curl http://127.0.0.1:8420/api/index

# 3. 停栈
docker compose -f environments/cluster/docker-compose.yml down
```

## 验收观察点

- **两个 api 容器日志无调度行**:api 角色无守卫无调度器,
  `docker compose logs lingtai-api-1 lingtai-api-2` 中**不得**出现
  dream / ingest / backup 调度行。
- **worker 日志有持锁行与角色标识**:`docker compose logs lingtai-worker`
  有 `guard_lock_line` 持锁行与 `role=worker` 标识。
- **worker 单实例**:`docker compose logs lingtai-worker` 只有一个实例
  在跑(spec R-M49-3:双 worker = fail-fast 重启循环,恒 1 副本)。

## 滚动升级顺序

先 api 逐个替换,worker 最后:

```bash
docker compose -f environments/cluster/docker-compose.yml up -d --no-deps --build lingtai-api-1
docker compose -f environments/cluster/docker-compose.yml up -d --no-deps --build lingtai-api-2
docker compose -f environments/cluster/docker-compose.yml up -d --no-deps --build lingtai-worker
```

worker 持单写者守卫锁,先动 api 保持读扩容面在线,worker 收尾换版。

## 可选组件

```bash
# Neo4j 图引擎(可选 profile)
docker compose -f environments/cluster/docker-compose.yml --profile graph up -d
```
