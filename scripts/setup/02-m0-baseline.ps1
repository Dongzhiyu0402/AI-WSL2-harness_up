# 02-m0-baseline.ps1 — M0 性能基线（三路径对照）
# 用法: powershell -ExecutionPolicy Bypass -File scripts/setup/02-m0-baseline.ps1 [-N 200]
#
# 为什么要有这一步：
#   项目核心假设是「Windows 上工具调用慢，主因在执行与文件通道」。
#   如果慢的主因其实是 Harness 每次多包一层 pwsh -NoLogo -NoProfile，
#   那这个项目应该缩成一行配置，而不是上 Linux 后端。这个脚本就是为了判这件事。
#
# 四条臂：
#   A_wrap   Harness 现状：包装器 → 再调工具（-NoLogo -NoProfile 那一层）
#   B_direct 直连 CreateProcess 调同一个工具（对照组）
#   C_wsl    直接 wsl.exe -d <distro> -- bash -lc（WSL 净开销，后端要付的底价）
#   D_backend 常驻后端（尚未实现，标 SKIPPED；这是 M1 之后才能测的臂）
#
# 每条臂只动一个变量。别把 A 和 C 的差当"WSL 的收益"——那不是收益，是成本。

param(
    [string]$Distro = "Ubuntu-24.04",
    [int]$N = 50,
    [int]$Warm = 5
)

$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$out  = Join-Path $repo 'evidence'
New-Item -ItemType Directory -Force -Path $out | Out-Null

function Percentile($arr, $p) {
    if ($arr.Count -eq 0) { return $null }
    $s = $arr | Sort-Object
    $idx = [int][Math]::Round(($p / 100) * ($s.Count - 1))
    return [Math]::Round($s[$idx], 1)
}

function Measure-Arm {
    param([string]$Name, [string]$File, [string]$ArgStr, [int]$Count, [int]$WarmCount)

    if (-not (Test-Path $File)) { return [pscustomobject]@{ Arm=$Name; Status="MISSING"; N=0 } }

    $times = New-Object System.Collections.Generic.List[double]
    $fails = 0
    for ($i = 0; $i -lt ($Count + $WarmCount); $i++) {
        $psi = New-Object System.Diagnostics.ProcessStartInfo
        $psi.FileName = $File
        $psi.Arguments = $ArgStr
        $psi.UseShellExecute = $false
        $psi.RedirectStandardOutput = $true
        $psi.RedirectStandardError = $true
        $psi.CreateNoWindow = $true

        $sw = [System.Diagnostics.Stopwatch]::StartNew()
        try {
            $p = [System.Diagnostics.Process]::Start($psi)
            $null = $p.StandardOutput.ReadToEnd()
            $null = $p.StandardError.ReadToEnd()
            $p.WaitForExit()
            $sw.Stop()
            if ($i -ge $WarmCount) { $times.Add($sw.Elapsed.TotalMilliseconds) }
            if ($p.ExitCode -ne 0) { $fails++ }
        } catch {
            $sw.Stop(); $fails++
            if ($i -ge $WarmCount) { $times.Add($sw.Elapsed.TotalMilliseconds) }
        }
    }

    return [pscustomobject]@{
        Arm    = $Name
        Status = "OK"
        N      = $times.Count
        Fails  = $fails
        P50    = (Percentile $times 50)
        P90    = (Percentile $times 90)
        P95    = (Percentile $times 95)
        P99    = (Percentile $times 99)
        Min    = [Math]::Round(($times | Measure-Object -Minimum).Minimum, 1)
        Max    = [Math]::Round(($times | Measure-Object -Maximum).Maximum, 1)
        _times = $times
    }
}

# ---- 定位包装器：优先 pwsh(7)，退回 Windows PowerShell ----
$pwshPath = (Get-Command pwsh -ErrorAction SilentlyContinue).Source
if (-not $pwshPath) {
    $pwshPath = Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\powershell.exe'
    Write-Host "[NOTE] 未找到 pwsh 7，用 Windows PowerShell 5.1 作包装器（结论不外推）" -ForegroundColor Yellow
}
$cmdPath  = Join-Path $env:SystemRoot 'System32\cmd.exe'
$wslPath  = Join-Path $env:SystemRoot 'System32\wsl.exe'

Write-Host "样本数 N=$N（预热 $Warm） 发行版=$Distro" -ForegroundColor Cyan
Write-Host "跑三条臂，约需 $([Math]::Ceiling($N * 0.3)) 秒到 $([Math]::Ceiling($N * 3)) 秒..." -ForegroundColor DarkGray

$results = @()

