#!/usr/bin/env bash
# 04-check-userns.sh — 判定这台机器能不能真的建 user namespace
#
# 为什么单独做一个脚本：
#   1. 短命令行里的 `$(...)` 嵌套在不同 shell 之间传递时，输出会被截断、混在一起。
#      上一次用户只贴回了一行 `0 0 4294967295`，无法判断它来自 bwrap 之前还是之内 ——
#      而这两者含义完全相反：外面读到恒等映射是正常的；bwrap 之内读到恒等映射说明 userns 根本没建。
#   2. 判据不能只看 uid_map。PID 命名空间是否真的换了一个，是第二条独立证据。
#
# 关键纪律：**必须以普通用户执行，不能用 root。**
#   沙箱里跑命令的是普通用户；root 建得起来不代表普通用户建得起来。
#
# 用法（不要加 -u root）：
#   wsl -d Ubuntu-24.04 -- bash -lc "bash /mnt/c/.../wslbridge/scripts/setup/04-check-userns.sh"

set -uo pipefail

line() { printf '\n--- %s ---\n' "$*"; }

line "A 当前进程（bwrap 之外，作为对照基线）"
cat /proc/self/uid_map 2>/dev/null | sed 's/^/  /'
echo "  uid=$(id -u) gid=$(id -g)"
echo "  ns/pid=$(readlink /proc/self/ns/pid 2>/dev/null || echo NA)"
echo "  ns/user=$(readlink /proc/self/ns/user 2>/dev/null || echo NA)"

line "B 相关 sysctl"
for f in kernel/apparmor_restrict_unprivileged_userns \
         kernel/unprivileged_userns_clone \
         user/max_user_namespaces; do
  if v=$(cat "/proc/sys/$f" 2>/dev/null); then echo "  $f=$v"; else echo "  $f=ABSENT"; fi
done
echo "  apparmor_module=$(cat /sys/module/apparmor/parameters/enabled 2>/dev/null || echo ABSENT)"
echo "  kernel=$(uname -r)"

line "C bwrap 硬开关（逐项给，禁用 --unshare-all，见 D18）"
out="$(
  bwrap --unshare-user --unshare-pid --unshare-ipc --unshare-uts \
        --ro-bind / / --proc /proc --dev /dev \
        sh -c 'echo "IN uid=$(id -u)"; echo "IN uid_map:"; cat /proc/self/uid_map; echo "IN ns/pid=$(readlink /proc/self/ns/pid)"; echo "IN ns/user=$(readlink /proc/self/ns/user)"' 2>&1
)"
rc=$?
printf '%s\n' "$out" | sed 's/^/  /'
echo "  rc=$rc"

line "D 判读"
in_map="$(printf '%s' "$out" | awk '/IN uid_map:/{f=1;next} f&&NF{print;exit}')"
in_pidns="$(printf '%s' "$out" | sed -n 's/.*IN ns\/pid=//p')"
out_pidns="$(readlink /proc/self/ns/pid 2>/dev/null)"

verdict="UNKNOWN"
reason=""
if [ "$rc" -ne 0 ]; then
  verdict="FAIL_EXEC"
  reason="bwrap 本身起不来。看 C 段的 stderr 原文，按 B 段的 sysctl 归因（不要默认怪 AppArmor）。"
elif printf '%s' "$in_map" | grep -Eq '^[[:space:]]*0[[:space:]]+0[[:space:]]+4294967295'; then
  verdict="IDENTITY"
  reason="bwrap 退出 0，但沙箱内 uid_map 仍是恒等映射 —— userns 没有真的建立。这是假绿，按失败处理。"
elif [ -n "$in_pidns" ] && [ "$in_pidns" = "$out_pidns" ]; then
  verdict="NO_PIDNS"
  reason="uid_map 看起来变了，但 PID 命名空间与宿主同一个（$out_pidns）—— 隔离不完整。"
else
  verdict="USERS_OK"
  reason="沙箱内 uid_map 为非恒等映射，且 PID 命名空间已更换。userns 与 PID 隔离都真实生效。"
fi

echo "  VERDICT=$verdict"
echo "  REASON=$reason"
echo "  IN_UID_MAP=${in_map:-<empty>}"
echo "  IN_NS_PID=${in_pidns:-<empty>}  OUT_NS_PID=${out_pidns:-<empty>}"

line "E 结论怎么用"
case "$verdict" in
  USERS_OK)    echo "  P10 风险不成立：这台机器不需要任何 AppArmor 改动，直接进 M0 性能基线。" ;;
  IDENTITY|NO_PIDNS) echo "  假绿：隔离没真生效。把本脚本整段输出回传，按 D25 另两条路（sysctl / setuid）重议。" ;;
  FAIL_EXEC)   echo "  bwrap 起不来。把本脚本整段输出回传，按 B 段 sysctl 归因后再决定修法。" ;;
  *)           echo "  无法判定。整段输出回传。" ;;
esac
echo
echo "  整段输出请原样回传（含 A～D 四段的标记行），不要只挑一行 —— 单独一行无法确定它来自沙箱内还是沙箱外。"
