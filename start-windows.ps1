# X1Browser 统一入口（Windows，PowerShell 5.1 及以上）：一个菜单覆盖日常操作。
#   .\start-windows.ps1              进入菜单
#   .\start-windows.ps1 <动作>       不进菜单，直接执行一项后退出，退出码透传
#   .\start-windows.ps1 -h           用法
#
# 和 macOS 的 start.sh 是同一套设计（docs/superpowers/specs/2026-12-02-start-menu-design.md）：
# 菜单里的每一项都只是转发——运行交给 platform/windows/run-windows.ps1，构建交给
# platform/windows/make-dist.ps1；只有“清理”是本脚本自己的逻辑。
# 没有“发布”这一项：Windows 版没有签名流程，构建出来的目录就是分发物。
#
# 版本号和 macOS 版读同一处：产品版本号的单一来源是工作区根 Cargo.toml 的 workspace.package。
#
# Windows 默认的执行策略禁止运行脚本，三种跑法任选一种：
#   右键本文件 →「使用 PowerShell 运行」
#   powershell -ExecutionPolicy Bypass -File .\start-windows.ps1
#   Set-ExecutionPolicy -Scope CurrentUser RemoteSigned（只设一次，之后直接 .\start-windows.ps1）
#
# 本文件要存成带 BOM 的 UTF-8：Windows PowerShell 5.1 读不带 BOM 的文件按系统代码页（中文系统是 GBK）
# 解码，中文全是乱码。
#
# 同一入口还有 Git Bash 版 start-windows.sh，两份功能相同、参数一致；改了行为要同步另一份，
# 各自的测试在 tests/start-windows.test.ps1 / tests/start-windows.test.sh。
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$DIR = $PSScriptRoot
# cargo 装在 %USERPROFILE%\.cargo\bin；从资源管理器或其他程序启动时可能不在 PATH 里。
# 追加在末尾，不抢 PATH 里已有的 cargo
$env:PATH = "${env:PATH};${env:USERPROFILE}\.cargo\bin"

# 只在 Windows 上用；别的平台提示后退出
if ([Environment]::OSVersion.Platform -ne [PlatformID]::Win32NT) {
  [Console]::Error.WriteLine('本入口在 Windows 的 PowerShell 里用；macOS 请用 ./start.sh，Linux 请用 platform/linux/run.sh')
  exit 1
}

function Get-Usage {
  return @'
用法: .\start-windows.ps1 [选项] [动作]

  （无参数）        进入菜单
  动作              不进菜单，直接执行一项后退出，退出码透传：
                      run         运行（自动按需打包，然后打开）
                      run-debug   运行调试版（前台运行，日志打到终端）
                      build       release 打包出 target/dist/windows/X1Browser
                      test        lite-core 与 shell-windows 的单元测试
                      clean       清理构建产物
  --dry-run         只显示将要执行什么，不实际执行；菜单里的每一项都生效
  -h, --help        显示本说明
'@
}

function Get-AppVersion {
  foreach ($line in Get-Content -LiteralPath (Join-Path $DIR 'Cargo.toml') -Encoding UTF8) {
    if ($line -match '^version\s*=\s*"([^"]+)"') { return $Matches[1] }
  }
}

# git rev-parse 的输出；没有 git 或不在仓库里时返回空（这时 git 往标准错误报错，不算脚本的错）
function Get-GitText {
  param([string[]]$RevArgs)
  if (-not (Get-Command git -ErrorAction Ignore)) { return '' }
  $ErrorActionPreference = 'Continue'
  $text = & git -C $DIR rev-parse @RevArgs 2>$null
  if ($LASTEXITCODE -ne 0) { return '' }
  return "$text"
}

# 标题行：版本号 + 分支与短提交号（不在 git 仓库里时省略后者）
function Show-Header {
  $version = Get-AppVersion
  $branch = Get-GitText '--abbrev-ref', 'HEAD'
  $sha = Get-GitText '--short', 'HEAD'
  if ($branch -and $sha) { Write-Host "X1Browser ${version}（${branch} · ${sha}）" }
  else { Write-Host "X1Browser ${version}" }
}

