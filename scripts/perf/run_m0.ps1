# run_m0.ps1 — M0 性能基线正式脚本（产物齐全版）
# 用法:
#   pwsh -NoProfile -File .\scripts\perf\run_m0.ps1 -Distro Ubuntu-24.04 -Out .\evidence\M0
#   powershell -ExecutionPolicy Bypass -File .\scripts\perf\run_m0.ps1 -N 200
#
# 产物四件（少一件 M0 判据不成立，D10 不许下结论）：
#   env.json      环境快照 12 项（含 distro/kernel/bwrap/userns/newuidmap）
#   raw.jsonl     逐次原始测量（arm × workload × trial）
#   summary.json  每组合分位数 + 判读
#   host.txt      主机信息（CPU/内存/OS/PS 版本）
#
# 三条臂（每次只动一个变量）：
#   A_wrap   包装器 → 再调工具（Harness 现状：-NoLogo -NoProfile 那一层）
#   B_direct 直连 CreateProcess（对照）
#   C_wsl    wsl.exe -d <distro> -- bash -lc（Linux 路径底价）
#   D_backend 常驻后端 —— 尚未实现，summary 里固定标 SKIPPED
#
# 三个工作量：
#   L1 空载荷（纯进程创建开销）
#   L2 读 4KiB 文件并回字节数
#   L3 写 4KiB 文件
#
# 诚实声明：L2/L3 在 A/B 臂操作 Windows 临时目录、在 C 臂操作发行版 /tmp，
# 两边不是同一块盘。这不是缺陷而是被测对象的固有差异；D 臂上线后才做同位对照。

param(
    [string]$Distro = "Ubuntu-24.04",
    [string]$Out = "",
    [int]$N = 200,
    [int]$Warm = 5
)

$ErrorActionPreference = 'Stop'

$repo = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
if ([string]::IsNullOrWhiteSpace($Out)) { $Out = Join-Path $repo 'evidence\M0' }
New-Item -ItemType Directory -Force -Path $Out | Out-Null

$rawPath     = Join-Path $Out 'raw.jsonl'
$summaryPath = Join-Path $Out 'summary.json'
$envPath     = Join-Path $Out 'env.json'
$hostPath    = Join-Path $Out 'host.txt'

if (Test-Path $rawPath) { Remove-Item $rawPath -Force }
$raw = New-Object System.IO.StreamWriter($rawPath, $false, [System.Text.UTF8Encoding]::new($false))

