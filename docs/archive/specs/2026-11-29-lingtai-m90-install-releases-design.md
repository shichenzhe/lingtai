# M90：install.sh + GitHub Releases 预编译产物一键安装分发

> 过程产出记录（历史档案），现行事实源以代码与 docs/ 板块为准。状态：设计定稿（2026-11-29），待实施。

## 0. 背景

灵台目前获取二进制的唯一途径是源码编译（`cargo build --release`，Rust 1.85+）：无 install 脚本、无 Homebrew、未发布 crates.io、无预编译二进制、无面向用户的 Docker 分发。SQLite 缺省形态本身零配置（`lingtai serve` 直跑），「起服务」与「接入助手」（`lingtai install claude-code|...`）已接近一键——缺口只在「获取二进制」这一步。本里程碑补齐：`install.sh` + GitHub Releases 预编译产物，实现 `curl | sh` 真一键。

前置事实（2026-11-29 探测）：

- GitHub remote 已存在且**公开**（`github.com/shichenzhe/lingtai`）——匿名 curl 下载 Release 资产成立，安装器无需认证面。
- 仓库从未打过 tag、无任何 CI workflow——发布流程全新建立，不触碰既有冻结契约（`scripts/` 房冻面不动，install 脚本独立在仓库根）。
- 版本单一来源：`Cargo.toml [workspace.package] version`（当前 0.1.0）。
- TLS 链：reqwest 默认 native-tls → Linux 链 openssl-sys（需 libssl-dev 构建、目标机需 libssl3）；macOS 走系统 security-framework、Windows 走 schannel，均零配置。
- Windows 代码面兼容性良好：全部 unix-only 用法（4 文件）为 `#[cfg(unix)]` 门控的权限位增强或测试面 shell 脚本，生产代码干净；rusqlite bundled。但零 Windows 历史验证，靠 CI 冒烟兜底。（终审修正：探测 pattern 盲区漏了 `shutdown_sequence` 函数体内裸 `use tokio::signal::unix`，CI 首跑实证 windows 编译不过（E0432），已由 R-M90-T5 移植闭合，见 §6。）

## 1. 目标与非目标

**目标**：

1. 三平台预编译产物：macOS（arm64/x64）、Linux（x86_64/aarch64，glibc）、Windows（x86_64）——5 target。
2. `curl | sh` 一键安装（unix）与 `irm | iex` 一键安装（Windows PowerShell）。
3. sha256 校验、用户级无 sudo 安装、自动 PATH 注入、重跑即升级、`--version` 可指定版本。
4. tag push 触发的全自动发布管线 + dry-run 防呆入口。

**非目标**（记档不做）：

- musl 静态产物（需改 Cargo.toml 引 openssl vendored 或 alpine 容器构建，复杂度上升；记为后备升级路径）。
- Homebrew tap / crates.io 发布 / cargo-binstall 兼容命名。
- Windows aarch64（Windows on ARM 边缘形态）。
- install 脚本的依赖自动安装（curl/tar/sha 工具缺失时报错指路，不代装）。

## 2. 设计裁定（R-M90-N）

| # | 裁定 | 理由 |
|---|---|---|
| R-M90-1 | 手写 workflow + 安装脚本，不用 cargo-dist | 生成物黑盒与仓库可审计文化冲突；需求面简单（单二进制 + 校验 + PATH 注入），完全可控 |
| R-M90-2 | 用户级无 sudo 安装：unix `~/.local/bin`、Windows `%LOCALAPPDATA%\lingtai\bin`；`--install-dir` 逃生舱 | 业界主流（uv/deno/rustup/bun 同模式）；`/usr/local/bin`+sudo 在无 sudo 环境不可用 |
| R-M90-3 | Linux 走 glibc（非 musl），`container: ubuntu:22.04` 锁 glibc 2.35 基线 | 直接用 ubuntu-latest runner 会随镜像升级抬高 glibc 基线；container 锁环境长期稳定 |
| R-M90-4 | Linux aarch64 用 `ubuntu-24.04-arm` runner 原生构建（同套 22.04 container） | 公共仓库 ARM runner 免费；避开 openssl 交叉链接坑 |
| R-M90-5 | macOS 单 `macos-14` runner 交叉构建双 darwin target | macOS 官方支持 aarch64↔x86_64 交叉，省一个 runner |
| R-M90-6 | 产物文件名带版本：`lingtai-v{ver}-{target}.tar.gz`（Windows `.zip`） | 业界惯例，浏览器下载不混淆 |
| R-M90-7 | tag push `v*` 建 Release；`workflow_dispatch` 只构建冒烟不上传 | dry-run 防呆：首次发布与矩阵变更前先手动验证 |
| R-M90-8 | release job 强校验 tag ↔ Cargo.toml version 一致（`v0.1.0` ↔ `0.1.0`） | 双源版本漂移的防呆门 |

