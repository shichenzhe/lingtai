# 批 M：导出为压缩包（OKF 树形）实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `GET /api/export` 与 `GET /api/users/{u}/export` 支持以单个 ZIP 附件下载 OKF 树形结构（scope→目录 + INDEX.md + transcripts 子树）；前端导出页加形态单选。

**Architecture:** 渲染单点不动——`lingtai-store::export` 新增纯函数 `memory_tree_entries` / `transcript_entries`（磁盘写与 zip 装配共用），zip 装配 `zip_tree` 也在 store（`zip` crate，仅 deflate）；server 两个 handler 各加一个分支；前端加 radio + i18n 双语键 + ui-verify 断言。

**Tech Stack:** Rust workspace（edition 2024 / Rust 1.91）、axum、`zip` crate（default-features=false, features=["deflate"]）、静态前端（vanilla JS + i18n.js）、scripts/ui-verify。

**Spec:** `docs/archive/specs/2026-12-17-export-zip-okf-tree.md`（本计划从它论证；冲突以 spec 为准）

## Global Constraints

- 双后端等价铁则不变——本批零 schema 变化、零 SQL，store 测试不需要 PG 臂；全量门跑全套（test-all 四段）。
- 平铺 md 面与 jsonl 面缺省行为**逐字节不变**（现有测试不许改断言）。
- `lingtai-store` 契约（Backend trait）不动——纯函数都在 `export.rs` 文件内。
- 生产文件 < 2000 行；注释 rustdoc ≤ 3 行（是什么 + 非显然为什么）；无里程碑编号考古注释（「批 M」字样不进代码注释）。
- 用户可见文案双语 + locales 键集守卫测试随动（`tests/static_ui.rs` 的三件守卫必须保持绿）。
- git 提交信息中文；每任务一提交（或按步骤内注明的拆分）；提交后核对分支、父提交、status。
- 测试只测行为不测私有细节；`zip_tree` 的 root 防御是行为，要测。
- 工作树 `/private/tmp/lt-export-zip-wt`；构建一律 `CARGO_TARGET_DIR=/private/tmp/lt-export-zip-target`（本批专用缓存，不与任何其它检出共用）；cargo 命令在临时目录跑时用 `bash -lc` 封装（zsh 不分词）。

---

### Task 1: store 纯函数与 zip 装配（渲染单点）

**Files:**
- Modify: `crates/lingtai-store/src/export.rs`（`write_memory_tree` 重构 + 三个新函数 + tests）
- Modify: `Cargo.toml`（workspace dependencies 加 zip）、`crates/lingtai-store/Cargo.toml`（引 zip）

**Interfaces:**
- Consumes: 现有 `memory_md` / `transcript_md` / `scope_dir` / `transcript_owner_dir` / `label`（全在本文件内，签名不变）。
- Produces: `pub type TreeEntry = (String, String)`；`pub fn memory_tree_entries(mems: &[Memory]) -> Vec<TreeEntry>`；`pub fn transcript_entries(rows: &[TranscriptRecord], max_chars: usize) -> Vec<TreeEntry>`；`pub fn zip_tree(entries: &[TreeEntry], root: &str) -> anyhow::Result<Vec<u8>>`。Task 2/3 按这三个名字消费。

- [ ] **Step 1: 加依赖（先做，好让测试能编译）**

workspace `Cargo.toml` 的 `[workspace.dependencies]` 加：

```toml
zip = { version = "<cargo 解析的兼容版>", default-features = false, features = ["deflate"] }
```

做法：`cargo add zip --no-default-features --features deflate -p lingtai-store`（会写进 crate toml 并带解析到的版本），然后把该行挪进 workspace 依赖、crate 里改 `zip.workspace = true`（仓内其它依赖同款形态）。若最新版与 rust 1.91 冲突，回退 `cargo add zip@2 --no-default-features --features deflate -p lingtai-store`。记录最终解析到的版本号进任务报告。

