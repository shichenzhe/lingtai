# 奥卡姆批 G：MCP 面团队权限 实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** MCP 直连面（serve 的 `/mcp`）改用 REST 面同一套角色判定，普通用户按自己在团队 / 项目库里的角色读写共享库。

**Architecture:** `MemoryBackend` 契约加 `scope_guard`，`search_as` 与 `list_skills` 各加一个可见性视图参数。工具层的三个钳制函数换成新文件 `access.rs` 的两个判定函数；直连形态用 `lingtai_identity::ScopeGuard::for_identity` 构造门并把视图转给门面，网关形态恒回信任态。

**Tech Stack:** Rust（edition 2024）、rmcp 3.12、lingtai-identity / lingtai-store / lingtai-memory；测试 = crate 内 `tokio::test`（SQLite 临时库）与 `lingtai-server` 的 oneshot router 集成测试。

**Spec:** `docs/specs/2026-12-15-occam-g-mcp-team-access.md`

## Global Constraints

- 与用户交流、提交信息、文档、代码注释均用中文；技术术语与代码标识符保持原文。
- 新写与改写的 rustdoc ≤ 3 行；不写里程碑编号与流程词汇。
- 生产文件 < 2000 行；对外 pub trait ≤ 20 个方法（`MemoryBackend` 改后 17 个）。
- 工具名、参数名、工具 `description` 不动（wire 冻结面）；本批零新增依赖。
- 拒绝文案两句（逐字）：scope 入口 `身份无权：当前身份 {user} 对 scope {base} 没有 {needed} 权限`；行级 `身份无权：当前身份 {user} 没有 scope {scope} 的 {needed} 权限，记忆 {id} 不可访问`。`{needed}` 取 `Role::as_str()`。
- `memory_add` 的尾星存储拒绝文案不动。
- `cargo clippy --workspace --all-targets -- -D warnings` 与 `cargo fmt --all -- --check` 必须绿。
- 提交不带署名尾注；不推送、不合并、不 `git pull`。git 命令一律 `git -C <检出路径>`，不设 `GIT_DIR`；每次提交后核对分支名与父提交。

---

### Task 1: 授权门接线（契约、两形态、工具层、供给面、订阅）与既有用例改判

契约签名一变，所有调用点必须同时改才能编译，所以这一整块是一个原子任务。新单测先行（编译失败即红），再接线。

**Files:**
- Create: `crates/lingtai-mcp/src/access.rs`、`crates/lingtai-mcp/src/access_tests.rs`
- Modify: `crates/lingtai-mcp/src/lib.rs`、`crates/lingtai-mcp/src/direct.rs`、`crates/lingtai-mcp/src/rest.rs`、`crates/lingtai-mcp/src/subscription.rs`
- Modify（调用点末位加 `None`）: `crates/lingtai-cli/src/cli/commands/skills.rs:22`；`crates/lingtai-mcp/tests/direct.rs:3079`、`:3121`、`:3128`（`list_skills`）与 `:3326`、`:3335`、`:3345`（`search_as`）；`crates/lingtai-mcp/tests/rest.rs:1853`、`:1881`、`:1917`、`:1939`（`list_skills`）与 `:2528`、`:2541`（`search_as`）
- Modify（既有用例改判）: `crates/lingtai-mcp/src/lib_tests.rs`、`crates/lingtai-server/tests/mcp_identity.rs`、`crates/lingtai-server/tests/oauth_flow.rs`、`crates/lingtai-server/tests/mcp_stateless.rs`、`crates/lingtai-server/tests/acl_matrix.rs`

**Interfaces:**
- Consumes: 规格 §3 的角色表与两句拒绝文案。
- Produces:
  - `MemoryBackend::scope_guard(&self, identity: Option<&MemIdentity>) -> anyhow::Result<lingtai_identity::ScopeGuard>`（契约第 17 个方法）
  - `MemoryBackend::search_as` 第 7 个参数 `view: Option<&ScopeView>`
  - `MemoryBackend::list_skills` 第 3 个参数 `view: Option<&ScopeView>`
  - `MemServer::access(&self, identity: &IdentityPart) -> Result<ScopeGuard, ErrorData>`（私有）
  - `access::authorize_scope`、`access::authorize_row`（`pub(crate)`）

- [ ] **Step 1: 写新单测并登记模块**

新建 `crates/lingtai-mcp/src/access_tests.rs`。辅助函数：

```rust
//! 直连面按角色访问团队库的用例：角色矩阵、private 档位、个人域判主、
//! 超管与无身份零漂移（直调工具方法，SQLite 临时库）。

use super::*;
use crate::direct::DirectBackend;
use lingtai_memory::Lingtai;
use lingtai_store::backend::{Role, Visibility};
use lingtai_types::model::{Memory, MemoryStatus, MemoryType, NewMemory};
use rmcp::model::ErrorCode;
use std::sync::Arc;

fn id(user: &str, is_super: bool) -> IdentityPart {
    IdentityPart(Some(MemIdentity {
        user: user.into(),
        is_super,
    }))
}

async fn server() -> (MemServer, Arc<Lingtai>, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let srv = MemServer::new(
        Arc::new(DirectBackend::with_defaults(lt.clone())),
        "personal:default",
    );
    (srv, lt, dir)
}

/// 底账直造 active 行（种子不经被测工具面）。
async fn seed(lt: &Lingtai, scope: &str, body: &str) -> Memory {
    lt.add(NewMemory {
        type_: MemoryType::Episodic,
        scope: scope.to_string(),
        title: None,
        body: body.to_string(),
        confidence: 0.8,
        status: MemoryStatus::Active,
        tags: vec![],
        sources: vec![],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
    })
    .await
    .unwrap()
}

/// 底账直造一条已触发的提醒行（消费确认的观察前提）。
async fn seed_due_fired(lt: &Lingtai, scope: &str, body: &str) -> Memory {
    let m = lt
        .add(NewMemory {
            type_: MemoryType::Semantic,
            scope: scope.to_string(),
            title: None,
            body: body.to_string(),
            confidence: 0.6,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: Some("2020-01-01T00:00:00Z".into()),
            fired_at: None,
            occurred_at: None,
        })
        .await
        .unwrap();
    lt.store
        .fire_due_triggers(
            std::slice::from_ref(&m.id),
            &chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true),
        )
        .await
        .unwrap();
    m
}

fn search(scope: Option<&str>) -> Parameters<MemorySearchParams> {
    Parameters(MemorySearchParams {
        query: "rolematrix".into(),
        type_: None,
        scope: scope.map(Into::into),
        since: None,
        until: None,
    })
}

fn add(scope: Option<&str>, body: &str) -> Parameters<MemoryAddParams> {
    Parameters(MemoryAddParams {
        r#type: "episodic".into(),
        body: body.to_string(),
        title: None,
        scope: scope.map(Into::into),
        tags: None,
        sources: None,
        confidence: None,
        expires_at: None,
        trigger_at: None,
        occurred_at: None,
    })
}

fn get(id: &str) -> Parameters<MemoryGetParams> {
    Parameters(MemoryGetParams { id: id.into() })
}

fn edit(id: &str) -> Parameters<MemoryEditParams> {
    Parameters(MemoryEditParams {
        id: id.into(),
        body: Some("按角色写入的修正正文。".into()),
        title: None,
        tags: None,
        confidence: None,
    })
}

fn deprecate(id: &str) -> Parameters<MemoryDeprecateParams> {
    Parameters(MemoryDeprecateParams {
        id: id.into(),
        reason: "按角色提出的废弃理由。".into(),
    })
}

fn ack(id: &str) -> Parameters<ReminderAckParams> {
    Parameters(ReminderAckParams { id: id.into() })
}

/// 角色拒绝断言：invalid_params + 「身份无权」+ 所需角色名。
fn assert_denied<T>(res: Result<T, ErrorData>, ctx: &str, needed: &str) {
    let err = res.err().unwrap_or_else(|| panic!("{ctx} 须被拒绝"));
    assert_eq!(err.code, ErrorCode::INVALID_PARAMS, "{ctx} 须 invalid_params");
    assert!(
        err.message.contains("身份无权") && err.message.contains(needed),
        "{ctx} 文案：{}",
        err.message
    );
}

/// 检索命中的 scope 列表（升序，便于比较集合）。
async fn hit_scopes(srv: &MemServer, who: IdentityPart, scope: Option<&str>) -> Vec<String> {
    let mut out: Vec<String> = srv
        .memory_search(search(scope), who)
        .await
        .unwrap()
        .0
        .hits
        .into_iter()
        .map(|h| h.scope)
        .collect();
    out.sort();
    out
}
```

四个用例（接在同一文件里）：

