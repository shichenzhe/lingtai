# M49 集群角色拆分(cluster roles)Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** serve 支持 `[server] role` 三值角色(all/api/worker),实现无状态 api ×N + 单例 worker 的集群读扩容,守卫从「一库一 serve」降位为「一库一调度器持有者」。

**Architecture:** 角色只分派两个 spawn 点(守卫 + dream/ingest/backup 三调度器),api 角色走 unguarded connect 跳过 advisory lock;缺省 `all` 零漂移。compose 交付 `environments/cluster/`(nginx + api ×2 + worker ×1 + paradedb)。

**Tech Stack:** Rust 1.85 / edition 2024(axum + sqlx + tokio);docker-compose v2。

**Spec:** `docs/archive/specs/2026-11-25-lingtai-m49-cluster-roles-design.md`(main 86807c9;本计划一切需求以 spec 为准)

## Global Constraints

- **零漂移铁则**:缺省 `role = "all"` 行为与现状逐字节等价;全部既有测试 + accept-m3 照绿是每任务门槛。
- **冻结契约**:`config.example.toml` 零触碰;MCP wire 不动;`/api/stats` 五键不动;不新增 accept 脚本。
- **注释与提交信息用中文**(技术术语/代码标识原文),沿仓库现状。
- **工作树**:主工作树被 M48 并行线占用(`m48-team-visibility` 分支带未提交修改)——**实现全程在独立 worktree**(沿 M47 先例,见 Task 0)。
- 每任务完成门槛:`cargo test -p <crate>` 全绿 + `cargo clippy --workspace --all-targets -- -D warnings` + `cargo fmt --all -- --check`。
- PG 依赖用例沿 skip-warn 降级模式(容器未起只跑 sqlite 面);真库用 `LINGTAI_TEST_PGSEARCH_DSN`(colima `lingtai-pg17-all` @15436,起法见项目记忆 lingtai-pg-test-env)。
- 文档板块是**中英双语**,Task 7 两版同步改。
- 全量验证标准入口 `scripts/test-all.sh`(尾行 `== test-all EXIT rc=0 ==` 是完成标记)。

---

### Task 0: 独立 worktree 建立(执行前置,无测试周期)

**Files:**
- Create: 分支 `m49-cluster-roles` + worktree `/tmp/wt-m49`

**Interfaces:**
- Produces: 后续所有任务的工作目录 `/tmp/wt-m49`(基于 main `86807c9`)

- [ ] **Step 1: 建 worktree(零触碰主树)**

```bash
cd /Users/hjx/workspace/shu-yuanshen/lingtai
git worktree add /tmp/wt-m49 -b m49-cluster-roles main
cd /tmp/wt-m49 && git log --oneline -1   # 应显示 86807c9
```

- [ ] **Step 2: 确认主树未被动过**

```bash
git -C /Users/hjx/workspace/shu-yuanshen/lingtai status -sb   # 仍是 m48-team-visibility + 两文件 M,不新增改动
```

---

### Task 1: ServerRole 枚举 + `[server] role` 键 + LINGTAI_ROLE env 覆盖

**Files:**
- Modify: `crates/lingtai-serve/src/lib.rs:306-312`(ServerCfg)+ 其 `Default` impl + `run()` 函数开头
- Test: `crates/lingtai-serve/src/lib.rs`(测试模块内追加,沿 `config_postgres_guard_probe_secs_values` 同文件先例)

**Interfaces:**
- Produces: `pub enum ServerRole { All, Api, Worker }`(serde lowercase,`#[derive(Default)]` = All);`ServerRole::runs_schedulers(self) -> bool`(Api → false,其余 true);`ServerCfg.role: ServerRole`;纯函数 `fn apply_role_env_override(cfg: &mut ServeConfig, v: Option<&str>) -> anyhow::Result<()>`(env 值非法时明确报错;None/空串不覆盖)

- [ ] **Step 1: 写失败测试**(追加到 lib.rs 测试模块)