- [ ] **Step 2: `export.rs` 三个新函数 + 重构 `write_memory_tree`**

文件头 use 区补 `use std::io::Write as _;`（zip 的 `write_all`）。模块 doc 注释「Markdown 导出（逃生舱）」一段末尾补一句：zip 下载面与磁盘面共用同一树渲染单点（`memory_tree_entries`）。

`write_memory_tree` 整体替换为（磁盘行为与报错文案逐字节不变）：

```rust
fn write_memory_tree(mems: &[Memory], out: &Path) -> Result<()> {
    std::fs::create_dir_all(out).with_context(|| format!("create export dir {}", out.display()))?;
    for (rel, content) in memory_tree_entries(mems) {
        let path = out.join(&rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("create memory dir {}", parent.display()))?;
        }
        std::fs::write(&path, content).with_context(|| format!("write {}", path.display()))?;
    }
    Ok(())
}
```

在 `write_memory_tree` 之后插入三个函数（顺序：TreeEntry → memory_tree_entries → transcript_entries → zip_tree）：

```rust
/// 相对根的树条目：路径（`/` 分隔）+ 文件全文。目录树写盘与 zip 装配共用。
pub type TreeEntry = (String, String);

/// 记忆行集 → 树条目（[`write_memory_tree`] 与 REST zip 面共用的渲染单点）：
/// scope→目录映射、每行一个 `<rel>/memories/<id>.md`，末尾追加根
/// `INDEX.md`（一行一条 `- <label> — <rel>/memories/<id>.md`，行序 =
/// 入参行序——list 面的 modified 降序；空集 = 空文件）。不可映射 scope
/// 跳过并 warn（与磁盘面同口径同文案）。
pub fn memory_tree_entries(mems: &[Memory]) -> Vec<TreeEntry> {
    let mut entries: Vec<TreeEntry> = Vec::with_capacity(mems.len() + 1);
    let mut index_lines: Vec<String> = Vec::with_capacity(mems.len());
    for m in mems {
        let Some(rel) = scope_dir(&m.scope) else {
            tracing::warn!(memory_id = %m.id, scope = %m.scope, "skip export: unmappable scope");
            continue;
        };
        entries.push((format!("{rel}/memories/{}.md", m.id), memory_md(m)));
        index_lines.push(format!("- {} — {rel}/memories/{}.md", label(m), m.id));
    }
    let body = if index_lines.is_empty() {
        String::new()
    } else {
        index_lines.join("\n") + "\n"
    };
    entries.push(("INDEX.md".to_string(), body));
    entries
}

/// transcripts 行集 → 树条目（`transcripts/<owner>/<id>.md`）；owner 防御
/// 与磁盘面同口径（空、含分隔符 → 跳过并 warn）。
pub fn transcript_entries(rows: &[TranscriptRecord], max_chars: usize) -> Vec<TreeEntry> {
    let mut entries: Vec<TreeEntry> = Vec::with_capacity(rows.len());
    for t in rows {
        let Some(owner_dir) = transcript_owner_dir(&t.owner) else {
            tracing::warn!(transcript_id = %t.id, owner = %t.owner, "skip export: unmappable owner");
            continue;
        };
        entries.push((
            format!("transcripts/{owner_dir}/{}.md", t.id),
            transcript_md(t, max_chars),
        ));
    }
    entries
}

/// 条目集 → ZIP 字节：顶层目录 `root/` 单层包裹（解包不成一片散文件），
/// 目录条目显式建（解包器友好）。`root` 须为单个普通路径段（非空、
/// 不含分隔符、不 `.` 开头）——调用方固定形态，这里是防御。
pub fn zip_tree(entries: &[TreeEntry], root: &str) -> Result<Vec<u8>> {
    if root.is_empty() || root.starts_with('.') || root.contains(['/', '\\']) {
        anyhow::bail!("zip root must be a single plain path segment, got {root:?}");
    }
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    let mut dirs: Vec<String> = Vec::new();
    for (rel, _) in entries {
        let mut dir = format!("{root}/{rel}");
        while let Some(i) = dir.rfind('/') {
            dir.truncate(i);
            if !dirs.contains(&dir) {
                dirs.push(dir.clone());
            }
        }
    }
    dirs.sort();
    for d in &dirs {
        zip.add_directory(d, opts)
            .with_context(|| format!("zip add dir {d}"))?;
    }
    for (rel, content) in entries {
        let full = format!("{root}/{rel}");
        zip.start_file(full.as_str(), opts)
            .with_context(|| format!("zip start file {full}"))?;
        zip.write_all(content.as_bytes())
            .with_context(|| format!("zip write {full}"))?;
    }
    let w = zip.finish().context("zip finish")?;
    Ok(w.into_inner())
}
```

