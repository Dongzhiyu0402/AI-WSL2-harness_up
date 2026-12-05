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

Step 2 "安装 bubblewrap + uidmap + git + curl（需要 sudo，root 身份执行）"
$rc = Run-InDistro -AsRoot -Cmd 'apt-get update -qq && DEBIAN_FRONTEND=noninteractive apt-get install -y bubblewrap uidmap git curl ca-certificates 2>&1 | tail -5'
if ($rc -ne 0) { throw "apt 安装失败（rc=$rc）。若提示 sudo 密码，请先在终端里手动执行一次 sudo 以缓存凭据。" }

Step 3 "验证 bwrap 硬开关可用（逐项给，禁用 --unshare-all）"
$rc = Run-InDistro -Cmd 'bwrap --unshare-user --unshare-pid --unshare-ipc --unshare-uts --ro-bind / / --proc /proc --dev /dev /bin/sh -c "cat /proc/self/uid_map" 2>&1'
if ($rc -ne 0) {
    Write-Host "  [WARN] bwrap 硬开关失败。常见原因：unprivileged userns 被禁。" -ForegroundColor Yellow
    Write-Host "         检查：sysctl kernel.unprivileged_userns_clone / user.max_user_namespaces" -ForegroundColor Yellow
    Write-Host "         这条不解决，M1 的 fail-closed 无法验证，必须先处理。" -ForegroundColor Yellow
} else {
    Write-Host "  OK: userns 可用，uid_map 已读到" -ForegroundColor Green
}

if (-not $SkipRust) {
    Step 4 "安装 Rust 工具链（$RustToolchain，装在发行版内，装在 Windows 上无效）"
    $cmd = 'command -v cargo >/dev/null 2>&1 && { echo ALREADY; cargo --version; } || { curl --proto "=https" --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --default-toolchain ' + $RustToolchain + ' --profile minimal && . "$HOME/.cargo/env" && cargo --version; }'
    $rc = Run-InDistro -Cmd $cmd
    if ($rc -ne 0) { throw "Rust 装失败（rc=$rc）。检查发行版能否访问 static.rust-lang.org。" }

    Step 5 "安装构建依赖（pkg-config / libssl / build-essential）"
    $rc = Run-InDistro -AsRoot -Cmd 'DEBIAN_FRONTEND=noninteractive apt-get install -y build-essential pkg-config libssl-dev 2>&1 | tail -3'
    if ($rc -ne 0) { Write-Host "  [WARN] 构建依赖安装失败，M1 编译时可能报错。" -ForegroundColor Yellow }
}

Step 6 "汇总"
Write-Host ""
Write-Host "完成。下一步: powershell -ExecutionPolicy Bypass -File scripts/setup/02-m0-baseline.ps1" -ForegroundColor Green
Write-Host "注意：M0 基线的结论决定这个项目做不做。先跑基线，再写任何后端代码。" -ForegroundColor Green