```rust
/// 内部档位的团队库：每个已认证用户可读；写与确认按 ACL 行的角色。
#[tokio::test]
async fn internal_team_is_readable_by_every_user_and_writable_by_role() {
    let (srv, lt, _dir) = server().await;
    let eng_a = seed(&lt, "team:eng", "rolematrix 团队库样本甲").await;
    let eng_b = seed(&lt, "team:eng", "rolematrix 团队库样本乙").await;
    seed(&lt, "personal:alice", "rolematrix 他人库样本").await;
    lt.store
        .set_acl("team:eng", "wanda", Role::Writer)
        .await
        .unwrap();
    lt.store
        .set_acl("team:eng", "omar", Role::Admin)
        .await
        .unwrap();

    // 没有任何授权的 bob：读得到团队库，读不到他人个人库，写不进
    let bob = id("bob", false);
    assert_eq!(
        hit_scopes(&srv, bob.clone(), None).await,
        ["team:eng", "team:eng"],
        "缺省检索 = 本人可见的全部行"
    );
    for scope in ["team:eng", "team:eng*", " team:eng "] {
        assert_eq!(
            hit_scopes(&srv, bob.clone(), Some(scope)).await,
            ["team:eng", "team:eng"],
            "scope {scope:?} 可读"
        );
    }
    assert!(
        srv.memory_get(get(&eng_a.id), bob.clone())
            .await
            .unwrap()
            .0
            .is_some(),
        "团队库的行可读"
    );
    assert_denied(
        srv.memory_search(search(Some("personal:alice")), bob.clone())
            .await,
        "他人个人库检索",
        "reader",
    );
    assert_denied(
        srv.memory_add(add(Some("team:eng"), "rolematrix 被拒写入样本"), bob.clone())
            .await,
        "reader 新增",
        "writer",
    );
    assert_denied(
        srv.memory_edit(edit(&eng_a.id), bob.clone()).await,
        "reader 提案编辑",
        "writer",
    );
    assert_denied(
        srv.memory_deprecate(deprecate(&eng_a.id), bob.clone())
            .await,
        "reader 提案弃用",
        "writer",
    );
    assert_denied(
        srv.reminder_ack(ack(&eng_a.id), bob).await,
        "reader 确认提醒",
        "admin",
    );
    assert_eq!(
        hit_scopes(&srv, id("root", true), None).await,
        ["personal:alice", "team:eng", "team:eng"],
        "超管全库可见"
    );

    // writer：能新增与提案，不能确认提醒
    let wanda = id("wanda", false);
    let added = srv
        .memory_add(add(Some("team:eng"), "rolematrix 写入样本"), wanda.clone())
        .await
        .unwrap()
        .0;
    assert_eq!(added.scope, "team:eng");
    assert_eq!(added.status, "pending", "团队库新增留 pending");
    let proposal = srv
        .memory_edit(edit(&eng_b.id), wanda.clone())
        .await
        .unwrap()
        .0;
    assert_eq!(proposal.status, "pending", "团队库提案留人审");
    assert_eq!(proposal.sources, vec![format!("lt:edit:{}", eng_b.id)]);
    assert_eq!(
        lt.get(&eng_b.id).await.unwrap().unwrap().body,
        "rolematrix 团队库样本乙",
        "目标行正文不被提案改动"
    );
    assert_denied(
        srv.reminder_ack(ack(&eng_a.id), wanda).await,
        "writer 确认提醒",
        "admin",
    );

    // admin：能确认提醒
    let fired = seed_due_fired(&lt, "team:eng", "rolematrix 团队库到期事项").await;
    let acked = srv
        .reminder_ack(ack(&fired.id), id("omar", false))
        .await
        .unwrap()
        .0;
    assert_eq!(acked.acked, 1, "团队 Admin 可确认提醒");
}

/// private 档位的团队库：非成员不可见，成员按成员角色。
#[tokio::test]
async fn private_team_is_closed_to_non_members() {
    let (srv, lt, _dir) = server().await;
    lt.store
        .upsert_scope_meta("team:sec", Visibility::Private, None, None)
        .await
        .unwrap();
    lt.store
        .upsert_team_member("team:sec", "beck", Role::Reader)
        .await
        .unwrap();
    let sec = seed(&lt, "team:sec", "rolematrix 私有团队样本").await;

    assert!(
        hit_scopes(&srv, id("bob", false), None)
            .await
            .is_empty(),
        "非成员的缺省检索看不到 private 团队"
    );
    assert_denied(
        srv.memory_search(search(Some("team:sec")), id("bob", false))
            .await,
        "非成员检索 private 团队",
        "reader",
    );
    assert_denied(
        srv.memory_get(get(&sec.id), id("bob", false)).await,
        "非成员读 private 团队的行",
        "reader",
    );

    let beck = id("beck", false);
    assert_eq!(
        hit_scopes(&srv, beck.clone(), Some("team:sec")).await,
        ["team:sec"],
        "成员可读"
    );
    assert_eq!(hit_scopes(&srv, beck.clone(), None).await, ["team:sec"]);
    assert_denied(
        srv.memory_add(add(Some("team:sec"), "rolematrix 被拒写入样本"), beck)
            .await,
        "reader 成员新增",
        "writer",
    );
}

/// 个人域：他人库没有 ACL 行一律拒绝；有行按行上的角色；尾星仍不可存储。
#[tokio::test]
async fn personal_libraries_stay_private_without_an_acl_row() {
    let (srv, lt, _dir) = server().await;
    let alice_row = seed(&lt, "personal:alice", "rolematrix 他人库样本").await;
    let bob = id("bob", false);

    let own = srv
        .memory_add(add(None, "rolematrix 本人样本"), bob.clone())
        .await
        .unwrap()
        .0;
    assert_eq!(own.scope, "personal:bob", "缺省仍落本人库");
    assert_denied(
        srv.memory_add(add(Some("personal:alice"), "rolematrix 越界样本"), bob.clone())
            .await,
        "写他人个人库",
        "writer",
    );
    let err = srv
        .memory_add(add(Some("personal:bob*"), "rolematrix 尾星样本"), bob.clone())
        .await
        .err()
        .expect("尾星存储须拒绝");
    assert_eq!(err.code, ErrorCode::INVALID_PARAMS);
    assert!(
        err.message.contains("不能以通配值存储"),
        "尾星存储拒绝文案不动：{}",
        err.message
    );
    for bad in ["personal:bo", "personal:bo*", "personal:ale*"] {
        assert_denied(
            srv.memory_search(search(Some(bad)), bob.clone()).await,
            "近名与他人库前缀",
            "reader",
        );
    }
    let star = srv
        .memory_search(search(Some("*")), bob.clone())
        .await
        .err()
        .expect("纯星须拒绝");
    assert!(
        star.message.contains("empty prefix"),
        "纯星沿用查询段的拒绝文案：{}",
        star.message
    );
    let blank = srv
        .memory_search(search(Some("  ")), bob.clone())
        .await
        .err()
        .expect("空白 scope 须拒绝");
    assert!(
        blank.message.contains("must not be empty"),
        "空白 scope 文案：{}",
        blank.message
    );

    // 显式 ACL 行按行上的角色；直连后端的 owner 自查门照旧拦提案
    lt.store
        .set_acl("personal:alice", "bob", Role::Reader)
        .await
        .unwrap();
    assert!(
        srv.memory_get(get(&alice_row.id), bob.clone())
            .await
            .unwrap()
            .0
            .is_some(),
        "有读权的 ACL 行可读他人库"
    );
    assert_denied(
        srv.memory_edit(edit(&alice_row.id), bob.clone()).await,
        "ACL reader 提案他人库",
        "writer",
    );
    lt.store
        .set_acl("personal:alice", "bob", Role::Writer)
        .await
        .unwrap();
    let err = srv
        .memory_edit(edit(&alice_row.id), bob.clone())
        .await
        .err()
        .expect("owner 自查门照旧拦他人个人库的提案");
    assert!(
        err.message.contains("outside operator scope"),
        "owner 自查门文案：{}",
        err.message
    );
}

/// 超管与无身份：scope 原样透传、全库可见、尾星可存（零漂移锚）。
#[tokio::test]
async fn super_and_no_identity_pass_scopes_through_unchanged() {
    let (srv, lt, _dir) = server().await;
    seed(&lt, "personal:alice", "rolematrix 他人库样本").await;
    seed(&lt, "team:eng", "rolematrix 团队库样本").await;
    for who in [id("root", true), IdentityPart(None)] {
        assert_eq!(
            hit_scopes(&srv, who.clone(), None).await,
            ["personal:alice", "team:eng"],
            "全库可见"
        );
        assert_eq!(
            hit_scopes(&srv, who.clone(), Some("personal:alice*")).await,
            ["personal:alice"],
            "尾星原样透传"
        );
        let dto = srv
            .memory_add(add(Some("team:eng*"), "rolematrix 尾星样本"), who.clone())
            .await
            .unwrap()
            .0;
        assert_eq!(dto.scope, "team:eng*", "超管与无身份可存尾星");
        let dto = srv
            .memory_add(add(None, "rolematrix 缺省样本"), who.clone())
            .await
            .unwrap()
            .0;
        assert_eq!(dto.scope, "personal:default", "缺省回填服务端 default_scope");
    }
}
```

在 `crates/lingtai-mcp/src/lib.rs` 末尾的 `#[cfg(test)]` / `mod lib_tests;` 之后登记：

```rust
#[cfg(test)]
mod access_tests;
```

- [ ] **Step 2: 确认新用例是红的**

Run: `cargo test -p lingtai-mcp --lib access_tests`
Expected: 4 个用例里 3 个按行为失败（旧钳制下 `team:eng` 的检索是 invalid_params、缺省检索只回本人库、Writer 写不进团队库等）；零漂移锚 `super_and_no_identity_pass_scopes_through_unchanged` 通过（它在改前改后都该绿）。此时测试文件本身能编译——它只用既有的类型。（实测订正：2026-12-15 首次落笔写成「4 个都失败」，与改前实跑 `1 passed; 3 failed` 不符。）

- [ ] **Step 3: 新建 `crates/lingtai-mcp/src/access.rs`**