```rust
// —— M49(spec §1):role 三值 + env 覆盖 ——

/// 缺省 all 零漂移:不带 role 键的 TOML 解析为 All。
#[test]
fn server_role_defaults_to_all() {
    let cfg: ServeConfig = toml::from_str("").unwrap();
    assert_eq!(cfg.server.role, ServerRole::All);
}

/// 三值解析(lowercase serde)。
#[test]
fn server_role_parses_three_values() {
    for (s, r) in [
        ("all", ServerRole::All),
        ("api", ServerRole::Api),
        ("worker", ServerRole::Worker),
    ] {
        let cfg: ServeConfig = toml::from_str(&format!("[server]\nrole = \"{s}\"\n")).unwrap();
        assert_eq!(cfg.server.role, r);
    }
}

/// 未知取值 serde 层直接拒绝(沿 RerankContext 先例,不静默回退)。
#[test]
fn server_role_unknown_rejected() {
    let r: Result<ServeConfig, _> = toml::from_str("[server]\nrole = \"standby\"\n");
    assert!(r.is_err());
}

/// 调度器归属:all/worker 持调度,api 不持。
#[test]
fn server_role_runs_schedulers_matrix() {
    assert!(ServerRole::All.runs_schedulers());
    assert!(ServerRole::Worker.runs_schedulers());
    assert!(!ServerRole::Api.runs_schedulers());
}

/// env 覆盖优先级 env > toml(spec §1);非法值明确报错;None/空串不覆盖。
#[test]
fn apply_role_env_override_matrix() {
    let mut cfg = ServeConfig::default();
    apply_role_env_override(&mut cfg, Some("api")).unwrap();
    assert_eq!(cfg.server.role, ServerRole::Api);
    // env > toml:toml 已写 worker,env api 覆盖之
    let mut cfg: ServeConfig =
        toml::from_str("[server]\nrole = \"worker\"\n").unwrap();
    apply_role_env_override(&mut cfg, Some("api")).unwrap();
    assert_eq!(cfg.server.role, ServerRole::Api);
    // None / 空串:不覆盖
    let mut cfg: ServeConfig =
        toml::from_str("[server]\nrole = \"worker\"\n").unwrap();
    apply_role_env_override(&mut cfg, None).unwrap();
    apply_role_env_override(&mut cfg, Some("")).unwrap();
    assert_eq!(cfg.server.role, ServerRole::Worker);
    // 非法值
    let mut cfg = ServeConfig::default();
    assert!(apply_role_env_override(&mut cfg, Some("nope")).is_err());
}
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test -p lingtai-serve --lib server_role`
Expected: FAIL(编译错:`ServerRole` 未定义)

- [ ] **Step 3: 最小实现**

`ServerCfg` 定义处(约 306 行)前插入枚举,并给 `ServerCfg` 加字段:

```rust
/// M49(spec §1):服务角色。缺省 all = 单机/单实例现状零漂移;
/// api = 无状态读扩容副本(不取守卫、不 spawn 三调度器);
/// worker = 调度器持有者(当前行为同 all,预留将来分化枚举空间)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ServerRole {
    #[default]
    All,
    Api,
    Worker,
}

impl ServerRole {
    /// 是否持守卫跑后台调度(advisory lock + dream/ingest/backup)。
    pub fn runs_schedulers(self) -> bool {
        !matches!(self, ServerRole::Api)
    }
}
```

`ServerCfg` 结构体追加字段(带中文注释,注明 M49 spec §1 与 env 覆盖优先级 env > toml);其 `Default` impl 追加 `role: ServerRole::All`。

`run()` 开头(config 已解析、存储分派之前)加 env 覆盖纯函数与调用:

```rust
/// M49(spec §1):LINGTAI_ROLE env 覆盖 toml(优先级 env > toml,沿客户端
/// LINGTAI_URL 同序惯例)。非法值明确报错不静默(未知取值拒绝铁则)。
fn apply_role_env_override(cfg: &mut ServeConfig, v: Option<&str>) -> anyhow::Result<()> {
    let Some(v) = v else { return Ok(()) };
    if v.is_empty() {
        return Ok(());
    }
    cfg.server.role = match v {
        "all" => ServerRole::All,
        "api" => ServerRole::Api,
        "worker" => ServerRole::Worker,
        other => anyhow::bail!(
            "LINGTAI_ROLE 取值非法:{other}(合法值 all / api / worker)"
        ),
    };
    Ok(())
}
```

`run()` 第一行:

```rust
apply_role_env_override(&mut cfg, std::env::var("LINGTAI_ROLE").ok().as_deref())?;
```

(注意 `run(cfg: ServeConfig)` 签名改 `mut cfg`。)

- [ ] **Step 4: 跑测试确认通过**

Run: `cargo test -p lingtai-serve --lib server_role && cargo test -p lingtai-serve --lib apply_role_env_override`
Expected: PASS 全绿

- [ ] **Step 5: 门槛 + 提交**

```bash
cargo clippy --workspace --all-targets -- -D warnings && cargo fmt --all -- --check
git add crates/lingtai-serve/src/lib.rs
git commit -m "feat(serve): M49 ServerRole 三值 + [server] role 键 + LINGTAI_ROLE env 覆盖(缺省 all 零漂移)"
```

---

### Task 2: 集群角色启动校验(fail-fast 两条)

**Files:**
- Modify: `crates/lingtai-serve/src/lib.rs`(run() 存储分派前 + PG 分支内 bm25 parse 后,约 1163 行处)
- Test: 同文件测试模块

**Interfaces:**
- Consumes: Task 1 的 `ServerCfg.role` / `ServerRole`
- Produces: 纯函数 `fn validate_cluster_role(cfg: &ServeConfig, bm25: Option<lingtai_core::pg::Bm25Backend>) -> anyhow::Result<()>`(run() 在 bm25 解析完成后调用,PG 形态传 `Some(bm25)`,sqlite 形态传 None);`pub fn role_name(ServerRole) -> &'static str`(Task 4 启动日志消费)

- [ ] **Step 1: 写失败测试**

