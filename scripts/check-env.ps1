# 暮光 环境自检脚本
#
# 用途：在启动 暮光 之前快速判断「为什么某个源不可用 / 为什么放不了片」。
# 它不修改任何东西，只做只读检查并给出可操作的建议。
#
# 用法：
#   pwsh scripts/check-env.ps1
#   pwsh scripts/check-env.ps1 -DistDir D:\暮光\dist-portable

param(
  [string]$DistDir = ''
)

$ErrorActionPreference = 'SilentlyContinue'
$root = Split-Path -Parent $PSScriptRoot

$okCount = 0
$warnCount = 0
$failCount = 0

function Head($t) { Write-Host "`n── $t ──" -ForegroundColor Cyan }
function Pass($m) { $script:okCount++;   Write-Host "  [OK]   $m" -ForegroundColor Green }
function Warn($m) { $script:warnCount++; Write-Host "  [注意] $m" -ForegroundColor Yellow }
function Fail($m) { $script:failCount++; Write-Host "  [缺失] $m" -ForegroundColor Red }
function Info($m) { Write-Host "         $m" -ForegroundColor DarkGray }

Write-Host "暮光 环境自检" -ForegroundColor White
Write-Host ("=" * 60)

# ── 系统 ──────────────────────────────────────────────────
Head '操作系统'

$os = Get-CimInstance Win32_OperatingSystem
$build = [int]($os.BuildNumber)
Write-Host "  $($os.Caption)  (build $build)"

if ($build -lt 17763) {
  Fail '系统版本过低：WebView2 已不支持该版本，暮光 无法运行'
  Info '最低要求 Windows 10 1809 (17763)，推荐 22H2 (19045) 或 Windows 11'
} elseif ($build -lt 19045) {
  Warn '系统版本较老，建议升级到 Windows 10 22H2 或 Windows 11'
} else {
  Pass '系统版本满足要求'
}

$arch = $env:PROCESSOR_ARCHITECTURE
if ($arch -eq 'AMD64') { Pass "架构：$arch" }
elseif ($arch -eq 'ARM64') { Warn "架构：$arch（ARM64 走仿真，性能会下降）" }
else { Warn "架构：$arch（未测试）" }

# ── WebView2 ─────────────────────────────────────────────
Head 'WebView2 运行时'
Info '暮光 的界面依赖 WebView2；缺失会直接白屏'

$wvKeys = @(
  'HKLM:\SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}',
  'HKLM:\SOFTWARE\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}',
  'HKCU:\SOFTWARE\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}'
)
$wvVer = $null
foreach ($k in $wvKeys) {
  $pv = (Get-ItemProperty $k -Name pv -ErrorAction SilentlyContinue).pv
  if ($pv) { $wvVer = $pv; break }
}
if ($wvVer) {
  Pass "WebView2 已安装，版本 $wvVer"
} else {
  Fail '未检测到 WebView2 运行时'
  Info '下载：https://developer.microsoft.com/microsoft-edge/webview2/'
  Info 'Win10 上安装 暮光 时 NSIS 安装包会自动下载安装'
}

# ── 显卡与硬解 ────────────────────────────────────────────
Head '显卡与硬件解码'
Info '暮光 自带 mpv（ffmpeg 解码器），不依赖系统 HEVC 扩展'

$adapters = @()
$base = 'HKLM\SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}'
$regOut = & reg query $base /s /v DriverDesc 2>$null
foreach ($line in $regOut) {
  if ($line -match 'REG_SZ\s+(.+)$') { $adapters += $Matches[1].Trim() }
}
$adapters = $adapters | Select-Object -Unique
if ($adapters.Count -gt 0) {
  foreach ($a in $adapters) { Write-Host "  · $a" }
  $hasBasic = $adapters -match 'Basic Render'
  if ($hasBasic -and $adapters.Count -eq 1) {
    Warn '只有 Microsoft Basic Render Driver，硬解不可用，将回退软解'
  } else {
    Pass '检测到可用显卡'
  }
} else {
  Warn '未能读取显卡信息'
}

$isRemote = $false
Add-Type -AssemblyName System.Windows.Forms 2>$null
if ([System.Windows.Forms.SystemInformation]::TerminalServerSession) {
  $isRemote = $true
  Warn '当前是远程桌面会话，D3D11 常不可用，暮光 会自动切软解'
}
if (-not $isRemote) { Pass '本地会话（硬解可用）' }

# ── VC++ 运行时 ───────────────────────────────────────────
Head 'VC++ 运行时'
Info 'mpv / Python / JRE 都依赖 vcruntime140.dll；缺失时表现为"双击没反应"'

$vcFound = $false
foreach ($dll in @('vcruntime140.dll', 'vcruntime140_1.dll', 'msvcp140.dll')) {
  $found = $false
  foreach ($dir in @("$env:SystemRoot\System32", "$env:windir\SysWOW64")) {
    if (Test-Path (Join-Path $dir $dll)) { $found = $true; break }
  }
  if ($found) {
    if ($dll -eq 'vcruntime140.dll') { Pass "$dll 存在" }
  } else {
    Warn "$dll 缺失"
    Info '安装 VC++ 2015-2022 运行库：https://aka.ms/vs/17/release/vc_redist.x64.exe'
    break
  }
  if ($found) { $vcFound = $true }
}

# ── 程序本体 ──────────────────────────────────────────────
Head '暮光 程序'

