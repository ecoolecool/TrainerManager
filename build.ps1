$ErrorActionPreference = 'Stop'

# 源码必须带 UTF-8 BOM，否则 csc 按 ANSI 解析中文会出错
$src = Join-Path $PSScriptRoot 'TrainerManager.cs'
$b = [System.IO.File]::ReadAllBytes($src)
if (-not ($b.Length -ge 3 -and $b[0] -eq 0xEF -and $b[1] -eq 0xBB -and $b[2] -eq 0xBF)) {
  $t = [System.IO.File]::ReadAllText($src, [System.Text.Encoding]::UTF8)
  [System.IO.File]::WriteAllText($src, $t, (New-Object System.Text.UTF8Encoding $true))
  Write-Output 'BOM FIXED'
}

$csc = 'C:\Windows\Microsoft.NET\Framework64\v4.0.30319\csc.exe'
$bin = Join-Path $PSScriptRoot 'bin'
New-Item -ItemType Directory -Path $bin -Force | Out-Null
$manifest = Join-Path $PSScriptRoot 'app.manifest'
$out = Join-Path $bin 'TrainerManager.exe'

$cargs = @(
  '/nologo', '/target:winexe',
  "/win32manifest:$manifest",
  '/r:System.Windows.Forms.dll', '/r:System.Drawing.dll', '/r:System.Core.dll',
  "/out:$out",
  $src
)
& $csc @cargs
Write-Output "ExitCode=$LASTEXITCODE"
if (Test-Path $out) { Write-Output ("EXE size=" + (Get-Item $out).Length) }