## 3. 发布管线（`.github/workflows/release.yml`）

**触发**：

- `push: tags: ['v*']` → 构建 → 冒烟 → 建 Release 上传产物。
- `workflow_dispatch` → 只构建 + 冒烟（dry-run，不上传）。

**构建矩阵**（4 job / 5 target）：

| job | runner | target | 依赖处理 |
|---|---|---|---|
| `macos` | `macos-14` | `aarch64-apple-darwin`、`x86_64-apple-darwin`（`rustup target add` 交叉） | 无（security-framework） |
| `linux-x64` | `ubuntu-latest` + `container: ubuntu:22.04` | `x86_64-unknown-linux-gnu` | apt `libssl-dev` `pkg-config` |
| `linux-arm64` | `ubuntu-24.04-arm` + `container: ubuntu:22.04` | `aarch64-unknown-linux-gnu` | 同上 |
| `windows` | `windows-latest` | `x86_64-pc-windows-msvc` | 无（schannel） |

**每 target 冒烟**（编译成功 ≠ 能跑）：`lingtai --version` 输出版本号 → 后台起 `lingtai serve`（SQLite 零配置，临时目录作 data dir）→ `lingtai doctor` 期望绿 → kill。Windows 同款。macOS 的 `x86_64-apple-darwin` 产物在 arm64 runner 上经 **Rosetta** 冒烟（`arch -x86_64`，macos-14 runner 预装）。

**产物**：各 job 产 tar.gz / zip，经 workflow artifact 汇到 release job；release job **单点**对全部产物重算 sha256 生成 `checksums.txt`（无跨 job 顺序依赖，来源唯一）。

**release job**（仅 tag 触发）：校验 tag ↔ Cargo.toml version（不一致 fail）→ `gh release create` 上传产物 + checksums.txt。permissions `contents: write`。

## 4. install.sh（仓库根）

流程：

1. `set -euo pipefail`；`uname -s` × `uname -m` → target triple 映射；不支持组合 → 报错并列支持矩阵后退出。
2. 版本解析：`--version vX.Y.Z` > `$LINGTAI_VERSION` > 缺省 GitHub API `repos/shichenzhe/lingtai/releases/latest` 取 `tag_name`；API 失败给明确报错（提示匿名限流可能，建议 `--version` 重试）。
3. 下载基座：缺省 `https://github.com/shichenzhe/lingtai/releases/download`；`$LINGTAI_DOWNLOAD_BASE` 覆盖（内网镜像逃生舱）。
4. 下载 tar.gz + checksums.txt 至 `mktemp -d`（`trap` 清理）。
5. 校验：`shasum -a 256` / `sha256sum` 自动探测；不匹配即中止。
6. 解压 → 旧版备份 → 原子替换至安装目录（缺省 `~/.local/bin`，`--install-dir` 覆盖），`install -m 755`。
7. PATH 不含安装目录 → 按存在性探测 `~/.zshrc`/`~/.zprofile`/`~/.bashrc`/`~/.profile` 首个，追加 `export PATH` 行；提示重开终端或 `source`。
8. 验证：`lingtai --version` 输出 == 请求版本，否则非零退出（防装错/装半）。
9. 收尾打印 next steps：`lingtai serve`（SQLite 零配置直跑）→ `lingtai install claude-code` → `lingtai doctor`。

依赖：curl、tar、sha 工具（shasum 或 sha256sum 二其一）。缺失时报错指路，不代装。

实施记档（终审补两处）：

- 实际 `set -eu`（pipefail 非 POSIX sh 故未用；下载均 `curl -f` 直落文件，awk 消费前已保证非零传导，无管道链需要 pipefail）。
- 「旧版先备份」由 `mv -f` 原子替换语义替代——失败不动旧版，备份无意义。

## 5. install.ps1（仓库根）

- 用法：`irm https://raw.githubusercontent.com/shichenzhe/lingtai/main/install.ps1 | iex`；管道执行不传参 → 版本走 `$env:LINGTAI_VERSION`（也支持下载后 `-Version` 参数调用）。
- 安装目录：`%LOCALAPPDATA%\lingtai\bin`（`-InstallDir` 覆盖）。
- PATH：`[Environment]::SetEnvironmentVariable('Path', ..., 'User')` 注册表级持久化（不改 `$PROFILE`）。
- 校验：`Get-FileHash -Algorithm SHA256`。
- 流程与输出对齐 install.sh（探测 → 下载 → 校验 → 解压 → 安装 → PATH → `lingtai --version` 验证 → next steps）。

