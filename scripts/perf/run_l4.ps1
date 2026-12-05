# run_l4.ps1 — L4 真实工作负载对照（决定「提速」卖点存亡）
#
# 为什么需要这一轮：
#   M0 只测了「进程创建开销」：直连 16.5ms、走 WSL 75.4ms、现状包装 152.5ms。
#   结论是「迁到 Linux 在进程开销维度是负的」。但真实卡顿往往不在进程创建，
#   而在文件系统与杀毒扫描层（NTFS + Defender 实时扫描 vs ext4）。
#   这一层 M0 完全没测 —— 所以现在既不能宣布项目值得做，也不能宣布该停。
#
# 公平性靠这四条：
#   1. 两边放**等价内容**：各 2000 个 2KiB 文件 + 同样的 git 仓库 + 同样的标记串。
#      不拿 C:\ 的仓库去比 WSL 的 /mnt/c（那是 drvfs，必然更慢，测了没意义）。
#   2. 三臂：A 包装器→工具 / B 直连工具（Windows 侧）/ C 走 WSL（Linux 侧 ext4）。
#   3. 非 0 退出不计入分位数（M0 踩过：exit=1 时计时很好但命令根本没跑成）。
#   4. N 默认 20：**探索性判读**，只比量级与比值，不引用 p95。值得测再上 N=200。
#
# 诚实边界（会打印在结论里）：
#   本实验比的是「把项目迁进 ext4 的最好情况」。项目若必须留在 C:\，
#   Linux 只能经 /mnt/c（drvfs）访问，那是另一种更慢的情形，不能套用本结论。

param(
    [string]$Distro = "Ubuntu-24.04",
    [string]$Out = "",
    [int]$N = 20,
    [int]$Warm = 3,
    [int]$FileCount = 2000
)

$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
if ([string]::IsNullOrWhiteSpace($Out)) { $Out = Join-Path $repo 'evidence\L4' }
New-Item -ItemType Directory -Force -Path $Out | Out-Null

$winRepo = Join-Path $Out 'winrepo'
$ts = Get-Date -Format 'yyyyMMdd-HHmmss'
$csvPath = Join-Path $Out "l4-$ts.csv"
$sumPath = Join-Path $Out 'l4-summary.json'

