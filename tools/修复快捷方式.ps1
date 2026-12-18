# 修复快捷方式.ps1 —— 把桌面/开始菜单的「暮光」指回绿色版
#
# ## 为什么需要这个脚本
#
# 安装空壳测试包时，NSIS 会把桌面和开始菜单的快捷方式指向
# %LOCALAPPDATA%\暮光\暮光.exe（空壳副本，0 订阅）。
# 之后点桌面图标看到的就是「里面没有内容」—— 数据其实都在绿色版里。
#
# 每次做完空壳测试，跑一遍这个脚本即可恢复。
#
# 用法：右键 → 使用 PowerShell 运行

$target = 'D:\暮光\暮光\dist-lite\暮光.exe'
$work   = 'D:\暮光\暮光\dist-lite'

if (-not (Test-Path $target)) {
    Write-Host "找不到绿色版：$target" -ForegroundColor Red
    exit 1
}

$sh = New-Object -ComObject WScript.Shell
$lnks = @("$env:USERPROFILE\Desktop\暮光.lnk")
$startDir = "$env:APPDATA\Microsoft\Windows\Start Menu\Programs\暮光"
if (Test-Path $startDir) {
    $lnks += (Get-ChildItem $startDir -Filter '*.lnk' -ErrorAction SilentlyContinue | ForEach-Object { $_.FullName })
}

foreach ($l in $lnks) {
    if (-not (Test-Path $l)) { continue }
    $s = $sh.CreateShortcut($l)
    $s.TargetPath = $target
    $s.WorkingDirectory = $work
    $s.IconLocation = "$target,0"
    $s.Save()
    Write-Host "已修复: $l" -ForegroundColor Green
}

Write-Host ""
Write-Host "核对：" -ForegroundColor Cyan
foreach ($l in $lnks) {
    if (Test-Path $l) {
        $s = $sh.CreateShortcut($l)
        Write-Host ("  {0} → {1}" -f (Split-Path $l -Leaf), $s.TargetPath)
    }
}
