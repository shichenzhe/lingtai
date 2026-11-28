//! 本地目录文档摄取 adapter（M74，GAP-8 薄做：spec
//! docs/specs/2026-11-28-lingtai-m74-docs-ingest-design.md）。
//!
//! 递归只吃 `.md`（其他扩展递延）；每文件一 RawSegment（整文件一条
//! Role::User 消息 + mtime RFC3339）；`session_key` = 相对 root 路径去扩展名
//! （[`SessionFile::rel_path`]，`/` 原样保唯一——跨目录同名不互覆）；
//! `project` = root 目录名；无默认根（必填 `--path`）。

use std::path::Path;

use anyhow::Result;

use crate::adapter::{AgentAdapter, RawSegment, Role, SessionFile};

/// 本地目录文档摄取适配器（agent wire 值 `docs`，R-M74-1）。
pub struct DocsAdapter;

impl AgentAdapter for DocsAdapter {
    fn agent(&self) -> &'static str {
        "docs"
    }

    fn default_roots(&self) -> Vec<std::path::PathBuf> {
        Vec::new() // R-M74-4：文档目录无天然默认位置，必填 --path
    }

    fn list_sessions(
        &self,
        root: &Path,
        since: Option<std::time::SystemTime>,
    ) -> Result<Vec<SessionFile>> {
        let project = root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "docs".to_string());
        let mut out = Vec::new();
        walk_md(root, root, &project, since, &mut out);
        out.sort_by(|a, b| a.rel_path.cmp(&b.rel_path)); // 路径字典序 = 确定性会话序
        Ok(out)
    }

    fn parse(&self, file: &SessionFile) -> Result<Vec<RawSegment>> {
        let text = std::fs::read_to_string(&file.path)?;
        if text.trim().is_empty() {
            return Ok(Vec::new()); // 空文档跳过（与空文本跳过口径一致）
        }
        let ts = mtime_rfc3339(&file.path)?;
        // 快审 Important-3：session_key 带 root 名前缀——upsert 键
        // (owner, machine, session_id) 不含 agent/project，跨 root 同名
        // 文件（GitHub 形态 readme.md 标配）互覆会触发 Rewrite 软失效联动。
        let root_name = file.project.clone().unwrap_or_else(|| "docs".to_string());
        let rel = file
            .rel_path
            .clone()
            .unwrap_or_else(|| file.path.to_string_lossy().into_owned());
        Ok(vec![RawSegment {
            session_key: format!("{root_name}/{rel}"),
            project: root_name,
            messages: vec![(Role::User, text, ts)],
        }])
    }
}

/// 递归收集 `.md` 文件（R-M74-2：其他扩展递延）。`rel` = 相对 root 去扩展名。
fn walk_md(
    root: &Path,
    dir: &Path,
    project: &str,
    since: Option<std::time::SystemTime>,
    out: &mut Vec<SessionFile>,
) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return; // 子目录缺失/无权限 = 空扫描非错误（宽容口径同 list_jsonl_dir）
    };
    for e in rd.filter_map(|e| e.ok()) {
        let p = e.path();
        // 快审 Important-2：file_type() 不跟随符号链接——目录判定不追
        // symlink（防自指环无限递归栈溢出 + 防越 root 扫描）；文件
        // symlink 仍按目标读（读不坏口径同既有文件级失败）。
        if e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            walk_md(root, &p, project, since, out);
        } else if p.extension().and_then(|x| x.to_str()) == Some("md") {
            if let Some(f) = md_entry(root, &p, project, since) {
                out.push(f);
            }
        }
    }
}

/// 单 .md → SessionFile（mtime/size 就绪 + since 过滤 + rel_path 键）。
fn md_entry(
    root: &Path,
    p: &Path,
    project: &str,
    since: Option<std::time::SystemTime>,
) -> Option<SessionFile> {
    let md = std::fs::metadata(p).ok()?;
    let mtime = md
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if let Some(s) = since {
        let m = std::time::UNIX_EPOCH + std::time::Duration::from_secs(mtime);
        if m < s {
            return None;
        }
    }
    let rel_path = p
        .strip_prefix(root)
        .ok()?
        .with_extension("")
        .to_string_lossy()
        .replace(std::path::MAIN_SEPARATOR, "/");
    Some(SessionFile {
        path: p.to_path_buf(),
        project: Some(project.to_string()),
        rel_path: Some(rel_path),
        mtime_secs: mtime,
        size: md.len(),
    })
}

