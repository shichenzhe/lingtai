pub mod settings;

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    /// 版本串 → 三元组（缺位补 0：`1.91` → `1.91.0`）。
    fn ver(s: &str) -> (u64, u64, u64) {
        let mut parts = s.split('.').map(|p| p.trim().parse::<u64>().unwrap_or(0));
        (
            parts.next().unwrap_or(0),
            parts.next().unwrap_or(0),
            parts.next().unwrap_or(0),
        )
    }

    /// TOML 文本里以 `key = "…"` 开头的首行所带的字符串值。
    fn first_str<'a>(text: &'a str, key: &str) -> Option<&'a str> {
        text.lines()
            .map(str::trim_start)
            .find(|l| l.starts_with(&format!("{key} = \"")))
            .and_then(|l| l.split('"').nth(1))
    }

    fn read(path: &Path) -> Option<String> {
        std::fs::read_to_string(path).ok()
    }

    /// `Cargo.lock` 里来自 registry 的包 → (name, version)。
    fn locked_registry_packages(lock: &str) -> Vec<(String, String)> {
        let mut out = Vec::new();
        let mut name = None;
        let mut version = None;
        for line in lock.lines().map(str::trim) {
            if line.starts_with("[[package]]") {
                name = None;
                version = None;
            } else if let Some(v) = line.strip_prefix("name = \"") {
                name = v.strip_suffix('"').map(str::to_string);
            } else if let Some(v) = line.strip_prefix("version = \"") {
                version = v.strip_suffix('"').map(str::to_string);
            } else if let Some(src) = line.strip_prefix("source = \"")
                && src.starts_with("registry+")
                && let (Some(n), Some(v)) = (name.take(), version.take())
            {
                out.push((n, v));
            }
        }
        out
    }

    /// MSRV 声明守卫：`Cargo.toml` 的 `workspace.package.rust-version`
    /// 不得低于锁定依赖集里最高的 rust-version 声明——低版本工具链在
    /// cargo 解析阶段就被依赖拒掉，README 的「Rust X+」成了空头支票。
    /// 读本地 registry 源码目录里的依赖清单：当前平台构建不到的包
    /// （他平台专用依赖）不在该目录，属本守卫的盲区。
    #[test]
    fn declared_msrv_covers_locked_dependencies() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .expect("crates/lingtai-cli 的上两级 = 仓库根");
        let declared = first_str(
            &read(&root.join("Cargo.toml")).expect("Cargo.toml 可读"),
            "rust-version",
        )
        .expect("workspace.package.rust-version 须声明")
        .to_string();
        let lock = read(&root.join("Cargo.lock")).expect("Cargo.lock 可读");
        let registry_src = std::env::var_os("CARGO_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cargo")))
            .map(|h| h.join("registry").join("src"))
            .expect("CARGO_HOME 或 HOME 须在场");

        // (地板版本, 抬高地板的包)——edition 2024 的包无声明也至少要 1.85
        let mut floor: Option<(String, String)> = None;
        let mut inspected = 0usize;
        for (name, version) in locked_registry_packages(&lock) {
            let manifest = std::fs::read_dir(&registry_src)
                .expect("registry/src 目录须在场（依赖已构建过）")
                .flatten()
                .map(|idx| {
                    idx.path()
                        .join(format!("{name}-{version}"))
                        .join("Cargo.toml")
                })
                .find_map(|p| read(&p));
            let Some(manifest) = manifest else { continue };
            inspected += 1;
            let need = first_str(&manifest, "rust-version")
                .map(str::to_string)
                .or_else(|| {
                    first_str(&manifest, "edition")
                        .filter(|e| *e == "2024")
                        .map(|_| "1.85".to_string())
                });
            let Some(need) = need else { continue };
            let higher = match &floor {
                Some((cur, _)) => ver(&need) > ver(cur),
                None => true,
            };
            if higher {
                floor = Some((need, name));
            }
        }
        assert!(
            inspected > 0,
            "registry/src 下未找到任何依赖清单——守卫无法判定"
        );
        if let Some((need, name)) = floor {
            assert!(
                ver(&declared) >= ver(&need),
                "声明的 rust-version {declared} 低于锁定依赖的地板：{name} 要 {need} \
                 ——请抬 Cargo.toml 的 rust-version 并同步 README / CLAUDE.md"
            );
        }
    }
}
