//! 本地目录文档摄取 adapter（M74，GAP-8 薄做：spec
//! docs/specs/2026-11-28-lingtai-m74-docs-ingest-design.md；
//! M87 D5-PDF 先行扩 `.pdf`——spec
//! docs/specs/2026-11-28-lingtai-m87-pdf-ingest.md）。
//!
//! 递归吃 `.md` + `.pdf`（M87，扩展名大小写不敏感——快审 F6：.PDF/
//! .Md 常见于扫描件与跨平台）；`.md` 整文件一 RawSegment（一条
//! Role::User 消息 + mtime RFC3339）；`.pdf` 经 pdf-extract 抽取后
//! **按块多 RawSegment**（快审 F1：PDF 动辄数百 k 字符，公共层段上限
//! 24k——单消息硬截断会只吃到开头几页；终审 C1：多块时**块序入键**
//! `-pNNN`——消费面逐 RawSegment 独立切段，`-wNNN` 是 per-调用局部
//! 计数，同 key 多块会互撞只剩最后一块；块序入键后各成独立段——
//! 长文档全量进库）。`session_key` = 相对 root 路径：`.md`
//! 去扩展名（M74 既有零漂移；**`.pdf.md` 双扩展例外保留全名**——快审
//! F2：x.pdf.md 去扩展得 "x.pdf" 会与同目录 x.pdf 的键相撞）、`.pdf`
//! 保留扩展（R-M87-3 键域独立）；`/` 原样保唯一——跨目录同名不互覆；
//! `project` = root 目录名；无默认根（必填 `--path`）。PDF 抽取失败 =
//! **Err 上抛**（快审 F3：消费面〔CLI/serve 调度〕的文件级 skip 契约
//! ——计 skipped 不推进该文件水位，下轮可重试）；纯 Rust 零二进制
//! （pdf-extract——自托管单机零配置铁则）。

use std::path::Path;

use anyhow::Result;

use crate::adapter::{AgentAdapter, RawSegment, Role, SessionFile};

/// PDF 分块目标（字符数，`char` 边界切——快审 F1）：公共层段上限
/// [`crate::extract::MAX_SEGMENT_CHARS`] = 24k，留头部缀（`[U] ` 标记
/// 与换行）余量取 20k；每块独立 RawSegment → 各成 `-wNNN` 段，不触
/// 段截断（长 PDF 全量进库）。
const PDF_CHUNK_CHARS: usize = 20_000;

/// 本地目录文档摄取适配器（agent wire 值 `docs`，R-M74-1）。
pub struct DocsAdapter;

/// 文档种类（快审 F4：扩展分派单点——walk 与 parse 共用，防两处判定
/// 漂移；新扩展接入只改本函数 + parse 分支）。
#[derive(Debug, Clone, Copy, PartialEq)]
enum DocKind {
    Md,
    Pdf,
}

