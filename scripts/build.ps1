# 暮光 一键构建脚本
#
# 用法（在仓库根目录）：
#   pwsh scripts/build.ps1              # 构建 release exe + 便携目录 + 桌面快捷方式
#   pwsh scripts/build.ps1 -Dev        # 开发模式运行
#   pwsh scripts/build.ps1 -Bundle     # 额外产出 NSIS 安装包
#   pwsh scripts/build.ps1 -NoShortcut # 不创建桌面快捷方式
#   pwsh scripts/build.ps1 -SkipFrontend  # 跳过前端（已手动构建过）
#
# 前置依赖：
#   - Rust (MSVC toolchain) + Visual Studio Build Tools (VCTools workload)
#   - Node.js >= 18（本脚本会自动探测 DSH 自带 node）
#   - WebView2 Runtime（Win11 内置；Win10 需安装）
#   - mpv.exe 放入 runtime/mpv/（否则播放功能不可用，但不影响构建）

param(
  [switch]$Dev,
  [switch]$Bundle,
  [switch]$NoShortcut,
  [switch]$SkipFrontend,
  # 精简包：不含 mpv（约 52MB）。程序首次播放时会自动下载播放器。
  [switch]$Lite
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot

function Step($msg) { Write-Host "`n=== $msg ===" -ForegroundColor Cyan }
function Warn($msg) { Write-Host "  [警告] $msg" -ForegroundColor Yellow }
function Ok($msg) { Write-Host "  [完成] $msg" -ForegroundColor Green }
function Info($msg) { Write-Host "         $msg" -ForegroundColor DarkGray }

# ── 工具链探测 ────────────────────────────────────────────
Step '探测构建工具链'

# Rust：rustup 安装后不会改系统 PATH，必须手动加入当前会话
$cargoBin = Join-Path $env:USERPROFILE '.cargo\bin'
if (Test-Path $cargoBin) { $env:PATH = "$cargoBin;$env:PATH" }
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
  throw '未找到 cargo。请先安装 Rust：https://rustup.rs'
}
Ok "cargo $((cargo --version) -replace 'cargo ','')"

$vw = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
$hasMsvc = $false
if (Test-Path $vw) {
  $p = & $vw -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath 2>$null
  $hasMsvc = -not [string]::IsNullOrWhiteSpace($p)
}
if (-not $hasMsvc) {
  throw '未检测到 MSVC 编译工具。请安装 "Visual Studio Build Tools" 并勾选 "使用 C++ 的桌面开发"。'
}
Ok 'MSVC 编译工具已就绪'

# Node：优先系统 node，其次 DSH 自带运行时
$nodeExe = $null
$candidates = @(
  (Get-Command node -ErrorAction SilentlyContinue).Source,
  (Join-Path $env:USERPROFILE '.dsh\dsh-runtimes\dsh-primary-runtime\dependencies\node\bin\node.exe'),
  "${env:ProgramFiles}\nodejs\node.exe"
) | Where-Object { $_ -and (Test-Path $_) }
$nodeExe = $candidates | Select-Object -First 1
if (-not $nodeExe) { throw '未找到 node.exe。请安装 Node.js 18+。' }
$nodeDir = Split-Path -Parent $nodeExe
$env:PATH = "$nodeDir;$env:PATH"
Ok "node $(& $nodeExe --version)  ($nodeExe)"

# 包管理器：优先 pnpm 的 js 入口（本机 pnpm 是 .mjs，通过 node 调用）
$pnpmScript = Join-Path $env:USERPROFILE '.dsh\dsh-runtimes\dsh-primary-runtime\dependencies\pnpm\bin\pnpm.mjs'
$usePnpm = Test-Path $pnpmScript
if ($usePnpm) {
  function Invoke-PM { param([string[]]$Args) & $nodeExe $pnpmScript @Args }
  Ok '包管理器：pnpm'
} else {
  $npmCmd = Get-Command npm -ErrorAction SilentlyContinue
  if (-not $npmCmd) { throw '未找到 pnpm 或 npm。' }
  function Invoke-PM { param([string[]]$Args) & npm @Args }
  Ok '包管理器：npm'
}

# ── 运行时期资源检查 ──────────────────────────────────────
Step '检查运行时期资源（缺失不影响构建，但会影响对应功能）'

$checks = @(
  @{ Path = 'runtime\mpv\mpv.exe';                 Label = 'mpv 播放器';        Hint = 'https://mpv.io/installation/' },
  @{ Path = 'sidecars\python-host\main.py';        Label = 'Python 宿主';       Hint = '' },
  @{ Path = 'sidecars\drpy-host\index.mjs';        Label = 'Node 宿主(js/drpy)'; Hint = '' },
  @{ Path = 'sidecars\java-host\mediahub-host.jar'; Label = 'Java 宿主';        Hint = 'cd java-host; mvn package' },
  @{ Path = 'runtime\jre\bin\java.exe';            Label = '内置 JRE';          Hint = 'jlink 裁剪，见 README' },
  @{ Path = 'runtime\python\python.exe';           Label = '内置 Python';       Hint = '' },
  @{ Path = 'runtime\node\node.exe';               Label = '内置 Node';         Hint = '' }
)
foreach ($c in $checks) {
  $full = Join-Path $root $c.Path
  if (Test-Path $full) {
    Ok "$($c.Label)：$($c.Path)"
  } else {
    $hint = if ($c.Hint) { "（参考：$($c.Hint)）" } else { '' }
    Warn "缺少 $($c.Path) —— $($c.Label) 不可用$hint"
  }
}