（若 cargo 解析的 zip 版本 API 与此有出入——`SimpleFileOptions` / `start_file` / `finish()` 是稳定面，按实际 API 微调；微调幅度写进报告。）

- [ ] **Step 3: 测试（同文件 `mod tests` 内追加）**

Memory 的构造照抄本文件既有测试（`memory_md_frontmatter_key_order_stable` 里的全字段字面量）；TranscriptRecord 的构造先 `grep -rn "TranscriptRecord {" crates/*/tests crates/*/src | head` 找既有形态照抄。

```rust
    fn mem(id: &str, scope: &str, body: &str) -> Memory {
        Memory { id: id.into(), type_: MemoryType::Episodic, scope: scope.into(), title: None,
            body: body.into(), confidence: 0.5, status: MemoryStatus::Active, tags: vec![], sources: vec![],
            created_at: "2026-01-01T00:00:00.000000000Z".into(), modified_at: "2026-01-02T00:00:00.000000000Z".into(),
            last_accessed_at: None, expires_at: None, trigger_at: None, fired_at: None,
            occurred_at: "2026-01-01T00:00:00.000000000Z".into(), pinned: false }
    }

    #[test]
    fn memory_tree_entries_layout_index_and_skip() {
        let mems = vec![
            mem("01a", "personal:hjx", "甲"),
            mem("01b", "team:x", "乙"),
            mem("01c", "weird:scope", "丙"),
        ];
        let es = memory_tree_entries(&mems);
        let paths: Vec<&str> = es.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(
            paths,
            vec!["personal/hjx/memories/01a.md", "team/x/memories/01b.md", "INDEX.md"],
            "布局：scope→目录 + 末尾 INDEX.md；不可映射 scope 跳过"
        );
        let index = &es.last().unwrap().1;
        assert_eq!(index.lines().count(), 2, "INDEX 行序 = 入参行序，跳过行不进 INDEX");
        assert!(index.contains("- 甲 — personal/hjx/memories/01a.md"));
        assert!(index.contains("team/x/memories/01b.md"));
        assert!(!index.contains("01c"));
        assert_eq!(es[0].1, memory_md(&mems[0]), "文件全文 = memory_md 逐字节");
    }

    #[test]
    fn memory_tree_entries_empty_only_index() {
        let es = memory_tree_entries(&[]);
        assert_eq!(es.len(), 1);
        assert_eq!(es[0].0, "INDEX.md");
        assert_eq!(es[0].1, "", "空集 = 空 INDEX（与磁盘面一致）");
    }

    #[test]
    fn transcript_entries_paths_and_owner_skip() {
        let mk = |id: &str, owner: &str| TranscriptRecord { /* 照既有测试构造补全字段 */ };
        let rows = vec![mk("t1", "hjx"), mk("t2", ""), mk("t3", "bad/owner")];
        let es = transcript_entries(&rows, 0);
        let paths: Vec<&str> = es.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(paths, vec!["transcripts/hjx/t1.md"], "空 owner 与含分隔符的跳过");
        assert_eq!(es[0].1, transcript_md(&rows[0], 0), "全文 = transcript_md 逐字节");
    }

    #[test]
    fn zip_tree_round_trip_and_root_guard() {
        let entries = vec![
            ("personal/hjx/memories/01a.md".to_string(), "甲".to_string()),
            ("INDEX.md".to_string(), "- 甲 — personal/hjx/memories/01a.md\n".to_string()),
        ];
        let bytes = zip_tree(&entries, "lingtai-export-x").unwrap();
        assert_eq!(&bytes[..4], b"PK\x03\x04", "zip 魔数");
        let mut z = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
        let names: Vec<String> = (0..z.len()).map(|i| z.by_index_raw(i).unwrap().name().to_string()).collect();
        assert!(names.iter().any(|n| n == "lingtai-export-x/INDEX.md"));
        assert!(names.iter().any(|n| n == "lingtai-export-x/personal/hjx/memories/01a.md"));
        assert!(names.iter().any(|n| n == "lingtai-export-x/personal/hjx/memories/"), "目录条目显式在场");
        let mut s = String::new();
        std::io::Read::read_to_string(&mut z.by_name("lingtai-export-x/personal/hjx/memories/01a.md").unwrap(), &mut s).unwrap();
        assert_eq!(s, "甲");
        assert!(zip_tree(&entries, "").is_err(), "root 防御：空");
        assert!(zip_tree(&entries, "a/b").is_err(), "root 防御：分隔符");
        assert!(zip_tree(&entries, "../x").is_err(), "root 防御：. 开头（含越出意图）");
    }
```

