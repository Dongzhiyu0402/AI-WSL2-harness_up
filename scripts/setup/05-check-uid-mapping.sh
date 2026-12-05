#!/usr/bin/env bash
# 05-check-uid-mapping.sh — 判定沙箱内进程在「宿主视角」是哪个 uid
#
# 为什么需要这个脚本：
#   04-check-userns.sh 在 Ubuntu 24.04 / WSL2 kernel 6.18 上读到：
#     IN uid=1000   IN uid_map: "1000 0 1"
#   /proc/PID/uid_map 的格式是「命名空间内ID  命名空间外ID  长度」，按字面读就是
#   「沙箱内 1000 映射到宿主 0」—— 若成立，沙箱内进程在宿主侧会被当成 root，
#   那就不是隔离，是提权。正常非特权 userns 应是 "0 1000 1"。
#   但这个顺序极易读反，而读反的后果正是把提权看成隔离。
#
#   所以本脚本不判文本，只判**宿主侧的落地结果**：沙箱内写文件 → 宿主看属主。
#   同时输出两侧的 stat 原文与 ns/user，供他人复算，不只给结论。
#
# 用法（普通用户，不要 root）：
#   wsl -d Ubuntu-24.04 -- bash -lc "bash /mnt/c/.../wslbridge/scripts/setup/05-check-uid-mapping.sh"

set -uo pipefail
line() { printf '\n--- %s ---\n' "$*"; }

PROBE="/tmp/wb_uid_probe_$$"
rm -f "$PROBE" 2>/dev/null || true

line "A 宿主侧基线"
echo "  HOST_UID=$(id -u)  HOST_GID=$(id -g)"
echo "  HOST_UID_MAP=$(tr -s ' ' < /proc/self/uid_map | sed 's/^ //;s/ $//')"
echo "  HOST_GID_MAP=$(tr -s ' ' < /proc/self/gid_map | sed 's/^ //;s/ $//')"
echo "  HOST_NS_USER=$(readlink /proc/self/ns/user 2>/dev/null || echo NA)"
echo "  HOST_NS_PID=$(readlink /proc/self/ns/pid 2>/dev/null || echo NA)"

line "B 沙箱内：读身份、写文件、自读属主"
out="$(
  bwrap --unshare-user --unshare-pid --unshare-ipc --unshare-uts \
        --ro-bind / / --bind /tmp /tmp --proc /proc --dev /dev \
        sh -c '
          echo "SANDBOX_UID=$(id -u)"
          echo "SANDBOX_GID=$(id -g)"
          echo "SANDBOX_UID_MAP=$(tr -s " " < /proc/self/uid_map)"
          echo "SANDBOX_GID_MAP=$(tr -s " " < /proc/self/gid_map)"
          echo "SANDBOX_NS_USER=$(readlink /proc/self/ns/user)"
          echo "SANDBOX_NS_PID=$(readlink /proc/self/ns/pid)"
          echo sandbox > '"$PROBE"'
          echo "SANDBOX_WRITE_RC=$?"
          echo "SANDBOX_STAT=$(stat -c "%u %g %a %n" '"$PROBE"' 2>&1)"
        ' 2>&1
)"
rc=$?
printf '%s\n' "$out" | sed 's/^/  /'
echo "  BWRAP_RC=$rc"

line "C 宿主侧：看那个文件的属主（唯一无歧义判据）"
owner_uid=""
if [ -e "$PROBE" ]; then
  echo "  HOST_STAT=$(stat -c '%u %g %a %n' "$PROBE" 2>&1)"
  owner_uid="$(stat -c %u "$PROBE" 2>/dev/null)"
else
  echo "  HOST_STAT=<file missing>"
fi

line "D 判读"
v="UNKNOWN"; r=""
if [ -z "$owner_uid" ]; then
  v="NO_WRITE"
  r="沙箱内写文件失败（看 SANDBOX_WRITE_RC 与 BWRAP_RC），无法判定属主。整段回传。"
elif [ "$owner_uid" = "$(id -u)" ]; then
  v="SAFE_MAPPING"
  r="宿主侧属主等于当前用户 uid（$(id -u)）。沙箱进程在宿主侧仍是普通用户 → uid_map 的打印顺序/语义与常见内核不同，不是提权。"
elif [ "$owner_uid" = "0" ]; then
  v="HOST_ROOT"
  r="【严重】宿主侧属主是 0。沙箱内进程在宿主侧被当成 root —— 这是提权路径，不是隔离。M1 必须停。"
else
  v="OTHER_UID"
  r="属主是 $owner_uid，既非当前用户也非 0。结合 B/C 的 ns/user 判断是映射错，还是文件系统（drvfs 等）不吃 uid。"
fi

echo "  VERDICT=$v"
echo "  REASON=$r"
rm -f "$PROBE" 2>/dev/null || true
echo
echo "  A~D 四段整段回传（含 stat 原文与两条 ns/user）。判据要能被别人复算，不能只信脚本的结论。"
