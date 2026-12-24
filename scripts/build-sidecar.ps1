<#
.SYNOPSIS
    构建 netprobe sidecar（Windows exe），并对 <exe> -h 做冒烟断言。

.DESCRIPTION
    以脚本自身位置推算仓库根（<repo> = 本脚本所在 scripts 目录的父目录），不写死任何绝对路径。
    只做构建与 -h 冒烟：不改用户全局 Go 配置（不改 GOPROXY、不执行 go env -w）、不碰系统代理。

    退出码：
      0  构建成功，且 <exe> -h 退出码为 0
      1  任一步失败（go 不存在 / 目录缺失 / 构建失败 / 产物缺失 / -h 退出码非 0）

.EXAMPLE
    powershell -File scripts\build-sidecar.ps1
#>
[CmdletBinding()]
param(
    [string]$Configuration = "release",   # 仅用于打印，MVP 不打 debug 符号差异
    [string]$OutputDir = ""               # 空 = <repo>\core\netprobe\bin
)

$ErrorActionPreference = 'Continue'

function Write-Step([string]$Message) { Write-Host "[build] $Message" }
function Write-Fail([string]$Message) { Write-Host "[build][FAIL] $Message" -ForegroundColor Red }

# ---- 1) 路径推导：仓库根 = scripts 目录的父目录 ----------------------------------------
$repoRoot  = Split-Path -Parent $PSScriptRoot
$moduleDir = Join-Path $repoRoot 'core\netprobe'
$cmdDir    = Join-Path $moduleDir 'cmd\netprobe'

if ([string]::IsNullOrWhiteSpace($OutputDir)) {
    $outDir = Join-Path $moduleDir 'bin'
} else {
    $outDir = $OutputDir
}
$exePath = Join-Path $outDir 'netprobe.exe'

Write-Step "repo     = $repoRoot"
Write-Step "module   = $moduleDir"
Write-Step "config   = $Configuration（MVP 不区分 debug/release 符号）"
Write-Step "output   = $exePath"

if (-not (Test-Path -LiteralPath $moduleDir -PathType Container)) {
    Write-Fail "Go 模块目录不存在：$moduleDir"
    exit 1
}
if (-not (Test-Path -LiteralPath $cmdDir -PathType Container)) {
    Write-Fail "入口目录不存在：$cmdDir（cmd/netprobe 尚未合入本工作副本）"
    exit 1
}

# ---- 2) Go 工具链 ----------------------------------------------------------------
$goCmd = Get-Command go -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
if (-not $goCmd) {
    Write-Fail "PATH 中找不到 go，请先安装 Go 并加入 PATH"
    exit 1
}
Write-Step "go       = $($goCmd.Source)"

# GOPROXY 为空只提示，不改用户全局配置（任务卡硬要求）。
if ([string]::IsNullOrWhiteSpace($env:GOPROXY)) {
    Write-Step "提示：`$env:GOPROXY 为空。若 proxy.golang.org 不可达，可在当前会话临时执行 `$env:GOPROXY='https://goproxy.cn,direct'（脚本不代改全局配置）。"
}

if (-not (Test-Path -LiteralPath $outDir -PathType Container)) {
    New-Item -ItemType Directory -Path $outDir -Force | Out-Null
}

# ---- 3) 构建 --------------------------------------------------------------------
# '-ldflags=-s -w' 作为单个参数元素传递，避免不同 PowerShell 版本对嵌入引号的转义差异。
$buildArgs = @('build', '-trimpath', '-ldflags=-s -w', '-o', $exePath, '.\cmd\netprobe')
Write-Step ('go ' + ($buildArgs -join ' '))

Push-Location -LiteralPath $moduleDir
try {
    & $goCmd.Source @buildArgs
    $buildCode = $LASTEXITCODE
} finally {
    Pop-Location
}

if ($buildCode -ne 0) {
    Write-Fail "go build 失败，退出码 $buildCode"
    exit 1
}

if (-not (Test-Path -LiteralPath $exePath -PathType Leaf)) {
    Write-Fail "构建返回 0 但未生成产物：$exePath"
    exit 1
}

$exeItem = Get-Item -LiteralPath $exePath
if ($exeItem.Length -le 0) {
    Write-Fail "产物为 0 字节：$($exeItem.FullName)"
    exit 1
}

Write-Step "exe      = $($exeItem.FullName)"
Write-Step "bytes    = $($exeItem.Length)"

# ---- 4) -h 冒烟：断言退出码 0 ------------------------------------------------------
$helpOutput = & $exePath -h 2>&1 | Out-String
$helpCode = $LASTEXITCODE
Write-Step "-h exit  = $helpCode"

if ($helpCode -ne 0) {
    Write-Host '--- -h output (raw) ---'
    Write-Host $helpOutput
    Write-Host '--- end -h output ---'
    Write-Fail "<exe> -h 退出码 $helpCode，期望 0"
    exit 1
}

Write-Step '构建与 -h 冒烟通过'
exit 0