function Show-Menu {
  Write-Host @'

  1) 运行                 自动按需打包，然后打开
  2) 运行（调试版）       前台运行，日志打到终端；关掉浏览器窗口回到菜单
  3) 构建                 release 打包出 target/dist/windows/X1Browser
  4) 测试                 lite-core 与 shell-windows 的单元测试
  5) 清理
  0) 退出
'@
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

# 清理候选：路径相对项目根；标签都是 4 个字，方便对齐
$CLEAN_RELPATHS = 'target/dist/windows', 'target'
$CLEAN_LABELS = '打包产物', '构建缓存'
$CLEAN_DESCS = 'X1Browser 免安装目录', '全部构建缓存，下次构建全量重编'
$AVAILABLE = @()

# 列出实际存在的候选，序号从 1 起；AVAILABLE 里是对应的 CLEAN_* 下标
function Show-CleanCandidates {
  $script:AVAILABLE = @()
  $count = 0
  Write-Host '可以清理的内容（当前占用）：'
  for ($i = 0; $i -lt $CLEAN_RELPATHS.Count; $i++) {
    $path = Join-Path $DIR $CLEAN_RELPATHS[$i]
    if (-not (Test-Path -LiteralPath $path -PathType Container)) { continue }
    $script:AVAILABLE += $i
    $count++
    $size = (Format-Size (Get-DirSize $path)).PadRight(5)
    $relpath = "$($CLEAN_RELPATHS[$i])/".PadRight(22)
    Write-Host ('  {0}) {1}    {2}{3}   {4}' -f $count, $CLEAN_LABELS[$i], $relpath, $size, $CLEAN_DESCS[$i])
  }
  if ($count -eq 0) {
    Write-Host '  （无）'
    Write-Host '没有需要清理的内容。'
    return $false
  }
  Write-Host '  0) 取消'
  return $true
}

# 浏览器或自检程序还开着时，它们占着构建目录里的文件（运行中的 exe 删不掉）。
# 按映像名查：输出里有这几个名字就是还在运行
function Get-BusyProcesses {
  if (-not (Get-Command tasklist -ErrorAction Ignore)) { return @() }
  $lines = & tasklist /NH
  return @($lines | Where-Object { $_ -match 'x1-browser-windows\.exe|_selftest\.exe' })
}

function Invoke-Clean {
  if ($script:DRY) { Write-Host '▸ dry-run：不删除任何内容' }
  $busy = @(Get-BusyProcesses)
  if (-not (Show-CleanCandidates)) { return 0 }
  if ($script:DRY) { return 0 }
  # 这会儿删，要么删不掉，要么删掉一半（运行中的 exe 还在，旁边的规则文件没了）
  if ($busy.Count -gt 0) {
    Write-Host '⚠ 这些程序还在运行，占着构建目录里的文件。先关掉它们再清理：'
    foreach ($line in $busy) { Write-Host "    $line" }
    return 1
  }
  Write-Host '请选择：' -NoNewline
  $choice = Read-Host
  if ($null -eq $choice) { Write-Host ''; Write-Host '已取消。'; return 0 }
  $choice = $choice -replace '\s', ''
  if ($choice -eq '0') { Write-Host '已取消。'; return 0 }
  $number = 0
  if (-not [int]::TryParse($choice, [ref]$number) -or $number -lt 1 -or $number -gt $AVAILABLE.Count) {
    Write-Host "没有这一项：$choice"
    return 1
  }
  $rel = $CLEAN_RELPATHS[$AVAILABLE[$number - 1]]
  $path = Join-Path $DIR $rel
  # 只删脚本自己算出来的这两个路径之一
  if ($path -ne (Join-Path $DIR 'target/dist/windows') -and $path -ne (Join-Path $DIR 'target')) {
    [Console]::Error.WriteLine("拒绝删除：$path")
    return 1
  }
  Write-Host "将删除：$path"
  if ($rel -eq 'target') { Write-Host '  注意：下次构建会全量重编。' }
  Write-Host '确认删除？[y/N] ' -NoNewline
  $answer = Read-Host
  if ($null -eq $answer) { Write-Host ''; Write-Host '已取消。'; return 0 }
  if ($answer -cnotmatch '^(y|Y|yes|YES)$') { Write-Host '已取消。'; return 0 }
  try {
    if (Test-Path -LiteralPath $path) { Remove-Item -LiteralPath $path -Recurse -Force }
  }
  catch {
    [Console]::Error.WriteLine("✗ 删除失败：$path")
    return 1
  }
  Write-Host "✅ 已删除：$path"
  return 0
}

