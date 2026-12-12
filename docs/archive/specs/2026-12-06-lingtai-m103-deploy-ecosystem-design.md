# M103 部署交付物与生态（R4-E1..E4）——设计定案

- 批次：b22（round4 backlog 顺序第 6 批）；分支 `m103-deploy-ecosystem`
- 上游：docs/archive/specs/2026-12-06-lingtai-competitor-gap-round4.md §四 b22 行
- 性质：**交付物/文档为主 + 一处薄代码**（E4 import 两格式）——E1..E3 零 lingtai 代码改动，E4 是 M59 家族增量
- 约束回顾：单二进制哲学保留（docker 是补充交付物非替代）；业界成熟方案优先，冲突先确认

## §一 R4-E1：Dockerfile + 官方镜像 + PG 团队 compose 生产样例

### 1.1 Dockerfile（仓库根，多阶段构建——业界标准形态）

```dockerfile
# 构建级：rust:1-slim-bookworm（滚动 stable ≥1.85 恒成立，edition 2024 可编译；
# slim 带 glibc 与 runtime 同族——R-M90-3 的 glibc 2.35+ 基线由 runtime 层保证）
# 依赖：pkg-config libssl-dev build-essential（openssl 手写客户端链编译面）
FROM rust:1-slim-bookworm AS build
WORKDIR /src
COPY . .
RUN cargo build --release -p lingtai-cli

# 运行级：debian:bookworm-slim（glibc 2.36 ≥ 2.35 发布承诺；有 shell 便于
# 容器内排查——distroless 的零 shell 对自托管排障是负资产，业界自托管同类
# （Postgres/Keycloak/Gitea 镜像族）均为 shell 底镜像）
FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 1000 --create-home lingtai
COPY --from=build /src/target/release/lingtai /usr/local/bin/lingtai
USER lingtai
WORKDIR /home/lingtai
EXPOSE 8420
ENTRYPOINT ["/usr/local/bin/lingtai"]
CMD ["serve"]
```

裁决要点：
- **builder 用滚动 `rust:1-slim-bookworm`**：锁死 1.85 会在依赖演进（Cargo.lock 新特性需求）时构建断；运行时层才是 glibc 承诺面（2.36 ≥ 2.35）。
- **runtime 用 debian-slim 不用 scratch/distroless**：https 出站（webhook 投递/LDAP/OAuth）需 CA 证书束；零 shell 排障负资产。
- **非 root（uid 1000 lingtai）**：业界容器安全惯例；HOME 内缺省 data_dir 可写。
- 配置注入：`lingtai serve --config /etc/lingtai/config.toml`（既有 `--config` 旗标，**不新增 env 覆盖键**——serve 面 env 覆盖目前只有 LINGTAI_ROLE，保持现状）。

### 1.2 生产 compose 样例（deploy/compose/docker-compose.yml）

```yaml
services:
  db:
    image: paradedb/paradedb:latest        # pg_search + pgvector 官方内置——零自建
    environment:
      POSTGRES_USER: lingtai
      POSTGRES_PASSWORD: ${LINGTAI_PG_PASSWORD:?set in .env}
      POSTGRES_DB: lingtai
    volumes: [pgdata:/var/lib/postgresql/data]
    healthcheck: { test: ["CMD-SHELL", "pg_isready -U lingtai -d lingtai"], ... }
  lingtai:
    image: ghcr.io/shichenzhe/lingtai:latest
    command: ["serve", "--config", "/etc/lingtai/config.toml"]
    volumes:
      - ./config.toml:/etc/lingtai/config.toml:ro
      - lingtai-data:/home/lingtai/data
    ports: ["8420:8420"]
    depends_on: { db: { condition: service_healthy } }
volumes: { pgdata: {}, lingtai-data: {} }
```

裁决要点：
- **db 镜像 = ParadeDB 官方**（pg_search + pgvector 两件内置）——`environments/pg17-all/` 是**测试容器**（AGE 源码编译 + 宿主下载产物 COPY，不可复用为生产模板，E1 条目原文明确）。BM25 主路径（pg_search）+ 向量（pgvector）零额外引导。
- **图引擎缺省 = 关系 CTE**（GraphBackend 缺省实现，纯 SQL 零扩展）——compose 不带 AGE；文档标注「需要 AGE 时自建（参考 environments/pg17-all）或走 Neo4j 镜像」。
- bind 写 `0.0.0.0:8420`（容器面）；鉴权/LLM 段由用户 config.toml 自带（compose 只交付骨架）。

