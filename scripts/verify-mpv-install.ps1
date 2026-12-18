# 端到端验证「按需安装播放器」管线
#
# 这个脚本不依赖 GUI，直接复现 assets.rs::install_mpv 的四个步骤：
#   1. 从本地源（file:// / UNC / 裸路径）取包
#   2. 用 runtime/tools/7zr.exe 解压
#   3. 清理无关文件
#   4. 校验 mpv.exe 并实际运行 --version
#
# 用途：在没有外网、或 GUI 不便调试时，确认管线本身是通的。
#
# 用法：
#   powershell -File scripts\verify-mpv-install.ps1 -Source D:\path\mpv.7z
#   powershell -File scripts\verify-mpv-install.ps1 -MakeFromExisting   # 用现有 mpv 打一个测试包

param(
  [string]$Source = '',
  [switch]$MakeFromExisting,
  [string]$WorkDir = ''
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
if (-not $WorkDir) { $WorkDir = Join-Path $env:TEMP 'mediahub-verify' }

function Step($m) { Write-Host "`n=== $m ===" -ForegroundColor Cyan }
function Ok($m)   { Write-Host "  [OK]   $m" -ForegroundColor Green }
function Fail($m) { Write-Host "  [FAIL] $m" -ForegroundColor Red }

$failures = 0
function Check($cond, $msg) {
  if ($cond) { Ok $msg } else { Fail $msg; $script:failures++ }
}

# ── 准备测试源 ────────────────────────────────────────────
Step '准备测试包'

if ($MakeFromExisting) {
  # 用已有 mpv 打一个包，模拟"远端仓库里的 mpv-x86_64.7z"
  $existing = Join-Path $root 'dist-portable\runtime\mpv'
  if (-not (Test-Path (Join-Path $existing 'mpv.exe'))) {
    throw "没有可用的 mpv 来打包：$existing"
  }
  New-Item -ItemType Directory -Force -Path $WorkDir | Out-Null
  $Source = Join-Path $WorkDir 'mpv-test.7z'
  $zr = Join-Path $root 'runtime\tools\7zr.exe'
  if (-not (Test-Path $zr)) { throw "缺少 7zr：$zr" }
  & $zr a -t7z $Source "$existing\*" -mx1 | Out-Null
  Ok "已打包：$([math]::Round((Get-Item $Source).Length/1MB,1)) MB"
}

if (-not $Source -or -not (Test-Path $Source)) {
  throw "未提供有效的 -Source（或加 -MakeFromExisting 自动生成）"
}
Ok "测试包：$Source（$([math]::Round((Get-Item $Source).Length/1MB,1)) MB）"

# ── 模拟安装目标目录 ──────────────────────────────────────
$testRoot = Join-Path $WorkDir 'install'
if (Test-Path $testRoot) { Remove-Item $testRoot -Recurse -Force }
New-Item -ItemType Directory -Force -Path (Join-Path $testRoot 'runtime\tools') | Out-Null

# 复制 7zr（模拟随包分发）
Copy-Item (Join-Path $root 'runtime\tools\7zr.exe') (Join-Path $testRoot 'runtime\tools\7zr.exe') -Force

# ── 步骤 1：取包 ──────────────────────────────────────────
Step '1. 取包（模拟 download_one 的本地分支）'
$tmpDir = Join-Path $testRoot 'runtime\.mpv-download'
New-Item -ItemType Directory -Force -Path $tmpDir | Out-Null
$archive = Join-Path $tmpDir 'mpv.7z'
Copy-Item $Source $archive -Force
$size = (Get-Item $archive).Length
Check ($size -gt 10MB) "包体完整性（$([math]::Round($size/1MB,1)) MB > 10MB 阈值）"

# ── 步骤 2：解压 ──────────────────────────────────────────
Step '2. 解压（模拟 extract_7z）'
$mpvDir = Join-Path $testRoot 'runtime\mpv'
New-Item -ItemType Directory -Force -Path $mpvDir | Out-Null
& (Join-Path $testRoot 'runtime\tools\7zr.exe') x $archive "-o$mpvDir" -y 2>&1 | Out-Null
$exeOk = Test-Path (Join-Path $mpvDir 'mpv.exe')
Check $exeOk "解压产出 mpv.exe"

if (-not $exeOk) {
  Write-Host "`n解压失败，以下是目录内容：" -ForegroundColor Yellow
  Get-ChildItem $mpvDir -Recurse | Select-Object -First 20 | ForEach-Object { "  $($_.Name)" }
  exit 1
}

# ── 步骤 3：清理无关文件 ──────────────────────────────────
Step '3. 清理（模拟 prune_mpv_dir）'
$unneeded = @('manual.pdf','mpbindings.png','mpv-install.bat','mpv-uninstall.bat',
              'updater.ps1','updater.bat','mpv-register.bat','mpv-unregister.bat')
$freed = 0
foreach ($f in $unneeded) {
  $p = Join-Path $mpvDir $f
  if (Test-Path $p) {
    $freed += (Get-Item $p).Length
    Remove-Item $p -Force
  }
}
foreach ($d in @('doc','installer')) {
  $p = Join-Path $mpvDir $d
  if (Test-Path $p) { Remove-Item $p -Recurse -Force }
}
Ok "已清理 $([math]::Round($freed/1MB,1)) MB 无关文件"

# ── 步骤 4：校验 ──────────────────────────────────────────
Step '4. 校验（模拟 mpv_status + 实际运行）'
$mpvExe = Join-Path $mpvDir 'mpv.exe'
Check (Test-Path $mpvExe) "mpv.exe 存在"

$dll = Get-ChildItem $mpvDir -Filter '*.dll'
Check ($dll.Count -ge 1) "依赖 DLL 齐全（$($dll.Count) 个）"

$ver = & $mpvExe --version 2>&1 | Select-Object -First 1
$runs = $ver -match 'mpv v'
Check $runs "mpv 可实际运行：$ver"

# ── 清理临时下载目录（模拟 install_mpv 尾部）──────────────
Remove-Item $tmpDir -Recurse -Force -ErrorAction SilentlyContinue
Check (-not (Test-Path $tmpDir)) "临时下载目录已清理"

# ── 汇总 ──────────────────────────────────────────────────
Step '结果'
$finalMb = [math]::Round((Get-ChildItem $mpvDir -Recurse -File | Measure-Object Length -Sum).Sum/1MB,1)
Write-Host "  安装后占用：$finalMb MB" -ForegroundColor Gray
Write-Host "  安装目录：$mpvDir" -ForegroundColor Gray

if ($failures -eq 0) {
  Write-Host "`n全部检查通过 —— 按需安装管线可用。" -ForegroundColor Green
  exit 0
} else {
  Write-Host "`n$failures 项检查失败。" -ForegroundColor Red
  exit 1
}
