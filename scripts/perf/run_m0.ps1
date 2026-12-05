# run_m0.ps1 — M0 性能基线（产物与 analyze.py 契约对齐版）
# 用法:
#   powershell -ExecutionPolicy Bypass -File .\scripts\perf\run_m0.ps1 -N 200
#
# 产物四件（缺一件 M0 判据不成立，D10 不许下结论）：
#   env.json               analyze.py 要求的 10 个必填字段（缺字段它直接 exit 2）
#   raw.jsonl              逐次原始测量
#   m0-baseline-<ts>.csv   analyze.py 直接吃这个（列: arm,payload,block,warm,ms,exit）
#   summary.json           分位数 + 快速判读（权威判读在 analyze.py）
#   host.txt               主机信息（人看，analyze.py 不读）
#
# 三条臂（每次只动一个变量）：
#   A_wrap   包装器 → 再调工具（Harness 现状：-NoLogo -NoProfile 那一层）
#   B_direct 直连 CreateProcess（对照）
#   C_wsl    wsl.exe -d <distro> -- bash -lc（WSL 边界本身的成本）
#   D_backend 常驻后端 —— 尚未实现，不进 CSV（analyze.py 认「缺失即 SKIPPED」，不当 0）
#
# 三个 workload：L1 空载荷 / L2 读 4KiB 文件 / L3 写 4KiB 文件
#
# 采样方法：按 block 交错（每个 block 内三条臂各跑 BlockSize 次），
#   而不是「一条臂跑完再跑下一条」。交错让机器状态漂移（后台更新、温度、缓存）
#   平均分摊到三条臂上；否则前后两半的差异会被误读成「臂之间的差异」。
#
# 诚实声明：L2/L3 在 A/B 臂操作 Windows 临时目录、C 臂操作发行版 /tmp，不是同一块盘。
#   这是被测对象的固有差异，不是缺陷；D 臂上线后才做同位对照。

param(
    [string]$Distro = "Ubuntu-24.04",
    [string]$Out = "",
    [int]$N = 200,
    [int]$Warm = 5,
    [int]$BlockSize = 25
)

$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
if ([string]::IsNullOrWhiteSpace($Out)) { $Out = Join-Path $repo 'evidence\M0' }
New-Item -ItemType Directory -Force -Path $Out | Out-Null

$ts = Get-Date -Format 'yyyyMMdd-HHmmss'
$envPath     = Join-Path $Out 'env.json'
$rawPath     = Join-Path $Out 'raw.jsonl'
$csvPath     = Join-Path $Out "m0-baseline-$ts.csv"
$summaryPath = Join-Path $Out 'summary.json'
$hostPath    = Join-Path $Out 'host.txt'