### 1.3 release.yml 挂镜像构建步

- 新 job `docker`（`needs` 并行于四构建 job，独立不阻塞 release）：
  - tag push：`docker/build-push-action` 推 `ghcr.io/shichenzhe/lingtai:<tag>` + `:latest`（`permissions: packages: write` job 局部）；
  - workflow_dispatch（dry-run）：只 build 不 push；
  - 平台：`linux/amd64,linux/arm64`（QEMU 构建——arm64 慢但可接受；与 M90 二进制双 linux arch 对齐）；
  - 冒烟：构建后 `docker run --rm <img> --version` + `serve` 起进程 `doctor`（本地网络，不推再验）。

## §二 R4-E2：systemd unit 样例 + fail-closed 拉起 runbook 补笔

### 2.1 deploy/systemd/lingtai.service（样例文件，随仓分发）

```ini
[Unit]
Description=LingTai memory hub
After=network-online.target postgresql.service
Wants=network-online.target

[Service]
User=lingtai
ExecStart=/usr/local/bin/lingtai serve --config /etc/lingtai/config.toml
Restart=on-failure
RestartSec=5s
# fail-closed（PG 单写者守卫失联/失锁）退出码非 0 → on-failure 自动拉起；
# 重新进入经 session advisory lock 竞争——旧持锁进程已死则新进程拿锁安全，
# 未死则新进程启动失败再次重试（指数不做——5s 固定间隔足够，业界 systemd 惯例）
Environment=TZ=UTC

[Install]
WantedBy=multi-user.target
```

### 2.2 deployment.md 补笔

- §3（Topology B）尾加「进程守护与 fail-closed 拉起」小节：单写者守卫 fail-closed 语义（失联/失锁退出**是特性不是故障**）+ systemd Restart=on-failure 拉起回路 + 「外部编排（compose restart policy / k8s）同构适用」一句话。
- §1（Distribution）加 Docker 镜像拉取行（`docker pull ghcr.io/shichenzhe/lingtai`）。

## §三 R4-E3：两 recipe（零新代码）

### 3.1 docs/recipes/s3-offsite-backup.md

- 消费现有备份产物（`[backup]` snapshot 落盘形态，deployment.md §4 事实）→ 异地循环推送：
  - `rclone copy <snapshot-dir> remote:lingtai-backup/` 定时循环（cron 与 systemd timer 双样例）；
  - 版本保留策略（`rclone` `--backup-dir` 按日期滚存 + `rclone delete` 清旧，参数样例）；
  - 还原演练一句话（down 到本地解 snapshot 回灌——deployment.md §4 既有 restore 流程指针）。
- 结构惯例对齐 docs/recipes/llm-tiered-config.md（配方性质 + 可复制命令块 + 边界注记）。

### 3.2 docs/recipes/handoff-im-webhook.md

- 消费端配方：订阅 `/api/webhooks`（secret 经创建流程送达）→ 接收器验 `x-lingtai-signature: sha256=<HMAC-SHA256(secret, body)>`（webhook_sched.rs 现行签名事实）→ 转发飞书/Slack IM 卡片。
- 接收器形态：**单文件 Python（stdlib-only：http.server + hmac + json）**——零第三方依赖可审计，业界 recipe 惯例（面向自托管用户的最小可跑样例）；飞书/Slack 两目各一段转发模板。
- 边界注记：投递语义（at-least-once + 指针推进）/ 事件 kind 白名单（六 kinds + entities.* 通配）/ payload 幂等键。

## §四 R4-E4：mem0 / OpenMemory 导出导入（薄代码，M59 家族增量）

### 4.1 格式事实与宽容解析

- **mem0 平台导出**（mem0 REST `GET /v1/memories/...` 拉全量 / OpenMemory UI 导出按钮）：JSON **数组**，元素形如
  ```json
  {"id":"...","memory":"用户偏好暗色主题","user_id":"alice","run_id":null,
   "metadata":{"type":"preference"} 或 null,"created_at":"...","updated_at":"...","score":...}
  ```
