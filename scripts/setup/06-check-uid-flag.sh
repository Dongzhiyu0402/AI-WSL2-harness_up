#!/usr/bin/env bash
# 06-check-uid-flag.sh — 判定 bwrap 的显式 --uid/--gid 在本机是否可用
#
# 为什么要先跑这个：
#   --uid 只是把子进程设成「映射里已存在的某个 inside 值」，它**不改映射**。
#   若本机 bwrap 非 setuid 路径只写了单行 `0 <euid> 1`，那么 `--uid <euid>`
#   会落进未映射区 → 子进程变 65534(nobody) → 连自己项目文件都写不了。
#   症状是"权限错误"，而属主和 policy 看起来全对，极难归因。
#
#   所以必须在后端写 argv 之前判定。两种结果对应两套完全不同的设计：
#     S3a 可用  → argv 显式 --uid/--gid（启动时取 geteuid，严禁硬编码）
#     S3b 不可用 → 不传 --uid，改由 A10 断言在每次 hello + 每 100 次抽样拦
#
# 用法（普通用户，不要 root）：
#   wsl -d Ubuntu-24.04 -- bash -lc "bash /mnt/c/.../wslbridge/scripts/setup/06-check-uid-flag.sh"

set -uo pipefail
line() { printf '\n--- %s ---\n' "$*"; }

U="$(id -u)"; G="$(id -g)"
PROBE="/tmp/wb_uidflag_probe_$$"
rm -f "$PROBE" 2>/dev/null || true

line "A 调用者身份"
echo "  CALLER_UID=$U  CALLER_GID=$G"
echo "  BWRAP=$(command -v bwrap 2>/dev/null || echo NONE)"
echo "  BWRAP_MODE=$(stat -c %a /usr/bin/bwrap 2>/dev/null || echo NA)"

line "B 带显式 --uid/--gid 跑一次"
out="$(
  bwrap --unshare-user --uid "$U" --gid "$G" \
        --unshare-pid --unshare-ipc --unshare-uts \
        --ro-bind / / --dev /dev --proc /proc --bind /tmp /tmp \
        sh -c 'echo "inside_uid=$(id -u)"; echo "inside_gid=$(id -g)"; : > '"$PROBE"'; echo "write_rc=$?"' 2>&1
)"
rc=$?
printf '%s\n' "$out" | sed 's/^/  /'
echo "  bwrap_rc=$rc"

line "C 宿主侧看产物属主"
owner=""
if [ -e "$PROBE" ]; then
  echo "  HOST_STAT=$(stat -c '%u %g %a %n' "$PROBE" 2>&1)"
  owner="$(stat -c %u "$PROBE" 2>/dev/null)"
else
  echo "  HOST_STAT=<file missing>（沙箱内没写成功）"
fi

line "D 判读"
inside_uid="$(printf '%s' "$out" | sed -n 's/.*inside_uid=//p' | head -1)"
v="UNKNOWN"; r=""
if [ "$rc" -ne 0 ]; then
  v="S3b_FAIL_EXEC"
  r="带 --uid/--gid 时 bwrap 直接失败（rc=$rc）。显式 --uid 与当前 bwrap 不兼容 → 走路线 B（不传 --uid，靠 A10 断言）。"
elif [ "$inside_uid" = "65534" ]; then
  v="S3b_NOBODY"
  r="沙箱内变成 65534(nobody) —— 证实 --uid $U 落在未映射区。走路线 B。"
elif [ -n "$owner" ] && [ "$owner" = "$U" ] && [ "$inside_uid" = "$U" ]; then
  v="S3a_OK"
  r="沙箱内 uid=$inside_uid、宿主属主=$owner，均等于调用者。显式 --uid/--gid 可用 → argv 按 04 §4.1 落地。"
elif [ -n "$owner" ] && [ "$owner" != "$U" ]; then
  v="S3c_OWNER_MISMATCH"
  r="沙箱内 uid=$inside_uid 但宿主属主=$owner ≠ 调用者。按 A10 判 fail-closed。"
else
  v="UNKNOWN"
  r="沙箱内没写成功但 rc=0（内部写失败）。看 inside_uid 与 write_rc。"
fi

echo "  VERDICT=$v"
echo "  REASON=$r"
echo "  inside_uid=${inside_uid:-<empty>}  host_owner=${owner:-<none>}"
rm -f "$PROBE" 2>/dev/null || true

line "E 结论怎么用"
case "$v" in
  S3a_OK) echo "  D29 按显式 argv 落地：--uid \$(geteuid) / --gid \$(getegid)，严禁硬编码（门禁 W06）。" ;;
  S3b_*)  echo "  D29 改走路线 B：不传 --uid/--gid，由 A10 双断言在每次 hello + 每 100 次抽样强制执行。" ;;
  S3c_*)  echo "  属主不符 —— 这是 fail-closed 场景，需回到设计层讨论，不要用参数修补。" ;;
  *)      echo "  无法判定。A~D 四段整段回传。" ;;
esac
echo
echo "  A~D 四段整段回传，不要只挑一行。"