```rust
/// M49(spec §3):集群角色仅 PG;api 禁 tantivy(本地索引多副本漂移)。
#[test]
fn validate_cluster_role_rejects_sqlite_cluster_roles() {
    for role in ["api", "worker"] {
        let cfg: ServeConfig = toml::from_str(&format!(
            "[server]\nrole = \"{role}\"\n[storage]\nbackend = \"sqlite\"\n"
        )).unwrap();
        let err = validate_cluster_role(&cfg, None).unwrap_err();
        assert!(err.to_string().contains("仅支持"), "文案应明示仅 PG:{err}");
    }
    // all + sqlite:合法(现状)
    let cfg: ServeConfig = toml::from_str(
        "[storage]\nbackend = \"sqlite\"\n").unwrap();
    assert!(validate_cluster_role(&cfg, None).is_ok());
}

#[test]
fn validate_cluster_role_rejects_api_tantivy() {
    let cfg: ServeConfig = toml::from_str(
        "[server]\nrole = \"api\"\n[storage]\nbackend = \"postgres\"\n\
         [storage.postgres]\ndsn = \"postgresql://x/y\"\nbm25_backend = \"tantivy\"\n",
    ).unwrap();
    let bm25 = lingtai_core::pg::Bm25Backend::parse("tantivy").unwrap();
    let err = validate_cluster_role(&cfg, Some(bm25)).unwrap_err();
    assert!(err.to_string().contains("pg_search"), "文案应指路 pg_search:{err}");
    // worker + tantivy:合法(单例本地索引 = 现行为)
    let cfg: ServeConfig = toml::from_str(
        "[server]\nrole = \"worker\"\n[storage]\nbackend = \"postgres\"\n\
         [storage.postgres]\ndsn = \"postgresql://x/y\"\nbm25_backend = \"tantivy\"\n",
    ).unwrap();
    assert!(validate_cluster_role(&cfg, Some(bm25)).is_ok());
}
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test -p lingtai-serve --lib validate_cluster_role`
Expected: FAIL(函数未定义)

- [ ] **Step 3: 最小实现**

```rust
/// M49(spec §1):role 字面量(启动日志与报错文案共用)。
pub fn role_name(role: ServerRole) -> &'static str {
    match role {
        ServerRole::All => "all",
        ServerRole::Api => "api",
        ServerRole::Worker => "worker",
    }
}

/// M49(spec §3):集群角色启动校验(fail-fast,明确报错不静默)。
/// ① role ∈ {api, worker} 仅支持 PG(sqlite 文件多进程共享锁竞争,
///    守卫不覆盖;单机保持缺省 role = "all" 即现状);
/// ② role = api 禁 tantivy 逃生舱(本地文件索引多副本读写都漂移),
///    worker 单例本地索引 = 现行为合法。
fn validate_cluster_role(
    cfg: &ServeConfig,
    bm25: Option<lingtai_core::pg::Bm25Backend>,
) -> anyhow::Result<()> {
    use lingtai_core::pg::Bm25Backend;
    if cfg.server.role != ServerRole::All {
        anyhow::ensure!(
            cfg.storage.backend == "postgres",
            "server.role = \"{}\" 仅支持 storage.backend = \"postgres\"\
             (sqlite 文件多进程共享会锁竞争,单写者守卫不覆盖 sqlite;\
             单机部署请保持缺省 role = \"all\")",
            role_name(cfg.server.role),
        );
    }
    if cfg.server.role == ServerRole::Api {
        if let Some(Bm25Backend::Tantivy) = bm25 {
            anyhow::bail!(
                "server.role = \"api\" 与 bm25_backend = \"tantivy\" 互斥\
                 (本地文件索引多副本读写都漂移)——api 副本请用 pg_search\
                 (paradedb 镜像 / deb+rpm+pkg + preload,见 deployment §2);\
                 托管 PG 无法 preload 的 tantivy 逃生舱场景无读扩容能力,\
                 保持单实例 role = \"all\""
            );
        }
    }
    Ok(())
}
```

run() 接线:**两处**——storage 分派前调 `validate_cluster_role(&cfg, None)?`(覆盖 sqlite 分支);PG 分支内 `Bm25Backend::parse` 之后调 `validate_cluster_role(&cfg, Some(bm25))?`(覆盖 tantivy 检查;all+PG 时二次调用无害——函数幂等)。

- [ ] **Step 4: 跑测试确认通过 + 门槛 + 提交**

Run: `cargo test -p lingtai-serve --lib validate_cluster_role`
Expected: PASS

```bash
cargo clippy --workspace --all-targets -- -D warnings && cargo fmt --all -- --check
git add crates/lingtai-serve/src/lib.rs
git commit -m "feat(serve): M49 集群角色启动校验(sqlite 拒集群角色 + api 禁 tantivy,fail-fast)"
```

---

### Task 3: 守卫降位(PgStore unguarded connect + serve 角色分派)

