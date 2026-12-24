<#
.SYNOPSIS
    三平台五目标交叉编译门禁：windows/amd64、linux/amd64、linux/arm64、darwin/amd64、darwin/arm64
    逐个执行 go build 与 go vet，逐目标打印 [PASS]/[FAIL]。

.DESCRIPTION
    以脚本自身位置推算仓库根（<repo> = 本脚本所在 scripts 目录的父目录），不写死绝对路径。
    不改 GOPROXY、不执行 go env -w；进入前保存 GOOS/GOARCH/CGO_ENABLED，跑完在 finally 里还原。
    这是门禁脚本：目标失败只打印 [FAIL] 并继续，不抛异常。

    退出码：
      0  五目标全部 build（+vet）通过
      1  任一目标 build 或 vet 失败

.PARAMETER OutputDir
    交叉产物输出目录，默认 $env:TEMP\nqc-cross。

.PARAMETER SkipVet
    跳过 go vet，只做 go build。

.EXAMPLE
    powershell -NoProfile -File scripts\check-cross.ps1
#>
[CmdletBinding()]
param(
    [string]$OutputDir = "",
    [switch]$SkipVet
)

$ErrorActionPreference = 'Continue'

# ---- 1) 路径推导：仓库根 = scripts 目录的父目录 --------------------------------------
$repoRoot  = Split-Path -Parent $PSScriptRoot
$moduleDir = Join-Path $repoRoot 'core\netprobe'

if (-not (Test-Path -LiteralPath $moduleDir -PathType Container)) {
    Write-Host "[cross] Go 模块目录不存在：$moduleDir"
    exit 1
}

$goCmd = Get-Command go -CommandType Application -ErrorAction SilentlyContinue
if (-not $goCmd) {
    Write-Host "[cross] PATH 中找不到 go，请先安装 Go 并加入 PATH"
    exit 1
}

if ([string]::IsNullOrWhiteSpace($OutputDir)) {
    $outDir = Join-Path $env:TEMP 'nqc-cross'
} else {
    $outDir = $OutputDir
}
if (-not (Test-Path -LiteralPath $outDir -PathType Container)) {
    New-Item -ItemType Directory -Path $outDir -Force | Out-Null
}

# ---- 2) 保存进入前的跨平台环境变量，跑完还原 ----------------------------------------
$savedGOOS   = $env:GOOS
$savedGOARCH = $env:GOARCH
$savedCGO    = $env:CGO_ENABLED

# 目标矩阵（顺序固定，PM 验收按此顺序复跑）。
$targets = @(
    @{ GOOS = 'windows'; GOARCH = 'amd64' },
    @{ GOOS = 'linux';   GOARCH = 'amd64' },
    @{ GOOS = 'linux';   GOARCH = 'arm64' },
    @{ GOOS = 'darwin';  GOARCH = 'amd64' },
    @{ GOOS = 'darwin';  GOARCH = 'arm64' }
)

$passed = 0
$failed = 0

# firstNonEmptyLine 从多行命令输出里取第一条真正的诊断行，作为 [FAIL] 的错误摘要。
# PS 5.1 会把原生命令 stderr 包成 ErrorRecord，串里混入包头（# <pkg>）、位置行（At ...）、
# 波浪线与 CategoryInfo / FullyQualifiedErrorId 噪声；这里跳过这些行并去掉
# go.exe : / vet.exe: 前缀，优先选编译器/vet 诊断行（file:line:col: message 或 undefined:）。
function firstNonEmptyLine([string]$text) {
    $fallback = ''
    $diagnostic = ''
    foreach ($line in ($text -split "`r?`n")) {
        if ([string]::IsNullOrWhiteSpace($line)) { continue }
        $clean = $line.Trim()
        $clean = $clean -replace '^(go|vet)\.exe\s*:\s*', ''
        if ($fallback -eq '') { $fallback = $clean }
        if ($clean -match '^#') { continue }
        if ($clean -match '^At\s') { continue }
        if ($clean -match '^[+~]') { continue }
        if ($clean -match '^(CategoryInfo|FullyQualifiedErrorId)') { continue }
        if ($clean -match '\.go:\d+:\d+:' -or $clean -match 'undefined:') {
            $diagnostic = $clean
            break
        }
    }
    if ($diagnostic -ne '') { return $diagnostic }
    return $fallback
}

try {
    Push-Location -LiteralPath $moduleDir

    foreach ($target in $targets) {
        $goos   = $target.GOOS
        $goarch = $target.GOARCH
        $label  = "$goos/$goarch"

        $env:GOOS = $goos
        $env:GOARCH = $goarch
        $env:CGO_ENABLED = '0'

        # 一个目标只计一次通过/失败：build 与 vet 全过才算通过。
        $targetOK = $true

        # ---- build ----
        $exeSuffix = ''
        if ($goos -eq 'windows') {
            $exeSuffix = '.exe'
        }
        $outFile = Join-Path $outDir ("netprobe-{0}-{1}{2}" -f $goos, $goarch, $exeSuffix)

        $buildArgs = @('build', '-trimpath', '-ldflags=-s -w', '-o', $outFile, './cmd/netprobe')
        $buildOutput = & $goCmd.Source @buildArgs 2>&1 | Out-String
        $buildCode = $LASTEXITCODE

        if ($buildCode -ne 0) {
            Write-Host "[FAIL] $label build：$(firstNonEmptyLine $buildOutput)"
            $targetOK = $false
        } else {
            $size = 0
            if (Test-Path -LiteralPath $outFile -PathType Leaf) {
                $size = (Get-Item -LiteralPath $outFile).Length
            }
            Write-Host "[PASS] $label build $size B"
        }

        # ---- vet ----
        if ($SkipVet) {
            if ($targetOK) { $passed++ } else { $failed++ }
            continue
        }

        $vetOutput = & $goCmd.Source vet ./... 2>&1 | Out-String
        $vetCode = $LASTEXITCODE

        if ($vetCode -ne 0) {
            Write-Host "[FAIL] $label vet：$(firstNonEmptyLine $vetOutput)"
            $targetOK = $false
        } else {
            Write-Host "[PASS] $label vet"
        }

        if ($targetOK) { $passed++ } else { $failed++ }
    }
} finally {
    Pop-Location
    # 还原进入前的值；进入前未设置过的变量还原为 $null（不残留本次脚本的跨平台值）。
    $env:GOOS = $savedGOOS
    $env:GOARCH = $savedGOARCH
    $env:CGO_ENABLED = $savedCGO
}

Write-Host "[cross] 通过 $passed/5"
if ($failed -gt 0) {
    exit 1
}
exit 0