$pwshExe = (Get-Command pwsh -ErrorAction SilentlyContinue).Source
if (-not $pwshExe) { $pwshExe = Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\powershell.exe' }
$cmdExe  = Join-Path $env:SystemRoot 'System32\cmd.exe'
$wslExe  = Join-Path $env:SystemRoot 'System32\wsl.exe'

# ── 1. 造等价夹具 ────────────────────────────────────────────────────
Write-Host "[1/3] 生成夹具：$FileCount 个文件（两边等价）..." -ForegroundColor Cyan
if (-not (Test-Path $winRepo)) { New-Item -ItemType Directory -Force -Path $winRepo | Out-Null }

$marker = 'MARKER_7f3a'
$payload = (('lorem ipsum ' * 160) + " $marker`r`n")
$bytes = [System.Text.Encoding]::UTF8.GetBytes($payload)
if (-not (Test-Path (Join-Path $winRepo 'd00\f0001.txt'))) {
    for ($i = 1; $i -le $FileCount; $i++) {
        $sub = Join-Path $winRepo ('d{0:d2}' -f ($i % 20))
        if (-not (Test-Path $sub)) { New-Item -ItemType Directory -Force -Path $sub | Out-Null }
        [System.IO.File]::WriteAllBytes((Join-Path $sub ("f{0:d4}.txt" -f $i)), $bytes)
    }
    Write-Host "      Windows 侧 $FileCount 个文件完成" -ForegroundColor DarkGray
}

if (-not (Test-Path (Join-Path $winRepo '.git'))) {
    & git -C $winRepo init -q 2>&1 | Out-Null
    & git -C $winRepo -c user.name=l4 -c user.email=l4@local add -A 2>&1 | Out-Null
    & git -C $winRepo -c user.name=l4 -c user.email=l4@local commit -q -m "l4 fixture" 2>&1 | Out-Null
    Write-Host "      Windows 侧 git 仓库完成" -ForegroundColor DarkGray
}

# C:\a\b  →  /mnt/c/a/b（保留大小写，drvfs 虽不区分但保持原样更稳）
$drive = $winRepo.Substring(0,1).ToLower()
$rest  = $winRepo.Substring(2).Replace('\','/')
$winRepoUnix = "/mnt/$drive$rest"

# 单引号 here-string：避免 PowerShell 抢先解释 $(...) 与 $
$setupTemplate = @'
set -e
rm -rf /tmp/l4repo
mkdir -p /tmp/l4repo
cp -a '__WINREPO__'/d* /tmp/l4repo/
echo "linux_files=$(find /tmp/l4repo -type f | wc -l)"
cd /tmp/l4repo
if [ ! -d .git ]; then git init -q; git -c user.name=l4 -c user.email=l4@local add -A; git -c user.name=l4 -c user.email=l4@local commit -q -m 'l4 fixture'; fi
echo "linux_ready=1"
'@
$setup = $setupTemplate.Replace('__WINREPO__', $winRepoUnix)
$r = $setup | & wsl.exe -d $Distro -- bash -l -s 2>&1
$r | ForEach-Object { "      $_" }
if (-not ($r -join "`n").Contains('linux_ready=1')) { throw "Linux 侧夹具准备失败，看上面输出（检查 $winRepoUnix 是否可访问）" }

# ── 2. 命令对照表 ───────────────────────────────────────────────────
# WinInner: Windows 侧要执行的内部命令（B 臂直连 / A 臂再包一层包装器）
# Lin     : Linux 侧在 /tmp/l4repo 里执行的 shell
$cases = @(
    @{ Name='list';   Desc='递归枚举 2000 文件'; WinInner='dir /s /b /a-d';                  Lin='cd /tmp/l4repo && find . -type f | wc -l' }
    @{ Name='grep';   Desc='全仓递归搜索标记串'; WinInner='findstr /s /m /c:MARKER_7f3a *.*'; Lin='cd /tmp/l4repo && grep -rl MARKER_7f3a . | wc -l' }
    @{ Name='gitst';  Desc='git status（干净树）'; WinInner='git status --porcelain';        Lin='cd /tmp/l4repo && git status --porcelain | wc -l' }
    @{ Name='gitlog'; Desc='git rev-list --count'; WinInner='git rev-list --count HEAD';     Lin='cd /tmp/l4repo && git rev-list --count HEAD' }
    @{ Name='tar';    Desc='打包整个目录';       WinInner='tar.exe -cf out.tar .';            Lin='cd /tmp/l4repo && tar -cf /tmp/l4out.tar .' }
    @{ Name='python'; Desc='解释器冷启动';       WinInner='python -c pass';                   Lin='python3 -c pass' }
)

function Percentile($arr, $p) {
    if (-not $arr -or $arr.Count -eq 0) { return $null }
    $s = @($arr | Sort-Object)
    $idx = [int][Math]::Round(($p / 100) * ($s.Count - 1))
    return [Math]::Round($s[$idx], 1)
}

function Invoke-One {
    param([string]$File, [string]$ArgsStr, [string]$WorkDir)
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $File
    $psi.Arguments = $ArgsStr
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.CreateNoWindow = $true
    if ($WorkDir) { $psi.WorkingDirectory = $WorkDir }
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

# ── 3. 采样 ─────────────────────────────────────────────────────────
Write-Host ""
Write-Host "[2/3] 采样：$($cases.Count) 条命令 × 3 臂 × $N 次..." -ForegroundColor Cyan
$rows = New-Object System.Collections.Generic.List[string]
$rows.Add('arm,payload,block,warm,ms,exit')
$result = @()

foreach ($c in $cases) {
    Write-Host ("  {0,-7} {1}" -f $c.Name, $c.Desc) -NoNewline
    $armMs = @{}; $armFail = @{}
    foreach ($a in @('A_wrap','B_direct','C_wsl')) {
        $armMs[$a] = New-Object System.Collections.Generic.List[double]; $armFail[$a] = 0
    }
    for ($i = 0; $i -lt ($N + $Warm); $i++) {
        $rC = Invoke-One -File $wslExe  -ArgsStr "-d $Distro -- bash -lc `"$($c.Lin)`"" -WorkDir $null
        $rB = Invoke-One -File $cmdExe  -ArgsStr "/c `"$($c.WinInner)`"" -WorkDir $winRepo
        $rA = Invoke-One -File $pwshExe -ArgsStr "-NoLogo -NoProfile -Command `"$($c.WinInner)`"" -WorkDir $winRepo
        if ($i -lt $Warm) { continue }
        foreach ($pair in @(@('A_wrap',$rA), @('B_direct',$rB), @('C_wsl',$rC))) {
            $arm = $pair[0]; $r = $pair[1]
            if ($r.exit -eq 0) { $armMs[$arm].Add($r.ms) } else { $armFail[$arm]++ }
            $rows.Add(("{0},{1},1,true,{2},{3}" -f $arm, $c.Name, $r.ms, $r.exit))
        }
    }
    $aP = Percentile $armMs['A_wrap'] 50
    $bP = Percentile $armMs['B_direct'] 50
    $cP = Percentile $armMs['C_wsl'] 50
    $cob = if ($bP -and $cP) { [Math]::Round($cP / $bP, 2) } else { $null }
    $coa = if ($aP -and $cP) { [Math]::Round($cP / $aP, 2) } else { $null }
    $result += [pscustomobject]@{
        cmd = $c.Name; desc = $c.Desc
        a_p50 = $aP; b_p50 = $bP; c_p50 = $cP
        c_over_b = $cob; c_over_a = $coa
        a_fail = $armFail['A_wrap']; b_fail = $armFail['B_direct']; c_fail = $armFail['C_wsl']
    }
    Write-Host ("   A={0} B={1} C={2}  C/B={3}" -f $aP, $bP, $cP, $cob) -ForegroundColor DarkGray
}

[System.IO.File]::WriteAllLines($csvPath, $rows, (New-Object System.Text.UTF8Encoding($false)))

# ── 4. 结论 ─────────────────────────────────────────────────────────
Write-Host ""
Write-Host "[3/3] 结论" -ForegroundColor Cyan
$result | Select-Object cmd, desc, a_p50, b_p50, c_p50, c_over_b, c_over_a, a_fail, b_fail, c_fail |
    Format-Table -AutoSize | Out-String | Write-Host

$wins = @($result | Where-Object { $_.c_over_b -ne $null -and $_.c_over_b -le 0.80 })
$loss = @($result | Where-Object { $_.c_over_b -ne $null -and $_.c_over_b -ge 1.25 })
$bad  = @($result | Where-Object { $_.a_fail -gt 0 -or $_.b_fail -gt 0 -or $_.c_fail -gt 0 })

Write-Host "Linux 明显更快（C/B ≤ 0.80）：$($wins.Count) 条 → $(($wins | ForEach-Object { $_.cmd }) -join ', ')" -ForegroundColor Green
Write-Host "Linux 明显更慢（C/B ≥ 1.25）：$($loss.Count) 条 → $(($loss | ForEach-Object { $_.cmd }) -join ', ')" -ForegroundColor Yellow
if ($bad.Count -gt 0) { Write-Host "有非 0 退出（该条不可信）：$(($bad | ForEach-Object { $_.cmd }) -join ', ')" -ForegroundColor Red }

$verdict = if ($wins.Count -ge 3) { 'L4_PROMISING' } elseif ($loss.Count -ge 3) { 'L4_NO_SPEEDUP' } else { 'L4_INCONCLUSIVE' }
Write-Host ""
Write-Host "  VERDICT=$verdict" -ForegroundColor Cyan
switch ($verdict) {
    'L4_PROMISING'    { Write-Host "  文件/工具层存在真实收益 → 「提速」可回到卖点，但须用 N=200 正式轮确认并写明适用条件。" }
    'L4_NO_SPEEDUP'   { Write-Host "  真实负载也没收益 → 提速卖点永久摘除，项目只剩隔离/一致性/复用（D33）。" }
    'L4_INCONCLUSIVE' { Write-Host "  混合结果 → 逐条看：哪些命令快、哪些慢，按命令类型决定产品边界。" }
}
Write-Host ""
Write-Host "  边界（必读）：比的是「把项目迁进 ext4 的最好情况」。项目若必须留在 C:\，" -ForegroundColor DarkGray
Write-Host "  沙箱只能经 /mnt/c（drvfs）访问，那是另一种更慢的情形，不能套用本结论。" -ForegroundColor DarkGray
Write-Host ""
Write-Host "  探索性判读：N=$N，只比量级与比值，不引用 p95。"
Write-Host "  产物：$csvPath"

$summary = [ordered]@{
    generated_at = (Get-Date).ToString('o')
    distro = $Distro; n_per_cell = $N; warmup = $Warm; file_count = $FileCount
    fixtured = @{ win = $winRepo; linux = '/tmp/l4repo' }
    results = $result; verdict = $verdict
    note = "探索性判读，不引用 p95；两边等价内容，比的是迁进 ext4 的最好情况"
}
[System.IO.File]::WriteAllText($sumPath, ($summary | ConvertTo-Json -Depth 6), (New-Object System.Text.UTF8Encoding($false)))
