# M90：install.sh + GitHub Releases 预编译产物分发 — 实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 三平台 5 target 预编译产物 + `curl | sh` / `irm | iex` 一键安装 + tag 触发的自动发布管线。

**Architecture:** 手写 `.github/workflows/release.yml`（4 build job + 1 release job）产出带版本的 tar.gz/zip 与 checksums.txt；仓库根 `install.sh`（POSIX sh）/ `install.ps1`（PowerShell）负责探测→下载→sha256 校验→原子安装→PATH 注入→`--version` 验证。

**Tech Stack:** GitHub Actions（matrix + container ubuntu:22.04 锁 glibc 2.35）、POSIX sh、PowerShell 5+、python3 http.server（本地测试模拟）。

**Spec:** `docs/archive/specs/2026-11-29-lingtai-m90-install-releases-design.md`（裁定 R-M90-1..8；实施时与计划同读）

## Global Constraints

- **零 Rust 代码改动**（spec §6：`--version` 已存在于 `crates/lingtai-cli/src/cli/args.rs:10`，输出 `lingtai 0.1.0`）。
- **冻结契约零触碰**：`scripts/` 房冻面不动；`config.example.toml` 零生效键不动；本计划所有新增文件在仓库根与 `.github/workflows/`、`docs/`。
- **实施驻 worktree 分支 `m90-install-releases`**（SDD 规约；执行者开工先建 worktree，完成后走合并流程）。
- **脚本用户可见输出用英文**（curl|sh 国际惯例、错误可搜索）；**代码/脚本注释用中文**（仓库语言规约）。
- **产物命名契约**：`lingtai-v{tag}-{target}.tar.gz`（Windows 为 `.zip`，内含顶层 `lingtai.exe`；tar.gz 内含顶层 `lingtai`）。5 target：`aarch64-apple-darwin` / `x86_64-apple-darwin` / `x86_64-unknown-linux-gnu` / `aarch64-unknown-linux-gnu` / `x86_64-pc-windows-msvc`。
- **checksums.txt 格式**：`sha256sum` 标准两列（`<64位hex>␣␣<文件名>`，LF 行尾，Linux 单点生成）。
- **版本解析优先级**：`--version` > `$LINGTAI_VERSION` > GitHub API latest；下载基座 `$LINGTAI_DOWNLOAD_BASE` 可覆盖（缺省 `https://github.com/shichenzhe/lingtai/releases/download`）。
- **安装目录**：unix 缺省 `~/.local/bin`（`--install-dir` 覆盖）；Windows 缺省 `%LOCALAPPDATA%\lingtai\bin`（`-InstallDir` 覆盖）。
- **冒烟走零配置主路径**：`lingtai serve`（不传 config，默认 bind 0.0.0.0:8420 + `./data`）→ `LINGTAI_URL=http://127.0.0.1:8420 lingtai doctor` 期望 rc=0——同时验证「零配置直跑」产品承诺。
- 本机无 shellcheck / actionlint / PowerShell——lint 步骤写为「有则跑，无则记档跳过」，不算失败。

---

### Task 1: `install.sh` + 本地模拟全流程测试

**Files:**
- Create: `install.sh`（仓库根，chmod 755）

**Interfaces:**
- Consumes: GitHub Release 资产布局 `$base/$tag/lingtai-v$tag-$target.tar.gz` + `$base/$tag/checksums.txt`（Task 3 的 release job 按此产出；本任务用本地模拟服务器先行验证）。
- Produces: 安装器入口 `https://raw.githubusercontent.com/shichenzhe/lingtai/main/install.sh`（Task 4 文档引用）；二进制落地 `$install_dir/lingtai`。

- [ ] **Step 1: 建 worktree**

```bash
cd /Users/hjx/workspace/shu-yuanshen/lingtai
git worktree add ../lingtai-m90 -b m90-install-releases
cd ../lingtai-m90
```

后续所有 Task 在 worktree 内执行。

- [ ] **Step 2: 写 `install.sh` 全文**

