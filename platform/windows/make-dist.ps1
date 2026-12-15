# 打包 Windows 版的运行时目录（Win32 原生界面 + 系统 WebView2：程序自己不带引擎）。
# 产物 target/dist/windows/X1Browser/，双击里面的 x1-browser-windows.exe 运行。
# 页面由系统装的 WebView2 运行时渲染（Win11 自带；Win10 随 Edge 一起装），所以这个目录只有
# 一个 exe 和广告过滤规则，几 MB。
#
# 用法: platform/windows/make-dist.ps1 [release|debug]   默认 release
# 同一功能的 Git Bash 版是 make-dist.sh，两份行为一致，改动要同步。
#
# 本文件要存成带 BOM 的 UTF-8：Windows PowerShell 5.1 读不带 BOM 的文件按系统代码页（中文系统是 GBK）
# 解码，中文全是乱码。
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$DIR = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)   # platform/windows/ 的上两级
Set-Location -LiteralPath $DIR
$BuildProfile = if ($args.Count -gt 0) { "$($args[0])" } else { 'release' }

if ($BuildProfile -ceq 'release') { $BuildArgs = @('build', '--release', '-p', 'shell-windows') }
elseif ($BuildProfile -ceq 'debug') { $BuildArgs = @('build', '-p', 'shell-windows') }
else {
  [Console]::Error.WriteLine('用法: platform/windows/make-dist.ps1 [release|debug]')
  exit 1
}

# 开着的浏览器占着文件：从打包目录启动的占着打包产物，cargo run 起来的占着刚构建出来的 exe。
# 先看一眼，不然构建到一半、或者删旧产物删到一半才失败，留下半个目录。
# 按映像名查：输出里有这个名字就是还在运行
function Get-RunningBrowsers {
  if (-not (Get-Command tasklist -ErrorAction Ignore)) { return @() }
  $lines = & tasklist /NH
  return @($lines | Where-Object { $_ -match 'x1-browser-windows\.exe' })
}
if (@(Get-RunningBrowsers).Count -gt 0) {
  [Console]::Error.WriteLine('✗ 浏览器还开着，占着要写的文件。先关掉所有浏览器窗口再打包。')
  exit 1
}

# 目录占用的字节数
function Get-DirSize {
  param([string]$Path)
  [long]$sum = 0
  foreach ($file in Get-ChildItem -LiteralPath $Path -Recurse -File -Force -ErrorAction SilentlyContinue) { $sum += $file.Length }
  return $sum
}

# 字节数写成 du -sh 的样子：不足 10 带 1 位小数，10 起只留整数（12M、8.0M、1.2G）
function Format-Size {
  param([long]$Bytes)
  if ($Bytes -ge 1GB) { $value = $Bytes / 1GB; $unit = 'G' }
  elseif ($Bytes -ge 1MB) { $value = $Bytes / 1MB; $unit = 'M' }
  elseif ($Bytes -ge 1KB) { $value = $Bytes / 1KB; $unit = 'K' }
  else { return '0' }
  if ($value -lt 9.95) { return [string]::Format([Globalization.CultureInfo]::InvariantCulture, '{0:0.0}{1}', $value, $unit) }
  return [string]::Format([Globalization.CultureInfo]::InvariantCulture, '{0:0}{1}', $value, $unit)
}

& cargo @BuildArgs
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$Bin = "target/$BuildProfile/x1-browser-windows.exe"
if (-not (Test-Path -LiteralPath $Bin -PathType Leaf)) {
  [Console]::Error.WriteLine("二进制不存在: $Bin")
  exit 1
}

$Dist = 'target/dist/windows'
if (Test-Path -LiteralPath $Dist) { Remove-Item -LiteralPath $Dist -Recurse -Force }
New-Item -ItemType Directory -Force -Path (Join-Path $Dist 'X1Browser/resources') | Out-Null
Copy-Item -LiteralPath $Bin -Destination (Join-Path $Dist 'X1Browser/')
# 广告过滤的完整规则随程序分发（首次启动无需联网；GPLv3，LICENSES.md 一起带上）。
# 和 macOS 版带的是同一份文件
if (Test-Path -LiteralPath 'platform/macos/resources/adblock' -PathType Container) {
  Copy-Item -LiteralPath 'platform/macos/resources/adblock' -Destination (Join-Path $Dist 'X1Browser/resources/') -Recurse
}

# 记下这份产物是哪种构建，run-windows.ps1 据此判断要不要重新打包
[IO.File]::WriteAllText((Join-Path $DIR "$Dist/.profile"), "$BuildProfile`n")

Write-Host "✅ 打包完成: $Dist/X1Browser"
Write-Host "   体积: $(Format-Size (Get-DirSize (Join-Path $DIR "$Dist/X1Browser")))"
Write-Host "   运行: $Dist/X1Browser/x1-browser-windows.exe"
exit 0