- [ ] **Step 4: 验证与提交**

```bash
cd /private/tmp/lt-export-zip-wt
CARGO_TARGET_DIR=/private/tmp/lt-export-zip-target cargo test -p lingtai-store 2>&1 | tail -5
CARGO_TARGET_DIR=/private/tmp/lt-export-zip-target cargo clippy -p lingtai-store --all-targets -- -D warnings
cargo fmt --all -- --check
git -C /private/tmp/lt-export-zip-wt add -A && git -C /private/tmp/lt-export-zip-wt commit -m "feat(store): 导出树渲染单点化——memory_tree_entries/transcript_entries/zip_tree，磁盘面改消费条目单点（行为逐字节不变）；zip 装配（zip crate，仅 deflate）"
```

Expected: 既有测试全绿（`export_purge`、facade 面不红）+ 新四测绿；clippy/fmt 干净。

---

### Task 2: `GET /api/export?archive=zip`（库级 zip 下载面）

**Files:**
- Modify: `crates/lingtai-server/src/api/export.rs`
- Test: `crates/lingtai-server/tests/export.rs`

**Interfaces:**
- Consumes: Task 1 的 `memory_tree_entries` / `transcript_entries` / `zip_tree`（`lingtai_store::export` 路径）。
- Produces: `archive=zip` 响应契约（application/zip + attachment 文件名 `lingtai-export-<ts>.zip` + zip 内顶层目录 `lingtai-export-<ts>/`）；非法 `archive` 值 400 `{"error": "parameter `archive` accepts `zip`; got …"}`。

- [ ] **Step 1: 参数与校验**

`ExportQuery` 加字段 `archive: Option<String>`（带一行 rustdoc：zip 形态旗）。文件 use 区加 `use axum::Json;`。加归一函数（users.rs `export_format` 同款惯例，缺席 ≠ 非法）：

```rust
/// `archive` 归一：键缺席 → 平铺 md 缺省（逐字节不变）；`zip` → zip 面；
/// 显式空串 / 纯空白 / 未知值 → Err（400 指路——users 面 `export_format`
/// 同款惯例：拼错立即可见，不静默折回缺省）。
fn archive_kind(raw: Option<&str>) -> std::result::Result<Option<&'static str>, String> {
    match raw {
        None => Ok(None),
        Some(s) => match s.trim() {
            "zip" => Ok(Some("zip")),
            other => Err(other.to_string()),
        },
    }
}
```

`export_download` 开头（`user_management_denied` 门之后、scope 解析之前）加：

