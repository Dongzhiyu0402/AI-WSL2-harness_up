#!/usr/bin/env bash
# verify-bwrap.sh — 验证 bwrap 硬开关是否真的可用（普通用户身份）
#
# 判据纪律（都是真机踩出来的）：
#   - 逐项硬开关，禁用 --unshare-all：它含 --unshare-user-try / --unshare-cgroup-try，
#     失败时静默继续且退出码 0（D18）。
#   - 不看「退出码 0」就放过：还要读 /proc/self/uid_map，
#     第一行若是 "0 0 4294967295"（恒等映射）说明 userns 根本没建 → 假绿。
#   - 必须普通用户跑：root 建得起来不代表调用者建得起来。

set -uo pipefail

echo "--- bwrap 硬开关验证 ---"
if ! command -v bwrap >/dev/null 2>&1; then
  echo "BWRAP=MISSING"
  echo "VERDICT=BWRAP_MISSING"
  exit 3
fi

BPATH="$(command -v bwrap)"
echo "bwrap_path=$BPATH"
echo "bwrap_mode=$(stat -c %a "$BPATH" 2>/dev/null || echo NA)"

out="$(
  bwrap --unshare-user --unshare-pid --unshare-ipc --unshare-uts --unshare-cgroup \
        --ro-bind / / --proc /proc --dev /dev \
        /bin/sh -c 'cat /proc/self/uid_map; echo "ns_pid=$(readlink /proc/self/ns/pid)"; echo "ns_user=$(readlink /proc/self/ns/user)"' 2>&1
)"
rc=$?
printf '%s\n' "$out" | sed 's/^/  /'
echo "rc=$rc"

if [ "$rc" -ne 0 ]; then
  echo "VERDICT=BWRAP_FAIL"
  echo "归因提示：先看 unprivileged_userns_clone / user.max_user_namespaces / AppArmor，不要默认怪某一个"
  exit 1
fi

first="$(printf '%s' "$out" | head -1 | tr -s ' ')"
if [ "$first" = "0 0 4294967295" ]; then
  echo "VERDICT=IDENTITY_FAKE_GREEN"
  echo "退出码 0 但 uid_map 是恒等映射 —— userns 没有真的建立。按失败处理。"
  exit 2
fi

echo "VERDICT=USERS_OK"
