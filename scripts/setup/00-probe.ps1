# 00-probe.ps1 — 环境探测，产出 M0 证据
# 用法: powershell -ExecutionPolicy Bypass -File scripts/setup/00-probe.ps1
# 只读，不装不改。产出 evidence/env.json + 控制台摘要。

param([string]$Distro = "")

$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$out  = Join-Path $repo 'evidence'
New-Item -ItemType Directory -Force -Path $out | Out-Null

# ---- 1. 从注册表读发行版（不依赖 wsl.exe）----
$key = 'HKCU:\SOFTWARE\Microsoft\Windows\CurrentVersion\Lxss'
$distros = @()
if (Test-Path $key) {
    $distros = Get-ChildItem $key | ForEach-Object { (Get-ItemProperty $_.PSPath).DistributionName }
}
if ($distros.Count -eq 0) { throw "未发现任何 WSL 发行版。请先安装 WSL2 发行版。" }

if ([string]::IsNullOrWhiteSpace($Distro)) {
    if ($distros -contains 'Ubuntu-24.04') { $Distro = 'Ubuntu-24.04' } else { $Distro = $distros[0] }
}
Write-Host "探测发行版: $Distro" -ForegroundColor Cyan

# ---- 2. 发行版内一次性采集（脚本经 stdin 传入，避免引号地狱）----
$bash = @'
echo "DISTRO_NAME=${PRETTY_NAME:-unknown}"
echo "DISTRO_ID=${ID:-unknown}"
echo "DISTRO_VERSION=${VERSION_ID:-unknown}"
echo "KERNEL=$(uname -r)"
echo "ARCH=$(uname -m)"
echo "INIT_COMM=$(ps -p 1 -o comm= 2>/dev/null | head -1)"
echo "BWRAP_PATH=$(command -v bwrap 2>/dev/null || echo NONE)"
echo "BWRAP_VERSION=$(bwrap --version 2>/dev/null || echo NA)"
echo "NEWUIDMAP=$(command -v newuidmap 2>/dev/null || echo NONE)"
echo "MAX_USER_NS=$(cat /proc/sys/user/max_user_namespaces 2>/dev/null || echo NA)"
echo "UNPRIV_USERNS=$(cat /proc/sys/kernel/unprivileged_userns_clone 2>/dev/null || echo NA)"
echo "RUSTC=$(command -v rustc 2>/dev/null || echo NONE)"
echo "CARGO=$(command -v cargo 2>/dev/null || echo NONE)"
echo "GIT=$(command -v git 2>/dev/null || echo NONE)"
echo "PY3=$(command -v python3 2>/dev/null || echo NONE)"
echo "WSL_INTEROP_VAR=${WSL_INTEROP:-NONE}"
if [ -e /proc/sys/fs/binfmt_misc/WSLInterop ]; then echo "BINFMT_WSLINTEROP=present"; else echo "BINFMT_WSLINTEROP=absent"; fi
if [ -e /dev/vsock ]; then echo "DEV_VSOCK=present"; else echo "DEV_VSOCK=absent"; fi
echo "MNT_DRVFS=$(mount 2>/dev/null | grep -c drvfs || echo 0)"
echo "APPARMOR_RESTRICT_USERNS=$(cat /proc/sys/kernel/apparmor_restrict_unprivileged_userns 2>/dev/null || echo NA)"
echo "APPARMOR_DIR=$([ -d /etc/apparmor.d ] && echo present || echo absent)"
echo "BWRAP_MODE=$(stat -c %a /usr/bin/bwrap 2>/dev/null || echo NA)"
echo "FR_SCRATCH=$(df -h /tmp 2>/dev/null | awk 'NR==2{print $4}')"
# bwrap 能力实测：必须逐项硬开关，不许用 --unshare-all（见 DECISIONS D18）
if command -v bwrap >/dev/null 2>&1; then
  bwrap --unshare-user --unshare-pid --unshare-ipc --unshare-uts \
        --ro-bind / / --proc /proc --dev /dev /bin/sh -c 'cat /proc/self/uid_map' >/tmp/wb_uidmap 2>/tmp/wb_err
  echo "BWRAP_HARDSW_RC=$?"
  echo "BWRAP_UIDMAP_LINE=$(head -1 /tmp/wb_uidmap 2>/dev/null | tr -s ' ' '_')"
  echo "BWRAP_ERR=$(head -1 /tmp/wb_err 2>/dev/null | tr ' ' '_' | cut -c1-120)"
  # 元测试：--unshare-all 在 userns 不可用时会不会假绿
  bwrap --unshare-all --ro-bind / / --proc /proc --dev /dev /bin/true >/dev/null 2>&1
  echo "BWRAP_UNSHAREALL_RC=$?"