/// 路径 → 文档种类（大小写不敏感；未知扩展 None = 不收）。
/// `md_rel_keep_full`：md 的 rel_path 是否保留完整文件名——仅
/// `*.pdf.md` 双扩展形态为 true（快审 F2 撞键例外，见模块注释）。
fn doc_kind(p: &Path) -> Option<(DocKind, bool)> {
    let ext = p.extension().and_then(|x| x.to_str())?;
    if ext.eq_ignore_ascii_case("md") {
        // 双扩展例外：stem 以 .pdf 结尾（x.pdf.md）→ rel 保留全名
        //（去扩展得 "x.pdf" 会与同目录 x.pdf 的键相撞——R-M87-3 要防的
        // 正是互覆；该形态无既有消费者，键变更零漂移）。
        let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        let stem_ext = Path::new(stem)
            .extension()
            .and_then(|x| x.to_str())
            .unwrap_or("");
        let keep = stem_ext.eq_ignore_ascii_case("pdf");
        Some((DocKind::Md, keep))
    } else if ext.eq_ignore_ascii_case("pdf") {
        Some((DocKind::Pdf, true)) // R-M87-3：pdf rel 保留扩展
    } else {
        None
    }
}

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
        walk_docs(root, root, &project, since, &mut out);
        out.sort_by(|a, b| a.rel_path.cmp(&b.rel_path)); // 路径字典序 = 确定性会话序
        Ok(out)
    }

    fn parse(&self, file: &SessionFile) -> Result<Vec<RawSegment>> {
        let Some((kind, _keep_ext)) = doc_kind(&file.path) else {
            // 不可达（list_sessions 只收 md/pdf）；防御性空段。keep_ext
            // 不消费——parse 的 rel_path 直接用 SessionFile 既成键（doc_kind
            // 的 keep 判定在 walk 层已作用于 rel_path 生成）。
            return Ok(Vec::new());
        };
        // 快审 Important-3（M74）：session_key 带 root 名前缀——upsert 键
        // (owner, machine, session_id) 不含 agent/project，跨 root 同名
        // 文件（GitHub 形态 readme.md 标配）互覆会触发 Rewrite 软失效联动。
        let root_name = file.project.clone().unwrap_or_else(|| "docs".to_string());
        let rel = file
            .rel_path
            .clone()
            .unwrap_or_else(|| file.path.to_string_lossy().into_owned());
        let ts = mtime_rfc3339(&file.path)?;
        let key = format!("{root_name}/{rel}");
        match kind {
            DocKind::Md => {
                let text = std::fs::read_to_string(&file.path)?;
                if text.trim().is_empty() {
                    return Ok(Vec::new()); // 空文档跳过（与空文本跳过口径一致）
                }
                Ok(vec![RawSegment {
                    session_key: key,
                    project: root_name,
                    messages: vec![(Role::User, text, ts)],
                }])
            }
            DocKind::Pdf => {
                // 快审 F3：抽取失败 Err 上抛——消费面文件级 skip 契约
                //（CLI 计 skipped / serve 不推进该文件水位，下轮重试）。
                let text = pdf_extract::extract_text(&file.path).map_err(|e| {
                    anyhow::anyhow!("PDF 文本抽取失败 {}: {e}", file.path.display())
                })?;
                if text.trim().is_empty() {
                    return Ok(Vec::new()); // 无文本层 PDF（纯扫描件）跳过
                }
                // 快审 F1：按块多 RawSegment，不触公共层 24k 段截断。终审
                // C1：**多块时块序入键**（`-pNNN`）——消费面（CLI/serve）
                // `for raw in raws` 逐 RawSegment 独立调 segment_session，
                // 窗编号 `-wNNN` 是 per-调用局部计数；同 key 多块会各产
                // `{key}-w001` 在 transcripts upsert 同键互撞（只剩最后一
                // 块）。块序入键是 adapter 单点修复（CLI/serve 零改动）；
                // 单块保持原键零漂移（既有 `-w001` 形态不变）。
                let chunks = chunk_chars(&text, PDF_CHUNK_CHARS);
                let multi = chunks.len() > 1;
                Ok(chunks
                    .into_iter()
                    .enumerate()
                    .map(|(i, chunk)| RawSegment {
                        session_key: if multi {
                            format!("{key}-p{:03}", i + 1)
                        } else {
                            key.clone()
                        },
                        project: root_name.clone(),
                        messages: vec![(Role::User, chunk, ts.clone())],
                    })
                    .collect())
            }
        }
    }
}

/// 按 `char` 边界分块（UTF-8 安全——中文 PDF 不切半个字）。终审 I1：
/// char 计数器 O(1) 判满——修前每 push 一个 char 就 `buf.chars().count()`
/// 全量重数（O(n·chunk)：200k char PDF ≈ 40 亿次迭代，serve 调度同步
/// 执行会阻塞 worker）；满块时以**当前 capacity** 预备下一块缓冲
/// （`mem::take` 换空串会丢 capacity 反复重分配）。
fn chunk_chars(s: &str, chunk: usize) -> Vec<String> {
    if s.chars().count() <= chunk {
        return vec![s.to_string()];
    }
    let mut out = Vec::new();
    let mut buf = String::with_capacity(chunk * 2);
    let mut n = 0; // buf 内 char 计数（与 push 同步，O(1) 判满）
    for c in s.chars() {
        buf.push(c);
        n += 1;
        if n >= chunk {
            n = 0;
            let cap = buf.capacity();
            out.push(std::mem::replace(&mut buf, String::with_capacity(cap)));
        }
    }
    if !buf.is_empty() {
        out.push(buf);
    }
    out
}