**Files:**
- Modify: `crates/lingtai-core/src/pg.rs:426-450`(`_guard` 字段)/ `468-600`(connect 族)/ `612+`(`spawn_guard_probe`);`crates/lingtai-serve/src/lib.rs:1165`(connect 调用点)/ `1176`(探活)/ `1278-1290` + `1306`(`guard_lock_line` 启动日志)
- Test: `crates/lingtai-core/tests/`(守卫用例文件,搜 `pg_try_advisory` / `serve 守卫` 定位)+ serve lib 测试模块

**Interfaces:**
- Consumes: Task 1 `ServerRole::runs_schedulers()`
- Produces(core,后续任务与测试依赖):
  - `PgStore._guard: Option<Arc<tokio::sync::Mutex<PoolConnection<Postgres>>>>`(None = 不持锁形态)
  - `pub async fn connect_with_pool_unguarded(dsn: &str, dims: usize, max_pool: u32, bm25: Bm25Backend) -> anyhow::Result<PgStore>`(跳过 advisory lock 段,其余与 `connect_with_pool` 逐字节同路径:pg_search 代际门 + migrate + 自愈)
  - `connect_with_pool` **签名不变**(既有调用点与 core 测试零改动)
  - `spawn_guard_probe` 在 `_guard == None` 时直接返回 `None`(防御性;serve 层已按角色条件调用)

- [ ] **Step 1: 写失败测试**(core,加在既有守卫测试旁)

```rust
/// M49(spec §2):unguarded 连接不取守卫——同库可并存多个 unguarded
/// 句柄,且不阻碍后续 guarded 连接取锁;guarded 第二实例照旧 fail-fast
/// (M20 语义降位为「一库一调度器持有者」而非「一库一 serve」)。
#[tokio::test]
async fn pg_unguarded_connect_skips_advisory_lock() {
    let Ok(dsn) = std::env::var("LINGTAI_TEST_PG_DSN") else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置,unguarded 用例跳过");
        return;
    };
    use lingtai_core::pg::{PgStore, Bm25Backend};
    let a = PgStore::connect_with_pool_unguarded(&dsn, 2, 2, Bm25Backend::Tantivy)
        .await.unwrap();
    let b = PgStore::connect_with_pool_unguarded(&dsn, 2, 2, Bm25Backend::Tantivy)
        .await.unwrap();
    let g = PgStore::connect_with_pool(&dsn, 2, 2, Bm25Backend::Tantivy)
        .await.unwrap();
    // guarded 仍互斥:第二个 guarded 失败(既有 M20 行为不回归)
    let g2 = PgStore::connect_with_pool(&dsn, 2, 2, Bm25Backend::Tantivy).await;
    assert!(g2.is_err(), "第二 guarded 必须 fail-fast(M20 不回归)");
    drop((a, b, g));
}
```

(用 `LINGTAI_TEST_PG_DSN` tantivy 库,避免 pg_search 依赖;沿 core 既有 PG 用例的 DSN env 模式。)

- [ ] **Step 2: 跑测试确认失败**

Run: 容器起时 `LINGTAI_TEST_PG_DSN=postgresql://lingtai:lingtai@127.0.0.1:15436/lingtai_tantivy cargo test -p lingtai-core --test <守卫测试文件> pg_unguarded`
Expected: FAIL(编译错:`connect_with_pool_unguarded` 未定义)

- [ ] **Step 3: 最小实现(core pg.rs)**

1. `_guard` 字段类型改 `Option<Arc<tokio::sync::Mutex<PoolConnection<Postgres>>>>`,字段注释更新(None = M49 api 角色/测试用不持锁形态;守卫连接与锁绑定语义不变)。
2. 现有 `connect_with_pool` 主体重命名为私有 `connect_with_pool_inner(dsn, dims, max_pool, bm25, take_guard: bool)`;守卫段(`acquire serve guard connection` → `pg_try_advisory_lock` → `!locked` fail-fast 报错)整体包进 `if take_guard { ... }`,成功时 `_guard: Some(...)`、skip 时 `None`。
3. 两个公开包装:

```rust
/// 同 [`PgStore::connect`],但显式指定连接池上限(M3-4:serve 的
/// `[storage.postgres] max_pool` 直通)。M49 起守卫语义 = 「一库一调度器
/// 持有者」(role = all/worker):第二持锁实例 fail-fast 照旧(M20)。
pub async fn connect_with_pool(
    dsn: &str, dims: usize, max_pool: u32, bm25: Bm25Backend,
) -> anyhow::Result<PgStore> {
    Self::connect_with_pool_inner(dsn, dims, max_pool, bm25, true).await
}

/// M49(spec §2):unguarded 形态——跳过 advisory lock 取锁段,其余路径
/// (pg_search 代际门 / migrate / v9 自愈)与 [`PgStore::connect_with_pool`]
/// 逐字节一致。serve `role = "api"` 副本走此入口:不持锁不占守卫连接,
/// 同库可与 worker 并存。
pub async fn connect_with_pool_unguarded(
    dsn: &str, dims: usize, max_pool: u32, bm25: Bm25Backend,
) -> anyhow::Result<PgStore> {
    Self::connect_with_pool_inner(dsn, dims, max_pool, bm25, false).await
}
```