# 执行一条命令；--dry-run 时只打印。路径都相对项目根。返回退出码
# 命令写到标准输出的内容（cargo test 的结果、下游脚本里 cargo 的输出）经 Out-Host 直接上屏：
# 不然会混进本函数的返回值，被调用方当成退出码吞掉
function Invoke-Logged {
  param([string]$Command, [string[]]$ArgumentList = @())
  if ($script:DRY) {
    Write-Host ('▸ 将执行： ' + ((@($Command) + $ArgumentList) -join ' '))
    return 0
  }
  if ($Command.EndsWith('.ps1')) { & (Join-Path $DIR $Command) @ArgumentList | Out-Host }
  else { & $Command @ArgumentList | Out-Host }
  return $LASTEXITCODE
}

function Invoke-Action {
  param([string]$Name)
  switch ($Name) {
    'run' { return Invoke-Logged 'platform/windows/run-windows.ps1' }
    'run-debug' { return Invoke-Logged 'platform/windows/run-windows.ps1' '--debug', '--console' }
    'build' { return Invoke-Logged 'platform/windows/make-dist.ps1' 'release' }
    'test' { return Invoke-Logged 'cargo' 'test', '-p', 'lite-core', '-p', 'shell-windows', '--lib', '--', '--test-threads=1' }
    'clean' { return Invoke-Clean }
  }
  [Console]::Error.WriteLine("没有这项：$Name")
  return 2
}

# 菜单里的数字 → 动作
$MENU = @{ '1' = 'run'; '2' = 'run-debug'; '3' = 'build'; '4' = 'test'; '5' = 'clean' }

function Invoke-MenuLoop {
  Show-Header
  while ($true) {
    Show-Menu
    Write-Host '请选择：' -NoNewline
    $choice = Read-Host
    if ($null -eq $choice) { Write-Host ''; exit 0 }
    $choice = $choice -replace '\s', ''
    if ($choice -eq '0') { exit 0 }
    if (-not $MENU.ContainsKey($choice)) { Write-Host "没有这一项：$choice"; continue }
    $name = $MENU[$choice]
    Write-Host ''
    $rc = Invoke-Action $name
    if ($rc -eq 0) {
      if ($name -ne 'clean') { Write-Host '✅ 完成' }
    }
    elseif ($name -eq 'run-debug') { Write-Host "▸ 已退出（退出码 ${rc}）" }
    else { Write-Host "✗ 失败（退出码 ${rc}）" }
    Write-Host '按回车返回菜单…' -NoNewline
    if ($null -eq (Read-Host)) { exit 0 }
  }
}

$script:DRY = $false
$Action = ''
foreach ($arg in $args) {
  if ($arg -ceq '--dry-run') { $script:DRY = $true }
  elseif ($arg -ceq '-h' -or $arg -ceq '--help') { Write-Host (Get-Usage); exit 0 }
  elseif ($arg -cin @('run', 'run-debug', 'build', 'test', 'clean')) {
    if ($Action) {
      [Console]::Error.WriteLine("只能指定一个动作：${Action} $arg")
      exit 1
    }
    $Action = $arg
  }
  else {
    [Console]::Error.WriteLine("不认识的参数：$arg")
    [Console]::Error.WriteLine('')
    [Console]::Error.WriteLine((Get-Usage))
    exit 1
  }
}

Set-Location -LiteralPath $DIR

if ($Action) { exit (Invoke-Action $Action) }
Invoke-MenuLoop
