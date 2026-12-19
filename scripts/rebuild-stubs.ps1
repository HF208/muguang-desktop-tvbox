# rebuild-stubs.ps1 — 用 stubs-src 里的源码重建 runtime/jvm/stubs/stubs.jar
#
# 背景：整套 JVM runtime 资产（jvm/）体积大、不入库，由安装包提供；但其中
# `dalvik.system.BaseDexClassLoader` 是「加固壳 dex 能不能加载」的关键，
# 我们修改过它（spider 包子优先，见源码注释），必须能从源码重建，否则换机器
# 重新解包后修改就丢了。
#
# 只替换 stubs.jar 里这几个 class，其余条目原样保留（避免混入编译目录结构）。
# 用法（PowerShell）：
#   scripts\rebuild-stubs.ps1
#   scripts\rebuild-stubs.ps1 -TargetDir D:\暮光\暮光桌面版TVBox\runtime\jvm\stubs

param(
  [string]$TargetDir = ""
)
$ErrorActionPreference = 'Stop'

$root = Split-Path -Parent $PSScriptRoot
$jvm = Join-Path $root 'runtime\jvm'
$src = Join-Path $jvm 'stubs-src\dalvik\system\BaseDexClassLoader.java'
$jar = Join-Path $jvm 'stubs\stubs.jar'

# 用系统 JDK 的 javac/jar；项目自身只带精简 JRE（无 javac）。
$javac = (Get-Command javac -ErrorAction SilentlyContinue).Source
$jarTool = (Get-Command jar -ErrorAction SilentlyContinue).Source
if (-not $javac -or -not $jarTool) {
  throw "需要 JDK 的 javac/jar 在 PATH 上（检测到 javac=$javac jar=$jarTool）"
}

$work = Join-Path $env:TEMP ("muguang_stubs_" + [guid]::NewGuid().ToString('N').Substring(0,8))
New-Item -ItemType Directory -Force -Path $work | Out-Null
try {
  if (-not (Test-Path $jar)) { throw "找不到基线 stubs.jar：$jar" }
  # 编译：classpath 用基线 jar（里面有 android/dalvik 的其它 stub 类）
  & $javac -encoding UTF-8 -nowarn -cp $jar -d $work $src
  if ($LASTEXITCODE -ne 0) { throw "javac 失败" }

  $patchClasses = @(
    'dalvik/system/BaseDexClassLoader.class',
    'dalvik/system/BaseDexClassLoader$ChildFirstLoader.class'
  )
  foreach ($c in $patchClasses) {
    if (-not (Test-Path (Join-Path $work $c))) { throw "缺少编译产物：$c" }
  }

  # 目标 jar：默认 dist-lite 与源码 runtime 各一份
  $targets = @()
  if ($TargetDir) {
    $targets += (Join-Path $TargetDir 'stubs.jar')
  } else {
    $targets += $jar
    $t2 = Join-Path $root 'dist-lite\runtime\jvm\stubs\stubs.jar'
    if (Test-Path (Split-Path $t2 -Parent)) { $targets += $t2 }
  }

  foreach ($t in $targets) {
    if (-not (Test-Path $t)) { Write-Host "跳过（不存在）：$t"; continue }
    $tmp = Join-Path $work ("out_" + [guid]::NewGuid().ToString('N').Substring(0,6) + '.jar')
    $py = @'
import zipfile, os, sys
src, out, work, patched = sys.argv[1], sys.argv[2], sys.argv[3], sys.argv[4].split("|")
z = zipfile.ZipFile(src)
with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED) as zo:
    for n in z.namelist():
        if n.endswith("/") or n in patched: continue
        zo.writestr(n, z.read(n))
    for p in patched:
        zo.write(os.path.join(work, *p.split("/")), p)
z.close()
'@
    $pyFile = Join-Path $work 'repack.py'
    [IO.File]::WriteAllText($pyFile, $py, [Text.UTF8Encoding]::new($false))
    $pyExe = (Get-Command python -ErrorAction SilentlyContinue).Source
    if (-not $pyExe) {
      $pyExe = Join-Path $root 'dist-lite\runtime\python\python.exe'
    }
    & $pyExe -E -s $pyFile $t $tmp $work ($patchClasses -join '|')
    if ($LASTEXITCODE -ne 0) { throw "repack 失败：$t" }
    Copy-Item $tmp $t -Force
    Write-Host "[ok] 已重建 $t"
  }
} finally {
  Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue
}
