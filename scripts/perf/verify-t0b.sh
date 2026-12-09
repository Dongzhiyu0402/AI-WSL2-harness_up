#!/usr/bin/env bash
# verify-t0b.sh — 第二轮：补 A/B/C/E 没覆盖的三件事
#
# 为什么需要：
#   E 段证明 /usr/lib/wslbridge/bwrap 是**独立副本**（inode 35134 / nlink 1 / 非符号链接），
#   但 bench 报的却是 bwrap_path=/usr/bin/bwrap + resolved_by=distro-default。
#   两者按代码逻辑不可能同时成立（第②级命中就应报 /usr/lib/...），必须现场对一次。
#
#   A 段读到 uid_map = "1000 0 1"。按内核规则，非 root 调用者不可能把 inside 1000 映射到
#   parent 0；唯一自洽解释是存在嵌套 userns（parent 的 0 才是我们的 1000）。
#   但这个解释必须用「沙箱内建文件、宿主看属主」来验证——不能靠推理。
#
# 用法：
#   wsl -d Ubuntu-24.04 -- bash /mnt/c/Users/20713/WorkBuddy/2026-12-05-14-05-48/wslbridge/scripts/perf/verify-t0b.sh

set -uo pipefail
REPO="/mnt/c/Users/20713/WorkBuddy/2026-12-05-14-05-48/wslbridge"
BIN="$REPO/target/release/wslbridge"
SCRATCH="$HOME/.cache/wslbridge/scratch/manual-check"
line() { printf '\n===== %s =====\n' "$*"; }
send() { printf '%s\n' "$1" | "$BIN" 2>&1; }

[ -x "$BIN" ] || { echo "缺少 $BIN，先 cargo build --release -p wslbridge"; exit 2; }
echo "binary = $BIN"
echo "built  = $(stat -c '%y' "$BIN")"

line "1 hello 报的 bwrap 来源（与 bench 的 bwrap_path 对照）"
send '{"jsonrpc":"2.0","id":1,"method":"hello","params":{}}'

line "2 bench --n 50 报的 bwrap 来源"
"$BIN" --bench-t0 --n 50 2>&1

line "3 A10 复核：沙箱内建文件，宿主看属主"
mkdir -p "$SCRATCH"
rm -f "$SCRATCH/in_id" "$SCRATCH/f" 2>/dev/null || true
echo "宿主 euid = $(id -u)"
send "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"exec\",\"params\":{\"argv\":[\"sh\",\"-c\",\"id -u > '$SCRATCH/in_id'; : > '$SCRATCH/f'; echo done\"],\"cwd\":\"$SCRATCH\"}}"
echo "-- 宿主侧读回 --"
if [ -e "$SCRATCH/in_id" ]; then echo "in_id      = $(cat "$SCRATCH/in_id")"; else echo "in_id      = <缺失>"; fi
if [ -e "$SCRATCH/f" ]; then
  echo "f owner    = $(stat -c '%u' "$SCRATCH/f")"
  echo "f group    = $(stat -c '%g' "$SCRATCH/f")"
else
  echo "f owner    = <缺失>"
fi

line "4 判定"
HOST_UID="$(id -u)"
IN_ID="$(cat "$SCRATCH/in_id" 2>/dev/null || echo missing)"
OWNER="$(stat -c '%u' "$SCRATCH/f" 2>/dev/null || echo missing)"
printf '  %-30s %s\n' "沙箱内 id -u" "$IN_ID"
printf '  %-30s %s\n' "宿主侧文件属主" "$OWNER"
if [ "$OWNER" = "$HOST_UID" ]; then
  printf '  %-30s %s\n' "A10 属主往返" "PASS（属主 = 宿主 uid，未提权）"
elif [ "$OWNER" = "0" ]; then
  printf '  %-30s %s\n' "A10 属主往返" "FAIL —— 文件属主是 root，这是提权"
else
  printf '  %-30s %s\n' "A10 属主往返" "FAIL —— 属主既不是宿主 uid 也不是 0，需归因"
fi

echo
echo "把上面 1–4 四段原样贴回来。"
