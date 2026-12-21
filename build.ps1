# build.ps1 — TrainerManager 便携版打包脚本（阶段 4 交付，契约 §4.1）
# 产出：dist\TrainerManager-vX.Y.Z-portable.zip（解压即用）
#
# 用法：
#   pwsh build.ps1                     # 跑测试 + release 构建 + 打包
#   pwsh build.ps1 -SkipTests          # 跳过测试
#   pwsh build.ps1 -WithWebView2       # 附带 WebView2 Evergreen 安装器（设置页离线可用）
#   pwsh build.ps1 -Version 5.33.0     # 覆盖版本号（默认取 crates/app/Cargo.toml）
#
# 说明：默认不捆绑 Fixed Version Runtime（保小包体，坑 2 对策）；
#       -WithWebView2 附带的是微软官方 Evergreen 安装器（~2MB），目标机装一次即可。

param(
    [switch]$SkipTests,
    [switch]$WithWebView2,
    [string]$Version
)

$ErrorActionPreference = "Stop"
$root = $PSScriptRoot

# ---- 版本号：默认从 crates/app/Cargo.toml 的 [package] version 取 ----
if (-not $Version) {
    $cargo = Get-Content (Join-Path $root "crates\app\Cargo.toml") -Raw -Encoding UTF8
    if ($cargo -match '(?m)^version\s*=\s*"([^"]+)"') { $Version = $Matches[1] }
    else { throw "无法从 crates/app/Cargo.toml 解析版本号" }
}
$pkgName = "TrainerManager-v$Version-portable"
$dist = Join-Path $root "dist"

Write-Host "==> TrainerManager 便携打包 v$Version" -ForegroundColor Cyan

# ---- 测试（可用 -SkipTests 跳过）----
if (-not $SkipTests) {
    Write-Host "==> cargo test --workspace"
    Push-Location $root
    try {
        cargo test --workspace --quiet
        if ($LASTEXITCODE -ne 0) { throw "测试失败（exit $LASTEXITCODE），中止打包" }
    } finally { Pop-Location }
}

# ---- release 构建 ----
Write-Host "==> cargo build --release"
Push-Location $root
try {
    cargo build --release
    if ($LASTEXITCODE -ne 0) { throw "构建失败（exit $LASTEXITCODE）" }
} finally { Pop-Location }

$exe = Join-Path $root "target\release\TrainerManager.exe"
if (-not (Test-Path $exe)) { throw "找不到构建产物：$exe" }

# ---- 组装便携目录（exe 放包根 = 解压即用，便携根即解压目录）----
$stage = Join-Path $dist $pkgName
if (Test-Path $stage) { Remove-Item $stage -Recurse -Force }
New-Item -ItemType Directory -Path $stage -Force | Out-Null
Copy-Item $exe $stage

if ($WithWebView2) {
    # 微软官方 Evergreen 引导安装器（联网下载；目标机装一次，之后系统级生效）
    $wv2 = Join-Path $stage "Microsoft_WebView2_EvergreenSetup.exe"
    Write-Host "==> 下载 WebView2 Evergreen 安装器"
    Invoke-WebRequest -Uri "https://go.microsoft.com/fwlink/p/?LinkId=2124703" `
        -OutFile $wv2 -UseBasicParsing
    if ((Get-Item $wv2).Length -lt 1MB) { throw "WebView2 安装器下载异常（体积过小）" }
}

# ---- 压缩 ----
$zip = Join-Path $dist "$pkgName.zip"
if (Test-Path $zip) { Remove-Item $zip -Force }
Compress-Archive -Path (Join-Path $stage "*") -DestinationPath $zip -CompressionLevel Optimal

$size = [math]::Round((Get-Item $zip).Length / 1MB, 2)
Write-Host "==> 完成：$zip（$size MB）" -ForegroundColor Green
Write-Host "    解压到任意目录直接运行 TrainerManager.exe 即可（绿色便携，无安装步骤）。"