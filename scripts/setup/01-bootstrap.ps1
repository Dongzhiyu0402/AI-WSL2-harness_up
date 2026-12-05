# 01-bootstrap.ps1 — 准备发行版（装 bwrap/uidmap/rust 工具链）
# 用法: powershell -ExecutionPolicy Bypass -File scripts/setup/01-bootstrap.ps1
# 只装不删；每步失败都会停下来报告，不静默继续。
# 版本锁定：Rust 固定 1.83.0（M1 冻结前不跟最新；M1 结束时改由 rust-toolchain.toml 固定）

param(
    [string]$Distro = "Ubuntu-24.04",
    [string]$RustToolchain = "1.83.0",
    [switch]$SkipRust
)

$ErrorActionPreference = 'Stop'

# 仓库根：本脚本在 scripts/setup/ 下，向上两级。
# （早期版本没有这个变量——因为那时全是写死路径；后来把复杂命令挪进 .sh 脚本才需要它，
#  结果第一次真机运行就报 "Join-Path: Path 参数为空"。属于自己漏的，不是环境问题。）
$repo = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
if (-not (Test-Path (Join-Path $repo 'DECISIONS.md'))) {
    throw "仓库根定位失败：$repo 下没有 DECISIONS.md。请确认脚本仍在 scripts/setup/ 目录内。"
}

function Step($n, $msg) { Write-Host "`n[$n] $msg" -ForegroundColor Cyan }

function Run-InDistro {
    param([string]$Cmd, [switch]$AsRoot)
    $wargs = @('-d', $Distro)
    if ($AsRoot) { $wargs += @('-u', 'root') }
    $wargs += @('--', 'bash', '-lc', $Cmd)
    & wsl.exe @wargs
    return $LASTEXITCODE
}

Step 1 "确认发行版存在"
$key = 'HKCU:\SOFTWARE\Microsoft\Windows\CurrentVersion\Lxss'
$distros = Get-ChildItem $key | ForEach-Object { (Get-ItemProperty $_.PSPath).DistributionName }
if (-not ($distros -contains $Distro)) {
    throw "发行版 $Distro 不存在。已装: $($distros -join ', ')"
}
Write-Host "  OK: $Distro"

Step 2 "检查并安装 bubblewrap + uidmap + git + curl + 构建依赖"
# 关键设计：不以 apt-get update 成功为前提。
# 真机上出现过：两个第三方源（rabbitmq/cloudsmith）没有 noble 的 Release 文件，
# 导致 apt-get update 返回 100，整条 && 链失败 —— 而那两个源与本项目毫无关系。
# 所以顺序改成：先看缺什么 → 缺了才 update（且允许失败）→ 再装。
$pkgs = 'bubblewrap uidmap git curl ca-certificates build-essential pkg-config libssl-dev'

# 复杂脚本不做参数传递：PowerShell 5.1 传给原生命令时会丢内层双引号，
# `grep -E "^(E:|W: Failed)"` 会变成裸括号，bash 直接语法错误（真机踩过，rc=2）。
# 所以逻辑放在 scripts/setup/install-deps.sh，这里只传一个纯 ASCII 路径。
$scriptWin = Join-Path $repo 'scripts\setup\install-deps.sh'
if (-not (Test-Path $scriptWin)) { throw "缺少 $scriptWin" }
$drive = $scriptWin.Substring(0,1).ToLower()
$rest  = $scriptWin.Substring(2).Replace('\','/')
$scriptUnix = "/mnt/$drive$rest"

$rc = & wsl.exe -d $Distro -u root -- bash $scriptUnix
if ($LASTEXITCODE -ne 0) {
    throw @"
依赖安装失败（rc=$LASTEXITCODE）。上方输出里若有 apt_update=partial_fail，
那只是第三方源损坏（如 rabbitmq/cloudsmith 无 noble Release），与本项目无关；
若 deps=install_failed，按脚本打印的三条处置执行后重跑本步骤。
"@
}

Step 3 "验证 bwrap 硬开关可用（逐项给，禁用 --unshare-all）"
$verifyUnix = $scriptUnix -replace 'install-deps\.sh$', 'verify-bwrap.sh'
& wsl.exe -d $Distro -- bash $verifyUnix
if ($LASTEXITCODE -ne 0) {
    Write-Host "  [WARN] bwrap 验证未通过（rc=$LASTEXITCODE）。看上方 VERDICT= 行：" -ForegroundColor Yellow
    Write-Host "         BWRAP_MISSING → 先装 bubblewrap" -ForegroundColor Yellow
    Write-Host "         IDENTITY_FAKE_GREEN → 退出码 0 但 userns 没真建（假绿）" -ForegroundColor Yellow
    Write-Host "         BWRAP_FAIL → 查 userns / AppArmor，不默认怪某一个" -ForegroundColor Yellow
    Write-Host "         这条不解决，M1 的 fail-closed 无法验证，必须先处理。" -ForegroundColor Yellow
} else {
    Write-Host "  OK: userns 真实建立" -ForegroundColor Green
}

if (-not $SkipRust) {
    Step 4 "安装 Rust 工具链（$RustToolchain，装在发行版内，装在 Windows 上无效）"
    $rustUnix = $scriptUnix -replace 'install-deps\.sh$', 'install-rust.sh'
    & wsl.exe -d $Distro -- bash $rustUnix $RustToolchain
    if ($LASTEXITCODE -ne 0) {
        throw "Rust 安装失败（rc=$LASTEXITCODE）。看上方输出：rust=need_curl → 先跑依赖安装；rust=install_failed → 检查能否访问 static.rust-lang.org"
    }
}

Step 5 "核对工具链（只验证，不重装）"
foreach ($c in @('cc','gcc','pkg-config','git','curl','bwrap','cargo')) {
    $r = (& wsl.exe -d $Distro -- bash -lc "command -v $c || echo MISSING" 2>&1) -join ''
    "{0,-12} {1}" -f $c, $r.Trim()
}

Step 6 "汇总"
Write-Host ""
Write-Host "完成。下一步: powershell -ExecutionPolicy Bypass -File scripts/setup/02-m0-baseline.ps1" -ForegroundColor Green
Write-Host "注意：M0 基线的结论决定这个项目做不做。先跑基线，再写任何后端代码。" -ForegroundColor Green