4. `!locked` 分支的 fail-fast 文案更新:原「一库一 serve」措辞改为「一库一调度器持有者(server.role = all/worker)——api 副本不持锁可并存」(保留持锁方 pid 诊断逻辑不动)。
5. `spawn_guard_probe` 开头加:

```rust
let Some(guard) = guard else {
    // M49:不持锁形态(api 角色)无守卫可探——不 spawn(防御性;
    // serve 层已按角色条件调用)
    return None;
};
```

- [ ] **Step 4: 跑 core 测试确认通过**

Run: 同 Step 2 命令;再跑既有守卫用例确认不回归:`cargo test -p lingtai-core --test <守卫测试文件>`(容器起时)
Expected: PASS(新用例 + 既有 M20 用例全绿)

- [ ] **Step 5: serve 侧分派接线**

`lib.rs:1165` connect 调用改(注释注明 M49 spec §2 角色分派):

```rust
// M49(spec §2):守卫降位——api 角色走 unguarded(不持锁不占守卫
// 连接);all/worker 照旧持锁(advisory lock 语义 = 一库一调度器持有者)
let store = if cfg.server.role.runs_schedulers() {
    PgStore::connect_with_pool(dsn, dims, pg.max_pool, bm25).await?
} else {
    PgStore::connect_with_pool_unguarded(dsn, dims, pg.max_pool, bm25).await?
};
```

`lib.rs:1176` 探活行包进 `if cfg.server.role.runs_schedulers()`;`guard_lock_line()` 启动 info 行(约 1281)同样条件化,并在其旁为 api 角色加一行:

```rust
tracing::info!(role = "api", "lingtai-serve api 副本(无守卫无调度器,读扩容形态)");
```

持锁角色日志行附 role(改 `guard_lock_line()` 拼串,worker/all 可辨)。

- [ ] **Step 6: 全量门槛 + 提交**

```bash
cargo test -p lingtai-core && cargo test -p lingtai-serve --lib
cargo clippy --workspace --all-targets -- -D warnings && cargo fmt --all -- --check
git add crates/lingtai-core/src/pg.rs crates/lingtai-serve/src/lib.rs
git commit -m "feat(core,serve): M49 守卫降位——unguarded connect + role 分派(api 不持锁,一库一调度器持有者)"
```

---

### Task 4: 三调度器角色分派 + 启动角色日志

**Files:**
- Modify: `crates/lingtai-serve/src/lib.rs:1550-1551`(dream/ingest spawn)、`1568`(backup spawn)
- Test: 复用 Task 1 `runs_schedulers` 矩阵(分派本身的行为验证在 Task 5 e2e)

**Interfaces:**
- Consumes: Task 1 `ServerRole::runs_schedulers()`
- Produces: role=api 进程零后台任务(真·无状态);启动日志含 role 标识行

- [ ] **Step 1: 分派改造**

`lib.rs:1550-1551` 改为:

```rust
// M49(spec §1):三调度器归调度器持有者(all/worker);api 副本零后台
// 任务(真·无状态,dream/ingest/backup 全收口 worker)
if cfg.server.role.runs_schedulers() {
    dream_sched::spawn_dream_scheduler(state.clone(), &cfg);
    ingest_sched::spawn_ingest_scheduler(state.clone(), &cfg);
}
```

`lib.rs:1568` backup spawn 同样包进 `if cfg.server.role.runs_schedulers() { ... }`(注意 `lt_for_backup` 的 clone 移进块内,api 路径不 clone)。

- [ ] **Step 2: 启动日志角色行**(listening info 行追加 role 字段)

`tracing::info!(addr = ..., data_dir = ..., ...)` 追加 `role = role_name(cfg.server.role)`(helper 是 Task 2 定义的 `pub fn role_name(ServerRole) -> &'static str`,直接消费)。

- [ ] **Step 3: 零漂移验证 + 门槛 + 提交**

```bash
cargo test -p lingtai-serve --lib    # 全绿(api 角色下守卫/调度用例不受影响)
cargo clippy --workspace --all-targets -- -D warnings && cargo fmt --all -- --check
git add crates/lingtai-serve/src/lib.rs
git commit -m "feat(serve): M49 三调度器角色分派(api 零后台任务)+ 启动日志 role 行"
```

---

### Task 5: cargo e2e 双进程用例(api + worker 同库)

**Files:**
- Modify: `crates/lingtai-cli/tests/bin_e2e.rs`(追加用例,沿既有 `CARGO_BIN_EXE_lingtai` 真二进制 spawn 与端口等待模式——参照 `serve_sigterm_graceful_shutdown_drains_inflight_request` 的 spawn/等待辅助)
- Test: 即本任务交付

**Interfaces:**
- Consumes: Task 1-4 全部(role 键/校验/守卫/分派)
- Produces: `cluster_roles_two_process_e2e` 用例(PG 容器依赖,skip-warn 降级)

