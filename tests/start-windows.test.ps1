# start-windows.ps1 的测试：全部走 --dry-run 或在临时目录里执行，不联网、不编译、
# 不启动浏览器，不碰项目里真实的构建产物。
# 运行：powershell -ExecutionPolicy Bypass -File tests\start-windows.test.ps1（Windows PowerShell 5.1 或 PowerShell 7）
# Git Bash 版入口的同一套测试是 tests/start-windows.test.sh；两边的用例要一起改。
#
# 本文件要存成带 BOM 的 UTF-8（原因同 start-windows.ps1）。
if ([Environment]::OSVersion.Platform -ne [PlatformID]::Win32NT) {
  Write-Host 'skip 本测试针对 Windows 入口 start-windows.ps1，只在 Windows 上运行'
  exit 0
}

$DIR = Split-Path -Parent $PSScriptRoot
$S = Join-Path $DIR 'start-windows.ps1'
# 版本号和 macOS 版读同一处（产品版本号的单一来源是工作区根的 workspace.package）
$VERSION = ''
foreach ($line in Get-Content -LiteralPath (Join-Path $DIR 'Cargo.toml') -Encoding UTF8) {
  if ($line -match '^version\s*=\s*"([^"]+)"') { $VERSION = $Matches[1]; break }
}
$PASS = 0
$FAIL = 0
$RC = 0
$LASTOUT = ''
$Utf8 = New-Object System.Text.UTF8Encoding $false

function ok($name) { $script:PASS++; Write-Host "ok   $name" }
function fail($name, $detail = '') { $script:FAIL++; Write-Host "FAIL $name"; if ($detail) { Write-Host "     $detail" } }

# assert_contains <用例名> <输出> <应包含的子串>
function assert_contains($name, $out, $needle) {
  if ("$out".Contains($needle)) { ok $name } else { fail $name "输出里没有：$needle" }
}
# assert_absent <用例名> <输出> <不应出现的子串>
function assert_absent($name, $out, $needle) {
  if ("$out".Contains($needle)) { fail $name "输出里不该有：$needle" } else { ok $name }
}
# assert_line <用例名> <输出> <应恰好出现的一整行>
function assert_line($name, $out, $line) {
  if (@("$out" -split '\r?\n') -ccontains $line) { ok $name } else { fail $name "没有这一行：$line" }
}
# assert_status <用例名> <期望退出码> <实际退出码>；不符时把最近一次子进程的输出末尾一并打出来，方便看是哪里错的
function assert_status($name, $expected, $actual) {
  if ("$expected" -eq "$actual") { ok $name }
  else {
    $detail = "期望退出码 $expected，实际 $actual"
    if ($script:LASTOUT) { $detail += "`n     输出末尾：" + ((@($script:LASTOUT -split '\r?\n') | Select-Object -Last 12) -join "`n     ") }
    fail $name $detail
  }
}

# 起一个子进程跑脚本：-InputText 是喂给它的标准输入（每行一个回答）。返回它写到标准输出和标准错误的
# 全部文字；退出码放在 $RC
#
# 子进程不挂窗口（CreateNoWindow），也就不共用当前控制台，而是自己得一个隐藏的。PowerShell 5.1 往重定向的
# 标准输出写文字用的是它那个控制台的代码页（中文系统是 GBK，▸ ✅ 这类符号写不出来，会变成 ?），而且在
# 进程启动时就定死了。所以经 cmd 启动：先在子进程自己的隐藏控制台里 chcp 65001，再起 powershell，
# 它从头就按 UTF-8 写，这边也按 UTF-8 读回来。当前控制台不受影响
function Invoke-Entry {
  param([string]$ScriptPath, [string[]]$Arguments = @(), [string]$InputText = '', [string]$WorkDir = $DIR)
  $powershell = (Get-Process -Id $PID).Path
  $startInfo = New-Object System.Diagnostics.ProcessStartInfo
  $startInfo.FileName = Join-Path $env:SystemRoot 'System32\cmd.exe'
  $startInfo.Arguments = '/d /c chcp 65001 >nul && "{0}" -NoProfile -ExecutionPolicy Bypass -File "{1}"{2}' -f $powershell, $ScriptPath, (($Arguments | ForEach-Object { ' "{0}"' -f $_ }) -join '')
  $startInfo.UseShellExecute = $false
  $startInfo.CreateNoWindow = $true
  $startInfo.RedirectStandardInput = $true
  $startInfo.RedirectStandardOutput = $true
  $startInfo.RedirectStandardError = $true
  $startInfo.StandardOutputEncoding = $Utf8
  $startInfo.StandardErrorEncoding = $Utf8
  $startInfo.WorkingDirectory = $WorkDir
  $process = [Diagnostics.Process]::Start($startInfo)
  # 边写标准输入边读两个输出流，免得输出塞满管道、两边互相等
  $stdout = $process.StandardOutput.ReadToEndAsync()
  $stderr = $process.StandardError.ReadToEndAsync()
  $process.StandardInput.Write($InputText)
  $process.StandardInput.Close()
  $process.WaitForExit()
  $script:RC = $process.ExitCode
  $text = $stdout.Result.TrimStart([char]0xFEFF)
  if ($text -and -not $text.EndsWith("`n")) { $text += "`n" }
  $script:LASTOUT = $text + $stderr.Result
  return $script:LASTOUT
}

