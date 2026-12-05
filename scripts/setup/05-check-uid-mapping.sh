#!/usr/bin/env bash
# 05-check-uid-mapping.sh — 判定沙箱内进程在「宿主视角」是哪个 uid
#
# 为什么需要这个脚本：
#   04-check-userns.sh 在 Ubuntu 24.04 / WSL2 kernel 6.18 上读到：
#     IN uid=1000   IN uid_map: "1000 0 1"
#   /proc/PID/uid_map 的格式是「命名空间内ID  命名空间外ID  长度」，按字面读就是
#   「沙箱内 1000 映射到宿主 0」—— 若成立，沙箱内进程在宿主侧会被当成 root，
#   那就不是隔离，是提权。
#   但正常非特权 userns 应该是 "0 1000 1"（沙箱内 0 ← 宿主 1000），
#   且 bwrap 会把进程 uid 设成映射后的值，所以「IN uid=1000」本身也解释不通。
#
#   推理不算证据。唯一无歧义的判据：让沙箱内写一个宿主能看见的文件，看它的属主。
#
# 用法（普通用户，不要 root）：
#   wsl -d Ubuntu-24.04 -- bash -lc "bash /mnt/c/.../wslbridge/scripts/setup/05-check-uid-mapping.sh"

set -uo pipefail
line() { printf '\n--- %s ---\n' "$*"; }

PROBE="/tmp/wb_uid_probe_$$"
rm -f "$PROBE" 2>/dev/null || true

line "A 宿主视角：当前用户"
echo "  uid=$(id -u) gid=$(id -g)"
echo "  uid_map: $(cat /proc/self/uid_map | tr -s ' ')"

line "B 沙箱内：读自己的身份并写一个宿主可见的文件"
out="$(
  bwrap --unshare-user --unshare-pid --unshare-ipc --unshare-uts \
        --ro-bind / / --bind /tmp /tmp --proc /proc --dev /dev \
        sh -c 'echo "uid=$(id -u)"; echo "gid=$(id -g)"; echo "uid_map=$(tr -s " " < /proc/self/uid_map)"; echo "gid_map=$(tr -s " " < /proc/self/gid_map)"; echo sandbox > '"$PROBE"'; echo "write_rc=$?"' 2>&1
)"
rc=$?
printf '%s\n' "$out" | sed 's/^/  /'
echo "  bwrap_rc=$rc"

line "C 宿主视角：看那个文件的属主（唯一无歧义判据）"
if [ -e "$PROBE" ]; then
  stat -c '  owner_uid=%u owner_gid=%g mode=%a path=%n' "$PROBE"
  owner_uid="$(stat -c %u "$PROBE")"
else
  echo "  文件不存在：沙箱内写失败（看 B 段 write_rc）"
  owner_uid=""
fi

line "D 判读"
v="UNKNOWN"; r=""
if [ -z "$owner_uid" ]; then
  v="NO_WRITE"
  r="沙箱内写文件失败，无法判定属主。把 A~C 段整段回传。"
elif [ "$owner_uid" = "1000" ]; then
  v="SAFE_MAPPING"
  r="文件属主是 1000（当前用户）。说明沙箱进程在宿主侧仍是普通用户 —→ uid_map 的打印顺序/语义与常见内核不同，不是提权。"
elif [ "$owner_uid" = "0" ]; then
  v="HOST_ROOT"
  r="【严重】文件属主是 0。沙箱内进程在宿主侧被当成 root。这不是隔离，是提权路径。必须停 M1，先解决映射。"
else
  v="OTHER_UID"
  r="属主是 $owner_uid，既不是 0 也不是 1000。记录并回传，不要假定安全。"
fi

echo "  VERDICT=$v"
echo "  REASON=$r"
rm -f "$PROBE" 2>/dev/null || true
echo
echo "  A~D 四段请整段回传。"
