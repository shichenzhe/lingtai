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