function Test-Dir($path) { return Test-Path -LiteralPath $path -PathType Container }

# 列出 target/ 里有什么（比较清理前后用）
function Get-TargetListing {
  return @(Get-ChildItem -LiteralPath (Join-Path $DIR 'target') -Force -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Name | Sort-Object) -join "`n"
}

# 用例里把假的 cargo / tasklist 顶到 PATH 前面，临时目录跑完删掉
$SavedPath = $env:PATH
$FAKE = Join-Path ([IO.Path]::GetTempPath()) ('x1browser-start-test-' + [guid]::NewGuid().ToString('N'))
try {
  Write-Host '== 直接模式：每一项转发到正确的命令 =='
  $out = Invoke-Entry $S 'run', '--dry-run'
  assert_line 'run' $out '▸ 将执行： platform/windows/run-windows.ps1'
  $out = Invoke-Entry $S 'run-debug', '--dry-run'
  assert_line 'run-debug' $out '▸ 将执行： platform/windows/run-windows.ps1 --debug --console'
  $out = Invoke-Entry $S 'build', '--dry-run'
  assert_line 'build' $out '▸ 将执行： platform/windows/make-dist.ps1 release'
  $out = Invoke-Entry $S 'test', '--dry-run'
  assert_line 'test' $out '▸ 将执行： cargo test -p lite-core -p shell-windows --lib -- --test-threads=1'
  $out = Invoke-Entry $S '--dry-run', 'build'
  assert_line '--dry-run 放在动作前面也行' $out '▸ 将执行： platform/windows/make-dist.ps1 release'

  Write-Host '== 菜单模式：选数字与直接参数等价 =='
  $out = Invoke-Entry $S -Arguments '--dry-run' -InputText "1`n"
  assert_line '菜单 1 = run' $out '▸ 将执行： platform/windows/run-windows.ps1'
  $out = Invoke-Entry $S -Arguments '--dry-run' -InputText "2`n"
  assert_line '菜单 2 = run-debug' $out '▸ 将执行： platform/windows/run-windows.ps1 --debug --console'
  $out = Invoke-Entry $S -Arguments '--dry-run' -InputText "3`n"
  assert_line '菜单 3 = build' $out '▸ 将执行： platform/windows/make-dist.ps1 release'
  $out = Invoke-Entry $S -Arguments '--dry-run' -InputText "4`n"
  assert_line '菜单 4 = test' $out '▸ 将执行： cargo test -p lite-core -p shell-windows --lib -- --test-threads=1'
  $out = Invoke-Entry $S -Arguments '--dry-run' -InputText "5`n"
  assert_contains '菜单 5 = clean' $out '▸ dry-run：不删除任何内容'
  $out = Invoke-Entry $S -InputText "0`n"
  assert_contains '标题行有版本号' $out "X1Browser $VERSION"
  assert_contains '菜单列出退出项' $out '0) 退出'

  Write-Host '== 非法输入 =='
  $out = Invoke-Entry $S -Arguments '--dry-run' -InputText "6`nabc`n3`n"
  assert_contains '数字不在菜单内有提示' $out '没有这一项：6'
  assert_contains '文字输入有提示' $out '没有这一项：abc'
  assert_line '提示后仍可继续选择' $out '▸ 将执行： platform/windows/make-dist.ps1 release'

  Write-Host '== 退出码 =='
  $out = Invoke-Entry $S '-h'
  assert_status '-h 退出码 0' 0 $RC
  $out = Invoke-Entry $S 'bogus'
  assert_status '无法识别的参数退出码 1' 1 $RC
  $out = Invoke-Entry $S 'build', 'run', '--dry-run'
  assert_status '指定两个动作退出码 1' 1 $RC

  $FakeBin = Join-Path $FAKE 'bin'
  New-Item -ItemType Directory -Force -Path $FakeBin | Out-Null
  # 假的 cargo：一被调到就往标准错误喊一声、往标准输出打一行，退出码 3
  Set-Content -LiteralPath (Join-Path $FakeBin 'cargo.cmd') -Value '@echo off', 'echo CARGO WAS CALLED 1>&2', 'echo CARGO STDOUT LINE', 'exit /b 3' -Encoding Ascii
  $env:PATH = "$FakeBin;$env:PATH"
  $out = Invoke-Entry $S 'test'
  $rc = $RC
  assert_status '直接模式透传退出码' 3 $rc
  assert_contains '直接模式把动作的标准输出打到屏幕' $out 'CARGO STDOUT LINE'
  $out = Invoke-Entry $S -InputText "4`n`n"
  assert_contains '菜单模式把动作的标准输出打到屏幕' $out 'CARGO STDOUT LINE'
  assert_contains '菜单模式如实报出失败和退出码' $out '✗ 失败（退出码 3）'

  $out = Invoke-Entry $S 'build', '--dry-run' -WorkDir $env:SystemRoot
  assert_line '从别的工作目录调用也能转发' $out '▸ 将执行： platform/windows/make-dist.ps1 release'

  Write-Host '== 清理：dry-run 只列出不删除 =='
  $before = Get-TargetListing
  $out = Invoke-Entry $S 'clean', '--dry-run'
  $rc = $RC
  assert_status 'clean --dry-run 退出码 0' 0 $rc
  assert_contains '有 dry-run 提示' $out '▸ dry-run：不删除任何内容'
  $after = Get-TargetListing
  if ($before -ceq $after) { ok 'target/ 内容不变' } else { fail 'target/ 内容变了' "之前：$before；之后：$after" }

  Write-Host '== 清理：在临时副本里真的删除 =='
  # start-windows.ps1 以自身位置推算项目根，把它拷进一个带假目录的临时沙箱即可安全地测真实删除
  $SANDBOX = Join-Path $FAKE 'sandbox'
  New-Item -ItemType Directory -Force -Path (Join-Path $SANDBOX 'crates/shell-macos'), (Join-Path $SANDBOX 'platform/windows') | Out-Null
  Set-Content -LiteralPath (Join-Path $SANDBOX 'Cargo.toml') -Value '[workspace.package]', 'version = "9.9.9"' -Encoding Ascii
  Copy-Item -LiteralPath $S -Destination $SANDBOX
  $Entry = Join-Path $SANDBOX 'start-windows.ps1'

  # 清理之前脚本会问 tasklist 有没有浏览器 / 自检程序在运行，有就拒绝清理。这台机器上可能正开着
  # 真的浏览器（用户自己开的），这些用例就都走不到：把 tasklist 换成「什么都没在运行」的假的，
  # 只有专门测「还在运行时不清理」的那一条自己另报一个
  function Set-FakeTasklist($Line) {
    Set-Content -LiteralPath (Join-Path $FakeBin 'tasklist.cmd') -Value '@echo off', "echo $Line" -Encoding Ascii
  }
  Set-FakeTasklist 'INFO: No tasks are running which match the specified criteria.'

  function Fill-Target {
    if (Test-Path -LiteralPath (Join-Path $SANDBOX 'target')) { Remove-Item -LiteralPath (Join-Path $SANDBOX 'target') -Recurse -Force }
    New-Item -ItemType Directory -Force -Path (Join-Path $SANDBOX 'target/dist/windows/X1Browser'), (Join-Path $SANDBOX 'target/debug') | Out-Null
    Set-Content -LiteralPath (Join-Path $SANDBOX 'target/dist/windows/X1Browser/x1-browser-windows.exe') -Value 'x' -Encoding Ascii
    Set-Content -LiteralPath (Join-Path $SANDBOX 'target/debug/keep.txt') -Value 'x' -Encoding Ascii
  }

  # 每个用例开始前都把沙箱恢复成「打包产物 + 构建缓存都在」：删过一项之后，后面各项的序号会变
  Fill-Target
  $out = Invoke-Entry $Entry 'clean' -InputText "1`ny`n"
  $rc = $RC
  assert_status '删除打包产物退出码 0' 0 $rc
  assert_contains '列出候选' $out '构建缓存'
  if (-not (Test-Dir (Join-Path $SANDBOX 'target/dist/windows'))) { ok 'target/dist/windows 已删除' } else { fail 'target/dist/windows 还在' }
  if (Test-Dir (Join-Path $SANDBOX 'target/debug')) { ok 'target/debug 保留' } else { fail 'target/debug 被误删' }

  # 打包产物删掉之后只剩一项：1 就是构建缓存
  $out = Invoke-Entry $Entry 'clean' -InputText "1`ny`n"
  $rc = $RC
  assert_status '删掉打包产物后序号顺延，1 = 构建缓存' 0 $rc
  if (-not (Test-Dir (Join-Path $SANDBOX 'target'))) { ok 'target 已删除' } else { fail 'target 还在' }

  Fill-Target
  $out = Invoke-Entry $Entry 'clean' -InputText "1`nn`n"
  $rc = $RC
  assert_status '回答 N 退出码 0' 0 $rc
  assert_contains '回答 N 有取消提示' $out '已取消'
  if (Test-Dir (Join-Path $SANDBOX 'target/dist/windows')) { ok '回答 N 时不删除' } else { fail '回答 N 时仍然删了' }

  Fill-Target
  $out = Invoke-Entry $Entry 'clean', '--dry-run'
  $rc = $RC
  assert_status '沙箱里 clean --dry-run 退出码 0' 0 $rc
  assert_contains '沙箱里 dry-run 有提示' $out '▸ dry-run：不删除任何内容'
  if (Test-Path -LiteralPath (Join-Path $SANDBOX 'target/dist/windows/X1Browser/x1-browser-windows.exe')) { ok 'dry-run 不删除' } else { fail 'dry-run 把文件删了' }

  Fill-Target
  $out = Invoke-Entry $Entry 'clean' -InputText "9`n"
  $rc = $RC
  assert_status '候选里没有这个序号退出码 1' 1 $rc
  assert_contains '序号超出有提示' $out '没有这一项：9'
  if (Test-Dir (Join-Path $SANDBOX 'target/dist/windows')) { ok '序号超出时不删除' } else { fail '序号超出时仍然删了' }

  # 浏览器或自检程序还在运行：它们占着构建目录里的文件，这时不清理。
  # 用一个假的 tasklist 顶在 PATH 前面，报一个正在运行的 x1-browser-windows.exe
  Set-FakeTasklist 'x1-browser-windows.exe                 1234 Console                    1     20,000 K'
  Fill-Target
  $out = Invoke-Entry $Entry 'clean' -InputText "1`ny`n"
  $rc = $RC
  assert_status '浏览器还在运行时不清理，退出码 1' 1 $rc
  assert_contains '说明原因' $out '还在运行'
  assert_contains '列出占着文件的程序' $out 'x1-browser-windows.exe'
  if (Test-Dir (Join-Path $SANDBOX 'target/dist/windows')) { ok '浏览器还在运行时什么都没删' } else { fail '浏览器还在运行时仍然删了' }
  # 后面的用例回到「什么都没在运行」
  Set-FakeTasklist 'INFO: No tasks are running which match the specified criteria.'

  Fill-Target
  $out = Invoke-Entry $Entry 'clean' -InputText "2`ny`n"
  $rc = $RC
  assert_status '删除全部构建缓存退出码 0' 0 $rc
  assert_contains '删除 target 前有全量重编提示' $out '下次构建会全量重编'
  if (-not (Test-Dir (Join-Path $SANDBOX 'target'))) { ok 'target 已删除' } else { fail 'target 还在' }

  $out = Invoke-Entry $Entry 'clean'
  $rc = $RC
  assert_status '没有可清理的内容时退出码 0' 0 $rc
  assert_contains '没有可清理的内容时有提示' $out '没有需要清理的内容'

  # 转发给下游脚本时同理：下游脚本写到标准输出的内容要上屏（make-dist.ps1 里 cargo 的输出就是这么出来的），
  # 退出码照传
  Set-Content -LiteralPath (Join-Path $SANDBOX 'platform/windows/make-dist.ps1') -Value "Write-Output 'CHILD STDOUT LINE'", 'exit 5' -Encoding Ascii
  $out = Invoke-Entry $Entry 'build'
  $rc = $RC
  assert_status '下游脚本的退出码透传' 5 $rc
  assert_contains '下游脚本的标准输出要上屏' $out 'CHILD STDOUT LINE'
  $out = Invoke-Entry $Entry -InputText "3`n`n"
  assert_contains '菜单里下游脚本的标准输出也要上屏' $out 'CHILD STDOUT LINE'
  assert_contains '菜单里如实报出下游脚本的失败' $out '✗ 失败（退出码 5）'

  Write-Host '== platform/windows 下的脚本：不构建也能验的部分 =='
  $RUN = Join-Path $DIR 'platform/windows/run-windows.ps1'
  $DIST = Join-Path $DIR 'platform/windows/make-dist.ps1'
  $out = Invoke-Entry $RUN '-h'
  $rc = $RC
  assert_status 'run-windows.ps1 -h 退出码 0' 0 $rc
  assert_contains 'run-windows.ps1 -h 有用法' $out '用法: platform/windows/run-windows.ps1'
  $out = Invoke-Entry $RUN '--nope'
  assert_status 'run-windows.ps1 不认识的参数退出码 1' 1 $RC
  $out = Invoke-Entry $RUN '--dry-run', 'a', 'b'
  assert_status 'run-windows.ps1 指定两个网址退出码 1' 1 $RC
  $out = Invoke-Entry $DIST 'bogus'
  $rc = $RC
  assert_status 'make-dist.ps1 不认识的构建类型退出码 1' 1 $rc
  assert_contains 'make-dist.ps1 报错带用法' $out '用法'

  Write-Host '== 浏览器还开着：占着文件，不重新打包（假的 tasklist 报一个在运行的；假的 cargo 一被调到就喊） =='
  Set-FakeTasklist 'x1-browser-windows.exe                 1234 Console                    1     20,000 K'
  # 沙箱里有一份 release 产物，另有一个比它新的图标资源：本来该重新打包
  $SB = Join-Path $FAKE 'sb'
  New-Item -ItemType Directory -Force -Path (Join-Path $SB 'platform/windows'), (Join-Path $SB 'assets'), (Join-Path $SB 'target/dist/windows/X1Browser') | Out-Null
  Copy-Item -LiteralPath $RUN -Destination (Join-Path $SB 'platform/windows')
  Set-Content -LiteralPath (Join-Path $SB 'target/dist/windows/.profile') -Value 'release' -Encoding Ascii
  $Exe = Join-Path $SB 'target/dist/windows/X1Browser/x1-browser-windows.exe'
  Set-Content -LiteralPath $Exe -Value 'x' -Encoding Ascii
  Set-Content -LiteralPath (Join-Path $SB 'assets/x1-browser.ico') -Value 'x' -Encoding Ascii
  (Get-Item -LiteralPath $Exe).LastWriteTime = [datetime]'2020-01-01'
  $out = Invoke-Entry (Join-Path $SB 'platform/windows/run-windows.ps1') '--dry-run' -WorkDir $env:SystemRoot
  $rc = $RC
  assert_status 'run-windows.ps1：源码有改动但浏览器还开着，--dry-run 退出码 0' 0 $rc
  assert_contains '说明现在打包会失败' $out '浏览器还开着'
  assert_contains '说明这次用的是改动之前的版本' $out '改动之前的版本'
  assert_line '照旧启动现有的产物' $out '▸ 将执行： target/dist/windows/X1Browser/x1-browser-windows.exe'
  assert_line '说明这次不打包' $out '▸ 这次不打包，用现有的产物启动'
  assert_absent '不谎称产物是最新' $out '产物已是最新'
  assert_absent '没有去构建' $out 'CARGO WAS CALLED'
  $out = Invoke-Entry (Join-Path $SB 'platform/windows/run-windows.ps1') '--build-only'
  $rc = $RC
  assert_status 'run-windows.ps1：只打包不启动时退出码 1' 1 $rc
  assert_contains '请用户先关掉浏览器' $out '先关掉所有浏览器窗口'
  assert_absent '只打包时也没有去构建' $out 'CARGO WAS CALLED'
  $out = Invoke-Entry $DIST 'release'
  $rc = $RC
  assert_status 'make-dist.ps1：浏览器还开着时退出码 1' 1 $rc
  assert_contains 'make-dist.ps1 说明原因' $out '浏览器还开着'
  assert_absent 'make-dist.ps1 没有构建' $out 'CARGO WAS CALLED'
}
finally {
  $env:PATH = $SavedPath
  if (Test-Path -LiteralPath $FAKE) { Remove-Item -LiteralPath $FAKE -Recurse -Force -ErrorAction SilentlyContinue }
}

Write-Host ''
Write-Host "通过 $PASS，失败 $FAIL"
if ($FAIL -eq 0) { exit 0 }
exit 1