```sh
#!/bin/sh
# lingtai 一键安装器（M90）——从 GitHub Releases 下载预编译产物安装到用户目录。
# 用法:
#   curl -fsSL https://raw.githubusercontent.com/shichenzhe/lingtai/main/install.sh | sh
# 参数:   --version vX.Y.Z   指定版本（缺省解析 latest）
#         --install-dir DIR  安装目录（缺省 ~/.local/bin）
# 环境变量: LINGTAI_VERSION（同 --version）/ LINGTAI_DOWNLOAD_BASE（镜像基座，
#           缺省 https://github.com/shichenzhe/lingtai/releases/download）
set -eu

REPO="shichenzhe/lingtai"
DEFAULT_BASE="https://github.com/${REPO}/releases/download"

err()  { echo "lingtai-install: error: $*" >&2; exit 1; }
info() { echo "==> $*"; }

# ---- 参数与环境 ----
tag=""
install_dir="${HOME}/.local/bin"
while [ $# -gt 0 ]; do
  case "$1" in
    --version)      [ $# -ge 2 ] || err "--version needs a value"; tag="$2"; shift 2 ;;
    --install-dir)  [ $# -ge 2 ] || err "--install-dir needs a value"; install_dir="$2"; shift 2 ;;
    -h|--help)      sed -n '2,8p' "$0"; exit 0 ;;
    *)              err "unknown argument: $1 (see --help)" ;;
  esac
done

# ---- 版本解析: --version > LINGTAI_VERSION > API latest ----
if [ -z "$tag" ] && [ -n "${LINGTAI_VERSION:-}" ]; then tag="$LINGTAI_VERSION"; fi
if [ -z "$tag" ]; then
  info "Resolving latest release from GitHub API..."
  tag=$(curl -fsSL "https://api.github.com/repos/${REPO}/releases/latest" \
        | sed -n 's/.*"tag_name": *"\([^"]*\)".*/\1/p' | head -1) || true
  [ -n "$tag" ] || err "failed to resolve latest release (anonymous API rate limit? retry later, or specify --version vX.Y.Z)"
fi
case "$tag" in
  v[0-9]*) ;;
  *) err "version must look like v0.1.0, got: $tag" ;;
esac
ver="${tag#v}"

# ---- 平台探测 → target triple ----
os=$(uname -s); arch=$(uname -m)
case "$os" in Darwin) os=darwin ;; Linux) os=linux ;; *) err "unsupported OS: $os" ;; esac
case "$arch" in x86_64|amd64) arch=x86_64 ;; aarch64|arm64) arch=aarch64 ;; *) err "unsupported arch: $arch" ;; esac
case "$os:$arch" in
  darwin:aarch64) target=aarch64-apple-darwin ;;
  darwin:x86_64)  target=x86_64-apple-darwin ;;
  linux:x86_64)   target=x86_64-unknown-linux-gnu ;;
  linux:aarch64)  target=aarch64-unknown-linux-gnu ;;
  *) err "no prebuilt binary for ${os}/${arch}; build from source: cargo build --release" ;;
esac

# ---- 下载 + sha256 校验 ----
base="${LINGTAI_DOWNLOAD_BASE:-$DEFAULT_BASE}"
file="lingtai-${tag}-${target}.tar.gz"
tmp=$(mktemp -d) || err "mktemp failed"
trap 'rm -rf "$tmp"' EXIT
info "Downloading ${base}/${tag}/${file}"
curl -fsSL -o "$tmp/$file"          "${base}/${tag}/${file}"          || err "download failed: ${base}/${tag}/${file}"
curl -fsSL -o "$tmp/checksums.txt"  "${base}/${tag}/checksums.txt"    || err "download failed: ${base}/${tag}/checksums.txt"

expected=$(awk -v f="$file" '$2 == f {print $1}' "$tmp/checksums.txt")
[ -n "$expected" ] || err "no checksum entry for $file in checksums.txt"
if command -v sha256sum >/dev/null 2>&1; then
  actual=$(sha256sum "$tmp/$file" | awk '{print $1}')
elif command -v shasum >/dev/null 2>&1; then
  actual=$(shasum -a 256 "$tmp/$file" | awk '{print $1}')
else
  err "need sha256sum or shasum on PATH"
fi
[ "$actual" = "$expected" ] || err "checksum mismatch for $file: expected $expected, got $actual"

# ---- 解压 + 原子安装 ----
tar -xzf "$tmp/$file" -C "$tmp" || err "extract failed (corrupt archive?)"
[ -f "$tmp/lingtai" ] || err "archive does not contain a top-level 'lingtai' binary"
mkdir -p "$install_dir" || err "cannot create install dir: $install_dir"
cp "$tmp/lingtai" "$install_dir/.lingtai.new" || err "cannot write to $install_dir (permission?)"
chmod 755 "$install_dir/.lingtai.new"
mv -f "$install_dir/.lingtai.new" "$install_dir/lingtai" || { rm -f "$install_dir/.lingtai.new"; err "install failed"; }

# ---- PATH 注入（不在 PATH 时写入首个存在的 rc）----
case ":$PATH:" in
  *":$install_dir:"*) info "$install_dir is already on PATH" ;;
  *)
    rc=""
    for candidate in "$HOME/.zshrc" "$HOME/.zprofile" "$HOME/.bashrc" "$HOME/.profile"; do
      if [ -f "$candidate" ]; then rc="$candidate"; break; fi
    done
    if [ -n "$rc" ]; then
      printf '\n# added by lingtai install\nexport PATH="%s:$PATH"\n' "$install_dir" >> "$rc"
      info "Added $install_dir to PATH in $rc -- restart your terminal, or run: source $rc"
    else
      info "NOTICE: $install_dir is not on PATH and no rc file found; add it manually"
    fi
    ;;
esac

# ---- 装后验证: 二进制可跑且版本一致 ----
got=$("$install_dir/lingtai" --version | awk '{print $2}') || err "installed binary failed to run"
[ "$got" = "$ver" ] || err "installed version ($got) != requested ($ver)"

info "lingtai $ver installed to $install_dir/lingtai"
info "Next steps:"
info "  lingtai serve                # start server (SQLite zero-config, http://127.0.0.1:8420)"
info "  lingtai install claude-code  # wire into an AI assistant (see lingtai install --help)"
info "  lingtai doctor               # connectivity self-check"
```

