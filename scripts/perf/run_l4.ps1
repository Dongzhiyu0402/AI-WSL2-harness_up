# run_l4.ps1 — L4 真实工作负载对照（决定「提速」卖点存亡）
#
# 为什么需要这一轮：
#   M0 只测「进程创建开销」：直连 16.5ms / 走 WSL 75.4ms / 现状包装 152.5ms，
#   判 NOT_WORTH_IT。但真实卡顿往往在文件系统与杀毒扫描层（NTFS+Defender vs ext4），
#   这一层 M0 没测 —— 所以既不能宣布值得做，也不能宣布该停。
#
# 公平性设计（第二版，按测试评审重写）：
#   1. 两边**等价内容**：各 2000 个 2KiB 文件（-Strong 时再加 10 个大文件）。
#   2. git 两边来自**同一次 clone**，不是各自 init —— 否则 index 差异会混进结果。
#   3. grep/findstr 先断言**两边命中文件数相同**，不同则本条直接不参与判定。
#   4. `python -c pass` 已删：Windows 3.13 与发行版 python3 版本不等价，会制造假赢；
#      且进程创建已由 M0 的 L1 覆盖。
#   5. 非 0 退出**不进分位数**，只计数（M0 唯一的假数据来源）。
#   6. N 默认 20：**探索性**，判定带 EXPLORATORY_ 前缀，不引用 p95，不许对外说「提速」。
#
# fixture 与证据分开（门禁 WB21 要求）：
#   fixtures/L4/...   测试数据集，已 gitignore，不进版本库
#   evidence/L4/...   只有证据：env.json + csv + summary
#
# 诚实边界（会打印）：
#   比的是「把项目迁进 ext4 的最好情况」。项目若必须留在 C:\，
#   Linux 只能经 /mnt/c（drvfs）访问，那是另一种更慢的情形，不能套用本结论。

param(
    [string]$Distro = "Ubuntu-24.04",
    [string]$Out = "",
    [int]$N = 20,
    [int]$Warm = 3,
    [int]$FileCount = 2000,
    [switch]$Strong,
    # 只跑指定命令，例：-Only tar,grep -N 200
    # 用途：短命令的结论已经定性（必输），正式轮没必要为它们付 200 次采样
    [string[]]$Only = @()
)

$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)

$fixDir  = Join-Path $repo 'fixtures\L4'
$winRepo = Join-Path $fixDir 'winrepo'
if ([string]::IsNullOrWhiteSpace($Out)) { $Out = Join-Path $repo 'evidence\L4' }
New-Item -ItemType Directory -Force -Path $fixDir, $Out | Out-Null

$ts = Get-Date -Format 'yyyyMMdd-HHmmss'
$csvPath = Join-Path $Out "l4-$ts.csv"
$sumPath = Join-Path $Out 'l4-summary.json'
$envPath = Join-Path $Out 'env.json'