```rust
    let archive = match archive_kind(q.archive.as_deref()) {
        Ok(a) => a,
        Err(got) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({
                    "error": format!("parameter `archive` accepts `zip`; got {got:?}")
                })),
            )
                .into_response();
        }
    };
```

- [ ] **Step 2: zip 分支**

在 mems / transcripts 都取到之后、`let now = chrono::Utc::now();` 平铺拼装之前插入（平铺路径不动一字）：

```rust
    if archive == Some("zip") {
        let mut entries = lingtai_store::export::memory_tree_entries(&mems);
        entries.extend(lingtai_store::export::transcript_entries(&transcripts, max_chars));
        let root = format!("lingtai-export-{}", now.format("%Y%m%d-%H%M%S"));
        let bytes = match lingtai_store::export::zip_tree(&entries, &root) {
            Ok(b) => b,
            Err(e) => {
                tracing::error!(error = %e, "zip export assembly failed");
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(serde_json::json!({ "error": "zip assembly failed" })),
                )
                    .into_response();
            }
        };
        return (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "application/zip".to_string()),
                (
                    header::CONTENT_DISPOSITION,
                    format!("attachment; filename=\"{root}.zip\""),
                ),
            ],
            bytes,
        )
            .into_response();
    }
```

（注意 `now` 在平铺段已有——zip 分支直接复用它，别重复声明；`root` 用它构造后平铺段的 `filename` 不受影响。）

- [ ] **Step 3: 测试（`tests/export.rs` 追加；播种与请求姿势照抄该文件既有用例——看 `export_md_…` 类用例怎么种记忆、怎么带 bootstrap token）**

```rust
#[tokio::test]
async fn export_archive_zip_okf_tree() {
    // 种两条：personal:<u> 一条 + team:x 一条（照既有播种姿势）。
    // GET /api/export?archive=zip（超管 token）→
    // 断言：200；Content-Type application/zip；Content-Disposition filename 以 .zip 结尾；
    // body 前 4 字节 = PK\x03\x04；ZipArchive 解开：
    //   含 `<root>/INDEX.md`、`<root>/personal/<u>/memories/<id>.md`（内容含 memory_md 的 frontmatter `type:`）、
    //   含 `<root>/team/x/memories/<id>.md`。
}

#[tokio::test]
async fn export_archive_zip_scope_filter_and_transcripts() {
    // 种两个 scope 的记忆 + 一段 transcript（照 with_transcripts 既有用例的播种）。
    // GET /api/export?archive=zip&scope=personal:<u>&with_transcripts=1 →
    // 断言：zip 条目只含被选 scope 的记忆文件；含 transcripts/<owner>/<id>.md。
}

#[tokio::test]
async fn export_archive_bad_value_400() {
    // GET /api/export?archive=exe → 400；body JSON 的 error 含 "accepts `zip`" 与 "exe"。
}
```

（写成可编译的真实断言；ZipArchive 读法照 Task 1 Step 3 的 round-trip 用例。`<root>` 从 Content-Disposition 文件名反解：`lingtai-export-<ts>` 去掉 `.zip`。）

- [ ] **Step 4: 验证与提交**

```bash
CARGO_TARGET_DIR=/private/tmp/lt-export-zip-target cargo test -p lingtai-server --test export 2>&1 | tail -4
CARGO_TARGET_DIR=/private/tmp/lt-export-zip-target cargo clippy -p lingtai-server --all-targets -- -D warnings
cargo fmt --all -- --check
git add -A && git commit -m "feat(server): GET /api/export 增 archive=zip——OKF 树形打包下载（scope/底账/截断参数照常生效），非法值 400；平铺 md 缺省逐字节不变"
```

---

### Task 3: `GET /api/users/{u}/export?format=zip`（per-user zip 面）

**Files:**
- Modify: `crates/lingtai-server/src/api/users.rs`（`export_format` 白名单 + `users_export` 的 zip 分支 + 400 文案）
- Test: `crates/lingtai-server/tests/user_export_purge.rs`

