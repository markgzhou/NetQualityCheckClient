<#
.SYNOPSIS
    对真实域名做 netprobe 真机冒烟：text 模式逐目标断言 + ndjson 模式逐行契约断言。

.DESCRIPTION
    依赖本机网络，**不进 go test**。
    - exe 不存在时先调用 scripts\build-sidecar.ps1（& 调用，检查 $LASTEXITCODE）。
    - 目标原样传给 exe：不做 DNS 预解析、不拼 IP、不改系统代理。
    - 丢包不算失败：只要至少一个回包（bytes=… time=…）就算该目标通。

    退出码：
      0  全部目标 PASS
      1  任一目标 FAIL（或构建失败 / exe 缺失）

.EXAMPLE
    powershell -File scripts\smoke-ping.ps1
.EXAMPLE
    powershell -File scripts\smoke-ping.ps1 -Targets "weibo.cn" -Count 3
#>
[CmdletBinding()]
param(
    [string[]]$Targets = @("weibo.cn", "mi.cn", "360.cn"),
    [int]$Count = 4,
    [string]$Exe = ""                     # 空 = <repo>\core\netprobe\bin\netprobe.exe
)

$ErrorActionPreference = 'Continue'
$script:Failures = 0

$repoRoot = Split-Path -Parent $PSScriptRoot

function Report-Result([bool]$Ok, [string]$Target, [string]$Reason) {
    if ($Ok) {
        Write-Host "[PASS] $Target $Reason" -ForegroundColor Green
    } else {
        Write-Host "[FAIL] $Target $Reason" -ForegroundColor Red
        $script:Failures++
    }
}

function Format-Value($Value) {
    if ($null -eq $Value) { return 'null' }
    return [string]$Value
}

# JSON 数字判断：ConvertFrom-Json 在不同 PowerShell 版本下可能给出 int / long / double / decimal。
function Test-JsonNumber($Value) {
    if ($null -eq $Value) { return $false }
    return ($Value -is [int] -or $Value -is [long] -or $Value -is [double] -or
            $Value -is [single] -or $Value -is [decimal] -or $Value -is [System.Numerics.BigInteger])
}

# 运行 exe：stdout 按行返回，stderr 落临时文件（便于失败诊断），退出码原样带回。
function Invoke-Netprobe([string[]]$ExeArgs) {
    $errFile = [System.IO.Path]::GetTempFileName()
    try {
        $stdoutLines = @(& $Exe @ExeArgs 2>$errFile)
        $code = $LASTEXITCODE
        $stderrText = ''
        if (Test-Path -LiteralPath $errFile) {
            $stderrText = (Get-Content -LiteralPath $errFile -Raw -ErrorAction SilentlyContinue)
        }
        return [pscustomobject]@{
            ExitCode = $code
            Lines    = $stdoutLines
            StdErr   = $stderrText
        }
    } finally {
        Remove-Item -LiteralPath $errFile -Force -ErrorAction SilentlyContinue
    }
}

# ---- 1) 解析 exe；不存在则先构建 ---------------------------------------------------
if ([string]::IsNullOrWhiteSpace($Exe)) {
    $Exe = Join-Path $repoRoot 'core\netprobe\bin\netprobe.exe'
}

if (-not (Test-Path -LiteralPath $Exe -PathType Leaf)) {
    $buildScript = Join-Path $PSScriptRoot 'build-sidecar.ps1'
    Write-Host "[smoke] 未找到 exe（$Exe），先执行 $buildScript"
    if (-not (Test-Path -LiteralPath $buildScript -PathType Leaf)) {
        Write-Host '[FAIL] scripts/build-sidecar.ps1 不存在，无法自动构建' -ForegroundColor Red
        exit 1
    }
    & $buildScript
    if ($LASTEXITCODE -ne 0) {
        Write-Host "[FAIL] build-sidecar.ps1 退出码 $LASTEXITCODE，冒烟中止" -ForegroundColor Red
        exit 1
    }
    if (-not (Test-Path -LiteralPath $Exe -PathType Leaf)) {
        Write-Host "[FAIL] 构建后仍找不到 exe：$Exe" -ForegroundColor Red
        exit 1
    }
}