- [ ] **Step 1: 写用例(完整代码)**

```rust
/// M49(spec §6):api+worker 双进程同库——① worker 持锁起、api 不持锁
/// 可并存起;② api 写入落库;③ 第二 worker fail-fast(守卫互斥);
/// ④ api 存活期间 worker kill 后 api 仍服务(读面独立)。
async fn cluster_roles_two_process_e2e() {
    let Ok(dsn) = std::env::var("LINGTAI_TEST_PGSEARCH_DSN") else {
        eprintln!("skip-warn: LINGTAI_TEST_PGSEARCH_DSN 未设置,集群双进程 e2e 跳过");
        return;
    };
    // 三个临时 toml:worker@18430 / api@18431 / worker2@18432(同库同 DSN)
    let dir = std::env::temp_dir().join(format!("m49-e2e-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let cfg_toml = |role: &str, port: u16| format!(
        "[server]\nrole = \"{role}\"\nbind = \"127.0.0.1:{port}\"\n\
         [storage]\nbackend = \"postgres\"\ndata_dir = \"{}\"\n\
         [storage.postgres]\ndsn = \"{dsn}\"\nmax_pool = 4\n\
         [dream]\nschedule_secs = 0\n",   // 调度关断,不污染断言
        dir.display(),
    );
    let w1 = dir.join("w1.toml"); std::fs::write(&w1, cfg_toml("worker", 18430)).unwrap();
    let a1 = dir.join("a1.toml"); std::fs::write(&a1, cfg_toml("api", 18431)).unwrap();
    let w2 = dir.join("w2.toml"); std::fs::write(&w2, cfg_toml("worker", 18432)).unwrap();

    // ① worker 起持锁(等端口就绪,沿既有 wait 模式)
    let mut worker = std::process::Command::new(env!("CARGO_BIN_EXE_lingtai"))
        .args(["serve", "--config"]).arg(&w1)
        .stdout(Stdio::piped()).stderr(Stdio::piped())
        .spawn().unwrap();
    wait_port_ready(18430).await;   // 既有辅助(或按 bin_e2e 现行等待写法内联)

    // ② api 起并存(不持锁不报错)——LINGTAI_ROLE env 路径同时验一遍
    let mut api = std::process::Command::new(env!("CARGO_BIN_EXE_lingtai"))
        .args(["serve", "--config"]).arg(&a1)
        .env("LINGTAI_ROLE", "api")          // env 覆盖(含 role 键的 toml 亦验 env > toml)
        .stdout(Stdio::piped()).stderr(Stdio::piped())
        .spawn().unwrap();
    wait_port_ready(18431).await;
    // api 写入落库(save 恒落 pending)
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_lingtai"))
        .env("LINGTAI_URL", "http://127.0.0.1:18431")
        .args(["save", "M49 双进程 e2e 标记", "--type", "semantic",
               "--title", "m49-e2e", "--tags", "m49"])
        .output().unwrap();
    assert!(out.status.success(), "api save 应成功:{}", String::from_utf8_lossy(&out.stderr));

    // ③ 第二 worker fail-fast(守卫互斥,退出码非 0 + 报错文案)
    let w2out = std::process::Command::new(env!("CARGO_BIN_EXE_lingtai"))
        .args(["serve", "--config"]).arg(&w2)
        .output().unwrap();
    assert!(!w2out.status.success(), "第二 worker 必须失败");
    let err = String::from_utf8_lossy(&w2out.stderr);
    assert!(err.contains("调度器持有者") || err.contains("advisory"),
            "报错应明示守卫互斥:{err}");

    // ④ worker 停,api 读面仍服务(独立存活)
    kill_child(&mut worker);   // 沿 bin_e2e 既有 kill 模式
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_lingtai"))
        .env("LINGTAI_URL", "http://127.0.0.1:18431")
        .args(["search", "m49-e2e"]).output().unwrap();
    assert!(out.status.success(), "worker 停后 api 应继续服务");
    kill_child(&mut api);
    let _ = std::fs::remove_dir_all(&dir);
}
```

(`wait_port_ready` / `kill_child`:若 bin_e2e 现有等价辅助(按其现行等待写法),复用之;没有则按文件内既有 TCP 重试模式内联实现——**不引新依赖**。)

注意:测试库用临时库避免与全量并行互踩(沿 M47 先例):DSN 尾换 `lingtai_test_m49e` 库,测试自建自清理(`CREATE DATABASE` 经 admin DSN 或直接复用 `lingtai_tantivy`/独立库,按 core 测试现行建库模式)。

- [ ] **Step 2: 容器起跑用例**

```bash
docker --context colima-dev ps   # 确认 lingtai-pg17-all 活着
LINGTAI_TEST_PGSEARCH_DSN=postgresql://lingtai:lingtai@127.0.0.1:15436/lingtai_test \
  cargo test -p lingtai-cli --test bin_e2e cluster_roles -- --nocapture
```
Expected: PASS(容器未起时 skip-warn 不挂)

- [ ] **Step 3: 门槛 + 提交**