# ── 1. host.txt ──────────────────────────────────────────────────────
$pwshExe = (Get-Command pwsh -ErrorAction SilentlyContinue).Source
if (-not $pwshExe) { $pwshExe = Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\powershell.exe' }
$cpu   = (Get-CimInstance Win32_Processor | Select-Object -First 1).Name
$memGB = [Math]::Round((Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory / 1GB, 1)
@(
    "generated_at = $(Get-Date -Format o)"
    "os           = $([System.Environment]::OSVersion.VersionString)"
    "cpu          = $cpu"
    "mem_gb       = $memGB"
    "wrapper      = $pwshExe"
    "ps_version   = $($PSVersionTable.PSVersion)"
    "distro       = $Distro"
    "n_per_cell   = $N"
    "warmup       = $Warm"
    "block_size   = $BlockSize"
) | Set-Content -LiteralPath $hostPath -Encoding UTF8

# ── 2. env.json（analyze.py 的 10 个必填字段） ───────────────────────
Write-Host "[env] 采集发行版环境..." -ForegroundColor DarkGray
$probe = @'
echo "DISTRO_ID=$(. /etc/os-release 2>/dev/null; echo $ID)"
echo "DISTRO_VER=$(. /etc/os-release 2>/dev/null; echo $VERSION_ID)"
echo "KERNEL=$(uname -r)"
echo "ARCH=$(uname -m)"
echo "BWRAP_PATH=$(command -v bwrap 2>/dev/null || echo NONE)"
echo "BWRAP_VERSION=$(bwrap --version 2>/dev/null || echo NA)"
echo "BWRAP_MODE=$(stat -c %a /usr/bin/bwrap 2>/dev/null || echo NA)"
echo "NEWUIDMAP=$([ -x /usr/bin/newuidmap ] && echo present || echo absent)"
echo "USERNS_CLONE=$(cat /proc/sys/kernel/unprivileged_userns_clone 2>/dev/null || echo ABSENT)"
echo "USERNS_MAX=$(cat /proc/sys/user/max_user_namespaces 2>/dev/null || echo ABSENT)"
echo "APPARMOR_RESTRICT=$(cat /proc/sys/kernel/apparmor_restrict_unprivileged_userns 2>/dev/null || echo ABSENT)"
echo "APPARMOR_MODULE=$(cat /sys/module/apparmor/parameters/enabled 2>/dev/null || echo ABSENT)"
echo "BINFMT_WSLINTEROP=$([ -e /proc/sys/fs/binfmt_misc/WSLInterop ] && echo present || echo absent)"
'@
$raw = $probe | & wsl.exe -d $Distro -- bash -l -s 2>&1
$k = @{}
foreach ($line in $raw) {
    if ([string]$line -match '^(?<key>[A-Z0-9_]+)=(?<val>.*)$') { $k[$Matches['key']] = $Matches['val'] }
}
# 读不到就写 ABSENT，绝不补成 0 —— 补 0 会让 analyze.py 以为 userns 被禁用
$envObj = [ordered]@{
    run_id          = "m0-$ts"
    ts_utc          = (Get-Date).ToUniversalTime().ToString('o')
    backend_git_sha = "n/a (M0: 后端尚未实现)"
    build_profile   = "m0-baseline-host"
    wsl             = [ordered]@{
        distro      = $k['DISTRO_ID']
        version_id  = $k['DISTRO_VER']
        wsl_version = 2
        distro_arg  = $Distro
    }
    kernel          = $k['KERNEL']
    arch            = $k['ARCH']
    windows_build   = "$([System.Environment]::OSVersion.VersionString) / PS $($PSVersionTable.PSVersion)"
    bwrap           = [ordered]@{
        path      = $k['BWRAP_PATH']
        version   = $k['BWRAP_VERSION']
        setuid    = $k['BWRAP_MODE']
        newuidmap = $k['NEWUIDMAP']
    }
    userns          = [ordered]@{
        unprivileged_userns_clone = $k['USERNS_CLONE']
        max_user_namespaces       = $k['USERNS_MAX']
        apparmor_restrict_userns  = $k['APPARMOR_RESTRICT']
        apparmor_module           = $k['APPARMOR_MODULE']
    }
    interop         = [ordered]@{ binfmt_wslinterop = $k['BINFMT_WSLINTEROP'] }
}
# 必须写 UTF-8 无 BOM：PS 5.1 的 Set-Content -Encoding UTF8 会写 BOM，
# 而 JSON 解析器不容忍 BOM（第一次真机就是因此被 analyze.py 拒了）。
[System.IO.File]::WriteAllText($envPath, ($envObj | ConvertTo-Json -Depth 6), (New-Object System.Text.UTF8Encoding($false)))
Write-Host "[env] -> $envPath" -ForegroundColor DarkGray

# ── 3. workload 夹具 ─────────────────────────────────────────────────
$winDir = Join-Path $env:TEMP 'wbm0'
New-Item -ItemType Directory -Force -Path $winDir | Out-Null
$winFile = Join-Path $winDir 'payload.bin'
[System.IO.File]::WriteAllBytes($winFile, (New-Object byte[] 4096))
$winOut = Join-Path $winDir 'out.bin'
& wsl.exe -d $Distro -- bash -lc 'head -c 4096 /dev/zero > /tmp/wbm0_in.bin; : > /tmp/wbm0_out.bin' 2>&1 | Out-Null

$cmdPath = Join-Path $env:SystemRoot 'System32\cmd.exe'
$wslPath = Join-Path $env:SystemRoot 'System32\wsl.exe'

function Get-Arms {
    param([string]$Payload)
    switch ($Payload) {
        'L1' {
            return @(
                @{ Arm='A_wrap';   File=$pwshExe; Args='-NoLogo -NoProfile -Command "cmd.exe /c exit 0"' }
                @{ Arm='B_direct'; File=$cmdPath; Args='/c exit 0' }
                @{ Arm='C_wsl';    File=$wslPath; Args="-d $Distro -- bash -lc `"exit 0`"" }
            )
        }
        'L2' {
            # A 臂不用 cmd 嵌套（实测嵌套引号会把命令写坏、exit=1，于是"计时了但没执行"）。
            # 用 PS 自己读文件大小，语义与 B 臂的 `for %f in (...) do @echo %~zf` 等价。
            return @(
                @{ Arm='A_wrap';   File=$pwshExe; Args="-NoLogo -NoProfile -Command `"(Get-Item '$winFile').Length`"" }
                @{ Arm='B_direct'; File=$cmdPath; Args="/c `"for %f in (`"$winFile`") do @echo %~zf`"" }
                @{ Arm='C_wsl';    File=$wslPath; Args="-d $Distro -- bash -lc `"wc -c < /tmp/wbm0_in.bin`"" }
            )
        }
        'L3' {
            return @(
                @{ Arm='A_wrap';   File=$pwshExe; Args="-NoLogo -NoProfile -Command `"[IO.File]::WriteAllText('$winOut','x')`"" }
                @{ Arm='B_direct'; File=$cmdPath; Args="/c echo x> `"$winOut`"" }
                @{ Arm='C_wsl';    File=$wslPath; Args="-d $Distro -- bash -lc `"printf x > /tmp/wbm0_out.bin`"" }
            )
        }
    }
}

function Percentile($arr, $p) {
    if (-not $arr -or $arr.Count -eq 0) { return $null }
    $s = @($arr | Sort-Object)
    $idx = [int][Math]::Round(($p / 100) * ($s.Count - 1))
    return [Math]::Round($s[$idx], 1)
}

function Invoke-One {
    param([hashtable]$Arm)
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $Arm.File
    $psi.Arguments = $Arm.Args
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.CreateNoWindow = $true
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $code = -1
    try {
        $p = [System.Diagnostics.Process]::Start($psi)
        $null = $p.StandardOutput.ReadToEnd()
        $null = $p.StandardError.ReadToEnd()
        $p.WaitForExit()
        $code = $p.ExitCode
    } catch { $code = -2 }
    $sw.Stop()
    return @{ ms = [Math]::Round($sw.Elapsed.TotalMilliseconds, 1); exit = $code }
}

# ── 4. 主循环：按 block 交错 ─────────────────────────────────────────
$rawWriter = New-Object System.IO.StreamWriter($rawPath, $false, [System.Text.UTF8Encoding]::new($false))
# 注意 warm 列的语义：analyze.py 把 warm=true 解释为「已预热、可计入统计」，
# 写成 false 会被当成还没预热的样本丢弃（并判 SAMPLE_INSUFFICIENT）。
# 预热样本不写进 CSV，所以写进 CSV 的必然是 true。
$csvLines = New-Object System.Collections.Generic.List[string]
$csvLines.Add('arm,payload,block,warm,ms,exit')
$cells = @{}
$fails = @{}   # 非 0 退出不计入分位数：那是一次"计时了但命令没跑成"的样本，
               # 混进 p50 会得到一个好看但无意义的数字（第一次真机就踩了这个）。

foreach ($payload in @('L1','L2','L3')) {
    $arms = Get-Arms -Payload $payload
    Write-Host "  $payload ..." -NoNewline -ForegroundColor DarkGray

    foreach ($arm in $arms) { for ($i=0; $i -lt $Warm; $i++) { $null = Invoke-One -Arm $arm } }

    $done = 0; $block = 1
    while ($done -lt $N) {
        $take = [Math]::Min($BlockSize, $N - $done)
        foreach ($arm in $arms) {
            $key = "$payload|$($arm.Arm)"
            if (-not $cells.ContainsKey($key)) { $cells[$key] = New-Object System.Collections.Generic.List[double] }
            for ($j=0; $j -lt $take; $j++) {
                $r = Invoke-One -Arm $arm
                if ($r.exit -eq 0) { $cells[$key].Add($r.ms) }
                else { if (-not $fails.ContainsKey($key)) { $fails[$key] = 0 }; $fails[$key]++ }
                $csvLines.Add(("{0},{1},{2},true,{3},{4}" -f $arm.Arm, $payload, $block, $r.ms, $r.exit))
                $rawWriter.WriteLine(('{{"arm":"{0}","payload":"{1}","block":{2},"ms":{3},"exit":{4}}}' -f $arm.Arm, $payload, $block, $r.ms, $r.exit))
            }
        }
        $done += $take; $block++
    }
    Write-Host " done ($N/cell)" -ForegroundColor DarkGray
}
$rawWriter.Close()
# UTF-8 无 BOM：带 BOM 会让 analyze.py 读到 BOM 后列名不匹配
[System.IO.File]::WriteAllLines($csvPath, $csvLines, (New-Object System.Text.UTF8Encoding($false)))

# ── 5. summary.json ─────────────────────────────────────────────────
$rows = @()
foreach ($key in ($cells.Keys | Sort-Object)) {
    $parts = $key -split '\|'
    $t = $cells[$key]
    $rows += [pscustomobject]@{
        payload = $parts[0]; arm = $parts[1]; n = $t.Count
        fails = $(if ($fails.ContainsKey($key)) { $fails[$key] } else { 0 })
        p50 = (Percentile $t 50); p95 = (Percentile $t 95); p99 = (Percentile $t 99)
        min = [Math]::Round(($t | Measure-Object -Minimum).Minimum, 1)
        max = [Math]::Round(($t | Measure-Object -Maximum).Maximum, 1)
    }
}

$d = [ordered]@{}
foreach ($payload in @('L1','L2','L3')) {
    $a = $rows | Where-Object { $_.payload -eq $payload -and $_.arm -eq 'A_wrap' }
    $b = $rows | Where-Object { $_.payload -eq $payload -and $_.arm -eq 'B_direct' }
    $c = $rows | Where-Object { $_.payload -eq $payload -and $_.arm -eq 'C_wsl' }
    if ($a -and $b) { $d["${payload}_wrap_ms"] = [Math]::Round($a.p50 - $b.p50, 1) }
    if ($b -and $c) { $d["${payload}_wsl_ms"]  = [Math]::Round($c.p50 - $b.p50, 1) }
}

$summary = [ordered]@{
    generated_at = (Get-Date).ToString('o')
    distro       = $Distro
    n_per_cell   = $N
    warmup       = $Warm
    block_size   = $BlockSize
    env_json     = $envPath
    raw_jsonl    = $rawPath
    csv          = $csvPath
    host_txt     = $hostPath
    cells        = $rows
    deltas       = $d
    d_backend    = "SKIPPED（常驻后端尚未实现；analyze.py 认缺失即 SKIPPED，不当 0）"
    authority    = "权威判读由 scripts/perf/analyze.py 给出；本文件 deltas 仅供快速肉眼"
}
[System.IO.File]::WriteAllText($summaryPath, ($summary | ConvertTo-Json -Depth 6), (New-Object System.Text.UTF8Encoding($false)))

# ── 6. 控制台 ───────────────────────────────────────────────────────
Write-Host ""
$rows | Select-Object payload, arm, n, fails, p50, p95, p99, min, max | Format-Table -AutoSize | Out-String | Write-Host
Write-Host "===== 快速判读（正式结论请看 analyze.py）=====" -ForegroundColor Cyan
if ($null -ne $d['L1_wrap_ms']) {
    $w = $d['L1_wrap_ms']
    if ($w -ge 1500) { Write-Host "  L1 包装层 Δwrap=${w}ms ≥1500ms：优先去掉那层包装，不要先上 Linux 后端。" -ForegroundColor Yellow }
    elseif ($w -ge 300) { Write-Host "  L1 包装层 Δwrap=${w}ms 落在 300–1500ms：有开销但不足以单独解释严重卡顿。" -ForegroundColor Yellow }
    else { Write-Host "  L1 包装层 Δwrap=${w}ms <300ms：包装层不是主因。" -ForegroundColor Green }
}
if ($null -ne $d['L1_wsl_ms']) {
    $n2 = $d['L1_wsl_ms']
    if ($n2 -ge 300) { Write-Host "  L1 WSL 净开销 Δwsl=${n2}ms：新建连接成本高 → 常驻连接是必需的，不是优化项。" -ForegroundColor Yellow }
    else { Write-Host "  L1 WSL 净开销 Δwsl=${n2}ms：可接受。" -ForegroundColor Green }
}
Write-Host ""
if ($N -lt 200) { Write-Host "样本 N=$N <200：本次 p95 不得对外引用。" -ForegroundColor Yellow }
Write-Host "产物：" -ForegroundColor Cyan
Write-Host "  $envPath"
Write-Host "  $rawPath"
Write-Host "  $csvPath"
Write-Host "  $summaryPath"
Write-Host "  $hostPath"
Write-Host ""
Write-Host "把 evidence\M0 整个目录发回来即可（我来跑 analyze.py 出权威判读）。" -ForegroundColor Green