$Exe = (Resolve-Path -LiteralPath $Exe).Path
Write-Host "[smoke] exe     = $Exe"
Write-Host "[smoke] targets = $($Targets -join ', ')"
Write-Host "[smoke] count   = $Count"

# ---- 2) text 模式：逐目标断言 ------------------------------------------------------
$textTargets = @()
foreach ($target in $Targets) {
    if ([string]::IsNullOrWhiteSpace($target)) { continue }
    $textTargets += $target

    Write-Host ''
    Write-Host "===== text mode：$target（-n $Count -w 4000）====="
    $run = Invoke-Netprobe @('-n', "$Count", '-w', '4000', $target)
    $stdoutText = ($run.Lines -join "`n")

    Write-Host '--- raw stdout ---'
    if ($run.Lines.Count -eq 0) { Write-Host '(empty)' } else { $run.Lines | ForEach-Object { Write-Host $_ } }
    Write-Host '--- end raw stdout ---'
    if (-not [string]::IsNullOrWhiteSpace($run.StdErr)) {
        Write-Host "--- stderr ---"
        Write-Host $run.StdErr.Trim()
        Write-Host '--- end stderr ---'
    }

    $reasons = @()
    if ($run.ExitCode -ne 0) {
        $reasons += "退出码 $($run.ExitCode)（期望 0）"
    }
    if (-not $stdoutText.Contains("Pinging $target [")) {
        $reasons += "缺少 'Pinging $target ['"
    }
    if (-not $stdoutText.Contains("Sent = $Count")) {
        $reasons += "缺少 'Sent = $Count'"
    }

    # 亚毫秒回包按 tech-spec 3.1 写作 time<1ms，故 time 后接受 '=' 或 '<'（是卡面 time= 匹配的超集）。
    $replyLines = 0
    foreach ($line in $run.Lines) {
        if ($line -match '^Reply from .+: bytes=\d+ time[=<]') { $replyLines++ }
    }
    if ($replyLines -lt 1) {
        $reasons += '没有任何 bytes=… time(=|<)… 回包行（可能 100% 丢包）'
    }

    if ($reasons.Count -eq 0) {
        Report-Result $true $target "text ok（回包 $replyLines 行）"
    } else {
        Report-Result $false $target ($reasons -join '; ')
    }
}

# ---- 3) ndjson 模式：对第一个目标铺开逐行契约断言 ---------------------------------
$ndjsonTarget = $null
if ($textTargets.Count -gt 0) { $ndjsonTarget = $textTargets[0] }