```rust
//! MCP 直连面的授权判定：角色取 REST 面同一套 [`ScopeGuard`]，按每个工具
//! 所需的最低角色判 scope 入口与按 id 取到的行。

use crate::err_data;
use lingtai_identity::ScopeGuard;
use lingtai_store::backend::{Role, ScopeSel};
use rmcp::ErrorData;

/// scope 入口。超管与无身份原样透传；普通用户没传 → `None`（跨库检索，
/// 可见性由数据面的行级谓词收口）；传了 → 去首尾空白、校验段语法，再对
/// 尾星剥离后的段基判所需角色。返回交给后端的 scope。
pub(crate) fn authorize_scope(
    requested: Option<&str>,
    guard: &ScopeGuard,
    needed: Role,
) -> Result<Option<String>, ErrorData> {
    let Some(raw) = requested else {
        return Ok(None);
    };
    let Some(user) = guard.user().filter(|_| !guard.is_privileged()) else {
        return Ok(Some(raw.to_string()));
    };
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(ErrorData::invalid_params(
            "parameter `scope` must not be empty; omit it to disable the filter".to_string(),
            None,
        ));
    }
    let sel = ScopeSel::parse(raw).map_err(|e| err_data(e.into()))?;
    let base = match &sel {
        ScopeSel::Exact(s) => s.as_str(),
        ScopeSel::Prefix(p) => p.as_str(),
    };
    match guard.denied(base, needed) {
        None => Ok(Some(raw.to_string())),
        Some(_) => Err(ErrorData::invalid_params(
            format!(
                "身份无权：当前身份 {user} 对 scope {base} 没有 {} 权限",
                needed.as_str()
            ),
            None,
        )),
    }
}

/// 行级入口：对行的 scope 判所需角色（超管与无身份恒放行）。
pub(crate) fn authorize_row(
    guard: &ScopeGuard,
    id: &str,
    scope: &str,
    needed: Role,
) -> Result<(), ErrorData> {
    match guard.denied(scope, needed) {
        None => Ok(()),
        Some(_) => Err(ErrorData::invalid_params(
            format!(
                "身份无权：当前身份 {} 没有 scope {scope} 的 {} 权限，记忆 {id} 不可访问",
                guard.user().unwrap_or_default(),
                needed.as_str()
            ),
            None,
        )),
    }
}
```

- [ ] **Step 4: `lib.rs` 的模块声明、引入与契约**

顶部 rustdoc 末条改为：

```rust
//! - 工具层授权：[`IdentityPart`] 容缺提取（无身份=现状自由），角色判定走
//!   `access::authorize_scope` / `access::authorize_row`（与 REST 面同一套 `ScopeGuard`）。
```

在 `pub mod direct;` 之前加一行 `mod access;`；引入改为：

```rust
use lingtai_identity::ScopeGuard;
use lingtai_store::backend::{Event, Role, ScopeView};
```

契约：`search_as` 在 `until` 之后加参数 `view: Option<&ScopeView>`，rustdoc 末尾补一行「`view` 是行级可见谓词（超管与无鉴权为 `None`）——直连形态转给门面检索，rest 形态由 serve 端按令牌叠加」；`list_skills` 与新增的 `scope_guard` 写成：

```rust
    /// skill 目录面：active procedural 记忆专属列表——`lingtai skills` 目录与
    /// 原生 skills 供给面的后端契约（type=procedural + status=active + TTL 过期行
    /// 隐身，offset=0；limit 由调用方钳制，scope 段语法透传存储层）。
    /// `view` 是行级可见谓词（见 [`Self::search_as`]）。
    async fn list_skills(
        &self,
        scope: Option<&str>,
        limit: u32,
        view: Option<&ScopeView>,
    ) -> anyhow::Result<Vec<MemoryDto>>;
    /// 本次调用的授权门（角色判定与 REST 面同源）：直连形态按身份取快照
    /// 构造，超管与无身份不取快照；网关形态在工具层没有身份，恒回信任态
    /// （授权在 serve 的 REST 面按令牌判）。
    async fn scope_guard(&self, identity: Option<&MemIdentity>) -> anyhow::Result<ScopeGuard>;
```

- [ ] **Step 5: 两形态实现与调用点**

`crates/lingtai-mcp/src/direct.rs`：引入 `use lingtai_identity::{AuthContext, ScopeGuard};`，`use lingtai_store::backend::{Event, MemoryOrder, ScopeView};`；`search` 的委托改为 `self.search_as(query, type_, scope, None, None, None, None).await`；`search_as` 末位加 `view: Option<&ScopeView>`，取数口改 `hybrid_search_outcome(query, &filter, view, 20)`；`list_skills` 末位加 `view`，`list_memories_ranged` 的第 7 个实参由 `None` 改 `view`；新增：

```rust
    async fn scope_guard(&self, identity: Option<&MemIdentity>) -> Result<ScopeGuard> {
        let auth = identity.map(|m| AuthContext {
            user: m.user.clone(),
            is_super: m.is_super,
        });
        Ok(ScopeGuard::for_identity(
            lingtai_store::Store::from_arc(self.lt.store.clone()),
            auth,
        )
        .await?)
    }
```

`crates/lingtai-mcp/src/rest.rs`：引入 `use lingtai_identity::ScopeGuard;`，`use lingtai_store::backend::{Event, ScopeView};`；`search_as` 与 `list_skills` 的末位各加 `_view: Option<&ScopeView>`；新增：

```rust
    async fn scope_guard(&self, _identity: Option<&MemIdentity>) -> Result<ScopeGuard> {
        Ok(ScopeGuard::trusted())
    }
```

调用点（Files 一节列出的十三处）各在末位加 `None`。

`search_as` 加到 8 个参数后超过 clippy 的 7 参上限：契约方法与两形态实现的 `async fn search_as` 上方各加 `#[allow(clippy::too_many_arguments)]`（仓库契约的既有口径，见 `crates/lingtai-store/src/backend/trait_def.rs`）——漏了这一条时 `cargo clippy --workspace --all-targets -- -D warnings` 报 `too_many_arguments (8/7)`。

- [ ] **Step 6: 工具层换判定（`lib.rs`）**

删除 `resolve_scope`、`scope_is_own`、`ensure_row_scope` 三个函数及其 rustdoc，删除 `supply_scope`。`MemServer` 上新增 `access`，`ensure_identity_row` 改为：

```rust
    /// 本次调用的授权门（取法见 [`MemoryBackend::scope_guard`]）。
    async fn access(&self, identity: &IdentityPart) -> Result<ScopeGuard, ErrorData> {
        self.backend
            .scope_guard(identity.0.as_ref())
            .await
            .map_err(err_data)
    }

    /// 目标/持有行的角色预检（行级门共用）：普通用户先经 backend 取行，
    /// 对行的 scope 判所需角色；行不在场 → 直过（not-found 语义由 backend
    /// 既有契约承担）。超管与无身份零后端调用直过。
    async fn ensure_identity_row(
        &self,
        guard: &ScopeGuard,
        id: &str,
        needed: Role,
    ) -> Result<(), ErrorData> {
        if guard.is_privileged() {
            return Ok(());
        }
        if let Some(row) = self.backend.get(id).await.map_err(err_data)? {
            authorize_row(guard, id, &row.scope, needed)?;
        }
        Ok(())
    }
```

七个工具方法都是「取门 → 判定 → 调后端」：

- `memory_search`：

```rust
        let guard = self.access(&identity).await?;
        let scope = authorize_scope(p.scope.as_deref(), &guard, Role::Reader)?;
        let t_owner = identity.0.as_ref().map(|m| m.user.clone());
```

  `search_as` 的末位实参传 `guard.scope_view().as_ref()`。

- `memory_get`：取到行之后 `let guard = self.access(&identity).await?;`，行在场时 `authorize_row(&guard, &params.0.id, &memory.scope, Role::Reader)?`。
- `source_view`：`self.ensure_identity_row(&guard, &params.0.id, Role::Reader).await?;`；记忆指针族条目逐条 `authorize_row(&guard, tid, &row.scope, Role::Reader)?`，保留「超管与无身份不回表」的守卫（写法 `if !guard.is_privileged() && let Some(r) = resp.0.as_ref()`）。
- `memory_add`：

```rust
        let guard = self.access(&identity).await?;
        let scope = match authorize_scope(p.scope.as_deref(), &guard, Role::Writer)? {
            Some(s) => s,
            None if guard.is_privileged() => self.default_scope.clone(),
            None => guard
                .personal_default()
                .unwrap_or_else(|| self.default_scope.clone()),
        };
```

  尾星存储拒绝的守卫改为 `!guard.is_privileged() && scope.contains('*')`，文案不动。
- `memory_edit` / `memory_deprecate`：`self.ensure_identity_row(&guard, &p.id, Role::Writer).await?;`
- `reminder_ack`：`self.ensure_identity_row(&guard, &p.id, Role::Admin).await?;`

供给面：`supply_skills` 的签名改为 `async fn supply_skills(&self, view: Option<&ScopeView>) -> anyhow::Result<Vec<(MemoryDto, String)>>`，首行 `let mems = self.backend.list_skills(None, 200, view).await?;`；四个供给方法里 `let scope = self.supply_scope(&identity)?;` 改为 `let view = self.access(&identity).await?.scope_view();`，`supply_skills(scope.as_deref())` 改为 `supply_skills(view.as_ref())`。

`crates/lingtai-mcp/src/subscription.rs`：起手只留取身份一行（`supply_scope` 调用删除）；循环里取供给面之前先取门：

```rust
                    // 授权门每批重取：成员或档位变更后最迟下一跳生效
                    let view = match srv.access(&identity).await {
                        Ok(guard) => guard.scope_view(),
                        Err(e) => {
                            backoff.fail();
                            tracing::warn!(error = %e, delay_secs = backoff.delay().as_secs(), "订阅批授权门读失败：本跳跳过");
                            continue;
                        }
                    };
```

  `supply_skills(scope.as_deref())` 改为 `supply_skills(view.as_ref())`；文件头注释里「起手读请求身位走 `MemServer::supply_scope` 钳制单点」一条改为「可见性门每批按订阅者身份取授权门（与 skills/list 四方法同口径）」。