Write-Host "  A_wrap   ..." -NoNewline
$results += Measure-Arm -Name "A_wrap" -File $pwshPath `
    -ArgStr '-NoLogo -NoProfile -Command "cmd.exe /c exit 0"' -Count $N -WarmCount $Warm
Write-Host " done"

Write-Host "  B_direct ..." -NoNewline
$results += Measure-Arm -Name "B_direct" -File $cmdPath -ArgStr '/c exit 0' -Count $N -WarmCount $Warm
Write-Host " done"

Write-Host "  C_wsl    ..." -NoNewline
$results += Measure-Arm -Name "C_wsl" -File $wslPath -ArgStr "-d $Distro -- bash -lc `"exit 0`"" -Count $N -WarmCount $Warm
Write-Host " done"

$results += [pscustomobject]@{ Arm="D_backend"; Status="SKIPPED"; N=0; Fails=0; P50=$null; P90=$null; P95=$null; P99=$null; Min=$null; Max=$null; _times=@() }

# ---- 落盘 CSV ----
$ts = Get-Date -Format 'yyyyMMdd-HHmmss'
$csv = Join-Path $out "m0-baseline-$ts.csv"
$rows = @()
foreach ($r in $results) {
    $i = 0
    foreach ($t in $r._times) { $rows += [pscustomobject]@{ arm=$r.Arm; trial=$i; ms=[Math]::Round($t,1) }; $i++ }
}
$rows | Export-Csv -LiteralPath $csv -NoTypeInformation -Encoding UTF8

# ---- 摘要 ----
$sum = $results | Select-Object Arm, Status, N, Fails, P50, P90, P95, P99, Min, Max
$sum | Format-Table -AutoSize | Out-String | Write-Host

$summary = [ordered]@{
    generated_at = (Get-Date).ToString('o')
    distro       = $Distro
    n            = $N
    warmup       = $Warm
    wrapper      = $pwshPath
    arms         = $sum
    raw_csv      = $csv
}
($summary | ConvertTo-Json -Depth 4) | Set-Content -LiteralPath (Join-Path $out 'm0-baseline-summary.json') -Encoding UTF8

# ---- 判定（判据参数，非测量结果；改动必须进 DECISIONS）----
$a = ($results | Where-Object Arm -eq 'A_wrap')
$b = ($results | Where-Object Arm -eq 'B_direct')
$c = ($results | Where-Object Arm -eq 'C_wsl')

Write-Host "===== 判读 =====" -ForegroundColor Cyan
if ($a.Status -eq 'OK' -and $b.Status -eq 'OK') {
    $dWrap = [Math]::Round($a.P50 - $b.P50, 1)
    Write-Host ("包装层开销 Δwrap = A_p50 - B_p50 = {0} ms" -f $dWrap)
    if ($dWrap -ge 1500) {
        Write-Host "  → 包装层是主要开销的来源。**优先做「去掉一层包装」这一行改动**，不要先上 Linux 后端。" -ForegroundColor Yellow
    } elseif ($dWrap -ge 300) {
        Write-Host "  → 包装层有开销但不足以单独解释严重卡顿（300–1500ms 区间）。需要继续看文件通道与会话占比。" -ForegroundColor Yellow
    } else {
        Write-Host "  → 包装层不是主因（<300ms）。可以把注意力放到 WSL 净开销与文件通道上。" -ForegroundColor Green
    }
}
if ($c.Status -eq 'OK' -and $b.Status -eq 'OK') {
    $dNet = [Math]::Round($c.P50 - $b.P50, 1)
    Write-Host ("WSL 净开销 Δnet = C_p50 - B_p50 = {0} ms（这是后端每次新建连接要付的底价）" -f $dNet)
    if ($dNet -ge 300) {
        Write-Host "  → 每次新建连接都要付这笔钱：常驻后端必须避免每次调用重开 wsl.exe。" -ForegroundColor Yellow
    }
}

Write-Host ""
if ($N -lt 200) {
    Write-Host "注意：样本 N=$N < 200，本次结果不得对外引用 p95；要正式结论请跑 -N 200。" -ForegroundColor Yellow
}
Write-Host "还差两件事 M0 才能出结论（本脚本测不到）：" -ForegroundColor Yellow
Write-Host "  1) 工具调用耗时占端到端会话时长的比例（<30% 则本项目应缩为路由+沙箱或停止）"
Write-Host "  2) D 臂（常驻后端）—— 要等 M1 才有"
Write-Host ""
Write-Host "证据: $csv"
Write-Host "下一步: 把 CSV 交给 scripts/perf/analyze.py 复核，或直接引用上面的判读。"
