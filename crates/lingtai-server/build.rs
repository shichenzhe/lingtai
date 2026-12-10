//! 构建期把 `static/` 下全部文件编成 `include_bytes!` 资产表（OUT_DIR 生成
//! `static_assets.rs`）：发布二进制离开源码树后，Web 工作台的页面与资产由它
//! 兜底（运行时磁盘优先，见 src/ui.rs）。不引第三方内嵌 crate。

use std::fmt::Write as _;
use std::io;
use std::path::{Path, PathBuf};
use std::process::exit;

fn main() {
    let root = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("static");
    // 目录条目增删由本标记触发重跑；既有文件的内容变更由 rustc 对
    // include_bytes! 的依赖追踪触发重编
    println!("cargo:rerun-if-changed={}", root.display());
    let mut files = Vec::new();
    if let Err(e) = collect(&root, &root, &mut files) {
        eprintln!("lingtai-server build.rs: 遍历 static/ 失败：{e}");
        exit(1);
    }
    files.sort();
    let mut out = String::new();
    out.push_str("// 由 build.rs 生成——请勿手改。\n");
    out.push_str("/// (相对 static/ 的 POSIX 路径, 文件字节)，按路径升序。\n");
    out.push_str("pub(super) static ASSETS: &[(&str, &[u8])] = &[\n");
    for (rel, abs) in &files {
        let abs = abs.display().to_string();
        writeln!(out, "    (\"{rel}\", include_bytes!({abs:?})),").expect("String 写入不会失败");
    }
    out.push_str("];\n");
    let dest = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("static_assets.rs");
    if let Err(e) = std::fs::write(&dest, out) {
        eprintln!("lingtai-server build.rs: 写 {} 失败：{e}", dest.display());
        exit(1);
    }
}

/// 递归收集文件，返回 (POSIX 相对路径, 绝对路径)；文件名非 UTF-8 即报错。
fn collect(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) -> io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            collect(root, &path, out)?;
            continue;
        }
        let rel = path
            .strip_prefix(root)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        let mut posix = PathBuf::new();
        for comp in rel.components() {
            posix.push(comp.as_os_str());
        }
        let rel = posix.to_str().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "static/ 下存在非 UTF-8 文件名")
        })?;
        out.push((rel.to_string(), path));
    }
    Ok(())
}