/// mtime → RFC3339（UTC，秒级——时间保真链的文档形态锚）。
fn mtime_rfc3339(p: &Path) -> Result<String> {
    let md = std::fs::metadata(p)?;
    let mtime = md.modified()?;
    let dt = chrono::DateTime::<chrono::Utc>::from(mtime);
    Ok(dt.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::{Role, registry};
    use std::sync::Arc;

    /// 目录树 fixture：a.md / sub/a.md（跨目录同名）/ readme.md / b.txt（非
    /// .md 排除）——断言递归、rel_path 唯一键、mtime 透传、整文件一消息。
    #[test]
    fn walks_nested_md_with_relpath_keys_and_mtime() {
        let root = tempfile::tempdir().unwrap();
        let mydocs = root.path().join("mydocs");
        std::fs::create_dir_all(mydocs.join("sub")).unwrap();
        std::fs::write(mydocs.join("a.md"), "# 甲\n顶层文档").unwrap();
        std::fs::write(mydocs.join("sub").join("a.md"), "# 乙\n子目录同名文档").unwrap();
        std::fs::write(mydocs.join("readme.md"), "说明").unwrap();
        std::fs::write(mydocs.join("b.txt"), "非 md 不吃").unwrap();

        let ad: Arc<dyn AgentAdapter> = Arc::new(DocsAdapter);
        let files = ad.list_sessions(&mydocs, None).unwrap();
        let keys: Vec<&str> = files
            .iter()
            .map(|f| f.rel_path.as_deref().unwrap())
            .collect();
        assert_eq!(
            keys,
            vec!["a", "readme", "sub/a"],
            "只吃 .md；路径字典序；/ 原样保唯一"
        );
        assert!(
            files.iter().all(|f| f.project.as_deref() == Some("mydocs")),
            "project = root 目录名"
        );

        // parse：整文件一消息（Role::User + 全文 + mtime RFC3339）
        let sub_a = files
            .iter()
            .find(|f| f.rel_path.as_deref() == Some("sub/a"))
            .unwrap();
        let segs = ad.parse(sub_a).unwrap();
        assert_eq!(segs.len(), 1, "一文件一 RawSegment");
        // R-M74-8（快审 Important-3 修）：session_key 带 root 名前缀
        assert_eq!(segs[0].session_key, "mydocs/sub/a");
        assert_eq!(segs[0].project, "mydocs");
        assert_eq!(segs[0].messages.len(), 1);
        let (role, text, ts_raw) = &segs[0].messages[0];
        assert!(*role == Role::User);
        assert_eq!(text, "# 乙\n子目录同名文档");
        let ts = chrono::DateTime::parse_from_rfc3339(ts_raw).expect("mtime 转 RFC3339 可解析");
        let mtime = std::fs::metadata(&sub_a.path).unwrap().modified().unwrap();
        let mtime_secs = mtime
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        assert_eq!(ts.timestamp(), mtime_secs, "ts = 文件 mtime（秒级）");
    }

    /// since 过滤走 mtime（增量调度水位面）。
    #[test]
    fn since_filters_by_mtime() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("x.md"), "x").unwrap();
        let ad: Arc<dyn AgentAdapter> = Arc::new(DocsAdapter);
        let future = Some(std::time::SystemTime::now() + std::time::Duration::from_secs(3600));
        assert!(ad.list_sessions(root.path(), future).unwrap().is_empty());
        let past = Some(std::time::SystemTime::now() - std::time::Duration::from_secs(3600));
        assert_eq!(ad.list_sessions(root.path(), past).unwrap().len(), 1);
    }

    /// registry 注册 + 无默认根（R-M74-1/4）。
    #[test]
    fn registry_serves_docs_with_no_default_roots() {
        let ad = registry("docs").unwrap();
        assert_eq!(ad.agent(), "docs");
        assert!(ad.default_roots().is_empty(), "无默认根：必填 --path");
    }

    /// 快审 Important-2：符号链接目录不跟随（防环栈溢出 + 防越 root 扫描）。
    #[test]
    fn symlinked_dirs_are_not_followed() {
        let root = tempfile::tempdir().unwrap();
        let mydocs = root.path().join("mydocs");
        std::fs::create_dir_all(mydocs.join("real")).unwrap();
        std::fs::write(mydocs.join("real").join("inside.md"), "真目录内").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&mydocs, mydocs.join("loop")).unwrap(); // 自指环
        let ad: Arc<dyn AgentAdapter> = Arc::new(DocsAdapter);
        let files = ad.list_sessions(&mydocs, None).unwrap();
        let keys: Vec<&str> = files
            .iter()
            .map(|f| f.rel_path.as_deref().unwrap())
            .collect();
        assert_eq!(keys, vec!["real/inside"], "symlink（含自指环）不递归");
    }

    /// 快审 Important-3：session_key 带 root 名前缀——跨 root 同名文件不互覆
    /// upsert 键（owner, machine, session_id）。
    #[test]
    fn session_key_carries_root_prefix_across_roots() {
        let ad: Arc<dyn AgentAdapter> = Arc::new(DocsAdapter);
        let mut keys = Vec::new();
        for name in ["proj1", "proj2"] {
            let root = tempfile::tempdir().unwrap();
            let proj = root.path().join(name);
            std::fs::create_dir_all(&proj).unwrap();
            std::fs::write(proj.join("readme.md"), format!("{name} 的说明")).unwrap();
            let files = ad.list_sessions(&proj, None).unwrap();
            let segs = ad.parse(&files[0]).unwrap();
            keys.push(segs[0].session_key.clone());
        }
        assert_eq!(
            keys,
            vec!["proj1/readme", "proj2/readme"],
            "跨 root 同名不互覆"
        );
    }

    /// 空文档跳过（与空文本跳过口径一致）。
    #[test]
    fn empty_document_yields_no_segment() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("blank.md"), "   \n\t").unwrap();
        let ad: Arc<dyn AgentAdapter> = Arc::new(DocsAdapter);
        let files = ad.list_sessions(root.path(), None).unwrap();
        let segs = ad.parse(&files[0]).unwrap();
        assert!(segs.is_empty(), "纯空白文档不产段");
    }

    /// 缺目录 = 空扫描非错误（root 候选逐个试的既有宽容口径）。
    #[test]
    fn missing_root_is_empty_scan() {
        let ad: Arc<dyn AgentAdapter> = Arc::new(DocsAdapter);
        let files = ad
            .list_sessions(std::path::Path::new("/nonexistent/docs"), None)
            .unwrap();
        assert!(files.is_empty());
    }
}