**Interfaces:**
- Consumes: Task 1 同三函数；既有 `export_user_data` 投影、`export_filename_safe`。
- Produces: `format=zip` 响应契约（`application/zip`、文件名 `lingtai-export-<safe>.zip`、zip 内顶层目录 `lingtai-export-<safe>/`、`max_chars = 0` 同 md 面）；未知 format 仍 400 且文案更新。

- [ ] **Step 1: 白名单与 400 文案**

`export_format` 的 match 加 `"zip" => Some("zip")`（保持注释约定：白名单值 → 纯旗）；`users_export` 里 400 的 error 文案改为 `parameter \`format\` accepts \`jsonl\`, \`md\`, or \`zip\`; got …`（`spec` 注释段 `format=jsonl|md` 的 rustdoc 同步为 `format=jsonl|md|zip` 并补一句 zip 面）。

- [ ] **Step 2: zip 分支**

`users_export` 里 `let (content_type, filename_ext, body) = match fmt {` 的 `"md"` 分支之后加（jsonl 分支不动一字）：

```rust
        "zip" => {
            let mut entries = lingtai_store::export::memory_tree_entries(&bundle.memories);
            entries.extend(lingtai_store::export::transcript_entries(
                &bundle.transcripts,
                0,
            ));
            let root = format!("lingtai-export-{safe}");
            let bytes = match lingtai_store::export::zip_tree(&entries, &root) {
                Ok(b) => b,
                Err(e) => {
                    tracing::error!(error = %e, "zip user export assembly failed");
                    return (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Json(serde_json::json!({ "error": "zip assembly failed" })),
                    )
                        .into_response();
                }
            };
            ("application/zip", "zip", axum::body::Body::from(bytes))
        }
```

（响应组装尾部已有 `format!("attachment; filename=\"lingtai-export-{safe}.{filename_ext}\"")`——zip 形态自然得到 `lingtai-export-<safe>.zip`，不用改尾段。）

- [ ] **Step 3: 测试（`tests/user_export_purge.rs`；姿势照 `export_md_frontmatter_and_content`〔342 行〕与 `export_permission_matrix_and_validation`〔396 行〕既有用例）**

- `format=zip` 用例：种 u1 的记忆 + transcript（照 md 用例播种），`/api/users/u1/export?format=zip` → 200、`application/zip`、文件名 `lingtai-export-u1.zip`、PK 魔数；解开断言：`lingtai-export-u1/personal/u1/memories/<id>.md`、`lingtai-export-u1/transcripts/u1/<id>.md`、`lingtai-export-u1/INDEX.md` 在场；若夹具种了他人/共享 scope 数据，断言其**不在**条目里（他人零混入）。
- 400 文案用例（若 396 行的校验用例里已有 format 校验断言，更新其期望串为含 zip 的三值文案并补 `format=bogus` 仍 400）。

- [ ] **Step 4: 验证与提交**

```bash
CARGO_TARGET_DIR=/private/tmp/lt-export-zip-target cargo test -p lingtai-server --test user_export_purge 2>&1 | tail -4
CARGO_TARGET_DIR=/private/tmp/lt-export-zip-target cargo clippy -p lingtai-server --all-targets -- -D warnings
cargo fmt --all -- --check
git add -A && git commit -m "feat(server): per-user 导出增 format=zip——同 md 面投影按 OKF 树打包（他人零混入），未知 format 400 文案随三值更新"
```

---

### Task 4: 前端导出页 + i18n 双语 + ui-verify 断言 + docs 两语

**Files:**
- Modify: `crates/lingtai-server/static/js/export.js`、`crates/lingtai-server/static/js/i18n.js`
- Test: `scripts/ui-verify/suite-pages.cjs`
- Modify: `docs/api.md`、`docs/api.zh-CN.md`、`docs/integrations.md`、`docs/integrations.zh-CN.md`、`docs/testing.md`、`docs/testing.zh-CN.md`（读数落地）