修复回合订正（任务审查带出，对应规格 R-G-9 / R-G-10）——Step 6 的两处逐字片段以此为准：

- `source_view`：`backend.source` 之后、记忆指针族循环之前，对非特权调用者加一段——持有行的 scope 反解出属主且不等于会话用户名时，把 `kind == "transcript"` 的条目全部换成 `SourceEntry::missing(&pointer, NOTE_ENDPOINT_404)`（先克隆 `pointer` 再覆盖整条）。
- `memory_add`：`None` 臂改为 `authorize_scope(guard.personal_default().as_deref(), &guard, Role::Writer)?.unwrap_or_else(|| self.default_scope.clone())`。
- `access_tests.rs` 另加四条用例：`shared_personal_library_does_not_expose_transcripts`、`demoted_own_library_blocks_implicit_add`、`tail_star_prefix_stops_at_invisible_rows`、`team_members_act_by_member_role_across_subtree`。

- [ ] **Step 7: 跑新单测**

Run: `cargo test -p lingtai-mcp --lib access_tests`
Expected: 4 个用例 PASS。此时 `lib_tests.rs` 里钉住旧文案的用例会红（文案已变），进入下一步。

- [ ] **Step 8: `lib_tests.rs` 既有用例改判**

- 删除 `mod m76_identity_tests` 里的 `id` 辅助、`resolve_scope_matrix`、`resolve_scope_tail_star_arm`（被测函数已删）；模块分隔注释改为「身份提取器与探针测试」。
- 三份 `assert_clamped`（`m76_direct_clamp_tests`、`m78_operator_gate_tests`、提醒模块）改名 `assert_denied`，文案断言「身份钳制」改「身份无权」，panic 文案「须被身份钳制拒绝」改「须被拒绝」；全文件调用点随改名替换。
- `memory_add_identity_clamps_scope` 改名 `memory_add_gates_scope_by_role`；「通配值存储」一臂改为单独断言文案含「不能以通配值存储」（尾星存储拒绝文案不动）。
- `memory_search_clamp_and_tail_star_wiring` 改名 `memory_search_reads_visible_rows_by_default`：缺省命中数改 2（本人库 + 本人项目库）；`personal:bob*` 仍 2；`personal:bo*` 仍拒；`team:x` 改为成功且 0 命中（内部档位的团队库对已认证用户可读）。
- `memory_get_and_source_view_cross_owner_denied`、`propose_target_clamps`（改名 `propose_target_gates_by_role`）、`operator_gate_identity_aware`、`reminder_ack_clamps_owner_and_links_actor`（改名 `reminder_ack_gates_by_role_and_links_actor`）：断言只随文案变，注释去掉「钳制」措辞。
- 模块级 doc（「六工具身份接线 direct 集成钳制矩阵」）改为按角色访问的口径；模块名 `m76_direct_clamp_tests` 不改（另有两处 doc 引用它）。

- [ ] **Step 9: 服务端既有用例改判**

- `crates/lingtai-server/tests/mcp_identity.rs`：`old_channel_normal_token_clamped` 改名 `old_channel_normal_token_gated_by_role`，`memory_search` 的越界锚从 `scope=team:x` 改到 `scope=personal:carol`，文案断言改「身份无权」；`normal_jwt_identity_flows_to_tools` 的断言文案改为「缺省 scope = 本人可见行（bob 没有团队授权，恰是本人库）」；文件头「七臂矩阵」第 1、2 臂的措辞同步。
- `crates/lingtai-server/tests/oauth_flow.rs`：`full_flow_normal_user_mcp_clamped` 改名 `full_flow_normal_user_mcp_gated_by_role`，同款改判；文件头「语义锚」第一条同步。
- `crates/lingtai-server/tests/mcp_stateless.rs`：`stateless_identity_flows_and_clamps` 改名 `stateless_identity_reads_visible_rows`、`skills_face_clamps_to_personal_bob` 改名 `skills_face_lists_visible_rows_only`——两个用例的断言在新口径下不变，只改名与注释；`listen_supplies_visible_events_only` 的 doc 里「supply_scope 钳 personal:bob」改为「行级可见性视图不含他人库」；文件头同步。
- `crates/lingtai-server/tests/acl_matrix.rs:1410` 起的用例 doc 与断言文案：去掉「身份钳制」「钳制护持」措辞，改为「工具层按角色授权」。

- [ ] **Step 10: 验证**

先 `cargo fmt --all`，再跑：

Run: `cargo test -p lingtai-mcp -p lingtai-cli`；`cargo test -p lingtai-server --test mcp_identity --test oauth_flow --test mcp_stateless --test acl_matrix`；`cargo clippy --workspace --all-targets -- -D warnings`；`cargo fmt --all -- --check`
Expected: 全部通过；clippy 零警告。

- [ ] **Step 11: 提交**

```bash
git add -A
git commit -m "feat(mcp): 直连面按角色访问团队库——与 REST 面同一套授权判定"
```

---

### Task 2: 服务端集成测试（角色矩阵与两面一致）

经真 router 的验证：普通用户带自己的令牌打 `/mcp`，行为与规格 §3.4 一致，并且与同身份的 REST `/api/search` 同答案。

**Files:**
- Create: `crates/lingtai-server/tests/mcp_team_access.rs`

**Interfaces:**
- Consumes: Task 1 之后的工具行为（两句拒绝文案、`invalid_params`）；`common::{DataDir, create_user_via_api}`。

- [ ] **Step 1: 新建测试文件（夹具与辅助）**

