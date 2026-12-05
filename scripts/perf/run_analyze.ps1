# run_analyze.ps1 — 跑权威判读，并处理中文输出乱码
# 用法:
#   powershell -ExecutionPolicy Bypass -File .\scripts\perf\run_analyze.ps1
#   powershell -ExecutionPolicy Bypass -File .\scripts\perf\run_analyze.ps1 -Dir .\evidence\M0
#
# 为什么需要这层包装：
#   analyze.py 输出 UTF-8 中文，Windows PowerShell 默认按 GBK 解释管道输出，
#   结果是一屏乱码（实测过）。判读结果看不懂等于没判读，所以把编码固定在这一层。

param(
    [string]$Dir = "",
    [string]$Csv = "",
    [string]$Env = ""
)

$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
if ([string]::IsNullOrWhiteSpace($Dir)) { $Dir = Join-Path $repo 'evidence\M0' }

# 编码固定：输出与输入都按 UTF-8，避免中文变乱码
try { [Console]::OutputEncoding = New-Object System.Text.UTF8Encoding($false) } catch { }
$OutputEncoding = New-Object System.Text.UTF8Encoding($false)
$env:PYTHONIOENCODING = 'utf-8'

if ([string]::IsNullOrWhiteSpace($Csv)) {
    $c = Get-ChildItem -Path $Dir -Filter 'm0-baseline-*.csv' -ErrorAction SilentlyContinue |
         Sort-Object LastWriteTime -Descending | Select-Object -First 1
    if (-not $c) { throw "在 $Dir 下找不到 m0-baseline-*.csv。先跑 run_m0.ps1。" }
    $Csv = $c.FullName
}
if ([string]::IsNullOrWhiteSpace($Env)) { $Env = Join-Path $Dir 'env.json' }
if (-not (Test-Path $Env)) { throw "找不到 env.json：$Env（它缺席时 analyze.py 会拒出结论）" }

Write-Host "raw = $Csv"
Write-Host "env = $Env"
Write-Host ""

python (Join-Path $repo 'scripts\perf\analyze.py') --raw $Csv --env $Env 2>&1 | ForEach-Object { Write-Host $_ }