**Interfaces:**
- Consumes: Task 2 的 `archive=zip` 契约；i18n.js 的 zh/en 两张表（键每行一个——`static_ui.rs` 守卫按行解析）。
- Produces: 表单字段 `archive`（radio：`""` = md 缺省 / `"zip"`）；ui-verify pages 套件新增 zip 断言。

- [ ] **Step 1: 表单加形态单选**

`export.js` 的表单模板里，`with_transcripts` 字段之前插一个字段（沿用页内既有 label/hint 形态）：

```js
    <div class="lt-field grow-2"><label>${t("exp.fmt")}</label>
      <label style="display:flex;gap:8px;align-items:center;height:32px">
        <input type="radio" name="archive" value="" checked> ${t("exp.fmt.md")}</label>
      <label style="display:flex;gap:8px;align-items:center;height:32px">
        <input type="radio" name="archive" value="zip"> ${t("exp.fmt.zip")}</label>
      <div class="lt-field-hint">${t("exp.fmt.zip.hint")}</div></div>
```

`onsubmit` 里构造 query 的段落，`with_transcripts` 之后加：

```js
  const archive = String(f.get("archive") ?? "");
  if (archive) qs.set("archive", archive);
```

（默认下载文件名兜底串 `"lingtai-export.md"` 不动；zip 时 Content-Disposition 自然给出 `.zip` 文件名。）

- [ ] **Step 2: i18n 双语键（每键独占一行；zh 表插在 `exp.t0` 附近、en 表同位）**

zh：
```js
    "exp.fmt": "导出形态",
    "exp.fmt.md": "单文件 Markdown（平铺）",
    "exp.fmt.zip": "ZIP 压缩包（OKF 树形）",
    "exp.fmt.zip.hint": "按范围目录树打包：personal/<用户>/memories/、team/<团队>/memories/、可选 transcripts/，根带 INDEX.md。",
```
en（读出 en 表 `exp.t0` 一带的现行文案后同位插入；语气随 en 表既有风格）：
```js
    "exp.fmt": "Export shape",
    "exp.fmt.md": "Single Markdown file (flat)",
    "exp.fmt.zip": "ZIP archive (OKF tree)",
    "exp.fmt.zip.hint": "Packed as the scope directory tree: personal/<user>/memories/, team/<team>/memories/, optional transcripts/, with INDEX.md at the root.",
```
`exp.intro` 两语只改开头形态词：zh 「导出为单文件 Markdown」→「导出为单文件 Markdown 或 ZIP 压缩包（OKF 树形）」，en 同位首句同步（其余逐字保留）。`exp.fmt.md.hint` 不做（md 是缺省形态，radio 本身已表意——少一个键）。

- [ ] **Step 3: ui-verify 断言（`suite-pages.cjs` 导出页段，即 222–230 行既有断言之后）**

先读 222 行起既有用例的触发姿势（`page.evaluate` 勾 `with_transcripts` + 提交），同姿势加一段：勾 `input[name="archive"][value="zip"]` 提交；`page.waitForResponse` 拦 `/api/export` 的 GET 响应；断言 `content-type` 含 `application/zip`、`response.body()` 前 4 字节 `0x50 0x4b 0x03 0x04`。两条 `check(...)` 文案中文、与套件现有断言风格一致。不改既有断言。

- [ ] **Step 4: docs 两语**

- `docs/api.md` 333 行 `/api/export` 条目：补 `archive=zip` 参数与 zip 响应（`application/zip` 附件、zip 内 = OKF 树、顶层目录 `lingtai-export-<ts>/`、非法值 400）；368 行 per-user 条目 `jsonl / md` → `jsonl / md / zip`；396 行起 per-user 展开段补 zip 形态一句（树布局 + `max_chars=0` 同 md）。zh（334 / 369 行 + 展开段）同位同步。
- `docs/integrations.md` §7 「OKF tree」bullet（254 行）末尾补一句：下载面自 2026-12-17 起可把同款树打成单个 ZIP（`GET /api/export?archive=zip`；per-user `format=zip`），目录树口径不变；zh（245 行）同位。
- 路由计数不变（两处都是参数扩展）——api.md 头部的 route 计数说明不动。