```rust
//! MCP 直连面的团队权限集成测试：oneshot 驱动真实 router（多用户模式、
//! sqlite 临时库），普通用户经 `/mcp` 按 ACL / 成员 / 档位读写团队库，
//! 与 REST `/api/search` 同判法；超管、单 token 与无鉴权部署的行为不变。

mod common;

use common::{DataDir, create_user_via_api, rpc_message, stateless_rpc, text_body, tool_payload};

use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::http::{StatusCode, header};
use lingtai_mcp::{DirectBackend, MemServer};
use lingtai_memory::Lingtai;
use lingtai_server::auth::AuthIdentities;
use lingtai_server::{
    AppState, build_router, build_router_with_auth, build_router_with_identities,
};
use lingtai_store::backend::{Role, Visibility};
use lingtai_types::model::{MemoryStatus, MemoryType, NewMemory, NewTranscript};
use lingtai_types::pointer::content_hash16;
use tower::ServiceExt;

/// bootstrap 超管 token（建号与播种用）。
const BOOTSTRAP: &str = "tok-team-access";
/// 播种检索共用关键字（ASCII 词嵌中文正文，jieba 分词）。
const KW: &str = "teamaccess";

struct Fixture {
    app: axum::Router,
    lt: Arc<Lingtai>,
    _dir: DataDir,
}

/// 起服态：`team:eng` 上三条 ACL 行（rita=reader / wanda=writer /
/// omar=admin）；`team:sec` 设 private 档位，beck 是它的 reader 成员。
async fn seeded_state(lt: &Arc<Lingtai>) -> AppState {
    lt.store
        .set_acl("team:eng", "rita", Role::Reader)
        .await
        .unwrap();
    lt.store
        .set_acl("team:eng", "wanda", Role::Writer)
        .await
        .unwrap();
    lt.store
        .set_acl("team:eng", "omar", Role::Admin)
        .await
        .unwrap();
    lt.store
        .upsert_scope_meta("team:sec", Visibility::Private, None, None)
        .await
        .unwrap();
    lt.store
        .upsert_team_member("team:sec", "beck", Role::Reader)
        .await
        .unwrap();
    let backend = Arc::new(DirectBackend::new(
        Arc::clone(lt),
        "personal:default",
        "default",
        None,
    ));
    AppState {
        system_config: Default::default(),
        lt: Arc::clone(lt),
        governance: lingtai_server::governance::GovernanceGate::default(),
        session_summary: lingtai_server::session_summary::GenState::default(),
        mcp: MemServer {
            backend,
            default_scope: "personal:default".into(),
            skills_supply: true,
        },
        ldap: None,
        ldap_verifier: None,
        rate_limiter: None,
        auth_fail: Arc::new(lingtai_server::rate_limit::AuthFailThrottle::new()),
        oauth: None,
        metrics: None,
    }
}

/// 多用户起服 + 四个普通账号（依次 rita / wanda / omar / xu）。
async fn multi() -> (Fixture, [String; 4]) {
    let dir = DataDir::new();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let state = seeded_state(&lt).await;
    let app = build_router_with_identities(
        state,
        Some(AuthIdentities::db_backed(
            Some(BOOTSTRAP.into()),
            Arc::clone(&lt),
        )),
    );
    let [rita, wanda, omar, xu] = [
        create_user_via_api(&app, BOOTSTRAP, "rita", false).await,
        create_user_via_api(&app, BOOTSTRAP, "wanda", false).await,
        create_user_via_api(&app, BOOTSTRAP, "omar", false).await,
        create_user_via_api(&app, BOOTSTRAP, "xu", false).await,
    ];
    (Fixture { app, lt, _dir: dir }, [rita, wanda, omar, xu])
}

/// 单 token（恒超管）与无鉴权两种部署形态，同一套种子。
async fn plain_app(single_token: bool) -> Fixture {
    let dir = DataDir::new();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let state = seeded_state(&lt).await;
    let app = if single_token {
        build_router_with_auth(state, Some(BOOTSTRAP.into()))
    } else {
        build_router(state)
    };
    Fixture { app, lt, _dir: dir }
}

/// 直落一条 active 行，返回 id。
async fn seed(lt: &Lingtai, scope: &str, body: &str, type_: MemoryType) -> String {
    lt.add(NewMemory {
        type_,
        scope: scope.into(),
        title: None,
        body: body.into(),
        confidence: 0.8,
        status: MemoryStatus::Active,
        tags: vec![],
        sources: vec![],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
    })
    .await
    .unwrap()
    .id
}

/// 直落一条已触发的提醒行，返回 id。
async fn seed_due_fired(lt: &Lingtai, scope: &str) -> String {
    let m = lt
        .add(NewMemory {
            type_: MemoryType::Semantic,
            scope: scope.into(),
            title: None,
            body: "团队库的到期事项正文".into(),
            confidence: 0.6,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: Some("2020-01-01T00:00:00Z".into()),
            fired_at: None,
            occurred_at: None,
        })
        .await
        .unwrap();
    lt.store
        .fire_due_triggers(
            std::slice::from_ref(&m.id),
            &chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true),
        )
        .await
        .unwrap();
    m.id
}

/// 底账记忆行数（「被拒的写入不落行」的观察量）。
async fn row_count(lt: &Lingtai) -> usize {
    lt.store
        .list_memories(None, None, None, None, None, 1000, 0)
        .await
        .unwrap()
        .len()
}

async fn req(
    app: &axum::Router,
    method: &str,
    uri: &str,
    auth: Option<&str>,
) -> axum::http::Response<Body> {
    let mut b = Request::builder().method(method).uri(uri);
    if let Some(a) = auth {
        b = b.header(header::AUTHORIZATION, a);
    }
    app.clone()
        .oneshot(b.body(Body::empty()).unwrap())
        .await
        .unwrap()
}

/// 无会话（2026-07-28 代际）的 `/mcp` 请求 → JSON-RPC 消息。
async fn mcp_rpc(
    app: &axum::Router,
    auth: Option<&str>,
    method: &str,
    params: serde_json::Value,
) -> serde_json::Value {
    rpc_message(stateless_rpc(app, auth, method, params).await).await
}

async fn tool_as(
    app: &axum::Router,
    auth: Option<&str>,
    name: &str,
    arguments: serde_json::Value,
) -> serde_json::Value {
    mcp_rpc(
        app,
        auth,
        "tools/call",
        serde_json::json!({ "name": name, "arguments": arguments }),
    )
    .await
}

async fn tool(
    app: &axum::Router,
    auth: &str,
    name: &str,
    arguments: serde_json::Value,
) -> serde_json::Value {
    tool_as(app, Some(auth), name, arguments).await
}

/// tools/call 被拒：invalid_params，返回错误文案。
fn refused(msg: &serde_json::Value) -> String {
    assert_eq!(
        msg["error"]["code"],
        serde_json::json!(-32602),
        "须 invalid_params：{msg}"
    );
    msg["error"]["message"]
        .as_str()
        .expect("error 应有 message")
        .to_string()
}

/// 检索结果的命中 id 集合（升序，便于比较）。
fn hit_ids(payload: &serde_json::Value) -> Vec<String> {
    let mut ids: Vec<String> = payload["hits"]
        .as_array()
        .expect("应有 hits")
        .iter()
        .map(|h| h["id"].as_str().expect("命中应有 id").to_string())
        .collect();
    ids.sort();
    ids
}

fn sorted<const N: usize>(ids: [&str; N]) -> Vec<String> {
    let mut v: Vec<String> = ids.iter().map(|s| s.to_string()).collect();
    v.sort();
    v
}

fn bearer(token: &str) -> String {
    format!("Bearer {token}")
}

/// 直连 `memory_search`（查询恒为 KW）的命中 id 集合；被拒时返回文案。
async fn mcp_search_ids(
    app: &axum::Router,
    auth: &str,
    scope: Option<&str>,
) -> Result<Vec<String>, String> {
    let mut args = serde_json::json!({ "query": KW });
    if let Some(s) = scope {
        args["scope"] = serde_json::json!(s);
    }
    let msg = tool(app, auth, "memory_search", args).await;
    if msg.get("error").is_some() {
        return Err(refused(&msg));
    }
    Ok(hit_ids(&tool_payload(&msg)))
}

/// REST `/api/search`（查询恒为 KW）的命中 id 集合；非 200 时返回状态码。
async fn rest_search_ids(
    app: &axum::Router,
    auth: &str,
    scope: Option<&str>,
) -> Result<Vec<String>, StatusCode> {
    let mut uri = format!("/api/search?q={KW}");
    if let Some(s) = scope {
        uri.push_str("&scope=");
        uri.push_str(s);
    }
    let resp = req(app, "GET", &uri, Some(auth)).await;
    if resp.status() != StatusCode::OK {
        return Err(resp.status());
    }
    let v: serde_json::Value = serde_json::from_str(&text_body(resp).await).unwrap();
    Ok(hit_ids(&v))
}

/// 两面一致：同身份同请求，命中 id 集合相同；REST 403 的地方工具层必须
/// 也是拒绝。
async fn assert_same_as_rest(app: &axum::Router, auth: &str, scope: Option<&str>, ctx: &str) {
    match (
        rest_search_ids(app, auth, scope).await,
        mcp_search_ids(app, auth, scope).await,
    ) {
        (Ok(rest), Ok(mcp)) => assert_eq!(mcp, rest, "{ctx}：两面命中应相同"),
        (Err(status), Err(mcp)) => {
            assert_eq!(status, StatusCode::FORBIDDEN, "{ctx}：REST 侧应是 403");
            assert!(mcp.contains("身份无权"), "{ctx}：工具层应是身份无权：{mcp}");
        }
        (rest, mcp) => panic!("{ctx}：两面判定不一致——REST {rest:?}，工具层 {mcp:?}"),
    }
}

/// skills/list 供给的 skill 名（`lingtai-<id>`）集合，升序。
async fn skill_names(app: &axum::Router, auth: Option<&str>) -> Vec<String> {
    let msg = mcp_rpc(app, auth, "skills/list", serde_json::json!({})).await;
    assert!(msg.get("error").is_none(), "skills/list 应成功：{msg}");
    let mut names: Vec<String> = msg["result"]["skills"]
        .as_array()
        .expect("skills 数组")
        .iter()
        .map(|s| {
            s["frontmatter"]["name"]
                .as_str()
                .expect("skill 应有 name")
                .to_string()
        })
        .collect();
    names.sort();
    names
}
```

- [ ] **Step 2: 写用例（接在同一文件里）**