# ── 前端依赖 ──────────────────────────────────────────────
if (-not $SkipFrontend -and -not (Test-Path (Join-Path $root 'node_modules'))) {
  Step '安装前端依赖'
  Push-Location $root
  try {
    Invoke-PM @('install', '--reporter=append-only')
    if ($LASTEXITCODE -ne 0 -and -not (Test-Path (Join-Path $root 'node_modules\vite'))) {
      throw "前端依赖安装失败（exit $LASTEXITCODE）"
    }
    Ok '前端依赖就绪'
  } finally { Pop-Location }
}

if ($Dev) {
  Step '启动开发模式（tauri dev）'
  Push-Location $root
  try { Invoke-PM @('run', 'tauri:dev') } finally { Pop-Location }
  exit 0
}

# ── 构建 ──────────────────────────────────────────────────
Step '构建 release 版 暮光.exe（首次编译约 5–15 分钟）'

Push-Location $root
try {
  # 直接调用 tauri CLI 的 js 入口，避免依赖 pnpm script 层的 shell 环境
  $tauriCli = Join-Path $root 'node_modules\@tauri-apps\cli\tauri.js'
  if (-not (Test-Path $tauriCli)) { throw "未找到 Tauri CLI：$tauriCli" }

  if ($Bundle) {
    & $nodeExe $tauriCli build
  } else {
    # --no-bundle：只要 exe，不出安装包，快很多
    & $nodeExe $tauriCli build --no-bundle
  }
  if ($LASTEXITCODE -ne 0) { throw "构建失败（exit $LASTEXITCODE）" }
} finally { Pop-Location }

$exeCandidates = @(
  (Join-Path $root 'src-tauri\target\release\mediahub.exe')
)
$exe = $exeCandidates | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $exe) { throw '构建结束但未找到生成的 exe' }
Ok "已生成：$exe"

# ── 组装便携版目录 ────────────────────────────────────────
# exe 运行时按「exe 所在目录」解析 sidecars/ 与 runtime/，
# 因此把这两个目录与 exe 放在一起就是一个完整的便携版。
Step '整理便携版目录'
$dist = Join-Path $root 'dist-portable'
if (Test-Path $dist) { Remove-Item $dist -Recurse -Force }
New-Item -ItemType Directory -Force -Path $dist | Out-Null
Copy-Item $exe (Join-Path $dist '暮光.exe') -Force
Ok '已复制 暮光.exe'

foreach ($d in @('sidecars', 'runtime')) {
  $src = Join-Path $root $d
  if (Test-Path $src) {
    Copy-Item $src (Join-Path $dist $d) -Recurse -Force
    Ok "已复制 $d/"
  }
}

# 精简包：删掉 mpv（117MB 的 mpv.exe 是体积大头），并预置 7zr 供自动安装使用。
# 首次播放时 assets.rs 会下载 mpv 并用 runtime/tools/7zr.exe 解压。
if ($Lite) {
  $mpvDir = Join-Path $dist 'runtime\mpv'
  if (Test-Path $mpvDir) {
    $freed = [math]::Round((Get-ChildItem $mpvDir -Recurse -File | Measure-Object Length -Sum).Sum / 1MB, 1)
    Remove-Item $mpvDir -Recurse -Force
    Ok "已移除 runtime\mpv（精简包，节省 $freed MB）"
  }
  # 预置解压工具：用户机器上不一定有 7-Zip
  $toolsDir = Join-Path $dist 'runtime\tools'
  New-Item -ItemType Directory -Force -Path $toolsDir | Out-Null
  $src7zr = Join-Path $root 'runtime\tools\7zr.exe'
  if (Test-Path $src7zr) {
    Copy-Item $src7zr (Join-Path $toolsDir '7zr.exe') -Force
    Ok '已预置 7zr.exe（自动安装播放器时需要）'
  } else {
    Warn '缺少 runtime\tools\7zr.exe —— 精简包将无法自动安装播放器'
    Info '下载：https://www.7-zip.org/a/7zr.exe 放到 runtime\tools\'
  }
}

Set-Content -Path (Join-Path $dist 'portable.txt') -Value 'portable' -Encoding utf8
Copy-Item (Join-Path $root 'README.md') (Join-Path $dist 'README.md') -ErrorAction SilentlyContinue
Ok "便携目录：$dist"

$finalMb = [math]::Round((Get-ChildItem $dist -Recurse -File | Measure-Object Length -Sum).Sum / 1MB, 1)
Write-Host "  包体大小：$finalMb MB$(if ($Lite) { '（精简版，不含播放器）' })" -ForegroundColor Gray

# ── 桌面快捷方式 ──────────────────────────────────────────
if (-not $NoShortcut) {
  Step '创建桌面快捷方式'
  $desktop = [Environment]::GetFolderPath('Desktop')
  $lnkPath = Join-Path $desktop '暮光.lnk'
  $target = Join-Path $dist '暮光.exe'

  $shell = New-Object -ComObject WScript.Shell
  $lnk = $shell.CreateShortcut($lnkPath)
  $lnk.TargetPath = $target
  $lnk.WorkingDirectory = $dist
  $lnk.Description = '暮光 影音聚合中心'
  # 图标取自 exe 内嵌图标
  $lnk.IconLocation = "$target,0"
  $lnk.WindowStyle = 1
  $lnk.Save()
  Ok "快捷方式：$lnkPath"
}

Write-Host @"

────────────────────────────────────────────
 构建完成
 程序：  $dist\暮光.exe
 快捷方式：$([Environment]::GetFolderPath('Desktop'))\暮光.lnk
 数据目录：$dist\data（便携模式）
────────────────────────────────────────────
"@ -ForegroundColor Green
