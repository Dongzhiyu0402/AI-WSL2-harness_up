#!/usr/bin/env bash
# 03-apparmor-userns.sh — 只在「确实被 AppArmor 挡住」时，才给自己的 bwrap 放开 userns
#
# 顺序纪律（第二版，改自第一版的教训）：
#   第一版先装副本、先载 profile，到第 3 步才发现这台内核根本没有 AppArmor 可载 —— 顺序反了。
#   正确顺序：先测 bwrap 到底能不能跑；能跑就什么都不动。
#
#   Step 0 采事实  →  Step 1 直接验 bwrap  →  通过：什么都不改，结束
#                                          →  失败：才判断「是不是 AppArmor 的锅」
#                                          →   不是：别乱动系统，报出真实原因
#                                          →   是：装私有副本 + profile + 再验证
#
# 用法（发行版内，需 root）：
#   sudo bash scripts/setup/03-apparmor-userns.sh
#   sudo bash scripts/setup/03-apparmor-userns.sh --revert    # 撤掉本脚本装过的东西
#
# 幂等；不删除任何非本脚本创建的文件。

set -uo pipefail

DST_DIR="/usr/lib/wslbridge"
DST_BWRAP="$DST_DIR/bwrap"
PROFILE_SRC="$(cd "$(dirname "$0")/../.." && pwd)/packaging/apparmor/wslbridge-bwrap"
PROFILE_DST="/etc/apparmor.d/wslbridge-bwrap"
SRC_BWRAP="${SRC_BWRAP:-/usr/bin/bwrap}"

say()  { printf '\033[36m[%s]\033[0m %s\n' "$1" "$2"; }
ok()   { printf '\033[32m  OK\033[0m %s\n' "$*"; }
warn() { printf '\033[33m[WARN]\033[0m %s\n' "$*"; }
die()  { printf '\033[31m[FAIL]\033[0m %s\n' "$*" >&2; exit 1; }

# ---------- revert ----------
if [ "${1:-}" = "--revert" ]; then
  [ "$(id -u)" -eq 0 ] || die "撤销需要 root。"
  say R "撤销本脚本装过的东西"
  if [ -f "$PROFILE_DST" ]; then
    apparmor_parser -R "$PROFILE_DST" 2>/dev/null || warn "profile 未加载或卸载不可用，继续"
    rm -f "$PROFILE_DST" && ok "已移除 $PROFILE_DST"
  fi
  if [ -f "$DST_BWRAP" ]; then
    rm -f "$DST_BWRAP" && ok "已移除 $DST_BWRAP"
  fi
  rmdir "$DST_DIR" 2>/dev/null || true
  echo "完成。系统 /usr/bin/bwrap 与其它程序从头到尾都未被改动。"
  exit 0
fi

[ "$(id -u)" -eq 0 ] || die "需要 root。请用 sudo 执行。"
[ -x "$SRC_BWRAP" ] || die "找不到可执行的 bwrap: $SRC_BWRAP"

# ---------- 0. 采事实 ----------
say 0 "采集前置事实"
kernel="$(uname -r)"
restrict="$(cat /proc/sys/kernel/apparmor_restrict_unprivileged_userns 2>/dev/null || echo ABSENT)"
aa_enabled="$(cat /sys/module/apparmor/parameters/enabled 2>/dev/null || echo ABSENT)"
aa_fs="$([ -d /sys/kernel/security/apparmor ] && echo present || echo absent)"
max_userns="$(cat /proc/sys/user/max_user_namespaces 2>/dev/null || echo ABSENT)"
clone_userns="$(cat /proc/sys/kernel/unprivileged_userns_clone 2>/dev/null || echo ABSENT)"
src_mode="$(stat -c %a "$SRC_BWRAP" 2>/dev/null || echo NA)"

echo "  kernel                              = $kernel"
echo "  apparmor_restrict_unprivileged_userns= $restrict"
echo "  apparmor enabled (module param)     = $aa_enabled"
echo "  apparmor securityfs                 = $aa_fs"
echo "  user.max_user_namespaces            = $max_userns"
echo "  kernel.unprivileged_userns_clone    = $clone_userns"
echo "  $SRC_BWRAP 权限位                   = $src_mode"

# ---------- 1. 先直接验 bwrap（唯一的真正判据）----------
say 1 "直接验证 bwrap 硬开关（不先改任何系统状态）"
test_userns() {
  local bin="$1"
  "$bin" --unshare-user --unshare-pid --unshare-ipc --unshare-uts \
         --ro-bind / / --proc /proc --dev /dev sh -c 'cat /proc/self/uid_map' 2>&1
}
out="$(test_userns "$SRC_BWRAP")"; rc=$?
echo "  rc=$rc"
echo "  uid_map: $(printf '%s' "$out" | head -1)"