`chmod 755 install.sh`。

- [ ] **Step 3: 本地模拟 release 布局（正例测试装置）**

在 worktree 内执行（用真二进制当产物，`--version` 验证才真实）：

```bash
mkdir -p /tmp/lt-rel/v0.1.0 /tmp/lt-stage
cp target/release/lingtai /tmp/lt-stage/lingtai    # 先 cargo build --release 若无产物
tar -czf /tmp/lt-rel/v0.1.0/lingtai-v0.1.0-aarch64-apple-darwin.tar.gz -C /tmp/lt-stage lingtai
(cd /tmp/lt-rel/v0.1.0 && shasum -a 256 lingtai-* > checksums.txt)
(cd /tmp/lt-rel && python3 -m http.server 18080 &>/dev/null &)   # 记下 PID 备清理
```

- [ ] **Step 4: 正例——HOME 重定向防污染真实 rc**

```bash
mkdir -p /tmp/lt-fakehome && echo '# my rc' > /tmp/lt-fakehome/.zshrc
env -i HOME=/tmp/lt-fakehome PATH=/usr/bin:/bin \
  LINGTAI_DOWNLOAD_BASE=http://127.0.0.1:18080 LINGTAI_VERSION=v0.1.0 \
  sh install.sh --install-dir /tmp/lt-fakehome/.local/bin
```

Expected: 退出码 0；末行 `==> lingtai 0.1.0 installed to ...`；`/tmp/lt-fakehome/.local/bin/lingtai --version` 输出 `lingtai 0.1.0`；`/tmp/lt-fakehome/.zshrc` 尾部追加 `# added by lingtai install` + `export PATH=` 行且原有 `# my rc` 保留。

- [ ] **Step 5: 负例×3——校验篡改 / 未知参数 / 版本格式**

```bash
# 5a. checksum 篡改 → 期望 checksum mismatch 退出非零
sed -i '' 's/^0/1/' /tmp/lt-rel/v0.1.0/checksums.txt   # 破坏首字符（首字段是 hash）
env -i HOME=/tmp/lt-fakehome PATH=/usr/bin:/bin \
  LINGTAI_DOWNLOAD_BASE=http://127.0.0.1:18080 LINGTAI_VERSION=v0.1.0 \
  sh install.sh --install-dir /tmp/lt-fakehome/.local/bin && echo "FAIL: should have errored" || echo "OK: rejected"
(cd /tmp/lt-rel/v0.1.0 && shasum -a 256 lingtai-* > checksums.txt)   # 还原
# 5b. 未知参数
sh install.sh --bogus 2>&1 | grep -q "unknown argument" || echo "FAIL"
# 5c. 版本无 v 前缀
sh install.sh --version 0.1.0 2>&1 | grep -q "must look like v0.1.0" || echo "FAIL"
```

Expected: 5a 打印 `OK: rejected`（脚本退出码非零 + `checksum mismatch`）；5b/5c 各命中报错文案。