- **无冻结官方 schema**——解析按宽容矩阵（缺字段降级不炸，`agents-md` 往返解析同哲学）：
  - body = `memory` 字段（str，空白丢弃该条）；
  - user_id/run_id：非空 → scope = `personal:<uid>`（租户语义对齐 transcripts owner 惯例）；空 → 缺省 `personal:default`；
  - metadata.type：五型枚举内才认，否则 None（落库走缺省语义）；metadata.tags：str 数组宽容；
  - created_at：**不消费**（M59 家族先例：导入不伪造时间保真，mtime 用导入时刻）；
  - 外层非数组 / 文件非 JSON → 该文件判非此格式（嗅探跳过）或显式 format 时报错。
- **OpenMemory 导出 = mem0 格式超集判同**（OpenMemory 是 mem0 生态 UI，导出元素同构多 `memory_id`/`event` 等冗余键——宽容解析天然吸收，**一个解析器两 format 名**：`--format mem0` 与 `--format openmemory` 同走 Mem0 分支，fmt_key_name 区分 source 键前缀）。

### 4.2 Format 枚举与嗅探序

- `Format` 加两枚：`Mem0`（`#[value(name = "mem0")]`）与 `OpenMemory`（`#[value(name = "openmemory")]`）——clap 契约面 additive。
- auto 嗅探（spec §1 嗅探序追加尾步）：JSON 数组 且 首元素含 `"memory"` str 键 → mem0；镜像格式 sniff 前置不变（自家格式优先防误判）。
- source 键族：`import:mem0:<rel>#<n>` / `import:openmemory:<rel>#<n>`（fmt_key_name 对齐）。
- 公共尾步不变：Redactor 十条凭据正则 + mtime/source 键归 T3 编排层。

## §五 覆盖面与零漂移矩阵

| 面 | 漂移 |
|---|---|
| 既有 import 五格式 | 零（解析器族 additive；嗅探序新格式排尾不抢判） |
| REST/MCP wire | 零（无新端点无新键） |
| serve 行为 | 零（E1..E3 全部仓外交付物） |
| 配置 | 零（无新键） |
| release 管线 | additive（新 docker job 不动既有四 job 与 release job 依赖图） |

## §六 测试计划

1. **E4 单测**（parsers.rs 测试族）：mem0 样例解析（happy / metadata 缺失 / user_id 空 → default / 空白 memory 丢弃 / 非数组报错）/ openmemory 超集键吸收 / sniff 判定（.json 数组含 memory 键）/ fmt_key_name 前缀 / Redactor 过敏（样例埋 fake key）。
2. **E1 冒烟**：本地 `docker build` + `docker run --rm --version` + serve 起进程 doctor（PG 容器在场时全链）；release dry-run 留 tag 时验（无 tag 不阻塞本批）。
3. **E2/E3**：纯文档，无测试面；unit 样例语法由 systemd-analyze verify（本地如有 systemd）或目测注记。
4. 全量门槛：test-all rc=0 + clippy -D warnings + fmt + accept-m3（与 M102 同口径）。

## §七 文档滚动清单

- deployment.md（双语）：§1 加 Docker 镜像行 + §3 加 systemd/fail-closed 拉起小节 + compose 生产样例指针
- integrations.md（双语）：M59 家族段加 mem0/openmemory 两格式行
- api.md（双语）：`memory import` format 清单（CLI 面）核对加新枚举
- README.md：Distribution 段加 docker/compose 一键行（有则加，无则跳过）
- docs/recipes/ 两新件
- milestones.md（双语）：M103 行 + 标题 M1–M103
- backlog 回标：b22 + R4-E1..E4 → ✅
- SDD 账本：.superpowers/sdd/2026-12-06-lingtai-m103-deploy-ecosystem/progress.md

## §八 非目标

1. **不做 HA 编排**（round3 伪差距剔除维持——单实例 + 外部拉起 runbook 是终局）
2. **不做 helm chart / k8s manifests**（自托管定位；compose 是业界自托管一等公民）
3. **不做镜像多 OS 变体**（alpine/ubi 不发——bookworm-slim 单形态）
4. **不新增 serve 配置 env 覆盖键**（--config 挂载文件是容器配置正道）
5. **不改 webhook 投递协议**（recipe 只消费现行签名/语义）
6. **不做 mem0 增量同步协议**（AMR 记档维持；只吃导出快照文件）