```rust
/// 两面一致：四个身份 × 缺省检索与四种 scope，直连 `memory_search` 与
/// 同身份的 REST `/api/search` 同答案。
#[tokio::test]
async fn search_matches_rest_for_every_grant() {
    let (fx, [rita, wanda, omar, xu]) = multi().await;
    let eng_a = seed(
        &fx.lt,
        "team:eng",
        &format!("{KW} 团队库样本甲"),
        MemoryType::Semantic,
    )
    .await;
    let eng_b = seed(
        &fx.lt,
        "team:eng",
        &format!("{KW} 团队库样本乙"),
        MemoryType::Semantic,
    )
    .await;
    let rita_own = seed(
        &fx.lt,
        "personal:rita",
        &format!("{KW} rita 本人样本"),
        MemoryType::Semantic,
    )
    .await;
    seed(
        &fx.lt,
        "team:sec",
        &format!("{KW} 私有团队样本"),
        MemoryType::Semantic,
    )
    .await;
    for (name, token) in [
        ("rita", &rita),
        ("wanda", &wanda),
        ("omar", &omar),
        ("xu", &xu),
    ] {
        let auth = bearer(token);
        assert_same_as_rest(&fx.app, &auth, None, &format!("{name} 缺省检索")).await;
        for scope in ["team:eng", "team:eng*", "team:sec", "personal:rita"] {
            assert_same_as_rest(
                &fx.app,
                &auth,
                Some(scope),
                &format!("{name} scope={scope}"),
            )
            .await;
        }
    }
    // 逐项点明（上面的集合比较可能两边都是空集）
    assert_eq!(
        mcp_search_ids(&fx.app, &bearer(&rita), None).await.unwrap(),
        sorted([&eng_a, &eng_b, &rita_own]),
        "reader 缺省检索 = 团队库两条 + 本人一条"
    );
    assert_eq!(
        mcp_search_ids(&fx.app, &bearer(&xu), Some("team:eng"))
            .await
            .unwrap(),
        sorted([&eng_a, &eng_b]),
        "没有任何授权的用户读得到内部档位的团队库"
    );
    assert_eq!(
        mcp_search_ids(&fx.app, &bearer(&wanda), None)
            .await
            .unwrap(),
        sorted([&eng_a, &eng_b]),
        "writer 缺省检索 = 团队库两条"
    );
    assert!(
        mcp_search_ids(&fx.app, &bearer(&xu), Some("personal:rita"))
            .await
            .unwrap_err()
            .contains("身份无权"),
        "他人个人库：工具层拒绝"
    );
    assert_eq!(
        mcp_search_ids(&fx.app, &bearer(&rita), Some("team:eng*"))
            .await
            .unwrap(),
        sorted([&eng_a, &eng_b]),
        "reader 的尾星前缀 = 团队库两条"
    );
    assert_eq!(
        mcp_search_ids(&fx.app, &bearer(&omar), None).await.unwrap(),
        sorted([&eng_a, &eng_b]),
        "admin 缺省检索 = 团队库两条"
    );
    assert_eq!(
        rest_search_ids(&fx.app, &bearer(&xu), Some("personal:rita"))
            .await
            .unwrap_err(),
        StatusCode::FORBIDDEN,
        "他人个人库：REST 403"
    );
}

/// 角色矩阵：reader 与没有任何授权的用户写入口全拒、底账无新行；writer
/// 能新增与提案；admin 能确认提醒。
#[tokio::test]
async fn acl_rows_decide_what_team_members_can_do() {
    let (fx, [rita, wanda, omar, xu]) = multi().await;
    let eng = seed(
        &fx.lt,
        "team:eng",
        &format!("{KW} 团队库样本"),
        MemoryType::Semantic,
    )
    .await;
    let before = row_count(&fx.lt).await;

    for token in [&rita, &xu] {
        let auth = bearer(token);
        for (name, args, needed) in [
            (
                "memory_add",
                serde_json::json!({
                    "type": "semantic", "scope": "team:eng",
                    "body": format!("{KW} 被拒的写入样本正文")
                }),
                "writer",
            ),
            (
                "memory_edit",
                serde_json::json!({ "id": eng, "body": format!("{KW} 被拒的修正正文") }),
                "writer",
            ),
            (
                "memory_deprecate",
                serde_json::json!({ "id": eng, "reason": format!("{KW} 被拒的废弃理由") }),
                "writer",
            ),
            ("reminder_ack", serde_json::json!({ "id": eng }), "admin"),
        ] {
            let msg = refused(&tool(&fx.app, &auth, name, args).await);
            assert!(
                msg.contains("身份无权") && msg.contains(needed),
                "{name}：{msg}"
            );
        }
    }
    assert_eq!(row_count(&fx.lt).await, before, "被拒的写入不落任何行");
    assert_eq!(
        fx.lt.get(&eng).await.unwrap().unwrap().status,
        MemoryStatus::Active,
        "被拒的调用不改目标行状态"
    );

    // 读得到
    let got = tool_payload(
        &tool(
            &fx.app,
            &bearer(&rita),
            "memory_get",
            serde_json::json!({ "id": eng }),
        )
        .await,
    );
    assert_eq!(got["scope"], serde_json::json!("team:eng"));

    // writer：新增与提案都落 pending，目标行不被改动，确认提醒仍拒
    let wanda = bearer(&wanda);
    let added = tool_payload(
        &tool(
            &fx.app,
            &wanda,
            "memory_add",
            serde_json::json!({
                "type": "semantic", "scope": "team:eng", "body": "写手写入的一条样本正文"
            }),
        )
        .await,
    );
    assert_eq!(added["scope"], serde_json::json!("team:eng"));
    assert_eq!(added["status"], serde_json::json!("pending"));
    let proposal = tool_payload(
        &tool(
            &fx.app,
            &wanda,
            "memory_edit",
            serde_json::json!({ "id": eng, "body": format!("{KW} 写手提出的修正正文") }),
        )
        .await,
    );
    assert_eq!(proposal["status"], serde_json::json!("pending"));
    assert_eq!(
        proposal["sources"],
        serde_json::json!([format!("lt:edit:{eng}")])
    );
    assert_eq!(
        fx.lt.get(&eng).await.unwrap().unwrap().body,
        format!("{KW} 团队库样本"),
        "目标行正文不被提案改动"
    );
    // 尾星是查询面语法：过了写权门之后存储值仍不接受
    assert!(
        refused(
            &tool(
                &fx.app,
                &wanda,
                "memory_add",
                serde_json::json!({
                    "type": "semantic", "scope": "team:eng*", "body": "带尾星的写入样本正文"
                }),
            )
            .await
        )
        .contains("不能以通配值存储"),
        "尾星存储须拒"
    );
    let msg = refused(
        &tool(
            &fx.app,
            &wanda,
            "reminder_ack",
            serde_json::json!({ "id": eng }),
        )
        .await,
    );
    assert!(
        msg.contains("身份无权") && msg.contains("admin"),
        "writer 确认提醒须拒：{msg}"
    );

    // admin：确认提醒成功
    let fired = seed_due_fired(&fx.lt, "team:eng").await;
    let acked = tool_payload(
        &tool(
            &fx.app,
            &bearer(&omar),
            "reminder_ack",
            serde_json::json!({ "id": fired }),
        )
        .await,
    );
    assert_eq!(acked["acked"], serde_json::json!(1));
}

/// private 档位的团队库：非成员不可见；成员读得到、按成员角色写。
#[tokio::test]
async fn private_team_is_closed_to_non_members() {
    let (fx, [_rita, _wanda, _omar, xu]) = multi().await;
    let sec = seed(
        &fx.lt,
        "team:sec",
        &format!("{KW} 私有团队样本"),
        MemoryType::Semantic,
    )
    .await;
    let xu = bearer(&xu);
    assert!(
        mcp_search_ids(&fx.app, &xu, None).await.unwrap().is_empty(),
        "非成员的缺省检索看不到 private 团队"
    );
    let msg = refused(
        &tool(
            &fx.app,
            &xu,
            "memory_search",
            serde_json::json!({ "query": KW, "scope": "team:sec" }),
        )
        .await,
    );
    assert!(msg.contains("身份无权") && msg.contains("reader"), "{msg}");
    let msg = refused(&tool(&fx.app, &xu, "memory_get", serde_json::json!({ "id": sec })).await);
    assert!(
        msg.contains("身份无权") && msg.contains("reader"),
        "非成员读 private 团队的行须拒：{msg}"
    );

    let beck = bearer(&create_user_via_api(&fx.app, BOOTSTRAP, "beck", false).await);
    assert_eq!(
        mcp_search_ids(&fx.app, &beck, Some("team:sec"))
            .await
            .unwrap(),
        vec![sec.clone()],
        "成员读得到 private 团队"
    );
    let msg = refused(
        &tool(
            &fx.app,
            &beck,
            "memory_add",
            serde_json::json!({ "type": "semantic", "scope": "team:sec", "body": "成员写不进的样本正文" }),
        )
        .await,
    );
    assert!(
        msg.contains("身份无权") && msg.contains("writer"),
        "成员写不进 private 团队：{msg}"
    );
}

/// 技能供给面跟随可见性：内部档位的团队库人人可见，他人个人库与
/// private 团队只在各自的授权范围内可见。
#[tokio::test]
async fn skills_supply_follows_visibility() {
    let (fx, [_rita, _wanda, _omar, xu]) = multi().await;
    let eng = seed(
        &fx.lt,
        "team:eng",
        "团队库的一条技能正文",
        MemoryType::Procedural,
    )
    .await;
    let rita_skill = seed(
        &fx.lt,
        "personal:rita",
        "他人个人库的技能正文",
        MemoryType::Procedural,
    )
    .await;
    let sec = seed(
        &fx.lt,
        "team:sec",
        "私有团队库的技能正文",
        MemoryType::Procedural,
    )
    .await;
    let name = |id: &str| format!("lingtai-{id}");
    assert_eq!(
        skill_names(&fx.app, Some(&bearer(&xu))).await,
        [name(&eng)],
        "没有任何授权的用户只见到内部档位团队库的技能"
    );
    let beck = bearer(&create_user_via_api(&fx.app, BOOTSTRAP, "beck", false).await);
    assert_eq!(
        skill_names(&fx.app, Some(&beck)).await,
        sorted([&eng, &sec])
            .iter()
            .map(|s| name(s))
            .collect::<Vec<_>>(),
        "成员见到自己团队的技能"
    );
    assert_eq!(
        skill_names(&fx.app, Some(&bearer(BOOTSTRAP))).await,
        sorted([&eng, &rita_skill, &sec])
            .iter()
            .map(|s| name(s))
            .collect::<Vec<_>>(),
        "超管见全域"
    );
    let msg = mcp_rpc(
        &fx.app,
        Some(&bearer(&xu)),
        "skills/get",
        serde_json::json!({ "uri": format!("skill://{}/SKILL.md", name(&rita_skill)) }),
    )
    .await;
    assert_eq!(msg["error"]["code"], serde_json::json!(-32602), "{msg}");
    assert!(
        msg["error"]["message"]
            .as_str()
            .unwrap()
            .contains("skill 不在供给面"),
        "不可见的技能取不到：{msg}"
    );
}

/// 特权形态（多用户部署的超管、单 token、无鉴权）的同一组调用：private
/// 团队与他人个人库都读得到，尾星可存。
#[tokio::test]
async fn privileged_deployments_unchanged() {
    let (fx, [_rita, _wanda, _omar, _xu]) = multi().await;
    let sec = seed(
        &fx.lt,
        "team:sec",
        &format!("{KW} 私有团队样本"),
        MemoryType::Semantic,
    )
    .await;
    let rita_row = seed(
        &fx.lt,
        "personal:rita",
        &format!("{KW} 他人个人库样本"),
        MemoryType::Semantic,
    )
    .await;
    privileged_calls(&fx.app, Some(&bearer(BOOTSTRAP)), &sec, &rita_row).await;
    for single_token in [true, false] {
        let fx = plain_app(single_token).await;
        let sec = seed(
            &fx.lt,
            "team:sec",
            &format!("{KW} 私有团队样本"),
            MemoryType::Semantic,
        )
        .await;
        let rita_row = seed(
            &fx.lt,
            "personal:rita",
            &format!("{KW} 他人个人库样本"),
            MemoryType::Semantic,
        )
        .await;
        let auth = single_token.then(|| bearer(BOOTSTRAP));
        privileged_calls(&fx.app, auth.as_deref(), &sec, &rita_row).await;
    }
}

async fn privileged_calls(app: &axum::Router, auth: Option<&str>, sec: &str, rita_row: &str) {
    let search = tool_as(
        app,
        auth,
        "memory_search",
        serde_json::json!({ "query": KW, "scope": "team:sec" }),
    )
    .await;
    assert_eq!(
        hit_ids(&tool_payload(&search)),
        vec![sec.to_string()],
        "private 团队照常可读"
    );
    let got = tool_payload(
        &tool_as(
            app,
            auth,
            "memory_get",
            serde_json::json!({ "id": rita_row }),
        )
        .await,
    );
    assert_eq!(
        got["scope"],
        serde_json::json!("personal:rita"),
        "他人个人库照常可读"
    );
    let added = tool_payload(
        &tool_as(
            app,
            auth,
            "memory_add",
            serde_json::json!({ "type": "semantic", "scope": "team:eng*", "body": "特权形态可存尾星的样本正文" }),
        )
        .await,
    );
    assert_eq!(
        added["scope"],
        serde_json::json!("team:eng*"),
        "尾星照常可存"
    );
}

/// 他人个人库上的读权不延伸到会话原文（wire 级）：xu 有 `personal:rita` 的
/// reader 行，读 rita 带 `lt:t:` 指针的记忆——持有行返回，会话原文条目是
/// missing 且无 content；库主本人经同一入口回溯得到原文。
#[tokio::test]
async fn shared_personal_library_hides_transcripts() {
    let (fx, [rita, _wanda, _omar, xu]) = multi().await;
    fx.lt
        .store
        .set_acl("personal:rita", "xu", Role::Reader)
        .await
        .unwrap();
    let content = "rita 的会话原文：密钥轮换定在周四。";
    fx.lt
        .capture_transcript(&NewTranscript {
            owner: "rita".into(),
            machine: "mac-r".into(),
            project: "lingtai".into(),
            session_id: "s-r".into(),
            agent: "claude-code".into(),
            content: content.into(),
            untrusted: false,
        })
        .await
        .unwrap();
    let rita_row = fx
        .lt
        .add(NewMemory {
            type_: MemoryType::Episodic,
            scope: "personal:rita".into(),
            title: None,
            body: "rita 的记忆正文。".into(),
            confidence: 0.8,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![format!("lt:t:mac-r:s-r:{}", content_hash16(content))],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
        })
        .await
        .unwrap();

    async fn entry(fx: &Fixture, auth: &str, id: &str) -> serde_json::Value {
        let got = tool_payload(
            &tool(
                &fx.app,
                auth,
                "source_view",
                serde_json::json!({ "id": id }),
            )
            .await,
        );
        assert_eq!(got["memory"]["id"], serde_json::json!(id), "持有行返回");
        got["sources"][0].clone()
    }

    let e = entry(&fx, &bearer(&xu), &rita_row.id).await;
    assert_eq!(e["kind"], "transcript");
    assert_eq!(e["status"], "missing", "他人的会话原文折 missing");
    assert!(e["content"].is_null(), "不出原文");
    let e = entry(&fx, &bearer(&rita), &rita_row.id).await;
    assert_eq!(e["status"], "exact", "库主本人照常回溯");
    assert_eq!(e["content"], serde_json::json!(content));
}
```