if [ $rc -eq 0 ]; then
  first="$(printf '%s' "$out" | head -1 | tr -s ' ')"
  if [ "$first" = "0 0 4294967295" ]; then
    warn "bwrap 退出 0，但拿到的是恒等映射（0 0 4294967295）= userns 实际没建起来。这是假绿，不能算通过。"
    need_fix=1
  else
    ok "bwrap 可用，且 userns 真实建立（映射 $first）"
    say 1 "结论：这台机器不需要任何 AppArmor 改动。"
    echo
    echo "  - 系统状态一点没动（本脚本在第 1 步就退出了）"
    echo "  - 若之前跑过第一版脚本，可能残留 \$DST_DIR 与 \$PROFILE_DST，可执行 --revert 清掉"
    echo "  - P10 风险在本机**不成立**，按 D25 的备注记录即可"
    exit 0
  fi
else
  need_fix=1
  echo "  失败原因（原文）："
  printf '%s\n' "$out" | sed 's/^/    /' | head -6
fi

[ "${need_fix:-0}" -eq 1 ] || exit 0

# ---------- 2. 判断失败是不是 AppArmor 的锅 ----------
say 2 "判断失败原因归属（不许自己假定是 AppArmor）"
if [ "$restrict" = "ABSENT" ] && [ "$aa_enabled" != "Y" ]; then
  echo "  apparmor_restrict_unprivileged_userns 不存在，且 AppArmor 模块未启用（enabled=$aa_enabled）。"
  echo "  → 这台内核对 unprivileged userns 的限制**不是 AppArmor 做的**，装 profile 没有任何意义。"
  echo
  echo "  真实原因候选（按可能性排序，逐条查）："
  echo "    1) user.max_user_namespaces = $max_userns —— 若为 0，userns 被整体关闭"
  echo "    2) kernel.unprivileged_userns_clone = $clone_userns —— 若为 0，非特权 userns 被禁"
  echo "    3) WSL 内核未编入 CONFIG_USER_NS"
  echo "  请把上面三个值与第 1 步的 stderr 一起回传，再决定是 sysctl 修还是换方案。"
  exit 2
fi

# ---------- 3. AppArmor 启用时才装 profile ----------
say 3 "AppArmor 已启用（enabled=$aa_enabled）。尝试挂 securityfs 并加载 profile"
if [ "$aa_fs" = "absent" ]; then
  if mountpoint -q /sys/kernel/security 2>/dev/null; then
    ok "securityfs 已挂载"
  else
    mount -t securityfs securityfs /sys/kernel/security 2>&1 | sed 's/^/    /' || warn "securityfs 挂载失败"
    aa_fs="$([ -d /sys/kernel/security/apparmor ] && echo present || echo absent)"
  fi
fi
echo "  apparmor securityfs = $aa_fs"
if [ "$aa_fs" = "absent" ]; then
  die "AppArmor 模块报了 enabled，但 securityfs 里没有 apparmor 接口——这台内核的 AppArmor 不完整，无法加载 profile。
    这不是改 profile 能解决的。请回传：ls /sys/kernel/security/、dmesg | grep -i apparmor、uname -a"
fi

mkdir -p "$DST_DIR"
install -m 0755 "$SRC_BWRAP" "$DST_BWRAP" && ok "私有副本: $DST_BWRAP"
[ -f "$PROFILE_SRC" ] || die "找不到 profile 源文件: $PROFILE_SRC"
install -m 0644 "$PROFILE_SRC" "$PROFILE_DST" && ok "profile: $PROFILE_DST"

if ! apparmor_parser -r "$PROFILE_DST" 2>&1 | sed 's/^/    /'; then
  die "apparmor_parser 加载失败。看上面原文：若是 abi 版本不支持，改 profile 里 abi <abi/4.0> 为 ls /etc/apparmor.d/abi/ 下的实际版本；若是 securityfs 缺失，属内核不完整，不走 profile 路线。"
fi

say 4 "加载后再验一次（仍要求非恒等映射）"
out="$(aa-exec -p wslbridge-bwrap -- "$DST_BWRAP" --unshare-user --unshare-pid --unshare-ipc --unshare-uts \
       --ro-bind / / --proc /proc --dev /dev sh -c 'cat /proc/self/uid_map' 2>&1)"; rc=$?
echo "  rc=$rc"
echo "  uid_map: $(printf '%s' "$out" | head -1)"
[ $rc -eq 0 ] || die "profile 已加载但 bwrap 仍失败。回传上面的 stderr 与 aa-status 输出。"
first="$(printf '%s' "$out" | head -1 | tr -s ' ')"
[ "$first" = "0 0 4294967295" ] && die "仍是恒等映射，userns 没真建起来。不许继续。"

ok "通过：userns 真实建立（映射 $first）"
echo
echo "后端 argv 请使用 $DST_BWRAP（或经 WSBRIDGE_BWRAP 指定，见 DECISIONS D28）。"