- [ ] **Step 6: shellcheck（有则跑，无则记档跳过）**

```bash
command -v shellcheck && shellcheck install.sh || echo "shellcheck not installed -- skipped (记档)"
```

- [ ] **Step 7: Commit**

```bash
git add install.sh
git commit -m "feat(m90): install.sh 一键安装器——POSIX sh/平台探测/sha256 校验/原子安装/PATH 注入/装后版本验证"
```

---

### Task 2: `install.ps1`（Windows 对应物）

**Files:**
- Create: `install.ps1`（仓库根）

**Interfaces:**
- Consumes: 同 Task 1 的资产布局（zip 形态：`lingtai-v{tag}-x86_64-pc-windows-msvc.zip` 内含顶层 `lingtai.exe`）。
- Produces: `https://raw.githubusercontent.com/shichenzhe/lingtai/main/install.ps1`（Task 4 文档引用）。

本机无 PowerShell 无法执行测试——本任务交付静态成品，运行验证由 Task 5 的 Windows CI job 与发布前手动验收覆盖（spec §9 已知边界）。

- [ ] **Step 1: 写 `install.ps1` 全文**

```powershell
# lingtai 一键安装器 Windows 版（M90）——从 GitHub Releases 下载预编译产物安装到用户目录。
# 用法（管道形态，参数走环境变量）:
#   $env:LINGTAI_VERSION = "v0.1.0"   # 可选，缺省解析 latest
#   irm https://raw.githubusercontent.com/shichenzhe/lingtai/main/install.ps1 | iex
# 下载后调用形态支持参数: .\install.ps1 -Version v0.1.0 -InstallDir D:\bin
param(
    [string]$Version,
    [string]$InstallDir
)
$ErrorActionPreference = "Stop"

$Repo = "shichenzhe/lingtai"
$Base = if ($env:LINGTAI_DOWNLOAD_BASE) { $env:LINGTAI_DOWNLOAD_BASE } else { "https://github.com/$Repo/releases/download" }
$Target = "x86_64-pc-windows-msvc"

# ---- 版本解析: -Version > $env:LINGTAI_VERSION > API latest ----
if (-not $Version) { $Version = $env:LINGTAI_VERSION }
if (-not $Version) {
    Write-Host "==> Resolving latest release from GitHub API..."
    $rel = Invoke-RestMethod -Uri "https://api.github.com/repos/$Repo/releases/latest"
    $Version = $rel.tag_name
}
if ($Version -notmatch '^v\d+\.\d+\.\d+$') {
    throw "version must look like v0.1.0, got: $Version"
}
$ver = $Version.TrimStart("v")

if (-not $InstallDir) { $InstallDir = "$env:LOCALAPPDATA\lingtai\bin" }
$file = "lingtai-$Version-$Target.zip"

# ---- 下载 + sha256 校验 ----
$tmp = Join-Path ([System.IO.Path]::GetTempPath()) ([guid]::NewGuid().ToString())
New-Item -ItemType Directory -Force -Path $tmp | Out-Null
try {
    Write-Host "==> Downloading $Base/$Version/$file"
    Invoke-WebRequest -Uri "$Base/$Version/$file" -OutFile (Join-Path $tmp $file)
    Invoke-WebRequest -Uri "$Base/$Version/checksums.txt" -OutFile (Join-Path $tmp "checksums.txt")

    $expected = (Select-String -Path (Join-Path $tmp "checksums.txt") `
        -Pattern ("^([0-9a-f]{64})\s+" + [regex]::Escape($file))).Matches.Groups[1].Value
    if (-not $expected) { throw "no checksum entry for $file in checksums.txt" }
    $actual = (Get-FileHash -Algorithm SHA256 (Join-Path $tmp $file)).Hash.ToLower()
    if ($actual -ne $expected) { throw "checksum mismatch for ${file}: expected $expected, got $actual" }

    # ---- 解压 + 安装 ----
    Expand-Archive -Path (Join-Path $tmp $file) -DestinationPath $tmp -Force
    if (-not (Test-Path (Join-Path $tmp "lingtai.exe"))) { throw "archive does not contain a top-level 'lingtai.exe'" }
    New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
    Move-Item -Force (Join-Path $tmp "lingtai.exe") (Join-Path $InstallDir "lingtai.exe")
} finally {
    Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
}

