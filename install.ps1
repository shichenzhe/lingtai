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
# PS 5.1 加固（M90 终审 Important-1）：主力宿主是系统 PowerShell 5.1——
# 静音进度条 + 强制 TLS 1.2（5.1 缺省协议不含 TLS 1.2，github 下载首步即失败；
# IE 引擎未初始化的机器另需 -UseBasicParsing，见下方两处下载）。pwsh 7 下无害（等效或被忽略）。
$ProgressPreference = 'SilentlyContinue'
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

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
    Invoke-WebRequest -UseBasicParsing -Uri "$Base/$Version/$file" -OutFile (Join-Path $tmp $file)
    Invoke-WebRequest -UseBasicParsing -Uri "$Base/$Version/checksums.txt" -OutFile (Join-Path $tmp "checksums.txt")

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