```bash
cargo clippy --workspace --all-targets -- -D warnings && cargo fmt --all -- --check
git add crates/lingtai-cli/tests/bin_e2e.rs
git commit -m "test(cli): M49 集群双进程 e2e(worker 持锁 + api 并存写读 + 第二 worker fail-fast)"
```

---

### Task 6: `environments/cluster/` compose 交付

**Files:**
- Create: `environments/cluster/Dockerfile`(lingtai 应用镜像)
- Create: `environments/cluster/docker-compose.yml`
- Create: `environments/cluster/nginx.conf`
- Create: `environments/cluster/server-config.toml`(role 不写死——env 注入)
- Create: `environments/cluster/README.md`(起停 / doctor / 冒烟三步)
- Modify: `config.server.example.toml`(`[server]` 段 role 注释行——**该文件非冻结面,但只加注释最稳**)

**Interfaces:**
- Consumes: Task 1 `LINGTAI_ROLE` env 覆盖(镜像同 config 不同 role 的分叉机制)
- Produces: `docker compose -f environments/cluster/docker-compose.yml up -d` 一键起集群栈

- [ ] **Step 1: Dockerfile(lingtai 应用镜像)**

```dockerfile
# M49(spec §4):lingtai 应用镜像(builder + 运行层两段)
FROM rust:1.85-slim AS build
WORKDIR /app
# 国内源加速(沿 environments/pg17-all Dockerfile USTC 先例;可按环境删)
RUN mkdir -p /usr/local/cargo/registry
COPY . .
RUN --mount=type=cache,target=/app/target cargo build --release && \
    cp target/release/lingtai /lingtai

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends \
    libssl3 ca-certificates && rm -rf /var/lib/apt/lists/*
COPY --from=build /lingtai /usr/local/bin/lingtai
EXPOSE 8420
ENTRYPOINT ["lingtai"]
```

- [ ] **Step 2: server-config.toml + nginx.conf**

```toml
# environments/cluster/server-config.toml —— 集群共享配置模板
# role 由各服务 env 注入(LINGTAI_ROLE > toml,M49 spec §1),此处不写死
[server]
bind = "0.0.0.0:8420"
# auth_token = "..."            # 集群务必开鉴权(成员 token 走 users 表)

[storage]
backend = "postgres"
data_dir = "/data"

[storage.postgres]
dsn = "postgresql://lingtai:lingtai@db:5432/lingtai"
max_pool = 8                     # api 副本数 × 此值 + worker 8 + 守卫 1 ≤ PG max_connections

[dream]
schedule_secs = 3600

[backup]
strategy = "snapshot"
interval_secs = 300
keep = 24
```

```nginx
# environments/cluster/nginx.conf —— 轮询 upstream,无粘性(token 无会话状态)
events {}
http {
  upstream lingtai_api {
    server lingtai-api-1:8420;
    server lingtai-api-2:8420;
  }
  server {
    listen 8420;
    location / {
      proxy_pass http://lingtai_api;
      proxy_set_header Host $host;
      proxy_http_version 1.1;     # MCP streamable-http 长连接
      proxy_buffering off;        # SSE 直通
    }
  }
}
```

- [ ] **Step 3: docker-compose.yml**

```yaml
# M49(spec §4):集群栈——nginx + api ×2 + worker ×1 + paradedb
# (自带 pg_search + pgvector;Neo4j 可选 profile)
services:
  db:
    image: paradedb/paradedb:latest
    environment:
      POSTGRES_USER: lingtai
      POSTGRES_PASSWORD: lingtai
      POSTGRES_DB: lingtai
    command: ["postgres", "-c", "shared_preload_libraries=pg_search"]
    volumes:
      - db-data:/var/lib/postgresql/data
    healthcheck:
      test: ["CMD-SHELL", "pg_isready -U lingtai -d lingtai"]
      interval: 5s
      timeout: 3s
      retries: 12

  lingtai-base: &lingtai-base       # YAML 锚:同镜像同配置,role 是唯一分叉
    build:
      context: ../..
      dockerfile: environments/cluster/Dockerfile
    image: lingtai-cluster:latest
    volumes:
      - ./server-config.toml:/app/config.toml:ro
    depends_on:
      db:
        condition: service_healthy

  lingtai-api-1:
    <<: *lingtai-base
    environment:
      LINGTAI_ROLE: api
    restart: always
  lingtai-api-2:
    <<: *lingtai-base
    environment:
      LINGTAI_ROLE: api
    restart: always

  lingtai-worker:
    <<: *lingtai-base
    environment:
      LINGTAI_ROLE: worker
    restart: always                # worker 恒 1 副本(spec R-M49-3:双 worker = fail-fast 重启循环)
    volumes:                        # 快照 + 采集源归 worker(ingest adapters 读会话文件)
      - ./server-config.toml:/app/config.toml:ro
      - worker-snapshots:/data
      # - /path/to/agent-sessions:/sessions:ro   # 多 Agent 采集源按需挂

  nginx:
    image: nginx:alpine
    ports:
      - "8420:8420"
    volumes:
      - ./nginx.conf:/etc/nginx/nginx.conf:ro
    depends_on:
      - lingtai-api-1
      - lingtai-api-2
    restart: always

  neo4j:                            # 可选:图引擎镜像(--profile graph)
    image: neo4j:5
    profiles: ["graph"]
    environment:
      NEO4J_AUTH: neo4j/lingtai-graph
    ports:
      - "7474:7474"

volumes:
  db-data:
  worker-snapshots:
```