else
  echo "BWRAP_HARDSW_RC=NA"
fi
'@

$raw = $bash | & wsl.exe -d $Distro -- bash -l -s 2>&1
$env = [ordered]@{}
foreach ($line in $raw) {
    $l = [string]$line
    if ($l -match '^(?<k>[A-Z0-9_]+)=(?<v>.*)$') { $env[$Matches['k']] = $Matches['v'] }
}

$env['PROBED_AT']   = (Get-Date).ToString('o')
$env['HOST_OS']     = [System.Environment]::OSVersion.VersionString
$env['PS_VERSION']  = $PSVersionTable.PSVersion.ToString()
$env['PROBE_DISTRO']= $Distro
$env['DISTROS_ALL'] = ($distros -join ';')
$env['PWSH_PATH']   = (Get-Command pwsh -ErrorAction SilentlyContinue).Source

$json = $env | ConvertTo-Json -Depth 3
$json | Set-Content -LiteralPath (Join-Path $out 'env.json') -Encoding UTF8

# ---- 3. 结论摘要（人看的那一段）----
Write-Host ""
Write-Host "===== M0 环境探测结果 =====" -ForegroundColor Cyan
$env.GetEnumerator() | ForEach-Object { "{0,-22} {1}" -f $_.Key, $_.Value }

Write-Host ""
Write-Host "===== 判定 =====" -ForegroundColor Cyan
$blocking = @()
if ($env['BWRAP_PATH'] -eq 'NONE') { $blocking += "缺 bwrap：M1 的 fail-closed 无法验证（且这正是 D08 要求拒绝执行的场景）" }
if ($env['BWRAP_HARDSW_RC'] -ne '0') { $blocking += "bwrap 硬开关实测失败（rc=$($env['BWRAP_HARDSW_RC'])）：见 BWRAP_ERR" }
if ($env['APPARMOR_RESTRICT_USERNS'] -eq '1' -and $env['BWRAP_HARDSW_RC'] -ne '0') {
    $blocking += "【一号风险成立】Ubuntu 24.04 默认 kernel.apparmor_restrict_unprivileged_userns=1，非特权 userns 被 AppArmor 拒绝 → bwrap 起不来。三条备选：① 给 wslbridge 二进制发含 userns, 规则的 AppArmor profile（推荐，最小面）② sysctl 置 0（全局降级，影响整机）③ setuid bwrap（需 uidmap，攻击面变大）。需用户拍板。"
}
if ($env['NEWUIDMAP'] -eq 'NONE') { $blocking += "缺 newuidmap：仅影响 bwrap 的 setuid 模式；若 BWRAP_MODE 非 4xxx 可先不装（先看 BWRAP_HARDSW_RC 再过判断）" }
if ($env['CARGO'] -eq 'NONE')      { $blocking += "发行版内无 Rust 工具链：先跑 01-bootstrap.ps1（rustup 装 1.83.0，不用 apt 的 rustc）" }
if ($env['BINFMT_WSLINTEROP'] -eq 'present') { $blocking += "interop handler 仍可见：A5 断言必须在真机验证（容器里跑不算）" }

if ($blocking.Count -eq 0) {
    Write-Host "无阻塞项，可以进 M0 基线。" -ForegroundColor Green
} else {
    $blocking | ForEach-Object { Write-Host "  [BLOCK] $_" -ForegroundColor Yellow }
}
Write-Host ""
Write-Host "证据已写入: $(Join-Path $out 'env.json')"