- [ ] **Step 5: 键集守卫与页面冒烟**

```bash
CARGO_TARGET_DIR=/private/tmp/lt-export-zip-target cargo test -p lingtai-server --test static_ui 2>&1 | tail -4
node --check crates/lingtai-server/static/js/export.js && echo js-ok
```

（`static_ui` 三件守卫必须绿；`node --check` 对 ESM 恒 0——只当语法烟测，不作行为依据。）

- [ ] **Step 6: 提交（docs 读数留 Task 5）**

```bash
git add crates/lingtai-server/static scripts/ui-verify/suite-pages.cjs docs/api.md docs/api.zh-CN.md docs/integrations.md docs/integrations.zh-CN.md
git commit -m "feat(ui): 导出页加形态单选（平铺 Markdown / ZIP OKF 树形）+ i18n 双语键；ui-verify 导出页补 zip 下载断言；api/integrations 两语随动"
```

---

### Task 5: 全量门 + ui-verify + 收口记档

**Files:**
- Modify: `docs/testing.md`、`docs/testing.zh-CN.md`（ui-verify 读数）、`docs/specs/README.md`（本批状态行）、`docs/milestones.md`、`docs/milestones.zh-CN.md`（本批行）、`docs/specs/2026-12-17-export-zip-okf-tree.md`（头部状态 + 执行轨迹与门一节）

- [ ] **Step 1: 全量门**

私有 PG 库三件（主控在批 K/L 的 `realmerge.sh` 重建段手法；库名前缀 `lingtai_mz`），LDAP 容器起停按 `test-all-ldap-teardown-gate` 的闸门条件分支；排队检查按 comm 过滤。跑 `scripts/test-all.sh`（`CARGO_TARGET_DIR=/private/tmp/lt-export-zip-target`、`LINGTAI_TEST_ALL_LOG=/tmp/lt-export-zip-ctrl/test-all.log`）。期望：全绿（读数 = 实际输出）。

- [ ] **Step 2: 浏览器级**

`scripts/ui-verify.sh --build`（`static/` 变了必跑；独立 `CARGO_TARGET_DIR` 时必须带 `--bin <缓存>/debug/lingtai` 形态的注意点见 webui-browser-verification-recipe）。期望 pages 套件含新增 zip 断言全绿；把两语四段读数（总数 / 通过）记进 docs/testing.md §4.3 与 zh 同位段（若该节不记分套件数，就按现行记法落）。

- [ ] **Step 3: 收口记档**

- 规格头部状态行改「实施完成、门读数已取，停在合并确认点」；规格末尾加「执行轨迹与门」一节（任务提交号、审查结论、门读数、偏离与裁定）。
- `docs/specs/README.md` 在飞账本表加本批行；`docs/milestones.md` / zh §3 未编号批表加本批行（落点列写 unmerged 待合并号）。
- 合并时另做（留给合并流程）：合并点全量门（私有库）、`docs/testing.md` §3.1 两语校准、milestones 两行落点补合并号。
- 提交：`git commit -m "docs: 批 M 收口记档——testing §4.3 ui-verify 读数、specs 索引与里程碑行、规格执行轨迹与门"`。

## Self-Review 结论

- Spec 覆盖：设计 1–5 条 ↔ T1–T4 一一对应；验收与门 ↔ T5；「不做的」没有隐含任务。
- 占位符：无 TBD / TODO；唯一留白是「照既有测试播种姿势」类指引——那是读现有文件的指令，不是缺内容。
- 类型一致性：`TreeEntry = (String, String)` 与 zip_tree 签名在 T1 定义、T2/T3 消费同名；`archive_kind` 返回 `Result<Option<&'static str>, String>` 与 handler 用法一致；root 形态在 spec §三与 T2/T3 代码一致。
