# deploy-lite.ps1 - rebuild and deploy to dist-lite
#
# WHY THIS SCRIPT EXISTS
# ----------------------
# src-tauri/tauri.conf.json has frontendDist: "../dist", which means the
# frontend is EMBEDDED INTO THE EXE at `cargo build` time.
#
# Real bug we hit: run `vite build`, copy dist/ into dist-lite/dist, start
# the app -> the app still runs the OLD frontend from inside the exe.
# Symptoms: log wording never changes, new uiLog calls never appear, code
# looks correct in the bundle but runtime behaves differently. We wasted a
# lot of time suspecting WebView cache and tree-shaking.
#
# So: ANY frontend change requires rebuilding the exe. This script chains:
#   1. vite build        -> dist/
#   2. cargo build       -> embeds dist/ into the exe
#   3. copy to dist-lite -> exe + dist + clear WebView cache
#
# Usage:
#   scripts\deploy-lite.ps1              # full rebuild + deploy + launch
#   scripts\deploy-lite.ps1 -SkipRust    # frontend only (WILL NOT take effect)
#   scripts\deploy-lite.ps1 -NoRun       # build + deploy, do not launch
param(
  [switch]$SkipRust,
  [switch]$NoRun
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$lite = Join-Path $root 'dist-lite'
$exeName = [string]([char]0x66AE) + [string]([char]0x5149) + '.exe'  # 暮光.exe

function Step($m) { Write-Host "`n=== $m ===" -ForegroundColor Cyan }
function Ok($m)   { Write-Host "  [ok] $m" -ForegroundColor Green }
function Warn($m) { Write-Host "  [warn] $m" -ForegroundColor Yellow }

# ---- toolchain ----
$cargoBin = Join-Path $env:USERPROFILE '.cargo\bin'
if (Test-Path $cargoBin) { $env:PATH = "$cargoBin;$env:PATH" }
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) { throw 'cargo not found' }

$nodeCandidates = @(
  (Get-Command node -ErrorAction SilentlyContinue).Source,
  (Join-Path $env:USERPROFILE '.dsh\dsh-runtimes\dsh-primary-runtime\dependencies\node\bin\node.exe')
) | Where-Object { $_ -and (Test-Path $_) }
$node = $nodeCandidates | Select-Object -First 1
if (-not $node) { throw 'node.exe not found' }

# ---- stop running instance (exe is locked otherwise) ----
Step 'Stopping running instance'
# 用 exe 所在目录匹配，而不是进程名：中文进程名在不同代码页下会不一致，`n# 之前就因此没停掉实例，导致 Copy-Item 报「文件正由另一进程使用」。`n$running = Get-Process | Where-Object { $_.Path -and $_.Path.StartsWith($lite, 'OrdinalIgnoreCase') }
if ($running) {
  $running | ForEach-Object { Write-Host "  stop PID $($_.Id)"; Stop-Process -Id $_.Id -Force -ErrorAction SilentlyContinue }
  Start-Sleep -Seconds 3
} else { Ok 'nothing running' }

# ---- 1. frontend ----
Step 'Building frontend (vite build)'
Push-Location $root
try {
  Get-ChildItem (Join-Path $root 'dist') -Recurse -File -ErrorAction SilentlyContinue |
    Remove-Item -Force -ErrorAction SilentlyContinue
  & $node 'node_modules/typescript/bin/tsc' -p tsconfig.json --noEmit
  if ($LASTEXITCODE -ne 0) { throw 'typecheck failed' }
  & $node 'node_modules/vite/bin/vite.js' build
  if ($LASTEXITCODE -ne 0) { throw 'vite build failed' }
  Ok 'frontend built'
} finally { Pop-Location }

# ---- 2. rust (embeds frontend into exe) ----
if ($SkipRust) {
  Warn 'skipped cargo build - frontend changes will NOT take effect'
} else {
  Step 'cargo build --release (embeds frontend into exe)'
  Push-Location (Join-Path $root 'src-tauri')
  try {
    # cargo 把 'Compiling ...' 写到 stderr；在 $ErrorActionPreference='Stop' 下
    # PowerShell 会把它当成 NativeCommandError 直接中断。
    # 临时把偏好设为 Continue，只用退出码判断成败。
    $prev = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    & cargo build --release --offline 2>&1 | ForEach-Object { Write-Host $_ }
    $code = $LASTEXITCODE
    $ErrorActionPreference = $prev
    if ($code -ne 0) { throw 'cargo build failed' }
    Ok 'exe rebuilt'
  } finally { Pop-Location }
}

# ---- 3. deploy ----
Step 'Deploying to dist-lite'
if (-not $SkipRust) {
  $exeSrc = Join-Path $root 'src-tauri\target\release\mediahub.exe'
  Copy-Item $exeSrc (Join-Path $lite $exeName) -Force
  Ok 'exe copied'
}
$distDst = Join-Path $lite 'dist'
Get-ChildItem $distDst -Recurse -File -ErrorAction SilentlyContinue | Remove-Item -Force
Copy-Item (Join-Path $root 'dist\*') $distDst -Recurse -Force
Ok 'dist copied'

# WebView cache must be cleared after a frontend swap
$wv = Join-Path $env:LOCALAPPDATA 'com.mediahub.desktop\EBWebView'
if (Test-Path $wv) {
  Remove-Item $wv -Recurse -Force -ErrorAction SilentlyContinue
  Ok 'WebView cache cleared'
}

if (-not $NoRun) {
  Step 'Launching'
  Get-ChildItem $lite -Filter '*.exe' | Select-Object -First 1 | ForEach-Object {
    Start-Process -FilePath $_.FullName -WorkingDirectory $lite
    Ok "launched $($_.Name)"
  }
}

Write-Host ''
Write-Host '--------------------------------------------' -ForegroundColor Green
Write-Host ' deploy done' -ForegroundColor Green
Write-Host "  exe : $lite" -ForegroundColor Green
Write-Host "  log : $lite\data\logs\app.log" -ForegroundColor Green
Write-Host '  NOTE: frontend changes REQUIRE cargo build.' -ForegroundColor Yellow
Write-Host '--------------------------------------------' -ForegroundColor Green