# ---- PATH 用户级持久化（注册表，不改 $PROFILE）----
$userPath = [Environment]::GetEnvironmentVariable("Path", "User")
if ($userPath -notlike "*$InstallDir*") {
    [Environment]::SetEnvironmentVariable("Path", "$InstallDir;$userPath", "User")
    Write-Host "==> Added $InstallDir to user PATH -- restart your terminal"
}

# ---- 装后验证 ----
$line = & (Join-Path $InstallDir "lingtai.exe") --version
$got = ($line -split '\s+')[1]
if ($got -ne $ver) { throw "installed version ($got) != requested ($ver)" }

Write-Host "==> lingtai $ver installed to $InstallDir\lingtai.exe"
Write-Host "==> Next steps:"
Write-Host "    lingtai serve                # start server (SQLite zero-config, http://127.0.0.1:8420)"
Write-Host "    lingtai install claude-code  # wire into an AI assistant"
Write-Host "    lingtai doctor               # connectivity self-check"
```

- [ ] **Step 2: Commit**

```bash
git add install.ps1
git commit -m "feat(m90): install.ps1 Windows 安装器——irm|iex 形态/Get-FileHash 校验/注册表级 PATH/装后版本验证（本机无 PowerShell，运行验证走 CI+发布前手动）"
```

---

### Task 3: `.github/workflows/release.yml`（发布管线）

**Files:**
- Create: `.github/workflows/release.yml`

**Interfaces:**
- Consumes: Task 1/2 的资产命名契约（`lingtai-v{tag}-{target}.tar.gz|.zip` + `checksums.txt`）。
- Produces: tag push 时 GitHub Release 含 6 资产；workflow_dispatch 时 dry-run（构建+冒烟不上传）。

- [ ] **Step 1: 写 `release.yml` 全文**

```yaml
# M90 发布管线：tag push v* → 5 target 构建 + 冒烟 → Release（6 资产）。
# workflow_dispatch = dry-run（构建+冒烟，不上传）——首次发布与矩阵变更前先手动跑。
# 设计: docs/archive/specs/2026-11-29-lingtai-m90-install-releases-design.md（R-M90-3/4/5/7/8）
name: release

on:
  push:
    tags: ['v*']
  workflow_dispatch: {}

permissions:
  contents: write