$pwshExe = (Get-Command pwsh -ErrorAction SilentlyContinue).Source
if (-not $pwshExe) { $pwshExe = Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\powershell.exe' }
$cmdExe  = Join-Path $env:SystemRoot 'System32\cmd.exe'
$wslExe  = Join-Path $env:SystemRoot 'System32\wsl.exe'

$drive = $winRepo.Substring(0,1).ToLower()
$rest  = $winRepo.Substring(2).Replace('\','/')
$winRepoUnix = "/mnt/$drive$rest"

$liteCount = $FileCount
$bigCount  = if ($Strong) { 10 } else { 0 }

# ── 1. 夹具 ──────────────────────────────────────────────────────────
Write-Host "[1/3] 夹具：$liteCount 个小文件$(if($bigCount){" + $bigCount 个大文件"})..." -ForegroundColor Cyan
if (-not (Test-Path (Join-Path $winRepo 'd00\f00001.txt'))) {
    $marker = 'MARKER_7f3a'
    $payload = (('lorem ipsum ' * 160) + " $marker`r`n")
    $bytes = [System.Text.Encoding]::UTF8.GetBytes($payload)
    for ($i = 1; $i -le $liteCount; $i++) {
        $sub = Join-Path $winRepo ('d{0:d2}' -f ($i % 50))
        if (-not (Test-Path $sub)) { New-Item -ItemType Directory -Force -Path $sub | Out-Null }
        [System.IO.File]::WriteAllBytes((Join-Path $sub ("f{0:d5}.txt" -f $i)), $bytes)
    }
    if ($bigCount -gt 0) {
        $big = New-Object byte[] (5MB)
        for ($j = 1; $j -le $bigCount; $j++) {
            [System.IO.File]::WriteAllBytes((Join-Path $winRepo ("big{0:d2}.bin" -f $j)), $big)
        }
    }
    Write-Host "      Windows 侧完成" -ForegroundColor DarkGray
}

if (-not (Test-Path (Join-Path $winRepo '.git'))) {
    & git -C $winRepo init -q 2>&1 | Out-Null
    & git -C $winRepo -c user.name=l4 -c user.email=l4@local add -A 2>&1 | Out-Null
    & git -C $winRepo -c user.name=l4 -c user.email=l4@local commit -q -m "l4 fixture" 2>&1 | Out-Null
}

# 注意：**不能用 /tmp**。WSL 会在两次 wsl.exe 调用之间终止发行版，
# 而 systemd 下 /tmp 是 tmpfs → 夹具在下一次调用里就消失了。
# 实测：第一次调用建好 2010 个文件，第二次调用 `cd /tmp/l4repo` 直接 No such file。
# 家目录在 ext4 上，跨调用持久。
$setupTemplate = @'
set -e
L4="$HOME/l4repo"
rm -rf "$L4"
git clone -q '__WINREPO__' "$L4"
echo "linux_files=$(find "$L4" -type f -not -path '*/.git/*' | wc -l)"
echo "linux_head=$(cd "$L4" && git rev-parse --short HEAD)"
echo "linux_path=$L4"
echo "linux_ready=1"
'@
$setup = $setupTemplate.Replace('__WINREPO__', $winRepoUnix)
$r = $setup | & wsl.exe -d $Distro -- bash -l -s 2>&1
$r | ForEach-Object { "      $_" }
if (-not ($r -join "`n").Contains('linux_ready=1')) { throw "Linux 夹具准备失败，看上面输出" }

$envObj = [ordered]@{
    run_id = "l4-$ts"; ts_utc = (Get-Date).ToUniversalTime().ToString('o')
    window = "L4 真实工作负载对照（探索性）"
    wsl = @{ distro = $Distro }
    fixtures = @{ win = $winRepo; linux = '~/l4repo'; lite_files = $liteCount; big_files = $bigCount; strong = [bool]$Strong }
    n_per_cell = $N; warmup = $Warm
    defender = "未做排除，保持默认（真实用户环境）"
    search_indexer = "未关闭（真实用户环境）"
    note = "N<100 为探索性判读，判定带 EXPLORATORY_ 前缀，不许对外引用提速"
}
[System.IO.File]::WriteAllText($envPath, ($envObj | ConvertTo-Json -Depth 6), (New-Object System.Text.UTF8Encoding($false)))

# ── 2. 等价性预检 ────────────────────────────────────────────────────
Write-Host ""
Write-Host "[2/3] 等价性预检（两边必须做同一件事）..." -ForegroundColor Cyan

# 原生命令的 stderr 在 $ErrorActionPreference='Stop' 下会变成异常，这里临时放宽并合并输出
function Invoke-WslText([string]$bashScript) {
    $prev = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        $out = & $wslExe -d $Distro -- bash -lc $bashScript 2>&1
        return (($out | Out-String).Trim())
    } finally { $ErrorActionPreference = $prev }
}

$prev = $ErrorActionPreference; $ErrorActionPreference = 'Continue'
# 必须在夹具目录里跑：否则 findstr 会从当前目录递归，命中数不可比（实测 4003 vs 2000）
$winHitsRaw = (& $cmdExe /c "cd /d `"$winRepo`" && findstr /s /m /c:MARKER_7f3a *.txt 2>nul | find /c /v `"`"" 2>&1 | Out-String)
$ErrorActionPreference = $prev
$linHitsRaw = Invoke-WslText 'cd "$HOME/l4repo" && grep -rl --binary-files=without-match MARKER_7f3a --include="*.txt" . 2>/dev/null | wc -l'

$winHits = ($winHitsRaw -replace '\s', ''); $linHits = ($linHitsRaw -replace '\s', '')
Write-Host ("      grep 命中数：win={0} linux={1}" -f $winHits, $linHits)
$grepOk = ($winHits -match '^\d+$' -and $winHits -eq $linHits)
if (-not $grepOk) {
    Write-Host "      [WARN] 两边命中数不同或读不到 → grep 不参与判定（比的是两件不同的事）" -ForegroundColor Yellow
    Write-Host ("             win 原文：{0}" -f $winHitsRaw.Trim()) -ForegroundColor DarkGray
    Write-Host ("             linux 原文：{0}" -f $linHitsRaw) -ForegroundColor DarkGray
}

$cases = @(
    # Awrap 与 WinInner 分开：`dir` 在 PowerShell 里是 Get-ChildItem 的别名，
    # 直接用 `-Command "dir /s /b /a-d"` 会报错（实测 A 臂 20/20 失败、被整体剔除）。
    # 所以 A 臂必须显式 `cmd.exe /c ...`，其余外部命令（git/tar）可直接跑。
    @{ Name='list';   Desc='递归枚举小文件';      WinInner='dir /s /b /a-d *.txt';           Awrap='cmd.exe /c dir /s /b /a-d *.txt';  Lin='cd "$HOME/l4repo" && find . -type f -name "*.txt" | wc -l' }
    @{ Name='gitst';  Desc='git status（干净树）'; WinInner='git status --porcelain';        Awrap='git status --porcelain';           Lin='cd "$HOME/l4repo" && git status --porcelain | wc -l' }
    @{ Name='gitlog'; Desc='git rev-list --count'; WinInner='git rev-list --count HEAD';     Awrap='git rev-list --count HEAD';        Lin='cd "$HOME/l4repo" && git rev-list --count HEAD' }
    @{ Name='tar';    Desc='打包整个目录';        WinInner='tar.exe -cf out.tar .';           Awrap='tar.exe -cf out.tar .';            Lin='cd "$HOME/l4repo" && tar -cf "$HOME/l4out.tar" .' }
)
if ($grepOk) {
    $cases += @{ Name='grep'; Desc='全仓递归搜索'; WinInner='findstr /s /m /c:MARKER_7f3a *.txt'; Awrap='findstr /s /m /c:MARKER_7f3a *.txt'; Lin='cd "$HOME/l4repo" && grep -rl --binary-files=without-match MARKER_7f3a --include="*.txt" .' }
}

if ($Only.Count -gt 0) {
    # 注意：用 -File 调用时 `-Only tar,grep` 传进来是**一个字符串** "tar,grep"，
    # 不会自动变成两个元素。所以必须自己按逗号拆，否则过滤结果永远是 0 条。
    $onlyList = @($Only | ForEach-Object { $_ -split ',' } | ForEach-Object { $_.Trim() } | Where-Object { $_ -ne '' })
    $before = $cases.Count
    $cases = @($cases | Where-Object { $onlyList -contains $_.Name })
    Write-Host ("      只跑指定命令：{0}（原 {1} 条 → {2} 条）" -f ($onlyList -join ','), $before, $cases.Count) -ForegroundColor DarkGray
    if ($cases.Count -eq 0) { throw ("-Only 指定的命令一条都不匹配（收到：{0}），可用：list/gitst/gitlog/tar/grep" -f ($onlyList -join ',')) }
}

function Percentile($arr, $p) {
    if (-not $arr -or $arr.Count -eq 0) { return $null }
    $s = @($arr | Sort-Object)
    $idx = [int][Math]::Round(($p / 100) * ($s.Count - 1))
    return [Math]::Round($s[$idx], 1)
}

function BootstrapRatioCI($a, $b, $iters = 2000) {
    if (-not $a -or -not $b -or $a.Count -lt 5 -or $b.Count -lt 5) { return $null }
    $rnd = New-Object System.Random(42)
    $ratios = New-Object System.Collections.Generic.List[double]
    for ($k = 0; $k -lt $iters; $k++) {
        $sa = @(); $sb = @()
        for ($i = 0; $i -lt $a.Count; $i++) { $sa += $a[$rnd.Next($a.Count)] }
        for ($i = 0; $i -lt $b.Count; $i++) { $sb += $b[$rnd.Next($b.Count)] }
        $ma = ($sa | Measure-Object -Average).Average
        $mb = ($sb | Measure-Object -Average).Average
        if ($mb -gt 0) { $ratios.Add($ma / $mb) }
    }
    $s = @($ratios | Sort-Object)
    if ($s.Count -lt 10) { return $null }
    return @{ lo = [Math]::Round($s[[int]($s.Count * 0.025)], 2); hi = [Math]::Round($s[[int]($s.Count * 0.975)], 2) }
}

function Invoke-One {
    param([string]$File, [string]$ArgsStr, [string]$WorkDir)
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $File; $psi.Arguments = $ArgsStr
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true; $psi.RedirectStandardError = $true; $psi.CreateNoWindow = $true
    if ($WorkDir) { $psi.WorkingDirectory = $WorkDir }
    $sw = [System.Diagnostics.Stopwatch]::StartNew(); $code = -1
    try {
        $p = [System.Diagnostics.Process]::Start($psi)
        $null = $p.StandardOutput.ReadToEnd(); $null = $p.StandardError.ReadToEnd(); $p.WaitForExit()
        $code = $p.ExitCode
    } catch { $code = -2 }
    $sw.Stop()
    return @{ ms = [Math]::Round($sw.Elapsed.TotalMilliseconds, 1); exit = $code }
}

# ── 3. 采样 ─────────────────────────────────────────────────────────
Write-Host ""
Write-Host "[3/3] 采样：$($cases.Count) 条 × 3 臂 × $N 次..." -ForegroundColor Cyan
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
        $rA = Invoke-One -File $pwshExe -ArgsStr "-NoLogo -NoProfile -Command `"$($c.Awrap)`"" -WorkDir $winRepo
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
    $ci  = BootstrapRatioCI $armMs['C_wsl'] $armMs['B_direct']
    $result += [pscustomobject]@{
        cmd = $c.Name; desc = $c.Desc
        a_p50 = $aP; b_p50 = $bP; c_p50 = $cP; c_over_b = $cob
        ci_lo = $(if ($ci) { $ci.lo } else { $null }); ci_hi = $(if ($ci) { $ci.hi } else { $null })
        a_fail = $armFail['A_wrap']; b_fail = $armFail['B_direct']; c_fail = $armFail['C_wsl']
    }
    Write-Host ("   A={0} B={1} C={2}  C/B={3} CI=[{4},{5}]" -f $aP, $bP, $cP, $cob, $(if($ci){$ci.lo}), $(if($ci){$ci.hi})) -ForegroundColor DarkGray
}

[System.IO.File]::WriteAllLines($csvPath, $rows, (New-Object System.Text.UTF8Encoding($false)))

# ── 4. 判定 ─────────────────────────────────────────────────────────
Write-Host ""
$result | Select-Object cmd, desc, a_p50, b_p50, c_p50, c_over_b, ci_lo, ci_hi, a_fail, b_fail, c_fail |
    Format-Table -AutoSize | Out-String | Write-Host

$valid = @($result | Where-Object { $_.c_over_b -ne $null -and $_.a_fail -eq 0 -and $_.b_fail -eq 0 -and $_.c_fail -eq 0 })
$wins  = @($valid | Where-Object { $_.c_over_b -le 0.80 })
$great = @($valid | Where-Object { $_.c_over_b -le 0.60 })
$veto  = @($valid | Where-Object { $_.c_over_b -ge 1.50 })
$loss  = @($valid | Where-Object { $_.c_over_b -ge 1.25 })

Write-Host "有效条目：$($valid.Count)/$($result.Count)（非 0 退出或数据缺失已剔除）"
Write-Host "Linux 更快（≤0.80）：$($wins.Count) 条 → $(($wins | ForEach-Object { $_.cmd }) -join ', ')" -ForegroundColor Green
Write-Host "显著更快（≤0.60）：$($great.Count) 条 → $(($great | ForEach-Object { $_.cmd }) -join ', ')" -ForegroundColor Green
Write-Host "Linux 更慢（≥1.25）：$($loss.Count) 条 → $(($loss | ForEach-Object { $_.cmd }) -join ', ')" -ForegroundColor Yellow
if ($veto.Count -gt 0) { Write-Host "否决项（≥1.50）：$(($veto | ForEach-Object { $_.cmd }) -join ', ')" -ForegroundColor Red }

$promising = ($wins.Count -ge 3) -and ($great.Count -ge 1) -and ($veto.Count -eq 0)
# -Only 少跑几条时，"赢≥3"这条永远不可能满足（只跑 2 条怎么可能赢 3 条），
# 会给出一句机械的 INCONCLUSIVE —— 那是规则的缺陷，不是数据的结论。
# 所以：受限跑（-Only）时按"有效条目里赢的比例"判，并给结论加 SCOPED_ 前缀，
# 让读者一眼看出"这是对指定子集成立"，而不是"全类目成立"。
$scoped = ($Only.Count -gt 0)
if ($scoped) {
    $needWins = [Math]::Min(3, $valid.Count)
    $promising = ($valid.Count -gt 0) -and ($wins.Count -ge $needWins) -and ($great.Count -ge 1) -and ($veto.Count -eq 0)
}
$suffix = if ($N -lt 100) { 'EXPLORATORY_' } elseif ($scoped) { 'SCOPED_' } else { '' }
$verdict = if ($promising) { "${suffix}PROMISING" } elseif ($loss.Count -ge 3) { 'NO_SPEEDUP' } else { 'INCONCLUSIVE' }

Write-Host ""
Write-Host "  VERDICT=$verdict   (赢≥3 且 至少一条≤0.60 且 无≥1.50 → 才 PROMISING)" -ForegroundColor Cyan
switch -Wildcard ($verdict) {
    '*PROMISING' { Write-Host "  文件层存在真实收益 → 提速可回到卖点，但须 N=200 正式轮确认，并写明适用条件。" }
    'NO_SPEEDUP' { Write-Host "  真实负载也无收益 → 提速卖点永久摘除，项目只剩隔离/一致性/复用（D33）。" }
    default      { Write-Host "  混合结果 → 逐条看：哪些命令快、哪些慢，按命令类型划产品边界。" }
}
if ($N -lt 100) { Write-Host "  N=$N <100：探索性判读，不许对外引用提速，不许引用 p95。" -ForegroundColor Yellow }
Write-Host ""
Write-Host "  边界：比的是把项目迁进 ext4 的最好情况；项目留在 C:\ 走 /mnt/c 是另一种更慢的情形。" -ForegroundColor DarkGray
Write-Host "  未覆盖：删除类负载（rm -rf 20000 文件）、同二进制对照。缺这两条时结论只能算方向性。" -ForegroundColor DarkGray
Write-Host ""
Write-Host "  产物：$csvPath"
Write-Host "  夹具：$fixDir（已 gitignore，可整目录删除）"

$summary = [ordered]@{
    generated_at = (Get-Date).ToString('o'); distro = $Distro
    n_per_cell = $N; warmup = $Warm; strong = [bool]$Strong
    fixtures = @{ win = $winRepo; linux = '~/l4repo'; lite = $liteCount; big = $bigCount }
    grep_equivalence = @{ win_hits = $winHits; linux_hits = $linHits; passed = $grepOk }
    results = $result; verdict = $verdict
    excluded_nonzero_exit = $true
    gaps = @('删除类负载未测', '同二进制对照未做', 'Defender/索引器保持默认未做 A/B')
}
[System.IO.File]::WriteAllText($sumPath, ($summary | ConvertTo-Json -Depth 6), (New-Object System.Text.UTF8Encoding($false)))
