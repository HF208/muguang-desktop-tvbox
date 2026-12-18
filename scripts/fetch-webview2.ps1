# 把 WebView2 安装器放进发布包，让 LTSC / 离线机器能自愈
#
# 背景：Windows 10 1809 LTSC 2019 / 1909 / N 版 / 精简镜像 都不含 WebView2，
# 暮光 在这类机器上会因缺少 WebView2 而无法显示界面。
# 主程序启动时会检测，若缺失则尝试用 runtime/webview2/ 下的安装器静默安装。
# 本脚本负责把这个安装器下载到位。
#
# 用法：
#   powershell -ExecutionPolicy Bypass -File scripts\fetch-webview2.ps1
#   powershell -ExecutionPolicy Bypass -File scripts\fetch-webview2.ps1 -DistDir D:\暮光\dist-portable

param(
  [string]$DistDir = '',
  # 同时下载 Fixed Version 运行时（体积大但完全离线可用）
  [switch]$FixedVersion
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
if (-not $DistDir) { $DistDir = Join-Path $root 'dist-portable' }

function Step($m) { Write-Host "`n=== $m ===" -ForegroundColor Cyan }
function Ok($m)   { Write-Host "  [完成] $m" -ForegroundColor Green }
function Warn($m) { Write-Host "  [注意] $m" -ForegroundColor Yellow }

$targetDir = Join-Path $DistDir 'runtime\webview2'
New-Item -ItemType Directory -Force -Path $targetDir | Out-Null

# ── 1. Evergreen Bootstrapper（约 1.7MB，在线安装）──────────
Step 'Evergreen Bootstrapper（推荐的默认方案，体积小）'
$bootstrapper = Join-Path $targetDir 'MicrosoftEdgeWebview2Setup.exe'

if (Test-Path $bootstrapper) {
  $sz = [math]::Round((Get-Item $bootstrapper).Length / 1KB, 0)
  Ok "已存在，跳过（$sz KB）"
} else {
  # 微软官方的稳定短链
  $urls = @(
    'https://go.microsoft.com/fwlink/p/?LinkId=2124703'
  )
  $ok = $false
  foreach ($u in $urls) {
    try {
      Write-Host "  下载中：$u"
      & curl.exe -L --fail --retry 3 --retry-delay 2 --connect-timeout 30 -o $bootstrapper $u
      if ($LASTEXITCODE -eq 0 -and (Test-Path $bootstrapper)) {
        $sz = [math]::Round((Get-Item $bootstrapper).Length / 1KB, 0)
        if ($sz -gt 200) { Ok "下载完成（$sz KB）"; $ok = $true; break }
        else { Warn "文件过小（$sz KB），可能下载失败"; Remove-Item $bootstrapper -Force }
      }
    } catch {
      Warn "失败：$($_.Exception.Message)"
    }
  }
  if (-not $ok) {
    Warn '自动下载失败，请手动下载后放到：'
    Write-Host "  $bootstrapper" -ForegroundColor DarkGray
    Write-Host '  下载地址：https://developer.microsoft.com/microsoft-edge/webview2/' -ForegroundColor DarkGray
  }
}

# ── 2. Fixed Version（可选，完全离线）──────────────────────
if ($FixedVersion) {
  Step 'Fixed Version Runtime（离线完全可用，约 150-200MB）'
  Warn 'Fixed Version 需要从微软官网按版本号手动下载 CAB 并解压'
  Write-Host @"
  步骤：
    1. 打开 https://developer.microsoft.com/microsoft-edge/webview2/
    2. 选择 "Fixed Version" → 下载 x64 的 .cab
    3. 解压到：$targetDir\fixed\
    4. 目录内应包含 msedgewebview2.exe

  注意：启用 Fixed Version 需要在启动时设置环境变量
        WEBVIEW2_BROWSER_EXECUTABLE_FOLDER 指向该目录，
        并在 tauri.conf.json 中把 webviewInstallMode 改为
        { "type": "fixedRuntime", "path": "./runtime/webview2/fixed" }
"@ -ForegroundColor DarkGray
} else {
  Step 'Fixed Version（未启用）'
  Write-Host '  如需完全离线运行（内网 / 无外网机器），请加 -FixedVersion 参数查看步骤' -ForegroundColor DarkGray
}

# ── 3. 兼容性说明 ─────────────────────────────────────────
Step '兼容性覆盖情况'
Write-Host @"
  Evergreen + 自动静默安装 可覆盖：
    ✓ Windows 10 1809 LTSC 2019（需外网）
    ✓ Windows 10 1909 / 21H1 / 21H2 / 22H2
    ✓ Windows 11 全版本
    ✓ Windows 10 N 版（仅需补装 WebView2）

  Fixed Version 额外覆盖：
    ✓ 内网 / 完全离线环境
    ✓ 无法访问微软服务器的环境
    ✓ 需要锁定 WebView2 版本（避免 Edge 自动更新破坏兼容性）

  不支持：
    ✗ Windows 10 1803 及更早（WebView2 已停止支持）
    ✗ Windows 7 / 8.1（已停止支持）
"@ -ForegroundColor Gray

# ── 4. 校验打包结果 ───────────────────────────────────────
Step '校验'
if (Test-Path $bootstrapper) {
  Ok "Bootstrapper 就位：$bootstrapper"
} else {
  Warn 'Bootstrapper 缺失 —— 无 WebView2 的机器上将弹出提示对话框（而不是白屏）'
}
Ok "目录：$targetDir"