$dist = if ($DistDir) { $DistDir } else { Join-Path $root 'dist-portable' }
$exePath = Join-Path $dist '暮光.exe'
if (Test-Path $exePath) {
  $sz = [math]::Round((Get-Item $exePath).Length / 1MB, 1)
  Pass "暮光.exe 存在（$sz MB）"
  Info "路径：$exePath"
} else {
  $candidates = @(
    (Join-Path $root 'src-tauri\target\release\mediahub.exe'),
    (Join-Path $root 'src-tauri\target\release\mediahub.exe')
  ) | Where-Object { Test-Path $_ }
  if ($candidates) {
    Pass "找到构建产物：$($candidates[0])"
    Info '尚未整理成便携目录，运行 scripts/build.ps1 即可'
  } else {
    Warn '未找到 暮光.exe（还没构建？运行 scripts/build.ps1）'
  }
}

# ── 运行时期资源 ──────────────────────────────────────────
Head '运行时期资源'

$mpv = if (Test-Path $dist) { Join-Path $dist 'runtime\mpv\mpv.exe' } else { Join-Path $root 'runtime\mpv\mpv.exe' }
if (Test-Path $mpv) {
  Pass 'mpv.exe 存在'
  $dllCount = (Get-ChildItem (Split-Path $mpv) -Filter '*.dll').Count
  if ($dllCount -eq 0) {
    Warn 'mpv 目录里没有 DLL —— mpv 无法启动，请整目录复制而非只拷 exe'
  } else {
    Pass "mpv 附带 $dllCount 个 DLL"
  }
} else {
  Fail '缺少 runtime\mpv\mpv.exe —— 播放功能不可用'
  Info '下载：https://mpv.io/installation/  解压整个目录到 runtime\mpv\'
}

$jre = if ($dist -and (Test-Path $dist)) { Join-Path $dist 'runtime\jre\bin\java.exe' } else { Join-Path $root 'runtime\jre\bin\java.exe' }
if (Test-Path $jre) {
  Pass '内置 JRE 存在（JAR 源可用）'
} else {
  $sysJava = Get-Command java -ErrorAction SilentlyContinue
  if ($sysJava) {
    Warn "无内置 JRE，但系统 java 可用：$($sysJava.Source)"
    Info '系统 java 版本可能与源不兼容；建议用 jlink 裁剪内置 JRE（见 runtime/README.md）'
  } else {
    Warn '无 JRE —— JAR 源不可用（其它源不受影响）'
  }
}

$py = if ($dist -and (Test-Path $dist)) { Join-Path $dist 'runtime\python\python.exe' } else { Join-Path $root 'runtime\python\python.exe' }
if (Test-Path $py) { Pass '内置 Python 存在（Python 源可用）' }
else { Warn '无内置 Python —— Python 源不可用（其它源不受影响）' }

$nodeExe = if ($dist -and (Test-Path $dist)) { Join-Path $dist 'runtime\node\node.exe' } else { Join-Path $root 'runtime\node\node.exe' }
if (Test-Path $nodeExe) { Pass '内置 Node 存在（JS / drpy 源可用）' }
else { Warn '无内置 Node —— JS / drpy 源不可用（其它源不受影响）' }

# ── sidecar 脚本 ──────────────────────────────────────────
Head '源执行器脚本'

$baseDir = if ($dist -and (Test-Path $dist)) { $dist } else { $root }
$scripts = @(
  @{ P = 'sidecars\python-host\main.py'; N = 'Python 宿主' },
  @{ P = 'sidecars\drpy-host\index.mjs'; N = 'Node 宿主（JS / drpy）' },
  @{ P = 'sidecars\java-host\mediahub-host.jar'; N = 'Java 宿主' }
)
foreach ($s in $scripts) {
  $full = Join-Path $baseDir $s.P
  if (Test-Path $full) {
    $sz = [math]::Round((Get-Item $full).Length / 1KB, 1)
    Pass "$($s.N)：存在（$sz KB）"
  } else {
    if ($s.P -like '*java-host*') {
      Warn "$($s.N)：未构建"
      Info 'cd java-host; mvn package  → 复制 target/mediahub-host.jar 到 sidecars/java-host/'
    } else {
      Fail "$($s.N)：缺失（$($s.P)）"
    }
  }
}

# ── 网络 ─────────────────────────────────────────────────
Head '网络连通性'
Info '仅检查订阅与源站可达性所需的基础出口'

foreach ($u in @('https://www.baidu.com', 'https://registry.npmjs.org')) {
  try {
    $r = Invoke-WebRequest $u -Method Head -TimeoutSec 8 -UseBasicParsing
    Pass "$u 可达（$($r.StatusCode)）"
  } catch {
    Warn "$u 不可达：$($_.Exception.Message)"
  }
}

# ── 防火墙端口占用 ────────────────────────────────────────
Head '端口占用（组播中继用随机端口，此处仅示意）'
Info '组播中继只监听 127.0.0.1，不会触发防火墙弹窗；UDP 接收端在启用直播时才绑定'

# ── 汇总 ─────────────────────────────────────────────────
Write-Host ""
Write-Host ("=" * 60)
Write-Host "结果：OK $okCount / 注意 $warnCount / 缺失 $failCount" -ForegroundColor White

if ($failCount -gt 0) {
  Write-Host "`n有必需项缺失，暮光 可能无法启动或播放。" -ForegroundColor Red
  exit 1
} elseif ($warnCount -gt 0) {
  Write-Host "`n程序可以启动，但部分源/播放功能会不可用（见上方「注意」）。" -ForegroundColor Yellow
  exit 0
} else {
  Write-Host "`n环境完整，可以正常使用全部功能。" -ForegroundColor Green
  exit 0
}