- [ ] **Step 4: README.md(冒烟三步)**

内容:前置(构建镜像)→ `docker compose up -d` → `lingtai doctor --url http://127.0.0.1:8420`(或 curl `/api/index`)→ 验收观察点:两 api 容器日志**无** dream/ingest/backup 调度行、worker 日志有 `guard_lock_line` 持锁行与 role=worker 标识、`docker compose logs lingtai-worker` 单实例。附滚动升级顺序注记(先 api 逐个 `up -d --no-deps lingtai-api-N`,worker 最后)。

- [ ] **Step 5: config.server.example.toml role 注释行**

`[server]` 段追加(bind/auth_token 注释旁):

```toml
# 集群角色(M49):缺省 "all" = 单实例全功能;多副本部署时 api 副本设
# "api"(无守卫无调度器,读扩容),调度器持有者设 "worker"(恒 1 副本);
# 亦可用环境变量 LINGTAI_ROLE 覆盖(env > toml)。见 docs/deployment.md §7 形态 C。
# role = "all"
```

- [ ] **Step 6: compose 配置校验 + 提交**

```bash
docker compose -f environments/cluster/docker-compose.yml config   # 语法与锚展开校验
git add environments/cluster/ config.server.example.toml
git commit -m "feat(env): M49 集群 compose 交付(nginx + api×2 + worker×1 + paradedb,role env 注入)"
```

(实际 `up` 冒烟属人工验收面,列 deployment §8——见 Task 7。)

---

### Task 7: 文档滚动(双语同步)

**Files:**
- Modify: `docs/deployment.md` + `docs/deployment.zh-CN.md`(§7 形态 C + §8 清单)
- Modify: `docs/configuration.md` + `docs/configuration.zh-CN.md`(role 键)
- Modify: `docs/architecture.md` + `docs/architecture.zh-CN.md`(L1 层一句)
- Modify: `docs/integrations.md` + `docs/integrations.zh-CN.md`(server_url 指 LB)
- Modify: `docs/testing.md` + `docs/testing.zh-CN.md`(双进程 e2e 用例条目)

**Interfaces:**
- Consumes: Task 1-6 全部落点

- [ ] **Step 1: deployment 双语——§7 新增「形态 C 集群」小节**

要点(中英同义):角色三值表(照 spec §1 矩阵);compose 拓扑一图(spec §4);worker 恒 1 副板 + `restart: always` 裁定(R-M49-3);tantivy 逃生舱无读扩容边界;PG 连接预算公式(N×api `max_pool` + worker `max_pool` + 守卫 1);滚动升级顺序(api 逐个 → worker 最后,dream 水位键续跑);成员接入零变化(server_url 指 nginx)。

- [ ] **Step 2: deployment §8 双语——人工验收清单追加**

- `environments/cluster` compose 实机冒烟(doctor 探 nginx;两 api 零调度日志;worker 持锁日志;api 容器 kill 一个后另一 api 继续服务)。

- [ ] **Step 3: configuration / architecture / integrations / testing 双语滚动**

- configuration:`[server] role` 键行(all/api/worker 三值语义 + `LINGTAI_ROLE` env 优先级 + 未知值启动报错);
- architecture:L1 serve 行追加「M49 角色分派:api 无状态副本 ×N + worker 调度器持有者,守卫降位为一库一调度器持有者」;
- integrations:团队部署成员配置注一句 server_url 指 LB 地址(watch/local 照旧);
- testing:bin_e2e 双进程用例条目(PG 容器依赖 + skip-warn)。

- [ ] **Step 4: 全量门槛 + 提交**

```bash
scripts/test-all.sh    # 四段全绿,尾行 EXIT rc=0
git add docs/ config.server.example.toml
git commit -m "docs: M49 集群角色板块滚动(形态 C + role 键 + e2e 条目,双语)"
```

---

## 收尾(控制器面,非实现任务)

- SDD 账本:`.superpowers/sdd/2026-11-25-lingtai-m49-cluster-roles/progress.md`(已建,含 R-M49-0 血统事件:M49 设计档首提交 87bcb54 误落 m48-team-visibility 分支,已 worktree 旁路 cherry-pick 至 main 86807c9,内容逐字节相同,M48 合并时自动消化零冲突)。
- 合并:worktree `/tmp/wt-m49` 分支 `m49-cluster-roles` 完成后按 M47 先例合并 main(合并前核与 M48 线零交集——本计划只动 serve/core pg/cli tests/environments/docs,M48 动 auth/acl 面)。