jobs:
  build-macos:
    runs-on: macos-14
    strategy:
      matrix:
        target: [aarch64-apple-darwin, x86_64-apple-darwin]
    steps:
      - uses: actions/checkout@v4
      - uses: dtolnay/rust-toolchain@stable
        with:
          target: ${{ matrix.target }}
      - run: cargo build --release --target ${{ matrix.target }}
      - name: package
        run: |
          # dry-run（非 tag 触发）无 tag ref → 版本从 Cargo.toml 取（R-M90-8 同源）
          if [ "$GITHUB_REF_TYPE" = "tag" ]; then tag="$GITHUB_REF_NAME"; else tag="v$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"; fi
          file="lingtai-$tag-${{ matrix.target }}.tar.gz"
          tar -czf "$file" -C "target/${{ matrix.target }}/release" lingtai
          echo "FILE=$file" >> "$GITHUB_ENV"
      - name: smoke（产物真实可跑 + 零配置 serve + doctor）
        run: |
          bin="target/${{ matrix.target }}/release/lingtai"
          # x86_64 产物在 arm64 runner 经 Rosetta 执行（macos-14 预装）
          if [ "${{ matrix.target }}" = "x86_64-apple-darwin" ]; then
            arch -x86_64 "$bin" --version | grep -q "^lingtai "
            arch -x86_64 "$bin" serve &
          else
            "$bin" --version | grep -q "^lingtai "
            "$bin" serve &
          fi
          pid=$!
          sleep 8
          LINGTAI_URL=http://127.0.0.1:8420 "$bin" doctor
          kill "$pid"
      - uses: actions/upload-artifact@v4
        with:
          name: asset-${{ matrix.target }}
          path: ${{ env.FILE }}
          if-no-files-found: error

  build-linux-x64:
    runs-on: ubuntu-latest
    container: ubuntu:22.04   # 锁 glibc 2.35 基线（R-M90-3），不随 runner 镜像漂移
    steps:
      - run: apt-get update && apt-get install -y --no-install-recommends
             ca-certificates curl git gzip pkg-config libssl-dev build-essential
      - uses: actions/checkout@v4
      - uses: dtolnay/rust-toolchain@stable
      - run: cargo build --release
      - name: package
        run: |
          if [ "$GITHUB_REF_TYPE" = "tag" ]; then tag="$GITHUB_REF_NAME"; else tag="v$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"; fi
          tar -czf "lingtai-$tag-x86_64-unknown-linux-gnu.tar.gz" -C target/release lingtai
      - name: smoke
        run: |
          target/release/lingtai --version | grep -q "^lingtai "
          target/release/lingtai serve &
          pid=$!
          sleep 8
          LINGTAI_URL=http://127.0.0.1:8420 target/release/lingtai doctor
          kill "$pid"
      - uses: actions/upload-artifact@v4
        with:
          name: asset-x86_64-unknown-linux-gnu
          path: lingtai-*.tar.gz
          if-no-files-found: error

  build-linux-arm64:
    runs-on: ubuntu-24.04-arm  # 公共仓库免费 ARM runner，原生构建避 openssl 交叉坑（R-M90-4）
    container: ubuntu:22.04
    steps:
      - run: apt-get update && apt-get install -y --no-install-recommends
             ca-certificates curl git gzip pkg-config libssl-dev build-essential
      - uses: actions/checkout@v4
      - uses: dtolnay/rust-toolchain@stable
      - run: cargo build --release
      - name: package
        run: |
          if [ "$GITHUB_REF_TYPE" = "tag" ]; then tag="$GITHUB_REF_NAME"; else tag="v$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"; fi
          tar -czf "lingtai-$tag-aarch64-unknown-linux-gnu.tar.gz" -C target/release lingtai
      - name: smoke
        run: |
          target/release/lingtai --version | grep -q "^lingtai "
          target/release/lingtai serve &
          pid=$!
          sleep 8
          LINGTAI_URL=http://127.0.0.1:8420 target/release/lingtai doctor
          kill "$pid"
      - uses: actions/upload-artifact@v4
        with:
          name: asset-aarch64-unknown-linux-gnu
          path: lingtai-*.tar.gz
          if-no-files-found: error

  build-windows:
    runs-on: windows-latest
    steps:
      - uses: actions/checkout@v4
      - uses: dtolnay/rust-toolchain@stable
      - run: cargo build --release
      - name: package
        shell: bash
        run: |
          if [ "$GITHUB_REF_TYPE" = "tag" ]; then tag="$GITHUB_REF_NAME"; else tag="v$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"; fi
          echo "TAG=$tag" >> "$GITHUB_ENV"
      - name: package-zip
        shell: pwsh
        run: Compress-Archive -Path target/release/lingtai.exe -DestinationPath "lingtai-$env:TAG-x86_64-pc-windows-msvc.zip"
      - name: smoke
        shell: pwsh
        run: |
          target\release\lingtai.exe --version | Select-String -Pattern '^lingtai '
          $p = Start-Process -FilePath target\release\lingtai.exe -ArgumentList "serve" -PassThru
          Start-Sleep -Seconds 10
          $env:LINGTAI_URL = "http://127.0.0.1:8420"
          target\release\lingtai.exe doctor
          if ($LASTEXITCODE -ne 0) { Stop-Process -Force $p; exit 1 }
          Stop-Process -Force $p
      - uses: actions/upload-artifact@v4
        with:
          name: asset-x86_64-pc-windows-msvc
          path: lingtai-*.zip
          if-no-files-found: error

  release:
    if: startsWith(github.ref, 'refs/tags/v')   # dry-run 不建 Release（R-M90-7）
    needs: [build-macos, build-linux-x64, build-linux-arm64, build-windows]
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - name: tag ↔ Cargo.toml 一致性校验（R-M90-8）
        run: |
          ver=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
          [ "$GITHUB_REF_NAME" = "v$ver" ] || { echo "tag $GITHUB_REF_NAME != Cargo.toml version $ver"; exit 1; }
      - uses: actions/download-artifact@v4
        with:
          path: dist
      - name: checksums（单点生成，文件名与资产名一致）
        run: |
          cd dist
          mv */* . && rmdir asset-* 2>/dev/null || true
          sha256sum lingtai-* > checksums.txt
          cat checksums.txt
      - name: create release
        env:
          GH_TOKEN: ${{ github.token }}
        run: |
          gh release create "$GITHUB_REF_NAME" dist/* \
            --title "lingtai $GITHUB_REF_NAME" \
            --notes "Prebuilt binaries for $GITHUB_REF_NAME. Install: curl -fsSL https://raw.githubusercontent.com/shichenzhe/lingtai/main/install.sh | sh (unix) / irm https://raw.githubusercontent.com/shichenzhe/lingtai/main/install.ps1 | iex (Windows). Linux builds require glibc >= 2.35 + libssl3."
```

- [ ] **Step 2: 本地冒烟命令序列预演（linux 命令在 macOS 上同构可跑）**

```bash
cargo build --release
target/release/lingtai --version | grep -q '^lingtai ' && echo OK-version
target/release/lingtai serve & pid=$!
sleep 8
LINGTAI_URL=http://127.0.0.1:8420 target/release/lingtai doctor && echo OK-doctor
kill "$pid"; rm -rf ./data   # 清冒烟残留（serve 默认数据目录）
```

Expected: `OK-version` 与 `OK-doctor` 都出现（doctor rc=0）。这是冒烟 step 的可执行性预演。

- [ ] **Step 3: YAML 校验**

```bash
python3 -c "import yaml,sys; yaml.safe_load(open('.github/workflows/release.yml')); print('yaml ok')"
command -v actionlint && actionlint .github/workflows/release.yml || echo "actionlint not installed -- skipped (记档)"
```

Expected: `yaml ok`（actionlint 无则跳过）。

- [ ] **Step 4: Commit**

```bash
git add .github/workflows/release.yml
git commit -m "feat(m90): release.yml 发布管线——4 job/5 target/容器锁 glibc 2.35/Rosetta 冒烟/tag↔version 强校验/checksums 单点生成/workflow_dispatch dry-run"
```

---

### Task 4: 文档滚动（README×2 + deployment×2）

**Files:**
- Modify: `README.md`（Quickstart「1. 装」节 + 后续命令前缀）
- Modify: `README.zh-CN.md`（同上中文版）
- Modify: `docs/deployment.md`（新增「分发与安装」节）
- Modify: `docs/deployment.zh-CN.md`（同节中文版）

**Interfaces:**
- Consumes: Task 1/2 的安装命令与 Task 3 的产物矩阵事实。
- Produces: 无（文档终态）。

- [ ] **Step 1: README.zh-CN.md Quickstart 改写**

「### 1. 装」节替换为：

```markdown
### 1. 装

一键安装（预编译产物，GitHub Releases；macOS arm64/x64 + Linux x64/arm64 + Windows x64）：

```bash
curl -fsSL https://raw.githubusercontent.com/shichenzhe/lingtai/main/install.sh | sh
```

Windows（PowerShell）：

```powershell
irm https://raw.githubusercontent.com/shichenzhe/lingtai/main/install.ps1 | iex
```

缺省装 `~/.local/bin`（Windows `%LOCALAPPDATA%\lingtai\bin`），不在 PATH 时自动写入 shell rc；重跑即升级。指定版本 `--version vX.Y.Z` / `$LINGTAI_VERSION`；镜像基座 `$LINGTAI_DOWNLOAD_BASE`；自定目录 `--install-dir`。Linux 产物要求 glibc ≥ 2.35 + libssl3（2022 后主流发行版）；更多见 docs/deployment.zh-CN.md「分发与安装」。

源码构建（备选）：`cargo build --release`（Rust 1.85+，产物 `./target/release/lingtai`）。
```

「### 2. 起」起三处 `./target/release/lingtai` 前缀改为 `lingtai`（serve/doctor/save/search/get 冒烟命令——一键安装用户无 target 路径）。

- [ ] **Step 2: README.md 同步英文版**

「1. Install」节替换为对应英文（安装命令相同，说明文字英译）；「2. Run」的命令前缀同步去 `./target/release/`。

- [ ] **Step 3: docs/deployment.zh-CN.md 新增「分发与安装」节**

在「## 1. 备份与灾备」前插入：

```markdown
## 0. 分发与安装（M90）

预编译产物经 GitHub Releases 分发，`curl | sh` / `irm | iex` 一键安装（脚本在仓库根 `install.sh` / `install.ps1`）：

```bash
curl -fsSL https://raw.githubusercontent.com/shichenzhe/lingtai/main/install.sh | sh          # macOS / Linux
# Windows: irm https://raw.githubusercontent.com/shichenzhe/lingtai/main/install.ps1 | iex
```

| 项 | 值 |
|---|---|
| 产物矩阵 | darwin arm64/x64、linux x86_64/aarch64（glibc）、windows x86_64（msvc）——5 target |
| 产物命名 | `lingtai-v{tag}-{target}.tar.gz`（Windows `.zip`）+ `checksums.txt`（sha256） |
| 安装目录 | `~/.local/bin` / `%LOCALAPPDATA%\lingtai\bin`（用户级无 sudo；`--install-dir` 可覆盖） |
| 目标机依赖 | Linux：glibc ≥ 2.35 + libssl3（构建容器锁 ubuntu:22.04 基线）；macOS/Windows 无额外依赖 |
| 版本控制 | 缺省 latest（GitHub API）；`--version` / `$LINGTAI_VERSION` 指定；镜像 `$LINGTAI_DOWNLOAD_BASE` |
| 发布管线 | `.github/workflows/release.yml`：tag `v*` push 触发构建+冒烟+建 Release；`workflow_dispatch` 为 dry-run（不上传）；tag ↔ Cargo.toml version 强校验 |

发布 runbook：改 `[workspace.package] version` → commit →（可选）Actions 手动 dry-run 验矩阵 → `git tag vX.Y.Z && git push origin vX.Y.Z` → Release 6 资产（5 产物 + checksums.txt）。

install.sh 本地测试法：`python3 -m http.server` 起目录服务模拟 release 布局（`v0.1.0/lingtai-v0.1.0-<target>.tar.gz` + `checksums.txt`），`LINGTAI_DOWNLOAD_BASE=http://127.0.0.1:<port> LINGTAI_VERSION=v0.1.0 sh install.sh --install-dir <tmp>` 全流程真跑（HOME 重定向防污染真实 rc）。

已知边界：musl 静态产物未做（后备路径）；Windows 兼容性靠 CI 冒烟兜底（SQLite 本地形态为支持面）；GitHub API 匿名限流影响 latest 解析时报错指路 `--version` 绕行。
```

- [ ] **Step 4: docs/deployment.md 同步英文版**（同节英译，命令与表格事实一致）。

- [ ] **Step 5: 核对双语一致性后 Commit**

```bash
git add README.md README.zh-CN.md docs/deployment.md docs/deployment.zh-CN.md
git commit -m "docs(m90): 一键安装入口滚动——README 双语 Quickstart 装节改写 + deployment 双语新增分发与安装节（产物矩阵/依赖基座/runbook/本地测试法）"
```

---

### Task 5: dry-run 验证（CI 矩阵真跑）

**Files:** 无新增（验证性任务）。

**Interfaces:**
- Consumes: Task 3 的 workflow（在分支上 dispatch 即用该分支的 workflow 定义）。
- Produces: 矩阵全绿证据 → 合并 main 的放行条件。

- [ ] **Step 1: 推分支**

```bash
git push -u origin m90-install-releases
```

- [ ] **Step 2: 手动触发 dry-run**

gh CLI 或网页：Actions → release → Run workflow（分支 m90-install-releases）。等待完成：

```bash
gh run list --workflow=release.yml --branch=m90-install-releases --limit 1 --json status,conclusion,databaseId
gh run watch <id>   # 或轮询上条
```

Expected: 5 个 build job（macos 双 target 矩阵展开 2 + linux×2 + windows）全部 success；无 release job（非 tag 触发）。

- [ ] **Step 3: Windows job 若红的修复回合**

Windows 零历史验证（spec §9）——若 smoke 红，按日志定位（常见候选：`Select-String` 管道退出码语义 / `Start-Process` 路径 / `&` 调用参数分隔），修复后重推重跑直到绿。macOS x86_64 Rosetta 步骤同理。**本步允许迭代，直到 5 job 全绿。**

- [ ] **Step 4: 记录结论并清临时物**

```bash
rm -rf /tmp/lt-rel /tmp/lt-stage /tmp/lt-fakehome   # Task 1 测试装置
pkill -f "http.server 18080" 2>/dev/null || true
```

dry-run 全绿后本计划实施面完成，进入合并流程（superpowers:finishing-a-development-branch）。**打 tag v0.1.0 是发布动作，须用户显式确认后执行**（spec §10 runbook）。

---

## 验收清单（对照 spec §8）

- [ ] install.sh 本地正例 + 3 负例全过（Task 1）
- [ ] install.ps1 静态成品入库（Task 2；运行验证递延至发布前）
- [ ] dry-run 5 job 全绿（Task 5）
- [ ] 文档双语四文件滚动（Task 4）
- [ ] （发布时）tag v0.1.0 → Release 6 资产 → 干净机 `curl | sh` 装出 `lingtai 0.1.0`