- 代码块已按终审修复提交 `6e994d46` 的实际文件回写（第三稿）。来历：原稿照抄编译不过（多余的右花括号、七处漏借用、两处短正文），提交 `44664ebe` 落地；修复回合把请求与解析辅助提进 `tests/common/mod.rs` 并加强六处断言，提交 `423e7603`；整分支终审后补 writer 缺省检索的钉子，提交 `6e994d46`。（格式化后的形态）。两次回写的来历：原稿照抄编译不过——一处多余的右花括号、七处多行调用漏了借用、两处样本正文不到记忆正文的最小长度（10 个字符），逐字誊写的实现者修了这些（提交 `44664ebe`；断言、用例名、常量与拒绝文案没有动）；任务审查后的修复回合把请求与解析辅助提进 `tests/common/mod.rs`（`mcp_rpc` 改为薄包装，`text` / `payload` 改用公共的 `text_body` / `tool_payload`）并加强了六处断言（提交 `423e7603`）。两个代码块拼起来与测试文件逐行相同，块与块相接处对应文件里的一个空行。

- [ ] **Step 3: 跑新用例**

先 `cargo fmt --all`（代码块已是格式化后的形态，这一步应无改动），再

Run: `cargo test -p lingtai-server --test mcp_team_access`
Expected: 6 个用例 PASS。

- [ ] **Step 4: 提交**

提交 `44664ebe`（测试文件）与修复回合 `423e7603`（见上面的回写说明）。

---

### Task 3: 文档两语随动

规格 §四「文档两语」一节的落点。事实以规格 §3 为准；每处先读原句再改，不顺手改别的段落。

**Files（Modify）:** 实际落地 14 个文件 64 处（提交 `af87abdf`；下面的行号是改前的位置）。设计普查漏掉的落点在实施期补上：

- `docs/api.md`：`:477`（OAuth 直连一句）、`:529`（`reminder_ack` 的门）、`:541`（技能供给面的身份钳制一条）、`:544`（错误面的「非本人库」）、`:550`（无会话直连一句）、`:559-566`（工具层一节整体改写）与 `:568`（升级须知）
- `docs/api.zh-CN.md`：`:478`、`:530`、`:542`、`:545`、`:551`、`:560-567` 与 `:569`（与英文逐条对应）
- `docs/architecture.md`：`:15`（`12 MCP tools` → `10 MCP tools`）、`:198` 与 `:271-273`（目录树注释）、`:785`（§4 的门链路引导句）、§4.4 的标题、引言（`:852`）与三条要点（`:854`、`:855`、`:856`）、递延一条（`:860`）、§4.5 的两句（`:868`、`:870`）、`:1150`（§6.7 的供给语义）
- `docs/architecture.zh-CN.md`：`:15`、`:176`、`:236-238`、`:710`、`:773`、`:775`、`:777-779`、`:783`、`:791`、`:793`、`:1070`
- `docs/images/identity-gate.svg` 与 `docs/images/identity-gate.zh-CN.svg`：各五处文字标签（含一处注释）
- `docs/configuration.md:376` 与 `docs/configuration.zh-CN.md:376`（技能供给面一条）
- `docs/integrations.md:31` 与 `docs/integrations.zh-CN.md:31`（http 形态一条）
- `docs/deployment.md:262` 与 `docs/deployment.zh-CN.md:261`（专用普通账号的直连）
- `docs/testing.md:694` 与 `docs/testing.zh-CN.md:691`（stateless 族两处），并在其后登记新增的测试族

**Interfaces:**
- Consumes: 规格 §3（角色表、两句拒绝文案、行为变化表、零漂移面）与 §3.7（升级须知）。

- [x] **Step 1: 落地（控制者执行）**

逐字替换表 64 条（两语），由仓库外的脚本校验后落地：每条旧串在依次应用前面各条之后的文本里必须恰有一处，否则中止。

`docs/api.md` 的工具层一节（`docs/api.zh-CN.md` 逐条对应）：

```markdown
**Tool-layer authorization** — a serve `/mcp` direct-connection session (static token, cookie, or OAuth JWT alike) is authorized by the same role model as the REST face (`ScopeGuard`: explicit ACL rows → team membership → personal ownership → the scope's tier). Nothing is silently rewritten — a denial by role is a tool error `invalid_params` whose message starts with `身份无权` and names the missing role (`reader` / `writer` / `admin`):

- `memory_search`: an absent scope searches every row the session user can see (own library and its project sub-scopes, team/project libraries it can read, another user's personal library opened by an ACL row) — the same answer as REST `/api/search`; an explicit scope is judged on its star-stripped base with the `reader` role (leading/trailing whitespace is trimmed, an empty value is rejected);
- `memory_get` / `source_view`: the holding row — and each memory-pointer entry — needs `reader` on its scope. A `lt:t:` transcript entry resolves only when the holding row sits in the caller's own personal library: a team/project holding row returns it as `missing` (as before), and so does a row in another user's personal library — readable only through an explicit ACL row — so session text stays with its owner (the same owner rule as REST `/api/transcripts`, minus its handoff-note allowance);
- `memory_add`: an absent scope still lands in the caller's own `personal:<user>` and passes the same `writer` gate (an explicit demotion row on the own library denies it); an explicit scope needs `writer` on its base; a trailing star is still not storable;
- `memory_edit` / `memory_deprecate`: the target row needs `writer` (team/project proposals always stay pending for a human reviewer); `reminder_ack`: the target row needs `admin` on its scope. On a personal library, `memory_edit` / `memory_deprecate` / `reminder_ack` additionally pass the owner self-check — an ACL row on another user's personal library does not make its rows editable here (REST does allow it; `memory_add` has no such gate);
- `handoff_get` / `handoff_accept` sit behind the handoff visibility gate (sender / recipient / super admin — anyone else gets `null` / a not-found error, no existence leak), and `handoff_accept` is recipient-only even for a super admin; `handoff_list` narrows to the session user's own notes for non-super-admins;
- super admin / no-auth sessions stay free — zero drift — and the `lingtai local` gateway is unaffected (it carries no tool-layer identity; the REST face judges by the gateway token); the **tool wire (names/parameter shapes/descriptions) is unchanged**.

**Upgrade note — multi-user deployments**: a normal account's direct `/mcp` session used to reach only its own library; it now reaches the team/project libraries by its roles, and a search without a scope crosses libraries. A deployment that relied on the old clamp to keep team libraries away from directly connected Agents must set those libraries to `private` and manage their member lists (ACL rows for project libraries) — the posture the REST face and the gateway have always had.
```

其余各处的新句：

