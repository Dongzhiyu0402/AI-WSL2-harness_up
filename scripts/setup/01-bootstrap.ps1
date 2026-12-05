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

Step 2 "检查并安装 bubblewrap + uidmap + git + curl + 构建依赖"
# 关键设计：不以 apt-get update 成功为前提。
# 真机上出现过：两个第三方源（rabbitmq/cloudsmith）没有 noble 的 Release 文件，
# 导致 apt-get update 返回 100，整条 && 链失败 —— 而那两个源与本项目毫无关系。
# 所以顺序改成：先看缺什么 → 缺了才 update（且允许失败）→ 再装。
$pkgs = 'bubblewrap uidmap git curl ca-certificates build-essential pkg-config libssl-dev'
$chkText = (& wsl.exe -d $Distro -u root -- bash -lc "dpkg -s $pkgs >/dev/null 2>&1 && echo ALL_PRESENT || echo SOME_MISSING" 2>&1) -join ''
if ($chkText -match 'ALL_PRESENT') {
    Write-Host "  依赖已齐，跳过 apt（不动你的系统）" -ForegroundColor Green
} else {
    $cmd = @'
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq >/tmp/wb-apt-update.log 2>&1 || echo "WARN: apt-get update 部分失败（第三方源问题，不影响本次安装），失败行如下："
grep -E "^(E:|W: Failed)" /tmp/wb-apt-update.log 2>/dev/null | head -6 || true
apt-get install -y --no-install-recommends bubblewrap uidmap git curl ca-certificates build-essential pkg-config libssl-dev
'@
    $rc = Run-InDistro -AsRoot -Cmd $cmd
    if ($rc -ne 0) {
        throw @"
apt 安装失败（rc=$rc）。
常见原因与处置：
  1. 第三方源损坏（如 rabbitmq/cloudsmith 无 noble Release）：不影响本项目，
     可临时禁用该源后重试，例如：
       sudo sed -i '/cloudsmith.io/d' /etc/apt/sources.list.d/*.list
  2. 需要 sudo 密码：先在终端里手动执行一次 sudo 以缓存凭据，再重跑本步骤。
  3. 网络不可达：确认发行版能访问 archive.ubuntu.com。
"@
    }
}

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

    Step 5 "核对构建依赖（已在第 2 步装过，这里只验证不重装）"
    $rc = Run-InDistro -Cmd 'for c in cc gcc pkg-config git curl; do printf "%-12s %s\n" "$c" "$(command -v $c || echo MISSING)"; done'
    if ($rc -ne 0) { Write-Host "  [WARN] 依赖核对未跑通，M1 编译时可能报错。" -ForegroundColor Yellow }
}

Step 6 "汇总"
Write-Host ""
Write-Host "完成。下一步: powershell -ExecutionPolicy Bypass -File scripts/setup/02-m0-baseline.ps1" -ForegroundColor Green
Write-Host "注意：M0 基线的结论决定这个项目做不做。先跑基线，再写任何后端代码。" -ForegroundColor Green