if ([string]::IsNullOrWhiteSpace($ndjsonTarget)) {
    Report-Result $false '(ndjson)' '没有可用目标，无法跑 ndjson 模式'
} else {
    Write-Host ''
    Write-Host "===== ndjson mode：$ndjsonTarget（--format ndjson -n 2 -w 2000）====="
    $run = Invoke-Netprobe @('--format', 'ndjson', '-n', '2', '-w', '2000', $ndjsonTarget)

    Write-Host '--- raw stdout ---'
    if ($run.Lines.Count -eq 0) { Write-Host '(empty)' } else { $run.Lines | ForEach-Object { Write-Host $_ } }
    Write-Host '--- end raw stdout ---'
    if (-not [string]::IsNullOrWhiteSpace($run.StdErr)) {
        Write-Host '--- stderr ---'
        Write-Host $run.StdErr.Trim()
        Write-Host '--- end stderr ---'
    }

    $reasons = @()
    if ($run.ExitCode -ne 0) {
        $reasons += "退出码 $($run.ExitCode)（期望 0）"
    }

    $lines = @($run.Lines | Where-Object { -not [string]::IsNullOrWhiteSpace($_) })
    $expectedTickKeys = @('type', 'run_id', 'timestamp', 'target', 'protocol', 'status', 'rtt_ms', 'ttl')
    $parsed = New-Object System.Collections.ArrayList

    for ($i = 0; $i -lt $lines.Count; $i++) {
        $raw = [string]$lines[$i]
        $lineNo = $i + 1
        $obj = $null
        try {
            $obj = $raw | ConvertFrom-Json -ErrorAction Stop
        } catch {
            Write-Host "[smoke][FAIL] 第 $lineNo 行不是合法 JSON：$raw" -ForegroundColor Red
            $reasons += "第 $lineNo 行不是合法 JSON：$raw"
            continue
        }
        [void]$parsed.Add([pscustomobject]@{ LineNo = $lineNo; Raw = $raw; Obj = $obj })

        $type = [string]$obj.type
        if ($type -ne 'tick' -and $type -ne 'summary') {
            $reasons += "第 $lineNo 行 type='$type' 不在 tick/summary 内"
        }
    }

    if ($parsed.Count -eq 0) {
        $reasons += '没有任何可解析的 ndjson 行'
    }

    foreach ($item in $parsed) {
        $obj = $item.Obj
        if ([string]$obj.type -ne 'tick') { continue }

        # 键集合：必含 8 个键；schema_version 是 schema 允许的可选键，其余多余键一律 FAIL。
        $names = @($obj.PSObject.Properties.Name)
        $missing = @($expectedTickKeys | Where-Object { $names -notcontains $_ })
        $extra = @($names | Where-Object { $expectedTickKeys -notcontains $_ -and $_ -ne 'schema_version' })
        if ($missing.Count -gt 0) {
            $reasons += "第 $($item.LineNo) 行 tick 缺键：$($missing -join ',')"
        }
        if ($extra.Count -gt 0) {
            $reasons += "第 $($item.LineNo) 行 tick 多出未定义键：$($extra -join ',')"
        }

        $status = [string]$obj.status
        if ($status -eq 'ok') {
            if (-not (Test-JsonNumber $obj.rtt_ms)) {
                $reasons += "第 $($item.LineNo) 行 status=ok 但 rtt_ms 不是数字（实际 $(Format-Value $obj.rtt_ms)）"
            } elseif ($obj.rtt_ms -lt 0) {
                $reasons += "第 $($item.LineNo) 行 status=ok 但 rtt_ms 为负（$(Format-Value $obj.rtt_ms)）"
            }
            if (-not ((Test-JsonNumber $obj.ttl) -or ($null -eq $obj.ttl))) {
                $reasons += "第 $($item.LineNo) 行 status=ok 但 ttl 既非数字也非 null（$(Format-Value $obj.ttl)）"
            }
        } else {
            # status ≠ ok 时 rtt_ms 必须为 null；用 0 填充同样算 FAIL。
            if (-not ($null -eq $obj.rtt_ms)) {
                $reasons += "第 $($item.LineNo) 行 status=$status 但 rtt_ms 不是 null（实际 $(Format-Value $obj.rtt_ms)）"
            }
        }
    }

    if ($parsed.Count -gt 0) {
        $last = $parsed[$parsed.Count - 1]
        if ([string]$last.Obj.type -ne 'summary') {
            $reasons += "最后一行（第 $($last.LineNo) 行）不是 summary，实际 type='$([string]$last.Obj.type)'"
        } else {
            # 反向验证锚点：把下面的 2 改成 3，脚本必须 FAIL 且 exit 1。
            $expectSamplesSent = 2
            $sent = $last.Obj.samples_sent
            if (-not (Test-JsonNumber $sent)) {
                $reasons += "summary.samples_sent 不是数字（实际 $(Format-Value $sent)）"
            } elseif ($sent -ne $expectSamplesSent) {
                $reasons += "summary.samples_sent=$(Format-Value $sent)，期望 $expectSamplesSent"
            }
        }
    }

    if ($reasons.Count -eq 0) {
        Report-Result $true $ndjsonTarget "ndjson ok（tick 键集合/status↔rtt_ms 一致、末行 summary samples_sent=2）"
    } else {
        Report-Result $false "$ndjsonTarget (ndjson)" ($reasons -join '; ')
    }
}

# ---- 4) 汇总 --------------------------------------------------------------------
Write-Host ''
if ($script:Failures -eq 0) {
    Write-Host '[smoke] 全部通过' -ForegroundColor Green
    exit 0
}

Write-Host "[smoke] 失败 $($script:Failures) 项" -ForegroundColor Red
exit 1