- `api.md:477`：`**usable under clamping**` → `is authorized by the same role model as REST`。
- `api.md:529`：`Gate: row-level identity clamp + operator gate (…)` → 非超管会话对目标行所在 scope 须有 `admin`（与 REST `POST /api/memories/{id}/ack` 同口径）；他人个人库上光有 ACL 行不够，见下面「任务审查后的修复」。
- `api.md:541` 与 `configuration.md:376`：标题 Identity clamping → Visibility；内容改为「见本人库加有读权的团队 / 项目库（与 REST `/api/memories` 同一份行级可见视图）」，不再提 `supply_scope` 与 `resolve_scope`。
- `api.md:544`：`not in the caller's library` → `not visible to the caller`。
- `api.md:550`：`(clamping below)` → `(the role-based authorization below)`。
- `architecture.md`：`:198` 的 `clamping anchor` → `identity`；`:271-273` 目录树注释改为 `tool-layer authorization (MemIdentity … / access.rs judges by role through ScopeGuard)`；`:785` 的 `tool-layer clamp` → `tool-layer authorization`；§4.4 标题改为 `/mcp Direct Connection and Tool-Layer Authorization`，引言的「three-level clamp」改为「role-based tool-layer authorization」，三条要点改写（按 REST 同级端点所需的角色判定 / 直连可用、权限 = 该账号的角色 / 网关不再是团队库的唯一途径），递延一条改为已落地；§4.5 的两句同步；`:1150` 的供给语义改为「可见性跟随调用方的行级可见集」。
- `integrations.md:31`：直连按角色授权，团队 / 项目库可直接读写；网关留给需要 stdio 的客户端。
- `deployment.md:262`：专用普通账号的直连按该账号的角色授权——没有 ACL 行也不是团队成员时只能写本人库，但档位不是 private 的团队 / 项目库仍然读得到；要把某个库挡在外面就设成 private 并管好成员名单。
- `testing.md:694`：`with tool-layer clamping` → `with tool-layer role-based authorization`；`the non-super-admin clamp to personal:<sub>` → `the non-super-admin seeing only rows visible to it`；其后登记「**MCP team-access family** (`tests/mcp_team_access.rs`, 6 cases)」，并带一句单元级矩阵 `crates/lingtai-mcp/src/access_tests.rs`（8 cases）。

计划原稿的两处订正（落笔时没有对码，照抄会写进错的句子）：

- 部署文档的新句原写「没有 ACL 行也不是团队成员时，权限恰好限于它自己的个人库」。读 `lingtai-identity/src/guard.rs` 的 `role_for` 后订正：非 personal 域的共享 scope 对已认证用户缺省是 Reader，这种账号读得到档位不是 private 的团队 / 项目库。
- 工具层一节原写「a denied call … starts with `身份无权`」。空 scope、非法段与尾星存储是参数校验，文案不是这一句；改为「a denial by role」（任务审查后从「an authorization denial」收窄），并补上团队 / 项目库持有行的 `lt:t:` 条目照旧 missing（`DirectBackend::source` 对非 personal 域恒回 missing）。

任务审查后的修复（提交 `6b19cee5`；第二批替换表 33 条，另改 `lingtai-identity` 两处注释）：

- `api.md:529` / `:564` 与中文对应处：他人个人库上光有 ACL 行不够——工具层判过角色之后，个人库上的写面（提案、确认提醒）另过直连后端的 owner 自查门（`DirectBackend::ensure_operator_scope`，文案 `outside operator scope`，与 REST 面不同）。`api.md:559` 的「an authorization denial」收成「a denial by role」。
- `api.md:561`：没传 scope 的检索范围补上「经 ACL 行开放的他人个人库」，「本人的项目库」改用现行叫法「项目子 scope」；`api.md:562`：「与 REST `/api/transcripts` 同答」收成「同一条属主规则，但没有它的交接单窄放行」。
- `architecture.md:1153`（中文 `:1073`）：订阅通道里「listen 起手走 supply-scope 身份链」点名了已删除的符号（连字符写法，终扫没抓到），改为「每批按订阅者身份重取授权门」；`:1152` 的 `per-owner filtering` 改为 `per-caller visibility filtering`；路线图里「Per-tool identity at the MCP session layer」标为已落地；§4.4 的「role table」改为「per-tool roles」，`invalid_params` 补反引号；目录树里 `access.rs` 改成与同括号内其他文件一致的「文件名（说明）」形态。
- `deployment.md:138`（中文 `:138`）：升级须知系列补批 G 一条；`:262` 与 `api.md:568` 的「管好成员名单」补括注——private 的项目库只能靠 ACL 行开放。
- 规格：§3.4「访问他人个人库」一行订正（写面另过 owner 自查门，以代码与 R-G-3 为准）；没传 scope 的检索范围与升级须知两处括注同步；§七 追加第 13、14 条（`oauth_flow.rs` / `serve.rs` 各留一份本地 SSE 解析、门链路图里早于本批的旧标签）。
- `crates/lingtai-identity/src/context.rs` 与 `middleware.rs` 的两处注释：「scope/owner 钳制的锚」改述为「MCP 工具层按角色授权时的身份」（`middleware.rs` 那段说明压到 3 行）。

- [x] **Step 2: 终扫**

Run: `grep -rn -i -E "identity clamp|Identity clamping|身份钳制|工具层钳制|钳制锚|三级钳制|被钳制|受钳制|resolve_scope|supply_scope|usable under clamping|clamping below|clamping anchor|three-level clamp|tool-layer clamp|MCP surface clamp|scope clamping|细粒度钳制|Fine-grained scope|MCP 面钳制|supply-scope|per-owner|钳制锚|钳制的锚|surface clamp"`，范围是现行板块两语、README 两语、`docs/images/*.svg` 与 `crates/lingtai-identity/src`、`crates/lingtai-mcp/src` 的注释；另扫 `resolve_scope|supply_scope` 在 `docs/*.md`、`README*.md`、`integrations`、`crates` 的命中。

Expected（实测）：只剩两处——`docs/milestones.md:88` 的里程碑行（历史记档），与 `docs/api.md:479` 的 OAuth「fine-grained scopes」（外部授权服务器的 OAuth scope，与本批无关）；已删除的符号在现行板块零残留。`docs/specs/`、`docs/archive/`、`docs/superpowers/` 是过程记录，不在终扫范围。两份 SVG 经 `xmllint --noout` 良构。transcripts 段通道注释里的「身份钳制底线」与 `memory_add` 的尾星存储拒绝文案按规格不动。

- [x] **Step 3: 提交**

提交 `af87abdf`（父 `a1168bf9`，只含上述 14 个文件）；任务审查后的修复见提交 `6b19cee5`。

---

### Task 4: 行为门、全量门与收口（控制者执行）

**Interfaces:**
- Consumes: Task 1–3 的尖端；改前对照二进制（批 F 尖端 `4a6edb52` 的发布版，另存在仓库外）。

- [x] **Step 1: 行为门 G1 / G2（确定性探针，真 serve）**——实测（最终尖端 `dff5b365` 的发布版重跑）：G1 63 项、G2 18 项、零漂移 4 项，0 项未过；团队 admin 确认 PASS；改前对照在批 F 尖端的二进制上同脚本跑过（只作记录）。

多用户模式、SQLite、bootstrap 超管 token + `POST /api/users` 建号；经 `PUT /api/acl/{scope}`、`PUT /api/teams/{team}/members/{user}`、`PUT /api/scope-meta/{scope}` 播种授权。改前、改后两个二进制各跑一遍同一脚本，读数落仓库外的文件。

Expected: 按账本的预登记判定——G1 逐项相等、G2 全部断言通过；改前对照只作记录。

- [x] **Step 2: 行为门 G3（真客户端）**——实测（`b1ffea6e` 的发布版）：正例 3 / 3（三次都经不带 scope 的跨库检索）、负例 3 / 3（底账零新增、文案为身份无权）；其后唯一的生产改动是 `memory_get` 取快照顺序（无行为差），不重跑。

无头 Claude Code 直连 `/mcp`（配方见项目记忆 `claude-headless-behavior-gate-recipe`）：带一个只有读权的团队库令牌问只在团队库里的事实，3 次；让它在只有读权的库里写一条，3 次。跑之前在聊天里报估时与费用。

Expected: 两项都是 3 / 3。真模型门跑的期间不跑 cargo。

- [x] **Step 3: 全量门与验收**——实测：全量门 2349 / 101 / 0 / 0（930 秒）；验收 ALL PASS（38 秒，`LINGTAI_ACCEPT_PG_DSN` 指私有库）。`static/` 与 Web 路由没动，浏览器级不触发。

Run: `scripts/test-all.sh`（私有 PG 库、LDAP 测试容器当闸门用、与别的会话排队；日志落仓库外）；`scripts/accept-m3.sh`
Expected: 尾行 `== test-all EXIT rc=0 ==`；验收 ALL PASS。`static/` 与 Web 路由没动，浏览器级不触发。

- [x] **Step 4: 收口记档**——规格 §八 滚动填写（含提交序列、改判、读数与审查轨迹）；`docs/testing.md` 两语补 §2.8 与全量标准句；specs 索引与总账的批 G 行改已收口；本步勾选。

规格 §八 滚动填写；`docs/testing.md` 两语补行为门读数与全量标准句校准；`docs/specs/README.md` 与总账的批 G 行改为已收口、停在合并确认点；实施计划的步骤勾选。读数一律取自脚本输出。

- [x] **Step 5: 提交并停在合并确认点**——本收口提交；不合并、不推送，向用户报告读数与待裁定项。

不合并、不推送；向用户报告读数与待裁定项。