/// 递归收集 `.md` + `.pdf` 文件（R-M74-2 其他扩展仍递延；M87 扩 pdf，
/// 大小写不敏感——快审 F6）。`rel`：`.md` 去扩展名（M74 既有零漂移，
/// `*.pdf.md` 双扩展例外保全名——快审 F2）、`.pdf` 保留扩展（R-M87-3
/// 键域独立——同目录 a.md/a.pdf 不互覆）。
fn walk_docs(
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
            walk_docs(root, &p, project, since, out);
        } else if let Some((_, keep_ext)) = doc_kind(&p) {
            if let Some(f) = doc_entry(root, &p, project, since, keep_ext) {
                out.push(f);
            }
        }
    }
}

/// 单文档文件 → SessionFile（mtime/size 就绪 + since 过滤 + rel_path 键）。
/// `keep_ext`：rel_path 是否保留扩展（md=false 既有口径 / pdf=true R-M87-3；
/// `*.pdf.md` 双扩展 true——快审 F2 撞键例外）。
fn doc_entry(
    root: &Path,
    p: &Path,
    project: &str,
    since: Option<std::time::SystemTime>,
    keep_ext: bool,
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
    let stripped = p.strip_prefix(root).ok()?;
    let rel_path = if keep_ext {
        stripped.to_string_lossy().into_owned()
    } else {
        stripped.with_extension("").to_string_lossy().into_owned()
    }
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
    use crate::extract::{IngestSegment, IngestStats, RawMsg, segment_session};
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

    // ---- M87（D5-PDF 先行）----

    /// 最小合法单页 PDF（Helvetica "Hello PDF MingTai"，592 字节，xref
    /// 偏移程序化算准）——pdf-extract 真读 fixture。
    const MIN_PDF: &[u8] = b"%PDF-1.4\n\
1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n\
2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n\
3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>\nendobj\n\
4 0 obj\n<< /Length 48 >>\nstream\nBT /F1 24 Tf 72 700 Td (Hello PDF MingTai) Tj ET\nendstream\nendobj\n\
5 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\nendobj\n\
xref\n0 6\n\
0000000000 65535 f \n\
0000000009 00000 n \n\
0000000058 00000 n \n\
0000000115 00000 n \n\
0000000241 00000 n \n\
0000000339 00000 n \n\
trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n409\n%%EOF\n";

    /// M87（R-M87-1/2/4）：PDF 真读——pdf-extract 抽出文本进 RawSegment。
    #[test]
    fn pdf_file_yields_extracted_text_segment() {
        let root = tempfile::tempdir().unwrap();
        let mydocs = root.path().join("mydocs");
        std::fs::create_dir_all(&mydocs).unwrap();
        std::fs::write(mydocs.join("spec.pdf"), MIN_PDF).unwrap();

        let ad: Arc<dyn AgentAdapter> = Arc::new(DocsAdapter);
        let files = ad.list_sessions(&mydocs, None).unwrap();
        let keys: Vec<&str> = files
            .iter()
            .map(|f| f.rel_path.as_deref().unwrap())
            .collect();
        assert_eq!(keys, vec!["spec.pdf"], "pdf rel 保留扩展（R-M87-3）");

        let segs = ad.parse(&files[0]).unwrap();
        assert_eq!(segs.len(), 1, "短 PDF 单块单段");
        assert_eq!(segs[0].session_key, "mydocs/spec.pdf");
        let (_, text, ts) = &segs[0].messages[0];
        assert!(
            text.contains("Hello PDF MingTai"),
            "pdf-extract 抽出正文：{text:?}"
        );
        assert!(
            chrono::DateTime::parse_from_rfc3339(ts).is_ok(),
            "mtime RFC3339"
        );
    }

    /// M87（R-M87-3 键域独立）：同目录 a.md + a.pdf 不互覆（md 去扩展、
    /// pdf 保扩展——session_key 分离）；快审 F2：a.pdf.md 双扩展保留全名
    /// 不与 a.pdf 撞键。
    #[test]
    fn md_and_pdf_same_stem_do_not_collide() {
        let root = tempfile::tempdir().unwrap();
        let mydocs = root.path().join("mydocs");
        std::fs::create_dir_all(&mydocs).unwrap();
        std::fs::write(mydocs.join("a.md"), "markdown 版").unwrap();
        std::fs::write(mydocs.join("a.pdf"), MIN_PDF).unwrap();
        std::fs::write(mydocs.join("a.pdf.md"), "关于 PDF 的笔记（双扩展）").unwrap();

        let ad: Arc<dyn AgentAdapter> = Arc::new(DocsAdapter);
        let files = ad.list_sessions(&mydocs, None).unwrap();
        assert_eq!(files.len(), 3, "三文件全收");
        let keys: Vec<String> = files
            .iter()
            .map(|f| {
                ad.parse(f)
                    .unwrap()
                    .into_iter()
                    .map(|s| s.session_key)
                    .next()
                    .unwrap()
            })
            .collect();
        assert_eq!(
            keys,
            vec!["mydocs/a", "mydocs/a.pdf", "mydocs/a.pdf.md"],
            "三键域互不碰撞（双扩展保全名——快审 F2）"
        );
    }

    /// 快审 F3：坏 PDF 抽取失败 = Err 上抛（消费面文件级 skip 契约——
    /// CLI 计 skipped / serve 不推进水位）。
    #[test]
    fn corrupt_pdf_errs_for_file_level_skip() {
        let root = tempfile::tempdir().unwrap();
        let mydocs = root.path().join("mydocs");
        std::fs::create_dir_all(&mydocs).unwrap();
        std::fs::write(mydocs.join("good.md"), "好文档").unwrap();
        std::fs::write(mydocs.join("bad.pdf"), b"not a pdf at all").unwrap();

        let ad: Arc<dyn AgentAdapter> = Arc::new(DocsAdapter);
        let files = ad.list_sessions(&mydocs, None).unwrap();
        assert_eq!(files.len(), 2, "扫描面两文件都收（跳过在 parse 层）");
        let bad = files
            .iter()
            .find(|f| f.rel_path.as_deref() == Some("bad.pdf"))
            .unwrap();
        assert!(
            ad.parse(bad).is_err(),
            "坏 PDF Err 上抛（文件级 skip 由消费面计）"
        );
        let good = files
            .iter()
            .find(|f| f.rel_path.as_deref() == Some("good"))
            .unwrap();
        assert_eq!(ad.parse(good).unwrap().len(), 1, "md 照常进库");
    }

    /// 快审 F1：长 PDF 分块多 RawSegment——每块 ≤ PDF_CHUNK_CHARS 字符、
    /// 同 session_key 各成独立段（`-wNNN` 防互吃、不触公共层 24k 段截断）。
    #[test]
    fn long_pdf_chunks_into_multiple_segments() {
        // chunk_chars 纯函数面验证（PDF 真读的百 k fixture 不便内嵌——
        // 分块逻辑单点在此锁，PDF→块管道由 pdf_file_yields 断言）
        let text = "灵".repeat(PDF_CHUNK_CHARS * 2 + 100); // 2.05 块中文
        let chunks = chunk_chars(&text, PDF_CHUNK_CHARS);
        assert_eq!(chunks.len(), 3, "2.05 块 → 3 块");
        assert!(
            chunks.iter().all(|c| c.chars().count() <= PDF_CHUNK_CHARS),
            "每块不超上限（char 边界——中文不切半个字）"
        );
        assert_eq!(chunks.concat(), text, "块拼接无损");
        // 短文本单块
        assert_eq!(chunk_chars("短文本", PDF_CHUNK_CHARS).len(), 1);
    }

    /// 快审 F6：扩展名大小写不敏感——.PDF/.Md 照收。
    #[test]
    fn extension_match_is_case_insensitive() {
        let root = tempfile::tempdir().unwrap();
        let mydocs = root.path().join("mydocs");
        std::fs::create_dir_all(&mydocs).unwrap();
        std::fs::write(mydocs.join("REPORT.PDF"), MIN_PDF).unwrap();
        std::fs::write(mydocs.join("Notes.Md"), "大写扩展 md").unwrap();

        let ad: Arc<dyn AgentAdapter> = Arc::new(DocsAdapter);
        let files = ad.list_sessions(&mydocs, None).unwrap();
        let keys: Vec<&str> = files
            .iter()
            .map(|f| f.rel_path.as_deref().unwrap())
            .collect();
        assert_eq!(
            keys,
            vec!["Notes", "REPORT.PDF"],
            ".PDF/.Md 照收（原扩展名形态入键）"
        );
    }

    /// 多块 PDF fixture：`lines` 行 × 100 个 'A'（T* 换行——常规排版
    /// 形态），xref 偏移程序化算准（同 MIN_PDF 结构，单页多行文本）。
    fn big_pdf(lines: usize) -> Vec<u8> {
        let mut stream = String::from("BT\n/F1 12 Tf\n72 720 Td\n14 TL\n");
        for _ in 0..lines {
            stream.push_str(&format!("({}) Tj\nT*\n", "A".repeat(100)));
        }
        stream.push_str("ET");
        let objs: Vec<String> = vec![
            "<< /Type /Catalog /Pages 2 0 R >>".into(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".into(),
            format!("<< /Length {} >>\nstream\n{stream}\nendstream", stream.len()),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(),
        ];
        let mut out = String::from("%PDF-1.4\n");
        let mut offsets = Vec::new();
        for (i, body) in objs.iter().enumerate() {
            offsets.push(out.len());
            out.push_str(&format!("{} 0 obj\n{body}\nendobj\n", i + 1));
        }
        let startxref = out.len();
        out.push_str("xref\n0 6\n0000000000 65535 f \n");
        for off in offsets {
            out.push_str(&format!("{off:010} 00000 n \n"));
        }
        out.push_str(&format!(
            "trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{startxref}\n%%EOF"
        ));
        out.into_bytes()
    }

    /// 终审 C1：长 PDF 的 N 个同文件 RawSegment 经消费面同款循环
    /// （`for raw in raws` 逐段独立调 segment_session——CLI ingest.rs 与
    /// serve ingest_sched.rs 两面共用形态）后，session_id 全唯一 + 全块
    /// 留库。修复前 N 块共享 session_key 各产 `{key}-w001`，transcripts
    /// upsert 同键 (owner, machine, session_id) DELETE+INSERT 互撞——
    /// 60k char PDF 只剩最后 20k 进库。
    #[test]
    fn multi_block_pdf_segments_have_unique_session_ids() {
        let root = tempfile::tempdir().unwrap();
        let mydocs = root.path().join("mydocs");
        std::fs::create_dir_all(&mydocs).unwrap();
        std::fs::write(mydocs.join("big.pdf"), big_pdf(450)).unwrap(); // 450 行 × 100 'A' = 45k

        let ad: Arc<dyn AgentAdapter> = Arc::new(DocsAdapter);
        let files = ad.list_sessions(&mydocs, None).unwrap();
        let raws = ad.parse(&files[0]).unwrap();
        assert!(
            raws.len() >= 3,
            "45k 字符 ≥ PDF_CHUNK_CHARS 分块 ≥3 块：{}",
            raws.len()
        );

        // adapter 键面：多块 session_key 互异（块序入键，单点修复面）
        let keys: std::collections::HashSet<&str> =
            raws.iter().map(|r| r.session_key.as_str()).collect();
        assert_eq!(keys.len(), raws.len(), "多块 session_key 互异");

        // 消费面同款循环：逐 raw 独立切段（rs/ts 转换同 CLI/serve 编排）
        let mut st = IngestStats::default();
        let mut all: Vec<IngestSegment> = Vec::new();
        for raw in raws {
            let msgs: Vec<RawMsg> = raw
                .messages
                .into_iter()
                .map(|(role, text, ts_raw)| RawMsg {
                    user: matches!(role, Role::User),
                    ts: chrono::DateTime::parse_from_rfc3339(&ts_raw)
                        .unwrap()
                        .with_timezone(&chrono::Utc),
                    ts_raw,
                    text,
                })
                .collect();
            all.extend(segment_session(
                "docs",
                &raw.project,
                &raw.session_key,
                msgs,
                &mut st,
            ));
        }

        // session_id 全唯一（修复前 N 块全部互撞 `{key}-w001`）
        let ids: Vec<&str> = all.iter().map(|s| s.session_id.as_str()).collect();
        let uniq: std::collections::HashSet<&str> = ids.iter().copied().collect();
        assert_eq!(
            uniq.len(),
            ids.len(),
            "session_id 全唯一（upsert 键互异——修复前互撞只剩最后一块）：{ids:?}"
        );

        // 全块留库：45k 个 'A' 一个不少（互撞/截断/丢块都会少）+ 不触
        // 24k 段截断（每块 20k 是块上限）
        let a_count: usize = all.iter().map(|s| s.content.matches('A').count()).sum();
        assert_eq!(a_count, 45_000, "全块进库无丢失");
        assert_eq!(st.segments_truncated, 0, "每块 ≤20k 不触公共层段截断");
    }
}