## 6. 代码改动：一处必要移植（R-M90-T5）

`--version` 既有面零改动：`crates/lingtai-cli/src/cli/args.rs:10` 的 `#[command(name = "lingtai", version, ...)]`，输出格式 `lingtai 0.1.0`（clap `{name} {version}`）。版本链三源一线：git tag ↔ `[workspace.package] version`（`lingtai-cli` 经 `version.workspace = true` 继承）↔ 二进制 `--version` 输出——安装验证与 CI 冒烟直接消费既有面（解析 `--version` 输出第二字段比对）。

但设计期「零 Rust 代码改动」结论被 CI 首跑推翻：`crates/lingtai-serve/src/lib.rs` `shutdown_sequence` 函数体内有裸 `use tokio::signal::unix::{SignalKind, signal}`（非 `#[cfg(unix)]` 门控形态）——设计期探测的 grep pattern 只查 cfg 门控形态，函数体内裸 use 是盲区，CI dry-run 首跑在 windows target 上 E0432 编译失败实证（R-M90-T5）。修法：`shutdown_sequence` cfg 分流——unix 块为原代码逐行平移（代码生成零漂移），windows 块以 `tokio::signal::ctrl_c` 两段等价（首击置 watch 排空、排空期第二击立即退出码 0，与 unix 口径一致）。验证口径：unix 侧 138 tests + fmt + clippy 三道门全绿、CI dry-run 5/5 全绿。修复链：494f9c7 + 4571fff（审查回合注释修正）。

## 7. 文档滚动（双语对）

- **README.md / README.zh-CN.md**：Quickstart「装」节改为一键安装三形态——unix `curl | sh`、Windows `irm | iex`、源码构建降为备选（保留原文）。
- **docs/deployment.md / .zh-CN.md**：新增「分发与安装」节——产物矩阵表、目标机依赖（Linux glibc ≥2.35 + libssl3，覆盖 2022 后主流发行版）、tag 语义（`vMAJOR.MINOR.PATCH` ↔ Cargo.toml）、发布 runbook（§10）、`LINGTAI_DOWNLOAD_BASE` 镜像逃生舱、install.sh 本地测试法（§8）。

## 8. 测试与验收

- **install.sh 本地全流程测**：`python3 -m http.server` 模拟 release 布局（假 tar.gz + checksums.txt），`LINGTAI_DOWNLOAD_BASE=http://127.0.0.1:PORT LINGTAI_VERSION=v0.1.0 bash install.sh --install-dir <tmp>`——真下载、真校验、真安装、真验证；另测 checksums 篡改负例（期望中止）。shellcheck 过一遍。
- **workflow_dispatch dry-run**：5 target 矩阵 + 冒烟全绿 = 管线验收。
- **install.ps1**：本机无 PowerShell 无法本地测——首次发布前在 Windows runner 手动验收（已知边界，见 §9）。
- **`--version`**：既有面零改动（§6 版本链事实），计划内只做输出格式断言（`lingtai 0.1.0`）。
- **终验**：真打 `v0.1.0` tag → Release 出现 6 资产（5 产物 + checksums）→ 本机 `curl | sh` 装出 `lingtai --version` = 0.1.0。

## 9. 已知边界

1. **Windows 兼容性**：代码面 cfg 干净但零历史验证；CI 冒烟（serve + doctor）兜底主链路，边缘面（PG 部署、docs symlink 摄取等）在 Windows 上未验证——文档记档 SQLite 本地形态为 Windows 支持面。
2. **Linux 产物动态链接**：目标机需 glibc ≥2.35 + libssl3；musl 静态为后备升级路径（R-M90-3 反面记档）。
3. **GitHub API 匿名限流**（60 req/h/IP）：影响 latest 解析；install.sh 报错文案已含 `--version` 绕行指路。
4. **install.ps1 无本地测试面**：靠 Windows runner 手动验收。

## 10. 发布 runbook

1. 改 `Cargo.toml [workspace.package] version` → commit。
2. （可选防呆）Actions 页手动 `workflow_dispatch` 跑 dry-run 确认矩阵全绿。
3. `git tag vX.Y.Z && git push origin vX.Y.Z`。
4. CI 自动：校验一致性 → 建 Release → 上传 6 资产。
5. 验收：Release 页资产齐 + 一台干净机器 `curl | sh` 装出正确版本。

首版 `v0.1.0`（对齐当前 Cargo.toml）。
