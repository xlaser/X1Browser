# Windows 一键启动 X1Browser（PowerShell 5.1 及以上）：源码有改动（或还没打包）就先打包，然后打开。
# 没改动时不重新编译，直接启动。只想打包、不启动，用 make-dist.ps1。
#
# 用法见 --help。
# 同一功能的 Git Bash 版是 run-windows.sh，两份行为一致，改动要同步。
#
# 本文件要存成带 BOM 的 UTF-8：Windows PowerShell 5.1 读不带 BOM 的文件按系统代码页（中文系统是 GBK）
# 解码，中文全是乱码。
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$DIR = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)   # platform/windows/ 的上两级
Set-Location -LiteralPath $DIR

function Get-Usage {
  return @'
用法: platform/windows/run-windows.ps1 [选项] [网址]

  （无参数）        启动；源码有改动或还没打包时先自动打包。
                    浏览器还开着时打包会失败（它占着 exe），这时不打包，用现有产物启动并提示
  网址              启动并打开它，例如 https://www.baidu.com
  --debug           用 debug 构建启动（默认 release）
  --console         前台运行，日志打到这个终端；关掉浏览器窗口脚本才返回
  --build-only      只打包不启动
  --dry-run         只显示将要执行什么，不实际启动
  -h, --help        显示本说明
'@
}

# 有没有比产物新的源码文件。自检的临时状态目录（.mimosa、target）不算源码
function Test-SourceNewer {
  param([datetime]$BinTimeUtc)
  $roots = 'crates', 'Cargo.toml', 'Cargo.lock', 'assets', 'platform/windows/make-dist.ps1', 'platform/macos/resources'
  foreach ($root in $roots) {
    $item = Get-Item -LiteralPath (Join-Path $DIR $root) -Force -ErrorAction Ignore
    if (-not $item) { continue }
    $files = if ($item.PSIsContainer) { Get-ChildItem -LiteralPath $item.FullName -Recurse -File -Force -ErrorAction SilentlyContinue } else { $item }
    foreach ($file in $files) {
      if ($file.LastWriteTimeUtc -gt $BinTimeUtc -and $file.FullName -notmatch '\\(\.mimosa|target)\\') { return $true }
    }
  }
  return $false
}

# 开着的浏览器（按映像名查：输出里有这个名字就是还在运行）
function Get-RunningBrowsers {
  if (-not (Get-Command tasklist -ErrorAction Ignore)) { return @() }
  $lines = & tasklist /NH
  return @($lines | Where-Object { $_ -match 'x1-browser-windows\.exe' })
}

# 打印命令行用：带空格或特殊字符的参数加单引号（相当于 bash 的 printf %q）
function Format-Arg {
  param([string]$Value)
  if ($Value -match '[^A-Za-z0-9_@%+=:,./-]') { return "'" + ($Value -replace "'", "''") + "'" }
  return $Value
}

$BuildProfile = 'release'
$Console = $false
$Launch = $true
$DryRun = $false
$Url = ''
foreach ($arg in $args) {
  if ($arg -ceq '--debug') { $BuildProfile = 'debug' }
  elseif ($arg -ceq '--release') { $BuildProfile = 'release' }
  elseif ($arg -ceq '--console') { $Console = $true }
  elseif ($arg -ceq '--build-only') { $Launch = $false }
  elseif ($arg -ceq '--dry-run') { $DryRun = $true }
  elseif ($arg -ceq '-h' -or $arg -ceq '--help') { Write-Host (Get-Usage); exit 0 }
  elseif ("$arg".StartsWith('-')) {
    [Console]::Error.WriteLine("不认识的参数：$arg")
    [Console]::Error.WriteLine('')
    [Console]::Error.WriteLine((Get-Usage))
    exit 1
  }
  else {
    if ($Url) {
      [Console]::Error.WriteLine("只能指定一个网址：${Url} $arg")
      exit 1
    }
    $Url = "$arg"
  }
}

$BIN = 'target/dist/windows/X1Browser/x1-browser-windows.exe'
$STAMP = 'target/dist/windows/.profile'

