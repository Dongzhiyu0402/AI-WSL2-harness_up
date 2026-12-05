#!/usr/bin/env bash
# 03-apparmor-userns.sh — 给 wslbridge 自己的 bwrap 副本开 userns 权限
#
# 为什么需要这一步：
#   Ubuntu 23.10+ 默认 apparmor_restrict_unprivileged_userns=1，
#   非特权 userns 被 AppArmor 拒绝，bwrap 起不来（报 "setting up uid map: Permission denied"）。
#   这是 P10 决策选定的方案 ①：只给我们自己的 bwrap 副本开权限，不动系统和其它程序。
#
# 在发行版内以 root 执行：
#   sudo bash scripts/setup/03-apparmor-userns.sh
#
# 幂等：重复执行只覆盖副本与 profile，不会重复追加。

set -euo pipefail

SRC_BWRAP="${SRC_BWRAP:-/usr/bin/bwrap}"
DST_DIR="/usr/lib/wslbridge"
DST_BWRAP="$DST_DIR/bwrap"
PROFILE_SRC="$(cd "$(dirname "$0")/../.." && pwd)/packaging/apparmor/wslbridge-bwrap"
PROFILE_DST="/etc/apparmor.d/wslbridge-bwrap"

say() { printf '\033[36m[%s]\033[0m %s\n' "$1" "$2"; }
warn() { printf '\033[33m[WARN]\033[0m %s\n' "$*"; }
die() { printf '\033[31m[FAIL]\033[0m %s\n' "$*" >&2; exit 1; }

[ "$(id -u)" -eq 0 ] || die "需要 root。请用 sudo 执行。"

# ---- 0. 前置事实 ----
say 0 "采集前置事实（这些值要写进证据）"
restrict="$(cat /proc/sys/kernel/apparmor_restrict_unprivileged_userns 2>/dev/null || echo NA)"
mode="$(stat -c %a "$SRC_BWRAP" 2>/dev/null || echo NA)"
echo "  apparmor_restrict_unprivileged_userns = $restrict"
echo "  $SRC_BWRAP 权限位 = $mode"
if [ "$restrict" = "0" ]; then
  say 0 "系统未限制非特权 userns，本脚本无需执行。若 bwrap 仍失败，原因在别处（先看 bwrap 的 stderr）。"
  exit 0
fi
case "$mode" in
  4???|???4|4*) warn "$SRC_BWRAP 有 setuid 位；setuid 二进制走特权路径，通常不受 userns 限制。先确认是否真的失败再继续。" ;;
esac

# ---- 1. 只装自己的副本，不动系统 bwrap ----
say 1 "安装私有 bwrap 副本（不动系统 /usr/bin/bwrap）"
mkdir -p "$DST_DIR"
install -m 0755 "$SRC_BWRAP" "$DST_BWRAP"
echo "  -> $DST_BWRAP"

# ---- 2. 装 profile ----
say 2 "安装 AppArmor profile"
[ -f "$PROFILE_SRC" ] || die "找不到 profile 源文件: $PROFILE_SRC"
install -m 0644 "$PROFILE_SRC" "$PROFILE_DST"
echo "  -> $PROFILE_DST"

# ---- 3. 加载 ----
say 3 "加载 profile"
if ! apparmor_parser -r "$PROFILE_DST"; then
  die "apparmor_parser 加载失败。若提示 abi 版本不支持，把 profile 里 abi <abi/4.0> 改成你系统的版本（ls /etc/apparmor.d/abi/）。"
fi

# ---- 4. 验证：必须是非恒等映射 ----
say 4 "验证 userns 真实性（关键：不能是恒等映射）"
set +e
uidmap="$(aa-exec -p wslbridge-bwrap -- "$DST_BWRAP" --unshare-user --unshare-pid --unshare-ipc --unshare-uts \
          --ro-bind / / --proc /proc --dev /dev sh -c 'cat /proc/self/uid_map' 2>&1)"
rc=$?
set -e
echo "  rc=$rc"
echo "  uid_map: ${uidmap:-<empty>}"

if [ $rc -ne 0 ]; then
  warn "bwrap 仍然失败。看上面的 stderr：若是 Permission denied 且 profile 已加载，",
  warn "检查 aa-status 里 wslbridge-bwrap 是否处于 enforce/complain 模式，以及路径是否完全一致。"
  exit 1
fi
first_line="$(printf '%s' "$uidmap" | head -1 | tr -s ' ')"
if [ "$first_line" = "0 0 4294967295" ]; then
  die "拿到的是恒等映射（0 0 4294967295）= userns 实际没建起来。这是假绿，不许继续。"
fi
say 4 "通过：userns 真实建立（映射 $first_line）"
echo
echo "下一步：把 wslbridge 的 bwrap 路径改为 $DST_BWRAP（SPEC §4 的 argv 里不要再用 /usr/bin/bwrap）。"