# ---------- host.txt ----------
$pwshVer = if (Get-Command pwsh -ErrorAction SilentlyContinue) { (Get-Command pwsh).Source } else { "powershell.exe (5.1)" }
$cpu = (Get-CimInstance Win32_Processor | Select-Object -First 1).Name
$memGB = [Math]::Round((Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory / 1GB, 1)
@(
    "generated_at = $(Get-Date -Format o)"
    "os           = $([System.Environment]::OSVersion.VersionString)"
    "cpu          = $cpu"
    "mem_gb       = $memGB"
    "wrapper      = $pwshVer"
    "ps_version   = $($PSVersionTable.PSVersion)"
    "distro       = $Distro"
    "n_per_cell   = $N"
    "warmup       = $Warm"
) | Set-Content -LiteralPath $hostPath -Encoding UTF8

# ---------- env.json ----------
if (Test-Path $envPath) {
    Write-Host "[env] 复用已有 env.json（来自 00-probe.ps1）" -ForegroundColor DarkGray
} else {
    Write-Host "[env] 未找到 env.json，先跑一次最小探测" -ForegroundColor Yellow
    $probe = @'
echo "distro_id=$(. /etc/os-release 2>/dev/null; echo $ID)"
echo "distro_version=$(. /etc/os-release 2>/dev/null; echo $VERSION_ID)"
echo "kernel=$(uname -r)"
echo "arch=$(uname -m)"
echo "bwrap_path=$(command -v bwrap 2>/dev/null || echo NONE)"
echo "bwrap_version=$(bwrap --version 2>/dev/null || echo NA)"
echo "newuidmap_present=$([ -x /usr/bin/newuidmap ] && echo 1 || echo 0)"
echo "bwrap_setuid=$(stat -c %a /usr/bin/bwrap 2>/dev/null || echo NA)"
echo "userns_clone=$(cat /proc/sys/kernel/unprivileged_userns_clone 2>/dev/null || echo NA)"
echo "userns_max=$(cat /proc/sys/user/max_user_namespaces 2>/dev/null || echo NA)"
echo "apparmor_restrict_userns=$(cat /proc/sys/kernel/apparmor_restrict_unprivileged_userns 2>/dev/null || echo NA)"
echo "wsl_interop_var=${WSL_INTEROP:-NONE}"
'@
    $e = [ordered]@{
        generated_at = (Get-Date).ToString('o')
        host_os      = [System.Environment]::OSVersion.VersionString
        ps_version   = $PSVersionTable.PSVersion.ToString()
        source       = "inline-minimal"
    }
    ($probe | & wsl.exe -d $Distro -- bash -l -s 2>&1) | ForEach-Object {
        if ([string]$_ -match '^(?<k>[a-z0-9_]+)=(?<v>.*)$') { $e[$Matches['k']] = $Matches['v'] }
    }
    ($e | ConvertTo-Json -Depth 4) | Set-Content -LiteralPath $envPath -Encoding UTF8
}

# ---------- 准备工作量夹具 ----------
$winDir = Join-Path $env:TEMP 'wbm0'
New-Item -ItemType Directory -Force -Path $winDir | Out-Null
$winFile = Join-Path $winDir 'payload.bin'
[System.IO.File]::WriteAllBytes($winFile, (New-Object byte[] 4096))
$winOut = Join-Path $winDir 'out.bin'

& wsl.exe -d $Distro -- bash -lc "head -c 4096 /dev/zero > /tmp/wbm0_in.bin; : > /tmp/wbm0_out.bin" 2>&1 | Out-Null

# ---------- 三臂的定义：每个 workload 一组 (file, argStr) ----------
$pwshPath = if (Get-Command pwsh -ErrorAction SilentlyContinue) { (Get-Command pwsh).Source } else { Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\powershell.exe' }
$cmdPath  = Join-Path $env:SystemRoot 'System32\cmd.exe'
$wslPath  = Join-Path $env:SystemRoot 'System32\wsl.exe'

function Get-Arms {
    param([string]$Workload)
    switch ($Workload) {
        'L1' {
            return @(
                @{ Arm='A_wrap';   File=$pwshPath; Args='-NoLogo -NoProfile -Command "cmd.exe /c exit 0"' }
                @{ Arm='B_direct'; File=$cmdPath;  Args='/c exit 0' }
                @{ Arm='C_wsl';    File=$wslPath;  Args="-d $Distro -- bash -lc `"exit 0`"" }
            )
        }
        'L2' {
            return @(
                @{ Arm='A_wrap';   File=$pwshPath; Args="-NoLogo -NoProfile -Command `"cmd.exe /c `"for %f in (`"$winFile`") do @echo %~zf`"`"" }
                @{ Arm='B_direct'; File=$cmdPath;  Args="/c `"for %f in (`"$winFile`") do @echo %~zf`"" }
                @{ Arm='C_wsl';    File=$wslPath;  Args="-d $Distro -- bash -lc `"wc -c < /tmp/wbm0_in.bin`"" }
            )
        }
        'L3' {
            return @(
                @{ Arm='A_wrap';   File=$pwshPath; Args="-NoLogo -NoProfile -Command `"cmd.exe /c echo x> `"$winOut`"`"" }
                @{ Arm='B_direct'; File=$cmdPath;  Args="/c echo x> `"$winOut`"" }
                @{ Arm='C_wsl';    File=$wslPath;  Args="-d $Distro -- bash -lc `"printf x > /tmp/wbm0_out.bin`"" }
            )
        }
    }
}

function Percentile($arr, $p) {
    if (-not $arr -or $arr.Count -eq 0) { return $null }
    $s = $arr | Sort-Object
    $idx = [int][Math]::Round(($p / 100) * ($s.Count - 1))
    return [Math]::Round($s[$idx], 1)
}

function Invoke-Cell {
    param([string]$Workload, [hashtable]$Arm, [int]$Count, [int]$WarmCount)
    $times = New-Object System.Collections.Generic.List[double]
    $fail = 0
    for ($i = 0; $i -lt ($Count + $WarmCount); $i++) {
        $psi = New-Object System.Diagnostics.ProcessStartInfo
        $psi.FileName = $Arm.File
        $psi.Arguments = $Arm.Args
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
            if ($p.ExitCode -ne 0) { $fail++ }
        } catch { $sw.Stop(); $fail++ }
        if ($i -ge $WarmCount) {
            $ms = [Math]::Round($sw.Elapsed.TotalMilliseconds, 1)
            $times.Add($ms)
            $line = '{"workload":"' + $Workload + '","arm":"' + $Arm.Arm + '","trial":' + ($i - $WarmCount) + ',"ms":' + $ms + '}'
            $raw.WriteLine($line)
        }
    }
    return [pscustomobject]@{
        workload = $Workload; arm = $Arm.Arm; n = $times.Count; fails = $fail
        p50 = (Percentile $times 50); p90 = (Percentile $times 90)
        p95 = (Percentile $times 95); p99 = (Percentile $times 99)
        min_ms = [Math]::Round(($times | Measure-Object -Minimum).Minimum, 1)
        max_ms = [Math]::Round(($times | Measure-Object -Maximum).Maximum, 1)
    }
}

# ---------- 主循环 ----------
$cells = @()
foreach ($wl in @('L1','L2','L3')) {
    foreach ($arm in (Get-Arms -Workload $wl)) {
        Write-Host ("  {0} / {1} ..." -f $wl, $arm.Arm) -NoNewline
        $cells += Invoke-Cell -Workload $wl -Arm $arm -Count $N -WarmCount $Warm
        Write-Host " done" -ForegroundColor DarkGray
    }
}
$raw.Close()

# ---------- summary.json ----------
$d = @{}
foreach ($wl in @('L1','L2','L3')) {
    $a = ($cells | Where-Object { $_.workload -eq $wl -and $_.arm -eq 'A_wrap' })
    $b = ($cells | Where-Object { $_.workload -eq $wl -and $_.arm -eq 'B_direct' })
    $c = ($cells | Where-Object { $_.workload -eq $wl -and $_.arm -eq 'C_wsl' })
    if ($a -and $b) { $d[('{0}_wrap_overhead_ms' -f $wl)] = [Math]::Round($a.p50 - $b.p50, 1) }
    if ($c -and $b) { $d[('{0}_wsl_net_ms' -f $wl)]      = [Math]::Round($c.p50 - $b.p50, 1) }
}

$verdict = @()
$w1 = $d['L1_wrap_overhead_ms']
if ($null -ne $w1) {
    if ($w1 -ge 1500) {
        $verdict += "L1 包装层开销 ${w1}ms >= 1500ms：**包装层是主要开销**，优先做「去掉一层包装」，不要先上 Linux 后端。"
    } elseif ($w1 -ge 300) {
        $verdict += "L1 包装层开销 ${w1}ms 落在 300–1500ms：有开销但不足以单独解释严重卡顿，需看 L2/L3 与工具耗时占比。"
    } else {
        $verdict += "L1 包装层开销 ${w1}ms < 300ms：包装层不是主因。"
    }
}
$n1 = $d['L1_wsl_net_ms']
if ($null -ne $n1) {
    if ($n1 -ge 300) {
        $verdict += "L1 WSL 净开销 ${n1}ms：每次新建连接都要付这笔钱 → 常驻后端必须避免每次调用重开 wsl.exe。"
    } else {
        $verdict += "L1 WSL 净开销 ${n1}ms：新建连接成本可接受。"
    }
}
if ($N -lt 200) { $verdict += "样本 N=$N < 200：本次 p95 不得对外引用。" }
$verdict += "还差两件 M0 才能下结论：① 工具调用耗时占端到端会话时长的比例（<30% 则项目应缩为路由+沙箱或停止）② D 臂（常驻后端）数据，需 M1 之后。"

$summary = [ordered]@{
    generated_at = (Get-Date).ToString('o')
    distro       = $Distro
    n_per_cell   = $N
    warmup       = $Warm
    host_txt     = $hostPath
    raw_jsonl    = $rawPath
    env_json     = $envPath
    arms         = @($cells)
    deltas       = $d
    d_backend    = "SKIPPED（常驻后端尚未实现，M1 之后才可测）"
    verdict      = @($verdict)
}
($summary | ConvertTo-Json -Depth 6) | Set-Content -LiteralPath $summaryPath -Encoding UTF8

# ---------- 控制台 ----------
Write-Host ""
Write-Host "===== 分位数 =====" -ForegroundColor Cyan
$cells | Select-Object workload, arm, n, fails, p50, p90, p95, p99, min_ms, max_ms | Format-Table -AutoSize | Out-String | Write-Host
Write-Host "===== 判读 =====" -ForegroundColor Cyan
$verdict | ForEach-Object { Write-Host "  $_" }
Write-Host ""
Write-Host "产物："
Write-Host "  $envPath"
Write-Host "  $rawPath"
Write-Host "  $summaryPath"
Write-Host "  $hostPath"
Write-Host "把这四件一起回传，M0 才能判。" -ForegroundColor Green