# 是否需要重新打包：没有产物 / 现有产物不是这次的构建类型 / 有源码比产物新。
# Need = 2 是「要打包但打包不了」
$Need = 0
$Reason = ''
if (-not (Test-Path -LiteralPath $BIN -PathType Leaf)) {
  $Need = 1
  $Reason = '还没有打包产物'
}
elseif ("$(Get-Content -LiteralPath $STAMP -ErrorAction Ignore)" -cne $BuildProfile) {
  $Need = 1
  $Reason = "现有产物不是 ${BuildProfile} 构建"
}
elseif (Test-SourceNewer (Get-Item -LiteralPath $BIN).LastWriteTimeUtc) {
  $Need = 1
  $Reason = '源码有改动'
}

# 开着的浏览器占着文件，这时打包会失败（make-dist.ps1 会拒绝）。有现成的产物就先用它启动，并说明这是旧版本；
# 一点产物都没有就只能请用户先关掉浏览器
if ($Need -eq 1 -and @(Get-RunningBrowsers).Count -gt 0) {
  [Console]::Error.WriteLine("⚠ ${Reason}，要重新打包；可是浏览器还开着，占着打包产物，现在打包会失败。")
  if (-not $Launch -or -not (Test-Path -LiteralPath $BIN -PathType Leaf)) {
    [Console]::Error.WriteLine('  先关掉所有浏览器窗口再运行。')
    exit 1
  }
  [Console]::Error.WriteLine('  这次用现有的产物启动（是改动之前的版本）；关掉浏览器窗口再运行一次就会重新打包。')
  $Need = 2
}

if ($Need -eq 1) {
  Write-Host "▸ ${Reason}，先打包（${BuildProfile}）…"
  & (Join-Path $PSScriptRoot 'make-dist.ps1') $BuildProfile
  if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}
elseif ($Need -eq 2) { Write-Host '▸ 这次不打包，用现有的产物启动' }
else { Write-Host "▸ 产物已是最新（${BuildProfile}），跳过打包" }

if (-not $Launch) {
  Write-Host '✅ 已就绪：target/dist/windows/X1Browser'
  exit 0
}

# 启动命令：带网址就把网址作为第一个参数交给程序
$CmdArgs = @()
if ($Url) { $CmdArgs += $Url }

if ($DryRun) {
  $shown = @($BIN) + $CmdArgs | ForEach-Object { Format-Arg $_ }
  Write-Host ('▸ 将执行： ' + ($shown -join ' '))
  exit 0
}

# 页面引擎是系统装的 WebView2 运行时：没有的话页面打不开（Win11 自带，Win10 随 Edge 装）。
# 这里只提醒，不拦着；程序里页面区域也会写明原因。
# 机器级安装记在 HKLM 下，按用户安装记在 HKCU 下
$RuntimeId = '{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}'
$RuntimeKeys = "HKLM:\SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\$RuntimeId", "HKCU:\SOFTWARE\Microsoft\EdgeUpdate\Clients\$RuntimeId"
$Runtime = $false
foreach ($key in $RuntimeKeys) {
  # 键名里有花括号，PowerShell 会当成通配符，要用 -LiteralPath
  if (Get-ItemProperty -LiteralPath $key -Name 'pv' -ErrorAction Ignore) {
    $Runtime = $true
    break
  }
}
if (-not $Runtime) {
  [Console]::Error.WriteLine('⚠ 没查到 WebView2 运行时：装了 Edge 就有，或者去微软官网下「WebView2 运行时」')
}

$Exe = Join-Path $DIR $BIN
# -ArgumentList 不收空数组，没有网址时干脆不传；它也不给参数串加引号，网址里有空格的话自己加上
$StartArgs = @{ FilePath = $Exe; WorkingDirectory = $DIR }
if ($CmdArgs.Count -gt 0) {
  $StartArgs.ArgumentList = @($CmdArgs | ForEach-Object { if ($_ -match '\s') { '"' + $_ + '"' } else { $_ } })
}

if ($Console) {
  Write-Host '▸ 前台运行中，关掉浏览器窗口后回来…'
  # 用 & 直接调用界面程序（release 版不带控制台）时 PowerShell 不等它退出，所以显式等。
  # Handle 要先碰一下，不然退出后取不到 ExitCode
  $process = Start-Process @StartArgs -NoNewWindow -PassThru
  $null = $process.Handle
  $process.WaitForExit()
  exit $process.ExitCode
}
# 后台启动，不等它退出，终端不被占着。release 版不带控制台（双击运行也不会多弹一个黑窗口）；
# debug 版带控制台，双击运行时会同时开一个显示日志的窗口——关掉它浏览器也就退出了
Start-Process @StartArgs | Out-Null
Write-Host '✅ 已启动'
exit 0
